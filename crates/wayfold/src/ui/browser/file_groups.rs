//! TH-10: Folders / Files group headings in the list and icon views. A collapsed group's rows are not
//! shown rows, so keys, clicks, select-all and file commands never reach them, and they leave the selection.

use crate::app::settings_model::{Mode, Settings};
use crate::app::state::{FileGroup, Tab, TreeRow, ViewMode};
use crate::ui::browser::{DisplayItem, Headings, display_items, icon};
use crate::ui::shell::theme::Palette;
use crate::ui::shell::workspace::Workspace;
use gpui_kit::component::{Sizable as _, h_flex};
use gpui_kit::*;
use std::ops::Range;
use std::path::{Path, PathBuf};

/// A tab's rows split by the groups.
pub(crate) struct GroupedRows<'a> {
    pub(crate) shown: Vec<TreeRow<'a>>,
    /// Rows of collapsed groups, expanded folders' children included.
    hidden: Vec<TreeRow<'a>>,
    /// Top-level folders and files (indexed by `FileGroup`), collapsed ones included; `None` without groups.
    pub(crate) counts: Option<[usize; 2]>,
}

#[cfg(test)]
thread_local! {
    /// How often this thread collected a tab's grouped rows (T-544: a perf test counts them per frame).
    pub(crate) static ROWS_PASSES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// One line of the icon view, or of Stack's list with folder pockets (TH-24): a group heading, up to one line of
/// tiles or pockets (row indices), or a plain list row (pocket lines only).
pub(crate) enum IconLine {
    Group(FileGroup, usize),
    Tiles(Range<usize>),
    Row(usize),
}

impl IconLine {
    /// Whether this line shows row `ix`.
    pub(crate) fn shows(&self, ix: usize) -> bool {
        match self {
            Self::Tiles(r) => r.contains(&ix),
            Self::Row(i) => *i == ix,
            Self::Group(..) => false,
        }
    }
}

impl Workspace {
    /// Groups need Folders First (they follow its order) and give way to Group by Kind; columns and
    /// search results have none.
    pub(crate) fn shows_folder_groups(&self, tab: &Tab) -> bool {
        self.group_folders
            && self.prefs.folders_first
            && !tab.sort.group_kind
            && tab.view != ViewMode::Columns
            && !self.search.active_for(tab.id)
    }

    /// Shown rows of a tab: the listed rows without those of collapsed groups.
    pub fn tree_rows_for<'a>(&'a self, tab: &Tab) -> Vec<TreeRow<'a>> {
        self.grouped_rows(tab).shown
    }

    pub(crate) fn grouped_rows<'a>(&'a self, tab: &Tab) -> GroupedRows<'a> {
        #[cfg(test)]
        ROWS_PASSES.with(|n| n.set(n.get() + 1));
        let listed = self.listed_rows_for(tab);
        if !self.shows_folder_groups(tab) {
            return GroupedRows { shown: listed, hidden: vec![], counts: None };
        }
        if !tab.collapsed_groups.contains(&true) {
            let folders = listed.iter().filter(|r| r.depth == 0 && r.entry.is_dir()).count();
            let files = listed.iter().filter(|r| r.depth == 0).count() - folders;
            return GroupedRows { shown: listed, hidden: vec![], counts: Some([folders, files]) };
        }
        let mut counts = [0; 2];
        let (mut shown, mut hidden) = (Vec::with_capacity(listed.len()), vec![]);
        let mut hide = false;
        for row in listed {
            if row.depth == 0 {
                let group = FileGroup::of(row.entry);
                counts[group as usize] += 1;
                hide = tab.group_collapsed(group);
            }
            if hide { hidden.push(row) } else { shown.push(row) }
        }
        GroupedRows { shown, hidden, counts: Some(counts) }
    }

    /// The shown rows and the list items drawn for them: kind headers only in list view, as before TH-10.
    pub(crate) fn display_for<'a>(&'a self, tab: &Tab) -> (Vec<TreeRow<'a>>, Vec<DisplayItem>) {
        let grouped = self.grouped_rows(tab);
        let headings = match grouped.counts {
            Some(counts) => Headings::Groups(counts),
            None if tab.sort.group_kind && tab.view == ViewMode::List => Headings::Kind,
            None => Headings::None,
        };
        let mut items = display_items(&grouped.shown, headings);
        // A lone open group in the icon view (e.g. Files without folders) drops its heading, as it sorts nothing
        // apart (T-542); a collapsed one keeps it to open again.
        let mut groups = items.iter().filter_map(|d| if let DisplayItem::Group(group, _) = d { Some(*group) } else { None });
        if tab.view == ViewMode::Icons
            && let (Some(group), None) = (groups.next(), groups.next())
            && !tab.group_collapsed(group)
        {
            items.retain(|d| !matches!(d, DisplayItem::Group(..)));
        }
        (grouped.shown, items)
    }

    /// TH-24: Stack shows the top-level folders of a grouped list as pockets.
    pub(crate) fn shows_pockets(&self, tab: &Tab) -> bool {
        self.mode == Mode::Stack && tab.view == ViewMode::List && self.shows_folder_groups(tab)
    }

    /// The lines of `tab` when they are not one per display item: icon lines, or pocket lines in Stack.
    pub(crate) fn tile_lines(&self, tab: &Tab, rows: &[TreeRow], items: &[DisplayItem]) -> Option<Vec<IconLine>> {
        let per_line = self.icons_per_line(tab);
        match tab.view {
            ViewMode::Icons => Some(icon_lines(items, per_line)),
            ViewMode::List if self.shows_pockets(tab) => Some(pocket_lines(items, rows, per_line)),
            _ => None,
        }
    }

    /// Tiles (or pockets) per line in `tab`'s icon view (or Stack list), from its last layout (1 before one).
    pub(crate) fn icons_per_line(&self, tab: &Tab) -> usize {
        self.icons_per_row.borrow().get(&tab.id).copied().unwrap_or(1)
    }

    pub(crate) fn set_icons_per_line(&self, tab: &Tab, per_line: usize) {
        self.icons_per_row.borrow_mut().insert(tab.id, per_line);
    }

    /// The list item (or icon line) that shows shown row `ix`.
    pub(crate) fn display_line(&self, tab: &Tab, ix: usize) -> usize {
        let (rows, items) = self.display_for(tab);
        if let Some(lines) = self.tile_lines(tab, &rows, &items) {
            return lines.iter().position(|l| l.shows(ix)).unwrap_or(0);
        }
        items.iter().position(|d| matches!(d, DisplayItem::Row(i) if *i == ix)).unwrap_or(ix)
    }

    /// The cursor step ↑/↓ makes in the active tab's icon view (0 without a cursor).
    pub(crate) fn icon_line_delta(&self, down: bool) -> isize {
        let tab = self.tab();
        let (shown, items) = self.display_for(tab);
        let Some(ix) = tab.cursor.as_ref().and_then(|c| shown.iter().position(|r| &r.entry.path == c)) else { return 0 };
        icon_line_neighbour(&icon_lines(&items, self.icons_per_line(tab)), ix, down) as isize - ix as isize
    }

    /// Collapses or expands a group of the active tab.
    pub(crate) fn toggle_group(&mut self, group: FileGroup, cx: &mut Context<Self>) {
        self.tab_mut().collapsed_groups[group as usize] ^= true;
        self.forget_hidden_rows();
        cx.notify();
    }

    /// The palette's fold commands: only a group that is shown, so no hidden state changes.
    pub(crate) fn toggle_shown_group(&mut self, group: FileGroup, cx: &mut Context<Self>) {
        if self.shows_folder_groups(self.tab()) {
            self.toggle_group(group, cx);
        }
    }

    /// Selects `path`, a row of the active tab's folder in `group`, and opens that group so the row shows.
    pub(crate) fn select_in_group(&mut self, path: &Path, group: FileGroup) {
        let tab = self.tab_mut();
        tab.collapsed_groups[group as usize] = false;
        tab.select_only(path);
    }

    pub(crate) fn sync_folder_groups(&mut self, cx: &App) {
        let on = cx.global::<Settings>().group_folders;
        if on != self.group_folders {
            self.group_folders = on;
            self.forget_hidden_rows();
        }
    }

    /// Takes the rows collapsed groups hide out of every tab's selection. Call it whenever groups may
    /// start to hide rows.
    pub(crate) fn forget_hidden_rows(&mut self) {
        for p in 0..self.panes.len() {
            for t in 0..self.panes[p].tabs.len() {
                let tab = &self.panes[p].tabs[t];
                let marked =
                    |path: &Path| tab.selection.contains(path) || [&tab.cursor, &tab.anchor].iter().any(|s| s.as_deref() == Some(path));
                let hidden: Vec<PathBuf> = self
                    .grouped_rows(tab)
                    .hidden
                    .iter()
                    .map(|r| r.entry.path.as_path())
                    .filter(|p| marked(p))
                    .map(Path::to_path_buf)
                    .collect();
                if !hidden.is_empty() {
                    self.panes[p].tabs[t].forget_hidden(&hidden.iter().map(PathBuf::as_path).collect());
                }
            }
        }
    }
}

/// A group heading: disclosure, name and count. A click folds the group. It is no file: no drag, no
/// context menu, no selection.
pub(crate) fn group_heading(
    ix: usize,
    group: FileGroup,
    count: usize,
    tab: &Tab,
    height: Pixels,
    p: &Palette,
    cx: &mut Context<Workspace>,
) -> AnyElement {
    let open = !tab.group_collapsed(group);
    let label = group.label();
    h_flex()
        .id(SharedString::from(format!("file-group-{ix}-{label}")))
        .debug_selector(move || format!("file-group-{label}"))
        .role(Role::Button)
        .aria_label(SharedString::from(group_aria_label(label, count)))
        .aria_expanded(open)
        .w_full()
        .h(height)
        .px_2()
        .items_end()
        .pb_1()
        .text_xs()
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(p.muted)
        .border_b_1()
        .border_color(p.line)
        // The heading sits at the bottom; inside it the chevron centres on the text line (T-536).
        .child(
            h_flex().gap_1().items_center().child(icon(if open { "chevron-down" } else { "chevron-right" }).xsmall()).child(label).child(
                div().font_weight(FontWeight::NORMAL).font_features(crate::ui::shell::theme::tabular_figures()).child(count.to_string()),
            ),
        )
        .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
        .on_click(cx.listener(move |w, _, window, cx| {
            cx.stop_propagation();
            if w.active_pane != ix {
                w.activate_pane(ix, window, cx);
            }
            w.toggle_group(group, cx);
            w.focus_browser(window, cx);
        }))
        .into_any_element()
}

fn group_aria_label(label: &str, count: usize) -> String {
    format!("{label}, {count} {}", if count == 1 { "item" } else { "items" })
}

/// Lines of the icon view: tiles wrap at `per_row`, and a group heading starts a new line.
pub(crate) fn icon_lines(items: &[DisplayItem], per_row: usize) -> Vec<IconLine> {
    tile_lines_of(items, per_row, |_| true)
}

/// TH-24: lines of Stack's grouped list: top-level folders become pockets wrapping at `per_row`; every other row
/// (an expanded folder's children, the files) stays a row line.
pub(crate) fn pocket_lines(items: &[DisplayItem], rows: &[TreeRow], per_row: usize) -> Vec<IconLine> {
    tile_lines_of(items, per_row, |i| crate::ui::browser::pockets::is_pocket(&rows[i]))
}

fn tile_lines_of(items: &[DisplayItem], per_row: usize, is_tile: impl Fn(usize) -> bool) -> Vec<IconLine> {
    let mut lines: Vec<IconLine> = vec![];
    for item in items {
        match item {
            DisplayItem::Group(group, count) => lines.push(IconLine::Group(*group, *count)),
            DisplayItem::Row(i) if !is_tile(*i) => lines.push(IconLine::Row(*i)),
            DisplayItem::Row(i) => match lines.last_mut() {
                Some(IconLine::Tiles(r)) if r.len() < per_row => r.end = i + 1,
                _ => lines.push(IconLine::Tiles(*i..i + 1)),
            },
            DisplayItem::Header(_) => {}
        }
    }
    lines
}

/// ↑/↓ in the icon view: the tile in the same column of the next line of tiles up or down, group
/// headings skipped; the last tile of a shorter line; `ix` itself on the top or bottom line.
fn icon_line_neighbour(lines: &[IconLine], ix: usize, down: bool) -> usize {
    let tiles: Vec<&Range<usize>> = lines
        .iter()
        .filter_map(|l| match l {
            IconLine::Tiles(r) => Some(r),
            IconLine::Group(..) | IconLine::Row(_) => None,
        })
        .collect();
    let Some(at) = tiles.iter().position(|r| r.contains(&ix)) else { return ix };
    let next = if down { tiles.get(at + 1) } else { at.checked_sub(1).and_then(|i| tiles.get(i)) };
    next.map_or(ix, |r| (r.start + ix - tiles[at].start).min(r.end - 1))
}

#[cfg(test)]
mod tests {
    use super::{IconLine, group_aria_label, icon_line_neighbour, icon_lines, pocket_lines};
    use crate::app::state::{FileGroup, TreeRow};
    use crate::ui::browser::DisplayItem::{Group, Row};
    use std::path::PathBuf;
    use wayfold_core::fs::{Entry, Kind, Visibility};

    fn described(lines: &[IconLine]) -> Vec<String> {
        lines
            .iter()
            .map(|line| match line {
                IconLine::Group(group, n) => format!("{} {n}", group.label()),
                IconLine::Tiles(r) => format!("{r:?}"),
                IconLine::Row(i) => format!("row {i}"),
            })
            .collect()
    }

    #[test]
    fn icon_tiles_wrap_and_a_heading_starts_a_new_line() {
        let items = [Group(FileGroup::Folders, 3), Row(0), Row(1), Row(2), Group(FileGroup::Files, 1), Row(3)];
        assert_eq!(described(&icon_lines(&items, 2)), ["Folders 3", "0..2", "2..3", "Files 1", "3..4"]);
    }

    #[test]
    fn only_top_level_folders_become_pockets_and_other_rows_break_their_line() {
        let entry = |name: &str, kind| Entry {
            path: PathBuf::from("/work").join(name),
            name: name.into(),
            kind,
            size: None,
            modified: None,
            visibility: Visibility::Normal,
            error: None,
            tags: Vec::new(),
        };
        let entries = [
            entry("a", Kind::Dir),
            entry("b", Kind::Dir),
            entry("inside-b.txt", Kind::File),
            entry("c", Kind::Dir),
            entry("d", Kind::Dir),
            entry("e", Kind::Dir),
            entry("f.txt", Kind::File),
        ];
        let rows: Vec<TreeRow> = entries.iter().enumerate().map(|(i, entry)| TreeRow { entry, depth: usize::from(i == 2) }).collect();
        let items = [Group(FileGroup::Folders, 5), Row(0), Row(1), Row(2), Row(3), Row(4), Row(5), Group(FileGroup::Files, 1), Row(6)];
        assert_eq!(described(&pocket_lines(&items, &rows, 2)), ["Folders 5", "0..2", "row 2", "3..5", "5..6", "Files 1", "row 6"]);
    }

    #[test]
    fn up_and_down_keep_the_column_across_group_headings() {
        // Folders: 0 1 2 / 3 4 · Files: 5 6 7 / 8
        let items = [
            Group(FileGroup::Folders, 5),
            Row(0),
            Row(1),
            Row(2),
            Row(3),
            Row(4),
            Group(FileGroup::Files, 4),
            Row(5),
            Row(6),
            Row(7),
            Row(8),
        ];
        let lines = icon_lines(&items, 3);
        let down = |ix| icon_line_neighbour(&lines, ix, true);
        let up = |ix| icon_line_neighbour(&lines, ix, false);
        assert_eq!([down(1), down(2), down(4), down(7), down(8)], [4, 4, 6, 8, 8]);
        assert_eq!([up(8), up(5), up(6), up(4), up(0)], [5, 3, 4, 1, 0]);
    }

    #[test]
    fn a_heading_names_one_item_in_the_singular() {
        assert_eq!(group_aria_label("Folders", 1), "Folders, 1 item");
        assert_eq!(group_aria_label("Files", 0), "Files, 0 items");
    }
}
