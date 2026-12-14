//! Workspace state: panes, tabs, history, selection, view preferences. Pure data so the
//! reducer logic is testable without a window. Entry identity is its path.

use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use wayfold_core::fs::{Entry, Visibility, is_virtual};
use wayfold_core::store::storage::path_bytes;

static NEXT_ID: AtomicU64 = AtomicU64::new(1);
fn next_id() -> u64 {
    NEXT_ID.fetch_add(1, Ordering::Relaxed)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct TabId(pub u64);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum ViewMode {
    #[default]
    List,
    Icons,
    Columns,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum SortKey {
    #[default]
    Name,
    Size,
    Kind,
    Modified,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Sort {
    pub key: SortKey,
    pub ascending: bool,
    /// Still saved per tab/folder, but the global `Prefs.folders_first` overrides it when sorting.
    pub folders_first: bool,
    /// Group rows by kind with section headers (N02).
    #[serde(default)]
    pub group_kind: bool,
}

impl Default for Sort {
    fn default() -> Self {
        Self { key: SortKey::Name, ascending: true, folders_first: true, group_kind: false }
    }
}

/// Visibility filters shared by the window (N04).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Filters {
    pub show_hidden: bool,
    pub show_system: bool,
}

impl Filters {
    pub fn allows(&self, e: &Entry) -> bool {
        match e.visibility {
            Visibility::Normal => true,
            Visibility::Hidden => self.show_hidden,
            Visibility::System => self.show_system,
        }
    }
}

#[derive(Clone, Debug)]
pub struct Tab {
    pub id: TabId,
    pub location: PathBuf,
    pub back: Vec<PathBuf>,
    pub forward: Vec<PathBuf>,
    pub view: ViewMode,
    pub sort: Sort,
    /// Current-folder name filter (S01 default scope).
    pub filter: String,
    /// Change it through `selection_mut`, which bumps `selection_version`.
    pub selection: HashSet<PathBuf>,
    /// Bumped by `selection_mut`; keys the preview's selection summary.
    pub selection_version: u64,
    /// Shift-range anchor and keyboard cursor.
    pub anchor: Option<PathBuf>,
    pub cursor: Option<PathBuf>,
    /// Bumped on every navigation; worker results carrying an older value are discarded.
    pub generation: u64,
    /// `location` with symlinks resolved, filled off the UI thread after each navigation (T20).
    pub resolved_location: Option<PathBuf>,
    /// FW-13: folders below `location` whose children show as indented rows in list view. Per tab,
    /// not persisted; every expanded folder's ancestors up to `location` are expanded too (`expand`
    /// and `collapse` keep this rule).
    pub expanded: HashSet<PathBuf>,
    /// RD-19: the tab shows the Overview page instead of `location`, which stays its real folder for
    /// everything that reads it. Any navigation clears it; it is neither a history step nor saved.
    pub overview: bool,
    /// TB-01: a Finder tag color index (`theme::tag_color`) marking the tab; saved with the session.
    pub color: Option<u8>,
    /// TH-10: collapsed Folders / Files groups (indexed by `FileGroup`); per tab, not saved.
    pub collapsed_groups: [bool; 2],
}

impl Tab {
    pub fn new(location: PathBuf) -> Self {
        Self {
            id: TabId(next_id()),
            location,
            back: vec![],
            forward: vec![],
            view: ViewMode::default(),
            sort: Sort::default(),
            filter: String::new(),
            selection: HashSet::new(),
            selection_version: 0,
            anchor: None,
            cursor: None,
            generation: next_id(),
            resolved_location: None,
            expanded: HashSet::new(),
            overview: false,
            color: None,
            collapsed_groups: [false; 2],
        }
    }

    pub fn selection_mut(&mut self) -> &mut HashSet<PathBuf> {
        self.selection_version += 1;
        &mut self.selection
    }

    pub fn title(&self) -> String {
        if self.overview { "Overview".into() } else { display_name(&self.location) }
    }

    /// RD-19: shows the Overview; nothing of the folder stays selected or filtered.
    pub fn show_overview(&mut self) {
        self.overview = true;
        self.filter.clear();
        self.selection_mut().clear();
        self.anchor = None;
        self.cursor = None;
    }

    /// Navigate to `path`, pushing history. Returns false when already there (an Overview of it closes).
    pub fn navigate(&mut self, path: PathBuf) -> bool {
        self.overview = false;
        if path == self.location {
            return false;
        }
        let prev = std::mem::replace(&mut self.location, path);
        self.reset_for_location(&prev);
        self.back.push(prev);
        self.forward.clear();
        true
    }

    /// Back from an Overview shows the folder behind it again (the Overview is no history step).
    pub fn go_back(&mut self) -> bool {
        if self.overview {
            self.overview = false;
            return true;
        }
        let Some(p) = self.back.pop() else { return false };
        let prev = std::mem::replace(&mut self.location, p);
        self.reset_for_location(&prev);
        self.forward.push(prev);
        true
    }

    pub fn go_forward(&mut self) -> bool {
        let Some(p) = self.forward.pop() else { return false };
        let prev = std::mem::replace(&mut self.location, p);
        self.reset_for_location(&prev);
        self.back.push(prev);
        true
    }

    /// SM-01: when the folder `left` lies inside the new location, the child on the way to it is
    /// selected (like Finder); otherwise nothing is.
    fn reset_for_location(&mut self, left: &Path) {
        let select = left.ancestors().find(|a| a.parent() == Some(self.location.as_path())).map(Path::to_path_buf);
        self.overview = false;
        self.selection_mut().clear();
        self.filter.clear();
        self.anchor = select.clone();
        self.cursor = select.clone();
        if let Some(s) = select {
            self.selection_mut().insert(s);
        }
        self.generation = next_id();
        self.resolved_location = None;
        self.expanded.clear();
    }

    /// FW-13: shows `dir`'s children below its row. Only a folder in the location or in an expanded
    /// folder expands.
    pub fn expand(&mut self, dir: &Path) -> bool {
        let parent_shown = dir.parent().is_some_and(|p| p == self.location || self.expanded.contains(p));
        parent_shown && self.expanded.insert(dir.to_path_buf())
    }

    /// FW-13: hides `dir`'s subtree and forgets the expansions inside it. Hidden rows leave the
    /// selection, so no command acts on rows the user cannot see; a cursor inside moves to `dir`.
    pub fn collapse(&mut self, dir: &Path) -> bool {
        if !self.expanded.remove(dir) {
            return false;
        }
        let inside = |p: &PathBuf| p != dir && p.starts_with(dir);
        self.expanded.retain(|p| !inside(p));
        self.selection_mut().retain(|p| !inside(p));
        if self.anchor.as_ref().is_some_and(inside) {
            self.anchor = Some(dir.to_path_buf());
        }
        if self.cursor.as_ref().is_some_and(inside) {
            self.cursor = Some(dir.to_path_buf());
            self.selection_mut().insert(dir.to_path_buf());
        }
        true
    }

    /// Folders whose listings make up the visible rows: the location, plus the expanded folders in list view.
    pub fn tree_dirs(&self) -> impl Iterator<Item = &PathBuf> {
        let tree = self.view == ViewMode::List;
        std::iter::once(&self.location).chain(self.expanded.iter().filter(move |_| tree))
    }

    /// Plain click / keyboard move: select exactly one.
    pub fn select_only(&mut self, path: &Path) {
        self.selection_mut().clear();
        self.selection_mut().insert(path.to_path_buf());
        self.anchor = Some(path.to_path_buf());
        self.cursor = Some(path.to_path_buf());
    }

    /// Cmd-click.
    pub fn toggle(&mut self, path: &Path) {
        if !self.selection_mut().remove(path) {
            self.selection_mut().insert(path.to_path_buf());
        }
        self.anchor = Some(path.to_path_buf());
        self.cursor = Some(path.to_path_buf());
    }

    /// Shift-click / shift-arrow over the visible order.
    pub fn select_range(&mut self, rows: &[&Entry], to: &Path) {
        let anchor = self.anchor.clone().unwrap_or_else(|| to.to_path_buf());
        let a = rows.iter().position(|e| e.path == anchor);
        let b = rows.iter().position(|e| e.path == to);
        let (Some(a), Some(b)) = (a, b) else {
            return self.select_only(to);
        };
        *self.selection_mut() = rows[a.min(b)..=a.max(b)].iter().map(|e| e.path.clone()).collect();
        self.anchor = Some(anchor);
        self.cursor = Some(to.to_path_buf());
    }

    pub fn select_all(&mut self, rows: &[&Entry]) {
        *self.selection_mut() = rows.iter().map(|e| e.path.clone()).collect();
    }

    /// Arrow-key movement by `delta` rows, clamped at the ends; with no cursor any direction selects
    /// the first row. `extend` keeps the anchor (shift).
    pub fn move_cursor(&mut self, rows: &[&Entry], delta: isize, extend: bool) {
        if rows.is_empty() {
            return;
        }
        let cur = self.cursor.as_ref().and_then(|c| rows.iter().position(|e| &e.path == c));
        let next = cur.map_or(0, |i| (i as isize + delta).clamp(0, rows.len() as isize - 1) as usize);
        self.move_to(rows, next, extend);
    }

    /// Home/End: first or last row; `extend` keeps the anchor (shift).
    pub fn move_to_edge(&mut self, rows: &[&Entry], last: bool, extend: bool) {
        if rows.is_empty() {
            return;
        }
        self.move_to(rows, if last { rows.len() - 1 } else { 0 }, extend);
    }

    /// PageDown/PageUp: `page` rows (at least one) down or up, clamped at the ends.
    pub fn move_page(&mut self, rows: &[&Entry], page: usize, down: bool, extend: bool) {
        let step = page.max(1) as isize;
        self.move_cursor(rows, if down { step } else { -step }, extend);
    }

    fn move_to(&mut self, rows: &[&Entry], ix: usize, extend: bool) {
        let path = rows[ix].path.clone();
        if extend {
            self.select_range(rows, &path);
        } else {
            self.select_only(&path);
        }
    }

    /// Type-to-select (N05): first row whose name starts with `prefix`, case-insensitive.
    pub fn type_select(&mut self, rows: &[&Entry], prefix: &str) -> bool {
        let p = prefix.to_lowercase();
        if let Some(e) = rows.iter().find(|e| e.display_name().to_lowercase().starts_with(&p)) {
            let path = e.path.clone();
            self.select_only(&path);
            return true;
        }
        false
    }

    /// Selected entries in visible order.
    pub fn selected<'a>(&self, rows: &[&'a Entry]) -> Vec<&'a Entry> {
        rows.iter().copied().filter(|e| self.selection.contains(&e.path)).collect()
    }

    /// Drop selected paths that no longer exist in the shown listings.
    pub fn reconcile(&mut self, present: &HashSet<&Path>) {
        self.selection_mut().retain(|p| present.contains(p.as_path()));
        if self.cursor.as_ref().is_some_and(|c| !present.contains(c.as_path())) {
            self.cursor = None;
        }
    }
}

impl Tab {
    pub fn group_collapsed(&self, group: FileGroup) -> bool {
        self.collapsed_groups[group as usize]
    }

    /// TH-10: rows a collapsed group hides leave the selection; a hidden cursor or anchor is dropped.
    pub fn forget_hidden(&mut self, hidden: &HashSet<&Path>) {
        if self.selection.iter().any(|p| hidden.contains(p.as_path())) {
            self.selection_mut().retain(|p| !hidden.contains(p.as_path()));
        }
        for slot in [&mut self.cursor, &mut self.anchor] {
            if slot.as_ref().is_some_and(|c| hidden.contains(c.as_path())) {
                *slot = None;
            }
        }
    }
}

/// TH-10: the top-level groups of the list and icon views, folders before files.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileGroup {
    Folders,
    Files,
}

impl FileGroup {
    pub fn of(e: &Entry) -> Self {
        if e.is_dir() { Self::Folders } else { Self::Files }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Folders => "Folders",
            Self::Files => "Files",
        }
    }
}

/// A visible row: the entry and its tree level (0 = in the tab's folder, FW-13).
#[derive(Clone, Copy, Debug)]
pub struct TreeRow<'a> {
    pub entry: &'a Entry,
    pub depth: usize,
}

/// Filter and sort `entries` for display. Sorting is stable and selection is by path, so a
/// re-sort never loses the selection (N02/N05 acceptance).
pub fn visible_rows<'a>(entries: &'a [Entry], filters: Filters, filter: &str, sort: Sort) -> Vec<&'a Entry> {
    visible_indices(entries, filters, filter, sort, |_| true).into_iter().map(|i| &entries[i]).collect()
}

/// Indices into `entries` in display order (the cacheable form of `visible_rows`). Only entries `keep`
/// accepts are sorted.
pub fn visible_indices(entries: &[Entry], filters: Filters, filter: &str, sort: Sort, keep: impl Fn(&Entry) -> bool) -> Vec<usize> {
    let needle = filter.to_lowercase();
    // Names computed once: building them per comparison dominated sorting 100k rows.
    let names: Vec<std::borrow::Cow<str>> = entries.iter().map(|e| e.name.to_string_lossy()).collect();
    let kinds: Vec<&'static str> = entries.iter().map(Entry::kind_label).collect();
    let mut rows: Vec<usize> = (0..entries.len())
        .filter(|&i| filters.allows(&entries[i]))
        .filter(|&i| needle.is_empty() || names[i].to_lowercase().contains(&needle))
        .filter(|&i| keep(&entries[i]))
        .collect();
    rows.sort_by(|&x, &y| {
        let (a, b) = (&entries[x], &entries[y]);
        if sort.folders_first && a.is_dir() != b.is_dir() {
            return b.is_dir().cmp(&a.is_dir());
        }
        if sort.group_kind && kinds[x] != kinds[y] {
            return kinds[x].cmp(kinds[y]);
        }
        let ord = match sort.key {
            SortKey::Name => natural_cmp(&names[x], &names[y]),
            SortKey::Size => a.size.cmp(&b.size),
            SortKey::Kind => kinds[x].cmp(kinds[y]),
            SortKey::Modified => a.modified.cmp(&b.modified),
        }
        .then_with(|| natural_cmp(&names[x], &names[y]));
        if sort.ascending { ord } else { ord.reverse() }
    });
    rows
}

/// Case-insensitive natural order ("file2" < "file10"), like Finder. Allocation-free.
pub fn natural_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    use std::cmp::Ordering::*;
    let (a, b) = (a.as_bytes(), b.as_bytes());
    let (mut i, mut j) = (0, 0);
    while i < a.len() && j < b.len() {
        if a[i].is_ascii_digit() && b[j].is_ascii_digit() {
            let si = i;
            while i < a.len() && a[i].is_ascii_digit() {
                i += 1;
            }
            let sj = j;
            while j < b.len() && b[j].is_ascii_digit() {
                j += 1;
            }
            let (na, nb) = (trim_zeros(&a[si..i]), trim_zeros(&b[sj..j]));
            let o = na.len().cmp(&nb.len()).then_with(|| na.cmp(nb));
            if o != Equal {
                return o;
            }
        } else if a[i].is_ascii() && b[j].is_ascii() {
            let o = a[i].to_ascii_lowercase().cmp(&b[j].to_ascii_lowercase());
            if o != Equal {
                return o;
            }
            i += 1;
            j += 1;
        } else {
            // Non-ASCII tail: fall back to a Unicode case-insensitive comparison.
            let (ra, rb) = (String::from_utf8_lossy(&a[i..]), String::from_utf8_lossy(&b[j..]));
            return ra.to_lowercase().cmp(&rb.to_lowercase());
        }
    }
    (a.len() - i).cmp(&(b.len() - j))
}

fn trim_zeros(d: &[u8]) -> &[u8] {
    let k = d.iter().position(|&c| c != b'0').unwrap_or(d.len());
    &d[k..]
}

#[derive(Clone, Debug)]
pub struct Pane {
    pub tabs: Vec<Tab>,
    pub active: usize,
}

impl Pane {
    pub fn new(location: PathBuf) -> Self {
        Self { tabs: vec![Tab::new(location)], active: 0 }
    }

    pub fn tab(&self) -> &Tab {
        &self.tabs[self.active]
    }

    pub fn tab_mut(&mut self) -> &mut Tab {
        &mut self.tabs[self.active]
    }

    /// A new tab after the active one, on the Overview (RD-19) over the active tab's folder.
    pub fn new_tab(&mut self) {
        let mut t = Tab::new(self.tab().location.clone());
        t.view = self.tab().view;
        t.sort = self.tab().sort;
        t.overview = true;
        self.tabs.insert(self.active + 1, t);
        self.active += 1;
    }

    /// Close a tab, keeping the active tab's identity when an inactive one closes
    /// (v0.3 acceptance). The last tab cannot be closed.
    pub fn close_tab(&mut self, id: TabId) -> bool {
        self.tabs.len() > 1 && self.take_tab(id).is_some()
    }

    /// NW-105: removes tab `id` by the `close_tab` rule, the last tab too; the caller drops a pane left empty.
    pub fn take_tab(&mut self, id: TabId) -> Option<Tab> {
        let ix = self.tabs.iter().position(|t| t.id == id)?;
        let active_id = self.tab().id;
        let tab = self.tabs.remove(ix);
        self.active = self.tabs.iter().position(|t| t.id == active_id).unwrap_or(ix.min(self.tabs.len().saturating_sub(1)));
        Some(tab)
    }

    /// TB-01: moves the tab at `from` to index `to`; the active tab stays active. False (and no change)
    /// when the indexes are equal or one is out of range.
    pub fn move_tab(&mut self, from: usize, to: usize) -> bool {
        if from == to || from >= self.tabs.len() || to >= self.tabs.len() {
            return false;
        }
        let active_id = self.tab().id;
        let tab = self.tabs.remove(from);
        self.tabs.insert(to, tab);
        self.active = self.tabs.iter().position(|t| t.id == active_id).unwrap_or(0);
        true
    }
}

pub fn display_name(p: &Path) -> String {
    match p.file_name() {
        Some(n) => n.to_string_lossy().into_owned(),
        None => "Macintosh HD".into(),
    }
}

/// Resolve user path input: `~`, relative to `base`, `.`/`..` lexically.
pub fn resolve_input(input: &str, base: &Path, home: &Path) -> PathBuf {
    let input = input.trim();
    let raw = if input == "~" {
        home.to_path_buf()
    } else if let Some(rest) = input.strip_prefix("~/") {
        home.join(rest)
    } else if input.starts_with('/') {
        PathBuf::from(input)
    } else {
        base.join(input)
    };
    let mut out = PathBuf::from("/");
    for c in raw.components() {
        match c {
            std::path::Component::ParentDir => {
                out.pop();
            }
            std::path::Component::Normal(n) => out.push(n),
            _ => {}
        }
    }
    out
}

/// Persisted workspace (N03 restore).
#[derive(Serialize, Deserialize, Default, Debug, PartialEq)]
pub struct Session {
    pub panes: Vec<SessionPane>,
    pub active_pane: usize,
    #[serde(default)]
    pub filters: Filters,
}

#[derive(Serialize, Deserialize, Debug, PartialEq)]
pub struct SessionPane {
    pub tabs: Vec<SessionTab>,
    pub active: usize,
}

#[derive(Serialize, Deserialize, Debug, PartialEq)]
pub struct SessionTab {
    #[serde(with = "path_bytes")]
    pub location: PathBuf,
    pub view: ViewMode,
    pub sort: Sort,
    /// TB-01; missing in sessions saved before it.
    #[serde(default)]
    pub color: Option<u8>,
}

/// Panes and tabs of a saved session (at most two panes); a missing local folder falls back to home.
pub fn restore_panes(session: &Session, home: &Path) -> (Vec<Pane>, usize) {
    let mut panes: Vec<Pane> = session
        .panes
        .iter()
        .map(|sp| {
            let mut p = Pane::new(home.to_path_buf());
            p.tabs = sp
                .tabs
                .iter()
                .map(|st| {
                    // A server folder cannot be checked before a connect: its tab offers Reconnect.
                    let location = if is_virtual(&st.location) { st.location.clone() } else { existing_or_home(&st.location, home) };
                    let mut t = Tab::new(location);
                    t.view = st.view;
                    t.sort = st.sort;
                    t.color = st.color;
                    t
                })
                .collect();
            if p.tabs.is_empty() {
                p.tabs.push(Tab::new(home.to_path_buf()));
            }
            p.active = sp.active.min(p.tabs.len() - 1);
            p
        })
        .take(2)
        .collect();
    if panes.is_empty() {
        panes.push(Pane::new(home.to_path_buf()));
    }
    let active = session.active_pane.min(panes.len() - 1);
    (panes, active)
}

/// `path` when it is still a folder, else `home`.
pub fn existing_or_home(path: &Path, home: &Path) -> PathBuf {
    if path.is_dir() { path.to_path_buf() } else { home.to_path_buf() }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wayfold_core::fs::Kind;

    fn e(name: &str, dir: bool, size: u64) -> Entry {
        Entry {
            path: PathBuf::from("/t").join(name),
            name: name.into(),
            kind: if dir { Kind::Dir } else { Kind::File },
            size: (!dir).then_some(size),
            modified: None,
            visibility: if name.starts_with('.') { Visibility::Hidden } else { Visibility::Normal },
            error: None,
            tags: vec![],
        }
    }

    #[test]
    fn collapse_hides_the_subtree_from_expansion_and_selection() {
        let mut t = Tab::new("/t".into());
        assert!(!t.expand(Path::new("/t")) && !t.expand(Path::new("/elsewhere/a")), "only folders below the location expand");
        assert!(!t.expand(Path::new("/t/a/b")), "a folder in a collapsed folder does not expand");
        assert!(t.expand(Path::new("/t/a")) && t.expand(Path::new("/t/a/b")) && t.expand(Path::new("/t/ab")));
        t.select_only(Path::new("/t/x"));
        t.toggle(Path::new("/t/a/b/f"));
        assert!(t.collapse(Path::new("/t/a")));
        assert_eq!(t.expanded, HashSet::from([PathBuf::from("/t/ab")]), "nested expansion is forgotten, a name prefix is not inside");
        assert_eq!(
            t.selection,
            HashSet::from([PathBuf::from("/t/x"), PathBuf::from("/t/a")]),
            "the hidden row's selection moves to the folder"
        );
        assert_eq!(t.cursor.as_deref(), Some(Path::new("/t/a")));
        assert!(!t.collapse(Path::new("/t/a")), "already collapsed");
        t.expand(Path::new("/t/ab/c"));
        t.navigate("/t/ab".into());
        assert!(t.expanded.is_empty(), "navigation resets the tree");
    }

    #[test]
    fn history_back_forward() {
        let mut t = Tab::new("/a".into());
        t.navigate("/a/b".into());
        t.navigate("/a/b/c".into());
        assert!(t.go_back());
        assert_eq!(t.location, Path::new("/a/b"));
        // Going back selects the child we came from.
        assert!(t.selection.contains(Path::new("/a/b/c")));
        assert!(t.go_forward());
        assert_eq!(t.location, Path::new("/a/b/c"));
        t.go_back();
        t.navigate("/x".into());
        assert!(t.forward.is_empty());
    }

    fn selected_child(t: &Tab) -> (Option<&Path>, Option<&Path>, Vec<&Path>) {
        (t.anchor.as_deref(), t.cursor.as_deref(), t.selection.iter().map(PathBuf::as_path).collect())
    }

    fn only(p: &str) -> (Option<&Path>, Option<&Path>, Vec<&Path>) {
        (Some(Path::new(p)), Some(Path::new(p)), vec![Path::new(p)])
    }

    #[test]
    fn sm01_leaving_a_folder_inside_the_new_location_selects_the_child_on_the_way() {
        let mut t = Tab::new("/a/b/c".into());
        t.navigate("/a/b".into());
        assert_eq!(selected_child(&t), only("/a/b/c"), "Up selects the folder it came from");

        let mut t = Tab::new("/a/b/c".into());
        t.navigate("/a".into());
        assert_eq!(selected_child(&t), only("/a/b"), "a jump to the grandparent selects its direct child");

        let mut t = Tab::new("/a".into());
        t.navigate("/a/b".into());
        assert!(t.go_back());
        assert_eq!(selected_child(&t), only("/a/b"), "Back to the parent selects the child");
    }

    #[test]
    fn sm01_other_location_changes_select_nothing() {
        let nothing = (None, None, vec![]);
        let mut t = Tab::new("/x/y".into());
        t.navigate("/a".into());
        t.navigate("/a/b".into());
        assert_eq!(selected_child(&t), nothing, "entering a folder selects nothing");
        t.go_back();
        t.select_only(Path::new("/a/z"));
        t.go_back();
        assert_eq!(t.location, Path::new("/x/y"));
        assert_eq!(selected_child(&t), nothing, "Back to an unrelated folder selects nothing");
        t.go_forward();
        assert_eq!(selected_child(&t), nothing, "Forward to the parent selects nothing, as /x/y is not inside /a");
        t.go_forward();
        assert_eq!(t.location, Path::new("/a/b"));
        assert_eq!(selected_child(&t), nothing, "Forward into a child selects nothing");
    }

    #[test]
    fn page_move_clamps_at_the_ends_and_extends_from_the_anchor() {
        let es: Vec<Entry> = (0..25).map(|i| e(&format!("f{i:02}"), false, 0)).collect();
        let mut t = Tab::new("/t".into());
        let rows = visible_rows(&es, Filters::default(), "", t.sort);
        let at = |t: &Tab| rows.iter().position(|e| Some(&e.path) == t.cursor.as_ref());

        t.select_only(&rows[0].path);
        t.move_page(&rows, 10, true, false);
        assert_eq!(at(&t), Some(10));
        t.move_page(&rows, 10, true, false);
        t.move_page(&rows, 10, true, false);
        assert_eq!(at(&t), Some(24), "clamped at the last row");
        t.move_page(&rows, 10, false, true);
        assert_eq!(at(&t), Some(14));
        assert_eq!(t.selection.len(), 11, "rows 14..=24 from the anchor");
        t.move_page(&rows, 10, false, false);
        t.move_page(&rows, 10, false, false);
        assert_eq!(at(&t), Some(0), "clamped at the first row");
        assert_eq!(t.selection.len(), 1);
        t.move_page(&rows, 0, true, false);
        assert_eq!(at(&t), Some(1), "an empty viewport still moves one row");
    }

    #[test]
    fn n05_selection_survives_sorting_and_range() {
        let es = vec![e("b", false, 3), e("a", false, 1), e("c", false, 2), e(".h", false, 0)];
        let mut t = Tab::new("/t".into());
        let rows = visible_rows(&es, Filters::default(), "", t.sort);
        assert_eq!(rows.len(), 3, "hidden filtered");
        t.select_only(&rows[0].path);
        t.select_range(&rows, &rows[2].path);
        assert_eq!(t.selection.len(), 3);
        t.toggle(Path::new("/t/b"));
        assert_eq!(t.selection.len(), 2);
        let sorted = visible_rows(&es, Filters::default(), "", Sort { key: SortKey::Size, ..Sort::default() });
        assert_eq!(sorted.iter().map(|e| e.display_name()).collect::<Vec<_>>(), ["a", "c", "b"]);
        assert_eq!(t.selected(&sorted).len(), 2);
    }

    #[test]
    fn n04_hidden_and_system_independent() {
        let mut sys = e("Library", true, 0);
        sys.visibility = Visibility::System;
        let es = vec![e(".git", true, 0), sys, e("src", true, 0)];
        let only = |f: Filters| visible_rows(&es, f, "", Sort::default()).len();
        assert_eq!(only(Filters { show_hidden: false, show_system: false }), 1);
        assert_eq!(only(Filters { show_hidden: true, show_system: false }), 2);
        assert_eq!(only(Filters { show_hidden: false, show_system: true }), 2);
        assert_eq!(only(Filters { show_hidden: true, show_system: true }), 3);
    }

    #[test]
    fn folders_first_and_natural_names() {
        let es = vec![e("file10", false, 0), e("file2", false, 0), e("zdir", true, 0)];
        let names: Vec<_> = visible_rows(&es, Filters::default(), "", Sort::default()).iter().map(|e| e.display_name()).collect();
        assert_eq!(names, ["zdir", "file2", "file10"]);
        assert_eq!(natural_cmp("a007", "a7"), std::cmp::Ordering::Equal);
        assert_eq!(natural_cmp("B", "a"), std::cmp::Ordering::Greater);
        assert_eq!(natural_cmp("Äpfel", "äpfel"), std::cmp::Ordering::Equal);
    }

    #[test]
    fn keyboard_and_type_select() {
        let es = vec![e("alpha", false, 0), e("beta", false, 0), e("gamma", false, 0)];
        let rows = visible_rows(&es, Filters::default(), "", Sort::default());
        let mut t = Tab::new("/t".into());
        t.move_cursor(&rows, 1, false);
        assert_eq!(t.cursor.as_deref(), Some(Path::new("/t/alpha")));
        t.move_cursor(&rows, 1, true);
        assert_eq!(t.selection.len(), 2);
        assert!(t.type_select(&rows, "GA"));
        assert_eq!(t.cursor.as_deref(), Some(Path::new("/t/gamma")));
    }

    #[test]
    fn up_with_nothing_selected_picks_the_first_row_and_stays_at_the_top() {
        let es = vec![e("alpha", false, 0), e("beta", false, 0), e("gamma", false, 0)];
        let rows = visible_rows(&es, Filters::default(), "", Sort::default());
        let mut t = Tab::new("/t".into());
        t.move_cursor(&rows, -1, false);
        assert_eq!(t.cursor.as_deref(), Some(Path::new("/t/alpha")), "no cursor + up selects the first row");
        t.move_cursor(&rows, -1, false);
        assert_eq!(t.cursor.as_deref(), Some(Path::new("/t/alpha")), "up on the first row stays there");

        let mut t = Tab::new("/t".into());
        t.move_page(&rows, 10, false, false);
        assert_eq!(t.cursor.as_deref(), Some(Path::new("/t/alpha")), "PageUp with no cursor selects the first row");
    }

    #[test]
    fn rd19_a_new_tab_is_an_overview_any_navigation_ends_and_neither_is_a_history_step() {
        let (a, b) = (PathBuf::from("/a"), PathBuf::from("/b"));
        let mut pane = Pane::new(a.clone());
        pane.tab_mut().select_only(Path::new("/a/x"));
        pane.new_tab();
        let t = pane.tab_mut();
        assert!(t.overview && t.selection.is_empty() && t.location == a, "an Overview over the folder it came from");

        assert!(!t.navigate(a.clone()), "its own folder is no new history step");
        assert!(!t.overview && t.back.is_empty());

        t.navigate(b.clone());
        t.select_only(Path::new("/b/y"));
        t.show_overview();
        assert!(t.selection.is_empty() && t.cursor.is_none());
        assert!(t.go_back());
        assert_eq!(
            (t.overview, &t.location, &t.back, t.forward.is_empty()),
            (false, &b, &vec![a], true),
            "Back shows the folder behind the Overview"
        );
    }

    #[test]
    fn closing_inactive_tab_keeps_active_identity() {
        let mut p = Pane::new("/a".into());
        p.new_tab();
        p.new_tab();
        let active = p.tab().id;
        let first = p.tabs[0].id;
        assert!(p.close_tab(first));
        assert_eq!(p.tab().id, active);
        let only = Pane::new("/x".into());
        let mut only2 = only.clone();
        assert!(!only2.close_tab(only.tabs[0].id));
    }

    fn tab_ids(p: &Pane) -> Vec<TabId> {
        p.tabs.iter().map(|t| t.id).collect()
    }

    #[test]
    fn tb01_moving_a_tab_keeps_the_active_tab_active() {
        let mut p = Pane::new("/a".into());
        p.new_tab();
        p.new_tab();
        let [a, b, c] = tab_ids(&p)[..] else { unreachable!() };
        p.active = 1;

        assert!(p.move_tab(1, 2), "the active tab moves right");
        assert_eq!((tab_ids(&p), p.tab().id), (vec![a, c, b], b));
        assert!(p.move_tab(0, 2), "an inactive tab moves past the active one");
        assert_eq!((tab_ids(&p), p.tab().id), (vec![c, b, a], b));
        assert!(p.move_tab(2, 0), "the last tab moves to the front");
        assert_eq!((tab_ids(&p), p.tab().id), (vec![a, c, b], b));

        assert!(!p.move_tab(1, 1), "same place");
        assert!(!p.move_tab(2, 3), "past the end");
        assert!(!p.move_tab(3, 0), "no such tab");
        assert_eq!((tab_ids(&p), p.tab().id), (vec![a, c, b], b));
    }

    #[test]
    fn tb01_tab_colors_survive_a_session_and_old_sessions_load_without_them() {
        let dir = tempfile::tempdir().unwrap();
        let tab = |color| SessionTab { location: dir.path().into(), view: ViewMode::List, sort: Sort::default(), color };
        let session = Session { panes: vec![SessionPane { tabs: vec![tab(Some(4)), tab(None)], active: 0 }], ..Session::default() };

        let json = serde_json::to_string(&session).unwrap();
        let (panes, _) = restore_panes(&serde_json::from_str(&json).unwrap(), dir.path());
        assert_eq!(panes[0].tabs.iter().map(|t| t.color).collect::<Vec<_>>(), [Some(4), None]);

        let old = json.replace(r#","color":4"#, "").replace(r#","color":null"#, "");
        assert!(!old.contains("color"), "{old}");
        let loaded: Session = serde_json::from_str(&old).unwrap();
        assert_eq!(loaded.panes[0].tabs.iter().map(|t| t.color).collect::<Vec<_>>(), [None, None]);
    }

    #[test]
    fn resolves_user_paths() {
        let home = Path::new("/Users/me");
        assert_eq!(resolve_input("~/Docs", Path::new("/x"), home), Path::new("/Users/me/Docs"));
        assert_eq!(resolve_input("../y", Path::new("/x/z"), home), Path::new("/x/y"));
        assert_eq!(resolve_input("/a/./b/..", Path::new("/"), home), Path::new("/a"));
    }
}

#[cfg(test)]
mod bench {
    use super::*;
    use std::time::Instant;
    use wayfold_core::fs::list_dir;
    use wayfold_core::pool::CancelToken;

    /// Q01 benchmark (run: cargo test --release -p wayfold bench_100k -- --ignored --nocapture).
    #[test]
    #[ignore]
    fn bench_100k_listing_and_sort() {
        let t = tempfile::tempdir().unwrap();
        for i in 0..100_000 {
            std::fs::File::create(t.path().join(format!("file-{i:06}.txt"))).unwrap();
        }
        let start = Instant::now();
        let mut first = None;
        let mut all = Vec::new();
        list_dir(t.path(), &CancelToken::new(), |b| {
            first.get_or_insert_with(|| start.elapsed());
            all.extend(b);
            true
        })
        .unwrap();
        let total = start.elapsed();
        let s = Instant::now();
        let rows = visible_indices(&all, Filters::default(), "", Sort::default(), |_| true);
        let sort_name = s.elapsed();
        let s = Instant::now();
        let _ = visible_indices(&all, Filters::default(), "", Sort { key: SortKey::Size, ..Sort::default() }, |_| true);
        let sort_size = s.elapsed();
        assert_eq!(rows.len(), 100_000);
        println!("100k: first batch {first:?}, full listing {total:?}, sort by name {sort_name:?}, by size {sort_size:?}");
    }
}
