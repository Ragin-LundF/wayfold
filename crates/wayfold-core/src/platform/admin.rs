//! "Retry as administrator" (spec next-wave 04): one operation from a closed set, run as root through
//! `osascript`'s `do shell script … with administrator privileges`. macOS asks for the password; WayFold
//! never sees it. The script text is constant: the command and its paths reach it only as argv and are
//! quoted there with `quoted form of`, never built into a string by WayFold. No delete, no overwrite.

use crate::ops::validate_name;
use crate::pool::CancelToken;
use std::ffi::{OsStr, OsString};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// The operations WayFold may run as administrator; nothing else can reach the script.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AdminOp {
    Copy { src: PathBuf, dest_dir: PathBuf },
    Move { src: PathBuf, dest_dir: PathBuf },
    NewFolder { parent: PathBuf, name: OsString },
    Rename { path: PathBuf, new_name: OsString },
}

/// How a run ended when it did not fail.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AdminOutcome {
    /// Done; `root_owned` tells whether the new item belongs to root (`cp -p` and `mv` keep the owner).
    Done { root_owned: bool },
    /// The user cancelled the password dialog: nothing changed.
    Cancelled,
}

/// Copy and move are refused above this size (2 GB): they run without progress or cancel.
pub const SIZE_CAP: u64 = 2_000_000_000;

/// Shown instead of the retry button when the target lies in a folder SIP protects.
pub const PROTECTED: &str = "macOS protects this folder; not even an administrator can change it";

/// The quoted command runs through `/bin/sh` as root; `quoted form of` keeps every argument one word.
const SCRIPT: &str = "on run argv\n\
    set cmd to quoted form of (item 1 of argv)\n\
    repeat with a in rest of argv\n\
    set cmd to cmd & \" \" & quoted form of (contents of a)\n\
    end repeat\n\
    do shell script cmd with administrator privileges\n\
    end run";

/// Folders System Integrity Protection keeps read-only even for root, except those in `UNPROTECTED`.
const PROTECTED_ROOTS: [&str; 5] = ["/System", "/bin", "/sbin", "/usr", "/Library/Apple"];

/// Writable for root inside `PROTECTED_ROOTS`; the data volume is where `/Library` and `/Users` really live.
const UNPROTECTED: [&str; 2] = ["/usr/local", "/System/Volumes/Data"];

impl AdminOp {
    /// The path the operation creates.
    pub fn target(&self) -> PathBuf {
        match self {
            Self::Copy { src, dest_dir } | Self::Move { src, dest_dir } => dest_dir.join(src.file_name().unwrap_or_default()),
            Self::NewFolder { parent, name } => parent.join(name),
            Self::Rename { path, new_name } => path.with_file_name(new_name),
        }
    }

    /// The folders the operation writes to: the target's, and the source's for a move.
    pub fn written_dirs(&self) -> Vec<PathBuf> {
        let parent = |p: &Path| p.parent().unwrap_or(Path::new("/")).to_path_buf();
        match self {
            Self::Move { src, dest_dir } => vec![dest_dir.clone(), parent(src)],
            other => vec![parent(&other.target())],
        }
    }

    /// The fixed command and its arguments; the paths stay single arguments whatever they contain.
    /// Copy and move name the folder, never `dest_dir/name`, and rename passes `-h`: a link to a folder
    /// that appears at the target during the password prompt is then never followed into as root.
    fn argv(&self) -> Vec<OsString> {
        let target = self.target();
        let args: Vec<&OsStr> = match self {
            Self::Copy { src, dest_dir } => {
                vec!["/bin/cp".as_ref(), "-pR".as_ref(), "-n".as_ref(), "--".as_ref(), src.as_os_str(), dest_dir.as_os_str()]
            }
            Self::Move { src, dest_dir } => vec!["/bin/mv".as_ref(), "-n".as_ref(), "--".as_ref(), src.as_os_str(), dest_dir.as_os_str()],
            Self::NewFolder { .. } => vec!["/bin/mkdir".as_ref(), "--".as_ref(), target.as_os_str()],
            Self::Rename { path, .. } => {
                vec!["/bin/mv".as_ref(), "-n".as_ref(), "-h".as_ref(), "--".as_ref(), path.as_os_str(), target.as_os_str()]
            }
        };
        args.into_iter().map(OsStr::to_os_string).collect()
    }

    /// The same operation with absolute, canonical folders. An item keeps its own name, so a link is
    /// copied, moved or renamed itself, never its target. Blocking: call it on a worker.
    pub fn canonical(self) -> io::Result<Self> {
        let item = |p: PathBuf| -> io::Result<PathBuf> {
            let name = p.file_name().ok_or(io::ErrorKind::InvalidInput)?;
            Ok(p.parent().ok_or(io::ErrorKind::InvalidInput)?.canonicalize()?.join(name))
        };
        Ok(match self {
            Self::Copy { src, dest_dir } => Self::Copy { src: item(src)?, dest_dir: dest_dir.canonicalize()? },
            Self::Move { src, dest_dir } => Self::Move { src: item(src)?, dest_dir: dest_dir.canonicalize()? },
            Self::NewFolder { parent, name } => Self::NewFolder { parent: parent.canonicalize()?, name },
            Self::Rename { path, new_name } => Self::Rename { path: item(path)?, new_name },
        })
    }
}

/// Whether the operation writes into a folder SIP protects (path prefixes; the system still decides).
pub fn is_protected(op: &AdminOp) -> bool {
    op.written_dirs().iter().any(|dir| {
        dir == Path::new("/")
            || (PROTECTED_ROOTS.iter().any(|root| dir.starts_with(root)) && !UNPROTECTED.iter().any(|ok| dir.starts_with(ok)))
    })
}

/// Whether the user cannot write a folder the operation writes to, so only an administrator could
/// finish it. Blocking (one `access` per folder): call it on a worker.
pub fn needs_admin(op: &AdminOp) -> bool {
    op.written_dirs().iter().any(|dir| {
        crate::ops::cstr(dir).is_ok_and(|c| {
            // SAFETY: a valid NUL-terminated path.
            unsafe { libc::access(c.as_ptr(), libc::W_OK) != 0 }
        })
    })
}

/// Runs `op` as root after macOS's password dialog. Blocking: call it on a worker. Paths are made
/// canonical first; names must be valid, the target must not exist and copies stay below `SIZE_CAP`.
pub fn run(op: AdminOp) -> Result<AdminOutcome, String> {
    let op = op.canonical().map_err(|e| e.to_string())?;
    check(&op)?;
    if let Some((log, scripted)) = test_admin().as_mut() {
        log.push(op);
        return scripted.clone();
    }
    if cfg!(test) {
        return Err("core tests never ask for the administrator password".into());
    }
    // The first argument after the script is the absolute command path, so osascript never reads a later "-…" as its own option.
    // shortcut: osascript keeps running if WayFold quits during the prompt (the operation may still run after the
    // quit), upgrade to a child killed on quit once WayFold has an app-quit hook for workers.
    let out = std::process::Command::new("/usr/bin/osascript")
        .arg("-e")
        .arg(SCRIPT)
        .args(op.argv())
        .output()
        .map_err(|e| format!("osascript did not start: {e}"))?;
    let done = outcome(out.status.success(), &String::from_utf8_lossy(&out.stderr), || root_owned(&op.target()))?;
    if matches!(done, AdminOutcome::Done { .. }) {
        changed(&op)?;
    }
    Ok(done)
}

/// `mv -n` exits with 0 when it refuses because the target appeared during the password prompt: a run
/// whose target is missing, or whose moved source is still there, changed nothing.
fn changed(op: &AdminOp) -> Result<(), String> {
    let target = op.target();
    let source = match op {
        AdminOp::Move { src, .. } => Some(src),
        AdminOp::Rename { path, .. } => Some(path),
        // shortcut: cp -n exits 0 when the target appeared during the prompt, so that refusal still reports done; upgrade if users report it.
        AdminOp::Copy { .. } | AdminOp::NewFolder { .. } => None,
    };
    if crate::ops::exists(&target) && !source.is_some_and(|s| crate::ops::exists(s)) {
        return Ok(());
    }
    let name = target.file_name().unwrap_or_default().to_string_lossy();
    let folder = target.parent().unwrap_or(Path::new("/")).display();
    Err(format!("Nothing was changed: “{name}” already exists in “{folder}”"))
}

fn check(op: &AdminOp) -> Result<(), String> {
    // AppleScript's argv is text: a path that is not UTF-8 would reach the shell changed.
    if op.argv().iter().any(|arg| arg.to_str().is_none()) {
        return Err("Paths that are not valid UTF-8 can't be used as administrator".into());
    }
    let name = match op {
        AdminOp::NewFolder { name, .. } => Some(name),
        AdminOp::Rename { new_name, .. } => Some(new_name),
        AdminOp::Copy { .. } | AdminOp::Move { .. } => None,
    };
    if name.is_some_and(|n| validate_name(n).is_err()) {
        return Err("This name can't be used".into());
    }
    if is_protected(op) {
        return Err(PROTECTED.into());
    }
    let target = op.target();
    if crate::ops::exists(&target) {
        return Err(format!("“{}” already exists", target.display()));
    }
    if larger_than_cap(op) {
        return Err("Items larger than 2 GB can't be copied or moved as administrator".into());
    }
    Ok(())
}

/// Whether `op` copies or moves an item larger than `SIZE_CAP`. Blocking (sums a folder): call it on a worker.
pub fn larger_than_cap(op: &AdminOp) -> bool {
    let (AdminOp::Copy { src, .. } | AdminOp::Move { src, .. }) = op else { return false };
    let Ok(meta) = std::fs::symlink_metadata(src) else { return false };
    if !meta.is_dir() {
        return meta.len() > SIZE_CAP;
    }
    let stop = CancelToken::new();
    let totals = crate::fs::size::folder_size(src, &stop, |t| {
        if t.bytes > SIZE_CAP {
            stop.cancel();
        }
    });
    stop.is_cancelled() || totals.bytes > SIZE_CAP
}

fn root_owned(path: &Path) -> bool {
    use std::os::unix::fs::MetadataExt as _;
    std::fs::symlink_metadata(path).is_ok_and(|m| m.uid() == 0)
}

/// What an osascript run means: a cancelled password dialog (-128) is no error.
fn outcome(ok: bool, stderr: &str, root_owned: impl FnOnce() -> bool) -> Result<AdminOutcome, String> {
    if ok {
        return Ok(AdminOutcome::Done { root_owned: root_owned() });
    }
    if stderr.trim_end().ends_with("(-128)") {
        return Ok(AdminOutcome::Cancelled);
    }
    // "0:183: execution error: mv: …: Operation not permitted (1)" → the command's own message.
    let reason = stderr.split_once("execution error: ").map_or(stderr, |(_, r)| r).trim();
    Err(if reason.is_empty() { "The administrator command failed".into() } else { reason.to_owned() })
}

/// Operations `run` received and the result it reports while the test seam is on.
type TestAdmin = Option<(Vec<AdminOp>, Result<AdminOutcome, String>)>;

static TEST_ADMIN: Mutex<TestAdmin> = Mutex::new(None);

fn test_admin() -> std::sync::MutexGuard<'static, TestAdmin> {
    TEST_ADMIN.lock().unwrap_or_else(|e| e.into_inner())
}

/// Test seam: while on, `run` records each checked operation (see `test_admin_ops`) and reports the
/// scripted result (default done, owned by root) instead of asking for a password; off switches back.
pub fn use_test_admin(on: bool) {
    *test_admin() = on.then(|| (vec![], Ok(AdminOutcome::Done { root_owned: true })));
}

/// Test seam: the result later runs report while `use_test_admin` is on.
pub fn script_test_admin(result: Result<AdminOutcome, String>) {
    if let Some((_, scripted)) = test_admin().as_mut() {
        *scripted = result;
    }
}

/// Operations `run` received while the test seam was on, with canonical paths.
pub fn test_admin_ops() -> Vec<AdminOp> {
    test_admin().as_ref().map(|(log, _)| log.clone()).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::ffi::OsStrExt as _;

    const HOSTILE: &str = "it's a \"name\"; rm -rf ~ $(x)\nline";

    #[test]
    fn nw33_each_op_is_one_fixed_command_and_hostile_names_stay_one_argument() {
        let src = PathBuf::from("/Users/u").join(HOSTILE);
        let ops = [
            AdminOp::Copy { src: src.clone(), dest_dir: "/Library/Out dir".into() },
            AdminOp::Move { src: src.clone(), dest_dir: "/Library/Out dir".into() },
            AdminOp::NewFolder { parent: "/Library".into(), name: HOSTILE.into() },
            AdminOp::Rename { path: "/Library/a.txt".into(), new_name: HOSTILE.into() },
        ];
        let (src, out, lib) = (src.to_str().unwrap(), "/Library/Out dir", format!("/Library/{HOSTILE}"));
        let expected = [
            vec!["/bin/cp", "-pR", "-n", "--", src, out],
            vec!["/bin/mv", "-n", "--", src, out],
            vec!["/bin/mkdir", "--", &lib],
            vec!["/bin/mv", "-n", "-h", "--", "/Library/a.txt", &lib],
        ];
        for (op, expected) in ops.iter().zip(expected) {
            assert_eq!(op.argv(), expected.into_iter().map(OsString::from).collect::<Vec<_>>(), "{op:?}");
        }
        assert!(!SCRIPT.contains("/bin/"), "commands only come in as argv");
    }

    /// The constant script without the privilege clause, run for real: the shell gets each argument as one word.
    #[test]
    fn nw33_the_script_quotes_every_argument_for_the_shell() {
        let plain = SCRIPT.replace(" with administrator privileges", "");
        assert_ne!(plain, SCRIPT);
        let out = std::process::Command::new("/usr/bin/osascript")
            .args(["-e", &plain, "/usr/bin/printf", "[%s]", HOSTILE, "a b", "-n"])
            .output()
            .unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        // `do shell script` turns the output's line feeds into returns.
        let shown = String::from_utf8_lossy(&out.stdout).replace('\r', "\n");
        assert_eq!(shown.trim_end(), format!("[{HOSTILE}][a b][-n]"));
    }

    /// A link to another folder that appears at the target after `check` (during the password prompt):
    /// the real commands, run unprivileged, write nothing through it.
    #[test]
    fn nw33_a_link_appearing_at_the_target_is_never_followed() {
        let t = tempfile::tempdir().unwrap();
        let real = t.path().canonicalize().unwrap();
        let (dest, elsewhere) = (real.join("dest"), real.join("elsewhere"));
        std::fs::create_dir(&dest).unwrap();
        std::fs::create_dir(&elsewhere).unwrap();
        std::fs::write(real.join("a.txt"), b"x").unwrap();
        std::fs::write(dest.join("b.txt"), b"y").unwrap();
        std::os::unix::fs::symlink(&elsewhere, dest.join("a.txt")).unwrap();
        let ops = [
            AdminOp::Copy { src: real.join("a.txt"), dest_dir: dest.clone() },
            AdminOp::Move { src: real.join("a.txt"), dest_dir: dest.clone() },
            AdminOp::Rename { path: dest.join("b.txt"), new_name: "a.txt".into() },
        ];
        for op in ops {
            let argv = op.argv();
            std::process::Command::new(&argv[0]).args(&argv[1..]).output().unwrap();
            assert_eq!(std::fs::read_dir(&elsewhere).unwrap().count(), 0, "{op:?} wrote into the linked folder");
            assert_eq!(std::fs::read_link(dest.join("a.txt")).unwrap(), elsewhere, "{op:?} replaced the link");
        }
        assert!(real.join("a.txt").exists() && dest.join("b.txt").exists(), "nothing was moved");
    }

    #[test]
    fn nw33_sip_folders_are_protected_but_usr_local_and_library_are_not() {
        let copy_into = |dir: &str| AdminOp::Copy { src: "/Users/u/a.txt".into(), dest_dir: dir.into() };
        for dir in ["/System/Library", "/usr/bin", "/bin", "/sbin", "/usr", "/"] {
            assert!(is_protected(&copy_into(dir)), "{dir}");
        }
        let data = ["/System/Volumes/Data/Library", "/System/Volumes/Data/usr/local"];
        for dir in ["/usr/local/bin", "/Library/Fonts", "/Applications", "/Users/u", "/usrlocal"].into_iter().chain(data) {
            assert!(!is_protected(&copy_into(dir)), "{dir}");
        }
        let move_out = AdminOp::Move { src: "/usr/bin/zip".into(), dest_dir: "/Users/u".into() };
        assert!(is_protected(&move_out), "a move also writes the source folder");
        assert!(is_protected(&AdminOp::Rename { path: "/System/a".into(), new_name: "b".into() }));
    }

    #[test]
    fn nw34_cancel_is_no_error_and_failures_keep_the_command_message() {
        let owned = || true;
        assert_eq!(outcome(true, "", owned), Ok(AdminOutcome::Done { root_owned: true }));
        assert_eq!(outcome(true, "", || false), Ok(AdminOutcome::Done { root_owned: false }));
        assert_eq!(outcome(false, "0:157: execution error: User canceled. (-128)\n", owned), Ok(AdminOutcome::Cancelled));
        assert_eq!(
            outcome(false, "0:183: execution error: mkdir: /Library/x: File exists (1)\n", owned),
            Err("mkdir: /Library/x: File exists (1)".into())
        );
        assert_eq!(outcome(false, "", owned), Err("The administrator command failed".into()));
        assert_eq!(
            outcome(false, "execution error: x (-128) (1)", owned),
            Err("x (-128) (1)".into()),
            "only a trailing -128 is the cancelled dialog"
        );
    }

    /// One test for everything that uses the process-wide seam, so parallel tests never share it.
    #[test]
    fn nw33_run_checks_then_records_canonical_paths() {
        let t = tempfile::tempdir().unwrap();
        let real = t.path().canonicalize().unwrap();
        std::fs::create_dir(real.join("out")).unwrap();
        std::fs::write(real.join("a.txt"), b"x").unwrap();
        std::os::unix::fs::symlink(real.join("out"), real.join("link")).unwrap();
        std::os::unix::fs::symlink(real.join("a.txt"), real.join("alias")).unwrap();
        let via_link = t.path().join("link");

        use_test_admin(true);
        let copied = run(AdminOp::Copy { src: t.path().join("alias"), dest_dir: via_link.clone() });
        script_test_admin(Ok(AdminOutcome::Cancelled));
        let cancelled = run(AdminOp::NewFolder { parent: via_link.clone(), name: "new".into() });
        let exists = run(AdminOp::Rename { path: real.join("a.txt"), new_name: "out".into() });
        let invalid = run(AdminOp::NewFolder { parent: real.clone(), name: "a/b".into() });
        let missing = run(AdminOp::Copy { src: real.join("a.txt"), dest_dir: real.join("gone") });
        let not_utf8 = run(AdminOp::NewFolder { parent: real.clone(), name: OsStr::from_bytes(b"a\xff").into() });
        let ops = test_admin_ops();
        use_test_admin(false);

        assert_eq!(copied, Ok(AdminOutcome::Done { root_owned: true }));
        assert_eq!(cancelled, Ok(AdminOutcome::Cancelled));
        assert!(exists.unwrap_err().contains("already exists"));
        assert_eq!(invalid, Err("This name can't be used".into()));
        assert!(missing.is_err());
        assert!(not_utf8.unwrap_err().contains("UTF-8"));
        assert_eq!(
            ops,
            [
                AdminOp::Copy { src: real.join("alias"), dest_dir: real.join("out") },
                AdminOp::NewFolder { parent: real.join("out"), name: "new".into() },
            ],
            "folders canonical, the link itself kept; refused ops never reach the runner"
        );
        assert_eq!(
            run(AdminOp::NewFolder { parent: real, name: "x".into() }),
            Err("core tests never ask for the administrator password".into())
        );
    }

    /// The state `mv -n` leaves when the target appeared during the password prompt: exit 0, nothing moved.
    #[test]
    fn nw34_a_successful_run_that_moved_nothing_is_an_error() {
        let t = tempfile::tempdir().unwrap();
        let real = t.path().canonicalize().unwrap();
        let out = real.join("out");
        std::fs::create_dir(&out).unwrap();
        std::fs::write(real.join("a.txt"), b"x").unwrap();
        let move_a = AdminOp::Move { src: real.join("a.txt"), dest_dir: out.clone() };
        let rename_a = AdminOp::Rename { path: real.join("a.txt"), new_name: "b.txt".into() };
        let copy_a = AdminOp::Copy { src: real.join("a.txt"), dest_dir: out.clone() };
        let refused = format!("Nothing was changed: “a.txt” already exists in “{}”", out.display());

        assert!(changed(&move_a).is_err() && changed(&copy_a).is_err(), "no target at all");
        std::fs::write(out.join("a.txt"), b"theirs").unwrap();
        std::fs::write(real.join("b.txt"), b"theirs").unwrap();
        assert_eq!(changed(&move_a), Err(refused), "the target appeared, the source stayed");
        assert!(changed(&rename_a).unwrap_err().contains("“b.txt” already exists"));
        assert_eq!(changed(&copy_a), Ok(()), "a copy keeps its source");

        std::fs::remove_file(real.join("a.txt")).unwrap();
        assert_eq!(changed(&move_a), Ok(()), "moved: the source is gone");
        assert_eq!(changed(&rename_a), Ok(()));
    }

    #[test]
    fn nw34_copies_above_the_cap_are_refused() {
        let t = tempfile::tempdir().unwrap();
        let big = t.path().join("big.bin");
        std::fs::File::create(&big).unwrap().set_len(SIZE_CAP + 1).unwrap();
        let out = t.path().join("out");
        std::fs::create_dir(&out).unwrap();
        let copy = |src: &Path| AdminOp::Copy { src: src.to_owned(), dest_dir: out.clone() };
        assert!(larger_than_cap(&copy(&big)), "a sparse file counts by its length");
        let dir = t.path().join("dir");
        std::fs::create_dir(&dir).unwrap();
        std::fs::File::create(dir.join("small")).unwrap().set_len(10).unwrap();
        assert!(!larger_than_cap(&copy(&dir)));
        std::fs::rename(&big, dir.join("big.bin")).unwrap();
        assert!(larger_than_cap(&copy(&dir)));
        assert!(!larger_than_cap(&AdminOp::Rename { path: dir.clone(), new_name: "x".into() }), "only copy and move are capped");
        assert!(check(&AdminOp::Move { src: dir, dest_dir: out.clone() }).unwrap_err().contains("2 GB"));
    }

    #[test]
    fn nw33_a_folder_the_user_cannot_write_needs_admin() {
        use std::os::unix::fs::PermissionsExt as _;
        let t = tempfile::tempdir().unwrap();
        let ro = t.path().join("ro");
        std::fs::create_dir(&ro).unwrap();
        let new_in = |p: &Path| AdminOp::NewFolder { parent: p.to_owned(), name: "x".into() };
        assert!(!needs_admin(&new_in(t.path())));
        std::fs::set_permissions(&ro, std::fs::Permissions::from_mode(0o555)).unwrap();
        let locked = std::fs::write(ro.join("probe"), b"x").is_err();
        assert_eq!(needs_admin(&new_in(&ro)), locked, "true unless the tests run as root");
        std::fs::set_permissions(&ro, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
}
