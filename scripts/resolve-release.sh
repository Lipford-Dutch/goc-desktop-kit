#!/usr/bin/env bash
# Decides which commit a run builds, and whether it publishes. Writes sha, tag,
# label and signed to $GITHUB_OUTPUT.
#
# A tag that was pushed, or named by hand, is what gets built: never the
# branch the run was started on. No tag is a dry run of that branch's commit.
set -euo pipefail

fail() {
  echo "::error::$1" >&2
  exit 1
}

tag=""
if [ "$GITHUB_EVENT_NAME" = push ]; then
  [ "$GITHUB_REF_TYPE" = tag ] || fail "A push may only release a tag."
  tag="$GITHUB_REF_NAME"
elif [ -n "$INPUT_TAG" ]; then
  tag="$INPUT_TAG"
  # The workflow that runs is the one on the ref it was started from.
  [ "$GITHUB_REF" = "refs/heads/$DEFAULT_BRANCH" ] ||
    fail "Start a release by hand from $DEFAULT_BRANCH, not from $GITHUB_REF."
fi

signed=false
if [ "$HAS_APPLE" = true ] && [ "$HAS_AZURE" = true ]; then signed=true; fi

if [ -n "$tag" ]; then
  # Whole-string match: grep would accept one good line among others.
  [[ "$tag" =~ ^v[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.-]+)?$ ]] ||
    fail "A release tag looks like v1.2.3."
  [ "$signed" = true ] || fail "The signing secrets are missing: a release is never unsigned."
  sha="$(gh api "repos/$GITHUB_REPOSITORY/commits/refs/tags/$tag" --jq .sha)" ||
    fail "There is no tag $tag."
  label="$tag"
else
  sha="$GITHUB_SHA"
  label="dev-${sha::7}"
fi
[[ "$sha" =~ ^[0-9a-f]{40}$ ]] || fail "Could not resolve a commit."

echo "Building $label at $sha (signed: $signed, publishes: ${tag:-no})"
{
  echo "sha=$sha"
  echo "tag=$tag"
  echo "label=$label"
  echo "signed=$signed"
} >> "$GITHUB_OUTPUT"
