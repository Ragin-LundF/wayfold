//! Move to Trash through NSFileManager, which returns where the item landed (needed to restore).

use std::io;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

static TEST_TRASH: Mutex<Option<PathBuf>> = Mutex::new(None);

/// Test seam: Move to Trash goes into `dir` instead of the user's Trash; `None` switches back.
/// Only tests and demo mode (`WAYFOLD_DEMO`) call this; otherwise the real Trash is used.
pub fn use_test_trash(dir: Option<PathBuf>) {
    *TEST_TRASH.lock().unwrap_or_else(|e| e.into_inner()) = dir;
}

pub(crate) fn move_to_trash(path: &Path) -> io::Result<PathBuf> {
    let seam = TEST_TRASH.lock().unwrap_or_else(|e| e.into_inner()).clone();
    match test_trash_dir(seam, cfg!(test)) {
        Some(dir) => move_to_test_trash(path, &dir),
        None => ns_trash(path),
    }
}

/// Core tests always redirect, even without the seam set.
fn test_trash_dir(seam: Option<PathBuf>, core_test: bool) -> Option<PathBuf> {
    seam.or_else(|| core_test.then(|| crate::storage::data_dir().join("test-trash")))
}

fn move_to_test_trash(path: &Path, dir: &Path) -> io::Result<PathBuf> {
    std::fs::create_dir_all(dir)?;
    let name = path.file_name().ok_or(io::ErrorKind::InvalidInput)?;
    let to = super::unique_name(dir, name);
    super::rename_excl(path, &to)?;
    Ok(to)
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

/// A refused trash becomes `PermissionDenied`, with text `platform::is_permission_error` matches even
/// when macOS localizes the description.
fn trash_error(domain: &str, code: isize, underlying: Option<(String, isize)>, description: String) -> io::Error {
    let is_posix_denied = |d: &str, c: isize| d == "NSPOSIXErrorDomain" && (c == libc::EPERM as isize || c == libc::EACCES as isize);
    let denied = (domain == "NSCocoaErrorDomain" && matches!(code, NS_FILE_READ_NO_PERMISSION | NS_FILE_WRITE_NO_PERMISSION))
        || is_posix_denied(domain, code)
        || underlying.is_some_and(|(d, c)| is_posix_denied(&d, c));
    if denied {
        io::Error::new(io::ErrorKind::PermissionDenied, format!("{description} (Permission denied)"))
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
