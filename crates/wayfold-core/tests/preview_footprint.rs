//! T-247 measurement: the process's physical footprint (Activity Monitor's "Memory" column, which
//! counts IOSurface/GPU memory and compressed pages, unlike RSS) while preview decodes step quickly
//! through large images and PDFs on the preview pool, the way arrowing through files does.
//!
//! Run: `cargo test --release -p wayfold-core --test preview_footprint -- --ignored --nocapture`
//! Compare with `MallocLargeCache=0` set (as the app bundle sets it): malloc then returns freed
//! large blocks at once instead of keeping them dirty (T-247).

use image::{Rgb, RgbImage};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};
use wayfold_core::platform::PdfDocument;
use wayfold_core::pool::{self, CancelToken};
use wayfold_core::preview;

/// Time between two "key presses": a held arrow key repeats about this fast.
const STEP: Duration = Duration::from_millis(35);
/// The decode box of a large floating panel on a Retina screen (`MAX_PREVIEW_PX` on both sides).
const FIT_BOX: (u32, u32) = (preview::MAX_PREVIEW_PX, preview::MAX_PREVIEW_PX);

fn footprint_mb() -> f64 {
    let mut info = std::mem::MaybeUninit::<libc::rusage_info_v2>::zeroed();
    // SAFETY: `info` is large enough for the V2 flavor the call is asked for.
    let rc = unsafe { libc::proc_pid_rusage(libc::getpid(), libc::RUSAGE_INFO_V2, info.as_mut_ptr().cast()) };
    assert_eq!(rc, 0, "proc_pid_rusage");
    // SAFETY: filled by the successful call above.
    unsafe { info.assume_init() }.ri_phys_footprint as f64 / 1048576.
}

/// Samples the footprint every 5 ms until dropped; `peak` is the highest sample.
struct Sampler {
    stop: Arc<AtomicBool>,
    peak: Arc<Mutex<f64>>,
    handle: Option<thread::JoinHandle<()>>,
}

impl Sampler {
    fn start() -> Self {
        let (stop, peak) = (Arc::new(AtomicBool::new(false)), Arc::new(Mutex::new(footprint_mb())));
        let handle = thread::spawn({
            let (stop, peak) = (stop.clone(), peak.clone());
            move || {
                while !stop.load(Ordering::Relaxed) {
                    let now = footprint_mb();
                    let mut p = peak.lock().unwrap();
                    *p = p.max(now);
                    drop(p);
                    thread::sleep(Duration::from_millis(5));
                }
            }
        });
        Self { stop, peak, handle: Some(handle) }
    }

    fn peak(&self) -> f64 {
        *self.peak.lock().unwrap()
    }
}

impl Drop for Sampler {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        self.handle.take().map(thread::JoinHandle::join);
    }
}

fn report(label: &str, base: f64, sampler: &Sampler) {
    let done = footprint_mb();
    thread::sleep(Duration::from_secs(2));
    println!("{label}: base {base:.0} MB, peak {:.0} MB, done {done:.0} MB, after 2 s {:.0} MB", sampler.peak(), footprint_mb());
}

fn sips(args: &[&str], from: &Path, to: &Path) -> bool {
    std::process::Command::new("/usr/bin/sips").args(args).arg(from).arg("--out").arg(to).output().is_ok_and(|o| o.status.success())
}

/// 30 photos around 4000 × 3000 (10 JPEG, 10 PNG, 10 HEIC when `sips` can write it), each size a
/// little different as real photos are, interleaved like a mixed folder. A small picture is drawn
/// here and scaled up by `sips`, so making the fixtures costs this process nothing.
fn images(dir: &Path) -> Vec<PathBuf> {
    let small = dir.join("small.png");
    RgbImage::from_fn(400, 300, |x, y| {
        let t = ((x * 7 + y * 13) % 97) as u8;
        Rgb([(x / 2) as u8 ^ t, (y * 3 / 4) as u8, ((x + y) / 3) as u8 ^ (t / 2)])
    })
    .save(&small)
    .unwrap();
    let mut files = Vec::new();
    for i in 0..10u32 {
        let (png, jpeg, heic) = (dir.join(format!("{i:02}.png")), dir.join(format!("{i:02}.jpg")), dir.join(format!("{i:02}.heic")));
        let (w, h) = ((3600 + 97 * i).to_string(), (2700 + 71 * i).to_string());
        assert!(sips(&["-z", &h, &w], &small, &png) && sips(&["-s", "format", "jpeg"], &png, &jpeg), "making the fixtures");
        files.extend([jpeg, png]);
        if sips(&["-s", "format", "heic"], &files[files.len() - 1], &heic) {
            files.push(heic);
        }
    }
    files
}

/// A PDF of `pages` pages, each showing the JPEG at `jpeg` full-page (DCTDecode, as scans are).
fn pdf_of_jpeg(path: &Path, jpeg: &Path, pages: usize) {
    let data = std::fs::read(jpeg).unwrap();
    let mut objects: Vec<Vec<u8>> = Vec::new();
    let kids: Vec<String> = (0..pages).map(|i| format!("{} 0 R", 3 + i * 3)).collect();
    objects.push(b"<< /Type /Catalog /Pages 2 0 R >>".to_vec());
    objects.push(format!("<< /Type /Pages /Kids [{}] /Count {pages} >>", kids.join(" ")).into_bytes());
    for i in 0..pages {
        let (content, image) = (4 + i * 3, 5 + i * 3);
        objects.push(
            format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 800 600] /Resources << /XObject << /Im {image} 0 R >> >> /Contents {content} 0 R >>")
                .into_bytes(),
        );
        let draw = b"q 800 0 0 600 0 0 cm /Im Do Q";
        objects.push([format!("<< /Length {} >>\nstream\n", draw.len()).as_bytes(), draw, b"\nendstream"].concat());
        objects.push(
            [
                format!("<< /Type /XObject /Subtype /Image /Width 4000 /Height 3000 /ColorSpace /DeviceRGB /BitsPerComponent 8 /Filter /DCTDecode /Length {} >>\nstream\n", data.len())
                    .as_bytes(),
                &data,
                b"\nendstream",
            ]
            .concat(),
        );
    }
    let mut pdf = b"%PDF-1.4\n".to_vec();
    let mut offsets = Vec::new();
    for (i, object) in objects.iter().enumerate() {
        offsets.push(pdf.len());
        pdf.extend(format!("{} 0 obj\n", i + 1).bytes());
        pdf.extend(object);
        pdf.extend(b"\nendobj\n");
    }
    let xref = pdf.len();
    pdf.extend(format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).bytes());
    for offset in offsets {
        pdf.extend(format!("{offset:010} 00000 n \n").bytes());
    }
    pdf.extend(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", objects.len() + 1).bytes());
    std::fs::write(path, pdf).unwrap();
}

/// Steps through `files` like a held arrow key: every `STEP` the previous job is cancelled (skipped
/// if it has not started) and a new decode is queued on the preview pool; waits for all to end.
fn arrow_through(files: &[PathBuf], thumb_dir: &Path) {
    let (tx, rx) = std::sync::mpsc::channel();
    let mut previous: Option<CancelToken> = None;
    for file in files {
        if let Some(cancel) = previous.take() {
            cancel.cancel();
        }
        let cancel = CancelToken::new();
        previous = Some(cancel.clone());
        let (file, thumb_dir, tx) = (file.clone(), thumb_dir.to_path_buf(), tx.clone());
        pool::preview().execute(move || {
            // The result is dropped here: the UI keeps only a few, which this measures apart.
            let decoded = matches!(
                preview::load(&file, &thumb_dir, FIT_BOX, &cancel),
                preview::Preview::Image { .. } | preview::Preview::Thumbnail(_)
            );
            let _ = tx.send(decoded);
        });
        thread::sleep(STEP);
    }
    drop(tx);
    let decoded = rx.iter().filter(|decoded| *decoded).count();
    println!("  {decoded} of {} decoded (the rest were skipped as stale)", files.len());
}

#[test]
#[ignore = "measurement (T-247): run with --release -- --ignored --nocapture"]
fn footprint_while_arrowing_through_images_and_pdfs() {
    let t = tempfile::tempdir().unwrap();
    // `FOOTPRINT_EXT=heic` measures one format alone (each run is a fresh process).
    let only = std::env::var("FOOTPRINT_EXT").ok();
    let files: Vec<_> =
        images(t.path()).into_iter().filter(|f| only.as_deref().is_none_or(|ext| f.extension().is_some_and(|e| e == ext))).collect();
    let thumbs = t.path().join("thumbs");
    let mut pdfs = Vec::new();
    for i in 0..4 {
        let pdf = t.path().join(format!("scan-{i}.pdf"));
        pdf_of_jpeg(&pdf, &t.path().join("00.jpg"), 12);
        pdfs.push(pdf);
    }

    for round in 1..=3 {
        let base = footprint_mb();
        let sampler = Sampler::start();
        arrow_through(&files, &thumbs);
        report(&format!("images round {round} ({} files)", files.len()), base, &sampler);
    }
    let started = Instant::now();
    for file in &files {
        preview::load(file, &thumbs, FIT_BOX, &CancelToken::new());
    }
    println!("{} decodes back to back on one thread: {} ms", files.len(), started.elapsed().as_millis());

    // Freed large blocks alone, without ImageIO: what stays counted after 32 buffers of 6 MB are freed.
    let base = footprint_mb();
    let buffers: Vec<Vec<u8>> = (0..32).map(|i| vec![1u8; (6 << 20) + i * 4096]).collect();
    let filled = footprint_mb();
    drop(buffers);
    println!("32 buffers of 6 MB: base {base:.0} MB, filled {filled:.0} MB, freed {:.0} MB", footprint_mb());

    if std::env::var_os("FOOTPRINT_PAUSE").is_some() {
        println!("pid {} paused for 60 s (inspect with footprint, heap, vmmap)", std::process::id());
        thread::sleep(Duration::from_secs(60));
    }

    let base = footprint_mb();
    let sampler = Sampler::start();
    for pdf in pdfs.iter().cycle().take(pdfs.len() * 5) {
        // Opened on the pool and dropped here, as the panel's reader does.
        let (pdf, (tx, rx)) = (pdf.clone(), std::sync::mpsc::channel());
        pool::preview().execute(move || tx.send(PdfDocument::open(&pdf)).unwrap());
        drop(rx.recv().unwrap().unwrap());
    }
    report(&format!("PDF opens ({} × 5, 12 pages each)", pdfs.len()), base, &sampler);

    let base = footprint_mb();
    let sampler = Sampler::start();
    let started = Instant::now();
    arrow_through(&pdfs, &thumbs);
    report(&format!("PDF Quick Look thumbnails ({} files, {:.1} s)", pdfs.len(), started.elapsed().as_secs_f64()), base, &sampler);
}
