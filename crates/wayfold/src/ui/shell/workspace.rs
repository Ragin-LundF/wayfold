//! The window's root view: owns workspace state, schedules worker jobs and handles actions.

use crate::app::actions::*;
use crate::app::listing::ListingCache;
use crate::app::settings_model::{Mode, Settings, StartMode};
use crate::app::state::*;
use crate::terminal_view::{StatusBadge, TerminalPanel, TerminalPanelEvent};
use crate::ui::agent::marks::AgentMarks;
use crate::ui::browser::icon_list::{IconList, TabScroll};
use crate::ui::shell::dialog_chrome;
use crate::ui::shell::theme;
use gpui_kit::Focusable as _;
use gpui_kit::component::WindowExt as _;
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::component::notification::Notification;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};
use wayfold_core::fs::{self as wfs, Entry, Mount};
use wayfold_core::path_text::{PathText, paths_text};
use wayfold_core::pool::{self, CancelToken};
use wayfold_core::store::storage::{self, paths_bytes};

/// Cancels the worker when the owning foreground task is dropped (navigation away).
pub struct CancelGuard(pub CancelToken);
impl Drop for CancelGuard {
    fn drop(&mut self) {
        self.0.cancel();
    }
}

/// One copy for all main windows (a gpui Global); each Workspace keeps a mirror in `prefs` (spec 10, R28).
#[derive(Serialize, Deserialize, Clone, PartialEq)]
pub struct Prefs {
    #[serde(with = "paths_bytes", default)]
    pub favorites: Vec<PathBuf>,
    #[serde(with = "paths_bytes", default)]
    pub recents: Vec<PathBuf>,
    #[serde(default)]
    pub folder_views: Vec<FolderPref>,
    /// N04: show file name extensions (default on) and which optional columns are hidden.
    #[serde(default = "yes")]
    pub show_extensions: bool,
    #[serde(default)]
    pub hidden_columns: Vec<String>,
    /// Optional columns the user turned on in the view options: they stay at any pane width (R14).
    #[serde(default)]
    pub chosen_columns: Vec<String>,
    /// Global: folders sort before files in every folder; overrides `Sort::folders_first` of tabs and folder prefs.
    #[serde(default = "yes")]
    pub folders_first: bool,
    /// Width of the side preview pane; dragged by its left edge.
    #[serde(default = "default_preview_width")]
    pub preview_width: f32,
    /// Pane sizes dragged by their handles (T-248); clamped to the window when used. The sidebar's is `None` until
    /// dragged: it follows the window then (TH-C1). Left out of the file then, so older versions use their default.
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "dragged_sidebar_width")]
    pub sidebar_width: Option<f32>,
    /// TH-20: the inspector's width in Frame once dragged there; until then it follows the window (D9). Left out
    /// of the file while `None`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frame_width: Option<f32>,
    /// The whole sidebar is hidden (RD-05); its width and sections are kept for when it shows again.
    #[serde(default)]
    pub sidebar_hidden: bool,
    /// The selection bar shows as a small pill with its summary only (RD-24).
    #[serde(default)]
    pub actions_bar_minimized: bool,
    #[serde(default = "default_terminal_height")]
    pub terminal_height: f32,
    #[serde(default = "default_queue_height")]
    pub queue_height: f32,
    /// Share of the browser area the first pane takes in Split view.
    #[serde(default = "default_split_ratio")]
    pub split_ratio: f32,
    /// Preview shows in a floating panel window instead of the side pane (T-233).
    #[serde(default)]
    pub preview_window: bool,
    /// Last panel window bounds in screen points: x, y, width, height.
    #[serde(default)]
    pub preview_window_bounds: Option<[f32; 4]>,
    /// Display the panel bounds belong to; the bounds are relative to it.
    #[serde(default)]
    pub preview_window_display: Option<u64>,
    /// The exact `NSFileViewer` bundle id before Wayfold became the default (`None`: unset); Settings
    /// restores it (spec 09, R7). Never Wayfold. Replaces `previous_folder_handler`, which is ignored.
    #[serde(default)]
    pub previous_file_viewer: Option<String>,
    /// List view column widths (Name, Size, Kind, Modified); adjustable by dragging (N02, FW-01).
    #[serde(default = "default_list_columns", deserialize_with = "list_columns_or_default")]
    pub list_columns: [f32; 4],
}

pub const LIST_COLUMN_MIN_W: f32 = 60.;
pub const LIST_COLUMN_MAX_W: f32 = 900.;

fn default_list_columns() -> [f32; 4] {
    [360., 90., 120., 160.]
}

/// A garbled value falls back to the defaults instead of discarding the whole prefs file.
fn list_columns_or_default<'de, D: serde::Deserializer<'de>>(d: D) -> Result<[f32; 4], D::Error> {
    let widths = serde_json::from_value::<[f32; 4]>(serde_json::Value::deserialize(d)?).ok();
    Ok(widths.map_or_else(default_list_columns, |w| w.map(|x| x.clamp(LIST_COLUMN_MIN_W, LIST_COLUMN_MAX_W))))
}

fn default_preview_width() -> f32 {
    theme::PREVIEW_W
}

/// Before TH-26 every prefs file stored the old 180 pt default, dragged or not: only another width counts as dragged.
/// A garbled value counts as not dragged instead of discarding the whole prefs file.
fn dragged_sidebar_width<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<f32>, D::Error> {
    const OLD_DEFAULT: f32 = 180.;
    let width = serde_json::from_value::<f32>(serde_json::Value::deserialize(d)?).ok();
    Ok(width.filter(|w| *w != OLD_DEFAULT))
}

fn default_terminal_height() -> f32 {
    theme::TERMINAL_H
}

fn default_queue_height() -> f32 {
    theme::QUEUE_H
}

fn default_split_ratio() -> f32 {
    crate::ui::shell::pane_resize::DEFAULT_SPLIT_RATIO
}

fn yes() -> bool {
    true
}

impl Global for Prefs {}

impl Prefs {
    fn push_recent(&mut self, path: PathBuf) {
        self.recents.retain(|p| p != &path);
        self.recents.insert(0, path);
        self.recents.truncate(MAX_RECENTS);
    }

    pub(crate) fn remember_folder_view(&mut self, pref: FolderPref) {
        self.folder_views.retain(|f| f.path != pref.path);
        self.folder_views.insert(0, pref);
        self.folder_views.truncate(MAX_FOLDER_PREFS);
    }
}

impl Default for Prefs {
    fn default() -> Self {
        Self {
            favorites: vec![],
            recents: vec![],
            folder_views: vec![],
            show_extensions: true,
            hidden_columns: vec![],
            chosen_columns: vec![],
            folders_first: true,
            preview_width: theme::PREVIEW_W,
            sidebar_width: None,
            frame_width: None,
            sidebar_hidden: false,
            actions_bar_minimized: false,
            terminal_height: theme::TERMINAL_H,
            queue_height: theme::QUEUE_H,
            split_ratio: crate::ui::shell::pane_resize::DEFAULT_SPLIT_RATIO,
            preview_window: false,
            preview_window_bounds: None,
            preview_window_display: None,
            previous_file_viewer: None,
            list_columns: default_list_columns(),
        }
    }
}

/// Per-folder view preference (N02).
#[derive(Serialize, Deserialize, Clone, PartialEq)]
pub struct FolderPref {
    #[serde(with = "wayfold_core::store::storage::path_bytes")]
    pub path: PathBuf,
    pub view: ViewMode,
    pub sort: Sort,
    /// FW-05: every subfolder's size is calculated in this folder.
    #[serde(default)]
    pub all_sizes: bool,
}

// Listing versions come from the `ListingCache` clock, so they are unique across folders.
/// The last part is the change log's version while the agent filter is on (NW-41).
type RowKey = (u64, u64, Sort, Filters, Option<u64>);
/// One folder's sorted/filtered row order, tagged with the key it was computed for and the walk
/// that last used it.
struct LevelRows {
    key: RowKey,
    walk: u64,
    ix: std::rc::Rc<Vec<usize>>,
}
/// Per tab: the name filter all its levels were computed with, and the row order of each folder
/// level it shows (the location and its expanded folders).
#[derive(Default)]
struct TabRows {
    filter: String,
    walk: u64,
    levels: HashMap<PathBuf, LevelRows>,
}
type RowCache = HashMap<TabId, TabRows>;

const MAX_RECENTS: usize = 12;
const MAX_FOLDER_PREFS: usize = 500;
/// "Open in New Window" on more folders than this asks first.
const MAX_WINDOWS_UNASKED: usize = 10;
/// Listing cache bound (entries across all cached folders).
const CACHE_ENTRIES: usize = 300_000;
/// How long a status message stays: long enough to read an error naming a path.
pub(crate) const STATUS_FOR: Duration = Duration::from_secs(8);

pub struct Workspace {
    pub panes: Vec<Pane>,
    pub active_pane: usize,
    pub filters: Filters,
    pub cache: ListingCache,
    loads: HashMap<PathBuf, Task<()>>,
    pub pane_focus: Vec<FocusHandle>,
    /// The active pane's selection bar (RD-14), to see when its focused button goes away with it.
    pub(crate) selection_bar_focus: FocusHandle,
    /// The minimized selection bar (RD-24), for the same reason.
    pub(crate) selection_pill_focus: FocusHandle,
    /// Each pane slot's Overview (RD-19), to see when its focused card goes away with it.
    pub(crate) overview_focus: [FocusHandle; 2],
    pub scroll: HashMap<TabId, UniformListScrollHandle>,
    /// T-544: the icon view's own scroll list per tab; its lines have different heights.
    pub(crate) icon_lists: HashMap<TabId, std::rc::Rc<IconList>>,
    /// T-377: per tab, the folder its `scroll` offset belongs to, to notice when it shows another one.
    pub(crate) scroll_shown: HashMap<TabId, PathBuf>,
    /// T-377: tabs whose cursor row is to be scrolled into view once it is listed (after showing
    /// another folder, or a reveal), and how: centred after a location change (SM-01), else nearest.
    /// A cell, as the Columns view resolves it while drawing.
    pub(crate) scroll_reveal: std::cell::RefCell<HashMap<TabId, ScrollStrategy>>,
    /// The file row height the lists were last laid out with (TH-09): a change keeps each cursor row in view.
    file_row_h: f32,
    /// TH-10: `Settings::group_folders`, mirrored so row lookups need no `App`.
    pub(crate) group_folders: bool,
    /// TH-19: `Settings::mode`, mirrored for the layout, which has no `App`.
    pub(crate) mode: Mode,
    /// TH-20: Frame's reference in this window; never saved (D9).
    pub(crate) pin: Option<crate::ui::preview::pin::Pin>,
    /// TH-21: the wipe slider's divider, which takes the arrow keys.
    pub(crate) wipe_focus: FocusHandle,
    /// The slider hid for a moment with Slide still on (its next image not decoded yet) and gave its focus to the list.
    wipe_focus_parked: bool,
    /// TH-21: the glow behind Frame's stage, for the staged image.
    pub(crate) backdrop: Option<crate::ui::preview::frame_backdrop::Backdrop>,
    /// Columns view: the current folder's column handle per tab, from the last render (keyboard scrolling).
    pub(crate) column_scroll: std::cell::RefCell<HashMap<TabId, (PathBuf, UniformListScrollHandle)>>,
    pub path_input: Entity<InputState>,
    pub path_list: Entity<gpui_kit::component::list::ListState<crate::ui::browser::path_complete::PathCompletion>>,
    pub path_editing: bool,
    /// Mirror of the `Prefs` Global. Change it only through `update_prefs` (or `update_prefs_soon`),
    /// which share the change with every window; a direct write is lost at the next Global update.
    pub prefs: Prefs,
    pub volumes: Vec<Mount>,
    /// The shown free space of the whole mount table at the last poll, to redraw the footers when one changes.
    pub(crate) mount_free: Vec<Option<String>>,
    /// iCloud Drive and File Provider folders for the CLOUD section, refreshed with the volumes.
    pub clouds: Vec<wfs::cloud::CloudDrive>,
    pub tag_filter: Option<String>,
    /// Standard tags as (English key, Finder's localized tag), resolved once at start (D-3).
    pub standard_tags: Vec<(&'static str, wfs::tags::Tag)>,
    pub preview_open: bool,
    /// The floating preview panel while it is open (`prefs.preview_window` mode).
    pub preview_window: Option<AnyWindowHandle>,
    /// The panel window was asked for and is not open yet.
    pub(crate) preview_window_opening: bool,
    /// This workspace's own window; the panel hands the keyboard back to it.
    pub main_window: AnyWindowHandle,
    /// Debounced prefs save while the side pane is dragged or the panel moves.
    pub(crate) pending_save: Option<Task<()>>,
    /// A shelf Copy/Move or Stack review is being planned: a second click must not start another.
    pub(crate) shelf_planning: bool,
    /// A secondary window (`Start::Folder`) does not write `session.json`; prefs are shared and saved by every window.
    secondary: bool,
    /// The "Close this window?" alert is showing.
    close_alert_open: bool,
    /// The saved workspace last saved or switched to in this window: the title bar's switcher label (RD-Q7). Not persisted.
    pub(crate) current_workspace: Option<String>,
    pub terminal_open: bool,
    pub queue_open: bool,
    pub terminal: Option<Entity<TerminalPanel>>,
    /// The terminal's most urgent agent state: the activity card's agent row and, while the panel is hidden, the Terminal key's hint.
    pub(crate) terminal_badge: Option<StatusBadge>,
    type_buffer: (String, Instant),
    pub status: Option<SharedString>,
    /// The status text that carries the "Grant Full Disk Access…" button (FDA-2); any other status hides it.
    pub(crate) status_fda: Option<SharedString>,
    /// The status text that carries "Retry as administrator…", with the operations it retries.
    pub(crate) status_admin: Option<(SharedString, Vec<wayfold_core::platform::admin::AdminOp>)>,
    /// The status text the running clear timer was started for; a new text restarts the timer.
    status_timed: Option<SharedString>,
    status_clear: Option<Task<()>>,
    pub(crate) watched: HashSet<PathBuf>,
    /// NW-02: git HEAD of each shown folder (`None` outside a repository), for the pane footer.
    pub(crate) git: HashMap<PathBuf, Option<wayfold_core::git::Head>>,
    /// NW-07: git status badges of the visible folders.
    pub(crate) git_status: crate::ui::browser::git_status::GitStatusCache,
    pub(crate) folder_watch: crate::ui::browser::folder_watch::FolderWatch,
    /// NW-39/40: agent windows, their watchers and the changes logged while agents worked.
    pub(crate) agent_watch: crate::ui::agent::watch::AgentWatch,
    pub(crate) expand_all: crate::ui::browser::expand_all::ExpandAll,
    pub home: PathBuf,
    pub clipboard: Option<crate::ui::browser::clipboard::FileClipboard>,
    pub transfers: Vec<crate::ui::fileops::transfers::TransferView>,
    pub transfer_tasks: Vec<Task<()>>,
    /// Pending "just finished" timers; the activity card keeps its transfers while any is running.
    pub transfer_lingers: u32,
    pub undo_stack: Vec<wayfold_core::ops::UndoAction>,
    pub folder_sizes: HashMap<PathBuf, crate::ui::fileops::SizeState>,
    pub size_tasks: Vec<Task<()>>,
    /// FW-05 "Calculate all sizes" jobs of the active folder; dropping it cancels them.
    pub(crate) all_sizes: Option<crate::ui::browser::all_sizes::AllSizes>,
    pub preview: crate::ui::preview::PreviewState,
    /// TH-09: thumbnails of the image files in the visible rows (asked for while rows render).
    pub(crate) thumbs: std::cell::RefCell<crate::ui::browser::thumbnails::Thumbnails>,
    /// TH-24: Stack's folder pockets (counts and pictures), read while they render.
    pub(crate) pockets: std::cell::RefCell<crate::ui::browser::pockets::Pockets>,
    pub search: crate::ui::browser::search::SearchState,
    /// RD-19: the Overview page's data while a pane shows it.
    pub(crate) overview: crate::ui::tools::overview::OverviewState,
    pub(crate) discovery: crate::ui::remote::network::Discovery,
    /// Tabs whose location is being resolved (`resolve_visible_tabs`).
    pub(crate) resolving: HashSet<TabId>,
    /// Sorted/filtered row order per tab; recomputed only when its key changes (100k rows).
    row_cache: std::cell::RefCell<RowCache>,
    /// Tiles per line from each tab's last icons layout: split panes can differ in width.
    pub(crate) icons_per_row: std::cell::RefCell<HashMap<TabId, usize>>,
    /// FW-12: where the keyboard opens the context menu, from the last frame.
    pub(crate) menu_anchors: std::rc::Rc<std::cell::RefCell<crate::ui::shell::keyboard_menu::MenuAnchors>>,
    /// RD-17: the selection bar's Share button, from the last frame; the share picker opens beside it.
    pub(crate) share_anchor: std::rc::Rc<std::cell::Cell<Option<Bounds<Pixels>>>>,
    /// FW-11: ⌘ has been held long enough to show key badges on the buttons.
    pub(crate) key_badges: bool,
    pub(crate) key_badge_timer: Option<Task<()>>,
    /// NW-37: when the shown rows were last checked for "changed recently" marks that came or went.
    pub(crate) recent_checked: std::time::SystemTime,
    _tasks: Vec<Task<()>>,
    pub(crate) _subscriptions: Vec<Subscription>,
    /// TH-25: the disk usage view of the last scan, kept while the browser shows so reopening it shows the
    /// same scan; `disk_usage_shown` puts it in place of the panes and the preview.
    pub(crate) disk_usage: Option<Entity<crate::ui::tools::diskusage::DiskUsageView>>,
    pub(crate) disk_usage_shown: bool,
    /// The view of the last tool or batch-rename dialog, so tests reach the view the action opened.
    #[cfg(test)]
    pub(crate) dialog_view: Option<AnyWeakView>,
}

/// Paths of a tab's tree rows ignoring its name filter (a filtered-out row keeps its selection and
/// expansion), plus the tree folders whose listing is missing or still loading, so nothing sure is
/// known below them.
fn shown_paths<'a>(cache: &'a ListingCache, filters: Filters, tab: &Tab) -> (HashSet<&'a Path>, Vec<PathBuf>) {
    let (mut present, mut unknown) = (HashSet::new(), vec![]);
    let tree = tab.view == ViewMode::List;
    let mut stack = vec![tab.location.clone()];
    while let Some(dir) = stack.pop() {
        let Some(l) = cache.get(&dir) else {
            unknown.push(dir);
            continue;
        };
        // A listing still loading may not have all its entries yet.
        if l.loading {
            unknown.push(dir.clone());
        }
        for e in l.entries.iter().filter(|e| filters.allows(e)) {
            present.insert(e.path.as_path());
            if tree && e.is_dir() && tab.expanded.contains(&e.path) {
                stack.push(e.path.clone());
            }
        }
    }
    (present, unknown)
}

/// Where a main window starts (spec 10, R28).
pub enum Start {
    /// The primary window: honours the start setting (R5), loads prefs and saves the session.
    Restore,
    /// A secondary window: one tab at the folder; it does not save the session.
    Folder(PathBuf),
}

/// The folder Settings asks to start in (spec 10, R5); `None` restores the last session. A folder
/// that is gone falls back to home.
fn start_folder(settings: &Settings, home: &Path) -> Option<PathBuf> {
    match settings.start {
        StartMode::LastSession => None,
        StartMode::Home => Some(home.to_path_buf()),
        StartMode::Folder => {
            let dir = resolve_input(&settings.start_folder, home, home);
            Some(if dir.is_dir() { dir } else { home.to_path_buf() })
        }
    }
}

/// `prefs.json`; without saved favorites the sidebar starts with home and its usual folders.
fn load_prefs(home: &Path) -> Prefs {
    let prefs: Prefs = storage::load("prefs");
    if !prefs.favorites.is_empty() {
        return prefs;
    }
    let favorites = ["", "Desktop", "Documents", "Downloads"].iter().map(|s| home.join(s)).filter(|p| p.is_dir()).collect();
    Prefs { favorites, ..prefs }
}

/// One pane with one tab at `dir`, in the view and sort saved for that folder.
fn start_pane(dir: PathBuf, prefs: &Prefs) -> Pane {
    let pref = prefs.folder_views.iter().find(|f| f.path == dir).cloned();
    let mut pane = Pane::new(dir);
    if let Some(pref) = pref {
        pane.tabs[0].view = pref.view;
        pane.tabs[0].sort = pref.sort;
    }
    pane
}

/// Writes the session (if any), then the prefs, in one job: tests use the prefs save as the
/// probe. The data dir and save tickets are taken now, so a later save always wins.
pub(crate) fn save_job(prefs: &Prefs, session: Option<Session>) -> impl FnOnce() + Send + 'static {
    let prefs = serde_json::to_value(prefs).ok();
    let dir = storage::data_dir();
    let session = session.map(|s| (storage::ticket(&dir, "session"), s));
    let prefs_ticket = storage::ticket(&dir, "prefs");
    move || {
        if let Some((ticket, session)) = session
            && let Err(e) = storage::save_if_latest(&ticket, &session)
        {
            tracing::warn!("saving session failed: {e}");
        }
        if let Some(p) = prefs
            && let Err(e) = storage::save_if_latest(&prefs_ticket, &p)
        {
            tracing::warn!("saving prefs failed: {e}");
        }
    }
}

impl Workspace {
    pub fn new(start: Start, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| "/".into());
        // The Global stays the newest prefs while the app runs, even with no window open.
        if !cx.has_global::<Prefs>() {
            cx.set_global(load_prefs(&home));
        }
        let prefs = cx.global::<Prefs>().clone();
        // Session saving goes on in every start mode; only "Reopen last session" reads its tabs back.
        let session: Session = storage::load("session");
        let secondary = matches!(start, Start::Folder(_));
        let dir = match start {
            Start::Restore => start_folder(cx.global::<Settings>(), &home),
            Start::Folder(dir) => Some(dir),
        };
        let (panes, active_pane) = match dir {
            Some(dir) => (vec![start_pane(dir, &prefs)], 0),
            None => restore_panes(&session, &home),
        };

        let path_input = cx.new(|cx| InputState::new(window, cx).placeholder("Go to folder (~, /, relative)"));
        let path_list = {
            let d = crate::ui::browser::path_complete::PathCompletion::new(path_input.clone(), home.clone());
            cx.new(|cx| gpui_kit::component::list::ListState::new(d, window, cx))
        };
        let mut subs = vec![cx.subscribe_in(&path_input, window, Self::on_path_input)];

        let watch_task = Self::start_watcher(cx);
        let agent_watch = crate::ui::agent::watch::AgentWatch::new(cx);
        let mut this = Self {
            pane_focus: panes.iter().map(|_| cx.focus_handle()).collect(),
            selection_bar_focus: cx.focus_handle(),
            selection_pill_focus: cx.focus_handle(),
            overview_focus: [cx.focus_handle(), cx.focus_handle()],
            panes,
            active_pane,
            filters: session.filters,
            cache: ListingCache::new(CACHE_ENTRIES),
            loads: HashMap::new(),
            scroll: HashMap::new(),
            icon_lists: HashMap::new(),
            scroll_shown: HashMap::new(),
            scroll_reveal: Default::default(),
            file_row_h: theme::file_row_h(cx.global::<Settings>()),
            group_folders: cx.global::<Settings>().group_folders,
            mode: cx.global::<Settings>().mode,
            pin: None,
            wipe_focus: cx.focus_handle().tab_stop(true),
            wipe_focus_parked: false,
            backdrop: None,
            column_scroll: Default::default(),
            path_input,
            path_list,
            path_editing: false,
            prefs,
            volumes: vec![],
            mount_free: vec![],
            clouds: vec![],
            tag_filter: None,
            standard_tags: theme::TAGS.iter().filter_map(|&(name, _)| Some((name, wfs::tags::standard(name)?))).collect(),
            preview_open: false,
            preview_window: None,
            preview_window_opening: false,
            main_window: window.window_handle(),
            pending_save: None,
            shelf_planning: false,
            secondary,
            close_alert_open: false,
            current_workspace: None,
            terminal_open: false,
            queue_open: false,
            terminal: None,
            terminal_badge: None,
            type_buffer: (String::new(), Instant::now()),
            status: None,
            status_timed: None,
            status_clear: None,
            status_fda: None,
            status_admin: None,
            watched: HashSet::new(),
            git: HashMap::new(),
            git_status: Default::default(),
            folder_watch: Default::default(),
            agent_watch,
            expand_all: Default::default(),
            home,
            clipboard: None,
            transfers: vec![],
            transfer_lingers: 0,
            transfer_tasks: vec![],
            undo_stack: vec![],
            folder_sizes: HashMap::new(),
            size_tasks: vec![],
            all_sizes: None,
            preview: Default::default(),
            thumbs: Default::default(),
            pockets: Default::default(),
            search: Default::default(),
            overview: Default::default(),
            discovery: Default::default(),
            resolving: HashSet::new(),
            row_cache: Default::default(),
            icons_per_row: Default::default(),
            menu_anchors: Default::default(),
            share_anchor: Default::default(),
            key_badges: false,
            key_badge_timer: None,
            recent_checked: crate::ui::browser::recent_changes::now(),
            _tasks: vec![],
            _subscriptions: vec![],
            disk_usage: None,
            disk_usage_shown: false,
            #[cfg(test)]
            dialog_view: None,
        };
        if let Some((w, t)) = watch_task {
            this.folder_watch = crate::ui::browser::folder_watch::FolderWatch::with_watcher(w);
            this._tasks.push(t);
        }
        this._tasks.push(Self::poll_volumes(cx));
        this._tasks.push(Self::poll_unwatched(cx));
        Self::load_volumes(this.home.clone(), cx);
        subs.push(crate::ui::shell::windows::follow_title_bar_height(window, cx));
        subs.push(cx.observe_window_activation(window, |w, window, cx| {
            // External clipboard, mounted volumes and folders may change while the app is inactive.
            if window.is_window_active() {
                crate::ui::shell::windows::remember_active(cx);
                crate::ui::fileops::fda::recheck(cx);
                crate::ui::shell::theme::follow_system(cx);
                w.check_modified(true, cx);
                w.recheck_git(cx);
                cx.notify();
            }
        }));
        subs.push(cx.observe_global_in::<Prefs>(window, |w, window, cx| {
            // Every save shares the prefs, mostly unchanged (navigation): skip the redraw then.
            if w.prefs == *cx.global::<Prefs>() {
                return;
            }
            w.prefs = cx.global::<Prefs>().clone();
            // Folders First turned on in another window may bring back groups that hide selected rows.
            w.forget_hidden_rows();
            w.leave_hidden_sidebar(window, cx);
            w.sync_preview_window(cx);
            cx.notify();
        }));
        let workspace = cx.entity().downgrade();
        window.on_window_should_close(cx, move |window, cx| workspace.update(cx, |w, cx| w.may_close(window, cx)).unwrap_or(true));
        // A debounced prefs save still pending when the window goes is written now. The last main
        // window writes on this thread, so a window reopened right away reads its session.
        subs.push(cx.on_release(|w, cx| {
            if crate::ui::shell::windows::main_workspaces(cx).is_empty() {
                save_job(&w.prefs, w.session())();
            } else if w.pending_save.take().is_some() {
                w.save_session(cx);
            }
        }));
        subs.push(cx.observe_global::<Settings>(|w, cx| {
            w.sync_discovery(cx);
            w.sync_shell_integration(cx);
            w.sync_git_status(cx);
            w.sync_agent_tracking(cx);
            w.keep_cursors_on_row_height_change(cx);
            w.sync_folder_groups(cx);
            w.mode = cx.global::<Settings>().mode;
        }));
        subs.push(Self::hide_key_badges_on_keystroke(cx));
        subs.push(cx.observe_self(Self::time_status));
        this._subscriptions = subs;
        this.sync_discovery(cx);
        this.refresh_visible(cx);
        let focus = this.pane_focus[this.active_pane].clone();
        window.focus(&focus, cx);
        this
    }

    // ----- accessors -------------------------------------------------------------------

    pub fn pane(&self) -> &Pane {
        &self.panes[self.active_pane]
    }

    pub fn tab(&self) -> &Tab {
        self.pane().tab()
    }

    pub fn tab_mut(&mut self) -> &mut Tab {
        self.panes[self.active_pane].tab_mut()
    }

    /// Drops cached rows of closed tabs.
    pub(crate) fn prune_row_cache(&self, live: &HashSet<TabId>) {
        self.row_cache.borrow_mut().retain(|id, _| live.contains(id));
    }

    /// Visible rows of a tab, applying hidden/system/filter/tag/sort.
    pub fn rows_for<'a>(&'a self, tab: &Tab) -> Vec<&'a Entry> {
        self.tree_rows_for(tab).into_iter().map(|r| r.entry).collect()
    }

    /// Listed rows of a tab with their tree depth: each expanded folder's children, sorted and
    /// filtered like the top level, follow its row (FW-13). Collapsed groups still count (`tree_rows_for`).
    pub(crate) fn listed_rows_for<'a>(&'a self, tab: &Tab) -> Vec<TreeRow<'a>> {
        // The Overview shows no rows, so no selection, key or command reaches the folder behind it.
        if tab.overview {
            return Vec::new();
        }
        if self.search.active_for(tab.id) {
            let agent = AgentMarks::filtering(self, &tab.location);
            let kept = self.search.results.iter().filter(|e| agent.as_ref().is_none_or(|m| m.marks(e)));
            return kept.map(|entry| TreeRow { entry, depth: 0 }).collect();
        }
        let mut cache = self.row_cache.borrow_mut();
        let tab_rows = cache.entry(tab.id).or_default();
        if tab_rows.filter != tab.filter {
            tab_rows.filter.clone_from(&tab.filter);
            tab_rows.levels.clear();
        }
        tab_rows.walk += 1;
        let mut rows = vec![];
        let shown = self.push_level(tab, &tab.location, 0, tab_rows, &mut rows);
        // Collapsed or left folders drop out of the cache.
        if shown < tab_rows.levels.len() {
            let walk = tab_rows.walk;
            tab_rows.levels.retain(|_, level| level.walk == walk);
        }
        rows
    }

    /// Appends `dir`'s rows and those of its expanded subfolders; returns how many levels it showed.
    fn push_level<'a>(&'a self, tab: &Tab, dir: &Path, depth: usize, cache: &mut TabRows, rows: &mut Vec<TreeRow<'a>>) -> usize {
        let Some(l) = self.cache.get(dir) else { return 0 };
        // The effective sort is part of the key, so toggling the global pref invalidates cached rows.
        let sort = self.effective_sort(tab.sort);
        // shortcut: no window state in the key, so a future-modified row stays filtered in after its run ends until reload.
        let key = (l.version, l.generation, sort, self.filters, self.agent_watch.filter.then(|| self.agent_watch.log.version()));
        let walk = cache.walk;
        let ix = match cache.levels.get_mut(dir) {
            Some(level) if level.key == key => {
                level.walk = walk;
                level.ix.clone()
            }
            _ => {
                let agent = AgentMarks::filtering(self, dir);
                let keep = |e: &Entry| agent.as_ref().is_none_or(|m| m.keeps(e));
                let ix = std::rc::Rc::new(visible_indices(&l.entries, self.filters, &tab.filter, sort, keep));
                cache.levels.insert(dir.to_path_buf(), LevelRows { key, walk, ix: ix.clone() });
                ix
            }
        };
        let tree = tab.view == ViewMode::List;
        let mut shown = 1;
        for entry in ix.iter().filter_map(|&i| l.entries.get(i)) {
            rows.push(TreeRow { entry, depth });
            if tree && entry.is_dir() && tab.expanded.contains(&entry.path) {
                shown += self.push_level(tab, &entry.path, depth + 1, cache, rows);
            }
        }
        shown
    }

    /// FW-13: expands a visible folder row of the active tab and loads its children.
    pub fn expand_folder(&mut self, dir: &Path, cx: &mut Context<Self>) -> bool {
        let is_folder_row = self.rows().iter().any(|e| e.path == dir && e.is_dir());
        if !is_folder_row || !self.tab_mut().expand(dir) {
            return false;
        }
        self.refresh_visible(cx);
        cx.notify();
        true
    }

    /// FW-13: collapses an expanded folder of the active tab.
    pub fn collapse_folder(&mut self, dir: &Path, cx: &mut Context<Self>) -> bool {
        if !self.tab_mut().collapse(dir) {
            return false;
        }
        self.cancel_expand_all_in(dir);
        self.refresh_visible(cx);
        cx.notify();
        true
    }

    /// A tab's sort with the global "Folders First" pref applied.
    pub fn effective_sort(&self, sort: Sort) -> Sort {
        Sort { folders_first: self.prefs.folders_first, ..sort }
    }

    pub fn rows(&self) -> Vec<&Entry> {
        self.rows_for(self.tab())
    }

    pub fn selected_entries(&self) -> Vec<Entry> {
        let rows = self.rows();
        self.tab().selected(&rows).into_iter().cloned().collect()
    }

    /// The single focused entry for preview and info.
    pub fn focused_entry(&self) -> Option<Entry> {
        let rows = self.rows();
        let t = self.tab();
        t.cursor
            .as_ref()
            .and_then(|c| rows.iter().find(|e| &e.path == c && t.selection.contains(c)))
            .or_else(|| rows.iter().find(|e| t.selection.contains(&e.path)))
            .map(|e| (*e).clone())
    }

    // ----- loading ---------------------------------------------------------------------

    /// Folders currently on screen: active tab of each pane plus Miller column ancestors.
    pub(crate) fn visible_dirs(&self) -> HashSet<PathBuf> {
        self.dirs_of_tabs(|_| true)
    }

    /// Visible folders that may carry git badges and a branch: an Overview tab shows neither.
    pub(crate) fn git_dirs(&self) -> HashSet<PathBuf> {
        self.dirs_of_tabs(|t| !t.overview)
    }

    fn dirs_of_tabs(&self, keep: impl Fn(&Tab) -> bool) -> HashSet<PathBuf> {
        self.panes.iter().map(|p| p.tab()).filter(|t| keep(t)).flat_map(Self::tab_dirs).collect()
    }

    /// The folders `t` shows: its tree, or every column in column view.
    fn tab_dirs(t: &Tab) -> HashSet<PathBuf> {
        let mut s: HashSet<PathBuf> = t.tree_dirs().cloned().collect();
        if t.view == ViewMode::Columns {
            s.extend(crate::ui::browser::column_dirs(&t.location));
            s.extend(t.cursor.clone());
        }
        s
    }

    /// Lists everything the active pane shows again; the other pane is left alone.
    pub(crate) fn refresh_active(&mut self, cx: &mut Context<Self>) {
        if self.tab().overview {
            return crate::ui::tools::overview::reload(self, cx);
        }
        for dir in Self::tab_dirs(self.tab()) {
            self.load(dir, cx);
        }
        // A commit in the own terminal only writes inside `.git`, which the watcher ignores.
        self.request_all_git_status(cx);
    }

    /// Load any visible folder not cached; refresh watches; evict cache.
    pub fn refresh_visible(&mut self, cx: &mut Context<Self>) {
        let dirs = self.visible_dirs();
        for d in &dirs {
            // A listing cancelled by navigating away stays `loading` without a task: list it again.
            if self.cache.get(d).is_none_or(|l| l.loading && !self.loads.contains_key(d)) {
                self.load(d.clone(), cx);
            } else {
                self.cache.touch(d);
                // Shown again from the cache (or never watched): catch a change no watch reported meanwhile.
                if !self.watched.contains(d) {
                    self.check_dir_modified(d.clone(), cx);
                }
            }
        }
        // Loads of folders no longer visible are dropped first, so `dirs` covers every running load.
        self.loads.retain(|p, _| dirs.contains(p));
        self.cache.evict(&dirs);
        self.resolve_visible_tabs(cx);
        self.update_watches(&dirs);
        self.detect_new_git_repos(cx);
    }

    /// The folder each pane shows (no Overview), whose footer may carry a git branch.
    pub(crate) fn shown_dirs(&self) -> Vec<PathBuf> {
        self.panes.iter().map(|p| p.tab()).filter(|t| !t.overview).map(|t| t.location.clone()).collect()
    }

    /// Start a progressive listing on the worker pool. Replacing an older load for the same
    /// folder drops its task, which cancels the worker.
    pub fn load(&mut self, dir: PathBuf, cx: &mut Context<Self>) {
        if !dir.is_absolute() {
            return;
        }
        crate::ui::remote::touch(&dir, cx);
        let generation = self.cache.begin(&dir);
        let (tx, rx) = async_channel::bounded::<Vec<Entry>>(16);
        let (done_tx, done_rx) = async_channel::bounded::<(Option<String>, Option<SystemTime>)>(1);
        let cancel = CancelToken::new();
        let (worker_dir, worker_cancel) = (dir.clone(), cancel.clone());
        self.pool_for(&dir).execute(move || {
            let modified = crate::ui::browser::folder_watch::modified_time(&worker_dir);
            let r = wfs::list_dir(&worker_dir, &worker_cancel, |b| tx.send_blocking(b).is_ok());
            let _ = done_tx.send_blocking((r.err().map(|e| e.to_string()), modified));
        });
        let path = dir.clone();
        let task = cx.spawn(async move |this, cx| {
            let _guard = CancelGuard(cancel);
            while let Ok(mut batch) = rx.recv().await {
                while let Ok(more) = rx.try_recv() {
                    batch.extend(more);
                }
                let alive = this.update(cx, |w, cx| {
                    w.cache.push_batch(&path, generation, batch);
                    cx.notify();
                });
                if alive.is_err() {
                    return;
                }
            }
            let (error, modified) = done_rx.recv().await.unwrap_or_default();
            this.update(cx, |w, cx| {
                // The idle time counts from the end of a listing, so a long one is never cut off.
                crate::ui::remote::touch(&path, cx);
                w.cache.set_modified(&path, generation, modified);
                let denied = error.as_deref().is_some_and(|e| crate::ui::fileops::fda::denied(e, &path));
                // Only the watches follow a pruned folder here; a full `refresh_visible` per finished listing costs too much.
                if w.cache.finish(&path, generation, error) {
                    crate::ui::fileops::fda::offer(w, denied, cx);
                    if w.reconcile_tabs(&path) {
                        w.update_watches(&w.visible_dirs());
                    }
                    if w.git_dirs().contains(&path) {
                        w.detect_git(path.clone(), cx);
                    }
                }
                w.continue_expand_all(cx);
                w.sync_all_sizes(cx);
                cx.notify();
            })
            .ok();
        });
        self.loads.insert(dir, task);
    }

    /// Connection `id` was closed or opened again: its running listings are cancelled, its cached
    /// ones forgotten, and its shown folders listed anew (a closed one lists the not-connected error).
    pub(crate) fn reload_remote(&mut self, id: &str, cx: &mut Context<Self>) {
        // A forgotten folder that is shown is listed anew, which drops (cancels) its running load.
        self.cache.forget_below(&wfs::virtual_path(id, Path::new("/")));
        self.refresh_visible(cx);
        cx.notify();
    }

    /// For every tab that shows `dir`: drops selected paths that are no longer shown, and expanded
    /// folders that are gone (renamed, moved, deleted or hidden). Returns whether an expanded folder
    /// went, so the caller stops watching it.
    pub(crate) fn reconcile_tabs(&mut self, dir: &Path) -> bool {
        let (cache, filters) = (&self.cache, self.filters);
        let mut pruned = false;
        for t in self.panes.iter_mut().flat_map(|p| p.tabs.iter_mut()) {
            if !t.tree_dirs().any(|d| d == dir) {
                continue;
            }
            let (present, unknown) = shown_paths(cache, filters, t);
            t.reconcile(&present);
            if t.view == ViewMode::List {
                let before = t.expanded.len();
                t.expanded.retain(|d| present.contains(d.as_path()) || unknown.iter().any(|u| d.starts_with(u)));
                pruned |= t.expanded.len() != before;
            }
        }
        pruned
    }

    /// Mount table changes (new volume, unmounted share) refresh the sidebar.
    fn poll_volumes(cx: &mut Context<Self>) -> Task<()> {
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(3)).await;
                if !Self::refresh_volumes(&this, cx).await {
                    return;
                }
            }
        })
    }

    /// Fills the volume and cloud lists at start on the worker pool: the first mount table read
    /// asks NSURL per volume.
    fn load_volumes(home: PathBuf, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let Some((v, clouds)) = pool::local().run(move || (wfs::mounts(), wfs::cloud::cloud_drives(&home))).await else { return };
            let v = crate::ui::remote::network::sidebar_mounts(v);
            // Only empty lists: a refresh (or a test) may have filled them already.
            let _ = this.update(cx, |w, cx| {
                if w.volumes.is_empty() {
                    w.volumes = v;
                }
                if w.clouds.is_empty() {
                    w.clouds = clouds;
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Reads the mount table once, without waiting for the next poll.
    pub(crate) fn refresh_volumes_now(cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            Self::refresh_volumes(&this, cx).await;
        })
        .detach();
    }

    /// False when the workspace or the worker pool is gone.
    async fn refresh_volumes(this: &WeakEntity<Self>, cx: &mut AsyncApp) -> bool {
        let Ok(home) = this.read_with(cx, |w, _| w.home.clone()) else { return false };
        let read = move || (wfs::refresh_mounts(), wfs::free_spaces(), wfs::cloud::cloud_drives(&home));
        let Some((v, free, clouds)) = pool::local().run(read).await else {
            return false;
        };
        let v = crate::ui::remote::network::sidebar_mounts(v);
        this.update(cx, |w, cx| {
            // The pane footers show the free space of hidden mounts too.
            if w.volumes != v || w.clouds != clouds || w.mount_free != free {
                w.volumes = v;
                w.clouds = clouds;
                w.mount_free = free;
                cx.notify();
            }
        })
        .is_ok()
    }

    // ----- navigation ------------------------------------------------------------------

    pub fn navigate(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        self.navigate_pane(self.active_pane, path, cx);
    }

    /// Pane `ix`'s active tab goes to `path`, a new step in its history.
    fn navigate_pane(&mut self, ix: usize, path: PathBuf, cx: &mut Context<Self>) {
        self.end_search_of(ix);
        let pref = self.prefs.folder_views.iter().find(|f| f.path == path).cloned();
        let t = self.panes[ix].tab_mut();
        if !t.navigate(path.clone()) {
            self.after_location_change(cx);
            return;
        }
        crate::ui::browser::folder_history::record(&path, cx);
        if let Some(pref) = pref {
            t.view = pref.view;
            t.sort = pref.sort;
        }
        // Saves the session too, so the location change only needs showing.
        self.update_prefs(cx, |p| p.push_recent(path));
        self.show_location(cx);
    }

    /// Ends the search of pane `ix`'s tab when it leaves its folder. The tag filter is a search of the
    /// active tab: navigating the other pane keeps it.
    pub(crate) fn end_search_of(&mut self, ix: usize) {
        if self.search.active_for(self.panes[ix].tab().id) {
            self.tag_filter = None;
            self.search.clear();
            self.forget_hidden_rows();
        }
    }

    /// Shows a folder, or a file selected in its folder. False when the path does not exist.
    pub(crate) fn reveal(&mut self, target: PathBuf, cx: &mut Context<Self>) -> bool {
        if target.is_dir() {
            self.navigate(target, cx);
            return true;
        }
        self.select_in_parent(&target, cx)
    }

    /// Shows the folder holding `target`, with `target` (file or folder) selected and scrolled to; false when it is gone.
    pub(crate) fn select_in_parent(&mut self, target: &Path, cx: &mut Context<Self>) -> bool {
        let Some(parent) = target.parent().filter(|_| target.exists()) else { return false };
        self.navigate(parent.to_path_buf(), cx);
        self.select_in_group(target, if target.is_dir() { FileGroup::Folders } else { FileGroup::Files });
        // The folder may already be shown: then no location change asks for the row.
        let id = self.tab().id;
        self.scroll_reveal.get_mut().entry(id).or_insert(ScrollStrategy::Nearest);
        true
    }

    /// Paths macOS asked us to open (spec 09, R2): each in a new tab of the active pane, so the
    /// user's current place is kept, like Finder opening a new window.
    pub fn open_external(&mut self, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        for path in paths.into_iter().filter(|p| p.exists()) {
            self.panes[self.active_pane].new_tab();
            self.reveal(path, cx);
        }
    }

    /// "Open in New Tab" (spec 10, R10): every selected folder in a new tab of the active pane, the
    /// last one active. Files in the selection are skipped.
    pub fn open_in_new_tab(&mut self, cx: &mut Context<Self>) {
        let folders = self.selected_entries().into_iter().filter(Entry::is_dir).map(|e| e.path).collect();
        self.open_external(folders, cx);
    }

    /// "Open in New Window" (spec 10, R11): every selected folder in a new main window. Files are
    /// skipped; more than `MAX_WINDOWS_UNASKED` folders ask first.
    pub fn open_in_new_window(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let dirs: Vec<PathBuf> = self.selected_entries().into_iter().filter(Entry::is_dir).map(|e| e.path).collect();
        if dirs.len() <= MAX_WINDOWS_UNASKED {
            crate::ui::shell::windows::open_folder_windows(dirs, cx);
            return;
        }
        dialog_chrome::open_alert(window, cx, move |alert, _, _| {
            let dirs = dirs.clone();
            alert
                .confirm()
                .title(format!("Open {} windows?", dirs.len()))
                .description("Each selected folder opens in its own window.")
                .ok_text("Open Windows")
                .on_ok(move |_, _, cx| {
                    crate::ui::shell::windows::open_folder_windows(dirs.clone(), cx);
                    true
                })
        });
    }

    pub fn is_primary(&self) -> bool {
        !self.secondary
    }

    /// Takes over session saving when the primary window has closed.
    pub fn become_primary(&mut self, cx: &mut Context<Self>) {
        self.secondary = false;
        self.save_session(cx);
    }

    /// Closing a window stops its transfers, so a window with running ones asks first.
    fn may_close(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let running = self.active_transfer_count();
        if running == 0 {
            return true;
        }
        // Clicking close again while the alert shows must not stack a second one. Other dialogs
        // (a conflict question) do not count; the flag alone could be stale.
        if self.close_alert_open && window.has_active_dialog(cx) {
            return false;
        }
        self.close_alert_open = true;
        let what = if running == 1 { "1 transfer is".to_string() } else { format!("{running} transfers are") };
        let workspace = cx.entity().downgrade();
        dialog_chrome::open_alert(window, cx, move |alert, _, _| {
            let (workspace, on_close) = (workspace.clone(), workspace.clone());
            alert
                .confirm()
                .title("Close this window?")
                .description(format!("{what} still running. Closing the window stops them."))
                .ok_text("Close Window")
                .on_ok(move |_, window, cx| {
                    workspace.update(cx, |w, _| w.cancel_transfers()).ok();
                    window.remove_window();
                    true
                })
                .on_close(move |_, _, cx| {
                    on_close.update(cx, |w, _| w.close_alert_open = false).ok();
                })
        });
        false
    }

    pub fn after_location_change(&mut self, cx: &mut Context<Self>) {
        self.show_location(cx);
        self.save_session(cx);
    }

    /// TB-01: moves tab `id` of pane `ix` to index `to`, keeping the active tab.
    pub fn move_tab(&mut self, ix: usize, id: TabId, to: usize, cx: &mut Context<Self>) {
        let pane = &mut self.panes[ix];
        let Some(from) = pane.tabs.iter().position(|t| t.id == id) else { return };
        if pane.move_tab(from, to) {
            self.save_session(cx);
            cx.notify();
        }
    }

    /// NW-105: moves tab `id` of pane `from` into pane `to`, before tab `before` or at the end. It becomes the
    /// active tab of the active pane; a pane left without tabs closes, as Cmd+W on its last tab does (D1).
    pub fn move_tab_to_pane(
        &mut self,
        from: usize,
        id: TabId,
        to: usize,
        before: Option<TabId>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if from == to || from >= self.panes.len() || to >= self.panes.len() {
            return;
        }
        let Some(tab) = self.panes[from].take_tab(id) else { return };
        let target = &mut self.panes[to];
        let at = before.and_then(|b| target.tabs.iter().position(|t| t.id == b)).unwrap_or(target.tabs.len());
        target.tabs.insert(at, tab);
        target.active = at;
        let to = if self.panes[from].tabs.is_empty() {
            self.close_pane(from, cx);
            to - usize::from(to > from)
        } else {
            self.active_pane = to;
            self.after_location_change(cx);
            to
        };
        self.activate_pane(to, window, cx);
    }

    /// TB-01: moves tab `id` of pane `ix` one place left or right; nothing at the strip's ends.
    pub fn shift_tab(&mut self, ix: usize, id: TabId, right: bool, cx: &mut Context<Self>) {
        let Some(from) = self.panes[ix].tabs.iter().position(|t| t.id == id) else { return };
        let Some(to) = (if right { Some(from + 1) } else { from.checked_sub(1) }) else { return };
        self.move_tab(ix, id, to, cx);
    }

    /// Closes tab `id` of pane `ix`, unless it is the pane's last tab.
    pub fn close_tab(&mut self, ix: usize, id: TabId, cx: &mut Context<Self>) {
        if self.panes[ix].close_tab(id) {
            self.icons_per_row.borrow_mut().remove(&id);
            self.after_location_change(cx);
        }
    }

    /// TB-01: marks tab `id` of pane `ix` with a Finder tag color index, or clears it.
    pub fn set_tab_color(&mut self, ix: usize, id: TabId, color: Option<u8>, cx: &mut Context<Self>) {
        if let Some(t) = self.panes[ix].tabs.iter_mut().find(|t| t.id == id) {
            t.color = color;
            self.save_session(cx);
            cx.notify();
        }
    }

    fn show_location(&mut self, cx: &mut Context<Self>) {
        self.path_editing = false;
        self.preview.candidate = None;
        self.refresh_visible(cx);
        let loc = self.tab().location.clone();
        crate::ui::remote::touch(&loc, cx);
        if let Some(term) = &self.terminal {
            term.update(cx, |t, cx| t.browser_location_changed(loc, cx));
        }
        self.pick_terminal_pool(cx);
        self.sync_all_sizes(cx);
        crate::ui::tools::overview::sync(self, cx);
        cx.notify();
    }

    /// Open a folder entry or a file with the default application (F05). Archives open the
    /// Extract dialog: Archive Utility would unpack them and reveal the result in Finder.
    pub fn open_entry(&mut self, e: &Entry, window: &mut Window, cx: &mut Context<Self>) {
        if e.is_dir() {
            self.navigate(e.path.clone(), cx);
        } else {
            self.open_file(e.path.clone(), window, cx);
        }
    }

    /// Opens a file with its default application; an archive opens the Extract dialog.
    pub(crate) fn open_file(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        if wfs::is_virtual(&path) {
            self.notify_status(crate::ui::remote::NEEDS_DOWNLOAD, cx);
        } else if wayfold_core::archive::ArchiveFormat::detect(&path).is_some() {
            crate::ui::tools::open_extract_dialog(self, path, window, cx);
        } else {
            self.pool_for(&path).execute(move || {
                if let Err(err) = wayfold_core::platform::open_default(&path) {
                    tracing::warn!("open failed: {err}");
                }
            });
        }
    }

    pub fn activate_pane(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        if ix < self.panes.len() {
            self.active_pane = ix;
            let f = self.pane_focus[ix].clone();
            window.focus(&f, cx);
            let loc = self.tab().location.clone();
            if let Some(term) = &self.terminal {
                term.update(cx, |t, cx| {
                    t.set_binding_label(format!("Pane {}", ix + 1).into(), cx);
                    t.browser_location_changed(loc, cx);
                });
            }
            self.pick_terminal_pool(cx);
            self.sync_all_sizes(cx);
            cx.notify();
        }
    }

    /// Back from the disk usage view (TH-25) to the panes, which kept their tabs, selection and scroll; the
    /// scan stays for the next visit.
    pub(crate) fn show_browser(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.disk_usage_shown {
            self.disk_usage_shown = false;
            cx.notify();
        }
        self.focus_browser(window, cx);
    }

    pub fn focus_browser(&self, window: &mut Window, cx: &mut App) {
        let f = self.pane_focus[self.active_pane].clone();
        window.focus(&f, cx);
    }

    fn on_path_input(&mut self, input: &Entity<InputState>, ev: &InputEvent, window: &mut Window, cx: &mut Context<Self>) {
        match ev {
            InputEvent::PressEnter { .. } => {
                let text = input.read(cx).value().to_string();
                let location = &self.tab().location;
                // In a server folder the field shows and takes paths on that server.
                let target = match wfs::split_virtual(location) {
                    Some((id, remote)) => wfs::virtual_path(&id, &resolve_input(&text, &remote, &crate::ui::remote::known(&id, cx).home)),
                    // Demo mode shows and takes shown paths.
                    None => {
                        let (base, home) = (crate::demo::shown_location(location), crate::demo::shown_location(&self.home));
                        crate::demo::real_location(&resolve_input(&text, &base, &home))
                    }
                };
                // A server path is not checked here: its listing tells whether it exists.
                let shown = if wfs::is_virtual(&target) {
                    self.navigate(target.clone(), cx);
                    true
                } else {
                    self.reveal(target.clone(), cx)
                };
                if shown {
                    self.focus_browser(window, cx);
                } else {
                    self.status = Some(format!("No such folder: {}", crate::demo::shown_path(&target)).into());
                    cx.notify();
                }
            }
            InputEvent::Blur => {
                self.path_editing = false;
                cx.notify();
            }
            _ => {}
        }
    }

    pub fn start_path_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let location = &self.tab().location;
        let loc =
            wfs::split_virtual(location).map_or_else(|| crate::demo::shown_path(location), |(_, remote)| remote.display().to_string());
        let (base, hidden) = (self.tab().location.clone(), self.filters.show_hidden);
        self.path_list.update(cx, |l, _| {
            let d = l.delegate_mut();
            d.base = base;
            d.show_hidden = hidden;
        });
        self.path_editing = true;
        self.path_input.update(cx, |s, cx| {
            s.set_value(loc, window, cx);
            s.focus(window, cx);
            // Typing replaces the current path (like Finder's Go to Folder).
            s.select_all(window, cx);
        });
        cx.notify();
    }

    pub fn cancel_path_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.path_editing = false;
        self.focus_browser(window, cx);
        cx.notify();
    }

    /// Tab in the path field: complete to the longest common prefix of matching folders.
    pub fn complete_path(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (input, base) = (self.path_input.clone(), self.tab().location.clone());
        crate::ui::browser::path_complete::complete(&input, &base, &self.home, self.filters.show_hidden, window, cx);
    }

    // ----- persistence -----------------------------------------------------------------

    /// Changes the prefs, shares them with every window and saves them (with the session).
    pub fn update_prefs(&mut self, cx: &mut App, change: impl FnOnce(&mut Prefs)) {
        change(&mut self.prefs);
        self.save_session(cx);
    }

    /// Shares this window's prefs with every window and saves them; the primary window also saves
    /// its panes and tabs.
    pub fn save_session(&self, cx: &mut App) {
        cx.set_global(self.prefs.clone());
        pool::local().execute(save_job(&self.prefs, self.session()));
    }

    /// Panes and tabs to save; `None` in a secondary window.
    pub fn session(&self) -> Option<Session> {
        (!self.secondary).then(|| self.snapshot())
    }

    /// This window's panes, tabs and filters.
    pub fn snapshot(&self) -> Session {
        Session {
            panes: self
                .panes
                .iter()
                .map(|p| SessionPane {
                    tabs: p
                        .tabs
                        .iter()
                        .map(|t| SessionTab { location: t.location.clone(), view: t.view, sort: t.sort, color: t.color })
                        .collect(),
                    active: p.active,
                })
                .collect(),
            active_pane: self.active_pane,
            filters: self.filters,
        }
    }

    /// Remembers the tab's view and sort for its folder (N02) and saves.
    fn remember_folder_view(&mut self, cx: &mut App) {
        let t = self.tab();
        let all_sizes = self.all_sizes_on(&t.location);
        let pref = FolderPref { path: t.location.clone(), view: t.view, sort: t.sort, all_sizes };
        self.update_prefs(cx, |p| p.remember_folder_view(pref));
    }

    /// Copies the selected paths in `form`, or the current folder when nothing is selected.
    fn copy_paths(&mut self, form: PathText, status: &'static str, cx: &mut Context<Self>) {
        let location = self.tab().location.clone();
        let mut paths: Vec<PathBuf> = self.selected_entries().into_iter().map(|e| e.path).collect();
        if paths.is_empty() {
            paths.push(location.clone());
        }
        cx.write_to_clipboard(ClipboardItem::new_string(paths_text(&paths, &location, form)));
        self.notify_status(status, cx);
    }

    /// Clears a status message after `STATUS_FOR`, unless a newer one replaced it or it carries
    /// the "Grant Full Disk Access…" or "Retry as administrator…" button. A note ending in "…" ("Connecting to office…") tells
    /// of work still running and stays until its owner clears it. Runs on every notify, so every
    /// way of setting the status counts.
    fn time_status(&mut self, cx: &mut Context<Self>) {
        if self.status == self.status_timed {
            return;
        }
        self.status_timed = self.status.clone();
        self.status_clear = self.status.as_ref().filter(|s| !s.ends_with('…')).map(|_| {
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(STATUS_FOR).await;
                this.update(cx, |w, cx| {
                    if !crate::ui::fileops::fda::status_offers(w, cx) && !crate::ui::fileops::admin::status_offers(w) {
                        w.status = None;
                        cx.notify();
                    }
                })
                .ok();
            })
        });
    }

    pub fn notify_status(&mut self, msg: impl Into<SharedString>, cx: &mut Context<Self>) {
        self.status = Some(msg.into());
        cx.notify();
    }

    // ----- action handlers -------------------------------------------------------------

    pub fn register_actions<E: InteractiveElement>(&self, el: E, cx: &mut Context<Self>) -> E {
        // Registered only inside an ejectable volume, so File > Eject and Cmd+E are disabled elsewhere (T20).
        let el = match self.location_volume() {
            Some(volume) => {
                let volume = volume.path.clone();
                el.on_action(cx.listener(move |w, _: &EjectVolume, _, cx| w.eject(&volume, cx)))
            }
            None => el,
        };
        // TH-21: offered only while two images are compared, so menu and palette show it off otherwise.
        let el = if self.can_wipe() { el.on_action(cx.listener(|w, _: &ToggleWipe, window, cx| w.toggle_wipe(window, cx))) } else { el };
        el.on_action(cx.listener(|w, _: &GoBack, _, cx| w.go_in_history(false, cx)))
            .on_action(cx.listener(|w, _: &GoForward, _, cx| w.go_in_history(true, cx)))
            .on_action(cx.listener(|w, _: &GoUp, _, cx| {
                if let Some(p) = wfs::parent_dir(&w.tab().location).map(Path::to_path_buf) {
                    w.navigate(p, cx);
                }
            }))
            .on_action(cx.listener(|w, _: &GoHome, _, cx| w.navigate(w.home.clone(), cx)))
            .on_action(cx.listener(|w, _: &GoToOverview, _, cx| w.show_overview(cx)))
            .on_action(cx.listener(|w, _: &GoToPath, window, cx| w.start_path_edit(window, cx)))
            .on_action(cx.listener(|w, _: &FocusPath, window, cx| w.start_path_edit(window, cx)))
            .on_action(cx.listener(|w, _: &Refresh, _, cx| w.refresh_active(cx)))
            .on_action(cx.listener(|w, _: &NewTab, _, cx| {
                w.panes[w.active_pane].new_tab();
                w.after_location_change(cx);
            }))
            .on_action(cx.listener(|w, _: &CloseTab, window, cx| {
                let id = w.tab().id;
                if w.panes[w.active_pane].close_tab(id) {
                    w.after_location_change(cx);
                } else if w.panes.len() > 1 {
                    // Closing the last tab of the second pane closes the split.
                    w.close_pane(w.active_pane, cx);
                    w.focus_browser(window, cx);
                } else if w.may_close(window, cx) {
                    // The last tab of a single pane closes the window, asking like its close button.
                    window.remove_window();
                }
            }))
            .on_action(cx.listener(|w, _: &NextTab, _, cx| {
                let p = &mut w.panes[w.active_pane];
                p.active = (p.active + 1) % p.tabs.len();
                w.after_location_change(cx);
            }))
            .on_action(cx.listener(|w, _: &PrevTab, _, cx| {
                let p = &mut w.panes[w.active_pane];
                p.active = (p.active + p.tabs.len() - 1) % p.tabs.len();
                w.after_location_change(cx);
            }))
            .on_action(cx.listener(|w, _: &MoveTabLeft, _, cx| w.shift_tab(w.active_pane, w.tab().id, false, cx)))
            .on_action(cx.listener(|w, _: &MoveTabRight, _, cx| w.shift_tab(w.active_pane, w.tab().id, true, cx)))
            .on_action(cx.listener(|w, _: &MoveTabToOtherPane, window, cx| {
                if w.panes.len() > 1 {
                    w.move_tab_to_pane(w.active_pane, w.tab().id, 1 - w.active_pane, None, window, cx);
                }
            }))
            .on_action(cx.listener(|w, _: &ToggleSplit, window, cx| w.toggle_split(window, cx)))
            .on_action(cx.listener(|w, _: &FocusOtherPane, window, cx| {
                if w.panes.len() > 1 {
                    w.activate_pane(1 - w.active_pane, window, cx);
                }
            }))
            .on_action(cx.listener(|w, _: &SwapPanes, _, cx| w.swap_panes(cx)))
            .on_action(cx.listener(|w, _: &SameFolderInOtherPane, _, cx| w.same_folder_in_other_pane(cx)))
            .on_action(cx.listener(|w, _: &ViewIcons, _, cx| w.set_view(ViewMode::Icons, cx)))
            .on_action(cx.listener(|w, _: &ViewList, _, cx| w.set_view(ViewMode::List, cx)))
            .on_action(cx.listener(|w, _: &ViewColumns, _, cx| w.set_view(ViewMode::Columns, cx)))
            .on_action(cx.listener(|w, _: &SortByName, _, cx| w.set_sort(SortKey::Name, cx)))
            .on_action(cx.listener(|w, _: &SortBySize, _, cx| w.set_sort(SortKey::Size, cx)))
            .on_action(cx.listener(|w, _: &SortByKind, _, cx| w.set_sort(SortKey::Kind, cx)))
            .on_action(cx.listener(|w, _: &SortByModified, _, cx| w.set_sort(SortKey::Modified, cx)))
            .on_action(cx.listener(|w, _: &ToggleHidden, _, cx| {
                w.filters.show_hidden = !w.filters.show_hidden;
                w.save_session(cx);
                cx.notify();
            }))
            .on_action(cx.listener(|w, _: &ToggleSystem, _, cx| {
                w.filters.show_system = !w.filters.show_system;
                w.save_session(cx);
                cx.notify();
            }))
            .on_action(cx.listener(|w, _: &ToggleActionsBar, _, cx| {
                let minimized = !w.prefs.actions_bar_minimized;
                w.update_prefs(cx, |p| p.actions_bar_minimized = minimized);
                cx.notify();
            }))
            .on_action(cx.listener(|w, _: &TogglePreview, _, cx| w.set_preview_open(!w.preview_open, cx)))
            .on_action(cx.listener(|w, _: &TogglePreviewMode, window, cx| w.toggle_preview_mode(window, cx)))
            .on_action(cx.listener(|w, _: &PinReference, _, cx| w.toggle_pin(cx)))
            .on_action(cx.listener(|w, _: &ClosePanels, _, cx| {
                if w.preview_open {
                    w.set_preview_open(false, cx);
                } else if !w.tab().filter.is_empty() || w.tag_filter.is_some() || w.agent_watch.filter {
                    w.tab_mut().filter.clear();
                    w.tag_filter = None;
                    w.agent_watch.filter = false;
                } else if w.clipboard.is_some() {
                    w.clipboard = None;
                }
                cx.notify();
            }))
            .on_action(cx.listener(|w, _: &SelectAll, _, cx| {
                let t = w.tab().clone();
                let rows = w.rows_for(&t);
                let mut t2 = t.clone();
                t2.select_all(&rows);
                *w.tab_mut() = t2;
                cx.notify();
            }))
            .on_action(cx.listener(|w, _: &SelectNext, _, cx| w.vertical_move(true, false, cx)))
            .on_action(cx.listener(|w, _: &SelectPrev, _, cx| w.vertical_move(false, false, cx)))
            .on_action(cx.listener(|w, _: &ExtendNext, _, cx| w.vertical_move(true, true, cx)))
            .on_action(cx.listener(|w, _: &ExtendPrev, _, cx| w.vertical_move(false, true, cx)))
            .on_action(cx.listener(|w, _: &SelectFirst, _, cx| w.move_to_edge(false, false, cx)))
            .on_action(cx.listener(|w, _: &SelectLast, _, cx| w.move_to_edge(true, false, cx)))
            .on_action(cx.listener(|w, _: &ExtendFirst, _, cx| w.move_to_edge(false, true, cx)))
            .on_action(cx.listener(|w, _: &ExtendLast, _, cx| w.move_to_edge(true, true, cx)))
            .on_action(cx.listener(|w, _: &SelectPageDown, _, cx| w.move_page(true, false, cx)))
            .on_action(cx.listener(|w, _: &SelectPageUp, _, cx| w.move_page(false, false, cx)))
            .on_action(cx.listener(|w, _: &ExtendPageDown, _, cx| w.move_page(true, true, cx)))
            .on_action(cx.listener(|w, _: &ExtendPageUp, _, cx| w.move_page(false, true, cx)))
            .on_action(cx.listener(|w, _: &SelectLeft, _, cx| w.horizontal_move(-1, cx)))
            .on_action(cx.listener(|w, _: &SelectRight, _, cx| w.horizontal_move(1, cx)))
            .on_action(cx.listener(|w, _: &OpenItems, window, cx| {
                for e in w.selected_entries() {
                    w.open_entry(&e, window, cx);
                }
            }))
            .on_action(cx.listener(|w, _: &Share, window, cx| crate::ui::browser::selection_bar::share(w, window, cx)))
            .on_action(cx.listener(|w, _: &OpenInNewTab, _, cx| w.open_in_new_tab(cx)))
            .on_action(cx.listener(|w, _: &OpenInNewWindow, window, cx| w.open_in_new_window(window, cx)))
            .on_action(cx.listener(|w, _: &OpenContextMenu, window, cx| crate::ui::shell::keyboard_menu::open_context_menu(w, window, cx)))
            .on_action(cx.listener(|w, _: &AddFavorite, _, cx| w.add_favorite(cx)))
            .on_action(cx.listener(|w, _: &AddToShelf, _, cx| w.add_selection_to_shelf(cx)))
            .on_action(
                cx.listener(|w, _: &CopyShelfHere, window, cx| w.transfer_shelf_here(wayfold_core::ops::TransferMode::Copy, window, cx)),
            )
            .on_action(
                cx.listener(|w, _: &MoveShelfHere, window, cx| w.transfer_shelf_here(wayfold_core::ops::TransferMode::Move, window, cx)),
            )
            .on_action(cx.listener(|w, _: &CopyPath, _, cx| w.copy_paths(PathText::Posix, "Path copied", cx)))
            .on_action(cx.listener(|w, _: &CopyQuotedPath, _, cx| w.copy_paths(PathText::Quoted, "Quoted path copied", cx)))
            .on_action(cx.listener(|w, _: &CopyFileUrl, _, cx| w.copy_paths(PathText::FileUrl, "File URL copied", cx)))
            .on_action(cx.listener(|w, _: &CopyRelativePath, _, cx| w.copy_paths(PathText::Relative, "Relative path copied", cx)))
            .on_action(cx.listener(|w, _: &CopyName, _, cx| w.copy_paths(PathText::Name, "Name copied", cx)))
            .on_action(cx.listener(|w, _: &Search, window, cx| w.open_search(window, cx)))
            .on_action(cx.listener(|w, _: &ToggleGroupByKind, _, cx| {
                let s = &mut w.tab_mut().sort;
                s.group_kind = !s.group_kind;
                w.forget_hidden_rows();
                w.remember_folder_view(cx);
                cx.notify();
            }))
            .on_action(cx.listener(|w, _: &ToggleExtensions, _, cx| {
                w.update_prefs(cx, |p| p.show_extensions = !p.show_extensions);
                cx.notify();
            }))
            .on_action(cx.listener(|w, _: &ToggleFoldersFirst, _, cx| {
                w.update_prefs(cx, |p| p.folders_first = !p.folders_first);
                w.forget_hidden_rows();
                w.scroll_cursor_into_view(cx);
            }))
            .on_action(cx.listener(|w, _: &ToggleSizeColumn, window, cx| w.toggle_column("Size", window, cx)))
            .on_action(cx.listener(|w, _: &ToggleAllSizes, _, cx| w.toggle_all_sizes(cx)))
            .on_action(cx.listener(|w, _: &ToggleAgentFilter, _, cx| w.toggle_agent_filter(cx)))
            .on_action(cx.listener(|w, _: &ShowAgentChanges, window, cx| w.agent_changes_dialog(window, cx)))
            .on_action(cx.listener(|w, _: &ToggleKindColumn, window, cx| w.toggle_column("Kind", window, cx)))
            .on_action(cx.listener(|w, _: &ToggleModifiedColumn, window, cx| w.toggle_column("Modified", window, cx)))
    }

    /// Actions that never touch a pane, so they stay while the disk usage view hides the panes (TH-25).
    pub fn register_window_actions<E: InteractiveElement>(&self, el: E, cx: &mut Context<Self>) -> E {
        el.on_action(cx.listener(|w, _: &ToggleSidebar, window, cx| w.toggle_sidebar(window, cx)))
            .on_action(cx.listener(|w, _: &ToggleTerminal, window, cx| w.toggle_terminal(window, cx)))
            .on_action(cx.listener(|w, _: &ToggleQueue, _, cx| {
                w.queue_open = !w.queue_open;
                cx.notify();
            }))
            .on_action(cx.listener(|w, _: &OpenCommandPalette, window, cx| w.open_palette(window, cx)))
            .on_action(cx.listener(|w, _: &ShowShortcuts, window, cx| w.open_shortcuts(window, cx)))
            .on_action(
                cx.listener(|_, _: &ShowWelcome, window, cx| crate::ui::shell::welcome::open_welcome(cx.entity().downgrade(), window, cx)),
            )
            .on_action(cx.listener(|_, _: &ClearFolderHistory, _, cx| crate::ui::browser::folder_history::clear(cx)))
            .on_action(
                cx.listener(|_, _: &ClearShelf, _, cx| crate::ui::stack::shelf::update_shelf(cx, wayfold_core::store::shelf::Shelf::clear)),
            )
            .on_action(cx.listener(|w, _: &UndoShelf, _, cx| {
                if !crate::ui::stack::shelf::undo_shelf(cx) {
                    w.notify_status("Nothing to undo on the shelf", cx);
                }
            }))
            .on_action(cx.listener(|_, _: &ToggleTheme, _, cx| {
                Settings::update(cx, Settings::toggle_theme);
                theme::apply(cx);
                cx.notify();
            }))
            .on_action(cx.listener(|w, _: &ModeGlide, _, cx| w.choose_mode(Mode::Glide, cx)))
            .on_action(cx.listener(|w, _: &ModeFrame, _, cx| w.choose_mode(Mode::Frame, cx)))
            .on_action(cx.listener(|w, _: &ModeStack, _, cx| w.choose_mode(Mode::Stack, cx)))
            .on_action(cx.listener(|_, _: &ToggleFolderGroups, _, cx| Settings::update(cx, |s| s.group_folders = !s.group_folders)))
            .on_action(cx.listener(|w, _: &ToggleFoldersGroup, _, cx| w.toggle_shown_group(FileGroup::Folders, cx)))
            .on_action(cx.listener(|w, _: &ToggleFilesGroup, _, cx| w.toggle_shown_group(FileGroup::Files, cx)))
            .on_action(cx.listener(|w, _: &OpenSettings, window, cx| crate::ui::settings::open_settings(w, window, cx)))
            .on_action(cx.listener(|_, _: &About, window, cx| crate::ui::shell::about::open_about(window, cx)))
            .on_action(cx.listener(|_, _: &ToggleShellIntegration, window, cx| {
                Settings::update(cx, |s| s.shell_integration = !s.shell_integration);
                let on = cx.global::<Settings>().shell_integration;
                window.push_notification(crate::terminal_view::shell_integration_notice(on), cx);
            }))
    }

    /// RD-15: the panes change sides with their tabs and lists; the active tab stays active, now on the other side.
    fn swap_panes(&mut self, cx: &mut Context<Self>) {
        if self.panes.len() < 2 {
            return;
        }
        self.panes.swap(0, 1);
        self.pane_focus.swap(0, 1);
        self.active_pane = 1 - self.active_pane;
        if let Some(term) = &self.terminal {
            term.update(cx, |t, cx| t.set_binding_label(format!("Pane {}", self.active_pane + 1).into(), cx));
        }
        self.after_location_change(cx);
    }

    /// RD-15: the other pane shows the active tab's folder; an Overview shows none.
    fn same_folder_in_other_pane(&mut self, cx: &mut Context<Self>) {
        if self.panes.len() < 2 || self.tab().overview {
            return;
        }
        self.navigate_pane(1 - self.active_pane, self.tab().location.clone(), cx);
    }

    fn close_pane(&mut self, ix: usize, cx: &mut Context<Self>) {
        self.panes.remove(ix);
        self.pane_focus.remove(ix);
        self.active_pane = 0;
        if let Some(term) = &self.terminal {
            term.update(cx, |t, cx| t.set_binding_label(format!("Pane {}", self.active_pane + 1).into(), cx));
        }
        self.after_location_change(cx);
    }

    pub fn toggle_split(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.panes.len() == 1 {
            let loc = self.tab().location.clone();
            let mut p = Pane::new(loc);
            p.tab_mut().view = self.tab().view;
            self.panes.push(p);
            self.pane_focus.push(cx.focus_handle());
            self.after_location_change(cx);
            self.activate_pane(1, window, cx);
        } else {
            self.close_pane(1, cx);
            self.focus_browser(window, cx);
        }
    }

    /// The terminal panel keeps its own copy of the opt-in; Settings, the palette and the header
    /// button all change the `Settings` global (spec 10 R8).
    fn sync_shell_integration(&mut self, cx: &mut Context<Self>) {
        let on = cx.global::<Settings>().shell_integration;
        if let Some(t) = &self.terminal {
            t.update(cx, |t, cx| t.set_shell_integration(on, cx));
        }
    }

    /// New shells start in the browser's folder: through a symlink into a share, that is `wp-net` work.
    pub(crate) fn pick_terminal_pool(&self, cx: &mut Context<Self>) {
        if let Some(term) = &self.terminal {
            term.update(cx, |t, _| t.pick_start_pool(|path| self.pool_for(path)));
        }
    }

    /// Hides or shows the whole sidebar; a hidden sidebar hands its keyboard focus to the file list.
    pub fn toggle_sidebar(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let hide = !self.prefs.sidebar_hidden;
        self.update_prefs(cx, |p| p.sidebar_hidden = hide);
        self.leave_hidden_sidebar(window, cx);
        cx.notify();
    }

    /// A hidden sidebar must not keep the keyboard focus: it moves to the active pane.
    fn leave_hidden_sidebar(&self, window: &mut Window, cx: &mut App) {
        if self.prefs.sidebar_hidden && window.context_stack().iter().any(|c| c.contains(SIDEBAR)) {
            self.focus_browser(window, cx);
        }
    }

    pub fn toggle_terminal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let loc = self.tab().location.clone();
        self.set_terminal_open(!self.terminal_open, loc, window, cx);
    }

    /// Shows or hides the terminal; a panel created now starts in `start`.
    pub(crate) fn set_terminal_open(&mut self, open: bool, start: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        self.terminal_open = open;
        if self.terminal_open && self.terminal.is_none() {
            let panel = cx.new(|cx| TerminalPanel::new(start, window, cx));
            self._subscriptions.push(cx.subscribe_in(&panel, window, |w, _, ev: &TerminalPanelEvent, window, cx| match ev {
                TerminalPanelEvent::Hide => {
                    // A shell that exits while the pane is hidden must not take the keyboard from a dialog.
                    if std::mem::take(&mut w.terminal_open) {
                        w.focus_browser(window, cx);
                    }
                    cx.notify();
                }
                TerminalPanelEvent::CwdChanged(p) => {
                    // No is_dir here: it can block on a stalled mount; the async load reports errors.
                    if *p != w.tab().location {
                        // Two-way mode: update the bound pane; the panel suppresses the echo.
                        let p = p.clone();
                        w.tag_filter = None;
                        let moved = w.tab_mut().navigate(p.clone());
                        w.path_editing = false;
                        w.refresh_visible(cx);
                        if moved {
                            w.update_prefs(cx, |prefs| prefs.push_recent(p));
                        } else {
                            w.save_session(cx);
                        }
                        cx.notify();
                    }
                }
                TerminalPanelEvent::ShowFolder(p) => w.navigate(p.clone(), cx),
                TerminalPanelEvent::ShowAgentChanges => w.agent_changes_dialog(window, cx),
                // An automatic jump never throws away a search the user is in.
                TerminalPanelEvent::AgentFolder(p) => {
                    if !w.search.active_for(w.tab().id) {
                        w.navigate(p.clone(), cx);
                    }
                }
                TerminalPanelEvent::AgentSession { session, agent } => w.on_agent_session(*session, agent.as_ref(), cx),
                TerminalPanelEvent::AgentBadge(badge) => {
                    w.terminal_badge.clone_from(badge);
                    cx.notify();
                }
                // Marked when shown, like the key preset question: once ever, also after a restart.
                // Stays until dismissed: a tip that hides after 5 s is easily missed.
                TerminalPanelEvent::SyncTip { integration_on } => {
                    if !cx.global::<Settings>().sync_tip_shown {
                        Settings::update(cx, |s| s.sync_tip_shown = true);
                        let text =
                            if *integration_on { crate::terminal_view::SYNC_TIP_INDEPENDENT } else { crate::terminal_view::SYNC_TIP };
                        window.push_notification(Notification::new().message(text).autohide(false), cx);
                    }
                }
            }));
            let integration = cx.global::<Settings>().shell_integration;
            panel.update(cx, |t, cx| {
                t.set_shell_integration(integration, cx);
                t.set_binding_label(format!("Pane {}", self.active_pane + 1).into(), cx);
            });
            self.terminal = Some(panel);
            self.pick_terminal_pool(cx);
        }
        if !self.terminal_open {
            self.focus_browser(window, cx);
        } else if let Some(t) = &self.terminal {
            let f = t.focus_handle(cx);
            window.focus(&f, cx);
        }
        cx.notify();
    }

    /// Back (`forward` false) or Forward in the active tab's history.
    pub fn go_in_history(&mut self, forward: bool, cx: &mut Context<Self>) {
        let moved = if forward { self.tab_mut().go_forward() } else { self.tab_mut().go_back() };
        if moved {
            self.after_location_change(cx);
        }
    }

    pub fn set_view(&mut self, v: ViewMode, cx: &mut Context<Self>) {
        self.tab_mut().view = v;
        self.forget_hidden_rows();
        self.refresh_visible(cx);
        self.remember_folder_view(cx);
        cx.notify();
    }

    pub fn column_visible(&self, name: &str) -> bool {
        !self.prefs.hidden_columns.iter().any(|c| c == name)
    }

    /// The user turned column `name` on in the view options, so a narrow pane keeps it (R14).
    pub fn column_chosen(&self, name: &str) -> bool {
        self.prefs.chosen_columns.iter().any(|c| c == name)
    }

    /// Hides column `name` if the active pane shows it; otherwise turns it on, so even a pane too narrow for it
    /// shows it at once (R14).
    fn toggle_column(&mut self, name: &str, window: &Window, cx: &mut Context<Self>) {
        let hide = crate::ui::browser::shows_column(self, self.active_pane, name, window, cx);
        let chosen = self.column_chosen(name);
        self.update_prefs(cx, |p| {
            if hide {
                p.hidden_columns.push(name.to_string());
                p.chosen_columns.retain(|c| c != name);
            } else {
                p.hidden_columns.retain(|c| c != name);
                if !chosen {
                    p.chosen_columns.push(name.to_string());
                }
            }
        });
        cx.notify();
    }

    pub fn set_sort(&mut self, key: SortKey, cx: &mut Context<Self>) {
        let s = &mut self.tab_mut().sort;
        if s.key == key {
            s.ascending = !s.ascending;
        } else {
            s.key = key;
            s.ascending = key == SortKey::Name || key == SortKey::Kind;
        }
        self.remember_folder_view(cx);
        self.scroll_cursor_into_view(cx);
    }

    /// Compact rows or the text size moved every row: a tab whose cursor row was in view scrolls it back into
    /// view; a tab scrolled away from its cursor keeps its top row. Icon tiles keep their size.
    fn keep_cursors_on_row_height_change(&mut self, cx: &App) {
        let row_h = theme::file_row_h(cx.global::<Settings>());
        let old_h = self.file_row_h;
        if row_h == old_h {
            return;
        }
        self.file_row_h = row_h;
        for t in self.panes.iter().flat_map(|p| &p.tabs).filter(|t| t.view != ViewMode::Icons) {
            let handle = match self.cursor_scroll(t) {
                Some(TabScroll::Uniform(h)) => Some(h),
                _ => None,
            };
            match handle.filter(|h| !self.cursor_was_in_view(t, h, old_h)) {
                Some(h) => {
                    let base = &h.0.borrow().base_handle;
                    let offset = base.offset();
                    base.set_offset(point(offset.x, offset.y * (row_h / old_h)));
                }
                None => {
                    self.scroll_reveal.borrow_mut().entry(t.id).or_insert(ScrollStrategy::Nearest);
                }
            }
        }
    }

    /// Whether `t`'s cursor row was at least partly in `handle`'s viewport at row height `row_h`. True before
    /// the first layout, so a fresh tab still reveals its cursor.
    fn cursor_was_in_view(&self, t: &Tab, handle: &UniformListScrollHandle, row_h: f32) -> bool {
        let state = handle.0.borrow();
        let Some(viewport) = state.last_item_size.map(|s| s.item.height.to_f64() as f32) else { return true };
        let Some(ix) = t.cursor.as_ref().and_then(|c| self.rows_for(t).iter().position(|e| &e.path == c)) else { return false };
        let top = self.scroll_item(t, ix) as f32 * row_h;
        let scrolled = -(state.base_handle.offset().y.to_f64() as f32);
        top + row_h > scrolled && top < scrolled + viewport
    }

    /// After a re-sort the cursor keeps its entry, but its row may now be off screen.
    fn scroll_cursor_into_view(&mut self, cx: &mut Context<Self>) {
        self.move_cursor_with(cx, |_, _| {});
    }

    fn move_cursor(&mut self, delta: isize, extend: bool, cx: &mut Context<Self>) {
        self.move_cursor_with(cx, |t, rows| t.move_cursor(rows, delta, extend));
    }

    /// ↑/↓: one row, or in icons view one line of tiles in the same column.
    fn vertical_move(&mut self, down: bool, extend: bool, cx: &mut Context<Self>) {
        let delta = match self.tab().view {
            ViewMode::Icons => self.icon_line_delta(down),
            _ if down => 1,
            _ => -1,
        };
        self.move_cursor(delta, extend, cx);
    }

    fn move_to_edge(&mut self, last: bool, extend: bool, cx: &mut Context<Self>) {
        self.move_cursor_with(cx, |t, rows| t.move_to_edge(rows, last, extend));
    }

    fn move_page(&mut self, down: bool, extend: bool, cx: &mut Context<Self>) {
        let page = self.visible_page_rows(cx);
        let page = self.pocket_page(page, down).unwrap_or(page);
        self.move_cursor_with(cx, |t, rows| t.move_page(rows, page, down, extend));
    }

    /// Entries that fit the active tab's viewport, taken from its last layout: list rows, or whole
    /// tile rows in icons view so the cursor keeps its column.
    fn visible_page_rows(&self, cx: &App) -> usize {
        if self.tab().view == ViewMode::Icons
            && let Some(list) = self.icon_lists.get(&self.tab().id).filter(|l| l.viewport_height() > px(0.))
        {
            let line = self
                .tab()
                .cursor
                .as_ref()
                .and_then(|c| self.rows().iter().position(|e| &e.path == c))
                .map(|ix| self.display_line(self.tab(), ix));
            let lines = (list.viewport_height() / list.line_height(line.unwrap_or(0))) as usize;
            return lines.max(1) * self.icons_per_line(self.tab());
        }
        let viewport = self.scroll.get(&self.tab().id).and_then(|h| h.0.borrow().last_item_size);
        // shortcut: columns reuse the last list/icon viewport (or 10 before any layout), which may be
        // stale, and column lists don't scroll the cursor into view; group-by-kind headers count as
        // rows, so a grouped page is a little short. Track column sizes if that ever matters.
        let Some(height) = viewport.map(|s| s.item.height.to_f64() as f32) else { return 10 };
        (height / theme::file_row_h(cx.global::<Settings>())) as usize
    }

    /// The handle that scrolls the tab's cursor row: in columns view the current folder's column.
    pub(crate) fn cursor_scroll(&self, t: &Tab) -> Option<TabScroll> {
        match t.view {
            ViewMode::Icons => self.icon_lists.get(&t.id).cloned().map(TabScroll::Icons),
            ViewMode::List => self.scroll.get(&t.id).cloned().map(TabScroll::Uniform),
            ViewMode::Columns => {
                let columns = self.column_scroll.borrow();
                columns.get(&t.id).filter(|(dir, _)| *dir == t.location).map(|(_, h)| TabScroll::Uniform(h.clone()))
            }
        }
    }

    /// Applies a cursor move to the active tab, then keeps the cursor row visible.
    pub(crate) fn move_cursor_with(&mut self, cx: &mut Context<Self>, mv: impl FnOnce(&mut Tab, &[&Entry])) {
        self.preview.candidate = None;
        let mut t = self.tab().clone();
        let rows = self.rows_for(&t);
        mv(&mut t, &rows);
        let item = t.cursor.as_ref().and_then(|c| rows.iter().position(|e| &e.path == c)).map(|ix| self.scroll_item(&t, ix));
        let view = t.view;
        *self.tab_mut() = t;
        if let (Some(item), Some(h)) = (item, self.cursor_scroll(self.tab())) {
            h.scroll_to_item(item, ScrollStrategy::Nearest);
        }
        if view == ViewMode::Columns {
            self.refresh_visible(cx);
        }
        cx.notify();
    }

    /// Left/right: in columns view move between columns; in icons view move by one tile; in list view
    /// expand, collapse and walk the folder tree (on a Stack pocket: step between pockets).
    fn horizontal_move(&mut self, dir: isize, cx: &mut Context<Self>) {
        match self.tab().view {
            ViewMode::Icons => self.move_cursor(dir, false, cx),
            ViewMode::Columns => {
                if dir < 0 {
                    if let Some(p) = wfs::parent_dir(&self.tab().location).map(Path::to_path_buf) {
                        self.navigate(p, cx);
                    }
                } else if let Some(e) = self.focused_entry().filter(|e| e.is_dir()) {
                    self.navigate(e.path.clone(), cx);
                    let rows = self.rows();
                    if let Some(first) = rows.first().map(|e| e.path.clone()) {
                        self.tab_mut().select_only(&first);
                    }
                }
            }
            ViewMode::List => match self.pocket_step(dir > 0) {
                Some(pocket) => self.move_cursor_with(cx, |t, _| t.select_only(&pocket)),
                None => crate::ui::browser::tree_arrow(self, dir > 0, cx),
            },
        }
    }

    /// The scroll list item that shows row `ix`: icon lines hold several tiles, and grouped views
    /// have heading items between the rows.
    fn scroll_item(&self, tab: &Tab, ix: usize) -> usize {
        match tab.view {
            ViewMode::Columns => ix,
            _ => self.display_line(tab, ix),
        }
    }

    /// T-377: scrolls a tab's cursor row into view with `handle` when a reveal is pending. The reveal
    /// waits while the row is not listed yet, and ends without a cursor or once the folder is listed.
    pub(crate) fn reveal_pending_cursor(&self, t: &Tab, handle: &TabScroll) {
        let Some(strategy) = self.scroll_reveal.borrow().get(&t.id).copied() else {
            return;
        };
        let row = t.cursor.as_ref().and_then(|c| self.rows_for(t).iter().position(|e| &e.path == c));
        if let Some(ix) = row {
            handle.scroll_to_item(self.scroll_item(t, ix), strategy);
        }
        let loading = self.cache.get(&t.location).is_none_or(|l| l.loading);
        if row.is_some() || t.cursor.is_none() || !loading {
            self.scroll_reveal.borrow_mut().remove(&t.id);
        }
    }

    /// Type-to-select (N05): letters typed within 1 s accumulate.
    pub fn type_to_select(&mut self, ch: &str, cx: &mut Context<Self>) {
        let now = Instant::now();
        if now.duration_since(self.type_buffer.1) > Duration::from_secs(1) {
            self.type_buffer.0.clear();
        }
        self.type_buffer.0.push_str(ch);
        self.type_buffer.1 = now;
        let prefix = self.type_buffer.0.clone();
        let mut t = self.tab().clone();
        let rows = self.rows_for(&t);
        if t.type_select(&rows, &prefix) {
            let ix = t.cursor.as_ref().and_then(|c| rows.iter().position(|e| &e.path == c));
            if let (Some(ix), Some(h)) = (ix, self.cursor_scroll(&t)) {
                h.scroll_to_item(self.scroll_item(&t, ix), ScrollStrategy::Center);
            }
            *self.tab_mut() = t;
            cx.notify();
        }
    }

    pub fn add_favorite(&mut self, cx: &mut Context<Self>) {
        let target =
            self.selected_entries().into_iter().find(|e| e.is_dir()).map(|e| e.path).unwrap_or_else(|| self.tab().location.clone());
        // Home always has its own row on top (TH-Q7).
        if target != self.home && !self.prefs.favorites.contains(&target) {
            self.update_prefs(cx, |p| p.favorites.push(target));
        }
        cx.notify();
    }

    /// Finder's standard tag for an English key ("Blue"), as read at startup (D-3).
    pub fn standard_tag(&self, english: &str) -> Option<&wfs::tags::Tag> {
        self.standard_tags.iter().find(|(key, _)| *key == english).map(|(_, tag)| tag)
    }

    /// Shown name of a tag filter key: Finder's localized name for a standard tag, else the key.
    pub fn tag_label(&self, key: &str) -> String {
        self.standard_tag(key).map_or_else(|| key.to_owned(), |t| t.name.clone())
    }

    /// Sidebar tag filter (v0.3): Spotlight query scoped to home, scan fallback.
    pub fn toggle_tag_filter(&mut self, tag: &str, cx: &mut Context<Self>) {
        self.leave_overview(cx);
        if self.tag_filter.as_deref() == Some(tag) {
            self.tag_filter = None;
            self.search.clear();
            self.forget_hidden_rows();
        } else {
            self.tag_filter = Some(tag.to_string());
            crate::ui::browser::search::start_tag_search(self, tag.to_string(), cx);
        }
        cx.notify();
    }

    /// NW-101: asks before the x removes favorite `path` (shown as `name`); Return removes, Escape keeps it.
    pub fn confirm_remove_favorite(&mut self, path: PathBuf, name: String, window: &mut Window, cx: &mut Context<Self>) {
        let workspace = cx.entity().downgrade();
        let title = crate::ui::shell::chrome::confirm_remove_favorite_title(&name);
        dialog_chrome::open_alert(window, cx, move |alert, _, _| {
            let (workspace, path) = (workspace.clone(), path.clone());
            alert.confirm().title(title.clone()).description("The folder itself is not deleted.").ok_text("Remove").on_ok(
                move |_, _, cx| {
                    workspace.update(cx, |w, cx| w.remove_favorite(&path, cx)).ok();
                    true
                },
            )
        });
    }

    pub fn remove_favorite(&mut self, path: &Path, cx: &mut Context<Self>) {
        // Removes the sidebar reference only; the folder is untouched.
        self.update_prefs(cx, |p| p.favorites.retain(|f| f != path));
        cx.notify();
    }

    /// A palette folder pick: one that is no longer a folder is forgotten (FW-20).
    fn go_to_history_folder(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        if self.history_folder_exists(&path, cx) {
            self.navigate(path, cx);
        }
    }

    /// Whether a picked history folder is still a folder; one that is not is forgotten with a notice.
    pub(crate) fn history_folder_exists(&mut self, path: &Path, cx: &mut Context<Self>) -> bool {
        // A server folder is checked by its listing, not here.
        if wfs::is_virtual(path) || path.is_dir() {
            return true;
        }
        crate::ui::browser::folder_history::forget(path, cx);
        self.notify_status(format!("Not found: {}", path.display()), cx);
        false
    }

    fn open_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        use crate::ui::browser::folder_history::{commands_first, palette_hits};
        use crate::ui::browser::search::Scope;
        use crate::ui::browser::{MENU_HEADER_MAX_CHARS, shorten_middle};
        use gpui_kit::component::command::{Command, CommandGroup, CommandItem, CommandState};
        enum Pick {
            Command(usize),
            Folder(PathBuf),
            /// NW-04: a file name search, `Recursive` in the tab's folder or `Spotlight` in home.
            Search(Scope),
        }
        let state = cx.new(|cx| CommandState::new(window, cx));
        let external = external_app_commands(cx.global::<Settings>(), crate::ui::remote::ssh_label(self.tab(), cx));
        let commands: Vec<(SharedString, Box<dyn Action>)> = palette_commands()
            .into_iter()
            .map(|(label, action)| (crate::ui::remote::trash_item_label(self.tab(), label.into(), action.as_ref()), action))
            .chain(external.into_iter().map(|(label, _, action)| (label, action)))
            .collect();
        let labels: std::rc::Rc<Vec<SharedString>> = std::rc::Rc::new(commands.iter().map(|(l, _)| l.clone()).collect());
        let actions: std::rc::Rc<Vec<Box<dyn Action>>> = std::rc::Rc::new(commands.into_iter().map(|(_, a)| a).collect());
        // A command goes back to where the palette was opened: the list, or the disk usage view (TH-25).
        let focus = match self.disk_usage.as_ref().filter(|_| self.disk_usage_shown) {
            Some(view) => view.focus_handle(cx),
            None => self.pane_focus[self.active_pane].clone(),
        };
        let folder: SharedString = display_name(&self.tab().location).into();
        let workspace = cx.entity().downgrade();
        let first = std::cell::Cell::new(true);
        dialog_chrome::open(window, cx, move |dialog, window, cx| {
            // Without focus in the search field, typing goes nowhere and Return only closes the dialog.
            if first.replace(false) {
                state.focus_handle(cx).focus(window, cx);
            }
            let state = state.clone();
            let labels = labels.clone();
            let actions = actions.clone();
            let focus = focus.clone();
            let folder = folder.clone();
            let workspace = workspace.clone();
            dialog.close_button(false).p_0().w(px(520.)).content(move |content, window, cx| {
                // Filtered here, not by the palette: folder hits match fuzzily, commands by plain text.
                let typed = state.read(cx).query(cx).trim().to_owned();
                let query = typed.to_lowercase();
                let matched: Vec<usize> = (0..labels.len()).filter(|&i| labels[i].to_lowercase().contains(&query)).collect();
                let folders: Vec<Pick> = palette_hits(&query, cx).into_iter().map(Pick::Folder).collect();
                let searches: Vec<Pick> =
                    if typed.is_empty() { vec![] } else { vec![Pick::Search(Scope::Recursive), Pick::Search(Scope::Spotlight)] };
                let shown_query = shorten_middle(&typed, MENU_HEADER_MAX_CHARS);
                let label = |pick: &Pick| -> SharedString {
                    match pick {
                        Pick::Command(i) => labels[*i].clone(),
                        Pick::Folder(path) => wfs::display_path(&crate::demo::shown_location(path)).into(),
                        Pick::Search(Scope::Spotlight) => format!("Files named “{shown_query}” everywhere").into(),
                        Pick::Search(_) => format!("Files named “{shown_query}” in {folder}").into(),
                    }
                };
                let item = |pick: &Pick| {
                    let text = label(pick);
                    let item = CommandItem::new().label(text.clone());
                    // The browser's key, as the menus show it; the row sets no action, so it would show none.
                    let key = match pick {
                        Pick::Command(i) => crate::ui::shell::shortcuts::key_in(actions[*i].as_ref(), &focus, window),
                        _ => None,
                    };
                    let spotlight = matches!(pick, Pick::Search(Scope::Spotlight));
                    if key.is_none() && !spotlight {
                        return item;
                    }
                    item.child(move |_, cx| {
                        gpui_kit::component::h_flex()
                            .flex_1()
                            .items_center()
                            .gap_2()
                            .child(div().flex_1().min_w_0().truncate().child(text.clone()))
                            .when(spotlight, |row| row.child(div().flex_none().text_color(theme::palette(cx).muted).child("Spotlight")))
                            .children(key.clone().map(gpui_kit::component::kbd::Kbd::new))
                    })
                };
                let mut palette = Command::new(&state).bordered(false).filterable(false).placeholder("Type a command or folder…");
                let picks: Vec<Vec<Pick>> = if folders.is_empty() && searches.is_empty() {
                    let commands: Vec<Pick> = matched.into_iter().map(Pick::Command).collect();
                    palette = palette.items(commands.iter().map(item));
                    vec![commands]
                } else {
                    let matched_labels: Vec<&str> = matched.iter().map(|&i| labels[i].as_ref()).collect();
                    let commands_lead = commands_first(&query, &matched_labels);
                    let commands: Vec<Pick> = matched.into_iter().map(Pick::Command).collect();
                    let mut groups = vec![("Commands", commands), ("Go to folder", folders)];
                    if !commands_lead {
                        groups.reverse();
                    }
                    // Last whatever leads, so Return on a typed command or folder is never taken over.
                    groups.push(("Search", searches));
                    groups.retain(|(_, picks)| !picks.is_empty());
                    for (heading, picks) in &groups {
                        palette = palette.group(CommandGroup::new().label(*heading).items(picks.iter().map(item)));
                    }
                    groups.into_iter().map(|(_, picks)| picks).collect()
                };
                let actions = actions.clone();
                let focus = focus.clone();
                let workspace = workspace.clone();
                content.child(palette.on_confirm(move |ix, window, cx| {
                    let Some(pick) = picks.get(ix.section).and_then(|s| s.get(ix.row)) else { return };
                    window.close_dialog(cx);
                    // Focus first, so the handlers there receive a dispatched action.
                    window.focus(&focus, cx);
                    match pick {
                        Pick::Command(i) => window.dispatch_action(actions[*i].boxed_clone(), cx),
                        Pick::Folder(path) => {
                            let path = path.clone();
                            let _ = workspace.update(cx, |w, cx| {
                                w.show_browser(window, cx);
                                w.go_to_history_folder(path, cx);
                            });
                        }
                        Pick::Search(scope) => {
                            let (scope, query) = (*scope, typed.clone());
                            let _ = workspace.update(cx, |w, cx| {
                                w.show_browser(window, cx);
                                let root = if scope == Scope::Spotlight { w.home.clone() } else { w.tab().location.clone() };
                                crate::ui::browser::search::run_search_with(w, query, scope, root, cx);
                            });
                        }
                    }
                }))
            })
        });
    }

    fn open_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        crate::ui::browser::search::open_search_dialog(self, self.search.scope, window, cx);
    }
}

impl Render for Workspace {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.drop_unwanted_thumbnails(window);
        self.pockets.borrow_mut().start_frame();
        // TH-25: whatever moves the focus to a hidden list (palette, closing the terminal, a workspace switch)
        // brings the panes back, so the focus never sits on a list nobody sees.
        if self.disk_usage_shown && self.pane_focus.iter().any(|f| f.is_focused(window)) {
            self.disk_usage_shown = false;
        }
        // TH-21: the slider can vanish without Escape (unpin, mode switch, a non-image): its keys go back to the list.
        if !self.wiping() && self.wipe_focus.is_focused(window) {
            self.wipe_focus_parked = self.pin.as_ref().is_some_and(|pin| pin.wipe);
            self.focus_browser(window, cx);
        } else if self.wipe_focus_parked && self.wiping() {
            // Back with its image: the keys return to the slider unless the user went elsewhere meanwhile.
            self.wipe_focus_parked = false;
            if self.pane_focus[self.active_pane].is_focused(window) {
                window.focus(&self.wipe_focus, cx);
            }
        } else if !self.pin.as_ref().is_some_and(|pin| pin.wipe) {
            self.wipe_focus_parked = false;
        }
        self.sync_view_menu(window, cx);
        crate::ui::shell::chrome::render_workspace(self, window, cx)
    }
}

impl Workspace {
    /// Saves `mode` unless it is the current one already (`Settings::update` repaints every window). Frame and
    /// Stack work in the inspector, so this window opens it where a preview is allowed.
    pub(crate) fn choose_mode(&mut self, mode: Mode, cx: &mut Context<Self>) {
        if cx.global::<Settings>().mode != mode {
            Settings::update(cx, |s| s.mode = mode);
        }
        if mode != Mode::Glide && !self.preview_open && crate::ui::remote::refusal(self, &TogglePreview).is_none() {
            self.set_preview_open(true, cx);
        }
    }
}
