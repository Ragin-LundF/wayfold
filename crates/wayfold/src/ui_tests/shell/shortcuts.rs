//! FW-10 Shortcut cheat sheet: `?` in the file list opens it, Esc closes it, typing `?` in an input does not.

use super::harness::{Env, dialog_open, keys, open};
use crate::app::actions::FocusPath;
use crate::ui::shell::shortcuts::ShortcutSheet;
use crate::ui::shell::workspace::Workspace;
use gpui_kit::{Entity, Keystroke, TestAppContext, VisualTestContext};

fn listed_keys(ws: &Entity<Workspace>, cx: &mut VisualTestContext, label: &str) -> Vec<Keystroke> {
    let view = ws.read_with(cx, |w, _| w.dialog_view.as_ref().and_then(|v| v.upgrade()));
    let sheet = view.and_then(|v| v.downcast::<ShortcutSheet>().ok()).expect("the dialog shows a ShortcutSheet");
    sheet.read_with(cx, |s, _| {
        s.sections.iter().flat_map(|s| &s.rows).filter(|r| r.label == label).flat_map(|r| r.keys.iter().cloned()).collect()
    })
}

fn strokes(spelled: &[&'static str]) -> Vec<Keystroke> {
    spelled.iter().map(|s| Keystroke::parse(s).expect("valid keystroke")).collect()
}

#[gpui_kit::test]
fn fw10_question_mark_opens_the_sheet_from_the_real_bindings_and_esc_closes_it(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let (ws, cx) = open(cx, &env);

    keys(&ws, cx, "?");
    assert!(dialog_open(cx), "? did not open the shortcut sheet");
    assert_eq!(listed_keys(&ws, cx, "Copy Path"), strokes(&["cmd-alt-c"]));
    // Actions without a palette entry get a label from their name.
    assert_eq!(listed_keys(&ws, cx, "Select Next"), strokes(&["down"]));
    // All of an action's keys are listed.
    assert_eq!(listed_keys(&ws, cx, "Go to Other Pane"), strokes(&["cmd-alt-right", "cmd-alt-left", "tab"]));

    keys(&ws, cx, "escape");
    assert!(!dialog_open(cx), "Esc did not close the shortcut sheet");
}

#[gpui_kit::test]
fn fw10_typing_question_mark_in_the_path_field_does_not_open_the_sheet(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let (ws, cx) = open(cx, &env);
    cx.dispatch_action(FocusPath);

    keys(&ws, cx, "?");
    assert!(!dialog_open(cx), "? in the path field opened the shortcut sheet");
    let text = ws.read_with(cx, |w, cx| w.path_input.read(cx).value().to_string());
    assert!(text.ends_with('?'), "the path field did not get the typed ?: {text:?}");
}
