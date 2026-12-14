//! TH-09: one row metric (Compact rows 34 pt, normal 46 pt) and the file visuals in rows.

use super::harness::{Env, keys, open, set_ui_size, settle, settle_until};
use crate::app::actions::Refresh;
use crate::app::settings_model::{Settings, UiSize};
use crate::app::state::ViewMode;
use crate::ui::browser::thumbnails::HOLD;
use crate::ui::shell::workspace::Workspace;
use crate::ui_tests::shell::pane_footer::{KernelMounts, mount};
use gpui_kit::base::test_support::texts;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{Bounds, Entity, Pixels, TestAppContext, VisualTestContext, point, px};
use wayfold_core::fs::{Mount, use_fixed_mounts};

/// The list row of `name` as drawn; `None` while it is scrolled out of view.
fn row_bounds(cx: &mut VisualTestContext, name: &str) -> Option<Bounds<Pixels>> {
    cx.update(|window, cx| window.render_frame(cx));
    let selector: &'static str = Box::leak(format!("list-row-{name}").into_boxed_str());
    cx.debug_bounds(selector)
}

fn set_compact(ws: &Entity<Workspace>, cx: &mut VisualTestContext, on: bool) {
    cx.update(|_, cx| Settings::update(cx, |s| s.compact_rows = on));
    settle(ws, cx);
}

#[gpui_kit::test]
fn th09_compact_rows_change_the_row_height_and_keep_the_cursor_row_in_view(cx: &mut TestAppContext) {
    let files: Vec<String> = (0..300).map(|i| format!("f{i:03}")).collect();
    let env = Env::new(&files.iter().map(String::as_str).collect::<Vec<_>>());
    let (ws, cx) = open(cx, &env);
    // TH-C2: the reference text size, where the guide's 46 / 34 pt apply.
    set_ui_size(cx, UiSize::Standard);
    // A cursor in the middle of a long folder: a new row height moves it unless the list follows.
    keys(&ws, cx, "end pageup pageup");
    let cursor = ws.read_with(cx, |w, _| w.tab().cursor.clone()).expect("a cursor row");
    let cursor = cursor.file_name().unwrap().to_string_lossy().into_owned();

    for (compact, height) in [(false, 46.), (true, 34.), (false, 46.)] {
        set_compact(&ws, cx, compact);
        let row = row_bounds(cx, &cursor).unwrap_or_else(|| panic!("compact {compact}: the cursor row {cursor} stays in view"));
        assert_eq!(row.size.height, px(height), "compact {compact}");
    }
}

#[gpui_kit::test]
fn th09_a_pdf_row_shows_the_pdf_label_and_a_file_without_extension_none(cx: &mut TestAppContext) {
    let env = Env::new(&["report.pdf", "README"]);
    let (_ws, cx) = open(cx, &env);
    let labels_in = |cx: &mut VisualTestContext, name: &str| -> Vec<String> {
        let row = row_bounds(cx, name).expect("row is drawn");
        cx.update(|window, _| texts(window).iter().filter(|t| row.contains(&t.bounds().center())).map(|t| t.text().to_string()).collect())
    };
    assert_eq!(labels_in(cx, "report.pdf"), ["PDF"]);
    assert!(labels_in(cx, "README").is_empty());
}

fn list_offset(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> f32 {
    cx.update(|window, cx| window.render_frame(cx));
    ws.read_with(cx, |w, _| f32::from(w.scroll[&w.tab().id].0.borrow().base_handle.offset().y))
}

#[gpui_kit::test]
fn th09_a_tab_scrolled_away_from_its_cursor_keeps_its_top_row_on_a_row_height_change(cx: &mut TestAppContext) {
    let files: Vec<String> = (0..300).map(|i| format!("f{i:03}")).collect();
    let env = Env::new(&files.iter().map(String::as_str).collect::<Vec<_>>());
    let (ws, cx) = open(cx, &env);
    set_ui_size(cx, UiSize::Standard);
    // The cursor stays on the first row; the user scrolls 100 rows down.
    keys(&ws, cx, "home");
    ws.read_with(cx, |w, _| w.scroll[&w.tab().id].0.borrow().base_handle.set_offset(point(px(0.), px(-4600.))));
    assert_eq!(list_offset(&ws, cx), -4600.);

    set_compact(&ws, cx, true);
    assert_eq!(list_offset(&ws, cx), -3400., "still 100 rows down, not back at the cursor");
    assert!(row_bounds(cx, "f100").is_some(), "the top row stays in view");
}

#[gpui_kit::test]
fn th09_columns_rows_follow_the_row_metric(cx: &mut TestAppContext) {
    let env = Env::new(&["a", "b"]);
    let (ws, cx) = open(cx, &env);
    set_ui_size(cx, UiSize::Standard);
    keys(&ws, cx, "cmd-3");
    assert_eq!(ws.read_with(cx, |w, _| w.tab().view), ViewMode::Columns);
    for (compact, height) in [(false, 46.), (true, 34.)] {
        set_compact(&ws, cx, compact);
        cx.update(|window, cx| window.render_frame(cx));
        let row = cx.debug_bounds("col-row-a").expect("the column row is drawn");
        assert_eq!(row.size.height, px(height), "compact {compact}");
    }
}

/// Holds thumbnail decodes for the test's thread and lets them go again when dropped.
struct HeldThumbnails;
impl HeldThumbnails {
    fn new() -> Self {
        HOLD.with(|h| h.set(true));
        Self
    }
}
impl Drop for HeldThumbnails {
    fn drop(&mut self) {
        HOLD.with(|h| h.set(false));
    }
}

#[gpui_kit::test]
fn th09_only_visible_image_rows_ask_for_thumbnails_and_rows_scrolled_away_drop_theirs(cx: &mut TestAppContext) {
    let _held = HeldThumbnails::new();
    let files: Vec<String> = (0..300).map(|i| format!("f{i:03}.png")).collect();
    let env = Env::new(&files.iter().map(String::as_str).collect::<Vec<_>>());
    let (ws, cx) = open(cx, &env);
    let path = |name: &str| env.work().join(name);
    let requested = |ws: &Entity<Workspace>, cx: &mut VisualTestContext| ws.read_with(cx, |w, _| w.thumbs.borrow().requested.clone());
    let pending = |ws: &Entity<Workspace>, cx: &mut VisualTestContext, name: &str| {
        let path = path(name);
        ws.read_with(cx, |w, _| w.thumbs.borrow().is_pending(&path))
    };

    cx.update(|window, cx| window.render_frame(cx));
    let first = requested(&ws, cx);
    assert!(first.contains(&path("f000.png")));
    assert!(first.len() < 40, "only the rows in view ask, not all 300: {}", first.len());
    assert!(!first.contains(&path("f299.png")));

    keys(&ws, cx, "end");
    for _ in 0..2 {
        cx.update(|window, cx| window.render_frame(cx));
    }
    assert!(pending(&ws, cx, "f299.png"), "the rows now in view ask");
    // Not f000: the list renders its first item each frame to measure the row height, so that one keeps asking.
    assert!(!pending(&ws, cx, "f001.png"), "the rows scrolled away dropped their decodes");
    let all = requested(&ws, cx);
    assert_eq!(all.iter().filter(|p| **p == path("f001.png")).count(), 1, "each row asks once");
    assert!(all.len() < 80, "two screens of rows asked: {}", all.len());
}

#[gpui_kit::test]
fn th09_an_image_row_shows_its_thumbnail_and_other_files_their_page(cx: &mut TestAppContext) {
    let env = Env::new(&["notes.txt"]);
    image::RgbImage::from_pixel(300, 200, image::Rgb([200, 90, 20])).save(env.work().join("photo.png")).unwrap();
    let (ws, cx) = open(cx, &env);
    settle_until(&ws, cx, "the thumbnail of photo.png", |cx| {
        cx.update(|window, cx| window.render_frame(cx));
        cx.debug_bounds("thumbnail-photo.png").is_some()
    });
    assert!(cx.debug_bounds("thumbnail-notes.txt").is_none());
}

fn requested_count(ws: &Entity<Workspace>, cx: &mut VisualTestContext, path: &std::path::Path) -> usize {
    ws.read_with(cx, |w, _| w.thumbs.borrow().requested.iter().filter(|p| *p == path).count())
}

#[gpui_kit::test]
fn th09_a_file_imageio_cannot_read_keeps_its_page_and_is_not_tried_again(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let broken = env.work().join("broken.png");
    std::fs::write(&broken, b"not a png").unwrap();
    let (ws, cx) = open(cx, &env);
    settle_until(&ws, cx, "the failed decode of broken.png", |cx| {
        cx.update(|window, cx| window.render_frame(cx));
        ws.read_with(cx, |w, _| w.thumbs.borrow().cached(&broken).is_some())
    });
    for _ in 0..3 {
        cx.update(|window, cx| window.render_frame(cx));
    }
    assert_eq!(ws.read_with(cx, |w, _| w.thumbs.borrow().cached(&broken)), Some(None));
    assert_eq!(requested_count(&ws, cx, &broken), 1);
    assert!(cx.debug_bounds("thumbnail-broken.png").is_none());
}

#[gpui_kit::test]
fn th09_a_decode_finishing_after_its_row_scrolled_away_is_discarded(cx: &mut TestAppContext) {
    let _held = HeldThumbnails::new();
    let files: Vec<String> = (0..300).map(|i| format!("f{i:03}.png")).collect();
    let env = Env::new(&files.iter().map(String::as_str).collect::<Vec<_>>());
    let (ws, cx) = open(cx, &env);
    let f001 = env.work().join("f001.png");
    cx.update(|window, cx| window.render_frame(cx));
    let key = ws.read_with(cx, |w, _| w.thumbs.borrow().pending_key(&f001)).expect("f001 asked");

    keys(&ws, cx, "end");
    for _ in 0..2 {
        cx.update(|window, cx| window.render_frame(cx));
    }
    let image = std::sync::Arc::new(gpui_kit::RenderImage::new(vec![image::Frame::new(image::RgbaImage::new(1, 1))]));
    ws.update(cx, |w, cx| w.finish_thumbnail(key, Some(image), cx));
    assert!(ws.read_with(cx, |w, _| w.thumbs.borrow().cached(&f001)).is_none());
}

#[gpui_kit::test]
fn th09_a_changed_file_asks_again_and_symlinks_never_ask(cx: &mut TestAppContext) {
    let _held = HeldThumbnails::new();
    let env = Env::new(&["a.png"]);
    std::os::unix::fs::symlink(env.work().join("a.png"), env.work().join("link.png")).unwrap();
    let (ws, cx) = open(cx, &env);
    let a = env.work().join("a.png");
    cx.update(|window, cx| window.render_frame(cx));
    assert_eq!(requested_count(&ws, cx, &a), 1);
    assert_eq!(requested_count(&ws, cx, &env.work().join("link.png")), 0);

    ws.update(cx, |w, cx| {
        let mut changed = w.cache.get(&env.work()).and_then(|l| l.entries.iter().find(|e| e.path == a)).cloned().expect("a.png listed");
        changed.size = Some(changed.size.unwrap_or(0) + 1);
        w.thumbnail(&changed, cx);
    });
    assert_eq!(requested_count(&ws, cx, &a), 2, "a new size is a new thumbnail");
}

/// TH-27: Quick Look's thumbnail replaces the page of a PDF; one it could not draw keeps the page and is not asked
/// for again.
#[gpui_kit::test]
fn th27_a_pdf_row_shows_its_thumbnail_and_a_failed_one_keeps_its_page(cx: &mut TestAppContext) {
    let _held = HeldThumbnails::new();
    let env = Env::new(&["doc.pdf", "bad.pdf"]);
    let (ws, cx) = open(cx, &env);
    let (doc, bad) = (env.work().join("doc.pdf"), env.work().join("bad.pdf"));
    cx.update(|window, cx| window.render_frame(cx));
    let key =
        |path: &std::path::Path, cx: &mut VisualTestContext| ws.read_with(cx, |w, _| w.thumbs.borrow().pending_key(path)).expect("asked");
    let (doc_key, bad_key) = (key(&doc, cx), key(&bad, cx));

    let image = std::sync::Arc::new(gpui_kit::RenderImage::new(vec![image::Frame::new(image::RgbaImage::new(1, 1))]));
    ws.update(cx, |w, cx| {
        w.finish_thumbnail(doc_key, Some(image), cx);
        w.finish_thumbnail(bad_key, None, cx);
    });
    for _ in 0..3 {
        cx.update(|window, cx| window.render_frame(cx));
    }
    assert!(cx.debug_bounds("thumbnail-doc.pdf").is_some());
    assert!(cx.debug_bounds("thumbnail-bad.pdf").is_none());
    assert_eq!(requested_count(&ws, cx, &bad), 1);
}

#[gpui_kit::test]
fn th09_image_rows_on_a_network_share_never_ask(cx: &mut TestAppContext) {
    let _held = HeldThumbnails::new();
    let env = Env::new(&["a.png", "b.pdf"]);
    let share = Mount { local: false, ..mount(&env.work().to_string_lossy(), false, None) };
    use_fixed_mounts(Some(vec![mount("/", true, None), share]));
    let _reset = KernelMounts;
    let (ws, cx) = open(cx, &env);
    cx.update(|window, cx| window.render_frame(cx));
    assert_eq!(requested_count(&ws, cx, &env.work().join("a.png")), 0);
    assert_eq!(requested_count(&ws, cx, &env.work().join("b.pdf")), 0);
}

/// TH-C6: a cloud placeholder keeps its page visual, and a download (same path, mtime and size) gets its thumbnail
/// once the folder lists again.
#[gpui_kit::test]
fn th09_a_cloud_placeholder_is_asked_again_once_its_folder_lists_again(cx: &mut TestAppContext) {
    let _held = HeldThumbnails::new();
    let env = Env::new(&["cloud.png"]);
    let (ws, cx) = open(cx, &env);
    let cloud = env.work().join("cloud.png");
    cx.update(|window, cx| window.render_frame(cx));
    let key = ws.read_with(cx, |w, _| w.thumbs.borrow().pending_key(&cloud)).expect("asked");
    let listing = ws.read_with(cx, |w, _| w.cache.get(&env.work()).map(|l| l.version)).expect("listed");

    ws.update(cx, |w, cx| w.finish_placeholder(key, listing, cx));
    for _ in 0..3 {
        cx.update(|window, cx| window.render_frame(cx));
    }
    assert_eq!(requested_count(&ws, cx, &cloud), 1, "not asked again while the folder is unchanged");

    cx.dispatch_action(Refresh);
    settle(&ws, cx);
    cx.update(|window, cx| window.render_frame(cx));
    assert_eq!(requested_count(&ws, cx, &cloud), 2, "asked again after the folder listed again");
}

/// TH-17 (N3): the guide's 12 pt gap between a row's thumbnail and its name (Standard text size).
#[gpui_kit::test]
fn th17_twelve_points_between_thumbnail_and_name(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    image::RgbImage::from_pixel(200, 200, image::Rgb([200, 90, 20])).save(env.work().join("photo.png")).unwrap();
    let (ws, cx) = open(cx, &env);
    settle_until(&ws, cx, "the thumbnail of photo.png", |cx| {
        cx.update(|window, cx| window.render_frame(cx));
        cx.debug_bounds("thumbnail-photo.png").is_some()
    });
    let (thumbnail, name) = (cx.debug_bounds("thumbnail-photo.png").unwrap(), cx.debug_bounds("list-name-photo.png").unwrap());
    let gap = f32::from(name.left() - thumbnail.right());
    assert!((gap - 12.).abs() < 0.5, "thumbnail {thumbnail:?}, name {name:?}");
}

/// TH-17 N4/N5/F4: the keyboard cursor's row wears the 2 pt focus ring on its inset pill (6 pt from the row's sides,
/// 2 pt from its edges), inside the row, so the list does not clip it on the first row; a click hides the ring again
/// (focus-visible).
#[gpui_kit::test]
fn the_focus_ring_shows_after_keys_around_the_cursor_row_and_a_click_hides_it(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt", "b.txt", "c.txt"]);
    let (ws, cx) = open(cx, &env);
    keys(&ws, cx, "down");
    let cursor = ws.read_with(cx, |w, _| w.tab().cursor.clone()).expect("a cursor row");
    assert_eq!(cursor.file_name().unwrap(), "a.txt", "the first row");
    let row = row_bounds(cx, "a.txt").expect("cursor row drawn");
    let ring = cx.debug_bounds("row-focus-ring").expect("a ring after keyboard input");
    assert_eq!((ring.left() - row.left(), row.right() - ring.right()), (px(6.), px(6.)), "ring on the 6 pt pill");
    // The pill sits inside the row's 1 pt bottom separator, so it ends 1 pt higher than 2 pt above the row's outer edge.
    assert_eq!((ring.top() - row.top(), row.bottom() - ring.bottom()), (px(2.), px(3.)), "and on it vertically");

    cx.simulate_click(row.center(), gpui_kit::Modifiers::none());
    settle(&ws, cx);
    cx.update(|window, cx| window.render_frame(cx));
    assert!(cx.debug_bounds("row-focus-ring").is_none(), "no ring after a click");
}
