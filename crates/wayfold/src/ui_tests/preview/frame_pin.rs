//! TH-20 (R16, D9): Frame's reference is pinned by identity per window, shown beside the active item, followed through
//! a rename outside WayFold, shown as missing once gone, and never saved.

use super::harness::{Env, keys, open, settle, settle_until};
use crate::app::actions::{ModeFrame, PinReference, Refresh, ToggleWipe};
use crate::app::settings_model::{Mode, Settings};
use crate::ui::preview::window::{FRAME_PAIR_SHARE, FRAME_SHARE};
use crate::ui::shell::workspace::Workspace;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{Entity, TestAppContext, VisualTestContext};
use std::path::PathBuf;

const WINDOW_W: f32 = 1400.;

fn save_image(env: &Env, name: &str) {
    image::RgbImage::from_pixel(8, 6, image::Rgb([20, 90, 200])).save(env.work().join(name)).unwrap();
}

fn pinned(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> Option<PathBuf> {
    ws.read_with(cx, |w, _| w.pin.as_ref().map(|p| p.entry.path.clone()))
}

fn drawn(cx: &mut VisualTestContext, selector: &'static str) -> bool {
    cx.update(|window, cx| window.render_frame(cx));
    cx.debug_bounds(selector).is_some()
}

/// Selects the first image and pins it; Frame shows it once its preview has loaded.
fn pin_first(ws: &Entity<Workspace>, cx: &mut VisualTestContext) {
    keys(ws, cx, "down");
    cx.dispatch_action(PinReference);
    settle_until(ws, cx, "reference drawn", |cx| drawn(cx, "pin-image"));
}

#[gpui_kit::test]
fn th20_the_reference_stays_while_stepping_and_unpin_clears_it(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    save_image(&env, "a.png");
    save_image(&env, "b.png");
    let (ws, cx) = open(cx, &env);
    let width = |ws: &Entity<Workspace>, cx: &mut VisualTestContext| ws.read_with(cx, |w, _| w.side_preview_width(WINDOW_W));

    pin_first(&ws, cx);
    assert_eq!(cx.read(|cx| cx.global::<Settings>().mode), Mode::Frame, "pinning shows Frame");
    assert!(ws.read_with(cx, |w, _| w.preview_open), "Frame opens the inspector");
    assert_eq!(width(&ws, cx), WINDOW_W * FRAME_PAIR_SHARE, "a pair gets half the window");

    keys(&ws, cx, "down");
    settle_until(&ws, cx, "b staged", |cx| ws.read_with(cx, |w, _| w.preview.path == Some(env.work().join("b.png"))));
    assert_eq!(pinned(&ws, cx), Some(env.work().join("a.png")), "stepping keeps the reference");
    assert!(drawn(cx, "pin-image") && drawn(cx, "preview-image"), "both sides are drawn");
    assert!(drawn(cx, "pin-caption"), "the reference is labelled with a pin");

    cx.dispatch_action(PinReference);
    settle(&ws, cx);
    assert_eq!(pinned(&ws, cx), None);
    assert!(!drawn(cx, "pin-caption"), "the pair is gone");
    assert_eq!(width(&ws, cx), WINDOW_W * FRAME_SHARE, "a single item gets Frame's share");

    // A dragged Frame width is kept, also for a pair, and leaves the other modes' width alone.
    let glide_width = ws.read_with(cx, |w, _| w.prefs.preview_width);
    ws.update(cx, |w, cx| w.resize_side_preview(500., WINDOW_W, cx));
    cx.dispatch_action(PinReference);
    settle(&ws, cx);
    assert_eq!(width(&ws, cx), 500.);
    assert_eq!(ws.read_with(cx, |w, _| w.prefs.preview_width), glide_width);
}

#[gpui_kit::test]
fn th20_a_reference_renamed_outside_is_followed_and_a_deleted_one_shows_missing(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    save_image(&env, "a.png");
    save_image(&env, "b.png");
    let (ws, cx) = open(cx, &env);
    pin_first(&ws, cx);
    keys(&ws, cx, "down");

    let renamed = env.work().join("c.png");
    std::fs::rename(env.work().join("a.png"), &renamed).unwrap();
    // The watcher is stopped in tests: a refresh stands for its event.
    cx.dispatch_action(Refresh);
    settle_until(&ws, cx, "reference followed", |cx| pinned(&ws, cx) == Some(renamed.clone()));
    assert!(drawn(cx, "pin-image"), "the renamed reference still shows");

    std::fs::remove_file(&renamed).unwrap();
    cx.dispatch_action(Refresh);
    settle_until(&ws, cx, "reference missing", |cx| drawn(cx, "pin-missing"));
    cx.update(|window, cx| window.click("pin-unpin-missing", cx));
    settle(&ws, cx);
    assert_eq!(pinned(&ws, cx), None, "Unpin in the missing note clears the pin");
}

#[gpui_kit::test]
fn th20_the_pin_is_gone_after_a_restart(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    save_image(&env, "a.png");
    let (ws, cx) = open(cx, &env);
    pin_first(&ws, cx);
    ws.update(cx, |w, cx| w.save_session(cx));

    let (reopened, cx) = open(cx, &env);
    assert_eq!(pinned(&reopened, cx), None);
}

/// TH-20: content other than images uses the normal renderer on both sides of the pair.
#[gpui_kit::test]
fn th20_text_files_are_compared_side_by_side(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    std::fs::write(env.work().join("a.txt"), "reference text").unwrap();
    std::fs::write(env.work().join("b.txt"), "active text").unwrap();
    let (ws, cx) = open(cx, &env);
    keys(&ws, cx, "down");
    cx.dispatch_action(PinReference);
    keys(&ws, cx, "down");
    settle_until(&ws, cx, "both texts drawn", |cx| drawn(cx, "pin-text") && drawn(cx, "preview-text"));
    assert!(cx.update(|window, _| window.find("pin-caption-icon").label() == Some("Pinned reference")), "the pin is named");
    assert!(!slide_offered(cx), "no slider for text");
}

/// TH-20 review: Frame's share of a wide window is not cut to the other modes' widest side pane.
#[gpui_kit::test]
fn th20_frame_share_may_pass_the_side_pane_limit(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    save_image(&env, "a.png");
    let (ws, cx) = open(cx, &env);
    pin_first(&ws, cx);
    let wide = 2400.;
    assert_eq!(ws.read_with(cx, |w, _| w.side_preview_width(wide)), wide * FRAME_PAIR_SHARE);
}

fn slide_offered(cx: &mut VisualTestContext) -> bool {
    cx.update(|window, cx| {
        window.render_frame(cx);
        window.try_find("preview-wipe").is_some()
    })
}

fn wipe_value(cx: &mut VisualTestContext) -> Option<String> {
    cx.update(|window, cx| {
        window.render_frame(cx);
        window.try_find("wipe-divider").and_then(|d| d.value().map(str::to_owned))
    })
}

/// TH-21: Slide is offered for two images only; the divider takes Left/Right in 5% steps and Escape returns to Pair.
#[gpui_kit::test]
fn th21_the_wipe_slider_compares_two_images(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    // Large enough for a viewport the mouse can drag in.
    for name in ["a.png", "b.png"] {
        image::RgbImage::from_pixel(800, 600, image::Rgb([20, 90, 200])).save(env.work().join(name)).unwrap();
    }
    std::fs::write(env.work().join("c.txt"), "text").unwrap();
    let (ws, cx) = open(cx, &env);
    keys(&ws, cx, "down");
    cx.dispatch_action(ModeFrame);
    settle_until(&ws, cx, "a decoded", |cx| ws.read_with(cx, |w, _| w.preview.shown_image().is_some()));
    assert!(!slide_offered(cx), "one image alone, without a reference, has nothing to compare");
    cx.dispatch_action(PinReference);
    settle_until(&ws, cx, "reference drawn", |cx| drawn(cx, "pin-image"));

    keys(&ws, cx, "down");
    let b = env.work().join("b.png");
    settle_until(&ws, cx, "b decoded", |cx| {
        ws.read_with(cx, |w, _| w.preview.path.as_ref() == Some(&b) && w.preview.shown_image().is_some())
    });
    assert!(slide_offered(cx), "two images offer Slide");
    cx.update(|window, cx| window.click("preview-wipe", cx));
    settle(&ws, cx);
    assert_eq!(wipe_value(cx).as_deref(), Some("50 %"));
    let divider = cx.update(|window, _| window.find("wipe-divider"));
    assert_eq!(divider.role(), Some(gpui_kit::Role::Slider));
    assert_eq!(divider.label(), Some("Reveal pinned reference"));
    assert!(drawn(cx, "wipe-reference") && !drawn(cx, "pin-caption"), "one viewport instead of the pair");

    cx.update(|window, cx| window.press("right", cx));
    assert_eq!(wipe_value(cx).as_deref(), Some("55 %"));
    cx.update(|window, cx| window.press("left", cx));
    cx.update(|window, cx| window.press("left", cx));
    assert_eq!(wipe_value(cx).as_deref(), Some("45 %"));
    assert_eq!(pinned(&ws, cx), Some(env.work().join("a.png")), "the arrows move the divider, not the cursor");

    // Dragging puts the divider under the mouse.
    let from = cx.update(|window, _| window.find("wipe-divider").bounds()).center();
    let reference = cx.debug_bounds("wipe-reference").expect("reference drawn");
    let to = gpui_kit::point(reference.left() + reference.size.width * 0.25, from.y);
    cx.update(|window, cx| window.drag(from, to, cx));
    assert_eq!(wipe_value(cx).as_deref(), Some("25 %"));

    cx.update(|window, cx| window.press("escape", cx));
    settle(&ws, cx);
    assert_eq!(wipe_value(cx), None, "Escape returns to the pair");
    assert!(drawn(cx, "pin-caption"));
    assert!(ws.read_with(cx, |w, _| w.preview_open), "Escape on the divider keeps the inspector open");

    // A text file as the active item: no slider, and the action is off.
    keys(&ws, cx, "down");
    settle(&ws, cx);
    assert!(!slide_offered(cx));
    cx.dispatch_action(ToggleWipe);
    settle(&ws, cx);
    assert!(!ws.read_with(cx, |w, _| w.pin.as_ref().is_some_and(|p| p.wipe)));
}

/// Three images; a.png pinned, b.png active and Slide on, so the divider holds the keyboard.
fn sliding(cx: &mut TestAppContext) -> (Env, Entity<Workspace>, &mut VisualTestContext) {
    let env = Env::new(&[]);
    for name in ["a.png", "b.png", "c.png"] {
        save_image(&env, name);
    }
    let (ws, cx) = open(cx, &env);
    pin_first(&ws, cx);
    keys(&ws, cx, "down");
    let b = env.work().join("b.png");
    settle_until(&ws, cx, "b decoded", |cx| {
        ws.read_with(cx, |w, _| w.preview.path.as_ref() == Some(&b) && w.preview.shown_image().is_some())
    });
    cx.update(|window, cx| window.click("preview-wipe", cx));
    settle(&ws, cx);
    assert!(wipe_value(cx).is_some(), "the slider is shown");
    (env, ws, cx)
}

fn cursor(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> Option<PathBuf> {
    ws.read_with(cx, |w, _| w.focused_entry().map(|e| e.path))
}

/// TH-21 review: Unpin while sliding hands the keyboard back to the list.
#[gpui_kit::test]
fn th21_unpin_while_sliding_keeps_the_list_keys(cx: &mut TestAppContext) {
    let (env, ws, cx) = sliding(cx);
    cx.update(|window, cx| window.click("preview-pin", cx));
    settle(&ws, cx);
    assert_eq!(pinned(&ws, cx), None);
    keys(&ws, cx, "down");
    assert_eq!(cursor(&ws, cx), Some(env.work().join("c.png")));
}

/// TH-21 review: a mode switch while sliding (here from Settings, as from another window) keeps the list keys.
#[gpui_kit::test]
fn th21_mode_switch_while_sliding_keeps_the_list_keys(cx: &mut TestAppContext) {
    let (env, ws, cx) = sliding(cx);
    cx.update(|_, cx| Settings::update(cx, |s| s.mode = Mode::Glide));
    settle(&ws, cx);
    keys(&ws, cx, "down");
    assert_eq!(cursor(&ws, cx), Some(env.work().join("c.png")));
}

/// TH-21 review: stepping on from the slider hides it until the next image is decoded; then the slider has the arrow
/// keys again without a click.
#[gpui_kit::test]
fn th21_stepping_on_from_the_slider_gives_it_the_keys_back(cx: &mut TestAppContext) {
    let (env, ws, cx) = sliding(cx);
    let c = env.work().join("c.png");
    // As a click in the film strip: its buttons never take focus, so the divider keeps it while c decodes.
    cx.update(|window, cx| {
        window.render_frame(cx);
        window.click("film-2", cx);
    });
    settle_until(&ws, cx, "c decoded", |cx| {
        ws.read_with(cx, |w, _| w.preview.path.as_ref() == Some(&c) && w.preview.shown_image().is_some())
    });
    settle(&ws, cx);
    keys(&ws, cx, "left");
    assert_eq!(wipe_value(cx).as_deref(), Some("45 %"));
}

/// TH-21: Frame's stage glows with the staged image over the artwork, never over the flat base.
#[gpui_kit::test]
fn th21_the_backdrop_shows_over_artwork_only(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    save_image(&env, "a.png");
    let (ws, cx) = open(cx, &env);
    cx.update(|_, cx| Settings::update(cx, |s| s.background_art = true));
    keys(&ws, cx, "down");
    cx.dispatch_action(ModeFrame);
    settle_until(&ws, cx, "backdrop drawn", |cx| drawn(cx, "frame-backdrop"));

    cx.update(|_, cx| Settings::update(cx, |s| s.increase_contrast = true));
    settle(&ws, cx);
    assert!(!drawn(cx, "frame-backdrop"), "Increase contrast shows the flat base");
}

/// TH-17 M7: the reference and the active image meet at an 8 pt gap, so the pair reads as one comparison however
/// narrow the images are.
#[gpui_kit::test]
fn th17_the_pair_meets_at_an_eight_point_gap(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    save_image(&env, "a.png");
    save_image(&env, "b.png");
    let (ws, cx) = open(cx, &env);
    pin_first(&ws, cx);
    keys(&ws, cx, "down");
    settle_until(&ws, cx, "b drawn", |cx| drawn(cx, "preview-image"));
    let (reference, active) = (cx.debug_bounds("pin-image").unwrap(), cx.debug_bounds("preview-image").unwrap());
    assert_eq!(active.left() - reference.right(), gpui_kit::px(8.), "reference {reference:?}, active {active:?}");
}
