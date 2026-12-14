//! U16: drop handlers. A real OS drag is not reachable headless, so the tests call
//! `Workspace::drop_paths`, the single function every `on_drop` listener (folder row, icon tile,
//! pane) forwards to. Temp dirs share one volume, so drops are moves. T-546 drags rows with real mouse events, as
//! the payload is built by the pane that draws the row.

use super::harness::{Env, keys, names, open, settle, settle_until};
use super::transfers::{put_on_clipboard, wait_state};
use crate::app::actions::{ToggleSplit, ViewIcons};
use crate::ui::browser::clipboard::ClipMode;
use crate::ui::shell::workspace::Workspace;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    Entity, Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, PlatformInput, Point, TestAppContext,
    VisualTestContext,
};
use std::path::PathBuf;
use wayfold_core::ops::{TransferMode, TransferState};

fn drop_on(ws: &Entity<Workspace>, cx: &mut VisualTestContext, paths: Vec<PathBuf>, dest: PathBuf) {
    ws.update_in(cx, |w, window, cx| w.drop_paths(paths, dest, window, cx));
}

fn job_count(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> usize {
    ws.read_with(cx, |w, _| w.transfers.len())
}

fn assert_refused(ws: &Entity<Workspace>, cx: &mut VisualTestContext) {
    assert_eq!(job_count(ws, cx), 0);
    assert_eq!(ws.read_with(cx, |w, _| w.status.clone()).as_deref(), Some(INSIDE_ITSELF));
}

const INSIDE_ITSELF: &str = "A folder can't be put inside itself";

#[gpui_kit::test]
fn u16_drop_files_on_a_folder_row_moves_them_into_it(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt", "b.txt"]);
    let sub = env.work().join("sub");
    std::fs::create_dir(&sub).unwrap();
    let (ws, cx) = open(cx, &env);

    drop_on(&ws, cx, vec![env.work().join("a.txt"), env.work().join("b.txt")], sub.clone());
    wait_state(&ws, cx, 0, TransferState::Completed);

    assert_eq!(ws.read_with(cx, |w, _| w.transfers[0].mode), TransferMode::Move);
    assert!(sub.join("a.txt").exists() && sub.join("b.txt").exists());
    settle_until(&ws, cx, "listing without moved files", |cx| names(&ws, cx) == ["sub"]);
}

#[gpui_kit::test]
fn u16_drop_on_the_pane_moves_into_its_folder(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let outside = env.root.join("home/c.txt");
    std::fs::write(&outside, b"x").unwrap();
    let (ws, cx) = open(cx, &env);

    // The pane's listener drops into the active tab's location.
    let dest = ws.read_with(cx, |w, _| w.tab().location.clone());
    drop_on(&ws, cx, vec![outside.clone()], dest);
    wait_state(&ws, cx, 0, TransferState::Completed);

    assert!(!outside.exists());
    settle_until(&ws, cx, "dropped file listed", |cx| names(&ws, cx) == ["c.txt"]);
}

#[gpui_kit::test]
fn u16_drop_on_itself_or_its_own_folder_starts_no_job(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let sub = env.work().join("sub");
    std::fs::create_dir(&sub).unwrap();
    let (ws, cx) = open(cx, &env);

    drop_on(&ws, cx, vec![sub.clone()], sub.clone());
    drop_on(&ws, cx, vec![env.work().join("a.txt")], env.work());

    assert_eq!(job_count(&ws, cx), 0);
    assert!(sub.is_dir() && env.work().join("a.txt").exists());
}

#[gpui_kit::test]
fn u16_drop_folder_on_its_own_child_is_refused_without_a_job(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let sub = env.work().join("sub");
    std::fs::create_dir_all(sub.join("inner")).unwrap();
    let (ws, cx) = open(cx, &env);

    drop_on(&ws, cx, vec![sub.clone()], sub.join("inner"));

    assert_refused(&ws, cx);
    assert!(sub.join("inner").is_dir() && !sub.join("inner/sub").exists());
}

#[gpui_kit::test]
fn u16_drop_folder_on_a_sibling_with_the_same_name_prefix_moves_it(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let (foo, foobar) = (env.work().join("foo"), env.work().join("foobar"));
    std::fs::create_dir(&foo).unwrap();
    std::fs::create_dir(&foobar).unwrap();
    let (ws, cx) = open(cx, &env);

    drop_on(&ws, cx, vec![foo.clone()], foobar.clone());
    wait_state(&ws, cx, 0, TransferState::Completed);

    assert!(foobar.join("foo").is_dir() && !foo.exists());
}

#[gpui_kit::test]
fn u16_paste_after_cut_inside_the_cut_folder_is_refused(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let sub = env.work().join("sub");
    std::fs::create_dir_all(sub.join("inner")).unwrap();
    let (ws, cx) = open(cx, &env);
    put_on_clipboard(&ws, cx, ClipMode::Cut, sub.clone());
    ws.update(cx, |w, cx| w.navigate(sub.join("inner"), cx));

    keys(&ws, cx, "cmd-v");

    assert_refused(&ws, cx);
    assert!(!sub.join("inner/sub").exists());
}

#[gpui_kit::test]
fn u16_drop_refuses_the_whole_drop_when_one_folder_would_go_inside_itself(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let sub = env.work().join("sub");
    std::fs::create_dir_all(sub.join("inner")).unwrap();
    let (ws, cx) = open(cx, &env);

    drop_on(&ws, cx, vec![env.work().join("a.txt"), sub.clone()], sub.join("inner"));

    assert_refused(&ws, cx);
    assert!(env.work().join("a.txt").exists() && !sub.join("inner/a.txt").exists());
}

#[gpui_kit::test]
fn u16_drop_folder_on_its_child_reached_through_a_symlink_is_refused(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let sub = env.work().join("sub");
    std::fs::create_dir_all(sub.join("inner")).unwrap();
    std::os::unix::fs::symlink(&sub, env.work().join("link")).unwrap();
    let (ws, cx) = open(cx, &env);

    drop_on(&ws, cx, vec![sub.clone()], env.work().join("link/inner"));

    assert_refused(&ws, cx);
}

#[gpui_kit::test]
fn u16_drop_folder_given_with_the_wrong_case_on_its_child_is_refused(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let foo = env.work().join("Foo");
    std::fs::create_dir_all(foo.join("inner")).unwrap();
    let wrong_case = env.work().join("FOO");
    if !wrong_case.exists() {
        println!("skipped: the temp filesystem is case-sensitive");
        return;
    }
    let (ws, cx) = open(cx, &env);

    drop_on(&ws, cx, vec![wrong_case], foo.join("inner"));

    assert_refused(&ws, cx);
    assert!(foo.join("inner").is_dir() && !foo.join("inner/FOO").exists());
}

/// A drag whose first move comes before the next frame, as a quick drag in the app does: the drag starts with the
/// payload of the frame drawn while the other pane was still active (`window.drag` draws after the mouse-down).
fn quick_drag(cx: &mut VisualTestContext, from: Point<Pixels>, to: Point<Pixels>) {
    let none = Modifiers::none();
    let moved = |position| PlatformInput::MouseMove(MouseMoveEvent { position, pressed_button: Some(MouseButton::Left), modifiers: none });
    cx.update(|window, cx| {
        window.render_frame(cx);
        let down = MouseDownEvent { button: MouseButton::Left, position: from, modifiers: none, click_count: 1, first_mouse: false };
        window.dispatch_event(PlatformInput::MouseDown(down), cx);
        window.dispatch_event(moved(from + (to - from) / 2.), cx);
        window.render_frame(cx);
        window.dispatch_event(moved(to), cx);
        window.render_frame(cx);
        let up = MouseUpEvent { button: MouseButton::Left, position: to, modifiers: none, click_count: 1 };
        window.dispatch_event(PlatformInput::MouseUp(up), cx);
    });
}

/// T-546: split view with a.. selected in pane 0 (active) and b1-b3 of b1-b4 in pane 1; dragging b2 from pane 1 onto
/// its folder `dest` moves b1-b3, and nothing of pane 0's selection.
fn drag_the_inactive_panes_selection(cx: &mut TestAppContext, icons: bool) {
    let env = Env::new(&["a1", "a2", "a3"]);
    let other = env.root.join("other");
    let dest = other.join("dest");
    std::fs::create_dir_all(&dest).unwrap();
    for name in ["b1", "b2", "b3", "b4"] {
        std::fs::write(other.join(name), b"x").unwrap();
    }
    let (ws, cx) = open(cx, &env);
    cx.dispatch_action(ToggleSplit);
    ws.update(cx, |w, cx| w.navigate(other.clone(), cx));
    settle(&ws, cx);
    if icons {
        cx.dispatch_action(ViewIcons);
    }
    ws.update_in(cx, |w, window, cx| {
        let pane1 = w.panes[1].tab_mut();
        pane1.select_only(&other.join("b1"));
        pane1.toggle(&other.join("b2"));
        pane1.toggle(&other.join("b3"));
        w.activate_pane(0, window, cx);
        w.tab_mut().select_only(&env.work().join("a1"));
        w.tab_mut().toggle(&env.work().join("a2"));
    });
    if icons {
        cx.dispatch_action(ViewIcons);
    }
    settle(&ws, cx);
    assert_eq!(ws.read_with(cx, |w, _| w.active_pane), 0);

    let item = if icons { "icon-tile" } else { "list-row" };
    cx.update(|window, cx| window.render_frame(cx));
    let from = cx.debug_bounds(format!("{item}-b2").leak()).expect("b2 drawn in pane 1").center();
    let to = cx.debug_bounds(format!("{item}-dest").leak()).expect("dest drawn in pane 1").center();
    quick_drag(cx, from, to);

    wait_state(&ws, cx, 0, TransferState::Completed);
    let mut in_dest: Vec<String> =
        std::fs::read_dir(&dest).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
    in_dest.sort();
    assert_eq!(in_dest, ["b1", "b2", "b3"], "only pane 1's selection moved");
    assert!(other.join("b4").exists());
    assert!(["a1", "a2", "a3"].iter().all(|n| env.work().join(n).exists()), "pane 0's selection stays");
}

#[gpui_kit::test]
fn a_list_drag_from_the_inactive_pane_moves_that_panes_selection(cx: &mut TestAppContext) {
    drag_the_inactive_panes_selection(cx, false);
}

#[gpui_kit::test]
fn an_icon_drag_from_the_inactive_pane_moves_that_panes_selection(cx: &mut TestAppContext) {
    drag_the_inactive_panes_selection(cx, true);
}
