//! RD-07: the per-pane view switcher, the "⋯ View options" menu and the tab strip with one tab.

use super::harness::{Env, dialog_open, keys, menu_item, names, open, set_ui_size, settle, settle_until};
use crate::app::actions::ToggleSplit;
use crate::app::settings_model::UiSize;
use crate::app::state::{SortKey, ViewMode};
use crate::ui::browser::search::Scope;
use crate::ui::shell::workspace::{Prefs, Workspace};
use gpui_kit::test::{TestQueryExt as _, TestWindowExt as _};
use gpui_kit::{Entity, Modifiers, Role, TestAppContext, VisualTestContext, px};
use std::time::Duration;
use wayfold_core::store::storage;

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
        "Group folders and files",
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

/// TH-08 replaces RD-Q10: the topline holds the view switcher and the filter, so the tab strip shows with one tab too.
#[gpui_kit::test]
fn rd07_the_tab_strip_shows_with_one_tab_several_tabs_and_in_split(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let (ws, cx) = open(cx, &env);
    let strip_shown = |cx: &mut VisualTestContext| {
        cx.update(|window, cx| window.render_frame(cx));
        cx.debug_bounds("tabs-0").is_some()
    };
    assert!(strip_shown(cx), "one tab in one pane shows its tab");

    keys(&ws, cx, "cmd-t");
    assert!(strip_shown(cx), "⌘T keeps the strip");
    keys(&ws, cx, "cmd-w");
    assert!(strip_shown(cx), "back to one tab keeps it");

    cx.dispatch_action(ToggleSplit);
    settle(&ws, cx);
    assert!(strip_shown(cx), "split view keeps the strips");
}

/// RD-20: tab rows and path rows of split panes line up; the active pane's accent is its border (TH-08).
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

/// RD-22: the topline and path row buttons are as big as the title bar buttons and stay inside their rows (TH-08).
#[gpui_kit::test]
fn rd22_pane_header_buttons_match_the_title_bar_buttons_at_every_text_size(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let (_ws, cx) = open(cx, &env);
    for size in [UiSize::Small, UiSize::Standard, UiSize::Large] {
        set_ui_size(cx, size);
        let (title, topline_buttons, path_row_buttons) = cx.update(|window, _| {
            let bounds = |id: &'static str| window.find((id, 0usize)).bounds();
            (
                window.find("sidebar-toggle").bounds(),
                ["view-list", "filter"].map(bounds),
                ["back", "fwd", "edit-path", "view-options"].map(bounds),
            )
        });
        let topline = cx.debug_bounds("topline-0").expect("the topline is drawn");
        let path_row = cx.debug_bounds("pane-header-0").expect("the path row is drawn");
        let rows = topline_buttons.map(|b| (b, topline)).into_iter().chain(path_row_buttons.map(|b| (b, path_row)));
        for (button, row) in rows {
            assert_eq!(button.size, title.size, "{size:?}: pane button {button:?} vs title bar button {title:?}");
            assert!(button.top() >= row.top() && button.bottom() <= row.bottom(), "{size:?}: {button:?} leaves its row {row:?}");
        }
    }
}

/// TH-08: the topline's filter button opens the ⌘F Search on its pane with the Filter scope, and leaves the
/// remembered scope alone until a search runs.
#[gpui_kit::test]
fn th08_the_filter_button_opens_search_with_the_filter_scope_on_its_pane(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let (ws, cx) = open(cx, &env);
    split_with_left_active(&ws, cx);
    ws.update(cx, |w, _| w.search.scope = Scope::Recursive);

    cx.update(|window, cx| {
        window.render_frame(cx);
        window.click(("filter", 1usize), cx);
    });
    settle(&ws, cx);

    assert!(dialog_open(cx), "the Search dialog opened");
    assert_eq!(ws.read_with(cx, |w, _| (w.active_pane, w.search.scope)), (1, Scope::Recursive), "nothing changed before a search");

    cx.simulate_input("a");
    keys(&ws, cx, "enter");
    let (scope, filters) = ws.read_with(cx, |w, _| (w.search.scope, [0, 1].map(|ix| w.panes[ix].tab().filter.clone())));
    assert_eq!(scope, Scope::Filter, "the dialog ran with the Filter scope");
    assert_eq!(filters, [String::new(), "a".to_owned()], "the right pane's folder is filtered");
}

/// R14: a 600 pt pane drops Kind (below 670 pt) and keeps Modified (above 510 pt); the view options say so, and one
/// click on Kind turns it on for good (stored in the prefs) until the user hides it again.
#[gpui_kit::test]
fn th08_a_600_pt_pane_hides_kind_but_keeps_an_explicitly_shown_column(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let (ws, cx) = open(cx, &env);
    // Narrow columns, so only the pane width rule can drop one.
    ws.update(cx, |w, _| w.prefs.list_columns = [200., 60., 60., 60.]);
    let surface_w = |cx: &mut VisualTestContext| {
        cx.update(|window, cx| window.render_frame(cx));
        cx.debug_bounds("topline-0").expect("the topline is drawn").size.width
    };
    // The sidebar's width follows the window's, so close in on the target in a few steps.
    for _ in 0..4 {
        let window_w = cx.update(|window, _| window.viewport_size().width);
        let target = window_w + px(600.) - surface_w(cx);
        cx.simulate_resize(gpui_kit::size(target, px(700.)));
        settle(&ws, cx);
    }
    assert_eq!(surface_w(cx), px(600.));
    let shown = |cx: &mut VisualTestContext| {
        cx.update(|window, cx| window.render_frame(cx));
        ["Size", "Kind", "Modified"].map(|c| cx.debug_bounds(format!("th-0-{c}").leak()).is_some())
    };
    let checks = |ws: &Entity<Workspace>, cx: &mut VisualTestContext| {
        open_view_options(ws, cx, 0);
        let checks = ["Size column", "Kind column", "Modified column"].map(|l| menu_item(cx, l).and_then(|item| item.checked()));
        keys(ws, cx, "escape");
        checks
    };
    let stored = |ws: &Entity<Workspace>, cx: &mut VisualTestContext, what: &str, chosen: &[&str], hidden: &[&str]| {
        cx.executor().advance_clock(Duration::from_secs(1));
        settle_until(ws, cx, what, |_| {
            let p = storage::load::<Prefs>("prefs");
            p.chosen_columns == chosen && p.hidden_columns == hidden
        });
    };

    assert_eq!(shown(cx), [true, false, true], "Kind gives way, Size and Modified stay");
    assert_eq!(checks(&ws, cx), [Some(true), Some(false), Some(true)], "the checks tell what the pane shows");

    open_view_options(&ws, cx, 0);
    click_menu_item(&ws, cx, "Kind column");
    assert_eq!(shown(cx), [true, true, true], "one click shows the column the width rule hid");
    stored(&ws, cx, "Kind is stored as chosen", &["Kind"], &[]);
    assert_eq!(checks(&ws, cx), [Some(true), Some(true), Some(true)]);

    open_view_options(&ws, cx, 0);
    click_menu_item(&ws, cx, "Kind column");
    assert_eq!(shown(cx), [true, false, true], "the next click hides it");
    stored(&ws, cx, "Kind is hidden and no longer chosen", &[], &["Kind"]);
}

#[gpui_kit::test]
fn the_refresh_button_lists_only_its_own_pane_again_and_activates_it(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let (left, right) = (env.work().join("left"), env.work().join("right"));
    let inner = right.join("inner");
    std::fs::create_dir_all(&left).unwrap();
    std::fs::create_dir_all(&inner).unwrap();
    let (ws, cx) = open(cx, &env);
    split_with_left_active(&ws, cx);
    ws.update_in(cx, |w, window, cx| {
        w.navigate(left.clone(), cx);
        w.activate_pane(1, window, cx);
        w.navigate(right.clone(), cx);
        w.set_view(ViewMode::Columns, cx);
        w.tab_mut().select_only(&inner);
        w.refresh_visible(cx);
        w.activate_pane(0, window, cx);
    });
    settle(&ws, cx);
    ws.update(cx, |w, _| w.stop_watcher());
    for dir in [&left, &right, &inner] {
        std::fs::write(dir.join("new.txt"), b"x").unwrap();
    }
    let lists_new = |cx: &mut VisualTestContext, dir: &std::path::Path| {
        ws.read_with(cx, |w, _| w.cache.get(dir).is_some_and(|l| l.entries.iter().any(|e| e.name == "new.txt")))
    };
    assert!(!lists_new(cx, &right) && !lists_new(cx, &inner), "precondition: nothing listed the new files yet");

    cx.update(|window, cx| {
        window.render_frame(cx);
        window.click(("refresh", 1usize), cx);
    });
    settle_until(&ws, cx, "the right pane and its selected folder's column", |cx| lists_new(cx, &right) && lists_new(cx, &inner));
    assert_eq!(ws.read_with(cx, |w, _| w.active_pane), 1, "the click made the right pane active");
    assert!(!lists_new(cx, &left), "the left pane was not listed again");
}
