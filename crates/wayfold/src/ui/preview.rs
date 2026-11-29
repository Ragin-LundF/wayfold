//! Modeless preview panel (P01–P03). Name, kind, size, modified and path are always shown;
//! content decodes on a worker with generation-based cancellation.

use crate::ui::browser::{format_time, icon, size_text, tag_dots};
use crate::ui::pdf_reader::pdf_key;
use crate::ui::theme::palette;
use crate::ui::workspace::{CancelGuard, Workspace};
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::text::TextView;
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use image::Frame;
use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::SystemTime;
use wayfold_core::fs::{Entry, format_size};
use wayfold_core::platform;
use wayfold_core::pool::{self, CancelToken, Pool};
use wayfold_core::preview::{self, Preview};

/// Decoded images kept for going back, newest last: at most this many, and over the byte budget
/// only the newest stays (T-241).
pub(crate) const RECENT_IMAGES: usize = 6;
pub(crate) const RECENT_IMAGE_BYTES: usize = 64 << 20;
/// Height the image box is drawn at most (points).
const IMAGE_MAX_H: f32 = 480.;

pub(crate) type PreviewKey = (PathBuf, Option<SystemTime>);

/// A decoded image among the recent ones.
struct RecentImage {
    key: PreviewKey,
    /// The size it was decoded for; a pane that needs clearly more decodes it again.
    decoded_px: u32,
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
    /// Largest decode size requested for the current file.
    requested_px: u32,
    recent: VecDeque<RecentImage>,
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

    #[cfg(test)]
    pub(crate) fn shown_image(&self) -> Option<Arc<RenderImage>> {
        self.shown().map(|r| r.image.clone())
    }

    /// Shows a recently decoded image again (moved to newest); false when it is not kept.
    fn recall(&mut self, key: &PreviewKey) -> bool {
        let Some(at) = self.recent.iter().position(|r| r.key == *key) else { return false };
        let entry = self.recent.remove(at).expect("position is in range");
        self.requested_px = entry.decoded_px;
        self.recent.push_back(entry);
        true
    }

    /// True when the shown image was cut down to its decode size and `max_px` is clearly larger
    /// than what was asked for, e.g. after widening the pane or moving to the panel.
    fn wants_sharper(&self, max_px: u32) -> bool {
        let Some(shown) = self.shown() else { return false };
        let size = shown.image.size(0);
        let longest = u32::try_from(size.width.0.max(size.height.0)).unwrap_or(0);
        // ImageIO rounds the scaled side; an image smaller than its decode size is complete.
        let cut_down = longest + 2 >= shown.decoded_px;
        cut_down && u64::from(max_px) * 4 > u64::from(self.requested_px) * 5
    }

    /// Makes `content`, decoded for `decoded_px`, the current preview. An image's pixels become a
    /// GPUI image among the recent ones, replacing an older decode of the same file; returns the
    /// images that fell out, whose GPU textures the caller frees.
    fn show(&mut self, key: PreviewKey, decoded_px: u32, content: Preview) -> Vec<Arc<RenderImage>> {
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
        self.recent.push_back(RecentImage { key, decoded_px, file_size, image });
        while self.recent.len() > RECENT_IMAGES || (self.recent.len() > 1 && self.recent_bytes() > RECENT_IMAGE_BYTES) {
            evicted.extend(self.recent.pop_front().map(|r| r.image));
        }
        evicted
    }

    pub(crate) fn recent_bytes(&self) -> usize {
        self.recent.iter().map(|r| r.image.as_bytes(0).map_or(0, <[u8]>::len)).sum()
    }

    /// Decode size of the latest request: set when a decode starts, before its result arrives.
    #[cfg(test)]
    pub(crate) fn requested_px(&self) -> u32 {
        self.requested_px
    }

    #[cfg(test)]
    pub(crate) fn recent_len(&self) -> usize {
        self.recent.len()
    }
}

fn thumb_dir() -> PathBuf {
    std::env::temp_dir().join("wayfold-quicklook")
}

impl Workspace {
    /// Start decoding when the focused file changed, or when its image needs a clearly larger
    /// decode; images are fitted into `max_px` × `max_px`. Dropping the old task discards its
    /// result, skips its job if it has not started, and stops its Quick Look thumbnail.
    fn request_preview(&mut self, e: &Entry, max_px: u32, cx: &mut Context<Self>) {
        let max_px = max_px.min(preview::MAX_PREVIEW_PX);
        let key = (e.path.clone(), e.modified);
        if self.preview.key().as_ref() == Some(&key) {
            if !self.preview.wants_sharper(max_px) {
                return;
            }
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
        }
        self.preview.requested_px = max_px;
        let path = e.path.clone();
        // Dropping the task (the next preview) cancels a running Quick Look thumbnail.
        let guard = CancelGuard(CancelToken::new());
        let cancel = guard.0.clone();
        let fut = self.preview_pool_for(&path).run(move || preview::load(&path, &thumb_dir(), max_px, &cancel));
        self.preview.task = Some(cx.spawn(async move |this, cx| {
            let _guard = guard;
            let Some(content) = fut.await else { return };
            this.update(cx, |w, cx| {
                if w.preview.key().as_ref() == Some(&key) {
                    for image in w.preview.show(key, max_px, content) {
                        cx.drop_image(image, None);
                    }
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
        e.size.map(|s| format!("{} · {} bytes", format_size(s), s)).unwrap_or_else(|| "—".into()).into()
    }
}

/// Image decode size: the box the image is drawn in (pane width by `IMAGE_MAX_H` points) in device
/// pixels, so it stays sharp on Retina.
fn image_max_px(w: &Workspace, window: &Window) -> u32 {
    let viewport_w = window.viewport_size().width.to_f64() as f32;
    let pane_w = if w.is_preview_panel(window) { viewport_w } else { w.side_preview_width(viewport_w) };
    (pane_w.max(IMAGE_MAX_H) * window.scale_factor()).ceil() as u32
}

pub fn render_preview(w: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) -> impl IntoElement {
    let p = palette(cx);
    let entry = w.focused_entry();
    if let Some(e) = &entry {
        w.request_preview(e, image_max_px(w, window), cx);
    }
    let in_panel = w.is_preview_panel(window);
    let head = preview_head(w, cx);

    let body: AnyElement = match entry {
        None => {
            div().debug_selector(|| "preview-empty".into()).p_4().text_color(p.muted).child("Select a file to preview.").into_any_element()
        }
        Some(e) => {
            let size = preview_size(w, &e);
            let meta = v_flex()
                .gap_1()
                .child(
                    h_flex()
                        .gap_2()
                        .child(div().text_lg().font_weight(FontWeight::SEMIBOLD).truncate().child(e.display_name()))
                        .child(tag_dots(&e)),
                )
                .child(div().text_sm().text_color(p.muted).child(SharedString::from(format!("{} · {}", e.kind_label(), size))))
                .child(div().text_sm().text_color(p.muted).child(SharedString::from(format!("Modified {}", format_time(e.modified)))))
                .child(div().text_xs().text_color(p.muted).child(SharedString::from(crate::demo::shown_path(&e.path))))
                .when_some(e.error.clone(), |d, err| d.child(div().text_sm().text_color(p.danger).child(SharedString::from(err))))
                .when(!in_panel && pdf_key(&e).is_some(), |d| d.child(h_flex().child(read_in_panel_button(cx))));
            let content: AnyElement = if e.is_dir() {
                folder_body(w, &e, cx)
            } else if let Some(shown) = w.preview.shown() {
                image_body(shown, &e.path, cx)
            } else {
                match &w.preview.content {
                    // Images arrive in `recent`, never in `content`.
                    None | Some(Preview::Image { .. } | Preview::Thumbnail(_)) => {
                        div().text_color(p.muted).child("Loading preview…").into_any_element()
                    }
                    Some(Preview::Text { text, truncated }) => v_flex()
                        .gap_1()
                        .child(div().font_family("Menlo").text_xs().whitespace_normal().child(SharedString::from(text.clone())))
                        .when(*truncated, |d| d.child(div().text_xs().text_color(p.warning).child("Preview truncated")))
                        .into_any_element(),
                    Some(Preview::Markdown(md)) => TextView::markdown("md-preview", md.clone()).selectable(true).into_any_element(),
                    Some(Preview::Html(html)) => v_flex()
                        .gap_2()
                        .child(div().text_xs().text_color(p.muted).child("Static HTML preview (scripts and remote content disabled)"))
                        .child(TextView::html("html-preview", html.clone()).selectable(true))
                        .into_any_element(),
                    Some(Preview::Csv { rows, truncated }) => csv_table(rows, *truncated, cx),
                    Some(Preview::Unsupported(why)) => v_flex()
                        .gap_2()
                        .child(div().text_color(p.muted).child(SharedString::from(format!("No preview: {why}"))))
                        .child(quick_look_button(&e.path))
                        .into_any_element(),
                }
            };
            v_flex().p_4().gap_3().child(meta).child(div().h(px(1.)).bg(p.line)).child(content).into_any_element()
        }
    };
    preview_frame(cx).child(head).child(div().id("preview-scroll").flex_1().overflow_y_scroll().child(body))
}

/// The panel's preview while it opens or shows a PDF (T-244): `body` (PDFKit's view, or a note
/// while the document opens) fills the room below the header.
pub fn render_pdf_reader(w: &mut Workspace, body: impl IntoElement, cx: &mut Context<Workspace>) -> impl IntoElement {
    preview_frame(cx).child(preview_head(w, cx)).child(div().flex_1().min_h_0().child(body))
}

fn preview_frame(cx: &mut Context<Workspace>) -> Stateful<Div> {
    let p = palette(cx);
    v_flex().id("preview").size_full().bg(p.panel).border_l_1().border_color(p.line)
}

fn preview_head(w: &Workspace, cx: &mut Context<Workspace>) -> Div {
    let p = palette(cx);
    h_flex()
        .px_4()
        .py_2()
        .border_b_1()
        .border_color(p.line)
        .child(div().font_weight(FontWeight::SEMIBOLD).child("Preview"))
        .child(div().flex_1())
        .child(mode_button(w.prefs.preview_window, cx))
        .child(Button::new("preview-close").ghost().xsmall().icon(icon("x")).tooltip("Close preview (Space / Esc)").on_click(cx.listener(
            |w, _, window, cx| {
                if !w.is_preview_panel(window) {
                    w.focus_browser(window, cx);
                }
                w.set_preview_open(false, cx);
            },
        )))
}

fn image_body(shown: &RecentImage, path: &std::path::Path, cx: &mut Context<Workspace>) -> AnyElement {
    let p = palette(cx);
    v_flex()
        .gap_2()
        .child(img(shown.image.clone()).w_full().max_h(px(IMAGE_MAX_H)).object_fit(ObjectFit::Contain))
        .map(|d| match shown.file_size {
            Some((width, height)) => {
                d.child(div().text_xs().text_color(p.muted).child(SharedString::from(format!("{width} × {height} px"))))
            }
            None => d.child(quick_look_button(path)),
        })
        .into_any_element()
}

fn mode_button(in_window: bool, cx: &mut Context<Workspace>) -> impl IntoElement {
    let (ico, label) = if in_window { ("panel-right", "Show preview in side pane") } else { ("app-window", "Show preview in a window") };
    Button::new("preview-mode")
        .ghost()
        .xsmall()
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

fn quick_look_button(path: &std::path::Path) -> impl IntoElement {
    let path = path.to_path_buf();
    Button::new("ql").small().label("Open in Quick Look").on_click(move |_, _, _| {
        let _ = platform::quick_look(&path);
    })
}

fn folder_body(w: &Workspace, e: &Entry, cx: &mut Context<Workspace>) -> AnyElement {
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
        .child(Button::new("recalc").small().label("Recalculate").on_click(cx.listener(move |w, _, _, cx| {
            w.folder_sizes.remove(&path);
            w.compute_size(path.clone(), cx);
        })))
        .child(div().text_xs().text_color(p.muted).child("Symlinks are not followed; hard links count per entry."))
        .into_any_element()
}

fn csv_table(rows: &[Vec<String>], truncated: bool, cx: &mut Context<Workspace>) -> AnyElement {
    let p = palette(cx);
    v_flex()
        .id("csv")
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
