//! A user's own window background (T-538): the chosen image is decoded by ImageIO, cropped to fill the size of the
//! built-in artwork and saved as a JPEG in the app's data folder, so the original may move or go, HEIC needs no
//! decoder at draw time and a frame never decodes a 20 MB file.

use crate::platform::{TOO_LARGE, decode_image_covering};
use image::codecs::jpeg::JpegEncoder;
use image::imageops::{self, FilterType};
use image::{ExtendedColorType, RgbaImage};
use std::fs;
use std::path::{Path, PathBuf};

/// The size of the built-in artwork, and of every saved background; smaller images look soft on Retina.
pub const SHARP_SIZE: (u32, u32) = (2400, 1500);
pub const MAX_BYTES: u64 = 20 * 1024 * 1024;
pub const EXTENSIONS: [&str; 4] = ["jpg", "jpeg", "png", "heic"];
const JPEG_QUALITY: u8 = 90;
const PREFIX: &str = "custom-";

pub struct ImportedBackground {
    pub path: PathBuf,
    /// The original's size as shown (after EXIF orientation).
    pub width: usize,
    pub height: usize,
}

impl ImportedBackground {
    /// Whether the original is too small to cover `SHARP_SIZE` without enlarging.
    pub fn is_small(&self) -> bool {
        self.width < SHARP_SIZE.0 as usize || self.height < SHARP_SIZE.1 as usize
    }
}

/// Saves `source` scaled to cover `SHARP_SIZE` and centre-cropped to it as `custom-<ticket>.jpg` in `dir`. Tickets
/// grow with each pick: a new name each time (GPUI caches images by path), and [`remove_backgrounds`] can tell older
/// copies from newer ones. Blocking; call on a worker.
pub fn import_background(source: &Path, dir: &Path, ticket: u64) -> Result<ImportedBackground, String> {
    let known = source.extension().and_then(|e| e.to_str()).is_some_and(|e| EXTENSIONS.contains(&e.to_ascii_lowercase().as_str()));
    if !known {
        return Err("Choose a JPEG, PNG or HEIC image.".into());
    }
    let bytes = fs::metadata(source).map_err(|e| format!("Could not read the image: {e}"))?.len();
    if bytes > MAX_BYTES {
        return Err(format!("This image is {} MB; the limit is 20 MB.", bytes.div_ceil(1024 * 1024)));
    }
    let decoded = decode_image_covering(source, SHARP_SIZE).map_err(|e| {
        if e.starts_with(TOO_LARGE) { "This image is too large." } else { "This file could not be read as an image." }.to_string()
    })?;
    let filled = cover_crop(&decoded.pixels, SHARP_SIZE);
    // shortcut: transparency is dropped (JPEG), not blended onto the theme; fine for photos and artwork.
    let rgb: Vec<u8> = filled.pixels().flat_map(|p| [p[2], p[1], p[0]]).collect();
    let mut jpeg = Vec::new();
    JpegEncoder::new_with_quality(&mut jpeg, JPEG_QUALITY)
        .encode(&rgb, filled.width(), filled.height(), ExtendedColorType::Rgb8)
        .map_err(|e| format!("Could not convert the image: {e}"))?;
    fs::create_dir_all(dir).map_err(|e| format!("Could not save the image: {e}"))?;
    let path = dir.join(format!("{PREFIX}{ticket}.jpg"));
    fs::write(&path, jpeg).map_err(|e| format!("Could not save the image: {e}"))?;
    Ok(ImportedBackground { path, width: decoded.width, height: decoded.height })
}

/// `pixels` scaled to cover `size` and centre-cropped to exactly that size (enlarged when smaller).
fn cover_crop(pixels: &RgbaImage, (width, height): (u32, u32)) -> RgbaImage {
    let (from_w, from_h) = pixels.dimensions();
    let scale = (f64::from(width) / f64::from(from_w)).max(f64::from(height) / f64::from(from_h));
    let crop = |side: u32, from: u32| ((f64::from(side) / scale).round() as u32).clamp(1, from);
    let (crop_w, crop_h) = (crop(width, from_w), crop(height, from_h));
    let cropped = imageops::crop_imm(pixels, (from_w - crop_w) / 2, (from_h - crop_h) / 2, crop_w, crop_h).to_image();
    if cropped.dimensions() == (width, height) { cropped } else { imageops::resize(&cropped, width, height, FilterType::CatmullRom) }
}

/// Deletes the saved backgrounds in `dir` from tickets before `ticket` (and unknown files); newer ones stay, so a
/// late clean-up never takes the copy a newer pick saved.
pub fn remove_backgrounds(dir: &Path, ticket: u64) {
    let Ok(entries) = fs::read_dir(dir) else { return };
    for path in entries.flatten().map(|e| e.path()) {
        let saved = path.file_stem().and_then(|s| s.to_str()?.strip_prefix(PREFIX)?.parse::<u64>().ok());
        if saved.is_none_or(|saved| saved < ticket) {
            let _ = fs::remove_file(path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgba;

    /// A `width` × `height` PNG, red in the middle third (of its longer side) and blue around it.
    fn banded_png(path: &Path, width: u32, height: u32) {
        let wide = width >= height;
        RgbaImage::from_fn(width, height, |x, y| {
            let (at, of) = if wide { (x, width) } else { (y, height) };
            if (of / 3..of * 2 / 3).contains(&at) { Rgba([255, 0, 0, 255]) } else { Rgba([0, 0, 255, 255]) }
        })
        .save(path)
        .unwrap();
    }

    fn saved_size_and_centre(path: &Path) -> ((u32, u32), [u8; 3]) {
        let saved = image::open(path).unwrap().to_rgb8();
        let centre = saved.get_pixel(saved.width() / 2, saved.height() / 2).0;
        (saved.dimensions(), centre)
    }

    #[test]
    fn every_image_is_cropped_to_fill_exactly_the_artwork_size_from_its_centre() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("backgrounds");
        for (name, width, height) in [("portrait.png", 3000, 4000), ("panorama.PNG", 9000, 1600), ("small.png", 1200, 600)] {
            let source = tmp.path().join(name);
            banded_png(&source, width, height);
            let imported = import_background(&source, &dir, 1).unwrap();
            assert_eq!((imported.width, imported.height), (width as usize, height as usize), "{name}: the original's size");
            let (size, [r, _, b]) = saved_size_and_centre(&imported.path);
            assert_eq!(size, SHARP_SIZE, "{name}: never larger or smaller than the artwork");
            assert!(r > 200 && b < 60, "{name}: the centre is kept");
        }
    }

    #[test]
    fn only_images_too_small_to_cover_the_artwork_size_are_small() {
        let small = |width, height| ImportedBackground { path: PathBuf::new(), width, height }.is_small();
        assert!(!small(3000, 4000), "a portrait covers by cropping");
        assert!(!small(2400, 1500));
        assert!(small(9000, 1400), "too short to cover");
        assert!(small(2300, 5000), "too narrow to cover");
    }

    #[test]
    fn clean_up_removes_only_copies_from_older_tickets() {
        let tmp = tempfile::tempdir().unwrap();
        for name in ["custom-5.jpg", "custom-7.jpg", "custom-9.jpg", "stray.jpg"] {
            fs::write(tmp.path().join(name), "x").unwrap();
        }
        remove_backgrounds(tmp.path(), 7);
        let mut left: Vec<_> = fs::read_dir(tmp.path()).unwrap().flatten().map(|e| e.file_name().into_string().unwrap()).collect();
        left.sort();
        assert_eq!(left, ["custom-7.jpg", "custom-9.jpg"], "a newer pick's copy survives a late clean-up");
    }

    #[test]
    fn unusable_files_are_refused_and_nothing_is_saved() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("backgrounds");
        let text = tmp.path().join("notes.txt");
        let fake = tmp.path().join("fake.jpg");
        let huge = tmp.path().join("huge.png");
        let bomb = tmp.path().join("bomb.png");
        fs::write(&text, "hello").unwrap();
        fs::write(&fake, "not a picture").unwrap();
        fs::File::create(&huge).unwrap().set_len(MAX_BYTES + 1).unwrap();
        fs::write(&bomb, crate::platform::png_header(20_000, 20_000)).unwrap();

        assert_eq!(import_background(&text, &dir, 1).err().as_deref(), Some("Choose a JPEG, PNG or HEIC image."));
        assert_eq!(import_background(&fake, &dir, 1).err().as_deref(), Some("This file could not be read as an image."));
        assert_eq!(import_background(&huge, &dir, 1).err().as_deref(), Some("This image is 21 MB; the limit is 20 MB."));
        assert_eq!(import_background(&bomb, &dir, 1).err().as_deref(), Some("This image is too large."), "over the pixel limit");
        assert!(!dir.exists());
    }
}
