//! One shell in a PTY (T01): spawns it, parses its output into a grid with scrollback,
//! takes input and resizes. Reading and writing run on their own threads, so the UI never
//! blocks on the shell.

use std::collections::VecDeque;
use std::ffi::OsString;
use std::fs::File;
use std::io::{self, Read, Write};
use std::os::fd::{AsRawFd, FromRawFd, RawFd};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;

use alacritty_terminal::Term;
use alacritty_terminal::event::{Event, EventListener};
use alacritty_terminal::grid::{Dimensions, Scroll};
use alacritty_terminal::index::{Column, Line, Point, Side};
use alacritty_terminal::selection::{Selection, SelectionType};
use alacritty_terminal::term::{Config, Osc52, TermMode};
use alacritty_terminal::vte::ansi::Processor;
use portable_pty::{CommandBuilder, MasterPty, PtySize, native_pty_system};

use super::keys::{MouseMode, MouseTracking};
use super::osc::{OscScanner, ShellEvent};
use super::process::{ForegroundProcess, ForegroundQuery, foreground_pgrp};
use super::program_status::{AgentEvent, AgentStatus, MAX_TITLE_CHARS, PROBE_REPLY, plain_text};
use super::shell::{Integration, resolve_shell, shell_command};
use super::snapshot::{TerminalSnapshot, capture};

pub const SCROLLBACK_LINES: usize = 10_000;
/// How long the reader and writer threads wait on the PTY before checking for the session's end.
const POLL_SLICE_MS: libc::c_int = 200;
/// Agent statuses kept until taken; older ones are dropped first, so a session nobody reads stays bounded.
const MAX_PENDING_STATUSES: usize = 64;
/// Why a [`SessionConfig::program`] session has no follow mode or "Sync now".
pub const NO_SYNC_IN_PROGRAM: &str = "Folder sync works only in a local shell";

/// What a click selects: a drag from one cell, a double-click's word, a triple-click's line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SelectKind {
    Cells,
    Words,
    Lines,
}

/// A visible cell as a grid point, clamped to the screen, scrolled by the display offset.
fn view_point<T>(term: &Term<T>, row: usize, col: usize, right_half: bool) -> (Point, Side) {
    let grid = term.grid();
    let row = row.min(grid.screen_lines().saturating_sub(1));
    let col = col.min(grid.columns().saturating_sub(1));
    let line = Line(row as i32 - grid.display_offset() as i32);
    (Point::new(line, Column(col)), if right_half { Side::Right } else { Side::Left })
}

pub struct SessionConfig {
    pub cwd: PathBuf,
    /// `None`, or a shell that is gone or not executable: the user's login shell.
    pub shell: Option<PathBuf>,
    /// The user's opt-in for OSC 7 / OSC 133 shell integration.
    pub shell_integration: bool,
    /// argv of a program to run instead of the shell (T-390: ssh to a server). It gets no shell
    /// integration, so nothing of WayFold's (hooks, nonce, folder-sync `cd`) reaches it.
    pub program: Option<Vec<OsString>>,
    pub rows: u16,
    pub cols: u16,
}

pub struct Session {
    shared: Arc<Mutex<Shared>>,
    input: mpsc::Sender<Vec<u8>>,
    master: Box<dyn MasterPty + Send>,
    integration: Integration,
    changed: async_channel::Receiver<()>,
    /// Set when the session is dropped: the reader and writer threads end, and the shell is killed,
    /// even when it ignores SIGHUP and keeps the PTY open.
    stop: Arc<AtomicBool>,
    foreground: ForegroundQuery,
    signals: Arc<ScreenSignals>,
    shell_pid: Option<libc::pid_t>,
}

struct Shared {
    term: Term<Responder>,
    parser: Processor,
    scanner: OscScanner,
    events: Vec<ShellEvent>,
    agent_statuses: VecDeque<AgentStatus>,
    exited: bool,
}

/// Sends the terminal's answers to queries (cursor position, device attributes) to the shell, and
/// records the window title and bells.
struct Responder {
    input: mpsc::Sender<Vec<u8>>,
    signals: Arc<ScreenSignals>,
}

/// What the running program signals besides the screen, readable without the terminal's lock.
#[derive(Default)]
struct ScreenSignals {
    /// Last OSC 0/2 title, as plain text (unsigned: display only).
    title: Mutex<Option<String>>,
    bells: AtomicU64,
}

impl EventListener for Responder {
    fn send_event(&self, event: Event) {
        match event {
            Event::PtyWrite(text) => {
                let _ = self.input.send(text.into_bytes());
            }
            Event::Title(title) => *lock_title(&self.signals) = plain_text(title.as_bytes(), MAX_TITLE_CHARS),
            Event::ResetTitle => *lock_title(&self.signals) = None,
            Event::Bell => {
                self.signals.bells.fetch_add(1, Ordering::Relaxed);
            }
            _ => {}
        }
    }
}

struct GridSize {
    rows: usize,
    cols: usize,
}

impl Dimensions for GridSize {
    fn total_lines(&self) -> usize {
        self.rows
    }
    fn screen_lines(&self) -> usize {
        self.rows
    }
    fn columns(&self) -> usize {
        self.cols
    }
}

impl Session {
    pub fn spawn(config: SessionConfig) -> io::Result<Self> {
        let nonce = new_nonce();
        let (mut command, integration) = match config.program {
            Some(argv) => (CommandBuilder::from_argv(argv), Integration::Unsupported(NO_SYNC_IN_PROGRAM.into())),
            None => shell_command(&resolve_shell(config.shell), config.shell_integration, &nonce),
        };
        let cwd = start_dir(&config.cwd);
        // Shells keep a matching $PWD as the logical path, so OSC 7 reports the browser's path.
        command.env("PWD", &cwd);
        command.cwd(cwd);
        command.env("TERM", "xterm-256color");
        if ["LANG", "LC_ALL", "LC_CTYPE"].iter().all(|name| std::env::var_os(name).is_none()) {
            // Apps launched from Finder have no locale; the line editor needs UTF-8.
            command.env("LANG", "en_US.UTF-8");
        }

        let (rows, cols) = (config.rows.max(1), config.cols.max(1));
        let pair = native_pty_system().openpty(pty_size(rows, cols)).map_err(io::Error::other)?;
        let mut child = pair.slave.spawn_command(command).map_err(io::Error::other)?;
        drop(pair.slave);
        let master_fd = pair.master.as_raw_fd().ok_or_else(|| io::Error::other("the PTY has no descriptor"))?;
        let (reader, writer) = (dup_cloexec(master_fd)?, dup_cloexec(master_fd)?);
        // Non-blocking (shared by all descriptors of the PTY), so both threads can poll for `stop`.
        set_nonblocking(master_fd)?;

        let (input, input_rx) = mpsc::channel::<Vec<u8>>();
        let (changed_tx, changed) = async_channel::bounded(1);
        let term_config = Config { scrolling_history: SCROLLBACK_LINES, osc52: Osc52::Disabled, ..Config::default() };
        let size = GridSize { rows: usize::from(rows), cols: usize::from(cols) };
        let signals = Arc::new(ScreenSignals::default());
        let responder = Responder { input: input.clone(), signals: Arc::clone(&signals) };
        let foreground = ForegroundQuery::new(dup_cloexec(master_fd)?);
        let shared = Arc::new(Mutex::new(Shared {
            term: Term::new(term_config, &size, responder),
            parser: Processor::new(),
            scanner: OscScanner::new(local_host_name(), &nonce),
            events: Vec::new(),
            agent_statuses: VecDeque::new(),
            exited: false,
        }));

        let shell_pid = child.process_id().and_then(|pid| libc::pid_t::try_from(pid).ok());
        let probe_input = input.clone();
        let stop = Arc::new(AtomicBool::new(false));
        let (reader_stop, writer_stop) = (Arc::clone(&stop), Arc::clone(&stop));
        thread::Builder::new().name("terminal-writer".into()).spawn(move || write_loop(&writer, &input_rx, &writer_stop))?;
        let reader_shared = Arc::clone(&shared);
        thread::Builder::new().name("terminal-reader".into()).spawn(move || {
            // One reply per foreground program: a `cat` of a file full of probes never reads the
            // replies, and they would all reach the line editor when it exits.
            let answered = std::cell::Cell::new(None);
            read_loop(&reader, &reader_stop, &reader_shared, &changed_tx, |pty| {
                let foreground = foreground_pgrp(pty);
                if program_in_foreground(foreground, shell_pid) && answered.get() != foreground {
                    answered.set(foreground);
                    let _ = probe_input.send(PROBE_REPLY.to_vec());
                }
            });
            drop(reader);
            if reader_stop.load(Ordering::Relaxed) {
                // SIGHUP, then SIGKILL after a grace period: a shell that ignores SIGHUP is not left
                // behind, and `wait` below cannot block forever.
                let _ = child.kill();
            }
            let _ = child.wait();
            lock(&reader_shared).exited = true;
            let _ = changed_tx.try_send(());
        })?;

        Ok(Self { shared, input, master: pair.master, integration, changed, stop, foreground, signals, shell_pid })
    }

    /// Fires (coalesced) whenever the screen, shell events or exit state changed.
    pub fn changes(&self) -> async_channel::Receiver<()> {
        self.changed.clone()
    }

    pub fn integration(&self) -> &Integration {
        &self.integration
    }

    /// The shell's pid; compare with [`ForegroundProcess::pid`] to know the shell itself is in front.
    pub fn shell_pid(&self) -> Option<libc::pid_t> {
        self.shell_pid
    }

    /// Sends input bytes; jumps back to the live screen if scrolled into history.
    pub fn write(&self, bytes: Vec<u8>) {
        lock(&self.shared).term.scroll_display(Scroll::Bottom);
        let _ = self.input.send(bytes);
    }

    /// The bytes to `write` for pasting text: bracketed when the program asked for it, so
    /// newlines do not run commands.
    pub fn paste_bytes(&self, text: &str) -> Vec<u8> {
        let bracketed = self.mode().contains(TermMode::BRACKETED_PASTE);
        if bracketed {
            format!("\x1b[200~{}\x1b[201~", text.replace('\x1b', "")).into_bytes()
        } else {
            text.replace("\r\n", "\r").replace('\n', "\r").into_bytes()
        }
    }

    /// Whether arrow keys must use application mode (DECCKM).
    pub fn app_cursor(&self) -> bool {
        self.mode().contains(TermMode::APP_CURSOR)
    }

    /// The mouse modes the running program set.
    pub fn mouse_mode(&self) -> MouseMode {
        let mode = self.mode();
        let tracking = if mode.contains(TermMode::MOUSE_MOTION) {
            MouseTracking::Motion
        } else if mode.contains(TermMode::MOUSE_DRAG) {
            MouseTracking::Drag
        } else if mode.contains(TermMode::MOUSE_REPORT_CLICK) {
            MouseTracking::Click
        } else {
            MouseTracking::Off
        };
        MouseMode {
            tracking,
            sgr: mode.contains(TermMode::SGR_MOUSE),
            alternate_scroll: mode.contains(TermMode::ALT_SCREEN | TermMode::ALTERNATE_SCROLL),
        }
    }

    pub fn resize(&self, rows: u16, cols: u16) {
        let (rows, cols) = (rows.max(1), cols.max(1));
        let mut shared = lock(&self.shared);
        if shared.term.screen_lines() == usize::from(rows) && shared.term.columns() == usize::from(cols) {
            return;
        }
        shared.term.resize(GridSize { rows: usize::from(rows), cols: usize::from(cols) });
        let _ = self.master.resize(pty_size(rows, cols));
    }

    /// Scrolls the view into the scrollback; positive goes up. `false`: the view was already at that end.
    pub fn scroll(&self, lines: i32) -> bool {
        let term = &mut lock(&self.shared).term;
        let before = term.grid().display_offset();
        term.scroll_display(Scroll::Delta(lines));
        term.grid().display_offset() != before
    }

    /// Scrolls the view to the oldest scrollback line (`top`) or back to the live screen.
    pub fn scroll_to_end(&self, top: bool) {
        lock(&self.shared).term.scroll_display(if top { Scroll::Top } else { Scroll::Bottom });
    }

    /// Scrolls the view one page into the scrollback (`up`) or back towards the live screen.
    /// `false` on the alternate screen, which has no scrollback: the key belongs to the program there.
    pub fn scroll_page(&self, up: bool) -> bool {
        let term = &mut lock(&self.shared).term;
        if term.mode().contains(TermMode::ALT_SCREEN) {
            return false;
        }
        term.scroll_display(if up { Scroll::PageUp } else { Scroll::PageDown });
        true
    }

    /// Starts a mouse selection at a visible cell; `right_half` is the side of the cell clicked.
    pub fn select_start(&self, row: usize, col: usize, right_half: bool, kind: SelectKind) {
        let mut shared = lock(&self.shared);
        let (point, side) = view_point(&shared.term, row, col, right_half);
        let ty = match kind {
            SelectKind::Cells => SelectionType::Simple,
            SelectKind::Words => SelectionType::Semantic,
            SelectKind::Lines => SelectionType::Lines,
        };
        shared.term.selection = Some(Selection::new(ty, point, side));
    }

    /// Moves the end of the selection to a visible cell, as a drag does.
    pub fn select_extend(&self, row: usize, col: usize, right_half: bool) {
        let mut shared = lock(&self.shared);
        let (point, side) = view_point(&shared.term, row, col, right_half);
        if let Some(selection) = shared.term.selection.as_mut() {
            selection.update(point, side);
        }
    }

    /// Selects the whole scrollback and screen.
    pub fn select_all(&self) {
        let mut shared = lock(&self.shared);
        let (top, bottom) = (shared.term.topmost_line(), shared.term.bottommost_line());
        let mut selection = Selection::new(SelectionType::Lines, Point::new(top, Column(0)), Side::Left);
        selection.update(Point::new(bottom, Column(0)), Side::Right);
        shared.term.selection = Some(selection);
    }

    pub fn clear_selection(&self) {
        lock(&self.shared).term.selection = None;
    }

    /// True while a non-empty selection exists.
    pub fn has_selection(&self) -> bool {
        lock(&self.shared).term.selection.as_ref().is_some_and(|selection| !selection.is_empty())
    }

    /// The selected text, `None` when nothing is selected.
    pub fn selection_text(&self) -> Option<String> {
        lock(&self.shared).term.selection_to_string().filter(|text| !text.is_empty())
    }

    pub fn snapshot(&self) -> TerminalSnapshot {
        let shared = lock(&self.shared);
        capture(&shared.term, shared.exited)
    }

    pub fn is_exited(&self) -> bool {
        lock(&self.shared).exited
    }

    /// Shell-integration events since the last call, in order.
    pub fn take_events(&self) -> Vec<ShellEvent> {
        std::mem::take(&mut lock(&self.shared).events)
    }

    /// OSC 7501 agent statuses since the last call, in order (at most the newest 64). Unsigned: for
    /// display only, never for navigation or other actions.
    pub fn take_agent_statuses(&self) -> Vec<AgentStatus> {
        lock(&self.shared).agent_statuses.drain(..).collect()
    }

    /// The leader of the terminal's foreground process group. May wait on a hung network share (see
    /// [`ForegroundQuery`]), so not for the UI thread: poll [`Self::foreground_query`] on a worker.
    pub fn foreground(&self) -> Option<ForegroundProcess> {
        self.foreground.foreground()
    }

    /// True while a program, not the shell, holds the terminal in non-canonical mode (less, vim, an
    /// agent CLI): it reads every key itself, so typed keys never reach the shell's next prompt. At
    /// the prompt the shell's own line editor is in front, and a canonical program (`sleep`) leaves
    /// keys queued for the shell: both are false. Two syscalls that never touch the disk, so cheap
    /// enough for every key on the UI thread.
    pub fn program_reads_keys(&self) -> bool {
        let pty = &self.foreground.0;
        // SAFETY: termios is plain data; all zeroes is a valid value.
        let mut termios: libc::termios = unsafe { std::mem::zeroed() };
        // SAFETY: tcgetattr on an open descriptor only writes into the termios we own.
        let read = unsafe { libc::tcgetattr(pty.as_raw_fd(), &mut termios) } == 0;
        let non_canonical = read && termios.c_lflag & libc::ICANON == 0;
        non_canonical && program_in_foreground(foreground_pgrp(pty), self.shell_pid)
    }

    /// A `Send` handle for [`Self::foreground`], for polling on a worker.
    pub fn foreground_query(&self) -> ForegroundQuery {
        self.foreground.clone()
    }

    /// The last window title (OSC 0/2) as plain text; `None` after a reset or an empty title.
    /// Unsigned: display only.
    pub fn window_title(&self) -> Option<String> {
        lock_title(&self.signals).clone()
    }

    /// Bells (BEL) rung since the session started; compare with an earlier value to see new ones.
    pub fn bell_count(&self) -> u64 {
        self.signals.bells.load(Ordering::Relaxed)
    }

    fn mode(&self) -> TermMode {
        *lock(&self.shared).term.mode()
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        // No signal to the pid here: once the shell is reaped, the pid may belong to another process.
        // The reader thread sees `stop` and kills the shell only while it is still its unreaped child.
        self.stop.store(true, Ordering::Relaxed);
    }
}

/// `on_probe` runs at most once per read that holds an OSC 7501 probe, outside the lock.
fn read_loop(mut reader: &File, stop: &AtomicBool, shared: &Mutex<Shared>, changed: &async_channel::Sender<()>, on_probe: impl Fn(&File)) {
    let mut buf = vec![0u8; 64 * 1024];
    let mut agent = Vec::new();
    while wait_ready(reader, libc::POLLIN, stop) {
        let count = match reader.read(&mut buf) {
            Ok(0) => return,
            Ok(count) => count,
            Err(e) if is_retry(&e) => continue,
            Err(_) => return,
        };
        let bytes = &buf[..count];
        let mut guard = lock(shared);
        let Shared { term, parser, scanner, events, agent_statuses, .. } = &mut *guard;
        scanner.scan(bytes, events, &mut agent);
        parser.advance(term, bytes);
        let mut probed = false;
        for event in agent.drain(..) {
            match event {
                AgentEvent::ProbeRequest => probed = true,
                AgentEvent::Status(status) => {
                    if agent_statuses.len() == MAX_PENDING_STATUSES {
                        agent_statuses.pop_front();
                    }
                    agent_statuses.push_back(status);
                }
            }
        }
        drop(guard);
        if probed {
            on_probe(reader);
        }
        let _ = changed.try_send(());
    }
}

/// Ends when every input sender is gone (the session and its terminal state dropped), on a write
/// error, or when `stop` is set while the PTY accepts nothing (the shell no longer reads).
fn write_loop(mut writer: &File, input: &mpsc::Receiver<Vec<u8>>, stop: &AtomicBool) {
    while let Ok(bytes) = input.recv() {
        let mut rest = bytes.as_slice();
        while !rest.is_empty() {
            match writer.write(rest) {
                Ok(0) => return,
                Ok(written) => rest = &rest[written..],
                Err(e) if is_retry(&e) => {
                    if !wait_ready(writer, libc::POLLOUT, stop) {
                        return;
                    }
                }
                Err(_) => return,
            }
        }
    }
}

/// Waits until `file` is ready for `events` (or reports an error or hang-up, which the next read
/// or write returns); false once `stop` is set.
fn wait_ready(file: &File, events: libc::c_short, stop: &AtomicBool) -> bool {
    while !stop.load(Ordering::Relaxed) {
        let mut fd = libc::pollfd { fd: file.as_raw_fd(), events, revents: 0 };
        // SAFETY: one valid pollfd that lives for the duration of the call.
        if unsafe { libc::poll(&mut fd, 1, POLL_SLICE_MS) } != 0 {
            return true;
        }
    }
    false
}

/// Whether a program, not the shell at its prompt, holds the terminal. Only then is a probe
/// answered: at the prompt the answer would land as text in the line editor. Job-control shells
/// give each command its own process group; unknown means no.
fn program_in_foreground(foreground: Option<libc::pid_t>, shell: Option<libc::pid_t>) -> bool {
    matches!((foreground, shell), (Some(foreground), Some(shell)) if foreground != shell)
}

fn is_retry(error: &io::Error) -> bool {
    matches!(error.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted)
}

/// A descriptor of its own for the open PTY `fd`, closed on exec so no later child (e.g. the next
/// session's shell) keeps this PTY open.
fn dup_cloexec(fd: RawFd) -> io::Result<File> {
    // SAFETY: `fd` is open for the duration of the call; F_DUPFD_CLOEXEC takes a minimum descriptor number.
    let new = unsafe { libc::fcntl(fd, libc::F_DUPFD_CLOEXEC, 0) };
    if new < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: `new` is a fresh descriptor that nothing else owns.
    Ok(unsafe { File::from_raw_fd(new) })
}

fn set_nonblocking(fd: RawFd) -> io::Result<()> {
    // SAFETY: fcntl on an open descriptor with flag arguments only.
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
    // SAFETY: as above.
    if flags < 0 || unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

fn lock(shared: &Mutex<Shared>) -> MutexGuard<'_, Shared> {
    shared.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn lock_title(signals: &ScreenSignals) -> MutexGuard<'_, Option<String>> {
    signals.title.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn pty_size(rows: u16, cols: u16) -> PtySize {
    PtySize { rows, cols, pixel_width: 0, pixel_height: 0 }
}

fn start_dir(cwd: &Path) -> PathBuf {
    if cwd.is_dir() {
        return cwd.to_path_buf();
    }
    std::env::var_os("HOME").map_or_else(|| PathBuf::from("/"), PathBuf::from)
}

/// 128 random bits as hex: signs the shell-integration markers of one session.
fn new_nonce() -> String {
    let mut bytes = [0u8; 16];
    // SAFETY: the buffer is valid for its length; arc4random_buf cannot fail.
    unsafe { libc::arc4random_buf(bytes.as_mut_ptr().cast(), bytes.len()) };
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn local_host_name() -> Vec<u8> {
    let mut buf = [0u8; 256];
    // SAFETY: the buffer is valid for its length; gethostname NUL-terminates on success.
    let result = unsafe { libc::gethostname(buf.as_mut_ptr().cast(), buf.len()) };
    if result != 0 {
        return Vec::new();
    }
    buf.iter().take_while(|&&b| b != 0).copied().collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    fn wait_for(session: &Session, what: &str, condition: impl Fn(&TerminalSnapshot) -> bool) -> TerminalSnapshot {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let snapshot = session.snapshot();
            if condition(&snapshot) {
                return snapshot;
            }
            assert!(Instant::now() < deadline, "timed out waiting for {what}: {:#?}", snapshot.text_lines());
            thread::sleep(Duration::from_millis(20));
        }
    }

    fn spawn(shell: &str, cwd: &Path, integration: bool) -> Session {
        let config = SessionConfig {
            cwd: cwd.to_path_buf(),
            shell: Some(shell.into()),
            shell_integration: integration,
            program: None,
            rows: 24,
            cols: 80,
        };
        Session::spawn(config).expect("spawn shell")
    }

    #[test]
    fn sh_echo_appears_in_snapshot_and_exit_is_detected() {
        let dir = tempfile::tempdir().expect("tempdir");
        let session = spawn("/bin/sh", dir.path(), true);
        assert!(matches!(session.integration(), Integration::Unsupported(_)));
        session.write(b"echo hi$((40+2))\r".to_vec());
        wait_for(&session, "echo output", |snap| snap.text_lines().iter().any(|line| line == "hi42"));
        session.resize(10, 40);
        assert_eq!(session.snapshot().rows.len(), 10);
        assert_eq!(session.snapshot().rows[0].len(), 40);
        session.write(b"exit\r".to_vec());
        wait_for(&session, "exit", |snap| snap.exited);
    }

    #[test]
    fn a_program_gets_its_arguments_as_they_are_and_none_of_the_shell_integration() {
        let dir = tempfile::tempdir().expect("tempdir");
        // Only the integration's own variables: the test process sets others (WAYFOLD_DATA_DIR, a
        // ZDOTDIR) that every child inherits. The integration's ZDOTDIR is its `zsh` folder.
        let integration_vars = "^(WAYFOLD_NONCE|WAYFOLD_USER_ZDOTDIR)=|^ZDOTDIR=.*/zsh$";
        let script = format!(r#"printf 'args=%s|%s\n' "$1" "$2"; printf 'integration=%s\n' "$(env | grep -c -E '{integration_vars}')""#);
        let program = ["/bin/sh", "-c", &script, "sh", "a  b", "'; $(id)"].map(OsString::from).to_vec();
        let config =
            SessionConfig { cwd: dir.path().into(), shell: None, shell_integration: true, program: Some(program), rows: 24, cols: 80 };
        let session = Session::spawn(config).expect("spawn program");
        assert!(matches!(session.integration(), Integration::Unsupported(reason) if reason == NO_SYNC_IN_PROGRAM));
        let screen =
            wait_for(&session, "program output", |snap| snap.text_lines().iter().any(|line| line.starts_with("integration="))).text_lines();
        assert!(screen.iter().any(|line| line == "args=a  b|'; $(id)"), "{screen:?}");
        assert!(screen.iter().any(|line| line == "integration=0"), "no nonce or hook variable: {screen:?}");
    }

    fn pid_in(file: &Path) -> Option<libc::pid_t> {
        std::fs::read_to_string(file).ok()?.trim().parse().ok()
    }

    /// `kill(pid, 0)` fails with ESRCH only once the process is gone and reaped (a zombie still answers).
    fn reaped(pid: libc::pid_t) -> bool {
        // SAFETY: signal 0 only checks that the process exists.
        unsafe { libc::kill(pid, 0) != 0 }
    }

    #[test]
    fn dropping_a_session_ends_its_threads_and_reaps_a_shell_that_ignores_sighup() {
        let dir = tempfile::tempdir().expect("tempdir");
        let shell_pid = dir.path().join("shell.pid");
        let session = spawn("/bin/sh", dir.path(), false);
        session.write(b"trap '' HUP; echo $$ > shell.pid\r".to_vec());
        let deadline = Instant::now() + Duration::from_secs(10);
        let shell = loop {
            if let Some(pid) = pid_in(&shell_pid) {
                break pid;
            }
            assert!(Instant::now() < deadline, "the shell wrote its pid");
            thread::sleep(Duration::from_millis(20));
        };
        struct KillShell(libc::pid_t);
        impl Drop for KillShell {
            fn drop(&mut self) {
                // SAFETY: plain kill of the test's own shell, in case the session left it running.
                unsafe { libc::kill(self.0, libc::SIGKILL) };
            }
        }
        let _shell = KillShell(shell);
        assert_eq!(session.shell_pid(), Some(shell));

        let changes = session.changes();
        drop(session);
        let deadline = Instant::now() + Duration::from_secs(5);
        while !changes.is_closed() || !reaped(shell) {
            assert!(Instant::now() < deadline, "reader ended: {}, shell reaped: {}", changes.is_closed(), reaped(shell));
            thread::sleep(Duration::from_millis(20));
        }
    }

    #[test]
    fn the_writer_ends_on_stop_while_the_pty_accepts_nothing() {
        let mut fds = [0; 2];
        // SAFETY: `fds` has room for the two pipe descriptors.
        assert_eq!(unsafe { libc::pipe(fds.as_mut_ptr()) }, 0);
        // SAFETY: both descriptors are fresh and owned only here.
        let (_read_end, write_end) = unsafe { (File::from_raw_fd(fds[0]), File::from_raw_fd(fds[1])) };
        set_nonblocking(fds[1]).unwrap();
        let (input, input_rx) = mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let writer_stop = Arc::clone(&stop);
        let writer = thread::spawn(move || write_loop(&write_end, &input_rx, &writer_stop));
        // Far more than the pipe buffer, which nobody reads.
        input.send(vec![b'x'; 1 << 20]).unwrap();
        thread::sleep(Duration::from_millis(100));
        assert!(!writer.is_finished(), "the writer waits for room");

        stop.store(true, Ordering::Relaxed);
        let deadline = Instant::now() + Duration::from_secs(5);
        while !writer.is_finished() {
            assert!(Instant::now() < deadline, "the writer ended although `input` is still open");
            thread::sleep(Duration::from_millis(20));
        }
        drop(input);
    }

    #[test]
    fn only_a_program_in_the_foreground_gets_a_probe_reply() {
        assert!(program_in_foreground(Some(200), Some(100)));
        assert!(!program_in_foreground(Some(100), Some(100)));
        assert!(!program_in_foreground(None, Some(100)));
        assert!(!program_in_foreground(Some(200), None));
    }

    /// The reply lands in the terminal's input, so the line discipline echoes it (`^[]7501;?states=…`).
    /// A probe from the shell's own `printf` builtin (at the prompt) gets none; one from a child does.
    #[test]
    fn probe_is_answered_for_a_child_but_not_at_the_shell_prompt() {
        let dir = tempfile::tempdir().expect("tempdir");
        let session = spawn("/bin/sh", dir.path(), false);
        session.write(b"printf '\\033]7501;?\\007\\033]7501;state=working:app=codex\\033\\\\'; echo at-prompt\r".to_vec());
        wait_for(&session, "builtin printf", |snap| snap.text_lines().iter().any(|line| line == "at-prompt"));
        let states: Vec<_> = session.take_agent_statuses().iter().map(|status| status.state).collect();
        assert_eq!(states, vec![super::super::ProgramState::Working]);

        session.write(b"sh -c 'printf \"\\033]7501;?\\007\"; sleep 2' # child\r".to_vec());
        let child_line = |lines: &[String]| lines.iter().position(|line| line.ends_with("# child"));
        let first_reply = |lines: &[String]| lines.iter().position(|line| line.contains("states=idle"));
        let lines = wait_for(&session, "probe reply", |snap| {
            let lines = snap.text_lines();
            child_line(&lines).is_some() && first_reply(&lines).is_some()
        })
        .text_lines();
        assert!(first_reply(&lines) > child_line(&lines), "reply at the prompt: {lines:#?}");
    }

    #[test]
    fn a_child_in_the_foreground_is_seen_with_its_name_and_cwd_and_titles_and_bells_are_kept() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::create_dir(dir.path().join("sub")).expect("sub");
        let session = spawn("/bin/sh", dir.path(), false);
        let query = session.foreground_query();
        let foreground_name = || query.foreground().map(|process| process.name);
        let wait_until = |what: &str, condition: &dyn Fn() -> bool| {
            let deadline = Instant::now() + Duration::from_secs(10);
            while !condition() {
                assert!(Instant::now() < deadline, "timed out waiting for {what}: {:?}", query.foreground());
                thread::sleep(Duration::from_millis(20));
            }
        };
        session.write(b"printf '\\033]0;my title\\007\\007\\007'; cd sub && sleep 30\r".to_vec());
        wait_until("sleep in the foreground", &|| foreground_name().as_deref() == Some("sleep"));
        let sleep = session.foreground().expect("foreground");
        assert_eq!(sleep.cwd, Some(dir.path().join("sub").canonicalize().expect("canonical")));
        // The reader may not have parsed the printf output yet when sleep shows up in front.
        wait_until("title and bells", &|| session.window_title().as_deref() == Some("my title") && session.bell_count() == 2);

        session.write(b"\x03".to_vec());
        wait_until("the shell back in the foreground", &|| foreground_name().is_some_and(|name| name != "sleep"));
        session.write(b"printf '\\033]2;\\007'\r".to_vec());
        wait_until("title reset", &|| session.window_title().is_none());
    }

    #[test]
    fn a_selection_drags_cells_double_clicks_words_and_marks_the_snapshot() {
        let dir = tempfile::tempdir().expect("tempdir");
        let session = spawn("/bin/sh", dir.path(), false);
        session.write(b"echo 'error: no such file'\r".to_vec());
        let snap = wait_for(&session, "echo output", |snap| snap.text_lines().iter().any(|line| line == "error: no such file"));
        let row = snap.text_lines().iter().position(|line| line == "error: no such file").expect("row");
        assert_eq!(session.selection_text(), None);
        session.select_start(row, 0, false, SelectKind::Cells);
        assert!(!session.has_selection(), "a click without a drag selects nothing");

        session.select_extend(row, 4, true);
        assert!(session.has_selection());
        assert_eq!(session.selection_text().as_deref(), Some("error"));
        let marked: String = session.snapshot().rows[row].iter().filter(|cell| cell.style.selected).map(|cell| cell.ch).collect();
        assert_eq!(marked, "error", "the snapshot marks the selected cells");

        session.select_start(row, 11, false, SelectKind::Words);
        assert_eq!(session.selection_text().as_deref(), Some("such"));
        session.select_start(row, 3, false, SelectKind::Lines);
        assert_eq!(session.selection_text().as_deref(), Some("error: no such file\n"));
        session.clear_selection();
        assert_eq!(session.selection_text(), None);
        assert!(!session.has_selection());
        session.select_all();
        assert!(session.selection_text().is_some_and(|text| text.contains("error: no such file")));
    }

    #[test]
    fn a_wide_char_is_marked_when_only_its_second_column_is_selected() {
        let dir = tempfile::tempdir().expect("tempdir");
        let session = spawn("/bin/sh", dir.path(), false);
        session.write(b"printf '\\346\\227\\245\\346\\234\\254\\n'\r".to_vec());
        let snap = wait_for(&session, "wide output", |snap| snap.text_lines().iter().any(|line| line == "日本"));
        let row = snap.text_lines().iter().position(|line| line == "日本").expect("row");

        session.select_start(row, 1, false, SelectKind::Cells);
        session.select_extend(row, 1, true);
        let marked: String = session.snapshot().rows[row].iter().filter(|cell| cell.style.selected).map(|cell| cell.ch).collect();
        assert_eq!(marked, "日", "the spacer column of 日 is selected, so 日 is drawn selected");
    }

    #[test]
    fn scrollback_is_capped() {
        let dir = tempfile::tempdir().expect("tempdir");
        let session = spawn("/bin/sh", dir.path(), false);
        session.write(b"i=0; while [ $i -lt 10100 ]; do echo line$i; i=$((i+1)); done; echo done\r".to_vec());
        wait_for(&session, "loop end", |snap| snap.text_lines().iter().any(|line| line == "done"));
        assert!(!session.scroll(-1), "the live screen is the bottom end");
        assert!(session.scroll(1), "the scrollback is above it");
        let shared = lock(&session.shared);
        assert!(shared.term.grid().history_size() <= SCROLLBACK_LINES);
        assert!(shared.term.grid().history_size() >= SCROLLBACK_LINES - 24);
    }

    /// A saved shell that was uninstalled must not stop the terminal: the login shell opens instead.
    /// Integration stays off so the login shell's kind is visible without installing scripts.
    #[test]
    fn a_missing_chosen_shell_opens_the_login_shell() {
        let dir = tempfile::tempdir().expect("tempdir");
        // shortcut: an empty ZDOTDIR keeps the user's config out only when the login shell is zsh
        // (the macOS default); isolate HOME too if a test env lock is ever added.
        // SAFETY: test-only; read by the shell during this spawn only.
        unsafe { std::env::set_var("ZDOTDIR", dir.path()) };
        let session = spawn(&dir.path().join("gone").to_string_lossy(), dir.path(), false);
        let (_, login_integration) = super::super::shell::shell_command(&super::super::shell::login_shell(), false, "");
        assert_eq!(session.integration(), &login_integration);
    }

    fn wait_until(what: &str, condition: impl Fn() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !condition() {
            assert!(Instant::now() < deadline, "timed out waiting for {what}");
            thread::sleep(Duration::from_millis(20));
        }
    }

    /// T-376: the follow controller drops keys only while this is true.
    #[test]
    fn only_a_program_in_non_canonical_mode_reads_the_keys() {
        let root = tempfile::tempdir().expect("tempdir");
        let session = {
            // SAFETY: test-only; an empty ZDOTDIR keeps the user's config out of this spawn.
            unsafe { std::env::set_var("ZDOTDIR", root.path()) };
            spawn("/bin/zsh", root.path(), false)
        };
        session.write(b"echo pro''mpt\r".to_vec());
        wait_for(&session, "prompt", |snap| snap.text_lines().iter().any(|line| line == "prompt"));
        assert!(!session.program_reads_keys(), "zsh's own line editor is raw, but it is the shell");

        session.write(b"sleep 1; echo slept\r".to_vec());
        wait_until("sleep in front", || session.foreground().is_some_and(|program| program.name == "sleep"));
        assert!(!session.program_reads_keys(), "sleep leaves keys queued for the shell");
        wait_for(&session, "sleep end", |snap| snap.text_lines().iter().any(|line| line == "slept"));

        session.write(b"/bin/sh -c 'stty -icanon; echo re''ady; sleep 5'\r".to_vec());
        wait_for(&session, "raw program", |snap| snap.text_lines().iter().any(|line| line == "ready"));
        assert!(session.program_reads_keys());
    }

    #[test]
    fn zsh_integration_reports_cwd_and_prompt() {
        let root = tempfile::tempdir().expect("tempdir");
        let start = root.path().join("start dir");
        let target = root.path().join("it's a \"dir\"\nwith newline");
        std::fs::create_dir(&start).expect("start");
        std::fs::create_dir(&target).expect("target");
        // An empty ZDOTDIR keeps the user's own config out of the test.
        let session = {
            let home = root.path().join("home");
            std::fs::create_dir(&home).expect("home");
            // SAFETY: test-only; read by the integration setup during this spawn only.
            unsafe { std::env::set_var("ZDOTDIR", &home) };
            spawn("/bin/zsh", &start, true)
        };
        assert_eq!(session.integration(), &Integration::Supported(super::super::shell::ShellKind::Zsh));
        let mut follow = super::super::follow::FollowController::new(session.integration());
        follow.set_mode(super::super::follow::FollowMode::TwoWay);
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut injected = false;
        loop {
            for event in session.take_events() {
                let out = follow.on_shell_event(event);
                assert_eq!(out.user_cwd, None, "own cd must not come back as a user change");
                if let Some(bytes) = out.write {
                    session.write(bytes);
                }
            }
            if follow.cwd() == Some(start.as_path()) && !injected {
                injected = true;
                if let Some(bytes) = follow.browser_moved(target.clone()) {
                    session.write(bytes);
                }
            }
            if injected && follow.cwd() == Some(target.as_path()) && follow.prompt_state() != super::super::follow::PromptState::Busy {
                break;
            }
            assert!(Instant::now() < deadline, "no cwd report: {:?} {:#?}", follow.cwd(), session.snapshot().text_lines());
            thread::sleep(Duration::from_millis(20));
        }

        // Output of a command cannot forge markers, and the nonce never reaches children.
        session.write(
            b"printf '\\e]133;D\\a\\e]7;file:///forged\\a\\e]133;A\\a'; printf 'env-%s\\n' \"$(env | grep -c WAYFOLD_NONCE)\"\r".to_vec(),
        );
        let deadline = Instant::now() + Duration::from_secs(10);
        while !session.snapshot().text_lines().iter().any(|line| line == "env-0") {
            for event in session.take_events() {
                follow.on_shell_event(event);
            }
            assert!(Instant::now() < deadline, "{:#?}", session.snapshot().text_lines());
            thread::sleep(Duration::from_millis(20));
        }
        thread::sleep(Duration::from_millis(100));
        for event in session.take_events() {
            follow.on_shell_event(event);
        }
        assert_eq!(follow.cwd(), Some(target.as_path()));
    }

    /// T-376 review, with real zsh: keys a raw program leaves unread come back in the next line, so
    /// the queued cd must wait; keys the program read (a pager's `q`) must not hold it back.
    #[test]
    fn zsh_confirms_the_line_before_a_cd_follows_keys_typed_into_a_raw_program() {
        use super::super::follow::{FollowController, PromptState};
        let root = tempfile::tempdir().expect("tempdir");
        let (first, second) = (root.path().join("first"), root.path().join("second"));
        std::fs::create_dir(&first).expect("first");
        std::fs::create_dir(&second).expect("second");
        let session = {
            // SAFETY: test-only; an empty ZDOTDIR keeps the user's config out of this spawn.
            unsafe { std::env::set_var("ZDOTDIR", root.path()) };
            spawn("/bin/zsh", root.path(), true)
        };
        let mut follow = FollowController::new(session.integration());
        let mut cds = 0;
        let mut pump_until = |follow: &mut FollowController, what: &str, done: &dyn Fn(&FollowController) -> bool| {
            pump_follow(&session, follow, &mut cds, what, done)
        };
        let type_keys = |follow: &mut FollowController, keys: &[u8]| {
            follow.on_user_input(keys, session.program_reads_keys());
            session.write(keys.to_vec());
        };
        let idle = |follow: &FollowController| follow.prompt_state() == PromptState::Idle;
        let busy = |follow: &FollowController| follow.prompt_state() == PromptState::Busy;

        pump_until(&mut follow, "first prompt", &idle);
        type_keys(&mut follow, b"/bin/sh -c 'stty -icanon; echo re''ady; sleep 1'\r");
        pump_until(&mut follow, "raw program", &busy);
        wait_for(&session, "ready", |snap| snap.text_lines().iter().any(|line| line == "ready"));
        type_keys(&mut follow, b"echo TYPED_");
        assert_eq!(follow.request_cd(first.clone()), None);
        pump_until(&mut follow, "zsh reports the queued keys", &|follow| idle(follow) && follow.line_dirty());
        thread::sleep(Duration::from_millis(300));
        assert_eq!(pump_until(&mut follow, "settled prompt", &idle), 0, "no cd typed after unread keys");
        assert_eq!(follow.queued(), Some(first.as_path()));

        type_keys(&mut follow, b"\x03");
        pump_until(&mut follow, "cd after Ctrl-C", &|follow| follow.cwd() == Some(first.as_path()) && idle(follow));
        assert!(!session.snapshot().text_lines().iter().any(|line| line.contains("TYPED_cd")));

        type_keys(&mut follow, b"/bin/sh -c 'stty -icanon -echo; echo pag''er; dd bs=1 count=1 2>/dev/null; stty icanon echo'\r");
        pump_until(&mut follow, "pager", &busy);
        wait_for(&session, "pager", |snap| snap.text_lines().iter().any(|line| line == "pager"));
        assert_eq!(follow.request_cd(second.clone()), None);
        type_keys(&mut follow, b"q");
        pump_until(&mut follow, "cd after the pager quits", &|follow| follow.cwd() == Some(second.as_path()));
        assert_eq!(cds, 2);
    }

    /// T-376 review, with real zsh: `print -z` puts text into the next line before the line editor
    /// starts; a cd flushed at the prompt marker would be glued onto it and run as `echo GLUED_cd …`.
    #[test]
    fn zsh_holds_the_cd_while_print_z_put_text_into_the_line() {
        use super::super::follow::{FollowController, PromptState};
        let root = tempfile::tempdir().expect("tempdir");
        let target = root.path().join("target");
        std::fs::create_dir(&target).expect("target");
        let session = {
            // SAFETY: test-only; an empty ZDOTDIR keeps the user's config out of this spawn.
            unsafe { std::env::set_var("ZDOTDIR", root.path()) };
            spawn("/bin/zsh", root.path(), true)
        };
        let mut follow = FollowController::new(session.integration());
        let mut cds = 0;
        let idle = |follow: &FollowController| follow.prompt_state() == PromptState::Idle;
        let glued = |session: &Session| session.snapshot().text_lines().iter().any(|line| line.contains("GLUED_cd"));

        pump_follow(&session, &mut follow, &mut cds, "first prompt", &|follow| idle(follow) && !follow.line_dirty());
        thread::sleep(Duration::from_millis(100));
        pump_follow(&session, &mut follow, &mut cds, "line report", &idle);
        let keys = b"print -z 'echo GLUED_'\r";
        follow.on_user_input(keys, false);
        session.write(keys.to_vec());
        assert_eq!(follow.request_cd(target.clone()), None);
        pump_follow(&session, &mut follow, &mut cds, "zsh reports the restored text", &|follow| idle(follow) && follow.line_dirty());
        thread::sleep(Duration::from_millis(300));
        assert_eq!(pump_follow(&session, &mut follow, &mut cds, "settled prompt", &idle), 0, "no cd typed onto the text");
        assert_eq!(follow.queued(), Some(target.as_path()));

        follow.on_user_input(b"\x03", false);
        session.write(b"\x03".to_vec());
        pump_follow(&session, &mut follow, &mut cds, "cd after Ctrl-C", &|follow| follow.cwd() == Some(target.as_path()) && idle(follow));
        assert_eq!(cds, 1);
        assert!(!glued(&session), "{:#?}", session.snapshot().text_lines());
    }

    /// Feeds the shell's events to `follow` and writes the cds it asks for until `done`; returns
    /// the number of cds written so far.
    fn pump_follow(
        session: &Session,
        follow: &mut super::super::follow::FollowController,
        cds: &mut usize,
        what: &str,
        done: &dyn Fn(&super::super::follow::FollowController) -> bool,
    ) -> usize {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            for event in session.take_events() {
                if let Some(bytes) = follow.on_shell_event(event).write {
                    *cds += 1;
                    session.write(bytes);
                }
            }
            if done(follow) {
                return *cds;
            }
            assert!(Instant::now() < deadline, "timed out waiting for {what}: {:#?}", session.snapshot().text_lines());
            thread::sleep(Duration::from_millis(20));
        }
    }
}
