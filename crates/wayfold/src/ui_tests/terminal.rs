//! U10: terminal follow modes through the app wiring (Workspace -> TerminalPanel -> FollowController
//! and back). A real `/bin/zsh` with shell integration runs in a PTY under the temp HOME, so the
//! cd lines and the signed OSC 7 / OSC 133 markers are the real ones. Injected cds are counted in
//! the terminal text, scrollback included (`cd -- ` only ever comes from the controller; the tests
//! type `cd x`).

use super::harness::{Env, keys, open, settle, settle_until};
use super::terminal_agent::{FakeAgent, has_label, tick, tick_until};
use crate::app::settings_model::Settings;
use crate::terminal_view::{
    FOLDER_SYNC_ABOUT, FOLDER_SYNC_NEW_SESSION, TerminalPanel, app_terminal_font, cell_width, register_bundled_fonts, shape_row,
    terminal_font, test_pty,
};
use crate::ui::shell::workspace::Workspace;
use crate::ui_tests::settings::tabs::saved_settings_match;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::WindowExt as _;
use gpui_kit::test::{TestQueryExt as _, TestWindowExt as _};
use gpui_kit::{
    Entity, Focusable as _, Hsla, Modifiers, MouseButton, MouseDownEvent, Pixels, Point, ScrollDelta, ScrollEvent, SharedString,
    TestAppContext, VisualTestContext, point, px, rgb,
};
use std::path::{Path, PathBuf};
use wayfold_core::terminal::{CellStyle, FollowMode, ForegroundProcess, MouseTracking, PromptState, SnapshotCell};

/// Opens the workspace on `env.work()` with the terminal shown and `mode` chosen in the dropdown.
pub(super) fn open_terminal<'a>(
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
        cx.global_mut::<Settings>().shell_integration = true;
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

/// An executable that exits at once, standing in for a broken shell chosen in Settings.
pub(super) const FAILING_SHELL: &str = "/usr/bin/false";

/// Opens the workspace with the terminal shown and `shell` as the shell chosen in Settings.
pub(super) fn open_terminal_with_shell<'a>(
    cx: &'a mut TestAppContext,
    env: &Env,
    shell: &Path,
) -> (Entity<Workspace>, Entity<TerminalPanel>, &'a mut VisualTestContext) {
    let (ws, cx) = open(cx, env);
    ws.update_in(cx, |w, window, cx| {
        cx.global_mut::<Settings>().terminal_shell = Some(shell.into());
        w.toggle_terminal(window, cx);
    });
    let panel = ws.read_with(cx, |w, _| w.terminal.clone().expect("terminal panel"));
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
pub(super) fn close_terminal(panel: &Entity<TerminalPanel>, cx: &mut VisualTestContext) {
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

/// T-376: `q` quits a pager without Enter. The pager read it, but it kept the line dirty, so every
/// cd and "Sync now" waited for an Enter the user never gave. A key typed at the prompt still
/// holds the cd back, and the header says how to go on.
#[gpui_kit::test]
fn t376_keys_a_program_read_do_not_block_sync_but_typed_text_does(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let (a, b) = (env.work().join("a"), env.work().join("b"));
    std::fs::create_dir(&a).unwrap();
    std::fs::create_dir(&b).unwrap();
    // Stands in for less: reads one key in non-canonical mode.
    std::fs::write(env.work().join("pager"), "stty -icanon -echo; echo ready; dd bs=1 count=1 2>/dev/null; stty icanon echo\n").unwrap();
    let (ws, panel, cx) = open_terminal(cx, &env, "Independent");

    keys(&ws, cx, "s h space p a g e r enter");
    settle_until(&ws, cx, "pager reads keys", |cx| {
        panel.read_with(cx, |p, _| {
            p.active_follow().unwrap().prompt_state() == PromptState::Busy && p.active_text().lines().any(|line| line == "ready")
        })
    });
    keys(&ws, cx, "q");
    settle_until(&ws, cx, "prompt after the pager", |cx| {
        panel.read_with(cx, |p, _| p.active_follow().unwrap().prompt_state() == PromptState::Idle)
    });
    panel.update(cx, |p, cx| p.sync_now(a.clone(), cx));
    wait_for_shell_cwd(&ws, &panel, cx, &a);
    assert_eq!(injected_cds(&panel, cx), 1);

    settle_until(&ws, cx, "idle prompt in a", |cx| {
        panel.read_with(cx, |p, _| p.active_follow().unwrap().prompt_state() == PromptState::Idle)
    });
    keys(&ws, cx, "l s");
    panel.update(cx, |p, cx| p.sync_now(b.clone(), cx));
    settle(&ws, cx);
    let status = panel.read_with(cx, |p, _| p.header_status());
    assert_eq!(status, format!("Waiting to cd {}: run or clear the typed command (Ctrl-C)", b.display()));
    assert_eq!(injected_cds(&panel, cx), 1, "never appended to typed text");
    keys(&ws, cx, "ctrl-c");
    wait_for_shell_cwd(&ws, &panel, cx, &b);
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
        let width = cell_width(text_system, &font, px(12.));
        let line = shape_row(&row, Some(3), &font, px(12.), width, text_system).line;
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
        let width = cell_width(text_system, &font, px(12.));
        let spans = |row: &[SnapshotCell], cursor: Option<usize>| shape_row(row, cursor, &font, px(12.), width, text_system).backgrounds;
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
    assert!(!cx.read(|cx| cx.global::<Settings>().shell_integration));

    // Nothing focused: an action dispatched from the panel would not reach the Workspace.
    cx.update(|window, cx| {
        window.blur(cx);
        window.click("terminal-enable-sync", cx);
    });
    let work = env.work();
    settle_until(&ws, cx, "a synced session at an idle prompt in the work folder", |cx| {
        panel.read_with(cx, |p, _| p.active_follow().is_some_and(|f| f.prompt_state() == PromptState::Idle && f.cwd() == Some(&work)))
    });
    assert!(cx.read(|cx| cx.global::<Settings>().shell_integration), "the pref was turned on");
    saved_settings_match(&ws, cx, |s| s.shell_integration);
    cx.update(|window, cx| window.render_frame(cx));
    assert!(cx.update(|window, _| window.try_find("terminal-enable-sync")).is_none(), "the offer is gone for the synced session");
    close_terminal(&panel, cx);
}

/// The opt-in was turned on from the palette while an old session runs: its button only opens a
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
    assert!(cx.read(|cx| cx.global::<Settings>().shell_integration));
    assert_eq!(chip_tooltip(cx).as_deref(), Some(FOLDER_SYNC_NEW_SESSION), "T369-D2: only a new session is left to do");

    cx.update(|window, cx| window.click("terminal-enable-sync", cx));
    let work = env.work();
    settle_until(&ws, cx, "a synced session at an idle prompt in the work folder", |cx| {
        panel.read_with(cx, |p, _| p.active_follow().is_some_and(|f| f.prompt_state() == PromptState::Idle && f.cwd() == Some(&work)))
    });
    assert!(cx.read(|cx| cx.global::<Settings>().shell_integration), "the click turned the pref off again");
    close_terminal(&panel, cx);
}

fn chip_tooltip(cx: &mut VisualTestContext) -> Option<String> {
    cx.update(|window, cx| {
        window.render_frame(cx);
        window.find("terminal-enable-sync").description().map(str::to_owned)
    })
}

/// T-369 R1/R3: while sync is off the chip says so and explains itself; seeing or hovering it
/// turns nothing on, starts no session and types nothing (only its click is consent).
#[gpui_kit::test]
fn folder_sync_chip_explains_itself_and_hovering_turns_nothing_on(cx: &mut TestAppContext) {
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

    assert_eq!(chip_tooltip(cx).as_deref(), Some(FOLDER_SYNC_ABOUT));
    assert!(header_offers(cx, "Turn on folder sync"), "the chip's name says what a click does");
    test_pty::WRITES.lock().unwrap().clear();
    cx.update(|window, cx| window.hover("terminal-enable-sync", cx));
    settle(&ws, cx);

    assert!(!cx.read(|cx| cx.global::<Settings>().shell_integration), "hovering turned sync on");
    panel.read_with(cx, |p, _| {
        assert_eq!(p.session_count(), 1, "hovering started a session");
        assert_eq!(p.active_follow().and_then(|f| f.queued()), None);
    });
    assert_nothing_written();
    close_terminal(&panel, cx);
}

/// T-369: the workspace with a terminal whose shell runs without integration, in `env.work()`
/// with the folders `sub` and `sub/other`.
fn open_unsynced_terminal<'a>(
    cx: &'a mut TestAppContext,
    env: &Env,
    tip_shown: bool,
) -> (Entity<Workspace>, Entity<TerminalPanel>, &'a mut VisualTestContext) {
    std::fs::create_dir_all(env.work().join("sub/other")).unwrap();
    // SAFETY: serialized by the Env lock, as in `open_terminal`.
    unsafe {
        std::env::set_var("SHELL", "/bin/zsh");
        std::env::remove_var("ZDOTDIR");
    }
    let (ws, cx) = open(cx, env);
    ws.update_in(cx, |w, window, cx| {
        cx.global_mut::<Settings>().sync_tip_shown = tip_shown;
        w.toggle_terminal(window, cx);
    });
    let panel = ws.read_with(cx, |w, _| w.terminal.clone().expect("terminal panel"));
    settle_until(&ws, cx, "a shell without integration", |cx| panel.read_with(cx, |p, _| p.active_follow().is_some()));
    (ws, panel, cx)
}

/// From the shell in `target`'s parent, types `cd <name>` and `pwd` (names of letters only) and
/// waits for the shell to print `target`, so the next poll samples the shell there.
fn cd_in_shell(ws: &Entity<Workspace>, panel: &Entity<TerminalPanel>, cx: &mut VisualTestContext, target: &Path) {
    let name = target.file_name().unwrap().to_str().unwrap();
    let letters: Vec<String> = name.chars().map(String::from).collect();
    keys(ws, cx, &format!("c d space {} enter p w d enter", letters.join(" ")));
    let shown = target.display().to_string();
    settle_until(ws, cx, &format!("the shell in {shown}"), |cx| {
        panel.read_with(cx, |p, _| p.active_text().lines().any(|l| l.trim_end() == shown))
    });
}

fn notifications(cx: &mut VisualTestContext) -> usize {
    cx.update(|window, cx| window.notifications(cx).len())
}

/// Nothing reached the PTY since `test_pty::WRITES` was last cleared.
fn assert_nothing_written() {
    // Cloned first: a failing assert must not poison the lock for the other tests.
    let writes = test_pty::WRITES.lock().unwrap().clone();
    assert_eq!(writes, Vec::<Vec<u8>>::new(), "the panel typed into the shell");
}

/// T-369 R2/R3: the first `cd` away from the browser shows the tip once and marks it shown; a later
/// `cd` shows nothing. Sync stays off and the panel types nothing into the shell.
#[gpui_kit::test]
fn sync_tip_shows_once_after_the_first_cd_that_leaves_the_browser(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let (ws, panel, cx) = open_unsynced_terminal(cx, &env, false);
    assert_eq!(notifications(cx), 0);

    cd_in_shell(&ws, &panel, cx, &env.work().join("sub"));
    tick_until(&ws, cx, "the sync tip", |cx| notifications(cx) == 1);
    saved_settings_match(&ws, cx, |s| s.sync_tip_shown);

    // The tip does not hide by itself, so a second one would be counted.
    cd_in_shell(&ws, &panel, cx, &env.work().join("sub/other"));
    test_pty::WRITES.lock().unwrap().clear();
    tick(&ws, cx);
    tick(&ws, cx);
    assert_eq!(notifications(cx), 1, "the tip shows only once");
    assert!(!cx.read(|cx| cx.global::<Settings>().shell_integration), "the tip turned sync on");
    panel.read_with(cx, |p, _| {
        assert_eq!(p.session_count(), 1);
        assert_eq!(p.active_follow().and_then(|f| f.queued()), None);
    });
    assert_nothing_written();
    close_terminal(&panel, cx);
}

#[gpui_kit::test]
fn sync_tip_never_shows_again_once_shown(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let (ws, panel, cx) = open_unsynced_terminal(cx, &env, true);
    cd_in_shell(&ws, &panel, cx, &env.work().join("sub"));
    tick(&ws, cx);
    tick(&ws, cx);
    assert_eq!(notifications(cx), 0);
    close_terminal(&panel, cx);
}

/// A `cd` into the folder the browser shows leaves nothing behind: no tip.
#[gpui_kit::test]
fn sync_tip_never_shows_for_a_cd_into_the_browser_folder(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let (ws, panel, cx) = open_unsynced_terminal(cx, &env, false);
    let sub = env.work().join("sub");
    ws.update(cx, |w, cx| w.navigate(sub.clone(), cx));
    settle(&ws, cx);
    cd_in_shell(&ws, &panel, cx, &sub);
    tick(&ws, cx);
    tick(&ws, cx);
    assert_eq!(notifications(cx), 0);
    close_terminal(&panel, cx);
}

/// R6: an agent in front reports its own folder, not a user `cd`.
#[gpui_kit::test]
fn sync_tip_never_shows_while_an_agent_holds_the_session(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let (ws, panel, cx) = open_unsynced_terminal(cx, &env, false);
    // The browser stays put, so a tip would not be hidden by the agent-folder jump.
    cx.update(|_, cx| cx.global_mut::<Settings>().open_agent_folder = false);
    // The shell's own sample first, so the watcher has its baseline in the browser folder.
    tick(&ws, cx);
    let _agent = FakeAgent::new(Some(ForegroundProcess { pid: 4242, name: "claude".into(), cwd: Some(env.work().join("sub")) }));
    tick(&ws, cx);
    tick(&ws, cx);
    assert_eq!(notifications(cx), 0);
    close_terminal(&panel, cx);
}

/// R5: with folder sync on, the tip still shows in Independent mode (pointing at the mode menu).
#[gpui_kit::test]
fn sync_tip_shows_while_folder_sync_is_on_in_independent_mode(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    std::fs::create_dir(env.work().join("sub")).unwrap();
    let (ws, panel, cx) = open_terminal(cx, &env, "Independent");
    cd_in_shell(&ws, &panel, cx, &env.work().join("sub"));
    tick_until(&ws, cx, "the sync tip", |cx| notifications(cx) == 1);
    tick(&ws, cx);
    assert_eq!(notifications(cx), 1);
    assert!(cx.read(|cx| cx.global::<Settings>().sync_tip_shown));
    close_terminal(&panel, cx);
}

/// R5: a mode other than Independent never shows the tip.
#[gpui_kit::test]
fn sync_tip_never_shows_when_the_mode_is_not_independent(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    std::fs::create_dir(env.work().join("sub")).unwrap();
    let (ws, panel, cx) = open_terminal(cx, &env, "Follow browser");
    cd_in_shell(&ws, &panel, cx, &env.work().join("sub"));
    tick(&ws, cx);
    tick(&ws, cx);
    assert_eq!(notifications(cx), 0);
    assert!(!cx.read(|cx| cx.global::<Settings>().sync_tip_shown));
    close_terminal(&panel, cx);
}

fn sync_checkbox(cx: &mut VisualTestContext) -> Option<bool> {
    cx.dispatch_action(crate::app::actions::OpenSettings);
    let checked = cx.update(|window, cx| {
        window.render_frame(cx);
        window.find("settings-shell-integration").checked()
    });
    cx.update(|window, cx| window.close_dialog(cx));
    checked
}

fn header_offers(cx: &mut VisualTestContext, label: &str) -> bool {
    cx.update(|window, cx| {
        window.render_frame(cx);
        window.try_find_by_label(label).is_some()
    })
}

/// Spec 10 R8: the Settings checkbox, the palette command and the terminal header button change
/// one opt-in, and each shows what the others set.
#[gpui_kit::test]
fn t10_settings_toggle_palette_and_header_button_agree(cx: &mut TestAppContext) {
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
    assert_eq!(sync_checkbox(cx), Some(false));
    assert!(header_offers(cx, "Turn on folder sync"));

    cx.dispatch_action(crate::app::actions::OpenSettings);
    // The Terminal section sits below the fold of the General tab; tabbing to it scrolls it into view.
    let mut presses = 0;
    while cx.update(|window, cx| {
        window.render_frame(cx);
        window.find("settings-shell-integration").focused()
    }) != Some(true)
    {
        assert!(presses < 40, "Tab never reached the shell-integration checkbox");
        keys(&ws, cx, "tab");
        presses += 1;
    }
    cx.update(|window, cx| {
        window.render_frame(cx);
        window.click("settings-shell-integration", cx);
    });
    cx.update(|window, cx| window.close_dialog(cx));
    settle(&ws, cx);
    assert!(cx.read(|cx| cx.global::<Settings>().shell_integration), "the checkbox turned the pref on");
    saved_settings_match(&ws, cx, |s| s.shell_integration);
    assert!(header_offers(cx, "New synced session"), "the header knows the checkbox's state");
    cx.update(|window, cx| window.click("terminal-new-session", cx));
    let work = env.work();
    // The first session has no hooks and never reports an idle prompt: only the new one can.
    settle_until(&ws, cx, "a plain new session starts synced: idle prompt in the work folder", |cx| {
        panel.read_with(cx, |p, _| p.active_follow().is_some_and(|f| f.prompt_state() == PromptState::Idle && f.cwd() == Some(&work)))
    });
    // Back to the hookless session, the only one that offers the header button.
    cx.update(|window, cx| window.click(("terminal-tab-close", 2u64), cx));
    settle(&ws, cx);

    cx.dispatch_action(crate::app::actions::ToggleShellIntegration);
    settle(&ws, cx);
    assert_eq!(sync_checkbox(cx), Some(false), "the palette command turned it off");
    assert!(header_offers(cx, "Turn on folder sync"));

    cx.update(|window, cx| window.click("terminal-enable-sync", cx));
    settle_until(&ws, cx, "a synced session at an idle prompt in the work folder", |cx| {
        panel.read_with(cx, |p, _| p.active_follow().is_some_and(|f| f.prompt_state() == PromptState::Idle && f.cwd() == Some(&work)))
    });
    assert_eq!(sync_checkbox(cx), Some(true), "the header button turned it on");
    close_terminal(&panel, cx);
}

#[gpui_kit::test]
fn t20_a_failed_eject_says_when_a_terminal_session_is_in_the_share(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    wayfold_core::platform::script_test_eject(Err("The volume is in use.".into()));
    let (ws, panel, cx) = open_terminal(cx, &env, "Independent");
    let share = wayfold_core::fs::Mount {
        path: env.work(),
        fs_type: "smbfs".into(),
        source: "//nas/work".into(),
        local: false,
        user_visible: true,
        ejectable: true,
        free: None,
        total: None,
    };
    ws.update(cx, |w, cx| {
        w.volumes.push(share);
        cx.notify();
    });
    settle(&ws, cx);

    cx.dispatch_action(crate::app::actions::EjectVolume);
    settle_until(&ws, cx, "the eject error", |cx| ws.read_with(cx, |w, _| w.status.is_some()));

    let status = ws.read_with(cx, |w, _| w.status.as_ref().map(ToString::to_string));
    assert_eq!(status.as_deref(), Some("Could not eject work: The volume is in use. A terminal session is open in it."));
    assert!(panel.read_with(cx, |p, _| p.active_follow().is_some()), "the session is not killed");
    close_terminal(&panel, cx);
}

#[gpui_kit::test]
fn threads_a_new_shell_in_a_folder_linked_into_a_share_starts_on_the_network_pool(cx: &mut TestAppContext) {
    use wayfold_core::fs::{Mount, use_fixed_mounts};
    use wayfold_core::pool;
    let env = Env::new(&[]);
    let share_dir = env.root.join("share");
    std::fs::create_dir(&share_dir).unwrap();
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
        user_visible: true,
        ejectable: !local,
        free: None,
        total: None,
    };
    use_fixed_mounts(Some(vec![mount("/".into(), true), mount(share_dir.clone(), false)]));
    let _reset = KernelMounts;
    let (ws, panel, cx) = open_terminal(cx, &env, "Independent");
    assert!(std::ptr::eq(panel.read_with(cx, |p, _| p.start_pool()), pool::local()), "a local folder");

    let link = env.work().join("share-link");
    std::os::unix::fs::symlink(&share_dir, &link).unwrap();
    ws.update(cx, |w, cx| w.navigate(link.clone(), cx));
    settle_until(&ws, cx, "location resolved", |cx| ws.read_with(cx, |w, _| w.tab().resolved_location.is_some()));

    assert!(std::ptr::eq(panel.read_with(cx, |p, _| p.start_pool()), pool::remote()), "the share's isolated pool");
    close_terminal(&panel, cx);
}

fn session_count(panel: &Entity<TerminalPanel>, cx: &mut VisualTestContext) -> usize {
    panel.read_with(cx, |p, _| p.session_count())
}

fn idle_prompt(panel: &Entity<TerminalPanel>, cx: &mut VisualTestContext) -> bool {
    panel.read_with(cx, |p, _| p.active_follow().is_some_and(|f| f.prompt_state() == PromptState::Idle))
}

#[gpui_kit::test]
fn t254_typing_exit_closes_that_tab_and_the_others_stay(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let (ws, panel, cx) = open_terminal(cx, &env, "Independent");
    let first = panel.read_with(cx, |p, _| p.active_tab_id());
    cx.update(|window, cx| window.click("terminal-new-session", cx));
    settle_until(&ws, cx, "second session at its prompt", |cx| session_count(&panel, cx) == 2 && idle_prompt(&panel, cx));

    keys(&ws, cx, "e x i t enter");
    settle_until(&ws, cx, "exited tab closed", |cx| session_count(&panel, cx) == 1);

    assert_eq!(panel.read_with(cx, |p, _| p.active_tab_id()), first, "the other session stays");
    assert!(ws.read_with(cx, |w, _| w.terminal_open), "the pane stays open");
    close_terminal(&panel, cx);
}

#[gpui_kit::test]
fn t254_a_shell_that_dies_later_without_typing_keeps_its_tab_labelled_exited(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    // Like a login script that fails after a delay, or `ssh` timing out.
    let shell = env.root.join("late-failing-shell");
    std::fs::write(&shell, "#!/bin/sh\nsleep 0.3\nexit 1\n").unwrap();
    std::fs::set_permissions(&shell, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    let (ws, panel, cx) = open_terminal_with_shell(cx, &env, &shell);
    cx.executor().advance_clock(std::time::Duration::from_secs(5));
    settle_until(&ws, cx, "exited label", |cx| has_label(cx, "Session 1, exited"));
    for _ in 0..3 {
        cx.executor().advance_clock(std::time::Duration::from_secs(2));
        settle(&ws, cx);
    }

    assert_eq!(session_count(&panel, cx), 1, "no close and no respawn loop");
    assert!(has_label(cx, "Session 1, exited"), "the exited tab stays");
    assert!(ws.read_with(cx, |w, _| w.terminal_open), "the pane stays open");
    close_terminal(&panel, cx);
}

#[gpui_kit::test]
fn t254_closing_a_tab_left_of_the_active_one_keeps_the_active_tab(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let (ws, panel, cx) = open_terminal_with_shell(cx, &env, Path::new(FAILING_SHELL));
    settle_until(&ws, cx, "first session", |cx| session_count(&panel, cx) == 1);
    let first = panel.read_with(cx, |p, _| p.active_tab_id());
    cx.update(|window, cx| window.click("terminal-new-session", cx));
    cx.update(|window, cx| window.click("terminal-new-session", cx));
    settle_until(&ws, cx, "three sessions", |cx| session_count(&panel, cx) == 3);
    panel.update_in(cx, |p, window, cx| p.activate_tab(1, window, cx));
    let middle = panel.read_with(cx, |p, _| p.active_tab_id());

    cx.update(|window, cx| window.click(("terminal-tab-close", first), cx));
    settle(&ws, cx);

    assert_eq!(session_count(&panel, cx), 2);
    assert_eq!(panel.read_with(cx, |p, _| p.active_tab_id()), middle, "keystrokes still go to the same shell");
    close_terminal(&panel, cx);
}

#[gpui_kit::test]
fn t254_the_last_session_closing_in_a_hidden_pane_leaves_the_focus_alone(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let (ws, panel, cx) = open_terminal_with_shell(cx, &env, Path::new(FAILING_SHELL));
    settle_until(&ws, cx, "first session", |cx| session_count(&panel, cx) == 1);
    ws.update_in(cx, |w, window, cx| {
        w.toggle_terminal(window, cx);
        w.start_path_edit(window, cx);
    });
    settle(&ws, cx);
    let path_field = ws.read_with(cx, |w, cx| w.path_input.read(cx).focus_handle(cx));
    assert!(cx.update(|window, _| path_field.is_focused(window)));

    panel.update_in(cx, |p, window, cx| p.close_tab(0, window, cx));
    settle(&ws, cx);

    assert!(cx.update(|window, _| path_field.is_focused(window)), "the path field keeps the keyboard");
    assert!(!ws.read_with(cx, |w, _| w.terminal_open), "the pane stays hidden");
    close_terminal(&panel, cx);
}

#[gpui_kit::test]
fn t254_exiting_the_last_shell_hides_the_pane_and_f4_opens_a_fresh_one(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let (ws, panel, cx) = open_terminal(cx, &env, "Independent");
    let first = panel.read_with(cx, |p, _| p.active_tab_id());

    // Typed by the user: a wanted exit.
    keys(&ws, cx, "e x i t enter");
    settle_until(&ws, cx, "pane hidden", |cx| !ws.read_with(cx, |w, _| w.terminal_open));
    let browser = ws.read_with(cx, |w, _| w.pane_focus[w.active_pane].clone());
    assert!(cx.update(|window, _| browser.is_focused(window)), "the browser has the keyboard");

    keys(&ws, cx, "f4");
    settle_until(&ws, cx, "fresh session at its prompt", |cx| session_count(&panel, cx) == 1 && idle_prompt(&panel, cx));
    assert!(ws.read_with(cx, |w, _| w.terminal_open));
    assert_ne!(panel.read_with(cx, |p, _| p.active_tab_id()), first, "a new shell, not the exited one");
    assert!(cx.update(|window, cx| panel.focus_handle(cx).is_focused(window)), "the terminal has the keyboard");
    close_terminal(&panel, cx);
}

#[gpui_kit::test]
fn t288_tab_and_shift_tab_reach_the_shell_and_focus_stays_in_the_terminal(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let (ws, panel, cx) = open_terminal(cx, &env, "Independent");
    let terminal_focused = |cx: &mut VisualTestContext| cx.update(|window, cx| panel.focus_handle(cx).is_focused(window));
    assert!(terminal_focused(cx), "the terminal has focus after opening");
    test_pty::WRITES.lock().unwrap().clear();

    keys(&ws, cx, "tab shift-tab");

    // Cloned first: a failing assert must not poison the lock for the other tests.
    let writes = test_pty::WRITES.lock().unwrap().clone();
    assert_eq!(writes, vec![b"\t".to_vec(), b"\x1b[Z".to_vec()]);
    assert!(terminal_focused(cx), "focus stays in the terminal");
    close_terminal(&panel, cx);
}

/// T-680: in the terminal ⌘↑ jumps to the top of the scrollback and ⌘↓ back to the live screen; neither
/// runs Go Up in the browser nor types into the shell.
#[gpui_kit::test]
fn t680_cmd_up_and_down_scroll_to_the_top_of_the_scrollback_and_back(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let (ws, panel, cx) = open_terminal(cx, &env, "Independent");
    keys(&ws, cx, "s e q space 1 space 2 0 0 enter");
    let lines = |cx: &mut VisualTestContext| panel.read_with(cx, |p, _| p.visible_lines());
    settle_until(&ws, cx, "the seq output", |cx| lines(cx).iter().any(|line| line == "200"));
    let live = lines(cx);
    let browser_at = location(&ws, cx);
    test_pty::WRITES.lock().unwrap().clear();

    keys(&ws, cx, "cmd-up");
    assert!(lines(cx).iter().any(|line| line == "1"), "the first line is in view: {:?}", lines(cx));
    assert_eq!(location(&ws, cx), browser_at, "⌘↑ did not go up in the browser");

    keys(&ws, cx, "cmd-down");
    assert_eq!(lines(cx), live, "back on the live screen");
    assert_nothing_written();
    close_terminal(&panel, cx);
}

/// ⌥↑/⌥↓ page through the scrollback without writing to the shell; on the alternate screen
/// they go to the program.
#[gpui_kit::test]
fn alt_up_and_down_page_through_the_scrollback(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let (ws, panel, cx) = open_terminal(cx, &env, "Independent");
    keys(&ws, cx, "s e q space 1 space 2 0 0 enter");
    let lines = |cx: &mut VisualTestContext| panel.read_with(cx, |p, _| p.visible_lines());
    settle_until(&ws, cx, "the seq output", |cx| lines(cx).iter().any(|line| line == "200"));
    let live = lines(cx);
    let page = live.len();
    let first_number = |lines: &[String]| lines.iter().find_map(|line| line.parse::<usize>().ok()).expect("a number in view");
    let live_first = first_number(&live);
    test_pty::WRITES.lock().unwrap().clear();

    keys(&ws, cx, "alt-up");
    let paged = lines(cx);
    assert_eq!(first_number(&paged) + page, live_first, "one page up: {paged:?}");
    assert!(!paged.iter().any(|line| line == "1"), "not yet at the top: {paged:?}");

    keys(&ws, cx, "alt-down");
    assert_eq!(lines(cx), live, "back on the live screen");
    assert_nothing_written();

    keys(&ws, cx, "p r i n t f space ' \\ e [ ? 1 0 4 9 h ' enter");
    let alternate =
        |cx: &mut VisualTestContext| panel.read_with(cx, |p, _| p.active_mouse_mode().is_some_and(|mode| mode.alternate_scroll));
    settle_until(&ws, cx, "the alternate screen", alternate);
    test_pty::WRITES.lock().unwrap().clear();
    keys(&ws, cx, "alt-up");
    assert_eq!(test_pty::WRITES.lock().unwrap().clone(), [b"\x1b[1;3A".to_vec()], "the program gets ⌥↑");
    close_terminal(&panel, cx);
}

/// macOS terminal editing keys reach the shell, none taken by an app binding: ⌥←/→ by word, ⌘←/→
/// to the line's ends, ⌘⌫ and ⌥⌫ delete, F-keys for full-screen programs.
#[gpui_kit::test]
fn mac_editing_and_function_keys_reach_the_shell(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let (ws, panel, cx) = open_terminal(cx, &env, "Independent");
    test_pty::WRITES.lock().unwrap().clear();

    keys(&ws, cx, "alt-left alt-right cmd-left cmd-right alt-backspace cmd-backspace ctrl-right f5");

    let writes = test_pty::WRITES.lock().unwrap().clone();
    let expected: [&[u8]; 8] = [b"\x1bb", b"\x1bf", b"\x01", b"\x05", b"\x1b\x7f", b"\x15", b"\x1b[1;5C", b"\x1b[15~"];
    assert_eq!(writes, expected.map(<[u8]>::to_vec));
    close_terminal(&panel, cx);
}

/// Dragging over output selects it, ⌘C copies it and types nothing; a double-click takes a word.
#[gpui_kit::test]
fn a_mouse_drag_selects_output_and_cmd_c_copies_it(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let (ws, panel, cx) = open_terminal(cx, &env, "Independent");
    keys(&ws, cx, "e c h o space e r r o r : space b a d enter");
    let row = |cx: &mut VisualTestContext| panel.read_with(cx, |p, _| p.visible_lines().iter().position(|line| line == "error: bad"));
    settle_until(&ws, cx, "the echo output", |cx| row(cx).is_some());
    let row = row(cx).expect("output row") as f32;
    let (bounds, cell) = panel.read_with(cx, |p, _| p.grid_geometry());
    let line = (bounds.size.height / panel.read_with(cx, |p, _| p.visible_lines().len()) as f32).floor();
    let at = |col: f32| point(bounds.origin.x + cell * col, bounds.origin.y + line * (row + 0.5));
    test_pty::WRITES.lock().unwrap().clear();

    cx.simulate_mouse_down(at(0.1), MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_move(at(4.9), Some(MouseButton::Left), Modifiers::none());
    cx.simulate_mouse_up(at(4.9), MouseButton::Left, Modifiers::none());
    keys(&ws, cx, "cmd-c");
    assert_eq!(cx.read_from_clipboard().and_then(|item| item.text()).as_deref(), Some("error"));
    assert_nothing_written();

    let down =
        MouseDownEvent { position: at(8.5), button: MouseButton::Left, modifiers: Modifiers::none(), click_count: 2, first_mouse: false };
    cx.simulate_event(down);
    cx.simulate_mouse_up(at(8.5), MouseButton::Left, Modifiers::none());
    keys(&ws, cx, "cmd-c");
    assert_eq!(cx.read_from_clipboard().and_then(|item| item.text()).as_deref(), Some("bad"), "a double-click takes the word");
    close_terminal(&panel, cx);
}

/// The centre of the visible cell at `(row, col)`.
fn cell_centre(panel: &Entity<TerminalPanel>, cx: &mut VisualTestContext, row: usize, col: usize) -> Point<Pixels> {
    let (bounds, cell) = panel.read_with(cx, |p, _| p.grid_geometry());
    let line = (bounds.size.height / panel.read_with(cx, |p, _| p.visible_lines().len()) as f32).floor();
    point(bounds.origin.x + cell * (col as f32 + 0.5), bounds.origin.y + line * (row as f32 + 0.5))
}

fn wheel_up(cx: &mut VisualTestContext, at: Point<Pixels>, lines: f32) {
    cx.simulate_event(ScrollEvent { position: at, delta: ScrollDelta::Lines(point(0., lines)), ..ScrollEvent::default() });
}

/// Once the program turns on SGR mouse tracking, clicks and the wheel go to it as reports and
/// select nothing; Shift held keeps the mouse for selecting.
#[gpui_kit::test]
fn a_program_that_tracks_the_mouse_gets_clicks_and_wheel_and_shift_still_selects(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let (ws, panel, cx) = open_terminal(cx, &env, "Independent");
    keys(&ws, cx, "p r i n t f space ' \\ e [ ? 1 0 0 0 h \\ e [ ? 1 0 0 6 h ' enter");
    let tracking = |cx: &mut VisualTestContext| panel.read_with(cx, |p, _| p.active_mouse_mode().map(|mode| (mode.tracking, mode.sgr)));
    settle_until(&ws, cx, "mouse tracking", |cx| tracking(cx) == Some((MouseTracking::Click, true)));
    test_pty::WRITES.lock().unwrap().clear();

    let at = cell_centre(&panel, cx, 2, 4);
    cx.simulate_mouse_down(at, MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_up(at, MouseButton::Left, Modifiers::none());
    wheel_up(cx, at, 2.);
    let writes = test_pty::WRITES.lock().unwrap().clone();
    let expected: [&[u8]; 4] = [b"\x1b[<0;5;3M", b"\x1b[<0;5;3m", b"\x1b[<64;5;3M", b"\x1b[<64;5;3M"];
    assert_eq!(writes, expected.map(<[u8]>::to_vec));
    keys(&ws, cx, "cmd-c");
    assert_eq!(cx.read_from_clipboard().and_then(|item| item.text()), None, "a reported click selects nothing");

    test_pty::WRITES.lock().unwrap().clear();
    let shift = Modifiers::shift();
    let (start, end) = (cell_centre(&panel, cx, 0, 0), cell_centre(&panel, cx, 0, 5));
    cx.simulate_mouse_down(start, MouseButton::Left, shift);
    cx.simulate_mouse_move(end, Some(MouseButton::Left), shift);
    cx.simulate_mouse_up(end, MouseButton::Left, shift);
    assert_nothing_written();
    keys(&ws, cx, "cmd-c");
    assert!(cx.read_from_clipboard().and_then(|item| item.text()).is_some_and(|text| !text.is_empty()), "Shift-drag selects");
    close_terminal(&panel, cx);
}

/// On the alternate screen without mouse tracking the wheel sends arrow keys, so `less` scrolls.
#[gpui_kit::test]
fn the_wheel_sends_arrow_keys_on_the_alternate_screen(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let (ws, panel, cx) = open_terminal(cx, &env, "Independent");
    keys(&ws, cx, "p r i n t f space ' \\ e [ ? 1 0 4 9 h ' enter");
    let alternate =
        |cx: &mut VisualTestContext| panel.read_with(cx, |p, _| p.active_mouse_mode().is_some_and(|mode| mode.alternate_scroll));
    settle_until(&ws, cx, "the alternate screen", alternate);
    test_pty::WRITES.lock().unwrap().clear();

    let at = cell_centre(&panel, cx, 1, 1);
    wheel_up(cx, at, 2.);
    let writes = test_pty::WRITES.lock().unwrap().clone();
    assert_eq!(writes.len(), 1);
    assert!(writes[0] == b"\x1b[A\x1b[A" || writes[0] == b"\x1bOA\x1bOA", "two Up arrows, got {:?}", writes[0]);
    close_terminal(&panel, cx);
}

/// A point `lines` rows above the grid's top edge, in its first column.
fn above_grid(panel: &Entity<TerminalPanel>, cx: &mut VisualTestContext, lines: f32) -> Point<Pixels> {
    let (bounds, cell) = panel.read_with(cx, |p, _| p.grid_geometry());
    let line = bounds.size.height / panel.read_with(cx, |p, _| p.visible_lines().len()) as f32;
    point(bounds.origin.x + cell * 0.5, bounds.origin.y - line * lines)
}

fn autoscroll_ticks(ws: &Entity<Workspace>, cx: &mut VisualTestContext, ticks: usize) {
    for _ in 0..ticks {
        cx.executor().advance_clock(std::time::Duration::from_millis(50));
        settle(ws, cx);
    }
}

/// A selection drag held above the grid scrolls the scrollback on a timer without moving the mouse,
/// the selection grows into the scrollback, and a release outside the terminal ends it.
#[gpui_kit::test]
fn a_selection_drag_above_the_grid_scrolls_back_until_released_outside(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let (ws, panel, cx) = open_terminal(cx, &env, "Independent");
    keys(&ws, cx, "s e q space 1 0 1 space 1 6 0 enter");
    let lines = |cx: &mut VisualTestContext| panel.read_with(cx, |p, _| p.visible_lines());
    settle_until(&ws, cx, "the seq output", |cx| lines(cx).iter().any(|line| line == "160"));
    let screen = lines(cx);
    let first = screen.iter().find_map(|line| line.parse::<u32>().ok()).expect("a number on screen");
    let row = screen.iter().position(|line| line == "160").expect("last number row");

    let (start, outside) = (cell_centre(&panel, cx, row, 0), above_grid(&panel, cx, 1.5));
    cx.simulate_mouse_down(start, MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_move(outside, Some(MouseButton::Left), Modifiers::none());
    autoscroll_ticks(&ws, cx, 5);
    assert_ne!(lines(cx), screen, "the view scrolled back while the mouse stood still");

    cx.simulate_mouse_up(outside, MouseButton::Left, Modifiers::none());
    let released = lines(cx);
    autoscroll_ticks(&ws, cx, 5);
    assert_eq!(lines(cx), released, "a release outside the terminal stops the scrolling");
    keys(&ws, cx, "cmd-c");
    let copied = cx.read_from_clipboard().and_then(|item| item.text()).unwrap_or_default();
    let earlier = (first - 1).to_string();
    assert!(copied.lines().any(|line| line == earlier), "the selection reaches the scrollback line {earlier}: {copied:?}");
    close_terminal(&panel, cx);
}

/// A program that got a left press gets its release even when the mouse is let go outside the
/// terminal; a release out there without a press in the terminal is not reported.
#[gpui_kit::test]
fn a_program_gets_the_release_of_a_press_let_go_outside_the_terminal(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let (ws, panel, cx) = open_terminal(cx, &env, "Independent");
    keys(&ws, cx, "p r i n t f space ' \\ e [ ? 1 0 0 0 h \\ e [ ? 1 0 0 6 h ' enter");
    let tracking = |cx: &mut VisualTestContext| panel.read_with(cx, |p, _| p.active_mouse_mode().map(|mode| (mode.tracking, mode.sgr)));
    settle_until(&ws, cx, "mouse tracking", |cx| tracking(cx) == Some((MouseTracking::Click, true)));
    test_pty::WRITES.lock().unwrap().clear();

    let (press, outside) = (cell_centre(&panel, cx, 2, 4), above_grid(&panel, cx, 3.));
    cx.simulate_mouse_down(press, MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_move(outside, Some(MouseButton::Left), Modifiers::none());
    cx.simulate_mouse_up(outside, MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_down(outside, MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_up(outside, MouseButton::Left, Modifiers::none());
    // Shift at the release does not take a reported press away from the program; nor does a middle
    // button let go outside.
    cx.simulate_mouse_down(press, MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_up(press, MouseButton::Left, Modifiers::shift());
    cx.simulate_mouse_down(press, MouseButton::Middle, Modifiers::none());
    cx.simulate_mouse_up(outside, MouseButton::Middle, Modifiers::none());
    let writes = test_pty::WRITES.lock().unwrap().clone();
    let expected: [&[u8]; 6] = [b"\x1b[<0;5;3M", b"\x1b[<0;1;1m", b"\x1b[<0;5;3M", b"\x1b[<0;5;3m", b"\x1b[<1;5;3M", b"\x1b[<1;1;1m"];
    assert_eq!(writes, expected.map(<[u8]>::to_vec));
    close_terminal(&panel, cx);
}

/// Echoes `text` in the shell and returns the row it shows on and a point in its cells.
fn echoed_row(
    ws: &Entity<Workspace>,
    panel: &Entity<TerminalPanel>,
    cx: &mut VisualTestContext,
    keystrokes: &str,
    text: &str,
) -> impl Fn(f32) -> Point<Pixels> + use<> {
    keys(ws, cx, keystrokes);
    let row = |cx: &mut VisualTestContext| panel.read_with(cx, |p, _| p.visible_lines().iter().position(|line| line == text));
    settle_until(ws, cx, "the echoed line", |cx| row(cx).is_some());
    let row = row(cx).expect("output row") as f32;
    let (bounds, cell) = panel.read_with(cx, |p, _| p.grid_geometry());
    let line = (bounds.size.height / panel.read_with(cx, |p, _| p.visible_lines().len()) as f32).floor();
    move |col: f32| point(bounds.origin.x + cell * col, bounds.origin.y + line * (row + 0.5))
}

fn drag(cx: &mut VisualTestContext, from: Point<Pixels>, to: Point<Pixels>) {
    cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_move(to, Some(MouseButton::Left), Modifiers::none());
    cx.simulate_mouse_up(to, MouseButton::Left, Modifiers::none());
}

fn copied(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> Option<String> {
    keys(ws, cx, "cmd-c");
    cx.read_from_clipboard().and_then(|item| item.text())
}

/// Shift-click moves the end of a selection; a typed key then drops it, so ⌘C copies nothing.
#[gpui_kit::test]
fn shift_click_extends_the_selection_and_a_typed_key_clears_it(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let (ws, panel, cx) = open_terminal(cx, &env, "Independent");
    let at = echoed_row(&ws, &panel, cx, "e c h o space e r r o r : space b a d enter", "error: bad");

    drag(cx, at(0.1), at(4.9));
    cx.simulate_mouse_down(at(9.9), MouseButton::Left, Modifiers::shift());
    cx.simulate_mouse_up(at(9.9), MouseButton::Left, Modifiers::shift());
    assert_eq!(copied(&ws, cx).as_deref(), Some("error: bad"), "Shift-click extends the selection to the click");

    keys(&ws, cx, "x");
    cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string("untouched".into()));
    assert_eq!(copied(&ws, cx).as_deref(), Some("untouched"), "the typed key cleared the selection");
    close_terminal(&panel, cx);
}

/// ⌘A selects the whole terminal text and types nothing.
#[gpui_kit::test]
fn cmd_a_selects_all_the_terminal_text(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let (ws, panel, cx) = open_terminal(cx, &env, "Independent");
    let _ = echoed_row(&ws, &panel, cx, "e c h o space a l l space t e x t enter", "all text");
    test_pty::WRITES.lock().unwrap().clear();

    keys(&ws, cx, "cmd-a");
    let text = copied(&ws, cx).unwrap_or_default();
    assert!(text.lines().any(|line| line == "all text"), "⌘A took the output: {text:?}");
    assert_nothing_written();
    close_terminal(&panel, cx);
}

/// A drag into the padding right of a full-width line ends on the right of its last cell, so the last
/// character is copied.
#[gpui_kit::test]
fn a_drag_past_the_right_edge_selects_the_last_character(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let (ws, panel, cx) = open_terminal(cx, &env, "Independent");
    let (_, cols) = panel.read_with(cx, |p, _| p.active_grid_size()).expect("grid size");
    let width: Vec<String> = cols.to_string().chars().map(String::from).collect();
    let keystrokes = format!("p r i n t f space ' % 0 {} d \\ n ' space 7 enter", width.join(" "));
    let full = format!("{}7", "0".repeat(cols - 1));
    let at = echoed_row(&ws, &panel, cx, &keystrokes, &full);

    // A fraction under one half past the last column: clamped alone, it would be the cell's left side.
    drag(cx, at(cols as f32 - 0.9), at(cols as f32 + 0.2));
    assert_eq!(copied(&ws, cx).as_deref(), Some("7"));
    close_terminal(&panel, cx);
}
