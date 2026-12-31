#!/usr/bin/env bash
# Opens each installer the way a person's computer would, checks it, and
# writes what is in it to <out>/<kind>.txt for comparing with another release.
# Usage: check-installers.sh <folder of installers> <out> [describe]
# With `describe` it only writes what is in them: a release from before a rule
# may break it. Otherwise these must be set:
# VERSION: what they must be (empty: not checked). SIGNED: true if they must
# have a valid signature. PRODUCT: the app's name. BOOT_CHECK: the app's script
# that starts its server from a folder of installed files. SERVER_VERSION: the
# app's script that prints the version of the server in such a folder. LABEL:
# what that must be. LOCK: the desktop app's Cargo.lock. On Linux, what the .deb
# depends on must be installed: its program is started. ENTITLEMENTS: what its
# Mac programs must have, as entitlements.py read it.
set -euo pipefail
shopt -s nullglob
dist="$1" out="$2" checking=true
if [ "${3:-}" = describe ]; then
  checking=false VERSION="" SIGNED=false
fi
# The bash of macOS ends with 0 when a variable is not set and there is a trap,
# so only a script that got to its last line has passed.
mounted="" finished=""
on_exit() {
  local status=$?
  [ -z "$mounted" ] || hdiutil detach "$mounted" -force > /dev/null || true
  [ -n "$finished" ] || [ "$status" -ne 0 ] || status=1
  exit "$status"
}
trap on_exit EXIT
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
# <version found> <what has it> [what it must be]
check_version() {
  "$checking" || return 0
  local want="${3-$VERSION}"
  [ "$1" = "$want" ] || fail "$2 is version '$1', not $want"
  echo "$2: $1"
  [ -z "${GITHUB_STEP_SUMMARY:-}" ] || echo "- $2: **$1**" >> "$GITHUB_STEP_SUMMARY"
}
# <program> <name of the installer>: what the desktop app itself says it is. An
# app with a shell of its own is not asked: it would open a window.
ask_program() {
  "$checking" || return 0
  if grep -qx 'name = "goc-desktop"' "$LOCK"; then
    local said
    # macOS has no `timeout`. Windows hands on the output only if it is named.
    said="$(python3 -c 'import subprocess, sys
sys.exit(subprocess.run(sys.argv[1:], stdout=sys.stdout, timeout=60).returncode)' "$1" --version | tr -d '\r')" ||
      fail "the program in $2 does not say its version"
    check_version "$said" "the program in $2"
  fi
}

# <installed app> <folder of the app's own files, as Tauri names it to the app>
# <name of the installer>
check_programs() {
  "$checking" || return 0
  check_version "$(bash "$SERVER_VERSION" "$2" | tr -d '\r')" "the server in $3" "$LABEL"
  python3 "$(dirname "$0")/check_links.py" "$1" "$2/resources"
  echo "Starting the server from $2"
  if [ "$(uname -s)" = Darwin ]; then
    # As on a Mac without Homebrew, which a library opened while the server
    # runs could otherwise come from.
    sandbox-exec -p '(version 1)(allow default)(deny file-read* (subpath "/opt/homebrew") (subpath "/usr/local/Cellar") (subpath "/usr/local/opt"))' \
      /bin/bash "$BOOT_CHECK" "$2"
  else
    bash "$BOOT_CHECK" "$2"
  fi
}

for deb in "$dist"/*.deb; do
  root="$work/deb"
  dpkg-deb -x "$deb" "$root"
  name="$(basename "$deb")"
  check_version "$(dpkg-deb -f "$deb" Version)" "$name"
  { dpkg-deb -f "$deb" | grep -v '^Installed-Size'; echo; list_files "$root"; } > "$out/deb.txt"
  if "$checking"; then
    # The kit's app has one program.
    programs=("$root"/usr/bin/*)
    [ "${#programs[@]}" -eq 1 ] || fail "$name does not have one program"
    ask_program "${programs[0]}" "$name"
  fi
  check_programs "$root" "$root/usr/lib/${PRODUCT:-}" "$name"
done

for image in "$dist"/*.AppImage; do
  cp "$image" "$work/image"
  chmod +x "$work/image"
  (cd "$work" && ./image --appimage-extract > /dev/null)
  list_files "$work/squashfs-root" > "$out/appimage.txt"
  name="$(basename "$image")" root="$work/squashfs-root"
  if "$checking"; then
    # An AppImage has no version of its own. Its program is the one in the .deb,
    # which was made by the same build and does.
    program="$root/usr/bin/$(basename "${programs[0]}")"
    python3 "$(dirname "$0")/same_build.py" "${programs[0]}" "$program"
    ask_program "$program" "$name"
  fi
  check_programs "$root" "$root/usr/lib/${PRODUCT:-}" "$name"
done

for dmg in "$dist"/*.dmg; do
  mount="$work/mount"
  mkdir "$mount"
  hdiutil attach -nobrowse -readonly -mountpoint "$mount" "$dmg" > /dev/null
  mounted="$mount"
  apps=("$mount"/*.app)
  [ "${#apps[@]}" -eq 1 ] || fail "$(basename "$dmg") does not hold one app"
  app="${apps[0]}"
  [ "$(readlink "$mount/Applications")" = /Applications ] || fail "no Applications link"
  name="$(basename "$dmg")"
  if "$checking"; then
    for key in CFBundleShortVersionString CFBundleVersion; do
      check_version "$(plutil -extract "$key" raw -o - "$app/Contents/Info.plist")" "$key in $name"
    done
    ask_program "$app/Contents/MacOS/$(plutil -extract CFBundleExecutable raw -o - "$app/Contents/Info.plist")" "$name"
    codesign --verify --deep --strict "$app"
    python3 "$(dirname "$0")/entitlements.py" check "$app"
  fi
  if [ "$SIGNED" = true ]; then
    xcrun stapler validate "$app"
    xcrun stapler validate "$dmg"
    spctl -a -vv -t exec "$app"
    spctl -a -vv -t open --context context:primary-signature "$dmg"
  fi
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
  # From the image itself, which cannot be written to.
  check_programs "$app" "$app/Contents/Resources" "$name"
  hdiutil detach "$mount" -force > /dev/null
  mounted=""
done

for exe in "$dist"/*-setup.exe; do
  target="$work/installed"
  export EXE TARGET SIGNED
  EXE="$(cygpath -w "$exe")" TARGET="$(cygpath -w "$target")"
  pwsh -NoProfile -File "$(dirname "$0")/check-windows.ps1" > "$out/windows.txt"
  list_files "$target" >> "$out/windows.txt"
  name="$(basename "$exe")"
  if "$checking"; then
    check_version "$(sed -n 's/^version installer: //p' "$out/windows.txt" | tr -d '\r')" "$name"
    check_version "$(sed -n 's/^version program: //p' "$out/windows.txt" | tr -d '\r')" "the installed program of $name"
    for program in "$target"/*.exe; do
      [ "$(basename "$program")" = uninstall.exe ] || ask_program "$program" "$name"
    done
  fi
  check_programs "$target" "$target" "$name"
done

described=("$out"/*.txt)
[ "${#described[@]}" -gt 0 ] || fail "no installer in $dist"
wc -l "${described[@]}"
finished=yes
