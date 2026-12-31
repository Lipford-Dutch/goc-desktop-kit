"""What a release reads from GitHub, read from the real one: python3 tests/live_release.py

The stand-ins in test_scripts.py answer as they were told. So CI and the kit's
dry run do this too. It needs `gh` with any token, reads public repositories,
and changes nothing. An app's dry run does the same with its own newest release
(scripts/rehearse.py).
"""

import contextlib
import io
import os
import sys
import unittest
from pathlib import Path
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parent.parent / "scripts"))
import publish  # noqa: E402
import rehearse  # noqa: E402

_gh = publish.gh


def gh(*args):
    """With what GitHub answered, which the error alone does not show."""
    try:
        return _gh(*args)
    except publish.subprocess.CalledProcessError as failed:
        failed.add_note(f"gh said: {failed.stderr.strip()}")
        raise


publish.gh = gh

# Repository, tag, its kind and its commit. A light tag names the commit itself,
# an annotated one an object of its own, and GitHub answers differently.
TAGS = [
    ("actions/checkout", "v7.0.1", "commit", "3d3c42e5aac5ba805825da76410c181273ba90b1"),
    ("Lipford-Dutch/goc-desktop-kit", "v0.1.1", "tag", "a0d115d5c181f7afde6a2d64f7835c754cc2b870"),
]
# A public release with an app's installers on it, made by another workflow.
REPO, TAG, SHA = "Lipford-Dutch/penciled", "v0.3.3", "353fcd939db1037db4b73618de9377c19237b423"


class Resolve(unittest.TestCase):
    def test_both_kinds_of_tag_lead_to_their_commit(self):
        for repo, tag, kind, sha in TAGS:
            with self.subTest(kind):
                found = publish.gh("api", f"repos/{repo}/git/ref/tags/{tag}", "--jq", ".object.type")
                self.assertEqual(found.strip(), kind, "this test needs one of each kind")
                self.assertEqual(rehearse.named(repo, tag), sha)
                for pushed in (True, False):
                    self.assertEqual(rehearse.resolve(repo, tag, pushed), sha)

    def test_a_tag_that_was_not_moved_may_be_signed(self):
        script = Path(publish.__file__).with_name("check-tag.sh")
        for repo, tag, _, sha in TAGS:
            for commit, code in ((sha, 0), ("b" * 40, 1)):
                env = os.environ | {"GITHUB_REPOSITORY": repo, "TAG": tag, "SHA": commit}
                run = publish.subprocess.run(["bash", script], env=env, capture_output=True, text=True, check=False)
                self.assertEqual(run.returncode, code, run.stdout + run.stderr)

    def test_a_tag_that_is_not_there_is_refused(self):
        with self.assertRaisesRegex(publish.Refused, "There is no tag v99.0.0."):
            rehearse.resolve(TAGS[1][0], "v99.0.0", False)


class Publish(unittest.TestCase):
    def test_files_are_added_to_a_release_that_is_there(self):
        # Its own five files: nothing deleted, created or edited.
        uploads = rehearse.changes(REPO, TAG, SHA, "Test", "release.yml")
        self.assertEqual({call[:5] for call in uploads}, {("release", "upload", TAG, "--repo", REPO)})
        self.assertEqual([[Path(f).name for f in call[5:]] for call in uploads],
                         [publish.expected_names("Test", TAG), [f"Test-{TAG}-desktop-checksums.txt"]])

    def test_which_release_is_latest(self):
        self.assertRegex(publish.latest_tag(REPO), r"^v\d+\.\d+\.\d+$")
        # One without any release, and with nobody who will make one.
        self.assertIsNone(publish.latest_tag("octocat/Hello-World"))

    def test_it_sees_what_is_there_and_where_the_tag_is(self):
        with self.assertRaisesRegex(publish.Refused, "already has different files"):
            rehearse.changes(REPO, TAG, SHA, "Penciled", "release.yml")
        with self.assertRaisesRegex(publish.Refused, "was moved"):
            rehearse.changes(REPO, TAG, "b" * 40, "Test", "release.yml")


class Rehearse(unittest.TestCase):
    def rehearse(self, repo, workflow="release.yml", wait="true"):
        env = {"GITHUB_REPOSITORY": repo, "WAIT": wait, "RELEASE_WORKFLOW": workflow, "PREFIX": "Penciled", "NOTES": "Notes"}
        said = io.StringIO()
        with mock.patch.dict(os.environ, env), contextlib.redirect_stdout(said):
            rehearse.main()
        return said.getvalue()

    def test_an_app_s_newest_release(self):
        said = self.rehearse(REPO)
        self.assertRegex(said, r"Rehearsed with v\S+ at [0-9a-f]{40}\.")
        self.assertRegex(said, r"Publishing waited once: Waiting for release\.yml to publish v")
        self.assertIn("Its own installers again: all four are skipped\nOthers under their names: refused\n", said)

    def test_as_if_the_kit_made_it(self):
        said = self.rehearse(REPO, wait="false")
        self.assertIn("Publishing would create: --draft --verify-tag\n", said)
        self.assertIn("Publishing would edit: --draft=false --latest=false --tag --verify-tag\n", said)

    def test_a_workflow_that_is_not_there_fails(self):
        with self.assertRaises(publish.subprocess.CalledProcessError) as failed:
            self.rehearse(REPO, "no-such-workflow.yml")
        self.assertRegex(failed.exception.__notes__[0], "Not Found")

    def test_a_release_that_is_gone_is_said_at_once(self):
        with self.assertRaisesRegex(publish.Refused, "v99.0.0 was not published"):
            rehearse.changes(REPO, "v99.0.0", SHA, "Test", "release.yml")


if __name__ == "__main__":
    unittest.main()
