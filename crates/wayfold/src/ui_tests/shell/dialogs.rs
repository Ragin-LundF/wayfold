//! TH-15: every dialog opens in the shared chrome under a dark (Ink) and a light (Linen) theme without
//! panicking, and its main action is a `primary` button, which the theme fills with the accent.

use super::harness::{Env, dialog_open, keys, open, settle, settle_until};
use crate::app::actions::*;
use crate::app::settings_model::{Accent, Settings, Theme};
use crate::ui::shell::theme::{self, Palette, palette};
use crate::ui::shell::workspace::Workspace;
use crate::ui_tests::remote::sftp_connect::{connect, install, is_credentials, pre_trust, wait_for};
use gpui_kit::SharedString;
use gpui_kit::component::{ActiveTheme as _, WindowExt as _};
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{Action, Entity, TestAppContext, VisualTestContext};
use std::time::Duration;
use wayfold_core::archive::{self, ArchiveFormat};
use wayfold_core::ops::{self, TransferMode};
use wayfold_core::platform::admin::AdminOp;
use wayfold_core::pool::CancelToken;

/// What opens the dialog, the item selected first and the selector of its primary button (None: the dialog is a
/// list or a sheet without a confirming action).
type DialogCase = (Box<dyn Action>, Option<&'static str>, Option<&'static str>);

fn dialogs() -> Vec<DialogCase> {
    vec![
        (Box::new(About), None, Some("primary-about-close")),
        (Box::new(ShowShortcuts), None, None),
        (Box::new(OpenSettings), None, Some("primary-settings-done")),
        (Box::new(ShowWelcome), None, Some("primary-welcome-done")),
        (Box::new(SelectByPattern), None, Some("primary-select-pattern-ok")),
        (Box::new(NewFolder), None, Some("primary-ok")),
        (Box::new(RenameItem), Some("a.txt"), Some("primary-ok")),
        (Box::new(EditTags), Some("a.txt"), Some("primary-close")),
        (Box::new(ConnectToServer), None, Some("primary-connect")),
        (Box::new(BatchRename), Some("a.txt"), Some("primary-apply")),
        (Box::new(Checksum), Some("a.txt"), Some("primary-checksum-compute")),
        (Box::new(EditPermissions), Some("a.txt"), Some("primary-perm-apply")),
        (Box::new(CreateArchive), Some("a.txt"), Some("primary-arc-create")),
        (Box::new(ExtractArchive), Some("photos.zip"), Some("primary-arc-extract")),
        (Box::new(CompareFolders), None, None),
        (Box::new(OpenWith), Some("a.txt"), None),
        (Box::new(MoveOrCopyTo), Some("a.txt"), None),
        (Box::new(SaveWorkspace), None, Some("primary-workspace-name-ok")),
        (Box::new(Search), None, Some("primary-go")),
        (Box::new(OpenCommandPalette), None, None),
    ]
}

fn select_and_focus(ws: &Entity<Workspace>, cx: &mut VisualTestContext, name: Option<&str>) {
    ws.update_in(cx, |w, window, cx| {
        match name {
            Some(name) => {
                let path = w.tab().location.join(name);
                w.tab_mut().select_only(&path);
            }
            None => w.tab_mut().selection_mut().clear(),
        }
        w.focus_browser(window, cx);
    });
    settle(ws, cx);
}

/// Closes every open dialog and lets the exit transitions end, so focus is back in the browser.
fn close_dialogs(ws: &Entity<Workspace>, cx: &mut VisualTestContext) {
    while dialog_open(cx) {
        cx.update(|window, cx| window.close_dialog(cx));
    }
    cx.executor().advance_clock(Duration::from_secs(1));
    settle(ws, cx);
}

fn use_theme(cx: &mut VisualTestContext, theme: Theme) {
    cx.update(|_, cx| {
        cx.global_mut::<Settings>().theme = theme;
        cx.global_mut::<Settings>().accent = Accent::ThemeDefault;
        theme::apply(cx);
    });
}

/// `selector`: `primary-<button id>`, set by `dialog_chrome::primary_button`.
fn has_primary(cx: &mut VisualTestContext, selector: &'static str) -> bool {
    cx.update(|window, cx| window.render_frame(cx));
    cx.debug_bounds(selector).is_some()
}

#[gpui_kit::test]
fn every_dialog_opens_under_ink_and_linen_with_a_primary_action(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let photos = env.root.join("photos");
    std::fs::create_dir(&photos).unwrap();
    std::fs::write(photos.join("p.txt"), "p").unwrap();
    archive::create_archive(&[photos], &env.work().join("photos.zip"), ArchiveFormat::Zip, false, &CancelToken::new(), &|_| {}).unwrap();
    let (ws, cx) = open(cx, &env);
    assert!(!has_primary(cx, "primary-no-such-button"), "the check can fail");

    for theme in [Theme::Ink, Theme::Linen] {
        use_theme(cx, theme);
        let (p, button_primary) = cx.update(|_, cx| (palette(cx), cx.theme().button_primary));
        assert_eq!(p.paper, Palette::new(theme, Accent::ThemeDefault, false).paper, "{theme:?} is applied");
        assert_eq!(button_primary, p.accent, "{theme:?}: primary buttons are filled with the accent");

        for (action, selected, primary) in dialogs() {
            let name = action.name();
            select_and_focus(&ws, cx, selected);
            cx.update(|window, cx| window.dispatch_action(action, cx));
            settle(&ws, cx);
            assert!(dialog_open(cx), "{theme:?}: {name} opens a dialog");
            if let Some(id) = primary {
                assert!(has_primary(cx, id), "{theme:?}: {name} has the primary button {id}");
            }
            close_dialogs(&ws, cx);
        }

        cx.update(|window, cx| crate::ui::fileops::fda::open_card(None, window, cx));
        settle(&ws, cx);
        // Access is granted in tests, so the card only informs and has no primary action.
        assert!(dialog_open(cx), "{theme:?}: the Full Disk Access card opens");
        close_dialogs(&ws, cx);
    }
}

/// A button with element id `id` is shown (the danger actions, which are not `primary` on purpose).
fn has_button(cx: &mut VisualTestContext, id: &'static str) -> bool {
    cx.update(|window, cx| {
        window.render_frame(cx);
        window.try_find(SharedString::from(id)).is_some()
    })
}

fn assert_opens(ws: &Entity<Workspace>, cx: &mut VisualTestContext, what: String) {
    settle(ws, cx);
    assert!(dialog_open(cx), "{what} opens a dialog");
}

/// The dialogs and alerts that need more than an action to open: questions, sheets and confirms.
#[gpui_kit::test]
fn every_question_and_sheet_opens_under_ink_and_linen(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    for i in 0..11 {
        std::fs::create_dir(env.work().join(format!("d{i:02}"))).unwrap();
    }
    let out = env.root.join("out");
    std::fs::create_dir(&out).unwrap();
    std::fs::write(out.join("a.txt"), "existing").unwrap();
    let a_txt = env.work().join("a.txt");
    let (ws, cx) = open(cx, &env);
    assert!(!has_button(cx, "no-such-button"), "the check can fail");
    install(&env, cx, false);
    pre_trust(&env, "dialogs.test", 22);
    select_and_focus(&ws, cx, None);
    cx.dispatch_action(SaveWorkspace);
    cx.simulate_input("W");
    keys(&ws, cx, "enter");
    close_dialogs(&ws, cx);

    for theme in [Theme::Ink, Theme::Linen] {
        use_theme(cx, theme);

        select_and_focus(&ws, cx, None);
        let favorite = env.work();
        ws.update_in(cx, |w, window, cx| w.confirm_remove_favorite(favorite, "work".into(), window, cx));
        assert_opens(&ws, cx, format!("{theme:?}: Remove from Favorites"));
        close_dialogs(&ws, cx);

        cx.dispatch_action(SelectAll);
        ws.update_in(cx, |w, window, cx| w.open_in_new_window(window, cx));
        assert_opens(&ws, cx, format!("{theme:?}: Open 11 windows"));
        close_dialogs(&ws, cx);

        cx.dispatch_action(ToggleSplit);
        ws.update_in(cx, |w, window, cx| {
            w.navigate(out.clone(), cx);
            w.activate_pane(0, window, cx);
        });
        select_and_focus(&ws, cx, Some("a.txt"));
        cx.dispatch_action(CopyToOtherPane);
        assert_opens(&ws, cx, format!("{theme:?}: Copy to the other pane"));
        close_dialogs(&ws, cx);
        cx.dispatch_action(ToggleSplit);
        settle(&ws, cx);

        let source = a_txt.clone();
        let into = out.clone();
        ws.update_in(cx, |w, window, cx| w.start_transfer(TransferMode::Copy, vec![source], into, window, cx));
        settle_until(&ws, cx, "the conflict question", dialog_open);
        assert!(has_button(cx, "replace"), "{theme:?}: the conflict dialog has Replace");
        close_dialogs(&ws, cx);

        // Running transfers make Switch Workspace and closing the window ask first.
        let big = env.root.join(format!("big-{theme:?}.bin"));
        std::fs::write(&big, vec![7u8; 1 << 20]).unwrap();
        let slow_out = env.root.join(format!("slow-{theme:?}"));
        std::fs::create_dir(&slow_out).unwrap();
        ops::slow_test_transfers(true);
        ws.update_in(cx, |w, window, cx| w.start_transfer(TransferMode::Copy, vec![big], slow_out, window, cx));
        ops::slow_test_transfers(false);
        settle_until(&ws, cx, "the slow copy runs", |cx| ws.read_with(cx, |w, _| w.active_transfer_count() > 0));
        ws.update_in(cx, |w, window, cx| w.switch_workspace("W".into(), window, cx));
        assert_opens(&ws, cx, format!("{theme:?}: Switch Workspace while a transfer runs"));
        close_dialogs(&ws, cx);
        assert!(!cx.simulate_close(), "{theme:?}: the window stays open while a transfer runs");
        assert_opens(&ws, cx, format!("{theme:?}: Close Window while a transfer runs"));
        close_dialogs(&ws, cx);
        ws.update(cx, |w, _| w.cancel_transfers());
        settle_until(&ws, cx, "the slow copy stops", |cx| ws.read_with(cx, |w, _| w.active_transfer_count() == 0));

        let (paths, dir) = (vec![a_txt.clone()], env.work());
        ws.update_in(cx, |w, window, cx| w.confirm_remote_delete(paths, dir, None, window, cx));
        assert_opens(&ws, cx, format!("{theme:?}: the server delete confirm"));
        assert!(has_button(cx, "delete-confirm"), "{theme:?}: the delete confirm has Delete");
        close_dialogs(&ws, cx);

        let op = AdminOp::Copy { src: a_txt.clone(), dest_dir: out.clone() };
        ws.update(cx, |w, cx| {
            let status = SharedString::from("Permission denied");
            w.status = Some(status.clone());
            w.status_admin = Some((status, vec![op]));
            cx.notify();
        });
        cx.update(|window, cx| {
            window.render_frame(cx);
            window.click(SharedString::from("status-admin"), cx);
        });
        assert_opens(&ws, cx, format!("{theme:?}: Retry as administrator"));
        assert!(has_primary(cx, "primary-admin-confirm"), "{theme:?}: the admin confirm's Continue is primary");
        close_dialogs(&ws, cx);
        ws.update(cx, |w, _| (w.status, w.status_admin) = (None, None));

        cx.dispatch_action(ShowAgentChanges);
        assert_opens(&ws, cx, format!("{theme:?}: Agent Changes"));
        assert!(has_primary(cx, "primary-agent-changes-close"), "{theme:?}: Agent Changes' Close is primary");
        close_dialogs(&ws, cx);

        cx.dispatch_action(RenameWorkspace);
        cx.simulate_input("W");
        keys(&ws, cx, "enter");
        assert_opens(&ws, cx, format!("{theme:?}: Rename Workspace"));
        assert!(has_primary(cx, "primary-workspace-name-ok"), "{theme:?}: Rename Workspace's Rename is primary");
        close_dialogs(&ws, cx);

        ws.update_in(cx, |w, window, cx| w.rename_server("sftp://me@dialogs.test".into(), "dialogs.test".into(), window, cx));
        assert_opens(&ws, cx, format!("{theme:?}: Rename Server"));
        assert!(has_primary(cx, "primary-ok"), "{theme:?}: Rename Server's Rename is primary");
        close_dialogs(&ws, cx);

        let sheet = connect(&ws, cx, "sftp://me@dialogs.test");
        wait_for(&ws, &sheet, cx, "the credentials sheet", is_credentials);
        assert!(has_primary(cx, "primary-sftp-connect"), "{theme:?}: the SFTP sheet's Sign in is primary");
        close_dialogs(&ws, cx);
    }
}
