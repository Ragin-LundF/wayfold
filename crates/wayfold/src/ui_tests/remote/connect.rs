//! Spec 10 T8/T14: the Connect to Server dialog's recent and saved list, and mounting from it. `connect_to_server` is always
//! the test seam (`platform::use_test_connect`, set by `Env`): nothing is opened or mounted.

use super::harness::{Env, dialog_open, keys, open, settle, settle_until};
use crate::ui::remote::connect::{ConnectView, label_remove_server, label_server_row, label_star, last_used_text};
use crate::ui::shell::workspace::Workspace;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{Entity, SharedString, TestAppContext, VisualTestContext};
use wayfold_core::platform::{ConnectOutcome, script_test_connect, test_connects};
use wayfold_core::remote::servers::ServerEntry;

/// Two synthetic entries: a saved AFP server and a recent SMB share.
const STORED: &str = r#"{"entries":[
    {"url":"smb://alpha.local/share","name":"alpha.local","last_used":1,"saved":false},
    {"url":"afp://mac-mini","name":"mac-mini","last_used":2,"saved":true}
]}"#;

const ALPHA_ROW: &str = "server-row-smb://alpha.local/share";
const MAC_ROW: &str = "server-row-afp://mac-mini";

fn open_connect(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> Entity<ConnectView> {
    keys(ws, cx, "cmd-shift-k");
    assert!(dialog_open(cx), "Cmd+Shift+K opens Connect to Server");
    ws.read_with(cx, |w, _| w.dialog_view.as_ref().and_then(|v| v.upgrade()))
        .and_then(|v| v.downcast::<ConnectView>().ok())
        .expect("the dialog shows a ConnectView")
}

/// Replaces the address field's text, as a user selecting all and typing does.
fn type_address(ws: &Entity<Workspace>, cx: &mut VisualTestContext, text: &str) {
    keys(ws, cx, "cmd-a backspace");
    cx.simulate_input(text);
    settle(ws, cx);
}

fn click(ws: &Entity<Workspace>, cx: &mut VisualTestContext, id: &str) {
    cx.update(|window, cx| window.click(SharedString::from(id.to_string()), cx));
    settle(ws, cx);
}

fn shown(cx: &mut VisualTestContext, id: &str) -> bool {
    cx.update(|window, _| window.try_find(SharedString::from(id.to_string())).is_some())
}

/// Key down and up: a focused button is pressed on key up.
fn press(ws: &Entity<Workspace>, cx: &mut VisualTestContext, key: &str) {
    cx.update(|window, cx| window.press(key, cx));
    settle(ws, cx);
}

fn focused(cx: &mut VisualTestContext, id: &str) -> bool {
    cx.update(|window, _| window.try_find(SharedString::from(id.to_string())).and_then(|e| e.focused())) == Some(true)
}

fn servers_json(env: &Env) -> String {
    std::fs::read_to_string(env.root.join("data/servers.json")).unwrap_or_default()
}

fn urls(view: &Entity<ConnectView>, cx: &mut VisualTestContext) -> Vec<(String, bool)> {
    view.read_with(cx, |v, cx| v.servers(cx).entries().iter().map(|e| (e.url.clone(), e.saved)).collect())
}

#[gpui_kit::test]
fn t8_a_successful_connect_is_kept_without_the_password_and_listed_after_reopening(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let (ws, cx) = open(cx, &env);

    open_connect(&ws, cx);
    assert!(!shown(cx, "server-list"), "first use shows no list");
    assert!(shown(cx, "server-hint"), "first use shows the example hint");

    // A rejected address keeps the dialog open and records nothing.
    type_address(&ws, cx, "file:///etc");
    keys(&ws, cx, "enter");
    assert!(dialog_open(cx), "a rejected address keeps the dialog open");
    assert!(test_connects().is_empty());

    type_address(&ws, cx, "smb://user:secret@nas/share");
    keys(&ws, cx, "enter");
    assert!(!dialog_open(cx), "a successful connect closes the dialog");
    assert_eq!(test_connects(), ["smb://user:secret@nas/share"], "macOS still gets the typed address");
    settle_until(&ws, cx, "servers.json written", |_| servers_json(&env).contains("smb://user@nas/share"));
    assert!(!servers_json(&env).contains("secret"), "the password reached servers.json");

    let view = open_connect(&ws, cx);
    assert_eq!(urls(&view, cx), [("smb://user@nas/share".to_string(), false)]);
    assert!(shown(cx, "server-row-smb://user@nas/share"), "the recorded server is listed after reopening");
}

#[gpui_kit::test]
fn t8_click_fills_the_field_and_double_click_connects(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    std::fs::write(env.root.join("data/servers.json"), STORED).unwrap();
    let (ws, cx) = open(cx, &env);
    let view = open_connect(&ws, cx);
    assert_eq!(urls(&view, cx), [("afp://mac-mini".to_string(), true), ("smb://alpha.local/share".to_string(), false)]);

    click(&ws, cx, "server-row-smb://alpha.local/share");
    assert_eq!(view.read_with(cx, |v, cx| v.address(cx)), "smb://alpha.local/share");
    assert!(dialog_open(cx) && test_connects().is_empty(), "a single click only fills the field");

    cx.update(|window, cx| window.double_click("server-row-afp://mac-mini", cx));
    settle(&ws, cx);
    assert_eq!(test_connects(), ["afp://mac-mini"]);
    assert!(!dialog_open(cx), "a double-click connects and closes the dialog");
}

#[gpui_kit::test]
fn t8_typing_filters_the_list_and_hides_it_when_nothing_matches(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    std::fs::write(env.root.join("data/servers.json"), STORED).unwrap();
    let (ws, cx) = open(cx, &env);
    open_connect(&ws, cx);
    assert!(shown(cx, ALPHA_ROW) && shown(cx, MAC_ROW), "the default smb:// filters nothing");

    type_address(&ws, cx, "ALPHA");
    assert!(shown(cx, ALPHA_ROW) && !shown(cx, MAC_ROW), "only alpha matches, case ignored");

    type_address(&ws, cx, "afp://");
    assert!(shown(cx, ALPHA_ROW) && shown(cx, MAC_ROW), "a bare scheme filters nothing");

    type_address(&ws, cx, "nothing-like-this");
    assert!(!shown(cx, "server-list"), "no match hides the list");
}

#[gpui_kit::test]
fn t8_star_and_remove_change_the_list_and_the_file(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    std::fs::write(env.root.join("data/servers.json"), STORED).unwrap();
    let (ws, cx) = open(cx, &env);
    let view = open_connect(&ws, cx);

    click(&ws, cx, "server-star-smb://alpha.local/share");
    assert_eq!(view.read_with(cx, |v, cx| v.address(cx)), "smb://", "the star does not fill the field");
    assert_eq!(urls(&view, cx), [("smb://alpha.local/share".to_string(), true), ("afp://mac-mini".to_string(), true)]);
    settle_until(&ws, cx, "star saved", |_| servers_json(&env).matches("\"saved\": true").count() == 2);

    click(&ws, cx, "server-star-smb://alpha.local/share");
    assert_eq!(urls(&view, cx), [("afp://mac-mini".to_string(), true), ("smb://alpha.local/share".to_string(), false)]);

    click(&ws, cx, "server-remove-afp://mac-mini");
    assert_eq!(urls(&view, cx), [("smb://alpha.local/share".to_string(), false)]);
    assert!(dialog_open(cx) && test_connects().is_empty(), "remove neither closes nor connects");
    settle_until(&ws, cx, "removal saved", |_| !servers_json(&env).contains("mac-mini"));
    assert!(servers_json(&env).contains("\"saved\": false"), "the unstar was saved before the removal");
}

#[gpui_kit::test]
fn t8_star_and_remove_work_by_keyboard(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    std::fs::write(env.root.join("data/servers.json"), STORED).unwrap();
    let (ws, cx) = open(cx, &env);
    let view = open_connect(&ws, cx);

    keys(&ws, cx, "tab");
    assert!(focused(cx, "server-star-afp://mac-mini"), "Tab from the field reaches the first star");
    press(&ws, cx, "space");
    assert_eq!(urls(&view, cx), [("afp://mac-mini".to_string(), false), ("smb://alpha.local/share".to_string(), false)]);
    assert!(focused(cx, "server-star-afp://mac-mini"), "the star keeps focus after its row moved");

    keys(&ws, cx, "tab");
    assert!(focused(cx, "server-remove-afp://mac-mini"), "Tab moves on to the row's remove button");
    press(&ws, cx, "enter");
    assert_eq!(urls(&view, cx), [("smb://alpha.local/share".to_string(), false)]);
    assert!(dialog_open(cx) && test_connects().is_empty(), "Return on remove neither closes nor connects");
    let address = view.read_with(cx, |v, cx| v.address_focus(cx));
    assert!(cx.update(|window, _| address.is_focused(window)), "focus returns to the address field after a removal");
}

#[test]
fn t8_row_labels_and_last_used_texts() {
    let e = ServerEntry {
        url: "smb://nas".into(),
        name: "nas".into(),
        last_used: 0,
        saved: false,
        alias: None,
        connection: None,
        key_file: None,
    };
    assert_eq!(label_server_row(&e, "today"), "nas, smb://nas, not saved, last used today");
    assert_eq!(label_server_row(&ServerEntry { saved: true, ..e }, "today"), "nas, smb://nas, saved");
    assert_eq!(label_star("nas", false), "Save nas to the sidebar");
    assert_eq!(label_star("nas", true), "Remove nas from the sidebar");
    assert_eq!(label_remove_server("nas"), "Remove nas from recent servers");

    let now = 100 * 86_400;
    let ago = |secs: u64| last_used_text(now - secs, now);
    assert_eq!(
        [ago(59), ago(60), ago(3599), ago(3600), ago(86_400), ago(3 * 86_400), ago(8 * 86_400)],
        ["just now", "1 min ago", "59 min ago", "today", "yesterday", "3 days ago", "last week"]
    );
    assert_eq!(ago(30 * 86_400).len(), "2026-01-01".len(), "older entries show a date");
}

#[gpui_kit::test]
fn t14_a_share_mounted_from_the_dialog_opens_in_the_current_tab(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let mount_point = env.root.join("mnt/share");
    std::fs::create_dir_all(&mount_point).unwrap();
    script_test_connect(ConnectOutcome::Mounted(vec![mount_point.clone()]));
    let (ws, cx) = open(cx, &env);

    open_connect(&ws, cx);
    type_address(&ws, cx, "smb://nas/share");
    keys(&ws, cx, "enter");

    assert!(!dialog_open(cx), "the dialog closes so macOS's sign-in is not hidden behind it");
    settle_until(&ws, cx, "the mount point opens", |cx| ws.read_with(cx, |w, _| w.tab().location == mount_point));
}

#[gpui_kit::test]
fn t14_a_failed_mount_from_the_dialog_goes_to_the_status_line_and_is_not_recorded(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    script_test_connect(ConnectOutcome::Failed("Could not connect: Permission denied".into()));
    let (ws, cx) = open(cx, &env);

    open_connect(&ws, cx);
    type_address(&ws, cx, "smb://nas/share");
    keys(&ws, cx, "enter");

    let status = ws.read_with(cx, |w, _| w.status.as_ref().map(ToString::to_string));
    assert_eq!(status.as_deref(), Some("Could not connect: Permission denied"));
    assert!(!servers_json(&env).contains("nas"), "only a mounted share is recorded");
}
