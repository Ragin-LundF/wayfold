//! Image decoding through ImageIO (T-241): a thumbnail fitted into a display box (width × height)
//! and turned by its EXIF orientation. JPEG, HEIC and RAW decode at a reduced scale instead of in full,
//! and ImageIO reads most files lazily from its URL. Uncompressed TIFF is the exception: ImageIO maps
//! it whole (a 225 MP TIFF peaked at RSS = file size, 702 MB), so TIFF has a lower pixel cap.
//!
//! Ownership: the objc2 bindings wrap every Create/Copy result in `CFRetained` (+1, released on
//! drop), and return `None` for a null result.

use image::RgbaImage;
use objc2_core_foundation::{CFBoolean, CFData, CFDictionary, CFNumber, CFRetained, CFString, CFType, CFURL, CGPoint, CGRect, CGSize};
use objc2_core_graphics::{
    CGBitmapContextCreate, CGColorSpace, CGContext, CGImage, CGImageAlphaInfo, CGImageByteOrderInfo, kCGColorSpaceSRGB,
};
use objc2_image_io::{
    CGImageSource, kCGImagePropertyOrientation, kCGImagePropertyPixelHeight, kCGImagePropertyPixelWidth,
    kCGImageSourceCreateThumbnailFromImageAlways, kCGImageSourceCreateThumbnailWithTransform, kCGImageSourceShouldCacheImmediately,
    kCGImageSourceThumbnailMaxPixelSize,
};
use std::path::Path;

/// Larger images are refused: ImageIO scales them down streaming (a 120 MP PNG peaks near 150 MB),
/// but a decompression bomb would still keep a pool worker busy for minutes (about 1 s per 100 MP).
const MAX_IMAGE_PIXELS: usize = 250_000_000;
/// TIFF is read whole (see the module docs): 100 MP of 8-bit RGBA is about 400 MB.
const MAX_TIFF_PIXELS: usize = 100_000_000;
/// The start of the error for an image over the pixel cap.
pub const TOO_LARGE: &str = "Image too large to preview";

/// A decoded image: `width` × `height` is the file's size as shown (after EXIF orientation);
/// `pixels` is fitted into the requested box, in the straight-alpha BGRA GPUI's `RenderImage` draws.
pub struct DecodedImage {
    pub width: usize,
    pub height: usize,
    pub pixels: RgbaImage,
}

/// Decodes `path` fitted into `fit_box` (width × height in pixels, never enlarged). Blocking; call
/// on a worker.
pub fn decode_image(path: &Path, fit_box: (u32, u32)) -> Result<DecodedImage, String> {
    let url = CFURL::from_file_path(path).ok_or("Invalid image path")?;
    // SAFETY: `url` is a valid CFURL and no options are passed.
    let source = unsafe { CGImageSource::with_url(&url, None) }.ok_or("Unreadable image")?;
    decode_source(&source, fit_box)
}

/// Decodes `path` scaled to cover `cover_box` (both sides at least the box's, never enlarged), for a crop that fills it.
pub fn decode_image_covering(path: &Path, (box_w, box_h): (u32, u32)) -> Result<DecodedImage, String> {
    let url = CFURL::from_file_path(path).ok_or("Invalid image path")?;
    // SAFETY: `url` is a valid CFURL and no options are passed.
    let source = unsafe { CGImageSource::with_url(&url, None) }.ok_or("Unreadable image")?;
    // SAFETY: as in `decode_source`.
    let (width, height) = oriented_size(&source, unsafe { source.primary_image_index() }).ok_or("Unreadable image")?;
    let scale = (f64::from(box_w) / width as f64).max(f64::from(box_h) / height as f64);
    // The fitting box of the covering size: `fitted_longest_side` then picks that scale (capped at 1).
    let fit = |side: usize| (side as f64 * scale).ceil().min(f64::from(u32::MAX)) as u32;
    decode_source(&source, (fit(width), fit(height)))
}

/// Decodes the image file held in `data` (e.g. a song's embedded cover), like `decode_image`.
pub fn decode_image_data(data: &CFData, fit_box: (u32, u32)) -> Result<DecodedImage, String> {
    // SAFETY: `data` is a valid CFData and no options are passed.
    let source = unsafe { CGImageSource::with_data(data, None) }.ok_or("Unreadable image")?;
    decode_source(&source, fit_box)
}

fn decode_source(source: &CGImageSource, fit_box: (u32, u32)) -> Result<DecodedImage, String> {
    // SAFETY: `source` is a valid image source; the index is checked by the calls below (None).
    let index = unsafe { source.primary_image_index() };
    let (width, height) = oriented_size(source, index).ok_or("Unreadable image")?;
    // SAFETY: `source` is a valid image source.
    let is_tiff = unsafe { source.r#type() }.is_some_and(|uti| uti.to_string() == "public.tiff");
    if width.saturating_mul(height) > if is_tiff { MAX_TIFF_PIXELS } else { MAX_IMAGE_PIXELS } {
        return Err(format!("{TOO_LARGE} ({width}×{height})"));
    }
    let thumbnail = thumbnail(source, index, fitted_longest_side((width, height), fit_box)).ok_or("Unreadable image")?;
    Ok(DecodedImage { width, height, pixels: to_bgra(&thumbnail)? })
}

/// The longest side of `size` scaled to fit into `fit_box`, never enlarged: ImageIO only takes one
/// maximum side, so a wide image in a narrow, tall box is limited by the box's width.
fn fitted_longest_side((width, height): (usize, usize), (box_w, box_h): (u32, u32)) -> u32 {
    let scale = (f64::from(box_w) / width as f64).min(f64::from(box_h) / height as f64).min(1.);
    (width.max(height) as f64 * scale).round().max(1.) as u32
}

fn oriented_size(source: &CGImageSource, index: usize) -> Option<(usize, usize)> {
    // SAFETY: valid source; a missing image gives None.
    let properties = unsafe { source.properties_at_index(index, None) }?;
    // SAFETY: ImageIO's property dictionaries have CFString keys and CF object values.
    let properties: CFRetained<CFDictionary<CFString, CFType>> = unsafe { CFRetained::cast_unchecked(properties) };
    let number = |key: &CFString| properties.get(key)?.downcast::<CFNumber>().ok()?.as_i64();
    // SAFETY: ImageIO's key constants are immutable and always initialized.
    let (width, height, orientation) =
        unsafe { (number(kCGImagePropertyPixelWidth)?, number(kCGImagePropertyPixelHeight)?, number(kCGImagePropertyOrientation)) };
    let (width, height) = (usize::try_from(width).ok()?, usize::try_from(height).ok()?);
    // EXIF orientations 5 to 8 turn the image by 90 degrees.
    Some(if orientation.is_some_and(|o| (5..=8).contains(&o)) { (height, width) } else { (width, height) })
}

fn thumbnail(source: &CGImageSource, index: usize, max_px: u32) -> Option<CFRetained<CGImage>> {
    let yes: &CFType = CFBoolean::new(true);
    let max = CFNumber::new_i64(max_px.into());
    // SAFETY: ImageIO's key constants are immutable and always initialized.
    let keys = unsafe {
        [
            kCGImageSourceCreateThumbnailFromImageAlways,
            kCGImageSourceCreateThumbnailWithTransform,
            kCGImageSourceShouldCacheImmediately,
            kCGImageSourceThumbnailMaxPixelSize,
        ]
    };
    let options = CFDictionary::<CFString, CFType>::from_slices(&keys, &[yes, yes, yes, &max]);
    // SAFETY: valid source; the options hold the documented value types (booleans, a number).
    unsafe { source.thumbnail_at_index(index, Some(options.as_ref())) }
}

/// Draws `image` into a BGRA buffer (32-bit little-endian, premultiplied alpha first, sRGB) and
/// un-premultiplies it: GPUI's own loader hands straight alpha to the renderer.
pub(super) fn to_bgra(image: &CGImage) -> Result<RgbaImage, String> {
    let (width, height) = (CGImage::width(Some(image)), CGImage::height(Some(image)));
    let mut pixels = RgbaImage::new(u32::try_from(width).map_err(|e| e.to_string())?, u32::try_from(height).map_err(|e| e.to_string())?);
    // SAFETY: the sRGB name constant is immutable and always initialized.
    let space = CGColorSpace::with_name(Some(unsafe { kCGColorSpaceSRGB }));
    let info = CGImageByteOrderInfo::Order32Little.0 | CGImageAlphaInfo::PremultipliedFirst.0;
    // SAFETY: `pixels` holds `height` rows of `width * 4` zeroed (transparent) bytes and outlives the
    // context, which is dropped right after drawing; CG writes only inside that buffer.
    let context = unsafe { CGBitmapContextCreate(pixels.as_mut_ptr().cast(), width, height, 8, width * 4, space.as_deref(), info) }
        .ok_or("Image could not be drawn")?;
    CGContext::draw_image(Some(&context), CGRect::new(CGPoint::ZERO, CGSize::new(width as f64, height as f64)), Some(image));
    drop(context);
    for pixel in pixels.as_chunks_mut::<4>().0 {
        let alpha = u16::from(pixel[3]);
        if alpha != 0 && alpha != 255 {
            for channel in &mut pixel[..3] {
                *channel = ((u16::from(*channel) * 255 + alpha / 2) / alpha).min(255) as u8;
            }
        }
    }
    Ok(pixels)
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use image::codecs::jpeg::JpegEncoder;
    use image::{ImageEncoder as _, Rgb, RgbImage, Rgba};

    #[test]
    fn decodes_fitted_into_max_px_with_aspect_kept_in_bgra_and_never_enlarged() {
        let t = tempfile::tempdir().unwrap();
        let path = t.path().join("wide.png");
        RgbaImage::from_pixel(300, 100, Rgba([10, 20, 30, 255])).save(&path).unwrap();

        let decoded = decode_image(&path, (60, 60)).unwrap();
        assert_eq!((decoded.width, decoded.height), (300, 100), "the file's own size");
        assert_eq!(decoded.pixels.dimensions(), (60, 20), "fitted into 60 × 60, aspect kept");
        assert_eq!(decoded.pixels.get_pixel(30, 10).0, [30, 20, 10, 255], "BGRA for GPUI");

        assert_eq!(decode_image(&path, (1000, 1000)).unwrap().pixels.dimensions(), (300, 100), "never enlarged");
    }

    #[test]
    fn a_narrow_tall_box_limits_a_landscape_image_by_width_and_a_portrait_image_by_height() {
        let t = tempfile::tempdir().unwrap();
        let (landscape, portrait) = (t.path().join("landscape.png"), t.path().join("portrait.png"));
        RgbaImage::new(400, 300).save(&landscape).unwrap();
        RgbaImage::new(300, 400).save(&portrait).unwrap();

        assert_eq!(decode_image(&landscape, (100, 1000)).unwrap().pixels.dimensions(), (100, 75), "limited by the box width");
        assert_eq!(decode_image(&portrait, (1000, 100)).unwrap().pixels.dimensions(), (75, 100), "limited by the box height");
        assert_eq!(decode_image(&portrait, (100, 1000)).unwrap().pixels.dimensions(), (100, 133), "a portrait in a tall box: width");
        let phone = t.path().join("phone.jpg");
        oriented_jpeg(&phone);
        assert_eq!(decode_image(&phone, (100, 20)).unwrap().pixels.dimensions(), (10, 20), "fitted as shown, after EXIF turning");
    }

    #[test]
    fn semi_transparent_pixels_come_back_with_straight_alpha() {
        let t = tempfile::tempdir().unwrap();
        let path = t.path().join("glass.png");
        RgbaImage::from_pixel(4, 4, Rgba([200, 100, 50, 128])).save(&path).unwrap();

        let [b, g, r, a] = decode_image(&path, (4, 4)).unwrap().pixels.get_pixel(1, 1).0;
        assert_eq!(a, 128);
        // Premultiplied would be about half of each: 25, 50, 100.
        for (got, want) in [(b, 50), (g, 100), (r, 200)] {
            assert!(got.abs_diff(want) <= 2, "{got} is not {want} (BGRA {b} {g} {r} {a})");
        }
    }

    /// A JPEG 40 × 20, left half red, right half blue, with EXIF orientation 6 (turn 90° clockwise).
    fn oriented_jpeg(path: &Path) {
        let pixels = RgbImage::from_fn(40, 20, |x, _| if x < 20 { Rgb([255, 0, 0]) } else { Rgb([0, 0, 255]) });
        // TIFF header (big-endian), one IFD entry: Orientation (0x0112), SHORT, 1 value: 6.
        let exif = [b"MM\0\x2a\0\0\0\x08\0\x01".as_slice(), b"\x01\x12\0\x03\0\0\0\x01\0\x06\0\0", b"\0\0\0\0"].concat();
        let mut encoder = JpegEncoder::new_with_quality(std::fs::File::create(path).unwrap(), 95);
        encoder.set_exif_metadata(exif).unwrap();
        encoder.write_image(&pixels, 40, 20, image::ExtendedColorType::Rgb8).unwrap();
    }

    #[test]
    fn exif_orientation_turns_both_the_pixels_and_the_reported_size() {
        let t = tempfile::tempdir().unwrap();
        let path = t.path().join("phone.jpg");
        oriented_jpeg(&path);

        let decoded = decode_image(&path, (100, 100)).unwrap();
        assert_eq!((decoded.width, decoded.height), (20, 40), "portrait, as shown");
        assert_eq!(decoded.pixels.dimensions(), (20, 40));
        let [b, _, r, _] = decoded.pixels.get_pixel(10, 5).0;
        assert!(r > 200 && b < 60, "the left (red) half is on top now: BGRA {:?}", decoded.pixels.get_pixel(10, 5).0);
        let [b, _, r, _] = decoded.pixels.get_pixel(10, 35).0;
        assert!(b > 200 && r < 60, "the right (blue) half is at the bottom");
    }

    /// A PNG claiming `width` × `height`, as a decompression bomb would. ImageIO only reports the size
    /// when the pixel data is long enough to be plausible (deflate packs at most ~1000:1), so it is
    /// padded with zeros that are never decoded.
    pub(crate) fn png_header(width: u32, height: u32) -> Vec<u8> {
        let crc = |bytes: &[u8]| {
            let mut crc = !0u32;
            for byte in bytes {
                crc ^= u32::from(*byte);
                for _ in 0..8 {
                    crc = if crc & 1 == 1 { (crc >> 1) ^ 0xEDB8_8320 } else { crc >> 1 };
                }
            }
            !crc
        };
        let chunk = |kind: &[u8], data: &[u8]| {
            let body = [kind, data].concat();
            [&(data.len() as u32).to_be_bytes(), body.as_slice(), &crc(&body).to_be_bytes()].concat()
        };
        let ihdr = [&width.to_be_bytes()[..], &height.to_be_bytes(), &[8, 6, 0, 0, 0]].concat();
        [b"\x89PNG\r\n\x1a\n".as_slice(), &chunk(b"IHDR", &ihdr), &chunk(b"IDAT", &vec![0; 2 << 20]), &chunk(b"IEND", &[])].concat()
    }

    #[test]
    fn an_image_over_the_pixel_limit_is_refused_before_decoding() {
        let t = tempfile::tempdir().unwrap();
        let path = t.path().join("bomb.png");
        std::fs::write(&path, png_header(20_000, 20_000)).unwrap();
        assert_eq!(decode_image(&path, (100, 100)).err().as_deref(), Some("Image too large to preview (20000×20000)"));
    }

    /// An uncompressed 8-bit grey TIFF of `width` × `height`; the pixel data is a sparse zero tail.
    fn sparse_tiff(path: &Path, width: u32, height: u32) {
        let entry = |tag: u16, kind: u16, value: u32| {
            [&tag.to_le_bytes()[..], &kind.to_le_bytes(), &1u32.to_le_bytes(), &value.to_le_bytes()].concat()
        };
        let (short, long) = (3, 4);
        let entries = [
            entry(256, long, width),
            entry(257, long, height),
            entry(258, short, 8),
            entry(259, short, 1),
            entry(262, short, 1),
            entry(273, long, 256),
            entry(277, short, 1),
            entry(278, long, height),
            entry(279, long, width * height),
        ];
        let header = [b"II*\0\x08\0\0\0".as_slice(), &(entries.len() as u16).to_le_bytes(), &entries.concat(), &[0; 4]].concat();
        let file = std::fs::File::create(path).unwrap();
        std::io::Write::write_all(&mut &file, &header).unwrap();
        file.set_len(256 + u64::from(width) * u64::from(height)).unwrap();
    }

    #[test]
    fn a_tiff_has_a_lower_pixel_limit_than_other_images() {
        let t = tempfile::tempdir().unwrap();
        let (tiff, png) = (t.path().join("scan.tif"), t.path().join("scan.png"));
        sparse_tiff(&tiff, 12_000, 10_000);
        std::fs::write(&png, png_header(12_000, 10_000)).unwrap();
        assert_eq!(decode_image(&tiff, (100, 100)).err().as_deref(), Some("Image too large to preview (12000×10000)"));
        assert_ne!(
            decode_image(&png, (100, 100)).err().as_deref(),
            Some("Image too large to preview (12000×10000)"),
            "120 MP is fine for PNG"
        );
    }

    #[test]
    fn a_file_that_is_no_image_is_an_error() {
        let t = tempfile::tempdir().unwrap();
        let path = t.path().join("fake.png");
        std::fs::write(&path, b"not a png").unwrap();
        assert!(decode_image(&path, (100, 100)).is_err());
        assert!(decode_image(&t.path().join("missing.png"), (100, 100)).is_err());
    }
}
