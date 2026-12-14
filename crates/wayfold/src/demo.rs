//! Demo mode for README screenshots (`scripts/screenshots.sh`). `WAYFOLD_DEMO=<dir>` runs the app on
//! the prepared folder `<dir>` only: home is `<dir>/home`, the shell config is `<dir>/zsh`, and the
//! volumes and network servers come from `<dir>/demo.json` instead of the mount table and Bonjour.
//! Trash, pasteboard, connect and eject go to the test seams, so nothing touches the user's data.
//! `WAYFOLD_DEMO_OPEN=wayfold::OpenSettings,…` runs actions on the first window after start;
//! `demo::SettingsOnAppearance` in that list makes Settings open on its Appearance tab.

use crate::ui::remote::network::DiscoverySource;
use gpui_kit::{AnyWindowHandle, App};
use serde::Deserialize;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};
use std::time::Duration;
use wayfold_core::fs::Mount;
use wayfold_core::remote::net::{NetworkServer, Protocol, ServerEvent, ServerList};
use wayfold_core::{ops, platform};

/// How long the startup actions wait for the first listing to show.
// shortcut: a fixed wait instead of watching the listing; enough for the small demo folders.
const OPEN_DELAY: Duration = Duration::from_millis(1500);

/// A `WAYFOLD_DEMO_OPEN` name that is no action: the next Settings opens on its Appearance tab.
const SETTINGS_ON_APPEARANCE: &str = "demo::SettingsOnAppearance";

struct Demo {
    dir: PathBuf,
    shown_home: PathBuf,
    servers: Vec<NetworkServer>,
}

static DEMO: RwLock<Option<Arc<Demo>>> = RwLock::new(None);

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DemoFile {
    /// What the path bar shows for `<dir>/home`, e.g. `/Users/alex`.
    shown_home: PathBuf,
    #[serde(default)]
    mounts: Vec<DemoMount>,
    #[serde(default)]
    servers: Vec<DemoServer>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DemoMount {
    /// Relative paths are inside `<dir>`.
    path: PathBuf,
    #[serde(default = "local_fs")]
    fs_type: String,
    /// For a network share: where it is mounted from, e.g. `//alex@nas._smb._tcp.local/Media`.
    #[serde(default)]
    source: String,
    #[serde(default = "yes")]
    local: bool,
    #[serde(default)]
    ejectable: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DemoServer {
    name: String,
    /// DNS-SD service type, e.g. `_smb._tcp`.
    service: String,
    host: String,
    port: u16,
}

fn local_fs() -> String {
    "apfs".into()
}

fn yes() -> bool {
    true
}

/// Turns demo mode on when `WAYFOLD_DEMO` is set. Call it first in `main`, before any thread starts.
/// A broken demo folder stops the app: running on the real disk instead would defeat the point.
pub fn init() {
    let Some(dir) = std::env::var_os("WAYFOLD_DEMO").filter(|d| !d.is_empty()) else { return };
    if let Err(e) = start(Path::new(&dir)) {
        eprintln!("WAYFOLD_DEMO: {e}");
        std::process::exit(2);
    }
}

fn start(dir: &Path) -> Result<(), String> {
    let dir = dir.canonicalize().map_err(|e| format!("{}: {e}", dir.display()))?;
    let tmp = dir.join("tmp");
    std::fs::create_dir_all(&tmp).map_err(|e| format!("{}: {e}", tmp.display()))?;
    // SAFETY: `init` runs first in `main`, while the process has a single thread.
    unsafe {
        std::env::set_var("HOME", dir.join("home"));
        // The demo zshrc sets a neutral prompt, so no user name, host name or shell config shows.
        std::env::set_var("ZDOTDIR", dir.join("zsh"));
        std::env::set_var("SHELL", "/bin/zsh");
        std::env::set_var("TMPDIR", &tmp);
        if std::env::var_os("WAYFOLD_DATA_DIR").is_none() {
            std::env::set_var("WAYFOLD_DATA_DIR", dir.join("data"));
        }
    }
    install(&dir)
}

/// Loads `<dir>/demo.json` and routes mounts, Trash, pasteboard, connect and eject away from the
/// user's system; git looks for repositories inside `<dir>` only. Discovery and the path bar read
/// the installed demo.
pub(crate) fn install(dir: &Path) -> Result<(), String> {
    let file = dir.join("demo.json");
    let text = std::fs::read_to_string(&file).map_err(|e| format!("{}: {e}", file.display()))?;
    let demo: DemoFile = serde_json::from_str(&text).map_err(|e| format!("{}: {e}", file.display()))?;
    let servers = resolve_servers(&demo.servers)?;
    let mounts = demo.mounts.into_iter().map(|m| to_mount(m, dir)).collect();
    wayfold_core::fs::use_fixed_mounts(Some(mounts));
    ops::use_test_trash(Some(dir.join("trash")));
    platform::clipboard::use_test_pasteboard(Some("wayfold-demo"));
    platform::use_test_connect(true);
    platform::use_test_eject(true);
    wayfold_core::git::use_ceiling(Some(dir.to_owned()));
    *DEMO.write().unwrap_or_else(|e| e.into_inner()) = Some(Arc::new(Demo { dir: dir.to_owned(), shown_home: demo.shown_home, servers }));
    Ok(())
}

/// Ends a demo installed by a test; the other seams are reset by the test's `Env`.
#[cfg(test)]
pub(crate) fn uninstall() {
    wayfold_core::fs::use_fixed_mounts(None);
    wayfold_core::git::use_ceiling(None);
    *DEMO.write().unwrap_or_else(|e| e.into_inner()) = None;
}

fn current() -> Option<Arc<Demo>> {
    DEMO.read().unwrap_or_else(|e| e.into_inner()).clone()
}

pub(crate) fn is_active() -> bool {
    current().is_some()
}

fn to_mount(m: DemoMount, dir: &Path) -> Mount {
    Mount {
        path: dir.join(m.path),
        fs_type: m.fs_type,
        source: m.source,
        local: m.local,
        user_visible: true,
        ejectable: !m.local || m.ejectable,
        free: None,
        total: None,
    }
}

/// One server per name, with all its services, as Bonjour would report them.
fn resolve_servers(servers: &[DemoServer]) -> Result<Vec<NetworkServer>, String> {
    let mut list = ServerList::new();
    let mut resolved = BTreeMap::new();
    for s in servers {
        let protocol =
            Protocol::from_service_type(&s.service).ok_or_else(|| format!("server {}: unknown service {}", s.name, s.service))?;
        list.found(&s.name, protocol, 1);
        match list.resolved(&s.name, protocol, &s.host, s.port) {
            Some(ServerEvent::Updated(server)) => resolved.insert(s.name.clone(), server),
            _ => return Err(format!("server {}: invalid host {}", s.name, s.host)),
        };
    }
    Ok(resolved.into_values().collect())
}

/// The demo's servers instead of a Bonjour browse; None outside demo mode.
pub(crate) fn discovery_source() -> Option<DiscoverySource> {
    let servers = current()?.servers.clone();
    Some(Arc::new(move |cancel, report| {
        for server in &servers {
            report(ServerEvent::Updated(server.clone()));
        }
        while !cancel.is_cancelled() {
            std::thread::sleep(Duration::from_millis(200));
        }
        Ok(())
    }))
}

/// `path` as the UI shows it: in demo mode the demo home reads as `shown_home` and the demo volumes
/// as `/Volumes`, so the real location of the demo folder never shows.
pub(crate) fn shown_path(path: &Path) -> String {
    shown_location(path).display().to_string()
}

/// `path` with the demo home and volumes under their shown names (see `shown_path`).
pub(crate) fn shown_location(path: &Path) -> PathBuf {
    map_demo_roots(path, true)
}

/// The real path of a shown one, the reverse of `shown_location`: where a click on a crumb or a
/// typed shown path leads.
pub(crate) fn real_location(shown: &Path) -> PathBuf {
    map_demo_roots(shown, false)
}

/// Whether `path` lies outside the demo folder in demo mode: the UI neither leads there nor lists it.
pub(crate) fn is_outside(path: &Path) -> bool {
    current().is_some_and(|demo| !path.starts_with(&demo.dir))
}

fn map_demo_roots(path: &Path, to_shown: bool) -> PathBuf {
    let Some(demo) = current() else { return path.to_path_buf() };
    [(demo.dir.join("home"), demo.shown_home.clone()), (demo.dir.join("volumes"), PathBuf::from("/Volumes"))]
        .into_iter()
        .find_map(|(real, shown)| {
            let (from, to) = if to_shown { (real, shown) } else { (shown, real) };
            let rest = path.strip_prefix(from).ok()?;
            Some(if rest.as_os_str().is_empty() { to } else { to.join(rest) })
        })
        .unwrap_or_else(|| path.to_path_buf())
}

/// Runs the actions named in `WAYFOLD_DEMO_OPEN` (comma separated, e.g. `wayfold::ToggleTerminal`) on
/// `window` once the first listing had time to show. An unknown name stops the app, so a typo in a
/// screenshot scene cannot pass unnoticed.
pub fn run_startup_actions(window: AnyWindowHandle, cx: &mut App) {
    let Ok(names) = std::env::var("WAYFOLD_DEMO_OPEN") else { return };
    if !is_active() {
        return;
    }
    let mut actions = vec![];
    for name in names.split(',').map(str::trim).filter(|n| !n.is_empty()) {
        // No action opens Settings on a tab; the title bar's Appearance button does it by click.
        if name == SETTINGS_ON_APPEARANCE {
            crate::ui::settings::open_next_on_appearance(cx);
            continue;
        }
        match cx.build_action(name, None) {
            Ok(action) => actions.push(action),
            Err(e) => {
                eprintln!("WAYFOLD_DEMO_OPEN: {name}: {e}");
                std::process::exit(2);
            }
        }
    }
    cx.spawn(async move |cx| {
        cx.background_executor().timer(OPEN_DELAY).await;
        for action in actions {
            let _ = window.update(cx, |_, window, cx| window.dispatch_action(action, cx));
        }
    })
    .detach();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn servers_resolve_one_per_name_and_bad_entries_are_refused() {
        let server =
            |name: &str, service: &str, host: &str| DemoServer { name: name.into(), service: service.into(), host: host.into(), port: 445 };

        let servers = resolve_servers(&[server("nas", "_smb._tcp", "nas.local"), server("nas", "_afpovertcp._tcp", "nas.local")]).unwrap();

        assert_eq!(servers.len(), 1, "two services of one server give one row");
        assert_eq!(servers[0].services().len(), 2);
        assert!(resolve_servers(&[server("nas", "_http._tcp", "nas.local")]).is_err(), "unknown service");
        assert!(resolve_servers(&[server("nas", "_smb._tcp", "nas local/x")]).is_err(), "host that is no DNS name");
    }
}
