//! Quick Look through `qlmanage`: the panel and thumbnails. No child process is left behind: a
//! new panel replaces the old one, and a thumbnail stops when its preview is no longer wanted.
//! Row thumbnails of documents come from QLThumbnailGenerator in-process instead (TH-27).

use super::image_io::to_bgra;
use crate::pool::CancelToken;
use block2::RcBlock;
use image::RgbaImage;
use objc2::AllocAnyThread as _;
use objc2_core_foundation::CGSize;
use objc2_foundation::{NSError, NSURL};
use objc2_quick_look_thumbnailing::{
    QLThumbnailGenerationRequest, QLThumbnailGenerationRequestRepresentationTypes, QLThumbnailGenerator, QLThumbnailRepresentation,
};
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::mpsc::{Receiver, RecvTimeoutError, sync_channel};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

/// A thumbnail that takes longer is given up (a stalled file or a hanging generator).
const THUMBNAIL_PATIENCE: Duration = Duration::from_secs(20);
const WAIT_SLICE: Duration = Duration::from_millis(50);

/// The open Quick Look panel: one at a time, like Finder.
static PANEL: Mutex<Option<Child>> = Mutex::new(None);

/// Native Quick Look panel for formats without an in-app preview (P02 fallback); closes the panel
/// opened before.
pub fn quick_look(path: &Path) -> io::Result<()> {
    let child = Command::new("/usr/bin/qlmanage").arg("-p").arg("--").arg(path).stdout(Stdio::null()).stderr(Stdio::null()).spawn()?;
    replace_child(&PANEL, child);
    Ok(())
}

/// Puts `child` into `slot`; the one there before is stopped and reaped, so neither a second
/// panel nor a zombie process stays.
fn replace_child(slot: &Mutex<Option<Child>>, child: Child) {
    let old = slot.lock().unwrap_or_else(PoisonError::into_inner).replace(child);
    if let Some(old) = old {
        stop_in_background(old);
    }
}

/// Closes the open Quick Look panel at quit. Not waited for: a panel stuck in the kernel must not
/// hold up the quit, and once this process is gone, launchd reaps it.
pub fn close_quick_look() {
    if let Some(mut panel) = PANEL.lock().unwrap_or_else(PoisonError::into_inner).take() {
        let _ = panel.kill();
    }
}

/// Kills `child` and reaps it on its own thread: the caller is the UI, and `wait` blocks for as long
/// as the process is stuck in the kernel. The signal itself never blocks.
fn stop_in_background(mut child: Child) {
    let _ = child.kill();
    let spawned = std::thread::Builder::new().name("wf-ql-reap".into()).spawn(move || {
        let _ = child.wait();
    });
    if let Err(e) = spawned {
        tracing::warn!("reaping the old Quick Look panel could not start: {e}");
    }
}

/// Render a Quick Look thumbnail PNG (used for PDF first page and other documents).
/// Blocking; call on a worker. Returns the PNG path inside `out_dir`. `qlmanage` is stopped when
/// `cancel` is set or after `THUMBNAIL_PATIENCE`.
pub fn quick_look_thumbnail(path: &Path, size: u32, out_dir: &Path, cancel: &CancelToken) -> io::Result<PathBuf> {
    std::fs::create_dir_all(out_dir)?;
    let child = Command::new("/usr/bin/qlmanage")
        .args(["-t", "-s", &size.to_string(), "-o"])
        .arg(out_dir)
        .arg(path)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    let Some(status) = wait_or_kill(child, cancel, THUMBNAIL_PATIENCE)? else {
        return Err(io::Error::other("Quick Look thumbnail stopped"));
    };
    let name = format!("{}.png", path.file_name().unwrap_or_default().to_string_lossy());
    let png = out_dir.join(name);
    if status.success() && png.exists() { Ok(png) } else { Err(io::Error::other("no Quick Look thumbnail available")) }
}

/// Quick Look's thumbnail of a document (a PDF's first page, a Keynote cover) fitted into `max_px` × `max_px`, in the
/// BGRA `decode_image` gives. Blocking; call on a worker. Only a real thumbnail counts, never the generic file icon.
/// Given up when `cancel` is set or after `THUMBNAIL_PATIENCE`.
pub fn document_thumbnail(path: &Path, max_px: u32, cancel: &CancelToken) -> Result<RgbaImage, String> {
    let url = NSURL::from_file_path(path).ok_or("Invalid path")?;
    let side = f64::from(max_px);
    // SAFETY: a fresh request for a file URL with a positive size.
    let request = unsafe {
        QLThumbnailGenerationRequest::initWithFileAtURL_size_scale_representationTypes(
            QLThumbnailGenerationRequest::alloc(),
            &url,
            CGSize::new(side, side),
            1.0,
            QLThumbnailGenerationRequestRepresentationTypes::Thumbnail,
        )
    };
    let (sender, receiver) = sync_channel(1);
    let handler = RcBlock::new(move |representation: *mut QLThumbnailRepresentation, _: *mut NSError| {
        // SAFETY: Quick Look passes a valid representation, or null when it made none.
        let pixels = match unsafe { representation.as_ref() } {
            Some(representation) => to_bgra(&*unsafe { representation.CGImage() }),
            None => Err("No thumbnail".to_string()),
        };
        let _ = sender.try_send(pixels);
    });
    // SAFETY: the shared generator is thread-safe; the handler is called once when the request is over.
    let generator = unsafe { QLThumbnailGenerator::sharedGenerator() };
    unsafe { generator.generateBestRepresentationForRequest_completionHandler(&request, &handler) };
    // SAFETY: `request` is the one handed to this generator above.
    wait_for_thumbnail(&receiver, cancel, THUMBNAIL_PATIENCE, || unsafe { generator.cancelRequest(&request) })
}

/// Waits for the generator's answer; calls `stop` and gives up when `cancel` is set or after `patience`.
fn wait_for_thumbnail<T>(
    receiver: &Receiver<Result<T, String>>,
    cancel: &CancelToken,
    patience: Duration,
    stop: impl FnOnce(),
) -> Result<T, String> {
    let deadline = Instant::now() + patience;
    loop {
        match receiver.recv_timeout(WAIT_SLICE) {
            Ok(pixels) => return pixels,
            Err(RecvTimeoutError::Disconnected) => return Err("No thumbnail".into()),
            Err(RecvTimeoutError::Timeout) if cancel.is_cancelled() || Instant::now() >= deadline => {
                stop();
                return Err("Thumbnail stopped".into());
            }
            Err(RecvTimeoutError::Timeout) => {}
        }
    }
}

/// Waits for `child`; kills and reaps it when `cancel` is set or after `patience` (then `None`).
pub(crate) fn wait_or_kill(mut child: Child, cancel: &CancelToken, patience: Duration) -> io::Result<Option<ExitStatus>> {
    let deadline = Instant::now() + patience;
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(Some(status));
        }
        if cancel.is_cancelled() || Instant::now() >= deadline {
            let _ = child.kill();
            child.wait()?;
            return Ok(None);
        }
        std::thread::sleep(WAIT_SLICE);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sleeper() -> Child {
        Command::new("/bin/sleep").arg("30").spawn().expect("spawn sleep")
    }

    /// `kill(pid, 0)` fails only once the process is gone and reaped (a zombie still answers).
    fn reaped(pid: u32) -> bool {
        // SAFETY: signal 0 only checks that the process exists.
        unsafe { libc::kill(pid as libc::pid_t, 0) != 0 }
    }

    #[test]
    fn a_new_panel_stops_and_reaps_the_one_before() {
        let slot = Mutex::new(None);
        let first = sleeper();
        let first_pid = first.id();
        replace_child(&slot, first);
        replace_child(&slot, sleeper());

        // Reaped on its own thread, not by the caller.
        let deadline = Instant::now() + Duration::from_secs(5);
        while !reaped(first_pid) {
            assert!(Instant::now() < deadline, "the first child is gone, not a zombie");
            std::thread::sleep(WAIT_SLICE);
        }
        let mut last = slot.lock().unwrap().take().unwrap();
        assert!(last.try_wait().unwrap().is_none(), "the new one runs");
        last.kill().unwrap();
        last.wait().unwrap();
    }

    #[test]
    fn a_cancelled_or_overdue_child_is_killed_and_reaped() {
        let cancel = CancelToken::new();
        cancel.cancel();
        let child = sleeper();
        let pid = child.id();
        let started = Instant::now();
        assert_eq!(wait_or_kill(child, &cancel, Duration::from_secs(30)).unwrap(), None);
        assert!(reaped(pid) && started.elapsed() < Duration::from_secs(5), "stopped at once by the cancel");

        let child = sleeper();
        let pid = child.id();
        let started = Instant::now();
        assert_eq!(wait_or_kill(child, &CancelToken::new(), Duration::from_millis(100)).unwrap(), None, "overdue");
        assert!(reaped(pid) && started.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn a_pdf_gets_its_page_as_thumbnail_fitted_into_the_box() {
        let t = tempfile::tempdir().unwrap();
        let path = t.path().join("page.pdf");
        crate::platform::pdf::tests::write_pdf(&path, 1);
        let pixels = document_thumbnail(&path, 96, &CancelToken::new()).expect("Quick Look draws a PDF");
        assert!(pixels.width() > 0 && pixels.width() <= 96 && pixels.height() <= 96, "{}×{}", pixels.width(), pixels.height());
    }

    #[test]
    fn a_broken_or_cancelled_document_gets_no_thumbnail() {
        let t = tempfile::tempdir().unwrap();
        let broken = t.path().join("broken.pdf");
        std::fs::write(&broken, b"%PDF-1.4\nnot really").unwrap();
        assert!(document_thumbnail(&broken, 96, &CancelToken::new()).is_err());

        let page = t.path().join("page.pdf");
        crate::platform::pdf::tests::write_pdf(&page, 1);
        let cancel = CancelToken::new();
        cancel.cancel();
        let started = Instant::now();
        // Done in one wait slice or stopped by the cancel, never the full patience.
        let _ = document_thumbnail(&page, 96, &cancel);
        assert!(started.elapsed() < Duration::from_secs(2));
    }

    #[test]
    fn a_thumbnail_that_never_answers_is_stopped_on_cancel_or_after_the_patience() {
        let (_sender, receiver) = sync_channel::<Result<(), String>>(1);
        let cancel = CancelToken::new();
        cancel.cancel();
        let mut stopped = false;
        assert!(wait_for_thumbnail(&receiver, &cancel, Duration::from_secs(30), || stopped = true).is_err());
        assert!(stopped, "a cancel stops the request");

        let mut stopped = false;
        let started = Instant::now();
        assert!(wait_for_thumbnail(&receiver, &CancelToken::new(), Duration::from_millis(120), || stopped = true).is_err());
        assert!(stopped && started.elapsed() >= Duration::from_millis(120), "the patience ran out first");

        let (sender, receiver) = sync_channel(1);
        sender.send(Ok(7)).unwrap();
        let mut stopped = false;
        assert_eq!(wait_for_thumbnail(&receiver, &cancel, Duration::ZERO, || stopped = true), Ok(7), "an answer wins");
        assert!(!stopped);
    }

    #[test]
    fn a_finished_child_reports_its_status() {
        let child = Command::new("/usr/bin/true").spawn().unwrap();
        assert!(wait_or_kill(child, &CancelToken::new(), Duration::from_secs(10)).unwrap().is_some_and(|s| s.success()));
    }
}
