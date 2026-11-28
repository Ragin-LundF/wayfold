//! U10: terminal follow modes through the app wiring (Workspace -> TerminalPanel -> FollowController
//! and back). A real `/bin/zsh` with shell integration runs in a PTY under the temp HOME, so the
//! cd lines and the signed OSC 7 / OSC 133 markers are the real ones. Injected cds are counted in
//! the terminal text, scrollback included (`cd -- ` only ever comes from the controller; the tests
//! type `cd x`).

use super::harness::{Env, keys, open, settle, settle_until};
use crate::terminal_view::{TerminalPanel, app_terminal_font, cell_width, register_bundled_fonts, shape_row, terminal_font};
use crate::ui::workspace::Workspace;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{Entity, Hsla, SharedString, TestAppContext, VisualTestContext, rgb};
use std::path::{Path, PathBuf};
use wayfold_core::terminal::{CellStyle, FollowMode, PromptState, SnapshotCell};

/// Opens the workspace on `env.work()` with the terminal shown and `mode` chosen in the dropdown.
fn open_terminal<'a>(
    cx: &'a mut TestAppContext,
    env: &Env,
    mode: &'static str,
) -> (Entity<Workspace>, Entity<TerminalPanel>, &'a mut VisualTestContext) {
    // SAFETY: serialized by the Env lock, and like HOME the SHELL/ZDOTDIR changes persist on purpose.
    // ZDOTDIR would point zsh at the user's real config.
    unsafe {
        std::env::set_var("SHELL", "/bin/zsh");
        std::env::remove_var("ZDOTDIR");
    }
    let (ws, cx) = open(cx, env);
    ws.update_in(cx, |w, window, cx| {
        w.prefs.shell_integration = true;
        w.toggle_terminal(window, cx);
    });
    let panel = ws.read_with(cx, |w, _| w.terminal.clone().expect("terminal panel"));
    let work = env.work();
    settle_until(&ws, cx, "idle zsh prompt in the work folder", |cx| {
        panel.read_with(cx, |p, _| p.active_follow().is_some_and(|f| f.prompt_state() == PromptState::Idle && f.cwd() == Some(&work)))
    });
    panel.update(cx, |p, cx| p.choose_mode(mode, cx));
    settle(&ws, cx);
    (ws, panel, cx)
}

fn shell_cwd(panel: &Entity<TerminalPanel>, cx: &mut VisualTestContext) -> Option<PathBuf> {
    panel.read_with(cx, |p, _| p.active_follow().and_then(|f| f.cwd().map(Path::to_path_buf)))
}

fn injected_cds(panel: &Entity<TerminalPanel>, cx: &mut VisualTestContext) -> usize {
    panel.read_with(cx, |p, _| p.active_text().matches("cd -- ").count())
}

fn wait_for_shell_cwd(ws: &Entity<Workspace>, panel: &Entity<TerminalPanel>, cx: &mut VisualTestContext, dir: &Path) {
    settle_until(ws, cx, &format!("shell cwd {}", dir.display()), |cx| shell_cwd(panel, cx).as_deref() == Some(dir));
}

/// Kills the shell: the panel keeps its sessions until the test binary exits otherwise.
fn close_terminal(panel: &Entity<TerminalPanel>, cx: &mut VisualTestContext) {
    panel.update(cx, |p, cx| p.close_all_sessions(cx));
    cx.run_until_parked();
}

fn location(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> PathBuf {
    ws.read_with(cx, |w, _| w.tab().location.clone())
}

fn mode(panel: &Entity<TerminalPanel>, cx: &mut VisualTestContext) -> Option<FollowMode> {
    panel.read_with(cx, |p, _| p.active_follow().map(|f| f.mode()))
}

/// No cd was written: an injection leaves the prompt `Unknown` at once, so this needs no timing.
fn assert_nothing_injected(panel: &Entity<TerminalPanel>, cx: &mut VisualTestContext) {
    panel.read_with(cx, |p, _| {
        let follow = p.active_follow().unwrap();
        assert_eq!(follow.prompt_state(), PromptState::Idle);
        assert_eq!(follow.queued(), None);
    });
}

#[gpui_kit::test]
fn u10_independent_never_follows_but_sync_now_does(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let a = env.work().join("a");
    std::fs::create_dir(&a).unwrap();
    let (ws, panel, cx) = open_terminal(cx, &env, "Independent");
    assert_eq!(mode(&panel, cx), Some(FollowMode::Independent));

    ws.update(cx, |w, cx| w.navigate(a.clone(), cx));
    settle(&ws, cx);
    assert_nothing_injected(&panel, cx);
    assert_eq!(shell_cwd(&panel, cx), Some(env.work()));
    assert_eq!(injected_cds(&panel, cx), 0);

    // "Sync now" works in every mode.
    panel.update(cx, |p, cx| p.sync_now(a.clone(), cx));
    wait_for_shell_cwd(&ws, &panel, cx, &a);
    assert_eq!(injected_cds(&panel, cx), 1);
    close_terminal(&panel, cx);
}

#[gpui_kit::test]
fn u10_follow_browser_cds_at_idle_prompt_and_queues_while_busy(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let (a, b) = (env.work().join("a"), env.work().join("b"));
    std::fs::create_dir(&a).unwrap();
    std::fs::create_dir_all(b.join("c")).unwrap();
    let (ws, panel, cx) = open_terminal(cx, &env, "Follow browser");
    assert_eq!(mode(&panel, cx), Some(FollowMode::FollowBrowser));
    assert_eq!(injected_cds(&panel, cx), 0, "choosing the mode in the current folder types nothing");

    ws.update(cx, |w, cx| w.navigate(a.clone(), cx));
    wait_for_shell_cwd(&ws, &panel, cx, &a);
    assert_eq!(injected_cds(&panel, cx), 1);
    assert_eq!(location(&ws, cx), a);

    keys(&ws, cx, "s l e e p space 4 enter");
    settle_until(&ws, cx, "busy shell", |cx| panel.read_with(cx, |p, _| p.active_follow().unwrap().prompt_state() == PromptState::Busy));
    ws.update(cx, |w, cx| w.navigate(b.clone(), cx));
    settle(&ws, cx);
    assert_eq!(panel.read_with(cx, |p, _| p.active_follow().unwrap().queued().map(Path::to_path_buf)), Some(b.clone()));
    assert_eq!(injected_cds(&panel, cx), 1, "a running command never gets a cd typed into it");
    assert_eq!(shell_cwd(&panel, cx), Some(a.clone()));

    // Interrupt the sleep: its end brings the idle prompt, which runs the queued cd.
    keys(&ws, cx, "ctrl-c");
    wait_for_shell_cwd(&ws, &panel, cx, &b);
    assert_eq!(injected_cds(&panel, cx), 2);

    // Follow browser is one-way: a cd typed in the shell leaves the browser where it is.
    keys(&ws, cx, "c d space c enter");
    wait_for_shell_cwd(&ws, &panel, cx, &b.join("c"));
    settle(&ws, cx);
    assert_eq!(location(&ws, cx), b);
    assert_eq!(injected_cds(&panel, cx), 2);
    close_terminal(&panel, cx);
}

#[gpui_kit::test]
fn u10_follow_browser_quotes_odd_paths(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let odd = env.work().join("it's \"odd\" $HOME `x` !1\nline");
    std::fs::create_dir(&odd).unwrap();
    let (ws, panel, cx) = open_terminal(cx, &env, "Follow browser");

    ws.update(cx, |w, cx| w.navigate(odd.clone(), cx));
    wait_for_shell_cwd(&ws, &panel, cx, &odd);
    assert_eq!(injected_cds(&panel, cx), 1);
    // The cd ran as one literal path and the shell is idle.
    settle_until(&ws, cx, "idle prompt after the cd", |cx| {
        panel.read_with(cx, |p, _| p.active_follow().unwrap().prompt_state() == PromptState::Idle)
    });
    assert_nothing_injected(&panel, cx);
    close_terminal(&panel, cx);
}

#[gpui_kit::test]
fn u10_two_way_follows_both_directions_without_echo(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let a = env.work().join("a");
    std::fs::create_dir_all(a.join("b")).unwrap();
    let (ws, panel, cx) = open_terminal(cx, &env, "Two-way");
    assert_eq!(mode(&panel, cx), Some(FollowMode::TwoWay));

    // Browser -> shell: the injected cd's OSC 7 does not navigate the browser again.
    ws.update(cx, |w, cx| w.navigate(a.clone(), cx));
    wait_for_shell_cwd(&ws, &panel, cx, &a);
    settle(&ws, cx);
    assert_eq!(location(&ws, cx), a);
    assert_eq!(injected_cds(&panel, cx), 1);

    // Shell -> browser: the user's cd (signed OSC 7 from zsh) moves the bound pane.
    keys(&ws, cx, "c d space b enter");
    let b = a.join("b");
    settle_until(&ws, cx, "pane follows the shell", |cx| location(&ws, cx) == b);
    // ... and the pane's move is not typed back into the shell (no loop).
    settle_until(&ws, cx, "idle prompt in b", |cx| {
        panel.read_with(cx, |p, _| p.active_follow().unwrap().prompt_state() == PromptState::Idle)
    });
    assert_nothing_injected(&panel, cx);
    assert_eq!(shell_cwd(&panel, cx), Some(b.clone()));
    assert_eq!(injected_cds(&panel, cx), 1);
    assert_eq!(location(&ws, cx), b);
    close_terminal(&panel, cx);
}

#[test]
fn t231_terminal_font_prefers_jetbrains_mono_then_the_theme_mono_font_and_disables_ligatures() {
    let installed = |names: &[&str]| names.iter().map(|name| name.to_string()).collect::<Vec<_>>();
    let pick = |names: &[&str]| terminal_font(&installed(names), SharedString::from("Menlo"));

    assert_eq!(pick(&["Helvetica", "JetBrains Mono", "Menlo"]).family.as_ref(), "JetBrains Mono");
    assert_eq!(pick(&["JetBrains Mono", "JetBrainsMono Nerd Font Mono"]).family.as_ref(), "JetBrainsMono Nerd Font Mono");
    assert_eq!(pick(&["Helvetica", "JetBrains Mono NL"]).family.as_ref(), "Menlo");
    assert_eq!(pick(&[]).family.as_ref(), "Menlo");
    for font in [pick(&["JetBrains Mono"]), pick(&[])] {
        assert_eq!(font.features.is_calt_enabled(), Some(false), "ligatures must be off for {}", font.family);
    }
}

/// The test text system loads no real fonts and lists none, so this covers the wiring only: once the
/// bundled fonts are registered the terminal picks their family, before that the theme's mono font.
#[gpui_kit::test]
fn t231_terminal_picks_the_bundled_font_once_registered(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let theme_mono = cx.update(|cx| cx.theme().mono_font_family.clone());
    assert_eq!(cx.update(|cx| app_terminal_font(cx)).family, theme_mono, "no bundled font before registration");

    cx.update(register_bundled_fonts);

    assert_eq!(cx.update(|cx| app_terminal_font(cx)).family.as_ref(), "JetBrainsMono Nerd Font Mono");
}

/// The test text system gives a non-BMP char (the emoji) twice the advance of other chars, like a
/// fallback glyph that does not match the terminal font. Every glyph must still start on its column.
#[gpui_kit::test]
fn t231_row_glyphs_sit_on_the_cell_grid_measured_from_the_font(cx: &mut TestAppContext) {
    let cx = cx.add_empty_window();
    let cell = |ch: char, wide: bool| SnapshotCell { ch, style: CellStyle::default(), wide };
    let bold = SnapshotCell { style: CellStyle { bold: true, ..CellStyle::default() }, ..cell('>', false) };
    // Columns: a=0, emoji=1 and 2, b=3 (under the cursor), '-'=4, '>'=5 (bold), c=6.
    let row = [cell('a', false), cell('\u{1F600}', true), cell('b', false), cell('-', false), bold, cell('c', false)];
    let font = terminal_font(&[], SharedString::from("Menlo"));

    let (width, starts) = cx.update(|window, _| {
        let text_system = window.text_system();
        let width = cell_width(text_system, &font);
        let line = shape_row(&row, Some(3), &font, width, text_system).line;
        let starts = line.runs.iter().flat_map(|run| &run.glyphs).map(|glyph| (glyph.index, glyph.position.x)).collect::<Vec<_>>();
        (width, starts)
    });

    let at = |index: usize| starts.iter().find(|(i, _)| *i == index).map(|(_, x)| *x);
    // (byte index in the row text, column): the emoji takes bytes 1..5, its spacer byte 5.
    for (index, col) in [(0, 0), (1, 1), (5, 2), (6, 3), (7, 4), (8, 5), (9, 6)] {
        let x = at(index).unwrap_or_else(|| panic!("no glyph at byte {index}: {starts:?}"));
        assert!((x - width * col as f32).abs() < gpui_kit::px(0.01), "glyph at byte {index} must start at column {col}: {starts:?}");
    }
}

/// Backgrounds sit on the cell grid too: a coloured run ends at its last column even when a wide
/// fallback glyph is shaped wider, and the cursor swaps the colours of the whole cell it is on.
#[gpui_kit::test]
fn t231_backgrounds_and_cursor_cover_exactly_their_cells(cx: &mut TestAppContext) {
    let cx = cx.add_empty_window();
    let bar = CellStyle { fg: Some(0x000000), bg: Some(0x3355aa), ..CellStyle::default() };
    let plain = CellStyle { fg: Some(0xaa0000), bg: Some(0x0000bb), ..CellStyle::default() };
    let cell = |ch: char, style: CellStyle, wide: bool| SnapshotCell { ch, style, wide };
    // A status bar over all 4 columns: a=0, emoji=1 and 2, b=3.
    let status_bar = [cell('a', bar, false), cell('\u{1F600}', bar, true), cell('b', bar, false)];
    // x=0, emoji=1 and 2, y=3.
    let with_wide = [cell('x', plain, false), cell('\u{1F600}', plain, true), cell('y', plain, false)];
    let font = terminal_font(&[], SharedString::from("Menlo"));

    let (width, bar_spans, cursor_spans, wide_cursor_spans) = cx.update(|window, _| {
        let text_system = window.text_system();
        let width = cell_width(text_system, &font);
        let spans = |row: &[SnapshotCell], cursor: Option<usize>| shape_row(row, cursor, &font, width, text_system).backgrounds;
        (width, spans(&status_bar, None), spans(&with_wide, Some(3)), spans(&with_wide, Some(2)))
    });

    let color = |hex: u32| -> Hsla { rgb(hex).into() };
    let x = |col: f32| width * col;
    assert_eq!(bar_spans, vec![(x(0.)..x(4.), color(0x3355aa))]);
    let cursor_swapped = vec![(x(0.)..x(3.), color(0x0000bb)), (x(3.)..x(4.), color(0xaa0000))];
    assert_eq!(cursor_spans, cursor_swapped, "the cursor cell shows its foreground as background");
    let wide_swapped = vec![(x(0.)..x(1.), color(0x0000bb)), (x(1.)..x(3.), color(0xaa0000)), (x(3.)..x(4.), color(0x0000bb))];
    assert_eq!(wide_cursor_spans, wide_swapped, "a cursor on the second half of a wide char covers the whole wide cell");
}

/// With the opt-in off, Follow and Sync are disabled; the header offers "Turn on folder sync",
/// which turns the pref on and opens a session whose hooks report the prompt and cwd.
#[gpui_kit::test]
fn turn_on_folder_sync_enables_the_pref_and_starts_a_synced_session(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    // SAFETY: serialized by the Env lock, as in `open_terminal`.
    unsafe {
        std::env::set_var("SHELL", "/bin/zsh");
        std::env::remove_var("ZDOTDIR");
    }
    let (ws, cx) = open(cx, &env);
    ws.update_in(cx, |w, window, cx| w.toggle_terminal(window, cx));
    let panel = ws.read_with(cx, |w, _| w.terminal.clone().expect("terminal panel"));
    settle_until(&ws, cx, "a shell without integration", |cx| panel.read_with(cx, |p, _| p.active_follow().is_some()));
    assert!(!ws.read_with(cx, |w, _| w.prefs.shell_integration));

    cx.update(|window, cx| window.click("terminal-enable-sync", cx));
    let work = env.work();
    settle_until(&ws, cx, "a synced session at an idle prompt in the work folder", |cx| {
        panel.read_with(cx, |p, _| p.active_follow().is_some_and(|f| f.prompt_state() == PromptState::Idle && f.cwd() == Some(&work)))
    });
    assert!(ws.read_with(cx, |w, _| w.prefs.shell_integration), "the pref was turned on");
    cx.update(|window, cx| window.render_frame(cx));
    assert!(cx.update(|window, _| window.try_find("terminal-enable-sync")).is_none(), "the offer is gone for the synced session");
    close_terminal(&panel, cx);
}

/// The opt-in was turned on from the menu while an old session runs: its button only opens a
/// synced session and must not toggle the pref back off.
#[gpui_kit::test]
fn new_synced_session_keeps_the_pref_on_when_it_was_already_on(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    // SAFETY: serialized by the Env lock, as in `open_terminal`.
    unsafe {
        std::env::set_var("SHELL", "/bin/zsh");
        std::env::remove_var("ZDOTDIR");
    }
    let (ws, cx) = open(cx, &env);
    ws.update_in(cx, |w, window, cx| w.toggle_terminal(window, cx));
    let panel = ws.read_with(cx, |w, _| w.terminal.clone().expect("terminal panel"));
    settle_until(&ws, cx, "a shell without integration", |cx| panel.read_with(cx, |p, _| p.active_follow().is_some()));
    cx.dispatch_action(crate::app::actions::ToggleShellIntegration);
    settle(&ws, cx);
    assert!(ws.read_with(cx, |w, _| w.prefs.shell_integration));

    cx.update(|window, cx| window.click("terminal-enable-sync", cx));
    let work = env.work();
    settle_until(&ws, cx, "a synced session at an idle prompt in the work folder", |cx| {
        panel.read_with(cx, |p, _| p.active_follow().is_some_and(|f| f.prompt_state() == PromptState::Idle && f.cwd() == Some(&work)))
    });
    assert!(ws.read_with(cx, |w, _| w.prefs.shell_integration), "the click turned the pref off again");
    close_terminal(&panel, cx);
}
