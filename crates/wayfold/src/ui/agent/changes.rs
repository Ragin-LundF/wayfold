//! NW-42 (T-364 R7-R10): the "Agent changes…" dialog lists what was logged while each agent worked, one
//! group per session (agent and folder, its active periods merged), newest first. It shows the log as it
//! was when the dialog opened; Clear empties the log. Like the marks, it claims a time and a folder only.

use crate::app::settings_model::Settings;
use crate::ui::agent::marks::AGENT_FOOTNOTE;
use crate::ui::browser::{format_time, icon};
use crate::ui::shell::dialog_chrome::{self, footer, primary_button};
use crate::ui::shell::theme::{Palette, palette};
use crate::ui::shell::workspace::Workspace;
use gpui_kit::base::TestTextExt as _;
use gpui_kit::base::actions::Confirm;
use gpui_kit::component::button::Button;
use gpui_kit::component::{Disableable as _, Sizable as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::path::{Path, PathBuf};
use wayfold_core::changes::{ChangeKind, MAX_PATHS_PER_WINDOW, SessionChanges, sessions};
use wayfold_core::terminal::AGENTS;

const ROW_H: f32 = 30.;
const LIMITED_NOTE: &str = "Showing the latest 5,000 changes of this period. Older ones were dropped.";
const _: () = assert!(MAX_PATHS_PER_WINDOW == 5_000, "update LIMITED_NOTE");
const LIST_H: f32 = 420.;
/// The empty state names the agents the terminal knows, and the ones it misses.
pub(crate) fn empty_note() -> String {
    let names: Vec<&str> = AGENTS.iter().map(|(_, name)| *name).collect();
    let agents = match names.split_last() {
        Some((last, [])) => last.to_string(),
        Some((last, rest)) => format!("{} and {last}", rest.join(", ")),
        None => "Agents".to_string(),
    };
    format!(
        "Nothing changed while an agent ran. {agents} are noticed when they run in WayFold's terminal; one started through node (an npm install) is not."
    )
}
const TRACKING_OFF: &str = "Track agent changes is off (Settings > General > Terminal).";

/// One line of the list: a session's heading, its "limited" note, or one change.
#[derive(Clone, Copy)]
enum Line {
    Heading(usize),
    Limited,
    Change(usize, usize),
}

pub struct AgentChangesView {
    pub(crate) sessions: Vec<SessionChanges>,
    lines: Vec<Line>,
    tracking: bool,
    workspace: WeakEntity<Workspace>,
}

impl AgentChangesView {
    fn new(w: &Workspace, workspace: WeakEntity<Workspace>, cx: &App) -> Self {
        let mut view = Self { sessions: Vec::new(), lines: Vec::new(), tracking: cx.global::<Settings>().track_agent_changes, workspace };
        view.show(sessions(w.agent_watch.windows.all(), &w.agent_watch.log));
        view
    }

    fn show(&mut self, sessions: Vec<SessionChanges>) {
        self.lines = sessions
            .iter()
            .enumerate()
            .flat_map(|(s, session)| {
                let limited = session.limited.then_some(Line::Limited);
                std::iter::once(Line::Heading(s)).chain(limited).chain((0..session.changes.len()).map(move |c| Line::Change(s, c)))
            })
            .collect();
        self.sessions = sessions;
    }

    /// Closes the dialog and shows the item in the browser (a file selected in its folder).
    pub(crate) fn reveal(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        window.close_dialog(cx);
        self.workspace
            .update(cx, |w, cx| {
                if !w.reveal(path.clone(), cx) {
                    w.notify_status(format!("Not found: {}", path.display()), cx);
                }
                w.focus_browser(window, cx);
            })
            .ok();
    }

    pub(crate) fn clear(&mut self, cx: &mut Context<Self>) {
        self.show(Vec::new());
        self.workspace
            .update(cx, |w, cx| {
                w.agent_watch.log.clear();
                cx.notify();
            })
            .ok();
        cx.notify();
    }

    /// Each session's folder, then its paths relative to it.
    pub(crate) fn list_text(&self) -> String {
        let mut text = String::new();
        for session in &self.sessions {
            text.push_str(&format!("{}\n", crate::demo::shown_path(&session.cwd)));
            for (path, _) in &session.changes {
                text.push_str(&format!("  {}\n", relative(path, &session.cwd)));
            }
        }
        text
    }

    fn heading(&self, s: usize, p: &Palette) -> AnyElement {
        let session = &self.sessions[s];
        let folder = crate::demo::shown_path(&session.cwd);
        let count = session.changes.len();
        let summary = format!("since {} · {count} {}", format_time(Some(session.started)), if count == 1 { "change" } else { "changes" });
        h_flex()
            .id(("agent-changes-session", s))
            .test_support()
            .role(Role::Heading)
            .aria_level(2)
            .aria_label(SharedString::from(format!("{} in {folder}, {summary}", session.agent)))
            .h(px(ROW_H))
            .px_3()
            .gap_2()
            .bg(p.panel)
            .text_sm()
            .child(icon("bot").small().text_color(p.accent))
            .child(div().flex_none().font_weight(FontWeight::SEMIBOLD).child(session.agent))
            .child(div().flex_1().min_w_0().truncate().text_color(p.muted).child(folder))
            .child(div().flex_none().text_xs().text_color(p.muted).child(summary))
            .into_any_element()
    }

    fn change_row(&self, line: usize, s: usize, c: usize, p: &Palette, cx: &mut Context<Self>) -> AnyElement {
        let session = &self.sessions[s];
        let (path, change) = &session.changes[c];
        let removed = change.kind == ChangeKind::Removed;
        let shown = relative(path, &session.cwd);
        let (show, on_return) = (path.clone(), path.clone());
        h_flex()
            .id(("agent-change", line))
            .h(px(ROW_H))
            .px_3()
            .gap_2()
            .text_sm()
            .border_b_1()
            .border_color(p.line.opacity(0.5))
            .child(div().flex_none().w(px(64.)).text_xs().text_color(p.muted).child(kind_label(change.kind)))
            .child(div().flex_1().min_w_0().truncate().when(removed, |d| d.line_through().text_color(p.muted)).child(shown.clone()))
            .child(div().flex_none().w(px(120.)).text_xs().text_color(p.muted).child(format_time(Some(change.at))))
            .when(!removed, |d| {
                d.child(
                    Button::new(("agent-change-show", line))
                        .xsmall()
                        .label("Show in Browser")
                        .accessibility_label(format!("Show {shown} in the browser"))
                        .on_click(cx.listener(move |v, _, window, cx| v.reveal(show.clone(), window, cx)))
                        // Return is the dialog's Confirm binding, which would close the dialog instead.
                        .on_action(cx.listener(move |v, _: &Confirm, window, cx| v.reveal(on_return.clone(), window, cx))),
                )
            })
            .into_any_element()
    }

    fn render_list(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let p = palette(cx);
        let list = uniform_list(
            "agent-changes",
            self.lines.len(),
            cx.processor(|v: &mut AgentChangesView, range: std::ops::Range<usize>, _, cx| {
                let p = palette(cx);
                range
                    .filter_map(|line| Some((line, *v.lines.get(line)?)))
                    .map(|(line, kind)| match kind {
                        Line::Heading(s) => v.heading(s, &p),
                        Line::Limited => div()
                            .h(px(ROW_H))
                            .px_3()
                            .flex()
                            .items_center()
                            .text_xs()
                            .text_color(p.warning)
                            .child(LIMITED_NOTE)
                            .test_text(LIMITED_NOTE)
                            .into_any_element(),
                        Line::Change(s, c) => v.change_row(line, s, c, &p, cx),
                    })
                    .collect()
            }),
        )
        .h_full();
        div().h(px(LIST_H)).border_1().border_color(p.line).rounded_md().child(list)
    }
}

fn kind_label(kind: ChangeKind) -> &'static str {
    match kind {
        ChangeKind::New => "New",
        ChangeKind::Changed => "Changed",
        ChangeKind::Removed => "Removed",
    }
}

fn relative(path: &Path, cwd: &Path) -> String {
    path.strip_prefix(cwd).unwrap_or(path).display().to_string()
}

impl Render for AgentChangesView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = palette(cx);
        let body = if self.sessions.is_empty() {
            let note = SharedString::from(if self.tracking { empty_note() } else { TRACKING_OFF.to_string() });
            div()
                .id("agent-changes-empty")
                .test_support()
                .aria_label(note.clone())
                .text_sm()
                .text_color(p.muted)
                .child(note)
                .into_any_element()
        } else {
            self.render_list(cx).into_any_element()
        };
        v_flex()
            .gap_3()
            .child(
                div()
                    .id("agent-changes-footnote")
                    .test_support()
                    .aria_label(AGENT_FOOTNOTE)
                    .text_xs()
                    .text_color(p.muted)
                    .child(AGENT_FOOTNOTE),
            )
            .child(body)
    }
}

impl Workspace {
    pub(crate) fn agent_changes_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let workspace = cx.entity().downgrade();
        let view = cx.new(|cx| AgentChangesView::new(self, workspace, cx));
        #[cfg(test)]
        {
            self.dialog_view = Some(AnyView::from(view.clone()).downgrade());
        }
        // The dialog would focus its first control, a row's button, and Return would show that file instead of closing.
        let close = cx.focus_handle();
        let close_focus = close.clone();
        dialog_chrome::open(window, cx, move |dialog, _, cx| {
            let empty = view.read(cx).sessions.is_empty();
            let (copy, clear) = (view.clone(), view.clone());
            dialog.title("Agent Changes").w(px(820.)).child(view.clone()).footer(
                footer(cx)
                    .child(Button::new("agent-changes-copy").label("Copy List").disabled(empty).on_click(move |_, _, cx| {
                        let text = copy.read(cx).list_text();
                        cx.write_to_clipboard(ClipboardItem::new_string(text));
                    }))
                    .child(
                        Button::new("agent-changes-clear")
                            .label("Clear")
                            .disabled(empty)
                            .on_click(move |_, _, cx| clear.update(cx, |v, cx| v.clear(cx))),
                    )
                    .child(div().flex_1())
                    .child(
                        primary_button("agent-changes-close")
                            .label("Close")
                            .track_focus(&close)
                            .on_click(|_, window, cx| window.close_dialog(cx)),
                    ),
            )
        });
        close_focus.focus(window, cx);
    }
}
