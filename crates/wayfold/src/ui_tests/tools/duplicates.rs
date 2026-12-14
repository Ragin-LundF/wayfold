//! T-365 NW-46/47: the duplicate finder in the Disk Usage dialog searches the shown folder on a
//! worker, waits for the user to pick a keeper, trashes only the extras (undoable) and stops with
//! the dialog.

use super::harness::{Env, keys, menu_item, open, settle, settle_until};
use crate::ui::shell::workspace::Workspace;
use crate::ui::tools::diskusage::DiskUsageView;
use crate::ui::tools::duplicates::{DuplicatesView, Search};
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{Entity, Modifiers, MouseButton, MouseDownEvent, MouseUpEvent, SharedString, TestAppContext, VisualTestContext, WeakEntity};
use std::path::PathBuf;

/// `work/a.txt` and `work/sub/b.txt` are twins; `c.txt` has their size but other bytes; `d.txt` is unique.
pub(in crate::ui_tests) fn twins(env: &Env) {
    std::fs::create_dir(env.work().join("sub")).unwrap();
    std::fs::write(env.work().join("a.txt"), b"twin content").unwrap();
    std::fs::write(env.work().join("sub/b.txt"), b"twin content").unwrap();
    std::fs::write(env.work().join("c.txt"), b"other conten").unwrap();
    std::fs::write(env.work().join("d.txt"), b"unique").unwrap();
}

pub(in crate::ui_tests) fn disk_usage(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> WeakEntity<DiskUsageView> {
    super::disk_usage_inline::analyze_this_folder(ws, cx);
    let view = ws.read_with(cx, |w, _| w.disk_usage.clone().filter(|_| w.disk_usage_shown)).expect("disk usage shows");
    settle_until(ws, cx, "disk usage scan", |cx| view.read_with(cx, |v, _| !v.running));
    view.downgrade()
}

pub(in crate::ui_tests) fn click(ws: &Entity<Workspace>, cx: &mut VisualTestContext, id: impl Into<gpui_kit::ElementId>) {
    let id = id.into();
    cx.update(|window, cx| {
        window.render_frame(cx);
        window.click(id, cx);
    });
    settle(ws, cx);
}

fn dups(du: &WeakEntity<DiskUsageView>, cx: &mut VisualTestContext) -> Entity<DuplicatesView> {
    du.upgrade().and_then(|v| v.read_with(cx, |v, _| v.dups.clone())).expect("the duplicate finder is open")
}

pub(in crate::ui_tests) fn wait_done(ws: &Entity<Workspace>, du: &WeakEntity<DiskUsageView>, cx: &mut VisualTestContext) {
    let view = dups(du, cx);
    settle_until(ws, cx, "the duplicate search", |cx| view.read_with(cx, |v, _| matches!(v.search, Search::Done(_))));
}

/// The groups as paths relative to `work/`.
fn groups(du: &WeakEntity<DiskUsageView>, cx: &mut VisualTestContext, env: &Env) -> Vec<Vec<PathBuf>> {
    let work = env.work();
    dups(du, cx).read_with(cx, |v, _| match &v.search {
        Search::Done(report) => {
            report.groups.iter().map(|g| g.files.iter().map(|f| f.path.strip_prefix(&work).unwrap().to_path_buf()).collect()).collect()
        }
        Search::Running { .. } => panic!("still searching"),
    })
}

#[gpui_kit::test]
fn the_keeper_stays_the_extras_go_to_the_trash_and_undo_restores_them(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    twins(&env);
    let (ws, cx) = open(cx, &env);
    let du = disk_usage(&ws, cx);
    let items_before = du.upgrade().unwrap().read_with(cx, |v, _| v.totals().2);

    click(&ws, cx, SharedString::from("du-find-dups"));
    wait_done(&ws, &du, cx);
    assert_eq!(groups(&du, cx, &env), [vec![PathBuf::from("a.txt"), PathBuf::from("sub/b.txt")]], "one group, c and d have no twin");
    assert_eq!(dups(&du, cx).read_with(cx, |v, _| v.keepers.clone()), [None], "no copy is preselected (T365-Q2)");

    click(&ws, cx, ("dup-trash", 0usize));
    std::thread::sleep(std::time::Duration::from_millis(50));
    settle(&ws, cx);
    assert!(env.work().join("a.txt").exists() && env.work().join("sub/b.txt").exists(), "trashed without a keeper");

    // Line 0 is the group header, 1 is a.txt, 2 is sub/b.txt: keep the second copy.
    click(&ws, cx, ("dup-keep", 2usize));
    click(&ws, cx, ("dup-trash", 0usize));
    settle_until(&ws, cx, "a.txt trashed", |_| !env.work().join("a.txt").exists());

    assert!(env.work().join("sub/b.txt").exists(), "the keeper was trashed");
    assert!(env.root.join("data/test-trash").read_dir().unwrap().next().is_some(), "nothing reached the test trash");
    settle_until(&ws, cx, "the group is done", |cx| groups(&du, cx, &env).is_empty());
    let items_after = du.upgrade().unwrap().read_with(cx, |v, _| v.totals().2);
    assert_eq!(items_after, items_before - 1, "the Disk Usage totals shrink");
    assert_eq!(ws.read_with(cx, |w, _| w.undo_stack.len()), 1, "one undo record");

    click(&ws, cx, SharedString::from("footer-browse"));
    assert!(!ws.read_with(cx, |w, _| w.disk_usage_shown));
    keys(&ws, cx, "cmd-z");
    settle_until(&ws, cx, "undo restored a.txt", |_| env.work().join("a.txt").exists());
}

/// A volume without a Trash: the extras are deleted after the confirmation; the keeper stays.
#[gpui_kit::test]
fn extras_on_a_volume_without_a_trash_are_deleted_after_asking(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    twins(&env);
    wayfold_core::ops::test_no_trash(true);
    let (ws, cx) = open(cx, &env);
    let du = disk_usage(&ws, cx);
    let items_before = du.upgrade().unwrap().read_with(cx, |v, _| v.totals().2);
    click(&ws, cx, SharedString::from("du-find-dups"));
    wait_done(&ws, &du, cx);

    click(&ws, cx, ("dup-keep", 2usize));
    click(&ws, cx, ("dup-trash", 0usize));
    settle_until(&ws, cx, "the delete dialog", |cx| cx.update(|window, _| window.try_find("delete-confirm").is_some()));
    assert!(env.work().join("a.txt").exists(), "nothing goes before the confirmation");
    crate::ui_tests::fileops::trash::confirm_delete(&ws, cx);
    settle_until(&ws, cx, "the group is done", |cx| groups(&du, cx, &env).is_empty());

    assert!(!env.work().join("a.txt").exists() && env.work().join("sub/b.txt").exists(), "the extra went, the keeper stays");
    assert_eq!(du.upgrade().unwrap().read_with(cx, |v, _| v.totals().2), items_before - 1, "the Disk Usage totals shrink");
    assert_eq!(dups(&du, cx).read_with(cx, |v, _| v.note.clone()).as_deref(), Some("1 copies deleted"));
    assert!(ws.read_with(cx, |w, _| w.disk_usage_shown), "disk usage stays");
}

/// Each group needs its own keeper: "Move Extras of N Groups" only trashes groups with one.
#[gpui_kit::test]
fn moving_all_extras_skips_groups_without_a_keeper(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    twins(&env);
    std::fs::write(env.work().join("x1.txt"), b"x").unwrap();
    std::fs::write(env.work().join("x2.txt"), b"x").unwrap();
    let (ws, cx) = open(cx, &env);
    let du = disk_usage(&ws, cx);
    click(&ws, cx, SharedString::from("du-find-dups"));
    wait_done(&ws, &du, cx);
    let found = groups(&du, cx, &env);
    assert_eq!(found[1], [PathBuf::from("x1.txt"), PathBuf::from("x2.txt")], "the bigger group goes first");

    // Group 0 (a, sub/b) takes lines 0..=2; group 1 starts at line 3: keep x1.txt (line 4).
    click(&ws, cx, ("dup-keep", 4usize));
    click(&ws, cx, SharedString::from("dup-trash-all"));
    settle_until(&ws, cx, "x2.txt trashed", |_| !env.work().join("x2.txt").exists());

    assert!(env.work().join("x1.txt").exists(), "the keeper was trashed");
    assert!(env.work().join("a.txt").exists() && env.work().join("sub/b.txt").exists(), "a group without a keeper was trashed");
    settle_until(&ws, cx, "the decided group is done", |cx| groups(&du, cx, &env).len() == 1);
}

/// After a trash the keeper is remapped by path: in [a, b, c] with keeper b and c changed, a goes,
/// c is skipped, and b must stay the keeper of [b, c]. A stale index would make c the keeper, and once c
/// matches again the next Move Extras would trash b.
#[gpui_kit::test]
fn the_keeper_stays_picked_after_a_trash_shrinks_its_group(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    for name in ["a.txt", "b.txt", "c.txt"] {
        std::fs::write(env.work().join(name), b"triplet").unwrap();
    }
    let (ws, cx) = open(cx, &env);
    let du = disk_usage(&ws, cx);
    click(&ws, cx, SharedString::from("du-find-dups"));
    wait_done(&ws, &du, cx);
    assert_eq!(groups(&du, cx, &env), [["a.txt", "b.txt", "c.txt"].map(PathBuf::from)]);

    let c = env.work().join("c.txt");
    let c_time = std::fs::metadata(&c).unwrap().modified().unwrap();
    let set_c_time = |time| std::fs::File::options().write(true).open(&c).unwrap().set_modified(time).unwrap();
    set_c_time(c_time - std::time::Duration::from_secs(60));

    // Line 0 is the group header, then a, b, c: keep b.
    click(&ws, cx, ("dup-keep", 2usize));
    click(&ws, cx, ("dup-trash", 0usize));
    settle_until(&ws, cx, "a.txt trashed", |cx| groups(&du, cx, &env).first().is_some_and(|g| g.len() == 2));
    assert!(!env.work().join("a.txt").exists() && c.exists(), "a goes, the changed c stays");
    assert_eq!(groups(&du, cx, &env), [["b.txt", "c.txt"].map(PathBuf::from)]);
    assert_eq!(dups(&du, cx).read_with(cx, |v, _| v.keepers.clone()), [Some(0)], "b is no longer the keeper");

    set_c_time(c_time);
    click(&ws, cx, ("dup-trash", 0usize));
    settle_until(&ws, cx, "c.txt trashed", |_| !c.exists());
    assert!(env.work().join("b.txt").exists(), "the keeper was trashed");
}

#[gpui_kit::test]
fn a_larger_minimum_size_searches_again(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    twins(&env);
    let (ws, cx) = open(cx, &env);
    let du = disk_usage(&ws, cx);
    click(&ws, cx, SharedString::from("du-find-dups"));
    wait_done(&ws, &du, cx);
    assert_eq!(groups(&du, cx, &env).len(), 1);

    click(&ws, cx, SharedString::from("dup-min-1k"));
    wait_done(&ws, &du, cx);
    assert!(groups(&du, cx, &env).is_empty(), "the 12-byte twins are under 1 KiB");
}

/// Stop cancels the search's token; disk usage of another folder drops the finder and with it the job's cancel
/// guard (going back to the browser keeps both for the next visit, TH-25).
#[gpui_kit::test]
fn stop_cancels_the_search_and_another_scan_drops_it(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    twins(&env);
    let (ws, cx) = open(cx, &env);
    let du = disk_usage(&ws, cx);
    cx.update(|window, cx| {
        window.render_frame(cx);
        window.click("du-find-dups", cx);
        window.render_frame(cx);
        window.click("dup-stop", cx);
    });
    assert!(dups(&du, cx).read_with(cx, |v, _| v.stopped()), "Stop did not cancel the search");
    wait_done(&ws, &du, cx);

    click(&ws, cx, SharedString::from("dup-min-any"));
    let finder = dups(&du, cx).downgrade();
    click(&ws, cx, SharedString::from("footer-browse"));
    assert!(finder.upgrade().is_some(), "Browse files keeps the finder");
    ws.update_in(cx, |w, window, cx| crate::ui::tools::open_disk_usage_at(w, env.work().join("sub"), window, cx));
    settle(&ws, cx);
    assert!(du.upgrade().is_none() && finder.upgrade().is_none(), "the old scan kept its finder, so its search keeps running");
}

#[gpui_kit::test]
fn show_in_browser_reveals_a_copy(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    twins(&env);
    let (ws, cx) = open(cx, &env);
    let du = disk_usage(&ws, cx);
    click(&ws, cx, SharedString::from("du-find-dups"));
    wait_done(&ws, &du, cx);

    // Line 2 is sub/b.txt.
    cx.update(|window, cx| window.render_frame(cx));
    let position = cx.debug_bounds("dup-row-2").expect("the row is drawn").center();
    cx.simulate_event(MouseDownEvent {
        button: MouseButton::Right,
        position,
        modifiers: Modifiers::none(),
        click_count: 1,
        first_mouse: false,
    });
    cx.simulate_event(MouseUpEvent { button: MouseButton::Right, position, modifiers: Modifiers::none(), click_count: 1 });
    let item = menu_item(cx, "Show in Browser").expect("Show in Browser is in the menu");
    cx.simulate_click(item.bounds().center(), Modifiers::none());
    settle(&ws, cx);

    assert!(!ws.read_with(cx, |w, _| w.disk_usage_shown), "back in the browser");
    assert_eq!(ws.read_with(cx, |w, _| w.tab().location.clone()), env.work().join("sub"));
}
