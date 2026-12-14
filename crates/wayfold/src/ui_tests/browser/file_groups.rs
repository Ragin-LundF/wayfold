//! TH-10: Folders / Files group headings, collapsing them and what a collapsed group keeps out of reach.

use super::folders_first::env_with_dirs;
use super::harness::{keys, menu_item, names, open, scroll_settings_to, settle, settle_until};
use crate::app::actions::{
    ToggleFilesGroup, ToggleFolderGroups, ToggleFoldersFirst, ToggleFoldersGroup, ToggleGroupByKind, ToggleSplit, ViewColumns, ViewIcons,
    ViewList,
};
use crate::app::settings_model::Settings;
use crate::app::state::FileGroup;
use crate::ui::browser::DisplayItem;
use crate::ui::shell::chrome::{PaneCounts, status_info};
use crate::ui::shell::workspace::Workspace;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{Entity, Modifiers, MouseButton, MouseDownEvent, MouseUpEvent, TestAppContext, VisualTestContext};
use std::collections::HashSet;
use std::path::PathBuf;

/// The list items as text: "Folders 2" for a group heading, "kind Folders" for a Group by Kind header, names for rows.
fn items(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> Vec<String> {
    ws.read_with(cx, |w, _| {
        let (rows, items) = w.display_for(w.tab());
        items
            .iter()
            .map(|item| match item {
                DisplayItem::Group(group, n) => format!("{} {n}", group.label()),
                DisplayItem::Header(kind) => format!("kind {kind}"),
                DisplayItem::Row(i) => rows[*i].entry.name.to_string_lossy().into_owned(),
            })
            .collect()
    })
}

fn click_heading(ws: &Entity<Workspace>, cx: &mut VisualTestContext, group: FileGroup) {
    cx.update(|window, cx| window.render_frame(cx));
    let selector: &'static str = Box::leak(format!("file-group-{}", group.label()).into_boxed_str());
    let heading = cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector} not painted"));
    cx.simulate_click(heading.center(), Modifiers::none());
    settle(ws, cx);
}

fn painted(cx: &mut VisualTestContext, selector: &'static str) -> bool {
    cx.update(|window, cx| window.render_frame(cx));
    cx.debug_bounds(selector).is_some()
}

#[gpui_kit::test]
fn headings_count_each_group_and_a_collapsed_group_leaves_the_selection_and_the_trash(cx: &mut TestAppContext) {
    let env = env_with_dirs(&["a.txt", "c.txt"], &["b-dir"]);
    let (ws, cx) = open(cx, &env);
    assert_eq!(items(&ws, cx), ["Folders 1", "b-dir", "Files 2", "a.txt", "c.txt"]);

    keys(&ws, cx, "cmd-a");
    click_heading(&ws, cx, FileGroup::Files);
    assert_eq!(items(&ws, cx), ["Folders 1", "b-dir", "Files 2"], "the heading stays, its rows go");
    let selection = ws.read_with(cx, |w, _| w.tab().selection.clone());
    assert_eq!(selection, HashSet::from([env.work().join("b-dir")]));
    let info = ws.read_with(cx, |w, _| status_info(&PaneCounts::of(w, w.active_pane)));
    assert_eq!(info, "3 items · 1 selected", "collapsed items still belong to the folder");

    keys(&ws, cx, "cmd-backspace");
    settle_until(&ws, cx, "b-dir trashed and gone from the listing", |cx| ws.read_with(cx, |w, _| w.listed_rows_for(w.tab()).len() == 2));
    assert!(env.work().join("a.txt").exists() && env.work().join("c.txt").exists(), "hidden files stay untouched");

    click_heading(&ws, cx, FileGroup::Files);
    assert_eq!(items(&ws, cx), ["Files 2", "a.txt", "c.txt"], "an empty group has no heading");
}

#[gpui_kit::test]
fn arrow_keys_and_select_all_skip_headings_and_collapsed_rows(cx: &mut TestAppContext) {
    let env = env_with_dirs(&["f1.txt"], &["d1", "d2"]);
    let (ws, cx) = open(cx, &env);
    keys(&ws, cx, "down down down");
    let cursor = |ws: &Entity<Workspace>, cx: &mut VisualTestContext| ws.read_with(cx, |w, _| w.tab().cursor.clone());
    assert_eq!(cursor(&ws, cx), Some(env.work().join("f1.txt")), "the Files heading is no stop");

    keys(&ws, cx, "up");
    click_heading(&ws, cx, FileGroup::Folders);
    assert_eq!(cursor(&ws, cx), None, "a hidden cursor is dropped");
    keys(&ws, cx, "down up");
    assert_eq!(cursor(&ws, cx), Some(env.work().join("f1.txt")), "up does not reach the hidden folders");
    keys(&ws, cx, "cmd-a");
    let selection: Vec<PathBuf> = ws.read_with(cx, |w, _| w.tab().selection.iter().cloned().collect());
    assert_eq!(selection, [env.work().join("f1.txt")]);
}

#[gpui_kit::test]
fn group_by_kind_folders_first_off_and_the_setting_off_show_no_groups(cx: &mut TestAppContext) {
    let env = env_with_dirs(&["a.txt"], &["b-dir"]);
    let (ws, cx) = open(cx, &env);
    click_heading(&ws, cx, FileGroup::Files);

    cx.dispatch_action(ToggleGroupByKind);
    assert_eq!(items(&ws, cx), ["kind Folders", "b-dir", "kind Text", "a.txt"], "Group by Kind wins, collapsed rows return");
    cx.dispatch_action(ToggleGroupByKind);
    assert_eq!(names(&ws, cx), ["b-dir"], "the tab still has Files collapsed");

    cx.dispatch_action(ToggleFoldersFirst);
    assert_eq!(items(&ws, cx), ["a.txt", "b-dir"]);
    cx.dispatch_action(ToggleFoldersFirst);

    cx.dispatch_action(ToggleFolderGroups);
    assert!(!cx.update(|_, cx| cx.global::<Settings>().group_folders));
    assert_eq!(items(&ws, cx), ["b-dir", "a.txt"]);
}

#[gpui_kit::test]
fn a_collapsed_group_hides_its_icon_tiles_under_its_heading(cx: &mut TestAppContext) {
    let env = env_with_dirs(&["a.txt"], &["b-dir"]);
    let (ws, cx) = open(cx, &env);
    cx.dispatch_action(ViewIcons);
    settle(&ws, cx);
    assert!(painted(cx, "file-group-Folders") && painted(cx, "icon-tile-a.txt"));

    click_heading(&ws, cx, FileGroup::Files);
    assert!(painted(cx, "file-group-Files"), "the heading stays");
    assert!(!painted(cx, "icon-tile-a.txt"));
    assert!(painted(cx, "icon-tile-b-dir"));
}

/// T-542: without folders the icon view starts with the files, no empty heading line above them; collapsed, the lone
/// heading comes back so the files can be opened again.
#[gpui_kit::test]
fn icons_of_a_folder_without_subfolders_start_at_the_top(cx: &mut TestAppContext) {
    let env = env_with_dirs(&["a.txt", "b.txt"], &[]);
    let (ws, cx) = open(cx, &env);
    cx.dispatch_action(ViewIcons);
    settle(&ws, cx);
    assert_eq!(items(&ws, cx), ["a.txt", "b.txt"]);
    assert!(!painted(cx, "file-group-Files") && !painted(cx, "file-group-Folders"));
    let list_top = cx.debug_bounds("pane-header-0").expect("path row").bottom();
    let tile_top = cx.debug_bounds("icon-tile-a.txt").expect("tile").top();
    assert!(tile_top - list_top < gpui_kit::px(20.), "first tile right under the path row: {list_top:?} vs {tile_top:?}");

    cx.dispatch_action(ToggleFilesGroup);
    settle(&ws, cx);
    assert_eq!(items(&ws, cx), ["Files 2"], "collapsed, the heading shows to open the group again");
}

/// T-544: in the icon view a heading line is about as low as a list heading, not a whole tile line, so the first
/// heading sits at the top with its tiles right under it; a line of tiles is as tall as an icon, a two-line name and
/// the tag dots, also when every name there fits on one line.
#[gpui_kit::test]
fn icon_headings_are_low_and_tile_lines_fit_their_tiles(cx: &mut TestAppContext) {
    let dirs: Vec<String> = (0..24).map(|i| format!("d{i:02}")).collect();
    let env = env_with_dirs(&["a.txt", "b.txt"], &dirs.iter().map(String::as_str).collect::<Vec<_>>());
    let (ws, cx) = open(cx, &env);
    cx.dispatch_action(ViewIcons);
    settle(&ws, cx);
    cx.update(|window, cx| window.render_frame(cx));
    let per_row = ws.read_with(cx, |w, _| w.icons_per_line(w.tab()));
    assert!((2..24).contains(&per_row), "the test needs two lines of folders, got {per_row} per line");

    let bounds = |cx: &mut VisualTestContext, selector: String| cx.debug_bounds(Box::leak(selector.into_boxed_str())).expect("drawn");
    let path_row = bounds(cx, "pane-header-0".into());
    let folders = bounds(cx, "file-group-Folders".into());
    let files = bounds(cx, "file-group-Files".into());
    let heading_h = cx.update(|_, cx| crate::ui::shell::theme::icon_heading_h(cx.global::<Settings>()));
    assert_eq!(folders.size.height, gpui_kit::px(heading_h), "a heading line has its own height");
    assert!((28. ..=36.).contains(&heading_h), "about as low as a list heading: {heading_h}");
    assert!(folders.top() - path_row.bottom() < gpui_kit::px(20.), "no band above the first heading: {path_row:?} vs {folders:?}");
    let first = bounds(cx, "icon-tile-d00".into());
    assert!(first.top() - folders.bottom() < gpui_kit::px(8.), "the tiles follow their heading: {folders:?} vs {first:?}");

    let (rem, text_line) = cx.update(|window, _| {
        let rem = window.rem_size();
        let font_size = gpui_kit::rems(0.75).to_pixels(rem);
        (rem, window.pixel_snap(window.text_style().line_height.to_pixels(font_size.into(), rem)))
    });
    // p_2 padding and two gap_1 gaps (1.5 rem), the 36 pt icon, two name lines and the 9 pt tag dots.
    let fitted = rem * 1.5 + gpui_kit::px(36.) + text_line * 2. + gpui_kit::px(9.);
    assert!(
        (first.size.height - fitted).abs() < gpui_kit::px(0.5),
        "a one-line tile {:?} is sized for two lines ({fitted:?})",
        first.size.height
    );
    let next_line = bounds(cx, format!("icon-tile-{}", dirs[per_row]));
    assert_eq!(next_line.top() - first.top(), first.size.height + gpui_kit::px(8.), "lines are a tile plus an 8 pt gap apart");
    assert!(files.top() >= bounds(cx, format!("icon-tile-{}", dirs[23])).bottom(), "the Files heading follows the last folders");
}

/// T-536: ↑/↓ in the icon view move one line of tiles in the same column, across the group headings.
#[gpui_kit::test]
fn icon_view_arrows_move_by_line_and_keep_the_column_across_groups(cx: &mut TestAppContext) {
    let dirs: Vec<String> = (0..30).map(|i| format!("d{i:02}")).collect();
    let env = env_with_dirs(&["f0.txt", "f1.txt", "f2.txt"], &dirs.iter().map(String::as_str).collect::<Vec<_>>());
    let (ws, cx) = open(cx, &env);
    cx.dispatch_action(ViewIcons);
    settle(&ws, cx);
    cx.update(|window, cx| window.render_frame(cx));
    let per_row = ws.read_with(cx, |w, _| w.icons_per_line(w.tab()));
    assert!((3..30).contains(&per_row), "the test needs several lines of folders, got {per_row} per line");
    let name = |ix: usize| if ix < 30 { dirs[ix].clone() } else { format!("f{}.txt", ix - 30) };
    let cursor = |ws: &Entity<Workspace>, cx: &mut VisualTestContext| {
        ws.read_with(cx, |w, _| w.tab().cursor.as_ref().map(|c| c.file_name().unwrap().to_string_lossy().into_owned()))
    };

    keys(&ws, cx, "down");
    assert_eq!(cursor(&ws, cx), Some(name(0)), "without a cursor the first tile");
    keys(&ws, cx, "right down");
    assert_eq!(cursor(&ws, cx), Some(name(per_row + 1)), "down keeps the column");
    keys(&ws, cx, "up left");
    assert_eq!(cursor(&ws, cx), Some(name(0)));
    keys(&ws, cx, "up");
    assert_eq!(cursor(&ws, cx), Some(name(0)), "the top line stays");

    select(&ws, cx, env.work().join(name(29)));
    keys(&ws, cx, "down");
    assert_eq!(cursor(&ws, cx), Some(name(30 + (29 % per_row).min(2))), "into the Files group, same column or its last tile");
    select(&ws, cx, env.work().join(name(30)));
    keys(&ws, cx, "up");
    assert_eq!(cursor(&ws, cx), Some(name(29 / per_row * per_row)), "up from Files: the last folder line, first column");
}

/// T-536: Shift+↑/↓ in the icon view extend the selection by one line of tiles.
#[gpui_kit::test]
fn icon_view_shift_arrows_extend_the_selection_by_a_line(cx: &mut TestAppContext) {
    let dirs: Vec<String> = (0..30).map(|i| format!("d{i:02}")).collect();
    let env = env_with_dirs(&[], &dirs.iter().map(String::as_str).collect::<Vec<_>>());
    let (ws, cx) = open(cx, &env);
    cx.dispatch_action(ViewIcons);
    settle(&ws, cx);
    cx.update(|window, cx| window.render_frame(cx));
    let per_row = ws.read_with(cx, |w, _| w.icons_per_line(w.tab()));
    assert!((3..15).contains(&per_row), "the test needs several lines, got {per_row} per line");
    let span = |n: usize| (0..n).map(|i| env.work().join(&dirs[i])).collect::<HashSet<_>>();

    keys(&ws, cx, "down shift-down");
    assert_eq!(selection(&ws, cx), span(per_row + 1), "the first tile through the one below it");
    keys(&ws, cx, "shift-up");
    assert_eq!(selection(&ws, cx), span(1), "back up to the anchor");
}

/// T-536: split panes of different widths keep their own tiles per line; ↓ in the wide pane uses its own, even when
/// the narrow pane was drawn last.
#[gpui_kit::test]
fn icon_view_arrows_use_the_active_panes_tiles_per_line(cx: &mut TestAppContext) {
    let dirs: Vec<String> = (0..40).map(|i| format!("d{i:02}")).collect();
    let env = env_with_dirs(&[], &dirs.iter().map(String::as_str).collect::<Vec<_>>());
    let (ws, cx) = open(cx, &env);
    cx.dispatch_action(ToggleSplit);
    settle(&ws, cx);
    for pane in [1, 0] {
        ws.update_in(cx, |w, window, cx| w.activate_pane(pane, window, cx));
        cx.dispatch_action(ViewIcons);
        settle(&ws, cx);
    }
    ws.update(cx, |w, cx| {
        w.prefs.split_ratio = 0.75;
        cx.notify();
    });
    cx.update(|window, cx| window.render_frame(cx));
    let per_line =
        |pane: usize, ws: &Entity<Workspace>, cx: &mut VisualTestContext| ws.read_with(cx, |w, _| w.icons_per_line(w.panes[pane].tab()));
    let (wide, narrow) = (per_line(0, &ws, cx), per_line(1, &ws, cx));
    assert!(wide > narrow, "the wider pane fits more tiles per line: {wide} vs {narrow}");

    keys(&ws, cx, "down down");
    let cursor = ws.read_with(cx, |w, _| w.tab().cursor.clone());
    assert_eq!(cursor, Some(env.work().join(&dirs[wide])), "one line down in the wide pane");
}

#[gpui_kit::test]
fn the_browser_settings_checkbox_turns_the_groups_off(cx: &mut TestAppContext) {
    let env = env_with_dirs(&["a.txt"], &["b-dir"]);
    let (ws, cx) = open(cx, &env);
    keys(&ws, cx, "cmd-, cmd-2");
    scroll_settings_to(cx, "settings-folder-groups");
    crate::ui_tests::fileops::fda::click(&ws, cx, "settings-folder-groups");
    assert!(!cx.update(|_, cx| cx.global::<Settings>().group_folders));
    assert_eq!(items(&ws, cx), ["b-dir", "a.txt"]);
}

fn selection(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> HashSet<PathBuf> {
    ws.read_with(cx, |w, _| w.tab().selection.clone())
}

fn select(ws: &Entity<Workspace>, cx: &mut VisualTestContext, path: PathBuf) {
    ws.update(cx, |w, cx| {
        w.tab_mut().select_only(&path);
        cx.notify();
    });
}

#[gpui_kit::test]
fn folders_first_turned_on_in_another_window_drops_rows_it_hides_here(cx: &mut TestAppContext) {
    let env = env_with_dirs(&["a.txt"], &["b-dir"]);
    let (first, cx) = open(cx, &env);
    click_heading(&first, cx, FileGroup::Files);
    cx.dispatch_action(ToggleFoldersFirst);
    settle(&first, cx);
    select(&first, cx, env.work().join("a.txt"));

    cx.update(|_, cx| crate::ui::shell::windows::init(cx));
    let (handle, second) = cx.update(|_, cx| crate::ui::shell::windows::open_main_window(cx, crate::ui::shell::workspace::Start::Restore));
    let mut second_cx = VisualTestContext::from_window(handle, cx);
    second_cx.dispatch_action(ToggleFoldersFirst);
    settle(&second, &mut second_cx);
    settle(&first, cx);

    assert!(first.read_with(cx, |w, _| w.prefs.folders_first), "the prefs reached the first window");
    assert_eq!(names(&first, cx), ["b-dir"], "Files is still collapsed there");
    assert!(selection(&first, cx).is_empty(), "the hidden a.txt left the selection");
    assert_eq!(first.read_with(cx, |w, _| w.tab().cursor.clone()), None);
}

#[gpui_kit::test]
fn columns_to_list_and_the_end_of_a_search_drop_rows_a_collapsed_group_hides(cx: &mut TestAppContext) {
    let env = env_with_dirs(&["a.txt"], &["b-dir"]);
    let (ws, cx) = open(cx, &env);
    click_heading(&ws, cx, FileGroup::Files);

    cx.dispatch_action(ViewColumns);
    settle(&ws, cx);
    select(&ws, cx, env.work().join("a.txt"));
    cx.dispatch_action(ViewList);
    settle(&ws, cx);
    assert!(selection(&ws, cx).is_empty(), "columns have no groups, the list has Files collapsed");

    ws.update(cx, |w, cx| {
        w.search.scope = crate::ui::browser::search::Scope::Recursive;
        crate::ui::browser::search::run_search(w, "txt".into(), cx);
    });
    settle_until(&ws, cx, "the search", |cx| ws.read_with(cx, |w, _| !w.search.running && w.search.active_for(w.tab().id)));
    select(&ws, cx, env.work().join("a.txt"));
    crate::ui_tests::fileops::fda::click(&ws, cx, "search-close");
    assert!(!ws.read_with(cx, |w, _| w.search.active_for(w.tab().id)));
    assert!(selection(&ws, cx).is_empty(), "the results had no groups, the folder has Files collapsed");
}

#[gpui_kit::test]
fn revealing_a_file_opens_its_collapsed_group(cx: &mut TestAppContext) {
    let env = env_with_dirs(&["a.txt"], &["b-dir"]);
    let (ws, cx) = open(cx, &env);
    click_heading(&ws, cx, FileGroup::Files);

    let target = env.work().join("a.txt");
    assert!(ws.update(cx, |w, cx| w.reveal(target.clone(), cx)));
    settle(&ws, cx);
    assert_eq!(items(&ws, cx), ["Folders 1", "b-dir", "Files 1", "a.txt"]);
    assert_eq!(selection(&ws, cx), HashSet::from([target]));
}

#[gpui_kit::test]
fn headings_fold_from_the_palette_commands(cx: &mut TestAppContext) {
    let env = env_with_dirs(&["a.txt", "c.txt"], &["b-dir"]);
    let (ws, cx) = open(cx, &env);

    cx.dispatch_action(ToggleFoldersGroup);
    settle(&ws, cx);
    assert_eq!(names(&ws, cx), ["a.txt", "c.txt"]);
    cx.dispatch_action(ToggleFilesGroup);
    cx.dispatch_action(ToggleFoldersGroup);
    settle(&ws, cx);
    assert_eq!(names(&ws, cx), ["b-dir"]);

    cx.dispatch_action(ToggleGroupByKind);
    cx.dispatch_action(ToggleFoldersGroup);
    cx.dispatch_action(ToggleGroupByKind);
    settle(&ws, cx);
    assert_eq!(names(&ws, cx), ["b-dir"], "without shown groups the command changes nothing");
}

#[gpui_kit::test]
fn a_heading_opens_no_context_menu_and_cannot_be_dragged(cx: &mut TestAppContext) {
    let env = env_with_dirs(&["a.txt"], &["b-dir"]);
    let (ws, cx) = open(cx, &env);
    cx.update(|window, cx| window.render_frame(cx));
    let heading = cx.debug_bounds("file-group-Files").expect("Files heading painted").center();

    let down =
        MouseDownEvent { button: MouseButton::Right, position: heading, modifiers: Modifiers::none(), click_count: 1, first_mouse: false };
    cx.simulate_event(down);
    cx.simulate_event(MouseUpEvent { button: MouseButton::Right, position: heading, modifiers: Modifiers::none(), click_count: 1 });
    settle(&ws, cx);
    assert!(menu_item(cx, "New Folder").is_none() && menu_item(cx, "Open").is_none(), "no menu opened");

    let folder = cx.debug_bounds("file-group-Folders").expect("Folders heading painted").center();
    cx.update(|window, cx| window.drag(heading, folder, cx));
    settle(&ws, cx);
    assert!(selection(&ws, cx).is_empty(), "the drag selected nothing");
    assert!(env.work().join("a.txt").exists() && std::fs::read_dir(env.work().join("b-dir")).unwrap().next().is_none(), "nothing moved");
    assert_eq!(items(&ws, cx), ["Folders 1", "b-dir", "Files 1", "a.txt"]);
}
