//! macOS services behind one module (03-architecture "Native and terminal services").
//! External programs are started with argument vectors, never through a shell.

mod accent;
mod accessibility;
pub mod admin;
pub mod app_icon;
pub mod bonjour;
pub mod clipboard;
mod file_viewer;
mod image_io;
pub mod keychain;
mod media;
mod netfs;
pub mod open_panel;
mod pdf;
mod quicklook;
mod scene;
pub mod share;
pub mod spotlight;

pub use accent::accent_color;
pub use accessibility::{AccessibilityFlags, accessibility_flags, observe_accessibility_flags};
pub use file_viewer::{app_for_bundle_id, file_viewer, own_bundle_id, set_file_viewer};
#[cfg(test)]
pub(crate) use image_io::tests::png_header;
pub use image_io::{DecodedImage, TOO_LARGE, decode_image, decode_image_covering, decode_image_data};
pub use media::{MediaAsset, MediaPlayerView};
pub use objc2::MainThreadMarker;
pub use pdf::{PdfDocument, PdfView};
pub(crate) use quicklook::wait_or_kill;
pub use quicklook::{close_quick_look, document_thumbnail, quick_look, quick_look_thumbnail};
pub use scene::{MAX_MODEL_BYTES, ModelScene, ModelView};

use objc2::rc::autoreleasepool;
use objc2_app_kit::{NSEvent, NSWorkspace};
use objc2_foundation::{
    NSNumber, NSString, NSURL, NSURLBookmarkResolutionOptions, NSURLResourceKey, NSURLVolumeIsEjectableKey, NSURLVolumeIsInternalKey,
    NSURLVolumeIsRemovableKey,
};
use std::ffi::OsStr;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

/// Local UTC offset in seconds at the given Unix time (per timestamp, so DST is right).
pub fn utc_offset(unix_secs: i64) -> i64 {
    let t = unix_secs as libc::time_t;
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    // SAFETY: both pointers are valid for the call; localtime_r is the thread-safe variant.
    if unsafe { libc::localtime_r(&t, &mut tm) }.is_null() { 0 } else { tm.tm_gmtoff as i64 }
}

/// The account's full name ("Ada Lovelace"): the GECOS field up to its first comma, trimmed; `None`
/// when the account has none.
pub fn full_user_name() -> Option<String> {
    gecos_name(&account_field(AccountField::Gecos)?)
}

fn gecos_name(gecos: &[u8]) -> Option<String> {
    let name = String::from_utf8_lossy(gecos.split(|&b| b == b',').next().unwrap_or_default()).trim().to_owned();
    (!name.is_empty()).then_some(name)
}

/// A string field of the account entry; an enum, so callers can never pick a pointer outside it.
pub(crate) enum AccountField {
    Gecos,
    Shell,
}

/// A non-empty string field of this process's account entry (`getpwuid_r`), as bytes.
pub(crate) fn account_field(field: AccountField) -> Option<Vec<u8>> {
    let mut pwd: libc::passwd = unsafe { std::mem::zeroed() };
    let mut result = std::ptr::null_mut();
    let mut buf = vec![0 as libc::c_char; 4096];
    loop {
        // SAFETY: all pointers are valid; on success the strings point into `buf`.
        let rc = unsafe { libc::getpwuid_r(libc::getuid(), &mut pwd, buf.as_mut_ptr(), buf.len(), &mut result) };
        if rc != libc::ERANGE || buf.len() >= 1 << 20 {
            break;
        }
        buf.resize(buf.len() * 2, 0);
    }
    let ptr = match field {
        AccountField::Gecos => pwd.pw_gecos,
        AccountField::Shell => pwd.pw_shell,
    };
    if result.is_null() || ptr.is_null() {
        return None;
    }
    // SAFETY: the field is a NUL-terminated string inside `buf`, which is still alive.
    let bytes = unsafe { std::ffi::CStr::from_ptr(ptr) }.to_bytes();
    (!bytes.is_empty()).then(|| bytes.to_vec())
}

/// Open with the default application (F05) via LaunchServices.
pub fn open_default(path: &Path) -> io::Result<()> {
    run_open_args(&["--".as_ref(), path.as_os_str()])
}

/// Open with a chosen application bundle.
pub fn open_with(path: &Path, app: &Path) -> io::Result<()> {
    open_in_app(app, &[path.to_path_buf()])
}

/// Open `paths` together in `app` (FW-09: external editor or terminal app).
pub fn open_in_app(app: &Path, paths: &[PathBuf]) -> io::Result<()> {
    run_open_args(&open_in_app_args(app, paths))
}

/// `open` arguments, one per path: no shell parses them, so spaces and quotes stay literal.
fn open_in_app_args<'a>(app: &'a Path, paths: &'a [PathBuf]) -> Vec<&'a OsStr> {
    let mut args = vec!["-a".as_ref(), app.as_os_str(), "--".as_ref()];
    args.extend(paths.iter().map(|p| p.as_os_str()));
    args
}

/// `open` stops option parsing at `--` (getopt), though `man open` does not say so.
/// A failure carries the first line of `open`'s stderr, e.g. "Unable to find application named …".
fn run_open_args(args: &[&OsStr]) -> io::Result<()> {
    let out = Command::new("/usr/bin/open").args(args).stdin(Stdio::null()).output()?;
    if out.status.success() {
        return Ok(());
    }
    let stderr = String::from_utf8_lossy(&out.stderr);
    match stderr.lines().map(str::trim).find(|l| !l.is_empty()) {
        Some(line) => Err(io::Error::other(line.to_owned())),
        None => Err(io::Error::other(format!("open exited with {}", out.status))),
    }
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

/// The double-click time set in System Settings; `None` when AppKit reports no usable time.
pub fn double_click_interval() -> Option<Duration> {
    Duration::try_from_secs_f64(NSEvent::doubleClickInterval()).ok().filter(|d| !d.is_zero())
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
    if !address.contains("://") || !["smb", "nfs", "afp", "ftp", "http", "https", "webdav", "davs", "sftp"].contains(&scheme.as_str()) {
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

/// Full Disk Access seam: the state `has_full_disk_access` reports, the bundle `own_app_bundle`
/// reports, and what the FDA openers were asked to do.
#[derive(Default)]
struct TestFda {
    granted: bool,
    bundle: Option<PathBuf>,
    opened: Vec<String>,
}

static TEST_FDA: std::sync::Mutex<Option<TestFda>> = std::sync::Mutex::new(None);

fn test_fda() -> std::sync::MutexGuard<'static, Option<TestFda>> {
    TEST_FDA.lock().unwrap_or_else(|e| e.into_inner())
}

/// Test seam: while on, FDA reads as not granted, there is no app bundle, and the openers below only
/// record (see `test_fda_opened`): nothing opens System Settings or a web page, reveals in Finder or relaunches.
pub fn use_test_fda(on: bool) {
    *test_fda() = on.then(TestFda::default);
}

/// Test seam: the FDA state and app bundle reported while `use_test_fda` is on.
pub fn script_test_fda(granted: bool, bundle: Option<PathBuf>) {
    if let Some(fda) = test_fda().as_mut() {
        fda.granted = granted;
        fda.bundle = bundle;
    }
}

/// What the FDA openers were asked to do while the seam was on: `open <url>`, `reveal <path>`, `relaunch <path>`.
pub fn test_fda_opened() -> Vec<String> {
    test_fda().as_ref().map(|fda| fda.opened.clone()).unwrap_or_default()
}

/// Privacy & Security > Full Disk Access in System Settings.
pub const FULL_DISK_ACCESS_URL: &str = "x-apple.systempreferences:com.apple.preference.security?Privacy_AllFiles";

/// True when this process has Full Disk Access: only then may it open a TCC database. The system one
/// comes first because macOS 27 has no per-user TCC folder. One `open` each (closed at once, nothing
/// read), no prompt; any failure reads as not granted.
pub fn has_full_disk_access() -> bool {
    if let Some(fda) = test_fda().as_ref() {
        return fda.granted;
    }
    let user_db = std::env::var_os("HOME").map(|home| Path::new(&home).join("Library/Application Support/com.apple.TCC/TCC.db"));
    std::iter::once(PathBuf::from("/Library/Application Support/com.apple.TCC/TCC.db"))
        .chain(user_db)
        .any(|db| std::fs::File::open(db).is_ok())
}

/// True for errors macOS gives when privacy protection or file permissions block access (EPERM, EACCES).
pub fn is_permission_error(error: &str) -> bool {
    error.contains("Operation not permitted") || error.contains("Permission denied")
}

/// The .app that contains `exe` (…/WayFold.app/Contents/MacOS/WayFold).
pub fn bundle_of(exe: &Path) -> Option<PathBuf> {
    let macos = exe.parent()?;
    let contents = macos.parent()?;
    let app = contents.parent()?;
    let in_bundle = macos.file_name()? == "MacOS" && contents.file_name()? == "Contents" && app.extension()? == "app";
    in_bundle.then(|| app.to_path_buf())
}

/// The running .app; `None` for a binary outside a bundle (cargo run).
pub fn own_app_bundle() -> Option<PathBuf> {
    if let Some(fda) = test_fda().as_ref() {
        return fda.bundle.clone();
    }
    std::env::current_exe().ok().as_deref().and_then(bundle_of)
}

/// Opens System Settings at Full Disk Access.
pub fn open_full_disk_access_settings() -> io::Result<()> {
    fda_open(&[FULL_DISK_ACCESS_URL.as_ref()], format!("open {FULL_DISK_ACCESS_URL}"))
}

/// Opens an https `url` in the default browser. Pass only fixed URLs: `open` takes a leading `-` as an option.
pub fn open_web_page(url: &str) -> io::Result<()> {
    fda_open(&[url.as_ref()], format!("open {url}"))
}

/// Selects `path` in a Finder window.
pub fn reveal_in_finder(path: &Path) -> io::Result<()> {
    fda_open(&["-R".as_ref(), "--".as_ref(), path.as_os_str()], format!("reveal {}", path.display()))
}

/// Starts a new instance of the app `bundle`; the caller quits right after, so the new one starts
/// with the rights granted since.
pub fn relaunch(bundle: &Path) -> io::Result<()> {
    fda_open(&["-n".as_ref(), "--".as_ref(), bundle.as_os_str()], format!("relaunch {}", bundle.display()))
}

fn fda_open(args: &[&OsStr], record: String) -> io::Result<()> {
    if let Some(fda) = test_fda().as_mut() {
        fda.opened.push(record);
        return Ok(());
    }
    run_open_args(args)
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

    /// Read-only: exercises the AppKit call and the conversion on the real setting.
    #[test]
    fn double_click_interval_is_unknown_or_a_plausible_time() {
        assert!(double_click_interval().is_none_or(|d| d <= Duration::from_secs(10)));
    }

    #[test]
    fn nw03_gecos_name_is_the_text_before_the_first_comma() {
        assert_eq!(gecos_name(b"Ada Lovelace,Room 1,,").as_deref(), Some("Ada Lovelace"));
        assert_eq!(gecos_name(b",x"), None);
        assert_eq!(gecos_name(b"  "), None);
        assert_eq!(gecos_name(b"\xffAda").as_deref(), Some("\u{fffd}Ada"), "invalid UTF-8 is replaced, never a panic");
    }

    #[test]
    fn f05_resolves_symlink_original() {
        let t = tempfile::tempdir().unwrap();
        std::fs::write(t.path().join("orig"), b"").unwrap();
        std::os::unix::fs::symlink("orig", t.path().join("link")).unwrap();
        assert_eq!(resolve_original(&t.path().join("link")), Some(t.path().join("orig")));
        assert_eq!(resolve_original(&t.path().join("orig")), None);
    }

    #[test]
    fn fw09_open_in_app_passes_each_path_as_one_literal_argument_after_the_options() {
        let app = Path::new("/Applications/My Editor.app");
        let paths = [PathBuf::from("/tmp/a b/it's \"quoted\" $HOME.txt"), PathBuf::from("-n looks like a flag")];
        let args: Vec<&str> = open_in_app_args(app, &paths).iter().map(|a| a.to_str().unwrap()).collect();
        assert_eq!(args, ["-a", "/Applications/My Editor.app", "--", "/tmp/a b/it's \"quoted\" $HOME.txt", "-n looks like a flag"]);
    }

    #[test]
    fn fw09_a_missing_app_fails_with_the_reason_open_prints() {
        let err = open_in_app(Path::new("Wayfold Test No Such App 7f3a"), &[std::env::temp_dir()]).unwrap_err();
        assert!(err.to_string().contains("Unable to find application"), "{err}");
    }

    #[test]
    fn fda1_permission_errors_are_recognized_in_io_and_op_texts() {
        let eperm = io::Error::from_raw_os_error(libc::EPERM).to_string();
        let eacces = io::Error::from_raw_os_error(libc::EACCES).to_string();
        assert!(is_permission_error(&eperm), "{eperm}");
        assert!(is_permission_error(&eacces), "{eacces}");
        assert!(is_permission_error("/Users/x/Desktop/a.txt: Operation not permitted (os error 1)"));
        assert!(!is_permission_error(&io::Error::from_raw_os_error(libc::ENOENT).to_string()));
        assert!(!is_permission_error("Disk full"));
    }

    #[test]
    fn fda1_seam_reports_the_scripted_state_and_records_instead_of_opening() {
        struct SeamOff;
        impl Drop for SeamOff {
            fn drop(&mut self) {
                use_test_fda(false);
            }
        }
        use_test_fda(true);
        let _off = SeamOff;
        assert!(!has_full_disk_access(), "the seam starts as not granted");
        assert_eq!(own_app_bundle(), None, "and outside a bundle");
        script_test_fda(true, Some(PathBuf::from("/Applications/WayFold.app")));
        assert!(has_full_disk_access());
        let bundle = own_app_bundle().unwrap();
        open_full_disk_access_settings().unwrap();
        reveal_in_finder(&bundle).unwrap();
        relaunch(&bundle).unwrap();
        assert_eq!(
            test_fda_opened(),
            [
                format!("open {FULL_DISK_ACCESS_URL}"),
                "reveal /Applications/WayFold.app".into(),
                "relaunch /Applications/WayFold.app".into()
            ]
        );
        drop(_off);
        assert!(test_fda_opened().is_empty());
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
