//! FW-02: copy/move the selection to the other pane's folder, after a confirm that names it.
//! FW-03: Tab in the split view's file list switches the pane.
//! RD-15: Swap Panes and Show This Folder in Other Pane.
//! RD-16: the action strip between the panes.

use super::harness::{Env, dialog_open, keys, menu_item, open, set_ui_size, settle, settle_until};
use crate::app::actions::{
    CopyToOtherPane, GoBack, MoveToOtherPane, SameFolderInOtherPane, SwapPanes, ToggleSplit, ViewColumns, set_menus,
};
use crate::app::settings_model::{Settings, UiSize};
use crate::app::state::TabId;
use crate::ui::fileops::other_pane_question;
use crate::ui::shell::workspace::Workspace;
use crate::ui::tools::compare::CompareView;
use crate::ui_tests::terminal::{FAILING_SHELL, close_terminal};
use gpui_kit::component::kbd::Kbd;
use gpui_kit::test::{ElementSnapshot, TestWindowExt as _};
use gpui_kit::{Action as _, Entity, Keystroke, OwnedMenuItem, TestAppContext, VisualTestContext};
use std::path::{Path, PathBuf};
use wayfold_core::ops::TransferMode;

/// Split view: pane 1 shows `<root>/out`, pane 0 (active) shows `work` with a.txt and b.txt selected.
fn split_with_selection<'a>(cx: &'a mut TestAppContext, env: &Env) -> (Entity<Workspace>, &'a mut VisualTestContext, PathBuf) {
    let out = env.root.join("out");
    std::fs::create_dir(&out).unwrap();
    let (ws, cx) = open(cx, env);
    cx.dispatch_action(ToggleSplit);
    ws.update_in(cx, |w, window, cx| {
        w.navigate(out.clone(), cx);
        w.activate_pane(0, window, cx);
    });
    settle(&ws, cx);
    keys(&ws, cx, "down shift-down");
    assert_eq!(ws.read_with(cx, |w, _| w.selected_entries().len()), 2);
    (ws, cx, out)
}

fn exist(dir: &Path, names: &[&str]) -> bool {
    names.iter().all(|n| dir.join(n).exists())
}

#[gpui_kit::test]
fn fw02_copy_to_other_pane_asks_then_copies(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt", "b.txt", "c.txt"]);
    let (ws, cx, out) = split_with_selection(cx, &env);

    cx.dispatch_action(CopyToOtherPane);
    assert!(dialog_open(cx), "confirm dialog opened");
    assert!(menu_item(cx, "Copy").is_some(), "OK button says Copy");
    // The alert title is painted text, not in the test snapshot: `other_pane_question` is checked below.
    assert!(!out.join("a.txt").exists(), "nothing copied before confirm");

    keys(&ws, cx, "enter");
    settle_until(&ws, cx, "files copied", |_| exist(&out, &["a.txt", "b.txt"]));
    assert!(exist(&env.work(), &["a.txt", "b.txt"]), "copy keeps the sources");
    assert!(!out.join("c.txt").exists(), "only the selection is copied");
}

#[gpui_kit::test]
fn fw02_move_to_other_pane_moves(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt", "b.txt", "c.txt"]);
    let (ws, cx, out) = split_with_selection(cx, &env);

    cx.dispatch_action(MoveToOtherPane);
    assert!(menu_item(cx, "Move").is_some(), "move confirm opened");
    keys(&ws, cx, "enter");
    settle_until(&ws, cx, "files moved", |_| exist(&out, &["a.txt", "b.txt"]) && !env.work().join("a.txt").exists());
    assert!(!env.work().join("b.txt").exists());
    assert!(env.work().join("c.txt").exists());
}

#[gpui_kit::test]
fn fw02_escape_cancels_the_confirm(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt", "b.txt"]);
    let (ws, cx, out) = split_with_selection(cx, &env);

    cx.dispatch_action(CopyToOtherPane);
    assert!(dialog_open(cx), "confirm dialog opened");
    keys(&ws, cx, "escape");
    assert!(!dialog_open(cx));
    assert!(ws.read_with(cx, |w, _| w.transfers.is_empty()), "no transfer started");
    assert!(!out.join("a.txt").exists());
}

#[gpui_kit::test]
fn fw02_without_split_nothing_happens(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt", "b.txt"]);
    let (ws, cx) = open(cx, &env);
    keys(&ws, cx, "down shift-down");
    assert_eq!(ws.read_with(cx, |w, _| w.selected_entries().len()), 2);

    cx.dispatch_action(CopyToOtherPane);
    settle(&ws, cx);
    assert!(!dialog_open(cx), "no copy dialog without a second pane");
    cx.dispatch_action(MoveToOtherPane);
    settle(&ws, cx);
    assert!(!dialog_open(cx), "no move dialog without a second pane");
    assert!(menu_item(cx, "Copy").is_none() && menu_item(cx, "Move").is_none(), "the labels only come from the confirm");
    assert!(ws.read_with(cx, |w, _| w.transfers.is_empty()));
}

fn status(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> Option<String> {
    ws.read_with(cx, |w, _| w.status.as_ref().map(ToString::to_string))
}

#[gpui_kit::test]
fn fw02_same_folder_in_both_panes_is_refused(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt", "b.txt"]);
    let (ws, cx) = open(cx, &env);
    cx.dispatch_action(ToggleSplit);
    settle(&ws, cx);
    keys(&ws, cx, "down shift-down");
    assert_eq!(ws.read_with(cx, |w, _| w.selected_entries().len()), 2);

    cx.dispatch_action(MoveToOtherPane);
    settle(&ws, cx);
    assert!(!dialog_open(cx), "no move dialog for the same folder");
    assert_eq!(status(&ws, cx).as_deref(), Some("Both panes show this folder"));
    ws.update(cx, |w, _| w.status = None);
    cx.dispatch_action(CopyToOtherPane);
    settle(&ws, cx);
    assert!(!dialog_open(cx), "no copy dialog for the same folder");
    assert_eq!(status(&ws, cx).as_deref(), Some("Both panes show this folder"));
}

#[gpui_kit::test]
fn fw02_folder_into_its_own_subfolder_is_refused(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let sub = env.work().join("x/sub");
    std::fs::create_dir_all(&sub).unwrap();
    let (ws, cx) = open(cx, &env);
    cx.dispatch_action(ToggleSplit);
    ws.update_in(cx, |w, window, cx| {
        w.navigate(sub.clone(), cx);
        w.activate_pane(0, window, cx);
    });
    settle(&ws, cx);
    keys(&ws, cx, "down");
    assert_eq!(ws.read_with(cx, |w, _| w.selected_entries().iter().map(|e| e.path.clone()).collect::<Vec<_>>()), [env.work().join("x")]);

    cx.dispatch_action(MoveToOtherPane);
    settle(&ws, cx);
    assert!(!dialog_open(cx), "no dialog for a folder into itself");
    assert_eq!(status(&ws, cx).as_deref(), Some("A folder can't be put inside itself"));
}

#[test]
fn fw02_question_names_count_and_target_folder() {
    let backup = Path::new("/Users/x/Backup");
    let three = [PathBuf::from("/a"), PathBuf::from("/b"), PathBuf::from("/c")];
    assert_eq!(other_pane_question(TransferMode::Copy, &three, backup), "Copy 3 items to “Backup”?");
    assert_eq!(other_pane_question(TransferMode::Move, &[PathBuf::from("/w/a.txt")], backup), "Move “a.txt” to “Backup”?");
    assert_eq!(other_pane_question(TransferMode::Copy, &three, Path::new("/")), "Copy 3 items to “/”?");
}

fn pane_focused(ws: &Entity<Workspace>, cx: &mut VisualTestContext, ix: usize) -> bool {
    let focus = ws.read_with(cx, |w, _| w.pane_focus[ix].clone());
    cx.update(|window, _| focus.is_focused(window))
}

#[gpui_kit::test]
fn fw03_tab_in_split_view_switches_the_active_pane(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt", "b.txt"]);
    let (ws, cx, _) = split_with_selection(cx, &env);

    keys(&ws, cx, "tab");
    assert_eq!(ws.read_with(cx, |w, _| w.active_pane), 1);
    assert!(pane_focused(&ws, cx, 1), "Tab moves the keyboard focus to the other pane");
    keys(&ws, cx, "tab");
    assert_eq!(ws.read_with(cx, |w, _| w.active_pane), 0);
    assert!(pane_focused(&ws, cx, 0), "Tab again comes back");
}

#[gpui_kit::test]
fn fw03_without_split_tab_still_moves_the_focus_out_of_the_list(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let (ws, cx) = open(cx, &env);
    ws.update_in(cx, |w, window, cx| w.focus_browser(window, cx));
    assert!(pane_focused(&ws, cx, 0));

    keys(&ws, cx, "tab");
    assert_eq!(ws.read_with(cx, |w, _| (w.panes.len(), w.active_pane)), (1, 0), "Tab opens no split");
    assert!(!pane_focused(&ws, cx, 0), "Tab keeps cycling the focus to the next control");
}

#[gpui_kit::test]
fn fw03_tab_in_the_path_field_still_completes_in_split_view(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt", "b.txt"]);
    std::fs::create_dir(env.work().join("sub")).unwrap();
    let (ws, cx, _) = split_with_selection(cx, &env);

    keys(&ws, cx, "cmd-l");
    cx.simulate_input(&format!("{}/su", env.work().display()));
    keys(&ws, cx, "tab");
    let want = format!("{}/sub/", env.work().display());
    settle_until(&ws, cx, "path completed", |cx| ws.read_with(cx, |w, cx| w.path_input.read(cx).value() == want));
    assert_eq!(ws.read_with(cx, |w, _| (w.active_pane, w.path_editing)), (0, true), "Tab stays in the path field");
}

/// Each pane's tabs (id, folder, Back history) with its active tab, and the active pane.
type Layout = (Vec<(Vec<(TabId, PathBuf, Vec<PathBuf>)>, usize)>, usize);

fn layout(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> Layout {
    ws.read_with(cx, |w, _| {
        let panes = w.panes.iter().map(|p| (p.tabs.iter().map(|t| (t.id, t.location.clone(), t.back.clone())).collect(), p.active));
        (panes.collect(), w.active_pane)
    })
}

fn run_from_palette(ws: &Entity<Workspace>, cx: &mut VisualTestContext, command: &str) {
    keys(ws, cx, "cmd-k");
    assert!(dialog_open(cx), "precondition: the palette is open");
    cx.simulate_input(command);
    keys(ws, cx, "enter");
    assert!(!dialog_open(cx), "the palette ran {command}");
}

fn location(ws: &Entity<Workspace>, cx: &mut VisualTestContext, ix: usize) -> PathBuf {
    ws.read_with(cx, |w, _| w.panes[ix].tab().location.clone())
}

#[gpui_kit::test]
fn rd15_swap_panes_exchanges_the_sides_and_keeps_the_active_tab(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt", "b.txt"]);
    let (ws, cx, _) = split_with_selection(cx, &env);
    ws.update(cx, |w, _| w.panes[1].new_tab());
    let (before, active) = layout(&ws, cx);
    assert_eq!(active, 0);

    run_from_palette(&ws, cx, "Swap Panes");
    settle(&ws, cx);
    let (after, active) = layout(&ws, cx);
    assert_eq!(after, [before[1].clone(), before[0].clone()], "the panes changed sides with their tabs and histories");
    assert_eq!(active, 1, "the active tab is active on its new side");
    assert!(pane_focused(&ws, cx, 1), "its list keeps the focus");
    assert_eq!(ws.read_with(cx, |w, _| w.selected_entries().len()), 2, "and its selection");

    ws.update_in(cx, |w, window, cx| {
        cx.global_mut::<Settings>().terminal_shell = Some(FAILING_SHELL.into());
        w.toggle_terminal(window, cx);
        w.focus_browser(window, cx);
    });
    let panel = ws.read_with(cx, |w, _| w.terminal.clone().expect("terminal panel"));
    let bound_to = |cx: &mut VisualTestContext| panel.read_with(cx, |p, _| p.binding_label().to_owned());
    assert_eq!(bound_to(cx), "Pane 2", "precondition: the terminal follows the active right pane");
    cx.dispatch_action(SwapPanes);
    settle(&ws, cx);
    assert_eq!(layout(&ws, cx), (before, 0), "swapping twice restores the layout");
    assert_eq!(bound_to(cx), "Pane 1", "the terminal names the active tab's new side");
    close_terminal(&panel, cx);
}

#[gpui_kit::test]
fn t454_closing_the_right_panes_last_tab_names_pane_1_in_the_terminal(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let (ws, cx) = open(cx, &env);
    cx.dispatch_action(ToggleSplit);
    settle(&ws, cx);
    ws.update_in(cx, |w, window, cx| {
        cx.global_mut::<Settings>().terminal_shell = Some(FAILING_SHELL.into());
        w.toggle_terminal(window, cx);
        w.focus_browser(window, cx);
    });
    let panel = ws.read_with(cx, |w, _| w.terminal.clone().expect("terminal panel"));
    let bound_to = |cx: &mut VisualTestContext| panel.read_with(cx, |p, _| p.binding_label().to_owned());
    assert_eq!(bound_to(cx), "Pane 2", "precondition: the right pane is active");

    keys(&ws, cx, "cmd-w");
    assert_eq!(ws.read_with(cx, |w, _| w.panes.len()), 1, "the split ended");
    assert_eq!(bound_to(cx), "Pane 1");
    close_terminal(&panel, cx);
}

#[gpui_kit::test]
fn rd15_same_folder_keeps_the_active_panes_tag_view(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt", "b.txt"]);
    let (ws, cx, _) = split_with_selection(cx, &env);
    ws.update(cx, |w, cx| w.toggle_tag_filter("Blue", cx));
    settle(&ws, cx);

    cx.dispatch_action(SameFolderInOtherPane);
    settle(&ws, cx);
    assert_eq!(location(&ws, cx, 1), env.work(), "precondition: the other pane moved");
    let (tag, searching) = ws.read_with(cx, |w, _| (w.tag_filter.clone(), w.search.active_for(w.tab().id)));
    assert_eq!(tag.as_deref(), Some("Blue"), "the active pane's tag filter stays");
    assert!(searching, "and so do its results");

    ws.update(cx, |w, cx| w.navigate(env.root.clone(), cx));
    assert_eq!(ws.read_with(cx, |w, _| w.tag_filter.clone()), None, "navigating the results' own pane ends the tag view");
}

#[gpui_kit::test]
fn rd15_swap_keeps_the_scroll_offset_of_a_columns_view(cx: &mut TestAppContext) {
    let files: Vec<String> = (10..70).map(|i| format!("f{i}.txt")).collect();
    let env = Env::new(&files.iter().map(String::as_str).collect::<Vec<_>>());
    let (ws, cx, _) = split_with_selection(cx, &env);
    cx.simulate_resize(gpui_kit::size(gpui_kit::px(1200.), gpui_kit::px(500.)));
    cx.dispatch_action(ViewColumns);
    // The column's handle exists once the columns view was drawn.
    cx.update(|window, cx| window.render_frame(cx));
    keys(&ws, cx, "end");
    let tab = ws.read_with(cx, |w, _| w.tab().id);
    let top = |cx: &mut VisualTestContext| {
        cx.update(|window, cx| window.render_frame(cx));
        ws.read_with(cx, |w, _| w.column_scroll.borrow().get(&tab).map(|(_, h)| h.0.borrow().base_handle.offset().y))
    };
    let scrolled = top(cx).expect("the current column has a scroll handle");
    assert!(scrolled < gpui_kit::px(0.), "precondition: the column scrolled to its last row");

    cx.dispatch_action(SwapPanes);
    settle(&ws, cx);
    assert_eq!(top(cx), Some(scrolled), "the column keeps its offset on the other side");
}

#[gpui_kit::test]
fn closing_the_last_tab_of_a_pane_hands_the_focus_to_the_remaining_list(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt", "b.txt"]);
    let (ws, cx, _) = split_with_selection(cx, &env);
    keys(&ws, cx, "tab");
    assert!(pane_focused(&ws, cx, 1), "precondition: the right pane's list has the focus");

    keys(&ws, cx, "cmd-w");
    assert_eq!(ws.read_with(cx, |w, _| w.panes.len()), 1, "the split closed");
    assert!(pane_focused(&ws, cx, 0), "the remaining list has the focus");
    keys(&ws, cx, "down");
    assert_eq!(ws.read_with(cx, |w, _| w.selected_entries().len()), 1, "and takes keys");
}

#[gpui_kit::test]
fn rd15_same_folder_shows_the_active_folder_in_the_other_pane_and_back_returns(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt", "b.txt"]);
    let (ws, cx, out) = split_with_selection(cx, &env);

    run_from_palette(&ws, cx, "Show This Folder in Other Pane");
    settle(&ws, cx);
    assert_eq!((location(&ws, cx, 0), location(&ws, cx, 1)), (env.work(), env.work()), "both panes show one folder");
    assert_eq!(ws.read_with(cx, |w, _| w.active_pane), 0, "the active pane stays active");

    keys(&ws, cx, "tab");
    cx.dispatch_action(GoBack);
    settle(&ws, cx);
    assert_eq!(location(&ws, cx, 1), out, "Back in the other pane returns to its old folder");
}

#[gpui_kit::test]
fn rd15_both_actions_do_nothing_in_a_single_pane_and_sit_in_the_view_menu(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let (ws, cx) = open(cx, &env);
    let before = layout(&ws, cx);
    cx.dispatch_action(SwapPanes);
    cx.dispatch_action(SameFolderInOtherPane);
    settle(&ws, cx);
    assert_eq!(layout(&ws, cx), before);

    let menus = cx.update(|_, cx| {
        set_menus(cx);
        cx.get_menus()
    });
    let menus = menus.expect("menus set");
    let view = menus.iter().find(|m| m.name == "View").expect("View menu");
    for name in [SwapPanes.name(), SameFolderInOtherPane.name()] {
        let found = view.items.iter().any(|item| matches!(item, OwnedMenuItem::Action { action, .. } if action.name() == name));
        assert!(found, "{name} is not in the View menu");
    }
}

fn strip_button(cx: &mut VisualTestContext, id: &'static str) -> ElementSnapshot {
    cx.update(|window, cx| {
        window.render_frame(cx);
        window.find(id)
    })
}

fn strip_label(cx: &mut VisualTestContext, id: &'static str) -> String {
    strip_button(cx, id).label().expect("strip buttons have a name").to_owned()
}

fn click_strip(ws: &Entity<Workspace>, cx: &mut VisualTestContext, id: &'static str) {
    cx.update(|window, cx| {
        window.render_frame(cx);
        window.click(id, cx);
    });
    settle(ws, cx);
}

#[gpui_kit::test]
fn rd16_copy_and_move_point_away_from_the_active_pane_and_need_a_selection(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt", "b.txt"]);
    std::fs::write(env.root.join("data/keymap.json"), br#"[{"key": "f5", "action": "CopyToOtherPane"}]"#).unwrap();
    let (ws, cx, _) = split_with_selection(cx, &env);

    assert_eq!(strip_label(cx, "strip-copy"), "Copy 2 items to right pane", "the name carries the count");
    assert_eq!(strip_label(cx, "strip-move"), "Move 2 items to right pane");
    assert_ne!(strip_button(cx, "strip-copy").disabled(), Some(true), "a selection enables Copy");
    assert_ne!(strip_button(cx, "strip-move").disabled(), Some(true), "and Move");
    let f5 = Kbd::format(&Keystroke::parse("f5").unwrap());
    assert_eq!(
        strip_button(cx, "strip-copy").description(),
        Some(format!("Copy 2 items to out ({f5})").as_str()),
        "the tip names folder and key"
    );

    keys(&ws, cx, "tab");
    assert_eq!(ws.read_with(cx, |w, _| w.active_pane), 1, "precondition: the right pane is active");
    assert_eq!(strip_label(cx, "strip-copy"), "Copy to left pane", "the arrows turn with the active pane");
    assert_eq!(strip_button(cx, "strip-copy").disabled(), Some(true), "no selection, no Copy");
    assert_eq!(strip_button(cx, "strip-move").disabled(), Some(true), "no selection, no Move");

    keys(&ws, cx, "tab shift-up");
    assert_eq!(strip_label(cx, "strip-copy"), "Copy a.txt to right pane", "one item is named");
    assert_ne!(strip_button(cx, "strip-move").disabled(), Some(true));
}

#[gpui_kit::test]
fn th14_strip_buttons_are_icons_with_their_text_in_the_tooltip(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt", "b.txt"]);
    let (_ws, cx, _) = split_with_selection(cx, &env);
    set_ui_size(cx, UiSize::Large);
    for (id, tip) in [
        ("strip-copy", "Copy 2 items to out"),
        ("strip-move", "Move 2 items to out"),
        ("strip-compare", "Compare both folders"),
        ("strip-swap", "Swap the two panes"),
        ("strip-same", "Show this folder in the other pane"),
    ] {
        let button = strip_button(cx, id);
        assert!(button.description().is_some_and(|d| d.starts_with(tip)), "{id}: tooltip {:?}", button.description());
        let b = button.bounds();
        assert_eq!(b.size.width, b.size.height, "{id} is a square icon button, no label beside the glyph: {b:?}");
        let strip = strip_button(cx, "pane-strip").bounds();
        assert!(b.left() >= strip.left() && b.right() <= strip.right(), "{id} {b:?} fits the strip {strip:?} at the largest text size");
    }
    let count = cx.debug_bounds("strip-count").expect("ready: the count shows");
    let copy = strip_button(cx, "strip-copy").bounds();
    assert!(count.bottom() <= copy.top(), "the count {count:?} sits above Copy {copy:?}, not over it");
}

#[gpui_kit::test]
fn th14_copy_and_move_glyphs_point_toward_the_inactive_pane(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt", "b.txt"]);
    let (ws, cx, _) = split_with_selection(cx, &env);
    assert!(cx.debug_bounds("strip-copy-glyph-move-right").is_some(), "left pane active: Copy points right");
    assert!(cx.debug_bounds("strip-move-glyph-arrow-right-to-line").is_some(), "and Move too");
    let copy_with_selection = strip_button(cx, "strip-copy").bounds();

    keys(&ws, cx, "tab");
    assert!(cx.debug_bounds("strip-copy-glyph-move-left").is_some(), "right pane active: Copy points left");
    assert!(cx.debug_bounds("strip-move-glyph-arrow-left-to-line").is_some(), "and Move too");
    assert!(cx.debug_bounds("strip-count").is_none(), "no selection, no count badge");
    assert_eq!(strip_button(cx, "strip-copy").bounds(), copy_with_selection, "Copy keeps its place without a selection");
}

#[gpui_kit::test]
fn rd16_a_strip_click_copies_like_f5_and_the_list_keeps_the_focus(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt", "b.txt", "c.txt"]);
    let (ws, cx, out) = split_with_selection(cx, &env);

    click_strip(&ws, cx, "strip-copy");
    assert!(menu_item(cx, "Copy").is_some(), "the same confirm as F5 opened");
    keys(&ws, cx, "enter");
    settle_until(&ws, cx, "files copied", |_| exist(&out, &["a.txt", "b.txt"]));
    assert!(!out.join("c.txt").exists(), "only the selection is copied");
    // A closed dialog hands the focus back after its exit transition.
    cx.executor().advance_clock(std::time::Duration::from_secs(1));
    cx.update(|window, cx| window.render_frame(cx));
    assert!(pane_focused(&ws, cx, 0), "the focus is back in the active pane's list");
}

#[gpui_kit::test]
fn rd16_compare_opens_with_both_folders(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt", "b.txt"]);
    let (ws, cx, out) = split_with_selection(cx, &env);

    click_strip(&ws, cx, "strip-compare");
    assert!(dialog_open(cx), "Compare opened");
    let view = ws.read_with(cx, |w, _| w.dialog_view.as_ref().and_then(|v| v.upgrade())).expect("the dialog shows a view");
    let view = view.downcast::<CompareView>().expect("a compare view");
    let roots =
        view.read_with(cx, |v, cx| (PathBuf::from(v.left.read(cx).value().as_ref()), PathBuf::from(v.right.read(cx).value().as_ref())));
    assert_eq!(roots, (env.work(), out));
}

#[gpui_kit::test]
fn rd16_same_disables_copy_and_swap_turns_the_arrows(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt", "b.txt"]);
    let (ws, cx, _) = split_with_selection(cx, &env);

    click_strip(&ws, cx, "strip-same");
    assert_eq!((location(&ws, cx, 0), location(&ws, cx, 1)), (env.work(), env.work()), "both panes show one folder");
    assert_eq!(strip_button(cx, "strip-copy").disabled(), Some(true), "Copy into the same folder is off");

    click_strip(&ws, cx, "strip-swap");
    assert_eq!(ws.read_with(cx, |w, _| w.active_pane), 1, "the active tab moved to the right");
    assert!(pane_focused(&ws, cx, 1), "its list keeps the focus");
    assert_eq!(strip_label(cx, "strip-move"), "Move 2 items to left pane");
}

#[gpui_kit::test]
fn rd16_the_keyboard_reaches_the_strip_and_space_presses_a_button(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt", "b.txt"]);
    let (ws, cx, _) = split_with_selection(cx, &env);

    // Tab in a split list switches the pane: Shift-Tab steps out of the list, then Tab walks the controls.
    keys(&ws, cx, "shift-tab");
    for _ in 0..20 {
        if strip_button(cx, "strip-copy").focused() == Some(true) {
            break;
        }
        cx.update(|window, cx| window.press("tab", cx));
    }
    assert_eq!(strip_button(cx, "strip-copy").focused(), Some(true), "Tab reached the strip");
    cx.update(|window, cx| window.press("space", cx));
    settle(&ws, cx);
    assert!(menu_item(cx, "Copy").is_some(), "Space pressed Copy");

    keys(&ws, cx, "escape");
    cx.executor().advance_clock(std::time::Duration::from_secs(1));
    cx.update(|window, cx| window.render_frame(cx));
    assert!(pane_focused(&ws, cx, 0), "the closed confirm hands the focus to the list, not back to the strip");
}
