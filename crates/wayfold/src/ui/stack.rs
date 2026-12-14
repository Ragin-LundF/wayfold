//! TH-22 (R17): Stack mode's inspector shows the app-wide shelf: the last added items as overlapping prints, their
//! count, Add selection and the source list. Same [`ShelfStore`] and undo as the sidebar shelf, which stays in every
//! mode (TH-Q13), so both always show the same items.

pub mod sheet;
pub mod shelf;

use crate::app::actions::AddToShelf;
use crate::app::state::display_name;
use crate::ui::browser::file_visual::entry_visual;
use crate::ui::browser::icon;
use crate::ui::fileops::folder_label;
use crate::ui::shell::dialog_chrome::primary_button;
use crate::ui::shell::shortcuts::key_for;
use crate::ui::shell::theme::{Palette, palette};
use crate::ui::shell::workspace::Workspace;
use crate::ui::stack::shelf::{ShelfStore, label_shelf_item, remove_button, shelf_area};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::kbd::Kbd;
use gpui_kit::component::{Disableable as _, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::path::PathBuf;
use wayfold_core::fs::Entry;

/// Side of a print's picture, in pt.
const PRINT: f32 = 112.;
/// How many prints the pile shows, the last added on top.
const PRINTS: usize = 3;
/// A source row's thumbnail: the file row's visual at 28 pt, corners 5 pt (TH-17 N12).
const ROW_VISUAL: f32 = 28.;
/// White border of a print.
const PRINT_EDGE: f32 = 6.;
/// Offsets (x, y) of the prints under the top one, nearest first: they peek out left and right.
const UNDER: [(f32, f32); 2] = [(-34., 10.), (34., 16.)];
/// Spacing and size of the paper's dot pattern (design guide: opaque paper with a subtle dot pattern).
const DOT_STEP: f32 = 7.;
const DOT: f32 = 1.3;

/// The body under the inspector's head in Stack mode.
pub(crate) fn render_stack(w: &Workspace, window: &mut Window, cx: &mut Context<Workspace>) -> impl IntoElement {
    let p = palette(cx);
    let focus = window.use_keyed_state("stack-focus", cx, |_, cx| cx.focus_handle()).read(cx).clone();
    let store = cx.global::<ShelfStore>();
    let count = store.shelf.paths().len();
    let items: Vec<_> =
        store.shelf.paths().iter().map(|path| (path.clone(), store.missing.contains(path), store.folders.contains(path))).collect();
    let statted = store.prints.clone();
    let rows: Vec<AnyElement> = items
        .into_iter()
        .map(|(path, missing, folder)| {
            let entry = statted.iter().find(|e| e.path == path).filter(|_| !missing);
            let visual = row_visual(w, entry, folder, &p, cx);
            source_row(path, missing, visual, &p, cx)
        })
        .collect();
    let prints = &statted[statted.len().saturating_sub(PRINTS)..];
    let (heading, hint) = match count {
        0 => ("Collect across folders".to_string(), "Drag files here or add the selection. Originals stay in place."),
        1 => ("1 file in stack".to_string(), "Open a destination, then copy here."),
        n => (format!("{n} files in stack"), "Open a destination, then copy here."),
    };
    let body = v_flex()
        .size_full()
        .p_4()
        .gap_2()
        .child(prints_pile(w, prints, &p, cx))
        .child(
            div()
                .id("stack-count")
                .test_support()
                .role(Role::Heading)
                .aria_label(SharedString::from(heading.clone()))
                .text_lg()
                .font_weight(FontWeight::SEMIBOLD)
                .child(heading),
        )
        .child(div().text_sm().text_color(p.muted).child(hint))
        .child(add_selection_button(w, cx))
        .child(
            v_flex().id("stack-sources").flex_1().min_h_0().overflow_y_scroll().role(Role::List).aria_label("Stack items").children(rows),
        )
        .when(count > 0, |d| d.child(transfer_button(w, cx)));
    shelf_area(div().id("stack").debug_selector(|| "stack".into()).size_full(), focus, p.hover).child(body)
}

/// TH-23: opens the review sheet for copying or moving the stack into the active folder.
fn transfer_button(w: &Workspace, cx: &mut Context<Workspace>) -> impl IntoElement {
    primary_button("stack-transfer")
        .w_full()
        .icon(icon("copy"))
        .label(format!("Copy to {}…", folder_label(&w.tab().location)))
        .tooltip("Review what goes into this folder, then copy or move it")
        .on_click(cx.listener(|w, _, _, cx| w.open_stack_sheet(cx)))
}

/// Up to three prints, the last added on top; a layers glyph while the shelf is empty.
fn prints_pile(w: &Workspace, prints: &[Entry], p: &Palette, cx: &mut Context<Workspace>) -> impl IntoElement {
    let card = PRINT + 2. * PRINT_EDGE;
    let pile = div().relative().size(px(card));
    let pile = if prints.is_empty() {
        pile.flex().items_center().justify_center().child(icon("layers").with_size(px(48.)).text_color(p.muted))
    } else {
        let top = prints.len() - 1;
        pile.children(prints.iter().enumerate().map(|(i, e)| {
            let (x, y) = if i == top { (0., 0.) } else { UNDER[top - i - 1] };
            let name = e.display_name();
            div()
                .absolute()
                .left(px(x))
                .top(px(y))
                .p(px(PRINT_EDGE))
                .rounded(px(6.))
                .bg(gpui_kit::white())
                .shadow_md()
                .debug_selector(move || format!("stack-print-{name}"))
                .child(entry_visual(e, PRINT, w.thumbnail(e, cx), p))
        }))
    };
    // The dots only behind the pile: painted per quad, a whole inspector of them costs thousands per frame.
    h_flex().relative().flex_none().h(px(card + 28.)).justify_center().items_start().child(dot_pattern(p.line)).child(pile)
}

fn add_selection_button(w: &Workspace, cx: &mut Context<Workspace>) -> impl IntoElement {
    let key = key_for(&AddToShelf, cx);
    let nothing_selected = w.tab().selection.is_empty();
    Button::new("stack-add")
        .outline()
        .w_full()
        .disabled(nothing_selected)
        .tooltip(if nothing_selected {
            "Select files first"
        } else {
            "Put the selected items on the shelf (the files stay where they are)"
        })
        .child(
            h_flex()
                .w_full()
                .gap_2()
                .child(icon("plus").small())
                .child(div().flex_1().font_weight(FontWeight::MEDIUM).child("Add selection"))
                .children(key.map(Kbd::new)),
        )
        // Called directly: from the floating panel the action would reach the panel's root. No remote refusal needed,
        // Stack is never drawn in a remote tab. In the main window the list keeps the keys, as after Copy here.
        .on_click(cx.listener(|w, _, window, cx| {
            w.add_selection_to_shelf(cx);
            if !w.is_preview_panel(window) {
                w.focus_browser(window, cx);
            }
        }))
}

/// A source row's picture: the item's thumbnail or file visual, as in the list; a plain icon for an item without a
/// fresh stat (missing, or older than the last statted ones).
fn row_visual(w: &Workspace, entry: Option<&Entry>, folder: bool, p: &Palette, cx: &mut Context<Workspace>) -> AnyElement {
    let Some(e) = entry else {
        return div()
            .flex_none()
            .size(px(ROW_VISUAL))
            .flex()
            .items_center()
            .justify_center()
            .child(icon(if folder { "folder" } else { "file" }).text_color(p.muted))
            .into_any_element();
    };
    div()
        .flex_none()
        .rounded(px(5.))
        .overflow_hidden()
        .debug_selector({
            let name = e.display_name();
            move || format!("stack-row-visual-{name}")
        })
        .child(entry_visual(e, ROW_VISUAL, w.thumbnail(e, cx), p))
        .into_any_element()
}

/// One shelf item: name and folder in a button that shows it in the active pane (click or Return), then the x that
/// takes it off the shelf.
fn source_row(path: PathBuf, missing: bool, visual: AnyElement, p: &Palette, cx: &mut Context<Workspace>) -> AnyElement {
    let name = display_name(&path);
    let place = path.parent().map(display_name).unwrap_or_default();
    let id = format!("stack-item-{}", path.display());
    let rm_id = format!("stack-rm-{}", path.display());
    let shown = path.clone();
    let source = Button::new(SharedString::from(id.clone()))
        .ghost()
        .flex_1()
        .min_w_0()
        .h_auto()
        .py_1()
        .justify_start()
        .debug_selector(move || id.clone())
        .accessibility_label(label_shelf_item(&name, missing))
        .child(
            h_flex().w_full().gap_2().child(visual).child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .items_start()
                    .when(missing, |d| d.opacity(0.5))
                    .child(div().w_full().truncate().font_weight(FontWeight::MEDIUM).child(name.clone()))
                    .child(div().w_full().truncate().text_xs().text_color(p.muted).child(if missing {
                        format!("Missing · {place}")
                    } else {
                        place
                    })),
            ),
        )
        .on_click(cx.listener(move |w, _, window, cx| w.reveal_shelf_item(shown.clone(), window, cx)));
    h_flex()
        .id(SharedString::from(format!("stack-row-{}", path.display())))
        .role(Role::ListItem)
        .flex_none()
        .py_1()
        .gap_1()
        .border_b_1()
        .border_color(p.line)
        .child(source)
        .child(remove_button(rm_id, path, &name))
        .into_any_element()
}

impl Workspace {
    /// Shows a shelf item in the active pane, selected in its folder.
    fn reveal_shelf_item(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        // A folder is selected in its parent like a file, not opened: the stack lists where its items come from.
        if !self.select_in_parent(&path, cx) {
            self.notify_status(format!("Not found: {}", path.display()), cx);
            return;
        }
        if !self.is_preview_panel(window) {
            self.focus_browser(window, cx);
        }
    }
}

/// The paper's dot grid, painted behind the content.
fn dot_pattern(color: Hsla) -> impl IntoElement {
    canvas(
        |_, _, _| {},
        move |bounds, _, window, _| {
            let (step, dot) = (px(DOT_STEP), px(DOT));
            let mut y = bounds.top() + step / 2.;
            while y < bounds.bottom() {
                let mut x = bounds.left() + step / 2.;
                while x < bounds.right() {
                    window.paint_quad(fill(Bounds::new(point(x, y), size(dot, dot)), color).corner_radii(dot / 2.));
                    x += step;
                }
                y += step;
            }
        },
    )
    .absolute()
    .size_full()
}
