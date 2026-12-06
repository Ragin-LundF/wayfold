//! RD-11: the title bar's sidebar button, Refresh (RD-Q12) and ⌘K field, the menu-bar homes of the removed
//! toolbar buttons, and ⌘C/⌘V in text fields, which copy text, never files.

use super::harness::{Env, dialog_open, keys, names, open, set_ui_size, settle, settle_until};
use crate::app::actions::{
    AddFavorite, AnalyzeDiskUsage, BatchRename, CompareFolders, ConnectToServer, CopyItems, CreateArchive, CutItems, EditTags,
    ExtractArchive, GoUp, OpenCommandPalette, OpenWith, PasteItems, Refresh, Search, TogglePreview, palette_commands, set_menus,
};
use crate::app::settings_model::UiSize;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{Action, ClipboardItem, OwnedMenuItem, TestAppContext, VisualTestContext, px, size};

fn click(cx: &mut VisualTestContext, id: &'static str) {
    cx.update(|window, cx| {
        window.render_frame(cx);
        window.click(id, cx);
    });
}

fn pressed(cx: &mut VisualTestContext, id: &'static str) -> Option<bool> {
    cx.update(|window, cx| {
        window.render_frame(cx);
        window.find(id).checked()
    })
}

#[gpui_kit::test]
fn rd11_the_sidebar_button_toggles_the_sidebar_and_shows_its_state(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let (ws, cx) = open(cx, &env);
    assert_eq!(pressed(cx, "sidebar-toggle"), Some(true));

    click(cx, "sidebar-toggle");
    settle(&ws, cx);
    assert!(ws.read_with(cx, |w, _| w.prefs.sidebar_hidden), "the click hid the sidebar");
    assert_eq!(pressed(cx, "sidebar-toggle"), Some(false));

    click(cx, "sidebar-toggle");
    settle(&ws, cx);
    assert!(!ws.read_with(cx, |w, _| w.prefs.sidebar_hidden), "a second click shows it");
}

#[gpui_kit::test]
fn rd_q12_the_refresh_button_lists_a_change_the_watcher_missed(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let (ws, cx) = open(cx, &env);
    ws.update(cx, |w, _| w.stop_watcher());
    std::fs::write(env.work().join("b.txt"), b"x").unwrap();
    settle(&ws, cx);
    assert_eq!(names(&ws, cx), ["a.txt"], "precondition: nothing listed the new file yet");

    click(cx, "refresh");
    settle_until(&ws, cx, "the refresh listed b.txt", |cx| names(&ws, cx).iter().any(|n| n == "b.txt"));
}

#[gpui_kit::test]
fn rd11_the_command_field_shows_its_key_and_opens_the_palette(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let (ws, cx) = open(cx, &env);
    let field = cx.update(|window, cx| {
        window.render_frame(cx);
        window.find("command-field").bounds()
    });
    assert!(cx.debug_bounds("kbd:cmd-k").is_some_and(|kbd| field.contains(&kbd.center())), "the field shows ⌘K from the keymap");

    click(cx, "command-field");
    settle(&ws, cx);
    assert!(dialog_open(cx), "the click opened the command palette");
}

#[gpui_kit::test]
fn rd11_every_removed_toolbar_button_keeps_a_menu_bar_and_palette_home(cx: &mut TestAppContext) {
    cx.update(set_menus);
    let menus = cx.update(|cx| cx.get_menus()).expect("menus set");
    let in_menu = |menu: &str, action: &dyn Action| {
        let menu = menus.iter().find(|m| m.name == menu).unwrap_or_else(|| panic!("{menu} menu"));
        menu.items.iter().any(|item| matches!(item, OwnedMenuItem::Action { action: a, .. } if a.name() == action.name()))
    };
    for (menu, action) in [
        ("Edit", &CopyItems as &dyn Action),
        ("Edit", &CutItems),
        ("Edit", &PasteItems),
        ("Edit", &Search),
        ("View", &Refresh),
        ("Go", &GoUp),
        // The former ⋯ More menu.
        ("File", &AddFavorite),
        ("File", &EditTags),
        ("File", &BatchRename),
        ("File", &OpenWith),
        ("View", &TogglePreview),
        ("Tools", &CompareFolders),
        ("Tools", &AnalyzeDiskUsage),
        ("File", &CreateArchive),
        ("File", &ExtractArchive),
        ("Go", &ConnectToServer),
    ] {
        assert!(in_menu(menu, action), "{} is not in the {menu} menu", action.name());
        assert!(palette_commands().iter().any(|(_, a)| a.name() == action.name()), "{} is not in the palette", action.name());
    }
    // The palette cannot list itself; ⌘K and the title bar field open it.
    assert!(in_menu("View", &OpenCommandPalette), "Command Palette is not in the View menu");
}

#[gpui_kit::test]
fn rd11_the_title_bar_fits_the_minimum_window_width_with_a_long_workspace_name(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let (ws, cx) = open(cx, &env);
    // RD-23: the largest text size is the worst case.
    set_ui_size(cx, UiSize::Large);
    ws.update(cx, |w, cx| {
        w.current_workspace = Some("A workspace with a very long name that never fits".into());
        cx.notify();
    });
    cx.simulate_resize(size(px(760.), px(500.)));
    let bounds = |cx: &mut VisualTestContext, id: &'static str| {
        cx.update(|window, cx| {
            window.render_frame(cx);
            window.find(id).bounds()
        })
    };
    let switcher = bounds(cx, "workspace-switcher");
    let field = bounds(cx, "command-field");
    assert!(switcher.size.width <= px(180.), "the switcher is capped: {switcher:?}");
    assert!(field.size.width >= px(160.), "the field keeps its minimum: {field:?}");
    assert!(field.left() >= switcher.right() && field.right() <= px(760.), "nothing overlaps or overflows: {switcher:?} {field:?}");
}

#[gpui_kit::test]
fn rd11_cmd_c_and_cmd_v_in_text_fields_copy_and_paste_text_not_files(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let (ws, cx) = open(cx, &env);
    keys(&ws, cx, "down");
    assert!(ws.read_with(cx, |w, _| !w.tab().selection.is_empty()), "precondition: a file is selected");

    // The path field.
    keys(&ws, cx, "cmd-l");
    cx.simulate_input("~/notes");
    keys(&ws, cx, "cmd-a cmd-c");
    assert_eq!(cx.read_from_clipboard().and_then(|c| c.text()).as_deref(), Some("~/notes"), "⌘C copied the field's text");
    cx.write_to_clipboard(ClipboardItem::new_string("/tmp/pasted".into()));
    keys(&ws, cx, "cmd-a cmd-v");
    assert_eq!(ws.read_with(cx, |w, cx| w.path_input.read(cx).value().to_string()), "/tmp/pasted", "⌘V pasted text into the field");
    assert!(ws.read_with(cx, |w, _| w.clipboard.is_none() && w.transfers.is_empty()), "no file was copied or pasted");
    keys(&ws, cx, "escape");

    // The rename dialog.
    keys(&ws, cx, "enter");
    assert!(dialog_open(cx), "precondition: Return on the row opened the rename dialog");
    keys(&ws, cx, "cmd-a cmd-c");
    assert_eq!(cx.read_from_clipboard().and_then(|c| c.text()).as_deref(), Some("a.txt"), "⌘C copied the name being edited");
    assert!(ws.read_with(cx, |w, _| w.clipboard.is_none()), "no file was copied");
    keys(&ws, cx, "escape");

    // The command palette.
    keys(&ws, cx, "cmd-k");
    assert!(dialog_open(cx), "precondition: the palette is open");
    cx.simulate_input("refresh");
    keys(&ws, cx, "cmd-a cmd-c");
    assert_eq!(cx.read_from_clipboard().and_then(|c| c.text()).as_deref(), Some("refresh"), "⌘C copied the query");
    keys(&ws, cx, "cmd-a cmd-v");
    assert!(ws.read_with(cx, |w, _| w.clipboard.is_none() && w.transfers.is_empty()), "no file was copied or pasted");
}
