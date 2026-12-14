//! The bottom of the sidebar (TH-11): the Disk usage card for the active pane's volume and the footer row
//! with Settings and Keyboard Shortcuts.

use crate::app::actions::{OpenSettings, ShowShortcuts};
use crate::ui::browser::icon;
use crate::ui::shell::chrome::tool_button;
use crate::ui::shell::theme::{BASE_FONT_SIZE, Palette};
use crate::ui::shell::workspace::Workspace;
use gpui_kit::component::{Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use wayfold_core::fs::{Mount, format_size, mount_at};

/// The line under the card's title, split so only the volume's name is ever cut: the name, then its free
/// space or why it has none.
fn disk_card_text(mount: Option<&Mount>) -> (String, String) {
    match mount {
        Some(m) => match m.free {
            Some(free) => (m.name(), format!(" · {} free", format_size(free))),
            None => (m.name(), " · unavailable".to_owned()),
        },
        None => ("Unavailable".to_owned(), String::new()),
    }
}

/// Share of the volume in use, for the capacity bar; `None` when the volume reports no size.
fn used_share(mount: &Mount) -> Option<f32> {
    let (free, total) = (mount.free?, mount.total.filter(|t| *t > 0)?);
    Some((1. - free as f32 / total as f32).clamp(0., 1.))
}

/// The Disk usage card: from the cached mount table, never reading the disk. A click shows the whole volume's
/// disk usage in the main area, and the card is the current item while it shows (TH-25); a server folder has no
/// volume here, so the card is unavailable and inert. A short window gets one 40 pt line: volume and free space
/// (TH-17 M5).
pub(crate) fn render_disk_card(w: &Workspace, short: bool, p: &Palette, cx: &mut Context<Workspace>) -> impl IntoElement {
    let mount = mount_at(&w.tab().location);
    let (name, free) = disk_card_text(mount.as_ref());
    let used = mount.as_ref().and_then(used_share);
    let current = w.disk_usage_shown;
    let volume_line = h_flex()
        .text_xs()
        .text_color(p.sidebar_muted)
        .child(div().min_w_0().truncate().child(name.clone()))
        .child(div().flex_none().child(free.clone()));
    let card = v_flex()
        .id("disk-card")
        .debug_selector(|| "disk-card".into())
        .test_support()
        .role(if mount.is_some() { Role::Button } else { Role::Group })
        .aria_label(SharedString::from(format!("Disk usage, {name}{free}")))
        .aria_selected(current)
        .flex_none()
        .mx_2()
        .mt_2()
        .rounded_xl()
        .bg(p.glass)
        .border_1()
        .border_color(if current { p.accent } else { p.line })
        .shadow_sm();
    let card = if short {
        card.child(
            h_flex()
                .h(px(40.))
                .px_3()
                .gap_2()
                .child(icon("chart-pie").small())
                .child(volume_line.flex_1().min_w_0())
                .child(icon("chevron-right").xsmall().text_color(p.sidebar_muted)),
        )
    } else {
        card.pt_1()
            .pb_2()
            .child(
                h_flex()
                    .px_3()
                    .py_1p5()
                    .gap_2()
                    .text_sm()
                    .font_weight(if current { FontWeight::SEMIBOLD } else { FontWeight::MEDIUM })
                    .child(icon("chart-pie").small())
                    .child(div().flex_1().child("Disk usage"))
                    .child(icon("chevron-right").xsmall().text_color(p.sidebar_muted)),
            )
            .child(
                div()
                    .mx_3()
                    .my_1()
                    .h(px(4.))
                    .rounded_sm()
                    .bg(p.line)
                    .when_some(used, |d, used| d.child(div().h_full().w(relative(used)).rounded_sm().bg(p.accent))),
            )
            .child(volume_line.px_3())
    };
    card.when_some(mount, |d, mount| {
        d.cursor_pointer().hover(|s| s.bg(p.hover)).on_click(cx.listener(move |w, _, window, cx| {
            crate::ui::tools::open_disk_usage_at(w, mount.path.clone(), window, cx);
        }))
    })
}

/// The footer row: Settings, and the Keyboard Shortcuts sheet behind its icon. Its height follows the UI text
/// size.
pub(crate) fn render_sidebar_footer(p: &Palette, cx: &App) -> impl IntoElement {
    h_flex()
        .flex_none()
        .h(rems(50. / BASE_FONT_SIZE))
        .px_2()
        .gap_1()
        .text_color(p.text)
        .child(
            tool_button("sidebar-settings", "settings", "Settings", &OpenSettings, cx)
                .flex_1()
                // A growing child, not a label, so icon and name sit left (Button centres a label; TH-17 N1).
                .child(div().debug_selector(|| "sidebar-settings-label".into()).flex_1().child("Settings"))
                .on_click(|_, window, cx| window.dispatch_action(Box::new(OpenSettings), cx)),
        )
        .child(
            tool_button("sidebar-shortcuts", "keyboard", "Keyboard shortcuts", &ShowShortcuts, cx)
                .on_click(|_, window, cx| window.dispatch_action(Box::new(ShowShortcuts), cx)),
        )
}
