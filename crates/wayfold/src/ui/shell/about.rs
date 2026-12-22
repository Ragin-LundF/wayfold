//! About WayFold: the name, the version and a link to the project on GitHub.

use crate::ui::shell::dialog_chrome::{self, footer, primary_button};
use crate::ui::shell::theme::palette;
use gpui_kit::base::actions::Confirm;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{WindowExt as _, v_flex};
use gpui_kit::*;
use wayfold_core::platform;

pub const GITHUB_URL: &str = "https://github.com/Ragin-LundF/wayfold";
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

pub fn open_about(window: &mut Window, cx: &mut App) {
    // The dialog would focus its first control, the link, and Return would open it instead of closing.
    let close = cx.focus_handle();
    let close_focus = close.clone();
    dialog_chrome::open(window, cx, move |dialog, _, cx| {
        let p = palette(cx);
        let version = format!("Version {VERSION}");
        dialog
            .title("About WayFold")
            .w(px(360.))
            .child(
                v_flex()
                    .items_center()
                    .gap_1()
                    .child(
                        div()
                            .id("about-name")
                            .text_xl()
                            .font_weight(FontWeight::SEMIBOLD)
                            .aria_label("WayFold")
                            .child("WayFold")
                            .test_support(),
                    )
                    .child(
                        div().id("about-version").text_sm().text_color(p.muted).aria_label(version.clone()).child(version).test_support(),
                    )
                    .child(
                        Button::new("about-github")
                            .link()
                            .label("github.com/Ragin-LundF/wayfold")
                            .accessibility_label("WayFold on GitHub, opens in your browser")
                            .on_click(|_, window, cx| open_github(window, cx))
                            // Return is the dialog's Confirm binding, which would close the dialog instead.
                            .on_action(|_: &Confirm, window, cx| open_github(window, cx)),
                    ),
            )
            .footer(
                footer(cx).child(
                    primary_button("about-close").label("Close").track_focus(&close).on_click(|_, window, cx| window.close_dialog(cx)),
                ),
            )
    });
    close_focus.focus(window, cx);
}

fn open_github(window: &mut Window, cx: &mut App) {
    if let Err(e) = platform::open_web_page(GITHUB_URL) {
        window.push_notification(format!("Could not open {GITHUB_URL}: {e}"), cx);
    }
}
