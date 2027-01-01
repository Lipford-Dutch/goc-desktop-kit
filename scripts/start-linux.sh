#!/usr/bin/env bash
# Installs a finished package in a plain Ubuntu, starts it as a person does, and
# waits until its window and its server have a page.
# Usage: start-linux.sh <file.deb or file.AppImage> <Ubuntu, like 24.04> [bare | killed]
# With `bare` a .deb gets only what it depends on, not what Ubuntu recommends.
# With `killed` a .deb is also killed while it opens, see kill_opening.py: PRODUCT
# is its name, SERVER_ENDS what it promises.
#
# The container has nothing the package does not ask for, which a runner has. So
# the screen and what asks for the page are outside it.
set -euo pipefail
export DEBIAN_FRONTEND=noninteractive

if [ "$1" = inside ]; then
  package="$2" options=()
  [ "$3" != bare ] || options=(--no-install-recommends)
  install() {
    apt-get install -y -o Acquire::Retries=3 ${options[@]+"${options[@]}"} "$@" > /tmp/apt.log 2>&1 || {
      cat /tmp/apt.log
      exit 1
    }
  }
  # Ubuntu's own server can take ten minutes for one app, so the one GitHub's
  # runners use comes first. Ubuntu signs the packages, wherever they come from.
  printf 'http://%s.ubuntu.com/ubuntu/\tpriority:%s\n' azure.archive 1 archive 2 > /etc/apt/mirrors.txt
  sed -i -E 's|^URIs: .*|URIs: mirror+file:/etc/apt/mirrors.txt|' /etc/apt/sources.list.d/ubuntu.sources
  apt-get update -o Acquire::Retries=3 > /dev/null
  case "$package" in
    *.deb)
      install "$package"
      program="$(dpkg -L "$(dpkg-deb -f "$package" Package)" | grep '^/usr/bin/.')"
      ;;
    *)
      # What an AppImage leaves to the computer, including a font and time zones.
      mapfile -t libraries < /kit/desktop-libraries.txt
      install "${libraries[@]}" fonts-dejavu-core tzdata
      program=/usr/local/bin/app
      command install -m 755 "$package" "$program"
      # It would mount itself, which a container may not.
      export APPIMAGE_EXTRACT_AND_RUN=1
      ;;
  esac
  useradd --create-home person
  echo "$program" > /tmp/program
  touch /tmp/started
  runuser -u person -- "$program" > /tmp/app.log 2>&1 || true
  touch /tmp/ended
  sleep infinity
fi

file="$(realpath "$1")" here="$(realpath "$(dirname "$0")")" mode="${3:-usual}"
what="$(basename "$1") on Ubuntu $2"
[ "$mode" != bare ] || what="$what, without what Ubuntu only recommends"
box="$(docker run -d --init --ipc host -e DISPLAY -v /tmp/.X11-unix:/tmp/.X11-unix \
  -v "$file:/package/$(basename "$file"):ro" -v "$here:/kit:ro" \
  "ubuntu:$2" bash /kit/start-linux.sh inside "/package/$(basename "$file")" "$mode")"
trap 'docker rm -f "$box" > /dev/null' EXIT

inside() {
  docker exec "$box" "$@"
}
until inside test -e /tmp/started 2> /dev/null; do
  [ "$(docker inspect -f '{{.State.Running}}' "$box")" = true ] || {
    docker logs "$box"
    echo "::error::cannot install $what"
    exit 1
  }
  sleep 1
done

# The app has not ended, and its window has a page of any kind.
has_window() {
  inside bash -c '[ ! -e /tmp/ended ] && grep -qsx WebKitWebProces /proc/[0-9]*/comm'
}
# What listens in there. Nothing but the app does.
ports() {
  local port state
  while read -r _ port _ state _; do
    [ "$state" != 0A ] || echo "$((16#${port##*:}))"
  done < <(inside cat /proc/net/tcp)
}
# This computer's Python, on the container's network.
ask() {
  local pid list
  pid="$(docker inspect -f '{{.State.Pid}}' "$box")"
  mapfile -t list < <(ports)
  sudo nsenter -t "$pid" -n python3 "$here/ask_page.py" ${list[@]+"${list[@]}"}
}
logs() {
  # shellcheck disable=SC2016 # The container's shell fills these in.
  inside bash -c 'cat /tmp/app.log
    find /home/person -name "*.log" -size +0 | while read -r log; do echo "== $log"; tail -n 200 "$log"; done'
}
killed() {
  [ "$mode" = killed ] || return 0
  inside bash -c 'runuser -u person -- kill -9 -1; apt-get install -y python3 > /dev/null 2>&1' || true
  inside runuser -u person -- python3 /kit/kill_opening.py \
    "$(inside cat /tmp/program)" "/usr/lib/$PRODUCT" "$SERVER_ENDS"
}
said="It has no page after two minutes."
for ((i = 0; i < 120; i++)); do
  sleep 1
  ! inside test -e /tmp/ended || { said="It ended." && break; }
  code=0
  answer="$(ask)" || code=$?
  [ "$code" -ne 1 ] || { said="$answer" && break; }
  if [ "$code" -eq 0 ] && has_window; then
    sleep 5 # Long enough for the app, its window or its server to end again.
    again="$(ask)" || code=$?
    [ "$code" -eq 0 ] || { said="It had a page, but not 5 seconds later. $again" && break; }
    if has_window; then
      echo "$what: it runs. $answer"
      killed || { logs; exit 1; }
      exit 0
    fi
    said="Its window went away."
    break
  fi
done
logs
echo "::error::$what: it does not run. $said"
exit 1
