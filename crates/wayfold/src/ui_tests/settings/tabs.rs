//! Spec 10 T4/T5/T7: the Appearance, Browser and Compression tabs, the archive dialogs' folder
//! field, the folder menu item "Open in New Tab" and the "Could not save settings" notice.

use super::harness::{Env, dialog_open, keys, menu_item, open, right_click_row, scroll_settings_to, set_ui_size, settle, settle_until};
use crate::app::actions::{OpenInNewTab, TogglePreview, ToggleShellIntegration, ToggleTheme, ViewIcons, palette_commands, set_menus};
use crate::app::settings_model::{Accent, Destination, FolderClick, SAVE_FAILURES_REPORTED, Settings, Theme, UiSize};
use crate::ui::browser::clipboard::{ClipMode, FileClipboard};
use crate::ui::preview::preview_size;
use crate::ui::settings::tabs::{
    ACCENTS, AUTOMATIC_SHELL, LABEL_FOLDER_CLICK, LABEL_SIZE_BASE, LABEL_TERMINAL_FONT, LABEL_TERMINAL_RESET, LABEL_THEME, LABEL_UI_SIZE,
    chosen_shell_label, label_accent, label_terminal_larger, label_terminal_smaller, label_theme, size_example,
};
use crate::ui::settings::{SettingsTab, label_tab};
use crate::ui::shell::chrome::{PaneCounts, status_info};
use crate::ui::shell::theme::{self, BASE_FONT_SIZE, Palette, ROW_H, STATUS_H, palette, ui_scale};
use crate::ui::shell::workspace::Workspace;
use crate::ui::tools::archive::{CANNOT_WRITE, CreateArchiveView, DestField, ExtractArchiveView, NO_FOLDER};
use gpui_kit::component::{ActiveTheme as _, WindowExt as _};
use gpui_kit::test::{TestQueryExt as _, TestWindowExt as _};
use gpui_kit::{
    Action as _, AnyView, AppContext as _, Entity, Modifiers, OwnedMenuItem, ParentElement as _, Pixels, TestAppContext, TextStyle,
    VisualTestContext, point, px, rems, rgb,
};
use std::os::unix::fs::PermissionsExt as _;
use std::path::Path;
use std::sync::atomic::Ordering;
use wayfold_core::archive::{self, ArchiveFormat};
use wayfold_core::fs::SizeBase;
use wayfold_core::pool::CancelToken;
use wayfold_core::store::storage;

fn settings(cx: &mut VisualTestContext) -> Settings {
    cx.read(|cx| cx.global::<Settings>().clone())
}

pub(in crate::ui_tests) fn saved_settings_match(ws: &Entity<Workspace>, cx: &mut VisualTestContext, check: impl Fn(&Settings) -> bool) {
    settle_until(ws, cx, "settings saved", |_| check(&storage::load::<Settings>("settings")));
}

fn click(ws: &Entity<Workspace>, cx: &mut VisualTestContext, id: &'static str) {
    cx.update(|window, cx| window.click(id, cx));
    settle(ws, cx);
}

fn checked(cx: &mut VisualTestContext, id: &'static str) -> Option<bool> {
    cx.update(|window, cx| {
        window.render_frame(cx);
        window.find(id).checked()
    })
}

fn notifications(cx: &mut VisualTestContext) -> usize {
    cx.update(|window, cx| window.notifications(cx).len())
}

/// Makes the data folder read-only, so every settings save fails; undone on drop.
struct ReadOnlyData<'a>(&'a Path);

impl<'a> ReadOnlyData<'a> {
    fn new(dir: &'a Path) -> Self {
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o555)).unwrap();
        Self(dir)
    }
}

impl Drop for ReadOnlyData<'_> {
    fn drop(&mut self) {
        let _ = std::fs::set_permissions(self.0, std::fs::Permissions::from_mode(0o755));
    }
}

// ----- T4: Appearance ---------------------------------------------------------------------------

/// TH-03: a theme swatch click saves the theme and repaints at once; leaving a family keeps the old theme as the
/// toggle partner (D6).
#[gpui_kit::test]
fn th03_theme_swatch_click_switches_the_palette_at_once_and_saves(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let (ws, cx) = open(cx, &env);
    keys(&ws, cx, "cmd-, cmd-4");
    assert_eq!(checked(cx, "settings-theme-glacier"), Some(true), "Glacier is the default");

    click(&ws, cx, "settings-theme-linen");
    assert_eq!(settings(cx).theme, Theme::Linen);
    assert_palette(cx, Palette::new(Theme::Linen, Accent::ThemeDefault, false), "palette");
    assert!(!cx.update(|_, cx| cx.theme().is_dark()));
    assert_eq!(checked(cx, "settings-theme-linen"), Some(true));
    assert_eq!(checked(cx, "settings-theme-glacier"), Some(false));
    let label = cx.update(|window, _| window.find("settings-theme-linen").label().map(str::to_owned));
    assert_eq!(label.as_deref(), Some(label_theme("Linen", true).as_str()));
    saved_settings_match(&ws, cx, |s| s.theme == Theme::Linen && s.other_theme == Theme::Ink);

    click(&ws, cx, "settings-theme-dusk");
    assert_eq!(cx.read(|cx| palette(cx).canvas), Palette::new(Theme::Dusk, Accent::ThemeDefault, false).canvas);
    assert!(cx.update(|_, cx| cx.theme().is_dark()));
    saved_settings_match(&ws, cx, |s| s.theme == Theme::Dusk && s.other_theme == Theme::Linen);
    assert!(dialog_open(cx), "a change keeps Settings open");
}

#[gpui_kit::test]
fn th03_theme_swatches_are_reachable_by_tab_and_picked_with_the_arrows(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let (ws, cx) = open(cx, &env);
    keys(&ws, cx, "cmd-, cmd-4");
    tab_to(&ws, cx, "settings-theme-glacier");
    arrow_to(&ws, cx, "settings-theme-jade");
    assert_eq!(settings(cx).theme, Theme::Jade);
    assert_eq!(checked(cx, "settings-theme-jade"), Some(true));
    assert!(dialog_open(cx), "the arrows pick the theme and keep Settings open");
}

/// D7: Reset appearance restores theme, accent, compact rows, artwork, contrast, text size and terminal font only.
#[gpui_kit::test]
fn th03_reset_appearance_restores_only_the_appearance_fields(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let (ws, cx) = open(cx, &env);
    cx.update(|_, cx| {
        Settings::update(cx, |s| {
            s.theme = Theme::Dusk;
            s.other_theme = Theme::Jade;
            s.accent = Accent::Teal;
            s.compact_rows = true;
            s.background_art = false;
            s.increase_contrast = true;
            s.ui_size = UiSize::Large;
            s.terminal_font_size = 16;
            s.folder_click = FolderClick::NewWindow;
            s.show_git_status = false;
        });
        theme::apply(cx);
    });
    keys(&ws, cx, "cmd-, cmd-4");
    scroll_settings_to(cx, "settings-reset-appearance");
    click(&ws, cx, "settings-reset-appearance");

    let fresh = Settings::default();
    let reset = settings(cx);
    assert_eq!(
        (reset.theme, reset.accent, reset.compact_rows, reset.background_art, reset.increase_contrast, reset.ui_size),
        (fresh.theme, fresh.accent, fresh.compact_rows, fresh.background_art, fresh.increase_contrast, fresh.ui_size)
    );
    assert_eq!(reset.terminal_font_size, fresh.terminal_font_size);
    assert_eq!((reset.folder_click, reset.show_git_status, reset.other_theme), (FolderClick::NewWindow, false, Theme::Jade));
    assert_palette(cx, Palette::new(Theme::Glacier, Accent::ThemeDefault, false), "repainted at once");
    saved_settings_match(&ws, cx, |s| s.theme == Theme::Glacier && s.folder_click == FolderClick::NewWindow);
}

#[gpui_kit::test]
fn th03_appearance_switches_save_and_contrast_repaints(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let (ws, cx) = open(cx, &env);
    keys(&ws, cx, "cmd-, cmd-4");
    // The row below, so the last switch is not cut off at the body's bottom edge.
    scroll_settings_to(cx, "settings-background-choose");
    click(&ws, cx, "settings-increase-contrast");
    click(&ws, cx, "settings-compact-rows");
    click(&ws, cx, "settings-background-art");
    assert_eq!(checked(cx, "settings-increase-contrast"), Some(true));
    assert_palette(cx, Palette::new(Theme::Glacier, Accent::ThemeDefault, true), "palette");
    saved_settings_match(&ws, cx, |s| s.increase_contrast && s.compact_rows && !s.background_art);
}

/// The app palette is `expected` (compared on the colors that differ per theme, accent and contrast).
fn assert_palette(cx: &mut VisualTestContext, expected: Palette, why: &str) {
    let key = |p: Palette| (p.canvas, p.accent, p.line, p.muted);
    assert_eq!(cx.read(|cx| key(palette(cx))), key(expected), "{why}");
}

/// Presses Tab until the control `id` has focus.
fn tab_to(ws: &Entity<Workspace>, cx: &mut VisualTestContext, id: &'static str) {
    for _ in 0..60 {
        if cx.update(|window, cx| {
            window.render_frame(cx);
            window.find(id).focused()
        }) == Some(true)
        {
            return;
        }
        keys(ws, cx, "tab");
    }
    panic!("Tab never reached {id}");
}

/// Presses → until the swatch `id` has focus: a row of swatches is one Tab stop, the arrows move and choose inside it.
fn arrow_to(ws: &Entity<Workspace>, cx: &mut VisualTestContext, id: &'static str) {
    for _ in 0..12 {
        if cx.update(|window, cx| {
            window.render_frame(cx);
            window.find(id).focused()
        }) == Some(true)
        {
            return;
        }
        keys(ws, cx, "right");
    }
    panic!("the arrows never reached {id}");
}

/// RD-03: a swatch click sets the highlight color at once, recolors the palette, saves it and marks the swatch.
#[gpui_kit::test]
fn rd03_highlight_swatch_click_recolors_and_saves(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let (ws, cx) = open(cx, &env);
    keys(&ws, cx, "cmd-, cmd-4");
    assert_eq!(checked(cx, "settings-accent-default"), Some(true), "Theme default is the default");

    click(&ws, cx, "settings-accent-purple");
    assert_eq!(settings(cx).accent, Accent::Purple);
    assert_eq!(cx.read(|cx| palette(cx).accent), rgb(theme::accent_rgb(Accent::Purple, false)).into());
    assert_eq!(checked(cx, "settings-accent-purple"), Some(true));
    assert_eq!(checked(cx, "settings-accent-default"), Some(false));
    let label = cx.update(|window, _| window.find("settings-accent-purple").label().map(str::to_owned));
    assert_eq!(label.as_deref(), Some(label_accent("Purple", true).as_str()));
    saved_settings_match(&ws, cx, |s| s.accent == Accent::Purple);

    // The dark theme keeps the choice and takes Purple's dark shade.
    click(&ws, cx, "settings-theme-ink");
    assert_eq!(cx.read(|cx| palette(cx).accent), rgb(theme::accent_rgb(Accent::Purple, true)).into());
    assert!(dialog_open(cx), "a change keeps Settings open");
}

/// T-375: every swatch, not only System, shows its light shade on the left half and its dark shade on the right.
/// Each half's debug selector carries the colour it paints, so the test sees the two halves differ.
#[gpui_kit::test]
fn t375_every_highlight_swatch_shows_a_light_and_a_dark_half(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let (ws, cx) = open(cx, &env);
    keys(&ws, cx, "cmd-, cmd-4");
    cx.update(|window, cx| window.render_frame(cx));
    for (id, name, accent) in ACCENTS {
        // Fresh settings: Glacier with Ink as the other theme; the test system accent is Multicolor (Blue).
        let (light_rgb, dark_rgb) = match accent {
            Accent::ThemeDefault => (theme::theme_accent_rgb(Theme::Glacier), theme::theme_accent_rgb(Theme::Ink)),
            Accent::System => (theme::accent_rgb(Accent::Blue, false), theme::accent_rgb(Accent::Blue, true)),
            preset => (theme::accent_rgb(preset, false), theme::accent_rgb(preset, true)),
        };
        assert_ne!(light_rgb, dark_rgb, "{name}: the halves show two shades");
        let mut half = |shade: &str, rgb_hex: u32| {
            let selector: &'static str = Box::leak(format!("{id}-{shade}-{rgb_hex:06x}").into_boxed_str());
            cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector} not painted"))
        };
        let (light, dark) = (half("light", light_rgb), half("dark", dark_rgb));
        assert!(light.origin.x < dark.origin.x, "{name}: light half sits left of the dark half");
        assert!((light.size.width - dark.size.width).abs() <= px(1.), "{name}: halves share the swatch evenly");
    }
}

/// RD-20: the chosen color's name stands beside the swatches; System names the macOS color it follows.
#[gpui_kit::test]
fn rd20_the_chosen_highlight_color_is_named_beside_the_swatches(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let (ws, cx) = open(cx, &env);
    keys(&ws, cx, "cmd-, cmd-4");
    let shown_name = |cx: &mut VisualTestContext| {
        cx.update(|window, cx| {
            window.render_frame(cx);
            window.find("settings-accent-name").label().map(str::to_owned)
        })
    };
    assert_eq!(shown_name(cx).as_deref(), Some("Theme default"));

    click(&ws, cx, "settings-accent-purple");
    assert_eq!(shown_name(cx).as_deref(), Some("Purple"));

    theme::TEST_SYSTEM_ACCENT.set(Some(3));
    click(&ws, cx, "settings-accent-system");
    theme::TEST_SYSTEM_ACCENT.set(None);
    assert_eq!(shown_name(cx).as_deref(), Some("System (Green)"));
    let tip = cx.update(|window, _| window.find("settings-accent-system").label().map(str::to_owned));
    assert_eq!(tip.as_deref(), Some(label_accent("System", true).as_str()), "the swatch keeps its accessible label");
}

#[gpui_kit::test]
fn rd03_highlight_swatches_are_reachable_by_keyboard(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let (ws, cx) = open(cx, &env);
    keys(&ws, cx, "cmd-, cmd-4");
    tab_to(&ws, cx, "settings-accent-default");
    arrow_to(&ws, cx, "settings-accent-green");
    assert_eq!(settings(cx).accent, Accent::Green);
    assert!(dialog_open(cx), "the arrows pick the color and keep Settings open");

    cx.update(|window, cx| window.press("enter", cx));
    settle(&ws, cx);
    assert!(!dialog_open(cx), "Return on a focused swatch is the dialog's Done");
    assert_eq!(settings(cx).accent, Accent::Green, "Return keeps the color");
}

/// The General tab is taller than its fixed-height body: Tab must bring the last control into view.
#[gpui_kit::test]
fn t10_tabbing_to_the_shell_integration_checkbox_shows_it_inside_the_body(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let (ws, cx) = open(cx, &env);
    keys(&ws, cx, "cmd-, cmd-1");
    let mut presses = 0;
    while cx.update(|window, cx| {
        window.render_frame(cx);
        window.find("settings-shell-integration").focused()
    }) != Some(true)
    {
        assert!(presses < 40, "Tab never reached the shell-integration checkbox");
        keys(&ws, cx, "tab");
        presses += 1;
    }
    // The scrolling body is not in the snapshot; it fills the space between the tab strip and Done.
    let (control, tabs, done) = cx.update(|window, _| {
        (
            window.find("settings-shell-integration").bounds(),
            window.find_by_label(&label_tab(SettingsTab::General)).bounds(),
            window.find("settings-done").bounds(),
        )
    });
    assert!(
        control.top() >= tabs.bottom() && control.bottom() <= done.top(),
        "the focused checkbox {control:?} lies between the tabs {tabs:?} and Done {done:?}"
    );
}

/// Line height of a `text_*` style (in rems) at the window's current rem size, as GPUI lays it out.
fn line_height(cx: &mut VisualTestContext, text_rems: f32) -> Pixels {
    cx.update(|window, _| {
        let style = TextStyle { font_size: rems(text_rems).into(), ..window.text_style() };
        style.line_height_in_pixels(window.rem_size())
    })
}

#[gpui_kit::test]
fn t4_each_text_size_scales_every_window_and_no_fixed_row_clips(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let (ws, cx) = open(cx, &env);
    keys(&ws, cx, "cmd-, cmd-4");

    let mut last_rem = px(0.);
    for (id, size) in
        [("settings-ui-small", UiSize::Small), ("settings-ui-default", UiSize::Standard), ("settings-ui-large", UiSize::Large)]
    {
        scroll_settings_to(cx, id);
        click(&ws, cx, id);
        assert_eq!(settings(cx).ui_size, size);
        cx.update(|window, cx| window.render_frame(cx));
        let rem = cx.update(|window, _| window.rem_size());
        assert_eq!(rem, px(BASE_FONT_SIZE * ui_scale(size)), "{size:?}: Root takes the theme font size as rem");
        assert!(rem > last_rem, "{size:?} is larger than the step before");
        last_rem = rem;
        // Fixed-height rows must not clip: text_sm fits ROW_H - 4 (file rows grow with the text, TH-09),
        // the status bar is text_xs; the toolbar (44) is higher than both.
        let sm = line_height(cx, 0.875);
        let xs = line_height(cx, 0.75);
        assert!(sm <= px(ROW_H - 4.), "{size:?}: text_sm line {sm:?} clips a {} row", ROW_H - 4.);
        assert!(xs <= px(STATUS_H), "{size:?}: text_xs line {xs:?} clips the status bar");
    }
    saved_settings_match(&ws, cx, |s| s.ui_size == UiSize::Large);

    // The theme toggle keeps the text size (it re-applies the whole theme).
    cx.dispatch_action(ToggleTheme);
    cx.update(|window, cx| window.render_frame(cx));
    assert_eq!(cx.update(|window, _| window.rem_size()), px(BASE_FONT_SIZE * ui_scale(UiSize::Large)));
}

fn px_f32(p: Pixels) -> f32 {
    p.to_f64() as f32
}

#[gpui_kit::test]
fn t4_text_without_its_own_size_follows_the_text_size(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let (ws, cx) = open(cx, &env);
    cx.dispatch_action(TogglePreview);
    settle(&ws, cx);

    for size in [UiSize::Small, UiSize::Standard, UiSize::Large] {
        set_ui_size(cx, size);
        let height = cx.debug_bounds("preview-empty").expect("the empty preview is drawn").size.height;
        // One line of the inherited text size (1 rem); the preview body around it has the padding (TH-13).
        let expected = px_f32(line_height(cx, 1.));
        // Up to half a point off: the line's edges snap to the pixel grid.
        assert!((px_f32(height) - expected).abs() <= 0.5, "{size:?}: placeholder is {height:?} high, expected {expected}");
    }
}

#[gpui_kit::test]
fn t4_icon_tiles_do_not_clip_at_any_text_size(cx: &mut TestAppContext) {
    // Worst case: a name that wraps to two lines plus the clipboard mark row under it.
    let name = "a rather long file name that wraps twice.txt";
    let env = Env::new(&[name]);
    let (ws, cx) = open(cx, &env);
    let copied = env.work().join(name);
    ws.update(cx, |w, _| {
        w.clipboard = Some(FileClipboard { mode: ClipMode::Copy, sources: [copied].into(), revision: 1, pasteboard_change: None })
    });
    cx.dispatch_action(ViewIcons);
    settle(&ws, cx);

    for size in [UiSize::Small, UiSize::Standard, UiSize::Large] {
        set_ui_size(cx, size);
        let rem = px_f32(cx.update(|window, _| window.rem_size()));
        let tile = cx.debug_bounds("icon-tile-a rather long file name that wraps twice.txt").expect("tile is drawn");
        let marks = cx.debug_bounds("icon-marks-a rather long file name that wraps twice.txt").expect("mark row is drawn");
        let label = cx.debug_bounds("icon-name-a rather long file name that wraps twice.txt").expect("name is drawn");
        // Built as GPUI lays out text: each line's unrounded height snapped to the device pixel grid.
        let two_lines = cx.update(|window, _| {
            let style = TextStyle { font_size: rems(0.75).into(), ..window.text_style() };
            let font_size = style.font_size.to_pixels(window.rem_size());
            px_f32(window.pixel_snap(style.line_height.to_pixels(font_size.into(), window.rem_size()))) * 2.
        });
        assert!(
            (px_f32(label.size.height) - two_lines).abs() < 0.5,
            "{size:?}: the name is squeezed to {:?} of {two_lines}",
            label.size.height
        );
        assert!(px_f32(marks.size.height) > 9., "{size:?}: the copy mark is shown");
        // The tile has p_2 padding (0.5 rem). It grows with its content (T-544), so only the mark row's edge snapping to
        // the device pixel grid (half a device pixel at 2x) may reach into the padding.
        let room = px_f32(tile.bottom()) - rem * 0.5;
        assert!(px_f32(marks.bottom()) <= room + 0.25, "{size:?}: mark row ends at {:?}, tile content ends at {room}", marks.bottom());
    }
}

#[gpui_kit::test]
fn t4_terminal_grid_follows_the_font_size_live(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    // SAFETY: serialized by the Env lock; ZDOTDIR would point zsh at the user's real config.
    unsafe {
        std::env::set_var("SHELL", "/bin/zsh");
        std::env::remove_var("ZDOTDIR");
    }
    let (ws, cx) = open(cx, &env);
    ws.update_in(cx, |w, window, cx| w.toggle_terminal(window, cx));
    let panel = ws.read_with(cx, |w, _| w.terminal.clone().expect("terminal panel"));
    let grid = |cx: &mut VisualTestContext| {
        cx.update(|window, cx| window.render_frame(cx));
        panel.read_with(cx, |p, _| p.active_grid_size())
    };
    settle_until(&ws, cx, "terminal session", |cx| grid(cx).is_some());
    let (rows, cols) = grid(cx).unwrap();

    keys(&ws, cx, "cmd-, cmd-4");
    // The growing sample pushes the buttons below the fold.
    for _ in 0..6 {
        scroll_settings_to(cx, "settings-terminal-larger");
        click(&ws, cx, "settings-terminal-larger");
    }
    assert_eq!(settings(cx).terminal_font_size, 18);
    let (big_rows, big_cols) = grid(cx).unwrap();
    assert!(big_rows < rows && big_cols < cols, "18 pt grid {big_rows}x{big_cols} is not smaller than 12 pt {rows}x{cols}");
    saved_settings_match(&ws, cx, |s| s.terminal_font_size == 18);

    scroll_settings_to(cx, "settings-terminal-reset");
    click(&ws, cx, "settings-terminal-reset");
    assert_eq!(grid(cx), Some((rows, cols)), "Reset gives the 12 pt grid back");
    assert!(cx.update(|window, _| window.try_find("settings-terminal-reset")).is_none(), "Reset shows only off the default");

    panel.update(cx, |p, cx| p.close_all_sessions(cx));
    cx.run_until_parked();
}

#[test]
fn t4_terminal_stepper_labels_say_the_size_and_the_ends() {
    assert_eq!(label_terminal_smaller(12), "Make terminal text smaller, now 12 points");
    assert_eq!(label_terminal_larger(12), "Make terminal text larger, now 12 points");
    assert_eq!(label_terminal_smaller(9), "Make terminal text smaller, now 9 points, smallest");
    assert_eq!(label_terminal_larger(24), "Make terminal text larger, now 24 points, largest");
    assert_eq!(LABEL_TERMINAL_RESET, "Reset terminal text size to 12 points");
}

#[test]
fn t4_t5_button_groups_have_accessible_names() {
    let labels = [LABEL_THEME, LABEL_UI_SIZE, LABEL_TERMINAL_FONT, LABEL_FOLDER_CLICK, LABEL_SIZE_BASE];
    assert_eq!(
        labels,
        ["Theme", "Interface text size", "Terminal font size", "Right-click on a folder, extra menu item", "File size units"]
    );
}

#[test]
fn t4_a_hand_edited_terminal_size_is_kept_in_range() {
    let size = |n| Settings { terminal_font_size: n, ..Settings::default() }.terminal_font_size();
    assert_eq!((size(0), size(9), size(16), size(24), size(200)), (9, 9, 16, 24, 24));
}

#[gpui_kit::test]
fn t4_t10_app_menu_has_no_theme_or_shell_integration_item_and_the_palette_keeps_both(cx: &mut TestAppContext) {
    cx.update(set_menus);
    let menus = cx.update(|cx| cx.get_menus()).expect("menus set");
    let actions: Vec<&str> = menus
        .iter()
        .flat_map(|m| &m.items)
        .filter_map(|item| match item {
            OwnedMenuItem::Action { action, .. } => Some(action.name()),
            _ => None,
        })
        .collect();
    assert!(actions.contains(&"wayfold::OpenSettings"));
    assert!(!actions.contains(&ToggleTheme.name()), "the theme moved into Settings > Appearance");
    assert!(!actions.contains(&ToggleShellIntegration.name()), "shell integration moved into Settings > General");
    for kept in [ToggleTheme.name(), ToggleShellIntegration.name()] {
        assert!(palette_commands().iter().any(|(_, a)| a.name() == kept));
    }
}

#[gpui_kit::test]
fn t4_a_failed_save_says_could_not_save_settings_and_keeps_the_value(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let (ws, cx) = open(cx, &env);
    keys(&ws, cx, "cmd-, cmd-4");
    assert_eq!(notifications(cx), 0);

    let data = env.root.join("data");
    let read_only = ReadOnlyData::new(&data);
    click(&ws, cx, "settings-theme-ink");
    settle_until(&ws, cx, "save failure notice", |cx| notifications(cx) == 1);
    assert!(!settings(cx).theme.is_light(), "the new value stays for this run");
    let reported = SAVE_FAILURES_REPORTED.load(Ordering::SeqCst);
    click(&ws, cx, "settings-theme-glacier");
    settle_until(&ws, cx, "second failed save", |_| SAVE_FAILURES_REPORTED.load(Ordering::SeqCst) > reported);
    assert_eq!(notifications(cx), 1, "a second failure replaces the notice");
    drop(read_only);
    assert!(storage::load::<Settings>("settings").theme.is_light(), "nothing was written");
}

#[gpui_kit::test]
fn t4_a_failed_seed_write_is_shown_once_the_window_is_open(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let data = env.root.join("data");
    std::fs::write(data.join("prefs.json"), r#"{"light_theme":false}"#).unwrap();
    let read_only = ReadOnlyData::new(&data);

    let (ws, cx) = open(cx, &env);
    settle(&ws, cx);
    assert_eq!(notifications(cx), 1, "Could not save settings");
    assert!(!settings(cx).theme.is_light(), "the seeded value is used for this run");
    drop(read_only);
    assert!(!data.join("settings.json").exists());
}

// ----- T5: Browser ------------------------------------------------------------------------------

#[test]
fn t5_size_example_shows_both_bases() {
    assert_eq!(size_example(SizeBase::Decimal), "1,500,000 bytes shows as 1.5 MB");
    assert_eq!(size_example(SizeBase::Binary), "1,500,000 bytes shows as 1.4 MiB");
}

#[gpui_kit::test]
fn t5_size_units_switch_the_status_bar_and_preview_at_once(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    std::fs::write(env.work().join("data.bin"), vec![0u8; 1536]).unwrap();
    let (ws, cx) = open(cx, &env);
    keys(&ws, cx, "down");
    let shown = |cx: &mut VisualTestContext| {
        ws.read_with(cx, |w, _| {
            (status_info(&PaneCounts::of(w, w.active_pane)), preview_size(w, &w.focused_entry().expect("data.bin selected")).to_string())
        })
    };
    assert_eq!(shown(cx), ("1 item · 1 selected · 1.5 KB".to_string(), "1.5 KB · 1536 bytes".to_string()));

    keys(&ws, cx, "cmd-, cmd-2");
    assert_eq!(checked(cx, "settings-folder-tab"), Some(true));
    click(&ws, cx, "settings-folder-window");
    saved_settings_match(&ws, cx, |s| s.folder_click == FolderClick::NewWindow);

    click(&ws, cx, "settings-size-binary");
    assert_eq!(shown(cx), ("1 item · 1 selected · 1.5 KiB".to_string(), "1.5 KiB · 1536 bytes".to_string()));
    saved_settings_match(&ws, cx, |s| s.size_base == SizeBase::Binary);

    // Not a click (a click redraws its window anyway): only `Settings::update` can bring this change
    // to the screen, so the last drawn frame shows whether it redrew.
    cx.update(|_, cx| Settings::update(cx, |s| s.size_base = SizeBase::Decimal));
    settle(&ws, cx);
    assert_eq!(cx.update(|window, _| window.find("settings-size-decimal").checked()), Some(true), "the window redrew");
    assert_eq!(shown(cx).1, "1.5 KB · 1536 bytes");
    saved_settings_match(&ws, cx, |s| s.size_base == SizeBase::Decimal);
}

fn tabs(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> Vec<std::path::PathBuf> {
    ws.read_with(cx, |w, _| w.panes[w.active_pane].tabs.iter().map(|t| t.location.clone()).collect())
}

#[gpui_kit::test]
fn t5_open_in_new_tab_is_offered_on_folders_only_and_opens_the_folder(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    std::fs::create_dir(env.work().join("photos")).unwrap();
    let (ws, cx) = open(cx, &env);

    right_click_row(&ws, cx, "a.txt");
    assert!(menu_item(cx, "Open").is_some(), "the context menu is open");
    assert!(menu_item(cx, "Open in New Tab").is_none(), "files get no new-tab item");
    keys(&ws, cx, "escape");

    right_click_row(&ws, cx, "photos");
    let item = menu_item(cx, "Open in New Tab").expect("folders get the new-tab item");
    cx.simulate_click(item.bounds().center(), Modifiers::none());
    settle(&ws, cx);

    assert_eq!(tabs(&ws, cx), [env.work(), env.work().join("photos")]);
    assert_eq!(ws.read_with(cx, |w, _| w.tab().location.clone()), env.work().join("photos"), "the new tab is active");
}

#[gpui_kit::test]
fn t5_open_in_new_tab_opens_each_selected_folder_and_skips_files(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    for d in ["d1", "d2"] {
        std::fs::create_dir(env.work().join(d)).unwrap();
    }
    let (ws, cx) = open(cx, &env);
    keys(&ws, cx, "cmd-a");
    assert_eq!(ws.read_with(cx, |w, _| w.selected_entries().len()), 3);

    cx.dispatch_action(OpenInNewTab);
    settle(&ws, cx);

    let work = env.work();
    assert_eq!(tabs(&ws, cx), [work.clone(), work.join("d1"), work.join("d2")]);
    assert_eq!(ws.read_with(cx, |w, _| w.tab().location.clone()), work.join("d2"), "the last opened tab is active");
}

// ----- T7: Compression --------------------------------------------------------------------------

fn show(ws: &Entity<Workspace>, cx: &mut VisualTestContext, view: AnyView) {
    cx.update(|window, cx| window.open_dialog(cx, move |d, _, _| d.child(view.clone())));
    settle(ws, cx);
}

fn disabled(cx: &mut VisualTestContext, id: &'static str) -> Option<bool> {
    cx.update(|window, cx| {
        window.render_frame(cx);
        window.find(id).disabled()
    })
}

fn dest_text(cx: &mut VisualTestContext, field: &Entity<DestField>) -> String {
    cx.read(|cx| field.read(cx).input.read(cx).value().to_string())
}

/// Types `text` into the folder field and waits until its check has answered.
fn set_dest(ws: &Entity<Workspace>, cx: &mut VisualTestContext, field: &Entity<DestField>, text: &str, problem: Option<&str>) {
    let input = cx.read(|cx| field.read(cx).input.clone());
    cx.update(|window, cx| input.update(cx, |i, cx| i.set_value(text.to_string(), window, cx)));
    settle_until(ws, cx, &format!("folder check of {text}"), |cx| {
        cx.read(|cx| field.read(cx).problem(cx) == problem && (problem.is_some() || field.read(cx).is_valid(cx)))
    });
}

#[gpui_kit::test]
fn t7_compression_tab_writes_its_three_settings(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let (ws, cx) = open(cx, &env);
    keys(&ws, cx, "cmd-, cmd-3");
    assert_eq!(checked(cx, "settings-archive-same"), Some(true), "same folder is the default");
    assert_eq!(checked(cx, "settings-extract-same"), Some(true));

    click(&ws, cx, "settings-exclude-hidden");
    click(&ws, cx, "settings-archive-ask");
    click(&ws, cx, "settings-extract-ask");

    let want = |s: &Settings| s.exclude_hidden && s.archive_destination == Destination::Ask && s.extract_destination == Destination::Ask;
    assert!(want(&settings(cx)));
    saved_settings_match(&ws, cx, want);
    assert_eq!(checked(cx, "settings-archive-ask"), Some(true));
}

#[gpui_kit::test]
fn t7_create_asks_for_a_valid_folder_and_leaves_hidden_items_out(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let pack = env.work().join("pack");
    std::fs::create_dir_all(pack.join(".git")).unwrap();
    std::fs::write(pack.join(".git/HEAD"), "x").unwrap();
    std::fs::write(pack.join("b.txt"), "b").unwrap();
    let (out, locked) = (env.root.join("out"), env.root.join("locked"));
    std::fs::create_dir(&out).unwrap();
    std::fs::create_dir(&locked).unwrap();
    let _locked = ReadOnlyData::new(&locked);
    let (ws, cx) = open(cx, &env);
    cx.update(|_, cx| {
        Settings::update(cx, |s| {
            s.archive_destination = Destination::Ask;
            s.exclude_hidden = true;
        })
    });
    let (weak, work) = (ws.downgrade(), env.work());
    let view = cx.update(|window, cx| cx.new(|cx| CreateArchiveView::new(vec![pack.clone()], work, weak, window, cx)));
    show(&ws, cx, view.clone().into());
    let field = cx.read(|cx| view.read(cx).ask.clone()).expect("Ask each time shows the folder field");
    assert_eq!(dest_text(cx, &field), env.work().display().to_string(), "the field starts at the tab's folder");
    assert!(cx.debug_bounds("arc-hidden-note").is_some(), "the dialog says hidden items are left out");

    set_dest(&ws, cx, &field, "../missing", Some(NO_FOLDER));
    assert_eq!(disabled(cx, "arc-create"), Some(true));
    set_dest(&ws, cx, &field, &locked.display().to_string(), Some(CANNOT_WRITE));
    assert_eq!(disabled(cx, "arc-create"), Some(true));

    // Tab with nothing to complete keeps the field once, then moves on; an edit in between makes
    // the next Tab try again.
    set_dest(&ws, cx, &field, "../zz", Some(NO_FOLDER));
    cx.update(|window, cx| field.read(cx).input.clone().update(cx, |i, cx| i.focus(window, cx)));
    cx.simulate_keystrokes("tab");
    settle(&ws, cx);
    assert_eq!(focused(cx, "Save in"), Some(true), "the first Tab tries to complete");
    set_dest(&ws, cx, &field, "../zzz", Some(NO_FOLDER));
    set_dest(&ws, cx, &field, "../zz", Some(NO_FOLDER));
    cx.simulate_keystrokes("tab");
    settle(&ws, cx);
    assert_eq!(focused(cx, "Save in"), Some(true), "an edited text completes again");
    cx.simulate_keystrokes("tab");
    assert_eq!(focused(cx, "Save in"), Some(false), "a Tab that changed nothing moves on");
    assert_eq!(dest_text(cx, &field), "../zz");

    // Tab completes like the path bar.
    set_dest(&ws, cx, &field, "../ou", Some(NO_FOLDER));
    cx.update(|window, cx| field.read(cx).input.clone().update(cx, |i, cx| i.focus(window, cx)));
    cx.simulate_keystrokes("tab");
    settle_until(&ws, cx, "completion", |cx| cx.read(|cx| field.read(cx).is_valid(cx)));
    assert_eq!(dest_text(cx, &field), format!("{}/", out.display()));
    assert_ne!(disabled(cx, "arc-create"), Some(true), "a valid folder enables Create");
    assert_eq!(focused(cx, "Save in"), Some(true), "the field is named for screen readers");
    cx.simulate_keystrokes("tab");
    assert_eq!(focused(cx, "Save in"), Some(false), "Tab on a complete folder leaves the field");
    assert_eq!(cx.update(|window, _| window.find("arc-dest-choose").focused()), Some(true), "and moves on to Choose…");
    assert_eq!(dest_text(cx, &field), format!("{}/", out.display()), "without changing the text");

    click(&ws, cx, "arc-create");
    let archive = out.join("pack.zip");
    settle_until(&ws, cx, "archive in the chosen folder", |_| archive.exists());
    let entries = archive::list_entries(&archive, None, &CancelToken::new()).unwrap().entries;
    let names: Vec<&str> = entries.iter().map(|e| e.name.trim_end_matches('/')).collect();
    assert_eq!(names, ["pack", "pack/b.txt"]);
    assert!(!env.work().join("pack.zip").exists());
}

fn focused(cx: &mut VisualTestContext, label: &str) -> Option<bool> {
    cx.update(|window, cx| {
        window.render_frame(cx);
        window.find_by_label(label).focused()
    })
}

fn create_view(ws: &Entity<Workspace>, cx: &mut VisualTestContext, env: &Env) -> Entity<CreateArchiveView> {
    let (weak, work) = (ws.downgrade(), env.work());
    let view = cx.update(|window, cx| cx.new(|cx| CreateArchiveView::new(vec![work.join("a.txt")], work, weak, window, cx)));
    show(ws, cx, view.clone().into());
    view
}

#[gpui_kit::test]
fn t7_create_in_same_folder_keeps_the_saved_as_line_and_shows_no_folder_field(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let (ws, cx) = open(cx, &env);
    let view = create_view(&ws, cx, &env);
    assert!(cx.read(|cx| view.read(cx).ask.is_none()));
    assert!(cx.debug_bounds("arc-saved-as").is_some(), "the \"Will be saved as … in\" line is shown");
    assert!(cx.update(|window, _| window.try_find_by_label("Save in")).is_none(), "no folder field");
}

#[gpui_kit::test]
fn t7_a_folder_made_elsewhere_is_usable_on_return_to_the_window(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let (ws, cx) = open(cx, &env);
    cx.update(|_, cx| Settings::update(cx, |s| s.archive_destination = Destination::Ask));
    let view = create_view(&ws, cx, &env);
    let field = cx.read(|cx| view.read(cx).ask.clone()).expect("Ask each time shows the folder field");
    set_dest(&ws, cx, &field, "../later", Some(NO_FOLDER));

    std::fs::create_dir(env.root.join("later")).unwrap();
    cx.deactivate_window();
    cx.update(|window, _| window.activate_window());
    settle_until(&ws, cx, "folder checked again on return", |cx| cx.read(|cx| field.read(cx).is_valid(cx)));
    assert_eq!(dest_text(cx, &field), "../later", "the text was not edited");
    assert_ne!(disabled(cx, "arc-create"), Some(true));
}

#[gpui_kit::test]
fn t7_extract_asks_for_a_folder_and_same_folder_shows_none(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let photos = env.root.join("photos");
    std::fs::create_dir(&photos).unwrap();
    std::fs::write(photos.join("p.txt"), "p").unwrap();
    let zip = env.work().join("photos.zip");
    archive::create_archive(&[photos], &zip, ArchiveFormat::Zip, false, &CancelToken::new(), &|_| {}).unwrap();
    let out = env.root.join("out");
    std::fs::create_dir(&out).unwrap();
    let (ws, cx) = open(cx, &env);

    let extract_view = |cx: &mut VisualTestContext| {
        let (weak, zip, work) = (ws.downgrade(), zip.clone(), env.work());
        cx.update(|window, cx| cx.new(|cx| ExtractArchiveView::new(zip, work, weak, window, cx)))
    };
    let same = extract_view(cx);
    assert!(cx.read(|cx| same.read(cx).ask.is_none()), "Same folder keeps the text line");
    drop(same);

    cx.update(|_, cx| Settings::update(cx, |s| s.extract_destination = Destination::Ask));
    let view = extract_view(cx);
    show(&ws, cx, view.clone().into());
    let field = cx.read(|cx| view.read(cx).ask.clone()).expect("Ask each time shows the folder field");

    click(&ws, cx, "arc-dest-choose");
    let picked = out.clone();
    cx.simulate_path_prompt_response(move |o| {
        assert!(o.directories && !o.files && !o.multiple, "the picker offers single folders");
        Some(vec![picked])
    });
    settle_until(&ws, cx, "picked folder checked", |cx| cx.read(|cx| field.read(cx).is_valid(cx)));
    assert_eq!(dest_text(cx, &field), out.display().to_string());

    click(&ws, cx, "arc-extract");
    settle_until(&ws, cx, "expanded into the chosen folder", |_| out.join("photos/photos/p.txt").exists());
    assert_eq!(std::fs::read_dir(env.work()).unwrap().count(), 1, "nothing expanded beside the archive");
}

/// T-203: the Shell row offers "Automatic" plus the shells of `/etc/shells`; a pick is saved, Automatic clears it.
#[gpui_kit::test]
fn t203_shell_menu_saves_a_listed_shell_and_automatic_clears_it(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let (ws, cx) = open(cx, &env);
    let shell = wayfold_core::terminal::available_shells().into_iter().next().expect("/etc/shells lists a shell");
    let pick = |cx: &mut VisualTestContext, label: &str| {
        cx.dispatch_action(crate::app::actions::OpenSettings);
        // The Terminal section sits below the fold of the General tab.
        scroll_settings_to(cx, "settings-terminal-shell");
        click(&ws, cx, "settings-terminal-shell");
        let item = menu_item(cx, label).unwrap_or_else(|| panic!("{label} is in the shell menu"));
        cx.simulate_click(item.bounds().center(), Modifiers::none());
        settle(&ws, cx);
        cx.update(|window, cx| window.close_dialog(cx));
    };

    pick(cx, &shell.display().to_string());
    assert_eq!(settings(cx).terminal_shell.as_ref(), Some(&shell));
    saved_settings_match(&ws, cx, |s| s.terminal_shell.as_ref() == Some(&shell));

    pick(cx, AUTOMATIC_SHELL);
    assert_eq!(settings(cx).terminal_shell, None);
    saved_settings_match(&ws, cx, |s| s.terminal_shell.is_none());
}

/// T-203: a saved shell missing from `/etc/shells` says so; while the list loads, no verdict yet.
#[test]
fn t203_a_saved_shell_missing_from_the_list_says_automatic_is_used() {
    let listed = [std::path::PathBuf::from("/bin/zsh")];
    let fish = Some(Path::new("/opt/fish"));
    assert_eq!(chosen_shell_label(fish, Some(&listed)).as_ref(), "/opt/fish (not found, using Automatic)");
    assert_eq!(chosen_shell_label(fish, None).as_ref(), "/opt/fish", "list still loading");
    assert_eq!(chosen_shell_label(Some(Path::new("/bin/zsh")), Some(&listed)).as_ref(), "/bin/zsh");
    assert_eq!(chosen_shell_label(None, Some(&listed)).as_ref(), AUTOMATIC_SHELL);
}

fn painted(cx: &mut VisualTestContext, selector: &'static str) -> bool {
    cx.update(|window, cx| window.render_frame(cx));
    cx.debug_bounds(selector).is_some()
}

/// Left-clicks the bottom of the bar strip, which scrolls a list that overflows to its end.
fn click_bar_bottom(ws: &Entity<Workspace>, cx: &mut VisualTestContext, bar: &'static str) {
    cx.update(|window, cx| window.render_frame(cx));
    let bounds = cx.debug_bounds(bar).expect("bar overlay is drawn");
    cx.simulate_click(point(bounds.right() - px(4.), bounds.bottom() - px(4.)), Modifiers::none());
    settle(ws, cx);
}

#[gpui_kit::test]
fn t240_scroll_bars_are_drawn_in_every_view_and_the_browser_tab_turns_them_off(cx: &mut TestAppContext) {
    let names: Vec<String> = (0..100).map(|i| format!("file-{i:03}.txt")).collect();
    let env = Env::new(&names.iter().map(String::as_str).collect::<Vec<_>>());
    let (ws, cx) = open(cx, &env);
    for (view, bar) in [("cmd-1", "scrollbar-icons-0"), ("cmd-3", "scrollbar-col-0-0"), ("cmd-2", "scrollbar-list-0")] {
        keys(&ws, cx, view);
        assert!(painted(cx, bar), "{bar} is drawn by default");
    }
    assert!(painted(cx, "scrollbar-sidebar-bar"));

    keys(&ws, cx, "cmd-, cmd-2");
    assert_eq!(checked(cx, "settings-scrollbars"), Some(true));
    click(&ws, cx, "settings-scrollbars");
    saved_settings_match(&ws, cx, |s| !s.show_scrollbars);
    assert!(!painted(cx, "scrollbar-list-0") && !painted(cx, "scrollbar-sidebar-bar"), "turned off: no bars");

    click(&ws, cx, "settings-scrollbars");
    saved_settings_match(&ws, cx, |s| s.show_scrollbars);
    assert!(painted(cx, "scrollbar-list-0"));
}

#[gpui_kit::test]
fn t240_a_click_on_the_bar_scrolls_a_long_list_and_column(cx: &mut TestAppContext) {
    let names: Vec<String> = (0..100).map(|i| format!("file-{i:03}.txt")).collect();
    let env = Env::new(&names.iter().map(String::as_str).collect::<Vec<_>>());
    let (ws, cx) = open(cx, &env);
    // (view, bar of the current folder, row selector prefix); the current column is the third (`column_dirs`).
    for (view, bar, row) in [("cmd-2", "scrollbar-list-0", "list-row"), ("cmd-3", "scrollbar-col-0-2", "col-row")] {
        keys(&ws, cx, view);
        let (first, last) = (leak(format!("{row}-file-000.txt")), leak(format!("{row}-file-099.txt")));
        assert!(painted(cx, first) && !painted(cx, last), "{view} starts at the top");
        click_bar_bottom(&ws, cx, bar);
        assert!(painted(cx, last) && !painted(cx, first), "{view}: the bar click scrolled to the end");
    }
}

#[gpui_kit::test]
fn t240_a_click_at_the_bar_spot_of_a_short_list_does_not_scroll(cx: &mut TestAppContext) {
    let env = Env::new(&["a", "b"]);
    let (ws, cx) = open(cx, &env);
    keys(&ws, cx, "cmd-2");
    click_bar_bottom(&ws, cx, "scrollbar-list-0");
    assert!(painted(cx, "list-row-a"));
    let offset = ws.read_with(cx, |w, _| w.scroll[&w.tab().id].0.borrow().base_handle.offset().y);
    assert_eq!(offset, px(0.));
}

fn leak(s: String) -> &'static str {
    Box::leak(s.into_boxed_str())
}

/// TH-17 N19: the chosen segment is marked by its fill alone (no check glyph), so choosing one shifts no label; only
/// the group's 1 pt borders, which the filled segment drops, move by a point or two.
#[gpui_kit::test]
fn th17_choosing_a_segment_keeps_every_segments_width(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let (ws, cx) = open(cx, &env);
    keys(&ws, cx, "cmd-,");
    let ids = ["settings-start-session", "settings-start-home", "settings-start-folder"];
    let widths = |cx: &mut VisualTestContext| {
        cx.update(|window, cx| {
            window.render_frame(cx);
            ids.map(|id| window.find(id).bounds().size.width)
        })
    };
    let before = widths(cx);
    cx.update(|window, cx| window.click("settings-start-home", cx));
    settle(&ws, cx);
    assert_eq!(cx.read(|cx| cx.global::<Settings>().start), crate::app::settings_model::StartMode::Home);
    for (id, (now, was)) in ids.iter().zip(widths(cx).into_iter().zip(before)) {
        assert!((now - was).abs() <= px(2.), "{id}: {was:?} -> {now:?}");
    }
}
