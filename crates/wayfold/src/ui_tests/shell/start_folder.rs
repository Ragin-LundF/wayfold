//! Spec 10 T6 (R5): where Wayfold starts, and the start folder field in Settings > General.
//! Spec 10 T12/T13 (R28): a secondary window starts at a folder and saves prefs but not the session.

use super::harness::{Env, keys, settle, settle_until, start, start_with};
use crate::app::settings_model::{Settings, StartMode};
use crate::app::state::{Session, SessionPane, SessionTab, Sort, ViewMode};
use crate::ui::settings::SettingsView;
use crate::ui::shell::workspace::{FolderPref, Prefs, Start, Workspace};
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{Entity, TestAppContext, VisualTestContext};
use std::path::{Path, PathBuf};
use wayfold_core::store::storage;

/// A saved session with two panes, the second one with two tabs, all in `dir`.
fn save_session(dir: &Path) {
    let tab = || SessionTab { location: dir.to_path_buf(), view: ViewMode::List, sort: Sort::default(), color: None };
    let session = Session {
        panes: vec![SessionPane { tabs: vec![tab()], active: 0 }, SessionPane { tabs: vec![tab(), tab()], active: 1 }],
        active_pane: 1,
        filters: Default::default(),
    };
    storage::save("session", &session).unwrap();
}

fn save_start(start: StartMode, folder: &str) {
    storage::save("settings", &Settings { start, start_folder: folder.to_string(), ..Settings::default() }).unwrap();
}

/// (panes, tabs of the active pane, location of the active tab, its view)
fn layout(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> (usize, usize, PathBuf, ViewMode) {
    ws.read_with(cx, |w, _| (w.panes.len(), w.panes[w.active_pane].tabs.len(), w.tab().location.clone(), w.tab().view))
}

#[gpui_kit::test]
fn t6_folder_mode_opens_one_tab_at_the_folder_in_its_saved_view(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let work = env.work();
    save_session(&env.root.join("home"));
    let pref = FolderPref { path: work.clone(), view: ViewMode::Icons, sort: Sort::default(), all_sizes: false };
    storage::save("prefs", &Prefs { folder_views: vec![pref], ..Prefs::default() }).unwrap();
    save_start(StartMode::Folder, &work.display().to_string());

    let (ws, cx) = start(cx);
    settle(&ws, cx);
    assert_eq!(layout(&ws, cx), (1, 1, work.clone(), ViewMode::Icons), "the session is not read in folder mode");

    // Session saving goes on: the next "Reopen last session" start comes back here.
    let home = env.root.join("home");
    ws.update(cx, |w, cx| w.navigate(home.clone(), cx));
    settle_until(&ws, cx, "session saved", |_| {
        storage::load::<Session>("session").panes.first().is_some_and(|p| p.tabs.len() == 1 && p.tabs[0].location == home)
    });
}

#[gpui_kit::test]
fn t6_folder_mode_with_a_deleted_folder_opens_home(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    save_start(StartMode::Folder, &env.root.join("gone").display().to_string());

    let (ws, cx) = start(cx);
    settle(&ws, cx);
    assert_eq!(layout(&ws, cx), (1, 1, env.root.join("home"), ViewMode::List));
}

#[gpui_kit::test]
fn t6_folder_mode_naming_a_file_opens_home(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    save_start(StartMode::Folder, &env.work().join("a.txt").display().to_string());

    let (ws, cx) = start(cx);
    settle(&ws, cx);
    assert_eq!(layout(&ws, cx), (1, 1, env.root.join("home"), ViewMode::List));
}

#[gpui_kit::test]
fn t6_folder_mode_with_an_empty_folder_warns_and_opens_home(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    save_start(StartMode::Folder, "");

    let (ws, cx) = start(cx);
    settle(&ws, cx);
    assert_eq!(layout(&ws, cx), (1, 1, env.root.join("home"), ViewMode::List));

    keys(&ws, cx, "cmd-, cmd-1");
    settle(&ws, cx);
    assert!(settings_view(&ws, cx).read_with(cx, |v, _| v.start_missing()), "an empty field names no folder");
}

#[gpui_kit::test]
fn t6_home_mode_opens_home_and_external_folders_still_add_a_tab(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    save_session(&env.work());
    save_start(StartMode::Home, "");

    let (ws, cx) = start(cx);
    settle(&ws, cx);
    assert_eq!(layout(&ws, cx), (1, 1, env.root.join("home"), ViewMode::List));

    let work = env.work();
    ws.update(cx, |w, cx| w.open_external(vec![work.clone()], cx));
    settle(&ws, cx);
    assert_eq!(layout(&ws, cx), (1, 2, work, ViewMode::List), "open_external is unaffected (R5)");
}

#[gpui_kit::test]
fn t6_last_session_mode_restores_the_saved_tabs(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    save_session(&env.work());
    save_start(StartMode::LastSession, &env.root.join("home").display().to_string());

    let (ws, cx) = start(cx);
    settle(&ws, cx);
    assert_eq!(layout(&ws, cx), (2, 2, env.work(), ViewMode::List));
}

fn settings_view(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> Entity<SettingsView> {
    ws.read_with(cx, |w, _| w.dialog_view.as_ref().and_then(|v| v.upgrade()))
        .and_then(|v| v.downcast::<SettingsView>().ok())
        .expect("the dialog shows a SettingsView")
}

fn shown(cx: &mut VisualTestContext, id: &'static str) -> bool {
    cx.update(|window, cx| {
        window.render_frame(cx);
        window.try_find(id).is_some()
    })
}

#[gpui_kit::test]
fn t6_start_folder_field_saves_every_change_and_warns_about_a_missing_folder(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let (ws, cx) = start(cx);
    keys(&ws, cx, "cmd-, cmd-1");
    assert!(!shown(cx, "settings-start-choose"), "the folder row shows only for \"A folder\"");

    cx.update(|window, cx| window.click("settings-start-folder", cx));
    settle(&ws, cx);
    assert!(shown(cx, "settings-start-choose"));
    assert_eq!(cx.read(|cx| cx.global::<Settings>().start), StartMode::Folder);

    let view = settings_view(&ws, cx);
    let set_text = |text: String, cx: &mut VisualTestContext| {
        let input = view.read_with(cx, |v, _| v.start_input());
        input.update_in(cx, |i, window, cx| i.set_value(text, window, cx));
    };
    let missing = env.root.join("gone").display().to_string();
    set_text(missing.clone(), cx);
    settle_until(&ws, cx, "warning shown", |cx| view.read_with(cx, |v, _| v.start_missing()));
    settle_until(&ws, cx, "missing folder saved", |_| storage::load::<Settings>("settings").start_folder == missing);

    set_text("~/../work".to_string(), cx);
    settle_until(&ws, cx, "warning gone", |cx| !view.read_with(cx, |v, _| v.start_missing()));
    assert_eq!(cx.read(|cx| cx.global::<Settings>().start_folder.clone()), "~/../work");
}

#[gpui_kit::test]
fn t12_folder_start_opens_one_tab_at_the_folder_whatever_the_start_setting(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    save_session(&env.root.join("home"));
    for mode in [StartMode::LastSession, StartMode::Home] {
        save_start(mode, "");
        let (ws, vcx) = start_with(cx, Start::Folder(env.work()));
        settle(&ws, vcx);
        assert_eq!(layout(&ws, vcx), (1, 1, env.work(), ViewMode::List), "start mode {mode:?}");
    }
}

#[gpui_kit::test]
fn t12_secondary_window_saves_prefs_but_not_the_session(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let (ws, cx) = start_with(cx, Start::Folder(env.work()));
    settle(&ws, cx);

    // Navigating saves the recents; a primary window would save the session in the same job, first.
    let home = env.root.join("home");
    ws.update(cx, |w, cx| w.navigate(home.clone(), cx));
    settle_until(&ws, cx, "prefs saved", |_| storage::load::<Prefs>("prefs").recents.first() == Some(&home));
    assert!(!env.root.join("data/session.json").exists(), "session.json written");
}
