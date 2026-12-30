#!/usr/bin/env bash
# Signs, notarizes and staples a built .app and puts it in a disk image.
# Usage: sign-macos.sh <app.tar> <output folder>
#
# The app is only ever read and signed here, never run. With SIGNED=false (a
# dry run without secrets) it gets an ad-hoc signature and "unsigned" in its
# name. ENTITLEMENTS is what entitlements.py read from the app's file, or empty.
set -euo pipefail
tarball="$1" out="$2"
work="$(mktemp -d "$RUNNER_TEMP/sign.XXXXXX")"
keychain="$work/signing.keychain-db"
# The bash of macOS ends with 0 when a variable is not set and there is a trap,
# so only a script that got to its last line has passed.
finished=""
cleanup() {
  local status=$?
  security delete-keychain "$keychain" 2>/dev/null || true
  rm -rf "$work"
  [ -n "$finished" ] || [ "$status" -ne 0 ] || status=1
  exit "$status"
}
trap cleanup EXIT

mkdir -p "$work/app" "$work/image" "$out"
# bsdtar refuses paths that leave the folder.
/usr/bin/tar -xf "$tarball" -C "$work/app"
app="$work/app/$PRODUCT.app"
test -d "$app"

if [ "$SIGNED" = true ]; then
  kind=signed
  password="$(openssl rand -hex 24)"
  (umask 077 && printf '%s' "$APPLE_CERT_P12" | base64 --decode > "$work/cert.p12")
  security create-keychain -p "$password" "$keychain"
  security set-keychain-settings -lut 21600 "$keychain"
  security unlock-keychain -p "$password" "$keychain"
  security import "$work/cert.p12" -P "$APPLE_CERT_PASSWORD" -T /usr/bin/codesign -t cert -f pkcs12 -k "$keychain"
  rm -f "$work/cert.p12"
  security list-keychains -d user -s "$keychain"
  security set-key-partition-list -S apple-tool:,apple:,codesign: -s -k "$password" "$keychain" > /dev/null
  sign() { codesign --force --options runtime --timestamp --sign "$APPLE_SIGN_IDENTITY" "$@"; }
else
  kind=unsigned
  sign() { codesign --force --options runtime --sign - "$@"; }
fi

# Submits a file to Apple and fails, with Apple's log, unless it is accepted.
notarize() {
  [ "$SIGNED" = true ] || return 0
  local target="$1" result="$work/notary.json" id status
  local account=(--apple-id "$APPLE_ID" --team-id "$APPLE_TEAM_ID" --password "$APPLE_NOTARY_PASSWORD")
  xcrun notarytool submit "$target" "${account[@]}" --wait --output-format json > "$result" || true
  id="$(plutil -extract id raw -o - "$result" 2>/dev/null || true)"
  status="$(plutil -extract status raw -o - "$result" 2>/dev/null || true)"
  if [ "$status" != Accepted ]; then
    echo "::error::Apple did not notarize $(basename "$target") (status: ${status:-none}, id: ${id:-none})" >&2
    [ -z "$id" ] || xcrun notarytool log "$id" "${account[@]}" >&2 || true
    return 1
  fi
  echo "Notarized $(basename "$target") ($id)"
}
staple() {
  [ "$SIGNED" = true ] || return 0
  xcrun stapler staple "$1"
  xcrun stapler validate "$1"
}

# Programs get the app's entitlements; Apple refuses them on a library.
entitled=()
if [ -n "$ENTITLEMENTS" ]; then
  python3 "$(dirname "$0")/entitlements.py" write "$work/entitlements.plist"
  entitled=(--entitlements "$work/entitlements.plist")
fi

# Every program and library inside, deepest first, then the app around them.
main="$app/Contents/MacOS/$(plutil -extract CFBundleExecutable raw -o - "$app/Contents/Info.plist")"
while IFS= read -r -d '' file; do
  [ "$file" != "$main" ] || continue
  kind_of="$(file -b "$file")"
  [[ "$kind_of" == *Mach-O* ]] || continue
  echo "Signing ${file#"$app/"}"
  if [[ "$kind_of" == *executable* ]]; then
    sign ${entitled[@]+"${entitled[@]}"} "$file"
  else
    sign "$file"
  fi
done < <(find "$app" -depth -type f -print0)
sign ${entitled[@]+"${entitled[@]}"} "$app"
codesign --verify --deep --strict --verbose=2 "$app"

ditto -c -k --keepParent "$app" "$work/app.zip"
notarize "$work/app.zip"
staple "$app"

ditto "$app" "$work/image/$PRODUCT.app"
ln -s /Applications "$work/image/Applications"
dmg="$out/$NAME-macOS-arm64-$kind.dmg"
hdiutil create -volname "$PRODUCT" -srcfolder "$work/image" -ov -format UDZO "$dmg"
if [ "$SIGNED" = true ]; then
  codesign --force --timestamp --sign "$APPLE_SIGN_IDENTITY" "$dmg"
fi
notarize "$dmg"
staple "$dmg"
finished=yes
