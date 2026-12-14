//! PDF reading in the floating preview panel (T-244): PDFKit's own view (all pages, text selection
//! and copy, zoom, links), embedded as a GPUI `NativeView`. Only the panel hosts it: the panel is its
//! own window, so no WayFold popover can end up beneath the native view. The side pane keeps the
//! Quick Look thumbnail. Documents open on the file's pool, never on the UI thread.

use crate::ui::preview::PreviewKey;
use crate::ui::preview::window::PreviewPanel;
use crate::ui::shell::theme::palette;
use crate::ui::shell::workspace::{CancelGuard, Workspace};
use gpui_kit::*;
use wayfold_core::fs::{Entry, is_virtual};
use wayfold_core::platform::{PdfDocument, PdfView};
use wayfold_core::pool::CancelToken;

/// The key of `e` when the panel reads it as a PDF; never for a PDF on a server (Q7: download first).
pub(crate) fn pdf_key(e: &Entry) -> Option<PreviewKey> {
    let is_pdf = e.path.extension().is_some_and(|x| x.eq_ignore_ascii_case("pdf"));
    (is_pdf && !e.is_dir() && !is_virtual(&e.path)).then(|| (e.path.clone(), e.modified))
}

/// What the panel does with its reader for the file under the cursor.
#[derive(Debug, PartialEq)]
pub(crate) enum ReaderStep {
    Keep,
    /// Empty the reader and open this file's document.
    Load(PreviewKey),
    /// Empty the reader and stop a running open: the file is no PDF.
    Clear,
}

/// Which document the reader shows, opens or could not open. Pure, so tests can drive it.
#[derive(Default)]
pub(crate) struct ReaderState {
    shown: Option<PreviewKey>,
    loading: Option<PreviewKey>,
    /// Shown as the normal preview instead (locked, broken, or no reader view); not retried until
    /// another file was under the cursor.
    failed: Option<PreviewKey>,
}

impl ReaderState {
    /// The step for the file under the cursor; `wanted` is its `pdf_key`.
    pub(crate) fn step(&mut self, wanted: Option<&PreviewKey>) -> ReaderStep {
        let Some(wanted) = wanted else {
            let busy = self.shown.is_some() || self.loading.is_some();
            *self = Self::default();
            return if busy { ReaderStep::Clear } else { ReaderStep::Keep };
        };
        if [&self.shown, &self.loading, &self.failed].iter().any(|k| k.as_ref() == Some(wanted)) {
            return ReaderStep::Keep;
        }
        *self = Self { loading: Some(wanted.clone()), ..Self::default() };
        ReaderStep::Load(wanted.clone())
    }

    pub(crate) fn is_loading(&self, key: &PreviewKey) -> bool {
        self.loading.as_ref() == Some(key)
    }

    /// Records the end of the open of `key`, which must be the one loading.
    pub(crate) fn finish(&mut self, key: &PreviewKey, shown: bool) {
        debug_assert!(self.is_loading(key), "only the running open finishes");
        self.loading = None;
        *(if shown { &mut self.shown } else { &mut self.failed }) = Some(key.clone());
    }

    /// True when the reader shows the document of `wanted`; otherwise the normal preview shows.
    pub(crate) fn shows(&self, wanted: Option<&PreviewKey>) -> bool {
        wanted.is_some() && self.shown.as_ref() == wanted
    }

    /// True while a document is shown: the panel then keeps the keyboard when clicked.
    pub(crate) fn is_reading(&self) -> bool {
        self.shown.is_some()
    }
}

/// The panel's reader: its state, the running open, and the view, made for the first PDF and kept
/// until the panel closes. Dropping the reader detaches the view and releases view and document.
#[derive(Default)]
pub(crate) struct PdfReader {
    pub(crate) state: ReaderState,
    opening: Option<Task<()>>,
    view: Option<(PdfView, NativeView)>,
}

impl PdfReader {
    /// Follows the file under the cursor: `wanted` is its `pdf_key`; `ws` picks the pool for its path.
    pub(crate) fn sync(
        &mut self,
        wanted: Option<&PreviewKey>,
        ws: &Entity<Workspace>,
        window: &mut Window,
        cx: &mut Context<PreviewPanel>,
    ) {
        match self.state.step(wanted) {
            ReaderStep::Keep => {}
            ReaderStep::Clear => {
                self.opening = None;
                self.show(None);
            }
            ReaderStep::Load(key) => {
                self.show(None);
                let path = key.0.clone();
                let pool = ws.read(cx).preview_pool_for(&path);
                // Dropping the task (a newer open, or Clear) skips an open that has not started yet.
                let guard = CancelGuard(CancelToken::new());
                let cancel = guard.0.clone();
                // Opening reads the file's header and page tree, which blocks on a slow network share.
                let opened =
                    pool.run(move || if cancel.is_cancelled() { Err("Not wanted any more".into()) } else { PdfDocument::open(&path) });
                self.opening = Some(cx.spawn_in(window, async move |panel, cx| {
                    let _guard = guard;
                    let Some(opened) = opened.await else { return };
                    panel.update_in(cx, |panel, window, cx| panel.reader.attach(&key, opened, window, cx)).ok();
                }));
            }
        }
    }

    /// The reader's native view while it shows a document.
    pub(crate) fn shown_view(&self, wanted: Option<&PreviewKey>) -> Option<NativeView> {
        self.view.as_ref().filter(|_| self.state.shows(wanted)).map(|(_, native)| native.clone())
    }

    fn attach(&mut self, key: &PreviewKey, opened: Result<PdfDocument, String>, window: &mut Window, cx: &mut Context<PreviewPanel>) {
        if !self.state.is_loading(key) {
            return;
        }
        let shown = opened.and_then(|document| {
            let view = self.view(window, cx).ok_or("No PDF reader view in this window")?;
            view.show(Some(document));
            Ok(())
        });
        if let Err(why) = &shown {
            tracing::info!("PDF shown as a normal preview instead: {why}");
        }
        self.state.finish(key, shown.is_ok());
        cx.notify();
    }

    fn show(&self, document: Option<PdfDocument>) {
        if let Some((view, _)) = &self.view {
            view.show(document);
        }
    }

    fn view(&mut self, window: &mut Window, cx: &mut App) -> Option<&PdfView> {
        if self.view.is_none() {
            let background = palette(cx).canvas;
            let rgb = Rgba::from(background);
            let view = PdfView::new([rgb.r, rgb.g, rgb.b].map(f64::from))?;
            // SAFETY: `view` is a live NSView in no view hierarchy (just made). GPUI retains it and
            // decides its frame, visibility and order until the `NativeView` is dropped; this code
            // only swaps its document. Both live in `self.view` and are dropped together, on the
            // main thread (neither is Send).
            let native = unsafe { NativeView::new(view.as_ns_view(), window, cx) }.ok()?;
            native.set_background(background, cx);
            self.view = Some((view, native));
        }
        self.view.as_ref().map(|(view, _)| view)
    }
}

#[cfg(test)]
mod tests {
    use super::{Entry, PreviewKey, ReaderState, ReaderStep, pdf_key};
    use std::path::PathBuf;
    use std::time::{Duration, SystemTime};
    use wayfold_core::fs::{Kind, Visibility};

    fn key(name: &str) -> PreviewKey {
        (PathBuf::from(format!("/docs/{name}")), Some(SystemTime::UNIX_EPOCH))
    }

    #[test]
    fn a_pdf_under_the_cursor_loads_once_and_then_shows() {
        let mut state = ReaderState::default();
        let a = key("a.pdf");

        assert_eq!(state.step(Some(&a)), ReaderStep::Load(a.clone()));
        assert_eq!(state.step(Some(&a)), ReaderStep::Keep, "a running open is not started again");
        assert!(!state.shows(Some(&a)), "the normal preview shows while the document opens");
        state.finish(&a, true);

        assert!(state.shows(Some(&a)) && state.is_reading());
        assert_eq!(state.step(Some(&a)), ReaderStep::Keep);
    }

    #[test]
    fn another_pdf_replaces_the_document_and_a_late_result_is_ignored() {
        let mut state = ReaderState::default();
        let (a, b) = (key("a.pdf"), key("b.pdf"));
        state.step(Some(&a));
        state.finish(&a, true);

        assert_eq!(state.step(Some(&b)), ReaderStep::Load(b.clone()));
        assert!(!state.shows(Some(&a)) && !state.is_reading(), "the old document is gone at once");
        state.step(Some(&a));
        assert!(!state.is_loading(&b), "the open of b is no longer wanted");
    }

    #[test]
    fn a_changed_file_is_opened_again() {
        let mut state = ReaderState::default();
        let a = key("a.pdf");
        state.step(Some(&a));
        state.finish(&a, true);
        let changed = (a.0.clone(), Some(SystemTime::UNIX_EPOCH + Duration::from_secs(1)));

        assert_eq!(state.step(Some(&changed)), ReaderStep::Load(changed.clone()));
    }

    #[test]
    fn a_file_that_is_no_pdf_clears_the_reader() {
        let mut state = ReaderState::default();
        assert_eq!(state.step(None), ReaderStep::Keep, "nothing to clear");
        let a = key("a.pdf");
        state.step(Some(&a));
        assert_eq!(state.step(None), ReaderStep::Clear, "a running open is stopped");
        state.step(Some(&a));
        state.finish(&a, true);

        assert_eq!(state.step(None), ReaderStep::Clear);
        assert!(!state.is_reading());
    }

    #[test]
    fn a_pdf_that_cannot_open_falls_back_until_another_file_was_selected() {
        let mut state = ReaderState::default();
        let a = key("locked.pdf");
        state.step(Some(&a));
        state.finish(&a, false);

        assert!(!state.shows(Some(&a)) && !state.is_reading(), "the normal preview shows");
        assert_eq!(state.step(Some(&a)), ReaderStep::Keep, "no retry loop on every frame");
        state.step(None);
        assert_eq!(state.step(Some(&a)), ReaderStep::Load(a.clone()), "selected again, it is tried again");
    }

    #[test]
    fn only_pdf_files_are_read() {
        let entry = |name: &str, dir: bool| Entry {
            path: PathBuf::from("/docs").join(name),
            name: name.into(),
            kind: if dir { Kind::Dir } else { Kind::File },
            size: None,
            modified: None,
            visibility: Visibility::Normal,
            error: None,
            tags: Vec::new(),
        };
        assert!(pdf_key(&entry("Report.PDF", false)).is_some());
        assert!(pdf_key(&entry("notes.txt", false)).is_none());
        assert!(pdf_key(&entry("bundle.pdf", true)).is_none(), "a folder named like a PDF");
        let remote = Entry { path: wayfold_core::fs::virtual_path("me@h:22", std::path::Path::new("/r.pdf")), ..entry("r.pdf", false) };
        assert!(pdf_key(&remote).is_none(), "a PDF on a server is not read locally");
    }
}
