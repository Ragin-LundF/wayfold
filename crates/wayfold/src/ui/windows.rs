//! Main windows (spec 10, R28): opening one, which Workspace gets folders macOS asks to open, and
//! who saves the session once the primary window has closed or the app quits.

use crate::app::actions::NewWindow;
use crate::ui::workspace::{Prefs, Start, Workspace, save_job};
use gpui_kit::*;
use std::path::PathBuf;

/// Each new main window opens this far right and down of the previous one; restarts after 10.
const CASCADE: f32 = 22.;

/// The main window that was active last; open-URL requests go there while the app is inactive.
struct LastActive(WeakEntity<Workspace>);
impl Global for LastActive {}

/// App-wide window handling:
/// - when the primary window closes, the last active window (else the first) takes the session;
/// - "New Window" is handled here, deferred until after dispatch;
/// - quit saves at once, so a debounced save is not lost, and closes the Quick Look panel.
///
/// Like Finder the app keeps running with no window (OQ-S12); a closing window writes its pending
/// saves itself (`on_release` in `Workspace::new`).
pub fn init(cx: &mut App) {
    cx.on_window_closed(|cx, _| {
        let workspaces = main_workspaces(cx);
        let Some(first) = workspaces.first() else { return };
        if !workspaces.iter().any(|w| w.read(cx).is_primary()) {
            let next = last_active(cx, &workspaces).unwrap_or_else(|| first.clone());
            next.update(cx, |w, cx| w.become_primary(cx));
        }
    })
    .detach();
    // Deferred: during dispatch the window is leased, so it would be missing from `cx.windows()`.
    cx.on_action(|_: &NewWindow, cx| cx.defer(new_window));
    cx.on_app_quit(|cx| {
        save_now(cx);
        wayfold_core::platform::close_quick_look();
        async {}
    })
    .detach();
}

/// Writes the shared prefs, the primary window's session and the folder history on this thread.
pub(crate) fn save_now(cx: &App) {
    crate::ui::folder_history::save_now(cx);
    let Some(prefs) = cx.try_global::<Prefs>() else { return };
    let session = main_workspaces(cx).iter().find_map(|w| w.read(cx).session());
    save_job(prefs, session)();
}

/// "New Window": a secondary window at the target window's folder; with no main window open, a
/// primary one that restores like a fresh start.
fn new_window(cx: &mut App) {
    match target_workspace(cx) {
        Some(workspace) => open_folder_windows(vec![workspace.read(cx).tab().location.clone()], cx),
        None => reopen(cx),
    }
}

/// A Dock click with no visible window: a primary window restored like a fresh start, unless main
/// windows are only minimized (macOS shows those again itself).
pub fn reopen(cx: &mut App) {
    if main_workspaces(cx).is_empty() {
        open_main_window(cx, Start::Restore);
    }
}

/// Paths macOS asks to open: new tabs in the target window; with none open, in a fresh primary
/// window, as on a cold start.
pub fn open_paths(paths: Vec<PathBuf>, cx: &mut App) {
    let workspace = target_workspace(cx).unwrap_or_else(|| open_main_window(cx, Start::Restore).1);
    workspace.update(cx, |w, cx| w.open_external(paths, cx));
}

/// Opens a secondary main window for each folder. Deferred: a new window draws at once and must
/// not open inside a Workspace update.
pub fn open_folder_windows(dirs: Vec<PathBuf>, cx: &mut App) {
    for dir in dirs {
        cx.defer(move |cx| {
            open_main_window(cx, Start::Folder(dir));
        });
    }
}

/// Opens a main window with its own Workspace.
pub fn open_main_window(cx: &mut App, start: Start) -> (AnyWindowHandle, Entity<Workspace>) {
    let cascade = px(CASCADE * (main_workspaces(cx).len() % 10) as f32);
    let mut bounds = Bounds::centered(None, size(px(1200.), px(800.)), cx);
    bounds.origin += point(cascade, cascade);
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        window_min_size: Some(size(px(760.), px(500.))),
        titlebar: Some(TitlebarOptions { title: Some("WayFold".into()), ..Default::default() }),
        ..Default::default()
    };
    gpui_kit::open_window(options, cx, |window, cx| cx.new(|cx| Workspace::new(start, window, cx))).expect("open main window")
}

/// Called by a Workspace whose window became active.
pub fn remember_active(cx: &mut Context<Workspace>) {
    let workspace = cx.entity().downgrade();
    cx.set_global(LastActive(workspace));
}

/// Where folders macOS asks to open go: the active main window (or the one owning the active
/// preview panel), else the main window active last, else the first; `None` once all are closed.
pub fn target_workspace(cx: &App) -> Option<Entity<Workspace>> {
    let workspaces = main_workspaces(cx);
    let owns = |handle: AnyWindowHandle| {
        workspaces.iter().find(|ws| {
            let w = ws.read(cx);
            w.main_window == handle || w.preview_window == Some(handle)
        })
    };
    cx.active_window().and_then(owns).cloned().or_else(|| last_active(cx, &workspaces)).or_else(|| workspaces.first().cloned())
}

/// The main window active last, if it is still open.
fn last_active(cx: &App, workspaces: &[Entity<Workspace>]) -> Option<Entity<Workspace>> {
    cx.try_global::<LastActive>().and_then(|l| l.0.upgrade()).filter(|ws| workspaces.contains(ws))
}

/// Workspaces of the open main windows, in window order.
pub fn main_workspaces(cx: &App) -> Vec<Entity<Workspace>> {
    let workspace_of = |handle: AnyWindowHandle| {
        let root = handle.downcast::<base::Root>()?.read(cx).ok()?;
        root.view().clone().downcast::<Workspace>().ok()
    };
    cx.windows().into_iter().filter_map(workspace_of).collect()
}
