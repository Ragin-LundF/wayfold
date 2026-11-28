//! Dock icon for unbundled runs (`cargo run`, IDE): a packaged app gets it from `CFBundleIconFile`.

use objc2::{AnyThread as _, MainThreadMarker};
use objc2_app_kit::{NSApplication, NSImage};
use objc2_foundation::{NSBundle, NSData, NSString};

/// Sets the Dock icon from image bytes (`.icns` or PNG) unless the main bundle declares its own icon.
/// Does nothing off the main thread or when the bytes are not an image.
pub fn set_dock_icon_unless_bundled(image: &[u8]) {
    let Some(mtm) = MainThreadMarker::new() else { return };
    if NSBundle::mainBundle().objectForInfoDictionaryKey(&NSString::from_str("CFBundleIconFile")).is_some() {
        return;
    }
    let Some(icon) = NSImage::initWithData(NSImage::alloc(), &NSData::with_bytes(image)) else { return };
    // SAFETY: called on the main thread (marker above) with a valid, non-nil image.
    unsafe { NSApplication::sharedApplication(mtm).setApplicationIconImage(Some(&icon)) };
}
