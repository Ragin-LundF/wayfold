//! T-233: resizable side preview, and the floating preview panel that follows the cursor.

use super::harness::{Env, keys, open, settle, settle_until};
use crate::app::actions::{TogglePreview, TogglePreviewMode};
use crate::ui::preview_window::{MIN_LIST_W, PREVIEW_MIN_W};
use crate::ui::theme::{PREVIEW_W, SIDEBAR_W};
use crate::ui::workspace::{Prefs, Workspace};
use gpui_kit::test::{ElementSnapshot, TestWindowExt as _};
use gpui_kit::{AnyWindowHandle, AppContext as _, Bounds, Entity, Pixels, TestAppContext, VisualTestContext, point, px, size};
use std::path::PathBuf;
use std::time::Duration;
use wayfold_core::storage;

fn find(cx: &mut VisualTestContext, id: &'static str) -> Option<ElementSnapshot> {
    cx.update(|window, cx| {
        window.render_frame(cx);
        window.try_find(id)
    })
}

fn find_in_panel(cx: &mut VisualTestContext, panel: AnyWindowHandle, id: &'static str) -> Option<ElementSnapshot> {
    cx.update_window(panel, |_, window, cx| {
        window.render_frame(cx);
        window.try_find(id)
    })
    .expect("panel window is open")
}

/// Bounds of the side pane's resize handle, if it is painted in the main window.
fn resize_handle(cx: &mut VisualTestContext) -> Option<gpui_kit::Bounds<gpui_kit::Pixels>> {
    cx.update(|window, cx| window.render_frame(cx));
    cx.debug_bounds("preview-resize")
}

fn panel(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> Option<AnyWindowHandle> {
    ws.read_with(cx, |w, _| w.preview_window)
}

fn window_count(cx: &mut VisualTestContext) -> usize {
    cx.update(|_, cx| cx.windows().len())
}

fn previewed(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> Option<PathBuf> {
    ws.read_with(cx, |w, _| w.preview.path.clone())
}

fn browser_focused(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> bool {
    let focus = ws.read_with(cx, |w, _| w.pane_focus[w.active_pane].clone());
    cx.update(|window, _| focus.is_focused(window))
}

fn saved_prefs() -> Prefs {
    storage::load("prefs")
}

/// Lets the debounced prefs save fire.
fn pass_save_delay(cx: &mut VisualTestContext) {
    cx.executor().advance_clock(Duration::from_secs(1));
    cx.run_until_parked();
}

/// Drags the side pane's resize handle horizontally to `to_x`, releasing at height `release_y`.
fn drag_handle_to(cx: &mut VisualTestContext, to_x: f32, release_y: Option<f32>) {
    let from = resize_handle(cx).expect("the side pane shows a resize handle").center();
    let to = point(px(to_x), release_y.map(px).unwrap_or(from.y));
    cx.update(|window, cx| window.drag(from, to, cx));
}

fn panel_bounds(cx: &mut VisualTestContext, panel: AnyWindowHandle) -> Bounds<Pixels> {
    cx.update_window(panel, |_, window, _| window.bounds()).expect("panel window is open")
}

/// Opens the panel with `bounds` (x, y, width, height) saved for display `display`; returns
/// where it opened and where a centered panel would be.
fn open_panel_with_saved_bounds(cx: &mut TestAppContext, env: &Env, bounds: [f32; 4], display: u64) -> (Bounds<Pixels>, Bounds<Pixels>) {
    let (ws, cx) = open(cx, env);
    ws.update(cx, |w, _| {
        w.prefs.preview_window = true;
        w.prefs.preview_window_bounds = Some(bounds);
        w.prefs.preview_window_display = Some(display);
    });
    cx.dispatch_action(TogglePreview);
    settle(&ws, cx);
    let panel_window = panel(&ws, cx).expect("the panel window is open");
    let centered = cx.update(|_, cx| Bounds::centered(None, size(px(420.), px(560.)), cx));
    (panel_bounds(cx, panel_window), centered)
}

/// Opens the workspace with the preview shown in window mode.
fn open_in_window_mode<'a>(cx: &'a mut TestAppContext, env: &Env) -> (Entity<Workspace>, &'a mut VisualTestContext) {
    let (ws, cx) = open(cx, env);
    cx.dispatch_action(TogglePreviewMode);
    assert!(panel(&ws, cx).is_none(), "switching the mode alone does not show the preview");
    cx.dispatch_action(TogglePreview);
    settle(&ws, cx);
    (ws, cx)
}

#[gpui_kit::test]
fn dragging_the_resize_handle_changes_the_side_preview_width_and_persists(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let (ws, cx) = open(cx, &env);
    cx.dispatch_action(TogglePreview);
    let handle = resize_handle(cx).expect("the side pane shows a resize handle");
    let from = handle.center();

    cx.update(|window, cx| window.drag(from, point(from.x - px(100.), from.y), cx));
    let width = ws.read_with(cx, |w, _| w.prefs.preview_width);
    // The pointer grabbed the handle 2.5 px inside the pane's left edge.
    assert!((width - (PREVIEW_W + 100. - 2.5)).abs() < 1., "width after drag: {width}");
    pass_save_delay(cx);
    settle_until(&ws, cx, "width saved", |_| saved_prefs().preview_width == width);

    // Dragging the handle almost to the window's right edge clamps to the minimum.
    let from = resize_handle(cx).expect("handle after resize").center();
    let right_edge = from.x + px(width);
    cx.update(|window, cx| window.drag(from, point(right_edge - px(10.), from.y), cx));
    assert_eq!(ws.read_with(cx, |w, _| w.prefs.preview_width), PREVIEW_MIN_W);
    pass_save_delay(cx);
    settle_until(&ws, cx, "clamped width saved", |_| saved_prefs().preview_width == PREVIEW_MIN_W);

    let (reopened, cx) = open(cx, &env);
    assert_eq!(reopened.read_with(cx, |w, _| w.prefs.preview_width), PREVIEW_MIN_W);
}

#[gpui_kit::test]
fn the_mode_button_switches_between_side_pane_and_window_and_persists(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let (ws, cx) = open(cx, &env);
    cx.dispatch_action(TogglePreview);
    let button = find(cx, "preview-mode").expect("the side pane shows the mode button");
    assert_eq!(button.label(), Some("Show preview in a window"));

    cx.update(|window, cx| window.click("preview-mode", cx));
    settle(&ws, cx);
    let panel_window = panel(&ws, cx).expect("window mode opens the panel");
    assert!(resize_handle(cx).is_none(), "the side pane is gone");
    assert!(browser_focused(&ws, cx), "the browser keeps the keyboard");
    settle_until(&ws, cx, "window mode saved", |_| saved_prefs().preview_window);

    // The panel has the same button, which switches back.
    let back = find_in_panel(cx, panel_window, "preview-mode").expect("the panel shows the mode button");
    assert_eq!(back.label(), Some("Show preview in side pane"));
    cx.update_window(panel_window, |_, window, cx| window.click("preview-mode", cx)).unwrap();
    settle(&ws, cx);
    assert!(panel(&ws, cx).is_none());
    assert_eq!(window_count(cx), 1, "the panel window closed");
    assert!(ws.read_with(cx, |w, _| w.preview_open), "the preview stays shown, now in the side pane");
    assert!(resize_handle(cx).is_some());
    settle_until(&ws, cx, "side mode saved", |_| !saved_prefs().preview_window);

    cx.dispatch_action(TogglePreviewMode);
    settle_until(&ws, cx, "window mode saved again", |_| saved_prefs().preview_window);
    let (reopened, cx) = open(cx, &env);
    assert!(reopened.read_with(cx, |w, _| w.prefs.preview_window), "the mode survives a restart");
}

#[gpui_kit::test]
fn the_mode_button_is_reachable_with_tab_and_space(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let (ws, cx) = open(cx, &env);
    cx.dispatch_action(TogglePreview);
    for _ in 0..80 {
        if find(cx, "preview-mode").and_then(|e| e.focused()) == Some(true) {
            break;
        }
        cx.update(|window, cx| window.press("tab", cx));
    }
    assert_eq!(find(cx, "preview-mode").and_then(|e| e.focused()), Some(true), "Tab reaches the mode button");

    cx.update(|window, cx| window.press("space", cx));
    settle(&ws, cx);
    assert!(ws.read_with(cx, |w, _| w.prefs.preview_window && w.preview_open), "Space switched to window mode");
    assert!(panel(&ws, cx).is_some());
}

#[gpui_kit::test]
fn the_panel_follows_the_cursor_while_focus_stays_in_the_main_window(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt", "b.txt", "c.txt"]);
    let (ws, cx) = open_in_window_mode(cx, &env);
    let panel_window = panel(&ws, cx).expect("the panel window is open");
    assert_eq!(window_count(cx), 2);
    assert!(resize_handle(cx).is_none(), "no side pane in window mode");
    assert!(find_in_panel(cx, panel_window, "preview-close").is_some(), "the panel renders the preview");

    // Only the panel renders the preview in window mode, so the previewed path is what it shows.
    keys(&ws, cx, "down");
    assert_eq!(previewed(&ws, cx), Some(env.work().join("a.txt")));
    keys(&ws, cx, "down down");
    assert_eq!(previewed(&ws, cx), Some(env.work().join("c.txt")));
    keys(&ws, cx, "up");
    assert_eq!(previewed(&ws, cx), Some(env.work().join("b.txt")));

    assert!(browser_focused(&ws, cx), "arrows keep working in the main window");
    let panel_focus = cx.update_window(panel_window, |_, window, cx| window.focused(cx).is_none()).unwrap();
    assert!(panel_focus, "the panel took no focus");
}

#[gpui_kit::test]
fn closing_the_panel_turns_preview_off_and_keeps_the_mode(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let (ws, cx) = open_in_window_mode(cx, &env);
    let first = panel(&ws, cx).expect("the panel window is open");

    // As the window's close button does.
    cx.update_window(first, |_, window, _| window.remove_window()).unwrap();
    settle(&ws, cx);
    assert_eq!(window_count(cx), 1);
    assert!(ws.read_with(cx, |w, _| !w.preview_open && w.preview_window.is_none()));
    assert!(ws.read_with(cx, |w, _| w.prefs.preview_window), "the mode stays");

    // The preview toggle shows the saved mode again; the panel's own close button closes it.
    cx.dispatch_action(TogglePreview);
    settle(&ws, cx);
    let second = panel(&ws, cx).expect("the toggle reopens the panel");
    cx.update_window(second, |_, window, cx| window.click("preview-close", cx)).unwrap();
    settle(&ws, cx);
    assert_eq!(window_count(cx), 1);
    assert!(ws.read_with(cx, |w, _| !w.preview_open && w.preview_window.is_none()));

    // Esc in the main window closes it too.
    cx.dispatch_action(TogglePreview);
    settle(&ws, cx);
    assert!(panel(&ws, cx).is_some());
    keys(&ws, cx, "escape");
    assert_eq!(window_count(cx), 1);
    assert!(ws.read_with(cx, |w, _| !w.preview_open));
}

#[test]
fn prefs_without_preview_fields_default_to_side_pane_and_standard_width() {
    let prefs: Prefs = serde_json::from_str("{}").unwrap();
    assert!(!prefs.preview_window);
    assert_eq!(prefs.preview_width, PREVIEW_W);
    assert_eq!(prefs.preview_window_bounds, None);
}

#[gpui_kit::test]
fn the_width_is_saved_when_the_drag_ends_outside_the_middle_row(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let (ws, cx) = open(cx, &env);
    cx.dispatch_action(TogglePreview);
    let from = resize_handle(cx).expect("handle").center();

    // Released over the toolbar.
    drag_handle_to(cx, (from.x - px(60.)).to_f64() as f32, Some(10.));
    let width = ws.read_with(cx, |w, _| w.prefs.preview_width);
    assert!(width > PREVIEW_W + 50., "width after drag: {width}");
    pass_save_delay(cx);
    settle_until(&ws, cx, "width saved", |_| saved_prefs().preview_width == width);
}

#[gpui_kit::test]
fn the_side_preview_leaves_the_file_list_usable_in_a_window_just_over_narrow(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let (ws, cx) = open(cx, &env);
    cx.simulate_resize(size(px(950.), px(700.)));
    cx.dispatch_action(TogglePreview);

    drag_handle_to(cx, 10., None);
    let widest = 950. - SIDEBAR_W - MIN_LIST_W;
    assert_eq!(ws.read_with(cx, |w, _| w.prefs.preview_width), widest);
    let handle = resize_handle(cx).expect("handle after drag");
    assert_eq!(handle.left(), px(SIDEBAR_W + MIN_LIST_W), "sidebar and list keep their room");
}

#[gpui_kit::test]
fn the_overlay_preview_in_a_narrow_window_keeps_its_handle_on_screen(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let (ws, cx) = open(cx, &env);
    cx.simulate_resize(size(px(800.), px(600.)));
    cx.dispatch_action(TogglePreview);

    drag_handle_to(cx, 2., None);
    assert_eq!(ws.read_with(cx, |w, _| w.prefs.preview_width), 800. - MIN_LIST_W);
    assert_eq!(resize_handle(cx).expect("handle after drag").left(), px(MIN_LIST_W));

    // A width saved in a bigger window (or a bad prefs value) is clamped when painted.
    ws.update(cx, |w, cx| {
        w.prefs.preview_width = 5000.;
        cx.notify();
    });
    assert_eq!(resize_handle(cx).expect("handle with a too wide saved width").left(), px(MIN_LIST_W));
}

#[gpui_kit::test]
fn activating_the_panel_hands_the_keyboard_back_to_the_main_window(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt", "b.txt"]);
    let (ws, cx) = open_in_window_mode(cx, &env);
    let panel_window = panel(&ws, cx).expect("the panel window is open");

    // As a click on the panel does on macOS: the floating panel becomes the key window.
    cx.update_window(panel_window, |_, window, _| window.activate_window()).unwrap();
    cx.run_until_parked();

    assert!(cx.update(|window, _| window.is_window_active()), "the main window is the key window again");
    assert!(!cx.update_window(panel_window, |_, window, _| window.is_window_active()).unwrap());
    assert!(browser_focused(&ws, cx));
    keys(&ws, cx, "down");
    assert_eq!(previewed(&ws, cx), Some(env.work().join("a.txt")), "arrows still browse");
}

#[gpui_kit::test]
fn closing_the_main_window_closes_the_panel(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let (ws, cx) = open_in_window_mode(cx, &env);
    assert_eq!(window_count(cx), 2);

    drop(ws);
    cx.update(|window, _| window.remove_window());
    cx.run_until_parked();
    assert!(cx.windows().is_empty(), "no window is left");
}

#[gpui_kit::test]
fn the_panel_reopens_at_its_saved_spot_on_its_display(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let (bounds, _) = open_panel_with_saved_bounds(cx, &env, [100., 120., 400., 500.], 1);
    assert_eq!(bounds, Bounds::new(point(px(100.), px(120.)), size(px(400.), px(500.))));
}

#[gpui_kit::test]
fn a_saved_spot_on_a_missing_display_centers_the_panel(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let (bounds, centered) = open_panel_with_saved_bounds(cx, &env, [100., 120., 400., 500.], 99);
    assert_eq!(bounds, centered);
}

#[gpui_kit::test]
fn a_saved_spot_with_the_title_bar_off_screen_centers_the_panel(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    // Far right of the 1920 px test display, and above its top edge with the body still visible.
    for saved in [[5000., 100., 400., 500.], [1880., 100., 400., 500.], [100., -200., 400., 500.]] {
        let (bounds, centered) = open_panel_with_saved_bounds(cx, &env, saved, 1);
        assert_eq!(bounds, centered, "saved {saved:?}");
    }
}

#[gpui_kit::test]
fn moving_the_panel_saves_its_bounds_and_display_without_closing_it(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let (ws, cx) = open_in_window_mode(cx, &env);
    let panel_window = panel(&ws, cx).expect("the panel window is open");

    cx.simulate_window_resize(panel_window, size(px(500.), px(600.)));
    pass_save_delay(cx);
    settle_until(&ws, cx, "panel bounds saved", |_| {
        let prefs = saved_prefs();
        prefs.preview_window_bounds.is_some_and(|b| b[2] == 500. && b[3] == 600.) && prefs.preview_window_display == Some(1)
    });
    assert!(panel(&ws, cx).is_some(), "the panel is still open");
}
