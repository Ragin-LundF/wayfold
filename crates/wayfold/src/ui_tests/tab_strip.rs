//! TB-01: reordering tabs (keys, menu, drag) and tab colors, which survive a restart.

use super::harness::{Env, keys, menu_item, open, settle, settle_until, start};
use crate::app::actions::MoveTabRight;
use crate::app::state::{Session, TabId};
use crate::ui::workspace::Workspace;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{Entity, Modifiers, MouseButton, MouseDownEvent, MouseUpEvent, Pixels, Point, TestAppContext, VisualTestContext};
use wayfold_core::fs::tags::color_index;
use wayfold_core::storage;

fn tab_ids(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> (Vec<TabId>, TabId) {
    ws.read_with(cx, |w, _| (w.pane().tabs.iter().map(|t| t.id).collect(), w.tab().id))
}

fn tab_center(cx: &mut VisualTestContext, id: TabId) -> Point<Pixels> {
    cx.update(|window, cx| window.render_frame(cx));
    cx.debug_bounds(format!("tab-{}", id.0).leak()).expect("tab is drawn").center()
}

fn tab_menu(ws: &Entity<Workspace>, cx: &mut VisualTestContext, id: TabId, choice: &str) {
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
    let item = menu_item(cx, choice).unwrap_or_else(|| panic!("{choice} is in the tab menu"));
    cx.simulate_click(item.bounds().center(), Modifiers::none());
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
