//! Duplicate finder (T-365): files with identical content inside a Disk Usage tree. No new
//! directory scan and nothing persisted: the candidates come from the scan's `UsageNode` tree,
//! then same size → BLAKE3 of the first 64 KiB → full BLAKE3, each stage only for files that
//! still have a twin. Hardlinks never show up (the scan counts a second link with size 0), links
//! and other non-regular files are never hashed, and files in a folded "smaller files" node have
//! no names, so they are only counted.

use crate::pool::CancelToken;
use crate::tools::compare::{hash_file, hash_prefix};
use crate::tools::diskusage::UsageNode;
use std::collections::{HashMap, HashSet};
use std::fs::{self, Metadata};
use std::hash::Hash;
use std::io;
use std::os::unix::fs::MetadataExt as _;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// Bytes the cheap first pass reads per file. Files up to this size are done after it.
pub const PREFIX_LEN: u64 = 64 * 1024;

const CHANGED: &str = "changed since the scan";

/// The files a search hashes: those of the tree whose size another file shares.
#[derive(Debug, Default)]
pub struct Candidates {
    files: Vec<(PathBuf, u64)>,
    /// Files in folded summary nodes (folders with more than 500 files): not checked.
    pub skipped_folded: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DupFile {
    pub path: PathBuf,
    pub modified: Option<SystemTime>,
    /// `(dev, ino)` when the search read it: a path that resolves to another file since is "changed".
    pub inode: (u64, u64),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DupGroup {
    /// Bytes of each copy.
    pub size: u64,
    /// Sorted by path.
    pub files: Vec<DupFile>,
}

impl DupGroup {
    /// Bytes freed when all but one copy go. APFS clones share their blocks, so this is "up to".
    pub fn reclaimable(&self) -> u64 {
        self.size * (self.files.len() as u64).saturating_sub(1)
    }
}

#[derive(Clone, Debug, Default)]
pub struct DupReport {
    /// Largest reclaimable first.
    pub groups: Vec<DupGroup>,
    pub skipped_folded: u64,
    /// Files that could not be read or changed since the scan, with the reason.
    pub unreadable: Vec<(PathBuf, String)>,
    /// Stopped early: `groups` holds the groups finished before the cancel.
    pub cancelled: bool,
    /// Sum of the groups' `reclaimable`.
    pub reclaimable: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    /// The first 64 KiB of each same-size file.
    Prefix,
    /// Whole files whose first 64 KiB matched another's.
    Full,
}

/// The files below `root` (found at `root_path`) of at least `min_size` bytes that share their size
/// with another one. Empty files never count. In memory only: no file is touched.
pub fn candidates(root: &UsageNode, root_path: &Path, min_size: u64) -> Candidates {
    let min_size = min_size.max(1);
    let mut skipped_folded = 0;
    let mut sizes: HashMap<u64, u32> = HashMap::new();
    walk_files(root, &mut root_path.to_path_buf(), &mut |node, _| {
        if node.folded {
            skipped_folded += node.items;
        } else if node.logical >= min_size {
            *sizes.entry(node.logical).or_default() += 1;
        }
    });
    let mut files = Vec::new();
    walk_files(root, &mut root_path.to_path_buf(), &mut |node, path| {
        if !node.folded && sizes.get(&node.logical).is_some_and(|&n| n > 1) {
            files.push((path.to_path_buf(), node.logical));
        }
    });
    Candidates { files, skipped_folded }
}

fn walk_files(node: &UsageNode, path: &mut PathBuf, each: &mut impl FnMut(&UsageNode, &Path)) {
    for child in &node.children {
        path.push(&child.name);
        if child.is_dir {
            walk_files(child, path, each);
        } else {
            each(child, path);
        }
        path.pop();
    }
}

/// Groups `candidates` by content. Blocking: run it on a pool. `progress(done, total, stage)` is told
/// at the start of each stage and after each file; a cancel ends it with the groups finished so far.
pub fn find(candidates: Candidates, cancel: &CancelToken, mut progress: impl FnMut(usize, usize, Stage)) -> DupReport {
    let mut report = DupReport { skipped_folded: candidates.skipped_folded, ..Default::default() };
    let same_size = snapshot(candidates.files, cancel, &mut report);
    let prefixed = hash_groups(same_size, Stage::Prefix, cancel, &mut progress, &mut report, |f, size| {
        hash_prefix(&f.path, PREFIX_LEN.min(size), cancel)
    });
    let (mut done, mut need_full): (Vec<_>, Vec<_>) = prefixed.into_iter().partition(|g| g.size <= PREFIX_LEN);
    if !report.cancelled {
        need_full.sort_by_key(|g| std::cmp::Reverse(g.size));
        done.extend(hash_groups(need_full, Stage::Full, cancel, &mut progress, &mut report, |f, _| hash_file(&f.path, cancel)));
    }
    for g in &mut done {
        g.files.sort_by(|a, b| a.path.cmp(&b.path));
    }
    done.sort_by(|a, b| b.reclaimable().cmp(&a.reclaimable()).then_with(|| a.files[0].path.cmp(&b.files[0].path)));
    report.reclaimable = done.iter().map(DupGroup::reclaimable).sum();
    report.groups = done;
    report
}

/// Reads each candidate's size, time and inode once: links and other non-regular files drop out, a
/// size other than the scan's is "changed", a second path to an inode already seen drops out (it is
/// the same file, not a copy). Groups of one drop out.
fn snapshot(files: Vec<(PathBuf, u64)>, cancel: &CancelToken, report: &mut DupReport) -> Vec<DupGroup> {
    let mut by_size: HashMap<u64, Vec<DupFile>> = HashMap::new();
    let mut seen = HashSet::new();
    for (path, size) in files {
        if cancel.is_cancelled() {
            report.cancelled = true;
            return Vec::new();
        }
        match fs::symlink_metadata(&path) {
            Ok(md) if !md.is_file() => {}
            Ok(md) if md.len() != size => report.unreadable.push((path, CHANGED.into())),
            Ok(md) if !seen.insert(inode(&md)) => {}
            Ok(md) => by_size.entry(size).or_default().push(DupFile { path, modified: md.modified().ok(), inode: inode(&md) }),
            Err(e) => report.unreadable.push((path, e.to_string())),
        }
    }
    by_size.into_iter().filter(|(_, files)| files.len() > 1).map(|(size, files)| DupGroup { size, files }).collect()
}

/// Splits every group by `hash`; sub-groups of one drop out. A group cut short by a cancel is dropped.
fn hash_groups<H: Eq + Hash>(
    groups: Vec<DupGroup>,
    stage: Stage,
    cancel: &CancelToken,
    progress: &mut impl FnMut(usize, usize, Stage),
    report: &mut DupReport,
    mut hash: impl FnMut(&DupFile, u64) -> io::Result<H>,
) -> Vec<DupGroup> {
    let total = groups.iter().map(|g| g.files.len()).sum();
    let mut done = 0;
    progress(done, total, stage);
    let mut out = Vec::new();
    for group in groups {
        let mut by_hash: HashMap<H, Vec<DupFile>> = HashMap::new();
        for file in group.files {
            match hash(&file, group.size) {
                Err(_) if cancel.is_cancelled() => {
                    report.cancelled = true;
                    return out;
                }
                Err(e) => report.unreadable.push((file.path, e.to_string())),
                // Checked after the read: a file written meanwhile may have hashed half old, half new.
                Ok(_) if !unchanged(&file, group.size) => report.unreadable.push((file.path, CHANGED.into())),
                Ok(h) => by_hash.entry(h).or_default().push(file),
            }
            done += 1;
            progress(done, total, stage);
        }
        out.extend(by_hash.into_values().filter(|f| f.len() > 1).map(|files| DupGroup { size: group.size, files }));
    }
    out
}

fn inode(md: &Metadata) -> (u64, u64) {
    (md.dev(), md.ino())
}

/// Still the same regular file (inode), with the size and time it had when the search read it.
fn unchanged(file: &DupFile, size: u64) -> bool {
    fs::symlink_metadata(&file.path)
        .is_ok_and(|md| md.is_file() && md.len() == size && md.modified().ok() == file.modified && inode(&md) == file.inode)
}

/// Why `plan_trash` plans nothing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlanRefused {
    /// No keeper picked: the user must choose one copy to keep (T365-Q2).
    NoKeeper,
    /// The keeper is gone or changed since the search: its twins may be the last copies now.
    KeeperChanged,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TrashPlan {
    /// The extras to move to the Trash. Never the keeper.
    pub trash: Vec<PathBuf>,
    /// Extras gone or changed since the search: left alone.
    pub changed: Vec<PathBuf>,
}

/// The copies of `group` to trash when `keeper` (an index into its files) stays. Re-reads every copy's
/// size, time and inode first, so only files that still match the search are planned, and never a path
/// that is the keeper's inode.
pub fn plan_trash(group: &DupGroup, keeper: Option<usize>) -> Result<TrashPlan, PlanRefused> {
    let keeper = keeper.filter(|&k| k < group.files.len()).ok_or(PlanRefused::NoKeeper)?;
    if !unchanged(&group.files[keeper], group.size) {
        return Err(PlanRefused::KeeperChanged);
    }
    let mut plan = TrashPlan::default();
    let keeper_inode = group.files[keeper].inode;
    for (_, file) in group.files.iter().enumerate().filter(|&(ix, _)| ix != keeper) {
        if file.inode != keeper_inode && unchanged(file, group.size) {
            plan.trash.push(file.path.clone());
        } else {
            plan.changed.push(file.path.clone());
        }
    }
    Ok(plan)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::diskusage;
    use std::time::{Duration, UNIX_EPOCH};

    const BIG: usize = PREFIX_LEN as usize + 1000;

    fn scan_and_find(root: &Path, min_size: u64) -> DupReport {
        find(candidates_of(root, min_size), &CancelToken::new(), |_, _, _| {})
    }

    fn candidates_of(root: &Path, min_size: u64) -> Candidates {
        let usage = diskusage::scan(root, &CancelToken::new(), &|_, _| {});
        candidates(&usage.root, root, min_size)
    }

    /// `BIG` bytes of `fill`, with `tail` written over the end.
    fn big(fill: u8, tail: &[u8]) -> Vec<u8> {
        let mut data = vec![fill; BIG];
        data[BIG - tail.len()..].copy_from_slice(tail);
        data
    }

    fn names(group: &DupGroup) -> Vec<String> {
        group.files.iter().map(|f| f.path.file_name().unwrap().to_string_lossy().into_owned()).collect()
    }

    fn set_mtime(path: &Path, secs: u64) {
        let f = fs::File::options().write(true).open(path).unwrap();
        f.set_modified(UNIX_EPOCH + Duration::from_secs(secs)).unwrap();
    }

    /// a and b are twins (b in a subfolder), c has their size but other bytes in the first 64 KiB,
    /// d is unique: one group, and only a and b are ever read in full.
    #[test]
    fn same_content_is_grouped_and_only_prefix_twins_are_hashed_in_full() {
        let t = tempfile::tempdir().unwrap();
        fs::create_dir(t.path().join("sub")).unwrap();
        fs::write(t.path().join("a"), big(1, b"")).unwrap();
        fs::write(t.path().join("sub/b"), big(1, b"")).unwrap();
        fs::write(t.path().join("c"), big(2, b"")).unwrap();
        fs::write(t.path().join("d"), vec![1u8; BIG + 1]).unwrap();

        let mut totals = Vec::new();
        let report = find(candidates_of(t.path(), 1), &CancelToken::new(), |done, total, stage| {
            if done == 0 {
                totals.push((stage, total));
            }
        });

        assert_eq!(report.groups.len(), 1);
        let group = &report.groups[0];
        assert_eq!(group.files.iter().map(|f| f.path.clone()).collect::<Vec<_>>(), [t.path().join("a"), t.path().join("sub/b")]);
        assert_eq!(group.size, BIG as u64);
        assert_eq!(report.reclaimable, BIG as u64);
        // d has no size twin, so its prefix is never read; c differs in its prefix, so it is never read in full.
        assert_eq!(totals, [(Stage::Prefix, 3), (Stage::Full, 2)]);
        assert!(report.unreadable.is_empty() && !report.cancelled);
    }

    #[test]
    fn files_equal_in_the_first_64_kib_but_not_after_are_no_duplicates() {
        let t = tempfile::tempdir().unwrap();
        fs::write(t.path().join("a"), big(1, b"end-a")).unwrap();
        fs::write(t.path().join("b"), big(1, b"end-b")).unwrap();
        assert!(scan_and_find(t.path(), 1).groups.is_empty());
    }

    /// Small twins are settled by the prefix pass; groups sort by reclaimable bytes; empty files and
    /// files under the minimum never count.
    #[test]
    fn groups_sort_by_reclaimable_and_the_minimum_size_filters() {
        let t = tempfile::tempdir().unwrap();
        for name in ["s1", "s2", "s3"] {
            fs::write(t.path().join(name), b"small twin").unwrap();
        }
        fs::write(t.path().join("l1"), big(7, b"")).unwrap();
        fs::write(t.path().join("l2"), big(7, b"")).unwrap();
        fs::write(t.path().join("e1"), b"").unwrap();
        fs::write(t.path().join("e2"), b"").unwrap();

        let report = scan_and_find(t.path(), 0);
        assert_eq!(report.groups.iter().map(names).collect::<Vec<_>>(), [vec!["l1", "l2"], vec!["s1", "s2", "s3"]]);
        assert_eq!(report.reclaimable, BIG as u64 + 2 * 10);

        let report = scan_and_find(t.path(), 11);
        assert_eq!(report.groups.iter().map(names).collect::<Vec<_>>(), [vec!["l1", "l2"]]);
    }

    /// A hardlink is counted once by the scan, so the second name is no duplicate; a symlink is
    /// never hashed.
    #[test]
    fn hardlinks_and_symlinks_are_no_duplicates() {
        let t = tempfile::tempdir().unwrap();
        fs::write(t.path().join("a"), b"content").unwrap();
        fs::hard_link(t.path().join("a"), t.path().join("hard")).unwrap();
        std::os::unix::fs::symlink("content", t.path().join("link")).unwrap();
        let report = scan_and_find(t.path(), 1);
        assert!(report.groups.is_empty(), "{:?}", report.groups);
    }

    /// A cancel after the first full-hash group: that group is kept, the rest is not, no panic.
    #[test]
    fn a_cancel_keeps_the_finished_groups() {
        let t = tempfile::tempdir().unwrap();
        fs::write(t.path().join("a1"), big(1, b"")).unwrap();
        fs::write(t.path().join("a2"), big(1, b"")).unwrap();
        fs::write(t.path().join("b1"), vec![2u8; BIG + 5]).unwrap();
        fs::write(t.path().join("b2"), vec![2u8; BIG + 5]).unwrap();
        let cancel = CancelToken::new();
        let report = find(candidates_of(t.path(), 1), &cancel, |done, _, stage| {
            if stage == Stage::Full && done == 2 {
                cancel.cancel();
            }
        });
        assert!(report.cancelled);
        assert_eq!(report.groups.iter().map(names).collect::<Vec<_>>(), [vec!["b1", "b2"]], "the larger group goes first");
        assert_eq!(report.reclaimable, BIG as u64 + 5);
    }

    #[test]
    fn a_file_changed_after_the_scan_is_left_out() {
        let t = tempfile::tempdir().unwrap();
        for name in ["a", "b", "c"] {
            fs::write(t.path().join(name), b"twin").unwrap();
        }
        let found = candidates_of(t.path(), 1);
        fs::write(t.path().join("c"), b"longer now").unwrap();
        let report = find(found, &CancelToken::new(), |_, _, _| {});
        assert_eq!(report.groups.iter().map(names).collect::<Vec<_>>(), [vec!["a", "b"]]);
        assert_eq!(report.unreadable, [(t.path().join("c"), CHANGED.to_string())]);
    }

    #[test]
    fn files_in_crowded_folders_are_counted_as_skipped() {
        let t = tempfile::tempdir().unwrap();
        for i in 0..505 {
            fs::write(t.path().join(format!("f{i}")), vec![b'x'; i + 1]).unwrap();
        }
        let found = candidates_of(t.path(), 1);
        assert_eq!(found.skipped_folded, 5);
        assert!(found.files.is_empty(), "every size is unique");
    }

    fn group_of(dir: &Path, names: &[&str]) -> DupGroup {
        let files = names
            .iter()
            .map(|name| {
                let path = dir.join(name);
                fs::write(&path, b"twin").unwrap();
                set_mtime(&path, 1_000_000);
                let md = fs::metadata(&path).unwrap();
                DupFile { modified: md.modified().ok(), inode: inode(&md), path }
            })
            .collect();
        DupGroup { size: 4, files }
    }

    #[test]
    fn plan_trash_never_lists_the_keeper_and_skips_changed_extras() {
        let t = tempfile::tempdir().unwrap();
        let group = group_of(t.path(), &["a", "b", "c", "d"]);
        set_mtime(&t.path().join("c"), 2_000_000);
        fs::remove_file(t.path().join("d")).unwrap();

        let plan = plan_trash(&group, Some(0)).unwrap();
        assert_eq!(plan.trash, [t.path().join("b")]);
        assert_eq!(plan.changed, [t.path().join("c"), t.path().join("d")]);
    }

    /// An extra whose path now resolves to the keeper (a hardlink put in its place, or its folder swapped
    /// for a link to the keeper's folder) has the same size and time, but it is the keeper: never planned.
    #[test]
    fn plan_trash_never_lists_a_path_that_now_is_the_keeper() {
        let t = tempfile::tempdir().unwrap();
        for dir in ["keep", "other"] {
            fs::create_dir(t.path().join(dir)).unwrap();
        }
        let group = group_of(t.path(), &["keep/f", "other/f", "hard"]);
        fs::remove_file(t.path().join("hard")).unwrap();
        fs::hard_link(t.path().join("keep/f"), t.path().join("hard")).unwrap();
        fs::remove_file(t.path().join("other/f")).unwrap();
        fs::remove_dir(t.path().join("other")).unwrap();
        std::os::unix::fs::symlink(t.path().join("keep"), t.path().join("other")).unwrap();

        let plan = plan_trash(&group, Some(0)).unwrap();
        assert!(plan.trash.is_empty(), "{:?}", plan.trash);
        assert_eq!(plan.changed, [t.path().join("other/f"), t.path().join("hard")]);
    }

    /// Two paths to one inode are one file, not a copy and its twin.
    #[test]
    fn a_second_path_to_the_same_inode_is_no_duplicate() {
        let t = tempfile::tempdir().unwrap();
        for name in ["a", "b"] {
            fs::write(t.path().join(name), b"twin").unwrap();
        }
        fs::hard_link(t.path().join("a"), t.path().join("hard")).unwrap();
        let files = ["a", "hard", "b"].map(|name| (t.path().join(name), 4)).to_vec();
        let report = find(Candidates { files, skipped_folded: 0 }, &CancelToken::new(), |_, _, _| {});
        assert_eq!(report.groups.iter().map(names).collect::<Vec<_>>(), [vec!["a", "b"]]);
    }

    #[test]
    fn plan_trash_refuses_without_a_keeper_or_with_a_changed_one() {
        let t = tempfile::tempdir().unwrap();
        let group = group_of(t.path(), &["a", "b"]);
        assert_eq!(plan_trash(&group, None), Err(PlanRefused::NoKeeper));
        assert_eq!(plan_trash(&group, Some(2)), Err(PlanRefused::NoKeeper), "an index outside the group");
        fs::write(t.path().join("b"), b"edit").unwrap();
        assert_eq!(plan_trash(&group, Some(1)), Err(PlanRefused::KeeperChanged));
    }
}
