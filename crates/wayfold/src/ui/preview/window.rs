//! Preview modes (T-233): the side pane or a floating panel window, like Quick Look. The panel
//! never takes focus and renders the same preview as the side pane for the main window's cursor;
//! a PDF it shows in PDFKit's reader (T-244) and media in AVKit's player (T-249), which keep the
//! keyboard when clicked until Esc or until the file goes away.

use crate::app::settings_model::Mode;
use crate::ui::preview::pdf_reader::{PdfReader, pdf_key};
use crate::ui::preview::{inspector_title, render_pdf_reader, render_preview};
use crate::ui::shell::theme::{MIN_LIST_W, NARROW_W, palette};
use crate::ui::shell::workspace::{Prefs, Workspace};
use gpui_kit::*;
use std::time::Duration;

/// Side pane width limits while dragging its left edge.
pub const PREVIEW_MIN_W: f32 = 220.;
pub const PREVIEW_MAX_W: f32 = 900.;
/// Frame's inspector: its share of the window, and of a window comparing a pair (R16).
pub const FRAME_SHARE: f32 = 0.42;
pub const FRAME_PAIR_SHARE: f32 = 0.5;
/// Top strip of the panel that must stay on a display, so its title bar can be grabbed.
const TITLE_BAR_H: f32 = 28.;
const MIN_TITLE_BAR_VISIBLE_W: f32 = 80.;
const SAVE_DELAY: Duration = Duration::from_millis(300);

/// Widest side pane that leaves the file list usable in a window `viewport_w` wide beside a
/// `sidebar_w` sidebar. Narrow windows overlay the pane over sidebar and list instead. Frame's share of a wide window
/// may pass `PREVIEW_MAX_W` (TH-20).
pub fn max_side_preview_width(viewport_w: f32, sidebar_w: f32, frame: bool) -> f32 {
    let room = if viewport_w <= NARROW_W { viewport_w - MIN_LIST_W } else { viewport_w - sidebar_w - MIN_LIST_W };
    if frame { room.max(PREVIEW_MIN_W) } else { room.clamp(PREVIEW_MIN_W, PREVIEW_MAX_W) }
}

impl Workspace {
    /// Shows or hides the preview in the saved mode.
    pub fn set_preview_open(&mut self, open: bool, cx: &mut Context<Self>) {
        self.preview_open = open;
        if !open {
            self.forget_preview(cx);
        }
        self.sync_preview_window(cx);
        cx.notify();
    }

    /// Switches between side pane and panel window; the mode is saved until switched back.
    pub fn toggle_preview_mode(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let from_panel = self.is_preview_panel(window);
        // Playback stops when the preview moves (Q-164).
        self.reset_media(cx);
        self.update_prefs(cx, |p| p.preview_window = !p.preview_window);
        self.sync_preview_window(cx);
        if !from_panel {
            // The side pane's mode button may have had focus; arrows must keep moving the cursor.
            self.focus_browser(window, cx);
        }
        cx.notify();
    }

    pub fn is_preview_panel(&self, window: &Window) -> bool {
        self.preview_window == Some(window.window_handle())
    }

    /// Width the side pane takes in a main window `viewport_w` wide (0 when the preview is hidden
    /// or in a panel). Clamped here too, so a smaller window or a bad prefs value never hides the list.
    /// Frame has its own width: a share of the window, wider for a pair, until the user drags it (TH-20).
    pub fn side_preview_width(&self, viewport_w: f32) -> f32 {
        if !self.preview_open || self.prefs.preview_window {
            return 0.;
        }
        let wanted = if self.mode == Mode::Frame {
            let share = if self.pin.is_some() { FRAME_PAIR_SHARE } else { FRAME_SHARE };
            self.prefs.frame_width.unwrap_or(viewport_w * share)
        } else {
            self.prefs.preview_width
        };
        wanted.clamp(PREVIEW_MIN_W, max_side_preview_width(viewport_w, self.sidebar_width(viewport_w), self.mode == Mode::Frame))
    }

    pub fn resize_side_preview(&mut self, width: f32, viewport_w: f32, cx: &mut Context<Self>) {
        let width =
            width.clamp(PREVIEW_MIN_W, max_side_preview_width(viewport_w, self.sidebar_width(viewport_w), self.mode == Mode::Frame));
        if self.mode == Mode::Frame {
            self.update_prefs_soon(cx, |p| p.frame_width = Some(width));
        } else {
            self.update_prefs_soon(cx, |p| p.preview_width = width);
        }
        cx.notify();
    }

    /// `update_prefs` for bursts of changes (drag moves, panel moves): shared at once, saved once
    /// the burst has paused; a newer call replaces the pending save. Survives the mouse being
    /// released outside the window; closing the window or quitting saves at once.
    pub fn update_prefs_soon(&mut self, cx: &mut Context<Self>, change: impl FnOnce(&mut Prefs)) {
        change(&mut self.prefs);
        // Shared at once, so another window's save in the meantime cannot drop this change.
        cx.set_global(self.prefs.clone());
        self.pending_save = Some(cx.spawn(async move |ws, cx| {
            cx.background_executor().timer(SAVE_DELAY).await;
            ws.update(cx, |w, cx| w.save_session(cx)).ok();
        }));
    }

    /// Opens or closes the panel window to match `preview_open` and the saved mode. The window opens
    /// later, so what is wanted is checked again once it is there.
    pub(crate) fn sync_preview_window(&mut self, cx: &mut Context<Self>) {
        let wanted = self.preview_open && self.prefs.preview_window;
        if !wanted && let Some(panel) = self.preview_window.take() {
            cx.defer(move |cx| {
                panel.update(cx, |_, window, _| window.remove_window()).ok();
            });
        } else if wanted && self.preview_window.is_none() && !self.preview_window_opening {
            self.open_preview_window(cx);
        }
    }

    fn open_preview_window(&mut self, cx: &mut Context<Self>) {
        let (bounds, display_id) =
            saved_panel_bounds(self, cx).unwrap_or_else(|| (Bounds::centered(None, size(px(420.), px(560.)), cx), None));
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            display_id,
            window_min_size: Some(size(px(240.), px(200.))),
            titlebar: Some(TitlebarOptions { title: Some(inspector_title(self.mode).into()), ..Default::default() }),
            kind: WindowKind::Floating,
            focus: false,
            ..Default::default()
        };
        let (entity, main) = (cx.entity(), self.main_window);
        let opened = gpui_kit::open_window(options, cx, move |window, cx| cx.new(|cx| PreviewPanel::new(entity, main, window, cx)));
        self.preview_window_opening = true;
        cx.spawn(async move |ws, cx| {
            let opened = opened.await;
            ws.update(cx, |w, cx| {
                w.preview_window_opening = false;
                match opened {
                    Ok((handle, _)) => {
                        w.preview_window = Some(handle);
                        w.sync_preview_window(cx);
                    }
                    Err(e) => tracing::warn!("opening the preview window failed: {e}"),
                }
            })
            .ok();
        })
        .detach();
    }
}

/// The saved panel spot, if its display still exists and the title bar would be on it.
fn saved_panel_bounds(w: &Workspace, cx: &App) -> Option<(Bounds<Pixels>, Option<DisplayId>)> {
    let [x, y, width, height] = w.prefs.preview_window_bounds?;
    let saved_display = w.prefs.preview_window_display?;
    let display = cx.displays().into_iter().find(|d| u64::from(d.id()) == saved_display)?;
    let bounds = Bounds::new(point(px(x), px(y)), size(px(width), px(height)));
    let title_bar = Bounds::new(bounds.origin, size(bounds.size.width, px(TITLE_BAR_H)));
    let visible = display.bounds().intersect(&title_bar);
    let grabbable = visible.size.width >= px(MIN_TITLE_BAR_VISIBLE_W) && visible.size.height > px(0.);
    grabbable.then_some((bounds, Some(display.id())))
}

/// Root view of the floating panel window.
pub struct PreviewPanel {
    workspace: WeakEntity<Workspace>,
    main: AnyWindowHandle,
    pub(crate) reader: PdfReader,
    /// Focused while a PDF is read, so Esc reaches the panel even after a click on its header.
    focus: FocusHandle,
    /// The window title, which follows the mode like the header (TH-19).
    title: &'static str,
    _subscriptions: Vec<Subscription>,
}

impl PreviewPanel {
    fn new(ws: Entity<Workspace>, main: AnyWindowHandle, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let own = window.window_handle();
        let weak = ws.downgrade();
        let on_closed = weak.clone();
        let subscriptions = vec![
            cx.observe_release_in(&ws, window, |_, _, window, _| window.remove_window()),
            // Like Quick Look the panel never keeps the keyboard: a click on it makes it the key
            // window, so hand that straight back and arrows keep browsing the main window. A PDF
            // being read keeps it, for scrolling, selecting and Cmd+C, and a player for Space; Esc
            // hands it back.
            cx.observe_window_activation(window, |panel: &mut Self, window, cx| {
                if !window.is_window_active() {
                    return;
                }
                if panel.keeps_keyboard(cx) {
                    window.focus(&panel.focus, cx);
                } else {
                    panel.hand_back_keyboard(cx);
                }
            }),
            cx.observe_window_bounds(window, move |_, window, cx| {
                let b = window.bounds();
                let saved = [b.origin.x, b.origin.y, b.size.width, b.size.height].map(|v| v.to_f64() as f32);
                let display = window.display(cx).map(|d| u64::from(d.id()));
                weak.update(cx, |w, cx| {
                    w.update_prefs_soon(cx, |p| {
                        p.preview_window_bounds = Some(saved);
                        p.preview_window_display = display;
                    });
                })
                .ok();
            }),
            // Closed by the user (window close button): preview turns off, the mode stays.
            cx.on_release(move |_, cx| {
                on_closed
                    .update(cx, |w, cx| {
                        if w.preview_window == Some(own) {
                            w.preview_window = None;
                            w.preview_open = false;
                            w.forget_preview(cx);
                            w.save_session(cx);
                            cx.notify();
                        }
                    })
                    .ok();
            }),
        ];
        let title = inspector_title(ws.read(cx).mode);
        Self {
            workspace: ws.downgrade(),
            main,
            reader: PdfReader::default(),
            focus: cx.focus_handle(),
            title,
            _subscriptions: subscriptions,
        }
    }

    /// True while a PDF is read or a player is shown: a click into it keeps the keyboard here.
    fn keeps_keyboard(&self, cx: &App) -> bool {
        self.reader.state.is_reading() || self.workspace.upgrade().is_some_and(|ws| ws.read(cx).preview.media.state.is_reading())
    }

    /// Makes the main window the key window again. Deferred: also called while the panel renders.
    fn hand_back_keyboard(&self, cx: &mut App) {
        let main = self.main;
        cx.defer(move |cx| {
            main.update(cx, |_, main, _| main.activate_window()).ok();
        });
    }

    fn on_escape(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        if event.keystroke.key == "escape" {
            self.hand_back_keyboard(cx);
        }
    }
}

impl Render for PreviewPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(ws) = self.workspace.upgrade() else { return div().into_any_element() };
        let title = inspector_title(ws.read(cx).mode);
        if title != self.title {
            self.title = title;
            window.set_window_title(title);
        }
        let wanted = ws.read(cx).focused_entry().as_ref().and_then(pdf_key);
        let was_reading = self.keeps_keyboard(cx);
        self.reader.sync(wanted.as_ref(), &ws, window, cx);
        let opening = wanted.as_ref().is_some_and(|key| self.reader.state.is_loading(key));
        let reader = self.reader.shown_view(wanted.as_ref());
        ws.read(cx).drop_unwanted_thumbnails(window);
        let preview = ws.update(cx, |w, cx| match reader {
            Some(reader) => {
                w.reset_media(cx);
                render_pdf_reader(w, reader, cx).into_any_element()
            }
            // No Quick Look thumbnail while the reader opens the file; after a failed open the normal preview shows.
            None if opening => {
                w.reset_media(cx);
                let note = div().debug_selector(|| "preview-pdf-opening".into()).p_4().text_color(palette(cx).muted).child("Opening PDF…");
                render_pdf_reader(w, note, cx).into_any_element()
            }
            None => render_preview(w, window, cx).into_any_element(),
        });
        if was_reading && !self.keeps_keyboard(cx) && window.is_window_active() {
            // The PDF or player went away (deleted, changed, deselected): the keyboard must not stay on an unpainted view.
            self.hand_back_keyboard(cx);
        }
        div().size_full().track_focus(&self.focus).on_key_down(cx.listener(Self::on_escape)).child(preview).into_any_element()
    }
}
