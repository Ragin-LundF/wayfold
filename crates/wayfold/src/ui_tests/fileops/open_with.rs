//! Open With…: a palette of the registered apps (default first, others A–Z), filtered by typed letters,
//! with "Choose another app…" always last.

use super::harness::{Env, dialog_open, keys, open, settle_until};
use crate::app::actions::OpenWith;
use crate::ui::fileops::open_with::{AppRow, app_rows, kind_line, test_apps};
use crate::ui::shell::workspace::Workspace;
use gpui_kit::test::{TestQueryExt as _, TestWindowExt as _};
use gpui_kit::{Entity, Role, TestAppContext, VisualTestContext};
use std::path::{Path, PathBuf};
use std::time::Duration;

const PREVIEW: &str = "/System/Applications/Preview.app";
const CODE: &str = "/Applications/Visual Studio Code.app";
const BOOKS: &str = "/Applications/Books.app";
const SKIM: &str = "/Applications/Skim.app";
const OTHER_SKIM: &str = "/Users/someone/Applications/Skim.app";

fn paths(apps: &[&str]) -> Vec<PathBuf> {
    apps.iter().map(PathBuf::from).collect()
}

fn names(rows: &[AppRow]) -> Vec<&str> {
    rows.iter().map(|r| r.name.as_str()).collect()
}

#[test]
fn the_first_app_is_the_default_and_the_others_are_sorted_a_to_z() {
    let rows = app_rows(&paths(&[PREVIEW, CODE, "/Applications/acrobat.app", BOOKS]), "");
    assert_eq!(rows.default.as_ref().map(|r| r.name.as_str()), Some("Preview"));
    assert_eq!(names(&rows.others), ["acrobat", "Books", "Visual Studio Code"], "A–Z ignores case");
    assert!(rows.others.iter().all(|r| r.matched.is_empty() && r.folder.is_none()));
}

#[test]
fn typed_letters_match_in_order_and_keep_their_offsets_for_highlighting() {
    let apps = paths(&[PREVIEW, CODE, BOOKS]);
    let rows = app_rows(&apps, "vsc");
    assert_eq!(rows.default, None, "Preview has no s or c");
    assert_eq!(names(&rows.others), ["Visual Studio Code"]);
    assert_eq!(rows.others[0].matched, [0, 2, 14]);

    let rows = app_rows(&apps, "PRV");
    assert_eq!(rows.default.map(|r| r.matched), Some(vec![0, 1, 3]), "any case");
    assert!(rows.others.is_empty());

    assert_eq!(app_rows(&apps, "zz"), Default::default(), "no match");
    assert_eq!(app_rows(&[], ""), Default::default(), "no app registered");
}

#[test]
fn apps_with_the_same_name_show_their_folders() {
    let rows = app_rows(&paths(&[PREVIEW, SKIM, OTHER_SKIM, BOOKS]), "");
    let folders: Vec<Option<&str>> = rows.others.iter().map(|r| r.folder.as_deref()).collect();
    assert_eq!(folders, [None, Some("/Applications"), Some("/Users/someone/Applications")]);
}

#[test]
fn the_kind_line_names_the_kind_or_the_extension_and_the_default_app() {
    assert_eq!(kind_line(Path::new("/w/report.pdf"), Some("Preview")), "PDF · Default: Preview");
    assert_eq!(kind_line(Path::new("/w/backup.xyz"), None), "XYZ file", "unknown kinds name the extension");
    assert_eq!(kind_line(Path::new("/w/notes.MD"), None), "Markdown");
}

/// `work` with report.pdf focused and `apps` registered for it; the dialog is open and loaded.
fn open_dialog<'a>(cx: &'a mut TestAppContext, env: &Env, apps: &[&str]) -> (Entity<Workspace>, &'a mut VisualTestContext) {
    test_apps::script(apps);
    let (ws, cx) = open(cx, env);
    keys(&ws, cx, "down");
    cx.dispatch_action(OpenWith);
    assert!(dialog_open(cx), "dialog did not open");
    settle_until(&ws, cx, "apps listed", |cx| !option_labels(cx).is_empty());
    (ws, cx)
}

/// The palette rows in order, by their accessible names.
fn option_labels(cx: &mut VisualTestContext) -> Vec<String> {
    cx.update(|window, cx| {
        window.render_frame(cx);
        window.find_all_by_role(Role::ListBoxOption).iter().filter_map(|row| row.label().map(str::to_owned)).collect()
    })
}

fn confirm_line(cx: &mut VisualTestContext) -> String {
    cx.update(|window, cx| {
        window.render_frame(cx);
        window.find("open-with-confirm").label().unwrap_or_default().to_owned()
    })
}

fn report(env: &Env) -> PathBuf {
    env.work().join("report.pdf")
}

#[gpui_kit::test]
fn the_list_shows_the_default_then_others_a_to_z_and_typing_filters_it(cx: &mut TestAppContext) {
    let env = Env::new(&["report.pdf"]);
    let (ws, cx) = open_dialog(cx, &env, &[PREVIEW, CODE, BOOKS]);
    assert_eq!(option_labels(cx), ["Preview", "Books", "Visual Studio Code", "Choose another app…"]);
    assert_eq!(confirm_line(cx), "Open in Preview");

    cx.simulate_input("vsc");
    settle_until(&ws, cx, "filtered", |cx| option_labels(cx).len() == 2);
    assert_eq!(option_labels(cx), ["Visual Studio Code", "Choose another app…"]);
    assert_eq!(confirm_line(cx), "Open in Visual Studio Code");

    keys(&ws, cx, "enter");
    assert!(!dialog_open(cx), "Return closes the dialog");
    assert_eq!(test_apps::opened(), [(report(&env), PathBuf::from(CODE))]);
}

#[gpui_kit::test]
fn arrows_wrap_around_the_rows(cx: &mut TestAppContext) {
    let env = Env::new(&["report.pdf"]);
    let (ws, cx) = open_dialog(cx, &env, &[PREVIEW, BOOKS]);
    keys(&ws, cx, "up");
    assert_eq!(confirm_line(cx), "Pick any app from Applications", "up from the first row reaches the last");
    keys(&ws, cx, "down");
    assert_eq!(confirm_line(cx), "Open in Preview", "down from the last row reaches the first");
}

#[gpui_kit::test]
fn no_match_says_so_and_keeps_choose_another_app_selectable(cx: &mut TestAppContext) {
    let env = Env::new(&["report.pdf"]);
    let (ws, cx) = open_dialog(cx, &env, &[PREVIEW, BOOKS]);
    cx.simulate_input("zz");
    settle_until(&ws, cx, "filtered", |cx| option_labels(cx).len() == 2);
    assert_eq!(option_labels(cx), ["No app matches “zz”", "Choose another app…"]);
    assert_eq!(confirm_line(cx), "Pick any app from Applications");

    keys(&ws, cx, "enter");
    assert!(!dialog_open(cx));
    cx.simulate_path_prompt_response(|o| {
        assert!(o.files && !o.directories && !o.multiple, "the picker offers single apps");
        Some(vec![PathBuf::from(SKIM)])
    });
    settle_until(&ws, cx, "picked app opened", |_| !test_apps::opened().is_empty());
    assert_eq!(test_apps::opened(), [(report(&env), PathBuf::from(SKIM))]);
}

#[gpui_kit::test]
fn without_registered_apps_only_choose_another_app_is_offered(cx: &mut TestAppContext) {
    let env = Env::new(&["report.pdf"]);
    let (ws, cx) = open_dialog(cx, &env, &[]);
    assert_eq!(option_labels(cx), ["No app on this Mac opens this kind of file", "Choose another app…"]);

    keys(&ws, cx, "enter");
    cx.simulate_path_prompt_response(|_| Some(vec![PathBuf::from("/Applications/notes.txt")]));
    cx.run_until_parked();
    assert!(test_apps::opened().is_empty(), "a pick that is no app opens nothing");
}

#[gpui_kit::test]
fn escape_clears_the_filter_first_and_then_closes_the_dialog(cx: &mut TestAppContext) {
    let env = Env::new(&["report.pdf"]);
    let (ws, cx) = open_dialog(cx, &env, &[PREVIEW, BOOKS]);
    cx.simulate_input("zz");
    keys(&ws, cx, "escape");
    assert!(dialog_open(cx), "the first Escape keeps the dialog open");
    assert_eq!(option_labels(cx), ["Preview", "Books", "Choose another app…"], "the filter is cleared");

    keys(&ws, cx, "escape");
    assert!(!dialog_open(cx), "the second Escape closes the dialog");
    assert!(test_apps::opened().is_empty());
    // The closed dialog hands focus back after its exit transition, which runs on the test clock.
    cx.executor().advance_clock(Duration::from_secs(1));
    cx.run_until_parked();
    assert!(cx.update(|window, cx| ws.read(cx).pane_focus[0].is_focused(window)), "focus is back on the file list");
}
