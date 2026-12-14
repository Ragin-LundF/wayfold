//! Video and music in the preview (T-249): AVKit's own player, embedded as a GPUI `NativeView`, in
//! the side pane and in the panel. One player per preview: it is made for the file under the cursor
//! and released as soon as that file, the preview's window or its mode changes. Nothing plays until
//! the user presses Play. Files open on the file's pool, never on the UI thread.
//!
//! Music (T-253) shows its cover above a short control strip: the art embedded in the file, else a
//! cover image next to it, else a music icon. The cover decodes on the same pool job as the open, at
//! the size of the preview's image room, and goes with the player.
//!
//! 3D models (T-252) use the same slot: SceneKit's view instead of the player, rotated, zoomed and
//! panned by the user.

use crate::ui::preview::PreviewKey;
use crate::ui::preview::pdf_reader::{ReaderState, ReaderStep};
use crate::ui::shell::theme::palette;
use crate::ui::shell::workspace::{CancelGuard, Workspace};
use gpui_kit::*;
use image::{Frame, RgbaImage};
use std::ffi::c_void;
use std::ptr::NonNull;
use std::sync::Arc;
use wayfold_core::fs::Entry;
use wayfold_core::platform::{MediaAsset, MediaPlayerView, ModelScene, ModelView};
use wayfold_core::pool::CancelToken;
use wayfold_core::preview::{MediaKind, audio_cover, media_kind};

/// The key and kind of `e` when the preview plays it.
pub(crate) fn media_key(e: &Entry) -> Option<(PreviewKey, MediaKind)> {
    let kind = media_kind(&e.path).filter(|_| !e.is_dir())?;
    Some(((e.path.clone(), e.modified), kind))
}

/// What the preview shows for a media file instead of its normal content.
pub(crate) enum MediaBody {
    Opening,
    /// `cover` only for music, `None` when it has none.
    Player {
        native: NativeView,
        kind: MediaKind,
        cover: Option<Arc<RenderImage>>,
    },
}

/// The preview's player: which file it plays, opens or could not open, the running open, an opened
/// file waiting for a frame to be shown in, and the view.
///
/// The view is made while the preview renders, not when the open finishes: only then is the window
/// known that draws the preview (side pane or panel), and a `NativeView` stays in the window it was
/// made in.
#[derive(Default)]
pub(crate) struct MediaPlayer {
    pub(crate) state: ReaderState,
    opening: Option<Task<()>>,
    opened: Option<(PreviewKey, Result<Opened, String>)>,
    view: Option<Player>,
}

/// An opened file, waiting for its view.
enum Opened {
    /// With the cover of a song, if it has one.
    Media(MediaAsset, Option<RgbaImage>),
    Model(ModelScene),
}

/// The shown player. Dropped together, on the main thread: playback stops and the view detaches.
struct Player {
    /// The `MediaPlayerView` or `ModelView` behind `native`, kept until both are dropped.
    inner: Box<dyn std::any::Any>,
    native: NativeView,
    window: AnyWindowHandle,
    /// A song's cover; its GPU texture is freed when the player goes.
    cover: Option<Arc<RenderImage>>,
}

#[cfg(test)]
thread_local! {
    /// Headless tests have no AVKit: when set, an opened media file gets a stand-in view of the test
    /// platform, so the rest of the real path (open, cover, drawing) runs.
    pub(crate) static STAND_IN_PLAYERS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

impl Workspace {
    /// Follows the file under the cursor in the preview drawn in `window`; returns what to show
    /// instead of the normal preview, if anything. A song's cover is fitted into `cover_box` (pixels).
    pub(crate) fn sync_media(
        &mut self,
        entry: Option<&Entry>,
        cover_box: (u32, u32),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<MediaBody> {
        let here = window.window_handle().window_id();
        if self.preview.media.view.as_ref().is_some_and(|p| p.window.window_id() != here) {
            // The preview moved between side pane and panel: this player stops.
            self.reset_media(cx);
        }
        let wanted = entry.and_then(media_key);
        match self.preview.media.state.step(wanted.as_ref().map(|(key, _)| key)) {
            ReaderStep::Keep => {}
            ReaderStep::Clear => self.release_media(cx),
            ReaderStep::Load(key) => {
                self.release_media(cx);
                if let Some((_, kind)) = &wanted {
                    self.open_media(key, *kind, cover_box, cx);
                }
            }
        }
        let (key, kind) = wanted?;
        self.show_opened_media(&key, kind, window, cx);
        let media = &self.preview.media;
        if media.state.is_loading(&key) {
            return Some(MediaBody::Opening);
        }
        let player = media.view.as_ref().filter(|_| media.state.shows(Some(&key)))?;
        Some(MediaBody::Player { native: player.native.clone(), kind, cover: player.cover.clone() })
    }

    /// Empties the player slot: `release_media` and forgets which file it showed or opened.
    pub(crate) fn reset_media(&mut self, cx: &mut Context<Self>) {
        self.release_media(cx);
        self.preview.media.state = ReaderState::default();
    }

    /// Drops the player, its running open and its opened file; keeps the state. A player clicked in
    /// the side pane holds the main window's focus: with no focused element GPUI dispatches keys to
    /// the root only, so the browser takes the focus back. Deferred, as the main window may be the
    /// one being updated; the clone of the player's focus handle keeps it comparable until then.
    /// The cover's texture is freed then too: inside a window's update `drop_image` misses it.
    pub(crate) fn release_media(&mut self, cx: &mut Context<Self>) {
        let state = std::mem::take(&mut self.preview.media.state);
        let old = std::mem::replace(&mut self.preview.media, MediaPlayer { state, ..MediaPlayer::default() });
        let Some((player_focus, cover)) = old.view.map(|player| (player.native.focus_handle(cx), player.cover)) else { return };
        let (main, ws) = (self.main_window, cx.entity().downgrade());
        cx.defer(move |cx| {
            if let Some(cover) = cover {
                cx.drop_image(cover, None);
            }
            main.update(cx, |_, window, cx| {
                if player_focus.is_focused(window) {
                    ws.update(cx, |w, cx| w.focus_browser(window, cx)).ok();
                }
            })
            .ok();
        });
    }

    fn open_media(&mut self, key: PreviewKey, kind: MediaKind, cover_box: (u32, u32), cx: &mut Context<Self>) {
        let path = key.0.clone();
        // Dropping the task (another file, the preview closed) skips an open that has not started yet.
        let guard = CancelGuard(CancelToken::new());
        let cancel = guard.0.clone();
        // Opening reads the file's header and tracks, which blocks on a slow network share.
        let opened = self.preview_pool_for(&path).run(move || match kind {
            _ if cancel.is_cancelled() => Err("Not wanted any more".into()),
            MediaKind::Model => ModelScene::open(&path, &cancel).map(Opened::Model),
            MediaKind::Video => MediaAsset::open(&path).map(|asset| Opened::Media(asset, None)),
            MediaKind::Audio => MediaAsset::open(&path).map(|asset| {
                let cover = audio_cover(&asset, &path, cover_box);
                Opened::Media(asset, cover)
            }),
        });
        self.preview.media.opening = Some(cx.spawn(async move |ws, cx| {
            let _guard = guard;
            let Some(opened) = opened.await else { return };
            ws.update(cx, |w, cx| {
                if w.preview.media.state.is_loading(&key) {
                    w.preview.media.opened = Some((key, opened));
                    cx.notify();
                }
            })
            .ok();
        }));
    }

    /// Makes the player for an opened file in `window`, which needs a frame being drawn.
    fn show_opened_media(&mut self, key: &PreviewKey, kind: MediaKind, window: &mut Window, cx: &mut Context<Self>) {
        let media = &mut self.preview.media;
        let Some((opened_key, opened)) = media.opened.take_if(|(k, _)| k == key) else { return };
        let background = Rgba::from(palette(cx).panel);
        let shown = opened.and_then(|opened| {
            let no_view = "No player view in this window";
            let rgb = [background.r, background.g, background.b].map(f64::from);
            let (view, ns_view, cover): (Box<dyn std::any::Any>, _, _) = match opened {
                Opened::Media(asset, cover) => {
                    let (view, ns_view) = media_view(asset, kind, rgb).ok_or(no_view)?;
                    (view, ns_view, cover.map(|pixels| Arc::new(RenderImage::new(vec![Frame::new(pixels)]))))
                }
                Opened::Model(model) => {
                    let view = ModelView::new(model, rgb).ok_or(no_view)?;
                    let ns_view = view.as_ns_view();
                    (Box::new(view), ns_view, None)
                }
            };
            // SAFETY: `ns_view` is a live NSView in no view hierarchy (just made; a stand-in in tests). GPUI retains it and
            // decides its frame, visibility and order until the `NativeView` is dropped. Both live in
            // `Player` and are dropped together, on the main thread (neither is Send).
            let native = unsafe { NativeView::new(ns_view, window, cx) }.map_err(|e| e.to_string())?;
            Ok(Player { inner: view, native, window: window.window_handle(), cover })
        });
        match shown {
            Ok(player) => media.view = Some(player),
            Err(why) => tracing::info!("media shown as a normal preview instead: {why}"),
        }
        media.state.finish(&opened_key, media.view.is_some());
    }
}

/// AVKit's player for `asset` and its `NSView`; `None` off the main thread.
fn media_view(asset: MediaAsset, kind: MediaKind, rgb: [f64; 3]) -> Option<(Box<dyn std::any::Any>, NonNull<c_void>)> {
    #[cfg(test)]
    if STAND_IN_PLAYERS.get() {
        // The test platform never reads the view it is given.
        return Some((Box::new(()), NonNull::dangling()));
    }
    let view = MediaPlayerView::new(asset, kind, rgb)?;
    let ns_view = view.as_ns_view();
    Some((Box::new(view), ns_view))
}

impl MediaPlayer {
    /// Fits a shown model to its slot of `width` × `height` points; does nothing for other media.
    pub(crate) fn fit_model(&self, width: f32, height: f32) {
        if let Some(model) = self.view.as_ref().and_then(|player| player.inner.downcast_ref::<ModelView>()) {
            model.fit(f64::from(width), f64::from(height));
        }
    }
}

#[cfg(test)]
impl MediaPlayer {
    /// Stands in for a shown player in headless tests, which have no AVKit: `native` is a view of the
    /// test platform, made in `window`.
    pub(crate) fn show_stand_in(&mut self, native: NativeView, window: AnyWindowHandle) {
        self.view = Some(Player { inner: Box::new(()), native, window, cover: None });
    }

    pub(crate) fn shown_cover(&self) -> Option<Arc<RenderImage>> {
        self.view.as_ref()?.cover.clone()
    }
}
