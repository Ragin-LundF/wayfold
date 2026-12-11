//! The transfer engine for remote (SFTP) items (NW-98): downloads, uploads and copies on a server.
//!
//! Sequential, one buffer. Every item is written into a temp sibling of its target and published by
//! a rename that never replaces; a failed or cancelled item removes its temp. Replace publishes the
//! same way, and only then removes the existing item (see `replace_with`). No journal, undo or Merge. A move works only inside one connection, as a rename. Both ends go
//! through `FileSystem` (the local disk is one too); the file systems are taken once, and a
//! connection that is closed or replaced meanwhile ends the transfer as "connection lost".

use super::{
    ConflictAction, Control, MOVE_ACROSS, TransferEvent, TransferMode, TransferRequest, TransferState, Tuning, Verify, VerifyProblem,
};
use crate::fs::{Entry, FileSystem, Kind, Meta, connected_fs, display_path, is_virtual, same_connection};
use crate::ops::journal::TEMP_PREFIX;
use crate::ops::trash::move_to_trash;
use crate::ops::{ItemOutcome, ItemResult, copy_name_in, next_id, unique_name_in, validate_name};
use crate::pool::CancelToken;
use crate::sftp::client::CONNECTION_LOST;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

const PROGRESS_INTERVAL: Duration = Duration::from_millis(100);
const WAIT_SLICE: Duration = Duration::from_millis(500);
/// The buffer between both ends (spec: 256 KiB; the SFTP client pipelines inside one call).
const CHUNK: usize = 256 * 1024;
const NO_MERGE: &str = "folders on a server are not merged";
const NO_LINKS: &str = "links are not copied to a server";
const NOT_A_FOLDER: &str = "the destination is not a folder";
pub(super) const SOURCE_CHANGED: &str = "the source changed while it was copied";
/// Deeper folders fail: a hostile server could nest without end and overflow the worker's stack.
const MAX_DEPTH: usize = 256;
pub(super) const TOO_DEEP: &str = "the folders are nested more than 256 levels deep";

enum Stop {
    Cancelled,
    /// The connection closed, was replaced, or stopped answering: the remaining items fail.
    Lost,
    /// The item is finished and its outcome was already reported.
    Reported,
    Skip(String),
    Io(io::Error),
}

impl From<io::Error> for Stop {
    fn from(e: io::Error) -> Self {
        // The SFTP client's lost or silent connection carries no OS error code; a local disk's
        // ENOTCONN or ETIMEDOUT (a network mount) does, and fails only its item.
        let from_server = e.raw_os_error().is_none();
        match e.kind() {
            io::ErrorKind::NotConnected | io::ErrorKind::TimedOut if from_server => Stop::Lost,
            _ => Stop::Io(e),
        }
    }
}

type Fs = Arc<dyn FileSystem>;

pub(super) struct RemoteWorker {
    id: String,
    req: TransferRequest,
    tx: async_channel::Sender<TransferEvent>,
    ctl: Arc<Control>,
    tuning: Tuning,
    buf: Vec<u8>,
    /// The destination's file system, taken at the start.
    dst: Option<Fs>,
    /// The current top-level source and its file system.
    src: Option<(PathBuf, Fs)>,
    /// Index of the first top-level source not reported yet (the rest fail when the connection is lost).
    next: usize,
    bytes_done: u64,
    items_done: u64,
    current: PathBuf,
    last_emit: Instant,
    sticky: Option<ConflictAction>,
    /// Files copied in the current top-level item with their source size, for `Verify`.
    sizes: Vec<(PathBuf, u64)>,
    verify_problems: Vec<VerifyProblem>,
    verified_any: bool,
    moved: Vec<PathBuf>,
    failed: bool,
}

impl RemoteWorker {
    pub(super) fn new(
        id: String,
        req: TransferRequest,
        tx: async_channel::Sender<TransferEvent>,
        ctl: Arc<Control>,
        tuning: Tuning,
    ) -> Self {
        Self {
            id,
            req,
            tx,
            ctl,
            buf: vec![0; tuning.chunk.clamp(4096, CHUNK)],
            tuning,
            dst: None,
            src: None,
            next: 0,
            bytes_done: 0,
            items_done: 0,
            current: PathBuf::new(),
            last_emit: Instant::now(),
            sticky: None,
            sizes: Vec::new(),
            verify_problems: Vec::new(),
            verified_any: false,
            moved: Vec::new(),
            failed: false,
        }
    }

    pub(super) fn run(mut self) {
        self.send(TransferEvent::State(TransferState::Planning));
        let outcome = self.run_items();
        if matches!(outcome, Err(Stop::Lost)) {
            let sources = std::mem::take(&mut self.req.sources);
            for src in &sources[self.next..] {
                self.item(ItemResult::failed(src, CONNECTION_LOST));
            }
        }
        if self.req.mode == TransferMode::Move {
            let moved = std::mem::take(&mut self.moved);
            self.send(TransferEvent::Moved(moved));
        }
        if self.verified_any {
            let problems = std::mem::take(&mut self.verify_problems);
            self.send(TransferEvent::Verified(problems));
        }
        self.emit_progress();
        let state = match outcome {
            Err(Stop::Cancelled) => TransferState::Cancelled,
            _ if self.failed => TransferState::Failed,
            _ => TransferState::Completed,
        };
        self.send(TransferEvent::State(state));
    }

    fn run_items(&mut self) -> Result<(), Stop> {
        let dest = self.req.dest_dir.clone();
        let dst = connected_fs(&dest).ok_or(Stop::Lost)?;
        match dst.metadata(&dest).map_err(Stop::from) {
            Ok(meta) if meta.kind == Kind::Dir => {}
            Err(Stop::Io(e)) if e.kind() != io::ErrorKind::NotFound => {
                self.item(ItemResult::failed(&dest, e));
                return Ok(());
            }
            Ok(_) | Err(Stop::Io(_)) => {
                self.item(ItemResult::failed(&dest, NOT_A_FOLDER));
                return Ok(());
            }
            Err(stop) => return Err(stop),
        }
        self.dst = Some(dst);
        let sources = self.req.sources.clone();
        let mut sizes = Vec::with_capacity(sources.len());
        for s in &sources {
            let fs = connected_fs(s).ok_or(Stop::Lost)?;
            sizes.push(self.measure(&fs, s)?);
        }
        let (bytes, items) = sizes.iter().fold((0, 0), |a, s| (a.0 + s.0, a.1 + s.1));
        self.send(TransferEvent::Totals { bytes, items });
        self.send(TransferEvent::State(TransferState::Running));
        for (i, (src, size)) in sources.iter().zip(sizes).enumerate() {
            self.next = i;
            self.checkpoint()?;
            let base = (self.bytes_done, self.items_done);
            match self.transfer_item(i, src) {
                Ok(()) | Err(Stop::Reported) => {}
                Err(Stop::Io(e)) => self.item(ItemResult::failed(src, e)),
                Err(Stop::Skip(why)) => self.item(ItemResult::new(src, ItemOutcome::Skipped(why))),
                Err(stop) => return Err(stop),
            }
            self.next = i + 1;
            // Skipped/failed items count as processed so the bar ends at 100%.
            self.bytes_done = self.bytes_done.max(base.0 + size.0);
            self.items_done = self.items_done.max(base.1 + size.1);
            self.progress();
        }
        Ok(())
    }

    /// (regular-file bytes, entries) of a top-level source, never following symlinks.
    fn measure(&mut self, fs: &Fs, p: &Path) -> Result<(u64, u64), Stop> {
        match fs.metadata(p).map_err(Stop::from) {
            Ok(meta) if meta.kind == Kind::Dir => self.measure_dir(fs, p, 0),
            Ok(meta) => Ok((if meta.kind == Kind::File { meta.len } else { 0 }, 1)),
            Err(Stop::Lost) => Err(Stop::Lost),
            Err(_) => Ok((0, 0)),
        }
    }

    /// Like `measure` for the folder `dir`, from the listings' kinds and sizes (no stat per entry).
    fn measure_dir(&mut self, fs: &Fs, dir: &Path, depth: usize) -> Result<(u64, u64), Stop> {
        let mut total = (0, 1);
        if depth >= MAX_DEPTH {
            return Ok(total);
        }
        self.checkpoint()?;
        let entries = match list_entries(fs.as_ref(), dir, &self.ctl.cancel).map_err(Stop::from) {
            Ok((entries, _)) => entries,
            Err(Stop::Lost) => return Err(Stop::Lost),
            Err(_) => return Ok(total),
        };
        for e in entries {
            let s = match e.kind {
                Kind::Dir => self.measure_dir(fs, &dir.join(&e.name), depth + 1)?,
                Kind::File => (e.size.unwrap_or(0), 1),
                _ => (0, 1),
            };
            total = (total.0 + s.0, total.1 + s.1);
        }
        Ok(total)
    }

    fn transfer_item(&mut self, index: usize, src: &Path) -> Result<(), Stop> {
        let fs = connected_fs(src).ok_or(Stop::Lost)?;
        self.src = Some((src.to_path_buf(), fs.clone()));
        let meta = match fs.metadata(src) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Err(Stop::Io(io::Error::other("the item no longer exists"))),
            other => other?,
        };
        let Some(name) = src.file_name() else { return Err(Stop::Io(io::Error::other("cannot transfer this item"))) };
        let dest = self.req.dest_dir.clone();
        let one_connection = same_connection(src, &dest);
        if self.req.mode == TransferMode::Move && !one_connection {
            return Err(Stop::Io(io::Error::other(MOVE_ACROSS)));
        }
        if meta.kind == Kind::Dir && one_connection && dest.starts_with(src) {
            return Err(Stop::Io(io::Error::other("a folder cannot be put inside itself")));
        }
        let mut target = dest.join(name);
        if target == src {
            if self.req.mode == TransferMode::Move {
                return Err(Stop::Skip("already in this folder".into()));
            }
            let dst = self.dst();
            target = copy_name_in(&dest, name, |p| dst.metadata(p).is_ok());
        }
        if self.req.mode == TransferMode::Move {
            return self.move_by_rename(src, target);
        }
        match self.decide(src, target)? {
            Some((to, replace)) => self.copy_planned(index, src, meta.kind, to, replace),
            None => Ok(()),
        }
    }

    /// Inside one connection: the item itself is renamed, no data is copied.
    fn move_by_rename(&mut self, src: &Path, target: PathBuf) -> Result<(), Stop> {
        let Some((to, replace)) = self.decide(src, target)? else { return Ok(()) };
        let to = self.publish(src, src, to, replace)?;
        self.moved.push(src.to_path_buf());
        self.item(ItemResult::new(src, ItemOutcome::Done(to)));
        Ok(())
    }

    fn copy_planned(&mut self, index: usize, src: &Path, kind: Kind, to: PathBuf, replace: bool) -> Result<(), Stop> {
        // Beside the target, so publishing is a rename inside one folder.
        let temp = to.parent().unwrap_or(&self.req.dest_dir).join(format!("{TEMP_PREFIX}{}-{index}", self.id));
        self.sizes.clear();
        let published = self.copy_entry(src, &temp, kind, 0).and_then(|()| self.publish(src, &temp, to, replace));
        let to = match published {
            Ok(to) => to,
            Err(stop) => {
                // Only the exclusive create of the temp itself returns AlreadyExists here: that item is not ours.
                if !matches!(&stop, Stop::Io(e) if e.kind() == io::ErrorKind::AlreadyExists) {
                    self.remove_temp(&temp);
                }
                return Err(stop);
            }
        };
        match self.verify(src, &to) {
            0 => self.item(ItemResult::new(src, ItemOutcome::Done(to))),
            problems => {
                let why = format!("copied to {}, but {problems} item(s) failed verification", display_path(&to));
                self.item(ItemResult::failed(src, why));
            }
        }
        Ok(())
    }

    /// Renames `from` (the finished temp, or the moved item) to `to`, replacing the existing item
    /// for Replace; asks again when a new item took the name meanwhile.
    fn publish(&mut self, src: &Path, from: &Path, mut to: PathBuf, mut replace: bool) -> Result<PathBuf, Stop> {
        loop {
            let placed = if replace { self.replace_with(from, &to) } else { self.dst().rename_new(from, &to) };
            match placed {
                Ok(()) => return Ok(to),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => match self.decide(src, to)? {
                    Some(next) => (to, replace) = next,
                    None => return Err(Stop::Reported),
                },
                Err(e) => return Err(e.into()),
            }
        }
    }

    /// Puts `from` in the place of the existing item at `to`. On this Mac the existing item goes to
    /// the Trash, as a local Replace does. A server has no Trash: the existing item steps aside under
    /// a temp name until `from` holds its name, and is deleted only then, so a failure never loses both.
    fn replace_with(&self, from: &Path, to: &Path) -> io::Result<()> {
        let dst = self.dst();
        if !is_virtual(to) {
            match move_to_trash(to) {
                Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
                _ => return dst.rename_new(from, to),
            }
        }
        let aside = to.with_file_name(format!("{TEMP_PREFIX}{}", next_id()));
        match dst.rename_new(to, &aside) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return dst.rename_new(from, to),
            other => other?,
        }
        if let Err(e) = dst.rename_new(from, to) {
            return match dst.rename_new(&aside, to) {
                Ok(()) => Err(e),
                Err(_) => Err(io::Error::other(format!("{e}; the existing item is kept as {}", display_path(&aside)))),
            };
        }
        if let Err(e) = remove_tree(dst.as_ref(), &aside) {
            tracing::warn!("cannot remove the replaced item {}: {e}", display_path(&aside));
        }
        Ok(())
    }

    /// Resolves a conflict at `target` into the target and whether to replace the item there; `None`
    /// means the item is finished (skipped or failed, and reported). Merge is not offered: it skips.
    fn decide(&mut self, src: &Path, target: PathBuf) -> Result<Option<(PathBuf, bool)>, Stop> {
        let dst = self.dst();
        match dst.metadata(&target) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Some((target, false))),
            Err(e) => return Err(e.into()),
            Ok(_) => {}
        }
        let action = match self.sticky {
            Some(action) => action,
            None => self.ask(src, &target)?,
        };
        let why = match action {
            ConflictAction::KeepBoth => {
                let dir = target.parent().unwrap_or(Path::new("/"));
                return Ok(Some((unique_name_in(dir, target.file_name().unwrap_or_default(), |p| dst.metadata(p).is_ok()), false)));
            }
            // Removing the existing folder would remove the source with it.
            ConflictAction::Replace if src.starts_with(&target) => {
                self.item(ItemResult::failed(src, "cannot replace a folder that contains the item"));
                return Ok(None);
            }
            ConflictAction::Replace => return Ok(Some((target, true))),
            ConflictAction::Skip => "an item with this name exists",
            ConflictAction::Merge => NO_MERGE,
        };
        self.item(ItemResult::new(src, ItemOutcome::Skipped(why.into())));
        Ok(None)
    }

    fn ask(&mut self, src: &Path, existing: &Path) -> Result<ConflictAction, Stop> {
        let ctl = self.ctl.clone();
        let mut c = ctl.lock();
        c.answer = None;
        self.send(TransferEvent::Conflict { source: src.to_path_buf(), existing: existing.to_path_buf() });
        self.send(TransferEvent::State(TransferState::WaitingConflict));
        loop {
            // Nobody left to answer (all receivers dropped): stop instead of blocking a worker forever.
            if c.cancelled || self.tx.is_closed() {
                return Err(Stop::Cancelled);
            }
            if let Some(a) = c.answer.take() {
                if a.apply_to_remaining {
                    self.sticky = Some(a.action);
                }
                self.send(TransferEvent::State(TransferState::Running));
                return Ok(a.action);
            }
            c = ctl.cv.wait_timeout(c, WAIT_SLICE).unwrap_or_else(|e| e.into_inner()).0;
        }
    }

    /// Safe point: honours pause and cancel, and notices a closed or replaced connection.
    fn checkpoint(&mut self) -> Result<(), Stop> {
        let ctl = self.ctl.clone();
        let mut c = ctl.lock();
        if c.paused && !c.cancelled {
            self.send(TransferEvent::State(TransferState::Paused));
            while c.paused && !c.cancelled && !self.tx.is_closed() {
                c = ctl.cv.wait_timeout(c, WAIT_SLICE).unwrap_or_else(|e| e.into_inner()).0;
            }
            if !c.cancelled {
                self.send(TransferEvent::State(TransferState::Running));
            }
        }
        if c.cancelled || (c.paused && self.tx.is_closed()) {
            return Err(Stop::Cancelled);
        }
        drop(c);
        if self.connected() { Ok(()) } else { Err(Stop::Lost) }
    }

    /// Both ends are still served by the file systems taken at the start.
    fn connected(&self) -> bool {
        let live = |path: &Path, fs: &Fs| connected_fs(path).is_some_and(|now| Arc::ptr_eq(&now, fs));
        self.dst.as_ref().is_none_or(|fs| live(&self.req.dest_dir, fs)) && self.src.as_ref().is_none_or(|(path, fs)| live(path, fs))
    }

    fn dst(&self) -> Fs {
        self.dst.clone().expect("the destination is resolved before any item")
    }

    fn src_fs(&self) -> Fs {
        self.src.as_ref().map(|(_, fs)| fs.clone()).expect("the source is resolved before it is copied")
    }

    /// Copies `src` (`listed` as this kind) to `dst` without following links. Errors below a folder
    /// are reported per item and do not stop the folder; errors on `src` itself are returned.
    fn copy_entry(&mut self, src: &Path, dst: &Path, listed: Kind, depth: usize) -> Result<(), Stop> {
        if depth > MAX_DEPTH {
            return Err(Stop::Io(io::Error::other(TOO_DEEP)));
        }
        let fs = self.src_fs();
        // One stat per item but links, for its length, time and mode; it also catches a kind changed since the listing.
        let meta = match listed {
            Kind::Symlink { .. } => Meta { kind: listed, len: 0, modified: None, mode: None },
            _ => fs.metadata(src)?,
        };
        self.current = src.to_path_buf();
        match meta.kind {
            Kind::Symlink { .. } => {
                let target = fs.read_link(src)?;
                match self.dst().symlink(&target, dst) {
                    Err(e) if e.kind() == io::ErrorKind::Unsupported => return Err(Stop::Skip(NO_LINKS.into())),
                    linked => linked?,
                }
            }
            Kind::File => self.copy_file(&fs, src, dst, &meta)?,
            Kind::Dir => self.copy_dir(&fs, src, dst, &meta, depth)?,
            Kind::Other => return Err(Stop::Skip("special files are not copied".into())),
        }
        if self.req.verify != Verify::Off && meta.kind == Kind::File {
            self.sizes.push((src.to_path_buf(), meta.len));
        }
        self.items_done += 1;
        self.progress();
        Ok(())
    }

    fn copy_dir(&mut self, fs: &Fs, src: &Path, dst: &Path, meta: &Meta, depth: usize) -> Result<(), Stop> {
        let (entries, refused) = list_entries(fs.as_ref(), src, &self.ctl.cancel)?;
        // A cancel cuts the listing short: the folder must not look complete.
        self.checkpoint()?;
        for e in refused {
            self.item(ItemResult::failed(src, format!("refused the unsafe name {:?} from the server", e.name)));
        }
        self.dst().create_dir(dst)?;
        for e in entries {
            self.checkpoint()?;
            let child = src.join(&e.name);
            match self.copy_entry(&child, &dst.join(&e.name), e.kind, depth + 1) {
                Err(Stop::Io(e)) => self.item(ItemResult::failed(&child, e)),
                Err(Stop::Skip(why)) => self.item(ItemResult::new(&child, ItemOutcome::Skipped(why))),
                other => other?,
            }
        }
        // After the children, so the folder's own time survives.
        self.set_times_and_mode(dst, meta);
        Ok(())
    }

    fn copy_file(&mut self, fs: &Fs, src: &Path, dst: &Path, meta: &Meta) -> Result<(), Stop> {
        let mut reader = fs.open_file(src)?;
        let dst_fs = self.dst();
        let mut writer = dst_fs.create_file(dst)?;
        let mut buf = std::mem::take(&mut self.buf);
        let copied = self.copy_data(&mut *reader, &mut *writer, &mut buf, meta.len);
        self.buf = buf;
        let written = match copied {
            Ok(()) => writer.commit().map_err(Stop::from),
            Err(stop) => {
                drop(writer);
                Err(stop)
            }
        };
        let checked = written.map(|()| self.set_times_and_mode(dst, meta));
        if checked.is_err()
            && let Err(e) = dst_fs.remove_file(dst)
        {
            tracing::debug!("cannot remove the partial copy {}: {e}", display_path(dst));
        }
        checked
    }

    fn copy_data(&mut self, r: &mut dyn Read, w: &mut dyn io::Write, buf: &mut [u8], expected_len: u64) -> Result<(), Stop> {
        let mut written = 0u64;
        loop {
            self.checkpoint()?;
            let n = r.read(buf)?;
            if n == 0 {
                break;
            }
            // At once, not at the end: a server that never ends a file must not fill this disk.
            if written + n as u64 > expected_len {
                return Err(Stop::Io(io::Error::other(SOURCE_CHANGED)));
            }
            if self.tuning.fail_write_after.is_some_and(|limit| written + n as u64 > limit) {
                return Err(Stop::Io(io::Error::other("simulated write failure")));
            }
            w.write_all(&buf[..n])?;
            written += n as u64;
            self.bytes_done += n as u64;
            self.progress();
            if !self.tuning.chunk_delay.is_zero() {
                std::thread::sleep(self.tuning.chunk_delay);
            }
        }
        if written != expected_len {
            return Err(Stop::Io(io::Error::other(SOURCE_CHANGED)));
        }
        Ok(())
    }

    /// The source's time and permission bits, never set-id or sticky bits (the source may be a
    /// server's). A server that refuses them leaves its own.
    fn set_times_and_mode(&self, path: &Path, meta: &Meta) {
        if let Err(e) = self.dst().set_times_and_mode(path, meta.modified, meta.mode.map(|m| m & 0o777)) {
            tracing::debug!("time and permissions not set on {}: {e}", display_path(path));
        }
    }

    /// Checks the size of each file copied from `src` at its place below the published `to`
    /// (`Checksum` checks sizes too: a server cannot hash); returns the problems found.
    fn verify(&mut self, src: &Path, to: &Path) -> usize {
        if self.req.verify == Verify::Off {
            return 0;
        }
        if let Some(hook) = self.tuning.before_verify {
            hook(to);
        }
        let dst = self.dst();
        let before = self.verify_problems.len();
        for (path, len) in std::mem::take(&mut self.sizes) {
            let target = match path.strip_prefix(src) {
                Ok(rel) if !rel.as_os_str().is_empty() => to.join(rel),
                _ => to.to_path_buf(),
            };
            match dst.metadata(&target) {
                Err(_) => self.verify_problems.push(VerifyProblem::Missing(target)),
                Ok(m) if m.kind != Kind::File || m.len != len => self.verify_problems.push(VerifyProblem::Mismatch(target)),
                Ok(_) => {}
            }
        }
        self.verified_any = true;
        self.verify_problems.len() - before
    }

    /// Removes a temp this transfer created, also after a cancel (its token is set by then).
    fn remove_temp(&self, temp: &Path) {
        if let Err(e) = remove_tree(self.dst().as_ref(), temp) {
            tracing::warn!("cannot remove temp {}: {e}", display_path(temp));
        }
    }

    fn item(&mut self, r: ItemResult) {
        if matches!(r.outcome, ItemOutcome::Failed(_)) {
            self.failed = true;
        }
        self.send(TransferEvent::Item(r));
    }

    fn progress(&mut self) {
        if self.last_emit.elapsed() >= PROGRESS_INTERVAL {
            self.emit_progress();
        }
    }

    fn emit_progress(&mut self) {
        self.last_emit = Instant::now();
        let current = self.current.clone();
        self.send(TransferEvent::Progress { bytes_done: self.bytes_done, items_done: self.items_done, current });
    }

    fn send(&self, e: TransferEvent) {
        let _ = self.tx.try_send(e);
    }
}

/// The entries of `dir`: those whose name is one plain path component, and the refused rest. Names
/// from a server are untrusted: `..`, `a/b`, an empty name or a NUL would lead out of the folder.
pub(in crate::ops) fn list_entries(fs: &dyn FileSystem, dir: &Path, cancel: &CancelToken) -> io::Result<(Vec<Entry>, Vec<Entry>)> {
    let mut entries = Vec::new();
    fs.list_dir(dir, cancel, &mut |batch| {
        entries.extend(batch);
        true
    })?;
    Ok(entries.into_iter().partition(|e| validate_name(&e.name).is_ok()))
}

/// Removes a file or folder tree without following links; owner write access is granted to
/// folders first (a copied read-only folder).
fn remove_tree(fs: &dyn FileSystem, path: &Path) -> io::Result<()> {
    let meta = match fs.metadata(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        meta => meta?,
    };
    if meta.kind != Kind::Dir {
        return fs.remove_file(path);
    }
    let _ = fs.set_times_and_mode(path, None, Some(0o700));
    for e in list_entries(fs, path, &CancelToken::new())?.0 {
        remove_tree(fs, &path.join(e.name))?;
    }
    fs.remove_dir(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_errors_without_an_os_code_count_as_a_lost_connection() {
        let lost = |e: io::Error| matches!(Stop::from(e), Stop::Lost);
        assert!(lost(io::Error::new(io::ErrorKind::NotConnected, CONNECTION_LOST)));
        assert!(lost(io::ErrorKind::TimedOut.into()));
        assert!(!lost(io::Error::from_raw_os_error(libc::ENOTCONN)), "a local network mount's error fails its item only");
        assert!(!lost(io::Error::from_raw_os_error(libc::ETIMEDOUT)));
    }
}
