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
