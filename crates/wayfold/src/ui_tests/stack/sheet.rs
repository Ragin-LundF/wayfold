//! TH-23 (R17): Stack's "Copy to ‹folder›…" opens a review sheet; Copy (Return) and Move run the shelf's transfer
//! through the queue, missing items are listed as skipped and not sent, Escape changes nothing.

use super::harness::{Env, dialog_open, keys, open, settle, settle_until};
use crate::app::actions::{AddToShelf, TogglePreviewMode};
use crate::app::settings_model::Mode;
use crate::ui::shell::workspace::Workspace;
use crate::ui::stack::shelf::ShelfStore;
use crate::ui_tests::fileops::file_commands::finish_dialog_exit;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AnyWindowHandle, AppContext as _, Entity, TestAppContext, VisualTestContext};
use std::path::{Path, PathBuf};

/// Puts `names` from `<root>/from` on the shelf and shows the empty `<root>/to` in Stack mode.
fn stack_of<'a>(env: &Env, names: &[&str], cx: &'a mut TestAppContext) -> (Entity<Workspace>, &'a mut VisualTestContext) {
    let (from, to) = (env.root.join("from"), env.root.join("to"));
    std::fs::create_dir(&from).unwrap();
    std::fs::create_dir(&to).unwrap();
    for name in names {
        std::fs::write(from.join(name), name.as_bytes()).unwrap();
    }
    let (ws, cx) = open(cx, env);
    ws.update(cx, |w, cx| w.choose_mode(Mode::Stack, cx));
    go(&ws, cx, &from);
    keys(&ws, cx, "cmd-a");
    cx.dispatch_action(AddToShelf);
    go(&ws, cx, &to);
    (ws, cx)
}

fn go(ws: &Entity<Workspace>, cx: &mut VisualTestContext, dir: &Path) {
    let dir = dir.to_path_buf();
    ws.update(cx, |w, cx| w.navigate(dir, cx));
    settle(ws, cx);
}

fn shelf(cx: &mut VisualTestContext) -> Vec<PathBuf> {
    cx.read(|cx| cx.global::<ShelfStore>().shelf.paths().to_vec())
}

fn transfers(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> usize {
    ws.read_with(cx, |w, _| w.transfers.len())
}

fn click(ws: &Entity<Workspace>, cx: &mut VisualTestContext, id: &'static str) {
    cx.update(|window, cx| {
        window.render_frame(cx);
        window.click(id, cx);
    });
    settle(ws, cx);
}

fn open_sheet(ws: &Entity<Workspace>, cx: &mut VisualTestContext) {
    click(ws, cx, "stack-transfer");
    assert!(dialog_open(cx), "the button opens the review sheet");
}

fn label(cx: &mut VisualTestContext, id: &'static str) -> Option<String> {
    cx.update(|window, cx| {
        window.render_frame(cx);
        window.try_find(id).and_then(|e| e.label().map(str::to_owned))
    })
}

fn drawn(cx: &mut VisualTestContext, selector: &str) -> bool {
    cx.update(|window, cx| window.render_frame(cx));
    cx.debug_bounds(selector.to_owned().leak()).is_some()
}

#[gpui_kit::test]
fn th23_return_copies_through_the_queue_and_the_shelf_keeps_its_items(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let (ws, cx) = stack_of(&env, &["a.txt", "b.txt"], cx);
    let (from, to) = (env.root.join("from"), env.root.join("to"));
    let before = shelf(cx);
    open_sheet(&ws, cx);
    assert_eq!(label(cx, "stack-sheet-count").as_deref(), Some("2 items go into this folder"));

    keys(&ws, cx, "enter");
    assert!(!dialog_open(cx));
    assert_eq!(transfers(&ws, cx), 1, "one transfer in the queue");
    settle_until(&ws, cx, "both copied", |_| to.join("a.txt").exists() && to.join("b.txt").exists());
    assert!(from.join("a.txt").exists() && from.join("b.txt").exists(), "a copy keeps the sources");
    assert_eq!(shelf(cx), before);
}

#[gpui_kit::test]
fn th23_move_moves(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let (ws, cx) = stack_of(&env, &["a.txt"], cx);
    let (from, to) = (env.root.join("from"), env.root.join("to"));
    open_sheet(&ws, cx);

    click(&ws, cx, "stack-sheet-move");
    settle_until(&ws, cx, "a moved", |_| to.join("a.txt").exists() && !from.join("a.txt").exists());
    assert_eq!(shelf(cx), [from.join("a.txt")], "the shelf keeps the reference");
}

#[gpui_kit::test]
fn th23_a_missing_item_is_listed_as_skipped_and_not_sent(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let (ws, cx) = stack_of(&env, &["a.txt", "gone.txt"], cx);
    let (from, to) = (env.root.join("from"), env.root.join("to"));
    std::fs::remove_file(from.join("gone.txt")).unwrap();
    open_sheet(&ws, cx);
    assert!(drawn(cx, "stack-sheet-skipped-gone.txt"), "the sheet lists the missing item as skipped");
    assert_eq!(label(cx, "stack-sheet-count").as_deref(), Some("1 item goes into this folder"));

    keys(&ws, cx, "enter");
    settle_until(&ws, cx, "a copied", |_| to.join("a.txt").exists());
    assert!(!to.join("gone.txt").exists());
    assert_eq!(shelf(cx).len(), 2, "the missing item stays on the shelf");
}

#[gpui_kit::test]
fn th23_escape_changes_nothing_and_existing_names_are_listed(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let to = env.root.join("to");
    let (ws, cx) = stack_of(&env, &["a.txt", "b.txt"], cx);
    std::fs::write(to.join("a.txt"), b"older").unwrap();
    open_sheet(&ws, cx);
    assert!(drawn(cx, "stack-sheet-exists-a.txt"), "a name the folder already has is listed");
    assert!(!drawn(cx, "stack-sheet-exists-b.txt"));

    keys(&ws, cx, "escape");
    assert!(!dialog_open(cx));
    assert_eq!(transfers(&ws, cx), 0);
    assert!(!to.join("b.txt").exists());
    assert_eq!(std::fs::read(to.join("a.txt")).unwrap(), b"older");
}

#[gpui_kit::test]
fn th23_a_read_only_destination_disables_copy_and_move_with_the_reason(cx: &mut TestAppContext) {
    use std::os::unix::fs::PermissionsExt as _;
    let env = Env::new(&[]);
    let to = env.root.join("to");
    let (ws, cx) = stack_of(&env, &["a.txt"], cx);
    std::fs::set_permissions(&to, std::fs::Permissions::from_mode(0o555)).unwrap();
    open_sheet(&ws, cx);
    let reason = label(cx, "stack-sheet-blocked");
    keys(&ws, cx, "enter");
    let (still_open, queued) = (dialog_open(cx), transfers(&ws, cx));
    // Writable again before asserting, so a failure cannot leave the folder locked.
    std::fs::set_permissions(&to, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(reason.as_deref(), Some("You can't add items to “to”"));
    assert!(still_open, "Return does nothing while blocked");
    assert_eq!(queued, 0);
}

fn list_focused(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> bool {
    let focus = ws.read_with(cx, |w, _| w.pane_focus[w.active_pane].clone());
    cx.update(|window, _| focus.is_focused(window))
}

/// Moves the shown Stack into the floating panel window and returns it.
fn to_panel(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> AnyWindowHandle {
    cx.dispatch_action(TogglePreviewMode);
    settle(ws, cx);
    ws.read_with(cx, |w, _| w.preview_window).expect("the preview moved into the panel window")
}

fn click_in(ws: &Entity<Workspace>, cx: &mut VisualTestContext, panel: AnyWindowHandle, id: &'static str) {
    cx.update_window(panel, |_, window, cx| {
        window.render_frame(cx);
        window.click(id, cx);
    })
    .unwrap();
    settle(ws, cx);
}

#[gpui_kit::test]
fn th23_skipped_lists_folders_holding_the_destination_and_items_already_there(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let to = env.root.join("to");
    let (ws, cx) = stack_of(&env, &["a.txt"], cx);
    std::fs::write(to.join("here.txt"), b"here").unwrap();
    cx.update(|_, cx| crate::ui::stack::shelf::update_shelf(cx, |s| _ = s.add([&to, &to.join("here.txt")])));
    open_sheet(&ws, cx);
    assert!(drawn(cx, "stack-sheet-skipped-to"), "a folder the destination lies in is skipped");
    assert!(drawn(cx, "stack-sheet-skipped-here.txt"), "an item already in the destination is skipped");
    assert_eq!(label(cx, "stack-sheet-count").as_deref(), Some("1 item goes into this folder"));
}

#[gpui_kit::test]
fn th23_focus_after_escape_and_after_copy(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let to = env.root.join("to");
    let (ws, cx) = stack_of(&env, &["a.txt"], cx);
    // The click focuses the Stack (its Cmd+Z undoes shelf changes); the sheet opens once the check is back.
    let clicked = cx.update(|window, cx| {
        window.render_frame(cx);
        window.click("stack-transfer", cx);
        window.focused(cx)
    });
    settle(&ws, cx);
    assert!(dialog_open(cx));
    keys(&ws, cx, "escape");
    finish_dialog_exit(cx);
    assert!(clicked.is_some() && cx.update(|window, cx| window.focused(cx)) == clicked, "Escape gives the keys back to the Stack");

    open_sheet(&ws, cx);
    click(&ws, cx, "stack-sheet-copy");
    finish_dialog_exit(cx);
    settle_until(&ws, cx, "a copied", |_| to.join("a.txt").exists());
    assert!(list_focused(&ws, cx), "after Copy the list has the keys, so Cmd+Z undoes it");
}

#[gpui_kit::test]
fn th23_return_on_a_focused_cancel_button_still_copies(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let to = env.root.join("to");
    let (ws, cx) = stack_of(&env, &["a.txt"], cx);
    open_sheet(&ws, cx);
    let mut presses = 0;
    while cx.update(|window, cx| {
        window.render_frame(cx);
        window.find("stack-sheet-cancel").focused()
    }) != Some(true)
    {
        assert!(presses < 10, "Tab never reached Cancel");
        keys(&ws, cx, "tab");
        presses += 1;
    }
    // As in the other dialogs, Return is the dialog's Confirm (Copy), whichever button has the focus.
    cx.update(|window, cx| window.press("enter", cx));
    settle_until(&ws, cx, "a copied", |_| to.join("a.txt").exists());
    assert!(!dialog_open(cx));
}

#[gpui_kit::test]
fn th23_in_the_floating_panel_the_sheet_opens_in_the_main_window_and_copies_into_the_reviewed_folder(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let (to, other) = (env.root.join("to"), env.root.join("other"));
    std::fs::create_dir(&other).unwrap();
    let (ws, cx) = stack_of(&env, &["a.txt"], cx);
    let panel = to_panel(&ws, cx);
    click_in(&ws, cx, panel, "stack-transfer");
    assert!(dialog_open(cx), "the sheet opens in the main window");

    // The main window's tab moves on before Copy: the files still go where the sheet said.
    go(&ws, cx, &other);
    keys(&ws, cx, "enter");
    settle_until(&ws, cx, "a copied", |_| to.join("a.txt").exists());
    assert!(!other.join("a.txt").exists());
}

#[gpui_kit::test]
fn th23_add_selection_works_in_the_floating_panel(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let (ws, cx) = stack_of(&env, &[], cx);
    let more = env.root.join("more");
    std::fs::create_dir(&more).unwrap();
    std::fs::write(more.join("c.txt"), b"c").unwrap();
    go(&ws, cx, &more);
    keys(&ws, cx, "down");
    let panel = to_panel(&ws, cx);
    click_in(&ws, cx, panel, "stack-add");
    assert_eq!(shelf(cx), [more.join("c.txt")]);
}
