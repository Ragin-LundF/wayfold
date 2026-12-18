//! RD-16: the action strip between the split panes. Copy and Move point away from the active pane and
//! take the accent once they can run, with the selection's count above them; Compare, Swap and Same follow.

use crate::app::actions::{CompareFolders, CopyToOtherPane, MoveToOtherPane, SameFolderInOtherPane, SwapPanes};
use crate::ui::browser::{icon, shown_name};
use crate::ui::fileops::folder_label;
use crate::ui::shell::chrome::PaneCounts;
use crate::ui::shell::shortcuts::key_in;
use crate::ui::shell::theme::{BASE_FONT_SIZE, STRIP_W, palette};
use crate::ui::shell::workspace::Workspace;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::kbd::Kbd;
use gpui_kit::component::v_flex;
use gpui_kit::component::{Disableable as _, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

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
    // TH-14: icon buttons like the title bar's; the text is the tooltip and the accessible name.
    let button = |id: &'static str, glyph: &'static str, a11y: String, tip: String, action: Box<dyn Action>| {
        let tip = key_in(action.as_ref(), list, window).map_or_else(|| tip.clone(), |key| format!("{tip} ({})", Kbd::format(&key)));
        let list = list.clone();
        Button::new(id).ghost().small().icon(icon(glyph)).accessibility_label(a11y).tooltip(tip).on_click(move |_, window, cx| {
            window.focus(&list, cx);
            window.dispatch_action(action.boxed_clone(), cx);
        })
    };
    // Copy and Move point toward the inactive pane; ready, they take the accent.
    let transfer = |id: &'static str, glyph: &'static str, verb: &'static str, action: Box<dyn Action>| {
        let subject = what.as_ref().map_or_else(String::new, |what| format!("{what} "));
        let a11y = format!("{verb} {subject}to {side} pane");
        let tip = format!("{verb} {subject}to {}", folder_label(dest));
        let button = button(id, glyph, a11y, tip, action).disabled(!ready).when(ready, |b| b.bg(p.selection).text_color(p.accent));
        div().debug_selector(move || format!("{id}-glyph-{glyph}")).child(button)
    };
    // The selection's count sits in its own row above the transfers, so it never covers a glyph. The row is
    // always there, invisible until ready, so the buttons do not jump when a selection starts.
    let count = div()
        .when(ready, |d| d.debug_selector(|| "strip-count".into()))
        .when(!ready, Styled::invisible)
        .min_w(px(14.))
        .px(px(3.))
        .rounded_full()
        .bg(p.accent)
        .text_color(p.accent_fg)
        .text_size(rems(9. / BASE_FONT_SIZE))
        .font_weight(FontWeight::SEMIBOLD)
        .text_center()
        .child(n.to_string());
    let plain = |id, glyph, a11y: &str, action| button(id, glyph, a11y.to_owned(), a11y.to_owned(), action);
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
        // Room between the targets, so each is easy to hit and the count is not squeezed against Copy.
        .gap(px(9.))
        .bg(p.panel)
        .border_r_1()
        .border_color(p.line)
        .child(count)
        .child(transfer("strip-copy", if to_right { "move-right" } else { "move-left" }, "Copy", Box::new(CopyToOtherPane)))
        .child(transfer(
            "strip-move",
            if to_right { "arrow-right-to-line" } else { "arrow-left-to-line" },
            "Move",
            Box::new(MoveToOtherPane),
        ))
        // 20 pt between the transfers and the rest, with the two gaps around it.
        .child(div().h(px(2.)))
        .child(crate::ui::remote::off_if_refused(
            plain("strip-compare", "git-compare", "Compare both folders", Box::new(CompareFolders))
                .disabled(w.tab().overview || other.overview),
            w,
            &CompareFolders,
        ))
        .child(plain("strip-swap", "arrow-left-right", "Swap the two panes", Box::new(SwapPanes)))
        .child(
            plain("strip-same", "equal", "Show this folder in the other pane", Box::new(SameFolderInOtherPane)).disabled(w.tab().overview),
        )
}
