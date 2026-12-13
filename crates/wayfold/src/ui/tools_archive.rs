//! Archive dialogs (F08). Create: name + format for the selected items. Extract: read-only
//! virtualized entry list, bounded preview, destination, password when needed. Jobs run on
//! the pools; the dialog shows progress and can stop them or let them finish in the
//! background (the result is reported on the workspace either way).

use crate::app::actions::{CompletePath, PATH_INPUT};
use crate::app::settings_model::{Destination, Settings};
use crate::app::state::resolve_input;
use crate::ui::fileops::{field, footer};
use crate::ui::theme::palette;
use crate::ui::transfers::CountingBar;
use crate::ui::workspace::{CancelGuard, Workspace};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputContentType, InputState};
use gpui_kit::component::progress::Progress;
use gpui_kit::component::{Disableable as _, Selectable as _, Sizable as _};
use gpui_kit::component::{WindowExt as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use wayfold_core::archive::{self, ArchiveEntry, ArchiveError, ArchiveEvent, ArchiveFormat, ArchiveJob, EntryKind, Limits, Listing};
use wayfold_core::fs::format_size;
use wayfold_core::pool::{self, CancelToken};

const PREVIEW_BYTES: usize = 16 << 10;
const ROW_H: f32 = 26.;

/// A running job as seen by its dialog.
pub(crate) struct JobState {
    cancel: CancelToken,
    progress: archive::Progress,
}

/// Dialogs that run an archive job.
pub(crate) trait JobView: 'static + Sized {
    /// Status prefix when the job succeeded.
    const DONE: &'static str;
    /// Status prefix when the job was cancelled or failed.
    const VERB: &'static str;

    fn job_mut(&mut self) -> &mut Option<JobState>;
    /// Handle the result while the dialog is still open; return true if it was shown here.
    fn finished(&mut self, result: &Result<PathBuf, ArchiveError>, window: &mut Window, cx: &mut Context<Self>) -> bool;
}

/// Follow `job` until done. Progress goes to the dialog if it is still open; the result is
/// always reported on the workspace, so closing the dialog lets the job finish in the background.
fn watch_job<V: JobView>(
    view: &mut V,
    job: ArchiveJob,
    refresh: PathBuf,
    workspace: WeakEntity<Workspace>,
    window: &mut Window,
    cx: &mut Context<V>,
) {
    let events = job.events.clone();
    *view.job_mut() = Some(JobState { cancel: job.cancel, progress: Default::default() });
    cx.notify();
    cx.spawn_in(window, async move |this, cx| {
        while let Ok(ev) = events.recv().await {
            let result = match ev {
                ArchiveEvent::Progress(p) => {
                    let _ = this.update(cx, |v, cx| {
                        if let Some(j) = v.job_mut() {
                            j.progress = p;
                        }
                        cx.notify();
                    });
                    continue;
                }
                ArchiveEvent::Done(r) => r,
            };
            let shown = this
                .update_in(cx, |v, window, cx| {
                    *v.job_mut() = None;
                    cx.notify();
                    v.finished(&result, window, cx)
                })
                .unwrap_or(false);
            let _ = workspace.update_in(cx, |w, window, cx| {
                match &result {
                    Ok(path) => {
                        // Its staging folder is never logged; the publishing rename is WayFold's.
                        w.note_own_operation([path.clone()]);
                        w.status = Some(format!("{}: {}", V::DONE, path.display()).into());
                    }
                    Err(ArchiveError::Cancelled) => w.status = Some(format!("{}: cancelled", V::VERB).into()),
                    Err(e) => {
                        w.status = Some(format!("{} failed: {e}", V::VERB).into());
                        if !shown {
                            window.push_notification(format!("{} failed: {e}", V::VERB), cx);
                        }
                    }
                }
                w.load(refresh.clone(), cx);
                cx.notify();
            });
            return;
        }
    })
    .detach();
}

fn job_progress(job: &JobState, total: Option<u64>) -> impl IntoElement {
    let bar = match total.filter(|&t| t > 0) {
        Some(t) => Progress::new("archive-progress").value((job.progress.bytes as f32 / t as f32 * 100.).min(100.)).into_any_element(),
        None => CountingBar { id: "archive-progress".into() }.into_any_element(),
    };
    v_flex().gap_1().child(bar).child(div().text_xs().truncate().child(format!(
        "{} · {} item(s) · {}",
        format_size(job.progress.bytes),
        job.progress.entries,
        job.progress.current
    )))
}

/// The dialog's own focus handle, taken right after `open_dialog` (which focuses the new dialog).
/// `close_dialog` closes the newest dialog, which may be one opened on top of this one (a paste
/// conflict), so this dialog closes only while focus is inside it, i.e. while it is the topmost one.
/// A close skipped that way is kept pending and done once the dialog is topmost again.
#[derive(Default)]
pub(crate) struct OwnDialog {
    pub(crate) handle: Option<FocusHandle>,
    close_pending: bool,
}

impl OwnDialog {
    fn is_topmost(&self, window: &Window, cx: &App) -> bool {
        self.handle.as_ref().is_some_and(|f| f.contains_focused(window, cx))
    }

    pub(crate) fn close(&mut self, window: &mut Window, cx: &mut App) {
        if self.is_topmost(window, cx) {
            window.close_dialog(cx);
        } else {
            self.close_pending = true;
        }
    }

    /// Moves focus onto the dialog itself while it is topmost. A job swaps the footer buttons and
    /// locks the fields, which drops the focus they hold out of the window: the dialog would never
    /// count as topmost again and its close would stay pending forever.
    pub(crate) fn hold_focus(&self, window: &mut Window, cx: &mut App) {
        if let Some(handle) = self.handle.as_ref().filter(|_| self.is_topmost(window, cx)) {
            handle.focus(window, cx);
        }
    }

    /// Called from render: the dialog finished under another one, which is gone now.
    pub(crate) fn close_if_pending(&mut self, window: &mut Window, cx: &mut App) {
        if self.close_pending && self.is_topmost(window, cx) {
            self.close_pending = false;
            window.defer(cx, |window, cx| window.close_dialog(cx));
        }
    }
}

// ----- "Ask each time" destination -----------------------------------------------------------

pub(crate) const NO_FOLDER: &str = "This folder does not exist.";
pub(crate) const CANNOT_WRITE: &str = "WayFold cannot write to this folder.";
const HIDDEN_LEFT_OUT: &str = "Hidden files and folders are left out. Change this in Settings > Compression.";

/// Folder field of the archive dialogs when Settings says "Ask each time" (spec 10 R14/R15). It starts
/// at the tab's folder, Tab completes like the path bar and `Choose…` opens the folder picker. Every
/// change of the text, and every return to the window, is checked off the UI thread; `problem` is the
/// answer for the current text.
pub(crate) struct DestField {
    label: &'static str,
    pub(crate) input: Entity<InputState>,
    base: PathBuf,
    home: PathBuf,
    workspace: WeakEntity<Workspace>,
    /// The text last shown for a real path (start folder, picked folder): that path is used as is,
    /// since a path that is not valid UTF-8 does not survive the round trip through the text.
    shown_path: (String, PathBuf),
    /// Text at the last Tab; a second Tab that finds it unchanged moves on instead of completing.
    tab_text: Option<String>,
    /// Set by the dialog while its job runs: the field is locked then.
    running: bool,
    /// Text of the last check started and of the last one answered; cursor blinks also notify.
    started_text: Option<String>,
    checked_text: Option<String>,
    problem: Option<&'static str>,
    _check: Task<()>,
    _subscriptions: [Subscription; 2],
}

impl DestField {
    /// `None` while Settings says "Same folder".
    fn ask(
        destination: Destination,
        label: &'static str,
        base: &Path,
        workspace: WeakEntity<Workspace>,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<Entity<Self>> {
        (destination == Destination::Ask).then(|| cx.new(|cx| Self::new(label, base.to_path_buf(), workspace, window, cx)))
    }

    fn new(label: &'static str, base: PathBuf, workspace: WeakEntity<Workspace>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let shown = base.display().to_string();
        let input = cx.new(|cx| InputState::new(window, cx).default_value(shown.clone()));
        // Observed, not subscribed: completion and the picker set the text without an input event.
        let observe = cx.observe(&input, |f, _, cx| f.check(cx));
        // A folder made in Finder meanwhile becomes usable on return, without editing the text.
        let activation = cx.observe_window_activation(window, |f, window, cx| {
            if window.is_window_active() {
                f.started_text = None;
                f.check(cx);
            }
        });
        let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| "/".into());
        let mut this = Self {
            label,
            input,
            shown_path: (shown, base.clone()),
            base,
            home,
            workspace,
            tab_text: None,
            running: false,
            started_text: None,
            checked_text: None,
            problem: None,
            _check: Task::ready(()),
            _subscriptions: [observe, activation],
        };
        this.check(cx);
        this
    }

    pub(crate) fn dir(&self, cx: &App) -> PathBuf {
        let text = self.input.read(cx).value();
        if text.as_ref() == self.shown_path.0 {
            return self.shown_path.1.clone();
        }
        resolve_input(&text, &self.base, &self.home)
    }

    /// Why the folder cannot take the output; `None` while the current text is still being checked.
    pub(crate) fn problem(&self, cx: &App) -> Option<&'static str> {
        self.problem.filter(|_| self.is_checked(cx))
    }

    /// The confirm button waits for the check of the current text.
    pub(crate) fn is_valid(&self, cx: &App) -> bool {
        self.is_checked(cx) && self.problem.is_none()
    }

    /// Called from the dialog's render, which renders this field right after.
    fn set_running(field: Option<&Entity<Self>>, running: bool, cx: &mut App) {
        if let Some(f) = field {
            f.update(cx, |f, _| f.running = running);
        }
    }

    fn is_checked(&self, cx: &App) -> bool {
        self.checked_text.as_deref() == Some(self.input.read(cx).value().as_ref())
    }

    fn check(&mut self, cx: &mut Context<Self>) {
        let text = self.input.read(cx).value().to_string();
        if self.tab_text.as_ref() != Some(&text) {
            self.tab_text = None;
        }
        if self.started_text.as_ref() == Some(&text) {
            return;
        }
        self.started_text = Some(text.clone());
        let dir = self.dir(cx);
        let fut = pool::for_path(&dir).run(move || {
            if !dir.is_dir() {
                Some(NO_FOLDER)
            } else if !archive::can_write_into(&dir) {
                Some(CANNOT_WRITE)
            } else {
                None
            }
        });
        self._check = cx.spawn(async move |this, cx| {
            let Some(problem) = fut.await else { return };
            let _ = this.update(cx, |f, cx| {
                (f.checked_text, f.problem) = (Some(text), problem);
                cx.notify();
            });
        });
    }

    fn choose(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let picked = cx.prompt_for_paths(PathPromptOptions { files: false, directories: true, multiple: false, prompt: None });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = picked.await else { return };
            let Some(dir) = paths.into_iter().next() else { return };
            let _ = this.update_in(cx, |f, window, cx| {
                let shown = dir.display().to_string();
                f.shown_path = (shown.clone(), dir);
                f.input.update(cx, |i, cx| i.set_value(shown, window, cx));
            });
        })
        .detach();
    }

    /// Tab completes the folder; with nothing left to complete it moves focus on (design focus order).
    fn tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.input.read(cx).value().to_string();
        let complete_folder = text.ends_with('/') && self.is_valid(cx);
        if complete_folder || self.tab_text.as_ref() == Some(&text) {
            self.tab_text = None;
            cx.propagate();
            return;
        }
        self.tab_text = Some(text);
        let hidden = self.workspace.upgrade().is_some_and(|w| w.read(cx).filters.show_hidden);
        crate::ui::path_complete::complete(&self.input, &self.base, &self.home, hidden, window, cx);
    }
}

impl Render for DestField {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = palette(cx);
        let problem = self.problem(cx);
        let running = self.running;
        v_flex()
            .gap_1()
            .child(
                h_flex()
                    .gap_2()
                    .child(div().text_sm().child(self.label))
                    .child(
                        div()
                            .flex_1()
                            .key_context(PATH_INPUT)
                            .on_action(cx.listener(|f, _: &CompletePath, window, cx| f.tab(window, cx)))
                            .child(Input::new(&self.input).aria_label(self.label).disabled(running)),
                    )
                    .child(
                        Button::new("arc-dest-choose")
                            .label("Choose…")
                            .disabled(running)
                            .on_click(cx.listener(|f, _, window, cx| f.choose(window, cx))),
                    ),
            )
            .when_some(problem, |d, e| d.child(div().text_xs().text_color(p.danger).child(format!("⚠ {e}"))))
    }
}

fn name_of(p: &Path) -> String {
    p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

// ----- create ----------------------------------------------------------------------------

pub struct CreateArchiveView {
    sources: Vec<PathBuf>,
    dest_dir: PathBuf,
    workspace: WeakEntity<Workspace>,
    name: Entity<InputState>,
    format: ArchiveFormat,
    /// "Ask each time": the folder field; `None` saves into `dest_dir`.
    pub(crate) ask: Option<Entity<DestField>>,
    exclude_hidden: bool,
    job: Option<JobState>,
    pub(crate) own_dialog: OwnDialog,
    error: Option<String>,
}

impl CreateArchiveView {
    pub fn new(
        sources: Vec<PathBuf>,
        dest_dir: PathBuf,
        workspace: WeakEntity<Workspace>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let default = match sources.as_slice() {
            [one] => name_of(one),
            _ => "Archive".to_string(),
        };
        let name = cx.new(|cx| InputState::new(window, cx).default_value(default));
        let settings = cx.global::<Settings>();
        let exclude_hidden = settings.exclude_hidden;
        let ask = DestField::ask(settings.archive_destination, "Save in", &dest_dir, workspace.clone(), window, cx);
        if let Some(f) = &ask {
            cx.observe(f, |_, _, cx| cx.notify()).detach();
        }
        Self {
            sources,
            dest_dir,
            workspace,
            name,
            format: ArchiveFormat::Zip,
            ask,
            exclude_hidden,
            job: None,
            own_dialog: OwnDialog::default(),
            error: None,
        }
    }

    fn target_dir(&self, cx: &App) -> PathBuf {
        self.ask.as_ref().map_or_else(|| self.dest_dir.clone(), |f| f.read(cx).dir(cx))
    }

    fn file_name(&self, cx: &App) -> OsString {
        let base = self.name.read(cx).value().trim().to_string();
        let ext = self.format.extension();
        if base.to_lowercase().ends_with(ext) { base.into() } else { format!("{base}{ext}").into() }
    }

    fn create(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let name = self.file_name(cx);
        if self.name.read(cx).value().trim().is_empty() || wayfold_core::ops::validate_name(&name).is_err() {
            self.error = Some("Enter a valid archive name".into());
            cx.notify();
            return;
        }
        if self.ask.as_ref().is_some_and(|f| !f.read(cx).is_valid(cx)) {
            return;
        }
        self.error = None;
        let dir = self.target_dir(cx);
        let job = archive::start_create(archive::CreateRequest {
            sources: self.sources.clone(),
            dest: dir.join(name),
            format: self.format,
            exclude_hidden: self.exclude_hidden,
        });
        self.own_dialog.hold_focus(window, cx);
        let ws = self.workspace.clone();
        watch_job(self, job, dir, ws, window, cx);
    }
}

impl JobView for CreateArchiveView {
    const DONE: &'static str = "Archive created";
    const VERB: &'static str = "Create archive";

    fn job_mut(&mut self) -> &mut Option<JobState> {
        &mut self.job
    }

    fn finished(&mut self, result: &Result<PathBuf, ArchiveError>, window: &mut Window, cx: &mut Context<Self>) -> bool {
        match result {
            Ok(_) => {
                self.own_dialog.close(window, cx);
                false
            }
            Err(e) => {
                // The footer drops the focused Stop button; keep focus so Escape still works.
                self.own_dialog.hold_focus(window, cx);
                self.error = Some(e.to_string());
                true
            }
        }
    }
}

impl Render for CreateArchiveView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.own_dialog.close_if_pending(window, cx);
        let p = palette(cx);
        let running = self.job.is_some();
        DestField::set_running(self.ask.as_ref(), running, cx);
        let current = self.format;
        let shown: Vec<String> = self.sources.iter().take(8).map(|s| name_of(s)).collect();
        let more = self.sources.len().saturating_sub(shown.len());
        v_flex()
            .gap_2()
            .child(field("Archive name", Input::new(&self.name).disabled(running)))
            .child(h_flex().gap_2().children(ArchiveFormat::CREATE.into_iter().map(|f| {
                Button::new(f.label())
                    .small()
                    .label(f.label())
                    .selected(current == f)
                    .when(current == f, |b| b.primary())
                    .disabled(running)
                    .on_click(cx.listener(move |v, _, _, cx| {
                        v.format = f;
                        cx.notify();
                    }))
            })))
            .map(|d| match &self.ask {
                Some(f) => d.child(f.clone()),
                None => d.child(div().debug_selector(|| "arc-saved-as".into()).text_sm().text_color(p.muted).child(format!(
                    "Will be saved as {} in {}",
                    self.file_name(cx).to_string_lossy(),
                    self.dest_dir.display()
                ))),
            })
            .child(
                v_flex()
                    .p_2()
                    .gap_1()
                    .border_1()
                    .border_color(p.line)
                    .rounded_md()
                    .text_sm()
                    .child(div().text_xs().text_color(p.muted).child(format!("{} selected item(s)", self.sources.len())))
                    .children(shown.into_iter().map(|n| div().truncate().child(n)))
                    .when(more > 0, |d| d.child(div().text_color(p.muted).child(format!("and {more} more")))),
            )
            .when(self.exclude_hidden, |d| {
                d.child(div().debug_selector(|| "arc-hidden-note".into()).text_xs().text_color(p.muted).child(HIDDEN_LEFT_OUT))
            })
            .when_some(self.job.as_ref(), |d, j| d.child(job_progress(j, None)))
            .when_some(self.error.clone(), |d, e| d.child(div().text_color(p.danger).child(format!("⚠ {e}"))))
            .child(
                footer(cx)
                    .when(running, |f| {
                        f.child(Button::new("arc-bg").label("Run in background").on_click(|_, window, cx| window.close_dialog(cx))).child(
                            Button::new("arc-stop").label("Stop").on_click(cx.listener(|v, _, _, cx| {
                                if let Some(j) = &v.job {
                                    j.cancel.cancel();
                                }
                                cx.notify();
                            })),
                        )
                    })
                    .when(!running, |f| {
                        f.child(Button::new("arc-cancel").label("Cancel").on_click(|_, window, cx| window.close_dialog(cx))).child(
                            Button::new("arc-create")
                                .primary()
                                .label("Create")
                                .disabled(self.ask.as_ref().is_some_and(|f| !f.read(cx).is_valid(cx)))
                                .on_click(cx.listener(|v, _, window, cx| v.create(window, cx))),
                        )
                    }),
            )
    }
}

// ----- extract ---------------------------------------------------------------------------

enum ListState {
    Loading,
    Ready(Listing),
    Failed(ArchiveError),
}

pub struct ExtractArchiveView {
    archive: PathBuf,
    format: Option<ArchiveFormat>,
    dest_dir: PathBuf,
    /// "Ask each time": the folder field; `None` expands into `dest_dir`.
    pub(crate) ask: Option<Entity<DestField>>,
    workspace: WeakEntity<Workspace>,
    name: Entity<InputState>,
    password: Entity<InputState>,
    needs_password: bool,
    listing: ListState,
    selected: Option<usize>,
    preview: Option<String>,
    job: Option<JobState>,
    pub(crate) own_dialog: OwnDialog,
    error: Option<String>,
    /// Dropping the dialog (or relisting) stops a running listing.
    list_cancel: Option<CancelGuard>,
    _tasks: Vec<Task<()>>,
}

impl ExtractArchiveView {
    pub fn new(archive: PathBuf, dest_dir: PathBuf, workspace: WeakEntity<Workspace>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let out = archive::output_name(&archive).to_string_lossy().into_owned();
        let name = cx.new(|cx| InputState::new(window, cx).default_value(out));
        let password = cx.new(|cx| InputState::new(window, cx).masked(true).placeholder("Password"));
        let ask = DestField::ask(cx.global::<Settings>().extract_destination, "Expand in", &dest_dir, workspace.clone(), window, cx);
        if let Some(f) = &ask {
            cx.observe(f, |_, _, cx| cx.notify()).detach();
        }
        let mut this = Self {
            format: ArchiveFormat::detect(&archive),
            archive,
            dest_dir,
            ask,
            workspace,
            name,
            password,
            needs_password: false,
            listing: ListState::Loading,
            selected: None,
            preview: None,
            job: None,
            own_dialog: OwnDialog::default(),
            error: None,
            list_cancel: None,
            _tasks: Vec::new(),
        };
        this.load_listing(cx);
        this
    }

    /// Never logged or kept beyond the request.
    fn password(&self, cx: &App) -> Option<String> {
        let p = self.password.read(cx).value().to_string();
        (!p.is_empty()).then_some(p)
    }

    fn load_listing(&mut self, cx: &mut Context<Self>) {
        self.listing = ListState::Loading;
        let (path, pw) = (self.archive.clone(), self.password(cx));
        let cancel = CancelToken::new();
        self.list_cancel = Some(CancelGuard(cancel.clone()));
        let fut = pool::cpu().run(move || archive::list_entries(&path, pw.as_deref(), &cancel));
        self._tasks.push(cx.spawn(async move |this, cx| {
            let Some(r) = fut.await else { return };
            this.update(cx, |v, cx| {
                match r {
                    Ok(l) => {
                        v.needs_password |= l.entries.iter().any(|e| e.encrypted);
                        v.listing = ListState::Ready(l);
                    }
                    Err(e) => {
                        v.needs_password |= matches!(e, ArchiveError::PasswordRequired | ArchiveError::WrongPassword);
                        v.listing = ListState::Failed(e);
                    }
                }
                cx.notify();
            })
            .ok();
        }));
    }

    fn entries(&self) -> &[ArchiveEntry] {
        match &self.listing {
            ListState::Ready(l) => &l.entries,
            _ => &[],
        }
    }

    fn select(&mut self, ix: usize, cx: &mut Context<Self>) {
        self.selected = Some(ix);
        self.preview = None;
        let Some(entry) = self.entries().get(ix).filter(|e| e.kind == EntryKind::File) else {
            cx.notify();
            return;
        };
        let (path, pw, name) = (self.archive.clone(), self.password(cx), entry.name.clone());
        let fut = pool::cpu().run(move || archive::preview_entry(&path, pw.as_deref(), &name, PREVIEW_BYTES));
        self._tasks.push(cx.spawn(async move |this, cx| {
            let Some(r) = fut.await else { return };
            this.update(cx, |v, cx| {
                if v.selected == Some(ix) {
                    v.preview = Some(match r {
                        Ok(bytes) => preview_text(&bytes),
                        Err(e) => e.to_string(),
                    });
                    cx.notify();
                }
            })
            .ok();
        }));
        cx.notify();
    }

    fn extract(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let name: OsString = self.name.read(cx).value().trim().to_string().into();
        if wayfold_core::ops::validate_name(&name).is_err() {
            self.error = Some("Enter a valid folder name".into());
            cx.notify();
            return;
        }
        if self.ask.as_ref().is_some_and(|f| !f.read(cx).is_valid(cx)) {
            return;
        }
        self.error = None;
        let dir = self.ask.as_ref().map_or_else(|| self.dest_dir.clone(), |f| f.read(cx).dir(cx));
        let job = archive::start_extract(archive::ExtractRequest {
            archive: self.archive.clone(),
            dest_dir: dir.clone(),
            name,
            password: self.password(cx),
            limits: Limits::default(),
        });
        self.own_dialog.hold_focus(window, cx);
        let ws = self.workspace.clone();
        watch_job(self, job, dir, ws, window, cx);
    }
}

/// Text when the bytes look like text, else a short binary note.
fn preview_text(bytes: &[u8]) -> String {
    let text = String::from_utf8_lossy(bytes);
    let suspicious = text.chars().filter(|c| *c == '\u{FFFD}' || (c.is_control() && !c.is_whitespace())).count();
    if suspicious * 20 > text.chars().count().max(1) { format!("Binary data ({} bytes previewed)", bytes.len()) } else { text.into_owned() }
}

impl JobView for ExtractArchiveView {
    const DONE: &'static str = "Extracted";
    const VERB: &'static str = "Extract";

    fn job_mut(&mut self) -> &mut Option<JobState> {
        &mut self.job
    }

    fn finished(&mut self, result: &Result<PathBuf, ArchiveError>, window: &mut Window, cx: &mut Context<Self>) -> bool {
        match result {
            Ok(_) => {
                self.own_dialog.close(window, cx);
                false
            }
            Err(e) => {
                self.own_dialog.hold_focus(window, cx);
                self.needs_password |= matches!(e, ArchiveError::PasswordRequired | ArchiveError::WrongPassword);
                self.error = Some(e.to_string());
                true
            }
        }
    }
}

impl Render for ExtractArchiveView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.own_dialog.close_if_pending(window, cx);
        let p = palette(cx);
        let running = self.job.is_some();
        DestField::set_running(self.ask.as_ref(), running, cx);
        let count = self.entries().len();
        let total: u64 = self.entries().iter().filter_map(|e| e.size).sum();
        let list = uniform_list(
            "arc-entries",
            count,
            cx.processor(|v: &mut ExtractArchiveView, range: std::ops::Range<usize>, _, cx| {
                let p = palette(cx);
                let selected = v.selected;
                range
                    .filter_map(|i| v.entries().get(i).map(|e| (i, e.clone())))
                    .map(|(i, e)| {
                        let kind = match e.kind {
                            EntryKind::Dir => "Folder".to_string(),
                            EntryKind::Symlink => "Link".to_string(),
                            EntryKind::HardLink => "Hard link".to_string(),
                            EntryKind::Special => "Special (blocked)".to_string(),
                            EntryKind::File => e.size.map(format_size).unwrap_or_else(|| "—".into()),
                        };
                        h_flex()
                            .id(("arc-row", i))
                            .h(px(ROW_H))
                            .px_2()
                            .gap_2()
                            .text_sm()
                            .cursor_pointer()
                            .when(selected == Some(i), |d| d.bg(p.selection))
                            .hover(|s| s.bg(p.hover))
                            .child(div().flex_1().truncate().child(e.name.clone()))
                            .when(e.encrypted, |d| d.child(div().text_xs().text_color(p.muted).child("encrypted")))
                            .child(div().w(px(110.)).text_color(p.muted).child(kind))
                            .on_click(cx.listener(move |v, _, _, cx| v.select(i, cx)))
                            .into_any_element()
                    })
                    .collect()
            }),
        )
        .h_full();
        let status = match &self.listing {
            ListState::Loading => "Reading archive…".to_string(),
            ListState::Ready(l) if l.truncated => format!("First {count} entries shown"),
            ListState::Ready(_) => format!("{count} entries · {}", format_size(total)),
            ListState::Failed(e) => e.to_string(),
        };
        let listing_failed = matches!(self.listing, ListState::Failed(_));
        v_flex()
            .gap_2()
            .child(div().text_sm().text_color(p.muted).child(format!(
                "{} · {}",
                name_of(&self.archive),
                self.format.map_or("Unknown", |f| f.label())
            )))
            .child(
                h_flex().gap_2().h(px(240.)).child(div().flex_1().h_full().border_1().border_color(p.line).rounded_md().child(list)).child(
                    div()
                        .id("arc-preview")
                        .w(px(300.))
                        .h_full()
                        .p_2()
                        .border_1()
                        .border_color(p.line)
                        .rounded_md()
                        .overflow_y_scroll()
                        .text_xs()
                        .font_family("monospace")
                        .child(self.preview.clone().unwrap_or_else(|| "Select a file to preview its beginning.".into())),
                ),
            )
            .child(div().text_xs().text_color(if listing_failed { p.danger } else { p.muted }).child(status))
            .child(field("Extract into a new folder named", Input::new(&self.name).disabled(running)))
            .map(|d| match &self.ask {
                Some(f) => d.child(f.clone()).child(
                    div()
                        .text_xs()
                        .text_color(p.muted)
                        .child(format!("A new folder named \"{}\" is created here.", self.name.read(cx).value().trim())),
                ),
                None => d.child(
                    div()
                        .text_xs()
                        .text_color(p.muted)
                        .child(format!("in {} (a free name is chosen if it exists)", self.dest_dir.display())),
                ),
            })
            .when(self.needs_password, |d| {
                d.child(field(
                    "Password",
                    Input::new(&self.password).content_type(InputContentType::Password).mask_toggle().disabled(running),
                ))
                .when(listing_failed, |d| {
                    d.child(
                        Button::new("arc-unlock")
                            .small()
                            .label("Read with password")
                            .on_click(cx.listener(|v, _, _, cx| v.load_listing(cx))),
                    )
                })
            })
            .when_some(self.job.as_ref(), |d, j| d.child(job_progress(j, Some(total))))
            .when_some(self.error.clone(), |d, e| {
                d.child(div().debug_selector(|| "arc-error".into()).text_color(p.danger).child(format!("⚠ {e}")))
            })
            .child(
                footer(cx)
                    .when(running, |f| {
                        f.child(Button::new("arc-bg").label("Run in background").on_click(|_, window, cx| window.close_dialog(cx))).child(
                            Button::new("arc-stop").label("Stop").on_click(cx.listener(|v, _, _, cx| {
                                if let Some(j) = &v.job {
                                    j.cancel.cancel();
                                }
                                cx.notify();
                            })),
                        )
                    })
                    .when(!running, |f| {
                        f.child(Button::new("arc-cancel").label("Cancel").on_click(|_, window, cx| window.close_dialog(cx))).child(
                            Button::new("arc-extract")
                                .primary()
                                .label("Extract")
                                .disabled(self.format.is_none() || self.ask.as_ref().is_some_and(|f| !f.read(cx).is_valid(cx)))
                                .on_click(cx.listener(|v, _, window, cx| v.extract(window, cx))),
                        )
                    }),
            )
    }
}
