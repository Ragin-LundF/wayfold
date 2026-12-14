//! NW-41 (T-364 R5/R6): rows whose path was logged while an agent worked in their folder get a marker, and
//! the "Changed while an agent ran" filter shows only them. Both claim a time and a folder, never an author.

use crate::ui::agent::watch::AgentWatch;
use crate::ui::browser::icon;
use crate::ui::shell::theme::Palette;
use crate::ui::shell::workspace::Workspace;
use gpui_kit::component::Sizable as _;
use gpui_kit::*;
use std::borrow::Cow;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use wayfold_core::changes::{AgentWindow, ChangeKind};
use wayfold_core::fs::Entry;

/// The filter's name in menus, the palette and its status chip (T364-Q1).
pub(crate) const AGENT_FILTER: &str = "Changed while an agent ran";
/// Every view that shows agent attribution carries it (T-364 wording rule).
pub(crate) const AGENT_FOOTNOTE: &str = "Based on time and folder. Your own edits and other programs in that window are included.";
pub(crate) const AGENT_WORDS: &str = ", changed while an agent ran";

/// Looks the rows of one shown folder up in the log: the folder's resolved spelling (the one FSEvents
/// reports) is worked out once, then each row costs one lookup.
pub(crate) struct AgentMarks<'a> {
    watch: &'a AgentWatch,
    shown: &'a Path,
    /// `None` when the browser spells the folder as the events do.
    resolved: Option<PathBuf>,
}

impl<'a> AgentMarks<'a> {
    /// `None` while nothing is logged, so rows pay nothing then.
    pub(crate) fn of(w: &'a Workspace, dir: &'a Path) -> Option<Self> {
        (!w.agent_watch.log.is_empty()).then(|| Self::new(w, dir))
    }

    /// While the filter is on: the marks that decide which rows of `dir` stay.
    pub(crate) fn filtering(w: &'a Workspace, dir: &'a Path) -> Option<Self> {
        w.agent_watch.filter.then(|| Self::new(w, dir))
    }

    fn new(w: &'a Workspace, dir: &'a Path) -> Self {
        let resolved = Some(w.folder_watch.canonical_form(dir)).filter(|r| r != dir);
        Self { watch: &w.agent_watch, shown: dir, resolved }
    }

    /// Whether the row's path was logged and not modified again after its run ended (T364-Q7). A removal
    /// never marks: the row shows the path is there again.
    pub(crate) fn marks(&self, e: &Entry) -> bool {
        self.marked_window(e).is_some()
    }

    /// Whether the filter keeps the row: it is marked, or it is a folder holding a marked path, so the user
    /// can open it to reach that path.
    pub(crate) fn keeps(&self, e: &Entry) -> bool {
        self.marks(e) || (e.is_dir() && self.watch.log.folders().contains(self.log_key(&e.path).as_ref()))
    }

    /// `Some` for a marked row, holding its run's window when that is known.
    fn marked_window(&self, e: &Entry) -> Option<Option<&AgentWindow>> {
        let change = self.watch.log.get(&self.log_key(&e.path)).filter(|c| c.kind != ChangeKind::Removed)?;
        let window = self.watch.windows.get(change.window);
        let edited_since = window.zip(e.modified).is_some_and(|(w, modified)| w.ended_before(modified));
        (!edited_since).then_some(window)
    }

    /// The row's path as the log spells it.
    fn log_key<'p>(&self, path: &'p Path) -> Cow<'p, Path> {
        match (&self.resolved, path.strip_prefix(self.shown)) {
            (Some(resolved), Ok(rest)) => Cow::Owned(resolved.join(rest)),
            _ => Cow::Borrowed(path),
        }
    }

    /// The marker after a row's name: a robot glyph, explained by a tooltip; the row's label says "changed
    /// while an agent ran". Rows with it drop the "changed recently" mark, which it implies (T364-D3).
    pub(crate) fn marker(&self, e: &Entry, p: &Palette) -> Option<AnyElement> {
        let tip = SharedString::from(self.tip(e)?);
        let element = div()
            .id(SharedString::from(format!("agent-mark-{}", e.path.display())))
            .test_support()
            .flex_none()
            .child(icon("bot").xsmall().text_color(p.accent))
            .tooltip(move |window, cx| gpui_kit::component::tooltip::Tooltip::new(tip.clone()).build(window, cx));
        Some(element.into_any_element())
    }

    /// The marker's tooltip: which agent worked in which folder, and the footnote. `None` for an unmarked row.
    pub(crate) fn tip(&self, e: &Entry) -> Option<String> {
        Some(match self.marked_window(e)? {
            Some(w) => format!("Changed while {} was working in {}. {AGENT_FOOTNOTE}", w.agent, crate::demo::shown_path(&w.cwd)),
            None => format!("Changed while an agent ran. {AGENT_FOOTNOTE}"),
        })
    }
}

/// The breadcrumb row's note while the filter is on: how many rows it shows, the footnote as its
/// tooltip and spoken label.
pub(crate) fn filter_chip(ix: usize, shown: usize, p: &Palette) -> AnyElement {
    let text = format!("{AGENT_FILTER}: {shown}");
    div()
        .id(SharedString::from(format!("agent-filter-chip-{ix}")))
        .test_support()
        .role(Role::Status)
        .aria_label(SharedString::from(format!("{text}. {AGENT_FOOTNOTE}")))
        .ml_2()
        .min_w_0()
        .flex()
        .items_center()
        .gap_1()
        .text_color(p.accent)
        .child(icon("bot").xsmall().flex_none())
        .child(div().min_w_0().truncate().child(text))
        .tooltip(|window, cx| gpui_kit::component::tooltip::Tooltip::new(AGENT_FOOTNOTE).build(window, cx))
        .into_any_element()
}

impl Workspace {
    pub(crate) fn toggle_agent_filter(&mut self, cx: &mut Context<Self>) {
        self.agent_watch.filter = !self.agent_watch.filter;
        cx.notify();
    }

    /// Whether paths just logged (as FSEvents spells them) may change a shown row: a path's folder is
    /// shown, or, while filtering, a folder above it (its row now stays) or search results could include it.
    pub(crate) fn shows_agent_changes(&self, paths: &[PathBuf]) -> bool {
        if paths.is_empty() {
            return false;
        }
        if self.agent_watch.filter && self.search.tab.is_some() {
            return true;
        }
        let shown: HashSet<PathBuf> = self.visible_dirs().iter().map(|dir| self.folder_watch.canonical_form(dir)).collect();
        let depth = if self.agent_watch.filter { usize::MAX } else { 1 };
        paths.iter().any(|path| path.ancestors().skip(1).take(depth).any(|folder| shown.contains(folder)))
    }
}
