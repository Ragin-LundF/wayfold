//! TH-19a (R15): the app-wide mode is a saved setting on ⌃⌘1–3, in the View menu and the palette;
//! switching it leaves every pane as it was and starts no file operation. TH-19b: the title-bar picker, Frame and
//! Stack open the inspector, whose title follows the mode.

use super::harness::{Env, dialog_open, keys, open, settle, settle_until};
use crate::app::actions::{ModeFrame, ModeGlide, ModeStack, choose_key_preset, set_menus};
use crate::app::settings_model::{KeyPreset, Mode, Settings};
use crate::ui::shell::shortcuts::key_for;
use crate::ui::shell::workspace::Workspace;
use gpui_kit::base::test_support::texts;
use gpui_kit::component::kbd::Kbd;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{Action, Entity, Keystroke, Modifiers, OwnedMenuItem, Pixels, TestAppContext, VisualTestContext};
use std::path::PathBuf;
use wayfold_core::store::storage;

/// Per pane: the active tab and each tab's folder, sorted selection and cursor; plus the active tabs' scroll offsets.
type PaneState = (usize, Vec<(PathBuf, Vec<PathBuf>, Option<PathBuf>)>, Option<Pixels>);

fn panes(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> Vec<PaneState> {
    ws.read_with(cx, |w, _| {
        w.panes
            .iter()
            .map(|pane| {
                let tabs = pane
                    .tabs
                    .iter()
                    .map(|t| {
                        let mut selection: Vec<PathBuf> = t.selection.iter().cloned().collect();
                        selection.sort();
                        (t.location.clone(), selection, t.cursor.clone())
                    })
                    .collect();
                let offset = w.scroll.get(&pane.tab().id).map(|s| s.0.borrow().base_handle.offset().y);
                (pane.active, tabs, offset)
            })
            .collect()
    })
}

/// Opens the title bar's mode picker and clicks the item for `name`.
fn pick(ws: &Entity<Workspace>, cx: &mut VisualTestContext, name: &str) {
    cx.update(|window, cx| {
        window.render_frame(cx);
        window.click("mode-picker", cx);
    });
    settle(ws, cx);
    let item: &'static str = format!("mode-item-{name}").leak();
    let at = cx.debug_bounds(item).unwrap_or_else(|| panic!("the picker menu lists {name}")).center();
    cx.simulate_click(at, Modifiers::none());
    settle(ws, cx);
}

fn inspector_title(cx: &mut VisualTestContext) -> Option<&'static str> {
    cx.run_until_parked();
    ["Preview", "Review", "Stack"].into_iter().find(|title| cx.debug_bounds(format!("inspector-title-{title}").leak()).is_some())
}

fn mode(cx: &mut VisualTestContext) -> Mode {
    cx.read(|cx| cx.global::<Settings>().mode)
}

#[gpui_kit::test]
fn th19_switching_mode_keeps_both_panes_and_starts_no_transfer(cx: &mut TestAppContext) {
    let files: Vec<String> = (0..200).map(|i| format!("f{i:03}")).collect();
    let env = Env::new(&files.iter().map(String::as_str).collect::<Vec<_>>());
    let sub = env.work().join("sub");
    std::fs::create_dir(&sub).unwrap();
    std::fs::write(sub.join("inner.txt"), b"x").unwrap();
    let (ws, cx) = open(cx, &env);
    keys(&ws, cx, "end shift-up shift-up cmd-shift-d");
    ws.update(cx, |w, cx| w.navigate(sub.clone(), cx));
    keys(&ws, cx, "cmd-t");
    let before = panes(&ws, cx);
    assert_eq!(before.len(), 2, "precondition: split view");
    assert_eq!(before[0].1[0].1.len(), 3, "precondition: three rows selected in the left pane");
    assert!(before[0].2.is_some_and(|y| y < Pixels::ZERO), "precondition: the left pane is scrolled");
    assert_eq!(before[1].1.len(), 2, "precondition: two tabs in the right pane");

    for (key, expected) in [("ctrl-cmd-2", Mode::Frame), ("ctrl-cmd-3", Mode::Stack), ("ctrl-cmd-1", Mode::Glide)] {
        keys(&ws, cx, key);
        assert_eq!(mode(cx), expected, "{key}");
        assert_eq!(panes(&ws, cx), before, "{key} keeps paths, tabs, selection and scroll");
    }
    for (name, expected) in [("Stack", Mode::Stack), ("Frame", Mode::Frame), ("Glide", Mode::Glide)] {
        pick(&ws, cx, name);
        assert_eq!(mode(cx), expected, "picker: {name}");
        assert_eq!(panes(&ws, cx), before, "picking {name} keeps paths, tabs, selection and scroll");
    }
    assert!(ws.read_with(cx, |w, _| w.transfers.is_empty()), "a mode change starts no transfer");
}

#[gpui_kit::test]
fn th19_the_mode_is_saved_and_restored_on_the_next_start(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let (ws, vcx) = open(cx, &env);
    assert_eq!(mode(vcx), Mode::Glide, "everyone starts in Glide");
    vcx.dispatch_action(ModeStack);
    settle_until(&ws, vcx, "mode saved", |_| storage::load::<Settings>("settings").mode == Mode::Stack);

    let (_reopened, vcx) = open(cx, &env);
    assert_eq!(mode(vcx), Mode::Stack);
}

#[test]
fn th19_an_unknown_stored_mode_loads_as_glide_and_keeps_the_rest_of_the_file() {
    let s: Settings = serde_json::from_str(r#"{"theme":"jade","mode":"carousel"}"#).unwrap();
    assert_eq!((s.mode, s.theme), (Mode::Glide, crate::app::settings_model::Theme::Jade));
    let s: Settings = serde_json::from_str(r#"{"mode":"frame"}"#).unwrap();
    assert_eq!(s.mode, Mode::Frame);
}

#[gpui_kit::test]
fn th19_view_menu_and_palette_offer_the_modes_with_their_keys_in_every_preset(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let (ws, cx) = open(cx, &env);
    let modes: [(&str, Box<dyn Action>, &str); 3] = [
        ("Glide", Box::new(ModeGlide), "ctrl-cmd-1"),
        ("Frame", Box::new(ModeFrame), "ctrl-cmd-2"),
        ("Stack", Box::new(ModeStack), "ctrl-cmd-3"),
    ];
    cx.update(|_, cx| set_menus(cx));
    let menus = cx.update(|_, cx| cx.get_menus()).expect("menus set");
    let view = menus.iter().find(|m| m.name == "View").expect("View menu");
    for preset in [KeyPreset::Finder, KeyPreset::Commander] {
        cx.update(|_, cx| choose_key_preset(preset, cx));
        for (label, action, key) in &modes {
            let in_menu = view
                .items
                .iter()
                .any(|item| matches!(item, OwnedMenuItem::Action { name, action: a, .. } if name == label && a.name() == action.name()));
            assert!(in_menu, "View > {label}");
            // The native menu shows the action's binding as its key equivalent.
            let bound = cx.update(|_, cx| key_for(action.as_ref(), cx));
            assert_eq!(bound, Keystroke::parse(key).ok(), "{label} in {preset:?}");
        }
    }

    keys(&ws, cx, "cmd-k");
    cx.simulate_input("mode: frame");
    cx.run_until_parked();
    assert!(cx.debug_bounds("kbd:ctrl-cmd-2").is_some(), "the palette row shows ⌃⌘2");
    keys(&ws, cx, "enter");
    assert!(!dialog_open(cx));
    assert_eq!(mode(cx), Mode::Frame, "the palette row switches the mode");

    // A key bound only in the browser's context shows too: the row resolves keys from the pane's focus.
    keys(&ws, cx, "cmd-k");
    cx.simulate_input("make alias");
    cx.run_until_parked();
    assert!(cx.debug_bounds("kbd:ctrl-cmd-a").is_some(), "the palette row shows ⌃⌘A");
    keys(&ws, cx, "escape");
}

#[gpui_kit::test]
fn th19_the_picker_shows_keys_frame_and_stack_open_the_inspector_and_its_title_follows_the_mode(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let (ws, cx) = open(cx, &env);
    ws.update(cx, |w, cx| {
        w.key_badges = true;
        cx.notify();
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("key-badge-mode-picker").is_none(), "held ⌘ shows no badge: the current mode's key does nothing");
    ws.update(cx, |w, cx| {
        w.key_badges = false;
        cx.notify();
    });
    assert!(!ws.read_with(cx, |w, _| w.preview_open), "precondition: the inspector is closed");

    cx.update(|window, cx| {
        window.render_frame(cx);
        window.click("mode-picker", cx);
    });
    settle(&ws, cx);
    for key in ["ctrl-cmd-1", "ctrl-cmd-2", "ctrl-cmd-3"] {
        let selector: &'static str = format!("kbd:{key}").leak();
        assert!(cx.debug_bounds(selector).is_some(), "the menu shows {key}");
        let shown = Kbd::format(&Keystroke::parse(key).unwrap());
        let count = cx.update(|window, _| texts(window).iter().filter(|t| t.text() == shown).count());
        assert_eq!(count, 1, "the menu shows {key} once");
    }
    keys(&ws, cx, "escape");

    pick(&ws, cx, "Frame");
    assert!(ws.read_with(cx, |w, _| w.preview_open), "Frame opens the inspector");
    assert_eq!(inspector_title(cx), Some("Review"));
    let label = cx.update(|window, cx| {
        window.render_frame(cx);
        window.find("mode-picker").label().map(str::to_owned)
    });
    assert_eq!(label.as_deref(), Some("Mode Frame"), "the picker names the mode");

    ws.update(cx, |w, cx| w.set_preview_open(false, cx));
    pick(&ws, cx, "Stack");
    assert!(ws.read_with(cx, |w, _| w.preview_open), "Stack opens the inspector");
    assert_eq!(inspector_title(cx), Some("Stack"));

    pick(&ws, cx, "Glide");
    assert!(ws.read_with(cx, |w, _| w.preview_open), "Glide leaves the inspector open");
    assert_eq!(inspector_title(cx), Some("Preview"));
}

#[gpui_kit::test]
fn th19_the_picker_menu_shows_a_key_bound_in_keymap_json(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    std::fs::write(env.root.join("data/keymap.json"), br#"[{"key": "ctrl-cmd-9", "action": "ModeFrame"}]"#).unwrap();
    let (ws, cx) = open(cx, &env);
    cx.update(|window, cx| {
        window.render_frame(cx);
        window.click("mode-picker", cx);
    });
    settle(&ws, cx);
    assert!(cx.debug_bounds("kbd:ctrl-cmd-9").is_some(), "the Frame item shows the key from keymap.json");
    keys(&ws, cx, "escape");
}

/// TH-17 N15: in a narrow window the picker shows only the mode's icon and a 13 pt chevron, not a squeezed caret.
#[gpui_kit::test]
fn th17_the_compact_picker_keeps_a_13_pt_chevron(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let (_ws, cx) = open(cx, &env);
    cx.simulate_resize(gpui_kit::size(gpui_kit::px(760.), gpui_kit::px(500.)));
    cx.update(|window, cx| window.render_frame(cx));
    let chevron = cx.debug_bounds("mode-picker-chevron").expect("the compact picker's chevron");
    assert_eq!(chevron.size.width, gpui_kit::px(13.));
    let picker = cx.update(|window, _| window.find("mode-picker").bounds());
    assert!(picker.contains(&chevron.center()), "the chevron {chevron:?} sits in the picker {picker:?}");
}
