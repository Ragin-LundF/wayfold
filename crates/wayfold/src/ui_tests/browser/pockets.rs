//! TH-24 (R17, D10): Stack's folder pockets in the grouped list: where they show, that they act like rows, their key
//! order, counts and pictures, and that a share is never read for them.

use super::folders_first::env_with_dirs;
use super::harness::{keys, open, settle, settle_until};
use crate::app::actions::{ToggleFolderGroups, ViewIcons, ViewList};
use crate::app::settings_model::Mode;
use crate::app::settings_model::Settings;
use crate::ui::shell::theme::file_row_h;
use crate::ui::shell::workspace::Workspace;
use crate::ui_tests::shell::pane_footer::{KernelMounts, mount};
use gpui_kit::base::test_support::texts;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{Entity, Modifiers, MouseButton, MouseDownEvent, MouseUpEvent, TestAppContext, VisualTestContext};
use std::path::{Path, PathBuf};
use wayfold_core::fs::{Mount, use_fixed_mounts};

fn stack_mode(ws: &Entity<Workspace>, cx: &mut VisualTestContext) {
    ws.update(cx, |w, cx| w.choose_mode(Mode::Stack, cx));
    settle(ws, cx);
}

fn pocket_at(cx: &mut VisualTestContext, name: &str) -> Option<gpui_kit::Bounds<gpui_kit::Pixels>> {
    cx.update(|window, cx| window.render_frame(cx));
    cx.debug_bounds(format!("pocket-{name}").leak())
}

fn cursor(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> Option<PathBuf> {
    ws.read_with(cx, |w, _| w.tab().cursor.clone())
}

fn requested_pockets(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> Vec<PathBuf> {
    ws.read_with(cx, |w, _| w.pockets.borrow().requested.clone())
}

fn asked_thumbnail(ws: &Entity<Workspace>, cx: &mut VisualTestContext, path: &Path) -> bool {
    ws.read_with(cx, |w, _| w.thumbs.borrow().requested.iter().any(|p| p == path))
}

#[gpui_kit::test]
fn pockets_show_only_in_stack_with_the_grouped_list(cx: &mut TestAppContext) {
    let env = env_with_dirs(&["a.txt"], &["d1"]);
    let (ws, cx) = open(cx, &env);
    assert!(pocket_at(cx, "d1").is_none(), "Glide keeps rows");

    stack_mode(&ws, cx);
    assert!(pocket_at(cx, "d1").is_some());
    assert!(pocket_at(cx, "a.txt").is_none(), "files stay rows");
    cx.update(|window, cx| window.render_frame(cx));
    assert!(cx.debug_bounds("list-row-a.txt").is_some());

    cx.dispatch_action(ViewIcons);
    settle(&ws, cx);
    assert!(pocket_at(cx, "d1").is_none(), "icon view has tiles");

    cx.dispatch_action(ViewList);
    cx.dispatch_action(ToggleFolderGroups);
    settle(&ws, cx);
    assert!(pocket_at(cx, "d1").is_none(), "an ungrouped list keeps rows");
    cx.update(|window, cx| window.render_frame(cx));
    assert!(cx.debug_bounds("list-row-d1").is_some());
}

#[gpui_kit::test]
fn a_pocket_takes_a_drop_and_opens_on_double_click(cx: &mut TestAppContext) {
    let env = env_with_dirs(&["a.txt"], &["d1"]);
    let (ws, cx) = open(cx, &env);
    stack_mode(&ws, cx);

    cx.update(|window, cx| window.render_frame(cx));
    let row = cx.debug_bounds("list-row-a.txt").expect("file row drawn").center();
    let pocket = pocket_at(cx, "d1").expect("pocket drawn").center();
    cx.update(|window, cx| window.drag(row, pocket, cx));
    let moved = env.work().join("d1/a.txt");
    settle_until(&ws, cx, "a.txt dropped into d1", |_| moved.exists());

    let position = pocket_at(cx, "d1").expect("pocket drawn").center();
    for click_count in [1, 2] {
        cx.simulate_event(MouseDownEvent {
            button: MouseButton::Left,
            position,
            modifiers: Modifiers::none(),
            click_count,
            first_mouse: false,
        });
        cx.simulate_event(MouseUpEvent { button: MouseButton::Left, position, modifiers: Modifiers::none(), click_count });
    }
    settle(&ws, cx);
    assert_eq!(ws.read_with(cx, |w, _| w.tab().location.clone()), env.work().join("d1"));
}

#[gpui_kit::test]
fn arrow_keys_walk_the_pockets_then_the_files(cx: &mut TestAppContext) {
    let env = env_with_dirs(&["a.txt", "b.txt"], &["d1", "d2", "d3"]);
    let (ws, cx) = open(cx, &env);
    stack_mode(&ws, cx);
    let per_line = ws.read_with(cx, |w, _| w.icons_per_line(w.tab()));
    assert!(per_line >= 2, "pockets share a line ({per_line})");

    keys(&ws, cx, "down down down");
    assert_eq!(cursor(&ws, cx), Some(env.work().join("d3")));
    keys(&ws, cx, "down");
    assert_eq!(cursor(&ws, cx), Some(env.work().join("a.txt")), "from the last pocket to the first file");
    keys(&ws, cx, "up");
    assert_eq!(cursor(&ws, cx), Some(env.work().join("d3")));

    keys(&ws, cx, "left left left");
    assert_eq!(cursor(&ws, cx), Some(env.work().join("d1")), "← steps back pocket by pocket and stops at the first");
    keys(&ws, cx, "right");
    assert_eq!(cursor(&ws, cx), Some(env.work().join("d2")), "→ steps to the next pocket");
    keys(&ws, cx, "right right");
    assert_eq!(cursor(&ws, cx), Some(env.work().join("d3")), "→ stops at the last pocket, never at a file");
    assert!(ws.read_with(cx, |w, _| w.tab().expanded.is_empty()), "a pocket does not expand");

    let line = ws.read_with(cx, |w, _| w.display_line(w.tab(), 3));
    assert_eq!(line, 1 + 3_usize.div_ceil(per_line) + 1, "a.txt's line: heading, pocket lines, Files heading");
}

#[gpui_kit::test]
fn a_pocket_counts_its_items_and_asks_for_its_first_two_pictures(cx: &mut TestAppContext) {
    let env = env_with_dirs(&[], &["d1"]);
    let d1 = env.work().join("d1");
    for name in ["c.png", "a.png", "b.jpg", "notes.txt"] {
        std::fs::write(d1.join(name), b"x").unwrap();
    }
    let (ws, cx) = open(cx, &env);
    stack_mode(&ws, cx);

    settle_until(&ws, cx, "d1 counted", |cx| {
        cx.update(|window, cx| {
            window.render_frame(cx);
            texts(window).iter().any(|t| t.text() == "4 items")
        })
    });
    assert!(asked_thumbnail(&ws, cx, &d1.join("a.png")) && asked_thumbnail(&ws, cx, &d1.join("b.jpg")));
    assert!(!asked_thumbnail(&ws, cx, &d1.join("c.png")), "only the first two pictures");
    assert_eq!(requested_pockets(&ws, cx), [d1], "read once");
}

#[gpui_kit::test]
fn no_pocket_is_read_on_a_network_volume(cx: &mut TestAppContext) {
    let env = env_with_dirs(&[], &["d1"]);
    let share = Mount { local: false, ..mount(&env.work().to_string_lossy(), false, None) };
    use_fixed_mounts(Some(vec![mount("/", true, None), share]));
    let _reset = KernelMounts;
    let (ws, cx) = open(cx, &env);
    stack_mode(&ws, cx);
    assert!(pocket_at(cx, "d1").is_some(), "the pocket shows, without a count");
    assert!(requested_pockets(&ws, cx).is_empty());
}

#[gpui_kit::test]
fn page_down_moves_by_the_pocket_lines_the_list_shows(cx: &mut TestAppContext) {
    let names: Vec<String> = (0..200).map(|i| format!("d{i:03}")).collect();
    let env = env_with_dirs(&[], &names.iter().map(String::as_str).collect::<Vec<_>>());
    let (ws, cx) = open(cx, &env);
    stack_mode(&ws, cx);
    keys(&ws, cx, "down pagedown");

    let per_line = ws.read_with(cx, |w, _| w.icons_per_line(w.tab()));
    let height = ws.read_with(cx, |w, _| w.scroll[&w.tab().id].0.borrow().last_item_size.unwrap().item.height.to_f64() as f32);
    let fit = (height / cx.update(|_, cx| file_row_h(cx.global::<Settings>()))) as usize;
    assert!(per_line >= 2 && fit * per_line < names.len(), "a page of full pocket lines ({fit} lines of {per_line})");
    assert_eq!(cursor(&ws, cx), Some(env.work().join(&names[fit * per_line])), "the first pocket {fit} lines down");
}

#[gpui_kit::test]
fn a_folder_link_is_never_read_for_its_pocket(cx: &mut TestAppContext) {
    let env = env_with_dirs(&[], &["d1"]);
    std::os::unix::fs::symlink(env.work().join("d1"), env.work().join("link")).unwrap();
    let (ws, cx) = open(cx, &env);
    stack_mode(&ws, cx);
    settle_until(&ws, cx, "d1 read", |cx| !requested_pockets(&ws, cx).is_empty());

    assert!(pocket_at(cx, "link").is_some(), "the link shows as a pocket, without a count");
    assert_eq!(requested_pockets(&ws, cx), [env.work().join("d1")], "the link may point onto a share or into the cloud");
}

#[gpui_kit::test]
fn no_pocket_is_read_in_a_folder_linked_onto_a_share(cx: &mut TestAppContext) {
    let env = env_with_dirs(&[], &[]);
    let share_dir = env.root.join("share");
    std::fs::create_dir_all(share_dir.join("d1")).unwrap();
    let share = Mount { local: false, ..mount(&share_dir.to_string_lossy(), false, None) };
    use_fixed_mounts(Some(vec![mount("/", true, None), share]));
    let _reset = KernelMounts;
    let (ws, cx) = open(cx, &env);
    stack_mode(&ws, cx);

    let link = env.work().join("share-link");
    std::os::unix::fs::symlink(&share_dir, &link).unwrap();
    ws.update(cx, |w, cx| w.navigate(link.clone(), cx));
    settle_until(&ws, cx, "location resolved", |cx| ws.read_with(cx, |w, _| w.tab().resolved_location.is_some()));
    settle(&ws, cx);

    assert!(pocket_at(cx, "d1").is_some(), "the pocket shows, without a count");
    assert!(requested_pockets(&ws, cx).is_empty(), "its path is local, but the folder is on the share");
}
