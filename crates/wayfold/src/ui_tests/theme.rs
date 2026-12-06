//! U15: the theme toggle flips light/dark and persists `light_theme` in the temp data dir. RD-02: the accent.

use super::harness::{Env, open, settle_until};
use crate::app::actions::ToggleTheme;
use crate::app::settings_model::{Accent, Settings};
use crate::ui::theme::{self, palette};
use crate::ui::workspace::Workspace;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::{Entity, TestAppContext, VisualTestContext, rgb};
use wayfold_core::storage;

fn light_theme(cx: &mut VisualTestContext) -> bool {
    cx.read(|cx| cx.global::<Settings>().light_theme)
}

fn toggle_and_check(ws: &Entity<Workspace>, cx: &mut VisualTestContext, light: bool) {
    cx.dispatch_action(ToggleTheme);
    assert_eq!(light_theme(cx), light);
    assert_eq!(cx.update(|_, cx| cx.theme().is_dark()), !light);
    // Settings are saved on a pool thread; startup (`main`) reads them back with `Settings::load`.
    settle_until(ws, cx, "settings saved", |_| storage::load::<Settings>("settings").light_theme == light);
}

#[gpui_kit::test]
fn u15_theme_toggle_switches_mode_and_persists_settings(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let (ws, cx) = open(cx, &env);
    assert_eq!(storage::data_dir(), env.root.join("data"));
    assert!(!light_theme(cx));

    toggle_and_check(&ws, cx, true);
    toggle_and_check(&ws, cx, false);
    toggle_and_check(&ws, cx, true);

    // A new start restores the saved preference.
    let (_reopened, cx) = open(cx, &env);
    assert!(light_theme(cx));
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
        assert_eq!(p.accent, rgb(theme::accent_rgb(Accent::Purple, true)).into());
        for (token, value) in [
            ("primary", t.primary),
            ("ring", t.ring),
            ("drag_border", t.drag_border),
            ("list_active_border", t.list_active_border),
            ("list_highlight_foreground", t.list_highlight_foreground),
        ] {
            assert_eq!(value, p.accent, "{token}");
        }
        assert_eq!(t.drop_target, p.accent.opacity(0.10), "the dark theme's drop target alpha");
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
