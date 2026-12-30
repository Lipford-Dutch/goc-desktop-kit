#!/usr/bin/env bash
# Prints the version of the server in an installed copy of the example.
# Usage: server-version.sh <folder that holds resources/>
set -euo pipefail
server="$1/resources/bin/goc-example-server"
[ -e "$server" ] || server="$server.exe"
"$server" version
