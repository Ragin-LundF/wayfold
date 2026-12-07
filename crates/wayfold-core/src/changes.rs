//! T-364 R2/R3: files that changed while a coding agent was working in a folder. Pure and in memory, never
//! persisted. Attribution knows only a folder and a time window: a change inside an agent's working folder
//! while it was active may as well come from the user or another program, so callers must never claim more.

use crate::ops::journal::{HOP_PREFIX, TEMP_PREFIX};
use std::cell::OnceCell;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

/// How long after an agent stops being active its changes still count (T364-Q3).
pub const GRACE: Duration = Duration::from_secs(5);
/// Paths kept per window; past it the oldest go and the window is marked limited.
pub const MAX_PATHS_PER_WINDOW: usize = 5_000;
/// How long a path WayFold itself wrote or trashed is not an agent change (T364-Q4).
pub const OWN_OPERATION_FOR: Duration = Duration::from_secs(3);
/// Names never logged at any depth below a working folder (T364-Q5): tool churn, not the agent's work.
const IGNORED: [&str; 4] = [".git", "node_modules", "target", ".DS_Store"];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct WindowId(pub u64);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChangeKind {
    New,
    Changed,
    Removed,
}

/// One agent's active period in one folder. `cwd` comes from the agent's process, never from what it prints.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgentWindow {
    pub id: WindowId,
    /// `Claude Code` or `Codex`.
    pub agent: &'static str,
    pub cwd: PathBuf,
    pub started: SystemTime,
    /// `None` while the agent is Working, Running (no status yet) or Waiting.
    pub active_until: Option<SystemTime>,
}

impl AgentWindow {
    fn covers(&self, path: &Path, at: SystemTime) -> bool {
        at >= self.started && !self.ended_before(at) && is_watched(path, &self.cwd)
    }

    /// Whether this run had ended, plus `GRACE`, before `at`. A file modified after that was changed again
    /// since the run (T364-Q7). A run still active never has.
    pub fn ended_before(&self, at: SystemTime) -> bool {
        self.active_until.is_some_and(|until| at > until + GRACE)
    }
}

/// Whether a change at `path` may count for a window in `cwd`: inside it and not below an ignored name nor
/// WayFold's own temporary copies and rename hops (left by a rename the operation notes as its own).
/// Cheap enough for a watcher's callback, which drops the rest before it reaches the UI thread.
pub fn is_watched(path: &Path, cwd: &Path) -> bool {
    let Ok(inside) = path.strip_prefix(cwd) else { return false };
    let ignored = |c: std::path::Component| {
        let name = c.as_os_str();
        let own_temp = [TEMP_PREFIX, HOP_PREFIX].iter().any(|prefix| name.as_encoded_bytes().starts_with(prefix.as_bytes()));
        IGNORED.iter().any(|ignored| name == *ignored) || own_temp
    };
    // The folder itself is not a change in it.
    !inside.as_os_str().is_empty() && !inside.components().any(ignored)
}

/// The home folder, its ancestors (the root, `/Users`) and mount points (`/Volumes/X`) are refused as an
/// agent's working folder: watching them is too broad. Both paths as the process and `HOME` give them;
/// `/private/var` and `/var` count as the same.
pub fn too_broad(cwd: &Path, home: &Path) -> bool {
    home.starts_with(cwd) || crate::terminal::same_dir(cwd, home) || crate::fs::is_mount_point(cwd)
}

/// The window a change at `path` and `at` falls into: the deepest working folder wins, then the latest start.
/// `None` outside every window, and for ignored names (relative to that window's folder).
pub fn attribute(path: &Path, at: SystemTime, windows: &[AgentWindow]) -> Option<WindowId> {
    windows.iter().filter(|w| w.covers(path, at)).max_by_key(|w| (w.cwd.components().count(), w.started)).map(|w| w.id)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Change {
    pub at: SystemTime,
    pub kind: ChangeKind,
    pub window: WindowId,
}

/// The last change per path; a path belongs to the window of its last change.
#[derive(Debug, Default)]
pub struct ChangeLog {
    changes: HashMap<PathBuf, (u64, Change)>,
    /// Per window, its paths by recording order, so the oldest is first.
    order: HashMap<WindowId, BTreeMap<u64, PathBuf>>,
    limited: Vec<WindowId>,
    next: u64,
    version: u64,
    /// Every folder above a logged path that is there, worked out once per version.
    folders: OnceCell<HashSet<PathBuf>>,
}

impl ChangeLog {
    pub fn record(&mut self, path: PathBuf, at: SystemTime, kind: ChangeKind, window: WindowId) {
        self.changed();
        let earlier = self.changes.remove(&path).map(|(seq, change)| {
            self.forget(change.window, seq);
            change.kind
        });
        let kind = match (earlier, kind) {
            // Created during the window and gone again: nothing to review.
            (Some(ChangeKind::New), ChangeKind::Removed) => return,
            (Some(ChangeKind::New), _) => ChangeKind::New,
            // Existed before, removed, then written again: an atomic save replaces the file.
            (Some(ChangeKind::Removed), ChangeKind::New) => ChangeKind::Changed,
            // Existed before and changed: a later "new" (a stale created flag) does not make it new.
            (Some(ChangeKind::Changed), ChangeKind::New) => ChangeKind::Changed,
            _ => kind,
        };
        let seq = self.next;
        self.next += 1;
        let paths = self.order.entry(window).or_default();
        paths.insert(seq, path.clone());
        if paths.len() > MAX_PATHS_PER_WINDOW {
            if let Some((_, oldest)) = paths.pop_first() {
                self.changes.remove(&oldest);
            }
            if !self.limited.contains(&window) {
                self.limited.push(window);
            }
        }
        self.changes.insert(path, (seq, Change { at, kind, window }));
    }

    pub fn get(&self, path: &Path) -> Option<&Change> {
        self.changes.get(path).map(|(_, change)| change)
    }

    /// A window's changes, newest first.
    pub fn changes_of(&self, window: WindowId) -> Vec<(&Path, &Change)> {
        let Some(paths) = self.order.get(&window) else { return Vec::new() };
        paths.values().rev().filter_map(|path| self.changes.get(path).map(|(_, change)| (path.as_path(), change))).collect()
    }

    /// Whether the window dropped paths over the cap.
    pub fn is_limited(&self, window: WindowId) -> bool {
        self.limited.contains(&window)
    }

    pub fn is_empty(&self) -> bool {
        self.changes.is_empty()
    }

    /// Grows with every record and clear, so views can tell the log changed since they last looked.
    pub fn version(&self) -> u64 {
        self.version
    }

    /// The folders above every logged path that is there (not removed), at any depth.
    pub fn folders(&self) -> &HashSet<PathBuf> {
        self.folders.get_or_init(|| {
            let mut folders = HashSet::new();
            for (path, _) in self.changes.iter().filter(|(_, (_, c))| c.kind != ChangeKind::Removed) {
                // A folder already in means all above it are too.
                for folder in path.ancestors().skip(1).take_while(|folder| !folders.contains(*folder)).collect::<Vec<_>>() {
                    folders.insert(folder.to_path_buf());
                }
            }
            folders
        })
    }

    pub fn clear(&mut self) {
        *self = Self { version: self.version + 1, ..Self::default() };
    }

    /// Drops the new paths below any of `gone`: a folder renamed away or deleted takes its new children along,
    /// as FSEvents reports only the folder. One pass over the log, whatever the number of gone paths.
    pub fn drop_new_below(&mut self, gone: &HashSet<PathBuf>) {
        let below_gone = |path: &Path| path.ancestors().skip(1).any(|folder| gone.contains(folder));
        let dropped: Vec<PathBuf> = self
            .changes
            .iter()
            .filter(|(path, (_, c))| c.kind == ChangeKind::New && below_gone(path))
            .map(|(path, _)| path.clone())
            .collect();
        for path in &dropped {
            if let Some((seq, change)) = self.changes.remove(path) {
                self.forget(change.window, seq);
            }
        }
        if !dropped.is_empty() {
            self.changed();
        }
    }

    fn changed(&mut self) {
        self.version += 1;
        self.folders.take();
    }

    fn forget(&mut self, window: WindowId, seq: u64) {
        if let Some(paths) = self.order.get_mut(&window) {
            paths.remove(&seq);
        }
    }
}

/// The changes of one agent in one folder (NW-42): its active periods merged, as the user sees one session.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionChanges {
    pub agent: &'static str,
    pub cwd: PathBuf,
    /// The first period's start.
    pub started: SystemTime,
    /// Whether a period dropped paths over the cap.
    pub limited: bool,
    /// Newest first.
    pub changes: Vec<(PathBuf, Change)>,
}

/// Every session with logged changes, the one that started its latest period last first.
pub fn sessions(windows: &[AgentWindow], log: &ChangeLog) -> Vec<SessionChanges> {
    let mut groups: Vec<(SystemTime, SessionChanges)> = Vec::new();
    for w in windows {
        let changes = log.changes_of(w.id).into_iter().map(|(path, change)| (path.to_path_buf(), change.clone()));
        let at = groups.iter().position(|(_, s)| s.agent == w.agent && s.cwd == w.cwd);
        let (latest, group) = match at {
            Some(i) => &mut groups[i],
            None => {
                let empty = SessionChanges { agent: w.agent, cwd: w.cwd.clone(), started: w.started, limited: false, changes: Vec::new() };
                groups.push((w.started, empty));
                groups.last_mut().expect("just pushed")
            }
        };
        *latest = (*latest).max(w.started);
        group.started = group.started.min(w.started);
        group.limited |= log.is_limited(w.id);
        group.changes.extend(changes);
    }
    groups.retain(|(_, s)| !s.changes.is_empty());
    groups.sort_by_key(|(latest, _)| std::cmp::Reverse(*latest));
    groups
        .into_iter()
        .map(|(_, mut s)| {
            s.changes.sort_by_key(|(_, change)| std::cmp::Reverse(change.at));
            s
        })
        .collect()
}

/// Paths WayFold's own transfers and trash touched: events on them or below them close to that moment are
/// WayFold's, not the agent's.
#[derive(Debug, Default)]
pub struct OwnOperations {
    touched: Vec<(PathBuf, SystemTime)>,
}

impl OwnOperations {
    /// Notes the root path of one operation (the copied, moved, renamed or trashed item), never each file
    /// below it: `covers` takes the children, and a big copy would otherwise fill the list.
    pub fn touch(&mut self, path: PathBuf, at: SystemTime) {
        // A repeat (a long copy's progress) refreshes the time instead of adding a duplicate.
        self.touched.retain(|(touched, when)| close(*when, at) && *touched != path);
        self.touched.push((path, at));
    }

    pub fn covers(&self, path: &Path, at: SystemTime) -> bool {
        self.touched.iter().any(|(touched, when)| path.starts_with(touched) && close(*when, at))
    }
}

/// Either way round: an operation may note its paths before or after the events arrive.
fn close(a: SystemTime, b: SystemTime) -> bool {
    a.duration_since(b).or_else(|_| b.duration_since(a)).is_ok_and(|apart| apart <= OWN_OPERATION_FOR)
}

/// What one debounced batch of FSEvents saw for a path. The flags are sticky: a `created` flag may stem
/// from an earlier change of the same path, so it never decides alone.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Observed {
    pub created: bool,
    pub removed: bool,
    /// Whether the path exists after the batch, and its birth time when the file system knows it.
    pub exists: bool,
    pub born: Option<SystemTime>,
}

/// The kind of a batch's change for a window that started at `started`; `None` when nothing is left to review.
/// An existing path is new only when it was created and born during the window (a rename over an existing
/// file, an atomic save, has no created flag of its own). A path that is gone was removed, unless it was
/// created and then renamed away without an unlink (an atomic save's temporary file): an unlink always
/// counts, as its created flag may be a stale one of a file that existed before.
pub fn change_kind(seen: Observed, started: SystemTime) -> Option<ChangeKind> {
    if seen.exists {
        let new = seen.created && seen.born.is_none_or(|born| born >= started);
        return Some(if new { ChangeKind::New } else { ChangeKind::Changed });
    }
    (!seen.created || seen.removed).then_some(ChangeKind::Removed)
}

/// A terminal session's agent as far as attribution cares: its name, its folder from the process and
/// whether it is active (T364-Q3).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgentSession {
    pub agent: &'static str,
    pub cwd: PathBuf,
    pub active: bool,
}

/// What one session update did to the windows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Transition {
    pub closed: Option<WindowId>,
    pub opened: Option<WindowId>,
}

/// Every agent window so far (NW-39): one per active period of a session's agent. It opens when the agent
/// becomes active and closes when it stops being active, goes away or moves to another folder.
#[derive(Debug, Default)]
pub struct AgentWindows {
    windows: Vec<AgentWindow>,
    /// Session -> its open window and the folder the process gave when it opened.
    open: HashMap<u64, (WindowId, PathBuf)>,
    next: u64,
}

impl AgentWindows {
    /// `agent`: the session's agent now, `None` while there is none (or its folder is refused).
    pub fn update(&mut self, session: u64, agent: Option<&AgentSession>, now: SystemTime) -> Transition {
        let wanted = agent.filter(|a| a.active);
        if let (Some((_, cwd)), Some(a)) = (self.open.get(&session), wanted)
            && *cwd == a.cwd
        {
            return Transition::default();
        }
        let closed = self.open.remove(&session).map(|(id, _)| self.close(id, now));
        let opened = wanted.map(|a| {
            let id = WindowId(self.next);
            self.next += 1;
            self.windows.push(AgentWindow { id, agent: a.agent, cwd: a.cwd.clone(), started: now, active_until: None });
            self.open.insert(session, (id, a.cwd.clone()));
            id
        });
        Transition { closed, opened }
    }

    /// Closes every open window, e.g. when tracking is turned off; returns them.
    pub fn close_all(&mut self, now: SystemTime) -> Vec<WindowId> {
        let ids: Vec<_> = self.open.drain().map(|(_, (id, _))| id).collect();
        ids.iter().for_each(|id| {
            self.close(*id, now);
        });
        ids
    }

    /// The folder as the watcher resolved it (`/private/var`, a symlink's target), the form events carry.
    pub fn set_cwd(&mut self, id: WindowId, cwd: PathBuf) {
        if let Some(window) = self.windows.iter_mut().find(|w| w.id == id) {
            window.cwd = cwd;
        }
    }

    pub fn all(&self) -> &[AgentWindow] {
        &self.windows
    }

    pub fn get(&self, id: WindowId) -> Option<&AgentWindow> {
        self.windows.iter().find(|w| w.id == id)
    }

    fn close(&mut self, id: WindowId, now: SystemTime) -> WindowId {
        if let Some(window) = self.windows.iter_mut().find(|w| w.id == id) {
            window.active_until = Some(now);
        }
        id
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MINUTE: Duration = Duration::from_secs(60);

    /// 10:00 on an arbitrary day, plus `minutes`.
    fn at(minutes: u64) -> SystemTime {
        SystemTime::UNIX_EPOCH + Duration::from_secs(36_000 + minutes * 60)
    }

    fn window(id: u64, cwd: &str, started: SystemTime, active_until: Option<SystemTime>) -> AgentWindow {
        AgentWindow { id: WindowId(id), agent: "Claude Code", cwd: cwd.into(), started, active_until }
    }

    #[test]
    fn only_changes_inside_the_folder_and_within_the_active_period_plus_grace_are_attributed() {
        let windows = [window(1, "/p", at(0), Some(at(5)))];
        assert_eq!(attribute(Path::new("/p/src/a.rs"), at(3), &windows), Some(WindowId(1)));
        assert_eq!(attribute(Path::new("/p/src/b.rs"), at(9), &windows), None, "after the window");
        assert_eq!(attribute(Path::new("/p/a.rs"), at(5) + GRACE, &windows), Some(WindowId(1)), "the grace's last moment");
        assert_eq!(attribute(Path::new("/p/a.rs"), at(5) + GRACE + Duration::from_millis(1), &windows), None);
        assert_eq!(attribute(Path::new("/p/a.rs"), at(0) - Duration::from_millis(1), &windows), None, "before the start");
        assert_eq!(attribute(Path::new("/q/a.rs"), at(3), &windows), None, "outside the folder");
        assert_eq!(attribute(Path::new("/pq/a.rs"), at(3), &windows), None, "a sibling sharing the name's start");
        assert_eq!(attribute(Path::new("/p"), at(3), &windows), None, "the folder itself");
    }

    #[test]
    fn a_window_still_active_has_no_end_and_a_finished_one_ends_after_grace() {
        let active = [window(1, "/p", at(0), None)];
        assert_eq!(attribute(Path::new("/p/a.rs"), at(600), &active), Some(WindowId(1)));
        let finished = [window(1, "/p", at(0), Some(at(1)))];
        assert_eq!(attribute(Path::new("/p/a.rs"), at(1) + GRACE + Duration::from_secs(1), &finished), None);
    }

    #[test]
    fn a_run_has_ended_before_a_time_only_past_its_end_plus_grace_and_an_active_one_never() {
        let finished = window(1, "/p", at(0), Some(at(5)));
        assert!(!finished.ended_before(at(3)), "during the run");
        assert!(!finished.ended_before(at(5) + GRACE), "the grace's last moment");
        assert!(finished.ended_before(at(5) + GRACE + Duration::from_millis(1)));
        assert!(!window(1, "/p", at(0), None).ended_before(at(600)), "still active");
    }

    #[test]
    fn the_deepest_folder_wins_and_a_tie_goes_to_the_latest_start() {
        let windows = [window(1, "/p", at(0), None), window(2, "/p/sub", at(1), None), window(3, "/p/sub", at(2), None)];
        assert_eq!(attribute(Path::new("/p/sub/x"), at(3), &windows), Some(WindowId(3)));
        assert_eq!(attribute(Path::new("/p/sub/x"), at(1), &windows), Some(WindowId(2)), "the later one had not started");
        assert_eq!(attribute(Path::new("/p/other/x"), at(3), &windows), Some(WindowId(1)));
    }

    #[test]
    fn ignored_names_count_below_the_working_folder_only() {
        let windows = [window(1, "/p", at(0), None)];
        for path in ["/p/.git/index", "/p/web/node_modules/x/y.js", "/p/target/debug/app", "/p/src/.DS_Store"] {
            assert_eq!(attribute(Path::new(path), at(1), &windows), None, "{path}");
        }
        assert_eq!(attribute(Path::new("/p/src/target.rs"), at(1), &windows), Some(WindowId(1)), "a name, not a component");
        for temp in ["/p/.wayfold-tmp-7-0", "/p/src/.wayfold-tmp-7-1/inner.rs"] {
            assert_eq!(attribute(Path::new(temp), at(1), &windows), None, "WayFold's temporary copy {temp}");
        }
        let inside_target = [window(1, "/work/target/app", at(0), None)];
        assert_eq!(attribute(Path::new("/work/target/app/main.rs"), at(1), &inside_target), Some(WindowId(1)));
        // A deeper window whose folder is the ignored one itself still sees its files.
        let nested = [window(1, "/p", at(0), None), window(2, "/p/target", at(0), None)];
        assert_eq!(attribute(Path::new("/p/target/notes.md"), at(1), &nested), Some(WindowId(2)));
    }

    #[test]
    fn the_log_keeps_the_last_change_per_path_newest_first_and_moves_it_to_its_last_window() {
        let mut log = ChangeLog::default();
        log.record("/p/a".into(), at(1), ChangeKind::Changed, WindowId(1));
        log.record("/p/b".into(), at(2), ChangeKind::Changed, WindowId(1));
        log.record("/p/a".into(), at(3), ChangeKind::Removed, WindowId(1));
        let shown: Vec<_> = log.changes_of(WindowId(1)).into_iter().map(|(p, c)| (p.to_owned(), c.kind)).collect();
        assert_eq!(shown, [(PathBuf::from("/p/a"), ChangeKind::Removed), (PathBuf::from("/p/b"), ChangeKind::Changed)]);

        log.record("/p/b".into(), at(4), ChangeKind::Changed, WindowId(2));
        assert_eq!(log.changes_of(WindowId(1)).len(), 1);
        assert_eq!(log.get(Path::new("/p/b")).map(|c| (c.window, c.at)), Some((WindowId(2), at(4))));

        log.clear();
        assert!(log.get(Path::new("/p/a")).is_none());
        assert!(log.changes_of(WindowId(1)).is_empty());
    }

    #[test]
    fn a_new_file_stays_new_vanishes_when_removed_again_and_a_rewrite_counts_as_changed() {
        let mut log = ChangeLog::default();
        log.record("/p/new".into(), at(1), ChangeKind::New, WindowId(1));
        log.record("/p/new".into(), at(2), ChangeKind::Changed, WindowId(1));
        assert_eq!(log.get(Path::new("/p/new")).map(|c| c.kind), Some(ChangeKind::New));

        log.record("/p/new".into(), at(3), ChangeKind::Removed, WindowId(1));
        assert!(log.get(Path::new("/p/new")).is_none(), "came and went within the window");
        assert!(log.changes_of(WindowId(1)).is_empty());

        log.record("/p/saved".into(), at(4), ChangeKind::Removed, WindowId(1));
        log.record("/p/saved".into(), at(4), ChangeKind::New, WindowId(1));
        assert_eq!(log.get(Path::new("/p/saved")).map(|c| c.kind), Some(ChangeKind::Changed));

        log.record("/p/old".into(), at(5), ChangeKind::Changed, WindowId(1));
        log.record("/p/old".into(), at(6), ChangeKind::New, WindowId(1));
        assert_eq!(log.get(Path::new("/p/old")).map(|c| c.kind), Some(ChangeKind::Changed), "changed stays changed");
    }

    #[test]
    fn a_gone_folder_drops_the_new_paths_below_it_but_keeps_other_kinds_and_siblings() {
        let mut log = ChangeLog::default();
        log.record("/p/dir/a".into(), at(1), ChangeKind::New, WindowId(1));
        log.record("/p/dir/sub/b".into(), at(1), ChangeKind::New, WindowId(2));
        log.record("/p/dir/old".into(), at(1), ChangeKind::Changed, WindowId(1));
        log.record("/p/dir".into(), at(1), ChangeKind::New, WindowId(1));
        log.record("/p/dir-2/c".into(), at(1), ChangeKind::New, WindowId(1));
        let version = log.version();

        log.drop_new_below(&HashSet::from([PathBuf::from("/p/dir")]));
        let left: Vec<_> = log.changes_of(WindowId(1)).into_iter().map(|(p, _)| p.to_str().unwrap().to_owned()).collect();
        assert_eq!(
            left,
            ["/p/dir-2/c", "/p/dir", "/p/dir/old"],
            "the folder itself is the caller's, a sibling sharing the name's start stays"
        );
        assert!(log.changes_of(WindowId(2)).is_empty());
        assert!(log.version() > version);
    }

    #[test]
    fn folders_hold_every_ancestor_of_a_present_path_and_follow_new_records() {
        let mut log = ChangeLog::default();
        log.record("/p/src/x.rs".into(), at(1), ChangeKind::Changed, WindowId(1));
        log.record("/p/src/deep/y.rs".into(), at(1), ChangeKind::New, WindowId(1));
        log.record("/q/gone.rs".into(), at(1), ChangeKind::Removed, WindowId(1));
        let mut folders: Vec<_> = log.folders().iter().map(|f| f.to_str().unwrap().to_owned()).collect();
        folders.sort();
        assert_eq!(folders, ["/", "/p", "/p/src", "/p/src/deep"], "a removal keeps no folder");

        log.record("/q/new.rs".into(), at(2), ChangeKind::New, WindowId(1));
        assert!(log.folders().contains(Path::new("/q")), "a record after the first look counts");
    }

    #[test]
    fn past_the_cap_the_oldest_path_goes_and_only_that_window_is_limited() {
        let mut log = ChangeLog::default();
        log.record("/other/x".into(), at(0), ChangeKind::Changed, WindowId(2));
        for i in 0..MAX_PATHS_PER_WINDOW {
            log.record(PathBuf::from(format!("/p/{i}")), at(1), ChangeKind::Changed, WindowId(1));
        }
        assert!(!log.is_limited(WindowId(1)), "exactly at the cap");
        // A repeat of a kept path does not count twice.
        log.record("/p/0".into(), at(2), ChangeKind::Changed, WindowId(1));
        assert!(!log.is_limited(WindowId(1)));

        log.record("/p/new".into(), at(3), ChangeKind::Changed, WindowId(1));
        assert!(log.is_limited(WindowId(1)));
        assert!(log.get(Path::new("/p/1")).is_none(), "the oldest went");
        assert!(log.get(Path::new("/p/0")).is_some(), "refreshed, so no longer the oldest");
        assert_eq!(log.changes_of(WindowId(1)).len(), MAX_PATHS_PER_WINDOW);
        assert!(!log.is_limited(WindowId(2)));
        assert!(log.get(Path::new("/other/x")).is_some());
    }

    #[test]
    fn sessions_merge_the_periods_of_one_agent_and_folder_newest_first_and_skip_those_without_changes() {
        let windows = [
            window(1, "/p", at(0), Some(at(5))),
            window(2, "/q", at(6), Some(at(7))),
            window(3, "/p", at(8), None),
            AgentWindow { agent: "Codex", ..window(4, "/p", at(2), None) },
            window(5, "/idle", at(9), None),
        ];
        let mut log = ChangeLog::default();
        log.record("/p/a".into(), at(1), ChangeKind::New, WindowId(1));
        log.record("/q/b".into(), at(6), ChangeKind::Changed, WindowId(2));
        log.record("/p/c".into(), at(9), ChangeKind::Removed, WindowId(3));
        log.record("/p/d".into(), at(3), ChangeKind::Changed, WindowId(4));

        let found = sessions(&windows, &log);
        let heads: Vec<_> = found.iter().map(|s| (s.agent, s.cwd.to_str().unwrap(), s.started)).collect();
        assert_eq!(heads, [("Claude Code", "/p", at(0)), ("Claude Code", "/q", at(6)), ("Codex", "/p", at(2))], "by latest start");
        let paths: Vec<_> = found[0].changes.iter().map(|(p, c)| (p.to_str().unwrap(), c.kind)).collect();
        assert_eq!(paths, [("/p/c", ChangeKind::Removed), ("/p/a", ChangeKind::New)], "both periods, newest first");
        assert!(found.iter().all(|s| !s.limited));
    }

    #[test]
    fn own_operations_cover_their_paths_and_children_for_three_seconds_either_way() {
        let mut own = OwnOperations::default();
        let t = at(0);
        own.touch("/p/copied".into(), t);
        assert!(own.covers(Path::new("/p/copied"), t + OWN_OPERATION_FOR));
        assert!(own.covers(Path::new("/p/copied/inner/file"), t - Duration::from_secs(1)), "events may come first");
        assert!(!own.covers(Path::new("/p/copied"), t + OWN_OPERATION_FOR + Duration::from_millis(1)));
        assert!(!own.covers(Path::new("/p/copied-too"), t), "a sibling sharing the name's start");
        assert!(!own.covers(Path::new("/p/other"), t));

        own.touch("/p/later".into(), t + MINUTE);
        assert_eq!(own.touched.len(), 1, "touching drops stale paths");
        own.touch("/p/later".into(), t + MINUTE + OWN_OPERATION_FOR);
        assert_eq!(own.touched.len(), 1, "a repeat is no duplicate");
        assert!(own.covers(Path::new("/p/later"), t + MINUTE + OWN_OPERATION_FOR * 2), "a repeat refreshes the time");
    }

    fn session(cwd: &str, active: bool) -> AgentSession {
        AgentSession { agent: "Claude Code", cwd: cwd.into(), active }
    }

    #[test]
    fn a_window_opens_while_the_agent_is_active_and_closes_when_it_stops_goes_or_moves() {
        let mut windows = AgentWindows::default();
        assert_eq!(windows.update(7, Some(&session("/p", false)), at(0)), Transition::default(), "ready: no window");

        let opened = windows.update(7, Some(&session("/p", true)), at(1));
        assert_eq!(opened, Transition { closed: None, opened: Some(WindowId(0)) });
        assert_eq!(windows.update(7, Some(&session("/p", true)), at(2)), Transition::default(), "still the same period");

        let finished = windows.update(7, Some(&session("/p", false)), at(3));
        assert_eq!(finished, Transition { closed: Some(WindowId(0)), opened: None });
        assert_eq!(windows.all()[0].active_until, Some(at(3)));

        windows.update(7, Some(&session("/p", true)), at(4));
        let moved = windows.update(7, Some(&session("/p/sub", true)), at(5));
        assert_eq!(moved, Transition { closed: Some(WindowId(1)), opened: Some(WindowId(2)) });
        assert_eq!(windows.update(7, None, at(6)), Transition { closed: Some(WindowId(2)), opened: None }, "the agent went");
        assert_eq!(windows.update(7, None, at(7)), Transition::default());

        let started: Vec<_> = windows.all().iter().map(|w| (w.cwd.clone(), w.started, w.active_until)).collect();
        assert_eq!(started[1..], [(PathBuf::from("/p"), at(4), Some(at(5))), (PathBuf::from("/p/sub"), at(5), Some(at(6)))]);
    }

    #[test]
    fn a_resolved_folder_keeps_the_window_open_and_closing_all_ends_every_open_one() {
        let mut windows = AgentWindows::default();
        windows.update(1, Some(&session("/var/p", true)), at(0));
        windows.update(2, Some(&session("/q", true)), at(0));
        windows.set_cwd(WindowId(0), "/private/var/p".into());
        assert_eq!(windows.update(1, Some(&session("/var/p", true)), at(1)), Transition::default(), "compared as the process gave it");

        let mut closed = windows.close_all(at(2));
        closed.sort();
        assert_eq!(closed, [WindowId(0), WindowId(1)]);
        assert!(windows.all().iter().all(|w| w.active_until == Some(at(2))));
        assert_eq!(windows.update(1, Some(&session("/var/p", true)), at(3)).opened, Some(WindowId(2)), "a fresh period afterwards");
    }

    #[test]
    fn the_home_folder_and_its_ancestors_are_too_broad() {
        let home = Path::new("/Users/u");
        assert!(too_broad(Path::new("/"), home));
        assert!(too_broad(Path::new("/Users"), home), "an ancestor of home");
        assert!(too_broad(Path::new("/Users/u"), home));
        assert!(too_broad(Path::new("/private/var/h"), Path::new("/var/h")), "the same folder spelled the resolved way");
        assert!(!too_broad(Path::new("/Users/u/code"), home));
        assert!(!too_broad(Path::new("/Users/other"), home), "a sibling of home");
    }

    #[test]
    fn sticky_flags_never_hide_a_deletion_nor_make_an_old_file_new() {
        let started = at(10);
        let seen = |created, removed, exists, born| Observed { created, removed, exists, born };
        assert_eq!(change_kind(seen(true, false, true, Some(at(11))), started), Some(ChangeKind::New));
        assert_eq!(change_kind(seen(true, false, true, Some(at(1))), started), Some(ChangeKind::Changed), "a stale created flag");
        assert_eq!(change_kind(seen(true, false, true, None), started), Some(ChangeKind::New), "birth time unknown");
        assert_eq!(change_kind(seen(false, false, true, Some(at(11))), started), Some(ChangeKind::Changed), "renamed over a file");
        assert_eq!(change_kind(seen(true, true, false, None), started), Some(ChangeKind::Removed), "an existing file deleted");
        assert_eq!(change_kind(seen(false, false, false, None), started), Some(ChangeKind::Removed), "moved away");
        assert_eq!(change_kind(seen(true, false, false, None), started), None, "a temporary file renamed away");
    }

    #[test]
    fn an_existing_file_deleted_while_the_agent_ran_stays_removed() {
        // FSEvents reports the delete with a stale created flag in the same batch.
        let started = at(0);
        let mut log = ChangeLog::default();
        let deleted = Observed { created: true, removed: true, exists: false, born: None };
        let kind = change_kind(deleted, started).expect("a change");
        log.record("/p/old.rs".into(), at(1), kind, WindowId(1));
        assert_eq!(log.get(Path::new("/p/old.rs")).map(|c| c.kind), Some(ChangeKind::Removed));
    }
}
