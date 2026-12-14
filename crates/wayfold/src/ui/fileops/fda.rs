//! Full Disk Access help (spec feature-wave 03): after a permission error, while WayFold lacks FDA,
//! the status line and the listing error get a "Grant Full Disk Access…" button, and the first such
//! error per session opens the help card once. Never shown up front, never blocking.

use crate::ui::shell::dialog_chrome::{self, as_primary, footer, primary_button};
use crate::ui::shell::theme::palette;
use crate::ui::shell::workspace::Workspace;
use gpui_kit::component::button::Button;
use gpui_kit::component::{WindowExt as _, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::path::Path;
use std::time::Duration;
use wayfold_core::platform;

const GRANT_LABEL: &str = "Grant Full Disk Access…";
const POLL: Duration = Duration::from_secs(2);
pub(crate) const WHY: &str =
    "macOS keeps WayFold out of protected folders such as Desktop, Documents and Downloads until you grant it Full Disk Access.";

/// Session state, in memory only: the last probe's answer and whether the card was offered yet.
#[derive(Default)]
struct FdaHelp {
    granted: bool,
    card_shown: bool,
}

impl Global for FdaHelp {}

/// Probes FDA again and redraws the windows when the answer changed. Returns whether it is granted.
pub(crate) fn recheck(cx: &mut App) -> bool {
    let granted = platform::has_full_disk_access();
    let help = cx.default_global::<FdaHelp>();
    if help.granted != granted {
        help.granted = granted;
        cx.refresh_windows();
    }
    granted
}

/// The answer of the last probe; false before the first one.
pub(crate) fn granted(cx: &App) -> bool {
    cx.try_global::<FdaHelp>().is_some_and(|h| h.granted)
}

/// True when `denied` (something failed with a permission error) and FDA is missing. The first such
/// call per session opens the help card in `w`'s window.
pub(crate) fn offer(w: &Workspace, denied: bool, cx: &mut Context<Workspace>) -> bool {
    if !denied || recheck(cx) {
        return false;
    }
    if !std::mem::replace(&mut cx.default_global::<FdaHelp>().card_shown, true) {
        let own = Some(cx.entity().downgrade());
        w.with_main_window(cx, move |window, cx| open_card(own, window, cx));
    }
    true
}

/// `offer` for failures just put in `w.status`: the status then carries the grant button.
pub(crate) fn offer_on_status(w: &mut Workspace, denied: bool, cx: &mut Context<Workspace>) {
    w.status_fda = if offer(w, denied, cx) { w.status.clone() } else { None };
}

/// Whether the status line shows the grant button.
pub(crate) fn status_offers(w: &Workspace, cx: &App) -> bool {
    w.status.is_some() && w.status_fda == w.status && !granted(cx)
}

/// Whether `error` on `path` is macOS's privacy protection or a file permission. Never for a remote
/// (SFTP) path: Full Disk Access cannot open a folder on a server.
pub(crate) fn denied(error: &str, path: &Path) -> bool {
    !wayfold_core::fs::is_virtual(path) && platform::is_permission_error(error)
}

/// Whether a listing error of `path` shows the grant button.
pub(crate) fn error_offers(error: &str, path: &Path, cx: &App) -> bool {
    denied(error, path) && !granted(cx)
}

/// The "Grant Full Disk Access…" button; it opens the help card.
pub(crate) fn grant_button(id: &'static str) -> Button {
    Button::new(id).label(GRANT_LABEL).accessibility_label("Grant Full Disk Access, opens help").on_click(|_, window, cx| {
        // A click goes to the active window, whose workspace `target_workspace` returns.
        let own = crate::ui::shell::windows::target_workspace(cx).map(|ws| ws.downgrade());
        open_card(own, window, cx)
    })
}

/// The help card. While open it re-checks FDA every 2 s (and on window activation, see `Workspace`).
/// `own` is the workspace of the card's window (see `transfers_run`).
pub(crate) fn open_card(own: Option<WeakEntity<Workspace>>, window: &mut Window, cx: &mut App) {
    recheck(cx);
    let bundle = platform::own_app_bundle();
    let poll = cx.spawn(async move |cx| {
        loop {
            cx.background_executor().timer(POLL).await;
            cx.update(recheck);
        }
    });
    dialog_chrome::open(window, cx, move |dialog, _, cx| {
        // The dialog owns the poll: closing it drops the builder and so ends the task.
        let _poll = &poll;
        let granted = granted(cx);
        let p = palette(cx);
        let body = if granted { granted_text(bundle.is_some()) } else { steps(bundle.is_some(), cx) };
        // Quitting would stop running transfers (of every window), so the card asks to wait instead.
        let transfers_run = transfers_run(own.as_ref(), cx);
        let relaunch = bundle.clone().filter(|_| granted && !transfers_run);
        let wait = bundle.is_some() && granted && transfers_run;
        let reveal = bundle.clone();
        dialog
            .title("Full Disk Access")
            .w(px(480.))
            .child(v_flex().gap_3().text_sm().child(div().text_color(p.muted).child(WHY)).child(body))
            .footer(
                footer(cx)
                    .child(Button::new("fda-close").label("Close").on_click(|_, window, cx| window.close_dialog(cx)))
                    .when_some(reveal, |d, bundle| {
                        d.child(Button::new("fda-reveal").label("Show WayFold in Finder").on_click(move |_, window, cx| {
                            report(platform::reveal_in_finder(&bundle), window, cx);
                        }))
                    })
                    .child(
                        Button::new("fda-open-settings")
                            .when(!granted, |b| as_primary(b, "fda-open-settings"))
                            .label("Open System Settings")
                            .on_click(|_, window, cx| report(platform::open_full_disk_access_settings(), window, cx)),
                    )
                    .when(wait, |d| {
                        d.child(
                            div()
                                .id("fda-wait-transfers")
                                .text_sm()
                                .text_color(p.muted)
                                .child("Wait for transfers to finish, then quit and reopen WayFold.")
                                .test_support(),
                        )
                    })
                    .when_some(relaunch, |d, bundle| {
                        d.child(primary_button("fda-relaunch").label("Quit & Reopen").on_click(move |_, window, cx| {
                            quit_and_reopen(&bundle, window, cx);
                        }))
                    }),
            )
    });
}

/// Rendering leases the card's window, so `main_workspaces` skips that window: its workspace comes as `own`.
fn transfers_run(own: Option<&WeakEntity<Workspace>>, cx: &App) -> bool {
    let own = own.and_then(WeakEntity::upgrade);
    crate::ui::shell::windows::main_workspaces(cx).into_iter().chain(own).any(|ws| ws.read(cx).active_transfer_count() > 0)
}

fn steps(in_bundle: bool, cx: &App) -> AnyElement {
    let add = if in_bundle {
        "Add WayFold with + (or drag it in from Finder) and turn it on."
    } else {
        "This WayFold does not run from an app: add the terminal it runs in, or the wayfold binary, and turn it on."
    };
    let reopen = if in_bundle { "Quit and reopen WayFold." } else { "Restart WayFold." };
    let p = palette(cx);
    let step = |n: usize, text: &'static str| div().flex().gap_2().child(div().text_color(p.muted).child(format!("{n}."))).child(text);
    v_flex()
        .id(if in_bundle { "fda-steps-app" } else { "fda-steps-dev" })
        .role(Role::List)
        .aria_label("Steps to grant Full Disk Access")
        .gap_1()
        .child(step(1, "Open System Settings > Privacy & Security > Full Disk Access."))
        .child(step(2, add))
        .child(step(3, reopen))
        .test_support()
        .into_any_element()
}

fn granted_text(in_bundle: bool) -> AnyElement {
    let text = if in_bundle { "Granted - quit and reopen WayFold to apply." } else { "Granted - restart WayFold to apply." };
    div().id("fda-granted").child(text).test_support().into_any_element()
}

/// Saves at once so the new instance restores this session, starts it, then quits.
fn quit_and_reopen(bundle: &Path, window: &mut Window, cx: &mut App) {
    crate::ui::shell::windows::save_now(cx);
    match platform::relaunch(bundle) {
        Ok(()) => cx.quit(),
        Err(e) => window.push_notification(format!("Could not reopen WayFold: {e}"), cx),
    }
}

fn report(result: std::io::Result<()>, window: &mut Window, cx: &mut App) {
    if let Err(e) = result {
        window.push_notification(e.to_string(), cx);
    }
}
