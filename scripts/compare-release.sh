#!/usr/bin/env bash
# Describes a published release's installers the way check-installers.sh does,
# and shows what differs from the new ones. It reports; a person decides
# whether a difference is meant. Usage: compare-release.sh <described folder>
set -euo pipefail
new="$1"
here="$(cd "$(dirname "$0")" && pwd)"
[[ "$COMPARE_WITH" =~ ^v[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.-]+)?$ ]] || {
  echo "::error::compare_with looks like v1.2.3" >&2
  exit 1
}
case "$PLATFORM" in
  macos) names=(macOS-arm64-signed.dmg) ;;
  windows) names=(Windows-x64-setup.exe) ;;
  linux) names=(Linux-amd64.deb Linux-x86_64.AppImage) ;;
esac
old="$(mktemp -d)"
for name in "${names[@]}"; do
  gh release download "$COMPARE_WITH" --repo "$GITHUB_REPOSITORY" --dir "$old" \
    --pattern "$PREFIX-$COMPARE_WITH-$name"
done
VERSION="" SIGNED=true bash "$here/check-installers.sh" "$old" "$new/$COMPARE_WITH"
for described in "$new"/*.txt; do
  name="$(basename "$described")"
  {
    echo "### $name: $COMPARE_WITH (-) and this build (+)"
    echo '```diff'
    diff -U0 "$new/$COMPARE_WITH/$name" "$described" | tail -n +3 | grep -v '^@@' || true
    echo '```'
  } | tee "$new/compared-$name.md" >> "$GITHUB_STEP_SUMMARY"
  cat "$new/compared-$name.md"
done
