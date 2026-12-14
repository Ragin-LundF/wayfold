//! T-367 NW-53/54: the permissions dialog previews exactly what changes, guards recursive lock-outs,
//! applies on a worker, reports failures and is undone with Cmd+Z.

use super::harness::{Env, keys, open, settle, settle_until};
use crate::app::actions::EditPermissions;
use crate::ui::fileops::permissions::{PermissionsView, Stage};
use crate::ui::shell::workspace::Workspace;
use gpui_kit::test::{ElementSnapshot, TestWindowExt as _};
use gpui_kit::{ElementId, Entity, Focusable as _, TestAppContext, VisualTestContext};
use std::os::unix::fs::PermissionsExt as _;
use std::path::Path;

/// Grid index of a box: owner read is 0, others execute is 8.
const OWNER_WRITE: usize = 1;
const OWNER_EXECUTE: usize = 2;

fn mode(path: &Path) -> u32 {
    std::fs::symlink_metadata(path).unwrap().permissions().mode() & 0o777
}

fn chmod(path: &Path, mode: u32) {
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
}

fn select(ws: &Entity<Workspace>, cx: &mut VisualTestContext, names: &[&str]) {
    ws.update(cx, |w, cx| {
        let paths: Vec<_> = names.iter().map(|n| w.tab().location.join(n)).collect();
        w.tab_mut().select_only(&paths[0]);
        w.tab_mut().selection.extend(paths[1..].iter().cloned());
        cx.notify();
    });
    settle(ws, cx);
}

/// Opens the dialog and waits for the first preview.
fn permissions_view(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> Entity<PermissionsView> {
    cx.dispatch_action(EditPermissions);
    settle(ws, cx);
    let view = ws.read_with(cx, |w, _| w.dialog_view.as_ref().and_then(|v| v.upgrade()));
    let view = view.and_then(|v| v.downcast::<PermissionsView>().ok()).expect("the dialog shows a PermissionsView");
    wait_ready(ws, &view, cx);
    view
}

fn wait_ready(ws: &Entity<Workspace>, view: &Entity<PermissionsView>, cx: &mut VisualTestContext) {
    settle_until(ws, cx, "the preview", |cx| view.read_with(cx, |v, _| matches!(v.stage, Stage::Ready(_))));
}

fn find(cx: &mut VisualTestContext, id: impl Into<ElementId>) -> ElementSnapshot {
    let id = id.into();
    cx.update(|window, cx| {
        window.render_frame(cx);
        window.find(id)
    })
}

/// Clicks without settling, so the state right after the click can be checked.
fn click(cx: &mut VisualTestContext, id: impl Into<ElementId>) {
    let id = id.into();
    cx.update(|window, cx| {
        window.render_frame(cx);
        window.click(id, cx);
    });
}

fn summary(cx: &mut VisualTestContext) -> String {
    find(cx, "perm-summary").label().unwrap_or_default().to_string()
}

fn apply_enabled(cx: &mut VisualTestContext) -> bool {
    find(cx, "perm-apply").disabled() != Some(true)
}

fn octal(view: &Entity<PermissionsView>, cx: &mut VisualTestContext) -> Option<String> {
    view.read_with(cx, |v, _| v.edit.octal())
}

#[gpui_kit::test]
fn toggling_a_box_updates_the_octal_and_the_preview_and_apply_waits_for_a_fresh_preview(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let file = env.work().join("a.txt");
    chmod(&file, 0o644);
    let (ws, cx) = open(cx, &env);
    keys(&ws, cx, "down");
    let view = permissions_view(&ws, cx);
    assert_eq!(octal(&view, cx).as_deref(), Some("644"));
    assert_eq!(summary(cx), "0 of 1 item(s) change");
    assert!(!apply_enabled(cx), "nothing to change, nothing to apply");

    click(cx, ("perm-bit", OWNER_EXECUTE));
    assert_eq!(octal(&view, cx).as_deref(), Some("744"));
    assert!(!apply_enabled(cx), "the preview is stale until it is worked out again");
    wait_ready(&ws, &view, cx);
    assert_eq!(summary(cx), "1 of 1 item(s) change");
    assert!(apply_enabled(cx));
    assert_eq!(find(cx, ("perm-bit", OWNER_EXECUTE)).checked(), Some(true));
    assert_eq!(mode(&file), 0o644, "nothing changes before Apply");

    cx.update(|window, cx| view.read(cx).octal.focus_handle(cx).focus(window, cx));
    keys(&ws, cx, "cmd-a backspace");
    assert!(cx.update(|window, _| window.try_find("perm-octal-hint")).is_none(), "an empty field is no mistake");
    cx.simulate_input("78");
    assert!(find(cx, "perm-octal-hint").visible(), "a hint for text that is no mode");
    assert_eq!(octal(&view, cx).as_deref(), Some("744"), "the bad text changes nothing");
    keys(&ws, cx, "cmd-a backspace");
    cx.simulate_input("600");
    wait_ready(&ws, &view, cx);
    assert_eq!(octal(&view, cx).as_deref(), Some("600"));
    assert_eq!(find(cx, ("perm-bit", OWNER_EXECUTE)).checked(), Some(false), "the grid follows the typed octal");
    assert_eq!(summary(cx), "1 of 1 item(s) change");
    assert!(cx.update(|window, _| window.try_find("perm-octal-hint")).is_none());
}

#[gpui_kit::test]
fn an_edit_plans_on_the_kept_walk_and_a_new_apply_to_walks_again(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let dir = env.work().join("d");
    std::fs::create_dir(&dir).unwrap();
    std::fs::write(dir.join("inner.txt"), "x").unwrap();
    let (ws, cx) = open(cx, &env);
    keys(&ws, cx, "down");
    let view = permissions_view(&ws, cx);
    click(cx, "perm-recursive");
    wait_ready(&ws, &view, cx);
    assert!(summary(cx).ends_with("of 2 item(s) change"), "{}", summary(cx));

    for name in ["new1.txt", "new2.txt"] {
        std::fs::write(dir.join(name), "x").unwrap();
    }
    click(cx, ("perm-bit", OWNER_EXECUTE));
    wait_ready(&ws, &view, cx);
    assert!(summary(cx).ends_with("of 2 item(s) change"), "a box only plans again: {}", summary(cx));
    click(cx, "perm-to-files");
    wait_ready(&ws, &view, cx);
    assert!(summary(cx).ends_with("of 3 item(s) change"), "apply-to walks again: {}", summary(cx));
}

#[gpui_kit::test]
fn a_mixed_selection_shows_mixed_boxes_and_no_octal(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt", "b.sh"]);
    chmod(&env.work().join("a.txt"), 0o644);
    chmod(&env.work().join("b.sh"), 0o755);
    let (ws, cx) = open(cx, &env);
    select(&ws, cx, &["a.txt", "b.sh"]);
    let view = permissions_view(&ws, cx);
    assert_eq!(octal(&view, cx), None);
    assert_eq!(find(cx, ("perm-bit", OWNER_EXECUTE)).indeterminate(), Some(true));
    assert_eq!(find(cx, ("perm-bit", OWNER_WRITE)).indeterminate(), Some(false));
    assert_eq!(find(cx, ("perm-bit", OWNER_WRITE)).checked(), Some(true));
}

#[gpui_kit::test]
fn a_recursive_lockout_needs_i_understand(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let dir = env.work().join("d");
    std::fs::create_dir(&dir).unwrap();
    std::fs::write(dir.join("inner.txt"), "x").unwrap();
    chmod(&dir, 0o755);
    let (ws, cx) = open(cx, &env);
    keys(&ws, cx, "down");
    let view = permissions_view(&ws, cx);

    click(cx, ("perm-bit", OWNER_EXECUTE));
    wait_ready(&ws, &view, cx);
    assert!(apply_enabled(cx), "without recursion there is no lock-out guard");
    assert!(cx.update(|window, _| window.try_find("perm-lockout")).is_none());

    click(cx, "perm-recursive");
    wait_ready(&ws, &view, cx);
    assert!(find(cx, "perm-lockout").visible(), "the lock-out message shows");
    assert!(!apply_enabled(cx), "blocked until the user ticks I understand");
    click(cx, "perm-understood");
    settle(&ws, cx);
    assert!(apply_enabled(cx));
    assert_eq!(mode(&dir), 0o755);
}

#[gpui_kit::test]
fn apply_then_cmd_z_restores_the_modes(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt", "b.txt"]);
    let (a, b) = (env.work().join("a.txt"), env.work().join("b.txt"));
    chmod(&a, 0o644);
    chmod(&b, 0o600);
    let (ws, cx) = open(cx, &env);
    select(&ws, cx, &["a.txt", "b.txt"]);
    let view = permissions_view(&ws, cx);

    click(cx, ("perm-bit", OWNER_EXECUTE));
    wait_ready(&ws, &view, cx);
    click(cx, "perm-apply");
    settle_until(&ws, cx, "the apply", |_| mode(&a) == 0o744 && mode(&b) == 0o700);
    wait_ready(&ws, &view, cx);
    assert_eq!(summary(cx), "0 of 2 item(s) change", "the preview is worked out again after Apply");
    assert!(view.read_with(cx, |v, _| v.failures.is_empty()));

    click(cx, "perm-close");
    keys(&ws, cx, "cmd-z");
    settle_until(&ws, cx, "the undo", |_| mode(&a) == 0o644 && mode(&b) == 0o600);
    assert!(ws.read_with(cx, |w, _| w.undo_stack.is_empty()));
}

#[gpui_kit::test]
fn an_item_changed_after_the_preview_is_reported_and_the_rest_is_applied(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt", "b.txt"]);
    let (a, b) = (env.work().join("a.txt"), env.work().join("b.txt"));
    chmod(&a, 0o644);
    chmod(&b, 0o644);
    let (ws, cx) = open(cx, &env);
    select(&ws, cx, &["a.txt", "b.txt"]);
    let view = permissions_view(&ws, cx);
    click(cx, ("perm-bit", OWNER_EXECUTE));
    wait_ready(&ws, &view, cx);

    chmod(&b, 0o640);
    click(cx, "perm-apply");
    settle_until(&ws, cx, "the report", |cx| view.read_with(cx, |v, _| !v.failures.is_empty()));
    assert_eq!((mode(&a), mode(&b)), (0o744, 0o640));
    let failures = view.read_with(cx, |v, _| v.failures.clone());
    let b = std::fs::canonicalize(&b).unwrap();
    assert_eq!(failures, [format!("{}: its permissions were changed in the meantime", b.display())], "plans hold link-free paths");
    let status = ws.read_with(cx, |w, _| w.status.clone().unwrap_or_default());
    assert!(status.starts_with("1 failed"), "{status}");
}
