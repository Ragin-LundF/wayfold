//! TH-25: disk usage shows in the main area in place of the panes; "Browse files", Escape and "Show in Browser"
//! return to the untouched panes, and the scan stays for the next visit.

use super::harness::{Env, dialog_open, keys, open, settle, settle_until};
use crate::app::actions::{AnalyzeDiskUsage, CloseTab, NewTab, RenameItem, ToggleSplit, ToggleTerminal, TrashItems, Undo};
use crate::app::settings_model::Settings;
use crate::ui::shell::workspace::Workspace;
use crate::ui::tools::diskusage::DiskUsageView;
use crate::ui_tests::fileops::file_commands::finish_dialog_exit;
use crate::ui_tests::shell::pane_footer::{KernelMounts, mount, set_mounts};
use crate::ui_tests::terminal::{FAILING_SHELL, close_terminal};
use crate::ui_tests::tools::du_row_menu;
use gpui_kit::base::test_support::texts;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{Entity, Focusable as _, Modifiers, TestAppContext, VisualTestContext};
use std::collections::HashSet;
use std::path::PathBuf;

fn shown(cx: &mut VisualTestContext, id: &'static str) -> bool {
    cx.update(|window, cx| {
        window.render_frame(cx);
        window.try_find(id).is_some()
    })
}

/// Whether the element with debug selector `selector` was painted in a fresh frame.
fn painted(cx: &mut VisualTestContext, selector: &'static str) -> bool {
    cx.update(|window, cx| window.render_frame(cx));
    cx.debug_bounds(selector).is_some()
}

fn click(ws: &Entity<Workspace>, cx: &mut VisualTestContext, id: &'static str) {
    cx.update(|window, cx| {
        window.render_frame(cx);
        window.click(id, cx);
    });
    settle(ws, cx);
}

/// Analyze Disk Usage on the current folder. The mount table is process-wide and may not be read yet, so it may
/// ask "This folder or Whole disk" (T-537) or not: when it asks, Return takes this folder.
pub(in crate::ui_tests) fn analyze_this_folder(ws: &Entity<Workspace>, cx: &mut VisualTestContext) {
    cx.dispatch_action(AnalyzeDiskUsage);
    settle(ws, cx);
    if dialog_open(cx) {
        keys(ws, cx, "enter");
    }
}

/// Disk usage of `work/` after its scan, opened like the sidebar card does.
fn open_disk_usage(ws: &Entity<Workspace>, cx: &mut VisualTestContext, env: &Env) -> Entity<DiskUsageView> {
    ws.update_in(cx, |w, window, cx| crate::ui::tools::open_disk_usage_at(w, env.work(), window, cx));
    let view = ws.read_with(cx, |w, _| w.disk_usage.clone()).expect("disk usage shows");
    settle_until(ws, cx, "disk usage scan", |cx| view.read_with(cx, |v, _| !v.running));
    view
}

/// Each pane's folder and selection.
fn pane_state(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> Vec<(PathBuf, HashSet<PathBuf>)> {
    ws.read_with(cx, |w, _| w.panes.iter().map(|p| (p.tab().location.clone(), p.tab().selection.clone())).collect())
}

fn list_focused(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> bool {
    let list = ws.read_with(cx, |w, _| w.pane_focus[w.active_pane].clone());
    cx.update(|window, _| list.is_focused(window))
}

/// Split view: pane 0 shows `work` with a.txt selected, pane 1 (active) shows `work/sub` with b.txt selected.
fn split_with_selections(ws: &Entity<Workspace>, cx: &mut VisualTestContext, env: &Env) {
    let sub = env.work().join("sub");
    cx.dispatch_action(ToggleSplit);
    ws.update_in(cx, |w, window, cx| {
        w.navigate(sub, cx);
        w.activate_pane(0, window, cx);
    });
    settle(ws, cx);
    ws.update(cx, |w, _| w.tab_mut().select_only(&env.work().join("a.txt")));
    ws.update_in(cx, |w, window, cx| w.activate_pane(1, window, cx));
    ws.update(cx, |w, _| w.tab_mut().select_only(&env.work().join("sub/b.txt")));
    settle(ws, cx);
}

fn env_with_sub() -> Env {
    let env = Env::new(&["a.txt"]);
    std::fs::create_dir(env.work().join("sub")).unwrap();
    std::fs::write(env.work().join("sub/b.txt"), b"b").unwrap();
    env
}

#[gpui_kit::test]
fn th25_browse_files_returns_to_both_panes_with_their_paths_and_selections(cx: &mut TestAppContext) {
    let env = env_with_sub();
    let (ws, cx) = open(cx, &env);
    split_with_selections(&ws, cx, &env);
    let before = pane_state(&ws, cx);

    analyze_this_folder(&ws, cx);
    assert!(painted(cx, "disk-usage"), "disk usage shows in the main area");
    assert!(!painted(cx, "pane-header-0") && !shown(cx, "footer-new-folder"), "panes and file actions are hidden");
    assert!(shown(cx, "footer-browse"), "the footer offers Browse files");

    click(&ws, cx, "footer-browse");
    assert!(!painted(cx, "disk-usage") && !shown(cx, "footer-browse"));
    assert!(painted(cx, "pane-header-0") && painted(cx, "pane-header-1"), "both panes are back");
    assert_eq!(pane_state(&ws, cx), before, "both panes keep their folder and selection");
    assert!(list_focused(&ws, cx), "the active list has the focus again");
}

#[gpui_kit::test]
fn th25_escape_returns_to_the_browser(cx: &mut TestAppContext) {
    let env = env_with_sub();
    let (ws, cx) = open(cx, &env);
    open_disk_usage(&ws, cx, &env);
    // A tile click keeps the focus in the view, so Escape still returns afterwards.
    let tile = cx.debug_bounds("du-tile-0").expect("a tile is drawn");
    cx.simulate_click(tile.center(), Modifiers::none());
    settle(&ws, cx);

    keys(&ws, cx, "escape");
    assert!(!ws.read_with(cx, |w, _| w.disk_usage_shown), "Escape returns");
    assert!(list_focused(&ws, cx));
}

#[gpui_kit::test]
fn th25_reopening_shows_the_finished_scan_without_scanning_again(cx: &mut TestAppContext) {
    let env = env_with_sub();
    let (ws, cx) = open(cx, &env);
    let first = open_disk_usage(&ws, cx, &env);
    let totals = first.read_with(cx, |v, _| v.totals());
    click(&ws, cx, "footer-browse");
    std::fs::write(env.work().join("new.txt"), b"added after the scan").unwrap();

    ws.update_in(cx, |w, window, cx| crate::ui::tools::open_disk_usage_at(w, env.work(), window, cx));
    let again = ws.read_with(cx, |w, _| w.disk_usage.clone()).expect("disk usage shows");
    assert_eq!(again, first, "the same view");
    assert!(again.read_with(cx, |v, _| !v.running), "no new scan runs");
    settle(&ws, cx);
    assert_eq!(again.read_with(cx, |v, _| v.totals()), totals, "the totals of the first scan");
    assert!(ws.read_with(cx, |w, _| w.disk_usage_shown));
    let focus = again.read_with(cx, |v, cx| v.focus_handle(cx));
    assert!(cx.update(|window, _| focus.is_focused(window)), "the view has the focus, so Escape works");
}

#[gpui_kit::test]
fn th25_show_in_browser_selects_the_file_in_the_active_pane(cx: &mut TestAppContext) {
    let env = env_with_sub();
    let (ws, cx) = open(cx, &env);
    split_with_selections(&ws, cx, &env);
    let other_pane = pane_state(&ws, cx)[0].clone();
    let view = open_disk_usage(&ws, cx, &env);

    du_row_menu(&ws, &view, cx, "a.txt", "Show in Browser");

    assert!(!ws.read_with(cx, |w, _| w.disk_usage_shown), "back in the browser");
    let state = pane_state(&ws, cx);
    assert_eq!(state[1], (env.work(), HashSet::from([env.work().join("a.txt")])), "the active pane shows a.txt selected");
    assert_eq!(state[0], other_pane, "the other pane is untouched");
    assert_eq!(ws.read_with(cx, |w, _| w.active_pane), 1);
}

#[gpui_kit::test]
fn th25_clicking_tiles_drills_down_and_never_trashes(cx: &mut TestAppContext) {
    let env = env_with_sub();
    let (ws, cx) = open(cx, &env);
    let view = open_disk_usage(&ws, cx, &env);

    for name in ["a.txt", "sub"] {
        let ix = view.read_with(cx, |v, _| v.child_index(name)).expect("a tile per item");
        cx.update(|window, cx| window.render_frame(cx));
        let selector: &'static str = format!("du-tile-{ix}").leak();
        let tile = cx.debug_bounds(selector).unwrap_or_else(|| panic!("{name} has a tile"));
        cx.simulate_click(tile.center(), Modifiers::none());
        settle(&ws, cx);
    }

    assert!(env.work().join("a.txt").exists() && env.work().join("sub/b.txt").exists(), "a click deleted something");
    assert!(env.root.join("data/test-trash").read_dir().map_or(true, |mut d| d.next().is_none()), "something reached the Trash");
    assert_eq!(ws.read_with(cx, |w, _| w.undo_stack.len()), 0);
    assert_eq!(view.read_with(cx, |v, _| v.child_index("b.txt")), Some(0), "the folder tile drilled into sub");
}

#[gpui_kit::test]
fn th25_file_actions_never_reach_the_hidden_panes(cx: &mut TestAppContext) {
    let env = env_with_sub();
    let (ws, cx) = open(cx, &env);
    split_with_selections(&ws, cx, &env);
    let before = pane_state(&ws, cx);
    let tabs = ws.read_with(cx, |w, _| w.panes.iter().map(|p| p.tabs.len()).collect::<Vec<_>>());
    open_disk_usage(&ws, cx, &env);

    let available = |cx: &mut VisualTestContext| {
        cx.update(|window, cx| {
            [
                window.is_action_available(&TrashItems, cx),
                window.is_action_available(&RenameItem, cx),
                window.is_action_available(&CloseTab, cx),
            ]
        })
    };
    assert_eq!(available(cx), [false; 3], "their menu items are disabled");
    cx.dispatch_action(TrashItems);
    cx.dispatch_action(RenameItem);
    cx.dispatch_action(CloseTab);
    cx.dispatch_action(Undo);
    settle(&ws, cx);

    assert!(env.work().join("a.txt").exists() && env.work().join("sub/b.txt").exists(), "a hidden selection was trashed");
    assert!(env.root.join("data/test-trash").read_dir().map_or(true, |mut d| d.next().is_none()), "something reached the Trash");
    assert_eq!(ws.read_with(cx, |w, _| w.undo_stack.len()), 0);
    assert!(!dialog_open(cx), "no rename dialog");
    assert_eq!(ws.read_with(cx, |w, _| w.panes.iter().map(|p| p.tabs.len()).collect::<Vec<_>>()), tabs, "no tab closed");
    assert_eq!(pane_state(&ws, cx), before);
    assert!(ws.read_with(cx, |w, _| w.disk_usage_shown), "the view stays");

    click(&ws, cx, "footer-browse");
    assert_eq!(available(cx), [true; 3], "back in the browser, the actions work again");
}

#[gpui_kit::test]
fn th25_focus_moving_to_a_hidden_list_brings_the_panes_back(cx: &mut TestAppContext) {
    let env = env_with_sub();
    let (ws, cx) = open(cx, &env);
    ws.update_in(cx, |w, window, cx| {
        cx.global_mut::<Settings>().terminal_shell = Some(FAILING_SHELL.into());
        w.toggle_terminal(window, cx);
    });
    let panel = ws.read_with(cx, |w, _| w.terminal.clone().expect("terminal panel"));
    open_disk_usage(&ws, cx, &env);

    // Closing the terminal gives the focus back to the list.
    cx.dispatch_action(ToggleTerminal);
    settle(&ws, cx);

    assert!(!ws.read_with(cx, |w, _| w.disk_usage_shown), "the panes show again");
    assert!(painted(cx, "pane-header-0"));
    assert!(list_focused(&ws, cx));
    close_terminal(&panel, cx);
}

#[gpui_kit::test]
fn th25_another_root_replaces_the_view_and_drops_its_scan(cx: &mut TestAppContext) {
    let env = env_with_sub();
    let (ws, cx) = open(cx, &env);
    let old = open_disk_usage(&ws, cx, &env).downgrade();

    ws.update_in(cx, |w, window, cx| crate::ui::tools::open_disk_usage_at(w, env.work().join("sub"), window, cx));
    settle(&ws, cx);

    let new = ws.read_with(cx, |w, _| w.disk_usage.clone()).expect("disk usage shows");
    assert_eq!(new.read_with(cx, |v, _| v.root.clone()), env.work().join("sub"));
    assert!(old.upgrade().is_none(), "the old view and with it its scan's cancel guard are gone");
}

#[gpui_kit::test]
fn th25_tabs_terminal_and_queue_survive_a_visit(cx: &mut TestAppContext) {
    let env = env_with_sub();
    let (ws, cx) = open(cx, &env);
    cx.dispatch_action(NewTab);
    ws.update_in(cx, |w, window, cx| {
        cx.global_mut::<Settings>().terminal_shell = Some(FAILING_SHELL.into());
        w.toggle_terminal(window, cx);
        w.queue_open = true;
        w.focus_browser(window, cx);
    });
    settle(&ws, cx);
    let panel = ws.read_with(cx, |w, _| w.terminal.clone().expect("terminal panel"));
    let layout =
        |cx: &mut VisualTestContext| ws.read_with(cx, |w, _| (w.panes[0].tabs.len(), w.panes[0].active, w.terminal_open, w.queue_open));
    let before = layout(cx);
    assert_eq!(before, (2, 1, true, true), "precondition");

    open_disk_usage(&ws, cx, &env);
    click(&ws, cx, "footer-browse");

    assert_eq!(layout(cx), before);
    assert_eq!(ws.read_with(cx, |w, _| w.terminal.clone()), Some(panel.clone()), "the same terminal");
    close_terminal(&panel, cx);
}

#[gpui_kit::test]
fn th25_up_one_level_works_from_the_keyboard(cx: &mut TestAppContext) {
    let env = env_with_sub();
    let (ws, cx) = open(cx, &env);
    let view = open_disk_usage(&ws, cx, &env);
    let sub = view.read_with(cx, |v, _| v.child_index("sub")).expect("sub has a tile");
    cx.update(|window, cx| window.render_frame(cx));
    let selector: &'static str = format!("du-tile-{sub}").leak();
    let tile = cx.debug_bounds(selector).expect("sub tile");
    cx.simulate_click(tile.center(), Modifiers::none());
    settle(&ws, cx);
    assert_eq!(view.read_with(cx, |v, _| v.child_index("b.txt")), Some(0), "precondition: inside sub");

    let up_focused = |cx: &mut VisualTestContext| cx.update(|window, _| window.find("du-up").focused()) == Some(true);
    for _ in 0..10 {
        if up_focused(cx) {
            break;
        }
        cx.update(|window, cx| window.press("tab", cx));
    }
    assert!(up_focused(cx), "Tab reaches Up one level");
    assert_eq!(cx.update(|window, _| window.find("du-up").label().map(str::to_owned)).as_deref(), Some("Up one level"));
    cx.update(|window, cx| window.press("space", cx));
    settle(&ws, cx);

    assert!(view.read_with(cx, |v, _| v.child_index("sub").is_some()), "back at the scan root");
    assert!(!shown(cx, "du-up"), "no Up at the root");
}

/// T-537: the shown scan root, the label of button `id` in the choice, and whether the view has the focus.
fn shown_root(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> Option<PathBuf> {
    ws.read_with(cx, |w, cx| w.disk_usage.as_ref().filter(|_| w.disk_usage_shown).map(|v| v.read(cx).root.clone()))
}

fn choice_label(cx: &mut VisualTestContext, id: &'static str) -> Option<String> {
    cx.update(|window, cx| {
        window.render_frame(cx);
        window.try_find(id).and_then(|e| e.label().map(str::to_owned))
    })
}

/// The choice's question and its bounds.
fn question_text(cx: &mut VisualTestContext) -> Option<(String, gpui_kit::Bounds<gpui_kit::Pixels>)> {
    cx.update(|window, cx| {
        window.render_frame(cx);
        texts(window).into_iter().find(|t| t.text().starts_with("Analyze")).map(|t| (t.text().to_owned(), t.bounds()))
    })
}

fn view_focused(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> bool {
    let view = ws.read_with(cx, |w, _| w.disk_usage.clone()).expect("disk usage view");
    cx.update(|window, cx| view.focus_handle(cx).is_focused(window))
}

/// A volume mounted at `path`, so `work/` is below its root (or is it).
fn volume_at(ws: &Entity<Workspace>, cx: &mut VisualTestContext, path: &std::path::Path) -> KernelMounts {
    set_mounts(ws, cx, vec![mount(path.to_str().unwrap(), true, Some(1))])
}

#[gpui_kit::test]
fn t537_return_scans_this_folder_and_names_both_choices(cx: &mut TestAppContext) {
    let env = env_with_sub();
    let (ws, cx) = open(cx, &env);
    let _volume = volume_at(&ws, cx, &env.root);
    let volume = env.root.file_name().unwrap().to_string_lossy().into_owned();

    cx.dispatch_action(AnalyzeDiskUsage);
    settle(&ws, cx);
    assert!(dialog_open(cx) && shown_root(&ws, cx).is_none(), "it asks before scanning");
    assert_eq!(choice_label(cx, "du-this-folder").as_deref(), Some("This folder"));
    assert_eq!(choice_label(cx, "du-whole-disk").as_deref(), Some("Whole disk"));
    let question = format!("Analyze \u{201c}work\u{201d} or the whole disk \u{201c}{volume}\u{201d}?");
    assert_eq!(question_text(cx).map(|(text, _)| text), Some(question));
    assert!(painted(cx, "primary-du-this-folder"), "This folder is the default");

    keys(&ws, cx, "enter");
    finish_dialog_exit(cx);
    assert!(!dialog_open(cx));
    assert_eq!(shown_root(&ws, cx), Some(env.work()));
    assert!(view_focused(&ws, cx), "the view keeps the focus after the choice closes");
}

#[gpui_kit::test]
fn t537_whole_disk_scans_the_volume_root_and_escape_scans_nothing(cx: &mut TestAppContext) {
    let env = env_with_sub();
    let (ws, cx) = open(cx, &env);
    let _volume = volume_at(&ws, cx, &env.root);

    cx.dispatch_action(AnalyzeDiskUsage);
    settle(&ws, cx);
    keys(&ws, cx, "escape");
    finish_dialog_exit(cx);
    assert!(!dialog_open(cx) && shown_root(&ws, cx).is_none(), "Escape cancels");

    cx.dispatch_action(AnalyzeDiskUsage);
    settle(&ws, cx);
    click(&ws, cx, "du-whole-disk");
    finish_dialog_exit(cx);
    assert!(!dialog_open(cx));
    assert_eq!(shown_root(&ws, cx), Some(env.root.clone()));
    assert!(view_focused(&ws, cx));
}

#[gpui_kit::test]
fn t537_a_volume_root_scans_without_asking(cx: &mut TestAppContext) {
    let env = env_with_sub();
    let (ws, cx) = open(cx, &env);
    let _volume = volume_at(&ws, cx, &env.work());

    cx.dispatch_action(AnalyzeDiskUsage);
    settle(&ws, cx);
    assert!(!dialog_open(cx), "nothing to choose at a volume root");
    assert_eq!(shown_root(&ws, cx), Some(env.work()));
}

#[gpui_kit::test]
fn t537_tab_space_chooses_whole_disk(cx: &mut TestAppContext) {
    let env = env_with_sub();
    let (ws, cx) = open(cx, &env);
    let _volume = volume_at(&ws, cx, &env.root);

    cx.dispatch_action(AnalyzeDiskUsage);
    settle(&ws, cx);
    // The dialog opens on Cancel, its first button.
    keys(&ws, cx, "tab");
    cx.update(|window, cx| window.press("space", cx));
    settle(&ws, cx);
    finish_dialog_exit(cx);
    assert!(!dialog_open(cx));
    assert_eq!(shown_root(&ws, cx), Some(env.root.clone()));
}

#[gpui_kit::test]
fn t537_a_long_folder_name_keeps_every_button_inside_the_dialog(cx: &mut TestAppContext) {
    let env = env_with_sub();
    let long = env.work().join("n".repeat(150));
    std::fs::create_dir(&long).unwrap();
    let (ws, cx) = open(cx, &env);
    let _volume = volume_at(&ws, cx, &env.root);
    ws.update(cx, |w, _| {
        w.tab_mut().selection.insert(long.clone());
    });

    cx.dispatch_action(AnalyzeDiskUsage);
    settle(&ws, cx);
    assert!(dialog_open(cx));
    // The body spans the dialog's content width, so it stands for the dialog's inner edges.
    let (_, body) = question_text(cx).expect("the question shows");
    assert!(body.size.width <= gpui_kit::px(460.), "the body stays in the 460 pt dialog: {body:?}");
    for id in ["du-cancel", "du-whole-disk", "du-this-folder"] {
        let button = cx.update(|window, _| window.find(id).bounds());
        assert!(button.left() >= body.left() && button.right() <= body.right(), "{id} {button:?} lies inside the dialog {body:?}");
    }

    keys(&ws, cx, "enter");
    finish_dialog_exit(cx);
    assert_eq!(shown_root(&ws, cx), Some(long));
}
