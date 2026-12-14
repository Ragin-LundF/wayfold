//! "Retry as administrator…" (spec next-wave 04, NW-35). `Env` turns the admin seam on: confirmed
//! operations are recorded with their canonical paths and never ask for a password. The permission
//! errors are real ones from a read-only temp folder.

use super::fda::{Locked, click, paste_denied, shown, status};
use super::harness::{Env, dialog_open, keys, open, settle, settle_until};
use super::transfers::wait_state;
use crate::app::actions::NewFolder;
use crate::ui::browser::clipboard::{ClipMode, FileClipboard};
use crate::ui::shell::workspace::Workspace;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{Entity, SharedString, TestAppContext, VisualTestContext};
use std::path::PathBuf;
use wayfold_core::ops::TransferState;
use wayfold_core::platform::admin::{AdminOp, AdminOutcome, PROTECTED, script_test_admin, test_admin_ops};

/// Shows `folder` (read-only); `None` when running as root.
fn show_locked(ws: &Entity<Workspace>, cx: &mut VisualTestContext, folder: PathBuf, locked: PathBuf) -> Option<Locked> {
    let locked = Locked::new(&locked, 0o555)?;
    ws.update(cx, |w, cx| w.navigate(folder, cx));
    settle(ws, cx);
    Some(locked)
}

fn wait_for_retry(ws: &Entity<Workspace>, cx: &mut VisualTestContext) {
    settle_until(ws, cx, "Retry as administrator… shows", |cx| shown(cx, "status-admin"));
}

fn op_line(cx: &mut VisualTestContext, ix: usize) -> String {
    cx.update(|window, cx| {
        window.render_frame(cx);
        window.find(("admin-op", ix)).label().map(|l| l.to_string()).unwrap_or_default()
    })
}

/// Reaches Continue with Tab and presses it, as a keyboard user would.
fn confirm_by_keyboard(ws: &Entity<Workspace>, cx: &mut VisualTestContext) {
    let mut presses = 0;
    while cx.update(|window, cx| {
        window.render_frame(cx);
        window.find(SharedString::from("admin-confirm")).focused()
    }) != Some(true)
    {
        assert!(presses < 10, "Tab never reached Continue");
        keys(ws, cx, "tab");
        presses += 1;
    }
    cx.update(|window, cx| window.press("space", cx));
    settle(ws, cx);
}

#[gpui_kit::test]
fn nw35_a_denied_copy_offers_the_retry_and_runs_only_after_continue(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let out = env.work().join("out");
    std::fs::create_dir(&out).unwrap();
    std::os::unix::fs::symlink(&out, env.work().join("link")).unwrap();
    let (ws, cx) = open(cx, &env);
    // Shown through a link: the confirm and the recorded operation name the real folder.
    let Some(_locked) = show_locked(&ws, cx, env.work().join("link"), out.clone()) else { return };

    paste_denied(&ws, cx, &env, 0);
    wait_for_retry(&ws, cx);
    assert!(status(&ws, cx).contains("error"), "the failure stays in the status: {}", status(&ws, cx));

    click(&ws, cx, "status-admin");
    assert!(dialog_open(cx));
    let src = env.work().join("a.txt");
    assert_eq!(op_line(cx, 0), format!("Copy “{}” into “{}”", src.display(), out.display()), "the confirm names the real folder");
    keys(&ws, cx, "escape");
    assert!(!dialog_open(cx), "Esc closes the confirm");
    click(&ws, cx, "status-admin");
    click(&ws, cx, "admin-cancel");
    assert!(!dialog_open(cx));
    click(&ws, cx, "status-admin");
    keys(&ws, cx, "enter");
    assert!(!dialog_open(cx), "Return without a focused button closes the confirm");
    assert!(test_admin_ops().is_empty(), "Esc, Cancel and a bare Return run nothing: {:?}", test_admin_ops());

    click(&ws, cx, "status-admin");
    confirm_by_keyboard(&ws, cx);
    settle_until(&ws, cx, "the retry finishes", |cx| status(&ws, cx).contains("owned by root"));
    assert_eq!(test_admin_ops(), [AdminOp::Copy { src, dest_dir: out }]);
    assert!(!shown(cx, "status-admin"), "the result replaces the offer");
}

#[gpui_kit::test]
fn nw35_a_denied_move_of_two_items_stops_at_a_cancelled_password(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let (from, out) = (env.work().join("from"), env.work().join("out"));
    std::fs::create_dir_all(&out).unwrap();
    std::fs::create_dir(&from).unwrap();
    for name in ["a.txt", "b.txt"] {
        std::fs::write(from.join(name), b"x").unwrap();
    }
    std::os::unix::fs::symlink(&from, env.work().join("from-link")).unwrap();
    std::os::unix::fs::symlink(&out, env.work().join("out-link")).unwrap();
    let (ws, cx) = open(cx, &env);
    let Some(_locked) = show_locked(&ws, cx, env.work().join("out-link"), out.clone()) else { return };
    // Cut through a link too: the operations name the real source and destination folders.
    let sources = ["a.txt", "b.txt"].map(|n| env.work().join("from-link").join(n));
    ws.update(cx, |w, _| {
        w.clipboard = Some(FileClipboard { mode: ClipMode::Cut, sources: sources.into(), revision: 1, pasteboard_change: None })
    });
    keys(&ws, cx, "cmd-v");
    wait_state(&ws, cx, 0, TransferState::Failed);
    wait_for_retry(&ws, cx);

    script_test_admin(Ok(AdminOutcome::Cancelled));
    click(&ws, cx, "status-admin");
    assert_eq!(op_line(cx, 1), format!("Move “{}” into “{}”", from.join("b.txt").display(), out.display()));
    click(&ws, cx, "admin-confirm");
    settle_until(&ws, cx, "the retry ends", |cx| status(&ws, cx).starts_with("Cancelled"));
    assert_eq!(status(&ws, cx), "Cancelled; nothing was changed");
    assert_eq!(test_admin_ops(), [AdminOp::Move { src: from.join("a.txt"), dest_dir: out }], "the cancel stops the second item");
}

#[gpui_kit::test]
fn nw35_a_denied_rename_retries_the_same_name_and_a_cancelled_password_changes_nothing(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let out = env.work().join("out");
    std::fs::create_dir(&out).unwrap();
    std::fs::write(out.join("b.txt"), b"x").unwrap();
    let (ws, cx) = open(cx, &env);
    let Some(_locked) = show_locked(&ws, cx, out.clone(), out.clone()) else { return };

    keys(&ws, cx, "down enter");
    assert!(dialog_open(cx), "Rename dialog opened");
    keys(&ws, cx, "cmd-a");
    cx.simulate_input("it's; new.txt");
    keys(&ws, cx, "enter");
    wait_for_retry(&ws, cx);

    script_test_admin(Ok(AdminOutcome::Cancelled));
    click(&ws, cx, "status-admin");
    click(&ws, cx, "admin-confirm");
    settle_until(&ws, cx, "the retry ends", |cx| status(&ws, cx).starts_with("Cancelled"));
    assert_eq!(status(&ws, cx), "Cancelled; nothing was changed");
    assert_eq!(test_admin_ops(), [AdminOp::Rename { path: out.join("b.txt"), new_name: "it's; new.txt".into() }]);
}

#[gpui_kit::test]
fn nw35_a_denied_new_folder_offers_the_retry_and_shows_a_failure(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let out = env.work().join("out");
    let (ws, cx) = open(cx, &env);
    let Some(_locked) = show_locked(&ws, cx, out.clone(), out.clone()) else { return };

    cx.dispatch_action(NewFolder);
    keys(&ws, cx, "enter");
    wait_for_retry(&ws, cx);
    assert!(status(&ws, cx).starts_with("Could not create"));
    script_test_admin(Err("mkdir: x: Operation not permitted".into()));
    click(&ws, cx, "status-admin");
    click(&ws, cx, "admin-confirm");
    settle_until(&ws, cx, "the retry ends", |cx| status(&ws, cx).starts_with("Could not finish"));
    assert_eq!(status(&ws, cx), "Could not finish as administrator: mkdir: x: Operation not permitted");
    assert_eq!(test_admin_ops(), [AdminOp::NewFolder { parent: out, name: "untitled folder".into() }]);
}

#[gpui_kit::test]
fn nw35_no_button_for_a_protected_or_a_writable_folder(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let (ws, cx) = open(cx, &env);
    let src = env.work().join("a.txt");

    ws.update(cx, |w, cx| {
        w.notify_status("1 failed: Permission denied", cx);
        w.offer_admin(vec![AdminOp::Copy { src: src.clone(), dest_dir: "/System/Library".into() }], cx);
    });
    settle(&ws, cx);
    assert_eq!(status(&ws, cx), format!("1 failed: Permission denied. {PROTECTED}"));
    assert!(!shown(cx, "status-admin"), "macOS protects the folder even from root");

    // A writable folder that still refused (privacy protection): an administrator would not help.
    ws.update(cx, |w, cx| {
        w.notify_status("1 failed: Operation not permitted", cx);
        w.offer_admin(vec![AdminOp::Copy { src, dest_dir: env.work() }], cx);
    });
    settle(&ws, cx);
    assert!(!shown(cx, "status-admin"));
}
