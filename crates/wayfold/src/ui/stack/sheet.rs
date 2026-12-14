//! TH-23 (R17): Stack's "Copy to ‹folder›…" opens this review sheet before anything is transferred: the destination,
//! how many items go, the items it skips and the names already in the folder (the queue's conflict dialog still
//! decides those). Copy (Return) and Move run the shelf's Copy/Move into the reviewed folder, which checks the items
//! again; the shelf keeps its references. Both checks run on a worker. The sheet opens in the main window, also when
//! Stack is shown in the floating panel, so nothing can change the destination under it.

use crate::app::state::display_name;
use crate::ui::shell::dialog_chrome::{self, field, footer, primary_button, section_heading};
use crate::ui::shell::theme::palette;
use crate::ui::shell::workspace::Workspace;
use crate::ui::stack::shelf::{ShelfPlan, cannot_add_text};
use gpui_kit::component::button::Button;
use gpui_kit::component::{Disableable as _, WindowExt as _, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::path::PathBuf;
use std::rc::Rc;
use wayfold_core::ops::TransferMode;

const MISSING: &str = "missing";
const INTO_ITSELF: &str = "the destination is inside it";
const ALREADY_HERE: &str = "already here";

/// What the sheet shows, gathered once when it opens.
struct Review {
    dest: PathBuf,
    sending: usize,
    /// Names with the reason they stay behind.
    skipped: Vec<(String, &'static str)>,
    /// Names of items to send that the destination already has.
    existing: Vec<String>,
    /// Why nothing can be transferred; disables Copy and Move.
    blocked: Option<String>,
}

impl Workspace {
    pub(crate) fn open_stack_sheet(&mut self, cx: &mut Context<Self>) {
        let dest = self.tab().location.clone();
        self.plan_shelf_transfer(dest.clone(), cx, move |_, plan, window, cx| show_stack_sheet(review(dest, plan), window, cx));
    }
}

fn show_stack_sheet(review: Review, window: &mut Window, cx: &mut Context<Workspace>) {
    // Stack may be in the floating panel: the main window takes the keys for the sheet.
    window.activate_window();
    let review = Rc::new(review);
    let workspace = cx.entity().downgrade();
    let (blocked, dest) = (review.blocked.is_some(), review.dest.clone());
    let run = Rc::new(move |mode: TransferMode, window: &mut Window, cx: &mut App| {
        if blocked {
            return;
        }
        // Closed by hand first: the dialog's own close would hand the focus back after the transfer took it.
        window.close_dialog(cx);
        let _ = workspace.update(cx, |w, cx| w.transfer_shelf_into(mode, dest.clone(), window, cx));
    });
    dialog_chrome::open(window, cx, move |dialog, _, cx| {
        let (on_ok, on_copy, on_move) = (run.clone(), run.clone(), run.clone());
        let off = |button: Button| match &review.blocked {
            Some(reason) => button.disabled(true).tooltip(SharedString::from(reason.clone())),
            None => button,
        };
        dialog
            .title("Review stack transfer")
            .w(px(520.))
            .child(sheet_body(&review, cx))
            .on_ok(move |_, window, cx| {
                on_ok(TransferMode::Copy, window, cx);
                false
            })
            .footer(
                footer(cx)
                    .child(Button::new("stack-sheet-cancel").label("Cancel").on_click(|_, window, cx| window.close_dialog(cx)))
                    .child(
                        off(Button::new("stack-sheet-move").label("Move"))
                            .on_click(move |_, window, cx| on_move(TransferMode::Move, window, cx)),
                    )
                    .child(
                        off(primary_button("stack-sheet-copy").label("Copy"))
                            .on_click(move |_, window, cx| on_copy(TransferMode::Copy, window, cx)),
                    ),
            )
    });
}

/// What the sheet shows for `plan`: what goes, what stays behind and why, and which names `dest` already has.
fn review(dest: PathBuf, plan: ShelfPlan) -> Review {
    let reason = |paths: Vec<PathBuf>, why: &'static str| paths.into_iter().map(move |p| (display_name(&p), why));
    let blocked = if !plan.writable {
        Some(cannot_add_text(&dest))
    } else if plan.sources.is_empty() {
        Some("No shelf items to put here".to_string())
    } else {
        None
    };
    let skipped =
        reason(plan.missing, MISSING).chain(reason(plan.into_itself, INTO_ITSELF)).chain(reason(plan.already_here, ALREADY_HERE)).collect();
    Review { sending: plan.sources.len(), dest, skipped, existing: plan.existing, blocked }
}

fn sheet_body(review: &Review, cx: &App) -> impl IntoElement {
    let p = palette(cx);
    let count = match review.sending {
        1 => "1 item goes into this folder".to_string(),
        n => format!("{n} items go into this folder"),
    };
    let line = |kind: &'static str, name: &str, text: String| {
        let selector = format!("stack-sheet-{kind}-{name}");
        div().text_sm().truncate().debug_selector(move || selector.clone()).child(text)
    };
    v_flex()
        .gap_1()
        .child(field("Destination", div().text_sm().truncate().child(crate::demo::shown_path(&review.dest))))
        .child(div().id("stack-sheet-count").test_support().role(Role::Status).aria_label(SharedString::from(count.clone())).child(count))
        .when(!review.skipped.is_empty(), |d| {
            d.child(section_heading("Skipped", cx).mt_2())
                .children(review.skipped.iter().map(|(name, why)| line("skipped", name, format!("{name} · {why}"))))
        })
        .when(!review.existing.is_empty(), |d| {
            d.child(section_heading("Already in this folder", cx).mt_2())
                .children(review.existing.iter().map(|name| line("exists", name, name.clone())))
                .child(div().text_xs().text_color(p.muted).child("The transfer asks what to do with each of them."))
        })
        .when_some(review.blocked.clone(), |d, reason| {
            d.child(
                div()
                    .id("stack-sheet-blocked")
                    .test_support()
                    .role(Role::Status)
                    .aria_label(SharedString::from(reason.clone()))
                    .mt_2()
                    .text_sm()
                    .text_color(p.muted)
                    .child(reason),
            )
        })
}
