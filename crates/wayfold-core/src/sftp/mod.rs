//! SFTP browsing (T-361): host keys in `~/.ssh/known_hosts`, `~/.ssh/config` aliases and the
//! client behind the `FileSystem` trait.

pub mod address;
pub mod client;
pub mod hostkeys;
mod runtime;
pub mod ssh_command;
pub mod sshconfig;
#[cfg(test)]
pub(crate) mod testserver;

use std::path::PathBuf;

/// `~/.ssh`; `None` without `HOME`.
fn ssh_dir() -> Option<PathBuf> {
    std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".ssh"))
}

/// OpenSSH pattern-list semantics: matches when one plain pattern matches and no `!pattern` does.
fn pattern_list_matches<'a>(patterns: impl IntoIterator<Item = &'a str>, matches: impl Fn(&str) -> bool) -> bool {
    let mut matched = false;
    for pattern in patterns {
        if let Some(negated) = pattern.strip_prefix('!') {
            if matches(negated) {
                return false;
            }
        } else if matches(pattern) {
            matched = true;
        }
    }
    matched
}

/// ASCII-case-insensitive `*` (any run) and `?` (one byte) match on bytes, like OpenSSH's
/// `match_pattern`. Unicode folding would let `\u{212A}ey` (KELVIN SIGN) match `key`, and a
/// per-character `?` would let it match `?ey`.
fn wildcard_match(pattern: &str, name: &str) -> bool {
    let (pattern, name) = (pattern.to_ascii_lowercase(), name.to_ascii_lowercase());
    let (pattern, name) = (pattern.as_bytes(), name.as_bytes());
    let (mut p, mut n) = (0, 0);
    let mut star: Option<(usize, usize)> = None;
    while n < name.len() {
        if p < pattern.len() && pattern[p] == b'*' {
            star = Some((p, n));
            p += 1;
        } else if p < pattern.len() && (pattern[p] == b'?' || pattern[p] == name[n]) {
            p += 1;
            n += 1;
        } else if let Some((star_p, star_n)) = star {
            p = star_p + 1;
            n = star_n + 1;
            star = Some((star_p, star_n + 1));
        } else {
            return false;
        }
    }
    pattern[p..].iter().all(|&c| c == b'*')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wildcards_match_like_openssh() {
        assert!(wildcard_match("*.example.com", "a.b.EXAMPLE.com"));
        assert!(wildcard_match("host?", "host1"));
        assert!(!wildcard_match("host?", "host12"));
        assert!(wildcard_match("*", ""));
        assert!(!wildcard_match("a*c", "abd"));
        assert!(wildcard_match("a*b*c", "axxbyyc"));
        assert!(!wildcard_match("\u{212A}ey.lan", "key.lan"), "no Unicode case folding");
        assert!(!wildcard_match("?ey.lan", "\u{212A}ey.lan"), "`?` is one byte, not one scalar");
        assert!(wildcard_match("?ey.lan", "Key.lan"));
        assert!(wildcard_match("*a", "*ba"), "a `*` in the pattern is always a wildcard");
    }

    #[test]
    fn negation_wins_over_a_positive_match() {
        let exact = |name: &'static str| move |p: &str| wildcard_match(p, name);
        assert!(pattern_list_matches(["*.lan", "!db.lan"], exact("web.lan")));
        assert!(!pattern_list_matches(["*.lan", "!db.lan"], exact("db.lan")));
        assert!(!pattern_list_matches(["!db.lan"], exact("web.lan")));
    }
}
