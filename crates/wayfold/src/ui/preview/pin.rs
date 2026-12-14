//! TH-20 (R16, D9): Frame's reference. The pinned file is kept by path and file identity (dev, inode) in this
//! window's workspace only, never saved. A rename outside WayFold is followed through the file's folder; a file that
//! is gone shows as missing with Unpin. Its preview loads once, on the preview pool, like the selection's.

use crate::app::settings_model::Mode;
use crate::ui::shell::workspace::{CancelGuard, Workspace};
use gpui_kit::*;
use image::Frame;
use std::os::unix::fs::DirEntryExt as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use wayfold_core::fs::Entry;
use wayfold_core::ops::{self, FileIdentity};
use wayfold_core::pool::CancelToken;
use wayfold_core::preview::{self, Preview};

pub(crate) struct Pin {
    /// The reference as last found: path and name follow a rename.
    pub(crate) entry: Entry,
    /// `None` until the first check read it.
    identity: Option<FileIdentity>,
    pub(crate) missing: bool,
    /// What the last check was started for: the listing version of the reference's folder and the selection, so a
    /// change in that folder or a step to another file looks again.
    checked: Option<(u64, Option<PathBuf>)>,
    check: Option<Task<()>>,
    pub(crate) image: Option<Arc<RenderImage>>,
    /// Content other than an image.
    pub(crate) content: Option<Preview>,
    load: Option<Task<()>>,
    /// TH-21: two images compared in one viewport ("Slide") instead of side by side ("Pair").
    pub(crate) wipe: bool,
    /// Where the wipe's divider stands, in percent of the viewport's width from the left.
    pub(crate) wipe_at: u8,
}

impl Pin {
    fn new(entry: Entry) -> Self {
        Self {
            entry,
            identity: None,
            missing: false,
            checked: None,
            check: None,
            image: None,
            content: None,
            load: None,
            wipe: false,
            wipe_at: 50,
        }
    }

    /// True once the reference was found where `entry` says.
    pub(crate) fn found(&self) -> bool {
        self.identity.is_some() && !self.missing
    }

    /// Takes the check's result; returns the shown image when the reference is another file now (a safe save), for
    /// the caller to free: its preview loads again.
    fn apply(&mut self, located: Option<(PathBuf, FileIdentity)>) -> Option<Arc<RenderImage>> {
        let Some((path, identity)) = located else {
            self.missing = true;
            return None;
        };
        if path != self.entry.path {
            self.entry.name = path.file_name().map(Into::into).unwrap_or_default();
            self.entry.path = path;
        }
        let replaced = self.identity.is_some_and(|old| old != identity);
        self.identity = Some(identity);
        self.missing = false;
        if !replaced {
            return None;
        }
        self.content = None;
        self.load = None;
        self.image.take()
    }
}

/// Where the file `identity` is now: at `path`, or renamed within its folder. Without an identity yet, or when that
/// file is nowhere in the folder but another one is at `path` (an editor's safe save writes a new file there), the
/// file at `path` becomes the reference. Reads directory entries and stats only, never contents.
fn locate(path: &Path, identity: Option<FileIdentity>) -> Option<(PathBuf, FileIdentity)> {
    let here = ops::identity(path).ok().map(|id| (path.to_path_buf(), id));
    let Some(wanted) = identity else { return here };
    if here.as_ref().is_some_and(|(_, id)| *id == wanted) {
        return here;
    }
    // `d_ino` needs no stat per entry; the match is confirmed with a full identity (a mount point has another inode).
    let renamed = std::fs::read_dir(path.parent()?)
        .ok()?
        .flatten()
        .filter(|e| e.ino() == wanted.ino)
        .map(|e| e.path())
        .find(|p| ops::identity(p).ok() == Some(wanted));
    renamed.map(|p| (p, wanted)).or(here)
}

impl Workspace {
    /// PinReference: unpins, or pins the selection and shows Frame, where the reference is compared.
    pub(crate) fn toggle_pin(&mut self, cx: &mut Context<Self>) {
        if self.pin.is_some() {
            return self.unpin(cx);
        }
        let Some(entry) = self.focused_entry() else {
            return self.notify_status("Select a file to pin as the reference", cx);
        };
        self.pin = Some(Pin::new(entry));
        // Also opens a closed inspector.
        self.choose_mode(Mode::Frame, cx);
        cx.notify();
    }

    pub(crate) fn unpin(&mut self, cx: &mut Context<Self>) {
        let Some(pin) = self.pin.take() else { return };
        if let Some(image) = pin.image {
            // Deferred: inside a window's update `drop_image` cannot reach that window's atlas.
            cx.defer(move |cx| cx.drop_image(image, None));
        }
        cx.notify();
    }

    /// Checks again where the reference is when its folder's listing changed or the selection moved (render calls it).
    pub(crate) fn check_pin(&mut self, focused: Option<&Path>, cx: &mut Context<Self>) {
        let Some(pin) = &self.pin else { return };
        let path = pin.entry.path.clone();
        let version = path.parent().and_then(|dir| self.cache.get(dir)).map_or(0, |l| l.version);
        let key = Some((version, focused.map(Path::to_path_buf)));
        if pin.checked == key {
            return;
        }
        let identity = pin.identity;
        let fut = self.preview_pool_for(&path).run(move || locate(&path, identity));
        let task = cx.spawn(async move |this, cx| {
            let Some(located) = fut.await else { return };
            this.update(cx, |w, cx| {
                if let Some(pin) = &mut w.pin {
                    if let Some(image) = pin.apply(located) {
                        // Deferred: inside a window's update `drop_image` cannot reach that window's atlas.
                        cx.defer(move |cx| cx.drop_image(image, None));
                    }
                    cx.notify();
                }
            })
            .ok();
        });
        // A newer check replaces the older one; unpinning drops it.
        let pin = self.pin.as_mut().expect("checked above");
        pin.checked = key;
        pin.check = Some(task);
    }

    /// Loads the reference's preview once it was found, its image fitted into `fit_box` (pixels).
    // shortcut: loaded once per pin (and per file a safe save put there), not again for a wider pane or an edit in
    // place; re-pin to refresh.
    pub(crate) fn load_pin(&mut self, fit_box: (u32, u32), cx: &mut Context<Self>) {
        let Some(pin) = &self.pin else { return };
        if !pin.found() || pin.image.is_some() || pin.content.is_some() || pin.load.is_some() {
            return;
        }
        // A folder shows its size, counted like the selection's.
        if pin.entry.is_dir() {
            if !self.folder_sizes.contains_key(&pin.entry.path) {
                self.compute_size(pin.entry.path.clone(), cx);
            }
            return;
        }
        let path = pin.entry.path.clone();
        let guard = CancelGuard(CancelToken::new());
        let cancel = guard.0.clone();
        let thumbs = crate::ui::preview::thumb_dir();
        let fut = self.preview_pool_for(&path).run(move || preview::load(&path, &thumbs, fit_box, &cancel));
        let task = cx.spawn(async move |this, cx| {
            let _guard = guard;
            let Some(content) = fut.await else { return };
            this.update(cx, |w, cx| {
                let Some(pin) = &mut w.pin else { return };
                match content {
                    Preview::Image { pixels, .. } | Preview::Thumbnail(pixels) => {
                        pin.image = Some(Arc::new(RenderImage::new(vec![Frame::new(pixels)])));
                    }
                    other => pin.content = Some(other),
                }
                cx.notify();
            })
            .ok();
        });
        self.pin.as_mut().expect("checked above").load = Some(task);
    }
}

#[cfg(test)]
mod tests {
    use super::locate;

    #[test]
    fn the_reference_is_found_after_a_rename_and_lost_once_deleted() {
        let dir = tempfile::tempdir().unwrap();
        let (a, b) = (dir.path().join("a.png"), dir.path().join("b.png"));
        std::fs::write(&a, b"a").unwrap();
        let (_, id) = locate(&a, None).expect("pinned file is found");

        std::fs::rename(&a, &b).unwrap();
        // Another file now at the old path is not the reference while the renamed one is there.
        std::fs::write(&a, b"other").unwrap();
        assert_eq!(locate(&a, Some(id)), Some((b.clone(), id)));

        std::fs::remove_file(&a).unwrap();
        std::fs::remove_file(&b).unwrap();
        assert_eq!(locate(&a, Some(id)), None);
    }

    #[test]
    fn after_a_safe_save_the_new_file_at_the_pinned_path_is_the_reference() {
        let dir = tempfile::tempdir().unwrap();
        let (a, temp) = (dir.path().join("a.png"), dir.path().join("a.png.sb-tmp"));
        std::fs::write(&a, b"old").unwrap();
        let (_, old) = locate(&a, None).unwrap();

        // Write the new version beside it, then replace the original: the old inode is gone.
        std::fs::write(&temp, b"new").unwrap();
        std::fs::rename(&temp, &a).unwrap();
        let (path, new) = locate(&a, Some(old)).expect("the saved file is the reference");
        assert_eq!(path, a);
        assert_ne!(new, old);
    }
}
