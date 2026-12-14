//! U15: the theme toggle flips light/dark and persists the theme in the temp data dir. RD-02: the accent.

use super::harness::{Env, open, settle_until};
use crate::app::actions::ToggleTheme;
use crate::app::settings_model::{Accent, Settings, Theme};
use crate::assets::artwork;
use crate::ui::shell::theme::{self, palette};
use crate::ui::shell::workspace::Workspace;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::{Entity, TestAppContext, VisualTestContext, point, px, rgb};
use wayfold_core::platform::AccessibilityFlags;
use wayfold_core::store::storage;

fn light_theme(cx: &mut VisualTestContext) -> bool {
    cx.read(|cx| cx.global::<Settings>().theme.is_light())
}

fn toggle_and_check(ws: &Entity<Workspace>, cx: &mut VisualTestContext, light: bool) {
    cx.dispatch_action(ToggleTheme);
    assert_eq!(light_theme(cx), light);
    assert_eq!(cx.update(|_, cx| cx.theme().is_dark()), !light);
    // Settings are saved on a pool thread; startup (`main`) reads them back with `Settings::load`.
    settle_until(ws, cx, "settings saved", |_| storage::load::<Settings>("settings").theme.is_light() == light);
}

#[gpui_kit::test]
fn u15_theme_toggle_switches_mode_and_persists_settings(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let (ws, cx) = open(cx, &env);
    assert_eq!(storage::data_dir(), env.root.join("data"));
    assert!(light_theme(cx), "fresh install: Glacier (TH-01 D5)");

    toggle_and_check(&ws, cx, false);
    toggle_and_check(&ws, cx, true);
    toggle_and_check(&ws, cx, false);

    // A new start restores the saved preference.
    let (_reopened, cx) = open(cx, &env);
    assert!(!light_theme(cx));
}

/// Primary buttons (and the selected option of a choice row) use the accent blue in both themes.
#[gpui_kit::test]
fn primary_buttons_use_the_accent_color(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let (_ws, cx) = open(cx, &env);
    for _ in 0..2 {
        let (accent, button, selected) = cx.update(|_, cx| {
            let t = cx.theme();
            (palette(cx).accent, t.tokens.button_primary.color, t.tokens.button_primary_active.color)
        });
        assert_eq!(button, accent);
        assert_eq!(selected.h, accent.h, "selected primary keeps the accent hue");
        cx.dispatch_action(ToggleTheme);
    }
}

/// RD-02: one accent value drives the palette and the gpui-component tokens that were stock blue.
#[gpui_kit::test]
fn a_new_accent_recolors_palette_and_component_tokens(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let (_ws, cx) = open(cx, &env);
    let blue = cx.read(|cx| palette(cx).accent);

    cx.update(|_, cx| {
        cx.global_mut::<Settings>().accent = Accent::Purple;
        theme::apply(cx);
        let (t, p) = (cx.theme(), palette(cx));
        assert_ne!(p.accent, blue);
        assert_eq!(p.accent, rgb(theme::accent_rgb(Accent::Purple, false)).into());
        for (token, value) in [
            ("primary", t.primary),
            ("ring", t.ring),
            ("drag_border", t.drag_border),
            ("list_active_border", t.list_active_border),
            ("list_highlight_foreground", t.list_highlight_foreground),
        ] {
            assert_eq!(value, p.accent, "{token}");
        }
        assert_eq!(t.drop_target, p.accent.opacity(0.25), "the light theme's drop target alpha");
        assert_eq!(t.list_active, p.selection, "selected rows use the accent's tint");
        assert_eq!((t.primary_foreground, t.button_primary_foreground), (p.accent_fg, p.accent_fg));
    });
}

/// RD-04: System takes the macOS accent's preset and follows a change when a WayFold window becomes active.
/// Under a preset the change refreshes only the System swatch's color.
#[gpui_kit::test]
fn system_follows_the_macos_accent_on_window_activation(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let (_ws, cx) = open(cx, &env);
    let accent = |cx: &mut VisualTestContext| cx.read(|cx| palette(cx).accent);

    theme::TEST_SYSTEM_ACCENT.set(Some(5));
    cx.update(|_, cx| {
        cx.global_mut::<Settings>().theme = Theme::Ink;
        cx.global_mut::<Settings>().accent = Accent::System;
        theme::apply(cx);
    });
    assert_eq!(accent(cx), rgb(theme::accent_rgb(Accent::Purple, true)).into(), "5 is Purple");

    theme::TEST_SYSTEM_ACCENT.set(Some(3));
    assert_eq!(accent(cx), rgb(theme::accent_rgb(Accent::Purple, true)).into(), "no live observer");
    cx.deactivate_window();
    cx.update(|window, _| window.activate_window());
    cx.run_until_parked();
    assert_eq!(accent(cx), rgb(theme::accent_rgb(Accent::Green, true)).into(), "3 is Green after switching back");

    theme::TEST_SYSTEM_ACCENT.set(None);
    cx.deactivate_window();
    cx.update(|window, _| window.activate_window());
    cx.run_until_parked();
    assert_eq!(accent(cx), rgb(theme::accent_rgb(Accent::Blue, true)).into(), "Multicolor is Blue, not Red");

    cx.update(|_, cx| {
        cx.global_mut::<Settings>().accent = Accent::Pink;
        theme::apply(cx);
    });
    theme::TEST_SYSTEM_ACCENT.set(Some(5));
    cx.deactivate_window();
    cx.update(|window, _| window.activate_window());
    cx.run_until_parked();
    assert_eq!(cx.read(|cx| theme::resolve_accent(Accent::System, cx)), Accent::Purple, "the System swatch follows under a preset");
    assert_eq!(accent(cx), rgb(theme::accent_rgb(Accent::Pink, true)).into(), "the chosen preset keeps its color");
    theme::TEST_SYSTEM_ACCENT.set(None);
}

fn artwork_shown(cx: &mut VisualTestContext, theme: Theme) -> bool {
    cx.debug_bounds(Box::leak(format!("window-art {}", artwork(theme)).into_boxed_str())).is_some()
}

fn set_appearance(cx: &mut VisualTestContext, change: impl FnOnce(&mut Settings)) {
    cx.update(|_, cx| {
        change(cx.global_mut::<Settings>());
        theme::apply(cx);
    });
    cx.run_until_parked();
}

/// TH-05: the theme's artwork lies under the whole window, title bar included; artwork off or Increase contrast
/// leave the flat base, and a theme switch swaps the image.
#[gpui_kit::test]
fn background_artwork_follows_the_setting_contrast_and_theme(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let (_ws, cx) = open(cx, &env);
    assert!(artwork_shown(cx, Theme::Glacier), "fresh install shows the artwork (D5)");
    let (art, sidebar) = (cx.debug_bounds("window-art art/glacier.jpg").unwrap(), cx.debug_bounds("sidebar-pane").unwrap());
    assert_eq!(art.origin, point(px(0.), px(0.)), "from the window's top, under the title bar");
    assert!(art.bottom() >= sidebar.bottom() && art.right() > sidebar.right(), "and under the sidebar");
    assert_eq!(chrome_bg(cx), gpui_kit::transparent_black(), "the chrome lets the artwork through");

    set_appearance(cx, |s| s.theme = Theme::Jade);
    assert!(artwork_shown(cx, Theme::Jade) && !artwork_shown(cx, Theme::Glacier), "the theme switch swaps the source");

    set_appearance(cx, |s| s.increase_contrast = true);
    assert!(!artwork_shown(cx, Theme::Jade), "Increase contrast keeps a flat base");
    assert_eq!(chrome_bg(cx), cx.read(|cx| palette(cx).panel), "flat chrome is the panel color");

    set_appearance(cx, |s| (s.increase_contrast, s.background_art) = (false, false));
    assert!(!artwork_shown(cx, Theme::Jade), "artwork off");
    assert_eq!(chrome_bg(cx), cx.read(|cx| palette(cx).panel), "flat chrome without artwork too");
}

fn chrome_bg(cx: &mut VisualTestContext) -> gpui_kit::Hsla {
    cx.read(|cx| crate::ui::shell::chrome::chrome_bg(&palette(cx), cx))
}

/// TH-02c: one `apply` switches palette and gpui-component tokens in every open window, popovers on paper.
#[gpui_kit::test]
fn switching_to_dusk_recolors_every_open_window(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let (_first, cx) = open(cx, &env);
    cx.update(|_, cx| crate::ui::shell::windows::init(cx));
    let (handle, _second) = cx.update(|_, cx| crate::ui::shell::windows::open_main_window(cx, crate::ui::shell::workspace::Start::Restore));
    let mut second_cx = VisualTestContext::from_window(handle, cx);
    let glacier = cx.read(|cx| palette(cx).canvas);

    cx.update(|_, cx| {
        cx.global_mut::<Settings>().theme = Theme::Dusk;
        theme::apply(cx);
    });
    second_cx.run_until_parked();

    let dusk = theme::Palette::new(Theme::Dusk, Accent::ThemeDefault, false);
    assert_ne!(dusk.canvas, glacier);
    for window_cx in [&mut *cx, &mut second_cx] {
        window_cx.update(|_, cx| {
            let (t, p) = (cx.theme(), palette(cx));
            assert_eq!((p.canvas, p.paper, p.accent), (dusk.canvas, dusk.paper, dusk.accent));
            assert!(t.is_dark(), "Dusk is a dark theme");
            assert_eq!((t.background, t.popover, t.foreground), (dusk.canvas, dusk.paper, dusk.text));
            assert_eq!(t.primary, dusk.accent);
        });
        assert!(artwork_shown(window_cx, Theme::Dusk), "the window repainted with Dusk's artwork");
    }
}

fn reactivate(cx: &mut VisualTestContext) {
    cx.deactivate_window();
    cx.update(|window, _| window.activate_window());
    cx.run_until_parked();
}

fn system_flags(reduce_transparency: bool, increase_contrast: bool, reduce_motion: bool) {
    theme::TEST_SYSTEM_FLAGS.set(AccessibilityFlags { reduce_transparency, increase_contrast, reduce_motion });
}

/// TH-06 (D8): the macOS Increase Contrast switch, read on window activation, makes glass opaque without
/// touching `Settings`; turning it off brings the translucent glass back.
#[gpui_kit::test]
fn system_increase_contrast_makes_glass_opaque_without_changing_settings(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let (_ws, cx) = open(cx, &env);
    let glass = |cx: &mut VisualTestContext| cx.read(|cx| (palette(cx).glass, palette(cx).paper));
    let (translucent, paper) = glass(cx);
    assert_ne!(translucent, paper, "glass is translucent by default");

    system_flags(false, true, false);
    reactivate(cx);
    assert_eq!(glass(cx), (paper, paper), "system contrast: opaque glass");
    assert!(cx.read(|cx| !cx.global::<Settings>().increase_contrast), "the setting stays off");
    assert!(cx.read(theme::flat_window), "contrast makes the window flat");

    system_flags(false, false, false);
    reactivate(cx);
    assert_eq!(glass(cx), (translucent, paper));
}

/// TH-06: Reduce Motion turns Base transitions off; Reduce Transparency makes the window flat with artwork on.
#[gpui_kit::test]
fn system_reduce_motion_and_transparency_follow_on_activation(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let (_ws, cx) = open(cx, &env);
    cx.update(|_, cx| {
        cx.global_mut::<Settings>().background_art = true;
        theme::apply(cx);
    });
    assert!(cx.read(|cx| !cx.reduce_motion() && !theme::flat_window(cx)));

    system_flags(true, false, true);
    reactivate(cx);
    assert!(cx.read(|cx| cx.reduce_motion()), "transitions off");
    assert!(cx.read(theme::flat_window), "no artwork under Reduce Transparency");

    system_flags(false, false, false);
    reactivate(cx);
    assert!(cx.read(|cx| !cx.reduce_motion() && !theme::flat_window(cx)));
}

/// TH-03 review: a switch's off track reaches 3:1 on paper (the Settings dialog) in every theme.
#[gpui_kit::test]
fn the_off_switch_track_is_visible_on_paper_in_every_theme(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let (_ws, cx) = open(cx, &env);
    let to_rgb = |color: gpui_kit::Hsla| {
        let c = gpui_kit::Rgba::from(color);
        assert_eq!(c.a, 1., "an opaque track");
        [c.r, c.g, c.b].into_iter().fold(0, |rgb, v| rgb << 8 | (v * 255.).round() as u32)
    };
    for theme in Theme::ALL {
        let (track, paper) = cx.update(|_, cx| {
            cx.global_mut::<Settings>().theme = theme;
            theme::apply(cx);
            (cx.theme().tokens.switch.color, palette(cx).paper)
        });
        let ratio = wayfold_core::color::contrast_ratio(to_rgb(track), to_rgb(paper));
        assert!(ratio >= 3., "{theme:?}: off track {ratio:.2}:1 on paper");
    }
}
