#!/usr/bin/env bash
# Puts the app of a finished disk image on this Mac, opens it as a person does,
# and waits until its server answers.
# Usage: start-macos.sh <file.dmg>
set -euo pipefail
mount="$(mktemp -d)" home="$(mktemp -d)"
hdiutil attach -nobrowse -readonly -mountpoint "$mount" "$1" > /dev/null
apps=("$mount"/*.app)
app="$home/$(basename "${apps[0]}")"
ditto "${apps[0]}" "$app"
hdiutil detach "$mount" -force > /dev/null

# Not its program by itself: only `open` asks macOS if the system is new enough.
open -n "$app"
# The app, and every program that it started.
family() {
  local child
  echo "$1"
  for child in $(pgrep -P "$1"); do family "$child"; done
}
for ((i = 0; i < 120; i++)); do
  sleep 1
  pid="$(pgrep -f "$home/.*/Contents/MacOS/" | head -1)" || continue
  [ -n "$pid" ] || continue
  for port in $(lsof -nP -a -p "$(family "$pid" | paste -sd, -)" -iTCP -sTCP:LISTEN -Fn | sed -n 's/^n.*://p' | sort -u); do
    status="$(curl -s -o /dev/null --max-time 30 -w '%{http_code}' "http://127.0.0.1:$port/")" || true
    echo "port $port: $status"
    [[ "$status" == [23]* ]] || continue
    sleep 5 # Long enough for the app to end again.
    kill "$pid" || break 2
    echo "$(basename "$1") runs on macOS $(sw_vers -productVersion), and its server answers"
    exit 0
  done
done
echo "::error::$(basename "$1") does not run on macOS $(sw_vers -productVersion)"
exit 1
