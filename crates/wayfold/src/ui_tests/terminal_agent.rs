//! Spec 08 T5: the agent status row, the tab badges, the hidden panel's footer badge, the
//! disabled follow controls, the folder chip and the agent poll. A real `/bin/zsh` runs in the
//! sessions; the agent is fed to the tracker (`feed_agent`) or stands in as a fake foreground
//! (`test_foreground`). No real agent ever runs. Spec 08 T6: the one-time jump to a new agent's folder.

use super::harness::{Env, keys, settle, settle_until};
use super::terminal::{FAILING_SHELL, close_terminal, open_terminal, open_terminal_with_shell};
use crate::app::actions::GoBack;
use crate::app::settings_model::Settings;
use crate::terminal_view::{
    AGENT_JUMP_GRACE, AgentRow, FOLLOW_MODE_WHILE_AGENT, NOT_WHILE_AGENT, TerminalPanel, TerminalPanelEvent, test_foreground, test_pty,
};
use crate::ui::shell::workspace::Workspace;
use crate::ui_tests::settings::tabs::saved_settings_match;
use gpui_kit::test::{TestQueryExt as _, TestWindowExt as _};
use gpui_kit::{Entity, Focusable as _, VisualTestContext};
use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;
use wayfold_core::terminal::{AgentStatus, BlockedKind, ForegroundProcess, ProgramState, PromptState};

fn claude_in(cwd: PathBuf) -> Option<ForegroundProcess> {
    Some(ForegroundProcess { pid: 4242, name: "claude".into(), cwd: Some(cwd) })
}

fn shell_back() -> Option<ForegroundProcess> {
    Some(ForegroundProcess { pid: 4241, name: "zsh".into(), cwd: None })
}

fn status(state: ProgramState) -> AgentStatus {
    AgentStatus { state, app: Some("claude-code".into()), kind: None, id: None, progress: None, title: None, msg: None }
}

fn feed(
    panel: &Entity<TerminalPanel>,
    cx: &mut VisualTestContext,
    index: usize,
    fg: Option<ForegroundProcess>,
    statuses: Vec<AgentStatus>,
) {
    panel.update(cx, |p, cx| p.feed_agent(index, fg, statuses, cx));
    cx.run_until_parked();
}

fn row(panel: &Entity<TerminalPanel>, cx: &mut VisualTestContext) -> Option<AgentRow> {
    let now = cx.executor().now();
    panel.read_with(cx, |p, _| p.active_agent_row(now))
}

fn row_drawn(cx: &mut VisualTestContext) -> bool {
    cx.update(|window, cx| window.render_frame(cx));
    cx.debug_bounds("terminal-agent-row").is_some()
}

/// The accessible label of a button, from the last drawn frame (no extra draw).
fn label(cx: &mut VisualTestContext, id: &'static str) -> Option<String> {
    cx.update(|window, _| window.find(id).label().map(str::to_owned))
}

pub(super) fn has_label(cx: &mut VisualTestContext, label: &str) -> bool {
    cx.update(|window, cx| {
        window.render_frame(cx);
        window.try_find_by_label(label).is_some()
    })
}

#[gpui_kit::test]
fn t5_the_row_shows_each_state_and_goes_when_the_shell_is_back(cx: &mut gpui_kit::TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let (_ws, panel, cx) = open_terminal(cx, &env, "Independent");
    assert!(!row_drawn(cx), "no agent, no row");

    feed(&panel, cx, 0, claude_in(env.work()), vec![]);
    let running = row(&panel, cx).expect("agent row");
    assert!(row_drawn(cx));
    assert_eq!((running.name, running.look.pill.as_str(), running.task), ("Claude Code", "Running", None), "fallback task: no task text");
    assert_eq!(running.folder, Some(env.work()));

    let fg = claude_in(env.work());
    let working = AgentStatus { progress: Some(40), title: Some("Fix login bug".into()), ..status(ProgramState::Working) };
    let blocked =
        AgentStatus { kind: Some(BlockedKind::Permission), msg: Some("Trust this folder?".into()), ..status(ProgramState::Blocked) };
    let question = AgentStatus { kind: Some(BlockedKind::Question), ..status(ProgramState::Blocked) };
    let auth = AgentStatus { kind: Some(BlockedKind::Auth), ..status(ProgramState::Blocked) };
    let cases = [
        (working, "Working 40%", Some("Fix login bug"), Some(40)),
        (blocked, "Waiting for permission", Some("Trust this folder?"), None),
        (question, "Waiting for answer", Some("Fix login bug"), None),
        (auth, "Sign-in needed", Some("Fix login bug"), None),
        (status(ProgramState::Done), "Finished", Some("Fix login bug"), None),
        (status(ProgramState::Error), "Error", Some("Fix login bug"), None),
        (status(ProgramState::Idle), "Ready", Some("Fix login bug"), None),
        (status(ProgramState::Unknown), "Running", Some("Fix login bug"), None),
    ];
    for (sent, pill, task, progress) in cases {
        feed(&panel, cx, 0, fg.clone(), vec![sent]);
        let shown = row(&panel, cx).expect("agent row");
        assert_eq!((shown.look.pill.as_str(), shown.task.as_deref(), shown.progress), (pill, task, progress));
        assert!(row_drawn(cx), "{pill}: row drawn");
    }

    feed(&panel, cx, 0, shell_back(), vec![]);
    assert_eq!(row(&panel, cx), None);
    assert!(!row_drawn(cx), "shell back in the foreground: the row goes at once");
    close_terminal(&panel, cx);
}

#[gpui_kit::test]
fn t5_a_non_active_tab_shows_its_agent_state_in_its_label_and_tooltip(cx: &mut gpui_kit::TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let (ws, panel, cx) = open_terminal(cx, &env, "Independent");
    cx.update(|window, cx| window.click("terminal-new-session", cx));
    settle_until(&ws, cx, "second session", |cx| has_label(cx, "Session 2"));

    let blocked = AgentStatus { kind: Some(BlockedKind::Permission), ..status(ProgramState::Blocked) };
    feed(&panel, cx, 0, claude_in(env.work()), vec![blocked]);
    assert!(has_label(cx, "Session 1, Claude Code, waiting for permission"), "badge on the non-active tab");
    assert!(has_label(cx, "Session 2"), "a session without an agent keeps its plain label");
    assert!(!row_drawn(cx), "the row follows the active session, which has no agent");

    panel.update_in(cx, |p, window, cx| p.activate_tab(0, window, cx));
    assert!(row_drawn(cx), "activating the agent's session shows its row");
    close_terminal(&panel, cx);
}

#[gpui_kit::test]
fn t5_the_hidden_panel_puts_the_most_urgent_agent_state_on_the_terminal_button(cx: &mut gpui_kit::TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let (ws, panel, cx) = open_terminal(cx, &env, "Independent");
    let fg = claude_in(env.work());
    feed(&panel, cx, 0, fg.clone(), vec![status(ProgramState::Working)]);
    settle(&ws, cx);
    assert_eq!(label(cx, "footer-terminal").as_deref(), Some("Terminal"), "panel shown: no badge");

    ws.update_in(cx, |w, window, cx| w.toggle_terminal(window, cx));
    settle(&ws, cx);
    assert_eq!(label(cx, "footer-terminal").as_deref(), Some("Terminal, Agent working"));

    // Changes while hidden reach the footer without any other redraw.
    feed(&panel, cx, 0, fg.clone(), vec![AgentStatus { kind: Some(BlockedKind::Question), ..status(ProgramState::Blocked) }]);
    settle(&ws, cx);
    assert_eq!(label(cx, "footer-terminal").as_deref(), Some("Terminal, Agent waiting"));
    feed(&panel, cx, 0, fg.clone(), vec![status(ProgramState::Done)]);
    settle(&ws, cx);
    assert_eq!(label(cx, "footer-terminal").as_deref(), Some("Terminal, Agent finished"));
    feed(&panel, cx, 0, fg, vec![status(ProgramState::Idle)]);
    settle(&ws, cx);
    assert_eq!(label(cx, "footer-terminal").as_deref(), Some("Terminal"), "nothing for Ready");
    close_terminal(&panel, cx);
}

#[gpui_kit::test]
fn rd10_the_activity_card_shows_the_agent_and_a_click_opens_and_focuses_the_terminal(cx: &mut gpui_kit::TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let (ws, panel, cx) = open_terminal(cx, &env, "Independent");
    ws.update_in(cx, |w, window, cx| w.toggle_terminal(window, cx));
    settle(&ws, cx);
    let agent_row = |cx: &mut VisualTestContext| {
        cx.update(|window, cx| {
            window.render_frame(cx);
            window.try_find("activity-agent").and_then(|e| e.label().map(str::to_owned))
        })
    };
    assert_eq!(agent_row(cx), None, "no agent, no row");

    feed(&panel, cx, 0, claude_in(env.work()), vec![status(ProgramState::Idle)]);
    settle(&ws, cx);
    let ready = agent_row(cx).expect("a Ready agent shows in the card too");
    assert!(ready.starts_with("Claude Code: ") && ready.ends_with(", show terminal"), "{ready}");
    assert_eq!(label(cx, "footer-terminal").as_deref(), Some("Terminal"), "the key still shows nothing for Ready");

    feed(&panel, cx, 0, claude_in(env.work()), vec![status(ProgramState::Working)]);
    settle(&ws, cx);
    let shown = agent_row(cx).expect("the card shows the agent");
    assert!(shown.starts_with("Claude Code: working"), "{shown}");

    cx.update(|window, cx| window.click("activity-agent", cx));
    settle(&ws, cx);
    assert!(ws.read_with(cx, |w, _| w.terminal_open), "the click opened the terminal");
    let focus = panel.read_with(cx, |p, cx| p.focus_handle(cx));
    assert!(cx.update(|window, cx| focus.contains_focused(window, cx)), "the terminal has the focus");
    close_terminal(&panel, cx);
}

#[gpui_kit::test]
fn t5_follow_mode_and_sync_now_are_disabled_while_an_agent_runs(cx: &mut gpui_kit::TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let (_ws, panel, cx) = open_terminal(cx, &env, "Follow browser");
    let disabled = |cx: &mut VisualTestContext, select_label: &str| {
        cx.update(|window, cx| {
            window.render_frame(cx);
            (window.find("terminal-sync-now").disabled(), window.find_by_label(select_label).disabled())
        })
    };
    assert_eq!(disabled(cx, "Follow mode"), (None, None), "enabled with shell integration and no agent");

    feed(&panel, cx, 0, claude_in(env.work()), vec![]);
    assert_eq!(disabled(cx, FOLLOW_MODE_WHILE_AGENT), (Some(true), Some(true)), "the select's label gives the reason");
    let tooltip = cx.update(|window, _| window.find("terminal-sync-now").description().map(str::to_owned));
    assert_eq!(tooltip.as_deref(), Some("Not available while an agent runs"));
    assert_eq!(NOT_WHILE_AGENT, "Not available while an agent runs");

    feed(&panel, cx, 0, shell_back(), vec![]);
    assert_eq!(disabled(cx, "Follow mode"), (None, None), "enabled again once the shell is back");
    close_terminal(&panel, cx);
}

#[gpui_kit::test]
fn t5_the_folder_chip_shows_the_agent_folder_in_the_bound_pane_and_back_undoes_it_with_the_jump_off(cx: &mut gpui_kit::TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let shop = env.work().join("shop");
    std::fs::create_dir(&shop).unwrap();
    let (ws, panel, cx) = open_terminal(cx, &env, "Independent");
    cx.update(|_, cx| cx.global_mut::<Settings>().open_agent_folder = false);
    feed(&panel, cx, 0, claude_in(shop.clone()), vec![]);
    let location = |cx: &mut VisualTestContext| ws.read_with(cx, |w, _| w.tab().location.clone());
    assert_eq!(location(cx), env.work(), "with the automatic jump off, the row alone navigates nothing");

    cx.update(|window, cx| {
        window.render_frame(cx);
        let label = format!("Show agent folder in the browser: {}", shop.display());
        assert_eq!(window.find("terminal-agent-folder").label(), Some(label.as_str()), "the full path, however long");
        window.click("terminal-agent-folder", cx);
    });
    settle(&ws, cx);
    assert_eq!(location(cx), shop);

    cx.dispatch_action(GoBack);
    settle(&ws, cx);
    assert_eq!(location(cx), env.work(), "an ordinary navigation: Back returns");
    close_terminal(&panel, cx);
}

/// How often `panel` or `ws` asked to re-render while `frames` frames of 16 ms went by.
fn redraws_over_frames(ws: &Entity<Workspace>, panel: &Entity<TerminalPanel>, cx: &mut VisualTestContext, frames: usize) -> usize {
    let count = Rc::new(Cell::new(0));
    let (panel_count, ws_count) = (count.clone(), count.clone());
    let _observers = cx.update(|_, cx| {
        [
            cx.observe(panel, move |_, _| panel_count.set(panel_count.get() + 1)),
            cx.observe(ws, move |_, _| ws_count.set(ws_count.get() + 1)),
        ]
    });
    for _ in 0..frames {
        cx.executor().advance_clock(Duration::from_millis(16));
        cx.update(|window, cx| {
            window.simulate_next_frame(cx);
            window.render_frame(cx);
        });
    }
    count.get()
}

#[gpui_kit::test]
fn t5_a_working_spinner_redraws_neither_the_panel_nor_the_workspace(cx: &mut gpui_kit::TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let (ws, panel, cx) = open_terminal(cx, &env, "Independent");
    feed(&panel, cx, 0, claude_in(env.work()), vec![status(ProgramState::Working)]);
    settle(&ws, cx);
    redraws_over_frames(&ws, &panel, cx, 2);
    assert_eq!(redraws_over_frames(&ws, &panel, cx, 10), 0, "row and tab spinner turn in the scene");

    ws.update_in(cx, |w, window, cx| w.toggle_terminal(window, cx));
    settle(&ws, cx);
    assert_eq!(label(cx, "footer-terminal").as_deref(), Some("Terminal, Agent working"));
    redraws_over_frames(&ws, &panel, cx, 2);
    assert_eq!(redraws_over_frames(&ws, &panel, cx, 10), 0, "the footer spinner turns in the scene");
    close_terminal(&panel, cx);
}

#[gpui_kit::test]
fn t5_focus_on_the_row_moves_to_the_terminal_when_the_agent_ends(cx: &mut gpui_kit::TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let (ws, panel, cx) = open_terminal(cx, &env, "Independent");
    feed(&panel, cx, 0, claude_in(env.work()), vec![]);
    assert!(row_drawn(cx));
    let row_focus = panel.read_with(cx, |p, _| p.agent_row_focus());
    cx.update(|window, cx| {
        row_focus.focus(window, cx);
        window.render_frame(cx);
    });
    assert!(cx.update(|window, _| row_focus.is_focused(window)));

    feed(&panel, cx, 0, shell_back(), vec![]);
    assert!(!row_drawn(cx));
    settle(&ws, cx);
    assert!(cx.update(|window, cx| panel.focus_handle(cx).is_focused(window)), "focus lands in the terminal, not nowhere");
    close_terminal(&panel, cx);
}

#[gpui_kit::test]
fn t5_a_shell_that_exits_at_once_keeps_its_tab_labelled_exited(cx: &mut gpui_kit::TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let (ws, panel, cx) = open_terminal_with_shell(cx, &env, Path::new(FAILING_SHELL));
    settle_until(&ws, cx, "exited label", |cx| has_label(cx, "Session 1, exited"));
    for _ in 0..3 {
        cx.executor().advance_clock(Duration::from_secs(2));
        settle(&ws, cx);
    }
    assert!(has_label(cx, "Session 1, exited"), "the failed shell stays so its message can be read");
    assert_eq!(panel.read_with(cx, |p, _| p.session_count()), 1, "no respawn loop");
    assert!(ws.read_with(cx, |w, _| w.terminal_open), "the pane stays open");
    close_terminal(&panel, cx);
}

/// Resets the fake foreground even when the test fails.
pub(super) struct FakeAgent;

impl FakeAgent {
    pub(super) fn new(fg: Option<ForegroundProcess>) -> Self {
        *test_foreground::FAKE.lock().unwrap() = fg;
        Self
    }
}

impl Drop for FakeAgent {
    fn drop(&mut self) {
        *test_foreground::FAKE.lock().unwrap() = None;
    }
}

/// How often the session `id` was polled so far.
fn samples(id: u64) -> usize {
    test_foreground::POLLS.lock().unwrap().iter().filter(|polled| **polled == id).count()
}

/// One poll interval on the test clock; the sample itself runs on the real `wp-proc` thread.
pub(super) fn tick(ws: &Entity<Workspace>, cx: &mut VisualTestContext) {
    cx.executor().advance_clock(Duration::from_secs(1));
    settle(ws, cx);
    std::thread::sleep(Duration::from_millis(20));
    settle(ws, cx);
}

/// Ticks the poll clock until `done` holds (at most 5 polls).
pub(super) fn tick_until(ws: &Entity<Workspace>, cx: &mut VisualTestContext, what: &str, done: impl Fn(&mut VisualTestContext) -> bool) {
    for _ in 0..5 {
        if done(cx) {
            return;
        }
        tick(ws, cx);
    }
    assert!(done(cx), "{what} did not happen within 5 polls");
}

#[gpui_kit::test]
fn t5_each_session_is_polled_until_it_exits_or_closes(cx: &mut gpui_kit::TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let (ws, panel, cx) = open_terminal(cx, &env, "Independent");
    let _fake = FakeAgent::new(claude_in(env.work()));
    tick_until(&ws, cx, "polled agent", |cx| panel.read_with(cx, |p, _| p.agent_state(0).is_some()));
    let first = panel.read_with(cx, |p, _| p.active_tab_id());
    let before = samples(first);
    tick(&ws, cx);
    tick(&ws, cx);
    assert!(samples(first) > before, "a running session is polled every second");

    // An untyped exit keeps its tab, so the exited session stays beside the running one.
    cx.update(|_, cx| cx.global_mut::<Settings>().terminal_shell = Some(FAILING_SHELL.into()));
    cx.update(|window, cx| window.click("terminal-new-session", cx));
    settle_until(&ws, cx, "second session exited", |cx| has_label(cx, "Session 2, exited"));
    let second = panel.read_with(cx, |p, _| p.active_tab_id());
    let exited = samples(second);
    for _ in 0..3 {
        tick(&ws, cx);
    }
    assert_eq!(samples(second), exited, "the exited session is not polled any more");

    cx.update(|window, cx| window.click(("terminal-tab-close", first), cx));
    settle(&ws, cx);
    assert_eq!(panel.read_with(cx, |p, _| p.session_count()), 1);
    let closed = samples(first);
    for _ in 0..3 {
        tick(&ws, cx);
    }
    assert_eq!(samples(first), closed, "the closed session is not polled any more");
    close_terminal(&panel, cx);
}

#[gpui_kit::test]
fn t5_the_agent_folder_setting_is_on_by_default_and_the_checkbox_saves_it(cx: &mut gpui_kit::TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let (ws, cx) = super::harness::open(cx, &env);
    assert!(cx.read(|cx| cx.global::<Settings>().open_agent_folder));
    keys(&ws, cx, "cmd-, cmd-1");
    let mut presses = 0;
    while cx.update(|window, cx| {
        window.render_frame(cx);
        window.find("settings-open-agent-folder").focused()
    }) != Some(true)
    {
        assert!(presses < 40, "Tab never reached the agent folder checkbox");
        keys(&ws, cx, "tab");
        presses += 1;
    }
    cx.update(|window, cx| window.press("space", cx));
    saved_settings_match(&ws, cx, |s| !s.open_agent_folder);
}

/// Counts the automatic `AgentFolder` jumps the panel asks for while the returned subscription lives.
fn count_jumps(panel: &Entity<TerminalPanel>, cx: &mut VisualTestContext) -> (Rc<Cell<usize>>, gpui_kit::Subscription) {
    let jumps = Rc::new(Cell::new(0));
    let counter = jumps.clone();
    let subscription = cx.update(|_, cx| {
        cx.subscribe(panel, move |_, event: &TerminalPanelEvent, _| {
            if matches!(event, TerminalPanelEvent::AgentFolder(_)) {
                counter.set(counter.get() + 1);
            }
        })
    });
    (jumps, subscription)
}

fn agent(pid: i32, cwd: PathBuf) -> Option<ForegroundProcess> {
    Some(ForegroundProcess { pid, name: "claude".into(), cwd: Some(cwd) })
}

fn location(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> PathBuf {
    ws.read_with(cx, |w, _| w.tab().location.clone())
}

/// Lets the user-move grace run out on the test clock.
fn wait_out_the_grace(ws: &Entity<Workspace>, cx: &mut VisualTestContext) {
    cx.executor().advance_clock(AGENT_JUMP_GRACE);
    settle(ws, cx);
}

#[gpui_kit::test]
fn t6_each_agent_start_opens_its_folder_once_and_back_undoes_it(cx: &mut gpui_kit::TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let (shop, other) = (env.work().join("shop"), env.work().join("other"));
    std::fs::create_dir(&shop).unwrap();
    std::fs::create_dir(&other).unwrap();
    let (ws, panel, cx) = open_terminal(cx, &env, "Independent");
    let (jumps, _subscription) = count_jumps(&panel, cx);

    feed(&panel, cx, 0, agent(4240, env.work()), vec![]);
    assert_eq!(jumps.get(), 0, "the pane already shows the agent's folder");
    feed(&panel, cx, 0, shell_back(), vec![]);

    feed(&panel, cx, 0, agent(4242, shop.clone()), vec![]);
    settle(&ws, cx);
    assert_eq!((jumps.get(), location(&ws, cx)), (1, shop.clone()), "a new agent: one jump to its folder");

    cx.dispatch_action(GoBack);
    settle(&ws, cx);
    assert_eq!(location(&ws, cx), env.work(), "an ordinary navigation: Back undoes it");

    wait_out_the_grace(&ws, cx);
    let working = AgentStatus { title: Some("Fix login bug".into()), ..status(ProgramState::Working) };
    for statuses in [vec![working], vec![status(ProgramState::Blocked)], vec![status(ProgramState::Done)]] {
        feed(&panel, cx, 0, agent(4242, shop.clone()), statuses);
    }
    feed(&panel, cx, 0, agent(4242, other.clone()), vec![]);
    settle(&ws, cx);
    assert_eq!((jumps.get(), location(&ws, cx)), (1, env.work()), "status, title and cwd changes never jump");

    feed(&panel, cx, 0, agent(4243, other.clone()), vec![]);
    settle(&ws, cx);
    assert_eq!((jumps.get(), location(&ws, cx)), (2, other), "a new pid is a new start");
    close_terminal(&panel, cx);
}

#[gpui_kit::test]
fn t6_only_the_active_session_jumps_and_the_private_alias_is_the_same_folder(cx: &mut gpui_kit::TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let shop = env.work().join("shop");
    std::fs::create_dir(&shop).unwrap();
    let (ws, panel, cx) = open_terminal(cx, &env, "Independent");
    let (jumps, _subscription) = count_jumps(&panel, cx);
    cx.update(|window, cx| window.click("terminal-new-session", cx));
    settle_until(&ws, cx, "second session", |cx| has_label(cx, "Session 2"));

    feed(&panel, cx, 0, agent(4242, shop.clone()), vec![]);
    settle(&ws, cx);
    assert_eq!((jumps.get(), location(&ws, cx)), (0, env.work()), "an agent in a background session leaves the pane alone");

    panel.update_in(cx, |p, window, cx| p.activate_tab(0, window, cx));
    wait_out_the_grace(&ws, cx);
    feed(&panel, cx, 0, shell_back(), vec![]);
    // The temp folder is `/private/var/…`; the agent may report the `/var/…` spelling.
    let alias = PathBuf::from("/").join(env.work().strip_prefix("/private").expect("temp dir under /private"));
    feed(&panel, cx, 0, agent(4243, alias), vec![]);
    settle(&ws, cx);
    assert_eq!(jumps.get(), 0, "/private/… is the folder the pane already shows");
    close_terminal(&panel, cx);
}

#[gpui_kit::test]
fn t6_no_jump_while_the_user_searches(cx: &mut gpui_kit::TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let shop = env.work().join("shop");
    std::fs::create_dir(&shop).unwrap();
    let (ws, panel, cx) = open_terminal(cx, &env, "Independent");
    ws.update(cx, |w, cx| {
        w.search.scope = crate::ui::browser::search::Scope::Recursive;
        crate::ui::browser::search::run_search(w, "a".into(), cx);
    });
    settle_until(&ws, cx, "search finished", |cx| ws.read_with(cx, |w, _| !w.search.running));
    assert!(ws.read_with(cx, |w, _| w.search.active_for(w.tab().id)), "a search is shown");
    wait_out_the_grace(&ws, cx);

    feed(&panel, cx, 0, agent(4242, shop), vec![]);
    settle(&ws, cx);
    let searching = ws.read_with(cx, |w, _| w.search.active_for(w.tab().id));
    assert_eq!((location(&ws, cx), searching), (env.work(), true), "the search stays, the pane does not move");
    close_terminal(&panel, cx);
}

#[gpui_kit::test]
fn t6_no_jump_with_the_setting_off_or_without_a_known_folder(cx: &mut gpui_kit::TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let shop = env.work().join("shop");
    std::fs::create_dir(&shop).unwrap();
    let (ws, panel, cx) = open_terminal(cx, &env, "Independent");
    let (jumps, _subscription) = count_jumps(&panel, cx);

    feed(&panel, cx, 0, Some(ForegroundProcess { pid: 4242, name: "claude".into(), cwd: None }), vec![]);
    feed(&panel, cx, 0, agent(4242, shop.clone()), vec![]);
    assert_eq!(jumps.get(), 0, "cwd unknown at the start: no jump, and none when it shows up later");
    feed(&panel, cx, 0, shell_back(), vec![]);

    cx.update(|_, cx| cx.global_mut::<Settings>().open_agent_folder = false);
    feed(&panel, cx, 0, agent(4243, shop), vec![]);
    settle(&ws, cx);
    assert_eq!((jumps.get(), location(&ws, cx)), (0, env.work()), "setting off: the browser stays");
    close_terminal(&panel, cx);
}

#[gpui_kit::test]
fn t6_no_jump_right_after_the_user_moved_the_pane(cx: &mut gpui_kit::TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let (shop, mine) = (env.work().join("shop"), env.work().join("mine"));
    std::fs::create_dir(&shop).unwrap();
    std::fs::create_dir(&mine).unwrap();
    let (ws, panel, cx) = open_terminal(cx, &env, "Independent");
    let (jumps, _subscription) = count_jumps(&panel, cx);

    ws.update(cx, |w, cx| w.navigate(mine.clone(), cx));
    settle(&ws, cx);
    cx.executor().advance_clock(AGENT_JUMP_GRACE - Duration::from_millis(100));
    feed(&panel, cx, 0, agent(4242, shop.clone()), vec![]);
    settle(&ws, cx);
    assert_eq!((jumps.get(), location(&ws, cx)), (0, mine.clone()), "the user just moved the pane: it stays");

    feed(&panel, cx, 0, shell_back(), vec![]);
    cx.executor().advance_clock(Duration::from_millis(100));
    feed(&panel, cx, 0, agent(4243, shop.clone()), vec![]);
    settle(&ws, cx);
    assert_eq!((jumps.get(), location(&ws, cx)), (1, shop), "after the grace a new agent jumps");

    feed(&panel, cx, 0, shell_back(), vec![]);
    feed(&panel, cx, 0, agent(4244, mine.clone()), vec![]);
    settle(&ws, cx);
    assert_eq!((jumps.get(), location(&ws, cx)), (2, mine), "the jump itself is no user move");
    close_terminal(&panel, cx);
}

#[gpui_kit::test]
fn t6_nothing_is_written_to_the_pty_while_an_agent_runs(cx: &mut gpui_kit::TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let shop = env.work().join("shop");
    std::fs::create_dir(&shop).unwrap();
    // Follow browser is the mode that types: the jump moves the browser while the agent holds the shell.
    let (ws, panel, cx) = open_terminal(cx, &env, "Follow browser");
    let (jumps, _subscription) = count_jumps(&panel, cx);
    keys(&ws, cx, "c a t enter");
    settle_until(&ws, cx, "busy shell", |cx| panel.read_with(cx, |p, _| p.active_follow().unwrap().prompt_state() == PromptState::Busy));
    test_pty::WRITES.lock().unwrap().clear();

    feed(&panel, cx, 0, agent(4242, shop.clone()), vec![]);
    for state in [ProgramState::Working, ProgramState::Blocked, ProgramState::Done] {
        feed(&panel, cx, 0, agent(4242, shop.clone()), vec![status(state)]);
    }
    settle(&ws, cx);
    assert_eq!((jumps.get(), location(&ws, cx)), (1, shop));
    // Cloned first: a failing assert must not poison the lock for the other tests.
    let writes = test_pty::WRITES.lock().unwrap().clone();
    assert_eq!(writes, Vec::<Vec<u8>>::new(), "nothing typed into the PTY");
    close_terminal(&panel, cx);
}
