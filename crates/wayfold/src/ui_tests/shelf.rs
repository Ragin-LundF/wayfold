//! FW-17: the sidebar shelf collects files from several folders, copies or moves them into the
//! current folder, and Cmd+Z in the shelf brings back a Clear.

use super::harness::{Env, keys, menu_item, open, right_click_row, set_ui_size, settle, settle_until};
use crate::app::actions::{AddToShelf, CopyShelfHere, MoveShelfHere};
use crate::app::settings_model::UiSize;
use crate::ui::shelf::ShelfStore;
use crate::ui::workspace::Workspace;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{Entity, Modifiers, TestAppContext, VisualTestContext, px, size};
use std::path::{Path, PathBuf};

fn go(ws: &Entity<Workspace>, cx: &mut VisualTestContext, dir: &Path) {
    let dir = dir.to_path_buf();
    ws.update(cx, |w, cx| w.navigate(dir, cx));
    settle(ws, cx);
}

fn shelf(cx: &mut VisualTestContext) -> (Vec<PathBuf>, Vec<PathBuf>) {
    cx.update(|_, cx| {
        let store = cx.global::<ShelfStore>();
        let missing = store.shelf.paths().iter().filter(|p| store.missing.contains(*p)).cloned().collect();
        (store.shelf.paths().to_vec(), missing)
    })
}

fn click(ws: &Entity<Workspace>, cx: &mut VisualTestContext, id: &'static str) {
    // Buttons are in the test snapshot; plain divs only have a debug selector.
    let button = cx.update(|window, cx| {
        window.render_frame(cx);
        window.try_find(id).map(|e| e.bounds().center())
    });
    let center = button.or_else(|| cx.debug_bounds(id).map(|b| b.center())).unwrap_or_else(|| panic!("{id} is drawn"));
    cx.simulate_click(center, Modifiers::none());
    settle(ws, cx);
}

#[gpui_kit::test]
fn fw17_shelf_copies_and_moves_here_and_undoes_clear(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let (one, two, copies, moved) = (env.root.join("one"), env.root.join("two"), env.root.join("copies"), env.root.join("moved"));
    for dir in [&one, &two, &copies, &moved] {
        std::fs::create_dir(dir).unwrap();
    }
    let (a, b) = (one.join("a.txt"), two.join("b.txt"));
    std::fs::write(&a, b"a").unwrap();
    std::fs::write(&b, b"b").unwrap();
    let (ws, cx) = open(cx, &env);

    // From the palette action in one folder, from the context menu in the other.
    go(&ws, cx, &one);
    keys(&ws, cx, "down");
    cx.dispatch_action(AddToShelf);
    go(&ws, cx, &two);
    right_click_row(&ws, cx, "b.txt");
    let item = menu_item(cx, "Add to Shelf").expect("context menu offers Add to Shelf");
    cx.simulate_click(item.bounds().center(), Modifiers::none());
    settle(&ws, cx);
    let on_shelf = vec![a.clone(), b.clone()];
    assert_eq!(shelf(cx), (on_shelf.clone(), vec![]));

    go(&ws, cx, &copies);
    click(&ws, cx, "shelf-copy");
    settle_until(&ws, cx, "both copied", |_| copies.join("a.txt").exists() && copies.join("b.txt").exists());
    assert!(a.exists() && b.exists(), "a copy keeps the sources");
    assert_eq!(shelf(cx), (on_shelf.clone(), vec![]), "the shelf is unchanged");

    go(&ws, cx, &moved);
    cx.dispatch_action(MoveShelfHere);
    settle_until(&ws, cx, "both moved and flagged missing", |cx| {
        moved.join("a.txt").exists() && moved.join("b.txt").exists() && shelf(cx).1.len() == 2
    });
    assert!(!a.exists() && !b.exists(), "a move takes the sources away");
    assert_eq!(shelf(cx), (on_shelf.clone(), on_shelf.clone()), "the entries stay, flagged missing");

    // Missing items are skipped: nothing is left to copy.
    go(&ws, cx, &copies);
    let transfers = ws.read_with(cx, |w, _| w.transfers.len());
    cx.dispatch_action(CopyShelfHere);
    assert_eq!(ws.read_with(cx, |w, _| w.transfers.len()), transfers, "no transfer for missing items");

    click(&ws, cx, "shelf-clear");
    assert_eq!(shelf(cx).0, Vec::<PathBuf>::new());
    // The Clear click focused the shelf; a click on it does the same after focus moved away.
    ws.update_in(cx, |w, window, cx| w.focus_browser(window, cx));
    click(&ws, cx, "shelf");
    keys(&ws, cx, "cmd-z");
    settle_until(&ws, cx, "missing flags re-checked", |cx| shelf(cx).1.len() == 2);
    assert_eq!(shelf(cx), (on_shelf.clone(), on_shelf), "Cmd+Z in the shelf restores the cleared entries");
}

#[gpui_kit::test]
fn fw17_remove_one_item_and_undo_it(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt", "b.txt"]);
    let (ws, cx) = open(cx, &env);
    keys(&ws, cx, "down shift-down");
    cx.dispatch_action(AddToShelf);
    let (a, b) = (env.work().join("a.txt"), env.work().join("b.txt"));
    assert_eq!(shelf(cx).0, [a.clone(), b.clone()]);

    let rm: &'static str = format!("shelf-rm-{}", a.display()).leak();
    click(&ws, cx, rm);
    assert_eq!(shelf(cx).0, std::slice::from_ref(&b));
    keys(&ws, cx, "cmd-z");
    assert_eq!(shelf(cx).0, [a, b], "the x focuses the shelf, so Cmd+Z puts the item back in place");
}

#[gpui_kit::test]
fn fw17_undo_reaches_the_move_and_copy_here_sees_the_files_back(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let (one, moved, copies) = (env.root.join("one"), env.root.join("moved"), env.root.join("copies"));
    for dir in [&one, &moved, &copies] {
        std::fs::create_dir(dir).unwrap();
    }
    let (a, b) = (one.join("a.txt"), one.join("b.txt"));
    std::fs::write(&a, b"a").unwrap();
    std::fs::write(&b, b"b").unwrap();
    let (ws, cx) = open(cx, &env);
    go(&ws, cx, &one);
    keys(&ws, cx, "down shift-down");
    cx.dispatch_action(AddToShelf);

    go(&ws, cx, &moved);
    click(&ws, cx, "shelf-move");
    assert!(cx.update(|window, cx| ws.read(cx).pane_focus[0].is_focused(window)), "Move here gives the focus back to the list");
    settle_until(&ws, cx, "both moved and flagged missing", |cx| {
        moved.join("a.txt").exists() && moved.join("b.txt").exists() && shelf(cx).1.len() == 2
    });

    // The shelf has focus but nothing to undo, so Cmd+Z goes on to the file Undo.
    click(&ws, cx, "shelf");
    keys(&ws, cx, "cmd-z");
    settle_until(&ws, cx, "the move undone", |_| a.exists() && b.exists());

    go(&ws, cx, &copies);
    cx.dispatch_action(CopyShelfHere);
    settle_until(&ws, cx, "both copied", |_| copies.join("a.txt").exists() && copies.join("b.txt").exists());
    assert_eq!(shelf(cx), (vec![a, b], vec![]), "the flags are fresh again");
}

#[gpui_kit::test]
fn fw17_dropping_list_rows_on_the_shelf_adds_them(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let (ws, cx) = open(cx, &env);
    let from = cx.debug_bounds("list-row-a.txt").expect("row is drawn").center();
    let to = cx.debug_bounds("shelf").expect("shelf is drawn").center();
    cx.update(|window, cx| window.drag(from, to, cx));
    settle(&ws, cx);
    assert_eq!(shelf(cx).0, [env.work().join("a.txt")]);
}

#[gpui_kit::test]
fn fw17_copy_here_skips_items_of_this_folder_and_folders_into_themselves(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let (one, other) = (env.root.join("one"), env.root.join("other"));
    std::fs::create_dir(&one).unwrap();
    std::fs::create_dir(&other).unwrap();
    let b = other.join("b.txt");
    std::fs::write(&b, b"b").unwrap();
    let (ws, cx) = open(cx, &env);
    let status =
        |ws: &Entity<Workspace>, cx: &mut VisualTestContext| ws.read_with(cx, |w, _| w.status.clone().unwrap_or_default().to_string());

    // An item already in this folder is skipped: nothing is left to copy.
    keys(&ws, cx, "down");
    cx.dispatch_action(AddToShelf);
    cx.dispatch_action(CopyShelfHere);
    assert_eq!(ws.read_with(cx, |w, _| w.transfers.len()), 0);
    assert_eq!(status(&ws, cx), "No shelf items to put here");

    // A folder can't go into itself, but the other items still go.
    cx.update(|_, cx| crate::ui::shelf::update_shelf(cx, |s| _ = s.add([&one, &b])));
    go(&ws, cx, &one);
    // The copy's "finished" message can replace the note before the action returns, so record every status.
    let seen = std::rc::Rc::new(std::cell::RefCell::new(Vec::<String>::new()));
    let log = seen.clone();
    let _watch =
        cx.update(|_, cx| cx.observe(&ws, move |ws, cx| log.borrow_mut().push(ws.read(cx).status.clone().unwrap_or_default().to_string())));
    cx.dispatch_action(CopyShelfHere);
    assert!(seen.borrow().iter().any(|s| s == "1 folder skipped: a folder can't be put inside itself"), "{:?}", seen.borrow());
    settle_until(&ws, cx, "a and b copied", |_| one.join("a.txt").exists() && one.join("b.txt").exists());
    assert!(!one.join("one").exists());
}

/// RD-23: in the slim sidebar of a narrow window, large text wraps the shelf's actions instead of
/// pushing Move here out of the sidebar.
#[gpui_kit::test]
fn rd23_the_shelf_actions_stay_in_the_slim_sidebar_at_the_largest_text_size(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let (ws, cx) = open(cx, &env);
    keys(&ws, cx, "down");
    cx.dispatch_action(AddToShelf);
    settle(&ws, cx);
    cx.simulate_resize(size(px(760.), px(800.)));
    set_ui_size(cx, UiSize::Large);

    let sidebar = cx.debug_bounds("sidebar-pane").expect("the sidebar is drawn");
    for id in ["shelf-copy", "shelf-move"] {
        let button = cx.update(|window, _| window.find(id).bounds());
        assert!(button.right() <= sidebar.right(), "{id} {button:?} leaves the sidebar {sidebar:?}");
    }
}
