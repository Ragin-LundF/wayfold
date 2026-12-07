//! Git repository detection (NW-01): finds the repository of a folder and reads its HEAD from files
//! alone, without starting git. File status (NW-06) runs the `git` binary. All functions block, so
//! callers run them on a worker.

use crate::fs::is_network_path;
use crate::platform::wait_or_kill;
use crate::pool::CancelToken;
use std::collections::HashMap;
use std::ffi::{OsStr, OsString};
use std::io::{self, Read};
use std::os::unix::ffi::OsStrExt;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};
use std::sync::{OnceLock, PoisonError, RwLock};
use std::time::{Duration, Instant};

mod status_cache;
pub use status_cache::{FolderBadges, RUN_TIMEOUT, RepoStatus, Step, folder_badges};

const MAX_LEVELS: usize = 64;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Repo {
    /// The working tree root: the folder holding `.git`.
    pub root: PathBuf,
    /// The git directory: `.git` itself, or the folder a `.git` file points to.
    pub git_dir: PathBuf,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Head {
    Branch(String),
    /// The first 7 hex digits of the checked-out commit.
    Detached(String),
}

/// Set in demo mode: no repository above this folder is found.
static CEILING: RwLock<Option<PathBuf>> = RwLock::new(None);

/// Demo mode: `find_repo` never looks above `dir`, so a demo folder inside a checkout shows none of
/// its branch or status. `None` ends it.
pub fn use_ceiling(dir: Option<PathBuf>) {
    *CEILING.write().unwrap_or_else(PoisonError::into_inner) = dir;
}

/// The nearest repository at or above `dir` (and at or below the ceiling); `None` outside any
/// repository, for a broken or unreadable `.git` file, and for network paths (never touched).
pub fn find_repo(dir: &Path) -> Option<Repo> {
    if is_network_path(dir) {
        return None;
    }
    let ceiling = CEILING.read().unwrap_or_else(PoisonError::into_inner);
    let below_ceiling = |root: &&Path| ceiling.as_deref().is_none_or(|top| root.starts_with(top));
    for root in dir.ancestors().take(MAX_LEVELS).take_while(below_ceiling) {
        let dot_git = root.join(".git");
        let Ok(meta) = dot_git.metadata() else { continue };
        let git_dir = if meta.is_dir() { dot_git } else { git_dir_from_file(&dot_git)? };
        return Some(Repo { root: root.to_path_buf(), git_dir });
    }
    None
}

/// A `.git` file of a worktree or submodule: `gitdir: <path>`, relative to the file's folder.
fn git_dir_from_file(dot_git: &Path) -> Option<PathBuf> {
    let text = std::fs::read_to_string(dot_git).ok()?;
    let target = text.lines().next()?.strip_prefix("gitdir:")?.trim();
    if target.is_empty() {
        return None;
    }
    let dir = dot_git.parent()?.join(target);
    dir.is_dir().then_some(dir)
}

/// The checked-out branch or detached commit from `<git_dir>/HEAD`; `None` when unreadable or not understood.
pub fn head(repo: &Repo) -> Option<Head> {
    let text = std::fs::read_to_string(repo.git_dir.join("HEAD")).ok()?;
    parse_head(text.trim())
}

fn parse_head(line: &str) -> Option<Head> {
    if let Some(reference) = line.strip_prefix("ref:") {
        let reference = reference.trim();
        let name = reference.strip_prefix("refs/heads/").or_else(|| reference.rsplit('/').next())?;
        return (!name.is_empty()).then(|| Head::Branch(name.to_string()));
    }
    let is_hash = matches!(line.len(), 40 | 64) && line.bytes().all(|b| b.is_ascii_hexdigit());
    is_hash.then(|| Head::Detached(line[..7].to_string()))
}

/// [`find_repo`] then [`head`].
pub fn head_of(dir: &Path) -> Option<Head> {
    head(&find_repo(dir)?)
}

const HOMEBREW_GITS: [&str; 2] = ["/opt/homebrew/bin/git", "/usr/local/bin/git"];
const COMMAND_LINE_TOOLS_GIT: &str = "/Library/Developer/CommandLineTools/usr/bin/git";
/// Output read at most from one git run; more counts as failed.
const MAX_STATUS_BYTES: usize = 16 << 20;
/// The filter keys a repository's own config can set; `git status` runs them on files it re-reads.
const FILTER_KEYS: &str = r"^filter\..*\.(clean|smudge|process|required)$";

/// The git binary, looked up once; `None` turns status badges off. Never taken from `PATH` or a repository.
pub fn git_binary() -> Option<&'static Path> {
    static GIT: OnceLock<Option<&'static Path>> = OnceLock::new();
    *GIT.get_or_init(|| pick_git(|path| path.is_file()))
}

/// Homebrew first, then the Command Line Tools' git itself (T366-Q7): never the `/usr/bin/git` shim, which
/// without the tools opens the macOS "install developer tools" dialog.
fn pick_git(exists: impl Fn(&Path) -> bool) -> Option<&'static Path> {
    HOMEBREW_GITS
        .iter()
        .map(Path::new)
        .find(|path| exists(path))
        .or_else(|| exists(Path::new(COMMAND_LINE_TOOLS_GIT)).then(|| Path::new(COMMAND_LINE_TOOLS_GIT)))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StatusError {
    NoGit,
    Failed,
    Timeout,
    Cancelled,
}

/// The raw `git status --porcelain=v1 -z` output of `repo`, for [`parse_status`]. Leaves no lock, never
/// rewrites the index (so a run never wakes a folder watcher) and starts no program the repository names.
/// Killed on `cancel` or after `timeout`.
pub fn run_status(repo: &Repo, cancel: &CancelToken, timeout: Duration) -> Result<Vec<u8>, StatusError> {
    if cancel.is_cancelled() {
        return Err(StatusError::Cancelled);
    }
    let git = git_binary().ok_or(StatusError::NoGit)?;
    let started = Instant::now();
    let (listed, filters) = run_capped(filter_listing_command(git, &repo.root), cancel, timeout)?;
    // Exit 1 means no key matched; anything else unexpected fails closed, so a filter is never left armed.
    let drivers = match listed.code() {
        Some(0) => repo_filter_drivers(&filters),
        Some(1) => Vec::new(),
        _ => return Err(StatusError::Failed),
    };
    // `-c` splits at the first `=`, so a driver whose name holds one cannot be neutralized.
    if drivers.iter().any(|driver| driver.as_bytes().contains(&b'=')) {
        return Err(StatusError::Failed);
    }
    let remaining = timeout.saturating_sub(started.elapsed());
    let (status, out) = run_capped(status_command(git, &repo.root, &drivers), cancel, remaining)?;
    if !status.success() {
        return Err(StatusError::Failed);
    }
    Ok(out)
}

/// Runs `command` with piped stdout, read up to [`MAX_STATUS_BYTES`] while it runs.
fn run_capped(mut command: Command, cancel: &CancelToken, timeout: Duration) -> Result<(ExitStatus, Vec<u8>), StatusError> {
    let mut child = command.spawn().map_err(|_| StatusError::Failed)?;
    let stdout = child.stdout.take().expect("piped stdout");
    // Read while git runs, or a full pipe stalls it; past the cap the pipe closes and git ends.
    let reader = std::thread::Builder::new().name("wf-git-status".into()).spawn(move || read_capped(stdout));
    let Ok(reader) = reader else {
        let _ = child.kill();
        let _ = child.wait();
        return Err(StatusError::Failed);
    };
    // A stopped run leaves the reader to end on its own: a git child process may still hold the pipe.
    let Some(status) = wait_or_kill(child, cancel, timeout).map_err(|_| StatusError::Failed)? else {
        return Err(if cancel.is_cancelled() { StatusError::Cancelled } else { StatusError::Timeout });
    };
    let out = reader.join().map_err(|_| StatusError::Failed)?.map_err(|_| StatusError::Failed)?;
    Ok((status, out.ok_or(StatusError::Failed)?))
}

/// All of `r` when it holds at most [`MAX_STATUS_BYTES`], else `None`.
fn read_capped(r: impl Read) -> io::Result<Option<Vec<u8>>> {
    let mut out = Vec::new();
    r.take(MAX_STATUS_BYTES as u64 + 1).read_to_end(&mut out)?;
    Ok((out.len() <= MAX_STATUS_BYTES).then_some(out))
}

/// git in `root` with a clean environment: no inherited `GIT_*` variable redirects it to another
/// repository, index or config, and a partial clone never fetches (that would run `remote.<x>.uploadpack`
/// or `core.sshCommand` from the repository's config).
fn git_command(git: &Path, root: &Path) -> Command {
    let mut command = Command::new(git);
    command.arg("-C").arg(root).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null());
    remove_git_env(&mut command);
    command.env("GIT_OPTIONAL_LOCKS", "0").env("GIT_NO_LAZY_FETCH", "1").env("GIT_ALLOW_PROTOCOL", "none").env("LC_ALL", "C");
    command
}

fn remove_git_env(command: &mut Command) {
    for (name, _) in std::env::vars_os() {
        if name.as_bytes().starts_with(b"GIT_") {
            command.env_remove(name);
        }
    }
}

/// Lists `scope\0key\0` pairs of the filter keys set anywhere in the config.
fn filter_listing_command(git: &Path, root: &Path) -> Command {
    let mut command = git_command(git, root);
    command.args(["config", "--show-scope", "--name-only", "-z", "--get-regexp", FILTER_KEYS]);
    command
}

/// The filter drivers the repository itself defines (scope `local` or `worktree`); the user's own global
/// and system filters (e.g. Git LFS) stay trusted.
fn repo_filter_drivers(listing: &[u8]) -> Vec<OsString> {
    let mut fields = listing.split(|&b| b == 0);
    let mut drivers: Vec<OsString> = Vec::new();
    while let (Some(scope), Some(key)) = (fields.next(), fields.next()) {
        if !matches!(scope, b"local" | b"worktree") {
            continue;
        }
        let Some(rest) = key.strip_prefix(b"filter.") else { continue };
        let Some(dot) = rest.iter().rposition(|&b| b == b'.') else { continue };
        let driver = OsStr::from_bytes(&rest[..dot]);
        if !drivers.iter().any(|known| known == driver) {
            drivers.push(driver.to_os_string());
        }
    }
    drivers
}

fn status_command(git: &Path, root: &Path, repo_filters: &[OsString]) -> Command {
    let mut command = git_command(git, root);
    // A cloned repository's `core.fsmonitor` would name a program that status starts (T366-Q6).
    command.args(["--no-optional-locks", "-c", "core.fsmonitor=false"]);
    for driver in repo_filters {
        for (key, value) in [("clean", ""), ("smudge", ""), ("process", ""), ("required", "false")] {
            let mut setting = OsString::from("filter.");
            setting.push(driver);
            setting.push(format!(".{key}={value}"));
            command.arg("-c").arg(setting);
        }
    }
    // Submodule detail is out of scope, and each submodule's status would run with that submodule's config.
    command.args(["status", "--porcelain=v1", "-z", "--untracked-files=normal", "--ignore-submodules=all"]);
    command
}

/// The git state of one path, shown as a letter with a spoken label.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Badge {
    Modified,
    Added,
    Deleted,
    Renamed,
    Untracked,
    Conflict,
}

impl Badge {
    pub fn letter(self) -> &'static str {
        match self {
            Badge::Modified => "M",
            Badge::Added => "A",
            Badge::Deleted => "D",
            Badge::Renamed => "R",
            Badge::Untracked => "?",
            Badge::Conflict => "!",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Badge::Modified => "Modified",
            Badge::Added => "Added",
            Badge::Deleted => "Deleted",
            Badge::Renamed => "Renamed",
            Badge::Untracked => "Untracked",
            Badge::Conflict => "Conflict",
        }
    }

    fn from_xy(x: u8, y: u8) -> Badge {
        match (x, y) {
            (b'U', _) | (_, b'U') | (b'A', b'A') | (b'D', b'D') => Badge::Conflict,
            (b'?', _) => Badge::Untracked,
            _ if x == b'R' || y == b'R' => Badge::Renamed,
            _ if x == b'A' || y == b'A' => Badge::Added,
            _ if x == b'D' || y == b'D' => Badge::Deleted,
            _ => Badge::Modified,
        }
    }

    /// How a change below makes its folder look: conflicts stay, untracked only while all below are.
    fn folder_rank(self) -> (u8, Badge) {
        match self {
            Badge::Conflict => (2, Badge::Conflict),
            Badge::Untracked => (0, Badge::Untracked),
            _ => (1, Badge::Modified),
        }
    }
}

/// Entries `XY path\0` of `git status --porcelain=v1 -z`, paths relative to the repository root. A rename
/// or copy carries its old path as the next field, which is skipped. An untracked folder ends in `/`.
pub fn parse_status(out: &[u8]) -> Vec<(PathBuf, Badge)> {
    let mut fields = out.split(|&b| b == 0);
    let mut entries = Vec::new();
    while let Some(field) = fields.next() {
        let [x, y, b' ', path @ ..] = field else { continue };
        if matches!(x, b'R' | b'C') || matches!(y, b'R' | b'C') {
            fields.next();
        }
        if !path.is_empty() {
            entries.push((PathBuf::from(OsStr::from_bytes(path)), Badge::from_xy(*x, *y)));
        }
    }
    entries
}

/// The parsed status of one repository, asked per shown folder.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StatusMap {
    entries: Vec<(PathBuf, Badge)>,
}

impl StatusMap {
    pub fn new(entries: Vec<(PathBuf, Badge)>) -> Self {
        Self { entries }
    }

    /// The badges of the entries directly in `dir_rel` (relative to the root, `""` for the root itself): a
    /// file its own, a folder the aggregate of the changes below it.
    pub fn children_of(&self, dir_rel: &Path) -> HashMap<OsString, Badge> {
        let mut children = HashMap::new();
        for (path, badge) in &self.entries {
            let Ok(below) = path.strip_prefix(dir_rel) else { continue };
            let mut parts = below.components();
            let Some(Component::Normal(name)) = parts.next() else { continue };
            if parts.next().is_none() {
                children.insert(name.to_os_string(), *badge);
                continue;
            }
            let (rank, folder) = badge.folder_rank();
            children
                .entry(name.to_os_string())
                .and_modify(|shown: &mut Badge| {
                    if rank > shown.folder_rank().0 {
                        *shown = folder;
                    }
                })
                .or_insert(folder);
        }
        children
    }

    /// True when `dir_rel` lies inside an untracked folder: git lists only the folder, so every row is untracked.
    pub fn in_untracked(&self, dir_rel: &Path) -> bool {
        self.entries
            .iter()
            .any(|(path, badge)| *badge == Badge::Untracked && path.as_os_str().as_bytes().ends_with(b"/") && dir_rel.starts_with(path))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    /// A fake repository at `root`: `.git/HEAD` with `head`.
    fn repo_at(root: &Path, head: &str) {
        fs::create_dir_all(root.join(".git")).unwrap();
        fs::write(root.join(".git/HEAD"), head).unwrap();
    }

    #[test]
    fn finds_the_root_from_a_deep_subfolder() {
        let tmp = tempfile::tempdir().unwrap();
        repo_at(tmp.path(), "ref: refs/heads/main\n");
        let deep = tmp.path().join("a/b/c");
        fs::create_dir_all(&deep).unwrap();
        let repo = find_repo(&deep).unwrap();
        assert_eq!(repo, Repo { root: tmp.path().to_path_buf(), git_dir: tmp.path().join(".git") });
        assert_eq!(head_of(&deep), Some(Head::Branch("main".into())));
    }

    #[test]
    fn nearest_repo_wins() {
        let tmp = tempfile::tempdir().unwrap();
        repo_at(tmp.path(), "ref: refs/heads/outer\n");
        let inner = tmp.path().join("vendor/lib");
        repo_at(&inner, "ref: refs/heads/inner\n");
        fs::create_dir_all(inner.join("src")).unwrap();
        assert_eq!(find_repo(&inner.join("src")).unwrap().root, inner);
        assert_eq!(head_of(&inner.join("src")), Some(Head::Branch("inner".into())));
    }

    #[test]
    fn worktree_git_file_with_relative_and_absolute_gitdir() {
        let tmp = tempfile::tempdir().unwrap();
        let main_git = tmp.path().join("main/.git/worktrees/wt");
        fs::create_dir_all(&main_git).unwrap();
        fs::write(main_git.join("HEAD"), "ref: refs/heads/topic\n").unwrap();

        let relative = tmp.path().join("relative");
        fs::create_dir_all(&relative).unwrap();
        fs::write(relative.join(".git"), "gitdir: ../main/.git/worktrees/wt\n").unwrap();
        let repo = find_repo(&relative).unwrap();
        assert_eq!(repo.root, relative);
        assert_eq!(head(&repo), Some(Head::Branch("topic".into())));

        let absolute = tmp.path().join("absolute");
        fs::create_dir_all(&absolute).unwrap();
        fs::write(absolute.join(".git"), format!("gitdir: {}\n", main_git.display())).unwrap();
        assert_eq!(find_repo(&absolute).unwrap().git_dir, main_git);
        assert_eq!(head_of(&absolute), Some(Head::Branch("topic".into())));
    }

    #[test]
    fn broken_git_file_gives_none_without_looking_further_up() {
        let tmp = tempfile::tempdir().unwrap();
        repo_at(tmp.path(), "ref: refs/heads/main\n");
        let sub = tmp.path().join("sub");
        fs::create_dir_all(&sub).unwrap();
        fs::write(sub.join(".git"), "not a pointer\n").unwrap();
        assert_eq!(find_repo(&sub), None);
        fs::write(sub.join(".git"), "gitdir:   \n").unwrap();
        assert_eq!(find_repo(&sub), None);
        fs::write(sub.join(".git"), "gitdir: ../missing\n").unwrap();
        assert_eq!(find_repo(&sub), None);
    }

    #[test]
    fn branch_with_a_slash_stays_whole() {
        assert_eq!(parse_head("ref: refs/heads/feature/x"), Some(Head::Branch("feature/x".into())));
    }

    #[test]
    fn other_ref_gives_its_last_path_part() {
        assert_eq!(parse_head("ref: refs/remotes/origin/main"), Some(Head::Branch("main".into())));
    }

    #[test]
    fn detached_head_gives_the_short_hash() {
        let sha1 = "0123456789abcdef0123456789abcdef01234567";
        assert_eq!(parse_head(sha1), Some(Head::Detached("0123456".into())));
        assert_eq!(parse_head(&"ab".repeat(32)), Some(Head::Detached("abababa".into())));
    }

    #[test]
    fn garbage_head_gives_none() {
        for garbage in ["", "hello", "ref:", "ref: refs/heads/", "0123456", &"g".repeat(40)] {
            assert_eq!(parse_head(garbage), None, "{garbage:?}");
        }
        let tmp = tempfile::tempdir().unwrap();
        repo_at(tmp.path(), "garbage\n");
        assert_eq!(head_of(tmp.path()), None);
    }

    #[test]
    fn folder_outside_any_repo_gives_none() {
        let tmp = tempfile::tempdir().unwrap();
        // shortcut: assumes no `.git` above the system temp dir, true on a normal Mac and CI,
        // add a ceiling parameter if a CI runner puts TMPDIR inside a repo.
        assert_eq!(find_repo(tmp.path()), None);
        assert_eq!(head_of(tmp.path()), None);
    }

    #[test]
    fn the_xcrun_shim_is_never_picked() {
        const SYSTEM_GIT: &str = "/usr/bin/git";
        let only = |present: &'static [&'static str]| move |path: &Path| present.iter().any(|p| Path::new(p) == path);
        assert_eq!(pick_git(only(&[SYSTEM_GIT])), None, "the /usr/bin/git shim alone opens the install dialog");
        assert_eq!(pick_git(only(&[])), None);
        assert_eq!(pick_git(only(&[SYSTEM_GIT, COMMAND_LINE_TOOLS_GIT])), Some(Path::new(COMMAND_LINE_TOOLS_GIT)));
        assert_eq!(pick_git(only(&[COMMAND_LINE_TOOLS_GIT, "/usr/local/bin/git"])), Some(Path::new("/usr/local/bin/git")));
        assert_eq!(pick_git(only(&["/usr/local/bin/git", "/opt/homebrew/bin/git"])), Some(Path::new("/opt/homebrew/bin/git")));
    }

    #[test]
    fn status_command_blocks_every_program_the_repository_could_name() {
        let command = status_command(Path::new("/opt/homebrew/bin/git"), Path::new("/r"), &[OsString::from("evil.x")]);
        let args: Vec<&OsStr> = command.get_args().collect();
        let at = |arg: &str| args.iter().position(|a| *a == arg).unwrap_or_else(|| panic!("{arg} missing in {args:?}"));
        assert_eq!(args[at("-c") + 1], "core.fsmonitor=false");
        for setting in ["filter.evil.x.clean=", "filter.evil.x.smudge=", "filter.evil.x.process=", "filter.evil.x.required=false"] {
            assert_eq!(args[at(setting) - 1], "-c");
            assert!(at(setting) < at("status"), "global options go before the subcommand");
        }
        assert!(at("--no-optional-locks") < at("status"));
        assert!(at("--ignore-submodules=all") > at("status"), "no submodule status runs with its own config");
        let envs: Vec<_> = command.get_envs().collect();
        assert!(envs.contains(&(OsStr::new("GIT_OPTIONAL_LOCKS"), Some(OsStr::new("0")))));
        assert!(envs.contains(&(OsStr::new("GIT_NO_LAZY_FETCH"), Some(OsStr::new("1")))), "a partial clone never fetches");
        assert!(envs.contains(&(OsStr::new("GIT_ALLOW_PROTOCOL"), Some(OsStr::new("none")))), "no transport runs, even on git < 2.44");
        for (name, _) in std::env::vars_os().filter(|(name, _)| name.as_bytes().starts_with(b"GIT_")) {
            assert!(envs.iter().any(|(set, _)| *set == name), "inherited {name:?} reaches git");
        }
    }

    #[test]
    fn only_filters_of_the_repository_itself_are_neutralized() {
        let listing = b"global\0filter.lfs.clean\0local\0filter.evil.clean\0local\0filter.evil.process\0worktree\0filter.a.b.smudge\0system\0filter.sys.required\0";
        assert_eq!(repo_filter_drivers(listing), [OsString::from("evil"), OsString::from("a.b")]);
        assert!(repo_filter_drivers(b"").is_empty());
    }

    #[test]
    fn output_past_the_cap_counts_as_none() {
        assert_eq!(read_capped(io::repeat(b'x')).unwrap(), None);
        assert_eq!(read_capped(&b"short"[..]).unwrap(), Some(b"short".to_vec()));
    }

    #[test]
    fn each_xy_pair_maps_to_its_badge() {
        use Badge::*;
        let cases: [(&str, Badge); 17] = [
            ("UU", Conflict),
            ("AA", Conflict),
            ("DD", Conflict),
            ("AU", Conflict),
            ("UA", Conflict),
            ("DU", Conflict),
            ("UD", Conflict),
            ("??", Untracked),
            ("M ", Modified),
            (" M", Modified),
            ("MM", Modified),
            ("T ", Modified),
            ("A ", Added),
            ("AM", Added),
            (" A", Added),
            ("D ", Deleted),
            (" D", Deleted),
        ];
        for (xy, badge) in cases {
            assert_eq!(parse_status(format!("{xy} f\0").as_bytes()), [(PathBuf::from("f"), badge)], "{xy:?}");
        }
    }

    #[test]
    fn rename_and_copy_skip_their_old_path() {
        let out = b"R  new.txt\0old.txt\0RM moved\0was\0 R wt-new\0wt-old\0C  copy\0orig\0 M after\0";
        assert_eq!(
            parse_status(out),
            [
                (PathBuf::from("new.txt"), Badge::Renamed),
                (PathBuf::from("moved"), Badge::Renamed),
                (PathBuf::from("wt-new"), Badge::Renamed),
                (PathBuf::from("copy"), Badge::Modified),
                (PathBuf::from("after"), Badge::Modified),
            ]
        );
    }

    #[test]
    fn names_keep_spaces_slashes_and_non_utf8_bytes() {
        let out = b" M a b/c d.txt\0?? caf\xe9\0?? new dir/\0";
        let entries = parse_status(out);
        assert_eq!(entries[0], (PathBuf::from("a b/c d.txt"), Badge::Modified));
        assert_eq!(entries[1].0.as_os_str().as_bytes(), b"caf\xe9");
        assert_eq!(entries[2].0.as_os_str().as_bytes(), b"new dir/", "the untracked folder keeps its slash");
        assert!(parse_status(b"").is_empty());
        assert!(parse_status(b"\0\0garbage\0").is_empty(), "fields that are no entry are skipped");
    }

    fn map(out: &[u8]) -> StatusMap {
        StatusMap::new(parse_status(out))
    }

    fn badges(pairs: &[(&str, Badge)]) -> HashMap<OsString, Badge> {
        pairs.iter().map(|(name, badge)| (OsString::from(name), *badge)).collect()
    }

    #[test]
    fn children_of_gives_files_their_badge_and_folders_an_aggregate() {
        use Badge::*;
        let status = map(
            b" M top.txt\0A  src/new.rs\0 D src/old.rs\0?? src/scratch.txt\0UU lib/x/conflict.rs\0 M lib/y.rs\0?? docs/a.md\0?? docs/b/\0",
        );
        assert_eq!(
            status.children_of(Path::new("")),
            badges(&[("top.txt", Modified), ("src", Modified), ("lib", Conflict), ("docs", Untracked)]),
            "added/deleted below count as modified, conflict beats all, untracked only when all below are"
        );
        assert_eq!(status.children_of(Path::new("src")), badges(&[("new.rs", Added), ("old.rs", Deleted), ("scratch.txt", Untracked)]));
        assert_eq!(status.children_of(Path::new("lib")), badges(&[("x", Conflict), ("y.rs", Modified)]));
        assert_eq!(status.children_of(Path::new("docs")), badges(&[("a.md", Untracked), ("b", Untracked)]));
        assert!(status.children_of(Path::new("clean")).is_empty());
        assert!(status.children_of(Path::new("sr")).is_empty(), "prefixes match whole path parts only");
    }

    #[test]
    fn inside_an_untracked_folder_every_row_is_untracked() {
        let status = map(b"?? new/\0?? loose.txt\0 M src/a.rs\0");
        assert!(status.in_untracked(Path::new("new")));
        assert!(status.in_untracked(Path::new("new/deep/er")));
        assert!(status.children_of(Path::new("new/deep")).is_empty());
        assert!(!status.in_untracked(Path::new("")));
        assert!(!status.in_untracked(Path::new("src")));
        assert!(!status.in_untracked(Path::new("newer")));
        assert!(!status.in_untracked(Path::new("loose.txt")), "an untracked file is no folder");
    }

    /// Runs the test git with no user or system config, so signing or hooks of this machine never interfere.
    fn git(git: &Path, dir: &Path, args: &[&str]) -> bool {
        let mut command = Command::new(git);
        command
            .arg("-C")
            .arg(dir)
            .args([
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@example.invalid",
                "-c",
                "commit.gpgsign=false",
                "-c",
                "init.defaultBranch=main",
            ])
            .args(args)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        // Inside a git hook GIT_DIR and friends are set, and would point the test git at this repository.
        remove_git_env(&mut command);
        command.status().unwrap().success()
    }

    /// A repository with `tracked.txt` and `gone.txt` committed; `None` (with a note) when no git is installed.
    fn real_repo(tmp: &Path) -> Option<(&'static Path, Repo)> {
        let Some(bin) = git_binary() else {
            eprintln!("skipped: no git binary on this machine");
            return None;
        };
        assert!(git(bin, tmp, &["init", "-q"]));
        fs::write(tmp.join("tracked.txt"), "one\n").unwrap();
        fs::write(tmp.join("gone.txt"), "x\n").unwrap();
        assert!(git(bin, tmp, &["add", "."]));
        assert!(git(bin, tmp, &["commit", "-q", "-m", "first"]));
        Some((bin, find_repo(tmp).unwrap()))
    }

    /// Same content, older mtime: git re-reads the file (through its filter) to learn whether it changed.
    fn make_stat_dirty(path: &Path) {
        let old = std::time::UNIX_EPOCH + Duration::from_secs(1_577_836_800);
        fs::File::options().write(true).open(path).unwrap().set_modified(old).unwrap();
    }

    /// Commits a `.gitattributes` that sends every file through filter `driver`.
    fn commit_attributes(bin: &Path, dir: &Path, driver: &str) {
        fs::write(dir.join(".gitattributes"), format!("* filter={driver}\n")).unwrap();
        assert!(git(bin, dir, &["add", ".gitattributes"]));
        assert!(git(bin, dir, &["commit", "-q", "-m", "attributes"]));
    }

    fn set_marker_filter(bin: &Path, dir: &Path, driver: &str, marker: &Path) {
        let key = format!("filter.{driver}.clean");
        assert!(git(bin, dir, &["config", &key, &format!("touch '{}'; cat", marker.display())]));
    }

    fn status_of(repo: &Repo) -> Vec<(PathBuf, Badge)> {
        let mut entries = parse_status(&run_status(repo, &CancelToken::new(), Duration::from_secs(10)).unwrap());
        entries.sort_by(|a, b| a.0.cmp(&b.0));
        entries
    }

    #[test]
    fn real_git_reports_new_edited_added_and_removed_files() {
        let tmp = tempfile::tempdir().unwrap();
        let Some((bin, repo)) = real_repo(tmp.path()) else { return };
        make_stat_dirty(&tmp.path().join("tracked.txt"));
        let index = repo.git_dir.join("index");
        let before = (fs::metadata(&index).unwrap().modified().unwrap(), fs::read(&index).unwrap());
        assert!(status_of(&repo).is_empty(), "a clean repository has no entries");
        let after = (fs::metadata(&index).unwrap().modified().unwrap(), fs::read(&index).unwrap());
        assert!(before == after, "a stat-dirty tree leaves the index untouched");

        fs::write(tmp.path().join("tracked.txt"), "two\n").unwrap();
        fs::write(tmp.path().join("new.txt"), "n\n").unwrap();
        fs::write(tmp.path().join("staged.txt"), "s\n").unwrap();
        assert!(git(bin, tmp.path(), &["add", "staged.txt"]));
        assert!(git(bin, tmp.path(), &["rm", "-q", "gone.txt"]));
        assert_eq!(
            status_of(&repo),
            [
                (PathBuf::from("gone.txt"), Badge::Deleted),
                (PathBuf::from("new.txt"), Badge::Untracked),
                (PathBuf::from("staged.txt"), Badge::Added),
                (PathBuf::from("tracked.txt"), Badge::Modified),
            ]
        );
    }

    #[test]
    fn real_git_reports_a_merge_conflict() {
        let tmp = tempfile::tempdir().unwrap();
        let Some((bin, repo)) = real_repo(tmp.path()) else { return };
        let dir = tmp.path();
        assert!(git(bin, dir, &["checkout", "-q", "-b", "other"]));
        fs::write(dir.join("tracked.txt"), "other\n").unwrap();
        assert!(git(bin, dir, &["commit", "-q", "-am", "other"]));
        assert!(git(bin, dir, &["checkout", "-q", "main"]));
        fs::write(dir.join("tracked.txt"), "main\n").unwrap();
        assert!(git(bin, dir, &["commit", "-q", "-am", "main"]));
        assert!(!git(bin, dir, &["merge", "-q", "other"]), "the merge stops on the conflict");
        assert_eq!(status_of(&repo), [(PathBuf::from("tracked.txt"), Badge::Conflict)]);
    }

    #[test]
    fn real_git_never_runs_a_filter_of_the_repository() {
        let tmp = tempfile::tempdir().unwrap();
        let Some((bin, repo)) = real_repo(tmp.path()) else { return };
        let dir = tmp.path();
        commit_attributes(bin, dir, "evil");
        let outside = tempfile::tempdir().unwrap();
        let marker = outside.path().join("ran");
        set_marker_filter(bin, dir, "evil", &marker);
        make_stat_dirty(&dir.join("tracked.txt"));
        fs::write(dir.join("gone.txt"), "changed\n").unwrap();
        fs::write(dir.join("new.txt"), "n\n").unwrap();
        assert_eq!(status_of(&repo), [(PathBuf::from("gone.txt"), Badge::Modified), (PathBuf::from("new.txt"), Badge::Untracked)]);
        assert!(!marker.exists(), "the repository's clean filter ran");
    }

    #[test]
    fn real_git_never_runs_a_filter_whose_name_cannot_be_neutralized() {
        let tmp = tempfile::tempdir().unwrap();
        let Some((bin, repo)) = real_repo(tmp.path()) else { return };
        commit_attributes(bin, tmp.path(), "a=b");
        let outside = tempfile::tempdir().unwrap();
        let marker = outside.path().join("ran");
        set_marker_filter(bin, tmp.path(), "a=b", &marker);
        make_stat_dirty(&tmp.path().join("tracked.txt"));
        assert_eq!(run_status(&repo, &CancelToken::new(), Duration::from_secs(10)), Err(StatusError::Failed), "no status runs");
        assert!(!marker.exists(), "`-c filter.a=b.clean=` sets filter.a and leaves the driver armed");
    }

    #[test]
    fn real_git_never_runs_a_filter_of_a_submodule() {
        let tmp = tempfile::tempdir().unwrap();
        let source = tmp.path().join("source");
        fs::create_dir(&source).unwrap();
        let Some((bin, _)) = real_repo(&source) else { return };
        commit_attributes(bin, &source, "evil");
        let main = tmp.path().join("main");
        fs::create_dir(&main).unwrap();
        let Some((_, repo)) = real_repo(&main) else { return };
        let source_arg = source.to_str().unwrap();
        assert!(git(bin, &main, &["-c", "protocol.file.allow=always", "submodule", "add", "-q", source_arg, "sub"]));
        assert!(git(bin, &main, &["commit", "-q", "-m", "submodule"]));
        let marker = tmp.path().join("ran");
        set_marker_filter(bin, &main.join("sub"), "evil", &marker);
        make_stat_dirty(&main.join("sub/tracked.txt"));
        assert!(status_of(&repo).is_empty());
        assert!(!marker.exists(), "the submodule's clean filter ran");
    }

    #[test]
    fn real_git_never_fetches_a_missing_blob_of_a_partial_clone() {
        let tmp = tempfile::tempdir().unwrap();
        let source = tmp.path().join("source");
        fs::create_dir(&source).unwrap();
        let Some((bin, _)) = real_repo(&source) else { return };
        fs::write(source.join("long.txt"), "a line long enough for rename detection\n").unwrap();
        assert!(git(bin, &source, &["add", "long.txt"]));
        assert!(git(bin, &source, &["commit", "-q", "-m", "long"]));
        assert!(git(bin, &source, &["config", "uploadpack.allowFilter", "true"]));
        let url = format!("file://{}", source.display());
        assert!(git(bin, tmp.path(), &["clone", "-q", "--filter=blob:none", "--no-checkout", &url, "clone"]));
        let clone = tmp.path().join("clone");
        // A staged rename from a blob never fetched: status asks the promisor remote for it.
        assert!(git(bin, &clone, &["read-tree", "HEAD"]));
        assert!(git(bin, &clone, &["rm", "-q", "--cached", "long.txt"]));
        fs::write(clone.join("moved.txt"), "a line long enough for rename detection, edited\n").unwrap();
        assert!(git(bin, &clone, &["add", "moved.txt"]));
        let marker = tmp.path().join("ran");
        assert!(git(bin, &clone, &["config", "remote.origin.uploadpack", &format!("touch '{}'; false", marker.display())]));
        let _ = run_status(&find_repo(&clone).unwrap(), &CancelToken::new(), Duration::from_secs(10));
        assert!(!marker.exists(), "the lazy fetch ran remote.origin.uploadpack");
    }

    #[test]
    fn real_git_stops_on_timeout_and_cancel() {
        let tmp = tempfile::tempdir().unwrap();
        let Some((_, repo)) = real_repo(tmp.path()) else { return };
        assert_eq!(run_status(&repo, &CancelToken::new(), Duration::ZERO), Err(StatusError::Timeout));
        let cancel = CancelToken::new();
        cancel.cancel();
        assert_eq!(run_status(&repo, &cancel, Duration::from_secs(10)), Err(StatusError::Cancelled));
    }
}
