//! T-370 NW-83: Cmd+Z after a copy trashes unchanged copies (test trash seam); after a move to another
//! volume (forced with the `EXDEV` seam) a reverse transfer runs through the queue; changed items stay,
//! and neither the reverse transfer nor its Retry records a redo.

use super::harness::{Env, dialog_open, keys, names, open, settle_until};
use super::transfers::{click, wait_state};
use crate::ui::browser::clipboard::{ClipMode, FileClipboard};
use crate::ui::shell::undo_toast::toast_text;
use crate::ui::shell::workspace::Workspace;
use gpui_kit::{Entity, TestAppContext, VisualTestContext};
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use wayfold_core::ops::{TransferMode, TransferState, UndoAction};

/// Moves started while this lives take the copy path for their first item, as across volumes.
struct CrossVolume;

impl CrossVolume {
    fn on() -> Self {
        wayfold_core::ops::test_exdev_once(true);
        Self
    }
}

impl Drop for CrossVolume {
    fn drop(&mut self) {
        wayfold_core::ops::test_exdev_once(false);
    }
}

/// `work/` holds `files`, `out/` is empty and shown.
fn env_with_out<'a>(cx: &'a mut TestAppContext, files: &[&str]) -> (Env, PathBuf, Entity<Workspace>, &'a mut VisualTestContext) {
    let env = Env::new(files);
    let out = env.work().join("out");
    std::fs::create_dir(&out).unwrap();
    let (ws, vcx) = open(cx, &env);
    (env, out, ws, vcx)
}

fn paste(ws: &Entity<Workspace>, cx: &mut VisualTestContext, mode: ClipMode, sources: &[PathBuf], into: &Path) {
    let sources = sources.iter().cloned().collect();
    // Set directly: Copy/Cut would also write the real system pasteboard.
    ws.update(cx, |w, cx| {
        w.clipboard = Some(FileClipboard { mode, sources, revision: 1, pasteboard_change: None });
        w.navigate(into.to_path_buf(), cx);
    });
    keys(ws, cx, "cmd-v");
    wait_state(ws, cx, 0, TransferState::Completed);
}

fn status(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> String {
    ws.read_with(cx, |w, _| w.status.as_deref().unwrap_or_default().to_owned())
}

fn stack(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> Vec<UndoAction> {
    ws.read_with(cx, |w, _| w.undo_stack.clone())
}

fn trashed(env: &Env) -> usize {
    std::fs::read_dir(env.root.join("data/test-trash")).map_or(0, |dir| dir.count())
}

#[gpui_kit::test]
fn paste_then_cmd_z_trashes_the_unchanged_copies(cx: &mut TestAppContext) {
    let (env, out, ws, cx) = env_with_out(cx, &["a.txt", "b.txt"]);
    paste(&ws, cx, ClipMode::Copy, &[env.work().join("a.txt"), env.work().join("b.txt")], &out);
    assert_eq!(names(&ws, cx), ["a.txt", "b.txt"]);
    assert_eq!(stack(&ws, cx).iter().map(toast_text).collect::<Vec<_>>(), ["2 items copied"]);
    assert_eq!(status(&ws, cx), "2 items finished", "an undoable transfer gives no hint");

    keys(&ws, cx, "cmd-z");
    settle_until(&ws, cx, "the copies leave the listing", |cx| names(&ws, cx).is_empty());
    assert_eq!(trashed(&env), 2, "the copies are in the (test) Trash");
    assert!(env.work().join("a.txt").exists() && env.work().join("b.txt").exists(), "the originals stay");
}

#[gpui_kit::test]
fn undo_of_a_copy_refreshes_its_folder_while_another_is_shown(cx: &mut TestAppContext) {
    let (env, out, ws, cx) = env_with_out(cx, &["a.txt"]);
    paste(&ws, cx, ClipMode::Copy, &[env.work().join("a.txt")], &out);
    ws.update(cx, |w, cx| w.navigate(env.work(), cx));
    settle_until(&ws, cx, "work listed", |cx| names(&ws, cx).len() == 2);

    keys(&ws, cx, "cmd-z");
    let out_names = |cx: &mut VisualTestContext| ws.read_with(cx, |w, _| w.cache.get(&out).filter(|l| !l.loading).map(|l| l.entries.len()));
    settle_until(&ws, cx, "out listed again without the copy", |cx| out_names(cx) == Some(0));
}

#[gpui_kit::test]
fn undo_refuses_a_copy_edited_after_the_paste(cx: &mut TestAppContext) {
    let (env, out, ws, cx) = env_with_out(cx, &["a.txt"]);
    paste(&ws, cx, ClipMode::Copy, &[env.work().join("a.txt")], &out);
    std::fs::write(out.join("a.txt"), b"edited").unwrap();

    keys(&ws, cx, "cmd-z");
    settle_until(&ws, cx, "the refusal", |cx| status(&ws, cx).contains("changed or removed since it was copied"));
    assert_eq!(std::fs::read(out.join("a.txt")).unwrap(), b"edited", "the edited copy stays");
    assert_eq!(trashed(&env), 0);
}

#[gpui_kit::test]
fn duplicating_two_items_is_one_undo_step(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt", "b.txt"]);
    let (ws, cx) = open(cx, &env);
    keys(&ws, cx, "cmd-a");
    keys(&ws, cx, "cmd-d");
    wait_state(&ws, cx, 0, TransferState::Completed);
    settle_until(&ws, cx, "both duplicates", |cx| names(&ws, cx).len() == 4);
    assert_eq!(ws.read_with(cx, |w, _| w.transfers.len()), 1, "one transfer for the folder");
    assert_eq!(stack(&ws, cx).iter().map(toast_text).collect::<Vec<_>>(), ["2 items copied"]);

    keys(&ws, cx, "cmd-z");
    settle_until(&ws, cx, "the duplicates leave", |cx| names(&ws, cx) == ["a.txt", "b.txt"]);
}

#[gpui_kit::test]
fn duplicating_search_results_from_several_folders_gives_one_undo_step_per_folder(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    std::fs::create_dir(env.work().join("sub")).unwrap();
    std::fs::write(env.work().join("sub/b.txt"), b"b").unwrap();
    let (ws, cx) = open(cx, &env);
    ws.update(cx, |w, cx| {
        w.search.scope = crate::ui::browser::search::Scope::Recursive;
        crate::ui::browser::search::run_search(w, "txt".into(), cx);
    });
    settle_until(&ws, cx, "search done", |cx| ws.read_with(cx, |w, _| w.search.results.len() == 2 && !w.search.running));
    keys(&ws, cx, "cmd-a");
    keys(&ws, cx, "cmd-d");
    wait_state(&ws, cx, 0, TransferState::Completed);
    wait_state(&ws, cx, 1, TransferState::Completed);

    assert!(env.work().join("a copy.txt").exists() && env.work().join("sub/b copy.txt").exists());
    assert_eq!(stack(&ws, cx).iter().map(toast_text).collect::<Vec<_>>(), ["1 item copied", "1 item copied"]);
}

#[gpui_kit::test]
fn undo_of_a_move_to_another_volume_moves_it_back_through_the_queue(cx: &mut TestAppContext) {
    let _cross = CrossVolume::on();
    let (env, out, ws, cx) = env_with_out(cx, &["a.txt"]);
    let (original, moved) = (env.work().join("a.txt"), out.join("a.txt"));
    paste(&ws, cx, ClipMode::Cut, std::slice::from_ref(&original), &out);
    assert!(moved.exists() && !original.exists());
    assert!(matches!(stack(&ws, cx).as_slice(), [UndoAction::MovedAcross(_)]), "{:?}", stack(&ws, cx));

    keys(&ws, cx, "cmd-z");
    settle_until(&ws, cx, "the reverse transfer", |cx| ws.read_with(cx, |w, _| w.transfers.len()) == 2);
    let (mode, dest) = ws.read_with(cx, |w, _| (w.transfers[1].mode, w.transfers[1].dest.clone()));
    assert_eq!((mode, dest), (TransferMode::Move, env.work()));
    wait_state(&ws, cx, 1, TransferState::Completed);

    assert!(original.exists() && !moved.exists(), "the item is back");
    assert!(stack(&ws, cx).is_empty(), "the reverse move records no redo step");
}

#[gpui_kit::test]
fn moving_back_onto_a_taken_name_asks_in_the_conflict_dialog(cx: &mut TestAppContext) {
    let _cross = CrossVolume::on();
    let (env, out, ws, cx) = env_with_out(cx, &["a.txt"]);
    let original = env.work().join("a.txt");
    paste(&ws, cx, ClipMode::Cut, std::slice::from_ref(&original), &out);
    std::fs::write(&original, b"new").unwrap();

    keys(&ws, cx, "cmd-z");
    settle_until(&ws, cx, "the reverse transfer", |cx| ws.read_with(cx, |w, _| w.transfers.len()) == 2);
    wait_state(&ws, cx, 1, TransferState::WaitingConflict);
    assert!(dialog_open(cx), "the clash is asked, not overwritten");
    click(&ws, cx, "skip");
    wait_state(&ws, cx, 1, TransferState::Completed);

    assert_eq!(std::fs::read(&original).unwrap(), b"new", "the new item is kept");
    assert!(out.join("a.txt").exists(), "the skipped item stays where it was moved");
}

#[gpui_kit::test]
fn a_move_with_renames_and_copies_gives_one_step_per_kind(cx: &mut TestAppContext) {
    let _cross = CrossVolume::on();
    let (env, out, ws, cx) = env_with_out(cx, &["a.txt", "b.txt"]);
    paste(&ws, cx, ClipMode::Cut, &[env.work().join("a.txt"), env.work().join("b.txt")], &out);
    let steps = stack(&ws, cx);
    assert!(matches!(steps.as_slice(), [UndoAction::Renamed(_), UndoAction::MovedAcross(_)]), "{steps:?}");
    assert_eq!(steps.iter().map(toast_text).collect::<Vec<_>>(), ["1 item moved", "1 item moved"]);

    keys(&ws, cx, "cmd-z");
    wait_state(&ws, cx, 1, TransferState::Completed);
    assert_eq!(std::fs::read_dir(&out).unwrap().count(), 1, "the first Cmd+Z moves back only the copied item");
    keys(&ws, cx, "cmd-z");
    settle_until(&ws, cx, "the renamed item is back", |cx| names(&ws, cx).is_empty());
    assert!(env.work().join("a.txt").exists() && env.work().join("b.txt").exists());
}

#[gpui_kit::test]
fn replace_and_merge_record_nothing_and_say_so(cx: &mut TestAppContext) {
    let (env, out, ws, cx) = env_with_out(cx, &["a.txt"]);
    std::fs::write(out.join("a.txt"), b"existing").unwrap();
    std::fs::create_dir_all(env.work().join("f")).unwrap();
    std::fs::create_dir_all(out.join("f")).unwrap();
    std::fs::write(env.work().join("f/own.txt"), b"u").unwrap();

    for (ix, (source, answer)) in [("a.txt", "replace"), ("f", "merge")].into_iter().enumerate() {
        let sources = [env.work().join(source)].into_iter().collect();
        ws.update(cx, |w, _| w.clipboard = Some(FileClipboard { mode: ClipMode::Copy, sources, revision: 1, pasteboard_change: None }));
        ws.update(cx, |w, cx| w.navigate(out.clone(), cx));
        keys(&ws, cx, "cmd-v");
        wait_state(&ws, cx, ix, TransferState::WaitingConflict);
        click(&ws, cx, answer);
        wait_state(&ws, cx, ix, TransferState::Completed);
        assert_eq!(status(&ws, cx), format!("{source} finished; it can't be undone"));
    }
    assert!(stack(&ws, cx).is_empty(), "{:?}", stack(&ws, cx));
    assert!(out.join("f/own.txt").exists());
}

#[gpui_kit::test]
fn undo_moves_back_the_unchanged_item_and_keeps_saying_which_one_stayed(cx: &mut TestAppContext) {
    let _cross = CrossVolume::on();
    let (env, out, ws, cx) = env_with_out(cx, &["a.txt", "b.txt"]);
    // The seam sends only a transfer's first item across, so two pastes become one step of two items.
    paste(&ws, cx, ClipMode::Cut, &[env.work().join("a.txt")], &out);
    paste(&ws, cx, ClipMode::Cut, &[env.work().join("b.txt")], &out);
    wait_state(&ws, cx, 1, TransferState::Completed);
    ws.update(cx, |w, _| {
        let items = w.undo_stack.drain(..).flat_map(|step| match step {
            UndoAction::MovedAcross(items) => items,
            other => panic!("{other:?}"),
        });
        let step = UndoAction::MovedAcross(items.collect());
        w.undo_stack.push(step);
    });
    let replaced = out.join("b.txt");
    std::fs::remove_file(&replaced).unwrap();
    std::fs::write(&replaced, b"replaced").unwrap();

    keys(&ws, cx, "cmd-z");
    wait_state(&ws, cx, 2, TransferState::Completed);
    assert!(env.work().join("a.txt").exists() && !out.join("a.txt").exists(), "the unchanged item is back");
    assert_eq!(std::fs::read(&replaced).unwrap(), b"replaced", "the replaced item stays at the target");
    assert!(!env.work().join("b.txt").exists());
    let refusal = format!("1 failed: {}: changed or removed since it was moved", replaced.display());
    assert_eq!(status(&ws, cx), format!("a.txt finished; {refusal}"), "the reverse transfer's message keeps the refusal");
}

#[gpui_kit::test]
fn retrying_a_failed_move_back_records_no_redo(cx: &mut TestAppContext) {
    let _cross = CrossVolume::on();
    let (env, out, ws, cx) = env_with_out(cx, &["a.txt"]);
    let original = env.work().join("a.txt");
    paste(&ws, cx, ClipMode::Cut, std::slice::from_ref(&original), &out);
    let set_mode = |mode| std::fs::set_permissions(env.work(), std::fs::Permissions::from_mode(mode)).unwrap();
    set_mode(0o555);
    if std::fs::write(env.work().join("probe"), b"x").is_ok() {
        set_mode(0o755);
        eprintln!("skipped: running as root");
        return;
    }

    keys(&ws, cx, "cmd-z");
    // Make the folder writable again before asserting, so a failure here cannot leave it locked.
    settle_until(&ws, cx, "the move back ends", |cx| ws.read_with(cx, |w, _| w.transfers.get(1).is_some_and(|t| t.state.is_final())));
    set_mode(0o755);
    let (state, id) = ws.read_with(cx, |w, _| (w.transfers[1].state, w.transfers[1].id.clone()));
    assert_eq!(state, TransferState::Failed);
    // As if the undo had refused another item of the step: the retry's message keeps saying so.
    ws.update(cx, |w, _| w.transfers[1].undo_refusals = Some("1 failed: b.txt".into()));

    ws.update_in(cx, |w, window, cx| w.retry_transfer(&id, window, cx));
    wait_state(&ws, cx, 2, TransferState::Completed);
    assert!(original.exists() && !out.join("a.txt").exists(), "the retry moved it back");
    assert_eq!(status(&ws, cx), "a.txt finished; 1 failed: b.txt");
    assert!(stack(&ws, cx).is_empty(), "the retried move back records no redo step: {:?}", stack(&ws, cx));
}
