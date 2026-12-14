//! "Retry as administrator…" (spec next-wave 04): after a copy, move, new folder or rename failed for
//! lack of permission in a folder the user cannot write, the status line offers the retry. A confirm
//! names every operation and path; then macOS asks for the password and the operation runs as root
//! on a worker. A folder macOS protects (SIP) gets a note instead of the button.

use crate::ui::shell::dialog_chrome::{self, footer, primary_button};
use crate::ui::shell::theme::palette;
use crate::ui::shell::workspace::Workspace;
use gpui_kit::component::button::Button;
use gpui_kit::component::{WindowExt as _, v_flex};
use gpui_kit::*;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use wayfold_core::platform::admin::{self, AdminOp, AdminOutcome};

const RETRY_LABEL: &str = "Retry as administrator…";

impl Workspace {
    /// Called after `ops` failed with a permission error and their failure was put in `status`.
    pub(crate) fn offer_admin(&mut self, ops: Vec<AdminOp>, cx: &mut Context<Self>) {
        let (Some(status), Some(first)) = (self.status.clone(), ops.first()) else { return };
        if ops.iter().any(admin::is_protected) {
            self.status = Some(format!("{status}. {}", admin::PROTECTED).into());
            return cx.notify();
        }
        // Canonical here already, so the confirm names exactly the paths that will run.
        let fut = self.pool_for(&first.target()).run(move || {
            let ops = ops.into_iter().map(AdminOp::canonical).collect::<std::io::Result<Vec<_>>>().ok()?;
            // `run` refuses a link into a protected folder and an item above the cap, so offer nothing for them.
            let refused = ops.iter().any(|op| admin::is_protected(op) || admin::larger_than_cap(op));
            (!refused && ops.iter().any(admin::needs_admin)).then_some(ops)
        });
        cx.spawn(async move |this, cx| {
            let Some(Some(ops)) = fut.await else { return };
            this.update(cx, |w, cx| {
                if w.status.as_ref() == Some(&status) {
                    w.status_admin = Some((status, ops));
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    /// Runs the confirmed `ops` one after another; a cancelled password dialog or a failure stops the rest.
    fn run_as_admin(&mut self, ops: Vec<AdminOp>, cx: &mut Context<Self>) {
        self.status_admin = None;
        self.note_own_operation(ops.iter().flat_map(touched_paths));
        let folders: BTreeSet<PathBuf> = ops.iter().flat_map(AdminOp::written_dirs).collect();
        // A note ending in "…" stays until the result replaces it.
        self.notify_status("Running as administrator…", cx);
        let fut = self.pool_for(&ops[0].target()).run(move || {
            let mut done = vec![];
            for op in ops {
                match admin::run(op) {
                    Ok(AdminOutcome::Done { root_owned }) => done.push(root_owned),
                    stop => return (done, Some(stop)),
                }
            }
            (done, None)
        });
        cx.spawn(async move |this, cx| {
            let result = fut.await;
            this.update(cx, |w, cx| {
                w.status = Some(match result {
                    Some((done, stop)) => summary(&done, stop).into(),
                    None => "The operation failed unexpectedly".into(),
                });
                for dir in folders {
                    if w.cache.get(&dir).is_some() {
                        w.load(dir, cx);
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }
}

/// The target and, for a move or rename, the source: the items WayFold's own run changes.
fn touched_paths(op: &AdminOp) -> Vec<PathBuf> {
    match op {
        AdminOp::Move { src, .. } => vec![op.target(), src.clone()],
        AdminOp::Rename { path, .. } => vec![op.target(), path.clone()],
        AdminOp::Copy { .. } | AdminOp::NewFolder { .. } => vec![op.target()],
    }
}

/// The status after a run: `done` holds one root-owned flag per finished operation.
fn summary(done: &[bool], stop: Option<Result<AdminOutcome, String>>) -> String {
    let owner = if done.contains(&true) { " (owned by root)" } else { "" };
    let n = done.len();
    match stop {
        None if n == 1 => format!("Done as administrator{owner}"),
        None => format!("{n} items done as administrator{owner}"),
        Some(Ok(_)) if n == 0 => "Cancelled; nothing was changed".into(),
        Some(Ok(_)) => format!("Cancelled after {n} item(s) done as administrator{owner}"),
        Some(Err(e)) if n == 0 => format!("Could not finish as administrator: {e}"),
        Some(Err(e)) => format!("Could not finish as administrator after {n} item(s){owner}: {e}"),
    }
}

/// One line of the confirm: what runs, with full paths.
fn describe(op: &AdminOp) -> String {
    let q = |p: &Path| format!("“{}”", p.display());
    match op {
        AdminOp::Copy { src, dest_dir } => format!("Copy {} into {}", q(src), q(dest_dir)),
        AdminOp::Move { src, dest_dir } => format!("Move {} into {}", q(src), q(dest_dir)),
        AdminOp::NewFolder { .. } => format!("Create the folder {}", q(&op.target())),
        AdminOp::Rename { path, .. } => format!("Rename {} to {}", q(path), q(&op.target())),
    }
}

/// Whether the status line shows the retry button.
pub(crate) fn status_offers(w: &Workspace) -> bool {
    w.status.is_some() && w.status_admin.as_ref().map(|(s, _)| s) == w.status.as_ref()
}

/// The status line's "Retry as administrator…" button; it opens the confirm.
pub(crate) fn retry_button(w: &Workspace, cx: &mut Context<Workspace>) -> Button {
    let ops = w.status_admin.as_ref().map(|(_, ops)| ops.clone()).unwrap_or_default();
    let own = cx.entity().downgrade();
    Button::new("status-admin")
        .label(RETRY_LABEL)
        .accessibility_label("Retry as administrator, asks to confirm")
        .on_click(move |_, window, cx| open_confirm(ops.clone(), own.clone(), window, cx))
}

/// Return without a focused button closes the dialog: only an explicit Continue asks for the password.
fn open_confirm(ops: Vec<AdminOp>, own: WeakEntity<Workspace>, window: &mut Window, cx: &mut App) {
    dialog_chrome::open(window, cx, move |dialog, _, cx| {
        let p = palette(cx);
        let (ops, own) = (ops.clone(), own.clone());
        let lines = ops.iter().enumerate().map(|(ix, op)| {
            let text = SharedString::from(describe(op));
            div().id(("admin-op", ix)).role(Role::ListItem).aria_label(text.clone()).child(text).test_support()
        });
        let ask = if ops.len() > 1 {
            "WayFold will run these as administrator; macOS asks for your password once per item:"
        } else {
            "WayFold will ask for your password and run as administrator:"
        };
        dialog
            .title("Retry as administrator")
            .w(px(560.))
            .child(
                v_flex()
                    .gap_3()
                    .text_sm()
                    .child(ask)
                    .child(
                        v_flex().id("admin-ops").role(Role::List).aria_label("Operations to run as administrator").gap_1().children(lines),
                    )
                    .child(div().text_color(p.muted).child("New items may be owned by root. This cannot be undone with Undo.")),
            )
            .footer(footer(cx).child(Button::new("admin-cancel").label("Cancel").on_click(|_, window, cx| window.close_dialog(cx))).child(
                primary_button("admin-confirm").label("Continue").on_click(move |_, window, cx| {
                    window.close_dialog(cx);
                    own.update(cx, |w, cx| w.run_as_admin(ops.clone(), cx)).ok();
                }),
            ))
    });
}

#[cfg(test)]
mod tests {
    use super::{AdminOutcome, summary};

    #[test]
    fn nw35_summary_counts_items_and_names_root_ownership() {
        assert_eq!(summary(&[false, true, false], None), "3 items done as administrator (owned by root)");
        assert_eq!(summary(&[false, false], None), "2 items done as administrator");
        assert_eq!(
            summary(&[true, false], Some(Ok(AdminOutcome::Cancelled))),
            "Cancelled after 2 item(s) done as administrator (owned by root)"
        );
        assert_eq!(
            summary(&[false, false], Some(Err("cp: x: Permission denied".into()))),
            "Could not finish as administrator after 2 item(s): cp: x: Permission denied"
        );
    }
}
