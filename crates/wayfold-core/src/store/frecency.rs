//! Folder visit history (FW-18): folders ranked by frecency (visit count weighted by recency) and
//! filtered by a fuzzy query. Feeds "Move/copy to…" and "Go to folder". Kept in `frecency.json`.

use crate::store::storage;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

pub const MAX_FOLDERS: usize = 500;
const FILE: &str = "frecency";
const HALF_LIFE_SECS: f64 = 14.0 * 24.0 * 3600.0;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Visit {
    #[serde(with = "storage::path_bytes")]
    path: PathBuf,
    count: u32,
    /// Unix seconds of the latest visit.
    last: u64,
}

impl Visit {
    /// `count` halved every 14 days since the last visit.
    fn score(&self, now: u64) -> f64 {
        let age = now.saturating_sub(self.last) as f64;
        f64::from(self.count) * 0.5f64.powf(age / HALF_LIFE_SECS)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Frecency {
    #[serde(default)]
    visits: Vec<Visit>,
}

impl Frecency {
    /// Reads `frecency.json`; a missing or broken file gives an empty history.
    pub fn load() -> Self {
        storage::load::<Frecency>(FILE).sanitized()
    }

    /// Writes `frecency.json` on a worker. Saves land in call order: an older one never overwrites a newer one.
    pub fn save(&self) {
        // Resolved on the caller: tests change the data dir between runs.
        let ticket = storage::ticket(&storage::data_dir(), FILE);
        let history = self.clone();
        crate::pool::local().execute(move || {
            if let Err(e) = storage::save_if_latest(&ticket, &history) {
                tracing::warn!("saving frecency.json failed: {e}");
            }
        });
    }

    /// Writes `frecency.json` on this thread (for quitting); background saves still queued are skipped.
    pub fn save_now(&self) {
        let ticket = storage::ticket(&storage::data_dir(), FILE);
        if let Err(e) = storage::save_if_latest(&ticket, self) {
            tracing::warn!("saving frecency.json failed: {e}");
        }
    }

    /// Counts a visit of the absolute folder `path` now.
    pub fn record(&mut self, path: &Path) {
        self.record_at(path, now_secs());
    }

    /// The folders matching `query` (see `fuzzy_positions`), best first: folders whose last component
    /// matches the query's last part come before the rest, then higher frecency wins.
    pub fn ranked(&self, query: &str) -> Vec<&Path> {
        self.ranked_at(query, now_secs())
    }

    /// Every folder, the latest visit first (a later first visit wins a tie within one second).
    pub fn latest_first(&self) -> Vec<&Path> {
        let mut visits: Vec<&Visit> = self.visits.iter().rev().collect();
        visits.sort_by_key(|v| std::cmp::Reverse(v.last));
        visits.into_iter().map(|v| v.path.as_path()).collect()
    }

    /// Forgets the folder `path`.
    pub fn remove(&mut self, path: &Path) {
        self.visits.retain(|v| v.path != path);
    }

    fn record_at(&mut self, path: &Path, now: u64) {
        if !path.is_absolute() {
            return;
        }
        if let Some(v) = self.visits.iter_mut().find(|v| v.path == path) {
            v.count = v.count.saturating_add(1);
            v.last = v.last.max(now);
            return;
        }
        if self.visits.len() >= MAX_FOLDERS {
            self.drop_weakest(now);
        }
        self.visits.push(Visit { path: path.to_path_buf(), count: 1, last: now });
    }

    fn drop_weakest(&mut self, now: u64) {
        let weakest = self.visits.iter().enumerate().min_by(|(_, a), (_, b)| a.score(now).total_cmp(&b.score(now))).map(|(i, _)| i);
        if let Some(i) = weakest {
            self.visits.swap_remove(i);
        }
    }

    fn ranked_at(&self, query: &str, now: u64) -> Vec<&Path> {
        let last_part = query.split_whitespace().last();
        let mut hits: Vec<(bool, f64, &Path)> = self
            .visits
            .iter()
            .filter_map(|v| {
                fuzzy_positions(query, &v.path.to_string_lossy())?;
                let name = v.path.file_name().map(|n| n.to_string_lossy());
                let in_name = match (last_part, name) {
                    (Some(last), Some(name)) => fuzzy_positions(last, &name).is_some(),
                    _ => false,
                };
                Some((in_name, v.score(now), v.path.as_path()))
            })
            .collect();
        hits.sort_by(|a, b| b.0.cmp(&a.0).then(b.1.total_cmp(&a.1)));
        hits.into_iter().map(|(_, _, p)| p).collect()
    }

    /// The file is not trusted: relative paths and duplicates are dropped, the cap applies.
    fn sanitized(mut self) -> Self {
        let mut seen = std::collections::HashSet::new();
        self.visits.retain(|v| v.path.is_absolute() && seen.insert(v.path.clone()));
        self.visits.truncate(MAX_FOLDERS);
        self
    }
}

/// Byte offsets in `text` of the query's letters, each found after the previous one, ignoring case
/// and the query's spaces ("wf ui" matches ".../wayfold/src/ui", "vsc" "Visual Studio Code").
/// `None` when a letter is missing; an empty query matches everything with no offsets.
pub fn fuzzy_positions(query: &str, text: &str) -> Option<Vec<usize>> {
    let mut rest = text.char_indices();
    query.chars().filter(|q| !q.is_whitespace()).map(|q| rest.find(|&(_, t)| same_letter(t, q)).map(|(at, _)| at)).collect()
}

fn same_letter(a: char, b: char) -> bool {
    a == b || a.to_lowercase().eq(b.to_lowercase())
}

fn now_secs() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

#[cfg(test)]
mod tests {
    use super::*;

    const DAY: u64 = 24 * 3600;
    const NOW: u64 = 1_000 * DAY;

    fn visit(h: &mut Frecency, path: &str, times: u32, at: u64) {
        for _ in 0..times {
            h.record_at(Path::new(path), at);
        }
    }

    fn names<'a>(paths: &[&'a Path]) -> Vec<&'a str> {
        paths.iter().map(|p| p.to_str().unwrap()).collect()
    }

    #[test]
    fn ranking_weighs_visit_count_by_recency_with_a_fourteen_day_half_life() {
        let mut h = Frecency::default();
        visit(&mut h, "/old-often", 10, NOW - 28 * DAY); // 10 / 4 = 2.5
        visit(&mut h, "/fresh-few", 3, NOW); // 3
        visit(&mut h, "/week-often", 10, NOW - 7 * DAY); // ~7.07
        visit(&mut h, "/fresh-once", 1, NOW);
        assert_eq!(names(&h.ranked_at("", NOW)), ["/week-often", "/fresh-few", "/old-often", "/fresh-once"]);
    }

    #[test]
    fn relative_paths_are_not_recorded_and_repeat_visits_count_up() {
        let mut h = Frecency::default();
        visit(&mut h, "rel/dir", 1, NOW);
        visit(&mut h, "/a", 2, NOW);
        assert_eq!(h.visits, [Visit { path: "/a".into(), count: 2, last: NOW }]);
    }

    #[test]
    fn latest_first_orders_by_the_last_visit_and_a_later_folder_wins_a_tie() {
        let mut h = Frecency::default();
        visit(&mut h, "/revisited", 1, NOW - 2 * DAY);
        visit(&mut h, "/old", 5, NOW - DAY);
        visit(&mut h, "/tie-first", 1, NOW - 3);
        visit(&mut h, "/tie-second", 1, NOW - 3);
        visit(&mut h, "/revisited", 1, NOW);
        assert_eq!(names(&h.latest_first()), ["/revisited", "/tie-second", "/tie-first", "/old"]);
    }

    #[test]
    fn the_cap_drops_the_weakest_folder_for_a_new_one() {
        let mut h = Frecency::default();
        for i in 0..MAX_FOLDERS {
            visit(&mut h, &format!("/f/{i}"), 2, NOW);
        }
        h.visits[3].last = NOW - 90 * DAY;
        visit(&mut h, "/new", 1, NOW);
        assert_eq!(h.visits.len(), MAX_FOLDERS);
        assert!(!h.visits.iter().any(|v| v.path == Path::new("/f/3")), "the stalest folder goes");
        assert!(h.visits.iter().any(|v| v.path == Path::new("/new")));
    }

    #[test]
    fn parts_must_match_in_order_and_a_last_component_match_ranks_first() {
        let mut h = Frecency::default();
        visit(&mut h, "/Users/me/wayfold/crates/wayfold/src/ui", 1, NOW);
        visit(&mut h, "/Users/me/wayfold/ui-kit/docs", 5, NOW);
        visit(&mut h, "/Users/me/music", 9, NOW);
        assert_eq!(
            names(&h.ranked_at("WF ui", NOW)),
            ["/Users/me/wayfold/crates/wayfold/src/ui", "/Users/me/wayfold/ui-kit/docs"],
            "case-insensitive; the name match beats the more frequent folder"
        );
        assert!(h.ranked_at("ui wf", NOW).is_empty(), "parts keep their order");
        assert_eq!(names(&h.ranked_at("musi", NOW)), ["/Users/me/music"]);
        assert!(h.ranked_at("xyz", NOW).is_empty());
    }

    #[test]
    fn fuzzy_positions_are_byte_offsets_of_the_letters_in_order() {
        assert_eq!(fuzzy_positions("vsc", "Visual Studio Code"), Some(vec![0, 2, 14]));
        assert_eq!(fuzzy_positions("ÄP p", "Bär App"), Some(vec![1, 6, 7]), "any case, spaces skipped, multi-byte letters");
        assert_eq!(fuzzy_positions("cv", "Visual Studio Code"), None, "letters keep their order");
        assert_eq!(fuzzy_positions("", "Preview"), Some(vec![]));
    }

    #[test]
    fn save_and_load_round_trip_keeps_counts_times_and_odd_names() {
        use std::os::unix::ffi::OsStringExt;
        let dir = tempfile::tempdir().unwrap();
        let odd = PathBuf::from(std::ffi::OsString::from_vec(b"/x/\xffname".to_vec()));
        let mut h = Frecency::default();
        visit(&mut h, "/a b/one", 3, NOW - DAY);
        h.record_at(&odd, NOW);
        storage::save_in(dir.path(), FILE, &h).unwrap();

        let bytes = std::fs::read(dir.path().join("frecency.json")).unwrap();
        assert_eq!(serde_json::from_slice::<Frecency>(&bytes).unwrap().sanitized(), h);
    }

    #[test]
    fn load_through_the_data_dir_falls_back_safely_on_a_corrupt_or_hand_edited_file() {
        crate::ops::test_env();
        let dir = storage::data_dir();
        std::fs::write(dir.join("frecency.json"), b"{\"visits\": [").unwrap();
        assert_eq!(Frecency::load(), Frecency::default());
        assert!(dir.join("frecency.broken.json").exists(), "the corrupt file is kept aside");

        let edited = br#"{"visits":[{"path":"/a","count":2,"last":5},{"path":"rel","count":1,"last":5},
            {"path":"/a","count":9,"last":9}]}"#;
        std::fs::write(dir.join("frecency.json"), edited).unwrap();
        assert_eq!(Frecency::load().visits, [Visit { path: "/a".into(), count: 2, last: 5 }]);
        assert_eq!(serde_json::from_str::<Frecency>("{}").unwrap(), Frecency::default());
    }
}
