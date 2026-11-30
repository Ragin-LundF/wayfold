//! FW-21 flat view: every file below the folder as one list; navigating away stops the worker, the
//! row cap shows a note, and leaving the mode brings back the normal listing.

use super::harness::{Env, keys, names, open, settle, settle_until};
use crate::app::actions::{ToggleFlatView, ToggleHidden};
use crate::ui::fileops::test_size_hold;
use crate::ui::search::TEST_FLAT_VIEW_CAP;
use crate::ui::workspace::Workspace;
use gpui_kit::{Entity, TestAppContext, VisualTestContext};
use std::path::PathBuf;

/// `work/` holds `a.txt`, `.hidden`, `sub/b.txt` and `sub/deep/c.txt`.
fn env() -> Env {
    let env = Env::new(&["a.txt", ".hidden"]);
    std::fs::create_dir_all(env.work().join("sub/deep")).unwrap();
    std::fs::write(env.work().join("sub/b.txt"), b"b").unwrap();
    std::fs::write(env.work().join("sub/deep/c.txt"), b"c").unwrap();
    env
}

fn flat_on(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> bool {
    ws.read_with(cx, |w, _| w.search.flat_view_for(w.tab().id))
}

/// Runs the flat view to its end and returns the listed paths relative to `work/`, sorted.
fn flat_view(ws: &Entity<Workspace>, cx: &mut VisualTestContext, env: &Env) -> Vec<PathBuf> {
    cx.dispatch_action(ToggleFlatView);
    settle_until(ws, cx, "flat view done", |cx| ws.read_with(cx, |w, _| w.search.flat_root.is_some() && !w.search.running));
    let work = env.work();
    let mut paths: Vec<PathBuf> =
        ws.read_with(cx, |w, _| w.search.results.iter().map(|e| e.path.strip_prefix(&work).unwrap().to_path_buf()).collect());
    paths.sort();
    paths
}

#[gpui_kit::test]
fn fw21_flat_view_lists_every_file_and_leaving_restores_the_listing(cx: &mut TestAppContext) {
    let env = env();
    let (ws, cx) = open(cx, &env);
    assert_eq!(names(&ws, cx), ["sub", "a.txt"]);

    let files: Vec<PathBuf> = ["a.txt", "sub/b.txt", "sub/deep/c.txt"].map(PathBuf::from).to_vec();
    assert_eq!(flat_view(&ws, cx, &env), files, "every file, no folders, no hidden file");
    assert_eq!(names(&ws, cx).len(), 3, "the list shows the flat view");

    // The same toggle ends it.
    cx.dispatch_action(ToggleFlatView);
    settle(&ws, cx);
    assert!(!flat_on(&ws, cx));
    assert_eq!(names(&ws, cx), ["sub", "a.txt"]);

    // Escape ends it too; with hidden files shown, the flat view lists them.
    cx.dispatch_action(ToggleHidden);
    let mut with_hidden = files.clone();
    with_hidden.insert(0, PathBuf::from(".hidden"));
    assert_eq!(flat_view(&ws, cx, &env), with_hidden);
    // Hiding hidden files while the flat view is shown rescans without them.
    cx.dispatch_action(ToggleHidden);
    settle_until(&ws, cx, "rescan done", |cx| ws.read_with(cx, |w, _| w.search.flat_root.is_some() && !w.search.running));
    assert_eq!(names(&ws, cx).len(), 3, "the hidden file left the flat view");
    cx.dispatch_action(ToggleHidden);
    settle_until(&ws, cx, "rescan done", |cx| ws.read_with(cx, |w, _| w.search.flat_root.is_some() && !w.search.running));
    assert_eq!(names(&ws, cx).len(), 4);
    keys(&ws, cx, "escape");
    assert!(!flat_on(&ws, cx));
    assert_eq!(names(&ws, cx), ["sub", ".hidden", "a.txt"]);
}

#[gpui_kit::test]
fn fw21_navigating_away_stops_the_flat_view_worker(cx: &mut TestAppContext) {
    let env = env();
    let (ws, cx) = open(cx, &env);
    let _hold = test_size_hold::hold();
    cx.dispatch_action(ToggleFlatView);
    assert!(flat_on(&ws, cx));

    let sub = env.work().join("sub");
    ws.update(cx, |w, cx| w.navigate(sub, cx));
    settle_until(&ws, cx, "worker cancelled", |_| test_size_hold::cancelled() == 1);
    assert!(!flat_on(&ws, cx));
    assert_eq!(names(&ws, cx), ["deep", "b.txt"]);
}

#[gpui_kit::test]
fn fw21_row_cap_stops_the_scan_with_a_note(cx: &mut TestAppContext) {
    let env = env();
    let (ws, cx) = open(cx, &env);
    TEST_FLAT_VIEW_CAP.set(Some(2));
    assert_eq!(flat_view(&ws, cx, &env).len(), 2);
    let note = ws.read_with(cx, |w, _| w.search.note.clone());
    assert!(note.is_some_and(|n| n.contains("result limit reached")), "the limited note is shown");
    TEST_FLAT_VIEW_CAP.set(None);
}
