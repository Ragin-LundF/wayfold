//! Full Disk Access help (feature-wave 03, FDA-2..FDA-4). `Env` turns the FDA seam on (as granted):
//! the state is scripted and System Settings, Finder and relaunch are only recorded, never opened. The
//! permission errors are real ones from a read-only (or unreadable) temp folder.
//! "Quit & Reopen" is never clicked: it quits, and the test platform crashes on quit.

use super::harness::{Env, dialog_open, keys, open, settle, settle_until};
use super::transfers::{paused_transfer, put_on_clipboard, wait_state};
use crate::ui::browser::clipboard::ClipMode;
use crate::ui::shell::workspace::Workspace;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{Entity, TestAppContext, VisualTestContext};
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use wayfold_core::ops::TransferState;
use wayfold_core::platform::{FULL_DISK_ACCESS_URL, script_test_fda, test_fda_opened};

/// Restores the folder's mode on drop, so a failing assertion never leaves a locked temp folder.
pub(in crate::ui_tests) struct Locked(PathBuf);

impl Locked {
    /// `None` when the mode does not lock (running as root): the test then has nothing to prove.
    pub(in crate::ui_tests) fn new(dir: &Path, mode: u32) -> Option<Self> {
        std::fs::create_dir_all(dir).unwrap();
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(mode)).unwrap();
        let locked = Self(dir.to_owned());
        if std::fs::write(dir.join("probe"), b"x").is_ok() {
            eprintln!("skipped: running as root");
            return None;
        }
        Some(locked)
    }
}

impl Drop for Locked {
    fn drop(&mut self) {
        let _ = std::fs::set_permissions(&self.0, std::fs::Permissions::from_mode(0o755));
    }
}

/// An `Env` where WayFold lacks Full Disk Access and runs outside an app bundle.
fn env_without_fda(files: &[&str]) -> Env {
    let env = Env::new(files);
    script_test_fda(false, None);
    env
}

pub(in crate::ui_tests) fn shown(cx: &mut VisualTestContext, id: &'static str) -> bool {
    cx.update(|window, cx| {
        window.render_frame(cx);
        window.try_find(id).is_some()
    })
}

pub(in crate::ui_tests) fn click(ws: &Entity<Workspace>, cx: &mut VisualTestContext, id: &'static str) {
    cx.update(|window, cx| window.click(id, cx));
    settle(ws, cx);
}

pub(in crate::ui_tests) fn status(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> String {
    ws.read_with(cx, |w, _| w.status.as_deref().unwrap_or_default().to_owned())
}

/// Pastes `work/a.txt` into the read-only `out` folder; transfer `ix` fails with "Permission denied".
pub(in crate::ui_tests) fn paste_denied(ws: &Entity<Workspace>, cx: &mut VisualTestContext, env: &Env, ix: usize) {
    put_on_clipboard(ws, cx, ClipMode::Copy, env.work().join("a.txt"));
    keys(ws, cx, "cmd-v");
    wait_state(ws, cx, ix, TransferState::Failed);
}

/// Opens `out` (read-only) for the pastes; `None` when running as root.
fn locked_out(ws: &Entity<Workspace>, cx: &mut VisualTestContext, env: &Env) -> Option<Locked> {
    let locked = Locked::new(&env.work().join("out"), 0o555)?;
    let out = locked.0.clone();
    ws.update(cx, |w, cx| w.navigate(out, cx));
    settle(ws, cx);
    Some(locked)
}

#[gpui_kit::test]
fn fda2_the_first_permission_error_opens_the_card_once_and_every_one_offers_the_button(cx: &mut TestAppContext) {
    let env = env_without_fda(&["a.txt"]);
    let (ws, cx) = open(cx, &env);
    let Some(_locked) = locked_out(&ws, cx, &env) else { return };
    assert!(!dialog_open(cx) && !shown(cx, "status-fda"), "nothing is offered before an error");

    paste_denied(&ws, cx, &env, 0);
    assert!(status(&ws, cx).contains("error"), "the failure stays in the status: {}", status(&ws, cx));
    assert!(shown(cx, "status-fda"), "the status carries Grant Full Disk Access…");
    assert!(dialog_open(cx) && shown(cx, "fda-steps-dev"), "the first permission error opens the card");

    keys(&ws, cx, "escape");
    assert!(!dialog_open(cx), "Esc closes the card");

    paste_denied(&ws, cx, &env, 1);
    assert!(!dialog_open(cx), "a second permission error opens no second card");
    assert!(shown(cx, "status-fda"), "but the button is there again");

    ws.update(cx, |w, cx| w.notify_status("Done", cx));
    assert!(!shown(cx, "status-fda"), "another status hides the button");

    paste_denied(&ws, cx, &env, 2);
    click(&ws, cx, "status-fda");
    assert!(dialog_open(cx), "the button opens the card at any time");
    click(&ws, cx, "fda-close");
    assert!(!dialog_open(cx), "Close closes the card");
}

#[gpui_kit::test]
fn fda2_a_denied_trash_offers_the_button_with_its_failure_status(cx: &mut TestAppContext) {
    let env = env_without_fda(&["a.txt"]);
    std::fs::create_dir(env.work().join("out")).unwrap();
    std::fs::write(env.work().join("out/b.txt"), b"x").unwrap();
    let (ws, cx) = open(cx, &env);
    let Some(_locked) = locked_out(&ws, cx, &env) else { return };

    keys(&ws, cx, "down cmd-backspace");
    settle_until(&ws, cx, "the trash fails", |cx| status(&ws, cx).starts_with("1 failed"));
    assert!(shown(cx, "status-fda"), "the failure status carries the button");
    assert!(dialog_open(cx), "and the card opens");
}

#[gpui_kit::test]
fn fda2_with_full_disk_access_a_permission_error_stays_a_plain_error(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let (ws, cx) = open(cx, &env);
    let Some(_locked) = locked_out(&ws, cx, &env) else { return };

    paste_denied(&ws, cx, &env, 0);
    assert!(status(&ws, cx).contains("error"));
    assert!(!dialog_open(cx), "no card");
    assert!(!shown(cx, "status-fda"), "no button");
}

#[gpui_kit::test]
fn fda2_an_unreadable_folder_offers_the_button_in_the_listing_and_opens_the_card(cx: &mut TestAppContext) {
    let env = env_without_fda(&["a.txt"]);
    let (ws, cx) = open(cx, &env);
    let Some(locked) = Locked::new(&env.work().join("closed"), 0o000) else { return };
    let closed = locked.0.clone();
    ws.update(cx, |w, cx| w.navigate(closed, cx));
    settle_until(&ws, cx, "the card", dialog_open);

    keys(&ws, cx, "escape");
    assert!(shown(cx, "listing-fda"), "the listing error offers Grant Full Disk Access…");
    click(&ws, cx, "listing-fda");
    assert!(dialog_open(cx), "the listing button opens the card");
}

#[gpui_kit::test]
fn fda3_the_card_turns_to_quit_and_reopen_once_granted_on_window_activation(cx: &mut TestAppContext) {
    let env = env_without_fda(&["a.txt"]);
    let bundle = PathBuf::from("/Applications/WayFold.app");
    script_test_fda(false, Some(bundle.clone()));
    let (ws, cx) = open(cx, &env);
    let Some(_locked) = locked_out(&ws, cx, &env) else { return };
    paste_denied(&ws, cx, &env, 0);
    assert!(shown(cx, "fda-steps-app") && shown(cx, "fda-reveal"), "an app gets its steps and Show in Finder");
    assert!(!shown(cx, "fda-relaunch") && !shown(cx, "fda-granted"));

    click(&ws, cx, "fda-reveal");
    click(&ws, cx, "fda-open-settings");
    assert_eq!(test_fda_opened(), [format!("reveal {}", bundle.display()), format!("open {FULL_DISK_ACCESS_URL}")]);
    assert!(dialog_open(cx), "the card stays open meanwhile");

    script_test_fda(true, Some(bundle));
    cx.deactivate_window();
    cx.update(|window, _| window.activate_window());
    settle(&ws, cx);
    assert!(shown(cx, "fda-granted") && shown(cx, "fda-relaunch"), "granted: Quit & Reopen shows");
    assert!(!shown(cx, "fda-steps-app"));
    assert!(!shown(cx, "status-fda"), "once granted the status no longer offers FDA");
}

#[gpui_kit::test]
fn fda3_a_build_outside_an_app_hides_show_in_finder_and_quit_and_reopen(cx: &mut TestAppContext) {
    let env = env_without_fda(&["a.txt"]);
    let (ws, cx) = open(cx, &env);
    let Some(_locked) = locked_out(&ws, cx, &env) else { return };
    paste_denied(&ws, cx, &env, 0);
    assert!(shown(cx, "fda-steps-dev"), "the steps name the terminal or the binary");
    assert!(!shown(cx, "fda-reveal"));

    script_test_fda(true, None);
    cx.executor().advance_clock(std::time::Duration::from_secs(2));
    settle(&ws, cx);
    assert!(shown(cx, "fda-granted"), "the 2 s poll sees the grant without activation: restart text");
    assert!(!shown(cx, "fda-relaunch"), "no Quit & Reopen without an app");
}

#[gpui_kit::test]
fn fda3_while_transfers_run_the_granted_card_asks_to_wait_instead_of_quit_and_reopen(cx: &mut TestAppContext) {
    let (_env, _out, ws, cx) = paused_transfer(cx);
    script_test_fda(true, Some(PathBuf::from("/Applications/WayFold.app")));
    let own = Some(ws.downgrade());
    cx.update(|window, cx| crate::ui::fileops::fda::open_card(own, window, cx));
    settle(&ws, cx);
    assert!(shown(cx, "fda-wait-transfers"), "a paused transfer still runs: wait first");
    assert!(!shown(cx, "fda-relaunch"), "quitting now would stop it");

    ws.read_with(cx, |w, _| w.transfers[0].handle.cancel());
    wait_state(&ws, cx, 0, TransferState::Cancelled);
    assert!(shown(cx, "fda-relaunch") && !shown(cx, "fda-wait-transfers"), "no transfer left: Quit & Reopen");
}

fn fda_state_label(cx: &mut VisualTestContext) -> String {
    cx.update(|window, cx| {
        window.render_frame(cx);
        window.find("settings-fda-state").label().unwrap_or_default().to_owned()
    })
}

#[gpui_kit::test]
fn fda4_settings_general_shows_the_state_and_opens_system_settings(cx: &mut TestAppContext) {
    let env = env_without_fda(&["a.txt"]);
    let (ws, cx) = open(cx, &env);
    keys(&ws, cx, "cmd-, cmd-1");
    assert_eq!(fda_state_label(cx), "Full Disk Access: Not granted");

    script_test_fda(true, None);
    keys(&ws, cx, "cmd-2 cmd-1");
    assert_eq!(fda_state_label(cx), "Full Disk Access: Granted", "re-checked when General is shown");

    script_test_fda(false, None);
    cx.deactivate_window();
    cx.update(|window, _| window.activate_window());
    settle(&ws, cx);
    assert_eq!(fda_state_label(cx), "Full Disk Access: Not granted", "re-checked on window activation");

    // The row lies below the fold of the scrolling body: reach it by keyboard, as a user would.
    let mut presses = 0;
    while cx.update(|window, cx| {
        window.render_frame(cx);
        window.find("settings-fda-open").focused()
    }) != Some(true)
    {
        assert!(presses < 60, "Tab never reached Open System Settings");
        keys(&ws, cx, "tab");
        presses += 1;
    }
    // Key down and up: a focused button is pressed on key up.
    cx.update(|window, cx| window.press("space", cx));
    settle(&ws, cx);
    assert_eq!(test_fda_opened(), [format!("open {FULL_DISK_ACCESS_URL}")]);
}

#[gpui_kit::test]
fn fda2_a_status_with_the_grant_button_stays(cx: &mut TestAppContext) {
    let env = env_without_fda(&["a.txt"]);
    let (ws, cx) = open(cx, &env);
    ws.update(cx, |w, cx| {
        w.status = Some("Permission denied".into());
        w.status_fda = w.status.clone();
        cx.notify();
    });
    cx.executor().advance_clock(crate::ui::shell::workspace::STATUS_FOR * 2);
    settle(&ws, cx);
    assert_eq!(status(&ws, cx), "Permission denied");
    assert!(shown(cx, "status-fda"));
}
