//! NW-96: the SFTP connect flow against a fake connector (no network, fake Keychain): host key
//! sheets, credentials, Remember, ssh config aliases, keyboard answers, and what is recorded.
//! T-389: a server's own name never reaches the sheets.

use super::harness::{Env, dialog_open, keys, names, open, redraws_over_frames, settle, settle_until};
use crate::ui::remote::connect::{KEYCHAIN_NOTE, SFTP_NOTE};
use crate::ui::remote::sftp_connect::{Connected, Connector, ConnectorSeam, JUMP_HOST, Method, SIGN_IN_HINT, SLOW, SftpConnectView, Stage};
use crate::ui::shell::workspace::Workspace;
use crate::ui_tests::fileops::fda::status;
use gpui_kit::base::test_support::snapshots;
use gpui_kit::component::WindowExt as _;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    Entity, Focusable as _, Modifiers, MouseButton, MouseDownEvent, MouseUpEvent, SharedString, TestAppContext, VisualTestContext,
};
use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use wayfold_core::fs::{Entry, FileSystem, Kind, Visibility, stat_entry, virtual_path};
use wayfold_core::platform::{keychain, script_test_fda, test_fda_opened};
use wayfold_core::pool::CancelToken;
use wayfold_core::sftp::client::{Auth, ConnectStep, HostKeyInfo, SftpError, Target};
use wayfold_core::sftp::hostkeys::{HostKeyCheck, HostKeys, KnownHosts, fingerprint_sha256};

const PASSWORD: &str = "right-pw-31";
const PASSPHRASE: &str = "key-pp-17";
/// A password the fake answers with a connection error (the Failed stage).
const BREAKS_CONNECTION: &str = "breaks-connection";
/// A passphrase that opens the key, which the server then refuses.
const KEY_REFUSED: &str = "key-refused";
/// A key file name the fake cannot read (a local error, not the server's).
const UNREADABLE_KEY: &str = "id_unreadable";
/// A key file name that logs in without a passphrase.
const PLAIN_KEY: &str = "id_plain";
/// A remote folder the fake denies.
const LOCKED: &str = "/locked";

/// An `ssh-ed25519` wire blob (type name plus 32 key bytes).
fn key_blob(seed: u8) -> Vec<u8> {
    let mut blob = 11u32.to_be_bytes().to_vec();
    blob.extend_from_slice(b"ssh-ed25519");
    blob.extend_from_slice(&32u32.to_be_bytes());
    blob.extend_from_slice(&[seed; 32]);
    blob
}

/// Judges the host key like the real client, then logs every login it is handed.
pub(in crate::ui_tests) struct FakeServer {
    /// A test may swap it between connections (a changed key).
    host_key: Mutex<Vec<u8>>,
    known_hosts_file: PathBuf,
    /// `None`: the agent logs in; else the agent login fails with it.
    agent_error: Option<SftpError>,
    /// While set, a login waits for the cancel and then succeeds anyway (a late answer).
    hold: AtomicBool,
    /// While set, the server refuses every password, even the right one.
    refuse_passwords: AtomicBool,
    released: AtomicUsize,
    logins: Mutex<Vec<String>>,
    targets: Mutex<Vec<Target>>,
}

impl FakeServer {
    fn logins(&self) -> Vec<String> {
        self.logins.lock().unwrap().clone()
    }

    fn targets(&self) -> Vec<Target> {
        self.targets.lock().unwrap().clone()
    }
}

impl Connector for FakeServer {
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
        self.targets.lock().unwrap().push(target.clone());
        let host_key = self.host_key.lock().unwrap().clone();
        step(ConnectStep::CheckingKey);
        let check = known_hosts.user.check(&target.host, target.port, &host_key).unwrap();
        if check != HostKeyCheck::Match {
            let info = HostKeyInfo {
                host: target.host.clone(),
                port: target.port,
                key_type: "ssh-ed25519".into(),
                fingerprint: fingerprint_sha256(&host_key),
                key_blob: host_key.clone(),
                check: check.clone(),
                known_hosts: self.known_hosts_file.clone(),
            };
            if !verify(&info) || check != HostKeyCheck::Unknown {
                return Err(SftpError::HostKeyRejected);
            }
        }
        step(ConnectStep::SigningIn);
        let (login, works, failure) = match &auth {
            Auth::Agent { .. } => ("agent".to_owned(), self.agent_error.is_none(), self.agent_error.clone().unwrap_or(SftpError::NoAgent)),
            Auth::Password(password) if password.expose() == BREAKS_CONNECTION => {
                (format!("password:{BREAKS_CONNECTION}"), false, SftpError::Connection)
            }
            Auth::Password(password) => {
                let works = password.expose() == PASSWORD && !self.refuse_passwords.load(Ordering::SeqCst);
                (format!("password:{}", password.expose()), works, SftpError::AuthFailed)
            }
            Auth::KeyFile { path, passphrase } => {
                let passphrase = passphrase.as_ref().map_or("", |p| p.expose());
                let failure = match passphrase {
                    _ if path.ends_with(UNREADABLE_KEY) => SftpError::KeyFileUnreadable,
                    KEY_REFUSED => SftpError::AuthFailed,
                    _ => SftpError::WrongPassphrase,
                };
                (format!("key:{}:{passphrase}", path.display()), passphrase == PASSPHRASE || path.ends_with(PLAIN_KEY), failure)
            }
        };
        self.logins.lock().unwrap().push(login);
        let home = PathBuf::from("/home/me");
        let connected = Connected { fs: Arc::new(HomeOnly), folder: folder.map_or_else(|| home.clone(), Path::to_path_buf), home };
        if self.hold.load(Ordering::SeqCst) {
            while !cancel.is_cancelled() {
                std::thread::sleep(Duration::from_millis(5));
            }
            self.released.fetch_add(1, Ordering::SeqCst);
            return Ok(connected);
        }
        if !works {
            return Err(failure);
        }
        step(ConnectStep::Opening);
        Ok(connected)
    }
}

/// A remote with one file in every folder but `LOCKED`.
struct HomeOnly;

impl FileSystem for HomeOnly {
    fn list_dir(&self, dir: &Path, _cancel: &CancelToken, on_batch: &mut dyn FnMut(Vec<Entry>) -> bool) -> io::Result<()> {
        if dir == Path::new(LOCKED) {
            // What the real client maps the server's SSH_FX_PERMISSION_DENIED to.
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        on_batch(vec![entry(dir.join("hello.txt"), Kind::File)]);
        Ok(())
    }

    fn stat(&self, path: &Path) -> Entry {
        entry(path.to_path_buf(), Kind::Dir)
    }
}

fn entry(path: PathBuf, kind: Kind) -> Entry {
    let name = path.file_name().map(OsString::from).unwrap_or_default();
    Entry { path, name, kind, size: None, modified: None, visibility: Visibility::Normal, error: None, tags: vec![] }
}

fn known_hosts_file(env: &Env) -> PathBuf {
    env.root.join("home/.ssh/known_hosts")
}

pub(in crate::ui_tests) fn install(env: &Env, cx: &mut VisualTestContext, agent_works: bool) -> Arc<FakeServer> {
    install_with(env, cx, (!agent_works).then_some(SftpError::NoAgent))
}

fn install_with(env: &Env, cx: &mut VisualTestContext, agent_error: Option<SftpError>) -> Arc<FakeServer> {
    let fake = Arc::new(FakeServer {
        host_key: Mutex::new(key_blob(5)),
        known_hosts_file: known_hosts_file(env),
        agent_error,
        hold: AtomicBool::new(false),
        refuse_passwords: AtomicBool::new(false),
        released: AtomicUsize::new(0),
        logins: Mutex::default(),
        targets: Mutex::default(),
    });
    let seam: Arc<dyn Connector> = fake.clone();
    cx.update(|_, cx| cx.set_global(ConnectorSeam(seam)));
    fake
}

/// The fake's key is trusted for `host` before the test connects.
pub(in crate::ui_tests) fn pre_trust(env: &Env, host: &str, port: u16) {
    HostKeys::at(known_hosts_file(env)).trust(host, port, &key_blob(5)).unwrap();
}

pub(in crate::ui_tests) fn connect(ws: &Entity<Workspace>, cx: &mut VisualTestContext, url: &str) -> Entity<SftpConnectView> {
    start(ws, cx, url);
    sheet(ws, cx)
}

/// For a connect that may finish before the sheet is looked at.
fn start(ws: &Entity<Workspace>, cx: &mut VisualTestContext, url: &str) {
    ws.update_in(cx, |w, window, cx| w.connect_address(url, window, cx));
    settle(ws, cx);
}

fn sheet(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> Entity<SftpConnectView> {
    let view = ws.read_with(cx, |w, _| w.dialog_view.as_ref().and_then(|v| v.upgrade()));
    view.and_then(|v| v.downcast::<SftpConnectView>().ok()).expect("the dialog shows the SFTP sheet")
}

pub(in crate::ui_tests) fn wait_for(
    ws: &Entity<Workspace>,
    view: &Entity<SftpConnectView>,
    cx: &mut VisualTestContext,
    what: &str,
    done: fn(&Stage) -> bool,
) {
    settle_until(ws, cx, what, |cx| view.read_with(cx, |v, _| done(&v.stage)));
    cx.update(|window, cx| window.render_frame(cx));
}

fn click(ws: &Entity<Workspace>, cx: &mut VisualTestContext, id: &str) {
    cx.update(|window, cx| {
        window.render_frame(cx);
        window.click(SharedString::from(id.to_string()), cx);
    });
    settle(ws, cx);
}

fn label(cx: &mut VisualTestContext, id: &str) -> Option<String> {
    cx.update(|window, _| window.try_find(SharedString::from(id.to_string())).and_then(|e| e.label().map(str::to_owned)))
}

fn focused(cx: &mut VisualTestContext, id: &str) -> bool {
    cx.update(|window, _| window.try_find(SharedString::from(id.to_string())).and_then(|e| e.focused())) == Some(true)
}

fn clipboard(cx: &mut VisualTestContext) -> Option<String> {
    cx.read_from_clipboard().and_then(|item| item.text())
}

fn shown(cx: &mut VisualTestContext, id: &str) -> bool {
    cx.update(|window, _| window.try_find(SharedString::from(id.to_string())).is_some())
}

fn type_secret(ws: &Entity<Workspace>, view: &Entity<SftpConnectView>, cx: &mut VisualTestContext, text: &str) {
    cx.update(|window, cx| view.read(cx).secret.focus_handle(cx).focus(window, cx));
    cx.simulate_input(text);
    settle(ws, cx);
}

fn servers_json(env: &Env) -> String {
    std::fs::read_to_string(env.root.join("data/servers.json")).unwrap_or_default()
}

fn location(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> PathBuf {
    ws.read_with(cx, |w, _| w.tab().location.clone())
}

fn connected_to(ws: &Entity<Workspace>, cx: &mut VisualTestContext, id: &str) {
    let expected = virtual_path(id, Path::new("/home/me"));
    settle_until(ws, cx, "the remote tab", |cx| !dialog_open(cx) && location(ws, cx) == expected);
}

fn is_host_key(stage: &Stage) -> bool {
    matches!(stage, Stage::HostKey { .. })
}

pub(in crate::ui_tests) fn is_credentials(stage: &Stage) -> bool {
    matches!(stage, Stage::Credentials { .. })
}

#[gpui_kit::test]
fn nw96_an_unknown_host_shows_the_fingerprint_and_cancel_sends_nothing(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let (ws, cx) = open(cx, &env);
    let fake = install(&env, cx, true);

    // Through the Connect to Server dialog: a password in the address is refused there.
    keys(&ws, cx, "cmd-shift-k");
    keys(&ws, cx, "cmd-a backspace");
    cx.simulate_input("sftp://me:secret@unknown.test");
    keys(&ws, cx, "enter");
    assert!(dialog_open(cx) && fake.targets().is_empty(), "the address with a password is refused");
    keys(&ws, cx, "cmd-a backspace");
    cx.simulate_input("sftp://me@unknown.test");
    keys(&ws, cx, "enter");
    let view = sheet(&ws, cx);
    wait_for(&ws, &view, cx, "the host key sheet", is_host_key);

    let fingerprint = fingerprint_sha256(&key_blob(5));
    assert_eq!(view.read_with(cx, |v, _| v.title()), "New server");
    assert_eq!(label(cx, "sftp-fingerprint"), Some(format!("Fingerprint: {fingerprint}")));
    assert_eq!(label(cx, "sftp-key-type"), Some("Key type: ED25519 (ssh-ed25519)".into()));
    assert!(shown(cx, "sftp-trust"));
    assert!(focused(cx, "sftp-cancel"), "the safe default holds the focus");
    assert_eq!(label(cx, "sftp-copy-fingerprint"), Some("Copy fingerprint".into()));
    click(&ws, cx, "sftp-copy-fingerprint");
    assert_eq!(clipboard(cx), Some(fingerprint.clone()), "Copy gives the exact fingerprint");
    assert_eq!(label(cx, "sftp-copy-fingerprint"), Some("Copied".into()), "Copy confirms for a moment");
    assert!(view.read_with(cx, |v, _| matches!(v.stage, Stage::HostKey { .. })), "copying answers nothing");
    keys(&ws, cx, "enter");
    assert!(!dialog_open(cx), "Return is Cancel on the host key sheet");
    settle_until(&ws, cx, "the attempt ends", |_| fake.targets().len() == 1);
    assert!(fake.logins().is_empty(), "no credential was sent");
    assert!(!known_hosts_file(&env).exists(), "nothing was trusted");
    assert!(!servers_json(&env).contains("unknown.test"), "no recent entry");
    assert_eq!(location(&ws, cx), env.work(), "no tab opened");
}

#[gpui_kit::test]
fn nw96_trust_appends_the_key_and_a_second_connect_reuses_the_id(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let (ws, cx) = open(cx, &env);
    let fake = install(&env, cx, true);
    let view = connect(&ws, cx, "sftp://me@Trust.Test");
    wait_for(&ws, &view, cx, "the host key sheet", is_host_key);
    click(&ws, cx, "sftp-trust");
    connected_to(&ws, cx, "me@trust.test:22");

    let known_hosts = std::fs::read_to_string(known_hosts_file(&env)).unwrap();
    assert!(known_hosts.starts_with("trust.test ssh-ed25519 "), "{known_hosts}");
    assert_eq!(fake.logins(), ["agent"], "the agent first, without asking");
    settle_until(&ws, cx, "servers.json", |_| servers_json(&env).contains("sftp://me@trust.test:22"));
    assert_eq!(names(&ws, cx), ["hello.txt"], "the remote folder is listed");

    start(&ws, cx, "sftp://me@trust.test");
    connected_to(&ws, cx, "me@trust.test:22");
    assert_eq!(std::fs::read_to_string(known_hosts_file(&env)).unwrap(), known_hosts, "known now: no second line, no question");
}

#[gpui_kit::test]
fn nw96_a_changed_key_shows_the_stop_sheet_and_never_logs_in(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let (ws, cx) = open(cx, &env);
    let fake = install(&env, cx, true);
    std::fs::create_dir_all(env.root.join("home/.ssh")).unwrap();
    let other = HostKeys::at(env.root.join("other"));
    other.trust("changed.test", 22, &key_blob(9)).unwrap();
    let line = std::fs::read_to_string(env.root.join("other")).unwrap();
    std::fs::write(known_hosts_file(&env), format!("# my servers\n{line}")).unwrap();

    let view = connect(&ws, cx, "sftp://me@changed.test");
    wait_for(&ws, &view, cx, "the stop sheet", is_host_key);
    settle_until(&ws, cx, "the attempt ends", |_| !fake.targets().is_empty());
    assert!(!shown(cx, "sftp-trust"), "no way to accept a changed key");
    assert!(focused(cx, "sftp-close"));
    assert!(label(cx, "sftp-known-line").unwrap().contains("line 2"));
    let saved = format!("Saved fingerprint (known_hosts, line 2): {}", fingerprint_sha256(&key_blob(9)));
    assert_eq!(label(cx, "sftp-known-fingerprint"), Some(saved));
    assert_eq!(label(cx, "sftp-fingerprint"), Some(format!("Fingerprint now offered: {}", fingerprint_sha256(&key_blob(5)))));
    assert_eq!(label(cx, "sftp-copy-known-fingerprint"), Some("Copy saved fingerprint".into()), "the two Copy buttons differ");
    assert_eq!(label(cx, "sftp-copy-fingerprint"), Some("Copy offered fingerprint".into()));
    let file = known_hosts_file(&env).display().to_string();
    assert_eq!(label(cx, "sftp-known-hosts"), Some(format!("known_hosts file: {file}")));
    click(&ws, cx, "sftp-copy-path");
    assert_eq!(clipboard(cx), Some(file.clone()));
    click(&ws, cx, "sftp-show-in-finder");
    assert_eq!(test_fda_opened(), [format!("reveal {file}")], "Show in Finder selects the file");
    assert!(dialog_open(cx), "the stop sheet stays until Close");
    assert!(fake.logins().is_empty(), "authentication never ran");
    click(&ws, cx, "sftp-close");
    assert!(!dialog_open(cx));
}

#[gpui_kit::test]
fn nw96_a_wrong_password_shows_the_short_error_and_retry_with_remember_off_stores_nothing(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let (ws, cx) = open(cx, &env);
    let fake = install(&env, cx, false);
    pre_trust(&env, "retry.test", 22);
    let view = connect(&ws, cx, "sftp://me@retry.test");
    wait_for(&ws, &view, cx, "the credentials sheet", is_credentials);
    assert!(!shown(cx, "sftp-error"), "a missing agent is not an error worth showing");
    assert!(shown(cx, "sftp-agent-note"), "only a note says there is no agent");
    assert_eq!(view.read_with(cx, |v, _| (v.method == Method::Password, v.remember)), (true, false), "Remember starts unticked");

    type_secret(&ws, &view, cx, "wrong-pw");
    click(&ws, cx, "sftp-connect");
    wait_for(&ws, &view, cx, "the error", |s| matches!(s, Stage::Credentials { error: Some(_) }));
    assert_eq!(label(cx, "sftp-error"), Some("The server did not accept that password. Check the user name and try again.".into()));
    assert!(shown(cx, "sftp-connect"), "the sheet offers another try");
    assert_eq!(view.read_with(cx, |v, cx| v.secret.read(cx).value().to_string()), "", "the typed secret was cleared");

    type_secret(&ws, &view, cx, PASSWORD);
    keys(&ws, cx, "enter");
    connected_to(&ws, cx, "me@retry.test:22");
    assert_eq!(fake.logins(), ["agent", "password:wrong-pw", "password:right-pw-31"], "typed logins skip the agent");
    assert!(keychain::get_secret("me@retry.test:22").unwrap().is_none(), "Remember off stores nothing");
    settle_until(&ws, cx, "servers.json", |_| servers_json(&env).contains("sftp://me@retry.test:22"));
    assert!(!servers_json(&env).contains(PASSWORD));
}

#[gpui_kit::test]
fn nw96_remember_stores_exactly_the_password_and_the_next_connect_reads_it(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let (ws, cx) = open(cx, &env);
    let fake = install(&env, cx, false);
    pre_trust(&env, "remember.test", 22);
    let view = connect(&ws, cx, "sftp://me@remember.test");
    wait_for(&ws, &view, cx, "the credentials sheet", is_credentials);
    type_secret(&ws, &view, cx, PASSWORD);
    click(&ws, cx, "sftp-remember");
    assert!(view.read_with(cx, |v, _| v.remember));
    click(&ws, cx, "sftp-connect");
    connected_to(&ws, cx, "me@remember.test:22");
    assert_eq!(keychain::get_secret("me@remember.test:22").unwrap().map(|s| s.into_string()), Some(PASSWORD.into()));

    start(&ws, cx, "sftp://me@remember.test");
    connected_to(&ws, cx, "me@remember.test:22");
    assert_eq!(&fake.logins()[2..], ["agent", "password:right-pw-31"], "no sheet: the remembered password after the agent");
}

fn type_key_file(ws: &Entity<Workspace>, view: &Entity<SftpConnectView>, cx: &mut VisualTestContext, path: &str) {
    click(ws, cx, "sftp-method-key");
    cx.update(|window, cx| view.read(cx).key_file.focus_handle(cx).focus(window, cx));
    keys(ws, cx, "cmd-a backspace");
    cx.simulate_input(path);
    settle(ws, cx);
}

#[gpui_kit::test]
fn a_remembered_key_file_logs_in_without_a_sheet_with_and_without_a_passphrase(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let (ws, cx) = open(cx, &env);
    let fake = install(&env, cx, false);
    for (host, key, passphrase) in [("plainkey.test", "/keys/id_plain", ""), ("lockedkey.test", "/keys/id_locked", PASSPHRASE)] {
        pre_trust(&env, host, 22);
        let (url, id) = (format!("sftp://me@{host}"), format!("me@{host}:22"));
        // Not ticked: nothing is kept, so the next connect asks again.
        for remember in [false, true] {
            let view = connect(&ws, cx, &url);
            wait_for(&ws, &view, cx, "the credentials sheet", is_credentials);
            type_key_file(&ws, &view, cx, key);
            type_secret(&ws, &view, cx, passphrase);
            if remember {
                click(&ws, cx, "sftp-remember");
            }
            click(&ws, cx, "sftp-connect");
            connected_to(&ws, cx, &id);
        }
        let before = fake.logins().len();
        start(&ws, cx, &url);
        connected_to(&ws, cx, &id);
        assert_eq!(&fake.logins()[before..], ["agent".to_owned(), format!("key:{key}:{passphrase}")], "{host}: no sheet");
        settle_until(&ws, cx, "servers.json", |_| servers_json(&env).contains(key));
    }
    assert!(!servers_json(&env).contains(PASSPHRASE), "the passphrase reached servers.json");
}

#[gpui_kit::test]
fn a_remembered_key_file_that_fails_is_preselected_and_a_remembered_password_replaces_it(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let (ws, cx) = open(cx, &env);
    let fake = install(&env, cx, true);
    pre_trust(&env, "moved.test", 22);
    start(&ws, cx, "sftp://me@moved.test");
    connected_to(&ws, cx, "me@moved.test:22");
    let gone = format!("/keys/{UNREADABLE_KEY}");
    cx.update(|_, cx| crate::ui::remote::connect::update_servers(cx, |s| s.set_key_file("me@moved.test:22", Some(gone.clone().into()))));
    drop(fake);

    let fake = install(&env, cx, false);
    let view = connect(&ws, cx, "sftp://me@moved.test");
    wait_for(&ws, &view, cx, "the credentials sheet", is_credentials);
    assert_eq!(label(cx, "sftp-error"), Some("WayFold cannot read that key file. Choose another one.".into()));
    let (method, key_file) = view.read_with(cx, |v, cx| (v.method, v.key_file.read(cx).value().to_string()));
    assert!(method == Method::Key && key_file == gone, "the remembered key is preselected: {key_file}");

    click(&ws, cx, "sftp-method-password");
    type_secret(&ws, &view, cx, PASSWORD);
    click(&ws, cx, "sftp-remember");
    click(&ws, cx, "sftp-connect");
    connected_to(&ws, cx, "me@moved.test:22");
    let before = fake.logins().len();
    start(&ws, cx, "sftp://me@moved.test");
    connected_to(&ws, cx, "me@moved.test:22");
    assert_eq!(&fake.logins()[before..], ["agent".to_owned(), format!("password:{PASSWORD}")], "the key file is forgotten");
}

#[gpui_kit::test]
fn nw96_an_alias_connects_to_the_resolved_host_with_its_key_preselected(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let (ws, cx) = open(cx, &env);
    let fake = install(&env, cx, false);
    std::fs::create_dir_all(env.root.join("home/.ssh")).unwrap();
    let config = |port: u16| {
        format!(
            "Host box\n  HostName Files.Example.test\n  User alice\n  Port {port}\n  IdentityFile ~/.ssh/id_box\n\nHost hop\n  ProxyJump gate\n"
        )
    };
    std::fs::write(env.root.join("home/.ssh/config"), config(2222)).unwrap();

    let view = connect(&ws, cx, "sftp://box");
    wait_for(&ws, &view, cx, "the host key sheet", is_host_key);
    click(&ws, cx, "sftp-trust");
    wait_for(&ws, &view, cx, "the credentials sheet", is_credentials);
    let known_hosts = std::fs::read_to_string(known_hosts_file(&env)).unwrap();
    assert!(known_hosts.starts_with("[files.example.test]:2222 ssh-ed25519 ") && !known_hosts.contains("box"), "{known_hosts}");
    let key = env.root.join("home/.ssh/id_box");
    let (method, key_file) = view.read_with(cx, |v, cx| (v.method, v.key_file.read(cx).value().to_string()));
    assert!(method == Method::Key && key_file == key.display().to_string(), "the config's key is preselected: {key_file}");
    type_secret(&ws, &view, cx, PASSPHRASE);
    click(&ws, cx, "sftp-remember");
    click(&ws, cx, "sftp-connect");
    connected_to(&ws, cx, "alice@files.example.test:2222");

    let target = Target { host: "Files.Example.test".into(), port: 2222, user: "alice".into() };
    assert!(fake.targets().iter().all(|t| *t == target), "{:?}", fake.targets());
    assert_eq!(fake.logins().last().cloned(), Some(format!("key:{}:{PASSPHRASE}", key.display())));
    let remembered = keychain::get_secret(&format!("key:{}", key.display())).unwrap().map(|s| s.into_string());
    assert_eq!(remembered, Some(PASSPHRASE.into()), "the passphrase is kept for its key");
    settle_until(&ws, cx, "servers.json", |_| servers_json(&env).contains("\"sftp://box\""));
    assert!(!servers_json(&env).contains("alice@box"), "only what was typed is kept: {}", servers_json(&env));

    // A later config change applies to the alias; the remembered passphrase logs in without a sheet.
    std::fs::write(env.root.join("home/.ssh/config"), config(2200)).unwrap();
    pre_trust(&env, "files.example.test", 2200);
    start(&ws, cx, "sftp://alice@box");
    connected_to(&ws, cx, "alice@files.example.test:2200");
    let logins = fake.logins();
    assert_eq!(&logins[logins.len() - 2..], ["agent".to_owned(), format!("key:{}:{PASSPHRASE}", key.display())]);
    settle_until(&ws, cx, "servers.json", |_| servers_json(&env).contains("\"sftp://alice@box\""));

    let view = connect(&ws, cx, "sftp://hop");
    wait_for(&ws, &view, cx, "the jump host refusal", |s| matches!(s, Stage::Failed(_)));
    assert!(label(cx, "sftp-error").unwrap().starts_with(JUMP_HOST));
    assert_eq!(label(cx, "sftp-command"), Some("ssh hop".into()), "the way out, as typed");
    assert!(!shown(cx, "sftp-retry"), "nothing to retry");
}

#[gpui_kit::test]
fn nw96_a_missing_user_is_asked_for_first(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let (ws, cx) = open(cx, &env);
    let fake = install(&env, cx, true);
    pre_trust(&env, "nouser.test", 22);
    let view = connect(&ws, cx, "sftp://nouser.test/srv/data");
    wait_for(&ws, &view, cx, "the user question", |s| matches!(s, Stage::User { .. }));
    assert!(fake.targets().is_empty(), "nothing is sent before the user is known");
    cx.update(|window, cx| view.read(cx).user.focus_handle(cx).focus(window, cx));
    keys(&ws, cx, "cmd-a backspace");
    cx.simulate_input("bob");
    keys(&ws, cx, "enter");
    let expected = virtual_path("bob@nouser.test:22", Path::new("/srv/data"));
    settle_until(&ws, cx, "the remote folder of the address", |cx| !dialog_open(cx) && location(&ws, cx) == expected);
    assert_eq!(fake.targets()[0].user, "bob");
    settle_until(&ws, cx, "servers.json", |_| servers_json(&env).contains("\"sftp://bob@nouser.test:22\""));
}

fn dialog_closes_on(ws: &Entity<Workspace>, cx: &mut VisualTestContext, key: &str) {
    keys(ws, cx, key);
    assert!(!dialog_open(cx), "{key} reached the sheet");
}

#[gpui_kit::test]
fn nw96_escape_and_return_answer_the_host_key_sheet_after_the_user_question(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let (ws, cx) = open(cx, &env);
    let fake = install(&env, cx, true);
    for (attempt, key) in ["escape", "enter"].into_iter().enumerate() {
        let view = connect(&ws, cx, "sftp://keys.test");
        wait_for(&ws, &view, cx, "the user question", |s| matches!(s, Stage::User { .. }));
        keys(&ws, cx, "cmd-a backspace");
        cx.simulate_input("bob");
        keys(&ws, cx, "enter");
        wait_for(&ws, &view, cx, "the host key sheet", is_host_key);
        dialog_closes_on(&ws, cx, key);
        settle_until(&ws, cx, "the attempt ends", |_| fake.targets().len() == attempt + 1);
    }
    assert!(fake.logins().is_empty(), "no credential was sent");
    assert!(!known_hosts_file(&env).exists(), "nothing was trusted");
}

#[gpui_kit::test]
fn nw96_escape_cancels_connecting_and_failed_after_credentials_and_a_late_login_registers_nothing(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let (ws, cx) = open(cx, &env);
    let fake = install(&env, cx, false);
    pre_trust(&env, "late.test", 22);
    let view = connect(&ws, cx, "sftp://me@late.test");
    wait_for(&ws, &view, cx, "the credentials sheet", is_credentials);
    fake.hold.store(true, Ordering::SeqCst);
    type_secret(&ws, &view, cx, PASSWORD);
    keys(&ws, cx, "enter");
    wait_for(&ws, &view, cx, "connecting", |s| matches!(s, Stage::Working(_)));
    dialog_closes_on(&ws, cx, "escape");
    // The attempt ends when the sheet is dropped, once the dialog has finished leaving.
    drop(view);
    settle_until(&ws, cx, "the sheet is dropped", |cx| {
        cx.update(|window, cx| window.render_frame(cx));
        ws.read_with(cx, |w, _| w.dialog_view.as_ref().and_then(|v| v.upgrade()).is_none())
    });
    settle_until(&ws, cx, "the cancelled login answers late", |_| fake.released.load(Ordering::SeqCst) == 1);
    settle(&ws, cx);
    assert_eq!(location(&ws, cx), env.work(), "no tab opened");
    assert!(stat_entry(&virtual_path("me@late.test:22", Path::new("/"))).error.is_some(), "nothing registered");
    assert!(!servers_json(&env).contains("late.test"), "no recent entry");

    fake.hold.store(false, Ordering::SeqCst);
    let view = connect(&ws, cx, "sftp://me@late.test");
    wait_for(&ws, &view, cx, "the credentials sheet", is_credentials);
    type_secret(&ws, &view, cx, BREAKS_CONNECTION);
    keys(&ws, cx, "enter");
    wait_for(&ws, &view, cx, "the failure", |s| matches!(s, Stage::Failed(_)));
    keys(&ws, cx, "enter");
    wait_for(&ws, &view, cx, "Return tries again", is_credentials);
    type_secret(&ws, &view, cx, BREAKS_CONNECTION);
    keys(&ws, cx, "enter");
    wait_for(&ws, &view, cx, "the failure", |s| matches!(s, Stage::Failed(_)));
    dialog_closes_on(&ws, cx, "escape");
}

#[gpui_kit::test]
fn nw96_an_agent_error_still_reaches_the_credentials_sheet_on_a_new_connection(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let (ws, cx) = open(cx, &env);
    // What a server that hung up at MaxAuthTries mid-agent used to look like.
    let fake = install_with(&env, cx, Some(SftpError::Connection));
    let view = connect(&ws, cx, "sftp://me@agent.test");
    wait_for(&ws, &view, cx, "the host key sheet", is_host_key);
    click(&ws, cx, "sftp-trust");
    wait_for(&ws, &view, cx, "the credentials sheet", is_credentials);
    assert!(!shown(cx, "sftp-error"), "the agent's failure is not shown");
    type_secret(&ws, &view, cx, PASSWORD);
    keys(&ws, cx, "enter");
    connected_to(&ws, cx, "me@agent.test:22");
    assert_eq!(fake.logins(), ["agent", "password:right-pw-31"]);
    assert_eq!(fake.targets().len(), 2, "the password login opened its own connection, with no second key question");
}

#[gpui_kit::test]
fn nw96_a_revoked_key_shows_the_stop_sheet(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let (ws, cx) = open(cx, &env);
    let fake = install(&env, cx, true);
    pre_trust(&env, "revoked.test", 22);
    let line = std::fs::read_to_string(known_hosts_file(&env)).unwrap();
    std::fs::write(known_hosts_file(&env), format!("@revoked {line}")).unwrap();

    let view = connect(&ws, cx, "sftp://me@revoked.test");
    wait_for(&ws, &view, cx, "the stop sheet", is_host_key);
    settle_until(&ws, cx, "the attempt ends", |_| !fake.targets().is_empty());
    assert_eq!(view.read_with(cx, |v, _| v.title()), "Host key revoked");
    assert!(!shown(cx, "sftp-trust"), "no way to accept a revoked key");
    assert!(fake.logins().is_empty(), "authentication never ran");
    dialog_closes_on(&ws, cx, "enter");
}

fn press(ws: &Entity<Workspace>, cx: &mut VisualTestContext, selector: &'static str, click_count: usize) {
    cx.update(|window, cx| window.render_frame(cx));
    let position = cx.debug_bounds(selector).expect("row is drawn").center();
    let (button, modifiers) = (MouseButton::Left, Modifiers::none());
    cx.simulate_event(MouseDownEvent { button, position, modifiers, click_count, first_mouse: false });
    cx.simulate_event(MouseUpEvent { button, position, modifiers, click_count });
    settle(ws, cx);
}

#[gpui_kit::test]
fn nw96_a_saved_sftp_row_opens_the_sheet_and_a_double_click_keeps_it_open(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let saved = r#"{"entries":[{"url":"sftp://me@saved.test:22","name":"saved.test","saved":true}]}"#;
    std::fs::write(env.root.join("data/servers.json"), saved).unwrap();
    let (ws, cx) = open(cx, &env);
    let fake = install(&env, cx, false);
    pre_trust(&env, "saved.test", 22);
    let row = "net-saved-sftp://me@saved.test:22";
    press(&ws, cx, row, 1);
    press(&ws, cx, row, 2);
    let view = sheet(&ws, cx);
    wait_for(&ws, &view, cx, "the credentials sheet", is_credentials);
    assert!(dialog_open(cx), "the second click lands on the backdrop, which does not close the sheet");
    assert_eq!(fake.targets().len(), 1, "one attempt");
}

#[gpui_kit::test]
fn nw96_a_refused_remembered_secret_is_replaced_kept_or_deleted_after_a_typed_login(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let (ws, cx) = open(cx, &env);
    let fake = install(&env, cx, false);

    pre_trust(&env, "stale.test", 22);
    keychain::set_secret("me@stale.test:22", "old-pw").unwrap();
    let view = connect(&ws, cx, "sftp://me@stale.test");
    wait_for(&ws, &view, cx, "the credentials sheet", is_credentials);
    assert_eq!(label(cx, "sftp-error"), Some("The saved password no longer works. Enter it again.".into()));
    type_secret(&ws, &view, cx, PASSWORD);
    click(&ws, cx, "sftp-remember");
    click(&ws, cx, "sftp-connect");
    connected_to(&ws, cx, "me@stale.test:22");
    assert_eq!(fake.logins(), ["agent", "password:old-pw", "password:right-pw-31"]);
    let kept = keychain::get_secret("me@stale.test:22").unwrap().map(|s| s.into_string());
    assert_eq!(kept, Some(PASSWORD.into()), "Remember overwrites the outdated password");

    // The server refused the saved password once, but the same one typed again works: it stays.
    fake.refuse_passwords.store(true, Ordering::SeqCst);
    let view = connect(&ws, cx, "sftp://me@stale.test");
    wait_for(&ws, &view, cx, "the credentials sheet", is_credentials);
    fake.refuse_passwords.store(false, Ordering::SeqCst);
    type_secret(&ws, &view, cx, PASSWORD);
    click(&ws, cx, "sftp-connect");
    connected_to(&ws, cx, "me@stale.test:22");
    let kept = keychain::get_secret("me@stale.test:22").unwrap().map(|s| s.into_string());
    assert_eq!(kept, Some(PASSWORD.into()), "the same password typed without Remember keeps the saved one");
    assert!(!status(&ws, cx).contains("Keychain"), "nothing was removed: {}", status(&ws, cx));

    std::fs::create_dir_all(env.root.join("home/.ssh")).unwrap();
    std::fs::write(
        env.root.join("home/.ssh/config"),
        "Host stalebox\n  HostName stale-key.test\n  User me\n  IdentityFile ~/.ssh/id_stale\n",
    )
    .unwrap();
    pre_trust(&env, "stale-key.test", 22);
    let account = format!("key:{}", env.root.join("home/.ssh/id_stale").display());
    keychain::set_secret(&account, "old-pp").unwrap();
    let view = connect(&ws, cx, "sftp://stalebox");
    wait_for(&ws, &view, cx, "the credentials sheet", is_credentials);
    let error = label(cx, "sftp-error");
    assert_eq!(error.as_deref(), Some("The saved passphrase no longer works. Enter it again."), "the remembered one was tried");
    type_secret(&ws, &view, cx, PASSPHRASE);
    click(&ws, cx, "sftp-connect");
    connected_to(&ws, cx, "me@stale-key.test:22");
    assert!(keychain::get_secret(&account).unwrap().is_none(), "a different passphrase without Remember deletes the outdated one");
    assert_eq!(status(&ws, cx), "The old saved passphrase for stalebox was removed from the Keychain", "and says so");
}

#[gpui_kit::test]
fn nw96_a_remembered_passphrase_whose_key_the_server_refuses_says_so(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let (ws, cx) = open(cx, &env);
    let fake = install(&env, cx, false);
    std::fs::create_dir_all(env.root.join("home/.ssh")).unwrap();
    std::fs::write(
        env.root.join("home/.ssh/config"),
        "Host refused\n  HostName refused.test\n  User me\n  IdentityFile ~/.ssh/id_refused\n",
    )
    .unwrap();
    pre_trust(&env, "refused.test", 22);
    let key = env.root.join("home/.ssh/id_refused");
    keychain::set_secret(&format!("key:{}", key.display()), KEY_REFUSED).unwrap();

    let view = connect(&ws, cx, "sftp://refused");
    wait_for(&ws, &view, cx, "the credentials sheet", is_credentials);
    assert_eq!(fake.logins().last().cloned(), Some(format!("key:{}:{KEY_REFUSED}", key.display())), "the remembered passphrase was tried");
    let error = label(cx, "sftp-error");
    assert_eq!(
        error.as_deref(),
        Some("The server did not accept that key. Check the user name or choose another key."),
        "not a password text"
    );
    assert!(keychain::get_secret(&format!("key:{}", key.display())).unwrap().is_some(), "the passphrase was right: it stays");
}

#[gpui_kit::test]
fn nw96_changing_the_config_user_records_the_new_user_with_the_alias(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let (ws, cx) = open(cx, &env);
    let fake = install(&env, cx, false);
    std::fs::create_dir_all(env.root.join("home/.ssh")).unwrap();
    std::fs::write(env.root.join("home/.ssh/config"), "Host team\n  HostName team.test\n  User alice\n").unwrap();
    pre_trust(&env, "team.test", 22);

    let view = connect(&ws, cx, "sftp://team");
    wait_for(&ws, &view, cx, "the credentials sheet", is_credentials);
    assert_eq!(label(cx, "sftp-signing-in-as"), Some("Signing in as alice".into()));
    click(&ws, cx, "sftp-change-user");
    wait_for(&ws, &view, cx, "the user question", |s| matches!(s, Stage::User { .. }));
    keys(&ws, cx, "cmd-a backspace");
    cx.simulate_input("bob");
    keys(&ws, cx, "enter");
    wait_for(&ws, &view, cx, "the credentials sheet", is_credentials);
    type_secret(&ws, &view, cx, PASSWORD);
    keys(&ws, cx, "enter");
    connected_to(&ws, cx, "bob@team.test:22");
    assert_eq!(fake.targets().last().map(|t| t.user.clone()), Some("bob".into()));
    settle_until(&ws, cx, "servers.json", |_| servers_json(&env).contains("\"sftp://bob@team\""));
}

#[gpui_kit::test]
fn nw96_a_denied_opening_folder_opens_the_tab_with_the_error_and_no_full_disk_access_offer(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    script_test_fda(false, None);
    let (ws, cx) = open(cx, &env);
    install(&env, cx, true);
    pre_trust(&env, "denied.test", 22);

    start(&ws, cx, &format!("sftp://me@denied.test{LOCKED}"));
    let locked = virtual_path("me@denied.test:22", Path::new(LOCKED));
    settle_until(&ws, cx, "the remote tab", |cx| location(&ws, cx) == locked);
    let error = |cx: &mut VisualTestContext| ws.read_with(cx, |w, _| w.cache.get(&locked).and_then(|l| l.error.clone()));
    settle_until(&ws, cx, "the listing error", |cx| error(cx).is_some());
    cx.update(|window, cx| window.render_frame(cx));
    assert!(!dialog_open(cx), "no sheet and no Full Disk Access card: a remote folder is not macOS's privacy");
    assert!(!shown(cx, "listing-fda") && !shown(cx, "status-fda"), "no Grant Full Disk Access button: {:?}", error(cx));
}

#[gpui_kit::test]
fn nw96_an_unreachable_or_silent_server_during_the_agent_try_ends_the_attempt(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let (ws, cx) = open(cx, &env);
    let cases = [
        (SftpError::Unreachable, "Host unreachable. WayFold could not reach dead.test:22."),
        (SftpError::TimedOut, "The server did not answer in time. It may be busy"),
    ];
    pre_trust(&env, "dead.test", 22);
    // A remembered password would be the next login, on a new connection.
    keychain::set_secret("me@dead.test:22", PASSWORD).unwrap();
    for (error, shown_text) in cases {
        let fake = install_with(&env, cx, Some(error));
        let view = connect(&ws, cx, "sftp://me@dead.test");
        wait_for(&ws, &view, cx, "the failure", |s| matches!(s, Stage::Failed(_)));
        assert!(label(cx, "sftp-error").unwrap().starts_with(shown_text), "{:?}", label(cx, "sftp-error"));
        assert_eq!(view.read_with(cx, |v, _| v.title()), "Can't connect to dead.test");
        assert_eq!(fake.targets().len(), 1, "no second connect: a credential cannot fix the network");
        assert_eq!(fake.logins(), ["agent"]);
        assert!(focused(cx, "sftp-retry"), "Try again is the default");
        dialog_closes_on(&ws, cx, "escape");
    }
}

#[gpui_kit::test]
fn nw96_a_key_that_changes_before_the_password_login_stops_without_sending_it(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let (ws, cx) = open(cx, &env);
    let fake = install_with(&env, cx, Some(SftpError::Connection));
    let view = connect(&ws, cx, "sftp://me@swap.test");
    wait_for(&ws, &view, cx, "the host key sheet", is_host_key);
    click(&ws, cx, "sftp-trust");
    wait_for(&ws, &view, cx, "the credentials sheet", is_credentials);

    *fake.host_key.lock().unwrap() = key_blob(6);
    type_secret(&ws, &view, cx, PASSWORD);
    keys(&ws, cx, "enter");
    wait_for(&ws, &view, cx, "the stop sheet", |s| matches!(s, Stage::HostKey { answer: None, .. }));
    assert_eq!(view.read_with(cx, |v, _| v.title()), "Host key changed");
    settle_until(&ws, cx, "the attempt ends", |_| fake.targets().len() == 2);
    assert_eq!(fake.logins(), ["agent"], "the password was never sent to the new key");
    assert!(!shown(cx, "sftp-trust"));
}

#[gpui_kit::test]
fn nw96_the_credentials_sheet_names_the_user_checks_empty_passwords_and_hints_after_three_failures(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let (ws, cx) = open(cx, &env);
    let fake = install(&env, cx, false);
    pre_trust(&env, "creds.test", 22);
    let view = connect(&ws, cx, "sftp://me@creds.test");
    wait_for(&ws, &view, cx, "the credentials sheet", is_credentials);
    assert_eq!(label(cx, "sftp-signing-in-as"), Some("Signing in as me".into()));

    keys(&ws, cx, "enter");
    assert_eq!(label(cx, "sftp-error"), Some("Enter your password".into()));
    assert_eq!(fake.logins(), ["agent"], "an empty password is not sent");

    assert!(!shown(cx, "sftp-remember-note"));
    click(&ws, cx, "sftp-remember");
    assert!(shown(cx, "sftp-remember-note"), "ticking Remember says where the secret goes");
    click(&ws, cx, "sftp-remember");

    // A key file WayFold cannot read is a local problem, not a refusal: it does not count.
    click(&ws, cx, "sftp-method-key");
    cx.update(|window, cx| view.read(cx).key_file.focus_handle(cx).focus(window, cx));
    cx.simulate_input(&format!("/keys/{UNREADABLE_KEY}"));
    keys(&ws, cx, "enter");
    wait_for(&ws, &view, cx, "the key error", |s| matches!(s, Stage::Credentials { error: Some(_) }));
    settle_until(&ws, cx, "the key login", |_| fake.logins().len() == 2);
    assert_eq!(label(cx, "sftp-error"), Some("WayFold cannot read that key file. Choose another one.".into()));
    click(&ws, cx, "sftp-method-password");

    let refused = "The server did not accept that password. Check the user name and try again.";
    for attempt in 1..=3 {
        type_secret(&ws, &view, cx, "wrong-pw");
        keys(&ws, cx, "enter");
        wait_for(&ws, &view, cx, "the error", |s| matches!(s, Stage::Credentials { error: Some(_) }));
        settle_until(&ws, cx, "the login", |_| fake.logins().len() == attempt + 2);
        assert_eq!(shown(cx, "sftp-sign-in-hint"), attempt == 3, "the hint comes with the third refusal in a row");
        let spoken = if attempt == 3 { format!("{refused} {SIGN_IN_HINT}") } else { refused.into() };
        assert_eq!(label(cx, "sftp-error"), Some(spoken), "the hint is announced with the error, once");
    }

    click(&ws, cx, "sftp-change-user");
    wait_for(&ws, &view, cx, "the user question", |s| matches!(s, Stage::User { .. }));
    keys(&ws, cx, "cmd-a backspace");
    cx.simulate_input("bob");
    keys(&ws, cx, "enter");
    wait_for(&ws, &view, cx, "the credentials sheet", is_credentials);
    assert_eq!(label(cx, "sftp-signing-in-as"), Some("Signing in as bob".into()));
    assert_eq!(fake.targets().last().map(|t| t.user.clone()), Some("bob".into()), "the agent was tried for the new user");
    assert!(!shown(cx, "sftp-sign-in-hint"), "a new user starts a new count");
}

#[gpui_kit::test]
fn nw96_connecting_names_the_step_and_shows_progress_only_when_slow(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let (ws, cx) = open(cx, &env);
    let fake = install(&env, cx, true);
    pre_trust(&env, "slow.test", 22);
    fake.hold.store(true, Ordering::SeqCst);
    let view = connect(&ws, cx, "sftp://me@slow.test");
    settle_until(&ws, cx, "the agent login", |_| fake.logins() == ["agent"]);
    settle(&ws, cx);
    cx.update(|window, cx| window.render_frame(cx));
    assert_eq!(label(cx, "sftp-step"), Some("Signing in with your SSH agent…".into()));
    assert!(focused(cx, "sftp-cancel"));
    assert!(!shown(cx, "sftp-progress"), "no bar on a fast connect");
    cx.executor().advance_clock(SLOW + Duration::from_millis(50));
    settle(&ws, cx);
    cx.update(|window, cx| window.render_frame(cx));
    assert!(shown(cx, "sftp-progress"), "the bar after a moment");
    assert!(view.read_with(cx, |v, _| matches!(v.stage, Stage::Working(_))));
    redraws_over_frames(&view, cx, 2);
    assert_eq!(redraws_over_frames(&view, cx, 10), 0, "T-386: the bar moves without redrawing the sheet");
    dialog_closes_on(&ws, cx, "escape");
    drop(view);
}

#[gpui_kit::test]
fn nw96_a_bare_name_from_the_ssh_config_connects_by_sftp_and_the_note_follows_the_scheme(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let (ws, cx) = open(cx, &env);
    let fake = install(&env, cx, true);
    std::fs::create_dir_all(env.root.join("home/.ssh")).unwrap();
    std::fs::write(env.root.join("home/.ssh/config"), "Host mybox\n  HostName box.test\n  User me\nHost *\n  User all\n").unwrap();
    pre_trust(&env, "box.test", 22);

    keys(&ws, cx, "cmd-shift-k");
    let note = |cx: &mut VisualTestContext| label(cx, "server-note");
    assert_eq!(note(cx).as_deref(), Some(KEYCHAIN_NOTE), "smb:// is prefilled");
    keys(&ws, cx, "cmd-a backspace");
    cx.simulate_input("sftp://me@x.test");
    settle(&ws, cx);
    assert_eq!(note(cx).as_deref(), Some(SFTP_NOTE));

    keys(&ws, cx, "cmd-a backspace");
    cx.simulate_input("nas");
    keys(&ws, cx, "enter");
    settle_until(&ws, cx, "the address error", |cx| cx.update(|window, cx| window.notifications(cx).len()) == 1);
    assert!(dialog_open(cx) && fake.targets().is_empty(), "a name only `Host *` matches stays an invalid address");

    // Escape while the config is read: nothing opens, even while the closing dialog still lives
    // (held here, as its closing animation does in the app).
    let closing = ws.read_with(cx, |w, _| w.dialog_view.as_ref().and_then(|v| v.upgrade()));
    keys(&ws, cx, "cmd-a backspace");
    cx.simulate_input("mybox");
    keys(&ws, cx, "enter escape");
    settle(&ws, cx);
    assert!(!dialog_open(cx) && fake.targets().is_empty(), "Escape during the lookup opens no sheet");
    drop(closing);

    keys(&ws, cx, "cmd-shift-k");
    keys(&ws, cx, "cmd-a backspace");
    cx.simulate_input("mybox");
    keys(&ws, cx, "enter");
    connected_to(&ws, cx, "me@box.test:22");
    assert_eq!(fake.targets()[0].host, "box.test");
    settle_until(&ws, cx, "servers.json", |_| servers_json(&env).contains("\"sftp://mybox\""));
}

/// Every label and description in the window that contains `needle`.
fn texts_with(cx: &mut VisualTestContext, needle: &str) -> Vec<String> {
    cx.update(|window, cx| {
        window.render_frame(cx);
        snapshots(window)
            .iter()
            .flat_map(|e| [e.label(), e.description()])
            .flatten()
            .filter(|t| t.contains(needle))
            .map(str::to_owned)
            .collect()
    })
}

#[gpui_kit::test]
fn t389_the_key_and_failure_sheets_name_the_real_host_never_the_servers_own_name(cx: &mut TestAppContext) {
    const OWN_NAME: &str = "Office";
    let env = Env::new(&[]);
    let named = r#"{"entries":[
        {"url":"sftp://me@unknown.test:22","name":"unknown.test","alias":"Office"},
        {"url":"sftp://me@changed.test:22","name":"changed.test","alias":"Office"},
        {"url":"sftp://me@broken.test:22","name":"broken.test","alias":"Office"}
    ]}"#;
    std::fs::write(env.root.join("data/servers.json"), named).unwrap();
    let (ws, cx) = open(cx, &env);
    install(&env, cx, false);
    std::fs::create_dir_all(env.root.join("home/.ssh")).unwrap();
    let other = HostKeys::at(env.root.join("other"));
    other.trust("changed.test", 22, &key_blob(9)).unwrap();
    std::fs::copy(env.root.join("other"), known_hosts_file(&env)).unwrap();
    pre_trust(&env, "broken.test", 22);

    let view = connect(&ws, cx, "sftp://me@unknown.test");
    wait_for(&ws, &view, cx, "the host key sheet", is_host_key);
    assert!(label(cx, "sftp-host-key-note").unwrap().starts_with("WayFold has not connected to unknown.test before."));
    assert_eq!(texts_with(cx, OWN_NAME), Vec::<String>::new(), "the unknown-key sheet");
    dialog_closes_on(&ws, cx, "enter");

    let view = connect(&ws, cx, "sftp://me@changed.test");
    wait_for(&ws, &view, cx, "the stop sheet", is_host_key);
    assert_eq!(view.read_with(cx, |v, _| v.title()), "Host key changed");
    assert!(label(cx, "sftp-host-key-note").unwrap().contains("The key of changed.test is not the one WayFold saved before."));
    assert_eq!(texts_with(cx, OWN_NAME), Vec::<String>::new(), "the changed-key sheet");
    click(&ws, cx, "sftp-close");

    let view = connect(&ws, cx, "sftp://me@broken.test");
    wait_for(&ws, &view, cx, "the credentials sheet", is_credentials);
    assert_eq!(view.read_with(cx, |v, _| v.title()), "Sign in to broken.test");
    type_secret(&ws, &view, cx, BREAKS_CONNECTION);
    click(&ws, cx, "sftp-connect");
    wait_for(&ws, &view, cx, "the failure", |s| matches!(s, Stage::Failed(_)));
    assert_eq!(view.read_with(cx, |v, _| v.title()), "Can't connect to broken.test");
    assert_eq!(texts_with(cx, OWN_NAME), Vec::<String>::new(), "the failure sheet");
}
