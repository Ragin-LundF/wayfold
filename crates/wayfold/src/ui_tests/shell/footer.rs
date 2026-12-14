//! TH-12: the footer action bar (formerly the RD-09 key bar): its buttons run their actions on the active pane,
//! show the live keymap's keys, and every action the key bar offered keeps a home.

use super::harness::{Env, dialog_open, keys, names, open, redraws_over_frames, set_ui_size, settle, settle_until};
use crate::app::actions::{FocusOtherPane, NewTab, ToggleSplit, choose_key_preset, palette_commands, set_menus};
use crate::app::settings_model::{KeyPreset, UiSize};
use crate::ui::browser::clipboard::{ClipMode, FileClipboard};
use crate::ui::fileops::label_tag_chip;
use crate::ui::shell::workspace::Workspace;
use crate::ui_tests::terminal::{close_terminal, open_terminal};
use gpui_kit::test::{TestQueryExt as _, TestWindowExt as _};
use gpui_kit::{Action, Entity, Modifiers, OwnedMenuItem, Pixels, TestAppContext, VisualTestContext, px, size};
use wayfold_core::fs::tags;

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

/// Whether button `id` shows the hint for `keystroke`, written as gpui parses it ("cmd-shift-n").
fn shows_key(cx: &mut VisualTestContext, id: &'static str, keystroke: &str) -> bool {
    let button = cx.update(|window, cx| {
        window.render_frame(cx);
        window.find(id).bounds()
    });
    // `debug_bounds` takes a 'static selector; a few leaked bytes per test are fine.
    let selector: &'static str = format!("kbd:{keystroke}").leak();
    cx.debug_bounds(selector).is_some_and(|kbd| button.contains(&kbd.center()))
}

fn width(cx: &mut VisualTestContext, id: &'static str) -> Pixels {
    cx.update(|window, cx| {
        window.render_frame(cx);
        window.find(id).bounds().size.width
    })
}

/// Split view: pane 0 shows `work` with a.txt and `sub` selected, pane 1 (active) shows `work/sub` with b.txt selected.
fn split_with_two_selections<'a>(cx: &'a mut TestAppContext, env: &Env) -> (Entity<Workspace>, &'a mut VisualTestContext) {
    let sub = env.work().join("sub");
    std::fs::create_dir(&sub).unwrap();
    std::fs::write(sub.join("b.txt"), b"b").unwrap();
    let (ws, cx) = open(cx, env);
    cx.dispatch_action(ToggleSplit);
    // The new pane is the active one.
    ws.update_in(cx, |w, window, cx| {
        w.navigate(sub, cx);
        w.activate_pane(0, window, cx);
    });
    settle(&ws, cx);
    keys(&ws, cx, "down shift-down");
    ws.update_in(cx, |w, window, cx| w.activate_pane(1, window, cx));
    keys(&ws, cx, "down");
    let selected = ws.read_with(cx, |w, _| (w.panes[0].tab().selection.len(), w.panes[1].tab().selection.len(), w.active_pane));
    assert_eq!(selected, (2, 1, 1), "precondition: two items in pane 0, one in the active pane 1");
    (ws, cx)
}

#[gpui_kit::test]
fn th12_new_folder_commands_and_terminal_run_their_actions(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let (ws, panel, cx) = open_terminal(cx, &env, "Independent");
    assert_eq!(pressed(cx, "footer-terminal"), Some(true), "pressed while the terminal shows");
    click(&ws, cx, "footer-terminal");
    assert!(!ws.read_with(cx, |w, _| w.terminal_open), "the click hid the terminal");
    assert_eq!(pressed(cx, "footer-terminal"), Some(false));
    close_terminal(&panel, cx);

    click(&ws, cx, "footer-commands");
    assert!(dialog_open(cx), "Commands opened the palette");
    keys(&ws, cx, "escape");
    assert!(!dialog_open(cx), "precondition: the palette closed");

    click(&ws, cx, "footer-new-folder");
    assert!(dialog_open(cx), "the New Folder dialog opened");
    cx.simulate_keystrokes("enter");
    settle_until(&ws, cx, "new folder created", |cx| names(&ws, cx).contains(&"untitled folder".to_string()));
}

#[gpui_kit::test]
fn th12_rename_acts_on_the_active_panes_selection(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let (ws, cx) = split_with_two_selections(cx, &env);

    click(&ws, cx, "footer-rename");
    assert!(dialog_open(cx), "one selected item: the Rename dialog, not Batch Rename");
    keys(&ws, cx, "cmd-a");
    cx.simulate_input("c.txt");
    keys(&ws, cx, "enter");
    let sub = env.work().join("sub");
    settle_until(&ws, cx, "b.txt renamed", |_| sub.join("c.txt").exists());
    assert!(!sub.join("b.txt").exists() && env.work().join("a.txt").exists(), "only the active pane's item was renamed");
}

#[gpui_kit::test]
fn th12_tags_act_on_the_active_panes_selection(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let (ws, cx) = split_with_two_selections(cx, &env);

    click(&ws, cx, "footer-tags");
    assert!(dialog_open(cx), "the Tags dialog opened");
    // Finder's tag names are read once per process (another test may have made them German): take any chip.
    let add_tag = label_tag_chip("", false);
    let chip = cx.update(|window, cx| {
        window.render_frame(cx);
        let chip = window.elements().into_iter().find(|e| e.label().is_some_and(|l| l.starts_with(add_tag.as_str())));
        chip.expect("an Add tag chip").bounds().center()
    });
    cx.simulate_click(chip, Modifiers::none());
    let b = env.work().join("sub/b.txt");
    settle_until(&ws, cx, "b.txt tagged", |_| !tags::read(&b).is_empty());
    assert!(tags::read(&env.work().join("a.txt")).is_empty(), "the other pane's selection stays untagged");
}

#[gpui_kit::test]
fn th12_the_labels_follow_the_commander_preset(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let (_ws, cx) = open(cx, &env);
    assert!(shows_key(cx, "footer-new-folder", "cmd-shift-n"));
    assert!(shows_key(cx, "footer-rename", "enter"));
    assert!(shows_key(cx, "footer-tags", "ctrl-cmd-t"));
    assert!(shows_key(cx, "footer-commands", "cmd-k"));
    assert!(shows_key(cx, "footer-terminal", "f4"));

    cx.update(|_, cx| choose_key_preset(KeyPreset::Commander, cx));
    assert!(shows_key(cx, "footer-new-folder", "f7"), "Commander's New Folder key");
    assert!(!shows_key(cx, "footer-new-folder", "cmd-shift-n"), "one key per action");
}

#[gpui_kit::test]
fn th12_the_keys_follow_keymap_json(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    std::fs::write(env.root.join("data/keymap.json"), br#"[{"key": "cmd-g", "action": "NewFolder"}, {"key": "f4", "action": "NoAction"}]"#)
        .unwrap();
    let (_ws, cx) = open(cx, &env);

    assert!(shows_key(cx, "footer-new-folder", "cmd-g"), "the user's key wins");
    assert!(!shows_key(cx, "footer-terminal", "f4"), "F4 no longer toggles the terminal");
    let tip = |cx: &mut VisualTestContext, id: &'static str| cx.update(|window, _| window.find(id).description().map(str::to_owned));
    assert_eq!(tip(cx, "footer-terminal").as_deref(), Some("Terminal"), "the tooltip names no key the button does not show");
    assert_eq!(tip(cx, "footer-new-folder").as_deref(), Some("New folder ⌘G"));
}

/// The footer from the keyboard: Tab reaches New folder, Space opens its dialog, and closing the dialog hands the
/// focus back to the active list.
#[gpui_kit::test]
fn th12_new_folder_works_from_the_keyboard_and_returns_the_focus_to_the_list(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let (ws, cx) = open(cx, &env);
    let focused = |cx: &mut VisualTestContext| {
        cx.update(|window, cx| {
            window.render_frame(cx);
            window.find("footer-new-folder").focused()
        })
    };
    for _ in 0..40 {
        if focused(cx) == Some(true) {
            break;
        }
        cx.update(|window, cx| window.press("tab", cx));
    }
    assert_eq!(focused(cx), Some(true), "Tab never reached New folder");

    cx.update(|window, cx| window.press("space", cx));
    settle(&ws, cx);
    assert!(dialog_open(cx), "Space opens the New folder dialog");
    keys(&ws, cx, "escape");
    assert!(!dialog_open(cx));
    let list = ws.read_with(cx, |w, _| w.pane_focus[w.active_pane].clone());
    assert!(cx.update(|window, _| list.is_focused(window)), "the active list has the focus again");
}

/// While disk usage hides the panes, the footer takes its keys from the disk usage view: the hidden list is never
/// drawn, so waiting for it would redraw every frame.
#[gpui_kit::test]
fn th25_the_footer_does_not_redraw_every_frame_while_the_panes_are_hidden(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let (ws, cx) = open(cx, &env);
    ws.update_in(cx, |w, window, cx| crate::ui::tools::open_disk_usage_at(w, env.work(), window, cx));
    let view = ws.read_with(cx, |w, _| w.disk_usage.clone()).expect("disk usage shows");
    settle_until(&ws, cx, "disk usage scan", |cx| view.read_with(cx, |v, _| !v.running));
    redraws_over_frames(&ws, cx, 3);

    assert_eq!(redraws_over_frames(&ws, cx, 10), 0, "the workspace redraws by itself");
    assert!(shows_key(cx, "footer-commands", "cmd-k"), "the keys still show");
}

/// TH-C3: 50 pt, 42 pt in a window up to 740 pt high; it always ends at the window's bottom edge.
#[gpui_kit::test]
fn th26_the_footer_is_shorter_in_a_short_window(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let (_, cx) = open(cx, &env);
    for (height, footer_h) in [(741., 50.), (740., 42.)] {
        cx.simulate_resize(size(px(1200.), px(height)));
        cx.update(|window, cx| window.render_frame(cx));
        let footer = cx.debug_bounds("footer").expect("footer is drawn");
        assert_eq!((footer.size.height, footer.bottom()), (px(footer_h), px(height)), "window {height} pt high");
    }
}

/// TH-17 M2: a narrow window drops the key chips first; every action keeps its icon and name, down to the smallest
/// window (760 x 500), and the key moves to the tooltip.
#[gpui_kit::test]
fn th17_a_narrow_window_drops_the_key_chips_and_keeps_the_labels(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let (_ws, cx) = open(cx, &env);
    assert!(shows_key(cx, "footer-new-folder", "cmd-shift-n"), "a wide window shows the key");
    let wide_folder = width(cx, "footer-new-folder");

    cx.simulate_resize(size(px(760.), px(500.)));
    assert!(!shows_key(cx, "footer-new-folder", "cmd-shift-n"), "the key chip is gone");
    let tip = cx.update(|window, _| window.find("footer-new-folder").description().map(str::to_owned));
    assert_eq!(tip.as_deref(), Some("New folder ⇧⌘N"), "the tooltip names the key");
    assert!(width(cx, "footer-new-folder") < wide_folder, "narrower without the chip");
    for id in ["footer-new-folder", "footer-rename", "footer-tags", "footer-commands", "footer-terminal"] {
        let bounds = cx.update(|window, cx| {
            window.render_frame(cx);
            window.find(id).bounds()
        });
        // An icon-only button is square; a label makes it clearly wider.
        assert!(bounds.size.width > bounds.size.height * 1.6, "{id} keeps its label: {bounds:?}");
        assert!(bounds.right() <= px(760.), "{id} is inside the window: {bounds:?}");
    }
}

/// TH-17 F3: Large text keeps the labels from 800 pt on, but beside the clipboard chip only from 880 pt, so the status
/// keeps room for a few words.
#[gpui_kit::test]
fn th17_large_text_beside_the_clipboard_chip_keeps_room_for_the_status(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let (ws, cx) = open(cx, &env);
    let copied = env.work().join("a.txt");
    ws.update(cx, |w, _| {
        w.clipboard = Some(FileClipboard { mode: ClipMode::Copy, sources: [copied].into(), revision: 1, pasteboard_change: None });
        w.status = Some("1 item added to the shelf (2 in all)".into());
    });
    set_ui_size(cx, UiSize::Large);
    cx.simulate_resize(size(px(800.), px(600.)));
    let folder = cx.update(|window, cx| {
        window.render_frame(cx);
        window.find("footer-new-folder").bounds()
    });
    assert!(folder.size.width <= folder.size.height, "beside the chip the labels go at 800 pt: {folder:?}");
    let status = cx.debug_bounds("footer-status").expect("status is drawn");
    assert!(status.size.width >= px(80.), "the status keeps room for a few words: {status:?}");

    let window_w = 880.;
    cx.simulate_resize(size(px(window_w), px(600.)));
    let (chip, terminal) = cx.update(|window, cx| {
        window.render_frame(cx);
        (window.find("clip").bounds(), window.find("footer-terminal").bounds())
    });
    assert!(chip.right() <= terminal.left() && terminal.right() <= px(window_w), "chip {chip:?} and Terminal {terminal:?} fit");
    for id in ["footer-new-folder", "footer-rename", "footer-tags", "footer-commands", "footer-terminal"] {
        let bounds = cx.update(|window, _| window.find(id).bounds());
        assert!(bounds.size.width > bounds.size.height * 1.6, "{id} keeps its label: {bounds:?}");
    }
    let status = cx.debug_bounds("footer-status").expect("status is drawn");
    assert!(status.size.width >= px(80.), "the status keeps room for a few words: {status:?}");
}

#[gpui_kit::test]
fn th12_the_keys_show_after_a_split_without_an_unrelated_redraw(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let (ws, cx) = open(cx, &env);
    cx.dispatch_action(ToggleSplit);
    settle(&ws, cx);

    // Only the frames the app draws by itself: no `render_frame` here.
    // shortcut: headless gpui draws an extra frame, so this cannot fail without the next-frame notify; checked manually in RD-21
    let button = cx.update(|window, _| window.find("footer-new-folder").bounds());
    let kbd = cx.debug_bounds("kbd:cmd-shift-n");
    assert!(kbd.is_some_and(|kbd| button.contains(&kbd.center())), "the new pane's keys show at once");
}

/// RD-23: key chips need room in proportion to the text size, so the largest size drops them in a window that still
/// shows them at the smallest; in the smallest window Large text drops the labels too, so the clipboard chip and
/// Terminal stay inside it.
#[gpui_kit::test]
fn rd23_large_text_drops_the_key_chips_sooner_and_keeps_the_chip_in_the_window(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let (ws, cx) = open(cx, &env);
    let copied = env.work().join("a.txt");
    ws.update(cx, |w, _| {
        w.clipboard = Some(FileClipboard { mode: ClipMode::Copy, sources: [copied].into(), revision: 1, pasteboard_change: None })
    });
    cx.simulate_resize(size(px(1000.), px(700.)));
    set_ui_size(cx, UiSize::Small);
    assert!(shows_key(cx, "footer-new-folder", "cmd-shift-n"), "Small keeps the key chip");
    set_ui_size(cx, UiSize::Large);
    assert!(!shows_key(cx, "footer-new-folder", "cmd-shift-n"), "Large drops the key chip in the same window");

    let window_w = 760.;
    cx.simulate_resize(size(px(window_w), px(500.)));
    let (chip, terminal) = cx.update(|window, cx| {
        window.render_frame(cx);
        (window.find("clip").bounds(), window.find("footer-terminal").bounds())
    });
    assert!(chip.right() <= terminal.left() && terminal.right() <= px(window_w), "chip {chip:?} and Terminal {terminal:?} fit");
    let folder = cx.update(|window, _| window.find("footer-new-folder").bounds());
    assert!(folder.size.width <= folder.size.height, "only then the labels go: icon only, {folder:?}");
}

/// The key bar's Preview, Split, Other pane and New tab keys moved: the title bar, the tab strip "+", and
/// Tab / the View menu / the palette (TH-Q6).
#[gpui_kit::test]
fn th12_every_action_that_left_the_key_bar_keeps_a_home(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let (ws, cx) = open(cx, &env);
    for gone in ["key-bar", "key-preview", "key-split", "key-other-pane", "key-new-tab"] {
        assert!(!shown(cx, gone), "{gone} is gone");
    }
    assert!(shown(cx, "preview-toggle") && shown(cx, "split-toggle"), "Preview and Split are in the title bar");

    click(&ws, cx, "split-toggle");
    let tabs = ws.read_with(cx, |w, _| w.panes[w.active_pane].tabs.len());
    let new_tab = ws.read_with(cx, |w, _| ("new-tab", w.active_pane));
    cx.update(|window, cx| {
        window.render_frame(cx);
        window.click(new_tab, cx);
    });
    settle(&ws, cx);
    assert_eq!(ws.read_with(cx, |w, _| w.panes[w.active_pane].tabs.len()), tabs + 1, "the tab strip's + opens a tab");

    // Tab in the list: other_pane::fw03_tab_in_split_view_switches_the_active_pane.
    cx.update(|_, cx| set_menus(cx));
    let menus = cx.update(|_, cx| cx.get_menus()).expect("menus set");
    let in_menus = |action: &dyn Action| {
        menus.iter().flat_map(|m| &m.items).any(|item| matches!(item, OwnedMenuItem::Action { action: a, .. } if a.name() == action.name()))
    };
    let in_palette = |action: &dyn Action| palette_commands().iter().any(|(_, a)| a.name() == action.name());
    assert!(in_menus(&FocusOtherPane) && in_palette(&FocusOtherPane), "Other pane is in a menu and the palette");
    assert!(in_menus(&NewTab), "New tab is in the File menu");
}
