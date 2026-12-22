//! Main windows (spec 10, R28): opening one, which Workspace gets folders macOS asks to open, and
//! who saves the session once the primary window has closed or the app quits.

use crate::app::actions::{MinimizeWindow, NewWindow, ToggleFullScreen, ZoomWindow};
use crate::ui::shell::theme::title_bar_h;
use crate::ui::shell::workspace::{Prefs, Start, Workspace, save_job};
use gpui_kit::*;
use std::path::PathBuf;

/// Each new main window opens this far right and down of the previous one; restarts after 10.
const CASCADE: f32 = 22.;

/// The main window that was active last; open-URL requests go there while the app is inactive.
struct LastActive(WeakEntity<Workspace>);
impl Global for LastActive {}

/// App-wide window handling:
/// - when the primary window closes, the last active window (else the first) takes the session;
/// - "New Window" and the Window menu are handled here, deferred until after dispatch;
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
    // App-wide, so they work in every window and with a dialog open (T-382).
    cx.on_action(|_: &MinimizeWindow, cx| cx.defer(|cx| with_active_window(cx, Window::minimize_window)));
    cx.on_action(|_: &ZoomWindow, cx| cx.defer(|cx| with_active_window(cx, Window::zoom_window)));
    cx.on_action(|_: &ToggleFullScreen, cx| cx.defer(|cx| with_active_window(cx, Window::toggle_fullscreen)));
    cx.on_app_quit(|cx| {
        save_now(cx);
        wayfold_core::platform::close_quick_look();
        async {}
    })
    .detach();
}

fn with_active_window(cx: &mut App, act: fn(&Window)) {
    if let Some(window) = cx.active_window() {
        let _ = window.update(cx, |_, window, _| act(window));
    }
}

/// Writes the shared prefs, the primary window's session and the folder history on this thread.
pub(crate) fn save_now(cx: &App) {
    crate::ui::browser::folder_history::save_now(cx);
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
        open_main_window(cx, Start::Restore).detach_and_log_err(cx);
    }
}

/// Paths macOS asks to open: new tabs in the target window; with none open, in a fresh primary
/// window, as on a cold start. Await the task before the next call, which would not find a window
/// that is still opening and open another.
pub fn open_paths(paths: Vec<PathBuf>, cx: &mut App) -> Task<Result<()>> {
    if let Some(workspace) = target_workspace(cx) {
        workspace.update(cx, |w, cx| w.open_external(paths, cx));
        return Task::ready(Ok(()));
    }
    let opened = open_main_window(cx, Start::Restore);
    cx.spawn(async move |cx| {
        let (_, workspace) = opened.await?;
        workspace.update(cx, |w, cx| w.open_external(paths, cx));
        Ok(())
    })
}

/// Opens a secondary main window for each folder, one after the other: each is placed next to the
/// windows already open.
pub fn open_folder_windows(dirs: Vec<PathBuf>, cx: &mut App) {
    cx.spawn(async move |cx| {
        for dir in dirs {
            if let Err(e) = cx.update(|cx| open_main_window(cx, Start::Folder(dir))).await {
                tracing::warn!("opening a window failed: {e}");
            }
        }
    })
    .detach();
}

/// Opens a main window with its own Workspace; it is open once the task is done. Dropping the task cancels it.
pub fn open_main_window(cx: &mut App, start: Start) -> Task<Result<(AnyWindowHandle, Entity<Workspace>)>> {
    let cascade = px(CASCADE * (main_workspaces(cx).len() % 10) as f32);
    let mut bounds = Bounds::centered(None, size(px(1200.), px(800.)), cx);
    bounds.origin += point(cascade, cascade);
    gpui_kit::open_window(main_window_options(bounds), cx, |window, cx| cx.new(|cx| Workspace::new(start, window, cx)))
}

/// NW-05: the toolbar is the title bar (`component::TitleBar` drags and zooms); the title stays for the
/// Window menu and Mission Control, macOS hides its text. The lights centre in the bar (TH-26).
fn main_window_options(bounds: Bounds<Pixels>) -> WindowOptions {
    let titlebar = TitlebarOptions {
        title: Some("WayFold".into()),
        traffic_light_position: Some(traffic_lights_at(bounds.size.height.to_f64() as f32)),
        ..component::TitleBar::title_bar_options()
    };
    WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        window_min_size: Some(size(px(760.), px(500.))),
        titlebar: Some(titlebar),
        ..component::TitleBar::window_options()
    }
}

/// The traffic lights for a window `viewport_h` high: 16 pt in, centred in its title bar (AppKit's buttons are 14 pt).
fn traffic_lights_at(viewport_h: f32) -> Point<Pixels> {
    point(px(16.), px((title_bar_h(viewport_h) - 14.) / 2.))
}

/// Re-centres the traffic lights when a resize changes the title bar's height (TH-Q24). Placed once up front too:
/// macOS may change the window's size while creating it.
pub fn follow_title_bar_height(window: &mut Window, cx: &mut Context<Workspace>) -> Subscription {
    let lights_for = |window: &Window| traffic_lights_at(window.viewport_size().height.to_f64() as f32);
    let mut placed = lights_for(window);
    window.set_traffic_light_position(placed);
    cx.observe_window_bounds(window, move |_, window, _| {
        let lights = lights_for(window);
        if lights != placed {
            placed = lights;
            window.set_traffic_light_position(lights);
        }
    })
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

#[cfg(test)]
mod tests {
    // Not `super::*`: the glob of gpui_kit brings its own `test` macro, which shadows the built-in one.
    use super::{main_window_options, traffic_lights_at};
    use gpui_kit::{Bounds, point, px, size};

    #[test]
    fn the_main_window_draws_its_own_title_bar_and_moves_the_lights_into_it() {
        let options = main_window_options(Bounds::new(point(px(0.), px(0.)), size(px(1200.), px(800.))));
        assert!(options.app_owns_titlebar_drag, "AppKit must not drag or zoom on its own");
        let titlebar = options.titlebar.expect("title bar options");
        assert!(titlebar.appears_transparent);
        assert_eq!(titlebar.title.as_deref(), Some("WayFold"), "the Window menu and Mission Control name the window");
        assert_eq!(titlebar.traffic_light_position, Some(point(px(16.), px(24.))), "centred in the 62 pt bar");
    }

    #[test]
    fn the_lights_stay_centred_in_the_short_title_bar() {
        assert_eq!(traffic_lights_at(740.), point(px(16.), px(18.5)), "51 pt bar up to 740 pt");
        assert_eq!(traffic_lights_at(741.), point(px(16.), px(24.)), "62 pt bar above");
    }
}
