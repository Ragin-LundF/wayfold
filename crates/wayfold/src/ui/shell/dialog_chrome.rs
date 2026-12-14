//! Shared look of every dialog and alert (TH-15): the paper surface with a hairline border, the footer rule,
//! labelled fields, section headings and the primary action button. Dialogs open through [`open`] and
//! [`open_alert`], so a palette change restyles all of them at once.

use crate::ui::shell::theme::palette;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::dialog::{AlertDialog, Dialog};
use gpui_kit::component::{WindowExt as _, h_flex, v_flex};
use gpui_kit::*;

/// Corner radius of a dialog surface: between a row's 10 pt and the file surface's 18 pt.
pub const DIALOG_RADIUS: f32 = 14.;

/// Opens a dialog in the shared chrome; `build` adds title, content and footer as with `Window::open_dialog`.
pub fn open(window: &mut Window, cx: &mut App, build: impl Fn(Dialog, &mut Window, &mut App) -> Dialog + 'static) {
    window.open_dialog(cx, move |dialog, window, cx| {
        let dialog = chrome(dialog, cx);
        build(dialog, window, cx)
    });
}

/// [`open`] for gpui-component's alert (confirm) dialog.
pub fn open_alert(window: &mut Window, cx: &mut App, build: impl Fn(AlertDialog, &mut Window, &mut App) -> AlertDialog + 'static) {
    window.open_alert_dialog(cx, move |alert, window, cx| {
        let alert = chrome(alert, cx);
        build(alert, window, cx)
    });
}

/// Paper surface, `line` border and the dialog radius; the dialog keeps its own shadow and paddings.
fn chrome<D: Styled>(dialog: D, cx: &App) -> D {
    let p = palette(cx);
    dialog.bg(p.paper).border_color(p.line).rounded(px(DIALOG_RADIUS))
}

/// Spacious dialog footer: right-aligned actions separated by a rule (v0.3).
pub fn footer(cx: &App) -> Div {
    let p = palette(cx);
    h_flex().w_full().gap_2().justify_end().pt_4().mt_2().border_t_1().border_color(p.line)
}

/// A labelled control: the label in medium weight above it.
pub fn field(label: &'static str, control: impl IntoElement) -> impl IntoElement {
    v_flex().gap_2().my_2().child(div().text_sm().font_weight(FontWeight::MEDIUM).child(label)).child(control)
}

/// A section title inside a dialog or the Settings window.
pub fn section_heading(title: impl Into<SharedString>, cx: &App) -> Div {
    div().text_sm().font_weight(FontWeight::SEMIBOLD).text_color(palette(cx).text).child(title.into())
}

/// The dialog's main action: filled with the theme's `primary` (the accent). The debug selector
/// `primary-<id>` lets headless tests find it, since a button's variant has no getter.
pub fn primary_button(id: &'static str) -> Button {
    as_primary(Button::new(id), id)
}

/// Makes `button` the primary action; `id` names the selector as in [`primary_button`].
pub fn as_primary(button: Button, id: &'static str) -> Button {
    button.primary().debug_selector(move || format!("primary-{id}"))
}
