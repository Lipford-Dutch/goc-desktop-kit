#!/usr/bin/env bash
# Opens each installer the way a person's computer would, checks it, and
# writes what is in it to <out>/<kind>.txt for comparing with another release.
# Usage: check-installers.sh <folder of installers> <out> [describe]
# With `describe` it only writes what is in them: a release from before a rule
# may break it. Otherwise these must be set:
# VERSION: what they must be. SIGNED: true if they must have a valid signature.
# PRODUCT: the app's name. BOOT_CHECK: the app's script that starts its server
# from a folder of installed files. SERVER_VERSION: the app's script that prints
# the version of the server in such a folder. SERVER_IS: what that must be.
# OWN_SHELL: true if the app does not use the kit's crate, so its program cannot
# be asked. OLDEST: the oldest system it must run on, as check_oldest.py takes it.
# ENTITLEMENTS: what its Mac programs must have, as entitlements.py read it.
# MACOS_LIFECYCLE_CHECK: true to require macos-lifecycle-check.sh beside BOOT_CHECK.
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
# What a program says when it is asked its version.
ask() {
  python3 "$(dirname "$0")/ask.py" "$@" | tr -d '\r'
}
# <program> <name of the installer>: what the desktop app itself says it is.
ask_program() {
  "$checking" || return 0
  local said
  if [ "$OWN_SHELL" = true ]; then
    # Its program would open a window.
    echo "the program in $2: not asked, because the app has a shell of its own (own_shell)"
    return 0
  fi
  said="$(ask "$1" --version)" || fail "the program in $2 does not say its version"
  check_version "$said" "the program in $2"
}

# <installed app> <folder of the app's own files, as Tauri names it to the app>
# <name of the installer>
check_programs() {
  "$checking" || return 0
  local said
  said="$(ask bash "$SERVER_VERSION" "$2")" || fail "the server in $3 does not say its version"
  # A tag has a "v", which a server may leave out.
  check_version "${said#v}" "the server in $3" "${SERVER_IS#v}"
  python3 "$(dirname "$0")/check_links.py" "$1" "$2/resources"
  python3 "$(dirname "$0")/check_oldest.py" "$1"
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

# Before what the .deb depends on is there: an AppImage brings that itself, and
# would otherwise not be missed.
for image in "$dist"/*.AppImage; do
  cp "$image" "$work/image"
  chmod +x "$work/image"
  (cd "$work" && ./image --appimage-extract > /dev/null)
  root="$work/squashfs-root" name="$(basename "$image")"
  list_files "$root" > "$out/appimage.txt"
  # The way it starts, which leads its program to its libraries.
  ask_program "$root/AppRun" "$name"
  check_programs "$root" "$root/usr/lib/${PRODUCT:-}" "$name"
done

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
    if [ "$OWN_SHELL" != true ]; then
      echo "Installing what $name depends on, and nothing else"
      sudo apt-get update > /dev/null
      sudo apt-get satisfy -y "$(dpkg-deb -f "$deb" Depends)" > /dev/null
    fi
    ask_program "${programs[0]}" "$name"
    # An AppImage has no version of its own, so its program is the one in here.
    for image in "$dist"/*.AppImage; do
      python3 "$(dirname "$0")/same_build.py" "${programs[0]}" "$work/squashfs-root/usr/bin/$(basename "${programs[0]}")"
    done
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
    # What macOS tells a person whose Mac is older.
    minimum="$(plutil -extract LSMinimumSystemVersion raw -o - "$app/Contents/Info.plist")"
    [ "$minimum" = "$OLDEST" ] || fail "$name says it needs macOS '$minimum', not $OLDEST"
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
  # Even an allow-default sandbox prevents spawning the setuid /bin/ps.
  if "$checking" && [ "${MACOS_LIFECYCLE_CHECK:-false}" = true ] && [ "$(uname -s)" = Darwin ]; then
    lifecycle="$(dirname "$BOOT_CHECK")/macos-lifecycle-check.sh"
    [ -f "$lifecycle" ] || fail "Missing $lifecycle"
    /bin/bash "$lifecycle" "$app/Contents/Resources"
  fi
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
