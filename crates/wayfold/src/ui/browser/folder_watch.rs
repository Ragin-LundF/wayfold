//! Keeps visible folder listings current (T-289): FSEvents watches with incremental patches, plus
//! mtime checks as safety nets: of every visible folder on window activation, of unwatched ones every 3 s.

use crate::ui::shell::workspace::Workspace;
use gpui_kit::*;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};
use wayfold_core::fs::{Entry, stat_entry};

pub(crate) type FsEvents = Vec<notify::Result<notify::Event>>;

/// More changed children than this in one folder reload it instead of patching.
const MAX_PATCH_PATHS: usize = 64;
const POLL_INTERVAL: Duration = Duration::from_secs(3);

#[derive(Default)]
pub(crate) struct FolderWatch {
    watcher: Option<notify::RecommendedWatcher>,
    /// Watched folder as shown -> its canonical path, which is the form FSEvents reports
    /// (`/private/var`, a symlink's target, the on-disk case).
    canonical: HashMap<PathBuf, PathBuf>,
    /// Folders with a patch in flight; another one could land out of order, so they reload instead.
    patching: HashSet<PathBuf>,
    /// Folders whose modification time is being read.
    checking: HashSet<PathBuf>,
}

impl FolderWatch {
    pub(crate) fn with_watcher(watcher: notify::RecommendedWatcher) -> Self {
        Self { watcher: Some(watcher), ..Self::default() }
    }

    /// `path` spelled as FSEvents reports it, through the deepest watched folder it lies in.
    // shortcut: only watched (shown) folders are known resolved; a path elsewhere keeps its spelling, so an own
    // operation there through a symlink or `/var` is not matched. Resolve on a pool thread if that is reported.
    pub(crate) fn canonical_form(&self, path: &Path) -> PathBuf {
        let deepest =
            self.canonical.iter().filter(|(shown, _)| path.starts_with(shown)).max_by_key(|(shown, _)| shown.components().count());
        let Some((shown, canonical)) = deepest else { return path.to_path_buf() };
        match path.strip_prefix(shown) {
            Ok(rest) if !rest.as_os_str().is_empty() => canonical.join(rest),
            _ => canonical.clone(),
        }
    }

    #[cfg(test)]
    pub(crate) fn is_idle(&self) -> bool {
        self.patching.is_empty() && self.checking.is_empty()
    }
}

impl Workspace {
    pub(crate) fn update_watches(&mut self, dirs: &HashSet<PathBuf>) {
        use notify::Watcher as _;
        self.git.retain(|d, _| dirs.contains(d));
        let git_dirs = self.git_dirs();
        self.git_status.retain_visible(&git_dirs);
        let new = dirs.iter().filter(|d| !self.watched.contains(*d) && self.may_watch(d)).cloned().collect::<Vec<_>>();
        let Some(w) = self.folder_watch.watcher.as_mut() else { return };
        // notify gets each canonical folder once: its `unwatch` drops the event filter by canonical path,
        // so unwatching one of two paths to a folder silenced the other one too.
        let canonical = &mut self.folder_watch.canonical;
        for gone in self.watched.difference(dirs).cloned().collect::<Vec<_>>() {
            self.watched.remove(&gone);
            if let Some(c) = canonical.remove(&gone)
                && !canonical.values().any(|other| *other == c)
            {
                let _ = w.unwatch(&c);
            }
        }
        for d in new {
            // Local disk only (see `may_watch`), so this stat on the UI thread is as cheap as `watch`'s own.
            // shortcut: computed once per watch, stale if a symlink on the path is retargeted while
            // shown; re-canonicalize on unmatched events if users report folders that stop updating.
            let c = std::fs::canonicalize(&d).unwrap_or_else(|_| d.clone());
            if canonical.values().any(|other| *other == c) || w.watch(&c, notify::RecursiveMode::NonRecursive).is_ok() {
                canonical.insert(d.clone(), c);
                self.watched.insert(d);
            }
        }
    }

    /// FSEvents watcher; events are coalesced for 150 ms, then handed to `apply_fs_events`.
    pub(crate) fn start_watcher(cx: &mut Context<Self>) -> Option<(notify::RecommendedWatcher, Task<()>)> {
        let (tx, rx) = async_channel::unbounded::<notify::Result<notify::Event>>();
        let watcher = notify::recommended_watcher(move |ev| {
            let _ = tx.send_blocking(ev);
        })
        .ok()?;
        let task = cx.spawn(async move |this, cx| {
            while let Ok(first) = rx.recv().await {
                cx.background_executor().timer(Duration::from_millis(150)).await;
                let mut events = vec![first];
                while let Ok(e) = rx.try_recv() {
                    events.push(e);
                }
                if this.update(cx, |w, cx| w.apply_fs_events(events, cx)).is_err() {
                    return;
                }
            }
        });
        Some((watcher, task))
    }

    /// Patches the listings of visible folders whose children changed; reloads a folder that changed
    /// itself, has many changes or no patchable listing, and every visible folder on a rescan.
    pub(crate) fn apply_fs_events(&mut self, events: FsEvents, cx: &mut Context<Self>) {
        let visible = self.visible_dirs();
        let mut rescan = false;
        let mut reload = HashSet::new();
        let mut changed: HashMap<PathBuf, HashSet<PathBuf>> = HashMap::new();
        let shown = self.shown_by_canonical();
        for event in events {
            let Ok(event) = event else {
                rescan = true;
                continue;
            };
            rescan |= event.need_rescan();
            for path in event.paths {
                if let Some(dirs) = shown.get(&path) {
                    reload.extend(dirs.iter().cloned());
                }
                let (Some(parent), Some(name)) = (path.parent(), path.file_name()) else { continue };
                for dir in shown.get(parent).into_iter().flatten() {
                    changed.entry(dir.clone()).or_default().insert(dir.join(name));
                }
            }
        }
        if rescan {
            reload.clone_from(&visible);
        }
        self.request_git_status_after_events(&changed, cx);
        for (dir, children) in changed {
            if !reload.contains(&dir) && (children.len() > MAX_PATCH_PATHS || !self.patch_listing(dir.clone(), children, cx)) {
                reload.insert(dir);
            }
        }
        for dir in reload.intersection(&visible) {
            self.load(dir.clone(), cx);
        }
    }

    fn shown_by_canonical(&self) -> HashMap<PathBuf, Vec<PathBuf>> {
        let mut shown: HashMap<PathBuf, Vec<PathBuf>> = HashMap::new();
        for (dir, canonical) in &self.folder_watch.canonical {
            shown.entry(canonical.clone()).or_default().push(dir.clone());
        }
        shown
    }

    /// Stats `children` of `dir` off the UI thread and patches its listing. False when the listing
    /// cannot be patched (missing, loading, failed, or another patch in flight): reload it then.
    fn patch_listing(&mut self, dir: PathBuf, children: HashSet<PathBuf>, cx: &mut Context<Self>) -> bool {
        let Some(generation) = self.cache.get(&dir).filter(|l| !l.loading && l.error.is_none()).map(|l| l.generation) else {
            return false;
        };
        if !self.folder_watch.patching.insert(dir.clone()) {
            return false;
        }
        let (tx, rx) = async_channel::bounded(1);
        let path = dir.clone();
        self.pool_for(&dir).execute(move || {
            // Read before the children, as a load does, so a later change still shows as a newer mtime.
            let modified = modified_time(&path);
            let changes = children.into_iter().map(|p| {
                let entry = stat_child(&p);
                (p, entry)
            });
            let _ = tx.send_blocking((changes.collect::<Vec<_>>(), modified));
        });
        cx.spawn(async move |this, cx| {
            let stats = rx.recv().await;
            this.update(cx, |w, cx| {
                w.folder_watch.patching.remove(&dir);
                let Ok((changes, modified)) = stats else { return };
                if !w.cache.patch(&dir, generation, changes) {
                    return;
                }
                w.cache.set_modified(&dir, generation, modified);
                if w.reconcile_tabs(&dir) {
                    w.update_watches(&w.visible_dirs());
                }
                w.sync_all_sizes(cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
        true
    }

    /// Unwatched visible folders (network mounts, not yet resolved, `watch` failed) are checked every
    /// `POLL_INTERVAL`; one stat each. The same tick expires "changed recently" marks (NW-37).
    pub(crate) fn poll_unwatched(cx: &mut Context<Self>) -> Task<()> {
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(POLL_INTERVAL).await;
                let checked = this.update(cx, |w, cx| {
                    w.check_modified(false, cx);
                    w.recheck_recent_marks(cx);
                });
                if checked.is_err() {
                    return;
                }
            }
        })
    }

    /// Reloads each visible folder (all, or only unwatched ones) whose modification time differs from
    /// the one read with its listing. Stats run off the UI thread; at most one per folder at a time.
    /// With `watched` it is the safety net for missed events when the window becomes active again.
    pub(crate) fn check_modified(&mut self, watched: bool, cx: &mut Context<Self>) {
        for dir in self.visible_dirs() {
            if watched || !self.watched.contains(&dir) {
                self.check_dir_modified(dir, cx);
            }
        }
    }

    /// Reloads `dir` if its modification time differs from the one read with its cached listing.
    pub(crate) fn check_dir_modified(&mut self, dir: PathBuf, cx: &mut Context<Self>) {
        // A remote folder has no local modification time: it is listed again on demand (⌘R).
        if self.folder_watch.checking.contains(&dir) || wayfold_core::fs::is_virtual(&dir) {
            return;
        }
        let Some((generation, listed)) = self.cache.get(&dir).filter(|l| !l.loading).map(|l| (l.generation, l.modified)) else {
            return;
        };
        self.folder_watch.checking.insert(dir.clone());
        let (tx, rx) = async_channel::bounded(1);
        let path = dir.clone();
        self.pool_for(&dir).execute(move || {
            let _ = tx.send_blocking(modified_time(&path));
        });
        cx.spawn(async move |this, cx| {
            let now = rx.recv().await;
            this.update(cx, |w, cx| {
                w.folder_watch.checking.remove(&dir);
                let same_load = w.cache.get(&dir).is_some_and(|l| l.generation == generation && !l.loading);
                if now.is_ok_and(|now| now != listed) && same_load && w.visible_dirs().contains(&dir) {
                    w.load(dir, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    /// Stops the real FSEvents watcher, so only events a test feeds in change listings.
    #[cfg(test)]
    pub(crate) fn stop_watcher(&mut self) {
        self.folder_watch.watcher = None;
    }
}

/// A folder's own modification time; it changes when an item is added, removed or renamed.
pub(crate) fn modified_time(dir: &Path) -> Option<SystemTime> {
    std::fs::metadata(dir).and_then(|m| m.modified()).ok()
}

/// Fresh entry for a changed child, `None` when it is gone. Other stat errors stay visible, as in a listing.
fn stat_child(path: &Path) -> Option<Entry> {
    match std::fs::symlink_metadata(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        _ => Some(stat_entry(path)),
    }
}
