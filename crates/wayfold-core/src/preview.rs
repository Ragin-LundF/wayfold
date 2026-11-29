//! Bounded preview decoding (P01/P02). Every reader is capped: text bytes, CSV rows, image
//! pixels, one PDF page. HTML and Markdown are sanitized: no scripts, no remote resources.

use crate::platform::{DecodedImage, decode_image};
use crate::pool::CancelToken;
use image::RgbaImage;
use std::fs::File;
use std::io::Read;
use std::path::Path;
use std::sync::Once;
use std::sync::atomic::{AtomicU64, Ordering};

pub const MAX_TEXT_BYTES: u64 = 512 * 1024;
pub const MAX_CSV_ROWS: usize = 500;
/// Largest width and height of a decoded preview image, whatever the pane size asks for.
pub const MAX_PREVIEW_PX: u32 = 2048;
/// Quick Look output older than this is a leftover (a thumbnail gives up after 20 s).
const LEFTOVER_AGE: std::time::Duration = std::time::Duration::from_secs(120);

#[derive(Clone, Debug, PartialEq)]
pub enum Preview {
    Text {
        text: String,
        truncated: bool,
    },
    Markdown(String),
    /// Sanitized static HTML.
    Html(String),
    Csv {
        rows: Vec<Vec<String>>,
        truncated: bool,
    },
    /// `width` × `height` is the file's size as shown (EXIF-oriented); `pixels` is scaled down to fit
    /// the requested size, in the straight-alpha BGRA GPUI draws.
    Image {
        width: usize,
        height: usize,
        pixels: RgbaImage,
    },
    /// Quick Look rendering (PDF first page, documents), scaled like `Image::pixels`.
    Thumbnail(RgbaImage),
    Unsupported(String),
}

fn read_capped(path: &Path, cap: u64) -> std::io::Result<(Vec<u8>, bool)> {
    let f = File::open(path)?;
    let len = f.metadata()?.len();
    let mut buf = Vec::with_capacity(len.min(cap) as usize);
    f.take(cap).read_to_end(&mut buf)?;
    Ok((buf, len > cap))
}

fn is_binary(b: &[u8]) -> bool {
    b[..b.len().min(8192)].contains(&0)
}

/// Strip everything that could execute or fetch: scripts, styles, frames, images, forms,
/// and URL schemes. Relative anchors stay as plain text links (never followed automatically).
pub fn sanitize_html(html: &str) -> String {
    ammonia::Builder::default()
        .rm_tags(["img", "picture", "source", "video", "audio", "svg", "form", "input", "link"])
        .url_schemes(Default::default())
        .clean(html)
        .to_string()
}

/// Markdown images and inline HTML images would be fetched by the renderer; replace them
/// with their alt text.
pub fn sanitize_markdown(md: &str) -> String {
    let img = regex::Regex::new(r"!\[([^]]*)\]\s*(\([^)]*\)|\[[^]]*\])").unwrap();
    let html_img = regex::Regex::new(r"(?is)<\s*(img|script|iframe|object|embed|link|style)\b[^>]*>").unwrap();
    let s = img.replace_all(md, "[image: $1]");
    html_img.replace_all(&s, "").into_owned()
}

/// Decode a preview for `path`. Blocking; run on the CPU/IO pool. Images come back fitted into
/// `fit_box` (width × height in pixels, each at most `MAX_PREVIEW_PX`). `thumb_dir` receives Quick Look PNGs for the
/// time of the call; `cancel` skips a job that is no longer wanted and stops a running thumbnail.
pub fn load(path: &Path, thumb_dir: &Path, fit_box: (u32, u32), cancel: &CancelToken) -> Preview {
    if cancel.is_cancelled() {
        return Preview::Unsupported("Preview cancelled".into());
    }
    let fit_box = (fit_box.0.clamp(1, MAX_PREVIEW_PX), fit_box.1.clamp(1, MAX_PREVIEW_PX));
    let ext = path.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
    let text = |cap| match read_capped(path, cap) {
        Ok((b, _)) if is_binary(&b) => Err("Binary file".to_string()),
        Ok((b, t)) => Ok((String::from_utf8_lossy(&b).into_owned(), t)),
        Err(e) => Err(e.to_string()),
    };
    match ext.as_str() {
        "md" | "markdown" => match text(MAX_TEXT_BYTES) {
            Ok((s, _)) => Preview::Markdown(sanitize_markdown(&s)),
            Err(e) => Preview::Unsupported(e),
        },
        "html" | "htm" => match text(MAX_TEXT_BYTES) {
            Ok((s, _)) => Preview::Html(sanitize_html(&s)),
            Err(e) => Preview::Unsupported(e),
        },
        "csv" | "tsv" => csv_preview(path, if ext == "tsv" { b'\t' } else { b',' }),
        // Animated GIF and WebP show their first frame only.
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" | "tiff" | "tif" | "ico" | "heic" | "heif" | "avif" | "psd" | "dng" | "cr2"
        | "cr3" | "nef" | "nrw" | "arw" | "raf" | "orf" | "rw2" | "pef" | "srw" => match decode_image(path, fit_box) {
            Ok(DecodedImage { width, height, pixels }) => Preview::Image { width, height, pixels },
            Err(e) => Preview::Unsupported(e),
        },
        "pdf" | "svg" | "key" | "pages" | "numbers" | "docx" | "xlsx" | "pptx" | "rtf" | "mov" | "mp4" => {
            match thumbnail(path, thumb_dir, fit_box, cancel) {
                Ok(pixels) => Preview::Thumbnail(pixels),
                Err(e) => Preview::Unsupported(e),
            }
        }
        _ => match text(MAX_TEXT_BYTES) {
            Ok((text, truncated)) => Preview::Text { text, truncated },
            Err(e) => Preview::Unsupported(e),
        },
    }
}

/// Quick Look PNG of `path` at the box's longest side, decoded fitted into the box; the PNG's own
/// folder is removed afterwards.
fn thumbnail(path: &Path, thumb_dir: &Path, fit_box: (u32, u32), cancel: &CancelToken) -> Result<RgbaImage, String> {
    // Own folder per call: two files with the same name never share an output PNG.
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let out_dir = thumb_dir.join(format!("{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
    static CLEANUP: Once = Once::new();
    CLEANUP.call_once(|| {
        let thumb_dir = thumb_dir.to_path_buf();
        crate::pool::preview().execute(move || remove_leftovers(&thumb_dir));
    });
    let pixels = crate::platform::quick_look_thumbnail(path, fit_box.0.max(fit_box.1), &out_dir, cancel)
        .map_err(|e| e.to_string())
        .and_then(|png| decode_image(&png, fit_box).map(|decoded| decoded.pixels));
    let _ = std::fs::remove_dir_all(&out_dir);
    pixels
}

/// Removes what older builds or a crashed run left in `thumb_dir`: loose PNGs and output folders.
/// Only stale ones: another running instance's thumbnail (at most `THUMBNAIL_PATIENCE` old) stays.
/// Runs once, as its own job on the preview pool queued by the first thumbnail job.
fn remove_leftovers(thumb_dir: &Path) {
    let stale = |entry: &std::fs::DirEntry| {
        entry.metadata().and_then(|m| m.modified()).is_ok_and(|t| t.elapsed().is_ok_and(|age| age > LEFTOVER_AGE))
    };
    for entry in std::fs::read_dir(thumb_dir).into_iter().flatten().flatten().filter(stale) {
        let path = entry.path();
        let _ = match entry.file_type() {
            Ok(t) if t.is_dir() => std::fs::remove_dir_all(&path),
            Ok(t) if t.is_file() && path.extension().is_some_and(|e| e.eq_ignore_ascii_case("png")) => std::fs::remove_file(&path),
            _ => Ok(()),
        };
    }
}

fn csv_preview(path: &Path, delim: u8) -> Preview {
    let f = match File::open(path) {
        Ok(f) => f,
        Err(e) => return Preview::Unsupported(e.to_string()),
    };
    let mut rdr = csv::ReaderBuilder::new().delimiter(delim).has_headers(false).flexible(true).from_reader(f.take(4 * MAX_TEXT_BYTES));
    let mut rows = Vec::new();
    for rec in rdr.records() {
        if rows.len() == MAX_CSV_ROWS {
            return Preview::Csv { rows, truncated: true };
        }
        match rec {
            Ok(r) => rows.push(r.iter().take(50).map(|c| c.chars().take(200).collect()).collect()),
            Err(e) => {
                return if rows.is_empty() {
                    Preview::Unsupported(format!("Malformed CSV: {e}"))
                } else {
                    Preview::Csv { rows, truncated: true }
                };
            }
        }
    }
    Preview::Csv { rows, truncated: false }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn p02_html_cannot_execute_or_fetch() {
        let out = sanitize_html(
            r#"<h1 onclick="x()">Hi</h1><script>alert(1)</script><img src="https://e.com/a.png"><a href="https://e.com">l</a><iframe src="https://e.com"></iframe><style>body{background:url(https://e.com)}</style>"#,
        );
        assert!(out.contains("<h1>Hi</h1>"), "{out}");
        for bad in ["script", "onclick", "img", "https://", "iframe", "style"] {
            assert!(!out.contains(bad), "{bad} in {out}");
        }
    }

    #[test]
    fn p02_markdown_images_removed() {
        let out = sanitize_markdown("# T\n![logo](https://e.com/x.png) and <img src=\"http://e\"> ![r][ref]");
        assert!(!out.contains("https://e.com") && !out.contains("<img"), "{out}");
        assert!(out.contains("[image: logo]"));
    }

    #[test]
    fn p02_bounded_readers_fail_safely() {
        let t = tempfile::tempdir().unwrap();
        let big = t.path().join("big.txt");
        fs::write(&big, vec![b'a'; (MAX_TEXT_BYTES + 10) as usize]).unwrap();
        match load(&big, t.path(), (4096, 4096), &CancelToken::new()) {
            Preview::Text { text, truncated } => assert!(truncated && text.len() as u64 == MAX_TEXT_BYTES),
            p => panic!("{p:?}"),
        }
        let bin = t.path().join("x.dat");
        fs::write(&bin, b"\x00\x01\x02").unwrap();
        assert!(matches!(load(&bin, t.path(), (4096, 4096), &CancelToken::new()), Preview::Unsupported(_)));
        let csv = t.path().join("a.csv");
        fs::write(&csv, (0..600).map(|i| format!("{i},x\n")).collect::<String>()).unwrap();
        assert!(
            matches!(load(&csv, t.path(), (4096, 4096), &CancelToken::new()), Preview::Csv { truncated: true, ref rows } if rows.len() == MAX_CSV_ROWS)
        );
        let bad_png = t.path().join("bad.png");
        fs::write(&bad_png, b"not a png").unwrap();
        assert!(matches!(load(&bad_png, t.path(), (4096, 4096), &CancelToken::new()), Preview::Unsupported(_)));
    }

    #[test]
    fn an_image_is_never_decoded_larger_than_the_hard_cap() {
        let t = tempfile::tempdir().unwrap();
        let photo = t.path().join("photo.png");
        image::RgbaImage::new(3000, 1000).save(&photo).unwrap();

        let Preview::Image { pixels, .. } = load(&photo, t.path(), (u32::MAX, u32::MAX), &CancelToken::new()) else {
            panic!("an image preview")
        };
        assert_eq!(pixels.width(), MAX_PREVIEW_PX, "never larger than the hard cap");
    }

    #[test]
    fn a_cancelled_job_is_skipped_without_decoding() {
        let t = tempfile::tempdir().unwrap();
        let photo = t.path().join("photo.png");
        image::RgbaImage::new(10, 10).save(&photo).unwrap();
        let cancel = CancelToken::new();
        cancel.cancel();
        assert_eq!(load(&photo, t.path(), (600, 600), &cancel), Preview::Unsupported("Preview cancelled".into()));
    }

    #[test]
    fn stale_quick_look_leftovers_are_removed_and_fresh_output_stays() {
        let t = tempfile::tempdir().unwrap();
        let old = std::time::SystemTime::now() - LEFTOVER_AGE * 2;
        let age = |path: &Path| File::open(path).unwrap().set_modified(old).unwrap();
        let (old_png, old_dir, fresh_png, old_text) =
            (t.path().join("a.pdf.png"), t.path().join("123-4"), t.path().join("b.pdf.png"), t.path().join("notes.txt"));
        for file in [&old_png, &fresh_png, &old_text] {
            fs::write(file, b"x").unwrap();
        }
        fs::create_dir(&old_dir).unwrap();
        fs::write(old_dir.join("c.pdf.png"), b"x").unwrap();
        for path in [&old_png, &old_dir, &old_text] {
            age(path);
        }
        let elsewhere = tempfile::tempdir().unwrap();
        let (target_file, old_link) = (elsewhere.path().join("keep.png"), t.path().join("123-5"));
        fs::write(&target_file, b"x").unwrap();
        std::os::unix::fs::symlink(elsewhere.path(), &old_link).unwrap();
        age(&target_file);
        // The link's own time: `touch -h` sets it without following the link.
        let touched = std::process::Command::new("/usr/bin/touch").args(["-h", "-t", "202001010000"]).arg(&old_link).status().unwrap();
        assert!(touched.success());

        remove_leftovers(t.path());
        assert!(!old_png.exists() && !old_dir.exists(), "stale PNGs and folders are gone");
        assert!(fresh_png.exists(), "a running thumbnail's output stays");
        assert!(old_text.exists(), "only PNGs and folders are touched");
        assert!(old_link.is_symlink() && target_file.exists(), "a link is neither followed nor removed");
    }
}
