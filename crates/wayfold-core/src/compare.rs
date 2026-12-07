//! Folder compare (F07): recursive diff of two roots by relative path, streamed in batches, plus a
//! copy plan built from per-row directions and a one-way sync plan (new and newer only). Symlinks are
//! compared as links (target text), never followed. Missing metadata never counts as equal. Nothing
//! here deletes; applying a plan goes through `ops` transfers, which revalidate and resolve conflicts.

use crate::fs::open_regular;
use crate::pool::{self, CancelToken};
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::fs::{self, Metadata};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const BATCH: usize = 256;
const HASH_CHUNK: usize = 1 << 20;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CompareMode {
    /// Same size and modification time (to the second).
    SizeTime,
    /// Same size and BLAKE3 content hash.
    Checksum,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DiffStatus {
    LeftOnly,
    RightOnly,
    Same,
    Different,
    Unreadable(String),
    ChangedDuringScan,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Side {
    pub is_dir: bool,
    pub is_link: bool,
    pub size: Option<u64>,
    pub modified: Option<SystemTime>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiffRow {
    /// Path relative to both roots. A one-sided folder is one row (its subtree is not listed).
    pub rel: PathBuf,
    pub left: Option<Side>,
    pub right: Option<Side>,
    pub status: DiffStatus,
}

#[derive(Clone, Debug)]
pub enum CompareEvent {
    Rows(Vec<DiffRow>),
    Done { cancelled: bool },
}

pub struct CompareHandle {
    pub events: async_channel::Receiver<CompareEvent>,
    pub cancel: CancelToken,
}

/// Run `compare_dirs` on the pool for `left`; results arrive as events.
pub fn start_compare(left: PathBuf, right: PathBuf, mode: CompareMode) -> CompareHandle {
    let (tx, rx) = async_channel::unbounded();
    let cancel = CancelToken::new();
    let token = cancel.clone();
    pool::for_path(&left).execute(move || {
        compare_dirs(&left, &right, mode, &token, &mut |rows| {
            let _ = tx.send_blocking(CompareEvent::Rows(rows));
        });
        let _ = tx.send_blocking(CompareEvent::Done { cancelled: token.is_cancelled() });
    });
    CompareHandle { events: rx, cancel }
}

/// Blocking recursive compare; rows are handed to `emit` in batches.
pub fn compare_dirs(left: &Path, right: &Path, mode: CompareMode, cancel: &CancelToken, emit: &mut dyn FnMut(Vec<DiffRow>)) {
    let mut walk = Walk { left, right, mode, cancel, emit, batch: Vec::new() };
    walk.dir(Path::new(""));
    if !walk.batch.is_empty() {
        let rows = std::mem::take(&mut walk.batch);
        (walk.emit)(rows);
    }
}

struct Walk<'a> {
    left: &'a Path,
    right: &'a Path,
    mode: CompareMode,
    cancel: &'a CancelToken,
    emit: &'a mut dyn FnMut(Vec<DiffRow>),
    batch: Vec<DiffRow>,
}

impl Walk<'_> {
    fn push(&mut self, row: DiffRow) {
        self.batch.push(row);
        if self.batch.len() >= BATCH {
            (self.emit)(std::mem::take(&mut self.batch));
        }
    }

    fn dir(&mut self, rel: &Path) {
        let (l, r) = (names(&self.left.join(rel)), names(&self.right.join(rel)));
        let (l, r) = match (l, r) {
            (Ok(l), Ok(r)) => (l, r),
            (Err(e), _) | (_, Err(e)) => {
                return self.push(DiffRow {
                    rel: rel.to_path_buf(),
                    left: None,
                    right: None,
                    status: DiffStatus::Unreadable(e.to_string()),
                });
            }
        };
        let all: BTreeSet<&OsString> = l.iter().chain(r.iter()).collect();
        for name in all {
            if self.cancel.is_cancelled() {
                return;
            }
            let rel = rel.join(name);
            let lm = fs::symlink_metadata(self.left.join(&rel)).ok();
            let rm = fs::symlink_metadata(self.right.join(&rel)).ok();
            match (&lm, &rm) {
                (Some(a), Some(b)) if a.is_dir() && b.is_dir() => self.dir(&rel),
                _ => {
                    let status = match (&lm, &rm) {
                        (Some(_), None) => DiffStatus::LeftOnly,
                        (None, Some(_)) => DiffStatus::RightOnly,
                        (Some(_), Some(_)) => compare_pair(&self.left.join(&rel), &self.right.join(&rel), self.mode, self.cancel),
                        // Listed but gone or unreadable on both sides by now.
                        (None, None) => DiffStatus::ChangedDuringScan,
                    };
                    self.push(DiffRow { rel, left: lm.as_ref().map(side), right: rm.as_ref().map(side), status });
                }
            }
        }
    }
}

/// Leaves out the temp files of running copies, so "Compare again" mid-copy does not list them.
fn names(dir: &Path) -> io::Result<Vec<OsString>> {
    let mut names = Vec::new();
    for entry in fs::read_dir(dir)? {
        let name = entry?.file_name();
        if !name.as_encoded_bytes().starts_with(crate::ops::journal::TEMP_PREFIX.as_bytes()) {
            names.push(name);
        }
    }
    Ok(names)
}

fn side(md: &Metadata) -> Side {
    Side {
        is_dir: md.is_dir(),
        is_link: md.file_type().is_symlink(),
        size: (!md.is_dir()).then_some(md.len()),
        modified: md.modified().ok(),
    }
}

/// Compare two non-directory paths (or a file against a folder).
pub fn compare_pair(left: &Path, right: &Path, mode: CompareMode, cancel: &CancelToken) -> DiffStatus {
    compare_pair_with(left, right, mode, cancel, || {})
}

/// `between` runs after hashing, before the re-check; tests use it to change a file mid-scan.
pub(crate) fn compare_pair_with(left: &Path, right: &Path, mode: CompareMode, cancel: &CancelToken, between: impl FnOnce()) -> DiffStatus {
    let (a, b) = match (fs::symlink_metadata(left), fs::symlink_metadata(right)) {
        (Ok(a), Ok(b)) => (a, b),
        (Err(e), _) | (_, Err(e)) => return DiffStatus::Unreadable(e.to_string()),
    };
    let (ta, tb) = (a.file_type(), b.file_type());
    if ta.is_dir() != tb.is_dir() || ta.is_symlink() != tb.is_symlink() || ta.is_file() != tb.is_file() {
        return DiffStatus::Different;
    }
    if ta.is_symlink() {
        return match (fs::read_link(left), fs::read_link(right)) {
            (Ok(x), Ok(y)) if x == y => DiffStatus::Same,
            (Ok(_), Ok(_)) => DiffStatus::Different,
            (Err(e), _) | (_, Err(e)) => DiffStatus::Unreadable(e.to_string()),
        };
    }
    if !ta.is_file() {
        return DiffStatus::Unreadable("not a regular file".into());
    }
    if a.len() != b.len() {
        return DiffStatus::Different;
    }
    let status = match mode {
        CompareMode::SizeTime => match (secs(&a), secs(&b)) {
            (Some(x), Some(y)) if x == y => DiffStatus::Same,
            (Some(_), Some(_)) => DiffStatus::Different,
            _ => DiffStatus::Unreadable("modification time unavailable".into()),
        },
        CompareMode::Checksum => match (hash_file(left, cancel), hash_file(right, cancel)) {
            (Ok(x), Ok(y)) if x == y => DiffStatus::Same,
            (Ok(_), Ok(_)) => DiffStatus::Different,
            (Err(e), _) | (_, Err(e)) => DiffStatus::Unreadable(e.to_string()),
        },
    };
    between();
    let unchanged = |p: &Path, before: &Metadata| {
        fs::symlink_metadata(p).is_ok_and(|now| now.len() == before.len() && now.modified().ok() == before.modified().ok())
    };
    if unchanged(left, &a) && unchanged(right, &b) { status } else { DiffStatus::ChangedDuringScan }
}

fn secs(md: &Metadata) -> Option<u64> {
    md.modified().ok()?.duration_since(UNIX_EPOCH).ok().map(|d| d.as_secs())
}

/// Streamed BLAKE3 of a regular file; checks `cancel` between 1 MiB chunks.
pub fn hash_file(path: &Path, cancel: &CancelToken) -> io::Result<blake3::Hash> {
    let mut hasher = blake3::Hasher::new();
    read_chunks(
        path,
        cancel,
        |_| {},
        |chunk| {
            hasher.update(chunk);
        },
    )?;
    Ok(hasher.finalize())
}

/// Reads `path` in 1 MiB chunks into `each`, telling `progress` the bytes read so far after each
/// chunk. A cancel before the open or between chunks ends it with `Interrupted`; anything but a
/// regular file is `InvalidInput`.
pub(crate) fn read_chunks(path: &Path, cancel: &CancelToken, mut progress: impl FnMut(u64), mut each: impl FnMut(&[u8])) -> io::Result<()> {
    let cancelled = || io::Error::new(io::ErrorKind::Interrupted, "cancelled");
    if cancel.is_cancelled() {
        return Err(cancelled());
    }
    let mut f = open_regular(path)?;
    let mut buf = vec![0u8; HASH_CHUNK];
    let mut read = 0u64;
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            return Ok(());
        }
        each(&buf[..n]);
        read += n as u64;
        progress(read);
        if cancel.is_cancelled() {
            return Err(cancelled());
        }
    }
}

/// BLAKE3 of the first `len` bytes of a regular file: the duplicate finder's cheap first pass.
pub fn hash_prefix(path: &Path, len: u64, cancel: &CancelToken) -> io::Result<blake3::Hash> {
    if cancel.is_cancelled() {
        return Err(io::Error::new(io::ErrorKind::Interrupted, "cancelled"));
    }
    Ok(blake3::Hasher::new().update_reader(open_regular(path)?.take(len))?.finalize())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    LeftToRight,
    RightToLeft,
    Skip,
}

impl DiffRow {
    /// Proposed direction: one-sided rows copy to the missing side; everything else waits
    /// for an explicit choice.
    pub fn default_direction(&self) -> Direction {
        match self.status {
            DiffStatus::LeftOnly => Direction::LeftToRight,
            DiffStatus::RightOnly => Direction::RightToLeft,
            _ => Direction::Skip,
        }
    }

    /// A direction needs an existing source side.
    pub fn allows(&self, d: Direction) -> bool {
        match d {
            Direction::LeftToRight => self.left.is_some() && self.status != DiffStatus::Same,
            Direction::RightToLeft => self.right.is_some() && self.status != DiffStatus::Same,
            Direction::Skip => true,
        }
    }
}

/// One transfer of the plan: copy `sources` into `dest_dir`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CopyStep {
    pub dest_dir: PathBuf,
    pub sources: Vec<PathBuf>,
}

/// Copy plan grouped by destination folder. Rows whose direction is not allowed are skipped.
/// Existing targets are not touched here: the transfer asks (keep both / replace to trash / skip).
pub fn copy_plan(left: &Path, right: &Path, rows: &[(DiffRow, Direction)]) -> Vec<CopyStep> {
    let mut by_dest: BTreeMap<PathBuf, Vec<PathBuf>> = BTreeMap::new();
    for (row, d) in rows {
        if *d == Direction::Skip || !row.allows(*d) {
            continue;
        }
        let (from, to) = if *d == Direction::LeftToRight { (left, right) } else { (right, left) };
        let parent = row.rel.parent().unwrap_or(Path::new(""));
        by_dest.entry(to.join(parent)).or_default().push(from.join(&row.rel));
    }
    by_dest.into_iter().map(|(dest_dir, sources)| CopyStep { dest_dir, sources }).collect()
}

/// A source this much newer than the target counts as newer (T362-Q3): FAT and many NAS store
/// modification times in 2 s steps.
const NEWER_BY_MORE_THAN: Duration = Duration::from_secs(2);

/// A one-way sync (T-362): which rows copy towards the target, and what it leaves alone.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SyncPlan {
    /// Indices of the rows that copy: new on the source side, or a file whose source is newer.
    pub copy: Vec<usize>,
    /// Different, and the target's copy is newer.
    pub target_newer: usize,
    /// Different without a clear newer side (equal or unknown times, file against folder), unreadable or
    /// changed during the scan.
    pub undecided: usize,
    /// Only on the target side; kept, never removed.
    pub extras: usize,
}

/// The rows a sync in `dir` copies: what is new or newer on the source side. Nothing is ever planned for
/// removal; `Skip` plans nothing.
pub fn sync_plan<'a>(rows: impl IntoIterator<Item = &'a DiffRow>, dir: Direction) -> SyncPlan {
    let mut plan = SyncPlan::default();
    let source_is_left = match dir {
        Direction::LeftToRight => true,
        Direction::RightToLeft => false,
        Direction::Skip => return plan,
    };
    for (ix, row) in rows.into_iter().enumerate() {
        let (source, target) = if source_is_left { (&row.left, &row.right) } else { (&row.right, &row.left) };
        match row.status {
            DiffStatus::LeftOnly | DiffStatus::RightOnly if source.is_some() => plan.copy.push(ix),
            DiffStatus::LeftOnly | DiffStatus::RightOnly => plan.extras += 1,
            DiffStatus::Same => {}
            DiffStatus::Different => match (newer_file(source, target), newer_file(target, source)) {
                (true, _) => plan.copy.push(ix),
                (_, true) => plan.target_newer += 1,
                _ => plan.undecided += 1,
            },
            _ => plan.undecided += 1,
        }
    }
    plan
}

/// Both sides are files (or both links) and `a` was modified more than [`NEWER_BY_MORE_THAN`] after `b`.
fn newer_file(a: &Option<Side>, b: &Option<Side>) -> bool {
    match (a, b) {
        (Some(a), Some(b)) if !a.is_dir && !b.is_dir && a.is_link == b.is_link => match (a.modified, b.modified) {
            (Some(a), Some(b)) => a.duration_since(b).is_ok_and(|ahead| ahead > NEWER_BY_MORE_THAN),
            _ => false,
        },
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::{PermissionsExt, symlink};

    /// A FIFO (e.g. swapped in for a file after the scan) is refused at once instead of blocking
    /// the pool thread until a writer shows up.
    #[test]
    fn a_fifo_is_refused_without_blocking() {
        let dir = tempfile::tempdir().unwrap();
        let fifo = dir.path().join("pipe");
        let c_path = std::ffi::CString::new(fifo.as_os_str().as_encoded_bytes()).unwrap();
        // SAFETY: a valid NUL-terminated path; mkfifo only creates the node.
        assert_eq!(unsafe { libc::mkfifo(c_path.as_ptr(), 0o600) }, 0, "mkfifo failed");
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(hash_file(&fifo, &CancelToken::new()).map_err(|e| e.kind()));
        });
        let result = rx.recv_timeout(Duration::from_secs(5)).expect("hashing a FIFO blocked");
        assert_eq!(result, Err(io::ErrorKind::InvalidInput));
    }

    fn write(p: &Path, s: &str) {
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, s).unwrap();
    }

    fn set_mtime(p: &Path, secs: u64) {
        let f = fs::File::options().write(true).open(p).unwrap();
        f.set_modified(UNIX_EPOCH + Duration::from_secs(secs)).unwrap();
    }

    fn run(l: &Path, r: &Path, mode: CompareMode) -> BTreeMap<String, DiffStatus> {
        let mut out = BTreeMap::new();
        compare_dirs(l, r, mode, &CancelToken::new(), &mut |rows| {
            for row in rows {
                out.insert(row.rel.to_string_lossy().into_owned(), row.status);
            }
        });
        out
    }

    /// left: same.txt, mod.txt, only_l.txt, sub/deep.txt, onlydir/x ; right: same.txt, mod.txt, only_r.txt, sub/deep.txt
    fn fixture() -> (tempfile::TempDir, PathBuf, PathBuf) {
        let t = tempfile::tempdir().unwrap();
        let (l, r) = (t.path().join("l"), t.path().join("r"));
        for root in [&l, &r] {
            write(&root.join("same.txt"), "same");
            write(&root.join("sub/deep.txt"), "deep");
            set_mtime(&root.join("same.txt"), 1_000_000);
            set_mtime(&root.join("sub/deep.txt"), 1_000_000);
        }
        write(&l.join("mod.txt"), "aaaa");
        write(&r.join("mod.txt"), "bbbb");
        set_mtime(&l.join("mod.txt"), 1_000_000);
        set_mtime(&r.join("mod.txt"), 1_000_000);
        write(&l.join("only_l.txt"), "l");
        write(&l.join("onlydir/x"), "x");
        write(&r.join("only_r.txt"), "r");
        (t, l, r)
    }

    #[test]
    fn f07_size_time_and_checksum_statuses() {
        let (_t, l, r) = fixture();
        let st = run(&l, &r, CompareMode::SizeTime);
        assert_eq!(st["same.txt"], DiffStatus::Same);
        assert_eq!(st["sub/deep.txt"], DiffStatus::Same);
        assert_eq!(st["only_l.txt"], DiffStatus::LeftOnly);
        assert_eq!(st["onlydir"], DiffStatus::LeftOnly);
        assert!(!st.contains_key("onlydir/x"), "one-sided folder is a single row");
        assert_eq!(st["only_r.txt"], DiffStatus::RightOnly);
        // Same size and time but other bytes: size/time cannot tell, checksum can.
        assert_eq!(st["mod.txt"], DiffStatus::Same);
        let cs = run(&l, &r, CompareMode::Checksum);
        assert_eq!(cs["mod.txt"], DiffStatus::Different);
        assert_eq!(cs["same.txt"], DiffStatus::Same);
    }

    #[test]
    fn f07_time_difference_and_kind_mismatch_are_different() {
        let (_t, l, r) = fixture();
        set_mtime(&r.join("same.txt"), 2_000_000);
        fs::remove_file(r.join("only_r.txt")).unwrap();
        fs::create_dir(r.join("only_r.txt")).unwrap();
        write(&l.join("only_r.txt"), "file on the left");
        let st = run(&l, &r, CompareMode::SizeTime);
        assert_eq!(st["same.txt"], DiffStatus::Different);
        assert_eq!(st["only_r.txt"], DiffStatus::Different);
    }

    #[test]
    fn f07_unreadable_file_and_folder() {
        let (_t, l, r) = fixture();
        let locked = r.join("sub");
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
        fs::set_permissions(r.join("same.txt"), fs::Permissions::from_mode(0o000)).unwrap();
        let cs = run(&l, &r, CompareMode::Checksum);
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).unwrap();
        fs::set_permissions(r.join("same.txt"), fs::Permissions::from_mode(0o644)).unwrap();
        assert!(matches!(cs["sub"], DiffStatus::Unreadable(_)), "{:?}", cs["sub"]);
        assert!(matches!(cs["same.txt"], DiffStatus::Unreadable(_)));
    }

    #[test]
    fn f07_symlinks_compared_as_links_not_followed() {
        let t = tempfile::tempdir().unwrap();
        let (l, r) = (t.path().join("l"), t.path().join("r"));
        fs::create_dir_all(&l).unwrap();
        fs::create_dir_all(&r).unwrap();
        write(&t.path().join("big/inner.txt"), "x");
        symlink(t.path().join("big"), l.join("link")).unwrap();
        symlink(t.path().join("other"), r.join("link")).unwrap();
        symlink("same-target", l.join("s")).unwrap();
        symlink("same-target", r.join("s")).unwrap();
        let st = run(&l, &r, CompareMode::Checksum);
        assert_eq!(st["link"], DiffStatus::Different);
        assert_eq!(st["s"], DiffStatus::Same);
        assert!(!st.keys().any(|k| k.contains("inner")));
    }

    #[test]
    fn f07_changed_during_scan() {
        let (_t, l, r) = fixture();
        let target = r.join("same.txt");
        let status = compare_pair_with(&l.join("same.txt"), &target, CompareMode::Checksum, &CancelToken::new(), || {
            fs::write(&target, "grown while hashing").unwrap();
        });
        assert_eq!(status, DiffStatus::ChangedDuringScan);
    }

    #[test]
    fn t362_temp_files_of_running_copies_are_not_listed() {
        let (_t, l, r) = fixture();
        write(&r.join(format!("{}copy-0", crate::ops::journal::TEMP_PREFIX)), "half");
        let st = run(&l, &r, CompareMode::SizeTime);
        assert!(!st.keys().any(|k| k.starts_with(crate::ops::journal::TEMP_PREFIX)), "{st:?}");
        assert_eq!(st["only_r.txt"], DiffStatus::RightOnly);
    }

    #[test]
    fn f07_cancel_stops_scan() {
        let (_t, l, r) = fixture();
        let cancel = CancelToken::new();
        cancel.cancel();
        let mut rows = 0;
        compare_dirs(&l, &r, CompareMode::Checksum, &cancel, &mut |b| rows += b.len());
        assert_eq!(rows, 0);
        assert_eq!(hash_file(&l.join("same.txt"), &cancel).unwrap_err().kind(), io::ErrorKind::Interrupted);
    }

    #[test]
    fn f07_copy_plan_groups_by_destination_and_skips_invalid() {
        let (_t, l, r) = fixture();
        let mut rows = Vec::new();
        compare_dirs(&l, &r, CompareMode::Checksum, &CancelToken::new(), &mut |b| rows.extend(b));
        let pick = |rel: &str, d: Direction| (rows.iter().find(|x| x.rel == Path::new(rel)).unwrap().clone(), d);
        let plan = copy_plan(
            &l,
            &r,
            &[
                pick("only_l.txt", Direction::LeftToRight),
                pick("onlydir", Direction::LeftToRight),
                pick("mod.txt", Direction::RightToLeft),
                pick("only_r.txt", Direction::LeftToRight), // no left side: ignored
                pick("same.txt", Direction::LeftToRight),   // equal: ignored
                pick("sub/deep.txt", Direction::Skip),
            ],
        );
        assert_eq!(
            plan,
            vec![
                CopyStep { dest_dir: l.clone(), sources: vec![r.join("mod.txt")] },
                CopyStep { dest_dir: r.clone(), sources: vec![l.join("only_l.txt"), l.join("onlydir")] },
            ]
        );
    }

    fn copied(rows: &[DiffRow], plan: &SyncPlan) -> Vec<String> {
        plan.copy.iter().map(|&ix| rows[ix].rel.to_string_lossy().into_owned()).collect()
    }

    /// left: new.txt, newer.txt, older.txt, tie.txt (same time, other size), kind (file), same.txt;
    /// right: newer.txt, older.txt, tie.txt, kind/ (folder), same.txt, extra.txt.
    #[test]
    fn t362_sync_copies_new_and_newer_and_counts_what_it_leaves_alone_in_both_directions() {
        let t = tempfile::tempdir().unwrap();
        let (l, r) = (t.path().join("l"), t.path().join("r"));
        write(&l.join("new.txt"), "new");
        for (name, left_secs, right_secs) in [("newer.txt", 2_000_000, 1_000_000), ("older.txt", 1_000_000, 2_000_000)] {
            write(&l.join(name), "left side");
            write(&r.join(name), "right");
            set_mtime(&l.join(name), left_secs);
            set_mtime(&r.join(name), right_secs);
        }
        write(&l.join("tie.txt"), "longer on the left");
        write(&r.join("tie.txt"), "short");
        write(&l.join("kind"), "a file");
        fs::create_dir_all(r.join("kind")).unwrap();
        for root in [&l, &r] {
            write(&root.join("same.txt"), "same");
            set_mtime(&root.join("same.txt"), 1_000_000);
            set_mtime(&root.join("tie.txt"), 1_000_000);
        }
        write(&r.join("extra.txt"), "only right");
        let mut rows = Vec::new();
        compare_dirs(&l, &r, CompareMode::SizeTime, &CancelToken::new(), &mut |b| rows.extend(b));

        let to_right = sync_plan(&rows, Direction::LeftToRight);
        assert_eq!(copied(&rows, &to_right), ["new.txt", "newer.txt"]);
        assert_eq!((to_right.target_newer, to_right.undecided, to_right.extras), (1, 2, 1), "older; tie + file vs folder; extra");

        let to_left = sync_plan(&rows, Direction::RightToLeft);
        assert_eq!(copied(&rows, &to_left), ["extra.txt", "older.txt"]);
        assert_eq!((to_left.target_newer, to_left.undecided, to_left.extras), (1, 2, 1), "newer; tie + file vs folder; new");
        assert_eq!(sync_plan(&rows, Direction::Skip), SyncPlan::default());
    }

    #[test]
    fn t362_newer_needs_more_than_two_seconds_and_known_times() {
        let at = |secs: u64| Some(UNIX_EPOCH + Duration::from_secs(secs));
        let file = |modified| Some(Side { is_dir: false, is_link: false, size: Some(1), modified });
        let link = |modified| Some(Side { is_dir: false, is_link: true, size: Some(1), modified });
        let row = |left, right, status| DiffRow { rel: PathBuf::from("f"), left, right, status };
        let rows = [
            row(file(at(1_002)), file(at(1_000)), DiffStatus::Different),
            row(file(at(1_003)), file(at(1_000)), DiffStatus::Different),
            row(file(None), file(at(1_000)), DiffStatus::Different),
            row(file(at(1_000)), file(at(9_000)), DiffStatus::Unreadable("denied".into())),
            row(file(at(9_000)), file(at(1_000)), DiffStatus::ChangedDuringScan),
            row(file(at(9_000)), link(at(1_000)), DiffStatus::Different),
            row(link(at(9_000)), link(at(1_000)), DiffStatus::Different),
        ];
        let plan = sync_plan(&rows, Direction::LeftToRight);
        assert_eq!(plan, SyncPlan { copy: vec![1, 6], target_newer: 0, undecided: 5, extras: 0 });
    }
}
