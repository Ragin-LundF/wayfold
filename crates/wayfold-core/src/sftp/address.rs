//! `sftp://` addresses for Connect to Server (NW-96): what the user typed, the connection id and
//! the address kept in `servers.json` (never a password, never a path).

use crate::path_text::percent_decode;
use std::borrow::Cow;
use std::ffi::OsString;
use std::os::unix::ffi::OsStringExt as _;
use std::path::{Component, PathBuf};

pub const DEFAULT_PORT: u16 = 22;

const SCHEME: &str = "sftp://";
const NO_HOST: &str = "The address needs a host, like sftp://user@host/path";
const BAD_PORT: &str = "The port must be a number from 1 to 65535";

/// What `sftp://[user@]host[:port][/path]` names. `None` parts come from `~/.ssh/config` or the
/// defaults.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SftpAddress {
    pub user: Option<String>,
    /// As typed (an alias or a host name); IPv6 without brackets.
    pub host: String,
    pub port: Option<u16>,
    /// Absolute remote folder without `..`; `None` opens the folder the server starts in.
    pub path: Option<PathBuf>,
}

pub fn is_sftp(address: &str) -> bool {
    address.trim().get(..SCHEME.len()).is_some_and(|scheme| scheme.eq_ignore_ascii_case(SCHEME))
}

/// User and path may be %-escaped. A password in the address is refused, not used.
pub fn parse(address: &str) -> Result<SftpAddress, String> {
    let address = address.trim();
    if !is_sftp(address) {
        return Err("Use an address like sftp://user@host/path".into());
    }
    let rest = &address[SCHEME.len()..];
    let (authority, path) = rest.split_at(rest.find('/').unwrap_or(rest.len()));
    let (userinfo, host_port) = match authority.rsplit_once('@') {
        Some((userinfo, host_port)) => (Some(userinfo), host_port),
        None => (None, authority),
    };
    if userinfo.is_some_and(|userinfo| userinfo.contains(':')) {
        return Err("Leave the password out of the address; WayFold asks for it".into());
    }
    let user = userinfo.filter(|userinfo| !userinfo.is_empty()).map(decode_user).transpose()?;
    let (host, port) = split_host_port(host_port)?;
    Ok(SftpAddress { user, host: host.to_owned(), port, path: remote_path(path)? })
}

/// A user name WayFold can put into a connection id and a Keychain account.
pub fn valid_user(user: &str) -> bool {
    !user.is_empty() && !user.contains('/') && !user.chars().any(char::is_control)
}

/// A host name or address (IPv6 without brackets) that is one plain token.
pub fn valid_host(host: &str) -> bool {
    !host.is_empty() && !host.chars().any(|c| c.is_whitespace() || c.is_control() || "/@[]".contains(c))
}

/// `user@host:port` with the host ASCII-lowercased and IPv6 in brackets: names the registered
/// file system (one path component) and the Keychain account of a password.
pub fn connection_id(user: &str, host: &str, port: u16) -> String {
    format!("{user}@{}:{port}", bracketed(&host.to_ascii_lowercase()))
}

/// `sftp://[user@]host[:port]` for the recent and saved servers; the user is %-escaped so
/// `parse` reads it back. Parts left out come from `~/.ssh/config` again on the next connect.
pub fn recorded_address(user: Option<&str>, host: &str, port: Option<u16>) -> String {
    let user = user.map(|user| format!("{}@", escape_user(user))).unwrap_or_default();
    let port = port.map(|port| format!(":{port}")).unwrap_or_default();
    format!("{SCHEME}{user}{}{port}", bracketed(host))
}

/// An IPv6 host in brackets, so a `:port` can follow it.
pub fn bracketed(host: &str) -> Cow<'_, str> {
    if host.contains(':') { format!("[{host}]").into() } else { host.into() }
}

fn escape_user(user: &str) -> String {
    user.bytes()
        .map(|b| if b.is_ascii_alphanumeric() || b"-._~".contains(&b) { char::from(b).to_string() } else { format!("%{b:02X}") })
        .collect()
}

fn decode_user(text: &str) -> Result<String, String> {
    let user = percent_decode(text.as_bytes()).and_then(|bytes| String::from_utf8(bytes).ok());
    user.filter(|user| valid_user(user)).ok_or_else(|| "The user name in the address is not valid".into())
}

fn split_host_port(host_port: &str) -> Result<(&str, Option<u16>), String> {
    let (host, port) = match host_port.strip_prefix('[') {
        Some(v6) => {
            let (host, after) = v6.split_once(']').ok_or(NO_HOST)?;
            match after {
                "" => (host, None),
                _ => (host, Some(after.strip_prefix(':').ok_or(BAD_PORT)?)),
            }
        }
        None => match host_port.split_once(':') {
            Some((host, port)) => (host, Some(port)),
            None => (host_port, None),
        },
    };
    if !valid_host(host) {
        return Err(NO_HOST.into());
    }
    let port = port.map(|port| {
        let digits = !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit());
        digits.then(|| port.parse::<u16>().ok()).flatten().filter(|&port| port > 0).ok_or(BAD_PORT)
    });
    Ok((host, port.transpose()?))
}

/// The remote folder; `.` parts and a trailing `/` are dropped so it matches listed paths.
fn remote_path(path: &str) -> Result<Option<PathBuf>, String> {
    if path.is_empty() {
        return Ok(None);
    }
    let bytes = percent_decode(path.as_bytes()).ok_or("The path has a broken %-escape")?;
    if bytes.contains(&0) {
        return Err("The path is not valid".into());
    }
    let path = PathBuf::from(OsString::from_vec(bytes));
    if path.components().any(|part| part == Component::ParentDir) {
        return Err("Use a path without “..”".into());
    }
    Ok(Some(path.components().collect()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn address(user: Option<&str>, host: &str, port: Option<u16>, path: Option<&str>) -> SftpAddress {
        SftpAddress { user: user.map(str::to_owned), host: host.to_owned(), port, path: path.map(PathBuf::from) }
    }

    #[test]
    fn parses_every_part_and_leaves_missing_ones_open() {
        assert_eq!(
            parse(" SFTP://me@Example.com:2222/srv/./data/ ").unwrap(),
            address(Some("me"), "Example.com", Some(2222), Some("/srv/data"))
        );
        assert_eq!(parse("sftp://myalias").unwrap(), address(None, "myalias", None, None));
        assert_eq!(parse("sftp://@h/").unwrap(), address(None, "h", None, Some("/")));
        assert_eq!(parse("sftp://me@[FE80::1]:22/x").unwrap(), address(Some("me"), "FE80::1", Some(22), Some("/x")));
        assert_eq!(parse("sftp://me%40corp@h/My%20Files").unwrap(), address(Some("me@corp"), "h", None, Some("/My Files")));
    }

    #[test]
    fn refuses_passwords_bad_ports_hosts_and_paths() {
        for bad in [
            "smb://h",
            "sftp://me:secret@h",
            "sftp://:secret@h",
            "sftp://",
            "sftp://me@/x",
            "sftp://a b",
            "sftp://h:0",
            "sftp://h:70000",
            "sftp://h:+22",
            "sftp://h:",
            "sftp://[::1]x",
            "sftp://[::1",
            "sftp://h/a/../etc",
            "sftp://h/a%00b",
            "sftp://h/%zz",
            "sftp://a%2Fb@h",
        ] {
            assert!(parse(bad).is_err(), "{bad} was accepted");
        }
    }

    #[test]
    fn the_connection_id_lowercases_the_host_and_brackets_ipv6() {
        assert_eq!(connection_id("Me", "Files.Example.COM", 22), "Me@files.example.com:22");
        assert_eq!(connection_id("me", "FE80::1", 2222), "me@[fe80::1]:2222");
    }

    #[test]
    fn a_recorded_address_parses_back_to_the_same_login() {
        let recorded = recorded_address(Some("me@corp:x y"), "fe80::1", Some(22));
        assert_eq!(recorded, "sftp://me%40corp%3Ax%20y@[fe80::1]:22");
        assert_eq!(parse(&recorded).unwrap(), address(Some("me@corp:x y"), "fe80::1", Some(22), None));
        assert_eq!(recorded_address(None, "box", None), "sftp://box", "an alias keeps only what was typed");
    }
}
