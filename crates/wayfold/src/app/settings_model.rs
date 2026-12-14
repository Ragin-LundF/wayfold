//! App-wide settings (spec 10, R4): `settings.json`, held as a gpui Global that every window reads.

use gpui_kit::component::{WindowExt as _, notification::Notification};
use gpui_kit::{App, Global};
use serde::{Deserialize, Serialize};
use std::io;
use std::path::{Path, PathBuf};
#[cfg(test)]
use std::sync::atomic::{AtomicUsize, Ordering};
use wayfold_core::fs::{SizeBase, set_size_base};
use wayfold_core::ops::Verify;
use wayfold_core::{pool, store::storage};

const FILE: &str = "settings";
pub const DEFAULT_TERMINAL_FONT_SIZE: u8 = 12;
pub const MIN_TERMINAL_FONT_SIZE: u8 = 9;
pub const MAX_TERMINAL_FONT_SIZE: u8 = 24;
pub const SAVE_FAILED: &str = "Could not save settings";

/// Every field falls back to its default, so files from older or newer versions still load.
/// `remote = "Self"` keeps the derived code as inherent functions; the trait impls below wrap them
/// to migrate files from before TH-01.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(remote = "Self", default)]
pub struct Settings {
    /// TH-01: replaces `light_theme`; an unknown stored name means the default.
    #[serde(deserialize_with = "known_or_default")]
    pub theme: Theme,
    /// D6: the theme `ToggleTheme` switches to; ignored when it is in the same family as `theme`.
    #[serde(deserialize_with = "known_or_default")]
    pub other_theme: Theme,
    /// TH-Q10: 34 pt rows; off = 46 pt with thumbnails. Existing users keep compact rows.
    pub compact_rows: bool,
    pub background_art: bool,
    /// T-538: the user's own background, a downscaled copy in the data folder; `None` = the theme's artwork.
    pub custom_background: Option<PathBuf>,
    /// TH-17 N14: how much of the theme's base veils `custom_background`; an unknown stored value means 80 %.
    #[serde(deserialize_with = "known_or_default")]
    pub background_veil: BackgroundVeil,
    pub increase_contrast: bool,
    /// TH-Q9: Folders/Files group headings in the browser.
    pub group_folders: bool,
    /// TH-Q12: one mode for the whole app; an unknown stored name means Glide.
    #[serde(deserialize_with = "known_or_default")]
    pub mode: Mode,
    /// RD-02: the highlight color; an unknown stored name (a newer version may add one) means Blue.
    #[serde(deserialize_with = "known_or_default")]
    pub accent: Accent,
    /// T02 opt-in: shell integration scripts enable terminal follow modes.
    pub shell_integration: bool,
    pub start: StartMode,
    /// Typed or pasted path for `StartMode::Folder`; validated where it is used.
    pub start_folder: String,
    pub folder_click: FolderClick,
    pub size_base: SizeBase,
    pub exclude_hidden: bool,
    pub archive_destination: Destination,
    pub extract_destination: Destination,
    pub ui_size: UiSize,
    pub terminal_font_size: u8,
    /// Shell for new terminal sessions; `None` (or a shell that is gone): `$SHELL`, the account shell, `/bin/zsh`.
    pub terminal_shell: Option<PathBuf>,
    /// Spec 08 R4: the bound browser pane opens the folder of a coding agent that starts in a terminal.
    pub open_agent_folder: bool,
    /// NW-40: watch an active agent's folder and note which files change meanwhile (memory only).
    pub track_agent_changes: bool,
    /// FW-09: app bundle for `Open in <Editor>`; `None` hides the command.
    pub external_editor: Option<PathBuf>,
    /// FW-09: app bundle for `Open in <Terminal>`; `None` hides the command.
    pub external_terminal: Option<PathBuf>,
    pub show_network_devices: bool,
    pub show_recent_folders: bool,
    /// T-240: an always-visible vertical bar in browser views and the sidebar, the hint that more follows.
    pub show_scrollbars: bool,
    /// NW-08: git status letters in the list and columns views; off starts no `git status` at all.
    pub show_git_status: bool,
    /// NW-37: rows changed within this window get a history icon and a highlighted time (T364-Q2: 15 min, on).
    #[serde(deserialize_with = "known_or_default")]
    pub recent_changes: RecentChanges,
    /// FW-24: how new copies and moves check their targets; opt-in (FW-Q4).
    #[serde(deserialize_with = "known_or_default")]
    pub transfer_verify: Verify,
    /// Stored order of the sidebar sections; read it through [`Settings::sidebar_order`].
    #[serde(deserialize_with = "known_sections")]
    pub sidebar_order: Vec<SidebarSection>,
    #[serde(deserialize_with = "known_sections")]
    pub sidebar_collapsed: Vec<SidebarSection>,
    /// FW-26: extra keys over the defaults; a user `keymap.json` still wins.
    pub key_preset: KeyPreset,
    /// FW-11 key badges while ⌘ is held; opt-in (T-535).
    pub key_hints: bool,
    /// Unused since NW-72 (the welcome sheet replaced the preset question); kept so old files load.
    pub key_preset_asked: bool,
    /// T-369: the one-time tip about folder sync was shown (existing users get it too); it never shows again.
    pub sync_tip_shown: bool,
    /// NW-71: the welcome sheet was shown (on the first start); it never shows by itself again.
    pub welcome_shown: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            theme: Theme::Glacier,
            other_theme: Theme::Ink,
            compact_rows: false,
            background_art: true,
            custom_background: None,
            background_veil: BackgroundVeil::default(),
            increase_contrast: false,
            group_folders: true,
            mode: Mode::Glide,
            accent: Accent::ThemeDefault,
            shell_integration: false,
            start: StartMode::default(),
            start_folder: String::new(),
            folder_click: FolderClick::default(),
            size_base: SizeBase::default(),
            exclude_hidden: false,
            archive_destination: Destination::default(),
            extract_destination: Destination::default(),
            ui_size: UiSize::default(),
            terminal_font_size: DEFAULT_TERMINAL_FONT_SIZE,
            terminal_shell: None,
            open_agent_folder: true,
            track_agent_changes: true,
            external_editor: None,
            external_terminal: None,
            show_network_devices: true,
            show_recent_folders: true,
            show_scrollbars: true,
            show_git_status: true,
            recent_changes: RecentChanges::default(),
            transfer_verify: Verify::Off,
            sidebar_order: SidebarSection::ALL.to_vec(),
            sidebar_collapsed: Vec::new(),
            key_preset: KeyPreset::default(),
            key_hints: false,
            key_preset_asked: false,
            sync_tip_shown: false,
            welcome_shown: false,
        }
    }
}

impl Global for Settings {}

impl Serialize for Settings {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        Settings::serialize(self, serializer)
    }
}

impl<'de> Deserialize<'de> for Settings {
    /// A file from before TH-01 has no `theme`: the theme follows `light_theme` (D5; missing was dark) and rows
    /// stay compact (TH-Q10).
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = serde_json::Value::deserialize(deserializer)?;
        let legacy_light =
            value.get("theme").is_none().then(|| value.get("light_theme").and_then(serde_json::Value::as_bool).unwrap_or(false));
        let compact_rows_stored = value.get("compact_rows").is_some();
        let mut settings = Settings::deserialize(value).map_err(serde::de::Error::custom)?;
        if let Some(light) = legacy_light {
            settings.theme = Theme::family_default(light);
            settings.compact_rows |= !compact_rows_stored;
        }
        Ok(settings)
    }
}

/// The app-wide theme (TH-Q2). Light family: Glacier, Linen, Jade; dark family: Ink, Dusk, Graphite.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Theme {
    #[default]
    Glacier,
    Ink,
    Linen,
    Jade,
    Dusk,
    Graphite,
}

impl Theme {
    /// Every theme, so per-theme tests cover a new one.
    #[cfg(test)]
    pub const ALL: [Self; 6] = [Self::Glacier, Self::Ink, Self::Linen, Self::Jade, Self::Dusk, Self::Graphite];

    pub fn is_light(self) -> bool {
        matches!(self, Self::Glacier | Self::Linen | Self::Jade)
    }

    /// The default pair of D6: Glacier for light, Ink for dark.
    fn family_default(light: bool) -> Self {
        if light { Self::Glacier } else { Self::Ink }
    }
}

/// The window layout mode (R15): Glide browses, Frame compares, Stack collects.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    #[default]
    Glide,
    Frame,
    Stack,
}

/// How much of the theme's base lies over a custom background: 60, 80 or 90 %. Less shows more of the picture;
/// `theme::custom_veil` may still raise it so text stays readable.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BackgroundVeil {
    Light,
    #[default]
    Standard,
    Strong,
}

impl BackgroundVeil {
    pub fn percent(self) -> u8 {
        match self {
            Self::Light => 60,
            Self::Standard => 80,
            Self::Strong => 90,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StartMode {
    #[default]
    LastSession,
    Home,
    Folder,
}

/// The extra item of a folder's context menu.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FolderClick {
    #[default]
    NewTab,
    NewWindow,
}

/// Where new or expanded archives go.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Destination {
    #[default]
    SameFolder,
    Ask,
}

/// Interface text size; `theme::ui_scale` maps it. The stored names predate RD-23, which moved every step up.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UiSize {
    Small,
    #[default]
    Standard,
    Large,
}

/// The highlight color (RD-02): a preset, `System` to follow the macOS accent (RD-04), or the theme's own
/// (TH-01). The enum default is what an unknown stored name loads as; fresh installs use `ThemeDefault`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Accent {
    ThemeDefault,
    System,
    #[default]
    Blue,
    Purple,
    Pink,
    Red,
    Orange,
    Yellow,
    Green,
    Graphite,
    Teal,
}

/// NW-37: how long a change counts as recent; `Off` marks nothing.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecentChanges {
    Off,
    Min5,
    #[default]
    Min15,
    Min60,
    Hour4,
    Hour24,
}

impl RecentChanges {
    pub fn minutes(self) -> Option<u64> {
        match self {
            Self::Off => None,
            Self::Min5 => Some(5),
            Self::Min15 => Some(15),
            Self::Min60 => Some(60),
            Self::Hour4 => Some(4 * 60),
            Self::Hour24 => Some(24 * 60),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KeyPreset {
    /// Today's keys.
    #[default]
    Finder,
    /// F5 copies and F6 moves (to the other pane in split view, else Copy to…/Move to…), F7 makes a new
    /// folder, F8 moves to the Trash.
    Commander,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SidebarSection {
    Favorites,
    Cloud,
    Recent,
    Tags,
    Locations,
    Network,
}

impl SidebarSection {
    /// The default order.
    pub const ALL: [Self; 6] = [Self::Favorites, Self::Cloud, Self::Recent, Self::Tags, Self::Locations, Self::Network];

    pub fn name(self) -> &'static str {
        match self {
            Self::Favorites => "Favorites",
            Self::Cloud => "Cloud",
            Self::Recent => "Recent",
            Self::Tags => "Tags",
            Self::Locations => "Locations",
            Self::Network => "Network",
        }
    }
}

/// The name an app bundle shows in menus: "/Applications/Visual Studio Code.app" gives "Visual Studio Code".
pub fn app_display_name(app: &Path) -> String {
    app.file_stem().map_or_else(|| app.display().to_string(), |s| s.to_string_lossy().into_owned())
}

/// Drops section names this version does not know (a newer version may add some), and a value
/// that is not a list at all, instead of failing the whole file.
fn known_sections<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Vec<SidebarSection>, D::Error> {
    let serde_json::Value::Array(names) = serde_json::Value::deserialize(d)? else {
        return Ok(Vec::new());
    };
    Ok(names.into_iter().filter_map(|n| serde_json::from_value(n).ok()).collect())
}

/// An unknown value (a newer version may add one) means the default, instead of failing the whole file.
fn known_or_default<'de, D: serde::Deserializer<'de>, T: serde::de::DeserializeOwned + Default>(d: D) -> Result<T, D::Error> {
    Ok(serde_json::from_value(serde_json::Value::deserialize(d)?).unwrap_or_default())
}

/// The two settings that lived in `prefs.json` before `settings.json` existed.
#[derive(Default, Deserialize)]
struct LegacyPrefs {
    #[serde(default)]
    light_theme: Option<bool>,
    #[serde(default)]
    shell_integration: bool,
}

impl Settings {
    /// Reads `settings.json`; a broken file gives defaults (kept as `settings.broken.json`, which also stops a reseed). When it is missing, the theme and shell
    /// integration are seeded once from `prefs.json` and written at once: `prefs.json` drops those
    /// fields on its next save, so a second seeding would lose them. The second value is the result
    /// of that seed write (`Ok` when nothing had to be written): a failure is shown once a window exists.
    pub fn load() -> (Self, io::Result<()>) {
        // A backup of a broken file counts too: reseeding from prefs would bring back stale values.
        if stored() {
            let mut settings: Self = storage::load(FILE);
            // A deleted copy falls back to the theme's artwork; checked once here, never per frame.
            settings.custom_background = settings.custom_background.filter(|path| path.exists());
            return (settings, Ok(()));
        }
        let legacy: LegacyPrefs = storage::load("prefs");
        let theme = legacy.light_theme.map_or(Theme::default(), Theme::family_default);
        // A prefs.json with a theme comes from an existing user, whose rows stay compact (TH-Q10).
        let compact_rows = legacy.light_theme.is_some();
        let seeded = Self { theme, compact_rows, shell_integration: legacy.shell_integration, ..Self::default() };
        let saved = storage::save(FILE, &seeded);
        if let Err(e) = &saved {
            tracing::warn!("saving settings failed: {e}");
        }
        (seeded, saved)
    }

    /// The terminal font size within the stepper's range, also for a hand-edited file.
    pub fn terminal_font_size(&self) -> u8 {
        self.terminal_font_size.clamp(MIN_TERMINAL_FONT_SIZE, MAX_TERMINAL_FONT_SIZE)
    }

    /// The sidebar sections in display order: the stored order without duplicates. A section
    /// missing from it (e.g. one added after the order was saved) goes right after its
    /// predecessor in the default order (first when it has none). Missing sections are placed in
    /// default order, so the predecessor is always placed already.
    pub fn sidebar_order(&self) -> Vec<SidebarSection> {
        let mut order: Vec<SidebarSection> = Vec::with_capacity(SidebarSection::ALL.len());
        for section in &self.sidebar_order {
            if !order.contains(section) {
                order.push(*section);
            }
        }
        for (ix, section) in SidebarSection::ALL.iter().enumerate() {
            if order.contains(section) {
                continue;
            }
            let after_predecessor = ix.checked_sub(1).and_then(|p| order.iter().position(|s| *s == SidebarSection::ALL[p]));
            order.insert(after_predecessor.map_or(0, |p| p + 1), *section);
        }
        order
    }

    /// Puts `section` at the place of `onto`; the sections in between shift by one.
    pub fn move_sidebar_section(&mut self, section: SidebarSection, onto: SidebarSection) {
        let mut order = self.sidebar_order();
        let (Some(from), Some(to)) = (order.iter().position(|s| *s == section), order.iter().position(|s| *s == onto)) else {
            return;
        };
        order.remove(from);
        order.insert(to, section);
        self.sidebar_order = order;
    }

    /// D6: to the last theme used in the other family, else that family's default.
    pub fn toggle_theme(&mut self) {
        let next = self.toggle_target();
        self.other_theme = std::mem::replace(&mut self.theme, next);
    }

    /// A theme picked in Settings; leaving a family keeps the old theme as the toggle partner (D6).
    pub fn choose_theme(&mut self, theme: Theme) {
        if theme.is_light() != self.theme.is_light() {
            self.other_theme = self.theme;
        }
        self.theme = theme;
    }

    /// The theme `toggle_theme` switches to.
    pub fn toggle_target(&self) -> Theme {
        if self.other_theme.is_light() == self.theme.is_light() { Theme::family_default(!self.theme.is_light()) } else { self.other_theme }
    }

    /// D7: back to the fresh values of the appearance fields only; every other preference stays.
    pub fn reset_appearance(&mut self) {
        let fresh = Self::default();
        self.theme = fresh.theme;
        self.accent = fresh.accent;
        self.compact_rows = fresh.compact_rows;
        self.background_art = fresh.background_art;
        self.custom_background = fresh.custom_background;
        self.background_veil = fresh.background_veil;
        self.increase_contrast = fresh.increase_contrast;
        self.ui_size = fresh.ui_size;
        self.terminal_font_size = fresh.terminal_font_size;
    }

    pub fn is_collapsed(&self, section: SidebarSection) -> bool {
        self.sidebar_collapsed.contains(&section)
    }

    pub fn toggle_collapsed(&mut self, section: SidebarSection) {
        if self.is_collapsed(section) {
            self.sidebar_collapsed.retain(|s| *s != section);
        } else {
            self.sidebar_collapsed.push(section);
        }
    }

    /// Applies `change` for every window, redraws them and saves the result off the UI thread. A
    /// failed save keeps the new value for this run and shows [`SAVE_FAILED`].
    pub fn update(cx: &mut App, change: impl FnOnce(&mut Self)) {
        change(cx.global_mut::<Self>());
        // Size formatting in core reads this atomic; set here so it cannot drift from the global.
        set_size_base(cx.global::<Self>().size_base);
        cx.refresh_windows();
        let settings = cx.global::<Self>().clone();
        // Resolved on the caller: tests change the data dir between runs.
        let ticket = storage::ticket(&storage::data_dir(), FILE);
        let (done, saved) = async_channel::bounded(1);
        pool::local().execute(move || {
            let _ = done.send_blocking(storage::save_if_latest(&ticket, &settings));
        });
        cx.spawn(async move |cx| {
            if let Ok(Err(e)) = saved.recv().await {
                tracing::warn!("saving settings failed: {e}");
                cx.update(report_save_failure);
            }
        })
        .detach();
    }
}

/// Whether `settings.json` (or the backup of a broken one) exists, i.e. this is not the first start.
fn stored() -> bool {
    let dir = storage::data_dir();
    dir.join(format!("{FILE}.json")).exists() || dir.join(format!("{FILE}.broken.json")).exists()
}

/// Loads the settings at start, makes them the app global and applies theme, text size and size
/// units. The result is the seed write's (see [`Settings::load`]); report a failure with
/// [`report_save_failure`] once a window exists.
pub fn init(cx: &mut App) -> io::Result<()> {
    let existing_user = stored();
    let (mut settings, seed_saved) = Settings::load();
    // `key_preset_asked` is unused since NW-72; still seeded so a saved file keeps its value.
    settings.key_preset_asked |= existing_user;
    settings.welcome_shown |= existing_user;
    set_size_base(settings.size_base);
    cx.set_global(settings);
    crate::ui::shell::theme::apply(cx);
    seed_saved
}

/// How often [`report_save_failure`] ran; tests wait on it.
#[cfg(test)]
pub static SAVE_FAILURES_REPORTED: AtomicUsize = AtomicUsize::new(0);

/// Shows [`SAVE_FAILED`] in the active window (else the first one). One notice at a time: repeated
/// failures replace it instead of stacking up.
pub fn report_save_failure(cx: &mut App) {
    struct SaveFailed;
    #[cfg(test)]
    SAVE_FAILURES_REPORTED.fetch_add(1, Ordering::SeqCst);
    let Some(window) = cx.active_window().or_else(|| cx.windows().first().copied()) else { return };
    let _ = window.update(cx, |_, window, cx| window.push_notification(Notification::error(SAVE_FAILED).id::<SaveFailed>(), cx));
}
