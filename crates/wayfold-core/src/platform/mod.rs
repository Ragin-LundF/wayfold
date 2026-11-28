//! macOS services behind one module (03-architecture "Native and terminal services").
//! External programs are started with argument vectors, never through a shell.

pub mod app_icon;
pub mod bonjour;
pub mod clipboard;
mod netfs;
mod quicklook;
pub mod spotlight;

pub use quicklook::{close_quick_look, quick_look, quick_look_thumbnail};

use objc2::rc::autoreleasepool;
use objc2_app_kit::NSWorkspace;
use objc2_foundation::{
    NSNumber, NSString, NSURL, NSURLBookmarkResolutionOptions, NSURLResourceKey, NSURLVolumeIsEjectableKey, NSURLVolumeIsInternalKey,
    NSURLVolumeIsRemovableKey,
};
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// Local UTC offset in seconds at the given Unix time (per timestamp, so DST is right).
pub fn utc_offset(unix_secs: i64) -> i64 {
    let t = unix_secs as libc::time_t;
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    // SAFETY: both pointers are valid for the call; localtime_r is the thread-safe variant.
    if unsafe { libc::localtime_r(&t, &mut tm) }.is_null() { 0 } else { tm.tm_gmtoff as i64 }
}

/// Open with the default application (F05) via LaunchServices.
pub fn open_default(path: &Path) -> io::Result<()> {
    run_open(&[], path)
}

/// Open with a chosen application bundle.
pub fn open_with(path: &Path, app: &Path) -> io::Result<()> {
    run_open(&["-a".as_ref(), app.as_os_str()], path)
}

fn run_open(args: &[&std::ffi::OsStr], path: &Path) -> io::Result<()> {
    let status = Command::new("/usr/bin/open").args(args).arg("--").arg(path).stdin(Stdio::null()).status()?;
    if status.success() { Ok(()) } else { Err(io::Error::other(format!("open exited with {status}"))) }
}

/// Applications registered to open `path`, default first (Open With list).
pub fn list_open_with(path: &Path) -> Vec<PathBuf> {
    let Some(url) = NSURL::from_file_path(path) else { return vec![] };
    let ws = NSWorkspace::sharedWorkspace();
    let default = ws.URLForApplicationToOpenURL(&url).and_then(|u| u.to_file_path());
    let mut apps: Vec<PathBuf> = ws.URLsForApplicationsToOpenURL(&url).iter().filter_map(|u| u.to_file_path()).collect();
    if let Some(d) = default {
        apps.retain(|a| a != &d);
        apps.insert(0, d);
    }
    apps
}

/// Finder, the system's folder handler and the way back from Wayfold (spec 09).
pub const FINDER_APP: &str = "/System/Library/CoreServices/Finder.app";

/// Any plain folder that exists on every Mac: LaunchServices picks handlers by content type, and
/// this one is `public.folder` (unlike `/`, a volume).
const FOLDER_SAMPLE: &str = "/Applications";

/// The app that opens folders now, e.g. Finder.app (spec 09, R3). Read-only.
pub fn folder_handler() -> Option<PathBuf> {
    let url = NSURL::from_file_path(Path::new(FOLDER_SAMPLE))?;
    NSWorkspace::sharedWorkspace().URLForApplicationToOpenURL(&url)?.to_file_path()
}

/// Asks LaunchServices to open folders with `app` from now on. This changes a system setting, so
/// call it only on an explicit click (R4). Asynchronous: read `folder_handler` again for the result.
pub fn set_folder_handler(app: &Path) {
    let (Some(app), Some(sample)) = (NSURL::from_file_path(app), NSURL::from_file_path(Path::new(FOLDER_SAMPLE))) else { return };
    NSWorkspace::sharedWorkspace().setDefaultApplicationAtURL_toOpenContentTypeOfFileAtURL_completionHandler(&app, &sample, None);
}

/// Resolve a symlink or Finder alias to its original (F05 "reveal original").
pub fn resolve_original(path: &Path) -> Option<PathBuf> {
    let md = std::fs::symlink_metadata(path).ok()?;
    if md.file_type().is_symlink() {
        let target = std::fs::read_link(path).ok()?;
        let abs = if target.is_absolute() { target } else { path.parent()?.join(target) };
        return Some(abs);
    }
    let url = NSURL::from_file_path(path)?;
    let resolved = NSURL::URLByResolvingAliasFileAtURL_options_error(
        &url,
        NSURLBookmarkResolutionOptions::WithoutUI | NSURLBookmarkResolutionOptions::WithoutMounting,
    )
    .ok()?
    .to_file_path()?;
    (resolved != path).then_some(resolved)
}

/// Trimmed `address` when its scheme is on the server allow-list (R01); also guards stored history.
pub fn check_server_address(address: &str) -> Result<&str, String> {
    let address = address.trim();
    let scheme = address.split("://").next().unwrap_or_default().to_ascii_lowercase();
    if !address.contains("://") || !["smb", "nfs", "afp", "ftp", "http", "https", "webdav", "davs"].contains(&scheme.as_str()) {
        return Err("Use a server address like smb://host/share, nfs://host/path or https://host/webdav".into());
    }
    Ok(address)
}

/// How a server connect ended (spec 10 T14).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConnectOutcome {
    /// The mounted shares' paths, in macOS's order (empty when macOS names none).
    Mounted(Vec<PathBuf>),
    /// The user closed the sign-in or volume picker.
    Cancelled,
    /// A message for the status line.
    Failed(String),
}

/// Addresses received and the outcome every connect gets while the test seam is on; `None` holds the
/// outcomes back (their senders wait in `held`).
struct TestConnect {
    log: Vec<String>,
    outcome: Option<ConnectOutcome>,
    held: Vec<async_channel::Sender<ConnectOutcome>>,
}

static TEST_CONNECT: std::sync::Mutex<Option<TestConnect>> = std::sync::Mutex::new(None);

fn test_connect() -> std::sync::MutexGuard<'static, Option<TestConnect>> {
    TEST_CONNECT.lock().unwrap_or_else(|e| e.into_inner())
}

/// Test seam: while on, `connect_to_server` records valid addresses (see `test_connects`) and reports
/// the scripted outcome (default: mounted, no mount point) instead of mounting; off switches back.
/// Only tests and demo mode (`WAYFOLD_DEMO`) call this; otherwise every connect mounts.
pub fn use_test_connect(on: bool) {
    *test_connect() = on.then(|| TestConnect { log: vec![], outcome: Some(ConnectOutcome::Mounted(vec![])), held: vec![] });
}

/// Test seam: the outcome later connects report while `use_test_connect` is on.
pub fn script_test_connect(outcome: ConnectOutcome) {
    if let Some(t) = test_connect().as_mut() {
        t.outcome = Some(outcome);
    }
}

/// Test seam: later connects get no outcome, as when macOS never answers, until `release_test_connects`.
pub fn hold_test_connects() {
    if let Some(t) = test_connect().as_mut() {
        t.outcome = None;
    }
}

/// Test seam: every held connect reports `outcome` now.
pub fn release_test_connects(outcome: ConnectOutcome) {
    if let Some(t) = test_connect().as_mut() {
        for tx in t.held.drain(..) {
            let _ = tx.try_send(outcome.clone());
        }
    }
}

/// Addresses `connect_to_server` received while the test seam was on.
pub fn test_connects() -> Vec<String> {
    test_connect().as_ref().map(|t| t.log.clone()).unwrap_or_default()
}

/// Mounts a server URL through NetFS; macOS shows its own sign-in and volume picker (R01, T14), and
/// unlike `openURL` Finder stays closed. Err for an address off the allow-list; otherwise the outcome
/// arrives on the returned channel.
pub fn connect_to_server(address: &str) -> Result<async_channel::Receiver<ConnectOutcome>, String> {
    let address = check_server_address(address)?;
    let (tx, rx) = async_channel::bounded(1);
    if let Some(t) = test_connect().as_mut() {
        t.log.push(address.to_string());
        match t.outcome.clone() {
            Some(outcome) => {
                let _ = tx.try_send(outcome);
            }
            None => t.held.push(tx),
        }
        return Ok(rx);
    }
    let url = NSURL::URLWithString(&NSString::from_str(&netfs_address(address))).ok_or("Invalid server address")?;
    // The receiver may be gone (window closed) or already have the outcome: nothing to do then.
    netfs::mount(&url, move |outcome| {
        let _ = tx.try_send(outcome);
    });
    Ok(rx)
}

/// The address NetFS understands: it mounts WebDAV from `http`/`https` URLs, so `webdav://` and
/// `davs://` are rewritten; the server history keeps what the user typed.
fn netfs_address(address: &str) -> String {
    match address.split_once("://") {
        Some((scheme, rest)) if scheme.eq_ignore_ascii_case("webdav") => format!("http://{rest}"),
        Some((scheme, rest)) if scheme.eq_ignore_ascii_case("davs") => format!("https://{rest}"),
        _ => address.to_owned(),
    }
}

/// Volumes `eject_volume` received and the result it reports while the test seam is on.
type TestEject = Option<(Vec<PathBuf>, Result<(), String>)>;

static TEST_EJECT: std::sync::Mutex<TestEject> = std::sync::Mutex::new(None);

fn test_eject() -> std::sync::MutexGuard<'static, TestEject> {
    TEST_EJECT.lock().unwrap_or_else(|e| e.into_inner())
}

/// Test seam: while on, `eject_volume` records the path (see `test_ejects`) and reports the scripted
/// result (default Ok) instead of unmounting anything; off switches back.
pub fn use_test_eject(on: bool) {
    *test_eject() = on.then(|| (vec![], Ok(())));
}

/// Test seam: the result later ejects report while `use_test_eject` is on.
pub fn script_test_eject(result: Result<(), String>) {
    if let Some((_, scripted)) = test_eject().as_mut() {
        *scripted = result;
    }
}

/// Volumes `eject_volume` received while the test seam was on.
pub fn test_ejects() -> Vec<PathBuf> {
    test_eject().as_ref().map(|(log, _)| log.clone()).unwrap_or_default()
}

/// Unmounts and ejects the volume mounted at `path` (spec 10 T20). Blocking (a busy or slow server
/// can take seconds): call it on a worker. Err holds macOS's reason, e.g. that the volume is in use.
pub fn eject_volume(path: &Path) -> Result<(), String> {
    if let Some((log, result)) = test_eject().as_mut() {
        log.push(path.to_owned());
        return result.clone();
    }
    autoreleasepool(|_| {
        let url = NSURL::from_file_path(path).ok_or("Invalid volume path")?;
        NSWorkspace::sharedWorkspace().unmountAndEjectDeviceAtURL_error(&url).map_err(|e| e.localizedDescription().to_string())
    })
}

/// True when macOS treats the local volume at `path` as ejectable: ejectable or removable media, or
/// an external disk. False for internal volumes (a second APFS volume, Boot Camp) and when unknown.
/// Never call it for a network share: the lookup may block on a stalled server.
pub fn local_volume_is_ejectable(path: &Path) -> bool {
    autoreleasepool(|_| {
        let Some(url) = NSURL::from_file_path(path) else { return false };
        let flag = |key: &NSURLResourceKey| {
            let mut value = None;
            // SAFETY: the volume keys below hold NSNumber booleans, which `value` (AnyObject) accepts.
            unsafe { url.getResourceValue_forKey_error(&mut value, key) }.ok()?;
            value?.downcast::<NSNumber>().ok().map(|n| n.boolValue())
        };
        // SAFETY: Foundation's resource key constants are immutable and always initialized.
        let (ejectable, removable, internal) = unsafe { (NSURLVolumeIsEjectableKey, NSURLVolumeIsRemovableKey, NSURLVolumeIsInternalKey) };
        flag(ejectable) == Some(true) || flag(removable) == Some(true) || flag(internal) == Some(false)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn f05_resolves_symlink_original() {
        let t = tempfile::tempdir().unwrap();
        std::fs::write(t.path().join("orig"), b"").unwrap();
        std::os::unix::fs::symlink("orig", t.path().join("link")).unwrap();
        assert_eq!(resolve_original(&t.path().join("link")), Some(t.path().join("orig")));
        assert_eq!(resolve_original(&t.path().join("orig")), None);
    }

    /// Read-only against the real system; `set_folder_handler` is never called in tests (spec 09 T4).
    #[test]
    fn folder_handler_names_an_installed_app() {
        let app = folder_handler().expect("macOS always has a folder handler");
        assert!(app.extension().is_some_and(|e| e == "app") && app.is_dir(), "{}", app.display());
        assert!(Path::new(FINDER_APP).is_dir());
    }

    #[test]
    fn r01_rejects_non_server_addresses() {
        assert!(connect_to_server("rm -rf /").is_err());
        assert!(connect_to_server("file:///etc").is_err());
    }

    #[test]
    fn t14_webdav_schemes_become_http_for_netfs() {
        assert_eq!(netfs_address("webdav://nas/dav"), "http://nas/dav");
        assert_eq!(netfs_address("DAVS://me@nas:5006/dav"), "https://me@nas:5006/dav");
        assert_eq!(netfs_address("smb://webdav/share"), "smb://webdav/share");
        assert_eq!(netfs_address("https://nas/dav"), "https://nas/dav");
    }
}
