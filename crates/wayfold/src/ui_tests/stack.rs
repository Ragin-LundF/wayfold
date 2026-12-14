//! TH-22 (R17): in Stack mode the inspector shows the app-wide shelf next to the sidebar shelf: Add selection, the
//! source list with reveal and remove, and the shelf's undo.

mod sheet;
mod shelf;

use super::harness;

use super::harness::{Env, keys, open, settle, settle_until};
use crate::app::actions::AddToShelf;
use crate::app::settings_model::Mode;
use crate::ui::shell::workspace::Workspace;
use crate::ui::stack::shelf::ShelfStore;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{Entity, Modifiers, TestAppContext, VisualTestContext};
use std::path::{Path, PathBuf};

fn stack_mode(ws: &Entity<Workspace>, cx: &mut VisualTestContext) {
    ws.update(cx, |w, cx| w.choose_mode(Mode::Stack, cx));
    settle(ws, cx);
}

fn shelf(cx: &mut VisualTestContext) -> Vec<PathBuf> {
    cx.read(|cx| cx.global::<ShelfStore>().shelf.paths().to_vec())
}

fn drawn(cx: &mut VisualTestContext, selector: String) -> bool {
    cx.update(|window, cx| window.render_frame(cx));
    cx.debug_bounds(selector.leak()).is_some()
}

/// Clicks a plain div of the inspector by its debug selector.
fn click(ws: &Entity<Workspace>, cx: &mut VisualTestContext, selector: String) {
    cx.update(|window, cx| window.render_frame(cx));
    let at = cx.debug_bounds(selector.clone().leak()).unwrap_or_else(|| panic!("{selector} is drawn")).center();
    cx.simulate_click(at, Modifiers::none());
    settle(ws, cx);
}

fn count_label(cx: &mut VisualTestContext) -> String {
    cx.update(|window, cx| {
        window.render_frame(cx);
        window.find("stack-count").label().unwrap_or_default().to_string()
    })
}

fn item(path: &Path) -> String {
    format!("stack-item-{}", path.display())
}

#[gpui_kit::test]
fn th22_add_selection_in_stack_shows_the_item_in_the_inspector_and_the_sidebar_shelf(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt", "b.txt"]);
    let (ws, cx) = open(cx, &env);
    stack_mode(&ws, cx);
    assert_eq!(count_label(cx), "Collect across folders");

    keys(&ws, cx, "down");
    cx.update(|window, cx| {
        window.render_frame(cx);
        window.click("stack-add", cx);
    });
    settle(&ws, cx);

    let a = env.work().join("a.txt");
    assert_eq!(shelf(cx), std::slice::from_ref(&a));
    assert_eq!(count_label(cx), "1 file in stack");
    assert!(drawn(cx, item(&a)), "the inspector lists the item");
    assert!(drawn(cx, format!("shelf-{}", a.display())), "the sidebar shelf lists it at the same time");
    assert!(drawn(cx, "stack-print-a.txt".into()), "the last added item is on top of the prints");
}

#[gpui_kit::test]
fn th22_remove_in_the_inspector_and_cmd_z_restores_it(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt", "b.txt"]);
    let (ws, cx) = open(cx, &env);
    stack_mode(&ws, cx);
    keys(&ws, cx, "down shift-down");
    cx.dispatch_action(AddToShelf);
    let (a, b) = (env.work().join("a.txt"), env.work().join("b.txt"));
    assert_eq!(count_label(cx), "2 files in stack");

    click(&ws, cx, format!("stack-rm-{}", a.display()));
    assert_eq!(shelf(cx), std::slice::from_ref(&b));
    assert!(!drawn(cx, format!("shelf-{}", a.display())), "gone from the sidebar shelf too");
    keys(&ws, cx, "cmd-z");
    assert_eq!(shelf(cx), [a.clone(), b], "the x focuses the stack, so Cmd+Z puts the item back in place");
    assert!(drawn(cx, item(&a)));
}

#[gpui_kit::test]
fn th22_clicking_a_source_reveals_it_in_the_active_pane_and_a_missing_one_says_so(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let (one, two) = (env.root.join("one"), env.root.join("two"));
    std::fs::create_dir(&one).unwrap();
    std::fs::create_dir(&two).unwrap();
    let (a, gone) = (one.join("a.txt"), one.join("gone.txt"));
    std::fs::write(&a, b"a").unwrap();
    std::fs::write(&gone, b"g").unwrap();
    let (ws, cx) = open(cx, &env);
    stack_mode(&ws, cx);
    ws.update(cx, |w, cx| w.navigate(one.clone(), cx));
    settle(&ws, cx);
    keys(&ws, cx, "down shift-down");
    cx.dispatch_action(AddToShelf);
    ws.update(cx, |w, cx| w.navigate(two.clone(), cx));
    settle(&ws, cx);

    click(&ws, cx, item(&a));
    let (location, selection, cursor) =
        ws.read_with(cx, |w, _| (w.tab().location.clone(), w.tab().selection.clone(), w.tab().cursor.clone()));
    assert_eq!(location, one);
    assert!(selection.contains(&a) && selection.len() == 1, "only the revealed file is selected");
    assert_eq!(cursor, Some(a));

    std::fs::remove_file(&gone).unwrap();
    ws.update(cx, |w, cx| w.navigate(two.clone(), cx));
    settle(&ws, cx);
    click(&ws, cx, item(&gone));
    let (location, status) = ws.read_with(cx, |w, _| (w.tab().location.clone(), w.status.clone()));
    assert_eq!(location, two, "a missing item opens nothing");
    assert_eq!(status.as_deref(), Some(format!("Not found: {}", gone.display()).as_str()));
}

fn row_label(cx: &mut VisualTestContext, path: &Path) -> String {
    cx.update(|window, cx| {
        window.render_frame(cx);
        window.find(&*item(path).leak()).label().unwrap_or_default().to_string()
    })
}

#[gpui_kit::test]
fn th22_a_vanished_source_is_marked_missing(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let (ws, cx) = open(cx, &env);
    stack_mode(&ws, cx);
    keys(&ws, cx, "down");
    cx.dispatch_action(AddToShelf);
    let a = env.work().join("a.txt");
    assert_eq!(row_label(cx, &a), "a.txt");
    // TH-17 N12: a found item shows the file row's 28 pt visual.
    settle_until(&ws, cx, "a.txt's row visual", |cx| drawn(cx, "stack-row-visual-a.txt".into()));
    assert_eq!(cx.debug_bounds("stack-row-visual-a.txt").map(|b| b.size.width), Some(gpui_kit::px(28.)));

    std::fs::remove_file(&a).unwrap();
    cx.update(|_, cx| crate::ui::stack::shelf::check_missing(cx));
    settle_until(&ws, cx, "the check flags a.txt", |cx| cx.read(|cx| cx.global::<ShelfStore>().missing.contains(&a)));
    assert_eq!(row_label(cx, &a), "a.txt, missing", "said in words, not by the dimming alone");
    assert!(!drawn(cx, "stack-row-visual-a.txt".into()), "a missing item falls back to a plain icon");
}

#[gpui_kit::test]
fn th22_revealing_a_folder_selects_it_in_its_parent(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let (one, two) = (env.root.join("one"), env.root.join("two"));
    let sub = one.join("sub");
    std::fs::create_dir_all(&sub).unwrap();
    std::fs::create_dir(&two).unwrap();
    let (ws, cx) = open(cx, &env);
    stack_mode(&ws, cx);
    ws.update(cx, |w, cx| w.navigate(one.clone(), cx));
    settle(&ws, cx);
    keys(&ws, cx, "down");
    cx.dispatch_action(AddToShelf);
    assert_eq!(shelf(cx), std::slice::from_ref(&sub));
    ws.update(cx, |w, cx| w.navigate(two.clone(), cx));
    settle(&ws, cx);

    click(&ws, cx, item(&sub));
    let (location, selection) = ws.read_with(cx, |w, _| (w.tab().location.clone(), w.tab().selection.clone()));
    assert_eq!(location, one, "the folder is shown where it is, not opened");
    assert!(selection.contains(&sub) && selection.len() == 1);
}

#[gpui_kit::test]
fn th22_return_on_a_source_reveals_it(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let (one, two) = (env.root.join("one"), env.root.join("two"));
    std::fs::create_dir(&one).unwrap();
    std::fs::create_dir(&two).unwrap();
    let a = one.join("a.txt");
    std::fs::write(&a, b"a").unwrap();
    let (ws, cx) = open(cx, &env);
    stack_mode(&ws, cx);
    ws.update(cx, |w, cx| w.navigate(one.clone(), cx));
    settle(&ws, cx);
    keys(&ws, cx, "down");
    cx.dispatch_action(AddToShelf);
    ws.update(cx, |w, cx| w.navigate(two.clone(), cx));
    settle(&ws, cx);

    // From the stack's own focus, Tab skips Add selection (off: nothing selected here) and reaches the source.
    click(&ws, cx, "stack".into());
    cx.update(|window, cx| window.press("tab", cx));
    cx.update(|window, cx| window.press("enter", cx));
    settle(&ws, cx);
    assert_eq!(ws.read_with(cx, |w, _| w.tab().location.clone()), one);
}
