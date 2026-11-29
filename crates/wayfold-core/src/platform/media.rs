//! Video and music in the preview (T-249) through AVFoundation and AVKit: the file opens as an
//! `AVURLAsset` on a worker (AVFoundation reads it lazily, never into memory here) and plays in
//! Apple's own `AVPlayerView`, with its standard controls. Nothing plays until the user presses Play.
//!
//! Ownership: both types hold one `Retained` (+1) reference and release it on drop. Dropping the
//! view stops playback at once and lets the player and its asset go.

use crate::preview::MediaKind;
use objc2::MainThreadMarker;
use objc2::rc::Retained;
use objc2_av_foundation::{AVMetadataCommonKeyArtwork, AVPlayer, AVPlayerItem, AVURLAsset};
use objc2_av_kit::{AVPlayerView, AVPlayerViewControlsStyle};
use objc2_core_foundation::{CFData, CFRetained};
use objc2_core_graphics::CGColor;
use objc2_foundation::NSURL;
use std::ffi::c_void;
use std::path::Path;
use std::ptr::NonNull;

/// A media file AVFoundation can play.
pub struct MediaAsset(Retained<AVURLAsset>);

// SAFETY: Apple documents AVAsset as immutable and safe to use from any thread (Swift marks it
// Sendable). Opened on a worker, then handed whole to the main thread. If the open is cancelled,
// the asset is dropped on the worker instead, which is fine for the same reason.
unsafe impl Send for MediaAsset {}

impl MediaAsset {
    /// Opens `path`. Blocking (reads the file's header and tracks); call on a worker.
    pub fn open(path: &Path) -> Result<Self, String> {
        let url = NSURL::from_file_path(path).ok_or("Invalid media path")?;
        // SAFETY: `url` is a valid file URL; no options. A missing or broken file gives an asset
        // that is not playable.
        let asset = unsafe { AVURLAsset::URLAssetWithURL_options(&url, None) };
        // SAFETY: a plain property read; it loads synchronously, which is why this runs on a worker.
        if !unsafe { asset.isPlayable() } {
            return Err("Can't play this file".into());
        }
        Ok(Self(asset))
    }

    /// The image file embedded as cover art (ID3 `APIC`, MP4 `covr`, …), as AVFoundation's common
    /// artwork key exposes it; `None` when it is larger than `max_bytes`. Handed over as AVFoundation's
    /// own buffer, without a copy. Blocking (reads the metadata); call on a worker.
    pub fn artwork(&self, max_bytes: usize) -> Option<CFRetained<CFData>> {
        // SAFETY: plain reads of an immutable asset and its metadata items; the key constant is
        // immutable and always initialized.
        let data = unsafe {
            let artwork_key = AVMetadataCommonKeyArtwork?;
            let items = self.0.commonMetadata();
            let item = items.iter().find(|item| item.commonKey().is_some_and(|key| &*key == artwork_key))?;
            item.dataValue()?
        };
        if data.length() > max_bytes {
            return None;
        }
        let raw = NonNull::new(Retained::into_raw(data).cast::<CFData>())?;
        // SAFETY: NSData is toll-free bridged to CFData, and `into_raw` hands over our +1 reference.
        Some(unsafe { CFRetained::from_raw(raw) })
    }
}

/// AVKit's player view with a paused player for one asset.
pub struct MediaPlayerView(Retained<AVPlayerView>);

impl MediaPlayerView {
    /// A view that plays `asset` once the user presses Play. `None` off the main thread: AppKit views
    /// and players exist on the main thread only (tests run on other threads).
    /// Music hides AVKit's grey placeholder under an opaque layer in the theme background `rgb`
    /// (0–1 sRGB): the preview draws the cover itself.
    pub fn new(asset: MediaAsset, kind: MediaKind, rgb: [f64; 3]) -> Option<Self> {
        let mtm = MainThreadMarker::new()?;
        // SAFETY: `mtm` proves the main thread; the item and player are made from a live asset, and
        // the view is set up by plain property writes. A new player is paused (rate 0).
        let view = unsafe {
            let item = AVPlayerItem::playerItemWithAsset(&asset.0, mtm);
            let player = AVPlayer::playerWithPlayerItem(Some(&item), mtm);
            let view = AVPlayerView::new(mtm);
            // Music has no picture under floating controls, so its controls stay in view: Inline
            // is the one style with a scrub bar that sits in a short strip.
            view.setControlsStyle(match kind {
                MediaKind::Video => AVPlayerViewControlsStyle::Floating,
                MediaKind::Audio => AVPlayerViewControlsStyle::Inline,
                MediaKind::Model => unreachable!("models use ModelView"),
            });
            if kind == MediaKind::Audio
                && let Some(overlay) = view.contentOverlayView()
            {
                overlay.setWantsLayer(true);
                if let Some(layer) = overlay.layer() {
                    layer.setBackgroundColor(Some(&CGColor::new_srgb(rgb[0], rgb[1], rgb[2], 1.)));
                }
            }
            view.setPlayer(Some(&player));
            view
        };
        Some(Self(view))
    }

    /// The `NSView` pointer, for a host that embeds it in a window (it retains the view itself).
    pub fn as_ns_view(&self) -> NonNull<c_void> {
        NonNull::from(&*self.0).cast()
    }
}

impl Drop for MediaPlayerView {
    /// Stops playback now: the host may keep the view alive a little longer (autorelease, detach).
    fn drop(&mut self) {
        // SAFETY: `self` exists only on the main thread (see `new`) and is not `Send`.
        unsafe {
            if let Some(player) = self.0.player() {
                player.pause();
            }
            self.0.setPlayer(None);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use objc2::rc::{Weak, autoreleasepool};

    /// A short mono 16-bit PCM WAV of silence.
    fn write_wav(path: &Path) {
        let (rate, samples) = (8000u32, 800u32);
        let data_len = samples * 2;
        let mut wav = Vec::new();
        wav.extend(b"RIFF");
        wav.extend((36 + data_len).to_le_bytes());
        wav.extend(b"WAVEfmt ");
        wav.extend(16u32.to_le_bytes());
        wav.extend(1u16.to_le_bytes()); // PCM
        wav.extend(1u16.to_le_bytes()); // mono
        wav.extend(rate.to_le_bytes());
        wav.extend((rate * 2).to_le_bytes());
        wav.extend(2u16.to_le_bytes());
        wav.extend(16u16.to_le_bytes());
        wav.extend(b"data");
        wav.extend(data_len.to_le_bytes());
        wav.resize(wav.len() + data_len as usize, 0);
        std::fs::write(path, wav).unwrap();
    }

    #[test]
    fn a_playable_file_opens() {
        let t = tempfile::tempdir().unwrap();
        let path = t.path().join("tone.wav");
        write_wav(&path);

        assert!(MediaAsset::open(&path).is_ok());
    }

    #[test]
    fn broken_and_missing_files_are_refused() {
        let t = tempfile::tempdir().unwrap();
        let broken = t.path().join("broken.mp4");
        std::fs::write(&broken, b"not really a movie").unwrap();

        assert_eq!(MediaAsset::open(&broken).err().as_deref(), Some("Can't play this file"));
        assert!(MediaAsset::open(&t.path().join("missing.mp3")).is_err());
    }

    /// An MP3 of silent frames whose ID3v2.3 tag embeds `cover` as its front cover (`APIC`).
    fn write_mp3_with_cover(path: &Path, cover: &[u8]) {
        let mut apic = vec![0u8]; // Latin-1 text
        apic.extend(b"image/png\0");
        apic.push(3); // front cover
        apic.push(0); // empty description
        apic.extend(cover);
        let mut frame = b"APIC".to_vec();
        frame.extend(u32::try_from(apic.len()).unwrap().to_be_bytes());
        frame.extend([0, 0]);
        frame.extend(apic);
        let size = u32::try_from(frame.len()).unwrap();
        let syncsafe = [21, 14, 7, 0].map(|shift| ((size >> shift) & 0x7f) as u8);
        let mut mp3 = b"ID3\x03\x00\x00".to_vec();
        mp3.extend(syncsafe);
        mp3.extend(frame);
        // MPEG-1 Layer III, 128 kbit/s, 44.1 kHz: 417 bytes per frame; zero side info is silence.
        for _ in 0..40 {
            mp3.extend([0xff, 0xfb, 0x90, 0x64]);
            mp3.resize(mp3.len() + 413, 0);
        }
        std::fs::write(path, mp3).unwrap();
    }

    fn png(width: u32, height: u32) -> Vec<u8> {
        let mut bytes = std::io::Cursor::new(Vec::new());
        image::RgbImage::new(width, height).write_to(&mut bytes, image::ImageFormat::Png).unwrap();
        bytes.into_inner()
    }

    #[test]
    fn embedded_cover_art_is_read() {
        let t = tempfile::tempdir().unwrap();
        let path = t.path().join("song.mp3");
        let cover = png(3, 2);
        write_mp3_with_cover(&path, &cover);

        let asset = MediaAsset::open(&path).unwrap();

        assert_eq!(asset.artwork(cover.len()).map(|data| data.to_vec()), Some(cover.clone()));
        assert!(asset.artwork(cover.len() - 1).is_none(), "larger than the cap counts as none");
    }

    #[test]
    fn the_embedded_cover_wins_over_a_cover_file_and_a_cover_file_stands_in() {
        let t = tempfile::tempdir().unwrap();
        let (song, plain) = (t.path().join("song.mp3"), t.path().join("plain.wav"));
        write_mp3_with_cover(&song, &png(4, 2));
        write_wav(&plain);
        std::fs::write(t.path().join("cover.png"), png(2, 4)).unwrap();
        let cover = |path: &Path| {
            let image = crate::preview::audio_cover(&MediaAsset::open(path).unwrap(), path, (100, 100)).unwrap();
            (image.width(), image.height())
        };

        assert_eq!(cover(&song), (4, 2), "the embedded cover");
        assert_eq!(cover(&plain), (2, 4), "the folder's cover file");
    }

    fn cover_size(song: &Path, fit_box: (u32, u32)) -> Option<(u32, u32)> {
        let image = crate::preview::audio_cover(&MediaAsset::open(song).unwrap(), song, fit_box)?;
        Some((image.width(), image.height()))
    }

    #[test]
    fn a_cover_file_that_does_not_decode_falls_back_to_the_next_then_to_none() {
        let t = tempfile::tempdir().unwrap();
        let song = t.path().join("song.wav");
        write_wav(&song);
        std::fs::write(t.path().join("song.png"), b"not a png").unwrap();
        std::fs::write(t.path().join("cover.png"), png(2, 4)).unwrap();

        assert_eq!(cover_size(&song, (100, 100)), Some((2, 4)), "the valid folder cover");
        std::fs::write(t.path().join("cover.png"), b"broken too").unwrap();
        assert_eq!(cover_size(&song, (100, 100)), None, "the placeholder");
    }

    #[test]
    fn a_cover_is_never_decoded_larger_than_its_own_cap() {
        let t = tempfile::tempdir().unwrap();
        let song = t.path().join("song.wav");
        write_wav(&song);
        std::fs::write(t.path().join("cover.png"), png(3000, 3)).unwrap();

        assert_eq!(cover_size(&song, (4096, 4096)), Some((2048, 2)));
    }

    #[test]
    fn a_file_without_cover_art_has_none() {
        let t = tempfile::tempdir().unwrap();
        let path = t.path().join("tone.wav");
        write_wav(&path);

        assert!(MediaAsset::open(&path).unwrap().artwork(usize::MAX).is_none());
    }

    #[test]
    fn dropping_an_asset_releases_it() {
        let t = tempfile::tempdir().unwrap();
        let path = t.path().join("tone.wav");
        write_wav(&path);
        // AVFoundation may autorelease internally; the pool drains those references before the check.
        // It mirrors the pool every pool job runs in (`pool.rs`), so `open` needs no pool of its own.
        let weak = autoreleasepool(|_| Weak::from_retained(&MediaAsset::open(&path).unwrap().0));

        assert!(weak.load().is_none(), "no reference to the asset is left");
    }
}
