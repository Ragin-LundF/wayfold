//! RD-14: the floating selection bar of the active pane. It is the on-screen home of the file actions;
//! each button runs the same action as its menu item and shows the key that runs it in the list.
//! RD-24: minimized, it is a pill with the selection's summary and a button that brings the bar back.

use crate::app::actions::{BatchRename, CopyTo, MoveOrCopyTo, OpenItems, RenameItem, Share, ToggleActionsBar, TrashItems};
use crate::ui::browser::{icon, shown_name};
use crate::ui::chrome::{PaneCounts, tool_button};
use crate::ui::shortcuts::key_in;
use crate::ui::theme::{BASE_FONT_SIZE, Palette, palette};
use crate::ui::workspace::Workspace;
use gpui_kit::base::ElementExt as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::kbd::Kbd;
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use wayfold_core::fs::format_size;

/// The bottom padding the views add while the bar shows, so their last row scrolls above it: the bar
/// (icon, label and key under each other, 69 pt at the largest text size), its 8 pt gap to the footer,
/// and about 9 pt to spare.
const ROOM: f32 = 86.;
/// The same for the minimized bar: the pill (one line beside a small button, 32.5 pt at the largest text
/// size), its 8 pt gap and about 7.5 pt to spare.
const PILL_ROOM: f32 = 48.;

/// The bottom padding of a pane's file views, while its bar (or the pill) `shows`.
pub(crate) fn room(w: &Workspace, shows: bool) -> Pixels {
    match (shows, w.prefs.actions_bar_minimized) {
        (false, _) => px(0.),
        (true, false) => px(ROOM),
        (true, true) => px(PILL_ROOM),
    }
}

/// The bar (or the pill) over the bottom of pane `ix`'s body, or nothing when the pane is inactive or shows
/// no selection. It sits outside the list's key context, so Space and Return on a focused button press it.
pub(crate) fn render(
    w: &Workspace,
    ix: usize,
    counts: &PaneCounts,
    window: &Window,
    cx: &mut Context<Workspace>,
) -> Option<impl IntoElement + use<>> {
    // A bar that is gone leaves no anchor behind; the next frame's prepaint sets a fresh one.
    w.share_anchor.set(None);
    if ix != w.active_pane {
        return None;
    }
    let minimized = w.prefs.actions_bar_minimized;
    let shown = counts.selected.first().map(|_| if minimized { &w.selection_pill_focus } else { &w.selection_bar_focus });
    // A focused button went (⌘T, ⌘W, the items gone, the bar minimized or restored): the list is the next useful stop.
    let mut gone = [&w.selection_bar_focus, &w.selection_pill_focus].into_iter().filter(|h| Some(*h) != shown);
    if gone.any(|h| h.contains_focused(window, cx)) {
        cx.defer_in(window, |w, window, cx| w.focus_browser(window, cx));
    }
    let first = counts.selected.first()?;
    let n = counts.selected.len();
    let p = palette(cx);
    let what = if n == 1 { shown_name(w, first) } else { format!("{n} items") };
    let list = &w.pane_focus[ix];
    let toggle = |id: &'static str, ico: &'static str, label: &'static str| {
        let list = list.clone();
        tool_button(id, ico, label, &ToggleActionsBar, cx).on_click(move |_, window, cx| {
            window.focus(&list, cx);
            window.dispatch_action(Box::new(ToggleActionsBar), cx);
        })
    };
    let anchor = w.share_anchor.clone();
    // Prepainted before the bar, so a shown Share button takes over this anchor.
    let wrap = div().absolute().left_0().right_0().bottom(px(8.)).px_2().flex().justify_center();
    let wrap = wrap.on_prepaint(move |bounds, _, _| anchor.set(Some(bounds)));
    if minimized {
        let size = (counts.bytes > 0).then(|| format_size(counts.bytes));
        // The dot is only for the eye; a screen reader would speak it, so the label uses a comma.
        let (text, spoken) = match size {
            Some(size) => (format!("{what} · {size}"), format!("{what}, {size}")),
            None => (what.clone(), what),
        };
        let pill = h_flex()
            .id("selection-pill")
            .test_support()
            .role(Role::Toolbar)
            .aria_label("Actions for the selection")
            .track_focus(&w.selection_pill_focus)
            .on_any_mouse_down(|_, window, _| window.prevent_default())
            .occlude()
            .max_w_full()
            .pl_3()
            .pr_1()
            .py_0p5()
            .gap_1()
            .rounded_full()
            .bg(p.canvas)
            .border_1()
            .border_color(p.line)
            .shadow_lg()
            .child(
                div()
                    .id("pill-summary")
                    .test_support()
                    .role(Role::Label)
                    .aria_label(SharedString::from(spoken))
                    .min_w_0()
                    .truncate()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(text),
            )
            .child(toggle("sel-restore", "chevron-up", "Show actions bar"));
        return Some(wrap.child(pill).into_any_element());
    }
    // An icon over its label over its key (blank when unbound). A click hands the focus back to the list
    // first, so keys keep working and a dialog the action opens returns the focus there.
    let button = |id: &'static str, ico: &'static str, label: &'static str, a11y: String, action: Box<dyn Action>| {
        let key = key_in(action.as_ref(), list, window);
        let tip = key.as_ref().map_or_else(|| label.to_owned(), |key| format!("{label} {}", Kbd::format(key)));
        let list = list.clone();
        let button = Button::new(id).ghost().h_auto().min_w(px(54.)).px_2().py_1().accessibility_label(a11y).tooltip(tip).child(
            v_flex()
                .items_center()
                .gap_px()
                .text_size(rems(11. / BASE_FONT_SIZE))
                .whitespace_nowrap()
                .child(icon(ico).size(px(18.)))
                .child(label)
                .child(div().h(px(12.)).children(
                    key.map(|key| Kbd::new(key).bg(transparent_black()).p_0().text_size(rems(10. / BASE_FONT_SIZE)).text_color(p.muted)),
                )),
        );
        crate::ui::remote::off_if_refused(button, w, action.as_ref()).on_click(move |_, window, cx| {
            window.focus(&list, cx);
            window.dispatch_action(action.boxed_clone(), cx);
        })
    };
    // Q-455: a server has no Trash; there the button deletes.
    let (trash, trash_a11y) = if crate::ui::remote::is_remote(w.tab()) {
        ("Delete…", format!("Delete {what}…"))
    } else {
        ("Trash…", format!("Trash {what}"))
    };
    // In split view the strip between the panes owns Copy and Move (RD-16).
    let single = w.panes.len() == 1;
    let bar = h_flex()
        .id("selection-bar")
        .test_support()
        .role(Role::Toolbar)
        .aria_label("Actions for the selection")
        .track_focus(&w.selection_bar_focus)
        // Only its buttons take the focus: a click beside them leaves it where it is.
        .on_any_mouse_down(|_, window, _| window.prevent_default())
        .occlude()
        .max_w_full()
        .overflow_x_scroll()
        .p(px(5.))
        .gap_px()
        .rounded(px(14.))
        .bg(p.canvas)
        .border_1()
        .border_color(p.line)
        .shadow_lg()
        .child(summary(&what, counts.bytes, &p))
        .child(
            button("sel-open", "external-link", "Open", format!("Open {what}"), Box::new(OpenItems))
                .text_color(p.accent)
                .font_weight(FontWeight::SEMIBOLD),
        )
        .when(single, |bar| {
            bar.child(button("sel-copy-to", "copy", "Copy to…", format!("Copy {what} to…"), Box::new(CopyTo))).child(button(
                "sel-move-to",
                "folder-input",
                "Move to…",
                format!("Move {what} to…"),
                Box::new(MoveOrCopyTo),
            ))
        })
        .child(if n == 1 {
            button("sel-rename", "pencil", "Rename", format!("Rename {what}"), Box::new(RenameItem))
        } else {
            button("sel-rename", "pencil", "Rename all…", format!("Rename all {what}…"), Box::new(BatchRename))
        })
        .when(can_share(window), |bar| {
            let anchor = w.share_anchor.clone();
            // The part of the button the scrolling bar shows; a button scrolled out keeps the bar's anchor.
            let on_button = move |bounds: Bounds<Pixels>, window: &mut Window, _: &mut App| {
                let shown = bounds.intersect(&window.content_mask().bounds);
                if !shown.is_empty() {
                    anchor.set(Some(shown));
                }
            };
            bar.child(div().on_prepaint(on_button).child(button("sel-share", "share", "Share…", format!("Share {what}"), Box::new(Share))))
        })
        .child(button("sel-trash", "trash", trash, trash_a11y, Box::new(TrashItems)).text_color(p.danger))
        .child(h_flex().flex_none().self_stretch().ml(px(3.)).pl(px(3.)).border_l_1().border_color(p.line).child(toggle(
            "sel-minimize",
            "chevron-down",
            "Minimize actions bar",
        )));
    Some(wrap.child(bar).into_any_element())
}

/// The selection's name or count, with its total size (the footer's sum) under it.
fn summary(what: &str, bytes: u64, p: &Palette) -> impl IntoElement {
    let size = (bytes > 0).then(|| format_size(bytes));
    let label = SharedString::from(size.as_ref().map_or_else(|| what.to_owned(), |size| format!("{what}, {size}")));
    v_flex()
        .id("selection-summary")
        .test_support()
        .role(Role::Label)
        .aria_label(label)
        .flex_none()
        .max_w(px(150.))
        .pl_2()
        .pr(px(10.))
        .mr(px(3.))
        .border_r_1()
        .border_color(p.line)
        .whitespace_nowrap()
        .child(div().truncate().font_weight(FontWeight::SEMIBOLD).child(what.to_owned()))
        .children(size.map(|size| div().text_size(rems(11. / BASE_FONT_SIZE)).text_color(p.muted).child(size)))
}

/// RD-17: the share picker for the selection, beside the bar's Share button (above the bar when the
/// button is scrolled out, the window's centre when the bar was not drawn). Does nothing without a
/// selection or an AppKit window.
pub(crate) fn share(w: &Workspace, window: &mut Window, cx: &mut App) {
    let entries = w.selected_entries();
    if entries.is_empty() || !can_share(window) {
        return;
    }
    let anchor = w.share_anchor.get().unwrap_or_else(|| {
        let vp = window.viewport_size();
        Bounds::centered_at(point(vp.width / 2., vp.height / 2.), size(px(1.), px(1.)))
    });
    show_picker(entries, anchor, window, cx);
}

/// The view GPUI draws the window into: the share picker's anchor view.
#[cfg(not(test))]
fn ns_view(window: &Window) -> Option<std::ptr::NonNull<std::ffi::c_void>> {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    // The trait's method: `Window` has an inherent `window_handle` (GPUI's own handle) too.
    match HasWindowHandle::window_handle(window).ok()?.as_raw() {
        RawWindowHandle::AppKit(handle) => Some(handle.ns_view),
        _ => None,
    }
}

#[cfg(not(test))]
fn can_share(window: &Window) -> bool {
    ns_view(window).is_some()
}

#[cfg(not(test))]
fn show_picker(entries: Vec<wayfold_core::fs::Entry>, anchor: Bounds<Pixels>, window: &Window, cx: &mut App) {
    let rect = [anchor.origin.x, anchor.origin.y, anchor.size.width, anchor.size.height].map(|v| f64::from(f32::from(v)));
    let handle = Window::window_handle(window);
    // Shown from a task, as gpui-component shows native menus: AppKit may run its own event loop
    // while the picker opens, and GPUI must not be borrowed then.
    cx.spawn(async move |cx| {
        let view = cx.update(|cx| handle.update(cx, |_, window, _| ns_view(window)).ok().flatten());
        if let Some(view) = view {
            // SAFETY: the window's own view, read just now on the main thread; nothing ran since.
            unsafe { wayfold_core::platform::share::show(&entries, view, rect) };
        }
    })
    .detach();
}

#[cfg(test)]
use test_share::{can_share, show_picker};

/// Test seam: test windows have no AppKit view. Tests turn sharing on and read what would have been
/// shared, and where, instead of opening the picker.
#[cfg(test)]
pub(crate) mod test_share {
    use gpui_kit::{App, Bounds, Pixels, Window};
    use std::cell::{Cell, RefCell};
    use std::path::PathBuf;
    use wayfold_core::fs::Entry;

    thread_local! {
        static SUPPORTED: Cell<bool> = const { Cell::new(false) };
        static SHOWN: RefCell<Vec<(Vec<PathBuf>, Bounds<Pixels>)>> = const { RefCell::new(Vec::new()) };
    }

    pub(crate) fn set_supported(on: bool) {
        SUPPORTED.with(|s| s.set(on));
    }

    /// The pickers shown so far: the paths and the anchor.
    pub(crate) fn shown() -> Vec<(Vec<PathBuf>, Bounds<Pixels>)> {
        SHOWN.with(|s| s.borrow().clone())
    }

    pub(super) fn can_share(_: &Window) -> bool {
        SUPPORTED.with(Cell::get)
    }

    pub(super) fn show_picker(entries: Vec<Entry>, anchor: Bounds<Pixels>, _: &Window, _: &mut App) {
        let paths = entries.into_iter().map(|e| e.path).collect();
        SHOWN.with(|s| s.borrow_mut().push((paths, anchor)));
    }
}
