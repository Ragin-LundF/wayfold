//! Core analysis and archive tools (F07 compare, P04 disk usage, F08 archives).
//! Entry points dispatched from menus, context menu and the command palette; the dialogs
//! live in `compare` and `archive`; disk usage (`diskusage`) shows in the main area.

pub mod archive;
pub mod checksum;
pub mod compare;
pub mod diskusage;
pub mod duplicates;
pub mod overview;

use crate::app::state::display_name;
use crate::ui::shell::dialog_chrome;
use crate::ui::shell::theme::palette;
use crate::ui::shell::workspace::Workspace;
use crate::ui::tools::archive::{CreateArchiveView, ExtractArchiveView};
use crate::ui::tools::compare::CompareView;
use crate::ui::tools::diskusage::DiskUsageView;
use gpui_kit::Focusable as _;
use gpui_kit::base::TestTextExt as _;
use gpui_kit::component::WindowExt as _;
use gpui_kit::component::button::Button;
use gpui_kit::*;
use std::path::{Path, PathBuf};
use wayfold_core::archive::ArchiveFormat;
use wayfold_core::fs as wfs;

/// Cell of a tool result table. Header and rows build their cells from the same widths, so the
/// columns line up at any dialog width; `None` is the flexible column, which shrinks and truncates
/// instead of pushing the fixed ones.
pub fn table_cell(width: Option<f32>) -> Div {
    match width {
        Some(w) => div().flex_none().w(px(w)).overflow_hidden(),
        None => div().flex_1().min_w_0().overflow_hidden(),
    }
}

/// Folder an archive tool writes into: the tab's folder, or, while search results hide it, the
/// folder of the first source, like Finder. The finished job names its result in the status line.
fn target_dir(w: &Workspace, first_source: &Path) -> PathBuf {
    match first_source.parent() {
        // Search results and the Overview (RD-19) show no folder of their own.
        Some(parent) if w.search.active_for(w.tab().id) || w.tab().overview => parent.to_path_buf(),
        _ => w.tab().location.clone(),
    }
}

/// What Compare Folders compares: two selected folders, else the folders of both panes, else the
/// folder and its parent.
pub(crate) fn compared_folders(w: &Workspace) -> (PathBuf, PathBuf) {
    let selected = w.selected_entries();
    match (selected.as_slice(), w.panes.as_slice()) {
        ([a, b], _) if a.is_dir() && b.is_dir() => (a.path.clone(), b.path.clone()),
        (_, [a, b, ..]) => (a.tab().location.clone(), b.tab().location.clone()),
        _ => {
            let here = w.tab().location.clone();
            let parent = here.parent().map(PathBuf::from).unwrap_or_else(|| here.clone());
            (here, parent)
        }
    }
}

pub fn open_compare(w: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    let (left, right) = compared_folders(w);
    let workspace = cx.entity().downgrade();
    let view = cx.new(|cx| CompareView::new(left, right, workspace, window, cx));
    view.update(cx, |v, cx| v.start(cx));
    #[cfg(test)]
    {
        w.dialog_view = Some(AnyView::from(view.clone()).downgrade());
    }
    dialog_chrome::open(window, cx, move |dialog, _, _| {
        dialog.title("Compare Folders").w(px(980.)).overlay_closable(false).child(view.clone())
    });
}

/// Disk usage of the selected folder or the tab's folder. Below a volume's root it asks first whether to scan that
/// folder or the whole volume (T-537); a volume root, or a folder whose volume is not known yet, scans at once.
pub fn open_disk_usage(w: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    let root = w.selected_entries().into_iter().find(|e| e.is_dir()).map(|e| e.path).unwrap_or_else(|| w.tab().location.clone());
    match wfs::mount_at(&root).filter(|volume| volume.path != root) {
        Some(volume) => ask_disk_usage_root(root, volume, window, cx),
        None => open_disk_usage_at(w, root, window, cx),
    }
}

/// "This folder" (the default: Return) or "Whole disk"; Escape and Cancel scan nothing.
fn ask_disk_usage_root(folder: PathBuf, volume: wfs::Mount, window: &mut Window, cx: &mut Context<Workspace>) {
    let workspace = cx.entity().downgrade();
    // The names go in the body, where a long one wraps and is cut in the middle; the buttons keep short labels.
    let question: SharedString =
        format!("Analyze \u{201c}{}\u{201d} or the whole disk \u{201c}{}\u{201d}?", display_name(&folder), volume.name()).into();
    // Closed by hand before opening, so the dialog hands the focus back now and not after its exit transition,
    // which would move it from the disk usage view to the hidden list and end the view again.
    let scan = move |root: PathBuf| {
        let workspace = workspace.clone();
        move |window: &mut Window, cx: &mut App| {
            window.close_dialog(cx);
            workspace.update(cx, |w, cx| open_disk_usage_at(w, root.clone(), window, cx)).ok();
        }
    };
    let (scan_folder, scan_volume) = (scan(folder), scan(volume.path));
    dialog_chrome::open(window, cx, move |dialog, _, cx| {
        let (on_ok, on_folder, on_volume) = (scan_folder.clone(), scan_folder.clone(), scan_volume.clone());
        dialog
            .title("Analyze Disk Usage")
            .w(px(460.))
            .child(
                div()
                    .w_full()
                    .text_color(palette(cx).muted)
                    .line_clamp(3)
                    .text_ellipsis_middle()
                    .child(question.clone())
                    .test_text(question.clone()),
            )
            .on_ok(move |_, window, cx| {
                on_ok(window, cx);
                false
            })
            .footer(
                dialog_chrome::footer(cx)
                    .child(Button::new("du-cancel").label("Cancel").on_click(|_, window, cx| window.close_dialog(cx)))
                    .child(Button::new("du-whole-disk").label("Whole disk").on_click(move |_, window, cx| on_volume(window, cx)))
                    .child(
                        dialog_chrome::primary_button("du-this-folder")
                            .label("This folder")
                            .on_click(move |_, window, cx| on_folder(window, cx)),
                    ),
            )
    });
}

/// Disk usage of `root` in the main area (TH-25), in place of the panes; the sidebar's disk card opens it on the
/// active volume (TH-11). The last scan is kept: the same root shows it again instead of scanning anew.
pub fn open_disk_usage_at(w: &mut Workspace, root: PathBuf, window: &mut Window, cx: &mut Context<Workspace>) {
    let view = match w.disk_usage.clone().filter(|v| v.read(cx).root == root) {
        Some(view) => view,
        None => {
            // Replacing the view drops the old scan and its duplicate search with their cancel guards.
            let workspace = cx.entity().downgrade();
            cx.new(|cx| DiskUsageView::new(root, workspace, cx))
        }
    };
    window.focus(&view.focus_handle(cx), cx);
    w.disk_usage = Some(view);
    w.disk_usage_shown = true;
    cx.notify();
}

pub fn open_create_archive(w: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    let sources: Vec<PathBuf> = w.selected_entries().into_iter().map(|e| e.path).collect();
    if sources.is_empty() {
        w.notify_status("Select the items to archive", cx);
        return;
    }
    let dest_dir = target_dir(w, &sources[0]);
    let workspace = cx.entity().downgrade();
    let view = cx.new(|cx| CreateArchiveView::new(sources, dest_dir, workspace, window, cx));
    let child = view.clone();
    dialog_chrome::open(window, cx, move |dialog, _, _| {
        dialog.title("Create Archive").w(px(600.)).overlay_closable(false).child(child.clone())
    });
    let own = window.focused(cx);
    view.update(cx, |v, _| v.own_dialog.handle = own);
}

pub fn open_extract_archive(w: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    let archive = w
        .focused_entry()
        .filter(|e| ArchiveFormat::detect(&e.path).is_some())
        .or_else(|| w.selected_entries().into_iter().find(|e| ArchiveFormat::detect(&e.path).is_some()));
    let Some(archive) = archive else {
        w.notify_status("Select a ZIP, TAR, GZ, ZST, 7z or RAR archive to extract", cx);
        return;
    };
    open_extract_dialog(w, archive.path, window, cx);
}

/// The Extract dialog for `archive`; also what opening an archive does.
pub fn open_extract_dialog(w: &mut Workspace, archive: PathBuf, window: &mut Window, cx: &mut Context<Workspace>) {
    let dest_dir = target_dir(w, &archive);
    let workspace = cx.entity().downgrade();
    let view = cx.new(|cx| ExtractArchiveView::new(archive, dest_dir, workspace, window, cx));
    let child = view.clone();
    dialog_chrome::open(window, cx, move |dialog, _, _| {
        dialog.title("Extract Archive").w(px(820.)).overlay_closable(false).child(child.clone())
    });
    let own = window.focused(cx);
    view.update(cx, |v, _| v.own_dialog.handle = own);
}
