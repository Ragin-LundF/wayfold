//! The app-wide folder visit history (FW-20): every navigation counts a visit, the ⌘K palette
//! offers the best matches as "Go to folder" results.

use gpui_kit::{App, Global};
use std::path::{Path, PathBuf};
use wayfold_core::store::frecency::Frecency;

/// Folder results the palette shows at most: enough to pick from, few enough to keep commands in view.
pub const PALETTE_HITS: usize = 5;
/// Folder results the move/copy dialog shows at most.
pub const DESTINATION_HITS: usize = 20;

pub struct FolderHistory {
    store: Frecency,
}

impl Global for FolderHistory {}

/// Loads the history. Folders that are gone stay (their disk may only be unplugged); a palette
/// pick of one forgets it (`forget`).
pub fn init(cx: &mut App) {
    cx.set_global(FolderHistory { store: Frecency::load() });
}

/// Counts a visit of `folder` and saves the history, like the recent folders in the prefs.
pub fn record(folder: &Path, cx: &mut App) {
    let history = cx.global_mut::<FolderHistory>();
    history.store.record(folder);
    history.store.save();
}

/// Forgets `folder` (it is no longer a folder) and saves the history.
pub fn forget(folder: &Path, cx: &mut App) {
    let history = cx.global_mut::<FolderHistory>();
    history.store.remove(folder);
    history.store.save();
}

/// A copy of the history, for a worker (the Overview's "Jump back in", RD-19).
pub fn snapshot(cx: &App) -> Frecency {
    cx.global::<FolderHistory>().store.clone()
}

/// Writes the history on this thread, for quitting.
pub fn save_now(cx: &App) {
    if let Some(history) = cx.try_global::<FolderHistory>() {
        history.store.save_now();
    }
}

/// The best folders for the palette query; none for an empty query (the command list stays as before).
pub fn palette_hits(query: &str, cx: &App) -> Vec<PathBuf> {
    if query.trim().is_empty() {
        return Vec::new();
    }
    cx.global::<FolderHistory>().store.ranked(query).into_iter().take(PALETTE_HITS).map(Path::to_path_buf).collect()
}

/// Move/copy targets (FW-19): the best matches for `query`, or the top-ranked folders for an empty one,
/// leaving out folders for which `excluded` holds.
pub fn destination_hits(query: &str, excluded: impl Fn(&Path) -> bool, cx: &App) -> Vec<PathBuf> {
    let ranked = cx.global::<FolderHistory>().store.ranked(query);
    ranked.into_iter().filter(|p| !excluded(p)).take(DESTINATION_HITS).map(Path::to_path_buf).collect()
}

/// Forgets every visit and writes the empty history at once.
pub fn clear(cx: &mut App) {
    let history = cx.global_mut::<FolderHistory>();
    history.store = Frecency::default();
    history.store.save();
}

/// Whether the palette lists commands before folders: a command label starts with the query or has
/// a word that does ("new" -> "New Tab", "sort s" -> "Sort by Size"). A match inside a word is weak.
pub fn commands_first(query: &str, labels: &[&str]) -> bool {
    let query = query.trim().to_lowercase();
    if query.is_empty() {
        return false;
    }
    labels.iter().map(|l| l.to_lowercase()).any(|l| l.starts_with(&query) || l.contains(&format!(" {query}")))
}

#[cfg(test)]
mod tests {
    use super::commands_first;

    #[test]
    fn commands_lead_only_when_the_query_starts_a_word_of_a_label() {
        let labels = ["New Tab", "Sort by Size"];
        assert!(commands_first("new", &labels));
        assert!(commands_first("SIZE", &labels));
        assert!(commands_first("sort by s", &labels));
        assert!(!commands_first("ab", &labels), "inside a word only");
        assert!(!commands_first("projects", &labels));
        assert!(!commands_first("  ", &labels), "an empty query does not count");
    }
}
