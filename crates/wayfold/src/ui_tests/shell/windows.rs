//! Spec 10 T13 (R11, R28): "Open in New Window", shared prefs, closing windows and open-URL routing;
//! T17: the app keeps running without windows.

use super::harness::{Env, dialog_open, keys, menu_item, open, right_click_row, settle, settle_until};
use crate::app::actions::{NewWindow, OpenInNewWindow, OpenSettings, SelectAll, TogglePreview};
use crate::app::settings_model::{FolderClick, Settings};
use crate::app::state::Session;
use crate::app::state::ViewMode;
use crate::ui::shell::windows;
use crate::ui::shell::workspace::{Prefs, Start, Workspace};
use crate::ui_tests::fileops::transfers::wait_state;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AnyWindowHandle, AppContext as _, Entity, Modifiers, TestAppContext, VisualTestContext};
use std::cell::Cell;
use std::rc::Rc;
use std::time::{Duration, Instant};
use wayfold_core::ops::{self, TransferEvent, TransferMode, TransferState};
use wayfold_core::store::storage;

/// Window rules as in `main`.
fn init_windows(cx: &mut VisualTestContext) {
    cx.update(|_, cx| windows::init(cx));
}

/// Runs foreground work until `done` holds (max 5 s of real time); works with no window open.
fn wait_for(cx: &mut VisualTestContext, what: &str, done: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !done() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        cx.run_until_parked();
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn main_workspaces(cx: &mut VisualTestContext) -> Vec<Entity<Workspace>> {
    cx.read(windows::main_workspaces)
}

fn window_of(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> AnyWindowHandle {
    ws.read_with(cx, |w, _| w.main_window)
}

fn open_second(cx: &mut VisualTestContext, start: Start) -> Entity<Workspace> {
    let (_, ws) = crate::ui_tests::harness::open_main_window(cx, start);
    ws
}

/// Clicks a window's close button; false when the window stays open.
fn close(cx: &mut VisualTestContext, handle: AnyWindowHandle) -> bool {
    let mut window = VisualTestContext::from_window(handle, cx);
    if !window.simulate_close() {
        return false;
    }
    window.update(|window, _| window.remove_window());
    window.run_until_parked();
    true
}

fn activate(cx: &mut VisualTestContext, handle: AnyWindowHandle) {
    cx.update_window(handle, |_, window, _| window.activate_window()).unwrap();
    cx.run_until_parked();
}

#[gpui_kit::test]
fn t13_open_in_new_window_shares_prefs_and_closing_windows_keeps_the_app(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let photos = env.work().join("photos");
    std::fs::create_dir(&photos).unwrap();
    let (first, cx) = open(cx, &env);
    init_windows(cx);
    cx.update(|_, cx| Settings::update(cx, |s| s.folder_click = FolderClick::NewWindow));

    right_click_row(&first, cx, "photos");
    assert!(menu_item(cx, "Open in New Tab").is_none(), "one extra item, as the setting picks (R9)");
    let item = menu_item(cx, "Open in New Window").expect("folders get the new-window item");
    cx.simulate_click(item.bounds().center(), Modifiers::none());
    settle(&first, cx);
    let workspaces = main_workspaces(cx);
    assert_eq!(workspaces.len(), 2, "a second main window opened");
    let second = workspaces[1].clone();
    settle(&second, cx);
    assert_eq!(second.read_with(cx, |w, _| (w.panes.len(), w.pane().tabs.len(), w.tab().location.clone())), (1, 1, photos.clone()));
    assert!(!second.read_with(cx, |w, _| w.is_primary()));
    assert_eq!(first.read_with(cx, |w, _| w.pane().tabs.len()), 1, "the first window keeps its tabs");

    // A favorite added in window 1 survives window 2 saving its prefs (recents) afterwards.
    first.update(cx, |w, cx| w.add_favorite(cx));
    let home = env.root.join("home");
    second.update(cx, |w, cx| w.navigate(home.clone(), cx));
    settle_until(&second, cx, "prefs saved by window 2", |_| storage::load::<Prefs>("prefs").recents.first() == Some(&home));
    assert!(storage::load::<Prefs>("prefs").favorites.contains(&photos), "window 2 kept window 1's favorite");
    assert!(first.read_with(cx, |w, _| w.prefs.recents.first() == Some(&home)), "window 1 sees window 2's recents");

    let second_window = window_of(&second, cx);
    assert!(close(cx, second_window));
    assert_eq!(main_workspaces(cx), std::slice::from_ref(&first), "closing window 2 keeps the app");

    let first_window = window_of(&first, cx);
    assert!(close(cx, first_window));
    assert!(main_workspaces(cx).is_empty(), "closing the last main window leaves the app running (T17)");
}

#[gpui_kit::test]
fn t13_when_the_primary_window_closes_the_next_one_saves_the_session(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let photos = env.work().join("photos");
    std::fs::create_dir(&photos).unwrap();
    let (first, cx) = open(cx, &env);
    init_windows(cx);
    let second = open_second(cx, Start::Folder(photos.clone()));
    settle(&second, cx);

    let (first_window, second_window) = (window_of(&first, cx), window_of(&second, cx));
    let mut cx = VisualTestContext::from_window(second_window, cx);
    let cx = &mut cx;
    assert!(close(cx, first_window));
    assert!(second.read_with(cx, |w, _| w.is_primary()), "window 2 took over");
    settle_until(&second, cx, "session of window 2 saved", |_| {
        storage::load::<Session>("session").panes.first().is_some_and(|p| p.tabs.len() == 1 && p.tabs[0].location == photos)
    });
}

#[gpui_kit::test]
fn t13_open_urls_go_to_the_active_or_last_active_main_window(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let (first, cx) = open(cx, &env);
    let second = open_second(cx, Start::Folder(env.work()));
    settle(&second, cx);
    let (first_window, second_window) = (window_of(&first, cx), window_of(&second, cx));
    let target = |cx: &mut VisualTestContext| cx.read(windows::target_workspace);

    activate(cx, second_window);
    assert_eq!(target(cx), Some(second.clone()), "the active window");
    VisualTestContext::from_window(second_window, cx).deactivate_window();
    assert_eq!(cx.read(|cx| cx.active_window()), None, "the app is inactive");
    assert_eq!(target(cx), Some(second.clone()), "the last active window, not the first");

    activate(cx, first_window);
    assert_eq!(target(cx), Some(first.clone()));

    // A preview panel of window 1 that becomes active maps to window 1.
    first.update(cx, |w, _| w.prefs.preview_window = true);
    cx.dispatch_action(TogglePreview);
    settle(&first, cx);
    let panel = first.read_with(cx, |w, _| w.preview_window).expect("the panel window is open");
    activate(cx, second_window);
    activate(cx, panel);
    assert_eq!(target(cx), Some(first.clone()));
}

#[gpui_kit::test]
fn t13_a_window_with_running_transfers_asks_before_closing(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let out = env.work().join("out");
    std::fs::create_dir(&out).unwrap();
    std::fs::write(out.join("a.txt"), b"existing").unwrap();
    let (ws, cx) = open(cx, &env);
    // The name conflict holds the copy until answered.
    let source = env.work().join("a.txt");
    ws.update_in(cx, |w, window, cx| w.start_transfer(TransferMode::Copy, vec![source], out, window, cx));
    wait_state(&ws, cx, 0, TransferState::WaitingConflict);
    let handle = window_of(&ws, cx);

    assert!(!close(cx, handle), "the window stays open while a transfer runs");
    assert!(dialog_open(cx));
    cx.update(|window, cx| window.press("enter", cx));
    cx.run_until_parked();
    assert!(!cx.read(|cx| cx.windows().contains(&handle)), "confirming closes the window");
}

fn bounds_origin(cx: &mut VisualTestContext, handle: AnyWindowHandle) -> gpui_kit::Point<gpui_kit::Pixels> {
    cx.update_window(handle, |_, window, _| window.bounds().origin).unwrap()
}

fn transfer_state(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> TransferState {
    ws.read_with(cx, |w, _| w.transfers[0].state)
}

/// A copy of a 1 MiB file that stays `Running` for seconds.
pub(in crate::ui_tests) fn start_slow_copy(env: &Env, ws: &Entity<Workspace>, cx: &mut VisualTestContext) {
    let source = env.work().join("big.bin");
    std::fs::write(&source, vec![7u8; 1 << 20]).unwrap();
    let out = env.work().join("out");
    std::fs::create_dir(&out).unwrap();
    ops::slow_test_transfers(true);
    ws.update_in(cx, |w, window, cx| w.start_transfer(TransferMode::Copy, vec![source], out, window, cx));
    ops::slow_test_transfers(false);
    wait_state(ws, cx, 0, TransferState::Running);
}

#[gpui_kit::test]
fn t13_confirming_close_cancels_running_transfers_and_cancel_keeps_them(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let (ws, cx) = open(cx, &env);
    start_slow_copy(&env, &ws, cx);
    let events = ws.read_with(cx, |w, _| w.transfers[0].handle.events.clone());
    let handle = window_of(&ws, cx);

    assert!(!close(cx, handle));
    assert!(!close(cx, handle), "a second close click while the alert shows");
    cx.update(|window, cx| window.press("escape", cx));
    cx.run_until_parked();
    assert!(!dialog_open(cx), "one Escape closes the only alert");
    assert!(cx.read(|cx| cx.windows().contains(&handle)), "Cancel keeps the window");
    assert_eq!(transfer_state(&ws, cx), TransferState::Running, "and the transfer");

    assert!(!close(cx, handle));
    cx.update(|window, cx| window.press("enter", cx));
    assert!(!cx.read(|cx| cx.windows().contains(&handle)), "confirming closes the window");
    // The window's event task ends with the window: read the worker's events here, without
    // running the executor, so that task cannot take them first.
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        match events.try_recv() {
            Ok(TransferEvent::State(TransferState::Cancelled)) => break,
            Ok(_) => {}
            Err(_) => {
                assert!(Instant::now() < deadline, "the transfer was not cancelled within 5 s");
                std::thread::sleep(Duration::from_millis(2));
            }
        }
    }
}

/// What quitting runs (`init` registers it with `on_app_quit`). Driving a real quit is not
/// possible here: the test platform crashes when it shuts down with open Workspace windows.
#[gpui_kit::test]
fn t13_the_quit_save_writes_a_pending_prefs_change_and_the_session(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let (ws, cx) = open(cx, &env);
    ws.update(cx, |w, cx| {
        w.resize_side_preview(500., 1200., cx);
        w.tab_mut().view = ViewMode::Icons;
    });
    cx.run_until_parked();
    assert_ne!(storage::load::<Prefs>("prefs").preview_width, 500., "the debounced save has not run");

    cx.read(windows::save_now);
    assert_eq!(storage::load::<Prefs>("prefs").preview_width, 500., "written at once, on this thread");
    assert_eq!(storage::load::<Session>("session").panes[0].tabs[0].view, ViewMode::Icons);
}

#[gpui_kit::test]
fn t13_closing_a_window_writes_its_pending_prefs_save(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let (first, cx) = open(cx, &env);
    let second = open_second(cx, Start::Folder(env.work()));
    settle(&second, cx);
    second.update(cx, |w, cx| w.resize_side_preview(480., 1200., cx));
    let second_window = window_of(&second, cx);
    drop(second);
    assert!(close(cx, second_window));
    settle_until(&first, cx, "pending prefs written", |_| storage::load::<Prefs>("prefs").preview_width == 480.);
}

#[gpui_kit::test]
fn t13_saves_without_a_prefs_change_do_not_redraw_other_windows(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let (first, cx) = open(cx, &env);
    let second = open_second(cx, Start::Folder(env.work()));
    settle(&second, cx);
    let redraws = Rc::new(Cell::new(0));
    let counter = redraws.clone();
    let _observer = cx.update(|_, cx| cx.observe(&second, move |_, _| counter.set(counter.get() + 1)));

    first.update(cx, |w, cx| w.save_session(cx));
    cx.run_until_parked();
    assert_eq!(redraws.get(), 0, "same prefs: window 2 is left alone");
    first.update(cx, |w, cx| w.update_prefs(cx, |p| p.show_extensions = !p.show_extensions));
    cx.run_until_parked();
    assert!(redraws.get() > 0, "changed prefs reach window 2");
}

#[gpui_kit::test]
fn t13_new_windows_cascade_and_many_folders_ask_first(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    for i in 0..11 {
        std::fs::create_dir(env.work().join(format!("d{i:02}"))).unwrap();
    }
    let (first, cx) = open(cx, &env);
    let second = open_second(cx, Start::Folder(env.work()));
    let third = open_second(cx, Start::Folder(env.work()));
    let (second_window, third_window) = (window_of(&second, cx), window_of(&third, cx));
    let (a, b) = (bounds_origin(cx, second_window), bounds_origin(cx, third_window));
    assert_eq!(b - a, gpui_kit::point(gpui_kit::px(22.), gpui_kit::px(22.)), "each new window opens offset");

    cx.dispatch_action(SelectAll);
    cx.dispatch_action(OpenInNewWindow);
    settle(&first, cx);
    assert!(dialog_open(cx), "11 folders ask first");
    assert_eq!(main_workspaces(cx).len(), 3, "nothing opened yet");
    cx.update(|window, cx| window.press("enter", cx));
    settle(&first, cx);
    assert_eq!(main_workspaces(cx).len(), 14, "confirming opens all 11");
}

#[gpui_kit::test]
fn t13_cmd_w_on_the_last_tab_closes_the_window_and_asks_while_transfers_run(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let (ws, cx) = open(cx, &env);
    init_windows(cx);
    start_slow_copy(&env, &ws, cx);
    let handle = window_of(&ws, cx);

    keys(&ws, cx, "cmd-w");
    assert!(dialog_open(cx), "Cmd+W asks like the close button");
    cx.update(|window, cx| window.press("escape", cx));
    cx.run_until_parked();
    assert!(cx.read(|cx| cx.windows().contains(&handle)));
    assert!(!dialog_open(cx));

    ws.update(cx, |w, _| w.cancel_transfers());
    wait_state(&ws, cx, 0, TransferState::Cancelled);
    cx.simulate_keystrokes("cmd-w");
    cx.run_until_parked();
    assert!(!cx.read(|cx| cx.windows().contains(&handle)), "the window closed");
    assert!(main_workspaces(cx).is_empty(), "it was the last one; the app keeps running (T17)");
}

#[gpui_kit::test]
fn t13_cmd_n_opens_a_secondary_window_at_the_current_folder(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let (first, cx) = open(cx, &env);
    init_windows(cx);
    keys(&first, cx, "cmd-n");
    let workspaces = main_workspaces(cx);
    assert_eq!(workspaces.len(), 2, "exactly one new window");
    let second = workspaces[1].clone();
    settle(&second, cx);
    assert_eq!(second.read_with(cx, |w, _| (w.is_primary(), w.tab().location.clone())), (false, env.work()));
}

#[gpui_kit::test]
fn t17_new_window_from_the_menu_while_a_dialog_has_focus_opens_one_secondary_window(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let (first, cx) = open(cx, &env);
    init_windows(cx);
    cx.dispatch_action(OpenSettings);
    settle(&first, cx);
    assert!(dialog_open(cx));

    // The dialog layer is not under the Workspace, so only the app-level handler sees the action.
    cx.dispatch_action(NewWindow);
    settle(&first, cx);
    let workspaces = main_workspaces(cx);
    assert_eq!(workspaces.len(), 2, "exactly one new window");
    let second = workspaces[1].clone();
    settle(&second, cx);
    assert_eq!(second.read_with(cx, |w, _| (w.is_primary(), w.tab().location.clone())), (false, env.work()));
    assert!(first.read_with(cx, |w, _| w.is_primary()), "the first window stays the only primary one");
}

#[gpui_kit::test]
fn t13_the_last_active_window_becomes_primary(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let (first, cx) = open(cx, &env);
    init_windows(cx);
    let second = open_second(cx, Start::Folder(env.work()));
    let third = open_second(cx, Start::Folder(env.work()));
    settle(&third, cx);
    let third_window = window_of(&third, cx);
    activate(cx, third_window);

    let first_window = window_of(&first, cx);
    let mut cx = VisualTestContext::from_window(third_window, cx);
    let cx = &mut cx;
    assert!(close(cx, first_window));
    assert!(third.read_with(cx, |w, _| w.is_primary()), "the last active window took over");
    assert!(!second.read_with(cx, |w, _| w.is_primary()));
}

/// Closes the only main window; `ws` is dropped first so its release (the pending-save flush) runs.
fn close_last(cx: &mut VisualTestContext, ws: Entity<Workspace>) {
    let handle = window_of(&ws, cx);
    drop(ws);
    assert!(close(cx, handle));
    assert!(main_workspaces(cx).is_empty());
}

#[gpui_kit::test]
fn t17_after_the_last_window_closed_new_window_opens_a_restored_primary_window(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let photos = env.work().join("photos");
    std::fs::create_dir(&photos).unwrap();
    let (ws, cx) = open(cx, &env);
    init_windows(cx);
    ws.update(cx, |w, cx| w.navigate(photos.clone(), cx));
    settle(&ws, cx);
    ws.update(cx, |w, cx| w.resize_side_preview(480., 1200., cx));
    close_last(cx, ws);
    wait_for(cx, "prefs and session saved on close", || {
        let session = storage::load::<Session>("session");
        storage::load::<Prefs>("prefs").preview_width == 480. && session.panes.first().is_some_and(|p| p.tabs[0].location == photos)
    });

    // No window is active now, so the action reaches the app-level handler, as Cmd+N from the menu does.
    (**cx).update(|cx| cx.dispatch_action(&NewWindow));
    cx.run_until_parked();
    let workspaces = main_workspaces(cx);
    assert_eq!(workspaces.len(), 1, "New Window opened a main window");
    let ws = workspaces[0].clone();
    settle(&ws, cx);
    assert_eq!(ws.read_with(cx, |w, _| (w.is_primary(), w.tab().location.clone(), w.prefs.preview_width)), (true, photos, 480.));

    let home = env.root.join("home");
    ws.update(cx, |w, cx| w.navigate(home.clone(), cx));
    settle_until(&ws, cx, "the new primary window saves the session", |_| {
        storage::load::<Session>("session").panes.first().is_some_and(|p| p.tabs[p.active].location == home)
    });
}

#[gpui_kit::test]
fn t17_reopening_right_after_the_last_close_restores_the_newest_prefs_and_session(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let photos = env.work().join("photos");
    std::fs::create_dir(&photos).unwrap();
    let (ws, cx) = open(cx, &env);
    init_windows(cx);
    ws.update(cx, |w, cx| w.navigate(photos.clone(), cx));
    settle(&ws, cx);
    // Neither change is on disk yet: the view is not saved by itself, the preview width is debounced.
    ws.update(cx, |w, cx| {
        w.tab_mut().view = ViewMode::Icons;
        w.resize_side_preview(480., 1200., cx);
    });
    close_last(cx, ws);

    // No wait for a disk write: the reopened window must not read older files.
    (**cx).update(windows::reopen);
    cx.run_until_parked();
    let ws = main_workspaces(cx)[0].clone();
    settle(&ws, cx);
    assert_eq!(ws.read_with(cx, |w, _| (w.tab().location.clone(), w.tab().view, w.prefs.preview_width)), (photos, ViewMode::Icons, 480.));
}

#[gpui_kit::test]
fn t17_an_open_url_with_no_window_opens_one_at_the_folder(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let photos = env.work().join("photos");
    std::fs::create_dir(&photos).unwrap();
    let (ws, cx) = open(cx, &env);
    init_windows(cx);
    close_last(cx, ws);

    let opened = (**cx).update(|cx| windows::open_paths(vec![photos.clone()], cx));
    cx.foreground_executor.block_test(opened).unwrap();
    let workspaces = main_workspaces(cx);
    assert_eq!(workspaces.len(), 1, "a window opened for the folder");
    let ws = workspaces[0].clone();
    settle(&ws, cx);
    assert_eq!(ws.read_with(cx, |w, _| (w.is_primary(), w.tab().location.clone())), (true, photos));

    (**cx).update(windows::reopen);
    cx.run_until_parked();
    assert_eq!(main_workspaces(cx).len(), 1, "a Dock click with a main window open adds none");
}
