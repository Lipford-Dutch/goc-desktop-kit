#!/usr/bin/env python3
"""Plays publishing on the app's newest release, before there is a tag to publish.

Only a run with a tag gets to `resolve-release.sh`'s and `publish.py`'s questions
to GitHub. So a dry run asks all of them. What `publish.py` would change is noted
and not done, and from then on GitHub's answers are shown as if it had been done.
Four cases:

- which commit the tag names, pushed and started by hand
- the release as if it were not out yet: the kit makes it, or waits for the app's
  own workflow, and the installers go up under names that nobody has
- the release's own installers again, downloaded: all of them are skipped
- others under their names: refused

An app without a release has nothing to play it on.

Usage: rehearse.py, with PREFIX, NOTES, WAIT, RELEASE_WORKFLOW,
GITHUB_REPOSITORY and GH_TOKEN set. A token that may only read is enough.
"""

import contextlib
import hashlib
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
NOBODYS = "Rehearsal"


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


class Stage:
    """GitHub as it is, with one release changed by what was noted, not done."""

    def __init__(self, tag, hidden):
        self.tag, self.hidden = tag, hidden
        self.done, self.made, self.assets, self.ask = [], None, [], publish.gh

    def gh(self, *args):
        if only_reads(args):
            answer = self.ask(*args)
            return self.changed(json.loads(answer)) if "/releases?" in args[-1] else answer
        self.done.append(args)
        if args[:2] == ("release", "create"):
            self.made = {"tag_name": self.tag, "draft": True, "author": {"login": publish.WORKFLOWS}, "assets": [],
                         "body": args[args.index("--notes") + 1]}
        elif args[:2] == ("release", "upload"):
            self.assets += [{"id": 0, "name": Path(f).name, "state": "uploaded",
                             "digest": f"sha256:{hashlib.sha256(Path(f).read_bytes()).hexdigest()}"} for f in args[5:]]
        elif args[:2] == ("release", "edit"):
            self.made |= {"draft": False, "body": args[args.index("--notes") + 1]}
        else:
            raise publish.Refused(f"publishing would do what it never does: {args}")
        return ""

    def changed(self, pages):
        others = [r for page in pages for r in page if r["tag_name"] != self.tag]
        ours = [r for page in pages for r in page if r["tag_name"] == self.tag and not self.hidden]
        if self.made:
            ours = [self.made]
        return json.dumps([others + [r | {"assets": r["assets"] + self.assets} for r in ours]])


def changes(repo, tag, sha, prefix, workflow, waits=True, new=False, folder=None, notes="Notes"):
    """What publish.py would change. With `waits` the first look for the release is
    told there is none; with `new` they all are, until it is made. The installers
    are those in `folder`, or made up."""
    said, looks = io.StringIO(), []
    stage = Stage(tag, hidden=waits or new)
    failed = publish.release_run_failed

    def ask_only(*run):
        # This release is out, so a run that failed after that is no reason to stop.
        failed(*run)
        looks.append(run)
        stage.hidden = False
        if publish.find_release(repo, tag) is None:
            raise publish.Refused(f"the release {tag} was not published, or is gone again")
        return False

    env = {"GITHUB_REPOSITORY": repo, "TAG": tag, "SHA": sha, "PRODUCT": prefix, "PREFIX": prefix, "NOTES": notes,
           "WAIT": "true" if waits else "false", "RELEASE_WORKFLOW": workflow}
    with tempfile.TemporaryDirectory() as tmp, mock.patch.object(publish, "gh", stage.gh), \
            mock.patch.multiple(publish, release_run_failed=ask_only, POLL_SECONDS=1, SECONDS_BETWEEN=0), \
            mock.patch.dict(os.environ, env), contextlib.redirect_stdout(said):
        if folder is None:
            folder = Path(tmp)
            for name in publish.expected_names(prefix, tag):
                (folder / name).write_text(name)
        publish.main(folder)
    # Of what it prints only the waiting is shown: it would say that it uploaded.
    waited = [line for line in said.getvalue().splitlines() if line.startswith("Waiting for ")]
    if len(waited) != waits or len(looks) != waits:
        raise publish.Refused(f"publishing waited {len(waited)} times for {tag}, and not {int(waits)}")
    if waited:
        print(f"Publishing waited once: {waited[0]}")
    return stage.done


def named(repo, tag):
    """The commit of a tag, found another way than the scripts do."""
    found = json.loads(publish.gh("api", f"repos/{repo}/git/ref/tags/{tag}"))["object"]
    while found["type"] == "tag":
        found = json.loads(publish.gh("api", f"repos/{repo}/git/tags/{found['sha']}"))["object"]
    return found["sha"]


def newest(repo):
    """The newest release that is out, or None and why there is none."""
    releases = [r for r in json.loads(publish.gh("api", f"repos/{repo}/releases?per_page=100")) if not r["draft"]]
    for release in releases:
        if re.fullmatch(r"v\d+\.\d+\.\d+(-[0-9A-Za-z.-]+)?", release["tag_name"]):
            return release, ""
    return None, "no release with a tag like v1.2.3 among its newest 100" if releases else "no release yet"


def as_new(repo, tag, sha, workflow, waits, notes):
    """The kit makes the release, or waits for it, and all files go up."""
    done = changes(repo, tag, sha, NOBODYS, workflow, waits, new=not waits, notes=notes)
    steps = ["upload", "upload"] if waits else ["create", "upload", "upload", "edit"]
    if [call[1] for call in done] != steps:
        raise publish.Refused(f"publishing {tag} would do {done}, and not {steps}")
    for call in done:
        what = ", ".join(Path(f).name for f in call[5:]) if call[1] == "upload" else " ".join(
            a for a in call[5:] if a.startswith("--") and a not in ("--notes", "--title"))
        print(f"Publishing would {call[1]}: {what}")
    if not waits:
        print(f"The notes would be:\n{publish.notes_of({'body': done[-1][-1]})}")


def again(repo, release, sha, prefix, workflow):
    """The release's own installers, and others under their names."""
    tag, there = release["tag_name"], {a["name"] for a in release["assets"]}
    names = publish.expected_names(prefix, tag)
    if not there.issuperset(names):
        print(f"::notice::Skipped: {tag} does not have the four installers of {prefix}, so nothing could be played again with them.")
        return
    with tempfile.TemporaryDirectory() as tmp:
        subprocess.run(["gh", "release", "download", tag, "--repo", repo, "--dir", tmp,
                        *(a for name in names for a in ("--pattern", name))], check=True, capture_output=True, text=True)
        done = changes(repo, tag, sha, prefix, workflow, waits=False, folder=Path(tmp))
    # A release from before the kit has no checksums.
    sums = f"{prefix}-{tag}-desktop-checksums.txt"
    left = [Path(f).name for call in done for f in call[5:]]
    if left != [sums] * (sums not in there):
        raise publish.Refused(f"the installers of {tag} again would not all be skipped: {done}")
    print("Its own installers again: all four are skipped")
    try:
        changes(repo, tag, sha, prefix, workflow, waits=False)
    except publish.Refused as why:
        if not all(name in str(why) for name in names):
            raise
        print("Others under their names: refused")
    else:
        raise publish.Refused(f"other files under the names of {tag} were not refused")


def main():
    env = os.environ
    repo, workflow = env["GITHUB_REPOSITORY"], env["RELEASE_WORKFLOW"]
    release, why = newest(repo)
    if release is None:
        print(f"::notice::Skipped: {repo} has {why}, so there is none to rehearse publishing with.")
        return
    tag = release["tag_name"]
    sha = named(repo, tag)
    for pushed in (True, False):
        found = resolve(repo, tag, pushed)
        if found != sha:
            raise publish.Refused(f"{tag} names {sha}, and resolve-release.sh found {found}")
    # If it waits, this fails for an app without a workflow of that name.
    as_new(repo, tag, sha, workflow, env["WAIT"] == "true", env["NOTES"])
    again(repo, release, sha, env["PREFIX"], workflow)
    print(f"Rehearsed with {tag} at {sha}. Nothing was uploaded or changed.")


if __name__ == "__main__":
    try:
        main()
    except publish.Refused as why:
        sys.exit(f"::error::{why}")
    except subprocess.CalledProcessError as failed:
        sys.exit(f"::error::{' '.join(failed.cmd[:3])} failed: {failed.stderr.strip()}")
