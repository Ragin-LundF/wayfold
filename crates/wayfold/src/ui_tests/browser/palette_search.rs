//! NW-04: the ⌘K palette ends with two search rows for the typed text; they run a name search
//! in the tab's folder or (Spotlight) in home and leave the ⌘F dialog's remembered scope alone.

use super::harness::{Env, dialog_open, keys, names, open, settle_until};
use crate::ui::browser::search::Scope;
use crate::ui::shell::workspace::Workspace;
use gpui_kit::test::{TestQueryExt as _, TestWindowExt as _};
use gpui_kit::{Entity, Role, TestAppContext, VisualTestContext};

/// The palette rows in order, by their accessible names.
pub(in crate::ui_tests) fn rows(cx: &mut VisualTestContext) -> Vec<String> {
    cx.update(|window, cx| {
        window.render_frame(cx);
        window.find_all_by_role(Role::ListBoxOption).iter().filter_map(|row| row.label().map(str::to_owned)).collect()
    })
}

/// `work/sub/xa_bx.txt` below the tab's folder and `home/a_b-home.txt` in home. The "_" keeps the
/// random temp path out of the fuzzy folder hits.
fn env() -> Env {
    let env = Env::new(&["a.txt"]);
    std::fs::create_dir(env.work().join("sub")).unwrap();
    std::fs::write(env.work().join("sub/xa_bx.txt"), b"x").unwrap();
    std::fs::write(env.root.join("home/a_b-home.txt"), b"x").unwrap();
    env
}

fn search(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> (String, Option<String>, Scope) {
    settle_until(ws, cx, "the search finished", |cx| ws.read_with(cx, |w, _| w.search.tab.is_some() && !w.search.running));
    ws.read_with(cx, |w, _| (w.search.title.clone(), w.search.note.clone(), w.search.scope))
}

#[gpui_kit::test]
fn nw04_search_rows_come_last_after_folder_hits_and_never_for_blanks(cx: &mut TestAppContext) {
    let env = env();
    let visited = env.work().join("a_b-notes");
    std::fs::create_dir(&visited).unwrap();
    let (ws, cx) = open(cx, &env);
    ws.update(cx, |w, cx| w.navigate(visited.clone(), cx));
    ws.update(cx, |w, cx| w.navigate(env.work(), cx));

    keys(&ws, cx, "cmd-k");
    cx.simulate_input("a_b");
    let shown = rows(cx);
    assert_eq!(shown.first(), Some(&visited.to_string_lossy().into_owned()), "the folder hit keeps Return");
    assert_eq!(shown[shown.len() - 2..], ["Files named “a_b” in work", "Files named “a_b” everywhere"]);

    keys(&ws, cx, "escape cmd-k");
    cx.simulate_input("   ");
    assert!(!rows(cx).is_empty(), "the palette lists its commands");
    assert!(!rows(cx).iter().any(|r| r.starts_with("Files named")), "blanks show no search rows");
}

#[gpui_kit::test]
fn nw04_search_rows_come_last_after_a_command_and_a_folder_hit(cx: &mut TestAppContext) {
    let env = env();
    let visited = env.work().join("swap_spot");
    std::fs::create_dir(&visited).unwrap();
    let (ws, cx) = open(cx, &env);
    ws.update(cx, |w, cx| w.navigate(visited.clone(), cx));
    ws.update(cx, |w, cx| w.navigate(env.work(), cx));

    keys(&ws, cx, "cmd-k");
    cx.simulate_input("swap");
    let shown = rows(cx);
    assert!(shown.iter().any(|r| r == "Swap Panes"), "the command matches: {shown:?}");
    assert!(shown.contains(&visited.to_string_lossy().into_owned()), "the folder matches: {shown:?}");
    assert_eq!(shown[shown.len() - 2..], ["Files named “swap” in work", "Files named “swap” everywhere"]);
}

#[gpui_kit::test]
fn nw04_the_folder_row_scans_the_tab_and_keeps_the_remembered_scope(cx: &mut TestAppContext) {
    let env = env();
    let (ws, cx) = open(cx, &env);
    ws.update(cx, |w, _| w.search.scope = Scope::Content);

    keys(&ws, cx, "cmd-k");
    cx.simulate_input("a_b");
    assert_eq!(rows(cx).first().map(String::as_str), Some("Files named “a_b” in work"), "no command or folder matches");
    keys(&ws, cx, "enter");

    assert!(!dialog_open(cx), "the palette closes");
    assert_eq!(search(&ws, cx), ("Recursive filename: a_b".into(), None, Scope::Content));
    assert_eq!(names(&ws, cx), ["xa_bx.txt"], "the file in the subfolder, nothing from home");
}

#[gpui_kit::test]
fn nw04_the_everywhere_row_searches_home_with_spotlight_and_keeps_the_remembered_scope(cx: &mut TestAppContext) {
    let env = env();
    let (ws, cx) = open(cx, &env);

    keys(&ws, cx, "cmd-k");
    cx.simulate_input("a_b");
    assert_eq!(rows(cx), ["Files named “a_b” in work", "Files named “a_b” everywhere"]);
    keys(&ws, cx, "down enter");

    let (title, note, scope) = search(&ws, cx);
    assert_eq!(title, "Spotlight: a_b");
    // Tests never run Spotlight; its scan fallback shows which root it got.
    assert_eq!(note.as_deref(), Some("Spotlight is off in tests; used a recursive scan instead"));
    assert_eq!(scope, Scope::Filter, "the ⌘F scope stays");
    assert_eq!(names(&ws, cx), ["a_b-home.txt"], "home, not the tab's folder");
}
