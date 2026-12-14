//! TH-09: thumbnails of the image files in the visible rows. Rows ask for them while they render; ImageIO decodes
//! them (Quick Look draws documents, TH-27) on their own pool, never on the UI thread. A request no row asked for in
//! the last frame is dropped (the row scrolled away or the folder was left), and the decoded ones stay in a small
//! cache. Each window keeps its own wants (the preview panel's filmstrip), so one window drawing more often never
//! drops another's.

use crate::ui::shell::workspace::{CancelGuard, Workspace};
use gpui_kit::*;
use image::Frame;
use std::collections::{HashMap, HashSet, hash_map};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::SystemTime;
use wayfold_core::fs::{self as wfs, Entry, Kind};
use wayfold_core::platform::{decode_image, document_thumbnail};
use wayfold_core::pool::{self, CancelToken};

/// A file as it was decoded: a changed file (mtime or size) is a new key, so an old thumbnail never shows for it.
pub(crate) type ThumbKey = (PathBuf, Option<SystemTime>, Option<u64>);

/// Decode box in pixels: the largest visual (40 pt) at 2× and a little room.
const THUMB_PX: u32 = 96;
/// At most this many decoded thumbnails stay (about 37 KB each).
const MAX_THUMBS: usize = 300;

#[cfg(test)]
thread_local! {
    /// Requests start no decode and stay pending, so tests can see which rows asked and which were dropped.
    pub(crate) static HOLD: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

struct Cached {
    /// `None` when ImageIO or Quick Look could not read the file: the page visual stays and it is not tried again.
    image: Option<Arc<RenderImage>>,
    last_used: u64,
    /// For a cloud placeholder (TH-C6), the version of its folder's listing then: a download keeps path, mtime and
    /// size, so once the folder lists again the file is looked at again.
    placeholder_in: Option<u64>,
}

#[derive(Default)]
pub struct Thumbnails {
    cache: HashMap<ThumbKey, Cached>,
    pending: HashMap<ThumbKey, Task<()>>,
    /// Keys asked for per window, since that window's last frame started.
    wanted: HashMap<WindowId, HashSet<ThumbKey>>,
    /// The window whose frame is being drawn: it gets the keys asked for now.
    drawing: Option<WindowId>,
    clock: u64,
    /// Every file a decode was started for, in order.
    #[cfg(test)]
    pub(crate) requested: Vec<PathBuf>,
}

impl Thumbnails {
    #[cfg(test)]
    pub(crate) fn is_pending(&self, path: &std::path::Path) -> bool {
        self.pending_key(path).is_some()
    }

    #[cfg(test)]
    pub(crate) fn pending_key(&self, path: &std::path::Path) -> Option<ThumbKey> {
        self.pending.keys().find(|k| k.0 == path).cloned()
    }

    #[cfg(test)]
    pub(crate) fn cached(&self, path: &std::path::Path) -> Option<Option<Arc<RenderImage>>> {
        self.cache.iter().find(|(k, _)| k.0 == path).map(|(_, c)| c.image.clone())
    }

    /// Adds a finished decode; returns the thumbnails that fell out, whose GPU textures the caller frees. The ones
    /// rows asked for in this frame stay even past the limit, or a window with more rows would decode them forever.
    fn insert(&mut self, key: ThumbKey, image: Option<Arc<RenderImage>>, placeholder_in: Option<u64>) -> Vec<Arc<RenderImage>> {
        self.clock += 1;
        self.cache.insert(key, Cached { image, last_used: self.clock, placeholder_in });
        let mut evicted = Vec::new();
        while self.cache.len() > MAX_THUMBS {
            let unseen = self.cache.iter().filter(|(k, _)| !self.is_wanted(k));
            let Some(oldest) = unseen.min_by_key(|(_, c)| c.last_used).map(|(k, _)| k.clone()) else { break };
            evicted.extend(self.cache.remove(&oldest).and_then(|c| c.image));
        }
        evicted
    }

    fn is_wanted(&self, key: &ThumbKey) -> bool {
        self.wanted.values().any(|keys| keys.contains(key))
    }

    /// A frame of window `here` starts: drops the decodes nobody asked for since, neither `here` in its frame before
    /// nor another of the `live` windows; the wants of windows no longer `live` (a closed panel) go.
    fn start_frame(&mut self, here: WindowId, live: &[WindowId]) {
        self.drawing = Some(here);
        self.wanted.retain(|id, _| live.contains(id));
        let last = self.wanted.remove(&here).unwrap_or_default();
        let others = &self.wanted;
        self.pending.retain(|key, _| last.contains(key) || others.values().any(|keys| keys.contains(key)));
    }
}

/// `SF_DATALESS` from <sys/stat.h>: the file's contents are in the cloud, not on this Mac.
const SF_DATALESS: u32 = 0x4000_0000;

fn is_dataless(st_flags: u32) -> bool {
    st_flags & SF_DATALESS != 0
}

/// TH-C6: an iCloud or File Provider file not downloaded yet; reading it for a thumbnail would download it. Reads the
/// flags with one stat, never the contents.
pub(crate) fn is_cloud_placeholder(path: &std::path::Path) -> bool {
    use std::os::macos::fs::MetadataExt as _;
    std::fs::symlink_metadata(path).is_ok_and(|md| is_dataless(md.st_flags()))
}

impl Workspace {
    /// The thumbnail of `e` for its row or tile, when `e` is a local image or document and its decode is done; otherwise
    /// starts the decode (once) and the row shows the page visual until it arrives. Never on a share (or SFTP): a
    /// folder of photos there would read every one over the network.
    pub(crate) fn thumbnail(&self, e: &Entry, cx: &mut Context<Self>) -> Option<Arc<RenderImage>> {
        let has_thumbnail = wayfold_core::preview::is_image(&e.path) || wayfold_core::preview::is_document(&e.path);
        if !matches!(e.kind, Kind::File) || !has_thumbnail || wfs::is_network_path(&e.path) {
            return None;
        }
        let key = (e.path.clone(), e.modified, e.size);
        let listing = e.path.parent().and_then(|dir| self.cache.get(dir)).map_or(0, |l| l.version);
        let mut thumbs = self.thumbs.borrow_mut();
        let thumbs = &mut *thumbs;
        if let Some(window) = thumbs.drawing {
            thumbs.wanted.entry(window).or_default().insert(key.clone());
        }
        thumbs.clock += 1;
        let now = thumbs.clock;
        match thumbs.cache.get_mut(&key) {
            Some(cached) if cached.placeholder_in.is_none_or(|v| v == listing) => {
                cached.last_used = now;
                return cached.image.clone();
            }
            Some(_) => _ = thumbs.cache.remove(&key),
            None => {}
        }
        if let hash_map::Entry::Vacant(slot) = thumbs.pending.entry(key) {
            #[cfg(test)]
            thumbs.requested.push(e.path.clone());
            let task = self.decode_thumbnail(slot.key().clone(), listing, cx);
            slot.insert(task);
        }
        None
    }

    fn decode_thumbnail(&self, key: ThumbKey, listing: u64, cx: &mut Context<Self>) -> Task<()> {
        #[cfg(test)]
        if HOLD.with(std::cell::Cell::get) {
            return Task::ready(());
        }
        let guard = CancelGuard(CancelToken::new());
        let cancel = guard.0.clone();
        let path = key.0.clone();
        let fut = pool::thumbnails().run(move || {
            if cancel.is_cancelled() {
                return None;
            }
            // TH-C6: the page visual stays and the file is not asked for again until its folder lists again.
            if is_cloud_placeholder(&path) {
                return Some(Err(listing));
            }
            let pixels = if wayfold_core::preview::is_image(&path) {
                decode_image(&path, (THUMB_PX, THUMB_PX)).map(|d| d.pixels)
            } else {
                document_thumbnail(&path, THUMB_PX, &cancel)
            };
            Some(Ok(pixels.ok()))
        });
        cx.spawn(async move |this, cx| {
            let _guard = guard;
            let Some(Some(decoded)) = fut.await else { return };
            this.update(cx, |w, cx| match decoded {
                Ok(pixels) => w.finish_thumbnail(key, pixels.map(|p| Arc::new(RenderImage::new(vec![Frame::new(p)]))), cx),
                Err(listing) => w.finish_placeholder(key, listing, cx),
            })
            .ok();
        })
    }

    /// Takes a finished decode (`None`: the file had no thumbnail) into the cache.
    pub(crate) fn finish_thumbnail(&self, key: ThumbKey, image: Option<Arc<RenderImage>>, cx: &mut Context<Self>) {
        self.finish_decode(key, image, None, cx);
    }

    /// Takes a cloud placeholder found while its folder's listing had version `listing`.
    pub(crate) fn finish_placeholder(&self, key: ThumbKey, listing: u64, cx: &mut Context<Self>) {
        self.finish_decode(key, None, Some(listing), cx);
    }

    fn finish_decode(&self, key: ThumbKey, image: Option<Arc<RenderImage>>, placeholder_in: Option<u64>, cx: &mut Context<Self>) {
        let mut thumbs = self.thumbs.borrow_mut();
        // Gone when the row stopped asking: then the thumbnail is not wanted any more.
        let Some(task) = thumbs.pending.remove(&key) else { return };
        task.detach();
        for evicted in thumbs.insert(key, image, placeholder_in) {
            cx.drop_image(evicted, None);
        }
        cx.notify();
    }

    /// Called as a frame of the main window or the preview panel starts: drops the decodes no row or film item asked
    /// for, which stops their jobs unless they already run.
    pub(crate) fn drop_unwanted_thumbnails(&self, window: &Window) {
        let live: Vec<WindowId> = [Some(self.main_window), self.preview_window].into_iter().flatten().map(|w| w.window_id()).collect();
        self.thumbs.borrow_mut().start_frame(window.window_handle().window_id(), &live);
    }
}

#[cfg(test)]
mod tests {
    use super::{Arc, Frame, MAX_THUMBS, PathBuf, RenderImage, SF_DATALESS, Task, ThumbKey, Thumbnails, WindowId, is_dataless};

    #[test]
    fn only_files_flagged_dataless_count_as_cloud_placeholders() {
        const UF_HIDDEN: u32 = 0x8000;
        const SF_ARCHIVED: u32 = 0x1_0000;
        assert!(is_dataless(SF_DATALESS));
        assert!(is_dataless(SF_DATALESS | UF_HIDDEN));
        assert!(!is_dataless(0));
        assert!(!is_dataless(UF_HIDDEN | SF_ARCHIVED));
    }

    fn key(i: usize) -> ThumbKey {
        (PathBuf::from(format!("/p/{i}.png")), None, Some(1))
    }

    fn image() -> Option<Arc<RenderImage>> {
        Some(Arc::new(RenderImage::new(vec![Frame::new(image::RgbaImage::new(1, 1))])))
    }

    #[test]
    fn the_least_recently_used_thumbnail_falls_out_for_the_caller_to_free() {
        let mut thumbs = Thumbnails::default();
        let first = image();
        thumbs.insert(key(0), first.clone(), None);
        for i in 1..MAX_THUMBS {
            thumbs.insert(key(i), None, None);
        }
        let evicted = thumbs.insert(key(MAX_THUMBS), None, None);
        assert_eq!(evicted.len(), 1);
        assert!(Arc::ptr_eq(&evicted[0], first.as_ref().unwrap()));
        assert!(!thumbs.cache.contains_key(&key(0)));
    }

    #[test]
    fn thumbnails_of_rows_in_view_stay_past_the_limit() {
        let wanted = [(WindowId::from(1), (0..=MAX_THUMBS + 1).map(key).collect())].into();
        let mut thumbs = Thumbnails { wanted, ..Thumbnails::default() };
        for i in 0..=MAX_THUMBS {
            assert!(thumbs.insert(key(i), image(), None).is_empty());
        }
        // A row out of view goes first, even when it is the newest.
        thumbs.wanted.values_mut().for_each(|keys| _ = keys.remove(&key(MAX_THUMBS + 1)));
        assert_eq!(thumbs.insert(key(MAX_THUMBS + 1), image(), None).len(), 1);
        assert!(!thumbs.cache.contains_key(&key(MAX_THUMBS + 1)));
        assert_eq!(thumbs.cache.len(), MAX_THUMBS + 1);
    }

    /// The main window draws more often than the preview panel: the panel's film thumbnails must survive that.
    #[test]
    fn a_window_drawing_again_keeps_the_decodes_another_window_asked_for() {
        let (main, panel) = (WindowId::from(1), WindowId::from(2));
        let mut thumbs = Thumbnails::default();
        for (window, k) in [(main, key(0)), (panel, key(1))] {
            thumbs.start_frame(window, &[main, panel]);
            thumbs.wanted.entry(window).or_default().insert(k.clone());
            thumbs.pending.insert(k, Task::ready(()));
        }
        thumbs.start_frame(main, &[main, panel]);
        thumbs.start_frame(main, &[main, panel]);
        assert!(thumbs.pending.contains_key(&key(1)), "the panel's decode stays");
        assert!(!thumbs.pending.contains_key(&key(0)), "the main window stopped asking for its own");

        thumbs.start_frame(main, &[main]);
        assert!(thumbs.pending.is_empty(), "a closed panel's wants go");
    }
}
