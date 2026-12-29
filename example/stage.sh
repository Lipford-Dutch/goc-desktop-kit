#!/usr/bin/env bash
# Builds the example's server into the app's resources.
set -euo pipefail
cd "$(dirname "$0")"
mkdir -p src-tauri/resources/bin
case "$(uname -s)" in
  MINGW* | MSYS*) out=src-tauri/resources/bin/goc-example-server.exe ;;
  *) out=src-tauri/resources/bin/goc-example-server ;;
esac
rustc --edition 2021 -O -o "$out" server.rs
