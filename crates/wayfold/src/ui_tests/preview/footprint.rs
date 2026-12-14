//! T-247 measurement: the physical footprint (Activity Monitor's "Memory") while arrowing quickly
//! through large images with the side preview on, through the real Workspace. The headless atlas
//! uploads no pixels, so this measures decoding and the kept `RenderImage`s, not GPU textures.
//!
//! Run: `cargo test --release -p wayfold -- --ignored --nocapture footprint_while_arrowing`

use super::harness::{Env, open, settle};
use crate::app::actions::TogglePreview;
use crate::ui::preview::window::PREVIEW_MAX_W;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{TestAppContext, VisualTestContext, px, size};
use std::path::Path;
use std::time::{Duration, Instant};

/// A held arrow key repeats about this fast.
const STEP: Duration = Duration::from_millis(35);

fn footprint_mb() -> f64 {
    let mut info = std::mem::MaybeUninit::<libc::rusage_info_v2>::zeroed();
    // SAFETY: `info` is large enough for the V2 flavor the call is asked for.
    let rc = unsafe { libc::proc_pid_rusage(libc::getpid(), libc::RUSAGE_INFO_V2, info.as_mut_ptr().cast()) };
    assert_eq!(rc, 0, "proc_pid_rusage");
    // SAFETY: filled by the successful call above.
    unsafe { info.assume_init() }.ri_phys_footprint as f64 / 1048576.
}

fn sips(args: &[&str], from: &Path, to: &Path) -> bool {
    std::process::Command::new("/usr/bin/sips").args(args).arg(from).arg("--out").arg(to).output().is_ok_and(|o| o.status.success())
}

/// 30 photos around 4000 × 3000 in `dir` (JPEG, PNG and, when `sips` can write it, HEIC,
/// interleaved), each size a little different as real photos are; drawn small and scaled up by
/// `sips`, so making them costs this process nothing.
fn photos(dir: &Path, scratch: &Path) {
    let small = scratch.join("small.bmp");
    image::RgbImage::from_fn(400, 300, |x, y| {
        image::Rgb([(x / 2) as u8 ^ ((x * 7 + y * 13) % 97) as u8, (y * 3 / 4) as u8, ((x + y) / 3) as u8])
    })
    .save(&small)
    .unwrap();
    for i in 0..10u32 {
        let (png, jpeg, heic) = (dir.join(format!("{i:02}a.png")), dir.join(format!("{i:02}b.jpg")), dir.join(format!("{i:02}c.heic")));
        let (w, h) = ((3600 + 97 * i).to_string(), (2700 + 71 * i).to_string());
        assert!(
            sips(&["-s", "format", "png", "-z", &h, &w], &small, &png) && sips(&["-s", "format", "jpeg"], &png, &jpeg),
            "making the fixtures"
        );
        sips(&["-s", "format", "heic"], &png, &heic);
    }
}

/// Runs foreground work and draws a frame for `duration` of real time, sampling the footprint;
/// returns the highest sample.
fn run_for(cx: &mut VisualTestContext, duration: Duration) -> f64 {
    let (until, mut peak) = (Instant::now() + duration, 0f64);
    while Instant::now() < until {
        cx.run_until_parked();
        cx.update(|window, cx| window.render_frame(cx));
        peak = peak.max(footprint_mb());
        std::thread::sleep(Duration::from_millis(5));
    }
    peak
}

#[gpui_kit::test]
#[ignore = "measurement (T-247): run with --release -- --ignored --nocapture"]
fn footprint_while_arrowing_through_photos_in_the_preview(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let scratch = tempfile::tempdir().unwrap();
    photos(&env.work(), scratch.path());
    let (ws, cx) = open(cx, &env);
    // A large window and the widest side pane: decodes up to the decode cap, as in a big panel.
    cx.simulate_resize(size(px(2400.), px(1500.)));
    ws.update(cx, |w, _| w.prefs.preview_width = PREVIEW_MAX_W);
    cx.dispatch_action(TogglePreview);
    settle(&ws, cx);

    for round in 1..=3 {
        let base = footprint_mb();
        let mut peak = base;
        // Back to the first file, then down through all of them like a held arrow key.
        cx.simulate_keystrokes("home");
        for _ in 0..30 {
            cx.simulate_keystrokes("down");
            peak = peak.max(run_for(cx, STEP));
        }
        let done = footprint_mb();
        peak = peak.max(run_for(cx, Duration::from_secs(2)));
        let (kept, bytes) = ws.read_with(cx, |w, _| (w.preview.recent_len(), w.preview.recent_bytes()));
        println!(
            "UI round {round}: base {base:.0} MB, peak {peak:.0} MB, done {done:.0} MB, after 2 s {:.0} MB ({kept} images, {} MB kept, last decode box {:?})",
            footprint_mb(),
            bytes >> 20,
            ws.read_with(cx, |w, _| w.preview.requested_box())
        );
    }
}
