//! Named workspaces (FW-29): a window's session plus its terminal, kept as a list in
//! `workspaces.json`. Panes come back through `restore_panes`, so missing folders open home.

use crate::app::state::{Session, existing_or_home};
use serde::{Deserialize, Serialize};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use wayfold_core::store::storage::{self, path_bytes};

/// Storage name of the list (`storage::load::<Vec<SavedWorkspace>>(WORKSPACES_FILE)`).
pub const WORKSPACES_FILE: &str = "workspaces";

#[derive(Serialize, Deserialize, Debug, PartialEq)]
pub struct SavedWorkspace {
    pub name: String,
    /// Panes (two = split), tabs with location, view and sort, the active pane and filters.
    pub session: Session,
    /// `None` when the window never opened a terminal. Running processes are not kept.
    #[serde(default)]
    pub terminal: Option<SavedTerminal>,
}

/// The saved list, read afresh from disk.
pub fn load_all() -> Vec<SavedWorkspace> {
    storage::load(WORKSPACES_FILE)
}

/// Reads the list, changes it and writes it back at once, so a change another window saved in
/// between is never lost. Runs on the UI thread: a small file in the app's data folder.
/// The `bool` is true when an unparsable list was moved aside to `workspaces.broken.json`.
pub fn update_all<R>(change: impl FnOnce(&mut Vec<SavedWorkspace>) -> R) -> io::Result<(R, bool)> {
    update_in(&storage::data_dir(), change)
}

fn update_in<R>(dir: &Path, change: impl FnOnce(&mut Vec<SavedWorkspace>) -> R) -> io::Result<(R, bool)> {
    let (mut list, broken) = read_in(dir)?;
    let result = change(&mut list);
    storage::save_in(dir, WORKSPACES_FILE, &list)?;
    Ok((result, broken))
}

/// Like `load_all`, but a read error other than a missing file is returned, so a save never
/// replaces a list it could not read. The `bool` is true when the list was moved aside as broken.
pub fn read_all() -> io::Result<(Vec<SavedWorkspace>, bool)> {
    read_in(&storage::data_dir())
}

fn read_in(dir: &Path) -> io::Result<(Vec<SavedWorkspace>, bool)> {
    match fs::read(dir.join(format!("{WORKSPACES_FILE}.json"))) {
        Ok(bytes) => match serde_json::from_slice(&bytes) {
            Ok(list) => Ok((list, false)),
            // load_in moves the (unchanged) unparsable file aside before it hands back the defaults.
            Err(_) => Ok((storage::load_in(dir, WORKSPACES_FILE), true)),
        },
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok((Vec::new(), false)),
        Err(e) => Err(e),
    }
}

#[derive(Serialize, Deserialize, Debug, PartialEq)]
pub struct SavedTerminal {
    #[serde(with = "path_bytes")]
    pub folder: PathBuf,
    pub open: bool,
}

impl SavedTerminal {
    /// Where a restored terminal starts: the saved folder, or home when it is gone.
    pub fn start_folder(&self, home: &Path) -> PathBuf {
        existing_or_home(&self.folder, home)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::state::{Filters, SessionPane, SessionTab, Sort, SortKey, ViewMode, restore_panes};
    use std::os::unix::fs::PermissionsExt as _;

    fn tab(location: PathBuf, view: ViewMode, sort: Sort) -> SessionTab {
        SessionTab { location, view, sort, color: None }
    }

    #[test]
    fn a_saved_workspace_round_trips_and_restores_missing_folders_as_home() {
        let data = tempfile::tempdir().unwrap();
        let root = tempfile::tempdir().unwrap();
        let (home, docs, music) = (root.path().join("home"), root.path().join("docs"), root.path().join("music"));
        for d in [&home, &docs, &music] {
            fs::create_dir(d).unwrap();
        }
        let gone = root.path().join("gone");
        let by_size = Sort { key: SortKey::Size, ascending: false, ..Sort::default() };
        let saved = vec![SavedWorkspace {
            name: "Photos ünd more".into(),
            session: Session {
                panes: vec![
                    SessionPane {
                        tabs: vec![tab(docs.clone(), ViewMode::List, Sort::default()), tab(gone.clone(), ViewMode::Icons, by_size)],
                        active: 1,
                    },
                    SessionPane { tabs: vec![tab(music.clone(), ViewMode::Columns, Sort::default())], active: 0 },
                ],
                active_pane: 1,
                filters: Filters { show_hidden: true, show_system: false },
            },
            terminal: Some(SavedTerminal { folder: gone.clone(), open: true }),
        }];

        storage::save_in(data.path(), WORKSPACES_FILE, &saved).unwrap();
        let loaded: Vec<SavedWorkspace> = storage::load_in(data.path(), WORKSPACES_FILE);
        assert_eq!(loaded, saved);

        let ws = &loaded[0];
        let (panes, active_pane) = restore_panes(&ws.session, &home);
        assert_eq!(active_pane, 1, "split with the second pane active");
        let left: Vec<_> = panes[0].tabs.iter().map(|t| (t.location.clone(), t.view, t.sort)).collect();
        assert_eq!(
            left,
            [(docs, ViewMode::List, Sort::default()), (home.clone(), ViewMode::Icons, by_size)],
            "the missing folder opens home, view and sort stay"
        );
        assert_eq!(panes[0].active, 1);
        assert_eq!((panes[1].tab().location.clone(), panes[1].tab().view), (music, ViewMode::Columns));
        let terminal = ws.terminal.as_ref().unwrap();
        assert!(terminal.open);
        assert_eq!(terminal.start_folder(&home), home, "a missing terminal folder starts at home");
    }

    #[test]
    fn a_workspace_without_terminal_loads_and_a_missing_file_is_an_empty_list() {
        let data = tempfile::tempdir().unwrap();
        assert!(storage::load_in::<Vec<SavedWorkspace>>(data.path(), WORKSPACES_FILE).is_empty());
        fs::write(data.path().join("workspaces.json"), r#"[{"name":"A","session":{"panes":[],"active_pane":0}}]"#).unwrap();
        let loaded: Vec<SavedWorkspace> = storage::load_in(data.path(), WORKSPACES_FILE);
        assert_eq!(loaded[0].terminal, None);
        assert_eq!(loaded[0].session.filters, Filters::default());
    }

    #[test]
    fn an_unreadable_list_is_never_overwritten_on_save() {
        let data = tempfile::tempdir().unwrap();
        let file = data.path().join("workspaces.json");
        fs::write(&file, r#"[{"name":"Keep","session":{"panes":[],"active_pane":0}}]"#).unwrap();
        fs::set_permissions(&file, fs::Permissions::from_mode(0o000)).unwrap();
        if fs::read(&file).is_ok() {
            return; // running as root: permissions do not stop the read
        }
        let result = update_in(data.path(), |list| list.clear());
        fs::set_permissions(&file, fs::Permissions::from_mode(0o644)).unwrap();
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::PermissionDenied);
        let kept: Vec<SavedWorkspace> = storage::load_in(data.path(), WORKSPACES_FILE);
        assert_eq!(kept[0].name, "Keep");
    }

    #[test]
    fn a_broken_list_is_kept_aside_and_reported() {
        let data = tempfile::tempdir().unwrap();
        fs::write(data.path().join("workspaces.json"), b"{not json").unwrap();
        let (count, broken) = update_in(data.path(), |list| list.len()).unwrap();
        assert_eq!((count, broken), (0, true));
        assert_eq!(fs::read(data.path().join("workspaces.broken.json")).unwrap(), b"{not json");
    }
}
