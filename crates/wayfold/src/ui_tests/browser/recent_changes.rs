//! NW-37 (T-364 R1): "Changed recently" marks from modification times, measured against `TEST_NOW`.

use super::harness::{Env, keys, open, scroll_settings_to, set_ui_size, settle};
use crate::app::settings_model::{RecentChanges, Settings, UiSize};
use crate::ui::browser::recent_changes::TEST_NOW;
use crate::ui::shell::theme::palette;
use crate::ui::shell::workspace::Workspace;
use crate::ui_tests::settings::tabs::saved_settings_match;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{Entity, Hsla, SharedString, TestAppContext, VisualTestContext};
use std::cell::Cell;
use std::path::Path;
use std::rc::Rc;
use std::time::{Duration, SystemTime};
use wayfold_core::changes::{ChangeKind, WindowId};

const MINUTE: Duration = Duration::from_secs(60);
/// Name and age in seconds; older.txt leaves the 15 min window 10 s after `now`.
const FILES: [(&str, u32); 4] = [("fresh.txt", 120), ("older.txt", 890), ("old.txt", 1200), ("ancient.txt", 7200)];

/// Stamps each of `FILES` its age before `now` and freezes the marks' clock at `now`.
fn stamped_env(now: SystemTime) -> Env {
    let env = Env::new(&FILES.map(|(name, _)| name));
    for (name, age) in FILES {
        let file = std::fs::File::options().write(true).open(env.work().join(name)).unwrap();
        file.set_modified(now - Duration::from_secs(age.into())).unwrap();
    }
    TEST_NOW.set(Some(now));
    env
}

/// The names whose row draws the history mark, in `FILES` order.
fn marked(cx: &mut VisualTestContext, dir: &Path) -> Vec<&'static str> {
    cx.update(|window, cx| {
        window.render_frame(cx);
        FILES
            .iter()
            .map(|(name, _)| *name)
            .filter(|name| window.try_find(SharedString::from(format!("recent-mark-{}", dir.join(name).display()))).is_some())
            .collect()
    })
}

fn shown_label(cx: &mut VisualTestContext, path: &Path) -> String {
    cx.update(|window, cx| {
        window.render_frame(cx);
        window.try_find(SharedString::from(path.to_string_lossy().into_owned())).and_then(|row| row.label().map(str::to_owned)).unwrap()
    })
}

fn set_window(ws: &Entity<Workspace>, cx: &mut VisualTestContext, recent: RecentChanges) {
    cx.update(|_, cx| Settings::update(cx, |s| s.recent_changes = recent));
    settle(ws, cx);
}

/// Whether one recheck at `at` asks for a re-render. Called directly: the volume poll also notifies the
/// Workspace (free space changes), so counting across ticks would be flaky.
fn recheck_notifies(ws: &Entity<Workspace>, cx: &mut VisualTestContext, at: SystemTime) -> bool {
    TEST_NOW.set(Some(at));
    let notified = Rc::new(Cell::new(false));
    let flag = notified.clone();
    let _subscription = cx.update(|_, cx| cx.observe(ws, move |_, _| flag.set(true)));
    ws.update(cx, |w, cx| w.recheck_recent_marks(cx));
    notified.get()
}

#[gpui_kit::test]
fn nw37_rows_changed_within_the_window_are_marked_in_every_view_and_off_marks_none(cx: &mut TestAppContext) {
    let now = SystemTime::now();
    let env = stamped_env(now);
    let (ws, cx) = open(cx, &env);
    let work = env.work();

    for view in ["cmd-1", "cmd-2", "cmd-3"] {
        keys(&ws, cx, view);
        assert_eq!(marked(cx, &work), ["fresh.txt", "older.txt"], "{view}: the default window is 15 min");
    }
    // The Columns row is the one whose drawn label tests can read.
    assert!(shown_label(cx, &work.join("fresh.txt")).ends_with(", changed recently"));
    assert!(!shown_label(cx, &work.join("old.txt")).contains("changed recently"));

    set_window(&ws, cx, RecentChanges::Min5);
    assert_eq!(marked(cx, &work), ["fresh.txt"]);
    set_window(&ws, cx, RecentChanges::Min60);
    assert_eq!(marked(cx, &work), ["fresh.txt", "older.txt", "old.txt"]);

    keys(&ws, cx, "cmd-, cmd-2");
    scroll_settings_to(cx, "settings-recent-off");
    cx.update(|window, cx| window.click("settings-recent-off", cx));
    saved_settings_match(&ws, cx, |s| s.recent_changes == RecentChanges::Off);
    keys(&ws, cx, "escape");
    assert_eq!(marked(cx, &work), Vec::<&str>::new(), "Off");
    assert!(!shown_label(cx, &work.join("fresh.txt")).contains("changed recently"));
}

/// T-378: the 4 h window, picked in Settings, marks a file changed two hours ago that 1 h leaves out.
#[gpui_kit::test]
fn t378_the_four_hour_window_marks_changes_of_the_last_hours(cx: &mut TestAppContext) {
    let now = SystemTime::now();
    let env = stamped_env(now);
    let (ws, cx) = open(cx, &env);
    let work = env.work();
    set_window(&ws, cx, RecentChanges::Min60);
    assert_eq!(marked(cx, &work), ["fresh.txt", "older.txt", "old.txt"]);

    keys(&ws, cx, "cmd-, cmd-2");
    set_ui_size(cx, UiSize::Large);
    scroll_settings_to(cx, "settings-recent-4h");
    let last = cx.update(|window, _| window.find("settings-recent-24h").bounds());
    let body = cx.debug_bounds("settings-body").expect("Settings body is drawn");
    assert!(last.right() <= body.right(), "the six segments fit the Settings width at Large: {last:?} in {body:?}");
    cx.update(|window, cx| window.click("settings-recent-4h", cx));
    saved_settings_match(&ws, cx, |s| s.recent_changes == RecentChanges::Hour4);
    keys(&ws, cx, "escape");
    assert_eq!(marked(cx, &work), ["fresh.txt", "older.txt", "old.txt", "ancient.txt"], "2 h old is within 4 h");
}

#[gpui_kit::test]
fn nw37_a_recheck_re_renders_only_when_a_mark_expired_and_runs_on_the_poll_tick(cx: &mut TestAppContext) {
    let now = SystemTime::now();
    let env = stamped_env(now);
    let (ws, cx) = open(cx, &env);

    assert!(!recheck_notifies(&ws, cx, now + Duration::from_secs(20)), "older.txt left the window, but rechecks are 30 s apart");
    assert!(recheck_notifies(&ws, cx, now + 2 * MINUTE), "the expired mark re-renders");
    assert_eq!(marked(cx, &env.work()), ["fresh.txt"]);
    assert!(!recheck_notifies(&ws, cx, now + 3 * MINUTE), "past the gap, but no mark came or went");

    set_window(&ws, cx, RecentChanges::Off);
    assert!(!recheck_notifies(&ws, cx, now + 30 * MINUTE), "Off: fresh.txt expiring re-renders nothing");

    // The folder poll's tick drives the recheck; no timer of its own.
    let later = now + 31 * MINUTE;
    TEST_NOW.set(Some(later));
    cx.executor().advance_clock(Duration::from_secs(3));
    settle(&ws, cx);
    assert_eq!(ws.read_with(cx, |w, _| w.recent_checked), later);
}

/// T364-D3: a row with the agent robot drops the recent mark (the robot implies it); other recent rows keep it.
#[gpui_kit::test]
fn a_row_with_the_agent_marker_shows_no_recent_mark(cx: &mut TestAppContext) {
    let now = SystemTime::now();
    let env = stamped_env(now);
    let (ws, cx) = open(cx, &env);
    let work = env.work();
    ws.update(cx, |w, cx| {
        w.agent_watch.log.record(work.join("fresh.txt"), now, ChangeKind::Changed, WindowId(0));
        cx.notify();
    });
    settle(&ws, cx);

    for view in ["cmd-1", "cmd-2", "cmd-3"] {
        keys(&ws, cx, view);
        assert_eq!(marked(cx, &work), ["older.txt"], "{view}");
        let robot = cx.update(|window, _| window.try_find(SharedString::from(format!("agent-mark-{}", work.join("fresh.txt").display()))));
        assert!(robot.is_some(), "{view}: the robot shows instead");
    }
}

/// T364-D1: a selected recent row's Modified time takes the normal text colour, not the accent, so it keeps
/// contrast on the selection background.
#[gpui_kit::test]
fn a_selected_recent_row_shows_its_modified_time_in_the_text_colour(cx: &mut TestAppContext) {
    let env = stamped_env(SystemTime::now());
    let (ws, cx) = open(cx, &env);
    keys(&ws, cx, "cmd-2");
    let fresh = env.work().join("fresh.txt");
    ws.update(cx, |w, cx| {
        w.tab_mut().select_only(&fresh);
        cx.notify();
    });
    cx.update(|window, cx| window.render_frame(cx));

    let p = cx.read(palette);
    let mut modified_in = |color: Hsla| cx.debug_bounds(format!("list-modified-fresh.txt-{color:?}").leak()).is_some();
    assert!(modified_in(p.text), "the selected recent row's time is in the text colour");
    assert!(!modified_in(p.accent), "not in the accent");
}
