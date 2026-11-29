//! U15: the theme toggle flips light/dark and persists `light_theme` in the temp data dir.

use super::harness::{Env, open, settle_until};
use crate::app::actions::ToggleTheme;
use crate::app::settings_model::Settings;
use crate::ui::workspace::Workspace;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::{Entity, TestAppContext, VisualTestContext};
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
            (crate::ui::theme::palette(cx).accent, t.tokens.button_primary.color, t.tokens.button_primary_active.color)
        });
        assert_eq!(button, accent);
        assert_eq!(selected.h, accent.h, "selected primary keeps the accent hue");
        cx.dispatch_action(ToggleTheme);
    }
}
