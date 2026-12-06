# Changelog

All notable changes to WayFold are listed here. The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/).

## 0.8.0 - 2026-12-06

### Added
- **Choose your highlight color.** Settings › Appearance › Highlight color offers Blue, Purple, Pink, Red, Orange, Yellow, Green and Graphite, or **System** to follow the accent color set in macOS. It colors the selection, the active pane, focus rings and icons, and stays readable in light and dark mode.
- **Overview.** ⌘T opens a new tab with your recent folders, files you used in the last 7 days, and your disks with their free space. Click a card to go there. You also find it at the top of the sidebar, in the Go menu and in the command palette. Back returns to the folder you came from.
- **Actions for the selected items.** When you select something, a bar at the bottom of the pane offers Open, Copy to…, Move to…, Rename (Rename all… for several items), Share and Trash. Each button shows its shortcut.
- **Buttons between the panes in split view:** Copy and Move to the other pane (the arrows show the direction and how many items go), Compare, Swap and Same (show this folder in the other pane as well). Swap Panes and Show This Folder in Other Pane are also in the View menu and the command palette.
- **Share** the selected files through the macOS share menu, from the selection bar, the File menu or the command palette.
- **Copy to…** (File menu and command palette) picks a folder you visited, like Move or Copy to…, but Return copies and ⌥Return moves.
- **Hide the whole sidebar** with ⌃⌘S, the sidebar button in the toolbar or View › Show/Hide Sidebar.
- **Each pane shows its own item count, selection size and free space** at its bottom edge.
- **View › Refresh** in the menu bar.
- **Minimize the selection bar** with the arrow at its right end, or View › Show/Hide Actions Bar. It shrinks to a small pill with the selection's size and stays small until you bring it back.
- **Batch rename: Match case.** Tick it to find only the exact spelling.

### Changed
- **New look.** The toolbar now holds the sidebar button, Back, Forward, Refresh, your saved workspaces and the command field (⌘K). Up, Search and the "⋯" menu left the toolbar; everything they offered is in the menu bar and the command palette.
- **A key bar replaces the status bar.** It shows Preview, Split, Other pane, Terminal, New folder and New tab with their keys (also your own keys from the Commander preset or `keymap.json`). Click a key to use it. Messages and the clipboard count are shown there too.
- **Edit the path in the pane itself.** Click next to the folder names above the list, or press ⌘L or ⇧⌘G. Esc cancels.
- **List, Icons and Columns sit above each pane,** next to a "⋯" button with the sort and display options. Without split view, the tab bar only shows when you have more than one tab.
- **Copies and the terminal agent now show at the bottom of the sidebar,** with Pause and Cancel for each copy. With the sidebar hidden, a small indicator in the key bar shows them and warns when a copy failed.
- **The terminal shows the agent's status as a card** above the terminal. The pulsing dot stays still when "Reduce motion" is on in macOS.
- **Commander keys in a single pane:** F5 opens Copy to… and F6 opens Move to…. In split view they still copy and move to the other pane.
- **Narrow panes hide the Kind and then the Modified column** instead of cutting off their labels.
- **Bigger text.** The Default text size is now as large as the old Large, Small is the old Default, and Large is a bit larger again. The view buttons above each pane are bigger too.
- **Batch rename ignores case when finding text**, also for regular expressions: "IMG" also finds "img". Tick Match case for the old behavior.

### Fixed
- **The keyboard keeps working after closing the last tab of a pane.** Before, no shortcut worked until you clicked into the window.

## 0.7.0 - 2026-12-02

### Changed
- **Open With… is a searchable list.** It opens right away with the default app first and the other apps A–Z. Type a few letters to filter (for example "vsc" finds Visual Studio Code). "Choose another app…" is always the last row.
- **Context menus have icons** and a first row naming what they act on: the item's name, "2 items", or the current folder.
- **Settings has a toolbar** with an icon above each section name.
- **A renamed item stays selected.** After renaming (also Batch Rename, moving, or undoing a rename) the cursor stays on the item instead of jumping to the top of the list.

### Fixed
- **Renaming works on network drives.** Renaming a file or folder on an SMB, NFS, AFP or WebDAV share failed with "Operation not supported (os error 45)". Restoring from the Trash, moving and extracting archives on such shares failed the same way.
- **Messages in the status bar go away after a few seconds.** Before, a message (for example an error) stayed until the next one replaced it. A message with **Grant Full Disk Access…** stays until you act on it.

## 0.6.0 - 2026-11-30

### Added
- **About WayFold** in the WayFold menu shows the version you have and links to the project on GitHub.

### Fixed
- **Move to Trash works on an iCloud-synced Desktop or Documents folder.** macOS refused it for files made by other apps (for example screenshots), even with Full Disk Access. WayFold then asks Finder to move them, so "Put Back" and Undo both work. The first time, macOS asks whether WayFold may control Finder.

## 0.5.0 - 2026-11-30

### Added
- **Help with Full Disk Access.** When macOS refuses access to a file or folder (for example deleting a file on the Desktop), the message offers **Grant Full Disk Access…**. It shows the steps, opens the right page in System Settings, and offers **Quit & Reopen** once access is granted. Settings › General shows whether WayFold has Full Disk Access.

### Fixed
- **macOS keeps WayFold's folder permissions across updates.** WayFold is now signed with the same certificate in every release, so it no longer asks again for Desktop, Documents or Downloads after each update. You are asked one last time after updating to this version.

## 0.4.0 - 2026-11-30

### Added
- **Folder tree in list view.** Folders have a triangle: click it, or press → and ←, to show their contents right in the list. ⌥-click opens every level below at once.
- **Jump to any folder you visited.** Type part of a folder name in the command palette (⌘K) and pick it under "Go to folder". The folders you use most come first. Settings › General can clear this history.
- **Move or Copy to… (⇧⌘M).** Pick a folder you visited from a short list: Return moves the selected items there, ⌥Return copies them.
- **Shelf.** Collect files from several folders at the bottom of the sidebar (drag them in, or use "Add to Shelf"), then put them where you are with **Copy here** or **Move here**. ⌘Z brings back items you removed from the shelf.
- **Flat view** (View menu): every file below the current folder in one list, with the folder it is in.
- **More file info in the preview pane:** created date, permissions and tags. With several items selected it shows how many and their total size.
- **Check copies.** WayFold can check that copied files arrived complete, by size or by full content (Settings › Browser › "Check copies"). **Edit › Paste and Verify** checks one paste without changing the setting. The transfer list shows "Verified" or which files have problems, and a move keeps the original until its copy has passed the check.
- **Merge folders.** When you copy or move a folder onto a folder with the same name, **Merge** adds its contents to the existing folder. You are asked about each file that exists on both sides.
- **Saved workspaces.** File › Save Workspace… keeps your tabs, split view, view modes and terminal folder under a name. Switch, rename or delete them from the File menu or the command palette.
- **Your own keyboard shortcuts** in `keymap.json` in WayFold's data folder. Mistakes in the file are listed in Settings › General, and WayFold keeps its normal shortcuts for them.
- **Commander keys.** Settings › General › Shortcut preset: F5 copies and F6 moves to the other pane in split view, F7 makes a new folder, F8 moves to the Trash. On a Mac keyboard you may need to hold Fn. WayFold asks once on first launch.
- **Split view:** Tab switches between the two panes, and "Copy to Other Pane…" / "Move to Other Pane…" are in the command palette.
- **Undo right after deleting.** A message with an Undo button appears when you move items to the Trash.
- **Calculate all sizes** (View menu) shows the size of every folder in the list.
- **More ways to copy a path:** quoted path, file URL, relative path and name, from the context menu and the command palette.
- **Select by pattern:** press + and type for example `*.jpg` to select all matching files.
- **Open in your editor or terminal app.** Choose them in Settings › General; the context menu then offers "Open in <app>".
- **Shortcut overview:** press ? to see all keyboard shortcuts. Hold ⌘ to see the shortcuts on the toolbar buttons.
- **Context menu from the keyboard:** ⇧F10 or Ctrl+Return.
- The status bar shows how many items are cut or copied; Esc clears it.
- List column widths are remembered.
- **Clean up from Disk Usage.** Right-click a folder or file in the Disk Usage list or map to free space straight away. **Move to Trash** removes it, and the dialog stays open with updated totals, so you can go on with the next big item. You can undo it with ⌘Z in the browser. **Show in Browser** closes the dialog and opens the folder, or the file's folder with the file selected.

### Fixed
- New, changed and deleted files now show up in the open folder right away, also in temporary and other system folders.
- Tab in the terminal goes to the shell (for completion) instead of moving to the next button.

## 0.3.0 - 2026-11-29

### Changed
- Double-clicking an archive (ZIP, TAR, GZ, ZST, 7z, RAR), or opening it with ⌘O, shows WayFold's Extract dialog. Before, macOS's Archive Utility unpacked it and opened a Finder window.
- The selected option in choice buttons is now a filled blue button and easier to see: the archive format in Compress, the case options in Batch Rename, the search method, the copy direction in Compare, and the choices in Settings, Compare and Disk Usage.
- Main dialog buttons such as Extract, Create and Rename are blue too. Before, they were almost white.

## 0.2.0 - 2026-11-29

### Added
- **Terminal knows your AI coding agent.** When Claude Code or Codex runs in a terminal, a status line shows what it is doing (working, waiting for you, done) and which folder it works in. Click the folder to open it in the browser.
- The browser can jump to the agent's folder by itself when an agent starts. Turn this off in Settings if you want the browser to stay where it is.
- **Read PDFs in the preview.** The floating preview panel shows the whole PDF, so you can scroll, zoom and read it like in Finder, not just see the first page.
- **Every pane can be resized.** Drag the edge of the terminal, the preview, the transfer list or the search results to give it more or less room. The sizes are remembered.
- Choose which shell the terminal uses (Settings › General › Terminal). "Automatic" keeps using your login shell.
- Scroll bars are visible by default, so you can see when a list goes on. You can hide them in Settings › Browser.
- **Play videos and music in the preview.** Movies and songs (MP4, MOV, MP3, M4A, WAV, AIFF, FLAC and more) play right in the preview pane or panel with Apple's own player. Nothing starts until you press Play, and playback stops when you select another file. Songs show their cover art above a compact control bar: the picture embedded in the file, else a matching image or album cover in the same folder.
- **3D models in the preview.** STL, OBJ, PLY and USDZ files show as a 3D model in the preview pane or panel. Drag to turn it, scroll or pinch to zoom. Files over 200 MB show the normal preview.
- **Cloud drives in the sidebar.** A new Cloud section lists iCloud Drive and your Google Drive, OneDrive, Dropbox, Box and Proton Drive folders, like in Finder. Click one to open it.

### Changed
- Tagged files and folders stand out better: their row has a light background in the tag's color.
- Images in the preview pane fill all the space available instead of a small fixed box.
- The buttons in pane title bars (preview, terminal, transfers, search results) are larger and easier to click.
- Previews of images and PDFs appear faster.
- "Make WayFold the default" now works on macOS 27. It sends "Show in Finder" requests from other apps to WayFold. Folders you double-click in Finder, the Dock or the Desktop still open in Finder, because macOS does not allow apps to change that. Settings explains this.
- Leaving a shell you typed into (`exit` or Ctrl+D) closes its terminal tab; when it was the last one, the terminal pane closes too. A shell that quits on its own, before you typed anything, stays open as "(exited)", so you can read why.

### Fixed
- Tags named after a Finder color (for example "Grün") now always show that color, like in Finder, even when another app saved the tag with a different color.
- WayFold no longer uses up a lot of memory when you preview many images and PDFs in a row. Before, it could grow past 4 GB.
- Right-clicking a search result, for example after clicking a tag in the sidebar, opens the context menu again.
- If the settings file is damaged, WayFold keeps a copy of it before starting with the default settings, so nothing is lost silently.

## 0.1.0 - 2026-11-28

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
