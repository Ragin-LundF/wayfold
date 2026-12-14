//! T-536: the View menu shows the frontmost window's options checked.

use super::harness::{Env, activate, open, settle};
use crate::app::actions::{ModeStack, ToggleHidden, ViewIcons};
use crate::ui::shell::windows;
use crate::ui::shell::workspace::{Start, Workspace};
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{Entity, OwnedMenuItem, TestAppContext, VisualTestContext};

/// The checked View menu items by label.
fn checked(cx: &mut VisualTestContext) -> Vec<String> {
    let menus = cx.update(|_, cx| cx.get_menus()).expect("menus set");
    let view = menus.into_iter().find(|m| m.name == "View").expect("View menu");
    view.items
        .into_iter()
        .filter_map(|item| match item {
            OwnedMenuItem::Action { name, checked: true, .. } => Some(name),
            _ => None,
        })
        .collect()
}

fn draw(ws: &Entity<Workspace>, cx: &mut VisualTestContext) {
    settle(ws, cx);
    cx.update(|window, cx| window.render_frame(cx));
    cx.run_until_parked();
}

#[gpui_kit::test]
fn view_menu_checks_follow_the_window_state(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let (ws, cx) = open(cx, &env);
    activate(&ws, cx);
    draw(&ws, cx);
    let before = checked(cx);
    for on in ["as List", "Glide", "Sort by Name", "Folders First", "Show/Hide Sidebar"] {
        assert!(before.iter().any(|c| c == on), "{on} is checked at the start: {before:?}");
    }
    for off in ["as Icons", "Stack", "Show/Hide Hidden Files", "Split View", "Refresh"] {
        assert!(!before.iter().any(|c| c == off), "{off} is not checked at the start");
    }

    cx.dispatch_action(ViewIcons);
    cx.dispatch_action(ToggleHidden);
    cx.dispatch_action(ModeStack);
    draw(&ws, cx);
    let after = checked(cx);
    for on in ["as Icons", "Stack", "Show/Hide Hidden Files", "Preview"] {
        assert!(after.iter().any(|c| c == on), "{on} is checked: {after:?}");
    }
    for off in ["as List", "Glide"] {
        assert!(!after.iter().any(|c| c == off), "{off} is no longer checked");
    }
}

#[gpui_kit::test]
fn view_menu_follows_the_frontmost_window(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let (first, cx) = open(cx, &env);
    draw(&first, cx);
    let (second_window, second) = cx.update(|_, cx| windows::open_main_window(cx, Start::Folder(env.work())));
    second.update(cx, |w, cx| w.set_view(crate::app::state::ViewMode::Icons, cx));
    let mut second_cx = VisualTestContext::from_window(second_window, cx);
    second_cx.update(|window, _| window.activate_window());
    draw(&second, &mut second_cx);
    assert!(checked(cx).contains(&"as Icons".to_string()), "the active second window shows icons");

    second_cx.deactivate_window();
    cx.update(|window, _| window.activate_window());
    draw(&first, cx);
    let list = checked(cx);
    assert!(list.contains(&"as List".to_string()) && !list.contains(&"as Icons".to_string()), "back to the first window: {list:?}");
}
