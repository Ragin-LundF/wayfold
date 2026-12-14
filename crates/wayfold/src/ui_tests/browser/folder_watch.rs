//! T-289: folder changes reach the listing although FSEvents names canonical paths. The real watcher is
//! stopped in every test but the last, so only the events a test feeds in (or the mtime checks) change listings.

use super::harness::{Env, names, open, settle_until};
use crate::ui::shell::workspace::Workspace;
use gpui_kit::{Entity, TestAppContext, VisualTestContext};
use notify::event::{CreateKind, EventKind};
use std::path::{Path, PathBuf};

/// `root/real/{files, dirs}` and the link `root/link` -> `real`.
fn make_link(env: &Env, files: &[&str], dirs: &[&str]) -> (PathBuf, PathBuf) {
    let (real, link) = (env.root.join("real"), env.root.join("link"));
    std::fs::create_dir(&real).unwrap();
    for f in files {
        std::fs::write(real.join(f), b"x").unwrap();
    }
    for d in dirs {
        std::fs::create_dir(real.join(d)).unwrap();
    }
    std::os::unix::fs::symlink(&real, &link).unwrap();
    (real, link)
}

fn settle_watched(ws: &Entity<Workspace>, cx: &mut VisualTestContext, dir: &Path) {
    settle_until(ws, cx, "the folder is watched", |cx| ws.read_with(cx, |w, _| w.watched.contains(dir)));
}

/// The workspace shows the link (location ≠ canonical path); its watch is taken, then the watcher stopped.
fn open_link<'a>(
    cx: &'a mut TestAppContext,
    env: &Env,
    files: &[&str],
) -> (Entity<Workspace>, &'a mut VisualTestContext, PathBuf, PathBuf) {
    let (real, link) = make_link(env, files, &[]);
    let (ws, cx) = open(cx, env);
    ws.update(cx, |w, cx| w.navigate(link.clone(), cx));
    settle_watched(&ws, cx, &link);
    ws.update(cx, |w, _| w.stop_watcher());
    (ws, cx, real, link)
}

fn event(kind: EventKind, paths: impl IntoIterator<Item = PathBuf>) -> notify::Result<notify::Event> {
    Ok(paths.into_iter().fold(notify::Event::new(kind), notify::Event::add_path))
}

fn created(path: &Path) -> notify::Result<notify::Event> {
    event(EventKind::Create(CreateKind::File), [path.to_path_buf()])
}

fn generation(ws: &Entity<Workspace>, cx: &mut VisualTestContext, dir: &Path) -> u64 {
    ws.read_with(cx, |w, _| w.cache.get(dir).unwrap().generation)
}

fn names_in(ws: &Entity<Workspace>, cx: &mut VisualTestContext, dir: &Path) -> Vec<String> {
    let mut names: Vec<_> = ws.read_with(cx, |w, _| w.cache.get(dir).unwrap().entries.iter().map(|e| e.display_name()).collect());
    names.sort();
    names
}

fn size_of(ws: &Entity<Workspace>, cx: &mut VisualTestContext, name: &str) -> Option<u64> {
    ws.read_with(cx, |w, _| w.cache.get(&w.tab().location).unwrap().entries.iter().find(|e| e.display_name() == name)?.size)
}

fn settle_idle(ws: &Entity<Workspace>, cx: &mut VisualTestContext) {
    settle_until(ws, cx, "patches and mtime checks done", |cx| {
        ws.read_with(cx, |w, _| w.folder_watch.is_idle() && w.visible_dirs().iter().all(|d| w.cache.get(d).is_some_and(|l| !l.loading)))
    });
}

#[gpui_kit::test]
fn a_file_added_in_a_symlinked_folder_appears(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let (ws, cx, real, _link) = open_link(cx, &env, &["a.txt"]);
    std::fs::write(real.join("new.txt"), b"x").unwrap();

    ws.update(cx, |w, cx| w.apply_fs_events(vec![created(&real.join("new.txt"))], cx));
    settle_until(&ws, cx, "new.txt listed", |cx| names(&ws, cx) == ["a.txt", "new.txt"]);
}

#[gpui_kit::test]
fn a_few_changes_patch_the_listing_without_a_reload(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let (ws, cx, real, link) = open_link(cx, &env, &["keep.txt", "edit.txt", "gone.txt"]);
    let before = generation(&ws, cx, &link);

    std::fs::write(real.join("edit.txt"), b"longer").unwrap();
    std::fs::remove_file(real.join("gone.txt")).unwrap();
    std::fs::write(real.join("new.txt"), b"x").unwrap();
    let changed = ["edit.txt", "gone.txt", "new.txt"].map(|f| real.join(f));
    ws.update(cx, |w, cx| w.apply_fs_events(vec![event(EventKind::Any, changed)], cx));

    settle_until(&ws, cx, "patched", |cx| names(&ws, cx) == ["edit.txt", "keep.txt", "new.txt"]);
    assert_eq!(size_of(&ws, cx, "edit.txt"), Some(6), "the modified file was stat'ed again");
    assert_eq!(generation(&ws, cx, &link), before, "patched, not reloaded");

    cx.deactivate_window();
    cx.update(|window, _| window.activate_window());
    settle_idle(&ws, cx);
    assert_eq!(generation(&ws, cx, &link), before, "the patch took the folder's new mtime");
}

#[gpui_kit::test]
fn many_changes_or_a_rescan_reload_the_folder(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let (ws, cx, real, link) = open_link(cx, &env, &[]);
    let before = generation(&ws, cx, &link);
    let many = (0..65).map(|i| real.join(format!("f{i}")));
    ws.update(cx, |w, cx| w.apply_fs_events(vec![event(EventKind::Any, many)], cx));
    settle_idle(&ws, cx);
    let after_many = generation(&ws, cx, &link);
    assert!(after_many > before, "65 paths reload the folder");

    let rescan = notify::Event::new(EventKind::Other).set_flag(notify::event::Flag::Rescan);
    ws.update(cx, |w, cx| w.apply_fs_events(vec![Ok(rescan)], cx));
    settle_idle(&ws, cx);
    assert!(generation(&ws, cx, &link) > after_many, "a rescan reloads every visible folder");
}

#[gpui_kit::test]
fn an_event_on_the_folder_itself_reloads_it(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let (ws, cx, real, link) = open_link(cx, &env, &["a.txt"]);
    let before = generation(&ws, cx, &link);
    ws.update(cx, |w, cx| w.apply_fs_events(vec![event(EventKind::Any, [real.clone()])], cx));
    settle_idle(&ws, cx);
    assert_eq!(generation(&ws, cx, &link), before + 1);
}

#[gpui_kit::test]
fn events_while_a_patch_runs_or_the_listing_loads_reload_the_folder(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let (ws, cx, real, link) = open_link(cx, &env, &["a.txt"]);
    std::fs::write(real.join("b.txt"), b"x").unwrap();
    let before = generation(&ws, cx, &link);
    ws.update(cx, |w, cx| {
        w.apply_fs_events(vec![created(&real.join("b.txt"))], cx);
        w.apply_fs_events(vec![created(&real.join("b.txt"))], cx);
    });
    settle_until(&ws, cx, "b.txt listed", |cx| names(&ws, cx) == ["a.txt", "b.txt"]);
    settle_idle(&ws, cx);
    assert_eq!(generation(&ws, cx, &link), before + 1, "the second batch reloads; the running patch is dropped");

    std::fs::write(real.join("c.txt"), b"x").unwrap();
    ws.update(cx, |w, cx| {
        w.load(link.clone(), cx);
        w.apply_fs_events(vec![created(&real.join("c.txt"))], cx);
    });
    settle_until(&ws, cx, "c.txt listed", |cx| names(&ws, cx) == ["a.txt", "b.txt", "c.txt"]);
    assert_eq!(generation(&ws, cx, &link), before + 3, "a loading listing is reloaded, not patched");
}

#[gpui_kit::test]
fn an_expanded_tree_child_is_patched_or_reloaded_like_its_parent(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let (real, link) = make_link(&env, &["a.txt"], &["sub"]);
    let (ws, cx) = open(cx, &env);
    ws.update(cx, |w, cx| w.navigate(link.clone(), cx));
    let sub = link.join("sub");
    settle_watched(&ws, cx, &link);
    assert!(ws.update(cx, |w, cx| w.expand_folder(&sub, cx)));
    settle_watched(&ws, cx, &sub);
    ws.update(cx, |w, _| w.stop_watcher());
    settle_idle(&ws, cx);
    let (parent_gen, sub_gen) = (generation(&ws, cx, &link), generation(&ws, cx, &sub));

    std::fs::write(real.join("sub/x.txt"), b"x").unwrap();
    ws.update(cx, |w, cx| w.apply_fs_events(vec![created(&real.join("sub/x.txt"))], cx));
    settle_until(&ws, cx, "x.txt in sub", |cx| names_in(&ws, cx, &sub) == ["x.txt"]);
    assert_eq!((generation(&ws, cx, &link), generation(&ws, cx, &sub)), (parent_gen, sub_gen), "both patched or untouched");

    ws.update(cx, |w, cx| w.apply_fs_events(vec![event(EventKind::Any, [real.join("sub")])], cx));
    settle_idle(&ws, cx);
    assert_eq!(generation(&ws, cx, &sub), sub_gen + 1, "an event on the child reloads it");
    assert_eq!(generation(&ws, cx, &link), parent_gen, "and patches the parent");
}

#[gpui_kit::test]
fn an_unwatched_folder_reloads_when_its_modification_time_changes(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let (ws, cx) = open(cx, &env);
    ws.update(cx, |w, _| {
        w.stop_watcher();
        w.watched.clear();
    });
    let before = generation(&ws, cx, &env.work());
    ws.update(cx, |w, cx| w.check_modified(false, cx));
    settle_idle(&ws, cx);
    assert_eq!(generation(&ws, cx, &env.work()), before, "an unchanged folder is not reloaded");

    std::fs::write(env.work().join("new.txt"), b"x").unwrap();
    ws.update(cx, |w, cx| w.check_modified(false, cx));
    settle_until(&ws, cx, "new.txt listed", |cx| names(&ws, cx) == ["a.txt", "new.txt"]);
}

#[gpui_kit::test]
fn activating_the_window_reloads_only_changed_folders(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let (ws, cx) = open(cx, &env);
    ws.update(cx, |w, _| w.stop_watcher());
    let before = generation(&ws, cx, &env.work());
    cx.deactivate_window();
    cx.update(|window, _| window.activate_window());
    settle_idle(&ws, cx);
    assert_eq!(generation(&ws, cx, &env.work()), before, "an unchanged folder is not reloaded");

    std::fs::write(env.work().join("new.txt"), b"x").unwrap();
    cx.deactivate_window();
    cx.update(|window, _| window.activate_window());
    settle_until(&ws, cx, "new.txt listed", |cx| names(&ws, cx) == ["a.txt", "new.txt"]);
}

#[gpui_kit::test]
fn refresh_lists_a_change_the_watcher_missed(cx: &mut TestAppContext) {
    let (env, files) = (Env::new(&["a.txt"]), ["a.txt", "b.txt"]);
    let (ws, cx, real, link) = open_link(cx, &env, &files[..1]);
    std::fs::write(real.join("b.txt"), b"x").unwrap();
    // RD-11: the toolbar button is gone; View > Refresh, ⌘R and the palette dispatch this action.
    cx.dispatch_action(crate::app::actions::Refresh);
    settle_until(&ws, cx, "b.txt listed", |cx| names_in(&ws, cx, &link) == files);
}

/// Two shown folders that resolve to the same folder share one watch: hiding one keeps the other's
/// events coming (notify's `unwatch` dropped the filter entry both relied on, so events stopped).
#[gpui_kit::test]
fn a_folder_keeps_its_watch_when_another_path_to_it_is_hidden(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let (real, link) = (env.work().join("real"), env.work().join("link"));
    std::fs::create_dir(&real).unwrap();
    std::os::unix::fs::symlink(&real, &link).unwrap();
    let (ws, cx) = open(cx, &env);
    assert!(ws.update(cx, |w, cx| w.expand_folder(&real, cx)));
    assert!(ws.update(cx, |w, cx| w.expand_folder(&link, cx)));
    settle_watched(&ws, cx, &real);
    settle_watched(&ws, cx, &link);
    assert!(ws.update(cx, |w, cx| w.collapse_folder(&link, cx)));
    settle_until(&ws, cx, "the link is no longer watched", |cx| ws.read_with(cx, |w, _| !w.watched.contains(&link)));

    std::fs::write(real.join("new.txt"), b"x").unwrap();
    // The real watcher delivers the event; its batch timer runs on the test clock.
    settle_until(&ws, cx, "new.txt listed by the watcher", |cx| {
        cx.executor().advance_clock(std::time::Duration::from_millis(200));
        names_in(&ws, cx, &real) == ["new.txt"]
    });
}

/// A change made while the folder was not shown (so not watched) shows when it comes back from the cache.
#[gpui_kit::test]
fn going_up_and_back_lists_a_change_made_while_away(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let (ws, cx) = open(cx, &env);
    ws.update(cx, |w, cx| w.navigate(env.root.clone(), cx));
    settle_until(&ws, cx, "the folder left is no longer watched", |cx| ws.read_with(cx, |w, _| !w.watched.contains(&env.work())));
    std::fs::write(env.work().join("new.txt"), b"x").unwrap();
    assert_eq!(names_in(&ws, cx, &env.work()), ["a.txt"], "the cached listing predates the change");

    ws.update(cx, |w, cx| w.navigate(env.work(), cx));
    settle_until(&ws, cx, "new.txt listed", |cx| names(&ws, cx) == ["a.txt", "new.txt"]);
}
