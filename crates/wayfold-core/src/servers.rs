//! Recent and saved server addresses for the Connect to Server dialog (spec 10, R24/R25), kept in
//! `servers.json`. Passwords never get in: a `user:password@` part is cut before an address is kept,
//! and again when the file is read.

use crate::platform::check_server_address;
use crate::storage;
use serde::{Deserialize, Serialize};

/// Unsaved entries kept; saved ones never count against it.
pub const MAX_RECENT: usize = 20;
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
}

/// Entries in display order: saved first (by name), then the rest by last use, newest first.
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
            None => self.entries.push(ServerEntry { name: host(&url).to_string(), url, last_used: now, saved: false }),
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

    pub fn remove(&mut self, url: &str) {
        self.entries.retain(|e| e.url != url);
    }

    /// The file is not trusted: entries are checked against the allow-list and stripped again, names
    /// come from the host, and entries that normalize to the same URL are merged.
    fn sanitized(self) -> Self {
        let mut out = Servers::default();
        for e in self.entries {
            let Ok(url) = normalize(&e.url) else { continue };
            match out.entries.iter_mut().find(|x| x.url == url) {
                Some(x) => {
                    x.saved |= e.saved;
                    x.last_used = x.last_used.max(e.last_used);
                }
                None => out.entries.push(ServerEntry { name: host(&url).to_string(), url, ..e }),
            }
        }
        out.tidy();
        out
    }

    fn tidy(&mut self) {
        self.entries.sort_by(|a, b| {
            b.saved
                .cmp(&a.saved)
                .then_with(|| if a.saved { a.name.to_lowercase().cmp(&b.name.to_lowercase()) } else { b.last_used.cmp(&a.last_used) })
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
