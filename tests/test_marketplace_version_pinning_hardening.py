#!/usr/bin/env python3
"""Isolated regression tests for youtube-common.sh source pinning and HEAD verification."""
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
from installer_test_helpers import ROOT, common_functions

REAL_GIT = shutil.which("git") or "/usr/bin/git"
YOUTUBE_COMMON_RAW = (ROOT / "packages/youtube-common.sh").read_text(encoding="utf-8")


def run_git(cwd: Path, *args: str) -> str:
    env = {
        **os.environ,
        "GIT_AUTHOR_NAME": "AetherFlow Test",
        "GIT_AUTHOR_EMAIL": "test@aetherflow.invalid",
        "GIT_AUTHOR_DATE": "2026-01-01T00:00:00Z",
        "GIT_COMMITTER_NAME": "AetherFlow Test",
        "GIT_COMMITTER_EMAIL": "test@aetherflow.invalid",
        "GIT_COMMITTER_DATE": "2026-01-01T00:00:00Z",
    }
    res = subprocess.run(
        [REAL_GIT, *args],
        cwd=str(cwd),
        env=env,
        text=True,
        capture_output=True,
        timeout=30,
    )
    if res.returncode != 0:
        raise AssertionError(f"git {' '.join(args)} failed ({res.returncode}): {res.stdout}{res.stderr}")
    return res.stdout.strip()


@unittest.skipUnless(os.name == "posix" and shutil.which("bash"), "Requires Linux Bash")
class MarketplaceVersionPinningHardeningTests(unittest.TestCase):
    def setUp(self):
        self._tmp = tempfile.TemporaryDirectory(prefix="af-pin-hardening-")
        self.addCleanup(self._tmp.cleanup)
        self.root = Path(self._tmp.name)
        (self.root / "bin").mkdir()
        (self.root / "home").mkdir()
        (self.root / "tmp").mkdir()
        (self.root / "logs").mkdir()

        git_wrapper = self.root / "bin/git"
        git_wrapper.write_text(
            "#!/usr/bin/python3\n"
            "import os, subprocess, sys\n"
            "args = sys.argv[1:]\n"
            "if os.environ.get('AF_GIT_FAULT') == 'head_mismatch' and 'rev-parse' in args and any('HEAD' in a for a in args):\n"
            "    print('0000000000000000000000000000000000000000')\n"
            "    sys.exit(0)\n"
            f"sys.exit(subprocess.run([{REAL_GIT!r}, *args]).returncode)\n",
            encoding="utf-8",
        )
        git_wrapper.chmod(0o755)

        helpers = common_functions("git_stage_exact_revision", "git_checkout_version")
        preamble = (
            "set -euo pipefail\n"
            "log_info() { :; }\n"
            "log_warn() { printf '%s\\n' \"$*\" >&2; }\n"
            "log_error() { printf '%s\\n' \"$*\" >&2; }\n"
            "print_error() { printf '%s\\n' \"$*\" >&2; }\n"
            "print_warn() { printf '%s\\n' \"$*\" >&2; }\n"
        )
        self.common_sh = self.root / "common.sh"
        self.common_sh.write_text(preamble + helpers, encoding="utf-8")
        self.youtube_sh = self.root / "youtube-common.sh"
        self.youtube_sh.write_text(YOUTUBE_COMMON_RAW, encoding="utf-8")

    def make_bare_repo(self, name: str, commits: list[dict], default_branch: str = "main") -> tuple[Path, dict[str, str]]:
        origin = self.root / f"repos/{name}.git"
        work = self.root / f"repos/{name}-work"
        origin.mkdir(parents=True, exist_ok=True)
        work.mkdir(parents=True, exist_ok=True)
        run_git(origin, "init", "--bare", "-b", default_branch)
        run_git(work, "init", "-b", default_branch)

        recorded: dict[str, str] = {}
        extra_branches: list[str] = []
        for entry in commits:
            for rel, content in entry.get("files", {}).items():
                fp = work / rel
                fp.parent.mkdir(parents=True, exist_ok=True)
                fp.write_text(content, encoding="utf-8")
            run_git(work, "add", "-A")
            run_git(work, "commit", "-m", entry["message"])
            sha = run_git(work, "rev-parse", "HEAD")
            recorded[entry["id"]] = sha
            for tag in entry.get("annotated_tags", []):
                run_git(work, "tag", "-a", tag, "-m", f"Release {tag}")
            for tag in entry.get("tags", []):
                run_git(work, "tag", tag)
            for branch in entry.get("branches", []):
                run_git(work, "branch", branch, sha)
                extra_branches.append(branch)

        run_git(work, "remote", "add", "origin", f"file://{origin}")
        push_refs = [f"refs/heads/{default_branch}:refs/heads/{default_branch}"]
        for branch in extra_branches:
            push_refs.append(f"refs/heads/{branch}:refs/heads/{branch}")
        run_git(work, "push", "origin", *push_refs, "--tags")
        return origin, recorded

    def run_helper(
        self,
        bash_code: str,
        repo_map: dict[str, Path] | None = None,
        extra_env: dict[str, str] | None = None,
    ) -> subprocess.CompletedProcess:
        env = {
            **os.environ,
            "PATH": f"{self.root / 'bin'}:/usr/bin:/bin",
            "HOME": str(self.root / "home"),
            "TMPDIR": str(self.root / "tmp"),
            "LOGFILE": str(self.root / "logs/helper.log"),
        }
        if repo_map:
            env["GIT_CONFIG_COUNT"] = str(len(repo_map))
            for idx, (remote_url, local_bare) in enumerate(repo_map.items()):
                env[f"GIT_CONFIG_KEY_{idx}"] = f"url.file://{local_bare}.insteadOf"
                env[f"GIT_CONFIG_VALUE_{idx}"] = remote_url
        if extra_env:
            env.update(extra_env)
        script = f'source "{self.common_sh}"\nsource "{self.youtube_sh}"\n{bash_code}\n'
        return subprocess.run(
            ["/bin/bash", "-euo", "pipefail", "-c", script],
            env=env,
            stdin=subprocess.DEVNULL,
            text=True,
            capture_output=True,
            timeout=30,
        )

    def test_youtube_source_guards_and_head_verification(self):
        bare, shas = self.make_bare_repo(
            "yt-source",
            [
                {"id": "c1", "message": "v1.0.0", "files": {"app.txt": "1.0.0\n"}, "annotated_tags": ["v1.0.0"]},
                {"id": "c2", "message": "v1.1.0", "files": {"app.txt": "1.1.0\n"}, "tags": ["v1.1.0"]},
                {"id": "c3", "message": "collision + branch", "files": {"app.txt": "collision\n"}, "branches": ["v1.1.0", "feature-branch"]},
            ],
        )
        repo_map = {"https://github.com/TeamPiped/Piped.git": bare}

        # Reject option injection, floating refs, and untagged branches before cloning
        for bad in ("--upload-pack=evil", "-c", "HEAD", "main", "master", "latest", "feature-branch"):
            with self.subTest(bad=bad):
                dest = self.root / f"yt-bad-{abs(hash(bad))}"
                res = self.run_helper(
                    f'APP_NAME=""\nyoutube_source TeamPiped/Piped "{dest}" "$BAD_REF"',
                    repo_map=repo_map,
                    extra_env={"BAD_REF": bad},
                )
                self.assertNotEqual(res.returncode, 0, f"youtube_source accepted {bad!r}")
                self.assertFalse(dest.exists())

        # Tag with branch collision resolves exact tag commit (c2, NOT c3)
        dest_ok = self.root / "yt-ok"
        res_tag = self.run_helper(
            f'APP_NAME=""\nyoutube_source TeamPiped/Piped "{dest_ok}" "v1.1.0"',
            repo_map=repo_map,
        )
        self.assertEqual(res_tag.returncode, 0, res_tag.stdout + res_tag.stderr)
        self.assertEqual(run_git(dest_ok, "rev-parse", "HEAD"), shas["c2"])
        self.assertEqual((dest_ok / "app.txt").read_text(encoding="utf-8").strip(), "1.1.0")

        # Updating existing shallow clone to older uppercase short SHA resolves c1 cleanly
        res_sha = self.run_helper(
            f'APP_NAME=""\nyoutube_source TeamPiped/Piped "{dest_ok}" "{shas["c1"][:10].upper()}"',
            repo_map=repo_map,
        )
        self.assertEqual(res_sha.returncode, 0, res_sha.stdout + res_sha.stderr)
        self.assertEqual(run_git(dest_ok, "rev-parse", "HEAD"), shas["c1"])

        # Injected HEAD verification mismatch fails closed
        dest_mismatch = self.root / "yt-mismatch"
        res_mismatch = self.run_helper(
            f'APP_NAME=""\nyoutube_source TeamPiped/Piped "{dest_mismatch}" "{shas["c1"]}"',
            repo_map=repo_map,
            extra_env={"AF_GIT_FAULT": "head_mismatch"},
        )
        self.assertNotEqual(res_mismatch.returncode, 0)
        self.assertIn("does not match expected commit", res_mismatch.stderr)


if __name__ == "__main__":
    unittest.main()
