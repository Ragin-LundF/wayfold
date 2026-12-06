//! RD-08: each pane's footer shows its own item count and selection, and the free space of its volume.

use super::harness::{Env, keys, open, settle_until};
use crate::app::actions::ToggleSplit;
use crate::ui::workspace::Workspace;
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

fn mount(path: &str, user_visible: bool, free: Option<u64>) -> Mount {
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
struct KernelMounts;
impl Drop for KernelMounts {
    fn drop(&mut self) {
        use_fixed_mounts(None);
    }
}

/// Fixes the mount table and lets the workspace read it like its volume poll does.
fn set_mounts(ws: &Entity<Workspace>, cx: &mut VisualTestContext, mounts: Vec<Mount>) -> KernelMounts {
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
    assert_eq!(footer(cx, "pane-free", 0).as_deref(), Some("5.00 GB free"));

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
    assert_eq!(footer(cx, "pane-free", 0).as_deref(), Some("7.00 GB free"));

    let redraws = Rc::new(Cell::new(0));
    let counter = redraws.clone();
    let _observe = cx.update(|_, cx| cx.observe(&ws, move |_, _| counter.set(counter.get() + 1)));
    let _reset = set_mounts(&ws, cx, vec![mount("/", true, Some(5_000_000_000)), mount(&share, false, Some(8_000_000_000))]);
    assert!(redraws.get() > 0, "a change on a hidden mount alone redraws the footer");
    assert_eq!(footer(cx, "pane-free", 0).as_deref(), Some("8.00 GB free"));

    let _reset = set_mounts(&ws, cx, vec![mount("/", true, Some(5_000_000_000)), mount(&share, false, None)]);
    assert_eq!(footer(cx, "pane-free", 0), None, "unknown stays unknown, never root's");
}
