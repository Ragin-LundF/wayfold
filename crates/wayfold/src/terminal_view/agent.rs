//! Agent awareness in the terminal panel (spec 08 T5, design "T4 design"): polls each session for
//! a coding agent, and renders the status row, the tab badges and the footer badge.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use super::{TerminalPanel, TerminalPanelEvent, TerminalTab};
use crate::app::settings_model::Settings;
use crate::ui::browser::{SpinningIcon, icon};
use crate::ui::shell::theme::{NARROW_W, Palette, STATUS_H, palette};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{Icon, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use wayfold_core::changes::AgentSession;
use wayfold_core::pool;
use wayfold_core::terminal::{
    AgentActivity, AgentSample, AgentState, AgentStatus, BlockedKind, FollowMode, ForegroundProcess, ForegroundQuery, INTEGRATION_OFF,
    Integration, same_dir,
};

/// A session is sampled at least this often, and again soon after output (spec 08 NFR).
const POLL_EVERY: Duration = Duration::from_secs(1);
/// At most one sample per this gap, however busy the output.
const MIN_GAP: Duration = Duration::from_millis(250);
/// The waiting message is cut to this many characters (T4 "Very long task or msg").
const MSG_CHARS: usize = 120;
/// The folder chip keeps this many characters of the path's end, so it fits its 320 px.
const CHIP_PATH_CHARS: usize = 36;
/// No agent jump while the user moved the bound pane this recently (T4 design: 5 seconds).
pub(crate) const AGENT_JUMP_GRACE: Duration = Duration::from_secs(5);
pub(crate) const NOT_WHILE_AGENT: &str = "Not available while an agent runs";
/// The disabled Follow mode select gives the reason in its label: a select has no description.
pub(crate) const FOLLOW_MODE_WHILE_AGENT: &str = "Follow mode, not available while an agent runs";

/// The colour role of a state: never the only signal, the icon shape and the word always differ.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Tone {
    Muted,
    Accent,
    Warning,
    Success,
    Danger,
}

impl Tone {
    pub(crate) fn color(self, p: &Palette) -> Hsla {
        match self {
            Tone::Muted => p.muted,
            Tone::Accent => p.accent,
            Tone::Warning => p.warning,
            Tone::Success => p.success,
            Tone::Danger => p.danger,
        }
    }
}

/// How one agent state looks: the pill text, its icon and colour (T4 "States").
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct AgentLook {
    pub(crate) pill: String,
    pub(crate) icon: &'static str,
    pub(crate) tone: Tone,
    pub(crate) spinning: bool,
}

pub(crate) fn agent_look(state: &AgentState, now: Instant) -> AgentLook {
    let look = |pill: &str, icon, tone| AgentLook { pill: pill.to_owned(), icon, tone, spinning: false };
    if let Some(quiet) = state.quiet_for(now) {
        return look(&format!("Working · quiet {} min", quiet.as_secs() / 60), "loader-circle", Tone::Muted);
    }
    match state.status {
        AgentActivity::Running => look("Running", "dot", Tone::Muted),
        AgentActivity::Ready => look("Ready", "dot", Tone::Muted),
        AgentActivity::Working => AgentLook {
            spinning: true,
            ..look(&state.progress.map_or("Working".to_owned(), |p| format!("Working {p}%")), "loader-circle", Tone::Accent)
        },
        AgentActivity::Waiting(Some(BlockedKind::Permission)) => look("Waiting for permission", "hand", Tone::Warning),
        AgentActivity::Waiting(Some(BlockedKind::Question)) => look("Waiting for answer", "circle-question-mark", Tone::Warning),
        AgentActivity::Waiting(Some(BlockedKind::Auth)) => look("Sign-in needed", "key-round", Tone::Warning),
        AgentActivity::Waiting(None) => look("Waiting for you", "hand", Tone::Warning),
        AgentActivity::Finished => look("Finished", "check", Tone::Success),
        AgentActivity::Error => look("Error", "triangle-alert", Tone::Danger),
    }
}

/// The pill as a phrase inside a sentence: `working 40 percent`, `waiting for permission`.
fn spoken(pill: &str) -> String {
    lower_first(&pill.replace('%', " percent").replace(" ·", ","))
}

fn lower_first(text: &str) -> String {
    let mut chars = text.chars();
    chars.next().map(|first| first.to_lowercase().chain(chars).collect()).unwrap_or_default()
}

/// The activity card's agent line (RD-10), e.g. `Claude Code: working 40% in shop`.
fn activity_text(state: &AgentState, look: &AgentLook) -> String {
    let mut text = format!("{}: {}", state.name, lower_first(&look.pill));
    let shown = state.cwd.as_deref().map(crate::demo::shown_path);
    if let Some(folder) = shown.as_deref().map(std::path::Path::new).and_then(std::path::Path::file_name) {
        text.push_str(&format!(" in {}", folder.to_string_lossy()));
    }
    text
}

/// The row's text after the name: the question while waiting, else the agent's own task; `None`
/// for the `<agent> · <folder>` fallback (decision 2026-11-29).
pub(crate) fn row_task(state: &AgentState) -> Option<String> {
    if let (AgentActivity::Waiting(_), Some(msg)) = (state.status, &state.msg) {
        return Some(cut(msg, MSG_CHARS));
    }
    state.has_own_task().then(|| state.task.clone())
}

fn cut(text: &str, max_chars: usize) -> String {
    match text.char_indices().nth(max_chars) {
        Some((end, _)) => format!("{}…", &text[..end]),
        None => text.to_owned(),
    }
}

/// Keeps the end of a path, where its folder name is: `…/code/shop`. Starts at a `/` when the
/// kept part has one, so no folder name is cut in half.
fn cut_start(path: &str, max_chars: usize) -> String {
    let count = path.chars().count();
    if count <= max_chars {
        return path.to_owned();
    }
    let (start, _) = path.char_indices().nth(count - max_chars).unwrap_or_default();
    let tail = &path[start..];
    let tail = tail.find('/').map_or(tail, |slash| &tail[slash..]);
    format!("…{tail}")
}

/// Everything the status row shows, so tests read exactly what is drawn.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct AgentRow {
    pub(crate) name: &'static str,
    pub(crate) task: Option<String>,
    pub(crate) folder: Option<PathBuf>,
    pub(crate) look: AgentLook,
    pub(crate) progress: Option<u8>,
    /// The row's accessibility label (T4 "Accessibility"); VoiceOver reads it on focus.
    pub(crate) label: String,
}

pub(crate) fn agent_row(state: &AgentState, now: Instant) -> AgentRow {
    let look = agent_look(state, now);
    let task = row_task(state);
    let folder = state.cwd.clone();
    let mut label = format!("Agent status: {}, {}.", state.name, spoken(&look.pill));
    match (&task, state.status) {
        (Some(msg), AgentActivity::Waiting(_)) if state.msg.is_some() => label.push_str(&format!(" {msg}")),
        (Some(task), _) => label.push_str(&format!(" Task: {task}.")),
        (None, _) => {}
    }
    if let Some(folder) = &folder {
        label.push_str(&format!(" Folder: {}.", crate::demo::shown_path(folder)));
    }
    let progress = state.progress.filter(|_| look.spinning);
    AgentRow { name: state.name, task, folder, look, progress, label }
}

/// Tab button label (`, `) and tooltip (`: `), e.g. `Session 2, Claude Code, waiting for permission`.
pub(crate) fn session_label(number: usize, state: Option<&AgentState>, now: Instant, colon: bool) -> String {
    let sep = if colon { ":" } else { "," };
    match state {
        Some(state) => format!("Session {number}{sep} {}, {}", state.name, spoken(&agent_look(state, now).pill)),
        None => format!("Session {number}"),
    }
}

/// The hidden panel's hint on the footer Terminal button and the activity card's agent line: the most
/// urgent session's state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct StatusBadge {
    /// The Terminal key's hint; `None` for Ready and Running, which the key does not report (T4 answer 6).
    pub(crate) text: Option<&'static str>,
    pub(crate) look: AgentLook,
    /// Agent, state and folder, e.g. `Claude Code: working in shop`.
    pub(crate) activity: String,
}

/// Waiting > error > finished > working > Ready or Running; `None` without an agent.
pub(crate) fn status_badge<'a>(states: impl Iterator<Item = &'a AgentState>, now: Instant) -> Option<StatusBadge> {
    states
        .map(|state| {
            let (rank, text) = match state.status {
                AgentActivity::Waiting(_) => (4, Some("Agent waiting")),
                AgentActivity::Error => (3, Some("Agent error")),
                AgentActivity::Finished => (2, Some("Agent finished")),
                AgentActivity::Working => (1, Some("Agent working")),
                AgentActivity::Running | AgentActivity::Ready => (0, None),
            };
            let look = agent_look(state, now);
            (rank, StatusBadge { text, activity: activity_text(state, &look), look })
        })
        .max_by_key(|(rank, _)| *rank)
        .map(|(_, badge)| badge)
}

/// The 14 px state icon; `color: None` keeps the surrounding text colour (the active tab's fill).
pub(crate) fn state_icon(look: &AgentLook, color: Option<Hsla>) -> AnyElement {
    if look.spinning {
        return SpinningIcon { name: look.icon, color }.into_any_element();
    }
    let icon: Icon = icon(look.icon).size(px(14.)).when_some(color, |icon, color| icon.text_color(color));
    icon.into_any_element()
}

/// An 8 px filled circle; the app has no filled-dot icon.
const DOT_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 8 8"><circle cx="4" cy="4" r="4"/></svg>"#;
/// One pulse of the working dot, there and back (the prototype's 1.2 s).
const PULSE: Duration = Duration::from_millis(1200);

/// The card's state dot. While the agent works it pulses in the scene like the spinner (no view
/// re-renders); GPUI draws it still when the user reduces motion.
fn state_dot(color: Hsla, pulsing: bool) -> Svg {
    let dot = svg().data(DOT_SVG).flex_none().size(px(8.)).text_color(color);
    if !pulsing {
        return dot;
    }
    dot.with_timed_transformation(TimedTransformation::new(PULSE).to(Transformation::alpha(0.35)).alternate())
}

/// What the row drops on a narrow window, in this order: the chip's prefix, the chip, the name.
// shortcut: measured on the window, not the panel (the panel spans the window minus the sidebar);
// measure the panel's own bounds if the panel ever shares its width with something else.
fn fit(window_width: Pixels) -> (bool, bool, bool) {
    let w = f32::from(window_width);
    (w >= NARROW_W, w >= NARROW_W * 0.8, w >= NARROW_W * 0.6)
}

/// The foreground process of one session; the test build can stand in a fake agent.
fn sample_foreground(query: &ForegroundQuery) -> Option<ForegroundProcess> {
    #[cfg(test)]
    if let Some(fake) = test_foreground::FAKE.lock().unwrap().clone() {
        return Some(fake);
    }
    query.foreground()
}

/// Test seam: every poll records its session id in `POLLS`, and `FAKE` (when set) is every session's foreground.
#[cfg(test)]
pub(crate) mod test_foreground {
    use std::sync::Mutex;
    use wayfold_core::terminal::ForegroundProcess;

    pub(crate) static FAKE: Mutex<Option<ForegroundProcess>> = Mutex::new(None);
    pub(crate) static POLLS: Mutex<Vec<u64>> = Mutex::new(Vec::new());
}

/// What the UI thread takes from a session for one sample.
struct SessionSignals {
    statuses: Vec<AgentStatus>,
    window_title: Option<String>,
    exited: bool,
}

impl TerminalPanel {
    /// Polls session `id` until it exits or its tab goes (dropping the task drops the query):
    /// statuses and title on the UI thread, the foreground on `wp-proc` (it may wait on a hung
    /// share), one sample in flight at a time. `kicks` carries "new output".
    pub(super) fn poll_agent(id: u64, query: ForegroundQuery, kicks: async_channel::Receiver<()>, cx: &mut Context<Self>) -> Task<()> {
        cx.spawn(async move |this, cx| {
            loop {
                // The caller contract of `AgentSample`: statuses first, then the foreground.
                let Ok(Some(signals)) = this.update(cx, |panel, _| panel.session_signals(id)) else { return };
                let foreground = if signals.exited {
                    None
                } else {
                    let query = query.clone();
                    pool::proc().run(move || sample_foreground(&query)).await.flatten()
                };
                let exited = signals.exited;
                if this.update(cx, |panel, cx| panel.apply_agent_sample(id, foreground, signals, cx)).is_err() || exited {
                    return;
                }
                let executor = cx.background_executor().clone();
                let sampled = executor.now();
                kicks.recv().with_timeout(POLL_EVERY, &executor).await.ok();
                let gap = executor.now().saturating_duration_since(sampled);
                if gap < MIN_GAP {
                    executor.timer(MIN_GAP - gap).await;
                }
            }
        })
    }

    fn session_signals(&self, id: u64) -> Option<SessionSignals> {
        #[cfg(test)]
        test_foreground::POLLS.lock().unwrap_or_else(std::sync::PoisonError::into_inner).push(id);
        let session = &self.tabs.iter().find(|tab| tab.id == id)?.session;
        Some(SessionSignals { statuses: session.take_agent_statuses(), window_title: session.window_title(), exited: session.is_exited() })
    }

    fn apply_agent_sample(&mut self, id: u64, foreground: Option<ForegroundProcess>, signals: SessionSignals, cx: &mut Context<Self>) {
        let now = cx.background_executor().now();
        let Some(tab) = self.tabs.iter_mut().find(|tab| tab.id == id) else { return };
        let sample = AgentSample {
            foreground: foreground.as_ref(),
            statuses: &signals.statuses,
            window_title: signals.window_title.as_deref(),
            exited: signals.exited,
        };
        let started = tab.agent.update(sample, now);
        let agent_cwd = tab.agent.state().and_then(|state| state.cwd.clone());
        // The folder comes from the process (`AgentState::cwd`), never from an OSC 7501 text.
        let session = tab
            .agent
            .state()
            .and_then(|state| Some(AgentSession { agent: state.name, cwd: state.cwd.clone()?, active: state.status.is_active() }));
        if session != tab.agent_session {
            tab.agent_session.clone_from(&session);
            cx.emit(TerminalPanelEvent::AgentSession { session: id, agent: session });
        }
        // Against the last sample's row, so the time alone (`Working · quiet N min`) redraws too.
        let row = tab.agent.state().map(|state| agent_row(state, now));
        if row != tab.agent_row {
            tab.agent_row = row;
            cx.notify();
        }
        self.update_status_badge(cx);
        // Only the active session's agent moves the pane: its row and chip explain the jump, and a
        // background session must never move (or, in follow mode, `cd`) the shell the user works in.
        let active = self.tabs.get(self.active).is_some_and(|tab| tab.id == id);
        if started
            && active
            && let Some(cwd) = agent_cwd
        {
            self.jump_to_agent_folder(cwd, now, cx);
        }
        if active {
            self.watch_for_cd(foreground.as_ref(), cx);
        }
    }

    /// T-369 R2/R5: the first `cd` that leaves the browser behind while the terminal is in
    /// Independent mode (folder sync off, or on but not following) asks the Workspace for the
    /// one-time tip. It only reads the poll's sample: nothing goes to the PTY.
    fn watch_for_cd(&mut self, foreground: Option<&ForegroundProcess>, cx: &mut Context<Self>) {
        if cx.global::<Settings>().sync_tip_shown {
            return;
        }
        let Some(tab) = self.tabs.get_mut(self.active) else { return };
        let integration_on = matches!(tab.session.integration(), Integration::Supported(_));
        let sync_off = matches!(tab.session.integration(), Integration::Unsupported(reason) if reason == INTEGRATION_OFF);
        let may_tip = (integration_on || sync_off) && tab.follow.mode() == FollowMode::Independent;
        // Only the shell itself in front reports a `cd`; an agent's folder is not the user's (R6).
        // The agent check is implied by the pid check; it stays as R6's explicit statement.
        let shell_cwd = foreground.filter(|fg| Some(fg.pid) == tab.session.shell_pid()).and_then(|fg| fg.cwd.as_deref());
        let Some(cwd) = shell_cwd.filter(|_| may_tip && tab.agent.state().is_none()) else { return };
        if tab.cd_watch.observe(cwd, &self.browser_path) {
            cx.emit(TerminalPanelEvent::SyncTip { integration_on });
        }
    }

    /// R4: a new agent's folder opens once in the bound pane, through the chip's event, so it is an
    /// ordinary navigation that Back undoes. Nothing is written to the PTY.
    fn jump_to_agent_folder(&mut self, cwd: PathBuf, now: Instant, cx: &mut Context<Self>) {
        let user_moved_lately = self.browser_moved_at.is_some_and(|at| now.saturating_duration_since(at) < AGENT_JUMP_GRACE);
        if same_dir(&cwd, &self.browser_path) || user_moved_lately || !cx.global::<Settings>().open_agent_folder {
            return;
        }
        self.agent_jump = Some(cwd.clone());
        cx.emit(TerminalPanelEvent::AgentFolder(cwd));
    }

    /// A closed session's agent window closes with it.
    pub(super) fn end_agent_session(tab: &TerminalTab, cx: &mut Context<Self>) {
        if tab.agent_session.is_some() {
            cx.emit(TerminalPanelEvent::AgentSession { session: tab.id, agent: None });
        }
    }

    /// Each session's agent as last sent with `AgentSession`, for a Workspace that starts tracking.
    pub(crate) fn agent_sessions(&self) -> Vec<(u64, AgentSession)> {
        self.tabs.iter().filter_map(|tab| Some((tab.id, tab.agent_session.clone()?))).collect()
    }

    /// Tells the Workspace when the footer badge changes; it shows it while the panel is hidden.
    pub(super) fn update_status_badge(&mut self, cx: &mut Context<Self>) {
        let badge = status_badge(self.tabs.iter().filter_map(|tab| tab.agent.state()), cx.background_executor().now());
        if badge != self.status_badge {
            self.status_badge.clone_from(&badge);
            cx.emit(TerminalPanelEvent::AgentBadge(badge));
        }
    }

    /// True while an agent holds the active session: follow and "Sync now" have no effect then.
    pub(super) fn agent_runs(&self) -> bool {
        self.tabs.get(self.active).is_some_and(|tab| tab.agent.state().is_some())
    }

    /// The active session's status card on top of the terminal (RD-12), or nothing while no agent runs
    /// there (the header is unchanged).
    pub(super) fn render_agent_row(&self, window: &Window, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let row = self.tabs.get(self.active).and_then(|tab| tab.agent_row.clone());
        let Some(row) = row else {
            // The focused row went with its agent: the terminal is the next useful stop.
            if self.agent_row_focus.is_focused(window) {
                cx.defer_in(window, |this, window, cx| this.focus_handle.focus(window, cx));
            }
            return None;
        };
        let p = palette(cx);
        let (chip_prefix, chip, name) = fit(window.viewport_size().width);
        let tone = row.look.tone.color(&p);
        let folder_chip = row.folder.clone().filter(|_| chip).map(|folder| {
            let full = crate::demo::shown_path(&folder);
            let shown = cut_start(&full, CHIP_PATH_CHARS);
            Button::new("terminal-agent-folder")
                .outline()
                .small()
                .label(if chip_prefix { format!("Agent in {shown}") } else { shown })
                .text_color(p.muted)
                .max_w(px(320.))
                .tooltip(format!("Show this folder in the browser: {full}"))
                .accessibility_label(format!("Show agent folder in the browser: {full}"))
                .on_click(cx.listener(move |_, _, _, cx| cx.emit(TerminalPanelEvent::ShowFolder(folder.clone()))))
        });
        let changes = Button::new("terminal-agent-changes")
            .ghost()
            .small()
            .icon(icon("file-diff"))
            .when(chip, |b| b.label("Changes…"))
            .tooltip("Files changed while an agent ran in its folder")
            .accessibility_label("Agent changes…")
            .on_click(cx.listener(|_, _, _, cx| cx.emit(TerminalPanelEvent::ShowAgentChanges)));
        let task = row.task.clone().map(|task| {
            let tip = SharedString::from(task.clone());
            div()
                .id("terminal-agent-task")
                .min_w_0()
                .truncate()
                .child(format!("· {task}"))
                .tooltip(move |window, cx| gpui_kit::component::tooltip::Tooltip::new(tip.clone()).build(window, cx))
        });
        let line = h_flex()
            .min_h(px(STATUS_H - 8.))
            .gap_2()
            .child(state_dot(tone, row.look.spinning))
            .when(name, |line| line.child(div().flex_none().font_weight(FontWeight::SEMIBOLD).child(row.name)))
            .children(task)
            .child(div().flex_1())
            .child(changes)
            .children(folder_chip)
            // The pill's icon stays still: the dot is the card's one motion.
            .child(h_flex().flex_none().gap_1().text_color(tone).child(icon(row.look.icon).size(px(14.))).child(row.look.pill.clone()));
        Some(
            v_flex()
                .id("terminal-agent-row")
                .debug_selector(|| "terminal-agent-row".into())
                .role(Role::Status)
                .aria_label(SharedString::from(row.label.clone()))
                .track_focus(&self.agent_row_focus)
                .flex_none()
                .m(px(10.))
                .px_3()
                .py_1()
                .gap_1()
                .rounded(px(10.))
                .bg(p.paper)
                .border_1()
                .border_color(p.line)
                .shadow_sm()
                .text_xs()
                .text_color(p.text)
                .on_click(cx.listener(|this, _, window, cx| this.focus_handle.focus(window, cx)))
                .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                    if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                        this.focus_handle.focus(window, cx);
                        cx.stop_propagation();
                    }
                }))
                .child(line)
                .when_some(row.progress, |card, progress| {
                    card.child(
                        div()
                            .h(px(2.))
                            .rounded_full()
                            .bg(p.line)
                            .child(div().h_full().rounded_full().w(relative(f32::from(progress) / 100.)).bg(p.accent)),
                    )
                }),
        )
    }
}

/// Test seam: tests drive a tab's tracker by hand and read the row exactly as it is drawn.
#[cfg(test)]
impl TerminalPanel {
    /// Feeds one sample to tab `index`, as a poll would; that tab's own polling stops for good, so
    /// the real foreground (the test's shell) cannot clear the fed agent.
    pub(crate) fn feed_agent(
        &mut self,
        index: usize,
        foreground: Option<ForegroundProcess>,
        statuses: Vec<AgentStatus>,
        cx: &mut Context<Self>,
    ) {
        let tab = &mut self.tabs[index];
        tab._agent_poll = Task::ready(());
        let (id, window_title) = (tab.id, tab.session.window_title());
        self.apply_agent_sample(id, foreground, SessionSignals { statuses, window_title, exited: false }, cx);
    }

    pub(crate) fn agent_state(&self, index: usize) -> Option<&AgentState> {
        self.tabs.get(index)?.agent.state()
    }

    pub(crate) fn active_agent_row(&self, now: Instant) -> Option<AgentRow> {
        Some(agent_row(self.agent_state(self.active)?, now))
    }

    pub(crate) fn active_tab_id(&self) -> u64 {
        self.tabs[self.active].id
    }

    pub(crate) fn activate_tab(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.activate(index, window, cx);
    }

    pub(crate) fn agent_row_focus(&self) -> FocusHandle {
        self.agent_row_focus.clone()
    }
}

#[cfg(test)]
mod tests {
    // Not `super::*`: GPUI's `test` attribute would shadow the std one.
    use super::{
        AgentActivity, AgentState, BlockedKind, Duration, Instant, Tone, agent_look, agent_row, cut_start, session_label, status_badge,
    };

    #[test]
    fn the_folder_chip_keeps_the_end_of_a_long_path_from_a_slash() {
        assert_eq!(cut_start("/Users/someone/projects/code/shop", 12), "…/code/shop");
        assert_eq!(cut_start("/work/shop", 12), "/work/shop", "short paths stay whole");
        assert_eq!(cut_start("/a/averyveryverylongfoldername", 8), "…ldername", "no slash in the kept part: cut by characters");
        assert_eq!(cut_start("/ä/öööö/üü", 5), "…/üü", "counts characters, not bytes");
    }

    fn state(status: AgentActivity) -> AgentState {
        AgentState {
            name: "Claude Code",
            task: "Claude Code · shop".into(),
            status,
            progress: None,
            msg: None,
            cwd: Some("/work/shop".into()),
            since: Instant::now(),
        }
    }

    #[test]
    fn every_state_has_its_own_pill_icon_and_tone() {
        let now = Instant::now();
        let cases = [
            (AgentActivity::Running, "Running", "dot", Tone::Muted),
            (AgentActivity::Ready, "Ready", "dot", Tone::Muted),
            (AgentActivity::Working, "Working", "loader-circle", Tone::Accent),
            (AgentActivity::Waiting(Some(BlockedKind::Permission)), "Waiting for permission", "hand", Tone::Warning),
            (AgentActivity::Waiting(Some(BlockedKind::Question)), "Waiting for answer", "circle-question-mark", Tone::Warning),
            (AgentActivity::Waiting(Some(BlockedKind::Auth)), "Sign-in needed", "key-round", Tone::Warning),
            (AgentActivity::Waiting(None), "Waiting for you", "hand", Tone::Warning),
            (AgentActivity::Finished, "Finished", "check", Tone::Success),
            (AgentActivity::Error, "Error", "triangle-alert", Tone::Danger),
        ];
        for (status, pill, icon, tone) in cases {
            let look = agent_look(&state(status), now);
            assert_eq!((look.pill.as_str(), look.icon, look.tone), (pill, icon, tone), "{status:?}");
            assert_eq!(look.spinning, status == AgentActivity::Working);
        }
    }

    #[test]
    fn progress_shows_in_the_pill_and_a_silent_worker_goes_quiet_without_spinning() {
        let working = AgentState { progress: Some(40), ..state(AgentActivity::Working) };
        let now = working.since;
        assert_eq!(agent_look(&working, now).pill, "Working 40%");
        assert_eq!(agent_row(&working, now).progress, Some(40));

        let quiet = agent_look(&working, now + Duration::from_secs(12 * 60 + 30));
        assert_eq!((quiet.pill.as_str(), quiet.tone, quiet.spinning), ("Working · quiet 12 min", Tone::Muted, false));
        assert_eq!(agent_row(&working, now + Duration::from_secs(11 * 60)).progress, None, "no bar while quiet");
    }

    #[test]
    fn the_row_shows_no_fallback_task_and_the_question_while_waiting() {
        let now = Instant::now();
        let plain = agent_row(&state(AgentActivity::Running), now);
        assert_eq!(plain.task, None);
        assert_eq!(plain.label, "Agent status: Claude Code, running. Folder: /work/shop.");

        let titled = AgentState { task: "Fix login bug".into(), progress: Some(40), ..state(AgentActivity::Working) };
        assert_eq!(
            agent_row(&titled, now).label,
            "Agent status: Claude Code, working 40 percent. Task: Fix login bug. Folder: /work/shop."
        );

        let long = "x".repeat(300);
        let waiting =
            AgentState { msg: Some(long), task: "Fix login bug".into(), ..state(AgentActivity::Waiting(Some(BlockedKind::Permission))) };
        let row = agent_row(&waiting, now);
        assert_eq!(row.task, Some(format!("{}…", "x".repeat(120))), "the question wins, cut to 120 characters");
        assert!(row.label.starts_with("Agent status: Claude Code, waiting for permission. xxx"));

        let no_msg = agent_row(&AgentState { task: "Fix login bug".into(), ..state(AgentActivity::Waiting(None)) }, now);
        assert_eq!(no_msg.task.as_deref(), Some("Fix login bug"), "without a question the task stays");
    }

    #[test]
    fn the_status_badge_shows_the_most_urgent_session_and_no_key_hint_for_ready_or_running() {
        let now = Instant::now();
        let badge = |states: &[AgentState]| status_badge(states.iter(), now).and_then(|b| b.text);
        assert_eq!(badge(&[]), None);
        let ready = status_badge([state(AgentActivity::Ready), state(AgentActivity::Running)].iter(), now);
        assert_eq!(ready.map(|b| b.text), Some(None), "the card still shows the agent, the key has no hint");
        assert_eq!(badge(&[state(AgentActivity::Working)]), Some("Agent working"));
        assert_eq!(badge(&[state(AgentActivity::Working), state(AgentActivity::Finished)]), Some("Agent finished"));
        assert_eq!(badge(&[state(AgentActivity::Finished), state(AgentActivity::Error)]), Some("Agent error"));
        assert_eq!(
            badge(&[state(AgentActivity::Error), state(AgentActivity::Waiting(None)), state(AgentActivity::Working)]),
            Some("Agent waiting")
        );
    }

    #[test]
    fn the_badge_activity_names_agent_state_and_folder() {
        let now = Instant::now();
        let activity = |state: AgentState| status_badge([state].iter(), now).map(|b| b.activity);
        let working = AgentState { progress: Some(40), ..state(AgentActivity::Working) };
        assert_eq!(activity(working).as_deref(), Some("Claude Code: working 40% in shop"));
        let no_folder = AgentState { cwd: None, ..state(AgentActivity::Finished) };
        assert_eq!(activity(no_folder).as_deref(), Some("Claude Code: finished"));
    }

    #[test]
    fn session_labels_name_the_agent_and_its_state() {
        let now = Instant::now();
        let waiting = state(AgentActivity::Waiting(Some(BlockedKind::Permission)));
        assert_eq!(session_label(2, Some(&waiting), now, false), "Session 2, Claude Code, waiting for permission");
        assert_eq!(session_label(2, Some(&waiting), now, true), "Session 2: Claude Code, waiting for permission");
        assert_eq!(session_label(3, None, now, false), "Session 3");
    }
}
