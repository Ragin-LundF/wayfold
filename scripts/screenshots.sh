#!/bin/bash
# Takes the README screenshots of WayFold on a generated demo disk, never on yours.
#
# Usage:  scripts/screenshots.sh [--no-build] [scene ...]
#         scripts/screenshots.sh --list
#         scripts/screenshots.sh --prepare <scene>
#   No scene names: all scenes. Output: docs/screenshots/<scene>.png (window only, no shadow).
#   --prepare only writes the demo tree and the scene's data dir and prints how to start the app on
#   it by hand; the ignored UI test `demo_prepared_scene_restores_on_demo_data_only` checks it headless.
#
# How it works:
#   1. builds the release binary and scripts/screenshot-tool.swift (into target/screenshots/);
#   2. creates a demo tree under target/screenshot-demo.noindex/ (home with projects, photos, documents,
#      fake volumes and a fake NAS share, a neutral zsh config, demo.json for the sidebar);
#   3. per scene: writes a fresh data dir (settings.json, session.json, prefs.json, shelf.json), starts the app
#      with WAYFOLD_DEMO (demo mode, see crates/wayfold/src/demo.rs) and WAYFOLD_DATA_DIR, waits for
#      the first frame, captures the window with `screencapture -l<window id>` and quits the app.
#
# Adding a screenshot: write a `scene_<name>` function below (dashes in the name become
# underscores) and add the name to SCENES. A scene calls write_settings / write_session / write_shelf /
# write_prefs and may set OPEN to actions run after start, e.g. OPEN="wayfold::OpenSettings".
#
# Needs: macOS with Xcode command line tools (swiftc), a display of at least 1200x800 points
# (Retina gives 2400x1602 pixel images), and Screen Recording permission for the app that runs
# this script (Terminal, iTerm, the IDE), which `screencapture` uses. Nothing is written outside
# target/ and docs/screenshots/; the app's HOME, data, Trash, pasteboard and network are redirected.
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd -P)"
cd "$root"
export PATH="/opt/homebrew/opt/rustup/bin:$PATH" # rustup proxy, so rust-toolchain.toml applies

SCENES="main-dark main-light split-terminal preview frame stack settings network"
demo="$root/target/screenshot-demo.noindex"
work="$root/target/screenshots"
out="$root/docs/screenshots"
bin="$root/target/release/WayFold"
tool="$work/screenshot-tool"
# Seconds between the first frame and the capture: startup actions wait 1.5 s, previews load after.
settle="${SETTLE:-3.5}"
app_pid=""

die() {
  echo "screenshots: $*" >&2
  exit 1
}

quit_app() {
  if [ -n "$app_pid" ] && kill -0 "$app_pid" 2>/dev/null; then
    kill "$app_pid" 2>/dev/null || true
    wait "$app_pid" 2>/dev/null || true
  fi
  app_pid=""
}
trap quit_app EXIT

# ----- demo tree ---------------------------------------------------------------------------

# file <path in demo> <size for a sparse file, e.g. 18m | - for text> <mtime YYYYMMDDhhmm> [text]
file() {
  local path="$demo/$1"
  mkdir -p "$(dirname "$path")"
  if [ "$2" = "-" ]; then
    printf '%s\n' "${4:-}" >"$path"
  else
    mkfile -n "$2" "$path"
  fi
  touch -t "$3" "$path"
}

# photo <path in demo> <seed> <mtime>
photo() {
  mkdir -p "$(dirname "$demo/$1")"
  "$tool" photo "$demo/$1" 1600 1067 "$2"
  touch -t "$3" "$demo/$1"
}

# tag <path in demo> <name> <Finder color index> [<name> <index> ...]
# Color indexes: Gray 1, Green 2, Purple 3, Blue 4, Yellow 5, Red 6, Orange 7.
tag() {
  local path="$demo/$1" plist="$work/tags.plist" xml=""
  shift
  while [ $# -ge 2 ]; do
    xml="$xml<string>$1"$'\n'"$2</string>"
    shift 2
  done
  printf '<?xml version="1.0" encoding="UTF-8"?><plist version="1.0"><array>%s</array></plist>' "$xml" >"$plist"
  plutil -convert binary1 "$plist"
  /usr/bin/xattr -wx com.apple.metadata:_kMDItemUserTags "$(xxd -p "$plist" | tr -d '\n')" "$path"
}

make_demo_tree() {
  rm -rf "$demo"
  mkdir -p "$demo/zsh"

  cat >"$demo/demo.json" <<'EOF'
{
  "shown_home": "/Users/alex",
  "mounts": [
    { "path": "volumes/Macintosh HD" },
    { "path": "volumes/Photos SSD", "ejectable": true },
    { "path": "volumes/Media", "local": false, "fs_type": "smbfs", "source": "//alex@nas._smb._tcp.local/Media" },
    { "path": "volumes/Backup", "local": false, "fs_type": "smbfs", "source": "//alex@nas._smb._tcp.local/Backup" }
  ],
  "servers": [
    { "name": "nas", "service": "_smb._tcp", "host": "nas.local", "port": 445 },
    { "name": "studio-imac", "service": "_smb._tcp", "host": "studio-imac.local", "port": 445 },
    { "name": "archive", "service": "_afpovertcp._tcp", "host": "archive.local", "port": 548 }
  ]
}
EOF

  # Neutral prompt: no user or host name, none of the user's shell config.
  cat >"$demo/zsh/.zshrc" <<'EOF'
PROMPT='%F{cyan}%~%f %# '
RPROMPT=''
HISTFILE="$ZDOTDIR/.zsh_history"
unsetopt BEEP
print -P '%F{cyan}%~%f %# ls'
ls -G
EOF

  # Home
  file "home/Desktop/todo.txt" - 202611271830 "- send invoice 0412
- book train to Porto
- review site copy"
  photo "home/Desktop/Moodboard.jpg" 11 202611261410
  file "home/Documents/Invoices/Invoice-2026-0410.pdf" 84k 202609300915
  file "home/Documents/Invoices/Invoice-2026-0411.pdf" 91k 202610310920
  file "home/Documents/Invoices/Invoice-2026-0412.pdf" 88k 202611270940
  file "home/Documents/Contracts/Studio lease.pdf" 1236k 202603011200
  file "home/Documents/Contracts/Freelance agreement.pdf" 412k 202605141630
  file "home/Documents/Tax 2025/Receipts.zip" 23m 202604021105
  file "home/Documents/Tax 2025/Return 2025.pdf" 2340k 202605201400
  file "home/Documents/Budget 2026.xlsx" 48k 202611251755
  file "home/Documents/Travel insurance.pdf" 320k 202608120830
  file "home/Documents/Meeting notes.md" - 202611281012 "# Kick-off: site relaunch

- Launch target: end of January
- Hero video: reuse the Lisbon footage
- Next sync: Thursday 10:00"
  file "home/Documents/Reading list.txt" - 202610190745 "The Pragmatic Programmer
A Philosophy of Software Design
Designing Data-Intensive Applications"
  tag "home/Documents/Budget 2026.xlsx" Green 2
  tag "home/Documents/Invoices" Orange 7
  tag "home/Documents/Meeting notes.md" Blue 4
  tag "home/Documents/Travel insurance.pdf" Red 6
  tag "home/Documents/Contracts" Purple 3

  file "home/Downloads/Figma-126.4.dmg" 212m 202611221508
  file "home/Downloads/ffmpeg-7.1.tar.xz" 18m 202611180921
  file "home/Downloads/font-inter-4.1.zip" 4812k 202611120814
  file "home/Downloads/lisbon-tram-map.pdf" 2301k 202610290711
  file "home/Downloads/rustup-init" 12m 202611051633
  file "home/Downloads/boarding-pass-TP1351.pdf" 188k 202610300602

  local i
  for i in 0 1 2 3 4 5 6 7 8 9; do
    photo "home/Pictures/Lisbon 2026/IMG_40$((12 + i)).jpg" "$((20 + i))" "2026103$((i % 2))1$((i))42"
  done
  photo "home/Pictures/Lisbon 2026/Alfama panorama.jpg" 41 202610311905
  tag "home/Pictures/Lisbon 2026/Alfama panorama.jpg" Yellow 5
  photo "home/Pictures/Wallpapers/Dunes.jpg" 52 202607020900
  photo "home/Pictures/Wallpapers/Fjord.jpg" 53 202607020901
  photo "home/Pictures/Postcard Belem.jpg" 54 202611031015
  photo "home/Pictures/Tram 28 print.jpg" 55 202611031020
  file "home/Movies/Lisbon trip.mov" 640m 202611021930
  file "home/Music/Playlists/Focus.m3u" - 202609111200 "#EXTM3U"

  file "home/Projects/wayfold-site/README.md" - 202611281105 "# wayfold-site

Landing page for WayFold, built with Astro.

## Develop

    npm install
    npm run dev

## Deploy

Pushes to \`main\` deploy to the static host."
  file "home/Projects/wayfold-site/package.json" - 202611241720 '{
  "name": "wayfold-site",
  "private": true,
  "scripts": { "dev": "astro dev", "build": "astro build" },
  "dependencies": { "astro": "^5.2.0" }
}'
  file "home/Projects/wayfold-site/astro.config.mjs" - 202611201010 "import { defineConfig } from 'astro/config';
export default defineConfig({ site: 'https://example.com' });"
  file "home/Projects/wayfold-site/src/pages/index.astro" - 202611281050 "---
import Hero from '../components/Hero.astro';
---
<Hero />"
  file "home/Projects/wayfold-site/src/components/Hero.astro" - 202611271440 "<section class=\"hero\"><h1>Files, fast.</h1></section>"
  file "home/Projects/wayfold-site/public/favicon.svg" - 202611101200 '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16"><circle cx="8" cy="8" r="7"/></svg>'
  file "home/Projects/wayfold-site/.gitignore" - 202611101200 "node_modules/
dist/"
  file "home/Projects/aurora-api/Cargo.toml" - 202611230915 '[package]
name = "aurora-api"
version = "0.4.1"
edition = "2024"'
  file "home/Projects/aurora-api/Cargo.lock" 64k 202611230916
  file "home/Projects/aurora-api/src/main.rs" - 202611261702 'fn main() {
    aurora_api::serve("0.0.0.0:8080");
}'
  file "home/Projects/aurora-api/src/routes.rs" - 202611261655 "// HTTP routes"
  file "home/Projects/aurora-api/README.md" - 202611190830 "# aurora-api

Small JSON API for the photo archive."
  file "home/Projects/brand-refresh/palette.md" - 202610150900 "# Palette

- Ink #1d2433
- Sand #e9dfcc
- Sea #2f8f9d"
  file "home/Projects/brand-refresh/logo.svg" - 202610141100 '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 32 32"><rect width="32" height="32" rx="8"/></svg>'
  photo "home/Projects/brand-refresh/Logo final v3.jpg" 61 202610161530
  file "home/Projects/notes-cli/main.go" - 202609281020 "package main"
  file "home/Projects/notes-cli/go.mod" - 202609281019 "module example.com/notes-cli"
  tag "home/Projects/wayfold-site" Blue 4
  tag "home/Projects/aurora-api" Green 2

  # Volumes and the NAS shares
  mkdir -p "$demo/volumes/Macintosh HD/Applications" "$demo/volumes/Macintosh HD/Library" \
    "$demo/volumes/Macintosh HD/System" "$demo/volumes/Macintosh HD/Users"
  for i in 1 2 3 4 5 6; do
    file "volumes/Photos SSD/RAW 2026/DSC0$((1180 + i)).ARW" 24m "20261031$((10 + i))05"
  done
  photo "volumes/Photos SSD/Exports/Tram 28.jpg" 71 202611011210
  photo "volumes/Photos SSD/Exports/Miradouro.jpg" 72 202611011212
  file "volumes/Photos SSD/Lightroom Catalog.lrcat" 384m 202611271900
  file "volumes/Media/Movies/Arrival (2016).mkv" 4g 202403101900
  file "volumes/Media/Movies/Spirited Away (2001).mkv" 3g 202401051830
  file "volumes/Media/TV Shows/Severance/S02E01.mkv" 1800m 202501172100
  file "volumes/Media/Music/Lisbon Fado Mix.flac" 412m 202611050900
  file "volumes/Media/Family Videos/Birthday 2025.mov" 2g 202508160700
  file "volumes/Backup/MacBook Pro.sparsebundle" 12g 202611280300
  file "volumes/Backup/Photos 2025.zip" 7g 202601100400

  # Folder dates: the newest of their contents would be more realistic; one fixed date is enough.
  find "$demo/home" "$demo/volumes" -type d -exec touch -t 202611281130 {} +
}

# ----- data dir writers (used by scenes) ---------------------------------------------------

# settings.json; extra JSON members, e.g. '"mode": "stack"'. Missing members use defaults.
# The theme is Ink (dark) unless THEME names another, e.g. THEME=glacier; background artwork is on.
write_settings() {
  printf '{ "start": "last_session", "theme": "%s", "background_art": true, "show_network_devices": true, "show_recent_folders": true%s }\n' \
    "${THEME:-ink}" "${1:+, $1}" >"$demo/data/settings.json"
}

# tab <path in demo> [List|Icons|Columns]
tab() {
  printf '{ "location": "%s", "view": "%s", "sort": { "key": "Name", "ascending": true, "folders_first": true } }' \
    "$demo/$1" "${2:-List}"
}

# pane <active tab index> <tab json> ...
pane() {
  local active=$1 IFS=,
  shift
  printf '{ "tabs": [%s], "active": %s }' "$*" "$active"
}

# write_session <active pane index> <pane json> [<pane json>]
write_session() {
  local active=$1 IFS=,
  shift
  printf '{ "panes": [%s], "active_pane": %s }\n' "$*" "$active" >"$demo/data/session.json"
}

json_paths() {
  local list="" p
  for p in "$@"; do
    list="$list${list:+, }\"$demo/$p\""
  done
  printf '%s' "$list"
}

# write_prefs [preview width]: favorites and recents of the demo user.
write_prefs() {
  printf '{ "favorites": [%s], "recents": [%s], "preview_width": %s }\n' \
    "$(json_paths home home/Desktop home/Documents home/Downloads home/Projects home/Pictures)" \
    "$(json_paths home/Projects/wayfold-site "home/Pictures/Lisbon 2026" volumes/Media/Movies home/Documents/Invoices)" \
    "${1:-320}" >"$demo/data/prefs.json"
}

# write_shelf <path in demo> ...: the shelf, oldest first (Stack shows the last three as prints).
write_shelf() {
  printf '{ "paths": [%s] }\n' "$(json_paths "$@")" >"$demo/data/shelf.json"
}

# ----- scenes ------------------------------------------------------------------------------

scene_main_dark() {
  write_settings
  write_session 0 "$(pane 1 "$(tab home/Projects)" "$(tab home/Documents)")"
  write_prefs
}

scene_main_light() {
  THEME=glacier scene_main_dark
}

scene_split_terminal() {
  write_settings
  write_session 0 "$(pane 0 "$(tab home/Projects/wayfold-site)")" "$(pane 0 "$(tab home/Downloads)")"
  write_prefs
  OPEN="wayfold::ToggleTerminal"
}

scene_preview() {
  write_settings
  write_session 0 "$(pane 0 "$(tab "home/Pictures/Lisbon 2026" Icons)")"
  write_prefs 380
  OPEN="wayfold::SelectFirst,wayfold::TogglePreview"
}

# Frame: the first photo pinned as the reference, the next one beside it.
scene_frame() {
  write_settings
  write_session 0 "$(pane 0 "$(tab "home/Pictures/Lisbon 2026")")"
  write_prefs
  OPEN="wayfold::SelectFirst,wayfold::PinReference,wayfold::SelectNext"
}

# Stack: a filled shelf in the inspector, the folders of Pictures as pockets.
scene_stack() {
  write_settings
  write_session 0 "$(pane 0 "$(tab home/Pictures)")"
  write_prefs
  write_shelf "home/Documents/Invoices/Invoice-2026-0412.pdf" "home/Projects/brand-refresh/palette.md" \
    "home/Desktop/Moodboard.jpg" "home/Projects/brand-refresh/Logo final v3.jpg" "home/Pictures/Lisbon 2026/Alfama panorama.jpg"
  OPEN="wayfold::ModeStack"
}

scene_settings() {
  scene_main_dark
  OPEN="demo::SettingsOnAppearance,wayfold::OpenSettings"
}

scene_network() {
  write_settings '"sidebar_collapsed": ["favorites", "recent", "tags"]'
  write_session 0 "$(pane 0 "$(tab volumes/Media)")"
  write_prefs
}

# ----- capture -----------------------------------------------------------------------------

# wait_until <seconds> <command...>: true once the command succeeds while the app still runs.
wait_until() {
  local tries=$(($1 * 10))
  shift
  while [ "$tries" -gt 0 ]; do
    kill -0 "$app_pid" 2>/dev/null || return 1
    "$@" && return 0
    sleep 0.1
    tries=$((tries - 1))
  done
  return 1
}

scene_function() {
  printf 'scene_%s' "$1" | tr - _
}

# prepare_scene <name>: writes the scene's data dir and sets OPEN.
prepare_scene() {
  rm -rf "$demo/data"
  mkdir -p "$demo/data"
  OPEN=""
  "$(scene_function "$1")"
}

capture_scene() {
  local name=$1 log="$work/$1.log" wid size
  prepare_scene "$name"
  WAYFOLD_DEMO="$demo" WAYFOLD_DATA_DIR="$demo/data" WAYFOLD_DEMO_OPEN="$OPEN" WAYFOLD_LOG=info \
    "$bin" >/dev/null 2>"$log" &
  app_pid=$!
  wait_until 30 grep -q "first frame" "$log" || die "$name: no first frame, see $log"
  wait_until 10 "$tool" window-id "$app_pid" >/dev/null || die "$name: window not found"
  wid="$("$tool" window-id "$app_pid")" || die "$name: window gone"
  sleep "$settle"
  kill -0 "$app_pid" 2>/dev/null || die "$name: the app quit, see $log"
  screencapture -x -o -l"$wid" "$out/$name.png" || die "$name: screencapture failed (Screen Recording permission?)"
  quit_app
  size="$(sips -g pixelWidth -g pixelHeight "$out/$name.png" | awk '/pixel/ { printf "%s ", $2 }')"
  echo "$out/$name.png: ${size% }"
  # The window is 1200x800 points; screencapture -l adds one point of window edge to its height.
  [ "$size" = "2400 1602 " ] || echo "  warning: expected 2400 1602 (1200x800 window on a Retina display)" >&2
}

build=1
prepare=0
scenes=""
for arg in "$@"; do
  case "$arg" in
    --no-build) build=0 ;;
    --prepare) prepare=1 ;;
    --list)
      echo "$SCENES" | tr ' ' '\n'
      exit 0
      ;;
    -h | --help)
      sed -n '2,/^set -euo/p' "$0" | sed '$d; s/^# \{0,1\}//'
      exit 0
      ;;
    -*) die "unknown option: $arg" ;;
    *) scenes="$scenes $arg" ;;
  esac
done
scenes="${scenes:-$SCENES}"
for scene in $scenes; do
  declare -F "$(scene_function "$scene")" >/dev/null || die "unknown scene: $scene (see --list)"
done

case "$demo" in *[\"\\]*) die "the repository path must not contain quotes or backslashes (JSON)" ;; esac
mkdir -p "$work" "$out"
if [ ! -x "$tool" ] || [ "$root/scripts/screenshot-tool.swift" -nt "$tool" ]; then
  swiftc -O -o "$tool" "$root/scripts/screenshot-tool.swift"
fi
if [ "$prepare" = 1 ]; then
  set -- $scenes
  [ $# = 1 ] || die "--prepare takes exactly one scene"
  make_demo_tree
  prepare_scene "$1"
  echo "Prepared $1. Start it by hand with:"
  echo "  WAYFOLD_DEMO='$demo' WAYFOLD_DATA_DIR='$demo/data' WAYFOLD_DEMO_OPEN='$OPEN' '$bin'"
  exit 0
fi
if [ "$build" = 1 ]; then
  cargo build --release --locked -p wayfold
fi
[ -x "$bin" ] || die "no release binary at $bin (run without --no-build)"
make_demo_tree
for scene in $scenes; do
  capture_scene "$scene"
done
