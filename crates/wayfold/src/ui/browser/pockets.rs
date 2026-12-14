//! TH-24: Stack's folder pockets. In Stack's grouped list the top-level folders show as cards (pocket illustration,
//! name, "n items", up to two thumbnails of the folder's first images) in wrapping lines. They select, open, take
//! drops and open the context menu like rows. Counts follow D10: one directory read per pocket in view, on the pool,
//! local volumes only (no recursion), cached per folder and mtime. Cloud placeholders and folder links are never read.
//! A card has no expand: ←/→ step between pockets.

use crate::app::state::{Tab, TreeRow, natural_cmp};
use crate::ui::browser::clipboard::ClipMode;
use crate::ui::browser::file_groups::IconLine;
use crate::ui::browser::thumbnails::is_cloud_placeholder;
use crate::ui::browser::{
    DraggedEntries, RowShape, a11y_label, bar_gutter, click_entry, clip_mark, drag_source, drop_target, entry_context_menu, icon,
    ring_path, row_look, select_for_context, shown_name, surface_width, tag_dots,
};
use crate::ui::shell::keyboard_menu::{is_anchor, record_row};
use crate::ui::shell::theme::{Palette, palette};
use crate::ui::shell::workspace::{CancelGuard, Workspace};
use gpui_kit::base::ElementExt as _;
use gpui_kit::base::TestTextExt as _;
use gpui_kit::component::{Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::cell::OnceCell;
use std::collections::{HashMap, HashSet, hash_map};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;
use wayfold_core::fs::{self as wfs, Entry, Kind};
use wayfold_core::pool::{self, CancelToken};
use wayfold_core::preview::is_image;

/// The prototype's card: at least 148 pt wide at the Standard row height (46 pt), at most 240 pt, 8 pt apart.
const POCKET_MIN_W: f32 = 148.;
const POCKET_MAX_W: f32 = 240.;
const POCKET_GAP: f32 = 8.;
const STANDARD_ROW_H: f32 = 46.;
/// A huge folder is read only this far; past it its card says "10000+ items".
const COUNT_CAP: usize = 10_000;
/// Read pockets kept; past this the cache starts over (a pocket is one directory read).
const MAX_POCKETS: usize = 2_000;

type PocketKey = (PathBuf, Option<SystemTime>);

/// What a pocket shows of its folder.
pub(crate) struct Pocket {
    count: usize,
    /// The folder's first images by name that are on this Mac, at most two.
    images: Vec<Entry>,
}

#[derive(Default)]
pub struct Pockets {
    /// `None`: the folder could not be read or is a cloud placeholder; it shows no count.
    cache: HashMap<PocketKey, Option<Arc<Pocket>>>,
    pending: HashMap<PocketKey, Task<()>>,
    /// Folders cards asked for since the main window's last frame started.
    wanted: HashSet<PocketKey>,
    /// Every folder a read was started for, in order.
    #[cfg(test)]
    pub(crate) requested: Vec<PathBuf>,
}

impl Pockets {
    /// A frame of the main window starts: drops the reads no card asked for in the frame before (scrolled away).
    pub(crate) fn start_frame(&mut self) {
        let wanted = std::mem::take(&mut self.wanted);
        self.pending.retain(|key, _| wanted.contains(key));
    }
}

impl Workspace {
    /// The pocket of folder `e` once its read is done; starts the read (once) otherwise. Only on a local disk (D10):
    /// never through a link (it may point onto a share or into the cloud), nor while a tab around `e` is not yet
    /// resolved onto a local disk (a local link onto a share, T20).
    pub(crate) fn pocket(&self, e: &Entry, cx: &mut Context<Self>) -> Option<Arc<Pocket>> {
        if matches!(e.kind, Kind::Symlink { .. }) || !self.may_watch(&e.path) {
            return None;
        }
        let key = (e.path.clone(), e.modified);
        let mut pockets = self.pockets.borrow_mut();
        pockets.wanted.insert(key.clone());
        if let Some(pocket) = pockets.cache.get(&key) {
            return pocket.clone();
        }
        if let hash_map::Entry::Vacant(slot) = pockets.pending.entry(key) {
            let task = start_read(slot.key().clone(), cx);
            slot.insert(task);
            #[cfg(test)]
            pockets.requested.push(e.path.clone());
        }
        None
    }

    fn finish_pocket(&self, key: PocketKey, pocket: Option<Pocket>, cx: &mut Context<Self>) {
        let mut pockets = self.pockets.borrow_mut();
        // The task finishing is this one: detach, so dropping it here does not cancel it.
        if let Some(task) = pockets.pending.remove(&key) {
            task.detach();
        }
        if pockets.cache.len() >= MAX_POCKETS {
            pockets.cache.clear();
        }
        pockets.cache.insert(key, pocket.map(Arc::new));
        cx.notify();
    }
}

fn start_read(key: PocketKey, cx: &mut Context<Workspace>) -> Task<()> {
    let dir = key.0.clone();
    let guard = CancelGuard(CancelToken::new());
    let cancel = guard.0.clone();
    let read = pool::local().run(move || (!cancel.is_cancelled()).then(|| read_pocket(&dir)));
    cx.spawn(async move |this, cx| {
        let _guard = guard;
        let Some(Some(pocket)) = read.await else { return };
        this.update(cx, |w, cx| w.finish_pocket(key, pocket, cx)).ok();
    })
}

/// One read of `dir`, never of its children's contents. A folder still in the cloud is not read: listing it would
/// download it.
// shortcut: dot-names never count (Finder-like), whatever the tab's hidden-files filter says; pass the filter in if
// users ask for matching counts.
fn read_pocket(dir: &Path) -> Option<Pocket> {
    if is_cloud_placeholder(dir) {
        return None;
    }
    let (mut count, mut images) = (0, vec![]);
    for name in std::fs::read_dir(dir).ok()?.flatten().map(|d| d.file_name()) {
        if name.as_encoded_bytes().starts_with(b".") {
            continue;
        }
        count += 1;
        let path = dir.join(name);
        if is_image(&path) {
            images.push(path);
        }
        if count > COUNT_CAP {
            break;
        }
    }
    images.sort_unstable_by(|a, b| natural_cmp(&a.to_string_lossy(), &b.to_string_lossy()));
    let images = images.into_iter().filter(|p| !is_cloud_placeholder(p)).take(2).map(|p| wfs::stat_entry(&p)).collect();
    Some(Pocket { count, images })
}

fn count_label(count: usize) -> String {
    match count {
        1 => "1 item".into(),
        n if n > COUNT_CAP => format!("{COUNT_CAP}+ items"),
        n => format!("{n} items"),
    }
}

impl Workspace {
    /// ←/→ on a pocket: the pocket before or after it, or itself at either end. `None` when the cursor is no pocket.
    pub(crate) fn pocket_step(&self, right: bool) -> Option<PathBuf> {
        let tab = self.tab();
        if !self.shows_pockets(tab) {
            return None;
        }
        let cursor = tab.cursor.as_ref()?;
        let (rows, _) = self.display_for(tab);
        let pockets: Vec<&PathBuf> = rows.iter().filter(|r| is_pocket(r)).map(|r| &r.entry.path).collect();
        let at = pockets.iter().position(|p| *p == cursor)?;
        let to = if right { (at + 1).min(pockets.len() - 1) } else { at.saturating_sub(1) };
        Some(pockets[to].clone())
    }

    /// Page Up/Down with pockets: the entries on the `fit` lines after (or before) the cursor's line, so a page
    /// moves by what the list shows. `None` without pockets or a cursor.
    pub(crate) fn pocket_page(&self, fit: usize, down: bool) -> Option<usize> {
        let tab = self.tab();
        if !self.shows_pockets(tab) {
            return None;
        }
        let cursor = tab.cursor.as_ref()?;
        let (rows, items) = self.display_for(tab);
        let ix = rows.iter().position(|r| &r.entry.path == cursor)?;
        let lines = self.tile_lines(tab, &rows, &items)?;
        let line = lines.iter().position(|l| line_entries(l).contains(&ix))?;
        let paged = if down { &lines[line + 1..(line + 1 + fit).min(lines.len())] } else { &lines[line.saturating_sub(fit)..line] };
        Some(paged.iter().map(|l| line_entries(l).len()).sum())
    }
}

/// A top-level folder of the grouped list: it shows as a pocket.
pub(crate) fn is_pocket(row: &TreeRow) -> bool {
    row.depth == 0 && row.entry.is_dir()
}

fn line_entries(line: &IconLine) -> std::ops::Range<usize> {
    match line {
        IconLine::Tiles(r) => r.clone(),
        IconLine::Row(i) => *i..i + 1,
        IconLine::Group(..) => 0..0,
    }
}

/// Pockets per line and the width of each for a list `width` pt wide: a third of the line (TH-17 N13), within
/// the card's minimum (growing with the row) and 240 pt, never wider than the line; as many as fit.
fn pocket_layout(width: f32, row_h: f32) -> (usize, f32) {
    let min_w = POCKET_MIN_W * row_h / STANDARD_ROW_H;
    let card = ((width - 2. * POCKET_GAP) / 3.).min(POCKET_MAX_W).max(min_w).min(width);
    // The margin keeps three thirds at three where f32 rounding lands just under.
    let per_line = (((width + POCKET_GAP) / (card + POCKET_GAP) + 1e-3) as usize).max(1);
    (per_line, card)
}

/// The room of pane `ix`'s list for pockets: the surface without the line's padding and the scroll bar gutter.
fn pocket_room(w: &Workspace, ix: usize, window: &Window, cx: &App) -> f32 {
    surface_width(w, ix, window) - 2. * LINE_PAD - bar_gutter(cx).to_f64() as f32
}

const LINE_PAD: f32 = 8.;

/// Pockets per line in pane `ix` now; the list keeps it for keys and scrolling.
pub(crate) fn pockets_per_line(w: &Workspace, ix: usize, row_h: f32, window: &Window, cx: &App) -> usize {
    pocket_layout(pocket_room(w, ix, window, cx), row_h).0
}

/// One line of pockets, as tall as a list row; `selection_drag` as in `drag_source`. The list passes `anchor_path` once
/// per frame, as it costs a rows pass.
// shortcut: a pocket line is one row tall (uniform_list), smaller than the prototype's 76 pt card; taller cards need a
// variable-height list for Stack (TH-Q175).
#[allow(clippy::too_many_arguments)]
pub(crate) fn pocket_line(
    w: &Workspace,
    ix: usize,
    tab: &Tab,
    rows: &[TreeRow],
    row_h: f32,
    selection_drag: &OnceCell<DraggedEntries>,
    anchor: &Option<PathBuf>,
    window: &Window,
    cx: &mut Context<Workspace>,
) -> AnyElement {
    let p = palette(cx);
    let card = (pocket_layout(pocket_room(w, ix, window, cx), row_h).1, row_h - 6.);
    let ring = ring_path(w, ix, window);
    h_flex()
        .h(px(row_h))
        .pl(px(LINE_PAD))
        .pr(px(LINE_PAD) + bar_gutter(cx))
        .gap(px(POCKET_GAP))
        .items_center()
        .children(rows.iter().map(|row| {
            let path = &row.entry.path;
            let look = (tab.selection.contains(path), ring.as_ref() == Some(path), is_anchor(anchor, path));
            pocket_card(w, ix, look, row.entry, card, selection_drag, &p, cx)
        }))
        .into_any_element()
}

/// A pocket card of `(width, height)` pt; `look` is (selected, focus ring, keyboard menu anchor).
#[allow(clippy::too_many_arguments)]
fn pocket_card(
    w: &Workspace,
    ix: usize,
    (sel, ring, anchor): (bool, bool, bool),
    e: &Entry,
    (width, height): (f32, f32),
    selection_drag: &OnceCell<DraggedEntries>,
    p: &Palette,
    cx: &mut Context<Workspace>,
) -> AnyElement {
    let pocket = w.pocket(e, cx);
    let pictures: Vec<Arc<RenderImage>> = pocket.iter().flat_map(|k| &k.images).filter_map(|i| w.thumbnail(i, cx)).collect();
    let count = pocket.map(|k| count_label(k.count));
    let label = a11y_label(w, e, w.git_status.badge(&e.path), false, false);
    let label: SharedString = count.as_ref().map_or(label.clone(), |c| format!("{label}, {c}").into());
    let (path, path2) = (e.path.clone(), e.path.clone());
    let scale = height / 70.;
    let card = h_flex()
        .id(SharedString::from(e.path.to_string_lossy().into_owned()))
        .debug_selector(|| format!("pocket-{}", e.name.to_string_lossy()))
        .role(Role::Row)
        .aria_label(label)
        .aria_selected(sel)
        .w(px(width))
        .h(px(height))
        .px(px(11. * scale))
        .gap(px(11. * scale))
        .rounded_md()
        .border_1()
        .border_color(p.line)
        .text_sm()
        .overflow_hidden()
        .when(w.clip_mode_for(&e.path) == Some(ClipMode::Cut), |d| d.opacity(0.5));
    let card = row_look(card, sel, RowShape::Tile, ring, &e.tags, p)
        .when(!sel && e.tags.is_empty(), |d| d.bg(p.panel))
        .child(pocket_visual(&pictures, scale, p))
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .child(div().truncate().when(sel, |d| d.font_weight(FontWeight::SEMIBOLD)).child(shown_name(w, e)))
                .children(count.map(|c| div().text_xs().text_color(p.muted).child(c.clone()).test_text(c))),
        )
        .child(h_flex().flex_none().gap_1().child(tag_dots(e, p)).children(clip_mark(w, e, p)))
        .when(anchor, |d| d.on_prepaint(record_row(w, ix, &e.path)))
        .on_click(cx.listener(move |w, ev, window, cx| click_entry(w, ix, &path, ev, window, cx)))
        .on_mouse_down(MouseButton::Right, cx.listener(move |w, _, window, cx| select_for_context(w, ix, &path2, window, cx)));
    let card = drop_target(drag_source(card, w, ix, e, selection_drag), e, ix, cx);
    entry_context_menu(card, cx.entity().downgrade()).into_any_element()
}

/// The pocket (`.pocket` in the prototype): an accent folder back with its tab, the pictures peeking out, the light
/// front lip with a folder glyph. GPUI cannot rotate, so the pictures are offset only.
fn pocket_visual(pictures: &[Arc<RenderImage>], scale: f32, p: &Palette) -> Div {
    let s = |v: f32| px(v * scale);
    let back = Hsla { l: p.accent.l * 0.8, ..p.accent };
    let front = Hsla { l: p.accent.l + (1. - p.accent.l) * 0.45, ..p.accent };
    div()
        .relative()
        .flex_none()
        .w(s(45.))
        .h(s(34.))
        .mt(s(10.))
        .child(div().absolute().top(s(-4.)).left_0().w(s(22.)).h(s(10.)).rounded(s(4.)).bg(back))
        .child(div().absolute().inset_0().rounded(s(4.)).bg(back))
        .children(pictures.iter().zip([4., 14.]).map(|(picture, left)| {
            img(picture.clone())
                .absolute()
                .top(s(-9.))
                .left(s(left))
                .w(s(26.))
                .h(s(30.))
                .object_fit(ObjectFit::Cover)
                .border_1()
                .border_color(gpui_kit::white())
                .rounded(px(2.))
        }))
        .child(
            div()
                .absolute()
                .top(s(5.))
                .bottom_0()
                .left_0()
                .right_0()
                .rounded(s(4.))
                .bg(front)
                .border_1()
                .border_color(gpui_kit::white().opacity(0.23))
                .flex()
                .items_center()
                .justify_center()
                .child(icon("folder").with_size(s(15.)).text_color(gpui_kit::white().opacity(0.7))),
        )
}

#[cfg(test)]
mod tests {
    use super::{COUNT_CAP, POCKET_GAP, Pockets, count_label, pocket_layout, read_pocket};
    use gpui_kit::Task;
    use std::fs;
    use std::path::PathBuf;

    #[test]
    fn a_read_no_card_asked_for_in_the_last_frame_is_dropped() {
        let key = |name: &str| (PathBuf::from(name), None);
        let mut pockets = Pockets::default();
        for name in ["shown", "scrolled-away"] {
            pockets.pending.insert(key(name), Task::ready(()));
        }
        pockets.wanted.insert(key("shown"));

        pockets.start_frame();
        assert_eq!(pockets.pending.keys().cloned().collect::<Vec<_>>(), [key("shown")]);
        pockets.start_frame();
        assert!(pockets.pending.is_empty(), "no card asked again");
    }

    #[test]
    fn a_pocket_counts_the_direct_children_and_takes_the_first_two_images_by_name() {
        let dir = tempfile::tempdir().unwrap();
        for name in ["c.jpg", "a.png", "notes.txt", "b.heic", ".hidden.jpg"] {
            fs::write(dir.path().join(name), b"x").unwrap();
        }
        fs::write(dir.path().join("A10.jpg"), b"x").unwrap();
        fs::write(dir.path().join("a9.jpg"), b"x").unwrap();
        fs::create_dir_all(dir.path().join("sub/deeper")).unwrap();
        fs::write(dir.path().join("sub/deeper/inside.jpg"), b"x").unwrap();

        let pocket = read_pocket(dir.path()).unwrap();
        assert_eq!(pocket.count, 7, "six files and one folder; dot-names and nested items do not count");
        let names: Vec<String> = pocket.images.iter().map(|e| e.display_name()).collect();
        assert_eq!(names, ["a.png", "a9.jpg"], "the list's name order: natural and case-insensitive");
    }

    #[test]
    fn an_unreadable_folder_has_no_pocket() {
        assert!(read_pocket(std::path::Path::new("/no/such/folder")).is_none());
    }

    #[test]
    fn counts_read_as_items_and_stop_at_the_cap() {
        assert_eq!([count_label(0), count_label(1), count_label(7)], ["0 items", "1 item", "7 items"]);
        assert_eq!(count_label(COUNT_CAP), "10000 items", "exactly the cap was all there was");
        assert_eq!(count_label(COUNT_CAP + 1), "10000+ items");
    }

    #[test]
    fn pockets_take_a_third_of_the_line_up_to_240_pt_and_one_always_fits() {
        assert_eq!(pocket_layout(616., 46.), (3, 200.), "three fill the line: two gaps taken off");
        for width in [600., 601., 650., 700.] {
            let (per_line, card) = pocket_layout(width, 46.);
            assert_eq!(per_line, 3, "{width}: three thirds stay three despite rounding");
            assert!((3. * card + 2. * POCKET_GAP - width).abs() < 0.01, "{width}: the line is filled");
        }
        assert_eq!(pocket_layout(1000., 46.), (4, 240.), "capped at 240 pt, so more fit");
        assert_eq!(pocket_layout(310., 46.), (2, 148.), "never under the minimum");
        assert_eq!(pocket_layout(100., 46.), (1, 100.));
        let (per_line, _) = pocket_layout(310., 92.);
        assert_eq!(per_line, 1, "larger rows make wider pockets");
    }
}
