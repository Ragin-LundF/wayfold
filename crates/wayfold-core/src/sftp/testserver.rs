//! Test servers for the SFTP client (recipe from the NW-90 check): the system `sshd` started
//! unprivileged on 127.0.0.1, an own `ssh-agent`, and an in-process russh server for password
//! logins (an unprivileged sshd cannot check passwords). Tests skip with a printed reason when a
//! tool is missing. sshd serves the real file system as the current user, so tests only touch
//! their own temp dir. Every child process is killed on drop.

use super::client::{Auth, SftpSession, Target};
use super::hostkeys::{HostKeys, KnownHosts};
use super::runtime::{self, Runtime};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use russh::keys::PrivateKey;
use russh::keys::ssh_key::private::Ed25519Keypair;
use russh::server::{ChannelOpenHandle, Msg, Session};
use russh::{Channel, ChannelId, Preferred};
use russh_sftp::protocol::{Attrs, File, FileAttributes, Handle, Name, SftpHandle, SftpString, StatusCode};
use std::collections::HashMap;
use std::io::{BufRead as _, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};
use tempfile::TempDir;

const START_TIMEOUT: Duration = Duration::from_secs(10);

pub(crate) struct Sshd {
    pub dir: TempDir,
    pub port: u16,
    pub host_key: Vec<u8>,
    user: String,
    child: Child,
}

impl Sshd {
    /// `None`, after printing why, when sshd cannot run here (CI, missing binary).
    pub fn start_or_skip() -> Option<Self> {
        Self::start_or_skip_with("")
    }

    /// Like `start_or_skip`, with `extra` lines appended to sshd_config.
    pub fn start_or_skip_with(extra: &str) -> Option<Self> {
        Self::start(extra).map_err(|reason| println!("skipped, sshd fixture: {reason}")).ok()
    }

    fn start(extra: &str) -> Result<Self, String> {
        let user = std::env::var("USER").map_err(|_| "USER is not set")?;
        let dir = tempfile::tempdir().map_err(|e| e.to_string())?;
        let path = |name: &str| dir.path().join(name);
        keygen(&path("host_ed25519"), "")?;
        keygen(&path("client_ed25519"), "")?;
        keygen(&path("client_enc"), "pass phrase")?;
        let read = |name: &str| std::fs::read_to_string(path(name)).map_err(|e| e.to_string());
        let authorized = read("client_ed25519.pub")? + &read("client_enc.pub")?;
        std::fs::write(path("authorized_keys"), authorized).map_err(|e| e.to_string())?;
        let host_key = public_blob(&path("host_ed25519.pub"))?;
        let mut last_error = String::new();
        for _ in 0..5 {
            let port = free_port()?;
            let config = format!(
                "Port {port}\nListenAddress 127.0.0.1\nHostKey {}\nPidFile {}\nAuthorizedKeysFile {}\nStrictModes no\nUsePAM no\n\
                 PasswordAuthentication no\nKbdInteractiveAuthentication no\nSubsystem sftp /usr/libexec/sftp-server\n{extra}",
                path("host_ed25519").display(),
                path("sshd.pid").display(),
                path("authorized_keys").display(),
            );
            std::fs::write(path("sshd_config"), config).map_err(|e| e.to_string())?;
            match start_sshd(&path("sshd_config")) {
                Ok(child) => return Ok(Self { dir, port, host_key, user, child }),
                Err(e) => last_error = e,
            }
        }
        Err(last_error)
    }

    pub fn target(&self) -> Target {
        Target { host: "127.0.0.1".into(), port: self.port, user: self.user.clone() }
    }

    /// An empty known_hosts file in the temp dir: the fixture's key is `Unknown`.
    pub fn known_hosts(&self) -> KnownHosts {
        KnownHosts { user: HostKeys::at(self.dir.path().join("known_hosts")), global: None }
    }

    pub fn key(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    /// A session logged in with the client key, the fixture's host key trusted.
    pub fn logged_in(&self) -> SftpSession {
        let known_hosts = self.known_hosts();
        known_hosts.user.trust("127.0.0.1", self.port, &self.host_key).unwrap();
        let auth = Auth::KeyFile { path: self.key("client_ed25519"), passphrase: None };
        let refuse = &mut |_: &super::client::HostKeyInfo| false;
        SftpSession::connect(&self.target(), auth, &known_hosts, refuse, &mut |_| {}, &crate::pool::CancelToken::new()).unwrap()
    }
}

impl Drop for Sshd {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Starts sshd and waits for its "Server listening" line; the stderr pipe is drained until it exits.
fn start_sshd(config: &Path) -> Result<Child, String> {
    let mut child = Command::new("/usr/sbin/sshd")
        .args(["-D", "-e", "-f"])
        .arg(config)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("cannot run /usr/sbin/sshd: {e}"))?;
    let stderr = child.stderr.take().ok_or("no stderr")?;
    let (lines_tx, lines) = mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(stderr).lines().map_while(Result::ok) {
            let _ = lines_tx.send(line);
        }
    });
    let deadline = Instant::now() + START_TIMEOUT;
    let mut seen = Vec::new();
    loop {
        match lines.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
            Ok(line) if line.contains("Server listening on") => return Ok(child),
            Ok(line) => seen.push(line),
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("sshd did not start: {}", seen.join(" | ")));
            }
        }
    }
}

pub(super) struct Agent {
    pub socket: PathBuf,
    child: Child,
    _dir: TempDir,
}

impl Agent {
    /// An own `ssh-agent` holding `keys` in this order; never the user's agent.
    pub fn start_with(keys: &[PathBuf]) -> Result<Self, String> {
        // Unix socket paths are limited to 104 bytes; a dir under /tmp keeps it short.
        let dir = tempfile::Builder::new().prefix("wf-agent").tempdir_in("/tmp").map_err(|e| e.to_string())?;
        let socket = dir.path().join("s");
        let child = Command::new("/usr/bin/ssh-agent")
            .arg("-D")
            .arg("-a")
            .arg(&socket)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("cannot run ssh-agent: {e}"))?;
        let agent = Self { socket, child, _dir: dir };
        let deadline = Instant::now() + START_TIMEOUT;
        while !agent.socket.exists() {
            if Instant::now() > deadline {
                return Err("ssh-agent did not create its socket".into());
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let added = Command::new("/usr/bin/ssh-add")
            .args(keys)
            .env("SSH_AUTH_SOCK", &agent.socket)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map_err(|e| format!("cannot run ssh-add: {e}"))?;
        if !added.success() {
            return Err("ssh-add failed".into());
        }
        Ok(agent)
    }
}

impl Drop for Agent {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// In-process russh server that accepts one user with one password, counts the attempts and
/// serves `HangingLinks` as its SFTP subsystem.
pub(super) struct PasswordServer {
    pub port: u16,
    pub host_key: Vec<u8>,
    pub attempts: Arc<AtomicUsize>,
    accept_loop: tokio::task::JoinHandle<()>,
    _runtime: Arc<Runtime>,
}

pub(super) const PASSWORD_USER: &str = "tester";

impl PasswordServer {
    pub fn start(password: &'static str) -> Self {
        Self::start_with(password, Preferred::default())
    }

    /// A server that offers only the algorithms in `preferred`.
    pub fn start_with(password: &'static str, preferred: Preferred) -> Self {
        let runtime = runtime::acquire().unwrap();
        let listener = runtime.run(START_TIMEOUT, tokio::net::TcpListener::bind("127.0.0.1:0")).unwrap().unwrap();
        let port = listener.local_addr().unwrap().port();
        let key = PrivateKey::from(Ed25519Keypair::from_seed(&[7; 32]));
        let host_key = key.public_key().to_bytes().unwrap();
        let mut config = russh::server::Config::default();
        config.keys = vec![key];
        config.auth_rejection_time = Duration::from_millis(10);
        config.auth_rejection_time_initial = Some(Duration::ZERO);
        config.preferred = preferred;
        let config = Arc::new(config);
        let attempts = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&attempts);
        let accept_loop = runtime.handle().spawn(async move {
            while let Ok((socket, _)) = listener.accept().await {
                let handler = PasswordCheck { password, attempts: Arc::clone(&counter), channels: HashMap::new() };
                let config = Arc::clone(&config);
                tokio::spawn(async move {
                    if let Ok(session) = russh::server::run_stream(config, socket, handler).await {
                        let _ = session.await;
                    }
                });
            }
        });
        Self { port, host_key, attempts, accept_loop, _runtime: runtime }
    }

    pub fn target(&self) -> Target {
        Target { host: "127.0.0.1".into(), port: self.port, user: PASSWORD_USER.into() }
    }

    /// A known_hosts file in `dir` that trusts `key_blob` for this server.
    pub fn known_hosts(&self, dir: &Path, key_blob: &[u8]) -> KnownHosts {
        let user = HostKeys::at(dir.join("known_hosts"));
        user.trust("127.0.0.1", self.port, key_blob).unwrap();
        KnownHosts { user, global: None }
    }
}

impl Drop for PasswordServer {
    fn drop(&mut self) {
        self.accept_loop.abort();
    }
}

struct PasswordCheck {
    password: &'static str,
    attempts: Arc<AtomicUsize>,
    channels: HashMap<ChannelId, Channel<Msg>>,
}

impl russh::server::Handler for PasswordCheck {
    type Error = russh::Error;

    async fn auth_password(&mut self, user: &str, password: &str) -> Result<russh::server::Auth, Self::Error> {
        self.attempts.fetch_add(1, Ordering::SeqCst);
        Ok(if user == PASSWORD_USER && password == self.password { russh::server::Auth::Accept } else { russh::server::Auth::reject() })
    }

    async fn channel_open_session(&mut self, channel: Channel<Msg>, reply: ChannelOpenHandle, _: &mut Session) -> Result<(), Self::Error> {
        self.channels.insert(channel.id(), channel);
        reply.accept().await;
        Ok(())
    }

    async fn subsystem_request(&mut self, channel: ChannelId, name: &str, session: &mut Session) -> Result<(), Self::Error> {
        match self.channels.remove(&channel) {
            Some(open) if name == "sftp" => {
                session.channel_success(channel)?;
                russh_sftp::server::run(open.into_stream(), HangingLinks).await;
                Ok(())
            }
            _ => session.channel_failure(channel),
        }
    }
}

pub(super) const HANGING_LINKS: usize = 20;

/// An SFTP server whose every folder holds `HANGING_LINKS` symlinks whose `stat` never answers,
/// like a stuck or hostile server. It handles requests one by one, as OpenSSH's sftp-server
/// does, so nothing after the first `stat` is answered either. Everything else is refused.
struct HangingLinks;

impl russh_sftp::server::Handler for HangingLinks {
    type Error = StatusCode;

    fn unimplemented(&self) -> Self::Error {
        StatusCode::OpUnsupported
    }

    async fn opendir(&mut self, id: u32, _: SftpString) -> Result<Handle, Self::Error> {
        Ok(Handle { id, handle: SftpHandle::from(b"dir".to_vec()) })
    }

    async fn readdir(&mut self, id: u32, _: SftpHandle) -> Result<Name, Self::Error> {
        let link = FileAttributes { permissions: Some(0o120_777), ..FileAttributes::empty() };
        let files = (0..HANGING_LINKS).map(|i| File::new(format!("link{i}"), link.clone())).collect();
        Ok(Name { id, files })
    }

    async fn stat(&mut self, _: u32, _: SftpString) -> Result<Attrs, Self::Error> {
        std::future::pending().await
    }
}

pub(super) fn keygen(path: &Path, passphrase: &str) -> Result<(), String> {
    let status = Command::new("/usr/bin/ssh-keygen")
        .args(["-q", "-t", "ed25519", "-C", "", "-N", passphrase, "-f"])
        .arg(path)
        .stdin(Stdio::null())
        .status()
        .map_err(|e| format!("cannot run ssh-keygen: {e}"))?;
    if status.success() { Ok(()) } else { Err("ssh-keygen failed".into()) }
}

/// The key blob of an OpenSSH `.pub` line (`type base64 comment`).
fn public_blob(path: &Path) -> Result<Vec<u8>, String> {
    let line = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
    let base64 = line.split_whitespace().nth(1).ok_or("malformed .pub file")?;
    STANDARD.decode(base64).map_err(|e| e.to_string())
}

/// A port that was free a moment ago; sshd start retries when it is taken meanwhile.
fn free_port() -> Result<u16, String> {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").map_err(|e| e.to_string())?;
    listener.local_addr().map(|a| a.port()).map_err(|e| e.to_string())
}
