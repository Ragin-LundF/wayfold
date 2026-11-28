//! Network file servers found by Bonjour (R01 "Network" sidebar section). This module only folds
//! raw service events into one entry per server; `platform::bonjour` talks to mDNSResponder.

use std::collections::{BTreeMap, BTreeSet};

/// File-sharing protocols we browse for, in the order a connect URL prefers them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Protocol {
    Smb,
    Afp,
    Nfs,
}

impl Protocol {
    // WebDAV is left out: its http:// URL would open the browser instead of mounting.
    pub const ALL: [Protocol; 3] = [Protocol::Smb, Protocol::Afp, Protocol::Nfs];

    /// The DNS-SD service type, e.g. `_smb._tcp`.
    pub fn service_type(self) -> &'static str {
        match self {
            Protocol::Smb => "_smb._tcp",
            Protocol::Afp => "_afpovertcp._tcp",
            Protocol::Nfs => "_nfs._tcp",
        }
    }

    /// Match a reported type such as `_smb._tcp.` (trailing dot and case ignored).
    pub fn from_service_type(service_type: &str) -> Option<Protocol> {
        let t = service_type.trim_end_matches('.');
        Protocol::ALL.into_iter().find(|p| p.service_type().eq_ignore_ascii_case(t))
    }

    fn scheme_and_default_port(self) -> (&'static str, u16) {
        match self {
            Protocol::Smb => ("smb", 445),
            Protocol::Afp => ("afp", 548),
            Protocol::Nfs => ("nfs", 2049),
        }
    }
}

/// One resolved service of a server.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NetworkService {
    pub protocol: Protocol,
    /// Host name without the trailing dot, e.g. `diskstation.local`.
    pub host: String,
    pub port: u16,
}

impl NetworkService {
    /// URL for `platform::connect_to_server`; the port is left out when it is the default.
    // shortcut: the NFS TXT `path` key is ignored, so its URL points at the server root.
    pub fn url(&self) -> String {
        let (scheme, default_port) = self.protocol.scheme_and_default_port();
        if self.port == default_port { format!("{scheme}://{}", self.host) } else { format!("{scheme}://{}:{}", self.host, self.port) }
    }
}

/// A server as the sidebar shows it: one entry per Bonjour name, whatever it offers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NetworkServer {
    name: String,
    /// Sorted by `Protocol` order; never empty (only `ServerList` builds servers).
    services: Vec<NetworkService>,
}

impl NetworkServer {
    /// The Bonjour instance name as reported; show it through `display_name`.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Resolved services, sorted by `Protocol` order; never empty.
    pub fn services(&self) -> &[NetworkService] {
        &self.services
    }

    /// Connect URL of the preferred service (SMB first).
    pub fn connect_url(&self) -> String {
        self.services[0].url()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ServerEvent {
    /// A server appeared or its services changed; replace any entry with the same name.
    Updated(NetworkServer),
    /// The server with this name is gone.
    Removed(String),
}

#[derive(Default)]
struct ServiceState {
    /// mDNS reports a service once per network interface; it is gone when the last one goes.
    interfaces: BTreeSet<u32>,
    endpoint: Option<(String, u16)>,
    /// Interface the one resolve runs on until it replies; None when resolved or failed.
    resolving_on: Option<u32>,
}

/// Folds browse and resolve events into per-server add/change/remove events, and tracks which
/// interface each unresolved service should be resolved on.
// shortcut: servers are keyed by instance name only, so two machines with the same name merge
// into one entry; key by host as well if that shows up in practice.
#[derive(Default)]
pub struct ServerList {
    services: BTreeMap<(String, Protocol), ServiceState>,
}

impl ServerList {
    pub fn new() -> Self {
        Self::default()
    }

    /// A service was seen on `interface`. An unresolved service with no resolve running gets one
    /// here, so a sighting after a failed resolve retries it.
    pub fn found(&mut self, name: &str, protocol: Protocol, interface: u32) {
        let state = self.services.entry((name.to_owned(), protocol)).or_default();
        state.interfaces.insert(interface);
        if state.endpoint.is_none() && state.resolving_on.is_none() {
            state.resolving_on = Some(interface);
        }
    }

    /// A service resolved to `host` (as reported, trailing dot allowed); its resolve is done either
    /// way. Hosts that are not plain DNS names are ignored, because they end up in a URL that
    /// macOS opens.
    pub fn resolved(&mut self, name: &str, protocol: Protocol, host: &str, port: u16) -> Option<ServerEvent> {
        let before = self.server(name);
        let state = self.services.get_mut(&(name.to_owned(), protocol))?;
        state.resolving_on = None;
        let host = host.strip_suffix('.').unwrap_or(host);
        if !is_dns_name(host) {
            return None;
        }
        state.endpoint = Some((host.to_owned(), port));
        self.event(name, before)
    }

    /// The resolve failed or could not start; the next sighting retries it.
    pub fn resolve_failed(&mut self, name: &str, protocol: Protocol) {
        if let Some(state) = self.services.get_mut(&(name.to_owned(), protocol)) {
            state.resolving_on = None;
        }
    }

    /// The interface a resolve should run on right now, if any. The browse loop keeps its one
    /// resolve per service in line with this: start, restart elsewhere, or stop.
    pub fn resolve_on(&self, name: &str, protocol: Protocol) -> Option<u32> {
        self.services.get(&(name.to_owned(), protocol))?.resolving_on
    }

    /// A service was lost on `interface`.
    pub fn lost(&mut self, name: &str, protocol: Protocol, interface: u32) -> Option<ServerEvent> {
        let key = (name.to_owned(), protocol);
        let state = self.services.get_mut(&key)?;
        state.interfaces.remove(&interface);
        if state.resolving_on == Some(interface) {
            state.resolving_on = state.interfaces.first().copied();
        }
        if !state.interfaces.is_empty() {
            return None;
        }
        let before = self.server(name);
        self.services.remove(&key);
        self.event(name, before)
    }

    fn event(&self, name: &str, before: Option<NetworkServer>) -> Option<ServerEvent> {
        let after = self.server(name);
        if after == before {
            return None;
        }
        Some(after.map_or_else(|| ServerEvent::Removed(name.to_owned()), ServerEvent::Updated))
    }

    fn server(&self, name: &str) -> Option<NetworkServer> {
        let services: Vec<NetworkService> = Protocol::ALL
            .into_iter()
            .filter_map(|protocol| {
                let (host, port) = self.services.get(&(name.to_owned(), protocol))?.endpoint.clone()?;
                Some(NetworkService { protocol, host, port })
            })
            .collect();
        (!services.is_empty()).then(|| NetworkServer { name: name.to_owned(), services })
    }
}

/// A server name fit for display: control and bidi-override characters removed, so a crafted
/// Bonjour name cannot break the layout or reorder the text around it.
pub fn display_name(name: &str) -> String {
    name.chars().filter(|&c| !c.is_control() && !is_bidi_control(c)).collect()
}

fn is_bidi_control(c: char) -> bool {
    matches!(c, '\u{061C}' | '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}')
}

/// Plain DNS host name: at most 253 bytes, labels of 1 to 63 letters, digits or hyphens.
fn is_dns_name(host: &str) -> bool {
    !host.is_empty()
        && host.len() <= 253
        && host.split('.').all(|l| (1..=63).contains(&l.len()) && l.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn updated(event: Option<ServerEvent>) -> NetworkServer {
        match event {
            Some(ServerEvent::Updated(s)) => s,
            other => panic!("expected Updated, got {other:?}"),
        }
    }

    #[test]
    fn r01_server_appears_only_once_resolved() {
        let mut list = ServerList::new();
        list.found("DiskStation", Protocol::Smb, 4);
        assert_eq!(list.resolve_on("DiskStation", Protocol::Smb), Some(4));
        let s = updated(list.resolved("DiskStation", Protocol::Smb, "DiskStation.local.", 445));
        assert_eq!(list.resolve_on("DiskStation", Protocol::Smb), None, "resolved, so the resolve stops");
        assert_eq!(s.name(), "DiskStation");
        assert_eq!(s.connect_url(), "smb://DiskStation.local");
    }

    #[test]
    fn r01_protocols_of_one_name_merge_and_smb_is_preferred() {
        let mut list = ServerList::new();
        list.found("NAS", Protocol::Afp, 4);
        list.found("NAS", Protocol::Smb, 4);
        assert_eq!(updated(list.resolved("NAS", Protocol::Afp, "nas.local.", 548)).connect_url(), "afp://nas.local");
        let s = updated(list.resolved("NAS", Protocol::Smb, "nas.local.", 445));
        assert_eq!(s.services().iter().map(|x| x.protocol).collect::<Vec<_>>(), [Protocol::Smb, Protocol::Afp]);
        assert_eq!(s.connect_url(), "smb://nas.local");
    }

    #[test]
    fn r01_interfaces_are_deduplicated_and_removal_waits_for_the_last() {
        let mut list = ServerList::new();
        list.found("NAS", Protocol::Smb, 4);
        list.found("NAS", Protocol::Smb, 5);
        assert_eq!(list.resolve_on("NAS", Protocol::Smb), Some(4), "second interface must not resolve again");
        updated(list.resolved("NAS", Protocol::Smb, "nas.local", 445));
        assert_eq!(list.resolved("NAS", Protocol::Smb, "nas.local", 445), None, "same endpoint is no change");
        assert_eq!(list.lost("NAS", Protocol::Smb, 4), None);
        assert_eq!(list.resolve_on("NAS", Protocol::Smb), None, "resolved services are not resolved again");
        assert_eq!(list.lost("NAS", Protocol::Smb, 5), Some(ServerEvent::Removed("NAS".into())));
    }

    #[test]
    fn r01_resolve_moves_when_its_interface_is_lost() {
        let mut list = ServerList::new();
        for interface in [4, 5, 6] {
            list.found("NAS", Protocol::Smb, interface);
        }
        list.lost("NAS", Protocol::Smb, 6);
        assert_eq!(list.resolve_on("NAS", Protocol::Smb), Some(4), "losing another interface keeps the resolve");
        list.lost("NAS", Protocol::Smb, 4);
        assert_eq!(list.resolve_on("NAS", Protocol::Smb), Some(5), "restart on a remaining interface");
        list.lost("NAS", Protocol::Smb, 5);
        assert_eq!(list.resolve_on("NAS", Protocol::Smb), None, "gone, so stop");
    }

    #[test]
    fn r01_failed_resolve_retries_on_the_next_sighting() {
        let mut list = ServerList::new();
        list.found("NAS", Protocol::Smb, 4);
        list.resolve_failed("NAS", Protocol::Smb);
        assert_eq!(list.resolve_on("NAS", Protocol::Smb), None, "failed resolve is stopped");
        list.found("NAS", Protocol::Smb, 5);
        assert_eq!(list.resolve_on("NAS", Protocol::Smb), Some(5));
        updated(list.resolved("NAS", Protocol::Smb, "nas.local", 445));
    }

    #[test]
    fn r01_losing_one_protocol_updates_and_losing_all_removes() {
        let mut list = ServerList::new();
        for p in [Protocol::Smb, Protocol::Afp] {
            list.found("NAS", p, 1);
            list.resolved("NAS", p, "nas.local", if p == Protocol::Smb { 445 } else { 548 });
        }
        let s = updated(list.lost("NAS", Protocol::Smb, 1));
        assert_eq!(s.connect_url(), "afp://nas.local");
        assert_eq!(list.lost("NAS", Protocol::Afp, 1), Some(ServerEvent::Removed("NAS".into())));
    }

    #[test]
    fn r01_unresolved_or_unknown_services_emit_nothing() {
        let mut list = ServerList::new();
        list.found("Printer", Protocol::Smb, 1);
        assert_eq!(list.lost("Printer", Protocol::Smb, 1), None, "never shown, so no Removed");
        assert_eq!(list.lost("Ghost", Protocol::Smb, 1), None);
        assert_eq!(list.resolved("Ghost", Protocol::Smb, "ghost.local", 445), None, "resolve after loss is dropped");
    }

    #[test]
    fn r01_untrusted_hosts_are_rejected() {
        let mut list = ServerList::new();
        list.found("Evil", Protocol::Smb, 1);
        for host in ["", ".", "a b.local", "x/y.local", "u@h.local", "a..local", "h.local?x"] {
            assert_eq!(list.resolved("Evil", Protocol::Smb, host, 445), None, "{host:?}");
        }
        assert_eq!(list.resolve_on("Evil", Protocol::Smb), None, "a rejected reply still ends the resolve");
    }

    #[test]
    fn r01_dns_name_length_limits() {
        let label = |n| "a".repeat(n);
        assert!(is_dns_name(&format!("{}.local", label(63))));
        assert!(!is_dns_name(&format!("{}.local", label(64))), "label over 63 bytes");
        let name = |n| format!("{}.{}.{}.{}", label(63), label(63), label(63), label(n));
        assert!(is_dns_name(&name(61)), "253 bytes");
        assert!(!is_dns_name(&name(62)), "254 bytes");
    }

    #[test]
    fn r01_display_name_strips_control_and_bidi_characters() {
        assert_eq!(display_name("Disk\u{202E}Station\n\u{0}\u{2066}\u{200F}\u{061C}\u{7F} 2"), "DiskStation 2");
        assert_eq!(display_name("Büro-NAS (Keller)"), "Büro-NAS (Keller)");
    }

    #[test]
    fn r01_url_keeps_non_default_ports() {
        let svc = |protocol, port| NetworkService { protocol, host: "h.local".into(), port }.url();
        assert_eq!(svc(Protocol::Afp, 5548), "afp://h.local:5548");
        assert_eq!(svc(Protocol::Nfs, 2049), "nfs://h.local");
        assert_eq!(svc(Protocol::Smb, 1445), "smb://h.local:1445");
    }

    #[test]
    fn r01_service_type_round_trips() {
        for p in Protocol::ALL {
            assert_eq!(Protocol::from_service_type(&format!("{}.", p.service_type())), Some(p));
        }
        assert_eq!(Protocol::from_service_type("_http._tcp."), None);
        assert_eq!(Protocol::from_service_type("_webdav._tcp."), None, "WebDAV would open the browser");
    }
}
