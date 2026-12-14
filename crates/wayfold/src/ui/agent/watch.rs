//! NW-39/40 (T-364 R3/R4/R10): agent windows from the terminal's agent tracker, and one recursive FSEvents
//! watch per open window on the agent's folder, feeding the core `ChangeLog`. Separate from `folder_watch`,
//! which watches only shown folders. Nothing here reads file contents or persists anything.

use crate::app::settings_model::Settings;
use crate::ui::shell::workspace::Workspace;
use gpui_kit::*;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};
use wayfold_core::changes::{
    AgentSession, AgentWindows, ChangeKind, ChangeLog, GRACE, Observed, OwnOperations, WindowId, attribute, change_kind, is_watched,
    too_broad,
};
use wayfold_core::fs::is_network_path;
use wayfold_core::ops::{ItemOutcome, ItemResult, UndoAction};
use wayfold_core::pool;

/// Events are gathered this long before they are judged; an editor's save is several events.
pub(crate) const DEBOUNCE: Duration = Duration::from_millis(300);
/// Events judged per batch on the UI thread; the rest wait for the next batch.
const MAX_BATCH: usize = 10_000;

/// One path of one FSEvents event, already inside a watched folder and not ignored.
pub(crate) struct RawChange {
    pub(crate) path: PathBuf,
    pub(crate) created: bool,
    pub(crate) removed: bool,
}

pub(crate) struct AgentWatch {
    pub(crate) windows: AgentWindows,
    pub(crate) log: ChangeLog,
    pub(crate) own: OwnOperations,
    watchers: HashMap<WindowId, notify::RecommendedWatcher>,
    /// Windows whose watcher is being set up on a pool thread; one stopped meanwhile is dropped on arrival.
    starting: HashSet<WindowId>,
    /// Shared by every watcher; the Workspace's task debounces it.
    events: async_channel::Sender<RawChange>,
    /// "Track agent changes" as last applied.
    on: bool,
    /// NW-41: the browser shows only logged rows ("Changed while an agent ran"). Not persisted.
    pub(crate) filter: bool,
    _debounce: Task<()>,
}

impl AgentWatch {
    pub(crate) fn new(cx: &mut Context<Workspace>) -> Self {
        let (events, rx) = async_channel::unbounded::<RawChange>();
        let debounce = cx.spawn(async move |this, cx| {
            while let Ok(first) = rx.recv().await {
                // The whole batch counts at its first event's arrival, for attribution and own operations.
                let at = SystemTime::now();
                cx.background_executor().timer(DEBOUNCE).await;
                let mut batch: HashMap<PathBuf, Observed> = HashMap::new();
                for raw in std::iter::once(first).chain(std::iter::from_fn(|| rx.try_recv().ok())).take(MAX_BATCH) {
                    let seen = batch.entry(raw.path).or_default();
                    seen.created |= raw.created;
                    seen.removed |= raw.removed;
                }
                let Some(observed) = pool::local().run(move || look_up(batch)).await else { continue };
                if this.update(cx, |w, cx| w.log_agent_changes(observed, at, cx)).is_err() {
                    return;
                }
            }
        });
        Self {
            windows: AgentWindows::default(),
            log: ChangeLog::default(),
            own: OwnOperations::default(),
            watchers: HashMap::new(),
            starting: HashSet::new(),
            events,
            on: cx.global::<Settings>().track_agent_changes,
            filter: false,
            _debounce: debounce,
        }
    }

    /// Returns the paths it logged.
    fn record(&mut self, observed: Vec<(PathBuf, Observed)>, at: SystemTime) -> Vec<PathBuf> {
        let mut logged = Vec::new();
        let mut gone = HashSet::new();
        for (path, seen) in observed {
            if !seen.exists {
                gone.insert(path.clone());
            }
            if self.own.covers(&path, at) {
                continue;
            }
            let Some(id) = attribute(&path, at, self.windows.all()) else { continue };
            let Some(started) = self.windows.get(id).map(|w| w.started) else { continue };
            // Created and renamed away counts as nothing, unless it was logged new in an earlier batch.
            let logged_new = || self.log.get(&path).is_some_and(|c| c.kind == ChangeKind::New);
            let Some(kind) = change_kind(seen, started).or_else(|| logged_new().then_some(ChangeKind::Removed)) else { continue };
            logged.push(path.clone());
            self.log.record(path, at, kind, id);
        }
        self.log.drop_new_below(&gone);
        logged
    }

    fn watching(&self) -> bool {
        !self.watchers.is_empty() || !self.starting.is_empty()
    }

    #[cfg(test)]
    pub(crate) fn watcher_count(&self) -> usize {
        self.watchers.len()
    }

    #[cfg(test)]
    pub(crate) fn sender(&self) -> async_channel::Sender<RawChange> {
        self.events.clone()
    }

    /// Holders of the event sender besides this watch: every live watcher and every watch still being set up.
    #[cfg(test)]
    pub(crate) fn other_senders(&self) -> usize {
        self.events.sender_count() - 1
    }
}

/// Whether each path exists now and its birth time; runs on a pool thread (one `lstat` per path).
fn look_up(batch: HashMap<PathBuf, Observed>) -> Vec<(PathBuf, Observed)> {
    batch
        .into_iter()
        .map(|(path, mut seen)| {
            match std::fs::symlink_metadata(&path) {
                Ok(md) => (seen.exists, seen.born) = (true, md.created().ok()),
                // Unreadable is not gone.
                Err(e) => seen.exists = e.kind() != std::io::ErrorKind::NotFound,
            }
            (path, seen)
        })
        .collect()
}

/// Resolves `cwd` and watches it recursively; `None` for a network folder, a refused one, or a failed watch.
fn watch_recursively(cwd: &Path, home: &Path, events: async_channel::Sender<RawChange>) -> Option<(notify::RecommendedWatcher, PathBuf)> {
    use notify::Watcher as _;
    // FSEvents reports resolved paths (`/private/var`, a symlink's target), so the window's folder must match.
    let cwd = std::fs::canonicalize(cwd).ok()?;
    if is_network_path(&cwd) || too_broad(&cwd, home) {
        return None;
    }
    let root = cwd.clone();
    let mut watcher = notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
        // shortcut: a dropped-events notice (rescan) is not replayed, so changes in that gap are missed;
        // compare modification times under the folder if that is ever reported.
        let Ok(event) = event else { return };
        let (created, removed) = (event.kind.is_create(), event.kind.is_remove());
        for path in event.paths.into_iter().filter(|path| is_watched(path, &root)) {
            let _ = events.try_send(RawChange { path, created, removed });
        }
    })
    .ok()?;
    watcher.watch(&cwd, notify::RecursiveMode::Recursive).ok()?;
    Some((watcher, cwd))
}

/// The root paths an undo record names: what an operation created, renamed (both names) or trashed.
pub(crate) fn undo_roots(undo: &UndoAction) -> Vec<PathBuf> {
    match undo {
        UndoAction::Renamed(items) => items.iter().flat_map(|i| [i.from.clone(), i.to.clone()]).collect(),
        UndoAction::Created(items) => items.iter().map(|i| i.path.clone()).collect(),
        UndoAction::Trashed(items) => items.iter().map(|i| i.original.clone()).collect(),
        UndoAction::Permissions(items) => items.iter().map(|i| i.path.clone()).collect(),
        UndoAction::Copied(items) => items.iter().map(|i| i.path.clone()).collect(),
        UndoAction::MovedAcross(items) => items.iter().flat_map(|i| [i.from.clone(), i.to.clone()]).collect(),
    }
}

impl Workspace {
    /// One debounced batch into the log; re-renders only when a logged path shows (NW-41).
    pub(crate) fn log_agent_changes(&mut self, observed: Vec<(PathBuf, Observed)>, at: SystemTime, cx: &mut Context<Self>) {
        let logged = self.agent_watch.record(observed, at);
        if self.shows_agent_changes(&logged) {
            cx.notify();
        }
    }

    /// NW-39: a session's agent changed; opens or closes its window and the window's watcher.
    pub(crate) fn on_agent_session(&mut self, session: u64, agent: Option<&AgentSession>, cx: &mut Context<Self>) {
        if !self.agent_watch.on {
            return;
        }
        let agent = agent.filter(|a| !too_broad(&a.cwd, &self.home));
        let transition = self.agent_watch.windows.update(session, agent, SystemTime::now());
        if let Some(id) = transition.closed {
            self.stop_agent_watch_later(id, cx);
        }
        if let Some(id) = transition.opened {
            self.start_agent_watch(id, cx);
        }
    }

    /// "Track agent changes" turned on starts with the agents running now; off stops every watcher at once.
    pub(crate) fn sync_agent_tracking(&mut self, cx: &mut Context<Self>) {
        let on = cx.global::<Settings>().track_agent_changes;
        if on == self.agent_watch.on {
            return;
        }
        self.agent_watch.on = on;
        if on {
            let sessions = self.terminal.as_ref().map(|t| t.read(cx).agent_sessions()).unwrap_or_default();
            for (session, agent) in sessions {
                self.on_agent_session(session, Some(&agent), cx);
            }
        } else {
            let watch = &mut self.agent_watch;
            watch.windows.close_all(SystemTime::now());
            watch.watchers.clear();
            watch.starting.clear();
        }
    }

    fn start_agent_watch(&mut self, id: WindowId, cx: &mut Context<Self>) {
        let Some(cwd) = self.agent_watch.windows.get(id).map(|w| w.cwd.clone()) else { return };
        // The cached mount table, as `may_watch` reads it: never a network folder.
        if is_network_path(&cwd) {
            return;
        }
        self.agent_watch.starting.insert(id);
        let (events, home) = (self.agent_watch.events.clone(), self.home.clone());
        let started = pool::local().run(move || watch_recursively(&cwd, &home, events));
        cx.spawn(async move |this, cx| {
            let watched = started.await.flatten();
            this.update(cx, |w, _| {
                let watch = &mut w.agent_watch;
                if let Some((watcher, cwd)) = watched.filter(|_| watch.starting.remove(&id)) {
                    watch.windows.set_cwd(id, cwd);
                    watch.watchers.insert(id, watcher);
                }
                watch.starting.remove(&id);
            })
            .ok();
        })
        .detach();
    }

    /// Changes within `GRACE` after the window closed still count, so its watcher lives that long.
    fn stop_agent_watch_later(&mut self, id: WindowId, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(GRACE).await;
            this.update(cx, |w, _| {
                w.agent_watch.watchers.remove(&id);
                w.agent_watch.starting.remove(&id);
            })
            .ok();
        })
        .detach();
    }

    /// T364-Q4: WayFold's own transfers, trash and renames are not agent changes. Takes the root paths of
    /// an operation, as the browser spells them; they are resolved the way the watcher's events are.
    pub(crate) fn note_own_operation(&mut self, roots: impl IntoIterator<Item = PathBuf>) {
        if !self.agent_watch.watching() {
            return;
        }
        let now = SystemTime::now();
        for root in roots {
            let resolved = self.folder_watch.canonical_form(&root);
            self.agent_watch.own.touch(resolved, now);
        }
    }

    /// A finished file operation: the items it reports and the ones its undo record names.
    pub(crate) fn note_own_results(&mut self, results: &[ItemResult], undo: Option<&UndoAction>) {
        if !self.agent_watch.watching() {
            return;
        }
        let done = results.iter().filter_map(|r| match &r.outcome {
            ItemOutcome::Done(to) => Some(to.clone()),
            _ => None,
        });
        let roots: Vec<_> = results.iter().map(|r| r.path.clone()).chain(done).chain(undo.map(undo_roots).unwrap_or_default()).collect();
        self.note_own_operation(roots);
    }
}
