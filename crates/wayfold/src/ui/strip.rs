//! RD-16: the action strip between the split panes. Copy and Move point away from the active pane and
//! take the accent with the selection's count once they can run; Compare, Swap and Same follow.

use crate::app::actions::{CompareFolders, CopyToOtherPane, MoveToOtherPane, SameFolderInOtherPane, SwapPanes};
use crate::ui::browser::shown_name;
use crate::ui::chrome::PaneCounts;
use crate::ui::fileops::folder_label;
use crate::ui::shortcuts::key_in;
use crate::ui::theme::{BASE_FONT_SIZE, STRIP_W, palette};
use crate::ui::workspace::Workspace;
use gpui_kit::component::Disableable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::kbd::Kbd;
use gpui_kit::component::v_flex;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

/// Strip buttons take the strip's width, less its border and a little air.
const BUTTON_W: f32 = STRIP_W - 4.;

/// The strip; `counts` are the active pane's. Each button hands the focus back to the list before it
/// acts, so keys keep working and a dialog the action opens returns the focus there.
pub(crate) fn render(w: &Workspace, counts: &PaneCounts, window: &Window, cx: &App) -> impl IntoElement {
    let p = palette(cx);
    let list = &w.pane_focus[w.active_pane];
    let other = w.panes[1 - w.active_pane].tab();
    let dest = &other.location;
    let n = counts.selected.len();
    // A plain path compare: the transfer itself still refuses one folder reached by two paths. An
    // Overview (RD-19) shows no folder to copy into.
    let ready = n > 0 && !other.overview && *dest != w.tab().location;
    let to_right = w.active_pane == 0;
    let side = if to_right { "right" } else { "left" };
    let what = match counts.selected.as_slice() {
        [] => None,
        [one] => Some(shown_name(w, one)),
        _ => Some(format!("{n} items")),
    };
    // An arrow over its label; Copy and Move add a count line. The face fills the button (`w_full`,
    // `min_w_0`), so a label that does not fit overflows it (checked at the largest text size in the tests).
    let face = |id: &'static str, arrow: &'static str, label: &'static str, tone: Hsla| {
        v_flex()
            .debug_selector(move || format!("{id}-face"))
            .w_full()
            .min_w_0()
            .items_center()
            .gap_px()
            .text_size(rems(10. / BASE_FONT_SIZE))
            .text_color(tone)
            .child(div().text_size(rems(18. / BASE_FONT_SIZE)).line_height(relative(1.)).child(arrow))
            .child(
                div()
                    .debug_selector(move || format!("{id}-label"))
                    .text_size(rems(11. / BASE_FONT_SIZE))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(label),
            )
    };
    let button = |id: &'static str, a11y: String, tip: String, action: Box<dyn Action>, face: Div| {
        let tip = key_in(action.as_ref(), list, window).map_or_else(|| tip.clone(), |key| format!("{tip} ({})", Kbd::format(&key)));
        let list = list.clone();
        // No side padding: "Compare" needs the whole width at the largest text size (about 62 pt at 125 %).
        Button::new(id).ghost().h_auto().w(px(BUTTON_W)).px_0().py(px(7.)).accessibility_label(a11y).tooltip(tip).child(face).on_click(
            move |_, window, cx| {
                window.focus(&list, cx);
                window.dispatch_action(action.boxed_clone(), cx);
            },
        )
    };
    let transfer = |id, arrow, verb: &'static str, action: Box<dyn Action>| {
        let subject = what.as_ref().map_or_else(String::new, |what| format!("{what} "));
        let a11y = format!("{verb} {subject}to {side} pane");
        let tip = format!("{verb} {subject}to {}", folder_label(dest));
        // The count line stays blank while not ready, so both states keep one height.
        let face =
            face(id, arrow, verb, if ready { p.accent } else { p.muted }).child(div().h(px(13.)).when(ready, |d| d.child(n.to_string())));
        button(id, a11y, tip, action, face).disabled(!ready).when(ready, |b| b.bg(p.selection))
    };
    let plain =
        |id, arrow, label, a11y: &str, action| button(id, a11y.to_owned(), a11y.to_owned(), action, face(id, arrow, label, p.muted));
    v_flex()
        .id("pane-strip")
        .test_support()
        .role(Role::Toolbar)
        .aria_orientation(Orientation::Vertical)
        .aria_label("Actions between panes")
        .w(px(STRIP_W))
        .flex_none()
        .h_full()
        .items_center()
        .justify_center()
        .gap(px(6.))
        .bg(p.panel)
        .border_r_1()
        .border_color(p.line)
        .child(transfer("strip-copy", if to_right { "→" } else { "←" }, "Copy", Box::new(CopyToOtherPane)))
        .child(transfer("strip-move", if to_right { "⇒" } else { "⇐" }, "Move", Box::new(MoveToOtherPane)))
        .child(div().h(px(10.)))
        .child(crate::ui::remote::off_if_refused(
            plain("strip-compare", "⇄", "Compare", "Compare both folders", Box::new(CompareFolders))
                .disabled(w.tab().overview || other.overview),
            w,
            &CompareFolders,
        ))
        .child(plain("strip-swap", "↹", "Swap", "Swap the two panes", Box::new(SwapPanes)))
        .child(
            plain("strip-same", "=", "Same", "Show this folder in the other pane", Box::new(SameFolderInOtherPane))
                .disabled(w.tab().overview),
        )
}
