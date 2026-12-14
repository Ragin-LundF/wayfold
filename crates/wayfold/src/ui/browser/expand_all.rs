//! FW-15: ⌥-click on a disclosure triangle expands every level below the folder. Children load
//! through the listing path asynchronously, so each finished listing lets the job expand the next
//! level. Caps bound the work; collapsing the folder, navigating or a new ⌥-click cancels it.

use crate::app::state::{TabId, ViewMode};
use crate::ui::browser::expandable;
use crate::ui::shell::workspace::Workspace;
use gpui_kit::Context;
use std::path::{Path, PathBuf};

pub(crate) struct ExpandAll {
    /// Levels shown below the folder.
    pub depth_cap: usize,
    /// Rows shown below the folder before the job stops expanding.
    pub row_cap: usize,
    job: Option<Job>,
}

impl Default for ExpandAll {
    fn default() -> Self {
        Self { depth_cap: 8, row_cap: 20_000, job: None }
    }
}

struct Job {
    tab: TabId,
    generation: u64,
    root: PathBuf,
}

enum Step {
    Expand(Vec<PathBuf>),
    Wait,
    Done(Option<String>),
}

impl Workspace {
    /// Starts expanding every level below `root`, an expanded folder of the active tab.
    pub(crate) fn expand_all(&mut self, root: &Path, cx: &mut Context<Self>) {
        let tab = self.tab();
        self.expand_all.job = Some(Job { tab: tab.id, generation: tab.generation, root: root.to_path_buf() });
        self.continue_expand_all(cx);
    }

    /// Stops a running expand-all when `dir`, a folder above it or one inside it collapses, so the
    /// job never re-expands what the user just closed.
    pub(crate) fn cancel_expand_all_in(&mut self, dir: &Path) {
        if self.expand_all.job.as_ref().is_some_and(|j| j.root.starts_with(dir) || dir.starts_with(&j.root)) {
            self.expand_all.job = None;
        }
    }

    /// Expands the next levels whose listings have arrived; called after every finished listing.
    pub(crate) fn continue_expand_all(&mut self, cx: &mut Context<Self>) {
        // Folders whose listings are cached show their rows at once, so loop until a load is awaited.
        loop {
            match self.next_expand_step() {
                Step::Expand(dirs) => {
                    let Some(tab_id) = self.expand_all.job.as_ref().map(|j| j.tab) else { return };
                    let tab = self.panes.iter_mut().flat_map(|p| p.tabs.iter_mut()).find(|t| t.id == tab_id);
                    let expanded = tab.map_or(0, |tab| dirs.iter().filter(|d| tab.expand(d)).count());
                    if expanded == 0 {
                        // Nothing changed, so the next pass would return the same step forever.
                        self.expand_all.job = None;
                        return;
                    }
                    self.refresh_visible(cx);
                    cx.notify();
                }
                Step::Wait => return,
                Step::Done(note) => {
                    self.expand_all.job = None;
                    if let Some(note) = note {
                        self.notify_status(note, cx);
                    }
                    return;
                }
            }
        }
    }

    fn next_expand_step(&self) -> Step {
        let Some(job) = &self.expand_all.job else { return Step::Wait };
        let tab = self.panes.iter().flat_map(|p| p.tabs.iter()).find(|t| t.id == job.tab);
        let Some(tab) = tab.filter(|t| t.generation == job.generation && t.view == ViewMode::List && t.expanded.contains(&job.root)) else {
            return Step::Done(None);
        };
        let rows = self.tree_rows_for(tab);
        let Some(at) = rows.iter().position(|r| r.entry.path == job.root) else { return Step::Done(None) };
        let root_depth = rows[at].depth;
        let below: Vec<_> = rows[at + 1..].iter().take_while(|r| r.depth > root_depth).collect();
        let (depth_cap, row_cap) = (self.expand_all.depth_cap, self.expand_all.row_cap);
        // shortcut: the cap is checked before each level, so the last level may overshoot it; count
        // rows per listing as they arrive if that ever matters.
        if below.len() >= row_cap {
            return Step::Done(Some(format!("Expand all stopped at {row_cap} rows")));
        }
        let collapsed = below.iter().filter(|r| expandable(r.entry) && !tab.expanded.contains(&r.entry.path));
        let (mut next, mut depth_capped) = (vec![], false);
        for r in collapsed {
            if r.depth - root_depth < depth_cap {
                next.push(r.entry.path.clone());
            } else {
                depth_capped = true;
            }
        }
        if !next.is_empty() {
            return Step::Expand(next);
        }
        let loading = tab.expanded.iter().any(|d| d.starts_with(&job.root) && self.cache.get(d).is_none_or(|l| l.loading));
        match (loading, depth_capped) {
            (true, _) => Step::Wait,
            (false, true) => Step::Done(Some(format!("Expand all stopped at {depth_cap} levels"))),
            (false, false) => Step::Done(None),
        }
    }
}
