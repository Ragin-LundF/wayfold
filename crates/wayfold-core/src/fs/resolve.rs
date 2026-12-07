//! Symlink resolution that never touches a network share: a symlink into a stalled SMB/NFS mount
//! would block `std::fs::canonicalize` (and its thread) forever.

use std::collections::VecDeque;
use std::ffi::OsString;
use std::path::{Component, Path, PathBuf};

/// More hops than this means a symlink loop (the same limit as the kernel's MAXSYMLINKS).
const MAX_LINK_HOPS: usize = 40;

/// `path` with its symlinks resolved component by component with local `lstat`/`readlink` calls
/// only: once the resolved prefix lies under a network mount, the rest is appended as it is. A
/// missing component ends the walk the same way. `path` itself is returned for a symlink loop or
/// a relative `path`. A virtual (SFTP) path is returned as it is: its `..` is the server's to resolve,
/// and a local link that leads into one is not followed there.
pub fn resolve_links(path: &Path) -> PathBuf {
    resolve_links_with(path, super::is_network_path)
}

fn resolve_links_with(path: &Path, is_network: impl Fn(&Path) -> bool) -> PathBuf {
    if !path.is_absolute() || super::is_virtual(path) {
        return path.to_path_buf();
    }
    let resolved = resolve_absolute(path, is_network);
    if super::is_virtual(&resolved) { path.to_path_buf() } else { resolved }
}

fn resolve_absolute(path: &Path, is_network: impl Fn(&Path) -> bool) -> PathBuf {
    let mut pending: VecDeque<OsString> = components(path).collect();
    let mut resolved = PathBuf::from("/");
    let mut hops = 0;
    while let Some(part) = pending.pop_front() {
        // `resolved` holds no symlinks, so its parent is the real parent.
        if !apply(&mut resolved, &part) {
            continue;
        }
        if is_network(&resolved) {
            return join_lexically(resolved, pending);
        }
        let Ok(meta) = std::fs::symlink_metadata(&resolved) else {
            return join_lexically(resolved, pending);
        };
        if !meta.file_type().is_symlink() {
            continue;
        }
        hops += 1;
        if hops > MAX_LINK_HOPS {
            return path.to_path_buf();
        }
        let Ok(target) = std::fs::read_link(&resolved) else {
            return join_lexically(resolved, pending);
        };
        resolved.pop();
        for part in components(&target).collect::<Vec<_>>().into_iter().rev() {
            pending.push_front(part);
        }
    }
    resolved
}

/// Applies one path component to `path`; false for one that changes nothing (`.`).
fn apply(path: &mut PathBuf, part: &OsString) -> bool {
    match Path::new(part).components().next() {
        Some(Component::RootDir) => *path = PathBuf::from("/"),
        Some(Component::ParentDir) => {
            path.pop();
        }
        Some(Component::Normal(name)) => path.push(name),
        _ => return false,
    }
    true
}

/// The unresolved rest appended without looking at the disk; its `..` is taken lexically, as the
/// best guess for a part that is never looked into.
fn join_lexically(mut resolved: PathBuf, rest: VecDeque<OsString>) -> PathBuf {
    for part in &rest {
        apply(&mut resolved, part);
    }
    resolved
}

fn components(path: &Path) -> impl Iterator<Item = OsString> + '_ {
    path.components().map(|c| c.as_os_str().to_os_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    /// A temp root with its own symlinks resolved (macOS temp dirs sit behind `/var -> private/var`).
    fn root() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let real = std::fs::canonicalize(dir.path()).unwrap();
        (dir, real)
    }

    fn local(path: &Path) -> PathBuf {
        resolve_links_with(path, |_| false)
    }

    #[test]
    fn plain_paths_and_dot_components_resolve_lexically() {
        let (_dir, root) = root();
        std::fs::create_dir_all(root.join("a/b")).unwrap();
        assert_eq!(local(&root.join("a/b")), root.join("a/b"));
        assert_eq!(local(&root.join("a/./b/..")), root.join("a"));
        assert_eq!(local(Path::new("relative/path")), Path::new("relative/path"));
    }

    #[test]
    fn a_remote_path_stays_as_it_is_and_a_local_link_into_one_is_not_followed() {
        let escape = crate::fs::virtual_path("me@host:22", Path::new("/a")).join("../../../Users");
        assert_eq!(local(&escape), escape, "`..` in a remote path is the server's, never a way to the local disk");
        let (_dir, root) = root();
        symlink(crate::fs::virtual_path("me@host:22", Path::new("/srv")), root.join("into-remote")).unwrap();
        let through = root.join("into-remote/sub");
        assert_eq!(resolve_links(&through), through);
    }

    #[test]
    fn relative_and_absolute_links_and_chains_resolve_like_canonicalize() {
        let (_dir, root) = root();
        std::fs::create_dir_all(root.join("real/sub")).unwrap();
        symlink("real", root.join("rel")).unwrap();
        symlink(root.join("real/sub"), root.join("abs")).unwrap();
        std::fs::create_dir(root.join("links")).unwrap();
        symlink("../rel/sub", root.join("links/up")).unwrap();
        symlink("up", root.join("links/chain")).unwrap();

        for link in ["rel/sub", "abs", "links/up", "links/chain", "links/chain/.."] {
            let path = root.join(link);
            assert_eq!(local(&path), std::fs::canonicalize(&path).unwrap(), "{link}");
        }
    }

    #[test]
    fn a_missing_component_keeps_the_rest_as_it_is() {
        let (_dir, root) = root();
        std::fs::create_dir(root.join("real")).unwrap();
        symlink("real", root.join("link")).unwrap();
        assert_eq!(local(&root.join("link/gone/deeper")), root.join("real/gone/deeper"));
        assert_eq!(local(&root.join("link/gone/../x/./y/..")), root.join("real/x"), "`..` in the rest");
    }

    #[test]
    fn a_symlink_loop_gives_the_path_back() {
        let (_dir, root) = root();
        symlink("b", root.join("a")).unwrap();
        symlink("a", root.join("b")).unwrap();
        symlink("self", root.join("self")).unwrap();
        assert_eq!(local(&root.join("a/x")), root.join("a/x"));
        assert_eq!(local(&root.join("self")), root.join("self"));
    }

    #[test]
    fn a_link_into_a_network_mount_stops_at_the_mount_without_looking_inside() {
        let (_dir, root) = root();
        let mount = root.join("Volumes/nas");
        // Inside the "share": a link that resolving would follow if it looked.
        std::fs::create_dir_all(&mount).unwrap();
        std::fs::create_dir(root.join("elsewhere")).unwrap();
        symlink(root.join("elsewhere"), mount.join("sub")).unwrap();
        std::fs::create_dir(root.join("home")).unwrap();
        symlink(&mount, root.join("home/nas")).unwrap();
        // A mount point that does not even exist on disk.
        symlink(root.join("Volumes/gone"), root.join("home/gone")).unwrap();
        let network = |p: &Path| p.starts_with(&mount) || p.starts_with(root.join("Volumes/gone"));

        assert_eq!(resolve_links_with(&root.join("home/nas/sub/x"), network), mount.join("sub/x"));
        assert_eq!(resolve_links_with(&root.join("home/gone/a/b"), network), root.join("Volumes/gone/a/b"));
        assert_eq!(resolve_links_with(&root.join("home/nas/sub/../y"), network), mount.join("y"), "`..` in the rest");
    }
}
