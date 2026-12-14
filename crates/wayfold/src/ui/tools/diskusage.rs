//! Disk usage (P04), shown in the main area in place of the panes (TH-25): scan progress + Stop, the volume's
//! capacity meter, proportional tiles of the shown folder (squarified, clipped contour lines, labels), breadcrumb
//! drill-down and the sortable list of its items beside them, and a logical/allocated toggle. The scan runs on the
//! pools; its tree lives only in this view, which the workspace keeps while the browser shows. Right-click on a
//! row or tile: show it in the browser, or move it to the Trash; a click only drills down. "Find duplicates" swaps
//! the tiles for the duplicate finder of the shown folder (`duplicates`). Escape returns to the browser.

use crate::ui::browser::{glyph_item, icon, menu_icon};
use crate::ui::fileops::transfers::CountingBar;
use crate::ui::fileops::{Segment, segmented};
use crate::ui::remote::delete::AfterDelete;
use crate::ui::shell::theme::{Palette, SURFACE_RADIUS, palette};
use crate::ui::shell::workspace::{CancelGuard, Workspace};
use crate::ui::tools::duplicates::DuplicatesView;
use crate::ui::tools::table_cell;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::{ContextMenu, ContextMenuExt, PopupMenuItem};
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::cell::Cell;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use wayfold_core::fs::{format_size, mount_at};
use wayfold_core::ops::{self, ItemOutcome};
use wayfold_core::tools::diskusage::{self, UsageEvent, UsageNode, UsageReport, squarify};

/// Tile area before the first frame measured it.
const MAP_W: f32 = 860.;
const MAP_H: f32 = 400.;
/// Room between two tiles.
const TILE_GAP: f32 = 6.;
const ROW_H: f32 = 28.;
const SIZE_W: Option<f32> = Some(80.);
const ITEMS_W: Option<f32> = Some(56.);
const SIZE_MODES: [Segment<bool>; 2] = [("du-alloc", "On disk (allocated)", true), ("du-logical", "Logical size", false)];
/// Treemap tiles drawn per level; the rest is too small to see.
const MAX_TILES: usize = 300;
/// The prototype's category colours, by size rank. Theme-independent: tiles keep their colours and dark ink
/// in every theme, like a printed map.
const CATEGORY: [u32; 6] = [0xe99864, 0xb4a1ea, 0xeec675, 0x8cc8b0, 0xe8a3b0, 0x97bfea];
/// Folded "smaller files" summaries, and the meter's other folders.
const OTHER: u32 = 0xd4d0c8;
const TILE_INK: u32 = 0x24202e;
const DRIVE_TINT: u32 = 0xece6f7;
const DRIVE_INK: u32 = 0x61489b;

fn category(rank: usize) -> Hsla {
    rgb(CATEGORY[rank % CATEGORY.len()]).into()
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SortKey {
    Name,
    Logical,
    Allocated,
    Items,
}

pub struct DiskUsageView {
    pub(crate) root: PathBuf,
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
    focus: FocusHandle,
    /// Size of the tile area in the last frame; the tiles are laid out for it.
    map_size: Rc<Cell<(f32, f32)>>,
}

impl Focusable for DiskUsageView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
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
            focus: cx.focus_handle(),
            map_size: Rc::new(Cell::new((MAP_W, MAP_H))),
        }
    }

    /// Drops this scan and starts a new one of the same folder, for when the kept scan is out of date.
    fn scan_again(&mut self, cx: &mut Context<Self>) {
        let fresh = Self::new(self.root.clone(), self.workspace.clone(), cx);
        *self = Self { focus: self.focus.clone(), map_size: self.map_size.clone(), ..fresh };
        cx.notify();
    }

    /// Back to the browser; the scan stays for the next visit.
    fn browse_files(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.workspace.update(cx, |w, cx| w.show_browser(window, cx)).ok();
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

    /// Returns to the browser and shows the item in the active pane (a file selected in its folder).
    pub(crate) fn reveal_path(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        self.workspace
            .update(cx, |w, cx| {
                if !w.reveal(path.clone(), cx) {
                    w.notify_status(format!("Not found: {}", path.display()), cx);
                }
                w.show_browser(window, cx);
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

    /// Proportional tiles of the shown folder's items, laid out for the area the last frame measured. A click
    /// only drills into a folder; deleting is only in the right-click menu.
    fn render_tiles(&self, node: &UsageNode, cx: &mut Context<Self>) -> impl IntoElement {
        let mut order: Vec<usize> = (0..node.children.len()).collect();
        order.sort_by_key(|&i| std::cmp::Reverse(self.size(&node.children[i])));
        order.truncate(MAX_TILES);
        let sizes: Vec<u64> = order.iter().map(|&i| self.size(&node.children[i])).collect();
        let (map_w, map_h) = self.map_size.get();
        let rects = squarify(&sizes, map_w, map_h);
        let ink: Hsla = rgb(TILE_INK).into();
        let tiles = order.iter().zip(rects).enumerate().filter(|(_, (_, r))| r.2 >= 2. * TILE_GAP && r.3 >= 2. * TILE_GAP).map(
            |(rank, (&ix, (x, y, w, h)))| {
                let c = &node.children[ix];
                let (w, h) = (w - TILE_GAP, h - TILE_GAP);
                let fill = if c.folded { rgb(OTHER).into() } else { category(rank) };
                let (name, size) = (c.name.to_string_lossy().into_owned(), format_size(self.size(c)));
                // Contour lines anchored in the lower right corner, clipped by the tile (the prototype's `.lines`).
                let lines = w.max(h) * 0.9;
                let tile = div()
                    .id(("tile", ix))
                    .debug_selector(move || format!("du-tile-{ix}"))
                    .absolute()
                    .left(px(x))
                    .top(px(y))
                    .w(px(w))
                    .h(px(h))
                    .rounded(px((w.min(h) / 4.).min(15.)))
                    .bg(fill)
                    .overflow_hidden()
                    .text_color(ink)
                    // The border is always there, so the hover only colours it and the label stays put.
                    .border_2()
                    .border_color(transparent_black())
                    .hover(|s| s.border_color(ink.opacity(0.5)))
                    .when(c.is_dir, |d| d.cursor_pointer())
                    .child(
                        svg()
                            .path(if rank % 2 == 0 { "illustrations/contours-a.svg" } else { "illustrations/contours-b.svg" })
                            .absolute()
                            .right_0()
                            .bottom_0()
                            .size(px(lines))
                            .text_color(ink.opacity(0.22)),
                    )
                    .when(w > 90. && h > 48., |d| {
                        d.child(
                            v_flex()
                                .p_3()
                                .gap_0p5()
                                .child(div().font_weight(FontWeight::BOLD).truncate().child(name.clone()))
                                .child(div().text_sm().child(size.clone())),
                        )
                    })
                    .when(w > 60. && h > 18. && !(w > 90. && h > 48.), |d| {
                        d.child(div().px_2().py_0p5().text_xs().truncate().child(format!("{name} · {size}")))
                    })
                    .on_click(cx.listener(move |v, _, _, cx| v.open_child(ix, cx)));
                item_menu(tile, ix, c.folded, cx.entity().downgrade())
            },
        );
        let (measured, view) = (self.map_size.clone(), cx.entity_id());
        div()
            .flex_1()
            .min_h(px(200.))
            .on_children_prepainted(move |bounds, _, cx| {
                let Some(b) = bounds.first() else { return };
                let size = (b.size.width.to_f64() as f32 + TILE_GAP, b.size.height.to_f64() as f32 + TILE_GAP);
                let old = measured.get();
                if (old.0 - size.0).abs() > 0.5 || (old.1 - size.1).abs() > 0.5 {
                    measured.set(size);
                    // Deferred: a notify while the frame is drawn does not schedule another frame.
                    cx.defer(move |cx| cx.notify(view));
                }
            })
            .child(div().id("du-tiles").relative().size_full().children(tiles))
    }

    /// The scan root's capacity: its items in the category colours on the volume's size (free space stays empty).
    /// Inside a folder, only that folder's part keeps its colour.
    fn render_meter(&self, root: &UsageNode, capacity: Option<u64>, p: Palette) -> impl IntoElement {
        let mut order: Vec<&UsageNode> = root.children.iter().collect();
        order.sort_by_key(|c| std::cmp::Reverse(self.size(c)));
        let total = capacity.unwrap_or(0).max(self.size(root)).max(1) as f32;
        let shown = self.drill.first().map(|&i| &root.children[i]);
        let rest: u64 = order.iter().skip(CATEGORY.len()).map(|c| self.size(c)).sum();
        let segments = order.iter().take(CATEGORY.len()).enumerate().map(|(rank, c)| {
            let on = shown.is_none_or(|s| std::ptr::eq(s, *c));
            (self.size(c), if on { category(rank) } else { rgb(OTHER).into() })
        });
        h_flex()
            .debug_selector(|| "du-meter".into())
            .gap(px(3.))
            .h(px(11.))
            .flex_none()
            .rounded(px(10.))
            .overflow_hidden()
            .bg(p.line)
            .children(
                segments
                    .chain((rest > 0).then(|| (rest, rgb(OTHER).into())))
                    .filter(|(size, _)| *size > 0)
                    .map(|(size, color): (u64, Hsla)| div().h_full().w(relative(size as f32 / total)).bg(color)),
            )
    }

    /// "12 GB in Video of 1 TB on Studio SSD" and the volume's free space, from the cached mount table.
    fn render_capacity(&self, node: &UsageNode, p: Palette) -> (impl IntoElement, Option<u64>) {
        let mount = mount_at(&self.root);
        let total = mount.as_ref().and_then(|m| m.total);
        let shown = self.shown_path();
        let name = shown.file_name().map_or_else(|| shown.display().to_string(), |n| n.to_string_lossy().into_owned());
        let line = h_flex()
            .gap_1()
            .text_sm()
            .font_weight(FontWeight::SEMIBOLD)
            .child(format!("{} in {name}", format_size(self.size(node))))
            .when_some(mount.as_ref().zip(total), |d, (m, total)| {
                d.child(div().font_weight(FontWeight::NORMAL).text_color(p.muted).child(format!(
                    "of {} on {}",
                    format_size(total),
                    m.name()
                )))
            })
            .child(div().flex_1())
            .when_some(mount.as_ref().and_then(|m| m.free), |d, free| d.child(format!("{} free", format_size(free))));
        (line, total)
    }

    /// The drive mark and the path from the scan root to the shown folder; every crumb but the last goes back up.
    fn render_title(&self, p: Palette, cx: &mut Context<Self>) -> impl IntoElement {
        let mut crumbs =
            vec![self.root.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| self.root.display().to_string())];
        if let Some(report) = &self.report {
            let mut n = &report.root;
            for &i in &self.drill {
                n = &n.children[i];
                crumbs.push(n.name.to_string_lossy().into_owned());
            }
        }
        let last = crumbs.len() - 1;
        h_flex()
            .gap_3()
            .min_w_0()
            .child(
                div()
                    .flex_none()
                    .size(px(46.))
                    .rounded(px(14.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .bg(rgb(DRIVE_TINT))
                    .text_color(rgb(DRIVE_INK))
                    .child(icon("hard-drive")),
            )
            // The crumbs are mouse targets; this button is the keyboard's way back up.
            .when(!self.drill.is_empty(), |d| {
                d.child(
                    Button::new("du-up")
                        .ghost()
                        .small()
                        .icon(icon("arrow-up"))
                        .accessibility_label("Up one level")
                        .tooltip("Up one level")
                        .on_click(cx.listener(|v, _, _, cx| {
                            v.drill.pop();
                            cx.notify();
                        })),
                )
            })
            .child(h_flex().gap_1().min_w_0().text_size(rems(1.6)).font_weight(FontWeight::BOLD).children(
                crumbs.into_iter().enumerate().map(|(depth, name)| {
                    h_flex().gap_1().min_w_0().when(depth > 0, |d| d.child(icon("chevron-right").small().text_color(p.muted))).child(
                        div()
                            .id(("crumb", depth))
                            .min_w_0()
                            .truncate()
                            .when(depth < last, |d| {
                                d.text_size(rems(1.15)).text_color(p.muted).cursor_pointer().hover(|s| s.text_color(p.accent)).on_click(
                                    cx.listener(move |v, _, _, cx| {
                                        v.drill.truncate(depth);
                                        cx.notify();
                                    }),
                                )
                            })
                            .child(name),
                    )
                }),
            ))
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
                            .px_2()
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
            .flex_1()
            .min_h_0()
            .child(
                h_flex()
                    .px_2()
                    .py_1()
                    .gap_2()
                    .border_b_1()
                    .border_color(p.line)
                    .text_xs()
                    .text_color(p.muted)
                    .child(header("du-h-name", "Name", SortKey::Name, None, cx))
                    .child(header("du-h-log", "Logical", SortKey::Logical, SIZE_W, cx))
                    .child(header("du-h-alloc", "On disk", SortKey::Allocated, SIZE_W, cx))
                    .child(header("du-h-items", "Items", SortKey::Items, ITEMS_W, cx)),
            )
            .child(div().flex_1().min_h_0().child(list))
    }

    /// The finished scan: capacity, meter, then the tiles with the list of the shown folder's items beside them.
    fn render_breakdown(&self, node: &UsageNode, p: Palette, cx: &mut Context<Self>) -> impl IntoElement {
        let root = &self.report.as_ref().expect("a finished scan has a report").root;
        let (capacity, total) = self.render_capacity(node, p);
        let heading = |text: &'static str, small: String| {
            h_flex()
                .gap_1()
                .items_baseline()
                .mb_2()
                .child(div().text_size(rems(1.15)).font_weight(FontWeight::BOLD).child(text))
                .child(div().text_xs().text_color(p.muted).child(small))
        };
        let tiles_heading = if node.children.iter().any(|c| c.is_dir) { "Folders" } else { "Files" };
        let summary = format!("{} logical · {} on disk · {} items", format_size(node.logical), format_size(node.allocated), node.items);
        v_flex()
            .flex_1()
            .min_h_0()
            .gap_2()
            .child(capacity)
            .child(self.render_meter(root, total, p))
            .child(div().text_xs().text_color(p.muted).child(summary))
            .child(
                h_flex()
                    .flex_1()
                    .min_h_0()
                    .mt_4()
                    .gap_6()
                    .items_stretch()
                    .child(
                        v_flex()
                            .flex_grow(1.75)
                            .flex_basis(px(0.))
                            .min_w_0()
                            .child(heading(tiles_heading, "by size".into()))
                            .child(self.render_tiles(node, cx)),
                    )
                    .child(
                        v_flex()
                            .flex_grow(1.)
                            .flex_basis(px(0.))
                            .min_w(px(270.))
                            .child(heading("Largest items", node.children.len().to_string()))
                            .child(self.render_list(p, cx)),
                    ),
            )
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
        let finished = !self.running && self.node().is_some();
        let body = match (self.running, self.node(), self.dups.clone()) {
            (false, Some(_), Some(dups)) => {
                div().id("du-dups").flex_1().min_h_0().overflow_y_scroll().child(self.render_dups(dups, p, cx)).into_any_element()
            }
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
            (false, Some(node), None) => self.render_breakdown(node, p, cx).into_any_element(),
            (false, None, _) => div().child("No data").into_any_element(),
        };
        let report = self.report.as_ref();
        let cancelled = report.is_some_and(|r| r.cancelled);
        let errors: Vec<String> =
            report.map(|r| r.errors.iter().take(5).map(|(path, e)| format!("{}: {e}", path.display())).collect()).unwrap_or_default();
        let error_count = report.map_or(0, |r| r.error_count);
        let action =
            |id: &'static str, ico: &'static str, label: &'static str| Button::new(id).small().outline().icon(icon(ico)).label(label);
        v_flex()
            .id("disk-usage")
            .debug_selector(|| "disk-usage".into())
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|v, e: &KeyDownEvent, window, cx| {
                // The view has no text fields; menus and dialogs on top handle their own Escape first.
                if e.keystroke.key == "escape" && !e.keystroke.modifiers.modified() {
                    cx.stop_propagation();
                    v.browse_files(window, cx);
                }
            }))
            .size_full()
            .overflow_hidden()
            .rounded(px(SURFACE_RADIUS))
            .border_1()
            .border_color(p.line)
            .bg(p.paper)
            .shadow_sm()
            .px_8()
            .pt_6()
            .pb_4()
            .gap_3()
            .child(
                h_flex()
                    .gap_2()
                    .child(div().flex_1().min_w_0().child(self.render_title(p, cx)))
                    .when(self.running, |d| {
                        d.child(action("du-cancel", "square", "Stop").on_click(cx.listener(|v, _, _, cx| {
                            v.scan.0.0.cancel();
                            cx.notify();
                        })))
                    })
                    .when(!self.running, |d| {
                        d.child(
                            action("du-rescan", "rotate-cw", "Scan again")
                                .tooltip("Scan this folder again for current sizes")
                                .on_click(cx.listener(|v, _, _, cx| v.scan_again(cx))),
                        )
                    })
                    .when(finished && self.dups.is_none(), |d| {
                        d.child(
                            action("du-find-dups", "files", "Find duplicates")
                                .tooltip("Find files with the same content in this folder")
                                .on_click(cx.listener(|v, _, _, cx| v.find_duplicates(cx))),
                        )
                        .child(
                            Button::new("du-reveal")
                                .small()
                                .primary()
                                .icon(icon("folder-open"))
                                .label("Show in browser")
                                .on_click(cx.listener(|v, _, window, cx| v.reveal_path(v.shown_path(), window, cx))),
                        )
                    }),
            )
            .child(
                h_flex()
                    .gap_2()
                    .items_center()
                    .child(size_mode)
                    .child(div().flex_1().min_w_0().text_xs().text_color(p.muted).child(caption)),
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
    }
}

/// Right-click menu of a row or tile. Folded "smaller files" summaries have no path, so no items.
fn item_menu<E: ContextMenuExt + 'static>(el: E, ix: usize, folded: bool, view: WeakEntity<DiskUsageView>) -> ContextMenu<E> {
    el.context_menu(move |menu, _, cx| {
        if folded {
            return menu;
        }
        let danger = palette(cx).danger;
        let (reveal, trash) = (view.clone(), view.clone());
        menu.item(glyph_item("Show in Browser", "folder-search").on_click(move |_, window, cx| {
            reveal.update(cx, |v, cx| v.reveal_child(ix, window, cx)).ok();
        }))
        .separator()
        .item(PopupMenuItem::new("Move to Trash").icon(menu_icon(icon("trash").text_color(danger))).on_click(
            move |_, window, cx| {
                trash.update(cx, |v, cx| v.trash_child(ix, window, cx)).ok();
            },
        ))
    })
}
