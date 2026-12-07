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
use wayfold_core::{pool, storage};

const FILE: &str = "settings";
pub const DEFAULT_TERMINAL_FONT_SIZE: u8 = 12;
pub const MIN_TERMINAL_FONT_SIZE: u8 = 9;
pub const MAX_TERMINAL_FONT_SIZE: u8 = 24;
pub const SAVE_FAILED: &str = "Could not save settings";

/// Every field falls back to its default, so files from older or newer versions still load.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub light_theme: bool,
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
            light_theme: false,
            accent: Accent::default(),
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
            key_preset_asked: false,
            sync_tip_shown: false,
            welcome_shown: false,
        }
    }
}

impl Global for Settings {}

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

/// The highlight color (RD-02): a preset, or `System` to follow the macOS accent (RD-04).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Accent {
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
    light_theme: bool,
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
            return (storage::load(FILE), Ok(()));
        }
        let legacy: LegacyPrefs = storage::load("prefs");
        let seeded = Self { light_theme: legacy.light_theme, shell_integration: legacy.shell_integration, ..Self::default() };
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
    crate::ui::theme::apply(cx);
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
