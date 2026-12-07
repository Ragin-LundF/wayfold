//! T-377: a folder that is entered starts at its top, whatever the folder before was scrolled to;
//! Back and Forward show a folder at the scroll offset it was left at; Up and a reveal show the
//! selected row.

use super::harness::{Env, keys, open, settle};
use crate::app::actions::ToggleFoldersFirst;
use crate::app::state::ViewMode;
use crate::ui::workspace::Workspace;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{Entity, Modifiers, MouseButton, MouseDownEvent, MouseUpEvent, Pixels, TestAppContext, VisualTestContext, px};
use std::path::PathBuf;

/// `work/` holds 300 files and, sorted last (folders first is off), the folder `zz` with 100 files:
/// both are longer than the test window, and the end of `work/` lies beyond the end of `zz/`.
fn env_with_long_folders() -> Env {
    let files: Vec<String> = (0..300).map(|i| format!("f{i:03}")).collect();
    let env = Env::new(&files.iter().map(String::as_str).collect::<Vec<_>>());
    let zz = env.work().join("zz");
    std::fs::create_dir(&zz).unwrap();
    for i in 0..100 {
        std::fs::write(zz.join(format!("g{i:03}")), b"x").unwrap();
    }
    env
}

fn open_long_folders<'a>(cx: &'a mut TestAppContext, env: &Env) -> (Entity<Workspace>, &'a mut VisualTestContext) {
    let (ws, cx) = open(cx, env);
    cx.dispatch_action(ToggleFoldersFirst);
    settle(&ws, cx);
    (ws, cx)
}

/// The vertical scroll offset of the list that shows the active tab's location (negative = scrolled down).
fn offset(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> Pixels {
    cx.update(|window, cx| window.render_frame(cx));
    ws.read_with(cx, |w, _| {
        let tab = w.tab();
        let handle = if tab.view == ViewMode::Columns {
            let columns = w.column_scroll.borrow();
            let (dir, handle) = columns.get(&tab.id).expect("the current column is drawn");
            assert_eq!(dir, &tab.location);
            handle.clone()
        } else {
            w.scroll[&tab.id].clone()
        };
        handle.0.borrow().base_handle.offset().y
    })
}

fn location(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> PathBuf {
    ws.read_with(cx, |w, _| w.tab().location.clone())
}

/// Whether the row `name` is drawn, i.e. scrolled into the view of the active tab.
fn row_drawn(ws: &Entity<Workspace>, cx: &mut VisualTestContext, name: &str) -> bool {
    cx.update(|window, cx| window.render_frame(cx));
    let prefix = match ws.read_with(cx, |w, _| w.tab().view) {
        ViewMode::Icons => "icon-tile",
        ViewMode::Columns => "col-row",
        _ => "list-row",
    };
    let selector: &'static str = Box::leak(format!("{prefix}-{name}").into_boxed_str());
    cx.debug_bounds(selector).is_some()
}

fn go_to(ws: &Entity<Workspace>, cx: &mut VisualTestContext, path: &std::path::Path) {
    keys(ws, cx, "cmd-l");
    cx.simulate_input(&path.display().to_string());
    keys(ws, cx, "enter");
    assert_eq!(location(ws, cx), path);
}

fn double_click_row(ws: &Entity<Workspace>, cx: &mut VisualTestContext, name: &str) {
    cx.update(|window, cx| window.render_frame(cx));
    let selector: &'static str = Box::leak(format!("list-row-{name}").into_boxed_str());
    let position = cx.debug_bounds(selector).expect("row is drawn").center();
    for click_count in [1, 2] {
        cx.simulate_event(MouseDownEvent {
            button: MouseButton::Left,
            position,
            modifiers: Modifiers::none(),
            click_count,
            first_mouse: false,
        });
        cx.simulate_event(MouseUpEvent { button: MouseButton::Left, position, modifiers: Modifiers::none(), click_count });
    }
    settle(ws, cx);
}

#[gpui_kit::test]
fn t377_an_entered_folder_starts_at_the_top_and_back_forward_restore_the_offset(cx: &mut TestAppContext) {
    let env = env_with_long_folders();
    let (ws, cx) = open_long_folders(cx, &env);
    let (work, zz) = (env.work(), env.work().join("zz"));

    for view in ["cmd-2", "cmd-1", "cmd-3"] {
        keys(&ws, cx, view);
        // work/ is left at its end with zz (sorted last) selected, as Back selects it again: the selection
        // bar shows both times, so the end offset has the same room. zz/ is left away from its end:
        // Forward selects nothing, so it is shown without the bar and an end offset would be clamped.
        keys(&ws, cx, "end");
        let work_left = offset(&ws, cx);
        assert!(work_left < px(0.), "{view}: work/ is scrolled down");

        keys(&ws, cx, "cmd-down");
        assert_eq!(location(&ws, cx), zz);
        assert_eq!(offset(&ws, cx), px(0.), "{view}: the entered folder starts at the top");

        keys(&ws, cx, "end pageup pageup");
        let zz_left = offset(&ws, cx);
        assert!(zz_left < px(0.), "{view}: zz/ is scrolled down");
        keys(&ws, cx, "cmd-[");
        assert_eq!(location(&ws, cx), work);
        assert_eq!(offset(&ws, cx), work_left, "{view}: Back shows work/ where it was left");
        keys(&ws, cx, "cmd-]");
        assert_eq!(location(&ws, cx), zz);
        assert_eq!(offset(&ws, cx), zz_left, "{view}: Forward shows zz/ where it was left");
        keys(&ws, cx, "cmd-[");
    }
}

#[gpui_kit::test]
fn t377_double_click_and_go_to_folder_also_start_at_the_top(cx: &mut TestAppContext) {
    let env = env_with_long_folders();
    let (ws, cx) = open_long_folders(cx, &env);
    let zz = env.work().join("zz");

    keys(&ws, cx, "end");
    double_click_row(&ws, cx, "zz");
    assert_eq!(location(&ws, cx), zz);
    assert_eq!(offset(&ws, cx), px(0.), "a double-clicked folder starts at the top");

    // zz/ is left scrolled down: a new visit must not take that offset over (only Back/Forward do).
    keys(&ws, cx, "end cmd-[ end cmd-l");
    cx.simulate_input(&zz.display().to_string());
    keys(&ws, cx, "enter");
    assert_eq!(location(&ws, cx), zz);
    assert_eq!(offset(&ws, cx), px(0.), "Go to folder starts at the top");
}

#[gpui_kit::test]
fn t377_go_up_in_a_long_folder_shows_the_child_row(cx: &mut TestAppContext) {
    let env = env_with_long_folders();
    let (ws, cx) = open_long_folders(cx, &env);

    for view in ["cmd-1", "cmd-2", "cmd-3"] {
        keys(&ws, cx, view);
        keys(&ws, cx, "end cmd-down");
        assert_eq!(location(&ws, cx), env.work().join("zz"));
        keys(&ws, cx, "cmd-up");
        assert_eq!(location(&ws, cx), env.work());
        assert!(row_drawn(&ws, cx, "zz"), "{view}: Up shows the folder it came from");
    }
}

#[gpui_kit::test]
fn t377_up_and_back_show_the_child_row_when_the_parent_was_left_at_its_top(cx: &mut TestAppContext) {
    let env = env_with_long_folders();
    let (ws, cx) = open_long_folders(cx, &env);

    for view in ["cmd-1", "cmd-2", "cmd-3"] {
        keys(&ws, cx, view);
        // work/ is left at its top, where zz (sorted last) is out of view.
        keys(&ws, cx, "home");
        go_to(&ws, cx, &env.work().join("zz"));
        keys(&ws, cx, "cmd-up");
        assert_eq!(location(&ws, cx), env.work());
        assert!(row_drawn(&ws, cx, "zz"), "{view}: Up scrolls the folder it came from into view");

        keys(&ws, cx, "home");
        go_to(&ws, cx, &env.work().join("zz"));
        keys(&ws, cx, "cmd-[");
        assert_eq!(location(&ws, cx), env.work());
        assert!(row_drawn(&ws, cx, "zz"), "{view}: Back scrolls the folder it came from into view");
    }
}

#[gpui_kit::test]
fn t377_a_revealed_file_is_drawn(cx: &mut TestAppContext) {
    let env = env_with_long_folders();
    let (ws, cx) = open_long_folders(cx, &env);
    let (f299, f150) = (env.work().join("f299"), env.work().join("f150"));

    for view in ["cmd-1", "cmd-2", "cmd-3"] {
        keys(&ws, cx, view);
        keys(&ws, cx, "home");
        go_to(&ws, cx, &env.work().join("zz"));
        ws.update(cx, |w, cx| assert!(w.reveal(f299.clone(), cx)));
        settle(&ws, cx);
        assert_eq!(location(&ws, cx), env.work());
        assert!(row_drawn(&ws, cx, "f299"), "{view}: a file revealed in another folder is drawn");

        // Revealed in the folder already shown, too.
        ws.update(cx, |w, cx| assert!(w.reveal(f150.clone(), cx)));
        settle(&ws, cx);
        assert!(row_drawn(&ws, cx, "f150"), "{view}: a file revealed in the shown folder is drawn");
    }
}
