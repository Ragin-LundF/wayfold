#!/bin/bash
# Builds the DMG on this Mac and attaches it to the GitHub release of the current version's tag,
# because the GitHub runners cannot build WayFold. Creates the release (notes from CHANGELOG.md)
# if the tag has none yet; replaces an existing DMG asset of the same name.
#
# Usage:  scripts/publish-release.sh
# Needs:  gh (logged in), the tag v<version> pushed, the "WayFold Local Signing" certificate
#         (scripts/make-signing-cert.sh): a release is never signed ad-hoc.
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
cd "$root"

version="$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)"
tag="v$version"

git rev-parse -q --verify "refs/tags/$tag" >/dev/null || { echo "Tag $tag does not exist; tag and push first." >&2; exit 1; }
git ls-remote --exit-code --tags origin "$tag" >/dev/null || { echo "Tag $tag is not on GitHub; run: git push origin $tag" >&2; exit 1; }
# Compare files, not commits: the tag usually sits on main's merge commit, develop has the same files.
# .github is left out because it does not change the DMG.
git diff --quiet "$tag" -- . ':!.github' || { echo "Your files differ from $tag; check out the tag first." >&2; exit 1; }

WAYFOLD_REQUIRE_SIGNING=1 scripts/package-app.sh --dmg
dmg="target/release/WayFold_${version}_aarch64.dmg"

if ! gh release view "$tag" >/dev/null 2>&1; then
  notes="$(awk -v v="$version" '$0 ~ "^## "v" " {on=1; next} /^## / {on=0} on' CHANGELOG.md)"
  gh release create "$tag" --title "WayFold $version" --notes "$notes" --verify-tag
fi
gh release upload "$tag" "$dmg" --clobber
echo "Uploaded $dmg to $tag"
