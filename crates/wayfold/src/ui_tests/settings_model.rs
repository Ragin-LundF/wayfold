//! Spec 10 T2: `settings.json` defaults, round trip and the one-time seeding from `prefs.json`.

use super::harness::{Env, open, settle_until};
use crate::app::settings_model::{Accent, BackgroundVeil, Destination, Settings, StartMode, Theme, UiSize};
use gpui_kit::TestAppContext;
use wayfold_core::fs::SizeBase;
use wayfold_core::ops::Verify;
use wayfold_core::store::storage;

fn write_data(env: &Env, name: &str, json: &str) {
    std::fs::write(env.root.join("data").join(name), json).unwrap();
}

#[test]
fn partial_json_keeps_the_defaults_of_missing_fields() {
    let s: Settings =
        serde_json::from_str(r#"{"theme":"glacier","size_base":"binary","ui_size":"large","unknown_later_field":1}"#).unwrap();
    assert_eq!((s.size_base, s.ui_size), (SizeBase::Binary, UiSize::Large));
    assert_eq!(Settings { size_base: SizeBase::Decimal, ui_size: UiSize::Standard, ..s }, Settings::default());

    let d = Settings::default();
    assert_eq!((d.start, d.archive_destination, d.terminal_font_size), (StartMode::LastSession, Destination::SameFolder, 12));
    assert!(d.show_network_devices && !d.shell_integration && !d.exclude_hidden);
    assert_eq!(d.terminal_shell, None, "no stored shell: automatic");
}

#[test]
fn sidebar_lists_that_are_null_or_not_lists_keep_the_rest_of_the_file() {
    for bad in ["null", r#""favorites""#, "{}"] {
        let json = format!(r#"{{"light_theme":true,"sidebar_order":{bad},"sidebar_collapsed":{bad}}}"#);
        let s: Settings = serde_json::from_str(&json).unwrap_or_else(|e| panic!("{json} loads: {e}"));
        assert_eq!(s.theme, Theme::Glacier, "{json} keeps the theme");
        assert_eq!(s.sidebar_order(), crate::app::settings_model::SidebarSection::ALL);
        assert!(s.sidebar_collapsed.is_empty());
    }
}

#[test]
fn fw24_an_unknown_verify_mode_means_off_and_keeps_the_rest_of_the_file() {
    for value in [r#""paranoid""#, "3", "null"] {
        let json = format!(r#"{{"light_theme":true,"transfer_verify":{value}}}"#);
        let s: Settings = serde_json::from_str(&json).unwrap_or_else(|e| panic!("{json} loads: {e}"));
        assert_eq!(s.transfer_verify, Verify::Off, "{json}");
        assert_eq!(s.theme, Theme::Glacier, "{json}");
    }
    let s: Settings = serde_json::from_str(r#"{"transfer_verify":"checksum"}"#).unwrap();
    assert_eq!(s.transfer_verify, Verify::Checksum);
}

#[test]
fn an_unknown_stored_accent_loads_as_blue_and_keeps_the_rest_of_the_file() {
    let s: Settings = serde_json::from_str(r#"{"theme":"jade","accent":"magenta"}"#).unwrap();
    assert_eq!(s.accent, Accent::Blue);
    assert_eq!(s.theme, Theme::Jade);
    let s: Settings = serde_json::from_str(r#"{"accent":"graphite"}"#).unwrap();
    assert_eq!(s.accent, Accent::Graphite);
}

/// TH-17 N14: files without the veil (or with one a newer version wrote) load the 80 % default.
#[test]
fn a_missing_or_unknown_background_veil_loads_as_80_percent() {
    for json in [r#"{"theme":"ink"}"#, r#"{"theme":"ink","background_veil":"faint"}"#, r#"{"theme":"ink","background_veil":70}"#] {
        let s: Settings = serde_json::from_str(json).unwrap_or_else(|e| panic!("{json} loads: {e}"));
        assert_eq!((s.background_veil, s.theme), (BackgroundVeil::Standard, Theme::Ink), "{json}");
    }
    let s: Settings = serde_json::from_str(r#"{"theme":"ink","background_veil":"light"}"#).unwrap();
    assert_eq!(s.background_veil.percent(), 60);
    let json = serde_json::to_string(&Settings { background_veil: BackgroundVeil::Strong, ..Settings::default() }).unwrap();
    assert!(json.contains(r#""background_veil":"strong""#), "{json}");
}

#[test]
fn missing_settings_are_seeded_once_from_prefs() {
    let env = Env::new(&[]);
    write_data(&env, "prefs.json", r#"{"favorites":[],"light_theme":true,"shell_integration":true}"#);

    let (seeded, saved) = Settings::load();
    assert!(saved.is_ok());
    assert!(seeded.theme.is_light() && seeded.shell_integration);
    assert!(seeded.compact_rows, "an existing user keeps compact rows (TH-Q10)");
    assert_eq!(Settings { shell_integration: false, compact_rows: false, ..seeded.clone() }, Settings::default());
    assert_eq!(storage::load::<Settings>("settings"), seeded, "the seed is written at once");

    // Prefs no longer carry the two fields after their next save; settings.json wins from now on.
    write_data(&env, "prefs.json", r#"{"favorites":[]}"#);
    assert_eq!(Settings::load().0, seeded);
}

#[test]
fn th01_prefs_without_a_theme_seed_the_fresh_defaults() {
    let env = Env::new(&[]);
    write_data(&env, "prefs.json", r#"{"favorites":[]}"#);
    assert_eq!(Settings::load().0, Settings::default(), "Glacier, spacious rows");
}

#[test]
fn a_broken_settings_file_gives_defaults_and_is_not_reseeded() {
    let env = Env::new(&[]);
    write_data(&env, "prefs.json", r#"{"light_theme":true}"#);
    write_data(&env, "settings.json", "{ not json");
    assert_eq!(Settings::load().0, Settings::default());
    // The broken file is now only a backup; the next start must still not seed from prefs.
    assert_eq!(Settings::load().0, Settings::default(), "no reseed on the next start");
    assert_eq!(std::fs::read_to_string(env.root.join("data").join("settings.broken.json")).ok().as_deref(), Some("{ not json"));
}

#[gpui_kit::test]
fn changed_settings_are_saved_and_restored_on_the_next_start(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    write_data(&env, "prefs.json", r#"{"light_theme":false}"#);
    let (ws, cx) = open(cx, &env);
    assert_eq!(cx.read(|cx| cx.global::<Settings>().theme), Theme::Ink, "seeded from prefs on the first start");

    cx.update(|_, cx| {
        Settings::update(cx, |s| {
            s.size_base = SizeBase::Binary;
            s.start = StartMode::Folder;
            s.start_folder = "/tmp/start".into();
            s.terminal_font_size = 16;
            s.terminal_shell = Some("/bin/bash".into());
        })
    });
    let expected = cx.read(|cx| cx.global::<Settings>().clone());
    settle_until(&ws, cx, "settings saved", |_| storage::load::<Settings>("settings") == expected);

    let (_reopened, cx) = open(cx, &env);
    // A start with a settings file is not a first start: the key preset prompt counts as asked (FW-26), the welcome as shown (NW-71).
    assert_eq!(cx.read(|cx| cx.global::<Settings>().clone()), Settings { key_preset_asked: true, welcome_shown: true, ..expected.clone() });
    assert_eq!(expected.theme, Theme::Ink, "the seeded value survives later saves");
}

#[test]
fn scroll_bars_are_shown_by_default_also_for_files_without_the_field() {
    assert!(Settings::default().show_scrollbars);
    let old: Settings = serde_json::from_str(r#"{"light_theme":true}"#).unwrap();
    assert!(old.show_scrollbars, "a settings file from before T-240 shows the bars");

    let off = Settings { show_scrollbars: false, ..Settings::default() };
    assert_eq!(serde_json::from_str::<Settings>(&serde_json::to_string(&off).unwrap()).unwrap(), off);
}

#[test]
fn git_status_is_shown_by_default_also_for_files_without_the_field() {
    let old: Settings = serde_json::from_str(r#"{"light_theme":true}"#).unwrap();
    assert!(old.show_git_status, "a settings file from before NW-08 shows the badges");

    let off = Settings { show_git_status: false, ..Settings::default() };
    assert_eq!(serde_json::from_str::<Settings>(&serde_json::to_string(&off).unwrap()).unwrap(), off);
}

#[test]
fn the_agent_folder_jump_is_on_by_default_also_for_files_without_the_field() {
    assert!(Settings::default().open_agent_folder);
    let old: Settings = serde_json::from_str(r#"{"shell_integration":true}"#).unwrap();
    assert!(old.open_agent_folder, "a settings file from before spec 08 T5 keeps the jump on");

    let off = Settings { open_agent_folder: false, ..Settings::default() };
    assert_eq!(serde_json::from_str::<Settings>(&serde_json::to_string(&off).unwrap()).unwrap(), off);
}

#[test]
fn fw09_external_apps_are_unset_by_default_and_survive_a_round_trip() {
    let old: Settings = serde_json::from_str(r#"{"light_theme":true}"#).unwrap();
    assert_eq!((old.external_editor, old.external_terminal), (None, None), "a file from before FW-09 sets no app");

    let set = Settings {
        external_editor: Some("/Applications/My \"Editor\".app".into()),
        external_terminal: Some("/Applications/Utilities/Terminal.app".into()),
        ..Settings::default()
    };
    assert_eq!(serde_json::from_str::<Settings>(&serde_json::to_string(&set).unwrap()).unwrap(), set);
}

#[test]
fn th01_a_file_from_before_themes_keeps_its_look_and_compact_rows() {
    let light: Settings = serde_json::from_str(r#"{"light_theme":true,"accent":"green","ui_size":"large"}"#).unwrap();
    assert_eq!((light.theme, light.accent, light.ui_size), (Theme::Glacier, Accent::Green, UiSize::Large));
    assert!(light.compact_rows && light.group_folders && light.background_art && !light.increase_contrast);

    for json in [r#"{"light_theme":false}"#, r#"{"show_git_status":false}"#] {
        let dark: Settings = serde_json::from_str(json).unwrap();
        assert_eq!(dark.theme, Theme::Ink, "{json}: a missing light_theme was dark");
        assert!(dark.compact_rows, "{json}");
    }

    // A file written since TH-01 is taken as it is, whatever `light_theme` an older version left in it.
    let new: Settings = serde_json::from_str(r#"{"theme":"dusk","light_theme":true,"compact_rows":false}"#).unwrap();
    assert_eq!((new.theme, new.compact_rows), (Theme::Dusk, false));
}

#[test]
fn th01_fresh_defaults_and_unknown_theme_names() {
    let d = Settings::default();
    assert_eq!((d.theme, d.other_theme, d.accent), (Theme::Glacier, Theme::Ink, Accent::ThemeDefault));
    assert!(!d.compact_rows && d.background_art && !d.increase_contrast && d.group_folders);

    let s: Settings = serde_json::from_str(r#"{"theme":"aurora","other_theme":7,"accent":"teal","show_git_status":false}"#).unwrap();
    assert_eq!((s.theme, s.other_theme, s.accent), (Theme::Glacier, Theme::Glacier, Accent::Teal));
    assert!(!s.show_git_status, "the rest of the file is kept");

    let set = Settings { theme: Theme::Linen, other_theme: Theme::Graphite, compact_rows: true, increase_contrast: true, ..d };
    assert_eq!(serde_json::from_str::<Settings>(&serde_json::to_string(&set).unwrap()).unwrap(), set);
}

#[test]
fn th01_toggle_theme_returns_to_the_last_theme_of_the_other_family() {
    let mut s = Settings { theme: Theme::Jade, ..Settings::default() };
    s.toggle_theme();
    assert_eq!(s.theme, Theme::Ink, "default pair: Ink");
    s.theme = Theme::Dusk;
    s.toggle_theme();
    assert_eq!((s.theme, s.other_theme), (Theme::Jade, Theme::Dusk));
    s.toggle_theme();
    assert_eq!((s.theme, s.other_theme), (Theme::Dusk, Theme::Jade));

    // A migrated dark user has no light theme yet: the default pair.
    let mut old: Settings = serde_json::from_str(r#"{"light_theme":false}"#).unwrap();
    old.toggle_theme();
    assert_eq!(old.theme, Theme::Glacier);
}
