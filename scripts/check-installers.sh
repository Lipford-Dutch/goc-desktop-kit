#!/usr/bin/env bash
# Opens each installer the way a person's computer would, checks it, and
# writes what is in it to <out>/<kind>.txt for comparing with another release.
# Usage: check-installers.sh <folder of installers> <out>
# VERSION: what they must be (empty: not checked). SIGNED: true if they must
# have a valid signature.
set -euo pipefail
shopt -s nullglob
dist="$1" out="$2"
work="$(mktemp -d)"
mkdir -p "$out"

fail() {
  echo "::error::$1" >&2
  exit 1
}
# One line per file: mode, size, SHA-256 and path; or where a link points.
list_files() {
  python3 "$(dirname "$0")/list_files.py" "$1"
}
check_version() {
  [ -z "$VERSION" ] || [ "$1" = "$VERSION" ] || fail "$2 is version $1, not $VERSION"
}

for deb in "$dist"/*.deb; do
  root="$work/deb"
  dpkg-deb -x "$deb" "$root"
  check_version "$(dpkg-deb -f "$deb" Version)" "$(basename "$deb")"
  { dpkg-deb -f "$deb" | grep -v '^Installed-Size'; echo; list_files "$root"; } > "$out/deb.txt"
done

for image in "$dist"/*.AppImage; do
  cp "$image" "$work/image"
  chmod +x "$work/image"
  (cd "$work" && ./image --appimage-extract > /dev/null)
  list_files "$work/squashfs-root" > "$out/appimage.txt"
done

for dmg in "$dist"/*.dmg; do
  mount="$work/mount"
  mkdir "$mount"
  hdiutil attach -nobrowse -readonly -mountpoint "$mount" "$dmg" > /dev/null
  trap 'hdiutil detach "$mount" -force > /dev/null || true' EXIT
  apps=("$mount"/*.app)
  [ "${#apps[@]}" -eq 1 ] || fail "$(basename "$dmg") does not hold one app"
  app="${apps[0]}"
  [ "$(readlink "$mount/Applications")" = /Applications ] || fail "no Applications link"
  check_version "$(plutil -extract CFBundleShortVersionString raw -o - "$app/Contents/Info.plist")" "$(basename "$app")"
  codesign --verify --deep --strict "$app"
  if [ "$SIGNED" = true ]; then
    xcrun stapler validate "$app"
    xcrun stapler validate "$dmg"
    spctl -a -vv -t exec "$app"
    spctl -a -vv -t open --context context:primary-signature "$dmg"
  fi
  # A library outside the app and macOS is one other people do not have.
  outside=""
  while IFS= read -r -d '' file; do
    [[ "$(file -b "$file")" == *Mach-O* ]] || continue
    links="$(otool -L "$file" | tail -n +2 | awk '{print $1}' | grep -vE '^(@|/usr/lib/|/System/Library/)' || true)"
    [ -z "$links" ] || outside+="${file#"$mount/"} needs $links"$'\n'
  done < <(find "$app" -type f -print0)
  {
    plutil -convert xml1 -o - "$app/Contents/Info.plist"
    echo
    # Everything about each signature but its hashes and time.
    while IFS= read -r -d '' file; do
      [[ "$(file -b "$file")" == *Mach-O* ]] || continue
      echo "signature ${file#"$mount/"}"
      codesign -d --verbose=2 --entitlements - --xml "$file" 2>&1 |
        grep -aE '^(Identifier|Authority|TeamIdentifier|Signature)=|flags=|<key>' |
        sed -E 's/^CodeDirectory.*(flags=[^ ]*).*/\1/' || true
    done < <(find "$app" -type f -print0 | sort -z)
    echo
    list_files "$mount"
  } > "$out/dmg.txt"
  hdiutil detach "$mount" -force > /dev/null
  trap - EXIT
  [ -z "$outside" ] || fail "links outside the app: $outside"
done

for exe in "$dist"/*-setup.exe; do
  target="$work/installed"
  export EXE TARGET SIGNED VERSION
  EXE="$(cygpath -w "$exe")" TARGET="$(cygpath -w "$target")"
  pwsh -NoProfile -File "$(dirname "$0")/check-windows.ps1" > "$out/windows.txt"
  list_files "$target" >> "$out/windows.txt"
done

described=("$out"/*.txt)
[ "${#described[@]}" -gt 0 ] || fail "no installer in $dist"
wc -l "${described[@]}"
