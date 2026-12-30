#!/usr/bin/env python3
"""Attaches an app's desktop installers to its GitHub release: all or none.

A file on a published release is never replaced. If one of the names is taken
by the same file it is skipped, so a failed run can be run again; if it is
taken by a different one nothing is uploaded at all.

Usage: publish.py <folder of installers>, with TAG, SHA, PRODUCT, PREFIX, WAIT,
RELEASE_WORKFLOW, GITHUB_REPOSITORY and GH_TOKEN set.
"""

import hashlib
import json
import os
import subprocess
import sys
import time
from pathlib import Path

WAIT_MINUTES = 90
POLL_SECONDS = 30


class Refused(Exception):
    pass


def gh(*args):
    return subprocess.run(["gh", *args], check=True, capture_output=True, text=True).stdout


def expected_names(prefix, tag):
    return [
        f"{prefix}-{tag}-{kind}"
        for kind in (
            "macOS-arm64-signed.dmg",
            "Windows-x64-setup.exe",
            "Linux-amd64.deb",
            "Linux-x86_64.AppImage",
        )
    ]


def digests(folder, names):
    """The SHA-256 of each file, after checking they are exactly the ones a
    release has."""
    found = sorted(p.name for p in folder.iterdir())
    if found != sorted(names):
        raise Refused(f"expected {sorted(names)}, found {found}")
    return {n: hashlib.sha256((folder / n).read_bytes()).hexdigest() for n in names}


def plan(assets, wanted, published):
    """Which of `wanted` (name to SHA-256) to upload, and which assets to
    delete first. `assets` is what the release has."""
    upload, delete, taken = [], [], []
    have = {a["name"]: a for a in assets}
    for name, digest in wanted.items():
        asset = have.get(name)
        if asset is None:
            upload.append(name)
        elif asset["state"] != "uploaded":
            # An upload that broke off: GitHub never served it to anyone.
            delete.append(asset["id"])
            upload.append(name)
        elif asset.get("digest") == f"sha256:{digest}":
            continue
        elif published:
            taken.append(name)
        else:
            delete.append(asset["id"])
            upload.append(name)
    if taken:
        raise Refused(
            "the release is published and already has different files under these names, "
            f"which are never replaced: {', '.join(taken)}. Release a new version instead."
        )
    return upload, delete


def find_release(repo, tag):
    """The release for `tag`, a draft too, or None."""
    pages = json.loads(gh("api", "--paginate", "--slurp", f"repos/{repo}/releases?per_page=100"))
    found = [r for page in pages for r in page if r["tag_name"] == tag]
    if len(found) > 1:
        raise Refused(f"there are {len(found)} releases for {tag}")
    return found[0] if found else None


def release_run_failed(repo, workflow, sha):
    runs = json.loads(
        gh("api", f"repos/{repo}/actions/workflows/{workflow}/runs?head_sha={sha}&event=push")
    )["workflow_runs"]
    return bool(runs) and runs[0]["status"] == "completed" and runs[0]["conclusion"] != "success"


def wait_for_published(repo, tag, sha, workflow):
    deadline = time.monotonic() + WAIT_MINUTES * 60
    while True:
        release = find_release(repo, tag)
        if release and not release["draft"]:
            return release
        if release_run_failed(repo, workflow, sha):
            raise Refused(f"{workflow} failed for {tag}, so its release will not be published")
        if time.monotonic() > deadline:
            raise Refused(f"the release {tag} was not published within {WAIT_MINUTES} minutes")
        print(f"Waiting for {workflow} to publish {tag}…", flush=True)
        time.sleep(POLL_SECONDS)


def main(folder):
    env = os.environ
    repo, tag, sha = env["GITHUB_REPOSITORY"], env["TAG"], env["SHA"]
    names = expected_names(env["PREFIX"], tag)
    wanted = digests(folder, names)
    sums = f"{env['PREFIX']}-{tag}-desktop-checksums.txt"
    (folder / sums).write_text("".join(f"{wanted[n]}  {n}\n" for n in names))
    wanted[sums] = hashlib.sha256((folder / sums).read_bytes()).hexdigest()

    if env["WAIT"] == "true":
        release = wait_for_published(repo, tag, sha, env["RELEASE_WORKFLOW"])
    else:
        release = find_release(repo, tag)

    # What was built is still what the tag names.
    if json.loads(gh("api", f"repos/{repo}/commits/refs/tags/{tag}"))["sha"] != sha:
        raise Refused(f"the tag {tag} was moved while this ran")

    ours = release is None
    if ours:
        # A draft until every file is there, so nobody sees half a release.
        gh("release", "create", tag, "--repo", repo, "--draft", "--verify-tag",
           "--generate-notes", "--title", f"{env['PRODUCT']} {tag}",
           *(["--prerelease"] if "-" in tag else []))
        release = find_release(repo, tag)
        if release is None:
            raise Refused(f"the release {tag} was created but cannot be found")
    upload, delete = plan(release["assets"], wanted, not release["draft"])
    for asset in delete:
        gh("api", "--method", "DELETE", f"repos/{repo}/releases/assets/{asset}")
    if upload:
        # Without --clobber: a name taken since the check above is an error.
        gh("release", "upload", tag, "--repo", repo, *(str(folder / n) for n in upload))
    if ours:
        gh("release", "edit", tag, "--repo", repo, "--draft=false")
    print(f"Uploaded {len(upload)} files to {tag}; {len(wanted) - len(upload)} were already there.")


if __name__ == "__main__":
    try:
        main(Path(sys.argv[1]))
    except Refused as why:
        sys.exit(f"::error::{why}")
    except subprocess.CalledProcessError as failed:
        sys.exit(f"::error::{' '.join(failed.cmd[:3])} failed: {failed.stderr.strip()}")
