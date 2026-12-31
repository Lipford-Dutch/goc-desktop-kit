#!/usr/bin/env bash
# Installs a finished package in a plain Ubuntu, starts it as a person does, and
# waits until its window's page and its server are there.
# Usage: start-linux.sh <file.deb or file.AppImage> <Ubuntu, like 24.04>
#
# The container has nothing the package does not ask for, which a runner has.
# The screen is outside it for that reason.
set -euo pipefail
if [ "${3:-}" != inside ]; then
  file="$(realpath "$1")" here="$(realpath "$(dirname "$0")")"
  exec docker run --rm --init --ipc host -e DISPLAY -v /tmp/.X11-unix:/tmp/.X11-unix \
    -v "$file:/package/$(basename "$file"):ro" -v "$here:/kit:ro" \
    "ubuntu:$2" bash /kit/start-linux.sh "/package/$(basename "$file")" "$2" inside
fi

export DEBIAN_FRONTEND=noninteractive
install() {
  apt-get install -y -o Acquire::Retries=3 "$@" > /tmp/apt.log 2>&1 || { cat /tmp/apt.log; exit 1; }
}
apt-get update -o Acquire::Retries=3 > /dev/null
case "$1" in
  *.deb)
    install "$1"
    program="$(dpkg -L "$(dpkg-deb -f "$1" Package)" | grep '^/usr/bin/.')"
    ;;
  *)
    # What an AppImage leaves to the computer, and a font to write with.
    mapfile -t libraries < /kit/desktop-libraries.txt
    install "${libraries[@]}" fonts-dejavu-core
    program=/usr/local/bin/app
    command install -m 755 "$1" "$program"
    # It would mount itself, which a container may not.
    export APPIMAGE_EXTRACT_AND_RUN=1
    ;;
esac
useradd --create-home person
runuser -u person -- "$program" > /tmp/app.log 2>&1 &
app=$!

# The answer's status of every port something in here listens on. Nothing but the
# app does.
answers() {
  local port status
  while read -r _ port _ status _; do
    [ "$status" = 0A ] || continue
    port=$((16#${port##*:}))
    { exec 3<> "/dev/tcp/127.0.0.1/$port"; } 2> /dev/null || continue
    printf 'GET / HTTP/1.1\r\nHost: 127.0.0.1:%s\r\nConnection: close\r\n\r\n' "$port" >&3 || true
    read -r -t 30 _ status _ <&3 || status=none
    exec 3>&-
    echo "port $port: $status"
  done < /proc/net/tcp
}
has_page() {
  grep -qsx 'WebKitWebProces' /proc/[0-9]*/comm
}
for ((i = 0; i < 120; i++)); do
  sleep 1
  kill -0 "$app" 2> /dev/null || break
  said="$(answers)"
  if has_page && grep -q ': [23]..$' <<< "$said"; then
    sleep 5 # Long enough for one of them to end again.
    if kill -0 "$app" 2> /dev/null && has_page; then
      echo "$(basename "$1") runs on Ubuntu $2, and its server answers ($said)"
      exit 0
    fi
    break
  fi
done
cat /tmp/app.log
echo "::error::$(basename "$1") does not run on Ubuntu $2"
exit 1
