#!/bin/bash
# Builds WayFold.app (OQ-4): release binary, Info.plist, third-party notices.
# Not notarized, so Gatekeeper asks on first launch (right-click > Open). Signed with the stable
# "WayFold Local Signing" certificate (scripts/make-signing-cert.sh) when it is in the keychain, so
# macOS keeps privacy permissions across builds; otherwise ad-hoc, and every build loses them.
# Output: target/release/WayFold.app; with --dmg also target/release/WayFold_<version>_aarch64.dmg
# (the asset name the Homebrew tap's update workflow looks for).
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
cd "$root"
export PATH="/opt/homebrew/opt/rustup/bin:$PATH" # rustup proxy, so rust-toolchain.toml applies

cargo build --release --locked -p wayfold
version="$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)"

app="target/release/WayFold.app"
rm -rf "$app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
cp target/release/WayFold "$app/Contents/MacOS/WayFold"
cp THIRD-PARTY-NOTICES.md "$app/Contents/Resources/"
cp crates/wayfold/assets/icon/AppIcon.icns "$app/Contents/Resources/"
cp -R licenses "$app/Contents/Resources/licenses"

cat > "$app/Contents/Info.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleName</key><string>WayFold</string>
  <key>CFBundleDisplayName</key><string>WayFold</string>
  <key>CFBundleIdentifier</key><string>dev.wayfold.Wayfold</string>
  <key>CFBundleExecutable</key><string>WayFold</string>
  <key>CFBundleIconFile</key><string>AppIcon</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>${version}</string>
  <key>CFBundleVersion</key><string>${version}</string>
  <key>CFBundleInfoDictionaryVersion</key><string>6.0</string>
  <key>LSApplicationCategoryType</key><string>public.app-category.productivity</string>
  <key>NSHighResolutionCapable</key><true/>
  <!-- T-247: malloc keeps up to ~32 freed large blocks per zone dirty, and they count in the
       footprint until memory pressure (+300-450 MB after arrowing through photos). Previews free
       many 10-16 MB buffers, so the cache is off; decoding is not slower without it. -->
  <key>LSEnvironment</key><dict><key>MallocLargeCache</key><string>0</string></dict>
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
  <key>NSDesktopFolderUsageDescription</key><string>WayFold shows and manages the files you browse to.</string>
  <key>NSDocumentsFolderUsageDescription</key><string>WayFold shows and manages the files you browse to.</string>
  <key>NSDownloadsFolderUsageDescription</key><string>WayFold shows and manages the files you browse to.</string>
  <key>NSRemovableVolumesUsageDescription</key><string>WayFold shows and manages files on removable drives.</string>
  <key>NSNetworkVolumesUsageDescription</key><string>WayFold shows and manages files on network volumes.</string>
  <!-- macOS refuses Move to Trash for some iCloud Desktop items; WayFold then asks Finder (ops/trash.rs). -->
  <key>NSAppleEventsUsageDescription</key><string>WayFold asks Finder to move items to the Trash when macOS does not let it do so itself, so "Put Back" keeps working.</string>
  <key>NSLocalNetworkUsageDescription</key><string>WayFold finds file servers on your network, such as a NAS, and shows them in the sidebar.</string>
  <key>NSBonjourServices</key>
  <array>
    <string>_smb._tcp</string>
    <string>_afpovertcp._tcp</string>
    <string>_nfs._tcp</string>
  </array>
</dict>
</plist>
EOF

plutil -lint "$app/Contents/Info.plist" >/dev/null
# No hardened runtime: with `--options runtime` (notarization) the Finder trash fallback needs the
# com.apple.security.automation.apple-events entitlement, or macOS never shows its Automation prompt.
identity="${WAYFOLD_SIGN_IDENTITY:-WayFold Local Signing}"
ids="$(security find-identity -v -p codesigning)"
if grep -qF "\"$identity\"" <<<"$ids"; then
  codesign --force --deep --sign "$identity" "$app"
elif [ -n "${WAYFOLD_REQUIRE_SIGNING:-}" ]; then
  echo "error: signing identity \"$identity\" not found or not trusted" >&2
  exit 1
else
  echo "warning: no \"$identity\" signing identity (run scripts/make-signing-cert.sh);" \
    "signing ad-hoc, so macOS asks for folder permissions again after every update" >&2
  codesign --force --deep --sign - "$app"
fi
echo "Built $app ($version)"

if [ "${1:-}" = "--dmg" ]; then
  stage="$(mktemp -d)"
  trap 'rm -rf "$stage"' EXIT
  cp -R "$app" "$stage/"
  ln -s /Applications "$stage/Applications"
  dmg="target/release/WayFold_${version}_aarch64.dmg"
  rm -f "$dmg"
  # UDZO opens on every supported macOS; `diskutil image` replaces hdiutil from macOS 27 on.
  if diskutil image create from --help >/dev/null 2>&1; then
    diskutil image create from --format UDZO --volumeName WayFold "$stage" "$dmg" >/dev/null
  else
    # hdiutil sometimes fails with "Resource busy" on CI runners; one retry is enough
    hdiutil create -volname WayFold -srcfolder "$stage" -format UDZO "$dmg" >/dev/null ||
      { sleep 5; hdiutil create -volname WayFold -srcfolder "$stage" -format UDZO "$dmg" >/dev/null; }
  fi
  echo "Built $dmg"
fi
