#!/usr/bin/env bash
# Puts the app of a finished disk image on this Mac, opens it as a person does,
# and waits until its server has a page. It does not look at the window.
# Then it is killed while it opens, see kill_opening.py: SERVER_ENDS is what the
# app promises. Usage: start-macos.sh <file.dmg>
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
ask() {
  python3 "$(dirname "$0")/ask_page.py" ${ports[@]+"${ports[@]}"}
}
logs() {
  find "$HOME/Library/Logs" "$HOME/Library/Application Support" -name '*.log' -size +0 -newer "$mount" 2> /dev/null |
    while read -r log; do echo "== $log"; tail -n 200 "$log"; done || true
}
said="It has no page after two minutes."
for ((i = 0; i < 120; i++)); do
  sleep 1
  pid="$(pgrep -f "$home/.*/Contents/MacOS/" | head -1)" || continue
  [ -n "$pid" ] || continue
  ports=()
  while read -r port; do ports+=("$port"); done < <(lsof -nP -a -p "$(family "$pid" | paste -sd, -)" -iTCP -sTCP:LISTEN -Fn | sed -n 's/^n.*://p' | sort -u)
  code=0
  answer="$(ask)" || code=$?
  [ "$code" -ne 1 ] || { said="$answer" && break; }
  if [ "$code" -eq 0 ]; then
    sleep 5 # Long enough for the app or its server to end again.
    again="$(ask)" || code=$?
    [ "$code" -eq 0 ] || { said="It had a page, but not 5 seconds later. $again" && break; }
    kill "$pid" || { said="It ended." && break; }
    echo "$(basename "$1") on macOS $(sw_vers -productVersion): it runs. $answer"
    program="$app/Contents/MacOS/$(plutil -extract CFBundleExecutable raw -o - "$app/Contents/Info.plist")"
    python3 "$(dirname "$0")/kill_opening.py" "$program" "$app/Contents/Resources" "$SERVER_ENDS" || { logs; exit 1; }
    exit 0
  fi
done
logs
echo "::error::$(basename "$1") on macOS $(sw_vers -productVersion): it does not run. $said"
exit 1
