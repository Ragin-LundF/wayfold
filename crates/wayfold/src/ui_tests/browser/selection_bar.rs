//! RD-14: the floating selection bar in the active pane: its actions, its keys, focus and scroll room.
//! RD-24: the bar minimized to a pill.

use super::harness::{Env, dialog_open, keys, menu_item, names, open, set_ui_size, settle, settle_until};
use crate::app::actions::{OpenItems, Share, ToggleActionsBar, ToggleSplit, palette_commands, set_menus};
use crate::app::settings_model::UiSize;
use crate::app::state::ViewMode;
use crate::ui::browser::selection_bar::test_share;
use crate::ui::shell::shortcuts::{key_for, shortcut_sections};
use crate::ui::shell::workspace::{Prefs, Workspace};
use gpui_kit::component::kbd::Kbd;
use gpui_kit::test::{ElementSnapshot, TestQueryExt as _, TestWindowExt as _};
use gpui_kit::{
    Action as _, Entity, Keystroke, Modifiers, MouseButton, MouseDownEvent, MouseUpEvent, OwnedMenuItem, ScrollDelta, ScrollEvent,
    TestAppContext, VisualTestContext, point, px, size,
};
use wayfold_core::store::storage;

fn find(cx: &mut VisualTestContext, id: &'static str) -> Option<ElementSnapshot> {
    cx.update(|window, cx| {
        window.render_frame(cx);
        window.try_find(id)
    })
}

fn label(cx: &mut VisualTestContext, id: &'static str) -> Option<String> {
    find(cx, id).and_then(|e| e.label().map(str::to_owned))
}

fn click(ws: &Entity<Workspace>, cx: &mut VisualTestContext, id: &'static str) {
    cx.update(|window, cx| {
        window.render_frame(cx);
        window.click(id, cx);
    });
    settle(ws, cx);
}

fn list_focused(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> bool {
    let list = ws.read_with(cx, |w, _| w.pane_focus[w.active_pane].clone());
    cx.update(|window, _| list.is_focused(window))
}

#[gpui_kit::test]
fn rd14_the_bar_shows_the_selection_and_offers_its_actions(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt", "b.txt"]);
    let (ws, cx) = open(cx, &env);
    assert!(find(cx, "selection-bar").is_none(), "no bar without a selection");

    keys(&ws, cx, "down");
    assert!(label(cx, "selection-summary").is_some_and(|l| l.starts_with("a.txt")), "the bar names the one item");
    for (id, name) in [
        ("sel-open", "Open a.txt"),
        ("sel-copy-to", "Copy a.txt to…"),
        ("sel-move-to", "Move a.txt to…"),
        ("sel-rename", "Rename a.txt"),
        ("sel-trash", "Trash a.txt"),
    ] {
        assert_eq!(label(cx, id).as_deref(), Some(name));
    }

    keys(&ws, cx, "shift-down");
    assert!(label(cx, "selection-summary").is_some_and(|l| l.starts_with("2 items")), "the bar counts the items");
    assert_eq!(label(cx, "sel-rename").as_deref(), Some("Rename all 2 items…"));
    click(&ws, cx, "sel-rename");
    assert!(dialog_open(cx), "Rename all… opened the batch rename dialog");
}

#[gpui_kit::test]
fn rd14_split_view_shows_the_bar_only_in_the_active_pane_and_leaves_copy_and_move_to_the_strip(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let (ws, cx) = open(cx, &env);
    cx.dispatch_action(ToggleSplit);
    settle(&ws, cx);
    keys(&ws, cx, "down");
    let in_pane = |cx: &mut VisualTestContext, ix: usize| {
        let bar = find(cx, "selection-bar").expect("the bar shows").bounds();
        let body = cx.update(|window, _| window.find(("pane-body", ix)).bounds());
        body.contains(&bar.center())
    };
    let active = ws.read_with(cx, |w, _| w.active_pane);
    assert!(in_pane(cx, active), "the bar floats in the active pane");
    assert!(find(cx, "sel-copy-to").is_none() && find(cx, "sel-move-to").is_none(), "split view has no Copy to…/Move to…");
    assert!(find(cx, "sel-trash").is_some());

    keys(&ws, cx, "tab");
    assert_ne!(ws.read_with(cx, |w, _| w.active_pane), active, "precondition: the other pane is active");
    assert!(find(cx, "selection-bar").is_none(), "the other pane has no selection, so no bar");
    keys(&ws, cx, "down");
    assert!(in_pane(cx, 1 - active), "the bar moved with the active pane");
}

#[gpui_kit::test]
fn rd14_trash_trashes_the_selection_and_the_list_keeps_the_focus(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt", "b.txt"]);
    let (ws, cx) = open(cx, &env);
    keys(&ws, cx, "down");

    click(&ws, cx, "sel-trash");
    settle_until(&ws, cx, "a.txt went to the Trash", |cx| names(&ws, cx) == ["b.txt"]);
    assert!(menu_item(cx, "Undo: 1 item moved to Trash").is_some(), "the undo toast appears");
    assert!(list_focused(&ws, cx), "the list keeps the focus");
}

#[gpui_kit::test]
fn rd14_tab_reaches_the_bar_from_the_list_and_a_dialog_returns_the_focus_to_the_list(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let (ws, cx) = open(cx, &env);
    keys(&ws, cx, "down");

    // Copy to… is the bar's second button; Tab from the list reaches Open, then Copy to….
    keys(&ws, cx, "tab tab");
    assert_eq!(find(cx, "sel-copy-to").and_then(|e| e.focused()), Some(true), "Tab moved from the list into the bar");
    // Space presses the button: the bar is outside the list's keys, where Space previews.
    cx.update(|window, cx| window.press("space", cx));
    settle(&ws, cx);
    assert!(dialog_open(cx), "Copy to… opened its dialog");
    assert!(!ws.read_with(cx, |w, _| w.preview_open), "Space did not preview");

    keys(&ws, cx, "escape");
    assert!(!dialog_open(cx), "precondition: the dialog closed");
    assert!(list_focused(&ws, cx), "the focus is back in the list");
}

#[gpui_kit::test]
fn rd14_hints_follow_keymap_json_and_stay_blank_when_unbound(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    std::fs::write(env.root.join("data/keymap.json"), br#"[{"key": "cmd-e", "action": "RenameItem"}]"#).unwrap();
    let (ws, cx) = open(cx, &env);
    keys(&ws, cx, "down");

    let tip = |cx: &mut VisualTestContext, id| find(cx, id).and_then(|e| e.description().map(str::to_owned));
    let shown = |key: &'static str| Kbd::format(&Keystroke::parse(key).unwrap());
    assert_eq!(tip(cx, "sel-rename"), Some(format!("Rename {}", shown("cmd-e"))), "the user's key wins");
    assert_eq!(tip(cx, "sel-open"), Some(format!("Open {}", shown("cmd-o"))), "Open shows ⌘O, not its second key ⌘↓");
    assert_eq!(tip(cx, "sel-copy-to").as_deref(), Some("Copy to…"), "Copy to… has no key in the Finder preset");
}

#[gpui_kit::test]
fn th14_bar_buttons_are_icons_with_their_label_and_key_in_the_tooltip(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt", "b.txt"]);
    let (ws, cx) = open(cx, &env);
    test_share::set_supported(true);
    keys(&ws, cx, "down");
    let shown = |key: &'static str| Kbd::format(&Keystroke::parse(key).unwrap());
    for (id, tip) in [
        ("sel-open", format!("Open {}", shown("cmd-o"))),
        ("sel-copy-to", "Copy to…".to_owned()),
        ("sel-move-to", format!("Move to… {}", shown("shift-cmd-m"))),
        ("sel-rename", format!("Rename {}", shown("enter"))),
        ("sel-share", "Share…".to_owned()),
        ("sel-trash", format!("Trash… {}", shown("cmd-backspace"))),
        ("sel-minimize", "Minimize actions bar".to_owned()),
    ] {
        assert_square_with_tooltip(cx, id, &tip);
    }

    keys(&ws, cx, "shift-down");
    assert_square_with_tooltip(cx, "sel-rename", &format!("Rename all… {}", shown("cmd-shift-r")));
}

fn assert_square_with_tooltip(cx: &mut VisualTestContext, id: &'static str, tip: &str) {
    let button = find(cx, id).unwrap_or_else(|| panic!("{id} shows"));
    assert_eq!(button.description(), Some(tip), "{id}: the tooltip is the label and key");
    let b = button.bounds();
    assert_eq!(b.size.width, b.size.height, "{id} is a square icon button, no label beside the glyph: {b:?}");
}

#[gpui_kit::test]
fn rd14_a_focused_button_that_goes_with_the_bar_hands_the_focus_to_the_list(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let (ws, cx) = open(cx, &env);
    keys(&ws, cx, "down tab");
    assert_eq!(find(cx, "sel-open").and_then(|e| e.focused()), Some(true), "precondition: Open has the focus");

    keys(&ws, cx, "cmd-t");
    assert!(find(cx, "selection-bar").is_none(), "the new tab has no selection, so no bar");
    assert!(list_focused(&ws, cx), "the focus moved to the list, not into nothing");
    // The new tab shows the Overview (RD-19); back on its folder the focused list takes keys.
    ws.update(cx, |w, cx| w.navigate(env.work(), cx));
    keys(&ws, cx, "down");
    assert!(find(cx, "selection-bar").is_some(), "the list takes keys again");
}

#[gpui_kit::test]
fn rd14_a_click_on_the_summary_leaves_the_focus_in_the_list(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt", "b.txt"]);
    let (ws, cx) = open(cx, &env);
    keys(&ws, cx, "down");
    assert!(list_focused(&ws, cx), "precondition: the list has the focus");

    click(&ws, cx, "selection-summary");
    assert!(list_focused(&ws, cx), "the list keeps the focus");
    keys(&ws, cx, "down");
    assert!(label(cx, "selection-summary").is_some_and(|l| l.starts_with("b.txt")), "and takes keys");
}

#[gpui_kit::test]
fn rd14_the_file_menu_and_the_hints_both_show_cmd_o_for_open(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let (_ws, cx) = open(cx, &env);
    let cmd_o = Keystroke::parse("cmd-o").unwrap();
    let (first, hint, open_row) = cx.update(|_, cx| {
        let first = cx.key_bindings().borrow().bindings_for_action(&OpenItems).next().map(|b| b.keystrokes()[0].inner().clone());
        let open_row = shortcut_sections(cx).into_iter().flat_map(|s| s.rows).find(|r| r.label == "Open").map(|r| r.keys);
        (first, key_for(&OpenItems, cx), open_row)
    });
    assert_eq!(first, Some(cmd_o.clone()), "the native menu shows the first binding");
    assert_eq!(hint.map(|k| Kbd::format(&k)), Some(Kbd::format(&cmd_o)), "hints show the last one: ⌘O");
    assert_eq!(open_row, Some(vec![cmd_o, Keystroke::parse("cmd-down").unwrap()]), "the shortcut sheet lists ⌘O once");
}

#[gpui_kit::test]
fn rd14_split_view_reaches_the_bar_with_shift_tab_then_tab(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let (ws, cx) = open(cx, &env);
    cx.dispatch_action(ToggleSplit);
    settle(&ws, cx);
    keys(&ws, cx, "down");

    // Tab in a split list switches the pane: Shift-Tab steps back out of the list, Tab passes it to the bar.
    keys(&ws, cx, "shift-tab tab");
    assert_eq!(find(cx, "sel-open").and_then(|e| e.focused()), Some(true), "Shift-Tab, Tab reached the bar");
}

#[gpui_kit::test]
fn rd14_open_moves_into_the_selected_folder(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    std::fs::create_dir(env.work().join("sub")).unwrap();
    let (ws, cx) = open(cx, &env);
    keys(&ws, cx, "down");

    click(&ws, cx, "sel-open");
    assert_eq!(ws.read_with(cx, |w, _| w.tab().location.clone()), env.work().join("sub"));
}

#[gpui_kit::test]
fn rd14_move_to_and_rename_open_their_dialogs(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let (ws, cx) = open(cx, &env);
    keys(&ws, cx, "down");

    click(&ws, cx, "sel-move-to");
    let move_title = cx.update(|window, _| window.elements().iter().any(|e| e.placeholder() == Some("Move “a.txt” to…")));
    assert!(move_title, "Move to… opened the dialog in Move mode");
    keys(&ws, cx, "escape");
    assert!(!dialog_open(cx), "precondition: the dialog closed");

    click(&ws, cx, "sel-rename");
    assert!(dialog_open(cx), "Rename opened the rename dialog");
}

#[gpui_kit::test]
fn rd14_the_last_row_scrolls_above_the_bar(cx: &mut TestAppContext) {
    the_last_row_scrolls_above_the_bar(cx, UiSize::Standard);
}

/// TH-14: the bar is taller with Large text (two summary lines); its scroll room must still fit it.
#[gpui_kit::test]
fn th14_the_last_row_scrolls_above_the_bar_with_large_text(cx: &mut TestAppContext) {
    the_last_row_scrolls_above_the_bar(cx, UiSize::Large);
}

fn the_last_row_scrolls_above_the_bar(cx: &mut TestAppContext, ui_size: UiSize) {
    let files: Vec<String> = (10..50).map(|i| format!("f{i}.txt")).collect();
    let env = Env::new(&files.iter().map(String::as_str).collect::<Vec<_>>());
    let (ws, cx) = open(cx, &env);
    cx.simulate_resize(size(px(1000.), px(500.)));
    set_ui_size(cx, ui_size);
    keys(&ws, cx, "end");

    let bar = find(cx, "selection-bar").expect("the bar shows").bounds();
    let row = cx.debug_bounds("list-row-f49.txt").expect("the last row is drawn");
    assert!(row.bottom() <= bar.top(), "the last row {row:?} ends above the bar {bar:?}");
}

/// TH-17 N10: mid-list too, no row is drawn under the bar: the view ends above it, so the bar never hides a name.
#[gpui_kit::test]
fn th17_the_list_view_ends_above_the_bar_wherever_it_is_scrolled(cx: &mut TestAppContext) {
    let files: Vec<String> = (10..50).map(|i| format!("f{i}.txt")).collect();
    let env = Env::new(&files.iter().map(String::as_str).collect::<Vec<_>>());
    let (ws, cx) = open(cx, &env);
    cx.simulate_resize(size(px(1000.), px(500.)));
    keys(&ws, cx, "down");
    let bar = find(cx, "selection-bar").expect("the bar shows").bounds();
    let view = cx.debug_bounds("list-view-0").expect("the list view");
    assert!(view.bottom() <= bar.top(), "the list view {view:?} ends above the bar {bar:?}");
}

/// TH-17 F3: the room under the bar belongs to the view: the wheel there scrolls it, and a right-click there clears
/// the selection and opens the background menu, as on any empty paper.
fn the_room_beside_the_bar_scrolls_and_takes_the_background_menu(cx: &mut TestAppContext, view: ViewMode) {
    let files: Vec<String> = (10..90).map(|i| format!("f{i}.txt")).collect();
    let env = Env::new(&files.iter().map(String::as_str).collect::<Vec<_>>());
    let (ws, cx) = open(cx, &env);
    cx.simulate_resize(size(px(1000.), px(500.)));
    ws.update(cx, |w, cx| w.set_view(view, cx));
    keys(&ws, cx, "down");
    let bar = find(cx, "selection-bar").expect("the bar shows").bounds();
    // Columns: under the current folder's column, whose list the wheel scrolls.
    let x = match view {
        ViewMode::Columns => {
            let column = cx.debug_bounds("col-row-f10.txt").expect("the current column");
            if column.left() + px(6.) < bar.left() { column.left() + px(6.) } else { column.right() - px(6.) }
        }
        _ => bar.left() - px(12.),
    };
    assert!(x < bar.left() || x > bar.right(), "{view:?}: a spot beside the bar");
    let beside = point(x, bar.center().y);
    let offset = |cx: &mut VisualTestContext| {
        ws.read_with(cx, |w, _| {
            let tab = w.tab().id;
            let handle = match view {
                ViewMode::Columns => w.column_scroll.borrow().get(&tab).map(|(_, h)| h.clone()),
                ViewMode::Icons => return gpui_kit::component::scroll::ScrollbarHandle::offset(w.icon_lists[&tab].state()).y,
                ViewMode::List => w.scroll.get(&tab).cloned(),
            };
            handle.expect("the view's scroll handle").0.borrow().base_handle.offset().y
        })
    };

    cx.simulate_event(ScrollEvent { position: beside, delta: ScrollDelta::Pixels(point(px(0.), px(-60.))), ..Default::default() });
    assert!(offset(cx) < px(0.), "{view:?}: the wheel beside the bar scrolls the view");
    let down =
        MouseDownEvent { button: MouseButton::Right, position: beside, modifiers: Modifiers::none(), click_count: 1, first_mouse: false };
    cx.simulate_event(down);
    cx.simulate_event(MouseUpEvent { button: MouseButton::Right, position: beside, modifiers: Modifiers::none(), click_count: 1 });
    settle(&ws, cx);
    assert!(ws.read_with(cx, |w, _| w.tab().selection.is_empty()), "{view:?}: the right-click clears the selection");
    assert!(menu_item(cx, "New File").is_some(), "{view:?}: the background menu opens");
}

#[gpui_kit::test]
fn th17_the_room_beside_the_bar_belongs_to_the_list(cx: &mut TestAppContext) {
    the_room_beside_the_bar_scrolls_and_takes_the_background_menu(cx, ViewMode::List);
}

#[gpui_kit::test]
fn th17_the_room_beside_the_bar_belongs_to_the_icons(cx: &mut TestAppContext) {
    the_room_beside_the_bar_scrolls_and_takes_the_background_menu(cx, ViewMode::Icons);
}

#[gpui_kit::test]
fn th17_the_room_beside_the_bar_belongs_to_the_columns(cx: &mut TestAppContext) {
    the_room_beside_the_bar_scrolls_and_takes_the_background_menu(cx, ViewMode::Columns);
}

#[gpui_kit::test]
fn rd17_share_stays_hidden_where_the_window_has_no_share_picker(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let (ws, cx) = open(cx, &env);
    keys(&ws, cx, "down");
    assert!(find(cx, "sel-trash").is_some(), "precondition: the bar shows");
    assert!(find(cx, "sel-share").is_none(), "no picker, no Share button");

    cx.dispatch_action(Share);
    settle(&ws, cx);
    assert!(test_share::shown().is_empty(), "the action does nothing either");
}

#[gpui_kit::test]
fn rd17_share_opens_the_picker_for_the_selection_beside_its_button(cx: &mut TestAppContext) {
    test_share::set_supported(true);
    let env = Env::new(&["a.txt", "b.txt", "c.txt"]);
    let (ws, cx) = open(cx, &env);
    keys(&ws, cx, "down shift-down");
    assert_eq!(label(cx, "sel-share").as_deref(), Some("Share 2 items"));
    let button = find(cx, "sel-share").expect("the Share button shows").bounds();
    let selected = vec![env.work().join("a.txt"), env.work().join("b.txt")];

    click(&ws, cx, "sel-share");
    assert_eq!(test_share::shown(), [(selected.clone(), button)], "the picker opened for the selection at the button");
    assert!(list_focused(&ws, cx), "the list keeps the focus");

    keys(&ws, cx, "cmd-k");
    cx.simulate_input("Share…");
    keys(&ws, cx, "enter");
    assert!(!dialog_open(cx), "the palette ran Share…");
    assert_eq!(test_share::shown().last(), Some(&(selected, button)), "the palette opens it at the button too");

    let menus = cx.update(|_, cx| {
        set_menus(cx);
        cx.get_menus()
    });
    let file = menus.expect("menus set").into_iter().find(|m| m.name == "File").expect("File menu");
    let in_file = file.items.iter().any(|item| matches!(item, OwnedMenuItem::Action { action, .. } if action.name() == Share.name()));
    assert!(in_file, "Share… is in the File menu");
}

#[gpui_kit::test]
fn rd17_share_opens_above_the_bar_when_its_button_is_scrolled_out(cx: &mut TestAppContext) {
    test_share::set_supported(true);
    // TH-14: the icon bar fits 420 pt with a short name; a long one fills the summary.
    let env = Env::new(&["a-file-with-a-name-long-enough-to-fill-the-summary.txt"]);
    let (ws, cx) = open(cx, &env);
    cx.simulate_resize(size(px(360.), px(500.)));
    keys(&ws, cx, "down");
    let bar = find(cx, "selection-bar").expect("the bar shows").bounds();
    let button = find(cx, "sel-share").expect("the Share button is laid out").bounds();
    assert!(button.left() >= bar.right(), "precondition: the narrow bar scrolls Share {button:?} out of {bar:?}");

    cx.dispatch_action(Share);
    settle(&ws, cx);
    let (_, anchor) = test_share::shown().pop().expect("the picker opened");
    assert_eq!((anchor.top(), anchor.bottom()), (bar.top(), bar.bottom()), "the picker sits over the bar");
    assert!(anchor.left() <= bar.left() && anchor.right() >= bar.right(), "the anchor {anchor:?} spans the bar {bar:?}");
}

/// Runs Toggle Actions Bar from the palette, as a user would.
fn toggle_from_palette(ws: &Entity<Workspace>, cx: &mut VisualTestContext) {
    keys(ws, cx, "cmd-k");
    cx.simulate_input("Toggle Actions Bar");
    keys(ws, cx, "enter");
}

#[gpui_kit::test]
fn rd24_minimize_leaves_a_pill_with_the_summary_and_smaller_room_and_restore_brings_the_bar_back(cx: &mut TestAppContext) {
    let files: Vec<String> = (10..50).map(|i| format!("f{i}.txt")).collect();
    let env = Env::new(&files.iter().map(String::as_str).collect::<Vec<_>>());
    let (ws, cx) = open(cx, &env);
    cx.simulate_resize(size(px(1000.), px(500.)));
    keys(&ws, cx, "end shift-up");
    let bar = find(cx, "selection-bar").expect("the bar shows").bounds();
    assert_eq!(label(cx, "sel-minimize").as_deref(), Some("Minimize actions bar"));

    click(&ws, cx, "sel-minimize");
    assert!(find(cx, "selection-bar").is_none() && find(cx, "sel-open").is_none(), "the bar and its buttons are gone");
    let pill = find(cx, "selection-pill").expect("the pill shows").bounds();
    assert!(label(cx, "pill-summary").is_some_and(|l| l.starts_with("2 items, ")), "the pill names the count and size");
    assert_eq!(label(cx, "sel-restore").as_deref(), Some("Show actions bar"));
    assert!(bar.contains(&pill.center()), "the pill sits where the bar was");
    assert!(list_focused(&ws, cx), "the list keeps the focus");
    keys(&ws, cx, "end");
    let row = cx.debug_bounds("list-row-f49.txt").expect("the last row is drawn");
    assert!(row.bottom() <= pill.top(), "the last row {row:?} ends above the pill {pill:?}");
    assert!(row.bottom() > bar.top(), "the room shrank: the last row {row:?} reaches below the bar's top {bar:?}");

    click(&ws, cx, "sel-restore");
    assert!(find(cx, "selection-pill").is_none(), "the pill is gone");
    assert!(find(cx, "sel-open").is_some(), "the bar is back");
    assert!(list_focused(&ws, cx), "the list keeps the focus");
}

#[gpui_kit::test]
fn rd24_the_minimized_bar_is_saved_and_stays_for_new_selections_and_windows(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt", "b.txt"]);
    let (ws, vcx) = open(cx, &env);
    keys(&ws, vcx, "down");
    toggle_from_palette(&ws, vcx);
    assert!(find(vcx, "selection-pill").is_some(), "the palette minimized the bar");
    keys(&ws, vcx, "down");
    assert!(find(vcx, "selection-pill").is_some(), "a new selection keeps the pill");
    settle_until(&ws, vcx, "minimized bar saved", |_| storage::load::<Prefs>("prefs").actions_bar_minimized);

    let (reopened, cx) = open(cx, &env);
    keys(&reopened, cx, "down");
    assert!(find(cx, "selection-pill").is_some() && find(cx, "selection-bar").is_none(), "the reopened window shows the pill");
}

#[gpui_kit::test]
fn rd24_toggle_actions_bar_is_in_the_view_menu_and_the_palette(cx: &mut TestAppContext) {
    cx.update(set_menus);
    let menus = cx.update(|cx| cx.get_menus()).expect("menus set");
    let view = menus.iter().find(|m| m.name == "View").expect("View menu");
    let in_view = view.items.iter().any(
        |item| matches!(item, OwnedMenuItem::Action { name, action, .. } if name == "Show/Hide Actions Bar" && action.name() == ToggleActionsBar.name()),
    );
    assert!(in_view);
    assert!(palette_commands().iter().any(|(label, a)| *label == "Toggle Actions Bar" && a.name() == ToggleActionsBar.name()));
}

#[gpui_kit::test]
fn rd24_focused_buttons_that_go_with_the_bar_or_the_pill_hand_the_focus_to_the_list(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let (ws, cx) = open(cx, &env);
    keys(&ws, cx, "down tab");
    assert_eq!(find(cx, "sel-open").and_then(|e| e.focused()), Some(true), "precondition: Open has the focus");

    cx.dispatch_action(ToggleActionsBar);
    settle(&ws, cx);
    assert!(find(cx, "selection-pill").is_some(), "precondition: minimized");
    assert!(list_focused(&ws, cx), "Open went with the bar: the list has the focus");

    keys(&ws, cx, "tab");
    assert_eq!(find(cx, "sel-restore").and_then(|e| e.focused()), Some(true), "Tab from the list reaches the pill's button");
    keys(&ws, cx, "cmd-t");
    assert!(find(cx, "selection-pill").is_none(), "the new tab has no selection, so no pill");
    assert!(list_focused(&ws, cx), "the focus moved to the list, not into nothing");
}

#[gpui_kit::test]
fn rd24_share_opens_over_the_pill_while_the_bar_is_minimized(cx: &mut TestAppContext) {
    test_share::set_supported(true);
    let env = Env::new(&["a.txt"]);
    let (ws, cx) = open(cx, &env);
    keys(&ws, cx, "down");
    cx.dispatch_action(ToggleActionsBar);
    settle(&ws, cx);
    let pill = find(cx, "selection-pill").expect("the pill shows").bounds();

    cx.dispatch_action(Share);
    settle(&ws, cx);
    let (_, anchor) = test_share::shown().pop().expect("the picker opened");
    assert!(pill.contains(&anchor.center()), "the picker {anchor:?} is centred on the pill {pill:?}");
}
