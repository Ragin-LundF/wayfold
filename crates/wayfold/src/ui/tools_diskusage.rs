//! Disk usage dialog (P04): scan progress + Cancel, squarified treemap of the current node
//! (plain absolutely positioned divs), breadcrumb drill-down, sortable list of children and
//! a logical/allocated toggle. The scan runs on the pools; its tree lives only in this view.
//! Right-click on a row or tile: show it in the browser, or move it to the Trash. "Find Duplicates"
//! swaps the treemap for the duplicate finder of the shown folder (`tools_duplicates`).

use crate::ui::browser::icon;
use crate::ui::fileops::{Segment, footer, segmented};
use crate::ui::remote_delete::AfterDelete;
use crate::ui::theme::{Palette, palette};
use crate::ui::tools::table_cell;
use crate::ui::tools_duplicates::DuplicatesView;
use crate::ui::transfers::CountingBar;
use crate::ui::workspace::{CancelGuard, Workspace};
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::Button;
use gpui_kit::component::menu::{ContextMenu, ContextMenuExt, PopupMenuItem};
use gpui_kit::component::{WindowExt as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use wayfold_core::diskusage::{self, UsageEvent, UsageNode, UsageReport, squarify};
use wayfold_core::fs::format_size;
use wayfold_core::ops::{self, ItemOutcome};

const MAP_W: f32 = 860.;
const MAP_H: f32 = 260.;
const ROW_H: f32 = 28.;
const SIZE_W: Option<f32> = Some(110.);
const ITEMS_W: Option<f32> = Some(90.);
const SIZE_MODES: [Segment<bool>; 2] = [("du-alloc", "On disk (allocated)", true), ("du-logical", "Logical size", false)];
/// Treemap tiles drawn per level; the rest is too small to see.
const MAX_TILES: usize = 300;

#[derive(Clone, Copy, PartialEq, Eq)]
enum SortKey {
    Name,
    Logical,
    Allocated,
    Items,
}

pub struct DiskUsageView {
    root: PathBuf,
    /// Shared with the duplicate finder's worker while it collects its candidates.
    report: Option<Arc<UsageReport>>,
    progress: (u64, u64),
    /// Child indices from the root to the shown node.
    drill: Vec<usize>,
    pub(crate) allocated: bool,
    sort: SortKey,
    scan: (CancelGuard, Task<()>),
    pub(crate) running: bool,
    workspace: WeakEntity<Workspace>,
    /// Last failed Move to Trash, shown until the next one.
    pub(crate) trash_error: Option<String>,
    /// The duplicate finder, while it replaces the treemap and list.
    pub(crate) dups: Option<Entity<DuplicatesView>>,
}

impl DiskUsageView {
    pub fn new(root: PathBuf, workspace: WeakEntity<Workspace>, cx: &mut Context<Self>) -> Self {
        let handle = diskusage::start_scan(root.clone());
        let events = handle.events.clone();
        let task = cx.spawn(async move |this, cx| {
            while let Ok(ev) = events.recv().await {
                // Only the newest progress matters; a Done ends the stream.
                let mut last = ev;
                while let Ok(e) = events.try_recv() {
                    last = e;
                }
                let alive = this.update(cx, |v, cx| {
                    match last {
                        UsageEvent::Progress { items, allocated } => v.progress = (items, allocated),
                        UsageEvent::Done(report) => {
                            v.report = Some(Arc::from(report));
                            v.running = false;
                        }
                    }
                    cx.notify();
                });
                if alive.is_err() {
                    return;
                }
            }
        });
        Self {
            root,
            report: None,
            progress: (0, 0),
            drill: Vec::new(),
            allocated: true,
            sort: SortKey::Allocated,
            scan: (CancelGuard(handle.cancel), task),
            running: true,
            workspace,
            trash_error: None,
            dups: None,
        }
    }

    fn node(&self) -> Option<&UsageNode> {
        let mut n = &self.report.as_ref()?.root;
        for &i in &self.drill {
            n = n.children.get(i)?;
        }
        Some(n)
    }

    fn size(&self, n: &UsageNode) -> u64 {
        if self.allocated { n.allocated } else { n.logical }
    }

    /// Child indices of the shown node in list order.
    fn sorted_children(&self) -> Vec<usize> {
        let Some(n) = self.node() else { return vec![] };
        let mut ix: Vec<usize> = (0..n.children.len()).collect();
        let c = &n.children;
        match self.sort {
            SortKey::Name => ix.sort_by(|&a, &b| c[a].name.cmp(&c[b].name)),
            SortKey::Logical => ix.sort_by(|&a, &b| c[b].logical.cmp(&c[a].logical)),
            SortKey::Allocated => ix.sort_by(|&a, &b| c[b].allocated.cmp(&c[a].allocated)),
            SortKey::Items => ix.sort_by(|&a, &b| c[b].items.cmp(&c[a].items)),
        }
        ix
    }

    fn open_child(&mut self, ix: usize, cx: &mut Context<Self>) {
        if self.node().and_then(|n| n.children.get(ix)).is_some_and(|c| c.is_dir && !c.children.is_empty()) {
            self.drill.push(ix);
            cx.notify();
        }
    }

    /// Full path of a child of the shown node; `None` for a folded "smaller files" summary.
    fn child_path(&self, ix: usize) -> Option<PathBuf> {
        let mut n = &self.report.as_ref()?.root;
        let mut path = self.root.clone();
        for &i in self.drill.iter().chain([&ix]) {
            n = n.children.get(i)?;
            path.push(&n.name);
        }
        (!n.folded).then_some(path)
    }

    fn reveal_child(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(path) = self.child_path(ix) {
            self.reveal_path(path, window, cx);
        }
    }

    /// Closes the dialog and shows the item in the browser (a file selected in its folder).
    pub(crate) fn reveal_path(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        window.close_dialog(cx);
        self.workspace
            .update(cx, |w, cx| {
                if !w.reveal(path.clone(), cx) {
                    w.notify_status(format!("Not found: {}", path.display()), cx);
                }
                w.focus_browser(window, cx);
            })
            .ok();
    }

    /// Moves the item to the Trash (undoable in the browser) and takes it out of the tree, so the
    /// totals above it shrink without a new scan. A volume without a Trash asks to delete it instead.
    fn trash_child(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(path) = self.child_path(ix) else { return };
        let target = path.clone();
        let Ok(job) = self.workspace.update(cx, |w, _| w.pool_for(&path).run(move || ops::trash(&[target]))) else { return };
        let workspace = self.workspace.clone();
        cx.spawn_in(window, async move |this, cx| {
            let (results, undo) = job.await.unwrap_or_else(|| (vec![], None));
            let no_trash = matches!(results.first().map(|r| &r.outcome), Some(ItemOutcome::Failed(e)) if e == ops::NO_TRASH);
            let error = match results.first().map(|r| &r.outcome) {
                Some(ItemOutcome::Done(_)) => None,
                _ if no_trash => None,
                Some(ItemOutcome::Failed(e) | ItemOutcome::Skipped(e)) => Some(format!("{}: {e}", path.display())),
                None => Some(format!("{}: the operation failed unexpectedly", path.display())),
            };
            this.update_in(cx, |v, window, cx| {
                if !no_trash && error.is_none() {
                    v.remove_path(&path);
                }
                v.trash_error = error;
                cx.notify();
                if no_trash {
                    let view = cx.entity().downgrade();
                    let after: AfterDelete = Box::new(move |gone, _, cx| {
                        view.update(cx, |v, cx| {
                            gone.iter().for_each(|p| v.remove_path(p));
                            cx.notify();
                        })
                        .ok();
                    });
                    let dir = path.parent().unwrap_or(&path).to_path_buf();
                    v.workspace.update(cx, |w, cx| w.confirm_remote_delete(vec![path.clone()], dir, Some(after), window, cx)).ok();
                }
            })
            .ok();
            workspace
                .update(cx, |w, cx| {
                    w.note_own_results(&results, undo.as_ref());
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

    /// Removes the node at `path` and subtracts its sizes from every ancestor. Walks by name, not
    /// index, because another trash may have shifted the indices since this one started.
    pub(crate) fn remove_path(&mut self, path: &Path) {
        let Some(report) = self.report.as_mut().map(Arc::make_mut) else { return };
        let Ok(rel) = path.strip_prefix(&self.root) else { return };
        let names: Vec<&OsStr> = rel.iter().collect();
        let Some((last, parents)) = names.split_last() else { return };
        // Index path first (read-only), then subtract along it.
        let mut ixs = Vec::with_capacity(names.len());
        let mut n = &report.root;
        for name in &names {
            let Some(i) = n.children.iter().position(|c| c.name == *name) else { return };
            ixs.push(i);
            n = &n.children[i];
        }
        debug_assert_eq!(n.name, **last);
        let (logical, allocated, items) = (n.logical, n.allocated, n.items);
        let mut n = &mut report.root;
        for &i in &ixs[..parents.len()] {
            n.logical -= logical;
            n.allocated -= allocated;
            n.items -= items;
            n = &mut n.children[i];
        }
        n.logical -= logical;
        n.allocated -= allocated;
        n.items -= items;
        let (depth, removed) = (parents.len(), ixs[parents.len()]);
        n.children.remove(removed);
        // Keep the shown folder: shift past the removed sibling, or go up if it was removed.
        if self.drill.len() > depth && self.drill[..depth] == ixs[..depth] {
            match self.drill[depth].cmp(&removed) {
                std::cmp::Ordering::Equal => self.drill.truncate(depth),
                std::cmp::Ordering::Greater => self.drill[depth] -= 1,
                std::cmp::Ordering::Less => {}
            }
        }
    }

    /// Path of the shown node.
    fn shown_path(&self) -> PathBuf {
        let mut path = self.root.clone();
        let Some(report) = &self.report else { return path };
        let mut n = &report.root;
        for &i in &self.drill {
            n = &n.children[i];
            path.push(&n.name);
        }
        path
    }

    /// The scan tree, for a worker, and `path` relative to its root.
    pub(crate) fn shared_tree(&self, path: &Path) -> Option<(Arc<UsageReport>, PathBuf)> {
        Some((self.report.clone()?, path.strip_prefix(&self.root).ok()?.to_path_buf()))
    }

    /// Opens the duplicate finder on the shown folder and starts its search with the default minimum size.
    fn find_duplicates(&mut self, cx: &mut Context<Self>) {
        let root = self.shown_path();
        let Some(tree) = self.shared_tree(&root) else { return };
        let (disk_usage, workspace) = (cx.entity().downgrade(), self.workspace.clone());
        self.dups = Some(cx.new(|cx| DuplicatesView::new(root, tree, disk_usage, workspace, cx)));
        cx.notify();
    }

    fn render_dups(&self, dups: Entity<DuplicatesView>, p: Palette, cx: &mut Context<Self>) -> impl IntoElement {
        let folder = self.shown_path().file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        v_flex()
            .gap_2()
            .child(
                h_flex()
                    .gap_2()
                    .items_center()
                    .child(Button::new("dups-back").xsmall().icon(icon("arrow-left")).label("Disk Usage").on_click(cx.listener(
                        |v, _, _, cx| {
                            v.dups = None;
                            cx.notify();
                        },
                    )))
                    .child(div().text_sm().font_weight(FontWeight::SEMIBOLD).text_color(p.text).child(format!("Duplicates in {folder}"))),
            )
            .child(dups)
    }

    #[cfg(test)]
    pub(crate) fn child_index(&self, name: &str) -> Option<usize> {
        self.node()?.children.iter().position(|c| c.name == name)
    }

    /// (logical, allocated, items) of the shown node.
    #[cfg(test)]
    pub(crate) fn totals(&self) -> (u64, u64, u64) {
        self.node().map_or((0, 0, 0), |n| (n.logical, n.allocated, n.items))
    }

    fn render_treemap(&self, node: &UsageNode, p: Palette, cx: &mut Context<Self>) -> impl IntoElement {
        let mut order: Vec<usize> = (0..node.children.len()).collect();
        order.sort_by_key(|&i| std::cmp::Reverse(self.size(&node.children[i])));
        order.truncate(MAX_TILES);
        let sizes: Vec<u64> = order.iter().map(|&i| self.size(&node.children[i])).collect();
        let rects = squarify(&sizes, MAP_W, MAP_H);
        div().relative().w(px(MAP_W)).h(px(MAP_H)).bg(p.panel).rounded_md().overflow_hidden().children(
            order.iter().zip(rects).enumerate().filter(|(_, (_, r))| r.2 >= 2. && r.3 >= 2.).map(|(rank, (&ix, (x, y, w, h)))| {
                let c = &node.children[ix];
                // Palette-derived tile colors: folders in accent hues, files in muted ones.
                let base = if c.is_dir { p.accent } else { p.muted };
                let tint = Hsla { h: (base.h + rank as f32 * 0.045) % 1.0, ..base }.opacity(0.35);
                let label = format!("{} · {}", c.name.to_string_lossy(), format_size(self.size(c)));
                let tile = div()
                    .id(("tile", ix))
                    .absolute()
                    .left(px(x))
                    .top(px(y))
                    .w(px(w))
                    .h(px(h))
                    .bg(tint)
                    .border_1()
                    .border_color(p.canvas)
                    .overflow_hidden()
                    .text_xs()
                    .text_color(p.text)
                    .when(c.is_dir, |d| d.cursor_pointer().hover(|s| s.bg(p.hover)))
                    .when(w > 70. && h > 18., |d| d.child(div().px_1().truncate().child(label)))
                    .on_click(cx.listener(move |v, _, _, cx| v.open_child(ix, cx)));
                item_menu(tile, ix, c.folded, cx.entity().downgrade())
            }),
        )
    }

    fn render_breadcrumb(&self, p: Palette, cx: &mut Context<Self>) -> impl IntoElement {
        let mut crumbs =
            vec![self.root.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| self.root.display().to_string())];
        if let Some(report) = &self.report {
            let mut n = &report.root;
            for &i in &self.drill {
                n = &n.children[i];
                crumbs.push(n.name.to_string_lossy().into_owned());
            }
        }
        h_flex()
            .gap_1()
            .text_sm()
            .child(Button::new("du-up").xsmall().icon(icon("arrow-up")).tooltip("Up one level").on_click(cx.listener(|v, _, _, cx| {
                v.drill.pop();
                cx.notify();
            })))
            .children(crumbs.into_iter().enumerate().map(|(depth, name)| {
                h_flex().gap_1().when(depth > 0, |d| d.child(div().text_color(p.muted).child("/"))).child(
                    div().id(("crumb", depth)).cursor_pointer().hover(|s| s.text_color(p.accent)).child(name).on_click(cx.listener(
                        move |v, _, _, cx| {
                            v.drill.truncate(depth);
                            cx.notify();
                        },
                    )),
                )
            }))
    }

    fn render_list(&self, p: Palette, cx: &mut Context<Self>) -> impl IntoElement {
        let header = |id: &'static str, label: &'static str, key: SortKey, width: Option<f32>, cx: &mut Context<Self>| {
            table_cell(width)
                .id(id)
                .debug_selector(|| id.into())
                .cursor_pointer()
                .when(self.sort == key, |d| d.text_color(p.accent))
                .child(label)
                .on_click(cx.listener(move |v, _, _, cx| {
                    v.sort = key;
                    cx.notify();
                }))
        };
        let order = self.sorted_children();
        let count = order.len();
        let list = uniform_list(
            "du-rows",
            count,
            cx.processor(move |v: &mut DiskUsageView, range: std::ops::Range<usize>, _, cx| {
                let p = palette(cx);
                let Some(node) = v.node() else { return vec![] };
                range
                    .filter_map(|i| order.get(i).copied())
                    .map(|ix| {
                        let c = &node.children[ix];
                        let name = c.name.to_string_lossy().into_owned();
                        let row = h_flex()
                            .id(("du-row", ix))
                            .w_full()
                            .h(px(ROW_H))
                            .px_3()
                            .gap_2()
                            .text_sm()
                            .border_b_1()
                            .border_color(p.line.opacity(0.5))
                            .when(c.is_dir, |d| d.cursor_pointer().hover(|s| s.bg(p.hover)))
                            .child(
                                table_cell(None)
                                    .flex()
                                    .gap_2()
                                    .items_center()
                                    .debug_selector(move || format!("du-name-{ix}"))
                                    .child(icon(if c.is_dir { "folder" } else { "file" }).small())
                                    .child(div().min_w_0().truncate().child(name)),
                            )
                            .child(table_cell(SIZE_W).child(format_size(c.logical)))
                            .child(table_cell(SIZE_W).child(format_size(c.allocated)))
                            .child(
                                table_cell(ITEMS_W)
                                    .debug_selector(move || format!("du-items-{ix}"))
                                    .text_color(p.muted)
                                    .child(c.items.to_string()),
                            )
                            .on_click(cx.listener(move |v, _, _, cx| v.open_child(ix, cx)));
                        item_menu(row, ix, c.folded, cx.entity().downgrade()).into_any_element()
                    })
                    .collect()
            }),
        )
        .h_full();
        v_flex()
            .border_1()
            .border_color(p.line)
            .rounded_md()
            .child(
                h_flex()
                    .px_3()
                    .py_1()
                    .gap_2()
                    .bg(p.panel)
                    .text_xs()
                    .text_color(p.muted)
                    .child(header("du-h-name", "Name", SortKey::Name, None, cx))
                    .child(header("du-h-log", "Logical", SortKey::Logical, SIZE_W, cx))
                    .child(header("du-h-alloc", "On disk", SortKey::Allocated, SIZE_W, cx))
                    .child(header("du-h-items", "Items", SortKey::Items, ITEMS_W, cx)),
            )
            .child(div().h(px(220.)).child(list))
    }
}

impl Render for DiskUsageView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = palette(cx);
        let size_mode = segmented(
            "du-size-mode",
            &SIZE_MODES,
            self.allocated,
            |_| false,
            cx.listener(|v, on: &bool, _, cx| {
                v.allocated = *on;
                cx.notify();
            }),
        );
        let caption = match self.allocated {
            true => "Space the items really use on the volume (whole blocks, after compression).",
            false => "Sum of the file sizes as apps report them.",
        };
        let body = match (self.running, self.node(), self.dups.clone()) {
            (false, Some(_), Some(dups)) => self.render_dups(dups, p, cx).into_any_element(),
            (true, _, _) => v_flex()
                .gap_2()
                .child(div().text_sm().child(format!(
                    "Scanning {} … {} items, {} on disk",
                    self.root.display(),
                    self.progress.0,
                    format_size(self.progress.1)
                )))
                .child(CountingBar { id: "du-progress".into() })
                .into_any_element(),
            (false, Some(node), None) => v_flex()
                .gap_2()
                .child(
                    h_flex().gap_2().items_center().child(div().flex_1().min_w_0().child(self.render_breadcrumb(p, cx))).child(
                        Button::new("du-find-dups")
                            .small()
                            .icon(icon("files"))
                            .label("Find Duplicates")
                            .tooltip("Find files with the same content in this folder")
                            .on_click(cx.listener(|v, _, _, cx| v.find_duplicates(cx))),
                    ),
                )
                .child(div().text_sm().text_color(p.muted).child(format!(
                    "{} logical · {} on disk · {} items",
                    format_size(node.logical),
                    format_size(node.allocated),
                    node.items
                )))
                .child(self.render_treemap(node, p, cx))
                .child(self.render_list(p, cx))
                .into_any_element(),
            (false, None, _) => div().child("No data").into_any_element(),
        };
        let report = self.report.as_ref();
        let cancelled = report.is_some_and(|r| r.cancelled);
        let errors: Vec<String> =
            report.map(|r| r.errors.iter().take(5).map(|(path, e)| format!("{}: {e}", path.display())).collect()).unwrap_or_default();
        let error_count = report.map_or(0, |r| r.error_count);
        v_flex()
            .gap_2()
            .child(
                h_flex()
                    .gap_2()
                    .items_center()
                    .child(size_mode)
                    .child(div().flex_1().min_w_0().text_xs().text_color(p.muted).child(caption))
                    .when(self.running, |d| {
                        d.child(Button::new("du-cancel").label("Stop").on_click(cx.listener(|v, _, _, cx| {
                            v.scan.0.0.cancel();
                            cx.notify();
                        })))
                    }),
            )
            .child(body)
            .when(cancelled, |d| d.child(div().text_sm().text_color(p.warning).child("⚠ Scan stopped: totals are incomplete")))
            .when_some(self.trash_error.clone(), |d, e| {
                d.child(div().text_sm().text_color(p.warning).child(format!("⚠ Could not move to Trash: {e}")))
            })
            .when(error_count > 0, |d| {
                d.child(
                    v_flex()
                        .text_sm()
                        .text_color(p.warning)
                        .child(format!("⚠ {error_count} item(s) could not be read and are not counted"))
                        .children(errors.into_iter().map(|e| div().text_xs().text_color(p.muted).truncate().child(e))),
                )
            })
            .child(
                div()
                    .text_xs()
                    .text_color(p.muted)
                    .child("Hard links count once; symbolic links are not followed; other volumes are skipped."),
            )
            .child(footer(cx).child(Button::new("du-close").label("Close").on_click(|_, window, cx| window.close_dialog(cx))))
    }
}

/// Right-click menu of a row or tile. Folded "smaller files" summaries have no path, so no items.
fn item_menu<E: ContextMenuExt + 'static>(el: E, ix: usize, folded: bool, view: WeakEntity<DiskUsageView>) -> ContextMenu<E> {
    el.context_menu(move |menu, _, _| {
        if folded {
            return menu;
        }
        let (reveal, trash) = (view.clone(), view.clone());
        menu.item(PopupMenuItem::new("Show in Browser").on_click(move |_, window, cx| {
            reveal.update(cx, |v, cx| v.reveal_child(ix, window, cx)).ok();
        }))
        .separator()
        .item(PopupMenuItem::new("Move to Trash").on_click(move |_, window, cx| {
            trash.update(cx, |v, cx| v.trash_child(ix, window, cx)).ok();
        }))
    })
}
