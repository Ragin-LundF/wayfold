//! The footer action bar (TH-12), in place of the key bar: New folder, Rename and Tags on the left; the status
//! text, Full Disk Access, the administrator retry, the clipboard and activity chips in the middle; Commands and
//! Terminal on the right. Preview and Split live in the title bar (TH-07), New tab on the tab strip's "+" (TH-08)
//! and Other pane on Tab, the menu and the palette (TH-Q6). While disk usage shows (TH-25), "Browse files" takes
//! the left side's place.

use crate::app::actions::*;
use crate::ui::remote::off_if_refused;
use crate::ui::shell::chrome::{chrome_bg, keyed_button};
use crate::ui::shell::shortcuts::key_in;
use crate::ui::shell::theme::{NARROW_W, STATUS_H, footer_h, palette};
use crate::ui::shell::workspace::Workspace;
use gpui_kit::Focusable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::kbd::Kbd;
use gpui_kit::component::{Selectable as _, Sizable as _, h_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

/// How much of each action button fits beside the status text (TH-17 M2: names are the meaning, keys are
/// secondary, so the key chips go first).
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum FooterRoom {
    /// Icon, label and key chip.
    Wide,
    /// Icon and label; the key moves to the tooltip.
    Labels,
    /// Icon only for actions with a key; label and key in the tooltip.
    Icons,
}

impl FooterRoom {
    /// Room in a window `viewport_w` wide at `text_scale` (rem / 13 pt): keys and labels need room in proportion to
    /// the text size (RD-23). The clipboard chip takes the room of the labels (TH-17 F3).
    pub(crate) fn of(viewport_w: f32, text_scale: f32, clip_chip: bool) -> Self {
        let labels_min_w = if clip_chip { LABELS_BESIDE_CHIP_MIN_W } else { LABELS_MIN_W };
        if viewport_w > NARROW_W * text_scale {
            FooterRoom::Wide
        } else if viewport_w >= labels_min_w * text_scale {
            FooterRoom::Labels
        } else {
            FooterRoom::Icons
        }
    }
}

/// Narrowest window, at 13 pt text, that still shows every label: the smallest window (760 pt) does at the Standard
/// size (rem 14.95); Large text there drops them.
const LABELS_MIN_W: f32 = 640.;
/// The same with the clipboard chip and a few words of status beside the labels: from 810 pt at the Standard size,
/// from 880 pt at Large.
const LABELS_BESIDE_CHIP_MIN_W: f32 = 704.;

pub(crate) fn render_footer(w: &Workspace, room: FooterRoom, window: &Window, cx: &mut Context<Workspace>) -> impl IntoElement {
    let p = palette(cx);
    // The keys that work where the focus is: the active pane's list, or the disk usage view in its place (TH-25).
    let disk_usage = w.disk_usage.as_ref().filter(|_| w.disk_usage_shown).map(|v| v.focus_handle(cx));
    let list = &w.pane_focus[w.active_pane];
    let keys_from = disk_usage.as_ref().unwrap_or(list);
    // `key_in` reads the last frame, which a new list or view (window open, split, workspace switch) is not in
    // yet: draw once more. `keys_from` is drawn in this frame, so this ends after one frame.
    if !keys_from.is_rendered(window) {
        let ws = cx.entity().downgrade();
        window.on_next_frame(move |_, cx| {
            ws.update(cx, |_, cx| cx.notify()).ok();
        });
    }
    // A click hands the focus to the active list (or the disk usage view) first: Rename and Tags act on its
    // selection, and a dialog the action opens returns the focus there.
    let action_button = |id: &'static str, ico: &'static str, label: &'static str, action: Box<dyn Action>| {
        let key = key_in(action.as_ref(), keys_from, window);
        let show_label = room != FooterRoom::Icons || key.is_none();
        let button = keyed_button(id, ico, label, key.as_ref()).h(px(STATUS_H)).when(show_label, |b| b.child(label));
        let button = button.children(key.filter(|_| room == FooterRoom::Wide).map(Kbd::new));
        let target = keys_from.clone();
        off_if_refused(button, w, action.as_ref()).on_click(move |_, window, cx| {
            window.focus(&target, cx);
            window.dispatch_action(action.boxed_clone(), cx);
        })
    };
    let left: Vec<AnyElement> = if disk_usage.is_some() {
        let browse = keyed_button("footer-browse", "folder-open", "Browse files", None)
            .h(px(STATUS_H))
            .child("Browse files")
            .on_click(cx.listener(|w, _, window, cx| w.show_browser(window, cx)));
        vec![browse.into_any_element()]
    } else {
        // Distinct names: menus list "Rename" too.
        vec![
            action_button("footer-new-folder", "folder-plus", "New folder", Box::new(NewFolder)).into_any_element(),
            action_button("footer-rename", "pencil", "Rename", Box::new(RenameItem))
                .accessibility_label("Rename selection")
                .into_any_element(),
            action_button("footer-tags", "tags", "Tags", Box::new(EditTags)).accessibility_label("Tag selection").into_any_element(),
        ]
    };
    let commands = action_button("footer-commands", "command", "Commands", Box::new(OpenCommandPalette));
    let terminal = action_button("footer-terminal", "terminal", "Terminal", Box::new(ToggleTerminal))
        .selected(w.terminal_open)
        .toggled(w.terminal_open)
        // The hidden panel's agent state (spec 08 T5).
        .when_some(w.terminal_badge.as_ref().filter(|_| !w.terminal_open).and_then(|b| Some((b, b.text?))), |button, (badge, text)| {
            let color = badge.look.tone.color(&p);
            button
                .accessibility_label(format!("Terminal, {text}"))
                // On an opaque chip: the tones are fitted to the theme's base, not to a custom background (TH-17 F2).
                .child(
                    h_flex()
                        .gap_1()
                        .px_1()
                        .rounded_sm()
                        .bg(p.canvas)
                        .text_color(color)
                        .child(crate::terminal_view::state_icon(&badge.look, Some(color)))
                        .child(text),
                )
        });
    h_flex()
        .id("footer")
        .debug_selector(|| "footer".into())
        .role(Role::Toolbar)
        .aria_label("Actions")
        .h(px(footer_h(window.viewport_size().height.to_f64() as f32)))
        .flex_none()
        .px_3()
        .gap_1()
        .text_xs()
        .bg(chrome_bg(&p, cx))
        .children(left)
        .child(
            div()
                .debug_selector(|| "footer-status".into())
                .ml_3()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_color(p.text)
                .children(w.status.clone()),
        )
        .when(crate::ui::fileops::fda::status_offers(w, cx), |d| {
            d.child(crate::ui::fileops::fda::grant_button("status-fda").ghost().small().h(px(STATUS_H)))
        })
        .when(crate::ui::fileops::admin::status_offers(w), |d| {
            d.child(crate::ui::fileops::admin::retry_button(w, cx).ghost().small().h(px(STATUS_H)))
        })
        .when_some(w.clipboard.as_ref(), |d, c| {
            d.child(
                Button::new("clip")
                    .ghost()
                    .small()
                    .h(px(STATUS_H))
                    .label(c.chip_label())
                    .tooltip("Clear clipboard marks")
                    .on_click(cx.listener(|w, _, _, cx| w.clear_clipboard(cx))),
            )
        })
        .children(crate::ui::fileops::transfers::render_activity_chip(w, cx))
        .child(commands)
        .child(terminal)
}
