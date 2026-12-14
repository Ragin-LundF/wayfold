//! T-248: drag handles for sidebar, split, terminal and transfer queue (the side preview's own
//! drag tests are in `preview.rs`): drag, clamps, double-click reset, saving and window shrink.

use super::harness::{Env, open, settle, settle_until};
use crate::app::actions::{TogglePreview, ToggleQueue, ToggleSplit};
use crate::terminal_view::TerminalPanel;
use crate::ui::shell::pane_resize::{BOTTOM_PANE_MIN_H, MIN_BROWSER_H, NARROW_SIDEBAR_W, SIDEBAR_MAX_W, SIDEBAR_MIN_W};
use crate::ui::shell::theme::{MIN_LIST_W, PREVIEW_W, QUEUE_H, STRIP_W, TERMINAL_H, default_sidebar_w, footer_h, title_bar_h};
use crate::ui::shell::workspace::{LIST_COLUMN_MAX_W, LIST_COLUMN_MIN_W, Prefs, Workspace};
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    Bounds, Entity, Modifiers, MouseButton, MouseDownEvent, MouseUpEvent, Pixels, Point, TestAppContext, VisualTestContext, point, px, size,
};
use std::path::PathBuf;
use std::time::Duration;
use wayfold_core::store::storage;

/// Bottom panes have a 1 pt top border; their handle starts under it.
const BORDER: f32 = 1.;

fn bounds_of(cx: &mut VisualTestContext, id: &'static str) -> Option<Bounds<Pixels>> {
    cx.update(|window, cx| window.render_frame(cx));
    cx.debug_bounds(id)
}

fn drag(cx: &mut VisualTestContext, id: &'static str, to: impl FnOnce(Point<Pixels>) -> Point<Pixels>) {
    let from = bounds_of(cx, id).unwrap_or_else(|| panic!("{id} is drawn")).center();
    cx.update(|window, cx| window.drag(from, to(from), cx));
}

/// A single click (`[1]`) or double-click (`[1, 2]`) at `position`.
fn click_at(cx: &mut VisualTestContext, position: Point<Pixels>, click_counts: &[usize]) {
    for &click_count in click_counts {
        let modifiers = Modifiers::none();
        cx.simulate_event(MouseDownEvent { button: MouseButton::Left, position, modifiers, click_count, first_mouse: false });
        cx.simulate_event(MouseUpEvent { button: MouseButton::Left, position, modifiers, click_count });
    }
}

fn double_click(cx: &mut VisualTestContext, id: &'static str) {
    let position = bounds_of(cx, id).unwrap_or_else(|| panic!("{id} is drawn")).center();
    click_at(cx, position, &[1, 2]);
}

/// Location and selection of every browser pane.
fn pane_states(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> Vec<(PathBuf, usize)> {
    ws.read_with(cx, |w, _| w.panes.iter().map(|p| (p.tab().location.clone(), p.tab().selection.len())).collect())
}

/// Opens the terminal with a zsh session and waits until its grid is laid out.
fn open_terminal(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> Entity<TerminalPanel> {
    // SAFETY: serialized by the Env lock; ZDOTDIR would point zsh at the user's real config.
    unsafe {
        std::env::set_var("SHELL", "/bin/zsh");
        std::env::remove_var("ZDOTDIR");
    }
    ws.update_in(cx, |w, window, cx| w.toggle_terminal(window, cx));
    let panel = ws.read_with(cx, |w, _| w.terminal.clone().expect("terminal panel"));
    settle_until(ws, cx, "terminal session", |cx| {
        cx.update(|window, cx| window.render_frame(cx));
        panel.read_with(cx, |p, _| p.active_grid_size()).is_some()
    });
    panel
}

fn prefs(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> Prefs {
    ws.read_with(cx, |w, _| w.prefs.clone())
}

/// Lets the debounced save run and waits until the saved prefs match.
fn saved(ws: &Entity<Workspace>, cx: &mut VisualTestContext, what: &str, done: impl Fn(&Prefs) -> bool) {
    cx.executor().advance_clock(Duration::from_secs(1));
    settle_until(ws, cx, what, |_| done(&storage::load::<Prefs>("prefs")));
}

fn viewport_h(cx: &mut VisualTestContext) -> f32 {
    cx.update(|window, _| window.viewport_size().height.to_f64() as f32)
}

fn viewport_w(cx: &mut VisualTestContext) -> f32 {
    cx.update(|window, _| window.viewport_size().width.to_f64() as f32)
}

/// Tallest a bottom pane gets when it is the only one open.
fn max_bottom_h(cx: &mut VisualTestContext) -> f32 {
    let vh = viewport_h(cx);
    vh - title_bar_h(vh) - footer_h(vh) - MIN_BROWSER_H
}

#[test]
fn prefs_without_pane_sizes_load_with_the_default_sizes() {
    let prefs: Prefs = serde_json::from_str("{}").unwrap();
    assert_eq!((prefs.sidebar_width, prefs.terminal_height, prefs.queue_height, prefs.split_ratio), (None, TERMINAL_H, QUEUE_H, 0.5));
}

/// TH-C1: files before TH-26 stored the old 180 pt default whether dragged or not; it gives way to the guide's
/// default, any other width was dragged and is kept. An undragged width stays out of the file.
#[test]
fn the_old_default_sidebar_width_follows_the_window_and_a_dragged_one_is_kept() {
    let width = |json: &str| serde_json::from_str::<Prefs>(json).unwrap().sidebar_width;
    assert_eq!(width(r#"{"sidebar_width": 180.0}"#), None);
    assert_eq!(width(r#"{"sidebar_width": 220.0}"#), Some(220.));
    assert_eq!(width(r#"{"sidebar_width": null}"#), None);
    assert_eq!(width(r#"{"sidebar_width": "wide", "split_ratio": 0.3}"#), None, "a garbled width keeps the rest");
    assert_eq!(serde_json::from_str::<Prefs>(r#"{"sidebar_width": "wide", "split_ratio": 0.3}"#).unwrap().split_ratio, 0.3);
    assert!(!serde_json::to_string(&Prefs::default()).unwrap().contains("sidebar_width"));
}

#[test]
fn the_default_sidebar_width_is_a_share_of_the_window_within_its_bounds() {
    assert_eq!(default_sidebar_w(1360.), 230., "16.9 % of the prototype's window");
    assert_eq!(default_sidebar_w(1000.), 197., "never narrower");
    assert_eq!(default_sidebar_w(2400.), 276., "never wider");
}

#[test]
fn missing_or_garbled_list_column_widths_load_as_defaults_and_odd_ones_are_clamped() {
    let widths = |json: &str| serde_json::from_str::<Prefs>(json).unwrap().list_columns;
    let defaults = Prefs::default().list_columns;
    assert_eq!(widths("{}"), defaults);
    assert_eq!(widths(r#"{"list_columns": "wide"}"#), defaults);
    assert_eq!(widths(r#"{"list_columns": [100, 200]}"#), defaults);
    assert_eq!(widths(r#"{"list_columns": null}"#), defaults);
    assert_eq!(widths(r#"{"list_columns": [1, 2000, 120, 160]}"#), [LIST_COLUMN_MIN_W, LIST_COLUMN_MAX_W, 120., 160.]);
}

#[gpui_kit::test]
fn a_dragged_list_column_width_survives_a_restart(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let (ws, cx) = open(cx, &env);
    settle(&ws, cx);
    let default_name_w = Prefs::default().list_columns[0];
    drag(cx, "th-resize-0-0", |from| point(from.x + px(80.), from.y));
    let widths = prefs(&ws, cx).list_columns;
    assert!((widths[0] - (default_name_w + 80.)).abs() < 3., "the Name column grows by the drag: {}", widths[0]);
    saved(&ws, cx, "column widths saved", |p| p.list_columns == widths);

    let (reopened, cx) = open(cx, &env);
    assert_eq!(prefs(&reopened, cx).list_columns, widths);
}

/// RD-20: in a narrow pane Kind, then Modified, give way instead of being cut; every shown column fits the pane.
#[gpui_kit::test]
fn narrow_split_panes_hide_kind_then_modified_instead_of_cutting_them(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let (ws, cx) = open(cx, &env);
    cx.dispatch_action(ToggleSplit);
    // A fixed sidebar: the default one follows the window (TH-C1) and would move the thresholds below.
    ws.update(cx, |w, _| w.prefs.sidebar_width = Some(180.));
    settle(&ws, cx);
    // (window width, Kind shown, Modified shown) with the default column widths (750 pt in all).
    for (width, kind, modified) in [(2400., true, true), (1600., false, true), (1100., false, false)] {
        cx.simulate_resize(size(px(width), px(800.)));
        cx.update(|window, cx| window.render_frame(cx));
        for (ix, kind_id, modified_id, size_id) in
            [(0, "th-resize-0-2", "th-resize-0-3", "th-resize-0-1"), (1, "th-resize-1-2", "th-resize-1-3", "th-resize-1-1")]
        {
            let shown = (bounds_of(cx, kind_id).is_some(), bounds_of(cx, modified_id).is_some());
            assert_eq!(shown, (kind, modified), "pane {ix} at {width} pt: (Kind, Modified)");
            let pane = bounds_of(cx, if ix == 0 { "pane-header-0" } else { "pane-header-1" }).expect("pane header");
            let last = [modified_id, kind_id, size_id].into_iter().find_map(|id| bounds_of(cx, id)).expect("Size stays");
            // Name and Size alone may still be wider than the narrowest pane: they never give way.
            if modified {
                assert!(last.right() <= pane.right(), "pane {ix} at {width} pt: the last column ends inside the pane");
            }
        }
    }
}

#[gpui_kit::test]
fn the_sidebar_handle_resizes_clamps_resets_and_persists(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let (ws, cx) = open(cx, &env);
    let default_w = default_sidebar_w(viewport_w(cx));
    assert_eq!(bounds_of(cx, "sidebar-resize").expect("sidebar handle").center().x, px(default_w));

    drag(cx, "sidebar-resize", |from| point(from.x + px(60.), from.y));
    assert_eq!(prefs(&ws, cx).sidebar_width, Some(default_w + 60.));
    assert_eq!(bounds_of(cx, "sidebar-pane").unwrap().size.width, px(default_w + 60.), "the sidebar is drawn wider");
    assert_eq!(bounds_of(cx, "sidebar-resize").unwrap().center().x, px(default_w + 60.), "the handle follows");
    cx.simulate_resize(size(px(2400.), px(1000.)));
    assert_eq!(bounds_of(cx, "sidebar-pane").unwrap().size.width, px(default_w + 60.), "a dragged width ignores the window");
    drag(cx, "sidebar-resize", |from| point(from.x + px(800.), from.y));
    assert_eq!(prefs(&ws, cx).sidebar_width, Some(SIDEBAR_MAX_W));
    drag(cx, "sidebar-resize", |from| point(px(5.), from.y));
    assert_eq!(prefs(&ws, cx).sidebar_width, Some(SIDEBAR_MIN_W));
    saved(&ws, cx, "sidebar width saved", |p| p.sidebar_width == Some(SIDEBAR_MIN_W));

    let (reopened, cx) = open(cx, &env);
    assert_eq!(prefs(&reopened, cx).sidebar_width, Some(SIDEBAR_MIN_W), "the saved width survives a restart");
    double_click(cx, "sidebar-resize");
    assert_eq!(prefs(&reopened, cx).sidebar_width, None);
    saved(&reopened, cx, "reset width saved", |p| p.sidebar_width.is_none());
    let default_w = default_sidebar_w(viewport_w(cx));
    assert_eq!(bounds_of(cx, "sidebar-pane").unwrap().size.width, px(default_w), "the reset sidebar follows the window again");
}

#[gpui_kit::test]
fn a_wide_sidebar_narrows_the_side_preview_limit_and_narrow_windows_keep_the_slim_sidebar(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let (ws, cx) = open(cx, &env);
    cx.simulate_resize(size(px(1000.), px(700.)));
    cx.dispatch_action(TogglePreview);
    drag(cx, "sidebar-resize", |from| point(from.x + px(800.), from.y));
    drag(cx, "preview-resize", |from| point(px(10.), from.y));
    assert_eq!(prefs(&ws, cx).preview_width, 1000. - SIDEBAR_MAX_W - MIN_LIST_W, "the list keeps its room beside the wide sidebar");
    // A wider saved width (from a narrower sidebar) is clamped when drawn.
    ws.update(cx, |w, cx| {
        w.prefs.preview_width = 5000.;
        cx.notify();
    });
    assert_eq!(bounds_of(cx, "preview-resize").unwrap().left(), px(SIDEBAR_MAX_W + MIN_LIST_W));

    cx.simulate_resize(size(px(800.), px(600.)));
    assert!(bounds_of(cx, "sidebar-resize").is_none(), "no handle in a narrow window");
    assert_eq!(ws.read_with(cx, |w, _| w.sidebar_width(800.)), NARROW_SIDEBAR_W);
}

#[gpui_kit::test]
fn the_split_handle_resizes_both_panes_clamps_and_resets(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let (ws, cx) = open(cx, &env);
    cx.dispatch_action(ToggleSplit);
    settle(&ws, cx);
    let viewport_w = viewport_w(cx);
    let sidebar_w = default_sidebar_w(viewport_w);
    // RD-16: the panes share the room beside the action strip; the handle is centred on its left edge.
    let area = viewport_w - sidebar_w - STRIP_W;
    let middle = bounds_of(cx, "split-resize").expect("split handle").center().x;
    assert_eq!(middle, px(sidebar_w + area / 2.), "panes start equal");
    let strip = cx.update(|window, _| window.find("pane-strip").bounds());
    assert_eq!(strip.left(), middle, "the handle is centred on the strip's left edge");
    assert_eq!(strip.size.width, px(STRIP_W), "TH-14: the strip is one icon column wide");

    drag(cx, "split-resize", |from| point(from.x + px(100.), from.y));
    assert_eq!(bounds_of(cx, "split-resize").expect("split handle").center().x, middle + px(100.), "the handle follows the pointer");
    let ratio = prefs(&ws, cx).split_ratio;
    assert!(ratio > 0.55, "ratio after drag: {ratio}");
    let first = ws.read_with(cx, |w, _| w.pane_width(0, viewport_w));
    assert!((first - area * ratio).abs() < 0.01 && first > area / 2. + 90., "first pane is {first} wide");

    drag(cx, "split-resize", |from| point(px(viewport_w), from.y));
    assert_eq!(ws.read_with(cx, |w, _| w.pane_width(1, viewport_w)).round(), MIN_LIST_W, "the second pane keeps its room");
    drag(cx, "split-resize", |from| point(px(0.), from.y));
    assert_eq!(ws.read_with(cx, |w, _| w.pane_width(0, viewport_w)).round(), MIN_LIST_W, "the first pane keeps its room");
    saved(&ws, cx, "split ratio saved", |p| (p.split_ratio - MIN_LIST_W / area).abs() < 0.001);

    double_click(cx, "split-resize");
    assert_eq!(prefs(&ws, cx).split_ratio, 0.5);
}

#[gpui_kit::test]
fn the_queue_handle_resizes_clamps_resets_persists_and_shrinks_with_the_window(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let (ws, cx) = open(cx, &env);
    cx.dispatch_action(ToggleQueue);
    let top = bounds_of(cx, "queue-resize").expect("queue handle").top();
    let vh = viewport_h(cx);
    assert_eq!(top, px(vh - footer_h(vh) - QUEUE_H + BORDER));

    drag(cx, "queue-resize", |from| point(from.x, from.y - px(80.)));
    let height = prefs(&ws, cx).queue_height;
    assert_eq!(height, QUEUE_H + 80., "the drag starts without a jump");
    assert_eq!(bounds_of(cx, "queue-resize").unwrap().top(), top - px(80.), "the queue is drawn taller");
    drag(cx, "queue-resize", |from| point(from.x, px(0.)));
    assert_eq!(prefs(&ws, cx).queue_height, max_bottom_h(cx), "the browser keeps its room");
    let bottom = px(viewport_h(cx));
    drag(cx, "queue-resize", |from| point(from.x, bottom));
    assert_eq!(prefs(&ws, cx).queue_height, BOTTOM_PANE_MIN_H);
    saved(&ws, cx, "queue height saved", |p| p.queue_height == BOTTOM_PANE_MIN_H);
    double_click(cx, "queue-resize");
    assert_eq!(prefs(&ws, cx).queue_height, QUEUE_H);
    saved(&ws, cx, "reset height saved", |p| p.queue_height == QUEUE_H);

    // A tall queue saved in a bigger window is clamped when the window shrinks.
    ws.update(cx, |w, _| w.prefs.queue_height = 5000.);
    cx.simulate_resize(size(px(1000.), px(560.)));
    assert_eq!(bounds_of(cx, "queue-resize").unwrap().top(), px(title_bar_h(560.) + MIN_BROWSER_H + BORDER));
}

#[gpui_kit::test]
fn the_preview_handle_resets_on_double_click(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let (ws, cx) = open(cx, &env);
    cx.dispatch_action(TogglePreview);
    drag(cx, "preview-resize", |from| point(from.x - px(100.), from.y));
    assert_ne!(prefs(&ws, cx).preview_width, PREVIEW_W);
    double_click(cx, "preview-resize");
    assert_eq!(prefs(&ws, cx).preview_width, PREVIEW_W);
}

#[gpui_kit::test]
fn the_terminal_handle_resizes_the_pane_and_the_shell_gets_the_new_rows(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let (ws, cx) = open(cx, &env);
    let panel = open_terminal(&ws, cx);
    let grid = |cx: &mut VisualTestContext| {
        cx.update(|window, cx| window.render_frame(cx));
        panel.read_with(cx, |p, _| p.active_grid_size())
    };
    let (rows, cols) = grid(cx).unwrap();
    let vh = viewport_h(cx);
    assert_eq!(bounds_of(cx, "terminal-resize").expect("terminal handle").top(), px(vh - footer_h(vh) - TERMINAL_H + BORDER));

    drag(cx, "terminal-resize", |from| point(from.x, from.y - px(100.)));
    assert_eq!(prefs(&ws, cx).terminal_height, TERMINAL_H + 100., "the drag starts without a jump");
    let (taller_rows, taller_cols) = grid(cx).unwrap();
    assert!(taller_rows > rows && taller_cols == cols, "grid {taller_rows}x{taller_cols} after growing from {rows}x{cols}");

    let bottom = px(viewport_h(cx));
    drag(cx, "terminal-resize", |from| point(from.x, bottom));
    assert_eq!(prefs(&ws, cx).terminal_height, BOTTOM_PANE_MIN_H);
    assert!(grid(cx).unwrap().0 < rows, "fewer rows in the smallest pane");
    drag(cx, "terminal-resize", |from| point(from.x, px(0.)));
    assert_eq!(prefs(&ws, cx).terminal_height, max_bottom_h(cx));

    // With the queue open too, both share the room under the browser.
    cx.dispatch_action(ToggleQueue);
    let vh = viewport_h(cx);
    let queue = ws.read_with(cx, |w, _| w.queue_height(vh));
    let terminal_top = bounds_of(cx, "terminal-resize").unwrap().top();
    assert_eq!(terminal_top, px(title_bar_h(vh) + MIN_BROWSER_H + BORDER), "the browser keeps its room above terminal and queue ({queue})");
    cx.dispatch_action(ToggleQueue);

    let tallest = max_bottom_h(cx);
    saved(&ws, cx, "terminal height saved", |p| p.terminal_height == tallest);
    double_click(cx, "terminal-resize");
    assert_eq!(prefs(&ws, cx).terminal_height, TERMINAL_H);
    assert_eq!(grid(cx), Some((rows, cols)), "the default height gives the first grid back");

    panel.update(cx, |p, cx| p.close_all_sessions(cx));
    cx.run_until_parked();
}

#[gpui_kit::test]
fn terminal_and_queue_fit_together_in_the_smallest_window(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let (ws, cx) = open(cx, &env);
    let panel = open_terminal(&ws, cx);
    cx.dispatch_action(ToggleQueue);
    cx.simulate_resize(size(px(760.), px(500.)));

    let footer = bounds_of(cx, "footer").expect("footer is drawn");
    let queue = bounds_of(cx, "queue").expect("queue is drawn");
    assert_eq!(footer.bottom(), px(500.), "the footer stays inside the window");
    assert!(queue.bottom() <= footer.top(), "queue ends at {:?}, footer starts at {:?}", queue.bottom(), footer.top());
    assert!(queue.size.height > px(0.), "the queue keeps some height");
    let terminal_top = bounds_of(cx, "terminal-resize").expect("terminal handle").top();
    assert_eq!(terminal_top, px(title_bar_h(500.) + MIN_BROWSER_H + BORDER), "the browser keeps its room");

    panel.update(cx, |p, cx| p.close_all_sessions(cx));
    cx.run_until_parked();
}

#[gpui_kit::test]
fn double_clicking_the_split_handle_over_a_folder_row_only_resets_the_split(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    std::fs::create_dir(env.work().join("sub")).unwrap();
    let (ws, cx) = open(cx, &env);
    cx.dispatch_action(ToggleSplit);
    settle(&ws, cx);
    drag(cx, "split-resize", |from| point(from.x + px(100.), from.y));
    let before = pane_states(&ws, cx);

    // The handle lies over the left edge of the second pane's rows.
    let handle = bounds_of(cx, "split-resize").expect("split handle");
    let row = bounds_of(cx, "list-row-sub").expect("folder row");
    click_at(cx, point(handle.center().x, row.center().y), &[1, 2]);
    settle(&ws, cx);

    assert_eq!(prefs(&ws, cx).split_ratio, 0.5);
    assert_eq!(pane_states(&ws, cx), before, "no pane entered or selected the folder");
}

#[gpui_kit::test]
fn a_click_on_the_sidebar_handle_does_not_select_the_row_under_it(cx: &mut TestAppContext) {
    let env = Env::new(&[]);
    std::fs::create_dir(env.work().join("sub")).unwrap();
    let (ws, cx) = open(cx, &env);
    let before = pane_states(&ws, cx);

    // Since TH-08 the surface gap keeps the handle's right half off the file list; a click there still selects nothing.
    let handle = bounds_of(cx, "sidebar-resize").expect("sidebar handle");
    let row = bounds_of(cx, "list-row-sub").expect("folder row");
    let position = point(handle.right() - px(1.), row.center().y);
    assert!(position.x < row.left(), "the click lands in the gap before the rows, not on them");
    click_at(cx, position, &[1]);
    settle(&ws, cx);

    assert_eq!(pane_states(&ws, cx), before, "the row is not selected");
}
