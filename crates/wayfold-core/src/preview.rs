//! Bounded preview decoding (P01/P02). Every reader is capped: text bytes, CSV rows, image
//! pixels, one PDF page. HTML and Markdown are sanitized: no scripts, no remote resources.

use crate::platform::{DecodedImage, MediaAsset, decode_image, decode_image_data};
use crate::pool::CancelToken;
use image::RgbaImage;
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Once;
use std::sync::atomic::{AtomicU64, Ordering};

pub const MAX_TEXT_BYTES: u64 = 512 * 1024;
pub const MAX_CSV_ROWS: usize = 500;
/// Largest width and height of a decoded preview image, whatever the pane size asks for: a
/// full-screen panel on a Retina display needs about 3500 px; the recent-image byte budget keeps memory bounded.
pub const MAX_PREVIEW_PX: u32 = 4096;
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

/// Media the preview plays with AVFoundation (T-249), or a 3D model it shows with SceneKit (T-252).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MediaKind {
    Video,
    Audio,
    Model,
}

/// The media kind of `path` by its extension, for the formats AVFoundation plays and ModelIO reads.
/// Whether a file really plays shows only when it opens (`platform::MediaAsset::open`,
/// `platform::ModelScene::open`); one that does not gets the normal preview.
pub fn media_kind(path: &Path) -> Option<MediaKind> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    match ext.as_str() {
        "mp4" | "m4v" | "mov" | "qt" | "3gp" | "3g2" => Some(MediaKind::Video),
        "mp3" | "m4a" | "m4b" | "aac" | "wav" | "aif" | "aiff" | "aifc" | "caf" | "flac" => Some(MediaKind::Audio),
        "stl" | "obj" | "ply" | "usdz" | "usda" | "usdc" | "usd" => Some(MediaKind::Model),
        _ => None,
    }
}

/// Extensions of a song's cover file, best first.
const COVER_EXTS: [&str; 5] = ["png", "jpg", "jpeg", "heic", "webp"];
/// Names of an album's cover in the song's folder, best first; any case, after an optional leading
/// number (`00 - Album Cover.png`).
const FOLDER_COVER_NAMES: [&str; 5] = ["cover", "folder", "front", "albumart", "album cover"];
/// Covers sit outside the recent-image byte budget, so they get a smaller cap than `MAX_PREVIEW_PX`.
const MAX_COVER_PX: u32 = 2048;
/// Larger embedded artwork is ignored (cover files are tried instead).
const MAX_EMBEDDED_COVER_BYTES: usize = 32 * 1024 * 1024;

/// The cover of the song `asset` at `path`, fitted into `fit_box`: the embedded artwork, else the
/// first cover file that decodes (`cover_files`); `None` when there is none. Blocking; call on a worker.
pub fn audio_cover(asset: &MediaAsset, path: &Path, fit_box: (u32, u32)) -> Option<RgbaImage> {
    let fit_box = (fit_box.0.clamp(1, MAX_COVER_PX), fit_box.1.clamp(1, MAX_COVER_PX));
    let embedded = asset.artwork(MAX_EMBEDDED_COVER_BYTES).and_then(|data| decode_image_data(&data, fit_box).ok());
    embedded.or_else(|| cover_files(path).iter().find_map(|file| decode_image(file, fit_box).ok())).map(|decoded| decoded.pixels)
}

/// Cover image files for the song at `path`, best first: images with the song's stem, then album
/// covers in the same folder (`FOLDER_COVER_NAMES`). Names and extensions match in any case; hidden
/// files (AppleDouble `._cover.jpg`) never match. One read of the folder.
pub fn cover_files(path: &Path) -> Vec<PathBuf> {
    let Some(dir) = path.parent() else { return Vec::new() };
    let Ok(entries) = std::fs::read_dir(dir) else { return Vec::new() };
    let stem = path.file_stem().and_then(|stem| stem.to_str()).map(str::to_lowercase);
    let mut ranked: Vec<_> = entries
        .flatten()
        .filter(|entry| entry.file_type().is_ok_and(|kind| !kind.is_dir()))
        .filter_map(|entry| Some((cover_rank(entry.file_name().to_str()?, stem.as_deref())?, entry.path())))
        .collect();
    ranked.sort_unstable();
    ranked.into_iter().map(|(_, path)| path).collect()
}

/// (name rank, extension rank) of a cover file `name`, lower is better: 0 is the song's own stem
/// (`song_stem`, lowercase), then the folder cover names.
fn cover_rank(name: &str, song_stem: Option<&str>) -> Option<(usize, usize)> {
    if name.starts_with('.') {
        return None;
    }
    let (base, ext) = name.rsplit_once('.')?;
    let ext_rank = COVER_EXTS.iter().position(|e| ext.eq_ignore_ascii_case(e))?;
    let base = base.to_lowercase();
    if song_stem == Some(base.as_str()) {
        return Some((0, ext_rank));
    }
    let cover_name = base.trim_start_matches(|c: char| c.is_ascii_digit()).trim_start_matches([' ', '-', '_', '.']);
    FOLDER_COVER_NAMES.iter().position(|n| *n == cover_name).map(|name_rank| (1 + name_rank, ext_rank))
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

/// Extensions (lowercase) that `decode_image` reads. Animated GIF and WebP show their first frame only.
const IMAGE_EXTS: [&str; 24] = [
    "png", "jpg", "jpeg", "gif", "webp", "bmp", "tiff", "tif", "ico", "heic", "heif", "avif", "psd", "dng", "cr2", "cr3", "nef", "nrw",
    "arw", "raf", "orf", "rw2", "pef", "srw",
];

/// Whether `path` names an image file that `decode_image` reads, by its extension.
pub fn is_image(path: &Path) -> bool {
    has_extension_in(path, &IMAGE_EXTS)
}

/// Documents whose rows show Quick Look's thumbnail (TH-27).
const DOCUMENT_EXTS: [&str; 8] = ["pdf", "key", "pages", "numbers", "docx", "xlsx", "pptx", "rtf"];

/// Whether `path` names a document Quick Look draws a thumbnail of, by its extension.
pub fn is_document(path: &Path) -> bool {
    has_extension_in(path, &DOCUMENT_EXTS)
}

fn has_extension_in(path: &Path, exts: &[&str]) -> bool {
    path.extension().and_then(|e| e.to_str()).is_some_and(|e| exts.iter().any(|x| x.eq_ignore_ascii_case(e)))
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
        e if IMAGE_EXTS.contains(&e) => match decode_image(path, fit_box) {
            Ok(DecodedImage { width, height, pixels }) => Preview::Image { width, height, pixels },
            Err(e) => Preview::Unsupported(e),
        },
        e if DOCUMENT_EXTS.contains(&e) || matches!(e, "svg" | "mov" | "mp4") => match thumbnail(path, thumb_dir, fit_box, cancel) {
            Ok(pixels) => Preview::Thumbnail(pixels),
            Err(e) => Preview::Unsupported(e),
        },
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

    fn covers_of(song: &str, files: &[&str]) -> Vec<String> {
        let t = tempfile::tempdir().unwrap();
        for name in files {
            fs::write(t.path().join(name), b"x").unwrap();
        }
        cover_files(&t.path().join(song)).iter().map(|p| p.file_name().unwrap().to_str().unwrap().to_owned()).collect()
    }

    #[test]
    fn covers_with_the_songs_stem_in_any_case_come_before_the_folder_cover() {
        let covers = covers_of("02 - Song.live.wav", &["02 - Song.live.wav", "cover.jpg", "02 - song.LIVE.JPG", "02 - Song.live.png"]);

        assert_eq!(covers, ["02 - Song.live.png", "02 - song.LIVE.JPG", "cover.jpg"]);
    }

    #[test]
    fn a_numbered_folder_cover_in_any_case_is_found() {
        let covers = covers_of("01 - Song.mp3", &["01 - Song.mp3", "booklet.png", "00 - Album Cover.PNG", "notes.txt"]);

        assert_eq!(covers, ["00 - Album Cover.PNG"]);
    }

    #[test]
    fn the_better_folder_cover_name_comes_first() {
        let covers = covers_of("song.mp3", &["song.mp3", "albumart.jpg", "Folder.jpg", "Cover.jpeg"]);

        assert_eq!(covers, ["Cover.jpeg", "Folder.jpg", "albumart.jpg"]);
    }

    #[test]
    fn hidden_appledouble_files_are_never_covers() {
        let covers = covers_of("song.mp3", &["song.mp3", "._cover.jpg", "cover.jpg", "._song.png"]);

        assert_eq!(covers, ["cover.jpg"]);
    }

    #[test]
    fn a_song_without_any_image_around_has_no_cover() {
        let t = tempfile::tempdir().unwrap();
        for name in ["song.mp3", "song.txt", "cover.gif", "recover.png"] {
            fs::write(t.path().join(name), b"x").unwrap();
        }
        fs::create_dir(t.path().join("song.png")).unwrap();

        assert_eq!(cover_files(&t.path().join("song.mp3")), Vec::<PathBuf>::new());
    }

    #[test]
    fn media_is_told_apart_by_extension_in_any_case() {
        let kind = |name: &str| media_kind(Path::new(name));
        assert_eq!(kind("/m/Holiday.MOV"), Some(MediaKind::Video));
        assert_eq!(kind("clip.m4v"), Some(MediaKind::Video));
        assert_eq!(kind("song.mp3"), Some(MediaKind::Audio));
        assert_eq!(kind("take.FLAC"), Some(MediaKind::Audio));
        assert_eq!(kind("/p/Bracket.STL"), Some(MediaKind::Model));
        assert_eq!(kind("chair.usdz"), Some(MediaKind::Model));
        assert_eq!(kind("notes.txt"), None);
        assert_eq!(kind("movie.mkv"), None, "AVFoundation does not play Matroska");
        assert_eq!(kind("mp4"), None, "a bare name without an extension");
    }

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
        image::RgbaImage::new(5000, 1000).save(&photo).unwrap();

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
