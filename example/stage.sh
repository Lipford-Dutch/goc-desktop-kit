#!/usr/bin/env bash
# Builds the example's server into the app's resources.
set -euo pipefail
cd "$(dirname "$0")"
mkdir -p src-tauri/resources/bin
flags=()
case "$(uname -s)" in
  MINGW* | MSYS*)
    out=src-tauri/resources/bin/goc-example-server.exe
    # Otherwise it needs the Visual C++ runtime, which not every computer has.
    flags=(-C target-feature=+crt-static)
    ;;
  *) out=src-tauri/resources/bin/goc-example-server ;;
esac
rustc --edition 2021 -O ${flags[@]+"${flags[@]}"} -o "$out" server.rs
