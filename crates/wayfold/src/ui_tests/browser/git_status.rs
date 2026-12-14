//! NW-07: git status cache with throttle; NW-08: the badges in the list and columns views and their setting.
//! Runs never start git: they return `TEST_GIT_STATUS` and count in `TEST_GIT_RUNS`. The real watcher is
//! stopped, so only the events a test feeds in arrive.

use super::harness::{Env, activate, keys, open, scroll_settings_to, settle, settle_until};
use crate::app::actions::ToggleSplit;
use crate::app::settings_model::Settings;
use crate::ui::browser::a11y_label;
use crate::ui::browser::git_status::{TEST_GIT_RUNS, TEST_GIT_STATUS};
use crate::ui::shell::workspace::Workspace;
use crate::ui_tests::settings::tabs::saved_settings_match;
use gpui_kit::base::test_support::texts;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{Entity, SharedString, TestAppContext, VisualTestContext};
use notify::event::{CreateKind, EventKind};
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::time::Duration;
use wayfold_core::git::{Badge, FolderBadges, StatusError};
use wayfold_core::store::storage;

fn make_repo(dir: &Path) {
    std::fs::create_dir_all(dir.join(".git")).unwrap();
    std::fs::write(dir.join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
}

fn runs() -> usize {
    TEST_GIT_RUNS.get()
}

fn folder(ws: &Entity<Workspace>, cx: &mut VisualTestContext, dir: &Path) -> Option<FolderBadges> {
    ws.read_with(cx, |w, _| w.git_status.folder(dir).cloned())
}

fn has_run(ws: &Entity<Workspace>, cx: &mut VisualTestContext, root: &Path) -> bool {
    ws.read_with(cx, |w, _| w.git_status.has_run(root))
}

fn detections_done(ws: &Entity<Workspace>, cx: &mut VisualTestContext) {
    settle_until(ws, cx, "every repository detected", |cx| ws.read_with(cx, |w, _| !w.git_status.is_detecting()));
}

/// Shows `dir` in the active pane and waits until its repository is detected.
fn go(ws: &Entity<Workspace>, cx: &mut VisualTestContext, dir: &Path) {
    ws.update(cx, |w, cx| w.navigate(dir.to_path_buf(), cx));
    settle(ws, cx);
    detections_done(ws, cx);
}

fn badge(badges: &FolderBadges, name: &str) -> Option<Badge> {
    badges.children.get(OsStr::new(name)).copied()
}

/// Opens `env`'s work folder (a repository) with `status` as git's output; returns once its first run stored
/// the badges and the real watcher is stopped.
fn open_repo<'a>(cx: &'a mut TestAppContext, env: &Env, status: &[u8]) -> (Entity<Workspace>, &'a mut VisualTestContext) {
    make_repo(&env.work());
    TEST_GIT_STATUS.set(Ok(status.to_vec()));
    TEST_GIT_RUNS.set(0);
    let (ws, cx) = open(cx, env);
    let work = env.work();
    settle_until(&ws, cx, "the first status stored and the folder watched", |cx| {
        folder(&ws, cx, &work).is_some() && ws.read_with(cx, |w, _| w.watched.contains(&work))
    });
    ws.update(cx, |w, _| w.stop_watcher());
    (ws, cx)
}

fn created(path: PathBuf) -> notify::Result<notify::Event> {
    Ok(notify::Event::new(EventKind::Create(CreateKind::File)).add_path(path))
}

/// Past every gap a status run waits for (the test clock).
fn after_gap(ws: &Entity<Workspace>, cx: &mut VisualTestContext) {
    cx.executor().advance_clock(Duration::from_secs(2));
    settle(ws, cx);
}

#[gpui_kit::test]
fn nw07_opening_a_folder_of_a_repository_runs_status_once_and_stores_its_badges(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt", "b.txt"]);
    std::fs::create_dir_all(env.work().join("src/new")).unwrap();
    let (ws, cx) = open_repo(cx, &env, b" M a.txt\0?? src/new/\0M  src/lib.rs\0");
    assert_eq!(runs(), 1);

    let top = folder(&ws, cx, &env.work()).unwrap();
    assert_eq!(badge(&top, "a.txt"), Some(Badge::Modified));
    assert_eq!(badge(&top, "b.txt"), None, "a clean file has no badge");
    assert_eq!(badge(&top, "src"), Some(Badge::Modified), "a folder shows the aggregate below it");
}

#[gpui_kit::test]
fn nw07_twenty_events_in_quick_succession_start_one_more_run_and_not_before_the_gap(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let (ws, cx) = open_repo(cx, &env, b" M a.txt\0");
    let before = runs();

    TEST_GIT_STATUS.set(Ok(b"?? f0\0".to_vec()));
    for i in 0..20 {
        let path = env.work().join(format!("f{i}"));
        std::fs::write(&path, b"x").unwrap();
        ws.update(cx, |w, cx| w.apply_fs_events(vec![created(path)], cx));
        // One patch at a time: a second one in flight reloads the folder, and a finished listing requests too.
        settle_until(&ws, cx, "the patch applied", |cx| ws.read_with(cx, |w, _| w.folder_watch.is_idle()));
    }
    assert_eq!(runs(), before, "no run before the gap");

    after_gap(&ws, cx);
    assert_eq!(runs(), before + 1, "twenty events, one run");
    settle_until(&ws, cx, "the new badges stored", |cx| {
        folder(&ws, cx, &env.work()).is_some_and(|f| badge(&f, "f0") == Some(Badge::Untracked))
    });
    after_gap(&ws, cx);
    assert_eq!(runs(), before + 1, "nothing pending after the follow-up");
}

#[gpui_kit::test]
fn nw07_events_inside_the_git_directory_start_nothing_unlike_a_gitignore_beside_it(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let (ws, cx) = open_repo(cx, &env, b" M a.txt\0");
    let before = runs();

    let git_dir = env.work().join(".git");
    let events = vec![created(git_dir.clone()), created(git_dir.join("index")), created(git_dir.join("index.lock"))];
    ws.update(cx, |w, cx| w.apply_fs_events(events, cx));
    after_gap(&ws, cx);
    assert_eq!(runs(), before, "a status run's own .git writes never start another run");

    let ignore = env.work().join(".gitignore");
    std::fs::write(&ignore, b"x").unwrap();
    ws.update(cx, |w, cx| w.apply_fs_events(vec![created(ignore)], cx));
    settle_until(&ws, cx, "the patch applied", |cx| ws.read_with(cx, |w, _| w.folder_watch.is_idle()));
    after_gap(&ws, cx);
    assert_eq!(runs(), before + 1, "a name that only starts like the git directory is worktree");
}

#[gpui_kit::test]
fn nw07_a_folder_outside_any_repository_starts_nothing(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    TEST_GIT_RUNS.set(0);
    let (ws, cx) = open(cx, &env);
    let work = env.work();
    settle_until(&ws, cx, "the folder watched", |cx| ws.read_with(cx, |w, _| w.watched.contains(&work)));
    ws.update(cx, |w, _| w.stop_watcher());
    std::fs::write(work.join("b.txt"), b"x").unwrap();
    ws.update(cx, |w, cx| w.apply_fs_events(vec![created(work.join("b.txt"))], cx));
    detections_done(&ws, cx);
    after_gap(&ws, cx);

    assert_eq!(runs(), 0);
    assert_eq!(folder(&ws, cx, &work), None);
}

#[gpui_kit::test]
fn nw07_closing_the_second_pane_drops_its_folders_badges(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let other = env.root.join("other");
    make_repo(&other);
    let (ws, cx) = open_repo(cx, &env, b" M a.txt\0");
    cx.dispatch_action(ToggleSplit);
    ws.update(cx, |w, cx| w.navigate(other.clone(), cx));
    settle_until(&ws, cx, "the other repository's badges stored", |cx| folder(&ws, cx, &other).is_some());

    cx.dispatch_action(ToggleSplit);
    settle(&ws, cx);
    assert_eq!(folder(&ws, cx, &other), None, "a closed pane's folder keeps no badges");
    assert!(!has_run(&ws, cx, &other), "a repository no folder lies in any more keeps no run");
    assert!(folder(&ws, cx, &env.work()).is_some(), "the first pane keeps its badges");
}

#[gpui_kit::test]
fn nw07_moving_between_folders_of_one_repository_keeps_its_throttle(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let (work, sub) = (env.work(), env.work().join("sub"));
    std::fs::create_dir_all(&sub).unwrap();
    let (ws, cx) = open_repo(cx, &env, b" M a.txt\0");
    TEST_GIT_STATUS.set(Err(StatusError::Timeout));
    let before = runs();

    go(&ws, cx, &sub);
    go(&ws, cx, &work);
    assert_eq!(runs(), before, "no time passed: the gap after the first run still holds");
    after_gap(&ws, cx);
    assert_eq!(runs(), before + 1, "both moves coalesce into one run");

    go(&ws, cx, &sub);
    go(&ws, cx, &work);
    after_gap(&ws, cx);
    assert_eq!(runs(), before + 1, "after a timeout the next run waits 30 s, moves or not");
    cx.executor().advance_clock(Duration::from_secs(30));
    settle(&ws, cx);
    assert_eq!(runs(), before + 2, "the moves' request is kept for after the wait");
}

#[gpui_kit::test]
fn nw07_window_activation_runs_status_once_per_repository(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let sub = env.work().join("sub");
    std::fs::create_dir_all(&sub).unwrap();
    let (ws, cx) = open_repo(cx, &env, b" M a.txt\0");
    cx.dispatch_action(ToggleSplit);
    go(&ws, cx, &sub);
    after_gap(&ws, cx);
    settle_until(&ws, cx, "the second folder's badges stored", |cx| folder(&ws, cx, &sub).is_some());
    after_gap(&ws, cx);
    let before = runs();

    activate(&ws, cx);
    detections_done(&ws, cx);
    after_gap(&ws, cx);
    assert_eq!(runs(), before + 1, "two shown folders of one repository, one run");
}

#[gpui_kit::test]
fn nw07_an_overview_tab_keeps_no_badges_and_no_run(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let (ws, cx) = open_repo(cx, &env, b" M a.txt\0");
    let before = runs();

    ws.update(cx, |w, cx| w.show_overview(cx));
    settle(&ws, cx);
    after_gap(&ws, cx);
    assert_eq!(folder(&ws, cx, &env.work()), None);
    assert!(!has_run(&ws, cx, &env.work()), "the Overview shows no badges, so its folder runs no status");
    assert_eq!(runs(), before);
}

/// The letter and spoken label of the badge drawn on the row of `path`; `None` when no badge is drawn.
fn shown_badge(cx: &mut VisualTestContext, path: &Path) -> Option<(String, String)> {
    cx.update(|window, cx| {
        window.render_frame(cx);
        let badge = window.try_find(SharedString::from(format!("git-badge-{}", path.display())))?;
        let letter = texts(window).iter().filter(|t| badge.bounds().contains(&t.bounds().center())).map(|t| t.text()).collect();
        Some((letter, badge.label()?.to_owned()))
    })
}

/// The spoken label of the Columns row of `path` as drawn.
fn shown_row_label(cx: &mut VisualTestContext, path: &Path) -> String {
    cx.update(|window, cx| {
        window.render_frame(cx);
        window.try_find(SharedString::from(path.to_string_lossy().into_owned())).and_then(|row| row.label().map(str::to_owned)).unwrap()
    })
}

fn row_label(ws: &Entity<Workspace>, cx: &mut VisualTestContext, name: &str) -> String {
    ws.read_with(cx, |w, _| {
        w.rows().iter().find(|e| e.name == name).map(|e| a11y_label(w, e, w.git_status.badge(&e.path), false, false).to_string()).unwrap()
    })
}

fn badge_of(letter: &str, label: &str) -> Option<(String, String)> {
    Some((letter.to_owned(), label.to_owned()))
}

#[gpui_kit::test]
fn nw08_list_and_columns_rows_show_letters_and_labels_and_none_outside_a_repository(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt", "b.txt", "new.txt", "added.txt", "both.txt"]);
    std::fs::create_dir_all(env.work().join("src")).unwrap();
    std::fs::write(env.root.join("plain.txt"), b"x").unwrap();
    let (ws, cx) = open_repo(cx, &env, b" M a.txt\0?? new.txt\0A  added.txt\0 M src/lib.rs\0UU both.txt\0");
    let at = |name: &str| env.work().join(name);

    for view in ["cmd-2", "cmd-3"] {
        keys(&ws, cx, view);
        assert_eq!(shown_badge(cx, &at("a.txt")), badge_of("M", "Modified"), "{view}");
        assert_eq!(shown_badge(cx, &at("new.txt")), badge_of("?", "Untracked"), "{view}");
        assert_eq!(shown_badge(cx, &at("added.txt")), badge_of("A", "Added"), "{view}");
        assert_eq!(shown_badge(cx, &at("both.txt")), badge_of("!", "Conflict"), "{view}: T366-D2");
        assert_eq!(shown_badge(cx, &at("src")), badge_of("M", "Modified"), "{view}: a folder shows the aggregate below it");
        assert_eq!(shown_badge(cx, &at("b.txt")), None, "{view}: a clean file has no badge");
    }
    // The Columns row builds its own label (the list row's is `a11y_label`, checked below).
    assert!(shown_row_label(cx, &at("a.txt")).ends_with(", Git modified"));
    assert!(row_label(&ws, cx, "a.txt").ends_with(", Git modified"));
    assert!(row_label(&ws, cx, "src").ends_with(", Git modified"));
    assert!(!row_label(&ws, cx, "b.txt").contains("Git"));

    keys(&ws, cx, "cmd-2");
    go(&ws, cx, &env.root);
    after_gap(&ws, cx);
    assert_eq!(shown_badge(cx, &env.root.join("plain.txt")), None, "a file outside a repository");
    assert_eq!(shown_badge(cx, &env.work()), None, "a repository seen from outside is a plain folder");
}

#[gpui_kit::test]
fn nw08_with_the_setting_off_nothing_runs_and_turning_it_on_runs_once(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    storage::save("settings", &Settings { show_git_status: false, ..Settings::default() }).unwrap();
    make_repo(&env.work());
    TEST_GIT_STATUS.set(Ok(b" M a.txt\0".to_vec()));
    TEST_GIT_RUNS.set(0);
    let (ws, cx) = open(cx, &env);
    let file = env.work().join("a.txt");
    detections_done(&ws, cx);
    activate(&ws, cx);
    keys(&ws, cx, "cmd-r");
    after_gap(&ws, cx);
    assert_eq!(runs(), 0, "off: no run, not on opening, activation or Refresh");
    assert_eq!(shown_badge(cx, &file), None);

    keys(&ws, cx, "cmd-, cmd-2");
    scroll_settings_to(cx, "settings-git-status");
    let hint = "Marks changed files with a letter (M, A, D, ?) in Git folders. Needs Git installed; other folders are never touched.";
    assert!(cx.update(|window, _| texts(window).iter().any(|t| t.text() == hint)), "T366-D3: the Git hint");
    cx.update(|window, cx| window.click("settings-git-status", cx));
    saved_settings_match(&ws, cx, |s| s.show_git_status);
    keys(&ws, cx, "escape");
    settle_until(&ws, cx, "the badges stored", |cx| folder(&ws, cx, &env.work()).is_some());
    assert_eq!(runs(), 1, "turned on: one run for the shown repository");
    assert_eq!(shown_badge(cx, &file), badge_of("M", "Modified"));

    cx.update(|_, cx| Settings::update(cx, |s| s.show_git_status = false));
    settle(&ws, cx);
    assert_eq!(shown_badge(cx, &file), None, "turned off: the badges go");
    assert!(!row_label(&ws, cx, "a.txt").contains("Git"));
    assert!(!has_run(&ws, cx, &env.work()), "turned off: the repository keeps no run");
    let added = env.work().join("b.txt");
    std::fs::write(&added, b"x").unwrap();
    ws.update(cx, |w, cx| w.apply_fs_events(vec![created(added)], cx));
    settle_until(&ws, cx, "the patch applied", |cx| ws.read_with(cx, |w, _| w.folder_watch.is_idle()));
    activate(&ws, cx);
    keys(&ws, cx, "cmd-r");
    after_gap(&ws, cx);
    assert_eq!(runs(), 1, "turned off again: no more runs, not on a file event, activation or Refresh");
}

#[gpui_kit::test]
fn nw08_refresh_runs_status_once_for_an_unchanged_repository(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt", "b.txt"]);
    let (ws, cx) = open_repo(cx, &env, b" M a.txt\0");
    after_gap(&ws, cx);
    let before = runs();

    // A commit in the own terminal changes only `.git`: the watcher ignores it, so only Refresh brings it in.
    TEST_GIT_STATUS.set(Ok(b" M b.txt\0".to_vec()));
    keys(&ws, cx, "cmd-r");
    after_gap(&ws, cx);
    assert_eq!(runs(), before + 1);
    assert_eq!(shown_badge(cx, &env.work().join("a.txt")), None);
    assert_eq!(shown_badge(cx, &env.work().join("b.txt")), badge_of("M", "Modified"));
}
