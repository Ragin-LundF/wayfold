//! FW-17: the shelf at the bottom of the sidebar. Files from any folder are collected by reference
//! ("Add to Shelf", drag in), then copied or moved into the current folder through the transfer
//! queue. One app-wide [`ShelfStore`], so every window shows the same shelf.

use crate::app::actions::{ClearShelf, CopyShelfHere, MoveShelfHere, SHELF, Undo};
use crate::app::state::display_name;
use crate::ui::browser::{DraggedEntries, icon};
use crate::ui::fileops::{contains_dest, folder_label};
use crate::ui::shell::chrome::sidebar_item;
use crate::ui::shell::theme::{BASE_FONT_SIZE, Palette};
use crate::ui::shell::workspace::Workspace;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use wayfold_core::fs::{Entry, stat_entry};
use wayfold_core::ops::TransferMode;
use wayfold_core::pool;
use wayfold_core::store::shelf::Shelf;

pub struct ShelfStore {
    pub shelf: Shelf,
    /// Shelf paths found gone by the last check; shown dimmed and skipped by Copy/Move here.
    pub missing: HashSet<PathBuf>,
    /// Shelf paths found to be folders by the last check; shown with a folder icon.
    pub(crate) folders: HashSet<PathBuf>,
    /// The last [`STATTED`] shelf items found by the last check, oldest first: Stack's prints (TH-22) and the
    /// thumbnails of its rows (TH-17 N12).
    pub(crate) prints: Vec<Entry>,
    /// Number of the latest missing check; an older check that finishes later is dropped.
    check: u64,
}

impl Global for ShelfStore {}

/// Loads `shelf.json` and checks for vanished paths off the UI thread.
pub fn init(cx: &mut App) {
    cx.set_global(ShelfStore { shelf: Shelf::load(), missing: HashSet::new(), folders: HashSet::new(), prints: Vec::new(), check: 0 });
    check_missing(cx);
}

/// Changes the shelf, saves it and redraws every window.
pub fn update_shelf(cx: &mut App, change: impl FnOnce(&mut Shelf)) {
    let shelf = &mut cx.global_mut::<ShelfStore>().shelf;
    let before = shelf.paths().to_vec();
    change(shelf);
    if shelf.paths() != before {
        shelf.save();
        check_missing(cx);
    }
    cx.refresh_windows();
}

/// Re-checks which shelf paths still exist (stats may be slow on network volumes, so on a worker).
/// Called after shelf changes and after each finished transfer.
pub fn check_missing(cx: &mut App) {
    let (paths, number) = start_check(cx);
    let check = pool::local().run(move || stat_items(&paths, true));
    cx.spawn(async move |cx| {
        let Some(stats) = check.await else { return };
        cx.update(|cx| apply_stats(cx, number, stats));
    })
    .detach();
}

struct ItemStats {
    missing: HashSet<PathBuf>,
    folders: HashSet<PathBuf>,
    /// `None` when not asked for: the store keeps its prints.
    prints: Option<Vec<Entry>>,
}

/// How many of the last added items get a full stat, for Stack's prints and row thumbnails.
// shortcut: older items show a plain icon in Stack's list; thumbnails for all would stat and decode every item, so
// a long shelf would need a lazily drawn list first.
const STATTED: usize = 50;

/// Numbers a new check (older ones still running get dropped) and returns the paths to check.
fn start_check(cx: &mut App) -> (Vec<PathBuf>, u64) {
    let store = cx.global_mut::<ShelfStore>();
    store.check += 1;
    (store.shelf.paths().to_vec(), store.check)
}

/// Stats every path: slow on network volumes. A broken symlink still counts as there. `with_prints` adds the full
/// stats of Stack's prints, which only the check on the pool asks for.
fn stat_items(paths: &[PathBuf], with_prints: bool) -> ItemStats {
    let mut stats = ItemStats { missing: HashSet::new(), folders: HashSet::new(), prints: None };
    for path in paths {
        match path.symlink_metadata() {
            Err(_) => _ = stats.missing.insert(path.clone()),
            Ok(m) if m.is_dir() || (m.is_symlink() && path.is_dir()) => _ = stats.folders.insert(path.clone()),
            Ok(_) => {}
        }
    }
    if with_prints {
        // Only these few get a full stat (mtime and size key their thumbnails).
        let mut prints: Vec<Entry> =
            paths.iter().rev().filter(|p| !stats.missing.contains(*p)).take(STATTED).map(|p| stat_entry(p)).collect();
        prints.reverse();
        stats.prints = Some(prints);
    }
    stats
}

fn apply_stats(cx: &mut App, number: u64, stats: ItemStats) {
    let store = cx.global_mut::<ShelfStore>();
    let print_keys = |prints: &[Entry]| prints.iter().map(|e| (e.path.clone(), e.modified, e.size)).collect::<Vec<_>>();
    let prints_changed = stats.prints.as_ref().is_some_and(|prints| print_keys(&store.prints) != print_keys(prints));
    if store.check == number && (store.missing != stats.missing || store.folders != stats.folders || prints_changed) {
        store.missing = stats.missing;
        store.folders = stats.folders;
        if let Some(prints) = stats.prints {
            store.prints = prints;
        }
        cx.refresh_windows();
    }
}

/// Brings back the last removed items or Clear; false when the shelf has nothing to undo.
pub fn undo_shelf(cx: &mut App) -> bool {
    if !cx.global::<ShelfStore>().shelf.can_undo() {
        return false;
    }
    update_shelf(cx, |s| _ = s.undo());
    true
}

impl Workspace {
    pub fn add_selection_to_shelf(&mut self, cx: &mut Context<Self>) {
        let paths: Vec<PathBuf> = self.selected_entries().into_iter().map(|e| e.path).collect();
        if paths.is_empty() {
            return;
        }
        let mut added = 0;
        update_shelf(cx, |s| added = s.add(&paths));
        let total = cx.global::<ShelfStore>().shelf.paths().len();
        self.notify_status(shelf_added_text(added, paths.len(), total), cx);
    }

    /// Copy/Move here: the shelf items that still exist go into the current folder; the shelf keeps them.
    pub fn transfer_shelf_here(&mut self, mode: TransferMode, window: &mut Window, cx: &mut Context<Self>) {
        let dest = self.tab().location.clone();
        self.transfer_shelf_into(mode, dest, window, cx);
    }

    /// Copy/Move of the shelf items that still exist (checked again now) into `dest`. Items that would go into
    /// themselves are skipped, the rest is transferred.
    pub(crate) fn transfer_shelf_into(&mut self, mode: TransferMode, dest: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        // The shelf buttons focus the shelf; back in the list, Cmd+Z undoes this transfer.
        self.focus_browser(window, cx);
        self.leave_overview(cx);
        self.plan_shelf_transfer(dest.clone(), cx, move |w, plan, window, cx| {
            let skipped = match plan.into_itself.len() {
                0 => None,
                1 => Some("1 folder skipped: a folder can't be put inside itself".to_string()),
                n => Some(format!("{n} folders skipped: a folder can't be put inside itself")),
            };
            if !plan.writable {
                w.notify_status(cannot_add_text(&dest), cx);
                return;
            }
            if plan.sources.is_empty() {
                w.notify_status(skipped.unwrap_or_else(|| "No shelf items to put here".to_string()), cx);
                return;
            }
            w.start_transfer(mode, plan.sources, dest, window, cx);
            if let Some(text) = skipped {
                w.notify_status(text, cx);
            }
        });
    }

    /// Checks the shelf against `dest` on a worker (stats are slow on network volumes), so a transfer never works from
    /// stale flags (e.g. after an undone move put the files back). Refreshes the store's flags, then hands the plan to
    /// `then` in the main window, where every shelf transfer starts. Ignored while another plan is on its way, so a
    /// double click starts one transfer.
    pub(crate) fn plan_shelf_transfer(
        &mut self,
        dest: PathBuf,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Self, ShelfPlan, &mut Window, &mut Context<Self>) + 'static,
    ) {
        if self.shelf_planning {
            return;
        }
        self.shelf_planning = true;
        let (paths, number) = start_check(cx);
        let job = self.pool_for(&dest).run(move || {
            let stats = stat_items(&paths, true);
            (plan_shelf(&paths, &stats.missing, &dest), stats)
        });
        let main = self.main_window;
        cx.spawn(async move |this, cx| {
            let Some((plan, stats)) = job.await else {
                this.update(cx, |w, _| w.shelf_planning = false).ok();
                return;
            };
            cx.update(|cx| {
                apply_stats(cx, number, stats);
                this.update(cx, |w, _| w.shelf_planning = false).ok();
                main.update(cx, |_, window, cx| this.update(cx, |w, cx| then(w, plan, window, cx))).ok();
            });
        })
        .detach();
    }
}

/// What a shelf Copy/Move into one folder does, checked just before.
pub(crate) struct ShelfPlan {
    /// The existing items to transfer.
    pub sources: Vec<PathBuf>,
    /// Shelf items that are gone.
    pub missing: Vec<PathBuf>,
    /// Folders skipped because the destination lies inside them.
    pub into_itself: Vec<PathBuf>,
    /// Items already in the destination: they would only meet themselves in a name conflict.
    pub already_here: Vec<PathBuf>,
    /// Names of `sources` the destination already has.
    pub existing: Vec<String>,
    pub writable: bool,
}

/// Sorts the shelf `paths` for a transfer into `dest`. Runs on a worker: it stats and canonicalizes.
fn plan_shelf(paths: &[PathBuf], missing: &HashSet<PathBuf>, dest: &Path) -> ShelfPlan {
    let (gone, found): (Vec<PathBuf>, Vec<PathBuf>) = paths.iter().cloned().partition(|p| missing.contains(p));
    let (already_here, others): (Vec<PathBuf>, Vec<PathBuf>) = found.into_iter().partition(|p| p.parent() == Some(dest));
    let (into_itself, sources): (Vec<PathBuf>, Vec<PathBuf>) = others.into_iter().partition(contains_dest(dest));
    let existing = sources
        .iter()
        .filter(|p| p.file_name().is_some_and(|name| dest.join(name).symlink_metadata().is_ok()))
        .map(|p| display_name(p))
        .collect();
    let writable = wayfold_core::archive::can_write_into(dest);
    ShelfPlan { sources, missing: gone, into_itself, already_here, existing, writable }
}

/// Why nothing can go into `dest`: the shelf's status note and the Stack sheet's reason.
pub(crate) fn cannot_add_text(dest: &Path) -> String {
    format!("You can't add items to “{}”", folder_label(dest))
}

/// Status text after Add to Shelf: what was added, why the rest was not, and how many items the shelf holds now.
pub(crate) fn shelf_added_text(added: usize, asked: usize, total: usize) -> String {
    let added_text = match asked - added {
        0 => format!("{} added to the shelf", items(added)),
        _ if added == 0 => return "Already on the shelf (or the shelf is full)".to_string(),
        skipped => format!("{} added to the shelf, {skipped} already there or over the limit", items(added)),
    };
    format!("{added_text} ({total} in all)")
}

fn items(n: usize) -> String {
    format!("{n} {}", if n == 1 { "item" } else { "items" })
}

/// Accessible name of the x that takes `name` off the shelf (the file itself is kept).
pub(crate) fn label_remove_from_shelf(name: &str) -> String {
    format!("Remove {name} from the Shelf")
}

/// Accessible name of a shelf item; a missing one says so, since dimming is visual only.
pub(crate) fn label_shelf_item(name: &str, missing: bool) -> String {
    if missing { format!("{name}, missing") } else { name.to_string() }
}

/// The SHELF block: a heading with Copy/Move here and Clear, the items, and a drop target. Clicking
/// it focuses it, so Cmd+Z (or Edit > Undo) brings back the last removed items or Clear; with
/// nothing to undo there, the file Undo on the root gets it.
pub fn render_shelf(window: &mut Window, row_h: Pixels, p: &Palette, cx: &mut Context<Workspace>) -> impl IntoElement {
    let focus = shelf_focus(window, cx);
    let store = cx.global::<ShelfStore>();
    let empty = store.shelf.paths().is_empty();
    let items: Vec<AnyElement> = store
        .shelf
        .paths()
        .iter()
        .map(|path| shelf_item(path.clone(), store.missing.contains(path), store.folders.contains(path), row_h, p))
        .collect();
    shelf_area(v_flex().id("shelf").debug_selector(|| "shelf".into()).mt_3().rounded_md(), focus, p.hover)
        .child(shelf_heading(empty, p))
        .child(v_flex().id("shelf-items").role(Role::List).aria_label("Shelf items").children(items))
        .when(empty, |d| d.child(div().px_2().py_1().text_xs().text_color(p.sidebar_muted).child("Drag files here to collect them")))
}

/// TH-17 M8: the shelf's count with Copy here and Clear, pinned under the sidebar's scrolled list, so a filled shelf
/// is in sight however long the list is. The full shelf block still ends the list. It shares the block's focus, so
/// Cmd+Z after its Clear still reaches the shelf once the emptied summary is gone.
pub fn render_shelf_summary(window: &mut Window, p: &Palette, cx: &mut App) -> Option<impl IntoElement + use<>> {
    let count = cx.global::<ShelfStore>().shelf.paths().len();
    (count > 0).then(|| {
        // T-544: a short count beside two icon buttons fits the sidebar; in the slim sidebar the buttons wrap below the
        // count rather than cut it. The accessible name starts with the visible text.
        let shown = format!("{count} on shelf");
        let label = SharedString::from(format!("{shown}, {}", items(count)));
        let buttons = h_flex()
            .ml_auto()
            .child(summary_button("shelf-summary-copy", "copy", "Copy here", "Copy the shelf items into this folder", &CopyShelfHere))
            .child(summary_button(
                "shelf-summary-clear",
                "list-x",
                "Clear",
                "Empty the shelf (files are kept; Shelf: Undo restores)",
                &ClearShelf,
            ));
        shelf_area(h_flex().id("shelf-summary"), shelf_focus(window, cx), p.hover)
            .debug_selector(|| "shelf-summary".into())
            .flex_none()
            .flex_wrap()
            .min_h(rems(40. / BASE_FONT_SIZE))
            .mx_2()
            .mt_2()
            .py_1()
            .pl_3()
            .pr_1()
            .gap_x_2()
            .rounded_xl()
            .bg(p.glass)
            .border_1()
            .border_color(p.line)
            .text_sm()
            .child(
                h_flex()
                    .id("shelf-summary-count")
                    .debug_selector(|| "shelf-summary-count".into())
                    .test_support()
                    .role(Role::Label)
                    .aria_label(label)
                    .flex_none()
                    .gap_2()
                    .child(icon("layers").small())
                    .child(shown),
            )
            .child(buttons)
    })
}

/// An icon button of the pinned shelf summary; its accessible name is the label the button used to show.
fn summary_button(id: &'static str, glyph: &'static str, name: &'static str, tip: &'static str, action: &dyn Action) -> Button {
    let action = action.boxed_clone();
    Button::new(id)
        .ghost()
        .xsmall()
        .accessibility_label(name)
        .tooltip(tip)
        .child(icon(glyph).small())
        .on_click(move |_, window, cx| window.dispatch_action(action.boxed_clone(), cx))
}

/// One focus for the shelf block and its pinned summary.
fn shelf_focus(window: &mut Window, cx: &mut App) -> FocusHandle {
    window.use_keyed_state("shelf-focus", cx, |_, cx| cx.focus_handle()).read(cx).clone()
}

/// Makes `el` a place of the shelf (sidebar or Stack inspector): a click focuses it, so Cmd+Z there brings back the
/// last removed items (with nothing to undo the file Undo on the root gets it), and files dropped on it are added.
pub(crate) fn shelf_area(el: Stateful<Div>, focus: FocusHandle, hover: Hsla) -> Stateful<Div> {
    el.track_focus(&focus)
        .key_context(SHELF)
        .on_mouse_down(MouseButton::Left, move |_, window, cx| window.focus(&focus, cx))
        .on_action(|_: &Undo, _, cx| {
            if !undo_shelf(cx) {
                cx.propagate();
            }
        })
        .drag_over::<DraggedEntries>(move |s, _, _, _| s.bg(hover))
        .drag_over::<ExternalPaths>(move |s, _, _, _| s.bg(hover))
        .on_drop(|d: &DraggedEntries, _, cx| update_shelf(cx, |s| _ = s.add(d.paths.iter())))
        .on_drop(|d: &ExternalPaths, _, cx| update_shelf(cx, |s| _ = s.add(d.paths())))
}

/// SHELF with Clear on the heading line, Copy/Move here on a second line: one line is too narrow
/// for all three in the default sidebar width. Large text in the slim sidebar wraps Move here once more.
fn shelf_heading(empty: bool, p: &Palette) -> impl IntoElement {
    let action_button =
        |id: &'static str, label: &'static str, tip: &'static str| Button::new(id).ghost().xsmall().label(label).tooltip(tip);
    let heading =
        h_flex().h(px(24.)).px_2().gap_1().text_xs().text_color(p.sidebar_muted).child(div().flex_1().child("SHELF")).when(!empty, |d| {
            d.child(
                action_button("shelf-clear", "Clear", "Empty the shelf (files are kept; ⌘Z in the shelf or Shelf: Undo restores)")
                    .on_click(|_, window, cx| window.dispatch_action(Box::new(ClearShelf), cx)),
            )
        });
    let actions = h_flex()
        .flex_wrap()
        .px_1()
        .gap_1()
        .child(
            action_button("shelf-copy", "Copy here", "Copy the shelf items into this folder")
                .on_click(|_, window, cx| window.dispatch_action(Box::new(CopyShelfHere), cx)),
        )
        .child(
            action_button("shelf-move", "Move here", "Move the shelf items into this folder")
                .on_click(|_, window, cx| window.dispatch_action(Box::new(MoveShelfHere), cx)),
        );
    v_flex().child(heading).when(!empty, |d| d.child(actions))
}

fn shelf_item(path: PathBuf, missing: bool, folder: bool, row_h: Pixels, p: &Palette) -> AnyElement {
    let name = display_name(&path);
    let id = format!("shelf-{}", path.display());
    let rm_id = format!("shelf-rm-{}", path.display());
    let tip = SharedString::from(if missing { format!("{} (missing)", path.display()) } else { path.display().to_string() });
    sidebar_item(id.clone().into(), icon(if folder { "folder" } else { "file" }), name.clone().into(), false, row_h, p)
        // A list entry, not a button: the item itself has no action, only its x.
        .role(Role::ListItem)
        .aria_label(SharedString::from(label_shelf_item(&name, missing)))
        .debug_selector(move || id.clone())
        .when(missing, |d| d.opacity(0.5))
        .tooltip(move |window, cx| gpui_kit::component::tooltip::Tooltip::new(tip.clone()).build(window, cx))
        .child(remove_button(rm_id, path, &name))
        .into_any_element()
}

/// The x that takes `path` off the shelf (the file itself is kept); `id` is also its debug selector. A button, so the
/// keyboard reaches it.
pub(crate) fn remove_button(id: String, path: PathBuf, name: &str) -> Button {
    Button::new(SharedString::from(id.clone()))
        .ghost()
        .xsmall()
        .debug_selector(move || id.clone())
        .accessibility_label(label_remove_from_shelf(name))
        .child(icon("x").small())
        .on_click(move |_, _, cx| {
            cx.stop_propagation();
            update_shelf(cx, |s| s.remove(std::slice::from_ref(&path)));
        })
}

#[cfg(test)]
mod tests {
    use super::shelf_added_text;

    #[test]
    fn added_text_names_what_was_skipped() {
        assert_eq!(shelf_added_text(1, 1, 2), "1 item added to the shelf (2 in all)");
        assert_eq!(shelf_added_text(2, 3, 2), "2 items added to the shelf, 1 already there or over the limit (2 in all)");
        assert_eq!(shelf_added_text(0, 2, 5), "Already on the shelf (or the shelf is full)");
    }
}
