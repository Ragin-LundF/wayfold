//! The `ssh` command for a terminal session to a connected SFTP server (T-390). It runs as a
//! program with an argument list, never through a local shell. The system ssh checks the host key
//! in `~/.ssh/known_hosts` itself and asks for a password in the terminal: nothing here weakens a
//! check, turns on agent forwarding or carries a secret.

use std::ffi::OsString;
use std::os::unix::ffi::{OsStrExt as _, OsStringExt as _};
use std::path::Path;

pub const SSH: &str = "/usr/bin/ssh";

const UNSAFE_NAME: &str = "This server's name or user cannot be passed to ssh safely";

pub const UNSAFE_FOLDER: &str = "This folder name can't be passed to ssh safely: starting in your home folder";

/// argv for [`SSH`] to the server of connection `id` (`user@host:port`), started in `folder`, and
/// a note for the user when the folder cannot be entered ([`UNSAFE_FOLDER`]).
/// `host` is the server as the user typed it, so an `~/.ssh/config` alias keeps its `HostName`,
/// `IdentityFile` and `ProxyJump`; user and port come from the connection, so ssh signs in as the
/// browser's session does (also when the user was typed into the connect sheet). A user or host
/// that ssh could read as an option is refused.
pub fn ssh_argv(id: &str, host: &str, folder: &Path) -> Result<(Vec<OsString>, Option<&'static str>), String> {
    let (user, port) = id
        .rsplit_once('@')
        .and_then(|(user, host_port)| Some((user, host_port.rsplit_once(':')?.1.parse::<u16>().ok()?)))
        .ok_or_else(|| format!("Not a connection: {id}"))?;
    if !plain_token(host) || !(user.is_empty() || plain_token(user)) {
        return Err(UNSAFE_NAME.into());
    }
    let target = if user.is_empty() { host.to_owned() } else { format!("{user}@{host}") };
    let mut argv: Vec<OsString> = [SSH, "-t", "-p", &port.to_string(), &target].into_iter().map(OsString::from).collect();
    let bytes = folder.as_os_str().as_bytes();
    if !quotable(bytes) {
        return Ok((argv, Some(UNSAFE_FOLDER)));
    }
    argv.extend(remote_command(bytes));
    Ok((argv, None))
}

/// One word for ssh: no leading `-` (an option), no whitespace or control characters.
fn plain_token(text: &str) -> bool {
    !text.is_empty() && !text.starts_with('-') && !text.chars().any(|c| c.is_whitespace() || c.is_control())
}

/// sshd runs the remote command through the user's login shell, which may be sh, bash, zsh, fish
/// or csh. Single quotes mean the same in all of them only without `\` (an escape inside fish's
/// quotes), `!` (csh history, even quoted) and control characters (a newline ends a csh quote).
/// `'` itself is fine: `'\''` reads as a quote in every one of them.
fn quotable(folder: &[u8]) -> bool {
    !folder.iter().any(|&byte| byte == b'\\' || byte == b'!' || byte.is_ascii_control())
}

/// What the remote login shell runs: enter `folder`, then the user's shell as a login shell.
/// `None` for an empty folder. The folder comes from the server, so it is single-quoted (`'` as
/// `'\''`): the remote shell expands nothing in it. `;`, not `&&`: a folder that is gone or not
/// allowed leaves the shell in the home folder, after cd's error.
fn remote_command(folder: &[u8]) -> Option<OsString> {
    if folder.is_empty() {
        return None;
    }
    let mut command = b"cd -- '".to_vec();
    for &byte in folder {
        if byte == b'\'' {
            command.extend_from_slice(b"'\\''");
        } else {
            command.push(byte);
        }
    }
    command.extend_from_slice(b"'; exec \"$SHELL\" -l");
    Some(OsString::from_vec(command))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt as _;
    use std::process::Command;

    fn strings(argv: &[OsString]) -> Vec<&str> {
        argv.iter().map(|arg| arg.to_str().unwrap()).collect()
    }

    #[test]
    fn names_the_server_as_typed_with_the_connections_user_and_port() {
        let (alias, note) = ssh_argv("me@db.internal:2222", "mybox", Path::new("/srv/app")).unwrap();
        assert_eq!(strings(&alias), [SSH, "-t", "-p", "2222", "me@mybox", r#"cd -- '/srv/app'; exec "$SHELL" -l"#]);
        assert_eq!(note, None);
        let (plain, _) = ssh_argv("me@corp@[fe80::1]:22", "fe80::1", Path::new("/")).unwrap();
        assert_eq!(
            strings(&plain),
            [SSH, "-t", "-p", "22", "me@corp@fe80::1", r#"cd -- '/'; exec "$SHELL" -l"#],
            "the root is entered like any folder; the user keeps its '@'"
        );
        assert_eq!(
            ssh_argv("me@h:22", "h", Path::new("")).unwrap(),
            (vec![SSH, "-t", "-p", "22", "me@h"].into_iter().map(OsString::from).collect(), None)
        );
    }

    #[test]
    fn a_user_or_host_that_ssh_could_read_as_an_option_is_refused() {
        for (id, host) in [
            ("-oProxyCommand=x@h:22", "h"),
            ("me@h:22", "-oProxyCommand=x"),
            ("me@h:22", ""),
            ("me x@h:22", "h"),
            ("me@h:22", "h\n-v"),
            ("me@h:22", "h\u{7}"),
            ("me\t@h:22", "h"),
        ] {
            assert_eq!(ssh_argv(id, host, Path::new("/")), Err(UNSAFE_NAME.into()), "{id:?} {host:?}");
        }
        assert!(ssh_argv("me@h", "h", Path::new("/")).is_err(), "an id without a port");
    }

    #[test]
    fn a_folder_that_fish_or_csh_would_read_differently_starts_in_the_home_folder() {
        for name in ["a\\b", "trailing\\", "a\\'; touch pwned #", "a!b", "!!", "new\nline", "tab\there", "bell\u{7}", "del\u{7f}"] {
            let (argv, note) = ssh_argv("me@h:22", "h", &Path::new("/srv").join(name)).unwrap();
            assert_eq!((strings(&argv), note), (vec![SSH, "-t", "-p", "22", "me@h"], Some(UNSAFE_FOLDER)), "{name:?}");
        }
        let printable: String = (b' '..=b'~').map(char::from).filter(|&c| c != '\\' && c != '!').collect();
        for name in [printable.as_str(), "Grüße 日本"] {
            let (argv, note) = ssh_argv("me@h:22", "h", &Path::new("/srv").join(name)).unwrap();
            assert_eq!((argv.len(), note), (6, None), "{name:?}");
        }
    }

    /// The login shells a server may run the remote command with, without the user's rc files.
    const SHELLS: [(&str, &[&str]); 4] =
        [("/bin/sh", &[]), ("/bin/bash", &["--norc", "--noprofile"]), ("/bin/zsh", &["-f"]), ("/bin/tcsh", &["-f"])];

    /// Runs the remote command through a real login shell with `$SHELL` set to a script that
    /// prints its folder: what a server would do with it.
    fn run_remote(login_shell: (&str, &[&str]), command: &OsString, start: &Path, shell: &Path) -> (String, bool) {
        let (program, flags) = login_shell;
        let output = Command::new(program).args(flags).arg("-c").arg(command).current_dir(start).env("SHELL", shell).output().unwrap();
        (String::from_utf8(output.stdout).unwrap(), output.status.success())
    }

    #[test]
    fn a_hostile_folder_name_is_entered_as_it_is_and_never_run_in_any_login_shell() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path().canonicalize().unwrap();
        let shell = root.join("fake-shell");
        std::fs::write(&shell, "#!/bin/sh\npwd -P\n").unwrap();
        std::fs::set_permissions(&shell, std::fs::Permissions::from_mode(0o755)).unwrap();
        let names = [
            "'; touch pwned; '",
            "$(touch pwned)",
            "`touch pwned`",
            "two  spaces",
            "say \"hi\" it's",
            "-n",
            "{a,b}*?[x] %1 ~root $HOME;|&>",
        ];
        for name in names {
            std::fs::create_dir(root.join(name)).unwrap();
        }
        for login_shell in SHELLS {
            for name in names {
                let folder = root.join(name);
                let (argv, _) = ssh_argv("me@h:22", "h", &folder).unwrap();
                let ran = run_remote(login_shell, &argv[5], &root, &shell);
                assert_eq!(ran, (format!("{}\n", folder.display()), true), "{} {name:?}", login_shell.0);
                assert!(!root.join("pwned").exists(), "{} {name:?} ran a command", login_shell.0);
            }
            let (gone, _) = ssh_argv("me@h:22", "h", &root.join("gone")).unwrap();
            let ran = run_remote(login_shell, &gone[5], &root, &shell);
            assert_eq!(ran, (format!("{}\n", root.display()), true), "{}: a failed cd still starts the shell", login_shell.0);
        }
    }
}
