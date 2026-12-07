//! Agent awareness (T3): a pure tracker that combines a session's foreground process, its OSC 7501
//! statuses and its window title into one agent state for the status row (T4 design).
//!
//! Only the foreground process decides whether an agent runs; OSC 7501 is unsigned and only
//! counts while a known agent holds the terminal.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use super::process::ForegroundProcess;
use super::program_status::{AgentStatus, BlockedKind, ProgramState};

/// A working agent without any update for this long is quiet (T4 "Working · quiet").
pub const QUIET_AFTER: Duration = Duration::from_secs(10 * 60);

/// Executable name and display name of each known agent; T1 saw both as native binaries.
// shortcut: an npm-installed agent runs as `node`, and a wrapper script named `claude` runs as its
// shell (e.g. `bash`); neither is detected. Add an argv check (sysctl KERN_PROCARGS2) when seen.
pub const AGENTS: [(&str, &str); 2] = [("claude", "Claude Code"), ("codex", "Codex")];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AgentActivity {
    /// No status yet, or a state this version does not know.
    Running,
    /// Waits for a prompt: `idle`, or `clear` while the agent still runs.
    Ready,
    Working,
    /// Blocked on the user; the reason when the agent named a known one.
    Waiting(Option<BlockedKind>),
    /// A turn completed; the user is next.
    Finished,
    Error,
}

impl AgentActivity {
    /// T364-Q3: changes in the agent's folder may be its own while it works, runs without a status yet or
    /// waits on the user mid-turn; Ready, Finished and Error end its active period.
    pub fn is_active(self) -> bool {
        matches!(self, Self::Working | Self::Running | Self::Waiting(_))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgentState {
    /// `Claude Code` or `Codex`.
    pub name: &'static str,
    /// OQ-A4: the agent's 7501 title, else its window title, else `<name> · <folder>`.
    pub task: String,
    pub status: AgentActivity,
    /// 0 to 100; only while working, and only when the agent sends it.
    pub progress: Option<u8>,
    /// What the agent asks while waiting (7501 `msg`).
    pub msg: Option<String>,
    /// From the process, never from a sequence.
    pub cwd: Option<PathBuf>,
    /// The last status update, or the agent's start.
    pub since: Instant,
}

impl AgentState {
    /// How long a working agent has been silent, once that is at least [`QUIET_AFTER`]. Other states
    /// never go quiet: waiting or finished may rightly last for hours.
    pub fn quiet_for(&self, now: Instant) -> Option<Duration> {
        let silent = now.saturating_duration_since(self.since);
        (self.status == AgentActivity::Working && silent >= QUIET_AFTER).then_some(silent)
    }

    /// False while the task is only the `<name> · <folder>` fallback, which says nothing new next to
    /// the name and the folder (the row then shows no task text).
    pub fn has_own_task(&self) -> bool {
        self.task != fallback_task(self.name, self.cwd.as_deref())
    }
}

/// One poll of a session.
pub struct AgentSample<'a> {
    /// Sample it after taking `statuses`, so the statuses an agent sends right at its start count.
    pub foreground: Option<&'a ForegroundProcess>,
    pub statuses: &'a [AgentStatus],
    pub window_title: Option<&'a str>,
    pub exited: bool,
}

#[derive(Default)]
pub struct AgentTracker {
    current: Option<Tracked>,
}

struct Tracked {
    pid: libc::pid_t,
    state: AgentState,
    status_title: Option<String>,
    /// The title the agent found (usually the shell's); ignored until the agent sets its own.
    inherited_title: Option<String>,
}

impl AgentTracker {
    /// The agent of this session; `None` while no known agent holds the terminal.
    pub fn state(&self) -> Option<&AgentState> {
        self.current.as_ref().map(|tracked| &tracked.state)
    }

    /// True when this sample starts a new agent (a new pid), the moment R4 opens its folder once.
    pub fn update(&mut self, sample: AgentSample<'_>, now: Instant) -> bool {
        let agent = sample.foreground.filter(|_| !sample.exited).and_then(|process| Some((process, agent_name(&process.name)?)));
        let Some((process, name)) = agent else {
            self.current = None;
            return false;
        };
        let started = self.current.as_ref().is_none_or(|tracked| tracked.pid != process.pid);
        if started {
            // shortcut: a title the agent set before this first poll counts as inherited and shows
            // only once it changes; snapshot the title one poll earlier if that is ever missed.
            self.current = Some(Tracked::new(process, name, sample.window_title, now));
        }
        let Some(tracked) = &mut self.current else { return started };
        if process.cwd.is_some() {
            tracked.state.cwd.clone_from(&process.cwd);
        }
        if tracked.inherited_title.as_deref() != sample.window_title {
            tracked.inherited_title = None;
        }
        // Subagents report with their own `id` (spec research 1); the MVP shows the root agent only.
        for status in sample.statuses.iter().filter(|status| status.id.is_none()) {
            tracked.apply(status, now);
        }
        tracked.state.task = tracked.task(sample.window_title);
        started
    }
}

impl Tracked {
    fn new(process: &ForegroundProcess, name: &'static str, window_title: Option<&str>, now: Instant) -> Self {
        let state = AgentState {
            name,
            task: String::new(),
            status: AgentActivity::Running,
            progress: None,
            msg: None,
            cwd: process.cwd.clone(),
            since: now,
        };
        Self { pid: process.pid, state, status_title: None, inherited_title: window_title.map(str::to_owned) }
    }

    fn apply(&mut self, status: &AgentStatus, now: Instant) {
        let state = &mut self.state;
        state.since = now;
        state.progress = None;
        state.msg = None;
        state.status = match status.state {
            ProgramState::Idle => AgentActivity::Ready,
            ProgramState::Clear => {
                self.status_title = None;
                AgentActivity::Ready
            }
            ProgramState::Working => {
                state.progress = status.progress;
                AgentActivity::Working
            }
            ProgramState::Blocked => {
                state.msg.clone_from(&status.msg);
                AgentActivity::Waiting(status.kind)
            }
            ProgramState::Done => AgentActivity::Finished,
            ProgramState::Error => AgentActivity::Error,
            ProgramState::Unknown => AgentActivity::Running,
        };
        if status.title.is_some() {
            self.status_title.clone_from(&status.title);
        }
    }

    fn task(&self, window_title: Option<&str>) -> String {
        let name = self.state.name;
        let window_task = window_title.filter(|_| self.inherited_title.is_none()).and_then(|title| task_from_window_title(title, name));
        self.status_title.clone().or(window_task).unwrap_or_else(|| fallback_task(name, self.state.cwd.as_deref()))
    }
}

/// OQ-A4's last resort: `<name> · <folder>`, or the name alone while the cwd is unknown.
fn fallback_task(name: &str, cwd: Option<&Path>) -> String {
    match cwd.and_then(Path::file_name) {
        Some(folder) => format!("{name} · {}", folder.to_string_lossy()),
        None => name.to_owned(),
    }
}

fn agent_name(executable: &str) -> Option<&'static str> {
    AGENTS.iter().find(|(exe, _)| *exe == executable).map(|(_, name)| *name)
}

/// The window title without status glyphs; Codex's `<task> | <dir>` gives `<task>`. A bare agent
/// name (Claude's idle title) says nothing about the task.
fn task_from_window_title(title: &str, name: &str) -> Option<String> {
    let title = title.trim_start_matches(|c: char| c.is_whitespace() || is_status_glyph(c));
    let title = if name == "Codex" { title.rsplit_once(" | ").map_or(title, |(task, _)| task) } else { title };
    let title = title.trim();
    (!title.is_empty() && !title.eq_ignore_ascii_case(name)).then(|| title.to_owned())
}

/// Spinners and state marks agents put in front of a title: Codex's braille spinner, Claude's
/// hourglass and its `·✢✳✶✻✽` spinner (dingbats), dots and circles.
fn is_status_glyph(c: char) -> bool {
    matches!(c, '\u{00B7}' | '\u{FE0E}' | '\u{FE0F}' | '\u{2300}'..='\u{23FF}' | '\u{25A0}'..='\u{25FF}' | '\u{2700}'..='\u{27BF}' | '\u{2800}'..='\u{28FF}')
}

#[cfg(test)]
mod tests {
    use super::*;

    fn process(pid: libc::pid_t, name: &str, cwd: &str) -> ForegroundProcess {
        ForegroundProcess { pid, name: name.into(), cwd: Some(cwd.into()) }
    }

    fn status(state: ProgramState) -> AgentStatus {
        AgentStatus { state, app: Some("claude-code".into()), kind: None, id: None, progress: None, title: None, msg: None }
    }

    struct Fixture {
        tracker: AgentTracker,
        start: Instant,
    }

    impl Fixture {
        fn new() -> Self {
            Self { tracker: AgentTracker::default(), start: Instant::now() }
        }

        fn poll(
            &mut self,
            foreground: &ForegroundProcess,
            statuses: &[AgentStatus],
            title: Option<&str>,
            after_secs: u64,
        ) -> Option<AgentState> {
            let sample = AgentSample { foreground: Some(foreground), statuses, window_title: title, exited: false };
            self.tracker.update(sample, self.start + Duration::from_secs(after_secs));
            self.tracker.state().cloned()
        }
    }

    #[test]
    fn an_agent_starts_as_running_with_the_folder_as_task() {
        let mut fx = Fixture::new();
        let state = fx.poll(&process(10, "claude", "/work/shop"), &[], None, 0).expect("agent");
        assert_eq!(state.name, "Claude Code");
        assert_eq!(state.task, "Claude Code · shop");
        assert!(!state.has_own_task());
        assert_eq!(state.status, AgentActivity::Running);
        assert_eq!(state.cwd, Some(PathBuf::from("/work/shop")));
        assert_eq!(state.since, fx.start);
        assert_eq!(fx.poll(&process(11, "codex", "/"), &[], None, 1).map(|s| (s.name, s.task)), Some(("Codex", "Codex".into())));
    }

    #[test]
    fn statuses_drive_the_activity_and_reset_progress_and_msg() {
        let mut fx = Fixture::new();
        let claude = process(10, "claude", "/work/shop");
        let blocked =
            AgentStatus { kind: Some(BlockedKind::Permission), msg: Some("trust this folder".into()), ..status(ProgramState::Blocked) };
        let state = fx.poll(&claude, &[blocked], None, 1).expect("agent");
        assert_eq!(
            (state.status, state.msg.as_deref(), state.since),
            (AgentActivity::Waiting(Some(BlockedKind::Permission)), Some("trust this folder"), fx.start + Duration::from_secs(1))
        );

        let working = AgentStatus { progress: Some(40), ..status(ProgramState::Working) };
        let state = fx.poll(&claude, &[working], None, 2).expect("agent");
        assert_eq!((state.status, state.progress, state.msg), (AgentActivity::Working, Some(40), None));

        for (program, activity) in [
            (ProgramState::Done, AgentActivity::Finished),
            (ProgramState::Error, AgentActivity::Error),
            (ProgramState::Idle, AgentActivity::Ready),
            (ProgramState::Unknown, AgentActivity::Running),
            (ProgramState::Blocked, AgentActivity::Waiting(None)),
        ] {
            let state = fx.poll(&claude, &[status(program)], None, 3).expect("agent");
            assert_eq!((state.status, state.progress), (activity, None), "{program:?}");
        }
        let state = fx.poll(&claude, &[status(ProgramState::Working), status(ProgramState::Done)], None, 4).expect("agent");
        assert_eq!(state.status, AgentActivity::Finished, "the last status of a poll wins");
    }

    #[test]
    fn task_prefers_the_status_title_then_the_own_window_title() {
        let mut fx = Fixture::new();
        let claude = process(10, "claude", "/work/shop");
        let shell_title = Some("user@host: ~/work/shop");
        assert_eq!(fx.poll(&claude, &[], shell_title, 0).unwrap().task, "Claude Code · shop", "the shell's title is not the agent's");
        assert_eq!(
            fx.poll(&claude, &[], Some("\u{231B} Claude Code"), 1).unwrap().task,
            "Claude Code · shop",
            "a bare agent name is no task"
        );
        assert_eq!(fx.poll(&claude, &[], Some("\u{2733} Single word reply"), 2).unwrap().task, "Single word reply");
        assert_eq!(fx.poll(&claude, &[], shell_title, 3).unwrap().task, "user@host: ~/work/shop", "once changed, any title counts");

        let titled = AgentStatus { title: Some("Fix login".into()), ..status(ProgramState::Working) };
        let state = fx.poll(&claude, &[titled], Some("Other"), 4).unwrap();
        assert_eq!(state.task, "Fix login");
        assert!(state.has_own_task());
        assert_eq!(
            fx.poll(&claude, &[status(ProgramState::Done)], Some("Other"), 5).unwrap().task,
            "Fix login",
            "kept without a new title"
        );

        let mut fx = Fixture::new();
        let codex = process(20, "codex", "/work/shop");
        fx.poll(&codex, &[], None, 0);
        assert_eq!(fx.poll(&codex, &[], Some("\u{280B} reply with ok | shop"), 0).unwrap().task, "reply with ok");
        assert_eq!(fx.poll(&codex, &[], Some("a | b | shop"), 1).unwrap().task, "a | b");
        assert_eq!(fx.poll(&codex, &[], Some("\u{2819} shop"), 2).unwrap().task, "shop");
        assert_eq!(fx.poll(&codex, &[], Some("\u{2819} "), 3).unwrap().task, "Codex · shop");
    }

    #[test]
    fn subagent_statuses_leave_the_root_agent_alone() {
        let mut fx = Fixture::new();
        let claude = process(10, "claude", "/work/shop");
        let titled = AgentStatus { title: Some("Fix login".into()), ..status(ProgramState::Working) };
        fx.poll(&claude, &[titled], None, 0);
        let sub_done = AgentStatus { id: Some("sub-1".into()), ..status(ProgramState::Done) };
        let sub_clear = AgentStatus { id: Some("sub-1".into()), app: None, ..status(ProgramState::Clear) };
        let state = fx.poll(&claude, &[sub_done, sub_clear], None, 1).expect("the agent still runs");
        assert_eq!((state.status, state.task.as_str()), (AgentActivity::Working, "Fix login"));
    }

    #[test]
    fn clear_means_ready_and_drops_the_status_title() {
        let mut fx = Fixture::new();
        let claude = process(10, "claude", "/work/shop");
        let titled = AgentStatus { title: Some("Fix login".into()), progress: Some(10), ..status(ProgramState::Working) };
        fx.poll(&claude, &[titled], None, 0);
        let clear = AgentStatus { app: None, ..status(ProgramState::Clear) };
        let state = fx.poll(&claude, &[clear], None, 1).expect("the agent still runs");
        assert_eq!((state.status, state.progress, state.task.as_str()), (AgentActivity::Ready, None, "Claude Code · shop"));
    }

    #[test]
    fn only_a_silent_working_agent_goes_quiet() {
        let mut fx = Fixture::new();
        let claude = process(10, "claude", "/work/shop");
        let quiet = QUIET_AFTER.as_secs();
        let state = fx.poll(&claude, &[status(ProgramState::Working)], None, 0).unwrap();
        assert_eq!(state.quiet_for(fx.start + QUIET_AFTER - Duration::from_secs(1)), None);
        assert_eq!(state.quiet_for(fx.start + QUIET_AFTER + Duration::from_secs(60)), Some(QUIET_AFTER + Duration::from_secs(60)));

        let state = fx.poll(&claude, &[], Some("new title"), quiet).unwrap();
        assert_eq!(state.since, fx.start, "a title change is no status update");
        let state = fx.poll(&claude, &[status(ProgramState::Working)], None, quiet).unwrap();
        assert_eq!(state.quiet_for(fx.start + QUIET_AFTER * 2 - Duration::from_secs(1)), None, "a new status restarts the clock");

        let state = fx.poll(&claude, &[status(ProgramState::Blocked)], None, quiet).unwrap();
        assert_eq!(state.quiet_for(fx.start + QUIET_AFTER * 10), None);
    }

    #[test]
    fn the_agent_ends_when_the_shell_is_back_and_its_statuses_do_not_carry_over() {
        let mut fx = Fixture::new();
        fx.poll(&process(10, "claude", "/work/shop"), &[status(ProgramState::Done)], None, 0);
        assert_eq!(fx.poll(&process(5, "zsh", "/work/shop"), &[status(ProgramState::Working)], None, 1), None);
        let state = fx.poll(&process(12, "claude", "/work/shop"), &[], None, 2).expect("a new agent");
        assert_eq!((state.status, state.since), (AgentActivity::Running, fx.start + Duration::from_secs(2)));

        fx.poll(&process(13, "claude", "/work/other"), &[], None, 3);
        assert_eq!(fx.tracker.state().map(|s| s.task.as_str()), Some("Claude Code · other"), "another pid is another agent");

        fx.tracker.update(AgentSample { foreground: None, statuses: &[], window_title: None, exited: false }, fx.start);
        assert_eq!(fx.tracker.state(), None, "nobody in the foreground");
    }

    #[test]
    fn the_agent_ends_when_the_session_exits() {
        let mut fx = Fixture::new();
        let claude = process(10, "claude", "/work/shop");
        fx.poll(&claude, &[status(ProgramState::Working)], None, 0);
        fx.tracker.update(AgentSample { foreground: Some(&claude), statuses: &[], window_title: None, exited: true }, fx.start);
        assert_eq!(fx.tracker.state(), None);
    }

    #[test]
    fn a_start_is_reported_once_per_agent_pid() {
        let mut tracker = AgentTracker::default();
        let now = Instant::now();
        let mut update = |foreground: &ForegroundProcess, statuses: &[AgentStatus]| {
            tracker.update(AgentSample { foreground: Some(foreground), statuses, window_title: None, exited: false }, now)
        };
        let (claude, moved) = (process(10, "claude", "/work/shop"), process(10, "claude", "/work/other"));
        assert!(update(&claude, &[]), "a new agent");
        assert!(!update(&claude, &[status(ProgramState::Working)]), "a status change is no start");
        assert!(!update(&moved, &[]), "a cwd change is no start");
        assert!(!update(&process(5, "zsh", "/work/shop"), &[]), "the shell is no agent");
        assert!(update(&claude, &[]), "the same pid after the shell came back is a new run");
        assert!(update(&process(11, "codex", "/work/shop"), &[]), "another pid is another start");
    }

    #[test]
    fn another_program_printing_agent_statuses_shows_no_agent() {
        let mut fx = Fixture::new();
        let titled = AgentStatus { title: Some("Fake".into()), ..status(ProgramState::Blocked) };
        for name in ["cat", "node", "claude-code", "Claude"] {
            assert_eq!(fx.poll(&process(30, name, "/work/shop"), std::slice::from_ref(&titled), Some("claude"), 0), None, "{name}");
        }
    }

    #[test]
    fn a_changing_cwd_is_followed_but_a_failed_lookup_keeps_the_last() {
        let mut fx = Fixture::new();
        fx.poll(&process(10, "claude", "/work/shop"), &[], None, 0);
        assert_eq!(fx.poll(&process(10, "claude", "/work/lib"), &[], None, 1).unwrap().cwd, Some(PathBuf::from("/work/lib")));
        let unknown = ForegroundProcess { cwd: None, ..process(10, "claude", "/") };
        assert_eq!(fx.poll(&unknown, &[], None, 2).unwrap().cwd, Some(PathBuf::from("/work/lib")));
    }
}
