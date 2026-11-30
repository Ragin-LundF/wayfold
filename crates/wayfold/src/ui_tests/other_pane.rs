//! FW-02: copy/move the selection to the other pane's folder, after a confirm that names it.
//! FW-03: Tab in the split view's file list switches the pane.

use super::harness::{Env, dialog_open, keys, menu_item, open, settle, settle_until};
use crate::app::actions::{CopyToOtherPane, MoveToOtherPane, ToggleSplit};
use crate::ui::fileops::other_pane_question;
use crate::ui::workspace::Workspace;
use gpui_kit::{Entity, TestAppContext, VisualTestContext};
use std::path::{Path, PathBuf};
use wayfold_core::ops::TransferMode;

/// Split view: pane 1 shows `<root>/out`, pane 0 (active) shows `work` with a.txt and b.txt selected.
fn split_with_selection<'a>(cx: &'a mut TestAppContext, env: &Env) -> (Entity<Workspace>, &'a mut VisualTestContext, PathBuf) {
    let out = env.root.join("out");
    std::fs::create_dir(&out).unwrap();
    let (ws, cx) = open(cx, env);
    cx.dispatch_action(ToggleSplit);
    ws.update_in(cx, |w, window, cx| {
        w.navigate(out.clone(), cx);
        w.activate_pane(0, window, cx);
    });
    settle(&ws, cx);
    keys(&ws, cx, "down shift-down");
    assert_eq!(ws.read_with(cx, |w, _| w.selected_entries().len()), 2);
    (ws, cx, out)
}

fn exist(dir: &Path, names: &[&str]) -> bool {
    names.iter().all(|n| dir.join(n).exists())
}

#[gpui_kit::test]
fn fw02_copy_to_other_pane_asks_then_copies(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt", "b.txt", "c.txt"]);
    let (ws, cx, out) = split_with_selection(cx, &env);

    cx.dispatch_action(CopyToOtherPane);
    assert!(dialog_open(cx), "confirm dialog opened");
    assert!(menu_item(cx, "Copy").is_some(), "OK button says Copy");
    // The alert title is painted text, not in the test snapshot: `other_pane_question` is checked below.
    assert!(!out.join("a.txt").exists(), "nothing copied before confirm");

    keys(&ws, cx, "enter");
    settle_until(&ws, cx, "files copied", |_| exist(&out, &["a.txt", "b.txt"]));
    assert!(exist(&env.work(), &["a.txt", "b.txt"]), "copy keeps the sources");
    assert!(!out.join("c.txt").exists(), "only the selection is copied");
}

#[gpui_kit::test]
fn fw02_move_to_other_pane_moves(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt", "b.txt", "c.txt"]);
    let (ws, cx, out) = split_with_selection(cx, &env);

    cx.dispatch_action(MoveToOtherPane);
    assert!(menu_item(cx, "Move").is_some(), "move confirm opened");
    keys(&ws, cx, "enter");
    settle_until(&ws, cx, "files moved", |_| exist(&out, &["a.txt", "b.txt"]) && !env.work().join("a.txt").exists());
    assert!(!env.work().join("b.txt").exists());
    assert!(env.work().join("c.txt").exists());
}

#[gpui_kit::test]
fn fw02_escape_cancels_the_confirm(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt", "b.txt"]);
    let (ws, cx, out) = split_with_selection(cx, &env);

    cx.dispatch_action(CopyToOtherPane);
    assert!(dialog_open(cx), "confirm dialog opened");
    keys(&ws, cx, "escape");
    assert!(!dialog_open(cx));
    assert!(ws.read_with(cx, |w, _| w.transfers.is_empty()), "no transfer started");
    assert!(!out.join("a.txt").exists());
}

#[gpui_kit::test]
fn fw02_without_split_nothing_happens(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt", "b.txt"]);
    let (ws, cx) = open(cx, &env);
    keys(&ws, cx, "down shift-down");
    assert_eq!(ws.read_with(cx, |w, _| w.selected_entries().len()), 2);

    cx.dispatch_action(CopyToOtherPane);
    settle(&ws, cx);
    assert!(!dialog_open(cx), "no copy dialog without a second pane");
    cx.dispatch_action(MoveToOtherPane);
    settle(&ws, cx);
    assert!(!dialog_open(cx), "no move dialog without a second pane");
    assert!(menu_item(cx, "Copy").is_none() && menu_item(cx, "Move").is_none(), "the labels only come from the confirm");
    assert!(ws.read_with(cx, |w, _| w.transfers.is_empty()));
}

fn status(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> Option<String> {
    ws.read_with(cx, |w, _| w.status.as_ref().map(ToString::to_string))
}

#[gpui_kit::test]
fn fw02_same_folder_in_both_panes_is_refused(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt", "b.txt"]);
    let (ws, cx) = open(cx, &env);
    cx.dispatch_action(ToggleSplit);
    settle(&ws, cx);
    keys(&ws, cx, "down shift-down");
    assert_eq!(ws.read_with(cx, |w, _| w.selected_entries().len()), 2);

    cx.dispatch_action(MoveToOtherPane);
    settle(&ws, cx);
    assert!(!dialog_open(cx), "no move dialog for the same folder");
    assert_eq!(status(&ws, cx).as_deref(), Some("Both panes show this folder"));
    ws.update(cx, |w, _| w.status = None);
    cx.dispatch_action(CopyToOtherPane);
    settle(&ws, cx);
    assert!(!dialog_open(cx), "no copy dialog for the same folder");
    assert_eq!(status(&ws, cx).as_deref(), Some("Both panes show this folder"));
}

#[gpui_kit::test]
fn fw02_folder_into_its_own_subfolder_is_refused(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let sub = env.work().join("x/sub");
    std::fs::create_dir_all(&sub).unwrap();
    let (ws, cx) = open(cx, &env);
    cx.dispatch_action(ToggleSplit);
    ws.update_in(cx, |w, window, cx| {
        w.navigate(sub.clone(), cx);
        w.activate_pane(0, window, cx);
    });
    settle(&ws, cx);
    keys(&ws, cx, "down");
    assert_eq!(ws.read_with(cx, |w, _| w.selected_entries().iter().map(|e| e.path.clone()).collect::<Vec<_>>()), [env.work().join("x")]);

    cx.dispatch_action(MoveToOtherPane);
    settle(&ws, cx);
    assert!(!dialog_open(cx), "no dialog for a folder into itself");
    assert_eq!(status(&ws, cx).as_deref(), Some("A folder can't be put inside itself"));
}

#[test]
fn fw02_question_names_count_and_target_folder() {
    let backup = Path::new("/Users/x/Backup");
    let three = [PathBuf::from("/a"), PathBuf::from("/b"), PathBuf::from("/c")];
    assert_eq!(other_pane_question(TransferMode::Copy, &three, backup), "Copy 3 items to “Backup”?");
    assert_eq!(other_pane_question(TransferMode::Move, &[PathBuf::from("/w/a.txt")], backup), "Move “a.txt” to “Backup”?");
    assert_eq!(other_pane_question(TransferMode::Copy, &three, Path::new("/")), "Copy 3 items to “/”?");
}

fn pane_focused(ws: &Entity<Workspace>, cx: &mut VisualTestContext, ix: usize) -> bool {
    let focus = ws.read_with(cx, |w, _| w.pane_focus[ix].clone());
    cx.update(|window, _| focus.is_focused(window))
}

#[gpui_kit::test]
fn fw03_tab_in_split_view_switches_the_active_pane(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt", "b.txt"]);
    let (ws, cx, _) = split_with_selection(cx, &env);

    keys(&ws, cx, "tab");
    assert_eq!(ws.read_with(cx, |w, _| w.active_pane), 1);
    assert!(pane_focused(&ws, cx, 1), "Tab moves the keyboard focus to the other pane");
    keys(&ws, cx, "tab");
    assert_eq!(ws.read_with(cx, |w, _| w.active_pane), 0);
    assert!(pane_focused(&ws, cx, 0), "Tab again comes back");
}

#[gpui_kit::test]
fn fw03_without_split_tab_still_moves_the_focus_out_of_the_list(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let (ws, cx) = open(cx, &env);
    ws.update_in(cx, |w, window, cx| w.focus_browser(window, cx));
    assert!(pane_focused(&ws, cx, 0));

    keys(&ws, cx, "tab");
    assert_eq!(ws.read_with(cx, |w, _| (w.panes.len(), w.active_pane)), (1, 0), "Tab opens no split");
    assert!(!pane_focused(&ws, cx, 0), "Tab keeps cycling the focus to the next control");
}

#[gpui_kit::test]
fn fw03_tab_in_the_path_field_still_completes_in_split_view(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt", "b.txt"]);
    std::fs::create_dir(env.work().join("sub")).unwrap();
    let (ws, cx, _) = split_with_selection(cx, &env);

    keys(&ws, cx, "cmd-l");
    cx.simulate_input(&format!("{}/su", env.work().display()));
    keys(&ws, cx, "tab");
    let want = format!("{}/sub/", env.work().display());
    settle_until(&ws, cx, "path completed", |cx| ws.read_with(cx, |w, cx| w.path_input.read(cx).value() == want));
    assert_eq!(ws.read_with(cx, |w, _| (w.active_pane, w.path_editing)), (0, true), "Tab stays in the path field");
}
