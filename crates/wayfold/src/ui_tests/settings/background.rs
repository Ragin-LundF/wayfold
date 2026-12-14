//! T-538: the user's own window background in Settings > Appearance, and the roomier Settings window.

use super::harness::{Env, keys, open, scroll_settings_to, set_ui_size, settle, settle_until};
use crate::app::settings_model::{Accent, BackgroundVeil, Settings, Theme, UiSize};
use crate::assets::artwork;
use crate::ui::settings::SettingsView;
use crate::ui::settings::background::{BackgroundNote, apply_import, next_ticket, use_test_pick};
use crate::ui::shell::theme;
use crate::ui::shell::workspace::Workspace;
use gpui_kit::component::WindowExt as _;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{Entity, TestAppContext, VisualTestContext, px, size};
use std::path::{Path, PathBuf};
use wayfold_core::store::background::import_background;
use wayfold_core::store::storage;

fn settings_view(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> Entity<SettingsView> {
    ws.read_with(cx, |w, _| w.dialog_view.as_ref().and_then(|v| v.upgrade()))
        .and_then(|v| v.downcast::<SettingsView>().ok())
        .expect("the dialog shows a SettingsView")
}

fn note(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> Option<BackgroundNote> {
    settings_view(ws, cx).read_with(cx, |v, _| v.background_note())
}

fn custom(cx: &mut VisualTestContext) -> Option<PathBuf> {
    cx.read(|cx| cx.global::<Settings>().custom_background.clone())
}

fn art_shown(cx: &mut VisualTestContext, source: String) -> bool {
    cx.update(|window, cx| window.render_frame(cx));
    cx.debug_bounds(Box::leak(format!("window-art {source}").into_boxed_str())).is_some()
}

fn open_appearance(ws: &Entity<Workspace>, cx: &mut VisualTestContext) {
    keys(ws, cx, "cmd-, cmd-4");
    scroll_settings_to(cx, "settings-background-choose");
}

fn click(ws: &Entity<Workspace>, cx: &mut VisualTestContext, id: &'static str) {
    scroll_settings_to(cx, id);
    cx.update(|window, cx| window.click(id, cx));
    settle(ws, cx);
}

/// Picks `file` with "Choose Image…" and waits until the import has answered (each call here changes the image or notes why not).
fn choose(ws: &Entity<Workspace>, cx: &mut VisualTestContext, file: &Path) {
    let before = custom(cx);
    use_test_pick(Some(file.to_path_buf()));
    click(ws, cx, "settings-background-choose");
    // The click clears the last note; the import answers with a new note, a new image or both.
    settle_until(ws, cx, "background import answered", |cx| {
        matches!(note(ws, cx), Some(BackgroundNote::Warning(_) | BackgroundNote::Error(_))) || custom(cx) != before
    });
    use_test_pick(None);
}

fn png(env: &Env, name: &str, width: u32, height: u32) -> PathBuf {
    let path = env.root.join("work").join(name);
    image::RgbaImage::new(width, height).save(&path).unwrap();
    path
}

fn saved_copies(env: &Env) -> Vec<PathBuf> {
    std::fs::read_dir(env.root.join("data/backgrounds")).map_or_else(|_| Vec::new(), |d| d.flatten().map(|e| e.path()).collect())
}

#[gpui_kit::test]
fn a_chosen_image_is_copied_saved_and_shown_over_every_theme_until_removed(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let (ws, cx) = open(cx, &env);
    let small = png(&env, "holiday.png", 1200, 750);
    open_appearance(&ws, cx);

    choose(&ws, cx, &small);
    let copy = custom(cx).expect("the image is set");
    assert_eq!(saved_copies(&env), vec![copy.clone()], "a copy in the data folder, not the original");
    assert!(matches!(note(&ws, cx), Some(BackgroundNote::Warning(w)) if w.contains("1200 × 750")), "small images warn");
    let shown = copy.display().to_string();
    assert!(art_shown(cx, shown.clone()) && !art_shown(cx, artwork(Theme::Glacier).into()), "replaces the theme's artwork");
    settle_until(&ws, cx, "path saved", |_| storage::load::<Settings>("settings").custom_background.as_ref() == Some(&copy));

    std::fs::remove_file(&small).unwrap();
    cx.update(|_, cx| {
        Settings::update(cx, |s| s.choose_theme(Theme::Dusk));
        theme::apply(cx);
    });
    assert!(art_shown(cx, shown.clone()), "kept over another theme, with the original gone");
    cx.update(|_, cx| {
        Settings::update(cx, |s| s.increase_contrast = true);
        theme::apply(cx);
    });
    assert!(!art_shown(cx, shown.clone()), "Increase contrast still makes the window flat");
    cx.update(|_, cx| Settings::update(cx, |s| s.increase_contrast = false));

    let sharp = png(&env, "sharp.png", 2400, 1500);
    choose(&ws, cx, &sharp);
    assert_eq!(note(&ws, cx), None, "2400 × 1500 needs no warning");
    let replaced = custom(cx).unwrap();
    assert_eq!(saved_copies(&env), vec![replaced], "the older copy is gone");

    click(&ws, cx, "settings-background-remove");
    assert_eq!(custom(cx), None);
    assert!(art_shown(cx, artwork(Theme::Dusk).into()), "back to the theme's artwork");
    settle_until(&ws, cx, "copy deleted", |_| saved_copies(&env).is_empty());
    settle_until(&ws, cx, "removal saved", |_| storage::load::<Settings>("settings").custom_background.is_none());
}

/// TH-17 N14: with an own image, Appearance offers the veil's strength; 60 % fits sidebar text to the lighter veil.
#[gpui_kit::test]
fn the_veil_strength_shows_with_an_own_image_and_refits_sidebar_text(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let (ws, cx) = open(cx, &env);
    open_appearance(&ws, cx);
    let veil_shown = |cx: &mut VisualTestContext| {
        cx.update(|window, cx| {
            window.render_frame(cx);
            window.try_find("settings-background-veil-60").is_some()
        })
    };
    assert!(!veil_shown(cx), "no strength without an own image");

    choose(&ws, cx, &png(&env, "holiday.png", 300, 200));
    assert!(veil_shown(cx));
    click(&ws, cx, "settings-background-veil-60");
    assert_eq!(cx.read(|cx| cx.global::<Settings>().background_veil), BackgroundVeil::Light);
    let share = theme::custom_veil(Theme::Glacier, BackgroundVeil::Light);
    let fitted = theme::Palette::with_veil(Theme::Glacier, Accent::ThemeDefault, false, share).sidebar_muted;
    assert_eq!(cx.read(|cx| theme::palette(cx).sidebar_muted), fitted, "sidebar text fitted to the 60 % veil");
    settle_until(&ws, cx, "veil saved", |_| storage::load::<Settings>("settings").background_veil == BackgroundVeil::Light);
}

/// TH-17 F1: a 60 % veil stored without an image takes effect when an image is chosen, and ends when it is removed.
#[gpui_kit::test]
fn choosing_or_removing_an_image_refits_sidebar_text_to_the_stored_veil(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let (ws, cx) = open(cx, &env);
    let sidebar_muted = |cx: &mut VisualTestContext| cx.read(|cx| theme::palette(cx).sidebar_muted);
    let fitted = |veil| {
        theme::Palette::with_veil(Theme::Glacier, Accent::ThemeDefault, false, theme::custom_veil(Theme::Glacier, veil)).sidebar_muted
    };
    cx.update(|_, cx| Settings::update(cx, |s| s.background_veil = BackgroundVeil::Light));
    open_appearance(&ws, cx);

    choose(&ws, cx, &png(&env, "holiday.png", 300, 200));
    assert_eq!(sidebar_muted(cx), fitted(BackgroundVeil::Light), "fitted to the stored 60 % veil once an image shows");
    click(&ws, cx, "settings-background-remove");
    assert_eq!(sidebar_muted(cx), fitted(BackgroundVeil::default()), "back to the artwork's fit");
}

#[gpui_kit::test]
fn unreadable_or_too_large_files_say_why_and_keep_the_current_background(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let (ws, cx) = open(cx, &env);
    let good = png(&env, "good.png", 300, 200);
    let fake = env.root.join("work/fake.jpg");
    std::fs::write(&fake, "not a picture").unwrap();
    let huge = env.root.join("work/huge.heic");
    std::fs::File::create(&huge).unwrap().set_len(21 * 1024 * 1024).unwrap();
    open_appearance(&ws, cx);
    choose(&ws, cx, &good);
    let current = custom(cx);

    choose(&ws, cx, &fake);
    assert_eq!(note(&ws, cx), Some(BackgroundNote::Error("This file could not be read as an image.".into())));
    assert_eq!(custom(cx), current, "the setting is unchanged");
    choose(&ws, cx, &huge);
    assert!(matches!(note(&ws, cx), Some(BackgroundNote::Error(e)) if e.contains("20 MB")));
    assert_eq!(custom(cx), current);
    assert_eq!(saved_copies(&env).len(), 1, "a refused file leaves no copy");

    // Cancel in the panel changes nothing.
    click(&ws, cx, "settings-background-choose");
    assert_eq!(custom(cx), current);
}

/// Two picks from two Settings windows: the older import finishing last neither changes the setting nor deletes the
/// newer copy, and its own copy goes.
#[gpui_kit::test]
fn an_older_pick_finishing_last_is_ignored(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let (ws, cx) = open(cx, &env);
    let dir = env.root.join("data/backgrounds");
    let (first, second) = (next_ticket(), next_ticket());
    let older = import_background(&png(&env, "older.png", 300, 200), &dir, first);
    let newer = import_background(&png(&env, "newer.png", 300, 200), &dir, second).unwrap();
    let newer_path = newer.path.clone();

    let note = cx.update(|_, cx| apply_import(second, Ok(newer), cx));
    assert!(matches!(note, Some(BackgroundNote::Warning(_))));
    assert_eq!(cx.update(|_, cx| apply_import(first, older, cx)), None, "no note for a stale pick");
    assert_eq!(custom(cx).as_ref(), Some(&newer_path), "the setting keeps the newer image");
    settle_until(&ws, cx, "stale copy deleted", |_| saved_copies(&env) == vec![newer_path.clone()]);
    assert_eq!(
        cx.update(|_, cx| apply_import(first, Err("This image is too large.".into()), cx)),
        None,
        "a stale refusal says nothing either"
    );
}

/// A saved copy deleted behind the app's back: the next start shows the theme's artwork instead of an empty window.
#[gpui_kit::test]
fn a_missing_saved_copy_falls_back_to_the_theme_artwork(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let gone = env.root.join("data/backgrounds/custom-1.jpg");
    storage::save("settings", &Settings { custom_background: Some(gone), ..Settings::default() }).unwrap();
    let (_ws, cx) = open(cx, &env);
    assert_eq!(custom(cx), None);
    assert!(art_shown(cx, artwork(Settings::default().theme).into()));
}

#[gpui_kit::test]
fn reset_appearance_returns_to_the_theme_artwork(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let (ws, cx) = open(cx, &env);
    let image = png(&env, "mine.png", 300, 200);
    open_appearance(&ws, cx);
    choose(&ws, cx, &image);
    assert!(custom(cx).is_some());

    click(&ws, cx, "settings-reset-appearance");
    assert_eq!(custom(cx), None);
    assert!(art_shown(cx, artwork(Theme::Glacier).into()));
    settle_until(&ws, cx, "copy deleted", |_| saved_copies(&env).is_empty());
}

/// The body grows with the window up to its roomy height; in the smallest window Done stays visible at every text size.
#[gpui_kit::test]
fn settings_body_uses_the_room_and_done_stays_on_screen_in_the_smallest_window(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let (ws, cx) = open(cx, &env);
    cx.simulate_resize(size(px(1200.), px(800.)));
    keys(&ws, cx, "cmd-, cmd-4");
    let body = cx.debug_bounds("settings-body").unwrap();
    assert!(body.size.height >= px(460.) && body.size.width >= px(640.), "roomy at the default window size: {body:?}");

    cx.simulate_resize(size(px(760.), px(500.)));
    for ui_size in [UiSize::Small, UiSize::Standard, UiSize::Large] {
        set_ui_size(cx, ui_size);
        cx.update(|window, cx| window.render_frame(cx));
        let viewport = cx.update(|window, _| window.viewport_size());
        let done = cx.debug_bounds("primary-settings-done").expect("Done is drawn");
        let body = cx.debug_bounds("settings-body").unwrap();
        assert!(done.bottom() <= viewport.height, "{ui_size:?}: Done at {done:?} in a {viewport:?} window");
        assert!(body.size.height >= px(150.), "{ui_size:?}: the body keeps some room: {body:?}");
    }
    assert!(cx.update(|window, cx| window.has_active_dialog(cx)));
}

/// TH-17 M6: in the smallest window (760 x 500) the dialog sits 16 pt under the top, its tabs are one text row and the
/// body keeps at least 300 pt, with Done 16 pt or more above the window's bottom edge.
#[gpui_kit::test]
fn th17_settings_in_the_smallest_window_keep_room_for_their_content(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let (ws, cx) = open(cx, &env);
    cx.simulate_resize(size(px(760.), px(500.)));
    keys(&ws, cx, "cmd-,");
    for ui_size in [UiSize::Small, UiSize::Standard, UiSize::Large] {
        set_ui_size(cx, ui_size);
        cx.update(|window, cx| window.render_frame(cx));
        let done = cx.debug_bounds("primary-settings-done").expect("Done is drawn");
        let body = cx.debug_bounds("settings-body").unwrap();
        let tab = cx.update(|window, _| window.find(("settings-tab", 0usize)).bounds());
        assert!(body.size.height >= px(300.), "{ui_size:?}: body {body:?}");
        // The dialog's own 16 pt padding lies under Done.
        assert!(done.bottom() <= px(500. - 16. - 16.), "{ui_size:?}: Done {done:?}");
        assert!(tab.size.height <= px(36.) && tab.top() < px(100.), "{ui_size:?}: one text row of tabs near the top: {tab:?}");
    }
}
