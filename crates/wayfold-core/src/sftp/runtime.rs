//! The tokio runtime under the blocking SFTP API (NW-94, bridge from the NW-90 check): one
//! `sftp-runtime` thread owns a `current_thread` runtime and drives I/O and timers, while callers
//! on `pool::remote()` threads run their futures with `Handle::block_on`. The first session
//! starts it; it stops when the last `Arc<Runtime>` is dropped.
//!
//! Futures that touch tokio when they are built (`sleep`, `timeout`, `spawn`) are built inside
//! the `block_on` call, never on the caller thread.

use crate::pool::CancelToken;
use std::future::{Future, poll_fn};
use std::io;
use std::pin::pin;
use std::sync::{Arc, Mutex, PoisonError, Weak};
use std::task::Poll;
use std::thread::{self, JoinHandle};
use std::time::Duration;
use tokio::runtime::{Builder, Handle};
use tokio::sync::oneshot;

/// How often a running call looks at its `CancelToken`.
const CANCEL_POLL: Duration = Duration::from_millis(50);

static CURRENT: Mutex<Weak<Runtime>> = Mutex::new(Weak::new());

/// Why a call ended without its result.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Stop {
    TimedOut,
    Cancelled,
}

pub(super) struct Runtime {
    handle: Handle,
    stop: Option<oneshot::Sender<()>>,
    thread: Option<JoinHandle<()>>,
}

/// The running runtime, or a new one.
pub(super) fn acquire() -> io::Result<Arc<Runtime>> {
    let mut current = CURRENT.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(runtime) = current.upgrade() {
        return Ok(runtime);
    }
    let runtime = Arc::new(Runtime::start()?);
    *current = Arc::downgrade(&runtime);
    Ok(runtime)
}

impl Runtime {
    fn start() -> io::Result<Self> {
        let (handle_tx, handle_rx) = std::sync::mpsc::channel();
        let (stop, stop_rx) = oneshot::channel::<()>();
        let thread = thread::Builder::new().name("sftp-runtime".into()).spawn(move || {
            let runtime = match Builder::new_current_thread().enable_io().enable_time().build() {
                Ok(runtime) => runtime,
                Err(e) => return tracing::warn!("sftp runtime did not start: {e}"),
            };
            if handle_tx.send(runtime.handle().clone()).is_ok() {
                // Parks here, driving I/O and timers for the callers' `block_on`.
                let _ = runtime.block_on(stop_rx);
            }
            // Never wait for a hanging name lookup on the blocking pool; whoever drops the last
            // session joins this thread.
            runtime.shutdown_background();
        })?;
        let handle = handle_rx.recv().map_err(|_| io::Error::other("the SFTP runtime did not start"))?;
        Ok(Self { handle, stop: Some(stop), thread: Some(thread) })
    }

    /// Runs `fut` on the calling thread; `TimedOut` after `limit`.
    pub(super) fn run<F: Future>(&self, limit: Duration, fut: F) -> Result<F::Output, Stop> {
        self.handle.block_on(async move { tokio::time::timeout(limit, fut).await.map_err(|_| Stop::TimedOut) })
    }

    /// Like `run`, and gives up with `Cancelled` soon after `cancel` is set. Dropping `fut` early
    /// leaves remote handles open, so listings and transfers check the token between calls instead.
    pub(super) fn run_cancellable<F: Future>(&self, limit: Duration, cancel: &CancelToken, fut: F) -> Result<F::Output, Stop> {
        self.handle.block_on(async move {
            let mut fut = pin!(fut);
            let mut deadline = pin!(tokio::time::sleep(limit));
            let mut tick = tokio::time::interval(CANCEL_POLL);
            poll_fn(|cx| {
                if let Poll::Ready(out) = fut.as_mut().poll(cx) {
                    return Poll::Ready(Ok(out));
                }
                if deadline.as_mut().poll(cx).is_ready() {
                    return Poll::Ready(Err(Stop::TimedOut));
                }
                while tick.poll_tick(cx).is_ready() {
                    if cancel.is_cancelled() {
                        return Poll::Ready(Err(Stop::Cancelled));
                    }
                }
                Poll::Pending
            })
            .await
        })
    }

    #[cfg(test)]
    pub(super) fn handle(&self) -> &Handle {
        &self.handle
    }
}

impl Drop for Runtime {
    fn drop(&mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        // Never join from the runtime thread itself (a task dropping the last session).
        if let Some(thread) = self.thread.take().filter(|t| t.thread().id() != thread::current().id()) {
            let _ = thread.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timeout_and_cancel_end_a_pending_call() {
        let runtime = acquire().unwrap();
        assert_eq!(runtime.run(Duration::from_millis(20), std::future::pending::<()>()), Err(Stop::TimedOut));
        let cancel = CancelToken::new();
        let canceller = cancel.clone();
        let started = std::time::Instant::now();
        thread::spawn(move || {
            thread::sleep(Duration::from_millis(30));
            canceller.cancel();
        });
        let result = runtime.run_cancellable(Duration::from_secs(30), &cancel, std::future::pending::<()>());
        assert_eq!(result, Err(Stop::Cancelled));
        assert!(started.elapsed() < Duration::from_secs(5));
        assert_eq!(
            runtime.run(Duration::from_secs(1), async {
                tokio::time::sleep(Duration::from_millis(1)).await;
                7
            }),
            Ok(7)
        );
    }

    #[test]
    fn acquire_reuses_the_live_runtime_and_dropping_a_runtime_joins_its_thread() {
        let first = acquire().unwrap();
        assert!(Arc::ptr_eq(&first, &acquire().unwrap()));
        let own = Runtime::start().unwrap();
        assert_eq!(own.run(Duration::from_secs(1), async { 1 }), Ok(1));
        // Drop joins the thread, so this returns only once the runtime has stopped.
        drop(own);
    }
}
