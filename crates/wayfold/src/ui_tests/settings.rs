//! Spec 09 T5: the Settings dialog's "Default file manager" row. The folder handler is always a fake
//! (R4): test builds cannot reach `platform::set_folder_handler`.

use super::harness::{Env, dialog_open, keys, open, settle};
use crate::ui::settings::{HandlerIo, HandlerRow, LABEL_PENDING, SettingsView, bundle_of, handler_row, use_test_handler_io};
use crate::ui::workspace::Workspace;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{Entity, TestAppContext, VisualTestContext};
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

const FINDER: &str = "/System/Library/CoreServices/Finder.app";
const WAYFOLD: &str = "/Applications/Wayfold.app";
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
    assert_eq!((shown.current.as_str(), shown.button.as_str(), shown.enabled), ("Finder", "Make Wayfold the default", true));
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
    assert_eq!((made.current.as_str(), made.button.as_str(), made.failure), ("Wayfold", "Restore Path Finder", None));

    click_default(&ws, cx);
    wait_for_apply(&ws, cx);
    assert_eq!(fake.writes.borrow().last(), Some(&PathBuf::from(PATH_FINDER)));
    assert_eq!(row(&view, cx).current, "Path Finder");
    assert_eq!(
        ws.read_with(cx, |w, _| w.prefs.previous_folder_handler.clone()),
        Some(PathBuf::from(PATH_FINDER)),
        "Wayfold is never stored"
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
    assert_eq!((failed.current.as_str(), failed.button.as_str(), failed.enabled), ("Finder", "Make Wayfold the default", true));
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
            button: "Make Wayfold the default".into(),
            button_label: "Make Wayfold the default file manager. Folders currently open in Finder.".into(),
            primary: true,
            enabled: true,
            failure: None,
            reason: None,
        }
    );

    let other = handler_row(path(PATH_FINDER), None, false, false, true);
    assert_eq!((other.current.as_str(), other.button.as_str(), other.primary), ("Path Finder", "Make Wayfold the default", true));

    let unknown = handler_row(None, None, false, false, true);
    assert_eq!((unknown.current.as_str(), unknown.button.as_str(), unknown.failure), ("an unknown app", "Make Wayfold the default", None));

    let wayfold = handler_row(path(WAYFOLD), None, false, false, true);
    assert_eq!(
        (wayfold.current.as_str(), wayfold.button.as_str(), wayfold.primary, wayfold.enabled),
        ("Wayfold", "Restore Finder", false, true)
    );
    assert_eq!(handler_row(path(WAYFOLD), path(PATH_FINDER), false, false, true).button, "Restore Path Finder");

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
            "Nothing changed. Folders still open in Path Finder. Wayfold must be in /Applications and opened once. See \"About this setting\" for a Terminal fix."
        )
    );
    assert!(make.enabled, "the same button is enabled again");

    let restore = handler_row(path(WAYFOLD), None, false, true, true);
    assert_eq!(restore.failure.as_deref(), Some("Nothing changed. Folders still open in Wayfold. Use the Terminal line below."));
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
    assert_eq!(bundle_of(Path::new("/Applications/Wayfold.app/Contents/MacOS/wayfold")), Some(PathBuf::from(WAYFOLD)));
    assert_eq!(bundle_of(Path::new("/Users/x/wayfold/target/debug/wayfold")), None);
    assert_eq!(bundle_of(Path::new("/Applications/Wayfold/Contents/MacOS/wayfold")), None);
    assert_eq!(bundle_of(Path::new("/wayfold")), None);
}
