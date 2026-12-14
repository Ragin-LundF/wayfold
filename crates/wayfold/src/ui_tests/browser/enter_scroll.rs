//! T-377, SM-01: a folder that is shown starts at its top, whatever it or the folder before was
//! scrolled to; Up, Back to the parent and a reveal show the selected row (centred after a location
//! change, else only scrolled into view).

use super::harness::{Env, keys, open, settle};
use crate::app::actions::ToggleFoldersFirst;
use crate::app::state::ViewMode;
use crate::ui::shell::workspace::Workspace;
use gpui_kit::component::scroll::ScrollbarHandle;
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
        let handle = match tab.view {
            ViewMode::Columns => {
                let columns = w.column_scroll.borrow();
                let (dir, handle) = columns.get(&tab.id).expect("the current column is drawn");
                assert_eq!(dir, &tab.location);
                handle.clone()
            }
            ViewMode::Icons => return ScrollbarHandle::offset(w.icon_lists[&tab.id].state()).y,
            ViewMode::List => w.scroll[&tab.id].clone(),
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

pub(in crate::ui_tests) fn double_click_row(ws: &Entity<Workspace>, cx: &mut VisualTestContext, name: &str) {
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
fn sm01_back_and_forward_to_a_scrolled_folder_start_at_the_top(cx: &mut TestAppContext) {
    let env = env_with_long_folders();
    let (ws, cx) = open_long_folders(cx, &env);
    let (zz, aa) = (env.work().join("zz"), env.work().join("aa"));
    std::fs::create_dir(&aa).unwrap();

    for view in ["cmd-1", "cmd-2", "cmd-3"] {
        keys(&ws, cx, view);
        go_to(&ws, cx, &zz);
        keys(&ws, cx, "end");
        assert!(offset(&ws, cx) < px(0.), "{view}: zz/ is scrolled down");
        keys(&ws, cx, "cmd-[ cmd-]");
        assert_eq!(location(&ws, cx), zz);
        assert_eq!(offset(&ws, cx), px(0.), "{view}: Forward starts at the top");

        keys(&ws, cx, "end");
        go_to(&ws, cx, &aa);
        keys(&ws, cx, "cmd-[");
        assert_eq!(location(&ws, cx), zz);
        assert_eq!(offset(&ws, cx), px(0.), "{view}: Back to a folder outside the one left starts at the top");
        assert!(ws.read_with(cx, |w, _| w.tab().selection.is_empty()), "{view}: and selects nothing");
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

    // zz/ is left scrolled down: a new visit must not take that offset over.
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

/// The drawn rows of `names` around `name`: how far the row's centre lies from the top of the first
/// and from the bottom of the last drawn row, and the row's height.
fn room_around(ws: &Entity<Workspace>, cx: &mut VisualTestContext, names: &[String], name: &str) -> (Pixels, Pixels, Pixels) {
    cx.update(|window, cx| window.render_frame(cx));
    let prefix = match ws.read_with(cx, |w, _| w.tab().view) {
        ViewMode::Icons => "icon-tile",
        ViewMode::Columns => "col-row",
        _ => "list-row",
    };
    let mut bounds_of = |name: &str| cx.debug_bounds(Box::leak(format!("{prefix}-{name}").into_boxed_str()));
    let row = bounds_of(name).expect("the row is drawn");
    let drawn: Vec<_> = names.iter().filter_map(|n| bounds_of(n)).collect();
    let top = drawn.iter().map(|b| b.top()).fold(row.top(), Pixels::min);
    let bottom = drawn.iter().map(|b| b.bottom()).fold(row.bottom(), Pixels::max);
    (row.center().y - top, bottom - row.center().y, row.size.height)
}

#[gpui_kit::test]
fn sm01_up_centres_the_child_row_in_the_middle_of_a_long_parent(cx: &mut TestAppContext) {
    let env = env_with_long_folders();
    // Sorts between f150 and f151, far from both ends of work/.
    let middle = env.work().join("f150m");
    std::fs::create_dir(&middle).unwrap();
    let (ws, cx) = open_long_folders(cx, &env);
    let names: Vec<String> = (0..300).map(|i| format!("f{i:03}")).collect();

    for view in ["cmd-1", "cmd-2", "cmd-3"] {
        keys(&ws, cx, view);
        go_to(&ws, cx, &middle);
        keys(&ws, cx, "cmd-up");
        assert_eq!(location(&ws, cx), env.work());
        let (above, below, height) = room_around(&ws, cx, &names, "f150m");
        assert!(above > height * 3. && below > height * 3., "{view}: rows are drawn above ({above:?}) and below ({below:?})");
        assert!((above - below).abs() <= height * 2., "{view}: the row is centred ({above:?} above, {below:?} below)");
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

#[gpui_kit::test]
fn sm01_a_reveal_in_the_shown_folder_scrolls_the_row_only_into_view(cx: &mut TestAppContext) {
    let env = env_with_long_folders();
    let (ws, cx) = open_long_folders(cx, &env);
    let names: Vec<String> = (0..300).map(|i| format!("f{i:03}")).collect();

    for view in ["cmd-1", "cmd-2", "cmd-3"] {
        keys(&ws, cx, view);
        keys(&ws, cx, "home");
        let last_drawn = (0..300).rev().find(|i| row_drawn(&ws, cx, &names[*i])).expect("rows are drawn");
        let name = &names[last_drawn + 60];
        ws.update(cx, |w, cx| assert!(w.reveal(env.work().join(name), cx)));
        settle(&ws, cx);
        let (above, below, height) = room_around(&ws, cx, &names, name);
        assert!(above > height * 3., "{view}: {name} is drawn");
        assert!(below <= height * 2., "{view}: {name} is scrolled to the bottom edge, not centred ({below:?} below)");
    }
}

#[gpui_kit::test]
fn tb02_up_in_a_folder_shown_with_nothing_selected_selects_the_first_row(cx: &mut TestAppContext) {
    let env = env_with_long_folders();
    let (ws, cx) = open_long_folders(cx, &env);
    let (zz, aa) = (env.work().join("zz"), env.work().join("aa"));
    std::fs::create_dir(&aa).unwrap();

    for view in ["cmd-1", "cmd-2", "cmd-3"] {
        keys(&ws, cx, view);
        go_to(&ws, cx, &zz);
        go_to(&ws, cx, &aa);
        keys(&ws, cx, "cmd-[");
        assert_eq!(location(&ws, cx), zz);
        assert!(ws.read_with(cx, |w, _| w.tab().cursor.is_none()), "{view}: Back shows zz/ with nothing selected");
        keys(&ws, cx, "up");
        assert_eq!(ws.read_with(cx, |w, _| w.tab().cursor.clone()), Some(zz.join("g000")), "{view}: up selects the first row");
        assert_eq!(offset(&ws, cx), px(0.), "{view}: and stays at the top");
    }
}
