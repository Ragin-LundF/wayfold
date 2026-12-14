#!/bin/bash
# Bakes crates/wayfold/assets/art/folds.svg into one 2400x1500 JPEG per theme (TH-Q19: no @2x, small binary).
# GPUI has no CSS filters, so each theme's artwork filter and its 112° mist overlay (design guide,
# "Theme treatment") are applied here. The JPEGs are checked in; run this by hand after changing the master.
# The mist gradient is baked for the 16:10 master; the app stretches the JPEG to the window like the prototype's
# `background-size: 100% 100%`, so the mist angle drifts slightly on other window shapes.
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
art_dir="$root/crates/wayfold/assets/art"
inkscape="${INKSCAPE:-/opt/homebrew/bin/inkscape}"
quality="${JPEG_QUALITY:-95}"  # sips percent; ~1 MB for all six, no visible loss on these gradients

work="$root/target/art"
rm -rf "$work"
mkdir -p "$work"

saturate() { echo "<feColorMatrix type=\"saturate\" values=\"$1\"/>"; }
brightness() { echo "<feComponentTransfer><feFuncR type=\"linear\" slope=\"$1\"/><feFuncG type=\"linear\" slope=\"$1\"/><feFuncB type=\"linear\" slope=\"$1\"/></feComponentTransfer>"; }
hue_rotate() { echo "<feColorMatrix type=\"hueRotate\" values=\"$1\"/>"; }
sepia() { echo '<feColorMatrix type="matrix" values=".393 .769 .189 0 0 .349 .686 .168 0 0 .272 .534 .131 0 0 0 0 0 1 0"/>'; }

# theme, mist colour, mist opacity, filter primitives in CSS order (empty = original artwork)
render() {
  local theme="$1" mist="$2" opacity="$3" primitives="$4"
  local svg="$work/$theme.svg"
  local filter_attr=""
  [ -n "$primitives" ] && filter_attr=' filter="url(#wf-silk)"'
  {
    echo '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 1600 1000" preserveAspectRatio="none"><defs>'
    echo "<filter id=\"wf-silk\" filterUnits=\"userSpaceOnUse\" x=\"0\" y=\"0\" width=\"1600\" height=\"1000\" color-interpolation-filters=\"sRGB\">$primitives</filter>"
    # CSS linear-gradient(112deg, ...) over 1600x1000: the line runs through the centre, length |w sin a| + |h cos a|.
    echo "<linearGradient id=\"wf-mist\" gradientUnits=\"userSpaceOnUse\" x1=\"-61.4\" y1=\"152\" x2=\"1661.4\" y2=\"848\">"
    echo "<stop stop-color=\"$mist\" stop-opacity=\"$opacity\"/>"
    echo "<stop offset=\".4\" stop-color=\"$mist\" stop-opacity=\"$(awk -v o="$opacity" 'BEGIN { printf "%.3f", o * 0.53 }')\"/>"
    echo "<stop offset=\"1\" stop-color=\"$mist\" stop-opacity=\"$opacity\"/>"
    echo "</linearGradient></defs><g$filter_attr>"
    # The master's body without its own <svg> wrapper: assumes the open and close tags are its first and last line.
    sed '1d;$d' "$art_dir/folds.svg"
    echo '</g><rect width="1600" height="1000" fill="url(#wf-mist)"/></svg>'
  } > "$svg"
  local png="$work/$theme.png" out
  # Inkscape's chatter (sandbox warnings) is shown only when the export fails.
  if ! out=$("$inkscape" "$svg" --export-type=png --export-png-color-mode=RGB_8 -w 2400 -h 1500 --export-filename="$png" 2>&1); then
    echo "$out" >&2
    exit 1
  fi
  sips -s format jpeg -s formatOptions "$quality" "$png" --out "$art_dir/$(echo "$theme" | tr '[:upper:]' '[:lower:]').jpg" > /dev/null
}

# Mist opacities are the guide's alpha bytes / 255 (C9, DF, ED, BC, D9, E0).
render Glacier "#EAF1FF" 0.788 ""
render Ink "#0C1327" 0.875 "$(saturate 0.64)$(brightness 0.53)"
render Linen "#F4EEE5" 0.929 "$(sepia)$(saturate 1.7)"
render Jade "#E5F4EA" 0.737 "$(hue_rotate -79)$(saturate 0.72)"
render Dusk "#281831" 0.851 "$(hue_rotate 91)$(saturate 1.5)$(brightness 0.67)"
render Graphite "#1C1C1C" 0.878 "$(saturate 0)$(brightness 0.35)"
echo "Built $(ls "$art_dir"/*.jpg | wc -l | tr -d ' ') JPEGs in $art_dir"
