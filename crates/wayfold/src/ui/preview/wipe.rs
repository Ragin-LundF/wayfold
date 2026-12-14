//! TH-21 (R16): Frame's wipe slider. Two images, the pinned reference and the active item, share one viewport: the
//! reference shows left of a divider, the active image right of it. The divider follows a drag, and with focus moves
//! by 5% per Left/Right; Escape returns to the pair side by side.

use crate::app::settings_model::Mode;
use crate::ui::browser::icon;
use crate::ui::preview::ImageRoom;
use crate::ui::shell::theme::palette;
use crate::ui::shell::workspace::Workspace;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{Selectable as _, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use wayfold_core::fs::Entry;

/// How far Left/Right move the divider, in percent.
const WIPE_STEP: i16 = 5;
/// The divider's grip and the strip that takes the mouse.
const KNOB: f32 = 34.;

/// The drag payload of the divider.
struct WipeDrag;

impl Workspace {
    /// True when the active item and the reference are both images, the only pair the slider compares.
    pub(crate) fn can_wipe(&self) -> bool {
        self.mode == Mode::Frame
            && self.preview_open
            && self.pin.as_ref().is_some_and(|pin| pin.found() && pin.image.is_some())
            && self.preview.shown_image().is_some()
    }

    /// True while the slider is shown.
    pub(crate) fn wiping(&self) -> bool {
        self.pin.as_ref().is_some_and(|pin| pin.wipe) && self.can_wipe()
    }

    /// ToggleWipe: "Slide" or back to "Pair". The divider takes the keyboard in the side pane; the panel window never
    /// takes focus.
    pub(crate) fn toggle_wipe(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.wiping() {
            return self.end_wipe(window, cx);
        }
        if !self.can_wipe() {
            return;
        }
        if let Some(pin) = &mut self.pin {
            pin.wipe = true;
        }
        if !self.prefs.preview_window {
            window.focus(&self.wipe_focus, cx);
        }
        cx.notify();
    }

    fn end_wipe(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(pin) = &mut self.pin {
            pin.wipe = false;
        }
        if self.wipe_focus.is_focused(window) {
            self.focus_browser(window, cx);
        }
        cx.notify();
    }

    fn set_wipe_at(&mut self, percent: f32, cx: &mut Context<Self>) {
        if let Some(pin) = &mut self.pin {
            pin.wipe_at = percent.round().clamp(0., 100.) as u8;
            cx.notify();
        }
    }

    fn nudge_wipe(&mut self, step: i16, cx: &mut Context<Self>) {
        let at = self.pin.as_ref().map_or(50, |pin| i16::from(pin.wipe_at));
        self.set_wipe_at(f32::from(at + step), cx);
    }
}

/// "Slide" / "Pair" in the inspector's header, offered only for two images.
pub(crate) fn wipe_button(w: &Workspace, cx: &mut Context<Workspace>) -> Option<impl IntoElement> {
    if !w.can_wipe() {
        return None;
    }
    let on = w.wiping();
    let (glyph, label, tip) = if on { ("columns-2", "Pair", "Side by side") } else { ("scan", "Slide", "Compare with slider") };
    let button = Button::new("preview-wipe")
        .ghost()
        .small()
        .icon(icon(glyph))
        .label(label)
        .tooltip(tip)
        .selected(on)
        .on_click(cx.listener(|w, _, window, cx| w.toggle_wipe(window, cx)));
    Some(button)
}

/// The viewport, sized like the active image alone in `room`, the reference fitted into it, and a caption with both
/// names. Callers check [`Workspace::wiping`] first.
pub(crate) fn render_wipe(
    w: &Workspace,
    active: &Entry,
    room: Option<ImageRoom>,
    window: &Window,
    cx: &mut Context<Workspace>,
) -> AnyElement {
    let p = palette(cx);
    let (Some(pin), Some(image)) = (w.pin.as_ref(), w.preview.shown_image()) else { return div().into_any_element() };
    let Some(reference) = pin.image.clone() else { return div().into_any_element() };
    let view = room.unwrap_or(ImageRoom { width: 0., max_h: 0. }).fit(image.size(0), window.scale_factor());
    let shown = contain(reference.size(0), view);
    let split = view.width * (f32::from(pin.wipe_at) / 100.);
    let centered =
        |child: Img| div().absolute().top_0().left_0().w(view.width).h(view.height).flex().items_center().justify_center().child(child);
    let viewport = div()
        .id("wipe-viewport")
        .relative()
        .w(view.width)
        .h(view.height)
        .overflow_hidden()
        .rounded(px(5.))
        .cursor_col_resize()
        .child(img(image).debug_selector(|| "preview-image".into()).absolute().top_0().left_0().w(view.width).h(view.height))
        .child(
            div()
                .absolute()
                .top_0()
                .left_0()
                .h_full()
                .w(split)
                .overflow_hidden()
                .child(centered(img(reference).debug_selector(|| "wipe-reference".into()).w(shown.width).h(shown.height))),
        )
        .child(divider(w, pin.wipe_at, split, view.width, window, cx))
        // A press on the viewport hands the arrow keys to the divider, as in the side pane after Slide.
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|w, _, window, cx| {
                if !w.prefs.preview_window {
                    window.focus(&w.wipe_focus, cx);
                }
            }),
        )
        .on_drag(WipeDrag, |_, _, _, cx| cx.new(|_| EmptyView))
        .on_drag_move(cx.listener(|w, ev: &DragMoveEvent<WipeDrag>, _, cx| {
            let width = ev.bounds.size.width;
            if width > px(0.) {
                w.set_wipe_at((ev.event.position.x - ev.bounds.left()) / width * 100., cx);
            }
        }));
    let caption = h_flex()
        .w(view.width)
        .gap_1()
        .text_sm()
        .text_color(p.muted)
        .child(div().id("wipe-pin-icon").test_support().role(Role::Image).aria_label("Pinned reference").child(icon("pin").size(px(14.))))
        .child(div().min_w_0().truncate().child(pin.entry.display_name()))
        .child(div().flex_1())
        .child(div().min_w_0().truncate().child(active.display_name()));
    v_flex().items_center().gap_2().child(viewport).child(caption).into_any_element()
}

/// The divider: a line at `left` with a round grip, a slider with its value for assistive technology. The grip stays
/// inside the viewport's `width`, so neither it nor its focus ring is clipped at 0% or 100%.
fn divider(w: &Workspace, percent: u8, left: Pixels, width: Pixels, window: &Window, cx: &mut Context<Workspace>) -> impl IntoElement {
    let p = palette(cx);
    let strip_left = (left - px(KNOB / 2.)).clamp(px(0.), (width - px(KNOB)).max(px(0.)));
    let (up, down) = (cx.entity().downgrade(), cx.entity().downgrade());
    let focused = w.wipe_focus.is_focused(window);
    let grip = div()
        .size(px(KNOB))
        .flex()
        .items_center()
        .justify_center()
        .rounded_full()
        .bg(white().opacity(0.8))
        .text_color(rgb(0x14_18_24))
        .shadow_md()
        .when(focused, |d| d.border_2().border_color(p.accent))
        .child(icon("arrow-left-right").size(px(16.)));
    div()
        .id("wipe-divider")
        .test_support()
        .track_focus(&w.wipe_focus)
        .role(Role::Slider)
        .aria_label("Reveal pinned reference")
        .aria_value(SharedString::from(format!("{percent} %")))
        .aria_numeric_value(f64::from(percent))
        .aria_min_numeric_value(0.)
        .aria_max_numeric_value(100.)
        .aria_numeric_value_step(f64::from(WIPE_STEP))
        .on_a11y_action(AccessibleAction::Increment, move |_, _, cx| {
            up.update(cx, |w, cx| w.nudge_wipe(WIPE_STEP, cx)).ok();
        })
        .on_a11y_action(AccessibleAction::Decrement, move |_, _, cx| {
            down.update(cx, |w, cx| w.nudge_wipe(-WIPE_STEP, cx)).ok();
        })
        .absolute()
        .top_0()
        .bottom_0()
        .left(strip_left)
        .w(px(KNOB))
        .flex()
        .items_center()
        .justify_center()
        .child(div().absolute().top_0().bottom_0().left(left - strip_left - px(1.)).w(px(2.)).bg(white().opacity(0.85)))
        .child(grip)
        .on_key_down(cx.listener(|w, ev: &KeyDownEvent, window, cx| {
            if ev.keystroke.modifiers.modified() {
                return;
            }
            match ev.keystroke.key.as_str() {
                "left" => w.nudge_wipe(-WIPE_STEP, cx),
                "right" => w.nudge_wipe(WIPE_STEP, cx),
                "escape" => w.end_wipe(window, cx),
                _ => return,
            }
            cx.stop_propagation();
        }))
}

/// `image` scaled to fit inside `view`, keeping its aspect ratio; unlike [`ImageRoom::fit`] it may grow past its
/// pixel size, so a smaller reference still fills the common viewport.
fn contain(image: Size<DevicePixels>, view: Size<Pixels>) -> Size<Pixels> {
    let (w, h) = (image.width.0 as f32, image.height.0 as f32);
    if w <= 0. || h <= 0. {
        return Size::default();
    }
    let scale = (view.width / px(w)).min(view.height / px(h));
    size(px(w * scale), px(h * scale))
}
