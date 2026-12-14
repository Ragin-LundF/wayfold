//! First-run welcome sheet (spec next-wave 09, NW-71..73): the few things a new user easily misses, each
//! with the control Settings uses for it. Nothing changes until a control is clicked; Done and Escape only close.

use crate::app::settings_model::Settings;
use crate::terminal_view::FOLDER_SYNC_SETTING;
use crate::ui::settings::tabs::{
    LABEL_KEY_PRESET, fda_status, folder_sync_checkbox, hint, key_preset_control, section, section_with_icon, separated,
};
use crate::ui::settings::{HandlerIo, follow_focus, handler_io, handler_row, is_wayfold, macos_limit, make_default_viewer, viewer_name};
use crate::ui::shell::dialog_chrome::{self, footer, primary_button};
use crate::ui::shell::theme::palette;
use crate::ui::shell::workspace::Workspace;
use gpui_kit::component::button::Button;
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::{Disableable as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::cell::Cell;

pub(crate) const LABEL_SHORTCUTS: &str = "Show keyboard shortcuts: every key WayFold knows, on one sheet";

pub struct WelcomeSheet {
    io: HandlerIo,
    workspace: WeakEntity<Workspace>,
    /// `NSFileViewer` as read when the sheet opened, then after each click; `None` is unset (Finder).
    handler: Option<String>,
    failed: bool,
    /// One per row, so Tab into a row below the fold scrolls it into view (Large text can overflow).
    row_focus: [FocusHandle; ROWS],
    rows_scroll: ScrollHandle,
    focused_row: Option<usize>,
}

const ROWS: usize = 5;

/// At the first start of a new user: opens the sheet once. Marked as shown when it opens, so a quit
/// without an answer does not show it again.
pub fn offer_welcome(workspace: &Entity<Workspace>, window: &mut Window, cx: &mut App) {
    if cx.global::<Settings>().welcome_shown {
        return;
    }
    Settings::update(cx, |s| s.welcome_shown = true);
    open_welcome(workspace.downgrade(), window, cx);
}

/// Opens the sheet (Help > Welcome…); the shown flag is left alone. Focus starts on Done, so Return
/// out of habit closes the sheet and never changes a setting.
pub(crate) fn open_welcome(workspace: WeakEntity<Workspace>, window: &mut Window, cx: &mut App) {
    let io = handler_io();
    let handler = (io.read)();
    crate::ui::fileops::fda::recheck(cx);
    let view = cx.new(|cx| WelcomeSheet {
        io,
        workspace,
        handler,
        failed: false,
        row_focus: std::array::from_fn(|_| cx.focus_handle()),
        rows_scroll: ScrollHandle::new(),
        focused_row: None,
    });
    let done_focus = cx.focus_handle();
    let first = Cell::new(true);
    dialog_chrome::open(window, cx, move |dialog, window, cx| {
        if first.replace(false) {
            done_focus.focus(window, cx);
        }
        dialog.title("Welcome to WayFold").w(px(560.)).child(view.clone()).footer(
            footer(cx).child(
                primary_button("welcome-done").track_focus(&done_focus).label("Done").on_click(|_, window, cx| window.close_dialog(cx)),
            ),
        )
    });
}

impl WelcomeSheet {
    fn make_default(&mut self, cx: &mut Context<Self>) {
        let change = make_default_viewer(&self.io, self.handler.clone(), &self.workspace, cx);
        self.handler = change.handler;
        self.failed = change.failed;
        cx.notify();
    }

    fn default_manager_row(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let row = section("Default file manager", "folder-check", cx).child(hint(macos_limit(), cx));
        if is_wayfold(self.handler.as_deref()) {
            return row.child(note("WayFold is already the default file manager.".into(), palette(cx).muted));
        }
        // shortcut: an app other than Finder shows as its bundle id (no LaunchServices lookup here), upgrade if users see one.
        let current = viewer_name(self.handler.as_deref(), &|_| None);
        let state = handler_row(current, false, "", self.failed, self.io.own_bundle.is_some());
        let p = palette(cx);
        // At most one shows: a failure needs a click, which a disabled button never gets.
        let note_line = state
            .failure
            .map(|f| (format!("⚠ {f} Settings > General explains why."), p.warning))
            .or(state.reason.map(|r| (r.to_string(), p.muted)));
        row.child(
            h_flex().child(
                primary_button("welcome-default")
                    .label(state.button)
                    .accessibility_label(state.button_label)
                    .disabled(!state.enabled)
                    .on_click(cx.listener(|v, _, _, cx| v.make_default(cx))),
            ),
        )
        .when_some(note_line, |d, (text, color)| d.child(note(text, color)))
    }

    fn shortcuts_row(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let workspace = self.workspace.clone();
        section("Keyboard shortcuts", "command", cx)
            .child(hint("Every key WayFold knows on one sheet, any time from Help > Keyboard Shortcuts.", cx))
            .child(h_flex().child(
                Button::new("welcome-shortcuts").label("Show Keyboard Shortcuts").accessibility_label(LABEL_SHORTCUTS).on_click(
                    move |_, window, cx| {
                        window.close_dialog(cx);
                        let _ = workspace.update(cx, |w, cx| w.open_shortcuts(window, cx));
                    },
                ),
            ))
    }
}

impl Render for WelcomeSheet {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        follow_focus(&self.row_focus, &self.rows_scroll, &mut self.focused_row, window, cx);
        let (fda_pill, fda_icon) = fda_status(cx);
        let fda_granted = crate::ui::fileops::fda::granted(cx);
        let rows = [
            self.default_manager_row(cx).into_any_element(),
            section("Terminal folder sync", "square-terminal", cx)
                .child(hint(FOLDER_SYNC_SETTING, cx))
                .child(folder_sync_checkbox(cx))
                .into_any_element(),
            section_with_icon("Full Disk Access", fda_icon, cx)
                .child(hint(crate::ui::fileops::fda::WHY, cx))
                .child(
                    h_flex()
                        .gap_2()
                        .items_center()
                        .child(fda_pill)
                        .when(!fda_granted, |d| d.child(crate::ui::fileops::fda::grant_button("welcome-fda"))),
                )
                .into_any_element(),
            section(LABEL_KEY_PRESET, "keyboard", cx)
                .child(hint("Finder keys, or Commander keys that put copy, move, new folder and Trash on F5–F8.", cx))
                .child(key_preset_control(cx))
                .into_any_element(),
            self.shortcuts_row(cx).into_any_element(),
        ];
        let rows = rows.into_iter().zip(&self.row_focus).enumerate().map(|(ix, (row, focus))| separated(ix, row, cx).track_focus(focus));
        v_flex().gap_3().child(hint("Settings has these too.", cx)).child(
            div()
                .relative()
                .child(
                    v_flex()
                        .id("welcome-rows")
                        .debug_selector(|| "welcome-rows".into())
                        .max_h(px(520.))
                        .overflow_y_scroll()
                        .track_scroll(&self.rows_scroll)
                        .gap_3()
                        .children(rows),
                )
                .vertical_scrollbar(&self.rows_scroll),
        )
    }
}

/// The default file manager row's state line, labelled so tests (and screen readers) can read it.
fn note(text: String, color: Hsla) -> impl IntoElement {
    div().id("welcome-default-note").text_sm().text_color(color).aria_label(text.clone()).child(text).test_support()
}
