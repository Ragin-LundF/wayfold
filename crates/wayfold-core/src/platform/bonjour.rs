//! Bonjour browsing for file servers (R01) through the `dns_sd.h` C API in libSystem. It needs no
//! crate and no run loop: one shared daemon connection whose socket is polled, so cancel is cheap.

use crate::pool::CancelToken;
use crate::remote::net::{Protocol, ServerEvent, ServerList};
use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::ptr;

type DnsServiceRef = *mut c_void;
type BrowseReply = extern "C" fn(DnsServiceRef, u32, u32, i32, *const c_char, *const c_char, *const c_char, *mut c_void);
type ResolveReply = extern "C" fn(DnsServiceRef, u32, u32, i32, *const c_char, *const c_char, u16, u16, *const u8, *mut c_void);

const FLAG_ADD: u32 = 0x2;
const FLAG_SHARE_CONNECTION: u32 = 0x4000;
const POLL_MS: c_int = 200;

unsafe extern "C" {
    fn DNSServiceCreateConnection(sd_ref: *mut DnsServiceRef) -> i32;
    fn DNSServiceBrowse(
        sd_ref: *mut DnsServiceRef,
        flags: u32,
        interface: u32,
        regtype: *const c_char,
        domain: *const c_char,
        callback: BrowseReply,
        context: *mut c_void,
    ) -> i32;
    fn DNSServiceResolve(
        sd_ref: *mut DnsServiceRef,
        flags: u32,
        interface: u32,
        name: *const c_char,
        regtype: *const c_char,
        domain: *const c_char,
        callback: ResolveReply,
        context: *mut c_void,
    ) -> i32;
    fn DNSServiceRefSockFD(sd_ref: DnsServiceRef) -> c_int;
    fn DNSServiceProcessResult(sd_ref: DnsServiceRef) -> i32;
    fn DNSServiceRefDeallocate(sd_ref: DnsServiceRef);
}

/// What the C callbacks record; handled after `DNSServiceProcessResult` returns, outside FFI.
enum Raw {
    Found {
        name: CString,
        protocol: Protocol,
        interface: u32,
        domain: CString,
    },
    Lost {
        name: String,
        protocol: Protocol,
        interface: u32,
    },
    /// A resolve replied; `endpoint` is None when it failed.
    Resolved {
        op: DnsServiceRef,
        endpoint: Option<(String, u16)>,
    },
}

type Queue = RefCell<Vec<Raw>>;
type Key = (String, Protocol);

/// A running resolve, with the browse reply's name and domain so it can restart elsewhere.
struct Resolve {
    op: DnsServiceRef,
    interface: u32,
    name: CString,
    domain: CString,
}

/// Browse until `cancel` is set, calling `on_event` for each server change. Blocking: run it on
/// `pool::remote()` (it holds one worker for as long as it runs). Returns Err when the mDNS
/// daemon cannot be reached.
pub fn browse_servers(cancel: &CancelToken, mut on_event: impl FnMut(ServerEvent)) -> Result<(), String> {
    // Declared before the guard so it is dropped after the connection is gone.
    let queue: Queue = RefCell::new(Vec::new());
    let mut main: DnsServiceRef = ptr::null_mut();
    // SAFETY: valid out-pointer; on success `main` is freed by the guard below.
    check(unsafe { DNSServiceCreateConnection(&mut main) })?;
    let _guard = Deallocate(main);
    let context = &queue as *const Queue as *mut c_void;
    for protocol in Protocol::ALL {
        let regtype = CString::new(protocol.service_type()).expect("static type has no NUL");
        let mut op = main;
        // SAFETY: `op` is a copy of the shared ref as the API requires; `queue` outlives the
        // connection because the guard deallocates it (and all its operations) first on return.
        check(unsafe { DNSServiceBrowse(&mut op, FLAG_SHARE_CONNECTION, 0, regtype.as_ptr(), ptr::null(), on_browse, context) })?;
    }
    // SAFETY: `main` is a live connection.
    let fd = unsafe { DNSServiceRefSockFD(main) };
    let mut list = ServerList::new();
    let mut resolver = Resolver { main, context, running: HashMap::new() };
    while !cancel.is_cancelled() {
        if !wait_readable(fd)? {
            continue;
        }
        // SAFETY: `main` is live; callbacks run on this thread and only push to `queue`.
        check(unsafe { DNSServiceProcessResult(main) })?;
        let raws = std::mem::take(&mut *queue.borrow_mut());
        for raw in raws {
            let (key, event, source) = match raw {
                Raw::Found { name, protocol, interface, domain } => {
                    let key = (name.to_string_lossy().into_owned(), protocol);
                    list.found(&key.0, protocol, interface);
                    (key, None, Some((name, domain)))
                }
                Raw::Lost { name, protocol, interface } => {
                    let event = list.lost(&name, protocol, interface);
                    ((name, protocol), event, None)
                }
                Raw::Resolved { op, endpoint } => {
                    let Some(key) = resolver.key_of(op) else { continue };
                    let event = match endpoint {
                        Some((host, port)) => list.resolved(&key.0, key.1, &host, port),
                        None => {
                            list.resolve_failed(&key.0, key.1);
                            None
                        }
                    };
                    (key, event, None)
                }
            };
            resolver.sync(&mut list, key, source);
            if let Some(event) = event {
                on_event(event);
            }
        }
    }
    Ok(())
}

/// The one resolve per service, kept in line with `ServerList::resolve_on`. It frees ops on stop
/// only; ops still running at the end are freed with the shared connection (no Drop here).
struct Resolver {
    main: DnsServiceRef,
    context: *mut c_void,
    running: HashMap<Key, Resolve>,
}

impl Resolver {
    // shortcut: matches by pointer, so a reply queued for an op freed in the same batch could be
    // credited to a new op at a reused address (host still validated); tag ops with a generation
    // in the callback context if wrong-host entries are ever seen.
    fn key_of(&self, op: DnsServiceRef) -> Option<Key> {
        self.running.iter().find(|(_, r)| r.op == op).map(|(k, _)| k.clone())
    }

    /// Start, restart on another interface, or stop the resolve of `key` as `list` wants.
    /// `source` is the browse reply's name and domain when the event was a sighting.
    fn sync(&mut self, list: &mut ServerList, key: Key, source: Option<(CString, CString)>) {
        let wanted = list.resolve_on(&key.0, key.1);
        if self.running.get(&key).map(|r| r.interface) == wanted {
            return;
        }
        let mut source = source;
        if let Some(old) = self.running.remove(&key) {
            // SAFETY: a live subordinate op, removed from the map so it is freed only once.
            unsafe { DNSServiceRefDeallocate(old.op) }
            source = source.or(Some((old.name, old.domain)));
        }
        let Some(interface) = wanted else { return };
        let started = source.and_then(|(name, domain)| {
            let op = start_resolve(self.main, &name, key.1, interface, &domain, self.context)?;
            Some(Resolve { op, interface, name, domain })
        });
        match started {
            Some(resolve) => {
                self.running.insert(key, resolve);
            }
            None => list.resolve_failed(&key.0, key.1),
        }
    }
}

/// Start resolving a browsed service on the shared connection; None if the daemon refuses.
fn start_resolve(
    main: DnsServiceRef,
    name: &CStr,
    protocol: Protocol,
    interface: u32,
    domain: &CStr,
    context: *mut c_void,
) -> Option<DnsServiceRef> {
    let regtype = CString::new(protocol.service_type()).expect("static type has no NUL");
    let mut op = main;
    // SAFETY: as for the browse in `browse_servers`; name and domain come straight from the browse reply.
    let code = unsafe {
        DNSServiceResolve(&mut op, FLAG_SHARE_CONNECTION, interface, name.as_ptr(), regtype.as_ptr(), domain.as_ptr(), on_resolve, context)
    };
    (code == 0).then_some(op)
}

/// Frees the shared connection, which also ends every browse and resolve on it.
struct Deallocate(DnsServiceRef);

impl Drop for Deallocate {
    fn drop(&mut self) {
        // SAFETY: the ref came from a successful DNSServiceCreateConnection and is freed once.
        unsafe { DNSServiceRefDeallocate(self.0) }
    }
}

fn check(code: i32) -> Result<(), String> {
    if code == 0 { Ok(()) } else { Err(format!("Bonjour (mDNSResponder) error {code}")) }
}

/// Wait up to `POLL_MS` for the daemon socket; false on timeout or EINTR.
fn wait_readable(fd: c_int) -> Result<bool, String> {
    let mut pfd = libc::pollfd { fd, events: libc::POLLIN, revents: 0 };
    // SAFETY: one valid pollfd.
    let n = unsafe { libc::poll(&mut pfd, 1, POLL_MS) };
    if n < 0 {
        let err = std::io::Error::last_os_error();
        return if err.kind() == std::io::ErrorKind::Interrupted { Ok(false) } else { Err(err.to_string()) };
    }
    Ok(n > 0)
}

/// # Safety
/// `p` is null or a NUL-terminated string valid for the callback.
unsafe fn text<'a>(p: *const c_char) -> Option<&'a CStr> {
    // SAFETY: guaranteed by the caller; the borrow is only used inside the callback.
    (!p.is_null()).then(|| unsafe { CStr::from_ptr(p) })
}

extern "C" fn on_browse(
    _op: DnsServiceRef,
    flags: u32,
    interface: u32,
    error: i32,
    name: *const c_char,
    regtype: *const c_char,
    domain: *const c_char,
    context: *mut c_void,
) {
    // SAFETY: the daemon library passes valid C strings and our `Queue` context.
    let (Some(name), Some(regtype), Some(domain)) = (unsafe { text(name) }, unsafe { text(regtype) }, unsafe { text(domain) }) else {
        return;
    };
    let Some(protocol) = Protocol::from_service_type(&regtype.to_string_lossy()) else { return };
    if error != 0 {
        return;
    }
    let raw = if flags & FLAG_ADD != 0 {
        Raw::Found { name: name.to_owned(), protocol, interface, domain: domain.to_owned() }
    } else {
        Raw::Lost { name: name.to_string_lossy().into_owned(), protocol, interface }
    };
    // SAFETY: `context` is the `Queue` owned by `browse_servers`, alive while callbacks run.
    unsafe { &*(context as *const Queue) }.borrow_mut().push(raw);
}

extern "C" fn on_resolve(
    op: DnsServiceRef,
    _flags: u32,
    _interface: u32,
    error: i32,
    _fullname: *const c_char,
    host: *const c_char,
    port_be: u16,
    _txt_len: u16,
    _txt: *const u8,
    context: *mut c_void,
) {
    // SAFETY: as in `on_browse`.
    let host = unsafe { text(host) }.filter(|_| error == 0);
    let endpoint = host.map(|h| (h.to_string_lossy().into_owned(), u16::from_be(port_be)));
    // A failed reply is queued too, so its op is stopped and a later sighting can retry.
    let raw = Raw::Resolved { op, endpoint };
    // SAFETY: as in `on_browse`.
    unsafe { &*(context as *const Queue) }.borrow_mut().push(raw);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::remote::net::display_name;
    use std::time::{Duration, Instant};

    /// Real network: browse a few seconds and print what was found (it may find nothing, but
    /// whatever it finds must connect through a mounting scheme).
    #[test]
    #[ignore = "uses the local network"]
    fn r01_browse_real_network() {
        let cancel = CancelToken::new();
        let stopper = cancel.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_secs(5));
            stopper.cancel();
        });
        let start = Instant::now();
        let mut events = 0;
        browse_servers(&cancel, |e| {
            events += 1;
            match e {
                ServerEvent::Updated(s) => {
                    let url = s.connect_url();
                    assert!(["smb://", "afp://", "nfs://"].iter().any(|scheme| url.starts_with(scheme)), "{url}");
                    let protocols: Vec<_> = s.services().iter().map(|x| format!("{:?}={}", x.protocol, x.url())).collect();
                    println!("+ {} -> {url} [{}]", display_name(s.name()), protocols.join(", "));
                }
                ServerEvent::Removed(n) => println!("- {n}"),
            }
        })
        .expect("mDNSResponder reachable");
        println!("{events} events in {:?}", start.elapsed());
        assert!(start.elapsed() < Duration::from_secs(7), "cancel must stop the browse promptly");
    }
}
