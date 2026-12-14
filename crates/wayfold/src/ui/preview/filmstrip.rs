//! TH-13: the preview's filmstrip of the image files in the current list. Hovering an item shows it in the preview as
//! a candidate without touching the selection, so Rename or Trash never act on it; a click or an arrow selects it.

use crate::ui::browser::file_visual::entry_visual;
use crate::ui::browser::icon;
use crate::ui::shell::theme::palette;
use crate::ui::shell::workspace::Workspace;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{Selectable as _, Sizable as _, h_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::path::{Path, PathBuf};
use wayfold_core::fs::{Entry, Kind};

/// A film item's picture, in points.
const ITEM: f32 = 40.;
/// An item's button around its picture (2 pt padding per side), and the gap between items.
const ITEM_BOX: f32 = ITEM + 4.;
const GAP: f32 = 6.;
/// Room of the two arrows.
const ARROWS_W: f32 = 2. * 28.;

/// The film item at `path` among the active tab's rows, if it still is one.
pub(crate) fn film_item(w: &Workspace, path: &Path) -> Option<Entry> {
    w.rows().into_iter().find(|e| e.path == path && is_film_item(e)).cloned()
}

fn is_film_item(e: &Entry) -> bool {
    matches!(e.kind, Kind::File) && wayfold_core::preview::is_image(&e.path)
}

/// The strip of the image files among the active tab's rows (`None` without any), centred on the selected one;
/// `width` is the room measured last frame (0 before the first).
pub(crate) fn render_filmstrip(w: &Workspace, selected: Option<&Entry>, width: f32, cx: &mut Context<Workspace>) -> Option<AnyElement> {
    let rows = w.rows();
    let items: Vec<&Entry> = rows.into_iter().filter(|e| is_film_item(e)).collect();
    if items.is_empty() {
        return None;
    }
    let p = palette(cx);
    let slots = if width > 0. { (((width - ARROWS_W + GAP) / (ITEM_BOX + GAP)) as usize).clamp(1, 9) } else { 4 };
    let at = selected.and_then(|s| items.iter().position(|e| e.path == s.path)).unwrap_or(0);
    let start = at.saturating_sub(slots / 2).min(items.len().saturating_sub(slots));
    let ws = cx.weak_entity();
    let film = items.iter().enumerate().skip(start).take(slots).map(|(ix, e)| {
        let name = SharedString::from(e.name.to_string_lossy().into_owned());
        let selector = format!("film-{name}");
        let (hover_path, click_path) = (e.path.clone(), e.path.clone());
        let ws = ws.clone();
        // Ids by position: two rows can share a name (a search over subfolders).
        Button::new(SharedString::from(format!("film-{ix}")))
            .debug_selector(move || selector.clone())
            .ghost()
            .p(px(2.))
            .selected(selected.is_some_and(|s| s.path == e.path))
            // No tooltip: it takes the button's hover, and the stage shows the hovered name anyway.
            .accessibility_label(name)
            .child(entry_visual(e, ITEM, w.thumbnail(e, cx), &p))
            .on_hover(move |hovered, _, cx| {
                let hovered = *hovered;
                ws.update(cx, |w, cx| {
                    if hovered {
                        w.preview.candidate = Some(hover_path.clone());
                    } else if w.preview.candidate.as_ref() == Some(&hover_path) {
                        w.preview.candidate = None;
                    }
                    cx.notify();
                })
                .ok();
            })
            .on_click(cx.listener(move |w, _, _, cx| w.commit_film_item(click_path.clone(), cx)))
    });
    let film: Vec<_> = film.collect();
    let arrows = items.len() > 1;
    let strip = h_flex()
        .justify_center()
        .gap(px(GAP))
        .when(arrows, |d| d.child(arrow("film-previous", "chevron-left", "Previous image", false, cx)))
        .children(film)
        .when(arrows, |d| d.child(arrow("film-next", "chevron-right", "Next image", true, cx)));
    Some(strip.into_any_element())
}

fn arrow(id: &'static str, glyph: &'static str, label: &'static str, forward: bool, cx: &mut Context<Workspace>) -> Button {
    Button::new(id)
        .ghost()
        .small()
        .icon(icon(glyph))
        .accessibility_label(label)
        .tooltip(label)
        .on_click(cx.listener(move |w, _, _, cx| w.step_film(forward, cx)))
}

impl Workspace {
    /// Selects a film item and scrolls its row into view (which ends the candidate).
    fn commit_film_item(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        self.move_cursor_with(cx, |t, _| t.select_only(&path));
    }

    /// Selects the image after (or before) the cursor's row, wrapping around the list.
    fn step_film(&mut self, forward: bool, cx: &mut Context<Self>) {
        let target = {
            let rows = self.rows();
            let t = self.tab();
            let cursor = t.cursor.as_ref().and_then(|c| rows.iter().position(|e| &e.path == c));
            let mut images = rows.iter().enumerate().filter(|(_, e)| is_film_item(e));
            let pick = if forward {
                images.clone().find(|(ix, _)| cursor.is_none_or(|c| *ix > c)).or_else(|| images.next())
            } else {
                images.clone().rfind(|(ix, _)| cursor.is_none_or(|c| *ix < c)).or_else(|| images.next_back())
            };
            pick.map(|(_, e)| e.path.clone())
        };
        if let Some(path) = target {
            self.commit_film_item(path, cx);
        }
    }
}
