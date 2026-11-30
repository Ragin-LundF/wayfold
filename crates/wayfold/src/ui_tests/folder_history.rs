//! FW-20: folders the user visits come back as "Go to folder" results in the ⌘K palette.

use super::harness::{Env, dialog_open, keys, open, settle_until};
use crate::ui::folder_history::palette_hits;
use crate::ui::workspace::Workspace;
use gpui_kit::test::TestWindowExt;
use gpui_kit::{Entity, ScrollDelta, ScrollEvent, TestAppContext, VisualTestContext, point, px};
use std::path::{Path, PathBuf};
use wayfold_core::frecency::Frecency;
use wayfold_core::fs::{Mount, use_fixed_mounts};

fn hits(cx: &mut VisualTestContext, query: &str) -> Vec<PathBuf> {
    cx.update(|_, cx| palette_hits(query, cx))
}

fn location(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> PathBuf {
    ws.read_with(cx, |w, _| w.tab().location.clone())
}

fn make_dir(path: &Path) -> PathBuf {
    std::fs::create_dir(path).unwrap();
    path.to_path_buf()
}

#[gpui_kit::test]
fn fw20_a_visited_folder_is_found_by_part_of_its_name_and_return_goes_there(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let zebra = make_dir(&env.work().join("zebra-photos"));
    let (ws, cx) = open(cx, &env);
    ws.update(cx, |w, cx| w.navigate(zebra.clone(), cx));
    ws.update(cx, |w, cx| w.navigate(env.work(), cx));

    keys(&ws, cx, "cmd-k");
    assert!(dialog_open(cx), "palette did not open");
    cx.simulate_input("zbrph");
    keys(&ws, cx, "enter");

    assert_eq!(location(&ws, cx), zebra, "Return did not go to the folder hit");
    assert!(!dialog_open(cx), "palette still open");
}

#[gpui_kit::test]
fn fw20_folder_hits_lead_unless_the_query_starts_a_command_word(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    // "new" starts "New Tab": the command wins Return although a visited folder matches too.
    let news = make_dir(&env.work().join("newsletters"));
    let (ws, cx) = open(cx, &env);
    ws.update(cx, |w, cx| w.navigate(news.clone(), cx));
    let tabs = |cx: &mut VisualTestContext| ws.read_with(cx, |w, _| w.panes[w.active_pane].tabs.len());
    let before = tabs(cx);

    keys(&ws, cx, "cmd-k");
    cx.simulate_input("new");
    // The random temp path of the start folder may match "new" too; the name match ranks first.
    assert_eq!(hits(cx, "new").first(), Some(&news), "the folder matches too");
    keys(&ws, cx, "enter");
    assert_eq!(tabs(cx), before + 1, "the command did not run");
    assert_eq!(location(&ws, cx), news, "the new tab starts where the old one was");

    ws.update(cx, |w, cx| w.navigate(env.work(), cx));
    keys(&ws, cx, "cmd-k");
    cx.simulate_input("wslttr");
    keys(&ws, cx, "enter");
    assert_eq!(location(&ws, cx), news, "a folder-only query goes to the folder");
}

#[gpui_kit::test]
fn fw20_a_folder_on_a_mounted_network_share_is_recorded(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let share = make_dir(&env.root.join("nasshare"));
    // The mount table is process-wide: Env's lock keeps other UI tests out while it is fixed.
    struct KernelMounts;
    impl Drop for KernelMounts {
        fn drop(&mut self) {
            use_fixed_mounts(None);
        }
    }
    let mount =
        |path: PathBuf, local| Mount { path, fs_type: "x".into(), source: String::new(), local, user_visible: true, ejectable: !local };
    use_fixed_mounts(Some(vec![mount("/".into(), true), mount(share.clone(), false)]));
    let _reset = KernelMounts;
    let (ws, cx) = open(cx, &env);
    ws.update(cx, |w, cx| w.navigate(share.clone(), cx));

    assert_eq!(hits(cx, "nasshare"), vec![share]);
}

#[gpui_kit::test]
fn fw20_a_picked_folder_that_is_gone_is_forgotten_with_a_notice(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let gone = make_dir(&env.work().join("gone-folder"));
    let (ws, cx) = open(cx, &env);
    ws.update(cx, |w, cx| w.navigate(gone.clone(), cx));
    ws.update(cx, |w, cx| w.navigate(env.work(), cx));
    std::fs::remove_dir(&gone).unwrap();

    keys(&ws, cx, "cmd-k");
    cx.simulate_input("gonefold");
    keys(&ws, cx, "enter");

    assert_eq!(location(&ws, cx), env.work(), "stays where it was");
    assert!(hits(cx, "gone-folder").is_empty(), "the gone folder is forgotten");
    let status = ws.read_with(cx, |w, _| w.status.clone().unwrap_or_default().to_string());
    assert_eq!(status, format!("Not found: {}", gone.display()));
    settle_until(&ws, cx, "forgotten folder written", |_| Frecency::load().ranked("gone-folder").is_empty());
}

#[gpui_kit::test]
fn fw20_history_is_saved_per_visit_and_on_quit_and_clear_empties_it_on_disk(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let kept = make_dir(&env.work().join("kept-folder"));
    let (ws, cx) = open(cx, &env);
    ws.update(cx, |w, cx| w.navigate(kept.clone(), cx));
    settle_until(&ws, cx, "visit written", |_| Frecency::load().ranked("kept-folder") == [kept.as_path()]);

    Frecency::default().save_now(); // stands in for a stale file
    cx.read(crate::ui::windows::save_now);
    assert_eq!(Frecency::load().ranked("kept-folder"), [kept.as_path()], "quit writes the history at once");

    keys(&ws, cx, "cmd-k");
    cx.simulate_input("clear folder history");
    keys(&ws, cx, "enter");
    assert!(hits(cx, "o").is_empty(), "history not cleared");
    settle_until(&ws, cx, "empty history written", |_| Frecency::load().ranked("").is_empty());

    ws.update(cx, |w, cx| w.navigate(kept.clone(), cx));
    keys(&ws, cx, "cmd-, cmd-1");
    // The button sits below the fold of the General tab.
    let over_general = cx.update(|window, cx| {
        window.render_frame(cx);
        window.find("settings-network-devices").bounds().center()
    });
    cx.simulate_event(ScrollEvent { position: over_general, delta: ScrollDelta::Pixels(point(px(0.), px(-200.))), ..Default::default() });
    cx.update(|window, cx| {
        window.render_frame(cx);
        window.click("settings-folder-history-clear", cx);
    });
    assert!(hits(cx, "kept-folder").is_empty(), "the settings button clears it too");
}
