//! Mounted volumes from the kernel mount table, read with MNT_NOWAIT so a stalled
//! network share never blocks this call.

use std::ffi::CStr;
use std::path::{Component, Path, PathBuf};
use std::sync::RwLock;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Mount {
    pub path: PathBuf,
    pub fs_type: String,
    pub source: String,
    pub local: bool,
    /// Shown in the sidebar (root volume and /Volumes/*, not system/firmlink mounts).
    pub user_visible: bool,
    /// Offers Eject: network shares and external or removable local volumes, never the startup disk
    /// or an internal volume (T20).
    pub ejectable: bool,
    /// Bytes available to the user, from the cached `statfs`; `None` when the filesystem reports no size.
    pub free: Option<u64>,
    /// The volume's size in bytes, like `free`.
    pub total: Option<u64>,
}

impl Mount {
    pub fn name(&self) -> String {
        if self.path == Path::new("/") {
            "Macintosh HD".into()
        } else {
            self.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
        }
    }
}

static MOUNTS: RwLock<Vec<Mount>> = RwLock::new(Vec::new());
static FIXED: RwLock<Option<Vec<Mount>>> = RwLock::new(None);

/// Demo seam (screenshots): the mount table is `mounts` instead of the kernel's, which is then never
/// read; `None` reads the kernel again.
pub fn use_fixed_mounts(mounts: Option<Vec<Mount>>) {
    *FIXED.write().unwrap() = mounts;
    MOUNTS.write().unwrap().clear();
}

/// Re-read the mount table and return user-visible volumes.
pub fn refresh_mounts() -> Vec<Mount> {
    let fixed = FIXED.read().unwrap().clone();
    let all = fixed.unwrap_or_else(read_mount_table);
    *MOUNTS.write().unwrap() = all.clone();
    all.into_iter().filter(|m| m.user_visible).collect()
}

pub fn mounts() -> Vec<Mount> {
    let cached = MOUNTS.read().unwrap().clone();
    if cached.is_empty() { refresh_mounts() } else { cached.into_iter().filter(|m| m.user_visible).collect() }
}

/// True for a virtual (remote) path and when the longest mount prefix of `path` is not a local filesystem.
pub fn is_network_path(path: &Path) -> bool {
    if super::split_virtual(path).is_some() {
        return true;
    }
    if MOUNTS.read().unwrap().is_empty() {
        refresh_mounts();
    }
    mount_of(&MOUNTS.read().unwrap(), path).is_some_and(|m| !m.local)
}

/// Whether `path` is the root of a mount (`/Volumes/X`, a hidden system volume), from the cached mount table.
pub fn is_mount_point(path: &Path) -> bool {
    if MOUNTS.read().unwrap().is_empty() {
        refresh_mounts();
    }
    MOUNTS.read().unwrap().iter().any(|m| m.path == path)
}

/// Free bytes on the mount holding `path`; `None` when that mount's free space is unknown.
fn free_space_of(mounts: &[Mount], path: &Path) -> Option<u64> {
    mount_of(mounts, path).and_then(|m| m.free)
}

/// Free bytes on the mount holding `path`, from the whole cached mount table, hidden mounts included; `None`
/// when unknown or before the first read (it never reads the kernel, so it is safe on the UI thread).
pub fn free_space_at(path: &Path) -> Option<u64> {
    if super::is_virtual(path) {
        return None;
    }
    free_space_of(&MOUNTS.read().unwrap(), path)
}

/// The cached mount holding `path`, hidden mounts included; `None` for a server folder or before the first read
/// (it never reads the kernel, so it is safe on the UI thread).
pub fn mount_at(path: &Path) -> Option<Mount> {
    if super::is_virtual(path) {
        return None;
    }
    mount_of(&MOUNTS.read().unwrap(), path).cloned()
}

/// The free space of every cached mount as shown ([`format_size`](super::format_size)), hidden ones included:
/// two reads differ when a shown free space changed, not on every byte written.
pub fn free_spaces() -> Vec<Option<String>> {
    MOUNTS.read().unwrap().iter().map(|m| m.free.map(super::format_size)).collect()
}

/// The data volume's firmlink root: `/System/Volumes/Data/Volumes/x` is `/Volumes/x`.
const DATA_FIRMLINK: &str = "/System/Volumes/Data";

/// The mount holding `path`: the longest prefix, matched without case (the startup disk is
/// case-insensitive) and also through the data volume's firmlink. An exact-case match wins a tie.
pub fn mount_of<'a>(mounts: &'a [Mount], path: &Path) -> Option<&'a Mount> {
    // `/System/Volumes/Data` is a mount itself: through the firmlink, a volume below the root wins.
    if let Some(rest) = rest_ignoring_case(path, Path::new(DATA_FIRMLINK)) {
        let aliased = longest_mount(mounts, &Path::new("/").join(rest));
        if aliased.is_some_and(|m| m.path != Path::new("/")) {
            return aliased;
        }
    }
    longest_mount(mounts, path)
}

fn longest_mount<'a>(mounts: &'a [Mount], path: &Path) -> Option<&'a Mount> {
    let holds = |m: &&Mount| rest_ignoring_case(path, &m.path).is_some();
    mounts.iter().filter(holds).max_by_key(|m| (m.path.as_os_str().len(), path.starts_with(&m.path)))
}

/// `path` after `prefix`, comparing whole components without case; `None` when `prefix` is no prefix.
fn rest_ignoring_case<'p>(path: &'p Path, prefix: &Path) -> Option<&'p Path> {
    let lower = |c: Component| c.as_os_str().to_string_lossy().to_lowercase();
    let mut parts = path.components();
    for want in prefix.components() {
        let have = parts.next()?;
        if have != want && lower(have) != lower(want) {
            return None;
        }
    }
    Some(parts.as_path())
}

fn read_mount_table() -> Vec<Mount> {
    let mut buf: *mut libc::statfs = std::ptr::null_mut();
    // SAFETY: getmntinfo returns a pointer into static libc storage valid until the next call;
    // we copy everything out immediately. Calls are serialized by the MOUNTS write lock usage.
    let n = unsafe { libc::getmntinfo(&mut buf, libc::MNT_NOWAIT) };
    if n <= 0 || buf.is_null() {
        return vec![];
    }
    let items = unsafe { std::slice::from_raw_parts(buf, n as usize) };
    items
        .iter()
        .map(|s| {
            let cstr = |a: &[libc::c_char]| unsafe { CStr::from_ptr(a.as_ptr()) }.to_string_lossy().into_owned();
            let path = PathBuf::from(cstr(&s.f_mntonname));
            let flags = s.f_flags as i32;
            let local = flags & libc::MNT_LOCAL != 0;
            let user_visible = path == Path::new("/") || (path.starts_with("/Volumes") && flags & libc::MNT_DONTBROWSE == 0);
            let ejectable = is_ejectable(&path, local, user_visible, crate::platform::local_volume_is_ejectable);
            // Pseudo filesystems (devfs, autofs) report no blocks: their space is unknown, not zero.
            let bytes = |blocks: u64| (s.f_blocks > 0).then(|| blocks.saturating_mul(u64::from(s.f_bsize)));
            let (free, total) = (bytes(s.f_bavail), bytes(s.f_blocks));
            Mount { path, fs_type: cstr(&s.f_fstypename), source: cstr(&s.f_mntfromname), local, user_visible, ejectable, free, total }
        })
        .collect()
}

/// Eject rules (T20): a visible network share always, a visible local volume when the platform says so
/// (asked only for those: it may block on a network mount), never the startup disk.
fn is_ejectable(path: &Path, local: bool, user_visible: bool, platform_ejectable: impl FnOnce(&Path) -> bool) -> bool {
    if !user_visible {
        return false;
    }
    !local || (path != Path::new("/") && platform_ejectable(path))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    /// The mount table is process-wide: tests that read it or fix it take turns.
    static TABLE: Mutex<()> = Mutex::new(());

    #[test]
    fn root_is_local_and_visible() {
        let _turn = TABLE.lock().unwrap_or_else(|e| e.into_inner());
        let v = refresh_mounts();
        assert!(v.iter().any(|m| m.path == Path::new("/") && m.local && !m.ejectable));
        assert!(!is_network_path(Path::new("/Users")));
    }

    #[test]
    fn ejectable_follows_the_eject_rules() {
        let never_asked = |_: &Path| -> bool { panic!("the platform is asked only for a local volume") };
        let stick = Path::new("/Volumes/Stick");
        assert!(is_ejectable(Path::new("/Volumes/share"), false, true, never_asked), "network share");
        assert!(!is_ejectable(Path::new("/"), true, true, |_| true), "startup disk");
        assert!(!is_ejectable(stick, true, false, never_asked), "hidden volume");
        assert!(!is_ejectable(Path::new("/Volumes/share"), false, false, never_asked), "hidden share");
        assert!(is_ejectable(stick, true, true, |p| p == stick), "local volume the platform ejects");
        assert!(!is_ejectable(stick, true, true, |_| false), "internal local volume");
    }

    #[test]
    fn a_network_mount_matches_in_any_case_and_through_the_data_firmlink() {
        let mount = |path: &str, local: bool| Mount {
            path: path.into(),
            fs_type: String::new(),
            source: String::new(),
            local,
            user_visible: true,
            ejectable: false,
            free: None,
            total: None,
        };
        let table = [mount("/", true), mount("/System/Volumes/Data", true), mount("/Volumes/NAS", false), mount("/Volumes/Ünï", false)];
        let network = |path: &str| mount_of(&table, Path::new(path)).is_some_and(|m| !m.local);

        assert!(network("/Volumes/NAS/a"));
        assert!(network("/volumes/nas/a"), "other case");
        assert!(network("/Volumes/üNÏ"), "other case, not ASCII");
        assert!(network("/System/Volumes/Data/Volumes/NAS/a"), "firmlink alias");
        assert!(network("/system/volumes/data/volumes/nas"), "firmlink alias in other case");
        assert!(!network("/Volumes/NASA"), "a longer name is another volume");
        assert!(!network("/System/Volumes/Data/Users/x"));
        assert!(!network("/Users/x"));
    }

    #[test]
    fn free_space_comes_from_the_longest_mount_prefix() {
        let mount = |path: &str, free: Option<u64>| Mount {
            path: path.into(),
            fs_type: String::new(),
            source: String::new(),
            local: true,
            user_visible: true,
            ejectable: false,
            free,
            total: free,
        };
        let table = [mount("/", Some(100)), mount("/Volumes/X", Some(5)), mount("/Volumes/Y", None)];

        assert_eq!(free_space_of(&table, Path::new("/Users/a")), Some(100), "root");
        assert_eq!(free_space_of(&table, Path::new("/Volumes/X/a/b")), Some(5), "the volume, not root");
        assert_eq!(free_space_of(&table, Path::new("/Volumes/XY")), Some(100), "a longer name is not /Volumes/X");
        assert_eq!(free_space_of(&table, Path::new("/Volumes/Y/a")), None, "unknown stays unknown, never root's");
        let remote = super::super::virtual_path("me@host:22", Path::new("/srv"));
        assert_eq!(free_space_at(&remote), None, "a server folder is not on the startup disk");
    }

    #[test]
    fn fixed_mounts_replace_the_kernel_table_until_reset() {
        let _turn = TABLE.lock().unwrap_or_else(|e| e.into_inner());
        let mount = |path: &str, local: bool, user_visible: bool| Mount {
            path: path.into(),
            fs_type: "apfs".into(),
            source: String::new(),
            local,
            user_visible,
            ejectable: false,
            free: None,
            total: None,
        };
        let fixed = vec![mount("/", true, true), mount("/demo/share", false, true), mount("/demo/hidden", true, false)];

        use_fixed_mounts(Some(fixed.clone()));
        let fixed_view = (mounts(), is_network_path(Path::new("/demo/share/a")), is_network_path(Path::new("/Users")));
        let mount_points = ["/demo/share", "/demo/hidden", "/demo/share/a"].map(|p| is_mount_point(Path::new(p)));
        use_fixed_mounts(None);

        assert_eq!(fixed_view.0, fixed[..2], "only the fixed visible mounts, no kernel ones");
        assert!(fixed_view.1, "a path on the fixed share is a network path");
        assert!(!fixed_view.2);
        assert_eq!(mount_points, [true, true, false], "hidden mounts count, a folder below one does not");
        assert!(refresh_mounts().iter().all(|m| !m.path.starts_with("/demo")), "reset reads the kernel again");
    }
}
