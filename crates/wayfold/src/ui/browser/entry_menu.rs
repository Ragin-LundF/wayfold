//! Items of the browser's right-click menus (spec 10 T16): only what fits the target and what the
//! item's handler accepts. Handlers keep their own guards for shortcuts and the palette.

use crate::app::actions::*;
use crate::app::settings_model::FolderClick;
use gpui_kit::Action;
use wayfold_core::archive::ArchiveFormat;
use wayfold_core::fs::{Entry, Kind};

/// Shown label, Lucide icon name and the action the item dispatches.
pub type MenuItem = (&'static str, &'static str, Box<dyn Action>);

/// Menu for right-clicked entries; `selection` is what the actions act on (it holds the clicked entry).
/// Folders get the extra open item the Browser setting picks (spec 10, R9).
/// Groups are separated in the menu; empty groups are dropped, so no separator leads, trails or doubles.
pub fn entry_menu(selection: &[Entry], clipboard_has_items: bool, folder_click: FolderClick) -> Vec<Vec<MenuItem>> {
    let count = selection.len();
    // Open With, Show Original, Rename and Extract act on the focused entry only, so they need a single item.
    let single = selection.first().filter(|_| count == 1);
    let single_dir = single.is_some_and(Entry::is_dir);
    let all_dirs = count > 0 && selection.iter().all(Entry::is_dir);
    let any_dir = selection.iter().any(Entry::is_dir);
    let single_archive = single.is_some_and(|e| !e.is_dir() && ArchiveFormat::detect(&e.path).is_some());
    groups([
        vec![
            Some(item("Open", if all_dirs { "folder-open" } else { "square-arrow-out-up-right" }, OpenItems)),
            all_dirs.then(|| match folder_click {
                FolderClick::NewTab => item("Open in New Tab", "square-plus", OpenInNewTab),
                FolderClick::NewWindow => item("Open in New Window", "app-window", OpenInNewWindow),
            }),
            single.filter(|e| opens_with(e)).map(|_| item("Open With…", "blocks", OpenWith)),
            Some(item("Share…", "share", Share)),
            // shortcut: Finder alias files list as plain files, so only symlinks get the item; detect
            // aliases in the listing if users miss it (the palette's Show Original handles both).
            single.filter(|e| matches!(e.kind, Kind::Symlink { .. })).map(|_| item("Show Original", "locate", RevealOriginal)),
        ],
        vec![
            Some(item("Copy", "copy", CopyItems)),
            Some(item("Cut", "scissors", CutItems)),
            (clipboard_has_items && single_dir).then(|| item("Paste", "clipboard-paste", PasteIntoFolder)),
        ],
        vec![
            Some(item("Copy Path", "route", CopyPath)),
            Some(item("Copy Quoted Path", "quote", CopyQuotedPath)),
            Some(item("Copy File URL", "link", CopyFileUrl)),
            Some(item("Copy Relative Path", "corner-down-right", CopyRelativePath)),
            Some(item("Copy Name", "type", CopyName)),
        ],
        vec![
            (count == 1).then(|| item("Rename", "pencil", RenameItem)),
            (count >= 2).then(|| item("Batch Rename…", "replace-all", BatchRename)),
            Some(item("Duplicate", "copy-plus", DuplicateItems)),
            Some(item("Make Alias", "file-symlink", MakeAlias)),
            Some(item("Tags…", "tag", EditTags)),
            single_dir.then(|| item("Add to Favorites", "star", AddFavorite)),
            Some(item("Add to Shelf", "inbox", AddToShelf)),
        ],
        vec![
            Some(item(if any_dir { "Get Info / Folder Size" } else { "Get Info" }, "info", GetInfo)),
            Some(item("Permissions…", "lock", EditPermissions)),
            Some(item("Compress…", "package", CreateArchive)),
            single_archive.then(|| item("Extract…", "package-open", ExtractArchive)),
            (count == 2 && all_dirs).then(|| item("Compare Folders…", "git-compare", CompareFolders)),
            single_dir.then(|| item("Analyze Disk Usage…", "chart-pie", AnalyzeDiskUsage)),
        ],
        vec![Some(item("Move to Trash", "trash", TrashItems))],
    ])
}

/// Open With fits files and `.app` bundles, never folders or broken links.
pub fn opens_with(entry: &Entry) -> bool {
    !matches!(entry.kind, Kind::Symlink { broken: true, .. }) && (!entry.is_dir() || entry.extension() == "app")
}

/// Menu for the empty area of a folder view.
pub fn background_menu(clipboard_has_items: bool) -> Vec<Vec<MenuItem>> {
    groups([
        vec![
            Some(item("New Folder", "folder-plus", NewFolder)),
            Some(item("New File", "file-plus", NewFile)),
            clipboard_has_items.then(|| item("Paste", "clipboard-paste", PasteItems)),
        ],
        vec![
            Some(item("as Icons", "layout-grid", ViewIcons)),
            Some(item("as List", "list", ViewList)),
            Some(item("as Columns", "columns-3", ViewColumns)),
        ],
        vec![
            Some(item("Get Info / Folder Size", "info", GetInfo)),
            Some(item("Add to Favorites", "star", AddFavorite)),
            Some(item("Analyze Disk Usage…", "chart-pie", AnalyzeDiskUsage)),
        ],
    ])
}

/// Inserted after Open for a single item in search results.
pub fn show_in_enclosing_folder() -> MenuItem {
    item("Show in Enclosing Folder", "folder-search", ShowInEnclosingFolder)
}

fn item(label: &'static str, icon: &'static str, action: impl Action) -> MenuItem {
    (label, icon, Box::new(action))
}

fn groups<const N: usize>(groups: [Vec<Option<MenuItem>>; N]) -> Vec<Vec<MenuItem>> {
    groups.into_iter().map(|g| g.into_iter().flatten().collect::<Vec<_>>()).filter(|g| !g.is_empty()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use wayfold_core::fs::Visibility;

    fn entry(name: &str, kind: Kind) -> Entry {
        Entry {
            path: PathBuf::from("/work").join(name),
            name: name.into(),
            kind,
            size: None,
            modified: None,
            visibility: Visibility::Normal,
            error: None,
            tags: Vec::new(),
        }
    }

    fn file(name: &str) -> Entry {
        entry(name, Kind::File)
    }

    fn folder(name: &str) -> Entry {
        entry(name, Kind::Dir)
    }

    fn labels(groups: &[Vec<MenuItem>]) -> Vec<Vec<&'static str>> {
        groups.iter().map(|g| g.iter().map(|(label, ..)| *label).collect()).collect()
    }

    fn flat(groups: &[Vec<MenuItem>]) -> Vec<&'static str> {
        labels(groups).concat()
    }

    #[test]
    fn a_folder_opens_in_a_new_tab_takes_a_paste_and_never_offers_open_with() {
        let menu = entry_menu(&[folder("photos")], true, FolderClick::NewTab);
        assert_eq!(
            labels(&menu),
            [
                vec!["Open", "Open in New Tab", "Share…"],
                vec!["Copy", "Cut", "Paste"],
                vec!["Copy Path", "Copy Quoted Path", "Copy File URL", "Copy Relative Path", "Copy Name"],
                vec!["Rename", "Duplicate", "Make Alias", "Tags…", "Add to Favorites", "Add to Shelf"],
                vec!["Get Info / Folder Size", "Permissions…", "Compress…", "Analyze Disk Usage…"],
                vec!["Move to Trash"],
            ]
        );
        assert_eq!(menu[1][2].2.name(), PasteIntoFolder.name(), "Paste on a folder pastes into it");
    }

    #[test]
    fn a_file_offers_open_with_but_no_folder_items_or_paste() {
        assert_eq!(
            labels(&entry_menu(&[file("notes.txt")], true, FolderClick::NewTab)),
            [
                vec!["Open", "Open With…", "Share…"],
                vec!["Copy", "Cut"],
                vec!["Copy Path", "Copy Quoted Path", "Copy File URL", "Copy Relative Path", "Copy Name"],
                vec!["Rename", "Duplicate", "Make Alias", "Tags…", "Add to Shelf"],
                vec!["Get Info", "Permissions…", "Compress…"],
                vec!["Move to Trash"],
            ]
        );
    }

    #[test]
    fn an_app_bundle_is_a_folder_that_also_offers_open_with() {
        let menu = flat(&entry_menu(&[folder("Calc.app")], false, FolderClick::NewTab));
        assert!(menu.contains(&"Open With…") && menu.contains(&"Open in New Tab"), "{menu:?}");
    }

    #[test]
    fn only_a_single_archive_offers_extract() {
        assert!(flat(&entry_menu(&[file("a.zip")], false, FolderClick::NewTab)).contains(&"Extract…"));
        assert!(
            !flat(&entry_menu(&[file("a.zip"), file("b.tar.gz")], false, FolderClick::NewTab)).contains(&"Extract…"),
            "extracts only one"
        );
        assert!(!flat(&entry_menu(&[file("a.zip"), file("b.txt")], false, FolderClick::NewTab)).contains(&"Extract…"));
        assert!(!flat(&entry_menu(&[folder("x.zip")], false, FolderClick::NewTab)).contains(&"Extract…"), "a folder named like an archive");
    }

    #[test]
    fn only_links_show_their_original() {
        let link = entry("link", Kind::Symlink { to_dir: false, broken: false });
        let folder_link = entry("dir-link", Kind::Symlink { to_dir: true, broken: false });
        assert!(flat(&entry_menu(&[link], false, FolderClick::NewTab)).contains(&"Show Original"));
        assert!(flat(&entry_menu(&[folder_link], false, FolderClick::NewTab)).contains(&"Show Original"));
        assert!(!flat(&entry_menu(&[file("a.txt")], false, FolderClick::NewTab)).contains(&"Show Original"));
        assert!(!flat(&entry_menu(&[folder("d")], false, FolderClick::NewTab)).contains(&"Show Original"));
    }

    #[test]
    fn a_broken_link_shows_its_original_but_offers_no_open_with() {
        let menu = flat(&entry_menu(&[entry("gone", Kind::Symlink { to_dir: false, broken: true })], false, FolderClick::NewTab));
        assert!(menu.contains(&"Show Original") && !menu.contains(&"Open With…"), "{menu:?}");
        assert!(
            flat(&entry_menu(&[entry("link", Kind::Symlink { to_dir: false, broken: false })], false, FolderClick::NewTab))
                .contains(&"Open With…")
        );
    }

    #[test]
    fn a_multi_selection_batch_renames_and_drops_single_item_actions() {
        let menu = flat(&entry_menu(&[file("a.txt"), folder("d"), file("b.txt")], true, FolderClick::NewTab));
        assert!(menu.contains(&"Batch Rename…") && menu.contains(&"Make Alias") && menu.contains(&"Get Info / Folder Size"), "{menu:?}");
        assert!(menu.contains(&"Share…"), "sharing takes several items: {menu:?}");
        for hidden in ["Rename", "Open With…", "Open in New Tab", "Paste", "Add to Favorites", "Analyze Disk Usage…", "Compare Folders…"]
        {
            assert!(!menu.contains(&hidden), "{hidden} in {menu:?}");
        }
    }

    #[test]
    fn two_folders_compare_and_open_in_new_tabs() {
        let menu = flat(&entry_menu(&[folder("a"), folder("b")], false, FolderClick::NewTab));
        assert!(menu.contains(&"Compare Folders…") && menu.contains(&"Open in New Tab"), "{menu:?}");
        assert!(!menu.contains(&"Add to Favorites") && !menu.contains(&"Analyze Disk Usage…"), "one-folder tools: {menu:?}");
        assert!(!flat(&entry_menu(&[folder("a"), folder("b"), folder("c")], false, FolderClick::NewTab)).contains(&"Compare Folders…"));
        assert!(!flat(&entry_menu(&[folder("a"), file("b")], false, FolderClick::NewTab)).contains(&"Compare Folders…"));
    }

    #[test]
    fn an_empty_clipboard_hides_paste_in_both_menus() {
        assert!(!flat(&entry_menu(&[folder("d")], false, FolderClick::NewTab)).contains(&"Paste"));
        assert!(!flat(&background_menu(false)).contains(&"Paste"));
        assert_eq!(labels(&background_menu(true))[0], ["New Folder", "New File", "Paste"]);
    }

    #[test]
    fn every_menu_icon_ships_with_the_app() {
        use crate::app::actions::external_app_commands;
        use crate::app::settings_model::Settings;
        use gpui_kit::AssetSource as _;
        let link = entry("link", Kind::Symlink { to_dir: false, broken: false });
        let selections = [
            vec![file("a.txt")],
            vec![folder("d")],
            vec![file("a.txt"), folder("d")],
            vec![link],
            vec![file("a.zip")],
            vec![folder("a"), folder("b")],
        ];
        let mut menus: Vec<Vec<Vec<MenuItem>>> =
            selections.iter().flat_map(|s| [FolderClick::NewTab, FolderClick::NewWindow].map(|click| entry_menu(s, true, click))).collect();
        menus.push(background_menu(true));
        menus.push(vec![vec![show_in_enclosing_folder()]]);
        let apps =
            Settings { external_editor: Some("/A/Ed.app".into()), external_terminal: Some("/A/Term.app".into()), ..Settings::default() };
        let mut icons: Vec<&str> = menus.iter().flatten().flatten().map(|(_, icon, _)| *icon).collect();
        icons.extend(external_app_commands(&apps, None).into_iter().map(|(_, icon, _)| icon));
        assert!(icons.contains(&"folder-open") && icons.contains(&"square-arrow-out-up-right"), "folder and file Open icons");
        for icon in icons {
            let shipped = gpui_kit::assets::AllAssets.load(&format!("icons/{icon}.svg")).ok().flatten();
            assert!(shipped.is_some(), "icons/{icon}.svg is not in the shipped assets");
        }
    }

    #[test]
    fn groups_with_every_item_hidden_are_dropped_so_separators_never_lead_trail_or_double() {
        let menu = groups([
            vec![None],
            vec![Some(item("Copy", "copy", CopyItems)), None],
            vec![None, None],
            vec![Some(item("Cut", "scissors", CutItems))],
        ]);
        assert_eq!(labels(&menu), [vec!["Copy"], vec!["Cut"]]);
    }
}
