//! The shelf (F06 drop stack, FW-16): references to files collected from any folder, in the order
//! they were added, kept in `shelf.json`. Only paths are kept; nothing on disk is touched.

use crate::store::storage;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

pub const MAX_ITEMS: usize = 500;
const FILE: &str = "shelf";

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Shelf {
    #[serde(default, with = "storage::paths_bytes")]
    paths: Vec<PathBuf>,
    /// The last remove or Clear as (former index, path), ascending by index. Not persisted.
    #[serde(skip)]
    last_removed: Vec<(usize, PathBuf)>,
}

impl Shelf {
    /// Reads `shelf.json`; a missing or broken file gives an empty shelf.
    pub fn load() -> Self {
        storage::load::<Shelf>(FILE).sanitized()
    }

    /// Writes `shelf.json` on a worker. Saves land in call order: an older one never overwrites a newer one.
    pub fn save(&self) {
        // Resolved on the caller: tests change the data dir between runs.
        let ticket = storage::ticket(&storage::data_dir(), FILE);
        let shelf = self.clone();
        crate::pool::local().execute(move || {
            if let Err(e) = storage::save_if_latest(&ticket, &shelf) {
                tracing::warn!("saving shelf.json failed: {e}");
            }
        });
    }

    pub fn paths(&self) -> &[PathBuf] {
        &self.paths
    }

    /// Appends the absolute paths not on the shelf yet, up to `MAX_ITEMS`; returns how many were added.
    pub fn add<P: AsRef<Path>>(&mut self, paths: impl IntoIterator<Item = P>) -> usize {
        let before = self.paths.len();
        for p in paths {
            let p = p.as_ref();
            if self.paths.len() >= MAX_ITEMS {
                break;
            }
            if p.is_absolute() && !self.paths.iter().any(|x| x == p) {
                self.paths.push(p.to_path_buf());
            }
        }
        self.paths.len() - before
    }

    /// Takes `paths` off the shelf; they become the undo step unless none was on it.
    pub fn remove<P: AsRef<Path>>(&mut self, paths: &[P]) {
        let removed: Vec<_> = self
            .paths
            .iter()
            .enumerate()
            .filter(|(_, x)| paths.iter().any(|p| p.as_ref() == x.as_path()))
            .map(|(i, x)| (i, x.clone()))
            .collect();
        if removed.is_empty() {
            return;
        }
        self.paths.retain(|x| !paths.iter().any(|p| p.as_ref() == x.as_path()));
        self.last_removed = removed;
    }

    /// Empties the shelf; the whole content becomes the undo step. An empty shelf keeps the old step.
    pub fn clear(&mut self) {
        if self.paths.is_empty() {
            return;
        }
        self.last_removed = std::mem::take(&mut self.paths).into_iter().enumerate().collect();
    }

    pub fn can_undo(&self) -> bool {
        !self.last_removed.is_empty()
    }

    /// Puts the last removed items back at their former places (paths added since then stay, no
    /// duplicates, cap kept); returns false when there was nothing to undo.
    pub fn undo(&mut self) -> bool {
        if self.last_removed.is_empty() {
            return false;
        }
        for (i, p) in std::mem::take(&mut self.last_removed) {
            if self.paths.len() < MAX_ITEMS && !self.paths.contains(&p) {
                self.paths.insert(i.min(self.paths.len()), p);
            }
        }
        true
    }

    /// For each path in order, whether it no longer exists (a broken symlink still counts as there).
    /// Touches the disk: call it off the UI thread for network paths.
    pub fn missing(&self) -> Vec<bool> {
        self.paths.iter().map(|p| p.symlink_metadata().is_err()).collect()
    }

    /// The file is not trusted: relative paths and duplicates are dropped, the cap applies.
    fn sanitized(self) -> Self {
        let mut out = Shelf::default();
        out.add(self.paths);
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shelf(paths: &[&str]) -> Shelf {
        let mut s = Shelf::default();
        s.add(paths);
        s
    }

    fn names(s: &Shelf) -> Vec<&str> {
        s.paths().iter().map(|p| p.to_str().unwrap()).collect()
    }

    #[test]
    fn add_keeps_order_skips_duplicates_and_relative_paths_and_stops_at_the_cap() {
        let mut s = shelf(&["/a/one", "/b/two"]);
        assert_eq!(s.add(["/a/one", "rel/x", "/c/three", "/b/two/"]), 1);
        assert_eq!(names(&s), ["/a/one", "/b/two", "/c/three"]);

        let many: Vec<_> = (0..MAX_ITEMS + 5).map(|i| format!("/m/{i}")).collect();
        assert_eq!(s.add(&many), MAX_ITEMS - 3);
        assert_eq!(s.paths().len(), MAX_ITEMS);
    }

    #[test]
    fn undo_puts_removed_items_back_at_their_places() {
        let mut s = shelf(&["/a", "/b", "/c", "/d"]);
        s.remove(&["/b", "/d", "/not-there"]);
        assert_eq!(names(&s), ["/a", "/c"]);
        s.add(["/e"]);
        assert!(s.undo());
        assert_eq!(names(&s), ["/a", "/b", "/c", "/d", "/e"]);
        assert!(!s.can_undo() && !s.undo(), "one undo step only");
    }

    #[test]
    fn removing_nothing_keeps_the_previous_undo_step() {
        let mut s = shelf(&["/a", "/b"]);
        s.remove(&["/a"]);
        s.remove(&["/zzz"]);
        assert!(s.undo());
        assert_eq!(names(&s), ["/a", "/b"]);
    }

    #[test]
    fn undo_of_clear_restores_everything_without_duplicating_re_added_paths() {
        let mut s = shelf(&["/a", "/b", "/c"]);
        s.clear();
        assert!(s.paths().is_empty());
        s.add(["/b"]);
        s.clear();
        s.clear(); // clearing an empty shelf must not lose the undo step
        assert!(s.undo());
        assert_eq!(names(&s), ["/b"]);

        let mut s = shelf(&["/a", "/b", "/c"]);
        s.clear();
        s.add(["/b"]);
        assert!(s.undo());
        assert_eq!(names(&s), ["/a", "/b", "/c"]);
    }

    #[test]
    fn a_vanished_path_is_flagged_missing() {
        let dir = tempfile::tempdir().unwrap();
        let kept = dir.path().join("kept.txt");
        let gone = dir.path().join("gone.txt");
        let dangling = dir.path().join("dangling");
        std::fs::write(&kept, b"x").unwrap();
        std::fs::write(&gone, b"x").unwrap();
        std::os::unix::fs::symlink(dir.path().join("nowhere"), &dangling).unwrap();
        let mut s = Shelf::default();
        s.add([&kept, &gone, &dangling]);
        std::fs::remove_file(&gone).unwrap();
        assert_eq!(s.missing(), [false, true, false]);
    }

    #[test]
    fn save_and_load_round_trip_keeps_paths_but_not_the_undo_step() {
        use std::os::unix::ffi::OsStringExt;
        let dir = tempfile::tempdir().unwrap();
        let odd = PathBuf::from(std::ffi::OsString::from_vec(b"/x/\xffname".to_vec()));
        let mut s = shelf(&["/a b/one", "/c/two"]);
        s.add([&odd]);
        s.remove(&["/c/two"]);
        storage::save_in(dir.path(), FILE, &s).unwrap();

        let bytes = std::fs::read(dir.path().join("shelf.json")).unwrap();
        let back = serde_json::from_slice::<Shelf>(&bytes).unwrap().sanitized();
        assert_eq!(back.paths(), [PathBuf::from("/a b/one"), odd]);
        assert!(!back.can_undo());
    }

    #[test]
    fn load_through_the_data_dir_falls_back_safely_on_a_corrupt_or_hand_edited_file() {
        crate::ops::test_env();
        let dir = storage::data_dir();
        std::fs::write(dir.join("shelf.json"), b"{\"paths\": [\"/a\", ").unwrap();
        assert_eq!(Shelf::load(), Shelf::default());
        assert!(dir.join("shelf.broken.json").exists(), "the corrupt file is kept aside");

        std::fs::write(dir.join("shelf.json"), br#"{"paths":["/a","rel","/a","/b"]}"#).unwrap();
        assert_eq!(names(&Shelf::load()), ["/a", "/b"]);
        assert_eq!(serde_json::from_str::<Shelf>("{}").unwrap(), Shelf::default());
    }
}
