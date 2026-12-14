//! Tools dialogs: shared segmented mode control (T-210) and aligned result tables (T-207).

mod checksum;
pub(super) mod disk_usage_inline;
pub(super) mod duplicates;
mod overview;

use super::harness;

use super::harness::{Env, dialog_open, menu_item, open, redraws_over_frames, settle, settle_until};
use crate::ui::shell::workspace::Workspace;
use crate::ui::tools::compare::CompareView;
use crate::ui::tools::diskusage::DiskUsageView;
use duplicates::click;
use gpui_kit::component::WindowExt as _;
use gpui_kit::test::{ElementSnapshot, TestWindowExt as _};
use gpui_kit::{
    AppContext as _, Entity, Modifiers, MouseButton, MouseDownEvent, MouseUpEvent, ParentElement as _, Render, Role, SharedString,
    TestAppContext, VisualTestContext, px,
};
use std::path::{Path, PathBuf};
use std::time::{Duration, UNIX_EPOCH};
use wayfold_core::archive::{self, ArchiveFormat};
use wayfold_core::pool::CancelToken;
use wayfold_core::tools::compare::{CompareMode, DiffStatus, Direction};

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

/// Disk usage of `work/`, shown in the main area (TH-25), after its scan.
fn disk_usage_view(ws: &Entity<Workspace>, cx: &mut VisualTestContext, env: &Env) -> Entity<DiskUsageView> {
    ws.update_in(cx, |w, window, cx| crate::ui::tools::open_disk_usage_at(w, env.work(), window, cx));
    let view = ws.read_with(cx, |w, _| w.disk_usage.clone()).expect("disk usage shows");
    settle_until(ws, cx, "disk usage scan", |cx| view.read_with(cx, |v, _| !v.running));
    view
}

fn disk_usage_shown(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> bool {
    ws.read_with(cx, |w, _| w.disk_usage_shown)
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
    assert_active_segment(cx, "mode-quick", "mode-exact");

    cx.update(|window, cx| window.click("mode-exact", cx));
    assert_eq!(view.read_with(cx, |v, _| v.mode), CompareMode::Exact);
    assert_active_segment(cx, "mode-exact", "mode-quick");

    tab_to(cx, "mode-quick");
    cx.update(|window, cx| window.press("space", cx));
    assert_eq!(view.read_with(cx, |v, _| v.mode), CompareMode::Quick);
    assert_active_segment(cx, "mode-quick", "mode-exact");
}

#[gpui_kit::test]
fn disk_usage_size_mode_switches_by_click_and_keyboard(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let (ws, cx) = open(cx, &env);
    let view = disk_usage_view(&ws, cx, &env);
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
    disk_usage_view(&ws, cx, &env);

    for width in [1200., 760.] {
        cx.simulate_resize(gpui_kit::size(px(width), px(800.)));
        assert_rows_aligned(cx, &[("du-h-name", "du-name"), ("du-h-items", "du-items")], 2);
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

    assert_eq!(find(cx, "mode-exact").disabled(), Some(true), "Exact segment is not disabled");
    cx.update(|window, cx| window.click("mode-exact", cx));
    assert_eq!(view.read_with(cx, |v, _| v.mode), CompareMode::Quick);
    assert_active_segment(cx, "mode-quick", "mode-exact");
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
    assert_eq!(find(cx, "du-progress").role(), Some(Role::ProgressIndicator));
    redraws_over_frames(&disk_usage, cx, 2);
    assert_eq!(redraws_over_frames(&disk_usage, cx, 10), 0, "the disk usage bar moves in the scene");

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
pub(super) fn du_row_menu(ws: &Entity<Workspace>, view: &Entity<DiskUsageView>, cx: &mut VisualTestContext, name: &str, label: &str) {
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
    assert!(disk_usage_shown(&ws, cx), "disk usage stays for the next item");
}

/// A volume without a Trash: the row is deleted after the confirmation and the totals shrink.
#[gpui_kit::test]
fn disk_usage_deletes_a_row_on_a_volume_without_a_trash(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt", "b.txt"]);
    wayfold_core::ops::test_no_trash(true);
    let (ws, cx) = open(cx, &env);
    let view = disk_usage_view(&ws, cx, &env);
    let before = view.read_with(cx, |v, _| v.totals());

    du_row_menu(&ws, &view, cx, "a.txt", "Move to Trash");
    settle_until(&ws, cx, "the delete dialog", |cx| cx.update(|window, _| window.try_find("delete-confirm").is_some()));
    assert!(env.work().join("a.txt").exists(), "nothing goes before the confirmation");
    crate::ui_tests::fileops::trash::confirm_delete(&ws, cx);
    settle_until(&ws, cx, "row removed", |cx| view.read_with(cx, |v, _| v.child_index("a.txt").is_none()));

    assert!(!env.work().join("a.txt").exists());
    assert_eq!(view.read_with(cx, |v, _| v.totals()).2, before.2 - 1, "item count");
    assert!(view.read_with(cx, |v, _| v.trash_error.is_none()), "no error shown");
    assert!(disk_usage_shown(&ws, cx), "disk usage stays");
}

#[gpui_kit::test]
fn disk_usage_shows_a_folder_in_the_browser(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let sub = env.work().join("big");
    std::fs::create_dir(&sub).unwrap();
    std::fs::write(sub.join("f.bin"), b"xyz").unwrap();
    let (ws, cx) = open(cx, &env);
    let view = disk_usage_view(&ws, cx, &env);

    du_row_menu(&ws, &view, cx, "big", "Show in Browser");

    assert!(!disk_usage_shown(&ws, cx), "back in the browser");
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

fn selected(view: &Entity<CompareView>, cx: &mut VisualTestContext) -> Vec<String> {
    view.read_with(cx, |v, _| v.rows.iter().filter(|(_, chosen)| *chosen).map(|(row, _)| row.rel.to_string_lossy().into_owned()).collect())
}

fn review(ws: &Entity<Workspace>, cx: &mut VisualTestContext, view: &Entity<CompareView>) {
    press(ws, cx, "cmp-preview");
    settle_until(ws, cx, "review planned on the worker", |cx| view.read_with(cx, |v, _| v.review_ready()));
}

#[gpui_kit::test]
fn sync_directions_review_and_keep_versions_without_another_copy(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    std::fs::write(env.work().join(".hidden"), b"hidden on the left").unwrap();
    let right = sync_tree(&env);
    let (ws, cx) = open(cx, &env);
    let view = sync_view(&ws, cx, &env, right.clone());
    assert_eq!(selected(&view, cx), ["extra.txt", "new.txt"]);
    assert_eq!(find(cx, "cmp-plan-note").label(), Some("1 to work · 1 to right · 1 hidden item not included"));
    assert_eq!(find(cx, "cmp-all").label(), Some("All files 5"));
    press(&ws, cx, "cmp-same");
    assert!(view.read_with(cx, |v, _| v.rows.iter().all(|(row, _)| row.status != DiffStatus::Same)), "fixture has no equal files");
    assert_eq!(find(cx, "cmp-same").checked(), Some(true));
    assert_eq!(find(cx, "cmp-same").label(), Some("Same 0"));
    assert!(view.read_with(cx, |v, _| v.visible.is_empty()), "the Same filter shows no row");
    press(&ws, cx, "cmp-hidden");
    assert_eq!(selected(&view, cx), [".hidden", "extra.txt", "new.txt"]);
    press(&ws, cx, "cmp-hidden");
    press(&ws, cx, "cmp-sync-right");
    assert_eq!(find(cx, "cmp-all").checked(), Some(true), "a new direction shows all files again");
    assert_eq!(selected(&view, cx), ["new.txt"]);
    press(&ws, cx, "cmp-sync-left");
    assert_eq!(find(cx, "cmp-sync-left").label(), Some("Left ← Right"));
    assert_eq!(selected(&view, cx), ["extra.txt"]);
    press(&ws, cx, "cmp-sync-both");
    let row = view.read_with(cx, |v, _| v.rows.iter().position(|(row, _)| row.rel == Path::new("newer.txt")).unwrap());
    cx.update(|window, cx| {
        window.render_frame(cx);
        window.click(("cmp-keep", row), cx);
    });
    settle(&ws, cx);
    assert_eq!(selected(&view, cx), ["extra.txt", "new.txt", "newer.txt"]);

    review(&ws, cx, &view);
    assert!(!right.join("new.txt").exists(), "review has no filesystem effects");
    press(&ws, cx, "cmp-back");
    assert_eq!(selected(&view, cx), ["extra.txt", "new.txt", "newer.txt"]);
    review(&ws, cx, &view);
    press(&ws, cx, "cmp-apply");
    settle_until(&ws, cx, "copies finished and comparison refreshed", |cx| {
        view.read_with(cx, |v, _| !v.running && v.rows.iter().any(|(row, _)| row.versions_kept(Direction::Both)))
    });

    assert_eq!(std::fs::read(right.join("new.txt")).unwrap(), std::fs::read(env.work().join("new.txt")).unwrap());
    assert_eq!(std::fs::read(env.work().join("extra.txt")).unwrap(), std::fs::read(right.join("extra.txt")).unwrap());
    let left_original = std::fs::read(env.work().join("newer.txt")).unwrap();
    let right_original = std::fs::read(right.join("newer.txt")).unwrap();
    assert_ne!(left_original, right_original);
    assert!(!right.join(".hidden").exists());
    assert_eq!(std::fs::read(env.work().join("newer (from right).txt")).unwrap(), right_original);
    assert_eq!(std::fs::read(right.join("newer (from work).txt")).unwrap(), left_original);
    assert!(selected(&view, cx).is_empty());
    // The saved versions are never planned again: no copy back and forth on the next sync.
    let saved_copies = view.read_with(cx, |v, _| {
        v.rows
            .iter()
            .filter(|(row, _)| row.is_saved_copy())
            .map(|(row, _)| row.copy_directions(Direction::Both).count())
            .collect::<Vec<_>>()
    });
    assert_eq!(saved_copies, [0, 0]);
    assert_eq!(find(cx, "cmp-can-sync").label(), Some("Can sync 2"), "only older.txt and tie.txt are left");
    let row = view.read_with(cx, |v, _| v.rows.iter().position(|(row, _)| row.rel == Path::new("newer.txt")).unwrap());
    cx.update(|window, cx| {
        window.render_frame(cx);
        window.click(("cmp-detail", row), cx);
    });
    settle(&ws, cx);
    press(&ws, cx, "cmp-detail-done");
    assert!(dialog_open(cx), "Done closes only the detail dialog");
    assert!(view.read_with(cx, |v, _| v.rows.iter().any(|(row, _)| row.rel == Path::new("new.txt") && row.status == DiffStatus::Same)));
}

#[gpui_kit::test]
fn sync_keeps_a_file_that_appears_after_review(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let right = sync_tree(&env);
    let (ws, cx) = open(cx, &env);
    let view = sync_view(&ws, cx, &env, right.clone());
    press(&ws, cx, "cmp-sync-right");
    review(&ws, cx, &view);
    std::fs::write(right.join("new.txt"), b"written after review").unwrap();
    press(&ws, cx, "cmp-apply");
    settle_until(&ws, cx, "sync reported the collision and refreshed", |cx| {
        view.read_with(cx, |v, _| {
            !v.running && v.rows.iter().any(|(row, _)| row.rel == Path::new("new.txt") && row.status == DiffStatus::Different)
        })
    });
    assert_eq!(std::fs::read(right.join("new.txt")).unwrap(), b"written after review");
    assert!(find(cx, "cmp-sync-status").label().unwrap().contains("skipped"));
}

/// A sync item that failed is retried under its reviewed name, never as a plain copy of the original.
#[gpui_kit::test]
fn sync_retry_keeps_the_reviewed_names(cx: &mut TestAppContext) {
    use std::os::unix::fs::PermissionsExt as _;
    let env = Env::new(&[]);
    let right = sync_tree(&env);
    let (ws, cx) = open(cx, &env);
    let view = sync_view(&ws, cx, &env, right.clone());
    press(&ws, cx, "cmp-sync-right");
    let row = view.read_with(cx, |v, _| v.rows.iter().position(|(row, _)| row.rel == Path::new("newer.txt")).unwrap());
    cx.update(|window, cx| {
        window.render_frame(cx);
        window.click(("cmp-keep", row), cx);
    });
    settle(&ws, cx);
    review(&ws, cx, &view);
    let locked = env.work().join("newer.txt");
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).unwrap();
    if std::fs::read(&locked).is_ok() {
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o644)).unwrap();
        eprintln!("skipped: running as root");
        return;
    }
    press(&ws, cx, "cmp-apply");
    let finished = |ws: &Entity<Workspace>, cx: &mut VisualTestContext| {
        ws.read_with(cx, |w, _| !w.transfers.is_empty() && w.transfers.iter().all(|t| t.state.is_final()))
    };
    settle_until(&ws, cx, "sync finished", |cx| finished(&ws, cx));
    // Unlock before asserting, so a failure here cannot leave the file locked.
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o644)).unwrap();
    let (id, failed) = ws.read_with(cx, |w, _| (w.transfers[0].id.clone(), w.transfers[0].failed.clone()));
    assert_eq!(failed, [locked]);
    assert!(right.join("new.txt").exists(), "the other item of the sync was copied");

    ws.update_in(cx, |w, window, cx| w.retry_transfer(&id, window, cx));
    settle_until(&ws, cx, "retry finished", |cx| ws.read_with(cx, |w, _| w.transfers.len() == 2) && finished(&ws, cx));
    assert_eq!(std::fs::read(right.join("newer (from work).txt")).unwrap(), b"left side");
    assert_eq!(std::fs::read(right.join("newer.txt")).unwrap(), b"right");
}

/// T-463: a finished extract closes its dialog; a failed one stays open and shows why.
#[gpui_kit::test]
fn t463_extract_closes_the_dialog_on_success_and_keeps_it_open_on_error(cx: &mut TestAppContext) {
    let env = Env::new(&["broken.zip"]);
    let photos = env.root.join("photos");
    std::fs::create_dir(&photos).unwrap();
    std::fs::write(photos.join("p.txt"), "p").unwrap();
    let zip = env.work().join("photos.zip");
    archive::create_archive(&[photos], &zip, ArchiveFormat::Zip, false, &CancelToken::new(), &|_| {}).unwrap();
    std::fs::write(env.work().join("broken.zip"), "not a zip").unwrap();
    let (ws, cx) = open(cx, &env);
    let status_starts = |prefix: &'static str| {
        let ws = ws.clone();
        move |cx: &mut VisualTestContext| ws.read_with(cx, |w, _| w.status.as_ref().is_some_and(|s| s.starts_with(prefix)))
    };

    ws.update_in(cx, |w, window, cx| crate::ui::tools::open_extract_dialog(w, env.work().join("broken.zip"), window, cx));
    let dialog = cx.update(|window, cx| window.focused(cx)).expect("the new dialog has the focus");
    tab_to(cx, "arc-extract");
    click(&ws, cx, "arc-extract");
    settle_until(&ws, cx, "extract failed", status_starts("Extract failed: "));
    assert!(dialog_open(cx), "a failed extract keeps its dialog open");
    assert!(cx.update(|window, cx| dialog.contains_focused(window, cx)), "the dialog keeps the focus, so Escape still closes it");
    assert!(cx.debug_bounds("arc-error").is_some(), "and shows the error");
    cx.update(|window, cx| window.close_dialog(cx));
    settle(&ws, cx);

    ws.update_in(cx, |w, window, cx| crate::ui::tools::open_extract_dialog(w, zip, window, cx));
    // Focused by Tab, as a keyboard user does: the focused button is gone while the job runs.
    tab_to(cx, "arc-extract");
    click(&ws, cx, "arc-extract");
    settle_until(&ws, cx, "extracted", status_starts("Extracted:"));
    assert!(env.work().join("photos/photos/p.txt").exists());
    assert!(!dialog_open(cx), "a finished extract closes its dialog");
}

/// T-463: a finished Create Archive closes its dialog too.
#[gpui_kit::test]
fn t463_create_archive_closes_the_dialog_on_success(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let (ws, cx) = open(cx, &env);
    ws.update(cx, |w, _| w.tab_mut().select_only(&env.work().join("a.txt")));
    ws.update_in(cx, crate::ui::tools::open_create_archive);
    // Focused by Tab, as a keyboard user does: the focused button is gone while the job runs.
    tab_to(cx, "arc-create");
    click(&ws, cx, "arc-create");
    settle_until(&ws, cx, "archive created", |cx| {
        ws.read_with(cx, |w, _| w.status.as_ref().is_some_and(|s| s.starts_with("Archive created:")))
    });
    assert!(!dialog_open(cx), "a finished Create Archive closes its dialog");
}

/// T-463: the real entry points, a double-click on the archive and File > Extract Archive…, open a
/// dialog that closes itself after a successful extract, clicked with the mouse (no Tab first).
#[gpui_kit::test]
fn t463_extract_opened_by_double_click_or_menu_closes_on_success(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let photos = env.root.join("photos");
    std::fs::create_dir(&photos).unwrap();
    std::fs::write(photos.join("p.txt"), "p").unwrap();
    let zip = env.work().join("photos.zip");
    archive::create_archive(&[photos], &zip, ArchiveFormat::Zip, false, &CancelToken::new(), &|_| {}).unwrap();
    let (ws, cx) = open(cx, &env);
    let extracted = |name: &'static str| {
        let ws = ws.clone();
        move |cx: &mut VisualTestContext| {
            ws.read_with(cx, |w, _| w.status.as_ref().is_some_and(|s| s.starts_with("Extracted:") && s.ends_with(name)))
        }
    };

    crate::ui_tests::browser::enter_scroll::double_click_row(&ws, cx, "photos.zip");
    assert!(dialog_open(cx), "a double-click on an archive opens the Extract dialog");
    // A real Button press never takes focus (gpui-component prevents it), so `click` matches the app here.
    click(&ws, cx, "arc-extract");
    settle_until(&ws, cx, "extracted after double-click", extracted("photos"));
    assert!(!dialog_open(cx), "the dialog opened by a double-click closes after the extract");

    ws.update_in(cx, |w, window, cx| {
        w.tab_mut().select_only(&zip);
        w.focus_browser(window, cx);
    });
    cx.update(|window, cx| window.dispatch_action(Box::new(crate::app::actions::ExtractArchive), cx));
    settle(&ws, cx);
    assert!(dialog_open(cx), "File > Extract Archive… opens the dialog");
    click(&ws, cx, "arc-extract");
    settle_until(&ws, cx, "extracted from the menu", extracted("photos 2"));
    assert!(!dialog_open(cx), "the dialog opened from the menu closes after the extract");
}

/// T-463: stopping a job drops the focused Stop button; the dialog keeps the focus, so Escape works.
#[gpui_kit::test]
fn t463_a_stopped_create_archive_keeps_its_dialog_focused(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    // Sparse, so it takes no disk but long enough to compress for Stop to land mid-job.
    std::fs::File::create(env.work().join("big.bin")).unwrap().set_len(8 << 30).unwrap();
    let (ws, cx) = open(cx, &env);
    ws.update(cx, |w, _| w.tab_mut().select_only(&env.work().join("big.bin")));
    ws.update_in(cx, crate::ui::tools::open_create_archive);
    let dialog = cx.update(|window, cx| window.focused(cx)).expect("the new dialog has the focus");
    click(&ws, cx, "arc-create");
    tab_to(cx, "arc-stop");
    click(&ws, cx, "arc-stop");
    settle_until(&ws, cx, "archive stopped", |cx| {
        ws.read_with(cx, |w, _| w.status.as_ref().is_some_and(|s| s.as_ref() == "Create archive: cancelled"))
    });
    assert!(dialog_open(cx), "a stopped Create Archive keeps its dialog open");
    assert!(cx.update(|window, cx| dialog.contains_focused(window, cx)), "the dialog keeps the focus, so Escape still closes it");
}
