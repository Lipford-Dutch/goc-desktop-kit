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
grep -q '^stopping$' "$data/example.log" || fail "the server was not asked to stop"
grep -q '"Nobody"' "$config/server-profiles.json" || fail "the added server was not saved"
test -s "$data/local-port" || fail "the port was not kept"
test ! -e "$config/local-server.json" || fail "the record of the running server was left behind"

# A list an older version saved, whose server in use is refused now, with a
# field this version does not know.
cat > "$config/server-profiles.json" <<'JSON'
{"version": 1, "active_profile_id": "remote-old", "tray_notice_shown": true,
 "remote_profiles": [{"id": "remote-old", "name": "Old office", "url": "https://127.1"}]}
JSON
"$app" --smoke-refused || fail "the run with a refused server failed"
for kept in tray_notice_shown rejected_profiles 'https://127.1'; do
  grep -q "$kept" "$config/server-profiles.json" || fail "$kept was lost from the saved servers"
done
echo "smoke.sh: passed"
