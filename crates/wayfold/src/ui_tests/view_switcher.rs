//! RD-07: the per-pane view switcher, the "⋯ View options" menu and the tab strip with one tab.

use super::harness::{Env, keys, menu_item, names, open, set_ui_size, settle};
use crate::app::actions::ToggleSplit;
use crate::app::settings_model::UiSize;
use crate::app::state::{SortKey, ViewMode};
use crate::ui::workspace::Workspace;
use gpui_kit::test::{TestQueryExt as _, TestWindowExt as _};
use gpui_kit::{Entity, Modifiers, Role, TestAppContext, VisualTestContext};

fn split_with_left_active(ws: &Entity<Workspace>, cx: &mut VisualTestContext) {
    cx.dispatch_action(ToggleSplit);
    settle(ws, cx);
    ws.update_in(cx, |w, window, cx| w.activate_pane(0, window, cx));
    settle(ws, cx);
}

fn views(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> (ViewMode, ViewMode) {
    ws.read_with(cx, |w, _| (w.panes[0].tab().view, w.panes[1].tab().view))
}

fn click_menu_item(ws: &Entity<Workspace>, cx: &mut VisualTestContext, label: &str) {
    let item = menu_item(cx, label).unwrap_or_else(|| panic!("{label} is in the menu"));
    cx.simulate_click(item.bounds().center(), Modifiers::none());
    settle(ws, cx);
}

fn open_view_options(ws: &Entity<Workspace>, cx: &mut VisualTestContext, pane: usize) {
    cx.update(|window, cx| {
        window.render_frame(cx);
        window.click(("view-options", pane), cx);
    });
    settle(ws, cx);
}

#[gpui_kit::test]
fn rd07_columns_in_the_right_pane_changes_only_that_pane_and_activates_it(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let (ws, cx) = open(cx, &env);
    split_with_left_active(&ws, cx);
    let before = views(&ws, cx);
    assert_ne!(before.1, ViewMode::Columns, "precondition: the right pane is not in columns");

    cx.update(|window, cx| {
        window.render_frame(cx);
        window.click(("view-columns", 1usize), cx);
    });
    settle(&ws, cx);

    assert_eq!(views(&ws, cx), (before.0, ViewMode::Columns));
    assert_eq!(ws.read_with(cx, |w, _| w.active_pane), 1, "the click made the right pane active");
    let (left, right) = cx.update(|window, cx| {
        window.render_frame(cx);
        (window.find(("view-columns", 0usize)), window.find(("view-columns", 1usize)))
    });
    assert_eq!((left.checked(), right.checked()), (Some(false), Some(true)), "the pressed state follows each pane's own tab");
    assert_eq!(right.description(), Some("Columns ⌘3"), "the tooltip shows the bound key");
}

#[gpui_kit::test]
fn rd07_view_options_apply_to_the_pane_they_open_from_and_toggle_hidden_files(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt", ".secret"]);
    let (ws, cx) = open(cx, &env);
    assert_eq!(names(&ws, cx), ["a.txt"]);
    split_with_left_active(&ws, cx);

    open_view_options(&ws, cx, 1);
    let labels = cx.update(|window, cx| {
        window.render_frame(cx);
        window.find_all_by_role(Role::MenuItem).iter().filter_map(|item| item.label().map(str::to_owned)).collect::<Vec<_>>()
    });
    let expected = [
        "Sort by Name",
        "Sort by Size",
        "Sort by Kind",
        "Sort by Date Modified",
        "Group by kind",
        "Folders first",
        "Hidden files",
        "System files",
        "File extensions",
        "Size column",
        "Kind column",
        "Modified column",
        "Calculate all sizes",
        "Changed while an agent ran",
    ];
    assert_eq!(labels, expected, "the view rows moved to the switcher, every other option stays");
    click_menu_item(&ws, cx, "Sort by Size");
    let sorts = ws.read_with(cx, |w, _| (w.active_pane, w.panes[0].tab().sort.key, w.panes[1].tab().sort.key));
    assert_eq!(sorts, (1, SortKey::Name, SortKey::Size), "the right pane's menu sorts the right pane");

    open_view_options(&ws, cx, 1);
    click_menu_item(&ws, cx, "Hidden files");
    assert!(names(&ws, cx).iter().any(|n| n == ".secret"), "hidden files show");
}

#[gpui_kit::test]
fn rd07_the_tab_strip_shows_only_with_several_tabs_or_in_split(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let (ws, cx) = open(cx, &env);
    let strip_shown = |cx: &mut VisualTestContext| {
        cx.update(|window, cx| window.render_frame(cx));
        cx.debug_bounds("tabs-0").is_some()
    };
    assert!(!strip_shown(cx), "one tab in one pane needs no strip");

    keys(&ws, cx, "cmd-t");
    assert!(strip_shown(cx), "⌘T shows the strip");
    keys(&ws, cx, "cmd-w");
    assert!(!strip_shown(cx), "back to one tab hides it again");

    cx.dispatch_action(ToggleSplit);
    settle(&ws, cx);
    assert!(strip_shown(cx), "split view keeps the strips");
}

/// RD-20: the inactive pane keeps the room of the active pane's accent line, so tab rows and headers line up.
#[gpui_kit::test]
fn rd20_split_panes_line_up_their_tab_rows_and_headers_whichever_is_active(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let (ws, cx) = open(cx, &env);
    split_with_left_active(&ws, cx);
    for active in [0, 1] {
        ws.update_in(cx, |w, window, cx| w.activate_pane(active, window, cx));
        settle(&ws, cx);
        cx.update(|window, cx| window.render_frame(cx));
        for (left, right) in [("tabs-0", "tabs-1"), ("pane-header-0", "pane-header-1")] {
            let top = |cx: &mut VisualTestContext, id| cx.debug_bounds(id).unwrap_or_else(|| panic!("{id} is drawn")).origin.y;
            assert_eq!(top(cx, left), top(cx, right), "{left} and {right} with pane {active} active");
        }
    }
}

/// RD-22: the view switcher and View options are as big as the title bar buttons and stay inside the header row.
#[gpui_kit::test]
fn rd22_pane_header_buttons_match_the_title_bar_buttons_at_every_text_size(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let (_ws, cx) = open(cx, &env);
    for size in [UiSize::Small, UiSize::Standard, UiSize::Large] {
        set_ui_size(cx, size);
        let (title, list, options) = cx.update(|window, _| {
            (
                window.find("sidebar-toggle").bounds(),
                window.find(("view-list", 0usize)).bounds(),
                window.find(("view-options", 0usize)).bounds(),
            )
        });
        let header = cx.debug_bounds("pane-header-0").expect("the header row is drawn");
        for button in [list, options] {
            assert_eq!(button.size, title.size, "{size:?}: header button {button:?} vs title bar button {title:?}");
            assert!(
                button.top() >= header.top() && button.bottom() <= header.bottom(),
                "{size:?}: {button:?} leaves the header {header:?}"
            );
        }
    }
}
