//! NW-97: browsing a remote (SFTP) folder through a fake connection: navigation, the badge and the
//! sidebar entry, the features refused on a server, Disconnect, Reconnect, the idle close, and
//! no Full Disk Access offer for a remote folder. Review fixes: the path field, history picks,
//! going up at the server's root, restored tabs and moves to a server. NW-98: copy and paste to
//! and from a server, its conflict dialog, and a disconnect during a transfer. T-389: a server's
//! own name in the sidebar, the badge, the tab, the saved row and the recent list. NW-99: New
//! Folder, Rename and Delete on a server. T-390: an ssh session to the server in the terminal.

use super::harness::{
    Env, dialog_open, keys, menu_item, name_problem, names, open, right_click_row, scroll_sidebar_to, settle, settle_until, start,
};
use crate::app::actions::*;
use crate::app::settings_model::{Settings, StartMode};
use crate::app::state::{Session, SessionPane, SessionTab, Sort, ViewMode};
use crate::ui::browser::clipboard::ClipMode;
use crate::ui::browser::column_dirs;
use crate::ui::browser::folder_history::palette_hits;
use crate::ui::remote::connect::ServerStore;
use crate::ui::remote::sftp_connect::{Connected, Connector, ConnectorSeam};
use crate::ui::remote::{IDLE_LIMIT, refusal, tab_title};
use crate::ui::shell::chrome::label_remove_favorite;
use crate::ui::shell::workspace::Workspace;
use crate::ui::stack::shelf::ShelfStore;
use crate::ui_tests::browser::palette_search::rows;
use crate::ui_tests::fileops::fda::{click, shown, status};
use crate::ui_tests::fileops::file_commands::finish_dialog_exit;
use crate::ui_tests::fileops::transfers::put_on_clipboard;
use gpui_kit::component::WindowExt as _;
use gpui_kit::test::{ElementSnapshot, TestWindowExt as _};
use gpui_kit::{
    Action, ElementId, Entity, Modifiers, MouseButton, MouseDownEvent, MouseUpEvent, PlatformInput, TestAppContext, VisualTestContext,
};
use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};
use wayfold_core::fs::{Entry, FileSystem, Kind, Meta, NewFile, Visibility, is_virtual, virtual_path};
use wayfold_core::ops::TransferState;
use wayfold_core::platform::clipboard::read_file_urls;
use wayfold_core::platform::script_test_fda;
use wayfold_core::pool::CancelToken;
use wayfold_core::remote::servers::Servers;
use wayfold_core::sftp::client::{Auth, CONNECTION_LOST, ConnectStep, HostKeyInfo, SftpError, Target};
use wayfold_core::sftp::hostkeys::KnownHosts;
use wayfold_core::sftp::ssh_command::UNSAFE_FOLDER;
use wayfold_core::store::storage;

const ID: &str = "me@srv.test:22";
const HOME: &str = "/home/me";
/// Listing it fails with a permission error, spelled like macOS's own (which the Full Disk Access
/// offer looks for), so only the remote path keeps that offer away.
const LOCKED: &str = "/locked";
/// Listing it waits while `Remote::hold` is set, until a cancel or the release.
const SLOW: &str = "/slow";
/// Listing it fails as a server that stopped answering.
const TIMED_OUT: &str = "/timeout";

/// A small remote tree in memory; files written by a transfer keep their bytes (NW-98).
struct Remote {
    tree: Mutex<BTreeMap<PathBuf, Kind>>,
    data: Arc<Mutex<BTreeMap<PathBuf, Vec<u8>>>>,
    hold: AtomicBool,
    /// Listings of `SLOW` that ended by a cancel.
    cancelled: AtomicUsize,
    /// Removes wait while it is set (NW-99 review).
    hold_removes: AtomicBool,
    /// Removes asked for, held ones included.
    removes: AtomicUsize,
    /// `metadata` waits while it is set, so a delete's count waits before anything is found (NW-103).
    hold_metadata: AtomicBool,
}

impl Remote {
    fn new() -> Arc<Self> {
        let tree =
            [(HOME, Kind::Dir), ("/home/me/docs", Kind::Dir), ("/home/me/docs/a.txt", Kind::File), ("/home/me/notes.txt", Kind::File)];
        let mut tree: BTreeMap<PathBuf, Kind> = tree.into_iter().map(|(p, k)| (PathBuf::from(p), k)).collect();
        tree.insert(SLOW.into(), Kind::Dir);
        Arc::new(Self {
            tree: Mutex::new(tree),
            data: Arc::default(),
            hold: AtomicBool::new(true),
            cancelled: AtomicUsize::new(0),
            hold_removes: AtomicBool::new(false),
            removes: AtomicUsize::new(0),
            hold_metadata: AtomicBool::new(false),
        })
    }

    fn wait_to_remove(&self) {
        self.removes.fetch_add(1, Ordering::SeqCst);
        while self.hold_removes.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    fn paths(&self) -> Vec<PathBuf> {
        self.tree.lock().unwrap().keys().cloned().collect()
    }

    fn insert_new(&self, path: &Path, kind: Kind) -> io::Result<()> {
        let mut tree = self.tree.lock().unwrap();
        if tree.contains_key(path) {
            return Err(io::ErrorKind::AlreadyExists.into());
        }
        tree.insert(path.to_path_buf(), kind);
        Ok(())
    }
}

/// Bytes written to the fake server land in `Remote::data` as they are written.
struct Upload(PathBuf, Arc<Mutex<BTreeMap<PathBuf, Vec<u8>>>>);

impl io::Write for Upload {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.1.lock().unwrap().entry(self.0.clone()).or_default().extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl NewFile for Upload {
    fn commit(self: Box<Self>) -> io::Result<()> {
        Ok(())
    }
}

fn entry(path: &Path, kind: Kind) -> Entry {
    let name = path.file_name().unwrap_or_default().to_os_string();
    Entry { path: path.to_path_buf(), name, kind, size: None, modified: None, visibility: Visibility::Normal, error: None, tags: vec![] }
}

impl FileSystem for Remote {
    fn list_dir(&self, dir: &Path, cancel: &CancelToken, on_batch: &mut dyn FnMut(Vec<Entry>) -> bool) -> io::Result<()> {
        if dir == Path::new(LOCKED) {
            return Err(io::Error::from_raw_os_error(13));
        }
        if dir == Path::new(TIMED_OUT) {
            return Err(io::ErrorKind::TimedOut.into());
        }
        if dir == Path::new(SLOW) {
            while self.hold.load(Ordering::SeqCst) && !cancel.is_cancelled() {
                std::thread::sleep(Duration::from_millis(2));
            }
            if cancel.is_cancelled() {
                self.cancelled.fetch_add(1, Ordering::SeqCst);
                return Ok(());
            }
        }
        let batch = self.tree.lock().unwrap().iter().filter(|(p, _)| p.parent() == Some(dir)).map(|(p, k)| entry(p, *k)).collect();
        on_batch(batch);
        Ok(())
    }

    fn stat(&self, path: &Path) -> Entry {
        entry(path, self.tree.lock().unwrap().get(path).copied().unwrap_or(Kind::Dir))
    }

    fn open_file(&self, path: &Path) -> io::Result<Box<dyn io::Read + Send>> {
        Ok(Box::new(io::Cursor::new(self.data.lock().unwrap().get(path).cloned().unwrap_or_default())))
    }

    fn metadata(&self, path: &Path) -> io::Result<Meta> {
        while self.hold_metadata.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(2));
        }
        let kind = self.tree.lock().unwrap().get(path).copied().ok_or(io::ErrorKind::NotFound)?;
        let len = self.data.lock().unwrap().get(path).map_or(0, |d| d.len() as u64);
        Ok(Meta { kind, len, modified: None, mode: None })
    }

    fn create_file(&self, path: &Path) -> io::Result<Box<dyn NewFile>> {
        self.insert_new(path, Kind::File)?;
        Ok(Box::new(Upload(path.to_path_buf(), self.data.clone())))
    }

    fn create_dir(&self, path: &Path) -> io::Result<()> {
        self.insert_new(path, Kind::Dir)
    }

    fn create_dir_mode(&self, path: &Path, _mode: u32) -> io::Result<()> {
        self.insert_new(path, Kind::Dir)
    }

    fn rename_new(&self, from: &Path, to: &Path) -> io::Result<()> {
        let mut tree = self.tree.lock().unwrap();
        if tree.contains_key(to) {
            return Err(io::ErrorKind::AlreadyExists.into());
        }
        let kind = tree.remove(from).ok_or(io::ErrorKind::NotFound)?;
        tree.insert(to.to_path_buf(), kind);
        let mut data = self.data.lock().unwrap();
        if let Some(bytes) = data.remove(from) {
            data.insert(to.to_path_buf(), bytes);
        }
        Ok(())
    }

    fn remove_file(&self, path: &Path) -> io::Result<()> {
        self.wait_to_remove();
        self.data.lock().unwrap().remove(path);
        self.tree.lock().unwrap().remove(path).map(drop).ok_or(io::ErrorKind::NotFound.into())
    }

    fn remove_dir(&self, path: &Path) -> io::Result<()> {
        self.wait_to_remove();
        let mut tree = self.tree.lock().unwrap();
        if tree.keys().any(|p| p.parent() == Some(path)) {
            return Err(io::Error::other("folder not empty"));
        }
        tree.remove(path).map(drop).ok_or(io::ErrorKind::NotFound.into())
    }

    fn set_times_and_mode(&self, _path: &Path, _modified: Option<SystemTime>, _mode: Option<u32>) -> io::Result<()> {
        Ok(())
    }
}

/// Logs in with whatever it is handed (the host key flow has its own tests in `sftp_connect`).
struct Server {
    remote: Arc<Remote>,
    connects: AtomicUsize,
}

impl Connector for Server {
    fn connect(
        &self,
        _target: &Target,
        _auth: Auth,
        folder: Option<&Path>,
        _known_hosts: &KnownHosts,
        _verify: &mut dyn FnMut(&HostKeyInfo) -> bool,
        _step: &mut dyn FnMut(ConnectStep),
        _cancel: &CancelToken,
    ) -> Result<Connected, SftpError> {
        self.connects.fetch_add(1, Ordering::SeqCst);
        let fs: Arc<dyn FileSystem> = self.remote.clone();
        Ok(Connected { fs, folder: folder.map_or_else(|| PathBuf::from(HOME), Path::to_path_buf), home: HOME.into() })
    }
}

fn remote(path: &str) -> PathBuf {
    virtual_path(ID, Path::new(path))
}

fn location(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> PathBuf {
    ws.read_with(cx, |w, _| w.tab().location.clone())
}

fn find(cx: &mut VisualTestContext, id: impl Into<ElementId>) -> Option<ElementSnapshot> {
    let id = id.into();
    cx.update(|window, cx| {
        window.render_frame(cx);
        window.try_find(id)
    })
}

/// Opens the local work folder, then connects to `folder` on the fake server (a new tab).
fn connect<'a>(cx: &'a mut TestAppContext, env: &Env, folder: &str) -> (Entity<Workspace>, &'a mut VisualTestContext, Arc<Server>) {
    let (ws, cx) = open(cx, env);
    let server = Arc::new(Server { remote: Remote::new(), connects: AtomicUsize::new(0) });
    let seam: Arc<dyn Connector> = server.clone();
    cx.update(|_, cx| cx.set_global(ConnectorSeam(seam)));
    ws.update_in(cx, |w, window, cx| w.connect_address(&format!("sftp://me@srv.test{folder}"), window, cx));
    let target = remote(if folder.is_empty() { HOME } else { folder });
    settle_until(&ws, cx, "the remote tab", |cx| location(&ws, cx) == target);
    refocus(&ws, cx);
    (ws, cx, server)
}

/// The closed connect sheet hands the focus back to the list after its exit animation.
fn refocus(ws: &Entity<Workspace>, cx: &mut VisualTestContext) {
    cx.executor().advance_clock(Duration::from_secs(1));
    ws.update_in(cx, |w, window, cx| w.focus_browser(window, cx));
    settle(ws, cx);
}

fn row_error(cx: &mut VisualTestContext) -> Option<String> {
    find(cx, "remote-error").and_then(|e| e.label().map(str::to_owned))
}

fn sidebar_row(cx: &mut VisualTestContext) -> Option<gpui_kit::Bounds<gpui_kit::Pixels>> {
    cx.update(|window, cx| window.render_frame(cx));
    cx.debug_bounds(Box::leak(format!("sftp-{ID}").into_boxed_str()))
}

fn choose(ws: &Entity<Workspace>, cx: &mut VisualTestContext, label: &str) {
    let item = menu_item(cx, label).unwrap_or_else(|| panic!("{label} is in the menu"));
    cx.simulate_click(item.bounds().center(), Modifiers::none());
    settle(ws, cx);
}

fn disconnect_in_sidebar(ws: &Entity<Workspace>, cx: &mut VisualTestContext) {
    sidebar_menu(ws, cx, &format!("sftp-{ID}"), "Disconnect");
}

/// Right-clicks the sidebar row with debug selector `selector` and chooses `label` in its menu.
fn sidebar_menu(ws: &Entity<Workspace>, cx: &mut VisualTestContext, selector: &str, label: &str) {
    scroll_sidebar_to(cx, selector);
    let position = cx.debug_bounds(Box::leak(selector.to_owned().into_boxed_str())).expect("the row is in the sidebar").center();
    cx.simulate_event(MouseDownEvent {
        button: MouseButton::Right,
        position,
        modifiers: Modifiers::none(),
        click_count: 1,
        first_mouse: false,
    });
    cx.simulate_event(MouseUpEvent { button: MouseButton::Right, position, modifiers: Modifiers::none(), click_count: 1 });
    choose(ws, cx, label);
}

/// Names a server through Rename… on its sidebar row `selector`; an empty `name` clears it.
fn rename_server(ws: &Entity<Workspace>, cx: &mut VisualTestContext, selector: &str, name: &str) {
    sidebar_menu(ws, cx, selector, "Rename…");
    assert!(dialog_open(cx), "Rename… asks for the name");
    keys(ws, cx, "cmd-a backspace");
    cx.simulate_input(name);
    keys(ws, cx, "enter");
    assert!(!dialog_open(cx), "Return renames");
    finish_dialog_exit(cx);
}

#[gpui_kit::test]
fn nw97_a_remote_tab_lists_and_navigates_down_up_back_and_forward_with_its_badge_and_sidebar_entry(cx: &mut TestAppContext) {
    let env = Env::new(&["local.txt"]);
    let (ws, cx, _) = connect(cx, &env, "");
    assert_eq!(names(&ws, cx), ["docs", "notes.txt"], "an empty address path opens the server's start folder");

    ws.update(cx, |w, cx| w.navigate(remote("/home/me/docs"), cx));
    settle(&ws, cx);
    assert_eq!(names(&ws, cx), ["a.txt"]);
    keys(&ws, cx, "cmd-up");
    assert_eq!((location(&ws, cx), names(&ws, cx)), (remote(HOME), vec!["docs".to_owned(), "notes.txt".to_owned()]));
    keys(&ws, cx, "cmd-[");
    assert_eq!(location(&ws, cx), remote("/home/me/docs"));
    keys(&ws, cx, "cmd-]");
    assert_eq!(location(&ws, cx), remote(HOME));

    for badge in [("crumbs-sftp", 0usize), ("pane-sftp", 0usize)] {
        assert_eq!(find(cx, badge).and_then(|b| b.label().map(str::to_owned)).as_deref(), Some("srv.test, SFTP"), "{badge:?}");
    }
    assert!(find(cx, ("pane-free", 0usize)).is_none(), "no local free space for a server folder");
    assert!(sidebar_row(cx).is_some(), "the open connection is in the sidebar");

    ws.update(cx, |w, cx| w.navigate(env.work(), cx));
    settle(&ws, cx);
    assert!(find(cx, ("crumbs-sftp", 0usize)).is_none(), "a local folder has no badge");
}

/// What each refused action answers in a remote folder.
fn refused() -> Vec<(Box<dyn Action>, &'static str)> {
    const DOWNLOAD: &str = "Not available on a server: download the file first";
    const PREVIEW: &str = "No preview on a server: download the file first";
    const TOOL: &str = "This tool works on folders on this Mac only";
    const SIZES: &str = "Folder sizes are not available on a server";
    const ALIAS: &str = "Aliases and links are not available on a server";
    const NOT_YET: &str = "Changing files on a server is not available yet";
    vec![
        (Box::new(OpenWith), DOWNLOAD),
        (Box::new(OpenInEditor), DOWNLOAD),
        (Box::new(Share), DOWNLOAD),
        (Box::new(TogglePreview), PREVIEW),
        (Box::new(TogglePreviewMode), PREVIEW),
        (Box::new(EditTags), "Tags are not available on a server"),
        (Box::new(GetInfo), "Get Info is not available on a server"),
        (Box::new(ToggleAllSizes), SIZES),
        (Box::new(CompareFolders), TOOL),
        (Box::new(AnalyzeDiskUsage), TOOL),
        (Box::new(Checksum), TOOL),
        (Box::new(EditPermissions), TOOL),
        (Box::new(CreateArchive), TOOL),
        (Box::new(ExtractArchive), TOOL),
        (Box::new(Search), "Search is not available on a server"),
        (Box::new(CopyFileUrl), "Items on a server have no file URL"),
        (Box::new(MakeAlias), ALIAS),
        (Box::new(RevealOriginal), ALIAS),
        (Box::new(BatchRename), NOT_YET),
        (Box::new(NewFile), NOT_YET),
        (Box::new(DuplicateItems), NOT_YET),
        (Box::new(AddToShelf), "The shelf holds items on this Mac only"),
    ]
}

#[gpui_kit::test]
fn nw97_features_that_need_the_local_disk_are_refused_with_their_reason_on_a_server_and_unchanged_locally(cx: &mut TestAppContext) {
    let env = Env::new(&["local.txt"]);
    let (ws, cx, _) = connect(cx, &env, HOME);
    let file = remote("/home/me/notes.txt");
    ws.update(cx, |w, cx| {
        w.tab_mut().select_only(&file);
        cx.notify();
    });

    for (action, reason) in refused() {
        ws.update(cx, |w, _| w.status = None);
        cx.update(|window, cx| window.dispatch_action(action.boxed_clone(), cx));
        settle(&ws, cx);
        assert_eq!(status(&ws, cx), reason, "{}", action.name());
        assert!(!dialog_open(cx), "{} opened a dialog", action.name());
    }
    let untouched = ws.read_with(cx, |w, cx| (w.clipboard.is_none(), cx.global::<ShelfStore>().shelf.paths().is_empty()));
    assert_eq!(untouched, (true, true), "no shelf item for a server item");
    let ok = ws.read_with(cx, |w, _| [refusal(w, &CopyPath), refusal(w, &OpenItems), refusal(w, &Refresh), refusal(w, &GoUp)]);
    assert_eq!(ok, [None; 4], "browsing and copying a path stay on");
    ws.update(cx, |w, cx| w.set_preview_open(true, cx));
    cx.dispatch_action(TogglePreview);
    settle(&ws, cx);
    assert!(!ws.read_with(cx, |w, _| w.preview_open), "an open preview still closes");
    let preview = find(cx, "preview-toggle").unwrap();
    assert_eq!((preview.disabled(), preview.description()), (Some(true), Some("No preview on a server: download the file first")));
    assert_eq!(find(cx, "footer-tags").unwrap().disabled(), Some(true), "the footer's Tags follow the remote guard");
    keys(&ws, cx, "cmd-down");
    assert_eq!(status(&ws, cx), "Not available on a server: download the file first", "a file does not open from a server");
    // A disabled menu item does nothing; an enabled one would answer with the reason.
    for item in ["Open With…", "Share…", "Tags…"] {
        ws.update(cx, |w, _| w.status = None);
        right_click_row(&ws, cx, "notes.txt");
        choose(&ws, cx, item);
        assert_eq!(status(&ws, cx), "", "{item} is disabled");
        keys(&ws, cx, "escape");
    }

    ws.update(cx, |w, cx| w.navigate(env.work(), cx));
    settle(&ws, cx);
    ws.update(cx, |w, cx| {
        w.tab_mut().select_only(&env.work().join("local.txt"));
        cx.notify();
    });
    let local = ws.read_with(cx, |w, _| refused().into_iter().filter(|(a, _)| refusal(w, a.as_ref()).is_some()).count());
    assert_eq!(local, 0, "nothing is refused in a local folder");
    assert_ne!(find(cx, "preview-toggle").unwrap().disabled(), Some(true));
    assert_ne!(find(cx, "sel-trash").unwrap().disabled(), Some(true));
    right_click_row(&ws, cx, "local.txt");
    choose(&ws, cx, "Move to Trash");
    settle_until(&ws, cx, "the local trash", |_| !env.work().join("local.txt").exists());
}

#[gpui_kit::test]
fn nw97_compare_is_refused_from_a_local_pane_when_the_other_shows_a_server(cx: &mut TestAppContext) {
    let env = Env::new(&["local.txt"]);
    let (x, y) = (env.work().join("x"), env.work().join("y"));
    [&x, &y].iter().for_each(|d| std::fs::create_dir(d).unwrap());
    let (ws, cx, _) = connect(cx, &env, HOME);
    keys(&ws, cx, "cmd-shift-d");
    ws.update(cx, |w, cx| w.navigate(env.work(), cx));
    settle(&ws, cx);
    let (local, other) =
        ws.read_with(cx, |w, _| (w.tab().location.clone(), w.panes.iter().map(|p| p.tab().location.clone()).collect::<Vec<_>>()));
    assert!(!is_virtual(&local) && other.iter().any(|p| is_virtual(p)), "precondition: {other:?}");
    assert_eq!(ws.read_with(cx, |w, _| refusal(w, &CompareFolders)), Some("This tool works on folders on this Mac only"));
    assert_eq!(ws.read_with(cx, |w, _| refusal(w, &TrashItems)), None, "the local pane keeps its own items");
    ws.update(cx, |w, cx| {
        w.tab_mut().select_only(&x);
        w.tab_mut().selection.insert(y.clone());
        cx.notify();
    });
    assert_eq!(ws.read_with(cx, |w, _| refusal(w, &CompareFolders)), None, "two selected local folders compare");
}

#[gpui_kit::test]
fn nw97_disconnect_cancels_a_pending_listing_shows_the_error_row_and_reconnect_lists_again(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let (ws, cx, server) = connect(cx, &env, HOME);
    ws.update(cx, |w, cx| {
        w.panes[w.active_pane].new_tab();
        w.navigate(remote(SLOW), cx);
    });
    cx.run_until_parked();

    disconnect_in_sidebar(&ws, cx);
    settle_until(&ws, cx, "the listing cancelled", |_| server.remote.cancelled.load(Ordering::SeqCst) == 1);
    assert_eq!(row_error(cx).as_deref(), Some("Not connected to srv.test. The connection to the server was closed."));
    assert!(sidebar_row(cx).is_none(), "a closed connection leaves the sidebar");
    keys(&ws, cx, "cmd-r");
    assert!(row_error(cx).is_some(), "⌘R cannot list without a connection");

    server.remote.hold.store(false, Ordering::SeqCst);
    click(&ws, cx, "remote-reconnect");
    settle_until(&ws, cx, "the reconnect", |cx| row_error(cx).is_none());
    assert_eq!(server.connects.load(Ordering::SeqCst), 2);
    assert_eq!(location(&ws, cx), remote(SLOW), "the waiting tab stays where it was");
    assert_eq!(ws.read_with(cx, |w, _| w.panes[w.active_pane].tabs.len()), 3, "work, home and slow: no new tab");
    refocus(&ws, cx);
    keys(&ws, cx, "ctrl-shift-tab");
    assert_eq!(names(&ws, cx), ["docs", "notes.txt"], "the other tab of the connection lists again");
    assert!(sidebar_row(cx).is_some());
}

#[gpui_kit::test]
fn nw97_a_connection_without_a_listing_closes_after_five_minutes(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let (ws, cx, _) = connect(cx, &env, HOME);
    cx.executor().advance_clock(IDLE_LIMIT - Duration::from_secs(10));
    keys(&ws, cx, "cmd-r");
    cx.executor().advance_clock(IDLE_LIMIT - Duration::from_secs(10));
    settle(&ws, cx);
    assert!(row_error(cx).is_none() && sidebar_row(cx).is_some(), "a listing keeps it open");

    cx.executor().advance_clock(Duration::from_secs(11));
    settle_until(&ws, cx, "the idle close", |cx| row_error(cx).is_some());
    assert!(sidebar_row(cx).is_none());
}

#[gpui_kit::test]
fn nw97_permission_denied_on_a_server_offers_the_home_folder_and_never_full_disk_access(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    script_test_fda(false, None);
    let (ws, cx, _) = connect(cx, &env, LOCKED);
    assert_eq!(row_error(cx).as_deref(), Some("Permission denied. You are signed in as me, but /locked is not readable for that user."));
    assert!(!shown(cx, "listing-fda") && !shown(cx, "status-fda") && !dialog_open(cx), "no Full Disk Access offer");

    click(&ws, cx, "remote-home");
    assert_eq!((location(&ws, cx), names(&ws, cx)), (remote(HOME), vec!["docs".to_owned(), "notes.txt".to_owned()]));
}

fn status_text(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> String {
    ws.read_with(cx, |w, _| w.status.clone().unwrap_or_default().to_string())
}

fn badge_label(cx: &mut VisualTestContext) -> Option<String> {
    find(cx, ("crumbs-sftp", 0usize)).and_then(|b| b.label().map(str::to_owned))
}

/// Types `text` into the path field (⌘L) and presses Return.
fn go_to_path(ws: &Entity<Workspace>, cx: &mut VisualTestContext, text: &str) {
    keys(ws, cx, "cmd-l");
    cx.simulate_input(text);
    keys(ws, cx, "enter");
    settle(ws, cx);
}

#[gpui_kit::test]
fn nw97_the_path_field_shows_and_takes_paths_on_the_server(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let (ws, cx, _) = connect(cx, &env, HOME);
    keys(&ws, cx, "cmd-l");
    assert_eq!(ws.read_with(cx, |w, cx| w.path_input.read(cx).value().to_string()), HOME, "the server path, not the internal one");
    keys(&ws, cx, "escape");

    go_to_path(&ws, cx, "docs");
    assert_eq!((location(&ws, cx), names(&ws, cx)), (remote("/home/me/docs"), vec!["a.txt".to_owned()]));
    // A folder that also exists on this Mac: typed in a server tab it is the server's.
    let local = env.work().display().to_string();
    go_to_path(&ws, cx, &local);
    assert_eq!(location(&ws, cx), remote(&local));
    assert_eq!(badge_label(cx).as_deref(), Some("srv.test, SFTP"), "still on the server");
    go_to_path(&ws, cx, "~");
    assert_eq!(location(&ws, cx), remote(HOME), "~ is the home folder on the server");
    go_to_path(&ws, cx, "../../../..");
    assert_eq!(location(&ws, cx), remote("/"), ".. stops at the server's root");
}

#[gpui_kit::test]
fn nw97_going_up_and_the_columns_stop_at_the_servers_root(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let (ws, cx, _) = connect(cx, &env, HOME);
    assert_eq!(column_dirs(&remote("/home/me/docs")), [remote("/home"), remote(HOME), remote("/home/me/docs")]);
    assert_eq!(column_dirs(&remote("/home")), [remote("/"), remote("/home")], "no local folder left of the server's root");

    keys(&ws, cx, "cmd-up cmd-up");
    assert_eq!(location(&ws, cx), remote("/"));
    keys(&ws, cx, "cmd-up");
    assert_eq!(location(&ws, cx), remote("/"), "⌘↑ at the server's root stays there");
    cx.dispatch_action(ViewColumns);
    settle(&ws, cx);
    keys(&ws, cx, "left");
    assert_eq!(location(&ws, cx), remote("/"), "← in Columns at the server's root stays there");
    assert!(ws.read_with(cx, |w, _| w.visible_dirs().iter().all(|d| is_virtual(d))), "no local folder is listed");
}

#[gpui_kit::test]
fn nw97_a_server_folder_picked_from_the_history_is_kept_and_a_move_to_it_is_refused(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt", "b.txt"]);
    let (ws, cx, _) = connect(cx, &env, HOME);
    ws.update(cx, |w, cx| w.navigate(remote("/home/me/docs"), cx));
    settle(&ws, cx);
    keys(&ws, cx, "ctrl-shift-tab");
    assert_eq!(location(&ws, cx), env.work());

    keys(&ws, cx, "cmd-k");
    cx.simulate_input("srvtestdocs");
    keys(&ws, cx, "enter");
    settle(&ws, cx);
    assert_eq!(location(&ws, cx), remote("/home/me/docs"), "the palette goes to the server folder");
    assert!(cx.update(|_, cx| palette_hits("srvtestdocs", cx)).contains(&remote("/home/me/docs")), "it stays in the history");

    keys(&ws, cx, "cmd-[");
    assert_eq!(location(&ws, cx), env.work());
    keys(&ws, cx, "down shift-down");
    keys(&ws, cx, "cmd-shift-m");
    cx.simulate_input("srvtestdocs");
    keys(&ws, cx, "enter");
    settle(&ws, cx);
    assert_eq!(status_text(&ws, cx), wayfold_core::ops::MOVE_ACROSS, "Move-to moves; a move to a server is refused");
    assert!(ws.read_with(cx, |w, _| w.transfers.is_empty()), "no transfer started");
    assert!(env.work().join("a.txt").exists() && env.work().join("b.txt").exists());
    assert!(cx.update(|_, cx| palette_hits("srvtestdocs", cx)).contains(&remote("/home/me/docs")), "not forgotten as \"Not found\"");
}

#[gpui_kit::test]
fn nw97_a_restored_server_tab_stays_and_offers_reconnect(cx: &mut TestAppContext) {
    let _env = Env::new(&[]);
    // Its own id: other tests leave `ID` registered in the process-wide registry.
    let restored = virtual_path("me@restored.test:22", Path::new(HOME));
    let tab = SessionTab { location: restored.clone(), view: ViewMode::List, sort: Sort::default(), color: None };
    let session = Session { panes: vec![SessionPane { tabs: vec![tab], active: 0 }], active_pane: 0, filters: Default::default() };
    storage::save("session", &session).unwrap();
    storage::save("settings", &Settings { start: StartMode::LastSession, ..Settings::default() }).unwrap();

    let (ws, cx) = start(cx);
    settle_until(&ws, cx, "the error row", |cx| row_error(cx).is_some());
    assert_eq!(location(&ws, cx), restored, "not replaced by Home");
    assert_eq!(row_error(cx).as_deref(), Some("Not connected to restored.test. The connection to the server was closed."));
    assert!(find(cx, "remote-reconnect").is_some(), "Reconnect is offered");
}

#[gpui_kit::test]
fn nw97_a_server_that_stopped_answering_offers_reconnect(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let (ws, cx, _) = connect(cx, &env, HOME);
    ws.update(cx, |w, cx| w.navigate(remote(TIMED_OUT), cx));
    settle(&ws, cx);
    assert!(find(cx, "remote-reconnect").is_some(), "{:?}", row_error(cx));
}

#[gpui_kit::test]
fn nw97_two_connections_to_one_host_are_told_apart_by_the_user(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let (ws, cx, _) = connect(cx, &env, HOME);
    assert_eq!(badge_label(cx).as_deref(), Some("srv.test, SFTP"));
    ws.update_in(cx, |w, window, cx| w.connect_address("sftp://other@srv.test/", window, cx));
    settle_until(&ws, cx, "the second connection", |cx| {
        wayfold_core::fs::split_virtual(&location(&ws, cx)).is_some_and(|(id, _)| id.starts_with("other@"))
    });
    assert_eq!(badge_label(cx).as_deref(), Some("other@srv.test, SFTP"));
}

#[gpui_kit::test]
fn nw97_a_long_listing_keeps_the_connection_open_from_its_end(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let (ws, cx, server) = connect(cx, &env, HOME);
    ws.update(cx, |w, cx| w.navigate(remote(SLOW), cx));
    cx.run_until_parked();
    cx.executor().advance_clock(IDLE_LIMIT - Duration::from_secs(10));
    server.remote.hold.store(false, Ordering::SeqCst);
    settle(&ws, cx);
    cx.executor().advance_clock(Duration::from_secs(11));
    settle(&ws, cx);
    assert!(row_error(cx).is_none() && sidebar_row(cx).is_some(), "the idle time counts from the listing's end");
}

fn transfer_states(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> Vec<TransferState> {
    ws.read_with(cx, |w, _| w.transfers.iter().map(|t| t.state).collect())
}

fn wait_transfer(ws: &Entity<Workspace>, cx: &mut VisualTestContext, ix: usize, state: TransferState) {
    settle_until(ws, cx, &format!("transfer {ix} {state:?}"), |cx| transfer_states(ws, cx).get(ix) == Some(&state));
}

fn select(ws: &Entity<Workspace>, cx: &mut VisualTestContext, path: &Path) {
    ws.update(cx, |w, cx| {
        w.tab_mut().select_only(path);
        cx.notify();
    });
}

#[gpui_kit::test]
fn nw98_copy_and_paste_download_from_and_upload_to_a_server_without_server_urls_on_the_pasteboard(cx: &mut TestAppContext) {
    let env = Env::new(&["local.txt"]);
    let (ws, cx, server) = connect(cx, &env, HOME);
    server.remote.data.lock().unwrap().insert(PathBuf::from("/home/me/notes.txt"), b"remote notes".to_vec());
    select(&ws, cx, &remote("/home/me/notes.txt"));
    wayfold_core::platform::clipboard::write_file_urls(&[env.work().join("local.txt")]);
    keys(&ws, cx, "cmd-c");
    assert_eq!(ws.read_with(cx, |w, _| w.paste_sources()), Some((ClipMode::Copy, vec![remote("/home/me/notes.txt")])));
    assert!(read_file_urls().is_empty(), "no server item and no older item on the system pasteboard for another window or app");
    assert_eq!(crate::ui::fileops::folder_label(&remote("/")), "sftp://me@srv.test/", "a server's root by its address");

    ws.update(cx, |w, cx| w.navigate(env.work(), cx));
    settle(&ws, cx);
    keys(&ws, cx, "cmd-v");
    wait_transfer(&ws, cx, 0, TransferState::Completed);
    assert_eq!(std::fs::read(env.work().join("notes.txt")).unwrap(), b"remote notes");
    assert!(find(cx, "activity-card").is_some(), "the transfer shows like any other");

    select(&ws, cx, &env.work().join("local.txt"));
    keys(&ws, cx, "cmd-c");
    ws.update(cx, |w, cx| w.navigate(remote(HOME), cx));
    settle(&ws, cx);
    keys(&ws, cx, "cmd-v");
    wait_transfer(&ws, cx, 1, TransferState::Completed);
    settle(&ws, cx);
    let uploaded = server.remote.data.lock().unwrap().get(Path::new("/home/me/local.txt")).cloned();
    assert_eq!(uploaded.as_deref(), Some(std::fs::read(env.work().join("local.txt")).unwrap().as_slice()));
    assert!(names(&ws, cx).contains(&"local.txt".to_owned()), "the server folder lists again after the upload");
}

#[gpui_kit::test]
fn nw98_a_conflict_on_a_server_offers_skip_keep_both_and_replace_and_keeps_the_connection_open(cx: &mut TestAppContext) {
    let env = Env::new(&["notes.txt"]);
    let (ws, cx, server) = connect(cx, &env, HOME);
    put_on_clipboard(&ws, cx, ClipMode::Copy, env.work().join("notes.txt"));
    keys(&ws, cx, "cmd-v");
    wait_transfer(&ws, cx, 0, TransferState::WaitingConflict);
    assert!(dialog_open(cx));
    assert!(find(cx, "skip").is_some() && find(cx, "keep").is_some() && find(cx, "replace").is_some());
    assert!(find(cx, "merge").is_none(), "nothing on a server is merged");

    cx.executor().advance_clock(IDLE_LIMIT + Duration::from_secs(1));
    settle(&ws, cx);
    assert!(sidebar_row(cx).is_some(), "a transfer waiting for an answer keeps its connection open");

    click(&ws, cx, "keep");
    wait_transfer(&ws, cx, 0, TransferState::Completed);
    assert!(server.remote.paths().contains(&PathBuf::from("/home/me/notes 2.txt")));
}

#[gpui_kit::test]
fn nw98_a_disconnect_during_an_upload_fails_it_as_connection_lost_without_a_temp_left(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    std::fs::write(env.work().join("big.bin"), vec![7u8; 400_000]).unwrap();
    let (ws, cx, server) = connect(cx, &env, HOME);
    put_on_clipboard(&ws, cx, ClipMode::Copy, env.work().join("big.bin"));
    wayfold_core::ops::slow_test_transfers(true);
    keys(&ws, cx, "cmd-v");
    wayfold_core::ops::slow_test_transfers(false);
    settle_until(&ws, cx, "bytes on the way", |cx| ws.read_with(cx, |w, _| w.transfers.first().is_some_and(|t| t.bytes_done > 0)));

    cx.update(|_, cx| crate::ui::remote::disconnect(ID.into(), cx));
    wait_transfer(&ws, cx, 0, TransferState::Failed);
    let errors = ws.read_with(cx, |w, _| w.transfers[0].errors.clone());
    assert!(errors.iter().all(|e| e.ends_with(CONNECTION_LOST)) && !errors.is_empty(), "{errors:?}");
    assert!(!server.remote.paths().iter().any(|p| p.to_string_lossy().contains(".wayfold-tmp-")), "{:?}", server.remote.paths());
    assert!(!server.remote.paths().contains(&PathBuf::from("/home/me/big.bin")));
}

/// The tooltip text, also the accessible description, of the sidebar row named `label`.
fn sidebar_tooltip(cx: &mut VisualTestContext, label: &str) -> Option<String> {
    menu_item(cx, label).unwrap_or_else(|| panic!("a sidebar row named {label}")).description().map(str::to_owned)
}

fn active_tab_title(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> String {
    ws.read_with(cx, |w, cx| tab_title(w.tab(), cx))
}

fn servers_json(env: &Env) -> String {
    std::fs::read_to_string(env.root.join("data/servers.json")).unwrap_or_default()
}

#[gpui_kit::test]
fn t389_a_server_renamed_in_the_sidebar_shows_its_name_everywhere_keeps_the_real_host_in_the_tooltip_and_persists(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let (ws, cx, _) = connect(cx, &env, "/");
    assert_eq!((badge_label(cx).as_deref(), active_tab_title(&ws, cx).as_str()), (Some("srv.test, SFTP"), "srv.test"));

    rename_server(&ws, cx, &format!("sftp-{ID}"), "NAS");
    assert_eq!(badge_label(cx).as_deref(), Some("NAS, SFTP"));
    assert_eq!(active_tab_title(&ws, cx), "NAS", "the tab at the server's root");
    let badge_tip = find(cx, ("crumbs-sftp", 0usize)).and_then(|b| b.description().map(str::to_owned));
    assert_eq!(badge_tip.as_deref(), Some(ID), "the badge's tooltip names the real host");
    assert_eq!(sidebar_tooltip(cx, "NAS (SFTP)").as_deref(), Some(ID), "so does the sidebar row's");
    refocus(&ws, cx);
    keys(&ws, cx, "cmd-l");
    assert_eq!(ws.read_with(cx, |w, cx| w.path_input.read(cx).value().to_string()), "/", "the path stays the real one");
    keys(&ws, cx, "escape");

    settle_until(&ws, cx, "servers.json", |_| servers_json(&env).contains(r#""NAS""#));
    cx.update(|_, cx| cx.set_global(ServerStore(Servers::load())));
    assert_eq!(badge_label(cx).as_deref(), Some("NAS, SFTP"), "the name is read back from servers.json");

    rename_server(&ws, cx, &format!("sftp-{ID}"), "");
    assert_eq!(badge_label(cx).as_deref(), Some("srv.test, SFTP"), "a cleared name shows the host again");
    assert_eq!(active_tab_title(&ws, cx), "srv.test");
    assert!(menu_item(cx, "srv.test (SFTP)").is_some() && menu_item(cx, "NAS (SFTP)").is_none(), "the sidebar row too");
    settle_until(&ws, cx, "servers.json", |_| !servers_json(&env).contains("alias"));
}

#[gpui_kit::test]
fn t389_a_saved_server_renamed_in_the_sidebar_shows_its_name_there_and_in_the_recent_list(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let saved = r#"{"entries":[{"url":"sftp://me@192.168.1.20:22","name":"192.168.1.20","saved":true}]}"#;
    std::fs::write(env.root.join("data/servers.json"), saved).unwrap();
    let (ws, cx) = open(cx, &env);
    let row = "net-saved-sftp://me@192.168.1.20:22";

    rename_server(&ws, cx, row, "NAS");
    let tip = sidebar_tooltip(cx, "NAS, saved server, not connected. Click to connect.");
    assert_eq!(tip.as_deref(), Some("sftp://me@192.168.1.20:22"), "the real address stays in the tooltip");

    refocus(&ws, cx);
    keys(&ws, cx, "cmd-shift-k");
    let recent = find(cx, "server-row-sftp://me@192.168.1.20:22").and_then(|r| r.label().map(str::to_owned));
    assert_eq!(recent.as_deref(), Some("NAS, sftp://me@192.168.1.20:22, saved"));
    keys(&ws, cx, "escape");
    finish_dialog_exit(cx);

    let server = Arc::new(Server { remote: Remote::new(), connects: AtomicUsize::new(0) });
    cx.update(|_, cx| cx.set_global(ConnectorSeam(server)));
    click(&ws, cx, row);
    let root = virtual_path("me@192.168.1.20:22", Path::new("/"));
    settle_until(&ws, cx, "the connection", |cx| is_virtual(&location(&ws, cx)));
    ws.update(cx, |w, cx| w.navigate(root, cx));
    settle(&ws, cx);
    assert_eq!((badge_label(cx).as_deref(), active_tab_title(&ws, cx).as_str()), (Some("NAS, SFTP"), "NAS"));
}

#[gpui_kit::test]
fn t389_a_server_favorite_shows_the_name_and_renames_the_server(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let (ws, cx, _) = connect(cx, &env, "/");
    ws.update(cx, |w, cx| w.add_favorite(cx));
    let favorite = format!("fav-{}", remote("/").display());
    let favorite_label = |cx: &mut VisualTestContext| find(cx, favorite.clone()).and_then(|f| f.label().map(str::to_owned));
    assert_eq!(favorite_label(cx).as_deref(), Some("srv.test"), "the label, not the connection id");

    rename_server(&ws, cx, &favorite, "NAS");
    assert_eq!(favorite_label(cx).as_deref(), Some("NAS"));
    assert_eq!(badge_label(cx).as_deref(), Some("NAS, SFTP"));
    assert!(menu_item(cx, "NAS (SFTP)").is_some(), "the connection's sidebar row");

    let address = cx.update(|_, cx| crate::ui::remote::known(ID, cx).address);
    cx.update(|_, cx| crate::ui::remote::connect::update_servers(cx, |servers| servers.remove(&address)));
    rename_server(&ws, cx, &favorite, "Other");
    assert_eq!(status(&ws, cx), "This server is not in the recent list any more", "a removed entry is not renamed silently");
}

#[gpui_kit::test]
fn nw101_the_remove_alert_of_a_server_favorite_names_the_servers_alias(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let (ws, cx, _) = connect(cx, &env, "/");
    ws.update(cx, |w, cx| w.add_favorite(cx));
    rename_server(&ws, cx, &format!("fav-{}", remote("/").display()), "NAS");

    // The alert title and the x's label are built from the same name; only the label is observable.
    let x = format!("fav-rm-{}", remote("/").display());
    assert_eq!(find(cx, x.clone()).and_then(|x| x.label().map(str::to_owned)), Some(label_remove_favorite("NAS")));
    let at = cx.debug_bounds(x.leak()).expect("the x is painted").center();
    cx.simulate_click(at, Modifiers::none());
    settle(&ws, cx);
    assert!(dialog_open(cx), "the x asks first");
}

#[gpui_kit::test]
fn t389_a_restored_tab_of_an_ssh_config_host_shows_the_servers_name(cx: &mut TestAppContext) {
    let _env = Env::new(&[]);
    let id = "me@box-restored.test:22";
    let kept = format!(r#"{{"entries":[{{"url":"sftp://mybox","name":"mybox","saved":true,"alias":"Box","connection":"{id}"}}]}}"#);
    storage::save("servers", &serde_json::from_str::<Servers>(&kept).unwrap()).unwrap();
    let tab = SessionTab { location: virtual_path(id, Path::new("/")), view: ViewMode::List, sort: Sort::default(), color: None };
    let session = Session { panes: vec![SessionPane { tabs: vec![tab], active: 0 }], active_pane: 0, filters: Default::default() };
    storage::save("session", &session).unwrap();
    storage::save("settings", &Settings { start: StartMode::LastSession, ..Settings::default() }).unwrap();

    let (ws, cx) = start(cx);
    settle_until(&ws, cx, "the error row", |cx| row_error(cx).is_some());
    assert_eq!((badge_label(cx).as_deref(), active_tab_title(&ws, cx).as_str()), (Some("Box, SFTP"), "Box"));
    assert_eq!(cx.update(|_, cx| crate::ui::remote::known(id, cx).address), "sftp://mybox", "Reconnect uses the kept address");
}

#[gpui_kit::test]
fn t389_the_name_typed_in_connect_to_server_is_kept_once_it_connects(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let (ws, cx, _) = connect(cx, &env, HOME);
    keys(&ws, cx, "cmd-shift-k");
    assert!(menu_item(cx, "Server name").is_none(), "no name field for an smb:// address");
    keys(&ws, cx, "cmd-a backspace");
    cx.simulate_input("sftp://me@srv.test");
    keys(&ws, cx, "tab");
    cx.simulate_input("  Box ");
    keys(&ws, cx, "enter");
    settle_until(&ws, cx, "the name", |cx| badge_label(cx).as_deref() == Some("Box, SFTP"));
    assert_eq!(
        cx.update(|_, cx| cx.global::<ServerStore>().0.alias_for("sftp://me@srv.test:22").map(str::to_owned)).as_deref(),
        Some("Box")
    );
}

fn undo_steps(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> usize {
    ws.read_with(cx, |w, _| w.undo_stack.len())
}

/// Opens the name dialog with `keystrokes` and types `name` over the preselected one.
fn type_name(ws: &Entity<Workspace>, cx: &mut VisualTestContext, keystrokes: &str, name: &str) {
    keys(ws, cx, keystrokes);
    assert!(dialog_open(cx), "{keystrokes} asks for the name");
    keys(ws, cx, "cmd-a backspace");
    cx.simulate_input(name);
}

#[gpui_kit::test]
fn nw99_new_folder_asks_for_the_name_and_rename_works_on_the_server_both_update_the_listing_without_undo(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let (ws, cx, server) = connect(cx, &env, HOME);
    let before = server.remote.paths();

    type_name(&ws, cx, "cmd-shift-n", "made");
    keys(&ws, cx, "escape");
    finish_dialog_exit(cx);
    assert_eq!(server.remote.paths(), before, "a cancelled New Folder creates nothing");

    refocus(&ws, cx);
    type_name(&ws, cx, "cmd-shift-n", "a/b");
    keys(&ws, cx, "enter");
    assert!(dialog_open(cx), "a refused name keeps the dialog open");
    assert_eq!(name_problem(cx).as_deref(), Some("A name can’t contain “/”"), "the dialog says why");
    keys(&ws, cx, "cmd-a backspace");
    cx.simulate_input("made");
    keys(&ws, cx, "enter");
    settle_until(&ws, cx, "the new folder", |cx| names(&ws, cx).contains(&"made".to_owned()));
    assert!(server.remote.paths().contains(&PathBuf::from("/home/me/made")));
    assert_eq!(ws.read_with(cx, |w, _| w.tab().selection.iter().cloned().collect::<Vec<_>>()), [remote("/home/me/made")]);

    finish_dialog_exit(cx);
    refocus(&ws, cx);
    select(&ws, cx, &remote("/home/me/notes.txt"));
    type_name(&ws, cx, "enter", "renamed.txt");
    keys(&ws, cx, "enter");
    settle_until(&ws, cx, "the renamed file", |cx| names(&ws, cx) == ["docs", "made", "renamed.txt"]);
    assert!(server.remote.paths().contains(&PathBuf::from("/home/me/renamed.txt")));
    assert_eq!(undo_steps(&ws, cx), 0, "nothing on a server can be undone");
}

#[gpui_kit::test]
fn nw99_a_failing_rename_on_a_server_shows_the_error_by_its_address_and_leaves_the_listing_unchanged(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let (ws, cx, server) = connect(cx, &env, HOME);
    let before = server.remote.paths();
    select(&ws, cx, &remote("/home/me/notes.txt"));
    type_name(&ws, cx, "enter", "docs");
    keys(&ws, cx, "enter");
    settle_until(&ws, cx, "the error", |cx| !status(&ws, cx).is_empty());
    assert_eq!(status(&ws, cx), "1 failed: sftp://me@srv.test/home/me/notes.txt: entity already exists");
    assert_eq!((names(&ws, cx), server.remote.paths()), (vec!["docs".to_owned(), "notes.txt".to_owned()], before));
}

#[gpui_kit::test]
fn nw99_delete_asks_with_the_count_closing_deletes_nothing_and_delete_removes_a_link_but_not_its_target(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let (ws, cx, server) = connect(cx, &env, HOME);
    {
        let mut tree = server.remote.tree.lock().unwrap();
        tree.insert("/home/me/docs/link".into(), Kind::Symlink { to_dir: true, broken: false });
        // Listed under the link only if it were followed.
        tree.insert("/home/me/docs/link/inner.txt".into(), Kind::File);
    }
    let before = server.remote.paths();
    let ask = |ws: &Entity<Workspace>, cx: &mut VisualTestContext| {
        refocus(ws, cx);
        select(ws, cx, &remote("/home/me/docs"));
        keys(ws, cx, "cmd-backspace");
        assert!(dialog_open(cx), "Delete asks first");
        settle_until(ws, cx, "the count", |cx| {
            find(cx, "delete-text").and_then(|t| t.label().map(str::to_owned)) != Some("Counting the items…".into())
        });
    };

    ask(&ws, cx);
    let text = find(cx, "delete-text").and_then(|t| t.label().map(str::to_owned));
    assert_eq!(
        text.as_deref(),
        Some("There is no Trash here: 3 items will be deleted. This cannot be undone."),
        "docs, a.txt and the link"
    );
    keys(&ws, cx, "escape");
    assert!(!dialog_open(cx), "escape closes the dialog");
    finish_dialog_exit(cx);
    assert_eq!(server.remote.paths(), before, "escape deletes nothing");
    ask(&ws, cx);
    click(&ws, cx, "delete-cancel");
    finish_dialog_exit(cx);
    assert_eq!(server.remote.paths(), before, "Cancel deletes nothing");

    ask(&ws, cx);
    keys(&ws, cx, "enter");
    settle_until(&ws, cx, "the deleted folder", |cx| names(&ws, cx) == ["notes.txt"]);
    assert!(!dialog_open(cx), "Return deletes and closes the dialog (NW-103)");
    let left: Vec<PathBuf> = server.remote.paths().into_iter().filter(|p| p.starts_with("/home/me/docs")).collect();
    assert_eq!(left, [PathBuf::from("/home/me/docs/link/inner.txt")], "the link went, what it points to stays");
    assert_eq!((status(&ws, cx), undo_steps(&ws, cx)), ("Done".to_owned(), 0));
}

/// Connects at the server's root and asks to delete `SLOW`, whose count waits for `Remote::hold`.
fn ask_held_count<'a>(cx: &'a mut TestAppContext, env: &Env) -> (Entity<Workspace>, &'a mut VisualTestContext, Arc<Server>) {
    let (ws, cx, server) = connect(cx, env, "/");
    select(&ws, cx, &remote(SLOW));
    keys(&ws, cx, "cmd-backspace");
    assert_eq!(delete_text(cx).as_deref(), Some("Counting the items…"));
    (ws, cx, server)
}

#[gpui_kit::test]
fn nw103_return_while_counting_queues_the_delete_which_starts_once_the_count_ends(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let (ws, cx, server) = ask_held_count(cx, &env);

    keys(&ws, cx, "enter");
    assert_eq!(delete_text(cx).as_deref(), Some("Deleting…"));
    assert!(dialog_open(cx), "the dialog waits for the count");
    assert!(server.remote.paths().contains(&PathBuf::from(SLOW)), "nothing goes before the count ends");

    server.remote.hold.store(false, Ordering::SeqCst);
    settle_until(&ws, cx, "the queued delete", |_| !server.remote.paths().contains(&PathBuf::from(SLOW)));
    settle_until(&ws, cx, "the dialog closed", |cx| !dialog_open(cx));
}

#[gpui_kit::test]
fn nw103_escape_after_a_queueing_return_deletes_nothing(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let (ws, cx, server) = ask_held_count(cx, &env);
    let before = server.remote.paths();

    keys(&ws, cx, "enter");
    keys(&ws, cx, "escape");
    assert!(!dialog_open(cx));
    server.remote.hold.store(false, Ordering::SeqCst);
    finish_dialog_exit(cx);
    settle(&ws, cx);
    assert_eq!(server.remote.paths(), before);
    assert_eq!(server.remote.removes.load(Ordering::SeqCst), 0);
}

#[gpui_kit::test]
fn nw103_return_on_a_failed_count_deletes_nothing_and_keeps_the_dialog_open(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let (ws, cx, server) = connect(cx, &env, "/");
    server.remote.tree.lock().unwrap().insert(LOCKED.into(), Kind::Dir);
    keys(&ws, cx, "cmd-r");
    settle_until(&ws, cx, "the locked folder listed", |cx| names(&ws, cx).contains(&"locked".to_owned()));
    let before = server.remote.paths();
    select(&ws, cx, &remote(LOCKED));
    keys(&ws, cx, "cmd-backspace");
    settle_until(&ws, cx, "the failed count", |cx| delete_text(cx).is_some_and(|t| t.starts_with("Could not count")));

    keys(&ws, cx, "enter");
    assert!(dialog_open(cx), "Return does nothing on a failed count");
    assert_eq!(server.remote.paths(), before);
}

/// Asks to delete `path` (listed in the shown folder) with a count that waits, and presses Return.
fn queue_delete_on_held_count(ws: &Entity<Workspace>, cx: &mut VisualTestContext, server: &Server, path: &str) {
    select(ws, cx, &remote(path));
    server.remote.hold_metadata.store(true, Ordering::SeqCst);
    keys(ws, cx, "cmd-backspace");
    keys(ws, cx, "enter");
    assert_eq!(delete_text(cx).as_deref(), Some("Deleting…"), "Return queues the delete");
}

#[gpui_kit::test]
fn nw103_a_queued_delete_whose_count_finds_nothing_closes_the_dialog_and_deletes_nothing(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let (ws, cx, server) = connect(cx, &env, HOME);
    queue_delete_on_held_count(&ws, cx, &server, "/home/me/notes.txt");

    server.remote.tree.lock().unwrap().remove(Path::new("/home/me/notes.txt"));
    server.remote.hold_metadata.store(false, Ordering::SeqCst);
    settle_until(&ws, cx, "the dialog closed", |cx| !dialog_open(cx));
    assert_eq!(server.remote.removes.load(Ordering::SeqCst), 0);
}

#[gpui_kit::test]
fn nw103_a_queued_delete_whose_count_fails_deletes_nothing_and_shows_the_error(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let (ws, cx, server) = connect(cx, &env, "/");
    server.remote.tree.lock().unwrap().insert(LOCKED.into(), Kind::Dir);
    keys(&ws, cx, "cmd-r");
    settle_until(&ws, cx, "the locked folder listed", |cx| names(&ws, cx).contains(&"locked".to_owned()));
    let before = server.remote.paths();
    queue_delete_on_held_count(&ws, cx, &server, LOCKED);

    server.remote.hold_metadata.store(false, Ordering::SeqCst);
    settle_until(&ws, cx, "the failed count", |cx| delete_text(cx).is_some_and(|t| t.starts_with("Could not count")));
    assert!(dialog_open(cx), "the error stays in the dialog");
    assert_eq!(server.remote.paths(), before);
    assert_eq!(server.remote.removes.load(Ordering::SeqCst), 0);
}

#[gpui_kit::test]
fn nw103_return_twice_on_the_counted_dialog_runs_one_delete(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let (ws, cx, server) = connect(cx, &env, HOME);
    ask_delete(&ws, cx, "/home/me/notes.txt");
    cx.simulate_keystrokes("enter enter");
    settle_until(&ws, cx, "the deleted file", |cx| names(&ws, cx) == ["docs"]);
    assert!(!dialog_open(cx));
    assert_eq!(server.remote.removes.load(Ordering::SeqCst), 1, "one remove for one item");
    assert_eq!(status(&ws, cx), "Done", "no failure from a second delete");
}

#[gpui_kit::test]
fn q455_on_a_server_the_trash_items_read_delete_and_open_the_delete_dialog(cx: &mut TestAppContext) {
    let env = Env::new(&["local.txt"]);
    let (ws, cx, _) = connect(cx, &env, HOME);
    let bar_trash = |cx: &mut VisualTestContext| find(cx, "sel-trash").and_then(|b| b.label().map(str::to_owned));
    let palette_rows = |ws: &Entity<Workspace>, cx: &mut VisualTestContext, query: &str| {
        keys(ws, cx, "cmd-k");
        cx.simulate_input(query);
        let shown = rows(cx);
        cx.update(|window, cx| window.close_dialog(cx));
        finish_dialog_exit(cx);
        refocus(ws, cx);
        shown
    };
    let palette_trash =
        |ws: &Entity<Workspace>, cx: &mut VisualTestContext| (palette_rows(ws, cx, "trash"), palette_rows(ws, cx, "delete"));

    select(&ws, cx, &remote("/home/me/notes.txt"));
    assert_eq!(bar_trash(cx).as_deref(), Some("Delete notes.txt…"));
    right_click_row(&ws, cx, "notes.txt");
    assert!(menu_item(cx, "Move to Trash").is_none(), "no Trash item on a server");
    choose(&ws, cx, "Delete…");
    assert!(dialog_open(cx), "Delete… asks first");
    assert!(delete_text(cx).is_some(), "the remote delete dialog");
    keys(&ws, cx, "escape");
    finish_dialog_exit(cx);
    let (trash, delete) = palette_trash(&ws, cx);
    assert!(!trash.contains(&"Move to Trash".to_owned()) && delete.contains(&"Delete…".to_owned()), "{trash:?} {delete:?}");

    ws.update(cx, |w, cx| w.navigate(env.work(), cx));
    settle(&ws, cx);
    select(&ws, cx, &env.work().join("local.txt"));
    assert_eq!(bar_trash(cx).as_deref(), Some("Trash local.txt"));
    right_click_row(&ws, cx, "local.txt");
    assert!(menu_item(cx, "Move to Trash").is_some() && menu_item(cx, "Delete…").is_none(), "a local folder keeps Move to Trash");
    keys(&ws, cx, "escape");
    let (trash, delete) = palette_trash(&ws, cx);
    assert!(trash.contains(&"Move to Trash".to_owned()) && !delete.contains(&"Delete…".to_owned()), "{trash:?} {delete:?}");
}

fn ssh_programs() -> Vec<Vec<String>> {
    let programs = crate::terminal_view::test_pty::PROGRAMS.lock().unwrap().clone();
    programs.iter().map(|argv| argv.iter().map(|arg| arg.to_string_lossy().into_owned()).collect()).collect()
}

#[gpui_kit::test]
fn t390_open_in_terminal_and_the_header_button_open_an_ssh_session_in_the_shown_folder(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let (ws, cx, server) = connect(cx, &env, "/home/me/docs");
    server.remote.tree.lock().unwrap().insert("/home/me/a!b".into(), Kind::Dir);
    rename_server(&ws, cx, &format!("sftp-{ID}"), "NAS");
    refocus(&ws, cx);
    let expected: Vec<String> =
        ["/usr/bin/ssh", "-t", "-p", "22", "me@srv.test", r#"cd -- '/home/me/docs'; exec "$SHELL" -l"#].map(str::to_owned).to_vec();
    let opened = || ssh_programs().into_iter().filter(|argv| *argv == expected).count();
    let before = opened();

    // No terminal app is set: on a server the entry still shows, named after what it opens.
    right_click_row(&ws, cx, "a.txt");
    choose(&ws, cx, "SSH to NAS");
    settle_until(&ws, cx, "the ssh session", |_| opened() == before + 1);
    let panel = ws.read_with(cx, |w, _| w.terminal.clone().expect("the terminal opened"));
    settle_until(&ws, cx, "its tab", |cx| panel.read_with(cx, |p, _| p.session_count()) == 1);
    let tab = find(cx, ("terminal-tab", 1u64)).and_then(|t| t.label().map(str::to_owned));
    assert_eq!(tab.as_deref(), Some("Session 1, ssh NAS"), "the ssh session is the only one: no local shell before it");
    assert_eq!(status(&ws, cx), "", "not refused");

    let button = find(cx, "terminal-ssh").and_then(|b| b.label().map(str::to_owned));
    assert_eq!(button.as_deref(), Some("SSH to NAS"));
    click(&ws, cx, "terminal-ssh");
    settle_until(&ws, cx, "a second ssh session", |cx| opened() == before + 2 && panel.read_with(cx, |p, _| p.session_count()) == 2);

    crate::terminal_view::test_pty::WRITES.lock().unwrap().clear();
    ws.update(cx, |w, cx| w.navigate(remote("/home/me/a!b"), cx));
    settle_until(&ws, cx, "the browser in a!b", |cx| location(&ws, cx) == remote("/home/me/a!b"));
    let writes = crate::terminal_view::test_pty::WRITES.lock().unwrap().clone();
    assert_eq!(writes, Vec::<Vec<u8>>::new(), "a browser move types nothing into the ssh session");

    let sessions = ssh_programs().len();
    click(&ws, cx, "terminal-ssh");
    settle_until(&ws, cx, "a third ssh session", |cx| panel.read_with(cx, |p, _| p.session_count()) == 3);
    let started = ssh_programs().split_off(sessions);
    assert_eq!(started, [["/usr/bin/ssh", "-t", "-p", "22", "me@srv.test"].map(str::to_owned).to_vec()], "no cd for a!b");
    let note = panel.read_with(cx, |p, _| p.header_note().map(str::to_owned));
    assert_eq!(note.as_deref(), Some(UNSAFE_FOLDER), "the header says why the session starts in the home folder");

    ws.update(cx, |w, cx| w.navigate(env.work(), cx));
    settle(&ws, cx);
    assert!(find(cx, "terminal-ssh").is_none(), "no ssh button for a local folder");
}

fn delete_text(cx: &mut VisualTestContext) -> Option<String> {
    find(cx, "delete-text").and_then(|t| t.label().map(str::to_owned))
}

/// Selects `path`, asks to delete it and waits for the count.
fn ask_delete(ws: &Entity<Workspace>, cx: &mut VisualTestContext, path: &str) {
    select(ws, cx, &remote(path));
    keys(ws, cx, "cmd-backspace");
    assert!(dialog_open(cx), "Delete asks first");
    settle_until(ws, cx, "the count", |cx| delete_text(cx).as_deref() != Some("Counting the items…"));
}

/// Asks to delete `docs` (a.txt in it) and clicks Delete while removes wait; returns once the
/// first remove waits.
fn start_held_delete(ws: &Entity<Workspace>, cx: &mut VisualTestContext, server: &Server) {
    server.remote.hold_removes.store(true, Ordering::SeqCst);
    ask_delete(ws, cx, "/home/me/docs");
    click(ws, cx, "delete-confirm");
    settle_until(ws, cx, "the first remove", |_| server.remote.removes.load(Ordering::SeqCst) == 1);
}

/// Another dialog, as a transfer's conflict question opening meanwhile.
fn open_dialog_on_top(cx: &mut VisualTestContext) {
    use gpui_kit::*;
    cx.update(|window, cx| window.open_dialog(cx, |dialog, _, _| dialog.child(div().id("on-top").test_support())));
}

#[gpui_kit::test]
fn nw99_a_second_click_on_delete_does_nothing_and_the_finished_delete_closes_only_its_own_dialog(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let (ws, cx, server) = connect(cx, &env, HOME);
    server.remote.hold_removes.store(true, Ordering::SeqCst);
    ask_delete(&ws, cx, "/home/me/docs");
    // Two clicks in one update, so no frame is drawn between them.
    let position = find(cx, "delete-confirm").expect("the Delete button").bounds().center();
    cx.update(|window, cx| {
        for _ in 0..2 {
            let down =
                MouseDownEvent { button: MouseButton::Left, position, modifiers: Modifiers::none(), click_count: 1, first_mouse: false };
            window.dispatch_event(PlatformInput::MouseDown(down), cx);
            let up = MouseUpEvent { button: MouseButton::Left, position, modifiers: Modifiers::none(), click_count: 1 };
            window.dispatch_event(PlatformInput::MouseUp(up), cx);
        }
    });
    settle_until(&ws, cx, "the first remove", |_| server.remote.removes.load(Ordering::SeqCst) >= 1);
    assert_eq!(delete_text(cx).as_deref(), Some("Deleting…"));
    assert_eq!(server.remote.removes.load(Ordering::SeqCst), 1, "one delete runs");

    open_dialog_on_top(cx);
    cx.executor().advance_clock(IDLE_LIMIT + Duration::from_secs(1));
    settle(&ws, cx);
    assert!(sidebar_row(cx).is_some(), "a running delete keeps its connection open");

    server.remote.hold_removes.store(false, Ordering::SeqCst);
    settle_until(&ws, cx, "the deleted folder", |cx| names(&ws, cx) == ["notes.txt"]);
    assert_eq!(server.remote.removes.load(Ordering::SeqCst), 2, "a.txt and docs, by one delete");
    finish_dialog_exit(cx);
    assert!(find(cx, "on-top").is_some(), "the dialog opened on top stays open");

    cx.update(|window, cx| window.close_dialog(cx));
    finish_dialog_exit(cx);
    settle(&ws, cx);
    finish_dialog_exit(cx);
    assert!(!dialog_open(cx), "the delete dialog closes once it is on top again");
    assert_eq!(status(&ws, cx), "Done");
}

#[gpui_kit::test]
fn nw99_closing_the_dialog_stops_a_running_delete_and_says_how_far_it_got(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let (ws, cx, server) = connect(cx, &env, HOME);
    server.remote.tree.lock().unwrap().remove(Path::new("/home/me/notes.txt"));
    ask_delete(&ws, cx, "/home/me/notes.txt");
    assert_eq!(delete_text(cx).as_deref(), Some("Nothing to delete"), "the item is gone already");
    click(&ws, cx, "delete-confirm");
    assert_eq!((delete_text(cx).as_deref(), server.remote.removes.load(Ordering::SeqCst)), (Some("Nothing to delete"), 0));
    keys(&ws, cx, "escape");
    finish_dialog_exit(cx);

    refocus(&ws, cx);
    start_held_delete(&ws, cx, &server);
    keys(&ws, cx, "escape");
    finish_dialog_exit(cx);
    server.remote.hold_removes.store(false, Ordering::SeqCst);
    settle_until(&ws, cx, "the stop", |cx| !status(&ws, cx).is_empty());
    assert_eq!(status(&ws, cx), "Delete stopped after 1 of 2 items");
    let left: Vec<PathBuf> = server.remote.paths().into_iter().filter(|p| p.starts_with("/home/me/docs")).collect();
    assert_eq!(left, [PathBuf::from("/home/me/docs")], "a.txt went, the folder stays");
}

#[gpui_kit::test]
fn nw99_a_disconnect_during_a_delete_stops_it_as_connection_lost(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let (ws, cx, server) = connect(cx, &env, HOME);
    start_held_delete(&ws, cx, &server);
    cx.update(|_, cx| crate::ui::remote::disconnect(ID.into(), cx));
    settle(&ws, cx);
    server.remote.hold_removes.store(false, Ordering::SeqCst);
    settle_until(&ws, cx, "the failure", |cx| !status(&ws, cx).is_empty());
    assert_eq!(status(&ws, cx), format!("1 failed: sftp://me@srv.test/home/me/docs: {CONNECTION_LOST}"));
    assert_eq!(server.remote.removes.load(Ordering::SeqCst), 1, "nothing removed after the disconnect");
    finish_dialog_exit(cx);
    assert!(!dialog_open(cx));
}
