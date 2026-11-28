#!/bin/bash
# Regenerates crates/wayfold/assets/icon/AppIcon.icns from wayfold-icon.svg (macOS iconutil + Inkscape).
# The .icns is checked in because CI has no Inkscape; run this after changing the SVG.
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
icon_dir="$root/crates/wayfold/assets/icon"
inkscape="${INKSCAPE:-/opt/homebrew/bin/inkscape}"

work="$root/target/icon"
iconset="$work/AppIcon.iconset"
rm -rf "$work"
mkdir -p "$iconset"

for size in 16 32 128 256 512; do
  "$inkscape" "$icon_dir/wayfold-icon.svg" --export-type=png -w "$size" -h "$size" \
    --export-filename="$iconset/icon_${size}x${size}.png" 2>/dev/null
  "$inkscape" "$icon_dir/wayfold-icon.svg" --export-type=png -w $((size * 2)) -h $((size * 2)) \
    --export-filename="$iconset/icon_${size}x${size}@2x.png" 2>/dev/null
done

iconutil -c icns "$iconset" -o "$icon_dir/AppIcon.icns"
echo "Built $icon_dir/AppIcon.icns"
