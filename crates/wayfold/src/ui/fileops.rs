//! File command handlers (F01–F05, P03, v0.3 tags, R01). Mutations run on worker pools;
//! the UI only plans, confirms and shows outcomes.

use crate::app::actions::*;
use crate::app::settings_model::Settings;
use crate::app::state::FileGroup;
use crate::ui::agent_watch::undo_roots;
use crate::ui::browser::icon;
use crate::ui::clipboard::ClipMode;
use crate::ui::dialog_chrome::{self, field, footer, primary_button};
use crate::ui::theme::palette;
use crate::ui::workspace::Workspace;
use gpui_kit::component::button::{Button, ButtonGroup, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::{Disableable as _, Selectable as _, Sizable as _};
use gpui_kit::component::{WindowExt as _, h_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use wayfold_core::fs::size::{SizeTotals, folder_size};
use wayfold_core::fs::{Entry, display_path, format_size, is_virtual, parent_dir, tags};
use wayfold_core::ops::{self, ItemOutcome, MovedAcrossItem, TransferMode, UndoAction, Verify};
use wayfold_core::platform;
use wayfold_core::platform::admin::AdminOp;
use wayfold_core::pool::CancelToken;

/// Test hook: holds size workers until released or cancelled, and counts workers that ended cancelled.
#[cfg(test)]
pub(crate) mod test_size_hold {
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use wayfold_core::pool::CancelToken;

    static HOLD: AtomicBool = AtomicBool::new(false);
    static CANCELLED: AtomicUsize = AtomicUsize::new(0);

    /// Holds workers while the guard lives (UI tests run one at a time under the Env lock).
    pub struct Guard;
    impl Drop for Guard {
        fn drop(&mut self) {
            HOLD.store(false, Ordering::SeqCst);
        }
    }

    pub fn hold() -> Guard {
        CANCELLED.store(0, Ordering::SeqCst);
        HOLD.store(true, Ordering::SeqCst);
        Guard
    }

    /// Workers that stopped because their job was cancelled.
    pub fn cancelled() -> usize {
        CANCELLED.load(Ordering::SeqCst)
    }

    pub(crate) fn wait(cancel: &CancelToken) {
        while HOLD.load(Ordering::SeqCst) && !cancel.is_cancelled() {
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
    }

    // Runs before the result is sent, so a job's own end (its CancelGuard) cannot count here.
    pub(crate) fn finished(cancel: &CancelToken) {
        if cancel.is_cancelled() {
            CANCELLED.fetch_add(1, Ordering::SeqCst);
        }
    }
}

#[derive(Clone, Debug)]
pub enum SizeState {
    Calculating(SizeTotals),
    Done(SizeTotals),
}

/// Byte length of the part of `name` a rename preselects: before the last extension dot,
/// the whole name for folders, dotfiles and names without extension.
fn stem_len(name: &str, is_dir: bool) -> usize {
    match name.rfind('.') {
        Some(dot) if dot > 0 && !is_dir => dot,
        _ => name.len(),
    }
}

/// A name a file or folder can have here (`ops::validate_name`).
/// Why `name` cannot name a file (`ops::validate_name`), as a short note for the name dialog; None when it can.
fn name_problem(name: &str) -> Option<&'static str> {
    match ops::validate_name(name.as_ref()) {
        Ok(()) => None,
        Err(ops::NameProblem::Empty) => Some("Enter a name"),
        Err(ops::NameProblem::Invalid) if name.contains('/') => Some("A name can’t contain “/”"),
        Err(ops::NameProblem::Invalid) if name == "." || name == ".." => Some("“.” and “..” can’t be used as names"),
        Err(ops::NameProblem::Invalid) if name.len() > 255 => Some("The name is too long"),
        Err(ops::NameProblem::Invalid) => Some("This name can’t be used"),
    }
}

/// Tags dialog chip: adds the standard tag `standard` to `path` (`on`) or removes it. On a German
/// Mac the red tag is "Rot"; a custom tag that only shares its color is kept.
pub(crate) fn set_standard_tag(path: &Path, standard: &tags::Tag, english: &str, on: bool) -> std::io::Result<()> {
    let mut t = tags::read(path);
    if !on {
        t.retain(|x| !x.is_standard(standard, english))
    } else if !t.iter().any(|x| x.is_standard(standard, english)) {
        t.push(standard.clone())
    }
    tags::write(path, &t)
}

/// Test whether a source is `dest` itself or a folder `dest` lies inside (resolves `dest` once).
pub(crate) fn contains_dest(dest: &Path) -> impl Fn(&PathBuf) -> bool {
    let dest = std::fs::canonicalize(dest).unwrap_or_else(|_| dest.to_path_buf());
    let resolve_parent = |p: &PathBuf| match (p.parent().and_then(|d| std::fs::canonicalize(d).ok()), p.file_name()) {
        (Some(dir), Some(name)) => dir.join(name),
        _ => p.clone(),
    };
    // Full canonicalize fixes case and Unicode form; a dropped symlink resolves only its parent,
    // so it is compared as the link, not its target.
    let resolve = move |p: &PathBuf| {
        if p.is_symlink() { resolve_parent(p) } else { std::fs::canonicalize(p).unwrap_or_else(|_| resolve_parent(p)) }
    };
    // Path::starts_with compares whole components, so /a/foobar is not inside /a/foo.
    move |source| dest.starts_with(resolve(source))
}

/// Accessible name of a Tags dialog chip: what a click does, since the chip's colour and selection are visual only.
pub(crate) fn label_tag_chip(name: &str, applied: bool) -> String {
    if applied { format!("Remove tag {name}") } else { format!("Add tag {name}") }
}

/// Tags dialog chip state: selected when every entry has the standard tag (a click then removes it).
pub(crate) fn all_have_standard_tag(entries: &[Entry], standard: &tags::Tag, english: &str) -> bool {
    entries.iter().all(|e| e.tags.iter().any(|t| t.is_standard(standard, english)))
}

/// One option of a [`segmented`] control: element id, label, value.
pub type Segment<T, L = &'static str> = (&'static str, L, T);

/// Segmented control (D-2): a bordered group of exclusive options on gpui-component's ButtonGroup.
/// The active segment is a primary (filled) button with a bold label and a check icon, so the state never rests
/// on color alone; ButtonGroup reports it to screen readers as the pressed (toggled) state, and each
/// segment is a Tab stop with the house focus ring that Space activates (in a dialog, Return stays the
/// dialog's confirm key). Labels may be built at render time, e.g. with a count.
pub fn segmented<T: Copy + PartialEq + 'static, L: Clone + Into<SharedString>>(
    id: &'static str,
    options: &[Segment<T, L>],
    active: T,
    disabled: impl Fn(T) -> bool,
    on_select: impl Fn(&T, &mut Window, &mut App) + 'static,
) -> ButtonGroup {
    let on_select = Rc::new(on_select);
    debug_assert_eq!(options.iter().filter(|o| o.2 == active).count(), 1, "segmented {id}: exactly one option must be active");
    ButtonGroup::new(id).children(options.iter().map(|(seg_id, label, value)| {
        let (seg_id, label, value) = (*seg_id, label.clone(), *value);
        let on_select = on_select.clone();
        let on = value == active;
        // Every segment reserves the check slot (invisible when off), so labels don't shift on toggle.
        let check = if on { icon("check") } else { icon("check").text_color(transparent_black()) };
        Button::new(seg_id)
            .small()
            .label(label)
            .selected(on)
            .disabled(disabled(value))
            .icon(check)
            // Button draws a border only for the default variant or `outline()`; the outline keeps the group's frame.
            .when(on, |b| b.primary().font_weight(FontWeight::BOLD))
            .on_click(move |_, window, cx| on_select(&value, window, cx))
    }))
}

/// The other-pane confirm title, e.g. `Copy 3 items to “Backup”?`.
pub(crate) fn other_pane_question(mode: TransferMode, sources: &[PathBuf], dest: &Path) -> String {
    let verb = crate::ui::transfers::verb(mode);
    format!("{verb} {} to “{}”?", transfer_subject(sources), folder_label(dest))
}

/// “a.txt” for one source, "3 items" for more.
pub(crate) fn transfer_subject(sources: &[PathBuf]) -> String {
    match sources {
        [one] => format!("“{}”", one.file_name().unwrap_or(one.as_os_str()).to_string_lossy()),
        many => format!("{} items", many.len()),
    }
}

/// Whether an item failed or was skipped for lack of permission.
fn any_denied(results: &[ops::ItemResult]) -> bool {
    results.iter().any(|r| matches!(&r.outcome, ItemOutcome::Failed(e) | ItemOutcome::Skipped(e) if crate::ui::fda::denied(e, &r.path)))
}

/// "2 failed: a: why; b: why" for the items that failed or were skipped; `None` when all were done.
fn failures_text(results: &[ops::ItemResult]) -> Option<String> {
    let failures: Vec<String> = results
        .iter()
        .filter_map(|r| match &r.outcome {
            ItemOutcome::Failed(e) | ItemOutcome::Skipped(e) => Some(format!("{}: {e}", display_path(&r.path))),
            ItemOutcome::Done(_) => None,
        })
        .collect();
    (!failures.is_empty()).then(|| format!("{} failed: {}", failures.len(), failures.join("; ")))
}

/// The folder's name, or its shown path for a root without one.
pub(crate) fn folder_label(dest: &Path) -> String {
    match dest.file_name() {
        // A server's root ends in its connection id: shown as `sftp://user@host/`.
        Some(_) if is_virtual(dest) && parent_dir(dest).is_none() => display_path(dest),
        Some(name) => name.to_string_lossy().into_owned(),
        None => crate::demo::shown_path(dest),
    }
}

impl Workspace {
    pub fn register_file_actions<E: InteractiveElement>(&self, el: E, cx: &mut Context<Self>) -> E {
        el.on_action(cx.listener(|w, _: &CopyItems, _, cx| w.set_clipboard(ClipMode::Copy, cx)))
            .on_action(cx.listener(|w, _: &CutItems, _, cx| w.set_clipboard(ClipMode::Cut, cx)))
            .on_action(cx.listener(|w, _: &ClearClipboard, _, cx| w.clear_clipboard(cx)))
            .on_action(cx.listener(|w, _: &PasteItems, window, cx| w.paste(window, cx)))
            .on_action(cx.listener(|w, _: &PasteAndVerify, window, cx| w.paste_and_verify(window, cx)))
            .on_action(cx.listener(|w, _: &PasteIntoFolder, window, cx| w.paste_into_folder(window, cx)))
            .on_action(cx.listener(|w, _: &CopyToOtherPane, window, cx| w.transfer_to_other_pane(TransferMode::Copy, window, cx)))
            .on_action(cx.listener(|w, _: &MoveToOtherPane, window, cx| w.transfer_to_other_pane(TransferMode::Move, window, cx)))
            .on_action(cx.listener(|w, _: &MoveOrCopyTo, window, cx| w.move_to_dialog(TransferMode::Move, window, cx)))
            .on_action(cx.listener(|w, _: &CopyTo, window, cx| w.move_to_dialog(TransferMode::Copy, window, cx)))
            .on_action(cx.listener(|w, _: &TrashItems, window, cx| w.trash_selected(window, cx)))
            .on_action(cx.listener(|w, _: &RenameItem, window, cx| w.rename_dialog(window, cx)))
            .on_action(cx.listener(|w, _: &NewFolder, window, cx| w.create(true, window, cx)))
            .on_action(cx.listener(|w, _: &NewFile, window, cx| w.create(false, window, cx)))
            .on_action(cx.listener(|w, _: &DuplicateItems, window, cx| w.duplicate_selected(window, cx)))
            .on_action(cx.listener(|w, _: &MakeAlias, _, cx| w.make_alias(cx)))
            .on_action(cx.listener(|w, _: &Undo, window, cx| w.undo(window, cx)))
            .on_action(cx.listener(|w, _: &BatchRename, window, cx| w.batch_rename_dialog(window, cx)))
            .on_action(cx.listener(|w, _: &SelectByPattern, window, cx| w.select_pattern_dialog(window, cx)))
            .on_action(cx.listener(|w, _: &OpenWith, window, cx| w.open_with_dialog(window, cx)))
            .on_action(cx.listener(|w, _: &OpenInEditor, _, cx| {
                let targets = w.selected_entries().into_iter().map(|e| e.path).collect();
                w.open_in_external_app(cx.global::<Settings>().external_editor.clone(), targets, cx);
            }))
            .on_action(cx.listener(|w, _: &OpenInTerminal, _, cx| {
                w.open_in_external_app(cx.global::<Settings>().external_terminal.clone(), Vec::new(), cx);
            }))
            .on_action(cx.listener(|w, _: &RevealOriginal, _, cx| w.reveal_original(cx)))
            .on_action(cx.listener(|w, _: &ShowInEnclosingFolder, _, cx| w.show_in_enclosing_folder(cx)))
            .on_action(cx.listener(|w, _: &GetInfo, _, cx| w.compute_sizes(cx)))
            .on_action(cx.listener(|w, _: &EditTags, window, cx| w.tags_dialog(window, cx)))
            .on_action(cx.listener(|w, _: &ConnectToServer, window, cx| w.connect_dialog(window, cx)))
            .on_action(cx.listener(|w, _: &CompareFolders, window, cx| crate::ui::tools::open_compare(w, window, cx)))
            .on_action(cx.listener(|w, _: &AnalyzeDiskUsage, window, cx| crate::ui::tools::open_disk_usage(w, window, cx)))
            .on_action(cx.listener(|w, _: &CreateArchive, window, cx| crate::ui::tools::open_create_archive(w, window, cx)))
            .on_action(cx.listener(|w, _: &ExtractArchive, window, cx| crate::ui::tools::open_extract_archive(w, window, cx)))
            .on_action(cx.listener(|w, _: &Checksum, window, cx| w.checksum_dialog(window, cx)))
            .on_action(cx.listener(|w, _: &EditPermissions, window, cx| w.permissions_dialog(window, cx)))
            .on_action(cx.listener(|_, _: &Quit, _, cx| cx.quit()))
    }

    /// Paste targets the active pane's current folder, never the selected child (02-design).
    fn paste(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let dest = self.tab().location.clone();
        self.paste_into(dest, None, window, cx);
    }

    /// T-290: Paste that checks this one transfer by size, or by checksum when that is the Settings default.
    fn paste_and_verify(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let verify = match cx.global::<Settings>().transfer_verify {
            Verify::Checksum => Verify::Checksum,
            Verify::Off | Verify::Size => Verify::Size,
        };
        let dest = self.tab().location.clone();
        self.paste_into(dest, Some(verify), window, cx);
    }

    /// The folder context menu's Paste (spec 10 T16): into the selected folder, else like `paste`.
    fn paste_into_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let dest = self.focused_entry().filter(Entry::is_dir).map_or_else(|| self.tab().location.clone(), |e| e.path);
        self.paste_into(dest, None, window, cx);
    }

    fn paste_into(&mut self, dest: PathBuf, verify: Option<Verify>, window: &mut Window, cx: &mut Context<Self>) {
        let Some((mode, sources)) = self.paste_sources() else {
            self.notify_status("Clipboard is empty", cx);
            return;
        };
        self.leave_overview(cx);
        if self.refuse_into_itself(&sources, &dest, cx) {
            return;
        }
        let mode = if mode == ClipMode::Cut { TransferMode::Move } else { TransferMode::Copy };
        self.start_verified_transfer(mode, sources, dest, verify, window, cx);
    }

    /// FW-02: copies or moves the selection into the other pane's folder after a confirm that names
    /// it. Without a second pane, a selection or a folder shown there (RD-19 Overview) nothing happens.
    fn transfer_to_other_pane(&mut self, mode: TransferMode, window: &mut Window, cx: &mut Context<Self>) {
        if self.panes.len() < 2 || self.panes[1 - self.active_pane].tab().overview {
            return;
        }
        let sources: Vec<PathBuf> = self.selected_entries().into_iter().map(|e| e.path).collect();
        let dest = self.panes[1 - self.active_pane].tab().location.clone();
        if sources.is_empty() || self.refuse_same_folder(&dest, cx) || self.refuse_into_itself(&sources, &dest, cx) {
            return;
        }
        let title = other_pane_question(mode, &sources, &dest);
        let workspace = cx.entity().downgrade();
        dialog_chrome::open_alert(window, cx, move |alert, _, _| {
            let (workspace, sources, dest) = (workspace.clone(), sources.clone(), dest.clone());
            alert
                .confirm()
                .title(title.clone())
                .description(crate::demo::shown_path(&dest))
                .ok_text(crate::ui::transfers::verb(mode))
                .on_ok(move |_, window, cx| {
                    workspace.update(cx, |w, cx| w.start_transfer(mode, sources.clone(), dest.clone(), window, cx)).ok();
                    true
                })
        });
    }

    /// Drag & drop: same volume moves, other volumes copy (Finder convention); one server counts as one volume.
    pub fn drop_paths(&mut self, paths: Vec<PathBuf>, dest: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let paths: Vec<PathBuf> = paths.into_iter().filter(|p| p.parent() != Some(dest.as_path()) && *p != dest).collect();
        if paths.is_empty() || self.refuse_into_itself(&paths, &dest, cx) {
            return;
        }
        let same_volume = |a: &Path, b: &Path| {
            use std::os::unix::fs::MetadataExt;
            wayfold_core::fs::same_connection(a, b)
                || matches!((std::fs::symlink_metadata(a), std::fs::metadata(b)), (Ok(x), Ok(y)) if x.dev() == y.dev())
        };
        let mode = if paths.iter().all(|p| same_volume(p, &dest)) { TransferMode::Move } else { TransferMode::Copy };
        self.start_transfer(mode, paths, dest, window, cx);
    }

    /// Both panes on one folder: a move would do nothing and a copy would only duplicate.
    fn refuse_same_folder(&mut self, dest: &Path, cx: &mut Context<Self>) -> bool {
        let canonical = |p: &Path| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
        if canonical(dest) != canonical(&self.tab().location) {
            return false;
        }
        self.notify_status("Both panes show this folder", cx);
        true
    }

    /// Refuses up front, with a status message, when `dest` is one of the folders in `sources` or
    /// lies inside one; the transfer core still refuses it per item as a safety net.
    pub(crate) fn refuse_into_itself(&mut self, sources: &[PathBuf], dest: &Path, cx: &mut Context<Self>) -> bool {
        if !sources.iter().any(contains_dest(dest)) {
            return false;
        }
        self.notify_status("A folder can't be put inside itself", cx);
        true
    }

    pub fn track_transfer_handle(
        &mut self,
        handle: Rc<ops::TransferHandle>,
        label: String,
        dest: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.transfers.push(crate::ui::transfers::TransferView {
            id: handle.id.clone(),
            label,
            dest,
            mode: TransferMode::Copy,
            state: ops::TransferState::Planning,
            totals: None,
            bytes_done: 0,
            items_done: 0,
            current: None,
            errors: vec![],
            permission_denied: false,
            sources: vec![],
            failed: vec![],
            sync_names: None,
            verify: None,
            verify_override: None,
            started: std::time::Instant::now(),
            handle: handle.clone(),
            records_undo: true,
            done_any: false,
            undo_recorded: false,
            undo_refusals: None,
        });
        self.watch_transfer_pub(handle, window, cx);
    }

    /// One transfer per folder (a search selection spans folders), so one undo step per folder.
    fn duplicate_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut by_folder: BTreeMap<PathBuf, Vec<Entry>> = BTreeMap::new();
        for e in self.selected_entries() {
            by_folder.entry(e.path.parent().unwrap_or(Path::new("/")).to_path_buf()).or_default().push(e);
        }
        for (dir, entries) in by_folder {
            let label = match entries.as_slice() {
                [one] => format!("Duplicate {}", one.display_name()),
                many => format!("Duplicate {} items", many.len()),
            };
            let handle = Rc::new(ops::duplicate(&dir, entries.into_iter().map(|e| e.path).collect()));
            self.track_transfer_handle(handle, label, dir, window, cx);
        }
    }

    /// Move to Trash (reversible). A server, or a volume without a Trash (a NAS share), has none:
    /// there it asks to delete for good.
    fn trash_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let paths: Vec<PathBuf> = self.selected_entries().into_iter().map(|e| e.path).collect();
        if paths.is_empty() {
            return;
        }
        let dir = self.tab().location.clone();
        if is_virtual(&dir) {
            return self.confirm_remote_delete(paths, dir, None, window, cx);
        }
        self.note_own_operation(paths.clone());
        let fut = self.pool_for(&dir).run(move || ops::trash(&paths));
        cx.spawn_in(window, async move |this, cx| {
            let Some((results, undo)) = fut.await else {
                this.update(cx, |w, cx| w.notify_status("The operation failed unexpectedly", cx)).ok();
                return;
            };
            let (no_trash, results): (Vec<_>, Vec<_>) =
                results.into_iter().partition(|r| matches!(&r.outcome, ItemOutcome::Failed(e) if e == ops::NO_TRASH));
            this.update_in(cx, |w, window, cx| {
                w.finish_op(dir.clone(), false, results, undo, cx);
                if !no_trash.is_empty() {
                    w.confirm_remote_delete(no_trash.into_iter().map(|r| r.path).collect(), dir, None, window, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    /// Run a blocking op on the right pool, then refresh, record undo and report failures.
    /// `renames`: the op's `Done(to)` results are renames (an undone rename), which search results follow
    /// like the renames of the op's undo record.
    fn run_op(
        &mut self,
        refresh: PathBuf,
        renames: bool,
        cx: &mut Context<Self>,
        f: impl FnOnce() -> (Vec<ops::ItemResult>, Option<UndoAction>) + Send + 'static,
    ) {
        self.run_op_with_admin_retry(refresh, renames, None, cx, f);
    }

    /// `run_op`; a permission failure offers `admin` as "Retry as administrator…".
    fn run_op_with_admin_retry(
        &mut self,
        refresh: PathBuf,
        renames: bool,
        admin: Option<AdminOp>,
        cx: &mut Context<Self>,
        f: impl FnOnce() -> (Vec<ops::ItemResult>, Option<UndoAction>) + Send + 'static,
    ) {
        let fut = self.pool_for(&refresh).run(f);
        cx.spawn(async move |this, cx| {
            let Some((results, undo)) = fut.await else {
                // The job panicked on its worker thread; never end an operation (or undo) silently.
                this.update(cx, |w, cx| w.notify_status("The operation failed unexpectedly", cx)).ok();
                return;
            };
            this.update(cx, |w, cx| {
                let admin = admin.filter(|_| any_denied(&results));
                w.finish_op(refresh, renames, results, undo, cx);
                if let Some(op) = admin {
                    w.offer_admin(vec![op], cx);
                }
            })
            .ok();
        })
        .detach();
    }

    /// The end of a file operation: search results follow renames, the undo step is recorded, failures
    /// go to the status line and `refresh` is listed again.
    pub(crate) fn finish_op(
        &mut self,
        refresh: PathBuf,
        renames: bool,
        results: Vec<ops::ItemResult>,
        undo: Option<UndoAction>,
        cx: &mut Context<Self>,
    ) {
        let failures = failures_text(&results);
        let mut moved = undo.as_ref().map(crate::ui::search::renamed_pairs).unwrap_or_default();
        if renames {
            moved.extend(results.iter().filter_map(|r| match &r.outcome {
                ItemOutcome::Done(to) => Some((r.path.clone(), to.clone())),
                _ => None,
            }));
        }
        crate::ui::search::refresh_results(self, &moved, cx);
        self.note_own_results(&results, undo.as_ref());
        if let Some(u) = undo {
            self.record_undo(u, cx);
        }
        self.status = Some(failures.unwrap_or_else(|| "Done".into()).into());
        crate::ui::fda::offer_on_status(self, any_denied(&results), cx);
        self.load(refresh, cx);
        cx.notify();
    }

    pub(crate) fn undo(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(action) = self.undo_stack.pop() else {
            self.notify_status("Nothing to undo", cx);
            return;
        };
        self.hide_undo_toast(cx);
        let dir = self.tab().location.clone();
        if let UndoAction::MovedAcross(items) = action {
            return self.move_back(dir, items, window, cx);
        }
        let renames = matches!(action, UndoAction::Renamed(_));
        let roots = undo_roots(&action);
        let touched: BTreeSet<PathBuf> = roots.iter().filter_map(|p| p.parent()).filter(|p| *p != dir).map(Path::to_path_buf).collect();
        let fut = self.pool_for(roots.first().unwrap_or(&dir)).run(move || ops::undo(&action));
        cx.spawn(async move |this, cx| {
            let results = fut.await;
            this.update(cx, |w, cx| {
                let Some(results) = results else { return w.notify_status("The operation failed unexpectedly", cx) };
                w.finish_op(dir, renames, results, None, cx);
                for folder in touched {
                    if w.cache.get(&folder).is_some() {
                        w.load(folder, cx);
                    }
                }
            })
            .ok();
        })
        .detach();
    }

    /// Undo of a move to another volume: unchanged items go back through the transfer queue (drawer,
    /// conflict dialog, cancel); changed ones are reported, and again in the reverse transfers' final
    /// message so it cannot hide them. The reverse transfer records no undo (no redo).
    fn move_back(&mut self, dir: PathBuf, items: Vec<MovedAcrossItem>, window: &mut Window, cx: &mut Context<Self>) {
        let verify = cx.global::<Settings>().transfer_verify;
        let fut = self.pool_for(&items[0].to).run(move || ops::move_back_requests(&items, verify));
        cx.spawn_in(window, async move |this, cx| {
            let found = fut.await;
            this.update_in(cx, |w, window, cx| {
                let Some((requests, refused)) = found else { return w.notify_status("The operation failed unexpectedly", cx) };
                let refusals = failures_text(&refused);
                if !refused.is_empty() {
                    w.finish_op(dir, false, refused, None, cx);
                }
                for request in requests {
                    w.submit_transfer(request, None, false, refusals.clone(), window, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    /// New Folder / New File (T-383): asks for the name first, then creates the item, so Cancel leaves nothing.
    fn create(&mut self, folder: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.leave_overview(cx);
        let (title, name) = if folder { ("New Folder", "untitled folder") } else { ("New File", "untitled.txt") };
        let dir = self.tab().location.clone();
        self.name_dialog((title, "Create"), name.to_owned(), folder, name_problem, window, cx, move |w, typed, cx| {
            w.create_named(folder, dir.clone(), typed, cx);
        });
    }

    /// Creates `typed` in `dir`. A taken name gets the first free numbered one (`unique_name`) and a status
    /// note, so the typed name never changes silently. On a server (NW-99) without undo, and the folder
    /// is listed again.
    fn create_named(&mut self, folder: bool, dir: PathBuf, typed: String, cx: &mut Context<Self>) {
        let parent = dir.clone();
        let wanted = typed.clone();
        let busy = crate::ui::remote::busy(&dir, cx);
        let fut = self.pool_for(&dir).run(move || {
            let _busy = busy;
            if is_virtual(&dir) {
                debug_assert!(folder, "New File is refused on a server");
                let r = ops::remote_files::create_folder(&dir, typed.as_ref());
                let name = r.as_ref().ok().and_then(|p| p.file_name()).map_or_else(|| OsString::from(&typed), |n| n.to_os_string());
                // The listing that follows brings its entry.
                return (name, r.map(|path| (path, None, None)));
            }
            let free = dir.join(&typed);
            let target = if free.symlink_metadata().is_err() { free } else { ops::unique_name(&dir, typed.as_ref()) };
            let name = target.file_name().map(|n| n.to_os_string()).unwrap_or_else(|| OsString::from(&typed));
            let r = if folder { ops::create_folder(&dir, &name) } else { ops::create_file(&dir, &name) };
            (name, r.map(|(path, undo)| (path.clone(), Some(wayfold_core::fs::stat_entry(&path)), Some(undo))))
        });
        cx.spawn(async move |this, cx| {
            let Some((name, r)) = fut.await else { return };
            this.update(cx, |w, cx| match r {
                Ok((path, entry, undo)) => {
                    w.note_own_operation([path.clone()]);
                    if let Some(undo) = undo {
                        w.record_undo(undo, cx);
                    }
                    match entry {
                        Some(entry) => w.cache.upsert(&parent, entry),
                        None => w.load(parent.clone(), cx),
                    }
                    w.select_in_group(&path, if folder { FileGroup::Folders } else { FileGroup::Files });
                    if name != wanted.as_str() {
                        w.notify_status(format!("“{wanted}” already exists, so it is named “{}”", name.to_string_lossy()), cx);
                    }
                    cx.notify();
                }
                Err(e) => {
                    w.notify_status(format!("Could not create: {e}"), cx);
                    if folder && !is_virtual(&parent) && platform::is_permission_error(&e.to_string()) {
                        w.offer_admin(vec![AdminOp::NewFolder { parent, name }], cx);
                    }
                }
            })
            .ok();
        })
        .detach();
    }

    fn rename_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(e) = self.focused_entry() else { return };
        if self.tab().selection.len() > 1 {
            return self.batch_rename_dialog(window, cx);
        }
        let path = e.path.clone();
        self.name_dialog(("Rename", "Rename"), e.display_name(), e.is_dir(), name_problem, window, cx, move |w, new, cx| {
            let dir = path.parent().unwrap_or(Path::new("/")).to_path_buf();
            let p2 = path.clone();
            w.note_own_operation([p2.clone(), dir.join(&new)]);
            let remote = is_virtual(&path);
            let admin = (!remote).then(|| AdminOp::Rename { path: path.clone(), new_name: new.clone().into() });
            let busy = crate::ui::remote::busy(&path, cx);
            w.run_op_with_admin_retry(dir, false, admin, cx, move || {
                let _busy = busy;
                let renamed = if remote {
                    ops::remote_files::rename(&p2, new.as_ref()).map(|_| None)
                } else {
                    ops::rename(&p2, new.as_ref()).map(Some)
                };
                match renamed {
                    Ok(u) => (vec![], u),
                    Err(e) => (vec![ops::ItemResult { path: p2.clone(), outcome: ItemOutcome::Failed(e.to_string()) }], None),
                }
            });
        });
    }

    /// A dialog with one name field, `name` preselected up to its extension. Return or the `button` hands a
    /// name without a `problem` to `on_submit` and closes it; a refused one keeps the dialog open and shows
    /// the problem under the field until the name is edited. Cancel does nothing.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn name_dialog(
        &mut self,
        (title, button): (&'static str, &'static str),
        name: String,
        is_dir: bool,
        problem: fn(&str) -> Option<&'static str>,
        window: &mut Window,
        cx: &mut Context<Self>,
        on_submit: impl Fn(&mut Self, String, &mut Context<Self>) + 'static,
    ) {
        let stem = stem_len(&name, is_dir);
        let input = cx.new(|cx| {
            let mut state = InputState::new(window, cx).default_value(name.clone());
            // Like Finder: typing replaces the name but keeps the extension.
            state.set_selected_range(0..stem, cx);
            state
        });
        let note: Rc<Cell<Option<&'static str>>> = Rc::default();
        // True when the typed name can be used; else shows why under the field.
        let accept = {
            let (input, note) = (input.clone(), note.clone());
            Rc::new(move |window: &mut Window, cx: &mut App| {
                let refused = problem(input.read(cx).value().as_str());
                note.set(refused);
                window.refresh();
                refused.is_none()
            })
        };
        let this = cx.entity().downgrade();
        let first = Cell::new(true);
        let submit = {
            let (input, accept) = (input.clone(), accept.clone());
            Rc::new(move |window: &mut Window, cx: &mut App| {
                if !accept(window, cx) {
                    return;
                }
                let new = input.read(cx).value().to_string();
                window.close_dialog(cx);
                let _ = this.update(cx, |w, cx| on_submit(w, new, cx));
            })
        };
        let submit2 = submit.clone();
        let edited = note.clone();
        self._subscriptions.push(cx.subscribe_in(&input, window, move |_, _, ev: &gpui_kit::component::input::InputEvent, window, cx| {
            match ev {
                gpui_kit::component::input::InputEvent::PressEnter { .. } => {
                    // Deferred: this runs inside a Workspace update and `submit` updates it again (abort).
                    let submit2 = submit2.clone();
                    window.defer(cx, move |window, cx| submit2(window, cx));
                }
                gpui_kit::component::input::InputEvent::Change if edited.take().is_some() => window.refresh(),
                _ => {}
            }
        }));
        dialog_chrome::open(window, cx, move |dialog, window, cx| {
            if first.replace(false) {
                input.focus_handle(cx).focus(window, cx);
            }
            let submit = submit.clone();
            let accept = accept.clone();
            // Enter also confirms the dialog, which would close it on a refused name and drop what was typed.
            let keep_open_if_refused = move |_: &ClickEvent, window: &mut Window, cx: &mut App| accept(window, cx);
            let danger = palette(cx).danger;
            dialog
                .title(title)
                .w(px(560.))
                .on_ok(keep_open_if_refused)
                .child(field("New name", Input::new(&input)))
                .when_some(note.get(), |d, why| {
                    d.child(
                        div().id("name-problem").test_support().role(Role::Status).aria_label(why).text_sm().text_color(danger).child(why),
                    )
                })
                .footer(
                    footer(cx)
                        .child(Button::new("cancel").label("Cancel").on_click(|_, window, cx| window.close_dialog(cx)))
                        .child(primary_button("ok").label(button).on_click(move |_, window, cx| submit(window, cx))),
                )
        });
    }

    fn make_alias(&mut self, cx: &mut Context<Self>) {
        let entries = self.selected_entries();
        let dir = self.tab().location.clone();
        self.run_op(dir, false, cx, move || {
            let mut out = vec![];
            let mut created = vec![];
            for e in entries {
                let parent = e.path.parent().unwrap_or(Path::new("/"));
                let name = OsString::from(format!("{} alias", e.display_name()));
                // `unique_name` always numbers; the plain name wins when it is free.
                let free = parent.join(&name);
                let link = if free.symlink_metadata().is_err() { free } else { ops::unique_name(parent, &name) };
                match ops::create_symlink(&e.path, &link) {
                    Ok(item) => created.push(item),
                    Err(err) => out.push(ops::ItemResult { path: e.path.clone(), outcome: ItemOutcome::Failed(err.to_string()) }),
                }
            }
            (out, (!created.is_empty()).then_some(ops::UndoAction::Created(created)))
        });
    }

    fn reveal_original(&mut self, cx: &mut Context<Self>) {
        let Some(e) = self.focused_entry() else { return };
        match platform::resolve_original(&e.path) {
            Some(orig) if orig.exists() => {
                if let Some(parent) = orig.parent() {
                    self.navigate(parent.to_path_buf(), cx);
                    self.select_in_group(&orig, if orig.is_dir() { FileGroup::Folders } else { FileGroup::Files });
                }
            }
            Some(orig) => self.notify_status(format!("Original not found: {}", orig.display()), cx),
            None => self.notify_status("Not an alias or symbolic link", cx),
        }
    }

    /// Search results' main action (Finder): ends the search and shows the item selected in its folder.
    fn show_in_enclosing_folder(&mut self, cx: &mut Context<Self>) {
        let Some(e) = self.focused_entry() else { return };
        let Some(parent) = e.path.parent() else { return };
        self.navigate(parent.to_path_buf(), cx);
        self.select_in_group(&e.path, FileGroup::of(&e));
    }

    // ----- folder size (P03) -----------------------------------------------------------

    pub fn folder_size_label(&self, path: &Path) -> SharedString {
        match self.folder_sizes.get(path) {
            None => "—".into(),
            Some(SizeState::Calculating(t)) => format!("calculating… {}", format_size(t.bytes)).into(),
            Some(SizeState::Done(t)) if t.errors > 0 => format!("{} (partial)", format_size(t.bytes)).into(),
            Some(SizeState::Done(t)) => format_size(t.bytes).into(),
        }
    }

    /// Compute sizes of selected folders (or the current folder when nothing is selected)
    /// asynchronously; cancellable by navigating away or recomputing. Files only open the info.
    pub fn compute_sizes(&mut self, cx: &mut Context<Self>) {
        let selected = self.selected_entries();
        let mut targets: Vec<PathBuf> = selected.iter().filter(|e| e.is_dir()).map(|e| e.path.clone()).collect();
        if selected.is_empty() {
            targets.push(self.tab().location.clone());
        }
        for dir in targets {
            self.compute_size(dir, cx);
        }
        self.set_preview_open(true, cx);
    }

    pub fn compute_size(&mut self, dir: PathBuf, cx: &mut Context<Self>) {
        // Get Info runs its own job, so stopping "Calculate all sizes" never leaves this folder without a size.
        if self.hand_over_all_sizes_job(&dir) {
            self.folder_sizes.remove(&dir);
        }
        if let Some(task) = self.size_job(dir, cx) {
            self.size_tasks.push(task);
        }
    }

    /// Starts sizing `dir` on its pool; dropping the task cancels the worker. `None` while one runs already.
    pub(crate) fn size_job(&mut self, dir: PathBuf, cx: &mut Context<Self>) -> Option<Task<()>> {
        if matches!(self.folder_sizes.get(&dir), Some(SizeState::Calculating(_))) {
            return None;
        }
        self.folder_sizes.insert(dir.clone(), SizeState::Calculating(SizeTotals::default()));
        let (tx, rx) = async_channel::unbounded::<(bool, SizeTotals)>();
        let cancel = CancelToken::new();
        let (d2, c2) = (dir.clone(), cancel.clone());
        self.pool_for(&dir).execute(move || {
            #[cfg(test)]
            test_size_hold::wait(&c2);
            let tx2 = tx.clone();
            let t = folder_size(&d2, &c2, |t| {
                let _ = tx2.try_send((false, t));
            });
            #[cfg(test)]
            test_size_hold::finished(&c2);
            let _ = tx.send_blocking((true, t));
        });
        let task = cx.spawn(async move |this, cx| {
            let _guard = crate::ui::workspace::CancelGuard(cancel);
            while let Ok((done, t)) = rx.recv().await {
                let key = dir.clone();
                if this
                    .update(cx, |w, cx| {
                        w.folder_sizes.insert(key, if done { SizeState::Done(t) } else { SizeState::Calculating(t) });
                        cx.notify();
                    })
                    .is_err()
                    || done
                {
                    return;
                }
            }
        });
        Some(task)
    }

    /// FW-09: opens `targets` (the current folder when empty) in the app set in Settings. `open -a`
    /// runs off the UI thread; a failure, e.g. an app that was removed, shows in the status line.
    fn open_in_external_app(&mut self, app: Option<PathBuf>, mut targets: Vec<PathBuf>, cx: &mut Context<Self>) {
        let Some(app) = app else { return };
        if targets.is_empty() {
            targets.push(self.tab().location.clone());
        }
        let opened = self.pool_for(&targets[0]).run(move || platform::open_in_app(&app, &targets));
        cx.spawn(async move |w, cx| {
            if let Some(Err(e)) = opened.await {
                let _ = w.update(cx, |w, cx| w.notify_status(format!("Could not open: {e}"), cx));
            }
        })
        .detach();
    }

    // ----- dialogs ---------------------------------------------------------------------

    /// Tags: toggling a color applies it to all selected items, or removes it when all have it.
    pub(crate) fn tags_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let entries = self.selected_entries();
        if entries.is_empty() {
            self.notify_status("Select files or folders first", cx);
            return;
        }
        let standards = self.standard_tags.clone();
        let this = cx.entity().downgrade();
        dialog_chrome::open(window, cx, move |dialog, _, cx| {
            let p = palette(cx);
            dialog
                .title("Tags")
                .w(px(560.))
                .child(
                    div()
                        .text_color(p.muted)
                        .child(SharedString::from(format!("Apply or remove tags on {} selected item(s).", entries.len()))),
                )
                .child(h_flex().flex_wrap().gap_2().my_4().children(standards.iter().map(|(name, standard)| {
                    let all = all_have_standard_tag(&entries, standard, name);
                    let (entries, this, name, standard) = (entries.clone(), this.clone(), *name, standard.clone());
                    Button::new(SharedString::from(format!("tag-{name}")))
                        .selected(all)
                        .accessibility_label(label_tag_chip(&standard.name, all))
                        .child(
                            h_flex()
                                .gap_2()
                                .child(
                                    div()
                                        .size(px(11.))
                                        .rounded_full()
                                        .bg(crate::ui::theme::tag_color(standard.color, &p).unwrap_or(p.muted)),
                                )
                                .child(standard.name.clone()),
                        )
                        .on_click(move |_, window, cx| {
                            window.close_dialog(cx);
                            let (entries, standard) = (entries.clone(), standard.clone());
                            let _ = this.update(cx, |w, cx| {
                                let dir = w.tab().location.clone();
                                w.note_own_operation(entries.iter().map(|e| e.path.clone()));
                                w.run_op(dir, false, cx, move || {
                                    let results = entries
                                        .iter()
                                        .filter_map(|e| {
                                            set_standard_tag(&e.path, &standard, name, !all).err().map(|err| ops::ItemResult {
                                                path: e.path.clone(),
                                                outcome: ItemOutcome::Failed(err.to_string()),
                                            })
                                        })
                                        .collect();
                                    (results, None)
                                });
                            });
                        })
                })))
                .child(div().text_xs().text_color(p.muted).child("Tags are stored as Finder tags and preserve custom tags."))
                .footer(footer(cx).child(primary_button("close").label("Done").on_click(|_, window, cx| window.close_dialog(cx))))
        });
    }

    fn connect_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let workspace = cx.entity().downgrade();
        let view = cx.new(|cx| crate::ui::connect::ConnectView::new(workspace, window, cx));
        #[cfg(test)]
        {
            self.dialog_view = Some(AnyView::from(view.clone()).downgrade());
        }
        let first = Cell::new(true);
        dialog_chrome::open(window, cx, move |dialog, window, cx| {
            if first.replace(false) {
                view.read(cx).address_focus(cx).focus(window, cx);
            }
            let (connect, on_enter) = (view.clone(), view.clone());
            dialog
                .title("Connect to Server")
                .w(px(560.))
                .child(view.clone())
                // Return: the view closes the dialog itself, and only for a valid address.
                .on_ok(move |_, window, cx| {
                    on_enter.update(cx, |v, cx| v.connect(window, cx));
                    false
                })
                .footer(
                    footer(cx).child(Button::new("cancel").label("Cancel").on_click(|_, window, cx| window.close_dialog(cx))).child(
                        primary_button("connect")
                            .label("Connect")
                            .on_click(move |_, window, cx| connect.update(cx, |v, cx| v.connect(window, cx))),
                    ),
                )
        });
    }

    fn batch_rename_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let paths: Vec<PathBuf> = self.selected_entries().into_iter().map(|e| e.path).collect();
        if paths.is_empty() {
            self.notify_status("Select files first", cx);
            return;
        }
        let workspace = cx.entity().downgrade();
        let view = cx.new(|cx| crate::ui::batch_rename::BatchRenameView::new(paths, workspace, window, cx));
        #[cfg(test)]
        {
            self.dialog_view = Some(AnyView::from(view.clone()).downgrade());
        }
        dialog_chrome::open(window, cx, move |dialog, _, _| dialog.title("Batch Rename").w(px(720.)).child(view.clone()));
    }
}

#[cfg(test)]
mod tests {
    use super::stem_len;

    #[test]
    fn rename_preselects_the_stem() {
        assert_eq!(stem_len("report.final.pdf", false), "report.final".len());
        assert_eq!(stem_len("untitled folder", true), "untitled folder".len());
        assert_eq!(stem_len("my.dir", true), "my.dir".len());
        assert_eq!(stem_len(".bashrc", false), ".bashrc".len());
        assert_eq!(stem_len("Makefile", false), "Makefile".len());
        assert_eq!(stem_len("Grüße.txt", false), "Grüße".len());
    }
}
