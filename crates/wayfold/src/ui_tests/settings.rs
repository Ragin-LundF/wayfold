//! Spec 09 T5 and R7: the Settings dialog's "Default file manager" row. `NSFileViewer` is always a
//! fake (R4): test builds cannot reach `platform::set_file_viewer`.

mod background;
mod saved_workspaces;
pub(super) mod tabs;

use super::harness;

use super::harness::{Env, dialog_open, keys, open, settle};
use crate::ui::settings::{
    HandlerIo, HandlerRow, SettingsTab, SettingsView, bundle_of, handler_row, label_tab, use_test_handler_io, viewer_name,
};
use crate::ui::shell::workspace::{Prefs, Workspace};
use gpui_kit::test::{ElementSnapshot, TestQueryExt as _, TestWindowExt as _};
use gpui_kit::{Entity, Modifiers, Role, TestAppContext, VisualTestContext};
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

pub(super) const WAYFOLD_ID: &str = "dev.wayfold.Wayfold";
pub(super) const PATH_FINDER_ID: &str = "com.cocoatech.PathFinder-setapp";

/// The fake global domain: the `NSFileViewer` value and every value the dialog wrote (`None`: removed).
pub(super) struct FakeViewer {
    current: Rc<RefCell<Option<String>>>,
    pub(super) writes: Rc<RefCell<Vec<Option<String>>>>,
    /// App lookups so far; they run on the pool, so the count is shared across threads.
    lookups: Arc<AtomicUsize>,
}

/// Installs a fake for this test's thread (each test runs on its own thread, so it ends with the test).
/// `applies` false simulates a write that fails.
pub(super) fn fake_viewer(start: Option<&str>, applies: bool) -> FakeViewer {
    let current = Rc::new(RefCell::new(start.map(str::to_owned)));
    let writes = Rc::new(RefCell::new(vec![]));
    let lookups = Arc::new(AtomicUsize::new(0));
    let (read_from, write_to, log, counted) = (current.clone(), current.clone(), writes.clone(), lookups.clone());
    use_test_handler_io(Some(HandlerIo {
        read: Rc::new(move || read_from.borrow().clone()),
        write: Rc::new(move |id: Option<&str>| {
            log.borrow_mut().push(id.map(str::to_owned));
            if applies {
                *write_to.borrow_mut() = id.map(str::to_owned);
            }
            applies
        }),
        app_path: Arc::new(move |id| {
            counted.fetch_add(1, Ordering::SeqCst);
            app_path(id)
        }),
        own_bundle: Some(PathBuf::from("/Applications/WayFold.app")),
    }));
    FakeViewer { current, writes, lookups }
}

fn app_path(id: &str) -> Option<PathBuf> {
    (id == PATH_FINDER_ID).then(|| PathBuf::from("/Applications/Setapp/Path Finder.app"))
}

fn settings_view(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> Entity<SettingsView> {
    ws.read_with(cx, |w, _| w.dialog_view.as_ref().and_then(|v| v.upgrade()))
        .and_then(|v| v.downcast::<SettingsView>().ok())
        .expect("the dialog shows a SettingsView")
}

/// The row once the app names have arrived from the pool (max 5 s of real time).
fn row(view: &Entity<SettingsView>, cx: &mut VisualTestContext) -> HandlerRow {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        cx.run_until_parked();
        if view.read_with(cx, |v, _| v.app_paths_loaded()) {
            return view.read_with(cx, |v, _| v.current_row());
        }
        assert!(Instant::now() < deadline, "app names did not arrive within 5 s");
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn click_default(ws: &Entity<Workspace>, cx: &mut VisualTestContext) {
    cx.update(|window, cx| window.click("settings-default", cx));
    settle(ws, cx);
}

fn stored_previous(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> Option<String> {
    ws.read_with(cx, |w, _| w.prefs.previous_file_viewer.clone())
}

#[gpui_kit::test]
fn t5_cmd_comma_opens_settings_with_the_current_viewer_and_return_closes_it_without_a_change(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let fake = fake_viewer(None, true);
    let (ws, cx) = open(cx, &env);

    keys(&ws, cx, "cmd-,");

    assert!(dialog_open(cx), "Cmd+, opens Settings");
    let view = settings_view(&ws, cx);
    let shown = row(&view, cx);
    assert_eq!((shown.current.as_str(), shown.button.as_str(), shown.enabled), ("Finder", "Make WayFold the default", true));
    assert!(!cx.update(|window, cx| view.read(cx).action_focused(window)), "focus does not start on the action button");
    assert!(fake.writes.borrow().is_empty(), "opening Settings changes nothing (R4)");

    // Return out of habit closes the dialog; it must never change the setting.
    keys(&ws, cx, "enter");
    assert!(!dialog_open(cx), "Return closes Settings");
    assert!(fake.writes.borrow().is_empty(), "Return changed NSFileViewer");
    assert_eq!(*fake.current.borrow(), None);
}

#[gpui_kit::test]
fn t5_make_default_stores_path_finder_and_restore_writes_it_back(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let fake = fake_viewer(Some(PATH_FINDER_ID), true);
    let (ws, cx) = open(cx, &env);
    keys(&ws, cx, "cmd-,");
    let view = settings_view(&ws, cx);

    click_default(&ws, cx);
    assert_eq!(*fake.writes.borrow(), [Some(WAYFOLD_ID.to_owned())]);
    assert_eq!(stored_previous(&ws, cx).as_deref(), Some(PATH_FINDER_ID));
    let made = row(&view, cx);
    assert_eq!((made.current.as_str(), made.button.as_str(), made.failure), ("WayFold", "Restore Path Finder", None));

    click_default(&ws, cx);
    assert_eq!(fake.writes.borrow().last(), Some(&Some(PATH_FINDER_ID.to_owned())));
    assert_eq!(fake.current.borrow().as_deref(), Some(PATH_FINDER_ID));
    assert_eq!(row(&view, cx).current, "Path Finder");
    assert_eq!(stored_previous(&ws, cx).as_deref(), Some(PATH_FINDER_ID), "WayFold is never stored");
    assert_eq!(fake.lookups.load(Ordering::SeqCst), 1, "Path Finder is looked up once, not per render or click");
}

#[gpui_kit::test]
fn t5_an_unset_viewer_is_restored_to_unset_not_to_finder(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let fake = fake_viewer(None, true);
    let (ws, cx) = open(cx, &env);
    // A value from an earlier make must not survive into this one.
    ws.update(cx, |w, cx| w.update_prefs(cx, |p| p.previous_file_viewer = Some(PATH_FINDER_ID.to_owned())));
    keys(&ws, cx, "cmd-,");
    let view = settings_view(&ws, cx);

    click_default(&ws, cx);
    assert_eq!(stored_previous(&ws, cx), None);
    assert_eq!(row(&view, cx).button, "Restore Finder");

    click_default(&ws, cx);
    assert_eq!(*fake.writes.borrow(), [Some(WAYFOLD_ID.to_owned()), None], "Restore removes the key");
    assert_eq!(*fake.current.borrow(), None);
    assert_eq!(row(&view, cx).current, "Finder");
}

#[gpui_kit::test]
fn t5_a_failed_write_shows_a_short_message_and_opens_the_help(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let fake = fake_viewer(None, false);
    let (ws, cx) = open(cx, &env);
    keys(&ws, cx, "cmd-,");
    let view = settings_view(&ws, cx);

    click_default(&ws, cx);

    let failed = row(&view, cx);
    assert_eq!((failed.current.as_str(), failed.button.as_str(), failed.enabled), ("Finder", "Make WayFold the default", true));
    assert_eq!(failed.failure.as_deref(), Some("Could not change the setting. \"Show in Finder\" still opens Finder."));
    assert!(view.read_with(cx, |v, _| v.help_open()), "the help with the Terminal command opens");
    assert_eq!(*fake.current.borrow(), None);
}

/// Prefs saved before R7 hold a Finder-era app path; it must not block loading and is never restored.
#[test]
fn r7_prefs_with_the_old_previous_folder_handler_load_without_a_previous_viewer() {
    let prefs: Prefs = serde_json::from_str(r#"{"previous_folder_handler":"/Applications/Setapp/Path Finder.app"}"#).unwrap();
    assert_eq!(prefs.previous_file_viewer, None);
}

#[test]
fn t5_viewer_names_unset_is_finder_and_unknown_ids_show_as_is() {
    assert_eq!(viewer_name(None, &app_path), "Finder");
    assert_eq!(viewer_name(Some(PATH_FINDER_ID), &app_path), "Path Finder");
    assert_eq!(viewer_name(Some("DEV.WAYFOLD.WAYFOLD"), &app_path), "WayFold", "bundle ids compare without case");
    assert_eq!(viewer_name(Some("com.example.gone"), &app_path), "com.example.gone");
}

#[test]
fn t5_row_states_map_to_strings_and_buttons() {
    assert_eq!(
        handler_row("Finder".into(), false, "Finder", false, true),
        HandlerRow {
            current: "Finder".into(),
            button: "Make WayFold the default".into(),
            button_label: "Make WayFold the default file manager. \"Show in Finder\" currently opens Finder.".into(),
            primary: true,
            enabled: true,
            failure: None,
            reason: None,
        }
    );
    let wayfold = handler_row("WayFold".into(), true, "Path Finder", false, true);
    assert_eq!(
        (wayfold.current.as_str(), wayfold.button.as_str(), wayfold.primary, wayfold.enabled),
        ("WayFold", "Restore Path Finder", false, true)
    );
    let restore_failed = handler_row("WayFold".into(), true, "Finder", true, true);
    assert_eq!(restore_failed.failure.as_deref(), Some("Could not change the setting. \"Show in Finder\" still opens WayFold."));
}

#[test]
fn t5_outside_an_app_bundle_make_is_disabled_with_a_reason_but_restore_works() {
    let make = handler_row("Finder".into(), false, "Finder", false, false);
    assert!(!make.enabled);
    assert!(make.reason.is_some());

    let restore = handler_row("WayFold".into(), true, "Finder", false, false);
    assert!(restore.enabled);
    assert_eq!(restore.reason, None);
}

#[test]
fn t5_own_bundle_is_found_only_inside_an_app() {
    assert_eq!(bundle_of(Path::new("/Applications/WayFold.app/Contents/MacOS/WayFold")), Some(PathBuf::from("/Applications/WayFold.app")));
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
    let _fake = fake_viewer(None, true);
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
    let fake = fake_viewer(None, true);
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
    let fake = fake_viewer(None, true);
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
    let _fake = fake_viewer(None, true);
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
    let fake = fake_viewer(None, true);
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

#[gpui_kit::test]
fn t3_after_cmd_digit_in_the_strip_arrows_keep_selection_and_focus_on_one_tile(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let _fake = fake_viewer(None, true);
    let (ws, cx) = open(cx, &env);
    keys(&ws, cx, "cmd-,");
    let view = settings_view(&ws, cx);
    let selected_and_focused = |cx: &mut VisualTestContext, tab| {
        let el = tab_element(cx, tab);
        (el.selected(), el.focused())
    };

    // Focus stays on Browser while Cmd+3 selects Compression; Right steps from the focused tile.
    click_tab(&ws, cx, SettingsTab::Browser);
    keys(&ws, cx, "cmd-3");
    assert_eq!(shown_tab(&view, cx), SettingsTab::Compression);
    keys(&ws, cx, "right");
    assert_eq!(shown_tab(&view, cx), SettingsTab::Compression);
    assert_eq!(selected_and_focused(cx, SettingsTab::Compression), (Some(true), Some(true)));

    keys(&ws, cx, "cmd-1 end");
    assert_eq!(shown_tab(&view, cx), SettingsTab::Appearance);
    assert_eq!(selected_and_focused(cx, SettingsTab::Appearance), (Some(true), Some(true)), "End lands on the last tile");
    keys(&ws, cx, "cmd-2 home");
    assert_eq!(shown_tab(&view, cx), SettingsTab::General);
    assert_eq!(selected_and_focused(cx, SettingsTab::General), (Some(true), Some(true)), "Home lands on the first tile");
}
