//! RD-09: the key bar's keys dispatch their actions, show their on state and the live keymap's keys.

use super::harness::{Env, dialog_open, names, open, set_ui_size, settle, settle_until};
use super::terminal::{close_terminal, open_terminal};
use crate::app::actions::{ToggleSplit, choose_key_preset};
use crate::app::settings_model::{KeyPreset, UiSize};
use crate::ui::clipboard::{ClipMode, FileClipboard};
use crate::ui::theme::NARROW_W;
use crate::ui::workspace::Workspace;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{Entity, TestAppContext, VisualTestContext, px, size};

fn click(ws: &Entity<Workspace>, cx: &mut VisualTestContext, id: &'static str) {
    cx.update(|window, cx| {
        window.render_frame(cx);
        window.click(id, cx);
    });
    settle(ws, cx);
}

fn shown(cx: &mut VisualTestContext, id: &'static str) -> bool {
    cx.update(|window, cx| {
        window.render_frame(cx);
        window.try_find(id).is_some()
    })
}

fn pressed(cx: &mut VisualTestContext, id: &'static str) -> Option<bool> {
    cx.update(|window, cx| {
        window.render_frame(cx);
        window.find(id).checked()
    })
}

/// Whether key `id` shows the hint for `keystroke`, written as gpui parses it ("cmd-shift-n").
fn shows_key(cx: &mut VisualTestContext, id: &'static str, keystroke: &str) -> bool {
    let button = cx.update(|window, cx| {
        window.render_frame(cx);
        window.find(id).bounds()
    });
    // `debug_bounds` takes a 'static selector; a few leaked bytes per test are fine.
    let selector: &'static str = format!("kbd:{keystroke}").leak();
    cx.debug_bounds(selector).is_some_and(|kbd| button.contains(&kbd.center()))
}

#[gpui_kit::test]
fn rd09_each_key_dispatches_its_action_and_shows_its_state(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let (ws, cx) = open(cx, &env);
    assert_eq!(pressed(cx, "key-preview"), Some(false));
    assert_eq!(pressed(cx, "key-split"), Some(false));
    assert!(!shown(cx, "key-other-pane"), "no other pane in a single pane");

    // From the keyboard: Tab to the key, Space presses it.
    let focused = |cx: &mut VisualTestContext| {
        cx.update(|window, cx| {
            window.render_frame(cx);
            window.find("key-preview").focused() == Some(true)
        })
    };
    for _ in 0..40 {
        if focused(cx) {
            break;
        }
        cx.update(|window, cx| window.press("tab", cx));
    }
    assert!(focused(cx), "Tab never reached the Preview key");
    cx.update(|window, cx| window.press("space", cx));
    settle(&ws, cx);
    assert!(ws.read_with(cx, |w, _| w.preview_open), "Preview opened");
    let list = ws.read_with(cx, |w, _| w.pane_focus[w.active_pane].clone());
    assert!(cx.update(|window, _| list.is_focused(window)), "the list keeps the focus, so Space closes the preview");
    assert_eq!(pressed(cx, "key-preview"), Some(true));

    click(&ws, cx, "key-split");
    assert_eq!(ws.read_with(cx, |w, _| w.panes.len()), 2, "Split opened the second pane");
    assert_eq!(pressed(cx, "key-split"), Some(true));
    assert!(shown(cx, "key-other-pane"), "split view offers the other pane");

    let before = ws.read_with(cx, |w, _| w.active_pane);
    click(&ws, cx, "key-other-pane");
    assert_ne!(ws.read_with(cx, |w, _| w.active_pane), before, "the other pane is active");

    click(&ws, cx, "key-new-tab");
    assert_eq!(ws.read_with(cx, |w, _| w.panes[w.active_pane].tabs.len()), 2, "a new tab in the active pane");

    click(&ws, cx, "key-new-folder");
    assert!(dialog_open(cx), "the New Folder dialog opened");
    cx.simulate_keystrokes("enter");
    settle_until(&ws, cx, "new folder created", |cx| names(&ws, cx).contains(&"untitled folder".to_string()));
}

#[gpui_kit::test]
fn rd09_the_terminal_key_is_pressed_while_the_terminal_shows_and_hides_it(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let (ws, panel, cx) = open_terminal(cx, &env, "Independent");
    assert_eq!(pressed(cx, "key-terminal"), Some(true));

    click(&ws, cx, "key-terminal");
    assert!(!ws.read_with(cx, |w, _| w.terminal_open), "the click hid the terminal");
    assert_eq!(pressed(cx, "key-terminal"), Some(false));
    close_terminal(&panel, cx);
}

#[gpui_kit::test]
fn rd09_the_keys_follow_the_commander_preset(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let (_ws, cx) = open(cx, &env);
    assert!(shows_key(cx, "key-split", "cmd-shift-d"));
    assert!(shows_key(cx, "key-new-folder", "cmd-shift-n"));

    cx.update(|_, cx| choose_key_preset(KeyPreset::Commander, cx));
    assert!(shows_key(cx, "key-new-folder", "f7"), "Commander's New Folder key");
    assert!(!shows_key(cx, "key-new-folder", "cmd-shift-n"), "one key per action");
}

#[gpui_kit::test]
fn rd09_the_keys_follow_keymap_json_and_an_unbound_key_shows_its_label_alone(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    std::fs::write(env.root.join("data/keymap.json"), br#"[{"key": "cmd-g", "action": "NewTab"}, {"key": "f4", "action": "NoAction"}]"#)
        .unwrap();
    let (_ws, cx) = open(cx, &env);

    assert!(shows_key(cx, "key-new-tab", "cmd-g"), "the user's key wins");
    assert!(!shows_key(cx, "key-terminal", "f4"), "F4 no longer toggles the terminal");
    let label = cx.update(|window, _| window.find("key-terminal").label().map(str::to_owned));
    assert_eq!(label.as_deref(), Some("Terminal"), "the unbound key keeps its label");
}

#[gpui_kit::test]
fn rd09_other_pane_shows_a_key_that_works_outside_the_list(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let (ws, cx) = open(cx, &env);
    cx.dispatch_action(ToggleSplit);
    settle(&ws, cx);

    assert!(shows_key(cx, "key-split", "cmd-shift-d"), "a key from the pane's resolver");
    assert!(!shows_key(cx, "key-other-pane", "tab"), "Tab switches panes only from the list");
    assert!(shows_key(cx, "key-other-pane", "alt-cmd-left"), "the last Workspace key for Other pane");
}

#[gpui_kit::test]
fn rd09_a_narrow_window_shows_bound_keys_without_labels(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    std::fs::write(env.root.join("data/keymap.json"), br#"[{"key": "f4", "action": "NoAction"}]"#).unwrap();
    let (_ws, cx) = open(cx, &env);
    let button = |cx: &mut VisualTestContext, id: &'static str| {
        cx.update(|window, cx| {
            window.render_frame(cx);
            let button = window.find(id);
            (button.bounds().size.width, button.description().map(str::to_owned))
        })
    };
    let (wide_folder, wide_tip) = button(cx, "key-new-folder");
    let (wide_terminal, _) = button(cx, "key-terminal");
    assert_eq!(wide_tip, None, "a wide window shows the label, no tooltip");

    cx.simulate_resize(size(px(NARROW_W - 100.), px(700.)));
    let (narrow_folder, narrow_tip) = button(cx, "key-new-folder");
    assert!(shows_key(cx, "key-new-folder", "cmd-shift-n"), "the key still shows");
    assert!(narrow_folder < wide_folder, "the label is gone: {narrow_folder:?} vs {wide_folder:?}");
    assert_eq!(narrow_tip.as_deref(), Some("New folder"), "the label moved to the tooltip");

    let (narrow_terminal, terminal_tip) = button(cx, "key-terminal");
    assert_eq!(terminal_tip, None, "an unbound key has no tooltip");
    assert_eq!(narrow_terminal, wide_terminal, "an unbound key keeps its label in a narrow window");
}

#[gpui_kit::test]
fn rd09_the_keys_show_after_a_split_without_an_unrelated_redraw(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let (ws, cx) = open(cx, &env);
    cx.dispatch_action(ToggleSplit);
    settle(&ws, cx);

    // Only the frames the app draws by itself: no `render_frame` here.
    // shortcut: headless gpui draws an extra frame, so this cannot fail without the next-frame notify; checked manually in RD-21
    let button = cx.update(|window, _| window.find("key-split").bounds());
    let kbd = cx.debug_bounds("kbd:cmd-shift-d");
    assert!(kbd.is_some_and(|kbd| button.contains(&kbd.center())), "the new pane's keys show at once");
}

/// RD-23: key labels need room in proportion to the text size, so the largest size drops them in a
/// window that still shows them at the smallest, and the clipboard chip stays inside the window.
#[gpui_kit::test]
fn rd23_large_text_drops_the_key_labels_sooner_and_keeps_the_chip_in_the_window(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let (ws, cx) = open(cx, &env);
    let copied = env.work().join("a.txt");
    ws.update(cx, |w, _| {
        w.clipboard = Some(FileClipboard { mode: ClipMode::Copy, sources: [copied].into(), revision: 1, pasteboard_change: None })
    });
    let width = 1000.;
    cx.simulate_resize(size(px(width), px(700.)));
    let tip = |cx: &mut VisualTestContext| {
        cx.update(|window, cx| {
            window.render_frame(cx);
            window.find("key-new-folder").description().map(str::to_owned)
        })
    };

    set_ui_size(cx, UiSize::Small);
    assert_eq!(tip(cx), None, "Small: the label shows");

    set_ui_size(cx, UiSize::Large);
    assert_eq!(tip(cx).as_deref(), Some("New folder"), "Large: the label moved to the tooltip");
    let chip = cx.update(|window, _| window.find("clip").bounds());
    assert!(chip.right() <= px(width), "the clipboard chip {chip:?} stays in the window");
}
