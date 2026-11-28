//! Spec 10 T16: the browser's context menus offer only what fits the right-clicked entry, and the
//! items that act on it (Paste into a folder, Compare Folders) act on what the menu was opened for.

use super::harness::{Env, dialog_open, keys, menu_item, names, open, right_click_row, settle, settle_until};
use crate::app::actions::{CompareFolders, ViewColumns, ViewIcons};
use crate::ui::clipboard::{ClipMode, FileClipboard};
use crate::ui::tools_compare::CompareView;
use crate::ui::workspace::Workspace;
use gpui_kit::component::WindowExt as _;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{Entity, Modifiers, MouseButton, MouseDownEvent, MouseUpEvent, Pixels, Point, TestAppContext, VisualTestContext, point, px};
use std::path::PathBuf;

fn choose(cx: &mut VisualTestContext, label: &str) {
    let item = menu_item(cx, label).unwrap_or_else(|| panic!("{label} is in the menu"));
    cx.simulate_click(item.bounds().center(), Modifiers::none());
}

/// Right-clicks the empty space well below the drawn element `selector` (a row or tile).
fn right_click_below(ws: &Entity<Workspace>, cx: &mut VisualTestContext, selector: &'static str) {
    right_click(ws, cx, selector, px(300.));
}

/// Right-clicks `below` under the center of the drawn element `selector`.
fn right_click(ws: &Entity<Workspace>, cx: &mut VisualTestContext, selector: &'static str, below: Pixels) {
    cx.update(|window, cx| window.render_frame(cx));
    let position: Point<Pixels> = cx.debug_bounds(selector).expect("element is drawn").center() + point(px(0.), below);
    let down = MouseDownEvent { button: MouseButton::Right, position, modifiers: Modifiers::none(), click_count: 1, first_mouse: false };
    cx.simulate_event(down);
    cx.simulate_event(MouseUpEvent { button: MouseButton::Right, position, modifiers: Modifiers::none(), click_count: 1 });
    settle(ws, cx);
}

fn selection_is_empty(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> bool {
    ws.read_with(cx, |w, _| w.tab().selection.is_empty())
}

fn compare_roots(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> (PathBuf, PathBuf) {
    assert!(dialog_open(cx), "Compare did not open");
    let view = ws.read_with(cx, |w, _| w.dialog_view.as_ref().and_then(|v| v.upgrade())).expect("the dialog shows a view");
    let view = view.downcast::<CompareView>().expect("a compare view");
    view.read_with(cx, |v, cx| (v.left.read(cx).value().to_string().into(), v.right.read(cx).value().to_string().into()))
}

#[gpui_kit::test]
fn t16_a_folder_menu_has_no_open_with(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    std::fs::create_dir(env.work().join("photos")).unwrap();
    let (ws, cx) = open(cx, &env);

    right_click_row(&ws, cx, "photos");
    assert!(menu_item(cx, "Open").is_some(), "the context menu is open");
    assert!(menu_item(cx, "Open With…").is_none(), "folders get no Open With");
    keys(&ws, cx, "escape");

    right_click_row(&ws, cx, "a.txt");
    assert!(menu_item(cx, "Open With…").is_some(), "files keep Open With");
}

#[gpui_kit::test]
fn t16_paste_on_a_folder_pastes_into_that_folder(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    std::fs::create_dir(env.work().join("box")).unwrap();
    let (ws, cx) = open(cx, &env);
    let copied = env.work().join("a.txt");
    ws.update(cx, |w, _| {
        w.clipboard = Some(FileClipboard { mode: ClipMode::Copy, sources: [copied].into(), revision: 1, pasteboard_change: None })
    });

    right_click_row(&ws, cx, "box");
    choose(cx, "Paste");
    let pasted = env.work().join("box/a.txt");
    settle_until(&ws, cx, "pasted into box", |_| pasted.exists());
    assert!(env.work().join("a.txt").exists(), "a copy keeps the source");
}

#[gpui_kit::test]
fn t16_cut_and_paste_on_a_folder_moves_into_it_and_undoes(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    std::fs::create_dir(env.work().join("box")).unwrap();
    let (ws, cx) = open(cx, &env);
    keys(&ws, cx, "down down cmd-x");
    assert_eq!(names(&ws, cx), ["box", "a.txt"], "folders first");

    right_click_row(&ws, cx, "box");
    choose(cx, "Paste");
    settle_until(&ws, cx, "moved into box", |cx| names(&ws, cx) == ["box"]);
    assert!(env.work().join("box/a.txt").exists(), "a.txt is in box");

    keys(&ws, cx, "cmd-z");
    settle_until(&ws, cx, "move undone", |cx| names(&ws, cx) == ["box", "a.txt"]);
    assert!(!env.work().join("box/a.txt").exists(), "undo took a.txt out of box");
}

#[gpui_kit::test]
fn t16_compare_folders_compares_the_two_selected_folders(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    for dir in ["left", "right", "other"] {
        std::fs::create_dir(env.work().join(dir)).unwrap();
    }
    let (ws, cx) = open(cx, &env);
    keys(&ws, cx, "down shift-down");
    settle(&ws, cx);

    right_click_row(&ws, cx, "left");
    choose(cx, "Compare Folders…");
    settle(&ws, cx);
    assert_eq!(compare_roots(&ws, cx), (env.work().join("left"), env.work().join("other")), "sorted by name: left, other, right");
}

#[gpui_kit::test]
fn t16_compare_takes_two_selected_folders_over_the_two_panes(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let right = env.work().join("right");
    for dir in ["right/x", "right/y"] {
        std::fs::create_dir_all(env.work().join(dir)).unwrap();
    }
    let (ws, cx) = open(cx, &env);
    keys(&ws, cx, "cmd-shift-d");
    ws.update(cx, |w, cx| w.navigate(right.clone(), cx));
    settle(&ws, cx);

    cx.dispatch_action(CompareFolders);
    assert_eq!(compare_roots(&ws, cx), (env.work(), right.clone()), "no selection: the two panes' folders");
    cx.update(|window, cx| window.close_dialog(cx));

    keys(&ws, cx, "down shift-down");
    cx.dispatch_action(CompareFolders);
    assert_eq!(compare_roots(&ws, cx), (right.join("x"), right.join("y")), "two selected folders win over the panes");
}

#[gpui_kit::test]
fn t16_get_info_on_files_does_not_size_the_current_folder(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let (ws, cx) = open(cx, &env);
    let sizes_work = |ws: &Entity<Workspace>, cx: &mut VisualTestContext| ws.read_with(cx, |w, _| w.folder_sizes.contains_key(&env.work()));

    keys(&ws, cx, "down cmd-i");
    assert!(ws.read_with(cx, |w, _| w.preview_open), "Get Info opens the info");
    assert!(!sizes_work(&ws, cx), "a file selection scans no folder");

    ws.update(cx, |w, _| w.tab_mut().selection.clear());
    keys(&ws, cx, "cmd-i");
    assert!(sizes_work(&ws, cx), "with nothing selected Get Info sizes the current folder");
}

#[gpui_kit::test]
fn t16_right_click_on_empty_space_clears_the_selection_first(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt", "b.txt"]);
    let (ws, cx) = open(cx, &env);
    keys(&ws, cx, "down shift-down");
    assert!(!selection_is_empty(&ws, cx));

    right_click_below(&ws, cx, "list-row-b.txt");
    assert!(menu_item(cx, "New Folder").is_some(), "the background menu is open");
    assert!(selection_is_empty(&ws, cx), "background items act on the folder, not the old selection");
}

#[gpui_kit::test]
fn t16_the_icon_view_has_the_background_menu(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let (ws, cx) = open(cx, &env);
    cx.dispatch_action(ViewIcons);
    keys(&ws, cx, "right");
    assert!(!selection_is_empty(&ws, cx));

    right_click_below(&ws, cx, "icon-tile-a.txt");
    assert!(menu_item(cx, "New Folder").is_some(), "the icon view shows the background menu");
    assert!(selection_is_empty(&ws, cx));
}

#[gpui_kit::test]
fn t16_the_column_view_background_acts_on_the_current_folder(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let sub = env.work().join("sub");
    std::fs::create_dir(&sub).unwrap();
    std::fs::write(sub.join("inner.txt"), b"x").unwrap();
    let (ws, cx) = open(cx, &env);
    cx.dispatch_action(ViewColumns);
    ws.update(cx, |w, cx| w.navigate(sub.clone(), cx));
    settle(&ws, cx);
    keys(&ws, cx, "down");
    assert!(!selection_is_empty(&ws, cx));

    right_click_below(&ws, cx, "col-row-a.txt");
    assert!(menu_item(cx, "New Folder").is_some(), "the columns show the background menu");
    assert_eq!(ws.read_with(cx, |w, _| w.tab().location.clone()), sub, "the current folder stays");
    assert!(selection_is_empty(&ws, cx));
}

#[gpui_kit::test]
fn t16_a_column_row_gets_the_entry_menu_that_acts_on_it(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let sub = env.work().join("sub");
    std::fs::create_dir(&sub).unwrap();
    std::fs::write(sub.join("inner.txt"), b"x").unwrap();
    let (ws, cx) = open(cx, &env);
    cx.dispatch_action(ViewColumns);
    ws.update(cx, |w, cx| w.navigate(sub.clone(), cx));
    settle(&ws, cx);

    right_click(&ws, cx, "col-row-inner.txt", px(0.));
    assert!(menu_item(cx, "Rename").is_some() && menu_item(cx, "New Folder").is_none(), "a row in the current column gets the entry menu");
    keys(&ws, cx, "escape");

    // a.txt is in the parent column: the right-click selects it there, so Duplicate copies a.txt.
    right_click(&ws, cx, "col-row-a.txt", px(0.));
    assert!(menu_item(cx, "Rename").is_some() && menu_item(cx, "New Folder").is_none(), "a row in another column gets the entry menu");
    choose(cx, "Duplicate");
    settle_until(&ws, cx, "a.txt duplicated", |_| std::fs::read_dir(env.work()).unwrap().count() == 3);
    assert_eq!(std::fs::read_dir(&sub).unwrap().count(), 1, "nothing was duplicated in the old current folder");
}

#[gpui_kit::test]
fn t16_duplicate_on_one_of_two_selected_column_rows_copies_both(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt", "b.txt"]);
    let (ws, cx) = open(cx, &env);
    cx.dispatch_action(ViewColumns);
    settle(&ws, cx);
    keys(&ws, cx, "down shift-down");
    assert_eq!(ws.read_with(cx, |w, _| w.tab().selection.len()), 2);

    right_click(&ws, cx, "col-row-a.txt", px(0.));
    choose(cx, "Duplicate");
    settle_until(&ws, cx, "both duplicated", |_| std::fs::read_dir(env.work()).unwrap().count() == 4);
    assert_eq!(names(&ws, cx), ["a copy.txt", "a.txt", "b copy.txt", "b.txt"]);
}

#[gpui_kit::test]
fn t16_a_column_row_menu_in_the_inactive_pane_acts_on_that_pane(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let other = env.work().join("other");
    std::fs::create_dir(&other).unwrap();
    std::fs::write(other.join("p2.txt"), b"x").unwrap();
    let (ws, cx) = open(cx, &env);
    cx.dispatch_action(ViewColumns);
    keys(&ws, cx, "cmd-shift-d");
    ws.update(cx, |w, cx| w.navigate(other.clone(), cx));
    settle(&ws, cx);
    keys(&ws, cx, "cmd-alt-left");
    assert_eq!(ws.read_with(cx, |w, _| w.active_pane), 0, "pane 1 is active");

    right_click(&ws, cx, "col-row-p2.txt", px(0.));
    let (active, pane1) = ws.read_with(cx, |w, _| (w.active_pane, w.panes[0].tab().location.clone()));
    assert_eq!((active, pane1), (1, env.work()), "pane 2 became active; pane 1 stays where it was");
    choose(cx, "Duplicate");
    settle_until(&ws, cx, "p2.txt duplicated", |_| std::fs::read_dir(&other).unwrap().count() == 2);
    assert_eq!(std::fs::read_dir(env.work()).unwrap().count(), 2, "nothing was duplicated in pane 1's folder");
}
