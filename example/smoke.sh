#!/usr/bin/env bash
# Runs a built example app against itself and checks what it leaves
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
said="$(mktemp)"
trap 'rm -rf "$config" "$data" "$said"' EXIT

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

# Runs the app. Its exit code is not enough: it is lost if the app quits while
# its server runs. So what it says counts too, and `verdict` reads that.
# Not through a pipe, which would wait for the app it opens again.
start() {
  local code=0 pid turns=0
  "$app" "$1" > "$said" 2>&1 &
  pid=$!
  # One that never ends would keep CI waiting and say nothing.
  while kill -0 "$pid" 2>/dev/null; do
    turns=$((turns + 1))
    if [ "$turns" -gt "${GOC_EXAMPLE_LIMIT:-7000}" ]; then
      kill -9 "$pid" || true
      cat "$said"
      fail "$2: it did not end"
    fi
    sleep 0.1
  done
  wait "$pid" || code=$?
  cat "$said"
  [ "$code" -eq 0 ] || fail "$2: exit code $code"
}
# Nothing it said is a failure, and the last thing is that it passed.
verdict() {
  ! grep -aq 'smoke: FAILED' "$said" || fail "$2: a check failed"
  [ "$(checks | tail -n 1)" = "$1" ] || fail "$2: it did not say that it passed"
}
checks() {
  grep -a '^smoke: ' "$said" | tr -d '\r' || true
}
run() {
  start "$1" "$2"
  verdict "smoke: passed" "$2"
}

# Asked for its version, as the release workflow does, it says that at once and
# nothing more. It starts and opens nothing, which would leave something here.
version="$(sed -n 's/^  "version": "\(.*\)",$/\1/p' "$(dirname "$0")/src-tauri/tauri.conf.json")"
GOC_EXAMPLE_LIMIT=300 start --version "asked for its version"
[ "$(tr -d '\r' < "$said")" = "$version" ] || fail "asked for its version: it is not $version"
if running || [ -e "$config" ] || [ -e "$data" ]; then fail "asked for its version, the app started"; fi

run --smoke "the first run failed"
! running || fail "the server is still running after the app quit"
# Once when it moved to another server, once when it quit, never by a kill.
[ "$(grep -c '^stopping$' "$data/example.log")" -eq 2 ] || fail "the server was not asked to stop each time"
! grep -q 'killed' "$data/example.log" || fail "the server had to be killed"
grep -q '"Nobody"' "$config/server-profiles.json" || fail "the added server was not saved"
test -s "$data/local-port" || fail "the port was not kept"
test ! -e "$config/local-server.json" || fail "the record of the running server was left behind"

# Opened again while it is quitting, it comes back once it is done. The one that
# comes back writes to the same file, maybe before the first is read, so both
# are judged when both are done.
start --smoke-relaunch "the run that is opened again failed"
for _ in $(seq 60); do
  [ ! -e "$data/relaunched" ] || break
  sleep 1
done
cat "$said"
[ -e "$data/relaunched" ] || fail "opened again while quitting, the app did not come back"
for _ in $(seq 20); do
  running || break
  sleep 1
done
! running || fail "the server is still running after the app came back and quit"
[ "$(grep -c '^stopping$' "$data/example.log")" -eq 4 ] || fail "the server was not asked to stop when the app was opened again"
verdict "smoke: passed again" "the app that came back failed"
grep -qx 'smoke: passed' <<< "$(checks)" || fail "the run that is opened again failed: it did not say that it passed"
# Let the last of it go before the next run.
sleep 2

# The step before the server fails, works, and is under way when the app quits.
echo "The example's data is from a newer version. Install that one, then press Retry." > "$data/prepare-badly"
run --smoke-prepare "the run with a step that fails failed"
! running || fail "the step before the server outlived the app"
rm "$data/prepare-slowly"

# Quitting does not wait for a person to close a message box.
quits() {
  run "$1" "the run that quits with $2 failed"
  [ -e "$data/quit-asked" ] || fail "the app did not quit with $2"
  took=$(($(date +%s) - $(date -r "$data/quit-asked" +%s)))
  echo "smoke.sh: quitting with $2 took $took seconds"
  [ "$took" -le "$3" ] || fail "quitting with $2 took $took seconds"
  ! running || fail "the server is still running after quitting with $2"
  rm "$data/quit-asked"
}
quits --smoke-box "a message box open" 10

# Nor for downloads, also if the folder takes 30 seconds to answer for each. On
# macOS what has arrived is left. The other web views remove it, or do not.
downloading() {
  quits "$1" "$2 under way" 4
  find "$HOME/Downloads" -name 'goc?example?long*' -exec basename {} \; 2>/dev/null | sed 's/^/smoke.sh: it leaves /' || true
  parts="$(find "$HOME/Downloads" -name 'goc example long*.csv' 2>/dev/null | wc -l || true)"
  [ "$(uname -s)" != Darwin ] || [ "$parts" -eq "$3" ] || fail "$parts parts are left, not $3"
  rm -f "$HOME/Downloads/goc example long"* "$HOME/Downloads/goc_example_long"* "$HOME/Downloads/goc example cut off"*
}
downloading --smoke-download "a download" 1
downloading --smoke-downloads "three downloads" 3
stopped=7
# Only there does the shell draw what a page asks. It also visits another server.
if [ "$(uname -s)" = Darwin ]; then
  quits --smoke-question "a page's question open" 10
  stopped=9
fi

# On macOS Tauri will not say where the files of an app opened through a
# symlink are, so from here on it runs that way.
if [ "$(uname -s)" = Darwin ]; then
  links="$(mktemp -d)"
  trap 'rm -rf "$config" "$data" "$said" "$links"' EXIT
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
run --smoke-refused "the run with a refused server failed"
! running || fail "the server is still running after the second run"
[ "$(grep -c '^stopping$' "$data/example.log")" -eq $((stopped + 1)) ] || fail "closing its input did not stop the server"
for kept in tray_notice_shown rejected_profiles 'https://127.1'; do
  grep -q "$kept" "$config/server-profiles.json" || fail "$kept was lost from the saved servers"
done
echo "smoke.sh: passed"
