//! Spec 09 T5: the Settings dialog's "Default file manager" row. The folder handler is always a fake
//! (R4): test builds cannot reach `platform::set_folder_handler`.

use super::harness::{Env, dialog_open, keys, open, settle};
use crate::ui::settings::{
    HandlerIo, HandlerRow, LABEL_PENDING, SettingsTab, SettingsView, bundle_of, handler_row, label_tab, use_test_handler_io,
};
use crate::ui::workspace::Workspace;
use gpui_kit::test::{ElementSnapshot, TestQueryExt as _, TestWindowExt as _};
use gpui_kit::{Entity, Modifiers, Role, TestAppContext, VisualTestContext};
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

const FINDER: &str = "/System/Library/CoreServices/Finder.app";
const WAYFOLD: &str = "/Applications/WayFold.app";
const PATH_FINDER: &str = "/Applications/Path Finder.app";

/// The fake system: the current handler and every handler the dialog asked for.
struct FakeHandler {
    current: Rc<RefCell<Option<PathBuf>>>,
    writes: Rc<RefCell<Vec<PathBuf>>>,
}

/// Installs a fake for this test's thread (each test runs on its own thread, so it ends with the test).
/// `applies` false simulates LaunchServices ignoring the request.
fn fake_handler(start: &str, applies: bool) -> FakeHandler {
    let current = Rc::new(RefCell::new(Some(PathBuf::from(start))));
    let writes = Rc::new(RefCell::new(vec![]));
    let (read_from, write_to, log) = (current.clone(), current.clone(), writes.clone());
    use_test_handler_io(Some(HandlerIo {
        read: Rc::new(move || read_from.borrow().clone()),
        write: Rc::new(move |app: &Path| {
            log.borrow_mut().push(app.to_path_buf());
            if applies {
                *write_to.borrow_mut() = Some(app.to_path_buf());
            }
        }),
        own_bundle: Some(PathBuf::from(WAYFOLD)),
    }));
    FakeHandler { current, writes }
}

fn settings_view(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> Entity<SettingsView> {
    ws.read_with(cx, |w, _| w.dialog_view.as_ref().and_then(|v| v.upgrade()))
        .and_then(|v| v.downcast::<SettingsView>().ok())
        .expect("the dialog shows a SettingsView")
}

fn row(view: &Entity<SettingsView>, cx: &mut VisualTestContext) -> HandlerRow {
    view.read_with(cx, |v, _| v.current_row())
}

fn click_default(ws: &Entity<Workspace>, cx: &mut VisualTestContext) {
    cx.update(|window, cx| window.click("settings-default", cx));
    settle(ws, cx);
}

/// Lets the 1 s LaunchServices wait pass on the test clock.
fn wait_for_apply(ws: &Entity<Workspace>, cx: &mut VisualTestContext) {
    cx.executor().advance_clock(Duration::from_secs(1));
    settle(ws, cx);
}

#[gpui_kit::test]
fn t5_cmd_comma_opens_settings_with_the_current_handler_and_return_closes_it_without_a_change(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let fake = fake_handler(FINDER, true);
    let (ws, cx) = open(cx, &env);

    keys(&ws, cx, "cmd-,");

    assert!(dialog_open(cx), "Cmd+, opens Settings");
    let view = settings_view(&ws, cx);
    let shown = row(&view, cx);
    assert_eq!((shown.current.as_str(), shown.button.as_str(), shown.enabled), ("Finder", "Make WayFold the default", true));
    assert!(!cx.update(|window, cx| view.read(cx).action_focused(window)), "focus does not start on the action button");
    assert!(fake.writes.borrow().is_empty(), "opening Settings changes nothing (R4)");

    // Return out of habit closes the dialog; it must never switch the folder handler.
    keys(&ws, cx, "enter");
    assert!(!dialog_open(cx), "Return closes Settings");
    assert!(fake.writes.borrow().is_empty(), "Return changed the folder handler");
    assert_eq!(fake.current.borrow().as_deref(), Some(Path::new(FINDER)));
}

#[gpui_kit::test]
fn t5_make_default_stores_the_previous_app_and_restore_returns_to_it(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let fake = fake_handler(PATH_FINDER, true);
    let (ws, cx) = open(cx, &env);
    keys(&ws, cx, "cmd-,");
    let view = settings_view(&ws, cx);

    click_default(&ws, cx);
    let pending = row(&view, cx);
    assert_eq!((pending.current.as_str(), pending.button.as_str(), pending.enabled), ("Path Finder", "Applying…", false));
    assert_eq!(*fake.writes.borrow(), [PathBuf::from(WAYFOLD)]);
    assert_eq!(ws.read_with(cx, |w, _| w.prefs.previous_folder_handler.clone()), Some(PathBuf::from(PATH_FINDER)));

    wait_for_apply(&ws, cx);
    let made = row(&view, cx);
    assert_eq!((made.current.as_str(), made.button.as_str(), made.failure), ("WayFold", "Restore Path Finder", None));

    click_default(&ws, cx);
    wait_for_apply(&ws, cx);
    assert_eq!(fake.writes.borrow().last(), Some(&PathBuf::from(PATH_FINDER)));
    assert_eq!(row(&view, cx).current, "Path Finder");
    assert_eq!(
        ws.read_with(cx, |w, _| w.prefs.previous_folder_handler.clone()),
        Some(PathBuf::from(PATH_FINDER)),
        "WayFold is never stored"
    );
}

#[gpui_kit::test]
fn t5_a_change_that_does_not_take_effect_shows_the_failure_and_opens_the_help(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let fake = fake_handler(FINDER, false);
    let (ws, cx) = open(cx, &env);
    keys(&ws, cx, "cmd-,");
    let view = settings_view(&ws, cx);

    click_default(&ws, cx);
    wait_for_apply(&ws, cx);

    let failed = row(&view, cx);
    assert_eq!((failed.current.as_str(), failed.button.as_str(), failed.enabled), ("Finder", "Make WayFold the default", true));
    assert!(failed.failure.is_some_and(|f| f.starts_with("Nothing changed. Folders still open in Finder.")));
    assert!(view.read_with(cx, |v, _| v.help_open()), "the help with the Terminal fix opens");
    assert_eq!(*fake.current.borrow(), Some(PathBuf::from(FINDER)));
}

fn path(p: &str) -> Option<&Path> {
    Some(Path::new(p))
}

#[test]
fn t5_row_states_map_to_strings_and_buttons() {
    let finder = handler_row(path(FINDER), None, false, false, true);
    assert_eq!(
        finder,
        HandlerRow {
            current: "Finder".into(),
            button: "Make WayFold the default".into(),
            button_label: "Make WayFold the default file manager. Folders currently open in Finder.".into(),
            primary: true,
            enabled: true,
            failure: None,
            reason: None,
        }
    );

    let other = handler_row(path(PATH_FINDER), None, false, false, true);
    assert_eq!((other.current.as_str(), other.button.as_str(), other.primary), ("Path Finder", "Make WayFold the default", true));

    let unknown = handler_row(None, None, false, false, true);
    assert_eq!((unknown.current.as_str(), unknown.button.as_str(), unknown.failure), ("an unknown app", "Make WayFold the default", None));

    let wayfold = handler_row(path(WAYFOLD), None, false, false, true);
    assert_eq!(
        (wayfold.current.as_str(), wayfold.button.as_str(), wayfold.primary, wayfold.enabled),
        ("WayFold", "Restore Finder", false, true)
    );
    assert_eq!(handler_row(path(WAYFOLD), path(PATH_FINDER), false, false, true).button, "Restore Path Finder");
    // A bundle installed before the rename to "WayFold" is still this app.
    assert_eq!(handler_row(path("/Applications/Wayfold.app"), None, false, false, true).button, "Restore Finder");

    let pending = handler_row(path(FINDER), None, true, false, true);
    assert_eq!((pending.current.as_str(), pending.button.as_str(), pending.button_label.as_str()), ("Finder", "Applying…", LABEL_PENDING));
    assert!(!pending.enabled);
}

#[test]
fn t5_failed_rows_say_nothing_changed_for_make_and_restore() {
    let make = handler_row(path(PATH_FINDER), None, false, true, true);
    assert_eq!(
        make.failure.as_deref(),
        Some(
            "Nothing changed. Folders still open in Path Finder. WayFold must be in /Applications and opened once. See \"About this setting\" for a Terminal fix."
        )
    );
    assert!(make.enabled, "the same button is enabled again");

    let restore = handler_row(path(WAYFOLD), None, false, true, true);
    assert_eq!(restore.failure.as_deref(), Some("Nothing changed. Folders still open in WayFold. Use the Terminal line below."));
}

#[test]
fn t5_outside_an_app_bundle_make_is_disabled_with_a_reason_but_restore_works() {
    let make = handler_row(path(FINDER), None, false, false, false);
    assert!(!make.enabled);
    assert!(make.reason.is_some());

    let restore = handler_row(path(WAYFOLD), None, false, false, false);
    assert!(restore.enabled);
    assert_eq!(restore.reason, None);
}

#[test]
fn t5_own_bundle_is_found_only_inside_an_app() {
    assert_eq!(bundle_of(Path::new("/Applications/WayFold.app/Contents/MacOS/WayFold")), Some(PathBuf::from(WAYFOLD)));
    assert_eq!(bundle_of(Path::new("/Users/x/wayfold/target/debug/wayfold")), None);
    assert_eq!(bundle_of(Path::new("/Applications/WayFold/Contents/MacOS/wayfold")), None);
    assert_eq!(bundle_of(Path::new("/wayfold")), None);
}

// ----- spec 10 T3: tabs -------------------------------------------------------------------------

/// The accessible tab element of `tab` in the last drawn frame.
fn tab_element(cx: &mut VisualTestContext, tab: SettingsTab) -> ElementSnapshot {
    cx.update(|window, cx| {
        window.render_frame(cx);
        window.find_by_label(&label_tab(tab))
    })
}

fn shown_tab(view: &Entity<SettingsView>, cx: &mut VisualTestContext) -> SettingsTab {
    view.read_with(cx, |v, _| v.tab())
}

fn click_tab(ws: &Entity<Workspace>, cx: &mut VisualTestContext, tab: SettingsTab) {
    let center = tab_element(cx, tab).bounds().center();
    cx.simulate_click(center, Modifiers::none());
    settle(ws, cx);
}

#[test]
fn t3_tabs_have_accessible_names() {
    let labels = [SettingsTab::General, SettingsTab::Browser, SettingsTab::Compression, SettingsTab::Appearance].map(label_tab);
    assert_eq!(labels, ["General settings", "Browser settings", "Compression settings", "Appearance settings"]);
}

#[gpui_kit::test]
fn t3_settings_open_on_general_with_four_labelled_tabs_and_the_default_app_row(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let _fake = fake_handler(FINDER, true);
    let (ws, cx) = open(cx, &env);
    keys(&ws, cx, "cmd-,");

    let tabs = cx.update(|window, cx| {
        window.render_frame(cx);
        window.find_all_by_role(Role::Tab).iter().map(|t| (t.label().map(str::to_owned), t.selected())).collect::<Vec<_>>()
    });
    let expected =
        [("General settings", true), ("Browser settings", false), ("Compression settings", false), ("Appearance settings", false)]
            .map(|(l, s)| (Some(l.to_owned()), Some(s)));
    assert_eq!(tabs, expected);
    assert!(cx.update(|window, _| window.try_find("settings-default")).is_some(), "General shows the default-app row");
}

#[gpui_kit::test]
fn t3_clicking_a_tab_switches_and_the_default_app_row_shows_only_on_general(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let fake = fake_handler(FINDER, true);
    let (ws, cx) = open(cx, &env);
    keys(&ws, cx, "cmd-,");
    let view = settings_view(&ws, cx);

    click_tab(&ws, cx, SettingsTab::Compression);
    assert_eq!(shown_tab(&view, cx), SettingsTab::Compression);
    assert_eq!(tab_element(cx, SettingsTab::Compression).selected(), Some(true));
    assert_eq!(tab_element(cx, SettingsTab::General).selected(), Some(false));
    assert!(cx.update(|window, _| window.try_find("settings-default")).is_none());

    click_tab(&ws, cx, SettingsTab::General);
    assert_eq!(shown_tab(&view, cx), SettingsTab::General);
    assert!(cx.update(|window, _| window.try_find("settings-default")).is_some());
    assert!(fake.writes.borrow().is_empty(), "switching tabs never changes the folder handler");
}

#[gpui_kit::test]
fn t3_cmd_digits_switch_from_done_and_arrows_only_inside_the_tab_strip(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let fake = fake_handler(FINDER, true);
    let (ws, cx) = open(cx, &env);
    keys(&ws, cx, "cmd-,");
    let view = settings_view(&ws, cx);

    // Focus starts on Done: arrows keep the tab, Cmd+digits switch it.
    keys(&ws, cx, "right");
    assert_eq!(shown_tab(&view, cx), SettingsTab::General, "Right on Done does not switch tabs");
    keys(&ws, cx, "cmd-3");
    assert_eq!(shown_tab(&view, cx), SettingsTab::Compression);
    keys(&ws, cx, "cmd-4");
    assert_eq!(shown_tab(&view, cx), SettingsTab::Appearance);
    keys(&ws, cx, "cmd-1");
    assert_eq!(shown_tab(&view, cx), SettingsTab::General);

    // In the strip, Left/Right switch (wrapping) and focus follows the selected tab.
    click_tab(&ws, cx, SettingsTab::Browser);
    keys(&ws, cx, "right");
    assert_eq!(shown_tab(&view, cx), SettingsTab::Compression);
    keys(&ws, cx, "right right");
    assert_eq!(shown_tab(&view, cx), SettingsTab::General, "Right wraps past the last tab");
    keys(&ws, cx, "left");
    assert_eq!(shown_tab(&view, cx), SettingsTab::Appearance, "Left wraps past the first tab");
    let focused = tab_element(cx, SettingsTab::Appearance);
    assert_eq!((focused.selected(), focused.focused()), (Some(true), Some(true)));
    assert!(fake.writes.borrow().is_empty());
}

#[gpui_kit::test]
fn t3_cmd_comma_reopens_on_the_tab_used_last(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let _fake = fake_handler(FINDER, true);
    let (ws, cx) = open(cx, &env);
    keys(&ws, cx, "cmd-,");
    keys(&ws, cx, "cmd-2");
    keys(&ws, cx, "enter");
    assert!(!dialog_open(cx), "Return on Done closes Settings");
    // Focus goes back to the browser after the dialog's exit transition.
    cx.executor().advance_clock(Duration::from_secs(1));
    cx.update(|window, cx| window.render_frame(cx));

    keys(&ws, cx, "cmd-,");
    assert!(dialog_open(cx));
    assert_eq!(shown_tab(&settings_view(&ws, cx), cx), SettingsTab::Browser);
}

#[gpui_kit::test]
fn t4_tab_from_done_reaches_the_selected_tab_and_home_end_switch(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let fake = fake_handler(FINDER, true);
    let (ws, cx) = open(cx, &env);
    keys(&ws, cx, "cmd-, cmd-2");
    let view = settings_view(&ws, cx);

    // Done is last in the order; Tab wraps to the dialog's own Close button, then to the tab strip.
    keys(&ws, cx, "tab");
    assert_eq!(cx.update(|window, _| window.find_by_label("Close").focused()), Some(true));
    keys(&ws, cx, "tab");
    let browser = tab_element(cx, SettingsTab::Browser);
    assert_eq!((browser.selected(), browser.focused()), (Some(true), Some(true)), "Tab from Done lands on the selected tab");

    keys(&ws, cx, "end");
    assert_eq!(shown_tab(&view, cx), SettingsTab::Appearance);
    assert_eq!(tab_element(cx, SettingsTab::Appearance).focused(), Some(true));
    keys(&ws, cx, "home");
    assert_eq!(shown_tab(&view, cx), SettingsTab::General);
    assert_eq!(tab_element(cx, SettingsTab::General).focused(), Some(true));
    assert!(fake.writes.borrow().is_empty());
}
