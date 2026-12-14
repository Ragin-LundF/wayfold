//! U29 (spec 07, Should): every action bound in `bind_keys` is reachable from the keyboard focus and
//! runs on a fixture tree without a panic (catches the re-entrant `update` class of bug broadly).

use super::harness::{Env, dialog_open, open, settle, settle_until};
use crate::app::actions::FocusPath;
use crate::ui::shell::workspace::Workspace;
use gpui_kit::component::WindowExt as _;
use gpui_kit::{Action, Entity, TestAppContext, VisualTestContext};
use std::ffi::OsString;
use std::panic::AssertUnwindSafe;
use wayfold_core::fs::Mount;
use wayfold_core::ops::{self, UndoAction};

/// Bound actions that are checked for reachability but not run: they leave the test sandbox.
/// Handled by an app-level listener (`windows::init`), so it runs with any focus, even no window.
const APP_LEVEL: [&str; 3] = ["wayfold::NewWindow", "wayfold::MinimizeWindow", "wayfold::ToggleFullScreen"];

const NOT_RUN: [(&str, &str); 3] = [
    ("wayfold::OpenItems", "opens files with their default macOS app"),
    ("wayfold::Quit", "quits the test app"),
    ("wayfold::MinimizeWindow", "the test platform's minimize is unimplemented"),
];

#[gpui_kit::test]
fn u29_every_bound_action_is_reachable_and_runs_without_a_panic(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt", "b.md"]);
    let work = env.work();
    std::fs::create_dir(work.join("sub")).unwrap();
    std::fs::write(work.join("sub/c.txt"), b"c").unwrap();
    // Precondition before anything destructive runs: Trash goes to the test trash.
    let probe = env.root.join("home/probe.txt");
    std::fs::write(&probe, b"x").unwrap();
    let (_, Some(UndoAction::Trashed(items))) = ops::trash(&[probe]) else { panic!("trash returned another undo action") };
    let test_trash = env.root.join("data/test-trash");
    assert!(items[0].trashed.starts_with(&test_trash), "trashed to {}", items[0].trashed.display());

    let trashed = || test_trash.read_dir().map(|d| d.count()).unwrap_or(0);

    let (ws, cx) = open(cx, &env);
    // App-level handlers (New Window) live in `windows::init`, as in `main`.
    cx.update(|_, cx| crate::ui::shell::windows::init(cx));
    let _shells = ShellGuard::new(ws.clone(), cx);
    let mut actions: Vec<Box<dyn Action>> = cx.update(|_, cx| {
        cx.key_bindings()
            .borrow()
            .bindings()
            .filter(|b| b.action().name().starts_with("wayfold::"))
            .map(|b| b.action().boxed_clone())
            .collect()
    });
    let mut seen = std::collections::HashSet::new();
    actions.retain(|a| seen.insert(a.name()));
    assert!(actions.len() > 50, "only {} bound actions found", actions.len());

    for action in actions {
        let name = action.name();
        // Bound only inside an ejectable volume: the work folder becomes one (the eject goes to the test seam).
        if name == "wayfold::EjectVolume" {
            ws.update(cx, |w, _| {
                w.volumes.push(Mount {
                    path: work.clone(),
                    fs_type: "smbfs".into(),
                    source: "//nas/work".into(),
                    local: false,
                    user_visible: true,
                    ejectable: true,
                    free: None,
                    total: None,
                })
            });
        }
        // Each action starts from the work folder with its first row selected, the browser focused and the sidebar shown.
        ws.update_in(cx, |w, window, cx| {
            w.update_prefs(cx, |p| p.sidebar_hidden = false);
            w.navigate(work.clone(), cx);
            if let Some(first) = w.rows().first().map(|e| e.path.clone()) {
                w.tab_mut().select_only(&first);
            }
            w.focus_browser(window, cx);
        });
        settle(&ws, cx);
        if name == "wayfold::CompletePath" {
            cx.dispatch_action(FocusPath);
        }
        // Bound only on a focused sidebar heading; Tags has a section before and after it.
        if name == "wayfold::MoveSectionUp" || name == "wayfold::MoveSectionDown" {
            crate::ui_tests::shell::sidebar::focus_heading(cx, crate::app::settings_model::SidebarSection::Tags);
        }
        // `is_action_available` sees only the window's dispatch path, not app-level handlers.
        let app_level = APP_LEVEL.contains(&name);
        let reachable = app_level || cx.update(|window, cx| window.is_action_available(action.as_ref(), cx));
        assert!(reachable, "{name} is bound but not reachable from the keyboard focus");
        if NOT_RUN.iter().any(|(n, _)| *n == name) {
            continue;
        }
        cx.update(|window, cx| window.dispatch_action(action, cx));
        settle(&ws, cx);
        match name {
            // T-383: the name dialog opens first; closing it creates nothing.
            "wayfold::NewFolder" | "wayfold::NewFile" => assert!(dialog_open(cx), "{name} opened no name dialog"),
            "wayfold::TrashItems" => settle_until(&ws, cx, "first row in the test trash", |_| trashed() == 2),
            _ => {}
        }
        for _ in 0..5 {
            if !dialog_open(cx) {
                break;
            }
            cx.update(|window, cx| window.close_dialog(cx));
        }
        assert!(!dialog_open(cx), "dialogs left open after {name}");
    }
}

/// Points F4's shell at plain zsh and, also when the test fails, closes the shells it started and
/// restores SHELL and ZDOTDIR. Declared after the `Env`, so it is dropped while the Env lock is held.
struct ShellGuard {
    cx: TestAppContext,
    ws: Entity<Workspace>,
    saved: [(&'static str, Option<OsString>); 2],
}

impl ShellGuard {
    fn new(ws: Entity<Workspace>, cx: &VisualTestContext) -> Self {
        let saved = ["SHELL", "ZDOTDIR"].map(|k| (k, std::env::var_os(k)));
        // SAFETY: serialized by the Env lock (as in the terminal tests). ZDOTDIR would point zsh
        // at the user's real config.
        unsafe {
            std::env::set_var("SHELL", "/bin/zsh");
            std::env::remove_var("ZDOTDIR");
        }
        Self { cx: (**cx).clone(), ws, saved }
    }
}

impl Drop for ShellGuard {
    fn drop(&mut self) {
        // After a panic inside an update the app may still be leased; a second panic here must not abort.
        let _ = std::panic::catch_unwind(AssertUnwindSafe(|| {
            if let Some(term) = self.ws.read_with(&self.cx, |w, _| w.terminal.clone()) {
                term.update(&mut self.cx, |t, cx| t.close_all_sessions(cx));
                self.cx.run_until_parked();
            }
        }));
        for (key, value) in &self.saved {
            // SAFETY: still under the Env lock, see `new`.
            unsafe {
                match value {
                    Some(v) => std::env::set_var(key, v),
                    None => std::env::remove_var(key),
                }
            }
        }
    }
}
