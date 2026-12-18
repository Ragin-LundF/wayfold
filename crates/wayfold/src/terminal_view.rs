//! Terminal panel (T01/T02). Owned by the terminal implementer; mounted by `ui::shell::workspace`.
//!
//! Renders `wayfold_core::terminal` sessions: a PTY grid per session tab, and a header with
//! the follow mode, bound pane, prompt state and "Sync now". Sessions live as long as the
//! panel entity, so hiding the panel never kills a shell.

use std::borrow::Cow;
use std::cell::Cell;
use std::ffi::OsString;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Instant;

use crate::app::settings_model::Settings;
use crate::ui::browser::icon;
use crate::ui::shell::theme::{BOTTOM_PANE_RADIUS, PANE_HEADER_H, palette};
use gpui_kit::component::ActiveTheme;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::select::{Select, SelectEvent, SelectState};
use gpui_kit::component::{Disableable as _, IndexPath, Selectable as _, Sizable as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use wayfold_core::changes::AgentSession;
use wayfold_core::fs::split_virtual;
use wayfold_core::pool::{self, Pool};
use wayfold_core::sftp::ssh_command::ssh_argv;
use wayfold_core::terminal::{
    AgentTracker, CdWatch, CellStyle, FollowController, FollowMode, INTEGRATION_OFF, Integration, KeyMods, PromptState, Session,
    SessionConfig, SnapshotCell, TerminalSnapshot, encode_key,
};

mod agent;
mod mouse;

#[cfg(test)]
pub(crate) use agent::{AGENT_JUMP_GRACE, AgentRow, FOLLOW_MODE_WHILE_AGENT, NOT_WHILE_AGENT, test_foreground};
pub(crate) use agent::{StatusBadge, state_icon};

/// The terminal grid's own colours; the header and the agent row follow the theme `Palette`.
mod colors {
    pub const TERMINAL_BG: u32 = 0x111419;
    pub const TEXT: u32 = 0xa8d4b0;
    pub const SELECTION: u32 = 0x2f4a6b;
}

/// Preferred terminal fonts, best first; the Nerd Font builds also carry the powerline glyphs of
/// shell prompts. Without any of them the theme's monospace font is used.
const PREFERRED_FAMILIES: [&str; 3] = ["JetBrainsMono Nerd Font Mono", "JetBrainsMono Nerd Font", "JetBrains Mono"];
/// JetBrainsMono Nerd Font Mono 3.5.1 (OFL-1.1, `licenses/JetBrainsMono-OFL.txt`). CoreText names
/// its family `PREFERRED_FAMILIES[0]`, so it wins over every other preferred family.
const BUNDLED_FONTS: [&[u8]; 4] = [
    include_bytes!("../assets/fonts/JetBrainsMonoNerdFontMono-Regular.ttf"),
    include_bytes!("../assets/fonts/JetBrainsMonoNerdFontMono-Bold.ttf"),
    include_bytes!("../assets/fonts/JetBrainsMonoNerdFontMono-Italic.ttf"),
    include_bytes!("../assets/fonts/JetBrainsMonoNerdFontMono-BoldItalic.ttf"),
];

const MODES: [(FollowMode, &str); 3] =
    [(FollowMode::Independent, "Independent"), (FollowMode::FollowBrowser, "Follow browser"), (FollowMode::TwoWay, "Two-way")];

pub enum TerminalPanelEvent {
    Hide,
    /// The user changed directory in the shell (two-way mode only).
    CwdChanged(PathBuf),
    /// The agent folder chip: show this folder in the bound pane (an ordinary navigation).
    ShowFolder(PathBuf),
    /// NW-42: the agent row's "Changes…" button.
    ShowAgentChanges,
    /// R4: a new agent's folder, opened once unless the bound pane is busy (e.g. a search).
    AgentFolder(PathBuf),
    /// T-369: the shell left the browser's folder in Independent mode; the one-time tip may show.
    /// `integration_on` picks the text: the mode menu when sync is on, else the header chip.
    SyncTip {
        integration_on: bool,
    },
    /// The footer badge for the hidden panel changed.
    AgentBadge(Option<StatusBadge>),
    /// NW-39: a session's agent started, became active or inactive, moved, or went (`None`).
    AgentSession {
        session: u64,
        agent: Option<AgentSession>,
    },
}

struct TerminalTab {
    id: u64,
    session: Rc<Session>,
    /// T-390: the server an ssh session goes to, as the tab names it ("ssh {name}").
    ssh_to: Option<SharedString>,
    follow: FollowController,
    agent: AgentTracker,
    /// The shell's folder as of the last poll that saw it in front (T-369 tip).
    cd_watch: CdWatch,
    /// The agent row as of the last sample; a change redraws the row and the tab badge.
    agent_row: Option<agent::AgentRow>,
    /// The last `AgentSession` event sent for this session.
    agent_session: Option<AgentSession>,
    /// "New output": wakes the agent poll early; full means a wake-up is already pending.
    agent_kick: async_channel::Sender<()>,
    /// Only a shell the user typed into closes on exit. An untyped exit (a broken shell in Settings,
    /// a failing login script, `ssh` timing out) keeps its tab as "(exited)", so the user sees why,
    /// and closing it would respawn a hidden shell that dies the same way, in a loop.
    typed: bool,
    /// The exit was judged once, so a later change event cannot close an exited tab that stays.
    exit_seen: bool,
    _changes: Task<()>,
    _agent_poll: Task<()>,
}

/// An ssh session to start: argv, the server's name, a note for the header.
type SshStart = (Vec<OsString>, SharedString, Option<&'static str>);

impl TerminalTab {
    /// Every byte the panel sends to the shell goes through here, so tests can see it.
    fn write(&self, bytes: Vec<u8>) {
        #[cfg(test)]
        test_pty::WRITES.lock().unwrap_or_else(std::sync::PoisonError::into_inner).push(bytes.clone());
        self.session.write(bytes);
    }

    fn write_typed(&mut self, bytes: Vec<u8>) {
        self.typed = true;
        self.follow.on_user_input(&bytes, self.session.program_reads_keys());
        self.write(bytes);
    }
}

pub struct TerminalPanel {
    tabs: Vec<TerminalTab>,
    active: usize,
    next_id: u64,
    browser_path: PathBuf,
    /// The pool that spawns into `browser_path`; the Workspace picks it once the location is resolved.
    start_pool: &'static Pool,
    binding_label: SharedString,
    shell_integration: bool,
    mode_select: Entity<SelectState<Vec<&'static str>>>,
    focus_handle: FocusHandle,
    scroll_remainder: f32,
    /// The painted grid's bounds and cell width, for mapping the mouse to cells.
    grid_geometry: Rc<Cell<(Bounds<Pixels>, Pixels)>>,
    /// A left-button drag is extending the selection.
    selecting: bool,
    /// Where the selection drag last was, also outside the grid.
    drag_position: Point<Pixels>,
    /// A timer scrolls while the selection drag is above or below the grid.
    autoscrolling: bool,
    /// Per button (left, middle, right): the press went to the program, so it is owed the release,
    /// wherever that happens.
    reported_presses: [bool; 3],
    /// The cell of the last mouse report, so moves within one cell send nothing.
    reported_cell: Option<(usize, usize)>,
    error: Option<SharedString>,
    /// Spawns still running on the pool; avoids a duplicate tab when the last one closes meanwhile.
    pending_spawns: usize,
    font: Font,
    /// The last badge sent with `AgentBadge`.
    status_badge: Option<StatusBadge>,
    /// The agent row is a Tab stop, so VoiceOver reads its status on focus.
    agent_row_focus: FocusHandle,
    /// When the bound pane last moved to another folder, except by an agent jump (R4 grace).
    browser_moved_at: Option<Instant>,
    /// The agent jump on its way to the Workspace, so its own navigation is no user move.
    agent_jump: Option<PathBuf>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<TerminalPanelEvent> for TerminalPanel {}

impl Focusable for TerminalPanel {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl TerminalPanel {
    pub fn new(start_dir: PathBuf, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let labels = MODES.iter().map(|(_, label)| *label).collect();
        let mode_select = cx.new(|cx| SelectState::new(labels, Some(IndexPath::default()), window, cx));
        let subscription = cx.subscribe_in(&mode_select, window, |this, _, event: &SelectEvent<Vec<&'static str>>, _, cx| {
            let SelectEvent::Confirm(Some(label)) = event else {
                return;
            };
            if let Some((mode, _)) = MODES.iter().find(|(_, l)| l == label) {
                this.set_mode(*mode, cx);
            }
        });
        // Deferred so a `set_shell_integration` right after construction applies to the first shell;
        // skipped when a session was opened meanwhile (an ssh session from Open in Terminal).
        cx.defer_in(window, |this, window, cx| {
            if this.tabs.is_empty() && this.pending_spawns == 0 {
                this.add_session(true, window, cx);
            }
        });
        Self {
            tabs: Vec::new(),
            active: 0,
            next_id: 1,
            start_pool: pool::for_path(&start_dir),
            browser_path: start_dir,
            binding_label: "Pane 1".into(),
            shell_integration: false,
            mode_select,
            focus_handle: cx.focus_handle(),
            scroll_remainder: 0.,
            grid_geometry: Rc::default(),
            selecting: false,
            drag_position: Point::default(),
            autoscrolling: false,
            reported_presses: [false; 3],
            reported_cell: None,
            error: None,
            pending_spawns: 0,
            font: app_terminal_font(cx),
            status_badge: None,
            agent_row_focus: cx.focus_handle().tab_stop(true),
            browser_moved_at: None,
            agent_jump: None,
            _subscriptions: vec![subscription],
        }
    }

    /// The user's opt-in for shell integration; applies to sessions opened afterwards.
    pub fn set_shell_integration(&mut self, enabled: bool, cx: &mut Context<Self>) {
        if self.shell_integration == enabled {
            return;
        }
        self.shell_integration = enabled;
        cx.notify();
    }

    pub fn set_binding_label(&mut self, label: SharedString, cx: &mut Context<Self>) {
        self.binding_label = label;
        cx.notify();
    }

    /// "Turn on folder sync": switches the opt-in on in Settings and opens a session with the
    /// hooks. The old session stays: it may be running something.
    fn enable_folder_sync(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !cx.global::<Settings>().shell_integration {
            Settings::update(cx, |s| s.shell_integration = true);
            window.push_notification(shell_integration_notice(true), cx);
        }
        // The Workspace's Settings observer runs only after this update, too late for this spawn.
        self.shell_integration = true;
        self.add_session(true, window, cx);
    }

    /// The active session's folder when its shell reports it (shell integration), else the bound pane's.
    pub fn cwd(&self) -> PathBuf {
        self.tabs.get(self.active).and_then(|t| t.follow.cwd()).unwrap_or(&self.browser_path).to_path_buf()
    }

    /// True when a session last reported a folder inside `dir` (known only with shell integration).
    pub fn has_session_in(&self, dir: &Path) -> bool {
        self.tabs.iter().any(|t| t.follow.cwd().is_some_and(|cwd| cwd.starts_with(dir)))
    }

    /// Picks the pool for new sessions in the browser's folder: `pool_for` must be memory only, as
    /// this runs on the UI thread.
    pub fn pick_start_pool(&mut self, pool_for: impl FnOnce(&Path) -> &'static Pool) {
        self.start_pool = pool_for(&self.browser_path);
    }

    /// The bound pane moved; the active session follows it unless independent.
    pub fn browser_location_changed(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let own_jump = self.agent_jump.take().is_some_and(|jump| jump == path);
        if path != self.browser_path && !own_jump {
            self.browser_moved_at = Some(cx.background_executor().now());
        }
        self.start_pool = pool::for_path(&path);
        self.browser_path = path.clone();
        if let Some(tab) = self.tabs.get_mut(self.active)
            && let Some(bytes) = tab.follow.browser_moved(path)
        {
            tab.write(bytes);
        }
        cx.notify();
    }

    /// Explicit sync: cd the active shell to `path` as soon as its prompt is idle.
    pub fn sync_now(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        if let Some(tab) = self.tabs.get_mut(self.active)
            && let Some(bytes) = tab.follow.request_cd(path)
        {
            tab.write(bytes);
        }
        cx.notify();
    }

    /// Like `sync_now`, but only for an independent shell: a following one moves with its pane.
    pub fn sync_if_independent(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        if self.tabs.get(self.active).is_some_and(|tab| tab.follow.mode() == FollowMode::Independent) {
            self.sync_now(path, cx);
        }
    }

    /// Spawns on a worker: checking and entering the start directory may block on a stalled
    /// network mount.
    /// `focus`: move keyboard focus to the new session (not when it replaces a closed last tab
    /// while the panel hides).
    fn add_session(&mut self, focus: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.spawn_session(None, focus, window, cx);
    }

    /// T-390: a new session that runs the system ssh to the server the bound pane shows, in its
    /// folder. ssh checks the host key and asks for a password itself; the folder sync stays off.
    pub(crate) fn open_ssh(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((id, folder)) = split_virtual(&self.browser_path) else { return };
        let host = crate::ui::remote::known(&id, cx).host;
        match ssh_argv(&id, &host, &folder) {
            Ok((argv, note)) => {
                let name = crate::ui::remote::connection_label(&id, cx).into();
                self.spawn_session(Some((argv, name, note)), true, window, cx);
            }
            Err(error) => {
                self.error = Some(error.into());
                cx.notify();
            }
        }
    }

    /// `ssh`: the program's argv, the server's name and a note for the header once it runs, else
    /// the user's shell.
    fn spawn_session(&mut self, ssh: Option<SshStart>, focus: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.pending_spawns += 1;
        #[cfg(test)]
        let ssh = ssh.map(|(argv, name, note)| (test_pty::stand_in(argv), name, note));
        let (program, ssh_to, note) = match ssh {
            Some((argv, name, note)) => (Some(argv), Some(name), note),
            None => (None, None, None),
        };
        let config = SessionConfig {
            cwd: self.browser_path.clone(),
            shell: cx.global::<Settings>().terminal_shell.clone(),
            shell_integration: self.shell_integration,
            program,
            rows: 12,
            cols: 100,
        };
        let spawned = self.start_pool.run(move || Session::spawn(config));
        cx.spawn_in(window, async move |this, cx| {
            let result = spawned.await.unwrap_or_else(|| Err(std::io::Error::other("worker stopped")));
            this.update_in(cx, |panel, window, cx| panel.session_spawned(result, ssh_to, note, focus, window, cx)).ok();
        })
        .detach();
    }

    fn session_spawned(
        &mut self,
        result: std::io::Result<Session>,
        ssh_to: Option<SharedString>,
        note: Option<&'static str>,
        focus: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.pending_spawns -= 1;
        let session = match result {
            Ok(session) => {
                self.error = note.map(SharedString::from);
                Rc::new(session)
            }
            Err(error) => {
                self.error = Some(format!("Could not start the shell: {error}").into());
                cx.notify();
                return;
            }
        };
        let id = self.next_id;
        self.next_id += 1;
        let changes = session.changes();
        let task = cx.spawn_in(window, async move |this, cx| {
            while changes.recv().await.is_ok() {
                if this.update_in(cx, |panel, window, cx| panel.session_changed(id, window, cx)).is_err() {
                    break;
                }
            }
        });
        let follow = FollowController::new(session.integration());
        let (agent_kick, kicks) = async_channel::bounded(1);
        let agent_poll = Self::poll_agent(id, session.foreground_query(), kicks, cx);
        self.tabs.push(TerminalTab {
            id,
            session,
            ssh_to,
            follow,
            agent: AgentTracker::default(),
            cd_watch: CdWatch::default(),
            agent_row: None,
            agent_session: None,
            agent_kick,
            typed: false,
            exit_seen: false,
            _changes: task,
            _agent_poll: agent_poll,
        });
        self.activate(self.tabs.len() - 1, window, cx);
        if focus {
            self.focus_handle.focus(window, cx);
        }
    }

    fn close_session(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if index >= self.tabs.len() {
            return;
        }
        let tab = self.tabs.remove(index);
        Self::end_agent_session(&tab, cx);
        self.update_status_badge(cx);
        if self.tabs.is_empty() {
            cx.emit(TerminalPanelEvent::Hide);
            if self.pending_spawns == 0 {
                self.add_session(false, window, cx);
            }
            return;
        }
        if index < self.active {
            self.active -= 1;
        }
        self.activate(self.active.min(self.tabs.len() - 1), window, cx);
    }

    fn activate(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.active = index;
        let mode = self.tabs.get(index).map_or(FollowMode::Independent, |tab| tab.follow.mode());
        let row = MODES.iter().position(|(m, _)| *m == mode).unwrap_or(0);
        self.mode_select.update(cx, |select, cx| select.set_selected_index(Some(IndexPath::default().row(row)), window, cx));
        cx.notify();
    }

    fn set_mode(&mut self, mode: FollowMode, cx: &mut Context<Self>) {
        let browser_path = self.browser_path.clone();
        if let Some(tab) = self.tabs.get_mut(self.active) {
            tab.follow.set_mode(mode);
            if let Some(bytes) = tab.follow.browser_moved(browser_path) {
                tab.write(bytes);
            }
        }
        cx.notify();
    }

    fn session_changed(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        let is_active = self.tabs.get(self.active).is_some_and(|tab| tab.id == id);
        let Some(index) = self.tabs.iter().position(|tab| tab.id == id) else {
            return;
        };
        let tab = &mut self.tabs[index];
        tab.agent_kick.try_send(()).ok();
        for event in tab.session.take_events() {
            let output = tab.follow.on_shell_event(event);
            if let Some(bytes) = output.write {
                tab.write(bytes);
            }
            if let Some(path) = output.user_cwd.filter(|_| is_active) {
                cx.emit(TerminalPanelEvent::CwdChanged(path));
            }
        }
        if !tab.exit_seen && tab.session.is_exited() {
            tab.exit_seen = true;
            if tab.typed {
                self.close_session(index, window, cx);
                return;
            }
        }
        cx.notify();
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get_mut(self.active) else {
            return;
        };
        let keystroke = &event.keystroke;
        let modifiers = keystroke.modifiers;
        let command = modifiers.platform && !modifiers.control && !modifiers.alt && !modifiers.shift;
        let option = modifiers.alt && !modifiers.control && !modifiers.platform && !modifiers.shift;
        match keystroke.key.as_str() {
            "c" if command => {
                if let Some(text) = tab.session.selection_text() {
                    cx.write_to_clipboard(ClipboardItem::new_string(text));
                }
                cx.stop_propagation();
                return;
            }
            "a" if command => {
                tab.session.select_all();
                cx.notify();
                cx.stop_propagation();
                return;
            }
            // T-680: ⌘↑/⌘↓ jump to the top of the scrollback and back to the live screen, as in iTerm.
            "up" | "down" if command => {
                tab.session.scroll_to_end(keystroke.key == "up");
                cx.notify();
                cx.stop_propagation();
                return;
            }
            // ⌥↑/⌥↓ page through the scrollback; on the alternate screen they go to the program.
            "up" | "down" if option && tab.session.scroll_page(keystroke.key == "up") => {
                cx.notify();
                cx.stop_propagation();
                return;
            }
            "v" if command => {
                if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
                    let bytes = tab.session.paste_bytes(&text);
                    tab.session.clear_selection();
                    tab.write_typed(bytes);
                }
                cx.stop_propagation();
                return;
            }
            _ => {}
        }
        let mods = KeyMods { control: modifiers.control, alt: modifiers.alt, shift: modifiers.shift, platform: modifiers.platform };
        if let Some(bytes) = encode_key(&keystroke.key, keystroke.key_char.as_deref(), mods, tab.session.app_cursor()) {
            tab.session.clear_selection();
            tab.write_typed(bytes);
            cx.stop_propagation();
        }
    }

    fn render_header(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let tab = self.tabs.get(self.active);
        let unsupported = tab.and_then(|tab| match tab.session.integration() {
            Integration::Unsupported(reason) => Some(SharedString::from(reason.clone())),
            Integration::Supported(_) => None,
        });
        let cwd = tab.and_then(|tab| tab.follow.cwd().map(display_path)).unwrap_or_default();
        let status = tab.map(|tab| prompt_status(&tab.follow)).unwrap_or_default();
        let sync_path = self.browser_path.clone();
        let p = palette(cx);
        // Q-156: the prompt is busy while an agent runs, so follow and "Sync now" would do nothing.
        let agent_runs = self.agent_runs();
        let follow_off = unsupported.is_some() || agent_runs;
        let server = split_virtual(&self.browser_path).map(|(id, _)| crate::ui::remote::connection_label(&id, cx));

        h_flex()
            .flex_none()
            .h(px(PANE_HEADER_H))
            .px_3()
            .gap_2()
            .border_b_1()
            .border_color(p.line)
            .text_sm()
            .text_color(p.text)
            .child(
                h_flex()
                    .flex_none()
                    .gap_2()
                    .font_weight(FontWeight::MEDIUM)
                    .child(icon("terminal").small().text_color(p.muted))
                    .child("Terminal"),
            )
            .child(self.render_session_tabs(cx))
            .child(div().min_w_0().truncate().text_color(p.muted).child(cwd))
            .child(div().flex_1())
            .when_some(server, |row, name| {
                row.child(
                    Button::new("terminal-ssh")
                        .outline()
                        .small()
                        .flex_none()
                        .whitespace_nowrap()
                        .label(format!("SSH to {name}"))
                        .tooltip("New session with ssh to this server, in the folder the pane shows")
                        .on_click(cx.listener(|this, _, window, cx| this.open_ssh(window, cx))),
                )
            })
            .when_some(self.error.clone(), |row, error| row.child(div().text_color(p.muted).child(error)))
            .when_some(unsupported.clone(), |row, reason| {
                if reason == INTEGRATION_OFF {
                    // Follow and Sync need the shell hooks; offer them here instead of a cut-off reason.
                    // Once the opt-in is on (e.g. from the menu), only a new session is left to do.
                    let (action, shown, tip) = if self.shell_integration {
                        ("New synced session", "New synced session", FOLDER_SYNC_NEW_SESSION)
                    } else {
                        ("Turn on folder sync", "Turn on", FOLDER_SYNC_ABOUT)
                    };
                    // T-369 chip: says sync is off and what a click does; the click stays the only consent.
                    row.child(
                        Button::new("terminal-enable-sync")
                            .outline()
                            .small()
                            // T369-D1: one line; the cwd before it truncates instead.
                            .flex_none()
                            .whitespace_nowrap()
                            .accessibility_label(action)
                            .tooltip(tip)
                            .child(div().size(px(6.)).rounded_full().bg(p.muted))
                            .child(div().text_color(p.muted).child("Folder sync off ·"))
                            .child(shown)
                            .on_click(cx.listener(|this, _, window, cx| this.enable_folder_sync(window, cx))),
                    )
                } else {
                    row.child(
                        div()
                            .id("terminal-unsupported")
                            .truncate()
                            .text_color(p.muted)
                            .child(reason.clone())
                            .tooltip(move |window, cx| gpui_kit::component::tooltip::Tooltip::new(reason.clone()).build(window, cx)),
                    )
                }
            })
            .child(div().text_color(p.accent).child(status))
            .child(div().text_color(p.muted).child(format!("Bound to {}", self.binding_label)))
            // The Select fills its parent's height; a content-sized wrapper keeps it centred in the row.
            .child(
                div()
                    .id("terminal-follow-mode")
                    .flex_none()
                    .w(px(140.))
                    .child(
                        Select::new(&self.mode_select)
                            .accessibility_label(if agent_runs { agent::FOLLOW_MODE_WHILE_AGENT } else { "Follow mode" })
                            .disabled(follow_off),
                    )
                    .when(agent_runs, |wrapper| {
                        wrapper.tooltip(|window, cx| gpui_kit::component::tooltip::Tooltip::new(agent::NOT_WHILE_AGENT).build(window, cx))
                    }),
            )
            .child(
                Button::new("terminal-sync-now")
                    .label("Sync now")
                    .disabled(follow_off)
                    .when(agent_runs, |button| button.tooltip(agent::NOT_WHILE_AGENT))
                    .on_click(cx.listener(move |this, _, _, cx| this.sync_now(sync_path.clone(), cx))),
            )
            .child(
                glyph_button("terminal-close".into(), "x", "Hide terminal")
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(TerminalPanelEvent::Hide))),
            )
    }

    fn render_session_tabs(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let (p, now) = (palette(cx), cx.background_executor().now());
        h_flex()
            .gap_1()
            .children(self.tabs.iter().enumerate().map(|(index, tab)| {
                let exited = tab.session.is_exited();
                let active = index == self.active;
                let state = tab.agent.state();
                let mut label = agent::session_label(index + 1, state, now, false);
                let shown = tab.ssh_to.as_ref().map_or_else(|| (index + 1).to_string(), |name| format!("ssh {name}"));
                if let Some(name) = &tab.ssh_to {
                    label.push_str(&format!(", ssh {name}"));
                }
                if exited {
                    label.push_str(", exited");
                }
                h_flex()
                    .child(
                        Button::new(("terminal-tab", tab.id))
                            .label(format!("{shown}{}", if exited { " (exited)" } else { "" }))
                            .accessibility_label(label)
                            .ghost()
                            .small()
                            .selected(active)
                            .when(active, |button| button.font_weight(FontWeight::SEMIBOLD))
                            .when_some(state, |button, state| {
                                let look = agent::agent_look(state, now);
                                button
                                    .tooltip(agent::session_label(index + 1, Some(state), now, true))
                                    .child(agent::state_icon(&look, Some(look.tone.color(&p))))
                            })
                            .on_click(cx.listener(move |this, _, window, cx| this.activate(index, window, cx))),
                    )
                    .child(
                        glyph_button(("terminal-tab-close", tab.id).into(), "x", "Close session")
                            .on_click(cx.listener(move |this, _, window, cx| this.close_session(index, window, cx))),
                    )
            }))
            .child(
                glyph_button("terminal-new-session".into(), "plus", "New session")
                    .on_click(cx.listener(|this, _, window, cx| this.add_session(true, window, cx))),
            )
    }

    fn render_grid(&self, font_size: Pixels, cx: &mut Context<Self>) -> impl IntoElement {
        let grid = div().id("terminal-grid").flex_1().min_h_0().overflow_hidden().px_2().py_1();
        let Some(tab) = self.tabs.get(self.active) else {
            return grid;
        };
        let snapshot = tab.session.snapshot();
        let session = Rc::clone(&tab.session);
        let font = self.font.clone();
        let geometry = Rc::clone(&self.grid_geometry);
        let line_height = line_height(font_size);
        let selection_drag = self.selecting.then(|| cx.listener(Self::on_selection_drag));
        grid.child(
            canvas(
                move |bounds, window, _| {
                    let text_system = window.text_system();
                    let cell_width = cell_width(text_system, &font, font_size);
                    let cols = (bounds.size.width / cell_width).floor().max(1.) as u16;
                    let rows = (bounds.size.height / line_height).floor().max(1.) as u16;
                    session.resize(rows, cols);
                    geometry.set((bounds, cell_width));
                    shape_rows(&snapshot, &font, font_size, cell_width, text_system)
                },
                move |bounds, rows, window, cx| {
                    if let Some(on_drag) = selection_drag {
                        window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
                            if phase == DispatchPhase::Bubble {
                                on_drag(event, window, cx);
                            }
                        });
                    }
                    for (index, row) in rows.iter().enumerate() {
                        let origin = point(bounds.origin.x, bounds.origin.y + line_height * index as f32);
                        for (span, color) in &row.backgrounds {
                            let span_bounds = Bounds::from_corners(
                                point(origin.x + span.start, origin.y),
                                point(origin.x + span.end, origin.y + line_height),
                            );
                            window.paint_quad(fill(span_bounds, *color));
                        }
                        row.line.paint(origin, line_height, TextAlign::Left, None, window, cx).ok();
                    }
                },
            )
            .size_full(),
        )
    }
}

impl Render for TerminalPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let agent_row = self.render_agent_row(window, cx);
        // TH-16: the header sits on the card's paper; the cells keep their own dark surface, rounded with the card's
        // bottom corners (inside its 1 pt border), since a parent's rounding does not clip its children.
        v_flex().size_full().child(self.render_header(cx)).child(
            v_flex()
                .flex_1()
                .min_h_0()
                .rounded_b(px(BOTTOM_PANE_RADIUS - 1.))
                .bg(rgb(colors::TERMINAL_BG))
                .text_color(rgb(colors::TEXT))
                .children(agent_row)
                .child(
                    div()
                        .flex_1()
                        .min_h_0()
                        .flex()
                        .flex_col()
                        .track_focus(&self.focus_handle)
                        .key_context("Terminal")
                        .on_key_down(cx.listener(Self::on_key_down))
                        .on_scroll(cx.listener(Self::on_scroll))
                        .cursor(CursorStyle::IBeam)
                        .on_any_mouse_down(cx.listener(Self::on_mouse_down))
                        .on_mouse_move(cx.listener(Self::on_mouse_move))
                        .on_mouse_up(MouseButton::Left, cx.listener(Self::on_mouse_up))
                        .on_mouse_up(MouseButton::Middle, cx.listener(Self::on_mouse_up))
                        .on_mouse_up(MouseButton::Right, cx.listener(Self::on_mouse_up))
                        .on_mouse_up_out(MouseButton::Left, cx.listener(Self::on_mouse_up_out))
                        .on_mouse_up_out(MouseButton::Middle, cx.listener(Self::on_mouse_up_out))
                        .on_mouse_up_out(MouseButton::Right, cx.listener(Self::on_mouse_up_out))
                        .child(self.render_grid(terminal_font_size(cx), cx)),
                ),
        )
    }
}

/// Says why a queued cd waits and what ends the wait, so "Sync now" never seems to do nothing.
fn prompt_status(follow: &FollowController) -> String {
    let busy = follow.prompt_state() == PromptState::Busy;
    let Some(path) = follow.queued().map(display_path) else {
        return if busy { "Busy".into() } else { String::new() };
    };
    // Typed text first: it holds the cd back even after the program ends.
    if follow.line_dirty() {
        format!("Waiting to cd {path}: run or clear the typed command (Ctrl-C)")
    } else if busy {
        format!("Shell is busy: cd {path} runs when the program ends")
    } else {
        format!("Waiting for the shell prompt to cd {path}")
    }
}

fn display_path(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

/// Set once the bundled fonts are registered: `all_font_names` lists system fonts only.
struct BundledTerminalFont;

impl Global for BundledTerminalFont {}

/// Registers the bundled terminal font; call once at startup, before any terminal panel exists.
pub(crate) fn register_bundled_fonts(cx: &mut App) {
    match cx.text_system().add_fonts(BUNDLED_FONTS.iter().map(|bytes| Cow::Borrowed(*bytes)).collect()) {
        Ok(()) => cx.set_global(BundledTerminalFont),
        Err(error) => tracing::warn!("bundled terminal font not loaded: {error:#}"),
    }
}

/// The terminal font for this app: system and bundled families, else the theme's monospace font.
pub(crate) fn app_terminal_font(cx: &App) -> Font {
    let mut installed = cx.text_system().all_font_names();
    if cx.has_global::<BundledTerminalFont>() {
        installed.push(PREFERRED_FAMILIES[0].to_owned());
    }
    terminal_font(&installed, cx.theme().mono_font_family.clone())
}

/// Picks the first installed preferred family, else `fallback`. Ligatures are off: they would
/// merge cells such as `->` into one glyph.
pub(crate) fn terminal_font(installed: &[String], fallback: SharedString) -> Font {
    let family = PREFERRED_FAMILIES
        .iter()
        .find(|family| installed.iter().any(|name| name == *family))
        .map_or(fallback, |family| SharedString::from(*family));
    Font { features: FontFeatures::disable_ligatures(), ..font(family) }
}

/// What folder sync does and what turning it on changes; shared by every place that offers it.
pub(crate) const FOLDER_SYNC_ABOUT: &str = "Folder sync lets the terminal follow the folder you browse (shell integration). \
     It is off by default. Turning it on starts a new shell session; sessions already running stay as they are.";

/// The header chip's tooltip once folder sync is on but the session started without it (T369-D2).
pub(crate) const FOLDER_SYNC_NEW_SESSION: &str = "This session started before folder sync was on. \
     Start a new session so the terminal can follow the folder you browse; the current one stays as it is.";

/// What the folder sync setting (a checkbox, not the header chip) does: it only changes the opt-in.
pub(crate) const FOLDER_SYNC_SETTING: &str =
    "Folder sync lets the terminal follow the folder you browse (shell integration); it applies to new terminal sessions.";

/// T-369: the one-time tip after the first `cd` that leaves the browser behind while folder sync is off.
pub(crate) const SYNC_TIP: &str =
    "The terminal moved but the browser did not. Turn on folder sync with the chip in the terminal header to keep them together.";

/// T-369 R5: the same tip when folder sync is on but the terminal is in Independent mode.
pub(crate) const SYNC_TIP_INDEPENDENT: &str =
    "The terminal moved but the browser did not. Pick Follow browser in the terminal's mode menu to keep them together.";

/// The notice shown when the shell-integration opt-in changes.
pub fn shell_integration_notice(on: bool) -> &'static str {
    if on { "Shell integration on: new terminal sessions can follow the browser" } else { "Shell integration off" }
}

/// The terminal font size from Settings (R19); read at every draw, so open terminals follow a change.
pub(crate) fn terminal_font_size(cx: &App) -> Pixels {
    px(f32::from(cx.global::<Settings>().terminal_font_size()))
}

/// Grid line height: about 1.33 x the font size, whole pixels (16 at 12 pt).
pub(crate) fn line_height(font_size: Pixels) -> Pixels {
    (font_size * (4. / 3.)).round()
}

/// The grid's column width: the advance of the font actually used.
pub(crate) fn cell_width(text_system: &WindowTextSystem, font: &Font, font_size: Pixels) -> Pixels {
    let font_id = text_system.resolve_font(font);
    text_system.advance(font_id, font_size, 'M').map_or(font_size * 0.6, |size| size.width)
}

/// One grid row ready to paint: the cell backgrounds as `x` spans from the row start, then the text.
pub(crate) struct ShapedRow {
    pub(crate) backgrounds: Vec<(Range<Pixels>, Hsla)>,
    pub(crate) line: ShapedLine,
}

fn shape_rows(
    snapshot: &TerminalSnapshot,
    font: &Font,
    font_size: Pixels,
    cell_width: Pixels,
    text_system: &WindowTextSystem,
) -> Vec<ShapedRow> {
    let cursor = snapshot.cursor.filter(|_| !snapshot.exited);
    snapshot
        .rows
        .iter()
        .enumerate()
        .map(|(row_index, row)| {
            let cursor_col = cursor.filter(|(row, _)| *row == row_index).map(|(_, col)| col);
            shape_row(row, cursor_col, font, font_size, cell_width, text_system)
        })
        .collect()
}

/// Shapes one row onto the cell grid: every glyph starts at its column times `cell_width`, so a
/// glyph from a fallback font (powerline, CJK, emoji) cannot shift the rest of the row.
/// Backgrounds are painted per cell span, not by the line: force-width leaves `layout.width` at the
/// shaped width, so a line-painted background would end off the grid.
// gpui-pre's force-width snapping treats a glyph narrower than half a cell as a combining mark,
// so the glyphs after it shift one column left. Rare in terminal fonts, so noted, not fixed.
pub(crate) fn shape_row(
    row: &[SnapshotCell],
    cursor_col: Option<usize>,
    font: &Font,
    font_size: Pixels,
    cell_width: Pixels,
    text_system: &WindowTextSystem,
) -> ShapedRow {
    let mut text = String::with_capacity(row.len());
    let mut runs: Vec<TextRun> = Vec::new();
    let mut current: Option<(CellStyle, usize)> = None;
    let mut backgrounds: Vec<(Range<usize>, u32)> = Vec::new();
    let mut col = 0;
    for cell in row {
        let mut style = cell.style;
        if cursor_col == Some(col) || (cell.wide && cursor_col == Some(col + 1)) {
            style.inverse = !style.inverse;
        }
        let cell_cols = col..col + if cell.wide { 2 } else { 1 };
        let start = text.len();
        text.push(cell.ch);
        if cell.wide {
            // Holds the second column, so the next glyph lands two cells further.
            text.push(' ');
        }
        let len = text.len() - start;
        col = cell_cols.end;
        if let Some(bg) = resolved_colors(style).1 {
            match backgrounds.last_mut() {
                Some((span, color)) if *color == bg && span.end == cell_cols.start => span.end = cell_cols.end,
                _ => backgrounds.push((cell_cols, bg)),
            }
        }
        match &mut current {
            Some((run_style, run_len)) if *run_style == style => *run_len += len,
            _ => {
                if let Some((run_style, run_len)) = current.take() {
                    runs.push(text_run(run_style, run_len, font));
                }
                current = Some((style, len));
            }
        }
    }
    if let Some((run_style, run_len)) = current {
        runs.push(text_run(run_style, run_len, font));
    }
    ShapedRow {
        backgrounds: backgrounds
            .into_iter()
            .map(|(cols, bg)| (cell_width * cols.start as f32..cell_width * cols.end as f32, rgb(bg).into()))
            .collect(),
        line: text_system.shape_line(text.into(), font_size, &runs, Some(cell_width)),
    }
}

/// `(foreground, background)` after `inverse` and the selection; `None` is the panel's own background.
fn resolved_colors(style: CellStyle) -> (u32, Option<u32>) {
    let fg = style.fg.unwrap_or(colors::TEXT);
    let (fg, bg) = if style.inverse { (style.bg.unwrap_or(colors::TERMINAL_BG), Some(fg)) } else { (fg, style.bg) };
    (fg, if style.selected { Some(colors::SELECTION) } else { bg })
}

fn text_run(style: CellStyle, len: usize, font: &Font) -> TextRun {
    let fg = resolved_colors(style).0;
    let mut run_font = font.clone();
    if style.bold {
        run_font.weight = FontWeight::BOLD;
    }
    if style.italic {
        run_font.style = FontStyle::Italic;
    }
    TextRun {
        len,
        font: run_font,
        color: rgb(fg).into(),
        background_color: None,
        underline: style.underline.then(|| UnderlineStyle { thickness: px(1.), color: None, wavy: false }),
        strikethrough: None,
    }
}

/// Test seam: the headless UI tests read follow state and the screen, and pick a mode the way
/// the dropdown does.
#[cfg(test)]
impl TerminalPanel {
    pub(crate) fn choose_mode(&self, label: &'static str, cx: &mut App) {
        self.mode_select.update(cx, |_, cx| cx.emit(SelectEvent::Confirm(Some(label))));
    }

    pub(crate) fn start_pool(&self) -> &'static Pool {
        self.start_pool
    }

    pub(crate) fn binding_label(&self) -> &str {
        &self.binding_label
    }

    pub(crate) fn active_follow(&self) -> Option<&FollowController> {
        self.tabs.get(self.active).map(|tab| &tab.follow)
    }

    /// The note or error the header shows.
    pub(crate) fn header_note(&self) -> Option<&str> {
        self.error.as_deref()
    }

    /// The follow status the header shows for the active session.
    pub(crate) fn header_status(&self) -> String {
        self.tabs.get(self.active).map(|tab| prompt_status(&tab.follow)).unwrap_or_default()
    }

    pub(crate) fn grid_geometry(&self) -> (Bounds<Pixels>, Pixels) {
        self.grid_geometry.get()
    }

    pub(crate) fn active_mouse_mode(&self) -> Option<wayfold_core::terminal::MouseMode> {
        self.tabs.get(self.active).map(|tab| tab.session.mouse_mode())
    }

    /// The visible rows' text, trailing blanks trimmed.
    pub(crate) fn visible_lines(&self) -> Vec<String> {
        self.tabs.get(self.active).map(|tab| tab.session.snapshot().text_lines()).unwrap_or_default()
    }

    /// The active session's text, scrollback included. The session only shows one screen, so this
    /// scrolls to the top and back down a line at a time; the live screen is reached when the view,
    /// cursor included, equals the one taken at the bottom.
    pub(crate) fn active_text(&self) -> String {
        use wayfold_core::terminal::SCROLLBACK_LINES;
        let Some(tab) = self.tabs.get(self.active) else {
            return String::new();
        };
        let session = &tab.session;
        let view_key = |view: &TerminalSnapshot| (view.text_lines(), view.cursor);
        let live = view_key(&session.snapshot());
        session.scroll(SCROLLBACK_LINES as i32);
        let mut view = session.snapshot();
        let mut lines = view.text_lines();
        let mut steps = 0;
        while view_key(&view) != live {
            assert!(steps < SCROLLBACK_LINES, "the live screen changed while reading the scrollback");
            session.scroll(-1);
            view = session.snapshot();
            lines.extend(view.text_lines().pop());
            steps += 1;
        }
        lines.join("\n")
    }

    /// `(rows, columns)` of the active session's grid, as the last draw sized it.
    pub(crate) fn active_grid_size(&self) -> Option<(usize, usize)> {
        let snapshot = self.tabs.get(self.active)?.session.snapshot();
        Some((snapshot.rows.len(), snapshot.rows.first().map_or(0, Vec::len)))
    }

    pub(crate) fn session_count(&self) -> usize {
        self.tabs.len()
    }

    /// Closes a tab as its close button does, also while the pane is hidden.
    pub(crate) fn close_tab(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.close_session(index, window, cx);
    }

    /// Drops every session (killing its shell) without spawning a new one, unlike closing the last tab.
    pub(crate) fn close_all_sessions(&mut self, cx: &mut Context<Self>) {
        for tab in std::mem::take(&mut self.tabs) {
            Self::end_agent_session(&tab, cx);
        }
        cx.notify();
    }
}

/// Test seam: what the panel wrote to any PTY, keys included.
#[cfg(test)]
pub(crate) mod test_pty {
    use std::ffi::OsString;

    pub(crate) static WRITES: std::sync::Mutex<Vec<Vec<u8>>> = std::sync::Mutex::new(Vec::new());
    /// argv of every program session (ssh) the panel opened; each runs `cat` instead, so no test
    /// reaches a server.
    pub(crate) static PROGRAMS: std::sync::Mutex<Vec<Vec<OsString>>> = std::sync::Mutex::new(Vec::new());

    pub(super) fn stand_in(argv: Vec<OsString>) -> Vec<OsString> {
        PROGRAMS.lock().unwrap_or_else(std::sync::PoisonError::into_inner).push(argv);
        vec!["/bin/cat".into()]
    }
}

/// An icon-only ghost button whose tooltip is also its accessible name.
fn glyph_button(id: ElementId, ico: &'static str, tip: &'static str) -> Button {
    Button::new(id).ghost().icon(icon(ico)).accessibility_label(tip).tooltip(tip)
}

#[cfg(test)]
mod tests {
    use super::prompt_status;
    use wayfold_core::terminal::{FollowController, Integration, ShellEvent, ShellKind};

    fn zsh_follow() -> FollowController {
        let mut follow = FollowController::new(&Integration::Supported(ShellKind::Zsh));
        follow.on_shell_event(ShellEvent::PromptStart);
        follow
    }

    #[test]
    fn prompt_status_names_what_holds_the_cd_back() {
        let mut follow = zsh_follow();
        follow.on_user_input(b"make\r", false);
        follow.on_shell_event(ShellEvent::CommandStart);
        follow.request_cd("/x".into());
        assert_eq!(prompt_status(&follow), "Shell is busy: cd /x runs when the program ends");
        follow.on_user_input(b"ls", false);
        assert_eq!(prompt_status(&follow), "Waiting to cd /x: run or clear the typed command (Ctrl-C)", "busy with typed text");

        let mut after_command = zsh_follow();
        after_command.on_user_input(b"true\r", false);
        after_command.request_cd("/x".into());
        assert_eq!(prompt_status(&after_command), "Waiting for the shell prompt to cd /x");
    }
}
