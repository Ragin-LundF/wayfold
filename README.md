# WayFold

WayFold is a file manager for macOS and an alternative to Finder. It brings folders, file previews and a terminal into one workspace, for people who regularly organize files or work across several locations.

Tabs keep folders close at hand, and split panes let you browse two locations side by side. You can switch between list, icon and column views, keep favorite folders in the sidebar, and use keyboard shortcuts to move around. The aim is to make everyday file work feel direct, with more tools available when you need them.

![Main window in the dark Ink theme with background artwork, Glide mode](docs/screenshots/main-dark.png)
![Main window in the light Glacier theme with background artwork, Glide mode](docs/screenshots/main-light.png)

WayFold is built in Rust with GPUI, using a native application interface. It is developed for macOS; Linux support may be considered later.

**This is an intermediate development version.** The application is running, but behavior and design are still being refined. In-app verification, accessibility checks, performance measurements and release preparation remain in progress. The specification describes a wider scope than this introduction; it should not be read as a list of finished, release-ready features.

To install the latest release on an Apple Silicon Mac with Homebrew:

```sh
brew install --cask ragin-lundf/tap/wayfold
```

The app is not signed with an Apple developer certificate yet. On first launch, macOS refuses it: open **System Settings › Privacy & Security** and choose **Open Anyway**.

To try the current version from source, build it on a Mac. You will need Rust through rustup and the Xcode/Metal build tools. The repository pins its Rust toolchain in `rust-toolchain.toml`.

From the repository folder, run:

```sh
cargo run -p wayfold
```

Start with a folder of disposable files while evaluating this development build. File operations act on real files.

A few shortcuts to get started:

| Shortcut | Action |
| --- | --- |
| ⌘T | Open a new tab |
| ⌘⇧D | Toggle split panes |
| ⌘⇧G | Go to a folder by path |
| Space | Toggle the selected item's preview |
| ⌘K | Open the command palette |
| F4 | Toggle the terminal |

## Features

Full details per version are in [CHANGELOG.md](CHANGELOG.md).

![Split view with terminal, Ink theme](docs/screenshots/split-terminal.png)

- **Browse:** icon, list and column views; sort, Folders and Files groups, group by kind, per-folder view settings; thumbnails for images and documents; breadcrumb and path field with completion; favorites, recents, volumes and tags in the sidebar; your session comes back after a restart.
- **Tabs, panes, windows:** tabs, two side-by-side panes, several windows.
- **File operations:** copy, cut, paste and drag and drop; rename, duplicate, alias, trash; undo, also for copies and moves between disks; background transfers with pause, cancel, retry and a conflict dialog; folder size in Get Info; "Retry as administrator" for protected folders; checksums (SHA-256, SHA-1, MD5, BLAKE3) and a permissions editor with preview and undo.
- **Batch rename:** replace, prefix or suffix, sequence, case, regular expressions, with a before/after preview and clash check.
- **Search:** filter as you type, Spotlight, recursive name search, and search inside files with text or regular expressions; the ⌘K palette also offers "Files named …" rows.
- **Preview:** Space opens a side pane or floating panel for images, text and code, Markdown, HTML, CSV and PDF; other types through Quick Look.

![Glide inspector with image preview, filmstrip and file details](docs/screenshots/preview.png)

- **Modes:** Glide browses with the inspector beside the folder; Frame pins a reference file and shows it side by side with the selected one; Stack shows the shelf as prints with its source list and shows folders as pockets with item counts.

![Frame mode: a pinned photo next to the selected one](docs/screenshots/frame.png)
![Stack mode: folder pockets and a filled shelf in the inspector](docs/screenshots/stack.png)

- **Tags:** read and write Finder tags, filter by tag from the sidebar.
- **Archives:** create ZIP, TAR, TAR.GZ and TAR.ZST; extract those plus 7z and RAR.
- **Compare folders:** Quick (size and date, reading only files whose date differs) or Exact (reads every same-size pair), with a reviewed copy plan for one-way or two-way sync. Existing files stay in place, and differing versions can be saved as separate copies.
- **Disk usage:** shown in the window for a folder or the whole disk: tiles and largest-items list with drill-down, and a duplicate finder (you choose which copy to keep; extras go to the Trash).
- **Terminal:** a real shell in the window (F4), several sessions, optional folder sync in both directions, an SSH session for a connected server, Mac editing keys (⌥/⌘ with arrows and ⌫), text selection with ⌘C, mouse support for vim, htop and less, and marks for files an agent such as Claude Code changed in its folder.
- **Git:** status letters on files and folders (M, A, D, R, ?, !) and the branch in the pane footer. Needs Git from Homebrew or the Command Line Tools for the letters.
- **Network:** Bonjour discovery, Connect to Server (SMB, NFS, AFP, FTP, WebDAV through macOS), saved servers, eject.
- **SFTP:** built in, no macOS mount. Host key check against `~/.ssh/known_hosts`, SSH agent, key or password (remembered on request, secrets in the Keychain), `~/.ssh/config` host names, copy and paste both ways (Replace deletes the old item once the new copy is complete), New Folder, Rename and permanent Delete. No Undo, no Merge, no ProxyJump, and no preview, tags or search on a server.

![Network servers and shares in the sidebar](docs/screenshots/network.png)

- **Keyboard first:** command palette (⌘K), full menu bar, keyboard selection, VoiceOver labels. New users get a Welcome sheet (Help › Welcome… opens it again).
- **Settings:** start folder, default file viewer ("Show in Finder" from other apps opens WayFold), six themes (Glacier, Linen and Jade light; Ink, Dusk and Graphite dark) with optional background artwork or your own picture, highlight color, Increase contrast, compact rows, text and terminal font size, size units, archive options.

![Settings on the Appearance tab with the theme swatches](docs/screenshots/settings.png)

## Comparison

How WayFold compares with other Mac file managers. Facts come from the vendors' public pages, checked on 2026-11-28 (sources below). Pages change, so check the vendor before you buy. "?" means I could not confirm it from an official page. This is WayFold 1.6.0, and the table shows where others are ahead.

| | WayFold | Finder | Path Finder | ForkLift | Commander One |
| --- | --- | --- | --- | --- | --- |
| Tabs | ✓ | ✓ | ✓ | ✓ | ✓ |
| Dual pane | ✓ | – | ✓ | ✓ | ✓ |
| Built-in terminal | ✓ | – | ? ¹ | – ² | ✓ (PRO, not in App Store build) |
| Terminal follows the folder | ✓ (opt-in) | – | ? | partial ² | ? |
| Batch rename | ✓ | ✓ | ✓ | ✓ | ? ³ |
| Archives, create and extract | ✓ (7z and RAR extract only) | partial (ZIP) | ? | partial (browse) | ✓ (PRO) |
| Folder compare | ✓ (non-destructive one-way or two-way sync) | – | ✓ | ✓ (with sync) | – ³ |
| Disk usage | ✓ | – ⁴ | ✓ | ? | ? |
| SMB / network browsing | ✓ | ✓ | ? | ✓ | ? |
| FTP, SFTP, cloud | partial ⁵ (SFTP built in, no cloud) | partial ⁵ | ? ¹ | ✓ | ✓ (PRO) |
| Tags | ✓ | ✓ | ✓ | ✓ | ? |
| Quick Look / preview | ✓ | ✓ | ✓ | ✓ | partial ⁶ |
| Command palette | ✓ | – | ? | ✓ (Quick Open) | ? |
| Price / licence | Free | Included with macOS | Subscription $29.95/year or $2.95/month, or licence from $32.95 (1 year of updates); 30-day trial | From $19.95 (1 year of updates, you keep the last version); other licences listed | Free; PRO $29.99 one-time |
| Open source | ✓ ⁷ | – | – | – | – |

Where others are ahead: ForkLift, Commander One and (reportedly) Path Finder connect to cloud services directly; WayFold has SFTP but no cloud storage. ForkLift's folder sync can also delete files. WayFold is Apple Silicon only, is not yet signed by Apple, and its accessibility check is not finished.

Notes:
1. Path Finder's page says "open a terminal in the current folder" and lists no remote protocols; a third-party comparison page reports a built-in terminal and SFTP/FTP, S3, Dropbox and Google Drive. Not confirmed by Cocoatech.
2. ForkLift's page says it opens Terminal, iTerm, Hyper, Kitty, Warp or Ghostty at the current path. This is a one-time jump, not a follow mode. No built-in terminal is listed.
3. Commander One's own pages list no batch rename (only renaming during copy or move) and say folder comparison is not supported. These pages are undated, so this may have changed.
4. Finder shows the size of one folder in Get Info, but has no treemap or "largest items" view.
5. Finder's Connect to Server lists SMB/CIFS, NFS, FTP and WebDAV; it has no SFTP. WayFold hands SMB, NFS, AFP, FTP and WebDAV addresses to macOS the same way. It has its own SFTP client but no cloud storage.
6. Commander One has a built-in viewer, and reviewers name file preview as a PRO feature; Quick Look is not named on its pages.
7. MIT licence, see [LICENSE](LICENSE).

Sources (read 2026-11-28):
- Finder: [Rename files](https://support.apple.com/guide/mac-help/rename-files-folders-and-disks-on-mac-mchlp1144/mac), [Finder tabs](https://support.apple.com/guide/mac-help/change-how-folders-open-in-the-finder-on-mac-mchlp1032/mac), [Zip and unzip](https://support.apple.com/guide/mac-help/zip-and-unzip-files-and-folders-on-mac-mchlp2528/mac), [Servers you can connect to](https://support.apple.com/guide/mac-help/servers-shared-computers-connect-mac-mchlp3015/14.0/mac/14.0)
- Path Finder: [cocoatech.io](https://cocoatech.io/), [purchasing](https://www.cocoatech.io/purchasing)
- ForkLift: [binarynights.com](https://binarynights.com/), [store](https://binarynights.com/store)
- Commander One: [ftp-mac.com](https://ftp-mac.com/), [feature page](https://mac.eltima.com/file-manager.html), [purchase](https://mac.eltima.com/commander-one-purchase.html), [comparison with Path Finder (vendor page, not neutral)](https://mac.eltima.com/commander-one-pathfinder.html)

Feedback about confusing interactions, unexpected behavior and everyday workflows is welcome. Include what you were trying to do, what happened and your macOS version when reporting a problem.

## License

WayFold is released under the [MIT License](LICENSE). Licences of bundled third-party parts (JetBrains Mono font, Lucide icons, unRAR) are in `licenses/`.
