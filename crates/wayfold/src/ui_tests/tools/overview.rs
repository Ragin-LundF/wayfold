//! RD-19: the Overview page. ⌘T opens it; the sidebar item and the palette turn the active tab into it.

use super::harness::{Env, dialog_open, keys, names, open, settle, settle_until};
use crate::app::actions::{CopyShelfHere, CopyToOtherPane, NewFolder, OpenInNewTab, PasteItems, Refresh, ToggleSplit};
use crate::ui::shell::workspace::Workspace;
use crate::ui::tools::overview::{TEST_GREETING, TEST_RECENT_FILES};
use gpui_kit::test::{ElementSnapshot, TestWindowExt as _};
use gpui_kit::{ElementId, Entity, SharedString, TestAppContext, VisualTestContext};
use std::path::{Path, PathBuf};
use std::time::Duration;
use wayfold_core::archive::{self, ArchiveFormat};
use wayfold_core::fs::{Mount, use_fixed_mounts};
use wayfold_core::pool::CancelToken;
use wayfold_core::tools::overview::RecentFile;

fn find(cx: &mut VisualTestContext, id: impl Into<ElementId>) -> Option<ElementSnapshot> {
    let id = id.into();
    cx.update(|window, cx| {
        window.render_frame(cx);
        window.try_find(id)
    })
}

fn click(ws: &Entity<Workspace>, cx: &mut VisualTestContext, id: impl Into<ElementId>) {
    let id = id.into();
    cx.update(|window, cx| {
        window.render_frame(cx);
        window.click(id, cx);
    });
    settle(ws, cx);
}

fn on_overview(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> bool {
    ws.read_with(cx, |w, _| w.tab().overview)
}

fn location(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> PathBuf {
    ws.read_with(cx, |w, _| w.tab().location.clone())
}

fn card_id(kind: &str, path: &Path) -> SharedString {
    format!("{kind}-{}", path.display()).into()
}

/// Waits until the Overview's card `id` is painted (its data loads on a worker).
fn wait_for_card(ws: &Entity<Workspace>, cx: &mut VisualTestContext, id: SharedString) {
    settle_until(ws, cx, &format!("card {id}"), |cx| find(cx, id.clone()).is_some());
}

fn dirs(env: &Env, names: &[&str]) -> Vec<PathBuf> {
    names
        .iter()
        .map(|n| {
            let dir = env.work().join(n);
            std::fs::create_dir(&dir).unwrap();
            dir
        })
        .collect()
}

#[gpui_kit::test]
fn rd19_cmd_t_shows_the_overview_with_visited_folders_and_a_card_click_navigates(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let [photos, music] = dirs(&env, &["photos", "music"]).try_into().unwrap();
    let (ws, cx) = open(cx, &env);
    for dir in [&photos, &music, &env.work()] {
        ws.update(cx, |w, cx| w.navigate(dir.clone(), cx));
    }
    settle(&ws, cx);
    assert!(find(cx, ("pane-items", 0usize)).is_some(), "precondition: a folder shows its footer");

    keys(&ws, cx, "cmd-t");
    assert!(on_overview(&ws, cx), "⌘T opened the Overview");
    wait_for_card(&ws, cx, card_id("jump", &photos));
    assert_eq!(find(cx, card_id("jump", &music)).and_then(|c| c.label().map(str::to_owned)).as_deref(), Some("Go to music"));
    assert_eq!(
        find(cx, ("crumbs", 0usize)).and_then(|c| c.label().map(str::to_owned)).as_deref(),
        Some("Overview"),
        "the breadcrumb names it"
    );
    assert_eq!(find(cx, "sidebar-overview").and_then(|i| i.selected()), Some(true), "the sidebar item is current");
    assert!(find(cx, ("pane-items", 0usize)).is_none(), "no footer without a file list");
    assert!(find(cx, ("view-list", 0usize)).is_none(), "no view switcher either");
    assert!(ws.read_with(cx, |w, _| w.rows().is_empty()), "no rows a command could act on");

    click(&ws, cx, card_id("jump", &photos));
    assert!(!on_overview(&ws, cx), "the click left the Overview");
    assert_eq!(location(&ws, cx), photos);
    assert_eq!(find(cx, "sidebar-overview").and_then(|i| i.selected()), Some(false));
}

#[gpui_kit::test]
fn rd19_the_sidebar_item_and_the_palette_turn_the_active_tab_into_the_overview(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt", "b.txt"]);
    let (ws, cx) = open(cx, &env);
    keys(&ws, cx, "down");
    assert!(find(cx, "selection-bar").is_some(), "precondition: a selection shows the bar");

    click(&ws, cx, "sidebar-overview");
    assert!(on_overview(&ws, cx));
    assert_eq!(ws.read_with(cx, |w, _| (w.pane().tabs.len(), w.tab().selection.is_empty())), (1, true), "the same tab, nothing selected");
    assert!(find(cx, "selection-bar").is_none(), "no selection bar on the Overview");

    ws.update(cx, |w, cx| w.navigate(env.work(), cx));
    assert!(!on_overview(&ws, cx), "navigating to the tab's own folder leaves the Overview");
    keys(&ws, cx, "cmd-k");
    cx.simulate_input("Go to Overview");
    keys(&ws, cx, "enter");
    assert!(on_overview(&ws, cx), "the palette opened it");
}

#[gpui_kit::test]
fn rd19_with_the_other_pane_on_the_overview_copy_and_move_are_disabled(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let [out] = dirs(&env, &["out"]).try_into().unwrap();
    let (ws, cx) = open(cx, &env);
    cx.dispatch_action(ToggleSplit);
    // Another folder behind the Overview, so only the Overview stops the copy.
    ws.update(cx, |w, cx| w.navigate(out, cx));
    settle(&ws, cx);
    keys(&ws, cx, "cmd-t");
    ws.update_in(cx, |w, window, cx| w.activate_pane(0, window, cx));
    keys(&ws, cx, "down");
    assert_eq!(ws.read_with(cx, |w, _| (w.active_pane, w.selected_entries().len(), w.panes[1].tab().overview)), (0, 1, true));

    assert_eq!(find(cx, "strip-copy").and_then(|b| b.disabled()), Some(true), "nowhere to copy to");
    assert_eq!(find(cx, "strip-move").and_then(|b| b.disabled()), Some(true));
    assert_eq!(find(cx, "strip-compare").and_then(|b| b.disabled()), Some(true), "no second folder to compare");
    cx.dispatch_action(CopyToOtherPane);
    settle(&ws, cx);
    assert!(!dialog_open(cx), "F5 asks nothing either");

    ws.update_in(cx, |w, window, cx| w.activate_pane(1, window, cx));
    settle(&ws, cx);
    assert_eq!(find(cx, "strip-same").and_then(|b| b.disabled()), Some(true), "the Overview has no folder to show in the other pane");
}

#[gpui_kit::test]
fn rd19_open_in_new_tab_still_opens_the_folder(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let [sub] = dirs(&env, &["sub"]).try_into().unwrap();
    let (ws, cx) = open(cx, &env);
    ws.update(cx, |w, _| w.tab_mut().select_only(&sub));

    cx.dispatch_action(OpenInNewTab);
    settle(&ws, cx);
    assert_eq!(ws.read_with(cx, |w, _| (w.pane().tabs.len(), w.tab().overview, w.tab().location.clone())), (2, false, sub));
}

#[gpui_kit::test]
fn rd19_a_recent_file_click_reveals_it_and_a_double_click_opens_it(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let [docs] = dirs(&env, &["docs"]).try_into().unwrap();
    let (note, archive) = (docs.join("note.txt"), docs.join("photos.zip"));
    std::fs::write(&note, b"n").unwrap();
    let photos = env.root.join("photos");
    std::fs::create_dir(&photos).unwrap();
    std::fs::write(photos.join("p.txt"), b"p").unwrap();
    archive::create_archive(&[photos], &archive, ArchiveFormat::Zip, false, &CancelToken::new(), &|_| {}).unwrap();
    TEST_RECENT_FILES.set(vec![RecentFile { path: note.clone(), last_used: None }, RecentFile { path: archive.clone(), last_used: None }]);
    let (ws, cx) = open(cx, &env);

    keys(&ws, cx, "cmd-t");
    wait_for_card(&ws, cx, card_id("recent-file", &note));
    click(&ws, cx, card_id("recent-file", &note));
    assert!(on_overview(&ws, cx), "a single click waits for a second one");
    cx.executor().advance_clock(Duration::from_secs(1));
    settle(&ws, cx);
    assert!(!on_overview(&ws, cx), "then the file shows in its folder");
    assert_eq!(location(&ws, cx), docs);
    assert_eq!(ws.read_with(cx, |w, _| w.selected_entries().into_iter().map(|e| e.path).collect::<Vec<_>>()), [note]);

    // An archive opens the Extract dialog: a double-click opens without any app starting.
    ws.update(cx, |w, cx| w.show_overview(cx));
    wait_for_card(&ws, cx, card_id("recent-file", &archive));
    cx.update(|window, cx| window.double_click(card_id("recent-file", &archive), cx));
    settle(&ws, cx);
    assert!(dialog_open(cx), "the double-click opened the archive");
    cx.executor().advance_clock(Duration::from_secs(1));
    settle(&ws, cx);
    assert!(on_overview(&ws, cx), "and did not reveal it afterwards");
    click(&ws, cx, "arc-extract");
    settle_until(&ws, cx, "expanded beside the archive", |_| docs.join("photos/photos/p.txt").exists());
    assert!(!env.work().join("photos").exists(), "not into the folder behind the Overview");
}

#[gpui_kit::test]
fn rd19_a_location_card_shows_the_free_space_and_navigates(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let disk = env.root.join("disk");
    std::fs::create_dir(&disk).unwrap();
    let (ws, cx) = open(cx, &env);
    let gb = 1_000_000_000;
    ws.update(cx, |w, _| {
        w.volumes.push(Mount {
            path: disk.clone(),
            fs_type: "apfs".into(),
            source: "/dev/disk9".into(),
            local: true,
            user_visible: true,
            ejectable: false,
            free: Some(250 * gb),
            total: Some(1000 * gb),
        })
    });

    keys(&ws, cx, "cmd-t");
    let id = card_id("overview-vol", &disk);
    let card = find(cx, id.clone()).expect("the volume has a card");
    assert_eq!(card.label(), Some("Go to disk, 250.00 GB free of 1000.00 GB"));
    click(&ws, cx, id);
    assert_eq!((on_overview(&ws, cx), location(&ws, cx)), (false, disk));
}

fn list_focused(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> bool {
    let list = ws.read_with(cx, |w, _| w.pane_focus[w.active_pane].clone());
    cx.update(|window, _| list.is_focused(window))
}

fn searching(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> bool {
    ws.read_with(cx, |w, _| w.search.active_for(w.tab().id))
}

#[gpui_kit::test]
fn rd19_a_filter_search_tag_filter_or_folder_search_started_on_the_overview_shows_its_folder(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt", "b.txt"]);
    let (ws, cx) = open(cx, &env);

    keys(&ws, cx, "cmd-t");
    ws.update(cx, |w, cx| {
        w.search.scope = crate::ui::browser::search::Scope::Filter;
        crate::ui::browser::search::run_search(w, "a".into(), cx);
    });
    settle(&ws, cx);
    assert!(!on_overview(&ws, cx), "the filter shows its folder");
    assert_eq!(names(&ws, cx), ["a.txt"], "filtered");

    let starts: [fn(&mut Workspace, &mut gpui_kit::Context<Workspace>); 2] = [
        |w, cx| w.toggle_tag_filter("Blue", cx),
        |w, cx| {
            w.search.scope = crate::ui::browser::search::Scope::Recursive;
            crate::ui::browser::search::run_search(w, "a".into(), cx);
        },
    ];
    for start in starts {
        ws.update(cx, |w, cx| w.show_overview(cx));
        ws.update(cx, start);
        settle(&ws, cx);
        assert!(!on_overview(&ws, cx) && searching(&ws, cx), "the results show in place of the Overview");
    }
}

#[gpui_kit::test]
fn rd19_back_on_the_overview_shows_the_folder_behind_it(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let (ws, cx) = open(cx, &env);

    keys(&ws, cx, "cmd-t");
    assert_eq!(find(cx, ("back", 0usize)).and_then(|b| b.disabled()), None, "a fresh Overview tab can go back");
    assert_eq!(find(cx, ("fwd", 0usize)).and_then(|b| b.disabled()), Some(true));
    click(&ws, cx, ("back", 0usize));
    assert_eq!((on_overview(&ws, cx), location(&ws, cx)), (false, env.work()));
    assert_eq!(names(&ws, cx), ["a.txt"]);
    assert_eq!(find(cx, ("back", 0usize)).and_then(|b| b.disabled()), Some(true), "no history before the folder");
    assert_eq!(find(cx, ("fwd", 0usize)).and_then(|b| b.disabled()), Some(true), "the Overview is no step to go forward to");
}

#[gpui_kit::test]
fn rd19_a_focused_card_that_goes_with_the_overview_hands_the_focus_to_the_list(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let [sub] = dirs(&env, &["sub"]).try_into().unwrap();
    let (ws, cx) = open(cx, &env);
    ws.update(cx, |w, cx| w.navigate(sub.clone(), cx));
    ws.update(cx, |w, cx| w.navigate(env.work(), cx));
    // The newest visit comes first, so Tab from the list reaches this card first.
    let card = card_id("jump", &env.work());

    for leave in ["cmd-w", "ctrl-tab"] {
        keys(&ws, cx, "cmd-t");
        wait_for_card(&ws, cx, card.clone());
        keys(&ws, cx, "tab");
        assert_eq!(find(cx, card.clone()).and_then(|c| c.focused()), Some(true), "precondition: Tab reached the card");

        keys(&ws, cx, leave);
        assert!(!on_overview(&ws, cx), "{leave} left the Overview");
        assert!(list_focused(&ws, cx), "after {leave} the list has the focus, not nothing");
        keys(&ws, cx, "down");
        assert!(find(cx, "selection-bar").is_some(), "after {leave} the list takes keys");
        keys(&ws, cx, "escape");
    }
}

#[gpui_kit::test]
fn rd19_new_folder_paste_and_shelf_copy_show_the_folder_behind_the_overview(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let [src] = dirs(&env, &["src"]).try_into().unwrap();
    let (pasted, shelved) = (src.join("p.txt"), src.join("s.txt"));
    std::fs::write(&pasted, b"p").unwrap();
    std::fs::write(&shelved, b"s").unwrap();
    let (ws, cx) = open(cx, &env);

    keys(&ws, cx, "cmd-t");
    cx.dispatch_action(NewFolder);
    settle_until(&ws, cx, "New Folder dialog", dialog_open);
    assert!(!on_overview(&ws, cx), "the folder behind the overview shows");
    keys(&ws, cx, "enter");
    settle_until(&ws, cx, "the new folder is made in view", |_| env.work().join("untitled folder").is_dir());
    crate::ui_tests::fileops::file_commands::finish_dialog_exit(cx);

    wayfold_core::platform::clipboard::write_file_urls(std::slice::from_ref(&pasted));
    ws.update(cx, |w, cx| w.show_overview(cx));
    cx.dispatch_action(PasteItems);
    assert!(!on_overview(&ws, cx), "Paste shows the folder it pastes into");
    settle_until(&ws, cx, "pasted", |_| env.work().join("p.txt").exists());

    cx.update(|_, cx| crate::ui::stack::shelf::update_shelf(cx, |s| _ = s.add([&shelved])));
    ws.update(cx, |w, cx| w.show_overview(cx));
    cx.dispatch_action(CopyShelfHere);
    assert!(!on_overview(&ws, cx), "Shelf: Copy Here shows the folder it copies into");
    settle_until(&ws, cx, "shelf copied", |_| env.work().join("s.txt").exists());
}

#[gpui_kit::test]
fn rd19_the_overview_data_goes_when_no_pane_shows_it_and_refresh_loads_it_again(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let [sub] = dirs(&env, &["sub"]).try_into().unwrap();
    let (ws, cx) = open(cx, &env);
    let loaded = |ws: &Entity<Workspace>, cx: &mut VisualTestContext| ws.read_with(cx, |w, _| w.overview.jobs.is_some());

    keys(&ws, cx, "cmd-t");
    assert!(loaded(&ws, cx));
    ws.update(cx, |w, cx| w.navigate(env.work(), cx));
    assert!(!loaded(&ws, cx), "leaving the Overview drops its data and jobs");

    // A folder visited while no Overview shows appears after ⌘R on the next one.
    ws.update(cx, |w, cx| w.show_overview(cx));
    ws.update(cx, |w, _| w.prefs.recents.insert(0, sub.clone()));
    settle(&ws, cx);
    assert!(find(cx, card_id("jump", &sub)).is_none(), "precondition: loaded before the visit");
    cx.dispatch_action(Refresh);
    wait_for_card(&ws, cx, card_id("jump", &sub));
}

#[gpui_kit::test]
fn rd19_a_folder_on_a_network_share_is_shown_unchecked(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let share = env.root.join("nasshare");
    let gone = share.join("gone");
    std::fs::create_dir_all(&gone).unwrap();
    // The mount table is process-wide: Env's lock keeps other UI tests out while it is fixed.
    struct KernelMounts;
    impl Drop for KernelMounts {
        fn drop(&mut self) {
            use_fixed_mounts(None);
        }
    }
    let mount = |path: PathBuf, local| Mount {
        path,
        fs_type: "x".into(),
        source: String::new(),
        local,
        user_visible: false,
        ejectable: false,
        free: None,
        total: None,
    };
    use_fixed_mounts(Some(vec![mount("/".into(), true), mount(share.clone(), false)]));
    let _reset = KernelMounts;
    let local_gone = dirs(&env, &["local-gone"]).remove(0);
    let (ws, cx) = open(cx, &env);
    for dir in [&gone, &local_gone, &env.work()] {
        ws.update(cx, |w, cx| w.navigate(dir.clone(), cx));
    }
    settle(&ws, cx);
    std::fs::remove_dir(&gone).unwrap();
    std::fs::remove_dir(&local_gone).unwrap();

    keys(&ws, cx, "cmd-t");
    wait_for_card(&ws, cx, card_id("jump", &gone));
    assert!(find(cx, card_id("jump", &local_gone)).is_none(), "a gone local folder is left out");
}

#[gpui_kit::test]
fn nw03_the_overview_greets_by_time_of_day_and_first_name(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let (ws, cx) = open(cx, &env);
    keys(&ws, cx, "cmd-t");
    let greeting = |ws: &Entity<Workspace>, cx: &mut VisualTestContext| {
        ws.update(cx, |_, cx| cx.notify());
        let heading = find(cx, ("overview-greeting", 0usize)).expect("the Overview has a greeting");
        assert_eq!(heading.role(), Some(gpui_kit::Role::Heading));
        heading.label().map(str::to_owned).unwrap_or_default()
    };
    let shown = greeting(&ws, cx);
    assert!(shown.starts_with("Good "), "the clock's hour: {shown}");

    TEST_GREETING.set(Some((9, Some("Ada"))));
    assert_eq!(greeting(&ws, cx), "Good morning, Ada");
    TEST_GREETING.set(Some((20, None)));
    assert_eq!(greeting(&ws, cx), "Good evening", "the hour is read at each render; no name, no comma");
}
