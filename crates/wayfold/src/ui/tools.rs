//! Core analysis and archive tools (F07 compare, P04 disk usage, F08 archives).
//! Entry points dispatched from menus, context menu and the command palette; the dialogs
//! live in `tools_compare`, `tools_diskusage` and `tools_archive`.

use crate::ui::tools_archive::{CreateArchiveView, ExtractArchiveView};
use crate::ui::tools_compare::CompareView;
use crate::ui::tools_diskusage::DiskUsageView;
use crate::ui::workspace::Workspace;
use gpui_kit::component::WindowExt as _;
use gpui_kit::*;
use std::path::{Path, PathBuf};
use wayfold_core::archive::ArchiveFormat;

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
    window.open_dialog(cx, move |dialog, _, _| dialog.title("Compare Folders").w(px(980.)).overlay_closable(false).child(view.clone()));
}

pub fn open_disk_usage(w: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    let root = w.selected_entries().into_iter().find(|e| e.is_dir()).map(|e| e.path).unwrap_or_else(|| w.tab().location.clone());
    // The scan and its tree live in the view: closing the dialog drops both and cancels the scan.
    let workspace = cx.entity().downgrade();
    let view = cx.new(|cx| DiskUsageView::new(root, workspace, cx));
    #[cfg(test)]
    {
        w.dialog_view = Some(AnyView::from(view.clone()).downgrade());
    }
    window.open_dialog(cx, move |dialog, _, _| dialog.title("Disk Usage").w(px(900.)).overlay_closable(false).child(view.clone()));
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
    window.open_dialog(cx, move |dialog, _, _| dialog.title("Create Archive").w(px(600.)).overlay_closable(false).child(child.clone()));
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
    window.open_dialog(cx, move |dialog, _, _| dialog.title("Extract Archive").w(px(820.)).overlay_closable(false).child(child.clone()));
    let own = window.focused(cx);
    view.update(cx, |v, _| v.own_dialog.handle = own);
}
