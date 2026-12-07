//! Tree stamp (T-370): a fingerprint of a copied tree, so undo can tell whether the copy changed
//! since the transfer.

use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

/// Copies with more entries are not recorded for undo; this bounds the walk at the transfer's end.
pub const STAMP_MAX_ENTRIES: usize = 50_000;

/// A hash over every entry of a tree (relative path, kind, length, mtime and ctime of files, link text of
/// links; folder mtimes are ignored) plus the entry count. Equal stamps mean "unchanged". The
/// default stamp has no entries, so it matches no tree.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TreeStamp {
    hash: u64,
    entries: u64,
}

/// `None` over `max_entries`, on a read error or when `path` is missing. Never follows symlinks.
pub fn tree_stamp(path: &Path, max_entries: usize) -> Option<TreeStamp> {
    let mut stamp = TreeStamp { hash: 0, entries: 0 };
    add_entry(path, &mut PathBuf::new(), max_entries as u64, &mut stamp)?;
    Some(stamp)
}

// Entry hashes are summed, so the order `read_dir` returns entries in does not matter and no list of
// names is kept: memory stays constant (one open folder per level, as in the transfer walk).
fn add_entry(path: &Path, rel: &mut PathBuf, max: u64, stamp: &mut TreeStamp) -> Option<()> {
    stamp.entries += 1;
    if stamp.entries > max {
        return None;
    }
    let md = fs::symlink_metadata(path).ok()?;
    stamp.hash = stamp.hash.wrapping_add(entry_hash(rel, &md, path)?);
    if md.is_dir() {
        for entry in fs::read_dir(path).ok()? {
            let name = entry.ok()?.file_name();
            rel.push(&name);
            add_entry(&path.join(&name), rel, max, stamp)?;
            rel.pop();
        }
    }
    Some(())
}

fn entry_hash(rel: &Path, md: &fs::Metadata, path: &Path) -> Option<u64> {
    let ft = md.file_type();
    let mut h = blake3::Hasher::new();
    // Paths never contain NUL, so the separator keeps path and fields apart.
    h.update(rel.as_os_str().as_bytes()).update(&[0]);
    if ft.is_dir() {
        h.update(b"d");
    } else if ft.is_symlink() {
        h.update(b"l").update(fs::read_link(path).ok()?.as_os_str().as_bytes());
    } else if ft.is_file() {
        // The ctime also moves on permission, tag and other xattr changes: undo then refuses.
        h.update(b"f").update(&md.len().to_le_bytes());
        for time in [md.mtime(), md.mtime_nsec(), md.ctime(), md.ctime_nsec()] {
            h.update(&time.to_le_bytes());
        }
    } else {
        h.update(b"o");
    }
    let mut first = [0; 8];
    h.finalize_xof().fill(&mut first);
    Some(u64::from_le_bytes(first))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::{PermissionsExt, symlink};
    use std::time::{Duration, SystemTime};

    fn stamp(p: &Path) -> TreeStamp {
        tree_stamp(p, STAMP_MAX_ENTRIES).expect("stamp")
    }

    /// `root/f` (file), `root/sub/g` (file), `root/link` -> `sub`.
    fn sample() -> (tempfile::TempDir, PathBuf) {
        let t = tempfile::tempdir().unwrap();
        let root = t.path().join("root");
        fs::create_dir_all(root.join("sub")).unwrap();
        fs::write(root.join("f"), b"one").unwrap();
        fs::write(root.join("sub/g"), b"two").unwrap();
        symlink("sub", root.join("link")).unwrap();
        (t, root)
    }

    fn set_mtime(p: &Path, t: SystemTime) {
        fs::File::options().write(true).open(p).unwrap().set_modified(t).unwrap();
    }

    #[test]
    fn the_same_tree_gives_the_same_stamp_and_folder_mtimes_do_not_count() {
        let (_t, root) = sample();
        let before = stamp(&root);
        assert_eq!(stamp(&root), before);
        let sub = fs::File::open(root.join("sub")).unwrap();
        sub.set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000)).unwrap();
        assert_eq!(stamp(&root), before, "a folder's own mtime is ignored");
    }

    #[test]
    fn edits_adds_removes_renames_and_kind_changes_change_the_stamp() {
        type Change = fn(&Path);
        let changes: [(&str, Change); 8] = [
            ("content length", |r| fs::write(r.join("sub/g"), b"longer").unwrap()),
            ("mtime only", |r| set_mtime(&r.join("f"), SystemTime::UNIX_EPOCH + Duration::from_secs(42))),
            ("permissions only", |r| fs::set_permissions(r.join("f"), fs::Permissions::from_mode(0o600)).unwrap()),
            ("added file", |r| fs::write(r.join("sub/new"), b"").unwrap()),
            ("removed file", |r| fs::remove_file(r.join("f")).unwrap()),
            ("renamed file", |r| fs::rename(r.join("f"), r.join("f2")).unwrap()),
            ("link text", |r| {
                fs::remove_file(r.join("link")).unwrap();
                symlink("f", r.join("link")).unwrap();
            }),
            ("folder replaced by a file", |r| {
                fs::remove_dir_all(r.join("sub")).unwrap();
                fs::write(r.join("sub"), b"").unwrap();
            }),
        ];
        for (what, change) in changes {
            let (_t, root) = sample();
            let before = stamp(&root);
            change(&root);
            assert_ne!(stamp(&root), before, "{what}");
        }
    }

    #[test]
    fn a_symlink_to_a_folder_is_not_followed() {
        let (t, root) = sample();
        let outside = t.path().join("outside");
        fs::create_dir(&outside).unwrap();
        symlink(&outside, root.join("out")).unwrap();
        let before = stamp(&root);
        fs::write(outside.join("x"), b"x").unwrap();
        assert_eq!(stamp(&root), before, "the linked folder's content is not part of the tree");
        assert_eq!(stamp(&root.join("out")).entries, 1, "a link is one entry");
    }

    #[test]
    fn over_the_cap_or_missing_gives_none() {
        let (_t, root) = sample();
        // root, f, sub, sub/g, link
        assert!(tree_stamp(&root, 5).is_some());
        assert_eq!(tree_stamp(&root, 4), None);
        assert_eq!(tree_stamp(&root.join("missing"), STAMP_MAX_ENTRIES), None);
    }
}
