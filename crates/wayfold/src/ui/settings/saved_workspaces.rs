//! Saved workspaces (FW-30): save the window as a named workspace, switch to one, rename or delete
//! it. Every change reads `workspaces.json` afresh (`update_all`), so other windows' saves stay.

use crate::app::actions::{DeleteWorkspace, RenameWorkspace, SaveWorkspace, SwitchWorkspace};
use crate::app::saved_workspace::{SavedTerminal, SavedWorkspace, load_all, read_all, update_all};
use crate::app::state::restore_panes;
use crate::ui::shell::dialog_chrome::{self, field, footer, primary_button};
use crate::ui::shell::workspace::Workspace;
use gpui_kit::component::WindowExt as _;
use gpui_kit::component::button::Button;
use gpui_kit::component::command::{Command, CommandItem, CommandState};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::*;
use std::cell::Cell;
use std::io;
use std::rc::Rc;

const BROKEN_KEPT: &str = "The saved workspaces could not be read and were kept as workspaces.broken.json";

/// What a name dialog or the picker does with the chosen name.
type OnName = Rc<dyn Fn(&mut Workspace, String, &mut Window, &mut Context<Workspace>)>;

impl Workspace {
    pub fn register_saved_workspace_actions<E: InteractiveElement>(&self, el: E, cx: &mut Context<Self>) -> E {
        el.on_action(cx.listener(|w, _: &SaveWorkspace, window, cx| w.save_workspace_dialog(window, cx)))
            .on_action(cx.listener(|w, _: &SwitchWorkspace, window, cx| {
                w.pick_workspace("Switch to Workspace", Rc::new(|w, name, window, cx| w.switch_workspace(name, window, cx)), window, cx);
            }))
            .on_action(cx.listener(|w, _: &RenameWorkspace, window, cx| {
                w.pick_workspace(
                    "Rename Workspace",
                    Rc::new(|w, name, window, cx| w.rename_workspace_dialog(name, window, cx)),
                    window,
                    cx,
                );
            }))
            .on_action(cx.listener(|w, _: &DeleteWorkspace, window, cx| {
                w.pick_workspace("Delete Workspace", Rc::new(|w, name, _, cx| w.delete_workspace(&name, cx)), window, cx);
            }))
    }

    /// This window as a workspace named `name`: tabs, split, view modes, sort and the terminal.
    fn saved_workspace(&self, name: String, cx: &App) -> SavedWorkspace {
        let terminal = self.terminal.as_ref().map(|t| SavedTerminal { folder: t.read(cx).cwd(), open: self.terminal_open });
        SavedWorkspace { name, session: self.snapshot(), terminal }
    }

    fn save_workspace_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let on_name: OnName = Rc::new(|w, name, _, cx| {
            let saved = w.saved_workspace(name.clone(), cx);
            let result = update_all(|list| match list.iter_mut().find(|s| s.name == name) {
                Some(old) => {
                    *old = saved;
                    format!("Replaced workspace “{name}”")
                }
                None => {
                    list.push(saved);
                    format!("Saved workspace “{name}”")
                }
            });
            if result.is_ok() {
                w.current_workspace = Some(name);
            }
            w.report_workspace_change(result.map(|(done, broken)| (Ok(done), broken)), "save", cx);
        });
        self.ask_name("Save Workspace", "Save", String::new(), on_name, window, cx);
    }

    fn rename_workspace_dialog(&mut self, from: String, window: &mut Window, cx: &mut Context<Self>) {
        let old = from.clone();
        let on_name: OnName = Rc::new(move |w, to, _, cx| {
            if to == old {
                return;
            }
            let result = update_all(|list| {
                if list.iter().any(|s| s.name == to) {
                    return Err(format!("A workspace named “{to}” already exists"));
                }
                match list.iter_mut().find(|s| s.name == old) {
                    Some(s) => {
                        s.name.clone_from(&to);
                        Ok(format!("Renamed workspace to “{to}”"))
                    }
                    None => Err(format!("Workspace “{old}” no longer exists")),
                }
            });
            if matches!(result, Ok((Ok(_), _))) && w.current_workspace.as_ref() == Some(&old) {
                w.current_workspace = Some(to);
            }
            w.report_workspace_change(result, "rename", cx);
        });
        self.ask_name("Rename Workspace", "Rename", from, on_name, window, cx);
    }

    fn delete_workspace(&mut self, name: &str, cx: &mut Context<Self>) {
        let result = update_all(|list| list.retain(|s| s.name != name));
        if result.is_ok() && self.current_workspace.as_deref() == Some(name) {
            self.current_workspace = None;
        }
        self.report_workspace_change(result.map(|((), broken)| (Ok(format!("Deleted workspace “{name}”")), broken)), "delete", cx);
    }

    /// Forgets the shown workspace name once another window renamed or deleted it; `saved` holds
    /// the names read when the switcher menu opened.
    pub(crate) fn forget_missing_workspace(&mut self, saved: &[String], cx: &mut Context<Self>) {
        if self.current_workspace.as_ref().is_some_and(|name| !saved.contains(name)) {
            self.current_workspace = None;
            cx.notify();
        }
    }

    /// One status line for a change: its outcome, or why the list could not be read or written,
    /// plus a note when a broken list was moved aside.
    fn report_workspace_change(&mut self, result: io::Result<(Result<String, String>, bool)>, verb: &str, cx: &mut Context<Self>) {
        let status = match result {
            Ok((outcome, broken)) => {
                let text = outcome.unwrap_or_else(|refused| refused);
                if broken { format!("{text}. {BROKEN_KEPT}") } else { text }
            }
            Err(e) => format!("Could not {verb} the workspace: {e}"),
        };
        self.notify_status(status, cx);
    }

    /// Replaces this window's tabs with the workspace's, asking first while transfers run. They
    /// keep running either way.
    pub(crate) fn switch_workspace(&mut self, name: String, window: &mut Window, cx: &mut Context<Self>) {
        let running = self.active_transfer_count();
        if running == 0 {
            return self.apply_workspace(&name, window, cx);
        }
        let what = if running == 1 { "1 transfer is".to_string() } else { format!("{running} transfers are") };
        let workspace = cx.entity().downgrade();
        dialog_chrome::open_alert(window, cx, move |alert, _, _| {
            let (workspace, name) = (workspace.clone(), name.clone());
            alert
                .confirm()
                .title(format!("Switch to “{name}”?"))
                .description(format!("{what} still running. They keep running; this window's tabs are replaced."))
                .ok_text("Switch")
                .on_ok(move |_, window, cx| {
                    workspace.update(cx, |w, cx| w.apply_workspace(&name, window, cx)).ok();
                    true
                })
        });
    }

    fn apply_workspace(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        // Read now, not when the picker opened: another window may have changed or deleted it.
        let Some(saved) = load_all().into_iter().find(|s| s.name == name) else {
            return self.notify_status(format!("Workspace “{name}” no longer exists"), cx);
        };
        // shortcut: restore_panes checks each folder with is_dir on the UI thread (as at start);
        // move it to a worker if a saved folder on a stalled mount ever blocks the switch.
        let (panes, active_pane) = restore_panes(&saved.session, &self.home);
        self.pane_focus = panes.iter().map(|_| cx.focus_handle()).collect();
        self.panes = panes;
        self.active_pane = active_pane;
        self.filters = saved.session.filters;
        self.tag_filter = None;
        self.search.clear();
        self.after_location_change(cx);
        self.activate_pane(active_pane, window, cx);
        // After the location change, so a new panel starts in the saved folder; a running panel keeps
        // its sessions (processes are never ended), only its visibility follows.
        let open = saved.terminal.as_ref().is_some_and(|t| t.open);
        let start = saved.terminal.as_ref().map_or_else(|| self.home.clone(), |t| t.start_folder(&self.home));
        if let (Some(panel), Some(_)) = (&self.terminal, &saved.terminal) {
            // A following shell already moved with the pane; an independent one is sent to the
            // saved folder (needs shell integration, as every sync does).
            panel.update(cx, |panel, cx| panel.sync_if_independent(start.clone(), cx));
        }
        if open != self.terminal_open {
            self.set_terminal_open(open, start, window, cx);
        }
        self.current_workspace = Some(name.to_string());
        self.notify_status(format!("Switched to workspace “{name}”"), cx);
    }

    /// A list of the saved workspaces; picking one runs `on_pick` with its name.
    fn pick_workspace(&mut self, title: &'static str, on_pick: OnName, window: &mut Window, cx: &mut Context<Self>) {
        let (list, broken) = match read_all() {
            Ok(read) => read,
            Err(e) => return self.notify_status(format!("Could not read the saved workspaces: {e}"), cx),
        };
        if broken {
            return self.notify_status(BROKEN_KEPT, cx);
        }
        let names: Rc<Vec<SharedString>> = Rc::new(list.into_iter().map(|s| s.name.into()).collect());
        if names.is_empty() {
            return self.notify_status("No saved workspaces", cx);
        }
        let state = cx.new(|cx| CommandState::new(window, cx));
        let workspace = cx.entity().downgrade();
        let first = Cell::new(true);
        dialog_chrome::open(window, cx, move |dialog, window, cx| {
            if first.replace(false) {
                state.focus_handle(cx).focus(window, cx);
            }
            let (state, names, workspace, on_pick) = (state.clone(), names.clone(), workspace.clone(), on_pick.clone());
            dialog.title(title).close_button(false).w(px(480.)).content(move |content, _, cx| {
                let query = state.read(cx).query(cx).trim().to_lowercase();
                let matched: Vec<SharedString> = names.iter().filter(|n| n.to_lowercase().contains(&query)).cloned().collect();
                let palette = Command::new(&state)
                    .bordered(false)
                    .filterable(false)
                    .placeholder("Workspace name…")
                    .items(matched.iter().map(|n| CommandItem::new().label(n.clone())));
                let (workspace, on_pick) = (workspace.clone(), on_pick.clone());
                content.child(palette.on_confirm(move |ix, window, cx| {
                    let Some(name) = matched.get(ix.row).cloned() else { return };
                    window.close_dialog(cx);
                    let (workspace, on_pick) = (workspace.clone(), on_pick.clone());
                    // Deferred: the follow-up may open its own dialog or alert.
                    window.defer(cx, move |window, cx| {
                        workspace
                            .update(cx, |w, cx| {
                                w.focus_browser(window, cx);
                                on_pick(w, name.to_string(), window, cx);
                            })
                            .ok();
                    });
                }))
            })
        });
    }

    /// A name field; Return or the OK button hands the trimmed, non-empty name to `on_name`.
    fn ask_name(
        &mut self,
        title: &'static str,
        ok: &'static str,
        initial: String,
        on_name: OnName,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let input = cx.new(|cx| InputState::new(window, cx).default_value(initial));
        let workspace = cx.entity().downgrade();
        let submit = {
            let input = input.clone();
            Rc::new(move |window: &mut Window, cx: &mut App| -> bool {
                let name = input.read(cx).value().trim().to_string();
                if name.is_empty() {
                    return false;
                }
                workspace
                    .update(cx, |w, cx| {
                        w.focus_browser(window, cx);
                        on_name(w, name, window, cx);
                    })
                    .ok();
                true
            })
        };
        let first = Cell::new(true);
        dialog_chrome::open(window, cx, move |dialog, window, cx| {
            if first.replace(false) {
                input.focus_handle(cx).focus(window, cx);
                input.update(cx, |s, cx| s.select_all(window, cx));
            }
            let (on_enter, on_click) = (submit.clone(), submit.clone());
            dialog
                .title(title)
                .w(px(480.))
                .child(field("Workspace name", Input::new(&input)))
                .on_ok(move |_, window, cx| on_enter(window, cx))
                .footer(
                    footer(cx)
                        .child(Button::new("workspace-name-cancel").label("Cancel").on_click(|_, window, cx| window.close_dialog(cx)))
                        .child(primary_button("workspace-name-ok").label(ok).on_click(move |_, window, cx| {
                            if on_click(window, cx) {
                                window.close_dialog(cx);
                            }
                        })),
                )
        });
    }
}
