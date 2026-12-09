//! Tools dialogs: shared segmented mode control (T-210) and aligned result tables (T-207).

use super::harness::{Env, dialog_open, menu_item, open, redraws_over_frames, settle, settle_until};
use super::transfers::wait_state;
use crate::ui::tools_compare::CompareView;
use crate::ui::tools_diskusage::DiskUsageView;
use crate::ui::workspace::Workspace;
use gpui_kit::component::WindowExt as _;
use gpui_kit::test::{ElementSnapshot, TestWindowExt as _};
use gpui_kit::{
    AppContext as _, Entity, Modifiers, MouseButton, MouseDownEvent, MouseUpEvent, ParentElement as _, Render, Role, SharedString,
    TestAppContext, VisualTestContext, px,
};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use wayfold_core::compare::{CompareMode, DiffStatus, Direction};
use wayfold_core::ops::TransferState;

/// A name long enough to overflow the flexible column at any dialog width.
const LONG_NAME: &str = "a-very-long-file-name-that-would-push-the-other-columns-out-of-line-if-it-could.txt";

fn show<V: Render>(cx: &mut VisualTestContext, view: &Entity<V>, width: f32) {
    let view = view.clone();
    cx.update(|window, cx| window.open_dialog(cx, move |d, _, _| d.w(px(width)).child(view.clone())));
    cx.run_until_parked();
}

fn find(cx: &mut VisualTestContext, id: &'static str) -> ElementSnapshot {
    cx.update(|window, cx| {
        window.render_frame(cx);
        window.find(id)
    })
}

/// Tabs through the dialog until `id` has keyboard focus (Tab only moves focus, it activates nothing).
fn tab_to(cx: &mut VisualTestContext, id: &'static str) {
    for _ in 0..20 {
        if find(cx, id).focused() == Some(true) {
            return;
        }
        cx.update(|window, cx| window.press("tab", cx));
    }
    panic!("Tab never focused {id}");
}

fn compare_view(ws: &Entity<Workspace>, cx: &mut VisualTestContext, env: &Env) -> Entity<CompareView> {
    let right = env.root.join("right");
    std::fs::create_dir(&right).unwrap();
    let (left, workspace) = (env.work(), ws.downgrade());
    cx.update(|window, cx| cx.new(|cx| CompareView::new(left, right, workspace, window, cx)))
}

fn disk_usage_view(ws: &Entity<Workspace>, cx: &mut VisualTestContext, env: &Env) -> Entity<DiskUsageView> {
    let view = cx.update(|_, cx| cx.new(|cx| DiskUsageView::new(env.work(), ws.downgrade(), cx)));
    settle_until(ws, cx, "disk usage scan", |cx| view.read_with(cx, |v, _| !v.running));
    view
}

/// Asserts the active segment shows (and reports) the pressed state and the other does not.
fn assert_active_segment(cx: &mut VisualTestContext, active: &'static str, inactive: &'static str) {
    assert_eq!(find(cx, active).checked(), Some(true), "{active} is not the pressed segment");
    assert_eq!(find(cx, inactive).checked(), Some(false), "{inactive} is still pressed");
}

#[gpui_kit::test]
fn compare_mode_switches_by_click_and_keyboard(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let (ws, cx) = open(cx, &env);
    let view = compare_view(&ws, cx, &env);
    show(cx, &view, 980.);
    assert_active_segment(cx, "mode-st", "mode-cs");

    cx.update(|window, cx| window.click("mode-cs", cx));
    assert_eq!(view.read_with(cx, |v, _| v.mode), CompareMode::Checksum);
    assert_active_segment(cx, "mode-cs", "mode-st");

    tab_to(cx, "mode-st");
    cx.update(|window, cx| window.press("space", cx));
    assert_eq!(view.read_with(cx, |v, _| v.mode), CompareMode::SizeTime);
    assert_active_segment(cx, "mode-st", "mode-cs");
}

#[gpui_kit::test]
fn disk_usage_size_mode_switches_by_click_and_keyboard(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let (ws, cx) = open(cx, &env);
    let view = disk_usage_view(&ws, cx, &env);
    show(cx, &view, 900.);
    assert_active_segment(cx, "du-alloc", "du-logical");

    tab_to(cx, "du-logical");
    cx.update(|window, cx| window.press("space", cx));
    assert!(!view.read_with(cx, |v, _| v.allocated), "Space did not switch to logical sizes");
    assert_active_segment(cx, "du-logical", "du-alloc");

    cx.update(|window, cx| window.click("du-alloc", cx));
    assert!(view.read_with(cx, |v, _| v.allocated), "click did not switch to on-disk sizes");
    assert_active_segment(cx, "du-alloc", "du-logical");
}

/// Header cell and row cell of one column start at the same x and have the same width (within 1 px).
fn assert_column_aligned(cx: &mut VisualTestContext, header: &'static str, row: &str) {
    let h = cx.debug_bounds(header).unwrap_or_else(|| panic!("{header} not painted"));
    let r = cx.debug_bounds(Box::leak(row.to_owned().into_boxed_str())).unwrap_or_else(|| panic!("{row} not painted"));
    let near = |a: gpui_kit::Pixels, b: gpui_kit::Pixels| (a - b).abs() <= px(1.);
    assert!(near(h.origin.x, r.origin.x) && near(h.size.width, r.size.width), "{header} {h:?} vs {row} {r:?}");
}

/// Checks every painted row (`<prefix>-<ix>`) against its header; a short-name row is where a row
/// that does not fill the list width shrinks to its content and drifts from the header.
fn assert_rows_aligned(cx: &mut VisualTestContext, columns: &[(&'static str, &'static str)], rows: usize) {
    cx.update(|window, cx| window.render_frame(cx));
    for ix in 0..rows {
        for (header, cell) in columns {
            assert_column_aligned(cx, header, &format!("{cell}-{ix}"));
        }
    }
}

#[gpui_kit::test]
fn compare_table_columns_line_up_with_short_and_long_names(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt", LONG_NAME]);
    let (ws, cx) = open(cx, &env);
    let view = compare_view(&ws, cx, &env);
    show(cx, &view, 980.);
    cx.update(|window, cx| window.click("cmp-start", cx));
    settle_until(&ws, cx, "compare rows", |cx| view.read_with(cx, |v, _| v.rows.len() >= 2));
    let rows = view.read_with(cx, |v, _| v.rows.len());

    for width in [980., 640.] {
        cx.update(|window, cx| window.close_dialog(cx));
        show(cx, &view, width);
        assert_rows_aligned(cx, &[("cmp-h-path", "cmp-path"), ("cmp-h-copy", "cmp-copy")], rows);
    }
}

#[gpui_kit::test]
fn disk_usage_table_columns_line_up_with_short_and_long_names(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt", LONG_NAME]);
    let (ws, cx) = open(cx, &env);
    let view = disk_usage_view(&ws, cx, &env);

    for width in [900., 640.] {
        show(cx, &view, width);
        assert_rows_aligned(cx, &[("du-h-name", "du-name"), ("du-h-items", "du-items")], 2);
        cx.update(|window, cx| window.close_dialog(cx));
    }
}

#[gpui_kit::test]
fn compare_mode_is_locked_while_a_scan_runs(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let (ws, cx) = open(cx, &env);
    let view = compare_view(&ws, cx, &env);
    show(cx, &view, 980.);
    // Stands in for a running scan: the view disables the mode control from this flag alone.
    view.update(cx, |v, cx| {
        v.running = true;
        cx.notify();
    });

    assert_eq!(find(cx, "mode-cs").disabled(), Some(true), "Checksum segment is not disabled");
    cx.update(|window, cx| window.click("mode-cs", cx));
    assert_eq!(view.read_with(cx, |v, _| v.mode), CompareMode::SizeTime);
    assert_active_segment(cx, "mode-st", "mode-cs");
}

/// T-386: a scan's indeterminate bar moves without re-rendering its panel each frame.
#[gpui_kit::test]
fn t386_the_scan_bars_move_without_redrawing_their_panels(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let (ws, cx) = open(cx, &env);
    let disk_usage = disk_usage_view(&ws, cx, &env);
    // Stands in for a running scan: the view draws its bar from this flag alone.
    disk_usage.update(cx, |v, cx| {
        v.running = true;
        cx.notify();
    });
    show(cx, &disk_usage, 760.);
    assert_eq!(find(cx, "du-progress").role(), Some(Role::ProgressIndicator));
    redraws_over_frames(&disk_usage, cx, 2);
    assert_eq!(redraws_over_frames(&disk_usage, cx, 10), 0, "the disk usage bar moves in the scene");
    cx.update(|window, cx| window.close_dialog(cx));

    let compare = compare_view(&ws, cx, &env);
    show(cx, &compare, 980.);
    compare.update(cx, |v, cx| {
        v.running = true;
        cx.notify();
    });
    assert_eq!(find(cx, "cmp-progress").role(), Some(Role::ProgressIndicator));
    redraws_over_frames(&compare, cx, 2);
    assert_eq!(redraws_over_frames(&compare, cx, 10), 0, "the compare bar moves in the scene");
}

/// Opening (double-click, Cmd-O) an archive shows the Extract dialog instead of handing it to
/// Archive Utility, which would unpack it and reveal the result in Finder.
#[gpui_kit::test]
fn opening_an_archive_shows_the_extract_dialog(cx: &mut TestAppContext) {
    let env = Env::new(&["pack.zip"]);
    let (ws, cx) = open(cx, &env);
    let entry = wayfold_core::fs::stat_entry(&env.work().join("pack.zip"));
    ws.update_in(cx, |w, window, cx| w.open_entry(&entry, window, cx));
    cx.run_until_parked();
    assert!(dialog_open(cx), "Extract dialog did not open");
}

/// Right-clicks the disk usage row whose name is `name` and clicks `label` in its menu.
fn du_row_menu(ws: &Entity<Workspace>, view: &Entity<DiskUsageView>, cx: &mut VisualTestContext, name: &str, label: &str) {
    let ix = view.read_with(cx, |v, _| v.child_index(name)).unwrap_or_else(|| panic!("{name} is a row"));
    cx.update(|window, cx| window.render_frame(cx));
    let selector: &'static str = Box::leak(format!("du-name-{ix}").into_boxed_str());
    let position = cx.debug_bounds(selector).expect("row is drawn").center();
    cx.simulate_event(MouseDownEvent {
        button: MouseButton::Right,
        position,
        modifiers: Modifiers::none(),
        click_count: 1,
        first_mouse: false,
    });
    cx.simulate_event(MouseUpEvent { button: MouseButton::Right, position, modifiers: Modifiers::none(), click_count: 1 });
    let item = menu_item(cx, label).unwrap_or_else(|| panic!("{label} is in the menu"));
    cx.simulate_click(item.bounds().center(), Modifiers::none());
    settle(ws, cx);
}

#[gpui_kit::test]
fn disk_usage_moves_a_row_to_the_trash_and_shrinks_the_totals(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt", "b.txt"]);
    let (ws, cx) = open(cx, &env);
    let view = disk_usage_view(&ws, cx, &env);
    show(cx, &view, 900.);
    let before = view.read_with(cx, |v, _| v.totals());

    du_row_menu(&ws, &view, cx, "a.txt", "Move to Trash");
    settle_until(&ws, cx, "row removed", |cx| view.read_with(cx, |v, _| v.child_index("a.txt").is_none()));

    assert!(!env.work().join("a.txt").exists(), "a.txt is still in the folder");
    assert!(env.root.join("data/test-trash").read_dir().unwrap().next().is_some(), "nothing reached the test trash");
    let after = view.read_with(cx, |v, _| v.totals());
    assert_eq!(after.2, before.2 - 1, "item count");
    assert!(after.1 < before.1 || before.1 == 0, "allocated total did not shrink: {before:?} -> {after:?}");
    assert!(view.read_with(cx, |v, _| v.child_index("b.txt").is_some()), "the other row stays");
    assert_eq!(ws.read_with(cx, |w, _| w.undo_stack.len()), 1, "the trash is undoable in the browser");
    assert!(dialog_open(cx), "the dialog stays open for the next item");
}

/// A volume without a Trash: the row is deleted after the confirmation and the totals shrink.
#[gpui_kit::test]
fn disk_usage_deletes_a_row_on_a_volume_without_a_trash(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt", "b.txt"]);
    wayfold_core::ops::test_no_trash(true);
    let (ws, cx) = open(cx, &env);
    let view = disk_usage_view(&ws, cx, &env);
    show(cx, &view, 900.);
    let before = view.read_with(cx, |v, _| v.totals());

    du_row_menu(&ws, &view, cx, "a.txt", "Move to Trash");
    settle_until(&ws, cx, "the delete dialog", |cx| cx.update(|window, _| window.try_find("delete-confirm").is_some()));
    assert!(env.work().join("a.txt").exists(), "nothing goes before the confirmation");
    super::trash::confirm_delete(&ws, cx);
    settle_until(&ws, cx, "row removed", |cx| view.read_with(cx, |v, _| v.child_index("a.txt").is_none()));

    assert!(!env.work().join("a.txt").exists());
    assert_eq!(view.read_with(cx, |v, _| v.totals()).2, before.2 - 1, "item count");
    assert!(view.read_with(cx, |v, _| v.trash_error.is_none()), "no error shown");
    assert!(dialog_open(cx), "Disk Usage stays open");
}

#[gpui_kit::test]
fn disk_usage_shows_a_folder_in_the_browser(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let sub = env.work().join("big");
    std::fs::create_dir(&sub).unwrap();
    std::fs::write(sub.join("f.bin"), b"xyz").unwrap();
    let (ws, cx) = open(cx, &env);
    let view = disk_usage_view(&ws, cx, &env);
    show(cx, &view, 900.);

    du_row_menu(&ws, &view, cx, "big", "Show in Browser");

    assert!(!dialog_open(cx), "the dialog closes");
    assert_eq!(ws.read_with(cx, |w, _| w.tab().location.clone()), sub);
}

/// `work/` (left) and `right/`: new.txt only left, newer.txt newer left, older.txt newer right, tie.txt
/// same time but other size, extra.txt only right.
fn sync_tree(env: &Env) -> PathBuf {
    let (left, right) = (env.work(), env.root.join("right"));
    std::fs::create_dir(&right).unwrap();
    let write = |path: PathBuf, text: &str, secs: u64| {
        std::fs::write(&path, text).unwrap();
        let file = std::fs::File::options().write(true).open(&path).unwrap();
        file.set_modified(UNIX_EPOCH + Duration::from_secs(secs)).unwrap();
    };
    write(left.join("new.txt"), "new", 1_000_000);
    write(left.join("newer.txt"), "left side", 2_000_000);
    write(right.join("newer.txt"), "right", 1_000_000);
    write(left.join("older.txt"), "left side", 1_000_000);
    write(right.join("older.txt"), "right", 2_000_000);
    write(left.join("tie.txt"), "longer on the left", 1_000_000);
    write(right.join("tie.txt"), "short", 1_000_000);
    write(right.join("extra.txt"), "only right", 1_000_000);
    right
}

fn sync_view(ws: &Entity<Workspace>, cx: &mut VisualTestContext, env: &Env, right: PathBuf) -> Entity<CompareView> {
    let (left, workspace) = (env.work(), ws.downgrade());
    let view = cx.update(|window, cx| cx.new(|cx| CompareView::new(left, right, workspace, window, cx)));
    show(cx, &view, 980.);
    compare(ws, cx, &view);
    view
}

fn compare(ws: &Entity<Workspace>, cx: &mut VisualTestContext, view: &Entity<CompareView>) {
    press(ws, cx, "cmp-start");
    settle_until(ws, cx, "the compare finished", |cx| view.read_with(cx, |v, _| !v.running && !v.rows.is_empty()));
}

fn press(ws: &Entity<Workspace>, cx: &mut VisualTestContext, id: &'static str) {
    cx.update(|window, cx| {
        window.render_frame(cx);
        window.click(SharedString::from(id), cx);
    });
    settle(ws, cx);
}

/// The relative paths directed to `dir`; every other row must be Skip.
fn directed(view: &Entity<CompareView>, cx: &mut VisualTestContext, dir: Direction) -> Vec<String> {
    view.read_with(cx, |v, _| {
        assert!(v.rows.iter().all(|(_, d)| *d == dir || *d == Direction::Skip), "a row points the other way");
        v.rows.iter().filter(|(_, d)| *d == dir).map(|(row, _)| row.rel.to_string_lossy().into_owned()).collect()
    })
}

/// Every file in `dir` with its bytes and modification time.
fn tree(dir: &Path) -> Vec<(PathBuf, Vec<u8>, SystemTime)> {
    let mut files: Vec<_> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| {
            let path = e.unwrap().path();
            let (bytes, modified) = (std::fs::read(&path).unwrap(), std::fs::metadata(&path).unwrap().modified().unwrap());
            (path, bytes, modified)
        })
        .collect();
    files.sort();
    files
}

#[gpui_kit::test]
fn t362_sync_buttons_only_set_directions_and_show_the_plan_and_counts(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let right = sync_tree(&env);
    let (ws, cx) = open(cx, &env);
    let view = sync_view(&ws, cx, &env, right.clone());
    let before = (tree(&env.work()), tree(&right));
    let extra = view.read_with(cx, |v, _| v.rows.iter().find(|(row, _)| row.rel == Path::new("extra.txt")).map(|(_, d)| *d));
    assert_eq!(extra, Some(Direction::RightToLeft), "the default before any sync copies extra.txt to the left");

    assert_eq!(find(cx, "cmp-apply").disabled(), Some(true), "no Apply before a plan is shown");

    press(&ws, cx, "cmp-sync-right");
    assert_eq!(directed(&view, cx, Direction::LeftToRight), ["new.txt", "newer.txt"], "earlier choices replaced");
    assert!(view.read_with(cx, |v, _| v.show_plan), "the plan preview shows what Apply does");
    assert_ne!(find(cx, "cmp-apply").disabled(), Some(true), "Apply is ready");
    assert_eq!(
        find(cx, "cmp-sync-status").label(),
        Some("2 to copy, 1 skipped: target newer, 1 skipped: unclear, 1 only on target (kept)")
    );

    press(&ws, cx, "cmp-sync-left");
    assert_eq!(directed(&view, cx, Direction::RightToLeft), ["extra.txt", "older.txt"]);
    assert_eq!(
        find(cx, "cmp-sync-status").label(),
        Some("2 to copy, 1 skipped: target newer, 1 skipped: unclear, 1 only on target (kept)")
    );

    let tie = view.read_with(cx, |v, _| v.rows.iter().position(|(row, _)| row.rel == Path::new("tie.txt")).unwrap());
    cx.update(|window, cx| {
        window.render_frame(cx);
        window.click(("to-left", tie), cx);
    });
    settle(&ws, cx);
    assert_eq!(directed(&view, cx, Direction::RightToLeft), ["extra.txt", "older.txt", "tie.txt"]);
    let status = cx.update(|window, cx| {
        window.render_frame(cx);
        window.try_find("cmp-sync-status")
    });
    assert!(status.is_none(), "a hand-made change clears the sync counts");

    cx.update(|window, cx| window.close_dialog(cx));
    settle(&ws, cx);
    assert_eq!((tree(&env.work()), tree(&right)), before, "nothing changes on disk before Apply");
}

#[gpui_kit::test]
fn t362_applying_a_sync_asks_before_replacing_and_a_second_compare_shows_same(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let right = env.root.join("right");
    std::fs::create_dir(&right).unwrap();
    for (path, text, secs) in [(env.work().join("newer.txt"), "left side", 2_000_000), (right.join("newer.txt"), "right", 1_000_000)] {
        std::fs::write(&path, text).unwrap();
        std::fs::File::options().write(true).open(&path).unwrap().set_modified(UNIX_EPOCH + Duration::from_secs(secs)).unwrap();
    }
    let (ws, cx) = open(cx, &env);
    let view = sync_view(&ws, cx, &env, right.clone());

    press(&ws, cx, "cmp-sync-right");
    press(&ws, cx, "cmp-apply");
    wait_state(&ws, cx, 0, TransferState::WaitingConflict);
    assert_eq!(std::fs::read(right.join("newer.txt")).unwrap(), b"right", "nothing replaced before the answer");
    assert!(find(cx, "replace").label().is_some(), "the conflict dialog asks");

    press(&ws, cx, "replace");
    wait_state(&ws, cx, 0, TransferState::Completed);
    assert_eq!(std::fs::read(right.join("newer.txt")).unwrap(), b"left side");
    let trashed =
        env.root.join("data/test-trash").read_dir().unwrap().map(|e| std::fs::read(e.unwrap().path()).unwrap()).collect::<Vec<_>>();
    assert_eq!(trashed, [b"right".to_vec()], "the old copy went to the trash");
    assert_eq!(find(cx, "cmp-sync-status").label(), Some("Queued 1 item(s) for copying. Compare again when the copies are done."));
    assert_eq!(find(cx, "cmp-start").label(), Some("Compare again"));

    compare(&ws, cx, &view);
    let statuses = view.read_with(cx, |v, _| v.rows.iter().map(|(row, _)| row.status.clone()).collect::<Vec<_>>());
    assert_eq!(statuses, [DiffStatus::Same], "the copy kept its time, so the sync converged");
}
