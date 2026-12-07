//! Permissions editor core (T-367): the mode math behind the rwx grid, a plan over the selection
//! (optionally its whole subtree) that is shown as the preview and is exactly what Apply runs, and
//! the apply and undo steps. Only the nine rwx bits change; setuid, setgid, sticky, ACLs and flags
//! stay as they are. Symlinks are never followed, in no path component, and never changed: macOS
//! cannot reliably change a link's own mode, so links are counted and skipped.
//!
//! Every function here blocks on I/O: call it from a pool, never the UI thread.

use crate::ops::{FileIdentity, ItemOutcome, ItemResult, PermissionsItem, UndoAction, cstr};
use crate::pool::CancelToken;
use std::ffi::CStr;
use std::fs;
use std::io;
use std::mem::MaybeUninit;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

/// The bits the editor changes: read, write, execute for owner, group and others.
pub const RWX: u32 = 0o777;
/// The mode bits kept in a plan: the nine rwx bits plus setuid, setgid and sticky.
const MODE_BITS: u32 = 0o7777;
/// A preview walk stops after this many items and says so.
pub const WALK_CAP: usize = 100_000;
/// The owner's read and execute: without them on a folder, the owner can no longer open it.
const OWNER_OPENS: u32 = 0o500;

/// Which items of a recursive change are changed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ApplyTo {
    All,
    FilesOnly,
    FoldersOnly,
}

/// The grid's state: the rwx bits in `mask` are set to their value in `bits`; bits outside `mask`
/// (mixed in the selection, left as they are) keep each item's own value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ModeEdit {
    pub bits: u32,
    pub mask: u32,
}

impl ModeEdit {
    /// The edit that sets all nine rwx bits to `mode`.
    pub fn exact(mode: u32) -> Self {
        Self { bits: mode & RWX, mask: RWX }
    }

    /// The bits all `modes` agree on, as an edit that changes nothing on them.
    pub fn common(modes: &[u32]) -> Self {
        let Some(first) = modes.first() else { return Self { bits: 0, mask: 0 } };
        let differing = modes.iter().fold(0, |acc, m| acc | (m ^ first));
        let mask = RWX & !differing;
        Self { bits: first & mask, mask }
    }

    pub fn apply(self, mode: u32) -> u32 {
        let mask = self.mask & RWX;
        (mode & !mask) | (self.bits & mask)
    }

    /// The octal digits ("755") when no bit is mixed.
    pub fn octal(self) -> Option<String> {
        (self.mask & RWX == RWX).then(|| format!("{:03o}", self.bits & RWX))
    }
}

/// "755" or "0755" as rwx bits; anything else (setuid digits, more digits, non-octal) is `None`.
pub fn parse_octal(text: &str) -> Option<u32> {
    let text = text.trim();
    let digits = text.strip_prefix('0').filter(|rest| rest.len() == 3).unwrap_or(text);
    if digits.len() != 3 || !digits.bytes().all(|b| (b'0'..=b'7').contains(&b)) {
        return None;
    }
    u32::from_str_radix(digits, 8).ok()
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PermChange {
    pub path: PathBuf,
    pub from_mode: u32,
    pub to_mode: u32,
    pub is_dir: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PermPlan {
    /// In walk order: every folder before its contents.
    pub changes: Vec<PermChange>,
    /// Items the edit leaves as they are.
    pub unchanged: usize,
    /// Symlinks met (never followed, never changed).
    pub links: usize,
    /// Items that cannot be read or listed, or that belong to someone else.
    pub errors: Vec<(PathBuf, String)>,
    /// The walk stopped at [`WALK_CAP`] items.
    pub limited: bool,
}

impl PermPlan {
    /// Items the edit was checked against (changed or not).
    pub fn considered(&self) -> usize {
        self.changes.len() + self.unchanged
    }

    /// Folders that would lose the owner's read or execute permission.
    pub fn lockouts(&self) -> usize {
        self.changes.iter().filter(|c| c.is_dir && c.from_mode & !c.to_mode & OWNER_OPENS != 0).count()
    }
}

/// The modes of the items among `paths` that are no links (a link has no mode of its own to edit).
pub fn current_modes(paths: &[PathBuf]) -> Vec<u32> {
    paths
        .iter()
        .filter_map(|p| fs::symlink_metadata(p).ok())
        .filter(|md| !md.file_type().is_symlink())
        .map(|md| md.mode() & MODE_BITS)
        .collect()
}

/// One item met by [`walk`], before any edit is applied to it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WalkedItem {
    pub path: PathBuf,
    pub mode: u32,
    pub uid: u32,
    pub is_dir: bool,
}

/// The items an edit is checked against: walked once, planned again in memory for every edit.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Walk {
    /// In walk order: every folder before its contents.
    pub items: Vec<WalkedItem>,
    pub links: usize,
    pub errors: Vec<(PathBuf, String)>,
    pub limited: bool,
}

impl Walk {
    /// What `edit` changes on the walked items.
    pub fn plan(&self, edit: ModeEdit) -> PermPlan {
        // SAFETY: geteuid has no preconditions and cannot fail.
        let me = unsafe { libc::geteuid() };
        let mut plan = PermPlan { links: self.links, errors: self.errors.clone(), limited: self.limited, ..PermPlan::default() };
        for item in &self.items {
            let to_mode = edit.apply(item.mode);
            if to_mode == item.mode {
                plan.unchanged += 1;
            } else if item.uid != me {
                plan.errors.push((item.path.clone(), "belongs to another user, only its owner can change it".into()));
            } else {
                plan.changes.push(PermChange { path: item.path.clone(), from_mode: item.mode, to_mode, is_dir: item.is_dir });
            }
        }
        plan
    }
}

/// The items of `roots` and, with `recursive`, everything inside them, filtered by `apply_to` (the
/// roots included). Paths are link-free: links in the roots' parent folders are resolved, so that
/// apply can refuse every link it meets. `None` when cancelled.
pub fn walk(roots: &[PathBuf], recursive: bool, apply_to: ApplyTo, cancel: &CancelToken) -> Option<Walk> {
    let mut walk = Walk::default();
    let mut roots = link_free(roots, &mut walk.errors);
    if recursive {
        // A root inside another root is walked with it; sorted, it follows that root directly.
        roots.sort();
        roots.dedup_by(|root, kept| root.starts_with(kept));
    }
    let mut stack: Vec<PathBuf> = roots.into_iter().rev().collect();
    let mut walked = 0;
    while let Some(path) = stack.pop() {
        if cancel.is_cancelled() {
            return None;
        }
        if walked == WALK_CAP {
            walk.limited = true;
            break;
        }
        walked += 1;
        let md = match fs::symlink_metadata(&path) {
            Ok(md) => md,
            Err(e) => {
                walk.errors.push((path, e.to_string()));
                continue;
            }
        };
        if md.file_type().is_symlink() {
            walk.links += 1;
            continue;
        }
        let is_dir = md.is_dir();
        if recursive && is_dir {
            let room = WALK_CAP.saturating_sub(walked + stack.len());
            if !push_children(&path, room, &mut stack, &mut walk.errors) {
                walk.limited = true;
            }
        }
        let wanted = match apply_to {
            ApplyTo::All => true,
            ApplyTo::FilesOnly => !is_dir,
            ApplyTo::FoldersOnly => is_dir,
        };
        if wanted {
            walk.items.push(WalkedItem { path, mode: md.mode() & MODE_BITS, uid: md.uid(), is_dir });
        }
    }
    Some(walk)
}

/// Each root with its parent folder canonicalized; the root itself stays as it is, so a link given
/// as root is still seen (and skipped) as a link.
fn link_free(roots: &[PathBuf], errors: &mut Vec<(PathBuf, String)>) -> Vec<PathBuf> {
    // Most roots share their parent: resolve it once.
    let mut last: Option<(&Path, PathBuf)> = None;
    let mut resolved = Vec::with_capacity(roots.len());
    for root in roots {
        let (Some(parent), Some(name)) = (root.parent(), root.file_name()) else {
            match fs::canonicalize(root) {
                Ok(path) => resolved.push(path),
                Err(e) => errors.push((root.clone(), e.to_string())),
            }
            continue;
        };
        if last.as_ref().is_none_or(|(p, _)| *p != parent) {
            match fs::canonicalize(parent) {
                Ok(canonical) => last = Some((parent, canonical)),
                Err(e) => {
                    errors.push((root.clone(), e.to_string()));
                    continue;
                }
            }
        }
        if let Some((_, canonical)) = &last {
            resolved.push(canonical.join(name));
        }
    }
    resolved
}

/// Pushes at most `room` of the folder's children so that they pop in name order. False when some
/// did not fit.
fn push_children(dir: &Path, room: usize, stack: &mut Vec<PathBuf>, errors: &mut Vec<(PathBuf, String)>) -> bool {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) => {
            errors.push((dir.to_path_buf(), format!("its contents cannot be listed: {e}")));
            return true;
        }
    };
    let mut children = Vec::new();
    let mut fits = true;
    for entry in entries {
        if children.len() == room {
            fits = false;
            break;
        }
        match entry {
            Ok(entry) => children.push(entry.path()),
            Err(e) => errors.push((dir.to_path_buf(), format!("its contents cannot be listed: {e}"))),
        }
    }
    children.sort();
    stack.extend(children.into_iter().rev());
    fits
}

/// Runs the planned changes, contents before their folder (removing the owner's read or execute from
/// a folder first would lock out the rest). An item whose mode changed since the plan was made, that
/// turned into a link, or whose path now leads through a link, is reported and left alone; a failure
/// never stops the others. Cancel stops between items. `progress` gets the number of items done so far.
pub fn apply(changes: &[PermChange], cancel: &CancelToken, mut progress: impl FnMut(usize)) -> (Vec<ItemResult>, Option<UndoAction>) {
    let mut results = Vec::with_capacity(changes.len());
    let mut changed = Vec::new();
    for (done, c) in changes.iter().rev().enumerate() {
        if cancel.is_cancelled() {
            break;
        }
        progress(done);
        let outcome = match set_mode(&c.path, c.from_mode, None, c.to_mode) {
            Ok(identity) => {
                changed.push(PermissionsItem { path: c.path.clone(), old_mode: c.from_mode, new_mode: c.to_mode, identity });
                ItemOutcome::Done(c.path.clone())
            }
            Err(why) => ItemOutcome::Failed(why),
        };
        results.push(ItemResult { path: c.path.clone(), outcome });
    }
    // Undo goes folders first, so that a folder opens again before its contents are restored.
    changed.reverse();
    (results, (!changed.is_empty()).then_some(UndoAction::Permissions(changed)))
}

/// Undo of one item: back to its old mode, if it is still the same item and nobody changed it since.
pub(crate) fn restore(item: &PermissionsItem) -> ItemResult {
    let outcome = match set_mode(&item.path, item.new_mode, Some(item.identity), item.old_mode) {
        Ok(_) => ItemOutcome::Done(item.path.clone()),
        Err(why) => ItemOutcome::Failed(why),
    };
    ItemResult { path: item.path.clone(), outcome }
}

/// `fstatat`/`fchmodat` flag from the macOS SDK (sys/fcntl.h, `AT_SYMLINK_NOFOLLOW_ANY`): fail with
/// ELOOP on a link in any path component, not only the last. The libc crate lacks it.
const AT_SYMLINK_NOFOLLOW_ANY: libc::c_int = 0x0800;
const NO_LINKS: libc::c_int = libc::AT_SYMLINK_NOFOLLOW | AT_SYMLINK_NOFOLLOW_ANY;

/// Sets `to` when `path` still is a non-link item with mode `expected` (and identity `expected_id`),
/// reached without any link. Returns the item's identity.
fn set_mode(path: &Path, expected: u32, expected_id: Option<FileIdentity>, to: u32) -> Result<FileIdentity, String> {
    let path = cstr(path).map_err(|e| e.to_string())?;
    let st = stat_no_links(&path).map_err(|e| e.to_string())?;
    let identity = FileIdentity { dev: st.st_dev as u64, ino: st.st_ino };
    if expected_id.is_some_and(|id| id != identity) {
        return Err("the item was replaced in the meantime".into());
    }
    if st.st_mode & libc::S_IFMT == libc::S_IFLNK || u32::from(st.st_mode) & MODE_BITS != expected {
        return Err("its permissions were changed in the meantime".into());
    }
    // Special bits go back as they are: macOS clears setgid when the group is not one of yours and
    // refuses sticky on a regular file (EFTYPE), so such an item fails or its undo reports a change.
    // SAFETY: `path` is a valid NUL-terminated string for the duration of the call.
    let rc = unsafe { libc::fchmodat(libc::AT_FDCWD, path.as_ptr(), to as libc::mode_t, NO_LINKS) };
    if rc == 0 { Ok(identity) } else { Err(io::Error::last_os_error().to_string()) }
}

fn stat_no_links(path: &CStr) -> io::Result<libc::stat> {
    let mut st = MaybeUninit::<libc::stat>::uninit();
    // SAFETY: `path` is NUL-terminated and `st` is valid for writes of one `stat`.
    let rc = unsafe { libc::fstatat(libc::AT_FDCWD, path.as_ptr(), st.as_mut_ptr(), NO_LINKS) };
    if rc != 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: fstatat succeeded, so it filled `st`.
    Ok(unsafe { st.assume_init() })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::{PermissionsExt, symlink};

    fn mode(p: &Path) -> u32 {
        fs::symlink_metadata(p).unwrap().mode() & MODE_BITS
    }

    fn chmod(p: &Path, m: u32) {
        fs::set_permissions(p, fs::Permissions::from_mode(m)).unwrap();
    }

    fn plan(roots: &[PathBuf], edit: ModeEdit, recursive: bool, apply_to: ApplyTo, cancel: &CancelToken) -> Option<PermPlan> {
        walk(roots, recursive, apply_to, cancel).map(|walk| walk.plan(edit))
    }

    /// root/ (755): a.txt (600), sub/ (755): b.sh (700), link -> a.txt. Plans hold link-free paths, so
    /// the tree's path is too (the temp folder lies behind the /var link).
    fn tree() -> (tempfile::TempDir, PathBuf) {
        let t = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(t.path()).unwrap().join("root");
        fs::create_dir_all(root.join("sub")).unwrap();
        fs::write(root.join("a.txt"), "a").unwrap();
        fs::write(root.join("sub/b.sh"), "b").unwrap();
        symlink(root.join("a.txt"), root.join("link")).unwrap();
        chmod(&root, 0o755);
        chmod(&root.join("sub"), 0o755);
        chmod(&root.join("a.txt"), 0o600);
        chmod(&root.join("sub/b.sh"), 0o700);
        (t, root)
    }

    fn planned(plan: &PermPlan, root: &Path) -> Vec<(String, u32, u32)> {
        plan.changes.iter().map(|c| (c.path.strip_prefix(root).unwrap().to_string_lossy().into_owned(), c.from_mode, c.to_mode)).collect()
    }

    #[test]
    fn mode_edit_keeps_mixed_and_special_bits_and_parses_octal() {
        let common = ModeEdit::common(&[0o644, 0o755]);
        assert_eq!(common, ModeEdit { bits: 0o644, mask: 0o666 }, "execute bits differ, the rest agrees");
        assert_eq!(common.octal(), None, "mixed bits have no octal");
        assert_eq!(ModeEdit::common(&[0o750]).octal().as_deref(), Some("750"));
        let owner_x = ModeEdit { bits: 0o100, mask: 0o100 };
        assert_eq!(owner_x.apply(0o4644), 0o4744, "setuid stays, only the masked bit changes");
        assert_eq!(ModeEdit::exact(0o640).apply(0o1777), 0o1640, "sticky stays");
        assert_eq!(ModeEdit { bits: 0o7777, mask: 0o7777 }.apply(0), 0o777, "the edit never sets special bits");
        assert_eq!((parse_octal(" 755 "), parse_octal("0644"), parse_octal("007")), (Some(0o755), Some(0o644), Some(0o7)));
        for bad in ["", "75", "7555", "4755", "789", "rwx", "00755"] {
            assert_eq!(parse_octal(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn recursive_files_only_plan_lists_exactly_the_differing_files_and_changes_nothing() {
        let (_t, root) = tree();
        chmod(&root.join("sub/b.sh"), 0o644);
        let plan = plan(std::slice::from_ref(&root), ModeEdit::exact(0o644), true, ApplyTo::FilesOnly, &CancelToken::new()).unwrap();
        assert_eq!(planned(&plan, &root), [("a.txt".to_string(), 0o600, 0o644)]);
        assert_eq!((plan.unchanged, plan.links, plan.lockouts()), (1, 1, 0), "b.sh already matches; the link is skipped");
        assert!(plan.errors.is_empty() && !plan.limited, "{plan:?}");
        assert_eq!(mode(&root.join("a.txt")), 0o600, "planning changes nothing");
    }

    #[test]
    fn folders_only_and_non_recursive_plans_and_the_lockout_count() {
        let (_t, root) = tree();
        let edit = ModeEdit { bits: 0o000, mask: 0o100 };
        let folders = plan(std::slice::from_ref(&root), edit, true, ApplyTo::FoldersOnly, &CancelToken::new()).unwrap();
        assert_eq!(planned(&folders, &root), [(String::new(), 0o755, 0o655), ("sub".to_string(), 0o755, 0o655)], "folder before contents");
        assert_eq!(folders.lockouts(), 2, "both folders lose the owner's execute");

        let single = plan(std::slice::from_ref(&root), edit, false, ApplyTo::All, &CancelToken::new()).unwrap();
        assert_eq!(planned(&single, &root), [(String::new(), 0o755, 0o655)], "without recursion only the item itself");

        let write_only = ModeEdit { bits: 0o000, mask: 0o200 };
        assert_eq!(plan(&[root], write_only, true, ApplyTo::All, &CancelToken::new()).unwrap().lockouts(), 0, "losing write is no lockout");
    }

    #[test]
    fn a_link_given_as_root_is_skipped_and_its_target_untouched() {
        let (_t, root) = tree();
        let plan = plan(&[root.join("link")], ModeEdit::exact(0o777), true, ApplyTo::All, &CancelToken::new()).unwrap();
        assert_eq!((plan.changes.len(), plan.links), (0, 1));
        let (results, _) = apply(&plan.changes, &CancelToken::new(), |_| {});
        assert!(results.is_empty());
        assert_eq!(mode(&root.join("a.txt")), 0o600);
    }

    #[test]
    fn the_walk_stops_at_the_cap_and_on_cancel() {
        let t = tempfile::tempdir().unwrap();
        let roots: Vec<PathBuf> = (0..WALK_CAP + 1).map(|i| t.path().join(format!("missing-{i}"))).collect();
        let capped = plan(&roots, ModeEdit::exact(0o644), false, ApplyTo::All, &CancelToken::new()).unwrap();
        assert!(capped.limited);
        assert_eq!(capped.errors.len(), WALK_CAP);

        let cancel = CancelToken::new();
        cancel.cancel();
        assert_eq!(plan(&roots, ModeEdit::exact(0o644), false, ApplyTo::All, &cancel), None);
    }

    #[test]
    fn an_unlistable_folder_is_reported_and_still_planned() {
        let (_t, root) = tree();
        chmod(&root.join("sub"), 0o300);
        let plan = plan(std::slice::from_ref(&root), ModeEdit::exact(0o700), true, ApplyTo::All, &CancelToken::new()).unwrap();
        chmod(&root.join("sub"), 0o755);
        assert!(plan.errors.iter().any(|(p, why)| p.ends_with("sub") && why.contains("cannot be listed")), "{:?}", plan.errors);
        assert!(plan.changes.iter().any(|c| c.path.ends_with("sub") && c.from_mode == 0o300));
    }

    #[test]
    fn apply_then_undo_restores_every_mode_even_when_folders_lose_execute() {
        let (_t, root) = tree();
        let before: Vec<u32> = ["", "a.txt", "sub", "sub/b.sh"].iter().map(|r| mode(&root.join(r))).collect();
        let plan = plan(std::slice::from_ref(&root), ModeEdit::exact(0o600), true, ApplyTo::All, &CancelToken::new()).unwrap();
        assert_eq!(plan.lockouts(), 2);
        let mut seen = Vec::new();
        let (results, undo) = apply(&plan.changes, &CancelToken::new(), |n| seen.push(n));
        assert_eq!(seen, [0, 1, 2], "progress per item");
        assert!(results.iter().all(|r| matches!(r.outcome, ItemOutcome::Done(_))), "contents went first: {results:?}");
        assert_eq!(fs::symlink_metadata(&root).unwrap().mode() & MODE_BITS, 0o600);
        chmod(&root, 0o700);
        chmod(&root.join("sub"), 0o700);
        assert_eq!(mode(&root.join("sub/b.sh")), 0o600, "reached before its folder lost execute");
        chmod(&root.join("sub"), 0o600);
        chmod(&root, 0o600);

        let undone = crate::ops::undo(&undo.expect("an undo record"));
        assert!(undone.iter().all(|r| matches!(r.outcome, ItemOutcome::Done(_))), "{undone:?}");
        let after: Vec<u32> = ["", "a.txt", "sub", "sub/b.sh"].iter().map(|r| mode(&root.join(r))).collect();
        assert_eq!(after, before);
    }

    #[test]
    fn apply_reports_changed_and_vanished_items_and_continues_and_undo_reports_vanished() {
        let (_t, root) = tree();
        let (a, b) = (root.join("a.txt"), root.join("sub/b.sh"));
        let plan =
            plan(&[a.clone(), b.clone(), root.join("c.txt")], ModeEdit::exact(0o640), false, ApplyTo::All, &CancelToken::new()).unwrap();
        assert_eq!(plan.errors.len(), 1, "the missing c.txt is a plan error");
        chmod(&b, 0o750);
        let (results, undo) = apply(&plan.changes, &CancelToken::new(), |_| {});
        let by_path = |p: &Path| results.iter().find(|r| r.path == p).unwrap().outcome.clone();
        assert_eq!(by_path(&b), ItemOutcome::Failed("its permissions were changed in the meantime".into()));
        assert_eq!(by_path(&a), ItemOutcome::Done(a.clone()), "the failure did not stop the rest");
        assert_eq!((mode(&a), mode(&b)), (0o640, 0o750));

        fs::remove_file(&a).unwrap();
        let undone = crate::ops::undo(&undo.unwrap());
        assert!(matches!(&undone[0].outcome, ItemOutcome::Failed(why) if why.contains("No such file")), "{undone:?}");
    }

    #[test]
    fn apply_stops_between_items_on_cancel_and_a_link_swapped_in_is_not_followed() {
        let (_t, root) = tree();
        let (a, b, c) = (root.join("a.txt"), root.join("sub/b.sh"), root.join("c.txt"));
        fs::write(&c, "c").unwrap();
        chmod(&c, 0o644);
        let plan = plan(&[a.clone(), b.clone(), c.clone()], ModeEdit::exact(0o604), false, ApplyTo::All, &CancelToken::new()).unwrap();
        let cancel = CancelToken::new();
        let (results, undo) = apply(&plan.changes, &cancel, |done| {
            if done == 1 {
                cancel.cancel();
            }
        });
        assert_eq!(results.iter().map(|r| r.path.clone()).collect::<Vec<_>>(), [c.clone(), b.clone()], "the item in progress finishes");
        assert_eq!(mode(&a), 0o600, "nothing after the cancel");
        crate::ops::undo(&undo.unwrap());
        assert_eq!((mode(&b), mode(&c)), (0o700, 0o644));

        fs::remove_file(&b).unwrap();
        symlink(&a, &b).unwrap();
        let (results, _) = apply(&plan.changes, &CancelToken::new(), |_| {});
        let outcome = |p: &Path| results.iter().find(|r| r.path == p).unwrap().outcome.clone();
        assert!(matches!(outcome(&b), ItemOutcome::Failed(_)), "{results:?}");
        assert_eq!(outcome(&a), ItemOutcome::Done(a.clone()), "a.txt was not changed through the link first");
        assert_eq!(mode(&a), 0o604);
    }

    #[test]
    fn a_parent_folder_swapped_for_a_link_after_the_plan_fails_and_the_target_keeps_its_mode() {
        let (_t, root) = tree();
        let b = root.join("sub/b.sh");
        let plan = plan(std::slice::from_ref(&b), ModeEdit::exact(0o755), false, ApplyTo::All, &CancelToken::new()).unwrap();
        let elsewhere = root.join("elsewhere");
        fs::rename(root.join("sub"), &elsewhere).unwrap();
        symlink(&elsewhere, root.join("sub")).unwrap();

        let (results, undo) = apply(&plan.changes, &CancelToken::new(), |_| {});
        assert!(matches!(&results[0].outcome, ItemOutcome::Failed(_)), "{results:?}");
        assert_eq!((undo, mode(&elsewhere.join("b.sh"))), (None, 0o700), "the link target is untouched");
    }

    #[test]
    fn roots_behind_a_linked_folder_are_planned_by_their_link_free_path() {
        let (_t, root) = tree();
        let linked = root.parent().unwrap().join("linked");
        symlink(&root, &linked).unwrap();
        let plan = plan(&[linked.join("a.txt")], ModeEdit::exact(0o644), false, ApplyTo::All, &CancelToken::new()).unwrap();
        assert_eq!(plan.changes.iter().map(|c| c.path.clone()).collect::<Vec<_>>(), [root.join("a.txt")]);
    }

    #[test]
    fn a_recursive_plan_walks_a_root_inside_another_root_once() {
        let (_t, root) = tree();
        let roots = [root.join("sub/b.sh"), root.clone(), root.join("sub")];
        let plan = plan(&roots, ModeEdit::exact(0o640), true, ApplyTo::All, &CancelToken::new()).unwrap();
        let paths: Vec<_> = planned(&plan, &root).into_iter().map(|(p, ..)| p).collect();
        assert_eq!(paths, ["", "a.txt", "sub", "sub/b.sh"]);
    }

    #[test]
    fn an_item_of_another_user_is_a_plan_error() {
        let ls = PathBuf::from("/bin/ls");
        // SAFETY: geteuid has no preconditions and cannot fail.
        assert_ne!(fs::metadata(&ls).unwrap().uid(), unsafe { libc::geteuid() }, "/bin/ls belongs to root");
        let plan = plan(std::slice::from_ref(&ls), ModeEdit::exact(0o700), false, ApplyTo::All, &CancelToken::new()).unwrap();
        assert!(plan.changes.is_empty());
        assert_eq!(plan.errors, [(ls, "belongs to another user, only its owner can change it".to_string())]);
    }

    #[test]
    fn undo_refuses_an_item_replaced_by_one_with_the_same_mode() {
        let (_t, root) = tree();
        let a = root.join("a.txt");
        let plan = plan(std::slice::from_ref(&a), ModeEdit::exact(0o640), false, ApplyTo::All, &CancelToken::new()).unwrap();
        let (_, undo) = apply(&plan.changes, &CancelToken::new(), |_| {});
        fs::remove_file(&a).unwrap();
        fs::write(&a, "new").unwrap();
        chmod(&a, 0o640);

        let undone = crate::ops::undo(&undo.unwrap());
        assert_eq!(undone[0].outcome, ItemOutcome::Failed("the item was replaced in the meantime".into()));
        assert_eq!(mode(&a), 0o640);
    }

    #[test]
    fn a_huge_folder_stops_filling_the_walk_at_the_cap() {
        let t = tempfile::tempdir().unwrap();
        let mut stack = Vec::new();
        for name in ["c", "a", "b"] {
            fs::write(t.path().join(name), "").unwrap();
        }
        assert!(!push_children(t.path(), 2, &mut stack, &mut Vec::new()), "one child did not fit");
        assert_eq!(stack.len(), 2);
    }
}
