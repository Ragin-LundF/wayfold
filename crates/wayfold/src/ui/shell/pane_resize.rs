//! Resizable panes (T-248): drag handles for the sidebar, the split between browser panes, the side
//! preview and the bottom panes (terminal, transfer queue). Sizes live in `Prefs`; every getter
//! clamps to the current window, so a smaller window or a bad saved value never hides the browser.
//! Handles are mouse-only (no keyboard resizing); a double-click resets the default size.

use crate::ui::shell::theme::{MIN_LIST_W, NARROW_W, PREVIEW_W, QUEUE_H, STRIP_W, TERMINAL_H, default_sidebar_w, footer_h, title_bar_h};
use crate::ui::shell::workspace::{Prefs, Workspace};
use gpui_kit::*;

pub const SIDEBAR_MIN_W: f32 = 140.;
/// The sidebar of a narrow window: room for favourites' names before they are cut (TH-17 M5).
pub const NARROW_SIDEBAR_W: f32 = 168.;
pub const SIDEBAR_MAX_W: f32 = 360.;
/// A bottom pane keeps its header and a few rows.
pub const BOTTOM_PANE_MIN_H: f32 = 120.;
/// The browser keeps at least this height above the bottom panes.
pub const MIN_BROWSER_H: f32 = 200.;
pub const DEFAULT_SPLIT_RATIO: f32 = 0.5;
const HANDLE_THICKNESS: f32 = 5.;
/// The user grabs a handle at its centre: drag math treats that point as the pane edge, so a drag starts without a jump.
pub const HANDLE_HALF: f32 = HANDLE_THICKNESS / 2.;

/// Which pane a resize handle changes; also the drag payload.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum PaneDrag {
    Preview,
    Sidebar,
    Split,
    Terminal,
    Queue,
}

impl PaneDrag {
    fn id(self) -> &'static str {
        match self {
            PaneDrag::Preview => "preview-resize",
            PaneDrag::Sidebar => "sidebar-resize",
            PaneDrag::Split => "split-resize",
            PaneDrag::Terminal => "terminal-resize",
            PaneDrag::Queue => "queue-resize",
        }
    }

    fn label(self) -> &'static str {
        match self {
            PaneDrag::Preview => "Resize preview",
            PaneDrag::Sidebar => "Resize sidebar",
            PaneDrag::Split => "Resize split panes",
            PaneDrag::Terminal => "Resize terminal",
            PaneDrag::Queue => "Resize transfer queue",
        }
    }

    fn is_vertical(self) -> bool {
        matches!(self, PaneDrag::Preview | PaneDrag::Sidebar | PaneDrag::Split)
    }
}

/// An absolutely placed handle along a whole edge; the caller sets its offset (left or top).
pub fn resize_handle(kind: PaneDrag, cx: &mut Context<Workspace>) -> Stateful<Div> {
    let id = kind.id();
    let handle = div()
        .id(id)
        .debug_selector(move || id.into())
        .role(Role::Splitter)
        .aria_label(kind.label())
        .absolute()
        // Clicks on the strip must not also reach the rows or scroll bar under it; scrolling still does.
        .block_mouse_except_scroll()
        .on_drag(kind, |_, _, _, cx| cx.new(|_| EmptyView))
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |w, ev: &MouseDownEvent, _, cx| {
                if ev.click_count == 2 {
                    w.reset_pane_size(kind, cx);
                }
            }),
        );
    if kind.is_vertical() {
        handle.top_0().bottom_0().w(px(HANDLE_THICKNESS)).cursor_col_resize()
    } else {
        handle.left_0().right_0().h(px(HANDLE_THICKNESS)).cursor_row_resize()
    }
}

/// Clamps to `[min, max]`, but `max` wins when the window is too small for both: the pane then
/// shrinks under its minimum instead of pushing the layout out of the window.
fn clamp_soft(value: f32, min: f32, max: f32) -> f32 {
    value.max(min).min(max).max(0.)
}

/// Height between title bar and footer: browser plus bottom panes.
fn main_height(viewport_h: f32) -> f32 {
    viewport_h - title_bar_h(viewport_h) - footer_h(viewport_h)
}

/// Each browser pane keeps `MIN_LIST_W`; an area too small for that splits evenly.
fn clamp_split_ratio(ratio: f32, area_w: f32) -> f32 {
    let min = MIN_LIST_W / area_w;
    if !(0. ..DEFAULT_SPLIT_RATIO).contains(&min) {
        return DEFAULT_SPLIT_RATIO;
    }
    ratio.clamp(min, 1. - min)
}

impl Workspace {
    /// Narrow windows keep the slim sidebar; it is not resizable there. A hidden sidebar takes no room. Until the
    /// user drags a width, the sidebar follows the window (TH-C1).
    pub fn sidebar_width(&self, viewport_w: f32) -> f32 {
        if self.prefs.sidebar_hidden {
            return 0.;
        }
        if viewport_w <= NARROW_W {
            return NARROW_SIDEBAR_W;
        }
        self.prefs.sidebar_width.map_or_else(|| default_sidebar_w(viewport_w), |w| w.clamp(SIDEBAR_MIN_W, SIDEBAR_MAX_W))
    }

    /// Width of all browser panes together (narrow windows overlay the preview).
    pub fn browser_area_width(&self, viewport_w: f32) -> f32 {
        let preview = if viewport_w > NARROW_W { self.side_preview_width(viewport_w) } else { 0. };
        viewport_w - self.sidebar_width(viewport_w) - preview
    }

    /// Width the two split panes share: the browser area less the action strip between them (RD-16).
    fn split_area_width(&self, viewport_w: f32) -> f32 {
        self.browser_area_width(viewport_w) - STRIP_W
    }

    /// Share of the split area the first pane takes in Split view.
    pub fn split_ratio(&self, viewport_w: f32) -> f32 {
        clamp_split_ratio(self.prefs.split_ratio, self.split_area_width(viewport_w))
    }

    /// Width of browser pane `ix`, from the window layout.
    pub fn pane_width(&self, ix: usize, viewport_w: f32) -> f32 {
        if self.panes.len() < 2 {
            return self.browser_area_width(viewport_w);
        }
        let area = self.split_area_width(viewport_w);
        let ratio = self.split_ratio(viewport_w);
        area * if ix == 0 { ratio } else { 1. - ratio }
    }

    pub fn terminal_shown(&self) -> bool {
        self.terminal_open && self.terminal.is_some()
    }

    /// Height of the transfer queue (0 when closed); leaves room for the browser and a shown terminal.
    pub fn queue_height(&self, viewport_h: f32) -> f32 {
        if !self.queue_open {
            return 0.;
        }
        let terminal = if self.terminal_shown() { BOTTOM_PANE_MIN_H } else { 0. };
        clamp_soft(self.prefs.queue_height, BOTTOM_PANE_MIN_H, main_height(viewport_h) - MIN_BROWSER_H - terminal)
    }

    pub fn terminal_height(&self, viewport_h: f32) -> f32 {
        let room = main_height(viewport_h) - MIN_BROWSER_H - self.queue_height(viewport_h);
        clamp_soft(self.prefs.terminal_height, BOTTOM_PANE_MIN_H, room)
    }

    /// Applies a dragged size: a width for the sidebar and preview, a height for bottom panes.
    /// Saved debounced. The split has its own `resize_split`.
    pub fn resize_pane(&mut self, kind: PaneDrag, size: f32, viewport: Size<Pixels>, cx: &mut Context<Self>) {
        let (vw, vh) = (viewport.width.to_f64() as f32, viewport.height.to_f64() as f32);
        match kind {
            PaneDrag::Preview => return self.resize_side_preview(size, vw, cx),
            PaneDrag::Sidebar => self.update_prefs_soon(cx, |p| p.sidebar_width = Some(size.clamp(SIDEBAR_MIN_W, SIDEBAR_MAX_W))),
            PaneDrag::Split => return self.resize_split(size, self.split_area_width(vw), cx),
            PaneDrag::Terminal => {
                self.prefs.terminal_height = size;
                let height = self.terminal_height(vh);
                self.update_prefs_soon(cx, |p| p.terminal_height = height);
            }
            PaneDrag::Queue => {
                self.prefs.queue_height = size;
                let height = self.queue_height(vh);
                self.update_prefs_soon(cx, |p| p.queue_height = height);
            }
        }
        cx.notify();
    }

    /// Applies a dragged split ratio, clamped against `area_w`, the measured area both panes share.
    pub fn resize_split(&mut self, ratio: f32, area_w: f32, cx: &mut Context<Self>) {
        self.update_prefs_soon(cx, |p| p.split_ratio = clamp_split_ratio(ratio, area_w));
        cx.notify();
    }

    pub fn reset_pane_size(&mut self, kind: PaneDrag, cx: &mut Context<Self>) {
        let reset: fn(&mut Prefs) = match kind {
            PaneDrag::Preview if self.mode == crate::app::settings_model::Mode::Frame => |p| p.frame_width = None,
            PaneDrag::Preview => |p| p.preview_width = PREVIEW_W,
            PaneDrag::Sidebar => |p| p.sidebar_width = None,
            PaneDrag::Split => |p| p.split_ratio = DEFAULT_SPLIT_RATIO,
            PaneDrag::Terminal => |p| p.terminal_height = TERMINAL_H,
            PaneDrag::Queue => |p| p.queue_height = QUEUE_H,
        };
        self.update_prefs_soon(cx, reset);
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::{DEFAULT_SPLIT_RATIO, clamp_soft, clamp_split_ratio};

    #[test]
    fn split_ratio_keeps_each_pane_usable_and_splits_evenly_when_too_small() {
        assert!((clamp_split_ratio(0.1, 1000.) - 0.24).abs() < 1e-6);
        assert!((clamp_split_ratio(0.9, 1000.) - 0.76).abs() < 1e-6);
        assert_eq!(clamp_split_ratio(0.6, 1000.), 0.6);
        assert_eq!(clamp_split_ratio(0.9, 400.), DEFAULT_SPLIT_RATIO);
        assert_eq!(clamp_split_ratio(0.9, 0.), DEFAULT_SPLIT_RATIO);
    }

    #[test]
    fn soft_clamp_lets_the_maximum_win_in_a_tiny_window() {
        assert_eq!(clamp_soft(50., 120., 400.), 120.);
        assert_eq!(clamp_soft(500., 120., 400.), 400.);
        assert_eq!(clamp_soft(500., 120., 90.), 90.);
        assert_eq!(clamp_soft(500., 120., -10.), 0.);
    }
}
