//! Folder compare (F07): recursive diff of two roots by relative path, streamed in batches, plus a
//! non-destructive copy plan for one-way and two-way sync. Symlinks are compared as links (target text),
//! never followed. Missing metadata never counts as equal. Nothing here deletes; applying a plan goes
//! through `ops` transfers, which revalidate and never replace an existing file.

use crate::fs::open_regular;
use crate::pool::{self, CancelToken};
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::{OsStr, OsString};
use std::fs::{self, Metadata};
use std::io::{self, Read};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const BATCH: usize = 256;
const CHUNK: usize = 1 << 20;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CompareMode {
    /// Same size and modification time (to the second) count as the same without reading; same size with
    /// another or an unknown time is decided by the content. Trusts the time: other bytes under the same
    /// size and time show as the same.
    Quick,
    /// Same size, then the content decides for every pair.
    Exact,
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
    /// The name of a saved version of this differing file already in the left (right) folder.
    saved_left: Option<OsString>,
    saved_right: Option<OsString>,
    /// This row is itself a saved version of a differing file.
    saved_copy: bool,
    /// A one-sided file named like a saved version from the other folder, whose original exists there, that is
    /// no current saved version (outdated, or its originals are the same again): never copied back there.
    stale_saved: bool,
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
    let (left_suffix, right_suffix) = (version_suffix(right), version_suffix(left));
    let mut walk = Walk { left, right, left_suffix, right_suffix, mode, cancel, emit, batch: Vec::new() };
    walk.dir(Path::new(""));
    if !walk.batch.is_empty() {
        let rows = std::mem::take(&mut walk.batch);
        (walk.emit)(rows);
    }
}

struct Walk<'a> {
    left: &'a Path,
    right: &'a Path,
    /// Name suffixes of versions saved in the left (from the right folder) and in the right folder.
    left_suffix: Vec<u8>,
    right_suffix: Vec<u8>,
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
        let (left_dir, right_dir) = (self.left.join(rel), self.right.join(rel));
        let (l, r) = match (names(&left_dir), names(&right_dir)) {
            (Ok(l), Ok(r)) => (l, r),
            (Err(e), _) | (_, Err(e)) => {
                return self.push(DiffRow {
                    rel: rel.to_path_buf(),
                    left: None,
                    right: None,
                    status: DiffStatus::Unreadable(e.to_string()),
                    saved_left: None,
                    saved_right: None,
                    saved_copy: false,
                    stale_saved: false,
                });
            }
        };
        let all: BTreeSet<&OsString> = l.iter().chain(r.iter()).collect();
        // Compare the files first, so the saved-version check can reuse the originals' status.
        let mut entries = Vec::with_capacity(all.len());
        for &name in &all {
            if self.cancel.is_cancelled() {
                return;
            }
            let lm = fs::symlink_metadata(left_dir.join(name)).ok();
            let rm = fs::symlink_metadata(right_dir.join(name)).ok();
            let status = match (&lm, &rm) {
                (Some(a), Some(b)) if a.is_dir() && b.is_dir() => None,
                (Some(_), None) => Some(DiffStatus::LeftOnly),
                (None, Some(_)) => Some(DiffStatus::RightOnly),
                (Some(_), Some(_)) => Some(compare_pair(&left_dir.join(name), &right_dir.join(name), self.mode, self.cancel)),
                // Listed but gone or unreadable on both sides by now.
                (None, None) => Some(DiffStatus::ChangedDuringScan),
            };
            entries.push((name, lm, rm, status));
        }
        let statuses: BTreeMap<&OsStr, &DiffStatus> =
            entries.iter().filter_map(|(name, _, _, status)| Some((name.as_os_str(), status.as_ref()?))).collect();
        let (left_copies, left_saved, left_stale) = self.saved_versions(&left_dir, &right_dir, &l, &all, &statuses, &self.left_suffix);
        let (right_copies, right_saved, right_stale) = self.saved_versions(&right_dir, &left_dir, &r, &all, &statuses, &self.right_suffix);
        for (name, lm, rm, status) in entries {
            if self.cancel.is_cancelled() {
                return;
            }
            let rel = rel.join(name);
            let Some(status) = status else {
                self.dir(&rel);
                continue;
            };
            self.push(DiffRow {
                rel,
                left: lm.as_ref().map(side),
                right: rm.as_ref().map(side),
                status,
                saved_left: left_saved.get(name.as_os_str()).cloned(),
                saved_right: right_saved.get(name.as_os_str()).cloned(),
                saved_copy: left_copies.contains(name) || right_copies.contains(name),
                stale_saved: left_stale.contains(name) || right_stale.contains(name),
            });
        }
    }

    /// Saved versions in `dir`: `<name><suffix>` (optionally numbered) whose original differs between the
    /// folders and whose content matches the peer's original. Returns (saved versions, original -> version,
    /// outdated versions): an outdated one is only in `dir` and is no saved version of the peer's existing original.
    fn saved_versions(
        &self,
        dir: &Path,
        peer: &Path,
        names: &[OsString],
        all: &BTreeSet<&OsString>,
        statuses: &BTreeMap<&OsStr, &DiffStatus>,
        suffix: &[u8],
    ) -> (BTreeSet<OsString>, BTreeMap<OsString, OsString>, BTreeSet<OsString>) {
        let limit = version_base_limit(suffix);
        let shortened: BTreeMap<OsString, &OsStr> =
            all.iter().filter(|name| name.len() > limit).map(|name| (version_base(name, limit), name.as_os_str())).collect();
        let mut copies = BTreeSet::new();
        let mut originals = BTreeMap::new();
        let mut stale = BTreeSet::new();
        for name in names {
            if self.cancel.is_cancelled() {
                break;
            }
            let Some(base) = version_original(name, suffix) else { continue };
            let original = shortened.get(&base).copied().unwrap_or(&base);
            // A suffix alone proves nothing: the originals must differ and the copy must match the peer's.
            // Transfers keep the modification time, so Quick normally needs no read for the copy check.
            if statuses.get(original) == Some(&&DiffStatus::Different)
                && compare_pair(&dir.join(name), &peer.join(original), self.mode, self.cancel) == DiffStatus::Same
            {
                copies.insert(name.clone());
                originals.insert(original.to_os_string(), name.clone());
            } else if matches!(statuses.get(name.as_os_str()), Some(DiffStatus::LeftOnly | DiffStatus::RightOnly))
                && fs::symlink_metadata(peer.join(original)).is_ok()
            {
                stale.insert(name.clone());
            }
        }
        (copies, originals, stale)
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

/// `between` runs after the content check, before the re-check; tests use it to change a file mid-scan.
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
    let same_time = secs(&a).is_some() && secs(&a) == secs(&b);
    let status = if mode == CompareMode::Quick && same_time {
        DiffStatus::Same
    } else {
        match open_regular(left).and_then(|l| same_content(l, open_regular(right)?, cancel)) {
            Ok(true) => DiffStatus::Same,
            Ok(false) => DiffStatus::Different,
            Err(e) => DiffStatus::Unreadable(e.to_string()),
        }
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

/// Reads both side by side in 1 MiB chunks and stops at the first difference. A cancel before any chunk
/// ends it with `Interrupted`.
fn same_content(mut left: impl Read, mut right: impl Read, cancel: &CancelToken) -> io::Result<bool> {
    let (mut a, mut b) = (Vec::with_capacity(CHUNK), Vec::with_capacity(CHUNK));
    loop {
        if cancel.is_cancelled() {
            return Err(io::Error::new(io::ErrorKind::Interrupted, "cancelled"));
        }
        for (reader, buf) in [(&mut left as &mut dyn Read, &mut a), (&mut right, &mut b)] {
            buf.clear();
            reader.take(CHUNK as u64).read_to_end(buf)?;
        }
        if a != b {
            return Ok(false);
        }
        if a.is_empty() {
            return Ok(true);
        }
    }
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
    let mut buf = vec![0u8; CHUNK];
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
    Both,
    RightToLeft,
}

/// A side this much newer than the other counts as newer (T362-Q3): FAT and many NAS store
/// modification times in 2 s steps.
const NEWER_BY_MORE_THAN: Duration = Duration::from_secs(2);

impl DiffRow {
    /// The copies a sync in `direction` plans for this row: a missing side gets the file, and differing
    /// files get a saved version on each side that has none yet. A saved version itself is never copied
    /// again, so a two-way sync cannot keep copying versions back and forth.
    pub fn copy_directions(&self, direction: Direction) -> impl Iterator<Item = Direction> {
        let both_files = self.left.as_ref().is_some_and(|s| !s.is_dir) && self.right.as_ref().is_some_and(|s| !s.is_dir);
        let differing_files = self.status == DiffStatus::Different && both_files;
        let right_needs_it = self.status == DiffStatus::LeftOnly || (differing_files && self.saved_right.is_none());
        let left_needs_it = self.status == DiffStatus::RightOnly || (differing_files && self.saved_left.is_none());
        let plannable = !self.saved_copy && !self.stale_saved;
        let to_right = plannable && direction != Direction::RightToLeft && right_needs_it;
        let to_left = plannable && direction != Direction::LeftToRight && left_needs_it;
        [to_right.then_some(Direction::LeftToRight), to_left.then_some(Direction::RightToLeft)].into_iter().flatten()
    }

    /// Differing files whose saved versions already cover every copy `direction` would make.
    pub fn versions_kept(&self, direction: Direction) -> bool {
        self.status == DiffStatus::Different
            && (self.saved_left.is_some() || self.saved_right.is_some())
            && self.copy_directions(direction).next().is_none()
    }

    /// Names of the saved versions of this differing file already in the left and the right folder.
    pub fn saved_versions(&self) -> (Option<&OsStr>, Option<&OsStr>) {
        (self.saved_left.as_deref(), self.saved_right.as_deref())
    }

    /// A saved version of a differing file (see [`copy_plan`]); shown, but never planned again.
    pub fn is_saved_copy(&self) -> bool {
        self.saved_copy
    }

    /// An outdated saved version whose original still exists; held back from any plan.
    pub fn is_stale_saved(&self) -> bool {
        self.stale_saved
    }

    /// The side whose file is newer by more than 2 s (`NEWER_BY_MORE_THAN`), for differing files (or links)
    /// with known times. `Both` is never returned.
    pub fn newer_side(&self) -> Option<Direction> {
        if self.status != DiffStatus::Different {
            return None;
        }
        let newer = |a: &Option<Side>, b: &Option<Side>| match (a, b) {
            (Some(a), Some(b)) if !a.is_dir && !b.is_dir && a.is_link == b.is_link => {
                a.modified.zip(b.modified).is_some_and(|(a, b)| a.duration_since(b).is_ok_and(|ahead| ahead > NEWER_BY_MORE_THAN))
            }
            _ => false,
        };
        if newer(&self.left, &self.right) {
            Some(Direction::LeftToRight)
        } else if newer(&self.right, &self.left) {
            Some(Direction::RightToLeft)
        } else {
            None
        }
    }
}

/// One transfer of the plan: copy `sources` into `dest_dir` under the reviewed `names`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CopyStep {
    pub dest_dir: PathBuf,
    /// The destination is in the right folder.
    pub to_right: bool,
    pub sources: Vec<PathBuf>,
    pub names: Vec<OsString>,
}

/// The folder name in a version suffix is cut to this many bytes, so the file name keeps room.
const SUFFIX_FOLDER_MAX: usize = 64;

/// ` (from <folder>)`: the suffix of a version saved from the folder `source_root`.
fn version_suffix(source_root: &Path) -> Vec<u8> {
    let folder = source_root.file_name().map_or(b"folder".as_slice(), OsStr::as_bytes);
    [b" (from ".as_slice(), &folder[..utf8_prefix(folder, SUFFIX_FOLDER_MAX)], b")"].concat()
}

/// Longest original name that still fits with `suffix` and all ten digits of a u32 collision number.
fn version_base_limit(suffix: &[u8]) -> usize {
    255 - suffix.len() - 11
}

/// Byte length of the longest prefix of `bytes` up to `max` that ends on a UTF-8 character boundary.
fn utf8_prefix(bytes: &[u8], max: usize) -> usize {
    let n = max.min(bytes.len());
    std::str::from_utf8(bytes).map_or(n, |s| s.floor_char_boundary(n))
}

fn split_name(name: &[u8]) -> (&[u8], &[u8]) {
    let split = name.iter().rposition(|&b| b == b'.').filter(|&i| i > 0).unwrap_or(name.len());
    name.split_at(split)
}

/// The original name of a saved version `<stem><suffix>[ <n>]<ext>`, if `name` is one.
fn version_original(name: &OsStr, suffix: &[u8]) -> Option<OsString> {
    let name = name.as_bytes();
    // The whole name is tried too: a dot in the folder name of an extension-less version looks like an extension.
    [split_name(name), (name, b"".as_slice())].into_iter().find_map(|(stem, ext)| {
        let at = stem.windows(suffix.len()).rposition(|part| part == suffix)?;
        let number = &stem[at + suffix.len()..];
        let numbered = number.strip_prefix(b" ").is_some_and(|digits| !digits.is_empty() && digits.iter().all(u8::is_ascii_digit));
        (number.is_empty() || numbered).then(|| OsString::from_vec([&stem[..at], ext].concat()))
    })
}

/// `name` shortened to `limit` bytes (stem cut, hash of the full name added) when it is longer.
fn version_base(name: &OsStr, limit: usize) -> OsString {
    if name.len() <= limit {
        return name.to_os_string();
    }
    let (stem, ext) = split_name(name.as_bytes());
    let digest = blake3::hash(name.as_bytes()).to_hex();
    let digest = &digest.as_bytes()[..16];
    let ext = &ext[..utf8_prefix(ext, 48)];
    let stem = &stem[..utf8_prefix(stem, limit - digest.len() - 1 - ext.len())];
    OsString::from_vec([stem, b"~", digest, ext].concat())
}

fn name_key(name: &OsStr) -> String {
    name.to_string_lossy().to_lowercase()
}

fn available_version_name(dest: &Path, original: &OsStr, reserved: &BTreeSet<String>, suffix: &[u8]) -> OsString {
    let base = version_base(original, version_base_limit(suffix));
    let (stem, ext) = split_name(base.as_bytes());
    (1..=u32::MAX)
        .map(|n| {
            let number = if n == 1 { String::new() } else { format!(" {n}") };
            OsString::from_vec([stem, suffix, number.as_bytes(), ext].concat())
        })
        .find(|name| !reserved.contains(&name_key(name)) && !crate::ops::exists(&dest.join(name)))
        .expect("at least one of the billions of alternate names is free")
}

/// Groups the copies of the selected `rows` by destination. A missing file keeps its name; a differing
/// file is saved next to the other version as `<name> (from <source folder>)<ext>` (numbered when taken).
pub fn copy_plan(left: &Path, right: &Path, rows: &[DiffRow], direction: Direction) -> Vec<CopyStep> {
    // Index 0: versions saved in the left folder (from the right one); index 1: saved in the right folder.
    let suffixes = [version_suffix(right), version_suffix(left)];
    let mut by_dest = BTreeMap::<(bool, PathBuf), (CopyStep, BTreeSet<String>)>::new();
    let (versions, missing): (Vec<_>, Vec<_>) = rows.iter().partition(|row| row.status == DiffStatus::Different);
    // Reserve missing names before finding free names for versions in the same folder.
    for row in missing.into_iter().chain(versions) {
        let Some(name) = row.rel.file_name() else { continue };
        let parent = row.rel.parent().unwrap_or(Path::new(""));
        for dir in row.copy_directions(direction) {
            let to_right = dir == Direction::LeftToRight;
            let (from, to) = if to_right { (left, right) } else { (right, left) };
            let dest = to.join(parent);
            let (step, reserved) = by_dest
                .entry((to_right, dest.clone()))
                .or_insert_with(|| (CopyStep { dest_dir: dest, to_right, sources: vec![], names: vec![] }, BTreeSet::new()));
            let name = if row.status == DiffStatus::Different {
                available_version_name(&step.dest_dir, name, reserved, &suffixes[usize::from(to_right)])
            } else {
                name.to_os_string()
            };
            reserved.insert(name_key(&name));
            step.sources.push(from.join(&row.rel));
            step.names.push(name);
        }
    }
    by_dest.into_values().map(|(step, _)| step).collect()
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
    fn f07_quick_and_exact_statuses() {
        let (_t, l, r) = fixture();
        let st = run(&l, &r, CompareMode::Quick);
        assert_eq!(st["same.txt"], DiffStatus::Same);
        assert_eq!(st["sub/deep.txt"], DiffStatus::Same);
        assert_eq!(st["only_l.txt"], DiffStatus::LeftOnly);
        assert_eq!(st["onlydir"], DiffStatus::LeftOnly);
        assert!(!st.contains_key("onlydir/x"), "one-sided folder is a single row");
        assert_eq!(st["only_r.txt"], DiffStatus::RightOnly);
        // Same size and time but other bytes: Quick trusts the time, Exact reads.
        assert_eq!(st["mod.txt"], DiffStatus::Same);
        let cs = run(&l, &r, CompareMode::Exact);
        assert_eq!(cs["mod.txt"], DiffStatus::Different);
        assert_eq!(cs["same.txt"], DiffStatus::Same);
    }

    #[test]
    fn f07_time_difference_lets_the_content_decide_and_kind_mismatch_is_different() {
        let (_t, l, r) = fixture();
        // A sync tool touched the time but not the content.
        set_mtime(&r.join("same.txt"), 2_000_000);
        set_mtime(&r.join("mod.txt"), 2_000_000);
        fs::remove_file(r.join("only_r.txt")).unwrap();
        fs::create_dir(r.join("only_r.txt")).unwrap();
        write(&l.join("only_r.txt"), "file on the left");
        for mode in [CompareMode::Quick, CompareMode::Exact] {
            let st = run(&l, &r, mode);
            assert_eq!(st["same.txt"], DiffStatus::Same, "{mode:?}");
            assert_eq!(st["mod.txt"], DiffStatus::Different, "{mode:?}");
            assert_eq!(st["only_r.txt"], DiffStatus::Different, "{mode:?}");
        }
    }

    /// Times before 1970 are unknown: Quick must read instead of trusting them.
    #[test]
    fn quick_reads_when_the_times_are_unknown() {
        let (_t, l, r) = fixture();
        for side in [&l, &r] {
            let f = fs::File::options().write(true).open(side.join("mod.txt")).unwrap();
            f.set_modified(UNIX_EPOCH - Duration::from_secs(10)).unwrap();
        }
        assert_eq!(run(&l, &r, CompareMode::Quick)["mod.txt"], DiffStatus::Different);
    }

    /// Hands out one byte per read.
    struct ByteByByte<'a>(&'a [u8]);

    impl Read for ByteByByte<'_> {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            let n = buf.len().min(self.0.len()).min(1);
            self.0.read(&mut buf[..n])
        }
    }

    #[test]
    fn content_compare_handles_short_reads() {
        let data = b"same bytes, short reads".to_vec();
        let mut changed = data.clone();
        changed[5] ^= 1;
        assert!(same_content(ByteByByte(&data), data.as_slice(), &CancelToken::new()).unwrap());
        assert!(!same_content(ByteByByte(&data), changed.as_slice(), &CancelToken::new()).unwrap());
    }

    /// Yields `data`, then fails: proves the compare never reads past it.
    struct ThenFail<'a>(&'a [u8]);

    impl Read for ThenFail<'_> {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            if self.0.is_empty() {
                return Err(io::Error::other("read past the first chunk"));
            }
            self.0.read(buf)
        }
    }

    #[test]
    fn content_compare_stops_at_the_first_differing_chunk() {
        let (first, other) = (vec![1u8; CHUNK], vec![2u8; CHUNK]);
        assert!(!same_content(ThenFail(&first), ThenFail(&other), &CancelToken::new()).unwrap());
        assert!(same_content(first.as_slice(), first.as_slice(), &CancelToken::new()).unwrap());
    }

    /// Cancels its token once its first chunk is read.
    struct CancelAfterFirst<'a>(&'a [u8], &'a CancelToken);

    impl Read for CancelAfterFirst<'_> {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            let n = self.0.read(buf)?;
            if self.0.is_empty() {
                self.1.cancel();
            }
            Ok(n)
        }
    }

    #[test]
    fn cancel_stops_the_content_compare_between_chunks() {
        let data = vec![7u8; 2 * CHUNK];
        let cancel = CancelToken::new();
        let err = same_content(CancelAfterFirst(&data[..CHUNK], &cancel).chain(&data[CHUNK..]), data.as_slice(), &cancel).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::Interrupted);
    }

    #[test]
    fn f07_unreadable_file_and_folder() {
        let (_t, l, r) = fixture();
        let locked = r.join("sub");
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
        fs::set_permissions(r.join("same.txt"), fs::Permissions::from_mode(0o000)).unwrap();
        let cs = run(&l, &r, CompareMode::Exact);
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
        let st = run(&l, &r, CompareMode::Exact);
        assert_eq!(st["link"], DiffStatus::Different);
        assert_eq!(st["s"], DiffStatus::Same);
        assert!(!st.keys().any(|k| k.contains("inner")));
    }

    #[test]
    fn f07_changed_during_scan() {
        let (_t, l, r) = fixture();
        let target = r.join("same.txt");
        let status = compare_pair_with(&l.join("same.txt"), &target, CompareMode::Exact, &CancelToken::new(), || {
            fs::write(&target, "grown while hashing").unwrap();
        });
        assert_eq!(status, DiffStatus::ChangedDuringScan);
    }

    #[test]
    fn t362_temp_files_of_running_copies_are_not_listed() {
        let (_t, l, r) = fixture();
        write(&r.join(format!("{}copy-0", crate::ops::journal::TEMP_PREFIX)), "half");
        let st = run(&l, &r, CompareMode::Quick);
        assert!(!st.keys().any(|k| k.starts_with(crate::ops::journal::TEMP_PREFIX)), "{st:?}");
        assert_eq!(st["only_r.txt"], DiffStatus::RightOnly);
    }

    #[test]
    fn f07_cancel_stops_scan() {
        let (_t, l, r) = fixture();
        let cancel = CancelToken::new();
        cancel.cancel();
        let mut rows = 0;
        compare_dirs(&l, &r, CompareMode::Exact, &cancel, &mut |b| rows += b.len());
        assert_eq!(rows, 0);
        let status = compare_pair(&l.join("mod.txt"), &r.join("mod.txt"), CompareMode::Exact, &cancel);
        assert_eq!(status, DiffStatus::Unreadable("cancelled".into()));
    }

    fn scan(l: &Path, r: &Path, mode: CompareMode) -> Vec<DiffRow> {
        let mut rows = Vec::new();
        compare_dirs(l, r, mode, &CancelToken::new(), &mut |batch| rows.extend(batch));
        rows
    }

    fn row<'a>(rows: &'a [DiffRow], rel: &str) -> &'a DiffRow {
        rows.iter().find(|row| row.rel == Path::new(rel)).unwrap_or_else(|| panic!("no row {rel}"))
    }

    /// Copies files like a transfer does: same bytes and modification time (folders are left out).
    fn apply(plan: &[CopyStep]) {
        for step in plan {
            for (source, name) in step.sources.iter().zip(&step.names) {
                let target = step.dest_dir.join(name);
                assert!(!target.exists(), "the plan would replace {target:?}");
                if source.is_dir() {
                    continue;
                }
                fs::copy(source, &target).unwrap();
                let modified = fs::metadata(source).unwrap().modified().unwrap();
                fs::File::options().write(true).open(&target).unwrap().set_modified(modified).unwrap();
            }
        }
    }

    #[test]
    fn sync_plan_uses_free_names_and_recognizes_saved_versions_on_rescan() {
        let (_t, l, r) = fixture();
        write(&l.join("sub/new.txt"), "new in the nested folder");
        let occupied = r.join("mod (from l).txt");
        write(&occupied, "unrelated");

        let plan = copy_plan(&l, &r, &scan(&l, &r, CompareMode::Exact), Direction::Both);
        assert!(plan.iter().any(|step| step.dest_dir == r.join("sub") && step.to_right));
        let names = |root: &Path| plan.iter().filter(|step| step.dest_dir == root).flat_map(|step| step.names.clone()).collect::<Vec<_>>();
        assert_eq!(names(&r), ["only_l.txt", "onlydir", "mod (from l) 2.txt"]);
        assert_eq!(names(&l), ["only_r.txt", "mod (from r).txt"], "never copied into l under l's own suffix");
        apply(&plan);

        let rows = scan(&l, &r, CompareMode::Exact);
        assert!(row(&rows, "mod.txt").versions_kept(Direction::Both));
        assert_eq!(row(&rows, "mod.txt").saved_versions(), (Some(OsStr::new("mod (from r).txt")), Some(OsStr::new("mod (from l) 2.txt"))));
        assert_eq!(row(&rows, "mod.txt").copy_directions(Direction::Both).count(), 0);
        assert!(row(&rows, "mod (from l) 2.txt").is_saved_copy());
        assert!(row(&rows, "mod (from r).txt").is_saved_copy());
        // An unrelated file with a matching name is an ordinary one-sided file.
        assert!(!row(&rows, "mod (from l).txt").is_saved_copy());
        assert_eq!(fs::read_to_string(occupied).unwrap(), "unrelated");
    }

    /// The reported loop: after a two-way "keep both", the saved versions were planned again, one copy
    /// each way, on every sync. Saved versions are never planned, and no row copies both ways under its
    /// own name.
    #[test]
    fn two_way_sync_never_copies_saved_versions_back_and_forth() {
        for mode in [CompareMode::Quick, CompareMode::Exact] {
            let t = tempfile::tempdir().unwrap();
            // Same folder names on both sides: the saved versions get the same name in both folders.
            let (l, r) = (t.path().join("a/Docs"), t.path().join("b/Docs"));
            write(&l.join("notes.txt"), "left");
            write(&r.join("notes.txt"), "right side");
            write(&l.join("only.txt"), "only left");

            let plan = copy_plan(&l, &r, &scan(&l, &r, mode), Direction::Both);
            for step in &plan {
                for (source, name) in step.sources.iter().zip(&step.names) {
                    let plain = source.file_name() == Some(name.as_os_str());
                    let back = plan
                        .iter()
                        .any(|other| other.to_right != step.to_right && other.sources.iter().any(|s| s.file_name() == Some(name)));
                    assert!(!(plain && back), "{name:?} is copied both ways: {plan:?}");
                }
            }
            apply(&plan);

            let again = copy_plan(&l, &r, &scan(&l, &r, mode), Direction::Both);
            assert!(again.is_empty(), "{mode:?}: {again:?}");
        }
    }

    /// After a two-way sync, editing the original makes its saved version in the other folder outdated.
    /// That one-sided file must never be copied back into its source folder under the source's own suffix.
    #[test]
    fn two_way_sync_never_copies_an_outdated_saved_version_back_to_its_source() {
        let t = tempfile::tempdir().unwrap();
        let (l, r) = (t.path().join("a"), t.path().join("b"));
        write(&l.join("f.txt"), "left");
        write(&r.join("f.txt"), "right side");
        apply(&copy_plan(&l, &r, &scan(&l, &r, CompareMode::Exact), Direction::Both));
        write(&l.join("f.txt"), "left, edited");

        let rows = scan(&l, &r, CompareMode::Exact);
        assert!(row(&rows, "f (from a).txt").is_stale_saved());
        assert_eq!(row(&rows, "f (from a).txt").copy_directions(Direction::Both).count(), 0);
        apply(&copy_plan(&l, &r, &rows, Direction::Both));
        let left_names: Vec<_> = fs::read_dir(&l).unwrap().map(|e| e.unwrap().file_name()).collect();
        assert!(!left_names.iter().any(|name| name.to_string_lossy().contains("(from a)")), "{left_names:?}");
    }

    #[test]
    fn sync_never_treats_an_extra_copy_of_identical_originals_as_a_saved_version() {
        let (_t, l, r) = fixture();
        let name = "same (from r).txt";
        write(&l.join(name), "same");
        set_mtime(&l.join("same.txt"), 2_000_000);
        let rows = scan(&l, &r, CompareMode::Quick);
        let row = row(&rows, name);
        assert_eq!(row.status, DiffStatus::LeftOnly);
        assert!(!row.is_saved_copy());
        let plan = copy_plan(&l, &r, std::slice::from_ref(row), Direction::Both);
        assert!(plan.is_empty(), "never copied into r under r's own suffix: {plan:?}");
    }

    #[test]
    fn sync_can_save_a_conflicting_long_filename_and_recognize_the_copy() {
        let (_t, l, r) = fixture();
        let original = format!("{}xy.txt", "ä".repeat(124));
        write(&l.join(&original), "left");
        write(&r.join(&original), "right version");
        let scan_row = || scan(&l, &r, CompareMode::Exact).into_iter().find(|row| row.rel == Path::new(&original)).unwrap();
        let plan = copy_plan(&l, &r, &[scan_row()], Direction::LeftToRight);
        let saved = &plan[0].names[0];
        assert!(crate::ops::validate_name(saved).is_ok());
        assert!(saved.to_str().unwrap().ends_with(" (from l).txt"));
        apply(&plan);
        assert_eq!(fs::read_to_string(r.join(&original)).unwrap(), "right version");
        assert_eq!(fs::read_to_string(r.join(saved)).unwrap(), "left");
        assert_eq!(scan_row().copy_directions(Direction::Both).collect::<Vec<_>>(), [Direction::RightToLeft]);
    }

    #[test]
    fn saved_version_names_are_parsed_strictly() {
        let suffix = version_suffix(Path::new("/x/Docs"));
        let original = |name: &str| version_original(OsStr::new(name), &suffix).map(|o| o.into_string().unwrap());
        assert_eq!(original("a (from Docs).txt").as_deref(), Some("a.txt"));
        assert_eq!(original("a (from Docs) 2.txt").as_deref(), Some("a.txt"));
        assert_eq!(original("a (from Docs) 12.tar.gz").as_deref(), None, "the suffix sits before the last extension");
        assert_eq!(original("a.tar (from Docs).gz").as_deref(), Some("a.tar.gz"));
        assert_eq!(original("a (from Docs)2.txt"), None);
        assert_eq!(original("a (from Docs) 2a.txt"), None);
        assert_eq!(original("a (from Docs) .txt"), None);
        assert_eq!(original("a (from Other).txt"), None);
        assert_eq!(original("a.txt"), None);
        assert_eq!(original("a (from Docs)").as_deref(), Some("a"));
        assert_eq!(original("a (from Docs) 3").as_deref(), Some("a"));
        assert_eq!(original(".env (from Docs)").as_deref(), Some(".env"));
        assert_eq!(original(".config (from Docs).json").as_deref(), Some(".config.json"));
        let dotted = version_suffix(Path::new("v1.2"));
        assert_eq!(version_original(OsStr::new("a (from v1.2) 2"), &dotted), Some("a".into()));
    }

    #[test]
    fn t362_newer_needs_more_than_two_seconds_and_known_times() {
        let at = |secs: u64| Some(UNIX_EPOCH + Duration::from_secs(secs));
        let file = |modified| Some(Side { is_dir: false, is_link: false, size: Some(1), modified });
        let link = |modified| Some(Side { is_dir: false, is_link: true, size: Some(1), modified });
        let newer = |left, right, status| {
            DiffRow {
                rel: PathBuf::from("f"),
                left,
                right,
                status,
                saved_left: None,
                saved_right: None,
                saved_copy: false,
                stale_saved: false,
            }
            .newer_side()
        };
        assert_eq!(newer(file(at(1_002)), file(at(1_000)), DiffStatus::Different), None);
        assert_eq!(newer(file(at(1_003)), file(at(1_000)), DiffStatus::Different), Some(Direction::LeftToRight));
        assert_eq!(newer(file(at(1_000)), file(at(1_003)), DiffStatus::Different), Some(Direction::RightToLeft));
        assert_eq!(newer(file(None), file(at(1_000)), DiffStatus::Different), None);
        assert_eq!(newer(file(at(1_000)), file(at(9_000)), DiffStatus::Unreadable("denied".into())), None);
        assert_eq!(newer(file(at(9_000)), file(at(1_000)), DiffStatus::ChangedDuringScan), None);
        assert_eq!(newer(file(at(9_000)), link(at(1_000)), DiffStatus::Different), None);
        assert_eq!(newer(link(at(9_000)), link(at(1_000)), DiffStatus::Different), Some(Direction::LeftToRight));
    }
}
