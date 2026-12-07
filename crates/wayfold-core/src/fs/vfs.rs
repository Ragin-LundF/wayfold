//! The file system seam (NW-91): `fs::list_dir` and `fs::stat_entry` pick an implementation per path.
//!
//! Remote locations (NW-95) are virtual paths `/.wayfold-sftp/<id>/<remote path>`, a prefix that never
//! exists locally. `fs_for` routes them to the file system registered under `<id>`.

use super::list::LocalFs;
use super::{Entry, Kind, Visibility};
use crate::pool::CancelToken;
use std::collections::HashMap;
use std::io::{self, Read, Write};
use std::os::unix::ffi::OsStrExt as _;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, LazyLock, PoisonError, RwLock};
use std::time::SystemTime;

/// A file system as `fs::list_dir`, `fs::stat_entry` and the transfers (NW-98) need it. The write
/// side defaults to `Unsupported`, so a read-only file system implements the first two only.
pub trait FileSystem: Send + Sync {
    /// List `dir` progressively. `on_batch` receives up to `BATCH` entries at a time; it returns
    /// `false` to stop early. Cancellation is checked between batches.
    fn list_dir(&self, dir: &Path, cancel: &CancelToken, on_batch: &mut dyn FnMut(Vec<Entry>) -> bool) -> io::Result<()>;

    /// Stat one path without following a final symlink. Never fails: errors go into `Entry::error`.
    fn stat(&self, path: &Path) -> Entry;

    /// Like `stat`, with the permission bits and a missing item as an error.
    fn metadata(&self, _path: &Path) -> io::Result<Meta> {
        Err(unsupported())
    }

    /// Opens a file for reading; never follows a final symlink where the file system can tell.
    fn open_file(&self, _path: &Path) -> io::Result<Box<dyn Read + Send>> {
        Err(unsupported())
    }

    /// Creates a new file; `AlreadyExists` when `path` exists, which is never truncated.
    fn create_file(&self, _path: &Path) -> io::Result<Box<dyn NewFile>> {
        Err(unsupported())
    }

    fn create_dir(&self, _path: &Path) -> io::Result<()> {
        Err(unsupported())
    }

    /// Like `create_dir`, asking for the permission bits `mode`; the file system applies its umask.
    fn create_dir_mode(&self, _path: &Path, _mode: u32) -> io::Result<()> {
        Err(unsupported())
    }

    /// Renames `from` to `to`; `AlreadyExists` when `to` exists, which is never replaced.
    fn rename_new(&self, _from: &Path, _to: &Path) -> io::Result<()> {
        Err(unsupported())
    }

    fn remove_file(&self, _path: &Path) -> io::Result<()> {
        Err(unsupported())
    }

    /// Removes an empty folder.
    fn remove_dir(&self, _path: &Path) -> io::Result<()> {
        Err(unsupported())
    }

    /// The target text of the symlink `path`, as stored (not a path on this file system).
    fn read_link(&self, _path: &Path) -> io::Result<PathBuf> {
        Err(unsupported())
    }

    /// Creates the symlink `link` pointing to `target`.
    fn symlink(&self, _target: &Path, _link: &Path) -> io::Result<()> {
        Err(unsupported())
    }

    /// Sets what is given of the modification time and the permission bits of `path`.
    fn set_times_and_mode(&self, _path: &Path, _modified: Option<SystemTime>, _mode: Option<u32>) -> io::Result<()> {
        Err(unsupported())
    }
}

fn unsupported() -> io::Error {
    io::ErrorKind::Unsupported.into()
}

/// One item as a transfer sees it, without following a final symlink.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Meta {
    /// A symlink is `Kind::Symlink` with its target not looked at.
    pub kind: Kind,
    pub len: u64,
    pub modified: Option<SystemTime>,
    /// Permission bits (`0o7777`), when the file system reports them.
    pub mode: Option<u32>,
}

/// A file being written by a transfer. `commit` makes it durable on the Mac, or waits until the
/// server confirmed every write and the close; dropped without `commit`, it is abandoned.
pub trait NewFile: Write + Send {
    fn commit(self: Box<Self>) -> io::Result<()>;
}

const VIRTUAL_ROOT: &str = "/.wayfold-sftp";

static LOCAL: LazyLock<Arc<dyn FileSystem>> = LazyLock::new(|| Arc::new(LocalFs));
static DISCONNECTED: LazyLock<Arc<dyn FileSystem>> = LazyLock::new(|| Arc::new(Disconnected));
static REMOTES: LazyLock<RwLock<HashMap<String, Arc<dyn FileSystem>>>> = LazyLock::new(Default::default);

/// Serve the virtual paths of connection `id` from `fs`, which works on remote paths. Replaces an
/// earlier registration of `id`. `id` must be one plain path component (no `/`, not `.` or `..`).
pub fn register_remote(id: &str, fs: Arc<dyn FileSystem>) -> io::Result<()> {
    if !plain_id(id) {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "connection id must be one plain path component"));
    }
    let routed = Arc::new(Remote { id: id.to_owned(), fs });
    let replaced = REMOTES.write().unwrap_or_else(PoisonError::into_inner).insert(id.to_owned(), routed);
    // Dropped after the lock is released: closing a session waits for the network.
    drop(replaced);
    Ok(())
}

/// Stop serving connection `id`: its virtual paths fail with `NotConnected` from now on.
pub fn unregister_remote(id: &str) {
    let removed = REMOTES.write().unwrap_or_else(PoisonError::into_inner).remove(id);
    drop(removed);
}

/// One plain path component: not empty, no `/`, not `.` or `..`.
fn plain_id(id: &str) -> bool {
    !(id.is_empty() || id == "." || id == ".." || id.contains('/'))
}

/// The virtual path of the absolute `remote` path on connection `id`, which must be a plain id
/// (as `register_remote` requires).
pub fn virtual_path(id: &str, remote: &Path) -> PathBuf {
    debug_assert!(plain_id(id), "connection id {id:?} is not one plain path component");
    let mut path = Path::new(VIRTUAL_ROOT).join(id);
    path.push(remote.strip_prefix("/").unwrap_or(remote));
    path
}

/// Connection id and absolute remote path of a virtual path; `None` for every other path.
pub fn split_virtual(path: &Path) -> Option<(String, PathBuf)> {
    let mut rest = path.strip_prefix(VIRTUAL_ROOT).ok()?.components();
    let Some(Component::Normal(id)) = rest.next() else { return None };
    Some((id.to_str()?.to_owned(), Path::new("/").join(rest.as_path())))
}

/// Whether `path` lies on a remote connection (a virtual path), connected or not. Code that works
/// on the local disk only (`std::fs`, Finder, Quick Look, the terminal) must leave such paths alone.
pub fn is_virtual(path: &Path) -> bool {
    split_virtual(path).is_some()
}

/// The folder above `path`. `None` at a server's root, as at `/`: going up never leaves a connection.
pub fn parent_dir(path: &Path) -> Option<&Path> {
    match split_virtual(path) {
        Some((_, remote)) if remote == Path::new("/") => None,
        _ => path.parent(),
    }
}

/// `path` as the user sees it: `sftp://user@host/remote path` for a virtual path (port 22 left
/// out), the path itself for every other one. Never the internal virtual prefix.
pub fn display_path(path: &Path) -> String {
    match split_virtual(path) {
        Some((id, remote)) => format!("sftp://{}{}", id.strip_suffix(":22").unwrap_or(&id), remote.display()),
        None => path.display().to_string(),
    }
}

/// Whether `a` and `b` lie on the same remote connection.
pub fn same_connection(a: &Path, b: &Path) -> bool {
    matches!((split_virtual(a), split_virtual(b)), (Some((x, _)), Some((y, _))) if x == y)
}

/// The file system that serves `path`, taking virtual paths: the local disk, or the registered
/// remote; `None` for a connection that is not registered. A transfer keeps the one it got and
/// compares it with a later answer (`Arc::ptr_eq`) to notice a disconnect or a new connection.
pub fn connected_fs(path: &Path) -> Option<Arc<dyn FileSystem>> {
    let Some((id, _)) = split_virtual(path) else { return Some(LOCAL.clone()) };
    REMOTES.read().unwrap_or_else(PoisonError::into_inner).get(&id).cloned()
}

/// The file system that serves `path`: the registered remote for a virtual path, else the local disk.
pub(super) fn fs_for(path: &Path) -> Arc<dyn FileSystem> {
    connected_fs(path).unwrap_or_else(|| DISCONNECTED.clone())
}

/// A registered remote: takes virtual paths, hands remote paths to `fs` and maps every returned
/// `Entry::path` back to a virtual one, so no `FileSystem` has to know about virtual paths.
struct Remote {
    id: String,
    fs: Arc<dyn FileSystem>,
}

impl Remote {
    fn remote_path(&self, path: &Path) -> PathBuf {
        split_virtual(path).map(|(_, remote)| remote).unwrap_or_else(|| path.to_path_buf())
    }

    fn virtualize(&self, entry: &mut Entry) {
        entry.path = virtual_path(&self.id, &entry.path);
    }
}

impl FileSystem for Remote {
    fn list_dir(&self, dir: &Path, cancel: &CancelToken, on_batch: &mut dyn FnMut(Vec<Entry>) -> bool) -> io::Result<()> {
        self.fs.list_dir(&self.remote_path(dir), cancel, &mut |mut batch| {
            batch.iter_mut().for_each(|entry| self.virtualize(entry));
            on_batch(batch)
        })
    }

    fn stat(&self, path: &Path) -> Entry {
        let mut entry = self.fs.stat(&self.remote_path(path));
        self.virtualize(&mut entry);
        entry
    }

    fn metadata(&self, path: &Path) -> io::Result<Meta> {
        self.fs.metadata(&self.remote_path(path))
    }

    fn open_file(&self, path: &Path) -> io::Result<Box<dyn Read + Send>> {
        self.fs.open_file(&self.remote_path(path))
    }

    fn create_file(&self, path: &Path) -> io::Result<Box<dyn NewFile>> {
        self.fs.create_file(&self.remote_path(path))
    }

    fn create_dir(&self, path: &Path) -> io::Result<()> {
        self.fs.create_dir(&self.remote_path(path))
    }

    fn create_dir_mode(&self, path: &Path, mode: u32) -> io::Result<()> {
        self.fs.create_dir_mode(&self.remote_path(path), mode)
    }

    fn rename_new(&self, from: &Path, to: &Path) -> io::Result<()> {
        self.fs.rename_new(&self.remote_path(from), &self.remote_path(to))
    }

    fn remove_file(&self, path: &Path) -> io::Result<()> {
        self.fs.remove_file(&self.remote_path(path))
    }

    fn remove_dir(&self, path: &Path) -> io::Result<()> {
        self.fs.remove_dir(&self.remote_path(path))
    }

    fn read_link(&self, path: &Path) -> io::Result<PathBuf> {
        self.fs.read_link(&self.remote_path(path))
    }

    fn symlink(&self, target: &Path, link: &Path) -> io::Result<()> {
        self.fs.symlink(target, &self.remote_path(link))
    }

    fn set_times_and_mode(&self, path: &Path, modified: Option<SystemTime>, mode: Option<u32>) -> io::Result<()> {
        self.fs.set_times_and_mode(&self.remote_path(path), modified, mode)
    }
}

/// Serves the virtual paths of a connection that is not (or no longer) registered.
struct Disconnected;

impl FileSystem for Disconnected {
    fn list_dir(&self, _dir: &Path, _cancel: &CancelToken, _on_batch: &mut dyn FnMut(Vec<Entry>) -> bool) -> io::Result<()> {
        Err(io::ErrorKind::NotConnected.into())
    }

    fn stat(&self, path: &Path) -> Entry {
        let name = path.file_name().unwrap_or_default().to_os_string();
        Entry {
            path: path.to_path_buf(),
            visibility: if name.as_bytes().first() == Some(&b'.') { Visibility::Hidden } else { Visibility::Normal },
            name,
            kind: Kind::Other,
            size: None,
            modified: None,
            error: Some(io::Error::from(io::ErrorKind::NotConnected).to_string()),
            tags: vec![],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fs::{BATCH, list_dir, stat_entry};
    use std::collections::BTreeMap;
    use std::ffi::OsStr;

    /// In-memory file system: a map of path to entry; a folder lists the entries whose parent it is.
    #[derive(Default)]
    struct MemFs {
        entries: BTreeMap<PathBuf, Entry>,
    }

    impl MemFs {
        fn add(&mut self, path: impl Into<PathBuf>, kind: Kind) {
            let path = path.into();
            let entry = Entry {
                name: path.file_name().unwrap_or_default().to_os_string(),
                path: path.clone(),
                kind,
                size: (kind != Kind::Dir).then_some(1),
                modified: None,
                visibility: Visibility::Normal,
                error: None,
                tags: vec![],
            };
            self.entries.insert(path, entry);
        }
    }

    impl FileSystem for MemFs {
        fn list_dir(&self, dir: &Path, cancel: &CancelToken, on_batch: &mut dyn FnMut(Vec<Entry>) -> bool) -> io::Result<()> {
            if !self.entries.get(dir).is_some_and(Entry::is_dir) {
                return Err(io::ErrorKind::NotFound.into());
            }
            let children: Vec<Entry> = self.entries.values().filter(|e| e.path.parent() == Some(dir)).cloned().collect();
            for batch in children.chunks(BATCH) {
                if cancel.is_cancelled() || !on_batch(batch.to_vec()) {
                    break;
                }
            }
            Ok(())
        }

        fn stat(&self, path: &Path) -> Entry {
            self.entries.get(path).cloned().unwrap_or_else(|| Entry {
                path: path.to_path_buf(),
                name: path.file_name().unwrap_or_default().to_os_string(),
                kind: Kind::Other,
                size: None,
                modified: None,
                visibility: Visibility::Normal,
                error: Some(io::Error::from(io::ErrorKind::NotFound).to_string()),
                tags: vec![],
            })
        }
    }

    fn mem_fs_with_files(count: usize) -> MemFs {
        let mut fs = MemFs::default();
        fs.add("/r", Kind::Dir);
        fs.add("/r/sub", Kind::Dir);
        fs.add("/r/sub/deep", Kind::File);
        for i in 0..count {
            fs.add(format!("/r/f{i:04}"), Kind::File);
        }
        fs
    }

    #[test]
    fn mem_fs_lists_direct_children_in_batches_through_the_trait() {
        let fs: &dyn FileSystem = &mem_fs_with_files(600);
        let mut sizes = vec![];
        fs.list_dir(Path::new("/r"), &CancelToken::new(), &mut |b| {
            sizes.push(b.len());
            true
        })
        .unwrap();
        assert_eq!(sizes, [BATCH, BATCH, 601 - 2 * BATCH], "600 files plus `sub`, never `sub/deep`");
        assert_eq!(fs.stat(Path::new("/r/sub")).kind, Kind::Dir);
        assert!(fs.stat(Path::new("/r/missing")).error.is_some());
        assert_eq!(fs.list_dir(Path::new("/r/f0001"), &CancelToken::new(), &mut |_| true).unwrap_err().kind(), io::ErrorKind::NotFound);
    }

    #[test]
    fn mem_fs_honours_cancel_and_an_early_stop() {
        let fs = mem_fs_with_files(1000);
        let cancel = CancelToken::new();
        let mut n = 0;
        fs.list_dir(Path::new("/r"), &cancel, &mut |b| {
            n += b.len();
            cancel.cancel();
            true
        })
        .unwrap();
        assert_eq!(n, BATCH);

        let mut calls = 0;
        fs.list_dir(Path::new("/r"), &CancelToken::new(), &mut |_| {
            calls += 1;
            false
        })
        .unwrap();
        assert_eq!(calls, 1);
    }

    #[test]
    fn fs_for_serves_ordinary_paths_from_the_local_disk() {
        let t = tempfile::tempdir().unwrap();
        std::fs::write(t.path().join("a.txt"), b"abc").unwrap();
        let mut names = vec![];
        fs_for(t.path())
            .list_dir(t.path(), &CancelToken::new(), &mut |b| {
                names.extend(b.into_iter().map(|e| e.name));
                true
            })
            .unwrap();
        assert_eq!(names, ["a.txt"]);
        assert_eq!(fs_for(t.path()).stat(&t.path().join("a.txt")).size, Some(3));
    }

    fn list_paths(dir: &Path) -> io::Result<Vec<PathBuf>> {
        let mut paths = vec![];
        list_dir(dir, &CancelToken::new(), |batch| {
            paths.extend(batch.into_iter().map(|e| e.path));
            true
        })?;
        Ok(paths)
    }

    #[test]
    fn a_registered_remote_serves_its_virtual_paths_with_virtual_entry_paths() {
        let odd_name = OsStr::from_bytes(b"caf\xe9 menu");
        let mut fs = MemFs::default();
        fs.add("/srv", Kind::Dir);
        fs.add("/srv/sub", Kind::Dir);
        fs.add(Path::new("/srv").join(odd_name), Kind::File);
        register_remote("vfs-list", Arc::new(fs)).unwrap();
        let v = |remote: &Path| virtual_path("vfs-list", remote);

        let mut listed = list_paths(&v(Path::new("/srv"))).unwrap();
        listed.sort();
        let mut expected = [v(Path::new("/srv/sub")), v(&Path::new("/srv").join(odd_name))];
        expected.sort();
        assert_eq!(listed, expected, "remote paths come back virtual, name bytes intact");

        let sub = stat_entry(&v(Path::new("/srv/sub")));
        assert_eq!((sub.kind, sub.path), (Kind::Dir, v(Path::new("/srv/sub"))));
        let missing = stat_entry(&v(Path::new("/srv/gone")));
        assert!(missing.error.is_some());
        assert_eq!(missing.path, v(Path::new("/srv/gone")));
        assert_eq!(list_paths(&v(Path::new("/nowhere"))).unwrap_err().kind(), io::ErrorKind::NotFound, "the remote's own error");
        unregister_remote("vfs-list");
    }

    #[test]
    fn virtual_paths_of_an_unregistered_connection_are_not_connected() {
        let mut fs = MemFs::default();
        fs.add("/srv", Kind::Dir);
        register_remote("vfs-drop", Arc::new(fs)).unwrap();
        let dir = virtual_path("vfs-drop", Path::new("/srv"));
        assert!(list_paths(&dir).is_ok());

        unregister_remote("vfs-drop");
        assert_eq!(list_paths(&dir).unwrap_err().kind(), io::ErrorKind::NotConnected);
        let entry = stat_entry(&dir);
        assert_eq!(entry.error, Some(io::Error::from(io::ErrorKind::NotConnected).to_string()));
        assert_eq!(entry.path, dir);
        let never = virtual_path("vfs-never-registered", Path::new("/"));
        assert_eq!(list_paths(&never).unwrap_err().kind(), io::ErrorKind::NotConnected);
    }

    #[test]
    fn virtual_paths_round_trip_with_spaces_and_non_utf8_names() {
        let remote = Path::new(OsStr::from_bytes(b"/home/my user/r\xe9sum\xe9 \xff.txt"));
        let path = virtual_path("me@host:22", remote);
        assert_eq!(split_virtual(&path), Some(("me@host:22".to_owned(), remote.to_path_buf())));
        assert_eq!(virtual_path("h", Path::new("/")), Path::new("/.wayfold-sftp/h"));
        assert_eq!(split_virtual(Path::new("/.wayfold-sftp/h")), Some(("h".to_owned(), PathBuf::from("/"))));
        for local in ["/Users/me", "/.wayfold-sftp", "/.wayfold-sftpx/h/a", "/.wayfold-sftp/../etc", "relative/.wayfold-sftp/h"] {
            assert_eq!(split_virtual(Path::new(local)), None, "{local}");
        }
    }

    #[test]
    fn split_virtual_is_case_sensitive_and_keeps_the_rest_as_given() {
        assert_eq!(split_virtual(Path::new("/.WAYFOLD-SFTP/h/a")), None);
        assert_eq!(split_virtual(Path::new("/.wayfold-sftp/h/")), Some(("h".to_owned(), PathBuf::from("/"))));
        assert_eq!(split_virtual(Path::new("/.wayfold-sftp/h/../x")), Some(("h".to_owned(), PathBuf::from("/../x"))));
    }

    #[test]
    fn going_up_stops_at_a_server_root_and_works_as_before_elsewhere() {
        let root = virtual_path("me@h:22", Path::new("/"));
        assert_eq!(parent_dir(&virtual_path("me@h:22", Path::new("/home"))), Some(root.as_path()));
        assert_eq!(parent_dir(&root), None);
        assert_eq!(parent_dir(Path::new("/Users/me")), Some(Path::new("/Users")));
        assert_eq!(parent_dir(Path::new("/")), None);
    }

    #[test]
    fn a_virtual_path_is_shown_as_an_sftp_address_without_the_default_port() {
        assert_eq!(display_path(&virtual_path("me@h:22", Path::new("/home/me"))), "sftp://me@h/home/me");
        assert_eq!(display_path(&virtual_path("me@[fe80::1]:2222", Path::new("/"))), "sftp://me@[fe80::1]:2222/");
        assert_eq!(display_path(Path::new("/Users/me")), "/Users/me");
    }

    #[test]
    fn registering_an_id_again_replaces_the_first_file_system() {
        let mut first = MemFs::default();
        first.add("/a", Kind::Dir);
        let mut second = MemFs::default();
        second.add("/b", Kind::Dir);
        register_remote("vfs-again", Arc::new(first)).unwrap();
        register_remote("vfs-again", Arc::new(second)).unwrap();
        assert!(stat_entry(&virtual_path("vfs-again", Path::new("/a"))).error.is_some(), "the first one is gone");
        assert_eq!(stat_entry(&virtual_path("vfs-again", Path::new("/b"))).kind, Kind::Dir);
        unregister_remote("vfs-again");
    }

    #[test]
    fn a_disconnected_dot_name_is_hidden() {
        let entry = stat_entry(&virtual_path("vfs-never-registered", Path::new("/home/.profile")));
        assert_eq!((entry.visibility, entry.error.is_some()), (Visibility::Hidden, true));
        assert_eq!(stat_entry(&virtual_path("vfs-never-registered", Path::new("/home/a"))).visibility, Visibility::Normal);
    }

    #[test]
    #[cfg(debug_assertions)]
    #[should_panic(expected = "not one plain path component")]
    fn virtual_path_refuses_an_id_that_is_not_one_component() {
        virtual_path("a/b", Path::new("/x"));
    }

    #[test]
    fn connection_ids_must_be_one_plain_path_component() {
        for bad in ["", ".", "..", "a/b", "/"] {
            let refused = register_remote(bad, Arc::new(MemFs::default())).unwrap_err();
            assert_eq!(refused.kind(), io::ErrorKind::InvalidInput, "{bad:?}");
        }
    }

    #[test]
    fn a_local_folder_named_like_the_virtual_root_stays_local() {
        let t = tempfile::tempdir().unwrap();
        let lookalike = t.path().join(".wayfold-sftp/vfs-local");
        std::fs::create_dir_all(&lookalike).unwrap();
        std::fs::write(lookalike.join("a.txt"), b"abc").unwrap();
        register_remote("vfs-local", Arc::new(MemFs::default())).unwrap();
        assert_eq!(list_paths(&lookalike).unwrap(), [lookalike.join("a.txt")]);
        assert_eq!(stat_entry(&lookalike.join("a.txt")).size, Some(3));
        unregister_remote("vfs-local");
    }
}
