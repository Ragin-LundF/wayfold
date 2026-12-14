//! Bounded blocking worker pools. Filesystem and network calls never run on the UI thread
//! or on GPUI's executor; a stalled network mount can only occupy the `remote` pool.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::thread;

type Job = Box<dyn FnOnce() + Send + 'static>;

/// Cooperative cancellation, checked between directory chunks and file chunks.
#[derive(Clone, Default, Debug)]
pub struct CancelToken(Arc<AtomicBool>);

impl CancelToken {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn cancel(&self) {
        self.0.store(true, Ordering::Relaxed);
    }
    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::Relaxed)
    }
}

pub struct Pool {
    tx: async_channel::Sender<Job>,
}

impl Pool {
    pub fn new(name: &str, threads: usize) -> Self {
        let (tx, rx) = async_channel::unbounded::<Job>();
        for i in 0..threads {
            let rx = rx.clone();
            thread::Builder::new()
                .name(format!("{name}-{i}"))
                .spawn(move || {
                    while let Ok(job) = rx.recv_blocking() {
                        // ImageIO, PDFKit and Foundation autorelease objects; a thread without a
                        // pool keeps them until it exits, and workers never exit (T-247).
                        objc2::rc::autoreleasepool(|_| job());
                    }
                })
                .expect("spawn worker thread");
        }
        Self { tx }
    }

    pub fn execute(&self, job: impl FnOnce() + Send + 'static) {
        // The receivers live as long as the process, so send only fails at shutdown.
        let _ = self.tx.send_blocking(Box::new(job));
    }

    /// Run `f` on the pool and await its result from async (GPUI foreground) code.
    pub fn run<T: Send + 'static, F: FnOnce() -> T + Send + 'static>(&self, f: F) -> impl Future<Output = Option<T>> + use<T, F> {
        let (tx, rx) = async_channel::bounded(1);
        self.execute(move || {
            let _ = tx.send_blocking(f());
        });
        async move { rx.recv().await.ok() }
    }
}

/// Local disks: listing, stat, copy.
pub fn local() -> &'static Pool {
    static P: OnceLock<Pool> = OnceLock::new();
    P.get_or_init(|| Pool::new("wp-fs", 6))
}

/// Network mounts: kernel calls may block for a long time and cannot be interrupted.
pub fn remote() -> &'static Pool {
    static P: OnceLock<Pool> = OnceLock::new();
    P.get_or_init(|| Pool::new("wp-net", 4))
}

/// CPU-bound decoding (preview, checksums, archive listing).
pub fn cpu() -> &'static Pool {
    static P: OnceLock<Pool> = OnceLock::new();
    P.get_or_init(|| Pool::new("wp-cpu", 4))
}

/// Preview decodes (ImageIO, Quick Look thumbnails) on local disks. A started decode cannot be
/// cancelled, so arrowing through large files fills only this pool, never listings and saves.
pub fn preview() -> &'static Pool {
    static P: OnceLock<Pool> = OnceLock::new();
    P.get_or_init(|| Pool::new("wp-preview", 2))
}

/// Thumbnails of the image and document rows in view (TH-09, TH-27): their own queue, so a folder of photos never makes the
/// preview pane's decode wait behind it.
pub fn thumbnails() -> &'static Pool {
    static P: OnceLock<Pool> = OnceLock::new();
    P.get_or_init(|| Pool::new("wp-thumbs", 2))
}

/// `git status` runs (NW-07): one may hold a thread up to its 10 s timeout, never a listing's.
pub fn git() -> &'static Pool {
    static P: OnceLock<Pool> = OnceLock::new();
    P.get_or_init(|| Pool::new("wp-git", 2))
}

/// Terminal foreground samples (agent poll). A sample may hang on a stalled share holding the
/// agent's cwd or executable; this pool keeps that from holding up `wp-net` listings.
pub fn proc() -> &'static Pool {
    static P: OnceLock<Pool> = OnceLock::new();
    P.get_or_init(|| Pool::new("wp-proc", 1))
}

/// Pick the pool for a path: network mounts get the isolated pool, so a stalled share never holds a
/// `local` worker. Lexical (memory only, safe on the UI thread): a path that reaches a share through
/// a symlink counts as local here; callers that know the resolved path pass that one.
pub fn for_path(path: &std::path::Path) -> &'static Pool {
    if crate::fs::is_network_path(path) { remote() } else { local() }
}

#[cfg(test)]
mod tests {
    use super::*;
    use objc2::rc::{Retained, Weak};
    use objc2::runtime::NSObject;
    use std::cell::RefCell;

    #[test]
    fn objects_a_job_autoreleases_are_released_when_the_job_ends() {
        thread_local! {
            static AUTORELEASED: RefCell<Option<Weak<NSObject>>> = const { RefCell::new(None) };
        }
        let pool = Pool::new("wp-test", 1);
        pool.execute(|| {
            let object = NSObject::new();
            AUTORELEASED.set(Some(Weak::from_retained(&object)));
            let _ = Retained::autorelease_ptr(object);
        });
        // The same single worker runs this after the first job has ended.
        let (tx, rx) = std::sync::mpsc::channel();
        pool.execute(move || tx.send(AUTORELEASED.with_borrow(|weak| weak.as_ref().unwrap().load().is_none())).unwrap());
        assert!(rx.recv().unwrap(), "the job's autoreleased object is gone");
    }

    #[test]
    fn virtual_paths_count_as_network_and_run_on_the_remote_pool() {
        let path = crate::fs::virtual_path("pool-test", std::path::Path::new("/home/a b"));
        assert!(crate::fs::is_network_path(&path));
        assert!(std::ptr::eq(for_path(&path), remote()));
    }
}
