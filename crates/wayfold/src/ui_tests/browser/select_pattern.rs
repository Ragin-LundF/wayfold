//! FW-08 Select by pattern: `+` opens the glob dialog, the count follows the typing, Enter selects.

use super::harness::{Env, dialog_open, keys, open};
use crate::ui::browser::select_pattern::SelectPatternView;
use crate::ui::shell::workspace::Workspace;
use gpui_kit::{Entity, TestAppContext, VisualTestContext};
use std::collections::HashSet;
use std::path::PathBuf;

fn pattern_view(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> Entity<SelectPatternView> {
    let view = ws.read_with(cx, |w, _| w.dialog_view.as_ref().and_then(|v| v.upgrade()));
    view.and_then(|v| v.downcast::<SelectPatternView>().ok()).expect("the dialog shows a SelectPatternView")
}

fn count_label(view: &Entity<SelectPatternView>, cx: &mut VisualTestContext) -> String {
    view.read_with(cx, |v, _| v.count_label())
}

#[gpui_kit::test]
fn fw08_plus_selects_exactly_the_txt_files_and_shows_their_count(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt", "B.TXT", "c.md", "d.txt.bak", "txt"]);
    let (ws, cx) = open(cx, &env);
    keys(&ws, cx, "down");

    keys(&ws, cx, "+");
    assert!(dialog_open(cx), "+ did not open Select by pattern");
    let view = pattern_view(&ws, cx);
    assert_eq!(count_label(&view, cx), "No matching items");

    cx.simulate_input("*.zip");
    assert_eq!(count_label(&view, cx), "No matching items");
    keys(&ws, cx, "enter");
    assert!(dialog_open(cx), "Enter without a match closed the dialog");

    keys(&ws, cx, "backspace backspace backspace");
    cx.simulate_input("txt");
    assert_eq!(count_label(&view, cx), "2 matching items");
    keys(&ws, cx, "enter");

    assert!(!dialog_open(cx), "Enter did not close the dialog");
    let selected: HashSet<PathBuf> = ws.read_with(cx, |w, _| w.tab().selection.clone());
    assert_eq!(selected, HashSet::from([env.work().join("a.txt"), env.work().join("B.TXT")]));
}

#[gpui_kit::test]
fn fw08_esc_keeps_the_selection_and_matches_cover_visible_folders_only(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt", "max.md", "max.txt"]);
    std::fs::create_dir(env.work().join("x.txt")).unwrap();
    let (ws, cx) = open(cx, &env);
    ws.update(cx, |w, cx| {
        w.tab_mut().filter = "x.".into();
        cx.notify();
    });
    keys(&ws, cx, "down");
    let old: HashSet<PathBuf> = ws.read_with(cx, |w, _| w.tab().selection.clone());
    assert_eq!(old.len(), 1, "precondition: one row selected");

    keys(&ws, cx, "+");
    let view = pattern_view(&ws, cx);
    cx.simulate_input("[a");
    assert_eq!(count_label(&view, cx), "Invalid pattern");
    keys(&ws, cx, "backspace backspace");
    cx.simulate_input("*.txt");
    assert_eq!(count_label(&view, cx), "2 matching items", "a.txt is filtered out, the folder x.txt matches");
    keys(&ws, cx, "escape");
    assert!(!dialog_open(cx), "Esc did not close the dialog");
    assert_eq!(ws.read_with(cx, |w, _| w.tab().selection.clone()), old, "Esc changed the selection");

    keys(&ws, cx, "+");
    cx.simulate_input("*.txt");
    keys(&ws, cx, "enter");
    let selected: HashSet<PathBuf> = ws.read_with(cx, |w, _| w.tab().selection.clone());
    assert_eq!(selected, HashSet::from([env.work().join("max.txt"), env.work().join("x.txt")]));
}
