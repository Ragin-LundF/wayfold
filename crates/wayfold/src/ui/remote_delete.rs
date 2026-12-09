//! Delete on a server (NW-99), or on a local volume without a Trash (a NAS share). There Move to
//! Trash (⌘⌫, the menus) asks to delete for good instead: the dialog counts what would go off the UI thread, names the count and
//! that it cannot be undone, and deletes only on its Delete button, never on Return. Closing it
//! (Escape, Cancel, Return) stops the count or the delete; what was removed until then stays removed.

use crate::ui::fileops::{footer, transfer_subject};
use crate::ui::tools_archive::OwnDialog;
use crate::ui::workspace::{CancelGuard, Workspace};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{Disableable as _, WindowExt as _};
use gpui_kit::*;
use std::cell::RefCell;
use std::io;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use wayfold_core::fs::connected_fs;
use wayfold_core::ops::remote_files::{self, DeletePlan};
use wayfold_core::pool::CancelToken;

const FAILED: &str = "The operation failed unexpectedly";

/// Runs once the delete ends (also when stopped), with the asked-for paths that are gone now.
pub(crate) type AfterDelete = Box<dyn FnOnce(Vec<PathBuf>, &mut Window, &mut App)>;

enum Step {
    Counting,
    Counted(Arc<DeletePlan>),
    CountFailed(String),
    Deleting,
}

impl Step {
    fn text(&self) -> String {
        match self {
            Step::Counting => "Counting the items…".into(),
            Step::Counted(plan) if plan.is_empty() => "Nothing to delete".into(),
            Step::Counted(plan) => {
                let items = if plan.len() == 1 { "1 item".to_owned() } else { format!("{} items", plan.len()) };
                format!("There is no Trash here: {items} will be deleted. This cannot be undone.")
            }
            Step::CountFailed(e) => format!("Could not count the items: {e}"),
            Step::Deleting => "Deleting…".into(),
        }
    }

    /// The plan, once counted and not empty.
    fn plan(&self) -> Option<Arc<DeletePlan>> {
        match self {
            Step::Counted(plan) if !plan.is_empty() => Some(plan.clone()),
            _ => None,
        }
    }
}

impl Workspace {
    /// Asks to delete `paths` in the folder `dir` (a server's, or one without a Trash), with the count of everything they hold.
    pub(crate) fn confirm_remote_delete(
        &mut self,
        paths: Vec<PathBuf>,
        dir: PathBuf,
        after: Option<AfterDelete>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        crate::ui::remote::touch(&dir, cx);
        let step = Rc::new(RefCell::new(Step::Counting));
        let cancel = CancelToken::new();
        let (to_count, count_cancel) = (paths.clone(), cancel.clone());
        let busy = crate::ui::remote::busy(&dir, cx);
        let counting = self.pool_for(&dir).run(move || {
            let _busy = busy;
            remote_files::plan_delete(&to_count, &count_cancel)
        });
        let counted = step.clone();
        cx.spawn_in(window, async move |_, cx| {
            *counted.borrow_mut() = match counting.await {
                Some(Ok(plan)) => Step::Counted(Arc::new(plan)),
                Some(Err(e)) => Step::CountFailed(e.to_string()),
                None => Step::CountFailed(FAILED.into()),
            };
            cx.update(|window, _| window.refresh()).ok();
        })
        .detach();

        let title = SharedString::from(format!("Delete {}?", transfer_subject(&paths)));
        let workspace = cx.entity().downgrade();
        // Owned by the builder, so it drops with the dialog: the count or the delete stops.
        let guard = CancelGuard(cancel.clone());
        let own = Rc::new(RefCell::new(OwnDialog::default()));
        let own_in_dialog = own.clone();
        let after = Rc::new(RefCell::new(after));
        window.open_dialog(cx, move |dialog, window, cx| {
            let _owned = &guard;
            own_in_dialog.borrow_mut().close_if_pending(window, cx);
            let text = SharedString::from(step.borrow().text());
            let can_delete = step.borrow().plan().is_some();
            let (on_cancel, on_close, on_delete) = (cancel.clone(), cancel.clone(), cancel.clone());
            let (workspace, step, dir, own) = (workspace.clone(), step.clone(), dir.clone(), own_in_dialog.clone());
            let (paths, after) = (paths.clone(), after.clone());
            dialog
                .title(title.clone())
                .w(px(560.))
                .on_close(move |_, _, _| on_close.cancel())
                .child(div().id("delete-text").test_support().role(Role::Status).aria_label(text.clone()).child(text))
                .footer(
                    footer(cx)
                        .child(Button::new("delete-cancel").label("Cancel").on_click(move |_, window, cx| {
                            on_cancel.cancel();
                            window.close_dialog(cx);
                        }))
                        .child(Button::new("delete-confirm").danger().label("Delete").disabled(!can_delete).on_click(
                            move |_, window, cx| {
                                // From `step`, not this render: a second click before the next frame does nothing.
                                let Some(plan) = step.borrow().plan() else { return };
                                *step.borrow_mut() = Step::Deleting;
                                window.refresh();
                                let (dir, cancel, own) = (dir.clone(), on_delete.clone(), own.clone());
                                let (paths, after) = (paths.clone(), after.borrow_mut().take());
                                workspace.update(cx, |w, cx| w.run_remote_delete(&plan, paths, dir, after, cancel, own, window, cx)).ok();
                            },
                        )),
                )
        });
        own.borrow_mut().handle = window.focused(cx);
    }

    /// Deletes what `plan` holds, then closes the dialog `own` (unless it was closed, which cancels;
    /// under another dialog, once that one is gone) and lists `dir` again with the failures or
    /// "Done" in the status line; then `after` learns which of `paths` are gone.
    #[allow(clippy::too_many_arguments)]
    fn run_remote_delete(
        &mut self,
        plan: &Arc<DeletePlan>,
        paths: Vec<PathBuf>,
        dir: PathBuf,
        after: Option<AfterDelete>,
        cancel: CancelToken,
        own: Rc<RefCell<OwnDialog>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        crate::ui::remote::touch(&dir, cx);
        let (total, plan, worker_cancel) = (plan.len(), plan.clone(), cancel.clone());
        let busy = crate::ui::remote::busy(&dir, cx);
        let deleting = self.pool_for(&dir).run(move || {
            let _busy = busy;
            let (removed, failures) = remote_files::delete(&plan, &worker_cancel);
            let gone = paths
                .into_iter()
                .filter(|p| connected_fs(p).is_some_and(|fs| fs.metadata(p).is_err_and(|e| e.kind() == io::ErrorKind::NotFound)));
            (removed, failures, gone.collect::<Vec<_>>())
        });
        cx.spawn_in(window, async move |this, cx| {
            let outcome = deleting.await;
            this.update_in(cx, |w, window, cx| {
                let stopped = cancel.is_cancelled();
                if !stopped {
                    own.borrow_mut().close(window, cx);
                }
                let Some((removed, failures, gone)) = outcome else { return w.notify_status(FAILED, cx) };
                let quiet = failures.is_empty();
                w.finish_op(dir, false, failures, None, cx);
                if stopped && quiet {
                    w.notify_status(format!("Delete stopped after {removed} of {total} items"), cx);
                }
                if let Some(after) = after {
                    after(gone, window, cx);
                }
            })
            .ok();
        })
        .detach();
    }
}
