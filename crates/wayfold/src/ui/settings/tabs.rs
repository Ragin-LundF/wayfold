//! Settings tabs Browser, Compression and Appearance, and General's start, network and terminal sections
//! (spec 10, T4-T7, T10). Every control writes the `Settings` global at once (R2); the dialog re-renders from it.

use crate::app::actions::choose_key_preset;
use crate::app::keymap::KeymapProblems;
use crate::app::settings_model::{
    Accent, DEFAULT_TERMINAL_FONT_SIZE, Destination, FolderClick, KeyPreset, MAX_TERMINAL_FONT_SIZE, MIN_TERMINAL_FONT_SIZE, RecentChanges,
    Settings, StartMode, Theme, UiSize, app_display_name,
};
use crate::terminal_view::app_terminal_font;
use crate::ui::browser::icon;
use crate::ui::browser::recent_changes::window_words;
use crate::ui::fileops::{Segment, segmented};
use crate::ui::shell::dialog_chrome::section_heading;
use crate::ui::shell::theme::{self, Palette, palette};
use gpui_kit::base::TestTextExt as _;
use gpui_kit::component::button::Button;
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::notification::Notification;
use gpui_kit::component::switch::Switch;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{Disableable as _, Icon, Sizable as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::path::{Path, PathBuf};
use wayfold_core::fs::{SizeBase, format_size_with};
use wayfold_core::ops::Verify;

const START_MODES: [Segment<StartMode>; 3] = [
    ("settings-start-session", "Last session", StartMode::LastSession),
    ("settings-start-home", "Home folder", StartMode::Home),
    ("settings-start-folder", "A folder", StartMode::Folder),
];
const FOLDER_CLICKS: [Segment<FolderClick>; 2] = [
    ("settings-folder-tab", "Open in New Tab", FolderClick::NewTab),
    ("settings-folder-window", "Open in New Window", FolderClick::NewWindow),
];
const SIZE_BASES: [Segment<SizeBase>; 2] =
    [("settings-size-decimal", "1000: KB, MB, GB", SizeBase::Decimal), ("settings-size-binary", "1024: KiB, MiB, GiB", SizeBase::Binary)];
const VERIFY_MODES: [Segment<Verify>; 3] = [
    ("settings-verify-off", "Off", Verify::Off),
    ("settings-verify-size", "Size", Verify::Size),
    ("settings-verify-checksum", "Checksum", Verify::Checksum),
];
const RECENT_CHANGES: [Segment<RecentChanges>; 6] = [
    ("settings-recent-off", "Off", RecentChanges::Off),
    ("settings-recent-5", "5 min", RecentChanges::Min5),
    ("settings-recent-15", "15 min", RecentChanges::Min15),
    ("settings-recent-60", "1 h", RecentChanges::Min60),
    ("settings-recent-4h", "4 h", RecentChanges::Hour4),
    ("settings-recent-24h", "24 h", RecentChanges::Hour24),
];
const KEY_PRESETS: [Segment<KeyPreset>; 2] =
    [("settings-keys-finder", "Finder", KeyPreset::Finder), ("settings-keys-commander", "Commander", KeyPreset::Commander)];
/// TH-03: the design guide's order, light and dark side by side in the three-column grid.
pub(crate) const THEMES: [Segment<Theme>; 6] = [
    ("settings-theme-glacier", "Glacier", Theme::Glacier),
    ("settings-theme-ink", "Ink", Theme::Ink),
    ("settings-theme-linen", "Linen", Theme::Linen),
    ("settings-theme-jade", "Jade", Theme::Jade),
    ("settings-theme-dusk", "Dusk", Theme::Dusk),
    ("settings-theme-graphite", "Graphite", Theme::Graphite),
];
const UI_SIZES: [Segment<UiSize>; 3] = [
    ("settings-ui-small", "Small", UiSize::Small),
    ("settings-ui-default", "Default", UiSize::Standard),
    ("settings-ui-large", "Large", UiSize::Large),
];
/// RD-03, TH-03: Theme default and System first, then the presets in the order of R2.
pub(crate) const ACCENTS: [Segment<Accent>; 11] = [
    ("settings-accent-default", "Theme default", Accent::ThemeDefault),
    ("settings-accent-system", "System", Accent::System),
    ("settings-accent-blue", "Blue", Accent::Blue),
    ("settings-accent-purple", "Purple", Accent::Purple),
    ("settings-accent-pink", "Pink", Accent::Pink),
    ("settings-accent-red", "Red", Accent::Red),
    ("settings-accent-orange", "Orange", Accent::Orange),
    ("settings-accent-yellow", "Yellow", Accent::Yellow),
    ("settings-accent-green", "Green", Accent::Green),
    ("settings-accent-graphite", "Graphite", Accent::Graphite),
    ("settings-accent-teal", "Teal", Accent::Teal),
];
const ARCHIVE_DESTINATIONS: [Segment<Destination>; 2] =
    [("settings-archive-same", "Same folder", Destination::SameFolder), ("settings-archive-ask", "Ask each time", Destination::Ask)];
const EXTRACT_DESTINATIONS: [Segment<Destination>; 2] =
    [("settings-extract-same", "Same folder", Destination::SameFolder), ("settings-extract-ask", "Ask each time", Destination::Ask)];
const SIZE_EXAMPLE_BYTES: u64 = 1_500_000;
pub(crate) const LABEL_TERMINAL_RESET: &str = "Reset terminal text size to 12 points";
pub(crate) const LABEL_START: &str = "When WayFold starts";
pub(crate) const START_FOLDER_MISSING: &str = "⚠ This folder does not exist. WayFold will open your home folder.";
pub(crate) const LABEL_FOLDER_CLICK: &str = "Right-click on a folder, extra menu item";
pub(crate) const LABEL_SIZE_BASE: &str = "File size units";
pub(crate) const LABEL_VERIFY: &str = "Check copies";
pub(crate) const LABEL_RECENT_CHANGES: &str = "Changed recently";
pub(crate) const LABEL_FOLDER_GROUPS: &str = "Group folders and files";
const GIT_HINT: &str =
    "Marks changed files with a letter (M, A, D, ?) in Git folders. Needs Git installed; other folders are never touched.";
pub(crate) const LABEL_THEME: &str = "Theme";
pub(crate) const LABEL_ACCENT: &str = "Highlight color";
pub(crate) const LABEL_UI_SIZE: &str = "Interface text size";
pub(crate) const LABEL_TERMINAL_FONT: &str = "Terminal font size";
pub(crate) const LABEL_RESET_APPEARANCE: &str = "Reset appearance";
pub(crate) const AUTOMATIC_SHELL: &str = "Automatic ($SHELL)";
pub(crate) const NO_APP: &str = "None";
pub(crate) const NOT_AN_APP: &str = "Choose an application (.app)";
pub(crate) const LABEL_KEYMAP: &str = "Keyboard shortcuts";
pub(crate) const LABEL_KEY_PRESET: &str = "Shortcut preset";
pub(crate) const COMMANDER_KEYS: &str =
    "F5 copies and F6 moves (to the other pane in split view, else Copy to…/Move to…), F7 makes a new folder, F8 moves to the Trash.";
const LABEL_ARCHIVE_DESTINATION: &str = "Where new archives go";
const LABEL_EXTRACT_DESTINATION: &str = "Where expanded archives go";

/// The live preview line under the size units (Design T1).
pub(crate) fn size_example(base: SizeBase) -> String {
    format!("1,500,000 bytes shows as {}", format_size_with(SIZE_EXAMPLE_BYTES, base))
}

pub(crate) fn label_accent(name: &str, selected: bool) -> String {
    choice_label(LABEL_ACCENT, name, selected)
}

pub(crate) fn label_theme(name: &str, selected: bool) -> String {
    choice_label(LABEL_THEME, name, selected)
}

fn choice_label(group: &str, name: &str, selected: bool) -> String {
    format!("{group} {name}{}", if selected { ", selected" } else { "" })
}

pub(crate) fn label_terminal_smaller(size: u8) -> String {
    let end = if size <= MIN_TERMINAL_FONT_SIZE { ", smallest" } else { "" };
    format!("Make terminal text smaller, now {size} points{end}")
}

pub(crate) fn label_terminal_larger(size: u8) -> String {
    let end = if size >= MAX_TERMINAL_FONT_SIZE { ", largest" } else { "" };
    format!("Make terminal text larger, now {size} points{end}")
}

/// A titled section with the section's icon beside the title.
pub(crate) fn section(title: &'static str, icon_name: &str, cx: &App) -> Div {
    section_with_icon(title, icon(icon_name).text_color(palette(cx).muted), cx)
}

pub(crate) fn section_with_icon(title: &'static str, icon: Icon, cx: &App) -> Div {
    // No card per section (TH-17 N18): heading and rows on the window's paper; `separated` draws the lines between.
    v_flex()
        .gap_3()
        .child(h_flex().gap_2().items_center().child(icon.size(rems(15. / theme::BASE_FONT_SIZE))).child(section_heading(title, cx)))
}

/// The `ix`th section of a list: a 1 pt separator and 16 pt above every one but the first, so no line sits right
/// above a dialog's footer (TH-17 F5).
pub(crate) fn separated(ix: usize, section: impl IntoElement, cx: &App) -> Div {
    div().when(ix > 0, |d| d.pt_4().border_t_1().border_color(palette(cx).line)).child(section)
}

/// Names a button group for screen readers; the visible section title is not tied to it.
pub(super) fn group(label: &'static str, buttons: impl IntoElement) -> Stateful<Div> {
    h_flex().id(label).role(Role::Group).aria_label(label).child(buttons)
}

pub(crate) fn hint(text: impl Into<SharedString>, cx: &App) -> Div {
    div().text_sm().text_color(palette(cx).muted).child(text.into())
}

/// General tab, first section (spec 10, R5). The folder row shows only for "A folder"; `missing` is
/// the answer of the last folder check, made by the dialog whenever the text changes.
pub(crate) fn start_section(input: &Entity<InputState>, missing: bool, cx: &App) -> impl IntoElement {
    let mode = cx.global::<Settings>().start;
    let modes = segmented("settings-start", &START_MODES, mode, |_| false, |m, _, cx| Settings::update(cx, |s| s.start = *m));
    let input = input.clone();
    section(LABEL_START, "power", cx).child(group(LABEL_START, modes)).when(mode == StartMode::Folder, |d| {
        d.child(
            h_flex()
                .gap_2()
                .child(div().text_sm().child("Folder"))
                .child(div().flex_1().child(Input::new(&input).aria_label("Start folder")))
                .child(
                    Button::new("settings-start-choose")
                        .label("Choose…")
                        .accessibility_label("Choose the start folder")
                        .on_click(move |_, window, cx| choose_folder(input.clone(), window, cx)),
                ),
        )
        .when(missing, |d| d.child(div().text_sm().text_color(palette(cx).warning).child(START_FOLDER_MISSING)))
    })
}

/// Puts the folder picked in the system folder picker into `input`.
fn choose_folder(input: Entity<InputState>, window: &mut Window, cx: &mut App) {
    let picked = cx.prompt_for_paths(PathPromptOptions { files: false, directories: true, multiple: false, prompt: None });
    window
        .spawn(cx, async move |cx| {
            let Ok(Ok(Some(paths))) = picked.await else { return };
            let Some(dir) = paths.into_iter().next() else { return };
            let _ = input.update_in(cx, |i, window, cx| i.set_value(dir.display().to_string(), window, cx));
        })
        .detach();
}

pub(crate) fn browser_tab(cx: &App) -> Vec<AnyElement> {
    let settings = cx.global::<Settings>();
    let folder_click = segmented(
        "settings-folder-click",
        &FOLDER_CLICKS,
        settings.folder_click,
        |_| false,
        |click, _, cx| Settings::update(cx, |s| s.folder_click = *click),
    );
    let size_base = segmented(
        "settings-size-base",
        &SIZE_BASES,
        settings.size_base,
        |_| false,
        |base, _, cx| Settings::update(cx, |s| s.size_base = *base),
    );
    let verify = segmented(
        "settings-verify",
        &VERIFY_MODES,
        settings.transfer_verify,
        |_| false,
        |verify, _, cx| Settings::update(cx, |s| s.transfer_verify = *verify),
    );
    let recent = segmented(
        "settings-recent-changes",
        &RECENT_CHANGES,
        settings.recent_changes,
        |_| false,
        |recent, _, cx| Settings::update(cx, |s| s.recent_changes = *recent),
    );
    vec![
        section("Right-click on a folder", "mouse-pointer-click", cx)
            .child(h_flex().gap_2().child(div().text_sm().child("Extra menu item:")).child(group(LABEL_FOLDER_CLICK, folder_click)))
            .child(hint("\"Open\" still opens the folder in the same tab.", cx))
            .into_any_element(),
        section("File size units", "ruler", cx)
            .child(group(LABEL_SIZE_BASE, size_base))
            .child(hint(size_example(settings.size_base), cx))
            .into_any_element(),
        section("Scroll bars", "move-vertical", cx)
            .child(
                Checkbox::new("settings-scrollbars")
                    .label("Show scroll bars")
                    .checked(settings.show_scrollbars)
                    .on_click(|checked, _, cx| Settings::update(cx, |s| s.show_scrollbars = *checked)),
            )
            .into_any_element(),
        section("Folders and files", "folder", cx)
            .child(
                Checkbox::new("settings-folder-groups")
                    .label(LABEL_FOLDER_GROUPS)
                    .checked(settings.group_folders)
                    .on_click(|checked, _, cx| Settings::update(cx, |s| s.group_folders = *checked)),
            )
            .child(hint("Folders and files get headings that fold away. Not with Group by Kind or with Folders First off.", cx))
            .into_any_element(),
        section(LABEL_RECENT_CHANGES, "clock", cx)
            .child(group(LABEL_RECENT_CHANGES, recent))
            .child(hint(
                match settings.recent_changes.minutes() {
                    None => "Recently changed items are not marked.".to_owned(),
                    Some(minutes) => format!(
                        "Items changed in the last {} get a history icon and a highlighted time. Uses the modification time.",
                        window_words(minutes)
                    ),
                },
                cx,
            ))
            .into_any_element(),
        section("Git", "git-branch", cx)
            .child(
                Checkbox::new("settings-git-status")
                    .label("Show Git status")
                    .checked(settings.show_git_status)
                    .on_click(|checked, _, cx| Settings::update(cx, |s| s.show_git_status = *checked)),
            )
            .child(hint(GIT_HINT, cx).test_text(GIT_HINT))
            .into_any_element(),
        section("Copy and move", "copy-check", cx)
            .child(h_flex().gap_2().child(div().text_sm().child(format!("{LABEL_VERIFY}:"))).child(group(LABEL_VERIFY, verify)))
            .child(hint(
                match settings.transfer_verify {
                    Verify::Off => "Copies are not checked after they are written.",
                    Verify::Size => "Each copied file must have the size of the original. A move deletes the original only then.",
                    Verify::Checksum => "Each copied file is read again and must match the original byte for byte. Slower; a move deletes the original only then.",
                },
                cx,
            ))
            .into_any_element(),
    ]
}

/// General tab: Finder or Commander keys (FW-26); a change applies at once.
pub(crate) fn key_preset_section(cx: &App) -> impl IntoElement {
    let preset = cx.global::<Settings>().key_preset;
    let text = match preset {
        KeyPreset::Finder => "The keys of the macOS Finder.",
        KeyPreset::Commander => COMMANDER_KEYS,
    };
    let section = section(LABEL_KEY_PRESET, "keyboard", cx).child(key_preset_control(cx)).child(hint(text, cx));
    section.when(preset == KeyPreset::Commander, |s| s.child(hint(FN_KEYS_HINT, cx))).child(
        Checkbox::new("settings-key-hints")
            .label("Show shortcut hints while holding ⌘")
            .checked(cx.global::<Settings>().key_hints)
            .on_click(|checked, _, cx| Settings::update(cx, |s| s.key_hints = *checked)),
    )
}

/// Finder / Commander keys; shared by Settings and the welcome sheet.
pub(crate) fn key_preset_control(cx: &App) -> impl IntoElement {
    let preset = cx.global::<Settings>().key_preset;
    group(LABEL_KEY_PRESET, segmented("settings-key-preset", &KEY_PRESETS, preset, |_| false, |p, _, cx| choose_key_preset(*p, cx)))
}

const FN_KEYS_HINT: &str = "On a Mac keyboard F5–F8 may need the Fn key, or turn on \"Use F1, F2, etc. keys as standard function keys\" in System Settings > Keyboard.";

/// General tab: what `keymap.json` held that could not be applied (FW-25); nothing when all of it applied.
pub(crate) fn keymap_notice(cx: &App) -> Option<AnyElement> {
    let problems = &cx.try_global::<KeymapProblems>()?.0;
    if problems.is_empty() {
        return None;
    }
    let warning = palette(cx).warning;
    let lines = problems.iter().map(|p| div().text_sm().text_color(warning).child(p.clone()));
    Some(section_with_icon(LABEL_KEYMAP, icon("triangle-alert").text_color(warning), cx).children(lines).into_any_element())
}

/// General tab: what the sidebar shows (spec 10 R7, T18).
pub(crate) fn sidebar_section(cx: &App) -> impl IntoElement {
    let settings = cx.global::<Settings>();
    section("Sidebar", "panel-left", cx)
        .child(
            Checkbox::new("settings-recent-folders")
                .label("Show recent folders in the sidebar")
                .checked(settings.show_recent_folders)
                .on_click(|checked, _, cx| Settings::update(cx, |s| s.show_recent_folders = *checked)),
        )
        .child(
            Checkbox::new("settings-network-devices")
                .label("Show network devices in the sidebar")
                .checked(settings.show_network_devices)
                .on_click(|checked, _, cx| Settings::update(cx, |s| s.show_network_devices = *checked)),
        )
        .child(hint("Finds Macs, NAS and other servers on your network.", cx))
        .child(
            h_flex().child(
                Button::new("settings-folder-history-clear")
                    .label("Clear Folder History")
                    .accessibility_label("Clear the folder history of Go to folder")
                    .on_click(|_, _, cx| crate::ui::browser::folder_history::clear(cx)),
            ),
        )
        .child(hint("Forgets the folders \"Go to folder\" in the command palette offers.", cx))
}

/// General tab, last section (spec 10 R8): the same opt-in as the palette command and the terminal
/// header's "Turn on folder sync".
/// `shells`: the loaded `/etc/shells` list, `None` while it loads.
pub(crate) fn terminal_section(shells: Option<&[PathBuf]>, cx: &App) -> impl IntoElement {
    let settings = cx.global::<Settings>();
    section("Terminal", "square-terminal", cx)
        .child(folder_sync_checkbox(cx))
        .child(hint("The terminal follows the folder you browse.", cx))
        .child(
            Checkbox::new("settings-open-agent-folder")
                .label("Open the agent's folder in the browser")
                .checked(settings.open_agent_folder)
                .on_click(|checked, _, cx| Settings::update(cx, |s| s.open_agent_folder = *checked)),
        )
        .child(hint("When Claude Code or Codex starts in a terminal. Turn off to keep the browser where it is.", cx))
        .child(
            Checkbox::new("settings-track-agent-changes")
                .label("Track agent changes")
                .checked(settings.track_agent_changes)
                .on_click(|checked, _, cx| Settings::update(cx, |s| s.track_agent_changes = *checked)),
        )
        .child(hint("Notes which files change in the agent's folder while it works: time and folder only, never saved.", cx))
        .child(shell_row(shells, cx))
        .child(hint("Used by new terminal sessions.", cx))
}

/// The folder sync opt-in; shared by Settings and the welcome sheet.
pub(crate) fn folder_sync_checkbox(cx: &App) -> Checkbox {
    Checkbox::new("settings-shell-integration")
        .label("Folder sync (shell integration)")
        .checked(cx.global::<Settings>().shell_integration)
        .on_click(|checked, _, cx| Settings::update(cx, |s| s.shell_integration = *checked))
}

/// General tab (FDA-4): whether WayFold has Full Disk Access, as of the last check (opening the
/// dialog, showing General, window activation).
pub(crate) fn full_disk_access_section(cx: &App) -> impl IntoElement {
    let (pill, header_icon) = fda_status(cx);
    section_with_icon("Full Disk Access", header_icon, cx)
        .child(
            h_flex().gap_2().items_center().child(pill).child(
                Button::new("settings-fda-open")
                    .label("Open System Settings")
                    .accessibility_label("Open System Settings at Full Disk Access")
                    .on_click(|_, window, cx| {
                        if let Err(e) = wayfold_core::platform::open_full_disk_access_settings() {
                            window.push_notification(e.to_string(), cx);
                        }
                    }),
            ),
        )
        .child(hint("Needed for protected folders such as Desktop, Documents and Downloads. Reopen WayFold after granting.", cx))
}

/// The Full Disk Access state pill ("Granted" / "Not granted", as of the last check) and the matching
/// section icon; shared by Settings and the welcome sheet.
pub(crate) fn fda_status(cx: &App) -> (impl IntoElement + use<>, Icon) {
    let p = palette(cx);
    let (state, icon_name, header_color, color) = if crate::ui::fileops::fda::granted(cx) {
        ("Granted", "shield-check", p.muted, p.success)
    } else {
        ("Not granted", "shield-alert", p.warning, p.warning)
    };
    let pill = h_flex()
        .id("settings-fda-state")
        .gap_1()
        .items_center()
        .px_2()
        .rounded_full()
        .border_1()
        .border_color(color)
        .text_color(color)
        .text_sm()
        .aria_label(format!("Full Disk Access: {state}"))
        .child(icon(icon_name).small())
        .child(state)
        .test_support();
    (pill, icon(icon_name).text_color(header_color))
}

/// FW-09: the apps behind `Open in <Editor>` and `Open in <Terminal>`; "None" hides the command.
pub(crate) fn external_apps_section(cx: &App) -> impl IntoElement {
    let settings = cx.global::<Settings>();
    section("External apps", "blocks", cx)
        .child(app_row("editor", "Editor", settings.external_editor.as_deref(), |s, app| s.external_editor = app))
        .child(app_row("terminal", "Terminal app", settings.external_terminal.as_deref(), |s, app| s.external_terminal = app))
        .child(hint("Adds \"Open in …\" to the context menu and the command palette.", cx))
}

pub(crate) fn app_label(app: Option<&Path>) -> SharedString {
    app.map_or(NO_APP.into(), |app| app_display_name(app).into())
}

fn app_row(id: &'static str, title: &'static str, app: Option<&Path>, set: fn(&mut Settings, Option<PathBuf>)) -> impl IntoElement {
    let label = app_label(app);
    h_flex()
        .gap_2()
        .items_center()
        .child(div().text_sm().w(px(96.)).child(title))
        .child(div().text_sm().child(label.clone()))
        .child(
            Button::new(SharedString::from(format!("settings-{id}-choose")))
                .label("Choose…")
                .accessibility_label(format!("Choose the {title}, now {label}"))
                .on_click(move |_, window, cx| choose_app(set, window, cx)),
        )
        .child(
            Button::new(SharedString::from(format!("settings-{id}-clear")))
                .label("Clear")
                .accessibility_label(format!("Clear the {title}"))
                .disabled(app.is_none())
                .on_click(move |_, _, cx| Settings::update(cx, |s| set(s, None))),
        )
}

fn choose_app(set: fn(&mut Settings, Option<PathBuf>), window: &mut Window, cx: &mut App) {
    prompt_for_app("Choose App", window, cx, move |app, _, cx| Settings::update(cx, |s| set(s, Some(app))));
}

/// Hands the app bundle picked in the system file picker (it lists `.app` bundles as files) to
/// `picked`; anything else is refused with a notice.
pub(crate) fn prompt_for_app(
    prompt: &'static str,
    window: &mut Window,
    cx: &mut App,
    picked: impl FnOnce(PathBuf, &mut Window, &mut App) + 'static,
) {
    let options = PathPromptOptions { files: true, directories: false, multiple: false, prompt: Some(prompt.into()) };
    let paths = cx.prompt_for_paths(options);
    window
        .spawn(cx, async move |cx| {
            let Ok(Ok(Some(paths))) = paths.await else { return };
            let Some(app) = paths.into_iter().next() else { return };
            let _ = cx.update(|window, cx| {
                if app.extension().is_some_and(|ext| ext == "app") {
                    picked(app, window, cx);
                } else {
                    window.push_notification(Notification::error(NOT_AN_APP), cx);
                }
            });
        })
        .detach();
}

pub(crate) fn shell_label(shell: Option<&Path>) -> SharedString {
    shell.map_or(AUTOMATIC_SHELL.into(), |shell| shell.display().to_string().into())
}

/// The button text: a saved shell missing from the loaded list says the terminal uses Automatic.
pub(crate) fn chosen_shell_label(chosen: Option<&Path>, shells: Option<&[PathBuf]>) -> SharedString {
    match (chosen, shells) {
        (Some(chosen), Some(shells)) if !shells.iter().any(|shell| shell == chosen) => {
            format!("{} (not found, using Automatic)", chosen.display()).into()
        }
        _ => shell_label(chosen),
    }
}

/// The shell choice: "Automatic" plus the loaded shells of `/etc/shells` (only "Automatic" while
/// they load). No free-text path.
fn shell_row(shells: Option<&[PathBuf]>, cx: &App) -> impl IntoElement {
    let chosen = cx.global::<Settings>().terminal_shell.clone();
    let label = chosen_shell_label(chosen.as_deref(), shells);
    let listed = shells.unwrap_or_default().to_vec();
    let picker = Button::new("settings-terminal-shell")
        .outline()
        .label(label.clone())
        .accessibility_label(format!("Shell, now {label}"))
        .dropdown_menu(move |menu, _, _| {
            std::iter::once(None).chain(listed.iter().cloned().map(Some)).fold(menu, |menu, shell| {
                let item = PopupMenuItem::new(shell_label(shell.as_deref())).checked(shell == chosen);
                menu.item(item.on_click(move |_, _, cx| Settings::update(cx, |s| s.terminal_shell = shell.clone())))
            })
        });
    h_flex().gap_2().items_center().child(div().text_sm().child("Shell")).child(picker)
}

pub(crate) fn compression_tab(cx: &App) -> Vec<AnyElement> {
    let settings = cx.global::<Settings>();
    let (archive_to, extract_to) = (settings.archive_destination, settings.extract_destination);
    let archive = segmented(
        "settings-archive-destination",
        &ARCHIVE_DESTINATIONS,
        archive_to,
        |_| false,
        |d, _, cx| Settings::update(cx, |s| s.archive_destination = *d),
    );
    let extract = segmented(
        "settings-extract-destination",
        &EXTRACT_DESTINATIONS,
        extract_to,
        |_| false,
        |d, _, cx| Settings::update(cx, |s| s.extract_destination = *d),
    );
    vec![
        section("When compressing", "eye-off", cx)
            .child(
                Checkbox::new("settings-exclude-hidden")
                    .label("Skip hidden files and folders")
                    .checked(settings.exclude_hidden)
                    .on_click(|checked, _, cx| Settings::update(cx, |s| s.exclude_hidden = *checked)),
            )
            .child(hint(
                "Names that start with a dot, such as .git and .DS_Store, are left out of folders. Items you select yourself are always kept.",
                cx,
            ))
            .into_any_element(),
        section(LABEL_ARCHIVE_DESTINATION, "package", cx)
            .child(group(LABEL_ARCHIVE_DESTINATION, archive))
            .child(hint(
                match archive_to {
                    Destination::SameFolder => "The archive is saved in the folder you are viewing.",
                    Destination::Ask => "Each time, you choose the folder in the Create Archive window.",
                },
                cx,
            ))
            .into_any_element(),
        section(LABEL_EXTRACT_DESTINATION, "package-open", cx)
            .child(group(LABEL_EXTRACT_DESTINATION, extract))
            .child(hint(
                match extract_to {
                    Destination::SameFolder => "Contents go into a new folder named after the archive, in the folder you are viewing.",
                    Destination::Ask => "Each time, you choose the folder in the Extract Archive window.",
                },
                cx,
            ))
            .into_any_element(),
    ]
}

pub(crate) fn appearance_tab(background: AnyElement, background_busy: bool, cx: &App) -> Vec<AnyElement> {
    let settings = cx.global::<Settings>();
    let ui_size = segmented(
        "settings-ui-size",
        &UI_SIZES,
        settings.ui_size,
        |_| false,
        |size, _, cx| {
            Settings::update(cx, |s| s.ui_size = *size);
            theme::apply(cx);
        },
    );
    vec![
        section("Theme", "sun-moon", cx).child(theme_swatches(settings, cx)).into_any_element(),
        section(LABEL_ACCENT, "palette", cx)
            .child(accent_swatches(settings.accent, cx))
            .child(hint("Marks the selection, the active pane and focus. Light and dark keep their own shade.", cx))
            .into_any_element(),
        section("Look", "layout-list", cx)
            .child(appearance_switch("settings-compact-rows", "Compact rows", settings.compact_rows, |s, on| s.compact_rows = on))
            .child(hint("Shorter rows without thumbnails, so more files fit.", cx))
            .child(appearance_switch("settings-background-art", "Background artwork", settings.background_art, |s, on| {
                s.background_art = on
            }))
            .child(hint(
                "The artwork, or your own image, behind the window. Off, with Increase contrast or Reduce Transparency, the window is flat.",
                cx,
            ))
            .child(appearance_switch("settings-increase-contrast", "Increase contrast", settings.increase_contrast, |s, on| {
                s.increase_contrast = on
            }))
            .child(hint(
                "Opaque panels, stronger separators and secondary text in the primary color. Also on while macOS Increase Contrast is.",
                cx,
            ))
            .into_any_element(),
        background,
        section("Interface text size", "a-large-small", cx)
            .child(group(LABEL_UI_SIZE, ui_size))
            .child(hint("Changes names, menus and labels in every part of WayFold.", cx))
            .into_any_element(),
        terminal_font_section(settings.terminal_font_size(), cx).into_any_element(),
        h_flex()
            .justify_end()
            .child(
                Button::new("settings-reset-appearance")
                    .label(LABEL_RESET_APPEARANCE)
                    .icon(icon("undo-2"))
                    .disabled(background_busy)
                    .on_click(|_, _, cx| {
                        crate::ui::settings::background::remove_custom_background(cx);
                        Settings::update(cx, Settings::reset_appearance);
                        theme::apply(cx);
                    }),
            )
            .into_any_element(),
    ]
}

fn appearance_switch(id: &'static str, label: &'static str, on: bool, set: fn(&mut Settings, bool)) -> Switch {
    Switch::new(id).label(label).checked(on).on_click(move |checked, _, cx| {
        Settings::update(cx, |s| set(s, *checked));
        theme::apply(cx);
    })
}

/// The 2-pt accent ring a focused swatch wears.
fn focus_ring(style: StyleRefinement, color: Hsla) -> StyleRefinement {
    style.shadow(vec![BoxShadow { color, offset: point(px(0.), px(0.)), blur_radius: px(0.), spread_radius: px(2.), inset: false }])
}

/// TH-03: one swatch per theme with its name and a mini window in its own colors and the chosen highlight color.
fn theme_swatches(settings: &Settings, cx: &App) -> impl IntoElement {
    let p = palette(cx);
    let (active, contrast) = (settings.theme, theme::increase_contrast(cx));
    let accent = theme::resolve_accent(settings.accent, cx);
    base::RadioGroup::new("settings-theme").axis(Axis::Horizontal).aria_label(LABEL_THEME).grid().grid_cols(3).gap_2().children(
        THEMES.iter().enumerate().map(move |(ix, &(id, name, theme))| {
            let on = theme == active;
            let look = Palette::new(theme, accent, contrast);
            // shortcut: a mock-up in the theme's colors, not the artwork (six decoded 1600-px PNGs); TH-Q20.
            let preview = v_flex()
                .h(rems(34. / theme::BASE_FONT_SIZE))
                .p(px(6.))
                .gap(px(4.))
                .rounded(px(5.))
                .bg(look.paper)
                .child(
                    h_flex()
                        .gap(px(4.))
                        .items_center()
                        .child(div().size(px(7.)).rounded_full().bg(look.accent))
                        .child(div().h(px(4.)).w(relative(0.6)).rounded_full().bg(look.text.opacity(0.7))),
                )
                .child(div().h(px(4.)).w(relative(0.8)).rounded_full().bg(look.muted.opacity(0.5)));
            base::Radio::new(id)
                .checked(on)
                .set_position(ix + 1, THEMES.len())
                .accessibility_label(label_theme(name, on))
                .flex()
                .flex_col()
                .gap(px(3.))
                .p(px(7.))
                .rounded_lg()
                .bg(look.canvas)
                .text_color(look.text)
                .text_xs()
                .border_2()
                .border_color(if on { p.text } else { transparent_black() })
                .cursor_pointer()
                .focus_visible(move |s| focus_ring(s, p.accent))
                .on_change(move |_, _, _, cx| {
                    Settings::update(cx, |s| s.choose_theme(theme));
                    theme::apply(cx);
                })
                .child(preview)
                .child(name)
        }),
    )
}

/// The name of a highlight color as its swatch's tooltip shows it.
fn accent_name(accent: Accent) -> &'static str {
    ACCENTS.iter().find(|&&(_, _, a)| a == accent).map_or("", |&(_, name, _)| name)
}

/// T-375: the light and dark shade a highlight swatch shows. System shows the macOS accent's; Theme default the
/// own accents of the current theme and the one `ToggleTheme` switches to.
fn swatch_shades(accent: Accent, cx: &App) -> (u32, u32) {
    match accent {
        Accent::ThemeDefault => {
            let settings = cx.global::<Settings>();
            let (current, other) = (settings.theme, settings.toggle_target());
            let (light, dark) = if current.is_light() { (current, other) } else { (other, current) };
            (theme::theme_accent_rgb(light), theme::theme_accent_rgb(dark))
        }
        accent => {
            let shades = theme::resolve_accent(accent, cx);
            (theme::accent_rgb(shades, false), theme::accent_rgb(shades, true))
        }
    }
}

/// RD-03: one round swatch per highlight color; the chosen one wears a 2-pt ring in the text color.
/// RD-20: the chosen color's name stands beside the row; System names the macOS color it follows.
fn accent_swatches(active: Accent, cx: &App) -> impl IntoElement {
    let p = palette(cx);
    let size = rems(22. / theme::BASE_FONT_SIZE);
    let chosen = SharedString::from(match active {
        Accent::System => format!("System ({})", accent_name(theme::resolve_accent(Accent::System, cx))),
        preset => accent_name(preset).to_owned(),
    });
    let swatches =
        base::RadioGroup::new("settings-accent").axis(Axis::Horizontal).aria_label(LABEL_ACCENT).flex().flex_wrap().gap_2().children(
            ACCENTS.iter().enumerate().map(|(ix, &(id, name, accent))| {
                let on = accent == active;
                let (light_rgb, dark_rgb) = swatch_shades(accent, cx);
                let half = |dark: bool| {
                    let rgb_hex = if dark { dark_rgb } else { light_rgb };
                    div()
                        .debug_selector(move || format!("{id}-{}-{rgb_hex:06x}", if dark { "dark" } else { "light" }))
                        .size_full()
                        .bg(rgb(rgb_hex))
                };
                let fill = h_flex().size_full().child(half(false).rounded_l_full()).child(half(true).rounded_r_full());
                base::Radio::new(id)
                    .checked(on)
                    .set_position(ix + 1, ACCENTS.len())
                    .accessibility_label(label_accent(name, on))
                    .tooltip(move |window, cx| Tooltip::new(name).build(window, cx))
                    .size(size)
                    .p(px(2.))
                    .rounded_full()
                    .border_2()
                    .border_color(if on { p.text } else { transparent_black() })
                    .cursor_pointer()
                    .focus_visible(move |s| focus_ring(s, p.accent))
                    .on_change(move |_, _, _, cx| {
                        Settings::update(cx, |s| s.accent = accent);
                        theme::apply(cx);
                    })
                    .child(fill)
            }),
        );
    h_flex().gap_3().items_center().child(swatches).child(
        div()
            .id("settings-accent-name")
            .test_support()
            .role(Role::Label)
            .aria_label(chosen.clone())
            .text_sm()
            .text_color(p.muted)
            .child(chosen),
    )
}

fn set_terminal_font_size(size: u8, cx: &mut App) {
    Settings::update(cx, |s| s.terminal_font_size = size.clamp(MIN_TERMINAL_FONT_SIZE, MAX_TERMINAL_FONT_SIZE));
}

fn terminal_font_section(size: u8, cx: &App) -> impl IntoElement {
    let p = palette(cx);
    let stepper = h_flex()
        .gap_2()
        .items_center()
        .child(
            Button::new("settings-terminal-smaller")
                .label("-")
                .accessibility_label(label_terminal_smaller(size))
                .disabled(size <= MIN_TERMINAL_FONT_SIZE)
                .on_click(move |_, _, cx| set_terminal_font_size(size - 1, cx)),
        )
        .child(div().text_sm().child(format!("{size} pt")))
        .child(
            Button::new("settings-terminal-larger")
                .label("+")
                .accessibility_label(label_terminal_larger(size))
                .disabled(size >= MAX_TERMINAL_FONT_SIZE)
                .on_click(move |_, _, cx| set_terminal_font_size(size + 1, cx)),
        )
        .when(size != DEFAULT_TERMINAL_FONT_SIZE, |d| {
            d.child(
                Button::new("settings-terminal-reset")
                    .label("Reset to 12")
                    .accessibility_label(LABEL_TERMINAL_RESET)
                    .on_click(|_, _, cx| set_terminal_font_size(DEFAULT_TERMINAL_FONT_SIZE, cx)),
            )
        });
    let sample = div()
        .px_2()
        .py_1()
        .rounded_md()
        .border_1()
        .border_color(p.line)
        .bg(p.control)
        .text_color(p.text)
        .font_family(app_terminal_font(cx).family)
        .text_size(px(f32::from(size)))
        .child("~/Projects $ ls");
    section("Terminal font size", "square-terminal", cx).child(group(LABEL_TERMINAL_FONT, stepper)).child(sample)
}
