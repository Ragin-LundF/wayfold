//! NW-70..73 (spec next-wave 09): the first-run welcome sheet. It shows once to a new user, Help and the
//! palette reopen it, each control has the effect of its Settings twin, and nothing changes without a click.

use super::harness::{Env, dialog_open, in_view, keys, open, scroll_to, set_ui_size, settle, settle_until};
use crate::app::actions::{ShowWelcome, palette_commands, set_menus};
use crate::app::settings_model::{KeyPreset, Settings, UiSize};
use crate::ui::settings::label_make;
use crate::ui::shell::shortcuts::ShortcutSheet;
use crate::ui::shell::welcome::{LABEL_SHORTCUTS, offer_welcome};
use crate::ui::shell::workspace::Workspace;
use crate::ui_tests::fileops::fda::shown;
use crate::ui_tests::settings::{PATH_FINDER_ID, WAYFOLD_ID, fake_viewer};
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{Action as _, Entity, OwnedMenuItem, Role, TestAppContext, VisualTestContext};
use wayfold_core::platform::script_test_fda;
use wayfold_core::store::storage;

fn offer(ws: &Entity<Workspace>, cx: &mut VisualTestContext) {
    cx.update(|window, cx| offer_welcome(ws, window, cx));
    settle(ws, cx);
}

fn sheet_open(cx: &mut VisualTestContext) -> bool {
    shown(cx, "welcome-done")
}

/// Clicks a control of the sheet, scrolling its rows first when it lies below the fold.
fn click(ws: &Entity<Workspace>, cx: &mut VisualTestContext, id: &'static str) {
    scroll_to(cx, "welcome-rows", id);
    cx.update(|window, cx| window.click(id, cx));
    settle(ws, cx);
}

fn settings(cx: &mut VisualTestContext) -> Settings {
    cx.read(|cx| cx.global::<Settings>().clone())
}

fn previous_viewer(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> Option<String> {
    ws.read_with(cx, |w, _| w.prefs.previous_file_viewer.clone())
}

fn default_note(cx: &mut VisualTestContext) -> String {
    cx.update(|window, cx| {
        window.render_frame(cx);
        window.find("welcome-default-note").label().unwrap_or_default().to_owned()
    })
}

#[gpui_kit::test]
fn nw71_a_new_user_sees_the_sheet_once_and_escape_changes_nothing(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let fake = fake_viewer(Some(PATH_FINDER_ID), true);
    let (ws, cx) = open(cx, &env);
    offer(&ws, cx);
    assert!(sheet_open(cx), "the sheet opens on the first start");
    assert!(settings(cx).welcome_shown, "marked when it opens, so a quit without an answer does not ask again");

    keys(&ws, cx, "escape");
    assert!(!dialog_open(cx), "Escape closes the sheet");
    assert_eq!(settings(cx), Settings { welcome_shown: true, ..Settings::default() }, "closing changes no setting");
    assert!(fake.writes.borrow().is_empty(), "the default file manager is untouched");
    assert_eq!(previous_viewer(&ws, cx), None);

    offer(&ws, cx);
    assert!(!dialog_open(cx), "not twice in one run");
    settle_until(&ws, cx, "settings saved", |_| storage::load::<Settings>("settings").welcome_shown);
    let (ws, cx) = open(cx, &env);
    offer(&ws, cx);
    assert!(!dialog_open(cx), "not on the next start");
}

#[gpui_kit::test]
fn nw71_an_existing_user_gets_no_sheet(cx: &mut TestAppContext) {
    assert!(!serde_json::from_str::<Settings>("{}").unwrap().welcome_shown, "a file without the field loads as not shown");
    let env = Env::new(&["a.txt"]);
    std::fs::write(env.root.join("data/settings.json"), "{}").unwrap();
    let (ws, cx) = open(cx, &env);
    assert!(settings(cx).welcome_shown, "a settings file from before seeds it as shown");
    offer(&ws, cx);
    assert!(!dialog_open(cx));
}

#[gpui_kit::test]
fn nw73_help_welcome_and_the_palette_reopen_the_sheet_and_leave_the_flag_alone(cx: &mut TestAppContext) {
    cx.update(set_menus);
    let help = cx.update(|cx| cx.get_menus()).expect("menus set").into_iter().find(|m| m.name == "Help").expect("a Help menu");
    let in_help = help.items.iter().any(
        |item| matches!(item, OwnedMenuItem::Action { name, action, .. } if name == "Welcome…" && action.name() == ShowWelcome.name()),
    );
    assert!(in_help, "Help > Welcome… runs ShowWelcome");
    assert!(palette_commands().iter().any(|(label, a)| *label == "Welcome…" && a.name() == ShowWelcome.name()));

    let env = Env::new(&["a.txt"]);
    let (ws, cx) = open(cx, &env);
    cx.update(|_, cx| Settings::update(cx, |s| s.welcome_shown = true));
    cx.dispatch_action(ShowWelcome);
    settle(&ws, cx);
    assert!(sheet_open(cx), "the menu command opens the sheet although it was shown before");
    keys(&ws, cx, "escape");

    keys(&ws, cx, "cmd-k");
    cx.simulate_input("Welcome");
    keys(&ws, cx, "enter");
    assert!(sheet_open(cx), "the palette command opens the sheet");
    assert!(settings(cx).welcome_shown);

    cx.update(|_, cx| Settings::update(cx, |s| s.welcome_shown = false));
    cx.dispatch_action(ShowWelcome);
    settle(&ws, cx);
    assert!(!settings(cx).welcome_shown, "reopening never marks the first-run flag");
}

#[gpui_kit::test]
fn nw72_every_control_does_what_its_settings_twin_does(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    script_test_fda(false, None);
    let fake = fake_viewer(Some(PATH_FINDER_ID), true);
    let (ws, cx) = open(cx, &env);
    offer(&ws, cx);

    click(&ws, cx, "welcome-default");
    assert_eq!(*fake.writes.borrow(), [Some(WAYFOLD_ID.to_owned())]);
    assert_eq!(previous_viewer(&ws, cx).as_deref(), Some(PATH_FINDER_ID), "Restore in Settings can go back to it");
    assert!(!shown(cx, "welcome-default"), "no button once WayFold is the default");
    assert_eq!(default_note(cx), "WayFold is already the default file manager.");

    click(&ws, cx, "settings-shell-integration");
    click(&ws, cx, "settings-keys-commander");
    let expected = Settings { welcome_shown: true, shell_integration: true, key_preset: KeyPreset::Commander, ..Settings::default() };
    assert_eq!(settings(cx), expected, "folder sync and the preset changed, nothing else");

    click(&ws, cx, "welcome-fda");
    assert!(shown(cx, "fda-steps-dev"), "the Full Disk Access card opens over the sheet");
    cx.update(|window, cx| window.click("fda-close", cx));
    settle(&ws, cx);
    assert!(sheet_open(cx), "closing the card goes back to the sheet");

    click(&ws, cx, "welcome-shortcuts");
    assert!(!sheet_open(cx), "the sheet closes first");
    let cheat_sheet = ws.read_with(cx, |w, _| w.dialog_view.as_ref().and_then(|v| v.upgrade()));
    assert!(cheat_sheet.is_some_and(|v| v.downcast::<ShortcutSheet>().is_ok()) && dialog_open(cx), "the shortcut sheet is open");
}

#[gpui_kit::test]
fn nw72_a_failed_write_shows_the_settings_warning(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let fake = fake_viewer(None, false);
    let (ws, cx) = open(cx, &env);
    offer(&ws, cx);
    click(&ws, cx, "welcome-default");
    assert_eq!(*fake.writes.borrow(), [Some(WAYFOLD_ID.to_owned())]);
    assert_eq!(default_note(cx), "⚠ Could not change the setting. \"Show in Finder\" still opens Finder. Settings > General explains why.");
    assert!(shown(cx, "welcome-default"), "the button stays for another try");
}

#[gpui_kit::test]
fn nw72_return_closes_without_a_change_and_tab_reaches_the_controls(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let fake = fake_viewer(None, true);
    let (ws, cx) = open(cx, &env);
    offer(&ws, cx);
    keys(&ws, cx, "enter");
    assert!(!dialog_open(cx), "Return presses the focused Done");
    assert_eq!(settings(cx), Settings { welcome_shown: true, ..Settings::default() });
    assert!(fake.writes.borrow().is_empty());
    // A closed dialog gives focus back to the file list after its exit transition.
    cx.executor().advance_clock(std::time::Duration::from_secs(1));
    settle(&ws, cx);

    // Large text makes the rows taller than their area: Tab must scroll a row below the fold into view.
    set_ui_size(cx, UiSize::Large);
    cx.dispatch_action(ShowWelcome);
    settle(&ws, cx);
    let mut presses = 0;
    while cx.update(|window, cx| {
        window.render_frame(cx);
        window.find("welcome-shortcuts").focused()
    }) != Some(true)
    {
        assert!(presses < 30, "Tab never reached Show Keyboard Shortcuts");
        keys(&ws, cx, "tab");
        presses += 1;
    }
    assert!(in_view(cx, "welcome-rows", "welcome-shortcuts"), "the focused button is scrolled into view");
    // Key down and up: a focused button is pressed on key up.
    cx.update(|window, cx| window.press("space", cx));
    settle(&ws, cx);
    assert!(!sheet_open(cx) && dialog_open(cx), "the keyboard opened the shortcut sheet");
}

/// Without the fake, test builds read Finder and run outside an app bundle (see `handler_io`).
#[gpui_kit::test]
fn nw72_controls_carry_roles_and_labels_and_the_default_waits_for_an_app_bundle(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    script_test_fda(false, None);
    let (ws, cx) = open(cx, &env);
    offer(&ws, cx);
    cx.update(|window, cx| {
        window.render_frame(cx);
        let make = window.find("welcome-default");
        assert_eq!((make.role(), make.label()), (Some(Role::Button), Some(label_make("Finder").as_str())));
        assert_eq!(make.disabled(), Some(true), "only an installed WayFold.app can become the default");
        assert_eq!(window.find("welcome-shortcuts").label(), Some(LABEL_SHORTCUTS));
        assert_eq!(window.find("welcome-fda").label(), Some("Grant Full Disk Access, opens help"));
        assert_eq!(window.find("settings-fda-state").label(), Some("Full Disk Access: Not granted"));
        let sync = window.find("settings-shell-integration");
        assert_eq!((sync.role(), sync.checked()), (Some(Role::CheckBox), Some(false)));
        let commander = window.find("settings-keys-commander");
        assert_eq!((commander.label(), commander.checked()), (Some("Commander"), Some(false)));
    });
    assert_eq!(default_note(cx), "Only the installed WayFold.app can become the default; this copy does not run from an app bundle.");
}

#[gpui_kit::test]
fn nw72_with_full_disk_access_the_row_says_granted_and_offers_no_button(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    script_test_fda(true, None);
    let (ws, cx) = open(cx, &env);
    offer(&ws, cx);
    assert!(!shown(cx, "welcome-fda"), "no grant button once it is granted");
    cx.update(|window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("settings-fda-state").label(), Some("Full Disk Access: Granted"));
    });
}
