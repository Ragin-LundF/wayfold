//! TH-13: the preview's filmstrip and the Info button.

use super::harness::{Env, keys, open, settle, settle_until};
use crate::app::actions::TogglePreview;
use crate::ui::fileops::SizeState;
use crate::ui::shell::workspace::Workspace;
use crate::ui_tests::tools::duplicates::click;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{Entity, Modifiers, VisualTestContext};
use std::path::PathBuf;

fn save_image(env: &Env, name: &str) {
    image::RgbImage::from_pixel(8, 6, image::Rgb([20, 90, 200])).save(env.work().join(name)).unwrap();
}

fn selected(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> Vec<PathBuf> {
    ws.read_with(cx, |w, _| w.selected_entries().into_iter().map(|e| e.path).collect())
}

fn painted(cx: &mut VisualTestContext, id: &'static str) -> bool {
    cx.update(|window, cx| {
        window.render_frame(cx);
        window.try_find(id).is_some()
    })
}

/// The centre of the film item drawn for `name`.
fn film_item(cx: &mut VisualTestContext, name: &str) -> gpui_kit::Point<gpui_kit::Pixels> {
    cx.update(|window, cx| window.render_frame(cx));
    cx.debug_bounds(format!("film-{name}").leak()).expect("film item is drawn").center()
}

fn hover(ws: &Entity<Workspace>, cx: &mut VisualTestContext, name: &str) {
    let at = film_item(cx, name);
    cx.simulate_mouse_move(at, None, Modifiers::none());
    settle(ws, cx);
}

fn click_film(ws: &Entity<Workspace>, cx: &mut VisualTestContext, name: &str) {
    let at = film_item(cx, name);
    cx.simulate_click(at, Modifiers::none());
    settle(ws, cx);
}

#[gpui_kit::test]
fn hovering_a_film_item_shows_it_without_selecting_it_and_a_click_selects_it(cx: &mut gpui_kit::TestAppContext) {
    let env = Env::new(&[]);
    for name in ["a.png", "b.png", "c.png"] {
        save_image(&env, name);
    }
    let (ws, cx) = open(cx, &env);
    cx.dispatch_action(TogglePreview);
    keys(&ws, cx, "down");
    let a = env.work().join("a.png");
    assert_eq!(selected(&ws, cx), std::slice::from_ref(&a));

    hover(&ws, cx, "b.png");
    assert_eq!(selected(&ws, cx), std::slice::from_ref(&a), "a hovered candidate is never the selection (Rename/Trash target)");
    assert_eq!(ws.read_with(cx, |w, _| w.preview.path.clone()), Some(env.work().join("b.png")), "the stage shows the candidate");
    assert!(cx.debug_bounds("preview-candidate").is_some(), "the candidate's name is shown");

    // Leaving the strip restores the selection's preview.
    cx.simulate_mouse_move(gpui_kit::point(gpui_kit::px(5.), gpui_kit::px(5.)), None, Modifiers::none());
    settle(&ws, cx);
    cx.update(|window, cx| window.render_frame(cx));
    assert_eq!(ws.read_with(cx, |w, _| w.preview.path.clone()), Some(a));
    assert!(cx.debug_bounds("preview-candidate").is_none());

    click_film(&ws, cx, "c.png");
    assert_eq!(selected(&ws, cx), [env.work().join("c.png")], "a click commits the film item");

    click(&ws, cx, "film-next");
    assert_eq!(selected(&ws, cx), [env.work().join("a.png")], "the arrow wraps to the first image");
}

#[gpui_kit::test]
fn moving_the_cursor_ends_the_candidate(cx: &mut gpui_kit::TestAppContext) {
    let env = Env::new(&[]);
    for name in ["a.png", "b.png", "c.png"] {
        save_image(&env, name);
    }
    let (ws, cx) = open(cx, &env);
    cx.dispatch_action(TogglePreview);
    keys(&ws, cx, "down");
    hover(&ws, cx, "c.png");
    assert!(ws.read_with(cx, |w, _| w.preview.candidate.is_some()));

    keys(&ws, cx, "down");
    assert_eq!(ws.read_with(cx, |w, _| w.preview.candidate.clone()), None, "Down shows the new selection, not the old peek");
    assert_eq!(ws.read_with(cx, |w, _| w.preview.path.clone()), Some(env.work().join("b.png")));
}

#[gpui_kit::test]
fn a_folder_without_images_has_no_filmstrip(cx: &mut gpui_kit::TestAppContext) {
    let env = Env::new(&["notes.txt", "readme.md"]);
    std::fs::create_dir(env.work().join("photos.png")).unwrap();
    let (ws, cx) = open(cx, &env);
    cx.dispatch_action(TogglePreview);
    keys(&ws, cx, "down");

    assert!(painted(cx, "preview-info-button"), "the preview shows");
    assert!(
        !painted(cx, "film-next") && cx.debug_bounds("film-photos.png").is_none(),
        "no strip: a folder named like an image is no image"
    );
}

#[gpui_kit::test]
fn the_info_button_opens_get_info(cx: &mut gpui_kit::TestAppContext) {
    let env = Env::new(&[]);
    let folder = env.work().join("photos");
    std::fs::create_dir(&folder).unwrap();
    let (ws, cx) = open(cx, &env);
    cx.dispatch_action(TogglePreview);
    keys(&ws, cx, "down");
    let sized = |cx: &mut VisualTestContext| ws.read_with(cx, |w, _| matches!(w.folder_sizes.get(&folder), Some(SizeState::Done(_))));
    settle_until(&ws, cx, "folder sized", sized);
    ws.update(cx, |w, _| w.folder_sizes.clear());

    click(&ws, cx, "preview-info-button");
    assert!(ws.read_with(cx, |w, _| w.folder_sizes.contains_key(&folder)), "Get Info sizes the selected folder again");
}
