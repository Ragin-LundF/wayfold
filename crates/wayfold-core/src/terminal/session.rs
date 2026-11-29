//! One shell in a PTY (T01): spawns it, parses its output into a grid with scrollback,
//! takes input and resizes. Reading and writing run on their own threads, so the UI never
//! blocks on the shell.

use std::collections::VecDeque;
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
use alacritty_terminal::term::{Config, Osc52, TermMode};
use alacritty_terminal::vte::ansi::Processor;
use portable_pty::{MasterPty, PtySize, native_pty_system};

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

pub struct SessionConfig {
    pub cwd: PathBuf,
    /// `None`, or a shell that is gone or not executable: the user's login shell.
    pub shell: Option<PathBuf>,
    /// The user's opt-in for OSC 7 / OSC 133 shell integration.
    pub shell_integration: bool,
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
        let shell = resolve_shell(config.shell);
        let nonce = new_nonce();
        let (mut command, integration) = shell_command(&shell, config.shell_integration, &nonce);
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

        Ok(Self { shared, input, master: pair.master, integration, changed, stop, foreground, signals })
    }

    /// Fires (coalesced) whenever the screen, shell events or exit state changed.
    pub fn changes(&self) -> async_channel::Receiver<()> {
        self.changed.clone()
    }

    pub fn integration(&self) -> &Integration {
        &self.integration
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

    pub fn resize(&self, rows: u16, cols: u16) {
        let (rows, cols) = (rows.max(1), cols.max(1));
        let mut shared = lock(&self.shared);
        if shared.term.screen_lines() == usize::from(rows) && shared.term.columns() == usize::from(cols) {
            return;
        }
        shared.term.resize(GridSize { rows: usize::from(rows), cols: usize::from(cols) });
        let _ = self.master.resize(pty_size(rows, cols));
    }

    /// Scrolls the view into the scrollback; positive goes up.
    pub fn scroll(&self, lines: i32) {
        lock(&self.shared).term.scroll_display(Scroll::Delta(lines));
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
        let config =
            SessionConfig { cwd: cwd.to_path_buf(), shell: Some(shell.into()), shell_integration: integration, rows: 24, cols: 80 };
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
    fn scrollback_is_capped() {
        let dir = tempfile::tempdir().expect("tempdir");
        let session = spawn("/bin/sh", dir.path(), false);
        session.write(b"i=0; while [ $i -lt 10100 ]; do echo line$i; i=$((i+1)); done; echo done\r".to_vec());
        wait_for(&session, "loop end", |snap| snap.text_lines().iter().any(|line| line == "done"));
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
}
