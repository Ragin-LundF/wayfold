//! Headless UI tests (spec 07). Each test builds an isolated `harness::Env` first.

mod a11y;
mod about;
mod admin;
mod agent_changes;
mod agent_watch;
mod all_actions;
mod all_sizes;
mod checksum;
mod clipboard;
mod connect;
mod context_menus;
mod custom_background;
mod demo;
mod dialogs;
mod disk_usage_inline;
mod drop;
mod duplicates;
mod enter_scroll;
mod fda;
mod file_commands;
mod file_groups;
mod file_rows;
mod filmstrip;
mod folder_history;
mod folder_watch;
mod folders_first;
mod footer;
mod frame_pin;
mod git_status;
mod harness;
mod key_badges;
mod key_preset;
mod keyboard_menu;
mod keymap;
mod keys;
mod modes;
mod move_to;
mod navigation;
mod network;
mod open_with;
mod other_pane;
mod overview;
mod palette_search;
mod pane_footer;
mod pane_resize;
mod permissions;
mod pockets;
mod preview;
mod preview_footprint;
mod preview_info;
mod recent_changes;
mod regressions;
mod saved_workspaces;
mod select_pattern;
mod selection_bar;
mod settings;
mod settings_model;
mod settings_tabs;
mod sftp_browsing;
mod sftp_connect;
mod shelf;
mod shortcuts;
mod sidebar;
mod stack;
mod stack_sheet;
mod start_folder;
mod tab_strip;
mod tags;
mod terminal;
mod terminal_agent;
mod theme;
mod title_bar;
mod tools;
mod transfer_undo;
mod transfers;
mod trash;
mod tree;
mod view_menu;
mod view_switcher;
mod welcome;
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
