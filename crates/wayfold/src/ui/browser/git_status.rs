//! NW-07: git status badges of the visible folders, one throttled `git status` per repository (the rules
//! are in `wayfold_core::git::RepoStatus`). Runs on the git pool, never for network paths; the UI thread
//! only swaps maps. Also the one repository detector, which feeds NW-02's branch too.

use crate::app::settings_model::Settings;
use crate::ui::shell::workspace::{CancelGuard, Workspace};
use gpui_kit::*;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use wayfold_core::git::{self, Badge, FolderBadges, Head, Repo, RepoStatus, StatusError, Step};
use wayfold_core::pool::{self, CancelToken};

type Badges = Result<HashMap<PathBuf, FolderBadges>, StatusError>;

#[derive(Default)]
pub(crate) struct GitStatusCache {
    /// Folder of `Workspace::git_dirs` -> its repository (`None` outside one), once detected.
    repos: HashMap<PathBuf, Option<Repo>>,
    /// Folders being detected; `true` when another detection was asked for meanwhile.
    detecting: HashMap<PathBuf, bool>,
    /// By repository root. Dropping one drops its driver, which stops a running `git status`.
    runs: HashMap<PathBuf, RepoRun>,
}

struct RepoRun {
    status: RepoStatus,
    driver: Option<Task<()>>,
}

impl GitStatusCache {
    /// Forgets folders no longer in `dirs` and stops the repositories none of them lies in. A run outlives a
    /// move to another of its folders, whose repository is not detected yet.
    pub(crate) fn retain_visible(&mut self, dirs: &HashSet<PathBuf>) {
        self.repos.retain(|dir, _| dirs.contains(dir));
        self.runs.retain(|root, run| {
            run.status.retain_folders(|dir| dirs.contains(dir));
            dirs.iter().any(|dir| dir.starts_with(root))
        });
    }

    pub(crate) fn folder(&self, dir: &Path) -> Option<&FolderBadges> {
        let root = &self.repos.get(dir)?.as_ref()?.root;
        self.runs.get(root)?.status.folders().get(dir)
    }

    /// The badge of a row: its own, its folder's aggregate, or `?` inside an untracked folder. `None` while
    /// its folder's first run is pending, outside repositories and with the setting off (no runs then).
    pub(crate) fn badge(&self, path: &Path) -> Option<Badge> {
        let badges = self.folder(path.parent()?)?;
        if badges.inside_untracked {
            return Some(Badge::Untracked);
        }
        badges.children.get(path.file_name()?).copied()
    }

    #[cfg(test)]
    pub(crate) fn has_run(&self, root: &Path) -> bool {
        self.runs.contains_key(root)
    }

    #[cfg(test)]
    pub(crate) fn is_detecting(&self) -> bool {
        !self.detecting.is_empty()
    }

    /// Repositories with a changed path under one of `changed`'s folders. Paths inside the git directory do
    /// not count: a status run never changes the worktree, so its own writes start no run.
    fn touched(&self, changed: &HashMap<PathBuf, HashSet<PathBuf>>) -> Vec<Repo> {
        let mut touched: Vec<Repo> = Vec::new();
        for (dir, children) in changed {
            let Some(Some(repo)) = self.repos.get(dir) else { continue };
            if !touched.contains(repo) && children.iter().any(|child| !child.starts_with(&repo.git_dir)) {
                touched.push(repo.clone());
            }
        }
        touched
    }

    fn dirs_of(&self, root: &Path) -> Vec<PathBuf> {
        self.repos.iter().filter(|(_, repo)| repo.as_ref().is_some_and(|r| r.root == root)).map(|(dir, _)| dir.clone()).collect()
    }
}

impl Workspace {
    /// Detects the folders of `git_dirs` not known yet (or that waited for their tab's location to resolve,
    /// see `may_watch`) and shown folders whose branch was never read.
    pub(crate) fn detect_new_git_repos(&mut self, cx: &mut Context<Self>) {
        let shown = self.shown_dirs();
        let cache = &self.git_status;
        let new: Vec<PathBuf> = self
            .git_dirs()
            .into_iter()
            .filter(|dir| !cache.detecting.contains_key(dir))
            .filter(|dir| !cache.repos.contains_key(dir) || shown.contains(dir) && !self.git.contains_key(dir))
            .collect();
        for dir in new {
            self.detect_git(dir, cx);
        }
    }

    /// Window activation: re-reads the branches, looks for a `git init` in folders outside a repository and
    /// requests one status run per known repository.
    pub(crate) fn recheck_git(&mut self, cx: &mut Context<Self>) {
        let shown = self.shown_dirs();
        let again: Vec<PathBuf> =
            self.git_dirs().into_iter().filter(|dir| shown.contains(dir) || matches!(self.git_status.repos.get(dir), Some(None))).collect();
        for dir in again {
            self.detect_git(dir, cx);
        }
        self.request_all_git_status(cx);
    }

    /// One status run per known repository (activation, ⌘R, the setting turned on).
    pub(crate) fn request_all_git_status(&mut self, cx: &mut Context<Self>) {
        let mut roots = HashSet::new();
        let repos: Vec<Repo> = self.git_status.repos.values().flatten().filter(|repo| roots.insert(repo.root.clone())).cloned().collect();
        for repo in repos {
            self.request_git_status(repo, cx);
        }
    }

    /// The one git detector (NW-01): finds the repository and HEAD of a folder of `git_dirs` (callers check)
    /// on the local pool, fills a shown folder's branch (NW-02) and requests a status run when the folder's
    /// repository is new or changed. Asked again while running, it runs once more, so no older answer wins.
    pub(crate) fn detect_git(&mut self, dir: PathBuf, cx: &mut Context<Self>) {
        if !self.may_watch(&dir) {
            return;
        }
        if let Some(again) = self.git_status.detecting.get_mut(&dir) {
            *again = true;
            return;
        }
        self.git_status.detecting.insert(dir.clone(), false);
        cx.spawn(async move |this, cx| {
            let probe = dir.clone();
            let found = pool::local()
                .run(move || {
                    let repo = git::find_repo(&probe);
                    let head = repo.as_ref().and_then(git::head);
                    (repo, head)
                })
                .await;
            this.update(cx, |w, cx| {
                let again = w.git_status.detecting.remove(&dir).unwrap_or(false);
                if let Some((repo, head)) = found {
                    w.store_git(&dir, repo, head, cx);
                }
                if again && w.git_dirs().contains(&dir) {
                    w.detect_git(dir, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    fn store_git(&mut self, dir: &Path, repo: Option<Repo>, head: Option<Head>, cx: &mut Context<Self>) {
        // Redraw only when the footer changes: a first "no repository" shows nothing new.
        if self.shown_dirs().iter().any(|shown| shown == dir) && self.git.insert(dir.to_path_buf(), head.clone()).flatten() != head {
            cx.notify();
        }
        if !self.git_dirs().contains(dir) {
            return;
        }
        let previous = self.git_status.repos.insert(dir.to_path_buf(), repo.clone()).flatten();
        if let Some(repo) = repo
            && previous.as_ref() != Some(&repo)
        {
            self.request_git_status(repo, cx);
        }
    }

    /// Watcher events: requests the status of each repository with a changed path in a visible folder.
    /// Paths inside a git directory request nothing.
    pub(crate) fn request_git_status_after_events(&mut self, changed: &HashMap<PathBuf, HashSet<PathBuf>>, cx: &mut Context<Self>) {
        for repo in self.git_status.touched(changed) {
            self.request_git_status(repo, cx);
        }
    }

    /// Settings change: turned off, drops every run (stopping a running `git status`) and so every badge;
    /// turned on, requests the known repositories. Runs exist only while the setting is on.
    pub(crate) fn sync_git_status(&mut self, cx: &mut Context<Self>) {
        if cx.global::<Settings>().show_git_status {
            if self.git_status.runs.is_empty() {
                self.request_all_git_status(cx);
            }
        } else if !self.git_status.runs.is_empty() {
            self.git_status.runs.clear();
            cx.notify();
        }
    }

    fn request_git_status(&mut self, repo: Repo, cx: &mut Context<Self>) {
        if !cx.global::<Settings>().show_git_status {
            return;
        }
        let now = cx.background_executor().now();
        let run = self.git_status.runs.entry(repo.root.clone()).or_insert_with(|| RepoRun { status: RepoStatus::default(), driver: None });
        let step = run.status.request(now);
        if step != Step::Idle {
            run.driver = Some(Self::drive_git_status(repo, step, cx));
        }
    }

    /// Follows the steps of one repository until it is idle: waits, runs `git status` on the git pool,
    /// stores the badges. Dropped with its `RepoRun`, which cancels the run.
    fn drive_git_status(repo: Repo, first: Step, cx: &mut Context<Self>) -> Task<()> {
        cx.spawn(async move |this, cx| {
            let mut step = first;
            loop {
                let next = match step {
                    Step::Idle => return,
                    Step::Wait(wait) => {
                        cx.background_executor().timer(wait).await;
                        this.update(cx, |w, cx| {
                            let now = cx.background_executor().now();
                            w.git_status.runs.get_mut(&repo.root).map(|run| run.status.wake(now))
                        })
                    }
                    Step::Start => {
                        let cancel = CancelToken::new();
                        let _guard = CancelGuard(cancel.clone());
                        let Ok(job) = this.update(cx, |w, _| {
                            let dirs = w.git_status.dirs_of(&repo.root);
                            (!dirs.is_empty()).then(|| status_job(repo.clone(), dirs, cancel))
                        }) else {
                            return;
                        };
                        // No folder of the repository is shown any more: nothing to badge, so git never starts.
                        let badges = match job {
                            Some(job) => pool::git().run(job).await.unwrap_or(Err(StatusError::Failed)),
                            None => Ok(HashMap::new()),
                        };
                        this.update(cx, |w, cx| w.finish_git_status(&repo.root, badges, cx))
                    }
                };
                let Ok(Some(next)) = next else { return };
                step = next;
            }
        })
    }

    /// Stores a run's badges of the folders still in the repository; redraws only when they changed.
    fn finish_git_status(&mut self, root: &Path, mut badges: Badges, cx: &mut Context<Self>) -> Option<Step> {
        let repos = &self.git_status.repos;
        if let Ok(folders) = &mut badges {
            folders.retain(|dir, _| matches!(repos.get(dir), Some(Some(repo)) if repo.root == root));
        }
        let now = cx.background_executor().now();
        let run = self.git_status.runs.get_mut(root)?;
        if badges.as_ref().is_ok_and(|folders| folders != run.status.folders()) {
            cx.notify();
        }
        Some(run.status.finished(now, badges))
    }
}

#[cfg(not(test))]
fn status_job(repo: Repo, dirs: Vec<PathBuf>, cancel: CancelToken) -> impl FnOnce() -> Badges + Send + 'static {
    move || git::run_status(&repo, &cancel, git::RUN_TIMEOUT).map(|out| badges_of(&out, &repo, &dirs))
}

/// Tests never start git: a run returns `TEST_GIT_STATUS` and counts in `TEST_GIT_RUNS`.
#[cfg(test)]
fn status_job(repo: Repo, dirs: Vec<PathBuf>, _: CancelToken) -> impl FnOnce() -> Badges + Send + 'static {
    TEST_GIT_RUNS.set(TEST_GIT_RUNS.get() + 1);
    let out = TEST_GIT_STATUS.with_borrow(Clone::clone);
    move || out.map(|out| badges_of(&out, &repo, &dirs))
}

fn badges_of(out: &[u8], repo: &Repo, dirs: &[PathBuf]) -> HashMap<PathBuf, FolderBadges> {
    git::folder_badges(&git::StatusMap::new(git::parse_status(out)), &repo.root, dirs)
}

#[cfg(test)]
thread_local! {
    /// The raw `git status --porcelain=v1 -z` output each run returns.
    pub(crate) static TEST_GIT_STATUS: std::cell::RefCell<Result<Vec<u8>, StatusError>> = const { std::cell::RefCell::new(Ok(Vec::new())) };
    pub(crate) static TEST_GIT_RUNS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}
