//! NW-41/42 (T-364): the "changed while an agent ran" marker and filter, and the "Agent changes…" dialog.
//! Changes go into the log directly (or through `log_agent_changes`) and agent windows into the tracker's
//! state by hand; no real agent runs.

use super::harness::{Env, dialog_open, keys, open, settle, settle_until};
use crate::app::actions::{ShowAgentChanges, ToggleAgentFilter};
use crate::app::settings_model::Settings;
use crate::ui::agent::changes::{AgentChangesView, empty_note};
use crate::ui::agent::marks::{AGENT_FOOTNOTE, AgentMarks};
use crate::ui::shell::workspace::Workspace;
use crate::ui_tests::terminal::open_terminal;
use gpui_kit::base::test_support::texts;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{Entity, SharedString, TestAppContext, VisualTestContext};
use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, SystemTime};
use wayfold_core::changes::{AgentSession, ChangeKind, GRACE, MAX_PATHS_PER_WINDOW, Observed, WindowId};
use wayfold_core::terminal::{AgentStatus, ForegroundProcess, ProgramState};

const FILES: [&str; 3] = ["edited.txt", "plain.txt", "gone.txt"];

fn log(ws: &Entity<Workspace>, cx: &mut VisualTestContext, path: PathBuf, kind: ChangeKind, window: WindowId) {
    ws.update(cx, |w, cx| {
        w.agent_watch.log.record(path, SystemTime::now(), kind, window);
        cx.notify();
    });
    settle(ws, cx);
}

/// Opens an agent window as the terminal's tracker would; returns its id.
fn agent_window(
    ws: &Entity<Workspace>,
    cx: &mut VisualTestContext,
    session: u64,
    agent: &'static str,
    cwd: &Path,
    at: SystemTime,
) -> WindowId {
    ws.update(cx, |w, _| {
        let session_agent = AgentSession { agent, cwd: cwd.to_path_buf(), active: true };
        w.agent_watch.windows.update(session, Some(&session_agent), at).opened.expect("a window opens")
    })
}

/// The names in `FILES` (below `dir`) whose row draws the agent marker.
fn marked(cx: &mut VisualTestContext, dir: &Path) -> Vec<&'static str> {
    cx.update(|window, cx| {
        window.render_frame(cx);
        FILES
            .into_iter()
            .filter(|name| window.try_find(SharedString::from(format!("agent-mark-{}", dir.join(name).display()))).is_some())
            .collect()
    })
}

fn label_of(cx: &mut VisualTestContext, id: String) -> Option<String> {
    cx.update(|window, cx| {
        window.render_frame(cx);
        window.try_find(SharedString::from(id)).and_then(|e| e.label().map(str::to_owned))
    })
}

/// Whether logging `path` through the watch path (not by hand) notifies the Workspace, i.e. re-renders it.
fn notifies(ws: &Entity<Workspace>, cx: &mut VisualTestContext, path: PathBuf, now: SystemTime) -> bool {
    let notified = Rc::new(Cell::new(false));
    let flag = notified.clone();
    let _subscription = cx.update(|_, cx| cx.observe(ws, move |_, _| flag.set(true)));
    let seen = Observed { exists: true, ..Observed::default() };
    ws.update(cx, |w, cx| w.log_agent_changes(vec![(path, seen)], now, cx));
    notified.get()
}

fn sorted_names(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> Vec<String> {
    let mut names = super::harness::names(ws, cx);
    names.sort();
    names
}

#[gpui_kit::test]
fn nw41_logged_rows_get_the_agent_marker_in_every_view_but_not_a_removal_and_through_a_link_too(cx: &mut TestAppContext) {
    let env = Env::new(&FILES);
    let (ws, cx) = open(cx, &env);
    let work = env.work();
    log(&ws, cx, work.join("edited.txt"), ChangeKind::Changed, WindowId(0));
    log(&ws, cx, work.join("gone.txt"), ChangeKind::Removed, WindowId(0));

    for view in ["cmd-1", "cmd-2", "cmd-3"] {
        keys(&ws, cx, view);
        assert_eq!(marked(cx, &work), ["edited.txt"], "{view}: a logged removal does not mark a row that is there");
    }
    // The Columns row is the one whose drawn label tests can read.
    let label = label_of(cx, work.join("edited.txt").display().to_string()).unwrap();
    assert!(label.contains(", changed while an agent ran"), "{label}");
    assert!(!label_of(cx, work.join("plain.txt").display().to_string()).unwrap().contains("agent"));

    // The browser spells the folder through a link; the log keeps the resolved path, as FSEvents reports it.
    let link = env.root.join("link");
    std::os::unix::fs::symlink(&work, &link).unwrap();
    ws.update(cx, |w, cx| w.navigate(link.clone(), cx));
    settle_until(&ws, cx, "the link's folder resolved", |cx| ws.read_with(cx, |w, _| w.folder_watch.canonical_form(&link) == work));
    assert_eq!(marked(cx, &link), ["edited.txt"]);
}

#[gpui_kit::test]
fn nw41_the_filter_shows_only_logged_rows_with_its_chip_also_in_search_results_and_escape_restores(cx: &mut TestAppContext) {
    let env = Env::new(&FILES);
    std::fs::create_dir(env.work().join("sub")).unwrap();
    std::fs::write(env.work().join("sub/deep.txt"), b"x").unwrap();
    let (ws, cx) = open(cx, &env);
    let work = env.work();
    log(&ws, cx, work.join("edited.txt"), ChangeKind::New, WindowId(0));

    cx.dispatch_action(ToggleAgentFilter);
    settle(&ws, cx);
    assert_eq!(sorted_names(&ws, cx), ["edited.txt"]);
    let chip = label_of(cx, "agent-filter-chip-0".into()).expect("the filter's chip");
    assert!(chip.starts_with("Changed while an agent ran: 1"), "{chip}");
    assert!(chip.contains(AGENT_FOOTNOTE), "the chip carries the footnote: {chip}");

    log(&ws, cx, work.join("plain.txt"), ChangeKind::Changed, WindowId(0));
    assert_eq!(sorted_names(&ws, cx), ["edited.txt", "plain.txt"], "a change logged while filtering shows up");

    log(&ws, cx, work.join("sub/deep.txt"), ChangeKind::Changed, WindowId(0));
    ws.update(cx, |w, cx| {
        w.search.scope = crate::ui::browser::search::Scope::Recursive;
        crate::ui::browser::search::run_search(w, "txt".into(), cx);
    });
    settle_until(&ws, cx, "the search", |cx| ws.read_with(cx, |w, _| !w.search.running && w.search.active_for(w.tab().id)));
    assert_eq!(sorted_names(&ws, cx), ["deep.txt", "edited.txt", "plain.txt"], "search results are filtered the same way");
    // The drawn results are those rows too, not every result.
    let drawn = |cx: &mut VisualTestContext, name: &str| {
        cx.debug_bounds(Box::leak(format!("result-row-{}", work.join(name).display()).into_boxed_str())).is_some()
    };
    assert!(drawn(cx, "edited.txt"));
    assert!(!drawn(cx, "gone.txt"), "an unlogged result is not drawn");
    let header = cx.update(|window, cx| {
        window.render_frame(cx);
        texts(window).iter().any(|t| t.text() == "3 result(s)")
    });
    assert!(header, "the header counts the drawn rows");
    let chip = label_of(cx, "agent-filter-chip-0".into()).expect("the chip shows with the search results");
    assert!(chip.starts_with("Changed while an agent ran: 3"), "the chip counts the drawn results: {chip}");
    ws.update(cx, |w, cx| {
        w.search.clear();
        cx.notify();
    });
    settle(&ws, cx);

    keys(&ws, cx, "escape");
    assert_eq!(sorted_names(&ws, cx), ["edited.txt", "gone.txt", "plain.txt", "sub"]);
    assert_eq!(label_of(cx, "agent-filter-chip-0".into()), None);
}

#[gpui_kit::test]
fn nw41_a_logged_change_re_renders_only_when_its_folder_is_shown(cx: &mut TestAppContext) {
    let env = Env::new(&FILES);
    std::fs::create_dir(env.work().join("sub")).unwrap();
    let (ws, cx) = open(cx, &env);
    let work = env.work();
    let now = SystemTime::now();
    agent_window(&ws, cx, 1, "Claude Code", &work, now);

    assert!(!notifies(&ws, cx, work.join("sub/hidden.txt"), now), "logged, but its folder is not shown");
    assert!(ws.read_with(cx, |w, _| w.agent_watch.log.get(&work.join("sub/hidden.txt")).is_some()));
    assert!(!notifies(&ws, cx, env.root.join("home/outside.txt"), now), "outside every agent window: not logged");
    assert!(notifies(&ws, cx, work.join("edited.txt"), now), "a shown row's mark");
}

#[gpui_kit::test]
fn nw41_the_filter_keeps_folders_holding_logged_paths_so_they_can_be_opened(cx: &mut TestAppContext) {
    let env = Env::new(&FILES);
    for dir in ["src/deep", "other"] {
        std::fs::create_dir_all(env.work().join(dir)).unwrap();
    }
    let (ws, cx) = open(cx, &env);
    let work = env.work();
    let now = SystemTime::now();
    agent_window(&ws, cx, 1, "Claude Code", &work, now);
    log(&ws, cx, work.join("other/gone.rs"), ChangeKind::Removed, WindowId(0));
    cx.dispatch_action(ToggleAgentFilter);
    settle(&ws, cx);
    assert_eq!(sorted_names(&ws, cx), Vec::<String>::new());

    assert!(notifies(&ws, cx, work.join("src/deep/x.rs"), now), "a kept folder row two levels up re-renders");
    settle(&ws, cx);
    assert_eq!(sorted_names(&ws, cx), ["src"], "src holds the logged path; other holds only a removal");
    keys(&ws, cx, "cmd-3");
    let row = |cx: &mut VisualTestContext, name: &str| label_of(cx, work.join(name).display().to_string()).is_some();
    assert!(row(cx, "src") && !row(cx, "other") && !row(cx, "plain.txt"), "the Columns view keeps the same rows");

    ws.update(cx, |w, cx| w.navigate(work.join("src"), cx));
    settle(&ws, cx);
    assert_eq!(sorted_names(&ws, cx), ["deep"]);
}

#[gpui_kit::test]
fn nw41_the_marker_tooltip_names_the_agent_its_folder_and_the_footnote(cx: &mut TestAppContext) {
    let env = Env::new(&FILES);
    let (ws, cx) = open(cx, &env);
    let work = env.work();
    let codex = agent_window(&ws, cx, 1, "Codex", &work, SystemTime::now());
    log(&ws, cx, work.join("edited.txt"), ChangeKind::Changed, codex);

    let tip = |cx: &mut VisualTestContext, name: &str| {
        ws.read_with(cx, |w, _| {
            let entry = w.cache.get(&work).and_then(|l| l.entries.iter().find(|e| e.name == name)).expect("a listed row");
            AgentMarks::of(w, &work).and_then(|marks| marks.tip(entry))
        })
    };
    let edited = tip(cx, "edited.txt").expect("a marked row has a tooltip");
    assert!(edited.starts_with(&format!("Changed while Codex was working in {}.", work.display())), "{edited}");
    assert!(edited.ends_with(AGENT_FOOTNOTE), "{edited}");
    assert_eq!(tip(cx, "plain.txt"), None);
}

/// T364-Q7: a logged file modified again after its run ended (plus grace) loses the robot in every view, the
/// filter and the label, and shows its recent mark again; one edited during the run keeps the robot.
#[gpui_kit::test]
fn t388_a_file_modified_after_the_run_ended_drops_the_robot_and_shows_the_recent_mark(cx: &mut TestAppContext) {
    let names = ["during.txt", "after.txt", "untouched.txt"];
    let env = Env::new(&names);
    let work = env.work();
    let now = SystemTime::now();
    let ended = now - Duration::from_secs(5 * 60);
    let stamp = |name: &str, at: SystemTime| std::fs::File::options().write(true).open(work.join(name)).unwrap().set_modified(at).unwrap();
    stamp("during.txt", ended - Duration::from_secs(60));
    stamp("after.txt", ended + GRACE + Duration::from_secs(1));
    let (ws, cx) = open(cx, &env);
    let claude = agent_window(&ws, cx, 1, "Claude Code", &work, ended - Duration::from_secs(10 * 60));
    ws.update(cx, |w, _| w.agent_watch.windows.update(1, None, ended));
    log(&ws, cx, work.join("during.txt"), ChangeKind::Changed, claude);
    log(&ws, cx, work.join("after.txt"), ChangeKind::Changed, claude);

    let drawn = |cx: &mut VisualTestContext, mark: &str| -> Vec<&str> {
        cx.update(|window, cx| {
            window.render_frame(cx);
            let id = |name: &str| SharedString::from(format!("{mark}-{}", work.join(name).display()));
            names.into_iter().filter(|name| window.try_find(id(name)).is_some()).collect()
        })
    };
    for view in ["cmd-1", "cmd-2", "cmd-3"] {
        keys(&ws, cx, view);
        assert_eq!(drawn(cx, "agent-mark"), ["during.txt"], "{view}");
        assert_eq!(drawn(cx, "recent-mark"), ["after.txt", "untouched.txt"], "{view}: the recent mark is back");
    }
    let label = label_of(cx, work.join("after.txt").display().to_string()).unwrap();
    assert!(label.contains(", changed recently") && !label.contains("agent"), "{label}");

    cx.dispatch_action(ToggleAgentFilter);
    settle(&ws, cx);
    assert_eq!(sorted_names(&ws, cx), ["during.txt"]);
    let chip = label_of(cx, "agent-filter-chip-0".into()).expect("the filter's chip");
    assert!(chip.starts_with("Changed while an agent ran: 1"), "{chip}");

    cx.dispatch_action(ShowAgentChanges);
    settle(&ws, cx);
    let list = dialog(&ws, cx).read_with(cx, |v, _| v.list_text());
    assert!(list.contains("  after.txt\n"), "the Agent Changes list keeps it: {list}");
}

#[gpui_kit::test]
fn nw42_the_dialog_lists_sessions_newest_first_reveals_on_click_and_return_and_clear_empties_it(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    for (dir, file) in [("one", "a.rs"), ("one", "old.rs"), ("two", "b.rs")] {
        std::fs::create_dir_all(env.work().join(dir)).unwrap();
        std::fs::write(env.work().join(dir).join(file), b"x").unwrap();
    }
    let (ws, cx) = open(cx, &env);
    let (one, two) = (env.work().join("one"), env.work().join("two"));
    let t = SystemTime::now();
    let claude = agent_window(&ws, cx, 1, "Claude Code", &one, t);
    let codex = agent_window(&ws, cx, 2, "Codex", &two, t + Duration::from_secs(60));
    log(&ws, cx, one.join("a.rs"), ChangeKind::Changed, claude);
    log(&ws, cx, one.join("gone.rs"), ChangeKind::Removed, claude);
    log(&ws, cx, two.join("b.rs"), ChangeKind::New, codex);

    cx.dispatch_action(ShowAgentChanges);
    settle(&ws, cx);
    let view = dialog(&ws, cx);
    let heads: Vec<_> = view.read_with(cx, |v, _| v.sessions.iter().map(|s| (s.agent, s.changes.len())).collect());
    assert_eq!(heads, [("Codex", 1), ("Claude Code", 2)], "newest session first");
    assert_eq!(label_of(cx, "agent-changes-footnote".into()).as_deref(), Some(AGENT_FOOTNOTE));
    let heading = cx.update(|window, cx| {
        window.render_frame(cx);
        let heading = window.find(("agent-changes-session", 0usize));
        (heading.role(), heading.label().map(str::to_owned))
    });
    assert_eq!(heading.0, Some(gpui_kit::Role::Heading));
    assert!(heading.1.is_some_and(|label| label.starts_with(&format!("Codex in {}, since ", two.display()))));
    // Lines: Codex heading, b.rs, Claude heading, gone.rs (newest), a.rs. A removal has nothing to show.
    let has_show = |cx: &mut VisualTestContext, line: usize| {
        cx.update(|window, cx| {
            window.render_frame(cx);
            window.try_find(("agent-change-show", line)).is_some()
        })
    };
    assert!(!has_show(cx, 3), "gone.rs was removed");
    assert!(view.read_with(cx, |v, _| v.list_text()).contains("  a.rs\n"), "Copy List gives paths relative to the folder");

    cx.update(|window, cx| window.click(("agent-change-show", 1usize), cx));
    settle(&ws, cx);
    assert!(!dialog_open(cx));
    let (location, selected) = ws.read_with(cx, |w, _| (w.tab().location.clone(), w.tab().selection.iter().cloned().collect::<Vec<_>>()));
    assert_eq!((location, selected), (two.clone(), vec![two.join("b.rs")]));

    // Return on a focused "Show in Browser" shows that file, it does not just close the dialog.
    cx.dispatch_action(ShowAgentChanges);
    settle(&ws, cx);
    let mut presses = 0;
    while cx.update(|window, cx| {
        window.render_frame(cx);
        window.find(("agent-change-show", 4usize)).focused()
    }) != Some(true)
    {
        assert!(presses < 20, "Tab never reached a.rs's button");
        keys(&ws, cx, "tab");
        presses += 1;
    }
    keys(&ws, cx, "enter");
    assert!(!dialog_open(cx));
    assert_eq!(ws.read_with(cx, |w, _| w.tab().location.clone()), one);

    cx.dispatch_action(ShowAgentChanges);
    settle(&ws, cx);
    keys(&ws, cx, "enter");
    assert!(!dialog_open(cx), "Return right after opening closes the dialog");
    assert_eq!(ws.read_with(cx, |w, _| w.tab().location.clone()), one, "and shows no file");
    // The closed dialog hands focus back after its exit transition, which runs on the test clock.
    cx.executor().advance_clock(std::time::Duration::from_secs(1));
    settle(&ws, cx);

    cx.dispatch_action(ShowAgentChanges);
    settle(&ws, cx);
    cx.update(|window, cx| window.click("agent-changes-clear", cx));
    settle(&ws, cx);
    assert!(ws.read_with(cx, |w, _| w.agent_watch.log.is_empty()));
    let note = label_of(cx, "agent-changes-empty".into()).expect("after Clear: the empty state");
    assert_eq!(note, empty_note());
    assert!(note.contains("Claude Code and Codex are noticed") && note.contains("node"), "{note}");
}

/// T364-D5: a session that hit the cap says so under its heading.
#[gpui_kit::test]
fn nw42_a_session_over_the_cap_says_older_changes_were_dropped(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let (ws, cx) = open(cx, &env);
    let work = env.work();
    let t = SystemTime::now();
    let claude = agent_window(&ws, cx, 1, "Claude Code", &work, t);
    ws.update(cx, |w, _| {
        for n in 0..=MAX_PATHS_PER_WINDOW {
            w.agent_watch.log.record(work.join(format!("f{n}.rs")), t, ChangeKind::New, claude);
        }
    });

    cx.dispatch_action(ShowAgentChanges);
    settle(&ws, cx);
    let note = "Showing the latest 5,000 changes of this period. Older ones were dropped.";
    assert!(cx.update(|window, cx| {
        window.render_frame(cx);
        texts(window).iter().any(|t| t.text() == note)
    }));
}

fn dialog(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> Entity<AgentChangesView> {
    let view = ws.read_with(cx, |w, _| w.dialog_view.as_ref().and_then(|v| v.upgrade()));
    view.and_then(|v| v.downcast::<AgentChangesView>().ok()).expect("the dialog shows an AgentChangesView")
}

#[gpui_kit::test]
fn nw42_the_agent_rows_changes_button_opens_the_dialog(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let (ws, panel, cx) = open_terminal(cx, &env, "Independent");
    cx.update(|_, cx| cx.global_mut::<Settings>().open_agent_folder = false);
    let claude = ForegroundProcess { pid: 4242, name: "claude".into(), cwd: Some(env.work()) };
    let working = AgentStatus {
        state: ProgramState::Working,
        app: Some("claude-code".into()),
        kind: None,
        id: None,
        progress: None,
        title: None,
        msg: None,
    };
    panel.update(cx, |p, cx| p.feed_agent(0, Some(claude), vec![working], cx));
    settle(&ws, cx);

    cx.update(|window, cx| {
        window.render_frame(cx);
        window.click("terminal-agent-changes", cx);
    });
    settle(&ws, cx);
    assert!(dialog_open(cx));
    dialog(&ws, cx);
}
