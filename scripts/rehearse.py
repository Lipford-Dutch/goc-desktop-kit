#!/usr/bin/env python3
"""Reads what publishing reads, before there is a tag to publish.

Only a run with a tag gets to `resolve-release.sh`'s and `publish.py`'s questions
to GitHub. So a dry run asks them about the app's newest release: which commit its
tag names, pushed and started by hand, and what `publish.py` would do to it. That
is written down and not done. An app without a release has nothing to ask about.

Usage: rehearse.py, with WAIT, RELEASE_WORKFLOW, GITHUB_REPOSITORY and GH_TOKEN
set. A token that may only read is enough.
"""

import contextlib
import io
import json
import os
import re
import subprocess
import sys
import tempfile
from pathlib import Path
from unittest import mock

import publish

HERE = Path(__file__).resolve().parent
# No app has files of this name, so `publish.py` gets to its upload.
PREFIX = "Rehearsal"


def resolve(repo, tag, pushed):
    """The commit resolve-release.sh finds for `tag`."""
    env = {
        "GITHUB_REPOSITORY": repo, "GITHUB_SHA": "0" * 40, "DEFAULT_BRANCH": "main",
        "HAS_APPLE": "true", "HAS_AZURE": "true",
    }
    if pushed:
        env |= {"GITHUB_EVENT_NAME": "push", "GITHUB_REF": f"refs/tags/{tag}", "GITHUB_REF_TYPE": "tag",
                "GITHUB_REF_NAME": tag, "INPUT_TAG": ""}
    else:
        env |= {"GITHUB_EVENT_NAME": "workflow_dispatch", "GITHUB_REF": "refs/heads/main",
                "GITHUB_REF_TYPE": "branch", "GITHUB_REF_NAME": "main", "INPUT_TAG": tag}
    with tempfile.TemporaryDirectory() as tmp:
        out = Path(tmp) / "out"
        run = subprocess.run(["bash", HERE / "resolve-release.sh"], capture_output=True, text=True, check=False,
                             env={**os.environ, **env, "GITHUB_OUTPUT": str(out)})
        if run.returncode:
            raise publish.Refused(f"resolve-release.sh: {run.stderr.strip()}")
        return dict(line.split("=", 1) for line in out.read_text().splitlines())["sha"]


def only_reads(args):
    """Whether this is one of the forms in which publish.py asks. Any other may
    write: `gh api` does so with -X, and with -f, -F and --input too."""
    if args[0] != "api":
        return False
    rest = [a for a in args[1:] if a not in ("--paginate", "--slurp")]
    return len(rest) == 1 and rest[0].startswith("repos/")


def changes(repo, tag, sha, prefix, workflow):
    """What publish.py would change, with everything it reads read from GitHub."""
    done, real = [], publish.gh

    def gh(*args):
        if only_reads(args):
            return real(*args)
        done.append(args)
        return ""

    env = {"GITHUB_REPOSITORY": repo, "TAG": tag, "SHA": sha, "PRODUCT": prefix, "PREFIX": prefix,
           "WAIT": "true", "RELEASE_WORKFLOW": workflow}
    # The release is out, so there is nothing to wait for.
    with tempfile.TemporaryDirectory() as tmp, mock.patch.object(publish, "gh", gh), \
            mock.patch.object(publish, "WAIT_MINUTES", 0), mock.patch.dict(os.environ, env), \
            contextlib.redirect_stdout(io.StringIO()):
        # What it prints is left out: it would say that it uploaded.
        for name in publish.expected_names(prefix, tag):
            (Path(tmp) / name).write_text(name)
        publish.main(Path(tmp))
    return done


def named(repo, tag):
    """The commit of a tag, found another way than the scripts do."""
    found = json.loads(publish.gh("api", f"repos/{repo}/git/ref/tags/{tag}"))["object"]
    while found["type"] == "tag":
        found = json.loads(publish.gh("api", f"repos/{repo}/git/tags/{found['sha']}"))["object"]
    return found["sha"]


def newest(repo):
    """The tag of the newest release that is out, or None and why there is none."""
    releases = json.loads(publish.gh("api", f"repos/{repo}/releases?per_page=100"))
    tags = [r["tag_name"] for r in releases if not r["draft"]]
    for tag in tags:
        if re.fullmatch(r"v\d+\.\d+\.\d+(-[0-9A-Za-z.-]+)?", tag):
            return tag, ""
    return None, "no release with a tag like v1.2.3 among its newest 100" if tags else "no release yet"


def main():
    repo, workflow = os.environ["GITHUB_REPOSITORY"], os.environ["RELEASE_WORKFLOW"]
    tag, why = newest(repo)
    if tag is None:
        print(f"::notice::Skipped: {repo} has {why}, so there is none to rehearse publishing with.")
        return
    sha = named(repo, tag)
    for pushed in (True, False):
        found = resolve(repo, tag, pushed)
        if found != sha:
            raise publish.Refused(f"{tag} names {sha}, and resolve-release.sh found {found}")
    if os.environ["WAIT"] == "true":
        # Fails if the app has no workflow of that name.
        publish.release_run_failed(repo, workflow, sha)
    done = changes(repo, tag, sha, PREFIX, workflow)
    if [call[:3] for call in done] != [("release", "upload", tag)]:
        raise publish.Refused(f"publishing to {tag} would not only add files: {done}")
    print("Publishing would add: " + ", ".join(Path(f).name for f in done[0][5:]))
    print(f"Rehearsed with {tag} at {sha}. Nothing was uploaded or changed.")


if __name__ == "__main__":
    try:
        main()
    except publish.Refused as why:
        sys.exit(f"::error::{why}")
    except subprocess.CalledProcessError as failed:
        sys.exit(f"::error::{' '.join(failed.cmd[:3])} failed: {failed.stderr.strip()}")
