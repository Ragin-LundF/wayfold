//! PDF reading in the floating preview panel (T-244) through PDFKit: the document opens from its
//! file URL (PDFKit reads pages lazily, the file is never read into memory here) and shows in
//! Apple's own `PDFView`, which scrolls, zooms, selects and copies text, and follows links.
//!
//! Ownership: both types hold one `Retained` (+1) reference and release it on drop. A view keeps
//! its document alive while it shows it; `PdfView::show(None)` lets the document go.

use objc2::rc::Retained;
use objc2::{AnyThread as _, MainThreadMarker};
use objc2_app_kit::NSColor;
use objc2_foundation::NSURL;
use objc2_pdf_kit::{PDFDisplayMode, PDFDocument, PDFView};
use std::ffi::c_void;
use std::path::Path;
use std::ptr::NonNull;

/// An opened, unlocked PDF with at least one page.
pub struct PdfDocument(Retained<PDFDocument>);

// SAFETY: Apple does not document PDFDocument as safe to move between threads. It is safe here
// because a document has one owner: opened on a worker (opening can block on a network share), then
// handed whole to the main thread, with no use on two threads at once. Not `Sync` on purpose.
unsafe impl Send for PdfDocument {}

impl PdfDocument {
    /// Opens `path`. Blocking (reads the file's header and page tree); call on a worker.
    pub fn open(path: &Path) -> Result<Self, String> {
        let url = NSURL::from_file_path(path).ok_or("Invalid PDF path")?;
        // SAFETY: `url` is a valid file URL; a file PDFKit cannot parse gives nil (None).
        let document = unsafe { PDFDocument::initWithURL(PDFDocument::alloc(), &url) }.ok_or("Can't show this PDF")?;
        // SAFETY: plain property reads on a live document.
        if unsafe { document.isLocked() } {
            return Err("This PDF is password-protected".into());
        }
        if unsafe { document.pageCount() } == 0 {
            return Err("This PDF has no pages".into());
        }
        Ok(Self(document))
    }
}

/// PDFKit's view, set up for reading: fitted to the width, pages one below the other.
pub struct PdfView(Retained<PDFView>);

impl PdfView {
    /// A view on the theme background `rgb` (0–1 sRGB). `None` off the main thread: AppKit views
    /// exist on the main thread only (tests run on other threads).
    pub fn new(rgb: [f64; 3]) -> Option<Self> {
        let mtm = MainThreadMarker::new()?;
        // SAFETY: `mtm` proves the main thread; the new view is set up by plain property writes.
        let view = unsafe { PDFView::new(mtm) };
        unsafe {
            view.setAutoScales(true);
            view.setDisplayMode(PDFDisplayMode::SinglePageContinuous);
            view.setBackgroundColor(&NSColor::colorWithSRGBRed_green_blue_alpha(rgb[0], rgb[1], rgb[2], 1.));
        }
        Some(Self(view))
    }

    /// Shows `document` instead of the current one; `None` empties the view and releases the
    /// current document.
    pub fn show(&self, document: Option<PdfDocument>) {
        // SAFETY: `self` exists only on the main thread (see `new`); the view retains the document.
        unsafe { self.0.setDocument(document.as_ref().map(|d| &*d.0)) }
    }

    /// The `NSView` pointer, for a host that embeds it in a window (it retains the view itself).
    pub fn as_ns_view(&self) -> NonNull<c_void> {
        NonNull::from(&*self.0).cast()
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use objc2::rc::{Weak, autoreleasepool};
    use objc2::runtime::AnyObject;
    use objc2_foundation::{NSDictionary, NSString};
    use objc2_pdf_kit::{PDFDocumentOwnerPasswordOption, PDFDocumentUserPasswordOption};

    /// A minimal PDF with `pages` empty pages and a correct cross-reference table.
    pub(in crate::platform) fn write_pdf(path: &Path, pages: usize) {
        let kids: Vec<String> = (0..pages).map(|i| format!("{} 0 R", i + 3)).collect();
        let mut objects =
            vec!["<< /Type /Catalog /Pages 2 0 R >>".to_string(), format!("<< /Type /Pages /Kids [{}] /Count {pages} >>", kids.join(" "))];
        objects.extend((0..pages).map(|_| "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] >>".to_string()));
        let mut pdf = b"%PDF-1.4\n".to_vec();
        let mut offsets = Vec::new();
        for (i, object) in objects.iter().enumerate() {
            offsets.push(pdf.len());
            pdf.extend(format!("{} 0 obj\n{object}\nendobj\n", i + 1).bytes());
        }
        let xref = pdf.len();
        pdf.extend(format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).bytes());
        for offset in offsets {
            pdf.extend(format!("{offset:010} 00000 n \n").bytes());
        }
        pdf.extend(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", objects.len() + 1).bytes());
        std::fs::write(path, pdf).unwrap();
    }

    #[test]
    fn a_pdf_opens_from_its_file_and_reports_its_pages() {
        let t = tempfile::tempdir().unwrap();
        let path = t.path().join("three pages.pdf");
        write_pdf(&path, 3);

        let document = PdfDocument::open(&path).expect("a valid PDF opens");
        // SAFETY: plain property read on a live document.
        assert_eq!(unsafe { document.0.pageCount() }, 3);
    }

    #[test]
    fn broken_and_missing_files_are_refused() {
        let t = tempfile::tempdir().unwrap();
        let broken = t.path().join("broken.pdf");
        std::fs::write(&broken, b"%PDF-1.4\nnot really").unwrap();

        assert!(PdfDocument::open(&broken).is_err());
        assert!(PdfDocument::open(&t.path().join("missing.pdf")).is_err());
    }

    #[test]
    fn a_password_protected_pdf_is_refused() {
        let t = tempfile::tempdir().unwrap();
        let (plain, locked) = (t.path().join("plain.pdf"), t.path().join("locked.pdf"));
        write_pdf(&plain, 1);
        let document = PdfDocument::open(&plain).unwrap();
        // SAFETY: PDFKit's option constants are immutable and always initialized.
        let keys: [&NSString; 2] = unsafe { [PDFDocumentUserPasswordOption, PDFDocumentOwnerPasswordOption] };
        let (user, owner) = (NSString::from_str("secret"), NSString::from_str("owner"));
        let passwords: [&AnyObject; 2] = [&user, &owner];
        let options = NSDictionary::from_slices(&keys, &passwords);
        let url = NSURL::from_file_path(&locked).unwrap();
        // SAFETY: a live document; the options map PDFKit's write option to an NSString.
        assert!(unsafe { document.0.writeToURL_withOptions(&url, Some(&options)) }, "writing the locked copy");

        assert_eq!(PdfDocument::open(&locked).err().as_deref(), Some("This PDF is password-protected"));
    }

    #[test]
    fn dropping_a_document_releases_it() {
        let t = tempfile::tempdir().unwrap();
        let path = t.path().join("a.pdf");
        write_pdf(&path, 1);
        // PDFKit may autorelease internally; the pool drains those references before the check.
        let weak = autoreleasepool(|_| Weak::from_retained(&PdfDocument::open(&path).unwrap().0));

        assert!(weak.load().is_none(), "no reference to the document is left");
    }

    #[test]
    fn a_document_opened_on_a_pool_worker_is_released_when_dropped() {
        let t = tempfile::tempdir().unwrap();
        let path = t.path().join("a.pdf");
        write_pdf(&path, 1);
        let (tx, rx) = std::sync::mpsc::channel();
        // Opened on a worker as the panel does, then owned here: nothing else may keep it alive.
        crate::pool::preview().execute(move || tx.send(PdfDocument::open(&path).unwrap()).unwrap());
        let document = rx.recv().unwrap();
        let weak = Weak::from_retained(&document.0);
        drop(document);

        assert!(weak.load().is_none(), "the worker must not keep the document alive");
    }
}
