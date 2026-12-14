//! FW-30 saved workspaces: save from the palette, switch back, rename, delete; transfers survive a switch.

use super::harness::{Env, dialog_open, keys, menu_item, open, settle};
use crate::app::actions::{DeleteWorkspace, RenameWorkspace, SaveWorkspace, SwitchWorkspace};
use crate::app::saved_workspace::{SavedWorkspace, load_all, update_all};
use crate::app::state::{Session, ViewMode};
use crate::ui::shell::workspace::Workspace;
use crate::ui_tests::fileops::transfers::wait_state;
use crate::ui_tests::terminal::open_terminal;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{Action, Entity, Modifiers, TestAppContext, VisualTestContext};
use std::path::PathBuf;
use wayfold_core::ops::{TransferMode, TransferState};

fn tabs(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> (Vec<(PathBuf, ViewMode)>, usize) {
    ws.read_with(cx, |w, _| {
        let pane = &w.panes[w.active_pane];
        (pane.tabs.iter().map(|t| (t.location.clone(), t.view)).collect(), pane.active)
    })
}

fn names() -> Vec<String> {
    load_all().into_iter().map(|s| s.name).collect()
}

/// Runs `action`, types `query` into the picker or name field and presses Return.
fn run(ws: &Entity<Workspace>, cx: &mut VisualTestContext, action: impl Action, query: &str) {
    ws.update_in(cx, |w, window, cx| w.focus_browser(window, cx));
    cx.dispatch_action(action);
    assert!(dialog_open(cx), "no dialog opened");
    cx.simulate_input(query);
    keys(ws, cx, "enter");
}

#[gpui_kit::test]
fn fw30_switching_back_restores_the_saved_tabs_and_view_mode(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let sub = env.work().join("sub");
    std::fs::create_dir(&sub).unwrap();
    let (ws, cx) = open(cx, &env);
    keys(&ws, cx, "cmd-1");
    keys(&ws, cx, "cmd-t");
    ws.update(cx, |w, cx| w.navigate(sub.clone(), cx));
    keys(&ws, cx, "cmd-3");
    let saved = tabs(&ws, cx);
    assert_eq!(saved, (vec![(env.work(), ViewMode::Icons), (sub.clone(), ViewMode::Columns)], 1), "precondition");

    keys(&ws, cx, "cmd-k");
    cx.simulate_input("save workspace");
    keys(&ws, cx, "enter");
    cx.simulate_input("Photos");
    keys(&ws, cx, "enter");
    assert!(!dialog_open(cx), "Return did not close the name dialog");
    assert_eq!(names(), ["Photos"]);

    keys(&ws, cx, "cmd-w");
    keys(&ws, cx, "cmd-2");
    assert_eq!(tabs(&ws, cx), (vec![(env.work(), ViewMode::List)], 0), "precondition: the window changed");

    run(&ws, cx, SwitchWorkspace, "pho");
    assert!(!dialog_open(cx), "the picker stayed open");
    assert_eq!(tabs(&ws, cx), saved, "the two tabs, their views and the active tab come back");
    assert_eq!(ws.read_with(cx, |w, _| w.tab().location.clone()), sub);
}

#[gpui_kit::test]
fn fw30_saves_keep_other_windows_changes_and_rename_and_delete_work(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let (ws, cx) = open(cx, &env);
    run(&ws, cx, SaveWorkspace, "Alpha");
    // Another window saves in between: the next save must keep it.
    update_all(|list| list.push(SavedWorkspace { name: "Beta".into(), session: Session::default(), terminal: None })).unwrap();
    run(&ws, cx, SaveWorkspace, "  Gamma  ");
    assert_eq!(names(), ["Alpha", "Beta", "Gamma"], "names are trimmed and Beta stays");

    run(&ws, cx, SaveWorkspace, "Alpha");
    assert_eq!(names(), ["Alpha", "Beta", "Gamma"], "saving under a used name replaces it");
    assert_eq!(status(&ws, cx), "Replaced workspace “Alpha”");

    run(&ws, cx, RenameWorkspace, "alp");
    cx.simulate_input("Beta");
    keys(&ws, cx, "enter");
    assert_eq!(names(), ["Alpha", "Beta", "Gamma"], "a rename onto a used name is refused");
    assert!(ws.read_with(cx, |w, _| w.status.as_ref().is_some_and(|s| s.contains("already exists"))));

    run(&ws, cx, RenameWorkspace, "alp");
    cx.simulate_input("Work");
    keys(&ws, cx, "enter");
    assert_eq!(names(), ["Work", "Beta", "Gamma"]);

    // Another window deletes it while the name dialog is open.
    run(&ws, cx, RenameWorkspace, "bet");
    update_all(|list| list.retain(|s| s.name != "Beta")).unwrap();
    cx.simulate_input("Other");
    keys(&ws, cx, "enter");
    assert_eq!(status(&ws, cx), "Workspace “Beta” no longer exists");
    assert_eq!(names(), ["Work", "Gamma"]);

    run(&ws, cx, DeleteWorkspace, "gam");
    assert_eq!(names(), ["Work"]);
    assert_eq!(status(&ws, cx), "Deleted workspace “Gamma”");
    assert!(!dialog_open(cx));
}

fn status(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> String {
    ws.read_with(cx, |w, _| w.status.as_ref().map(ToString::to_string).unwrap_or_default())
}

#[gpui_kit::test]
fn fw30_a_switch_with_a_running_transfer_asks_first_and_keeps_the_transfer(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let out = env.work().join("out");
    std::fs::create_dir(&out).unwrap();
    std::fs::write(out.join("a.txt"), b"existing").unwrap();
    let (ws, cx) = open(cx, &env);
    run(&ws, cx, SaveWorkspace, "Out");
    ws.update(cx, |w, cx| w.navigate(out.clone(), cx));
    // The name conflict holds the copy until answered.
    let source = env.work().join("a.txt");
    ws.update_in(cx, |w, window, cx| w.start_transfer(TransferMode::Copy, vec![source], out.clone(), window, cx));
    wait_state(&ws, cx, 0, TransferState::WaitingConflict);

    run(&ws, cx, SwitchWorkspace, "out");
    assert!(dialog_open(cx), "no confirm while a transfer runs");
    assert_eq!(ws.read_with(cx, |w, _| w.tab().location.clone()), out, "switched before the confirm");
    cx.update(|window, cx| window.press("enter", cx));
    cx.run_until_parked();

    assert_eq!(ws.read_with(cx, |w, _| w.tab().location.clone()), env.work(), "confirming switches");
    assert_eq!(ws.read_with(cx, |w, _| w.transfers[0].state), TransferState::WaitingConflict, "the transfer still runs");
}

#[gpui_kit::test]
fn fw30_the_terminal_folder_comes_from_the_shell_and_its_visibility_is_restored(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let sub = env.work().join("sub");
    std::fs::create_dir(&sub).unwrap();
    let (ws, _panel, cx) = open_terminal(cx, &env, "Independent");
    ws.update(cx, |w, cx| w.navigate(sub.clone(), cx));
    run(&ws, cx, SaveWorkspace, "Shell");
    let terminal = load_all().remove(0).terminal.expect("terminal saved");
    assert_eq!((terminal.folder, terminal.open), (env.work(), true), "the shell's folder, not the browser's");

    ws.update_in(cx, |w, window, cx| w.toggle_terminal(window, cx));
    run(&ws, cx, SwitchWorkspace, "shell");
    assert!(ws.read_with(cx, |w, _| w.terminal_open), "the terminal shows again");
    assert_eq!(ws.read_with(cx, |w, _| w.tab().location.clone()), sub);
}

/// The title bar switcher's accessible name, which carries the shown workspace name.
fn switcher_label(cx: &mut VisualTestContext) -> Option<String> {
    cx.update(|window, cx| {
        window.render_frame(cx);
        window.find("workspace-switcher").label().map(str::to_owned)
    })
}

fn open_switcher(ws: &Entity<Workspace>, cx: &mut VisualTestContext) {
    cx.update(|window, cx| {
        window.render_frame(cx);
        window.click("workspace-switcher", cx);
    });
    settle(ws, cx);
}

#[gpui_kit::test]
fn rd11_the_switcher_names_the_last_saved_or_switched_workspace_and_switches_from_its_menu(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let (ws, cx) = open(cx, &env);
    assert_eq!(switcher_label(cx).as_deref(), Some("Workspaces"), "nothing saved or switched to in this window");

    run(&ws, cx, SaveWorkspace, "Photos");
    assert_eq!(switcher_label(cx).as_deref(), Some("Workspace Photos"));
    let photos = tabs(&ws, cx);
    keys(&ws, cx, "cmd-t");
    run(&ws, cx, SaveWorkspace, "Music");
    assert_eq!(switcher_label(cx).as_deref(), Some("Workspace Music"));

    open_switcher(&ws, cx);
    assert!(menu_item(cx, "Music").is_some() && menu_item(cx, "Save Workspace…").is_some(), "the saved list, then the commands");
    let item = menu_item(cx, "Photos").expect("Photos is in the menu");
    cx.simulate_click(item.bounds().center(), Modifiers::none());
    settle(&ws, cx);
    assert_eq!(tabs(&ws, cx), photos, "the click switched to Photos");
    assert_eq!(switcher_label(cx).as_deref(), Some("Workspace Photos"));

    run(&ws, cx, RenameWorkspace, "mus");
    cx.simulate_input("Songs");
    keys(&ws, cx, "enter");
    assert_eq!(switcher_label(cx).as_deref(), Some("Workspace Photos"), "renaming another workspace keeps the label");
    run(&ws, cx, RenameWorkspace, "pho");
    cx.simulate_input("Pictures");
    keys(&ws, cx, "enter");
    assert_eq!(switcher_label(cx).as_deref(), Some("Workspace Pictures"), "renaming the current one follows");

    run(&ws, cx, DeleteWorkspace, "son");
    assert_eq!(switcher_label(cx).as_deref(), Some("Workspace Pictures"), "deleting another workspace keeps the label");
    run(&ws, cx, DeleteWorkspace, "pic");
    assert_eq!(switcher_label(cx).as_deref(), Some("Workspaces"), "deleting the current one clears it");
}

#[gpui_kit::test]
fn rd11_opening_the_switcher_forgets_a_name_another_window_renamed_or_deleted(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let (ws, cx) = open(cx, &env);
    run(&ws, cx, SaveWorkspace, "Photos");
    run(&ws, cx, SaveWorkspace, "Music");
    assert_eq!(switcher_label(cx).as_deref(), Some("Workspace Music"));

    open_switcher(&ws, cx);
    assert_eq!(switcher_label(cx).as_deref(), Some("Workspace Music"), "a name that is still saved stays");
    keys(&ws, cx, "escape");

    // Another window renames it: this window learns it only from the file.
    update_all(|list| list.iter_mut().filter(|s| s.name == "Music").for_each(|s| s.name = "Songs".into())).unwrap();
    assert_eq!(switcher_label(cx).as_deref(), Some("Workspace Music"), "precondition: nothing told this window");
    open_switcher(&ws, cx);
    assert_eq!(switcher_label(cx).as_deref(), Some("Workspaces"), "the renamed name is no longer shown");
    assert!(menu_item(cx, "Songs").is_some(), "the menu lists the new name");
}
