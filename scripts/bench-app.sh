#!/bin/bash
# Release benchmarks for T-155 (04-acceptance.md): startup to first frame, idle memory, idle CPU.
# Launches the release app with an isolated data folder, so real prefs stay untouched.
# It opens a window: run it only while nobody else uses the Mac (decision Q-96).
# Usage: scripts/bench-app.sh [runs]   (default 3)
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
cd "$root"
export PATH="/opt/homebrew/opt/rustup/bin:$PATH" # rustup proxy, so rust-toolchain.toml applies
cargo build --release -p wayfold

runs="${1:-3}"
scratch="$(mktemp -d)"
pid=""
# never leave a window running if a step fails
trap '[ -n "$pid" ] && kill "$pid" 2>/dev/null; rm -rf "$scratch"' EXIT

for run in $(seq "$runs"); do
  log="$scratch/run$run.log"
  WAYFOLD_DATA_DIR="$scratch/data$run" WAYFOLD_LOG=info target/release/wayfold 2>"$log" &
  pid=$!
  for _ in $(seq 100); do grep -q "first frame" "$log" && break; sleep 0.1; done
  # tracing colors its fields, so strip ANSI codes before parsing
  startup="$(perl -ne 's/\e\[[0-9;]*m//g; print "$1\n" if /startup_ms=(\d+)/' "$log" | head -1)"
  [ -n "$startup" ] || echo "run $run: no first-frame line in the log" >&2
  sleep 10 # let listing, font loading and caches settle before the idle sample
  rss_kb="$(ps -o rss= -p "$pid" | tr -d ' ')"
  # physical footprint is what Activity Monitor shows; RSS also counts shared framework pages
  footprint="$(footprint -p "$pid" 2>/dev/null | sed -n 's/.*Footprint: \([0-9]* [KMG]B\).*/\1/p')"
  cpu="$(top -l 2 -s 3 -pid "$pid" -stats cpu | tail -1)" # second sample: CPU over 3 s
  kill "$pid"
  wait "$pid" 2>/dev/null || true
  pid=""
  echo "run $run: startup ${startup:-?} ms, idle footprint ${footprint:-?}, RSS $((rss_kb / 1024)) MB, idle CPU ${cpu}%"
done
