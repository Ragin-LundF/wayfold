# Architecture

Wayfold is a macOS-first file manager in Rust with GPUI and gpui-component (no WebView). This page says where
things live, so a change starts in the right file.

## Crates

| Crate | Path | What it holds |
|-------|------|---------------|
| `wayfold` | `crates/wayfold` | The app: GPUI windows, views, actions, settings and the terminal panel. Renders state and never does I/O on the UI thread. |
| `wayfold-core` | `crates/wayfold-core` | Everything that does not need GPUI: file system, file operations, search, archives, SFTP, terminal sessions, macOS services, storage. |

The dependency points one way: `wayfold` uses `wayfold-core`, never the other way round.

## The app crate (`crates/wayfold/src`)

| Path | To change ... |
|------|---------------|
| `main.rs` | start-up: globals, key bindings, menus, the first window |
| `app/` | actions and key bindings (`actions.rs`), `keymap.json` (`keymap.rs`), settings (`settings_model.rs`), workspace state (`state.rs`), listing cache, saved workspaces, URLs macOS asks us to open. No rendering. |
| `ui/` | the GPUI views, in feature folders (below) |
| `terminal_view.rs`, `terminal_view/` | the terminal panel, its mouse and selection handling, and its agent tracker |
| `assets.rs` | icons and images the app bundles |
| `demo.rs` | demo mode for the README screenshots |

### `ui/` feature folders

Each folder has a module file next to it (`ui/browser.rs` for `ui/browser/`). Where a folder is named after its
main view, that view lives in the module file itself (`ui/browser.rs` is the browser pane).

| Folder | To change ..., go to ... |
|--------|--------------------------|
| `ui/shell/` | the window around the panes: windows and the workspace (`workspace.rs`, `windows.rs`), title bar, sidebar (`chrome.rs`, with the window layout) and sidebar bottom, footer, the action strip between split panes, pane resizing, theme and palette (`theme.rs`), dialog chrome, View and keyboard menus, shortcuts, undo toast, welcome sheet, About |
| `ui/browser.rs`, `ui/browser/` | one browser pane: tab strip, breadcrumb, list, icon and column views, file rows and groups, thumbnails, pockets, expand all, selection bar, entry menus, clipboard, folder watch and history, path completion, select by pattern, git status, recent changes, search |
| `ui/preview.rs`, `ui/preview/` | the preview panel and window, filmstrip, pin, wipe compare, frame backdrop, media player, PDF reader |
| `ui/stack.rs`, `ui/stack/` | the shelf, Stack mode's inspector and its sheet |
| `ui/fileops.rs`, `ui/fileops/` | file commands and transfers: copy/move, Move to, batch rename, Open With, permissions, admin retry, Full Disk Access help |
| `ui/remote.rs`, `ui/remote/` | remote (SFTP) folders, remote delete, Connect to Server, the SFTP connect flow, network shares |
| `ui/tools.rs`, `ui/tools/` | the tools: archives, folder compare, disk usage, duplicates, checksum, the Overview page |
| `ui/agent.rs`, `ui/agent/` | coding-agent awareness: the agent watch, row marks and the Agent changes dialog |
| `ui/settings.rs`, `ui/settings/` | the Settings dialog, its tabs, the custom background, saved workspaces |

Views reach each other by full paths (`crate::ui::shell::workspace::Workspace`). Debug selectors, action names and
keymap names do not depend on the file layout.

## Tests

| What | Where |
|------|-------|
| Unit tests | next to the code, in `#[cfg(test)] mod tests` |
| Headless UI tests | `crates/wayfold/src/ui_tests/`, in the same feature folders as `ui/` (`ui_tests/browser/` tests `ui/browser/`) |
| UI test harness | `ui_tests/harness.rs` (`Env`, `open`, `start` and helpers); each folder module re-exports it as `super::harness` |
| Cross-cutting UI tests | `ui_tests/` root: accessibility, all actions, key bindings and presets, regressions, demo mode, settings model, terminal |
| Core tests | `crates/wayfold-core`: unit tests in the modules, integration tests in `crates/wayfold-core/tests/` |

Run everything with `cargo test -p wayfold` and `cargo test -p wayfold-core`.

## The core crate (`crates/wayfold-core/src`)

| Module | Holds |
|--------|-------|
| `fs/` | read-only file system access: entries, progressive listing, volumes, watching |
| `ops/` | mutating file operations: create, rename, trash, transfers, batch rename, undo, the crash-safe journal |
| `platform/` | macOS services (Quick Look, ImageIO, Spotlight, keychain, clipboard, share, network mounts and more) |
| `terminal/` | PTY sessions, shell integration, directory follow |
| `sftp/`, `remote/` | SFTP browsing; Bonjour servers (`remote/net.rs`) and saved server addresses (`remote/servers.rs`) |
| `archive/`, `tools/` | the data behind the tools: archives; folder compare, disk usage, duplicates, checksum, the Overview page |
| `store/` | persisted app state: JSON storage (`storage.rs`), shelf, folder history (`frecency.rs`), custom background |
| `search.rs`, `preview.rs`, `git.rs`, `git/`, `changes.rs`, `perms.rs` | search, bounded preview decoding, git status and its cache, agent change log, the permissions editor |
| `pool.rs`, `color.rs`, `path_text.rs` | bounded worker pools, colour math, path text |

Core folders keep their module file inside (`tools/mod.rs`); `git.rs` beside `git/` is the one exception. Paths from the app
are full (`wayfold_core::store::storage`); there are no re-exports at old paths.
