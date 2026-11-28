//! Demo mode for screenshots: the sidebar shows only the demo's volumes and servers (never the
//! discovery a build would run otherwise), the path bar hides where the demo folder lives, and
//! `WAYFOLD_DEMO_OPEN` runs its actions on the window.

use super::harness::{Env, dialog_open, open, settle, settle_until, start};
use crate::demo;
use crate::ui::network::use_test_discovery;
use gpui_kit::{TestAppContext, VisualTestContext};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use wayfold_core::net::{Protocol, ServerEvent, ServerList};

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
