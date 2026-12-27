//! SFTP client (NW-94): a blocking session over russh + russh-sftp, driven by the `sftp-runtime`
//! thread and called from `pool::remote()` threads. Paths here are remote paths; NW-95 maps
//! virtual paths onto them.

use super::hostkeys::{HostKeyCheck, KnownHosts, fingerprint_sha256};
use super::runtime::{self, Runtime, Stop};
use crate::fs::{BATCH, Entry, FileSystem, Kind, Meta, NewFile, Visibility};
use crate::platform::keychain::Secret;
use crate::pool::CancelToken;
use russh::keys::agent::AgentIdentity;
use russh::keys::agent::client::AgentClient;
use russh::keys::ssh_key::PublicKey;
use russh::keys::{PrivateKey, PrivateKeyWithHashAlg, PublicKeyOrCertificate};
use russh::{AgentAuthError, ChannelStream, Preferred, cipher, client, kex};
use russh_sftp::client::error::Error as ProtocolError;
use russh_sftp::client::fs::File;
use russh_sftp::client::{RawSftpSession, SftpSession as FileSession};
use russh_sftp::protocol::{FileAttributes, FileType, OpenFlags, SftpHandle, SftpString, StatusCode};
use std::borrow::Cow;
use std::ffi::OsString;
use std::fmt;
use std::future::{Future, poll_fn};
use std::io::{self, Read, Write};
use std::os::unix::ffi::{OsStrExt as _, OsStringExt as _};
use std::path::{Path, PathBuf};
use std::pin::pin;
use std::sync::Arc;
use std::task::Poll;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::sync::{mpsc, oneshot};
use zeroize::Zeroizing;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
const IO_TIMEOUT: Duration = Duration::from_secs(30);
const KEEPALIVE: Duration = Duration::from_secs(15);
const INACTIVITY: Duration = Duration::from_secs(300);
const WINDOW_SIZE: u32 = 16 * 1024 * 1024;
const MAX_PACKET: u32 = 65535;
/// The error text of a request on a session that is gone; the UI offers Reconnect for it.
pub const CONNECTION_LOST: &str = "SFTP connection lost";
const REQUESTS_IN_FLIGHT: usize = 64;
const LINKS_PER_ROUND: usize = 128;
/// Private keys are a few KiB; a larger file is not a key (and is never read whole).
const MAX_KEY_BYTES: u64 = 64 * 1024;

/// Where to connect. `host` is the resolved `HostName` (after `sshconfig::resolve`), never the
/// alias as typed: host keys are looked up under it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Target {
    pub host: String,
    pub port: u16,
    pub user: String,
}

/// One way to log in; secrets print `***` and are zeroized when the `Auth` is dropped.
#[derive(Debug)]
pub enum Auth {
    /// The keys of the SSH agent at `SSH_AUTH_SOCK`; the one matching `identity_file` (its
    /// `.pub` file) goes first, since servers count every offered key against MaxAuthTries.
    Agent {
        identity_file: Option<PathBuf>,
    },
    KeyFile {
        path: PathBuf,
        passphrase: Option<Secret>,
    },
    Password(Secret),
}

/// Where a connect is, reported to its `step` callback for a progress text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConnectStep {
    /// The server sent its host key (after the TCP connect).
    CheckingKey,
    /// The host key was accepted; the login runs.
    SigningIn,
    /// Logged in; the SFTP channel opens.
    Opening,
}

/// The host key a server presented, for `verify` to decide on (`Unknown`) or to show (`Changed`,
/// `Revoked`).
#[derive(Clone, Debug)]
pub struct HostKeyInfo {
    pub host: String,
    pub port: u16,
    pub key_type: String,
    pub fingerprint: String,
    /// For `HostKeys::trust` once the user confirmed an unknown host.
    pub key_blob: Vec<u8>,
    pub check: HostKeyCheck,
    /// The known_hosts file `check` comes from; for `Changed`, the one holding the old line.
    pub known_hosts: PathBuf,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SftpError {
    HostKeyRejected,
    /// The known_hosts file that could not be read.
    KnownHostsUnreadable(PathBuf),
    Unreachable,
    TimedOut,
    Cancelled,
    AuthFailed,
    NoAgent,
    KeyFileUnreadable,
    PassphraseNeeded,
    WrongPassphrase,
    Connection,
}

impl fmt::Display for SftpError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::HostKeyRejected => "Host key rejected",
            Self::KnownHostsUnreadable(file) => return write!(f, "Could not read {}", file.display()),
            Self::Unreachable => "Host unreachable",
            Self::TimedOut => "The server did not answer in time",
            Self::Cancelled => "Cancelled",
            Self::AuthFailed => "Authentication failed",
            Self::NoAgent => "No SSH agent available",
            Self::KeyFileUnreadable => "Could not read the key file",
            Self::PassphraseNeeded => "The key needs a passphrase",
            Self::WrongPassphrase => "Wrong passphrase",
            Self::Connection => "Connection failed",
        })
    }
}

impl std::error::Error for SftpError {}

impl From<Stop> for SftpError {
    fn from(stop: Stop) -> Self {
        match stop {
            Stop::TimedOut => Self::TimedOut,
            Stop::Cancelled => Self::Cancelled,
        }
    }
}

/// A key blob, its type name and where to send the verdict.
type KeyQuestion = (Vec<u8>, String, oneshot::Sender<bool>);

/// Hands the host key to the connecting thread, which runs the sync `verify` (it may wait for
/// the user) while the runtime keeps the connection alive.
struct Handler {
    questions: mpsc::Sender<KeyQuestion>,
}

impl client::Handler for Handler {
    type Error = russh::Error;

    async fn check_server_key(&mut self, key: &PublicKeyOrCertificate) -> Result<bool, Self::Error> {
        // v1 trusts plain host keys only (no @cert-authority).
        let PublicKeyOrCertificate::PublicKey { key, .. } = key else { return Ok(false) };
        let (answer, verdict) = oneshot::channel();
        if self.questions.send((key.to_bytes()?, key.algorithm().to_string(), answer)).await.is_err() {
            return Ok(false);
        }
        Ok(verdict.await.unwrap_or(false))
    }
}

/// A logged-in SFTP connection: one channel for listings (raw, batch-wise readdir) and one for
/// file operations.
pub struct SftpSession {
    files: FileSession,
    listing: RawSftpSession,
    _ssh: client::Handle<Handler>,
    // Last field: dropped after the channels, so the runtime outlives them.
    runtime: Arc<Runtime>,
}

impl SftpSession {
    /// Blocking: run it on `pool::remote()`. The host key is checked against `known_hosts` before
    /// any credential is sent: a known key goes on, an unknown one only when `verify` returns
    /// true, and a changed or revoked one never (`verify` still sees it, to show why). One login
    /// attempt with `auth`, no retries. `step` hears where the connect is.
    pub fn connect(
        target: &Target,
        auth: Auth,
        known_hosts: &KnownHosts,
        verify: &mut dyn FnMut(&HostKeyInfo) -> bool,
        step: &mut dyn FnMut(ConnectStep),
        cancel: &CancelToken,
    ) -> Result<Self, SftpError> {
        let runtime = runtime::acquire().map_err(|_| SftpError::Connection)?;
        let mut ssh = open_ssh(&runtime, target, known_hosts, verify, step, cancel)?;
        step(ConnectStep::SigningIn);
        runtime.run_cancellable(IO_TIMEOUT, cancel, authenticate(&mut ssh, &target.user, auth))??;
        step(ConnectStep::Opening);
        let (files, listing) = runtime.run_cancellable(IO_TIMEOUT, cancel, open_channels(&ssh))??;
        Ok(Self { files, listing, _ssh: ssh, runtime })
    }

    /// The folder the server starts a session in (usually the user's home); `Interrupted` soon
    /// after a cancel.
    pub fn home_dir(&self, cancel: &CancelToken) -> io::Result<PathBuf> {
        let home = self.io_cancellable(cancel, self.files.canonicalize("."))?.ok_or(io::ErrorKind::Interrupted)?;
        absolute_home(home.into_bytes())
    }

    pub fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
        self.io(self.files.rename(remote(from), remote(to)))
    }

    pub fn open_read(&self, path: &Path) -> io::Result<RemoteFile> {
        let file = self.io(self.files.open(remote(path)))?;
        Ok(RemoteFile { file, runtime: Arc::clone(&self.runtime) })
    }

    /// Creates `path`; fails when it exists, so a remote file is never overwritten (no Replace
    /// for remote targets, Q8).
    pub fn open_write(&self, path: &Path) -> io::Result<RemoteFile> {
        let flags = OpenFlags::CREATE | OpenFlags::EXCLUDE | OpenFlags::WRITE;
        // Private until the caller sets the final mode: a refused setstat must not leave it readable.
        let private = FileAttributes { permissions: Some(0o600), ..FileAttributes::empty() };
        match self.io(self.files.open_with_flags_and_attributes(remote(path), flags, private)) {
            Ok(file) => Ok(RemoteFile { file, runtime: Arc::clone(&self.runtime) }),
            // SFTP v3 has no "exists" status: servers refuse an exclusive create with a plain Failure.
            Err(e) if e.kind() == io::ErrorKind::Other && self.io(self.listing.lstat(remote(path))).is_ok() => {
                Err(io::ErrorKind::AlreadyExists.into())
            }
            Err(e) => Err(e),
        }
    }

    fn io<T>(&self, request: impl Future<Output = Result<T, ProtocolError>>) -> io::Result<T> {
        finish(self.runtime.run(IO_TIMEOUT, async { request.await.map_err(io_error) }))
    }

    /// Like `io`, and `Ok(None)` soon after a cancel. The request is sent even when `cancel` is
    /// already set (the first poll sends it); only its answer is not waited for.
    fn io_cancellable<T>(&self, cancel: &CancelToken, request: impl Future<Output = Result<T, ProtocolError>>) -> io::Result<Option<T>> {
        match self.runtime.run_cancellable(IO_TIMEOUT, cancel, request) {
            Ok(answer) => answer.map(Some).map_err(io_error),
            Err(Stop::Cancelled) => Ok(None),
            Err(Stop::TimedOut) => Err(io::ErrorKind::TimedOut.into()),
        }
    }

    /// The followed type of a symlink; `None` when its target is missing or unreadable.
    fn target_type(&self, path: &Path) -> Option<FileType> {
        self.io(self.listing.stat(remote(path))).ok().map(|target| target.attrs.file_type())
    }

    /// Follows the symlinks among `entries` (those still `UNRESOLVED_LINK`). All their `stat`s go
    /// out at once and russh-sftp pipelines them, so a server batch costs one round trip, not one
    /// per link. Links not answered by the timeout keep `UNRESOLVED_LINK` (`Err(Stop::TimedOut)`).
    fn resolve_links(&self, entries: &mut [Entry], cancel: &CancelToken) -> Result<(), Stop> {
        let mut links: Vec<_> = entries
            .iter_mut()
            .filter(|entry| entry.kind == UNRESOLVED_LINK)
            .map(|entry| {
                let stat = Box::pin(self.listing.stat(remote(&entry.path)));
                (entry, Some(stat))
            })
            .collect();
        if links.is_empty() {
            return Ok(());
        }
        let all_answered = poll_fn(|cx| {
            let mut waiting = false;
            for (entry, stat) in &mut links {
                let Some(pending) = stat else { continue };
                match pending.as_mut().poll(cx) {
                    Poll::Ready(answer) => {
                        entry.kind = link_kind(answer.ok().map(|target| target.attrs.file_type()));
                        *stat = None;
                    }
                    Poll::Pending => waiting = true,
                }
            }
            if waiting { Poll::Pending } else { Poll::Ready(()) }
        });
        self.runtime.run_cancellable(IO_TIMEOUT, cancel, all_answered)
    }

    /// Sends the entries of an open directory handle in batches until EOF, cancel or a stop.
    fn read_entries(
        &self,
        dir: &Path,
        handle: &SftpHandle,
        cancel: &CancelToken,
        on_batch: &mut dyn FnMut(Vec<Entry>) -> bool,
    ) -> io::Result<()> {
        let mut batch = Vec::with_capacity(BATCH);
        // A server that let one round time out would let the next ones too: later links stay open.
        let mut links_timed_out = false;
        loop {
            if cancel.is_cancelled() {
                return Ok(());
            }
            let files = match self.io_cancellable(cancel, self.listing.readdir(handle)) {
                Ok(Some(name)) => name.files,
                Ok(None) => return Ok(()),
                Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => break,
                Err(e) => return Err(e),
            };
            let first_new = batch.len();
            for file in files {
                if cancel.is_cancelled() {
                    return Ok(());
                }
                let Some(name) = listing_name(file.filename) else { continue };
                batch.push(to_entry(dir.join(name), &file.attrs, || UNRESOLVED_LINK));
            }
            // Bounded rounds: every pending stat is polled on each wake, so one round of n links costs O(n²).
            for links in batch[first_new..].chunks_mut(LINKS_PER_ROUND) {
                if links_timed_out {
                    break;
                }
                match self.resolve_links(links, cancel) {
                    Ok(()) => {}
                    Err(Stop::TimedOut) => {
                        tracing::debug!("sftp symlink targets not answered in time; their kind stays open");
                        links_timed_out = true;
                    }
                    Err(Stop::Cancelled) => return Ok(()),
                }
            }
            while batch.len() >= BATCH {
                let rest = batch.split_off(BATCH);
                if !on_batch(std::mem::replace(&mut batch, rest)) || cancel.is_cancelled() {
                    return Ok(());
                }
            }
        }
        if !batch.is_empty() && !cancel.is_cancelled() {
            on_batch(batch);
        }
        Ok(())
    }
}

impl FileSystem for SftpSession {
    /// One readdir round trip per server batch, attributes included, plus one pipelined round
    /// trip for the target kinds of its symlinks. Every wait ends soon after a cancel, and the
    /// remote handle is closed in any case (after a cancel without waiting for the answer).
    fn list_dir(&self, dir: &Path, cancel: &CancelToken, on_batch: &mut dyn FnMut(Vec<Entry>) -> bool) -> io::Result<()> {
        let handle = self.io(self.listing.opendir(remote(dir)))?.handle;
        let listed = self.read_entries(dir, &handle, cancel, on_batch);
        if let Err(e) = self.io_cancellable(cancel, self.listing.close(handle)) {
            tracing::debug!("sftp close of a directory handle failed: {e}");
        }
        listed
    }

    fn metadata(&self, path: &Path) -> io::Result<Meta> {
        let attrs = self.io(self.listing.lstat(remote(path)))?.attrs;
        let kind = to_entry(path.to_path_buf(), &attrs, || UNRESOLVED_LINK).kind;
        Ok(Meta { kind, len: attrs.size.unwrap_or(0), modified: attrs.modified().ok(), mode: attrs.permissions.map(|m| m & 0o7777) })
    }

    fn open_file(&self, path: &Path) -> io::Result<Box<dyn Read + Send>> {
        Ok(Box::new(self.open_read(path)?))
    }

    fn create_file(&self, path: &Path) -> io::Result<Box<dyn NewFile>> {
        Ok(Box::new(self.open_write(path)?))
    }

    /// Private (0o700) until the caller sets the final mode, like `open_write`.
    fn create_dir(&self, path: &Path) -> io::Result<()> {
        self.create_dir_mode(path, 0o700)
    }

    fn create_dir_mode(&self, path: &Path, mode: u32) -> io::Result<()> {
        let attrs = FileAttributes { permissions: Some(mode), ..FileAttributes::empty() };
        self.io(self.listing.mkdir(remote(path), attrs)).map(drop)
    }

    /// SFTP v3 refuses to rename onto an existing name, but some servers replace it: checked
    /// first. shortcut: check-then-rename is not atomic; upgrade if a server offers an exclusive rename.
    fn rename_new(&self, from: &Path, to: &Path) -> io::Result<()> {
        let exists = || self.io(self.listing.lstat(remote(to))).is_ok();
        if exists() {
            return Err(io::ErrorKind::AlreadyExists.into());
        }
        match self.rename(from, to) {
            Err(e) if e.kind() == io::ErrorKind::Other && exists() => Err(io::ErrorKind::AlreadyExists.into()),
            renamed => renamed,
        }
    }

    fn remove_file(&self, path: &Path) -> io::Result<()> {
        self.io(self.files.remove_file(remote(path)))
    }

    fn remove_dir(&self, path: &Path) -> io::Result<()> {
        self.io(self.files.remove_dir(remote(path)))
    }

    fn read_link(&self, path: &Path) -> io::Result<PathBuf> {
        Ok(PathBuf::from(OsString::from_vec(self.io(self.files.read_link(remote(path)))?.into_bytes())))
    }

    // No `symlink`: OpenSSH swaps the two paths of SSH_FXP_SYMLINK and other servers do not, so a
    // link could land at the path of its target, outside the copied tree.

    /// Times only as whole seconds since 1970 (SFTP v3), and atime is set to the mtime.
    fn set_times_and_mode(&self, path: &Path, modified: Option<SystemTime>, mode: Option<u32>) -> io::Result<()> {
        let mtime = modified.and_then(|t| t.duration_since(UNIX_EPOCH).ok()).and_then(|d| u32::try_from(d.as_secs()).ok());
        let attrs = FileAttributes { permissions: mode, atime: mtime, mtime, ..FileAttributes::empty() };
        self.io(self.files.set_metadata(remote(path), attrs))
    }

    fn stat(&self, path: &Path) -> Entry {
        match self.io(self.listing.lstat(remote(path))) {
            Ok(found) => to_entry(path.to_path_buf(), &found.attrs, || link_kind(self.target_type(path))),
            Err(e) => {
                let name = file_name(path);
                Entry {
                    path: path.to_path_buf(),
                    visibility: visibility(&name),
                    name,
                    kind: Kind::Other,
                    size: None,
                    modified: None,
                    error: Some(e.to_string()),
                    tags: vec![],
                }
            }
        }
    }
}

/// An open remote file with std `Read`/`Write`, one runtime call per chunk. `close` reports the
/// server's answer (needed after writing); a drop closes it without waiting.
pub struct RemoteFile {
    file: File,
    runtime: Arc<Runtime>,
}

impl RemoteFile {
    pub fn close(self) -> io::Result<()> {
        let Self { file, runtime } = self;
        finish(runtime.run(IO_TIMEOUT, file.close()))
    }
}

impl NewFile for RemoteFile {
    fn commit(self: Box<Self>) -> io::Result<()> {
        self.close()
    }
}

impl Read for RemoteFile {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        finish(self.runtime.run(IO_TIMEOUT, self.file.read(buf)))
    }
}

impl Write for RemoteFile {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        finish(self.runtime.run(IO_TIMEOUT, self.file.write(buf)))
    }

    fn flush(&mut self) -> io::Result<()> {
        finish(self.runtime.run(IO_TIMEOUT, self.file.flush()))
    }
}

/// The server's answer to "where am I": absolute and without `..`, or it is not used.
fn absolute_home(name: Vec<u8>) -> io::Result<PathBuf> {
    let home = PathBuf::from(OsString::from_vec(name));
    let plain = home.is_absolute() && !home.components().any(|part| part == std::path::Component::ParentDir);
    if plain { Ok(home) } else { Err(io::Error::other("the server named no plain absolute home folder")) }
}

fn finish<T>(result: Result<io::Result<T>, Stop>) -> io::Result<T> {
    result.map_err(|_| io::Error::from(io::ErrorKind::TimedOut))?
}

/// TCP connect and key exchange; answers the host key question on this thread.
fn open_ssh(
    runtime: &Runtime,
    target: &Target,
    known_hosts: &KnownHosts,
    verify: &mut dyn FnMut(&HostKeyInfo) -> bool,
    on_step: &mut dyn FnMut(ConnectStep),
    cancel: &CancelToken,
) -> Result<client::Handle<Handler>, SftpError> {
    enum Step {
        Done(Result<client::Handle<Handler>, russh::Error>),
        Asked(KeyQuestion),
    }
    let (questions, mut asked) = mpsc::channel(1);
    // shortcut: after a timeout or cancel, russh's detached session task lives on until the server
    // closes or the inactivity limit ends it (russh keeps its JoinHandle); aborting it needs an own
    // closable stream around the socket. Upgrade if unanswered connects ever pile up.
    let mut connecting = pin!(client::connect(Arc::new(ssh_config()), (target.host.as_str(), target.port), Handler { questions }));
    // `None` until the host key was judged: a session is only accepted after an `Ok` verdict.
    let mut verdict: Option<Result<(), SftpError>> = None;
    // The time `verify` waits for the user does not count against the connect timeout.
    let mut budget = CONNECT_TIMEOUT;
    loop {
        let started = Instant::now();
        let step = runtime.run_cancellable(
            budget,
            cancel,
            poll_fn(|cx| {
                if let Poll::Ready(done) = connecting.as_mut().poll(cx) {
                    return Poll::Ready(Step::Done(done));
                }
                match asked.poll_recv(cx) {
                    Poll::Ready(Some(question)) => Poll::Ready(Step::Asked(question)),
                    _ => Poll::Pending,
                }
            }),
        )?;
        budget = budget.saturating_sub(started.elapsed());
        match step {
            Step::Done(Ok(ssh)) => return verdict.unwrap_or(Err(SftpError::HostKeyRejected)).map(|()| ssh),
            Step::Done(Err(e)) => {
                return Err(match verdict {
                    Some(Err(refusal)) => refusal,
                    _ => connect_error(e),
                });
            }
            Step::Asked((key_blob, key_type, answer)) => {
                on_step(ConnectStep::CheckingKey);
                let judged = judge_host_key(target, known_hosts, key_blob, key_type, verify);
                let _ = answer.send(judged.is_ok());
                verdict = Some(judged);
            }
        }
    }
}

/// `Ok` for a known key or an unknown one `verify` accepts; a changed or revoked key is refused
/// whatever `verify` answers.
fn judge_host_key(
    target: &Target,
    known_hosts: &KnownHosts,
    key_blob: Vec<u8>,
    key_type: String,
    verify: &mut dyn FnMut(&HostKeyInfo) -> bool,
) -> Result<(), SftpError> {
    let (check, file) = known_hosts.check(&target.host, target.port, &key_blob).map_err(|(e, file)| {
        tracing::warn!("known_hosts file {} unreadable: {e}", file.display());
        SftpError::KnownHostsUnreadable(file.to_path_buf())
    })?;
    if check == HostKeyCheck::Match {
        return Ok(());
    }
    let info = HostKeyInfo {
        host: target.host.clone(),
        port: target.port,
        key_type,
        fingerprint: fingerprint_sha256(&key_blob),
        key_blob,
        check,
        known_hosts: file.to_path_buf(),
    };
    let confirmed = verify(&info);
    if confirmed && info.check == HostKeyCheck::Unknown { Ok(()) } else { Err(SftpError::HostKeyRejected) }
}

fn ssh_config() -> client::Config {
    let mut config = client::Config::default();
    config.inactivity_timeout = Some(INACTIVITY);
    config.keepalive_interval = Some(KEEPALIVE);
    config.nodelay = true;
    config.window_size = WINDOW_SIZE;
    config.maximum_packet_size = MAX_PACKET;
    config.preferred = Preferred {
        // curve25519 first, then the NIST curves that FIPS and hardened servers insist on.
        kex: Cow::Borrowed(&[
            kex::CURVE25519,
            kex::CURVE25519_PRE_RFC_8731,
            kex::ECDH_SHA2_NISTP256,
            kex::ECDH_SHA2_NISTP384,
            kex::ECDH_SHA2_NISTP521,
            kex::EXTENSION_SUPPORT_AS_CLIENT,
            kex::EXTENSION_OPENSSH_STRICT_KEX_AS_CLIENT,
        ]),
        // russh's list misses aes128-gcm, which some FIPS servers offer as their only AEAD.
        cipher: Cow::Borrowed(&[
            cipher::CHACHA20_POLY1305,
            cipher::AES_256_GCM,
            cipher::AES_128_GCM,
            cipher::AES_256_CTR,
            cipher::AES_192_CTR,
            cipher::AES_128_CTR,
        ]),
        ..Preferred::DEFAULT
    };
    config
}

fn connect_error(e: russh::Error) -> SftpError {
    tracing::debug!("ssh connect failed: {e}");
    match e {
        russh::Error::IO(_) => SftpError::Unreachable,
        _ => SftpError::Connection,
    }
}

fn session_error(e: impl fmt::Display) -> SftpError {
    tracing::debug!("ssh session failed: {e}");
    SftpError::Connection
}

async fn authenticate(ssh: &mut client::Handle<Handler>, user: &str, auth: Auth) -> Result<(), SftpError> {
    let result = match auth {
        // russh redacts and zeroizes its own copy of the password.
        Auth::Password(password) => ssh.authenticate_password(user, password.expose()).await.map_err(session_error)?,
        Auth::KeyFile { path, passphrase } => {
            let key = load_key(&path, passphrase.as_ref())?;
            let hash = ssh.best_supported_rsa_hash().await.map_err(session_error)?.flatten();
            ssh.authenticate_publickey(user, PrivateKeyWithHashAlg::new(Arc::new(key), hash)).await.map_err(session_error)?
        }
        Auth::Agent { identity_file } => return authenticate_with_agent(ssh, user, identity_file.as_deref()).await,
    };
    if result.success() { Ok(()) } else { Err(SftpError::AuthFailed) }
}

async fn authenticate_with_agent(ssh: &mut client::Handle<Handler>, user: &str, identity_file: Option<&Path>) -> Result<(), SftpError> {
    let socket = agent_socket().ok_or(SftpError::NoAgent)?;
    let mut agent = AgentClient::connect_uds(socket).await.map_err(|_| SftpError::NoAgent)?;
    let identities = agent.request_identities().await.map_err(|_| SftpError::NoAgent)?;
    let hash = ssh.best_supported_rsa_hash().await.map_err(session_error)?.flatten();
    let mut keys: Vec<PublicKey> = identities
        .into_iter()
        .filter_map(|identity| match identity {
            AgentIdentity::PublicKey { key, .. } => Some(key),
            // v1: plain keys only, no certificates.
            _ => None,
        })
        .collect();
    if let Some(wanted) = identity_file.and_then(public_key_of)
        && let Some(at) = keys.iter().position(|key| key.key_data() == wanted.key_data())
    {
        keys[..=at].rotate_right(1);
    }
    for key in keys {
        match ssh.authenticate_publickey_with(user, key, hash, &mut agent).await {
            Ok(result) if result.success() => return Ok(()),
            Ok(_) => {}
            // The server hung up, usually at MaxAuthTries: other credentials may still work on a new connection.
            Err(AgentAuthError::Send(_)) => return Err(SftpError::AuthFailed),
            Err(e) => return Err(session_error(e)),
        }
    }
    Err(SftpError::AuthFailed)
}

/// The public half of a private key file, from the `.pub` file beside it (as `ssh` does).
fn public_key_of(private: &Path) -> Option<PublicKey> {
    let mut path = private.as_os_str().to_owned();
    path.push(".pub");
    PublicKey::from_openssh(read_key_text(Path::new(&path)).ok()?.trim()).ok()
}

#[cfg(not(test))]
fn agent_socket() -> Option<PathBuf> {
    std::env::var_os("SSH_AUTH_SOCK").map(PathBuf::from)
}

#[cfg(test)]
thread_local! {
    /// Tests use their own agent, never the user's; the login runs on the calling thread.
    pub(super) static TEST_AGENT_SOCKET: std::cell::RefCell<Option<PathBuf>> = const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
fn agent_socket() -> Option<PathBuf> {
    TEST_AGENT_SOCKET.with_borrow(Clone::clone)
}

/// Reads the key into memory that is zeroized afterwards; the decoded key zeroizes itself.
fn load_key(path: &Path, passphrase: Option<&Secret>) -> Result<PrivateKey, SftpError> {
    let text = read_key_text(path)?;
    russh::keys::decode_secret_key(&text, passphrase.map(Secret::expose)).map_err(|e| match e {
        russh::keys::Error::KeyIsEncrypted => SftpError::PassphraseNeeded,
        russh::keys::Error::SshKey(russh::keys::ssh_key::Error::Crypto) => SftpError::WrongPassphrase,
        _ => SftpError::KeyFileUnreadable,
    })
}

/// A regular file of at most `MAX_KEY_BYTES`: a FIFO, a device or a huge file is refused unread.
fn read_key_text(path: &Path) -> Result<Zeroizing<String>, SftpError> {
    let file = crate::fs::open_regular(path).map_err(|_| SftpError::KeyFileUnreadable)?;
    // Room for everything up front: a growing buffer would leave unzeroized copies behind.
    let mut text = Zeroizing::new(String::with_capacity(MAX_KEY_BYTES as usize + 1));
    file.take(MAX_KEY_BYTES + 1).read_to_string(&mut text).map_err(|_| SftpError::KeyFileUnreadable)?;
    if text.len() as u64 > MAX_KEY_BYTES {
        return Err(SftpError::KeyFileUnreadable);
    }
    Ok(text)
}

async fn open_channels(ssh: &client::Handle<Handler>) -> Result<(FileSession, RawSftpSession), SftpError> {
    let files = FileSession::new_with_config(sftp_channel(ssh).await?, sftp_config()).await.map_err(session_error)?;
    let listing = RawSftpSession::new_with_config(sftp_channel(ssh).await?, sftp_config());
    listing.init().await.map_err(session_error)?;
    Ok((files, listing))
}

async fn sftp_channel(ssh: &client::Handle<Handler>) -> Result<ChannelStream<client::Msg>, SftpError> {
    let channel = ssh.channel_open_session().await.map_err(session_error)?;
    channel.request_subsystem(true, "sftp").await.map_err(session_error)?;
    Ok(channel.into_stream())
}

fn sftp_config() -> russh_sftp::client::Config {
    russh_sftp::client::Config {
        max_concurrent_reads: REQUESTS_IN_FLIGHT,
        max_concurrent_writes: REQUESTS_IN_FLIGHT,
        request_timeout_secs: IO_TIMEOUT.as_secs(),
        ..Default::default()
    }
}

fn remote(path: &Path) -> SftpString {
    SftpString::from(path.as_os_str().as_bytes())
}

/// Short texts; the server's own message is not shown.
fn io_error(e: ProtocolError) -> io::Error {
    match e {
        ProtocolError::Status(status) => match status.status_code {
            // Worded like a local missing folder ("No such file or directory"), not "entity not found".
            StatusCode::NoSuchFile => io::Error::from_raw_os_error(libc::ENOENT),
            StatusCode::PermissionDenied => io::ErrorKind::PermissionDenied.into(),
            StatusCode::Eof => io::ErrorKind::UnexpectedEof.into(),
            code => io::Error::other(code.to_string()),
        },
        ProtocolError::Timeout => io::ErrorKind::TimedOut.into(),
        other => {
            tracing::debug!("sftp request failed: {other}");
            io::Error::new(io::ErrorKind::NotConnected, CONNECTION_LOST)
        }
    }
}

/// A listing name that is one path component. Remote names are untrusted: `..`, `a/b`, an empty
/// name or a NUL would let `dir.join(name)` point elsewhere. Bytes stay as they are (not UTF-8
/// on every server).
fn listing_name(name: SftpString) -> Option<OsString> {
    let bytes = name.into_bytes();
    let unsafe_name = bytes.is_empty() || bytes == b"." || bytes == b".." || bytes.contains(&b'/') || bytes.contains(&0);
    (!unsafe_name).then(|| OsString::from_vec(bytes))
}

fn file_name(path: &Path) -> OsString {
    path.file_name().unwrap_or(path.as_os_str()).to_os_string()
}

fn visibility(name: &OsString) -> Visibility {
    if name.as_bytes().first() == Some(&b'.') { Visibility::Hidden } else { Visibility::Normal }
}

/// A symlink whose target kind is not known (yet): shown as a link to a file, not as broken.
const UNRESOLVED_LINK: Kind = Kind::Symlink { to_dir: false, broken: false };

/// A symlink's kind from its followed type; `None` when the target is missing or unreadable.
fn link_kind(target: Option<FileType>) -> Kind {
    match target {
        Some(target) => Kind::Symlink { to_dir: target.is_dir(), broken: false },
        None => Kind::Symlink { to_dir: false, broken: true },
    }
}

/// `link` is asked only for a symlink.
fn to_entry(path: PathBuf, attrs: &FileAttributes, link: impl FnOnce() -> Kind) -> Entry {
    let kind = match attrs.file_type() {
        FileType::Dir => Kind::Dir,
        FileType::File => Kind::File,
        FileType::Symlink => link(),
        FileType::Other => Kind::Other,
    };
    let name = file_name(&path);
    Entry {
        size: if kind == Kind::Dir { None } else { attrs.size },
        modified: attrs.modified().ok(),
        visibility: visibility(&name),
        error: None,
        tags: vec![],
        kind,
        name,
        path,
    }
}

#[cfg(test)]
mod tests {
    use super::super::hostkeys::HostKeys;
    use super::super::testserver::{Agent, HANGING_LINKS, PasswordServer, Sshd, keygen};
    use super::*;
    use base64::Engine as _;
    use base64::engine::general_purpose::STANDARD;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Mutex, Once, PoisonError};
    use std::time::UNIX_EPOCH;

    fn key_file(fx: &Sshd, name: &str, passphrase: Option<&str>) -> Auth {
        Auth::KeyFile { path: fx.key(name), passphrase: passphrase.map(|p| Secret::from(p.to_owned())) }
    }

    fn password(secret: &str) -> Auth {
        Auth::Password(Secret::from(secret.to_owned()))
    }

    /// Connects where the host is already known, so `verify` must not be asked.
    fn connect(target: &Target, auth: Auth, known_hosts: &KnownHosts) -> Result<SftpSession, SftpError> {
        SftpSession::connect(
            target,
            auth,
            known_hosts,
            &mut |info| panic!("verify asked for a known host: {info:?}"),
            &mut |_| {},
            &CancelToken::new(),
        )
    }

    fn logged_in(fx: &Sshd) -> SftpSession {
        let known_hosts = fx.known_hosts();
        known_hosts.user.trust("127.0.0.1", fx.port, &fx.host_key).unwrap();
        connect(&fx.target(), key_file(fx, "client_ed25519", None), &known_hosts).unwrap()
    }

    fn list_all(session: &SftpSession, dir: &Path) -> Vec<Entry> {
        let mut all = vec![];
        session
            .list_dir(dir, &CancelToken::new(), &mut |batch| {
                all.extend(batch);
                true
            })
            .unwrap();
        all
    }

    #[test]
    fn listing_attributes_map_to_entries() {
        let attrs = |permissions: u32, size: u64| FileAttributes {
            size: Some(size),
            permissions: Some(permissions),
            mtime: Some(1_700_000_000),
            ..FileAttributes::empty()
        };
        let entry =
            |path: &str, attrs: &FileAttributes, target: Option<FileType>| to_entry(PathBuf::from(path), attrs, || link_kind(target));
        let file = to_entry(PathBuf::from("/r/a.txt"), &attrs(0o100_644, 12), || unreachable!("only symlinks are followed"));
        assert_eq!((file.name.to_str(), file.kind, file.size, file.visibility), (Some("a.txt"), Kind::File, Some(12), Visibility::Normal));
        assert_eq!(file.modified, Some(UNIX_EPOCH + Duration::from_secs(1_700_000_000)));
        let dir = entry("/r/.config", &attrs(0o040_755, 4096), None);
        assert_eq!((dir.kind, dir.size, dir.visibility), (Kind::Dir, None, Visibility::Hidden));
        assert_eq!(entry("/r/link", &attrs(0o120_777, 7), Some(FileType::Dir)).kind, Kind::Symlink { to_dir: true, broken: false });
        assert_eq!(entry("/r/gone", &attrs(0o120_777, 7), None).kind, Kind::Symlink { to_dir: false, broken: true });
        assert_eq!(entry("/r/fifo", &attrs(0o010_644, 0), None).kind, Kind::Other);
        let bare = entry("/r/bare", &FileAttributes::empty(), None);
        assert_eq!((bare.kind, bare.size, bare.modified), (Kind::Other, None, None), "a server may send no attributes");
    }

    #[test]
    fn listing_names_that_would_leave_the_folder_are_dropped() {
        for bad in [&b""[..], b".", b"..", b"a/b", b"../etc", b"a\0b"] {
            assert_eq!(listing_name(SftpString::from(bad)), None, "{bad:?}");
        }
        assert_eq!(listing_name(SftpString::from(&b"caf\xe9"[..])), Some(OsString::from_vec(b"caf\xe9".to_vec())), "bytes kept");
        assert_eq!(listing_name(SftpString::from(".profile")), Some(".profile".into()));
    }

    #[test]
    fn key_login_trusts_an_unknown_host_once_and_reports_passphrase_errors() {
        let Some(fx) = Sshd::start_or_skip() else { return };
        let known_hosts = fx.known_hosts();
        let (mut asked, mut steps) = (vec![], vec![]);
        let first = SftpSession::connect(
            &fx.target(),
            key_file(&fx, "client_ed25519", None),
            &known_hosts,
            &mut |info| {
                asked.push(info.clone());
                // What the UI does on "Trust and connect".
                known_hosts.user.trust(&info.host, info.port, &info.key_blob).is_ok()
            },
            &mut |step| steps.push(step),
            &CancelToken::new(),
        );
        assert!(first.is_ok(), "{:?}", first.err());
        assert_eq!(steps, [ConnectStep::CheckingKey, ConnectStep::SigningIn, ConnectStep::Opening]);
        assert_eq!(asked.len(), 1);
        assert_eq!((&asked[0].check, asked[0].key_type.as_str()), (&HostKeyCheck::Unknown, "ssh-ed25519"));
        assert_eq!(asked[0].fingerprint, fingerprint_sha256(&fx.host_key));

        assert!(connect(&fx.target(), key_file(&fx, "client_ed25519", None), &known_hosts).is_ok(), "trusted now");
        assert_eq!(connect(&fx.target(), key_file(&fx, "client_enc", Some("wrong")), &known_hosts).err(), Some(SftpError::WrongPassphrase));
        assert_eq!(connect(&fx.target(), key_file(&fx, "client_enc", None), &known_hosts).err(), Some(SftpError::PassphraseNeeded));
        assert!(connect(&fx.target(), key_file(&fx, "client_enc", Some("pass phrase")), &known_hosts).is_ok());
        assert_eq!(
            connect(&fx.target(), key_file(&fx, "host_ed25519", None), &known_hosts).err(),
            Some(SftpError::AuthFailed),
            "not authorized"
        );
    }

    #[test]
    fn agent_login_uses_its_own_agent() {
        let Some(fx) = Sshd::start_or_skip() else { return };
        let agent = match Agent::start_with(&[fx.key("client_ed25519")]) {
            Ok(agent) => agent,
            Err(reason) => return println!("skipped, ssh-agent: {reason}"),
        };
        let known_hosts = fx.known_hosts();
        known_hosts.user.trust("127.0.0.1", fx.port, &fx.host_key).unwrap();
        let agent_auth = || Auth::Agent { identity_file: None };
        assert_eq!(connect(&fx.target(), agent_auth(), &known_hosts).err(), Some(SftpError::NoAgent), "no socket, no agent");
        TEST_AGENT_SOCKET.set(Some(agent.socket.clone()));
        let session = connect(&fx.target(), agent_auth(), &known_hosts);
        TEST_AGENT_SOCKET.set(None);
        assert!(session.is_ok(), "{:?}", session.err());
    }

    #[test]
    fn an_agent_with_many_keys_fails_as_auth_not_connection_and_offers_the_config_key_first() {
        let Some(fx) = Sshd::start_or_skip_with("MaxAuthTries 2\n") else { return };
        // OpenSSH 10 lets 6 key queries pass free (PubkeyAuthOptions max-pk-ok:6) before MaxAuthTries counts.
        let mut keys: Vec<PathBuf> = (0..10).map(|i| fx.key(&format!("wrong{i}"))).collect();
        for key in &keys {
            keygen(key, "").unwrap();
        }
        keys.push(fx.key("client_ed25519"));
        let agent = match Agent::start_with(&keys) {
            Ok(agent) => agent,
            Err(reason) => return println!("skipped, ssh-agent: {reason}"),
        };
        let known_hosts = fx.known_hosts();
        known_hosts.user.trust("127.0.0.1", fx.port, &fx.host_key).unwrap();
        TEST_AGENT_SOCKET.set(Some(agent.socket.clone()));
        let in_order = connect(&fx.target(), Auth::Agent { identity_file: None }, &known_hosts);
        let config_key_first = connect(&fx.target(), Auth::Agent { identity_file: Some(fx.key("client_ed25519")) }, &known_hosts);
        TEST_AGENT_SOCKET.set(None);
        assert_eq!(in_order.err(), Some(SftpError::AuthFailed), "the server hangs up at MaxAuthTries before the right key");
        assert!(config_key_first.is_ok(), "{:?}", config_key_first.err());
    }

    #[test]
    fn key_files_that_are_no_regular_small_files_are_refused_unread() {
        let dir = tempfile::tempdir().unwrap();
        let fifo = dir.path().join("fifo");
        let c_path = std::ffi::CString::new(fifo.as_os_str().as_bytes()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(c_path.as_ptr(), 0o600) }, 0, "mkfifo failed");
        for special in [Path::new("/dev/zero"), &fifo, dir.path()] {
            assert_eq!(load_key(special, None).err(), Some(SftpError::KeyFileUnreadable), "{special:?}");
        }

        let key = PrivateKey::from(russh::keys::ssh_key::private::Ed25519Keypair::from_seed(&[3; 32]));
        let text = key.to_openssh(russh::keys::ssh_key::LineEnding::LF).unwrap();
        let padded = |len: usize| format!("{}{}", *text, "\n".repeat(len - text.len()));
        let path = dir.path().join("id");
        std::fs::write(&path, padded(MAX_KEY_BYTES as usize)).unwrap();
        assert!(load_key(&path, None).is_ok(), "a key file up to the limit loads");
        std::fs::write(&path, padded(MAX_KEY_BYTES as usize + 1)).unwrap();
        assert_eq!(load_key(&path, None).err(), Some(SftpError::KeyFileUnreadable), "one byte more is no key");
    }

    #[test]
    fn a_home_folder_must_be_absolute_and_without_parent_parts() {
        assert_eq!(absolute_home(b"/home/me".to_vec()).unwrap(), PathBuf::from("/home/me"));
        for bad in [&b"home/me"[..], b"", b"/home/../etc", b"/.."] {
            assert!(absolute_home(bad.to_vec()).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn lists_10000_files_in_batches_and_stops_at_a_cancel() {
        let Some(fx) = Sshd::start_or_skip() else { return };
        let dir = fx.dir.path().join("many");
        std::fs::create_dir(&dir).unwrap();
        for i in 0..10_000 {
            std::fs::write(dir.join(format!("f{i:05}")), b"").unwrap();
        }
        let session = logged_in(&fx);
        let mut sizes = vec![];
        session
            .list_dir(&dir, &CancelToken::new(), &mut |batch| {
                sizes.push(batch.len());
                true
            })
            .unwrap();
        assert_eq!(sizes.iter().sum::<usize>(), 10_000);
        assert!(sizes.len() > 1 && sizes.iter().all(|&n| n <= BATCH), "{sizes:?}");

        let cancel = CancelToken::new();
        let mut seen = 0;
        session
            .list_dir(&dir, &cancel, &mut |batch| {
                seen += batch.len();
                cancel.cancel();
                true
            })
            .unwrap();
        assert_eq!(seen, BATCH, "nothing after the cancel");
        assert_eq!(list_all(&session, &dir).len(), 10_000, "the handle was closed and the channel still works");
    }

    #[test]
    fn writes_reads_and_changes_files() {
        let Some(fx) = Sshd::start_or_skip() else { return };
        let root = fx.dir.path().join("files");
        std::fs::create_dir(&root).unwrap();
        let session = logged_in(&fx);
        // More than one receive window: the download only finishes when read data opens it again.
        let data: Vec<u8> = (0..WINDOW_SIZE + 1_000_000).map(|i| (i % 251) as u8).collect();
        let mut out = session.open_write(&root.join("a.bin")).unwrap();
        let mode = |p: &Path| std::os::unix::fs::PermissionsExt::mode(&std::fs::metadata(p).unwrap().permissions()) & 0o777;
        assert_eq!(mode(&root.join("a.bin")), 0o600, "a new file starts private");
        out.write_all(&data).unwrap();
        out.close().unwrap();
        assert_eq!(
            session.open_write(&root.join("a.bin")).err().map(|e| e.kind()),
            Some(io::ErrorKind::AlreadyExists),
            "an existing file is never overwritten"
        );
        // A download given up half-way must not keep a part of the window. Reads are pipelined only after the
        // first chunk (about 255 KiB), so read past it to have some in flight.
        session.open_read(&root.join("a.bin")).unwrap().read_exact(&mut vec![0; 1_000_000]).unwrap();
        let mut back = vec![];
        session.open_read(&root.join("a.bin")).unwrap().read_to_end(&mut back).unwrap();
        assert!(back == data, "read {} bytes", back.len());
        let stat = session.stat(&root.join("a.bin"));
        assert_eq!((stat.kind, stat.size), (Kind::File, Some(data.len() as u64)));
        assert_eq!(session.open_read(&root.join("missing")).err().map(|e| e.kind()), Some(io::ErrorKind::NotFound));
        assert!(session.stat(&root.join("missing")).error.is_some());
        let missing_dir = session.list_dir(&root.join("missing"), &CancelToken::new(), &mut |_| true);
        assert_eq!(missing_dir.err().map(|e| e.kind()), Some(io::ErrorKind::NotFound));

        session.create_dir(&root.join("sub")).unwrap();
        assert_eq!(mode(&root.join("sub")), 0o700, "a new folder starts private");
        session.rename(&root.join("a.bin"), &root.join("sub/b.bin")).unwrap();
        std::os::unix::fs::symlink(root.join("sub"), root.join("link")).unwrap();
        std::os::unix::fs::symlink(root.join("gone"), root.join("broken")).unwrap();
        let mut kinds: Vec<_> = list_all(&session, &root).into_iter().map(|e| (e.display_name(), e.kind)).collect();
        kinds.sort_by(|a, b| a.0.cmp(&b.0));
        assert_eq!(
            kinds,
            [
                ("broken".to_owned(), Kind::Symlink { to_dir: false, broken: true }),
                ("link".to_owned(), Kind::Symlink { to_dir: true, broken: false }),
                ("sub".to_owned(), Kind::Dir),
            ]
        );
        session.remove_file(&root.join("sub/b.bin")).unwrap();
        session.remove_dir(&root.join("sub")).unwrap();
        assert!(!root.join("sub").exists());
    }

    #[test]
    fn three_hundred_links_to_folders_all_resolve_over_several_rounds() {
        let Some(fx) = Sshd::start_or_skip() else { return };
        let root = fx.dir.path().join("links");
        std::fs::create_dir_all(root.join("target")).unwrap();
        for i in 0..300 {
            std::os::unix::fs::symlink(root.join("target"), root.join(format!("l{i:03}"))).unwrap();
        }
        let session = logged_in(&fx);
        assert!(session.home_dir(&CancelToken::new()).unwrap().is_absolute());
        let links: Vec<_> = list_all(&session, &root).into_iter().filter(|e| e.display_name() != "target").map(|e| e.kind).collect();
        assert_eq!(links.len(), 300);
        assert!(links.iter().all(|&kind| kind == Kind::Symlink { to_dir: true, broken: false }), "{links:?}");
    }

    #[test]
    fn a_changed_host_key_is_shown_to_verify_and_refused_before_any_login() {
        let server = PasswordServer::start("never-sent");
        let dir = tempfile::tempdir().unwrap();
        let other_key = PrivateKey::from(russh::keys::ssh_key::private::Ed25519Keypair::from_seed(&[9; 32]));
        let known_hosts = server.known_hosts(dir.path(), &other_key.public_key().to_bytes().unwrap());
        let (mut seen, mut steps) = (vec![], vec![]);
        let result = SftpSession::connect(
            &server.target(),
            password("never-sent"),
            &known_hosts,
            &mut |info| {
                seen.push(info.check.clone());
                true // even a "yes" never accepts a changed key
            },
            &mut |step| steps.push(step),
            &CancelToken::new(),
        );
        assert_eq!(result.err(), Some(SftpError::HostKeyRejected));
        assert_eq!(steps, [ConnectStep::CheckingKey], "never reports signing in");
        assert!(matches!(seen.as_slice(), [HostKeyCheck::Changed { line: 1, .. }]), "{seen:?}");
        assert_eq!(server.attempts.load(Ordering::SeqCst), 0, "no credential was sent");

        let unknown = KnownHosts { user: HostKeys::at(dir.path().join("empty")), global: None };
        let result =
            SftpSession::connect(&server.target(), password("never-sent"), &unknown, &mut |_| false, &mut |_| {}, &CancelToken::new());
        assert_eq!(result.err(), Some(SftpError::HostKeyRejected));
        assert_eq!(server.attempts.load(Ordering::SeqCst), 0);

        let revoked_file = dir.path().join("revoked");
        let line = format!("@revoked [127.0.0.1]:{} ssh-ed25519 {}\n", server.port, STANDARD.encode(&server.host_key));
        std::fs::write(&revoked_file, line).unwrap();
        let revoked = KnownHosts { user: HostKeys::at(revoked_file), global: None };
        let mut seen = vec![];
        let result = SftpSession::connect(
            &server.target(),
            password("never-sent"),
            &revoked,
            &mut |info| {
                seen.push(info.check.clone());
                true
            },
            &mut |_| {},
            &CancelToken::new(),
        );
        assert_eq!(result.err(), Some(SftpError::HostKeyRejected));
        assert_eq!(seen, [HostKeyCheck::Revoked], "verify sees why, its yes does not count");
        assert_eq!(server.attempts.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn connects_to_servers_that_offer_only_aes_and_nist_curves() {
        for (kex, cipher) in [
            (kex::ECDH_SHA2_NISTP256, cipher::AES_256_GCM),
            (kex::ECDH_SHA2_NISTP384, cipher::AES_192_CTR),
            (kex::ECDH_SHA2_NISTP384, cipher::AES_128_GCM),
            (kex::ECDH_SHA2_NISTP521, cipher::AES_128_CTR),
        ] {
            let preferred = Preferred {
                kex: Cow::Owned(vec![kex, kex::EXTENSION_OPENSSH_STRICT_KEX_AS_SERVER]),
                cipher: Cow::Owned(vec![cipher]),
                ..Preferred::DEFAULT
            };
            let server = PasswordServer::start_with("pw", preferred);
            let dir = tempfile::tempdir().unwrap();
            let known_hosts = server.known_hosts(dir.path(), &server.host_key);
            let session = connect(&server.target(), password("pw"), &known_hosts);
            assert!(session.is_ok(), "{kex:?} + {cipher:?}: {:?}", session.err());
        }
    }

    #[test]
    fn a_cancel_ends_a_connect_to_a_silent_server_quickly() {
        // The kernel accepts the connection; nobody ever sends an SSH banner.
        let silent = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let target = Target { host: "127.0.0.1".into(), port: silent.local_addr().unwrap().port(), user: "nobody".into() };
        let dir = tempfile::tempdir().unwrap();
        let known_hosts = KnownHosts { user: HostKeys::at(dir.path().join("known_hosts")), global: None };
        let cancel = cancel_after(Duration::from_millis(50));
        let started = Instant::now();
        let result = SftpSession::connect(&target, password("unused"), &known_hosts, &mut |_| true, &mut |_| {}, &cancel);
        assert_eq!(result.err(), Some(SftpError::Cancelled));
        assert!(started.elapsed() < Duration::from_secs(2), "took {:?}", started.elapsed());
    }

    #[test]
    fn a_cancel_ends_a_listing_while_the_server_holds_back_symlink_targets() {
        let server = PasswordServer::start("pw");
        let dir = tempfile::tempdir().unwrap();
        let known_hosts = server.known_hosts(dir.path(), &server.host_key);
        let session = connect(&server.target(), password("pw"), &known_hosts).unwrap();
        let cancel = cancel_after(Duration::from_millis(50));
        let started = Instant::now();
        let mut delivered = 0;
        let listed = session.list_dir(Path::new("/links"), &cancel, &mut |batch| {
            delivered += batch.len();
            true
        });
        assert!(listed.is_ok(), "{listed:?}");
        // One stat at a time with 30 s each would take HANGING_LINKS * 30 s.
        assert!(started.elapsed() < Duration::from_secs(2), "{HANGING_LINKS} links took {:?}", started.elapsed());
        assert_eq!(delivered, 0, "nothing after the cancel");
    }

    fn cancel_after(delay: Duration) -> CancelToken {
        let cancel = CancelToken::new();
        let canceller = cancel.clone();
        std::thread::spawn(move || {
            std::thread::sleep(delay);
            canceller.cancel();
        });
        cancel
    }

    #[test]
    fn a_wrong_password_fails_once_and_the_right_one_logs_in() {
        let server = PasswordServer::start("right-password");
        let dir = tempfile::tempdir().unwrap();
        let known_hosts = server.known_hosts(dir.path(), &server.host_key);
        assert_eq!(connect(&server.target(), password("wrong-password"), &known_hosts).err(), Some(SftpError::AuthFailed));
        assert_eq!(server.attempts.load(Ordering::SeqCst), 1, "one attempt, no retry loop");
        assert!(connect(&server.target(), password("right-password"), &known_hosts).is_ok());
    }

    static CAPTURING: AtomicBool = AtomicBool::new(false);
    static CAPTURED: Mutex<Vec<u8>> = Mutex::new(Vec::new());

    struct Captured;

    impl Write for Captured {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            CAPTURED.lock().unwrap_or_else(PoisonError::into_inner).extend_from_slice(buf);
            Ok(buf.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    /// All `tracing` and `log` output (russh logs through `log`) at every level while `run` runs.
    fn capture_logs(run: impl FnOnce()) -> String {
        static INSTALL: Once = Once::new();
        INSTALL.call_once(|| {
            use tracing_subscriber::layer::SubscriberExt as _;
            use tracing_subscriber::util::SubscriberInitExt as _;
            use tracing_subscriber::{Layer as _, filter, fmt};
            let layer =
                fmt::layer().with_ansi(false).with_writer(|| Captured).with_filter(filter::filter_fn(|_| CAPTURING.load(Ordering::SeqCst)));
            tracing_subscriber::registry().with(layer).try_init().expect("the only global subscriber in this test binary");
        });
        CAPTURING.store(true, Ordering::SeqCst);
        run();
        CAPTURING.store(false, Ordering::SeqCst);
        String::from_utf8_lossy(&std::mem::take(&mut *CAPTURED.lock().unwrap_or_else(PoisonError::into_inner))).into_owned()
    }

    #[test]
    fn no_secret_reaches_the_logs_during_a_password_login() {
        const SECRET: &str = "pw-7f3a9c-not-in-logs";
        let server = PasswordServer::start(SECRET);
        let dir = tempfile::tempdir().unwrap();
        let known_hosts = server.known_hosts(dir.path(), &server.host_key);
        let auth = password(SECRET);
        assert!(!format!("{auth:?}").contains(SECRET));
        let logs = capture_logs(|| {
            assert!(connect(&server.target(), auth, &known_hosts).is_ok());
            assert!(connect(&server.target(), password(&format!("{SECRET}-wrong")), &known_hosts).is_err());
        });
        assert!(logs.contains("russh"), "the capture sees russh's log lines: {logs}");
        let as_bytes = format!("{:?}", SECRET.as_bytes());
        assert!(!logs.contains(SECRET) && !logs.contains(as_bytes.trim_matches(['[', ']'])), "secret in the logs");
    }
}
