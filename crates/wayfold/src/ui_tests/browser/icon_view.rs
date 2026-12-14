//! T-544: icon view tiles (thumbnail box, long names), the per-frame rows pass, and the cursor tile staying in view.
//! T-545: a selected row's drag payload (list row, tile, pocket) costs no rows pass of its own.

use super::harness::{Env, keys, open, set_ui_size, settle, settle_until};
use crate::app::actions::{Refresh, ViewIcons, ViewList};
use crate::app::settings_model::{Mode, UiSize};
use crate::ui::browser::file_groups::ROWS_PASSES;
use crate::ui::shell::workspace::Workspace;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{Bounds, Entity, Pixels, TestAppContext, VisualTestContext, px, size};

fn bounds(cx: &mut VisualTestContext, selector: String) -> Option<Bounds<Pixels>> {
    cx.update(|window, cx| window.render_frame(cx));
    cx.debug_bounds(Box::leak(selector.into_boxed_str()))
}

fn icons(ws: &Entity<Workspace>, cx: &mut VisualTestContext) {
    cx.dispatch_action(ViewIcons);
    settle(ws, cx);
}

fn cursor_name(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> String {
    let cursor = ws.read_with(cx, |w, _| w.tab().cursor.clone()).expect("a cursor");
    cursor.file_name().unwrap().to_string_lossy().into_owned()
}

/// The cursor tile is drawn wholly inside the icon list's viewport.
fn assert_cursor_tile_in_view(ws: &Entity<Workspace>, cx: &mut VisualTestContext, after: &str) {
    let name = cursor_name(ws, cx);
    cx.update(|window, cx| window.render_frame(cx));
    let tile = bounds(cx, format!("icon-tile-{name}")).unwrap_or_else(|| panic!("after {after}: the cursor tile {name} is drawn"));
    let viewport = ws.read_with(cx, |w, _| w.icon_lists[&w.tab().id].state().viewport_bounds());
    let slack = px(0.5);
    assert!(
        tile.top() >= viewport.top() - slack && tile.bottom() <= viewport.bottom() + slack,
        "after {after}: the cursor tile {tile:?} lies inside the viewport {viewport:?}"
    );
}

/// F1: the shown rows are collected once per frame, not once per drawn line, so a tall window that draws many lines
/// costs as many passes as a low one that draws a single line.
#[gpui_kit::test]
fn the_rows_pass_runs_once_per_frame_not_once_per_icon_line(cx: &mut TestAppContext) {
    let files: Vec<String> = (0..300).map(|i| format!("f{i:03}")).collect();
    let env = Env::new(&files.iter().map(String::as_str).collect::<Vec<_>>());
    let (ws, cx) = open(cx, &env);
    icons(&ws, cx);
    let passes_at = |height: f32, cx: &mut VisualTestContext| {
        cx.simulate_resize(size(px(1000.), px(height)));
        settle(&ws, cx);
        cx.update(|window, cx| window.render_frame(cx));
        ROWS_PASSES.with(|n| n.set(0));
        cx.update(|window, cx| window.render_frame(cx));
        let lines = ws.read_with(cx, |w, _| {
            let list = &w.icon_lists[&w.tab().id];
            (list.viewport_height() / list.line_height(0)).ceil() as usize
        });
        (ROWS_PASSES.with(std::cell::Cell::get), lines)
    };
    let (low, low_lines) = passes_at(400., cx);
    let (tall, tall_lines) = passes_at(1400., cx);
    assert!(tall_lines >= low_lines + 5, "the tall window draws more lines: {low_lines} vs {tall_lines}");
    assert_eq!(tall, low, "rows passes per frame do not grow with the drawn lines");
}

/// Rows passes of one frame after Cmd+A in a 300-item folder, with how many items were drawn, at a window height.
fn passes_with_all_selected(ws: &Entity<Workspace>, cx: &mut VisualTestContext, height: f32, drawn: &str) -> (usize, usize) {
    keys(ws, cx, "cmd-a");
    cx.simulate_resize(size(px(1000.), px(height)));
    settle(ws, cx);
    cx.update(|window, cx| window.render_frame(cx));
    ROWS_PASSES.with(|n| n.set(0));
    cx.update(|window, cx| window.render_frame(cx));
    let passes = ROWS_PASSES.with(std::cell::Cell::get);
    let shown = (0..300).filter(|i| cx.debug_bounds(Box::leak(format!("{drawn}-f{i:03}").into_boxed_str())).is_some()).count();
    (passes, shown)
}

/// T-545: every drawn selected row shares one drag payload per frame, so after Cmd+A a tall window that draws many
/// rows costs as many passes as a low one, in the list, the icon view and Stack's pockets. The items are folders, so
/// Stack draws them as pockets.
#[gpui_kit::test]
fn a_big_selection_costs_no_rows_pass_per_drawn_row(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    for i in 0..300 {
        std::fs::create_dir(env.work().join(format!("f{i:03}"))).unwrap();
    }
    let (ws, cx) = open(cx, &env);
    for (view, drawn) in [("list", "list-row"), ("icons", "icon-tile"), ("pockets", "pocket")] {
        if view == "icons" {
            icons(&ws, cx);
        }
        if view == "pockets" {
            cx.dispatch_action(ViewList);
            ws.update(cx, |w, cx| w.choose_mode(Mode::Stack, cx));
            settle(&ws, cx);
        }
        let (low, low_drawn) = passes_with_all_selected(&ws, cx, 400., drawn);
        let (tall, tall_drawn) = passes_with_all_selected(&ws, cx, 1400., drawn);
        assert!(tall_drawn >= low_drawn + 10, "{view}: the tall window draws more selected items: {low_drawn} vs {tall_drawn}");
        assert_eq!(tall, low, "{view}: rows passes per frame do not grow with the drawn selected items");
    }
}

/// F2: a portrait thumbnail fits the tile's icon box with its aspect kept, and the name starts below that box.
#[gpui_kit::test]
fn a_portrait_thumbnail_stays_in_its_box_above_the_name(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    image::RgbImage::from_pixel(100, 400, image::Rgb([30, 90, 200])).save(env.work().join("tall.png")).unwrap();
    let (ws, cx) = open(cx, &env);
    icons(&ws, cx);
    settle_until(&ws, cx, "the thumbnail of tall.png", |cx| bounds(cx, "thumbnail-tall.png".into()).is_some());
    let thumbnail = bounds(cx, "thumbnail-tall.png".into()).expect("drawn");
    let name = bounds(cx, "icon-name-tall.png".into()).expect("drawn");
    assert!(thumbnail.size.height <= px(36.) && thumbnail.size.width <= px(36.), "the thumbnail keeps the 36 pt box: {thumbnail:?}");
    assert!(thumbnail.bottom() <= name.top(), "the name starts below the thumbnail: {thumbnail:?} vs {name:?}");
}

/// F3: a long name without spaces wraps inside its tile instead of overhanging it on both sides.
#[gpui_kit::test]
fn a_long_name_without_spaces_stays_inside_its_tile(cx: &mut TestAppContext) {
    let long = format!("{}.txt", "x".repeat(56));
    assert_eq!(long.len(), 60);
    let env = Env::new(&[long.as_str()]);
    let (ws, cx) = open(cx, &env);
    icons(&ws, cx);
    keys(&ws, cx, "cmd-a");
    let tile = bounds(cx, format!("icon-tile-{long}")).expect("tile drawn");
    let name = bounds(cx, format!("icon-name-{long}")).expect("name drawn");
    assert!(name.left() >= tile.left() && name.right() <= tile.right(), "the name {name:?} stays inside the tile {tile:?}");
    let line = cx.update(|window, _| {
        let font_size = gpui_kit::rems(0.75).to_pixels(window.rem_size());
        window.pixel_snap(window.text_style().line_height.to_pixels(font_size.into(), window.rem_size()))
    });
    assert!(name.size.height <= line * 2. + px(0.5), "at most two lines: {name:?}, line {line:?}");
}

fn icon_folder(cx: &mut TestAppContext, count: usize) -> (Env, Entity<Workspace>, &mut VisualTestContext) {
    let files: Vec<String> = (0..count).map(|i| format!("f{i:03}")).collect();
    let env = Env::new(&files.iter().map(String::as_str).collect::<Vec<_>>());
    let (ws, cx) = open(cx, &env);
    set_ui_size(cx, UiSize::Standard);
    icons(&ws, cx);
    // The last tile: its line sits at the bottom of the viewport, where taller or more lines push it out.
    keys(&ws, cx, "home end");
    assert_cursor_tile_in_view(&ws, cx, "end");
    (env, ws, cx)
}

/// F5: larger text makes tile lines taller; the cursor line at the bottom scrolls back into view.
#[gpui_kit::test]
fn a_text_size_change_keeps_the_cursor_tile_in_view(cx: &mut TestAppContext) {
    let (_env, ws, cx) = icon_folder(cx, 300);
    set_ui_size(cx, UiSize::Large);
    settle(&ws, cx);
    assert_cursor_tile_in_view(&ws, cx, "a larger text size");
}

/// F5: a narrower window puts fewer tiles on a line, so the cursor tile moves to a later line.
#[gpui_kit::test]
fn a_resize_keeps_the_cursor_tile_in_view(cx: &mut TestAppContext) {
    let (_env, ws, cx) = icon_folder(cx, 300);
    let window = cx.update(|window, _| window.viewport_size());
    cx.simulate_resize(size(window.width - px(300.), window.height));
    settle(&ws, cx);
    assert_cursor_tile_in_view(&ws, cx, "a narrower window");
}

/// F5: new files sorting before the cursor add a line above it.
#[gpui_kit::test]
fn new_files_above_keep_the_cursor_tile_in_view(cx: &mut TestAppContext) {
    let (env, ws, cx) = icon_folder(cx, 300);
    let per_line = ws.read_with(cx, |w, _| w.icons_per_line(w.tab()));
    for i in 0..per_line * 2 {
        std::fs::write(env.work().join(format!("a{i:03}")), b"x").unwrap();
    }
    cx.dispatch_action(Refresh);
    settle_until(&ws, cx, "the new files listed", |cx| ws.read_with(cx, |w, _| w.rows().len() == 300 + per_line * 2));
    assert_eq!(cursor_name(&ws, cx), "f299");
    assert_cursor_tile_in_view(&ws, cx, "new files above");
}
