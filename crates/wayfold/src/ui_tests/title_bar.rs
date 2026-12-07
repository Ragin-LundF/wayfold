//! RD-11: the title bar's sidebar button, Refresh (RD-Q12) and ⌘K field, the menu-bar homes of the removed
//! toolbar buttons, and ⌘C/⌘V in text fields, which copy text, never files. NW-05: the bar is the window's
//! title bar (layout and presses; dragging, zoom and the traffic lights themselves need the manual check).
//! T-381: the Split view button. T-382: the Window menu (Minimize, Zoom, Enter Full Screen).

use super::harness::{Env, activate, dialog_open, keys, menu_item, names, open, set_ui_size, settle, settle_until};
use crate::app::actions::{
    AddFavorite, AnalyzeDiskUsage, BatchRename, CompareFolders, ConnectToServer, CopyItems, CreateArchive, CutItems, EditTags,
    ExtractArchive, GoUp, MinimizeWindow, OpenCommandPalette, OpenWith, PasteItems, Refresh, Search, ToggleFullScreen, TogglePreview,
    ZoomWindow, palette_commands, set_menus,
};
use crate::app::settings_model::UiSize;
use crate::ui::theme::TOOLBAR_H;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    Action, Bounds, ClipboardItem, Modifiers, MouseButton, OwnedMenuItem, Pixels, Point, TestAppContext, VisualTestContext, point, px, size,
};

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
fn t381_the_split_button_toggles_split_view_and_shows_its_state(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let (ws, cx) = open(cx, &env);
    let label = cx.update(|window, cx| {
        window.render_frame(cx);
        window.find("split-toggle").label().map(str::to_owned)
    });
    assert_eq!(label.as_deref(), Some("Split view"));
    assert_eq!(pressed(cx, "split-toggle"), Some(false));

    click(cx, "split-toggle");
    settle(&ws, cx);
    assert_eq!(ws.read_with(cx, |w, _| w.panes.len()), 2, "the click opened Split view");
    assert_eq!(pressed(cx, "split-toggle"), Some(true));

    click(cx, "split-toggle");
    settle(&ws, cx);
    assert_eq!(ws.read_with(cx, |w, _| w.panes.len()), 1, "a second click closes it");
    assert_eq!(pressed(cx, "split-toggle"), Some(false));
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

const TITLE_BAR_BUTTONS: [&str; 7] = ["sidebar-toggle", "split-toggle", "back", "fwd", "refresh", "workspace-switcher", "command-field"];

fn bounds(cx: &mut VisualTestContext, id: &'static str) -> Bounds<Pixels> {
    cx.update(|window, cx| {
        window.render_frame(cx);
        window.find(id).bounds()
    })
}

/// Press, move one pixel, release, as a hand often does.
fn click_with_drift(cx: &mut VisualTestContext, at: Point<Pixels>) {
    let drift = point(at.x + px(1.), at.y);
    cx.simulate_mouse_down(at, MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_move(drift, Some(MouseButton::Left), Modifiers::none());
    cx.simulate_mouse_up(drift, MouseButton::Left, Modifiers::none());
}

#[gpui_kit::test]
fn nw05_the_title_bar_is_the_top_of_the_window_and_keeps_the_traffic_lights_free(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let (_, cx) = open(cx, &env);
    let bar = bounds(cx, "title-bar");
    assert_eq!(bar.origin, point(px(0.), px(0.)), "the bar starts at the window's top edge");
    assert_eq!(bar.size.height, px(TOOLBAR_H));
    let toolbar = cx.update(|window, cx| {
        window.render_frame(cx);
        window.find("toolbar")
    });
    assert_eq!((toolbar.role(), toolbar.label()), (Some(gpui_kit::Role::Toolbar), Some("Title bar")));

    let buttons = TITLE_BAR_BUTTONS.map(|id| bounds(cx, id));
    // The lights sit at x 16 to about 70, y 15 to 29.
    assert!(buttons[0].left() >= px(80.), "the first button is clear of the traffic lights: {:?}", buttons[0]);
    assert!(buttons.windows(2).all(|b| b[0].right() <= b[1].left()), "the buttons keep their order, no overlap: {buttons:?}");
    assert!(buttons.iter().all(|b| b.top() >= bar.top() && b.bottom() <= bar.bottom()), "all buttons are inside the bar: {buttons:?}");
}

#[gpui_kit::test]
fn nw05_full_screen_has_no_traffic_lights_and_drops_their_inset(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let (_, cx) = open(cx, &env);
    let padding = cx.update(|window, _| {
        window.toggle_fullscreen();
        (window.rem_size() * 0.75).round()
    });
    assert_eq!(
        bounds(cx, "sidebar-toggle").left(),
        padding,
        "full screen: only the bar's own px_3 padding (pixel-snapped), as before NW-05"
    );

    cx.update(|window, _| window.toggle_fullscreen());
    assert!(bounds(cx, "sidebar-toggle").left() >= px(80.), "leaving full screen brings the inset back");
}

#[gpui_kit::test]
fn nw05_a_press_on_a_title_bar_button_clicks_it_and_never_moves_the_window(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let (ws, cx) = open(cx, &env);
    // The test platform's `start_window_move` panics, so a press that moved the window fails here.
    let toggle = bounds(cx, "sidebar-toggle").center();
    click_with_drift(cx, toggle);
    settle(&ws, cx);
    assert!(ws.read_with(cx, |w, _| w.prefs.sidebar_hidden), "the click reached the sidebar button");

    let split = bounds(cx, "split-toggle").center();
    click_with_drift(cx, split);
    settle(&ws, cx);
    assert_eq!(ws.read_with(cx, |w, _| w.panes.len()), 2, "the click reached the Split view button");

    // A disabled button takes the press too.
    let disabled_forward = bounds(cx, "fwd").center();
    click_with_drift(cx, disabled_forward);

    ws.update(cx, |w, _| w.stop_watcher());
    std::fs::write(env.work().join("b.txt"), b"x").unwrap();
    let refresh = bounds(cx, "refresh").center();
    click_with_drift(cx, refresh);
    settle_until(&ws, cx, "the click reached Refresh", |cx| names(&ws, cx).iter().any(|n| n == "b.txt"));

    let switcher = bounds(cx, "workspace-switcher").center();
    click_with_drift(cx, switcher);
    settle(&ws, cx);
    assert!(menu_item(cx, "Save Workspace…").is_some(), "the click opened the workspace menu");
    cx.simulate_keystrokes("escape");
    settle(&ws, cx);

    let field = bounds(cx, "command-field").center();
    click_with_drift(cx, field);
    settle(&ws, cx);
    assert!(dialog_open(cx), "the click reached the ⌘K field");
}

/// The test platform's `start_window_move` is `unimplemented!()`: this panic is the window move.
#[gpui_kit::test]
#[should_panic(expected = "not implemented")]
fn nw05_a_press_on_an_empty_part_of_the_title_bar_moves_the_window(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let (_, cx) = open(cx, &env);
    let (switcher, field) = (bounds(cx, "workspace-switcher"), bounds(cx, "command-field"));
    assert!(field.left() - switcher.right() > px(20.), "precondition: an empty gap between switcher and field");
    click_with_drift(cx, point((switcher.right() + field.left()) / 2., switcher.center().y));
}

#[gpui_kit::test]
fn t382_the_window_menu_sits_before_help_with_minimize_zoom_and_full_screen(cx: &mut TestAppContext) {
    cx.update(set_menus);
    let menus = cx.update(|cx| cx.get_menus()).expect("menus set");
    let names: Vec<&str> = menus.iter().map(|m| m.name.as_ref()).collect();
    assert_eq!(names[names.len() - 3..], ["Tools", "Window", "Help"]);
    let window = menus.iter().find(|m| m.name == "Window").expect("Window menu");
    let items: Vec<Option<(&str, &str)>> = window
        .items
        .iter()
        .map(|item| match item {
            OwnedMenuItem::Action { name, action, .. } => Some((name.as_ref(), action.name())),
            _ => None,
        })
        .collect();
    assert_eq!(
        items,
        [
            Some(("Minimize", MinimizeWindow.name())),
            Some(("Zoom", ZoomWindow.name())),
            None,
            Some(("Enter Full Screen", ToggleFullScreen.name())),
        ]
    );
    for action in [&MinimizeWindow as &dyn Action, &ZoomWindow, &ToggleFullScreen] {
        assert!(palette_commands().iter().any(|(_, a)| a.name() == action.name()), "{} is not in the palette", action.name());
    }
}

#[gpui_kit::test]
fn t382_ctrl_cmd_f_toggles_full_screen_and_the_title_bar_drops_the_light_inset(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let (ws, cx) = open(cx, &env);
    cx.update(|_, cx| crate::ui::windows::init(cx));
    // The handlers act on the active window.
    activate(&ws, cx);
    keys(&ws, cx, "ctrl-cmd-f");
    assert!(cx.update(|window, _| window.is_fullscreen()), "⌃⌘F entered full screen");
    let padding = cx.update(|window, _| (window.rem_size() * 0.75).round());
    assert_eq!(bounds(cx, "sidebar-toggle").left(), padding, "full screen: no traffic-light inset");

    // From the palette (a dialog has the focus): the app-wide handler still finds the window.
    keys(&ws, cx, "cmd-k");
    cx.update(|window, cx| window.dispatch_action(Box::new(ToggleFullScreen), cx));
    settle(&ws, cx);
    assert!(!cx.update(|window, _| window.is_fullscreen()), "the second toggle left full screen");
    assert!(bounds(cx, "sidebar-toggle").left() >= px(80.), "the inset is back");
}

/// The test platform's `minimize` is `unimplemented!()`: this panic is the minimize.
#[gpui_kit::test]
#[should_panic(expected = "not implemented")]
fn t382_cmd_m_minimizes_the_window(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let (ws, cx) = open(cx, &env);
    cx.update(|_, cx| crate::ui::windows::init(cx));
    // The handlers act on the active window.
    activate(&ws, cx);
    keys(&ws, cx, "cmd-m");
}

/// The test platform's `zoom` is `unimplemented!()`: this panic is the zoom.
#[gpui_kit::test]
#[should_panic(expected = "not implemented")]
fn t382_zoom_zooms_the_window(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let (ws, cx) = open(cx, &env);
    cx.update(|_, cx| crate::ui::windows::init(cx));
    // The handlers act on the active window.
    activate(&ws, cx);
    cx.dispatch_action(ZoomWindow);
    settle(&ws, cx);
}
