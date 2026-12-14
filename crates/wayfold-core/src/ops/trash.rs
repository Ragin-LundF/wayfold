//! Move to Trash through NSFileManager, which returns where the item landed (needed to restore).

use std::io;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

static TEST_TRASH: Mutex<Option<PathBuf>> = Mutex::new(None);
static TEST_NO_TRASH: AtomicBool = AtomicBool::new(false);

/// Test seam: Move to Trash goes into `dir` instead of the user's Trash; `None` switches back.
/// Only tests and demo mode (`WAYFOLD_DEMO`) call this; otherwise the real Trash is used.
pub fn use_test_trash(dir: Option<PathBuf>) {
    *TEST_TRASH.lock().unwrap_or_else(|e| e.into_inner()) = dir;
}

/// Test seam: while on, the test trash acts like a volume without a Trash (a NAS share) and fails
/// every item with `NO_TRASH`. Only test code calls this.
#[doc(hidden)]
pub fn test_no_trash(on: bool) {
    TEST_NO_TRASH.store(on, Ordering::Relaxed);
}

pub(crate) fn move_to_trash(path: &Path) -> io::Result<PathBuf> {
    let seam = TEST_TRASH.lock().unwrap_or_else(|e| e.into_inner()).clone();
    match test_trash_dir(seam, cfg!(test)) {
        Some(_) if TEST_NO_TRASH.load(Ordering::Relaxed) => Err(io::Error::new(io::ErrorKind::Unsupported, NO_TRASH)),
        Some(dir) => move_into(path, &dir),
        None => ns_trash(path).or_else(|e| when_refused(e, |refused| finder_trash(path, refused))),
    }
}

/// Core tests always redirect, even without the seam set.
fn test_trash_dir(seam: Option<PathBuf>, core_test: bool) -> Option<PathBuf> {
    seam.or_else(|| core_test.then(|| crate::store::storage::data_dir().join("test-trash")))
}

fn move_into(path: &Path, dir: &Path) -> io::Result<PathBuf> {
    std::fs::create_dir_all(dir)?;
    let name = path.file_name().ok_or(io::ErrorKind::InvalidInput)?;
    let to = super::unique_name(dir, name);
    super::rename_excl(path, &to)?;
    Ok(to)
}

/// macOS refuses Move to Trash (Cocoa 513) for items in an iCloud-synced Desktop or Documents
/// folder that another app created, even with Full Disk Access; Finder is allowed. Only a
/// permission refusal goes to `fallback`, which returns the error to report (often the refusal itself,
/// so the FDA help still shows).
fn when_refused(refused: io::Error, fallback: impl FnOnce(io::Error) -> io::Result<PathBuf>) -> io::Result<PathBuf> {
    if refused.kind() != io::ErrorKind::PermissionDenied {
        return Err(refused);
    }
    fallback(refused)
}

/// Only plain items a rename could move: Finder would trash a symlink's target (`as alias`
/// resolves it), ask about locked items, and ask for a password in a folder the user cannot write.
fn finder_may_trash(path: &Path) -> bool {
    use std::os::macos::fs::MetadataExt as _;
    let Ok(meta) = std::fs::symlink_metadata(path) else { return false };
    let locked = meta.st_flags() & (libc::UF_IMMUTABLE | libc::SF_IMMUTABLE | libc::UF_APPEND | libc::SF_APPEND) != 0;
    let parent_writable = path.parent().and_then(|p| super::cstr(p).ok()).is_some_and(|p| {
        // SAFETY: a valid NUL-terminated path.
        unsafe { libc::access(p.as_ptr(), libc::W_OK) == 0 }
    });
    !meta.file_type().is_symlink() && !locked && parent_writable
}

/// Asks Finder to trash `path` (keeps "Put Back"); returns where it landed. The first call shows
/// macOS's Automation prompt (NSAppleEventsUsageDescription). The path goes in as an argument,
/// never into the script text.
/// shortcut: one osascript per refused item (~0.2 s each); batch them in one script if users trash
/// many such items at once.
fn finder_trash(path: &Path, refused: io::Error) -> io::Result<PathBuf> {
    if !finder_may_trash(path) {
        return Err(refused);
    }
    const SCRIPT: &str = "on run argv\n\
        with timeout of 600 seconds\n\
        tell application \"Finder\" to set t to delete (POSIX file (item 1 of argv) as alias)\n\
        end timeout\n\
        return POSIX path of (t as alias)\nend run";
    let out = match std::process::Command::new("/usr/bin/osascript").arg("-e").arg(SCRIPT).arg(path).output() {
        Ok(out) => out,
        Err(e) => {
            tracing::warn!("osascript did not start: {e}");
            return Err(refused);
        }
    };
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    let exists = |p: &Path| std::fs::symlink_metadata(p).is_ok();
    finder_outcome(out.status.success(), &stdout, &stderr, path, refused, exists)
}

/// What a Finder trash run means for the user.
fn finder_outcome(
    ok: bool,
    stdout: &str,
    stderr: &str,
    path: &Path,
    refused: io::Error,
    exists: impl Fn(&Path) -> bool,
) -> io::Result<PathBuf> {
    if ok {
        // osascript ends its output with one newline; a folder's path ends with "/".
        let landed = stdout.strip_suffix('\n').unwrap_or(stdout);
        let landed = PathBuf::from(landed.strip_suffix('/').unwrap_or(landed));
        if exists(&landed) {
            return Ok(landed);
        }
    }
    if !exists(path) {
        // Finder moved it (or finished after a timeout) but WayFold does not know where: say so, never "refused".
        return Err(io::Error::other("moved to the Trash by Finder, but WayFold cannot undo it"));
    }
    tracing::warn!("trash through Finder failed: {}", stderr.trim());
    if stderr.contains("-1743") {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("{refused}. Allow WayFold to control Finder in System Settings › Privacy & Security › Automation"),
        ));
    }
    Err(refused)
}

pub(crate) fn ns_trash(path: &Path) -> io::Result<PathBuf> {
    use objc2_foundation::{NSFileManager, NSURL};
    let url = NSURL::from_file_path(path).ok_or(io::ErrorKind::InvalidInput)?;
    let mut out = None;
    NSFileManager::defaultManager().trashItemAtURL_resultingItemURL_error(&url, Some(&mut out)).map_err(|e| ns_error_to_io(&e))?;
    out.and_then(|u| u.to_file_path()).ok_or_else(|| io::Error::other("trash did not report the new location"))
}

fn ns_error_to_io(e: &objc2_foundation::NSError) -> io::Error {
    use objc2_foundation::{NSError, NSUnderlyingErrorKey};
    // SAFETY: a Foundation constant, valid for the whole process.
    let key = unsafe { NSUnderlyingErrorKey };
    let underlying = e.userInfo().objectForKey(key).and_then(|u| u.downcast::<NSError>().ok());
    trash_error(
        &e.domain().to_string(),
        e.code(),
        underlying.as_ref().map(|u| (u.domain().to_string(), u.code())),
        e.localizedDescription().to_string(),
    )
}

const NS_FILE_READ_NO_PERMISSION: isize = 257;
const NS_FILE_WRITE_NO_PERMISSION: isize = 513;
const NS_FEATURE_UNSUPPORTED: isize = 3328;

/// The failure text of an item whose volume has no Trash (a NAS share, say); the UI offers to delete it.
pub const NO_TRASH: &str = "The volume has no Trash";

/// A refused trash becomes `PermissionDenied`, with text `platform::is_permission_error` matches even
/// when macOS localizes the description.
fn trash_error(domain: &str, code: isize, underlying: Option<(String, isize)>, description: String) -> io::Error {
    let is_posix_denied = |d: &str, c: isize| d == "NSPOSIXErrorDomain" && (c == libc::EPERM as isize || c == libc::EACCES as isize);
    let denied = (domain == "NSCocoaErrorDomain" && matches!(code, NS_FILE_READ_NO_PERMISSION | NS_FILE_WRITE_NO_PERMISSION))
        || is_posix_denied(domain, code)
        || underlying.is_some_and(|(d, c)| is_posix_denied(&d, c));
    if denied {
        io::Error::new(io::ErrorKind::PermissionDenied, format!("{description} (Permission denied)"))
    } else if domain == "NSCocoaErrorDomain" && code == NS_FEATURE_UNSUPPORTED {
        // Seen on an SMB share: 3328 with NSOSStatusErrorDomain -120 underneath.
        io::Error::new(io::ErrorKind::Unsupported, NO_TRASH)
    } else {
        io::Error::other(description)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ops::test_env;

    #[test]
    fn real_trash_unless_the_seam_is_set_or_core_tests_run() {
        test_env();
        assert_eq!(test_trash_dir(None, false), None, "app binary must use the real Trash, even with WAYFOLD_DATA_DIR set");
        let dir = PathBuf::from("/tmp/seam");
        assert_eq!(test_trash_dir(Some(dir.clone()), false), Some(dir));
        assert!(test_trash_dir(None, true).is_some(), "core tests always redirect");
    }

    #[test]
    fn fda1_refused_trash_reads_as_permission_denied() {
        let denied = |e: io::Error| e.kind() == io::ErrorKind::PermissionDenied && crate::platform::is_permission_error(&e.to_string());
        let msg = || "„a.txt“ konnte nicht verschoben werden.".to_owned();
        assert!(denied(trash_error("NSCocoaErrorDomain", 257, None, msg())));
        assert!(denied(trash_error("NSCocoaErrorDomain", 513, None, msg())));
        assert!(denied(trash_error("NSCocoaErrorDomain", 3328, Some(("NSPOSIXErrorDomain".into(), libc::EPERM as isize)), msg())));
        let other = trash_error("NSCocoaErrorDomain", 4, Some(("NSPOSIXErrorDomain".into(), libc::ENOENT as isize)), msg());
        assert_eq!(other.kind(), io::ErrorKind::Other);
        assert_eq!(other.to_string(), msg());
        let no_trash = trash_error("NSCocoaErrorDomain", 3328, Some(("NSOSStatusErrorDomain".into(), -120)), msg());
        assert_eq!((no_trash.kind(), no_trash.to_string()), (io::ErrorKind::Unsupported, NO_TRASH.to_owned()));
    }

    fn denied() -> io::Error {
        io::Error::new(io::ErrorKind::PermissionDenied, "refused (Permission denied)")
    }

    #[test]
    fn only_a_refused_trash_falls_back() {
        let landed = PathBuf::from("/trash/a.txt");
        assert_eq!(when_refused(denied(), |_| Ok(landed.clone())).unwrap(), landed);
        let other = when_refused(io::Error::other("busy"), |_| panic!("only a refusal falls back")).unwrap_err();
        assert_eq!(other.to_string(), "busy");
    }

    #[test]
    fn finder_outcomes() {
        let src = Path::new("/Desktop/a\n");
        let only = |present: &'static [&'static str]| move |p: &Path| present.iter().any(|q| Path::new(q) == p);
        // One trailing newline is osascript's; the name's own newline and a folder's "/" are handled.
        let landed = finder_outcome(true, "/Trash/a\n\n", "", src, denied(), only(&["/Trash/a\n"])).unwrap();
        assert_eq!(landed, Path::new("/Trash/a\n"));
        let folder = finder_outcome(true, "/Trash/d/\n", "", src, denied(), only(&["/Trash/d"])).unwrap();
        assert_eq!(folder, Path::new("/Trash/d"));

        let lost = finder_outcome(true, "/Trash/?\n", "", src, denied(), only(&[])).unwrap_err();
        assert!(lost.to_string().contains("cannot undo"), "gone from its place is never reported as refused: {lost}");
        let late = finder_outcome(false, "", "AppleEvent timed out. (-1712)", src, denied(), only(&[])).unwrap_err();
        assert!(late.to_string().contains("cannot undo"));

        let no_automation =
            finder_outcome(false, "", "Not authorized to send Apple events to Finder. (-1743)", src, denied(), only(&["/Desktop/a\n"]))
                .unwrap_err();
        assert_eq!(no_automation.kind(), io::ErrorKind::PermissionDenied);
        assert!(no_automation.to_string().contains("Privacy & Security › Automation"));
        let kept = finder_outcome(false, "", "other", src, denied(), only(&["/Desktop/a\n"])).unwrap_err();
        assert_eq!(kept.to_string(), denied().to_string(), "the refusal stays, so the FDA help still shows");
    }

    #[test]
    fn finder_never_gets_symlinks_or_locked_items() {
        let t = tempfile::tempdir().unwrap();
        let file = t.path().join("f.txt");
        std::fs::write(&file, b"x").unwrap();
        assert!(finder_may_trash(&file));
        let link = t.path().join("link");
        std::os::unix::fs::symlink(&file, &link).unwrap();
        assert!(!finder_may_trash(&link), "Finder would trash the target");
        let locked = t.path().join("locked.txt");
        std::fs::write(&locked, b"x").unwrap();
        let c = crate::ops::cstr(&locked).unwrap();
        // SAFETY: a valid NUL-terminated path.
        assert_eq!(unsafe { libc::chflags(c.as_ptr(), libc::UF_IMMUTABLE as _) }, 0);
        assert!(!finder_may_trash(&locked));
        // SAFETY: as above; unlock so the temp dir can be removed.
        unsafe { libc::chflags(c.as_ptr(), 0) };
        assert!(!finder_may_trash(&t.path().join("missing")));
        use std::os::unix::fs::PermissionsExt as _;
        let ro = t.path().join("ro");
        std::fs::create_dir(&ro).unwrap();
        std::fs::write(ro.join("g.txt"), b"x").unwrap();
        std::fs::set_permissions(&ro, std::fs::Permissions::from_mode(0o555)).unwrap();
        assert!(!finder_may_trash(&ro.join("g.txt")), "Finder would ask for a password");
        std::fs::set_permissions(&ro, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    /// Trashes a synthetic file through Finder (Automation prompt on first run); run manually with `--ignored`.
    #[test]
    #[ignore]
    fn real_finder_trash_returns_location() {
        let t = tempfile::tempdir_in(std::env::var("HOME").unwrap()).unwrap();
        let f = t.path().join("wayfold finder-trash test.txt");
        std::fs::write(&f, b"x").unwrap();
        let trashed = finder_trash(&f, io::Error::other("refused")).unwrap();
        assert!(!f.exists());
        assert_eq!(std::fs::read(&trashed).unwrap(), b"x");
        std::fs::remove_file(trashed).unwrap();
    }

    /// Moves a synthetic file into the real user Trash; run manually with `--ignored`.
    #[test]
    #[ignore]
    fn f02_real_trash_returns_location() {
        let t = tempfile::tempdir_in(std::env::var("HOME").unwrap()).unwrap();
        let f = t.path().join("wayfold-trash-test.txt");
        std::fs::write(&f, b"x").unwrap();
        let trashed = ns_trash(&f).unwrap();
        assert!(!f.exists());
        assert_eq!(std::fs::read(&trashed).unwrap(), b"x");
        std::fs::remove_file(trashed).unwrap();
    }
}
