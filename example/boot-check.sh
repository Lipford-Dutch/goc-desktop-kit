#!/usr/bin/env bash
# Starts the server from an installed copy of the example, stops it in the
# middle of a job, and checks that the next start finishes the job.
# Usage: boot-check.sh <folder that holds resources/>
set -euo pipefail
server="$1/resources/bin/goc-example-server"
[ -e "$server" ] || server="$server.exe"
port=45870 control=45871
data="$(mktemp -d)"
pid=
trap 'kill "$pid" 2>/dev/null || true; rm -rf "$data"' EXIT

get() {
  curl -fsS --retry 20 --retry-delay 1 --retry-connrefused --max-time 30 "http://127.0.0.1:$1"
}
start() {
  "$server" prepare "$data"
  GOC_EXAMPLE_CONTROL="$control secret" "$server" "$port" "$data" &
  pid=$!
}

start
[ "$(get "$port/job/start")" = running ]
get "$control/stop?token=secret" > /dev/null
wait "$pid"
start
[ "$(get "$port/job")" = "done" ]
get "$control/stop?token=secret" > /dev/null
wait "$pid"
echo "boot-check.sh: passed"
