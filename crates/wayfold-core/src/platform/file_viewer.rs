//! The global `NSFileViewer` default: the app that `NSWorkspace` "Show in Finder" calls from other
//! apps go to (spec 09, R7). macOS 27 refuses every change of the `public.folder` handler, so this is
//! the only default WayFold can take over.

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2_app_kit::NSWorkspace;
use objc2_foundation::{NSBundle, NSString};
use std::path::PathBuf;

const FILE_VIEWER_KEY: &str = "NSFileViewer";

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    static kCFPreferencesAnyApplication: *const NSString;
    static kCFPreferencesCurrentUser: *const NSString;
    static kCFPreferencesAnyHost: *const NSString;
    fn CFPreferencesCopyValue(key: *const NSString, app: *const NSString, user: *const NSString, host: *const NSString) -> *mut AnyObject;
    fn CFPreferencesSetValue(
        key: *const NSString,
        value: *const AnyObject,
        app: *const NSString,
        user: *const NSString,
        host: *const NSString,
    );
    fn CFPreferencesSynchronize(app: *const NSString, user: *const NSString, host: *const NSString) -> u8;
}

/// The bundle id in `NSFileViewer` of the current user's global domain; `None` when unset (Finder).
/// Read-only.
pub fn file_viewer() -> Option<String> {
    let key = NSString::from_str(FILE_VIEWER_KEY);
    // SAFETY: the key and the CF constants are valid CFStrings (NSString is toll-free bridged); the
    // result follows the Copy rule (+1) or is NULL, so `from_raw` takes over that reference.
    let value = unsafe {
        Retained::from_raw(CFPreferencesCopyValue(&*key, kCFPreferencesAnyApplication, kCFPreferencesCurrentUser, kCFPreferencesAnyHost))
    }?;
    value.downcast::<NSString>().ok().map(|s| s.to_string())
}

/// Sets `NSFileViewer` to `bundle_id`, or removes it with `None`, and writes it to disk. This changes
/// a global setting of every app, so call it only on an explicit click (R4). False when the write failed.
pub fn set_file_viewer(bundle_id: Option<&str>) -> bool {
    let key = NSString::from_str(FILE_VIEWER_KEY);
    let value = bundle_id.map(NSString::from_str);
    let value_ptr: *const AnyObject = value.as_deref().map_or(std::ptr::null(), |v| (v as *const NSString).cast());
    // SAFETY: valid CFStrings or NULL (NULL value removes the key), all alive for the calls.
    unsafe {
        CFPreferencesSetValue(&*key, value_ptr, kCFPreferencesAnyApplication, kCFPreferencesCurrentUser, kCFPreferencesAnyHost);
        CFPreferencesSynchronize(kCFPreferencesAnyApplication, kCFPreferencesCurrentUser, kCFPreferencesAnyHost) != 0
    }
}

/// Where the app with `bundle_id` is installed, e.g. Finder.app for `com.apple.finder`.
pub fn app_for_bundle_id(bundle_id: &str) -> Option<PathBuf> {
    NSWorkspace::sharedWorkspace().URLForApplicationWithBundleIdentifier(&NSString::from_str(bundle_id))?.to_file_path()
}

/// The running app's bundle id; `None` outside an app bundle (cargo run, tests).
pub fn own_bundle_id() -> Option<String> {
    NSBundle::mainBundle().bundleIdentifier().map(|id| id.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Read-only: tests never write `NSFileViewer` (R4).
    #[test]
    fn r7_finder_bundle_id_resolves_to_finder_app() {
        assert_eq!(app_for_bundle_id("com.apple.finder"), Some(PathBuf::from("/System/Library/CoreServices/Finder.app")));
        assert_eq!(app_for_bundle_id("dev.invalid.no-such-app"), None);
    }

    /// Read-only: exercises the CFPreferences ownership and string conversion on the real domain.
    #[test]
    fn r7_file_viewer_reads_a_bundle_id_or_nothing() {
        assert!(file_viewer().is_none_or(|id| !id.is_empty()));
    }
}
