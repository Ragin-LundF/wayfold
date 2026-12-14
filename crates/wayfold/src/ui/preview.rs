//! Modeless preview panel (P01–P03). Its Info section (FW-22) shows name, kind, size, dates, path,
//! permissions and tags, or a count and total for a multi-selection; content decodes on a worker
//! with generation-based cancellation.

pub mod filmstrip;
pub mod frame_backdrop;
pub mod media_player;
pub mod pdf_reader;
pub mod pin;
pub mod window;
pub mod wipe;

use crate::app::settings_model::{Mode, Settings};
use crate::ui::browser::{format_time, icon, size_text};
use crate::ui::preview::media_player::{MediaBody, MediaPlayer};
use crate::ui::preview::pdf_reader::pdf_key;
use crate::ui::shell::theme::{NARROW_W, PANE_HEADER_H, Palette, SURFACE_INSET, SURFACE_RADIUS, palette, tag_color};
use crate::ui::shell::workspace::{CancelGuard, Workspace};
use crate::ui::tools::checksum::offers_checksum;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::text::TextView;
use gpui_kit::component::{Disableable as _, Sizable as _};
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use image::Frame;
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::os::unix::fs::MetadataExt as _;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::SystemTime;
use wayfold_core::fs::{Entry, format_size};
use wayfold_core::platform;
use wayfold_core::pool::{self, CancelToken, Pool};
use wayfold_core::preview::{self, MediaKind, Preview};

/// Decoded images kept for going back, newest last: at most this many, and over the byte budget
/// only the newest stays (T-241).
pub(crate) const RECENT_IMAGES: usize = 6;
pub(crate) const RECENT_IMAGE_BYTES: usize = 64 << 20;
/// Smallest height an image gets, also in a short window.
const IMAGE_MIN_H: f32 = 240.;
/// Gap between the reference and the active item in Frame (TH-20); the two images meet at it (TH-17 M7).
const PAIR_GAP: f32 = 8.;

/// Room an image gets in the preview, in points: the content width and the height that keeps the
/// file info and the size line in view.
#[derive(Clone, Copy)]
pub(crate) struct ImageRoom {
    pub(crate) width: f32,
    pub(crate) max_h: f32,
}

impl ImageRoom {
    /// The room a song's cover gets: the image room above the control strip.
    fn cover_room(self) -> ImageRoom {
        ImageRoom { width: self.width, max_h: (self.max_h - AUDIO_PLAYER_H - MEDIA_GAP).max(COVER_PLACEHOLDER_H) }
    }

    /// One side of a pair (TH-20): both sides fit into the same box.
    fn half(self) -> ImageRoom {
        ImageRoom { width: ((self.width - PAIR_GAP) / 2.).max(0.), max_h: self.max_h }
    }

    fn differs(self, other: ImageRoom) -> bool {
        (self.width - other.width).abs() > 0.5 || (self.max_h - other.max_h).abs() > 0.5
    }

    /// The image's drawn size: as wide as the room allows, at most `max_h` high and never beyond
    /// its pixel size in points, keeping its aspect ratio.
    pub(crate) fn fit(self, image: Size<DevicePixels>, scale: f32) -> Size<Pixels> {
        let (w, h) = (image.width.0 as f32, image.height.0 as f32);
        if w <= 0. || h <= 0. {
            return Size::default();
        }
        let height = (self.width * h / w).min(self.max_h).min(h / scale);
        size(px(height * w / h), px(height))
    }
}

/// The preview's layout read back from the last frame drawn (T-246), so the image's room follows
/// the real scroll area, filmstrip and details in the side pane and in the panel.
#[derive(Clone, Copy, Default)]
struct PreviewLayout {
    /// The window `room` was measured in: a decode waits for a room measured in its own window.
    window: Option<WindowId>,
    room: Option<ImageRoom>,
    /// Height of the body's parts other than the stage: filmstrip, details and the gaps between.
    others: f32,
    /// The stage's height with no candidate shown: a candidate keeps it, so the filmstrip under the mouse stays put.
    stage_h: f32,
    content_left: f32,
    content_w: f32,
}

pub(crate) type PreviewKey = (PathBuf, Option<SystemTime>);

/// What the listing does not read but the Info section shows: the creation time and permission
/// bits, read with one stat off the UI thread.
#[derive(Clone, Copy)]
struct FileStat {
    created: Option<SystemTime>,
    mode: u32,
}

/// What the selection summary depends on: the selection, and the rows it is counted over.
#[derive(PartialEq)]
struct SummaryKey {
    tab: crate::app::state::TabId,
    selection_version: u64,
    /// `Some` with the results' version while the tab shows search results.
    search_version: Option<u64>,
    filter: String,
    filters: crate::app::state::Filters,
    /// The version of each listing the rows come from (0 when not loaded).
    listings: Vec<u64>,
}

/// A decoded image among the recent ones.
struct RecentImage {
    key: PreviewKey,
    /// The box (width × height in pixels) it was decoded for; a box clearly larger decodes it again.
    decoded_box: (u32, u32),
    /// The file's size as shown, for an image file; `None` for a Quick Look thumbnail.
    file_size: Option<(usize, usize)>,
    image: Arc<RenderImage>,
}

#[derive(Default)]
pub struct PreviewState {
    pub path: Option<PathBuf>,
    pub modified: Option<SystemTime>,
    /// Content other than images: those are shown from `recent`.
    pub content: Option<Preview>,
    task: Option<Task<()>>,
    /// The decode box of the latest request for the current file.
    requested_box: (u32, u32),
    recent: VecDeque<RecentImage>,
    layout: Rc<Cell<PreviewLayout>>,
    /// Plays the media file under the cursor; dropped with the preview.
    pub(crate) media: MediaPlayer,
    /// The entry `stat` belongs to (or is being read for), with its folder listing's version, so
    /// a change seen in the folder (e.g. a chmod) reads it again.
    stat_key: Option<(PreviewKey, u64)>,
    /// `None` while reading; `Some(None)` when the stat failed.
    stat: Option<Option<FileStat>>,
    stat_task: Option<Task<()>>,
    /// Bumped per stat request: a queued stat for an entry already left skips its work.
    stat_generation: Arc<AtomicU64>,
    /// The last selection summary, recomputed only when its key changes (render runs per frame).
    summary: RefCell<Option<(SummaryKey, Option<SharedString>)>>,
    /// TH-13: the film item under the mouse, shown on the stage instead of the selection.
    pub(crate) candidate: Option<PathBuf>,
}

impl PreviewState {
    fn key(&self) -> Option<PreviewKey> {
        Some((self.path.clone()?, self.modified))
    }

    /// The current preview's image, if it is one.
    fn shown(&self) -> Option<&RecentImage> {
        let key = self.key()?;
        self.recent.iter().find(|r| r.key == key)
    }

    pub(crate) fn shown_image(&self) -> Option<Arc<RenderImage>> {
        self.shown().map(|r| r.image.clone())
    }

    /// Shows a recently decoded image again (moved to newest); false when it is not kept.
    fn recall(&mut self, key: &PreviewKey) -> bool {
        let Some(at) = self.recent.iter().position(|r| r.key == *key) else { return false };
        let entry = self.recent.remove(at).expect("position is in range");
        self.requested_box = entry.decoded_box;
        self.recent.push_back(entry);
        true
    }

    /// True when the shown image was cut down to fit its decode box and `fit_box` is clearly larger
    /// than what was asked for in that limiting side, e.g. after widening the pane or moving to the
    /// panel. An image that touches neither side of its box is complete.
    fn wants_sharper(&self, fit_box: (u32, u32)) -> bool {
        let Some(shown) = self.shown() else { return false };
        let size = shown.image.size(0);
        let (width, height) = (u32::try_from(size.width.0).unwrap_or(0), u32::try_from(size.height.0).unwrap_or(0));
        let (decoded, requested) = (shown.decoded_box, self.requested_box);
        // ImageIO rounds the scaled side, so "touches the box" allows 2 px.
        let grows =
            |shown: u32, decoded: u32, wanted: u32, asked: u32| shown + 2 >= decoded && u64::from(wanted) * 4 > u64::from(asked) * 5;
        grows(width, decoded.0, fit_box.0, requested.0) || grows(height, decoded.1, fit_box.1, requested.1)
    }

    /// Makes `content`, decoded for `decoded_box`, the current preview. An image's pixels become a
    /// GPUI image among the recent ones, replacing an older decode of the same file; returns the
    /// images that fell out, whose GPU textures the caller frees.
    fn show(&mut self, key: PreviewKey, decoded_box: (u32, u32), content: Preview) -> Vec<Arc<RenderImage>> {
        let (file_size, pixels) = match content {
            Preview::Image { width, height, pixels } => (Some((width, height)), pixels),
            Preview::Thumbnail(pixels) => (None, pixels),
            other => {
                self.content = Some(other);
                return Vec::new();
            }
        };
        self.content = None;
        let mut evicted = Vec::new();
        if let Some(at) = self.recent.iter().position(|r| r.key == key) {
            evicted.extend(self.recent.remove(at).map(|r| r.image));
        }
        let image = Arc::new(RenderImage::new(vec![Frame::new(pixels)]));
        self.recent.push_back(RecentImage { key, decoded_box, file_size, image });
        while self.recent.len() > RECENT_IMAGES || (self.recent.len() > 1 && self.recent_bytes() > RECENT_IMAGE_BYTES) {
            evicted.extend(self.recent.pop_front().map(|r| r.image));
        }
        evicted
    }

    pub(crate) fn recent_bytes(&self) -> usize {
        self.recent.iter().map(|r| r.image.as_bytes(0).map_or(0, <[u8]>::len)).sum()
    }

    /// Decode box of the latest request: set when a decode starts, before its result arrives.
    #[cfg(test)]
    pub(crate) fn requested_box(&self) -> (u32, u32) {
        self.requested_box
    }

    #[cfg(test)]
    pub(crate) fn recent_len(&self) -> usize {
        self.recent.len()
    }
}

pub(crate) fn thumb_dir() -> PathBuf {
    std::env::temp_dir().join("wayfold-quicklook")
}

impl Workspace {
    /// Start decoding when the focused file changed, or when its image needs a clearly larger
    /// decode; images are fitted into `fit_box` (width × height in pixels). Dropping the old task discards its
    /// result, skips its job if it has not started, and stops its Quick Look thumbnail.
    fn request_preview(&mut self, e: &Entry, fit_box: (u32, u32), cx: &mut Context<Self>) {
        let fit_box = (fit_box.0.min(preview::MAX_PREVIEW_PX), fit_box.1.min(preview::MAX_PREVIEW_PX));
        let key = (e.path.clone(), e.modified);
        if self.preview.key().as_ref() == Some(&key) {
            if !self.preview.wants_sharper(fit_box) {
                return;
            }
            // Per side the larger box: a side that shrank must not make the new decode smaller.
            let asked = self.preview.requested_box;
            self.preview.requested_box = (asked.0.max(fit_box.0), asked.1.max(fit_box.1));
        } else {
            self.preview.path = Some(e.path.clone());
            self.preview.modified = e.modified;
            self.preview.content = None;
            if self.preview.recall(&key) {
                self.preview.task = None;
                return;
            }
            if e.is_dir() {
                self.preview.task = None;
                if !self.folder_sizes.contains_key(&e.path) {
                    self.compute_size(e.path.clone(), cx);
                }
                return;
            }
            self.preview.requested_box = fit_box;
        }
        let fit_box = self.preview.requested_box;
        let path = e.path.clone();
        // Dropping the task (the next preview) cancels a running Quick Look thumbnail.
        let guard = CancelGuard(CancelToken::new());
        let cancel = guard.0.clone();
        let fut = self.preview_pool_for(&path).run(move || preview::load(&path, &thumb_dir(), fit_box, &cancel));
        self.preview.task = Some(cx.spawn(async move |this, cx| {
            let _guard = guard;
            let Some(content) = fut.await else { return };
            this.update(cx, |w, cx| {
                if w.preview.key().as_ref() == Some(&key) {
                    for image in w.preview.show(key, fit_box, content) {
                        cx.drop_image(image, None);
                    }
                    cx.notify();
                }
            })
            .ok();
        }));
    }

    /// Reads the Info section's creation time and permissions when the focused entry changed.
    fn request_stat(&mut self, e: &Entry, cx: &mut Context<Self>) {
        let listing = e.path.parent().and_then(|dir| self.cache.get(dir)).map_or(0, |l| l.version);
        let key = ((e.path.clone(), e.modified), listing);
        if self.preview.stat_key.as_ref() == Some(&key) {
            return;
        }
        self.preview.stat_key = Some(key.clone());
        self.preview.stat = None;
        let path = e.path.clone();
        let generation = self.preview.stat_generation.fetch_add(1, Ordering::Relaxed) + 1;
        let current = self.preview.stat_generation.clone();
        // A working symlink shows its target's permissions; a broken one has no target, so the link's.
        let fut = self.preview_pool_for(&path).run(move || {
            if current.load(Ordering::Relaxed) != generation {
                return None;
            }
            let md = std::fs::metadata(&path).or_else(|_| std::fs::symlink_metadata(&path)).ok();
            Some(md.map(|md| FileStat { created: md.created().ok(), mode: md.mode() }))
        });
        self.preview.stat_task = Some(cx.spawn(async move |this, cx| {
            let Some(Some(stat)) = fut.await else { return };
            this.update(cx, |w, cx| {
                if w.preview.stat_key.as_ref() == Some(&key) {
                    w.preview.stat = Some(stat);
                    cx.notify();
                }
            })
            .ok();
        }));
    }

    /// The pool for preview work on `path`. Local decodes get their own pool: they cannot be stopped
    /// once started, and must not hold up listings.
    pub(crate) fn preview_pool_for(&self, path: &std::path::Path) -> &'static Pool {
        let pool = self.pool_for(path);
        if std::ptr::eq(pool, pool::local()) { pool::preview() } else { pool }
    }

    /// Forgets the preview and frees the recent images' GPU textures, when the preview closes.
    pub(crate) fn forget_preview(&mut self, cx: &mut Context<Self>) {
        self.release_media(cx);
        let images: Vec<_> = std::mem::take(&mut self.preview).recent.into_iter().map(|r| r.image).collect();
        // Deferred: inside a window's update `drop_image` cannot reach that window's atlas.
        cx.defer(move |cx| {
            for image in images {
                cx.drop_image(image, None);
            }
        });
    }
}

/// The preview's size line: the folder size state, or a file's formatted and exact size.
pub(crate) fn preview_size(w: &Workspace, e: &Entry) -> SharedString {
    if e.is_dir() {
        size_text(w, e)
    } else {
        let unit = |s: u64| if s == 1 { "byte" } else { "bytes" };
        e.size.map(|s| format!("{} · {s} {}", format_size(s), unit(s))).unwrap_or_else(|| "—".into()).into()
    }
}

/// "Text · 1 B · 1 byte": the line under the name.
pub(crate) fn kind_and_size(w: &Workspace, e: &Entry) -> SharedString {
    format!("{} · {}", e.kind_label(), preview_size(w, e)).into()
}

const DIMENSIONS: &str = "Dimensions";

/// The metadata list: an image's pixel size once decoded, dates, permissions (once read) and the folder it is in.
pub(crate) fn info_details(w: &Workspace, e: &Entry) -> Vec<(&'static str, SharedString)> {
    let key = (e.path.clone(), e.modified);
    let mut rows = Vec::new();
    if let Some((width, height)) = w.preview.recent.iter().find(|r| r.key == key).and_then(|r| r.file_size) {
        rows.push((DIMENSIONS, format!("{width} × {height} px").into()));
    }
    rows.push(("Modified", format_time(e.modified).into()));
    let for_entry = w.preview.stat_key.as_ref().is_some_and(|(stat_key, _)| *stat_key == key);
    match w.preview.stat.filter(|_| for_entry) {
        Some(Some(stat)) => {
            rows.push(("Created", format_time(stat.created).into()));
            rows.push(("Permissions", permissions_text(stat.mode).into()));
        }
        Some(None) => rows.push(("Permissions", "unavailable".into())),
        None => {}
    }
    let folder = e.path.parent().unwrap_or(&e.path);
    rows.push(("Where", crate::demo::shown_path(folder).into()));
    rows
}

/// "2 items, 3 KB" for a multi-selection: the count and the total size of its files.
pub(crate) fn selection_summary(w: &Workspace) -> Option<SharedString> {
    let t = w.tab();
    if t.selection.len() < 2 {
        return None;
    }
    let key = summary_key(w);
    let mut cached = w.preview.summary.borrow_mut();
    if let Some((cached_key, summary)) = cached.as_ref()
        && *cached_key == key
    {
        return summary.clone();
    }
    let rows = w.rows();
    let selected = t.selected(&rows);
    let bytes: u64 = selected.iter().filter(|e| !e.is_dir()).filter_map(|e| e.size).sum();
    let summary = Some(SharedString::from(format!("{} items, {}", selected.len(), format_size(bytes))));
    *cached = Some((key, summary.clone()));
    summary
}

fn summary_key(w: &Workspace) -> SummaryKey {
    let t = w.tab();
    SummaryKey {
        tab: t.id,
        selection_version: t.selection_version,
        search_version: w.search.active_for(t.id).then_some(w.search.version),
        filter: t.filter.clone(),
        filters: w.filters,
        listings: t.tree_dirs().map(|dir| w.cache.get(dir).map_or(0, |l| l.version)).collect(),
    }
}

/// The permission bits as `ls` shows them, e.g. "rw-r--r--"; setuid, setgid and sticky take the
/// execute spot of owner, group and others ("rwsr-xr-x", "rw-r--r-T").
pub(crate) fn permissions_text(mode: u32) -> String {
    (0..9)
        .map(|i| {
            let on = mode & (0o400 >> i) != 0;
            let special = i % 3 == 2 && mode & (0o4000 >> (i / 3)) != 0;
            match (on, special) {
                (true, true) => ['s', 's', 't'][i / 3],
                (false, true) => ['S', 'S', 'T'][i / 3],
                (true, false) => ['r', 'w', 'x'][i % 3],
                (false, false) => '-',
            }
        })
        .collect()
}

/// Image decode box: the image's room in device pixels, so it stays sharp on Retina.
fn image_box(room: ImageRoom, window: &Window) -> (u32, u32) {
    let device_px = |points: f32| (points * window.scale_factor()).ceil() as u32;
    (device_px(room.width), device_px(room.max_h))
}

impl PreviewLayout {
    /// The room measured in `window`; `None` until a frame was drawn there.
    fn room_in(&self, window: &Window) -> Option<ImageRoom> {
        self.room.filter(|_| self.window == Some(window.window_handle().window_id()))
    }
}

/// Reads the preview body's parts (stage, filmstrip, details) back after layout.
fn measure_body(layout: &Rc<Cell<PreviewLayout>>, candidate: bool) -> impl Fn(Vec<Bounds<Pixels>>, &mut Window, &mut App) + 'static {
    let layout = layout.clone();
    move |parts, _, _| {
        let (Some(stage), Some(last)) = (parts.first(), parts.last()) else { return };
        let mut l = layout.get();
        if !candidate {
            l.stage_h = stage.size.height.to_f64() as f32;
        }
        l.content_left = stage.left().to_f64() as f32;
        l.content_w = stage.size.width.to_f64() as f32;
        l.others = ((last.bottom() - stage.top()) - stage.size.height).to_f64() as f32;
        layout.set(l);
    }
}

/// Reads the preview's scroll area back after layout and turns it into the image's room; a new
/// room draws the preview again. The room does not depend on the stage's height, so this settles
/// after one more frame.
fn measure_room(layout: &Rc<Cell<PreviewLayout>>, workspace: EntityId) -> impl Fn(Vec<Bounds<Pixels>>, &mut Window, &mut App) + 'static {
    let layout = layout.clone();
    move |parts, window, cx| {
        let [_head, scroll] = parts.as_slice() else { return };
        let mut l = layout.get();
        // The body's padding: the same on every side.
        let pad = l.content_left - scroll.left().to_f64() as f32;
        let max_h = (scroll.size.height.to_f64() as f32 - 2. * pad - l.others).max(IMAGE_MIN_H);
        let room = ImageRoom { width: l.content_w, max_h };
        let id = window.window_handle().window_id();
        let changed = l.window != Some(id) || l.room.is_none_or(|old| old.differs(room));
        l.window = Some(id);
        l.room = Some(room);
        layout.set(l);
        if changed {
            // Deferred: a notify while the frame is drawn does not schedule another frame.
            cx.defer(move |cx| cx.notify(workspace));
        }
    }
}

pub fn render_preview(w: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) -> impl IntoElement {
    let p = palette(cx);
    let in_panel = w.is_preview_panel(window);
    // A narrow window lays the inspector over the list (TH-17 M1).
    let overlay = !in_panel && window.viewport_size().width.to_f64() as f32 <= NARROW_W;
    // Q7: a remote item is previewed only after a download; nothing here reads or stats it.
    if crate::ui::remote::is_remote(w.tab()) {
        let note = div().id("preview-remote").test_support().role(Role::Status).aria_label(crate::ui::remote::NO_PREVIEW);
        let card = preview_frame(in_panel, overlay, cx)
            .id("preview")
            .child(preview_head(w, None, cx))
            .child(note.p_4().text_color(p.muted).child(crate::ui::remote::NO_PREVIEW));
        return side_inset(in_panel, card);
    }
    let focused = w.focused_entry();
    if w.mode == Mode::Stack {
        // A player not drawn would keep playing.
        w.reset_media(cx);
        let card = preview_frame(in_panel, overlay, cx)
            .bg(p.paper)
            .id("preview")
            .child(preview_head(w, focused.as_ref(), cx))
            .child(div().flex_1().min_h_0().child(crate::ui::stack::render_stack(w, window, cx)));
        return side_inset(in_panel, card);
    }
    // The stage shows the hovered film item; everything else stays with the selection. With nothing selected there is
    // no stage height to keep, and a growing stage would move the strip away from the mouse: no candidate then.
    let candidate = w.preview.candidate.clone().filter(|_| focused.is_some()).and_then(|c| crate::ui::preview::filmstrip::film_item(w, &c));
    let staged = candidate.clone().or_else(|| focused.clone());
    // TH-20: with a reference pinned, Frame shows it beside the active item.
    let paired = w.mode == Mode::Frame && w.pin.is_some();
    // TH-21: the wipe shows both images in one viewport, as wide as a single item's.
    let wiping = paired && w.wiping();
    let halved = paired && !wiping;
    let side = |r: ImageRoom| if halved { r.half() } else { r };
    let room = w.preview.layout.get().room_in(window).map(side);
    // Before the first room, a fair guess: the cover is decoded once per open.
    let cover_box = room.map_or((COVER_GUESS_PX, COVER_GUESS_PX), |room| image_box(room.cover_room(), window));
    if let Some(e) = &focused {
        w.request_stat(e, cx);
    }
    if paired {
        w.check_pin(focused.as_ref().map(|e| e.path.as_path()), cx);
        if let Some(room) = room {
            w.load_pin(image_box(room, window), cx);
        }
    }
    // The player follows the selection, so a peek at a film item never stops a playing song or video; a player not
    // drawn is hidden.
    let media = w.sync_media(focused.as_ref(), cover_box, window, cx).filter(|_| candidate.is_none());
    // A media file that opens or plays needs no decode; one that cannot play gets the normal preview.
    if let (Some(e), Some(room), None) = (&staged, room, &media) {
        w.request_preview(e, image_box(room, window), cx);
    }
    let layout = w.preview.layout.clone();
    let head = preview_head(w, focused.as_ref(), cx);

    // A candidate taller or shorter than the selection's stage would move the strip away from the mouse.
    let pinned = candidate.as_ref().map(|_| layout.get().stage_h);
    let has_candidate = pinned.is_some();
    let stage = match &staged {
        None => div().debug_selector(|| "preview-empty".into()).text_color(p.muted).child("Select a file to preview.").into_any_element(),
        Some(e) if wiping => crate::ui::preview::wipe::render_wipe(w, e, room, window, cx),
        Some(e) => stage_content(w, e, media, pinned, halved, window, cx),
    };
    let stage = div()
        .w_full()
        .relative()
        .debug_selector(|| "preview-stage".into())
        .when(!halved, |d| d.when_some(pinned, |d, h| d.h(px(h)).overflow_hidden()))
        .child(stage)
        .when_some(candidate, |d, c| d.child(candidate_name(&c, cx)));
    // A pair keeps the pinned height as a whole, captions included.
    let stage = if halved {
        pair(w, stage, staged.as_ref(), room, window, cx).when_some(pinned, |d, h| d.h(px(h)).overflow_hidden()).into_any_element()
    } else {
        stage.into_any_element()
    };
    let glows = w.mode == Mode::Frame && !crate::ui::shell::theme::flat_window(cx);
    let backdrop = staged.as_ref().filter(|_| glows).and_then(|e| w.frame_backdrop(e, cx));
    let stage = crate::ui::preview::frame_backdrop::behind(stage, backdrop);
    let film = crate::ui::preview::filmstrip::render_filmstrip(w, focused.as_ref(), layout.get().content_w, cx);
    let body = v_flex()
        .p_4()
        .gap_3()
        .child(stage)
        .children(film)
        .when_some(focused, |d, e| d.child(details(w, &e, in_panel, cx)))
        .on_children_prepainted(measure_body(&layout, has_candidate));
    let card = preview_frame(in_panel, overlay, cx)
        .on_children_prepainted(measure_room(&layout, cx.entity_id()))
        .id("preview")
        .child(head)
        .child(div().id("preview-scroll").flex_1().overflow_y_scroll().child(body));
    side_inset(in_panel, card)
}

/// The stage: the image, text, player, folder size or a note, for `e`; an image at most `max_h` high when given.
fn stage_content(
    w: &mut Workspace,
    e: &Entry,
    media: Option<MediaBody>,
    max_h: Option<f32>,
    paired: bool,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) -> AnyElement {
    let room = w.preview.layout.get().room.map(|r| {
        let r = if paired { r.half() } else { r };
        ImageRoom { width: r.width, max_h: max_h.map_or(r.max_h, |h| h.min(r.max_h)) }
    });
    if e.is_dir() {
        return folder_body(w, e, false, cx);
    }
    if let Some(media) = media {
        let (body, height) = media_body(media, room, window.scale_factor(), cx);
        if let Some(room) = room {
            w.preview.media.fit_model(room.width, height);
        }
        return body;
    }
    if let Some(shown) = w.preview.shown() {
        // Before the first room in this window, the room of the window it was drawn in last.
        let drawn = room.unwrap_or(ImageRoom { width: 0., max_h: 0. }).fit(shown.image.size(0), window.scale_factor());
        // In a pair the active image sits at the gap, beside the reference.
        return h_flex()
            .map(|d| if paired { d.justify_start() } else { d.justify_center() })
            .child(img(shown.image.clone()).debug_selector(|| "preview-image".into()).w(drawn.width).h(drawn.height))
            .into_any_element();
    }
    content_body(w.preview.content.as_ref(), &e.path, room, false, cx)
}

/// Content other than an image, in `room`: text, Markdown, HTML, a table or a note. The reference's copy takes
/// other element ids, so both sides of a pair keep their own scroll state.
fn content_body(
    content: Option<&Preview>,
    path: &std::path::Path,
    room: Option<ImageRoom>,
    reference: bool,
    cx: &mut Context<Workspace>,
) -> AnyElement {
    let p = palette(cx);
    let id = |name: &'static str| -> ElementId { if reference { (name, 1usize).into() } else { name.into() } };
    // Text keeps the image's room and scrolls in it, so the details below stay in reach.
    let scrolled = |content: AnyElement| {
        div()
            .id(id("preview-text"))
            .debug_selector(move || if reference { "pin-text" } else { "preview-text" }.into())
            .when_some(room, |d, room| d.max_h(px(room.max_h)))
            .overflow_y_scroll()
            .child(content)
            .into_any_element()
    };
    match content {
        // Images arrive in `recent`, never in `content`.
        None | Some(Preview::Image { .. } | Preview::Thumbnail(_)) => {
            div().text_color(p.muted).child("Loading preview…").into_any_element()
        }
        Some(Preview::Text { text, truncated }) => scrolled(
            v_flex()
                .gap_1()
                .child(div().font_family("Menlo").text_xs().whitespace_normal().child(SharedString::from(text.clone())))
                .when(*truncated, |d| d.child(div().text_xs().text_color(p.warning).child("Preview truncated")))
                .into_any_element(),
        ),
        Some(Preview::Markdown(md)) => scrolled(TextView::markdown(id("md-preview"), md.clone()).selectable(true).into_any_element()),
        Some(Preview::Html(html)) => scrolled(
            v_flex()
                .gap_2()
                .child(div().text_xs().text_color(p.muted).child("Static HTML preview (scripts and remote content disabled)"))
                .child(TextView::html(id("html-preview"), html.clone()).selectable(true))
                .into_any_element(),
        ),
        Some(Preview::Csv { rows, truncated }) => scrolled(csv_table(id("csv"), rows, *truncated, cx)),
        Some(Preview::Unsupported(why)) => v_flex()
            .gap_2()
            .child(div().text_color(p.muted).child(SharedString::from(format!("No preview: {why}"))))
            .child(quick_look_button(id("ql"), path))
            .into_any_element(),
    }
}

/// TH-20: the reference and the active item side by side, each with its name under it, the reference's with a pin.
fn pair(w: &Workspace, active: Div, staged: Option<&Entry>, room: Option<ImageRoom>, window: &Window, cx: &mut Context<Workspace>) -> Div {
    let p = palette(cx);
    let pin = w.pin.as_ref().expect("a pair has a reference");
    let caption = |name: String, reference: bool| {
        h_flex()
            .gap_1()
            .text_sm()
            .text_color(p.muted)
            .when(reference, |d| {
                let pin = div().id("pin-caption-icon").test_support().role(Role::Image).aria_label("Pinned reference");
                d.debug_selector(|| "pin-caption".into()).child(pin.child(icon("pin").size(px(14.))))
            })
            .child(div().min_w_0().truncate().child(name))
    };
    let side = || v_flex().flex_1().min_w_0().gap_2();
    let reference = side().child(reference_body(w, room, window, cx)).child(caption(pin.entry.display_name(), true).justify_end());
    let active = side().child(active).children(staged.map(|e| caption(e.display_name(), false)));
    h_flex().w_full().items_start().gap(px(PAIR_GAP)).child(reference).child(active)
}

/// The reference's side: its image or content, a folder's size, or "Reference missing" with Unpin.
fn reference_body(w: &Workspace, room: Option<ImageRoom>, window: &Window, cx: &mut Context<Workspace>) -> AnyElement {
    let p = palette(cx);
    let pin = w.pin.as_ref().expect("a pair has a reference");
    if pin.missing {
        let unpin =
            Button::new("pin-unpin-missing").small().icon(icon("pin-off")).label("Unpin").on_click(cx.listener(|w, _, _, cx| w.unpin(cx)));
        return v_flex()
            .debug_selector(|| "pin-missing".into())
            .gap_2()
            .items_start()
            .child(div().text_color(p.muted).child("Reference missing"))
            .child(unpin)
            .into_any_element();
    }
    if pin.entry.is_dir() {
        return folder_body(w, &pin.entry, true, cx);
    }
    if let Some(image) = &pin.image {
        let drawn = room.unwrap_or(ImageRoom { width: 0., max_h: 0. }).fit(image.size(0), window.scale_factor());
        let shown = img(image.clone()).debug_selector(|| "pin-image".into()).w(drawn.width).h(drawn.height);
        // The reference sits at the gap, beside the active image (TH-17 M7).
        return h_flex().justify_end().child(shown).into_any_element();
    }
    content_body(pin.content.as_ref(), &pin.entry.path, room, true, cx)
}

/// The hovered film item's name over the stage's bottom edge, so a candidate never passes for the selection.
fn candidate_name(e: &Entry, cx: &mut Context<Workspace>) -> impl IntoElement {
    let p = palette(cx);
    h_flex().absolute().left_0().right_0().bottom(px(8.)).justify_center().child(
        div()
            .debug_selector(|| "preview-candidate".into())
            .max_w_full()
            .px_2()
            .py_0p5()
            .rounded_md()
            .bg(p.paper.opacity(0.9))
            .text_sm()
            .truncate()
            .child(e.display_name()),
    )
}

/// The selection's details: name and Info, kind · size, tags, the metadata list and the tools.
fn details(w: &Workspace, e: &Entry, in_panel: bool, cx: &mut Context<Workspace>) -> impl IntoElement {
    let p = palette(cx);
    let info = Button::new("preview-info-button")
        .ghost()
        .small()
        .icon(icon("info"))
        .accessibility_label("Get Info")
        .tooltip("Get Info")
        .on_click(cx.listener(|w, _, _, cx| w.compute_sizes(cx)));
    v_flex()
        .debug_selector(|| "preview-info".into())
        .gap_2()
        .when_some(selection_summary(w), |d, summary| {
            d.child(div().debug_selector(|| "preview-selection".into()).text_sm().font_weight(FontWeight::SEMIBOLD).child(summary))
        })
        .child(
            h_flex()
                .gap_2()
                .child(div().flex_1().min_w_0().text_size(px(18.)).font_weight(FontWeight::SEMIBOLD).truncate().child(e.display_name()))
                .child(info),
        )
        .child(div().text_sm().text_color(p.muted).child(kind_and_size(w, e)))
        .child(tag_chips(e, in_panel, cx))
        .child(div().h(px(1.)).bg(p.line))
        .children(info_details(w, e).into_iter().map(|(label, value)| {
            h_flex()
                .when(label == DIMENSIONS, |d| d.debug_selector(|| "preview-image-size".into()))
                .gap_3()
                .text_sm()
                .child(div().flex_none().text_color(p.muted).child(label))
                .child(div().flex_1().min_w_0().text_right().child(value))
        }))
        .when_some(e.error.clone(), |d, err| d.child(div().text_sm().text_color(p.danger).child(SharedString::from(err))))
        .when(!in_panel && pdf_key(e).is_some(), |d| d.child(h_flex().child(read_in_panel_button(cx))))
        // The panel window has no dialog layer: there the Tools menu and the palette open it.
        .when(!in_panel, |d| {
            d.child(h_flex().gap_2().when(offers_checksum(w, e), |d| d.child(checksum_button(cx))).child(permissions_button(cx)))
        })
}

/// The entry's Finder tags as chips, and (in the side pane, which has a dialog layer) a button to edit them.
fn tag_chips(e: &Entry, in_panel: bool, cx: &mut Context<Workspace>) -> impl IntoElement {
    let p = palette(cx);
    let chips = e.tags.iter().map(|t| {
        h_flex()
            .gap_1()
            .px_2()
            .py_0p5()
            .rounded_full()
            .border_1()
            .border_color(p.line)
            .bg(p.paper)
            .text_sm()
            .child(div().size(px(8.)).rounded_full().bg(tag_color(t.color, &p).unwrap_or(p.muted)))
            .child(SharedString::from(t.name.clone()))
    });
    let add = Button::new("preview-add-tag")
        .small()
        .icon(icon("plus"))
        .when(e.tags.is_empty(), |b| b.label("Add tag"))
        .accessibility_label("Edit tags")
        .tooltip("Edit tags")
        .on_click(cx.listener(|w, _, window, cx| w.tags_dialog(window, cx)));
    h_flex().flex_wrap().gap_2().children(chips).when(!in_panel, |d| d.child(add))
}

/// The panel's preview while it opens or shows a PDF (T-244): `body` (PDFKit's view, or a note
/// while the document opens) fills the room below the header.
pub fn render_pdf_reader(w: &mut Workspace, body: impl IntoElement, cx: &mut Context<Workspace>) -> impl IntoElement {
    let focused = w.focused_entry();
    preview_frame(true, false, cx).id("preview").child(preview_head(w, focused.as_ref(), cx)).child(div().flex_1().min_h_0().child(body))
}

/// The inspector's card: glass in the side pane (TH-13), paper filling the panel window. Laid over the list
/// (`overlay`) it is paper too: list text showing through glass would clash with the inspector's own.
fn preview_frame(in_panel: bool, overlay: bool, cx: &mut Context<Workspace>) -> Div {
    let p = palette(cx);
    let card = v_flex().size_full().overflow_hidden().bg(frame_fill(&p, in_panel, overlay));
    if in_panel {
        return card;
    }
    card.rounded(px(SURFACE_RADIUS)).border_1().border_color(p.line).shadow_sm()
}

fn frame_fill(p: &Palette, in_panel: bool, overlay: bool) -> Hsla {
    if in_panel || overlay { p.paper } else { p.glass }
}

/// The side pane keeps the window inset on its right, as the file surface does.
fn side_inset(in_panel: bool, card: impl IntoElement) -> Div {
    div().size_full().when(!in_panel, |d| d.pr(px(SURFACE_INSET))).child(card)
}

/// The inspector's name in each mode (R15).
pub(crate) fn inspector_title(mode: Mode) -> &'static str {
    match mode {
        Mode::Glide => "Preview",
        Mode::Frame => "Review",
        Mode::Stack => "Stack",
    }
}

/// Header: title, mode, Quick Look (maximize) for the selection, close.
fn preview_head(w: &Workspace, focused: Option<&Entry>, cx: &mut Context<Workspace>) -> Div {
    let quick_look = focused.map(|e| {
        let path = e.path.clone();
        Button::new("preview-quick-look").ghost().icon(icon("maximize-2")).accessibility_label("Quick Look").tooltip("Quick Look").on_click(
            move |_, _, _| {
                let _ = platform::quick_look(&path);
            },
        )
    });
    let title = inspector_title(cx.global::<Settings>().mode);
    h_flex()
        .flex_none()
        .h(px(PANE_HEADER_H + 8.))
        .px_4()
        .gap_1()
        .child(div().debug_selector(move || format!("inspector-title-{title}")).font_weight(FontWeight::SEMIBOLD).child(title))
        .child(div().flex_1())
        .children(crate::ui::preview::wipe::wipe_button(w, cx))
        .children(pin_button(w, focused.is_some(), cx))
        .child(mode_button(w.prefs.preview_window, cx))
        .children(quick_look)
        .child(Button::new("preview-close").ghost().icon(icon("x")).tooltip("Close preview (Space / Esc)").on_click(cx.listener(
            |w, _, window, cx| {
                if !w.is_preview_panel(window) {
                    w.focus_browser(window, cx);
                }
                w.set_preview_open(false, cx);
            },
        )))
}

/// Height of the control strip for music: AVKit's inline control bar, with nothing above it.
const AUDIO_PLAYER_H: f32 = 56.;
/// Gap between a song's cover and its control strip.
const MEDIA_GAP: f32 = 12.;
/// Height of the music icon's box when a song has no cover.
const COVER_PLACEHOLDER_H: f32 = 160.;
/// Cover decode box (pixels per side) while the image room is not measured yet.
const COVER_GUESS_PX: u32 = 1024;

/// The player, or a note while the file opens, and its height. A video fills the image's room; the
/// player letterboxes it. Music shows its cover (or a music icon) above the control strip.
fn media_body(media: MediaBody, room: Option<ImageRoom>, scale: f32, cx: &mut Context<Workspace>) -> (AnyElement, f32) {
    let (native, kind, cover) = match media {
        MediaBody::Opening => {
            let note = div().debug_selector(|| "preview-media-opening".into()).text_color(palette(cx).muted).child("Opening…");
            return (note.into_any_element(), 0.);
        }
        MediaBody::Player { native, kind, cover } => (native, kind, cover),
    };
    let height = match kind {
        MediaKind::Audio => AUDIO_PLAYER_H,
        MediaKind::Video | MediaKind::Model => room.map_or(IMAGE_MIN_H, |r| r.max_h),
    };
    let player = div().debug_selector(|| "preview-player".into()).w_full().h(px(height)).child(native);
    if kind != MediaKind::Audio {
        return (player.into_any_element(), height);
    }
    let (art, art_h) = cover_art(cover, room, scale, cx);
    (v_flex().gap(px(MEDIA_GAP)).child(art).child(player).into_any_element(), art_h + MEDIA_GAP + height)
}

/// A song's cover at its fitted size, centered, or a muted music icon; and its height.
fn cover_art(cover: Option<Arc<RenderImage>>, room: Option<ImageRoom>, scale: f32, cx: &mut Context<Workspace>) -> (AnyElement, f32) {
    let row = h_flex().justify_center();
    match cover {
        Some(image) => {
            let room = room.map_or(ImageRoom { width: 0., max_h: 0. }, ImageRoom::cover_room);
            let drawn = room.fit(image.size(0), scale);
            let art = img(image).debug_selector(|| "preview-cover".into()).w(drawn.width).h(drawn.height);
            (row.child(art).into_any_element(), drawn.height.to_f64() as f32)
        }
        None => {
            let note = icon("music").size(px(64.)).text_color(palette(cx).muted);
            let art = row.debug_selector(|| "preview-cover-placeholder".into()).items_center().h(px(COVER_PLACEHOLDER_H)).child(note);
            (art.into_any_element(), COVER_PLACEHOLDER_H)
        }
    }
}

/// Frame only: pins the selection as the reference, or unpins it (TH-20).
fn pin_button(w: &Workspace, has_selection: bool, cx: &mut Context<Workspace>) -> Option<impl IntoElement> {
    if w.mode != Mode::Frame {
        return None;
    }
    let pinned = w.pin.is_some();
    let (ico, label, tip) =
        if pinned { ("pin-off", "Unpin", "Remove the reference") } else { ("pin", "Pin reference", "Pin the selection as the reference") };
    let button = Button::new("preview-pin")
        .ghost()
        .small()
        .icon(icon(ico))
        .label(label)
        .tooltip(tip)
        .disabled(!pinned && !has_selection)
        .on_click(cx.listener(|w, _, _, cx| w.toggle_pin(cx)));
    Some(button)
}

fn mode_button(in_window: bool, cx: &mut Context<Workspace>) -> impl IntoElement {
    let (ico, label) = if in_window { ("panel-right", "Show preview in side pane") } else { ("app-window", "Show preview in a window") };
    Button::new("preview-mode")
        .ghost()
        .icon(icon(ico))
        .accessibility_label(label)
        .tooltip(label)
        .on_click(cx.listener(|w, _, window, cx| w.toggle_preview_mode(window, cx)))
}

/// Side pane only: the panel reads a PDF with PDFKit, the side pane shows its thumbnail.
fn read_in_panel_button(cx: &mut Context<Workspace>) -> impl IntoElement {
    let label = "Read this PDF in the preview panel";
    Button::new("preview-read-pdf")
        .small()
        .icon(icon("app-window"))
        .label("Read in panel")
        .accessibility_label(label)
        .tooltip(label)
        .on_click(cx.listener(|w, _, window, cx| w.toggle_preview_mode(window, cx)))
}

fn checksum_button(cx: &mut Context<Workspace>) -> impl IntoElement {
    Button::new("preview-checksum")
        .small()
        .icon(icon("hash"))
        .label("Checksum…")
        .on_click(cx.listener(|w, _, window, cx| w.checksum_dialog(window, cx)))
}

fn permissions_button(cx: &mut Context<Workspace>) -> impl IntoElement {
    Button::new("preview-permissions")
        .small()
        .icon(icon("lock"))
        .label("Permissions…")
        .on_click(cx.listener(|w, _, window, cx| w.permissions_dialog(window, cx)))
}

fn quick_look_button(id: ElementId, path: &std::path::Path) -> impl IntoElement {
    let path = path.to_path_buf();
    Button::new(id).small().label("Open in Quick Look").on_click(move |_, _, _| {
        let _ = platform::quick_look(&path);
    })
}

/// A folder's size with Recalculate; the reference's copy takes another button id.
fn folder_body(w: &Workspace, e: &Entry, reference: bool, cx: &mut Context<Workspace>) -> AnyElement {
    let p = palette(cx);
    let state = w.folder_sizes.get(&e.path).cloned();
    let path = e.path.clone();
    let text = match &state {
        None => "Size not calculated".to_string(),
        Some(crate::ui::fileops::SizeState::Calculating(t)) => format!("Calculating… {} items · {}", t.items, format_size(t.bytes)),
        Some(crate::ui::fileops::SizeState::Done(t)) => {
            let mut s = format!("{} items · {} ({} bytes, logical)", t.items, format_size(t.bytes), t.bytes);
            if t.errors > 0 {
                s.push_str(&format!("\nPartial: {} unreadable folder(s) or item(s)", t.errors));
            }
            s
        }
    };
    v_flex()
        .gap_2()
        .child(div().text_sm().child(SharedString::from(text)))
        .child(
            Button::new(if reference { ElementId::from(("recalc", 1usize)) } else { "recalc".into() })
                .small()
                .label("Recalculate")
                .on_click(cx.listener(move |w, _, _, cx| {
                    w.folder_sizes.remove(&path);
                    w.compute_size(path.clone(), cx);
                })),
        )
        .child(div().text_xs().text_color(p.muted).child("Symlinks are not followed; hard links count per entry."))
        .into_any_element()
}

fn csv_table(id: ElementId, rows: &[Vec<String>], truncated: bool, cx: &mut Context<Workspace>) -> AnyElement {
    let p = palette(cx);
    v_flex()
        .id(id)
        .overflow_x_scroll()
        .children(rows.iter().take(200).enumerate().map(|(i, r)| {
            h_flex()
                .when(i == 0, |d| d.bg(p.canvas).font_weight(FontWeight::SEMIBOLD))
                .border_b_1()
                .border_color(p.line.opacity(0.5))
                .children(
                    r.iter()
                        .map(|c| div().w(px(110.)).flex_none().px_1().py_0p5().text_xs().truncate().child(SharedString::from(c.clone()))),
                )
        }))
        .when(truncated || rows.len() > 200, |d| {
            d.child(div().text_xs().text_color(p.warning).child(format!("Showing first {} rows", rows.len().min(200))))
        })
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::frame_fill;
    use crate::app::settings_model::{Accent, Theme};
    use crate::ui::shell::theme::Palette;

    #[test]
    fn th17_an_inspector_over_the_list_is_opaque_and_the_side_pane_stays_glass() {
        for theme in Theme::ALL {
            let p = Palette::new(theme, Accent::ThemeDefault, false);
            assert_eq!(frame_fill(&p, false, true).a, 1., "{theme:?}: overlay");
            assert!(frame_fill(&p, false, false).a < 1., "{theme:?}: side pane");
        }
    }
}
