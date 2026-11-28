# Changelog

All notable changes to WayFold are listed here. The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/).

## [0.1.0] - 2026-11-28

First version. WayFold is a file manager for macOS that puts folders, previews and a terminal in one window.

### Added

#### Browsing and views
- Three views: icons (⌘1), list (⌘2) and columns (⌘3). The view is remembered per folder.
- Sort by name, size, kind or date modified. Group by kind. Keep folders on top.
- Resizable columns; show or hide the size, kind and modified columns and file extensions.
- Hidden files (⌘⇧.) and system files can be shown separately.
- Breadcrumb bar and an editable path field (⌘L) with folder completion on Tab.
- Go to Folder (⌘⇧G), Back (⌘[), Forward (⌘]), Enclosing Folder (⌘↑), Home (⌘⇧H), Refresh (⌘R).
- Sidebar with favorites, recent folders, volumes, tags and network devices. Sections can be collapsed and reordered by drag.
- Selection with click, ⇧ for a range, ⌘ to toggle, ⌘A, arrow keys, Home/End, Page Up/Down and type-to-select.
- Large folders (100,000 items) open quickly; the list fills in while it loads.
- Your tabs, panes and window layout come back after a restart.

#### Tabs, panes and windows
- Tabs (⌘T to open, ⌘W to close, Ctrl+Tab to switch).
- Split panes (⌘⇧D) to browse two folders side by side. ⌘⌥← / ⌘⌥→ moves between the panes.
- Several windows (⌘N). Open a folder in a new tab or window from the context menu.
- Closing the last window keeps WayFold running, like Finder.

#### File operations and undo
- Copy, cut and paste (⌘C, ⌘X, ⌘V). Cut and copied items are marked in the list. Works with Finder and other apps.
- Drag and drop: same volume moves, another volume copies. You can also drag files out to other apps.
- New Folder (⌘⇧N), New File (⌘⌥N), Rename (Return), Duplicate (⌘D), Make Alias (⌘⌃A), Move to Trash (⌘⌫).
- Undo (⌘Z) for rename, new items, trash and aliases.
- Transfers run in the background with progress, pause, cancel and "Retry failed". A toolbar icon shows the state; "Details" opens the full list (⌘⌥T).
- When a name already exists you choose skip, keep both or replace, once or for all remaining items.
- A folder cannot be copied or moved into itself.
- Batch Rename (⌘⇧R): replace text, add prefix or suffix, number a sequence, change case, or use a regular expression. You see before and after, and name clashes are caught before anything changes.
- Get Info (⌘I) with folder size, calculated in the background.
- Copy Path (⌘⌥C), Open (⌘O), Open With…, and Show Original for aliases and symbolic links.
- Interrupted copies and moves are cleaned up safely after a crash.

#### Search
- Filter the current folder as you type, or search with Spotlight.
- Recursive file name search that you can cancel.
- Search inside files, with plain text or regular expressions, limited to chosen file extensions.

#### Preview
- Press Space to preview the selected item. The arrow keys move through files while the preview stays open.
- The preview shows as a resizable side pane or as a floating panel; switch with the mode button.
- Shows images, text and code, Markdown, HTML (safe, no scripts), CSV tables and the first page of a PDF. Other types use macOS Quick Look.
- Name, kind, size, date and path are always visible.

#### Tags
- Add and remove Finder tags (⌘⌃T). Colors and custom tags are kept and match what Finder shows.
- Click a tag in the sidebar to list everything with that tag.

#### Archives
- Create ZIP, TAR, TAR.GZ and TAR.ZST archives.
- Extract ZIP, TAR, GZ, ZST, 7z and RAR. Extraction is safe against files that try to escape the target folder.
- Choose in Settings whether archives are created in the same folder or you are asked, and whether hidden files are skipped.

#### Compare and disk usage
- Compare Folders: recursive side-by-side comparison by size and date, or by checksum. WayFold shows a copy plan; nothing is changed until you confirm.
- Analyze Disk Usage: a treemap and a list of the largest files and folders. Click to drill down, cancel at any time, switch between size on disk and logical size.

#### Terminal
- A real shell inside the window (F4 shows or hides it). Hiding it keeps your sessions running. Several sessions are possible.
- Uses your login shell. Bundled monospaced font with symbols.
- Optional folder sync: the terminal follows the folder you browse, and the other way round. Turn it on in Settings. It only changes folders while the prompt is idle.

#### Network and eject
- Devices on your network appear in the sidebar. Mounted shares are grouped under their server.
- Connect to Server (⌘⇧K) for smb://, nfs://, afp://, ftp://, http(s):// and WebDAV addresses, using macOS to mount. Passwords are never saved by WayFold.
- Recently used and starred servers are listed in the dialog.
- Eject network shares and external drives from the sidebar or with ⌘E.
- A clear message appears when a server is unreachable.

#### Settings (⌘,)
- General: start folder (last session, home or a chosen folder), network devices on or off, terminal folder sync, show recent folders, make WayFold the default app for opening folders.
- Browser: an extra item in the right-click menu, file sizes in units of 1000 or 1024.
- Compression: where archives go, skip hidden files.
- Appearance: light or dark theme, text size, terminal font size.
- Changes apply and save at once.

#### Keyboard and accessibility
- Everything can be done with the keyboard. The command palette (⌘K) finds every command by name.
- Menu bar with all commands and their shortcuts.
- Items, icons and sidebar entries carry labels for VoiceOver. Marks such as "cut" never rely on color alone.
- Context menus show only what makes sense for the selection (for example, no Open With for folders).

#### Install and default file manager
- Install with Homebrew (`brew install --cask ragin-lundf/tap/wayfold`) or build from source.
- WayFold can be chosen to open folders from other apps ("Show in Folder" style requests) and can be set as the default in Settings, with a one-click restore to the previous app.
- Single app bundle with its own icon; data is kept in your Library folder.

### Known limitations
- The app is not signed with an Apple developer certificate yet. On first launch use **System Settings › Privacy & Security › Open Anyway**.
- Apple Silicon Macs only.
- No built-in SFTP or cloud storage connections; network access goes through macOS.
- Context menus open with the mouse only; the same commands are in the menu bar and the command palette.
- The full accessibility and VoiceOver check is still in progress.
- Folders on network shares do not refresh by themselves when another computer changes them; changes made in WayFold show at once.
