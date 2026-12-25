"""GitLab names every nightly (scripts/ci/nightly_tag.py) and the GitHub release build waits for that tag."""
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

from test_release_workflow import WORKFLOW, step_script

ROOT = Path(__file__).resolve().parents[1]
TAGGER = ROOT / "scripts/ci/nightly_tag.py"


class NightlyTagTests(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        root = Path(temporary.name)
        self.remote = root / "remote.git"
        self.work = root / "work"
        self.github_env = root / "github-env"
        subprocess.run(["git", "init", "--quiet", "--bare", self.remote], check=True)
        subprocess.run(["git", "init", "--quiet", self.work], check=True)
        self.git("remote", "add", "origin", str(self.remote))
        (self.work / ".version").write_text("v4.1.0\n")
        self.git("add", ".version")
        self.sha = self.commit()
        self.push(f"{self.sha}:refs/heads/nightly")

    def git(self, *args):
        identity = ["-c", "user.name=t", "-c", "user.email=t@example.invalid", "-c", "commit.gpgsign=false"]
        return subprocess.run(
            ["git", *identity, *args], cwd=self.work, check=True, capture_output=True, text=True
        ).stdout.strip()

    def commit(self):
        self.git("commit", "--quiet", "--allow-empty", "-m", "change")
        return self.git("rev-parse", "HEAD")

    def push(self, *refspecs):
        self.git("push", "--quiet", "--force", "origin", *refspecs)

    def tags(self):
        lines = self.git("ls-remote", "--refs", "--tags", "origin").splitlines()
        return {line.split("refs/tags/")[1]: line.split("\t")[0] for line in lines}

    def create_tag(self, sha):
        return subprocess.run(
            [sys.executable, TAGGER], cwd=self.work, capture_output=True, text=True,
            env={**os.environ, "NIGHTLY_TAG_REMOTE": str(self.remote), "CI_COMMIT_SHA": sha, "CI_JOB_TOKEN": "x"},
        )

    def resolve(self, sha, wait="0"):
        self.github_env.write_text("")
        env = {
            **os.environ, "GITHUB_ENV": str(self.github_env), "GITHUB_REF": "refs/heads/nightly",
            "GITHUB_REF_NAME": "nightly", "GITHUB_EVENT_NAME": "push", "GITHUB_SHA": sha, "REQUESTED_CHANNEL": "",
            "NIGHTLY_TAG_WAIT_SECONDS": wait, "NIGHTLY_TAG_POLL_SECONDS": "0.2",
        }
        env.pop("GITHUB_OUTPUT", None)
        return subprocess.Popen(
            ["bash", "-euo", "pipefail", "-c", step_script("Resolve Release Identity")],
            cwd=self.work, env=env, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True,
        )

    def test_number_continues_after_the_highest_tag_of_any_version(self):
        self.push(*(f"{self.sha}:refs/tags/{tag}" for tag in ("v4.0.1", "v4.0.1-rc.900.1")))
        older = self.git("commit-tree", "-m", "older", f"{self.sha}^{{tree}}")
        self.push(*(f"{older}:refs/tags/v{tag}" for tag in ("4.1.0-nightly.9.2", "4.0.2-nightly.265.1")))
        result = self.create_tag(self.sha)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(self.tags().get("v4.1.0-nightly.266.1"), self.sha)

    def test_a_commit_is_tagged_once(self):
        self.create_tag(self.sha)
        again = self.create_tag(self.sha)
        self.assertIn("already tagged v4.1.0-nightly.1.1", again.stdout)
        self.assertEqual(self.tags(), {"v4.1.0-nightly.1.1": self.sha})

    def test_a_replaced_commit_is_not_tagged(self):
        self.push(f"{self.commit()}:refs/heads/nightly")
        result = self.create_tag(self.sha)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(self.tags(), {})

    def test_invalid_base_version_fails_closed(self):
        (self.work / ".version").write_text("v3.9.0\n")
        self.assertNotEqual(self.create_tag(self.sha).returncode, 0)
        self.assertEqual(self.tags(), {})

    def test_release_build_waits_for_the_tag_of_its_own_commit(self):
        other = self.git("commit-tree", "-m", "other", f"{self.sha}^{{tree}}")
        self.push(f"{other}:refs/tags/v4.1.0-nightly.7.1")
        build = self.resolve(self.sha, wait="30")
        self.assertIn("Waiting for GitLab's nightly tag", build.stdout.readline())
        self.create_tag(self.sha)
        output, _ = build.communicate(timeout=30)
        self.assertEqual(build.returncode, 0, output)
        self.assertIn("RELEASE_TAG=v4.1.0-nightly.8.1\n", self.github_env.read_text())

    def test_release_build_accepts_an_annotated_tag(self):
        self.git("tag", "-a", "v4.1.0-nightly.5.1", "-m", "tag", self.sha)
        self.push("refs/tags/v4.1.0-nightly.5.1")
        build = self.resolve(self.sha)
        output, _ = build.communicate(timeout=30)
        self.assertEqual(build.returncode, 0, output)
        self.assertIn("RELEASE_TAG=v4.1.0-nightly.5.1\n", self.github_env.read_text())

    def test_release_build_never_invents_a_tag(self):
        build = self.resolve(self.sha)
        output, _ = build.communicate(timeout=30)
        self.assertNotEqual(build.returncode, 0)
        self.assertIn("nightly-tag job", output)
        self.assertEqual(self.github_env.read_text(), "")
        self.assertNotIn("GITHUB_RUN_NUMBER", WORKFLOW.read_text())
        self.assertIn("--verify-tag", step_script("Publish to GitHub Releases"))


if __name__ == "__main__":
    unittest.main()
