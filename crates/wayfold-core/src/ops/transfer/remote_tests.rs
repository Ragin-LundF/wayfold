//! NW-98: the remote worker, against an in-memory server (`MemFs`, always runs) and the sshd
//! fixture (skipped when sshd cannot run here).

use super::*;
use crate::fs::{Entry, FileSystem, Kind, Meta, NewFile, Visibility, register_remote, unregister_remote, virtual_path};
use crate::ops::journal::TEMP_PREFIX;
use crate::ops::{ItemOutcome, ItemResult};
use crate::pool::CancelToken;
use crate::sftp::client::CONNECTION_LOST;
use crate::sftp::testserver::Sshd;
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs;
use std::io::{self, Cursor, Read, Write};
use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _, symlink};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Clone)]
enum Node {
    Dir,
    File(Arc<Mutex<Vec<u8>>>),
    Link(PathBuf),
}

/// A node with its modification time and permission bits.
type Stored = (Node, Option<SystemTime>, Option<u32>);

/// An in-memory server: a map of remote path to node, with times and modes. `odd_names` are added
/// to the listing of their folder as a hostile server would send them; a file at `endless` never
/// ends when read; another client creates `clash_on_rename` just before a rename onto it.
#[derive(Default)]
struct MemFs {
    nodes: Mutex<BTreeMap<PathBuf, Stored>>,
    odd_names: Mutex<Vec<(PathBuf, &'static str)>>,
    endless: Mutex<Option<PathBuf>>,
    clash_on_rename: Mutex<Option<PathBuf>>,
}

fn not_found() -> io::Error {
    io::ErrorKind::NotFound.into()
}

impl MemFs {
    fn with(paths: &[(&str, Option<&[u8]>)]) -> Arc<Self> {
        let fs = Self::default();
        for (path, data) in paths {
            let node = data.map_or(Node::Dir, |d| Node::File(Arc::new(Mutex::new(d.to_vec()))));
            fs.nodes.lock().unwrap().insert(PathBuf::from(path), (node, None, None));
        }
        Arc::new(fs)
    }

    fn read(&self, path: &str) -> Option<Vec<u8>> {
        match self.nodes.lock().unwrap().get(Path::new(path)) {
            Some((Node::File(data), ..)) => Some(data.lock().unwrap().clone()),
            _ => None,
        }
    }

    fn paths(&self) -> Vec<PathBuf> {
        self.nodes.lock().unwrap().keys().cloned().collect()
    }

    fn times_and_mode(&self, path: &str) -> (Option<SystemTime>, Option<u32>) {
        let nodes = self.nodes.lock().unwrap();
        let (_, time, mode) = nodes.get(Path::new(path)).unwrap();
        (*time, *mode)
    }

    fn is_dir(&self, path: &Path) -> bool {
        matches!(self.nodes.lock().unwrap().get(path), Some((Node::Dir, ..)))
    }

    /// `path` with a link among the folders above it replaced by its target, as a server's file
    /// system resolves it (one link deep).
    fn follow_folders(&self, path: &Path) -> PathBuf {
        let nodes = self.nodes.lock().unwrap();
        for above in path.ancestors().skip(1) {
            if let Some((Node::Link(target), ..)) = nodes.get(above) {
                return target.join(path.strip_prefix(above).unwrap());
            }
        }
        path.to_path_buf()
    }

    fn insert_new(&self, path: &Path, node: Node) -> io::Result<()> {
        if !path.parent().is_some_and(|p| self.is_dir(p)) {
            return Err(not_found());
        }
        let mut nodes = self.nodes.lock().unwrap();
        if nodes.contains_key(path) {
            return Err(io::ErrorKind::AlreadyExists.into());
        }
        nodes.insert(path.to_path_buf(), (node, None, None));
        Ok(())
    }
}

struct MemWriter(Arc<Mutex<Vec<u8>>>);

impl Write for MemWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl NewFile for MemWriter {
    fn commit(self: Box<Self>) -> io::Result<()> {
        Ok(())
    }
}

fn entry(path: PathBuf, name: OsString, kind: Kind) -> Entry {
    Entry { path, name, kind, size: None, modified: None, visibility: Visibility::Normal, error: None, tags: vec![] }
}

fn kind_of(node: &Node) -> Kind {
    match node {
        Node::Dir => Kind::Dir,
        Node::File(_) => Kind::File,
        Node::Link(_) => Kind::Symlink { to_dir: false, broken: false },
    }
}

impl FileSystem for MemFs {
    fn list_dir(&self, dir: &Path, _cancel: &CancelToken, on_batch: &mut dyn FnMut(Vec<Entry>) -> bool) -> io::Result<()> {
        if !self.is_dir(dir) {
            return Err(not_found());
        }
        let nodes = self.nodes.lock().unwrap();
        let mut batch: Vec<Entry> = nodes
            .iter()
            .filter(|(p, _)| p.parent() == Some(dir))
            .map(|(p, (node, ..))| {
                let size = if let Node::File(data) = node { Some(data.lock().unwrap().len() as u64) } else { None };
                Entry { size, ..entry(p.clone(), p.file_name().unwrap().to_os_string(), kind_of(node)) }
            })
            .collect();
        for (_, name) in self.odd_names.lock().unwrap().iter().filter(|(d, _)| d == dir) {
            batch.push(entry(dir.join(name), OsString::from(name), Kind::File));
        }
        on_batch(batch);
        Ok(())
    }

    fn stat(&self, path: &Path) -> Entry {
        let kind = self.metadata(path).map_or(Kind::Other, |m| m.kind);
        entry(path.to_path_buf(), path.file_name().unwrap_or_default().to_os_string(), kind)
    }

    fn metadata(&self, path: &Path) -> io::Result<Meta> {
        let nodes = self.nodes.lock().unwrap();
        let (node, modified, mode) = nodes.get(path).ok_or_else(not_found)?;
        let len = if let Node::File(data) = node { data.lock().unwrap().len() as u64 } else { 0 };
        Ok(Meta { kind: kind_of(node), len, modified: *modified, mode: *mode })
    }

    fn open_file(&self, path: &Path) -> io::Result<Box<dyn Read + Send>> {
        if self.endless.lock().unwrap().as_deref() == Some(path) {
            return Ok(Box::new(io::repeat(7)));
        }
        match self.nodes.lock().unwrap().get(path) {
            Some((Node::File(data), ..)) => Ok(Box::new(Cursor::new(data.lock().unwrap().clone()))),
            _ => Err(not_found()),
        }
    }

    fn create_file(&self, path: &Path) -> io::Result<Box<dyn NewFile>> {
        let data = Arc::new(Mutex::new(Vec::new()));
        self.insert_new(path, Node::File(data.clone()))?;
        Ok(Box::new(MemWriter(data)))
    }

    fn create_dir(&self, path: &Path) -> io::Result<()> {
        self.insert_new(path, Node::Dir)
    }

    fn create_dir_mode(&self, path: &Path, mode: u32) -> io::Result<()> {
        self.insert_new(path, Node::Dir)?;
        self.set_times_and_mode(path, None, Some(mode))
    }

    fn rename_new(&self, from: &Path, to: &Path) -> io::Result<()> {
        if self.clash_on_rename.lock().unwrap().take_if(|p| p == to).is_some() {
            self.insert_new(to, Node::File(Arc::new(Mutex::new(b"theirs".to_vec()))))?;
        }
        let mut nodes = self.nodes.lock().unwrap();
        if nodes.contains_key(to) {
            return Err(io::ErrorKind::AlreadyExists.into());
        }
        let moved: Vec<PathBuf> = nodes.keys().filter(|p| p.starts_with(from)).cloned().collect();
        if moved.is_empty() {
            return Err(not_found());
        }
        for old in moved {
            let node = nodes.remove(&old).unwrap();
            nodes.insert(to.join(old.strip_prefix(from).unwrap()), node);
        }
        Ok(())
    }

    fn remove_file(&self, path: &Path) -> io::Result<()> {
        let path = &self.follow_folders(path);
        let mut nodes = self.nodes.lock().unwrap();
        match nodes.get(path) {
            Some((Node::Dir, ..)) => Err(io::Error::other("is a folder")),
            Some(_) => nodes.remove(path).map(drop).ok_or_else(not_found),
            None => Err(not_found()),
        }
    }

    fn remove_dir(&self, path: &Path) -> io::Result<()> {
        let path = &self.follow_folders(path);
        let mut nodes = self.nodes.lock().unwrap();
        if nodes.keys().any(|p| p.parent() == Some(path)) {
            return Err(io::Error::other("folder not empty"));
        }
        nodes.remove(path).map(drop).ok_or_else(not_found)
    }

    fn read_link(&self, path: &Path) -> io::Result<PathBuf> {
        match self.nodes.lock().unwrap().get(path) {
            Some((Node::Link(target), ..)) => Ok(target.clone()),
            _ => Err(io::Error::other("not a link")),
        }
    }

    fn set_times_and_mode(&self, path: &Path, modified: Option<SystemTime>, mode: Option<u32>) -> io::Result<()> {
        let mut nodes = self.nodes.lock().unwrap();
        let (_, time, bits) = nodes.get_mut(path).ok_or_else(not_found)?;
        *time = modified.or(*time);
        *bits = mode.or(*bits);
        Ok(())
    }
}

/// Registered for one test under its own id (the registry is process-wide); unregistered on drop.
struct Server {
    id: &'static str,
    fs: Arc<MemFs>,
}

impl Server {
    fn new(id: &'static str, fs: Arc<MemFs>) -> Self {
        register_remote(id, fs.clone()).unwrap();
        Self { id, fs }
    }

    fn path(&self, remote: &str) -> PathBuf {
        virtual_path(self.id, Path::new(remote))
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        unregister_remote(self.id);
    }
}

fn req(mode: TransferMode, sources: &[&Path], dest: &Path) -> TransferRequest {
    TransferRequest {
        mode,
        sources: sources.iter().map(|p| p.to_path_buf()).collect(),
        dest_dir: dest.to_path_buf(),
        verify: Verify::Off,
        names: None,
    }
}

fn slow() -> Tuning {
    Tuning { chunk: 4096, chunk_delay: Duration::from_millis(2), ..Tuning::default() }
}

/// Collects events until the final state, calling `on` for each one.
fn drain(h: &TransferHandle, mut on: impl FnMut(&TransferEvent, &TransferHandle)) -> Vec<TransferEvent> {
    let mut all = Vec::new();
    loop {
        let e = h.events.recv_blocking().expect("worker ended without a final state");
        on(&e, h);
        let last = matches!(e, TransferEvent::State(s) if s.is_final());
        all.push(e);
        if last {
            return all;
        }
    }
}

fn run(r: TransferRequest) -> Vec<TransferEvent> {
    drain(&start_with(r, Tuning::default()), |_, _| {})
}

fn answer(action: ConflictAction) -> impl FnMut(&TransferEvent, &TransferHandle) {
    move |e, h| {
        if matches!(e, TransferEvent::Conflict { .. }) {
            h.resolve(ConflictResolution { action, apply_to_remaining: false });
        }
    }
}

fn final_state(events: &[TransferEvent]) -> TransferState {
    match events.last() {
        Some(TransferEvent::State(s)) => *s,
        other => panic!("no final state: {other:?}"),
    }
}

fn items(events: &[TransferEvent]) -> Vec<&ItemResult> {
    events.iter().filter_map(|e| if let TransferEvent::Item(r) = e { Some(r) } else { None }).collect()
}

fn local_names(dir: &Path) -> Vec<String> {
    let mut v: Vec<_> = fs::read_dir(dir).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
    v.sort();
    v
}

fn no_temp(paths: &[PathBuf]) -> bool {
    !paths.iter().any(|p| p.to_string_lossy().contains(TEMP_PREFIX))
}

fn data(len: usize) -> Vec<u8> {
    (0..len).map(|i| (i % 251) as u8).collect()
}

fn at(secs: u64) -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(secs)
}

#[test]
fn downloads_a_file_and_a_tree_with_times_and_modes_and_ends_completed() {
    let server = Server::new(
        "rt-download",
        MemFs::with(&[
            ("/srv", None),
            ("/srv/a.txt", Some(b"alpha")),
            ("/srv/d", None),
            ("/srv/d/e", None),
            ("/srv/d/e/b.bin", Some(&data(300_000))),
        ]),
    );
    server.fs.set_times_and_mode(Path::new("/srv/a.txt"), Some(at(1_000_000)), Some(0o4640)).unwrap();
    server.fs.set_times_and_mode(Path::new("/srv/d"), Some(at(2_000_000)), Some(0o750)).unwrap();
    server.fs.nodes.lock().unwrap().insert("/srv/d/link".into(), (Node::Link("e/b.bin".into()), None, None));
    let local = tempfile::tempdir().unwrap();

    let ev = run(req(TransferMode::Copy, &[&server.path("/srv/a.txt"), &server.path("/srv/d")], local.path()));
    assert_eq!(final_state(&ev), TransferState::Completed, "{ev:?}");
    assert!(ev.contains(&TransferEvent::Totals { bytes: 300_005, items: 5 }), "{ev:?}");
    assert_eq!(fs::read(local.path().join("a.txt")).unwrap(), b"alpha");
    assert_eq!(fs::read(local.path().join("d/e/b.bin")).unwrap(), data(300_000));
    assert_eq!(fs::read_link(local.path().join("d/link")).unwrap(), Path::new("e/b.bin"), "a server link comes as a link, never followed");
    let a = fs::metadata(local.path().join("a.txt")).unwrap();
    assert_eq!((a.mtime(), a.permissions().mode() & 0o7777), (1_000_000, 0o640), "time and mode, no set-id bit");
    let d = fs::metadata(local.path().join("d")).unwrap();
    assert_eq!((d.mtime(), d.permissions().mode() & 0o777), (2_000_000, 0o750));
    assert_eq!(local_names(local.path()), ["a.txt", "d"], "no temp left");
    let done: Vec<_> = items(&ev).iter().map(|r| r.outcome.clone()).collect();
    assert_eq!(done, [ItemOutcome::Done(local.path().join("a.txt")), ItemOutcome::Done(local.path().join("d"))]);
}

#[test]
fn uploads_a_file_and_a_tree_and_skips_links_with_a_reason() {
    let server = Server::new("rt-upload", MemFs::with(&[("/up", None)]));
    let local = tempfile::tempdir().unwrap();
    let tree = local.path().join("tree");
    fs::create_dir_all(tree.join("sub")).unwrap();
    fs::write(tree.join("sub/c.txt"), b"charlie").unwrap();
    fs::set_permissions(tree.join("sub/c.txt"), fs::Permissions::from_mode(0o604)).unwrap();
    fs::File::options().write(true).open(tree.join("sub/c.txt")).unwrap().set_modified(at(3_000_000)).unwrap();
    symlink("sub/c.txt", tree.join("link")).unwrap();
    fs::write(local.path().join("one.txt"), b"one").unwrap();

    let ev = run(req(TransferMode::Copy, &[&local.path().join("one.txt"), &tree], &server.path("/up")));
    assert_eq!(final_state(&ev), TransferState::Completed, "a skipped link is no failure: {ev:?}");
    assert_eq!(server.fs.read("/up/one.txt").unwrap(), b"one");
    assert_eq!(server.fs.read("/up/tree/sub/c.txt").unwrap(), b"charlie");
    assert_eq!(server.fs.times_and_mode("/up/tree/sub/c.txt"), (Some(at(3_000_000)), Some(0o604)));
    let link = items(&ev).into_iter().find(|r| r.path == tree.join("link")).expect("the link is reported");
    assert_eq!(link.outcome, ItemOutcome::Skipped("links are not copied to a server".into()));
    assert!(no_temp(&server.fs.paths()), "{:?}", server.fs.paths());
    assert!(!server.fs.paths().contains(&PathBuf::from("/up/tree/link")));
}

#[test]
fn a_conflict_offers_keep_both_skip_and_replace() {
    let server = Server::new("rt-conflict", MemFs::with(&[("/srv", None), ("/srv/a.txt", Some(b"new"))]));
    let local = tempfile::tempdir().unwrap();
    fs::write(local.path().join("a.txt"), b"old").unwrap();
    let src = server.path("/srv/a.txt");

    let ev = drain(&start_with(req(TransferMode::Copy, &[&src], local.path()), Tuning::default()), answer(ConflictAction::KeepBoth));
    assert_eq!(final_state(&ev), TransferState::Completed);
    assert_eq!(fs::read(local.path().join("a 2.txt")).unwrap(), b"new");

    let ev = drain(&start_with(req(TransferMode::Copy, &[&src], local.path()), Tuning::default()), answer(ConflictAction::Skip));
    assert!(matches!(items(&ev)[0].outcome, ItemOutcome::Skipped(_)), "{ev:?}");
    assert_eq!(fs::read(local.path().join("a.txt")).unwrap(), b"old");

    // Upload onto the server: Keep both picks the free name there.
    let upload = |action| {
        drain(&start_with(req(TransferMode::Copy, &[&local.path().join("a.txt")], &server.path("/srv")), Tuning::default()), answer(action))
    };
    let ev = upload(ConflictAction::KeepBoth);
    assert_eq!(final_state(&ev), TransferState::Completed);
    assert_eq!((server.fs.read("/srv/a.txt").unwrap(), server.fs.read("/srv/a 2.txt").unwrap()), (b"new".to_vec(), b"old".to_vec()));

    // Replace on the server: the new copy takes the name, the existing item is gone, no temp is left.
    let ev = upload(ConflictAction::Replace);
    assert_eq!(final_state(&ev), TransferState::Completed, "{ev:?}");
    assert_eq!(server.fs.read("/srv/a.txt").unwrap(), b"old");
    assert!(no_temp(&server.fs.paths()), "{:?}", server.fs.paths());

    // Replace on this Mac: the downloaded copy takes the name, the existing file goes to the Trash.
    let ev = drain(&start_with(req(TransferMode::Copy, &[&src], local.path()), Tuning::default()), answer(ConflictAction::Replace));
    assert_eq!(final_state(&ev), TransferState::Completed, "{ev:?}");
    assert_eq!(fs::read(local.path().join("a.txt")).unwrap(), b"old", "the server's a.txt now holds the uploaded copy");
    assert_eq!(local_names(local.path()), ["a 2.txt", "a.txt"]);
}

#[test]
fn replace_on_a_server_swaps_a_folder_and_never_removes_one_that_holds_the_source() {
    let server = Server::new(
        "rt-replace",
        MemFs::with(&[
            ("/srv", None),
            ("/srv/d", None),
            ("/srv/d/old.txt", Some(b"old")),
            ("/up", None),
            ("/up/d", None),
            ("/up/d/d", None),
        ]),
    );
    let local = tempfile::tempdir().unwrap();
    fs::create_dir(local.path().join("d")).unwrap();
    fs::write(local.path().join("d/new.txt"), b"new").unwrap();

    let ev = drain(
        &start_with(req(TransferMode::Copy, &[&local.path().join("d")], &server.path("/srv")), Tuning::default()),
        answer(ConflictAction::Replace),
    );
    assert_eq!(final_state(&ev), TransferState::Completed, "{ev:?}");
    assert_eq!(server.fs.read("/srv/d/new.txt").unwrap(), b"new");
    assert!(!server.fs.paths().contains(&PathBuf::from("/srv/d/old.txt")), "{:?}", server.fs.paths());
    assert!(no_temp(&server.fs.paths()), "{:?}", server.fs.paths());

    // /up/d/d copied into /up: replacing /up/d would remove the source itself.
    let ev = drain(
        &start_with(req(TransferMode::Copy, &[&server.path("/up/d/d")], &server.path("/up")), Tuning::default()),
        answer(ConflictAction::Replace),
    );
    assert!(matches!(&items(&ev)[0].outcome, ItemOutcome::Failed(why) if why.contains("contains the item")), "{ev:?}");
    assert!(server.fs.is_dir(Path::new("/up/d/d")));
    assert!(no_temp(&server.fs.paths()), "{:?}", server.fs.paths());
}

#[test]
fn a_cancel_mid_file_leaves_no_temp_on_either_side() {
    let server = Server::new("rt-cancel", MemFs::with(&[("/srv", None), ("/srv/big.bin", Some(&data(1 << 20))), ("/up", None)]));
    let local = tempfile::tempdir().unwrap();
    let cancel_in_file = |e: &TransferEvent, h: &TransferHandle| {
        if matches!(e, TransferEvent::Progress { bytes_done, .. } if *bytes_done > 0) {
            h.cancel();
        }
    };
    let ev = drain(&start_with(req(TransferMode::Copy, &[&server.path("/srv/big.bin")], local.path()), slow()), cancel_in_file);
    assert_eq!(final_state(&ev), TransferState::Cancelled);
    assert!(local_names(local.path()).is_empty(), "{:?}", local_names(local.path()));

    fs::write(local.path().join("big.bin"), data(1 << 20)).unwrap();
    let ev = drain(&start_with(req(TransferMode::Copy, &[&local.path().join("big.bin")], &server.path("/up")), slow()), cancel_in_file);
    assert_eq!(final_state(&ev), TransferState::Cancelled);
    assert_eq!(server.fs.paths(), [PathBuf::from("/srv"), PathBuf::from("/srv/big.bin"), PathBuf::from("/up")]);
}

#[test]
fn a_failed_write_leaves_no_partial_target() {
    let server = Server::new("rt-fail", MemFs::with(&[("/up", None)]));
    let local = tempfile::tempdir().unwrap();
    fs::write(local.path().join("f.bin"), data(200_000)).unwrap();
    let tuning = Tuning { chunk: 4096, fail_write_after: Some(50_000), ..Tuning::default() };
    let ev = drain(&start_with(req(TransferMode::Copy, &[&local.path().join("f.bin")], &server.path("/up")), tuning), |_, _| {});
    assert_eq!(final_state(&ev), TransferState::Failed);
    assert!(matches!(&items(&ev)[0].outcome, ItemOutcome::Failed(why) if why.contains("simulated write failure")), "{ev:?}");
    assert_eq!(server.fs.paths(), [PathBuf::from("/up")]);
}

fn truncate(to: &Path) {
    fs::File::options().write(true).open(to).unwrap().set_len(1).unwrap();
}

#[test]
fn a_size_check_catches_a_truncated_copy() {
    let server = Server::new("rt-verify", MemFs::with(&[("/srv", None), ("/srv/a.txt", Some(b"alpha"))]));
    let local = tempfile::tempdir().unwrap();
    let mut r = req(TransferMode::Copy, &[&server.path("/srv/a.txt")], local.path());
    r.verify = Verify::Size;
    let ev = drain(&start_with(r, Tuning { before_verify: Some(truncate), ..Tuning::default() }), |_, _| {});
    assert_eq!(final_state(&ev), TransferState::Failed);
    assert!(ev.contains(&TransferEvent::Verified(vec![VerifyProblem::Mismatch(local.path().join("a.txt"))])), "{ev:?}");
}

#[test]
fn an_unsafe_name_from_the_server_is_refused_and_nothing_lands_outside() {
    let server = Server::new("rt-names", MemFs::with(&[("/srv", None), ("/srv/d", None), ("/srv/d/ok.txt", Some(b"ok"))]));
    server.fs.odd_names.lock().unwrap().extend([(PathBuf::from("/srv/d"), "../x"), (PathBuf::from("/srv/d"), "")]);
    let outer = tempfile::tempdir().unwrap();
    let local = outer.path().join("in");
    fs::create_dir(&local).unwrap();

    let ev = run(req(TransferMode::Copy, &[&server.path("/srv/d")], &local));
    assert_eq!(final_state(&ev), TransferState::Failed);
    let refused: Vec<_> =
        items(&ev).into_iter().filter(|r| matches!(&r.outcome, ItemOutcome::Failed(w) if w.contains("unsafe name"))).collect();
    assert_eq!(refused.len(), 2, "{ev:?}");
    assert_eq!(fs::read(local.join("d/ok.txt")).unwrap(), b"ok");
    assert_eq!(local_names(outer.path()), ["in"]);
    assert_eq!(local_names(&local.join("d")), ["ok.txt"]);
}

#[test]
fn a_move_inside_one_server_is_a_rename_and_across_is_refused() {
    let server = Server::new(
        "rt-move",
        MemFs::with(&[("/srv", None), ("/srv/a.txt", Some(b"a")), ("/srv/d", None), ("/srv/d/x", Some(b"x")), ("/srv/to", None)]),
    );
    let ev = run(req(TransferMode::Move, &[&server.path("/srv/a.txt"), &server.path("/srv/d")], &server.path("/srv/to")));
    assert_eq!(final_state(&ev), TransferState::Completed, "{ev:?}");
    assert_eq!(server.fs.read("/srv/to/a.txt").unwrap(), b"a");
    assert_eq!(server.fs.read("/srv/to/d/x").unwrap(), b"x");
    assert!(!server.fs.paths().iter().any(|p| p == Path::new("/srv/a.txt") || p == Path::new("/srv/d")));
    assert!(ev.contains(&TransferEvent::Moved(vec![server.path("/srv/a.txt"), server.path("/srv/d")])));

    let local = tempfile::tempdir().unwrap();
    fs::write(local.path().join("l.txt"), b"l").unwrap();
    let down = run(req(TransferMode::Move, &[&server.path("/srv/to/a.txt")], local.path()));
    let up = run(req(TransferMode::Move, &[&local.path().join("l.txt")], &server.path("/srv")));
    for ev in [down, up] {
        assert_eq!(final_state(&ev), TransferState::Failed);
        assert_eq!(items(&ev)[0].outcome, ItemOutcome::Failed(MOVE_ACROSS.into()));
    }
    assert!(server.fs.read("/srv/to/a.txt").is_some() && local.path().join("l.txt").exists(), "both sources stay");
    assert_eq!(local_names(local.path()), ["l.txt"]);
}

#[test]
fn a_missing_destination_on_the_server_fails() {
    let server = Server::new("rt-no-dest", MemFs::with(&[("/srv", None)]));
    let local = tempfile::tempdir().unwrap();
    fs::write(local.path().join("a.txt"), b"a").unwrap();
    let ev = run(req(TransferMode::Copy, &[&local.path().join("a.txt")], &server.path("/srv/gone")));
    assert_eq!(final_state(&ev), TransferState::Failed);
    assert_eq!(items(&ev)[0].outcome, ItemOutcome::Failed("the destination is not a folder".into()));
}

#[test]
fn a_copy_into_its_own_folder_on_the_server_gets_a_copy_name() {
    let server = Server::new("rt-same", MemFs::with(&[("/srv", None), ("/srv/a.txt", Some(b"a"))]));
    let ev = run(req(TransferMode::Copy, &[&server.path("/srv/a.txt")], &server.path("/srv")));
    assert_eq!(final_state(&ev), TransferState::Completed, "{ev:?}");
    assert_eq!(server.fs.read("/srv/a copy.txt").unwrap(), b"a");
}

#[test]
fn a_disconnect_mid_transfer_fails_as_connection_lost_and_removes_the_temp() {
    let server = Server::new("rt-lost", MemFs::with(&[("/up", None)]));
    let local = tempfile::tempdir().unwrap();
    fs::write(local.path().join("big.bin"), data(1 << 20)).unwrap();
    fs::write(local.path().join("next.txt"), b"n").unwrap();
    let id = server.id;
    let sources = [local.path().join("big.bin"), local.path().join("next.txt")];
    let h = start_with(req(TransferMode::Copy, &[&sources[0], &sources[1]], &server.path("/up")), slow());
    let ev = drain(&h, |e, _| {
        if matches!(e, TransferEvent::Progress { bytes_done, .. } if *bytes_done > 0) {
            unregister_remote(id);
        }
    });
    assert_eq!(final_state(&ev), TransferState::Failed);
    let failed: Vec<_> = items(&ev).iter().map(|r| (r.path.clone(), r.outcome.clone())).collect();
    let lost = ItemOutcome::Failed(CONNECTION_LOST.into());
    assert_eq!(failed, [(sources[0].clone(), lost.clone()), (sources[1].clone(), lost)]);
    assert_eq!(server.fs.paths(), [PathBuf::from("/up")], "the temp went through the connection the transfer held");

    let ev = run(req(TransferMode::Copy, &[&sources[1]], &server.path("/up")));
    assert_eq!(items(&ev)[0].outcome, ItemOutcome::Failed(CONNECTION_LOST.into()), "not connected from the start");
}

#[test]
fn a_name_taken_just_before_publishing_is_asked_again_and_never_replaced() {
    let server = Server::new("rt-late-clash", MemFs::with(&[("/keep", None), ("/skip", None)]));
    let local = tempfile::tempdir().unwrap();
    fs::write(local.path().join("a.txt"), b"mine").unwrap();
    let upload = |dir: &str, action| {
        *server.fs.clash_on_rename.lock().unwrap() = Some(PathBuf::from(dir).join("a.txt"));
        let h = start_with(req(TransferMode::Copy, &[&local.path().join("a.txt")], &server.path(dir)), Tuning::default());
        drain(&h, answer(action))
    };

    let ev = upload("/keep", ConflictAction::KeepBoth);
    assert_eq!(final_state(&ev), TransferState::Completed, "{ev:?}");
    assert!(ev.iter().any(|e| matches!(e, TransferEvent::Conflict { existing, .. } if *existing == server.path("/keep/a.txt"))));
    assert_eq!((server.fs.read("/keep/a.txt").unwrap(), server.fs.read("/keep/a 2.txt").unwrap()), (b"theirs".to_vec(), b"mine".to_vec()));

    let ev = upload("/skip", ConflictAction::Skip);
    assert!(matches!(items(&ev)[0].outcome, ItemOutcome::Skipped(_)), "{ev:?}");
    assert_eq!(server.fs.read("/skip/a.txt").unwrap(), b"theirs");
    assert!(no_temp(&server.fs.paths()), "a skipped late clash removes its temp: {:?}", server.fs.paths());
}

#[test]
fn server_links_leading_out_and_a_duplicate_name_write_nothing_outside_the_copy() {
    let server = Server::new("rt-links-out", MemFs::with(&[("/srv", None), ("/srv/d", None)]));
    let link = |name: &str, target: &str| {
        server.fs.nodes.lock().unwrap().insert(PathBuf::from("/srv/d").join(name), (Node::Link(target.into()), None, None));
    };
    link("abs", "/etc/hosts");
    link("up", "../../outside.txt");
    // The same name again, listed as a file: written through the first link, it would land outside.
    server.fs.odd_names.lock().unwrap().push((PathBuf::from("/srv/d"), "up"));
    let outer = tempfile::tempdir().unwrap();
    let local = outer.path().join("in");
    fs::create_dir(&local).unwrap();

    let ev = run(req(TransferMode::Copy, &[&server.path("/srv/d")], &local));
    assert_eq!(final_state(&ev), TransferState::Failed, "the duplicate fails: {ev:?}");
    assert_eq!(fs::read_link(local.join("d/abs")).unwrap(), Path::new("/etc/hosts"));
    assert_eq!(fs::read_link(local.join("d/up")).unwrap(), Path::new("../../outside.txt"));
    assert_eq!(local_names(outer.path()), ["in"], "nothing beside the destination");
    assert_eq!(local_names(&local), ["d"]);
}

#[test]
fn a_server_folder_nested_too_deep_fails_its_deepest_item_instead_of_the_stack() {
    let mut deep = PathBuf::from("/srv");
    let mut paths = vec![deep.clone(), PathBuf::from("/to")];
    for _ in 0..300 {
        deep.push("n");
        paths.push(deep.clone());
    }
    let nodes: Vec<(&str, Option<&[u8]>)> = paths.iter().map(|p| (p.to_str().unwrap(), None)).collect();
    let server = Server::new("rt-deep", MemFs::with(&nodes));

    let ev = run(req(TransferMode::Copy, &[&server.path("/srv/n")], &server.path("/to")));
    assert_eq!(final_state(&ev), TransferState::Failed);
    let too_deep: Vec<_> = items(&ev).into_iter().filter(|r| r.outcome == ItemOutcome::Failed(remote::TOO_DEEP.into())).collect();
    assert_eq!(too_deep.len(), 1, "{ev:?}");
    assert!(no_temp(&server.fs.paths()));
}

#[test]
fn a_server_file_that_never_ends_fails_at_its_size_instead_of_filling_the_disk() {
    let server = Server::new("rt-endless", MemFs::with(&[("/srv", None), ("/srv/a.bin", Some(&data(10_000)))]));
    *server.fs.endless.lock().unwrap() = Some(PathBuf::from("/srv/a.bin"));
    let local = tempfile::tempdir().unwrap();

    let ev = run(req(TransferMode::Copy, &[&server.path("/srv/a.bin")], local.path()));
    assert_eq!(items(&ev)[0].outcome, ItemOutcome::Failed(remote::SOURCE_CHANGED.into()), "{ev:?}");
    assert!(local_names(local.path()).is_empty(), "{:?}", local_names(local.path()));
}

/// The real client against sshd, which serves this Mac's disk: remote paths are local temp paths.
#[test]
fn sshd_downloads_and_uploads_files_and_folders() {
    let Some(fx) = Sshd::start_or_skip() else { return };
    let id = "rt-sshd";
    register_remote(id, Arc::new(fx.logged_in())).unwrap();
    let remote = fx.dir.path().join("remote");
    fs::create_dir_all(remote.join("tree/sub")).unwrap();
    fs::write(remote.join("tree/sub/b.bin"), data(700_000)).unwrap();
    fs::write(remote.join("a.txt"), b"alpha").unwrap();
    fs::set_permissions(remote.join("a.txt"), fs::Permissions::from_mode(0o640)).unwrap();
    fs::File::options().write(true).open(remote.join("a.txt")).unwrap().set_modified(at(1_500_000_000)).unwrap();
    symlink("sub/b.bin", remote.join("tree/link")).unwrap();
    let v = |p: &Path| virtual_path(id, p);
    let local = tempfile::tempdir().unwrap();

    let ev = run(req(TransferMode::Copy, &[&v(&remote.join("a.txt")), &v(&remote.join("tree"))], local.path()));
    assert_eq!(final_state(&ev), TransferState::Completed, "{ev:?}");
    assert_eq!(fs::read(local.path().join("tree/sub/b.bin")).unwrap(), data(700_000));
    assert_eq!(fs::read_link(local.path().join("tree/link")).unwrap(), Path::new("sub/b.bin"));
    let a = fs::metadata(local.path().join("a.txt")).unwrap();
    assert_eq!((a.mtime(), a.permissions().mode() & 0o777), (1_500_000_000, 0o640));

    let up = fx.dir.path().join("up");
    fs::create_dir(&up).unwrap();
    let ev = run(req(TransferMode::Copy, &[&local.path().join("a.txt"), &local.path().join("tree")], &v(&up)));
    assert_eq!(final_state(&ev), TransferState::Completed, "{ev:?}");
    assert_eq!(fs::read(up.join("tree/sub/b.bin")).unwrap(), data(700_000));
    let a = fs::metadata(up.join("a.txt")).unwrap();
    assert_eq!((a.mtime(), a.permissions().mode() & 0o777), (1_500_000_000, 0o640), "set through SFTP setstat");
    assert!(!up.join("tree/link").exists() && fs::symlink_metadata(up.join("tree/link")).is_err(), "links are not made on a server");
    assert_eq!(local_names(&up), ["a.txt", "tree"], "no temp left");

    let ev = drain(
        &start_with(req(TransferMode::Copy, &[&local.path().join("tree")], &v(&up)), Tuning::default()),
        answer(ConflictAction::KeepBoth),
    );
    assert_eq!(final_state(&ev), TransferState::Completed, "{ev:?}");
    assert_eq!(local_names(&up), ["a.txt", "tree", "tree 2"]);

    let ev = run(req(TransferMode::Move, &[&v(&up.join("tree 2"))], &v(&remote)));
    assert_eq!(final_state(&ev), TransferState::Completed, "{ev:?}");
    assert!(remote.join("tree 2/sub/b.bin").exists() && !up.join("tree 2").exists(), "moved by a rename on the server");
    unregister_remote(id);
}

// ----- NW-99: New Folder, Rename and Delete on a server (`ops::remote_files`) -----

use crate::ops::remote_files;

/// Registered under its own `id`: tests run in parallel and the registry is process-wide.
fn delete_tree(id: &'static str) -> Server {
    let server = Server::new(
        id,
        MemFs::with(&[
            ("/srv", None),
            ("/srv/tree", None),
            ("/srv/tree/a.txt", Some(b"a")),
            ("/srv/tree/sub", None),
            ("/srv/tree/sub/b.txt", Some(b"b")),
            ("/srv/outside", None),
            ("/srv/outside/keep.txt", Some(b"keep")),
            ("/srv/c.txt", Some(b"c")),
        ]),
    );
    server.fs.nodes.lock().unwrap().insert("/srv/tree/link".into(), (Node::Link("/srv/outside".into()), None, None));
    server
}

#[test]
fn nw99_a_delete_counts_every_item_removes_them_and_a_link_but_not_its_target() {
    let server = delete_tree("rt-delete-count");
    let paths = [server.path("/srv/tree"), server.path("/srv/c.txt"), server.path("/srv/gone.txt")];
    let cancelled = CancelToken::new();
    cancelled.cancel();
    assert_eq!(remote_files::plan_delete(&paths, &cancelled).err().map(|e| e.kind()), Some(io::ErrorKind::Interrupted));

    let plan = remote_files::plan_delete(&paths, &CancelToken::new()).unwrap();
    assert_eq!(plan.len(), 6, "tree, a.txt, sub, sub/b.txt, link and c.txt; an item gone already is left out");
    assert_eq!(remote_files::delete(&plan, &cancelled), (0, vec![]), "a cancelled delete removes nothing");
    assert!(server.fs.paths().contains(&PathBuf::from("/srv/tree/sub/b.txt")));

    assert_eq!(remote_files::delete(&plan, &CancelToken::new()), (6, vec![]));
    let left: Vec<PathBuf> = ["/srv", "/srv/outside", "/srv/outside/keep.txt"].map(PathBuf::from).into();
    assert_eq!(server.fs.paths(), left, "the link went, its target stays");
}

#[test]
fn nw99_a_failing_item_keeps_its_folders_and_is_the_only_failure() {
    let server = delete_tree("rt-delete-fail");
    let plan = remote_files::plan_delete(&[server.path("/srv/tree")], &CancelToken::new()).unwrap();
    // Added after the count: never deleted, so its folder cannot be emptied.
    server.fs.create_file(Path::new("/srv/tree/sub/new.txt")).unwrap();

    let (removed, failures) = remote_files::delete(&plan, &CancelToken::new());
    assert_eq!(removed, 3, "a.txt, sub/b.txt and the link");
    let failed: Vec<&Path> = failures.iter().map(|r| r.path.as_path()).collect();
    assert_eq!(failed, [server.path("/srv/tree/sub")], "the tree above it is kept without a second failure");
    assert!(server.fs.paths().contains(&PathBuf::from("/srv/tree/sub/new.txt")));
}

#[test]
fn nw99_a_folder_swapped_for_a_link_after_the_count_is_not_followed() {
    let server = delete_tree("rt-delete-swap");
    let plan = remote_files::plan_delete(&[server.path("/srv/tree")], &CancelToken::new()).unwrap();
    {
        let mut nodes = server.fs.nodes.lock().unwrap();
        nodes.retain(|p, _| !p.starts_with("/srv/tree/sub"));
        nodes.insert("/srv/tree/sub".into(), (Node::Link("/srv/outside".into()), None, None));
        nodes.insert("/srv/outside/b.txt".into(), (Node::File(Arc::new(Mutex::new(b"theirs".to_vec()))), None, None));
    }

    let (removed, failures) = remote_files::delete(&plan, &CancelToken::new());
    assert_eq!(removed, 2, "a.txt and the link");
    let changed = ItemResult { path: server.path("/srv/tree/sub"), outcome: ItemOutcome::Failed("changed since the count".into()) };
    assert_eq!(failures, [changed], "one failure; the tree above it is kept");
    assert_eq!(server.fs.read("/srv/outside/b.txt").as_deref(), Some(&b"theirs"[..]), "nothing removed through the link");
    assert!(server.fs.paths().contains(&PathBuf::from("/srv/tree/sub")) && server.fs.is_dir(Path::new("/srv/tree")));
}

#[test]
fn nw99_a_folder_with_an_unsafe_name_from_the_server_cannot_be_counted() {
    let server = delete_tree("rt-delete");
    server.fs.odd_names.lock().unwrap().push(("/srv/tree/sub".into(), "../../outside"));
    let err = remote_files::plan_delete(&[server.path("/srv/tree")], &CancelToken::new()).err().unwrap();
    assert_eq!(err.to_string(), "sftp://rt-delete/srv/tree/sub: refused the unsafe name \"../../outside\" from the server");
}

#[test]
fn nw99_new_folders_take_a_free_name_and_renames_never_replace() {
    let server = delete_tree("rt-new-folder");
    let dir = server.path("/srv");
    assert_eq!(remote_files::create_folder(&dir, "new".as_ref()).unwrap(), server.path("/srv/new"));
    assert_eq!(server.fs.times_and_mode("/srv/new").1, Some(0o777), "asked as `mkdir` does; the server applies its umask");
    assert_eq!(remote_files::create_folder(&dir, "new".as_ref()).unwrap(), server.path("/srv/new 2"));
    assert_eq!(remote_files::create_folder(&dir, "a/b".as_ref()).err().map(|e| e.kind()), Some(io::ErrorKind::InvalidInput));

    let c = server.path("/srv/c.txt");
    assert_eq!(remote_files::rename(&c, "d.txt".as_ref()).unwrap(), server.path("/srv/d.txt"));
    let d = server.path("/srv/d.txt");
    assert_eq!(remote_files::rename(&d, "new".as_ref()).err().map(|e| e.kind()), Some(io::ErrorKind::AlreadyExists));
    assert_eq!(remote_files::rename(&d, "../x".as_ref()).err().map(|e| e.kind()), Some(io::ErrorKind::InvalidInput));
    assert_eq!(server.fs.read("/srv/d.txt").as_deref(), Some(&b"c"[..]), "unchanged after the refused renames");

    let offline = virtual_path("rt-never-connected", Path::new("/srv"));
    assert_eq!(remote_files::create_folder(&offline, "x".as_ref()).err().map(|e| e.to_string()), Some(CONNECTION_LOST.into()));
}

/// The real client against sshd: a link to a folder outside is removed, never followed.
#[test]
fn sshd_creates_renames_and_deletes_without_following_a_link() {
    let Some(fx) = Sshd::start_or_skip() else { return };
    let id = "rt-sshd-files";
    register_remote(id, Arc::new(fx.logged_in())).unwrap();
    let root = fx.dir.path().join("files");
    fs::create_dir_all(root.join("tree/sub")).unwrap();
    fs::write(root.join("tree/sub/b.txt"), b"b").unwrap();
    fs::create_dir(root.join("outside")).unwrap();
    fs::write(root.join("outside/keep.txt"), b"keep").unwrap();
    symlink(root.join("outside"), root.join("tree/sub/link")).unwrap();
    let v = |p: &Path| virtual_path(id, p);

    let made = remote_files::create_folder(&v(&root), "made".as_ref()).unwrap();
    // sshd runs with this process's umask, so a folder made here gets the same mode.
    fs::create_dir(root.join("local")).unwrap();
    let mode = |name: &str| fs::metadata(root.join(name)).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode("made"), mode("local"), "the server's umask, not a fixed mode");
    fs::remove_dir(root.join("local")).unwrap();
    assert_eq!(remote_files::rename(&made, "renamed".as_ref()).unwrap(), v(&root.join("renamed")));
    assert!(root.join("renamed").is_dir() && !root.join("made").exists());

    let plan = remote_files::plan_delete(&[v(&root.join("tree")), v(&root.join("renamed"))], &CancelToken::new()).unwrap();
    assert_eq!(plan.len(), 5, "tree, sub, b.txt, link and renamed");
    assert_eq!(remote_files::delete(&plan, &CancelToken::new()), (5, vec![]));
    assert_eq!(local_names(&root), ["outside"]);
    assert_eq!(fs::read(root.join("outside/keep.txt")).unwrap(), b"keep", "the link's target is untouched");
    unregister_remote(id);
}
