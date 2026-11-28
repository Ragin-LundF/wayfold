//! Settings dialog (spec 10, T3): tabs General, Browser, Compression, Appearance. General holds the
//! start folder (T6) and the "Default file manager" section of spec 09 (T5); the other sections live in
//! `settings_tabs`.

use crate::app::settings_model::Settings;
use crate::app::state::resolve_input;
use crate::ui::fileops::footer;
use crate::ui::settings_tabs;
use crate::ui::theme::palette;
use crate::ui::workspace::Workspace;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::InputState;
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::tab::{Tab, TabBar};
use gpui_kit::component::{Disableable as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;
use wayfold_core::platform::FINDER_APP;
use wayfold_core::pool;

/// LaunchServices applies the change asynchronously; the handler is read again after this wait.
const APPLY_WAIT: Duration = Duration::from_secs(1);
const COPIED_FOR: Duration = Duration::from_secs(2);
const RESTORE_COMMAND: &str = "duti -s com.apple.finder public.folder all";
const HELP_BODY: &str = "WayFold opens the folders that other apps open. Finder still handles open and save dialogs, the Dock, the Desktop and some \"Show in Finder\" calls from other apps.";
const NO_BUNDLE_REASON: &str = "Only the installed WayFold.app can become the default; this copy does not run from an app bundle.";
pub(crate) const LABEL_PENDING: &str = "Applying the change, please wait.";
pub(crate) const LABEL_COPY: &str = "Copy the Terminal command to go back to Finder";

/// Reads and changes the system folder handler. Tests get a fake (R4: never the real setting).
#[derive(Clone)]
pub struct HandlerIo {
    pub read: Rc<dyn Fn() -> Option<PathBuf>>,
    pub write: Rc<dyn Fn(&Path)>,
    /// WayFold's own .app; `None` outside a bundle (cargo run), where LaunchServices cannot use it.
    pub own_bundle: Option<PathBuf>,
}

#[cfg(not(test))]
fn handler_io() -> HandlerIo {
    use wayfold_core::platform;
    HandlerIo {
        read: Rc::new(platform::folder_handler),
        write: Rc::new(platform::set_folder_handler),
        own_bundle: std::env::current_exe().ok().as_deref().and_then(bundle_of),
    }
}

#[cfg(test)]
thread_local! {
    static TEST_IO: std::cell::RefCell<Option<HandlerIo>> = const { std::cell::RefCell::new(None) };
}

/// Test builds never reach the platform: without an installed fake, Finder is the handler and writes do nothing.
#[cfg(test)]
fn handler_io() -> HandlerIo {
    TEST_IO.with(|io| io.borrow().clone()).unwrap_or_else(|| HandlerIo {
        read: Rc::new(|| Some(PathBuf::from(FINDER_APP))),
        write: Rc::new(|_| {}),
        own_bundle: None,
    })
}

/// Installs (or with `None` removes) the fake the next Settings dialog on this thread uses.
#[cfg(test)]
pub(crate) fn use_test_handler_io(io: Option<HandlerIo>) {
    TEST_IO.with(|t| *t.borrow_mut() = io);
}

/// The .app that contains `exe` (…/WayFold.app/Contents/MacOS/WayFold).
pub(crate) fn bundle_of(exe: &Path) -> Option<PathBuf> {
    let macos = exe.parent()?;
    let contents = macos.parent()?;
    let app = contents.parent()?;
    let in_bundle = macos.file_name()? == "MacOS" && contents.file_name()? == "Contents" && app.extension()? == "app";
    in_bundle.then(|| app.to_path_buf())
}

/// Display name of an app: its bundle file stem, e.g. `Path Finder`.
pub(crate) fn app_name(app: Option<&Path>) -> String {
    app.and_then(Path::file_stem).map_or_else(|| "an unknown app".to_string(), |s| s.to_string_lossy().into_owned())
}

/// Also true for Finder duplicates such as "WayFold 2.app" and for bundles from before the rename
/// ("Wayfold.app"), so Restore never stores a copy of WayFold as the app to go back to (self-loop rule).
/// shortcut: matches by name prefix; compare bundle ids if another app ever starts with "WayFold".
fn is_wayfold(app: Option<&Path>) -> bool {
    app.and_then(Path::file_stem).is_some_and(|s| s.to_string_lossy().to_lowercase().starts_with("wayfold"))
}

fn restore_target(previous: Option<&Path>) -> PathBuf {
    previous.map_or_else(|| PathBuf::from(FINDER_APP), Path::to_path_buf)
}

pub(crate) fn label_make(current: &str) -> String {
    format!("Make WayFold the default file manager. Folders currently open in {current}.")
}

pub(crate) fn label_restore(previous: &str) -> String {
    format!("Restore {previous} as the default file manager. Folders currently open in WayFold.")
}

pub(crate) fn label_help_toggle(expanded: bool) -> &'static str {
    if expanded { "About this setting, expanded" } else { "About this setting, collapsed" }
}

/// What the "Default file manager" row shows: the States table of spec 09 (Design T5).
#[derive(Debug, PartialEq)]
pub(crate) struct HandlerRow {
    /// Name after `Folders open in:`.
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

/// `handler` is the last read handler; while `pending` it is still the one from before the click.
pub(crate) fn handler_row(handler: Option<&Path>, previous: Option<&Path>, pending: bool, failed: bool, can_make: bool) -> HandlerRow {
    let current = app_name(handler);
    let restoring = is_wayfold(handler);
    let previous_name = app_name(Some(&restore_target(previous)));
    let (button, button_label) = match (pending, restoring) {
        (true, _) => ("Applying…".to_string(), LABEL_PENDING.to_string()),
        (false, true) => (format!("Restore {previous_name}"), label_restore(&previous_name)),
        (false, false) => ("Make WayFold the default".to_string(), label_make(&current)),
    };
    let failure = (failed && !pending).then(|| {
        if restoring {
            "Nothing changed. Folders still open in WayFold. Use the Terminal line below.".to_string()
        } else {
            format!(
                "Nothing changed. Folders still open in {current}. WayFold must be in /Applications and opened once. See \"About this setting\" for a Terminal fix."
            )
        }
    });
    let blocked = !restoring && !can_make;
    HandlerRow {
        current,
        button,
        button_label,
        primary: !restoring,
        enabled: !pending && !blocked,
        failure,
        reason: (blocked && !pending).then_some(NO_BUNDLE_REASON),
    }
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

    fn step(self, by: isize) -> Self {
        let n = Self::ALL.len() as isize;
        Self::ALL[(self as isize + by).rem_euclid(n) as usize]
    }
}

pub(crate) fn label_tab(tab: SettingsTab) -> String {
    format!("{} settings", tab.title())
}

/// The tab a key press switches to: Cmd+1..4 anywhere in the dialog; Left/Right (wrapping),
/// Home and End only while the tab strip has focus, where the strip moves its focus the same way.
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
    /// Contains the tabs' own focus handles: arrows switch tabs only while one of them has focus.
    tab_strip: FocusHandle,
    done_focus: FocusHandle,
    io: HandlerIo,
    workspace: WeakEntity<Workspace>,
    handler: Option<PathBuf>,
    previous: Option<PathBuf>,
    pending: bool,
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
}

/// Opens Settings (Cmd+,). Focus starts on Done: a focused button also fires on Return, and Return
/// out of habit must close the dialog, never change the system's folder handler (R4).
pub fn open_settings(w: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    let io = handler_io();
    let previous = w.prefs.previous_folder_handler.clone();
    let workspace = cx.entity().downgrade();
    let action_focus = cx.focus_handle();
    let done_focus = cx.focus_handle();
    let start_text = cx.global::<Settings>().start_folder.clone();
    let start_input = cx.new(|cx| InputState::new(window, cx).default_value(start_text.clone()));
    let home = w.home.clone();
    let view = cx.new(|cx| {
        // Observed, not subscribed: the folder picker sets the text without an input event.
        let start_observe = cx.observe(&start_input, |v: &mut SettingsView, _, cx| v.on_start_text(cx));
        let mut view = SettingsView {
            tab: cx.try_global::<LastTab>().map(|t| t.0).unwrap_or_default(),
            tab_strip: cx.focus_handle(),
            done_focus: done_focus.clone(),
            handler: (io.read)(),
            io,
            workspace,
            previous,
            pending: false,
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
        };
        view.check_start_folder(start_text, cx);
        view
    });
    #[cfg(test)]
    {
        w.dialog_view = Some(AnyView::from(view.clone()).downgrade());
    }
    let first = Cell::new(true);
    // Done lives in the view, not the dialog footer: Cmd+1..4 must reach the view from it.
    window.open_dialog(cx, move |dialog, window, cx| {
        if first.replace(false) {
            done_focus.focus(window, cx);
        }
        dialog.title("Settings").w(px(640.)).child(view.clone())
    });
}

impl SettingsView {
    fn select(&mut self, tab: SettingsTab, cx: &mut Context<Self>) {
        self.tab = tab;
        cx.set_global(LastTab(tab));
        cx.notify();
    }

    /// Scrolls the body section holding focus into view when focus moves into another section.
    /// Checked at render: every focus change redraws the window.
    fn follow_focus(&mut self, sections: usize, window: &Window, cx: &mut Context<Self>) {
        while self.section_focus.len() < sections {
            self.section_focus.push(cx.focus_handle());
        }
        let focused = self.section_focus[..sections].iter().position(|h| h.contains_focused(window, cx));
        if focused != self.focused_section
            && let Some(ix) = focused
        {
            // shortcut: a section taller than the body shows its top, not the focused control; fine while controls lead their sections.
            self.body_scroll.scroll_to_item(ix);
        }
        self.focused_section = focused;
    }

    fn on_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(tab) = tab_for_key(self.tab, &event.keystroke, self.tab_strip.contains_focused(window, cx)) {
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

    fn row(&self) -> HandlerRow {
        handler_row(self.handler.as_deref(), self.previous.as_deref(), self.pending, self.failed, self.io.own_bundle.is_some())
    }

    fn apply(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.row().enabled {
            return;
        }
        let old = self.handler.clone();
        let restoring = is_wayfold(old.as_deref());
        let target = if restoring {
            restore_target(self.previous.as_deref())
        } else {
            let Some(own) = self.io.own_bundle.clone() else { return };
            self.remember_previous(cx);
            own
        };
        self.pending = true;
        self.failed = false;
        (self.io.write)(&target);
        let failure = handler_row(old.as_deref(), self.previous.as_deref(), false, true, true).failure;
        let (read, main_window) = (self.io.read.clone(), window.window_handle());
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(APPLY_WAIT).await;
            let new = read();
            // Judged by the goal, not by "different": an unreadable handler (None) is no success.
            let changed = if restoring { new.is_some() && !is_wayfold(new.as_deref()) } else { is_wayfold(new.as_deref()) };
            let shown = this.update(cx, |v, cx| {
                v.pending = false;
                v.failed = !changed;
                v.help_open |= !changed;
                v.handler = new;
                cx.notify();
            });
            // The dialog was closed before the result: the failure still has to be seen.
            if shown.is_err()
                && let Some(msg) = failure.filter(|_| !changed)
            {
                let _ = cx.update_window(main_window, |_, window, cx| window.push_notification(msg, cx));
            }
        })
        .detach();
        cx.notify();
    }

    /// Stores the current handler so Restore returns to it; never WayFold itself (self-loop rule).
    fn remember_previous(&mut self, cx: &mut Context<Self>) {
        // Prefs are JSON: a non-UTF-8 path would fail the whole prefs save.
        let Some(current) = self.handler.clone().filter(|h| !is_wayfold(Some(h)) && h.to_str().is_some()) else { return };
        self.previous = Some(current.clone());
        let _ = self.workspace.update(cx, |w, cx| {
            w.update_prefs(cx, |p| p.previous_folder_handler = Some(current));
        });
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
        let tabs = TabBar::new("settings-tabs")
            .underline()
            .selected_index(self.tab as usize)
            .children(SettingsTab::ALL.map(|t| Tab::new().label(t.title()).aria_label(label_tab(t))))
            .on_click(cx.listener(|v, ix: &usize, _, cx| v.select(SettingsTab::ALL[*ix], cx)));
        let sections = match self.tab {
            SettingsTab::General => vec![
                settings_tabs::start_section(&self.start_input, self.start_missing, cx).into_any_element(),
                self.render_default_manager(cx).into_any_element(),
                settings_tabs::sidebar_section(cx).into_any_element(),
                settings_tabs::terminal_section(cx).into_any_element(),
            ],
            SettingsTab::Browser => settings_tabs::browser_tab(cx),
            SettingsTab::Appearance => settings_tabs::appearance_tab(cx),
            SettingsTab::Compression => settings_tabs::compression_tab(cx),
        };
        self.follow_focus(sections.len(), window, cx);
        let sections: Vec<_> =
            sections.into_iter().zip(&self.section_focus).map(|(section, focus)| div().track_focus(focus).child(section)).collect();
        // Capture phase: the strip stops the arrow keys after moving its focus.
        v_flex()
            .capture_key_down(cx.listener(Self::on_key))
            .child(div().track_focus(&self.tab_strip).child(tabs))
            // Large text or a big terminal sample can outgrow the fixed height: the body scrolls, the frame stays.
            .child(
                div()
                    .relative()
                    .h(px(360.))
                    .child(
                        v_flex()
                            .id("settings-body")
                            .size_full()
                            .overflow_y_scroll()
                            .track_scroll(&self.body_scroll)
                            .pt_4()
                            .children(sections),
                    )
                    .vertical_scrollbar(&self.body_scroll),
            )
            .child(footer(cx).child(
                Button::new("settings-done").track_focus(&self.done_focus).label("Done").on_click(|_, window, cx| window.close_dialog(cx)),
            ))
    }
}

impl SettingsView {
    fn render_default_manager(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = palette(cx);
        let row = self.row();
        let help_open = self.help_open;
        v_flex()
            .gap_2()
            .mt_4()
            .pt_4()
            .border_t_1()
            .border_color(p.line)
            .child(div().text_sm().font_weight(FontWeight::BOLD).child("Default file manager"))
            .child(
                h_flex()
                    .gap_1()
                    .text_sm()
                    .child(div().text_color(p.muted).child("Folders open in:"))
                    .child(div().text_color(p.text).child(row.current)),
            )
            .child(
                h_flex().mt_2().child(
                    Button::new("settings-default")
                        .track_focus(&self.action_focus)
                        .when(row.primary, |b| b.primary())
                        .label(row.button)
                        .accessibility_label(row.button_label)
                        .disabled(!row.enabled)
                        .on_click(cx.listener(|v, _, window, cx| v.apply(window, cx))),
                ),
            )
            .when_some(row.reason, |d, r| d.child(div().text_sm().text_color(p.muted).child(r)))
            .when_some(row.failure, |d, f| d.child(div().text_sm().text_color(p.warning).child(format!("⚠ {f}"))))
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
