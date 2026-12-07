use super::vfs::{FileSystem, Meta, NewFile, fs_for};
use super::{Entry, Kind, Visibility};
use crate::pool::CancelToken;
use std::fs::{self, OpenOptions};
use std::io::{self, Read, Write};
use std::os::macos::fs::MetadataExt;
use std::os::unix::fs::{OpenOptionsExt as _, PermissionsExt as _};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// Entries per progressive batch sent to the UI.
pub const BATCH: usize = 256;

const UF_HIDDEN: u32 = 0x8000;

/// `FileSystem::stat` of the file system that serves `path` (dispatches to `fs_for(path)`).
pub fn stat_entry(path: &Path) -> Entry {
    fs_for(path).stat(path)
}

/// `FileSystem::list_dir` of the file system that serves `dir` (dispatches to `fs_for(dir)`).
pub fn list_dir(dir: &Path, cancel: &CancelToken, mut on_batch: impl FnMut(Vec<Entry>) -> bool) -> io::Result<()> {
    fs_for(dir).list_dir(dir, cancel, &mut on_batch)
}

/// The Mac's own disk.
pub(super) struct LocalFs;

impl FileSystem for LocalFs {
    fn stat(&self, path: &Path) -> Entry {
        let name = path.file_name().map(|n| n.to_os_string()).unwrap_or_else(|| path.as_os_str().to_os_string());
        let dot = name.as_encoded_bytes().first() == Some(&b'.');
        match fs::symlink_metadata(path) {
            Ok(md) => {
                let ft = md.file_type();
                let kind = if ft.is_symlink() {
                    match fs::metadata(path) {
                        Ok(t) => Kind::Symlink { to_dir: t.is_dir(), broken: false },
                        Err(_) => Kind::Symlink { to_dir: false, broken: true },
                    }
                } else if ft.is_dir() {
                    Kind::Dir
                } else if ft.is_file() {
                    Kind::File
                } else {
                    Kind::Other
                };
                let visibility = if dot {
                    Visibility::Hidden
                } else if md.st_flags() & UF_HIDDEN != 0 {
                    Visibility::System
                } else {
                    Visibility::Normal
                };
                Entry {
                    path: path.to_path_buf(),
                    name,
                    kind,
                    size: (!ft.is_dir()).then_some(md.len()),
                    modified: md.modified().ok(),
                    visibility,
                    error: None,
                    tags: super::tags::read(path),
                }
            }
            Err(e) => Entry {
                path: path.to_path_buf(),
                name,
                kind: Kind::Other,
                size: None,
                modified: None,
                visibility: if dot { Visibility::Hidden } else { Visibility::Normal },
                error: Some(e.to_string()),
                tags: vec![],
            },
        }
    }

    fn list_dir(&self, dir: &Path, cancel: &CancelToken, on_batch: &mut dyn FnMut(Vec<Entry>) -> bool) -> io::Result<()> {
        let mut batch = Vec::with_capacity(BATCH);
        for item in fs::read_dir(dir)? {
            if cancel.is_cancelled() {
                return Ok(());
            }
            let path = match item {
                Ok(d) => d.path(),
                Err(e) => {
                    tracing::debug!("readdir entry error in {}: {e}", dir.display());
                    continue;
                }
            };
            batch.push(self.stat(&path));
            if batch.len() == BATCH && !on_batch(std::mem::replace(&mut batch, Vec::with_capacity(BATCH))) {
                return Ok(());
            }
        }
        if !batch.is_empty() && !cancel.is_cancelled() {
            on_batch(batch);
        }
        Ok(())
    }

    fn metadata(&self, path: &Path) -> io::Result<Meta> {
        let md = fs::symlink_metadata(path)?;
        let ft = md.file_type();
        let kind = if ft.is_symlink() {
            Kind::Symlink { to_dir: false, broken: false }
        } else if ft.is_dir() {
            Kind::Dir
        } else if ft.is_file() {
            Kind::File
        } else {
            Kind::Other
        };
        Ok(Meta { kind, len: md.len(), modified: md.modified().ok(), mode: Some(md.permissions().mode() & 0o7777) })
    }

    fn open_file(&self, path: &Path) -> io::Result<Box<dyn Read + Send>> {
        Ok(Box::new(OpenOptions::new().read(true).custom_flags(libc::O_NOFOLLOW).open(path)?))
    }

    fn create_file(&self, path: &Path) -> io::Result<Box<dyn NewFile>> {
        Ok(Box::new(LocalNewFile(OpenOptions::new().write(true).create_new(true).mode(0o600).open(path)?)))
    }

    fn create_dir(&self, path: &Path) -> io::Result<()> {
        fs::create_dir(path)
    }

    fn rename_new(&self, from: &Path, to: &Path) -> io::Result<()> {
        crate::ops::rename_excl(from, to)
    }

    fn remove_file(&self, path: &Path) -> io::Result<()> {
        fs::remove_file(path)
    }

    fn remove_dir(&self, path: &Path) -> io::Result<()> {
        fs::remove_dir(path)
    }

    fn read_link(&self, path: &Path) -> io::Result<PathBuf> {
        fs::read_link(path)
    }

    fn symlink(&self, target: &Path, link: &Path) -> io::Result<()> {
        std::os::unix::fs::symlink(target, link)
    }

    /// Follows a final symlink: call it on files and folders only.
    fn set_times_and_mode(&self, path: &Path, modified: Option<SystemTime>, mode: Option<u32>) -> io::Result<()> {
        if let Some(time) = modified {
            fs::File::open(path)?.set_modified(time)?;
        }
        if let Some(mode) = mode {
            fs::set_permissions(path, fs::Permissions::from_mode(mode))?;
        }
        Ok(())
    }
}

struct LocalNewFile(fs::File);

impl Write for LocalNewFile {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.0.flush()
    }
}

impl NewFile for LocalNewFile {
    fn commit(self: Box<Self>) -> io::Result<()> {
        self.0.sync_all()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_in_batches_and_classifies() {
        let t = tempfile::tempdir().unwrap();
        for i in 0..600 {
            fs::write(t.path().join(format!("f{i}")), b"x").unwrap();
        }
        fs::write(t.path().join(".dot"), b"").unwrap();
        fs::create_dir(t.path().join("sub")).unwrap();
        std::os::unix::fs::symlink(t.path().join("sub"), t.path().join("link")).unwrap();
        std::os::unix::fs::symlink(t.path().join("missing"), t.path().join("broken")).unwrap();

        let mut sizes = vec![];
        let mut all = vec![];
        list_dir(t.path(), &CancelToken::new(), |b| {
            sizes.push(b.len());
            all.extend(b);
            true
        })
        .unwrap();
        assert_eq!(all.len(), 604);
        assert!(sizes.iter().all(|&s| s <= BATCH));
        let find = |n: &str| all.iter().find(|e| e.name == n).unwrap();
        assert_eq!(find(".dot").visibility, Visibility::Hidden);
        assert_eq!(find("sub").kind, Kind::Dir);
        assert!(find("link").is_dir());
        assert_eq!(find("broken").kind, Kind::Symlink { to_dir: false, broken: true });
        assert_eq!(find("f1").size, Some(1));
    }

    #[test]
    fn cancel_stops_listing() {
        let t = tempfile::tempdir().unwrap();
        for i in 0..1000 {
            fs::write(t.path().join(format!("f{i}")), b"").unwrap();
        }
        let c = CancelToken::new();
        let mut n = 0;
        list_dir(t.path(), &c, |b| {
            n += b.len();
            c.cancel();
            true
        })
        .unwrap();
        assert_eq!(n, BATCH);
    }

    #[test]
    fn system_flag_is_classified() {
        // ~/Library carries UF_HIDDEN on macOS.
        let lib = std::env::var_os("HOME").map(|h| Path::new(&h).join("Library"));
        if let Some(lib) = lib.filter(|p| p.exists()) {
            assert_eq!(stat_entry(&lib).visibility, Visibility::System);
        }
    }
}
