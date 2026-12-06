//! FW-17: the shelf at the bottom of the sidebar. Files from any folder are collected by reference
//! ("Add to Shelf", drag in), then copied or moved into the current folder through the transfer
//! queue. One app-wide [`ShelfStore`], so every window shows the same shelf.

use crate::app::actions::{CopyShelfHere, MoveShelfHere, SHELF, Undo};
use crate::app::state::display_name;
use crate::ui::browser::{DraggedEntries, icon};
use crate::ui::chrome::sidebar_item;
use crate::ui::fileops::contains_dest;
use crate::ui::theme::Palette;
use crate::ui::workspace::Workspace;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::collections::HashSet;
use std::path::PathBuf;
use wayfold_core::ops::TransferMode;
use wayfold_core::pool;
use wayfold_core::shelf::Shelf;

pub struct ShelfStore {
    pub shelf: Shelf,
    /// Shelf paths found gone by the last check; shown dimmed and skipped by Copy/Move here.
    pub missing: HashSet<PathBuf>,
    /// Shelf paths found to be folders by the last check; shown with a folder icon.
    folders: HashSet<PathBuf>,
    /// Number of the latest missing check; an older check that finishes later is dropped.
    check: u64,
}

impl Global for ShelfStore {}

/// Loads `shelf.json` and checks for vanished paths off the UI thread.
pub fn init(cx: &mut App) {
    cx.set_global(ShelfStore { shelf: Shelf::load(), missing: HashSet::new(), folders: HashSet::new(), check: 0 });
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
    let check = pool::local().run(move || stat_items(&paths));
    cx.spawn(async move |cx| {
        let Some(stats) = check.await else { return };
        cx.update(|cx| apply_stats(cx, number, stats));
    })
    .detach();
}

/// Checks on the UI thread (at most `MAX_ITEMS` stats) and returns the shelf paths that exist, so
/// Copy/Move here never works from stale flags (e.g. after an undone move put the files back).
fn existing_items_now(cx: &mut App) -> Vec<PathBuf> {
    let (paths, number) = start_check(cx);
    let stats = stat_items(&paths);
    let existing = paths.into_iter().filter(|p| !stats.missing.contains(p)).collect();
    apply_stats(cx, number, stats);
    existing
}

struct ItemStats {
    missing: HashSet<PathBuf>,
    folders: HashSet<PathBuf>,
}

/// Numbers a new check (older ones still running get dropped) and returns the paths to check.
fn start_check(cx: &mut App) -> (Vec<PathBuf>, u64) {
    let store = cx.global_mut::<ShelfStore>();
    store.check += 1;
    (store.shelf.paths().to_vec(), store.check)
}

/// Stats every path: slow on network volumes. A broken symlink still counts as there.
fn stat_items(paths: &[PathBuf]) -> ItemStats {
    let mut stats = ItemStats { missing: HashSet::new(), folders: HashSet::new() };
    for path in paths {
        match path.symlink_metadata() {
            Err(_) => _ = stats.missing.insert(path.clone()),
            Ok(m) if m.is_dir() || (m.is_symlink() && path.is_dir()) => _ = stats.folders.insert(path.clone()),
            Ok(_) => {}
        }
    }
    stats
}

fn apply_stats(cx: &mut App, number: u64, stats: ItemStats) {
    let store = cx.global_mut::<ShelfStore>();
    if store.check == number && (store.missing != stats.missing || store.folders != stats.folders) {
        store.missing = stats.missing;
        store.folders = stats.folders;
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
        self.notify_status(shelf_added_text(added, paths.len()), cx);
    }

    /// Copy/Move here: the shelf items that still exist go into the current folder; the shelf keeps them.
    /// Items that would go into themselves are skipped, the rest is transferred.
    pub fn transfer_shelf_here(&mut self, mode: TransferMode, window: &mut Window, cx: &mut Context<Self>) {
        // The shelf buttons focus the shelf; back in the list, Cmd+Z undoes this transfer.
        self.focus_browser(window, cx);
        self.leave_overview(cx);
        let dest = self.tab().location.clone();
        // Items already in this folder would only meet themselves in a name conflict.
        let candidates = existing_items_now(cx).into_iter().filter(|p| p.parent() != Some(dest.as_path()));
        let (into_itself, sources): (Vec<_>, Vec<_>) = candidates.partition(contains_dest(&dest));
        let skipped = match into_itself.len() {
            0 => None,
            1 => Some("1 folder skipped: a folder can't be put inside itself".to_string()),
            n => Some(format!("{n} folders skipped: a folder can't be put inside itself")),
        };
        if sources.is_empty() {
            self.notify_status(skipped.unwrap_or_else(|| "No shelf items to put here".to_string()), cx);
            return;
        }
        self.start_transfer(mode, sources, dest, window, cx);
        if let Some(text) = skipped {
            self.notify_status(text, cx);
        }
    }
}

/// Status text after Add to Shelf: what was added, and why the rest was not.
pub(crate) fn shelf_added_text(added: usize, asked: usize) -> String {
    let items = |n: usize| format!("{n} {}", if n == 1 { "item" } else { "items" });
    match asked - added {
        0 => format!("{} added to the shelf", items(added)),
        _ if added == 0 => "Already on the shelf (or the shelf is full)".to_string(),
        skipped => format!("{} added to the shelf, {skipped} already there or over the limit", items(added)),
    }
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
pub fn render_shelf(window: &mut Window, p: &Palette, cx: &mut Context<Workspace>) -> impl IntoElement {
    let focus = window.use_keyed_state("shelf-focus", cx, |_, cx| cx.focus_handle()).read(cx).clone();
    let store = cx.global::<ShelfStore>();
    let empty = store.shelf.paths().is_empty();
    let items: Vec<AnyElement> = store
        .shelf
        .paths()
        .iter()
        .map(|path| shelf_item(path.clone(), store.missing.contains(path), store.folders.contains(path), p))
        .collect();
    let hover = p.hover;
    v_flex()
        .id("shelf")
        .debug_selector(|| "shelf".into())
        .track_focus(&focus)
        .key_context(SHELF)
        .mt_3()
        .rounded_md()
        .on_mouse_down(MouseButton::Left, move |_, window, cx| window.focus(&focus, cx))
        .on_action(|_: &Undo, _, cx| {
            if !undo_shelf(cx) {
                cx.propagate();
            }
        })
        .drag_over::<DraggedEntries>(move |s, _, _, _| s.bg(hover))
        .drag_over::<ExternalPaths>(move |s, _, _, _| s.bg(hover))
        .on_drop(|d: &DraggedEntries, _, cx| update_shelf(cx, |s| _ = s.add(&d.paths)))
        .on_drop(|d: &ExternalPaths, _, cx| update_shelf(cx, |s| _ = s.add(d.paths())))
        .child(shelf_heading(empty, p))
        .child(v_flex().id("shelf-items").role(Role::List).aria_label("Shelf items").children(items))
        .when(empty, |d| d.child(div().px_2().py_1().text_xs().text_color(p.muted).child("Drag files here to collect them")))
}

/// SHELF with Clear on the heading line, Copy/Move here on a second line: one line is too narrow
/// for all three in the default sidebar width. Large text in the slim sidebar wraps Move here once more.
fn shelf_heading(empty: bool, p: &Palette) -> impl IntoElement {
    let action_button =
        |id: &'static str, label: &'static str, tip: &'static str| Button::new(id).ghost().xsmall().label(label).tooltip(tip);
    let heading = h_flex().h(px(24.)).px_2().gap_1().text_xs().text_color(p.muted).child(div().flex_1().child("SHELF")).when(!empty, |d| {
        d.child(
            action_button("shelf-clear", "Clear", "Empty the shelf (files are kept; ⌘Z in the shelf or Shelf: Undo restores)")
                .on_click(|_, _, cx| update_shelf(cx, Shelf::clear)),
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

fn shelf_item(path: PathBuf, missing: bool, folder: bool, p: &Palette) -> AnyElement {
    let name = display_name(&path);
    let id = format!("shelf-{}", path.display());
    let rm_id = format!("shelf-rm-{}", path.display());
    let tip = SharedString::from(if missing { format!("{} (missing)", path.display()) } else { path.display().to_string() });
    sidebar_item(id.clone().into(), icon(if folder { "folder" } else { "file" }), name.clone().into(), false, p)
        // A list entry, not a button: the item itself has no action, only its x.
        .role(Role::ListItem)
        .aria_label(SharedString::from(label_shelf_item(&name, missing)))
        .debug_selector(move || id.clone())
        .when(missing, |d| d.opacity(0.5))
        .tooltip(move |window, cx| gpui_kit::component::tooltip::Tooltip::new(tip.clone()).build(window, cx))
        .child(
            div()
                .id(SharedString::from(rm_id.clone()))
                .debug_selector(move || rm_id.clone())
                .role(Role::Button)
                .aria_label(SharedString::from(label_remove_from_shelf(&name)))
                .flex_none()
                .size_6()
                .flex()
                .items_center()
                .justify_center()
                .rounded_sm()
                .text_color(p.muted)
                .hover(|s| s.bg(p.line).text_color(p.text))
                .child(icon("x").small())
                .on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    update_shelf(cx, |s| s.remove(std::slice::from_ref(&path)));
                }),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::shelf_added_text;

    #[test]
    fn added_text_names_what_was_skipped() {
        assert_eq!(shelf_added_text(1, 1), "1 item added to the shelf");
        assert_eq!(shelf_added_text(2, 3), "2 items added to the shelf, 1 already there or over the limit");
        assert_eq!(shelf_added_text(0, 2), "Already on the shelf (or the shelf is full)");
    }
}
