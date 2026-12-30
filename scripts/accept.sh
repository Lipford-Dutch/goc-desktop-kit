#!/usr/bin/env bash
# Everything that can be checked on one Linux or macOS machine. CI also runs
# the example app on macOS, Windows and Linux.
set -euo pipefail
cd "$(dirname "$0")/.."
bash scripts/check-pins.sh .github
shellcheck scripts/*.sh example/*.sh
python3 -m unittest discover tests
cargo fmt --check
cargo fmt --check --manifest-path example/src-tauri/Cargo.toml
cargo clippy --all-targets --locked -- -D warnings
cargo test --locked
