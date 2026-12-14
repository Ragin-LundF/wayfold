//! FW-12: Shift-F10 and Ctrl-Return open the file list's context menu without a mouse; Esc closes it.

use super::harness::{Env, keys, menu_item, open, settle, settle_until};
use crate::app::actions::{ToggleSplit, ViewIcons};
use crate::ui::shell::keyboard_menu::open_context_menu;
use crate::ui::shell::workspace::Workspace;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{Context, Entity, TestAppContext, VisualTestContext, Window};
use std::path::PathBuf;

/// Draws a frame first, as the app does between two key presses: the menu opens where the last
/// frame drew the focused row.
fn press(ws: &Entity<Workspace>, cx: &mut VisualTestContext, keystrokes: &str) {
    cx.update(|window, cx| window.render_frame(cx));
    keys(ws, cx, keystrokes);
}

/// Runs `change` and the menu action in one update, as when a key arrives before the next frame.
fn open_menu_without_a_frame(
    ws: &Entity<Workspace>,
    cx: &mut VisualTestContext,
    change: impl FnOnce(&mut Workspace, &mut Window, &mut Context<Workspace>) + 'static,
) {
    cx.update(|window, cx| {
        ws.update(cx, |w, cx| {
            change(w, window, cx);
            open_context_menu(w, window, cx);
        })
    });
}

fn selection(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> Vec<PathBuf> {
    ws.read_with(cx, |w, _| w.selected_entries().into_iter().map(|e| e.path).collect())
}

#[gpui_kit::test]
fn fw12_shift_f10_opens_the_entry_menu_on_the_selection_and_escape_closes_it(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt", "b.txt", "c.txt"]);
    let (ws, cx) = open(cx, &env);
    press(&ws, cx, "down");
    press(&ws, cx, "shift-down");
    let selected = selection(&ws, cx);
    assert_eq!(selected.len(), 2);

    press(&ws, cx, "shift-f10");
    assert!(menu_item(cx, "Copy Path").is_some(), "the entry menu is open");
    assert!(menu_item(cx, "Batch Rename…").is_some(), "it acts on the whole selection");
    assert_eq!(selection(&ws, cx), selected, "opening the menu keeps the selection");

    press(&ws, cx, "escape");
    assert!(menu_item(cx, "Copy Path").is_none(), "Esc closes the menu");
    assert_eq!(selection(&ws, cx), selected);
    let list_focused = cx.update(|window, cx| ws.read(cx).pane_focus[0].is_focused(window));
    assert!(list_focused, "Esc gives the focus back to the list");
}

#[gpui_kit::test]
fn fw12_a_key_before_the_next_frame_opens_the_menu_on_the_new_selection(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt", "b.txt"]);
    let (ws, cx) = open(cx, &env);
    press(&ws, cx, "down");
    assert_eq!(selection(&ws, cx), [env.work().join("a.txt")]);

    // No frame between the selection change and the key: the last drawn focused row is a.txt.
    let b = env.work().join("b.txt");
    open_menu_without_a_frame(&ws, cx, move |w, _, _| w.tab_mut().select_only(&b));
    settle(&ws, cx);
    assert!(menu_item(cx, "Copy Path").is_some(), "the entry menu is open");
    assert_eq!(selection(&ws, cx), [env.work().join("b.txt")], "the menu is for b.txt, not the stale row");
}

#[gpui_kit::test]
fn fw12_after_a_pane_switch_the_menu_opens_in_the_new_pane(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt", "b.txt"]);
    let (ws, cx) = open(cx, &env);
    cx.dispatch_action(ToggleSplit);
    press(&ws, cx, "down");
    press(&ws, cx, "down");
    let (first, first_selection) = ws.read_with(cx, |w, _| (w.active_pane, w.tab().selection.clone()));
    assert!(!first_selection.is_empty());

    // No frame after the pane switch: the drawn row belongs to the first pane.
    let a = env.work().join("a.txt");
    open_menu_without_a_frame(&ws, cx, move |w, window, cx| {
        w.activate_pane(1 - first, window, cx);
        w.tab_mut().select_only(&a);
    });
    settle(&ws, cx);
    assert!(menu_item(cx, "Copy Path").is_some(), "the entry menu is open");
    ws.read_with(cx, |w, _| {
        assert_eq!(w.active_pane, 1 - first, "the other pane stays active");
        assert_eq!(w.panes[first].tab().selection, first_selection, "the first pane's selection is untouched");
    });
    assert_eq!(selection(&ws, cx), [env.work().join("a.txt")]);
}

#[gpui_kit::test]
fn fw12_ctrl_return_opens_the_entry_menu_in_icon_view(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt", "b.txt"]);
    let (ws, cx) = open(cx, &env);
    cx.dispatch_action(ViewIcons);
    press(&ws, cx, "right");
    press(&ws, cx, "right");
    assert_eq!(selection(&ws, cx), [env.work().join("b.txt")]);

    press(&ws, cx, "ctrl-enter");
    assert!(menu_item(cx, "Copy Path").is_some(), "the entry menu is open");
    assert!(menu_item(cx, "Rename").is_some(), "a single item gets Rename");
    assert_eq!(selection(&ws, cx), [env.work().join("b.txt")]);

    press(&ws, cx, "escape");
    assert!(menu_item(cx, "Copy Path").is_none(), "Esc closes the menu");
}

#[gpui_kit::test]
fn fw12_without_a_selection_the_folder_menu_opens(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let (ws, cx) = open(cx, &env);
    assert!(selection(&ws, cx).is_empty());

    press(&ws, cx, "shift-f10");
    assert!(menu_item(cx, "New Folder").is_some(), "the folder menu is open");
    assert!(menu_item(cx, "Copy Path").is_none(), "no entry items");
    assert!(selection(&ws, cx).is_empty(), "no row got selected");
}

#[gpui_kit::test]
fn fw12_shift_f10_opens_the_entry_menu_on_a_search_result(cx: &mut TestAppContext) {
    let env = Env::new(&["plain.txt", "note.txt"]);
    let note = env.work().join("note.txt");
    let (ws, cx) = open(cx, &env);
    ws.update(cx, |w, cx| {
        w.search.scope = crate::ui::browser::search::Scope::Recursive;
        crate::ui::browser::search::run_search(w, "note".into(), cx);
    });
    settle_until(&ws, cx, "search finished", |cx| ws.read_with(cx, |w, _| !w.search.running && !w.search.results.is_empty()));
    let n = note.clone();
    ws.update(cx, move |w, cx| {
        w.tab_mut().select_only(&n);
        cx.notify();
    });

    press(&ws, cx, "shift-f10");
    assert!(menu_item(cx, "Show in Enclosing Folder").is_some(), "the result's entry menu is open");
    assert_eq!(selection(&ws, cx), [note]);
}
