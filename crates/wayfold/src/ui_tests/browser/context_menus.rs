//! Spec 10 T16: the browser's context menus offer only what fits the right-clicked entry, and the
//! items that act on it (Paste into a folder, Compare Folders) act on what the menu was opened for.

use super::harness::{Env, dialog_open, keys, menu_item, names, open, right_click_row, settle, settle_until};
use crate::app::actions::{CompareFolders, ViewColumns, ViewIcons};
use crate::ui::browser::clipboard::{ClipMode, FileClipboard};
use crate::ui::browser::selection_bar::test_share;
use crate::ui::shell::workspace::Workspace;
use crate::ui::tools::compare::CompareView;
use gpui_kit::component::WindowExt as _;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{Entity, Modifiers, MouseButton, MouseDownEvent, MouseUpEvent, Pixels, Point, TestAppContext, VisualTestContext, point, px};
use std::path::PathBuf;

fn choose(cx: &mut VisualTestContext, label: &str) {
    let item = menu_item(cx, label).unwrap_or_else(|| panic!("{label} is in the menu"));
    cx.simulate_click(item.bounds().center(), Modifiers::none());
}

/// Right-clicks the empty space well below the drawn element `selector` (a row or tile).
fn right_click_below(ws: &Entity<Workspace>, cx: &mut VisualTestContext, selector: &'static str) {
    right_click(ws, cx, selector, px(300.));
}

/// Right-clicks `below` under the center of the drawn element `selector`.
fn right_click(ws: &Entity<Workspace>, cx: &mut VisualTestContext, selector: &'static str, below: Pixels) {
    cx.update(|window, cx| window.render_frame(cx));
    let position: Point<Pixels> = cx.debug_bounds(selector).expect("element is drawn").center() + point(px(0.), below);
    let down = MouseDownEvent { button: MouseButton::Right, position, modifiers: Modifiers::none(), click_count: 1, first_mouse: false };
    cx.simulate_event(down);
    cx.simulate_event(MouseUpEvent { button: MouseButton::Right, position, modifiers: Modifiers::none(), click_count: 1 });
    settle(ws, cx);
}

fn selection_is_empty(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> bool {
    ws.read_with(cx, |w, _| w.tab().selection.is_empty())
}

fn compare_roots(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> (PathBuf, PathBuf) {
    assert!(dialog_open(cx), "Compare did not open");
    let view = ws.read_with(cx, |w, _| w.dialog_view.as_ref().and_then(|v| v.upgrade())).expect("the dialog shows a view");
    let view = view.downcast::<CompareView>().expect("a compare view");
    view.read_with(cx, |v, cx| (v.left.read(cx).value().to_string().into(), v.right.read(cx).value().to_string().into()))
}

#[gpui_kit::test]
fn t16_a_folder_menu_has_no_open_with(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    std::fs::create_dir(env.work().join("photos")).unwrap();
    let (ws, cx) = open(cx, &env);

    right_click_row(&ws, cx, "photos");
    assert!(menu_item(cx, "Open").is_some(), "the context menu is open");
    assert!(menu_item(cx, "Open With…").is_none(), "folders get no Open With");
    keys(&ws, cx, "escape");

    right_click_row(&ws, cx, "a.txt");
    assert!(menu_item(cx, "Open With…").is_some(), "files keep Open With");
}

#[gpui_kit::test]
fn share_in_the_file_menu_shares_the_right_clicked_file(cx: &mut TestAppContext) {
    test_share::set_supported(true);
    let env = Env::new(&["a.txt", "b.txt"]);
    let (ws, cx) = open(cx, &env);

    right_click_row(&ws, cx, "b.txt");
    choose(cx, "Share…");
    settle(&ws, cx);
    let shared: Vec<_> = test_share::shown().into_iter().map(|(paths, _)| paths).collect();
    assert_eq!(shared, [vec![env.work().join("b.txt")]], "the picker opened once, for the clicked file");
}

#[gpui_kit::test]
fn t16_paste_on_a_folder_pastes_into_that_folder(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    std::fs::create_dir(env.work().join("box")).unwrap();
    let (ws, cx) = open(cx, &env);
    let copied = env.work().join("a.txt");
    ws.update(cx, |w, _| {
        w.clipboard = Some(FileClipboard { mode: ClipMode::Copy, sources: [copied].into(), revision: 1, pasteboard_change: None })
    });

    right_click_row(&ws, cx, "box");
    choose(cx, "Paste");
    let pasted = env.work().join("box/a.txt");
    settle_until(&ws, cx, "pasted into box", |_| pasted.exists());
    assert!(env.work().join("a.txt").exists(), "a copy keeps the source");
}

#[gpui_kit::test]
fn t16_cut_and_paste_on_a_folder_moves_into_it_and_undoes(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    std::fs::create_dir(env.work().join("box")).unwrap();
    let (ws, cx) = open(cx, &env);
    keys(&ws, cx, "down down cmd-x");
    assert_eq!(names(&ws, cx), ["box", "a.txt"], "folders first");

    right_click_row(&ws, cx, "box");
    choose(cx, "Paste");
    settle_until(&ws, cx, "moved into box", |cx| names(&ws, cx) == ["box"]);
    assert!(env.work().join("box/a.txt").exists(), "a.txt is in box");

    keys(&ws, cx, "cmd-z");
    settle_until(&ws, cx, "move undone", |cx| names(&ws, cx) == ["box", "a.txt"]);
    assert!(!env.work().join("box/a.txt").exists(), "undo took a.txt out of box");
}

#[gpui_kit::test]
fn t16_compare_folders_compares_the_two_selected_folders(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    for dir in ["left", "right", "other"] {
        std::fs::create_dir(env.work().join(dir)).unwrap();
    }
    let (ws, cx) = open(cx, &env);
    keys(&ws, cx, "down shift-down");
    settle(&ws, cx);

    right_click_row(&ws, cx, "left");
    choose(cx, "Compare Folders…");
    settle(&ws, cx);
    assert_eq!(compare_roots(&ws, cx), (env.work().join("left"), env.work().join("other")), "sorted by name: left, other, right");
}

#[gpui_kit::test]
fn t16_compare_takes_two_selected_folders_over_the_two_panes(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let right = env.work().join("right");
    for dir in ["right/x", "right/y"] {
        std::fs::create_dir_all(env.work().join(dir)).unwrap();
    }
    let (ws, cx) = open(cx, &env);
    keys(&ws, cx, "cmd-shift-d");
    ws.update(cx, |w, cx| w.navigate(right.clone(), cx));
    settle(&ws, cx);

    cx.dispatch_action(CompareFolders);
    assert_eq!(compare_roots(&ws, cx), (env.work(), right.clone()), "no selection: the two panes' folders");
    cx.update(|window, cx| window.close_dialog(cx));

    keys(&ws, cx, "down shift-down");
    cx.dispatch_action(CompareFolders);
    assert_eq!(compare_roots(&ws, cx), (right.join("x"), right.join("y")), "two selected folders win over the panes");
}

#[gpui_kit::test]
fn t16_get_info_on_files_does_not_size_the_current_folder(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let (ws, cx) = open(cx, &env);
    let sizes_work = |ws: &Entity<Workspace>, cx: &mut VisualTestContext| ws.read_with(cx, |w, _| w.folder_sizes.contains_key(&env.work()));

    keys(&ws, cx, "down cmd-i");
    assert!(ws.read_with(cx, |w, _| w.preview_open), "Get Info opens the info");
    assert!(!sizes_work(&ws, cx), "a file selection scans no folder");

    ws.update(cx, |w, _| w.tab_mut().selection.clear());
    keys(&ws, cx, "cmd-i");
    assert!(sizes_work(&ws, cx), "with nothing selected Get Info sizes the current folder");
}

#[gpui_kit::test]
fn t16_right_click_on_empty_space_clears_the_selection_first(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt", "b.txt"]);
    let (ws, cx) = open(cx, &env);
    keys(&ws, cx, "down shift-down");
    assert!(!selection_is_empty(&ws, cx));

    right_click_below(&ws, cx, "list-row-b.txt");
    assert!(menu_item(cx, "New Folder").is_some(), "the background menu is open");
    assert!(selection_is_empty(&ws, cx), "background items act on the folder, not the old selection");
}

#[gpui_kit::test]
fn t16_the_icon_view_has_the_background_menu(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let (ws, cx) = open(cx, &env);
    cx.dispatch_action(ViewIcons);
    keys(&ws, cx, "right");
    assert!(!selection_is_empty(&ws, cx));

    right_click_below(&ws, cx, "icon-tile-a.txt");
    assert!(menu_item(cx, "New Folder").is_some(), "the icon view shows the background menu");
    assert!(selection_is_empty(&ws, cx));
}

#[gpui_kit::test]
fn t16_the_column_view_background_acts_on_the_current_folder(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let sub = env.work().join("sub");
    std::fs::create_dir(&sub).unwrap();
    std::fs::write(sub.join("inner.txt"), b"x").unwrap();
    let (ws, cx) = open(cx, &env);
    cx.dispatch_action(ViewColumns);
    ws.update(cx, |w, cx| w.navigate(sub.clone(), cx));
    settle(&ws, cx);
    keys(&ws, cx, "down");
    assert!(!selection_is_empty(&ws, cx));

    right_click_below(&ws, cx, "col-row-a.txt");
    assert!(menu_item(cx, "New Folder").is_some(), "the columns show the background menu");
    assert_eq!(ws.read_with(cx, |w, _| w.tab().location.clone()), sub, "the current folder stays");
    assert!(selection_is_empty(&ws, cx));
}

#[gpui_kit::test]
fn t16_a_column_row_gets_the_entry_menu_that_acts_on_it(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let sub = env.work().join("sub");
    std::fs::create_dir(&sub).unwrap();
    std::fs::write(sub.join("inner.txt"), b"x").unwrap();
    let (ws, cx) = open(cx, &env);
    cx.dispatch_action(ViewColumns);
    ws.update(cx, |w, cx| w.navigate(sub.clone(), cx));
    settle(&ws, cx);

    right_click(&ws, cx, "col-row-inner.txt", px(0.));
    assert!(menu_item(cx, "Rename").is_some() && menu_item(cx, "New Folder").is_none(), "a row in the current column gets the entry menu");
    keys(&ws, cx, "escape");

    // a.txt is in the parent column: the right-click selects it there, so Duplicate copies a.txt.
    right_click(&ws, cx, "col-row-a.txt", px(0.));
    assert!(menu_item(cx, "Rename").is_some() && menu_item(cx, "New Folder").is_none(), "a row in another column gets the entry menu");
    choose(cx, "Duplicate");
    settle_until(&ws, cx, "a.txt duplicated", |_| std::fs::read_dir(env.work()).unwrap().count() == 3);
    assert_eq!(std::fs::read_dir(&sub).unwrap().count(), 1, "nothing was duplicated in the old current folder");
}

#[gpui_kit::test]
fn t16_duplicate_on_one_of_two_selected_column_rows_copies_both(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt", "b.txt"]);
    let (ws, cx) = open(cx, &env);
    cx.dispatch_action(ViewColumns);
    settle(&ws, cx);
    keys(&ws, cx, "down shift-down");
    assert_eq!(ws.read_with(cx, |w, _| w.tab().selection.len()), 2);

    right_click(&ws, cx, "col-row-a.txt", px(0.));
    choose(cx, "Duplicate");
    settle_until(&ws, cx, "both duplicated", |_| std::fs::read_dir(env.work()).unwrap().count() == 4);
    assert_eq!(names(&ws, cx), ["a copy.txt", "a.txt", "b copy.txt", "b.txt"]);
}

#[gpui_kit::test]
fn t16_a_column_row_menu_in_the_inactive_pane_acts_on_that_pane(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let other = env.work().join("other");
    std::fs::create_dir(&other).unwrap();
    std::fs::write(other.join("p2.txt"), b"x").unwrap();
    let (ws, cx) = open(cx, &env);
    cx.dispatch_action(ViewColumns);
    keys(&ws, cx, "cmd-shift-d");
    ws.update(cx, |w, cx| w.navigate(other.clone(), cx));
    settle(&ws, cx);
    keys(&ws, cx, "cmd-alt-left");
    assert_eq!(ws.read_with(cx, |w, _| w.active_pane), 0, "pane 1 is active");

    right_click(&ws, cx, "col-row-p2.txt", px(0.));
    let (active, pane1) = ws.read_with(cx, |w, _| (w.active_pane, w.panes[0].tab().location.clone()));
    assert_eq!((active, pane1), (1, env.work()), "pane 2 became active; pane 1 stays where it was");
    choose(cx, "Duplicate");
    settle_until(&ws, cx, "p2.txt duplicated", |_| std::fs::read_dir(&other).unwrap().count() == 2);
    assert_eq!(std::fs::read_dir(env.work()).unwrap().count(), 2, "nothing was duplicated in pane 1's folder");
}

fn tag_blue(path: &std::path::Path) {
    wayfold_core::fs::tags::write(path, &[wayfold_core::fs::tags::Tag { name: "Blue".into(), color: 4 }]).unwrap();
}

fn selection(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> Vec<PathBuf> {
    ws.read_with(cx, |w, _| w.tab().selection.iter().cloned().collect())
}

/// Opens the entry menu on `selector` with `plain.txt` selected first, so the right-click must move the selection.
fn assert_entry_menu_selects(ws: &Entity<Workspace>, cx: &mut VisualTestContext, selector: &'static str, target: &std::path::Path) {
    let plain = target.with_file_name("plain.txt");
    ws.update(cx, |w, cx| {
        w.tab_mut().select_only(&plain);
        cx.notify();
    });
    right_click(ws, cx, selector, px(0.));
    assert!(menu_item(cx, "Rename").is_some() && menu_item(cx, "New Folder").is_none(), "{selector} opens the entry menu");
    assert_eq!(selection(ws, cx), [target.to_path_buf()], "{selector}: the menu acts on the right-clicked item");
    keys(ws, cx, "escape");
}

// Regression guard for T-242: tag dots must not swallow the row's right-click in any view.
#[gpui_kit::test]
fn t242_a_tagged_item_opens_its_menu_in_list_icons_and_columns(cx: &mut TestAppContext) {
    let env = Env::new(&["blue.txt", "plain.txt"]);
    let blue = env.work().join("blue.txt");
    tag_blue(&blue);
    let (ws, cx) = open(cx, &env);

    assert_entry_menu_selects(&ws, cx, "list-row-blue.txt", &blue);
    cx.dispatch_action(ViewIcons);
    settle(&ws, cx);
    assert_entry_menu_selects(&ws, cx, "icon-marks-blue.txt", &blue);
    cx.dispatch_action(ViewColumns);
    settle(&ws, cx);
    assert_entry_menu_selects(&ws, cx, "col-row-blue.txt", &blue);
}

/// Selector of a search result row: the full path, as same-named hits of different folders must differ.
fn result_row(path: &std::path::Path) -> &'static str {
    Box::leak(format!("result-row-{}", path.display()).into_boxed_str())
}

fn result_paths(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> Vec<PathBuf> {
    ws.read_with(cx, |w, _| w.search.results.iter().map(|e| e.path.clone()).collect())
}

fn sorted_names(dir: &std::path::Path) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
    v.sort();
    v
}

/// A real recursive filename search from the tab's folder `work`; its only hit lies in `work/sub`.
fn search_for_note(ws: &Entity<Workspace>, cx: &mut VisualTestContext, note: &std::path::Path) {
    ws.update(cx, |w, cx| {
        w.search.scope = crate::ui::browser::search::Scope::Recursive;
        crate::ui::browser::search::run_search(w, "note".into(), cx);
    });
    settle_until(ws, cx, "search finished", |cx| ws.read_with(cx, |w, _| !w.search.running));
    assert_eq!(result_paths(ws, cx), [note.to_path_buf()]);
}

// A tagged result's tint spans the whole row, whatever the name's length (rows of one width).
#[gpui_kit::test]
fn search_result_rows_span_the_full_width(cx: &mut TestAppContext) {
    let env = Env::new(&["note.txt", "note-with-a-much-longer-name-than-the-other.txt"]);
    let (short, long) = (env.work().join("note.txt"), env.work().join("note-with-a-much-longer-name-than-the-other.txt"));
    tag_blue(&short);
    let (ws, cx) = open(cx, &env);
    ws.update(cx, |w, cx| {
        w.search.scope = crate::ui::browser::search::Scope::Recursive;
        crate::ui::browser::search::run_search(w, "note".into(), cx);
    });
    settle_until(&ws, cx, "both results drawn", |cx| {
        cx.debug_bounds(result_row(&short)).is_some() && cx.debug_bounds(result_row(&long)).is_some()
    });
    let width = |cx: &mut VisualTestContext, selector: &'static str| cx.debug_bounds(selector).expect("drawn").size.width;
    let full = width(cx, "search-results-header");
    let (a, b) = (width(cx, result_row(&short)), width(cx, result_row(&long)));
    assert_eq!((a, b), (full, full), "every result row is as wide as the results list");
}

#[gpui_kit::test]
fn t242_result_menu_acts_in_the_result_folder_and_updates_the_results(cx: &mut TestAppContext) {
    let env = Env::new(&["plain.txt"]);
    let sub = env.work().join("sub");
    std::fs::create_dir(&sub).unwrap();
    let note = sub.join("note.txt");
    std::fs::write(&note, b"x").unwrap();
    let (ws, cx) = open(cx, &env);
    search_for_note(&ws, cx, &note);

    choose_after_right_click(&ws, cx, &note, "Rename");
    assert!(dialog_open(cx), "Rename did not open");
    cx.simulate_input("memo");
    keys(&ws, cx, "enter");
    let memo = sub.join("memo.txt");
    settle_until(&ws, cx, "result renamed", |cx| result_paths(&ws, cx) == [memo.clone()]);
    assert!(memo.exists() && !note.exists(), "renamed in sub");
    assert_eq!(selection(&ws, cx), std::slice::from_ref(&memo), "the renamed result stays selected");

    // The closed dialog hands focus back after its exit transition, which runs on the test clock.
    cx.executor().advance_clock(std::time::Duration::from_secs(1));
    keys(&ws, cx, "cmd-z");
    settle_until(&ws, cx, "rename undone in the results", |cx| result_paths(&ws, cx) == [note.clone()]);
    assert!(note.exists());

    choose_after_right_click(&ws, cx, &note, "Compress…");
    assert!(dialog_open(cx), "Create Archive did not open");
    cx.update(|window, cx| window.click("arc-create", cx));
    let zip = sub.join("note.txt.zip");
    settle_until(&ws, cx, "archive written next to the result", |_| zip.exists());
    let status = ws.read_with(cx, |w, _| w.status.clone().unwrap_or_default().to_string());
    assert!(status.contains(&zip.display().to_string()), "the status names the archive: {status}");

    choose_after_right_click(&ws, cx, &note, "Move to Trash");
    settle_until(&ws, cx, "trashed result left the list", |cx| result_paths(&ws, cx).is_empty());
    assert!(!note.exists(), "trashed from sub");
    assert_eq!(sorted_names(&sub), ["note.txt.zip"]);
    assert_eq!(sorted_names(&env.work()), ["plain.txt", "sub"], "nothing changed in the tab's folder");
    assert!(ws.read_with(cx, |w, _| w.search.active_for(w.tab().id)), "the results stay shown");
}

#[gpui_kit::test]
fn t242_show_in_enclosing_folder_ends_the_search_and_selects_the_item(cx: &mut TestAppContext) {
    let env = Env::new(&["plain.txt"]);
    let sub = env.work().join("sub");
    std::fs::create_dir(&sub).unwrap();
    let note = sub.join("note.txt");
    std::fs::write(&note, b"x").unwrap();
    let (ws, cx) = open(cx, &env);
    search_for_note(&ws, cx, &note);

    choose_after_right_click(&ws, cx, &note, "Show in Enclosing Folder");
    settle(&ws, cx);
    assert!(!ws.read_with(cx, |w, _| w.search.active_for(w.tab().id)), "the search ended");
    assert_eq!(ws.read_with(cx, |w, _| w.tab().location.clone()), sub);
    assert_eq!(selection(&ws, cx), std::slice::from_ref(&note));
    assert_eq!(names(&ws, cx), ["note.txt"]);

    right_click_row(&ws, cx, "note.txt");
    assert!(menu_item(cx, "Show in Enclosing Folder").is_none(), "only search results offer it");
}

#[gpui_kit::test]
fn t242_removing_the_tag_drops_the_result_of_a_tag_search(cx: &mut TestAppContext) {
    let env = Env::new(&["plain.txt"]);
    let sub = env.work().join("sub");
    std::fs::create_dir(&sub).unwrap();
    let blue = sub.join("blue.txt");
    std::fs::write(&blue, b"x").unwrap();
    std::fs::write(sub.join("plain.txt"), b"x").unwrap();
    tag_blue(&blue);
    let (ws, cx) = open(cx, &env);

    ws.update(cx, |w, cx| w.toggle_tag_filter("Blue", cx));
    settle_until(&ws, cx, "tag search finished", |cx| ws.read_with(cx, |w, _| !w.search.running));
    // Spotlight does not index the temp home, so the hit is put in by hand.
    ws.update(cx, |w, cx| {
        w.search.results = vec![wayfold_core::fs::stat_entry(&blue)];
        cx.notify();
    });

    assert_entry_menu_selects(&ws, cx, result_row(&blue), &blue);
    choose_after_right_click(&ws, cx, &blue, "Tags…");
    assert!(dialog_open(cx), "Tags did not open");
    cx.update(|window, cx| window.click("tag-Blue", cx));
    settle_until(&ws, cx, "untagged result left the list", |cx| result_paths(&ws, cx).is_empty());
    assert!(wayfold_core::fs::tags::read(&blue).is_empty(), "the tag was removed on disk");
    assert!(ws.read_with(cx, |w, _| w.search.active_for(w.tab().id)), "the tag results stay shown");
}

fn choose_after_right_click(ws: &Entity<Workspace>, cx: &mut VisualTestContext, path: &std::path::Path, label: &str) {
    right_click(ws, cx, result_row(path), px(0.));
    choose(cx, label);
    settle(ws, cx);
}

#[gpui_kit::test]
fn a_multi_selection_menu_is_headed_by_its_item_count(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt", "b.txt", "c.txt"]);
    let (ws, cx) = open(cx, &env);
    keys(&ws, cx, "down shift-down");

    right_click_row(&ws, cx, "b.txt");
    assert!(menu_item(cx, "Batch Rename…").is_some(), "the entry menu is open on the selection");
    assert!(menu_item(cx, "2 items").is_some(), "the header names the selection's size");
}

#[gpui_kit::test]
fn a_file_menu_is_headed_by_its_name_and_the_header_does_nothing(cx: &mut TestAppContext) {
    let env = Env::new(&["notes.txt", "other.txt"]);
    let (ws, cx) = open(cx, &env);

    right_click_row(&ws, cx, "notes.txt");
    let header = menu_item(cx, "notes.txt").expect("the header names the file");
    cx.simulate_click(header.bounds().center(), Modifiers::none());
    settle(&ws, cx);
    assert!(!dialog_open(cx), "the header runs no action");
    assert_eq!(names(&ws, cx), ["notes.txt", "other.txt"], "nothing changed on disk");
    let selected = ws.read_with(cx, |w, _| w.selected_entries().into_iter().map(|e| e.name).collect::<Vec<_>>());
    assert_eq!(selected, [std::ffi::OsString::from("notes.txt")], "the selection stays");
}

#[gpui_kit::test]
fn the_background_menu_is_headed_by_the_current_folder(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let (ws, cx) = open(cx, &env);
    let title = ws.read_with(cx, |w, _| w.tab().title());

    right_click_below(&ws, cx, "list-row-a.txt");
    assert!(menu_item(cx, "New Folder").is_some(), "the background menu is open");
    assert!(menu_item(cx, &title).is_some(), "the header names the current folder {title}");
}
