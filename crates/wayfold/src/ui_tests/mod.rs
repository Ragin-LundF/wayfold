//! Headless UI tests (spec 07). Each test builds an isolated `harness::Env` first.

mod a11y;
mod all_actions;
mod clipboard;
mod connect;
mod context_menus;
mod demo;
mod drop;
mod file_commands;
mod folders_first;
mod harness;
mod keys;
mod navigation;
mod network;
mod pane_resize;
mod preview;
mod preview_footprint;
mod regressions;
mod settings;
mod settings_model;
mod settings_tabs;
mod sidebar;
mod start_folder;
mod tags;
mod terminal;
mod terminal_agent;
mod theme;
mod tools;
mod transfers;
mod trash;
mod windows;

use gpui_kit::TestAppContext;
use harness::{Env, keys, names, open};
use wayfold_core::ops::{self, UndoAction};

#[gpui_kit::test]
fn ut_smoke_workspace_lists_temp_folder_and_cmd_z_undoes(cx: &mut TestAppContext) {
    let env = Env::new(&["b.txt", "a.txt", "c.txt"]);
    let (ws, cx) = open(cx, &env);

    assert_eq!(names(&ws, cx), ["a.txt", "b.txt", "c.txt"]);
    assert_eq!(ws.read_with(cx, |w, _| w.home.clone()), env.root.join("home"));
    assert_eq!(wayfold_core::storage::data_dir(), env.root.join("data"));

    keys(&ws, cx, "cmd-z");
    assert_eq!(ws.read_with(cx, |w, _| w.status.clone()).as_deref(), Some("Nothing to undo"));

    // Precondition for trash tests: the test trash seam keeps items out of the real ~/.Trash.
    let probe = env.root.join("home/probe.txt");
    std::fs::write(&probe, b"x").unwrap();
    let (_, Some(UndoAction::Trashed(items))) = ops::trash(&[probe]) else { panic!("trash returned another undo action") };
    assert!(items[0].trashed.starts_with(env.root.join("data/test-trash")), "trashed to {}", items[0].trashed.display());
}
