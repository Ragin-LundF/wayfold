//! Scans raw PTY output for the shell-integration sequences OSC 7 (cwd) and OSC 133 (prompt
//! markers). The bytes are still fed to the terminal parser unchanged; this only listens.
//! Only sequences signed with the session's nonce (`k=<nonce>`) count: any program can print
//! OSC 7 / 133 (a remote shell's integration, `cat` of a log), but only our hooks know the nonce.
//! It also picks up the unsigned OSC 7501 agent status (`program_status`), into a separate list:
//! that one may only feed a status display, never navigation.

use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;
use std::path::PathBuf;

use super::program_status::{self, AgentEvent};
use crate::path_text::percent_decode;

/// Longest OSC body we keep; longer ones (e.g. huge titles) are dropped, not buffered. Fits an
/// OSC 7501 `msg` of 2048 multi-byte characters in base64.
const MAX_OSC_LEN: usize = 16 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ShellEvent {
    /// OSC 7 with a local, absolute path.
    Cwd(PathBuf),
    /// OSC 133;A
    PromptStart,
    /// OSC 133;B
    InputStart,
    /// OSC 133;C
    CommandStart,
    /// OSC 133;D
    CommandDone,
    /// OSC `133;L;<n>` (ours, zsh only): the line editor starts a new line. `empty`: no text is in
    /// its buffer and no typed byte waits in the terminal for it.
    LineReady { empty: bool },
}

#[derive(Default)]
enum State {
    #[default]
    Ground,
    Escape,
    Osc,
    OscEscape,
}

/// Incremental scanner; sequences may be split across reads.
pub struct OscScanner {
    state: State,
    body: Vec<u8>,
    overflow: bool,
    local_host: Vec<u8>,
    nonce: Vec<u8>,
}

impl OscScanner {
    pub fn new(local_host: impl Into<Vec<u8>>, nonce: &str) -> Self {
        Self {
            state: State::Ground,
            body: Vec::new(),
            overflow: false,
            local_host: local_host.into(),
            nonce: [b"k=", nonce.as_bytes()].concat(),
        }
    }

    pub fn scan(&mut self, bytes: &[u8], events: &mut Vec<ShellEvent>, agent: &mut Vec<AgentEvent>) {
        for &byte in bytes {
            self.state = match (std::mem::take(&mut self.state), byte) {
                (State::Ground, 0x1b) => State::Escape,
                (State::Ground, _) => State::Ground,
                (State::Escape, b']') => {
                    self.body.clear();
                    self.overflow = false;
                    State::Osc
                }
                (State::Escape, 0x1b) => State::Escape,
                (State::Escape, _) => State::Ground,
                (State::Osc, 0x07) => self.finish(events, agent),
                (State::Osc, 0x1b) => State::OscEscape,
                (State::Osc, _) => {
                    self.push(byte);
                    State::Osc
                }
                (State::OscEscape, b'\\') => self.finish(events, agent),
                // ESC inside an OSC aborts it and starts a new escape sequence.
                (State::OscEscape, b']') => {
                    self.body.clear();
                    self.overflow = false;
                    State::Osc
                }
                (State::OscEscape, _) => State::Ground,
            };
        }
    }

    fn push(&mut self, byte: u8) {
        if self.body.len() < MAX_OSC_LEN {
            self.body.push(byte);
        } else {
            self.overflow = true;
        }
    }

    fn finish(&mut self, events: &mut Vec<ShellEvent>, agent: &mut Vec<AgentEvent>) -> State {
        if !self.overflow {
            if let Some(payload) = self.body.strip_prefix(b"7501;") {
                agent.extend(program_status::parse(payload));
            } else if let Some(event) = parse_osc(&self.body, &self.local_host, &self.nonce) {
                events.push(event);
            }
        }
        self.body.clear();
        State::Ground
    }
}

/// `7;k=<nonce>;<file url>` or `133;<letter>[;params];k=<nonce>` (`133;L;<n>;k=<nonce>`).
fn parse_osc(body: &[u8], local_host: &[u8], nonce: &[u8]) -> Option<ShellEvent> {
    if let Some(signed) = body.strip_prefix(b"7;") {
        let url = signed.strip_prefix(nonce)?.strip_prefix(b";")?;
        return parse_file_url(url, local_host).map(ShellEvent::Cwd);
    }
    let mut fields = body.strip_prefix(b"133;")?.split(|&b| b == b';');
    let event = match fields.next()? {
        b"A" => ShellEvent::PromptStart,
        b"B" => ShellEvent::InputStart,
        b"C" => ShellEvent::CommandStart,
        b"D" => ShellEvent::CommandDone,
        b"L" => ShellEvent::LineReady { empty: fields.next()? == b"0" },
        _ => return None,
    };
    fields.any(|field| field == nonce).then_some(event)
}

/// `file://host/abs/path` with percent-encoding; only empty, `localhost` or our own host name.
fn parse_file_url(url: &[u8], local_host: &[u8]) -> Option<PathBuf> {
    let rest = url.strip_prefix(b"file://")?;
    let slash = rest.iter().position(|&b| b == b'/')?;
    let (host, path) = rest.split_at(slash);
    let is_local = host.is_empty() || host.eq_ignore_ascii_case(b"localhost") || host.eq_ignore_ascii_case(local_host);
    if !is_local {
        return None;
    }
    let decoded = percent_decode(path)?;
    if decoded.contains(&0) {
        return None;
    }
    Some(PathBuf::from(OsStr::from_bytes(&decoded)))
}

#[cfg(test)]
mod tests {
    use super::super::program_status::{AgentStatus, BlockedKind, ProgramState};
    use super::*;

    fn scan_all(chunks: &[&[u8]]) -> (Vec<ShellEvent>, Vec<AgentEvent>) {
        let mut scanner = OscScanner::new("myhost", "n0nce");
        let (mut events, mut agent) = (Vec::new(), Vec::new());
        for chunk in chunks {
            scanner.scan(chunk, &mut events, &mut agent);
        }
        (events, agent)
    }

    fn scan_chunks(chunks: &[&[u8]]) -> Vec<ShellEvent> {
        scan_all(chunks).0
    }

    #[test]
    fn osc7_and_markers_split_across_reads() {
        let stream: &[u8] =
            b"out\x1b]133;D;0;k=n0nce\x07\x1b]7;k=n0nce;file://myhost/tmp/a%20b%0Ac\x1b\\\x1b]133;A;k=n0nce\x07$ \x1b]133;B;k=n0nce\x07";
        let expected =
            vec![ShellEvent::CommandDone, ShellEvent::Cwd(PathBuf::from("/tmp/a b\nc")), ShellEvent::PromptStart, ShellEvent::InputStart];
        for split in 0..stream.len() {
            let (first, second) = stream.split_at(split);
            assert_eq!(scan_chunks(&[first, second]), expected, "split at {split}");
        }
        let bytewise: Vec<&[u8]> = stream.chunks(1).collect();
        assert_eq!(scan_chunks(&bytewise), expected);
    }

    #[test]
    fn markers_without_the_session_nonce_are_ignored() {
        let forged: &[&[u8]] = &[
            b"\x1b]133;A\x07",
            b"\x1b]133;B\x07",
            b"\x1b]133;C\x07",
            b"\x1b]133;D;0\x07",
            b"\x1b]133;A;k=wrong\x07",
            b"\x1b]133;A;k=n0nce2\x07",
            b"\x1b]133;Ak=n0nce\x07",
            b"\x1b]7;file:///tmp\x07",
            b"\x1b]7;k=wrong;file:///tmp\x07",
            b"\x1b]7;k=n0ncefile:///tmp\x07",
            b"\x1b]7;file:///tmp;k=n0nce\x07",
        ];
        for sequence in forged {
            assert_eq!(scan_chunks(&[sequence]), vec![], "{sequence:?}");
        }
        assert_eq!(
            scan_chunks(&[b"\x1b]133;C;k=n0nce\x07\x1b]7;k=n0nce;file:///tmp\x07"]),
            vec![ShellEvent::CommandStart, ShellEvent::Cwd("/tmp".into())]
        );
    }

    #[test]
    fn line_ready_reports_whether_the_line_is_empty_only_when_signed() {
        assert_eq!(
            scan_chunks(&[b"\x1b]133;L;0;k=n0nce\x07\x1b]133;L;11;k=n0nce\x07"]),
            vec![ShellEvent::LineReady { empty: true }, ShellEvent::LineReady { empty: false }]
        );
        assert_eq!(scan_chunks(&[b"\x1b]133;L;0\x07\x1b]133;L;k=n0nce\x07\x1b]133;L;0;k=wrong\x07"]), vec![]);
    }

    fn cwd(url: &str) -> Vec<ShellEvent> {
        scan_chunks(&[format!("\x1b]7;k=n0nce;{url}\x07").as_bytes()])
    }

    #[test]
    fn rejects_remote_hosts_relative_paths_and_bad_escapes() {
        assert_eq!(cwd("file://other/tmp"), vec![]);
        assert_eq!(cwd("file://myhost"), vec![]);
        assert_eq!(cwd("file:///tmp/%zz"), vec![]);
        assert_eq!(cwd("file:///tmp/%00"), vec![]);
        assert_eq!(cwd("http://myhost/tmp"), vec![]);
        assert_eq!(cwd("file://LOCALHOST/tmp/%C3%BC"), vec![ShellEvent::Cwd(PathBuf::from("/tmp/\u{fc}"))]);
        assert_eq!(cwd("file:///x"), vec![ShellEvent::Cwd(PathBuf::from("/x"))]);
    }

    #[test]
    fn non_utf8_path_bytes_survive() {
        assert_eq!(cwd("file:///tmp/%FF"), vec![ShellEvent::Cwd(PathBuf::from(OsStr::from_bytes(b"/tmp/\xff")))]);
    }

    #[test]
    fn ignores_other_sequences_and_oversized_bodies() {
        assert_eq!(scan_chunks(&[b"\x1b[31mred\x1b]0;title\x07\x1b]133;X;k=n0nce\x07"]), vec![]);
        let mut huge = b"\x1b]7;k=n0nce;file:///".to_vec();
        huge.extend(std::iter::repeat_n(b'a', MAX_OSC_LEN + 10));
        huge.extend(b"\x07\x1b]133;C;k=n0nce\x07");
        assert_eq!(scan_chunks(&[&huge]), vec![ShellEvent::CommandStart]);
    }

    fn agent_status(state: ProgramState, app: Option<&str>, kind: Option<BlockedKind>, msg: Option<&str>) -> AgentEvent {
        AgentEvent::Status(AgentStatus {
            state,
            app: app.map(Into::into),
            kind,
            id: None,
            progress: None,
            title: None,
            msg: msg.map(Into::into),
        })
    }

    /// The byte sequences captured from Claude Code 2.1.332 (BEL) and Codex 0.172.0 (ST) in the T1 spike.
    #[test]
    fn t1_agent_fixtures_split_across_reads_with_bel_and_st() {
        let stream: &[u8] = b"\x1b]7501;?\x07\x1b[>0q\
            \x1b]7501;state=blocked:app=claude-code:kind=permission:msg=dHJ1c3QgdGhpcyBmb2xkZXI=\x07\
            \x1b]7501;state=clear\x07\x1b]7501;state=idle:app=claude-code\x07\
            \x1b]133;C;k=n0nce\x07\x1b]7501;state=working:app=claude-code\x07text\x1b]7501;state=done:app=claude-code\x07\
            \x1b]7501;state=idle:app=codex\x1b\\\x1b]7501;state=done:app=codex\x1b\\\x1b]7501;state=clear\x1b\\";
        let claude = Some("claude-code");
        let codex = Some("codex");
        let expected = vec![
            AgentEvent::ProbeRequest,
            agent_status(ProgramState::Blocked, claude, Some(BlockedKind::Permission), Some("trust this folder")),
            agent_status(ProgramState::Clear, None, None, None),
            agent_status(ProgramState::Idle, claude, None, None),
            agent_status(ProgramState::Working, claude, None, None),
            agent_status(ProgramState::Done, claude, None, None),
            agent_status(ProgramState::Idle, codex, None, None),
            agent_status(ProgramState::Done, codex, None, None),
            agent_status(ProgramState::Clear, None, None, None),
        ];
        let whole = (vec![ShellEvent::CommandStart], expected);
        for split in 0..stream.len() {
            let (first, second) = stream.split_at(split);
            assert_eq!(scan_all(&[first, second]), whole, "split at {split}");
        }
        let bytewise: Vec<&[u8]> = stream.chunks(1).collect();
        assert_eq!(scan_all(&bytewise), whole);
    }

    #[test]
    fn agent_status_never_becomes_a_shell_event_and_oversized_ones_are_dropped() {
        assert_eq!(scan_all(&[b"\x1b]7501;state=working:k=n0nce\x07\x1b]7501;7;k=n0nce;file:///tmp\x07"]).0, vec![]);
        assert_eq!(scan_all(&[b"\x1b]7501\x07\x1b]7501;nonsense\x07\x1b]75011;state=done\x07"]), (vec![], vec![]));

        let mut huge = b"\x1b]7501;state=blocked:msg=".to_vec();
        huge.extend(std::iter::repeat_n(b'Q', MAX_OSC_LEN));
        huge.extend(b"\x1b\\\x1b]7501;state=done\x1b\\");
        assert_eq!(scan_all(&[&huge]).1, vec![agent_status(ProgramState::Done, None, None, None)]);
    }
}
