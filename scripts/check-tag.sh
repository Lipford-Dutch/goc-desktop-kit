#!/usr/bin/env bash
# Fails if the tag being released no longer names the commit that was built, so
# that nothing is signed for it. publish.py looks again at the end.
# Usage: check-tag.sh, with TAG (empty in a dry run), SHA, GITHUB_REPOSITORY and
# GH_TOKEN set.
set -euo pipefail
[ -n "$TAG" ] || { echo "No tag: a dry run"; exit 0; }
now="$(gh api "repos/$GITHUB_REPOSITORY/commits/refs/tags/$TAG" --jq .sha)" || {
  echo "::error::There is no tag $TAG any more." >&2
  exit 1
}
[ "$now" = "$SHA" ] || {
  echo "::error::The tag $TAG was moved while this ran: it named $SHA and now names $now." >&2
  exit 1
}
echo "$TAG still names $SHA"
