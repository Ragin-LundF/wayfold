//! About WayFold: the app menu opens it, it shows the name and version, and its link goes to GitHub
//! (recorded by the `Env`'s opener seam, never opened).

use super::harness::{Env, dialog_open, keys, open, settle};
use crate::app::actions::About;
use gpui_kit::test::{TestQueryExt as _, TestWindowExt as _};
use gpui_kit::{Action as _, TestAppContext};
use wayfold_core::platform::test_fda_opened;

#[gpui_kit::test]
fn about_shows_name_and_version_links_to_github_and_closes(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let (ws, cx) = open(cx, &env);

    let app_menu = cx.update(|_, cx| {
        crate::app::actions::set_menus(cx);
        cx.get_menus().expect("menus set").remove(0)
    });
    let first = app_menu.items.first().expect("app menu has items");
    assert!(
        matches!(first, gpui_kit::OwnedMenuItem::Action { name, action, .. } if name == "About WayFold" && action.name() == About.name())
    );

    cx.dispatch_action(About);
    settle(&ws, cx);
    assert!(dialog_open(cx), "About opens a dialog");
    let (name, version) = cx.update(|window, cx| {
        window.render_frame(cx);
        let label = |id: &'static str| window.find(id).label().unwrap_or_default().to_owned();
        (label("about-name"), label("about-version"))
    });
    assert_eq!(name, "WayFold");
    assert_eq!(version, format!("Version {}", env!("CARGO_PKG_VERSION")));

    cx.update(|window, cx| {
        // Panics when the link has no accessible label.
        window.find_by_label("WayFold on GitHub, opens in your browser");
        window.click("about-github", cx);
    });
    settle(&ws, cx);
    assert_eq!(test_fda_opened(), ["open https://github.com/Ragin-LundF/wayfold"]);
    assert!(dialog_open(cx), "the link leaves the dialog open");

    cx.update(|window, cx| window.click("about-close", cx));
    settle(&ws, cx);
    assert!(!dialog_open(cx), "Close closes the dialog");

    cx.dispatch_action(About);
    settle(&ws, cx);
    keys(&ws, cx, "escape");
    assert!(!dialog_open(cx), "Esc closes the dialog");

    // Return on the focused link opens it and keeps the dialog; on the dialog itself it closes it.
    cx.dispatch_action(About);
    settle(&ws, cx);
    let mut presses = 0;
    while cx.update(|window, cx| {
        window.render_frame(cx);
        window.find("about-github").focused()
    }) != Some(true)
    {
        assert!(presses < 10, "Tab never reached the GitHub link");
        keys(&ws, cx, "tab");
        presses += 1;
    }
    keys(&ws, cx, "enter");
    assert_eq!(test_fda_opened().len(), 2, "Return on the link opens it again: {:?}", test_fda_opened());
    assert!(dialog_open(cx), "Return on the link leaves the dialog open");
    keys(&ws, cx, "escape");
    cx.dispatch_action(About);
    settle(&ws, cx);
    keys(&ws, cx, "enter");
    assert!(!dialog_open(cx), "Return on the dialog closes it");
    assert_eq!(test_fda_opened().len(), 2, "and opens nothing");
}
