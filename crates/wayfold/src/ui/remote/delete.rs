//! Delete on a server (NW-99), or on a local volume without a Trash (a NAS share). There Move to
//! Trash (⌘⌫, the menus) asks to delete for good instead: the dialog counts what would go off the UI thread, names the count and
//! that it cannot be undone, and deletes on its Delete button or Return (NW-103). Return during the
//! count queues the delete: it starts by itself once the count has found items. Closing it (Escape,
//! Cancel) stops the count or the delete; what was removed until then stays removed.

use crate::ui::fileops::transfer_subject;
use crate::ui::shell::dialog_chrome::{self, footer};
use crate::ui::shell::workspace::{CancelGuard, Workspace};
use crate::ui::tools::archive::OwnDialog;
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

/// Starts the counted delete; shared by the Delete button, Return and a queued Return.
type StartDelete = Rc<dyn Fn(&mut Window, &mut App)>;

enum Step {
    Counting,
    /// Return was pressed while counting: the delete starts once the count has items.
    Queued,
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
            Step::Queued | Step::Deleting => "Deleting…".into(),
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
        let own = Rc::new(RefCell::new(OwnDialog::default()));
        let title = SharedString::from(format!("Delete {}?", transfer_subject(&paths)));
        let (to_count, count_cancel) = (paths.clone(), cancel.clone());
        let busy = crate::ui::remote::busy(&dir, cx);
        let counting = self.pool_for(&dir).run(move || {
            let _busy = busy;
            remote_files::plan_delete(&to_count, &count_cancel)
        });

        let start: StartDelete = {
            let (step, cancel, own, workspace, after) =
                (step.clone(), cancel.clone(), own.clone(), cx.entity().downgrade(), RefCell::new(after));
            Rc::new(move |window, cx| {
                // From `step`, not a render: a second press before the next frame does nothing.
                let Some(plan) = step.borrow().plan() else { return };
                *step.borrow_mut() = Step::Deleting;
                window.refresh();
                let (paths, dir, after) = (paths.clone(), dir.clone(), after.borrow_mut().take());
                workspace.update(cx, |w, cx| w.run_remote_delete(&plan, paths, dir, after, cancel.clone(), own.clone(), window, cx)).ok();
            })
        };

        let (counted, queued_cancel, queued_own, queued_start) = (step.clone(), cancel.clone(), own.clone(), start.clone());
        cx.spawn_in(window, async move |_, cx| {
            let result = match counting.await {
                Some(Ok(plan)) => Step::Counted(Arc::new(plan)),
                Some(Err(e)) => Step::CountFailed(e.to_string()),
                None => Step::CountFailed(FAILED.into()),
            };
            let nothing = matches!(&result, Step::Counted(plan) if plan.is_empty());
            let queued = std::mem::replace(&mut *counted.borrow_mut(), result);
            cx.update(|window, cx| {
                // A failed count leaves the dialog open with the error; `start` finds no plan then.
                if matches!(queued, Step::Queued) && !queued_cancel.is_cancelled() {
                    if nothing {
                        queued_own.borrow_mut().close(window, cx);
                    } else {
                        queued_start(window, cx);
                    }
                }
                window.refresh();
            })
            .ok();
        })
        .detach();

        // Owned by the builder, so it drops with the dialog: the count or the delete stops.
        let guard = CancelGuard(cancel.clone());
        let own_in_dialog = own.clone();
        dialog_chrome::open(window, cx, move |dialog, window, cx| {
            let _owned = &guard;
            own_in_dialog.borrow_mut().close_if_pending(window, cx);
            let text = SharedString::from(step.borrow().text());
            let can_delete = step.borrow().plan().is_some();
            let (on_cancel, on_close) = (cancel.clone(), cancel.clone());
            let (on_ok_step, on_ok_start, on_click_start) = (step.clone(), start.clone(), start.clone());
            dialog
                .title(title.clone())
                .w(px(560.))
                .on_close(move |_, _, _| on_close.cancel())
                .on_ok(move |_, window, cx| {
                    if matches!(*on_ok_step.borrow(), Step::Counting) {
                        *on_ok_step.borrow_mut() = Step::Queued;
                        window.refresh();
                        return false;
                    }
                    if matches!(&*on_ok_step.borrow(), Step::Counted(plan) if plan.is_empty()) {
                        return true;
                    }
                    // Starts only once counted with items; the delete closes the dialog itself.
                    on_ok_start(window, cx);
                    false
                })
                .child(div().id("delete-text").test_support().role(Role::Status).aria_label(text.clone()).child(text))
                .footer(
                    footer(cx)
                        .child(Button::new("delete-cancel").label("Cancel").on_click(move |_, window, cx| {
                            on_cancel.cancel();
                            window.close_dialog(cx);
                        }))
                        .child(
                            Button::new("delete-confirm")
                                .danger()
                                .label("Delete")
                                .disabled(!can_delete)
                                .on_click(move |_, window, cx| on_click_start(window, cx)),
                        ),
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
