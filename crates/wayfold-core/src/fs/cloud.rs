//! Cloud drives for the sidebar: iCloud Drive and the File Provider folders in
//! `~/Library/CloudStorage`. Only folder names are listed; nothing inside a cloud folder is read.

use std::path::{Path, PathBuf};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CloudDrive {
    pub path: PathBuf,
    /// Provider name, e.g. "Google Drive"; the rest of the folder name only when two would match.
    pub label: String,
}

const ICLOUD_DRIVE: &str = "Library/Mobile Documents/com~apple~CloudDocs";
const CLOUD_STORAGE: &str = "Library/CloudStorage";

/// Folder name prefix (before the first `-`) and the provider name shown for it.
const PROVIDERS: [(&str, &str); 5] =
    [("GoogleDrive", "Google Drive"), ("OneDrive", "OneDrive"), ("ProtonDrive", "Proton Drive"), ("Dropbox", "Dropbox"), ("Box", "Box")];

/// iCloud Drive first, if present, then every folder directly in `home/Library/CloudStorage`
/// sorted by label. A missing or unreadable folder gives no entries.
pub fn cloud_drives(home: &Path) -> Vec<CloudDrive> {
    let icloud = home.join(ICLOUD_DRIVE);
    let mut drives: Vec<CloudDrive> = Vec::new();
    if icloud.is_dir() {
        drives.push(CloudDrive { path: icloud, label: "iCloud Drive".into() });
    }
    drives.extend(labelled(storage_folders(&home.join(CLOUD_STORAGE))));
    drives
}

/// Folder names from the directory listing alone (`d_type`): no stat of the cloud folders.
fn storage_folders(dir: &Path) -> Vec<(PathBuf, String)> {
    let Ok(entries) = std::fs::read_dir(dir) else { return Vec::new() };
    entries
        .filter_map(Result::ok)
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .filter_map(|e| {
            let name = e.file_name().into_string().ok()?;
            (!name.starts_with('.')).then(|| (e.path(), name))
        })
        .collect()
}

fn labelled(folders: Vec<(PathBuf, String)>) -> Vec<CloudDrive> {
    let provider_labels: Vec<String> = folders.iter().map(|(_, name)| provider_label(name)).collect();
    let mut drives: Vec<CloudDrive> = folders
        .iter()
        .zip(&provider_labels)
        .map(|((path, name), label)| {
            let shared = provider_labels.iter().filter(|l| *l == label).count() > 1;
            let rest = name.split_once('-').map(|(_, rest)| rest).filter(|_| shared);
            let label = rest.map_or_else(|| label.clone(), |rest| format!("{label} ({rest})"));
            CloudDrive { path: path.clone(), label }
        })
        .collect();
    drives.sort_by_cached_key(|d| d.label.to_lowercase());
    drives
}

fn provider_label(folder: &str) -> String {
    let prefix = folder.split_once('-').map_or(folder, |(prefix, _)| prefix);
    PROVIDERS.iter().find(|(known, _)| *known == prefix).map_or(folder, |(_, label)| label).to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fake_home(cloud_folders: &[&str]) -> tempfile::TempDir {
        let home = tempfile::tempdir().unwrap();
        for name in cloud_folders {
            std::fs::create_dir_all(home.path().join(CLOUD_STORAGE).join(name)).unwrap();
        }
        home
    }

    fn labels(home: &Path) -> Vec<String> {
        cloud_drives(home).into_iter().map(|d| d.label).collect()
    }

    #[test]
    fn no_cloud_folders_give_no_entries() {
        let home = tempfile::tempdir().unwrap();
        assert!(cloud_drives(home.path()).is_empty());
    }

    #[test]
    fn known_providers_are_labelled_by_name_and_unknown_ones_keep_the_folder_name() {
        let home = fake_home(&[
            "GoogleDrive-a@example.com",
            "OneDrive-Persönlich",
            "ProtonDrive-a@example.com-folder",
            "Dropbox",
            "Box-Box",
            "Nextcloud-x",
        ]);
        assert_eq!(labels(home.path()), ["Box", "Dropbox", "Google Drive", "Nextcloud-x", "OneDrive", "Proton Drive"]);
    }

    #[test]
    fn same_labels_are_told_apart_by_the_rest_of_the_folder_name() {
        let home = fake_home(&[
            "ProtonDrive-a@example.com-folder",
            "ProtonDrive-a@example.com-folder (27.03.26 22:10)",
            "Dropbox",
            "Dropbox-Work",
            "Box-Box",
        ]);
        assert_eq!(
            labels(home.path()),
            [
                "Box",
                "Dropbox",
                "Dropbox (Work)",
                "Proton Drive (a@example.com-folder (27.03.26 22:10))",
                "Proton Drive (a@example.com-folder)",
            ]
        );
    }

    #[test]
    fn icloud_drive_comes_first_and_files_and_hidden_folders_are_skipped() {
        let home = fake_home(&["Dropbox", ".hidden"]);
        std::fs::create_dir_all(home.path().join(ICLOUD_DRIVE)).unwrap();
        std::fs::write(home.path().join(CLOUD_STORAGE).join("OneDrive-file"), "").unwrap();

        let drives = cloud_drives(home.path());
        assert_eq!(drives.iter().map(|d| d.label.as_str()).collect::<Vec<_>>(), ["iCloud Drive", "Dropbox"]);
        assert_eq!(drives[0].path, home.path().join(ICLOUD_DRIVE));
        assert_eq!(drives[1].path, home.path().join(CLOUD_STORAGE).join("Dropbox"));
    }
}
