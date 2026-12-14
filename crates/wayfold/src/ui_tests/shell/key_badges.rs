//! FW-11 Hold-⌘ key badges: ⌘ held past the delay shows them, release hides them, ⌘C shows nothing.
//! T-535: only with the opt-in "Show shortcut hints while holding ⌘" setting.

use super::harness::{Env, open};
use crate::app::settings_model::Settings;
use gpui_kit::{Modifiers, TestAppContext, VisualTestContext};
use std::time::Duration;

fn badges_shown(cx: &mut VisualTestContext) -> bool {
    cx.run_until_parked();
    let shown = ["key-badge-back", "key-badge-sidebar-toggle", "key-badge-split-toggle", "key-badge-fwd"]
        .map(|selector| cx.debug_bounds(selector).is_some());
    assert!(shown.iter().all(|s| *s == shown[0]), "badges only partly shown: {shown:?}");
    shown[0]
}

fn key_hints(cx: &mut VisualTestContext, on: bool) {
    cx.update(|_, cx| Settings::update(cx, |s| s.key_hints = on));
}

fn wait(cx: &mut VisualTestContext, ms: u64) {
    cx.executor().advance_clock(Duration::from_millis(ms));
    cx.run_until_parked();
}

#[gpui_kit::test]
fn fw11_holding_cmd_past_the_delay_shows_badges_and_release_hides_them(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let (_ws, cx) = open(cx, &env);
    key_hints(cx, true);

    cx.simulate_modifiers_change(Modifiers::command());
    wait(cx, 300);
    assert!(!badges_shown(cx), "badges showed before the delay");
    wait(cx, 500);
    assert!(badges_shown(cx), "holding ⌘ did not show the key badges");

    cx.simulate_modifiers_change(Modifiers::none());
    assert!(!badges_shown(cx), "releasing ⌘ did not hide the key badges");
}

#[gpui_kit::test]
fn fw11_cmd_plus_a_key_before_the_delay_shows_no_badges(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let (_ws, cx) = open(cx, &env);
    key_hints(cx, true);

    cx.simulate_modifiers_change(Modifiers::command());
    wait(cx, 200);
    cx.simulate_keystrokes("cmd-c");
    wait(cx, 1000);
    assert!(!badges_shown(cx), "⌘C flashed the key badges");
}

#[gpui_kit::test]
fn t535_key_hints_are_off_by_default_and_holding_cmd_then_shows_no_badges(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let (_ws, cx) = open(cx, &env);
    assert!(cx.read(|cx| !cx.global::<Settings>().key_hints), "key hints start off");

    cx.simulate_modifiers_change(Modifiers::command());
    wait(cx, 2000);
    assert!(!badges_shown(cx), "holding ⌘ showed badges with key hints off");
}
