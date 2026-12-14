//! FW-05 "Calculate all sizes": the per-folder toggle sizes every subfolder, stops on toggle off or
//! navigation, and is remembered per folder across starts.

use super::harness::{Env, keys, open, redraws_over_frames, settle, settle_until};
use crate::app::actions::{ToggleAllSizes, ToggleSplit};
use crate::ui::browser::LABEL_CALCULATING;
use crate::ui::fileops::{SizeState, test_size_hold};
use crate::ui::shell::workspace::{Prefs, Workspace};
use gpui_kit::base::test_support::texts;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{Bounds, Entity, Pixels, SharedString, TestAppContext, VisualTestContext};
use std::path::PathBuf;
use wayfold_core::fs::format_size;
use wayfold_core::store::storage;

const DIRS: [&str; 3] = ["d1", "d2", "d3"];

/// `work/` with a file and three subfolders holding 1, 2 and 3 one-byte files; `d1/inner` is one level deeper.
fn env() -> Env {
    let env = Env::new(&["a.txt"]);
    for (n, d) in DIRS.iter().enumerate() {
        let dir = env.work().join(d);
        std::fs::create_dir(&dir).unwrap();
        for i in 0..=n {
            std::fs::write(dir.join(format!("f{i}")), b"x").unwrap();
        }
    }
    std::fs::create_dir(env.work().join("d1/inner")).unwrap();
    env
}

fn subfolders(env: &Env) -> Vec<PathBuf> {
    DIRS.iter().map(|d| env.work().join(d)).collect()
}

fn size(ws: &Entity<Workspace>, cx: &mut VisualTestContext, path: &PathBuf) -> Option<SizeState> {
    ws.read_with(cx, |w, _| w.folder_sizes.get(path).cloned())
}

fn done_bytes(ws: &Entity<Workspace>, cx: &mut VisualTestContext, path: &PathBuf) -> Option<u64> {
    match size(ws, cx, path) {
        Some(SizeState::Done(t)) => Some(t.bytes),
        _ => None,
    }
}

fn wait_all_done(ws: &Entity<Workspace>, cx: &mut VisualTestContext, env: &Env) {
    let dirs = subfolders(env);
    settle_until(ws, cx, "all subfolders sized", |cx| dirs.iter().all(|d| done_bytes(ws, cx, d).is_some()));
    let bytes: Vec<_> = dirs.iter().map(|d| done_bytes(ws, cx, d)).collect();
    assert_eq!(bytes, [Some(1), Some(2), Some(3)]);
}

/// Lets late worker results arrive; nothing may have been sized.
fn assert_none_sized(ws: &Entity<Workspace>, cx: &mut VisualTestContext, env: &Env) {
    for _ in 0..20 {
        std::thread::sleep(std::time::Duration::from_millis(5));
        settle(ws, cx);
    }
    for d in subfolders(env) {
        assert!(size(ws, cx, &d).is_none(), "{} was sized", d.display());
    }
}

#[gpui_kit::test]
fn fw05_toggle_on_sizes_every_subfolder_and_is_remembered_per_folder(cx: &mut TestAppContext) {
    let env = env();
    let (ws, cx) = open(cx, &env);
    assert!(subfolders(&env).iter().all(|d| size(&ws, cx, d).is_none()), "nothing is sized before the toggle");

    cx.dispatch_action(ToggleAllSizes);
    wait_all_done(&ws, cx, &env);
    assert!(ws.read_with(cx, |w, _| w.all_sizes_on(&env.work())));
    let work = env.work();
    settle_until(&ws, cx, "prefs saved", |_| storage::load::<Prefs>("prefs").folder_views.iter().any(|f| f.path == work && f.all_sizes));

    // Per folder: inside d1 the toggle is off, so its subfolder stays unsized.
    let d1 = env.work().join("d1");
    ws.update(cx, |w, cx| w.navigate(d1.clone(), cx));
    settle(&ws, cx);
    assert!(!ws.read_with(cx, |w, _| w.all_sizes_on(&d1)));
    assert!(size(&ws, cx, &d1.join("inner")).is_none());

    // The next start sizes the folder again without a toggle.
    let (reopened, cx) = open(cx, &env);
    wait_all_done(&reopened, cx, &env);
}

#[gpui_kit::test]
fn fw05_toggle_off_and_navigating_away_cancel_the_jobs(cx: &mut TestAppContext) {
    let env = env();
    let (ws, cx) = open(cx, &env);

    // Off before any job ran: the queue is dropped, nothing gets sized.
    ws.update(cx, |w, cx| {
        w.toggle_all_sizes(cx);
        w.toggle_all_sizes(cx);
    });
    assert!(ws.read_with(cx, |w, _| w.all_sizes.is_none() && !w.all_sizes_on(&env.work())));
    assert_none_sized(&ws, cx, &env);

    // On, then navigating away at once: the jobs stop; coming back resumes them.
    let home = env.root.join("home");
    ws.update(cx, |w, cx| {
        w.toggle_all_sizes(cx);
        w.navigate(home, cx);
    });
    assert!(ws.read_with(cx, |w, _| w.all_sizes.is_none()));
    assert_none_sized(&ws, cx, &env);
    let work = env.work();
    ws.update(cx, |w, cx| w.navigate(work, cx));
    wait_all_done(&ws, cx, &env);
}

/// Subfolders whose size is being calculated.
fn calculating(ws: &Entity<Workspace>, cx: &mut VisualTestContext, env: &Env) -> Vec<PathBuf> {
    subfolders(env).into_iter().filter(|d| matches!(size(ws, cx, d), Some(SizeState::Calculating(_)))).collect()
}

/// Turns the toggle on with workers held: both lanes run a job, the third folder waits.
fn start_held_jobs(ws: &Entity<Workspace>, cx: &mut VisualTestContext, env: &Env) {
    ws.update(cx, |w, cx| {
        w.folder_sizes.clear();
        w.toggle_all_sizes(cx);
    });
    settle_until(ws, cx, "two jobs running", |cx| calculating(ws, cx, env).len() == 2);
}

#[gpui_kit::test]
fn fw05_stopping_running_jobs_cancels_their_workers(cx: &mut TestAppContext) {
    let env = env();
    let (ws, cx) = open(cx, &env);

    // Off while two jobs run: both workers stop and no folder stays "calculating…".
    let hold = test_size_hold::hold();
    start_held_jobs(&ws, cx, &env);
    ws.update(cx, |w, cx| w.toggle_all_sizes(cx));
    settle_until(&ws, cx, "workers cancelled", |_| test_size_hold::cancelled() == 2);
    assert!(calculating(&ws, cx, &env).is_empty());

    // Get Info on a folder being sized keeps its own job when the toggle goes off.
    start_held_jobs(&ws, cx, &env);
    let asked = calculating(&ws, cx, &env)[0].clone();
    ws.update(cx, |w, cx| {
        w.compute_size(asked.clone(), cx);
        w.toggle_all_sizes(cx);
    });
    settle_until(&ws, cx, "lane workers cancelled", |_| test_size_hold::cancelled() == 4);
    assert_eq!(calculating(&ws, cx, &env), std::slice::from_ref(&asked));
    drop(hold);
    settle_until(&ws, cx, "Get Info done", |cx| done_bytes(&ws, cx, &asked).is_some());

    // Switching to a pane in another folder stops the jobs; switching back restarts them.
    let _hold = test_size_hold::hold();
    cx.dispatch_action(ToggleSplit);
    let home = env.root.join("home");
    ws.update(cx, |w, cx| w.navigate(home, cx));
    settle(&ws, cx);
    ws.update_in(cx, |w, window, cx| w.activate_pane(0, window, cx));
    start_held_jobs(&ws, cx, &env);
    ws.update_in(cx, |w, window, cx| w.activate_pane(1, window, cx));
    assert!(ws.read_with(cx, |w, _| w.all_sizes.is_none()));
    settle_until(&ws, cx, "workers cancelled on pane switch", |_| test_size_hold::cancelled() == 2);
    ws.update_in(cx, |w, window, cx| w.activate_pane(0, window, cx));
    assert!(ws.read_with(cx, |w, _| w.all_sizes.is_some()));
}

/// T-379: a folder being sized shows a labelled spinner with the bytes so far in its size cell; it goes when done.
/// The spinner turns in the scene: it never asks the Workspace to re-render on each frame.
#[gpui_kit::test]
fn t379_the_size_cell_shows_a_spinner_while_the_folder_is_counted(cx: &mut TestAppContext) {
    let env = env();
    let (ws, cx) = open(cx, &env);
    keys(&ws, cx, "cmd-2");
    let d1 = env.work().join("d1");
    let spinner = SharedString::from(format!("size-spinner-{}", d1.display()));
    let spinner_label = |cx: &mut VisualTestContext| {
        cx.update(|window, cx| {
            window.render_frame(cx);
            window.try_find(spinner.clone()).map(|e| e.label().map(str::to_owned))
        })
    };

    let hold = test_size_hold::hold();
    ws.update(cx, |w, cx| w.compute_size(d1.clone(), cx));
    settle_until(&ws, cx, "d1 counting", |cx| matches!(size(&ws, cx, &d1), Some(SizeState::Calculating(_))));
    assert_eq!(spinner_label(cx), Some(Some(LABEL_CALCULATING.to_owned())));
    let Some(SizeState::Calculating(so_far)) = size(&ws, cx, &d1) else { unreachable!() };
    let beside_spinner = cx.update(|window, _| {
        let spin = window.find(spinner.clone()).bounds();
        let in_row = |b: Bounds<Pixels>| b.left() >= spin.right() && spin.top() <= b.center().y && b.center().y <= spin.bottom();
        texts(window).iter().filter(|t| in_row(t.bounds())).map(|t| t.text().to_owned()).collect::<Vec<_>>()
    });
    assert!(beside_spinner.contains(&format_size(so_far.bytes)), "the bytes so far show beside the spinner: {beside_spinner:?}");
    redraws_over_frames(&ws, cx, 2);
    assert_eq!(redraws_over_frames(&ws, cx, 10), 0, "the spinner turns without re-rendering the Workspace");

    drop(hold);
    settle_until(&ws, cx, "d1 sized", |cx| done_bytes(&ws, cx, &d1).is_some());
    assert_eq!(spinner_label(cx), None, "the size replaces the spinner");
}
