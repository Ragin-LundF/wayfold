//! Folder comparison, reviewed sync plan and progress from the shared transfer queue.

use crate::ui::browser::{format_time, icon, shorten_middle};
use crate::ui::fileops::transfers::CountingBar;
use crate::ui::fileops::{Segment, folder_label, segmented};
use crate::ui::shell::dialog_chrome::{self, field, footer, primary_button};
use crate::ui::shell::theme::{Palette, palette};
use crate::ui::shell::workspace::{CancelGuard, Workspace};
use crate::ui::tools::table_cell;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::{Disableable as _, Selectable as _, Sizable as _};
use gpui_kit::component::{WindowExt as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::path::{Component, Path, PathBuf};
use wayfold_core::fs::format_size;
use wayfold_core::ops::TransferState;
use wayfold_core::tools::compare::{self, CompareEvent, CompareMode, CopyStep, DiffRow, DiffStatus, Direction, Side};

const ROW_H: f32 = 40.;
const LIST_H: f32 = 360.;
const STATUS_W: Option<f32> = Some(114.);
const SIDE_W: Option<f32> = Some(112.);
const COPY_W: Option<f32> = Some(112.);
const CHECK_W: Option<f32> = Some(20.);
const MODES: [Segment<CompareMode>; 2] = [("mode-quick", "Quick", CompareMode::Quick), ("mode-exact", "Exact", CompareMode::Exact)];
const DIRECTIONS: [Segment<Direction>; 3] = [
    ("cmp-sync-right", "Left → right", Direction::LeftToRight),
    ("cmp-sync-both", "Both ways", Direction::Both),
    ("cmp-sync-left", "Left ← Right", Direction::RightToLeft),
];

#[derive(Clone, Copy, PartialEq)]
enum Filter {
    All,
    CanSync,
    Same,
}

enum ReviewLine {
    Destination(usize, usize),
    Copy(usize, usize, usize),
}

struct Plan {
    roots: [PathBuf; 2],
    steps: Vec<CopyStep>,
    lines: Vec<ReviewLine>,
    count: usize,
}

impl Plan {
    fn new(steps: Vec<CopyStep>, roots: [PathBuf; 2]) -> Self {
        let count = steps.iter().map(|step| step.sources.len()).sum::<usize>();
        let mut lines = Vec::with_capacity(count + 2);
        for side in [0, 1] {
            let files: Vec<_> = steps
                .iter()
                .enumerate()
                .filter(|(_, step)| usize::from(step.to_right) == side)
                .flat_map(|(i, step)| (0..step.sources.len()).map(move |j| ReviewLine::Copy(side, i, j)))
                .collect();
            if !files.is_empty() {
                lines.push(ReviewLine::Destination(side, files.len()));
                lines.extend(files);
            }
        }
        Self { roots, steps, lines, count }
    }
}

/// Row tallies, kept current on every scan batch, selection, direction, filter and hidden change.
#[derive(Default)]
struct Counts {
    all: usize,
    can_sync: usize,
    same: usize,
    to_left: usize,
    to_right: usize,
    /// Hidden rows that could sync but are left out while hidden items are not shown.
    hidden: usize,
    /// Missing files among the visible rows, and how many of them are selected.
    missing_shown: usize,
    missing_shown_selected: usize,
}

pub struct CompareView {
    workspace: WeakEntity<Workspace>,
    pub(crate) left: Entity<InputState>,
    pub(crate) right: Entity<InputState>,
    pub(crate) mode: CompareMode,
    pub(crate) rows: Vec<(DiffRow, bool)>,
    direction: Direction,
    filter: Filter,
    show_hidden: bool,
    editing_paths: bool,
    pub(crate) visible: Vec<usize>,
    counts: Counts,
    roots: Option<(PathBuf, PathBuf)>,
    scan: Option<(CancelGuard, Task<()>)>,
    pub(crate) running: bool,
    cancelled: bool,
    planning: Option<Task<()>>,
    review: Option<Plan>,
    queued: Vec<String>,
    transfer_status: Option<String>,
}

impl CompareView {
    pub fn new(left: PathBuf, right: PathBuf, workspace: WeakEntity<Workspace>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let input = |p: PathBuf, window: &mut Window, cx: &mut Context<Self>| {
            let input = cx.new(|cx| InputState::new(window, cx).default_value(p.to_string_lossy().into_owned()));
            cx.observe(&input, |_, _, cx| cx.notify()).detach();
            input
        };
        if let Some(workspace) = workspace.upgrade() {
            cx.observe(&workspace, |v, w, cx| v.update_transfers(&w, cx)).detach();
        }
        Self {
            workspace,
            left: input(left, window, cx),
            right: input(right, window, cx),
            mode: CompareMode::Quick,
            rows: Vec::new(),
            direction: Direction::Both,
            filter: Filter::All,
            show_hidden: false,
            editing_paths: false,
            visible: Vec::new(),
            counts: Counts::default(),
            roots: None,
            scan: None,
            running: false,
            cancelled: false,
            planning: None,
            review: None,
            queued: Vec::new(),
            transfer_status: None,
        }
    }

    fn paths(&self, cx: &App) -> (PathBuf, PathBuf) {
        let path = |i: &Entity<InputState>| PathBuf::from(i.read(cx).value().trim().to_string());
        (path(&self.left), path(&self.right))
    }

    pub(crate) fn start(&mut self, cx: &mut Context<Self>) {
        self.editing_paths = false;
        self.start_scan(self.paths(cx), cx);
    }

    fn start_scan(&mut self, (left, right): (PathBuf, PathBuf), cx: &mut Context<Self>) {
        self.rows.clear();
        self.refresh();
        self.cancelled = false;
        self.planning = None;
        self.review = None;
        self.roots = Some((left.clone(), right.clone()));
        let handle = compare::start_compare(left, right, self.mode);
        let events = handle.events.clone();
        let task = cx.spawn(async move |this, cx| {
            while let Ok(ev) = events.recv().await {
                let mut batch = vec![ev];
                while let Ok(e) = events.try_recv() {
                    batch.push(e);
                }
                if this
                    .update(cx, |v, cx| {
                        for ev in batch {
                            v.apply(ev);
                        }
                        cx.notify();
                    })
                    .is_err()
                {
                    return;
                }
            }
        });
        self.scan = Some((CancelGuard(handle.cancel), task));
        self.running = true;
        cx.notify();
    }

    fn apply(&mut self, ev: CompareEvent) {
        match ev {
            CompareEvent::Rows(rows) => {
                for row in rows {
                    let selected = self.default_selected(&row);
                    self.rows.push((row, selected));
                    self.tally(self.rows.len() - 1);
                }
            }
            CompareEvent::Done { cancelled } => {
                self.cancelled = cancelled;
                self.running = false;
            }
        }
    }

    /// Hidden items that are not shown are never selected, so they are never synced.
    fn shown(&self, row: &DiffRow) -> bool {
        self.show_hidden || !hidden_path(&row.rel)
    }

    /// Missing files are selected by default; differing versions wait for an explicit choice.
    fn default_selected(&self, row: &DiffRow) -> bool {
        self.shown(row) && missing_file(row, self.direction)
    }

    /// Adds row `ix` to the visible rows (if the filter shows it) and to the counts.
    fn tally(&mut self, ix: usize) {
        let (row, selected) = &self.rows[ix];
        let selected = *selected;
        let shown = self.shown(row);
        let (to_left, to_right) = row
            .copy_directions(self.direction)
            .fold((false, false), |(left, right), dir| if dir == Direction::RightToLeft { (true, right) } else { (left, true) });
        let can_sync = to_left || to_right;
        let same = row.status == DiffStatus::Same;
        let missing = matches!(row.status, DiffStatus::LeftOnly | DiffStatus::RightOnly) && can_sync;
        let filtered_in = match self.filter {
            Filter::All => true,
            Filter::CanSync => can_sync,
            Filter::Same => same,
        };
        let counts = &mut self.counts;
        if !shown {
            counts.hidden += usize::from(can_sync);
            return;
        }
        counts.all += 1;
        counts.same += usize::from(same);
        counts.can_sync += usize::from(can_sync);
        if selected {
            counts.to_left += usize::from(to_left);
            counts.to_right += usize::from(to_right);
        }
        if filtered_in {
            self.visible.push(ix);
            if missing {
                counts.missing_shown += 1;
                counts.missing_shown_selected += usize::from(selected);
            }
        }
    }

    fn refresh(&mut self) {
        self.visible.clear();
        self.counts = Counts::default();
        for ix in 0..self.rows.len() {
            self.tally(ix);
        }
    }

    fn set_direction(&mut self, direction: Direction, cx: &mut Context<Self>) {
        if self.direction == direction {
            return;
        }
        self.direction = direction;
        self.filter = Filter::All;
        for ix in 0..self.rows.len() {
            self.rows[ix].1 = self.default_selected(&self.rows[ix].0);
        }
        self.review = None;
        self.refresh();
        cx.notify();
    }

    fn set_show_hidden(&mut self, show: bool, cx: &mut Context<Self>) {
        self.show_hidden = show;
        for ix in 0..self.rows.len() {
            if hidden_path(&self.rows[ix].0.rel) {
                self.rows[ix].1 = self.default_selected(&self.rows[ix].0);
            }
        }
        self.refresh();
        cx.notify();
    }

    fn set_selected(&mut self, ix: usize, selected: bool, cx: &mut Context<Self>) {
        self.rows[ix].1 = selected;
        self.review = None;
        self.refresh();
        cx.notify();
    }

    fn select_shown_missing(&mut self, selected: bool, cx: &mut Context<Self>) {
        for i in 0..self.visible.len() {
            let ix = self.visible[i];
            if missing_file(&self.rows[ix].0, self.direction) {
                self.rows[ix].1 = selected;
            }
        }
        self.refresh();
        cx.notify();
    }

    fn review_plan(&mut self, cx: &mut Context<Self>) {
        let Some((l, r)) = self.roots.clone().filter(|roots| *roots == self.paths(cx)) else { return };
        let rows: Vec<_> = self.rows.iter().filter(|(row, chosen)| *chosen && self.shown(row)).map(|(row, _)| row.clone()).collect();
        let direction = self.direction;
        let pool = if wayfold_core::fs::is_network_path(&l) || wayfold_core::fs::is_network_path(&r) {
            wayfold_core::pool::remote()
        } else {
            wayfold_core::pool::local()
        };
        let future = pool.run(move || Plan::new(compare::copy_plan(&l, &r, &rows, direction), [l, r]));
        self.planning = Some(cx.spawn(async move |this, cx| {
            let plan = future.await;
            let _ = this.update(cx, |v, cx| {
                v.planning = None;
                v.review = plan;
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn apply_plan(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.roots.as_ref().is_none_or(|roots| *roots != self.paths(cx)) {
            return;
        }
        let Some(plan) = self.review.take() else { return };
        let ids =
            self.workspace.update(cx, |w, cx| plan.steps.into_iter().filter_map(|step| w.start_sync_copy(step, window, cx)).collect());
        self.queued = ids.unwrap_or_default();
        self.transfer_status = None;
        cx.notify();
    }

    fn update_transfers(&mut self, workspace: &Entity<Workspace>, cx: &mut Context<Self>) {
        if self.queued.is_empty() {
            return;
        }
        let jobs = || workspace.read(cx).transfers.iter().filter(|t| self.queued.contains(&t.id));
        if jobs().any(|t| !t.state.is_final()) {
            return;
        }
        self.transfer_status = Some(if jobs().all(|t| t.state == TransferState::Completed && t.errors.is_empty()) {
            "Sync complete".into()
        } else {
            "Sync finished with skipped, failed or cancelled copies".into()
        });
        self.queued.clear();
        if let Some(roots) = self.roots.clone() {
            self.start_scan(roots, cx);
        }
    }

    /// The file detail dialog (opened from a file name): both versions, where they are, and saved versions.
    /// It shows the row of the latest scan, so a rescan after a sync refreshes it.
    fn open_detail(&self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some((left, right)) = self.roots.clone() else { return };
        let (opened, view) = (self.rows[ix].0.clone(), cx.entity().downgrade());
        dialog_chrome::open(window, cx, move |dialog, _, cx| {
            let Some(view) = view.upgrade() else { return dialog };
            let view = view.read(cx);
            let row = view.rows.iter().find(|(row, _)| row.rel == opened.rel).map_or(&opened, |(row, _)| row);
            let (row, direction) = (row.clone(), view.direction);
            let p = palette(cx);
            let (label, glyph, color) = status_style(&row, direction, p);
            let (saved_left, saved_right) = row.saved_versions();
            dialog
                .title(row.rel.display().to_string())
                .w(px(600.))
                .child(
                    v_flex().gap_3().child(h_flex().child(pill(label, glyph, color))).child(
                        h_flex()
                            .gap_3()
                            .items_start()
                            .child(detail_card(&left, &row.rel, row.left.as_ref(), saved_left, p))
                            .child(detail_card(&right, &row.rel, row.right.as_ref(), saved_right, p)),
                    ),
                )
                .footer(footer(cx).child(Button::new("cmp-detail-done").label("Done").on_click(|_, window, cx| window.close_dialog(cx))))
        });
    }

    fn render_row(&self, ix: usize, p: Palette, cx: &mut Context<Self>) -> AnyElement {
        let (row, selected) = &self.rows[ix];
        let (label, glyph, color) = status_style(row, self.direction, p);
        let copies = row.copy_directions(self.direction).count();
        let action = match copies {
            0 => "Leave as is",
            2 => "Keep both",
            _ if row.status == DiffStatus::Different => "Save as copy",
            _ if row.status == DiffStatus::LeftOnly => "Copy to right",
            _ => "Copy to left",
        };
        let enabled = copies > 0 && !self.running && !self.cancelled && self.queued.is_empty();
        let name = row.rel.file_name().map_or_else(|| "(compared folder)".into(), |name| name.to_string_lossy().into_owned());
        let parent = row.rel.parent().filter(|path| !path.as_os_str().is_empty());
        let glyph_file = if row.left.iter().chain(row.right.iter()).any(|s| s.is_dir) { "folder" } else { "file" };
        h_flex()
            .id(("cmp-row", ix))
            .w_full()
            .h(px(ROW_H))
            .px_3()
            .gap_2()
            .text_sm()
            .border_b_1()
            .border_color(p.line.opacity(0.45))
            .when(ix % 2 == 1, |row| row.bg(p.panel.opacity(0.36)))
            .hover(|row| row.bg(p.panel))
            .child(
                table_cell(CHECK_W).child(
                    Checkbox::new(("cmp-include", ix))
                        .checked(*selected)
                        .disabled(!enabled)
                        .aria_label(format!("Include {}", row.rel.display()))
                        .on_click(cx.listener(move |v, checked: &bool, _, cx| v.set_selected(ix, *checked, cx))),
                ),
            )
            .child(
                table_cell(None).debug_selector(move || format!("cmp-path-{ix}")).child(
                    Button::new(("cmp-detail", ix))
                        .ghost()
                        .h_auto()
                        .px_1()
                        .py_0p5()
                        .accessibility_label(format!("Details for {}", row.rel.display()))
                        .on_click(cx.listener(move |v, _, window, cx| v.open_detail(ix, window, cx)))
                        .child(
                            h_flex().w_full().min_w_0().gap_2().child(icon(glyph_file).small().text_color(p.muted)).child(
                                v_flex()
                                    .flex_1()
                                    .min_w_0()
                                    .line_height(relative(1.15))
                                    .child(div().truncate().font_weight(FontWeight::MEDIUM).child(name))
                                    .children(
                                        parent.map(|path| div().truncate().text_xs().text_color(p.muted).child(path.display().to_string())),
                                    ),
                            ),
                        ),
                ),
            )
            .child(version(row.left.as_ref(), p))
            .child(version(row.right.as_ref(), p))
            .child(table_cell(STATUS_W).flex().child(pill(label, glyph, color)))
            .child(table_cell(COPY_W).debug_selector(move || format!("cmp-copy-{ix}")).child(
                if copies > 0 && row.status == DiffStatus::Different {
                    let checked = *selected;
                    let tip = if checked { "Skip differing versions" } else { action };
                    // The check icon carries the state, so it never rests on color alone.
                    let check = if checked { icon("check") } else { icon("check").text_color(transparent_black()) };
                    Button::new(("cmp-keep", ix))
                        .xsmall()
                        .icon(check)
                        .label(action)
                        .selected(checked)
                        .toggled(checked)
                        .when(checked, |b| b.primary())
                        .accessibility_label(tip)
                        .tooltip(tip)
                        .disabled(!enabled)
                        .on_click(cx.listener(move |v, _, _, cx| v.set_selected(ix, !checked, cx)))
                        .into_any_element()
                } else {
                    div().text_xs().text_color(p.muted).child(if copies > 0 && !selected { "Skip" } else { action }).into_any_element()
                },
            ))
            .into_any_element()
    }

    fn render_plan(&self, p: Palette, cx: &mut Context<Self>) -> impl IntoElement {
        let lines = self.review.as_ref().map_or(0, |plan| plan.lines.len());
        let list = uniform_list(
            "cmp-plan",
            lines,
            cx.processor(|v: &mut CompareView, range: std::ops::Range<usize>, _, cx| {
                let p = palette(cx);
                let Some(plan) = &v.review else { return vec![] };
                range.filter_map(|ix| plan.lines.get(ix)).map(|line| plan_line(plan, line, p)).collect()
            }),
        )
        .h_full();
        v_flex()
            .gap_3()
            .child(
                v_flex()
                    .gap_1()
                    .child(div().text_lg().font_weight(FontWeight::SEMIBOLD).child("Review sync plan"))
                    .child(div().text_sm().text_color(p.muted).child("Check the names and destinations before applying.")),
            )
            .child(
                v_flex()
                    .border_1()
                    .border_color(p.line)
                    .rounded_md()
                    .overflow_hidden()
                    .child(
                        h_flex()
                            .px_3()
                            .py_2()
                            .gap_3()
                            .text_xs()
                            .text_color(p.muted)
                            .child(div().flex_1().child("File to copy"))
                            .child(table_cell(COPY_W).child("Action")),
                    )
                    .child(div().h(px((lines.max(1) as f32 * ROW_H).min(LIST_H))).child(list)),
            )
    }

    #[cfg(test)]
    pub(crate) fn review_ready(&self) -> bool {
        self.review.is_some()
    }
}

fn hidden_path(path: &Path) -> bool {
    path.components().any(|part| matches!(part, Component::Normal(name) if name.as_encoded_bytes().starts_with(b".")))
}

/// A file present on one side that the sync in `direction` copies to the other.
fn missing_file(row: &DiffRow, direction: Direction) -> bool {
    matches!(row.status, DiffStatus::LeftOnly | DiffStatus::RightOnly) && row.copy_directions(direction).next().is_some()
}

fn pill(label: &'static str, glyph: &'static str, color: Hsla) -> Div {
    h_flex()
        .gap_1()
        .px_1()
        .py_0p5()
        .rounded_sm()
        .bg(color.opacity(0.09))
        .text_xs()
        .text_color(color)
        .child(icon(glyph).xsmall())
        .child(label)
}

fn plan_line(plan: &Plan, line: &ReviewLine, p: Palette) -> Div {
    let row = h_flex().w_full().h(px(ROW_H)).gap_3().px_3().text_sm().border_b_1().border_color(p.line.opacity(0.5));
    match *line {
        ReviewLine::Destination(side, count) => {
            let folder = &plan.roots[side];
            row.bg(p.panel)
                .child(icon("folder").small().text_color(p.success))
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .line_height(relative(1.15))
                        .child(div().truncate().font_weight(FontWeight::SEMIBOLD).child(format!("To {}", folder_label(folder))))
                        .child(div().truncate().text_xs().text_color(p.muted).child(crate::demo::shown_path(folder))),
                )
                .child(table_cell(COPY_W).text_xs().text_color(p.muted).child(copy_count(count)))
        }
        ReviewLine::Copy(side, i, j) => {
            let step = &plan.steps[i];
            let source = &step.sources[j];
            let name = &step.names[j];
            let copied_version = source.file_name() != Some(name);
            let subfolder = step.dest_dir.strip_prefix(&plan.roots[side]).unwrap_or(&step.dest_dir);
            let location = if subfolder.as_os_str().is_empty() {
                format!("From {}", folder_label(&plan.roots[1 - side]))
            } else {
                format!("{} · From {}", subfolder.display(), folder_label(&plan.roots[1 - side]))
            };
            row.hover(|row| row.bg(p.panel))
                .child(icon("file").small().text_color(p.muted))
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .line_height(relative(1.15))
                        .child(div().truncate().font_weight(FontWeight::MEDIUM).child(name.to_string_lossy().into_owned()))
                        .child(div().truncate().text_xs().text_color(p.muted).child(location)),
                )
                .child(table_cell(COPY_W).flex().child(if copied_version {
                    pill("Saved version", "copy", p.warning)
                } else {
                    pill("New copy", "plus", p.success)
                }))
        }
    }
}

fn copy_count(count: usize) -> String {
    format!("{count} {}", if count == 1 { "copy" } else { "copies" })
}

fn hidden_note(count: usize) -> Option<String> {
    (count > 0).then(|| format!("{count} hidden {} not included", if count == 1 { "item" } else { "items" }))
}

fn version(side: Option<&Side>, p: Palette) -> Div {
    table_cell(SIDE_W).child(match side {
        None => div().text_color(p.muted).child("—").into_any_element(),
        Some(s) => v_flex()
            .line_height(relative(1.15))
            .child(if s.is_dir { "Folder".into() } else { s.size.map(format_size).unwrap_or_else(|| "?".into()) })
            .child(div().text_xs().text_color(p.muted).child(format_time(s.modified)))
            .into_any_element(),
    })
}

fn detail_card(root: &Path, rel: &Path, side: Option<&Side>, saved: Option<&std::ffi::OsStr>, p: Palette) -> Div {
    let version = match side {
        None => "File absent".to_owned(),
        Some(s) if s.is_dir => format!("Folder · {}", format_time(s.modified)),
        Some(s) => format!("{} · {}", s.size.map(format_size).unwrap_or_else(|| "?".into()), format_time(s.modified)),
    };
    v_flex()
        .flex_1()
        .min_w_0()
        .gap_1()
        .p_3()
        .rounded_md()
        .border_1()
        .border_color(p.line)
        .text_sm()
        .child(div().font_weight(FontWeight::SEMIBOLD).child(folder_label(root)))
        .child(version)
        .when(side.is_some(), |d| d.child(div().text_xs().text_color(p.muted).child(crate::demo::shown_path(&root.join(rel)))))
        .children(saved.map(|name| {
            v_flex()
                .pt_1()
                .child(div().text_xs().font_weight(FontWeight::SEMIBOLD).child("Saved version"))
                .child(div().text_xs().child(name.to_string_lossy().into_owned()))
        }))
}

fn status_style(row: &DiffRow, direction: Direction, p: Palette) -> (&'static str, &'static str, Hsla) {
    if row.is_saved_copy() {
        return ("Saved copy", "copy", p.muted);
    }
    if row.is_stale_saved() {
        return ("Old saved copy", "copy", p.muted);
    }
    match row.status {
        DiffStatus::LeftOnly => ("Left only", "arrow-left", p.success),
        DiffStatus::RightOnly => ("Right only", "arrow-right", p.success),
        DiffStatus::Same => ("Same", "equal", p.muted),
        DiffStatus::Different if row.versions_kept(direction) => ("Versions kept", "check", p.success),
        DiffStatus::Different => match row.newer_side() {
            Some(Direction::LeftToRight) => ("Left newer", "arrow-up", p.warning),
            Some(Direction::RightToLeft) => ("Right newer", "arrow-up", p.warning),
            _ => ("Versions differ", "equal-not", p.warning),
        },
        DiffStatus::Unreadable(_) => ("Unreadable", "circle-alert", p.danger),
        DiffStatus::ChangedDuringScan => ("Changed", "clock-alert", p.danger),
    }
}

fn folder_card(path: &Path, role: &'static str, p: Palette) -> Div {
    let name = if path.as_os_str().is_empty() { "Choose a folder".into() } else { folder_label(path) };
    h_flex()
        .flex_1()
        .min_w_0()
        .gap_2()
        .child(
            h_flex()
                .size(px(34.))
                .flex_none()
                .justify_center()
                .rounded_md()
                .bg(p.success.opacity(0.10))
                .child(icon("folder").text_color(p.success)),
        )
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .gap_0p5()
                .child(div().truncate().font_weight(FontWeight::SEMIBOLD).child(name))
                .child(div().truncate().text_xs().text_color(p.muted).child(shorten_middle(&crate::demo::shown_path(path), 54))),
        )
        .child(div().flex_none().text_xs().text_color(p.muted).child(role))
}

/// What the render helpers share: the state flags and the folders as typed now.
struct Frame {
    busy: bool,
    syncing: bool,
    stale: bool,
    left: PathBuf,
    right: PathBuf,
}

impl CompareView {
    fn render_comparison(&self, f: &Frame, p: Palette, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .gap_3()
            .child(self.folder_header(f, p, cx))
            .child(self.toolbar(f, cx))
            .when(f.busy, |d| d.child(CountingBar { id: "cmp-progress".into() }))
            .child(self.table(f, p, cx))
    }

    fn folder_header(&self, f: &Frame, p: Palette, cx: &mut Context<Self>) -> impl IntoElement {
        let (left_role, arrow, right_role) = match self.direction {
            Direction::LeftToRight => ("Source", "arrow-right", "Destination"),
            Direction::RightToLeft => ("Destination", "arrow-left", "Source"),
            Direction::Both => ("Left folder", "arrow-left-right", "Right folder"),
        };
        let busy = f.busy;
        let directions = segmented(
            "cmp-direction",
            &DIRECTIONS,
            self.direction,
            |_| busy,
            cx.listener(|v, dir: &Direction, _, cx| v.set_direction(*dir, cx)),
        );
        v_flex()
            .border_1()
            .border_color(p.line)
            .rounded_lg()
            .overflow_hidden()
            .child(
                h_flex()
                    .px_3()
                    .py_2()
                    .gap_2()
                    .bg(p.panel.opacity(0.62))
                    .child(folder_card(&f.left, left_role, p))
                    .child(
                        h_flex()
                            .flex_none()
                            .size(px(28.))
                            .justify_center()
                            .rounded_full()
                            .border_1()
                            .border_color(p.line)
                            .bg(p.canvas)
                            .child(icon(arrow).small().text_color(p.success)),
                    )
                    .child(folder_card(&f.right, right_role, p)),
            )
            .when(self.editing_paths, |d| {
                d.child(
                    h_flex()
                        .px_3()
                        .pb_2()
                        .gap_3()
                        .child(div().flex_1().min_w_0().child(field("Left folder", Input::new(&self.left).disabled(busy))))
                        .child(div().flex_1().min_w_0().child(field("Right folder", Input::new(&self.right).disabled(busy)))),
                )
            })
            .child(
                h_flex()
                    .justify_between()
                    .px_3()
                    .py_1()
                    .border_t_1()
                    .border_color(p.line)
                    .gap_2()
                    .child(h_flex().gap_2().child(div().text_xs().text_color(p.muted).child("Sync direction")).child(directions))
                    .child(
                        Button::new("cmp-edit-folders")
                            .small()
                            .ghost()
                            .label(if self.editing_paths { "Hide paths" } else { "Edit folders" })
                            .aria_expanded(self.editing_paths)
                            .disabled(busy)
                            .on_click(cx.listener(|v, _, _, cx| {
                                v.editing_paths = !v.editing_paths;
                                cx.notify();
                            })),
                    ),
            )
    }

    fn toolbar(&self, f: &Frame, cx: &mut Context<Self>) -> impl IntoElement {
        let busy = f.busy;
        let c = &self.counts;
        let filter_options = [
            ("cmp-all", format!("All files {}", c.all), Filter::All),
            ("cmp-can-sync", format!("Can sync {}", c.can_sync), Filter::CanSync),
            ("cmp-same", format!("Same {}", c.same), Filter::Same),
        ];
        let filters = segmented(
            "cmp-filter",
            &filter_options,
            self.filter,
            |_| false,
            cx.listener(|v, filter: &Filter, _, cx| {
                v.filter = *filter;
                v.refresh();
                cx.notify();
            }),
        );
        let modes = segmented(
            "cmp-mode",
            &MODES,
            self.mode,
            |_| busy,
            cx.listener(|v, mode: &CompareMode, _, cx| {
                if v.mode != *mode {
                    v.mode = *mode;
                    if v.roots.is_some() && !v.editing_paths {
                        v.start(cx);
                    }
                    cx.notify();
                }
            }),
        );
        h_flex()
            .gap_2()
            .items_center()
            .child(filters)
            .child(
                Checkbox::new("cmp-hidden")
                    .label("Show hidden")
                    .checked(self.show_hidden)
                    .disabled(busy)
                    .on_click(cx.listener(|v, checked: &bool, _, cx| v.set_show_hidden(*checked, cx))),
            )
            .child(div().flex_1())
            .child(modes)
            .child(if self.running {
                Button::new("cmp-cancel").small().label("Stop").on_click(cx.listener(|v, _, _, _| {
                    if let Some((guard, _)) = &v.scan {
                        guard.0.cancel();
                    }
                }))
            } else {
                Button::new("cmp-start")
                    .small()
                    .label(if self.roots.is_some() && !f.stale { "Compare again" } else { "Compare" })
                    .disabled(busy)
                    .on_click(cx.listener(|v, _, _, cx| {
                        v.transfer_status = None;
                        v.start(cx);
                    }))
            })
    }

    fn table(&self, f: &Frame, p: Palette, cx: &mut Context<Self>) -> impl IntoElement {
        let list = uniform_list(
            "cmp-rows",
            self.visible.len(),
            cx.processor(|v: &mut CompareView, range: std::ops::Range<usize>, _, cx| {
                let p = palette(cx);
                range.filter_map(|i| v.visible.get(i).copied()).map(|ix| v.render_row(ix, p, cx)).collect()
            }),
        )
        .h_full();
        let c = &self.counts;
        let all_missing = c.missing_shown > 0 && c.missing_shown_selected == c.missing_shown;
        let empty = if self.running { "Comparing folders…" } else { "No files in this view" };
        v_flex()
            .border_1()
            .border_color(p.line)
            .rounded_lg()
            .overflow_hidden()
            .child(
                h_flex()
                    .px_3()
                    .py_2()
                    .gap_2()
                    .bg(p.panel)
                    .text_xs()
                    .text_color(p.muted)
                    .child(
                        table_cell(CHECK_W).child(
                            Checkbox::new("cmp-select-missing")
                                .checked(all_missing)
                                .disabled(f.busy || f.stale || c.missing_shown == 0)
                                .aria_label("Select visible missing files")
                                .on_click(cx.listener(|v, checked: &bool, _, cx| v.select_shown_missing(*checked, cx))),
                        ),
                    )
                    .child(table_cell(None).debug_selector(|| "cmp-h-path".into()).child("Name"))
                    .child(table_cell(SIDE_W).child("Left version"))
                    .child(table_cell(SIDE_W).child("Right version"))
                    .child(table_cell(STATUS_W).child("Difference"))
                    .child(table_cell(COPY_W).debug_selector(|| "cmp-h-copy".into()).child("Planned action")),
            )
            .child(if self.visible.is_empty() {
                h_flex().h(px(LIST_H)).justify_center().text_sm().text_color(p.muted).child(empty).into_any_element()
            } else {
                div().h(px(LIST_H)).child(list).into_any_element()
            })
    }

    fn plan_bar(&self, f: &Frame, p: Palette, cx: &mut Context<Self>) -> impl IntoElement {
        let preparing = self.planning.is_some();
        let reviewing = self.review.is_some();
        let Counts { to_left, to_right, hidden, .. } = self.counts;
        let count = to_left + to_right;
        let idle = !f.busy && !f.stale && !self.cancelled;
        let note = [(to_left, f.left.as_path()), (to_right, f.right.as_path())]
            .into_iter()
            .filter(|(count, _)| *count > 0)
            .map(|(count, path)| format!("{count} to {}", folder_label(path)))
            .chain(hidden_note(hidden))
            .collect::<Vec<_>>()
            .join(" · ");
        let summary = if let Some(plan) = &self.review {
            copy_count(plan.count)
        } else if preparing {
            "Preparing sync plan…".into()
        } else if !idle {
            "Sync plan".into()
        } else if count > 0 {
            format!("{} ready to review", copy_count(count))
        } else {
            "No files selected".into()
        };
        h_flex()
            .px_3()
            .py_2()
            .gap_2()
            .rounded_lg()
            .border_1()
            .border_color(p.line)
            .bg(p.success.opacity(0.06))
            .child(
                h_flex()
                    .flex_none()
                    .size(px(32.))
                    .justify_center()
                    .rounded_md()
                    .bg(p.success.opacity(0.10))
                    .child(icon("clipboard-check").small().text_color(p.success)),
            )
            .child(v_flex().min_w_0().flex_1().child(div().text_sm().truncate().font_weight(FontWeight::SEMIBOLD).child(summary)).when(
                !note.is_empty() && idle,
                |d| {
                    d.child(
                        div()
                            .id("cmp-plan-note")
                            .test_support()
                            .aria_label(note.clone())
                            .truncate()
                            .text_xs()
                            .text_color(p.muted)
                            .child(note),
                    )
                },
            ))
            .when(!reviewing && !preparing, |d| {
                d.child(
                    primary_button("cmp-preview")
                        .label("Review sync plan")
                        .disabled(!idle || count == 0)
                        .on_click(cx.listener(|v, _, _, cx| v.review_plan(cx))),
                )
            })
            .when(reviewing || preparing, |d| {
                d.child(Button::new("cmp-back").ghost().label("Back").on_click(cx.listener(|v, _, _, cx| {
                    v.planning = None;
                    v.review = None;
                    cx.notify();
                })))
            })
            .when(reviewing, |d| {
                d.child(
                    primary_button("cmp-apply")
                        .label("Apply sync")
                        .disabled(f.busy || f.stale || self.review.as_ref().is_none_or(|plan| plan.count == 0))
                        .on_click(cx.listener(|v, _, window, cx| v.apply_plan(window, cx))),
                )
            })
    }

    fn status_line(&self, f: &Frame, p: Palette, cx: &mut Context<Self>) -> impl IntoElement {
        let status = if f.syncing {
            "Syncing folders…"
        } else if self.cancelled {
            "Comparison stopped. Compare again to sync."
        } else {
            self.transfer_status.as_deref().unwrap_or("Existing files stay in place.")
        };
        h_flex()
            .justify_between()
            .gap_2()
            .child(
                div()
                    .id("cmp-sync-status")
                    .test_support()
                    .role(Role::Status)
                    .aria_label(status.to_owned())
                    .text_xs()
                    .text_color(p.muted)
                    .child(status.to_owned()),
            )
            .child(
                h_flex()
                    .gap_2()
                    .when(f.syncing || self.transfer_status.is_some(), |d| {
                        d.child(Button::new("cmp-activity").small().ghost().label("Activity").on_click(cx.listener(|v, _, window, cx| {
                            let _ = v.workspace.update(cx, |w, cx| {
                                w.queue_open = true;
                                cx.notify();
                            });
                            window.close_dialog(cx);
                        })))
                    })
                    .child(Button::new("cmp-close").small().ghost().label("Close").on_click(|_, window, cx| window.close_dialog(cx))),
            )
    }
}

impl Render for CompareView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = palette(cx);
        let (left, right) = self.paths(cx);
        let syncing = !self.queued.is_empty();
        let stale = self.roots.as_ref().is_none_or(|(l, r)| *l != left || *r != right);
        let f = Frame { busy: self.running || syncing, syncing, stale, left, right };
        v_flex()
            .gap_3()
            .child(if self.review.is_some() {
                self.render_plan(p, cx).into_any_element()
            } else if self.planning.is_some() {
                v_flex()
                    .h(px(LIST_H))
                    .justify_center()
                    .gap_2()
                    .text_sm()
                    .text_color(p.muted)
                    .child("Checking destination names…")
                    .child(CountingBar { id: "cmp-review-progress".into() })
                    .into_any_element()
            } else {
                self.render_comparison(&f, p, cx).into_any_element()
            })
            .child(self.plan_bar(&f, p, cx))
            .child(self.status_line(&f, p, cx))
    }
}
