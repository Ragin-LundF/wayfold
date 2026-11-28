#!/bin/bash
# Builds an unsigned Wayfold.app (OQ-4): release binary, Info.plist, third-party notices.
# Ad-hoc signed only, so Gatekeeper asks on first launch (right-click > Open).
# Output: target/release/Wayfold.app; with --dmg also target/release/Wayfold_<version>_aarch64.dmg
# (the asset name the Homebrew tap's update workflow looks for).
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
cd "$root"
export PATH="/opt/homebrew/opt/rustup/bin:$PATH" # rustup proxy, so rust-toolchain.toml applies

cargo build --release --locked -p wayfold
version="$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)"

app="target/release/Wayfold.app"
rm -rf "$app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
cp target/release/wayfold "$app/Contents/MacOS/wayfold"
cp THIRD-PARTY-NOTICES.md "$app/Contents/Resources/"
cp -R licenses "$app/Contents/Resources/licenses"

cat > "$app/Contents/Info.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleName</key><string>Wayfold</string>
  <key>CFBundleDisplayName</key><string>Wayfold</string>
  <key>CFBundleIdentifier</key><string>dev.wayfold.Wayfold</string>
  <key>CFBundleExecutable</key><string>wayfold</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>${version}</string>
  <key>CFBundleVersion</key><string>${version}</string>
  <key>CFBundleInfoDictionaryVersion</key><string>6.0</string>
  <key>LSApplicationCategoryType</key><string>public.app-category.productivity</string>
  <key>NSHighResolutionCapable</key><true/>
  <!-- Folder handler (spec 09, R1): rank Alternate, so installing never takes over folders by itself. -->
  <key>CFBundleDocumentTypes</key>
  <array>
    <dict>
      <key>CFBundleTypeName</key><string>Folder</string>
      <key>CFBundleTypeRole</key><string>Viewer</string>
      <key>LSHandlerRank</key><string>Alternate</string>
      <key>LSItemContentTypes</key><array><string>public.folder</string></array>
    </dict>
  </array>
  <key>NSDesktopFolderUsageDescription</key><string>Wayfold shows and manages the files you browse to.</string>
  <key>NSDocumentsFolderUsageDescription</key><string>Wayfold shows and manages the files you browse to.</string>
  <key>NSDownloadsFolderUsageDescription</key><string>Wayfold shows and manages the files you browse to.</string>
  <key>NSRemovableVolumesUsageDescription</key><string>Wayfold shows and manages files on removable drives.</string>
  <key>NSNetworkVolumesUsageDescription</key><string>Wayfold shows and manages files on network volumes.</string>
</dict>
</plist>
EOF

plutil -lint "$app/Contents/Info.plist" >/dev/null
codesign --force --deep --sign - "$app"
echo "Built $app ($version)"

if [ "${1:-}" = "--dmg" ]; then
  stage="$(mktemp -d)"
  trap 'rm -rf "$stage"' EXIT
  cp -R "$app" "$stage/"
  ln -s /Applications "$stage/Applications"
  dmg="target/release/Wayfold_${version}_aarch64.dmg"
  rm -f "$dmg"
  # UDZO opens on every supported macOS; `diskutil image` replaces hdiutil from macOS 27 on.
  if diskutil image create from --help >/dev/null 2>&1; then
    diskutil image create from --format UDZO --volumeName Wayfold "$stage" "$dmg" >/dev/null
  else
    # hdiutil sometimes fails with "Resource busy" on CI runners; one retry is enough
    hdiutil create -volname Wayfold -srcfolder "$stage" -format UDZO "$dmg" >/dev/null ||
      { sleep 5; hdiutil create -volname Wayfold -srcfolder "$stage" -format UDZO "$dmg" >/dev/null; }
  fi
  echo "Built $dmg"
fi
