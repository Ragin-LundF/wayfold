//! Select by pattern (FW-08): a glob over the active tab's visible rows with a live match count;
//! Enter (or Select) replaces the selection with the matches.

use crate::ui::fileops::{field, footer};
use crate::ui::theme::palette;
use crate::ui::workspace::Workspace;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{Disableable as _, WindowExt as _, v_flex};
use gpui_kit::*;
use std::cell::Cell;
use wayfold_core::fs::Entry;
use wayfold_core::search::name_glob;

pub struct SelectPatternView {
    input: Entity<InputState>,
    workspace: WeakEntity<Workspace>,
    count: usize,
    valid: bool,
    _subscription: Subscription,
}

impl SelectPatternView {
    fn new(workspace: WeakEntity<Workspace>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("e.g. *.jpg"));
        // Return reaches `select` through the dialog's `on_ok` (its Enter binding wins over the field).
        let subscription = cx.subscribe(&input, |this, _, ev: &InputEvent, cx| {
            if matches!(ev, InputEvent::Change) {
                this.recount(cx);
            }
        });
        Self { input, workspace, count: 0, valid: true, _subscription: subscription }
    }

    fn recount(&mut self, cx: &mut Context<Self>) {
        let pattern = self.input.read(cx).value().to_string();
        self.valid = pattern.trim().is_empty() || name_glob(&pattern).is_some();
        self.count = self.workspace.upgrade().map_or(0, |w| matching_rows(w.read(cx), &pattern).len());
        cx.notify();
    }

    /// Selects the matches and closes; with no match the dialog stays open so the pattern can be fixed.
    /// Matches are taken afresh: the listing may have reloaded since the count was shown.
    fn select(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let pattern = self.input.read(cx).value().to_string();
        let selected = self.workspace.update(cx, |w, cx| {
            let matches = matching_rows(w, &pattern);
            if matches.is_empty() {
                return false;
            }
            let mut tab = w.tab().clone();
            tab.select_all(&matches);
            *w.tab_mut() = tab;
            cx.notify();
            true
        });
        if selected.unwrap_or(false) {
            window.close_dialog(cx);
            let _ = self.workspace.update(cx, |w, cx| w.focus_browser(window, cx));
        } else {
            self.recount(cx);
        }
    }

    pub(crate) fn count_label(&self) -> String {
        match self.count {
            _ if !self.valid => "Invalid pattern".into(),
            0 => "No matching items".into(),
            1 => "1 matching item".into(),
            n => format!("{n} matching items"),
        }
    }
}

fn matching_rows<'a>(w: &'a Workspace, pattern: &str) -> Vec<&'a Entry> {
    let Some(glob) = name_glob(pattern) else { return vec![] };
    w.rows().into_iter().filter(|e| glob.is_match(&e.name)).collect()
}

impl Render for SelectPatternView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = palette(cx);
        v_flex()
            .child(field("Pattern (case-insensitive)", Input::new(&self.input)))
            .child(div().id("select-pattern-count").text_sm().text_color(p.muted).child(self.count_label()))
    }
}

impl Workspace {
    pub(crate) fn select_pattern_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let workspace = cx.entity().downgrade();
        let view = cx.new(|cx| SelectPatternView::new(workspace, window, cx));
        #[cfg(test)]
        {
            self.dialog_view = Some(AnyView::from(view.clone()).downgrade());
        }
        let first = Cell::new(true);
        window.open_dialog(cx, move |dialog, window, cx| {
            if first.replace(false) {
                view.read(cx).input.focus_handle(cx).focus(window, cx);
            }
            let (select, on_enter, none) = (view.clone(), view.clone(), view.read(cx).count == 0);
            dialog
                .title("Select Matching…")
                .w(px(480.))
                .child(view.clone())
                .on_ok(move |_, window, cx| {
                    on_enter.update(cx, |v, cx| v.select(window, cx));
                    false
                })
                .footer(
                    footer(cx)
                        .child(Button::new("select-pattern-cancel").label("Cancel").on_click(|_, window, cx| window.close_dialog(cx)))
                        .child(
                            Button::new("select-pattern-ok")
                                .primary()
                                .label("Select")
                                .disabled(none)
                                .on_click(move |_, window, cx| select.update(cx, |v, cx| v.select(window, cx))),
                        ),
                )
        });
    }
}
