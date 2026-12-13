//! Copy/move transfers (F03) on the worker pools, with events for the transfer drawer.

pub(super) mod remote;
#[cfg(test)]
mod remote_tests;
#[cfg(test)]
mod tests;
mod worker;

use super::{ItemResult, UndoAction};
use std::ffi::OsString;
use std::path::PathBuf;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::Duration;

/// Why a move between the Mac and a server, or between two servers, is refused (Q8: copy only).
pub const MOVE_ACROSS: &str = "Moving between this Mac and a server is not available: copy instead";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TransferMode {
    Copy,
    Move,
}

/// Captured at submission; later clipboard or navigation changes do not affect it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TransferRequest {
    pub mode: TransferMode,
    pub sources: Vec<PathBuf>,
    pub dest_dir: PathBuf,
    pub verify: Verify,
    /// A folder sync: each source goes to exactly the name at its index. A target that exists by then is
    /// skipped (conflicts skip), never replaced or renamed. Only for folders on this Mac or a mounted
    /// volume: a transfer with names and a server path fails.
    pub names: Option<Vec<OsString>>,
}

/// Check of each copied target before the transfer reports it done (and before a move deletes its source).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Verify {
    #[default]
    Off,
    /// Every copied file has the size the source had.
    Size,
    /// Every copied file has the source's BLAKE3 hash. A pause takes effect after the file being hashed.
    Checksum,
}

/// A copied target that failed verification.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum VerifyProblem {
    Missing(PathBuf),
    Mismatch(PathBuf),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TransferState {
    Planning,
    Queued,
    Running,
    Paused,
    WaitingConflict,
    /// Every item finished or was skipped.
    Completed,
    /// At least one item failed (see the `Item` events).
    Failed,
    Cancelled,
}

impl TransferState {
    pub fn is_final(self) -> bool {
        matches!(self, Self::Completed | Self::Failed | Self::Cancelled)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConflictAction {
    Skip,
    KeepBoth,
    /// The existing target goes to the trash, never deleted permanently.
    Replace,
    /// Folder on folder only: the source's items go into the existing folder. Clashing items
    /// inside raise their own conflicts; clashing subfolders are merged without asking. A move
    /// removes the source folders it emptied. Answered for any other conflict, it skips the item.
    Merge,
}

/// `apply_to_remaining` with Merge answers every later folder-on-folder conflict with Merge and
/// still asks about the others. With any other action it answers every later conflict, except
/// folder-on-folder ones once a Merge applies to them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ConflictResolution {
    pub action: ConflictAction,
    pub apply_to_remaining: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TransferEvent {
    State(TransferState),
    /// Planning finished; before this the drawer shows indeterminate progress.
    Totals {
        bytes: u64,
        items: u64,
    },
    /// At most ~10 per second; bytes count inside files.
    Progress {
        bytes_done: u64,
        items_done: u64,
        current: PathBuf,
    },
    /// The worker waits for `TransferHandle::resolve`.
    Conflict {
        source: PathBuf,
        existing: PathBuf,
    },
    /// Outcome of a top-level source, or a nested entry that failed or was skipped.
    Item(ItemResult),
    /// Moves only, sent before the final state: sources fully moved (clear their cut marks).
    Moved(Vec<PathBuf>),
    /// What can be undone, sent before the final state and `Verified`: one event each for
    /// same-volume moves (`Renamed`), copies (`Copied`) and moves to another volume (`MovedAcross`).
    /// Only top-level items done without problems; never a copy with Replace, Merge, or a move to
    /// another volume with Replace or Keep both (a same-volume move with Replace is `Renamed`).
    Undo(UndoAction),
    /// Only when at least one copy was verified, sent before the final state: empty means every
    /// verified copy matched its source.
    Verified(Vec<VerifyProblem>),
}

pub struct TransferHandle {
    pub id: String,
    pub events: async_channel::Receiver<TransferEvent>,
    ctl: Arc<Control>,
}

impl TransferHandle {
    pub fn pause(&self) {
        self.ctl.set(|c| c.paused = true);
    }
    pub fn resume(&self) {
        self.ctl.set(|c| c.paused = false);
    }
    pub fn cancel(&self) {
        // The token is set under the lock, so a worker that sees it sees `cancelled` too.
        self.ctl.set(|c| {
            c.cancelled = true;
            self.ctl.cancel.cancel();
        });
    }
    /// Answer the pending `Conflict` event.
    pub fn resolve(&self, resolution: ConflictResolution) {
        self.ctl.set(|c| c.answer = Some(resolution));
    }
}

thread_local! {
    static SLOW_TEST_TRANSFERS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static TEST_BEFORE_VERIFY: std::cell::Cell<Option<fn(&std::path::Path)>> = const { std::cell::Cell::new(None) };
    static TEST_EXDEV_ONCE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Test seam: transfers started on this thread from now on copy in 4 KiB steps with a pause after
/// each, so they stay `Running` for a while; `false` switches back. Only test code calls this.
#[doc(hidden)]
pub fn slow_test_transfers(on: bool) {
    SLOW_TEST_TRANSFERS.set(on);
}

/// Test seam: transfers started on this thread from now on run `hook` on each published target
/// right before it is verified (to force a verify problem); `None` switches back. Only test code calls this.
#[doc(hidden)]
pub fn test_before_verify(hook: Option<fn(&std::path::Path)>) {
    TEST_BEFORE_VERIFY.set(hook);
}

/// Test seam: transfers started on this thread from now on fail their first rename into place with
/// `EXDEV`, so the first item of a move takes the copy path of a move to another volume; `false`
/// switches back. Only test code calls this.
#[doc(hidden)]
pub fn test_exdev_once(on: bool) {
    TEST_EXDEV_ONCE.set(on);
}

/// Starts a transfer on the network pool if any path is on a network mount or a server (the remote
/// worker, NW-98), else the local pool.
pub fn start_transfer(req: TransferRequest) -> TransferHandle {
    let tuning = if SLOW_TEST_TRANSFERS.get() {
        Tuning { chunk: 4096, chunk_delay: Duration::from_millis(20), ..Tuning::default() }
    } else {
        Tuning::default()
    };
    start_with(req, Tuning { before_verify: TEST_BEFORE_VERIFY.get(), exdev_once: TEST_EXDEV_ONCE.get().into(), ..tuning })
}

/// Internal knobs; tests use them to slow copies down and inject failures.
#[derive(Clone, Debug)]
pub(crate) struct Tuning {
    pub chunk: usize,
    pub chunk_delay: Duration,
    /// Simulated write failure once this many bytes of a file were written.
    pub fail_write_after: Option<u64>,
    /// Simulated failure of the final rename into place.
    pub fail_publish: bool,
    /// Use the copy-then-delete path for moves even on one volume (simulates cross-volume).
    pub force_copy: bool,
    /// The next rename into place fails with `EXDEV` (a rename across a firmlink or mount).
    pub exdev_once: std::cell::Cell<bool>,
    /// Runs on each published target right before it is verified (tests corrupt it here).
    pub before_verify: Option<fn(&std::path::Path)>,
    /// Copies with more entries are not recorded for undo (tests lower it).
    pub stamp_max: usize,
}

impl Default for Tuning {
    fn default() -> Self {
        Self {
            chunk: 1 << 20,
            chunk_delay: Duration::ZERO,
            fail_write_after: None,
            fail_publish: false,
            force_copy: false,
            exdev_once: Default::default(),
            before_verify: None,
            stamp_max: super::stamp::STAMP_MAX_ENTRIES,
        }
    }
}

pub(crate) fn start_with(req: TransferRequest, tuning: Tuning) -> TransferHandle {
    let id = super::next_id();
    let (tx, events) = async_channel::unbounded();
    let ctl = Arc::new(Control::default());
    let mut paths = std::iter::once(&req.dest_dir).chain(&req.sources);
    let _ = tx.send_blocking(TransferEvent::State(TransferState::Queued));
    if paths.clone().any(|p| crate::fs::is_virtual(p)) {
        if req.names.is_some() {
            let why = "Sync works only with folders on this Mac or a mounted volume.";
            let _ = tx.send_blocking(TransferEvent::Item(ItemResult::failed(&req.dest_dir, why)));
            let _ = tx.send_blocking(TransferEvent::State(TransferState::Failed));
            return TransferHandle { id, events, ctl };
        }
        let worker = remote::RemoteWorker::new(id.clone(), req, tx, ctl.clone(), tuning);
        crate::pool::remote().execute(move || worker.run());
        return TransferHandle { id, events, ctl };
    }
    let network = paths.any(|p| crate::fs::is_network_path(p));
    let pool = if network { crate::pool::remote() } else { crate::pool::local() };
    let worker = worker::Worker::new(id.clone(), req, tx, ctl.clone(), tuning);
    pool.execute(move || worker.run());
    TransferHandle { id, events, ctl }
}

#[derive(Default)]
struct Ctl {
    paused: bool,
    cancelled: bool,
    answer: Option<ConflictResolution>,
}

#[derive(Default)]
struct Control {
    state: Mutex<Ctl>,
    cv: Condvar,
    /// Set together with `Ctl::cancelled`; stops checksum hashing in the middle of a file.
    cancel: crate::pool::CancelToken,
}

impl Control {
    fn lock(&self) -> MutexGuard<'_, Ctl> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }
    fn set(&self, f: impl FnOnce(&mut Ctl)) {
        f(&mut self.lock());
        self.cv.notify_all();
    }
}
