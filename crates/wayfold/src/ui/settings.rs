//! Settings dialog (spec 10, T3): tabs General, Browser, Compression, Appearance. General holds the
//! start folder (T6) and the "Default file manager" section of spec 09 (T5); the other sections live in
//! `tabs`.

pub mod saved_workspaces;
pub mod tabs;

use crate::app::settings_model::Settings;
use crate::app::state::resolve_input;
use crate::ui::browser::icon;
use crate::ui::shell::dialog_chrome::{self, as_primary, footer, primary_button};
use crate::ui::shell::theme::{BASE_FONT_SIZE, SHORT_WINDOW_H, palette};
use crate::ui::shell::workspace::Workspace;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::InputState;
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::{Disableable as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::cell::Cell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, LazyLock};
use std::time::Duration;
use wayfold_core::pool;
use wayfold_core::terminal::available_shells;

pub(crate) mod background;
use background::BackgroundNote;

/// T-538: room for labels and hints beside the controls; fits the smallest main window (760 pt).
const SETTINGS_W: f32 = 720.;
/// The body's height in a roomy window; smaller windows give it less (`body_height`).
const BODY_MAX_H: f32 = 520.;
const BODY_MIN_H: f32 = 160.;
/// Everything around the body in rems: window margins, title, tab strip, footer and the dialog's padding.
const BODY_FRAME_REMS: f32 = 22.;
/// A short window (TH-17 M6): the dialog keeps this margin to the window's top and bottom edge, and its tab strip is
/// one text row.
const SHORT_MARGIN: f32 = 16.;
const SHORT_TABS_H: f32 = 36.;
/// Everything around the body in a short window: margins, tab row and the dialog's padding in points, title, footer
/// and gaps in rems (measured in th17_settings_in_the_smallest_window_keep_room_for_their_content).
const SHORT_FRAME_PX: f32 = 94.;
const SHORT_FRAME_REMS: f32 = 5.;
const COPIED_FOR: Duration = Duration::from_secs(2);
/// Matches `CFBundleIdentifier` in scripts/package-app.sh; used when not running from the bundle.
const WAYFOLD_BUNDLE_ID: &str = "dev.wayfold.Wayfold";
static OWN_BUNDLE_ID: LazyLock<String> =
    LazyLock::new(|| wayfold_core::platform::own_bundle_id().unwrap_or_else(|| WAYFOLD_BUNDLE_ID.to_string()));
const RESTORE_COMMAND: &str = "defaults delete -g NSFileViewer";
const HELP_BODY: &str = "macOS 27 does not let apps change which app opens folders, so folders you double-click in Finder, the Dock and the Desktop still open in Finder. This setting sends \"Show in Finder\" from other apps to WayFold. Finder still handles open and save dialogs.";
const NO_BUNDLE_REASON: &str = "Only the installed WayFold.app can become the default; this copy does not run from an app bundle.";
pub(crate) const LABEL_COPY: &str = "Copy the Terminal command to go back to Finder";

/// The macOS 27 limit in one sentence: the first one of `HELP_BODY`.
pub(crate) fn macos_limit() -> &'static str {
    HELP_BODY.split_inclusive(". ").next().map_or(HELP_BODY, str::trim_end)
}

type WriteViewer = dyn Fn(Option<&str>) -> bool;
type AppPath = dyn Fn(&str) -> Option<PathBuf> + Send + Sync;

/// Reads and changes the global `NSFileViewer` default (spec 09, R7). Tests get a fake (R4: never the real setting).
#[derive(Clone)]
pub struct HandlerIo {
    /// The bundle id in `NSFileViewer`; `None` when unset, which means Finder.
    pub read: Rc<dyn Fn() -> Option<String>>,
    /// Sets the bundle id, or removes the key with `None`; false when the write failed.
    pub write: Rc<WriteViewer>,
    /// Where the app with a bundle id is installed, for its display name. A LaunchServices lookup:
    /// runs on `pool::local()`, never on the UI thread.
    pub app_path: Arc<AppPath>,
    /// WayFold's own .app; `None` outside a bundle (cargo run), where no installed WayFold may exist.
    pub own_bundle: Option<PathBuf>,
}

#[cfg(not(test))]
pub(crate) fn handler_io() -> HandlerIo {
    use wayfold_core::platform;
    HandlerIo {
        read: Rc::new(platform::file_viewer),
        write: Rc::new(platform::set_file_viewer),
        app_path: Arc::new(platform::app_for_bundle_id),
        own_bundle: std::env::current_exe().ok().as_deref().and_then(bundle_of),
    }
}

#[cfg(test)]
thread_local! {
    static TEST_IO: std::cell::RefCell<Option<HandlerIo>> = const { std::cell::RefCell::new(None) };
}

/// Test builds never reach the platform: without an installed fake, the key is unset (Finder) and writes fail.
#[cfg(test)]
pub(crate) fn handler_io() -> HandlerIo {
    TEST_IO.with(|io| io.borrow().clone()).unwrap_or_else(|| HandlerIo {
        read: Rc::new(|| None),
        write: Rc::new(|_| false),
        app_path: Arc::new(|_| None),
        own_bundle: None,
    })
}

/// Installs (or with `None` removes) the fake the next Settings dialog on this thread uses.
#[cfg(test)]
pub(crate) fn use_test_handler_io(io: Option<HandlerIo>) {
    TEST_IO.with(|t| *t.borrow_mut() = io);
}

pub(crate) use wayfold_core::platform::bundle_of;

/// Display name of the `NSFileViewer` app: unset is Finder; else the installed bundle's file stem,
/// e.g. `Path Finder`, or the bundle id itself when that app is not installed.
pub(crate) fn viewer_name(bundle_id: Option<&str>, app_path: &dyn Fn(&str) -> Option<PathBuf>) -> String {
    let Some(id) = bundle_id else { return "Finder".to_string() };
    if is_wayfold(Some(id)) {
        return "WayFold".to_string();
    }
    app_path(id).as_deref().and_then(Path::file_stem).map_or_else(|| id.to_string(), |s| s.to_string_lossy().into_owned())
}

/// Bundle ids compare without case, as LaunchServices does. Copies such as "WayFold 2.app" share the
/// id, so Restore never stores WayFold as the app to go back to (self-loop rule).
pub(crate) fn is_wayfold(bundle_id: Option<&str>) -> bool {
    bundle_id.is_some_and(|id| id.eq_ignore_ascii_case(&OWN_BUNDLE_ID))
}

/// `NSFileViewer` after a change of the default file manager.
pub(crate) struct ViewerChange {
    pub handler: Option<String>,
    /// The write failed or did not read back as the target.
    pub failed: bool,
}

/// Makes WayFold the default file manager (Settings and the welcome sheet). Stores `current`, the exact
/// value before, unset included, in the window's prefs, so Restore puts back just that.
pub(crate) fn make_default_viewer(
    io: &HandlerIo,
    current: Option<String>,
    workspace: &WeakEntity<Workspace>,
    cx: &mut App,
) -> ViewerChange {
    let _ = workspace.update(cx, |w, cx| w.update_prefs(cx, |p| p.previous_file_viewer = current));
    write_viewer(io, Some(OWN_BUNDLE_ID.clone()))
}

/// The write is synchronous; success means it reached disk and reads back as the target.
fn write_viewer(io: &HandlerIo, target: Option<String>) -> ViewerChange {
    let written = (io.write)(target.as_deref());
    let handler = (io.read)();
    ViewerChange { failed: !written || handler != target, handler }
}

pub(crate) fn label_make(current: &str) -> String {
    format!("Make WayFold the default file manager. \"Show in Finder\" currently opens {current}.")
}

pub(crate) fn label_restore(previous: &str) -> String {
    format!("Restore {previous} as the default file manager. \"Show in Finder\" currently opens WayFold.")
}

pub(crate) fn label_help_toggle(expanded: bool) -> &'static str {
    if expanded { "About this setting, expanded" } else { "About this setting, collapsed" }
}

/// What the "Default file manager" row shows: the States table of spec 09 (Design T5).
#[derive(Debug, PartialEq)]
pub(crate) struct HandlerRow {
    /// Name after `"Show in Finder" opens:`.
    pub current: String,
    pub button: String,
    pub button_label: String,
    pub primary: bool,
    pub enabled: bool,
    /// Warning line after a change that did not take effect.
    pub failure: Option<String>,
    /// Why the button is disabled when no change is running.
    pub reason: Option<&'static str>,
}

/// `current` and `previous` are display names (`viewer_name`); `restoring` means WayFold is the viewer now.
pub(crate) fn handler_row(current: String, restoring: bool, previous: &str, failed: bool, can_make: bool) -> HandlerRow {
    let (button, button_label) = if restoring {
        (format!("Restore {previous}"), label_restore(previous))
    } else {
        ("Make WayFold the default".to_string(), label_make(&current))
    };
    let failure = failed.then(|| format!("Could not change the setting. \"Show in Finder\" still opens {current}."));
    let blocked = !restoring && !can_make;
    HandlerRow {
        current,
        button,
        button_label,
        primary: !restoring,
        enabled: !blocked,
        failure,
        reason: blocked.then_some(NO_BUNDLE_REASON),
    }
}

/// Scrolls the item of `items` (the scroll container's children, in order) that holds focus into view when
/// focus moves into another item; `focused` keeps the last answer. Call at render: every focus change redraws.
pub(crate) fn follow_focus(items: &[FocusHandle], scroll: &ScrollHandle, focused: &mut Option<usize>, window: &Window, cx: &App) {
    let now = items.iter().position(|h| h.contains_focused(window, cx));
    if now != *focused
        && let Some(ix) = now
    {
        // shortcut: an item taller than the body shows its top, not the focused control; fine while controls lead their items.
        scroll.scroll_to_item(ix);
    }
    *focused = now;
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum SettingsTab {
    #[default]
    General,
    Browser,
    Compression,
    Appearance,
}

impl SettingsTab {
    const ALL: [Self; 4] = [Self::General, Self::Browser, Self::Compression, Self::Appearance];

    fn title(self) -> &'static str {
        match self {
            Self::General => "General",
            Self::Browser => "Browser",
            Self::Compression => "Compression",
            Self::Appearance => "Appearance",
        }
    }

    fn icon(self) -> &'static str {
        match self {
            Self::General => "settings",
            Self::Browser => "folder-open",
            Self::Compression => "package",
            Self::Appearance => "palette",
        }
    }

    fn step(self, by: isize) -> Self {
        let n = Self::ALL.len() as isize;
        Self::ALL[(self as isize + by).rem_euclid(n) as usize]
    }
}

pub(crate) fn label_tab(tab: SettingsTab) -> String {
    format!("{} settings", tab.title())
}

/// The body takes what the window leaves around the dialog's frame, so Done stays on screen in the smallest window
/// at every text size; a roomy window stops at `BODY_MAX_H`.
fn body_height(window: &Window) -> Pixels {
    let frame =
        if is_short(window) { px(SHORT_FRAME_PX) + window.rem_size() * SHORT_FRAME_REMS } else { window.rem_size() * BODY_FRAME_REMS };
    (window.viewport_size().height - frame).clamp(px(BODY_MIN_H), px(BODY_MAX_H))
}

/// A window up to `SHORT_WINDOW_H` high: the dialog sits `SHORT_MARGIN` under the top with a slimmer frame, so the
/// body keeps room for more than two lines.
fn is_short(window: &Window) -> bool {
    window.viewport_size().height.to_f64() as f32 <= SHORT_WINDOW_H
}

/// The tab a key press switches to: Cmd+1..4 anywhere in the dialog; Left/Right (wrapping),
/// Home and End only while a tile has focus (`current`), where the strip moves its focus the same way.
fn tab_for_key(current: SettingsTab, key: &Keystroke, in_strip: bool) -> Option<SettingsTab> {
    let m = &key.modifiers;
    if m.platform && !m.control && !m.alt && !m.shift {
        let n: usize = key.key.parse().ok()?;
        return SettingsTab::ALL.get(n.checked_sub(1)?).copied();
    }
    if m.modified() || !in_strip {
        return None;
    }
    match key.key.as_str() {
        "left" => Some(current.step(-1)),
        "right" => Some(current.step(1)),
        "home" => Some(SettingsTab::General),
        "end" => Some(SettingsTab::Appearance),
        _ => None,
    }
}

/// The tab used last in this run; Cmd+, opens on it (not saved to disk).
struct LastTab(SettingsTab);
impl Global for LastTab {}

pub struct SettingsView {
    tab: SettingsTab,
    /// One per tile, around the tile's own focus handle: arrows step from the focused tile, as the
    /// tab list moves focus from there, so selection and focus never drift apart.
    tile_focus: [FocusHandle; 4],
    done_focus: FocusHandle,
    io: HandlerIo,
    workspace: WeakEntity<Workspace>,
    /// The last read `NSFileViewer` bundle id; `None` is unset (Finder).
    handler: Option<String>,
    /// The exact value before WayFold became the viewer; Restore writes it back (`None` removes the key).
    previous: Option<String>,
    /// Looked-up app paths by bundle id; an id not here yet shows as itself.
    app_paths: HashMap<String, Option<PathBuf>>,
    _app_paths_load: Task<()>,
    failed: bool,
    help_open: bool,
    copied: bool,
    /// Shared by the make and restore buttons, so focus stays on the row when one replaces the other.
    action_focus: FocusHandle,
    start_input: Entity<InputState>,
    home: PathBuf,
    /// The last checked start folder text does not name a folder.
    start_missing: bool,
    _start_check: Task<()>,
    _start_observe: Subscription,
    body_scroll: ScrollHandle,
    /// One per body section, by position: focus entering a section scrolls it into view.
    section_focus: Vec<FocusHandle>,
    focused_section: Option<usize>,
    /// The shells of `/etc/shells`, read once off the UI thread; `None` until they arrive.
    shells: Option<Vec<PathBuf>>,
    _shells_load: Task<()>,
    /// Under the background image control: preparing, too small or refused (T-538).
    background_note: Option<BackgroundNote>,
    /// The file panel is open or a picked image is being prepared.
    background_busy: bool,
}

/// Opens Settings (Cmd+,). Focus starts on Done: a focused button also fires on Return, and Return
/// out of habit must close the dialog, never change the default file manager (R4).
pub fn open_settings(w: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    let io = handler_io();
    let previous = w.prefs.previous_file_viewer.clone();
    let workspace = cx.entity().downgrade();
    let action_focus = cx.focus_handle();
    let done_focus = cx.focus_handle();
    let start_text = cx.global::<Settings>().start_folder.clone();
    let start_input = cx.new(|cx| InputState::new(window, cx).default_value(start_text.clone()));
    let home = w.home.clone();
    crate::ui::fileops::fda::recheck(cx);
    let view = cx.new(|cx| {
        // Observed, not subscribed: the folder picker sets the text without an input event.
        let start_observe = cx.observe(&start_input, |v: &mut SettingsView, _, cx| v.on_start_text(cx));
        let mut view = SettingsView {
            tab: cx.try_global::<LastTab>().map(|t| t.0).unwrap_or_default(),
            tile_focus: std::array::from_fn(|_| cx.focus_handle()),
            done_focus: done_focus.clone(),
            handler: (io.read)(),
            io,
            workspace,
            previous,
            app_paths: HashMap::new(),
            _app_paths_load: Task::ready(()),
            failed: false,
            help_open: false,
            copied: false,
            action_focus: action_focus.clone(),
            start_input,
            home,
            start_missing: false,
            _start_check: Task::ready(()),
            _start_observe: start_observe,
            body_scroll: ScrollHandle::new(),
            section_focus: Vec::new(),
            focused_section: None,
            shells: None,
            _shells_load: Task::ready(()),
            background_note: None,
            background_busy: false,
        };
        view.check_start_folder(start_text, cx);
        view.load_shells(cx);
        view.load_app_paths(cx);
        view
    });
    #[cfg(test)]
    {
        w.dialog_view = Some(AnyView::from(view.clone()).downgrade());
    }
    let first = Cell::new(true);
    // Done lives in the view, not the dialog footer: Cmd+1..4 must reach the view from it.
    dialog_chrome::open(window, cx, move |dialog, window, cx| {
        if first.replace(false) {
            done_focus.focus(window, cx);
        }
        let dialog = dialog.title("Settings").w(px(SETTINGS_W)).child(view.clone());
        if is_short(window) { dialog.margin_top(px(SHORT_MARGIN)) } else { dialog }
    });
}

/// Opens Settings on `tab` (the title bar's Appearance button, TH-07).
pub(crate) fn open_settings_at(tab: SettingsTab, w: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    cx.set_global(LastTab(tab));
    open_settings(w, window, cx);
}

/// The next Settings opens on Appearance (demo screenshots, `demo::run_startup_actions`).
pub(crate) fn open_next_on_appearance(cx: &mut App) {
    cx.set_global(LastTab(SettingsTab::Appearance));
}

impl SettingsView {
    fn select(&mut self, tab: SettingsTab, cx: &mut Context<Self>) {
        self.tab = tab;
        if tab == SettingsTab::General {
            crate::ui::fileops::fda::recheck(cx);
        }
        cx.set_global(LastTab(tab));
        cx.notify();
    }

    /// Scrolls the body section holding focus into view when focus moves into another section.
    /// Checked at render: every focus change redraws the window.
    fn follow_focus(&mut self, sections: usize, window: &Window, cx: &mut Context<Self>) {
        while self.section_focus.len() < sections {
            self.section_focus.push(cx.focus_handle());
        }
        follow_focus(&self.section_focus[..sections], &self.body_scroll, &mut self.focused_section, window, cx);
    }

    fn on_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let focused = SettingsTab::ALL.into_iter().zip(&self.tile_focus).find(|(_, h)| h.contains_focused(window, cx)).map(|(t, _)| t);
        if let Some(tab) = tab_for_key(focused.unwrap_or(self.tab), &event.keystroke, focused.is_some()) {
            self.select(tab, cx);
        }
    }

    /// Saves a changed start folder at once (R2) and checks it; cursor blinks also notify, so an
    /// unchanged text is ignored.
    fn on_start_text(&mut self, cx: &mut Context<Self>) {
        let text = self.start_input.read(cx).value().to_string();
        if cx.global::<Settings>().start_folder == text {
            return;
        }
        Settings::update(cx, |s| s.start_folder = text.clone());
        self.check_start_folder(text, cx);
    }

    /// Off the UI thread: the path may sit on a slow network volume. An invalid folder is still
    /// saved, as the start falls back to home (R5).
    fn check_start_folder(&mut self, text: String, cx: &mut Context<Self>) {
        // An empty field would resolve to home and look valid, yet names no folder.
        if text.trim().is_empty() {
            self._start_check = Task::ready(());
            self.start_missing = true;
            cx.notify();
            return;
        }
        let dir = resolve_input(&text, &self.home, &self.home);
        let is_dir = pool::for_path(&dir).run(move || dir.is_dir());
        self._start_check = cx.spawn(async move |this, cx| {
            let Some(is_dir) = is_dir.await else { return };
            let _ = this.update(cx, |v, cx| {
                v.start_missing = !is_dir;
                cx.notify();
            });
        });
    }

    fn load_shells(&mut self, cx: &mut Context<Self>) {
        let shells = pool::local().run(available_shells);
        self._shells_load = cx.spawn(async move |this, cx| {
            let Some(shells) = shells.await else { return };
            let _ = this.update(cx, |v, cx| {
                v.shells = Some(shells);
                cx.notify();
            });
        });
    }

    /// The shown ids whose app path is still unknown; unset and WayFold need no lookup.
    fn unresolved_ids(&self) -> Vec<String> {
        let mut ids: Vec<String> = [&self.handler, &self.previous]
            .into_iter()
            .flatten()
            .filter(|id| !is_wayfold(Some(id)) && !self.app_paths.contains_key(*id))
            .cloned()
            .collect();
        ids.dedup();
        ids
    }

    /// Looks up the apps of new ids off the UI thread; a running lookup is replaced, and its ids asked again.
    fn load_app_paths(&mut self, cx: &mut Context<Self>) {
        let ids = self.unresolved_ids();
        if ids.is_empty() {
            return;
        }
        let app_path = self.io.app_path.clone();
        let found = pool::local().run(move || ids.into_iter().map(|id| (app_path(&id), id)).collect::<Vec<_>>());
        self._app_paths_load = cx.spawn(async move |this, cx| {
            let Some(found) = found.await else { return };
            let _ = this.update(cx, |v, cx| {
                v.app_paths.extend(found.into_iter().map(|(path, id)| (id, path)));
                cx.notify();
            });
        });
    }

    fn row(&self) -> HandlerRow {
        let app_path = |id: &str| self.app_paths.get(id).cloned().flatten();
        let current = viewer_name(self.handler.as_deref(), &app_path);
        let previous = viewer_name(self.previous.as_deref(), &app_path);
        handler_row(current, is_wayfold(self.handler.as_deref()), &previous, self.failed, self.io.own_bundle.is_some())
    }

    fn apply(&mut self, cx: &mut Context<Self>) {
        if !self.row().enabled {
            return;
        }
        let change = if is_wayfold(self.handler.as_deref()) {
            write_viewer(&self.io, self.previous.clone())
        } else {
            self.previous = self.handler.clone();
            make_default_viewer(&self.io, self.handler.clone(), &self.workspace, cx)
        };
        self.handler = change.handler;
        self.failed = change.failed;
        self.help_open |= self.failed;
        self.load_app_paths(cx);
        cx.notify();
    }

    fn copy_command(&mut self, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(RESTORE_COMMAND.to_string()));
        self.copied = true;
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(COPIED_FOR).await;
            let _ = this.update(cx, |v, cx| {
                v.copied = false;
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn help(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = palette(cx);
        v_flex().gap_2().pl_4().text_sm().text_color(p.muted).child(HELP_BODY).child("If WayFold ever breaks, run this in Terminal:").child(
            h_flex()
                .gap_2()
                .child(
                    div()
                        .px_2()
                        .py_1()
                        .rounded_md()
                        .border_1()
                        .border_color(p.line)
                        .bg(p.control)
                        .text_color(p.text)
                        .font_family("Menlo")
                        .child(RESTORE_COMMAND),
                )
                .child(
                    Button::new("settings-copy")
                        .label(if self.copied { "Copied" } else { "Copy" })
                        .accessibility_label(LABEL_COPY)
                        .on_click(cx.listener(|v, _, _, cx| v.copy_command(cx))),
                ),
        )
    }
}

impl Render for SettingsView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let sections = match self.tab {
            SettingsTab::General => {
                let mut sections = vec![
                    tabs::start_section(&self.start_input, self.start_missing, cx).into_any_element(),
                    self.render_default_manager(cx).into_any_element(),
                    tabs::sidebar_section(cx).into_any_element(),
                    tabs::external_apps_section(cx).into_any_element(),
                    tabs::terminal_section(self.shells.as_deref(), cx).into_any_element(),
                    tabs::key_preset_section(cx).into_any_element(),
                    tabs::full_disk_access_section(cx).into_any_element(),
                ];
                sections.extend(tabs::keymap_notice(cx));
                sections
            }
            SettingsTab::Browser => tabs::browser_tab(cx),
            SettingsTab::Appearance => {
                let background = self.render_background(cx).into_any_element();
                tabs::appearance_tab(background, self.background_busy, cx)
            }
            SettingsTab::Compression => tabs::compression_tab(cx),
        };
        self.follow_focus(sections.len(), window, cx);
        let sections: Vec<_> = sections
            .into_iter()
            .zip(&self.section_focus)
            .enumerate()
            .map(|(ix, (section, focus))| tabs::separated(ix, section, cx).track_focus(focus))
            .collect();
        // Capture phase: the strip stops the arrow keys after moving its focus.
        v_flex()
            .capture_key_down(cx.listener(Self::on_key))
            .child(self.render_tabs(is_short(window), cx))
            // Large text or a big terminal sample can outgrow the fixed height: the body scrolls, the frame stays.
            .child(
                div()
                    .relative()
                    .h(body_height(window))
                    .child(
                        v_flex()
                            .id("settings-body")
                            .debug_selector(|| "settings-body".into())
                            .size_full()
                            .overflow_y_scroll()
                            .track_scroll(&self.body_scroll)
                            .pt_4()
                            .pr_3()
                            .gap_4()
                            .children(sections),
                    )
                    .vertical_scrollbar(&self.body_scroll),
            )
            .child(
                footer(cx).when(is_short(window), |d| d.mt_0().pt_2()).child(
                    primary_button("settings-done")
                        .track_focus(&self.done_focus)
                        .label("Done")
                        .on_click(|_, window, cx| window.close_dialog(cx)),
                ),
            )
    }
}

impl SettingsView {
    /// A preferences-style toolbar: icon above label. `base::Tabs` gives the tab roles, the roving
    /// focus and the arrow/Home/End focus moves; selecting on those keys stays in `on_key`.
    /// `short`: one row of text tabs, without the icons (TH-17 M6).
    fn render_tabs(&self, short: bool, cx: &mut Context<Self>) -> impl IntoElement {
        let p = palette(cx);
        let rem = |px: f32| rems(px / BASE_FONT_SIZE);
        base::Tabs::new("settings-tabs")
            .flex()
            .justify_center()
            .gap_1()
            .px_5()
            .map(|d| if short { d.h(px(SHORT_TABS_H)).items_center() } else { d.pt_1().pb(px(10.)) })
            .border_b_1()
            .border_color(p.line)
            .bg(p.panel)
            .children(SettingsTab::ALL.into_iter().zip(&self.tile_focus).enumerate().map(|(ix, (t, focus))| {
                let on = t == self.tab;
                let tile = base::Tab::new(("settings-tab", ix))
                    .selected(on)
                    .accessibility_label(label_tab(t))
                    .on_click(cx.listener(move |v, _, _, cx| v.select(t, cx)))
                    .min_w(rem(92.))
                    .px_1()
                    .map(|tile| {
                        if short {
                            tile.h(px(28.)).items_center().justify_center()
                        } else {
                            tile.flex_col().gap(px(3.)).pt(px(7.)).pb(px(6.))
                        }
                    })
                    .rounded(px(8.))
                    .text_size(rem(12.))
                    .map(|tile| {
                        if on {
                            tile.bg(p.selection).text_color(p.accent).font_weight(FontWeight::SEMIBOLD)
                        } else {
                            tile.text_color(p.muted).hover(|s| s.bg(p.hover).text_color(p.text))
                        }
                    })
                    // Inset, so the bottom line and the dialog edge never clip it.
                    .focus_visible(|s| {
                        s.shadow(vec![BoxShadow {
                            color: p.accent,
                            offset: point(px(0.), px(0.)),
                            blur_radius: px(0.),
                            spread_radius: px(2.),
                            inset: true,
                        }])
                    })
                    .when(!short, |tile| tile.child(icon(t.icon()).size(rem(22.))))
                    .child(t.title());
                div().track_focus(focus).child(tile)
            }))
    }

    fn render_default_manager(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = palette(cx);
        let row = self.row();
        let help_open = self.help_open;
        tabs::section("Default file manager", "folder-check", cx)
            .child(
                h_flex()
                    .gap_1()
                    .text_sm()
                    .child(div().text_color(p.muted).child("\"Show in Finder\" opens:"))
                    .child(div().text_color(p.text).child(row.current)),
            )
            .child(
                h_flex().mt_2().child(
                    Button::new("settings-default")
                        .track_focus(&self.action_focus)
                        .when(row.primary, |b| as_primary(b, "settings-default"))
                        .label(row.button)
                        .accessibility_label(row.button_label)
                        .disabled(!row.enabled)
                        .on_click(cx.listener(|v, _, _, cx| v.apply(cx))),
                ),
            )
            .when_some(row.reason, |d, r| d.child(div().text_sm().text_color(p.muted).child(r)))
            .when_some(row.failure, |d, f| {
                d.child(div().text_sm().text_color(p.warning).child(format!("⚠ {f} See \"About this setting\".")))
            })
            .child(
                h_flex().mt_2().child(
                    Button::new("settings-help")
                        .ghost()
                        .label(if help_open { "▾ About this setting" } else { "▸ About this setting" })
                        .accessibility_label(label_help_toggle(help_open))
                        .aria_expanded(help_open)
                        .on_click(cx.listener(|v, _, _, cx| {
                            v.help_open = !v.help_open;
                            cx.notify();
                        })),
                ),
            )
            .when(help_open, |d| d.child(self.help(cx)))
    }
}

#[cfg(test)]
impl SettingsView {
    pub(crate) fn current_row(&self) -> HandlerRow {
        self.row()
    }

    pub(crate) fn app_paths_loaded(&self) -> bool {
        self.unresolved_ids().is_empty()
    }

    pub(crate) fn action_focused(&self, window: &Window) -> bool {
        self.action_focus.is_focused(window)
    }

    pub(crate) fn help_open(&self) -> bool {
        self.help_open
    }

    pub(crate) fn tab(&self) -> SettingsTab {
        self.tab
    }

    pub(crate) fn start_input(&self) -> Entity<InputState> {
        self.start_input.clone()
    }

    pub(crate) fn start_missing(&self) -> bool {
        self.start_missing
    }
}

#[cfg(test)]
mod tests {
    use super::SettingsTab;
    use gpui_kit::AssetSource as _;

    #[test]
    fn every_tab_icon_ships_with_the_app() {
        for tab in SettingsTab::ALL {
            let shipped = gpui_kit::assets::AllAssets.load(&format!("icons/{}.svg", tab.icon())).ok().flatten();
            assert!(shipped.is_some(), "{} has no shipped icon", tab.title());
        }
    }
}
