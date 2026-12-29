#!/usr/bin/env bash
# Runs a built example app against itself, twice, and checks what it leaves
# behind. Usage: smoke.sh <path to goc-example-desktop>
set -euo pipefail
app="$1"
id=com.lipforddutch.goc-example

case "$(uname -s)" in
  Darwin) config="$HOME/Library/Application Support/$id" data="$config" ;;
  Linux) config="${XDG_CONFIG_HOME:-$HOME/.config}/$id" data="${XDG_DATA_HOME:-$HOME/.local/share}/$id" ;;
  *) config="$(cygpath -u "$APPDATA")/$id" data="$config" ;;
esac
if [ -e "$config" ] || [ -e "$data" ]; then
  echo "smoke.sh: $config or $data is already there; not touching it" >&2
  exit 1
fi
trap 'rm -rf "$config" "$data"' EXIT

running() {
  case "$(uname -s)" in
    MINGW* | MSYS*) [[ "$(tasklist //FI "IMAGENAME eq goc-example-server.exe")" == *goc-example-server* ]] ;;
    *) pgrep -f 'resources/bin/goc-example-server' >/dev/null ;;
  esac
}
fail() {
  echo "smoke.sh: $1" >&2
  cat "$data/example.log" >&2 || true
  exit 1
}

"$app" --smoke || fail "the first run failed"
! running || fail "the server is still running after the app quit"
# Once when it moved to another server, once when it quit, never by a kill.
[ "$(grep -c '^stopping$' "$data/example.log")" -eq 2 ] || fail "the server was not asked to stop each time"
! grep -q 'killed' "$data/example.log" || fail "the server had to be killed"
grep -q '"Nobody"' "$config/server-profiles.json" || fail "the added server was not saved"
test -s "$data/local-port" || fail "the port was not kept"
test ! -e "$config/local-server.json" || fail "the record of the running server was left behind"

# On macOS Tauri will not say where the files of an app opened through a
# symlink are, so from here on it runs that way.
if [ "$(uname -s)" = Darwin ]; then
  links="$(mktemp -d)"
  trap 'rm -rf "$config" "$data" "$links"' EXIT
  contents="$links/Real.app/Contents"
  mkdir -p "$contents/MacOS" "$contents/Resources"
  cp "$app" "$contents/MacOS/"
  cp -R "$(dirname "$app")/resources" "$contents/Resources/"
  ln -s Real.app "$links/Linked.app"
  app="$links/Linked.app/Contents/MacOS/$(basename "$app")"
fi

# A list an older version saved, whose server in use is refused now, with a
# field this version does not know.
cat > "$config/server-profiles.json" <<'JSON'
{"version": 1, "active_profile_id": "remote-old", "tray_notice_shown": true,
 "remote_profiles": [{"id": "remote-old", "name": "Old office", "url": "https://127.1"}]}
JSON
"$app" --smoke-refused || fail "the run with a refused server failed"
! running || fail "the server is still running after the second run"
[ "$(grep -c '^stopping$' "$data/example.log")" -eq 3 ] || fail "closing its input did not stop the server"
for kept in tray_notice_shown rejected_profiles 'https://127.1'; do
  grep -q "$kept" "$config/server-profiles.json" || fail "$kept was lost from the saved servers"
done
echo "smoke.sh: passed"
