//! OSC 7501 "Program Status": coding agents (Claude Code, Codex) report whether they are working,
//! waiting for the user or done, and Claude Code probes for support with `ESC ] 7501 ; ?`.
//!
//! Unlike OSC 7 / 133 these sequences are **unsigned** by design: any program, or `cat` of a file,
//! can print them. They may only feed a status display. Never take a path, a command or any other
//! action from them; the agent's cwd comes from the process, not from this sequence.

/// The answer to a probe: Wayfold understands these states and kinds (format confirmed by the T1
/// spike). No CR/LF, so it can never run a command in whatever reads it.
pub(crate) const PROBE_REPLY: &[u8] = b"\x1b]7501;?states=idle,working,done,blocked,error:kinds=permission,question,auth\x1b\\";

pub(super) const MAX_TITLE_CHARS: usize = 192;
const MAX_MSG_CHARS: usize = 2048;
const MAX_NAME_CHARS: usize = 64;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum AgentEvent {
    Status(AgentStatus),
    /// `7501;?`: the program asks whether the terminal speaks the protocol.
    ProbeRequest,
}

/// One status report. Text fields are decoded and safe to show as plain text: control and bidi
/// characters removed, length capped.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgentStatus {
    pub state: ProgramState,
    /// The reporting program, e.g. `claude-code` or `codex`; absent on `state=clear`.
    pub app: Option<String>,
    /// Why the agent is blocked.
    pub kind: Option<BlockedKind>,
    /// Distinguishes several entries of one program (subagents).
    pub id: Option<String>,
    /// 0 to 100.
    pub progress: Option<u8>,
    pub title: Option<String>,
    pub msg: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProgramState {
    Idle,
    Working,
    Blocked,
    Done,
    Error,
    /// The program withdraws its status.
    Clear,
    /// A state this version does not know yet.
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BlockedKind {
    Permission,
    Question,
    Auth,
}

/// Parses the OSC body after `7501;`. A missing `state` drops the event; a malformed or unknown
/// field is ignored on its own, so newer agents with extra fields still report their state.
pub(crate) fn parse(payload: &[u8]) -> Option<AgentEvent> {
    // Exactly `?` (the only probe seen in T1): our own reply `?states=…`, echoed back by the tty,
    // must not count as a new probe, or reply and echo would loop.
    if payload == b"?" {
        return Some(AgentEvent::ProbeRequest);
    }
    if payload.starts_with(b"?") {
        return None;
    }
    let mut state = None;
    let mut status = AgentStatus { state: ProgramState::Unknown, app: None, kind: None, id: None, progress: None, title: None, msg: None };
    for field in payload.split(|&b| b == b':') {
        let Some(eq) = field.iter().position(|&b| b == b'=') else { continue };
        let (key, value) = (&field[..eq], &field[eq + 1..]);
        match key {
            b"state" => state = Some(parse_state(value)),
            b"app" => status.app = plain_text(value, MAX_NAME_CHARS),
            b"kind" => status.kind = parse_kind(value),
            b"id" => status.id = plain_text(value, MAX_NAME_CHARS),
            b"progress" => status.progress = std::str::from_utf8(value).ok().and_then(|s| s.parse().ok()).filter(|&p| p <= 100),
            b"title" => status.title = decode_base64(value).and_then(|text| plain_text(&text, MAX_TITLE_CHARS)),
            b"msg" => status.msg = decode_base64(value).and_then(|text| plain_text(&text, MAX_MSG_CHARS)),
            _ => {}
        }
    }
    status.state = state?;
    Some(AgentEvent::Status(status))
}

fn parse_state(value: &[u8]) -> ProgramState {
    match value {
        b"idle" => ProgramState::Idle,
        b"working" => ProgramState::Working,
        b"blocked" => ProgramState::Blocked,
        b"done" => ProgramState::Done,
        b"error" => ProgramState::Error,
        b"clear" => ProgramState::Clear,
        _ => ProgramState::Unknown,
    }
}

fn parse_kind(value: &[u8]) -> Option<BlockedKind> {
    match value {
        b"permission" => Some(BlockedKind::Permission),
        b"question" => Some(BlockedKind::Question),
        b"auth" => Some(BlockedKind::Auth),
        _ => None,
    }
}

/// UTF-8 without control and bidi characters, at most `max_chars`; `None` if invalid or empty.
pub(super) fn plain_text(bytes: &[u8], max_chars: usize) -> Option<String> {
    let text: String =
        std::str::from_utf8(bytes).ok()?.chars().filter(|&c| !c.is_control() && !is_bidi_control(c)).take(max_chars).collect();
    (!text.is_empty()).then_some(text)
}

/// Characters that reorder the text around them (Trojan Source style spoofing).
/// Also line/paragraph separators (would break the one-line row) and zero-width or invisible
/// characters (would let a fake title look like a real one).
fn is_bidi_control(c: char) -> bool {
    matches!(
        c,
        '\u{00AD}' | '\u{061C}' | '\u{200B}'..='\u{200F}' | '\u{2028}' | '\u{2029}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}' | '\u{FEFF}'
    )
}

/// Standard base64; the `=` padding may be missing.
fn decode_base64(input: &[u8]) -> Option<Vec<u8>> {
    let data = input.strip_suffix(b"==").or_else(|| input.strip_suffix(b"=")).unwrap_or(input);
    if data.len() % 4 == 1 {
        return None;
    }
    let mut out = Vec::with_capacity(data.len() * 3 / 4);
    let (mut acc, mut bits) = (0u32, 0u32);
    for &byte in data {
        let value = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        };
        acc = acc << 6 | u32::from(value);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
            acc &= (1 << bits) - 1;
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn status(payload: &str) -> AgentStatus {
        match parse(payload.as_bytes()) {
            Some(AgentEvent::Status(status)) => status,
            other => panic!("{payload}: {other:?}"),
        }
    }

    fn b64(text: &str) -> String {
        const ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut out = String::new();
        for chunk in text.as_bytes().chunks(3) {
            let n = chunk.iter().enumerate().fold(0u32, |acc, (i, &b)| acc | u32::from(b) << (16 - 8 * i));
            for i in 0..4 {
                out.push(if i <= chunk.len() { ALPHABET[(n >> (18 - 6 * i) & 63) as usize] as char } else { '=' });
            }
        }
        out
    }

    #[test]
    fn all_fields_parse_and_unknown_keys_are_ignored() {
        let parsed = status(&format!(
            "state=blocked:app=claude-code:id=sub-1:kind=question:progress=40:future=x:noequals:title={}:msg={}",
            b64("Fix login"),
            b64("Proceed? ✓")
        ));
        assert_eq!(
            parsed,
            AgentStatus {
                state: ProgramState::Blocked,
                app: Some("claude-code".into()),
                kind: Some(BlockedKind::Question),
                id: Some("sub-1".into()),
                progress: Some(40),
                title: Some("Fix login".into()),
                msg: Some("Proceed? ✓".into()),
            }
        );
    }

    #[test]
    fn states_kinds_and_clear_without_app() {
        for (word, state) in [
            ("idle", ProgramState::Idle),
            ("working", ProgramState::Working),
            ("done", ProgramState::Done),
            ("error", ProgramState::Error),
            ("paused", ProgramState::Unknown),
        ] {
            assert_eq!(status(&format!("state={word}:app=codex")).state, state);
        }
        let clear = status("state=clear");
        assert_eq!((clear.state, clear.app), (ProgramState::Clear, None));
        assert_eq!(status("state=blocked:kind=auth").kind, Some(BlockedKind::Auth));
        assert_eq!(status("state=blocked:kind=permission").kind, Some(BlockedKind::Permission));
        assert_eq!(status("state=blocked:kind=coffee").kind, None);
    }

    #[test]
    fn probe_and_missing_state() {
        assert_eq!(parse(b"?"), Some(AgentEvent::ProbeRequest));
        assert_eq!(parse(&PROBE_REPLY[7..PROBE_REPLY.len() - 2]), None, "our echoed reply is no probe");
        assert_eq!(parse(b"app=claude-code:kind=permission"), None);
        assert_eq!(parse(b""), None);
    }

    #[test]
    fn malformed_fields_are_dropped_but_keep_the_state() {
        let parsed = status("state=working:progress=101:title=@@@@:msg=QQ=Q");
        assert_eq!((parsed.state, parsed.progress, parsed.title, parsed.msg), (ProgramState::Working, None, None, None));
        assert_eq!(status("state=working:progress=-1").progress, None);
        assert_eq!(status("state=working:progress=0").progress, Some(0));
        // Valid base64, but not UTF-8.
        assert_eq!(status(&format!("state=done:title={}", "/w==")).title, None);
        assert_eq!(status("state=done:app=\u{7}").app, None);
        assert_eq!(status("state=done:title=QQ").title, Some("A".into()));
    }

    #[test]
    fn text_is_stripped_of_control_and_bidi_characters_and_capped() {
        let spoof = b64("a\u{1b}[2Jb\u{202E}c\u{2066}d\nе\u{9b}");
        assert_eq!(status(&format!("state=done:title={spoof}")).title, Some("a[2Jbcdе".into()));
        let hidden = b64("x\u{2028}y\u{2029}z\u{200B}w\u{FEFF}v\u{00AD}u");
        assert_eq!(status(&format!("state=done:title={hidden}")).title, Some("xyzwvu".into()), "separators and invisible characters go");
        let long = status(&format!("state=done:title={}:msg={}", b64(&"t".repeat(300)), b64(&"ü".repeat(3000))));
        assert_eq!(long.title.map(|t| t.chars().count()), Some(MAX_TITLE_CHARS));
        assert_eq!(long.msg.map(|m| m.chars().count()), Some(MAX_MSG_CHARS));
        assert_eq!(status(&format!("state=done:app={}", "x".repeat(100))).app.map(|a| a.len()), Some(MAX_NAME_CHARS));
    }

    #[test]
    fn base64_with_and_without_padding() {
        assert_eq!(decode_base64(b"dHJ1c3QgdGhpcyBmb2xkZXI="), Some(b"trust this folder".to_vec()));
        assert_eq!(decode_base64(b"dHJ1c3QgdGhpcyBmb2xkZXI"), Some(b"trust this folder".to_vec()));
        assert_eq!(decode_base64(b"YQ=="), Some(b"a".to_vec()));
        assert_eq!(decode_base64(b""), Some(Vec::new()));
        assert_eq!(decode_base64(b"Y"), None);
        assert_eq!(decode_base64(b"YQ=a"), None);
    }
}
