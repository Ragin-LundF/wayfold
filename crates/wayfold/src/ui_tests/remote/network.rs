//! Spec 10 T9/T14/T15: the sidebar NETWORK rows (servers with their mounted shares, discovered,
//! saved), connecting from them, their context menu and the "Show network devices" setting.
//! Discovery runs on a fake source; connects go to the scripted `platform` test seam.

use super::harness::{Env, keys, open, scroll_settings_to, scroll_sidebar_to, settle, settle_until};
use crate::app::actions::EjectVolume;
use crate::app::settings_model::Settings;
use crate::ui::remote::connect::ServerStore;
use crate::ui::remote::network::{
    DiscoverySource, NetworkRow, NetworkRowKind, browse_until_cancelled, label_network_row, network_rows, use_test_discovery,
};
use crate::ui::shell::workspace::{Start, Workspace};
use gpui_kit::test::{TestQueryExt as _, TestWindowExt as _};
use gpui_kit::{Entity, Modifiers, MouseButton, MouseDownEvent, MouseUpEvent, SharedString, TestAppContext, VisualTestContext};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};
use wayfold_core::fs::Mount;
use wayfold_core::platform::{
    ConnectOutcome, hold_test_connects, release_test_connects, script_test_connect, script_test_eject, test_connects, test_ejects,
};
use wayfold_core::pool::{self, CancelToken, Pool};
use wayfold_core::remote::net::{NetworkServer, Protocol, ServerEvent, ServerList};
use wayfold_core::remote::servers::ServerEntry;

fn server(name: &str, protocol: Protocol, host: &str, port: u16) -> NetworkServer {
    let mut list = ServerList::new();
    list.found(name, protocol, 1);
    let Some(ServerEvent::Updated(server)) = list.resolved(name, protocol, host, port) else { panic!("{name} did not resolve") };
    server
}

fn share(name: &str, source: &str) -> Mount {
    Mount {
        path: PathBuf::from("/Volumes").join(name),
        fs_type: "smbfs".into(),
        source: source.into(),
        local: false,
        user_visible: true,
        ejectable: true,
        free: None,
        total: None,
    }
}

fn entry(url: &str, saved: bool) -> ServerEntry {
    ServerEntry {
        url: url.into(),
        name: wayfold_core::remote::servers::host(url).into(),
        last_used: 1,
        saved,
        alias: None,
        connection: None,
    }
}

fn names(rows: &[NetworkRow]) -> Vec<&str> {
    rows.iter().map(|r| r.name.as_str()).collect()
}

fn row(name: &str, kind: NetworkRowKind) -> NetworkRow {
    NetworkRow { name: name.into(), kind, connecting: false, server: None, mounted: 0 }
}

#[test]
fn t9_rows_list_mounted_servers_then_discovered_then_saved_and_a_mounted_host_shows_once() {
    let local = Mount { local: true, ..share("Backup Disk", "/dev/disk4s1") };
    let mounts = [share("photos", "//me@NAS/photos"), local];
    let discovered = [server("nas", Protocol::Smb, "nas.local", 445), server("office", Protocol::Afp, "office.local", 548)];
    let saved = [entry("smb://me@nas.local/music", true), entry("smb://backup.example.com", true), entry("smb://history-only", false)];

    let rows = network_rows(&mounts, &discovered, &saved);

    assert_eq!(
        names(&rows),
        ["nas.local", "photos", "office", "backup.example.com"],
        "nas shows once, as its saved row over its share; local disks and unsaved history stay out"
    );
    assert_eq!(rows[0].kind, NetworkRowKind::Saved { url: "smb://me@nas.local/music".into() });
    assert_eq!(rows[1].kind, NetworkRowKind::Mounted(PathBuf::from("/Volumes/photos")));
    assert_eq!(
        rows[2].kind,
        NetworkRowKind::Discovered { server: "office".into(), protocol: Protocol::Afp, url: "afp://office.local".into() }
    );
    assert_eq!(rows[3].kind, NetworkRowKind::Saved { url: "smb://backup.example.com".into() }, "a saved server shows even when not found");
    assert!(network_rows(&[], &[], &[]).is_empty(), "nothing found, nothing saved: no rows");
}

#[test]
fn t9_a_mount_matches_bonjour_names_plain_hosts_and_nfs_sources() {
    let cases = [
        ("//guest@My%20NAS._smb._tcp.local/share", server("My NAS", Protocol::Smb, "mynas-1.local", 445)),
        ("//DiskStation.local./share", server("Synology", Protocol::Smb, "diskstation.local", 445)),
        ("files:/export", server("files", Protocol::Nfs, "files.local", 2049)),
    ];
    for (source, found) in cases {
        let rows = network_rows(&[share("share", source)], [&found], &[]);
        assert_eq!(names(&rows), [found.name(), "share"], "{} should match the mount {source}", found.name());
        assert!(matches!(rows[0].kind, NetworkRowKind::Discovered { .. }));
    }
    let other = network_rows(&[share("share", "//nas/share")], [&server("nas2", Protocol::Smb, "nas2.local", 445)], &[]);
    assert_eq!(names(&other), ["nas", "share", "nas2"], "a different host is not hidden");
}

#[test]
fn t9_row_labels_say_kind_and_state() {
    let row = |kind| row("nas", kind);
    let smb = NetworkRowKind::Discovered { server: "nas".into(), protocol: Protocol::Smb, url: "smb://nas.local".into() };
    assert_eq!(label_network_row(&row(smb)), "nas, SMB server, not connected. Click to connect.");
    let afp = NetworkRowKind::Discovered { server: "nas".into(), protocol: Protocol::Afp, url: "afp://nas.local".into() };
    assert_eq!(label_network_row(&row(afp)), "nas, AFP server, not connected. Click to connect.");
    assert_eq!(
        label_network_row(&row(NetworkRowKind::Saved { url: "smb://nas".into() })),
        "nas, saved server, not connected. Click to connect."
    );
    let connecting = NetworkRow { connecting: true, ..row(NetworkRowKind::Saved { url: "smb://nas".into() }) };
    assert_eq!(label_network_row(&connecting), "nas, connecting");
}

#[test]
fn t15_server_and_share_labels_name_each_other() {
    let found = NetworkRowKind::Discovered { server: "nas".into(), protocol: Protocol::Smb, url: "smb://nas.local".into() };
    assert_eq!(label_network_row(&NetworkRow { mounted: 2, ..row("nas", found) }), "nas, file server, 2 shares mounted");
    let source = NetworkRowKind::MountSource { url: None };
    assert_eq!(label_network_row(&NetworkRow { mounted: 1, ..row("nas", source) }), "nas, file server, 1 share mounted");
    let share = NetworkRow { server: Some("nas".into()), ..row("music", NetworkRowKind::Mounted("/Volumes/music".into())) };
    assert_eq!(label_network_row(&share), "music on nas, mounted");
}

#[test]
fn t15_mounted_shares_are_grouped_under_their_server() {
    let mounts = [
        share("photos", "//me@NAS._smb._tcp.local/photos"),
        share("other", "//guest@files.example.com/other"),
        share("music", "//me@nas.local/music"),
    ];
    let discovered = [server("NAS", Protocol::Smb, "nas.local", 445), server("office", Protocol::Smb, "office.local", 445)];

    let rows = network_rows(&mounts, &discovered, &[]);

    assert_eq!(names(&rows), ["NAS", "photos", "music", "files.example.com", "other", "office"]);
    let (servers, shares): (Vec<_>, Vec<_>) = rows.iter().partition(|r| r.server.is_none());
    assert_eq!(servers.iter().map(|r| r.mounted).collect::<Vec<_>>(), [2, 1, 0], "office has no mount and shows as before");
    assert_eq!(shares.iter().map(|r| r.server.as_deref().unwrap()).collect::<Vec<_>>(), ["NAS", "NAS", "files.example.com"]);
    assert_eq!(
        rows[3].kind,
        NetworkRowKind::MountSource { url: Some("smb://files.example.com".into()) },
        "an unknown server is built from the mount source and can be connected again"
    );
}

#[test]
fn t9_a_server_both_discovered_and_saved_shows_once_as_the_saved_row() {
    let discovered = [server("NAS", Protocol::Smb, "nas.local", 445), server("office", Protocol::Smb, "office.local", 445)];
    let saved = [entry("smb://nas.local/music", true)];

    let rows = network_rows(&[], &discovered, &saved);

    assert_eq!(names(&rows), ["office", "nas.local"]);
    assert_eq!(rows[1].kind, NetworkRowKind::Saved { url: "smb://nas.local/music".into() });
}

#[test]
fn t9_browsing_again_after_an_error_forgets_what_was_found() {
    let calls = Arc::new(AtomicUsize::new(0));
    let counter = calls.clone();
    let source: DiscoverySource = Arc::new(move |cancel, report| {
        if counter.fetch_add(1, Ordering::SeqCst) == 0 {
            return Err("daemon gone".into());
        }
        report(ServerEvent::Removed("nas".into()));
        cancel.cancel();
        Ok(())
    });
    let mut reports = vec![];
    browse_until_cancelled(&source, &CancelToken::new(), Duration::from_millis(1), |r| reports.push(r));
    assert_eq!(reports, [None, Some(ServerEvent::Removed("nas".into()))]);
    assert_eq!(calls.load(Ordering::SeqCst), 2);
}

#[test]
fn t9_cancelling_during_the_retry_wait_returns_quickly() {
    let source: DiscoverySource = Arc::new(|_, _| Err("daemon gone".into()));
    let cancel = CancelToken::new();
    let canceller = cancel.clone();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(50));
        canceller.cancel();
    });
    let started = Instant::now();
    browse_until_cancelled(&source, &cancel, Duration::from_secs(3), |_| {});
    assert!(started.elapsed() < Duration::from_secs(1), "waited {:?} after cancel", started.elapsed());
}

/// A discovery source fed by the test; `running` tells whether a browse is in progress.
struct FakeNetwork {
    events: mpsc::Sender<ServerEvent>,
    running: Arc<AtomicBool>,
}

fn fake_network() -> FakeNetwork {
    let (events, rx) = mpsc::channel::<ServerEvent>();
    let rx = Arc::new(Mutex::new(rx));
    let running = Arc::new(AtomicBool::new(false));
    let flag = running.clone();
    use_test_discovery(Arc::new(move |cancel, report| {
        flag.store(true, Ordering::SeqCst);
        while !cancel.is_cancelled() {
            if let Ok(event) = rx.lock().unwrap().recv_timeout(Duration::from_millis(5)) {
                report(event);
            }
        }
        flag.store(false, Ordering::SeqCst);
        Ok(())
    }));
    FakeNetwork { events, running }
}

fn sidebar(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> Vec<String> {
    cx.update(|window, cx| window.render_frame(cx));
    ws.read_with(cx, |w, cx| w.network_rows(cx).into_iter().map(|r| r.name).collect())
}

fn wait_for_sidebar(ws: &Entity<Workspace>, cx: &mut VisualTestContext, expected: &[&str]) {
    settle_until(ws, cx, &format!("sidebar shows {expected:?}"), |cx| {
        ws.read_with(cx, |w, cx| w.network_rows(cx).iter().map(|r| r.name.clone()).collect::<Vec<_>>() == expected)
    });
}

fn mouse(ws: &Entity<Workspace>, cx: &mut VisualTestContext, selector: String, button: MouseButton) {
    cx.update(|window, cx| window.render_frame(cx));
    let selector: &'static str = Box::leak(selector.into_boxed_str());
    let position = cx.debug_bounds(selector).expect("row is drawn").center();
    cx.simulate_event(MouseDownEvent { button, position, modifiers: Modifiers::none(), click_count: 1, first_mouse: false });
    cx.simulate_event(MouseUpEvent { button, position, modifiers: Modifiers::none(), click_count: 1 });
    settle(ws, cx);
}

fn menu_labels(cx: &mut VisualTestContext) -> Vec<&'static str> {
    cx.update(|window, cx| {
        window.render_frame(cx);
        ["Connect", "Copy Address", "Remove from Saved"].into_iter().filter(|l| window.try_find_by_label(l).is_some()).collect()
    })
}

fn choose(ws: &Entity<Workspace>, cx: &mut VisualTestContext, label: &str) {
    let item = cx.update(|window, _| window.find_by_label(label));
    cx.simulate_click(item.bounds().center(), Modifiers::none());
    settle(ws, cx);
}

fn saved_urls(cx: &mut VisualTestContext) -> Vec<String> {
    cx.read(|cx| cx.global::<ServerStore>().0.entries().iter().filter(|e| e.saved).map(|e| e.url.clone()).collect())
}

#[gpui_kit::test]
fn t9_discovered_servers_appear_and_disappear_live(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let network = fake_network();
    let (ws, cx) = open(cx, &env);
    assert_eq!(sidebar(&ws, cx), Vec::<String>::new());

    network.events.send(ServerEvent::Updated(server("nas", Protocol::Smb, "nas.local", 445))).unwrap();
    network.events.send(ServerEvent::Updated(server("mac-mini", Protocol::Afp, "mac-mini.local", 548))).unwrap();
    wait_for_sidebar(&ws, cx, &["mac-mini", "nas"]);

    network.events.send(ServerEvent::Removed("nas".into())).unwrap();
    wait_for_sidebar(&ws, cx, &["mac-mini"]);

    ws.update(cx, |w, _| w.volumes.push(share("home", "//me@mac-mini._smb._tcp.local/home")));
    assert_eq!(sidebar(&ws, cx), ["mac-mini", "home"], "the server is shown once, its share below it");
    assert!(ws.read_with(cx, |w, cx| matches!(w.network_rows(cx)[1].kind, NetworkRowKind::Mounted(_))));
}

#[gpui_kit::test]
fn t9_turning_network_devices_off_stops_discovery_and_hides_found_servers_only(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    std::fs::write(env.root.join("data/servers.json"), r#"{"entries":[{"url":"smb://office","name":"office","saved":true}]}"#).unwrap();
    let network = fake_network();
    let (ws, cx) = open(cx, &env);
    network.events.send(ServerEvent::Updated(server("nas", Protocol::Smb, "nas.local", 445))).unwrap();
    wait_for_sidebar(&ws, cx, &["nas", "office"]);
    assert!(network.running.load(Ordering::SeqCst));

    keys(&ws, cx, "cmd-, cmd-1");
    scroll_settings_to(cx, "settings-network-devices");
    cx.update(|window, cx| window.click("settings-network-devices", cx));
    wait_for_sidebar(&ws, cx, &["office"]);
    assert!(!cx.read(|cx| cx.global::<Settings>().show_network_devices), "the checkbox turns the setting off");
    settle_until(&ws, cx, "discovery stopped", |_| !network.running.load(Ordering::SeqCst));

    cx.update(|window, cx| window.click("settings-network-devices", cx));
    settle_until(&ws, cx, "discovery restarted", |_| network.running.load(Ordering::SeqCst));
    network.events.send(ServerEvent::Updated(server("nas", Protocol::Smb, "nas.local", 445))).unwrap();
    wait_for_sidebar(&ws, cx, &["nas", "office"]);
}

#[gpui_kit::test]
fn t9_a_click_connects_through_macos_and_records_the_server(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let network = fake_network();
    let (ws, cx) = open(cx, &env);
    network.events.send(ServerEvent::Updated(server("nas", Protocol::Smb, "nas.local", 445))).unwrap();
    wait_for_sidebar(&ws, cx, &["nas"]);

    mouse(&ws, cx, "net-found-nas".into(), MouseButton::Left);

    assert_eq!(test_connects(), ["smb://nas.local"]);
    let history = cx.read(|cx| cx.global::<ServerStore>().0.entries().iter().map(|e| (e.url.clone(), e.saved)).collect::<Vec<_>>());
    assert_eq!(history, [("smb://nas.local".to_string(), false)], "kept as unsaved history (dialog only)");
    assert_eq!(sidebar(&ws, cx), ["nas"], "history does not add a sidebar row");
}

#[gpui_kit::test]
fn t9_context_menus_connect_copy_and_remove_from_saved(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    std::fs::write(env.root.join("data/servers.json"), r#"{"entries":[{"url":"smb://office","name":"office","saved":true}]}"#).unwrap();
    let network = fake_network();
    let (ws, cx) = open(cx, &env);
    network.events.send(ServerEvent::Updated(server("nas", Protocol::Smb, "nas.local", 445))).unwrap();
    wait_for_sidebar(&ws, cx, &["nas", "office"]);

    mouse(&ws, cx, "net-found-nas".into(), MouseButton::Right);
    assert_eq!(menu_labels(cx), ["Connect", "Copy Address"], "discovered servers cannot be removed");
    choose(&ws, cx, "Copy Address");
    assert_eq!(cx.read_from_clipboard().and_then(|c| c.text()).as_deref(), Some("smb://nas.local"));
    assert!(test_connects().is_empty(), "copying does not connect");

    mouse(&ws, cx, "net-saved-smb://office".into(), MouseButton::Right);
    assert_eq!(menu_labels(cx), ["Connect", "Copy Address", "Remove from Saved"]);
    choose(&ws, cx, "Connect");
    assert_eq!(test_connects(), ["smb://office"]);

    mouse(&ws, cx, "net-saved-smb://office".into(), MouseButton::Right);
    choose(&ws, cx, "Remove from Saved");
    assert_eq!(sidebar(&ws, cx), ["nas"]);
    assert!(saved_urls(cx).is_empty());
    let json = env.root.join("data/servers.json");
    settle_until(&ws, cx, "unstar saved", |_| std::fs::read_to_string(&json).unwrap().contains("\"saved\": false"));
    assert!(std::fs::read_to_string(&json).unwrap().contains("smb://office"), "it stays in the dialog history");
}

fn connecting_row(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> (bool, String) {
    ws.read_with(cx, |w, cx| {
        let row = w.network_rows(cx).into_iter().next().expect("one row");
        (row.connecting, label_network_row(&row))
    })
}

#[gpui_kit::test]
fn t14_a_connecting_row_ignores_more_clicks_until_macos_answers(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let network = fake_network();
    let (ws, cx) = open(cx, &env);
    network.events.send(ServerEvent::Updated(server("nas", Protocol::Smb, "nas.local", 445))).unwrap();
    wait_for_sidebar(&ws, cx, &["nas"]);

    let row_while_waiting = ws.update(cx, |w, cx| {
        w.connect_server("smb://nas.local", cx);
        w.connect_server("smb://nas.local", cx);
        label_network_row(&w.network_rows(cx)[0])
    });

    assert_eq!(test_connects(), ["smb://nas.local"], "connected once");
    assert_eq!(row_while_waiting, "nas, connecting");
    settle(&ws, cx);
    assert_eq!(connecting_row(&ws, cx), (false, "nas, SMB server, not connected. Click to connect.".into()), "macOS answered");
    mouse(&ws, cx, "net-found-nas".into(), MouseButton::Left);
    assert_eq!(test_connects().len(), 2, "clickable again");
}

fn status(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> Option<String> {
    ws.read_with(cx, |w, _| w.status.as_ref().map(ToString::to_string))
}

fn location(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> PathBuf {
    ws.read_with(cx, |w, _| w.tab().location.clone())
}

fn history(cx: &mut VisualTestContext) -> Vec<String> {
    cx.read(|cx| cx.global::<ServerStore>().0.entries().iter().map(|e| e.url.clone()).collect())
}

/// A saved server `office` in the sidebar; returns its row selector.
fn saved_office(env: &Env) -> String {
    std::fs::write(env.root.join("data/servers.json"), r#"{"entries":[{"url":"smb://office","name":"office","saved":true}]}"#).unwrap();
    "net-saved-smb://office".into()
}

#[gpui_kit::test]
fn t14_a_mounted_share_opens_in_the_current_tab(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let office = saved_office(&env);
    let mount_point = env.root.join("mnt/projects");
    std::fs::create_dir_all(&mount_point).unwrap();
    script_test_connect(ConnectOutcome::Mounted(vec![mount_point.clone(), env.root.join("mnt/other")]));
    let (ws, cx) = open(cx, &env);

    mouse(&ws, cx, office, MouseButton::Left);

    settle_until(&ws, cx, "the first mount point opens", |cx| location(&ws, cx) == mount_point);
    assert_eq!(status(&ws, cx), None, "the connecting note is gone");
    assert_eq!(history(cx), ["smb://office"]);
}

#[gpui_kit::test]
fn t14_a_cancelled_connect_shows_nothing_and_stays_put(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let office = saved_office(&env);
    script_test_connect(ConnectOutcome::Cancelled);
    let (ws, cx) = open(cx, &env);
    let before = location(&ws, cx);

    mouse(&ws, cx, office, MouseButton::Left);

    assert_eq!(test_connects(), ["smb://office"]);
    assert_eq!(status(&ws, cx), None, "no message after cancel");
    assert_eq!(location(&ws, cx), before);
    assert!(!connecting_row(&ws, cx).0, "no longer connecting");
}

#[gpui_kit::test]
fn t14_a_failed_mount_shows_why_in_the_status_line(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let office = saved_office(&env);
    script_test_connect(ConnectOutcome::Failed("Could not connect: the server has no shares available".into()));
    let (ws, cx) = open(cx, &env);
    let before = location(&ws, cx);

    mouse(&ws, cx, office, MouseButton::Left);

    assert_eq!(status(&ws, cx).as_deref(), Some("Could not connect: the server has no shares available"));
    assert_eq!(location(&ws, cx), before);
    assert!(!connecting_row(&ws, cx).0, "no longer connecting");
    let last_used = cx.read(|cx| cx.global::<ServerStore>().0.entries()[0].last_used);
    assert_eq!(last_used, 0, "a failed connect is not recorded as used");
}

#[gpui_kit::test]
fn t15_a_server_row_connects_and_a_share_row_opens_the_share(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let share_dir = env.root.join("mnt/photos");
    std::fs::create_dir_all(&share_dir).unwrap();
    // A mounted outcome refreshes the mount table, which drops this test's share in a test build.
    script_test_connect(ConnectOutcome::Cancelled);
    let (ws, cx) = open(cx, &env);
    ws.update(cx, |w, _| w.volumes.push(Mount { path: share_dir.clone(), ..share("photos", "//me@nas.example.com/photos") }));
    assert_eq!(sidebar(&ws, cx), ["nas.example.com", "photos"]);

    mouse(&ws, cx, "net-server-nas.example.com".into(), MouseButton::Left);
    assert_eq!(test_connects(), ["smb://nas.example.com"], "the server row connects, so macOS offers more shares");

    mouse(&ws, cx, format!("net-{}", share_dir.display()), MouseButton::Left);
    assert_eq!(location(&ws, cx), share_dir, "the share row opens the share");
    assert_eq!(test_connects().len(), 1, "opening a share does not connect");
}

#[gpui_kit::test]
fn t9_a_failed_connect_shows_the_error_and_is_not_left_connecting(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let (ws, cx) = open(cx, &env);

    ws.update(cx, |w, cx| w.connect_server("file:///etc", cx));

    let status = ws.read_with(cx, |w, _| w.status.as_deref().unwrap_or_default().to_owned());
    assert!(status.starts_with("Use a server address like"), "status line shows the error: {status:?}");
    ws.update(cx, |w, _| w.status = None);
    ws.update(cx, |w, cx| w.connect_server("file:///etc", cx));
    assert!(ws.read_with(cx, |w, _| w.status.is_some()), "a failed address can be tried again at once");
    assert!(test_connects().is_empty());
}

#[gpui_kit::test]
fn t14_without_an_answer_connecting_ends_after_two_minutes_and_a_late_mount_still_opens(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let office = saved_office(&env);
    let mount_point = env.root.join("mnt/projects");
    std::fs::create_dir_all(&mount_point).unwrap();
    hold_test_connects();
    let (ws, cx) = open(cx, &env);

    mouse(&ws, cx, office, MouseButton::Left);
    cx.executor().advance_clock(Duration::from_secs(119));
    settle(&ws, cx);
    assert!(connecting_row(&ws, cx).0, "still connecting before the safety time");
    assert_eq!(status(&ws, cx).as_deref(), Some("Connecting to office…"));

    cx.executor().advance_clock(Duration::from_secs(1));
    settle(&ws, cx);
    assert!(!connecting_row(&ws, cx).0, "no longer connecting after two minutes");
    assert_eq!(status(&ws, cx), None, "the connecting note is gone");

    release_test_connects(ConnectOutcome::Mounted(vec![mount_point.clone()]));
    settle_until(&ws, cx, "the late mount opens", |cx| location(&ws, cx) == mount_point);
}

#[gpui_kit::test]
fn t14_a_connecting_row_menu_does_not_offer_connect(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let office = saved_office(&env);
    hold_test_connects();
    let (ws, cx) = open(cx, &env);
    mouse(&ws, cx, office.clone(), MouseButton::Left);

    mouse(&ws, cx, office, MouseButton::Right);

    assert_eq!(menu_labels(cx), ["Copy Address", "Remove from Saved"]);
}

/// Shares `photos` and `music` on `nas.example.com` and `docs` on `other`, as the sidebar knows them.
fn mounted_shares(ws: &Entity<Workspace>, cx: &mut VisualTestContext) {
    ws.update(cx, |w, _| {
        w.volumes.push(share("photos", "//me@nas.example.com/photos"));
        w.volumes.push(share("music", "//me@NAS.example.com/Music"));
        w.volumes.push(share("docs", "//me@other/docs"));
    });
}

#[gpui_kit::test]
fn t14_an_already_mounted_share_opens_the_existing_mount(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    script_test_connect(ConnectOutcome::Mounted(vec![]));
    let (ws, cx) = open(cx, &env);
    mounted_shares(&ws, cx);

    ws.update(cx, |w, cx| w.connect_server("smb://me@nas.example.com/music", cx));
    settle(&ws, cx);

    assert_eq!(location(&ws, cx), PathBuf::from("/Volumes/music"), "host and share match, case aside");
}

#[gpui_kit::test]
fn t14_an_already_mounted_answer_without_a_matching_share_stays_put(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    script_test_connect(ConnectOutcome::Mounted(vec![]));
    let (ws, cx) = open(cx, &env);
    mounted_shares(&ws, cx);
    let before = location(&ws, cx);

    ws.update(cx, |w, cx| w.connect_server("smb://nas.example.com/videos", cx));
    settle(&ws, cx);

    assert_eq!(location(&ws, cx), before, "no share of that name is mounted");
    assert_eq!(status(&ws, cx), None);
}

#[gpui_kit::test]
fn t14_the_connecting_status_never_shows_the_password(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    script_test_connect(ConnectOutcome::Cancelled);
    let (ws, cx) = open(cx, &env);

    let waiting = ws.update(cx, |w, cx| {
        w.connect_server("smb://u:secret@nas", cx);
        w.status.as_ref().map(ToString::to_string)
    });
    settle(&ws, cx);

    assert_eq!(waiting.as_deref(), Some("Connecting to nas…"));
    assert!(!status(&ws, cx).unwrap_or_default().contains("secret"));
}

#[gpui_kit::test]
fn t14_a_mount_reads_the_mount_table_at_once(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let (ws, cx) = open(cx, &env);
    // A test build's mount table has no network shares, so a re-read drops this one.
    ws.update(cx, |w, _| w.volumes.push(share("photos", "//me@nas/photos")));

    ws.update(cx, |w, cx| w.connect_server("smb://nas/photos", cx));

    settle_until(&ws, cx, "mount table read without the 3 s poll", |cx| ws.read_with(cx, |w, _| w.volumes.iter().all(|m| m.local)));
}

/// A mounted share `photos` backed by a temp folder (with `sub` inside), shown in NETWORK.
fn mounted_photos(ws: &Entity<Workspace>, cx: &mut VisualTestContext, env: &Env) -> PathBuf {
    let dir = env.root.join("mnt/photos");
    std::fs::create_dir_all(dir.join("sub")).unwrap();
    ws.update(cx, |w, _| w.volumes.push(Mount { path: dir.clone(), ..share("photos", "//me@nas/photos") }));
    assert_eq!(sidebar(ws, cx), ["nas", "photos"]);
    dir
}

fn tab_locations(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> Vec<PathBuf> {
    ws.read_with(cx, |w, _| w.panes.iter().flat_map(|p| p.tabs.iter().map(|t| t.location.clone())).collect())
}

fn home(env: &Env) -> PathBuf {
    env.root.join("home")
}

#[gpui_kit::test]
fn t20_the_eject_button_ejects_and_tabs_inside_in_every_window_move_home(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let (ws, cx) = open(cx, &env);
    let photos = mounted_photos(&ws, cx, &env);
    ws.update(cx, |w, cx| {
        w.navigate(photos.join("sub"), cx);
        w.panes[0].new_tab();
        w.navigate(env.work(), cx);
    });
    let (_, second) = cx.update(|_, cx| crate::ui::shell::windows::open_main_window(cx, Start::Folder(photos.clone())));
    settle(&ws, cx);

    let id = format!("eject-{}", photos.display());
    scroll_sidebar_to(cx, &format!("net-{}", photos.display()));
    let button = cx.update(|window, cx| {
        window.render_frame(cx);
        window.try_find(SharedString::from(id.clone()))
    });
    assert_eq!(button.expect("the share row shows its eject button").label(), Some("Eject photos"));
    cx.update(|window, cx| window.click(SharedString::from(id.clone()), cx));
    settle_until(&ws, cx, "the tab inside the share moved home", |cx| tab_locations(&ws, cx)[0] == home(&env));

    assert_eq!(test_ejects(), std::slice::from_ref(&photos), "ejected through the seam, once; the row click did not navigate");
    assert_eq!(tab_locations(&ws, cx), [home(&env), env.work()], "only tabs inside the share move");
    assert_eq!(tab_locations(&second, cx), [home(&env)], "the other window's tab moves too");
    assert_eq!(status(&ws, cx), None);
}

#[gpui_kit::test]
fn t20_the_share_menu_ejects(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let (ws, cx) = open(cx, &env);
    let photos = mounted_photos(&ws, cx, &env);

    mouse(&ws, cx, format!("net-{}", photos.display()), MouseButton::Right);
    choose(&ws, cx, "Eject");

    settle_until(&ws, cx, "eject reached the seam", |_| test_ejects() == [photos.clone()]);
    assert_eq!(location(&ws, cx), env.work(), "a tab outside the share stays");
}

#[gpui_kit::test]
fn t20_cmd_e_ejects_the_share_of_the_current_location_and_does_nothing_outside(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let (ws, cx) = open(cx, &env);
    let photos = mounted_photos(&ws, cx, &env);

    keys(&ws, cx, "cmd-e");
    assert!(test_ejects().is_empty(), "outside a share Cmd+E does nothing");
    let available = cx.update(|window, cx| window.is_action_available(&EjectVolume, cx));
    assert!(!available, "File > Eject is disabled outside a share");

    ws.update(cx, |w, cx| w.navigate(photos.join("sub"), cx));
    settle(&ws, cx);
    keys(&ws, cx, "cmd-e");
    settle_until(&ws, cx, "moved home", |cx| location(&ws, cx) == home(&env));
    assert_eq!(test_ejects(), [photos]);
}

#[gpui_kit::test]
fn t20_the_share_of_a_path_is_found_without_case_and_through_the_data_firmlink(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let (ws, cx) = open(cx, &env);
    let photos = mounted_photos(&ws, cx, &env);
    let other_case = photos.with_file_name("PHOTOS").join("sub");
    let through_firmlink = PathBuf::from("/System/Volumes/Data").join(photos.strip_prefix("/").unwrap()).join("sub");

    ws.read_with(cx, |w, _| {
        let volume = |path: &std::path::Path| w.ejectable_volume(path).map(|m| m.path.clone());
        assert_eq!(volume(&other_case), Some(photos.clone()), "APFS ignores case");
        assert_eq!(volume(&through_firmlink), Some(photos.clone()), "the data volume's firmlink is the same place");
        assert_eq!(volume(&photos.with_file_name("photos-other")), None, "whole components only");
        assert_eq!(volume(&env.work()), None);
    });
}

#[gpui_kit::test]
fn t20_a_busy_share_shows_why_in_the_status_line_and_nothing_moves(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    script_test_eject(Err("The volume is in use by another app.".into()));
    let (ws, cx) = open(cx, &env);
    let photos = mounted_photos(&ws, cx, &env);
    ws.update(cx, |w, cx| w.navigate(photos.clone(), cx));
    settle(&ws, cx);

    keys(&ws, cx, "cmd-e");
    settle_until(&ws, cx, "the error shows", |cx| status(&ws, cx).is_some());

    assert_eq!(status(&ws, cx).as_deref(), Some("Could not eject photos: The volume is in use by another app."));
    assert_eq!(location(&ws, cx), photos, "nothing moves");
    assert_eq!(sidebar(&ws, cx), ["nas", "photos"], "the share stays listed");
}

#[gpui_kit::test]
fn t20_local_volumes_get_an_eject_button_but_the_startup_disk_does_not(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let (ws, cx) = open(cx, &env);
    let stick = env.root.join("mnt/USB Stick");
    std::fs::create_dir_all(&stick).unwrap();
    let local = |path: PathBuf, ejectable| Mount {
        path,
        fs_type: "msdos".into(),
        source: "/dev/disk9s1".into(),
        local: true,
        user_visible: true,
        ejectable,
        free: None,
        total: None,
    };
    ws.update(cx, |w, _| w.volumes.extend([local(stick.clone(), true), local(PathBuf::from("/"), false)]));

    let (stick_button, root_button) = cx.update(|window, cx| {
        window.render_frame(cx);
        (window.try_find(SharedString::from(format!("eject-{}", stick.display()))), window.try_find("eject-/"))
    });
    assert_eq!(stick_button.expect("an external drive can be ejected").label(), Some("Eject USB Stick"));
    assert!(root_button.is_none(), "the startup disk has no eject button");
}

#[gpui_kit::test]
fn t20_an_internal_local_volume_has_no_eject_button_and_cmd_e_is_unavailable_there(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let (ws, cx) = open(cx, &env);
    let data = env.root.join("mnt/Data");
    std::fs::create_dir_all(&data).unwrap();
    let internal = Mount {
        path: data.clone(),
        fs_type: "apfs".into(),
        source: "/dev/disk3s5".into(),
        local: true,
        user_visible: true,
        ejectable: false,
        free: None,
        total: None,
    };
    ws.update(cx, |w, cx| {
        w.volumes.push(internal);
        w.navigate(data.clone(), cx);
    });
    settle(&ws, cx);

    let (button, available) = cx.update(|window, cx| {
        window.render_frame(cx);
        (window.try_find(SharedString::from(format!("eject-{}", data.display()))), window.is_action_available(&EjectVolume, cx))
    });
    assert!(button.is_none(), "an internal volume has no eject button");
    assert!(!available, "File > Eject is disabled inside an internal volume");
    keys(&ws, cx, "cmd-e");
    settle(&ws, cx);
    assert!(test_ejects().is_empty());
}

#[gpui_kit::test]
fn t20_a_second_click_while_ejecting_does_not_eject_again(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let (ws, cx) = open(cx, &env);
    let photos = mounted_photos(&ws, cx, &env);
    let id = SharedString::from(format!("eject-{}", photos.display()));
    cx.update(|window, cx| window.render_frame(cx));

    cx.update(|window, cx| {
        window.click(id.clone(), cx);
        window.click(id.clone(), cx);
    });
    assert_eq!(status(&ws, cx).as_deref(), Some("Ejecting photos…"));
    settle_until(&ws, cx, "the eject finished", no_eject_running);

    assert_eq!(test_ejects(), [photos], "ejected once");
    assert_eq!(status(&ws, cx), None, "no error after the eject succeeded");
}

fn no_eject_running(cx: &mut VisualTestContext) -> bool {
    cx.update(|_, cx| cx.try_global::<crate::ui::remote::network::Ejecting>().is_none_or(|e| e.0.is_empty()))
}

#[gpui_kit::test]
fn t20_ejecting_the_same_share_from_two_windows_runs_one_eject(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let (ws, cx) = open(cx, &env);
    let photos = mounted_photos(&ws, cx, &env);
    let (_, second) = cx.update(|_, cx| crate::ui::shell::windows::open_main_window(cx, Start::Folder(env.work())));
    let volume = ws.read_with(cx, |w, _| w.volumes.clone());
    second.update(cx, |w, _| w.volumes = volume);
    settle(&ws, cx);

    cx.update(|_, cx| {
        ws.update(cx, |w, cx| w.eject(&photos, cx));
        second.update(cx, |w, cx| w.eject(&photos, cx));
    });
    settle_until(&ws, cx, "the eject finished", no_eject_running);

    assert_eq!(test_ejects(), [photos], "one eject for both windows");
}

#[gpui_kit::test]
fn t20_cmd_e_ejects_a_share_opened_through_a_symlink(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let (ws, cx) = open(cx, &env);
    let photos = mounted_photos(&ws, cx, &env);
    let link = env.root.join("photos-link");
    std::os::unix::fs::symlink(&photos, &link).unwrap();
    ws.update(cx, |w, cx| w.navigate(link.join("sub"), cx));
    settle_until(&ws, cx, "location resolved", |cx| resolved_location(&ws, cx).is_some());

    keys(&ws, cx, "cmd-e");
    settle_until(&ws, cx, "moved home", |cx| location(&ws, cx) == home(&env));
    assert_eq!(test_ejects(), [photos]);
}

#[gpui_kit::test]
fn t20_the_location_is_resolved_once_per_navigation_not_per_frame(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let (ws, cx) = open(cx, &env);
    let folder = env.work().join("resolved-once");
    std::fs::create_dir(&folder).unwrap();
    ws.update(cx, |w, cx| w.navigate(folder.clone(), cx));
    settle_until(&ws, cx, "location resolved", |cx| resolved_location(&ws, cx).is_some());

    for _ in 0..5 {
        cx.update(|window, cx| window.render_frame(cx));
    }
    assert_eq!(crate::ui::remote::network::test_resolves::count(&folder), 1, "resolved at the navigation only");
}

#[gpui_kit::test]
fn t20_a_stalled_resolve_runs_once_per_tab_and_the_newest_location_wins(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let (ws, cx) = open(cx, &env);
    let [a, b, c] = ["stall-a", "stall-b", "stall-c"].map(|name| env.work().join(name));
    for dir in [&a, &b, &c] {
        std::fs::create_dir(dir).unwrap();
    }
    let resolves = crate::ui::remote::network::test_resolves::count;
    // Released even when an assert fails, so no resolve thread outlives the test.
    struct Release;
    impl Drop for Release {
        fn drop(&mut self) {
            crate::ui::remote::network::test_resolves::hold(false);
        }
    }
    let release = Release;
    crate::ui::remote::network::test_resolves::hold(true);

    ws.update(cx, |w, cx| w.navigate(a.clone(), cx));
    let deadline = Instant::now() + Duration::from_secs(5);
    while resolves(&a) == 0 {
        assert!(Instant::now() < deadline, "the resolve of a started");
        std::thread::sleep(Duration::from_millis(10));
    }
    ws.update(cx, |w, cx| w.navigate(b.clone(), cx));
    ws.update(cx, |w, cx| w.navigate(c.clone(), cx));
    settle(&ws, cx);
    assert_eq!((resolves(&b), resolves(&c)), (0, 0), "no second resolve while one is stalled");

    drop(release);
    settle_until(&ws, cx, "the newest location resolved", |cx| resolved_location(&ws, cx).as_ref() == Some(&c));
    assert_eq!([resolves(&a), resolves(&b), resolves(&c)], [1, 0, 1], "b was skipped");
}

#[gpui_kit::test]
fn t20_a_location_linked_into_a_share_works_on_the_network_pool_and_is_not_watched(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let share_dir = env.root.join("share");
    std::fs::create_dir(&share_dir).unwrap();
    // The mount table is process-wide: Env's lock keeps other UI tests out while it is fixed.
    struct KernelMounts;
    impl Drop for KernelMounts {
        fn drop(&mut self) {
            wayfold_core::fs::use_fixed_mounts(None);
        }
    }
    let root = Mount { path: "/".into(), fs_type: "apfs".into(), local: true, ejectable: false, ..share("root", "") };
    wayfold_core::fs::use_fixed_mounts(Some(vec![root, Mount { path: share_dir.clone(), ..share("share", "//me@nas/share") }]));
    let _reset = KernelMounts;
    let (ws, cx) = open(cx, &env);
    settle_until(&ws, cx, "a local location is watched once resolved", |cx| ws.read_with(cx, |w, _| w.watched.contains(&env.work())));

    let link = env.work().join("share-link");
    std::os::unix::fs::symlink(&share_dir, &link).unwrap();
    ws.update(cx, |w, cx| w.navigate(link.clone(), cx));
    settle_until(&ws, cx, "location resolved", |cx| resolved_location(&ws, cx).is_some());

    ws.read_with(cx, |w, _| {
        let on = |path: &std::path::Path, pool: &'static Pool| std::ptr::eq(w.pool_for(path), pool);
        assert!(on(&link, pool::remote()) && on(&link.join("a.txt"), pool::remote()), "the share's isolated pool");
        assert!(on(&env.root.join("home"), pool::local()), "an unrelated local folder");
        assert!(!w.watched.contains(&link), "watching would stat the share on the UI thread");
    });
}

fn resolved_location(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> Option<PathBuf> {
    ws.read_with(cx, |w, _| w.tab().resolved_location.clone())
}

#[gpui_kit::test]
fn t20_back_after_an_eject_skips_the_folders_in_the_share(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let (ws, cx) = open(cx, &env);
    let photos = mounted_photos(&ws, cx, &env);
    ws.update(cx, |w, cx| {
        w.navigate(photos.clone(), cx);
        w.navigate(photos.join("sub"), cx);
    });
    settle(&ws, cx);

    ws.update(cx, |w, cx| w.eject(&photos, cx));
    settle_until(&ws, cx, "moved home", |cx| location(&ws, cx) == home(&env));
    keys(&ws, cx, "cmd-[");
    settle(&ws, cx);

    assert_eq!(location(&ws, cx), env.work(), "Back skips the ejected share");
    assert!(ws.read_with(cx, |w, _| w.tab().forward.iter().all(|p| !p.starts_with(&photos))));
}
