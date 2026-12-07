//! NW-07: the status state of one repository. At most one `git status` runs at a time; requests during a run
//! coalesce into one follow-up that starts `max(1 s, 2 × last run)` after the last start. A failed run keeps
//! the old badges; after a timeout the next run waits 30 s. Pure: the caller passes the time and runs git.

use super::{Badge, StatusError, StatusMap};
use std::collections::HashMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// How long one `git status` may take.
pub const RUN_TIMEOUT: Duration = Duration::from_secs(10);
const MIN_GAP: Duration = Duration::from_secs(1);
const WAIT_AFTER_TIMEOUT: Duration = Duration::from_secs(30);

/// The badges of one shown folder, so a row lookup is one hash read.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FolderBadges {
    pub children: HashMap<OsString, Badge>,
    /// The folder lies inside an untracked one: every row is untracked.
    pub inside_untracked: bool,
}

/// The badges of each of `dirs` (inside the repository at `root`) from one parsed status.
pub fn folder_badges(map: &StatusMap, root: &Path, dirs: &[PathBuf]) -> HashMap<PathBuf, FolderBadges> {
    dirs.iter()
        .filter_map(|dir| {
            let rel = dir.strip_prefix(root).ok()?;
            let inside_untracked = map.in_untracked(rel);
            let children = if inside_untracked { HashMap::new() } else { map.children_of(rel) };
            Some((dir.clone(), FolderBadges { children, inside_untracked }))
        })
        .collect()
}

/// What the caller does next for a repository.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    /// Start a run now, then report it with [`RepoStatus::finished`].
    Start,
    /// Wait this long, then call [`RepoStatus::wake`].
    Wait(Duration),
    /// Nothing: no change is pending, or a run or wait already is.
    Idle,
}

#[derive(Debug, Default)]
pub struct RepoStatus {
    folders: HashMap<PathBuf, FolderBadges>,
    running: bool,
    dirty: bool,
    waiting: bool,
    last_start: Option<Instant>,
    gap: Duration,
}

impl RepoStatus {
    /// Something in the repository may have changed.
    pub fn request(&mut self, now: Instant) -> Step {
        self.dirty = true;
        self.next(now)
    }

    /// The wait of a [`Step::Wait`] is over.
    pub fn wake(&mut self, now: Instant) -> Step {
        self.waiting = false;
        self.next(now)
    }

    /// The started run ended; its badges replace the old ones only when it succeeded.
    pub fn finished(&mut self, now: Instant, result: Result<HashMap<PathBuf, FolderBadges>, StatusError>) -> Step {
        self.running = false;
        let took = self.last_start.map_or(Duration::ZERO, |start| now.saturating_duration_since(start));
        self.gap = if matches!(result, Err(StatusError::Timeout)) { took + WAIT_AFTER_TIMEOUT } else { MIN_GAP.max(took * 2) };
        if let Ok(folders) = result {
            self.folders = folders;
        }
        self.next(now)
    }

    pub fn folders(&self) -> &HashMap<PathBuf, FolderBadges> {
        &self.folders
    }

    pub fn retain_folders(&mut self, mut keep: impl FnMut(&Path) -> bool) {
        self.folders.retain(|dir, _| keep(dir));
    }

    fn next(&mut self, now: Instant) -> Step {
        if self.running || self.waiting || !self.dirty {
            return Step::Idle;
        }
        let due = self.last_start.map_or(now, |start| start + self.gap);
        if due > now {
            self.waiting = true;
            return Step::Wait(due - now);
        }
        self.running = true;
        self.dirty = false;
        self.last_start = Some(now);
        Step::Start
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SEC: Duration = Duration::from_secs(1);

    fn badges(name: &str) -> HashMap<PathBuf, FolderBadges> {
        let children = HashMap::from([(OsString::from(name), Badge::Modified)]);
        HashMap::from([(PathBuf::from("/r"), FolderBadges { children, inside_untracked: false })])
    }

    #[test]
    fn requests_during_a_run_coalesce_into_one_follow_up_after_the_gap() {
        let (mut status, t0) = (RepoStatus::default(), Instant::now());
        assert_eq!(status.request(t0), Step::Start);
        for i in 1..=20 {
            assert_eq!(status.request(t0 + i * Duration::from_millis(10)), Step::Idle, "request {i} only marks dirty");
        }
        let ended = t0 + Duration::from_millis(300);
        assert_eq!(status.finished(ended, Ok(badges("a"))), Step::Wait(t0 + SEC - ended), "one follow-up, 1 s after the start");
        assert_eq!(status.request(ended), Step::Idle, "a request while waiting adds nothing");
        assert_eq!(status.wake(t0 + SEC), Step::Start);
        assert_eq!(status.finished(t0 + SEC, Ok(badges("b"))), Step::Idle, "nothing pending after the follow-up");
    }

    #[test]
    fn a_finished_run_without_requests_starts_nothing() {
        let (mut status, t0) = (RepoStatus::default(), Instant::now());
        assert_eq!(status.request(t0), Step::Start);
        assert_eq!(status.finished(t0 + SEC, Ok(badges("a"))), Step::Idle);
        assert_eq!(status.request(t0 + 3 * SEC), Step::Start, "past the gap a request starts at once");
    }

    #[test]
    fn the_gap_is_twice_the_last_run_when_that_is_over_half_a_second() {
        let (mut status, t0) = (RepoStatus::default(), Instant::now());
        status.request(t0);
        let ended = t0 + 3 * SEC;
        assert_eq!(status.finished(ended, Ok(badges("a"))), Step::Idle);
        assert_eq!(status.request(ended), Step::Wait(3 * SEC), "next start 6 s after the last start");
        assert_eq!(status.wake(t0 + 6 * SEC), Step::Start);
    }

    #[test]
    fn a_timeout_keeps_the_old_badges_and_waits_30_s() {
        let (mut status, t0) = (RepoStatus::default(), Instant::now());
        status.request(t0);
        status.finished(t0 + SEC, Ok(badges("old")));
        let start = t0 + 2 * SEC;
        assert_eq!(status.request(start), Step::Start);
        status.request(start + SEC);
        let ended = start + RUN_TIMEOUT;
        assert_eq!(status.finished(ended, Err(StatusError::Timeout)), Step::Wait(WAIT_AFTER_TIMEOUT));
        assert_eq!(status.folders(), &badges("old"));
    }

    #[test]
    fn a_failed_run_keeps_the_old_badges() {
        let (mut status, t0) = (RepoStatus::default(), Instant::now());
        status.request(t0);
        status.finished(t0, Ok(badges("old")));
        status.request(t0 + SEC);
        assert_eq!(status.finished(t0 + SEC, Err(StatusError::Failed)), Step::Idle);
        assert_eq!(status.folders(), &badges("old"));
    }

    #[test]
    fn folder_badges_mark_rows_inside_an_untracked_folder_and_skip_folders_outside_the_root() {
        let map = StatusMap::new(vec![(PathBuf::from("src/main.rs"), Badge::Modified), (PathBuf::from("new/"), Badge::Untracked)]);
        let root = Path::new("/r");
        let dirs = [root.to_path_buf(), root.join("new/deep"), PathBuf::from("/elsewhere")];
        let got = folder_badges(&map, root, &dirs);
        assert_eq!(got.len(), 2, "a folder outside the root gets no entry");
        let top = &got[root];
        assert_eq!(top.children.get(OsString::from("src").as_os_str()), Some(&Badge::Modified));
        assert_eq!(top.children.get(OsString::from("new").as_os_str()), Some(&Badge::Untracked));
        assert!(got[&root.join("new/deep")].inside_untracked);
    }
}
