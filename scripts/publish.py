#!/usr/bin/env python3
"""Attaches an app's desktop installers to its GitHub release, and publishes it.

It never deletes or replaces a file. One that is there and the same is skipped, so
a failed run can be run again. If one is there and differs, nothing is uploaded.

A release that the kit makes is a draft until every file is on it and was read
back. If the run breaks off before that, the next one finds the draft and
publishes it. A draft that anyone else made gets the files and stays a draft.

It never marks a release Latest: a person does, after opening the files.

Usage: publish.py <folder of installers>, with TAG, SHA, PRODUCT, PREFIX, NOTES,
WAIT, RELEASE_WORKFLOW, GITHUB_REPOSITORY and GH_TOKEN set. NOTES is the text of a
release that the kit makes.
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

# GitHub may be slow to show a change that it has taken.
LOOKS = 6
SECONDS_BETWEEN = 5


# Who a workflow's token acts as.
WORKFLOWS = "github-actions[bot]"


class Refused(Exception):
    pass


class MaybePublic(Refused):
    """It stopped after publishing was tried. No answer of GitHub's shows for sure
    that it did not work: a list can be behind, and an error can come after it."""


# All that ends a run with a sentence. The last three: an answer that is not JSON,
# or has something else in it.
STOPS = (Refused, subprocess.CalledProcessError, ValueError, KeyError, TypeError)


def words(why):
    """What went wrong, in one line."""
    if isinstance(why, subprocess.CalledProcessError):
        why = f"{' '.join(why.cmd[:3])} failed: {why.stderr.strip()}"
    elif not isinstance(why, Refused):
        why = f"GitHub gave an answer that cannot be read ({type(why).__name__}: {why})"
    return " ".join(str(why).split())


def mark(sha):
    """The line in the notes of a draft that the kit made. It is not drawn, and
    is gone when the release is published."""
    return f"<!-- goc-desktop-kit: draft of {sha} -->"


def is_ours(release, sha):
    """Whether the kit made this draft, for this commit. Another workflow of the
    app has the same author, and anyone may write notes, so it takes both."""
    author = (release.get("author") or {}).get("login")
    return author == WORKFLOWS and mark(sha) in (release.get("body") or "").splitlines()


def notes_of(release):
    """A release's notes without that line. GitHub's page writes other line ends."""
    lines = (release.get("body") or "").splitlines()
    return "\n".join(line for line in lines if not line.startswith("<!-- goc-desktop-kit: draft of ")).strip()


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
    if empty := [n for n in names if not (folder / n).stat().st_size]:
        raise Refused(f"empty: {', '.join(empty)}")
    return {n: hashlib.sha256((folder / n).read_bytes()).hexdigest() for n in names}


def same(asset, digest):
    return asset["state"] == "uploaded" and asset.get("digest") == f"sha256:{digest}"


def missing_from(repo, release, wanted):
    """Which of `wanted` (name to SHA-256) the release does not have. A file that
    is there and is not the same stops everything."""
    have = {a["name"]: a for a in release["assets"]}
    differ = [n for n, digest in wanted.items() if n in have and not same(have[n], digest)]
    if not differ:
        return [n for n in wanted if n not in have]
    todo = "Release a new version instead"
    if release["draft"]:
        todo = "It is a draft: re-run the failed jobs of the run that made it, or delete the draft by hand and run this again"
    for name in differ:
        asset = have[name]
        print(f"{name} is there, and NOT the same\n  there: {asset['state']}, {asset.get('digest')}\n  ours:  sha256:{wanted[name]}")
        if asset["state"] != "uploaded":
            print("  Its upload broke off. Delete this one file by hand, then re-run the failed jobs:\n"
                  f"    gh api --method DELETE repos/{repo}/releases/assets/{asset['id']}")
            todo = "The log has the command for a file whose upload broke off"
    raise Refused(f"{release['tag_name']} already has different files under these names, which are never replaced "
                  f"or deleted: {', '.join(differ)}. {todo}")


def find_release(repo, tag):
    """The release for `tag`, a draft too, or None."""
    pages = json.loads(gh("api", "--paginate", "--slurp", f"repos/{repo}/releases?per_page=100"))
    found = [r for page in pages for r in page if r["tag_name"] == tag]
    if len(found) > 1:
        raise Refused(f"there are {len(found)} releases for {tag}")
    return found[0] if found else None


def look_for_release(repo, tag):
    """The release, or None if GitHub goes on showing none. One look is not enough
    to say so: a second draft would be made beside one that is only shown late."""
    for look in range(LOOKS):
        if look:
            time.sleep(SECONDS_BETWEEN)
        if release := find_release(repo, tag):
            return release
    return None


def read_back(repo, tag, wanted, published=False):
    """The release, once GitHub shows it with these files."""
    for look in range(LOOKS):
        if look:
            time.sleep(SECONDS_BETWEEN)
        release = find_release(repo, tag)
        if release is None:
            wrong = f"GitHub does not show the release {tag}"
            continue
        good = {a["name"] for a in release["assets"] if a["name"] in wanted and same(a, wanted[a["name"]])}
        if bad := [n for n in wanted if n not in good]:
            wrong = f"read back, these are missing or not the same: {', '.join(bad)}"
        elif published and release["draft"]:
            wrong = f"{tag} is still a draft after it was published"
        else:
            return release
    raise Refused(wrong)


def check_tag(repo, tag, sha):
    """What was built is still what the tag names."""
    if json.loads(gh("api", f"repos/{repo}/commits/refs/tags/{tag}"))["sha"] != sha:
        raise Refused(f"the tag {tag} was moved while this ran")


def latest_tag(repo):
    """The tag of the release marked Latest, or None if there is none."""
    try:
        return json.loads(gh("api", f"repos/{repo}/releases/latest"))["tag_name"]
    except subprocess.CalledProcessError as failed:
        if "HTTP 404" in failed.stderr:
            return None
        raise


def about_latest(repo, tag, before, now):
    """Which release is Latest, and what a person does next."""
    if now == tag:
        return f"{tag} is marked Latest."
    still = "still " if now == before else ""
    said = f"{tag} is NOT marked Latest: that is {still}{now or 'no release'}."
    if "-" in tag:
        return f"{said} A prerelease never is."
    if now and version(now) > version(tag):
        return f"{said} {now} is newer, so leave it there."
    return (f"{said} Next, a person downloads and opens the installers and reads the version inside; only then: "
            f"gh release edit {tag} --latest --repo {repo}")


def version(tag):
    """For comparing. A tag of another kind counts as older."""
    numbers = tag.removeprefix("v").split("-")[0].split(".")
    return [int(n) for n in numbers] if all(n.isdecimal() for n in numbers) else []


def state(repo, tag):
    """After it stopped, and nothing was published: what can people see?"""
    try:
        release = look_for_release(repo, tag)
    except STOPS:
        return f"GitHub does not say what state {tag} is in: look at it now."
    if release is None:
        return f"There is no release {tag}."
    if release["draft"]:
        return f"{tag} is a draft: only people with write access see it."
    return f"{tag} is PUBLIC: look at it now."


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


def make_draft(repo, tag, sha, product, notes):
    if not notes:
        raise Refused(f"there is no release {tag}, and no release_notes to make one with")
    gh("release", "create", tag, "--repo", repo, "--draft", "--verify-tag",
       "--notes", f"{notes}\n\n{mark(sha)}", "--title", f"{product} {tag}",
       *(["--prerelease"] if "-" in tag else []))
    return read_back(repo, tag, {})


def publish_draft(repo, tag, sha, wanted, draft, given):
    """Makes the kit's own draft public, and looks if it is what it should be.
    Returns it, and which release was Latest before and is now."""
    if others := [a["name"] for a in draft["assets"] if a["name"] not in wanted]:
        raise Refused(f"other files are on the draft {tag}: {', '.join(others)}")
    notes = notes_of(draft)
    if notes != given:
        print(f"::warning::Somebody changed the notes of the draft {tag}. Theirs are kept.")
    check_tag(repo, tag, sha)
    # As it is now: a person may have moved it while the files went up.
    latest = latest_tag(repo)
    try:
        # Without --latest=false GitHub marks it. gh looks for the tag that --tag
        # names, and without that --verify-tag does nothing here.
        gh("release", "edit", tag, "--repo", repo, "--draft=false", "--latest=false",
           "--tag", tag, "--verify-tag", "--notes", notes)
        release = read_back(repo, tag, wanted, published=True)
        now = latest_tag(repo)
        # Once more before the command to put it back is shown: a person may have.
        if latest and now != latest and (now := latest_tag(repo)) != latest:
            raise Refused(f"Latest moved from {latest} to {now} meanwhile. If no person did that, put it back: "
                          f"gh release edit {latest} --latest --repo {repo}")
        if notes_of(release) != notes:
            raise Refused(f"the notes of {tag} are not the ones it was given")
    except STOPS as why:
        raise MaybePublic(words(why)) from why
    return release, latest, now


def public_before(repo, tag, given, release, now):
    """The warnings about a release that was public before this run. An earlier
    attempt can have published it and then stopped, and this one ends well."""
    said = [f"{tag} was public before this run. If an earlier attempt of it stopped, what that one said still holds: "
            "read its log"]
    if notes_of(release) != given:
        said.append(f"the notes of {tag} are not the ones it was given")
    if now == tag:
        said.append(f"{tag} is marked Latest, and the kit never does that. If no person did, mark the one before again: "
                    f"gh release edit <its tag> --latest --repo {repo}")
    return said


def main(folder):
    """Returns what it did, for a person."""
    env = os.environ
    repo, tag, sha = env["GITHUB_REPOSITORY"], env["TAG"], env["SHA"]
    given = notes_of({"body": env["NOTES"]})
    installers = digests(folder, expected_names(env["PREFIX"], tag))
    sums = f"{env['PREFIX']}-{tag}-desktop-checksums.txt"
    (folder / sums).write_text("".join(f"{digest}  {n}\n" for n, digest in installers.items()))
    wanted = installers | {sums: hashlib.sha256((folder / sums).read_bytes()).hexdigest()}

    if env["WAIT"] == "true":
        release = wait_for_published(repo, tag, sha, env["RELEASE_WORKFLOW"])
    else:
        release = look_for_release(repo, tag)
    check_tag(repo, tag, sha)
    was_public = env["WAIT"] != "true" and release is not None and not release["draft"]
    before = now = latest_tag(repo)
    if release is None:
        release = make_draft(repo, tag, sha, env["PRODUCT"], given)

    missing = missing_from(repo, release, wanted)
    # The checksums last: a release that has them has all the rest.
    for names, then in ((list(installers), installers), ([sums], wanted)):
        if files := [str(folder / n) for n in names if n in missing]:
            # Without --clobber: a name taken since the look above is an error.
            gh("release", "upload", tag, "--repo", repo, *files)
        # As it is now: somebody may have changed or published it meanwhile.
        release = read_back(repo, tag, then)
    if release["draft"] and is_ours(release, sha):
        release, before, now = publish_draft(repo, tag, sha, wanted, release, given)
    elif not release["draft"]:
        now = latest_tag(repo)

    said = f"Uploaded {len(missing)} files to {tag}; {len(wanted) - len(missing)} were already there. All were read back."
    if release["draft"]:
        print(f"::warning::{tag} is still a draft: it was not made by the kit for this commit, or was held back, "
              "so a person has to publish it. The installers are on it.")
        return f"{said} {tag} is still a draft, which a person has to publish."
    said = f"{said} {tag} is public. {about_latest(repo, tag, before, now)}"
    for warning in public_before(repo, tag, given, release, now) if was_public else []:
        print(f"::warning::{warning}")
        said += f"\n\nWarning: {warning}."
    return said


def run(folder):
    try:
        said = main(folder)
    except STOPS as why:
        repo, tag = os.environ["GITHUB_REPOSITORY"], os.environ["TAG"]
        if isinstance(why, MaybePublic):
            seen = (f"Publishing {tag} was tried, so it may be PUBLIC, whatever a list of releases shows. Open "
                    f"https://github.com/{repo}/releases/tag/{tag} where you are not signed in: if it is there, it is public.")
        else:
            seen = state(repo, tag)
        sys.exit(f"::error::{words(why)}. {seen}")
    print(said)
    if summary := os.environ.get("GITHUB_STEP_SUMMARY"):
        with open(summary, "a", encoding="utf-8") as file:
            file.write(f"{said}\n")


if __name__ == "__main__":
    run(Path(sys.argv[1]))
