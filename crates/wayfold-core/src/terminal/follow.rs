//! Directory sync between the browser and a shell (T02). Pure state machine: it decides what
//! to type and what to report; the caller does the I/O. It only ever types at a verified idle,
//! empty prompt, so a running command never receives an injected `cd`.

use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use super::osc::ShellEvent;
use super::shell::{Integration, ShellKind, cd_command};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FollowMode {
    #[default]
    Independent,
    FollowBrowser,
    TwoWay,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PromptState {
    /// No verified prompt yet, or a command may be starting.
    Unknown,
    Idle,
    Busy,
}

/// What the caller must do after feeding a shell event.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct FollowOutput {
    /// Bytes to write to the PTY.
    pub write: Option<Vec<u8>>,
    /// The user changed directory in the shell; set only in two-way mode.
    pub user_cwd: Option<PathBuf>,
}

pub struct FollowController {
    mode: FollowMode,
    shell: Option<ShellKind>,
    prompt: PromptState,
    line_dirty: bool,
    /// The prompt counts as empty only once zsh's line editor confirms it (`LineReady`, T-376):
    /// keys a program left unread, push-line, `print -z` and Ctrl-O put text back into the line.
    awaiting_line: bool,
    /// The line editor reported the line since the last prompt, so the next prompt will report too.
    // shortcut: a hook replaced later (a plugin rebinding zle-line-init after our precmd) costs one
    // Enter or Ctrl-C, then cds flush at the prompt again and push-line glue is possible; detect a
    // replaced hook in the integration if that ever matters.
    line_hook_seen: bool,
    queued: Option<PathBuf>,
    injected: Option<PathBuf>,
    cwd: Option<PathBuf>,
}

impl FollowController {
    pub fn new(integration: &Integration) -> Self {
        let shell = match integration {
            Integration::Supported(kind) => Some(*kind),
            Integration::Unsupported(_) => None,
        };
        Self {
            mode: FollowMode::Independent,
            shell,
            prompt: PromptState::Unknown,
            line_dirty: false,
            awaiting_line: false,
            line_hook_seen: false,
            queued: None,
            injected: None,
            cwd: None,
        }
    }

    pub fn mode(&self) -> FollowMode {
        self.mode
    }

    /// Sync modes need integration; without it the mode stays independent.
    pub fn set_mode(&mut self, mode: FollowMode) {
        self.mode = if self.shell.is_some() { mode } else { FollowMode::Independent };
        if self.mode == FollowMode::Independent {
            self.queued = None;
        }
    }

    pub fn prompt_state(&self) -> PromptState {
        self.prompt
    }

    /// Directory waiting for the shell to become idle.
    pub fn queued(&self) -> Option<&Path> {
        self.queued.as_deref()
    }

    /// The shell's last reported directory.
    pub fn cwd(&self) -> Option<&Path> {
        self.cwd.as_deref()
    }

    /// The browser moved; follows it unless the mode is independent.
    pub fn browser_moved(&mut self, path: PathBuf) -> Option<Vec<u8>> {
        if self.mode == FollowMode::Independent {
            return None;
        }
        self.request_cd(path)
    }

    /// Explicit "Sync now": works in every mode, still only at an idle prompt.
    pub fn request_cd(&mut self, path: PathBuf) -> Option<Vec<u8>> {
        self.shell?;
        // A remote (SFTP) folder exists only inside WayFold: the shell cannot enter it.
        if !path.is_absolute() || crate::fs::is_virtual(&path) {
            return None;
        }
        if self.injected.is_none() && self.cwd.as_deref().is_some_and(|cwd| same_dir(cwd, &path)) {
            self.queued = None;
            return None;
        }
        self.queued = Some(path); // latest wins
        self.flush()
    }

    /// True while text the user typed may be on the command line, so a `cd` would be appended to it.
    pub fn line_dirty(&self) -> bool {
        self.line_dirty
    }

    /// Call with every byte sequence written to the terminal for the user (keys and pastes,
    /// as sent, so a bracketed paste keeps its markers). `program_reads_keys`: a program, not
    /// the shell, holds the terminal in non-canonical mode (see `Session::program_reads_keys`).
    pub fn on_user_input(&mut self, bytes: &[u8], program_reads_keys: bool) {
        if self.prompt == PromptState::Busy && program_reads_keys && self.shell == Some(ShellKind::Zsh) {
            // T-376: less, vim or an agent CLI mostly reads these keys itself (the `q` that quits
            // less), so they must not block every cd. A program that never reads them leaves them
            // for the next prompt: zsh reports those (`LineReady`). Other shells cannot, so there
            // the keys count as typed text.
            self.awaiting_line = true;
            return;
        }
        let line_break = bytes.iter().rposition(|&b| b == b'\r' || b == b'\n' || b == 0x03);
        match line_break {
            Some(index) => {
                // Enter or Ctrl-C: a command may be starting; text after the last break
                // (a pasted `echo hi\nrm -rf `) is still on the new line. Keys left queued
                // before the break are submitted or cleared with it.
                self.line_dirty = index + 1 < bytes.len();
                self.awaiting_line = false;
                self.prompt = PromptState::Unknown;
            }
            None if !bytes.is_empty() => self.line_dirty = true,
            None => {}
        }
    }

    pub fn on_shell_event(&mut self, event: ShellEvent) -> FollowOutput {
        match event {
            // A running command printed it (only a signed `D` ends a command), or it is the
            // `B` of the prompt that just received our cd, which is still pending.
            ShellEvent::PromptStart | ShellEvent::InputStart
                if self.prompt == PromptState::Busy || (event == ShellEvent::InputStart && self.injected.is_some()) =>
            {
                FollowOutput::default()
            }
            ShellEvent::PromptStart | ShellEvent::InputStart => {
                if event == ShellEvent::PromptStart {
                    // The prompt after our cd: whatever happened to it, it is over.
                    self.injected = None;
                    self.awaiting_line |= std::mem::take(&mut self.line_hook_seen);
                }
                // A dirty line stays dirty: text typed while busy lands in the new prompt.
                self.prompt = PromptState::Idle;
                FollowOutput { write: self.flush(), user_cwd: None }
            }
            ShellEvent::CommandStart => {
                self.prompt = PromptState::Busy;
                FollowOutput::default()
            }
            ShellEvent::CommandDone => {
                self.prompt = PromptState::Unknown;
                FollowOutput::default()
            }
            ShellEvent::LineReady { empty } => {
                self.line_hook_seen = true;
                if self.prompt != PromptState::Idle {
                    return FollowOutput::default();
                }
                self.awaiting_line = false;
                self.line_dirty |= !empty;
                FollowOutput { write: self.flush(), user_cwd: None }
            }
            ShellEvent::Cwd(path) => self.on_cwd(path),
        }
    }

    fn on_cwd(&mut self, path: PathBuf) -> FollowOutput {
        let previous = self.cwd.replace(path.clone());
        let from_injection = self.injected.as_ref().is_some_and(|injected| same_dir(injected, &path));
        if from_injection {
            self.injected = None;
            return FollowOutput::default();
        }
        let changed = previous.is_some_and(|previous| !same_dir(&previous, &path));
        let user_cwd = (changed && self.mode == FollowMode::TwoWay).then_some(path);
        FollowOutput { write: None, user_cwd }
    }

    fn flush(&mut self) -> Option<Vec<u8>> {
        let shell = self.shell?;
        if self.prompt != PromptState::Idle || self.line_dirty || self.awaiting_line {
            return None;
        }
        let path = self.queued.take()?;
        // Typed command is running until the next prompt; further requests queue up.
        self.prompt = PromptState::Unknown;
        let command = cd_command(shell, &path);
        self.injected = Some(path);
        Some(command)
    }
}

/// Lexical, never touching the disk (a stalled network mount would freeze the UI thread).
/// `/tmp`, `/var` and `/etc` are the same directories as their `/private` targets on macOS.
/// The same folder, lexically (`/private/tmp` = `/tmp`); never touches the disk.
pub fn same_dir(a: &Path, b: &Path) -> bool {
    without_private_prefix(a) == without_private_prefix(b)
}

/// Notices when the shell moves to a folder the browser is not showing (T-369), from foreground
/// samples, so it works without shell integration. The first sample is only the baseline.
#[derive(Debug, Default)]
pub struct CdWatch {
    last: Option<PathBuf>,
}

impl CdWatch {
    /// True when `shell_cwd` differs from the last sample and is not the browser's folder.
    pub fn observe(&mut self, shell_cwd: &Path, browser: &Path) -> bool {
        let moved = self.last.as_deref().is_some_and(|last| !same_dir(last, shell_cwd));
        self.last = Some(shell_cwd.to_path_buf());
        moved && !same_dir(shell_cwd, browser)
    }
}

fn without_private_prefix(path: &Path) -> &Path {
    let Some(rest) = path.as_os_str().as_bytes().strip_prefix(b"/private") else {
        return path;
    };
    let rest = Path::new(OsStr::from_bytes(rest));
    if ["/tmp", "/var", "/etc"].iter().any(|dir| rest.starts_with(dir)) { rest } else { path }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn idle_zsh(mode: FollowMode) -> FollowController {
        let mut follow = FollowController::new(&Integration::Supported(ShellKind::Zsh));
        follow.set_mode(mode);
        follow.on_shell_event(ShellEvent::Cwd("/start".into()));
        follow.on_shell_event(ShellEvent::PromptStart);
        follow.on_shell_event(ShellEvent::InputStart);
        follow
    }

    #[test]
    fn idle_prompt_gets_cd_immediately() {
        let mut follow = idle_zsh(FollowMode::FollowBrowser);
        assert_eq!(follow.browser_moved("/a b".into()), Some(b"cd -- $'/a b'\r".to_vec()));
        assert_eq!(follow.prompt_state(), PromptState::Unknown);
    }

    #[test]
    fn a_remote_folder_is_never_typed_into_the_shell() {
        let mut follow = idle_zsh(FollowMode::FollowBrowser);
        let remote = crate::fs::virtual_path("me@host:22", Path::new("/srv"));
        assert_eq!(follow.browser_moved(remote.clone()), None);
        assert_eq!(follow.request_cd(remote), None, "not even by Sync now");
        assert_eq!(follow.queued(), None, "nothing waits for the next prompt either");
    }

    #[test]
    fn busy_shell_queues_latest_and_flushes_at_next_prompt() {
        let mut follow = idle_zsh(FollowMode::FollowBrowser);
        follow.on_user_input(b"sleep 10\r", false);
        follow.on_shell_event(ShellEvent::CommandStart);
        assert_eq!(follow.prompt_state(), PromptState::Busy);
        assert_eq!(follow.browser_moved("/one".into()), None);
        assert_eq!(follow.browser_moved("/two".into()), None);
        assert_eq!(follow.queued(), Some(Path::new("/two")));
        assert_eq!(follow.on_shell_event(ShellEvent::CommandDone), FollowOutput::default());
        assert_eq!(follow.on_shell_event(ShellEvent::Cwd("/start".into())), FollowOutput::default());
        let out = follow.on_shell_event(ShellEvent::PromptStart);
        assert_eq!(out.write, Some(b"cd -- $'/two'\r".to_vec()));
        assert_eq!(follow.queued(), None);
    }

    #[test]
    fn dirty_line_is_never_overwritten() {
        let mut follow = idle_zsh(FollowMode::FollowBrowser);
        follow.on_user_input(b"git sta", false);
        assert_eq!(follow.browser_moved("/x".into()), None);
        assert_eq!(follow.queued(), Some(Path::new("/x")));
        follow.on_user_input(b"\x7f", false);
        assert_eq!(follow.request_cd("/y".into()), None, "backspace may leave text; stay careful");
        follow.on_user_input(b"\x03", false);
        assert_eq!(follow.on_shell_event(ShellEvent::PromptStart).write, Some(b"cd -- $'/y'\r".to_vec()));
    }

    #[test]
    fn text_typed_while_busy_blocks_injection_at_next_prompt() {
        let mut follow = idle_zsh(FollowMode::FollowBrowser);
        follow.on_user_input(b"make\r", false);
        follow.on_shell_event(ShellEvent::CommandStart);
        follow.on_user_input(b"ls", false);
        assert_eq!(follow.browser_moved("/x".into()), None);
        assert_eq!(follow.on_shell_event(ShellEvent::PromptStart).write, None);
        assert_eq!(follow.queued(), Some(Path::new("/x")));
    }

    /// T-376: `git log`, Enter to scroll, `q` to quit the pager. The keys went to the pager, but the
    /// `q` kept the line dirty, so the cd stayed queued until the next Enter.
    #[test]
    fn keys_a_program_reads_itself_do_not_block_the_next_prompt() {
        let mut follow = idle_zsh(FollowMode::FollowBrowser);
        follow.on_user_input(b"git log\r", false);
        follow.on_shell_event(ShellEvent::CommandStart);
        follow.on_user_input(b"\r", true);
        follow.on_user_input(b"q", true);
        assert_eq!(follow.prompt_state(), PromptState::Busy, "Enter inside the pager starts no command");
        assert_eq!(follow.request_cd("/x".into()), None);
        follow.on_shell_event(ShellEvent::CommandDone);
        assert_eq!(follow.on_shell_event(ShellEvent::PromptStart).write, None, "zsh has not confirmed the line yet");
        assert_eq!(follow.on_shell_event(ShellEvent::InputStart).write, None);
        let confirmed = follow.on_shell_event(ShellEvent::LineReady { empty: true });
        assert_eq!(confirmed.write, Some(b"cd -- $'/x'\r".to_vec()));
        assert!(!follow.line_dirty());

        // At the prompt the shell's own line editor reads raw keys: they are typed text.
        let mut at_prompt = idle_zsh(FollowMode::FollowBrowser);
        at_prompt.on_user_input(b"ls", true);
        assert_eq!(at_prompt.request_cd("/x".into()), None);
        assert!(at_prompt.line_dirty());
    }

    /// T-376 review: a raw program that never reads (`stty -icanon; sleep`, an agent CLI shutting
    /// down) leaves the keys queued; zsh puts them in the next line, and a cd would be glued on.
    #[test]
    fn keys_left_unread_by_a_program_block_the_cd_when_zsh_reports_them() {
        let mut follow = idle_zsh(FollowMode::FollowBrowser);
        follow.on_user_input(b"exit\r", false);
        follow.on_shell_event(ShellEvent::CommandStart);
        follow.on_user_input(b"rm -rf build/", true);
        assert_eq!(follow.browser_moved("/x".into()), None);
        follow.on_shell_event(ShellEvent::CommandDone);
        assert_eq!(follow.on_shell_event(ShellEvent::PromptStart).write, None);
        assert_eq!(follow.on_shell_event(ShellEvent::LineReady { empty: false }).write, None);
        assert!(follow.line_dirty());
        assert_eq!(follow.on_shell_event(ShellEvent::LineReady { empty: true }).write, None, "only the first report counts");
        assert_eq!(follow.queued(), Some(Path::new("/x")));

        follow.on_user_input(b"\x03", false);
        assert_eq!(follow.on_shell_event(ShellEvent::PromptStart).write, None, "the hook reports, so wait for it");
        let cleared = follow.on_shell_event(ShellEvent::LineReady { empty: true });
        assert_eq!(cleared.write, Some(b"cd -- $'/x'\r".to_vec()));
    }

    #[test]
    fn shells_that_cannot_confirm_the_line_count_unread_keys_as_typed_text() {
        let mut follow = FollowController::new(&Integration::Supported(ShellKind::Bash));
        follow.set_mode(FollowMode::FollowBrowser);
        follow.on_shell_event(ShellEvent::PromptStart);
        follow.on_user_input(b"git log\r", false);
        follow.on_shell_event(ShellEvent::CommandStart);
        follow.on_user_input(b"q", true);
        assert_eq!(follow.browser_moved("/x".into()), None);
        follow.on_shell_event(ShellEvent::CommandDone);
        assert_eq!(follow.on_shell_event(ShellEvent::PromptStart).write, None);
        assert!(follow.line_dirty());
    }

    #[test]
    fn enter_at_the_prompt_ends_the_wait_for_a_confirmation_that_never_comes() {
        let mut follow = idle_zsh(FollowMode::FollowBrowser);
        follow.on_user_input(b"vim\r", false);
        follow.on_shell_event(ShellEvent::CommandStart);
        follow.on_user_input(b":q\r", true);
        follow.on_shell_event(ShellEvent::CommandDone);
        follow.on_shell_event(ShellEvent::PromptStart);
        assert_eq!(follow.request_cd("/x".into()), None);
        follow.on_user_input(b"\r", false);
        assert_eq!(follow.on_shell_event(ShellEvent::PromptStart).write, Some(b"cd -- $'/x'\r".to_vec()));
    }

    /// T-376 review: push-line (Esc-q), `print -z` and Ctrl-O put text into the next line before
    /// zsh's line editor starts, so once the hook reports, every cd waits for its report.
    #[test]
    fn zsh_with_a_line_hook_waits_for_the_line_report_at_every_prompt() {
        let mut follow = idle_zsh(FollowMode::FollowBrowser);
        follow.on_shell_event(ShellEvent::LineReady { empty: true });
        follow.on_user_input(b"print -z 'git commit '\r", false);
        follow.on_shell_event(ShellEvent::CommandStart);
        assert_eq!(follow.request_cd("/x".into()), None);
        follow.on_shell_event(ShellEvent::CommandDone);
        assert_eq!(follow.on_shell_event(ShellEvent::PromptStart).write, None, "the line is not reported yet");
        assert_eq!(follow.on_shell_event(ShellEvent::InputStart).write, None);
        assert_eq!(follow.on_shell_event(ShellEvent::LineReady { empty: false }).write, None);
        assert!(follow.line_dirty());
        assert_eq!(follow.queued(), Some(Path::new("/x")));

        follow.on_user_input(b"\r", false);
        follow.on_shell_event(ShellEvent::CommandStart);
        follow.on_shell_event(ShellEvent::CommandDone);
        assert_eq!(follow.on_shell_event(ShellEvent::PromptStart).write, None);
        let reported = follow.on_shell_event(ShellEvent::LineReady { empty: true });
        assert_eq!(reported.write, Some(b"cd -- $'/x'\r".to_vec()));
    }

    #[test]
    fn a_line_hook_that_stops_reporting_costs_one_enter_then_cds_flush_at_the_prompt() {
        let mut follow = idle_zsh(FollowMode::FollowBrowser);
        follow.on_shell_event(ShellEvent::LineReady { empty: true });
        follow.on_user_input(b"true\r", false);
        follow.on_shell_event(ShellEvent::CommandDone);
        assert_eq!(follow.on_shell_event(ShellEvent::PromptStart).write, None);
        assert_eq!(follow.request_cd("/x".into()), None, "waits for a report that never comes");
        follow.on_user_input(b"\r", false);
        assert_eq!(follow.on_shell_event(ShellEvent::PromptStart).write, Some(b"cd -- $'/x'\r".to_vec()));
    }

    #[test]
    fn unknown_state_never_injects() {
        let mut follow = FollowController::new(&Integration::Supported(ShellKind::Bash));
        follow.set_mode(FollowMode::TwoWay);
        assert_eq!(follow.browser_moved("/x".into()), None);
        let mut unsupported = FollowController::new(&Integration::Unsupported("no".into()));
        unsupported.set_mode(FollowMode::TwoWay);
        assert_eq!(unsupported.mode(), FollowMode::Independent);
        unsupported.on_shell_event(ShellEvent::PromptStart);
        assert_eq!(unsupported.request_cd("/x".into()), None);
    }

    #[test]
    fn injected_cd_is_not_reported_back_but_user_cd_is() {
        let mut follow = idle_zsh(FollowMode::TwoWay);
        assert!(follow.browser_moved("/target".into()).is_some());
        follow.on_shell_event(ShellEvent::CommandStart);
        follow.on_shell_event(ShellEvent::CommandDone);
        assert_eq!(follow.on_shell_event(ShellEvent::Cwd("/target".into())).user_cwd, None);
        follow.on_shell_event(ShellEvent::PromptStart);
        // Browser echoes the shell's own cwd back: nothing is typed.
        assert_eq!(follow.browser_moved("/target".into()), None);

        follow.on_user_input(b"cd /elsewhere\r", false);
        follow.on_shell_event(ShellEvent::CommandStart);
        follow.on_shell_event(ShellEvent::CommandDone);
        let out = follow.on_shell_event(ShellEvent::Cwd("/elsewhere".into()));
        assert_eq!(out.user_cwd, Some(PathBuf::from("/elsewhere")));
    }

    #[test]
    fn follow_mode_reports_no_user_cd_and_independent_ignores_browser() {
        let mut follow = idle_zsh(FollowMode::FollowBrowser);
        assert_eq!(follow.on_shell_event(ShellEvent::Cwd("/other".into())).user_cwd, None);
        let mut independent = idle_zsh(FollowMode::Independent);
        assert_eq!(independent.browser_moved("/x".into()), None);
        assert_eq!(independent.request_cd("/x".into()), Some(b"cd -- $'/x'\r".to_vec()), "sync now");
    }

    #[test]
    fn failed_injection_does_not_swallow_later_user_cd() {
        let mut follow = idle_zsh(FollowMode::TwoWay);
        assert!(follow.browser_moved("/missing".into()).is_some());
        follow.on_shell_event(ShellEvent::Cwd("/start".into()));
        follow.on_shell_event(ShellEvent::PromptStart);
        follow.on_user_input(b"cd /missing\r", false);
        let out = follow.on_shell_event(ShellEvent::Cwd("/missing".into()));
        assert_eq!(out.user_cwd, Some(PathBuf::from("/missing")));
    }

    #[test]
    fn text_pasted_after_a_line_break_keeps_the_line_dirty() {
        let mut follow = idle_zsh(FollowMode::FollowBrowser);
        follow.on_user_input(b"echo hi\rrm -rf ", false);
        follow.on_shell_event(ShellEvent::CommandStart);
        follow.on_shell_event(ShellEvent::CommandDone);
        assert_eq!(follow.on_shell_event(ShellEvent::PromptStart).write, None);
        assert_eq!(follow.browser_moved("/x".into()), None);
        assert_eq!(follow.queued(), Some(Path::new("/x")));

        let mut ended = idle_zsh(FollowMode::FollowBrowser);
        ended.on_user_input(b"echo a\necho b\n", false);
        ended.on_shell_event(ShellEvent::PromptStart);
        assert!(ended.browser_moved("/x".into()).is_some());
    }

    #[test]
    fn bracketed_paste_with_newlines_stays_dirty() {
        let mut follow = idle_zsh(FollowMode::FollowBrowser);
        follow.on_user_input(b"\x1b[200~echo hi\nrm -rf \x1b[201~", false);
        assert_eq!(follow.browser_moved("/x".into()), None);
        follow.on_user_input(b"\x1b[200~ls\n\x1b[201~", false);
        assert_eq!(follow.on_shell_event(ShellEvent::PromptStart).write, None);
    }

    #[test]
    fn input_start_of_the_flushing_prompt_does_not_allow_a_second_cd() {
        let mut follow = idle_zsh(FollowMode::TwoWay);
        follow.on_user_input(b"make\r", false);
        follow.on_shell_event(ShellEvent::CommandStart);
        assert_eq!(follow.browser_moved("/one".into()), None);
        follow.on_shell_event(ShellEvent::CommandDone);
        let flushed = follow.on_shell_event(ShellEvent::PromptStart);
        assert_eq!(flushed.write, Some(b"cd -- $'/one'\r".to_vec()));
        assert_eq!(follow.on_shell_event(ShellEvent::InputStart).write, None);
        assert_eq!(follow.prompt_state(), PromptState::Unknown);
        assert_eq!(follow.browser_moved("/two".into()), None, "cd still pending");
        assert_eq!(follow.on_shell_event(ShellEvent::Cwd("/one".into())).user_cwd, None);
        assert_eq!(follow.on_shell_event(ShellEvent::PromptStart).write, Some(b"cd -- $'/two'\r".to_vec()));
    }

    #[test]
    fn prompt_markers_while_busy_wait_for_command_done() {
        let mut follow = idle_zsh(FollowMode::FollowBrowser);
        follow.on_user_input(b"ssh host\r", false);
        follow.on_shell_event(ShellEvent::CommandStart);
        assert_eq!(follow.browser_moved("/x".into()), None);
        assert_eq!(follow.on_shell_event(ShellEvent::PromptStart).write, None);
        assert_eq!(follow.on_shell_event(ShellEvent::InputStart).write, None);
        assert_eq!(follow.prompt_state(), PromptState::Busy);
        follow.on_shell_event(ShellEvent::CommandDone);
        assert_eq!(follow.on_shell_event(ShellEvent::PromptStart).write, Some(b"cd -- $'/x'\r".to_vec()));
    }

    #[test]
    fn cd_watch_reports_a_move_away_from_the_browser_once() {
        let browser = Path::new("/browser");
        let mut watch = CdWatch::default();
        assert!(!watch.observe(Path::new("/start"), browser), "the first sample is the baseline");
        assert!(watch.observe(Path::new("/elsewhere"), browser));
        assert!(!watch.observe(Path::new("/elsewhere"), browser), "staying put is no move");
        assert!(!watch.observe(Path::new("/browser"), browser), "moving into the browser's folder");
        assert!(watch.observe(Path::new("/private/tmp"), browser));
        assert!(!watch.observe(Path::new("/tmp"), browser), "/tmp is the same folder as /private/tmp");
        assert!(!watch.observe(Path::new("/private/var/x"), Path::new("/var/x")), "browser alias");
    }

    #[test]
    fn same_dir_is_lexical_and_knows_private_aliases() {
        assert!(same_dir(Path::new("/private/tmp/a"), Path::new("/tmp/a")));
        assert!(same_dir(Path::new("/var/x"), Path::new("/private/var/x")));
        assert!(same_dir(Path::new("/private/etc"), Path::new("/etc/")));
        assert!(!same_dir(Path::new("/private/tmpx"), Path::new("/tmpx")));
        assert!(!same_dir(Path::new("/private/Users"), Path::new("/Users")));
        assert!(!same_dir(Path::new("/privatetmp"), Path::new("/tmp")));
        // Nothing on disk: a missing path is compared, never resolved.
        assert!(same_dir(Path::new("/Volumes/stalled/a/./b"), Path::new("/Volumes/stalled/a/b")));
    }
}
