//! A file open panel that starts in a given folder (GPUI's `prompt_for_paths` has no start folder).

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::{MainThreadMarker, class, msg_send};
use objc2_app_kit::{NSModalResponse, NSModalResponseOK, NSOpenPanel};
use objc2_foundation::{NSArray, NSString, NSURL};
use std::path::{Path, PathBuf};

/// Shows a panel for one file, starting in `folder`; `extensions` limits the choice (empty = any file).
/// The receiver gets the chosen file, or `None` on Cancel. Off the main thread (as in tests) it answers
/// `None` at once and shows nothing.
pub fn choose_file(folder: &Path, prompt: &str, extensions: &[&str]) -> async_channel::Receiver<Option<PathBuf>> {
    let (done, chosen) = async_channel::bounded(1);
    if MainThreadMarker::new().is_none() {
        let _ = done.try_send(None);
        return chosen;
    }
    // `openPanel` can return nil despite its binding (as GPUI notes): ask through msg_send.
    // SAFETY: `openPanel` takes no arguments and returns an autoreleased NSOpenPanel or nil.
    let panel: Option<Retained<NSOpenPanel>> = unsafe { msg_send![class!(NSOpenPanel), openPanel] };
    let Some(panel) = panel else {
        let _ = done.try_send(None);
        return chosen;
    };
    panel.setCanChooseFiles(true);
    panel.setCanChooseDirectories(false);
    panel.setAllowsMultipleSelection(false);
    panel.setDirectoryURL(NSURL::from_directory_path(folder).as_deref());
    panel.setPrompt(Some(&NSString::from_str(prompt)));
    if !extensions.is_empty() {
        let types: Vec<_> = extensions.iter().map(|e| NSString::from_str(e)).collect();
        // The UTType replacement needs another framework binding; extensions are all callers have.
        #[allow(deprecated)]
        panel.setAllowedFileTypes(Some(&NSArray::from_retained_slice(&types)));
    }
    let answered = panel.clone();
    let handler = RcBlock::new(move |response: NSModalResponse| {
        let file = (response == NSModalResponseOK).then(|| answered.URLs().iter().find_map(|url| url.to_file_path())).flatten();
        let _ = done.try_send(file);
    });
    panel.beginWithCompletionHandler(&handler);
    chosen
}
