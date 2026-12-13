//! Undo for reversible operations only (rename, batch rename, create, trash, same-volume move,
//! permissions, copy, move to another volume). Each step checks that the file is still the one the
//! operation touched (device + inode, for permissions also the mode it was given, for a copy also
//! its tree stamp) and reports a conflict instead of overwriting anything. Undo only moves items
//! or puts them in the Trash; it never deletes permanently.
//!
//! Not undoable, so never recorded: a copy with Replace, a move to another volume with Replace or
//! Keep both, Merge, failed, skipped or cancelled items, and copies of more than `STAMP_MAX_ENTRIES`
//! entries. A same-volume move that replaced an item is recorded as `Renamed`; its undo leaves the
//! replaced item in the Trash. A copy changed after the transfer (content, added or removed entries,
//! or permissions, tags or other extended attributes of a file in it, which all change the file's
//! ctime in the stamp; a folder's own mode and attributes are not stamped) is refused. Cancelling a
//! move back leaves the items not moved yet on the other volume.

use super::fileops::{rename_set, restore};
use super::journal::{JournalOp, journaled};
use super::stamp::{STAMP_MAX_ENTRIES, TreeStamp, tree_stamp};
use super::trash::move_to_trash;
use super::{FileIdentity, ItemOutcome, ItemResult, TransferMode, TransferRequest, Verify, identity};
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RenamedItem {
    pub from: PathBuf,
    pub to: PathBuf,
    /// Identity of the file being renamed (same before and after a same-volume rename).
    pub identity: FileIdentity,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TrashedItem {
    pub original: PathBuf,
    pub trashed: PathBuf,
    pub identity: FileIdentity,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CreatedItem {
    pub path: PathBuf,
    pub identity: FileIdentity,
}

/// A permissions change (T-367): undo sets `old_mode` again while the item is still the same one
/// and still has `new_mode`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PermissionsItem {
    pub path: PathBuf,
    pub old_mode: u32,
    pub new_mode: u32,
    pub identity: FileIdentity,
}

/// A copy a transfer made (T-370): undo moves it to the Trash while it is still the same item
/// with the same tree stamp.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CopiedItem {
    pub path: PathBuf,
    pub identity: FileIdentity,
    pub stamp: TreeStamp,
}

/// A move to another volume that kept its name (T-370): undo moves `to` back into `from`'s folder
/// with a reverse transfer (see `move_back_requests`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MovedAcrossItem {
    pub from: PathBuf,
    pub to: PathBuf,
    /// Identity of the item at `to` after the move.
    pub identity: FileIdentity,
}

/// Returned by reversible operations; the UI keeps these on its undo stack.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UndoAction {
    /// Rename, batch rename or same-volume move.
    Renamed(Vec<RenamedItem>),
    /// New folder, new file or a batch of aliases.
    Created(Vec<CreatedItem>),
    Trashed(Vec<TrashedItem>),
    /// Folders come before their contents, the order in which undo restores them.
    Permissions(Vec<PermissionsItem>),
    /// Copies made by a transfer (no Replace, no Merge).
    Copied(Vec<CopiedItem>),
    /// Moves to another volume; undone through the transfer queue with `move_back_requests`.
    MovedAcross(Vec<MovedAcrossItem>),
}

pub fn undo(action: &UndoAction) -> Vec<ItemResult> {
    match action {
        UndoAction::Renamed(items) => {
            let back: Vec<_> = items.iter().map(|i| RenamedItem { from: i.to.clone(), to: i.from.clone(), identity: i.identity }).collect();
            rename_set(&back).0
        }
        UndoAction::Trashed(items) => items.iter().map(restore).collect(),
        UndoAction::Created(items) => items.iter().map(|i| undo_create(&i.path, i.identity)).collect(),
        UndoAction::Permissions(items) => items.iter().map(crate::perms::restore).collect(),
        UndoAction::Copied(items) => items.iter().map(undo_copy).collect(),
        // The moves back need the transfer queue: this returns only the items that cannot go back.
        UndoAction::MovedAcross(items) => move_back_requests(items, Verify::Off).1,
    }
}

/// Reverse Move transfers for the items still at their target (one per original folder), and a
/// failure for each item that changed or is gone. A name taken again at the original place goes
/// through the transfer's normal conflict dialog.
pub fn move_back_requests(items: &[MovedAcrossItem], verify: Verify) -> (Vec<TransferRequest>, Vec<ItemResult>) {
    let (mut requests, mut refused) = (Vec::<TransferRequest>::new(), Vec::new());
    for item in items {
        if identity(&item.to).ok() != Some(item.identity) {
            refused.push(ItemResult::failed(&item.to, "changed or removed since it was moved"));
            continue;
        }
        let dir = item.from.parent().unwrap_or(Path::new("/"));
        match requests.iter_mut().find(|r| r.dest_dir == dir) {
            Some(r) => r.sources.push(item.to.clone()),
            None => requests.push(TransferRequest {
                mode: TransferMode::Move,
                sources: vec![item.to.clone()],
                dest_dir: dir.to_path_buf(),
                verify,
                names: None,
            }),
        }
    }
    (requests, refused)
}

/// Undoing a copy moves it to the trash, and only while its tree is unchanged since the copy.
fn undo_copy(item: &CopiedItem) -> ItemResult {
    let path = &item.path;
    // Identity last, right before the trash: the stamp walk of a big folder takes a while.
    if tree_stamp(path, STAMP_MAX_ENTRIES) != Some(item.stamp) || identity(path).ok() != Some(item.identity) {
        return ItemResult::failed(path, "changed or removed since it was copied");
    }
    trash_item(path)
}

/// Undoing a create moves the item to the trash, and only while it is still empty.
fn undo_create(path: &Path, id: FileIdentity) -> ItemResult {
    if identity(path).ok() != Some(id) {
        return ItemResult::failed(path, "the item was changed or removed since it was created");
    }
    let has_content = match fs::symlink_metadata(path) {
        Ok(md) if md.is_dir() => fs::read_dir(path).map(|mut d| d.next().is_some()).unwrap_or(true),
        Ok(md) => md.is_file() && md.len() > 0,
        Err(_) => true,
    };
    if has_content {
        return ItemResult::failed(path, "the item has content now and was not removed");
    }
    trash_item(path)
}

fn trash_item(path: &Path) -> ItemResult {
    match journaled(JournalOp::Trash, path, path, || move_to_trash(path)) {
        Ok(trashed) => ItemResult::new(path, ItemOutcome::Done(trashed)),
        Err(e) => ItemResult::failed(path, e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ops::{create_folder, rename, test_env, trash};
    use std::ffi::OsStr;

    #[test]
    fn f02_undo_rename_create_and_trash() {
        test_env();
        let t = tempfile::tempdir().unwrap();
        let a = t.path().join("a.txt");
        fs::write(&a, b"a").unwrap();

        let u = rename(&a, OsStr::new("b.txt")).unwrap();
        assert!(matches!(undo(&u)[0].outcome, ItemOutcome::Done(_)));
        assert_eq!(fs::read(&a).unwrap(), b"a");

        let (folder, u) = create_folder(t.path(), OsStr::new("new")).unwrap();
        assert!(matches!(undo(&u)[0].outcome, ItemOutcome::Done(_)));
        assert!(!folder.exists());

        let (r, u) = trash(std::slice::from_ref(&a));
        assert!(matches!(r[0].outcome, ItemOutcome::Done(_)) && !a.exists());
        assert!(matches!(undo(&u.expect("trash undo"))[0].outcome, ItemOutcome::Done(_)));
        assert_eq!(fs::read(&a).unwrap(), b"a");

        let (r, u) = trash(&[t.path().join("missing")]);
        assert!(matches!(r[0].outcome, ItemOutcome::Failed(_)));
        assert!(u.is_none(), "a trash where nothing reached the Trash must not leave an undo entry");
    }

    #[test]
    fn undo_of_a_created_batch_skips_a_changed_item_and_removes_the_rest() {
        test_env();
        let t = tempfile::tempdir().unwrap();
        let a = t.path().join("a");
        fs::write(&a, b"a").unwrap();
        let (l1, l2) = (t.path().join("a alias"), t.path().join("a alias 2"));
        let items = vec![crate::ops::create_symlink(&a, &l1).unwrap(), crate::ops::create_symlink(&a, &l2).unwrap()];
        fs::rename(&l1, t.path().join("moved")).unwrap();
        let r = undo(&UndoAction::Created(items));
        assert!(matches!(r[0].outcome, ItemOutcome::Failed(_)), "the renamed alias is reported, not touched");
        assert!(matches!(r[1].outcome, ItemOutcome::Done(_)), "the untouched alias is still undone");
        assert!(l2.symlink_metadata().is_err() && t.path().join("moved").symlink_metadata().is_ok());
    }

    /// A folder `name` with a file `f` and a subfolder `sub` holding `g`, recorded as a copy.
    fn copied(dir: &Path, name: &str) -> CopiedItem {
        let path = dir.join(name);
        fs::create_dir_all(path.join("sub")).unwrap();
        fs::write(path.join("f"), name).unwrap();
        fs::write(path.join("sub/g"), b"g").unwrap();
        CopiedItem { identity: identity(&path).unwrap(), stamp: tree_stamp(&path, STAMP_MAX_ENTRIES).unwrap(), path }
    }

    #[test]
    fn undo_of_copies_trashes_the_unchanged_ones_and_refuses_changed_ones() {
        test_env();
        let t = tempfile::tempdir().unwrap();
        let mut items: Vec<_> = ["same", "edited", "added", "removed"].iter().map(|n| copied(t.path(), n)).collect();
        let p = |i: usize| t.path().join(["same", "edited", "added", "removed", "recreated"][i]);
        fs::write(p(1).join("sub/g"), b"edited").unwrap();
        fs::write(p(2).join("new"), b"").unwrap();
        fs::remove_file(p(3).join("f")).unwrap();
        // A new folder put at the path, holding the very same `sub`: folder times do not count, so
        // the stamp stays (a moved file would get a new ctime) and only the identity tells.
        let recreated = p(4);
        fs::create_dir_all(recreated.join("sub")).unwrap();
        fs::write(recreated.join("sub/g"), b"g").unwrap();
        let stamp = tree_stamp(&recreated, STAMP_MAX_ENTRIES).unwrap();
        items.push(CopiedItem { identity: identity(&recreated).unwrap(), stamp, path: recreated.clone() });
        fs::rename(&recreated, t.path().join("old")).unwrap();
        fs::create_dir(&recreated).unwrap();
        fs::rename(t.path().join("old/sub"), recreated.join("sub")).unwrap();
        assert_eq!(tree_stamp(&recreated, STAMP_MAX_ENTRIES), Some(stamp));

        let results = undo(&UndoAction::Copied(items.clone()));
        let ItemOutcome::Done(trashed) = &results[0].outcome else { panic!("the unchanged copy is trashed: {results:?}") };
        assert!(!p(0).exists() && trashed.join("sub/g").exists(), "moved to the Trash with its content, not deleted");
        for (i, r) in results.iter().enumerate().skip(1) {
            assert!(matches!(&r.outcome, ItemOutcome::Failed(why) if why.contains("changed")), "{i}: {r:?}");
            assert!(p(i).exists(), "{i}: a changed copy stays");
        }
    }

    #[test]
    fn move_back_requests_group_by_original_folder_and_refuse_changed_targets() {
        let t = tempfile::tempdir().unwrap();
        let (a, b, c) = (t.path().join("a"), t.path().join("b"), t.path().join("c"));
        for p in [&a, &b, &c] {
            fs::write(p, b"x").unwrap();
        }
        let item =
            |from: &str, to: &Path| MovedAcrossItem { from: PathBuf::from(from), to: to.to_path_buf(), identity: identity(to).unwrap() };
        let items = [item("/one/a", &a), item("/two/b", &b), item("/one/c", &c)];
        fs::remove_file(&b).unwrap();
        fs::write(&b, b"x").unwrap();

        let (requests, refused) = move_back_requests(&items, Verify::Size);
        let expected = TransferRequest {
            mode: TransferMode::Move,
            sources: vec![a.clone(), c.clone()],
            dest_dir: PathBuf::from("/one"),
            verify: Verify::Size,
            names: None,
        };
        assert_eq!(requests, vec![expected]);
        assert_eq!(refused.len(), 1);
        assert_eq!(refused[0].path, b);
        assert_eq!(undo(&UndoAction::MovedAcross(items.to_vec())), refused, "the sync path reports only the refused items");
        assert!(a.exists() && c.exists(), "nothing is moved by computing the requests");
    }

    #[test]
    fn f02_undo_reports_conflicts_instead_of_overwriting() {
        test_env();
        let t = tempfile::tempdir().unwrap();
        let a = t.path().join("a");
        fs::write(&a, b"a").unwrap();
        let u = rename(&a, OsStr::new("b")).unwrap();
        fs::write(&a, b"new a").unwrap(); // original name taken again
        assert!(matches!(undo(&u)[0].outcome, ItemOutcome::Failed(_)));
        assert_eq!(fs::read(&a).unwrap(), b"new a");
        assert_eq!(fs::read(t.path().join("b")).unwrap(), b"a");

        // Identity check: a different file at the renamed path is not moved back.
        fs::remove_file(&a).unwrap();
        fs::remove_file(t.path().join("b")).unwrap();
        fs::write(t.path().join("b"), b"other").unwrap();
        assert!(matches!(undo(&u)[0].outcome, ItemOutcome::Failed(_)));
        assert!(!a.exists());

        // A created folder that gained content stays.
        let (folder, u) = create_folder(t.path(), OsStr::new("f")).unwrap();
        fs::write(folder.join("x"), b"").unwrap();
        assert!(matches!(undo(&u)[0].outcome, ItemOutcome::Failed(_)));
        assert!(folder.join("x").exists());
    }
}
