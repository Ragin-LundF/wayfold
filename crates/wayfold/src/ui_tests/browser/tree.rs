//! FW-13: the list view's folder tree: expanded folders show their sorted, filtered children one level deeper.

use super::folders_first::env_with_dirs;
use super::harness::{Env, keys, names, open, settle_until};
use crate::app::actions::{Refresh, ViewIcons, ViewList};
use crate::app::state::visible_rows;
use crate::ui::browser::{DisplayItem, Headings, display_items};
use crate::ui::shell::workspace::Workspace;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{Entity, TestAppContext, VisualTestContext};
use std::path::{Path, PathBuf};

/// work: `b-dir/{sub/, a.txt, i.txt, z.txt}`, `d-dir/`, `a.txt`, `c.txt`.
fn tree_env() -> Env {
    let env = env_with_dirs(&["a.txt", "c.txt"], &["b-dir", "d-dir", "b-dir/sub"]);
    for f in ["z.txt", "a.txt", "i.txt"] {
        std::fs::write(env.work().join("b-dir").join(f), b"x").unwrap();
    }
    env
}

fn tree(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> Vec<(String, usize)> {
    ws.read_with(cx, |w, _| w.tree_rows_for(w.tab()).iter().map(|r| (r.entry.display_name(), r.depth)).collect())
}

fn rows(expected: &[(&str, usize)]) -> Vec<(String, usize)> {
    expected.iter().map(|&(name, depth)| (name.to_owned(), depth)).collect()
}

/// Settles until every listing the tab's tree shows has finished.
fn settle_tree(ws: &Entity<Workspace>, cx: &mut VisualTestContext) {
    settle_until(ws, cx, "tree listings", |cx| {
        ws.read_with(cx, |w, _| w.tab().tree_dirs().all(|d| w.cache.get(d).is_some_and(|l| !l.loading)))
    });
}

fn expand(ws: &Entity<Workspace>, cx: &mut VisualTestContext, dir: &Path) -> bool {
    let expanded = ws.update(cx, |w, cx| w.expand_folder(dir, cx));
    settle_tree(ws, cx);
    expanded
}

const EXPANDED: [(&str, usize); 8] =
    [("b-dir", 0), ("sub", 1), ("a.txt", 1), ("i.txt", 1), ("z.txt", 1), ("d-dir", 0), ("a.txt", 0), ("c.txt", 0)];

#[gpui_kit::test]
fn nothing_expanded_lists_the_folder_as_before(cx: &mut TestAppContext) {
    let env = tree_env();
    let (ws, cx) = open(cx, &env);
    let flat = ws.read_with(cx, |w, _| {
        let t = w.tab();
        let l = w.cache.get(&t.location).unwrap();
        visible_rows(&l.entries, w.filters, &t.filter, w.effective_sort(t.sort)).iter().map(|e| e.display_name()).collect::<Vec<_>>()
    });
    assert_eq!(flat, ["b-dir", "d-dir", "a.txt", "c.txt"]);
    assert_eq!(names(&ws, cx), flat);
    assert!(tree(&ws, cx).iter().all(|(_, depth)| *depth == 0));
}

#[gpui_kit::test]
fn expand_inserts_sorted_children_one_level_deeper_and_collapse_removes_them(cx: &mut TestAppContext) {
    let env = tree_env();
    let (ws, cx) = open(cx, &env);
    let b_dir = env.work().join("b-dir");
    assert!(!expand(&ws, cx, &env.work().join("a.txt")), "a file does not expand");
    assert!(expand(&ws, cx, &b_dir));
    assert_eq!(tree(&ws, cx), rows(&EXPANDED));

    ws.update(cx, |w, _| w.tab_mut().sort.ascending = false);
    let descending = [("d-dir", 0), ("b-dir", 0), ("sub", 1), ("z.txt", 1), ("i.txt", 1), ("a.txt", 1), ("c.txt", 0), ("a.txt", 0)];
    assert_eq!(tree(&ws, cx), rows(&descending), "each level sorts on its own");
    ws.update(cx, |w, _| {
        w.tab_mut().sort.ascending = true;
        w.tab_mut().filter = "i".into();
    });
    assert_eq!(tree(&ws, cx), rows(&[("b-dir", 0), ("i.txt", 1), ("d-dir", 0)]), "the filter applies on every level");
    ws.update(cx, |w, _| w.tab_mut().filter.clear());

    cx.dispatch_action(ViewIcons);
    assert_eq!(names(&ws, cx), ["b-dir", "d-dir", "a.txt", "c.txt"], "only the list view shows the tree");
    cx.dispatch_action(ViewList);
    assert_eq!(tree(&ws, cx), rows(&EXPANDED), "the expansion stays with the tab");

    assert!(ws.update(cx, |w, cx| w.collapse_folder(&b_dir, cx)));
    assert_eq!(tree(&ws, cx), rows(&[("b-dir", 0), ("d-dir", 0), ("a.txt", 0), ("c.txt", 0)]));
}

#[gpui_kit::test]
fn refresh_keeps_the_expansion_and_a_selection_inside_it(cx: &mut TestAppContext) {
    let env = tree_env();
    let (ws, cx) = open(cx, &env);
    let b_dir = env.work().join("b-dir");
    expand(&ws, cx, &b_dir);
    expand(&ws, cx, &b_dir.join("sub"));
    let inner: PathBuf = b_dir.join("i.txt");
    ws.update(cx, |w, _| w.tab_mut().select_only(&inner));

    std::fs::write(b_dir.join("m.txt"), b"x").unwrap();
    std::fs::write(b_dir.join("sub/s.txt"), b"x").unwrap();
    cx.dispatch_action(Refresh);
    settle_tree(&ws, cx);

    let expected = [
        ("b-dir", 0),
        ("sub", 1),
        ("s.txt", 2),
        ("a.txt", 1),
        ("i.txt", 1),
        ("m.txt", 1),
        ("z.txt", 1),
        ("d-dir", 0),
        ("a.txt", 0),
        ("c.txt", 0),
    ];
    assert_eq!(tree(&ws, cx), rows(&expected));
    let selected = ws.read_with(cx, |w, _| w.selected_entries().iter().map(|e| e.path.clone()).collect::<Vec<_>>());
    assert_eq!(selected, [inner], "the root listing's reload keeps a selection in a child");
}

#[gpui_kit::test]
fn grouping_by_kind_heads_only_top_level_rows(cx: &mut TestAppContext) {
    let env = tree_env();
    let (ws, cx) = open(cx, &env);
    ws.update(cx, |w, _| w.tab_mut().sort.group_kind = true);
    expand(&ws, cx, &env.work().join("b-dir"));
    let (items, txt) = ws.read_with(cx, |w, _| {
        let tree = w.tree_rows_for(w.tab());
        (shown_items(&tree, &display_items(&tree, Headings::Kind)), format!("# {}", tree.last().unwrap().entry.kind_label()))
    });
    let expected = ["# Folders", "b-dir", "  sub", "  a.txt", "  i.txt", "  z.txt", "d-dir", &txt, "a.txt", "c.txt"];
    assert_eq!(items, expected);
}

fn shown_items(tree: &[crate::app::state::TreeRow], items: &[DisplayItem]) -> Vec<String> {
    items
        .iter()
        .map(|item| match item {
            DisplayItem::Header(kind) => format!("# {kind}"),
            DisplayItem::Group(group, n) => format!("# {} {n}", group.label()),
            DisplayItem::Row(i) => "  ".repeat(tree[*i].depth) + &tree[*i].entry.display_name(),
        })
        .collect()
}

#[gpui_kit::test]
fn folder_groups_count_and_head_only_top_level_rows(cx: &mut TestAppContext) {
    let env = tree_env();
    let (ws, cx) = open(cx, &env);
    expand(&ws, cx, &env.work().join("b-dir"));
    let items = ws.read_with(cx, |w, _| {
        let (tree, items) = w.display_for(w.tab());
        shown_items(&tree, &items)
    });
    let expected = ["# Folders 2", "b-dir", "  sub", "  a.txt", "  i.txt", "  z.txt", "d-dir", "# Files 2", "a.txt", "c.txt"];
    assert_eq!(items, expected);
}

#[gpui_kit::test]
fn a_renamed_expanded_folder_leaves_the_tree(cx: &mut TestAppContext) {
    let env = tree_env();
    let (ws, cx) = open(cx, &env);
    let b_dir = env.work().join("b-dir");
    expand(&ws, cx, &b_dir);
    expand(&ws, cx, &b_dir.join("sub"));
    std::fs::rename(b_dir.join("sub"), b_dir.join("moved")).unwrap();
    cx.dispatch_action(Refresh);
    settle_until(&ws, cx, "renamed folder pruned", |cx| ws.read_with(cx, |w, _| w.tab().expanded.len() == 1));
    settle_tree(&ws, cx);

    assert_eq!(ws.read_with(cx, |w, _| w.tab().expanded.iter().cloned().collect::<Vec<_>>()), std::slice::from_ref(&b_dir));
    assert!(tree(&ws, cx).contains(&("moved".to_owned(), 1)));
    assert!(!ws.read_with(cx, |w, _| w.watched.contains(&b_dir.join("sub"))), "the old path is no longer watched");
}

#[gpui_kit::test]
fn the_status_count_is_of_the_folders_own_items(cx: &mut TestAppContext) {
    let env = tree_env();
    let (ws, cx) = open(cx, &env);
    let b_dir = env.work().join("b-dir");
    expand(&ws, cx, &b_dir);
    ws.update(cx, |w, _| w.tab_mut().select_only(&b_dir.join("i.txt")));
    let info = ws.read_with(cx, |w, _| crate::ui::shell::chrome::status_info(&crate::ui::shell::chrome::PaneCounts::of(w, w.active_pane)));
    assert!(info.starts_with("4 items · 1 selected"), "{info}");
}

// ----- FW-14: triangle and arrow keys ------------------------------------------------------------

fn select(ws: &Entity<Workspace>, cx: &mut VisualTestContext, path: &Path) {
    ws.update(cx, |w, cx| {
        w.tab_mut().select_only(path);
        cx.notify();
    });
}

fn selected(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> Vec<PathBuf> {
    ws.read_with(cx, |w, _| w.selected_entries().iter().map(|e| e.path.clone()).collect())
}

fn press(ws: &Entity<Workspace>, cx: &mut VisualTestContext, keystrokes: &str) {
    keys(ws, cx, keystrokes);
    settle_tree(ws, cx);
}

fn triangle(cx: &mut VisualTestContext, name: &str) -> Option<gpui_kit::Bounds<gpui_kit::Pixels>> {
    cx.update(|window, cx| window.render_frame(cx));
    cx.debug_bounds(Box::leak(format!("disclosure-{name}").into_boxed_str()))
}

fn click_triangle(ws: &Entity<Workspace>, cx: &mut VisualTestContext, name: &str) {
    let at = triangle(cx, name).expect("triangle is drawn").center();
    cx.simulate_click(at, gpui_kit::Modifiers::none());
    settle_tree(ws, cx);
}

#[gpui_kit::test]
fn the_triangle_toggles_a_folder_without_selecting_or_opening_it(cx: &mut TestAppContext) {
    let env = tree_env();
    let (ws, cx) = open(cx, &env);
    let a_txt = env.work().join("a.txt");
    select(&ws, cx, &a_txt);

    click_triangle(&ws, cx, "b-dir");
    assert_eq!(tree(&ws, cx), rows(&EXPANDED));
    assert_eq!(selected(&ws, cx), std::slice::from_ref(&a_txt), "the click leaves the selection alone");
    assert_eq!(ws.read_with(cx, |w, _| w.tab().location.clone()), env.work(), "the folder is not opened");
    assert!(triangle(cx, "sub").is_some(), "child folders get their own triangle");
    assert!(triangle(cx, "a.txt").is_none(), "files get none");

    click_triangle(&ws, cx, "b-dir");
    assert_eq!(tree(&ws, cx), rows(&[("b-dir", 0), ("d-dir", 0), ("a.txt", 0), ("c.txt", 0)]));
    assert_eq!(selected(&ws, cx), [a_txt]);
}

#[gpui_kit::test]
fn right_expands_then_steps_in_and_left_steps_out_then_collapses(cx: &mut TestAppContext) {
    let env = tree_env();
    let (ws, cx) = open(cx, &env);
    let b_dir = env.work().join("b-dir");
    select(&ws, cx, &b_dir);

    press(&ws, cx, "right");
    assert_eq!(tree(&ws, cx), rows(&EXPANDED), "→ expands a collapsed folder");
    assert_eq!(selected(&ws, cx), std::slice::from_ref(&b_dir), "and stays on it");
    press(&ws, cx, "right");
    assert_eq!(selected(&ws, cx), [b_dir.join("sub")], "→ on an expanded folder moves to its first child");
    press(&ws, cx, "right");
    press(&ws, cx, "right");
    assert_eq!(selected(&ws, cx), [b_dir.join("sub")], "an empty expanded folder has no child to move to");

    let sub_expanded = |cx: &mut VisualTestContext| ws.read_with(cx, |w, _| w.tab().expanded.contains(&b_dir.join("sub")));
    assert!(sub_expanded(cx), "→ expanded the empty folder");
    press(&ws, cx, "left");
    assert!(!sub_expanded(cx), "← collapses the expanded folder");
    press(&ws, cx, "down left");
    assert_eq!(selected(&ws, cx), std::slice::from_ref(&b_dir), "← on a child moves to its parent row");
    assert_eq!(tree(&ws, cx), rows(&EXPANDED), "without collapsing it");
    press(&ws, cx, "left");
    assert_eq!(tree(&ws, cx), rows(&[("b-dir", 0), ("d-dir", 0), ("a.txt", 0), ("c.txt", 0)]));
    press(&ws, cx, "left");
    assert_eq!(selected(&ws, cx), [b_dir], "← on a collapsed top-level row does nothing");
    assert_eq!(ws.read_with(cx, |w, _| w.tab().location.clone()), env.work());
}

#[gpui_kit::test]
fn right_on_a_file_or_an_app_bundle_does_nothing(cx: &mut TestAppContext) {
    let env = env_with_dirs(&["a.txt"], &["Calc.app", "Calc.app/Contents"]);
    let (ws, cx) = open(cx, &env);
    for name in ["a.txt", "Calc.app"] {
        select(&ws, cx, &env.work().join(name));
        press(&ws, cx, "right");
        assert!(ws.read_with(cx, |w, _| w.tab().expanded.is_empty()), "{name} expanded");
        assert_eq!(selected(&ws, cx), [env.work().join(name)]);
    }
    assert!(triangle(cx, "Calc.app").is_none(), "packages are items, like in Finder");
}

#[gpui_kit::test]
fn select_next_walks_into_expanded_rows_also_when_grouped(cx: &mut TestAppContext) {
    for grouped in [false, true] {
        let env = tree_env();
        let (ws, cx) = open(cx, &env);
        ws.update(cx, |w, _| w.tab_mut().sort.group_kind = grouped);
        let b_dir = env.work().join("b-dir");
        select(&ws, cx, &b_dir);
        // ↓ during load skips children, by design: → and ↓ are pressed with a settle between them.
        press(&ws, cx, "right");
        press(&ws, cx, "down");
        assert_eq!(selected(&ws, cx), [b_dir.join("sub")], "grouped: {grouped}");
        press(&ws, cx, "down down down down");
        assert_eq!(selected(&ws, cx), [env.work().join("d-dir")], "grouped: {grouped}");
        press(&ws, cx, "up left");
        assert_eq!(selected(&ws, cx), std::slice::from_ref(&b_dir), "grouped: {grouped}");
        click_triangle(&ws, cx, "b-dir");
        assert_eq!(tree(&ws, cx).len(), 4, "grouped: {grouped}");
    }
}

#[gpui_kit::test]
fn arrows_with_several_selected_toggle_every_selected_folder_and_keep_the_selection(cx: &mut TestAppContext) {
    let env = tree_env();
    let (ws, cx) = open(cx, &env);
    let picked = [env.work().join("b-dir"), env.work().join("d-dir"), env.work().join("a.txt")];
    ws.update(cx, |w, cx| {
        w.tab_mut().select_only(&picked[0]);
        w.tab_mut().selection.extend(picked[1..].iter().cloned());
        cx.notify();
    });
    let expanded = |cx: &mut VisualTestContext| {
        ws.read_with(cx, |w, _| {
            let mut dirs: Vec<_> = w.tab().expanded.iter().cloned().collect();
            dirs.sort();
            dirs
        })
    };
    let mut selection = picked.to_vec();
    selection.sort();
    let selected_sorted = |cx: &mut VisualTestContext| {
        let mut paths = selected(&ws, cx);
        paths.sort();
        paths
    };

    press(&ws, cx, "right");
    assert_eq!(expanded(cx), picked[..2], "→ expands every selected folder");
    assert_eq!(selected_sorted(cx), selection, "and keeps the selection");
    press(&ws, cx, "left");
    assert!(expanded(cx).is_empty(), "← collapses them all");
    assert_eq!(selected_sorted(cx), selection);
}

#[gpui_kit::test]
fn arrows_in_the_rename_field_move_the_text_cursor_not_the_tree(cx: &mut TestAppContext) {
    let env = tree_env();
    let (ws, cx) = open(cx, &env);
    select(&ws, cx, &env.work().join("b-dir"));
    keys(&ws, cx, "enter");
    assert!(super::harness::dialog_open(cx), "rename opened");
    // The whole name starts selected: → goes to its end, ← ← steps back over "rx".
    keys(&ws, cx, "right x left left y");
    assert!(ws.read_with(cx, |w, _| w.tab().expanded.is_empty()), "→ in the field expanded the folder");
    keys(&ws, cx, "enter");
    settle_until(&ws, cx, "renamed", |cx| ws.read_with(cx, |w, _| w.rows().iter().any(|e| e.display_name() == "b-diyrx")));
}

/// work: `top/one/two/three/leaf.txt`, `a.txt`.
fn deep_env() -> Env {
    let env = env_with_dirs(&["a.txt"], &["top", "top/one", "top/one/two", "top/one/two/three"]);
    std::fs::write(env.work().join("top/one/two/three/leaf.txt"), b"x").unwrap();
    env
}

fn alt_click_triangle(cx: &mut VisualTestContext, name: &str) {
    let at = triangle(cx, name).expect("triangle is drawn").center();
    cx.simulate_click(at, gpui_kit::Modifiers::alt());
}

fn status(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> Option<String> {
    ws.read_with(cx, |w, _| w.status.as_ref().map(|s| s.to_string()))
}

#[gpui_kit::test]
fn alt_click_on_the_triangle_expands_every_level_below(cx: &mut TestAppContext) {
    let env = deep_env();
    let (ws, cx) = open(cx, &env);
    alt_click_triangle(cx, "top");
    let all = rows(&[("top", 0), ("one", 1), ("two", 2), ("three", 3), ("leaf.txt", 4), ("a.txt", 0)]);
    settle_until(&ws, cx, "all levels", |cx| tree(&ws, cx) == all);
    settle_tree(&ws, cx);
    assert_eq!(status(&ws, cx), None, "no cap was hit");

    click_triangle(&ws, cx, "top");
    click_triangle(&ws, cx, "top");
    assert_eq!(tree(&ws, cx), rows(&[("top", 0), ("one", 1), ("a.txt", 0)]), "a plain click expands one level");
}

#[gpui_kit::test]
fn a_row_cap_stops_expand_all_with_a_status_note(cx: &mut TestAppContext) {
    let env = deep_env();
    let (ws, cx) = open(cx, &env);
    ws.update(cx, |w, _| w.expand_all.row_cap = 2);
    alt_click_triangle(cx, "top");
    settle_until(&ws, cx, "row cap note", |cx| status(&ws, cx).is_some());
    settle_tree(&ws, cx);
    assert_eq!(status(&ws, cx).as_deref(), Some("Expand all stopped at 2 rows"));
    assert_eq!(tree(&ws, cx), rows(&[("top", 0), ("one", 1), ("two", 2), ("a.txt", 0)]));
}

#[gpui_kit::test]
fn a_depth_cap_stops_expand_all_with_a_status_note(cx: &mut TestAppContext) {
    let env = deep_env();
    let (ws, cx) = open(cx, &env);
    ws.update(cx, |w, _| w.expand_all.depth_cap = 2);
    alt_click_triangle(cx, "top");
    settle_until(&ws, cx, "depth cap note", |cx| status(&ws, cx).is_some());
    assert_eq!(status(&ws, cx).as_deref(), Some("Expand all stopped at 2 levels"));
    assert_eq!(tree(&ws, cx), rows(&[("top", 0), ("one", 1), ("two", 2), ("a.txt", 0)]));
}

#[gpui_kit::test]
fn collapsing_cancels_expand_all(cx: &mut TestAppContext) {
    let env = deep_env();
    let (ws, cx) = open(cx, &env);
    let top = env.work().join("top");
    ws.update(cx, |w, cx| {
        assert!(w.expand_folder(&top, cx));
        w.expand_all(&top, cx);
        assert!(w.collapse_folder(&top, cx), "collapsed before the children loaded");
        assert!(w.expand_folder(&top, cx));
    });
    settle_tree(&ws, cx);
    assert_eq!(tree(&ws, cx), rows(&[("top", 0), ("one", 1), ("a.txt", 0)]), "the cancelled job does not resume");
}

#[gpui_kit::test]
fn collapsing_a_subfolder_cancels_expand_all(cx: &mut TestAppContext) {
    let env = deep_env();
    let (ws, cx) = open(cx, &env);
    let (top, one) = (env.work().join("top"), env.work().join("top/one"));
    ws.update(cx, |w, cx| assert!(w.expand_folder(&top, cx)));
    settle_tree(&ws, cx);
    ws.update(cx, |w, cx| {
        w.expand_all(&top, cx);
        assert!(w.tab().expanded.contains(&one), "the job expanded the loaded child");
        assert!(w.collapse_folder(&one, cx), "collapsed before its children loaded");
        // Any later finished listing (e.g. a refresh elsewhere) runs the job's next step.
        w.continue_expand_all(cx);
    });
    settle_tree(&ws, cx);
    assert_eq!(tree(&ws, cx), rows(&[("top", 0), ("one", 1), ("a.txt", 0)]), "the job does not re-expand the child");
}
