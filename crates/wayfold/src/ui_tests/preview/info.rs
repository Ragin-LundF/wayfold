//! FW-22: the preview's Info section follows the selection.

use super::harness::{Env, keys, open, settle_until};
use crate::app::actions::TogglePreview;
use crate::ui::fileops::SizeState;
use crate::ui::preview::{info_details, kind_and_size, permissions_text, selection_summary};
use crate::ui::shell::workspace::Workspace;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{Entity, VisualTestContext};
use std::os::unix::fs::PermissionsExt as _;

fn details(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> Vec<String> {
    ws.read_with(cx, |w, _| {
        let e = w.focused_entry().expect("an entry is selected");
        info_details(w, &e).iter().map(|(label, value)| format!("{label} {value}")).collect()
    })
}

fn kind_line(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> String {
    ws.read_with(cx, |w, _| kind_and_size(w, &w.focused_entry().expect("an entry is selected")).to_string())
}

fn summary(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> Option<String> {
    ws.read_with(cx, |w, _| selection_summary(w).map(|s| s.to_string()))
}

fn info_painted(cx: &mut VisualTestContext, id: &'static str) -> bool {
    cx.update(|window, cx| window.render_frame(cx));
    cx.debug_bounds(id).is_some()
}

#[gpui_kit::test]
fn selecting_a_file_shows_its_size_dates_and_permissions(cx: &mut gpui_kit::TestAppContext) {
    let env = Env::new(&["notes.txt"]);
    std::fs::set_permissions(env.work().join("notes.txt"), std::fs::Permissions::from_mode(0o640)).unwrap();
    let (ws, cx) = open(cx, &env);
    cx.dispatch_action(TogglePreview);
    keys(&ws, cx, "down");
    settle_until(&ws, cx, "permissions read", |cx| details(&ws, cx).iter().any(|l| l.starts_with("Created ")));

    let lines = details(&ws, cx);
    assert_eq!(kind_line(&ws, cx), "Text · 1 B · 1 byte");
    assert!(lines[0].starts_with("Modified 2"), "modified date shown: {lines:?}");
    assert!(lines.contains(&"Permissions rw-r-----".to_string()), "permissions shown: {lines:?}");
    assert!(info_painted(cx, "preview-info"));
    assert_eq!(summary(&ws, cx), None, "one item has no multi-selection summary");
}

#[test]
fn special_bits_take_the_execute_spot_like_ls() {
    let shown = [0o4755, 0o2750, 0o1777, 0o7644].map(permissions_text);
    assert_eq!(shown, ["rwsr-xr-x", "rwxr-s---", "rwxrwxrwt", "rwSr-Sr-T"]);
}

#[gpui_kit::test]
fn two_selected_files_show_their_count_and_total_size(cx: &mut gpui_kit::TestAppContext) {
    let env = Env::new(&["a.txt", "b.txt", "c.txt"]);
    let (ws, cx) = open(cx, &env);
    cx.dispatch_action(TogglePreview);
    keys(&ws, cx, "down shift-down");

    assert_eq!(summary(&ws, cx).as_deref(), Some("2 items, 2 B"));
    assert!(info_painted(cx, "preview-selection"));

    keys(&ws, cx, "down");
    assert_eq!(summary(&ws, cx), None, "the summary follows the selection");
    assert!(!info_painted(cx, "preview-selection"));
}

#[gpui_kit::test]
fn another_selection_of_the_same_size_updates_the_summary(cx: &mut gpui_kit::TestAppContext) {
    let env = Env::new(&["a.txt", "b.txt", "c.txt"]);
    std::fs::write(env.work().join("c.txt"), [0u8; 100]).unwrap();
    let (ws, cx) = open(cx, &env);
    cx.dispatch_action(TogglePreview);
    keys(&ws, cx, "down shift-down");
    assert_eq!(summary(&ws, cx).as_deref(), Some("2 items, 2 B"));

    let (a, c) = (env.work().join("a.txt"), env.work().join("c.txt"));
    ws.update(cx, |w, _| {
        w.tab_mut().toggle(&a);
        w.tab_mut().toggle(&c);
    });
    assert_eq!(summary(&ws, cx).as_deref(), Some("2 items, 101 B"), "b and c are selected now");
}

#[gpui_kit::test]
fn selecting_a_folder_starts_its_size_job(cx: &mut gpui_kit::TestAppContext) {
    let env = Env::new(&[]);
    let folder = env.work().join("photos");
    std::fs::create_dir(&folder).unwrap();
    std::fs::write(folder.join("one.bin"), [0u8; 300]).unwrap();
    let (ws, cx) = open(cx, &env);
    cx.dispatch_action(TogglePreview);
    keys(&ws, cx, "down");

    let sized = |cx: &mut VisualTestContext| {
        ws.read_with(cx, |w, _| matches!(w.folder_sizes.get(&folder), Some(SizeState::Done(t)) if t.bytes == 300))
    };
    settle_until(&ws, cx, "folder sized", sized);
    assert!(kind_line(&ws, cx).contains("300 B"), "the Info section shows the folder's size: {:?}", kind_line(&ws, cx));
}
