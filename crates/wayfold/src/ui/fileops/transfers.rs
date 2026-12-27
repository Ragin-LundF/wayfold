//! Transfer queue drawer and conflict dialog (F03), and the sidebar's activity card with its footer chip
//! (RD-10). Workers report through events; this file only turns them into view state and forwards user decisions.

use crate::terminal_view::StatusBadge;
use crate::ui::browser::icon;
use crate::ui::shell::dialog_chrome::{self, footer};
use crate::ui::shell::theme::{PANE_HEADER_H, Palette, STATUS_H, palette};
use crate::ui::shell::workspace::Workspace;
use gpui_kit::base::Progress as BaseProgress;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::progress::Progress;
use gpui_kit::component::{ActiveTheme as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::cell::Cell;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};
use wayfold_core::fs::{display_path, format_size, is_virtual, same_connection};
use wayfold_core::ops::{
    self, ConflictAction, ConflictResolution, ItemOutcome, TransferEvent, TransferHandle, TransferMode, TransferRequest, TransferState,
    Verify, VerifyProblem,
};
use wayfold_core::platform::admin::AdminOp;

/// The transfer verb shown in the UI.
pub(crate) fn verb(mode: TransferMode) -> &'static str {
    match mode {
        TransferMode::Copy => "Copy",
        TransferMode::Move => "Move",
    }
}

pub struct TransferView {
    pub id: String,
    pub label: String,
    pub dest: PathBuf,
    pub mode: TransferMode,
    pub state: TransferState,
    pub totals: Option<(u64, u64)>,
    pub bytes_done: u64,
    pub items_done: u64,
    pub current: Option<PathBuf>,
    pub errors: Vec<String>,
    /// Whether an item failed for lack of permission (offers Full Disk Access).
    pub permission_denied: bool,
    /// Submitted sources and the paths that failed (for Retry).
    pub sources: Vec<PathBuf>,
    pub failed: Vec<PathBuf>,
    /// Reviewed sync names, in source order. Retry must keep the same names and no-replace policy.
    pub sync_names: Option<Vec<OsString>>,
    /// The verify result (FW-24); `None` while nothing was verified.
    pub verify: Option<Vec<VerifyProblem>>,
    /// A one-off "Check copies" mode (Paste and Verify), kept so Retry checks the same way.
    pub verify_override: Option<Verify>,
    pub started: Instant,
    pub handle: Rc<TransferHandle>,
    /// False for the reverse transfer of an undo: its own undo steps are not recorded (no redo).
    pub records_undo: bool,
    /// Whether an item finished, and whether an undo step was recorded (to say a transfer can't be undone).
    pub done_any: bool,
    pub undo_recorded: bool,
    /// Items an undo refused to move back, appended to the final message so it cannot hide them.
    pub undo_refusals: Option<String>,
}

impl TransferView {
    /// Whether it copies to, from or on a server (the remote worker: no undo or admin retry).
    fn is_remote(&self) -> bool {
        self.sources.iter().chain([&self.dest]).any(|p| is_virtual(p))
    }

    fn percent(&self) -> Option<f32> {
        self.totals.map(|(b, _)| if b == 0 { 100. } else { self.bytes_done as f32 / b as f32 * 100. })
    }

    /// Indices of the submitted sources that had failures (whole items, also for a failure deep inside a folder).
    fn failed_indices(&self) -> impl Iterator<Item = usize> + '_ {
        (0..self.sources.len()).filter(|&i| self.failed.iter().any(|f| f.starts_with(&self.sources[i])))
    }

    fn speed_eta(&self) -> Option<String> {
        let (total, _) = self.totals?;
        let secs = self.started.elapsed().as_secs_f64();
        if secs < 1.0 || self.bytes_done == 0 {
            return None;
        }
        let rate = self.bytes_done as f64 / secs;
        let left = total.saturating_sub(self.bytes_done) as f64 / rate;
        Some(format!("{}/s · {:.0}s left", format_size(rate as u64), left))
    }
}

/// The root paths a transfer touches: each item at its destination, and for a move its source too.
fn transfer_roots(mode: TransferMode, sources: &[PathBuf], dest: &Path) -> Vec<PathBuf> {
    let source = |s: &PathBuf| (mode == TransferMode::Move).then(|| s.clone());
    sources.iter().flat_map(|s| s.file_name().map(|name| dest.join(name)).into_iter().chain(source(s))).collect()
}

impl Workspace {
    /// Retry (F03): resubmit the sources that had failures; existing partial results go
    /// through the normal conflict dialog, nothing is overwritten silently.
    pub fn retry_transfer(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(t) = self.transfers.iter().find(|t| t.id == id) else { return };
        let failed: Vec<usize> = t.failed_indices().collect();
        let retry = failed.iter().map(|&i| t.sources[i].clone()).collect();
        let names = t.sync_names.as_ref().map(|names| failed.iter().map(|&i| names[i].clone()).collect());
        let (mode, dest, verify, records_undo) = (t.mode, t.dest.clone(), t.verify_override, t.records_undo);
        // A Retry of a move-back keeps the items the undo refused in its final message.
        let refusals = t.undo_refusals.clone();
        let default_verify = cx.global::<crate::app::settings_model::Settings>().transfer_verify;
        let request = TransferRequest { mode, sources: retry, dest_dir: dest, verify: verify.unwrap_or(default_verify), names };
        self.submit_transfer(request, verify, records_undo, refusals, window, cx);
    }

    /// Keeps the activity card's transfers visible for a moment after the last transfer ended.
    fn linger_transfers(&mut self, cx: &mut Context<Self>) {
        self.transfer_lingers += 1;
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(LINGER).await;
            this.update(cx, |w, cx| {
                w.transfer_lingers -= 1;
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    pub fn active_transfer_count(&self) -> usize {
        self.transfers.iter().filter(|t| !t.state.is_final()).count()
    }

    /// Stops every transfer that has not finished; each ends as `Cancelled`.
    pub fn cancel_transfers(&self) {
        self.transfers.iter().filter(|t| !t.state.is_final()).for_each(|t| t.handle.cancel());
    }

    /// Submit a transfer: the request (sources + destination) is captured now (F01/F03).
    pub fn start_transfer(
        &mut self,
        mode: TransferMode,
        sources: Vec<PathBuf>,
        dest: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.start_verified_transfer(mode, sources, dest, None, window, cx);
    }

    /// Like `start_transfer`; `verify` overrides the Settings default "Check copies" (T-290).
    pub fn start_verified_transfer(
        &mut self,
        mode: TransferMode,
        sources: Vec<PathBuf>,
        dest: PathBuf,
        verify: Option<Verify>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let default_verify = cx.global::<crate::app::settings_model::Settings>().transfer_verify;
        let request = TransferRequest { mode, sources, dest_dir: dest, verify: verify.unwrap_or(default_verify), names: None };
        self.submit_transfer(request, verify, true, None, window, cx);
    }

    /// Starts one reviewed sync step: exact names, never replaces. Returns the transfer id, `None` when nothing was started.
    pub(crate) fn start_sync_copy(
        &mut self,
        step: wayfold_core::tools::compare::CopyStep,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<String> {
        let verify = cx.global::<crate::app::settings_model::Settings>().transfer_verify;
        let request =
            TransferRequest { mode: TransferMode::Copy, sources: step.sources, dest_dir: step.dest_dir, verify, names: Some(step.names) };
        self.submit_transfer(request, None, true, None, window, cx)
    }

    /// Runs `request` through the queue (drawer, conflict dialog, cancel). `verify_override` is kept for
    /// Retry; `records_undo` is false for the reverse transfer of an undo, and `undo_refusals` are the
    /// items that undo refused to move back. Returns the transfer id, `None` when nothing was started.
    pub(crate) fn submit_transfer(
        &mut self,
        request: TransferRequest,
        verify_override: Option<Verify>,
        records_undo: bool,
        undo_refusals: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<String> {
        let (mode, sources, dest) = (request.mode, request.sources.clone(), request.dest_dir.clone());
        if sources.is_empty() {
            return None;
        }
        let across = |p: &PathBuf| (is_virtual(p) || is_virtual(&dest)) && !same_connection(p, &dest);
        if mode == TransferMode::Move && sources.iter().any(across) {
            self.notify_status(ops::MOVE_ACROSS, cx);
            return None;
        }
        let label = match sources.as_slice() {
            [one] => one.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
            many => format!("{} items", many.len()),
        };
        let sync_names = request.names.clone();
        match &sync_names {
            Some(names) => self.note_own_operation(names.iter().map(|name| dest.join(name))),
            None => self.note_own_operation(transfer_roots(mode, &sources, &dest)),
        }
        let handle = Rc::new(ops::start_transfer(request));
        let id = handle.id.clone();
        self.transfers.push(TransferView {
            id: handle.id.clone(),
            label,
            dest,
            mode,
            state: TransferState::Planning,
            totals: None,
            bytes_done: 0,
            items_done: 0,
            current: None,
            errors: vec![],
            permission_denied: false,
            sources,
            failed: vec![],
            sync_names,
            verify: None,
            verify_override,
            started: Instant::now(),
            handle: handle.clone(),
            records_undo,
            done_any: false,
            undo_recorded: false,
            undo_refusals,
        });
        self.watch_transfer(handle, window, cx);
        cx.notify();
        Some(id)
    }

    pub fn watch_transfer_pub(&mut self, handle: Rc<TransferHandle>, window: &mut Window, cx: &mut Context<Self>) {
        self.watch_transfer(handle, window, cx);
    }

    fn watch_transfer(&mut self, handle: Rc<TransferHandle>, window: &mut Window, cx: &mut Context<Self>) {
        let events = handle.events.clone();
        let id = handle.id.clone();
        let task = cx.spawn_in(window, async move |this, cx| {
            while let Ok(ev) = events.recv().await {
                let mut batch = vec![ev];
                while let Ok(e) = events.try_recv() {
                    batch.push(e);
                }
                let alive = this.update_in(cx, |w, window, cx| {
                    for ev in batch {
                        w.apply_transfer_event(&id, ev, window, cx);
                    }
                    cx.notify();
                });
                if alive.is_err() {
                    return;
                }
            }
        });
        self.transfer_tasks.push(task);
    }

    fn apply_transfer_event(&mut self, id: &str, ev: TransferEvent, window: &mut Window, cx: &mut Context<Self>) {
        let Some(t) = self.transfers.iter_mut().find(|t| t.id == id) else { return };
        // The idle time starts when the transfer ends (`transfer_runs_on` holds the connection until then).
        if t.is_remote() && matches!(ev, TransferEvent::State(s) if s.is_final()) {
            for path in t.sources.first().into_iter().chain([&t.dest]) {
                crate::ui::remote::touch(path, cx);
            }
        }
        match ev {
            TransferEvent::State(s) => {
                t.state = s;
                if s.is_final() {
                    let dest = t.dest.clone();
                    let msg = match s {
                        // A copy with Replace or Merge, a move to another volume with Replace or Keep both, or a huge copy.
                        TransferState::Completed if t.records_undo && t.done_any && !t.undo_recorded => {
                            format!("{} finished; it can't be undone", t.label)
                        }
                        TransferState::Completed => format!("{} finished", t.label),
                        TransferState::Failed => format!("{} finished with {} error(s)", t.label, t.failed.len()),
                        _ => format!("{} cancelled; sources kept", t.label),
                    };
                    let msg = match &t.undo_refusals {
                        Some(refusals) => format!("{msg}; {refusals}"),
                        None => msg,
                    };
                    let denied = t.permission_denied;
                    let admin_retry = if denied { admin_ops(t) } else { vec![] };
                    self.status = Some(msg.into());
                    crate::ui::fileops::fda::offer_on_status(self, denied, cx);
                    self.offer_admin(admin_retry, cx);
                    if self.active_transfer_count() == 0 {
                        self.linger_transfers(cx);
                    }
                    if self.cache.get(&dest).is_some() {
                        self.load(dest, cx);
                    }
                    // Moved sources leave the results; the renames of a same-volume move were applied at `Undo`.
                    crate::ui::browser::search::refresh_results(self, &[], cx);
                    // Moved or deleted shelf items show as missing.
                    crate::ui::stack::shelf::check_missing(cx);
                }
            }
            TransferEvent::Totals { bytes, items } => t.totals = Some((bytes, items)),
            TransferEvent::Progress { bytes_done, items_done, current } => {
                t.bytes_done = bytes_done;
                t.items_done = items_done;
                // The item being copied stays WayFold's for its whole copy, however long it takes.
                let item = t.sources.iter().enumerate().find(|(_, s)| current.starts_with(s)).map(|(i, s)| {
                    if let Some(name) = t.sync_names.as_ref().and_then(|names| names.get(i)) {
                        vec![t.dest.join(name)]
                    } else {
                        transfer_roots(t.mode, std::slice::from_ref(s), &t.dest)
                    }
                });
                t.current = Some(current);
                self.note_own_operation(item.unwrap_or_default());
            }
            TransferEvent::Conflict { source, existing } => {
                let handle = t.handle.clone();
                open_conflict_dialog(handle, source, existing, window, cx);
            }
            TransferEvent::Item(r) => match r.outcome {
                ItemOutcome::Failed(e) => {
                    // Full Disk Access and the administrator retry are about this Mac's disk only.
                    t.permission_denied |= !t.is_remote() && wayfold_core::platform::is_permission_error(&e);
                    t.errors.push(format!("{}: {e}", display_path(&r.path)));
                    t.failed.push(r.path.clone());
                }
                ItemOutcome::Skipped(why) => t.errors.push(format!("Skipped {}: {why}", display_path(&r.path))),
                ItemOutcome::Done(to) => {
                    t.done_any = true;
                    let source = (t.mode == TransferMode::Move).then_some(r.path);
                    self.note_own_operation(source.into_iter().chain([to]));
                }
            },
            TransferEvent::Moved(paths) => {
                self.clear_moved(&paths);
                for p in paths.iter().filter_map(|p| p.parent()) {
                    if self.cache.get(p).is_some() {
                        self.load(p.to_path_buf(), cx);
                    }
                }
            }
            TransferEvent::Undo(u) => {
                t.undo_recorded = true;
                let record = t.records_undo;
                crate::ui::browser::search::refresh_results(self, &crate::ui::browser::search::renamed_pairs(&u), cx);
                if record {
                    self.record_undo(u, cx);
                }
            }
            TransferEvent::Verified(problems) => t.verify = Some(problems),
        }
    }
}

/// The failed items again, as administrator operations.
fn admin_ops(t: &TransferView) -> Vec<AdminOp> {
    // An administrator copy can neither use the reviewed sync names nor keep the never-replace rule.
    if t.sync_names.is_some() {
        return vec![];
    }
    let dest_dir = t.dest.clone();
    let op = |src: PathBuf| match t.mode {
        TransferMode::Copy => AdminOp::Copy { src, dest_dir: dest_dir.clone() },
        TransferMode::Move => AdminOp::Move { src, dest_dir: dest_dir.clone() },
    };
    t.failed_indices().map(|i| op(t.sources[i].clone())).collect()
}

/// Conflict: skip, keep both, merge (folder on folder only), replace; "apply to remaining".
/// Nothing is preselected: Return chooses nothing, Escape skips this item only (the dialog closes
/// unanswered, which `SkipIfUnanswered` resolves as Skip without "apply to remaining").
fn open_conflict_dialog(handle: Rc<TransferHandle>, source: PathBuf, existing: PathBuf, window: &mut Window, cx: &mut App) {
    // A link to a folder is not a folder here, as in the worker's merge check.
    let is_folder = |p: &PathBuf| std::fs::symlink_metadata(p).is_ok_and(|m| m.is_dir());
    // Nothing is merged on or from a server.
    let remote = is_virtual(&source) || is_virtual(&existing);
    let folders = !remote && is_folder(&source) && is_folder(&existing);
    let apply_all = Rc::new(Cell::new(false));
    let unanswered = SkipIfUnanswered { handle, answered: Rc::new(Cell::new(false)) };
    dialog_chrome::open(window, cx, move |dialog, _, cx| {
        let (handle, answered) = (&unanswered.handle, &unanswered.answered);
        let p = palette(cx);
        let choose = |action: ConflictAction, handle: Rc<TransferHandle>, apply_all: Rc<Cell<bool>>, answered: Rc<Cell<bool>>| {
            move |_: &ClickEvent, window: &mut Window, cx: &mut App| {
                answered.set(true);
                handle.resolve(ConflictResolution { action, apply_to_remaining: apply_all.get() });
                window.close_dialog(cx);
            }
        };
        let (h, a, d) = (handle.clone(), apply_all.clone(), answered.clone());
        let checked = apply_all.get();
        let a2 = apply_all.clone();
        dialog
            .title("An item with this name already exists")
            .w(px(560.))
            .overlay_closable(false)
            .on_ok(|_, _, _| false)
            .close_button(false)
            .child(
                v_flex()
                    .gap_3()
                    .p_2()
                    .child(div().text_color(p.muted).child(SharedString::from(format!("Source: {}", display_path(&source)))))
                    .child(div().text_color(p.muted).child(SharedString::from(format!("Existing: {}", display_path(&existing)))))
                    .child(div().child(if remote {
                        "Replace removes the existing item once the new copy is complete: on a server it is deleted, on this Mac it goes to the Trash."
                    } else {
                        "Replace moves the existing item to the Trash."
                    }))
                    .when(folders, |col| col.child(div().child("Merge adds the items to the existing folder; it cannot be undone.")))
                    .child(Checkbox::new("apply-all").label("Apply to remaining conflicts").checked(checked).on_click(
                        move |v, window, _| {
                            a2.set(*v);
                            window.refresh();
                        },
                    )),
            )
            .footer(
                footer(cx)
                    .child(Button::new("skip").label("Skip").on_click(choose(ConflictAction::Skip, h.clone(), a.clone(), d.clone())))
                    .child(Button::new("keep").label("Keep Both").on_click(choose(
                        ConflictAction::KeepBoth,
                        h.clone(),
                        a.clone(),
                        d.clone(),
                    )))
                    .when(folders, |row| {
                        row.child(
                            Button::new("merge").label("Merge").tooltip("Merge: add the contents to the existing folder").on_click(choose(
                                ConflictAction::Merge,
                                h.clone(),
                                a.clone(),
                                d.clone(),
                            )),
                        )
                    })
                    .child(Button::new("replace").danger().label("Replace").on_click(choose(ConflictAction::Replace, h, a, d))),
            )
    });
}

/// Owned by the conflict dialog's builder, so it drops with the dialog. `close_dialog` closes the
/// newest dialog without running `on_close` (e.g. another dialog closing itself while this one is
/// on top): the transfer must still get an answer, and skipping replaces nothing. On window close
/// this Skip races the transfer's receiver being dropped, so the item may be skipped or the job cancelled.
struct SkipIfUnanswered {
    handle: Rc<TransferHandle>,
    answered: Rc<Cell<bool>>,
}

impl Drop for SkipIfUnanswered {
    fn drop(&mut self) {
        if !self.answered.get() {
            self.handle.resolve(ConflictResolution { action: ConflictAction::Skip, apply_to_remaining: false });
        }
    }
}

pub fn render_queue(w: &Workspace, cx: &mut Context<Workspace>) -> impl IntoElement {
    let p = palette(cx);
    v_flex()
        .id("queue")
        .debug_selector(|| "queue".into())
        .size_full()
        .child(
            h_flex()
                .flex_none()
                .h(px(PANE_HEADER_H))
                .px_3()
                .gap_2()
                .text_sm()
                .border_b_1()
                .border_color(p.line)
                .child(icon("arrow-down-up").small().text_color(p.muted))
                .child(div().font_weight(FontWeight::MEDIUM).child("Transfer queue"))
                .child(div().flex_1())
                .child(Button::new("queue-clear").ghost().label("Clear finished").on_click(cx.listener(|w, _, _, cx| {
                    w.transfers.retain(|t| !t.state.is_final());
                    cx.notify();
                })))
                .child(
                    Button::new("queue-close")
                        .ghost()
                        .icon(icon("x"))
                        .accessibility_label("Close transfers")
                        .tooltip("Close transfers")
                        .on_click(cx.listener(|w, _, _, cx| {
                            w.queue_open = false;
                            cx.notify();
                        })),
                ),
        )
        .child(
            v_flex()
                .id("queue-list")
                .flex_1()
                .overflow_y_scroll()
                .p_2()
                .gap_1()
                .when(w.transfers.is_empty(), |d| {
                    d.child(div().px_1().py_1().text_color(p.muted).child("No transfers. Select, copy or cut, navigate, then paste."))
                })
                .children(w.transfers.iter().rev().map(|t| {
                    let pct = t.percent();
                    let running = matches!(
                        t.state,
                        TransferState::Running | TransferState::Planning | TransferState::Queued | TransferState::WaitingConflict
                    );
                    let paused = t.state == TransferState::Paused;
                    let verb = verb(t.mode);
                    let detail = match t.totals {
                        Some((b, n)) => format!(
                            "{:?} · {} / {} · {} / {} items{}",
                            t.state,
                            format_size(t.bytes_done),
                            format_size(b),
                            t.items_done,
                            n,
                            t.speed_eta().map(|s| format!(" · {s}")).unwrap_or_default()
                        ),
                        None => format!("{:?} · calculating…", t.state),
                    };
                    // TH-16: each transfer is a row of the file list's shape: 10 pt corners, the hover tint.
                    v_flex()
                        .flex_none()
                        .px_3()
                        .py_2()
                        .gap_1()
                        .rounded(px(10.))
                        .hover(|s| s.bg(p.hover))
                        .child(
                            h_flex()
                                .gap_2()
                                .child(div().flex_1().truncate().child(SharedString::from(format!(
                                    "{verb} {} → {}",
                                    t.label,
                                    display_path(&t.dest)
                                ))))
                                .when(running || paused, |d| {
                                    d.children(pause_cancel_buttons("", &t.id, &t.label, &t.handle, paused, false))
                                })
                                .when(t.state == TransferState::Failed && !t.failed.is_empty(), |d| {
                                    let id = t.id.clone();
                                    d.child(
                                        Button::new(SharedString::from(format!("retry-{}", t.id)))
                                            .small()
                                            .label("Retry failed")
                                            .on_click(cx.listener(move |w, _, window, cx| w.retry_transfer(&id, window, cx))),
                                    )
                                }),
                        )
                        .child(match pct {
                            Some(v) => Progress::new(SharedString::from(format!("prog-{}", t.id))).value(v).into_any_element(),
                            // Indeterminate until totals are known.
                            None => CountingBar { id: SharedString::from(format!("prog-{}", t.id)) }.into_any_element(),
                        })
                        .child(div().text_xs().text_color(p.muted).child(SharedString::from(detail)))
                        .when_some(t.current.clone().filter(|_| running), |d, c| {
                            d.child(
                                div()
                                    .text_xs()
                                    .text_color(p.muted)
                                    .truncate()
                                    .child(SharedString::from(format!("Current: {}", display_path(&c)))),
                            )
                        })
                        .when_some(t.verify.as_deref(), |d, problems| d.child(verify_report(&t.id, problems, p)))
                        .children(
                            t.errors
                                .iter()
                                .take(5)
                                .map(|e| div().text_xs().text_color(p.danger).child(SharedString::from(format!("⚠ {e}")))),
                        )
                })),
        )
}

/// Problem lines shown under a transfer; the rest are counted.
const VERIFY_LINES: usize = 10;

pub(crate) fn verify_summary(problems: &[VerifyProblem]) -> String {
    match problems.len() {
        0 => "Verified".into(),
        1 => "1 problem".into(),
        n => format!("{n} problems"),
    }
}

/// "Verified", or "N problems" with the missing and mismatched targets.
fn verify_report(id: &str, problems: &[VerifyProblem], p: crate::ui::shell::theme::Palette) -> impl IntoElement {
    let summary = SharedString::from(verify_summary(problems));
    let color = if problems.is_empty() { p.muted } else { p.danger };
    let lines = problems.iter().take(VERIFY_LINES).enumerate().map(|(i, problem)| {
        let line = SharedString::from(match problem {
            VerifyProblem::Missing(path) => format!("Missing: {}", display_path(path)),
            VerifyProblem::Mismatch(path) => format!("Does not match: {}", display_path(path)),
        });
        // The line truncates on screen; its label keeps the full path.
        div()
            .id(SharedString::from(format!("verify-{id}-{i}")))
            .test_support()
            .role(Role::Label)
            .aria_label(line.clone())
            .text_xs()
            .text_color(p.danger)
            .truncate()
            .child(line)
    });
    let more = problems.len().saturating_sub(VERIFY_LINES);
    v_flex()
        .id(SharedString::from(format!("verify-{id}")))
        .test_support()
        .role(Role::Status)
        .aria_label(summary.clone())
        .child(div().text_xs().text_color(color).child(summary))
        .children(lines)
        .when(more > 0, |d| d.child(div().text_xs().text_color(p.danger).child(SharedString::from(format!("… and {more} more")))))
}

/// The accessible names carry the transfer name, so a screen reader can tell rows apart. `icons` draws
/// icon buttons with the text as tooltip, for the narrow sidebar card.
fn pause_cancel_buttons(id_prefix: &str, id: &str, name: &str, handle: &Rc<TransferHandle>, paused: bool, icons: bool) -> [Button; 2] {
    let (h1, h2) = (handle.clone(), handle.clone());
    let (pause, pause_icon) = if paused { ("Resume", "play") } else { ("Pause", "pause") };
    let look = |button: Button, text: &'static str, ico: &'static str| {
        if icons { button.ghost().xsmall().icon(icon(ico)).tooltip(text) } else { button.small().label(text) }
    };
    [
        look(Button::new(SharedString::from(format!("{id_prefix}pause-{id}"))), pause, pause_icon)
            .accessibility_label(SharedString::from(format!("{pause} {name}")))
            .on_click(move |_, _, _| if paused { h1.resume() } else { h1.pause() }),
        look(Button::new(SharedString::from(format!("{id_prefix}cancel-{id}"))), "Cancel", "x")
            .accessibility_label(SharedString::from(format!("Cancel {name}")))
            .on_click(move |_, _, _| h2.cancel()),
    ]
}

/// How long the activity card keeps its transfer part after the last transfer completed or was cancelled.
const LINGER: Duration = Duration::from_secs(4);

/// The lingering card's line: the last transfers may have been cancelled, so not "finished".
const IDLE_LABEL: &str = "No active transfers";

/// What the activity card and chip report about transfers. Failed transfers keep them until cleared.
struct TransferSummary {
    active: usize,
    waiting: usize,
    failed: usize,
    percent: Option<u32>,
}

impl TransferSummary {
    fn of(w: &Workspace) -> Option<Self> {
        let live = || w.transfers.iter().filter(|t| !t.state.is_final());
        let count = |state| w.transfers.iter().filter(|t| t.state == state).count();
        let (active, waiting, failed) = (live().count(), count(TransferState::WaitingConflict), count(TransferState::Failed));
        if active == 0 && failed == 0 && w.transfer_lingers == 0 {
            return None;
        }
        let (done, total) = live().filter_map(|t| t.totals.map(|(b, _)| (t.bytes_done, b))).fold((0, 0), |(d, n), (bd, b)| (d + bd, n + b));
        let percent =
            live().any(|t| t.totals.is_some()).then_some(if total == 0 { 100 } else { (done as f64 / total as f64 * 100.) as u32 });
        Some(Self { active, waiting, failed, percent })
    }

    /// Accessible name, e.g. "2 transfers, 40%"; the live card leaves the percent out, so screen
    /// readers do not announce every progress step.
    fn label(&self, with_percent: bool) -> String {
        if self.active == 0 && self.failed == 0 {
            return IDLE_LABEL.into();
        }
        let mut parts = vec![];
        if self.active > 0 {
            parts.push(format!("{} transfer{}", self.active, if self.active == 1 { "" } else { "s" }));
        }
        if let Some(p) = self.percent.filter(|_| with_percent && self.active > 0) {
            parts.push(format!("{p}%"));
        }
        if self.waiting > 0 {
            parts.push(format!("{} waiting for a conflict answer", self.waiting));
        }
        if self.failed > 0 {
            parts.push(format!("{} failed", self.failed));
        }
        parts.join(", ")
    }
}

/// The row's state line; the percent is beside the name. `None` while the totals are still counted:
/// the card's loading bar shows that alone (T-379), and a paused or waiting row names only its state.
fn state_text(t: &TransferView) -> Option<String> {
    let progress = t.totals.map(|(b, _)| format!("{} / {}", format_size(t.bytes_done), format_size(b)));
    let state_with_progress = |state: &str| Some(progress.as_ref().map_or_else(|| state.to_owned(), |p| format!("{state} · {p}")));
    match t.state {
        TransferState::WaitingConflict => state_with_progress("Waiting for a conflict answer"),
        TransferState::Paused => state_with_progress("Paused"),
        TransferState::Failed => Some(format!("Failed with {} error(s)", t.failed.len())),
        _ => progress,
    }
}

/// Live transfers (running, paused, waiting), then failed ones: the ones the card lists. Live ones come
/// first so old failures never push them behind "+N more".
fn card_transfers(w: &Workspace) -> impl Iterator<Item = &TransferView> {
    let live = w.transfers.iter().filter(|t| !t.state.is_final());
    live.chain(w.transfers.iter().filter(|t| t.state == TransferState::Failed))
}

/// The card's and chip's accessible name: the transfers, then the agent.
fn activity_label(transfers: Option<&TransferSummary>, agent: Option<&StatusBadge>, with_percent: bool) -> String {
    let parts: Vec<String> = [transfers.map(|t| t.label(with_percent)), agent.map(|a| a.activity.clone())].into_iter().flatten().collect();
    parts.join("; ")
}

/// At most this many transfer rows in the activity card; a "+N more" line opens the queue for the rest.
const CARD_ROWS: usize = 3;

/// The activity card at the bottom of the sidebar (RD-10): transfers with Pause/Resume and Cancel, the
/// terminal's agent, and "Show all transfers"; nothing while there is nothing to show. The ids of rows
/// and buttons never change with progress, so a focused Pause or Cancel keeps the focus.
pub fn render_activity_card(w: &Workspace, cx: &mut Context<Workspace>) -> Option<AnyElement> {
    let transfers = TransferSummary::of(w);
    let agent = w.terminal_badge.as_ref();
    if transfers.is_none() && agent.is_none() {
        return None;
    }
    let p = palette(cx);
    let idle = transfers.as_ref().is_some_and(|s| s.active == 0 && s.failed == 0);
    let more = card_transfers(w).count().saturating_sub(CARD_ROWS);
    let card = v_flex()
        .id("activity-card")
        .test_support()
        .role(Role::Status)
        .aria_label(SharedString::from(activity_label(transfers.as_ref(), agent, false)))
        .flex_none()
        .mx_2()
        .mt_2()
        .px_3()
        .py_2()
        .gap_2()
        .rounded_xl()
        .bg(p.glass)
        .border_1()
        .border_color(p.line)
        .shadow_sm()
        .text_sm()
        .children(card_transfers(w).take(CARD_ROWS).map(|t| transfer_row(t, &p)))
        .when(more > 0, |d| {
            d.child(
                Button::new("activity-more")
                    .ghost()
                    .xsmall()
                    .label(format!("+{more} more"))
                    .accessibility_label(SharedString::from(format!("Show {more} more transfer{}", if more == 1 { "" } else { "s" })))
                    .on_click(cx.listener(open_queue)),
            )
        })
        .when(idle, |d| d.child(div().text_color(p.muted).child(IDLE_LABEL)))
        .when_some(agent, |d, agent| {
            let color = agent.look.tone.color(&p);
            d.child(
                Button::new("activity-agent")
                    .ghost()
                    .small()
                    .accessibility_label(SharedString::from(format!("{}, show terminal", agent.activity)))
                    .tooltip("Show the terminal")
                    .child(
                        h_flex()
                            .gap_2()
                            .text_color(color)
                            .child(crate::terminal_view::state_icon(&agent.look, Some(color)))
                            .child(div().text_color(p.text).truncate().child(SharedString::from(agent.activity.clone()))),
                    )
                    .on_click(cx.listener(|w, _, window, cx| {
                        let start = w.tab().location.clone();
                        w.set_terminal_open(true, start, window, cx);
                    })),
            )
        })
        .when(transfers.is_some(), |d| {
            d.child(Button::new("activity-show-all").ghost().xsmall().label("Show all transfers").on_click(cx.listener(open_queue)))
        });
    Some(card.into_any_element())
}

/// Opens (never closes) the queue, which keeps Retry and the history.
fn open_queue(w: &mut Workspace, _: &ClickEvent, _: &mut Window, cx: &mut Context<Workspace>) {
    w.queue_open = true;
    cx.notify();
}

fn transfer_row(t: &TransferView, p: &Palette) -> impl IntoElement {
    let failed = t.state == TransferState::Failed;
    let percent = t.percent();
    v_flex()
        .gap_1()
        .child(
            h_flex()
                .gap_2()
                .child(div().flex_1().min_w_0().truncate().font_weight(FontWeight::MEDIUM).child(SharedString::from(t.label.clone())))
                .when_some(percent.filter(|_| !failed), |d, pct| d.child(div().text_xs().text_color(p.muted).child(format!("{pct:.0}%")))),
        )
        .child(match percent {
            Some(v) => Progress::new(SharedString::from(format!("card-prog-{}", t.id))).value(v).into_any_element(),
            None => CountingBar { id: SharedString::from(format!("card-prog-{}", t.id)) }.into_any_element(),
        })
        .child(
            h_flex()
                .gap_1()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_xs()
                        .text_color(if failed { p.danger } else { p.muted })
                        .children(state_text(t).map(SharedString::from)),
                )
                .when(!t.state.is_final(), |d| {
                    d.children(pause_cancel_buttons("card-", &t.id, &t.label, &t.handle, t.state == TransferState::Paused, true))
                }),
        )
}

/// The counting bar's segment slides from one end of its track to the other and back in this time.
const COUNTING_PASS: Duration = Duration::from_secs(2);

/// The segment's width snaps to this step: each width is its own svg atlas entry, which GPUI never frees.
const SEGMENT_STEP: f32 = 12.;

/// T-385: the indeterminate bar (a transfer counting its totals, a scan, a connect), in `Progress`'s
/// size, colours and accessibility role. `Progress::loading` animates per frame and so re-renders the
/// view that draws it at display rate; here GPUI slides an svg segment in the scene instead. Under
/// reduced motion the segment rests in the middle, like `Progress`'s static frame.
#[derive(IntoElement)]
pub(crate) struct CountingBar {
    pub(crate) id: SharedString,
}

impl RenderOnce for CountingBar {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let token = cx.theme().tokens.progress_bar;
        let color = token.color;
        let height = px(8.);
        let radius = if cx.theme().radius.is_zero() { px(0.) } else { height / 2. };
        BaseProgress::new(self.id).indeterminate(true).w_full().h(height).rounded(radius).bg(Background::from(token).opacity(0.2)).child(
            canvas(
                move |bounds, window, cx| sliding_segment(bounds, color, radius, window, cx),
                |_, segment, window, cx| {
                    if let Some(mut segment) = segment {
                        segment.paint(window, cx);
                    }
                },
            )
            .size_full(),
        )
    }
}

/// The segment needs the track's width in pixels: a timed translation moves by pixels, and the svg
/// keeps its own aspect ratio, so its shape is drawn for the measured size.
fn sliding_segment(track: Bounds<Pixels>, color: Hsla, radius: Pixels, window: &mut Window, cx: &mut App) -> Option<AnyElement> {
    // shortcut: one atlas entry per step of track width remains (about 90 for a 3000 px track, per radius
    // and display scale), fine for window resizes; a fixed-width segment would end it if bars grow wider.
    let width = px(((track.size.width.as_f32() * 0.35) / SEGMENT_STEP).round().max(1.) * SEGMENT_STEP);
    let height = track.size.height;
    if width > track.size.width || height <= px(0.) {
        return None;
    }
    let rest = (track.size.width - width) / 2.;
    let shape = format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {w} {h}"><rect width="{w}" height="{h}" rx="{r}"/></svg>"#,
        w = width.as_f32(),
        h = height.as_f32(),
        r = radius.as_f32()
    );
    let pass = TimedTransformation::new(COUNTING_PASS)
        .from(Transformation::translate(point(-rest, px(0.))))
        .to(Transformation::translate(point(rest, px(0.))))
        .alternate()
        .with_easing(Easing::EaseInOut);
    // GPUI would freeze the pass at its start (the left end); the middle reads as "no value".
    let pose = if cx.reduce_motion() { Transformation::default().into() } else { pass };
    let mut segment = svg().data(shape.as_bytes()).w(width).h(height).text_color(color).with_timed_transformation(pose).into_any_element();
    segment.prepaint_as_root(track.origin + point(rest, px(0.)), track.size.into(), window, cx);
    Some(segment)
}

/// The footer's chip while the sidebar is hidden: a failure or conflict icon, the first live transfer
/// with a mini bar and an agent dot; a click shows the sidebar and its card.
pub fn render_activity_chip(w: &Workspace, cx: &mut Context<Workspace>) -> Option<Button> {
    let transfers = TransferSummary::of(w);
    let agent = w.terminal_badge.as_ref();
    if !w.prefs.sidebar_hidden || (transfers.is_none() && agent.is_none()) {
        return None;
    }
    let p = palette(cx);
    let label = SharedString::from(activity_label(transfers.as_ref(), agent, true));
    let first = w.transfers.iter().find(|t| !t.state.is_final()).or_else(|| card_transfers(w).next());
    // Shape, not only color, tells a problem apart.
    let alert = transfers
        .as_ref()
        .and_then(|s| if s.failed > 0 { Some(("circle-alert", p.danger)) } else { (s.waiting > 0).then_some(("clock-alert", p.warning)) });
    let chip = Button::new("activity-chip")
        .ghost()
        .small()
        .h(px(STATUS_H))
        .accessibility_label(SharedString::from(format!("Show activity: {label}")))
        .tooltip(label)
        .when_some(alert, |b, (ico, color)| {
            b.child(div().debug_selector(|| "activity-chip-alert".into()).child(icon(ico).small().text_color(color)))
        })
        .when_some(first, |b, t| {
            let bar = div().h_full().rounded_full().bg(p.accent).w(relative(t.percent().unwrap_or(0.) / 100.));
            let id = t.id.clone();
            b.child(
                div()
                    .debug_selector(move || format!("activity-chip-transfer-{id}"))
                    .max_w(px(160.))
                    .truncate()
                    .child(SharedString::from(t.label.clone())),
            )
            .child(div().w(px(40.)).h(px(4.)).rounded_full().bg(p.line).child(bar))
        })
        .when(first.is_none() && transfers.is_some(), |b| b.child(IDLE_LABEL))
        .when_some(agent, |b, agent| b.child(div().size(px(8.)).rounded_full().bg(agent.look.tone.color(&p))))
        .on_click(cx.listener(|w, _, window, cx| w.toggle_sidebar(window, cx)));
    Some(chip)
}

#[cfg(test)]
mod tests {
    use super::{TransferMode, transfer_roots};
    use std::path::{Path, PathBuf};

    #[test]
    fn a_copy_touches_each_item_at_its_destination_and_a_move_its_source_too() {
        let sources = [PathBuf::from("/a/x.txt"), PathBuf::from("/a/dir"), PathBuf::from("/")];
        let dest = Path::new("/b");
        assert_eq!(
            transfer_roots(TransferMode::Copy, &sources, dest),
            [PathBuf::from("/b/x.txt"), PathBuf::from("/b/dir")],
            "no name, no root"
        );
        let moved = transfer_roots(TransferMode::Move, &sources[..2], dest);
        assert_eq!(moved, ["/b/x.txt", "/a/x.txt", "/b/dir", "/a/dir"].map(PathBuf::from));
    }
}
