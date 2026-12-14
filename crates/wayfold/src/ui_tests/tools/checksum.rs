//! T-367 NW-50: the checksum dialog computes on a worker, copies the hex, checks a pasted hash and
//! cancels its job when closed.

use super::harness::{Env, dialog_open, keys, open, settle, settle_until};
use crate::app::actions::{Checksum, TogglePreview};
use crate::ui::shell::workspace::Workspace;
use crate::ui::tools::checksum::{ChecksumView, Run};
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{Entity, Focusable as _, SharedString, TestAppContext, VisualTestContext};
use wayfold_core::tools::checksum::Algorithm;

const ABC_SHA256: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";

/// The workspace with `abc.txt` (content "abc") selected.
fn open_with_abc<'a>(cx: &'a mut TestAppContext, env: &Env) -> (Entity<Workspace>, &'a mut VisualTestContext) {
    std::fs::write(env.work().join("abc.txt"), b"abc").unwrap();
    let (ws, cx) = open(cx, env);
    keys(&ws, cx, "down");
    (ws, cx)
}

fn checksum_view(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> Entity<ChecksumView> {
    cx.dispatch_action(Checksum);
    settle(ws, cx);
    let view = ws.read_with(cx, |w, _| w.dialog_view.as_ref().and_then(|v| v.upgrade()));
    view.and_then(|v| v.downcast::<ChecksumView>().ok()).expect("the dialog shows a ChecksumView")
}

fn click(ws: &Entity<Workspace>, cx: &mut VisualTestContext, id: &str) {
    cx.update(|window, cx| {
        window.render_frame(cx);
        window.click(SharedString::from(id.to_string()), cx);
    });
    settle(ws, cx);
}

fn compute(ws: &Entity<Workspace>, view: &Entity<ChecksumView>, cx: &mut VisualTestContext) -> Vec<(Algorithm, String)> {
    click(ws, cx, "checksum-compute");
    settle_until(ws, cx, "the checksum", |cx| view.read_with(cx, |v, _| !matches!(v.run, Run::Running(_))));
    view.read_with(cx, |v, _| match &v.run {
        Run::Done(sums) => sums.clone(),
        _ => panic!("no checksum shown"),
    })
}

/// Types into the "Compare with" field as a user pasting does.
fn paste_expected(ws: &Entity<Workspace>, view: &Entity<ChecksumView>, cx: &mut VisualTestContext, text: &str) {
    cx.update(|window, cx| view.read(cx).expected.focus_handle(cx).focus(window, cx));
    keys(ws, cx, "cmd-a backspace");
    cx.simulate_input(text);
    settle(ws, cx);
}

fn select_only(ws: &Entity<Workspace>, cx: &mut VisualTestContext, name: &str) {
    ws.update(cx, |w, cx| {
        let target = w.tab().location.join(name);
        w.tab_mut().select_only(&target);
        cx.notify();
    });
    settle(ws, cx);
}

fn verdict(view: &Entity<ChecksumView>, cx: &mut VisualTestContext) -> Option<Option<Algorithm>> {
    cx.update(|_, cx| view.read(cx).verdict(cx))
}

#[gpui_kit::test]
fn computes_sha256_copies_the_hex_and_checks_a_pasted_hash(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let (ws, cx) = open_with_abc(cx, &env);
    let view = checksum_view(&ws, cx);

    assert_eq!(compute(&ws, &view, cx), [(Algorithm::Sha256, ABC_SHA256.to_string())], "SHA-256 is the default");
    cx.update(|window, cx| window.click(("checksum-copy", 0usize), cx));
    assert_eq!(cx.read_from_clipboard().and_then(|c| c.text()).as_deref(), Some(ABC_SHA256), "Copy puts the hex only");

    paste_expected(&ws, &view, cx, &format!("  {} ", ABC_SHA256.to_uppercase()));
    assert_eq!(verdict(&view, cx), Some(Some(Algorithm::Sha256)));
    let mut changed = ABC_SHA256.to_string();
    changed.replace_range(63.., "e");
    paste_expected(&ws, &view, cx, &changed);
    assert_eq!(verdict(&view, cx), Some(None), "does not match");
}

/// "All" reads once and shows the four checksums in the picker's order.
#[gpui_kit::test]
fn all_shows_the_four_checksums(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let (ws, cx) = open_with_abc(cx, &env);
    let view = checksum_view(&ws, cx);
    click(&ws, cx, "checksum-all");

    let sums = compute(&ws, &view, cx);
    let blake3 = wayfold_core::tools::compare::hash_file(&env.work().join("abc.txt"), &Default::default()).unwrap().to_hex().to_string();
    assert_eq!(
        sums,
        [
            (Algorithm::Md5, "900150983cd24fb0d6963f7d28e17f72".to_string()),
            (Algorithm::Sha1, "a9993e364706816aba3e25717850c26c9cd0d89d".to_string()),
            (Algorithm::Sha256, ABC_SHA256.to_string()),
            (Algorithm::Blake3, blake3),
        ]
    );
}

/// Cancel right after Compute: the late result is dropped, the dialog shows no hash.
#[gpui_kit::test]
fn cancel_shows_no_hash(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let (ws, cx) = open_with_abc(cx, &env);
    let view = checksum_view(&ws, cx);
    cx.update(|window, cx| {
        window.render_frame(cx);
        window.click("checksum-compute", cx);
        window.render_frame(cx);
        window.click("checksum-cancel", cx);
    });
    settle(&ws, cx);
    std::thread::sleep(std::time::Duration::from_millis(50));
    settle(&ws, cx);
    assert!(view.read_with(cx, |v, _| matches!(v.run, Run::Idle)), "a cancelled run showed a result");
}

/// R6: closing the dialog drops the view, and with it the job's cancel guard.
#[gpui_kit::test]
fn closing_the_dialog_drops_the_running_job(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let (ws, cx) = open_with_abc(cx, &env);
    let view = checksum_view(&ws, cx).downgrade();
    cx.update(|window, cx| {
        window.render_frame(cx);
        window.click("checksum-compute", cx);
    });
    click(&ws, cx, "checksum-close");
    assert!(!dialog_open(cx));
    assert!(view.upgrade().is_none(), "closing kept the view, so its job keeps running");
}

#[gpui_kit::test]
fn a_file_that_vanished_shows_the_error(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    let (ws, cx) = open_with_abc(cx, &env);
    let view = checksum_view(&ws, cx);
    std::fs::remove_file(env.work().join("abc.txt")).unwrap();
    click(&ws, cx, "checksum-compute");
    settle_until(&ws, cx, "the error", |cx| view.read_with(cx, |v, _| matches!(v.run, Run::Failed(_))));
    let why = view.read_with(cx, |v, _| match &v.run {
        Run::Failed(why) => why.clone(),
        _ => String::new(),
    });
    assert!(why.starts_with("Could not read the file"), "{why}");
}

/// T367-Q3: one regular file only. The Info section offers it for one file, not for a folder or two
/// files, and the command opens nothing for a folder.
#[gpui_kit::test]
fn checksum_is_offered_for_one_regular_file_only(cx: &mut TestAppContext) {
    let env = Env::new(&["b.txt"]);
    std::fs::create_dir(env.work().join("folder")).unwrap();
    let (ws, cx) = open_with_abc(cx, &env);
    cx.dispatch_action(TogglePreview);
    let offered = |cx: &mut VisualTestContext| {
        cx.update(|window, cx| {
            window.render_frame(cx);
            window.try_find("preview-checksum").is_some()
        })
    };
    select_only(&ws, cx, "folder");
    assert!(!offered(cx), "offered for a folder");
    cx.dispatch_action(Checksum);
    settle(&ws, cx);
    assert!(!dialog_open(cx), "the command opened for a folder");

    select_only(&ws, cx, "abc.txt");
    assert!(offered(cx), "not offered for one file");
    ws.update(cx, |w, cx| {
        let both: Vec<_> = w.rows().into_iter().filter(|e| e.name != "folder").cloned().collect();
        w.tab_mut().select_all(&both.iter().collect::<Vec<_>>());
        cx.notify();
    });
    assert!(!offered(cx), "offered for two files");
}
