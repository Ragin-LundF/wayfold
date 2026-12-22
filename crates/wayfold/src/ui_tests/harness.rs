//! Shared helpers for headless UI tests: isolated env, the real Workspace in a test window, waits.

use crate::app::settings_model::{Settings, UiSize};
use crate::ui::shell::workspace::{Start, Workspace};
use gpui_kit::component::WindowExt as _;
use gpui_kit::test::{ElementSnapshot, TestQueryExt as _, TestWindowExt as _};
use gpui_kit::{
    AnyWindowHandle, AppContext as _, Entity, Modifiers, MouseButton, MouseDownEvent, MouseUpEvent, ScrollDelta, ScrollEvent,
    TestAppContext, VisualTestContext, WindowOptions, point, px,
};
use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// HOME and WAYFOLD_DATA_DIR are process-wide: every UI test holds this lock for its whole run.
static ENV_LOCK: Mutex<()> = Mutex::new(());

thread_local! {
    /// The app this test thread opened; `Env` closes its windows when the test ends.
    static OPENED_APP: RefCell<Option<TestAppContext>> = const { RefCell::new(None) };
}

/// Temp dir with `home/`, `data/` and `work/`; HOME and the data dir point into it.
pub struct Env {
    _tmp: tempfile::TempDir,
    pub root: PathBuf,
    _guard: MutexGuard<'static, ()>,
}

impl Env {
    pub fn new(files: &[&str]) -> Self {
        // A test that panicked while holding the lock leaves it poisoned; the env is reset below anyway.
        let guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        for d in ["home", "data", "work"] {
            std::fs::create_dir(root.join(d)).unwrap();
        }
        for f in files {
            std::fs::write(root.join("work").join(f), b"x").unwrap();
        }
        // SAFETY: only UI tests change these variables, and they are serialized by ENV_LOCK.
        unsafe {
            std::env::set_var("HOME", root.join("home"));
            std::env::set_var("WAYFOLD_DATA_DIR", root.join("data"));
        }
        wayfold_core::ops::use_test_trash(Some(root.join("data/test-trash")));
        wayfold_core::platform::clipboard::use_test_pasteboard(Some(&format!("wayfold-test {}", root.display())));
        wayfold_core::platform::use_test_connect(true);
        wayfold_core::platform::use_test_eject(true);
        wayfold_core::platform::keychain::use_test_keychain(true);
        wayfold_core::platform::use_test_fda(true);
        wayfold_core::platform::admin::use_test_admin(true);
        // Granted, so permission errors in other tests stay plain errors; the FDA tests script it off.
        wayfold_core::platform::script_test_fda(true, None);
        Self { _tmp: tmp, root, _guard: guard }
    }

    pub fn work(&self) -> PathBuf {
        self.root.join("work")
    }
}

impl Drop for Env {
    fn drop(&mut self) {
        close_opened_windows();
        wayfold_core::fs::set_size_base(wayfold_core::fs::SizeBase::Decimal);
        wayfold_core::ops::use_test_trash(None);
        wayfold_core::ops::test_no_trash(false);
        wayfold_core::platform::clipboard::use_test_pasteboard(None);
        wayfold_core::platform::use_test_connect(false);
        wayfold_core::platform::use_test_eject(false);
        wayfold_core::platform::use_test_fda(false);
        wayfold_core::platform::admin::use_test_admin(false);
        crate::ui::remote::network::clear_test_discovery();
    }
}

/// GPUI's test teardown never drops the App (`quit` does nothing on the test platform), so each
/// window would outlive its test: the folder watcher thread and any transfer worker held by a
/// conflict or pause, which blocks a thread of the shared local pool. Closing the windows drops the
/// Workspaces, and with them the watchers and the transfers' event receivers, so the workers stop.
fn close_opened_windows() {
    let Some(mut cx) = OPENED_APP.take() else { return };
    // shortcut: a failing test keeps its windows; cleaning up while unwinding could panic again and abort the run.
    if std::thread::panicking() {
        return;
    }
    for window in cx.windows() {
        let _ = cx.update_window(window, |_, window, _| window.remove_window());
    }
    cx.run_until_parked();
}

/// Opens the real Workspace (with keymap and Root, as in `main`) and shows `env.work()`.
pub fn open<'a>(cx: &'a mut TestAppContext, env: &Env) -> (Entity<Workspace>, &'a mut VisualTestContext) {
    let (ws, vcx) = start(cx);
    let work = env.work();
    ws.update(vcx, |w, cx| w.navigate(work, cx));
    settle(&ws, vcx);
    (ws, vcx)
}

/// Starts the app as `main` does and leaves the Workspace where it started.
pub fn start(cx: &mut TestAppContext) -> (Entity<Workspace>, &mut VisualTestContext) {
    start_with(cx, Start::Restore)
}

/// As `start`, with the window's `Start`.
pub fn start_with(cx: &mut TestAppContext, start: Start) -> (Entity<Workspace>, &mut VisualTestContext) {
    let seed_saved = cx.update(|cx| {
        gpui_kit::init(cx);
        // As `main` does at start; a second `open` in one test stands for the next start.
        let seed_saved = crate::app::settings_model::init(cx);
        cx.set_global(crate::ui::remote::connect::ServerStore(wayfold_core::remote::servers::Servers::load()));
        crate::ui::browser::folder_history::init(cx);
        crate::ui::stack::shelf::init(cx);
        crate::app::actions::bind_keys(cx);
        seed_saved
    });
    cx.disable_accessibility();
    OPENED_APP.set(Some(cx.clone()));
    // Listing runs on real worker threads, so the scheduler may park while waiting for them.
    cx.executor().allow_parking();
    let opened =
        cx.update(|cx| gpui_kit::open_window(WindowOptions::default(), cx, |window, cx| cx.new(|cx| Workspace::new(start, window, cx))));
    let (handle, ws) = cx.foreground_executor.block_test(opened).expect("open test window");
    if seed_saved.is_err() {
        cx.update(crate::app::settings_model::report_save_failure);
    }
    (ws, VisualTestContext::from_window(handle, cx).into_mut())
}

/// Another main window, as the app opens it.
pub fn open_main_window(cx: &mut VisualTestContext, start: Start) -> (AnyWindowHandle, Entity<Workspace>) {
    let opened = cx.update(|_, cx| crate::ui::shell::windows::open_main_window(cx, start));
    cx.foreground_executor.block_test(opened).expect("open main window")
}

/// Runs foreground work until the active tab's listing has finished (max 5 s of real time).
pub fn settle(ws: &Entity<Workspace>, cx: &mut VisualTestContext) {
    let location = ws.read_with(cx, |w, _| w.tab().location.clone());
    settle_until(ws, cx, &format!("listing of {}", location.display()), |_| true);
}

/// Deactivates and activates the window again, then settles.
pub fn activate(ws: &Entity<Workspace>, cx: &mut VisualTestContext) {
    cx.deactivate_window();
    cx.update(|window, _| window.activate_window());
    settle(ws, cx);
}

/// Settles until the listing has finished and `done` holds (max 5 s of real time); ops like
/// rename or trash finish on a worker thread after the listing.
pub fn settle_until(ws: &Entity<Workspace>, cx: &mut VisualTestContext, what: &str, done: impl Fn(&mut VisualTestContext) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        cx.run_until_parked();
        let listed = ws.read_with(cx, |w, _| w.cache.get(&w.tab().location).is_some_and(|l| !l.loading));
        if listed && done(cx) {
            return;
        }
        assert!(Instant::now() < deadline, "{what} did not happen within 5 s");
        // Yield to the worker threads; the loop exits as soon as the condition holds.
        std::thread::sleep(Duration::from_millis(2));
    }
}

/// How often `view` asked to re-render while `frames` frames of 16 ms went by.
pub fn redraws_over_frames<T: 'static>(view: &Entity<T>, cx: &mut VisualTestContext, frames: usize) -> usize {
    let count = Rc::new(Cell::new(0));
    let counter = count.clone();
    let _observer = cx.update(|_, cx| cx.observe(view, move |_, _| counter.set(counter.get() + 1)));
    for _ in 0..frames {
        cx.executor().advance_clock(Duration::from_millis(16));
        cx.update(|window, cx| {
            window.simulate_next_frame(cx);
            window.render_frame(cx);
        });
    }
    count.get()
}

pub fn dialog_open(cx: &mut VisualTestContext) -> bool {
    cx.update(|window, cx| window.has_active_dialog(cx))
}

/// The note under the name dialog's field saying why the typed name is refused.
pub fn name_problem(cx: &mut VisualTestContext) -> Option<String> {
    cx.update(|window, cx| {
        window.render_frame(cx);
        window.try_find("name-problem").and_then(|note| note.label().map(str::to_owned))
    })
}

/// Sends GPUI keystrokes (layout independent), then settles.
pub fn keys(ws: &Entity<Workspace>, cx: &mut VisualTestContext, keystrokes: &str) {
    cx.simulate_keystrokes(keystrokes);
    settle(ws, cx);
}

/// File names of the visible rows, in display order.
pub fn names(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> Vec<String> {
    ws.read_with(cx, |w, _| w.rows().iter().map(|e| e.name.to_string_lossy().into_owned()).collect())
}

/// Right-clicks a list row, which selects it (unless already selected) and opens its context menu.
pub fn right_click_row(ws: &Entity<Workspace>, cx: &mut VisualTestContext, name: &str) {
    cx.update(|window, cx| window.render_frame(cx));
    let selector: &'static str = Box::leak(format!("list-row-{name}").into_boxed_str());
    let position = cx.debug_bounds(selector).expect("row is drawn").center();
    let down = MouseDownEvent { button: MouseButton::Right, position, modifiers: Modifiers::none(), click_count: 1, first_mouse: false };
    cx.simulate_event(down);
    cx.simulate_event(MouseUpEvent { button: MouseButton::Right, position, modifiers: Modifiers::none(), click_count: 1 });
    settle(ws, cx);
}

/// Item of the open menu with this label.
/// Sets the interface text size as the Appearance segment does and draws a frame.
pub fn set_ui_size(cx: &mut VisualTestContext, size: UiSize) {
    cx.update(|window, cx| {
        Settings::update(cx, |s| s.ui_size = size);
        crate::ui::shell::theme::apply(cx);
        window.render_frame(cx);
    });
}

/// Scrolls the Settings body (360 pt high) down until the control `id` is visible, so tests can click it.
pub fn scroll_settings_to(cx: &mut VisualTestContext, id: &'static str) {
    scroll_to(cx, "settings-body", id);
}

/// Scrolls the element with the debug selector `body` down until the control `id` can be clicked: its
/// centre lies inside `body` (a control cut off at the bottom edge counts as visible, yet a click misses it).
pub fn scroll_to(cx: &mut VisualTestContext, body: &'static str, id: &'static str) {
    for _ in 0..30 {
        if in_view(cx, body, id) {
            return;
        }
        let body = cx.debug_bounds(body).unwrap_or_else(|| panic!("{body} is not drawn"));
        cx.simulate_event(ScrollEvent {
            position: body.center(),
            delta: ScrollDelta::Pixels(point(px(0.), px(-60.))),
            ..Default::default()
        });
    }
    panic!("{id} never scrolled into view");
}

/// Scrolls the sidebar until the element with the debug selector `selector` lies wholly inside it; also when it is
/// scrolled out so far that it is not in the test snapshot (TH-26's taller bars leave its bottom rows less room).
pub fn scroll_sidebar_to(cx: &mut VisualTestContext, selector: &str) {
    let selector: &'static str = selector.to_owned().leak();
    for _ in 0..30 {
        cx.update(|window, cx| window.render_frame(cx));
        let body = cx.debug_bounds("sidebar-scroll").expect("the sidebar is drawn");
        let item = cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector} is drawn"));
        if item.top() >= body.top() && item.bottom() <= body.bottom() {
            return;
        }
        let up = if item.top() < body.top() { 60. } else { -60. };
        cx.simulate_event(ScrollEvent { position: body.center(), delta: ScrollDelta::Pixels(point(px(0.), px(up))), ..Default::default() });
    }
    panic!("{selector} never scrolled into view");
}

/// True when the control `id` can be clicked inside the scrolled element with the debug selector `body`.
pub fn in_view(cx: &mut VisualTestContext, body: &'static str, id: &'static str) -> bool {
    let control = cx.update(|window, cx| {
        window.render_frame(cx);
        window.find(id)
    });
    let body = cx.debug_bounds(body).unwrap_or_else(|| panic!("{body} is not drawn"));
    control.visible() && body.contains(&control.bounds().center())
}

pub fn menu_item(cx: &mut VisualTestContext, label: &str) -> Option<ElementSnapshot> {
    cx.update(|window, cx| {
        window.render_frame(cx);
        window.try_find_by_label(label)
    })
}
