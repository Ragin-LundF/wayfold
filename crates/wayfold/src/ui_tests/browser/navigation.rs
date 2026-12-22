//! UI-level P0 acceptance (spec 07 C): navigation U20, tabs and split U21, hidden vs system U22,
//! favorites U27 and session restore U28.

use super::folders_first::env_with_dirs;
use super::harness::{dialog_open, keys, names, open, settle, settle_until};
use crate::app::actions::{AddFavorite, SortBySize, ToggleSplit, ToggleSystem};
use crate::app::state::{Session, SortKey, ViewMode};
use crate::ui::shell::workspace::{Prefs, Start, Workspace};
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{Entity, Modifiers, TestAppContext, VisualTestContext, point, px};
use std::path::{Path, PathBuf};
use wayfold_core::store::storage;

fn path(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> PathBuf {
    ws.read_with(cx, |w, _| w.tab().location.clone())
}

fn selected(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> Vec<PathBuf> {
    ws.read_with(cx, |w, _| w.selected_entries().into_iter().map(|e| e.path).collect())
}

/// Clicks the element painted with debug selector `selector` (plain divs are not test-observed).
fn click(ws: &Entity<Workspace>, cx: &mut VisualTestContext, selector: &str) {
    cx.update(|window, cx| window.render_frame(cx));
    // `debug_bounds` takes a 'static selector; a few leaked bytes per test are fine.
    let bounds = cx.debug_bounds(selector.to_owned().leak()).unwrap_or_else(|| panic!("{selector} is not painted"));
    cx.simulate_click(bounds.center(), Modifiers::none());
    settle(ws, cx);
}

#[gpui_kit::test]
fn u20_history_up_home_path_entry_breadcrumb_and_selection_across_sorting(cx: &mut TestAppContext) {
    let env = env_with_dirs(&["a.txt", "b.txt"], &["sub"]);
    let (work, sub, home) = (env.work(), env.work().join("sub"), env.root.join("home"));
    // By name b.txt is last; by size (descending) the bigger b.txt moves above a.txt.
    std::fs::write(work.join("b.txt"), b"bigger than a.txt").unwrap();
    let (ws, cx) = open(cx, &env);

    keys(&ws, cx, "down cmd-down");
    assert_eq!(path(&ws, cx), sub);
    keys(&ws, cx, "cmd-up");
    assert_eq!(path(&ws, cx), work);
    assert_eq!(selected(&ws, cx), std::slice::from_ref(&sub), "going up selects the folder we came from");
    keys(&ws, cx, "cmd-[");
    assert_eq!(path(&ws, cx), sub);
    keys(&ws, cx, "cmd-]");
    assert_eq!(path(&ws, cx), work);
    keys(&ws, cx, "cmd-shift-h");
    assert_eq!(path(&ws, cx), home);

    keys(&ws, cx, "cmd-l");
    assert!(ws.read_with(cx, |w, _| w.path_editing), "Cmd+L did not start path editing");
    cx.simulate_input(&sub.display().to_string());
    keys(&ws, cx, "enter");
    assert_eq!(path(&ws, cx), sub);

    // Crumbs run from "/" (index 0) to the location; the one before the last is the parent.
    click(&ws, cx, &format!("crumb-0-{}", sub.ancestors().count() - 2));
    assert_eq!(path(&ws, cx), work);
    assert!(!ws.read_with(cx, |w, _| w.path_editing), "a crumb click navigates without starting path editing");

    keys(&ws, cx, "end");
    let file = work.join("b.txt");
    let row = |cx: &mut VisualTestContext| ws.read_with(cx, |w, _| w.rows().iter().position(|e| e.path == file));
    assert_eq!((selected(&ws, cx), row(cx)), (vec![file.clone()], Some(2)));
    cx.dispatch_action(SortBySize);
    settle(&ws, cx);
    assert_eq!(ws.read_with(cx, |w, _| w.tab().sort.key), SortKey::Size);
    assert_eq!(row(cx), Some(1), "sorting by size did not move the bigger file");
    assert_eq!(selected(&ws, cx), std::slice::from_ref(&file), "sorting dropped the selection");
}

fn painted(cx: &mut VisualTestContext, selector: &str) -> bool {
    cx.update(|window, cx| window.render_frame(cx));
    cx.debug_bounds(selector.to_owned().leak()).is_some()
}

fn locations(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> Vec<PathBuf> {
    ws.read_with(cx, |w, _| w.panes.iter().map(|p| p.tab().location.clone()).collect())
}

#[gpui_kit::test]
fn rd06_cmd_l_in_split_edits_only_the_active_panes_breadcrumb(cx: &mut TestAppContext) {
    let env = env_with_dirs(&["a.txt"], &["sub"]);
    let (work, sub) = (env.work(), env.work().join("sub"));
    let (ws, cx) = open(cx, &env);
    cx.dispatch_action(ToggleSplit);
    settle(&ws, cx);
    let (active, other) = ws.read_with(cx, |w, _| (w.active_pane, 1 - w.active_pane));

    keys(&ws, cx, "cmd-l");
    assert!(painted(cx, &format!("path-field-{active}")), "no path field in the active pane");
    assert!(!painted(cx, &format!("crumbs-{active}")), "the active pane still shows its crumbs");
    assert!(!painted(cx, &format!("path-field-{other}")), "the other pane got a path field");
    assert!(painted(cx, &format!("crumbs-{other}")), "the other pane lost its crumbs");

    cx.simulate_input(&sub.display().to_string());
    keys(&ws, cx, "enter");
    let mut want = vec![work.clone(), work];
    want[active] = sub;
    assert_eq!(locations(&ws, cx), want, "Return navigates the active pane only");
    assert!(painted(cx, &format!("crumbs-{active}")), "the crumbs are back after Return");
}

#[gpui_kit::test]
fn rd06_escape_cancels_path_editing_and_restores_the_crumbs(cx: &mut TestAppContext) {
    let env = env_with_dirs(&["a.txt"], &["sub"]);
    let (ws, cx) = open(cx, &env);

    keys(&ws, cx, "cmd-shift-g");
    assert!(painted(cx, "path-field-0"), "Go to Folder did not show the path field");
    cx.simulate_input("su");
    keys(&ws, cx, "escape");
    assert!(!ws.read_with(cx, |w, _| w.path_editing), "Escape did not end path editing");
    assert!(painted(cx, "crumbs-0") && !painted(cx, "path-field-0"));
    let label = cx.update(|window, _| window.find(("crumbs", 0usize)).label().map(str::to_owned));
    assert_eq!(label, Some(format!("Path {}, ⌘L to edit", env.work().display())), "the crumb row names its edit key");
    assert_eq!(path(&ws, cx), env.work(), "Escape navigated");
    let focus = ws.read_with(cx, |w, _| w.pane_focus[0].clone());
    assert!(cx.update(|window, _| focus.is_focused(window)), "the list does not have the focus back");
}

#[gpui_kit::test]
fn rd06_click_on_the_empty_breadcrumb_area_edits_that_pane(cx: &mut TestAppContext) {
    let env = env_with_dirs(&["a.txt"], &["sub"]);
    let sub = env.work().join("sub");
    let (ws, cx) = open(cx, &env);
    cx.dispatch_action(ToggleSplit);
    ws.update_in(cx, |w, window, cx| {
        w.navigate(sub.clone(), cx);
        w.activate_pane(0, window, cx);
    });
    settle(&ws, cx);
    let other = ws.read_with(cx, |w, _| 1 - w.active_pane);

    cx.update(|window, cx| window.render_frame(cx));
    let row = cx.debug_bounds(format!("crumbs-{other}").leak()).expect("crumbs not painted");
    // The row's 9-pt left padding, before the first crumb.
    cx.simulate_click(point(row.left() + px(8.), row.center().y), Modifiers::none());
    settle(&ws, cx);
    let (active, editing) = ws.read_with(cx, |w, _| (w.active_pane, w.path_editing));
    assert_eq!((active, editing), (other, true), "the click did not start editing in the clicked pane");
    assert!(painted(cx, &format!("path-field-{other}")));
    let text = ws.read_with(cx, |w, cx| w.path_input.read(cx).value().to_string());
    assert_eq!(text, locations(&ws, cx)[other].display().to_string(), "the field holds the clicked pane's path");
}

/// TH-08: Back and Forward live in each pane's path row; a press there moves that pane's history and activates it.
#[gpui_kit::test]
fn th08_back_and_forward_in_the_path_row_move_only_their_panes_history(cx: &mut TestAppContext) {
    let env = env_with_dirs(&["a.txt"], &["sub"]);
    let (work, sub) = (env.work(), env.work().join("sub"));
    let (ws, cx) = open(cx, &env);
    cx.dispatch_action(ToggleSplit);
    ws.update_in(cx, |w, window, cx| {
        w.activate_pane(1, window, cx);
        w.navigate(sub.clone(), cx);
        w.activate_pane(0, window, cx);
    });
    settle(&ws, cx);
    let press = |cx: &mut VisualTestContext, id: &'static str| {
        cx.update(|window, cx| {
            window.render_frame(cx);
            window.click((id, 1usize), cx);
        });
        settle(&ws, cx);
    };

    press(cx, "back");
    assert_eq!(locations(&ws, cx), [work.clone(), work.clone()], "Back in the right pane's row went back there only");
    assert_eq!(ws.read_with(cx, |w, _| w.active_pane), 1, "the press activated its pane");
    press(cx, "fwd");
    assert_eq!(locations(&ws, cx), [work.clone(), sub], "Forward returns to the folder");
    let disabled = cx.update(|window, cx| {
        window.render_frame(cx);
        (window.find(("back", 1usize)).disabled(), window.find(("fwd", 1usize)).disabled())
    });
    assert_eq!(disabled, (None, Some(true)), "the buttons follow the pane's history");
}

#[gpui_kit::test]
fn returning_to_a_folder_whose_listing_was_cancelled_lists_it_again(cx: &mut TestAppContext) {
    let env = env_with_dirs(&["a.txt"], &["sub"]);
    let (work, sub) = (env.work(), env.work().join("sub"));
    std::fs::write(sub.join("b.txt"), b"b").unwrap();
    let (ws, cx) = open(cx, &env);

    // Both moves in one update: the worker's answer for `sub` cannot be handled in between.
    ws.update(cx, |w, cx| {
        w.navigate(sub.clone(), cx);
        w.navigate(work.clone(), cx);
    });
    let loading = ws.read_with(cx, |w, _| w.cache.get(&sub).is_some_and(|l| l.loading));
    assert!(loading, "precondition: the listing of sub was cancelled while still loading");

    ws.update(cx, |w, cx| w.navigate(sub.clone(), cx));
    settle(&ws, cx);
    assert_eq!(names(&ws, cx), ["b.txt"]);
}

#[gpui_kit::test]
fn a_folder_left_mid_load_is_evicted_and_lists_again_on_return(cx: &mut TestAppContext) {
    let env = env_with_dirs(&["a.txt"], &["sub"]);
    let (work, sub) = (env.work(), env.work().join("sub"));
    std::fs::write(sub.join("b.txt"), b"b").unwrap();
    let (ws, cx) = open(cx, &env);

    // Both moves in one update, so `sub` is left mid-load; the bound of 0 makes leaving it evict
    // every listing not on screen (work stays listed, so the cache is over the bound).
    ws.update(cx, |w, cx| {
        w.navigate(sub.clone(), cx);
        w.cache.set_max_entries(0);
        w.navigate(work.clone(), cx);
    });
    assert!(ws.read_with(cx, |w, _| w.cache.get(&sub).is_none()), "the half-loaded listing of sub was kept");

    ws.update(cx, |w, cx| w.navigate(sub.clone(), cx));
    settle(&ws, cx);
    assert_eq!(names(&ws, cx), ["b.txt"]);
}

#[gpui_kit::test]
fn u21_tabs_and_split_panes_keep_their_own_path_and_sort(cx: &mut TestAppContext) {
    let env = env_with_dirs(&["a.txt"], &["sub"]);
    let (work, sub) = (env.work(), env.work().join("sub"));
    let (ws, cx) = open(cx, &env);

    // ⌘T opens the Overview (RD-19); the new tab then goes to sub.
    keys(&ws, cx, "cmd-t");
    ws.update(cx, |w, cx| w.navigate(sub.clone(), cx));
    assert_eq!(path(&ws, cx), sub);
    keys(&ws, cx, "ctrl-shift-tab");
    assert_eq!(path(&ws, cx), work, "the first tab kept its own folder");
    keys(&ws, cx, "ctrl-tab");
    assert_eq!(path(&ws, cx), sub);

    // Three tabs, the middle one active: closing the inactive first tab keeps the same tab active.
    keys(&ws, cx, "cmd-t ctrl-shift-tab");
    let (inactive, active) = ws.read_with(cx, |w, _| (w.pane().tabs[0].id, w.tab().id));
    click(&ws, cx, &format!("tab-close-{}", inactive.0));
    assert_eq!(ws.read_with(cx, |w, _| (w.pane().tabs.len(), w.tab().id)), (2, active));

    keys(&ws, cx, "cmd-shift-d cmd-up");
    cx.dispatch_action(SortBySize);
    settle(&ws, cx);
    assert_eq!(ws.read_with(cx, |w, _| (w.active_pane, w.tab().sort.key)), (1, SortKey::Size));
    keys(&ws, cx, "cmd-alt-left");
    let first_pane = ws.read_with(cx, |w, _| (w.active_pane, w.tab().id, w.tab().location.clone(), w.tab().sort.key));
    assert_eq!(first_pane, (0, active, sub, SortKey::Name), "the split pane changed the first pane");
}

#[gpui_kit::test]
fn u22_hidden_and_system_items_toggle_independently(cx: &mut TestAppContext) {
    let env = env_with_dirs(&["a.txt", ".hidden"], &["Library"]);
    // UF_HIDDEN marks a system item, as on ~/Library.
    let status = std::process::Command::new("chflags").arg("hidden").arg(env.work().join("Library")).status().unwrap();
    assert!(status.success(), "chflags hidden failed");
    let (ws, cx) = open(cx, &env);
    assert_eq!(names(&ws, cx), ["a.txt"]);

    keys(&ws, cx, "cmd-shift-.");
    assert_eq!(names(&ws, cx), [".hidden", "a.txt"]);
    cx.dispatch_action(ToggleSystem);
    assert_eq!(names(&ws, cx), ["Library", ".hidden", "a.txt"]);
    keys(&ws, cx, "cmd-shift-.");
    assert_eq!(names(&ws, cx), ["Library", "a.txt"]);
}

fn wait_saved_favorites(ws: &Entity<Workspace>, cx: &mut VisualTestContext, expected: &[PathBuf]) {
    settle_until(ws, cx, "favorites saved", |_| storage::load::<Prefs>("prefs").favorites == expected);
}

fn favorites(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> Vec<PathBuf> {
    ws.read_with(cx, |w, _| w.prefs.favorites.clone())
}

#[gpui_kit::test]
fn u27_favorites_are_added_removed_without_deleting_and_restored_on_reopen(cx: &mut TestAppContext) {
    let env = env_with_dirs(&["a.txt"], &[]);
    let (work, home) = (env.work(), env.root.join("home"));
    let (ws, cx) = open(cx, &env);
    assert_eq!(favorites(&ws, cx), std::slice::from_ref(&home), "the empty temp home offers only itself");

    cx.dispatch_action(AddFavorite);
    let both = [home.clone(), work.clone()];
    assert_eq!(favorites(&ws, cx), both, "nothing selected: the current folder is added");
    wait_saved_favorites(&ws, cx, &both);

    let (ws, cx) = open(cx, &env);
    assert_eq!(favorites(&ws, cx), both, "favorites not restored");
    click(&ws, cx, &format!("fav-rm-{}", work.display()));
    assert!(dialog_open(cx), "the x asks first");
    assert_eq!(favorites(&ws, cx), both, "nothing is removed before the answer");
    keys(&ws, cx, "enter");
    assert!(!dialog_open(cx));
    assert_eq!(favorites(&ws, cx), std::slice::from_ref(&home));
    assert!(work.join("a.txt").exists(), "removing a favorite touched the folder");
    wait_saved_favorites(&ws, cx, std::slice::from_ref(&home));

    let (ws, cx) = open(cx, &env);
    assert_eq!(favorites(&ws, cx), [home]);
}

fn saved_tabs() -> Vec<(PathBuf, ViewMode)> {
    let session: Session = storage::load("session");
    session.panes.iter().flat_map(|p| p.tabs.iter().map(|t| (t.location.clone(), t.view))).collect()
}

#[gpui_kit::test]
fn u28_tabs_paths_and_views_are_restored_on_the_next_open(cx: &mut TestAppContext) {
    let env = env_with_dirs(&["a.txt"], &["sub"]);
    let (work, sub) = (env.work(), env.work().join("sub"));
    let (ws, cx) = open(cx, &env);

    keys(&ws, cx, "cmd-t");
    ws.update(cx, |w, cx| w.navigate(sub.clone(), cx));
    keys(&ws, cx, "cmd-1");
    let expected = vec![(work.clone(), ViewMode::List), (sub.clone(), ViewMode::Icons)];
    settle_until(&ws, cx, "session saved", |_| saved_tabs() == expected);

    // `open` shows the work folder in the active tab, so reopen without navigating.
    let (reopened, cx) = reopen(cx);
    let tabs = reopened.read_with(cx, |w, _| (w.pane().active, w.pane().tabs.iter().map(|t| (t.location.clone(), t.view)).collect()));
    assert_eq!(tabs, (1, expected));
    assert_eq!(path(&reopened, cx), Path::new(&sub));
}

/// A second Workspace window, as on the next start, without navigating anywhere.
fn reopen(cx: &mut VisualTestContext) -> (Entity<Workspace>, &mut VisualTestContext) {
    use gpui_kit::{AppContext as _, WindowOptions};
    let app: &mut TestAppContext = cx;
    let opened = app.update(|cx| {
        gpui_kit::open_window(WindowOptions::default(), cx, |window, cx| cx.new(|cx| Workspace::new(Start::Restore, window, cx)))
    });
    let (handle, ws) = app.foreground_executor.block_test(opened).expect("open second window");
    let vcx = VisualTestContext::from_window(handle, app).into_mut();
    settle(&ws, vcx);
    (ws, vcx)
}

/// Spec 09 R2: each folder macOS asks us to open gets a new tab, a file is selected in its folder,
/// and the tab the user was in keeps its place.
#[gpui_kit::test]
fn opened_folders_and_files_get_their_own_tab(cx: &mut TestAppContext) {
    let env = env_with_dirs(&["a.txt"], &["sub"]);
    let (work, sub) = (env.work(), env.work().join("sub"));
    let (ws, cx) = open(cx, &env);
    let file = work.join("a.txt");

    ws.update(cx, |w, cx| w.open_external(vec![sub.clone(), file.clone(), work.join("gone")], cx));
    settle(&ws, cx);
    assert_eq!(ws.read_with(cx, |w, _| w.pane().tabs.len()), 3, "one tab per existing path, none for a missing one");
    assert_eq!((path(&ws, cx), selected(&ws, cx)), (work.clone(), vec![file]));
    keys(&ws, cx, "ctrl-shift-tab");
    assert_eq!(path(&ws, cx), sub);
    keys(&ws, cx, "ctrl-shift-tab");
    assert_eq!(path(&ws, cx), work, "the original tab kept its folder");
}
