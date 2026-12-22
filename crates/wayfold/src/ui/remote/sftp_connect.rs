//! SFTP connect flow (NW-96, T-361) for an `sftp://` address from Connect to Server or the sidebar.
//! The host is resolved through `~/.ssh/config` (explicit address parts win), the host key is
//! checked before any credential is sent (unknown: the user decides; changed or revoked: a stop
//! sheet), then the SSH agent is tried without asking, then a remembered key file or secret,
//! then the credentials sheet. On success the session is registered as a virtual file system and a tab
//! opens on it. Config, network and Keychain calls run on workers; closing the sheet cancels.
//!
//! The look (Kreta's design, 11b-sftp-sheets-design.md) lives in the render helpers at the end of
//! the file; the flow above them only sets `Stage`.

use crate::ui::browser::icon;
use crate::ui::fileops::transfers::CountingBar;
use crate::ui::fileops::{Segment, segmented};
use crate::ui::remote::Known;
use crate::ui::remote::connect::{ServerStore, record_connect, update_servers};
use crate::ui::shell::dialog_chrome::{self, as_primary, field, footer};
use crate::ui::shell::theme::palette;
use crate::ui::shell::workspace::{CancelGuard, Workspace};
use crate::ui::tools::archive::OwnDialog;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputContentType, InputState};
use gpui_kit::component::text::TextView;
use gpui_kit::component::{Sizable as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{RecvTimeoutError, SyncSender, sync_channel};
use std::time::Duration;
use wayfold_core::fs::{FileSystem, register_remote, virtual_path};
use wayfold_core::platform::keychain::{self, Secret};
use wayfold_core::platform::{open_panel, reveal_in_finder};
use wayfold_core::pool::{self, CancelToken};
use wayfold_core::sftp::address::{self, DEFAULT_PORT, SftpAddress, bracketed};
use wayfold_core::sftp::client::{Auth, ConnectStep, HostKeyInfo, SftpError, SftpSession, Target};
use wayfold_core::sftp::hostkeys::{HostKeyCheck, KnownHosts};
use wayfold_core::sftp::sshconfig::{self, Resolved, Unsupported};

pub(crate) const JUMP_HOST: &str = "Needs a jump host, not supported yet";
const READING_CONFIG: &str = "Reading ~/.ssh/config…";
/// How often a worker waiting for the host key answer checks for a cancel.
const ANSWER_POLL: Duration = Duration::from_millis(100);
/// Connecting shows a progress bar (and the config step) only after this, so a fast LAN does not flash.
pub(crate) const SLOW: Duration = Duration::from_millis(300);
const COPIED_FOR: Duration = Duration::from_millis(1500);
/// Typed sign-ins that failed in a row before the sheet adds a hint about the server.
const HINT_AFTER_FAILURES: u32 = 3;

/// Opens a logged-in session. The UI tests put a fake behind it (`ConnectorSeam`): no network.
pub(crate) trait Connector: Send + Sync {
    /// `folder`: the remote folder of the address; `None` asks the server for its start folder.
    // The arguments of `SftpSession::connect` plus `folder`: a struct would only repackage them for the seam.
    #[allow(clippy::too_many_arguments)]
    fn connect(
        &self,
        target: &Target,
        auth: Auth,
        folder: Option<&Path>,
        known_hosts: &KnownHosts,
        verify: &mut dyn FnMut(&HostKeyInfo) -> bool,
        step: &mut dyn FnMut(ConnectStep),
        cancel: &CancelToken,
    ) -> Result<Connected, SftpError>;
}

pub(crate) struct Connected {
    pub fs: Arc<dyn FileSystem>,
    /// Where the tab opens.
    pub folder: PathBuf,
    /// The server's start folder for the user (the error row's "Go to home folder").
    pub home: PathBuf,
}

struct SessionConnector;

impl Connector for SessionConnector {
    fn connect(
        &self,
        target: &Target,
        auth: Auth,
        folder: Option<&Path>,
        known_hosts: &KnownHosts,
        verify: &mut dyn FnMut(&HostKeyInfo) -> bool,
        step: &mut dyn FnMut(ConnectStep),
        cancel: &CancelToken,
    ) -> Result<Connected, SftpError> {
        let session = SftpSession::connect(target, auth, known_hosts, verify, step, cancel)?;
        let home = session.home_dir(cancel).unwrap_or_else(|e| {
            tracing::debug!("sftp home folder unknown, using /: {e}");
            PathBuf::from("/")
        });
        let folder = folder.map_or_else(|| home.clone(), Path::to_path_buf);
        Ok(Connected { fs: Arc::new(session), folder, home })
    }
}

/// Test seam: the connector the flow uses instead of the real one.
#[cfg(test)]
pub(crate) struct ConnectorSeam(pub Arc<dyn Connector>);

#[cfg(test)]
impl Global for ConnectorSeam {}

fn connector(_cx: &App) -> Arc<dyn Connector> {
    #[cfg(test)]
    if let Some(seam) = _cx.try_global::<ConnectorSeam>() {
        return seam.0.clone();
    }
    Arc::new(SessionConnector)
}

/// Why WayFold cannot connect (a headline and what to do), and whether trying again can help.
pub(crate) struct Failure {
    pub headline: String,
    pub explanation: String,
    pub retry: bool,
    /// A limit of WayFold, not the user's mistake nor an attack: a warning, with `ssh` as the way out.
    pub jump_host: bool,
}

impl Failure {
    fn new(headline: impl Into<String>, explanation: impl Into<String>, retry: bool) -> Self {
        Self { headline: headline.into(), explanation: explanation.into(), retry, jump_host: false }
    }

    /// A connect error that is not about credentials.
    fn of(e: &SftpError, target: &Target) -> Self {
        let explanation = match e {
            SftpError::Unreachable => format!(
                "WayFold could not reach {}:{}. Check the address and your network, or that the server is switched on.",
                bracketed(&target.host),
                target.port
            ),
            SftpError::TimedOut => "It may be busy or blocked by a firewall. Try again in a moment.".into(),
            SftpError::Connection => "The connection was closed unexpectedly. Try again.".into(),
            SftpError::KnownHostsUnreadable(file) => {
                return Self::new("Could not read known_hosts", format!("Check the permissions of {}.", file.display()), true);
            }
            _ => "Try again.".into(),
        };
        Self::new(e.to_string(), explanation, true)
    }
}

/// The address after `~/.ssh/config`: explicit parts win over the config.
#[derive(Clone)]
struct Plan {
    /// The host as typed, kept in the recent list so a reconnect resolves the alias again.
    typed_host: String,
    typed_port: Option<u16>,
    /// `~/.ssh/config` has a say for this host: the recent list then keeps only what was typed.
    from_config: bool,
    user_from_config: bool,
    /// `host` is the resolved `HostName`; `user` is empty until the user named one.
    target: Target,
    identity_file: Option<PathBuf>,
    /// The key file the user asked to remember for this connection.
    saved_key: Option<PathBuf>,
    folder: Option<PathBuf>,
}

impl Plan {
    fn new(address: &SftpAddress, resolved: Resolved) -> Result<Self, Failure> {
        if resolved.unsupported == Some(Unsupported::JumpHost) {
            let why = format!(
                "{} goes through another server (ProxyJump or ProxyCommand in ~/.ssh/config). WayFold connects directly only. \
                 Open it in Terminal with this command instead:",
                address.host
            );
            return Err(Failure { jump_host: true, ..Failure::new(JUMP_HOST, why, false) });
        }
        if !address::valid_host(&resolved.host_name) {
            let headline = format!("~/.ssh/config names a host for {} that WayFold cannot use", address.host);
            return Err(Failure::new(headline, "Check its HostName line in ~/.ssh/config.", true));
        }
        let from_config =
            resolved.host_name != address.host || resolved.user.is_some() || resolved.port.is_some() || resolved.identity_file.is_some();
        let config_user = resolved.user.filter(|user| address.user.is_none() && address::valid_user(user));
        let user_from_config = config_user.is_some();
        let user = address.user.clone().or(config_user).unwrap_or_default();
        let port = address.port.or(resolved.port).unwrap_or(DEFAULT_PORT);
        Ok(Self {
            typed_host: address.host.clone(),
            typed_port: address.port,
            from_config,
            user_from_config,
            target: Target { host: resolved.host_name, port, user },
            identity_file: resolved.identity_file,
            saved_key: None,
            folder: address.path.clone(),
        })
    }

    fn id(&self) -> String {
        address::connection_id(&self.target.user, &self.target.host, self.target.port)
    }

    /// A plain host keeps the user and port it was reached with; an alias keeps what was typed,
    /// so a later `~/.ssh/config` change still applies to it.
    fn recorded(&self) -> String {
        if !self.from_config {
            return address::recorded_address(Some(&self.target.user), &self.typed_host, Some(self.target.port));
        }
        let user = (!self.user_from_config).then_some(self.target.user.as_str());
        address::recorded_address(user, &self.typed_host, self.typed_port)
    }
}

/// What one worker run tries.
enum Login {
    /// The agent, then the remembered key file, then a remembered password, then the remembered
    /// passphrase of the config's key.
    Auto,
    Typed(Typed),
}

/// What the user entered on the credentials sheet.
enum Typed {
    Password {
        password: Secret,
        remember: bool,
    },
    /// `passphrase: None` uses a remembered one, if any.
    Key {
        path: PathBuf,
        passphrase: Option<Secret>,
        remember: bool,
    },
}

enum Event {
    /// The text of the step the connect is at.
    Step(SharedString),
    /// `answer` takes the verdict on an unknown key; a changed or revoked one has none (refused).
    HostKey(HostKeyInfo, Option<SyncSender<bool>>),
    Done(Outcome),
}

enum Outcome {
    /// `note`: what the user should know about the Keychain. `remember`: a typed login to remember
    /// from now on, by key file (`Some`) or by password (`None`, which forgets an earlier key file).
    Connected {
        connected: Connected,
        note: Option<String>,
        remember: Option<Option<PathBuf>>,
    },
    /// New credentials are needed; `error` says why the last ones failed (`NoAgent` or none after
    /// the agent). `typed`: the login used what the user typed, not remembered secrets.
    /// `key`: the last login used a key file. `stale`: Keychain accounts whose remembered secret was refused.
    Credentials {
        error: Option<SftpError>,
        typed: bool,
        key: bool,
        stale: Vec<String>,
    },
    Failed(Failure),
}

/// The Keychain account of a key passphrase: it belongs to the key, not to a server.
fn key_account(path: &Path) -> String {
    format!("key:{}", path.display())
}

/// Worker side: the logins `login` stands for, until one works or an error is not about credentials.
/// Every login opens its own connection, so one the server closed (MaxAuthTries) does not block
/// the next; the host key is trusted by then and not asked again.
fn run_login(
    connector: &dyn Connector,
    plan: &Plan,
    login: Login,
    mut stale: Vec<String>,
    events: &async_channel::Sender<Event>,
    cancel: &CancelToken,
) -> Outcome {
    let Some(known_hosts) = KnownHosts::standard() else {
        return Outcome::Failed(Failure::new("Your home folder was not found", "WayFold needs it to read ~/.ssh.", false));
    };
    let typed = matches!(login, Login::Typed(_));
    let remember = match &login {
        Login::Typed(Typed::Key { path, remember: true, .. }) => Some(Some(path.clone())),
        Login::Typed(Typed::Password { remember: true, .. }) => Some(None),
        Login::Typed(_) | Login::Auto => None,
    };
    let mut trust_failed = None;
    let mut used_key = false;
    let report = |text: String| {
        let _ = events.send_blocking(Event::Step(text.into()));
    };
    let result = {
        let mut verify = |info: &HostKeyInfo| ask_host_key(info, &known_hosts, events, cancel, &mut trust_failed);
        let mut connect = |auth: Auth| {
            let agent = matches!(auth, Auth::Agent { .. });
            used_key = matches!(auth, Auth::KeyFile { .. });
            report(connecting(&plan.target.host));
            let mut step = |step| report(step_text(step, agent, plan));
            connector.connect(&plan.target, auth, plan.folder.as_deref(), &known_hosts, &mut verify, &mut step, cancel)
        };
        match login {
            Login::Auto => auto_login(plan, &mut connect, &mut stale).map(|connected| (connected, None)),
            Login::Typed(typed) => typed_login(plan, typed, &mut connect, &mut stale).map_err(Some),
        }
    };
    match result {
        Ok((connected, note)) => Outcome::Connected { connected, note, remember },
        Err(Some(SftpError::HostKeyRejected)) if trust_failed.is_some() => {
            let file = trust_failed.unwrap_or_default();
            Outcome::Failed(Failure::new("Could not save the server's key", format!("Check the permissions of {}.", file.display()), true))
        }
        Err(Some(e)) if needs_credentials(&e) => Outcome::Credentials { error: Some(e), typed, key: used_key, stale },
        Err(None) => Outcome::Credentials { error: None, typed, key: used_key, stale },
        Err(Some(e)) => Outcome::Failed(Failure::of(&e, &plan.target)),
    }
}

fn connecting(host: &str) -> String {
    format!("Connecting to {host}…")
}

fn step_text(step: ConnectStep, agent: bool, plan: &Plan) -> String {
    match step {
        ConnectStep::CheckingKey => "Checking the server's key…".into(),
        ConnectStep::SigningIn if agent => "Signing in with your SSH agent…".into(),
        ConnectStep::SigningIn => "Signing in…".into(),
        ConnectStep::Opening => match &plan.folder {
            Some(folder) => format!("Opening {}…", folder.display()),
            None => "Opening your home folder…".into(),
        },
    }
}

/// Errors after which other credentials may work; every other error ends the attempt.
fn needs_credentials(e: &SftpError) -> bool {
    matches!(
        e,
        SftpError::NoAgent
            | SftpError::AuthFailed
            | SftpError::KeyFileUnreadable
            | SftpError::PassphraseNeeded
            | SftpError::WrongPassphrase
    )
}

/// Errors that end the attempt even when the agent caused them: the host key was refused, the
/// user cancelled, or the server cannot be reached at all (a credential cannot fix a dead network
/// path, and a second try would wait for the timeout again). After any other agent error, such as
/// a server that hung up mid-login (`Connection`), the remembered secrets and the credentials
/// sheet still get their turn.
fn ends_attempt(e: &SftpError) -> bool {
    matches!(
        e,
        SftpError::HostKeyRejected
            | SftpError::Cancelled
            | SftpError::KnownHostsUnreadable(_)
            | SftpError::Unreachable
            | SftpError::TimedOut
    )
}

/// `Err(None)`: only the agent failed, which is not worth a message; `Err(Some(NoAgent))` when
/// there is no agent and nothing else was tried. Remembered secrets the server refused go to `stale`.
fn auto_login(
    plan: &Plan,
    connect: &mut dyn FnMut(Auth) -> Result<Connected, SftpError>,
    stale: &mut Vec<String>,
) -> Result<Connected, Option<SftpError>> {
    let mut failed = match connect(Auth::Agent { identity_file: plan.identity_file.clone() }) {
        Err(e) if ends_attempt(&e) => return Err(Some(e)),
        Err(e) => {
            tracing::debug!("sftp agent login failed: {e}");
            (e == SftpError::NoAgent).then_some(e)
        }
        done => return done.map_err(Some),
    };
    if let Some(path) = &plan.saved_key {
        match key_login(path, remembered(&key_account(path)), connect, stale) {
            Err(e) if needs_credentials(&e) => failed = Some(e),
            done => return done.map_err(Some),
        }
    }
    let account = plan.id();
    if let Some(password) = remembered(&account) {
        match connect(Auth::Password(password)) {
            Err(e) if needs_credentials(&e) => {
                if e == SftpError::AuthFailed {
                    stale.push(account);
                }
                failed = Some(e);
            }
            done => return done.map_err(Some),
        }
    }
    // The remembered key was tried above.
    if let Some(path) = plan.identity_file.as_ref().filter(|path| plan.saved_key.as_ref() != Some(path))
        && let Some(passphrase) = remembered(&key_account(path))
    {
        return key_login(path, Some(passphrase), connect, stale).map_err(Some);
    }
    Err(failed)
}

/// An automatic login with a key file; a remembered `passphrase` that does not open it goes to `stale`.
fn key_login(
    path: &Path,
    passphrase: Option<Secret>,
    connect: &mut dyn FnMut(Auth) -> Result<Connected, SftpError>,
    stale: &mut Vec<String>,
) -> Result<Connected, SftpError> {
    let result = connect(Auth::KeyFile { path: path.to_path_buf(), passphrase });
    if result.as_ref().err() == Some(&SftpError::WrongPassphrase) {
        stale.push(key_account(path));
    }
    result
}

/// One login with what was typed. After it worked, a ticked "Remember" stores exactly the typed
/// secret. Unticked, a remembered one the server refused before (`stale`) stays when it equals the
/// typed one (the refusal was not about it) and is deleted otherwise. Returns a note for the user when
/// one was deleted or the Keychain refused.
fn typed_login(
    plan: &Plan,
    typed: Typed,
    connect: &mut dyn FnMut(Auth) -> Result<Connected, SftpError>,
    stale: &mut Vec<String>,
) -> Result<(Connected, Option<String>), SftpError> {
    let copy = |secret: &Secret| Secret::from(secret.expose().to_owned());
    let (auth, account, keep, from_keychain, outdated) = match typed {
        Typed::Password { password, remember } => {
            let account = plan.id();
            let keep = remember.then(|| copy(&password));
            let outdated = !remember && differs_from_stale(&account, &password, stale);
            (Auth::Password(password), account, keep, false, outdated.then_some("password"))
        }
        Typed::Key { path, passphrase, remember } => {
            let account = key_account(&path);
            let keep = passphrase.as_ref().filter(|_| remember).map(copy);
            let outdated = !remember && passphrase.as_ref().is_some_and(|typed| differs_from_stale(&account, typed, stale));
            let from_keychain = passphrase.is_none();
            let passphrase = passphrase.or_else(|| remembered(&account));
            (Auth::KeyFile { path, passphrase }, account, keep, from_keychain, outdated.then_some("passphrase"))
        }
    };
    let result = connect(auth);
    if from_keychain && result.as_ref().err() == Some(&SftpError::WrongPassphrase) {
        stale.push(account.clone());
    }
    let connected = result?;
    let saved = match (keep, outdated) {
        (Some(secret), _) => keychain::set_secret(&account, secret.expose()).map(|()| None),
        (None, Some(kind)) => keychain::delete_secret(&account)
            .map(|()| Some(format!("The old saved {kind} for {} was removed from the Keychain", plan.typed_host))),
        (None, None) => Ok(None),
    };
    let note = saved.unwrap_or_else(|e| {
        tracing::warn!("could not update the SFTP secret in the Keychain: {e}");
        Some(format!("Connected, but the Keychain was not updated: {e}"))
    });
    Ok((connected, note))
}

/// Whether `account`'s remembered secret, which the server refused in this sheet, is not `typed`.
/// Compared in memory only; neither secret is copied or logged.
fn differs_from_stale(account: &str, typed: &Secret, stale: &[String]) -> bool {
    stale.iter().any(|refused| refused == account) && remembered(account).is_some_and(|saved| saved.expose() != typed.expose())
}

/// A remembered secret; read on a worker only, since the Keychain may show a prompt.
fn remembered(account: &str) -> Option<Secret> {
    keychain::get_secret(account).unwrap_or_else(|e| {
        tracing::warn!("could not read the Keychain: {e}");
        None
    })
}

/// `verify` of the connect, on the worker: shows the key and waits for the user's answer on an
/// unknown one; trusting appends it to the user's known_hosts (under the resolved host name).
fn ask_host_key(
    info: &HostKeyInfo,
    known_hosts: &KnownHosts,
    events: &async_channel::Sender<Event>,
    cancel: &CancelToken,
    trust_failed: &mut Option<PathBuf>,
) -> bool {
    if info.check != HostKeyCheck::Unknown {
        // Refused whatever the answer; the sheet only shows why.
        let _ = events.send_blocking(Event::HostKey(info.clone(), None));
        return false;
    }
    let (answer, verdict) = sync_channel(1);
    if events.send_blocking(Event::HostKey(info.clone(), Some(answer))).is_err() {
        return false;
    }
    // A closed sheet cancels; the answer sender may still sit unread in the event queue then.
    let trusted = loop {
        match verdict.recv_timeout(ANSWER_POLL) {
            Ok(trusted) => break trusted,
            Err(RecvTimeoutError::Timeout) if !cancel.is_cancelled() => {}
            Err(_) => break false,
        }
    };
    if !trusted || cancel.is_cancelled() {
        return false;
    }
    match known_hosts.user.trust(&info.host, info.port, &info.key_blob) {
        Ok(()) => true,
        Err(e) => {
            tracing::warn!("could not add the host key to {}: {e}", info.known_hosts.display());
            *trust_failed = Some(info.known_hosts.clone());
            false
        }
    }
}

pub(crate) enum Stage {
    /// The text of the current step.
    Working(SharedString),
    User {
        error: Option<&'static str>,
    },
    /// Unknown key: `answer` takes the verdict. Changed or revoked: `None`, a stop sheet.
    HostKey {
        info: HostKeyInfo,
        answer: Option<SyncSender<bool>>,
    },
    Credentials {
        error: Option<String>,
    },
    Failed(Failure),
}

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Method {
    Key,
    Password,
}

const METHODS: [Segment<Method>; 2] =
    [("sftp-method-password", "Password", Method::Password), ("sftp-method-key", "Key file", Method::Key)];

pub struct SftpConnectView {
    workspace: WeakEntity<Workspace>,
    connector: Arc<dyn Connector>,
    address: SftpAddress,
    /// The server's own name typed in Connect to Server (T-389); empty keeps the one it has.
    name: String,
    plan: Option<Plan>,
    pub(crate) stage: Stage,
    pub(crate) user: Entity<InputState>,
    pub(crate) key_file: Entity<InputState>,
    pub(crate) secret: Entity<InputState>,
    pub(crate) method: Method,
    pub(crate) remember: bool,
    /// Keychain accounts whose remembered secret the server refused in this sheet.
    stale: Vec<String>,
    /// The last automatic login found no SSH agent.
    agent_missing: bool,
    /// Typed sign-ins that failed in a row.
    failed_sign_ins: u32,
    /// Connecting has taken longer than `SLOW`; `slow_timer` runs while it has not.
    slow: bool,
    slow_timer: Option<Task<()>>,
    /// The Copy button that shows "Copied" for a moment.
    copied: Option<&'static str>,
    copied_timer: Option<Task<()>>,
    /// The primary button of every stage tracks it; stages without an input focus it, so Escape and
    /// Return reach the dialog and Space presses the safe default.
    primary_focus: FocusHandle,
    own_dialog: OwnDialog,
    /// Dropping it (a new attempt, or the closed sheet) cancels the running one.
    job: Option<(CancelGuard, Task<()>)>,
}

impl SftpConnectView {
    fn new(
        workspace: WeakEntity<Workspace>,
        address: SftpAddress,
        name: String,
        connector: Arc<dyn Connector>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let local_user = std::env::var("USER").unwrap_or_default();
        let user = cx.new(|cx| InputState::new(window, cx).default_value(local_user));
        let key_file = cx.new(|cx| InputState::new(window, cx).placeholder("~/.ssh/id_ed25519"));
        let secret = cx.new(|cx| InputState::new(window, cx).masked(true));
        let mut view = Self {
            workspace,
            connector,
            address,
            name,
            plan: None,
            stage: Stage::Working(SharedString::default()),
            user,
            key_file,
            secret,
            method: Method::Password,
            remember: false,
            stale: Vec::new(),
            agent_missing: false,
            failed_sign_ins: 0,
            slow: false,
            slow_timer: None,
            copied: None,
            copied_timer: None,
            primary_focus: cx.focus_handle(),
            own_dialog: OwnDialog::default(),
            job: None,
        };
        view.resolve(window, cx);
        view
    }

    fn host(&self) -> &str {
        &self.address.host
    }

    fn resolve(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let alias = self.address.host.clone();
        let read = pool::local().run(move || sshconfig::load_default().map(|text| sshconfig::resolve(&alias, &text)));
        let task = cx.spawn_in(window, async move |this, cx| {
            let resolved = read.await.unwrap_or_else(|| Err(io::Error::other("worker stopped")));
            let _ = this.update_in(cx, |v, window, cx| v.resolved(resolved, window, cx));
        });
        self.job = Some((CancelGuard(CancelToken::new()), task));
        self.enter(Stage::Working(READING_CONFIG.into()), window, cx);
    }

    fn resolved(&mut self, resolved: io::Result<Resolved>, window: &mut Window, cx: &mut Context<Self>) {
        let plan = resolved
            .map_err(|e| Failure::new("Could not read ~/.ssh/config", format!("{e}. WayFold cannot look up the server's name."), true))
            .and_then(|r| Plan::new(&self.address, r));
        let plan = match plan {
            Ok(plan) => plan,
            Err(failure) => return self.enter(Stage::Failed(failure), window, cx),
        };
        if let Some(path) = &plan.identity_file {
            let shown = path.display().to_string();
            self.key_file.update(cx, |s, cx| s.set_value(shown, window, cx));
            self.method = Method::Key;
        }
        let user_known = !plan.target.user.is_empty();
        self.plan = Some(plan);
        if user_known { self.start(Login::Auto, window, cx) } else { self.enter(Stage::User { error: None }, window, cx) }
    }

    /// Looks up the key file remembered for the plan's user and host, and preselects it on the credentials sheet.
    fn use_saved_key(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(plan) = &mut self.plan else { return };
        plan.saved_key = cx.try_global::<ServerStore>().and_then(|store| store.0.key_file_for(&plan.id())).map(Path::to_path_buf);
        if let Some(path) = &plan.saved_key {
            let shown = path.display().to_string();
            self.key_file.update(cx, |s, cx| s.set_value(shown, window, cx));
            self.method = Method::Key;
        }
    }

    fn start(&mut self, login: Login, window: &mut Window, cx: &mut Context<Self>) {
        if matches!(login, Login::Auto) {
            self.failed_sign_ins = 0;
            self.use_saved_key(window, cx);
        }
        let Some(plan) = self.plan.clone() else { return };
        let cancel = CancelToken::new();
        let (events, received) = async_channel::unbounded();
        let (connector, token, host, stale) = (self.connector.clone(), cancel.clone(), plan.target.host.clone(), self.stale.clone());
        pool::remote().execute(move || {
            let outcome = run_login(&*connector, &plan, login, stale, &events, &token);
            let _ = events.send_blocking(Event::Done(outcome));
        });
        let task = cx.spawn_in(window, async move |this, cx| {
            while let Ok(event) = received.recv().await {
                let done = matches!(event, Event::Done(_));
                if this.update_in(cx, |v, window, cx| v.apply(event, window, cx)).is_err() || done {
                    return;
                }
            }
        });
        self.job = Some((CancelGuard(cancel), task));
        self.enter(Stage::Working(connecting(&host).into()), window, cx);
    }

    fn apply(&mut self, event: Event, window: &mut Window, cx: &mut Context<Self>) {
        match event {
            Event::Step(text) if matches!(self.stage, Stage::Working(_)) => self.enter(Stage::Working(text), window, cx),
            Event::Step(_) => {}
            Event::HostKey(info, answer) => self.enter(Stage::HostKey { info, answer }, window, cx),
            Event::Done(Outcome::Connected { connected, note, remember }) => self.connected(connected, note, remember, window, cx),
            Event::Done(Outcome::Credentials { error, typed, key, stale }) => {
                self.stale = stale;
                if !typed {
                    self.agent_missing = error == Some(SftpError::NoAgent);
                }
                let error = error.filter(|e| *e != SftpError::NoAgent).map(|e| {
                    // Only the server's refusals count towards the hint; a local key problem says what to fix.
                    self.failed_sign_ins += u32::from(typed && matches!(e, SftpError::AuthFailed | SftpError::WrongPassphrase));
                    sign_in_error(&e, typed, key)
                });
                self.enter(Stage::Credentials { error }, window, cx);
            }
            // The stop sheet already says why the key was refused.
            Event::Done(Outcome::Failed(_)) if matches!(self.stage, Stage::HostKey { answer: None, .. }) => {}
            Event::Done(Outcome::Failed(failure)) => self.enter(Stage::Failed(failure), window, cx),
        }
    }

    /// Closes this sheet only: a dialog opened on top of it meanwhile stays. `note`, `remember`: see `Outcome::Connected`.
    fn connected(
        &mut self,
        connected: Connected,
        note: Option<String>,
        remember: Option<Option<PathBuf>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(plan) = self.plan.clone() else { return };
        self.own_dialog.close(window, cx);
        let name = self.name.clone();
        let _ = self.workspace.update(cx, |w, cx| {
            w.open_sftp_tab(&plan, connected, &name, note, cx);
            // After the tab: recording the connect is what gives the address its connection id.
            if let Some(key_file) = remember {
                update_servers(cx, |servers| servers.set_key_file(&plan.id(), key_file));
            }
        });
    }

    fn enter(&mut self, stage: Stage, window: &mut Window, cx: &mut Context<Self>) {
        let no_key_file = self.method == Method::Key && self.key_file.read(cx).value().trim().is_empty();
        let focus = match &stage {
            Stage::User { .. } => self.user.focus_handle(cx),
            Stage::Credentials { .. } if no_key_file => self.key_file.focus_handle(cx),
            Stage::Credentials { .. } => self.secret.focus_handle(cx),
            _ => self.primary_focus.clone(),
        };
        match (&stage, &self.slow_timer) {
            (Stage::Working(_), Some(_)) => {}
            (Stage::Working(_), None) => self.slow_timer = Some(self.after(SLOW, |v| v.slow = true, cx)),
            _ => (self.slow, self.slow_timer) = (false, None),
        }
        self.stage = stage;
        focus.focus(window, cx);
        cx.notify();
    }

    /// Runs `change` and redraws after `delay`, unless the returned task is dropped first.
    fn after(&self, delay: Duration, change: fn(&mut Self), cx: &mut Context<Self>) -> Task<()> {
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(delay).await;
            let _ = this.update(cx, |v, cx| {
                change(v);
                cx.notify();
            });
        })
    }

    /// Return: the stage's default button. On an unknown host key that is Cancel.
    pub(crate) fn confirm(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match &self.stage {
            Stage::Working(_) => {}
            Stage::User { .. } => self.submit_user(window, cx),
            Stage::HostKey { answer: Some(_), .. } => self.answer_host_key(false, window, cx),
            Stage::Credentials { .. } => self.submit_credentials(window, cx),
            Stage::Failed(failure) if failure.retry => self.retry(window, cx),
            Stage::HostKey { answer: None, .. } | Stage::Failed(_) => window.close_dialog(cx),
        }
    }

    fn submit_user(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let user = self.user.read(cx).value().trim().to_owned();
        if !address::valid_user(&user) {
            return self.enter(Stage::User { error: Some("Enter the user name on the server") }, window, cx);
        }
        if let Some(plan) = &mut self.plan {
            plan.target.user = user;
            plan.user_from_config = false;
        }
        self.start(Login::Auto, window, cx);
    }

    /// Cancel drops the answer and closes the sheet, which cancels the attempt.
    fn answer_host_key(&mut self, trust: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Stage::HostKey { answer: Some(answer), info } = &self.stage else { return };
        let _ = answer.send(trust);
        if !trust {
            return window.close_dialog(cx);
        }
        let text = connecting(&info.host);
        self.enter(Stage::Working(text.into()), window, cx);
    }

    fn submit_credentials(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let key_path = expand_home(self.key_file.read(cx).value().trim());
        if self.method == Method::Key && key_path.is_none() {
            return self.enter(Stage::Credentials { error: Some("Choose a key file".into()) }, window, cx);
        }
        if self.method == Method::Password && self.secret.read(cx).value().is_empty() {
            return self.enter(Stage::Credentials { error: Some("Enter your password".into()) }, window, cx);
        }
        let secret = Secret::from(self.secret.read(cx).value().to_string());
        self.secret.update(cx, |s, cx| s.set_value("", window, cx));
        let remember = self.remember;
        let typed = match key_path.filter(|_| self.method == Method::Key) {
            None => Typed::Password { password: secret, remember },
            Some(path) => Typed::Key { path, passphrase: (!secret.expose().is_empty()).then_some(secret), remember },
        };
        self.start(Login::Typed(typed), window, cx);
    }

    fn retry(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.plan.is_some() { self.start(Login::Auto, window, cx) } else { self.resolve(window, cx) }
    }

    fn change_user(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.enter(Stage::User { error: None }, window, cx);
    }

    /// The panel starts in ~/.ssh, where keys usually are.
    fn choose_key(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let ssh_dir = std::env::var_os("HOME").map_or_else(|| PathBuf::from("/"), |home| PathBuf::from(home).join(".ssh"));
        let picked = open_panel::choose_file(&ssh_dir, "Choose key", &[]);
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Some(path)) = picked.recv().await else { return };
            let _ = this.update_in(cx, |v, window, cx| {
                v.key_file.update(cx, |s, cx| s.set_value(path.display().to_string(), window, cx));
            });
        })
        .detach();
    }

    pub(crate) fn title(&self) -> String {
        match &self.stage {
            Stage::HostKey { info, .. } => match info.check {
                HostKeyCheck::Changed { .. } => "Host key changed".into(),
                HostKeyCheck::Revoked => "Host key revoked".into(),
                HostKeyCheck::Unknown | HostKeyCheck::Match => "New server".into(),
            },
            Stage::Credentials { .. } => format!("Sign in to {}", self.host()),
            Stage::Failed(_) => format!("Can't connect to {}", self.host()),
            _ => format!("Connect to {}", self.host()),
        }
    }

    fn copy(&mut self, id: &'static str, text: String, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        self.copied = Some(id);
        self.copied_timer = Some(self.after(COPIED_FOR, |v| v.copied = None, cx));
        cx.notify();
    }
}

/// The short text of a failed sign-in. A remembered secret is the only one an automatic login sends;
/// `key`: the login used a key file (a remembered passphrase that opened it, or a typed one).
fn sign_in_error(e: &SftpError, typed: bool, key: bool) -> String {
    match e {
        SftpError::AuthFailed if key => "The server did not accept that key. Check the user name or choose another key.",
        SftpError::AuthFailed if !typed => "The saved password no longer works. Enter it again.",
        SftpError::WrongPassphrase if !typed => "The saved passphrase no longer works. Enter it again.",
        SftpError::WrongPassphrase => "Wrong passphrase. Try again.",
        SftpError::PassphraseNeeded => "This key needs a passphrase.",
        SftpError::AuthFailed => "The server did not accept that password. Check the user name and try again.",
        SftpError::KeyFileUnreadable => "WayFold cannot read that key file. Choose another one.",
        _ => return e.to_string(),
    }
    .into()
}

/// `~/x` to `$HOME/x`, an absolute path as typed; anything else (empty, relative) is no key path.
fn expand_home(path: &str) -> Option<PathBuf> {
    match path.strip_prefix("~/") {
        Some(rest) => std::env::var_os("HOME").map(|home| PathBuf::from(home).join(rest)),
        None => Some(PathBuf::from(path)).filter(|path| path.is_absolute()),
    }
}

impl Workspace {
    /// Sidebar and Connect to Server: `sftp://` opens the SFTP flow, every other address mounts
    /// through macOS.
    pub(crate) fn connect_address(&mut self, url: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.connect_named(url, String::new(), window, cx);
    }

    /// `connect_address` from Connect to Server: an SFTP server gets `name` as its own name once it
    /// connects (T-389); an empty one keeps the name it has.
    pub(crate) fn connect_named(&mut self, url: &str, name: String, window: &mut Window, cx: &mut Context<Self>) {
        if !address::is_sftp(url) {
            return self.connect_server(url, cx);
        }
        match address::parse(url) {
            Ok(address) => self.open_sftp_connect(address, name, window, cx),
            Err(e) => self.notify_status(e, cx),
        }
    }

    fn open_sftp_connect(&mut self, address: SftpAddress, name: String, window: &mut Window, cx: &mut Context<Self>) {
        let (workspace, connector) = (cx.entity().downgrade(), connector(cx));
        let view = cx.new(|cx| SftpConnectView::new(workspace, address, name, connector, window, cx));
        #[cfg(test)]
        {
            self.dialog_view = Some(AnyView::from(view.clone()).downgrade());
        }
        let child = view.clone();
        dialog_chrome::open(window, cx, move |dialog, _, cx| {
            let on_enter = child.clone();
            dialog
                .title(child.read(cx).title())
                .w(px(560.))
                .overlay_closable(false)
                .child(child.clone())
                .on_ok(move |_, window, cx| {
                    on_enter.update(cx, |v, cx| v.confirm(window, cx));
                    false
                })
                .footer(stage_buttons(&child, cx))
        });
        let own = window.focused(cx);
        view.update(cx, |v, _| v.own_dialog.handle = own);
    }

    /// Registers the session under its connection id (a reconnect replaces the earlier one, so
    /// open tabs keep their paths and list again), records the address with its connection id and
    /// `name` as its own name (empty keeps the one it has) and opens a tab on the remote folder,
    /// with `note` in the status line. A tab that waits for this connection (its Reconnect) is used instead of a new
    /// one and keeps its folder.
    fn open_sftp_tab(&mut self, plan: &Plan, connected: Connected, name: &str, note: Option<String>, cx: &mut Context<Self>) {
        let id = plan.id();
        if let Err(e) = register_remote(&id, connected.fs) {
            return self.notify_status(format!("Could not open the connection: {e}"), cx);
        }
        let address = plan.recorded();
        record_connect(&address, cx);
        update_servers(cx, |servers| {
            servers.set_connection(&address, &id);
            if !name.trim().is_empty() {
                servers.set_alias(&address, name);
            }
        });
        let waiting = self.waits_for(&id);
        let known = Known { address, host: plan.typed_host.clone(), user: plan.target.user.clone(), home: connected.home };
        crate::ui::remote::opened(&id, known, cx.entity_id(), cx);
        self.reload_remote(&id, cx);
        if !waiting {
            self.panes[self.active_pane].new_tab();
            self.navigate(virtual_path(&id, &connected.folder), cx);
        }
        if let Some(note) = note {
            self.notify_status(note, cx);
        }
    }
}

// ----- look (Kreta's design, spec_impl/next-wave/11b-sftp-sheets-design.md) -----

const UNKNOWN_KEY_HELP: &str = "Servers prove who they are with a key. Before you trust this one, check that the fingerprint below \
                                matches what the server's administrator gave you. WayFold will remember it in ~/.ssh/known_hosts.";
const NOTHING_SENT: &str = "WayFold did not connect and sent no password.";
const CHANGED_KEY_HELP: &str = "This can happen after a server is reinstalled. It may also mean that someone is intercepting the \
                                connection. Ask the server's administrator whether the key was changed.";
const REVOKED_KEY_HELP: &str = "A revoked key must not be used any more. Do not connect until the administrator gives you a new key.";
pub(crate) const SIGN_IN_HINT: &str = "Not working? Check that the account can sign in with a password or key (sshd allows it).";

impl Render for SftpConnectView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.own_dialog.close_if_pending(window, cx);
        let body = match &self.stage {
            Stage::Working(step) => working_body(step.clone(), self.slow, cx).into_any_element(),
            Stage::User { error } => user_body(self, *error, cx).into_any_element(),
            Stage::HostKey { info, answer } => host_key_body(self, info, answer.is_some(), cx).into_any_element(),
            Stage::Credentials { error } => credentials_body(self, error.clone(), cx).into_any_element(),
            Stage::Failed(failure) => failed_body(failure, self.host(), cx).into_any_element(),
        };
        v_flex().id("sftp-connect").gap_3().text_sm().child(body)
    }
}

/// The footer of the current stage; the default (safe) button is the primary one and holds the focus.
fn stage_buttons(view: &Entity<SftpConnectView>, cx: &App) -> Div {
    let act = |id: &'static str, label: &'static str, run: fn(&mut SftpConnectView, &mut Window, &mut Context<SftpConnectView>)| {
        let view = view.clone();
        Button::new(id).label(label).on_click(move |_, window, cx| view.update(cx, |v, cx| run(v, window, cx)))
    };
    let close = |id: &'static str, label: &'static str| Button::new(id).label(label).on_click(|_, window, cx| window.close_dialog(cx));
    let sheet = view.read(cx);
    // `id` repeats the button's own id: Button has no getter for it.
    let primary = |id: &'static str, button: Button, spoken: &'static str| {
        as_primary(button, id).track_focus(&sheet.primary_focus).accessibility_label(spoken)
    };
    let buttons = footer(cx);
    match &sheet.stage {
        Stage::Working(_) => buttons.child(primary("sftp-cancel", close("sftp-cancel", "Cancel"), "Cancel connecting")),
        Stage::User { .. } => buttons.child(close("sftp-cancel", "Cancel")).child(primary(
            "sftp-continue",
            act("sftp-continue", "Continue", SftpConnectView::submit_user),
            "Continue",
        )),
        Stage::HostKey { answer: Some(_), .. } => buttons
            .child(
                act("sftp-trust", "Trust and connect", |v, window, cx| v.answer_host_key(true, window, cx))
                    .accessibility_label("Trust this server and connect"),
            )
            .child(primary(
                "sftp-cancel",
                act("sftp-cancel", "Cancel", |v, window, cx| v.answer_host_key(false, window, cx)),
                "Cancel, do not connect",
            )),
        Stage::HostKey { answer: None, .. } => {
            buttons.child(primary("sftp-close", close("sftp-close", "Close"), "Close, nothing was changed"))
        }
        Stage::Credentials { .. } => buttons.child(close("sftp-cancel", "Cancel")).child(primary(
            "sftp-connect",
            act("sftp-connect", "Sign in", SftpConnectView::submit_credentials),
            "Sign in",
        )),
        Stage::Failed(failure) if !failure.retry => buttons.child(primary("sftp-close", close("sftp-close", "Close"), "Close")),
        Stage::Failed(_) => buttons.child(close("sftp-close", "Close")).child(primary(
            "sftp-retry",
            act("sftp-retry", "Try again", SftpConnectView::retry),
            "Try connecting again",
        )),
    }
}

/// The step text at once (the config step only when slow), the progress bar only when slow. GPUI
/// draws the bar still when the user reduces motion.
fn working_body(step: SharedString, slow: bool, cx: &App) -> Div {
    let shown = slow || step != READING_CONFIG;
    v_flex()
        .gap_2()
        .child(div().id("sftp-step").role(Role::Status).when(shown, |d| d.aria_label(step.clone()).child(step)).test_support())
        .when(slow, |d| d.child(div().id("sftp-progress").child(CountingBar { id: "sftp-progress-bar".into() }).test_support()))
        .child(div().text_xs().text_color(palette(cx).muted).child("Checking the server, then signing in."))
}

fn note(id: &'static str, role: Role, text: impl Into<SharedString>, color: Hsla) -> impl IntoElement {
    let text = text.into();
    div().id(id).role(role).aria_label(text.clone()).text_color(color).child(text).test_support()
}

/// `spoken`: what a screen reader hears, when it is more than the text (a hint shown below it).
fn error_line(text: impl Into<SharedString>, spoken: Option<String>, cx: &App) -> impl IntoElement {
    let text = text.into();
    h_flex()
        .id("sftp-error")
        .role(Role::Status)
        .aria_label(spoken.map_or_else(|| text.clone(), SharedString::from))
        .gap_2()
        .text_color(palette(cx).danger)
        .child(icon("triangle-alert"))
        .child(text)
        .test_support()
}

/// An icon and a semibold headline, then plain sentences, announced as one status. The icon is a
/// second carrier besides colour; the words carry the meaning, so they stay in the text colour.
fn notice(id: &'static str, icon_name: &str, tone: Hsla, headline: String, lines: Vec<String>) -> impl IntoElement + use<> {
    let spoken = format!("{headline}. {}", lines.join(" "));
    h_flex()
        .id(id)
        .role(Role::Status)
        .aria_label(spoken)
        .items_start()
        .gap_2()
        .child(div().pt_0p5().text_color(tone).child(icon(icon_name)))
        .child(
            v_flex()
                .gap_1()
                .min_w_0()
                .child(div().font_weight(FontWeight::SEMIBOLD).child(headline))
                .children(lines.into_iter().map(|l| div().child(l))),
        )
        .test_support()
}

/// A stop: `panel` with a 1 px `line` border and a 3 px bar in `tone` on the left, never a coloured fill.
fn callout(content: impl IntoElement, tone: Hsla, cx: &App) -> Div {
    let p = palette(cx);
    h_flex()
        .items_stretch()
        .rounded_md()
        .overflow_hidden()
        .border_1()
        .border_color(p.line)
        .bg(p.panel)
        .child(div().w(px(3.)).flex_none().bg(tone))
        .child(div().flex_1().min_w_0().p_3().child(content))
}

fn fact_label(label: impl Into<SharedString>, cx: &App) -> Div {
    div().text_xs().text_color(palette(cx).muted).child(label.into())
}

/// Host names, fingerprints and paths come from the user or the server: always shown literally,
/// never as markup, and selectable.
fn literal(id: &'static str, text: &str) -> TextView {
    TextView::markdown(id, escape_markdown(text)).selectable(true)
}

/// Host names and fingerprints (base64 has `+` and `/`) are shown as typed, never as markup.
fn escape_markdown(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len() * 2);
    for c in text.chars() {
        if c.is_ascii_punctuation() {
            escaped.push('\\');
        }
        escaped.push(c);
    }
    escaped
}

/// A labelled value; `spoken` is what a screen reader hears after the label.
fn key_fact(id: &'static str, label: &'static str, value: &str, spoken: &str, cx: &App) -> impl IntoElement {
    v_flex()
        .gap_1()
        .child(fact_label(label, cx))
        .child(div().id(id).aria_label(SharedString::from(format!("{label}: {spoken}"))).child(literal(id, value)).test_support())
}

/// A value in a Menlo box with a Copy button that shows "Copied" for a moment; callers may add
/// more buttons to the row.
fn copy_box(
    view: &SftpConnectView,
    id: &'static str,
    copy_id: &'static str,
    label: &str,
    value: String,
    copy_label: &'static str,
    cx: &mut Context<SftpConnectView>,
) -> Div {
    let p = palette(cx);
    let copied = view.copied == Some(copy_id);
    let value_box = div()
        .id(id)
        .aria_label(SharedString::from(format!("{label}: {value}")))
        .flex_1()
        .min_w_0()
        .p_2()
        .rounded_md()
        .border_1()
        .border_color(p.line)
        .bg(p.panel)
        .font_family("Menlo")
        .text_xs()
        .child(literal(id, &value))
        .test_support();
    let copy = Button::new(copy_id)
        .small()
        .icon(icon(if copied { "check" } else { "copy" }))
        .label(if copied { "Copied" } else { "Copy" })
        .accessibility_label(if copied { "Copied" } else { copy_label })
        .on_click(cx.listener(move |v, _, _, cx| v.copy(copy_id, value.clone(), cx)));
    h_flex().gap_2().child(value_box).child(copy)
}

fn fingerprint(
    view: &SftpConnectView,
    id: &'static str,
    label: String,
    copy_label: &'static str,
    value: &str,
    cx: &mut Context<SftpConnectView>,
) -> Div {
    let copy_id = if id == "sftp-fingerprint" { "sftp-copy-fingerprint" } else { "sftp-copy-known-fingerprint" };
    v_flex().gap_1().child(fact_label(label.clone(), cx)).child(copy_box(view, id, copy_id, &label, value.into(), copy_label, cx))
}

/// The known_hosts file with Copy and Show in Finder: the user edits it, WayFold never does.
fn known_hosts_file(view: &SftpConnectView, file: &Path, cx: &mut Context<SftpConnectView>) -> Div {
    let path = file.to_path_buf();
    let reveal =
        Button::new("sftp-show-in-finder").small().label("Show in Finder").accessibility_label("Show known_hosts in Finder").on_click(
            move |_, window, cx| {
                if let Err(e) = reveal_in_finder(&path) {
                    window.push_notification(format!("Could not show the file in Finder: {e}"), cx);
                }
            },
        );
    copy_box(view, "sftp-known-hosts", "sftp-copy-path", "known_hosts file", file.display().to_string(), "Copy path", cx).child(reveal)
}

/// `ED25519`, `RSA`, `ECDSA (nistp256)` instead of the wire names.
fn key_type_name(raw: &str) -> String {
    match raw {
        "ssh-ed25519" => "ED25519".into(),
        "ssh-rsa" | "rsa-sha2-256" | "rsa-sha2-512" => "RSA".into(),
        _ => raw.strip_prefix("ecdsa-sha2-").map_or_else(|| raw.to_ascii_uppercase(), |curve| format!("ECDSA ({curve})")),
    }
}

fn user_body(view: &SftpConnectView, error: Option<&'static str>, cx: &App) -> Div {
    let lead = format!("Which user should WayFold sign in as on {}?", view.host());
    v_flex()
        .child(note("sftp-user-note", Role::Label, lead, palette(cx).text))
        .child(field("User name", Input::new(&view.user).aria_label("User name")))
        .when_some(error, |d, error| d.child(error_line(error, None, cx)))
}

fn host_key_body(view: &SftpConnectView, info: &HostKeyInfo, asks: bool, cx: &mut Context<SftpConnectView>) -> Div {
    let p = palette(cx);
    let host = if info.port == DEFAULT_PORT { info.host.clone() } else { format!("{}:{}", bracketed(&info.host), info.port) };
    let (headline, help, offered) = match &info.check {
        HostKeyCheck::Unknown | HostKeyCheck::Match => {
            let lead = format!("WayFold has not connected to {host} before.");
            let key_type = key_type_name(&info.key_type);
            return v_flex()
                .gap_3()
                .child(
                    h_flex()
                        .id("sftp-host-key-note")
                        .role(if asks { Role::Label } else { Role::Status })
                        .aria_label(SharedString::from(format!("{lead} {UNKNOWN_KEY_HELP}")))
                        .items_start()
                        .gap_2()
                        .child(div().pt_0p5().child(icon("lock")))
                        .child(v_flex().gap_1().child(div().font_weight(FontWeight::SEMIBOLD).child(lead)).child(UNKNOWN_KEY_HELP))
                        .test_support(),
                )
                .child(key_fact("sftp-host", "Server", &host, &host, cx))
                .child(key_fact("sftp-key-type", "Key type", &key_type, &format!("{key_type} ({})", info.key_type), cx))
                .child(fingerprint(view, "sftp-fingerprint", "Fingerprint".into(), "Copy fingerprint", &info.fingerprint, cx));
        }
        HostKeyCheck::Changed { .. } => {
            (format!("The key of {host} is not the one WayFold saved before."), CHANGED_KEY_HELP, "Fingerprint now offered")
        }
        HostKeyCheck::Revoked => (format!("The key of {host} is marked as revoked."), REVOKED_KEY_HELP, "Fingerprint offered"),
    };
    let edit_help = match &info.check {
        HostKeyCheck::Changed { line, .. } => format!(
            "If you expect this change, you can delete line {line} from the file below with a text editor, then connect again. \
             WayFold never edits this file for you."
        ),
        _ => "Remove the @revoked line only if the administrator tells you to.".into(),
    };
    v_flex()
        .gap_3()
        .child(callout(notice("sftp-host-key-note", "triangle-alert", p.danger, headline, vec![NOTHING_SENT.into()]), p.danger, cx))
        .child(div().child(help))
        .when_some(
            match &info.check {
                HostKeyCheck::Changed { known_fingerprint, line } => Some((known_fingerprint, line)),
                _ => None,
            },
            |d, (known, line)| {
                let label = format!("Saved fingerprint (known_hosts, line {line})");
                d.child(fingerprint(view, "sftp-known-fingerprint", label, "Copy saved fingerprint", known, cx))
            },
        )
        .child(fingerprint(view, "sftp-fingerprint", offered.into(), "Copy offered fingerprint", &info.fingerprint, cx))
        .child(note("sftp-known-line", Role::Label, edit_help, p.text))
        .child(known_hosts_file(view, &info.known_hosts, cx))
}

fn credentials_body(view: &SftpConnectView, error: Option<String>, cx: &mut Context<SftpConnectView>) -> Div {
    let p = palette(cx);
    let picker = segmented(
        "sftp-method",
        &METHODS,
        view.method,
        |_| false,
        cx.listener(|v, method: &Method, _, cx| {
            v.method = *method;
            cx.notify();
        }),
    );
    let key = view.method == Method::Key;
    let user = view.plan.as_ref().map(|plan| plan.target.user.clone()).unwrap_or_default();
    let signing_in_as = h_flex()
        .id("sftp-signing-in-as")
        .aria_label(SharedString::from(format!("Signing in as {user}")))
        .gap_2()
        .items_center()
        .child("Signing in as")
        .child(div().font_weight(FontWeight::SEMIBOLD).child(user))
        .child(
            Button::new("sftp-change-user")
                .ghost()
                .small()
                .label("Change")
                .accessibility_label("Change user name")
                .on_click(cx.listener(|v, _, window, cx| v.change_user(window, cx))),
        )
        .test_support();
    let secret_label = if key { "Passphrase (if the key has one)" } else { "Password" };
    let remember_note = if key {
        "Remembers this key file. Its passphrase, if any, is saved in your macOS Keychain, not in WayFold's files."
    } else {
        "Saved in your macOS Keychain, not in WayFold's files."
    };
    let remember = Checkbox::new("sftp-remember").label("Remember credentials").checked(view.remember).on_click(cx.listener(
        |v, checked: &bool, _, cx| {
            v.remember = *checked;
            cx.notify();
        },
    ));
    let hint = error.is_some() && view.failed_sign_ins >= HINT_AFTER_FAILURES;
    // One announcement: the hint is part of the error line's label, the muted line only shows it.
    let spoken = error.as_ref().filter(|_| hint).map(|error| format!("{error} {SIGN_IN_HINT}"));
    v_flex()
        .gap_1()
        .child(signing_in_as)
        .when(view.agent_missing, |d| {
            d.child(div().text_xs().child(note(
                "sftp-agent-note",
                Role::Label,
                "No SSH agent found. Use a key file or a password.",
                p.muted,
            )))
        })
        .when_some(error, |d, error| d.child(div().mt_2().child(error_line(error, spoken, cx))))
        .when(hint, |d| d.child(div().id("sftp-sign-in-hint").text_color(p.muted).child(SIGN_IN_HINT).test_support()))
        .child(div().mt_2().child(picker))
        .when(key, |d| {
            d.child(field(
                "Key file",
                h_flex().gap_2().child(div().flex_1().child(Input::new(&view.key_file).aria_label("Key file"))).child(
                    Button::new("sftp-choose-key")
                        .label("Choose…")
                        .accessibility_label("Choose a key file")
                        .on_click(cx.listener(|v, _, window, cx| v.choose_key(window, cx))),
                ),
            ))
        })
        .child(field(
            secret_label,
            Input::new(&view.secret).content_type(InputContentType::Password).mask_toggle().aria_label(secret_label),
        ))
        .child(remember)
        .when(view.remember, |d| d.child(div().text_xs().child(note("sftp-remember-note", Role::Label, remember_note, p.muted))))
}

fn failed_body(failure: &Failure, host: &str, cx: &App) -> Div {
    let p = palette(cx);
    let jump = failure.jump_host;
    let tone = if jump { p.warning } else { p.danger };
    v_flex().gap_2().child(notice("sftp-error", "triangle-alert", tone, failure.headline.clone(), vec![failure.explanation.clone()])).when(
        jump,
        |d| {
            let command = format!("ssh {host}");
            d.child(
                div()
                    .id("sftp-command")
                    .aria_label(SharedString::from(command.clone()))
                    .font_family("Menlo")
                    .child(literal("sftp-command", &command))
                    .test_support(),
            )
        },
    )
}
