//! UI-level P0 acceptance (spec 07 C): clipboard marks U23, create/rename/duplicate U24, batch
//! rename U25 and the tools dialogs U26. T-383: New Folder/File ask for the name before creating.

use super::fda::status;
use super::harness::{Env, dialog_open, keys, name_problem, names, open, settle, settle_until};
use super::transfers::wait_state;
use crate::app::actions::{AnalyzeDiskUsage, ClearClipboard, CompareFolders, CreateArchive};
use crate::ui::batch_rename::BatchRenameView;
use crate::ui::clipboard::ClipMode;
use crate::ui::workspace::Workspace;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AnyView, Entity, TestAppContext, VisualTestContext};
use std::path::{Path, PathBuf};
use wayfold_core::ops::{RenameProblem, TransferState};

fn mark(ws: &Entity<Workspace>, cx: &mut VisualTestContext, path: &Path) -> Option<ClipMode> {
    ws.read_with(cx, |w, _| w.clip_mode_for(path))
}

fn selected(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> Vec<PathBuf> {
    ws.read_with(cx, |w, _| w.selected_entries().into_iter().map(|e| e.path).collect())
}

fn click(ws: &Entity<Workspace>, cx: &mut VisualTestContext, id: &'static str) {
    cx.update(|window, cx| window.click(id, cx));
    settle(ws, cx);
}

/// A closed dialog hands focus back only after its exit transition, which runs on the test clock.
pub(super) fn finish_dialog_exit(cx: &mut VisualTestContext) {
    cx.executor().advance_clock(std::time::Duration::from_secs(1));
    cx.update(|window, cx| window.render_frame(cx));
    cx.run_until_parked();
}

fn disk_names(dir: &Path) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
    v.sort();
    v
}

#[gpui_kit::test]
fn u23_copy_and_cut_mark_rows_and_clear_or_an_external_copy_unmarks_them(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt", "b.txt"]);
    let (a, b) = (env.work().join("a.txt"), env.work().join("b.txt"));
    let (ws, cx) = open(cx, &env);

    keys(&ws, cx, "down cmd-c");
    assert_eq!((mark(&ws, cx, &a), mark(&ws, cx, &b)), (Some(ClipMode::Copy), None));
    keys(&ws, cx, "cmd-x");
    assert_eq!(mark(&ws, cx, &a), Some(ClipMode::Cut));
    cx.dispatch_action(ClearClipboard);
    assert_eq!(mark(&ws, cx, &a), None);

    // Another app copying replaces the (test) pasteboard; the next frame reconciles the marks.
    keys(&ws, cx, "cmd-c");
    wayfold_core::platform::clipboard::write_file_urls(std::slice::from_ref(&b));
    cx.update(|window, cx| window.render_frame(cx));
    assert_eq!((mark(&ws, cx, &a), mark(&ws, cx, &b)), (None, None), "an external copy left our marks");

    keys(&ws, cx, "cmd-x");
    assert_eq!(mark(&ws, cx, &a), Some(ClipMode::Cut));
    let sub = env.work().join("sub");
    std::fs::create_dir(&sub).unwrap();
    ws.update(cx, |w, cx| w.navigate(sub.clone(), cx));
    keys(&ws, cx, "cmd-v");
    wait_state(&ws, cx, 0, TransferState::Completed);
    assert!(sub.join("a.txt").exists(), "the cut file was not moved");
    assert_eq!(mark(&ws, cx, &a), None, "the paste left the cut mark");
}

#[gpui_kit::test]
fn u24_new_folder_and_file_ask_for_the_name_then_create_and_select_it_and_duplicate_adds_a_copy(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let work = env.work();
    let (ws, cx) = open(cx, &env);

    keys(&ws, cx, "cmd-shift-n");
    assert!(dialog_open(cx), "New Folder asks for the name");
    keys(&ws, cx, "enter");
    settle_until(&ws, cx, "untitled folder created", |cx| names(&ws, cx).contains(&"untitled folder".to_string()));
    assert_eq!(selected(&ws, cx), [work.join("untitled folder")]);
    assert!(!dialog_open(cx), "Return closed the dialog");

    // The default name is taken now: the next free one, and the status says so.
    finish_dialog_exit(cx);
    keys(&ws, cx, "cmd-shift-n");
    keys(&ws, cx, "enter");
    settle_until(&ws, cx, "untitled folder 2 created", |cx| names(&ws, cx).contains(&"untitled folder 2".to_string()));
    assert_eq!(selected(&ws, cx), [work.join("untitled folder 2")]);
    assert_eq!(status(&ws, cx), "“untitled folder” already exists, so it is named “untitled folder 2”");

    // New File preselects the stem: typing keeps the extension.
    finish_dialog_exit(cx);
    keys(&ws, cx, "cmd-alt-n");
    cx.simulate_input("notes");
    keys(&ws, cx, "enter");
    settle_until(&ws, cx, "notes.txt created", |cx| names(&ws, cx).contains(&"notes.txt".to_string()));
    assert_eq!(selected(&ws, cx), [work.join("notes.txt")]);

    finish_dialog_exit(cx);
    keys(&ws, cx, "home");
    assert_eq!(selected(&ws, cx), [work.join("untitled folder")]);
    keys(&ws, cx, "end cmd-d");
    settle_until(&ws, cx, "duplicate listed", |cx| names(&ws, cx).len() == 5);
    assert_eq!(disk_names(&work), ["a.txt", "notes copy.txt", "notes.txt", "untitled folder", "untitled folder 2"]);
}

#[gpui_kit::test]
fn t383_a_cancelled_new_folder_or_file_creates_nothing(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let work = env.work();
    let (ws, cx) = open(cx, &env);

    keys(&ws, cx, "cmd-shift-n");
    assert!(dialog_open(cx), "precondition: the New Folder dialog is open");
    cx.simulate_input("never made");
    keys(&ws, cx, "escape");
    assert!(!dialog_open(cx), "Escape closed the dialog");

    finish_dialog_exit(cx);
    keys(&ws, cx, "cmd-alt-n");
    assert!(dialog_open(cx), "precondition: the New File dialog is open");
    click(&ws, cx, "cancel");
    assert!(!dialog_open(cx), "Cancel closed the dialog");

    assert_eq!(disk_names(&work), ["a.txt"], "nothing on disk");
    assert_eq!(names(&ws, cx), ["a.txt"], "no new row");
    assert!(ws.read_with(cx, |w, _| w.undo_stack.is_empty()), "no undo step");
}

#[gpui_kit::test]
fn t383_return_creates_the_typed_name_and_cmd_z_removes_it(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let work = env.work();
    let (ws, cx) = open(cx, &env);

    keys(&ws, cx, "cmd-shift-n");
    cx.simulate_input("Projects");
    keys(&ws, cx, "enter");
    settle_until(&ws, cx, "Projects created", |cx| names(&ws, cx).contains(&"Projects".to_string()));
    assert!(work.join("Projects").is_dir());
    assert_eq!(selected(&ws, cx), [work.join("Projects")]);
    assert_eq!(status(&ws, cx), "", "a free name needs no note");

    finish_dialog_exit(cx);
    keys(&ws, cx, "cmd-z");
    settle_until(&ws, cx, "the undo removed Projects", |_| !work.join("Projects").exists());
    assert_eq!(disk_names(&work), ["a.txt"]);
}

#[gpui_kit::test]
fn t383_an_invalid_name_is_refused_and_keeps_the_dialog_open(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let work = env.work();
    let (ws, cx) = open(cx, &env);

    keys(&ws, cx, "cmd-shift-n");
    assert_eq!(name_problem(cx), None, "no note before a name is refused");
    keys(&ws, cx, "cmd-a backspace enter");
    assert!(dialog_open(cx), "an empty name is refused");
    assert_eq!(name_problem(cx).as_deref(), Some("Enter a name"));
    for (name, why) in
        [("a/b", "A name can’t contain “/”"), (".", "“.” and “..” can’t be used as names"), ("..", "“.” and “..” can’t be used as names")]
    {
        keys(&ws, cx, "cmd-a");
        cx.simulate_input(name);
        keys(&ws, cx, "enter");
        assert!(dialog_open(cx), "{name:?} is refused");
        assert_eq!(name_problem(cx).as_deref(), Some(why), "{name:?}");
    }
    // The Create button refuses like Return; editing the name takes the note away.
    click(&ws, cx, "ok");
    assert_eq!((dialog_open(cx), name_problem(cx).is_some()), (true, true), "Create keeps the dialog and the note");
    cx.simulate_input("x");
    settle(&ws, cx);
    assert_eq!(name_problem(cx), None, "an edit clears the note");
    assert_eq!(disk_names(&work), ["a.txt"]);
    assert!(ws.read_with(cx, |w, _| w.undo_stack.is_empty()), "no undo step");

    // The same dialog still takes a valid name, so the refusals above were the names, not a dead field.
    keys(&ws, cx, "cmd-a");
    cx.simulate_input("ok");
    keys(&ws, cx, "enter");
    settle_until(&ws, cx, "ok created", |_| work.join("ok").is_dir());

    // Rename shares the dialog: ".." is refused there too.
    finish_dialog_exit(cx);
    ws.update(cx, |w, _| w.tab_mut().select_only(&work.join("a.txt")));
    keys(&ws, cx, "enter");
    assert!(dialog_open(cx), "precondition: the Rename dialog is open");
    keys(&ws, cx, "cmd-a");
    cx.simulate_input("..");
    keys(&ws, cx, "enter");
    assert!(dialog_open(cx), "\"..\" is refused for Rename");
    assert_eq!(name_problem(cx).as_deref(), Some("“.” and “..” can’t be used as names"), "Rename shows the note too");
    assert_eq!(disk_names(&work), ["a.txt", "ok"]);
}

#[gpui_kit::test]
fn u24_rename_onto_an_existing_name_reports_it_and_overwrites_nothing(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt", "b.txt"]);
    std::fs::write(env.work().join("b.txt"), b"keep").unwrap();
    let (ws, cx) = open(cx, &env);

    keys(&ws, cx, "down enter");
    assert!(dialog_open(cx), "Rename dialog did not open");
    cx.simulate_input("b");
    keys(&ws, cx, "enter");
    let status = |cx: &mut VisualTestContext| ws.read_with(cx, |w, _| w.status.clone().unwrap_or_default().to_string());
    settle_until(&ws, cx, "rename failure reported", |cx| status(cx).contains("failed"));

    assert_eq!(names(&ws, cx), ["a.txt", "b.txt"]);
    assert_eq!(std::fs::read(env.work().join("b.txt")).unwrap(), b"keep");
}

/// The view of the dialog the last tool or Batch Rename action opened, while it is still alive.
fn dialog_view(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> Option<AnyView> {
    ws.read_with(cx, |w, _| w.dialog_view.as_ref().and_then(|v| v.upgrade()))
}

fn planned(view: &Entity<BatchRenameView>, cx: &mut VisualTestContext) -> Vec<(String, Option<RenameProblem>)> {
    view.read_with(cx, |v, _| v.rows().iter().map(|r| (r.after.file_name().unwrap().to_string_lossy().into_owned(), r.problem)).collect())
}

#[gpui_kit::test]
fn u25_batch_rename_previews_blocks_a_collision_applies_and_undoes(cx: &mut TestAppContext) {
    let env = Env::new(&["a1.txt", "a2.txt", "b1.txt"]);
    let (ws, cx) = open(cx, &env);
    keys(&ws, cx, "down shift-down cmd-shift-r");
    assert!(dialog_open(cx), "Batch Rename did not open for the selection");
    let view = dialog_view(&ws, cx).and_then(|v| v.downcast::<BatchRenameView>().ok()).expect("the dialog shows a BatchRenameView");

    view.update_in(cx, |v, window, cx| v.set_find_replace("a", "b", window, cx));
    settle_until(&ws, cx, "collision planned", |cx| planned(&view, cx).first().is_some_and(|r| r.0 == "b1.txt"));
    assert_eq!(planned(&view, cx), [("b1.txt".into(), Some(RenameProblem::Exists)), ("b2.txt".into(), None)]);
    assert_eq!(cx.update(|window, _| window.find("apply").disabled()), Some(true), "Apply is enabled despite a collision");

    view.update_in(cx, |v, window, cx| v.set_find_replace("a", "c", window, cx));
    settle_until(&ws, cx, "clean plan", |cx| planned(&view, cx) == [("c1.txt".into(), None), ("c2.txt".into(), None)]);
    click(&ws, cx, "apply");
    settle_until(&ws, cx, "renamed", |cx| names(&ws, cx) == ["b1.txt", "c1.txt", "c2.txt"]);
    assert!(!dialog_open(cx), "Apply did not close the dialog");

    keys(&ws, cx, "cmd-z");
    settle_until(&ws, cx, "rename undone", |cx| names(&ws, cx) == ["a1.txt", "a2.txt", "b1.txt"]);
}

#[gpui_kit::test]
fn rd25_find_ignores_case_until_match_case_is_ticked_by_keyboard(cx: &mut TestAppContext) {
    let env = Env::new(&["IMG_1.jpg", "img_2.jpg"]);
    let (ws, cx) = open(cx, &env);
    keys(&ws, cx, "down shift-down cmd-shift-r");
    let view = dialog_view(&ws, cx).and_then(|v| v.downcast::<BatchRenameView>().ok()).expect("the dialog shows a BatchRenameView");
    view.update_in(cx, |v, window, cx| v.set_find_replace("IMG", "pic", window, cx));
    settle_until(&ws, cx, "both names planned", |cx| planned(&view, cx) == [("pic_1.jpg".into(), None), ("pic_2.jpg".into(), None)]);

    let match_case = cx.update(|window, _| window.find("match-case"));
    assert_eq!((match_case.label(), match_case.checked()), (Some("Match case"), Some(false)), "off by default, with its name");
    for _ in 0..10 {
        if cx.update(|window, _| window.find("match-case").focused()) == Some(true) {
            break;
        }
        cx.update(|window, cx| window.press("tab", cx));
    }
    assert_eq!(cx.update(|window, _| window.find("match-case").focused()), Some(true), "Tab reaches Match case");
    cx.update(|window, cx| window.press("space", cx));
    settle_until(&ws, cx, "only the same case planned", |cx| {
        planned(&view, cx) == [("pic_1.jpg".into(), None), ("img_2.jpg".into(), None)]
    });
    assert_eq!(cx.update(|window, _| window.find("match-case").checked()), Some(true));
}

#[gpui_kit::test]
fn u26_tool_dialogs_open_on_their_action_and_close_without_touching_disk(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let (ws, cx) = open(cx, &env);
    keys(&ws, cx, "down");

    cx.dispatch_action(CompareFolders);
    assert!(dialog_open(cx), "Compare did not open");
    click(&ws, cx, "cmp-close");
    assert!(!dialog_open(cx), "Compare did not close");

    // The scan starts with the dialog; closing it drops the view and its cancel guard.
    cx.dispatch_action(AnalyzeDiskUsage);
    assert!(dialog_open(cx), "Disk usage did not open");
    let scan_view = dialog_view(&ws, cx).expect("the dialog shows a view").downgrade();
    click(&ws, cx, "du-close");
    assert!(!dialog_open(cx), "Disk usage did not close");
    assert!(scan_view.upgrade().is_none(), "closing Disk usage kept its view, so the scan keeps running");

    cx.dispatch_action(CreateArchive);
    assert!(dialog_open(cx), "Create Archive did not open for the selection");
    click(&ws, cx, "arc-cancel");
    assert!(!dialog_open(cx), "Create Archive did not close");

    assert_eq!(disk_names(&env.work()), ["a.txt"]);
}

#[gpui_kit::test]
fn make_alias_on_two_items_undoes_both_with_one_cmd_z(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt", "b.txt"]);
    let (ws, cx) = open(cx, &env);
    keys(&ws, cx, "down shift-down cmd-ctrl-a");
    settle_until(&ws, cx, "two aliases with plain names", |cx| names(&ws, cx) == ["a.txt", "a.txt alias", "b.txt", "b.txt alias"]);

    keys(&ws, cx, "cmd-z");
    settle_until(&ws, cx, "both aliases removed", |cx| names(&ws, cx) == ["a.txt", "b.txt"]);
}
