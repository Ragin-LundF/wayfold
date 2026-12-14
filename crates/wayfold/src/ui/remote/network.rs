//! Sidebar NETWORK section (spec 10 T9/T15, R21-R23, R26): servers with mounted shares (the shares
//! indented below them), then servers found by Bonjour, then saved servers, each server shown once.
//! Discovery runs on its own thread while the "Show network devices" setting is on. A server being
//! connected shows `Connecting…` until macOS reports the outcome (Design T1, T14).

use crate::app::settings_model::Settings;
use crate::app::state::{Tab, TabId};
use crate::ui::browser::{glyph_item, icon};
use crate::ui::remote::connect::{ServerStore, now_secs, record_connect, update_servers};
use crate::ui::shell::chrome::sidebar_item;
use crate::ui::shell::theme::Palette;
use crate::ui::shell::workspace::{CancelGuard, Workspace};
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::ContextMenuExt as _;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};
use wayfold_core::fs::{Mount, is_network_path, mount_of, resolve_links};
use wayfold_core::platform::{self, ConnectOutcome};
use wayfold_core::pool::{self, CancelToken, Pool};
use wayfold_core::remote::net::{self, NetworkServer, Protocol, ServerEvent};
use wayfold_core::remote::servers::{self, ServerEntry};
use wayfold_core::sftp::address::is_sftp;

/// Wait before browsing again after the mDNS daemon went away.
const RETRY_AFTER: Duration = Duration::from_secs(5);
/// Left padding of a share row under its server row: the sidebar row's 8 px plus a 16 px indent.
const SHARE_INDENT: f32 = 24.;
/// How long a server row and the status line show `Connecting…` when macOS does not answer.
const CONNECT_PATIENCE: Duration = Duration::from_secs(120);

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NetworkRowKind {
    /// A mounted share, listed under its server row.
    Mounted(PathBuf),
    /// `server` is the raw Bonjour name; the row shows its display form.
    Discovered {
        server: String,
        protocol: Protocol,
        url: String,
    },
    Saved {
        url: String,
    },
    /// A server known only from its mounted shares; `url` is None for a file system without a known scheme.
    MountSource {
        url: Option<String>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NetworkRow {
    pub name: String,
    pub kind: NetworkRowKind,
    pub connecting: bool,
    /// A share row: the name of its server row.
    pub server: Option<String>,
    /// A server row: how many of its shares are mounted.
    pub mounted: usize,
}

impl NetworkRow {
    fn new(name: String, kind: NetworkRowKind) -> Self {
        Self { name, kind, connecting: false, server: None, mounted: 0 }
    }

    /// The URL a click on a server row connects to.
    fn url(&self) -> Option<&str> {
        match &self.kind {
            NetworkRowKind::Discovered { url, .. } | NetworkRowKind::Saved { url } => Some(url),
            NetworkRowKind::MountSource { url } => url.as_deref(),
            NetworkRowKind::Mounted(_) => None,
        }
    }
}

/// The NETWORK rows in display order (R21, T15): each server with mounted shares, its shares right
/// below it; then discovered servers; then saved servers. A server row stands for every source with
/// its host (saved before discovered before the mount source), so each server shows once.
pub fn network_rows<'a>(
    mounts: &[Mount],
    discovered: impl IntoIterator<Item = &'a NetworkServer>,
    saved: &[ServerEntry],
) -> Vec<NetworkRow> {
    let discovered: Vec<&NetworkServer> = discovered.into_iter().collect();
    let saved: Vec<&ServerEntry> = saved.iter().filter(|e| e.saved).collect();
    let saved_key = |e: &ServerEntry| host_key(servers::host(&e.url));
    let found_on = |s: &NetworkServer, key: &str| host_key(s.name()) == key || s.services().iter().any(|v| host_key(&v.host) == key);

    let mut groups: Vec<(String, Vec<&Mount>)> = vec![];
    for m in mounts.iter().filter(|m| !m.local) {
        let key = host_key(mount_host(&m.source));
        match groups.iter_mut().find(|(k, _)| *k == key) {
            Some((_, shares)) => shares.push(m),
            None => groups.push((key, vec![m])),
        }
    }
    let mut rows = vec![];
    for (key, shares) in &groups {
        let mut server = if let Some(e) = saved.iter().find(|e| saved_key(e) == *key) {
            NetworkRow::new(e.label().to_owned(), NetworkRowKind::Saved { url: e.url.clone() })
        } else if let Some(s) = discovered.iter().find(|s| found_on(s, key)) {
            discovered_row(s)
        } else {
            NetworkRow::new(host_name(mount_host(&shares[0].source)), NetworkRowKind::MountSource { url: mount_url(shares[0]) })
        };
        server.mounted = shares.len();
        let server_name = server.name.clone();
        rows.push(server);
        rows.extend(shares.iter().map(|m| NetworkRow {
            server: Some(server_name.clone()),
            ..NetworkRow::new(m.name(), NetworkRowKind::Mounted(m.path.clone()))
        }));
    }
    let mounted: HashSet<&String> = groups.iter().map(|(key, _)| key).collect();
    let saved: Vec<&ServerEntry> = saved.into_iter().filter(|e| !mounted.contains(&saved_key(e))).collect();
    let shown: HashSet<String> = mounted.into_iter().cloned().chain(saved.iter().map(|e| saved_key(e))).collect();
    rows.extend(discovered.iter().filter(|s| !shown.iter().any(|key| found_on(s, key))).map(|s| discovered_row(s)));
    rows.extend(saved.iter().map(|e| NetworkRow::new(e.label().to_owned(), NetworkRowKind::Saved { url: e.url.clone() })));
    rows
}

/// The mounts the sidebar shows. Test builds drop network shares: the user's real ones would show up in
/// headless tests, which add their own. A demo's fixed mount table holds no real ones.
pub(crate) fn sidebar_mounts(mut mounts: Vec<Mount>) -> Vec<Mount> {
    if cfg!(test) && !crate::demo::is_active() {
        mounts.retain(|m| m.local);
    }
    mounts
}

fn discovered_row(s: &NetworkServer) -> NetworkRow {
    let kind = NetworkRowKind::Discovered { server: s.name().to_owned(), protocol: s.services()[0].protocol, url: s.connect_url() };
    NetworkRow::new(net::display_name(s.name()), kind)
}

/// The server URL of a mounted share, for connecting to more of its shares.
fn mount_url(m: &Mount) -> Option<String> {
    let scheme = match m.fs_type.as_str() {
        "smbfs" => "smb",
        "afpfs" => "afp",
        "nfs" => "nfs",
        _ => m.source.split_once("://")?.0,
    };
    Some(format!("{scheme}://{}", mount_host(&m.source)))
}

/// Host of a mount source: `//user@nas._smb._tcp.local/share` (SMB, AFP), `https://nas/dav`
/// (WebDAV) or `nas:/export` (NFS).
fn mount_host(source: &str) -> &str {
    match source.strip_prefix("//") {
        Some(rest) => servers::host(rest),
        None if source.contains("://") => servers::host(source),
        None => source.split(':').next().unwrap_or_default(),
    }
}

/// Path of a mount source or server URL: `/share` for `//me@nas/share` and `smb://nas/share`,
/// `/export` for `nas:/export`.
fn server_path(source: &str) -> &str {
    match source.strip_prefix("//").or_else(|| source.split_once("://").map(|(_, rest)| rest)) {
        Some(rest) => rest.find('/').map_or("", |i| &rest[i..]),
        None => source.split_once(':').map_or("", |(_, path)| path),
    }
}

fn path_segments(path: &str) -> Vec<String> {
    percent_decode(path).to_lowercase().split('/').filter(|s| !s.is_empty()).map(str::to_owned).collect()
}

/// The mounted share `url` names, for a connect macOS answered without a mount point (already
/// mounted): same host and, when `url` has a path, the share that path starts with.
fn existing_mount<'a>(mounts: &'a [Mount], url: &str) -> Option<&'a Mount> {
    let key = host_key(servers::host(url));
    let url_path = path_segments(server_path(url));
    mounts.iter().filter(|m| !m.local).find(|m| {
        host_key(mount_host(&m.source)) == key && (url_path.is_empty() || url_path.starts_with(&path_segments(server_path(&m.source))))
    })
}

/// Comparable form of a host: `NAS`, `nas.local`, `nas.local.` and the Bonjour form
/// `NAS._smb._tcp.local` (percent-encoded in mount sources) all give `nas`.
fn host_key(host: &str) -> String {
    host_name(host).to_lowercase()
}

/// A host as people name it: `My%20NAS._smb._tcp.local` gives `My NAS`, `nas.local.` gives `nas`.
fn host_name(host: &str) -> String {
    let host = percent_decode(host);
    let host = host.trim_end_matches('.');
    let host = host.find("._").map_or(host, |i| &host[..i]);
    let local = host.len().checked_sub(6).filter(|&i| host.get(i..).is_some_and(|s| s.eq_ignore_ascii_case(".local")));
    local.map_or(host, |i| &host[..i]).to_string()
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match s.get(i + 1..i + 3).filter(|_| bytes[i] == b'%').and_then(|hex| u8::from_str_radix(hex, 16).ok()) {
            Some(byte) => {
                out.push(byte);
                i += 3;
            }
            None => {
                out.push(bytes[i]);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Accessible name of a NETWORK row (Design T1).
pub(crate) fn label_network_row(row: &NetworkRow) -> String {
    if row.connecting {
        return format!("{}, connecting", row.name);
    }
    if row.mounted > 0 {
        let shares = if row.mounted == 1 { "share" } else { "shares" };
        return format!("{}, file server, {} {shares} mounted", row.name, row.mounted);
    }
    match &row.kind {
        NetworkRowKind::Mounted(_) => format!("{} on {}, mounted", row.name, row.server.as_deref().unwrap_or_default()),
        NetworkRowKind::Discovered { protocol, .. } => {
            let kind = match protocol {
                Protocol::Smb => "SMB",
                Protocol::Afp => "AFP",
                Protocol::Nfs => "NFS",
            };
            format!("{}, {kind} server, not connected. Click to connect.", row.name)
        }
        NetworkRowKind::Saved { .. } => format!("{}, saved server, not connected. Click to connect.", row.name),
        NetworkRowKind::MountSource { .. } => format!("{}, file server", row.name),
    }
}

/// Servers found so far and the running discovery (dropping the task stops the browse), plus the
/// server URLs being connected.
#[derive(Default)]
pub struct Discovery {
    servers: BTreeMap<String, NetworkServer>,
    task: Option<Task<()>>,
    connecting: HashSet<String>,
}

impl Discovery {
    /// `None`: browsing restarted, so everything found before is forgotten.
    fn apply(&mut self, event: Option<ServerEvent>) {
        match event {
            Some(ServerEvent::Updated(server)) => {
                self.servers.insert(server.name().to_owned(), server);
            }
            Some(ServerEvent::Removed(name)) => {
                self.servers.remove(&name);
            }
            None => self.servers.clear(),
        }
    }
}

/// Volumes being ejected, app-wide: one eject per volume, whichever window asked (T20).
#[derive(Default)]
pub(crate) struct Ejecting(pub(crate) HashSet<PathBuf>);

impl Global for Ejecting {}

/// A blocking browse: reports server changes until the token is cancelled; Err when mDNS is unreachable.
pub(crate) type DiscoverySource = Arc<dyn Fn(&CancelToken, &mut dyn FnMut(ServerEvent)) -> Result<(), String> + Send + Sync>;

/// Runs `source` until `cancel` is set. After an error (mDNS daemon restarted) it reports `None`,
/// so stale servers go, and browses again after `retry`.
pub(crate) fn browse_until_cancelled(
    source: &DiscoverySource,
    cancel: &CancelToken,
    retry: Duration,
    mut report: impl FnMut(Option<ServerEvent>),
) {
    let mut last_error = None;
    while !cancel.is_cancelled() {
        let Err(e) = source(cancel, &mut |event| report(Some(event))) else { return };
        // Logged once per distinct error: a stopped mDNS daemon would otherwise warn every few seconds.
        if last_error.as_ref() != Some(&e) {
            tracing::warn!("network discovery failed, retrying: {e}");
            last_error = Some(e);
        }
        report(None);
        let until = Instant::now() + retry;
        while !cancel.is_cancelled() && Instant::now() < until {
            std::thread::sleep(retry.min(Duration::from_millis(200)));
        }
    }
}

#[cfg(not(test))]
fn discovery_source() -> DiscoverySource {
    Arc::new(|cancel, report| platform::bonjour::browse_servers(cancel, report))
}

#[cfg(test)]
thread_local! {
    static TEST_SOURCE: std::cell::RefCell<Option<DiscoverySource>> = const { std::cell::RefCell::new(None) };
}

/// Test seam: discovery started on this thread runs `source`. Without one it finds nothing, so a
/// test build never browses the real network.
#[cfg(test)]
pub(crate) fn use_test_discovery(source: DiscoverySource) {
    TEST_SOURCE.with_borrow_mut(|s| *s = Some(source));
}

/// Ends `use_test_discovery` on this thread; `Env` calls it on drop.
#[cfg(test)]
pub(crate) fn clear_test_discovery() {
    TEST_SOURCE.with_borrow_mut(|s| *s = None);
}

#[cfg(test)]
fn discovery_source() -> DiscoverySource {
    TEST_SOURCE.with_borrow(Clone::clone).unwrap_or_else(|| Arc::new(|_, _| Ok(())))
}

/// `None` when the discovery thread could not start.
fn start_discovery(cx: &mut Context<Workspace>) -> Option<Task<()>> {
    let (tx, rx) = async_channel::unbounded::<Option<ServerEvent>>();
    // Owned by the task from the start, so dropping the task even before its first poll stops the browse.
    let guard = CancelGuard(CancelToken::new());
    let (source, worker_cancel) = (crate::demo::discovery_source().unwrap_or_else(discovery_source), guard.0.clone());
    // Its own thread: the browse blocks for as long as discovery is on and must not hold a pool worker.
    let spawned = std::thread::Builder::new().name("wf-discovery".into()).spawn(move || {
        browse_until_cancelled(&source, &worker_cancel, RETRY_AFTER, |event| {
            if tx.send_blocking(event).is_err() {
                worker_cancel.cancel();
            }
        });
    });
    if let Err(e) = spawned {
        tracing::warn!("network discovery could not start: {e}");
        return None;
    }
    Some(cx.spawn(async move |this, cx| {
        let _guard = guard;
        while let Ok(event) = rx.recv().await {
            let alive = this.update(cx, |w, cx| {
                w.discovery.apply(event);
                cx.notify();
            });
            if alive.is_err() {
                return;
            }
        }
    }))
}

impl Workspace {
    /// Starts or stops discovery to match the setting (R7); stopping also drops the found servers.
    pub(crate) fn sync_discovery(&mut self, cx: &mut Context<Self>) {
        let on = cx.global::<Settings>().show_network_devices;
        if on == self.discovery.task.is_some() {
            return;
        }
        self.discovery.servers.clear();
        self.discovery.task = if on { start_discovery(cx) } else { None };
        cx.notify();
    }

    /// Asks macOS to mount `url` (it shows its own sign-in and volume picker). Mounted: recorded in the
    /// server history and the current tab opens the first share (or the share already mounted);
    /// cancelled: nothing; failed: the status line says why (R22, R24, T14). Does nothing while `url`
    /// is still connecting, so a double click connects once. Without an answer the row stops showing
    /// `Connecting…` after `CONNECT_PATIENCE`; a late outcome still counts.
    pub(crate) fn connect_server(&mut self, url: &str, cx: &mut Context<Self>) {
        if self.discovery.connecting.contains(url) {
            return;
        }
        let outcome = match platform::connect_to_server(url) {
            Ok(outcome) => outcome,
            Err(e) => return self.notify_status(e, cx),
        };
        self.discovery.connecting.insert(url.to_owned());
        // The host only: a typed address may hold a password.
        let connecting = SharedString::from(format!("Connecting to {}…", servers::host(url)));
        self.notify_status(connecting.clone(), cx);
        let url = url.to_owned();
        cx.spawn(async move |this, cx| {
            let received = match outcome.recv().with_timeout(CONNECT_PATIENCE, cx.background_executor()).await {
                Ok(received) => received,
                Err(Timeout) => {
                    let _ = this.update(cx, |w, cx| w.stop_connecting(&url, &connecting, cx));
                    outcome.recv().await
                }
            };
            let outcome = received.unwrap_or(ConnectOutcome::Cancelled);
            let _ = this.update(cx, |w, cx| w.finish_connect(&url, outcome, &connecting, cx));
        })
        .detach();
    }

    fn stop_connecting(&mut self, url: &str, connecting: &SharedString, cx: &mut Context<Self>) {
        self.discovery.connecting.remove(url);
        if self.status.as_ref() == Some(connecting) {
            self.status = None;
        }
        cx.notify();
    }

    fn finish_connect(&mut self, url: &str, outcome: ConnectOutcome, connecting: &SharedString, cx: &mut Context<Self>) {
        self.stop_connecting(url, connecting, cx);
        match outcome {
            ConnectOutcome::Mounted(mount_points) => {
                record_connect(url, cx);
                let share = mount_points.into_iter().next().or_else(|| existing_mount(&self.volumes, url).map(|m| m.path.clone()));
                if let Some(share) = share {
                    self.navigate(share, cx);
                }
                // The new share row shows now instead of at the next poll.
                Self::refresh_volumes_now(cx);
            }
            ConnectOutcome::Cancelled => {}
            ConnectOutcome::Failed(e) => self.status = Some(e.into()),
        }
        cx.notify();
    }

    /// The volume holding `path` (the deepest one) when it is ejectable; matched like `mount_of`
    /// (without case, through the data firmlink), no filesystem call.
    pub(crate) fn ejectable_volume(&self, path: &Path) -> Option<&Mount> {
        mount_of(&self.volumes, path).filter(|m| m.ejectable)
    }

    /// The ejectable volume holding the tab's location, directly or through a symlink (T20). Runs at
    /// every frame, so it only uses the location resolved after the navigation.
    pub(crate) fn location_volume(&self) -> Option<&Mount> {
        let tab = self.tab();
        self.ejectable_volume(&tab.location).or_else(|| self.ejectable_volume(tab.resolved_location.as_deref()?))
    }

    /// Resolves the locations of the visible tabs through symlinks, each on its own thread, once per
    /// navigation (T20). The resolver never touches a network share, but a local disk can still stall:
    /// at most one resolve per tab runs, and when it ends on a location the tab has left, the tab's
    /// current location is resolved next (the newest wins, nothing piles up).
    pub(crate) fn resolve_visible_tabs(&mut self, cx: &mut Context<Self>) {
        for id in self.panes.iter().map(|p| p.tab().id).collect::<Vec<_>>() {
            self.resolve_tab(id, cx);
        }
    }

    /// The pool for work on `path` (T20): the isolated one on a network mount, also when `path` is at,
    /// below or above a visible tab's location that resolved onto one through a symlink. Memory only.
    pub(crate) fn pool_for(&self, path: &Path) -> &'static Pool {
        let resolved_on_network = |t: &Tab| t.resolved_location.as_deref().is_some_and(is_network_path);
        if is_network_path(path) || self.tabs_around(path).any(resolved_on_network) { pool::remote() } else { pool::local() }
    }

    /// Whether `dir` may be watched: `watch` stats it on the UI thread, so never on a network mount,
    /// and only once each visible tab around it has resolved its location onto a local disk.
    pub(crate) fn may_watch(&self, dir: &Path) -> bool {
        let resolved_locally = |t: &Tab| t.resolved_location.as_deref().is_some_and(|r| !is_network_path(r));
        !is_network_path(dir) && self.tabs_around(dir).all(resolved_locally)
    }

    /// Visible tabs whose location is `path`, lies below it or above it.
    fn tabs_around<'a>(&'a self, path: &'a Path) -> impl Iterator<Item = &'a Tab> {
        self.panes.iter().map(|p| p.tab()).filter(move |t| path.starts_with(&t.location) || t.location.starts_with(path))
    }

    fn resolve_tab(&mut self, id: TabId, cx: &mut Context<Self>) {
        let Some(tab) = self.panes.iter().flat_map(|p| &p.tabs).find(|t| t.id == id) else { return };
        if tab.resolved_location.is_some() || !self.resolving.insert(id) {
            return;
        }
        let location = tab.location.clone();
        let (tx, rx) = async_channel::bounded(1);
        let path = location.clone();
        let spawned = std::thread::Builder::new().name("wf-resolve".into()).spawn(move || {
            let _ = tx.send_blocking(resolve(&path));
        });
        if let Err(e) = spawned {
            tracing::warn!("resolving the location could not start: {e}");
            self.resolving.remove(&id);
            return;
        }
        cx.spawn(async move |this, cx| {
            let resolved = rx.recv().await.ok();
            let _ = this.update(cx, |w, cx| {
                w.resolving.remove(&id);
                let mut tabs = w.panes.iter_mut().flat_map(|p| p.tabs.iter_mut());
                let Some(tab) = tabs.find(|t| t.id == id) else { return };
                if tab.location != location {
                    return w.resolve_tab(id, cx);
                }
                tab.resolved_location = resolved;
                // Watching the tab's folders and the terminal's pool waited for this.
                w.refresh_visible(cx);
                w.pick_terminal_pool(cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// Unmounts the volume at `volume` on its own thread (T20), so stalled listings on the worker pools
    /// cannot hold it up; while it runs, another eject of the same volume from any window does
    /// nothing. Ejected: every tab inside it, in all windows, moves to the home folder and forgets its
    /// history inside. Failed (e.g. a file or a terminal is open in it): the status line says why and
    /// nothing moves; a terminal session stays as it is.
    pub(crate) fn eject(&mut self, volume: &Path, cx: &mut Context<Self>) {
        let Some(name) = self.volumes.iter().find(|m| m.path == volume).map(Mount::name) else { return };
        if !cx.default_global::<Ejecting>().0.insert(volume.to_path_buf()) {
            return;
        }
        let ejecting = SharedString::from(format!("Ejecting {name}…"));
        self.notify_status(ejecting.clone(), cx);
        let history = self.history_of_all_windows(cx);
        let path = volume.to_path_buf();
        let (tx, rx) = async_channel::bounded(1);
        let target = path.clone();
        // Resolved before the eject: afterwards a symlink into the volume no longer resolves.
        let spawned = std::thread::Builder::new().name("wf-eject".into()).spawn(move || {
            let inside = paths_inside(&target, history);
            let _ = tx.send_blocking((platform::eject_volume(&target), inside));
        });
        if let Err(e) = spawned {
            tracing::warn!("eject could not start: {e}");
        }
        cx.spawn(async move |this, cx| {
            let (result, inside) = rx.recv().await.unwrap_or_else(|_| (Err("the eject stopped".into()), HashSet::new()));
            // Outside any workspace update: every window's workspace is updated in turn. The guard
            // is released here, not in this window, which may have closed meanwhile.
            cx.update(|cx| {
                cx.default_global::<Ejecting>().0.remove(&path);
                let _ = this.update(cx, |w, cx| w.clear_status(&ejecting, cx));
                match result {
                    Ok(()) => {
                        for ws in crate::ui::shell::windows::main_workspaces(cx) {
                            ws.update(cx, |w, cx| w.leave_volume(&path, &inside, cx));
                        }
                    }
                    Err(e) => {
                        let message = eject_error(&name, &e, terminal_inside(&path, cx));
                        let _ = this.update(cx, |w, cx| w.notify_status(message, cx));
                    }
                }
            });
        })
        .detach();
    }

    fn clear_status(&mut self, shown: &SharedString, cx: &mut Context<Self>) {
        if self.status.as_ref() == Some(shown) {
            self.status = None;
        }
        cx.notify();
    }

    /// Every folder a tab of any window shows or can go Back or Forward to.
    fn history_of_all_windows(&self, cx: &Context<Self>) -> HashSet<PathBuf> {
        let own = cx.entity_id();
        let mut paths: HashSet<PathBuf> = self.history().cloned().collect();
        for ws in crate::ui::shell::windows::main_workspaces(cx).into_iter().filter(|ws| ws.entity_id() != own) {
            paths.extend(ws.read(cx).history().cloned());
        }
        paths
    }

    fn history(&self) -> impl Iterator<Item = &PathBuf> {
        self.panes.iter().flat_map(|p| &p.tabs).flat_map(|t| std::iter::once(&t.location).chain(&t.back).chain(&t.forward))
    }

    /// Moves every tab inside the ejected `volume` to the home folder and drops the folders inside it
    /// from Back and Forward; the sidebar drops the volume at once. `inside` holds the paths that lead
    /// into it through a symlink, resolved before the eject.
    fn leave_volume(&mut self, volume: &Path, inside: &HashSet<PathBuf>, cx: &mut Context<Self>) {
        let gone = |p: &PathBuf| p.starts_with(volume) || inside.contains(p);
        let home = self.home.clone();
        let mut moved = false;
        for tab in self.panes.iter_mut().flat_map(|p| p.tabs.iter_mut()) {
            if gone(&tab.location) {
                moved |= tab.navigate(home.clone());
            }
            tab.back.retain(|p| !gone(p));
            tab.forward.retain(|p| !gone(p));
        }
        if moved {
            self.after_location_change(cx);
        }
        Self::refresh_volumes_now(cx);
    }

    pub(crate) fn network_rows(&self, cx: &App) -> Vec<NetworkRow> {
        let mut rows = network_rows(&self.volumes, self.discovery.servers.values(), cx.global::<ServerStore>().0.entries());
        for row in &mut rows {
            row.connecting = row.url().is_some_and(|url| self.discovery.connecting.contains(url));
        }
        rows
    }
}

/// `path` with symlinks resolved; a network share is never touched for it.
fn resolve(path: &Path) -> PathBuf {
    #[cfg(test)]
    test_resolves::record(path);
    resolve_links(path)
}

/// The `paths` inside `volume`, directly or through a symlink; resolving never touches a share.
fn paths_inside(volume: &Path, paths: HashSet<PathBuf>) -> HashSet<PathBuf> {
    let volume_resolved = resolve_links(volume);
    paths.into_iter().filter(|p| p.starts_with(volume) || resolve_links(p).starts_with(&volume_resolved)).collect()
}

/// Status line text after a failed eject; macOS's reason does not name a terminal, so that is added.
fn eject_error(name: &str, reason: &str, terminal_inside: bool) -> String {
    let hint = if terminal_inside { " A terminal session is open in it." } else { "" };
    format!("Could not eject {name}: {reason}{hint}")
}

/// True when a terminal session in any window last reported a folder inside `volume`.
fn terminal_inside(volume: &Path, cx: &App) -> bool {
    crate::ui::shell::windows::main_workspaces(cx)
        .iter()
        .filter_map(|ws| ws.read(cx).terminal.clone())
        .any(|t| t.read(cx).has_session_in(volume))
}

/// The always-visible eject button of a volume row (T20): a real Button, so Tab reaches it and
/// VoiceOver reads "Eject {name}".
pub(crate) fn eject_button(volume: &Mount, cx: &mut Context<Workspace>) -> Button {
    let label = SharedString::from(format!("Eject {}", volume.name()));
    let path = volume.path.clone();
    Button::new(SharedString::from(format!("eject-{}", path.display())))
        .ghost()
        .xsmall()
        .icon(icon("eject"))
        .accessibility_label(label.clone())
        .tooltip(label)
        .on_click(cx.listener(move |w, _, _, cx| {
            cx.stop_propagation();
            w.eject(&path, cx);
        }))
}

/// The NETWORK rows as sidebar items: a share row (indented under its server) opens the share, a
/// server row connects. A share row has an eject button and an Eject menu item.
pub(crate) fn network_items(w: &Workspace, loc: &Path, row_h: Pixels, p: &Palette, cx: &mut Context<Workspace>) -> Vec<AnyElement> {
    w.network_rows(cx)
        .into_iter()
        .map(|row| match row.kind.clone() {
            NetworkRowKind::Mounted(path) => {
                let name = SharedString::from(row.name.clone());
                let selector = format!("net-{}", path.display());
                let eject = w.volumes.iter().find(|m| m.path == path).map(|m| eject_button(m, cx));
                let (ws, menu_path) = (cx.entity().downgrade(), path.clone());
                sidebar_item(selector.clone().into(), icon("network"), name.clone(), loc == path, row_h, p)
                    .pl(px(SHARE_INDENT))
                    .aria_label(label_network_row(&row))
                    .debug_selector(move || selector.clone())
                    .tooltip(full_name_tooltip(name))
                    .on_click(cx.listener(move |w, _, window, cx| {
                        w.navigate(path.clone(), cx);
                        w.focus_browser(window, cx);
                    }))
                    .children(eject)
                    .context_menu(move |menu, _, _| {
                        let (ws, path) = (ws.clone(), menu_path.clone());
                        menu.item(glyph_item("Eject", "eject").on_click(move |_, _, cx| {
                            let _ = ws.update(cx, |w, cx| w.eject(&path, cx));
                        }))
                    })
                    .into_any_element()
            }
            NetworkRowKind::Discovered { ref server, .. } => server_item(format!("net-found-{server}"), &row, false, row_h, p, cx),
            NetworkRowKind::Saved { ref url } => server_item(format!("net-saved-{url}"), &row, true, row_h, p, cx),
            NetworkRowKind::MountSource { .. } => server_item(format!("net-server-{}", row.name), &row, false, row_h, p, cx),
        })
        .collect()
}

/// Long names are truncated in the sidebar; the tooltip shows them whole (Design T1).
fn full_name_tooltip(name: SharedString) -> impl Fn(&mut Window, &mut App) -> AnyView {
    move |window, cx| gpui_kit::component::tooltip::Tooltip::new(name.clone()).build(window, cx)
}

/// A server row: a click connects (not while connecting; with shares mounted macOS offers the
/// others); right-click offers Connect (not while connecting), Copy Address and, for a saved one,
/// Rename… (SFTP only, T-389) and Remove from Saved (R26). A saved row's tooltip adds its address,
/// so a server's own name never hides which host it is.
fn server_item(id: String, row: &NetworkRow, saved: bool, row_h: Pixels, p: &Palette, cx: &mut Context<Workspace>) -> AnyElement {
    let (name, connecting) = (SharedString::from(row.name.clone()), row.connecting);
    let address = match &row.kind {
        NetworkRowKind::Saved { url } => Some(SharedString::from(url.clone())),
        _ => None,
    };
    let tip = address.as_ref().map_or_else(|| name.clone(), |url| format!("{name}, {url}").into());
    let selector = id.clone();
    let item = sidebar_item(id.into(), icon("network"), name.clone(), false, row_h, p)
        .test_support()
        .when(row.mounted == 0, |d| d.text_color(p.sidebar_muted))
        .aria_label(label_network_row(row))
        .when_some(address, |d, url| d.aria_description(url))
        .debug_selector(move || selector.clone())
        .tooltip(full_name_tooltip(tip))
        .when(saved, |d| d.child(icon("star").xsmall().text_color(p.sidebar_muted)))
        .when(connecting, |d| d.child(div().flex_none().text_xs().child("Connecting…")));
    let Some(url) = row.url().map(str::to_owned) else { return item.into_any_element() };
    let ws = cx.entity().downgrade();
    let click_url = url.clone();
    item.when(!connecting, |d| d.on_click(cx.listener(move |w, _, window, cx| w.connect_address(&click_url, window, cx))))
        .context_menu(move |menu, _, cx| {
            // Read when the menu opens: the row may have started connecting since it was drawn.
            let connecting = ws.upgrade().is_some_and(|w| w.read(cx).discovery.connecting.contains(&url));
            let (connect_ws, copy_ws, rename_ws) = (ws.clone(), ws.clone(), ws.clone());
            let (connect_url, copy_url, unsave_url, rename_url) = (url.clone(), url.clone(), url.clone(), url.clone());
            let shown = name.to_string();
            menu.when(!connecting, |m| {
                m.item(glyph_item("Connect", "plug").on_click(move |_, window, cx| {
                    let _ = connect_ws.update(cx, |w, cx| w.connect_address(&connect_url, window, cx));
                }))
            })
            .item(glyph_item("Copy Address", "copy").on_click(move |_, _, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(copy_url.clone()));
                let _ = copy_ws.update(cx, |w, cx| w.notify_status("Address copied", cx));
            }))
            .when(saved && is_sftp(&url), |m| {
                m.item(glyph_item("Rename…", "pencil").on_click(move |_, window, cx| {
                    let _ = rename_ws.update(cx, |w, cx| w.rename_server(rename_url.clone(), shown.clone(), window, cx));
                }))
            })
            .when(saved, |m| {
                m.separator().item(
                    glyph_item("Remove from Saved", "star-off")
                        .on_click(move |_, _, cx| update_servers(cx, |s| s.set_saved(&unsave_url, false, now_secs()))),
                )
            })
        })
        .into_any_element()
}

/// Counts `resolve` calls per path, so a test can prove render never resolves (T20); `hold` makes
/// resolves wait (a stalled disk) until `release`.
#[cfg(test)]
pub(crate) mod test_resolves {
    use std::path::{Path, PathBuf};
    use std::sync::{Condvar, Mutex};

    static RESOLVED: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());
    static HELD: (Mutex<bool>, Condvar) = (Mutex::new(false), Condvar::new());

    pub(super) fn record(path: &Path) {
        RESOLVED.lock().unwrap().push(path.to_path_buf());
        let (held, released) = &HELD;
        let _unused = released.wait_while(held.lock().unwrap(), |held| *held).unwrap();
    }

    pub(crate) fn count(path: &Path) -> usize {
        RESOLVED.lock().unwrap().iter().filter(|p| *p == path).count()
    }

    pub(crate) fn hold(on: bool) {
        *HELD.0.lock().unwrap() = on;
        HELD.1.notify_all();
    }
}
