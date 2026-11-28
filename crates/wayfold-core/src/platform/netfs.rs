//! Mounting a server URL through the NetFS framework (spec 10 T14). Unlike `NSWorkspace openURL` it
//! does not open the share in Finder afterwards; macOS still shows its sign-in and volume picker.

use super::ConnectOutcome;
use block2::RcBlock;
use objc2::Message as _;
use objc2::rc::Retained;
use objc2_foundation::{NSArray, NSMutableDictionary, NSString, NSURL};
use std::ffi::{c_int, c_void};
use std::path::PathBuf;

/// OSStatus `userCanceledErr`: the user closed the sign-in or volume picker.
const USER_CANCELED: c_int = -128;

type MountReport = block2::Block<dyn Fn(c_int, *mut c_void, *const NSArray<NSString>)>;

#[link(name = "NetFS", kind = "framework")]
unsafe extern "C" {
    fn NetFSMountURLAsync(
        url: *const NSURL,
        mount_path: *const NSURL,
        user: *const NSString,
        password: *const NSString,
        open_options: *const NSMutableDictionary<NSString, NSString>,
        mount_options: *const NSMutableDictionary<NSString, NSString>,
        request_id: *mut *mut c_void,
        dispatch_queue: *mut c_void,
        mount_report: &MountReport,
    ) -> c_int;
}

unsafe extern "C" {
    fn dispatch_get_global_queue(identifier: isize, flags: usize) -> *mut c_void;
}

/// Starts the mount; `report` runs on a dispatch queue thread when it ends, or at once when NetFS
/// refuses to start (then possibly a second time, which callers ignore).
pub(super) fn mount(url: &NSURL, report: impl Fn(ConnectOutcome) + Send + Sync + 'static) {
    let report = std::sync::Arc::new(report);
    let block_report = report.clone();
    // kNAUIOptionKey = kNAUIOptionAllowUI (NetFS.h): sign-in and volume picker are shown when needed.
    let open_options: Retained<NSMutableDictionary<NSString, NSString>> =
        NSMutableDictionary::from_slices(&[&*NSString::from_str("UIOption")], &[&*NSString::from_str("AllowUI")]);
    let (url_ptr, options_ptr): (*const NSURL, *const NSMutableDictionary<NSString, NSString>) = (url, &*open_options);
    // NetFS may read the URL and options after the call returns, so the block owns them until it runs.
    let keep_alive = (url.retain(), open_options);
    let block = RcBlock::new(move |status: c_int, _: *mut c_void, mount_points: *const NSArray<NSString>| {
        let _owned = &keep_alive;
        // SAFETY: NetFS passes a valid CFArray of CFStrings (toll-free bridged) or NULL.
        let paths = unsafe { mount_points.as_ref() }.map(|a| a.iter().map(|s| PathBuf::from(s.to_string())).collect());
        block_report(outcome(status, paths.unwrap_or_default()));
    });
    let mut request: *mut c_void = std::ptr::null_mut();
    // SAFETY: every pointer is valid for the call or NULL where NetFS allows it; NetFS copies the block,
    // and that copy owns the URL and options (`keep_alive`), so they outlive the mount request.
    let status = unsafe {
        NetFSMountURLAsync(
            url_ptr,
            std::ptr::null(),
            std::ptr::null(),
            std::ptr::null(),
            options_ptr,
            std::ptr::null(),
            &mut request,
            dispatch_get_global_queue(0, 0),
            &block,
        )
    };
    if status != 0 {
        report(outcome(status, vec![]));
    }
}

/// NetFS status: 0 success, positive an errno, negative an OSStatus (NetFS.h).
fn outcome(status: c_int, mount_points: Vec<PathBuf>) -> ConnectOutcome {
    match status {
        0 => ConnectOutcome::Mounted(mount_points),
        // Already mounted: NetFS names no mount point; the caller finds the existing one.
        libc::EEXIST => ConnectOutcome::Mounted(vec![]),
        USER_CANCELED | libc::ECANCELED => ConnectOutcome::Cancelled,
        _ => ConnectOutcome::Failed(format!("Could not connect: {}", reason(status))),
    }
}

fn reason(status: c_int) -> String {
    match status {
        1.. => std::io::Error::from_raw_os_error(status).to_string(),
        -5045 => "the password must be changed".into(),
        -5046 => "the new password does not meet the server's password policy".into(),
        -5999 => "the account is not allowed to sign in".into(),
        -5998 | -6003 => "the server has no shares available".into(),
        -5997 | -5996 => "the server's protocol version or sign-in method is not supported".into(),
        -6004 => "guest access is not supported".into(),
        _ => format!("macOS error {status}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn t14_statuses_map_to_mounted_cancelled_and_readable_errors() {
        assert_eq!(outcome(0, vec!["/Volumes/a".into()]), ConnectOutcome::Mounted(vec!["/Volumes/a".into()]));
        assert_eq!(outcome(-128, vec![]), ConnectOutcome::Cancelled);
        assert_eq!(outcome(libc::ECANCELED, vec![]), ConnectOutcome::Cancelled);
        assert_eq!(outcome(-6003, vec![]), ConnectOutcome::Failed("Could not connect: the server has no shares available".into()));
        let ConnectOutcome::Failed(e) = outcome(libc::EACCES, vec![]) else { panic!("an errno is an error") };
        assert!(e.starts_with("Could not connect: Permission denied"), "{e}");
        assert_eq!(outcome(libc::EEXIST, vec![]), ConnectOutcome::Mounted(vec![]), "already mounted");
        assert_eq!(
            outcome(-5046, vec![]),
            ConnectOutcome::Failed("Could not connect: the new password does not meet the server's password policy".into())
        );
        assert_eq!(outcome(-1, vec![]), ConnectOutcome::Failed("Could not connect: macOS error -1".into()));
    }
}
