//! Duplicate finder in the Disk Usage dialog (T-365, NW-46/47): searches the shown folder of the scan
//! on a worker (progress, Stop, minimum size), lists the groups, and moves the copies the user did not
//! keep to the Trash (undoable in the browser). No copy is preselected: the user picks the keeper of
//! each group (T365-Q2), and there is no control that could trash it.

use crate::ui::browser::{format_time, glyph_item};
use crate::ui::fileops::{Segment, segmented};
use crate::ui::remote::delete::AfterDelete;
use crate::ui::shell::theme::{Palette, palette};
use crate::ui::shell::workspace::{CancelGuard, Workspace};
use crate::ui::tools::diskusage::DiskUsageView;
use gpui_kit::component::button::Button;
use gpui_kit::component::menu::ContextMenuExt as _;
use gpui_kit::component::progress::Progress;
use gpui_kit::component::radio::Radio;
use gpui_kit::component::{Disableable as _, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};
use wayfold_core::fs::format_size;
use wayfold_core::ops::{self, ItemOutcome, UndoAction};
use wayfold_core::pool::{self, CancelToken};
use wayfold_core::tools::diskusage::UsageReport;
use wayfold_core::tools::duplicates::{self, DupGroup, DupReport, PlanRefused, Stage};

/// T365-Q3b: any non-empty file by default.
const MIN_SIZES: [Segment<u64>; 5] = [
    ("dup-min-any", "Any size", 1),
    ("dup-min-1k", "1 KiB", 1 << 10),
    ("dup-min-100k", "100 KiB", 100 << 10),
    ("dup-min-1m", "1 MiB", 1 << 20),
    ("dup-min-10m", "10 MiB", 10 << 20),
];
const ROW_H: f32 = 30.;
const LIST_H: f32 = 320.;
const PROGRESS_EVERY: Duration = Duration::from_millis(100);

pub(crate) enum Search {
    Running { done: usize, total: usize, stage: Stage },
    Done(DupReport),
}

enum Event {
    Progress(usize, usize, Stage),
    Done(DupReport),
}

/// What one Move to Trash did, for the note under the list.
struct TrashOutcome {
    trashed: Vec<PathBuf>,
    failed: Vec<String>,
    changed: usize,
    keeper_changed: usize,
    /// Copies on a volume without a Trash: the user is asked to delete them.
    no_trash: Vec<PathBuf>,
    undo: Option<UndoAction>,
}

pub struct DuplicatesView {
    root: PathBuf,
    disk_usage: WeakEntity<DiskUsageView>,
    workspace: WeakEntity<Workspace>,
    min_size: u64,
    pub(crate) search: Search,
    /// Per group of the report: the copy to keep, once the user picked one.
    pub(crate) keepers: Vec<Option<usize>>,
    job: Option<(CancelGuard, Task<()>)>,
    trashing: bool,
    pub(crate) note: Option<String>,
}

impl DuplicatesView {
    pub const DEFAULT_MIN_SIZE: u64 = 1;

    pub fn new(
        root: PathBuf,
        tree: (Arc<UsageReport>, PathBuf),
        disk_usage: WeakEntity<DiskUsageView>,
        workspace: WeakEntity<Workspace>,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut view = Self {
            root,
            disk_usage,
            workspace,
            min_size: Self::DEFAULT_MIN_SIZE,
            search: Search::Running { done: 0, total: 0, stage: Stage::Prefix },
            keepers: Vec::new(),
            job: None,
            trashing: false,
            note: None,
        };
        view.start(tree, cx);
        view
    }

    fn running(&self) -> bool {
        matches!(self.search, Search::Running { .. })
    }

    /// Searches the folder at `rel` in `tree` (relative to its root) on a worker; the walk of the tree
    /// runs there too, so a big scan does not stall the UI.
    fn start(&mut self, (tree, rel): (Arc<UsageReport>, PathBuf), cx: &mut Context<Self>) {
        let cancel = CancelToken::new();
        let (tx, rx) = async_channel::unbounded();
        let token = cancel.clone();
        let (root, min_size) = (self.root.clone(), self.min_size);
        pool::for_path(&self.root).execute(move || {
            let node = rel.iter().try_fold(&tree.root, |n, name| n.children.iter().find(|c| c.name == name));
            let found = node.map(|node| duplicates::candidates(node, &root, min_size)).unwrap_or_default();
            // Released before the long part: a trash meanwhile would otherwise copy the whole tree.
            drop(tree);
            let mut sent = None::<Instant>;
            let report = duplicates::find(found, &token, |done, total, stage| {
                if done == 0 || done == total || sent.is_none_or(|t| t.elapsed() >= PROGRESS_EVERY) {
                    sent = Some(Instant::now());
                    let _ = tx.try_send(Event::Progress(done, total, stage));
                }
            });
            let _ = tx.send_blocking(Event::Done(report));
        });
        let task = cx.spawn(async move |this, cx| {
            while let Ok(mut event) = rx.recv().await {
                // Only the newest progress matters; `Done` is always the last event.
                while let Ok(next) = rx.try_recv() {
                    event = next;
                }
                let done = matches!(event, Event::Done(_));
                if this.update(cx, |v, cx| v.apply(event, cx)).is_err() || done {
                    return;
                }
            }
        });
        self.job = Some((CancelGuard(cancel), task));
        self.search = Search::Running { done: 0, total: 0, stage: Stage::Prefix };
        self.keepers.clear();
        self.note = None;
        cx.notify();
    }

    fn apply(&mut self, event: Event, cx: &mut Context<Self>) {
        self.search = match event {
            Event::Progress(done, total, stage) => Search::Running { done, total, stage },
            Event::Done(report) => {
                self.keepers = vec![None; report.groups.len()];
                Search::Done(report)
            }
        };
        cx.notify();
    }

    /// Stops the search; the groups finished so far are shown, marked incomplete.
    pub(crate) fn stop(&mut self) {
        if let Some((guard, _)) = &self.job {
            guard.0.cancel();
        }
    }

    #[cfg(test)]
    pub(crate) fn stopped(&self) -> bool {
        self.job.as_ref().is_some_and(|(guard, _)| guard.0.is_cancelled())
    }

    /// A new search of the same folder in the Disk Usage tree as it is now (trashed files are gone from it).
    fn search_again(&mut self, min_size: u64, cx: &mut Context<Self>) {
        self.min_size = min_size;
        let Some(disk_usage) = self.disk_usage.upgrade() else { return };
        if let Some(tree) = disk_usage.read(cx).shared_tree(&self.root) {
            self.start(tree, cx);
        }
    }

    fn pick_keeper(&mut self, group: usize, file: usize, cx: &mut Context<Self>) {
        if let Some(keeper) = self.keepers.get_mut(group) {
            *keeper = Some(file);
            cx.notify();
        }
    }

    fn report(&self) -> Option<&DupReport> {
        match &self.search {
            Search::Done(report) => Some(report),
            Search::Running { .. } => None,
        }
    }

    /// Groups whose keeper is picked.
    fn decided(&self) -> Vec<usize> {
        self.keepers.iter().enumerate().filter_map(|(g, k)| k.map(|_| g)).collect()
    }

    /// Moves the extras of `groups` to the Trash on a worker. `plan_trash` re-checks every copy first and
    /// never plans the keeper; one undo record covers the batch. Copies on a volume without a Trash
    /// are offered for deletion afterwards.
    pub(crate) fn trash_extras(&mut self, groups: Vec<usize>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(report) = self.report() else { return };
        if self.trashing {
            return;
        }
        let picked: Vec<(DupGroup, Option<usize>)> =
            groups.iter().filter_map(|&g| Some((report.groups.get(g)?.clone(), *self.keepers.get(g)?))).collect();
        let job = pool::for_path(&self.root).run(move || {
            let mut outcome = TrashOutcome { trashed: vec![], failed: vec![], changed: 0, keeper_changed: 0, no_trash: vec![], undo: None };
            let mut paths = Vec::new();
            for (group, keeper) in picked {
                match duplicates::plan_trash(&group, keeper) {
                    Ok(plan) => {
                        outcome.changed += plan.changed.len();
                        paths.extend(plan.trash);
                    }
                    Err(PlanRefused::KeeperChanged) => outcome.keeper_changed += 1,
                    Err(PlanRefused::NoKeeper) => {}
                }
            }
            let (results, undo) = ops::trash(&paths);
            for r in results {
                match r.outcome {
                    ItemOutcome::Done(_) => outcome.trashed.push(r.path),
                    ItemOutcome::Failed(e) if e == ops::NO_TRASH => outcome.no_trash.push(r.path),
                    ItemOutcome::Failed(e) | ItemOutcome::Skipped(e) => outcome.failed.push(format!("{}: {e}", r.path.display())),
                }
            }
            outcome.undo = undo;
            outcome
        });
        self.trashing = true;
        cx.notify();
        let workspace = self.workspace.clone();
        cx.spawn_in(window, async move |this, cx| {
            let Some(mut outcome) = job.await else { return };
            let undo = outcome.undo.take();
            this.update_in(cx, |v, window, cx| {
                v.trashing = false;
                v.drop_files(&outcome.trashed, cx);
                v.note = trash_note(&outcome);
                cx.notify();
                if let Some(first) = outcome.no_trash.first() {
                    let dir = first.parent().unwrap_or(first).to_path_buf();
                    let view = cx.entity().downgrade();
                    let after: AfterDelete = Box::new(move |gone, _, cx| {
                        view.update(cx, |v, cx| {
                            v.drop_files(&gone, cx);
                            v.note = Some(format!("{} copies deleted", gone.len()));
                            cx.notify();
                        })
                        .ok();
                    });
                    let paths = std::mem::take(&mut outcome.no_trash);
                    v.workspace.update(cx, |w, cx| w.confirm_remote_delete(paths, dir, Some(after), window, cx)).ok();
                }
            })
            .ok();
            workspace
                .update(cx, |w, cx| {
                    w.note_own_operation(outcome.trashed.iter().cloned());
                    if let Some(u) = undo {
                        w.record_undo(u, cx);
                    }
                    let here = w.tab().location.clone();
                    w.load(here, cx);
                })
                .ok();
        })
        .detach();
    }

    /// Takes removed files out of the groups and the Disk Usage tree.
    fn drop_files(&mut self, gone: &[PathBuf], cx: &mut Context<Self>) {
        self.disk_usage
            .update(cx, |du, cx| {
                gone.iter().for_each(|p| du.remove_path(p));
                cx.notify();
            })
            .ok();
        self.forget(gone);
    }

    /// Takes trashed files out of the groups; a group left with one copy is done.
    fn forget(&mut self, trashed: &[PathBuf]) {
        let Search::Done(report) = &mut self.search else { return };
        let gone: HashSet<&Path> = trashed.iter().map(PathBuf::as_path).collect();
        let (mut groups, mut keepers) = (Vec::new(), Vec::new());
        for (mut group, keeper) in report.groups.drain(..).zip(self.keepers.drain(..)) {
            let kept = keeper.map(|k| group.files[k].path.clone());
            group.files.retain(|f| !gone.contains(f.path.as_path()));
            if group.files.len() > 1 {
                keepers.push(kept.and_then(|path| group.files.iter().position(|f| f.path == path)));
                groups.push(group);
            }
        }
        report.reclaimable = groups.iter().map(DupGroup::reclaimable).sum();
        report.groups = groups;
        self.keepers = keepers;
    }

    fn copy_list(&self, cx: &mut App) {
        let Some(report) = self.report() else { return };
        let text = report
            .groups
            .iter()
            .map(|g| g.files.iter().map(|f| f.path.display().to_string()).collect::<Vec<_>>().join("\n"))
            .collect::<Vec<_>>()
            .join("\n\n");
        cx.write_to_clipboard(ClipboardItem::new_string(text));
    }

    fn render_progress(&self, done: usize, total: usize, stage: Stage, p: Palette) -> AnyElement {
        let text = match stage {
            Stage::Prefix => format!("Reading the start of same-size files… {done} of {total}"),
            Stage::Full => format!("Comparing likely copies in full… {done} of {total}"),
        };
        let percent = if total == 0 { 0. } else { done as f32 / total as f32 * 100. };
        v_flex()
            .gap_1()
            .child(div().text_sm().text_color(p.text).child(text))
            .child(Progress::new("dup-progress").value(percent).accessibility_label("Duplicate search progress"))
            .into_any_element()
    }

    fn render_results(&self, report: &DupReport, p: Palette, cx: &mut Context<Self>) -> AnyElement {
        let summary = match report.groups.len() {
            0 => "No duplicates found.".to_string(),
            n => format!("{n} group(s) · up to {} reclaimable", format_size(report.reclaimable)),
        };
        let decided = self.decided();
        let trash_all = Button::new("dup-trash-all")
            .small()
            .label(format!("Move Extras of {} Group(s) to Trash", decided.len()))
            .disabled(decided.is_empty() || self.trashing)
            .on_click(cx.listener(move |v, _, window, cx| v.trash_extras(decided.clone(), window, cx)));
        let copy = Button::new("dup-copy-list").small().label("Copy List").on_click(cx.listener(|v, _, _, cx| v.copy_list(cx)));
        v_flex()
            .gap_2()
            .child(
                h_flex()
                    .gap_2()
                    .items_center()
                    .child(div().id("dup-summary").flex_1().text_sm().text_color(p.text).child(summary))
                    .when(!report.groups.is_empty(), |d| d.child(copy).child(trash_all)),
            )
            .when(report.cancelled, |d| d.child(note(p.warning, "⚠ Search stopped: the list is incomplete")))
            .when(report.skipped_folded > 0, |d| {
                d.child(note(p.muted, format!("{} files in crowded folders were not checked", report.skipped_folded)))
            })
            .when(!report.unreadable.is_empty(), |d| {
                d.child(note(p.muted, format!("{} files could not be read or changed since the scan", report.unreadable.len())))
            })
            .when(!report.groups.is_empty(), |d| {
                d.child(note(
                    p.muted,
                    "Pick the copy to keep in each group. Copies that share their space (APFS clones) free less, so sizes are \"up to\".",
                ))
                .child(self.render_list(report, p, cx))
            })
            .into_any_element()
    }

    fn render_list(&self, report: &DupReport, p: Palette, cx: &mut Context<Self>) -> impl IntoElement {
        // One line per group header and per copy, so the list can be uniform.
        let lines: Vec<(usize, Option<usize>)> = report
            .groups
            .iter()
            .enumerate()
            .flat_map(|(g, group)| [(g, None)].into_iter().chain((0..group.files.len()).map(move |f| (g, Some(f)))))
            .collect();
        let list = uniform_list(
            "dup-rows",
            lines.len(),
            cx.processor(move |v: &mut DuplicatesView, range: std::ops::Range<usize>, _, cx| {
                let p = palette(cx);
                let Some(report) = v.report() else { return vec![] };
                range
                    .filter_map(|line| Some((line, *lines.get(line)?)))
                    .map(|(line, (g, file))| match file {
                        None => v.group_header(g, &report.groups[g], p, cx),
                        Some(f) => v.copy_row(line, g, f, &report.groups[g], p, cx),
                    })
                    .collect()
            }),
        )
        .h_full();
        div().h(px(LIST_H)).border_1().border_color(p.line).rounded_md().child(list)
    }

    fn group_header(&self, g: usize, group: &DupGroup, p: Palette, cx: &mut Context<Self>) -> AnyElement {
        let keeper = self.keepers.get(g).copied().flatten();
        h_flex()
            .h(px(ROW_H))
            .px_3()
            .gap_2()
            .bg(p.panel)
            .text_sm()
            .child(div().flex_1().min_w_0().truncate().font_weight(FontWeight::SEMIBOLD).child(format!(
                "{} copies · {} each · up to {} reclaimable",
                group.files.len(),
                format_size(group.size),
                format_size(group.reclaimable())
            )))
            .when(keeper.is_none(), |d| d.child(div().text_xs().text_color(p.muted).child("Pick the copy to keep")))
            .child(
                Button::new(("dup-trash", g))
                    .xsmall()
                    .label("Move Extras to Trash")
                    .disabled(keeper.is_none() || self.trashing)
                    .on_click(cx.listener(move |v, _, window, cx| v.trash_extras(vec![g], window, cx))),
            )
            .into_any_element()
    }

    fn copy_row(&self, line: usize, g: usize, f: usize, group: &DupGroup, p: Palette, cx: &mut Context<Self>) -> AnyElement {
        let file = &group.files[f];
        let keeper = self.keepers.get(g).copied().flatten();
        let role = match keeper {
            Some(k) if k == f => "keeper",
            Some(_) => "extra",
            None => "copy",
        };
        let shown = file.path.strip_prefix(&self.root).unwrap_or(&file.path).display().to_string();
        let path = file.path.clone();
        let disk_usage = self.disk_usage.clone();
        h_flex()
            .id(("dup-row", line))
            .debug_selector(move || format!("dup-row-{line}"))
            .h(px(ROW_H))
            .px_3()
            .gap_2()
            .text_sm()
            .border_b_1()
            .border_color(p.line.opacity(0.5))
            .child(
                Radio::new(("dup-keep", line))
                    .checked(keeper == Some(f))
                    .accessibility_label(format!("{}, {role}", file.path.display()))
                    .on_click(cx.listener(move |v, _, _, cx| v.pick_keeper(g, f, cx))),
            )
            .child(div().flex_1().min_w_0().truncate().child(shown))
            .child(div().flex_none().w(px(130.)).text_xs().text_color(p.muted).child(format_time(file.modified)))
            .child(div().flex_none().w(px(56.)).text_xs().text_color(if role == "keeper" { p.accent } else { p.muted }).child(role))
            .context_menu(move |menu, _, _| {
                let (path, disk_usage) = (path.clone(), disk_usage.clone());
                menu.item(glyph_item("Show in Browser", "folder-search").on_click(move |_, window, cx| {
                    disk_usage.update(cx, |du, cx| du.reveal_path(path.clone(), window, cx)).ok();
                }))
            })
            .into_any_element()
    }
}

fn note(color: Hsla, text: impl Into<SharedString>) -> Div {
    div().text_xs().text_color(color).child(text.into())
}

fn trash_note(outcome: &TrashOutcome) -> Option<String> {
    let mut parts = Vec::new();
    if !outcome.trashed.is_empty() {
        parts.push(format!("{} copies moved to the Trash", outcome.trashed.len()));
    }
    if outcome.changed > 0 {
        parts.push(format!("{} changed since the search and were left alone", outcome.changed));
    }
    if outcome.keeper_changed > 0 {
        parts.push(format!("{} group(s) skipped: the kept copy changed since the search", outcome.keeper_changed));
    }
    if let Some(first) = outcome.failed.first() {
        parts.push(format!("{} could not be moved ({first})", outcome.failed.len()));
    }
    (!parts.is_empty()).then(|| parts.join(" · "))
}

impl Render for DuplicatesView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = palette(cx);
        let busy = self.running() || self.trashing;
        let picker =
            segmented("dup-min-size", &MIN_SIZES, self.min_size, |_| busy, cx.listener(|v, min: &u64, _, cx| v.search_again(*min, cx)));
        let body = match &self.search {
            Search::Running { done, total, stage } => self.render_progress(*done, *total, *stage, p),
            Search::Done(report) => self.render_results(report, p, cx),
        };
        v_flex()
            .gap_2()
            .child(
                h_flex()
                    .gap_2()
                    .items_center()
                    .child(div().text_sm().text_color(p.muted).child("Minimum size"))
                    .child(picker)
                    .child(div().flex_1())
                    .when(self.running(), |d| d.child(Button::new("dup-stop").label("Stop").on_click(cx.listener(|v, _, _, _| v.stop())))),
            )
            .child(body)
            .when_some(self.note.clone(), |d, text| d.child(div().id("dup-note").text_sm().text_color(p.text).child(text)))
    }
}
