//! Recent and saved server addresses for the Connect to Server dialog (spec 10, R24/R25), kept in
//! `servers.json`. Passwords never get in: a `user:password@` part is cut before an address is kept,
//! and again when the file is read.

use crate::platform::check_server_address;
use crate::remote::net::display_name;
use crate::store::storage;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// Unsaved entries kept; saved ones never count against it.
pub const MAX_RECENT: usize = 20;
/// Longest own name of a server, in characters.
pub const MAX_ALIAS: usize = 64;
const FILE: &str = "servers";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerEntry {
    pub url: String,
    pub name: String,
    /// Unix seconds of the last successful connect.
    #[serde(default)]
    pub last_used: u64,
    #[serde(default)]
    pub saved: bool,
    /// The server's own name (T-389), e.g. "NAS" for an IP address. A label only, never part of an address.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alias: Option<String>,
    /// The SFTP connection id (`user@host:port`) of the last connect, so a tab restored after a
    /// restart finds its entry even when the address names an `~/.ssh/config` host. Only compared.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub connection: Option<String>,
    /// The SSH key file the user asked to remember for this server. The path only: its passphrase is in the Keychain.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key_file: Option<PathBuf>,
}

impl ServerEntry {
    /// What the lists show: the server's own name, else its host.
    pub fn label(&self) -> &str {
        self.alias.as_deref().unwrap_or(&self.name)
    }
}

/// Entries in display order: saved first (by label), then the rest by last use, newest first.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Servers {
    #[serde(default)]
    entries: Vec<ServerEntry>,
}

impl Servers {
    /// Reads `servers.json`; a missing or broken file gives an empty list.
    pub fn load() -> Self {
        storage::load::<Servers>(FILE).sanitized()
    }

    /// Writes `servers.json` on a worker. Saves land in call order: an older one never overwrites a newer one.
    pub fn save(&self) {
        // Resolved on the caller: tests change the data dir between runs.
        let ticket = storage::ticket(&storage::data_dir(), FILE);
        let servers = self.clone();
        crate::pool::local().execute(move || {
            if let Err(e) = storage::save_if_latest(&ticket, &servers) {
                tracing::warn!("saving servers.json failed: {e}");
            }
        });
    }

    pub fn entries(&self) -> &[ServerEntry] {
        &self.entries
    }

    /// Notes a successful connect to `address`; fails for addresses outside the allow-list or without a host.
    pub fn record(&mut self, address: &str, now: u64) -> Result<(), String> {
        let url = normalize(address)?;
        match self.entries.iter_mut().find(|e| e.url == url) {
            Some(e) => e.last_used = now,
            None => self.entries.push(ServerEntry {
                name: host(&url).to_string(),
                url,
                last_used: now,
                saved: false,
                alias: None,
                connection: None,
                key_file: None,
            }),
        }
        self.tidy();
        Ok(())
    }

    /// Stars or un-stars `url`.
    pub fn toggle_saved(&mut self, url: &str, now: u64) {
        if let Some(saved) = self.entries.iter().find(|e| e.url == url).map(|e| e.saved) {
            self.set_saved(url, !saved, now);
        }
    }

    /// Stars or un-stars `url`. An un-starred entry counts as used `now`, so the 20-entry cap keeps it.
    pub fn set_saved(&mut self, url: &str, saved: bool, now: u64) {
        if let Some(e) = self.entries.iter_mut().find(|e| e.url == url) {
            e.saved = saved;
            if !saved {
                e.last_used = now;
            }
        }
        self.tidy();
    }

    /// The own name of the entry for `address`, if it has one.
    pub fn alias_for(&self, address: &str) -> Option<&str> {
        let url = normalize(address).ok()?;
        self.entries.iter().find(|e| e.url == url)?.alias.as_deref()
    }

    /// Gives the entry for `address` its own name; a name that is empty after trimming removes it.
    /// False when `address` is not in the list (nothing is added then).
    pub fn set_alias(&mut self, address: &str, alias: &str) -> bool {
        let Ok(url) = normalize(address) else { return false };
        let Some(e) = self.entries.iter_mut().find(|e| e.url == url) else { return false };
        e.alias = clean_alias(alias);
        self.tidy();
        true
    }

    /// Notes that `address` connected as SFTP connection `id`.
    pub fn set_connection(&mut self, address: &str, id: &str) {
        let Ok(url) = normalize(address) else { return };
        if let Some(e) = self.entries.iter_mut().find(|e| e.url == url) {
            e.connection = Some(id.to_owned());
        }
    }

    /// The kept address that last connected as SFTP connection `id`.
    pub fn address_for(&self, id: &str) -> Option<&str> {
        self.entries.iter().find(|e| e.connection.as_deref() == Some(id)).map(|e| e.url.as_str())
    }

    /// The key file remembered for SFTP connection `id`.
    pub fn key_file_for(&self, id: &str) -> Option<&Path> {
        self.entries.iter().filter(|e| e.connection.as_deref() == Some(id)).find_map(|e| e.key_file.as_deref())
    }

    /// Remembers `key_file` for SFTP connection `id`, under every address it was reached with; `None` forgets it.
    pub fn set_key_file(&mut self, id: &str, key_file: Option<PathBuf>) {
        for e in self.entries.iter_mut().filter(|e| e.connection.as_deref() == Some(id)) {
            e.key_file.clone_from(&key_file);
        }
    }

    pub fn remove(&mut self, url: &str) {
        self.entries.retain(|e| e.url != url);
    }

    /// The file is not trusted: entries are checked against the allow-list and stripped again, names
    /// come from the host, own names are cleaned, and entries that normalize to the same URL are merged.
    fn sanitized(self) -> Self {
        let mut out = Servers::default();
        for e in self.entries {
            let Ok(url) = normalize(&e.url) else { continue };
            match out.entries.iter_mut().find(|x| x.url == url) {
                Some(x) => {
                    x.saved |= e.saved;
                    x.last_used = x.last_used.max(e.last_used);
                    x.alias = x.alias.take().or_else(|| e.alias.as_deref().and_then(clean_alias));
                    x.connection = x.connection.take().or(e.connection);
                    x.key_file = x.key_file.take().or(e.key_file);
                }
                None => {
                    let alias = e.alias.as_deref().and_then(clean_alias);
                    out.entries.push(ServerEntry { name: host(&url).to_string(), url, alias, ..e });
                }
            }
        }
        out.tidy();
        out
    }

    fn tidy(&mut self) {
        self.entries.sort_by(|a, b| {
            b.saved
                .cmp(&a.saved)
                .then_with(|| if a.saved { a.label().to_lowercase().cmp(&b.label().to_lowercase()) } else { b.last_used.cmp(&a.last_used) })
        });
        let mut unsaved = 0;
        self.entries.retain(|e| {
            unsaved += usize::from(!e.saved);
            e.saved || unsaved <= MAX_RECENT
        });
    }
}

/// `address` as it is kept: trimmed, allow-listed, without a password and a trailing slash, scheme and
/// host in lower case. The authority ends at the first `/`, `?` or `#` (RFC 3986, as NSURL splits it);
/// an address with an `@` after it or a port that is not a number is refused: part of a password that
/// contains `/`, `?`, `#` or `:` would otherwise be kept as host or path.
fn normalize(address: &str) -> Result<String, String> {
    const UNSAFE: &str = "Remove the password from the server address; macOS asks for it";
    let address = check_server_address(address)?;
    let (scheme, rest) = address.split_once("://").unwrap_or_default();
    let (authority, tail) = rest.split_at(rest.find(['/', '?', '#']).unwrap_or(rest.len()));
    if tail.contains('@') {
        return Err(UNSAFE.into());
    }
    let (user, host_port) = match authority.rsplit_once('@') {
        Some((userinfo, host_port)) => (userinfo.split(':').next().unwrap_or_default(), host_port),
        None => ("", authority),
    };
    if !port_is_numeric(host_port) {
        return Err(UNSAFE.into());
    }
    let user = if user.is_empty() { String::new() } else { format!("{user}@") };
    let url = format!("{}://{user}{}{tail}", scheme.to_ascii_lowercase(), host_port.to_lowercase());
    if host(&url).is_empty() {
        return Err("The server address has no host".into());
    }
    Ok(url.trim_end_matches('/').to_string())
}

/// A server's own name as kept: one line (line breaks and other control characters become spaces)
/// without text-direction or invisible characters (they could make a label read as another host),
/// trimmed, at most `MAX_ALIAS` characters; `None` when empty.
fn clean_alias(alias: &str) -> Option<String> {
    let one_line: String = alias.chars().map(|c| if c.is_control() || matches!(c, '\u{2028}' | '\u{2029}') { ' ' } else { c }).collect();
    // ZWJ and ZWNJ stay: emoji sequences and some scripts need them.
    let shown = display_name(&one_line).replace(['\u{200b}', '\u{2060}', '\u{feff}'], "");
    // shortcut: the cap counts chars and may split a grapheme (an emoji sequence) at the end; count
    // graphemes if long names with such sequences show up.
    let alias: String = shown.trim().chars().take(MAX_ALIAS).collect();
    let alias = alias.trim_end();
    (!alias.is_empty()).then(|| alias.to_owned())
}

/// True when `host_port` has no port or only digits after the host's `:` (`[v6]:445` included).
fn port_is_numeric(host_port: &str) -> bool {
    let port = match host_port.strip_prefix('[') {
        Some(v6) => v6.split_once(']').map_or("?", |(_, port)| port),
        None => host_port.find(':').map_or("", |i| &host_port[i..]),
    };
    port.is_empty() || port.strip_prefix(':').is_some_and(|digits| digits.bytes().all(|b| b.is_ascii_digit()))
}

/// Host of `url` without user and port, e.g. `nas.local` for `smb://me@nas.local:445/share`.
pub fn host(url: &str) -> &str {
    let rest = url.split_once("://").map_or(url, |(_, r)| r);
    let authority = &rest[..rest.find(['/', '?', '#']).unwrap_or(rest.len())];
    let host_port = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
    match host_port.strip_prefix('[') {
        Some(v6) => v6.split(']').next().unwrap_or_default(),
        None => host_port.split(':').next().unwrap_or_default(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn urls(s: &Servers) -> Vec<&str> {
        s.entries().iter().map(|e| e.url.as_str()).collect()
    }

    #[test]
    fn record_strips_the_password_and_keeps_the_user() {
        let mut s = Servers::default();
        s.record("  smb://user:secret@nas/share/ ", 10).unwrap();
        s.record("afp://:secret@mac.local", 11).unwrap();
        s.record("smb://p:a@ss@host2", 12).unwrap();
        assert_eq!(urls(&s), ["smb://p@host2", "afp://mac.local", "smb://user@nas/share"]);
        assert_eq!(s.entries()[2].name, "nas");
    }

    #[test]
    fn record_rejects_bad_schemes_and_missing_hosts() {
        let mut s = Servers::default();
        assert!(s.record("file:///etc", 1).is_err());
        assert!(s.record("smb://", 1).is_err());
        assert!(s.record("smb://me:pw@/share", 1).is_err());
        assert!(s.entries().is_empty());
    }

    #[test]
    fn record_again_updates_last_used_instead_of_adding() {
        let mut s = Servers::default();
        s.record("smb://a", 1).unwrap();
        s.record("smb://b", 2).unwrap();
        s.record("smb://user:other@a/", 3).unwrap();
        s.record("smb://a", 4).unwrap();
        assert_eq!(urls(&s), ["smb://a", "smb://user@a", "smb://b"]);
        assert_eq!(s.entries()[0].last_used, 4);
    }

    #[test]
    fn cap_drops_the_oldest_unsaved_and_never_a_saved_entry() {
        let mut s = Servers::default();
        s.record("smb://zz-saved-oldest", 0).unwrap();
        s.toggle_saved("smb://zz-saved-oldest", 0);
        for i in 1..=MAX_RECENT as u64 + 2 {
            s.record(&format!("smb://h{i}"), i).unwrap();
        }
        assert_eq!(s.entries().len(), MAX_RECENT + 1);
        assert_eq!(s.entries()[0].url, "smb://zz-saved-oldest");
        assert_eq!(s.entries()[1].url, "smb://h22");
        assert!(!urls(&s).contains(&"smb://h1") && !urls(&s).contains(&"smb://h2"));
        assert!(urls(&s).contains(&"smb://h3"));
    }

    #[test]
    fn saved_entries_come_first_by_name_and_unstar_and_remove_work() {
        let mut s = Servers::default();
        for (i, u) in ["smb://beta", "smb://alpha", "smb://gamma"].iter().enumerate() {
            s.record(u, i as u64).unwrap();
        }
        s.toggle_saved("smb://beta", 9);
        s.toggle_saved("smb://alpha", 9);
        assert_eq!(urls(&s), ["smb://alpha", "smb://beta", "smb://gamma"]);
        s.toggle_saved("smb://alpha", 9);
        assert_eq!(urls(&s), ["smb://beta", "smb://alpha", "smb://gamma"], "an un-starred entry counts as just used");
        s.remove("smb://beta");
        assert_eq!(urls(&s), ["smb://alpha", "smb://gamma"]);
    }

    #[test]
    fn set_saved_false_never_stars_an_unsaved_entry() {
        let mut s = Servers::default();
        s.record("smb://nas", 1).unwrap();
        s.set_saved("smb://nas", false, 2);
        assert!(!s.entries()[0].saved);
        s.set_saved("smb://nas", true, 3);
        s.set_saved("smb://nas", true, 4);
        assert!(s.entries()[0].saved);
    }

    #[test]
    fn a_password_with_url_delimiters_is_refused_not_half_kept() {
        let mut s = Servers::default();
        for leaky in ["smb://u:12/x@h", "smb://u:p#q@h", "smb://u:p?q@h", "smb://user:pass/share"] {
            assert!(s.record(leaky, 1).is_err(), "{leaky} was recorded");
        }
        assert!(s.entries().is_empty());
    }

    #[test]
    fn ports_and_ipv6_hosts_are_kept() {
        let mut s = Servers::default();
        s.record("smb://u:p@[fe80::1]/s", 1).unwrap();
        s.record("smb://nas:445/share", 2).unwrap();
        assert_eq!(urls(&s), ["smb://nas:445/share", "smb://u@[fe80::1]/s"]);
        assert_eq!(s.entries()[1].name, "fe80::1");
        assert!(s.record("smb://[fe80::1]x/s", 3).is_err());
    }

    #[test]
    fn scheme_and_host_are_lowercased_but_user_and_path_are_not() {
        let mut s = Servers::default();
        s.record("SMB://Me:pw@NAS.Local/Share/Docs", 1).unwrap();
        s.record("smb://Me@nas.local/Share/Docs/", 2).unwrap();
        assert_eq!(urls(&s), ["smb://Me@nas.local/Share/Docs"]);
        assert_eq!(s.entries()[0].name, "nas.local");
    }

    #[test]
    fn unstarring_with_a_full_history_keeps_the_entry() {
        let mut s = Servers::default();
        s.record("smb://old", 0).unwrap();
        s.toggle_saved("smb://old", 0);
        for i in 1..=MAX_RECENT as u64 {
            s.record(&format!("smb://h{i}"), i).unwrap();
        }
        s.toggle_saved("smb://old", 100);
        assert_eq!(s.entries()[0].url, "smb://old");
        assert_eq!(s.entries().len(), MAX_RECENT, "the oldest other entry drops instead");
    }

    #[test]
    fn sftp_addresses_are_kept_without_the_password() {
        let mut s = Servers::default();
        s.record("sftp://me@Files.Example.com:2222", 1).unwrap();
        s.record("sftp://me@[fe80::1]:22", 2).unwrap();
        assert_eq!(urls(&s), ["sftp://me@[fe80::1]:22", "sftp://me@files.example.com:2222"]);
        let json = r#"{"entries":[{"url":"sftp://user:pw@host","name":"x","last_used":3}]}"#;
        let s = serde_json::from_str::<Servers>(json).unwrap().sanitized();
        assert_eq!(urls(&s), ["sftp://user@host"]);
        assert!(!serde_json::to_string(&s).unwrap().contains("pw"));
    }

    #[test]
    fn host_ignores_user_port_and_path() {
        assert_eq!(host("smb://me@nas.local:445/share"), "nas.local");
        assert_eq!(host("smb://[fe80::1]:445/x"), "fe80::1");
        assert_eq!(host("https://h?q"), "h");
    }

    #[test]
    fn round_trip_through_the_file_keeps_entries_and_no_secret() {
        let dir = tempfile::tempdir().unwrap();
        let mut s = Servers::default();
        s.record("smb://user:secret@nas/share", 5).unwrap();
        s.record("afp://mac", 6).unwrap();
        s.toggle_saved("afp://mac", 6);
        storage::save_in(dir.path(), FILE, &s).unwrap();

        let bytes = std::fs::read(dir.path().join("servers.json")).unwrap();
        assert!(!String::from_utf8_lossy(&bytes).contains("secret"));
        let back = serde_json::from_slice::<Servers>(&bytes).unwrap().sanitized();
        assert_eq!(back, s);
    }

    #[test]
    fn an_own_name_round_trips_and_an_old_file_without_one_loads_unchanged() {
        let old = r#"{"entries":[{"url":"sftp://me@192.168.1.20:22","name":"192.168.1.20","last_used":4,"saved":true}]}"#;
        let mut s = serde_json::from_str::<Servers>(old).unwrap().sanitized();
        assert_eq!(s.entries()[0].alias, None);
        assert_eq!(s.entries()[0].label(), "192.168.1.20");
        assert!(!serde_json::to_string(&s).unwrap().contains("alias"), "nothing new is written for an entry without a name");

        s.set_alias("SFTP://me@192.168.1.20:22/", "  NAS  ");
        assert_eq!(s.alias_for("sftp://me@192.168.1.20:22"), Some("NAS"), "looked up by the normalized address");
        assert_eq!(s.entries()[0].label(), "NAS");
        assert_eq!(s.entries()[0].url, "sftp://me@192.168.1.20:22", "the address stays the real one");
        let back = serde_json::from_str::<Servers>(&serde_json::to_string(&s).unwrap()).unwrap().sanitized();
        assert_eq!(back, s);

        s.set_alias("sftp://me@192.168.1.20:22", "   ");
        assert_eq!(s.alias_for("sftp://me@192.168.1.20:22"), None, "a blank name clears it");
        assert!(!s.set_alias("sftp://me@unknown.test:22", "Ghost"));
        assert_eq!(s.entries().len(), 1, "a name for an address not in the list adds nothing");
    }

    #[test]
    fn an_own_name_is_one_line_without_direction_marks_and_capped() {
        let mut s = Servers::default();
        s.record("sftp://me@nas.test", 1).unwrap();
        s.set_alias("sftp://me@nas.test", "Home\nNAS\u{202e}txt.exe\t");
        assert_eq!(s.alias_for("sftp://me@nas.test"), Some("Home NAStxt.exe"), "a line break becomes a space");
        s.set_alias("sftp://me@nas.test", "A\u{2028}B\u{061c}C\u{200b}D\u{feff}");
        assert_eq!(s.alias_for("sftp://me@nas.test"), Some("A BCD"), "line separators, bidi and zero-width marks");
        s.set_alias("sftp://me@nas.test", &"x".repeat(MAX_ALIAS + 10));
        assert_eq!(s.alias_for("sftp://me@nas.test").map(str::len), Some(MAX_ALIAS));

        let json = r#"{"entries":[{"url":"sftp://me@nas.test","name":"n","alias":" \u0007\u202e "},{"url":"sftp://a@b.test","name":"b","alias":"B\nox"}]}"#;
        let s = serde_json::from_str::<Servers>(json).unwrap().sanitized();
        assert_eq!(s.alias_for("sftp://me@nas.test"), None, "a hand-edited name is cleaned on load");
        assert_eq!(s.alias_for("sftp://a@b.test"), Some("B ox"));
    }

    #[test]
    fn a_restored_connection_id_finds_its_entry_however_the_address_was_typed() {
        let mut s = Servers::default();
        for (address, id) in
            [("sftp://mybox", "me@box.test:22"), ("sftp://me@nas", "me@nas:22"), ("sftp://me%40corp@srv.test", "me@corp@srv.test:22")]
        {
            s.record(address, 1).unwrap();
            s.set_connection(address, id);
        }
        assert_eq!(s.address_for("me@box.test:22"), Some("sftp://mybox"), "an ~/.ssh/config host");
        assert_eq!(s.address_for("me@nas:22"), Some("sftp://me@nas"), "the port-less form");
        assert_eq!(s.address_for("me@corp@srv.test:22"), Some("sftp://me%40corp@srv.test"), "a %-escaped user");
        assert_eq!(s.address_for("me@other.test:22"), None);

        s.set_alias("sftp://me@nas", "NAS");
        let back = serde_json::from_str::<Servers>(&serde_json::to_string(&s).unwrap()).unwrap().sanitized();
        assert_eq!(back.address_for("me@nas:22").and_then(|address| back.alias_for(address)), Some("NAS"), "kept in servers.json");
    }

    #[test]
    fn a_hand_edited_file_is_sanitized_on_load() {
        let json = r#"{"entries":[
            {"url":"file:///etc","name":"evil","last_used":9},
            {"url":"smb://u:secret@nas","name":"u:secret","last_used":3},
            {"url":"smb://u@NAS/","name":"dup","last_used":7,"saved":true},
            {"url":"smb://u@nas","name":"dup2","last_used":1},
            {"url":"afp://mac","name":"spoofed","saved":true}
        ]}"#;
        let s = serde_json::from_str::<Servers>(json).unwrap().sanitized();
        assert_eq!(urls(&s), ["afp://mac", "smb://u@nas"]);
        let names: Vec<_> = s.entries().iter().map(|e| (e.name.as_str(), e.saved, e.last_used)).collect();
        assert_eq!(names, [("mac", true, 0), ("nas", true, 7)], "names come from the host, duplicates merge");
        assert_eq!(serde_json::from_str::<Servers>("{}").unwrap(), Servers::default());
    }
}
