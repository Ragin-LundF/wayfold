//! RD-17: the macOS share picker (AirDrop, Mail, Messages, …) for files.

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{AnyThread as _, MainThreadMarker};
use objc2_app_kit::{NSSharingServicePicker, NSView};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_foundation::{NSArray, NSRectEdge, NSURL};
use std::cell::RefCell;
use std::ffi::c_void;
use std::ptr::NonNull;

use crate::fs::Entry;

thread_local! {
    // The shown picker stays alive until the next one: AppKit does not promise to keep it while it shows.
    static SHOWN: RefCell<Option<Retained<NSSharingServicePicker>>> = const { RefCell::new(None) };
}

/// Shows the share picker for `entries` beside `rect` (`[x, y, width, height]` in points, origin at the
/// top left of `ns_view`), as AppKit places it. Does nothing off the main thread or when no path makes a URL.
///
/// # Safety
///
/// `ns_view` must point to a live `NSView`.
pub unsafe fn show(entries: &[Entry], ns_view: NonNull<c_void>, rect: [f64; 4]) {
    if MainThreadMarker::new().is_none() {
        return;
    }
    let urls: Vec<Retained<AnyObject>> = entries.iter().filter_map(url).map(Retained::into_super).map(Retained::into_super).collect();
    if urls.is_empty() {
        return;
    }
    // SAFETY: the caller promises a live NSView; this is the main thread.
    let view: &NSView = unsafe { ns_view.cast::<NSView>().as_ref() };
    let [x, y, width, height] = rect;
    // Above the anchor: AppKit reads rect and edge in the view's own coordinates.
    let (y, above) = if view.isFlipped() { (y, NSRectEdge::MinY) } else { (view.bounds().size.height - y - height, NSRectEdge::MaxY) };
    let anchor = CGRect::new(CGPoint::new(x, y), CGSize::new(width, height));
    // SAFETY: the items are NSURLs, which the picker takes.
    let picker = unsafe { NSSharingServicePicker::initWithItems(NSSharingServicePicker::alloc(), &NSArray::from_retained_slice(&urls)) };
    picker.showRelativeToRect_ofView_preferredEdge(anchor, view, above);
    SHOWN.with(|shown| shown.replace(Some(picker)));
}

/// A folder's URL ends in `/`, so receivers see a folder, not a file.
fn url(entry: &Entry) -> Option<Retained<NSURL>> {
    if entry.is_dir() { NSURL::from_directory_path(&entry.path) } else { NSURL::from_file_path(&entry.path) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fs::stat_entry;

    #[test]
    fn a_folder_is_shared_as_a_folder_url_and_a_file_as_a_file_url() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("note.txt");
        std::fs::write(&file, "x").unwrap();

        let folder_url = url(&stat_entry(dir.path())).expect("folder URL");
        let file_url = url(&stat_entry(&file)).expect("file URL");

        assert!(folder_url.hasDirectoryPath(), "the folder's URL is a directory URL");
        assert!(!file_url.hasDirectoryPath(), "the file's URL is a file URL");
    }
}
