//! Read-only `~/.ssh/config` alias resolver (NW-100): `Host` blocks with `HostName`, `User`,
//! `Port` and `IdentityFile`, first value wins as in `ssh`. `Match` blocks and `Include` are
//! skipped; every other key is ignored except jump hosts, which are reported as unsupported.

use std::io::{self, Read as _};
use std::path::{Path, PathBuf};

const MAX_CONFIG_BYTES: u64 = 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Resolved {
    /// `HostName` with `%h` expanded, else the alias itself.
    pub host_name: String,
    pub user: Option<String>,
    pub port: Option<u16>,
    /// First `IdentityFile`, `~` expanded; only a path hint, never read here.
    pub identity_file: Option<PathBuf>,
    pub unsupported: Option<Unsupported>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unsupported {
    /// `ProxyJump` or `ProxyCommand`: connecting directly would reach the wrong machine.
    JumpHost,
}

/// Reads `~/.ssh/config`; see [`load`].
pub fn load_default() -> io::Result<String> {
    super::ssh_dir().map_or_else(|| Ok(String::new()), |dir| load(&dir.join("config")))
}

/// A missing file is an empty config; a file over 1 MiB is an error.
pub fn load(path: &Path) -> io::Result<String> {
    let file = match std::fs::File::open(path) {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(String::new()),
        Err(e) => return Err(e),
    };
    let mut bytes = Vec::new();
    file.take(MAX_CONFIG_BYTES + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_CONFIG_BYTES {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "ssh config is larger than 1 MiB"));
    }
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

pub fn resolve(alias: &str, config_text: &str) -> Resolved {
    let mut active = true;
    let (mut host_name, mut user, mut port, mut identity_file) = (None, None, None, None);
    let (mut proxy_jump, mut proxy_command) = (None, None);
    for line in config_text.lines() {
        let Some((key, args)) = split_line(line) else { continue };
        let key = key.to_ascii_lowercase();
        if key == "host" {
            active = super::pattern_list_matches(args.iter().map(String::as_str), |p| super::wildcard_match(p, alias));
            continue;
        }
        if key == "match" {
            active = false;
        }
        let Some(value) = args.into_iter().next().filter(|_| active) else { continue };
        match key.as_str() {
            "hostname" => _ = host_name.get_or_insert_with(|| value.replace("%h", alias)),
            "user" => _ = user.get_or_insert(value),
            "port" => {
                if port.is_none() {
                    port = value.parse().ok().filter(|port| *port != 0);
                }
            }
            "identityfile" => _ = identity_file.get_or_insert_with(|| expand_tilde(&value)),
            "proxyjump" => _ = proxy_jump.get_or_insert(!value.eq_ignore_ascii_case("none")),
            "proxycommand" => _ = proxy_command.get_or_insert(!value.eq_ignore_ascii_case("none")),
            _ => {}
        }
    }
    Resolved {
        host_name: host_name.unwrap_or_else(|| alias.to_string()),
        user,
        port,
        identity_file,
        unsupported: (proxy_jump == Some(true) || proxy_command == Some(true)).then_some(Unsupported::JumpHost),
    }
}

/// True when a `Host` line names `alias` itself (not only through a wildcard) and does not exclude
/// it: a bare name typed in Connect to Server is then this alias.
pub fn names_host(alias: &str, config_text: &str) -> bool {
    config_text.lines().filter_map(split_line).any(|(key, args)| {
        key.eq_ignore_ascii_case("host")
            && args.iter().any(|p| p.eq_ignore_ascii_case(alias))
            && super::pattern_list_matches(args.iter().map(String::as_str), |p| super::wildcard_match(p, alias))
    })
}

/// `key value...` or `key=value...`; `None` for blank, comment and unparsable lines.
fn split_line(line: &str) -> Option<(&str, Vec<String>)> {
    let line = line.trim();
    if line.is_empty() || line.starts_with('#') {
        return None;
    }
    let key_end = line.find(|c: char| c.is_whitespace() || c == '=').unwrap_or(line.len());
    let (key, rest) = line.split_at(key_end);
    let rest = rest.trim_start();
    let rest = rest.strip_prefix('=').unwrap_or(rest);
    Some((key, split_args(rest)?))
}

/// Whitespace-separated arguments, `"quoted"` ones may hold spaces, an unquoted `#` word starts a
/// comment. `None` for an unterminated quote.
fn split_args(text: &str) -> Option<Vec<String>> {
    let mut args = Vec::new();
    let mut rest = text.trim_start();
    while !rest.is_empty() && !rest.starts_with('#') {
        let (arg, after) = match rest.strip_prefix('"') {
            Some(quoted) => quoted.split_once('"')?,
            None => rest.split_at(rest.find(char::is_whitespace).unwrap_or(rest.len())),
        };
        args.push(arg.to_string());
        rest = after.trim_start();
    }
    Some(args)
}

fn expand_tilde(path: &str) -> PathBuf {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    match (path.strip_prefix('~'), home) {
        (Some(""), Some(home)) => home,
        (Some(rest), Some(home)) if rest.starts_with('/') => home.join(&rest[1..]),
        _ => PathBuf::from(path),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn home() -> PathBuf {
        PathBuf::from(std::env::var_os("HOME").unwrap())
    }

    #[test]
    fn only_a_host_line_naming_the_alias_itself_counts() {
        let config = "Host *\n  User all\nHost web db\n  HostName x\nHost *.lan !old\nHost old\n  Port 2\nHost gone !gone\n";
        assert!(names_host("db", config) && names_host("WEB", config) && names_host("old", config));
        assert!(!names_host("nas", config), "a wildcard alone does not name it");
        assert!(!names_host("gone", config), "negated on the same line");
        assert!(!names_host("db", "Match host db\n  User x\n# Host db\n"), "Match and comments are not Host lines");
    }

    #[test]
    fn alias_resolves_all_four_keys() {
        let config = "Host box\n  HostName 10.0.0.5\n  User alice\n  Port 2222\n  IdentityFile ~/.ssh/id_box\n";
        assert_eq!(
            resolve("box", config),
            Resolved {
                host_name: "10.0.0.5".into(),
                user: Some("alice".into()),
                port: Some(2222),
                identity_file: Some(home().join(".ssh/id_box")),
                unsupported: None,
            }
        );
    }

    #[test]
    fn no_match_returns_the_input_as_host() {
        let resolved = resolve("plain.example", "Host box\n HostName 10.0.0.5\n User alice\n");
        assert_eq!(resolved.host_name, "plain.example");
        assert_eq!((resolved.user, resolved.port, resolved.identity_file), (None, None, None));
    }

    #[test]
    fn first_value_wins_and_host_star_defaults_apply_after() {
        let config = "Host box\n User alice\n User bob\n IdentityFile /k/first\n IdentityFile /k/second\n\
                      Host *\n User default\n Port 2200\n HostName %h.lan\n";
        let resolved = resolve("box", config);
        assert_eq!(resolved.user.as_deref(), Some("alice"));
        assert_eq!(resolved.identity_file, Some(PathBuf::from("/k/first")));
        assert_eq!(resolved.port, Some(2200));
        assert_eq!(resolved.host_name, "box.lan");
        assert_eq!(resolve("other", config).user.as_deref(), Some("default"));
    }

    #[test]
    fn equals_form_quotes_comments_tabs_and_case() {
        let config = "# top comment\nHOST=box\n\tuser=alice\n  Port = 2222 # trailing\n\
                      \tIdentityFile \"~/my keys/id\"\n  hostname\t\tbox.example.com\n";
        let resolved = resolve("box", config);
        assert_eq!(resolved.host_name, "box.example.com");
        assert_eq!(resolved.user.as_deref(), Some("alice"));
        assert_eq!(resolved.port, Some(2222));
        assert_eq!(resolved.identity_file, Some(home().join("my keys/id")));
    }

    #[test]
    fn several_patterns_wildcards_and_negation() {
        let config = "Host *.lan !db.lan web?\n User team\n";
        assert_eq!(resolve("app.lan", config).user.as_deref(), Some("team"));
        assert_eq!(resolve("web1", config).user.as_deref(), Some("team"));
        assert_eq!(resolve("db.lan", config).user, None);
        assert_eq!(resolve("web12", config).user, None);
    }

    #[test]
    fn match_blocks_and_include_are_ignored() {
        let config = "Include ~/.ssh/other\nHost box\n User alice\nMatch host box\n User matched\n Port 9\n\
                      Host box\n Port 2222\n";
        let resolved = resolve("box", config);
        assert_eq!(resolved.user.as_deref(), Some("alice"));
        assert_eq!(resolved.port, Some(2222));
    }

    #[test]
    fn jump_hosts_are_flagged() {
        let config = "Host j1\n ProxyJump bastion\nHost j2\n ProxyCommand ssh -W %h:%p bastion\n\
                      Host j3\n ProxyJump none\nHost *\n ProxyJump later\n";
        assert_eq!(resolve("j1", config).unsupported, Some(Unsupported::JumpHost));
        assert_eq!(resolve("j2", config).unsupported, Some(Unsupported::JumpHost));
        assert_eq!(resolve("j3", config).unsupported, None, "first value `none` wins over Host *");
    }

    #[test]
    fn tilde_alone_and_other_paths() {
        assert_eq!(resolve("a", "IdentityFile ~").identity_file, Some(home()));
        assert_eq!(resolve("a", "IdentityFile ~other/id").identity_file, Some(PathBuf::from("~other/id")));
    }

    #[test]
    fn garbage_and_empty_config_are_safe() {
        assert_eq!(resolve("box", "").host_name, "box");
        let config = "\u{0}\u{1}\n=\n Port notanumber\nUser \"unterminated\nHost\nHostName\n  \nHost box\n User ok\n";
        let resolved = resolve("box", config);
        assert_eq!(resolved.user.as_deref(), Some("ok"));
        assert_eq!(resolved.port, None);
        assert_eq!(resolved.host_name, "box");
        assert_eq!(resolve("box", "Port 0\nPort 2222\n").port, Some(2222), "port 0 is skipped like an invalid one");
    }

    #[test]
    fn load_reads_missing_as_empty_and_caps_the_size() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(load(&dir.path().join("config")).unwrap(), "");
        let path = dir.path().join("big");
        std::fs::write(&path, vec![b'#'; MAX_CONFIG_BYTES as usize + 1]).unwrap();
        assert_eq!(load(&path).unwrap_err().kind(), io::ErrorKind::InvalidData);
        std::fs::write(&path, "Host box\n User alice\n").unwrap();
        assert_eq!(resolve("box", &load(&path).unwrap()).user.as_deref(), Some("alice"));
    }
}
