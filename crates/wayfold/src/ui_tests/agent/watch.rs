//! NW-39/40 (T-364): agent windows from the terminal's agent tracker and the recursive watch of the agent's
//! folder that feeds the change log. The agent is fed to the tracker (`feed_agent`), never a real one; the
//! watch runs on real FSEvents in a temp folder.

use super::harness::{Env, keys, open, settle, settle_until};
use crate::app::actions::{BatchRename, DuplicateItems, EditPermissions};
use crate::app::settings_model::Settings;
use crate::terminal_view::TerminalPanel;
use crate::ui::agent::watch::{DEBOUNCE, RawChange};
use crate::ui::fileops::batch_rename::BatchRenameView;
use crate::ui::fileops::permissions::{PermissionsView, Stage};
use crate::ui::shell::workspace::Workspace;
use crate::ui_tests::terminal::{close_terminal, open_terminal};
use crate::ui_tests::tools::duplicates::{click, disk_usage, twins, wait_done};
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{Entity, SharedString, VisualTestContext};
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};
use wayfold_core::archive::{self, ArchiveFormat};
use wayfold_core::changes::{AgentSession, AgentWindow, ChangeKind, GRACE};
use wayfold_core::fs::{Mount, use_fixed_mounts};
use wayfold_core::ops::TransferState;
use wayfold_core::ops::journal::TEMP_PREFIX;
use wayfold_core::pool::CancelToken;
use wayfold_core::terminal::{AgentStatus, ForegroundProcess, ProgramState};

fn claude_in(cwd: &Path) -> Option<ForegroundProcess> {
    Some(ForegroundProcess { pid: 4242, name: "claude".into(), cwd: Some(cwd.to_path_buf()) })
}

fn status(state: ProgramState) -> AgentStatus {
    AgentStatus { state, app: Some("claude-code".into()), kind: None, id: None, progress: None, title: None, msg: None }
}

fn feed(panel: &Entity<TerminalPanel>, cx: &mut VisualTestContext, fg: Option<ForegroundProcess>, statuses: Vec<AgentStatus>) {
    panel.update(cx, |p, cx| p.feed_agent(0, fg, statuses, cx));
    cx.run_until_parked();
}

fn windows(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> Vec<AgentWindow> {
    ws.read_with(cx, |w, _| w.agent_watch.windows.all().to_vec())
}

fn watchers(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> usize {
    ws.read_with(cx, |w, _| w.agent_watch.watcher_count())
}

fn wait_for_watchers(ws: &Entity<Workspace>, cx: &mut VisualTestContext, count: usize) {
    settle_until(ws, cx, &format!("{count} agent watcher(s)"), |cx| watchers(ws, cx) == count);
}

fn logged(ws: &Entity<Workspace>, cx: &mut VisualTestContext, path: &Path) -> Option<ChangeKind> {
    ws.read_with(cx, |w, _| w.agent_watch.log.get(path).map(|c| c.kind))
}

/// Every logged path of every window, sorted.
fn all_logged(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> Vec<PathBuf> {
    ws.read_with(cx, |w, _| {
        let watch = &w.agent_watch;
        let mut paths: Vec<_> =
            watch.windows.all().iter().flat_map(|win| watch.log.changes_of(win.id)).map(|(p, _)| p.to_path_buf()).collect();
        paths.sort();
        paths
    })
}

/// Writes `after.txt` in `folder` and waits until it is logged: FSEvents keeps order, so every earlier
/// event was judged by then.
fn all_logged_after_a_later_change(ws: &Entity<Workspace>, cx: &mut VisualTestContext, folder: &Path) -> Vec<PathBuf> {
    let after = folder.join("after.txt");
    std::fs::write(&after, b"x").unwrap();
    wait_logged(ws, cx, &after);
    all_logged(ws, cx).into_iter().filter(|p| *p != after).collect()
}

/// Lets the debounce timer run (test clock) until `path` is logged, max 5 s of real time for FSEvents.
fn wait_logged(ws: &Entity<Workspace>, cx: &mut VisualTestContext, path: &Path) -> ChangeKind {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        cx.executor().advance_clock(DEBOUNCE);
        cx.run_until_parked();
        if let Some(kind) = logged(ws, cx, path) {
            return kind;
        }
        assert!(Instant::now() < deadline, "{} was not logged within 5 s", path.display());
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// An agent working in `env.work()/proj` (made if missing) with its watcher running; the browser stays on `env.work()`.
fn agent_working<'a>(
    cx: &'a mut gpui_kit::TestAppContext,
    env: &Env,
) -> (Entity<Workspace>, Entity<TerminalPanel>, &'a mut VisualTestContext) {
    let proj = env.work().join("proj");
    std::fs::create_dir_all(&proj).unwrap();
    agent_in(cx, env, &proj)
}

/// An agent working in `folder` with its watcher running; the browser shows `env.work()` and has the focus.
fn agent_in<'a>(
    cx: &'a mut gpui_kit::TestAppContext,
    env: &Env,
    folder: &Path,
) -> (Entity<Workspace>, Entity<TerminalPanel>, &'a mut VisualTestContext) {
    let (ws, panel, cx) = open_terminal(cx, env, "Independent");
    cx.update(|_, cx| cx.global_mut::<Settings>().open_agent_folder = false);
    feed(&panel, cx, claude_in(folder), vec![status(ProgramState::Working)]);
    wait_for_watchers(&ws, cx, 1);
    ws.update_in(cx, |w, window, cx| w.focus_browser(window, cx));
    (ws, panel, cx)
}

#[gpui_kit::test]
fn nw39_an_agent_start_opens_a_window_and_finished_closes_it_with_its_watcher_after_grace(cx: &mut gpui_kit::TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let (ws, panel, cx) = open_terminal(cx, &env, "Independent");
    cx.update(|_, cx| cx.global_mut::<Settings>().open_agent_folder = false);

    feed(&panel, cx, claude_in(&env.work()), vec![]);
    let opened = windows(&ws, cx);
    assert_eq!(opened.len(), 1, "running without a status yet counts as active");
    assert_eq!((opened[0].agent, opened[0].cwd.as_path(), opened[0].active_until), ("Claude Code", env.work().as_path(), None));
    wait_for_watchers(&ws, cx, 1);

    feed(&panel, cx, claude_in(&env.work()), vec![status(ProgramState::Working)]);
    feed(&panel, cx, claude_in(&env.work()), vec![status(ProgramState::Blocked)]);
    assert_eq!(windows(&ws, cx).len(), 1, "working and waiting stay in the same window");

    feed(&panel, cx, claude_in(&env.work()), vec![status(ProgramState::Done)]);
    assert!(windows(&ws, cx)[0].active_until.is_some(), "finished closes the window");
    assert_eq!(watchers(&ws, cx), 1, "its changes still count for the grace");
    cx.executor().advance_clock(GRACE);
    cx.run_until_parked();
    assert_eq!(watchers(&ws, cx), 0, "the watcher goes after the grace");

    feed(&panel, cx, claude_in(&env.work()), vec![status(ProgramState::Working)]);
    assert_eq!(windows(&ws, cx).len(), 2, "the next turn opens a new window");
    wait_for_watchers(&ws, cx, 1);
    close_terminal(&panel, cx);
    assert!(windows(&ws, cx).iter().all(|w| w.active_until.is_some()), "a closed session closes its window");
    cx.executor().advance_clock(GRACE);
    cx.run_until_parked();
    assert_eq!(watchers(&ws, cx), 0, "no watcher outlives its session");
}

#[gpui_kit::test]
fn nw39_no_window_comes_from_an_osc_text_nor_for_the_root_or_home_folder(cx: &mut gpui_kit::TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let (ws, panel, cx) = open_terminal(cx, &env, "Independent");
    cx.update(|_, cx| cx.global_mut::<Settings>().open_agent_folder = false);
    let hostile = AgentStatus {
        title: Some("/etc".into()),
        msg: Some(format!("cwd={}", env.root.join("home").display())),
        ..status(ProgramState::Working)
    };

    let shell = Some(ForegroundProcess { pid: 4241, name: "zsh".into(), cwd: Some(env.work()) });
    feed(&panel, cx, shell, vec![hostile.clone()]);
    assert!(windows(&ws, cx).is_empty(), "a status without an agent in front opens nothing");

    feed(&panel, cx, claude_in(Path::new("/")), vec![hostile.clone()]);
    feed(&panel, cx, Some(ForegroundProcess { pid: 4243, name: "claude".into(), cwd: Some(env.root.join("home")) }), vec![]);
    assert!(windows(&ws, cx).is_empty(), "the root and the home folder are refused");

    feed(&panel, cx, Some(ForegroundProcess { pid: 4244, name: "claude".into(), cwd: Some(env.work()) }), vec![hostile]);
    let opened = windows(&ws, cx);
    assert_eq!(opened.iter().map(|w| w.cwd.clone()).collect::<Vec<_>>(), [env.work()], "the folder is the process's");
    close_terminal(&panel, cx);
}

#[gpui_kit::test]
fn nw40_a_change_inside_the_agent_folder_is_logged_but_not_one_outside_or_below_an_ignored_folder(cx: &mut gpui_kit::TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let (ws, panel, cx) = agent_working(cx, &env);
    let proj = env.work().join("proj");
    std::fs::create_dir_all(proj.join("node_modules/x")).unwrap();
    std::fs::write(proj.join("node_modules/x/index.js"), b"x").unwrap();
    std::fs::write(env.work().join("outside.txt"), b"x").unwrap();
    std::fs::create_dir(proj.join("src")).unwrap();
    std::fs::write(proj.join("src/main.rs"), b"x").unwrap();

    assert_eq!(wait_logged(&ws, cx, &proj.join("src/main.rs")), ChangeKind::New);
    assert_eq!(logged(&ws, cx, &proj.join("node_modules/x/index.js")), None, "ignored folder");
    assert_eq!(logged(&ws, cx, &proj.join("node_modules")), None, "nor the ignored folder itself");
    assert_eq!(logged(&ws, cx, &env.work().join("outside.txt")), None, "outside the agent's folder");

    feed(&panel, cx, claude_in(&proj), vec![status(ProgramState::Idle)]);
    cx.executor().advance_clock(GRACE);
    cx.run_until_parked();
    assert_eq!(watchers(&ws, cx), 0, "ready closes the window; its watcher goes after the grace");
    close_terminal(&panel, cx);
}

#[gpui_kit::test]
fn nw40_sticky_flags_keep_a_deleted_file_removed_and_an_old_file_changed(cx: &mut gpui_kit::TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let proj = env.work().join("proj");
    std::fs::create_dir(&proj).unwrap();
    // Both exist before the agent's window opens.
    let (old, deleted) = (proj.join("old.rs"), proj.join("deleted.rs"));
    std::fs::write(&old, b"x").unwrap();
    std::fs::write(&deleted, b"x").unwrap();
    let (ws, panel, cx) = agent_working(cx, &env);
    std::fs::remove_file(&deleted).unwrap();

    // FSEvents merges flags: a created flag may stem from an earlier change of the same path.
    let send = ws.read_with(cx, |w, _| w.agent_watch.sender());
    send.try_send(RawChange { path: old.clone(), created: true, removed: false }).unwrap();
    send.try_send(RawChange { path: deleted.clone(), created: true, removed: true }).unwrap();
    assert_eq!(wait_logged(&ws, cx, &old), ChangeKind::Changed, "born before the window: not new");
    assert_eq!(wait_logged(&ws, cx, &deleted), ChangeKind::Removed, "an existing file deleted while the agent ran");
    close_terminal(&panel, cx);
}

#[gpui_kit::test]
fn nw40_wayfolds_own_trash_in_the_agent_folder_is_not_logged_even_spelled_through_var(cx: &mut gpui_kit::TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let proj = env.work().join("proj");
    std::fs::create_dir(&proj).unwrap();
    std::fs::write(proj.join("mine.txt"), b"x").unwrap();
    let (ws, panel, cx) = agent_working(cx, &env);
    // The browser shows the folder as `/var/…`; the agent's process and FSEvents say `/private/var/…`.
    let shown = Path::new("/").join(proj.strip_prefix("/private").expect("temp dir below /private"));
    ws.update(cx, |w, cx| w.navigate(shown.clone(), cx));
    settle_until(&ws, cx, "the /var spelling watched", |cx| ws.read_with(cx, |w, _| w.watched.contains(&shown)));

    ws.update_in(cx, |w, window, cx| {
        w.tab_mut().select_only(&shown.join("mine.txt"));
        w.focus_browser(window, cx);
    });
    keys(&ws, cx, "cmd-backspace");
    settle_until(&ws, cx, "mine.txt trashed", |_| !proj.join("mine.txt").exists());
    // A fresh file's real move-out carries a sticky created flag and counts as a temporary file; an unlink
    // always counts, so one is fed to see that only the own-operation rule keeps it out.
    let send = ws.read_with(cx, |w, _| w.agent_watch.sender());
    send.try_send(RawChange { path: proj.join("mine.txt"), created: false, removed: true }).unwrap();
    // Events arrive in order: once the agent's later file is logged, the trash's event was judged.
    std::fs::write(proj.join("agent.txt"), b"x").unwrap();
    assert_eq!(wait_logged(&ws, cx, &proj.join("agent.txt")), ChangeKind::New);
    assert_eq!(logged(&ws, cx, &proj.join("mine.txt")), None, "WayFold's own trash");
    close_terminal(&panel, cx);
}

#[gpui_kit::test]
fn nw40_turning_tracking_off_stops_every_watcher_and_on_again_picks_up_the_running_agent(cx: &mut gpui_kit::TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let (ws, panel, cx) = agent_working(cx, &env);

    cx.update(|_, cx| Settings::update(cx, |s| s.track_agent_changes = false));
    settle(&ws, cx);
    assert_eq!(watchers(&ws, cx), 0, "off stops at once");
    assert!(windows(&ws, cx).iter().all(|w| w.active_until.is_some()));

    let proj = env.work().join("proj");
    feed(&panel, cx, claude_in(&proj), vec![status(ProgramState::Idle)]);
    feed(&panel, cx, claude_in(&proj), vec![status(ProgramState::Working)]);
    assert_eq!(windows(&ws, cx).len(), 1, "no window while off");

    cx.update(|_, cx| Settings::update(cx, |s| s.track_agent_changes = true));
    assert_eq!(windows(&ws, cx).len(), 2, "on again: the working agent gets a window");
    wait_for_watchers(&ws, cx, 1);
    close_terminal(&panel, cx);
}

#[gpui_kit::test]
fn nw40_a_file_logged_new_and_renamed_away_in_a_later_batch_leaves_the_log(cx: &mut gpui_kit::TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let (ws, panel, cx) = agent_working(cx, &env);
    let proj = env.work().join("proj");
    let draft = proj.join("draft.txt");
    std::fs::write(&draft, b"x").unwrap();
    assert_eq!(wait_logged(&ws, cx, &draft), ChangeKind::New);

    // Its move-out carries the sticky created flag of the write, like a temporary file renamed away.
    std::fs::rename(&draft, env.work().join("draft.txt")).unwrap();
    assert_eq!(all_logged_after_a_later_change(&ws, cx, &proj), Vec::<PathBuf>::new(), "created and gone: nothing to review");
    close_terminal(&panel, cx);
}

#[gpui_kit::test]
fn nw40_wayfolds_temporary_copies_are_never_logged(cx: &mut gpui_kit::TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let (ws, panel, cx) = agent_working(cx, &env);
    let proj = env.work().join("proj");
    let (file, folder) = (proj.join(format!("{TEMP_PREFIX}7-0")), proj.join(format!("{TEMP_PREFIX}7-1")));
    std::fs::write(&file, b"x").unwrap();
    std::fs::create_dir(&folder).unwrap();
    std::fs::write(folder.join("inner.txt"), b"x").unwrap();
    // An unlink always counts, so only the temporary name keeps this one out.
    let send = ws.read_with(cx, |w, _| w.agent_watch.sender());
    send.try_send(RawChange { path: proj.join(format!("{TEMP_PREFIX}7-2")), created: false, removed: true }).unwrap();

    assert_eq!(all_logged_after_a_later_change(&ws, cx, &proj), Vec::<PathBuf>::new());
    close_terminal(&panel, cx);
}

#[gpui_kit::test]
fn nw40_a_new_folder_renamed_away_takes_its_new_children_out_of_the_log(cx: &mut gpui_kit::TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let (ws, panel, cx) = agent_working(cx, &env);
    let proj = env.work().join("proj");
    let dir = proj.join("dir");
    std::fs::create_dir_all(dir.join("sub")).unwrap();
    std::fs::write(dir.join("a.txt"), b"x").unwrap();
    std::fs::write(dir.join("sub/b.txt"), b"x").unwrap();
    assert_eq!(wait_logged(&ws, cx, &dir.join("sub/b.txt")), ChangeKind::New);

    // FSEvents reports only the folder itself.
    std::fs::rename(&dir, env.work().join("dir-moved")).unwrap();
    assert_eq!(all_logged_after_a_later_change(&ws, cx, &proj), Vec::<PathBuf>::new());
    close_terminal(&panel, cx);
}

#[gpui_kit::test]
fn nw39_a_watch_stopped_while_it_is_set_up_is_dropped_when_it_arrives(cx: &mut gpui_kit::TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let (ws, cx) = open(cx, &env);
    let agent = AgentSession { agent: "Claude Code", cwd: env.work(), active: true };
    // Both in one update: the setup's result can only arrive afterwards.
    ws.update(cx, |w, cx| {
        w.on_agent_session(1, Some(&agent), cx);
        cx.global_mut::<Settings>().track_agent_changes = false;
        w.sync_agent_tracking(cx);
    });
    // A watcher, kept or not, holds a sender; the setup's arrival drops it with the one it set up.
    settle_until(&ws, cx, "the setup arrived and was dropped", |cx| ws.read_with(cx, |w, _| w.agent_watch.other_senders() == 0));
    assert_eq!(watchers(&ws, cx), 0);
}

#[gpui_kit::test]
fn nw40_a_folder_that_resolves_onto_a_share_or_the_home_folder_gets_no_watcher(cx: &mut gpui_kit::TestAppContext) {
    let env = Env::new(&[]);
    let share = env.root.join("share");
    std::fs::create_dir_all(share.join("proj")).unwrap();
    let (on_share, to_home) = (env.work().join("share-link"), env.work().join("home-link"));
    std::os::unix::fs::symlink(share.join("proj"), &on_share).unwrap();
    std::os::unix::fs::symlink(env.root.join("home"), &to_home).unwrap();
    // The mount table is process-wide: Env's lock keeps other UI tests out while it is fixed.
    struct KernelMounts;
    impl Drop for KernelMounts {
        fn drop(&mut self) {
            use_fixed_mounts(None);
        }
    }
    let mount = |path: PathBuf, local| Mount {
        path,
        fs_type: "x".into(),
        source: String::new(),
        local,
        user_visible: true,
        ejectable: false,
        free: None,
        total: None,
    };
    use_fixed_mounts(Some(vec![mount("/".into(), true), mount(share, false)]));
    let _reset = KernelMounts;
    let (ws, cx) = open(cx, &env);

    for (opened, link) in [&on_share, &to_home].into_iter().enumerate() {
        let agent = AgentSession { agent: "Claude Code", cwd: link.clone(), active: true };
        ws.update(cx, |w, cx| w.on_agent_session(1, Some(&agent), cx));
        assert_eq!(windows(&ws, cx).len(), opened + 1, "{}: refused only once resolved", link.display());
        settle_until(&ws, cx, "the setup arrived", |cx| ws.read_with(cx, |w, _| w.agent_watch.other_senders() == 0));
        assert_eq!(watchers(&ws, cx), 0, "{}", link.display());
    }
}

#[gpui_kit::test]
fn nw40_trashing_duplicates_in_the_agent_folder_is_not_logged(cx: &mut gpui_kit::TestAppContext) {
    let env = Env::new(&[]);
    twins(&env);
    let (ws, panel, cx) = agent_in(cx, &env, &env.work());
    let du = disk_usage(&ws, cx);
    click(&ws, cx, SharedString::from("du-find-dups"));
    wait_done(&ws, &du, cx);
    // Line 0 is the group header, 1 is a.txt, 2 is sub/b.txt: keep the second copy.
    click(&ws, cx, ("dup-keep", 2usize));
    click(&ws, cx, ("dup-trash", 0usize));
    settle_until(&ws, cx, "a.txt trashed and noted", |cx| ws.read_with(cx, |w, _| w.undo_stack.len() == 1));

    // A fresh file's move-out counts as a temporary file; an unlink always counts.
    let send = ws.read_with(cx, |w, _| w.agent_watch.sender());
    send.try_send(RawChange { path: env.work().join("a.txt"), created: false, removed: true }).unwrap();
    assert_eq!(all_logged_after_a_later_change(&ws, cx, &env.work()), Vec::<PathBuf>::new(), "WayFold's own trash");
    close_terminal(&panel, cx);
}

#[gpui_kit::test]
fn nw40_extracting_an_archive_into_the_agent_folder_is_not_logged(cx: &mut gpui_kit::TestAppContext) {
    let env = Env::new(&[]);
    let photos = env.root.join("photos");
    std::fs::create_dir(&photos).unwrap();
    std::fs::write(photos.join("p.txt"), "p").unwrap();
    let zip = env.work().join("photos.zip");
    archive::create_archive(&[photos], &zip, ArchiveFormat::Zip, false, &CancelToken::new(), &|_| {}).unwrap();
    let (ws, panel, cx) = agent_in(cx, &env, &env.work());

    ws.update_in(cx, |w, window, cx| crate::ui::tools::open_extract_dialog(w, zip, window, cx));
    click(&ws, cx, "arc-extract");
    // The batch is judged only when the test clock moves, so after the job's end was noted.
    let extracted = |cx: &mut VisualTestContext| ws.read_with(cx, |w, _| w.status.as_ref().is_some_and(|s| s.starts_with("Extracted:")));
    settle_until(&ws, cx, "extracted", extracted);
    assert!(env.work().join("photos").is_dir());
    assert_eq!(all_logged_after_a_later_change(&ws, cx, &env.work()), Vec::<PathBuf>::new(), "neither staging nor the result");
    close_terminal(&panel, cx);
}

#[gpui_kit::test]
fn nw40_duplicating_an_item_in_the_agent_folder_is_not_logged(cx: &mut gpui_kit::TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let (ws, panel, cx) = agent_in(cx, &env, &env.work());
    ws.update(cx, |w, _| w.tab_mut().select_only(&env.work().join("a.txt")));
    cx.dispatch_action(DuplicateItems);
    let done = |cx: &mut VisualTestContext| ws.read_with(cx, |w, _| w.transfers.iter().any(|t| t.state == TransferState::Completed));
    settle_until(&ws, cx, "duplicated", done);
    assert_eq!(std::fs::read_dir(env.work()).unwrap().count(), 2, "the copy is there");
    assert_eq!(all_logged_after_a_later_change(&ws, cx, &env.work()), Vec::<PathBuf>::new(), "staging and the published copy");
    close_terminal(&panel, cx);
}

fn dialog<V: 'static>(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> Entity<V> {
    let view = ws.read_with(cx, |w, _| w.dialog_view.as_ref().and_then(|v| v.upgrade()));
    view.and_then(|v| v.downcast::<V>().ok()).expect("the dialog shows the expected view")
}

#[gpui_kit::test]
fn nw40_batch_renaming_in_the_agent_folder_is_not_logged(cx: &mut gpui_kit::TestAppContext) {
    let env = Env::new(&["a1.txt", "a2.txt"]);
    let (ws, panel, cx) = agent_in(cx, &env, &env.work());
    ws.update(cx, |w, _| {
        w.tab_mut().select_only(&env.work().join("a1.txt"));
        w.tab_mut().selection.insert(env.work().join("a2.txt"));
    });
    cx.dispatch_action(BatchRename);
    settle(&ws, cx);
    let view = dialog::<BatchRenameView>(&ws, cx);
    view.update_in(cx, |v, window, cx| v.set_find_replace("a", "c", window, cx));
    settle_until(&ws, cx, "both planned", |cx| view.read_with(cx, |v, _| v.rows().iter().all(|r| r.problem.is_none() && r.changes())));
    click(&ws, cx, "apply");
    settle_until(&ws, cx, "renamed", |_| env.work().join("c1.txt").exists() && env.work().join("c2.txt").exists());
    assert_eq!(all_logged_after_a_later_change(&ws, cx, &env.work()), Vec::<PathBuf>::new(), "neither old nor new names");
    close_terminal(&panel, cx);
}

#[gpui_kit::test]
fn nw40_changing_permissions_in_the_agent_folder_is_not_logged(cx: &mut gpui_kit::TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let file = env.work().join("a.txt");
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).unwrap();
    let (ws, panel, cx) = agent_in(cx, &env, &env.work());
    ws.update(cx, |w, _| w.tab_mut().select_only(&file));
    cx.dispatch_action(EditPermissions);
    settle(&ws, cx);
    let view = dialog::<PermissionsView>(&ws, cx);
    let ready = |cx: &mut VisualTestContext| view.read_with(cx, |v, _| matches!(v.stage, Stage::Ready(_)));
    settle_until(&ws, cx, "the preview", ready);
    click(&ws, cx, ("perm-bit", 2usize));
    settle_until(&ws, cx, "the new preview", |cx| ready(cx) && view.read_with(cx, |v, _| v.can_apply()));

    cx.update(|window, cx| {
        window.render_frame(cx);
        window.click("perm-apply", cx);
    });
    // Noted as Apply starts: a long job's events are judged while it still runs.
    assert!(ws.read_with(cx, |w, _| w.agent_watch.own.covers(&file, SystemTime::now())), "noted before the job ends");
    settle_until(&ws, cx, "applied", |_| std::fs::metadata(&file).unwrap().permissions().mode() & 0o777 == 0o744);
    assert_eq!(all_logged_after_a_later_change(&ws, cx, &env.work()), Vec::<PathBuf>::new(), "WayFold's own chmod");
    close_terminal(&panel, cx);
}
