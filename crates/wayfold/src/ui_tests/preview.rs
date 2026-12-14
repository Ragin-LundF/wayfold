//! T-233: resizable side preview, and the floating preview panel that follows the cursor.

mod filmstrip;
mod footprint;
mod frame_pin;
mod info;

use super::harness;

use super::harness::{Env, keys, open, settle, settle_until};
use crate::app::actions::{Refresh, TogglePreview, TogglePreviewMode};
use crate::ui::preview::media_player::{STAND_IN_PLAYERS, media_key};
use crate::ui::preview::pdf_reader::{ReaderState, pdf_key};
use crate::ui::preview::window::{PREVIEW_MAX_W, PREVIEW_MIN_W, PreviewPanel};
use crate::ui::preview::{PreviewKey, RECENT_IMAGE_BYTES, RECENT_IMAGES};
use crate::ui::shell::theme::{MIN_LIST_W, PREVIEW_W, default_sidebar_w};
use crate::ui::shell::workspace::{Prefs, Workspace};
use gpui_kit::base::Root;
use gpui_kit::test::{ElementSnapshot, TestWindowExt as _};
use gpui_kit::{
    AnyWindowHandle, AppContext as _, Bounds, Entity, Focusable as _, Keystroke, NativeView, Pixels, RenderImage, TestAppContext,
    VisualTestContext, point, px, size,
};
use std::path::PathBuf;
use std::ptr::NonNull;
use std::sync::Arc;
use std::time::Duration;
use wayfold_core::store::storage;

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
    assert_eq!(width, PREVIEW_W + 100., "the drag starts without a jump");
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
fn the_side_pane_offers_reading_a_pdf_in_the_panel(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt", "b.pdf"]);
    let (ws, cx) = open(cx, &env);
    cx.dispatch_action(TogglePreview);
    keys(&ws, cx, "down");
    assert!(find(cx, "preview-read-pdf").is_none(), "only a PDF offers the reader");

    keys(&ws, cx, "down");
    let button = find(cx, "preview-read-pdf").expect("the side pane offers reading the PDF");
    assert_eq!(button.label(), Some("Read this PDF in the preview panel"));
    cx.update(|window, cx| window.click("preview-read-pdf", cx));
    settle(&ws, cx);

    let panel_window = panel(&ws, cx).expect("the panel opens for reading");
    assert!(ws.read_with(cx, |w, _| w.prefs.preview_window), "the mode switched to the panel");
    assert!(browser_focused(&ws, cx), "arrows keep browsing the main window");
    assert!(find_in_panel(cx, panel_window, "preview-read-pdf").is_none(), "the panel reads PDFs itself");
    close_preview(&ws, cx);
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
    let sidebar_w = default_sidebar_w(950.);
    let widest = 950. - sidebar_w - MIN_LIST_W;
    assert_eq!(ws.read_with(cx, |w, _| w.prefs.preview_width), widest);
    let handle = resize_handle(cx).expect("handle after drag");
    assert_eq!(handle.left(), px(sidebar_w + MIN_LIST_W), "sidebar and list keep their room");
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

/// T-241: previewing many large images keeps a bounded set of decoded images; the ones that fall
/// out are released and their GPU textures leave the atlas.
#[gpui_kit::test]
fn previewing_many_large_images_keeps_memory_bounded(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let count = RECENT_IMAGES + 3;
    for i in 0..count {
        image::RgbImage::from_pixel(3000, 2000, image::Rgb([i as u8 * 20, 90, 200])).save(env.work().join(format!("p{i}.bmp"))).unwrap();
    }
    let (ws, cx) = open(cx, &env);
    cx.dispatch_action(TogglePreview);
    let mut shown = Vec::new();
    for _ in 0..count {
        keys(&ws, cx, "down");
        settle_until(&ws, cx, "image decoded", |cx| shown_image(&ws, cx).is_some());
        let image = shown_image(&ws, cx).unwrap();
        assert!(image.as_bytes(0).unwrap().len() < 3000 * 2000 * 4 / 4, "decoded at pane size, not full size");
        let painted = cx.update(|window, cx| {
            window.render_frame(cx);
            window.has_image_atlas_entry(&image)
        });
        assert!(painted, "the shown image is drawn");
        let (len, bytes) = ws.read_with(cx, |w, _| (w.preview.recent_len(), w.preview.recent_bytes()));
        assert!(len <= RECENT_IMAGES && bytes <= RECENT_IMAGE_BYTES, "{len} images, {bytes} bytes kept");
        shown.push(image);
    }

    let (dropped, kept) = shown.split_at(count - RECENT_IMAGES);
    for image in dropped {
        assert_eq!(Arc::strong_count(image), 1, "only this test still holds a dropped image");
        assert!(!cx.update(|window, _| window.has_image_atlas_entry(image)), "its texture is freed");
    }
    assert!(kept.iter().all(|image| Arc::strong_count(image) > 1), "the recent ones stay");

    // Going back shows the kept image at once, without decoding it again.
    keys(&ws, cx, "up");
    assert!(shown_image(&ws, cx).is_some_and(|image| Arc::ptr_eq(&image, &shown[count - 2])));
}

/// T-241: a pane widened clearly past the decode size decodes the image again, sharper, and the
/// small decode is freed; an image already complete is not decoded again; closing the preview frees
/// every recent image.
#[gpui_kit::test]
fn widening_the_pane_decodes_a_cut_down_image_again_and_closing_frees_the_images(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    image::RgbImage::from_pixel(3000, 2000, image::Rgb([200, 90, 20])).save(env.work().join("big.bmp")).unwrap();
    image::RgbImage::from_pixel(100, 80, image::Rgb([20, 90, 200])).save(env.work().join("small.bmp")).unwrap();
    let (ws, cx) = open(cx, &env);
    cx.simulate_resize(size(px(1800.), px(1000.)));
    set_pane_width(&ws, cx, PREVIEW_MIN_W);
    cx.dispatch_action(TogglePreview);
    keys(&ws, cx, "down");
    settle_until(&ws, cx, "image decoded", |cx| shown_image(&ws, cx).is_some());
    let narrow = painted_image(&ws, cx);

    set_pane_width(&ws, cx, PREVIEW_MAX_W);
    settle_until(&ws, cx, "sharper decode", |cx| {
        cx.update(|window, cx| window.render_frame(cx));
        shown_image(&ws, cx).is_some_and(|image| !Arc::ptr_eq(&image, &narrow))
    });
    let wide = painted_image(&ws, cx);
    let (narrow_w, wide_w) = (narrow.size(0).width.0, wide.size(0).width.0);
    assert!(wide_w * 4 > narrow_w * 5, "decoded again for the wider pane: {narrow_w} -> {wide_w} px");
    assert_eq!(ws.read_with(cx, |w, _| w.preview.recent_len()), 1, "the sharper decode replaces the small one");
    assert_eq!(Arc::strong_count(&narrow), 1, "the small decode is released");
    assert!(!cx.update(|window, _| window.has_image_atlas_entry(&narrow)), "and its texture freed");

    set_pane_width(&ws, cx, PREVIEW_MIN_W);
    keys(&ws, cx, "down");
    settle_until(&ws, cx, "small image decoded", |cx| shown_image(&ws, cx).is_some_and(|image| image.size(0).width.0 == 100));
    let small = painted_image(&ws, cx);
    set_pane_width(&ws, cx, PREVIEW_MAX_W);
    assert!(shown_image(&ws, cx).is_some_and(|image| Arc::ptr_eq(&image, &small)), "a complete image is not decoded again");

    cx.dispatch_action(TogglePreview);
    cx.run_until_parked();
    assert_eq!(ws.read_with(cx, |w, _| w.preview.recent_len()), 0, "closing forgets the recent images");
    for image in [&wide, &small] {
        assert_eq!(Arc::strong_count(image), 1, "only this test still holds it");
        assert!(!cx.update(|window, _| window.has_image_atlas_entry(image)), "its texture is freed");
    }
}

/// T-241: the floating panel is wider than a narrow side pane, so moving a cut-down image there
/// decodes it once more for the panel's size, and no further.
#[gpui_kit::test]
fn opening_the_panel_decodes_a_cut_down_image_again_once(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    image::RgbImage::from_pixel(3000, 2000, image::Rgb([200, 90, 20])).save(env.work().join("big.bmp")).unwrap();
    let (ws, cx) = open(cx, &env);
    set_pane_width(&ws, cx, PREVIEW_MIN_W);
    cx.dispatch_action(TogglePreview);
    keys(&ws, cx, "down");
    settle_until(&ws, cx, "image decoded", |cx| shown_image(&ws, cx).is_some());
    let side = painted_image(&ws, cx);

    ws.update(cx, |w, _| {
        w.prefs.preview_window_bounds = Some([100., 120., 1000., 700.]);
        w.prefs.preview_window_display = Some(1);
    });
    cx.dispatch_action(TogglePreviewMode);
    settle(&ws, cx);
    let panel_window = panel(&ws, cx).expect("window mode opens the panel");
    let render_panel = |cx: &mut VisualTestContext| {
        cx.update_window(panel_window, |_, window, cx| window.render_frame(cx)).expect("panel window is open");
    };
    settle_until(&ws, cx, "decoded for the panel", |cx| {
        render_panel(cx);
        shown_image(&ws, cx).is_some_and(|image| !Arc::ptr_eq(&image, &side))
    });
    let in_panel = shown_image(&ws, cx).expect("an image is shown");
    assert!(in_panel.size(0).width.0 > side.size(0).width.0, "sharper in the wider panel");

    for _ in 0..3 {
        render_panel(cx);
        settle(&ws, cx);
    }
    assert!(shown_image(&ws, cx).is_some_and(|image| Arc::ptr_eq(&image, &in_panel)), "decoded only once for the panel");
}

/// T-241: a pane widened by less than the 1.25× threshold keeps the decoded image.
#[gpui_kit::test]
fn widening_the_pane_slightly_keeps_the_decoded_image(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    image::RgbImage::from_pixel(3000, 2000, image::Rgb([200, 90, 20])).save(env.work().join("big.bmp")).unwrap();
    let (ws, cx) = open(cx, &env);
    cx.simulate_resize(size(px(1800.), px(1000.)));
    set_pane_width(&ws, cx, 600.);
    cx.dispatch_action(TogglePreview);
    keys(&ws, cx, "down");
    settle_until(&ws, cx, "image decoded", |cx| shown_image(&ws, cx).is_some());
    let decoded = painted_image(&ws, cx);
    let requested = ws.read_with(cx, |w, _| w.preview.requested_box());

    set_pane_width(&ws, cx, 720.);
    // A new decode would set the request at once; its result arrives later from a worker.
    assert_eq!(ws.read_with(cx, |w, _| w.preview.requested_box()), requested, "no new decode requested");
    assert!(shown_image(&ws, cx).is_some_and(|image| Arc::ptr_eq(&image, &decoded)), "1.2× wider is not decoded again");
}

/// The drawn image's and its size line's bounds; asserts the image element has the image's
/// `aspect` ratio, so it is exactly as large as the image drawn in it (no empty bands).
fn drawn_image(cx: &mut VisualTestContext, aspect: f32) -> (Bounds<Pixels>, Bounds<Pixels>) {
    let drawn = cx.debug_bounds("preview-image").expect("image is drawn");
    let size_line = cx.debug_bounds("preview-image-size").expect("size line is drawn");
    assert!((drawn.size.width / drawn.size.height - aspect).abs() < 0.01, "the element has the image's aspect ratio: {drawn:?}");
    (drawn, size_line)
}

/// Draws a frame, then the one its measured room asks for.
fn redraw(cx: &mut VisualTestContext) {
    for _ in 0..2 {
        cx.update(|window, cx| window.render_frame(cx));
        cx.run_until_parked();
    }
}

fn set_pane_width(ws: &Entity<Workspace>, cx: &mut VisualTestContext, width: f32) {
    ws.update(cx, |w, cx| {
        w.prefs.preview_width = width;
        cx.notify();
    });
    cx.update(|window, cx| window.render_frame(cx));
    settle(ws, cx);
}

/// The shown image after a frame is drawn; asserts it is in the atlas.
fn painted_image(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> Arc<RenderImage> {
    let image = shown_image(ws, cx).expect("an image is shown");
    let painted = cx.update(|window, cx| {
        window.render_frame(cx);
        window.has_image_atlas_entry(&image)
    });
    assert!(painted, "the shown image is drawn");
    image
}

fn shown_image(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> Option<Arc<RenderImage>> {
    ws.read_with(cx, |w, _| w.preview.shown_image())
}

/// T-244: headless tests have no PDFKit view (AppKit views exist on the main thread only), so every
/// real open falls back; tests stand in for an opening or shown document by setting the reader's state.
fn panel_reader<R>(cx: &mut VisualTestContext, panel: AnyWindowHandle, f: impl FnOnce(&mut ReaderState) -> R) -> R {
    cx.update_window(panel, |root, _, cx| {
        let root = root.downcast::<Root>().expect("the panel's root");
        let view = root.read(cx).view().clone().downcast::<PreviewPanel>().expect("the panel view");
        view.update(cx, |panel, _| f(&mut panel.reader.state))
    })
    .expect("panel window is open")
}

fn render_panel(cx: &mut VisualTestContext, panel: AnyWindowHandle) {
    cx.update_window(panel, |_, window, cx| window.render_frame(cx)).expect("panel window is open");
    cx.run_until_parked();
}

fn opening_note_painted(cx: &mut VisualTestContext, panel: AnyWindowHandle) -> bool {
    render_panel(cx, panel);
    VisualTestContext::from_window(panel, cx).debug_bounds("preview-pdf-opening").is_some()
}

fn is_active(cx: &mut VisualTestContext, window: Option<AnyWindowHandle>) -> bool {
    match window {
        Some(panel) => cx.update_window(panel, |_, window, _| window.is_window_active()).expect("panel window is open"),
        None => cx.update(|window, _| window.is_window_active()),
    }
}

/// Closing the preview stops its Quick Look thumbnail at once; otherwise it holds a thread of the
/// shared preview pool for up to 20 s and stalls other tests' decodes and opens.
fn close_preview(ws: &Entity<Workspace>, cx: &mut VisualTestContext) {
    ws.update(cx, |w, cx| w.set_preview_open(false, cx));
    cx.run_until_parked();
}

/// Opens the panel on the only file, `b.pdf`, whose reader state `set` prepares before the cursor
/// reaches it: no real open starts.
fn panel_on_pdf<'a>(
    cx: &'a mut TestAppContext,
    env: &Env,
    set: impl FnOnce(&mut ReaderState, &PreviewKey),
) -> (Entity<Workspace>, &'a mut VisualTestContext, AnyWindowHandle) {
    let (ws, cx) = open_in_window_mode(cx, env);
    let panel_window = panel(&ws, cx).expect("the panel window is open");
    let key = ws.read_with(cx, |w, _| w.rows().first().and_then(|e| pdf_key(e))).expect("b.pdf is listed");
    panel_reader(cx, panel_window, |state| set(state, &key));
    keys(&ws, cx, "down");
    render_panel(cx, panel_window);
    (ws, cx, panel_window)
}

/// `panel_on_pdf` with the document shown and the panel made the key window.
fn read_pdf_in_key_panel<'a>(cx: &'a mut TestAppContext, env: &Env) -> (Entity<Workspace>, &'a mut VisualTestContext, AnyWindowHandle) {
    let (ws, cx, panel_window) = panel_on_pdf(cx, env, |state, key| {
        state.step(Some(key));
        state.finish(key, true);
    });
    cx.update_window(panel_window, |_, window, _| window.activate_window()).unwrap();
    render_panel(cx, panel_window);
    assert!(is_active(cx, Some(panel_window)), "a PDF being read keeps the keyboard in the panel");
    (ws, cx, panel_window)
}

#[gpui_kit::test]
fn a_pdf_that_cannot_open_shows_the_normal_preview_once_and_leaves_the_keyboard_in_the_main_window(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt", "broken.pdf"]);
    let (ws, cx) = open_in_window_mode(cx, &env);
    let panel_window = panel(&ws, cx).expect("the panel window is open");
    keys(&ws, cx, "down down");
    cx.update_window(panel_window, |_, window, _| window.activate_window()).unwrap();

    let broken = env.work().join("broken.pdf");
    settle_until(&ws, cx, "normal preview of the broken PDF", |cx| {
        render_panel(cx, panel_window);
        previewed(&ws, cx).as_ref() == Some(&broken)
    });
    for _ in 0..3 {
        render_panel(cx, panel_window);
        assert!(!opening_note_painted(cx, panel_window), "no retry loop: the open is not started again");
    }
    assert!(is_active(cx, None) && !is_active(cx, Some(panel_window)), "the main window is the key window");
    assert!(browser_focused(&ws, cx));
    close_preview(&ws, cx);
}

#[gpui_kit::test]
fn the_panel_shows_a_note_and_no_thumbnail_while_a_pdf_opens(cx: &mut TestAppContext) {
    let env = Env::new(&["b.pdf"]);
    // Marked as opening, with no open running, so the state holds while the panel renders.
    let (ws, cx, panel_window) = panel_on_pdf(cx, &env, |state, key| {
        state.step(Some(key));
    });

    assert!(opening_note_painted(cx, panel_window), "the panel says the PDF opens");
    assert_eq!(previewed(&ws, cx), None, "no Quick Look preview of the PDF was requested");
}

#[gpui_kit::test]
fn esc_in_the_reading_panel_hands_the_keyboard_back_without_a_focused_element(cx: &mut TestAppContext) {
    let env = Env::new(&["b.pdf"]);
    let (ws, cx, panel_window) = read_pdf_in_key_panel(cx, &env);

    cx.update_window(panel_window, |_, window, cx| window.dispatch_keystroke(Keystroke::parse("escape").unwrap(), cx)).unwrap();
    cx.run_until_parked();

    assert!(is_active(cx, None) && !is_active(cx, Some(panel_window)), "Esc made the main window the key window");
    close_preview(&ws, cx);
}

#[gpui_kit::test]
fn the_keyboard_goes_back_to_the_main_window_when_the_read_pdf_goes_away(cx: &mut TestAppContext) {
    let env = Env::new(&["b.pdf"]);
    let (ws, cx, panel_window) = read_pdf_in_key_panel(cx, &env);

    std::fs::remove_file(env.work().join("b.pdf")).unwrap();
    // As the folder watcher does.
    cx.dispatch_action(Refresh);
    settle_until(&ws, cx, "the deleted PDF left the listing", |cx| {
        render_panel(cx, panel_window);
        ws.read_with(cx, |w, _| w.rows().is_empty())
    });
    render_panel(cx, panel_window);

    assert!(is_active(cx, None) && !is_active(cx, Some(panel_window)), "the main window is the key window again");
    close_preview(&ws, cx);
}

/// T-249: headless tests have no AVKit player (AppKit exists on the main thread only), so every real
/// open falls back; tests stand in for an opening or shown player by setting the player's state.
/// True when the element `id` (a plain div) is painted in the main window.
fn painted(cx: &mut VisualTestContext, id: &'static str) -> bool {
    cx.update(|window, cx| window.render_frame(cx));
    cx.debug_bounds(id).is_some()
}

fn media_state<R>(ws: &Entity<Workspace>, cx: &mut VisualTestContext, f: impl FnOnce(&mut ReaderState) -> R) -> R {
    ws.update(cx, |w, _| f(&mut w.preview.media.state))
}

fn media_key_of(ws: &Entity<Workspace>, cx: &mut VisualTestContext, name: &str) -> PreviewKey {
    let key = ws.read_with(cx, |w, _| w.rows().iter().find(|e| e.name == name).and_then(|e| media_key(e)));
    key.expect("a listed media file").0
}

/// Puts the cursor on the media file `name` with its player state prepared by `set`, in one step:
/// a frame drawn in between would clear the state, and no real open starts.
fn cursor_on_media(
    ws: &Entity<Workspace>,
    cx: &mut VisualTestContext,
    name: &str,
    set: impl FnOnce(&mut ReaderState, &PreviewKey),
) -> PreviewKey {
    let key = media_key_of(ws, cx, name);
    ws.update(cx, |w, cx| {
        w.tab_mut().select_only(&key.0);
        set(&mut w.preview.media.state, &key);
        cx.notify();
    });
    find(cx, "preview");
    key
}

/// Opens the side preview with the player for `a.mp3` shown.
fn side_pane_playing<'a>(cx: &'a mut TestAppContext, env: &Env) -> (Entity<Workspace>, &'a mut VisualTestContext, PreviewKey) {
    let (ws, cx) = open(cx, env);
    cx.dispatch_action(TogglePreview);
    let key = cursor_on_media(&ws, cx, "a.mp3", |state, key| {
        state.step(Some(key));
        state.finish(key, true);
    });
    assert!(media_state(&ws, cx, |state| state.is_reading()), "the player is kept while its file is under the cursor");
    (ws, cx, key)
}

#[gpui_kit::test]
fn a_media_file_that_cannot_play_shows_the_normal_preview(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt", "broken.mp3"]);
    let (ws, cx) = open(cx, &env);
    cx.dispatch_action(TogglePreview);
    keys(&ws, cx, "down down");

    let broken = env.work().join("broken.mp3");
    settle_until(&ws, cx, "normal preview of the broken file", |cx| {
        find(cx, "preview");
        previewed(&ws, cx).as_ref() == Some(&broken)
    });
    let key = media_key_of(&ws, cx, "broken.mp3");
    assert!(!painted(cx, "preview-media-opening") && !painted(cx, "preview-player"));
    assert!(!media_state(&ws, cx, |state| state.is_reading() || state.is_loading(&key)), "not opened again on every frame");
}

#[gpui_kit::test]
fn the_preview_says_a_media_file_opens_and_decodes_nothing_meanwhile(cx: &mut TestAppContext) {
    let env = Env::new(&["a.mov", "b.txt"]);
    let (ws, cx) = open(cx, &env);
    cx.dispatch_action(TogglePreview);
    // Marked as opening, with no open running, so the state holds while the preview renders.
    cursor_on_media(&ws, cx, "a.mov", |state, key| {
        state.step(Some(key));
    });

    assert!(painted(cx, "preview-media-opening"), "the preview says the file opens");
    assert_eq!(previewed(&ws, cx), None, "no Quick Look thumbnail of the video was requested");
    close_preview(&ws, cx);
}

#[gpui_kit::test]
fn selecting_another_file_drops_the_player(cx: &mut TestAppContext) {
    let env = Env::new(&["a.mp3", "b.txt"]);
    let (ws, cx, key) = side_pane_playing(cx, &env);

    keys(&ws, cx, "down");
    find(cx, "preview");
    assert!(!media_state(&ws, cx, |state| state.is_reading() || state.is_loading(&key)), "the player is released");
    close_preview(&ws, cx);
}

#[gpui_kit::test]
fn switching_the_preview_mode_drops_the_player(cx: &mut TestAppContext) {
    let env = Env::new(&["a.mp3"]);
    let (ws, cx, _) = side_pane_playing(cx, &env);

    cx.dispatch_action(TogglePreviewMode);
    assert!(!media_state(&ws, cx, |state| state.is_reading()), "moving to the panel stops the player");
    close_preview(&ws, cx);
}

#[gpui_kit::test]
fn closing_the_preview_drops_the_player(cx: &mut TestAppContext) {
    let env = Env::new(&["a.mp3"]);
    let (ws, cx, _) = side_pane_playing(cx, &env);

    close_preview(&ws, cx);
    assert!(!media_state(&ws, cx, |state| state.is_reading()), "closing the preview stops the player");
}

/// Gives the side pane's shown player a view of the test platform and focuses it, as a click into the
/// player does.
fn focus_player_stand_in(ws: &Entity<Workspace>, cx: &mut VisualTestContext) {
    let focus = cx.update(|window, cx| {
        // SAFETY: the test platform never reads the view it is given.
        let native = unsafe { NativeView::new(NonNull::dangling(), window, cx) }.expect("the test platform attaches native views");
        let focus = native.focus_handle(cx);
        let here = window.window_handle();
        ws.update(cx, |w, _| w.preview.media.show_stand_in(native, here));
        window.focus(&focus, cx);
        focus
    });
    find(cx, "preview");
    assert!(cx.update(|window, _| focus.is_focused(window)) && !browser_focused(ws, cx), "the player holds the keyboard");
}

fn cursor_name(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> Option<String> {
    ws.read_with(cx, |w, _| w.focused_entry().map(|e| e.name.to_string_lossy().into_owned()))
}

#[gpui_kit::test]
fn the_browser_gets_the_keyboard_back_when_a_focused_player_is_dropped(cx: &mut TestAppContext) {
    let env = Env::new(&["a.mp3", "b.txt", "c.txt"]);
    let (ws, cx, _) = side_pane_playing(cx, &env);
    focus_player_stand_in(&ws, cx);

    ws.update(cx, |w, cx| {
        w.tab_mut().select_only(&env.work().join("b.txt"));
        cx.notify();
    });
    find(cx, "preview");
    cx.run_until_parked();

    assert!(browser_focused(&ws, cx), "the browser has the keyboard again");
    keys(&ws, cx, "down");
    assert_eq!(cursor_name(&ws, cx).as_deref(), Some("c.txt"), "arrow keys move the cursor");
    close_preview(&ws, cx);
}

#[gpui_kit::test]
fn closing_the_preview_gives_the_keyboard_of_a_focused_player_back_to_the_browser(cx: &mut TestAppContext) {
    let env = Env::new(&["a.mp3"]);
    let (ws, cx, _) = side_pane_playing(cx, &env);
    focus_player_stand_in(&ws, cx);

    close_preview(&ws, cx);
    assert!(browser_focused(&ws, cx), "the browser has the keyboard again");
}

/// Opens the panel with the player for `name` shown (state only, see `media_state`) and makes the
/// panel the key window.
fn play_in_key_panel<'a>(
    cx: &'a mut TestAppContext,
    env: &Env,
    name: &str,
) -> (Entity<Workspace>, &'a mut VisualTestContext, AnyWindowHandle) {
    let (ws, cx) = open_in_window_mode(cx, env);
    let panel_window = panel(&ws, cx).expect("the panel window is open");
    cursor_on_media(&ws, cx, name, |state, key| {
        state.step(Some(key));
        state.finish(key, true);
    });
    render_panel(cx, panel_window);
    cx.update_window(panel_window, |_, window, _| window.activate_window()).unwrap();
    render_panel(cx, panel_window);
    assert!(is_active(cx, Some(panel_window)), "a shown player keeps the keyboard in the panel");
    (ws, cx, panel_window)
}

#[gpui_kit::test]
fn esc_in_the_panel_with_a_shown_model_hands_the_keyboard_back(cx: &mut TestAppContext) {
    let env = Env::new(&["a.stl"]);
    let (ws, cx, panel_window) = play_in_key_panel(cx, &env, "a.stl");

    cx.update_window(panel_window, |_, window, cx| window.dispatch_keystroke(Keystroke::parse("escape").unwrap(), cx)).unwrap();
    cx.run_until_parked();

    assert!(is_active(cx, None) && !is_active(cx, Some(panel_window)), "Esc made the main window the key window");
    close_preview(&ws, cx);
}

#[gpui_kit::test]
fn the_keyboard_goes_back_to_the_main_window_when_the_played_file_goes_away(cx: &mut TestAppContext) {
    let env = Env::new(&["a.mp3"]);
    let (ws, cx, panel_window) = play_in_key_panel(cx, &env, "a.mp3");

    std::fs::remove_file(env.work().join("a.mp3")).unwrap();
    // As the folder watcher does.
    cx.dispatch_action(Refresh);
    settle_until(&ws, cx, "the deleted file left the listing", |cx| {
        render_panel(cx, panel_window);
        ws.read_with(cx, |w, _| w.rows().is_empty())
    });
    render_panel(cx, panel_window);

    assert!(is_active(cx, None) && !is_active(cx, Some(panel_window)), "the main window is the key window again");
    close_preview(&ws, cx);
}

#[gpui_kit::test]
fn a_model_that_cannot_open_shows_the_normal_preview(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt", "broken.stl"]);
    let (ws, cx) = open(cx, &env);
    cx.dispatch_action(TogglePreview);
    keys(&ws, cx, "down down");

    let broken = env.work().join("broken.stl");
    settle_until(&ws, cx, "normal preview of the broken model", |cx| {
        find(cx, "preview");
        previewed(&ws, cx).as_ref() == Some(&broken)
    });
    let key = media_key_of(&ws, cx, "broken.stl");
    assert!(!painted(cx, "preview-media-opening") && !painted(cx, "preview-player"));
    assert!(!media_state(&ws, cx, |state| state.is_reading() || state.is_loading(&key)), "not opened again on every frame");
}

#[gpui_kit::test]
fn the_preview_says_a_model_opens_and_decodes_nothing_meanwhile(cx: &mut TestAppContext) {
    let env = Env::new(&["a.stl", "b.txt"]);
    let (ws, cx) = open(cx, &env);
    cx.dispatch_action(TogglePreview);
    cursor_on_media(&ws, cx, "a.stl", |state, key| {
        state.step(Some(key));
    });

    assert!(painted(cx, "preview-media-opening"), "the preview says the model opens");
    assert_eq!(previewed(&ws, cx), None, "no normal preview of the model was requested");
    close_preview(&ws, cx);
}

/// The image's height limit follows the window instead of a fixed 480 pt box: a portrait photo in a
/// tall window with a wide pane is decoded and drawn taller than that, its element as tall as the
/// drawn image (no empty bands), with the details still in view.
#[gpui_kit::test]
fn the_image_uses_the_height_of_a_tall_window(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    image::RgbImage::from_pixel(2000, 3000, image::Rgb([200, 90, 20])).save(env.work().join("portrait.bmp")).unwrap();
    let (ws, cx) = open(cx, &env);
    cx.simulate_resize(size(px(1800.), px(1200.)));
    set_pane_width(&ws, cx, PREVIEW_MAX_W);
    cx.dispatch_action(TogglePreview);
    keys(&ws, cx, "down");
    settle_until(&ws, cx, "image decoded", |cx| shown_image(&ws, cx).is_some());

    let height = painted_image(&ws, cx).size(0).height.0 as f32;
    let scale = cx.update(|window, _| window.scale_factor());
    assert!(height > 480. * scale, "decoded {height} px high at scale {scale}");
    let (drawn, _) = drawn_image(cx, 2. / 3.);
    assert!(drawn.size.height > px(480.), "drawn {drawn:?}");
    // Limited by the window's height: the details under the image end just above the window's bottom.
    let details = cx.debug_bounds("preview-info").expect("details are drawn");
    assert!(details.bottom() <= px(1200.) && details.bottom() > px(1100.), "the details stay in view: {details:?}");
}

/// A portrait image in a short window is limited by the window's height, so a taller window decodes
/// it again, taller.
#[gpui_kit::test]
fn a_taller_window_decodes_a_height_limited_image_again(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    image::RgbImage::from_pixel(2000, 3000, image::Rgb([200, 90, 20])).save(env.work().join("portrait.bmp")).unwrap();
    let (ws, cx) = open(cx, &env);
    cx.simulate_resize(size(px(1800.), px(700.)));
    set_pane_width(&ws, cx, PREVIEW_MAX_W);
    cx.dispatch_action(TogglePreview);
    keys(&ws, cx, "down");
    settle_until(&ws, cx, "image decoded", |cx| shown_image(&ws, cx).is_some());
    let first = painted_image(&ws, cx);

    cx.simulate_resize(size(px(1800.), px(1400.)));
    redraw(cx);
    settle_until(&ws, cx, "taller decode", |cx| shown_image(&ws, cx).is_some_and(|image| !Arc::ptr_eq(&image, &first)));
    let (before, after) = (first.size(0).height.0, painted_image(&ws, cx).size(0).height.0);
    assert!(after * 4 > before * 5, "decoded {after} px high, was {before}");
}

/// When one side of the room grows and the other shrinks, the new decode keeps the larger side of
/// each: a taller window with a narrower pane never decodes the image smaller.
#[gpui_kit::test]
fn a_room_that_grows_on_one_side_and_shrinks_on_the_other_never_decodes_smaller(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    image::RgbImage::from_pixel(2000, 3000, image::Rgb([200, 90, 20])).save(env.work().join("portrait.bmp")).unwrap();
    let (ws, cx) = open(cx, &env);
    cx.simulate_resize(size(px(1800.), px(700.)));
    set_pane_width(&ws, cx, PREVIEW_MAX_W);
    cx.dispatch_action(TogglePreview);
    keys(&ws, cx, "down");
    settle_until(&ws, cx, "image decoded", |cx| shown_image(&ws, cx).is_some());
    let first = ws.read_with(cx, |w, _| w.preview.requested_box());

    // Both in one frame: the pane narrows while the window grows.
    ws.update(cx, |w, _| w.prefs.preview_width = PREVIEW_MIN_W);
    cx.simulate_resize(size(px(1800.), px(1400.)));
    redraw(cx);
    let second = ws.read_with(cx, |w, _| w.preview.requested_box());
    assert_ne!(second, first, "the taller window asks for a new decode");
    assert!(second.0 >= first.0 && second.1 >= first.1, "no side of the decode box shrinks: {first:?} -> {second:?}");
}

/// A landscape image in a narrow pane is limited by the pane's width, so a taller window gains it
/// nothing and asks for no new decode.
#[gpui_kit::test]
fn a_taller_window_does_not_decode_a_width_limited_image_again(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    image::RgbImage::from_pixel(3000, 2000, image::Rgb([200, 90, 20])).save(env.work().join("landscape.bmp")).unwrap();
    let (ws, cx) = open(cx, &env);
    cx.simulate_resize(size(px(1800.), px(700.)));
    set_pane_width(&ws, cx, PREVIEW_MIN_W);
    cx.dispatch_action(TogglePreview);
    keys(&ws, cx, "down");
    settle_until(&ws, cx, "image decoded", |cx| shown_image(&ws, cx).is_some());
    let requested = ws.read_with(cx, |w, _| w.preview.requested_box());

    cx.simulate_resize(size(px(1800.), px(1400.)));
    redraw(cx);
    // A new decode would set the request at once; its result arrives later from a worker.
    assert_eq!(ws.read_with(cx, |w, _| w.preview.requested_box()), requested, "no new decode requested");
    let (drawn, size_line) = drawn_image(cx, 3. / 2.);
    assert!((drawn.size.width - size_line.size.width).abs() < px(1.), "as wide as the content: {drawn:?}, {size_line:?}");
}

/// A short mono 16-bit PCM WAV of silence: a song AVFoundation opens, without cover art.
fn write_wav(path: &std::path::Path) {
    let samples = 800u32;
    let mut wav = b"RIFF".to_vec();
    wav.extend((36 + samples * 2).to_le_bytes());
    wav.extend(b"WAVEfmt ");
    for field in [16u32, 1 | 1 << 16, 8000, 16000, 2 | 16 << 16] {
        wav.extend(field.to_le_bytes()); // size, PCM + mono, rate, bytes/s, block align + bits
    }
    wav.extend(b"data");
    wav.extend((samples * 2).to_le_bytes());
    wav.resize(wav.len() + samples as usize * 2, 0);
    std::fs::write(path, wav).unwrap();
}

fn select(ws: &Entity<Workspace>, cx: &mut VisualTestContext, path: PathBuf) {
    ws.update(cx, |w, cx| {
        w.tab_mut().select_only(&path);
        cx.notify();
    });
}

fn shown_cover(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> Option<Arc<RenderImage>> {
    ws.read_with(cx, |w, _| w.preview.media.shown_cover())
}

/// T-253: a song shows the cover image next to it (same stem) above the player, one without any
/// shows the music icon, and the cover's texture goes with the player.
#[gpui_kit::test]
fn a_song_shows_its_cover_file_or_a_placeholder_and_frees_the_cover_with_the_player(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    for song in ["a song.wav", "b.wav"] {
        write_wav(&env.work().join(song));
    }
    image::RgbImage::from_pixel(300, 200, image::Rgb([200, 90, 20])).save(env.work().join("a song.png")).unwrap();
    STAND_IN_PLAYERS.set(true);
    let (ws, cx) = open(cx, &env);
    cx.dispatch_action(TogglePreview);

    select(&ws, cx, env.work().join("a song.wav"));
    settle_until(&ws, cx, "the song's player is shown", |cx| painted(cx, "preview-player"));
    assert!(painted(cx, "preview-cover") && !painted(cx, "preview-cover-placeholder"), "the cover file is shown");
    let cover = shown_cover(&ws, cx).expect("the player holds the cover");
    assert_eq!((cover.size(0).width.0, cover.size(0).height.0), (300, 200), "decoded whole: smaller than the room");
    assert!(cx.update(|window, _| window.has_image_atlas_entry(&cover)), "the cover is drawn");

    select(&ws, cx, env.work().join("b.wav"));
    settle_until(&ws, cx, "the other song's player is shown", |cx| painted(cx, "preview-cover-placeholder"));
    assert!(!painted(cx, "preview-cover"), "no cover for a song without one");
    assert_eq!(Arc::strong_count(&cover), 1, "only this test still holds the old cover");
    assert!(!cx.update(|window, _| window.has_image_atlas_entry(&cover)), "its texture is freed");
    close_preview(&ws, cx);
}

/// TH-13b F1: a peek at a film item hides the playing song's player but keeps it; leaving shows the same player.
#[gpui_kit::test]
fn hovering_a_film_item_keeps_the_playing_song(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    write_wav(&env.work().join("song.wav"));
    for name in ["song.png", "pic.png"] {
        image::RgbImage::from_pixel(30, 20, image::Rgb([200, 90, 20])).save(env.work().join(name)).unwrap();
    }
    STAND_IN_PLAYERS.set(true);
    let (ws, cx) = open(cx, &env);
    cx.dispatch_action(TogglePreview);
    select(&ws, cx, env.work().join("song.wav"));
    settle_until(&ws, cx, "the song's player is shown", |cx| painted(cx, "preview-player"));
    let cover = shown_cover(&ws, cx).expect("the player holds the cover");

    let film = cx.debug_bounds("film-pic.png").expect("the picture is in the filmstrip");
    cx.simulate_mouse_move(film.center(), None, gpui_kit::Modifiers::none());
    settle(&ws, cx);
    assert!(!painted(cx, "preview-player"), "the stage shows the candidate");
    assert!(shown_cover(&ws, cx).is_some_and(|c| Arc::ptr_eq(&c, &cover)), "the player stays");

    cx.simulate_mouse_move(point(px(5.), px(5.)), None, gpui_kit::Modifiers::none());
    settle(&ws, cx);
    assert!(painted(cx, "preview-player"), "leaving shows the player again");
    assert!(shown_cover(&ws, cx).is_some_and(|c| Arc::ptr_eq(&c, &cover)), "the same player, not a new open");
    close_preview(&ws, cx);
}

#[gpui_kit::test]
fn the_panel_shows_a_songs_cover_above_the_player(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    write_wav(&env.work().join("song.wav"));
    image::RgbImage::from_pixel(300, 200, image::Rgb([200, 90, 20])).save(env.work().join("song.png")).unwrap();
    STAND_IN_PLAYERS.set(true);
    let (ws, cx) = open_in_window_mode(cx, &env);
    let panel_window = panel(&ws, cx).expect("the panel window is open");

    select(&ws, cx, env.work().join("song.wav"));
    let panel_bounds = |cx: &mut VisualTestContext, id: &'static str| {
        render_panel(cx, panel_window);
        VisualTestContext::from_window(panel_window, cx).debug_bounds(id)
    };
    settle_until(&ws, cx, "the song's player is shown in the panel", |cx| panel_bounds(cx, "preview-player").is_some());
    let cover = panel_bounds(cx, "preview-cover").expect("the cover is shown in the panel");
    let player = panel_bounds(cx, "preview-player").expect("the player is shown in the panel");
    assert!(cover.bottom() <= player.top(), "the cover sits above the player: {cover:?}, {player:?}");
    close_preview(&ws, cx);
}
