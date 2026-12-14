//! Move or copy to… (FW-19): a palette of visited folders, ranked by frecency and fuzzy-filtered by
//! the typed text. Return runs the dialog's primary mode on the highlighted folder (Move for
//! "Move or Copy to…", Copy for "Copy to…", RD-13), ⌥Return the other one.

use crate::ui::browser::folder_history::destination_hits;
use crate::ui::fileops::{folder_label, transfer_subject};
use crate::ui::shell::dialog_chrome;
use crate::ui::shell::workspace::Workspace;
use gpui_kit::base::actions::Confirm;
use gpui_kit::component::command::{Command, CommandItem, CommandState};
use gpui_kit::component::{ActiveTheme as _, WindowExt as _, h_flex};
use gpui_kit::*;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use wayfold_core::ops::TransferMode;

impl Workspace {
    /// Opens the dialog for the current selection; without a selection nothing happens (like FW-02).
    pub(crate) fn move_to_dialog(&mut self, primary: TransferMode, window: &mut Window, cx: &mut Context<Self>) {
        let sources: Rc<Vec<PathBuf>> = Rc::new(self.selected_entries().into_iter().map(|e| e.path).collect());
        if sources.is_empty() {
            return;
        }
        let here = self.tab().location.clone();
        // Resolved once: the list is filtered on every redraw. The transfer checks again with `contains_dest`.
        let resolved: Rc<Vec<PathBuf>> = Rc::new(sources.iter().map(|s| std::fs::canonicalize(s).unwrap_or_else(|_| s.clone())).collect());
        let state = cx.new(|cx| CommandState::new(window, cx));
        let focus = self.pane_focus[self.active_pane].clone();
        let workspace = cx.entity().downgrade();
        let first = std::cell::Cell::new(true);
        let title: SharedString = dialog_title(primary, &sources).into();
        dialog_chrome::open(window, cx, move |dialog, window, cx| {
            if first.replace(false) {
                state.focus_handle(cx).focus(window, cx);
            }
            let (state, sources, resolved, here, focus, workspace, title) =
                (state.clone(), sources.clone(), resolved.clone(), here.clone(), focus.clone(), workspace.clone(), title.clone());
            dialog.close_button(false).p_0().w(px(520.)).content(move |content, _, cx| {
                let query = state.read(cx).query(cx).to_string();
                // The current folder is no target (a move there does nothing), nor a selected folder or one inside it.
                let refused = |p: &Path| p == here.as_path() || resolved.iter().any(|s| p.starts_with(s));
                let hits: Rc<Vec<PathBuf>> = Rc::new(destination_hits(&query, refused, cx));
                let pick = {
                    let (hits, sources, focus, workspace) = (hits.clone(), sources.clone(), focus.clone(), workspace.clone());
                    move |row: usize, mode: TransferMode, window: &mut Window, cx: &mut App| {
                        let Some(dest) = hits.get(row).cloned() else { return };
                        window.close_dialog(cx);
                        window.focus(&focus, cx);
                        let sources = sources.to_vec();
                        let _ = workspace.update(cx, |w, cx| w.transfer_to_history_folder(mode, sources, dest, window, cx));
                    }
                };
                let pick = Rc::new(pick);
                let footer_hits = hits.clone();
                let footer_sources = sources.clone();
                let palette = Command::new(&state)
                    .bordered(false)
                    .filterable(false)
                    .placeholder(title.clone())
                    .items(hits.iter().map(|p| CommandItem::new().label(crate::demo::shown_path(p))))
                    .footer(move |state, _, cx| {
                        let target = state.selected_index().and_then(|ix| footer_hits.get(ix.row));
                        h_flex()
                            .id("move-to-confirm-line")
                            .px_3()
                            .py_2()
                            .text_sm()
                            .text_color(cx.theme().muted_foreground)
                            .child(confirm_line(&footer_sources, target.map(PathBuf::as_path), primary))
                    });
                let on_enter = pick.clone();
                let palette = palette.on_confirm(move |ix, window, cx| on_enter(ix.row, primary, window, cx));
                let selected = state.clone();
                content.child(div().key_context(crate::app::actions::MOVE_TO).child(palette).capture_action(
                    move |confirm: &Confirm, window, cx| {
                        // ⌥Return arrives as the secondary Confirm; the palette itself treats both alike.
                        if !confirm.secondary {
                            return;
                        }
                        cx.stop_propagation();
                        if let Some(ix) = selected.read(cx).selected_index() {
                            pick(ix.row, other_mode(primary), window, cx);
                        }
                    },
                ))
            })
        });
    }

    fn transfer_to_history_folder(
        &mut self,
        mode: TransferMode,
        sources: Vec<PathBuf>,
        dest: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.history_folder_exists(&dest, cx) || self.refuse_into_itself(&sources, &dest, cx) {
            return;
        }
        self.start_transfer(mode, sources, dest, window, cx);
    }
}

/// The footer line: what goes where, and both keys, since the dialog does not know yet which one is pressed.
pub(crate) fn confirm_line(sources: &[PathBuf], target: Option<&Path>, primary: TransferMode) -> String {
    let Some(dest) = target else { return "No visited folder matches".to_owned() };
    let (enter, alt_enter) = (mode_name(primary), mode_name(other_mode(primary)));
    format!("{} → “{}”  ·  ↩ {enter}  ⌥↩ {alt_enter}", transfer_subject(sources), folder_label(dest))
}

/// Shown in the empty query field: "Copy 2 items to…".
pub(crate) fn dialog_title(primary: TransferMode, sources: &[PathBuf]) -> String {
    format!("{} {} to…", mode_name(primary), transfer_subject(sources))
}

fn other_mode(mode: TransferMode) -> TransferMode {
    match mode {
        TransferMode::Copy => TransferMode::Move,
        TransferMode::Move => TransferMode::Copy,
    }
}

fn mode_name(mode: TransferMode) -> &'static str {
    match mode {
        TransferMode::Copy => "Copy",
        TransferMode::Move => "Move",
    }
}
