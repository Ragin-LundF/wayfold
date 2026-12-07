//! File URLs on the system pasteboard (F01 external clipboard): one pasteboard item per file
//! with `public.file-url`, which Finder and other apps read and write.

use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2_app_kit::{NSPasteboard, NSPasteboardItem, NSPasteboardTypeFileURL, NSPasteboardWriting};
use objc2_foundation::{NSArray, NSString, NSURL};
use std::path::PathBuf;
use std::sync::Mutex;

static TEST_PASTEBOARD: Mutex<Option<String>> = Mutex::new(None);

/// Test seam: all calls use the private pasteboard `name` instead of the user's clipboard; `None`
/// switches back and releases the previous one. Only tests and demo mode call this.
pub fn use_test_pasteboard(name: Option<&str>) {
    let old = std::mem::replace(&mut *TEST_PASTEBOARD.lock().unwrap_or_else(|e| e.into_inner()), name.map(str::to_owned));
    if let Some(old) = old.filter(|old| Some(old.as_str()) != name) {
        let pb = NSPasteboard::pasteboardWithName(&NSString::from_str(&old));
        // SAFETY: frees the pasteboard server's storage only; objc2 skips the binding, the object stays valid.
        let _: () = unsafe { objc2::msg_send![&*pb, releaseGlobally] };
    }
}

fn pasteboard() -> Retained<NSPasteboard> {
    let seam = TEST_PASTEBOARD.lock().unwrap_or_else(|e| e.into_inner()).clone();
    match pasteboard_name(seam, cfg!(test)) {
        Some(name) => NSPasteboard::pasteboardWithName(&NSString::from_str(&name)),
        None => NSPasteboard::generalPasteboard(),
    }
}

/// The general pasteboard unless the seam is set; core tests always get a private one.
fn pasteboard_name(seam: Option<String>, core_test: bool) -> Option<String> {
    seam.or_else(|| core_test.then(|| format!("wayfold-core-test {}", std::process::id())))
}

/// Write file URLs; returns the pasteboard change count afterwards.
pub fn write_file_urls(paths: &[PathBuf]) -> Option<i64> {
    let items: Vec<Retained<ProtocolObject<dyn NSPasteboardWriting>>> = paths
        .iter()
        .filter_map(|p| {
            let url = NSURL::from_file_path(p)?;
            let s = url.absoluteString()?;
            let item = NSPasteboardItem::new();
            // SAFETY: NSPasteboardTypeFileURL is a static AppKit constant.
            item.setString_forType(&s, unsafe { NSPasteboardTypeFileURL });
            Some(ProtocolObject::from_retained(item))
        })
        .collect();
    if items.is_empty() {
        return None;
    }
    let pb = pasteboard();
    pb.clearContents();
    let array = NSArray::from_retained_slice(&items);
    pb.writeObjects(&array).then(|| pb.changeCount() as i64)
}

/// Empties the pasteboard; returns the change count afterwards.
pub fn clear() -> Option<i64> {
    Some(pasteboard().clearContents() as i64)
}

pub fn change_count() -> Option<i64> {
    Some(pasteboard().changeCount() as i64)
}

/// File paths currently on the pasteboard (e.g. copied in Finder).
pub fn read_file_urls() -> Vec<PathBuf> {
    let pb = pasteboard();
    let Some(items) = pb.pasteboardItems() else { return vec![] };
    items
        .iter()
        .filter_map(|item| {
            let s = item.stringForType(unsafe { NSPasteboardTypeFileURL })?;
            NSURL::URLWithString(&s)?.to_file_path()
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn general_pasteboard_unless_the_seam_is_set_or_core_tests_run() {
        assert_eq!(pasteboard_name(None, false), None, "app binary must use the user's clipboard");
        assert_eq!(pasteboard_name(Some("seam".into()), false).as_deref(), Some("seam"));
        assert!(pasteboard_name(None, true).is_some(), "core tests never touch the user's clipboard");
    }
}
