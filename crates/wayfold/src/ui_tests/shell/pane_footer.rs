//! RD-08: each pane's footer shows its own item count and selection, and the free space of its volume.
//! NW-02: and the git branch of the shown folder's repository.

use super::harness::{Env, activate, keys, open, settle_until};
use crate::app::actions::ToggleSplit;
use crate::ui::shell::workspace::Workspace;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{Entity, VisualTestContext};
use std::cell::Cell;
use std::rc::Rc;
use wayfold_core::fs::{Mount, format_size, use_fixed_mounts};

fn footer(cx: &mut VisualTestContext, id: &'static str, pane: usize) -> Option<String> {
    cx.update(|window, cx| {
        window.render_frame(cx);
        window.try_find((id, pane)).map(|e| e.label().unwrap_or_default().to_owned())
    })
}

pub(in crate::ui_tests) fn mount(path: &str, user_visible: bool, free: Option<u64>) -> Mount {
    Mount {
        path: path.into(),
        fs_type: "apfs".into(),
        source: String::new(),
        local: true,
        user_visible,
        ejectable: false,
        free,
        total: free,
    }
}

/// The mount table is process-wide: Env's lock keeps other UI tests out while it is fixed.
pub(in crate::ui_tests) struct KernelMounts;
impl Drop for KernelMounts {
    fn drop(&mut self) {
        use_fixed_mounts(None);
    }
}

/// Fixes the mount table and lets the workspace read it like its volume poll does.
pub(in crate::ui_tests) fn set_mounts(ws: &Entity<Workspace>, cx: &mut VisualTestContext, mounts: Vec<Mount>) -> KernelMounts {
    let free: Vec<Option<String>> = mounts.iter().map(|m| m.free.map(format_size)).collect();
    use_fixed_mounts(Some(mounts));
    ws.update(cx, |_, cx| Workspace::refresh_volumes_now(cx));
    settle_until(ws, cx, "the mount table read", |cx| ws.read_with(cx, |w, _| w.mount_free == free));
    KernelMounts
}

#[gpui_kit::test]
fn rd08_each_pane_counts_its_own_items_and_selecting_changes_only_its_footer(cx: &mut gpui_kit::TestAppContext) {
    let env = Env::new(&["a.txt", "b.txt"]);
    let other = env.root.join("other");
    std::fs::create_dir(&other).unwrap();
    std::fs::write(other.join("c.txt"), b"x").unwrap();
    let (ws, cx) = open(cx, &env);
    cx.dispatch_action(ToggleSplit);
    ws.update_in(cx, |w, window, cx| {
        w.navigate(other.clone(), cx);
        w.activate_pane(0, window, cx);
    });
    settle_until(&ws, cx, "both panes listed", |cx| footer(cx, "pane-items", 1).as_deref() == Some("1 item"));
    assert_eq!(footer(cx, "pane-items", 0).as_deref(), Some("2 items"));

    keys(&ws, cx, "down");

    assert_eq!(footer(cx, "pane-items", 0).as_deref(), Some("2 items · 1 selected · 1 B"));
    assert_eq!(footer(cx, "pane-items", 1).as_deref(), Some("1 item"), "the other pane keeps its own footer");
}

#[gpui_kit::test]
fn rd08_free_space_shows_only_while_the_volume_reports_it(cx: &mut gpui_kit::TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let (ws, cx) = open(cx, &env);

    let _reset = set_mounts(&ws, cx, vec![mount("/", true, Some(5_000_000_000))]);
    assert_eq!(footer(cx, "pane-free", 0).as_deref(), Some("5.00 GB available"));

    let _reset = set_mounts(&ws, cx, vec![mount("/", true, None)]);
    assert_eq!(footer(cx, "pane-free", 0), None, "no free-space text when it is unknown");
    assert_eq!(footer(cx, "pane-items", 0).as_deref(), Some("1 item"), "the count stays");
}

#[gpui_kit::test]
fn rd08_a_folder_on_a_hidden_mount_shows_that_mounts_space_never_the_startup_disks(cx: &mut gpui_kit::TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let (ws, cx) = open(cx, &env);
    let share = env.root.to_string_lossy().into_owned();

    let _reset = set_mounts(&ws, cx, vec![mount("/", true, Some(5_000_000_000)), mount(&share, false, Some(7_000_000_000))]);
    assert_eq!(footer(cx, "pane-free", 0).as_deref(), Some("7.00 GB available"));

    let redraws = Rc::new(Cell::new(0));
    let counter = redraws.clone();
    let _observe = cx.update(|_, cx| cx.observe(&ws, move |_, _| counter.set(counter.get() + 1)));
    let _reset = set_mounts(&ws, cx, vec![mount("/", true, Some(5_000_000_000)), mount(&share, false, Some(8_000_000_000))]);
    assert!(redraws.get() > 0, "a change on a hidden mount alone redraws the footer");
    assert_eq!(footer(cx, "pane-free", 0).as_deref(), Some("8.00 GB available"));

    let _reset = set_mounts(&ws, cx, vec![mount("/", true, Some(5_000_000_000)), mount(&share, false, None)]);
    assert_eq!(footer(cx, "pane-free", 0), None, "unknown stays unknown, never root's");
}

/// A fake repository: `<dir>/.git/HEAD` with `head`, as git writes it.
fn write_head(dir: &std::path::Path, head: &str) {
    std::fs::create_dir_all(dir.join(".git")).unwrap();
    std::fs::write(dir.join(".git/HEAD"), head).unwrap();
}

#[gpui_kit::test]
fn nw02_footer_shows_the_branch_and_follows_head_on_window_activation(cx: &mut gpui_kit::TestAppContext) {
    let env = Env::new(&["a.txt"]);
    write_head(&env.work(), "ref: refs/heads/main\n");
    let (ws, cx) = open(cx, &env);
    settle_until(&ws, cx, "the branch read", |cx| footer(cx, "pane-branch", 0).is_some());
    assert_eq!(footer(cx, "pane-branch", 0).as_deref(), Some("Git branch main"));

    write_head(&env.work(), "ref: refs/heads/feature/login\n");
    activate(&ws, cx);
    settle_until(&ws, cx, "the new branch read", |cx| footer(cx, "pane-branch", 0).as_deref() == Some("Git branch feature/login"));

    write_head(&env.work(), "a1b2c3d4e5f60718293a4b5c6d7e8f9012345678\n");
    activate(&ws, cx);
    settle_until(&ws, cx, "the detached head read", |cx| footer(cx, "pane-branch", 0).as_deref() == Some("Git, detached at a1b2c3d"));
}

#[gpui_kit::test]
fn nw02_split_panes_each_show_their_own_repository_and_none_outside_one(cx: &mut gpui_kit::TestAppContext) {
    let env = Env::new(&[]);
    let (work, other, plain) = (env.work(), env.root.join("other"), env.root.join("plain"));
    write_head(&work, "ref: refs/heads/main\n");
    write_head(&other, "ref: refs/heads/dev\n");
    std::fs::create_dir(&plain).unwrap();
    std::fs::write(plain.join("p.txt"), b"x").unwrap();
    let (ws, cx) = open(cx, &env);
    cx.dispatch_action(ToggleSplit);
    ws.update(cx, |w, cx| w.navigate(other.clone(), cx));
    settle_until(&ws, cx, "both branches read", |cx| footer(cx, "pane-branch", 1).as_deref() == Some("Git branch dev"));
    assert_eq!(footer(cx, "pane-branch", 0).as_deref(), Some("Git branch main"));

    ws.update(cx, |w, cx| w.navigate(plain.clone(), cx));
    settle_until(&ws, cx, "the plain folder listed", |cx| footer(cx, "pane-items", 1).as_deref() == Some("1 item"));
    settle_until(&ws, cx, "plain's head read", |cx| ws.read_with(cx, |w, _| w.git.contains_key(&plain)));
    assert_eq!(footer(cx, "pane-branch", 1), None, "no branch outside a repository");
    assert_eq!(footer(cx, "pane-branch", 0).as_deref(), Some("Git branch main"), "the other pane keeps its branch");
}

#[gpui_kit::test]
fn nw02_a_long_branch_truncates_and_the_free_space_stays_inside_a_narrow_footer(cx: &mut gpui_kit::TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let branch = format!("feature/{}", "x".repeat(72));
    write_head(&env.work(), &format!("ref: refs/heads/{branch}\n"));
    let (ws, cx) = open(cx, &env);
    let _reset = set_mounts(&ws, cx, vec![mount("/", true, Some(5_000_000_000))]);
    cx.dispatch_action(ToggleSplit);
    cx.simulate_resize(gpui_kit::size(gpui_kit::px(900.), gpui_kit::px(600.)));
    settle_until(&ws, cx, "the long branch read", |cx| footer(cx, "pane-branch", 0).is_some_and(|l| l.ends_with(&branch)));

    let (free, branch_box) = cx.update(|window, cx| {
        window.render_frame(cx);
        (window.find(("pane-free", 0usize)).bounds(), window.find(("pane-branch", 0usize)).bounds())
    });
    let footer_box = cx.debug_bounds("pane-footer-0").expect("the footer is drawn");
    assert!(
        free.left() >= footer_box.left() && free.right() <= footer_box.right(),
        "free space {free:?} stays inside the footer {footer_box:?}"
    );
    assert!(branch_box.right() <= free.left(), "the branch {branch_box:?} truncates before the free space {free:?}");
}
