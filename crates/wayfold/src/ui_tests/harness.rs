//! Shared helpers for headless UI tests: isolated env, the real Workspace in a test window, waits.

use crate::app::settings_model::{Settings, UiSize};
use crate::ui::workspace::{Start, Workspace};
use gpui_kit::component::WindowExt as _;
use gpui_kit::test::{ElementSnapshot, TestQueryExt as _, TestWindowExt as _};
use gpui_kit::{
    AppContext as _, Entity, Modifiers, MouseButton, MouseDownEvent, MouseUpEvent, ScrollDelta, ScrollEvent, TestAppContext,
    VisualTestContext, WindowOptions, point, px,
};
use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// HOME and WAYFOLD_DATA_DIR are process-wide: every UI test holds this lock for its whole run.
static ENV_LOCK: Mutex<()> = Mutex::new(());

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
        wayfold_core::platform::use_test_fda(true);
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
        wayfold_core::fs::set_size_base(wayfold_core::fs::SizeBase::Decimal);
        wayfold_core::ops::use_test_trash(None);
        wayfold_core::platform::clipboard::use_test_pasteboard(None);
        wayfold_core::platform::use_test_connect(false);
        wayfold_core::platform::use_test_eject(false);
        wayfold_core::platform::use_test_fda(false);
        crate::ui::network::clear_test_discovery();
    }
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
        cx.set_global(crate::ui::connect::ServerStore(wayfold_core::servers::Servers::load()));
        crate::ui::folder_history::init(cx);
        crate::ui::shelf::init(cx);
        crate::app::actions::bind_keys(cx);
        seed_saved
    });
    cx.disable_accessibility();
    // Listing runs on real worker threads, so the scheduler may park while waiting for them.
    cx.executor().allow_parking();
    let (handle, ws) = cx
        .update(|cx| gpui_kit::open_window(WindowOptions::default(), cx, |window, cx| cx.new(|cx| Workspace::new(start, window, cx))))
        .expect("open test window");
    if seed_saved.is_err() {
        cx.update(crate::app::settings_model::report_save_failure);
    }
    (ws, VisualTestContext::from_window(handle, cx).into_mut())
}

/// Runs foreground work until the active tab's listing has finished (max 5 s of real time).
pub fn settle(ws: &Entity<Workspace>, cx: &mut VisualTestContext) {
    let location = ws.read_with(cx, |w, _| w.tab().location.clone());
    settle_until(ws, cx, &format!("listing of {}", location.display()), |_| true);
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

pub fn dialog_open(cx: &mut VisualTestContext) -> bool {
    cx.update(|window, cx| window.has_active_dialog(cx))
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
        crate::ui::theme::apply(cx);
        window.render_frame(cx);
    });
}

/// Scrolls the Settings body (360 pt high) down until the control `id` is visible, so tests can click it.
pub fn scroll_settings_to(cx: &mut VisualTestContext, id: &'static str) {
    for _ in 0..30 {
        let shown = cx.update(|window, cx| {
            window.render_frame(cx);
            window.find(id).visible()
        });
        if shown {
            return;
        }
        let body = cx.debug_bounds("settings-body").expect("the Settings dialog is open");
        cx.simulate_event(ScrollEvent {
            position: body.center(),
            delta: ScrollDelta::Pixels(point(px(0.), px(-60.))),
            ..Default::default()
        });
    }
    panic!("{id} never scrolled into view");
}

pub fn menu_item(cx: &mut VisualTestContext, label: &str) -> Option<ElementSnapshot> {
    cx.update(|window, cx| {
        window.render_frame(cx);
        window.try_find_by_label(label)
    })
}
