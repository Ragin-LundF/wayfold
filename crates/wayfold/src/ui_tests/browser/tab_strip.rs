//! TB-01: reordering tabs (keys, menu, drag) and tab colors, which survive a restart.
//! NW-105: moving a tab into the other pane of a split.

use super::harness::{Env, keys, menu_item, open, settle, settle_until, start};
use crate::app::actions::{MoveTabRight, ToggleSplit, ViewColumns};
use crate::app::state::{Session, TabId, ViewMode};
use crate::ui::shell::workspace::Workspace;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{Entity, Modifiers, MouseButton, MouseDownEvent, MouseUpEvent, Pixels, Point, TestAppContext, VisualTestContext};
use wayfold_core::fs::tags::color_index;
use wayfold_core::store::storage;

fn tab_ids(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> (Vec<TabId>, TabId) {
    ws.read_with(cx, |w, _| (w.pane().tabs.iter().map(|t| t.id).collect(), w.tab().id))
}

fn tab_center(cx: &mut VisualTestContext, id: TabId) -> Point<Pixels> {
    cx.update(|window, cx| window.render_frame(cx));
    cx.debug_bounds(format!("tab-{}", id.0).leak()).expect("tab is drawn").center()
}

fn tab_menu(ws: &Entity<Workspace>, cx: &mut VisualTestContext, id: TabId, choice: &str) {
    open_tab_menu(ws, cx, id);
    let item = menu_item(cx, choice).unwrap_or_else(|| panic!("{choice} is in the tab menu"));
    cx.simulate_click(item.bounds().center(), Modifiers::none());
    settle(ws, cx);
}

fn open_tab_menu(ws: &Entity<Workspace>, cx: &mut VisualTestContext, id: TabId) {
    let position = tab_center(cx, id);
    cx.simulate_event(MouseDownEvent {
        button: MouseButton::Right,
        position,
        modifiers: Modifiers::none(),
        click_count: 1,
        first_mouse: false,
    });
    cx.simulate_event(MouseUpEvent { button: MouseButton::Right, position, modifiers: Modifiers::none(), click_count: 1 });
    settle(ws, cx);
}

#[gpui_kit::test]
fn tb01_move_tab_left_and_right_keep_the_tab_active_and_stop_at_the_ends(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let (ws, cx) = open(cx, &env);
    keys(&ws, cx, "cmd-t cmd-t");
    let (ids, active) = tab_ids(&ws, cx);
    let [a, b, c] = ids[..] else { panic!("three tabs") };
    assert_eq!(active, c);

    keys(&ws, cx, "ctrl-shift-pageup");
    assert_eq!(tab_ids(&ws, cx), (vec![a, c, b], c));
    keys(&ws, cx, "ctrl-shift-pageup ctrl-shift-pageup");
    assert_eq!(tab_ids(&ws, cx), (vec![c, a, b], c), "the first tab stays first");

    cx.dispatch_action(MoveTabRight);
    settle(&ws, cx);
    assert_eq!(tab_ids(&ws, cx), (vec![a, c, b], c));

    tab_menu(&ws, cx, b, "Move Tab Left");
    assert_eq!(tab_ids(&ws, cx), (vec![a, b, c], c), "the menu moves the clicked tab, the active one stays");
    tab_menu(&ws, cx, a, "Close Tab");
    assert_eq!(tab_ids(&ws, cx), (vec![b, c], c));
}

#[gpui_kit::test]
fn tb01_dragging_a_tab_onto_another_moves_it_there_and_a_click_still_activates(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let (ws, cx) = open(cx, &env);
    keys(&ws, cx, "cmd-t cmd-t");
    let [a, b, c] = tab_ids(&ws, cx).0[..] else { panic!("three tabs") };

    let (from, to) = (tab_center(cx, c), tab_center(cx, a));
    cx.update(|window, cx| window.drag(from, to, cx));
    settle(&ws, cx);
    assert_eq!(tab_ids(&ws, cx), (vec![c, a, b], c));

    let (from, to) = (tab_center(cx, b), tab_center(cx, c));
    cx.update(|window, cx| window.drag(from, to, cx));
    settle(&ws, cx);
    assert_eq!(tab_ids(&ws, cx), (vec![b, c, a], c), "dragging an inactive tab keeps the active one");

    let click_at = tab_center(cx, b);
    cx.simulate_click(click_at, Modifiers::none());
    settle(&ws, cx);
    assert_eq!(tab_ids(&ws, cx), (vec![b, c, a], b), "a click without movement activates the tab");
}

#[gpui_kit::test]
fn tb01_a_tab_color_is_set_from_the_tab_menu_and_survives_a_restart(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let (ws, vcx) = open(cx, &env);
    keys(&ws, vcx, "cmd-t");
    let [first, second] = tab_ids(&ws, vcx).0[..] else { panic!("two tabs") };
    let blue = color_index("Blue");

    tab_menu(&ws, vcx, first, "Red");
    tab_menu(&ws, vcx, first, "Blue");
    let colors = |ws: &Entity<Workspace>, cx: &mut VisualTestContext| {
        ws.read_with(cx, |w, _| w.pane().tabs.iter().map(|t| t.color).collect::<Vec<_>>())
    };
    assert_eq!(colors(&ws, vcx), [blue, None]);
    tab_menu(&ws, vcx, second, "Green");
    tab_menu(&ws, vcx, second, "No Color");
    assert_eq!(colors(&ws, vcx), [blue, None]);
    vcx.update(|window, cx| window.render_frame(cx));
    assert!(vcx.debug_bounds(format!("tab-color-{}", first.0).leak()).is_some(), "a colored tab is drawn tinted");
    assert!(vcx.debug_bounds(format!("tab-color-{}", second.0).leak()).is_none(), "an uncolored tab is not");
    settle_until(&ws, vcx, "colors saved", |_| storage::load::<Session>("session").panes[0].tabs.iter().map(|t| t.color).eq([blue, None]));

    let (restarted, vcx) = start(cx);
    assert_eq!(colors(&restarted, vcx), [blue, None]);
}

/// Each pane's tab ids and active tab id, and the active pane.
fn panes(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> (Vec<(Vec<TabId>, TabId)>, usize) {
    ws.read_with(cx, |w, _| (w.panes.iter().map(|p| (p.tabs.iter().map(|t| t.id).collect(), p.tab().id)).collect(), w.active_pane))
}

/// Pane 0 with `tabs` tabs (the last one active), and pane 1 with one tab, active.
fn split<'a>(cx: &'a mut TestAppContext, env: &Env, tabs: usize) -> (Entity<Workspace>, &'a mut VisualTestContext, Vec<TabId>, TabId) {
    let (ws, cx) = open(cx, env);
    for _ in 1..tabs {
        keys(&ws, cx, "cmd-t");
    }
    let left = tab_ids(&ws, cx).0;
    cx.dispatch_action(ToggleSplit);
    settle(&ws, cx);
    let right = tab_ids(&ws, cx).1;
    (ws, cx, left, right)
}

fn drag(ws: &Entity<Workspace>, cx: &mut VisualTestContext, from: Point<Pixels>, to: Point<Pixels>) {
    cx.update(|window, cx| window.drag(from, to, cx));
    settle(ws, cx);
}

fn body_center(cx: &mut VisualTestContext, ix: usize) -> Point<Pixels> {
    cx.update(|window, cx| window.render_frame(cx));
    cx.update(|window, _| window.find(("pane-body", ix)).bounds().center())
}

#[gpui_kit::test]
fn nw105_a_tab_dropped_on_a_tab_of_the_other_pane_goes_before_it_and_takes_the_focus(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let (ws, cx, left, d) = split(cx, &env, 3);
    let [a, b, c] = left[..] else { panic!("three tabs") };
    ws.update_in(cx, |w, window, cx| w.activate_pane(0, window, cx));

    let (from, to) = (tab_center(cx, b), tab_center(cx, d));
    drag(&ws, cx, from, to);
    assert_eq!(panes(&ws, cx), (vec![(vec![a, c], c), (vec![b, d], b)], 1), "inserted once, before d; the source keeps c active");
    assert!(cx.update(|window, cx| ws.read(cx).pane_focus[1].is_focused(window)), "the target pane has the keyboard focus");
}

#[gpui_kit::test]
fn nw105_the_active_tab_dropped_on_the_other_panes_files_is_appended_and_its_neighbour_takes_over(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let (ws, cx, left, d) = split(cx, &env, 3);
    let [a, b, c] = left[..] else { panic!("three tabs") };

    let (from, to) = (tab_center(cx, c), body_center(cx, 1));
    drag(&ws, cx, from, to);
    assert_eq!(panes(&ws, cx), (vec![(vec![a, b], b), (vec![d, c], c)], 1));
}

#[gpui_kit::test]
fn nw105_moving_a_panes_only_tab_ends_the_split(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let (ws, cx, left, d) = split(cx, &env, 3);
    let [a, b, c] = left[..] else { panic!("three tabs") };

    let (from, to) = (tab_center(cx, d), tab_center(cx, a));
    drag(&ws, cx, from, to);
    assert_eq!(panes(&ws, cx), (vec![(vec![d, a, b, c], d)], 0));
}

#[gpui_kit::test]
fn nw105_moving_the_first_panes_only_tab_leaves_the_other_pane_as_pane_0(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let (ws, cx, left, b) = split(cx, &env, 1);
    keys(&ws, cx, "cmd-t");
    let c = tab_ids(&ws, cx).1;

    let (from, to) = (tab_center(cx, left[0]), tab_center(cx, c));
    drag(&ws, cx, from, to);
    assert_eq!(panes(&ws, cx), (vec![(vec![b, left[0], c], left[0])], 0));
    assert!(cx.update(|window, cx| ws.read(cx).pane_focus[0].is_focused(window)));
}

#[gpui_kit::test]
fn nw105_a_moved_tab_keeps_its_state_and_its_new_pane_survives_a_restart(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let (ws, vcx) = open(cx, &env);
    ws.update(vcx, |w, cx| w.navigate(env.root.clone(), cx));
    vcx.dispatch_action(ViewColumns);
    settle(&ws, vcx);
    let moved = tab_ids(&ws, vcx).1;
    keys(&ws, vcx, "cmd-t");
    tab_menu(&ws, vcx, moved, "Blue");
    vcx.dispatch_action(ToggleSplit);
    settle(&ws, vcx);
    let blue = color_index("Blue");

    let (from, to) = (tab_center(vcx, moved), body_center(vcx, 1));
    drag(&ws, vcx, from, to);
    let state = ws.read_with(vcx, |w, _| {
        let t = w.tab();
        (t.id, t.location.clone(), t.view, t.color, t.back.last().cloned())
    });
    assert_eq!(state, (moved, env.root.clone(), ViewMode::Columns, blue, Some(env.root.join("work"))));
    let saved = |s: &Session| s.panes.len() == 2 && s.panes[1].tabs.len() == 2 && s.panes[0].tabs.len() == 1;
    settle_until(&ws, vcx, "the move is saved", |_| saved(&storage::load::<Session>("session")));

    let (restarted, vcx) = start(cx);
    let tab = restarted.read_with(vcx, |w, _| {
        let t = &w.panes[1].tabs[1];
        (w.panes.len(), t.location.clone(), t.view, t.color)
    });
    assert_eq!(tab, (2, env.root.clone(), ViewMode::Columns, blue));
}

#[gpui_kit::test]
fn nw105_a_tab_dropped_on_its_own_panes_files_stays_put(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let (ws, cx, left, _) = split(cx, &env, 2);
    let before = panes(&ws, cx);

    let (from, to) = (tab_center(cx, left[0]), body_center(cx, 0));
    drag(&ws, cx, from, to);
    assert_eq!(panes(&ws, cx), before);
}

#[gpui_kit::test]
fn nw105_the_tab_menu_moves_a_tab_to_the_other_pane_only_in_split_view(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let (ws, cx) = open(cx, &env);
    keys(&ws, cx, "cmd-t");
    let [a, b] = tab_ids(&ws, cx).0[..] else { panic!("two tabs") };
    open_tab_menu(&ws, cx, a);
    assert!(menu_item(cx, "Move Tab Left").is_some(), "the menu is open");
    assert!(menu_item(cx, "Move Tab to Other Pane").is_none(), "a single pane has no other pane");
    keys(&ws, cx, "escape");

    cx.dispatch_action(ToggleSplit);
    settle(&ws, cx);
    let c = tab_ids(&ws, cx).1;
    tab_menu(&ws, cx, a, "Move Tab to Other Pane");
    assert_eq!(panes(&ws, cx), (vec![(vec![b], b), (vec![c, a], a)], 1));
}

#[gpui_kit::test]
fn t453_the_key_moves_the_active_tab_to_the_other_pane_which_becomes_active(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let (ws, cx, left, c) = split(cx, &env, 2);
    let [a, b] = left[..] else { panic!("two tabs") };
    ws.update_in(cx, |w, window, cx| w.activate_pane(0, window, cx));
    // A new tab opens on the Overview, which has no file list and so no split key context.
    ws.update(cx, |w, cx| w.navigate(env.root.clone(), cx));

    keys(&ws, cx, "cmd-alt-shift-right");
    assert_eq!(panes(&ws, cx), (vec![(vec![a], a), (vec![c, b], b)], 1), "appended to the right pane, which takes over");
    assert!(cx.update(|window, cx| ws.read(cx).pane_focus[1].is_focused(window)));

    keys(&ws, cx, "cmd-alt-shift-left");
    assert_eq!(panes(&ws, cx), (vec![(vec![a, b], b), (vec![c], c)], 0), "the other arrow moves it back");
}

#[gpui_kit::test]
fn t453_the_key_does_nothing_without_a_split(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let (ws, cx) = open(cx, &env);
    keys(&ws, cx, "cmd-t");
    ws.update(cx, |w, cx| w.navigate(env.root.clone(), cx));
    let before = panes(&ws, cx);

    keys(&ws, cx, "cmd-alt-shift-right cmd-alt-shift-left");
    assert_eq!(panes(&ws, cx), before);
}
