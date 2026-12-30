"""What a release reads from GitHub, read from the real one: python3 tests/live_release.py

Only a run with a tag gets to these lines, and the stand-ins in test_scripts.py
answer as they were told. So CI and every dry run do this too. It needs `gh` with
any token, reads public repositories, and changes nothing.
"""

import os
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

SCRIPTS = Path(__file__).resolve().parent.parent / "scripts"
sys.path.insert(0, str(SCRIPTS))
import publish  # noqa: E402

# Repository, tag, its kind and its commit. A light tag names the commit itself,
# an annotated one an object of its own, and GitHub answers differently.
TAGS = [
    ("actions/checkout", "v7.0.1", "commit", "3d3c42e5aac5ba805825da76410c181273ba90b1"),
    ("Lipford-Dutch/goc-desktop-kit", "v0.1.1", "tag", "a0d115d5c181f7afde6a2d64f7835c754cc2b870"),
]
# A public release with an app's installers on it, made by another workflow.
REPO, TAG, SHA = "Lipford-Dutch/penciled", "v0.3.3", "353fcd939db1037db4b73618de9377c19237b423"


class Resolve(unittest.TestCase):
    def resolve(self, repo, **env):
        with tempfile.TemporaryDirectory() as tmp:
            out = Path(tmp) / "out"
            base = {
                "GITHUB_OUTPUT": str(out), "GITHUB_REPOSITORY": repo, "GITHUB_SHA": "b" * 40,
                "GITHUB_EVENT_NAME": "workflow_dispatch", "GITHUB_REF": "refs/heads/main",
                "GITHUB_REF_TYPE": "branch", "GITHUB_REF_NAME": "main", "DEFAULT_BRANCH": "main",
                "INPUT_TAG": "", "HAS_APPLE": "true", "HAS_AZURE": "true",
            }
            run = subprocess.run(["bash", SCRIPTS / "resolve-release.sh"], env={**os.environ, **base, **env},
                                 capture_output=True, text=True, check=False)
            if run.returncode:
                return run.stderr
            return dict(l.split("=", 1) for l in out.read_text().splitlines())["sha"]

    def test_both_kinds_of_tag_lead_to_their_commit(self):
        for repo, tag, kind, sha in TAGS:
            with self.subTest(kind):
                found = publish.gh("api", f"repos/{repo}/git/ref/tags/{tag}", "--jq", ".object.type")
                self.assertEqual(found.strip(), kind, "this test needs one of each kind")
                self.assertEqual(self.resolve(repo, INPUT_TAG=tag), sha)
                self.assertEqual(sha, self.resolve(
                    repo, GITHUB_EVENT_NAME="push", GITHUB_REF=f"refs/tags/{tag}",
                    GITHUB_REF_TYPE="tag", GITHUB_REF_NAME=tag))

    def test_a_tag_that_is_not_there_is_refused(self):
        self.assertIn("There is no tag v99.0.0.", self.resolve(TAGS[1][0], INPUT_TAG="v99.0.0"))


class Publish(unittest.TestCase):
    def publish(self, prefix, sha=SHA):
        """What main() would change, with everything it reads read from GitHub."""
        changes, real = [], publish.gh

        def gh(*args):
            if args[0] == "api" and "--method" not in args:
                return real(*args)
            changes.append(args)
            return ""

        env = {"GITHUB_REPOSITORY": REPO, "TAG": TAG, "SHA": sha, "PRODUCT": "Test", "PREFIX": prefix,
               "WAIT": "true", "RELEASE_WORKFLOW": "release.yml"}
        with tempfile.TemporaryDirectory() as tmp, mock.patch.object(publish, "gh", gh), \
                mock.patch.dict(os.environ, env):
            for name in publish.expected_names(prefix, TAG):
                (Path(tmp) / name).write_text(name)
            try:
                publish.main(Path(tmp))
            except publish.Refused as why:
                self.assertEqual(changes, [])
                return str(why)
        return changes

    def test_files_are_added_to_a_release_that_is_there(self):
        # One upload of its own five files: nothing deleted, created or edited.
        [upload] = self.publish("Test")
        self.assertEqual(upload[:5], ("release", "upload", TAG, "--repo", REPO))
        self.assertEqual([Path(f).name for f in upload[5:]],
                         [*publish.expected_names("Test", TAG), f"Test-{TAG}-desktop-checksums.txt"])

    def test_it_sees_what_is_there_and_where_the_tag_is(self):
        self.assertIn("already has different files", self.publish("Penciled"))
        self.assertIn("was moved", self.publish("Test", sha="b" * 40))

    def test_it_can_ask_how_the_release_s_own_workflow_ended(self):
        self.assertFalse(publish.release_run_failed(REPO, "release.yml", SHA))


if __name__ == "__main__":
    unittest.main()
