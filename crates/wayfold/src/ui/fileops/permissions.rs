//! Permissions dialog (T-367, NW-53): a tri-state rwx grid and an octal field for the selection,
//! optionally for everything inside its folders, with a preview of exactly what changes. The plan
//! shown is the plan Apply runs (core `perms`), on a worker with progress and Cancel. The walk is
//! kept, so a grid or octal edit only plans again in memory. The result is handled by the
//! workspace: closing the dialog during Apply cancels it between items, and the undo step for what
//! was done is still recorded and failures reported.

use crate::ui::fileops::{Segment, segmented};
use crate::ui::preview::permissions_text;
use crate::ui::shell::dialog_chrome::{self, field, footer, primary_button};
use crate::ui::shell::theme::palette;
use crate::ui::shell::workspace::{CancelGuard, Workspace};
use gpui_kit::component::button::Button;
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::progress::Progress;
use gpui_kit::component::{Disableable as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::path::PathBuf;
use std::sync::Arc;
use wayfold_core::fs::Kind;
use wayfold_core::ops::ItemOutcome;
use wayfold_core::perms::{self, ApplyTo, ModeEdit, PermPlan, Walk};
use wayfold_core::pool::{CancelToken, Pool};

const WHO: [&str; 3] = ["Owner", "Group", "Others"];
const WHAT: [&str; 3] = ["read", "write", "execute"];
/// The preview lists at most this many rows; the count above it stays true.
const SHOWN_ROWS: usize = 1_000;
const SHOWN_ERRORS: usize = 5;

const APPLY_TO: [Segment<ApplyTo>; 3] = [
    ("perm-to-all", "Files and folders", ApplyTo::All),
    ("perm-to-files", "Files only", ApplyTo::FilesOnly),
    ("perm-to-folders", "Folders only", ApplyTo::FoldersOnly),
];

pub(crate) enum Stage {
    /// Reading the selection's own modes.
    Loading,
    /// The preview is being worked out; Apply waits for it.
    Planning,
    Ready(PermPlan),
    Applying {
        done: usize,
        total: usize,
    },
}

pub struct PermissionsView {
    workspace: WeakEntity<Workspace>,
    targets: Vec<PathBuf>,
    /// The listed folder, listed again after Apply.
    folder: PathBuf,
    /// The listed folder without links: plans hold link-free paths, preview rows are shown relative to it.
    link_free_folder: PathBuf,
    pool: &'static Pool,
    has_folder: bool,
    pub(crate) edit: ModeEdit,
    pub(crate) octal: Entity<InputState>,
    /// The octal field holds text that is no mode.
    octal_invalid: bool,
    recursive: bool,
    apply_to: ApplyTo,
    understood: bool,
    pub(crate) stage: Stage,
    /// The walk behind the current plan, while the selection, recursion and apply-to stay the same.
    walked: Option<Arc<Walk>>,
    /// Failures of the last Apply, shown until the next one.
    pub(crate) failures: Vec<String>,
    job: Option<(CancelGuard, Task<()>)>,
    _subscription: Subscription,
}

impl PermissionsView {
    fn new(
        targets: Vec<PathBuf>,
        has_folder: bool,
        folder: PathBuf,
        pool: &'static Pool,
        workspace: WeakEntity<Workspace>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let octal = cx.new(|cx| InputState::new(window, cx).placeholder("mixed"));
        let subscription = cx.subscribe(&octal, |v: &mut Self, input, ev: &InputEvent, cx| {
            if !matches!(ev, InputEvent::Change) {
                return;
            }
            let text = input.read(cx).value();
            let typed = perms::parse_octal(&text).map(ModeEdit::exact);
            if v.octal_invalid != (typed.is_none() && !text.trim().is_empty()) {
                v.octal_invalid = !v.octal_invalid;
                cx.notify();
            }
            if let Some(edit) = typed.filter(|edit| *edit != v.edit) {
                v.edit = edit;
                v.replan(cx);
            }
        });
        let (paths, listed) = (targets.clone(), folder.clone());
        let loaded = pool.run(move || (perms::current_modes(&paths), std::fs::canonicalize(&listed).unwrap_or(listed)));
        let load = cx.spawn_in(window, async move |this, cx| {
            if let Some((modes, link_free_folder)) = loaded.await {
                this.update_in(cx, |v, window, cx| {
                    v.link_free_folder = link_free_folder;
                    v.loaded(&modes, window, cx);
                })
                .ok();
            }
        });
        Self {
            workspace,
            targets,
            link_free_folder: folder.clone(),
            folder,
            pool,
            has_folder,
            edit: ModeEdit { bits: 0, mask: 0 },
            octal,
            octal_invalid: false,
            recursive: false,
            apply_to: ApplyTo::All,
            understood: false,
            stage: Stage::Loading,
            walked: None,
            failures: Vec::new(),
            job: Some((CancelGuard(CancelToken::new()), load)),
            _subscription: subscription,
        }
    }

    fn loaded(&mut self, modes: &[u32], window: &mut Window, cx: &mut Context<Self>) {
        self.edit = ModeEdit::common(modes);
        self.stage = Stage::Planning;
        self.show_octal(window, cx);
        self.replan(cx);
    }

    fn show_octal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // set_value sends no change event.
        self.octal_invalid = false;
        let text = self.edit.octal().unwrap_or_default();
        self.octal.update(cx, |input, cx| input.set_value(text, window, cx));
    }

    pub(crate) fn set_bit(&mut self, bit: u32, on: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.edit.mask |= bit;
        if on {
            self.edit.bits |= bit;
        } else {
            self.edit.bits &= !bit;
        }
        self.show_octal(window, cx);
        self.replan(cx);
    }

    fn set_recursive(&mut self, on: bool, cx: &mut Context<Self>) {
        self.recursive = on;
        self.walked = None;
        self.replan(cx);
    }

    fn set_apply_to(&mut self, apply_to: ApplyTo, cx: &mut Context<Self>) {
        self.apply_to = apply_to;
        self.walked = None;
        self.replan(cx);
    }

    /// Works out the preview for the current choices, walking again only without a kept walk; the
    /// previous run is cancelled.
    fn replan(&mut self, cx: &mut Context<Self>) {
        if matches!(self.stage, Stage::Loading | Stage::Applying { .. }) {
            return;
        }
        self.understood = false;
        let cancel = CancelToken::new();
        let (targets, edit, recursive, token, kept) =
            (self.targets.clone(), self.edit, self.recursive, cancel.clone(), self.walked.clone());
        let apply_to = if recursive { self.apply_to } else { ApplyTo::All };
        let planned = self.pool.run(move || {
            let walk = match kept {
                Some(walk) => walk,
                None => Arc::new(perms::walk(&targets, recursive, apply_to, &token)?),
            };
            Some((walk.plan(edit), walk))
        });
        let task = cx.spawn(async move |this, cx| {
            if let Some(Some((plan, walk))) = planned.await {
                this.update(cx, |v, cx| {
                    v.walked = Some(walk);
                    v.stage = Stage::Ready(plan);
                    cx.notify();
                })
                .ok();
            }
        });
        self.job = Some((CancelGuard(cancel), task));
        self.stage = Stage::Planning;
        cx.notify();
    }

    /// A recursive change that takes the owner's read or execute from folders needs "I understand" (T367-Q4).
    fn needs_understanding(&self, plan: &PermPlan) -> bool {
        self.recursive && plan.lockouts() > 0
    }

    pub(crate) fn can_apply(&self) -> bool {
        matches!(&self.stage, Stage::Ready(plan) if !plan.changes.is_empty() && (self.understood || !self.needs_understanding(plan)))
    }

    pub(crate) fn applying(&self) -> bool {
        matches!(self.stage, Stage::Applying { .. })
    }

    pub(crate) fn apply(&mut self, cx: &mut Context<Self>) {
        if !self.can_apply() {
            return;
        }
        let Stage::Ready(plan) = std::mem::replace(&mut self.stage, Stage::Planning) else { return };
        // Noted before the job: its events are judged while it still runs.
        let targets = self.targets.clone();
        self.workspace.update(cx, |w, _| w.note_own_operation(targets)).ok();
        let total = plan.changes.len();
        let cancel = CancelToken::new();
        let (tx, rx) = async_channel::unbounded();
        let token = cancel.clone();
        let result = self.pool.run(move || {
            perms::apply(&plan.changes, &token, |done| {
                let _ = tx.try_send(done);
            })
        });
        let progress = cx.spawn(async move |this, cx| {
            while let Ok(mut done) = rx.recv().await {
                // Only the newest count matters.
                while let Ok(next) = rx.try_recv() {
                    done = next;
                }
                let shown = this.update(cx, |v, cx| {
                    v.stage = Stage::Applying { done, total };
                    cx.notify();
                });
                if shown.is_err() {
                    return;
                }
            }
        });
        let (view, folder) = (cx.weak_entity(), self.folder.clone());
        self.workspace
            .update(cx, |_, cx| {
                cx.spawn(async move |w, cx| {
                    let Some((results, undo)) = result.await else {
                        w.update(cx, |w, cx| w.notify_status("Changing permissions failed unexpectedly", cx)).ok();
                        view.update(cx, |v, cx| v.applied(Vec::new(), cx)).ok();
                        return;
                    };
                    let failures = results
                        .iter()
                        .filter_map(|r| match &r.outcome {
                            ItemOutcome::Failed(why) | ItemOutcome::Skipped(why) => Some(format!("{}: {why}", r.path.display())),
                            ItemOutcome::Done(_) => None,
                        })
                        .collect();
                    w.update(cx, |w, cx| w.finish_op(folder, false, results, undo, cx)).ok();
                    view.update(cx, |v, cx| v.applied(failures, cx)).ok();
                })
                .detach();
            })
            .ok();
        self.job = Some((CancelGuard(cancel), progress));
        self.stage = Stage::Applying { done: 0, total };
        cx.notify();
    }

    fn applied(&mut self, failures: Vec<String>, cx: &mut Context<Self>) {
        self.failures = failures;
        self.stage = Stage::Planning;
        self.walked = None;
        self.replan(cx);
    }

    /// Stops between items; what was changed so far stays changed and can be undone.
    pub(crate) fn cancel(&mut self, cx: &mut Context<Self>) {
        self.job = None;
        cx.notify();
    }

    fn render_grid(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let disabled = matches!(self.stage, Stage::Loading | Stage::Applying { .. });
        let cell = || div().w(rems(5.));
        v_flex().gap_1().child(h_flex().text_xs().child(cell()).children(["Read", "Write", "Execute"].map(|h| cell().child(h)))).children(
            WHO.iter().enumerate().map(|(row, who)| {
                h_flex().text_sm().child(cell().child(*who)).children(WHAT.iter().enumerate().map(|(col, what)| {
                    let ix = row * 3 + col;
                    let bit = 0o400 >> ix;
                    let known = self.edit.mask & bit != 0;
                    cell().child(
                        Checkbox::new(("perm-bit", ix))
                            .accessibility_label(format!("{who} {what}"))
                            .checked(known && self.edit.bits & bit != 0)
                            .indeterminate(!known)
                            .disabled(disabled)
                            .on_click(cx.listener(move |v, on: &bool, window, cx| v.set_bit(bit, *on, window, cx))),
                    )
                }))
            }),
        )
    }

    fn render_preview(&self, cx: &mut Context<Self>) -> AnyElement {
        let p = palette(cx);
        let plan = match &self.stage {
            Stage::Loading | Stage::Planning => {
                return div().text_sm().text_color(p.muted).child("Checking what changes…").into_any_element();
            }
            Stage::Applying { done, total } => {
                let percent = if *total == 0 { 0. } else { *done as f32 / *total as f32 * 100. };
                return v_flex()
                    .gap_1()
                    .child(Progress::new("perm-progress").value(percent).accessibility_label("Permissions progress"))
                    .child(div().text_xs().text_color(p.muted).child(format!("Changing {done} of {total}…")))
                    .into_any_element();
            }
            Stage::Ready(plan) => plan,
        };
        let summary = SharedString::from(plan_summary(plan));
        let shown = plan.changes.len().min(SHOWN_ROWS);
        let more = plan.changes.len() - shown;
        let lockouts = self.needs_understanding(plan).then(|| plan.lockouts());
        let rows = uniform_list(
            "perm-rows",
            shown,
            cx.processor(|v: &mut Self, range: std::ops::Range<usize>, _, _| {
                let Stage::Ready(plan) = &v.stage else { return Vec::new() };
                range
                    .filter_map(|i| plan.changes.get(i))
                    .map(|c| {
                        let shown = c.path.strip_prefix(&v.link_free_folder).unwrap_or(&c.path).display().to_string();
                        h_flex().gap_3().child(div().flex_1().min_w_0().truncate().child(shown)).child(
                            div().font_family("Menlo").text_xs().child(format!(
                                "{} → {}",
                                permissions_text(c.from_mode),
                                permissions_text(c.to_mode)
                            )),
                        )
                    })
                    .collect()
            }),
        )
        .h(rems(10.));
        v_flex()
            .gap_2()
            .text_sm()
            .child(div().id("perm-summary").test_support().role(Role::Status).aria_label(summary.clone()).child(summary))
            .when(shown > 0, |d| d.child(rows))
            .when(more > 0, |d| d.child(div().text_xs().text_color(p.muted).child(format!("…and {more} more"))))
            .when(!plan.errors.is_empty(), |d| {
                d.child(div().text_color(p.warning).child(format!("{} item(s) cannot be changed:", plan.errors.len()))).children(
                    plan.errors
                        .iter()
                        .take(SHOWN_ERRORS)
                        .map(|(path, why)| div().text_xs().text_color(p.warning).child(format!("{}: {why}", path.display()))),
                )
            })
            .when_some(lockouts, |d, n| {
                d.child(
                    div()
                        .id("perm-lockout")
                        .test_support()
                        .text_color(p.danger)
                        .child(format!("This would lock you out of {n} folder(s): without read and execute you can no longer open them.")),
                )
                .child(Checkbox::new("perm-understood").label("I understand").checked(self.understood).on_click(
                    cx.listener(|v, on: &bool, _, cx| {
                        v.understood = *on;
                        cx.notify();
                    }),
                ))
            })
            .into_any_element()
    }
}

/// "2 of 5 items change · 1 link skipped (links are never changed)".
fn plan_summary(plan: &PermPlan) -> String {
    let mut text = format!("{} of {} item(s) change", plan.changes.len(), plan.considered());
    if plan.links > 0 {
        text.push_str(&format!(" · {} link(s) skipped (links are never changed)", plan.links));
    }
    if plan.limited {
        text.push_str(&format!(" · stopped after {} items", perms::WALK_CAP));
    }
    text
}

impl Render for PermissionsView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = palette(cx);
        let title = match self.targets.as_slice() {
            [one] => one.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
            many => format!("{} items", many.len()),
        };
        let busy = self.applying();
        v_flex()
            .gap_3()
            .child(div().text_sm().font_weight(FontWeight::SEMIBOLD).truncate().child(title))
            .child(self.render_grid(cx))
            .child(field("Octal", Input::new(&self.octal).aria_label("Octal permissions").disabled(busy)))
            .when(self.octal_invalid, |d| {
                d.child(
                    div().id("perm-octal-hint").test_support().text_xs().text_color(p.warning).child("Three digits 0–7; special bits stay"),
                )
            })
            .when(self.has_folder, |d| {
                d.child(
                    Checkbox::new("perm-recursive")
                        .label("Apply to enclosed items")
                        .checked(self.recursive)
                        .disabled(busy)
                        .on_click(cx.listener(|v, on: &bool, _, cx| v.set_recursive(*on, cx))),
                )
            })
            .when(self.recursive, |d| {
                d.child(segmented(
                    "perm-apply-to",
                    &APPLY_TO,
                    self.apply_to,
                    |_| busy,
                    cx.listener(|v, a: &ApplyTo, _, cx| v.set_apply_to(*a, cx)),
                ))
            })
            .child(div().text_xs().text_color(p.muted).child("Only the basic permissions are changed: no ACLs, flags or owner."))
            .child(self.render_preview(cx))
            .when(!self.failures.is_empty(), |d| {
                d.child(div().id("perm-failures").text_sm().text_color(p.danger).child(format!("{} item(s) failed:", self.failures.len())))
                    .children(self.failures.iter().take(SHOWN_ERRORS).map(|f| div().text_xs().text_color(p.danger).child(f.clone())))
            })
    }
}

impl Workspace {
    pub(crate) fn permissions_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let entries = self.selected_entries();
        if entries.is_empty() {
            return;
        }
        let has_folder = entries.iter().any(|e| matches!(e.kind, Kind::Dir));
        let targets = entries.into_iter().map(|e| e.path).collect();
        let folder = self.tab().location.clone();
        let pool = self.pool_for(&folder);
        let workspace = cx.weak_entity();
        let view = cx.new(|cx| PermissionsView::new(targets, has_folder, folder, pool, workspace, window, cx));
        #[cfg(test)]
        {
            self.dialog_view = Some(AnyView::from(view.clone()).downgrade());
        }
        dialog_chrome::open(window, cx, move |dialog, _, cx| {
            let (on_enter, action) = (view.clone(), view.clone());
            let action_button = if view.read(cx).applying() {
                Button::new("perm-cancel").label("Cancel").on_click(move |_, _, cx| action.update(cx, |v, cx| v.cancel(cx)))
            } else {
                primary_button("perm-apply")
                    .label("Apply")
                    .disabled(!view.read(cx).can_apply())
                    .on_click(move |_, _, cx| action.update(cx, |v, cx| v.apply(cx)))
            };
            dialog
                .title("Permissions")
                .w(px(560.))
                .child(view.clone())
                // Return applies when Apply is enabled and never closes the dialog.
                .on_ok(move |_, _, cx| {
                    on_enter.update(cx, |v, cx| v.apply(cx));
                    false
                })
                .footer(
                    footer(cx)
                        .child(Button::new("perm-close").label("Close").on_click(|_, window, cx| window.close_dialog(cx)))
                        .child(action_button),
                )
        });
    }
}
