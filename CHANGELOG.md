# Changelog

All notable changes to WayFold are listed here. The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/).

## 1.7.0 - 2026-12-27

### Added
- **Share… in the right-click menu.** Right-click files or folders and choose Share… to send them with AirDrop, Mail, Messages and the other macOS sharing services. On an SFTP server the item is off: download the file first.

### Changed
- **Safer SFTP connections.** The updated SSH library ends the connection when a server changes its host key while you are connected, and refuses channels that a server tries to open on its own.
- **Updated libraries.** Other libraries, including those for ZIP, 7z and Zstandard archives, are updated, and WayFold is built with Rust 1.101.0.

### Fixed
- **Mode menu.** Glide, Frame and Stack in the title bar's mode menu show each shortcut once, no longer twice.

## 1.6.0 - 2026-12-22

### Added
- **Refresh button.** Each pane has a Refresh button next to List, Icons and Columns. It reads that pane's folder again and leaves the other pane alone, which helps most on SFTP servers, where WayFold is not told about changes.
- **Remember credentials for SFTP.** The sign-in sheet now remembers a key file, with or without a passphrase, as well as a password, so the next connect and Reconnect need no sheet. The path of the key file is kept in WayFold's server list; passwords and passphrases are kept only in your macOS Keychain. If the Keychain refuses to save, WayFold says so.

### Changed
- **UI framework updated** to GPUI Kit 1.1 and GPUI 0.3. A dialog now starts with its first control focused; Return is still its default button. In Settings, a row of theme or color swatches is one Tab stop, and the arrow keys choose inside it. Long right-click menus scroll when the window is too low for them.

### Fixed
- **Refresh in Columns view** reads every visible column again, not only the current folder.

## 1.5.0 - 2026-12-18

### Added
- **Select and copy text in the terminal.** Drag to select, double-click for a word, triple-click for a line, Shift-click to extend; ⌘C copies and ⌘A selects all output, including the scrollback. Dragging past the top or bottom edge scrolls on, and typing clears the selection.
- **Mac editing keys in the terminal.** ⌥← and ⌥→ jump by word, ⌥⌫ deletes a word, ⌘← and ⌘→ go to the start and end of the line, ⌘⌫ sends ^U. Ctrl, Shift and ⌥ with the cursor keys, and F1–F12 (except F4, which shows or hides the terminal), now reach programs like vim and htop. ⌥ still types your keyboard's characters, such as @ on a German layout.
- **Scrolling the terminal from the keyboard.** ⌥↑ and ⌥↓ page through the scrollback, ⌘↑ jumps to its top and ⌘↓ back to the live screen. In full-screen programs ⌥↑ and ⌥↓ still go to the program.
- **Mouse in full-screen programs.** Programs that ask for the mouse (vim with `mouse=a`, htop, tmux) get clicks, drags and the scroll wheel; hold Shift to select text instead. In less and man the scroll wheel scrolls the page.

### Changed
- **Split strip.** The number of selected items now sits in its own chip above Copy instead of covering the Copy and Move icons, and the buttons have more space between them.

## 1.4.0 - 2026-12-15

### Added
- **Six themes and highlight colors.** Settings › Appearance offers Glacier, Linen and Jade (light) and Ink, Dusk and Graphite (dark), each with its own highlight color, or pick Theme default, System, Blue, Purple, Pink, Red, Orange, Yellow, Green, Graphite or Teal. The theme applies to every window, menu and dialog. Toggle Light/Dark Theme switches to the last theme you used in the other family. After the update, a light setup starts in Glacier and a dark one in Ink. Reset appearance puts back only the look (theme, highlight color, compact rows, artwork, your own background image and its strength, contrast, text and terminal size).
- **Window artwork and your own background.** Each theme paints folded artwork behind the title bar, sidebar and footer; Background artwork turns it off. Choose Image… sets one of your own pictures as the background instead; Theme color over the image (60, 80 or 90 %) sets how strongly the theme covers it, and WayFold raises it a little where needed so text stays readable on any picture. The picture is copied into WayFold's data folder, so moving or deleting the original changes nothing.
- **Increase contrast and Reduce transparency.** Increase contrast in Settings makes panels opaque, separators stronger and secondary text darker. WayFold also follows macOS Increase Contrast, Reduce Transparency (flat window, no artwork) and Reduce Motion, without changing your settings.
- **Three modes: Glide, Frame and Stack.** Pick a mode in the title bar, the View menu, the command palette or with ⌃⌘1 / ⌃⌘2 / ⌃⌘3. A mode change keeps your tabs, folders, selection, terminal and transfers, and the mode is kept after a restart.
  - **Glide** browses with the inspector beside the folder: preview, a filmstrip of the folder's images (hover peeks, click selects), name, kind and size, tags and details.
  - **Frame** compares files: Pin reference keeps one file in view while you step through others, side by side with labels. For two images, Slide shows them in one view with a wipe divider you drag or move with ← and → (Escape returns to the pair). A renamed reference is still found; a deleted one shows "Reference missing" with Unpin. The pin is not kept after a restart.
  - **Stack** shows the shelf in the inspector: the last three items as prints, the list of sources (click reveals, × removes, missing items are marked), Add selection and drag-in. "Copy to <folder>…" opens a review sheet first with the destination, the number of items, missing items that will be skipped and names that already exist; Return copies, Move moves, Escape cancels. The shelf keeps its items afterwards. In List view, folders show as pockets with their item count and up to two pictures from inside (local volumes only).
- **Folders and Files groups.** List and icon views show "Folders" and "Files" headings with counts; click a heading to fold the group. Group by Kind replaces them, and Settings › Browser or the view options turn them off.
- **Thumbnails in the list.** Image rows show a small picture, and PDFs and other documents show their first page through Quick Look. Thumbnails are made only for the rows you see and never for network folders. Compact rows (Settings › Appearance) brings back the shorter rows without thumbnails; it is on if you used WayFold before.
- **Disk usage in the window.** Disk usage now opens in the main area instead of a dialog, with a capacity meter, tiles and the largest items; "Browse files" or Escape returns to your folders exactly as you left them, and opening it again shows the last scan. When started from a folder, WayFold asks whether to analyze that folder or the whole disk. The new Disk usage card in the sidebar shows the free space of the active pane's volume and opens it.
- **Shortcut hints on request.** The key hints that appear while you hold ⌘ are now off by default; turn them on with "Show shortcut hints while holding ⌘" in Settings › General.
- **Checkmarks in the View menu.** The View menu now shows a checkmark next to what is on in the active window: the view, the mode, the sort order, columns, hidden files, the sidebar, split view, the inspector, the terminal and the queue.

### Changed
- **New look for the whole window.** A new title bar holds the sidebar and split buttons, the WayFold mark, the mode picker and the saved workspaces, the ⌘K field, the inspector and Appearance buttons, and a ⋯ More menu with Refresh. Back and Forward moved into each pane's path row, next to the breadcrumb and the edit-path and view-option buttons; the view switcher and the filter button sit right of the tabs, and the active tab is underlined.
- **New footer.** The key bar is replaced by a footer with New folder, Rename and Tags on the left, the status text and the clipboard and activity chips in the middle, and Commands and Terminal on the right. On a narrow window the labels give way to icons.
- **Sidebar.** Overview and Home are at the top, sections keep their order, folding and menus, and the shelf and activity card stay at the bottom in every mode. The sidebar starts at a width that fits the window; a width you dragged is kept.
- **Rows, selection bar and split strip.** Rows are taller with illustrated folder and page icons (PDF and ZIP labels), a softer selection and a clear focus ring when you use the keyboard. The selection bar and the strip between split panes show icons only; their names appear as tooltips and stay available to VoiceOver.
- **Dialogs and Settings.** All dialogs, menus, the terminal, the transfer queue, Overview and search results use the new look. The Settings window is roomier and adapts to short screens.
- **Icon view.** ↑ and ↓ move to the item above or below, also across the Folders and Files groups. Group headings and tile rows are more compact, thumbnails keep their shape inside the tile, and long names wrap to two lines with an ellipsis. Large folders with everything selected scroll and drag without slowing down.
- **Internal restructure.** The source code is sorted into feature folders, described in ARCHITECTURE.md. Nothing changes in how the app works.

### Fixed
- **Moving to an SMB NAS.** Copying or moving a folder onto an SMB or WebDAV share could fail at the end because the share cannot flush a folder to disk. WayFold now finishes such transfers; on a local disk the folder is still flushed.
- **Increase contrast did not apply.** Turning on macOS Increase Contrast or Reduce Transparency while WayFold was in the background had no effect until you switched windows. WayFold now notices the change right away.
- **Readable text on every theme.** Secondary text in the sidebar, highlight colors, tag dots and Git badges now keep enough contrast on all six themes, also over the artwork and a custom background.
- **Narrow windows.** The footer, the list columns (Name shrinks before Size hides) and the Settings window no longer overlap or cut off text on small windows.
- **Dragging from the second pane.** A quick drag from the pane you were not working in could move only the item under the pointer instead of your selection. WayFold now always moves the selection of the pane you drag from.

## 1.3.0 - 2026-12-13

### Added
- **Two-way sync in Compare Folders.** Choose Left → right, Both ways or Left ← Right. The plan lists every copy before anything happens, and nothing is copied until you press Apply. Sync never replaces or deletes: when a file differs on both sides, Keep both saves the other side's version next to it as `Name (from <folder>).ext`. A rescan recognizes these saved versions and never copies them again, and an old saved version is never copied back into the folder it came from (shown as "Old saved copy"). Retry after a failed item keeps the reviewed names. Sync works with folders on this Mac or a mounted volume; a server folder shows as a failed transfer.
- **Compare Folders: filters, details and hidden files.** The filters All, Can sync and Same show how many rows they hold; All is the default and comes back when you change the direction. Clicking a file name shows both versions, both paths and the saved version's name. Show hidden turns hidden files on or off; hidden files that are not shown are not synced, and the plan says how many were left out.

### Changed
- **Compare Folders: Quick and Exact.** The modes "Size + date" and "Checksum" are replaced. Quick (the default) treats files with the same size and date as the same without reading them; same-size files with another date are compared by content, so files whose date changed but whose content did not now show as the same. Exact compares the content of every same-size pair. Content is read side by side and stops at the first difference.
- **Compare Folders starts right away.** Comparing begins as soon as the dialog opens; Compare again runs it once more.

### Fixed
- **Archive dialogs close when done.** After a successful extract or a new archive, the dialog now closes. When it fails or you press Stop, it stays open with the error and Escape still closes it. The status line now says "Extract failed: …" instead of "Extracted failed: …", and "Create archive failed: …" instead of "Archive created failed: …".

## 1.2.0 - 2026-12-11

### Added
- **Move a tab to the other pane.** In split view, drag a tab onto a tab of the other pane to put it there, or anywhere else on that pane to add it at the end. Move Tab to Other Pane does the same from the keyboard (⌥⇧⌘← or ⌥⇧⌘→), the File menu, the command palette or the tab's right-click menu. The moved tab becomes active. Moving the only tab of a pane closes the split. Tabs can't be moved between windows.
- **Replace on a server.** When a copy to, from or on an SFTP server meets an item with the same name, the conflict dialog now also offers Replace. The existing item is removed only after the new copy is complete: on a server it is deleted (a server has no Trash), on your Mac it goes to the Trash. Folders on a server are still not merged, and nothing on a server can be undone.

### Changed
- **Removing a favorite asks first.** Clicking the × on a favorite in the sidebar asks "Remove “name” from Favorites?". Return removes it, Escape keeps it. The folder itself is never deleted.
- **Return confirms a permanent delete.** In the dialog that asks before deleting permanently (on a server or a volume without a Trash, such as a NAS share), Return now presses Delete. If WayFold is still counting the items, Return shows "Deleting…" and deletes as soon as the count is done. Escape still cancels and deletes nothing.
- **Escape skips in the conflict dialog.** Escape now answers Skip for the current item, even with "Apply to remaining conflicts" ticked; the next conflict asks again. Return still chooses nothing there.

### Fixed
- **Wrong pane name in the terminal.** After closing the right pane (⌘W on its last tab, or ⌘⇧D), the terminal header still said "Pane 2". It now says "Pane 1".

## 1.1.0 - 2026-12-09

### Added
- **Reorder tabs.** Drag a tab onto another tab in the same pane to move it there, or use Move Tab Left and Move Tab Right (⌃⇧Page Up / ⌃⇧Page Down, the File menu, the command palette or the tab's right-click menu). The active tab stays active. Tabs can't be dragged to the other pane.
- **Tab colors.** Right-click a tab and pick one of the seven Finder tag colors to tint the tab in that color, or No Color to remove it. Colors are kept when WayFold restarts and in saved workspaces.

### Changed
- **Going back to a folder no longer remembers where you were in it.** When the folder you leave lies inside the one you go to (for example Up, Back, a click in the path bar, the sidebar or a path typed into the path field), WayFold selects the folder you came from and shows it in the middle of the list. Any other way into a folder starts at the top with nothing selected.

### Fixed
- **Folders stopped updating after a while.** When two shown folders led to the same place (for example a folder and a symlink to it) and one of them was closed, the other no longer noticed new or changed files until you refreshed or switched back to the window. Each folder now keeps its watch until nothing shows it. Going back into a folder also picks up any change made while it wasn't shown.
- **↑ at the top of a folder.** In a folder shown with nothing selected, ↑ (and Page Up) jumped to the last item. It now selects the first item, and ↑ on the first item stays there.

## 1.0.0 - 2026-12-09

WayFold 1.0: the first stable release.

### Changed
- **Updated libraries.** The libraries for archives (ZIP, 7z, Zstandard), checksums and data handling are updated to their current versions, and WayFold is built with Rust 1.100.1. Nothing changes in how the app works.

### Fixed
- **Delete on a NAS share.** A volume without a Trash (an SMB share on a NAS, for example) refused Move to Trash. ⌘⌫ there now asks for confirmation and deletes permanently, as on an SFTP server. Disk Usage's Move to Trash and Find Duplicates' Move Extras to Trash ask the same way there. Nothing deleted this way can be undone.

## 0.9.0 - 2026-12-07

### Added
- **Undo now covers copies and moves between volumes.** ⌘Z after pasting a copy moves the copies to the Trash. ⌘Z after moving items to another disk moves them back as a new transfer you can follow and cancel at the bottom of the sidebar; if the old name is taken again, you choose in the usual dialog. A move that mixes items on the same disk and on another disk gives two undo steps. Limits:
  - Undo leaves a copy alone if you changed it afterwards: edited, added or removed files, or changed the permissions or tags of a file in it (a folder's own permissions and tags don't count). Opening a copied folder in Finder counts too, because Finder writes a `.DS_Store` file into it.
  - A copy with Replace, a move to another disk with Replace or Keep Both, Merge, and a copy of more than 50,000 files and folders can't be undone. Undoing a move on the same disk that replaced an item leaves the replaced item in the Trash. When nothing in a transfer can be undone, the message after it says so.
  - Cancelling the move back leaves the items that haven't gone back yet on the other disk.
- **Browse and change files on a server over SFTP.** Type `sftp://user@host` or a host name from your `~/.ssh/config` in Connect to Server. WayFold checks the server's host key against `~/.ssh/known_hosts` before it sends any password: a new server shows its fingerprint and asks you to trust it, and a changed or revoked key stops the connection. Sign-in tries the SSH agent first, then a key file or a password. "Remember in Keychain" is off by default; secrets stay in the macOS Keychain and are never written to WayFold's own files. The server opens in a tab with a badge in the path bar and the footer, and a row in the sidebar (right-click: Disconnect, Rename…). A lost connection shows a Reconnect row, and an idle connection closes after 5 minutes. Limits:
  - From `~/.ssh/config` only `HostName`, `User`, `Port` and `IdentityFile` are used. A host with `ProxyJump` or `ProxyCommand` is refused; the message suggests `ssh`.
  - Copy, paste and drag work in both directions through the transfer queue (progress, pause, cancel). The conflict dialog offers Skip and Keep Both only, no Replace or Merge. Moving between your Mac and a server is refused; Move inside one server renames. Links are not copied to a server. WayFold checks the size after each copy.
  - New Folder and Rename work on a server. ⌘⌫ asks for confirmation and deletes permanently (a server has no Trash); on a server the item reads "Delete…" in the right-click menu, the actions bar and the command palette. Nothing on a server can be undone.
  - Not available on a server, each with a short reason: preview and Quick Look, Open With and opening a file (copy it to your Mac first), tags, Get Info and folder sizes, Compare, Disk Usage, Search, Checksum, Permissions, archives, Share, New File, Batch Rename, Duplicate and Add to Shelf. The terminal does not follow a server folder.
- **Name a server.** Rename… on a server's sidebar row or saved row, or the optional "Name" field in Connect to Server, gives a connection your own name (up to 64 characters). It shows in the sidebar, the badge, the tab title, the saved and recent lists and favorites. The real `user@host:port` stays in the tooltip, and the sign-in and host key sheets always name the real host.
- **SSH terminal for a connected server.** While a pane shows a server, the terminal header offers **SSH to {name}**, also in the context menu and the menu as "SSH to {name}". It opens a session in the terminal that runs `ssh` and starts in the folder you are looking at. `ssh` checks `known_hosts` and asks for the password in the terminal; WayFold passes no password. Limits: folder sync is off in an SSH session, and a folder name with `\`, `!` or a control character cannot be passed safely, so the session starts in the home folder and the header says so.
- **One-way sync in Compare.** The Compare dialog has **Sync → (new and newer)** and **← Sync (new and newer)**. A button only sets the direction of each row, so the plan list shows exactly what will happen; nothing is copied until you press Apply. It plans files that exist only on the source side and files more than 2 seconds newer there. Older, equal-time and unclear pairs are skipped and counted, and files only on the target stay. A newer file replacing an older one asks in the usual conflict dialog (Replace moves the old file to the Trash). Sync never deletes. Apply now keeps the dialog open; the Compare button then reads "Compare again".
- **Retry as administrator.** When copy, move, New Folder or Rename fails because a folder is protected, the message offers **Retry as administrator…**. A dialog names the operation and the exact paths, then macOS asks for your password. Limits: the new items belong to root, there is no Undo, a copy or move is capped at 2 GB per call and shows no progress, macOS system folders (protected even for root) are not offered, and there is no delete, no listing and no reading of protected folders as administrator. Full Disk Access stays separate.
- **Changed-recently mark.** A small grey history icon marks items that changed in the last minutes or hours, in list, icon and column view (list view also tints the Modified time). Settings › Browser › Changed recently sets the window: Off, 5 min, 15 min (default), 1 h, 4 h or 24 h. The tooltip names the window. It goes away on its own, up to about 30 seconds late.
- **Changed-while-an-agent-ran mark.** When a coding agent such as Claude Code runs in WayFold's terminal, files that change in its folder meanwhile get a small robot icon. Hover for the tooltip, which says "Based on time and folder. Your own edits and other programs in that window are included." That wording is deliberate: WayFold cannot tell who wrote a file. The robot goes away when you edit the file after the agent finished. View options › "Changed while an agent ran" shows only marked items. The "Changes…" button in the agent row (also Tools › Agent Changes…) lists New, Changed and Removed files per session, with Show in Browser, Copy List and Clear. Settings › General › Terminal › "Track agent changes" turns it off. Limits: only agents started in WayFold's terminal are noticed (an agent started through `node` may not be), your home folder, disks and network folders are never watched, a list holds the latest 5,000 changes, and everything is forgotten when you quit. Each window has its own list.
- **Find duplicates.** Disk Usage has a **Find Duplicates** button. It groups files with identical content, starts with any non-empty file, and lets you raise the minimum size. No copy is preselected: pick the one to keep in each group, then "Move Extras to Trash" (one Undo step for the batch). Files that changed since the scan are skipped, and hard links to the same file are not counted as copies. Stop shows the groups found so far; Copy List copies the paths.
- **Git status marks.** In Git folders, list and column rows show a letter after the name: M modified, A added, D deleted, R renamed, ? untracked, ! conflict. A folder shows a summary of what changed inside. Settings › Browser › Show Git status turns it off. Limits: it needs Git from Homebrew or the Command Line Tools (without it, nothing shows), ignored files are not marked, icon view paints no letter (VoiceOver still reads it), and changes made by `git` in the terminal may show only after the next change in the folder or when you return to the window.
- **Git branch in the pane footer.** A pane in a Git folder shows the branch name with a branch icon, or the short commit id when HEAD is detached. It needs no Git installation.
- **Checksum…** in the Info panel hashes one selected file with SHA-256 (default), SHA-1, MD5, BLAKE3 or all four at once. Paste an expected hash to see "Matches" or "Does not match". MD5 and SHA-1 are labeled as not secure. Cancel stops it. Limit: the button is in the side Info panel, not in the floating preview.
- **Permissions…** (context menu, Info panel, Tools menu, command palette) edits the basic read/write/execute permissions of the selection with a 3×3 grid and an octal field. "Apply to enclosed items" with Files only, Folders only or Both always shows a preview of what changes before Apply. ⌘Z restores the old permissions. A recursive change that would lock you out of folders is blocked until you tick "I understand". Limits: ACLs, flags and special bits are not touched, links are skipped, and items owned by someone else are listed as "cannot be changed".
- **Welcome sheet.** New users see it once at the first start; Help › Welcome… opens it again. Each row has one sentence and one control: make WayFold the default file manager, terminal folder sync, Full Disk Access status, Finder or Commander keys, and the keyboard shortcuts. Nothing changes until you click.
- **Terminal folder sync is easier to find.** While folder sync is off, the terminal header shows a "Folder sync off" chip; click it to turn sync on. The first time you change folders in the terminal, a one-time tip explains it. Neither turns anything on by itself.
- **Search from the command palette.** Type in ⌘K and the last group offers "Files named “…” in this folder" and "Files named “…” everywhere" (Spotlight). Return on a command or folder still runs that.
- **Overview greeting.** The Overview opens with "Good morning, Ada" (afternoon, evening), using the first name of your macOS account.
- **Split view button in the title bar,** next to the sidebar button (⌘⇧D).
- **Window menu** with Minimize (⌘M), Zoom and Enter Full Screen (⌃⌘F).

### Changed
- **One title bar.** The toolbar now is the title bar: the traffic lights sit inside it, and you drag the window by its empty parts. Double-click zooms. Preview windows keep the system title bar.
- **Highlight color swatches show both shades.** Each swatch in Settings › Appearance shows its light (left) and dark (right) half; System keeps the macOS color.
- **A spinner shows while a folder's size is calculated,** in list and search results and on the transfer card, with the bytes counted so far.
- **New Folder and New File ask for the name first.** The item is created when you press Return; Cancel creates nothing. A name that can't be used shows why under the field, for Rename too.
- **Loading bars no longer redraw the whole window every frame.** Copies, archives, Compare, Disk Usage and the server connect sheet use a lighter bar, so WayFold uses less CPU while they run. With "Reduce motion" the bar stays in the middle.
- **New users get the keyboard-keys question in the welcome sheet** instead of a separate dialog. Existing users see neither.

### Fixed
- **Terminal folder sync no longer sticks on "Waiting to cd …".** Keys typed into a full-screen program such as `less` or `git log` (for example the `q` that quits it) kept the line looking busy. In zsh, a cd now waits until the prompt reports an empty line, so text left on the line is never joined with the cd. Limit: in bash and fish, sync still uses the earlier, safe path.
- **Opening a folder no longer starts scrolled to the bottom.** The new folder starts at the top.
- **⌘↑ and Back show the item you came from.** The previous folder is selected and scrolled into view.
- **A cancelled New Folder no longer leaves "untitled folder".**

### Removed
- Flat view.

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
