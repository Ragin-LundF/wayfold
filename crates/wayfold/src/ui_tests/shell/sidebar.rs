//! Spec 10 T18/T19: the "Show recent folders" setting and the sidebar sections' order and
//! collapsed state (click, keyboard, heading menu, drag), kept in `settings.json`. T-251: the
//! CLOUD section. RD-05: hiding and showing the whole sidebar.

use super::harness::{Env, dialog_open, keys, menu_item, open, scroll_settings_to, settle, settle_until};
use crate::app::actions::{AddFavorite, ToggleSidebar, palette_commands, set_menus};
use crate::app::settings_model::{Settings, SidebarSection};
use crate::ui::shell::chrome::label_section_heading;
use crate::ui::shell::theme::default_sidebar_w;
use crate::ui::shell::workspace::{Prefs, Workspace};
use crate::ui_tests::settings::tabs::saved_settings_match;
use SidebarSection::{Cloud, Favorites, Locations, Network, Recent, Tags};
use gpui_kit::test::{ElementSnapshot, TestWindowExt as _};
use gpui_kit::{Action as _, Bounds, Entity, Modifiers, OwnedMenuItem, Pixels, TestAppContext, VisualTestContext, px, size};
use wayfold_core::store::storage;

fn heading(cx: &mut VisualTestContext, section: SidebarSection) -> Option<ElementSnapshot> {
    cx.update(|window, cx| {
        window.render_frame(cx);
        window.try_find(format!("sidebar-heading-{}", section.name()))
    })
}

/// The shown section headings, top to bottom.
fn shown_sections(cx: &mut VisualTestContext) -> Vec<SidebarSection> {
    let mut shown: Vec<(SidebarSection, f32)> =
        SidebarSection::ALL.into_iter().filter_map(|s| heading(cx, s).map(|h| (s, f32::from(h.bounds().origin.y)))).collect();
    shown.sort_by(|a, b| a.1.total_cmp(&b.1));
    shown.into_iter().map(|(s, _)| s).collect()
}

fn heading_label(cx: &mut VisualTestContext, section: SidebarSection) -> String {
    heading(cx, section).and_then(|h| h.label().map(str::to_owned)).expect("heading is shown")
}

fn add_favorite_shown(cx: &mut VisualTestContext) -> bool {
    cx.update(|window, cx| window.render_frame(cx));
    cx.debug_bounds("fav-add").is_some()
}

fn click(ws: &Entity<Workspace>, cx: &mut VisualTestContext, id: String) {
    cx.update(|window, cx| window.click(id, cx));
    settle(ws, cx);
}

fn heading_menu(ws: &Entity<Workspace>, cx: &mut VisualTestContext, section: SidebarSection, choice: &str) {
    cx.update(|window, cx| window.right_click(format!("sidebar-heading-{}", section.name()), cx));
    settle(ws, cx);
    let item = menu_item(cx, choice).unwrap_or_else(|| panic!("{choice} is in the menu of {section:?}"));
    cx.simulate_click(item.bounds().center(), Modifiers::none());
    settle(ws, cx);
}

#[gpui_kit::test]
fn t18_recent_folders_setting_hides_and_shows_the_section_and_is_saved(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let (ws, cx) = open(cx, &env);
    assert!(heading(cx, Recent).is_some(), "the opened folder is a recent one");

    keys(&ws, cx, "cmd-, cmd-1");
    scroll_settings_to(cx, "settings-recent-folders");
    click(&ws, cx, "settings-recent-folders".into());
    assert!(heading(cx, Recent).is_none(), "off hides RECENT");
    saved_settings_match(&ws, cx, |s| !s.show_recent_folders);
    assert!(ws.read_with(cx, |w, _| w.prefs.recents.contains(&env.work())), "recents are still recorded");

    click(&ws, cx, "settings-recent-folders".into());
    assert!(heading(cx, Recent).is_some(), "on shows RECENT again");
    saved_settings_match(&ws, cx, |s| s.show_recent_folders);
}

#[gpui_kit::test]
fn t19_a_heading_click_collapses_and_expands_its_section(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let (ws, cx) = open(cx, &env);
    assert_eq!(heading_label(cx, Favorites), label_section_heading(Favorites, false));
    assert!(add_favorite_shown(cx));

    click(&ws, cx, "sidebar-heading-Favorites".into());
    assert_eq!(heading_label(cx, Favorites), label_section_heading(Favorites, true));
    assert!(!add_favorite_shown(cx), "a collapsed section shows only its heading");
    saved_settings_match(&ws, cx, |s| s.sidebar_collapsed == [Favorites]);

    click(&ws, cx, "sidebar-heading-Favorites".into());
    assert_eq!(heading_label(cx, Favorites), label_section_heading(Favorites, false));
    assert!(add_favorite_shown(cx));
}

pub(in crate::ui_tests) fn focus_heading(cx: &mut VisualTestContext, section: SidebarSection) {
    for _ in 0..200 {
        if heading(cx, section).and_then(|h| h.focused()) == Some(true) {
            return;
        }
        cx.update(|window, cx| window.focus_next(cx));
    }
    panic!("the {section:?} heading takes keyboard focus");
}

fn press(ws: &Entity<Workspace>, cx: &mut VisualTestContext, key: &str) {
    cx.update(|window, cx| window.press(key, cx));
    settle(ws, cx);
}

fn hide_recent(ws: &Entity<Workspace>, cx: &mut VisualTestContext, hidden: bool) {
    cx.update(|_, cx| Settings::update(cx, |s| s.show_recent_folders = !hidden));
    settle(ws, cx);
}

#[gpui_kit::test]
fn t19_space_and_return_on_a_focused_heading_toggle_it(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let (ws, cx) = open(cx, &env);
    focus_heading(cx, Tags);

    press(&ws, cx, "space");
    assert_eq!(heading_label(cx, Tags), label_section_heading(Tags, true));
    press(&ws, cx, "enter");
    assert_eq!(heading_label(cx, Tags), label_section_heading(Tags, false));
}

#[gpui_kit::test]
fn t19_option_up_and_down_on_a_focused_heading_move_it_among_the_shown_sections(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let (ws, cx) = open(cx, &env);
    hide_recent(&ws, cx, true);
    focus_heading(cx, Tags);

    press(&ws, cx, "alt-up");
    assert_eq!(shown_sections(cx), [Tags, Favorites, Locations, Network]);
    press(&ws, cx, "alt-up");
    assert_eq!(shown_sections(cx), [Tags, Favorites, Locations, Network], "the first section stays first");

    focus_heading(cx, Tags);
    press(&ws, cx, "alt-down");
    press(&ws, cx, "alt-down");
    assert_eq!(shown_sections(cx), [Favorites, Locations, Tags, Network]);
    saved_settings_match(&ws, cx, |s| s.sidebar_order == [Favorites, Cloud, Recent, Locations, Tags, Network]);
}

#[gpui_kit::test]
fn t19_heading_menu_moves_sections_among_the_shown_ones_and_collapses(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let (ws, cx) = open(cx, &env);
    assert_eq!(shown_sections(cx), [Favorites, Recent, Tags, Locations, Network]);

    heading_menu(&ws, cx, Tags, "Move Up");
    assert_eq!(shown_sections(cx), [Favorites, Tags, Recent, Locations, Network]);
    heading_menu(&ws, cx, Favorites, "Move Down");
    assert_eq!(shown_sections(cx), [Tags, Favorites, Recent, Locations, Network]);

    cx.update(|window, cx| window.right_click("sidebar-heading-Tags", cx));
    settle(&ws, cx);
    assert!(menu_item(cx, "Move Up").is_none(), "the first section has no Move Up");
    keys(&ws, cx, "escape");

    heading_menu(&ws, cx, Network, "Collapse");
    assert_eq!(heading_label(cx, Network), label_section_heading(Network, true));
    heading_menu(&ws, cx, Network, "Expand");
    assert_eq!(heading_label(cx, Network), label_section_heading(Network, false));
}

#[gpui_kit::test]
fn t19_with_recent_hidden_move_down_skips_it_and_the_stored_order_keeps_it(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let (ws, cx) = open(cx, &env);
    hide_recent(&ws, cx, true);

    heading_menu(&ws, cx, Favorites, "Move Down");

    assert_eq!(shown_sections(cx), [Tags, Favorites, Locations, Network]);
    saved_settings_match(&ws, cx, |s| s.sidebar_order == [Cloud, Recent, Tags, Favorites, Locations, Network]);
}

#[gpui_kit::test]
fn t19_a_collapsed_recent_section_stays_collapsed_after_hiding_and_showing_it(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let (ws, cx) = open(cx, &env);
    click(&ws, cx, "sidebar-heading-Recent".into());

    hide_recent(&ws, cx, true);
    assert!(heading(cx, Recent).is_none());
    hide_recent(&ws, cx, false);

    assert_eq!(heading_label(cx, Recent), label_section_heading(Recent, true));
}

#[gpui_kit::test]
fn t19_dragging_a_heading_onto_another_section_moves_it_there(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let (ws, cx) = open(cx, &env);
    let from = heading(cx, Network).unwrap().bounds().center();
    let to = heading(cx, Favorites).unwrap().bounds().center();

    cx.update(|window, cx| window.drag(from, to, cx));
    settle(&ws, cx);

    assert_eq!(shown_sections(cx), [Network, Favorites, Recent, Tags, Locations]);
}

#[gpui_kit::test]
fn t19_order_and_collapsed_sections_survive_a_restart(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let (ws, vcx) = open(cx, &env);
    heading_menu(&ws, vcx, Locations, "Move Up");
    click(&ws, vcx, "sidebar-heading-Network".into());
    saved_settings_match(&ws, vcx, |s| {
        s.sidebar_order == [Favorites, Cloud, Recent, Locations, Tags, Network] && s.sidebar_collapsed == [Network]
    });

    let (_ws, cx) = open(cx, &env);
    assert_eq!(shown_sections(cx), [Favorites, Recent, Locations, Tags, Network]);
    assert_eq!(heading_label(cx, Network), label_section_heading(Network, true));
}

#[gpui_kit::test]
fn t19_sections_missing_from_the_stored_order_show_after_their_default_predecessor_and_unknown_ones_are_ignored(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    std::fs::write(
        env.root.join("data/settings.json"),
        r#"{"light_theme":false,"sidebar_order":["network","clipboard","tags","network"],"sidebar_collapsed":["clipboard","tags"]}"#,
    )
    .unwrap();
    let (_ws, cx) = open(cx, &env);

    assert!(!cx.read(|cx| cx.global::<Settings>().theme.is_light()), "an unknown section does not break the file");
    // Favorites has no predecessor, so it goes first; Recent follows (hidden) Cloud; Locations follows Tags.
    assert_eq!(shown_sections(cx), [Favorites, Recent, Network, Tags, Locations]);
    assert_eq!(heading_label(cx, Tags), label_section_heading(Tags, true));
}

#[gpui_kit::test]
fn t251_cloud_section_lists_the_cloud_drives_and_a_click_opens_one(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    // An order saved by 0.1.0, which had no CLOUD section.
    std::fs::write(env.root.join("data/settings.json"), r#"{"sidebar_order":["favorites","recent","tags","locations","network"]}"#)
        .unwrap();
    let storage = env.root.join("home/Library/CloudStorage");
    let drive = storage.join("GoogleDrive-a@example.com");
    std::fs::create_dir_all(&drive).unwrap();
    std::fs::create_dir_all(storage.join("Dropbox")).unwrap();
    let (ws, cx) = open(cx, &env);
    // Plain divs are not test-observed: find the rows by debug selector (`debug_bounds` wants 'static).
    let bounds = |cx: &mut VisualTestContext, path: &std::path::Path| {
        cx.update(|window, cx| window.render_frame(cx));
        cx.debug_bounds(format!("cloud-{}", path.display()).leak())
    };
    settle_until(&ws, cx, "the cloud drives are listed", |cx| bounds(cx, &drive).is_some());

    assert_eq!(shown_sections(cx), [Favorites, Cloud, Recent, Tags, Locations, Network]);
    assert!(bounds(cx, &storage.join("Dropbox")).is_some());

    let row = bounds(cx, &drive).expect("Google Drive row");
    cx.simulate_click(row.center(), Modifiers::none());
    settle_until(&ws, cx, "the drive opens", |cx| ws.read_with(cx, |w, _| w.tab().location == drive));
}

#[gpui_kit::test]
fn t251_cloud_section_is_hidden_without_cloud_drives(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    std::fs::create_dir_all(env.root.join("home/Library/CloudStorage/Dropbox")).unwrap();
    let (ws, cx) = open(cx, &env);
    settle_until(&ws, cx, "the drive is listed", |cx| heading(cx, Cloud).is_some());
    // The drive was disconnected: the next refresh finds none.
    ws.update(cx, |w, cx| {
        w.clouds.clear();
        cx.notify();
    });
    settle(&ws, cx);
    assert!(heading(cx, Cloud).is_none(), "an empty Cloud section is hidden");
}

#[gpui_kit::test]
fn nw101_escape_in_the_remove_favorite_alert_keeps_the_favorite(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let (ws, cx) = open(cx, &env);
    cx.dispatch_action(AddFavorite);
    let kept = vec![env.root.join("home"), env.work()];
    settle_until(&ws, cx, "favorite saved", |_| storage::load::<Prefs>("prefs").favorites == kept);
    let saved = std::fs::read(env.root.join("data/prefs.json")).unwrap();

    cx.update(|window, cx| window.render_frame(cx));
    let x = cx.debug_bounds(format!("fav-rm-{}", env.work().display()).leak()).expect("the x is painted").center();
    cx.simulate_click(x, Modifiers::none());
    settle(&ws, cx);
    assert!(dialog_open(cx));
    cx.simulate_click(x, Modifiers::none());
    settle(&ws, cx);
    press(&ws, cx, "escape");
    cx.run_until_parked();

    assert!(!dialog_open(cx), "one Escape closes the only alert");
    assert_eq!(ws.read_with(cx, |w, _| w.prefs.favorites.clone()), kept);
    assert_eq!(std::fs::read(env.root.join("data/prefs.json")).unwrap(), saved, "prefs.json is untouched");
}

/// TH-17 F4: the hover-only x has a way without the pointer: the favourite's context menu asks the same question.
#[gpui_kit::test]
fn th17_the_favorite_menu_removes_the_favorite(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let (ws, cx) = open(cx, &env);
    cx.dispatch_action(AddFavorite);
    let home = env.root.join("home");
    assert_eq!(ws.read_with(cx, |w, _| w.prefs.favorites.clone()), [home.clone(), env.work()]);

    cx.update(|window, cx| {
        window.render_frame(cx);
        window.right_click(format!("fav-{}", env.work().display()), cx);
    });
    settle(&ws, cx);
    let item = menu_item(cx, "Remove from Favorites").expect("the favourite's menu offers Remove from Favorites");
    cx.simulate_click(item.bounds().center(), Modifiers::none());
    settle(&ws, cx);
    assert!(dialog_open(cx), "the menu asks first, as the x does");
    keys(&ws, cx, "enter");
    assert_eq!(ws.read_with(cx, |w, _| w.prefs.favorites.clone()), [home]);
    assert!(env.work().exists(), "the folder is kept");
}

fn sidebar_shown(cx: &mut VisualTestContext) -> bool {
    cx.update(|window, cx| window.render_frame(cx));
    cx.debug_bounds("sidebar-pane").is_some()
}

fn list_focused(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> bool {
    ws.update_in(cx, |w, window, _| w.pane_focus[w.active_pane].is_focused(window))
}

fn row_bounds(cx: &mut VisualTestContext) -> Bounds<Pixels> {
    cx.update(|window, cx| window.render_frame(cx));
    cx.debug_bounds("list-row-a.txt").expect("the row is drawn")
}

#[gpui_kit::test]
fn rd05_toggle_sidebar_hides_and_shows_it_widens_the_panes_and_keeps_collapsed_sections(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let (ws, cx) = open(cx, &env);
    click(&ws, cx, "sidebar-heading-Recent".into());
    let beside_sidebar = row_bounds(cx);

    cx.dispatch_action(ToggleSidebar);
    settle(&ws, cx);
    assert!(!sidebar_shown(cx));
    assert!(cx.debug_bounds("sidebar-resize").is_none(), "no resize handle without a sidebar");
    let full_width = row_bounds(cx);
    let sidebar_w = px(default_sidebar_w(cx.update(|window, _| window.viewport_size().width.to_f64() as f32)));
    assert_eq!(full_width.left(), beside_sidebar.left() - sidebar_w, "the pane starts at the window edge");
    assert_eq!(full_width.size.width, beside_sidebar.size.width + sidebar_w, "the pane takes the sidebar's room");

    cx.dispatch_action(ToggleSidebar);
    settle(&ws, cx);
    assert!(sidebar_shown(cx));
    assert_eq!(row_bounds(cx), beside_sidebar);
    assert_eq!(heading_label(cx, Recent), label_section_heading(Recent, true), "a collapsed section stays collapsed");
}

#[gpui_kit::test]
fn rd05_a_hidden_sidebar_survives_a_reopen_and_takes_no_room_in_a_narrow_window(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let (ws, vcx) = open(cx, &env);
    keys(&ws, vcx, "cmd-ctrl-s");
    settle_until(&ws, vcx, "hidden sidebar saved", |_| storage::load::<Prefs>("prefs").sidebar_hidden);

    let (reopened, cx) = open(cx, &env);
    assert!(!sidebar_shown(cx));
    cx.simulate_resize(size(px(800.), px(600.)));
    assert!(!sidebar_shown(cx), "narrow windows do not bring back the slim sidebar");
    assert_eq!(reopened.read_with(cx, |w, _| w.browser_area_width(800.)), 800.);
}

#[gpui_kit::test]
fn rd05_hiding_the_sidebar_from_a_focused_heading_keeps_the_keyboard_working(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let (ws, cx) = open(cx, &env);
    focus_heading(cx, Tags);

    keys(&ws, cx, "cmd-ctrl-s");
    assert!(!sidebar_shown(cx));
    assert!(list_focused(&ws, cx), "the focus moved to the file list instead of vanishing with the sidebar");
    keys(&ws, cx, "cmd-ctrl-s");
    assert!(sidebar_shown(cx));

    keys(&ws, cx, "cmd-ctrl-s");
    assert!(list_focused(&ws, cx), "hiding with the focus in the list leaves it there");
}

#[gpui_kit::test]
fn rd05_a_sidebar_hidden_in_another_window_gives_up_the_focus_here_too(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let (first, cx) = open(cx, &env);
    cx.update(|_, cx| crate::ui::shell::windows::init(cx));
    let (handle, second) = cx.update(|_, cx| crate::ui::shell::windows::open_main_window(cx, crate::ui::shell::workspace::Start::Restore));
    let mut second_cx = VisualTestContext::from_window(handle, cx);
    focus_heading(&mut second_cx, Tags);

    first.update_in(cx, |w, window, cx| w.toggle_sidebar(window, cx));
    second_cx.run_until_parked();
    assert!(second.read_with(&second_cx, |w, _| w.prefs.sidebar_hidden), "the prefs reached the second window");
    assert!(list_focused(&second, &mut second_cx), "the second window's focus left its hidden sidebar");
}

#[gpui_kit::test]
fn rd05_toggle_sidebar_is_in_the_view_menu_and_the_palette(cx: &mut TestAppContext) {
    cx.update(set_menus);
    let menus = cx.update(|cx| cx.get_menus()).expect("menus set");
    let view = menus.iter().find(|m| m.name == "View").expect("View menu");
    let in_view =
        view.items.iter().any(|item| matches!(item, OwnedMenuItem::Action { action, .. } if action.name() == ToggleSidebar.name()));
    assert!(in_view);
    assert!(palette_commands().iter().any(|(label, a)| *label == "Toggle Sidebar" && a.name() == ToggleSidebar.name()));
}

fn label_of(cx: &mut VisualTestContext, id: &'static str) -> Option<String> {
    cx.update(|window, cx| {
        window.render_frame(cx);
        window.try_find(id).and_then(|e| e.label().map(str::to_owned))
    })
}

fn shown_dialog<V: 'static>(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> Option<Entity<V>> {
    ws.read_with(cx, |w, _| w.dialog_view.as_ref().and_then(|v| v.upgrade())).and_then(|v| v.downcast::<V>().ok())
}

#[gpui_kit::test]
fn th11_home_is_the_row_under_overview_and_not_repeated_in_favorites(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let (ws, cx) = open(cx, &env);
    let home = ws.update(cx, |w, cx| {
        let home = w.home.clone();
        w.update_prefs(cx, |p| p.favorites = vec![home.clone(), env.work()]);
        home
    });
    settle(&ws, cx);
    let fav = |p: &std::path::Path| format!("fav-{}", p.display()).leak() as &'static str;
    assert!(cx.update(|window, cx| {
        window.render_frame(cx);
        window.try_find(fav(&home)).is_none() && window.try_find(fav(&env.work())).is_some()
    }));
    let y = |cx: &mut VisualTestContext, id: &'static str| cx.update(|window, _| window.try_find(id).map(|e| e.bounds().origin.y));
    let (overview, home_row) = (y(cx, "sidebar-overview").expect("Overview shown"), y(cx, "sidebar-home").expect("Home shown"));
    assert!(overview < home_row, "Overview, then Home");

    click(&ws, cx, "sidebar-home".into());
    assert_eq!(ws.read_with(cx, |w, _| w.tab().location.clone()), home);
    assert_eq!(ws.read_with(cx, |w, _| w.prefs.favorites.clone()), vec![home, env.work()], "Home stays stored");
}

#[gpui_kit::test]
fn th11_disk_card_shows_the_active_volumes_free_space_or_unavailable(cx: &mut TestAppContext) {
    use super::pane_footer::{mount, set_mounts};
    let env = Env::new(&[]);
    let (ws, cx) = open(cx, &env);

    let _reset = set_mounts(&ws, cx, vec![mount("/", true, Some(5_000_000_000))]);
    assert_eq!(label_of(cx, "disk-card").as_deref(), Some("Disk usage, Macintosh HD · 5.00 GB free"));

    let volume = env.work().display().to_string();
    let _reset = set_mounts(&ws, cx, vec![mount("/", true, Some(5_000_000_000)), mount(&volume, false, Some(7_000_000_000))]);
    assert_eq!(label_of(cx, "disk-card").as_deref(), Some("Disk usage, work · 7.00 GB free"), "the volume holding the pane");

    let _reset = set_mounts(&ws, cx, vec![mount("/", true, None)]);
    assert_eq!(label_of(cx, "disk-card").as_deref(), Some("Disk usage, Macintosh HD · unavailable"));
}

#[gpui_kit::test]
fn th11_clicking_the_disk_card_scans_the_whole_volume_of_the_active_pane(cx: &mut TestAppContext) {
    use super::pane_footer::{mount, set_mounts};
    use crate::ui::tools::diskusage::DiskUsageView;
    let env = Env::new(&[]);
    std::fs::create_dir(env.work().join("sub")).unwrap();
    let (ws, cx) = open(cx, &env);
    ws.update(cx, |w, cx| w.navigate(env.work().join("sub"), cx));
    settle(&ws, cx);
    let volume = env.work().display().to_string();
    let _reset = set_mounts(&ws, cx, vec![mount("/", true, Some(5_000_000_000)), mount(&volume, false, Some(7_000_000_000))]);

    click(&ws, cx, "disk-card".into());
    let view: Option<Entity<DiskUsageView>> = ws.read_with(cx, |w, _| w.disk_usage.clone().filter(|_| w.disk_usage_shown));
    let view = view.expect("disk usage shows in the main area");
    assert_eq!(view.read_with(cx, |v, _| v.root.clone()), env.work(), "the volume's root, not the pane's folder");
    let current = |cx: &mut VisualTestContext| {
        cx.update(|window, cx| {
            window.render_frame(cx);
            window.find("disk-card").selected()
        })
    };
    assert_eq!(current(cx), Some(true), "the card is the current item while disk usage shows (TH-25)");
    click(&ws, cx, "footer-browse".into());
    assert_eq!(current(cx), Some(false));
}

#[gpui_kit::test]
fn th11_footer_buttons_open_settings_and_the_keyboard_shortcuts(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let _fake = crate::ui_tests::settings::fake_viewer(None, true);
    let (ws, cx) = open(cx, &env);

    click(&ws, cx, "sidebar-settings".into());
    assert!(shown_dialog::<crate::ui::settings::SettingsView>(&ws, cx).is_some(), "Settings opened");
    keys(&ws, cx, "escape");
    assert!(!dialog_open(cx));

    click(&ws, cx, "sidebar-shortcuts".into());
    assert!(shown_dialog::<crate::ui::shell::shortcuts::ShortcutSheet>(&ws, cx).is_some(), "Keyboard shortcuts opened");
}

#[gpui_kit::test]
fn th11_home_shows_once_even_after_removing_it_from_favorites(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let (ws, cx) = open(cx, &env);
    let home = ws.update(cx, |w, cx| {
        let home = w.home.clone();
        w.update_prefs(cx, |p| {
            p.favorites = vec![env.work()];
            p.recents = vec![home.clone()];
        });
        w.navigate(home.clone(), cx);
        home
    });
    settle(&ws, cx);
    let recent_home = format!("recent-{}", home.display()).leak() as &'static str;
    assert!(cx.update(|window, cx| {
        window.render_frame(cx);
        window.try_find(recent_home).is_none()
    }));

    cx.dispatch_action(AddFavorite);
    settle(&ws, cx);
    assert_eq!(ws.read_with(cx, |w, _| w.prefs.favorites.clone()), vec![env.work()], "+ at Home stores no duplicate of the Home row");
}

#[gpui_kit::test]
fn th11_disk_card_on_a_server_folder_is_unavailable_and_no_button(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let (ws, cx) = open(cx, &env);
    ws.update(cx, |w, cx| {
        w.tab_mut().location = wayfold_core::fs::virtual_path("me@srv.test:22", std::path::Path::new("/"));
        cx.notify();
    });
    let card = cx.update(|window, cx| {
        window.render_frame(cx);
        window.try_find("disk-card").expect("the card is shown")
    });
    assert_eq!(card.label(), Some("Disk usage, Unavailable"));
    assert_ne!(card.role(), Some(gpui_kit::Role::Button));

    // No listing of the fake server ever finishes, so no `settle` here.
    cx.update(|window, cx| window.click("disk-card", cx));
    cx.run_until_parked();
    assert!(!dialog_open(cx), "an unavailable card opens nothing");
}

/// TH-17 M5: the smallest window (760 x 500) gets a 168 pt sidebar, 32 pt rows (30 to 44 by the guide), a one-line
/// Disk usage card, and a favourite's remove x laid over the row's end instead of taking width from its name.
#[gpui_kit::test]
fn th17_the_smallest_window_gets_a_denser_wider_sidebar(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let (ws, cx) = open(cx, &env);
    ws.update(cx, |w, cx| w.update_prefs(cx, |p| p.favorites = vec![env.work()]));
    settle(&ws, cx);
    let bounds = |cx: &mut VisualTestContext, selector: &'static str| {
        cx.update(|window, cx| window.render_frame(cx));
        cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector} is drawn"))
    };
    let home = |cx: &mut VisualTestContext| cx.update(|window, _| window.find("sidebar-home").bounds());

    cx.simulate_resize(size(px(1360.), px(874.)));
    let tall = (home(cx).size.height, bounds(cx, "disk-card").size.height);
    cx.simulate_resize(size(px(760.), px(500.)));
    let row = home(cx);
    let card = bounds(cx, "disk-card");
    assert_eq!(bounds(cx, "sidebar-pane").size.width, px(168.), "narrow sidebar");
    assert!(row.size.height >= px(30.) && row.size.height < px(33.) && row.size.height < tall.0, "row {row:?}");
    assert!(card.size.height <= px(42.) && card.size.height < tall.1, "one-line card {card:?}");
    assert_eq!(label_of(cx, "disk-card").map(|l| l.starts_with("Disk usage, ")), Some(true), "the card keeps its name");

    let fav: &'static str = format!("fav-{}", env.work().display()).leak();
    let remove: &'static str = format!("fav-rm-{}", env.work().display()).leak();
    let (fav, remove) = (bounds(cx, fav), bounds(cx, remove));
    assert!(fav.contains(&remove.center()) && remove.right() <= fav.right(), "the x lies over the row's end");
}

/// TH-17 N1, N17: headings start where the rows' icons do, Settings sits left, and 12 pt of room keep the list's last
/// row off the cards under it.
#[gpui_kit::test]
fn th17_headings_align_with_row_icons_and_the_list_keeps_room_above_the_cards(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let (_ws, cx) = open(cx, &env);
    cx.update(|window, cx| window.render_frame(cx));
    let home = cx.update(|window, _| window.find("sidebar-home").bounds());
    let text = cx.debug_bounds("sidebar-heading-text-Favorites").expect("Favorites heading text");
    let rem = cx.update(|window, _| window.rem_size());
    let (heading_x, icon_x) = (text.left() + rem * 0.5, home.left() + rem * 0.75);
    assert!((heading_x - icon_x).abs() < px(1.), "heading text at {heading_x:?}, row icon at {icon_x:?}");

    let settings = cx.update(|window, _| window.find("sidebar-settings").bounds());
    let label = cx.debug_bounds("sidebar-settings-label").expect("Settings label");
    assert!(label.left() - settings.left() < px(40.), "Settings label {label:?} sits left in {settings:?}");

    let list = cx.debug_bounds("sidebar-scroll").expect("sidebar list");
    let card = cx.debug_bounds("disk-card").expect("disk card");
    assert!(card.top() - list.bottom() >= px(12.), "room between list {list:?} and card {card:?}");
}
