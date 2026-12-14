//! U13: transfer queue state through the handlers the queue buttons call. Timing is avoided: a
//! name conflict holds the worker (WaitingConflict) until the test acts, so no copy needs slowing down.

use super::harness::{Env, dialog_open, keys, open, redraws_over_frames, scroll_settings_to, settle, settle_until};
use crate::app::settings_model::Settings;
use crate::ui::browser::LABEL_CALCULATING;
use crate::ui::browser::clipboard::{ClipMode, FileClipboard};
use crate::ui::shell::workspace::Workspace;
use crate::ui::tools::archive::{CreateArchiveView, JobView as _};
use gpui_kit::base::test_support::snapshots;
use gpui_kit::component::WindowExt as _;
use gpui_kit::test::{ElementSnapshot, TestWindowExt as _};
use gpui_kit::{AppContext as _, Entity, ParentElement as _, Role, SharedString, TestAppContext, VisualTestContext};
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::time::Duration;
use wayfold_core::ops::{ConflictAction, ConflictResolution, TransferMode, TransferState, Verify, VerifyProblem};

fn states(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> Vec<TransferState> {
    ws.read_with(cx, |w, _| w.transfers.iter().map(|t| t.state).collect())
}

/// Settles until transfer `ix` of the queue is in `state`.
pub(in crate::ui_tests) fn wait_state(ws: &Entity<Workspace>, cx: &mut VisualTestContext, ix: usize, state: TransferState) {
    settle_until(ws, cx, &format!("transfer {ix} {state:?}"), |cx| states(ws, cx).get(ix) == Some(&state));
}

fn start(ws: &Entity<Workspace>, cx: &mut VisualTestContext, mode: TransferMode, sources: Vec<PathBuf>, dest: &Path) {
    let dest = dest.to_path_buf();
    ws.update_in(cx, |w, window, cx| w.start_transfer(mode, sources, dest, window, cx));
}

/// `out/` holds a different `a.txt`, so copying `work/a.txt` there waits for a conflict answer.
fn conflict_env(files: &[&str]) -> (Env, PathBuf) {
    let env = Env::new(files);
    let out = env.work().join("out");
    std::fs::create_dir(&out).unwrap();
    std::fs::write(out.join("a.txt"), b"existing").unwrap();
    (env, out)
}

fn dir_names(dir: &Path) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
    v.sort();
    v
}

pub(in crate::ui_tests) fn put_on_clipboard(ws: &Entity<Workspace>, cx: &mut VisualTestContext, mode: ClipMode, path: PathBuf) {
    // Set directly: Copy/Cut would also write the real system pasteboard.
    ws.update(cx, |w, _| w.clipboard = Some(FileClipboard { mode, sources: [path].into(), revision: 1, pasteboard_change: None }));
}

#[gpui_kit::test]
fn u13_paste_starts_a_copy_job_that_completes(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let out = env.work().join("out");
    std::fs::create_dir(&out).unwrap();
    let (ws, cx) = open(cx, &env);
    put_on_clipboard(&ws, cx, ClipMode::Copy, env.work().join("a.txt"));
    ws.update(cx, |w, cx| w.navigate(out.clone(), cx));

    keys(&ws, cx, "cmd-v");
    wait_state(&ws, cx, 0, TransferState::Completed);

    assert_eq!(ws.read_with(cx, |w, _| w.transfers[0].mode), TransferMode::Copy);
    assert!(!ws.read_with(cx, |w, _| w.queue_open), "a new job no longer opens the queue (T-230)");
    assert_eq!(dir_names(&out), ["a.txt"]);
    assert!(env.work().join("a.txt").exists(), "copy keeps the source");
}

#[gpui_kit::test]
fn u13_paste_after_cut_moves_and_clears_the_cut_mark(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let out = env.work().join("out");
    std::fs::create_dir(&out).unwrap();
    let (ws, cx) = open(cx, &env);
    put_on_clipboard(&ws, cx, ClipMode::Cut, env.work().join("a.txt"));
    ws.update(cx, |w, cx| w.navigate(out.clone(), cx));

    keys(&ws, cx, "cmd-v");
    wait_state(&ws, cx, 0, TransferState::Completed);

    assert_eq!(ws.read_with(cx, |w, _| w.transfers[0].mode), TransferMode::Move);
    assert_eq!(dir_names(&out), ["a.txt"]);
    assert!(!env.work().join("a.txt").exists(), "move removes the source");
    assert!(ws.read_with(cx, |w, _| w.clipboard.is_none()), "moved items lose their cut mark");
}

#[gpui_kit::test]
fn u13_pause_holds_the_job_and_resume_completes_it(cx: &mut TestAppContext) {
    let (env, out) = conflict_env(&["a.txt", "b.txt"]);
    let (ws, cx) = open(cx, &env);
    start(&ws, cx, TransferMode::Copy, vec![env.work().join("a.txt"), env.work().join("b.txt")], &out);
    wait_state(&ws, cx, 0, TransferState::WaitingConflict);
    assert!(dialog_open(cx), "the conflict dialog opens");

    // What the Pause button and then the dialog's Skip button call.
    ws.read_with(cx, |w, _| {
        w.transfers[0].handle.pause();
        w.transfers[0].handle.resolve(ConflictResolution { action: ConflictAction::Skip, apply_to_remaining: false });
    });
    wait_state(&ws, cx, 0, TransferState::Paused);

    assert_eq!(dir_names(&out), ["a.txt"], "b.txt is not copied while paused");
    assert_eq!(std::fs::read(out.join("a.txt")).unwrap(), b"existing");

    ws.read_with(cx, |w, _| w.transfers[0].handle.resume());
    wait_state(&ws, cx, 0, TransferState::Completed);
    assert_eq!(dir_names(&out), ["a.txt", "b.txt"]);
}

#[gpui_kit::test]
fn u13_cancel_leaves_source_and_destination_untouched(cx: &mut TestAppContext) {
    let (env, out) = conflict_env(&["a.txt"]);
    let (ws, cx) = open(cx, &env);
    start(&ws, cx, TransferMode::Move, vec![env.work().join("a.txt")], &out);
    wait_state(&ws, cx, 0, TransferState::WaitingConflict);
    assert!(dialog_open(cx), "the conflict dialog opens");

    ws.read_with(cx, |w, _| w.transfers[0].handle.cancel());
    wait_state(&ws, cx, 0, TransferState::Cancelled);

    assert_eq!(std::fs::read(env.work().join("a.txt")).unwrap(), b"x", "source intact");
    assert_eq!(dir_names(&out), ["a.txt"], "no partial or temp file in the destination");
    assert_eq!(std::fs::read(out.join("a.txt")).unwrap(), b"existing");
    let status = ws.read_with(cx, |w, _| w.status.as_deref().unwrap_or_default().to_owned());
    assert_eq!(status, "a.txt cancelled; sources kept");
}

#[gpui_kit::test]
fn u13_retry_after_failure_into_read_only_folder(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let out = env.work().join("out");
    std::fs::create_dir(&out).unwrap();
    std::fs::set_permissions(&out, std::fs::Permissions::from_mode(0o555)).unwrap();
    if std::fs::write(out.join("probe"), b"x").is_ok() {
        std::fs::remove_file(out.join("probe")).unwrap();
        std::fs::set_permissions(&out, std::fs::Permissions::from_mode(0o755)).unwrap();
        eprintln!("skipped: running as root");
        return;
    }
    let (ws, cx) = open(cx, &env);
    start(&ws, cx, TransferMode::Copy, vec![env.work().join("a.txt")], &out);
    // Make the folder writable again before asserting, so a failure here cannot leave it locked.
    settle_until(&ws, cx, "transfer 0 final", |cx| states(&ws, cx).first().is_some_and(|s| s.is_final()));
    std::fs::set_permissions(&out, std::fs::Permissions::from_mode(0o755)).unwrap();

    assert_eq!(states(&ws, cx), [TransferState::Failed]);
    let (failed, id) = ws.read_with(cx, |w, _| (w.transfers[0].failed.clone(), w.transfers[0].id.clone()));
    assert_eq!(failed, [env.work().join("a.txt")]);
    assert!(dir_names(&out).is_empty(), "no partial file after the failure");

    ws.update_in(cx, |w, window, cx| w.retry_transfer(&id, window, cx));
    wait_state(&ws, cx, 1, TransferState::Completed);
    assert_eq!(dir_names(&out), ["a.txt"]);
    assert_eq!(ws.read_with(cx, |w, _| w.transfers[1].sources.clone()), [env.work().join("a.txt")]);
}

#[gpui_kit::test]
fn u13_conflict_dialog_closed_by_another_dialog_skips_the_item(cx: &mut TestAppContext) {
    let (env, out) = conflict_env(&["a.txt"]);
    let (ws, cx) = open(cx, &env);
    start(&ws, cx, TransferMode::Copy, vec![env.work().join("a.txt")], &out);
    wait_state(&ws, cx, 0, TransferState::WaitingConflict);
    assert!(dialog_open(cx), "the conflict dialog opens");

    // `close_dialog` closes the newest dialog without its `on_close`, as a dialog below would.
    cx.update(|window, cx| window.close_dialog(cx));
    wait_state(&ws, cx, 0, TransferState::Completed);

    assert!(!dialog_open(cx));
    assert_eq!(std::fs::read(out.join("a.txt")).unwrap(), b"existing", "skipped, not replaced");
    assert_eq!(dir_names(&out), ["a.txt"]);
}

#[gpui_kit::test]
fn u13_archive_dialog_finishing_below_a_conflict_dialog_leaves_it_open(cx: &mut TestAppContext) {
    let (env, out) = conflict_env(&["a.txt"]);
    let (ws, cx) = open(cx, &env);
    // Opened the way `tools::open_create_archive` does.
    let weak = ws.downgrade();
    let (sources, dest_dir) = (vec![env.work().join("a.txt")], env.work().to_path_buf());
    let view = cx.update(|window, cx| {
        let view = cx.new(|cx| CreateArchiveView::new(sources, dest_dir, weak, window, cx));
        let child = view.clone();
        window.open_dialog(cx, move |dialog, _, _| dialog.title("Create Archive").child(child.clone()));
        let own = window.focused(cx);
        view.update(cx, |v, _| v.own_dialog.handle = own);
        view
    });
    settle(&ws, cx);
    let in_archive_dialog = |cx: &mut VisualTestContext| {
        view.update_in(cx, |v, window, cx| v.own_dialog.handle.as_ref().is_some_and(|f| f.contains_focused(window, cx)))
    };
    assert!(in_archive_dialog(cx), "the archive dialog is open and focused");

    start(&ws, cx, TransferMode::Copy, vec![env.work().join("a.txt")], &out);
    wait_state(&ws, cx, 0, TransferState::WaitingConflict);
    settle(&ws, cx);
    assert!(!in_archive_dialog(cx), "the conflict dialog is on top");

    let archive = env.work().join("a.txt.zip");
    view.update_in(cx, |v, window, cx| v.finished(&Ok(archive), window, cx));
    // Checked before any settle: closing the conflict dialog would hand focus back at once.
    assert!(!in_archive_dialog(cx), "the conflict dialog still holds focus");
    settle(&ws, cx);
    assert_eq!(states(&ws, cx), [TransferState::WaitingConflict], "the conflict dialog is still waiting");
    assert!(dialog_open(cx));

    // Answer the conflict: once its dialog is gone, the finished archive dialog closes itself.
    ws.read_with(cx, |w, _| w.transfers[0].handle.resolve(ConflictResolution { action: ConflictAction::Skip, apply_to_remaining: false }));
    cx.update(|window, cx| window.close_dialog(cx));
    wait_state(&ws, cx, 0, TransferState::Completed);
    settle(&ws, cx);
    assert!(!dialog_open(cx), "the archive dialog closed once it was topmost again");
}

fn try_find(cx: &mut VisualTestContext, id: &'static str) -> Option<ElementSnapshot> {
    cx.update(|window, cx| {
        window.render_frame(cx);
        window.try_find(id)
    })
}

fn queue_open(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> bool {
    ws.read_with(cx, |w, _| w.queue_open)
}

/// Starts a two-file copy whose first item conflicts, pauses it and dismisses the conflict dialog
/// (skipping a.txt): the job stays active (Paused) with no dialog in the way of clicks.
pub(in crate::ui_tests) fn paused_transfer(cx: &mut TestAppContext) -> (Env, PathBuf, Entity<Workspace>, &mut VisualTestContext) {
    let (env, out) = conflict_env(&["a.txt", "b.txt"]);
    let (ws, cx) = open(cx, &env);
    start(&ws, cx, TransferMode::Copy, vec![env.work().join("a.txt"), env.work().join("b.txt")], &out);
    wait_state(&ws, cx, 0, TransferState::WaitingConflict);
    ws.read_with(cx, |w, _| w.transfers[0].handle.pause());
    cx.update(|window, cx| window.close_dialog(cx));
    wait_state(&ws, cx, 0, TransferState::Paused);
    (env, out, ws, cx)
}

#[gpui_kit::test]
fn rd10_a_transfer_shows_in_the_activity_card_and_keeps_the_pane_closed(cx: &mut TestAppContext) {
    let (env, out) = conflict_env(&["a.txt"]);
    let (ws, cx) = open(cx, &env);
    assert!(try_find(cx, "activity-card").is_none(), "no card without transfers");

    start(&ws, cx, TransferMode::Copy, vec![env.work().join("a.txt")], &out);
    wait_state(&ws, cx, 0, TransferState::WaitingConflict);

    assert!(dialog_open(cx), "the conflict dialog still opens at once");
    let label = label_of(cx, "activity-card").expect("the sidebar shows the activity card");
    assert_eq!(label, "1 transfer, 1 waiting for a conflict answer", "the live label has no percent to announce");
    let id = ws.read_with(cx, |w, _| w.transfers[0].id.clone());
    assert!(try_find(cx, format!("card-prog-{id}").leak()).is_some(), "the card shows the transfer's progress bar");
    assert!(!queue_open(&ws, cx), "the pane stays closed");
}

/// A transfer in the card whose totals are still counted; returns its id.
fn counting_transfer(ws: &Entity<Workspace>, cx: &mut VisualTestContext, env: &Env, out: &Path) -> String {
    start(ws, cx, TransferMode::Copy, vec![env.work().join("a.txt")], out);
    wait_state(ws, cx, 0, TransferState::WaitingConflict);
    // The worker is held by the conflict, so no event overwrites the counting state set here.
    ws.update(cx, |w, cx| {
        w.transfers[0].state = TransferState::Running;
        w.transfers[0].totals = None;
        cx.notify();
    });
    ws.read_with(cx, |w, _| w.transfers[0].id.clone())
}

/// T-379: while a transfer's totals are still counted, the card shows one loading indicator: its bar, no spinner.
#[gpui_kit::test]
fn t379_the_card_shows_only_its_loading_bar_while_the_totals_are_counted(cx: &mut TestAppContext) {
    let (env, out) = conflict_env(&["a.txt"]);
    let (ws, cx) = open(cx, &env);
    let id = counting_transfer(&ws, cx, &env, &out);
    assert!(try_find(cx, format!("card-prog-{id}").leak()).is_some(), "the loading bar stays");
    let spinners = cx.update(|window, cx| {
        window.render_frame(cx);
        snapshots(window).iter().filter(|e| e.label() == Some(LABEL_CALCULATING)).count()
    });
    assert_eq!(spinners, 0, "no second indicator beside the bar");
}

/// T-385: the counting bar moves without re-rendering the Workspace each frame, in the card and in the queue.
/// The test platform keeps no sprites to inspect, so this proves "no redraws" and "role kept", not the paint.
#[gpui_kit::test]
fn t385_the_counting_bar_moves_without_redrawing_the_workspace(cx: &mut TestAppContext) {
    let (env, out) = conflict_env(&["a.txt"]);
    let (ws, cx) = open(cx, &env);
    let id = counting_transfer(&ws, cx, &env, &out);
    ws.update(cx, |w, cx| {
        w.queue_open = true;
        cx.notify();
    });
    redraws_over_frames(&ws, cx, 2);

    assert_eq!(redraws_over_frames(&ws, cx, 10), 0, "the bars move in the scene, not by re-rendering");
    for bar in [format!("card-prog-{id}"), format!("prog-{id}")] {
        assert_eq!(cx.update(|window, _| window.find(bar.clone()).role()), Some(Role::ProgressIndicator), "{bar} keeps its role");
    }
}

#[gpui_kit::test]
fn rd10_show_all_transfers_opens_the_queue_pane(cx: &mut TestAppContext) {
    let (_env, _out, ws, cx) = paused_transfer(cx);

    cx.update(|window, cx| window.click("activity-show-all", cx));
    cx.run_until_parked();

    assert!(queue_open(&ws, cx), "Show all transfers opens the queue pane");
    assert!(try_find(cx, "queue-close").is_some(), "the pane is rendered");
    cx.update(|window, cx| window.click("activity-show-all", cx));
    cx.run_until_parked();
    assert!(queue_open(&ws, cx), "a second click keeps the queue open");
}

#[gpui_kit::test]
fn rd10_the_card_lists_three_transfers_and_a_more_line_opens_the_queue(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let (ws, cx) = open(cx, &env);
    let source = env.work().join("big.bin");
    std::fs::write(&source, vec![7u8; 1 << 20]).unwrap();
    wayfold_core::ops::slow_test_transfers(true);
    for i in 0..5 {
        let out = env.work().join(format!("out{i}"));
        std::fs::create_dir(&out).unwrap();
        start(&ws, cx, TransferMode::Copy, vec![source.clone()], &out);
    }
    wayfold_core::ops::slow_test_transfers(false);
    settle(&ws, cx);
    let ids: Vec<String> = ws.read_with(cx, |w, _| w.transfers.iter().map(|t| t.id.clone()).collect());
    assert_eq!(ids.len(), 5, "precondition");

    let rows: Vec<bool> = ids.iter().map(|id| try_find(cx, format!("card-prog-{id}").leak()).is_some()).collect();
    assert_eq!(rows, [true, true, true, false, false], "three rows, the rest behind the more line");
    assert_eq!(label_of(cx, "activity-more").as_deref(), Some("Show 2 more transfers"));

    cx.update(|window, cx| window.click("activity-more", cx));
    cx.run_until_parked();
    assert!(queue_open(&ws, cx), "the more line opens the queue");
    ws.read_with(cx, |w, _| w.transfers.iter().for_each(|t| t.handle.cancel()));
    for ix in 0..5 {
        wait_state(&ws, cx, ix, TransferState::Cancelled);
    }
}

#[gpui_kit::test]
fn rd10_pause_and_cancel_fit_in_the_card_at_the_narrowest_sidebar(cx: &mut TestAppContext) {
    let (_env, _out, ws, cx) = paused_transfer(cx);
    ws.update(cx, |w, cx| {
        w.prefs.sidebar_width = Some(crate::ui::shell::pane_resize::SIDEBAR_MIN_W);
        cx.notify();
    });
    let id = ws.read_with(cx, |w, _| w.transfers[0].id.clone());
    let card = try_find(cx, "activity-card").expect("card").bounds();
    let pause = try_find(cx, format!("card-pause-{id}").leak()).expect("Pause").bounds();
    let cancel = try_find(cx, format!("card-cancel-{id}").leak()).expect("Cancel").bounds();
    assert!(cancel.right() <= card.right(), "Cancel {cancel:?} sticks out of the card {card:?}");
    // The state line ("Paused · 1 KB / 2 KB") shares the row with the buttons.
    assert!(
        cancel.right() - pause.left() <= card.size.width / 2.,
        "the buttons leave the state text no room: {pause:?} {cancel:?} in {card:?}"
    );
    assert_eq!(label_of(cx, format!("card-pause-{id}").leak()).as_deref(), Some("Resume 2 items"), "icon buttons keep their names");
    ws.read_with(cx, |w, _| w.transfers[0].handle.cancel());
    wait_state(&ws, cx, 0, TransferState::Cancelled);
}

#[gpui_kit::test]
fn rd10_pause_in_the_card_pauses_and_keeps_the_focus_while_progress_redraws(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let (ws, cx) = open(cx, &env);
    crate::ui_tests::shell::windows::start_slow_copy(&env, &ws, cx);
    let id = ws.read_with(cx, |w, _| w.transfers[0].id.clone());
    let pause: &'static str = format!("card-pause-{id}").leak();
    let focused = |cx: &mut VisualTestContext| try_find(cx, pause).and_then(|e| e.focused()) == Some(true);
    for _ in 0..80 {
        if focused(cx) {
            break;
        }
        cx.update(|window, cx| window.press("tab", cx));
    }
    assert!(focused(cx), "Tab reaches Pause");
    assert_eq!(label_of(cx, pause).as_deref(), Some("Pause big.bin"));

    // Progress events redraw the card many times a second.
    let before = ws.read_with(cx, |w, _| w.transfers[0].bytes_done);
    settle_until(&ws, cx, "progress", |cx| ws.read_with(cx, |w, _| w.transfers[0].bytes_done > before));
    assert!(focused(cx), "a progress redraw took the focus from Pause");

    cx.update(|window, cx| window.press("space", cx));
    wait_state(&ws, cx, 0, TransferState::Paused);
    assert_eq!(label_of(cx, pause).as_deref(), Some("Resume big.bin"), "Pause turned into Resume");
    assert!(focused(cx), "the focus stays on the button");
    ws.read_with(cx, |w, _| w.transfers[0].handle.cancel());
    wait_state(&ws, cx, 0, TransferState::Cancelled);
}

#[gpui_kit::test]
fn rd10_the_card_lingers_briefly_after_the_last_transfer_completes_then_hides(cx: &mut TestAppContext) {
    let (_env, out, ws, cx) = paused_transfer(cx);
    let id = ws.read_with(cx, |w, _| w.transfers[0].id.clone());
    cx.update(|window, cx| window.click(format!("card-pause-{id}").leak() as &'static str, cx));
    wait_state(&ws, cx, 0, TransferState::Completed);
    assert_eq!(dir_names(&out), ["a.txt", "b.txt"], "Resume in the card resumed the copy");

    assert_eq!(label_of(cx, "activity-card").as_deref(), Some("No active transfers"), "the card stays for a moment");
    assert!(try_find(cx, format!("card-prog-{id}").leak()).is_none(), "the finished transfer left the card");

    cx.executor().advance_clock(Duration::from_secs(5));
    cx.run_until_parked();
    assert!(try_find(cx, "activity-card").is_none(), "the card hides once the linger time is over");
}

/// Copies `a.txt` into a read-only folder, so transfer 0 fails; `None` when running as root.
fn failed_transfer(cx: &mut TestAppContext) -> Option<(Env, Entity<Workspace>, &mut VisualTestContext)> {
    let env = Env::new(&["a.txt"]);
    let out = env.work().join("read-only");
    std::fs::create_dir(&out).unwrap();
    std::fs::set_permissions(&out, std::fs::Permissions::from_mode(0o555)).unwrap();
    if std::fs::write(out.join("probe"), b"x").is_ok() {
        std::fs::set_permissions(&out, std::fs::Permissions::from_mode(0o755)).unwrap();
        eprintln!("skipped: running as root");
        return None;
    }
    let (ws, cx) = open(cx, &env);
    start(&ws, cx, TransferMode::Copy, vec![env.work().join("a.txt")], &out);
    settle_until(&ws, cx, "transfer 0 final", |cx| states(&ws, cx).first().is_some_and(|s| s.is_final()));
    std::fs::set_permissions(&out, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(states(&ws, cx), [TransferState::Failed]);
    Some((env, ws, cx))
}

/// Starts `count` slow copies of a 1 MB file after the transfers already queued, and waits until they run.
fn start_slow_copies(env: &Env, ws: &Entity<Workspace>, cx: &mut VisualTestContext, count: usize) {
    let source = env.work().join("big.bin");
    std::fs::write(&source, vec![7u8; 1 << 20]).unwrap();
    let first = ws.read_with(cx, |w, _| w.transfers.len());
    wayfold_core::ops::slow_test_transfers(true);
    for i in 0..count {
        let out = env.work().join(format!("slow{i}"));
        std::fs::create_dir(&out).unwrap();
        start(ws, cx, TransferMode::Copy, vec![source.clone()], &out);
    }
    wayfold_core::ops::slow_test_transfers(false);
    for ix in first..first + count {
        wait_state(ws, cx, ix, TransferState::Running);
    }
}

fn cancel_all(ws: &Entity<Workspace>, cx: &mut VisualTestContext) {
    ws.read_with(cx, |w, _| w.transfers.iter().for_each(|t| t.handle.cancel()));
    settle_until(ws, cx, "all final", |cx| states(ws, cx).iter().all(|s| s.is_final()));
}

#[gpui_kit::test]
fn rd10_live_transfers_come_before_an_old_failure_in_the_card(cx: &mut TestAppContext) {
    let Some((env, ws, cx)) = failed_transfer(cx) else { return };
    start_slow_copies(&env, &ws, cx, 3);
    let ids: Vec<String> = ws.read_with(cx, |w, _| w.transfers.iter().map(|t| t.id.clone()).collect());

    let rows: Vec<bool> = ids.iter().map(|id| try_find(cx, format!("card-prog-{id}").leak()).is_some()).collect();
    assert_eq!(rows, [false, true, true, true], "the three running transfers show, the failure is behind the more line");
    assert_eq!(label_of(cx, "activity-more").as_deref(), Some("Show 1 more transfer"));
    cancel_all(&ws, cx);
}

#[gpui_kit::test]
fn rd10_the_chip_shows_the_running_transfer_and_an_alert_for_a_failed_one(cx: &mut TestAppContext) {
    let Some((env, ws, cx)) = failed_transfer(cx) else { return };
    start_slow_copies(&env, &ws, cx, 1);
    ws.update_in(cx, |w, window, cx| w.toggle_sidebar(window, cx));
    let running = ws.read_with(cx, |w, _| w.transfers[1].id.clone());

    assert!(try_find(cx, "activity-chip").is_some(), "the footer shows the chip");
    assert!(cx.debug_bounds(format!("activity-chip-transfer-{running}").leak()).is_some(), "the chip names the running transfer");
    assert!(cx.debug_bounds("activity-chip-alert").is_some(), "the alert icon tells about the failure");
    cancel_all(&ws, cx);
}

#[gpui_kit::test]
fn rd10_a_failed_transfer_keeps_the_card_until_cleared(cx: &mut TestAppContext) {
    let Some((_env, ws, cx)) = failed_transfer(cx) else { return };

    cx.executor().advance_clock(Duration::from_secs(5));
    cx.run_until_parked();
    assert_eq!(label_of(cx, "activity-card").as_deref(), Some("1 failed"), "a failure keeps the card");

    ws.update(cx, |w, cx| {
        w.queue_open = true;
        cx.notify();
    });
    assert!(try_find(cx, "queue-clear").is_some(), "the pane shows Clear finished");
    cx.update(|window, cx| window.click("queue-clear", cx));
    cx.run_until_parked();
    assert!(try_find(cx, "activity-card").is_none(), "Clear finished hides it");
}

fn label_of(cx: &mut VisualTestContext, id: &'static str) -> Option<String> {
    try_find(cx, id).and_then(|e| e.label().map(|l| l.to_string()))
}

#[gpui_kit::test]
fn rd10_cancel_in_the_card_cancels_and_the_card_lingers_neutrally(cx: &mut TestAppContext) {
    let (_env, _out, ws, cx) = paused_transfer(cx);
    let id = ws.read_with(cx, |w, _| w.transfers[0].id.clone());
    let cancel: &'static str = format!("card-cancel-{id}").leak();
    let pause: &'static str = format!("card-pause-{id}").leak();
    assert_eq!(label_of(cx, cancel).as_deref(), Some("Cancel 2 items"), "screen readers hear which transfer");
    assert_eq!(label_of(cx, pause).as_deref(), Some("Resume 2 items"));

    cx.update(|window, cx| window.click(cancel, cx));
    wait_state(&ws, cx, 0, TransferState::Cancelled);

    assert_eq!(label_of(cx, "activity-card").as_deref(), Some("No active transfers"), "cancelled is not \"finished\"");
    cx.executor().advance_clock(Duration::from_secs(5));
    cx.run_until_parked();
    assert!(try_find(cx, "activity-card").is_none(), "the card hides once the linger time is over");
}

#[gpui_kit::test]
fn rd10_a_later_transfer_extends_the_linger_of_an_earlier_one(cx: &mut TestAppContext) {
    let (env, out, ws, cx) = paused_transfer(cx);
    ws.read_with(cx, |w, _| w.transfers[0].handle.resume());
    wait_state(&ws, cx, 0, TransferState::Completed);

    // B starts 3 s into A's linger and completes at once (no conflict in an empty folder).
    cx.executor().advance_clock(Duration::from_secs(3));
    let out_b = env.work().join("out-b");
    std::fs::create_dir(&out_b).unwrap();
    start(&ws, cx, TransferMode::Copy, vec![env.work().join("b.txt")], &out_b);
    wait_state(&ws, cx, 1, TransferState::Completed);
    assert_eq!(dir_names(&out), ["a.txt", "b.txt"]);

    cx.executor().advance_clock(Duration::from_secs(2));
    cx.run_until_parked();
    assert!(try_find(cx, "activity-card").is_some(), "A's timer ran out, but B finished only 2 s ago");

    cx.executor().advance_clock(Duration::from_secs(3));
    cx.run_until_parked();
    assert!(try_find(cx, "activity-card").is_none(), "hidden 4 s after B");
}

#[gpui_kit::test]
fn rd10_a_hidden_sidebar_shows_the_chip_and_clicking_it_shows_the_sidebar(cx: &mut TestAppContext) {
    let (_env, _out, ws, cx) = paused_transfer(cx);
    assert!(try_find(cx, "activity-chip").is_none(), "no chip while the sidebar shows the card");

    ws.update_in(cx, |w, window, cx| w.toggle_sidebar(window, cx));
    assert!(try_find(cx, "activity-card").is_none(), "the card went with the sidebar");
    let label = label_of(cx, "activity-chip").expect("the footer shows the chip");
    assert!(label.starts_with("Show activity: 1 transfer"), "{label}");

    cx.update(|window, cx| window.click("activity-chip", cx));
    settle(&ws, cx);
    assert!(!ws.read_with(cx, |w, _| w.prefs.sidebar_hidden), "the click showed the sidebar");
    assert!(try_find(cx, "activity-card").is_some() && try_find(cx, "activity-chip").is_none());
}

/// The label of the verify report of transfer `ix`, or with `line` of its problem line.
fn verify_label(ws: &Entity<Workspace>, cx: &mut VisualTestContext, ix: usize, line: Option<usize>) -> Option<String> {
    let id = ws.read_with(cx, |w, _| w.transfers[ix].id.clone());
    let element = SharedString::from(line.map_or_else(|| format!("verify-{id}"), |i| format!("verify-{id}-{i}")));
    cx.update(|window, cx| {
        window.render_frame(cx);
        window.try_find(element)
    })
    .and_then(|e| e.label().map(|l| l.to_string()))
}

#[gpui_kit::test]
fn fw24_settings_default_verifies_new_transfers_and_details_show_the_report(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    std::fs::write(env.work().join("a.txt"), b"the full content").unwrap();
    let (out, out2) = (env.work().join("out"), env.work().join("out2"));
    std::fs::create_dir(&out).unwrap();
    std::fs::create_dir(&out2).unwrap();
    let (ws, cx) = open(cx, &env);
    keys(&ws, cx, "cmd-, cmd-2");
    scroll_settings_to(cx, "settings-verify-size");
    cx.update(|window, cx| window.click("settings-verify-size", cx));
    settle(&ws, cx);
    assert_eq!(cx.read(|cx| cx.global::<Settings>().transfer_verify), Verify::Size);
    cx.update(|window, cx| window.close_dialog(cx));

    wayfold_core::ops::test_before_verify(Some(|to| std::fs::write(to, b"cut").unwrap()));
    start(&ws, cx, TransferMode::Copy, vec![env.work().join("a.txt")], &out);
    wayfold_core::ops::test_before_verify(None);
    wait_state(&ws, cx, 0, TransferState::Failed);
    start(&ws, cx, TransferMode::Copy, vec![env.work().join("a.txt")], &out2);
    wait_state(&ws, cx, 1, TransferState::Completed);
    ws.update(cx, |w, cx| {
        w.queue_open = true;
        cx.notify();
    });

    let problems = ws.read_with(cx, |w, _| w.transfers[0].verify.clone());
    assert_eq!(problems, Some(vec![VerifyProblem::Mismatch(out.join("a.txt"))]));
    assert_eq!(verify_label(&ws, cx, 0, None).as_deref(), Some("1 problem"), "the details show the report");
    let full = format!("Does not match: {}", out.join("a.txt").display());
    assert_eq!(verify_label(&ws, cx, 0, Some(0)), Some(full), "the problem line names the full path");
    assert_eq!(verify_label(&ws, cx, 1, None).as_deref(), Some("Verified"));
}

#[gpui_kit::test]
fn t290_paste_and_verify_checks_one_transfer_while_paste_keeps_the_default_off(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    std::fs::write(env.work().join("a.txt"), b"the full content").unwrap();
    let out = env.work().join("out");
    std::fs::create_dir(&out).unwrap();
    let (ws, cx) = open(cx, &env);
    assert_eq!(cx.read(|cx| cx.global::<Settings>().transfer_verify), Verify::Off);
    put_on_clipboard(&ws, cx, ClipMode::Copy, env.work().join("a.txt"));
    ws.update(cx, |w, cx| w.navigate(out.clone(), cx));

    wayfold_core::ops::test_before_verify(Some(|to| std::fs::write(to, b"cut").unwrap()));
    cx.dispatch_action(crate::app::actions::PasteAndVerify);
    settle(&ws, cx);
    wayfold_core::ops::test_before_verify(None);
    wait_state(&ws, cx, 0, TransferState::Failed);
    std::fs::remove_file(out.join("a.txt")).unwrap();

    // Retry repeats the one-off check: the retried copy is verified although the default is Off.
    let id = ws.read_with(cx, |w, _| w.transfers[0].id.clone());
    ws.update_in(cx, |w, window, cx| w.retry_transfer(&id, window, cx));
    wait_state(&ws, cx, 1, TransferState::Completed);
    assert_eq!(ws.read_with(cx, |w, _| w.transfers[1].verify.clone()), Some(vec![]), "the retry was verified");
    std::fs::remove_file(out.join("a.txt")).unwrap();

    keys(&ws, cx, "cmd-v");
    wait_state(&ws, cx, 2, TransferState::Completed);
    ws.update(cx, |w, cx| {
        w.queue_open = true;
        cx.notify();
    });

    assert_eq!(verify_label(&ws, cx, 0, None).as_deref(), Some("1 problem"), "Paste and Verify checks by size");
    assert_eq!(ws.read_with(cx, |w, _| w.transfers[2].verify.clone()), None, "plain Paste sends no verify report");
}

pub(in crate::ui_tests) fn click(ws: &Entity<Workspace>, cx: &mut VisualTestContext, id: &'static str) {
    cx.update(|window, cx| {
        window.render_frame(cx);
        window.click(SharedString::from(id), cx);
    });
    settle(ws, cx);
}

/// `work/<name>/` holds `own.txt` and `same.txt`; `out/<name>/` holds `theirs.txt` and another `same.txt`.
fn clashing_folder(env: &Env, out: &Path, name: &str) -> PathBuf {
    let (src, dst) = (env.work().join(name), out.join(name));
    for (dir, unique) in [(&src, "own.txt"), (&dst, "theirs.txt")] {
        std::fs::create_dir_all(dir).unwrap();
        std::fs::write(dir.join(unique), b"u").unwrap();
        std::fs::write(dir.join("same.txt"), dir.to_string_lossy().as_bytes()).unwrap();
    }
    src
}

#[gpui_kit::test]
fn fw28_merge_adds_the_folder_contents_and_asks_about_clashing_files(cx: &mut TestAppContext) {
    let (env, out) = conflict_env(&[]);
    let src = clashing_folder(&env, &out, "f");
    let (ws, cx) = open(cx, &env);
    start(&ws, cx, TransferMode::Copy, vec![src], &out);
    wait_state(&ws, cx, 0, TransferState::WaitingConflict);
    assert!(try_find(cx, "merge").is_some(), "a folder-on-folder conflict offers Merge");

    click(&ws, cx, "merge");
    settle_until(&ws, cx, "the inner file conflict", |cx| try_find(cx, "keep").is_some());
    assert!(try_find(cx, "merge").is_none(), "a file conflict offers no Merge");
    click(&ws, cx, "keep");
    wait_state(&ws, cx, 0, TransferState::Completed);

    assert_eq!(dir_names(&out.join("f")), ["own.txt", "same 2.txt", "same.txt", "theirs.txt"]);
    assert_eq!(std::fs::read(out.join("f/same.txt")).unwrap(), out.join("f").to_string_lossy().as_bytes(), "existing file kept");
}

#[gpui_kit::test]
fn fw28_merge_applied_to_remaining_merges_the_next_folder_without_asking(cx: &mut TestAppContext) {
    let (env, out) = conflict_env(&[]);
    let (f, g) = (clashing_folder(&env, &out, "f"), clashing_folder(&env, &out, "g"));
    std::fs::remove_file(f.join("same.txt")).unwrap();
    std::fs::remove_file(g.join("same.txt")).unwrap();
    let (ws, cx) = open(cx, &env);
    start(&ws, cx, TransferMode::Copy, vec![f, g], &out);
    wait_state(&ws, cx, 0, TransferState::WaitingConflict);

    click(&ws, cx, "apply-all");
    click(&ws, cx, "merge");
    wait_state(&ws, cx, 0, TransferState::Completed);

    assert!(!dialog_open(cx), "the second folder conflict was not asked");
    for name in ["f", "g"] {
        assert_eq!(dir_names(&out.join(name)), ["own.txt", "same.txt", "theirs.txt"]);
    }
}

#[gpui_kit::test]
fn nw104_escape_skips_the_conflict_and_return_chooses_nothing(cx: &mut TestAppContext) {
    let (env, out) = conflict_env(&["a.txt"]);
    let (ws, cx) = open(cx, &env);
    start(&ws, cx, TransferMode::Copy, vec![env.work().join("a.txt")], &out);
    wait_state(&ws, cx, 0, TransferState::WaitingConflict);

    keys(&ws, cx, "enter");
    assert!(dialog_open(cx), "Return chooses nothing");
    assert_eq!(states(&ws, cx), [TransferState::WaitingConflict]);

    keys(&ws, cx, "escape");
    wait_state(&ws, cx, 0, TransferState::Completed);
    assert!(!dialog_open(cx));
    assert_eq!(dir_names(&out), ["a.txt"], "skipped, not kept as a copy");
    assert_eq!(std::fs::read(out.join("a.txt")).unwrap(), b"existing", "skipped, not replaced");
}

#[gpui_kit::test]
fn nw104_escape_skips_only_the_current_item_even_with_apply_to_remaining_checked(cx: &mut TestAppContext) {
    let (env, out) = conflict_env(&["a.txt", "b.txt"]);
    std::fs::write(out.join("b.txt"), b"existing").unwrap();
    let (ws, cx) = open(cx, &env);
    start(&ws, cx, TransferMode::Copy, vec![env.work().join("a.txt"), env.work().join("b.txt")], &out);
    wait_state(&ws, cx, 0, TransferState::WaitingConflict);

    click(&ws, cx, "apply-all");
    keys(&ws, cx, "escape");
    settle_until(&ws, cx, "the second conflict asks", |cx| dialog_open(cx) && states(&ws, cx) == [TransferState::WaitingConflict]);
    assert_eq!(std::fs::read(out.join("a.txt")).unwrap(), b"existing");

    keys(&ws, cx, "escape");
    wait_state(&ws, cx, 0, TransferState::Completed);
    assert_eq!(dir_names(&out), ["a.txt", "b.txt"]);
    assert_eq!(std::fs::read(out.join("b.txt")).unwrap(), b"existing");
}

#[gpui_kit::test]
fn fw28_a_link_to_a_folder_offers_no_merge(cx: &mut TestAppContext) {
    let (env, out) = conflict_env(&[]);
    let src = clashing_folder(&env, &out, "f");
    let elsewhere = env.work().join("elsewhere");
    std::fs::create_dir(&elsewhere).unwrap();
    std::fs::remove_dir_all(out.join("f")).unwrap();
    std::os::unix::fs::symlink(&elsewhere, out.join("f")).unwrap();
    let (ws, cx) = open(cx, &env);
    start(&ws, cx, TransferMode::Copy, vec![src], &out);
    wait_state(&ws, cx, 0, TransferState::WaitingConflict);
    assert!(try_find(cx, "skip").is_some(), "the conflict dialog is open");
    assert!(try_find(cx, "merge").is_none(), "a link to a folder is not merged into");

    click(&ws, cx, "skip");
    wait_state(&ws, cx, 0, TransferState::Completed);
    assert!(dir_names(&elsewhere).is_empty(), "nothing was written through the link");
}
