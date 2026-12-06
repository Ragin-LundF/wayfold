//! FW-26: the Commander preset adds F5-F8 over the defaults; the first start offers it once.
//! RD-13/RD-Q5: in a single pane F5/F6 open Copy to… / Move or Copy to….

use super::harness::{Env, dialog_open, keys, open, scroll_settings_to, settle, settle_until};
use super::keymap::record_actions;
use crate::app::actions::{
    CopyTo, CopyToOtherPane, MoveOrCopyTo, NewFolder, OpenSettings, SelectNext, ToggleSplit, TrashItems, choose_key_preset,
};
use crate::app::settings_model::{KeyPreset, Settings};
use crate::ui::shortcuts::offer_key_preset;
use crate::ui::workspace::Workspace;
use gpui_kit::component::WindowExt as _;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{Action as _, Entity, TestAppContext, VisualTestContext};
use wayfold_core::storage;

fn offer(cx: &mut VisualTestContext) {
    cx.update(offer_key_preset);
    cx.run_until_parked();
}

/// The actions `keystrokes` ran in the file list.
fn run_in_list(ws: &Entity<Workspace>, cx: &mut VisualTestContext, keystrokes: &str) -> Vec<&'static str> {
    ws.update_in(cx, |w, window, cx| w.focus_browser(window, cx));
    let (ran, _recording) = record_actions(cx);
    keys(ws, cx, keystrokes);
    ran.borrow().clone()
}

fn preset(cx: &mut VisualTestContext) -> KeyPreset {
    cx.read(|cx| cx.global::<Settings>().key_preset)
}

#[gpui_kit::test]
fn fw26_choosing_commander_in_the_first_start_prompt_binds_f7_to_new_folder_and_is_stored(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let (ws, vcx) = open(cx, &env);
    assert_eq!(run_in_list(&ws, vcx, "down f7"), [SelectNext.name()], "Finder keys leave F7 unbound");

    offer(vcx);
    assert!(dialog_open(vcx), "the prompt shows on the first start");
    vcx.update(|window, cx| window.click("key-preset-commander", cx));
    vcx.run_until_parked();
    assert!(!dialog_open(vcx));
    assert_eq!(preset(vcx), KeyPreset::Commander);
    // A closed dialog gives focus back after its exit transition.
    vcx.executor().advance_clock(std::time::Duration::from_secs(1));
    vcx.run_until_parked();
    let list_focused = vcx.update(|window, cx| ws.read(cx).pane_focus[0].is_focused(window));
    assert!(list_focused, "the file list has the keyboard again after the prompt");

    assert_eq!(run_in_list(&ws, vcx, "f7"), [NewFolder.name()]);
    settle_until(&ws, vcx, "new folder dialog", dialog_open);
    // gpui-kit's own bindings survive the rebind: Escape still closes the rename dialog.
    keys(&ws, vcx, "escape");
    assert!(!dialog_open(vcx));
    settle_until(&ws, vcx, "settings saved", |_| {
        let saved: Settings = storage::load("settings");
        saved.key_preset == KeyPreset::Commander && saved.key_preset_asked
    });

    // The next start keeps Commander and does not ask again; a cleared keymap proves F7 comes from the stored preset.
    cx.update(|cx| cx.clear_key_bindings());
    let (ws, vcx) = open(cx, &env);
    offer(vcx);
    assert!(!dialog_open(vcx), "the prompt shows only once");
    assert_eq!(preset(vcx), KeyPreset::Commander);
    assert_eq!(run_in_list(&ws, vcx, "f7"), [NewFolder.name()]);
}

#[gpui_kit::test]
fn fw26_enter_or_escape_in_the_prompt_keeps_finder_keys_and_does_not_ask_again(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let (ws, vcx) = open(cx, &env);
    for key in ["enter", "escape"] {
        vcx.update(|_, cx| Settings::update(cx, |s| s.key_preset_asked = false));
        offer(vcx);
        assert!(dialog_open(vcx), "{key}: the prompt shows");
        keys(&ws, vcx, key);
        assert!(!dialog_open(vcx), "{key} closes the prompt");
        assert_eq!(preset(vcx), KeyPreset::Finder, "{key} keeps Finder keys");
        assert!(run_in_list(&ws, vcx, "f7").is_empty());
    }

    offer(vcx);
    assert!(!dialog_open(vcx), "asked once, even without an answer");
}

#[gpui_kit::test]
fn fw26_switching_back_to_finder_unbinds_f7_and_keymap_json_still_wins(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    std::fs::write(env.root.join("data/keymap.json"), br#"[{"key": "f8", "action": "NewFolder"}]"#).unwrap();
    let (ws, vcx) = open(cx, &env);
    vcx.update(|_, cx| choose_key_preset(KeyPreset::Commander, cx));
    assert_eq!(run_in_list(&ws, vcx, "down f8"), [SelectNext.name(), NewFolder.name()], "the user's F8 beats Commander's");
    settle_until(&ws, vcx, "new folder dialog", dialog_open);
    keys(&ws, vcx, "escape");

    vcx.update(|_, cx| choose_key_preset(KeyPreset::Finder, cx));
    assert!(run_in_list(&ws, vcx, "f7").is_empty(), "F7 is unbound again");
}

#[gpui_kit::test]
fn fw26_an_existing_settings_file_means_an_existing_user_who_is_not_asked(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    std::fs::write(env.root.join("data/settings.json"), "{}").unwrap();
    let (_ws, vcx) = open(cx, &env);
    offer(vcx);
    assert!(!dialog_open(vcx), "only a first start is asked");
    assert_eq!(preset(vcx), KeyPreset::Finder);
}

#[gpui_kit::test]
fn fw26_commander_f5_f6_open_the_dialogs_in_a_single_pane_and_f5_f8_copy_and_trash_in_split_view(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let (ws, vcx) = open(cx, &env);
    vcx.update(|_, cx| choose_key_preset(KeyPreset::Commander, cx));
    assert_eq!(run_in_list(&ws, vcx, "f5"), [CopyTo.name()]);
    assert_eq!(run_in_list(&ws, vcx, "f6"), [MoveOrCopyTo.name()]);

    vcx.dispatch_action(ToggleSplit);
    settle(&ws, vcx);
    assert_eq!(run_in_list(&ws, vcx, "f5"), [CopyToOtherPane.name()]);
    assert_eq!(run_in_list(&ws, vcx, "f8"), [TrashItems.name()]);
}

#[gpui_kit::test]
fn rd13_commander_f5_in_a_single_pane_opens_the_dialog_in_copy_mode(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt", "b.txt"]);
    let dest = env.root.join("f5-dest");
    std::fs::create_dir(&dest).unwrap();
    let (ws, vcx) = open(cx, &env);
    // Visit the destination once so the dialog lists it.
    ws.update(vcx, |w, cx| w.navigate(dest.clone(), cx));
    ws.update(vcx, |w, cx| w.navigate(env.work(), cx));
    settle(&ws, vcx);
    vcx.update(|_, cx| choose_key_preset(KeyPreset::Commander, cx));
    ws.update_in(vcx, |w, window, cx| w.focus_browser(window, cx));

    keys(&ws, vcx, "down f5");
    assert!(dialog_open(vcx), "F5 opens the dialog");
    keys(&ws, vcx, "enter");

    settle_until(&ws, vcx, "file copied", |_| dest.join("a.txt").exists());
    assert!(env.work().join("a.txt").exists(), "Return in Copy to… keeps the source");
}

#[gpui_kit::test]
fn fw26_the_settings_switch_to_commander_binds_f7(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let (ws, vcx) = open(cx, &env);
    vcx.dispatch_action(OpenSettings);
    // The key preset is the last section of the General tab, below the fold.
    scroll_settings_to(vcx, "settings-keys-commander");
    vcx.update(|window, cx| window.click("settings-keys-commander", cx));
    settle(&ws, vcx);
    assert_eq!(preset(vcx), KeyPreset::Commander);
    vcx.update(|window, cx| window.close_dialog(cx));
    vcx.run_until_parked();

    assert_eq!(run_in_list(&ws, vcx, "f7"), [NewFolder.name()]);
}
