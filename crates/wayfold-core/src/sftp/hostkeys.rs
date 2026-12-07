//! Host key verification against an OpenSSH `known_hosts` file (NW-93). Own reader and appender:
//! russh's helpers ignore `@revoked`, miscount lines and allow line injection (NW-90 check).
//!
//! Read: plain, hashed (`|1|salt|hash`) and `[host]:port` entries, comma lists, `*`/`?`/`!`
//! patterns, any whitespace between fields. `@cert-authority` lines and malformed lines are
//! skipped. Write: one appended plain line; the file is never rewritten or reordered.

use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD, STANDARD_NO_PAD};
use hmac::{KeyInit as _, Mac as _};
use sha2::Digest as _;
use std::fs::{DirBuilder, OpenOptions};
use std::io::{self, Write as _};
use std::os::unix::fs::{DirBuilderExt as _, FileExt as _, OpenOptionsExt as _};
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HostKeyCheck {
    Unknown,
    Match,
    /// The host is known with another key (of the same or another type); `line` is 1-based and
    /// counts every line of the file, so the user can find and remove it.
    Changed {
        known_fingerprint: String,
        line: usize,
    },
    Revoked,
}

/// `SHA256:` + unpadded base64 of the SHA-256 of the key blob, as `ssh-keygen -l` prints it.
pub fn fingerprint_sha256(key_blob: &[u8]) -> String {
    format!("SHA256:{}", STANDARD_NO_PAD.encode(sha2::Sha256::digest(key_blob)))
}

pub struct HostKeys {
    path: PathBuf,
}

impl HostKeys {
    pub fn at(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    /// `~/.ssh/known_hosts`; `None` without `HOME`.
    pub fn user() -> Option<Self> {
        super::ssh_dir().map(|dir| Self::at(dir.join("known_hosts")))
    }

    /// A missing file is `Unknown`; an unreadable one is an error, never trusted.
    pub fn check(&self, host: &str, port: u16, key_blob: &[u8]) -> io::Result<HostKeyCheck> {
        let bytes = match std::fs::read(&self.path) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(HostKeyCheck::Unknown),
            Err(e) => return Err(e),
        };
        let name = lookup_name(host, port);
        let mut matched = false;
        let mut changed = None;
        for (index, line) in String::from_utf8_lossy(&bytes).lines().enumerate() {
            let Some(entry) = parse_line(line) else { continue };
            if !hosts_match(entry.hosts, &name) {
                continue;
            }
            let Some(known_blob) = entry.key_blob() else { continue };
            let same_key = known_blob == key_blob;
            match entry.marker {
                Marker::Revoked if same_key => return Ok(HostKeyCheck::Revoked),
                Marker::Revoked => {}
                Marker::None if same_key => matched = true,
                Marker::None => {
                    changed.get_or_insert_with(|| HostKeyCheck::Changed {
                        known_fingerprint: fingerprint_sha256(&known_blob),
                        line: index + 1,
                    });
                }
            }
        }
        Ok(if matched { HostKeyCheck::Match } else { changed.unwrap_or(HostKeyCheck::Unknown) })
    }

    /// Appends `host key_type base64` (or `[host]:port ...`) as one `O_APPEND` write, after a
    /// newline when the file does not end with one; the type is read from the blob. Creates the
    /// folder (0700) and file (0600). Refuses with `AlreadyExists` unless `check` says `Unknown`,
    /// so a changed or revoked key is never accepted, even after a concurrent edit.
    pub fn trust(&self, host: &str, port: u16, key_blob: &[u8]) -> io::Result<()> {
        let key_type = blob_key_type(key_blob).filter(|key_type| is_safe_field(key_type) && is_safe_host(host));
        let Some(key_type) = key_type else {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "host or key type not allowed in known_hosts"));
        };
        if self.check(host, port, key_blob)? != HostKeyCheck::Unknown {
            return Err(io::Error::new(io::ErrorKind::AlreadyExists, "host is already known; only an unknown host can be trusted"));
        }
        if let Some(dir) = self.path.parent().filter(|dir| !dir.as_os_str().is_empty()) {
            match DirBuilder::new().mode(0o700).create(dir) {
                Err(e) if e.kind() != io::ErrorKind::AlreadyExists => return Err(e),
                _ => {}
            }
        }
        let mut file = OpenOptions::new().read(true).append(true).create(true).mode(0o600).open(&self.path)?;
        let len = file.metadata()?.len();
        let mut last = [0u8];
        let needs_newline = len > 0 && file.read_at(&mut last, len - 1)? == 1 && last[0] != b'\n';
        let line =
            format!("{}{} {key_type} {}\n", if needs_newline { "\n" } else { "" }, lookup_name(host, port), STANDARD.encode(key_blob));
        // A regular file takes the whole line in one write(2); write_all only loops on a short write.
        file.write_all(line.as_bytes())
    }
}

/// Where `SftpSession::connect` looks keys up: the user's file, plus OpenSSH's global file as a
/// read-only second source, so a `@revoked`, changed or matching key there counts too. Trusting
/// writes the user file only.
pub struct KnownHosts {
    pub user: HostKeys,
    pub global: Option<HostKeys>,
}

impl KnownHosts {
    /// `~/.ssh/known_hosts` and `/etc/ssh/ssh_known_hosts`; `None` without `HOME`.
    pub fn standard() -> Option<Self> {
        Some(Self { user: HostKeys::user()?, global: Some(HostKeys::at("/etc/ssh/ssh_known_hosts")) })
    }

    /// The stronger answer of both files (`Revoked` > `Match` > `Changed` > `Unknown`; the user
    /// file wins a tie) and the file it came from. Either file being unreadable is an error that
    /// names it.
    pub fn check(&self, host: &str, port: u16, key_blob: &[u8]) -> Result<(HostKeyCheck, &Path), (io::Error, &Path)> {
        let user = (self.user.check(host, port, key_blob).map_err(|e| (e, self.user.path.as_path()))?, self.user.path.as_path());
        let Some(global) = &self.global else { return Ok(user) };
        let global = (global.check(host, port, key_blob).map_err(|e| (e, global.path.as_path()))?, global.path.as_path());
        let rank = |check: &HostKeyCheck| match check {
            HostKeyCheck::Unknown => 0,
            HostKeyCheck::Changed { .. } => 1,
            HostKeyCheck::Match => 2,
            HostKeyCheck::Revoked => 3,
        };
        Ok(if rank(&global.0) > rank(&user.0) { global } else { user })
    }
}

/// The name OpenSSH stores and hashes: `host` on port 22, else `[host]:port`, lowercase.
fn lookup_name(host: &str, port: u16) -> String {
    let host = host.to_ascii_lowercase();
    if port == 22 { host } else { format!("[{host}]:{port}") }
}

/// Refuses anything that would add a line, a field, a list entry, a pattern or a marker, and
/// non-ASCII (real international names are punycode; look-alikes must not get a line).
fn is_safe_host(host: &str) -> bool {
    host.is_ascii() && is_safe_field(host) && !host.contains([',', '#', '|', '*', '?', '[', ']']) && !host.starts_with(['@', '!'])
}

fn is_safe_field(field: &str) -> bool {
    !field.is_empty() && field.chars().all(|c| !c.is_whitespace() && !c.is_control())
}

enum Marker {
    None,
    Revoked,
}

struct Entry<'a> {
    marker: Marker,
    hosts: &'a str,
    key_type: &'a str,
    key_base64: &'a str,
}

impl Entry<'_> {
    /// Decoded only for lines whose host matches; `None` (line skipped, as in OpenSSH) when the
    /// base64 is broken or the blob's own type differs from the type field.
    fn key_blob(&self) -> Option<Vec<u8>> {
        let blob = STANDARD.decode(self.key_base64).ok()?;
        (blob_key_type(&blob)? == self.key_type).then_some(blob)
    }
}

/// `None` for blank, comment, `@cert-authority`, unknown-marker and short lines.
fn parse_line(line: &str) -> Option<Entry<'_>> {
    let mut fields = line.split_whitespace();
    let (marker, hosts) = match fields.next()? {
        "@revoked" => (Marker::Revoked, fields.next()?),
        first if first.starts_with(['@', '#']) => return None,
        first => (Marker::None, first),
    };
    Some(Entry { marker, hosts, key_type: fields.next()?, key_base64: fields.next()? })
}

/// The SSH wire-format type string (u32 big-endian length, then the name) a key blob starts with.
fn blob_key_type(blob: &[u8]) -> Option<&str> {
    let (len, rest) = blob.split_first_chunk::<4>()?;
    let name = rest.get(..usize::try_from(u32::from_be_bytes(*len)).ok()?)?;
    std::str::from_utf8(name).ok().filter(|name| !name.is_empty())
}

fn hosts_match(hosts: &str, name: &str) -> bool {
    super::pattern_list_matches(hosts.split(','), |pattern| match pattern.strip_prefix("|1|") {
        Some(hashed) => hashed_host_matches(hashed, name),
        None => super::wildcard_match(pattern, name),
    })
}

/// `salt|hash`, both base64, hash = HMAC-SHA1(salt, name).
fn hashed_host_matches(hashed: &str, name: &str) -> bool {
    let Some((salt, hash)) = hashed.split_once('|') else { return false };
    let (Ok(salt), Ok(hash)) = (STANDARD.decode(salt), STANDARD.decode(hash)) else { return false };
    let Ok(mut mac) = hmac::Hmac::<sha1::Sha1>::new_from_slice(&salt) else { return false };
    mac.update(name.as_bytes());
    mac.verify_slice(&hash).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt as _;
    use std::path::Path;

    // Made with `ssh-keygen -t ed25519` / `-t ecdsa`; fingerprints from `ssh-keygen -l`.
    const KEY_A: &str = "AAAAC3NzaC1lZDI1NTE5AAAAIHb2VaoK7uwoQ1Tql/+QBDk2y2IgNWcMVh1f4qP78cuF";
    const KEY_A_FINGERPRINT: &str = "SHA256:ehn+2T8lpIByJbpkJ+9Mm61qfsh9vi03fNt3P1kgNZU";
    const KEY_B: &str = "AAAAC3NzaC1lZDI1NTE5AAAAIAd6CAoDOa6k1G72hG413UVll/BT9aHPaTf1OPWZ3Hnv";
    const KEY_ECDSA: &str = "AAAAE2VjZHNhLXNoYTItbmlzdHAyNTYAAAAIbmlzdHAyNTYAAABBBOybCEe4UobyK7CPOvmY57Netf/4v1ENIjVG4luBTtUyiXJF+VeFOFCIBEuCNq2cGdVpowO5+yMUWVcWtjMRCzU=";
    const KEY_ECDSA_FINGERPRINT: &str = "SHA256:cftXpTuPjcGsYnXluMB9wslOGNV3AXk6zaI3HpktG3I";
    // `ssh-keygen -H` of `hashed.example` and `[hashed.example]:2222`, both with KEY_A.
    const HASHED_22: &str = "|1|21BxzW0++50WaBiDGQ/JCSYYk+4=|VKhU6U/4QRVTgtRatpM0hSys73M=";
    const HASHED_2222: &str = "|1|3Zf5jzF20gdjsVP+q+FYwxnx6to=|0aRkjWMhKES0Go8oo44loP6Jh6s=";

    fn blob(key: &str) -> Vec<u8> {
        STANDARD.decode(key).unwrap()
    }

    fn known_hosts(content: &str) -> (tempfile::TempDir, HostKeys) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("known_hosts");
        std::fs::write(&path, content).unwrap();
        (dir, HostKeys::at(path))
    }

    fn check(keys: &HostKeys, host: &str, port: u16, key: &str) -> HostKeyCheck {
        keys.check(host, port, &blob(key)).unwrap()
    }

    fn mode(path: &Path) -> u32 {
        std::fs::metadata(path).unwrap().permissions().mode() & 0o777
    }

    #[test]
    fn fingerprint_equals_ssh_keygen() {
        assert_eq!(fingerprint_sha256(&blob(KEY_A)), KEY_A_FINGERPRINT);
        assert_eq!(fingerprint_sha256(&blob(KEY_ECDSA)), KEY_ECDSA_FINGERPRINT);
    }

    #[test]
    fn unknown_match_and_changed() {
        let (_dir, keys) = known_hosts(&format!("# servers\n\nother,srv.lan ssh-ed25519 {KEY_A} me@mac\n"));
        assert_eq!(check(&keys, "srv.lan", 22, KEY_A), HostKeyCheck::Match);
        assert_eq!(check(&keys, "SRV.lan", 22, KEY_A), HostKeyCheck::Match);
        assert_eq!(check(&keys, "new.lan", 22, KEY_A), HostKeyCheck::Unknown);
        let changed = HostKeyCheck::Changed { known_fingerprint: KEY_A_FINGERPRINT.into(), line: 3 };
        assert_eq!(check(&keys, "srv.lan", 22, KEY_B), changed, "same type, other key; # and blank lines count");
        assert_eq!(check(&keys, "srv.lan", 22, KEY_ECDSA), changed, "another key type is changed, not unknown");
    }

    #[test]
    fn any_listed_key_matches_even_after_another_one() {
        let (_dir, keys) = known_hosts(&format!("srv ssh-ed25519 {KEY_B}\nsrv ecdsa-sha2-nistp256 {KEY_ECDSA}\n"));
        assert_eq!(check(&keys, "srv", 22, KEY_ECDSA), HostKeyCheck::Match);
    }

    #[test]
    fn global_file_adds_revoked_and_matching_keys_but_the_user_file_wins_a_tie() {
        let (_user_dir, user) = known_hosts(&format!("srv ssh-ed25519 {KEY_A}\nold ssh-ed25519 {KEY_A}\n"));
        let (_global_dir, global) =
            known_hosts(&format!("@revoked srv ssh-ed25519 {KEY_A}\nold ssh-ed25519 {KEY_B}\nnew ssh-ed25519 {KEY_B}\n"));
        let global_path = global.path.clone();
        let both = KnownHosts { user, global: Some(global) };
        let check = |host: &str, key: &str| {
            let (check, file) = both.check(host, 22, &blob(key)).unwrap();
            (check, file == global_path)
        };
        assert_eq!(check("srv", KEY_A), (HostKeyCheck::Revoked, true), "revoked only in the global file");
        assert_eq!(check("new", KEY_B), (HostKeyCheck::Match, true));
        let changed_in_user = HostKeyCheck::Changed { known_fingerprint: KEY_A_FINGERPRINT.into(), line: 1 };
        assert_eq!(check("srv", KEY_B), (changed_in_user, false), "changed in the user file, with its line");
        assert_eq!(check("old", KEY_B), (HostKeyCheck::Match, true), "a match in either file wins over changed");
        assert_eq!(check("none", KEY_A), (HostKeyCheck::Unknown, false));
    }

    #[test]
    fn missing_file_is_unknown_and_unreadable_file_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let missing = HostKeys::at(dir.path().join("none"));
        assert_eq!(check(&missing, "srv", 22, KEY_A), HostKeyCheck::Unknown);
        let unreadable = HostKeys::at(dir.path());
        assert!(unreadable.check("srv", 22, &blob(KEY_A)).is_err());
        let both = KnownHosts { user: missing, global: Some(unreadable) };
        let failed = both.check("srv", 22, &blob(KEY_A)).err().map(|(_, file)| file.to_path_buf());
        assert_eq!(failed.as_deref(), Some(dir.path()), "the error names the unreadable file");
    }

    #[test]
    fn hashed_entries_match_by_host_and_port() {
        let (_dir, keys) = known_hosts(&format!("{HASHED_22} ssh-ed25519 {KEY_A}\n{HASHED_2222} ssh-ed25519 {KEY_A}\n"));
        assert_eq!(check(&keys, "hashed.example", 22, KEY_A), HostKeyCheck::Match);
        assert_eq!(check(&keys, "Hashed.Example", 22, KEY_A), HostKeyCheck::Match, "hashed name is lowercase");
        assert_eq!(check(&keys, "hashed.example", 2222, KEY_A), HostKeyCheck::Match);
        assert_eq!(check(&keys, "hashed.example", 2200, KEY_A), HostKeyCheck::Unknown);
        assert_eq!(check(&keys, "other.example", 22, KEY_A), HostKeyCheck::Unknown);
    }

    #[test]
    fn bracketed_port_matches_only_that_port() {
        let (_dir, keys) = known_hosts(&format!("[srv]:2222 ssh-ed25519 {KEY_A}\nsrv ssh-ed25519 {KEY_B}\n"));
        assert_eq!(check(&keys, "srv", 2222, KEY_A), HostKeyCheck::Match);
        assert_eq!(check(&keys, "srv", 22, KEY_B), HostKeyCheck::Match);
        assert!(matches!(check(&keys, "srv", 22, KEY_A), HostKeyCheck::Changed { line: 2, .. }));
    }

    #[test]
    fn revoked_refuses_even_when_also_listed_plainly() {
        let (_dir, keys) = known_hosts(&format!("srv ssh-ed25519 {KEY_A}\n@revoked * ssh-ed25519 {KEY_A}\n"));
        assert_eq!(check(&keys, "srv", 22, KEY_A), HostKeyCheck::Revoked);
        let (_dir, keys) = known_hosts(&format!("@revoked srv ssh-ed25519 {KEY_B}\nsrv ssh-ed25519 {KEY_A}\n"));
        assert_eq!(check(&keys, "srv", 22, KEY_A), HostKeyCheck::Match, "a revoked other key does not refuse");
    }

    #[test]
    fn unicode_look_alike_host_does_not_match() {
        let (_dir, keys) = known_hosts(&format!("\u{212A}ey.lan ssh-ed25519 {KEY_A}\n"));
        assert_eq!(check(&keys, "key.lan", 22, KEY_A), HostKeyCheck::Unknown);
    }

    #[test]
    fn lines_with_a_broken_blob_or_a_type_other_than_the_blob_are_skipped() {
        let (_dir, keys) = known_hosts(&format!("srv ssh-ed25519 AAAA\nsrv ssh-rsa {KEY_A}\n"));
        assert_eq!(check(&keys, "srv", 22, KEY_B), HostKeyCheck::Unknown, "junk blob is no Changed");
        assert_eq!(check(&keys, "srv", 22, KEY_A), HostKeyCheck::Unknown, "type field disagrees with blob");
    }

    #[test]
    fn cert_authority_lines_are_ignored() {
        let (_dir, keys) = known_hosts(&format!("@cert-authority srv ssh-ed25519 {KEY_A}\n"));
        assert_eq!(check(&keys, "srv", 22, KEY_A), HostKeyCheck::Unknown);
        assert_eq!(check(&keys, "srv", 22, KEY_B), HostKeyCheck::Unknown);
    }

    #[test]
    fn patterns_and_negation() {
        let (_dir, keys) = known_hosts(&format!("*.lan,!db.lan ssh-ed25519 {KEY_A}\n"));
        assert_eq!(check(&keys, "web.lan", 22, KEY_A), HostKeyCheck::Match);
        assert_eq!(check(&keys, "db.lan", 22, KEY_A), HostKeyCheck::Unknown);
    }

    #[test]
    fn tabs_multiple_spaces_crlf_and_garbage_do_not_break_lookup() {
        let content = format!(
            "garbage\n@revoked\nsrv ssh-ed25519 not*base64\nsrv\tssh-ed25519   {KEY_B}  comment\r\n\x01\x02\nlast ssh-ed25519 {KEY_A}"
        );
        let (_dir, keys) = known_hosts(&content);
        assert!(matches!(check(&keys, "srv", 22, KEY_A), HostKeyCheck::Changed { line: 4, .. }));
        assert_eq!(check(&keys, "srv", 22, KEY_B), HostKeyCheck::Match);
        assert_eq!(check(&keys, "last", 22, KEY_A), HostKeyCheck::Match);
    }

    #[test]
    fn trust_appends_one_line_and_keeps_the_original_bytes() {
        for original in
            [format!("# mine\n\n{HASHED_22} ssh-ed25519 {KEY_A}\nsrv ssh-ed25519 {KEY_B}\n"), format!("srv ssh-ed25519 {KEY_B}")]
        {
            let (_dir, keys) = known_hosts(&original);
            keys.trust("New.Host", 2222, &blob(KEY_A)).unwrap();
            let after = std::fs::read_to_string(&keys.path).unwrap();
            let (kept, added) = after.split_at(original.len());
            assert_eq!(kept, original);
            let newline = if original.ends_with('\n') { "" } else { "\n" };
            assert_eq!(added, format!("{newline}[new.host]:2222 ssh-ed25519 {KEY_A}\n"));
            assert_eq!(check(&keys, "new.host", 2222, KEY_A), HostKeyCheck::Match);
        }
    }

    #[test]
    fn trust_creates_folder_and_file_private() {
        let dir = tempfile::tempdir().unwrap();
        let ssh = dir.path().join(".ssh");
        let keys = HostKeys::at(ssh.join("known_hosts"));
        keys.trust("srv", 22, &blob(KEY_A)).unwrap();
        assert_eq!(mode(&ssh), 0o700);
        assert_eq!(mode(&ssh.join("known_hosts")), 0o600);
        assert_eq!(std::fs::read_to_string(ssh.join("known_hosts")).unwrap(), format!("srv ssh-ed25519 {KEY_A}\n"));
    }

    #[test]
    fn two_appends_both_survive() {
        let (_dir, keys) = known_hosts("");
        keys.trust("one", 22, &blob(KEY_A)).unwrap();
        keys.trust("two", 22, &blob(KEY_ECDSA)).unwrap();
        assert_eq!(std::fs::read_to_string(&keys.path).unwrap(), format!("one ssh-ed25519 {KEY_A}\ntwo ecdsa-sha2-nistp256 {KEY_ECDSA}\n"));
    }

    #[test]
    fn trust_refuses_hosts_that_would_inject_or_widen_an_entry() {
        let (_dir, keys) = known_hosts("");
        for host in [
            "evil\nattacker",
            "a b",
            "a\tb",
            "",
            "a,b",
            "*",
            "srv?",
            "@revoked",
            "!srv",
            "#x",
            "|1|x|y",
            "a\u{7f}",
            "\u{212A}ey.lan",
            "bücher.de",
        ] {
            let err = keys.trust(host, 22, &blob(KEY_A)).unwrap_err();
            assert_eq!(err.kind(), io::ErrorKind::InvalidInput, "{host:?}");
        }
        let mut injected_type = 13u32.to_be_bytes().to_vec();
        injected_type.extend_from_slice(b"ssh-ed25519\nx");
        for bad_blob in [injected_type, Vec::new(), vec![0, 0, 0, 9, b'x']] {
            assert_eq!(keys.trust("srv", 22, &bad_blob).unwrap_err().kind(), io::ErrorKind::InvalidInput, "{bad_blob:?}");
        }
        assert!(std::fs::read(&keys.path).unwrap().is_empty());
    }

    #[test]
    fn trust_refuses_a_known_changed_or_revoked_host_and_keeps_the_file() {
        let original = format!("srv ssh-ed25519 {KEY_A}\n@revoked bad ssh-ed25519 {KEY_B}\n");
        let (_dir, keys) = known_hosts(&original);
        for (host, key) in [("srv", KEY_A), ("srv", KEY_B), ("bad", KEY_B)] {
            let err = keys.trust(host, 22, &blob(key)).unwrap_err();
            assert_eq!(err.kind(), io::ErrorKind::AlreadyExists, "{host} {key}");
        }
        assert_eq!(std::fs::read_to_string(&keys.path).unwrap(), original);
    }

    #[test]
    #[ignore = "needs ssh-keygen; run by hand"]
    fn ssh_keygen_finds_an_appended_line() {
        let (_dir, keys) = known_hosts(&format!("# mine\nother ssh-ed25519 {KEY_B}"));
        keys.trust("srv.example", 2222, &blob(KEY_A)).unwrap();
        let out = std::process::Command::new("ssh-keygen").args(["-F", "[srv.example]:2222", "-f"]).arg(&keys.path).output().unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        assert!(String::from_utf8_lossy(&out.stdout).contains(KEY_A));
    }
}
