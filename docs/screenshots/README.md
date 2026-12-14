# Screenshots

The README images in this folder are made by `scripts/screenshots.sh` on a generated demo disk.
They never show a real home folder, volume, server, user name or host name.

```sh
scripts/screenshots.sh                 # build, then capture every scene
scripts/screenshots.sh preview network # only these scenes
scripts/screenshots.sh --no-build      # reuse target/release/WayFold
scripts/screenshots.sh --list          # scene names
scripts/screenshots.sh --prepare main-dark   # write the scene only, print how to start it by hand
```

Each scene becomes `docs/screenshots/<scene>.png`: the window only, without shadow, at
2400x1602 pixels (the 1200x800 point window on a Retina display; the capture adds one point of
window edge).

## Requirements

- macOS with the Xcode command line tools (`swiftc` builds `scripts/screenshot-tool.swift`).
- A display of at least 1200x800 points.
- **Screen Recording** permission for the app that runs the script (Terminal, iTerm, the IDE):
  `screencapture` needs it. Finding the window id does not.
- The app windows open while the script runs; don't type into them.

## How it works

1. The script builds the release binary and creates a demo tree under `target/screenshot-demo.noindex/`:
   `home/` (projects, photos, documents with sizes, dates and Finder tags), `volumes/` (fake disks
   and NAS shares), `zsh/.zshrc` (neutral prompt) and `demo.json` (sidebar volumes and servers).
2. For each scene it writes a fresh data dir (`settings.json`, `session.json`, `prefs.json`, and
   `shelf.json` for Stack) and
   starts the app with:
   - `WAYFOLD_DEMO=<demo tree>`: demo mode (`crates/wayfold/src/demo.rs`). HOME, ZDOTDIR, SHELL and
     TMPDIR point into the demo tree; volumes and servers come from `demo.json` (no mount table, no
     Bonjour); Trash, pasteboard, connect and eject go to the test seams; the path bar shows the demo
     home as `/Users/alex` and demo volumes as `/Volumes/…`. A broken `demo.json` stops the app.
   - `WAYFOLD_DATA_DIR=<demo tree>/data`: the scene's settings, session and preferences.
   - `WAYFOLD_DEMO_OPEN=<actions>`: GPUI actions run on the window 1.5 s after start, for UI state
     that is not stored in the data dir (Settings dialog, terminal, preview, the Frame pin).
     `demo::SettingsOnAppearance` in the list makes Settings open on its Appearance tab.
3. It waits for the first frame, captures the window with `screencapture -l<window id> -o` and quits
   the app.

## Adding a screenshot

Add a `scene_<name>` function to `scripts/screenshots.sh` (dashes in the name become underscores) and
add the name to `SCENES`. A scene uses:

- `write_settings '<extra JSON members>'`, e.g. `'"ui_size": "large"'`; the theme is Ink with
  background artwork unless `THEME=<theme>` is set, e.g. `THEME=glacier`;
- `write_session <active pane> "$(pane <active tab> "$(tab <path in demo> [List|Icons|Columns])" …)" […]`;
- `write_prefs [preview width]` (favorites and recents of the demo user);
- `write_shelf <path in demo> …` (the shelf, oldest first);
- `OPEN="wayfold::OpenSettings,…"` for actions to run after start (any action name from
  `crates/wayfold/src/app/actions.rs`; an unknown name stops the app).

New demo files go into `make_demo_tree` (`file`, `photo`, `tag` helpers). Check a scene headless with:

```sh
scripts/screenshots.sh --prepare <scene>
cargo test -p wayfold --bin WayFold demo_prepared -- --ignored
```
