//! T-229: Cmd+C then Cmd+V in the same folder copies exactly the selected item. Cmd+C writes the
//! pasteboard; `Env` switches the core to a private test pasteboard, never the user's.

use super::harness::{Env, keys, names, open, settle, settle_until};
use gpui_kit::TestAppContext;

#[gpui_kit::test]
fn t229_copy_paste_in_same_folder_duplicates_the_selected_file(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt", "b.txt", "c.txt"]);
    // An older copy (as from Finder) is on the pasteboard and must not win over the new Cmd+C.
    wayfold_core::platform::clipboard::write_file_urls(&[env.work().join("a.txt")]);
    let (ws, cx) = open(cx, &env);

    keys(&ws, cx, "down down cmd-c cmd-v");
    settle_until(&ws, cx, "b copy.txt listed", |cx| names(&ws, cx).contains(&"b copy.txt".to_string()));
    assert_eq!(names(&ws, cx), ["a.txt", "b copy.txt", "b.txt", "c.txt"]);

    keys(&ws, cx, "end cmd-c cmd-v");
    settle_until(&ws, cx, "c copy.txt listed", |cx| names(&ws, cx).contains(&"c copy.txt".to_string()));
    assert_eq!(names(&ws, cx), ["a.txt", "b copy.txt", "b.txt", "c copy.txt", "c.txt"]);
}

/// FW-06: each Copy Path variant puts the selection in its form on the pasteboard, one path per line.
#[gpui_kit::test]
fn fw06_copy_path_variants_put_each_form_on_the_pasteboard(cx: &mut TestAppContext) {
    use crate::app::actions::{CopyFileUrl, CopyName, CopyPath, CopyQuotedPath, CopyRelativePath};
    use gpui_kit::Action;

    let env = Env::new(&["a b.txt", "ü.md"]);
    let work = env.work().display().to_string();
    let work_url = wayfold_core::path_text::paths_text(&[env.work()], &env.work(), wayfold_core::path_text::PathText::FileUrl);
    let (ws, cx) = open(cx, &env);
    keys(&ws, cx, "cmd-a");

    let cases: [(Box<dyn Action>, String); 5] = [
        (Box::new(CopyPath), format!("{work}/a b.txt\n{work}/ü.md")),
        (Box::new(CopyQuotedPath), format!("\"{work}/a b.txt\"\n\"{work}/ü.md\"")),
        (Box::new(CopyFileUrl), format!("{work_url}/a%20b.txt\n{work_url}/%C3%BC.md")),
        (Box::new(CopyRelativePath), "a b.txt\nü.md".to_string()),
        (Box::new(CopyName), "a b.txt\nü.md".to_string()),
    ];
    for (action, expected) in cases {
        let name = action.name();
        cx.update(|window, cx| window.dispatch_action(action, cx));
        assert_eq!(cx.read_from_clipboard().and_then(|c| c.text()).as_deref(), Some(expected.as_str()), "{name}");
    }
}

/// FW-06: with nothing selected the variants act on the current folder.
#[gpui_kit::test]
fn fw06_copy_without_a_selection_uses_the_current_folder(cx: &mut TestAppContext) {
    use crate::app::actions::{CopyName, CopyRelativePath};

    let env = Env::new(&[]);
    let (_ws, cx) = open(cx, &env);
    cx.dispatch_action(CopyRelativePath);
    assert_eq!(cx.read_from_clipboard().and_then(|c| c.text()).as_deref(), Some("."));
    cx.dispatch_action(CopyName);
    assert_eq!(cx.read_from_clipboard().and_then(|c| c.text()).as_deref(), Some("work"));
}

/// FW-07: the status chip of the cut items, drawn now.
fn clip_chip(cx: &mut gpui_kit::VisualTestContext) -> Option<String> {
    use gpui_kit::test::TestWindowExt as _;
    cx.update(|window, cx| {
        window.render_frame(cx);
        window.try_find("clip").and_then(|chip| chip.label().map(|l| l.to_string()))
    })
}

fn cut_marks(ws: &gpui_kit::Entity<crate::ui::shell::workspace::Workspace>, cx: &mut gpui_kit::VisualTestContext) -> usize {
    ws.read_with(cx, |w, _| w.rows().iter().filter(|e| w.clip_mode_for(&e.path).is_some()).count())
}

/// FW-07: cutting three items shows the chip; Esc clears the chip and the row marks.
#[gpui_kit::test]
fn fw07_cut_chip_shows_count_and_esc_clears_marks(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt", "b.txt", "c.txt", "d.txt"]);
    let (ws, cx) = open(cx, &env);

    keys(&ws, cx, "down shift-down shift-down cmd-x");
    assert_eq!(clip_chip(cx).as_deref(), Some("3 items cut · Esc to clear"));
    assert_eq!(cut_marks(&ws, cx), 3);

    keys(&ws, cx, "escape");
    assert_eq!(clip_chip(cx), None, "chip is gone");
    assert_eq!(cut_marks(&ws, cx), 0, "row marks are gone");
}

/// FW-07: Esc with the preview open closes the preview first and keeps the cut marks.
#[gpui_kit::test]
fn fw07_esc_closes_an_open_panel_before_clearing_the_cut(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt", "b.txt"]);
    let (ws, cx) = open(cx, &env);

    keys(&ws, cx, "down cmd-x");
    ws.update(cx, |w, cx| w.set_preview_open(true, cx));
    settle(&ws, cx);

    keys(&ws, cx, "escape");
    assert!(!ws.read_with(cx, |w, _| w.preview_open), "Esc closed the preview");
    assert_eq!(clip_chip(cx).as_deref(), Some("1 item cut · Esc to clear"), "cut survives the first Esc");

    keys(&ws, cx, "escape");
    assert_eq!(cut_marks(&ws, cx), 0);
}
