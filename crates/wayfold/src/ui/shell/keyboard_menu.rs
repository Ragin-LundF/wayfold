//! FW-12: Shift-F10 and Ctrl-Return open the file list's context menu from the keyboard.
//!
//! gpui-component's context menu opens only on a right mouse-down, so the action replays one at
//! the focused row, or just inside the list's top-left corner for the folder menu when nothing is
//! selected. It is the very same menu as a right-click: same items, focus, arrow/Return/Esc keys
//! and roles. Without a selection, columns view and search results open nothing: there the
//! corner is a row, and a press would select it.

use crate::app::state::ViewMode;
use crate::ui::shell::theme::{HEADER_H, PANE_HEADER_H};
use crate::ui::shell::workspace::Workspace;
use gpui_kit::*;
use std::path::{Path, PathBuf};

/// Where the active pane drew its focused row and its list body in the last frame. Each records
/// what it belongs to, so a key pressed before the next frame never aims at a stale row.
#[derive(Default)]
pub(crate) struct MenuAnchors {
    row: Option<RowAnchor>,
    body: Option<(usize, Bounds<Pixels>)>,
    /// A key that came before the frame showing its row: retried once that frame is drawn.
    pending: Option<WeakEntity<Workspace>>,
}

struct RowAnchor {
    pane: usize,
    path: PathBuf,
    bounds: Bounds<Pixels>,
}

/// Called once per frame by the active pane, before its rows render: a row scrolled out of view
/// then anchors nothing.
pub(crate) fn forget_row(w: &Workspace) {
    w.menu_anchors.borrow_mut().row = None;
}

/// The row that anchors the menu in pane `ix`: the focused entry, only in the active pane.
pub(crate) fn anchor_path(w: &Workspace, ix: usize) -> Option<PathBuf> {
    (ix == w.active_pane).then(|| w.focused_entry().map(|e| e.path)).flatten()
}

pub(crate) fn is_anchor(anchor: &Option<PathBuf>, path: &Path) -> bool {
    anchor.as_deref() == Some(path)
}

/// For the anchor row's `on_prepaint`.
pub(crate) fn record_row(w: &Workspace, pane: usize, path: &Path) -> impl FnOnce(Bounds<Pixels>, &mut Window, &mut App) + 'static {
    let (anchors, path) = (w.menu_anchors.clone(), path.to_path_buf());
    move |bounds, _, _| anchors.borrow_mut().row = Some(RowAnchor { pane, path, bounds })
}

/// For the active pane body's `on_prepaint`: the list's background fills it. Also retries a
/// pending key once the frame (rows included) is drawn.
pub(crate) fn record_body(w: &Workspace, pane: usize) -> impl FnOnce(Bounds<Pixels>, &mut Window, &mut App) + 'static {
    let anchors = w.menu_anchors.clone();
    move |bounds, window, cx| {
        let pending = {
            let mut anchors = anchors.borrow_mut();
            anchors.body = Some((pane, bounds));
            anchors.pending.take()
        };
        if let Some(ws) = pending {
            window.defer(cx, move |window, cx| {
                if let Some(position) = ws.upgrade().and_then(|ws| menu_position(ws.read(cx))) {
                    press_right(position, window, cx);
                }
            });
        }
    }
}

pub(crate) fn open_context_menu(w: &Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    if let Some(position) = menu_position(w) {
        press_right(position, window, cx);
        return;
    }
    // The last frame predates this key (Down and Shift-F10 in one frame, a pane switch): aim again
    // after the next frame, and open nothing if the row is still not drawn.
    w.menu_anchors.borrow_mut().pending = Some(cx.entity().downgrade());
    window.refresh();
}

fn press_right(position: Point<Pixels>, window: &mut Window, cx: &mut App) {
    // Deferred: the right mouse-down must not run inside the dispatch that asked for it.
    window.defer(cx, move |window, cx| {
        window.dispatch_event(
            PlatformInput::MouseDown(MouseDownEvent {
                button: MouseButton::Right,
                position,
                modifiers: Modifiers::default(),
                click_count: 1,
                first_mouse: false,
            }),
            cx,
        );
    });
}

fn menu_position(w: &Workspace) -> Option<Point<Pixels>> {
    let anchors = w.menu_anchors.borrow();
    let (pane, body) = anchors.body.filter(|(pane, _)| *pane == w.active_pane)?;
    let tab = w.tab();
    let searching = w.search.active_for(tab.id);
    if !tab.selection.is_empty() {
        let focused = w.focused_entry()?.path;
        let row = anchors.row.as_ref().filter(|r| r.pane == pane && r.path == focused)?;
        // Aim at the row's visible part: a half scrolled-out row's centre may lie under the header.
        let visible = row.bounds.intersect(&rows_viewport(body, tab.view, searching));
        return (!visible.is_empty()).then(|| visible.center());
    }
    // Just inside the top-left corner (clear of the edge's resize handle) is the list header (list)
    // or a tile row's padding (icons), both background.
    let background_at_top_left = matches!(tab.view, ViewMode::List | ViewMode::Icons) && !searching;
    background_at_top_left.then(|| body.origin + point(px(8.), px(8.)))
}

/// The part of the pane body that shows rows: below the list's or the results' header.
fn rows_viewport(body: Bounds<Pixels>, view: ViewMode, searching: bool) -> Bounds<Pixels> {
    let header = match view {
        _ if searching => PANE_HEADER_H,
        ViewMode::List => HEADER_H,
        ViewMode::Icons | ViewMode::Columns => 0.,
    };
    let header = px(header).min(body.size.height);
    Bounds { origin: body.origin + point(px(0.), header), size: size(body.size.width, body.size.height - header) }
}
