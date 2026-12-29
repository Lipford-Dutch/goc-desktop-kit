#!/usr/bin/env bash
# Fails if an action or reusable workflow is not pinned to a full commit.
# Usage: check-pins.sh <.github folder>
set -euo pipefail
bad="$(grep -rnE '^[[:space:]]*(- )?uses:' "$1" | grep -vE 'uses: (\./|[^@ ]+@[0-9a-f]{40} # v)' || true)"
if [ -n "$bad" ]; then
  echo "Not pinned to a 40-character commit with its version in a comment:" >&2
  echo "$bad" >&2
  exit 1
fi
