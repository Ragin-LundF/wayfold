//! New Folder, Rename and Delete on a server (NW-99), on virtual paths through the connection's
//! `FileSystem`. A server has no Trash and these keep no journal and record no undo: Delete
//! removes for good, so the UI first shows the count of `plan_delete` and asks.

use super::fileops::child;
use super::transfer::remote::list_entries;
use super::{ItemResult, unique_name_in};
use crate::fs::{FileSystem, Kind, connected_fs, display_path};
use crate::pool::CancelToken;
use crate::sftp::client::CONNECTION_LOST;
use std::collections::{HashMap, HashSet};
use std::ffi::OsStr;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// A folder of the plan that is no longer a folder when its contents are deleted.
const CHANGED: &str = "changed since the count";

fn connection(path: &Path) -> io::Result<Arc<dyn FileSystem>> {
    connected_fs(path).ok_or_else(|| io::Error::new(io::ErrorKind::NotConnected, CONNECTION_LOST))
}

/// Creates the folder `name` in `dir`, or the first free numbered name (`unique_name`) when it is
/// taken; returns its path.
pub fn create_folder(dir: &Path, name: &OsStr) -> io::Result<PathBuf> {
    let fs = connection(dir)?;
    let wanted = child(dir, name)?;
    let target = if fs.metadata(&wanted).is_err() { wanted } else { unique_name_in(dir, name, |p| fs.metadata(p).is_ok()) };
    // As `mkdir` does locally: the server applies its umask.
    fs.create_dir_mode(&target, 0o777)?;
    Ok(target)
}

/// Renames `path` to `new_name` in its folder; never replaces an existing item. Returns the new path.
pub fn rename(path: &Path, new_name: &OsStr) -> io::Result<PathBuf> {
    let to = child(path.parent().unwrap_or(Path::new("/")), new_name)?;
    if to == path {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "name unchanged"));
    }
    connection(path)?.rename_new(path, &to)?;
    Ok(to)
}

/// Everything a delete removes, each item with whether it is a folder, in walk order: a folder
/// before its contents. Links are items of their own, never followed.
pub struct DeletePlan(Vec<(PathBuf, bool)>);

impl DeletePlan {
    /// The number of items, folders and their contents included.
    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

/// Walks `paths` (on one connection) and their folders' contents. Fails on the first folder that
/// cannot be listed or that holds a name a server must not send (`..`, `a/b`): then nothing could
/// be counted right. Items that are gone already are left out.
pub fn plan_delete(paths: &[PathBuf], cancel: &CancelToken) -> io::Result<DeletePlan> {
    let Some(first) = paths.first() else { return Ok(DeletePlan(Vec::new())) };
    let fs = connection(first)?;
    let mut items = Vec::new();
    for path in paths {
        match fs.metadata(path) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            meta => items.push((path.clone(), meta?.kind == Kind::Dir)),
        }
    }
    // A loop, not recursion: a hostile server could nest folders without end.
    let mut next = 0;
    while next < items.len() {
        if cancel.is_cancelled() {
            return Err(io::ErrorKind::Interrupted.into());
        }
        let (dir, is_dir) = items[next].clone();
        next += 1;
        if !is_dir {
            continue;
        }
        let (entries, refused) = list_entries(fs.as_ref(), &dir, cancel).map_err(|e| in_folder(&dir, e))?;
        if let Some(bad) = refused.first() {
            return Err(in_folder(&dir, format!("refused the unsafe name {:?} from the server", bad.name)));
        }
        items.extend(entries.into_iter().map(|e| (dir.join(&e.name), e.kind == Kind::Dir)));
    }
    Ok(DeletePlan(items))
}

fn in_folder(dir: &Path, e: impl std::fmt::Display) -> io::Error {
    io::Error::other(format!("{}: {e}", display_path(dir)))
}

/// Removes what `plan` holds, contents before their folder, until `cancel`. An item that fails
/// keeps its folders (they cannot be emptied); only it is reported. A folder that is no longer one
/// (swapped for a link since the count) fails and keeps everything in and above it. Items gone
/// meanwhile count as removed. Returns how many items were removed, and the failures.
pub fn delete(plan: &DeletePlan, cancel: &CancelToken) -> (usize, Vec<ItemResult>) {
    let (mut removed, mut failures) = (0, Vec::new());
    let folders: HashSet<&Path> = plan.0.iter().filter(|(_, is_dir)| *is_dir).map(|(p, _)| p.as_path()).collect();
    let mut checked = HashMap::new();
    let mut kept: HashSet<&Path> = HashSet::new();
    for (path, is_dir) in plan.0.iter().rev() {
        if cancel.is_cancelled() {
            break;
        }
        if kept.contains(path.as_path()) {
            kept.extend(path.parent());
            continue;
        }
        // Looked up per item: a Disconnect stops the delete.
        let Some(fs) = connected_fs(path) else {
            failures.push(ItemResult::failed(path, CONNECTION_LOST));
            break;
        };
        let (failed, e) = match check_folders_above(fs.as_ref(), path, &folders, &mut checked) {
            Err(None) => continue,
            Err(Some(changed)) => changed,
            Ok(()) => match if *is_dir { fs.remove_dir(path) } else { fs.remove_file(path) } {
                Ok(()) => {
                    removed += 1;
                    continue;
                }
                Err(e) if e.kind() == io::ErrorKind::NotFound => {
                    removed += 1;
                    continue;
                }
                Err(e) => (path.as_path(), e),
            },
        };
        let lost = matches!(e.kind(), io::ErrorKind::NotConnected | io::ErrorKind::TimedOut);
        failures.push(ItemResult::failed(failed, e));
        if lost {
            break;
        }
        // The failed item itself too: a changed folder comes up later in the loop.
        kept.insert(failed);
        kept.extend(failed.parent());
    }
    (removed, failures)
}

/// Checks the planned folders above `path`, top-down and each once (`checked`), that they are still
/// folders: the server would follow a folder swapped for a link and remove what it points to.
/// `Err(None)` for a folder that failed before; a gone folder passes (its contents are gone too).
/// shortcut: a swap between this check and the remove still slips through (SFTP v3 has no
/// folder-relative remove); upgrade if a server extension offers one.
fn check_folders_above<'a>(
    fs: &dyn FileSystem,
    path: &'a Path,
    folders: &HashSet<&Path>,
    checked: &mut HashMap<&'a Path, bool>,
) -> Result<(), Option<(&'a Path, io::Error)>> {
    let above: Vec<&Path> = path.ancestors().skip(1).take_while(|dir| folders.contains(dir)).collect();
    for dir in above.into_iter().rev() {
        match checked.get(dir) {
            Some(true) => continue,
            Some(false) => return Err(None),
            None => {}
        }
        let still = match fs.metadata(dir) {
            Ok(meta) if meta.kind == Kind::Dir => Ok(()),
            Ok(_) => Err(io::Error::other(CHANGED)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e),
        };
        checked.insert(dir, still.is_ok());
        still.map_err(|e| Some((dir, e)))?;
    }
    Ok(())
}
