#!/usr/bin/env bash
set -Eeuo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
VERSION="$(node -p 'require(process.argv[1]).version' "$ROOT/apps/cli/package.json")"
TAG="co-canvas@$VERSION"
SHA="${GITHUB_SHA:?GITHUB_SHA is required}"
OUT="$ROOT/dist-release"

[[ "$VERSION" =~ ^[0-9]+\.[0-9]+\.[0-9]+([+-][0-9A-Za-z.-]+)?$ ]] || { echo 'Invalid release version' >&2; exit 1; }
[[ "$SHA" =~ ^[0-9a-f]{40}$ ]] || { echo 'Invalid commit SHA' >&2; exit 1; }
[ "${GITHUB_ACTIONS:-}" = true ] || { echo 'Release must run in GitHub Actions after both desktop jobs' >&2; exit 1; }

assets=("$OUT/co-canvas-$VERSION-macos-arm64.dmg" "$OUT/co-canvas-$VERSION-macos-x64.dmg")
for asset in "${assets[@]}"; do
  [ -s "$asset" ] && [ ! -L "$asset" ] || { echo "Missing release asset: $asset" >&2; exit 1; }
done

notes="$(mktemp)"
trap 'rm -f "$notes"' EXIT
read_release() {
  gh api --paginate --slurp "repos/${GITHUB_REPOSITORY:?}/releases?per_page=100" | jq -cer --arg tag "$TAG" '[.[][] | select(.tag_name == $tag)] | if length > 1 then error("multiple releases for tag") elif length == 0 then "" else .[0] end'
}
require_draft() {
  release="$(read_release)"
  [ -n "$release" ] && [ "$(jq -r .draft <<< "$release")" = true ] || { echo 'Refusing to modify a missing or published release' >&2; exit 1; }
}
release="$(read_release)"
if [ -n "$release" ]; then
  if [ "$(jq -r .draft <<< "$release")" != true ]; then
    echo "Release $TAG is already published; leaving it unchanged."
    exit 0
  fi
fi

check_tag() {
  local refs commit
  refs="$(git ls-remote origin "refs/tags/$TAG" "refs/tags/$TAG^{}")"
  if [ -z "$refs" ]; then
    echo "Release $TAG has no matching remote tag" >&2
    exit 1
  fi
  commit="$(awk 'END {print $1}' <<< "$refs")"
  [ "$commit" = "$SHA" ] || { echo "Existing tag $TAG does not point to this commit" >&2; exit 1; }
}

refs="$(git ls-remote origin "refs/tags/$TAG" "refs/tags/$TAG^{}")"
if [ -n "$refs" ]; then
  check_tag
else
  if [ -n "${release:-}" ] && [ "$(jq -r .target_commitish <<< "$release")" != "$SHA" ]; then
    echo "Draft $TAG has no tag and its target is not this commit" >&2
    exit 1
  fi
  gh api --method POST "repos/$GITHUB_REPOSITORY/git/refs" -f "ref=refs/tags/$TAG" -f "sha=$SHA" >/dev/null
  check_tag
fi

awk -v version="$VERSION" '
  $0 == "## " version { capture = 1; next }
  capture && /^## / { exit }
  capture { print }
' "$ROOT/apps/cli/CHANGELOG.md" > "$notes"
[ -s "$notes" ] || printf 'Release %s\n' "$TAG" > "$notes"

if [ -z "${release:-}" ]; then
  gh release create "$TAG" --draft --title "$TAG" --notes-file "$notes" --target "$SHA"
fi
check_tag
require_draft
(
  cd "$OUT"
  sha256sum "$(basename "${assets[0]}")" "$(basename "${assets[1]}")" > SHA256SUMS
  sha256sum --check SHA256SUMS
)
for asset in "${assets[@]}" "$OUT/SHA256SUMS"; do
  require_draft
  name="$(basename "$asset")"
  expected="sha256:$(sha256sum "$asset" | cut -d' ' -f1)"
  existing="$(jq -cer --arg name "$name" 'if (.assets | type) != "array" then error("missing release assets") else [.assets[] | select(.name == $name)] | if length > 1 then error("duplicate release asset") elif length == 0 then "" else (.[0].digest // "unavailable") end end' <<< "$release")"
  if [ -n "$existing" ]; then
    [ "$existing" = "$expected" ] || { echo "Existing asset $name has a different or unavailable digest; rerun only the failed publish job using the original workflow artifacts within seven days" >&2; exit 1; }
    echo "Asset $name already matches; skipping."
  else
    gh release upload "$TAG" "$asset"
  fi
done
require_draft
gh release edit "$TAG" --draft=false
echo "Released $TAG"
