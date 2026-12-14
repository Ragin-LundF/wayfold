//! FW-19: ⌘⇧M moves (Return) or copies (⌥Return) the selection to a visited folder picked by frecency.
//! RD-13: "Copy to…" opens the same dialog with Copy on Return and Move on ⌥Return.

use super::harness::{Env, dialog_open, keys, open, settle_until};
use crate::app::actions::CopyTo;
use crate::ui::fileops::move_to::{confirm_line, dialog_title};
use crate::ui::shell::workspace::Workspace;
use gpui_kit::{Entity, TestAppContext, VisualTestContext};
use std::path::{Path, PathBuf};
use wayfold_core::ops::TransferMode;
use wayfold_core::store::frecency::Frecency;

/// `work` with a.txt and b.txt selected, after visiting `<root>/<name>` for each of `folders`, `visits` times each.
fn visited<'a>(
    cx: &'a mut TestAppContext,
    env: &Env,
    folders: &[(&str, usize)],
) -> (Entity<Workspace>, &'a mut VisualTestContext, Vec<PathBuf>) {
    let dirs: Vec<PathBuf> = folders.iter().map(|(name, _)| env.root.join(name)).collect();
    dirs.iter().for_each(|d| std::fs::create_dir(d).unwrap());
    let (ws, cx) = open(cx, env);
    for (dir, (_, visits)) in dirs.iter().zip(folders) {
        for _ in 0..*visits {
            // Navigating to the folder already shown counts no visit: step out in between.
            ws.update(cx, |w, cx| w.navigate(dir.clone(), cx));
            ws.update(cx, |w, cx| w.navigate(env.work(), cx));
        }
    }
    super::harness::settle(&ws, cx);
    keys(&ws, cx, "down shift-down");
    assert_eq!(ws.read_with(cx, |w, _| w.selected_entries().len()), 2);
    (ws, cx, dirs)
}

fn exist(dir: &Path, names: &[&str]) -> bool {
    names.iter().all(|n| dir.join(n).exists())
}

#[gpui_kit::test]
fn fw19_typing_filters_and_return_moves_the_selection_to_the_top_hit(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt", "b.txt", "c.txt"]);
    let (ws, cx, dirs) = visited(cx, &env, &[("zebra-dest", 1), ("often-used", 3)]);

    keys(&ws, cx, "cmd-shift-m");
    assert!(dialog_open(cx), "dialog did not open");
    cx.simulate_input("zbrdst");
    keys(&ws, cx, "enter");

    assert!(!dialog_open(cx), "dialog still open");
    settle_until(&ws, cx, "files moved", |_| exist(&dirs[0], &["a.txt", "b.txt"]) && !env.work().join("a.txt").exists());
    assert!(!env.work().join("b.txt").exists());
    assert!(env.work().join("c.txt").exists(), "only the selection moves");
}

#[gpui_kit::test]
fn fw19_option_return_copies_to_the_highest_ranked_folder_without_a_query(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt", "b.txt", "c.txt"]);
    // Visited last, the rare folder is more recent: the visit count must still win.
    let (ws, cx, dirs) = visited(cx, &env, &[("often-dest", 3), ("rare-dest", 1)]);

    keys(&ws, cx, "cmd-shift-m");
    keys(&ws, cx, "alt-enter");

    assert!(!dialog_open(cx), "dialog still open");
    settle_until(&ws, cx, "files copied", |_| exist(&dirs[0], &["a.txt", "b.txt"]));
    assert!(exist(&env.work(), &["a.txt", "b.txt"]), "copy keeps the sources");
    assert!(!dirs[1].join("a.txt").exists(), "the lower-ranked folder got nothing");
}

#[gpui_kit::test]
fn fw19_escape_cancels(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt", "b.txt", "c.txt"]);
    let (ws, cx, dirs) = visited(cx, &env, &[("zebra-dest", 1)]);

    keys(&ws, cx, "cmd-shift-m");
    cx.simulate_input("zbr");
    // The first Escape clears the query, the second closes the dialog.
    keys(&ws, cx, "escape escape");

    assert!(!dialog_open(cx), "dialog still open");
    assert!(ws.read_with(cx, |w, _| w.transfers.is_empty()), "no transfer started");
    assert!(!dirs[0].join("a.txt").exists());
}

#[gpui_kit::test]
fn fw19_the_current_folder_is_no_target(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt", "b.txt", "c.txt"]);
    // `work` itself was visited most (opening + returning), so it would lead without the filter.
    let (ws, cx, dirs) = visited(cx, &env, &[("only-dest", 1)]);

    keys(&ws, cx, "cmd-shift-m");
    keys(&ws, cx, "enter");

    assert!(!dialog_open(cx), "dialog still open");
    settle_until(&ws, cx, "files moved", |_| exist(&dirs[0], &["a.txt", "b.txt"]));
}

#[gpui_kit::test]
fn fw19_a_selected_folder_and_folders_inside_it_are_no_targets(cx: &mut TestAppContext) {
    let env = Env::new(&["z.txt"]);
    let (folder, inner, dest) = (env.work().join("box"), env.work().join("box/inner"), env.root.join("plain-dest"));
    std::fs::create_dir_all(&inner).unwrap();
    std::fs::create_dir(&dest).unwrap();
    let (ws, cx) = open(cx, &env);
    // The selected folder and its child are visited most: they would lead without the filter.
    for (dir, visits) in [(&dest, 1), (&folder, 3), (&inner, 3)] {
        for _ in 0..visits {
            ws.update(cx, |w, cx| w.navigate(dir.clone(), cx));
            ws.update(cx, |w, cx| w.navigate(env.work(), cx));
        }
    }
    super::harness::settle(&ws, cx);
    // Coming back from `inner` selects `box`, the child on the way.
    assert_eq!(
        ws.read_with(cx, |w, _| w.selected_entries().into_iter().map(|e| e.path).collect::<Vec<_>>()),
        std::slice::from_ref(&folder)
    );

    keys(&ws, cx, "cmd-shift-m");
    keys(&ws, cx, "enter");

    assert!(!dialog_open(cx), "dialog still open");
    settle_until(&ws, cx, "folder moved", |_| dest.join("box/inner").is_dir() && !folder.exists());
}

#[test]
fn fw19_confirm_line_names_what_goes_where_and_both_keys() {
    let two = [PathBuf::from("/w/a.txt"), PathBuf::from("/w/b.txt")];
    let dest = Path::new("/x/Backup");
    assert_eq!(confirm_line(&two, Some(dest), TransferMode::Move), "2 items → “Backup”  ·  ↩ Move  ⌥↩ Copy");
    assert_eq!(confirm_line(&two[..1], Some(dest), TransferMode::Move), "“a.txt” → “Backup”  ·  ↩ Move  ⌥↩ Copy");
    assert_eq!(confirm_line(&two, None, TransferMode::Move), "No visited folder matches");
}

#[test]
fn rd13_copy_mode_names_copy_first_in_the_title_and_the_keys() {
    let two = [PathBuf::from("/w/a.txt"), PathBuf::from("/w/b.txt")];
    assert_eq!(confirm_line(&two, Some(Path::new("/x/Backup")), TransferMode::Copy), "2 items → “Backup”  ·  ↩ Copy  ⌥↩ Move");
    assert_eq!(dialog_title(TransferMode::Copy, &two), "Copy 2 items to…");
    assert_eq!(dialog_title(TransferMode::Move, &two[..1]), "Move “a.txt” to…");
}

#[gpui_kit::test]
fn rd13_copy_to_return_copies_and_keeps_the_sources(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt", "b.txt", "c.txt"]);
    let (ws, cx, dirs) = visited(cx, &env, &[("copy-dest", 1)]);

    cx.dispatch_action(CopyTo);
    assert!(dialog_open(cx), "dialog did not open");
    keys(&ws, cx, "enter");

    assert!(!dialog_open(cx), "dialog still open");
    settle_until(&ws, cx, "files copied", |_| exist(&dirs[0], &["a.txt", "b.txt"]));
    assert!(exist(&env.work(), &["a.txt", "b.txt"]), "copy keeps the sources");
}

#[gpui_kit::test]
fn rd13_copy_to_option_return_moves(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt", "b.txt", "c.txt"]);
    let (ws, cx, dirs) = visited(cx, &env, &[("move-dest", 1)]);

    cx.dispatch_action(CopyTo);
    keys(&ws, cx, "alt-enter");

    assert!(!dialog_open(cx), "dialog still open");
    settle_until(&ws, cx, "files moved", |_| exist(&dirs[0], &["a.txt", "b.txt"]) && !env.work().join("a.txt").exists());
    assert!(!env.work().join("b.txt").exists());
    assert!(env.work().join("c.txt").exists(), "only the selection moves");
}

#[gpui_kit::test]
fn fw19_a_picked_folder_that_is_gone_is_forgotten_with_a_notice(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt", "b.txt", "c.txt"]);
    let (ws, cx, dirs) = visited(cx, &env, &[("gone-dest", 1)]);
    std::fs::remove_dir(&dirs[0]).unwrap();

    keys(&ws, cx, "cmd-shift-m");
    cx.simulate_input("gonedst");
    keys(&ws, cx, "enter");

    assert!(ws.read_with(cx, |w, _| w.transfers.is_empty()), "no transfer started");
    assert!(exist(&env.work(), &["a.txt", "b.txt"]));
    let status = ws.read_with(cx, |w, _| w.status.clone().unwrap_or_default().to_string());
    assert_eq!(status, format!("Not found: {}", dirs[0].display()));
    settle_until(&ws, cx, "forgotten folder written", |_| Frecency::load().ranked("gone-dest").is_empty());
}
