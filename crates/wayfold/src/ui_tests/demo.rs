//! Demo mode for screenshots: the sidebar shows only the demo's volumes and servers (never the
//! discovery a build would run otherwise), the path bar hides where the demo folder lives, and
//! `WAYFOLD_DEMO_OPEN` runs its actions on the window.

use super::harness::{Env, dialog_open, keys, open, settle, settle_until, start};
use crate::demo;
use crate::ui::remote::network::use_test_discovery;
use gpui_kit::base::test_support::{snapshots, texts};
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{Modifiers, SharedString, TestAppContext, VisualTestContext};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use wayfold_core::remote::net::{Protocol, ServerEvent, ServerList};

/// Ends the demo even when the test fails, so later tests see the real seams again.
struct DemoGuard;

impl Drop for DemoGuard {
    fn drop(&mut self) {
        demo::uninstall();
    }
}

const DEMO_JSON: &str = r#"{
  "shown_home": "/Users/alex",
  "mounts": [
    { "path": "volumes/Macintosh HD" },
    { "path": "volumes/Photos SSD", "ejectable": true },
    { "path": "volumes/Media", "local": false, "fs_type": "smbfs", "source": "//alex@nas._smb._tcp.local/Media" }
  ],
  "servers": [
    { "name": "nas", "service": "_smb._tcp", "host": "nas.local", "port": 445 },
    { "name": "studio", "service": "_afpovertcp._tcp", "host": "studio.local", "port": 548 }
  ]
}"#;

fn install_demo(env: &Env) -> (PathBuf, DemoGuard) {
    let dir = env.root.join("demo");
    for d in ["home", "volumes/Macintosh HD", "volumes/Photos SSD", "volumes/Media"] {
        std::fs::create_dir_all(dir.join(d)).unwrap();
    }
    std::fs::write(dir.join("demo.json"), DEMO_JSON).unwrap();
    demo::install(&dir).unwrap();
    (dir, DemoGuard)
}

/// A server a real browse would find; it must never reach the sidebar in demo mode.
fn use_real_looking_discovery() {
    use_test_discovery(Arc::new(|_, report| {
        let mut list = ServerList::new();
        list.found("RealNAS", Protocol::Smb, 1);
        if let Some(event @ ServerEvent::Updated(_)) = list.resolved("RealNAS", Protocol::Smb, "realnas.local", 445) {
            report(event);
        }
        Ok(())
    }));
}

#[gpui_kit::test]
fn demo_sidebar_shows_only_the_demo_volumes_and_servers(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    use_real_looking_discovery();
    let (_dir, _demo) = install_demo(&env);
    let (ws, cx) = open(cx, &env);

    let sidebar = |cx: &mut VisualTestContext| {
        ws.read_with(cx, |w, cx| {
            let locations: Vec<String> = w.volumes.iter().filter(|m| m.local).map(|m| m.name()).collect();
            let network: Vec<String> = w.network_rows(cx).into_iter().map(|r| r.name).collect();
            (locations, network)
        })
    };
    settle_until(&ws, cx, "demo servers in the sidebar", |cx| sidebar(cx).1.len() >= 3);
    // A real browse reports at once; give a wrong source time to show up anyway.
    std::thread::sleep(Duration::from_millis(50));
    settle(&ws, cx);

    let (locations, network) = sidebar(cx);
    assert_eq!(locations, ["Macintosh HD", "Photos SSD"], "LOCATIONS: only the demo volumes, no kernel mounts");
    assert_eq!(network, ["nas", "Media", "studio"], "NETWORK: the demo share under its server, then the other demo server");
}

#[test]
fn demo_path_bar_shows_the_demo_home_and_volumes_under_neutral_names() {
    let env = Env::new(&[]);
    let elsewhere = env.work().join("x");
    let shown_before = demo::shown_path(&elsewhere);
    let (dir, demo_guard) = install_demo(&env);
    let shown = |p: &Path| demo::shown_path(p);

    assert_eq!(shown(&dir.join("home")), "/Users/alex");
    assert_eq!(shown(&dir.join("home/Projects/site")), "/Users/alex/Projects/site");
    assert_eq!(shown(&dir.join("volumes/Photos SSD")), "/Volumes/Photos SSD");
    assert_eq!(shown(&elsewhere), elsewhere.display().to_string(), "a path outside the demo stays as it is");
    drop(demo_guard);
    assert_eq!(shown_before, elsewhere.display().to_string());
    assert_eq!(shown(&dir.join("home")), dir.join("home").display().to_string(), "no demo, no renaming");
}

/// Every painted text, label and description in the window.
fn window_texts(cx: &mut VisualTestContext) -> Vec<String> {
    cx.update(|window, cx| {
        window.render_frame(cx);
        let labels = snapshots(window).iter().flat_map(|e| [e.label(), e.description()]).flatten().map(str::to_owned).collect::<Vec<_>>();
        labels.into_iter().chain(texts(window).iter().map(|t| t.text().to_owned())).collect()
    })
}

/// The demo lives inside a checkout (`target/screenshot-demo.noindex` in the repository): the window
/// shows neither where it lives nor the checkout's branch, and the crumbs still lead to the demo folders.
#[gpui_kit::test]
fn demo_window_hides_the_demo_location_and_the_branch_of_a_checkout_around_it(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    std::fs::create_dir(env.root.join(".git")).unwrap();
    std::fs::write(env.root.join(".git/HEAD"), "ref: refs/heads/outer-branch\n").unwrap();
    let (dir, _demo) = install_demo(&env);
    let documents = dir.join("home/Documents");
    for folder in ["Documents", "Pictures", "Projects"] {
        std::fs::create_dir(dir.join("home").join(folder)).unwrap();
    }
    std::fs::write(documents.join("a.txt"), b"x").unwrap();
    // SAFETY: only UI tests change process variables, and they are serialized by the Env lock.
    unsafe { std::env::set_var("HOME", dir.join("home")) };
    let (ws, cx) = start(cx);
    ws.update(cx, |w, cx| w.navigate(documents.clone(), cx));
    settle_until(&ws, cx, "the folder's repository looked up", |cx| ws.read_with(cx, |w, _| w.git.contains_key(&documents)));

    let crumbs: Vec<String> = cx.update(|window, cx| {
        window.render_frame(cx);
        let crumb = |k: usize| window.try_find(SharedString::from(format!("crumb-0-{k}")))?.label().map(str::to_owned);
        (0..).map_while(crumb).collect()
    });
    assert_eq!(crumbs, ["Go to Macintosh HD", "Go to Users", "Go to alex", "Go to Documents"]);
    let leaks: Vec<String> =
        window_texts(cx).into_iter().filter(|t| t.contains(&*dir.to_string_lossy()) || t.contains("outer-branch")).collect();
    assert!(leaks.is_empty(), "the demo location or the checkout's branch shows: {leaks:?}");

    ws.update_in(cx, |w, window, cx| w.start_path_edit(window, cx));
    assert_eq!(ws.read_with(cx, |w, cx| w.path_input.read(cx).value().to_string()), "/Users/alex/Documents", "the path field");
    keys(&ws, cx, "enter");
    assert_eq!(ws.read_with(cx, |w, _| w.tab().location.clone()), documents, "the shown path leads to the demo folder");

    cx.update(|window, cx| window.render_frame(cx));
    let alex = cx.debug_bounds("crumb-0-2").expect("the alex crumb is painted");
    cx.simulate_click(alex.center(), Modifiers::none());
    settle(&ws, cx);
    assert_eq!(ws.read_with(cx, |w, _| w.tab().location.clone()), dir.join("home"), "a crumb leads to the demo folder");

    cx.update(|window, cx| window.render_frame(cx));
    let users = cx.debug_bounds("crumb-0-1").expect("the Users crumb is painted");
    cx.simulate_click(users.center(), Modifiers::none());
    settle(&ws, cx);
    assert_eq!(ws.read_with(cx, |w, _| w.tab().location.clone()), dir.join("home"), "a crumb above the demo home stays");

    let type_path = |cx: &mut VisualTestContext, typed: &str| {
        ws.update_in(cx, |w, window, cx| w.start_path_edit(window, cx));
        cx.simulate_input(typed);
        // The list waits a moment after the last keystroke before it searches.
        cx.executor().advance_clock(Duration::from_millis(100));
    };
    let suggested = |cx: &mut VisualTestContext| ws.read_with(cx, |w, cx| w.path_list.read(cx).delegate().items.len());
    let field = |cx: &mut VisualTestContext| ws.read_with(cx, |w, cx| w.path_input.read(cx).value().to_string());
    type_path(cx, "/Users/alex/P");
    settle_until(&ws, cx, "the suggestions", |cx| suggested(cx) == 2);
    let leaks: Vec<String> = window_texts(cx).into_iter().filter(|t| t.contains(&*dir.to_string_lossy())).collect();
    assert!(leaks.is_empty(), "a suggestion shows the demo location: {leaks:?}");
    cx.simulate_keystrokes("down enter");
    assert_eq!(field(cx), "/Users/alex/Pictures/", "a picked suggestion writes the shown path");
    type_path(cx, "/Users/");
    settle_until(&ws, cx, "nothing outside the demo listed", |cx| suggested(cx) == 0);

    type_path(cx, "/Users/alex/Pro");
    cx.simulate_keystrokes("tab");
    settle_until(&ws, cx, "the Tab completion", |cx| field(cx) == "/Users/alex/Projects/");
}

#[gpui_kit::test]
fn demo_startup_actions_run_on_the_window_after_the_delay(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let (_dir, _demo) = install_demo(&env);
    let (ws, cx) = open(cx, &env);
    // SAFETY: only UI tests change process variables, and they are serialized by the Env lock.
    unsafe { std::env::set_var("WAYFOLD_DEMO_OPEN", "wayfold::OpenSettings") };
    cx.update(|window, cx| demo::run_startup_actions(window.window_handle(), cx));
    unsafe { std::env::remove_var("WAYFOLD_DEMO_OPEN") };
    settle(&ws, cx);
    assert!(!dialog_open(cx), "the actions wait for the first listing");

    // Safe with the demo's fixed mount table: the volume poll on the test clock never reads the kernel's.
    cx.executor().advance_clock(Duration::from_secs(2));
    settle(&ws, cx);

    assert!(dialog_open(cx), "WAYFOLD_DEMO_OPEN=wayfold::OpenSettings opens Settings");
}

/// Checks the scene `scripts/screenshots.sh --prepare <scene>` wrote: the real Workspace restores its
/// session from a copy of the scene's data dir, and every tab, volume and server is the demo's.
#[gpui_kit::test]
#[ignore = "needs `scripts/screenshots.sh --prepare <scene>` first"]
fn demo_prepared_scene_restores_on_demo_data_only(cx: &mut TestAppContext) {
    let demo_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/screenshot-demo.noindex");
    let demo_dir = demo_dir.canonicalize().expect("run scripts/screenshots.sh --prepare <scene> first");
    let env = Env::new(&[]);
    for file in ["settings.json", "session.json", "prefs.json"] {
        std::fs::copy(demo_dir.join("data").join(file), env.root.join("data").join(file)).unwrap();
    }
    use_real_looking_discovery();
    demo::install(&demo_dir).unwrap();
    let _demo = DemoGuard;
    let (ws, cx) = start(cx);

    let servers = |cx: &mut VisualTestContext| ws.read_with(cx, |w, cx| w.network_rows(cx).into_iter().map(|r| r.name).collect::<Vec<_>>());
    settle_until(&ws, cx, "demo servers in the sidebar", |cx| servers(cx).iter().any(|n| n == "studio-imac"));

    let (tabs, volumes, favorites) = ws.read_with(cx, |w, _| {
        let tabs: Vec<PathBuf> = w.panes.iter().flat_map(|p| p.tabs.iter().map(|t| t.location.clone())).collect();
        let volumes: Vec<PathBuf> = w.volumes.iter().map(|m| m.path.clone()).collect();
        (tabs, volumes, w.prefs.favorites.clone())
    });
    assert!(!tabs.is_empty() && tabs.iter().all(|t| t.starts_with(&demo_dir) && t.is_dir()), "tabs restored in the demo: {tabs:?}");
    assert!(!volumes.is_empty() && volumes.iter().all(|v| v.starts_with(demo_dir.join("volumes"))), "volumes: {volumes:?}");
    assert!(favorites.iter().all(|f| f.starts_with(&demo_dir)), "favorites: {favorites:?}");
    assert!(!servers(cx).iter().any(|n| n == "RealNAS"), "no server from a real browse");
}
