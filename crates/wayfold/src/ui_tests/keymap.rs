//! FW-25: `keymap.json` in the data folder overrides the default shortcuts; a broken file is kept aside.

use super::harness::{Env, dialog_open, keys, names, open, settle_until};
use super::terminal::{close_terminal, open_terminal};
use crate::app::actions::{NewFolder, SelectNext};
use crate::app::keymap::KeymapProblems;
use crate::ui::settings::tabs::keymap_notice;
use gpui_kit::{Action as _, Subscription, TestAppContext, VisualTestContext};
use std::cell::RefCell;
use std::rc::Rc;

fn problems(cx: &mut VisualTestContext) -> Vec<String> {
    cx.read(|cx| cx.global::<KeymapProblems>().0.clone())
}

/// The names of the actions keystrokes ran, as long as the subscription lives.
pub(super) fn record_actions(cx: &mut VisualTestContext) -> (Rc<RefCell<Vec<&'static str>>>, Subscription) {
    let ran = Rc::new(RefCell::new(Vec::new()));
    let seen = ran.clone();
    let subscription =
        cx.update(|_, cx| cx.observe_keystrokes(move |e, _, _| seen.borrow_mut().extend(e.action.as_ref().map(|a| a.name()))));
    (ran, subscription)
}

#[gpui_kit::test]
fn fw25_cmd_d_rebound_to_new_folder_creates_a_folder_and_no_longer_duplicates(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    std::fs::write(env.root.join("data/keymap.json"), br#"[{"key": "cmd-d", "action": "NewFolder"}, {"key": "cmd-g", "action": "Nope"}]"#)
        .unwrap();
    let (ws, cx) = open(cx, &env);

    let (ran, _recording) = record_actions(cx);

    keys(&ws, cx, "down cmd-d");
    assert_eq!(*ran.borrow(), [SelectNext.name(), NewFolder.name()]);
    assert!(dialog_open(cx), "the New Folder dialog opened");
    keys(&ws, cx, "enter");
    settle_until(&ws, cx, "new folder created", |cx| names(&ws, cx).contains(&"untitled folder".to_string()));
    assert_eq!(problems(cx), ["keymap.json entry 2: unknown action \"Nope\""]);
    assert!(cx.read(|cx| keymap_notice(cx).is_some()), "Settings lists the skipped entry");
}

/// gpui falls back to the next binding of a key when the first one's action is not handled; a rebound
/// default must not be that fallback.
#[gpui_kit::test]
fn fw25_a_rebound_key_never_falls_back_to_its_default_action(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    // Move Section Up has no handler in the file list.
    std::fs::write(env.root.join("data/keymap.json"), br#"[{"key": "cmd-backspace", "action": "MoveSectionUp"}]"#).unwrap();
    let (ws, cx) = open(cx, &env);
    let (ran, _recording) = record_actions(cx);

    keys(&ws, cx, "down cmd-backspace");
    assert_eq!(*ran.borrow(), [SelectNext.name()], "cmd-backspace ran nothing, Move to Trash included");
    assert!(problems(cx).is_empty());
}

/// A context-less entry is window-wide but never outranks a text input's own binding of the key.
#[gpui_kit::test]
fn fw25_a_context_less_key_does_not_fire_inside_the_path_field(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    std::fs::write(env.root.join("data/keymap.json"), br#"[{"key": "cmd-backspace", "action": "NewFolder"}]"#).unwrap();
    let (ws, cx) = open(cx, &env);

    keys(&ws, cx, "cmd-l");
    let (ran, _recording) = record_actions(cx);
    keys(&ws, cx, "cmd-backspace");

    assert!(!ran.borrow().contains(&NewFolder.name()), "{:?}", ran.borrow());
    assert!(!dialog_open(cx), "no New Folder dialog");
}

/// T-288 keeps Tab in the terminal for the shell, whatever the user binds Tab to elsewhere.
#[gpui_kit::test]
fn fw25_a_context_less_tab_binding_leaves_tab_in_the_terminal_to_the_shell(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    std::fs::write(env.root.join("data/keymap.json"), br#"[{"key": "tab", "action": "NewFolder"}]"#).unwrap();
    let (ws, panel, cx) = open_terminal(cx, &env, "Independent");
    let (ran, _recording) = record_actions(cx);
    crate::terminal_view::test_pty::WRITES.lock().unwrap().clear();

    keys(&ws, cx, "tab");

    // Cloned first: a failing assert must not poison the lock for the other tests.
    let writes = crate::terminal_view::test_pty::WRITES.lock().unwrap().clone();
    assert!(!ran.borrow().contains(&NewFolder.name()), "{:?}", ran.borrow());
    assert_eq!(writes, vec![b"\t".to_vec()]);
    close_terminal(&panel, cx);
}

#[gpui_kit::test]
fn fw25_a_keymap_that_does_not_parse_is_kept_aside_and_the_defaults_apply(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let broken = br#"[{"key": "cmd-d", "action": "NewFolder""#;
    std::fs::write(env.root.join("data/keymap.json"), broken).unwrap();
    let (ws, cx) = open(cx, &env);

    assert_eq!(std::fs::read(env.root.join("data/keymap.broken.json")).unwrap(), broken);
    let [problem] = &problems(cx)[..] else { panic!("one problem expected: {:?}", problems(cx)) };
    assert!(problem.starts_with("keymap.json could not be read (EOF while parsing"), "{problem}");
    assert!(problem.ends_with(" and was kept as keymap.broken.json; the default shortcuts apply."), "{problem}");
    keys(&ws, cx, "down cmd-d");
    settle_until(&ws, cx, "duplicate listed", |cx| names(&ws, cx).contains(&"a copy.txt".to_string()));
}

#[gpui_kit::test]
fn fw25_without_a_keymap_file_there_is_no_notice(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let (_ws, cx) = open(cx, &env);
    assert!(problems(cx).is_empty());
    assert!(cx.read(|cx| keymap_notice(cx).is_none()));
}
