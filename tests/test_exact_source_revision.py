#!/usr/bin/env python3
"""Exact Git source revision selection and verification tests using local Git repos."""
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
from installer_test_helpers import common_functions, read_common_sh_source

ROOT = Path(__file__).resolve().parents[1]
REAL_GIT = shutil.which("git") or "/usr/bin/git"

REBASE_PREFIXES = (
    "/opt",
    "/var",
    "/etc",
    "/srv",
    "/mnt",
    "/run",
    "/install",
    "/tmp",
    "/home",
    "/root",
    "/data",
)
REBASE_PATTERN = re.compile(
    r"(?<![\w/.-])("
    + "|".join(re.escape(prefix) for prefix in REBASE_PREFIXES)
    + r")(?=/|[^\w.-]|$)"
)


def rebase_paths(source: str, root: Path) -> str:
    return REBASE_PATTERN.sub(lambda match: str(root) + match.group(0), source)


def run_git(cwd: Path, *args: str, env: dict[str, str] | None = None) -> str:
    merged_env = {
        **os.environ,
        "GIT_AUTHOR_NAME": "AetherFlow Test",
        "GIT_AUTHOR_EMAIL": "test@aetherflow.invalid",
        "GIT_COMMITTER_NAME": "AetherFlow Test",
        "GIT_COMMITTER_EMAIL": "test@aetherflow.invalid",
        **(env or {}),
    }
    result = subprocess.run(
        [REAL_GIT, *args],
        cwd=str(cwd),
        env=merged_env,
        text=True,
        capture_output=True,
        timeout=30,
    )
    if result.returncode != 0:
        raise AssertionError(
            f"git {' '.join(args)} failed ({result.returncode}): {result.stdout}{result.stderr}"
        )
    return result.stdout.strip()


class ExactSourceRevisionFixture:
    def __init__(self):
        self._tmp = tempfile.TemporaryDirectory(prefix="af-exact-rev-")
        self.root = Path(self._tmp.name)
        for rel in (
            "opt/AetherFlow/packages",
            "var/log/aetherflow",
            "var/backups",
            "var/lib",
            "install",
            "tmp",
            "home",
        ):
            (self.root / rel).mkdir(parents=True, exist_ok=True)

        # Build isolated common.sh with real production helpers + minimal stubs
        source = read_common_sh_source()
        names = re.findall(r"(?m)^([a-zA-Z_][a-zA-Z0-9_-]*)\(\) [({]$", source)
        helpers = rebase_paths(
            common_functions(*(n for n in names if n != "seed_jellyfin_master_user")),
            self.root,
        )
        overrides = r"""
set -euo pipefail
MASTER_USER=test-admin
MASTER_PASS=test-password
LOCK_DIR="$AF_TEST_ROOT/install"
require_root() { :; }
load_master_credentials() { :; }
ensure_node() { :; }
sync_node_global_bins() { :; }
get_base_domain() { printf 'example.test\n'; }
wait_for_service_ready() { :; }
write_lock() { touch "$AF_TEST_ROOT/install/.$1.lock"; INSTALL_COMMITTED=true; }
lock_path() { printf '%s/install/.%s.lock\n' "$AF_TEST_ROOT" "$1"; }
remove_lock() { rm -f "$AF_TEST_ROOT/install/.$1.lock"; }
purge_systemd_unit() { :; }
seed_jellyfin_master_user() { :; }
"""
        (self.root / "opt/AetherFlow/packages/common.sh").write_text(
            helpers + "\n" + overrides, encoding="utf-8"
        )

    def cleanup(self):
        self._tmp.cleanup()


    def make_bare_repo(self, name: str, commits: list[dict], default_branch: str = "main") -> tuple[Path, dict[str, str]]:
        """Create a real local bare Git repository with specified commits, tags, and branches."""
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


    def run_helper(self, bash_code: str, extra_env: dict[str, str] | None = None) -> subprocess.CompletedProcess:
        env = {
            **os.environ,
            "PATH": "/usr/bin:/bin",
            "HOME": str(self.root / "home"),
            "TMPDIR": str(self.root / "tmp"),
            "AF_TEST_ROOT": str(self.root),
            "LOGFILE": str(self.root / "var/log/aetherflow/helper.log"),
        }
        env.pop("AF_TARGET_VERSION", None)
        if extra_env:
            for k, v in extra_env.items():
                if v is None:
                    env.pop(k, None)
                else:
                    env[k] = v
        script = f'source "{self.root}/opt/AetherFlow/packages/common.sh"\n{bash_code}\n'
        return subprocess.run(
            ["/bin/bash", "-euo", "pipefail", "-c", script],
            env=env,
            stdin=subprocess.DEVNULL,
            text=True,
            capture_output=True,
            timeout=30,
        )


class ExactSourceRevisionTests(unittest.TestCase):
    def setUp(self):
        self.fx = ExactSourceRevisionFixture()
        self.addCleanup(self.fx.cleanup)


    def test_git_checkout_version_never_certifies_ancestor_tag_and_handles_exact_tags_and_shas(self):
        repo = self.fx.root / "local-checkout"
        repo.mkdir()
        run_git(repo, "init", "-b", "main")
        (repo / "app.py").write_text("v1.0.0\n", encoding="utf-8")
        run_git(repo, "add", "app.py")
        run_git(repo, "commit", "-m", "release 1.0.0")
        c1 = run_git(repo, "rev-parse", "HEAD")
        run_git(repo, "tag", "-a", "v1.0.0", "-m", "v1.0.0")
        run_git(repo, "tag", "-a", "latest", "-m", "latest alias")

        # 1. Exact commit with both 'latest' and 'v1.0.0': explicit target selects v1.0.0
        res_exact = self.fx.run_helper(
            f'git_checkout_version "{repo}"',
            extra_env={"AF_TARGET_VERSION": "1.0.0"},
        )
        self.assertEqual(res_exact.returncode, 0, res_exact.stderr)
        self.assertEqual(res_exact.stdout.strip(), "v1.0.0")

        # 2. Explicit commit SHA target on a tagged commit returns full SHA (matching commit_app_versions)
        res_sha = self.fx.run_helper(
            f'ver="$(git_checkout_version "{repo}")"\n'
            f'queue_app_version "{self.fx.root}/opt/.af-version" "$ver"\n'
            f'commit_app_versions\n'
            f'printf "%s\\n" "$ver"',
            extra_env={"AF_TARGET_VERSION": c1[:12]},
        )
        self.assertEqual(res_sha.returncode, 0, res_sha.stderr)
        self.assertEqual(res_sha.stdout.strip(), c1)
        self.assertEqual((self.fx.root / "opt/.af-version").read_text(encoding="utf-8").strip(), c1)

        # 3. Untagged commit ahead of v1.0.0: must return c2 SHA, NEVER ancestor tag v1.0.0
        (repo / "app.py").write_text("untagged-main\n", encoding="utf-8")
        run_git(repo, "commit", "-am", "untagged ahead")
        c2 = run_git(repo, "rev-parse", "HEAD")

        res_untagged = self.fx.run_helper(f'git_checkout_version "{repo}"')
        self.assertEqual(res_untagged.returncode, 0, res_untagged.stderr)
        self.assertEqual(res_untagged.stdout.strip(), c2)
        self.assertNotEqual(res_untagged.stdout.strip(), "v1.0.0")

        # 4. Ancestor tag cannot satisfy AF_TARGET_VERSION=1.0.0 in commit_app_versions
        res_ancestor_fail = self.fx.run_helper(
            f'ver="$(git_checkout_version "{repo}")"\n'
            f'queue_app_version "{self.fx.root}/opt/ancestor/.af-version" "$ver"\n'
            f'commit_app_versions',
            extra_env={"AF_TARGET_VERSION": "1.0.0"},
        )
        self.assertNotEqual(res_ancestor_fail.returncode, 0)
        self.assertFalse((self.fx.root / "opt/ancestor/.af-version").exists())

    def test_git_stage_exact_revision_resolves_annotated_lightweight_collision_and_rejects_bad_targets(self):
        bare, shas = self.fx.make_bare_repo(
            "helper-fixture",
            [
                {"id": "c1", "message": "v1.0.0", "files": {"app.txt": "1.0.0\n"}, "annotated_tags": ["v1.0.0"]},
                {"id": "c2", "message": "v1.1.0", "files": {"app.txt": "1.1.0\n"}, "tags": ["v1.1.0"]},
                {"id": "c3", "message": "rc", "files": {"app.txt": "2.0.0-rc1\n"}, "annotated_tags": ["v2.0.0-rc1"]},
                {
                    "id": "c4",
                    "message": "untagged main + branch colliding with v1.1.0",
                    "files": {"app.txt": "untagged-main\n"},
                    "branches": ["v1.1.0"],
                },
            ],
        )
        url = f"file://{bare}"

        # Unpinned: selects highest stable tag v1.1.0 -> c2 (ignores prerelease c3, branch collision c4, untagged main c4)
        b_latest = self.fx.root / "stage-latest"
        b_latest.mkdir()
        res = self.fx.run_helper(
            f'git_stage_exact_revision "{url}" "{b_latest}" ""\n'
            'printf "%s|%s|%s\\n" "$AF_STAGED_GIT_VERSION" "$AF_STAGED_GIT_REF" "$AF_STAGED_GIT_COMMIT"'
        )
        self.assertEqual(res.returncode, 0, res.stderr)
        self.assertEqual(res.stdout.strip(), f"v1.1.0|refs/tags/v1.1.0|{shas['c2']}")
        self.assertEqual(run_git(b_latest, "rev-parse", "HEAD"), shas["c2"])
        self.assertEqual((b_latest / "app.txt").read_text(encoding="utf-8").strip(), "1.1.0")

        # Explicit unprefixed target 1.0.0 resolves annotated tag v1.0.0^{} -> c1
        b_ann = self.fx.root / "stage-ann"
        b_ann.mkdir()
        res_ann = self.fx.run_helper(
            f'git_stage_exact_revision "{url}" "{b_ann}" "1.0.0"\n'
            'printf "%s|%s\\n" "$AF_STAGED_GIT_VERSION" "$AF_STAGED_GIT_COMMIT"'
        )
        self.assertEqual(res_ann.returncode, 0, res_ann.stderr)
        self.assertEqual(res_ann.stdout.strip(), f"v1.0.0|{shas['c1']}")
        self.assertEqual(run_git(b_ann, "rev-parse", "HEAD"), shas["c1"])

        # Explicit prerelease target 2.0.0-rc1 resolves annotated tag -> c3
        b_rc = self.fx.root / "stage-rc"
        b_rc.mkdir()
        res_rc = self.fx.run_helper(
            f'git_stage_exact_revision "{url}" "{b_rc}" "2.0.0-rc1"\n'
            'printf "%s|%s\\n" "$AF_STAGED_GIT_VERSION" "$AF_STAGED_GIT_COMMIT"'
        )
        self.assertEqual(res_rc.returncode, 0, res_rc.stderr)
        self.assertEqual(res_rc.stdout.strip(), f"v2.0.0-rc1|{shas['c3']}")

        # Explicit commit SHA target resolves exact commit -> c4
        b_sha = self.fx.root / "stage-sha"
        b_sha.mkdir()
        res_sha = self.fx.run_helper(
            f'git_stage_exact_revision "{url}" "{b_sha}" "{shas["c4"][:12]}"\n'
            'printf "%s|%s\\n" "$AF_STAGED_GIT_VERSION" "$AF_STAGED_GIT_COMMIT"'
        )
        self.assertEqual(res_sha.returncode, 0, res_sha.stderr)
        self.assertEqual(res_sha.stdout.strip(), f"{shas['c4']}|{shas['c4']}")
        self.assertEqual(run_git(b_sha, "rev-parse", "HEAD"), shas["c4"])

        # Invalid & missing targets all fail closed
        for bad_target in ("latest", "main", "HEAD", "--upload-pack=evil", "../escape", "v1.0.0;id", "   ", "9.9.9", "deadbeefdeadbeef"):
            with self.subTest(bad_target=bad_target):
                b_bad = self.fx.root / f"stage-bad-{abs(hash(bad_target))}"
                b_bad.mkdir()
                res_bad = self.fx.run_helper(
                    f'git_stage_exact_revision "{url}" "{b_bad}" "$BAD_TARGET"',
                    extra_env={"BAD_TARGET": bad_target},
                )
                self.assertNotEqual(res_bad.returncode, 0, f"Expected failure for {bad_target!r}")

        # Ambiguous alias tags pointing to different commits fail closed
        amb_bare, _ = self.fx.make_bare_repo(
            "ambiguous-tags",
            [
                {"id": "a1", "message": "v1.5.0", "files": {"app.txt": "a1\n"}, "tags": ["v1.5.0"]},
                {"id": "a2", "message": "V1.5.0", "files": {"app.txt": "a2\n"}, "tags": ["V1.5.0"]},
            ],
        )
        b_amb = self.fx.root / "stage-amb"
        b_amb.mkdir()
        res_amb = self.fx.run_helper(f'git_stage_exact_revision "file://{amb_bare}" "{b_amb}" "1.5.0"')
        self.assertNotEqual(res_amb.returncode, 0)

        # Repository with zero stable tags fails closed on unpinned install
        notag_bare, _ = self.fx.make_bare_repo(
            "no-stable-tags",
            [
                {"id": "n1", "message": "rc only", "files": {"app.txt": "rc\n"}, "tags": ["v1.0.0-rc1"]},
            ],
        )
        b_notag = self.fx.root / "stage-notag"
        b_notag.mkdir()
        res_notag = self.fx.run_helper(f'git_stage_exact_revision "file://{notag_bare}" "{b_notag}" ""')
        self.assertNotEqual(res_notag.returncode, 0)

    def test_all_digit_short_sha_matches_full_commit_while_calver_prefix_is_rejected(self):
        full_sha = "727933964666a1b2c3d4e5f60718293a4b5c6d7e"
        short_sha = full_sha[:12]

        # 1. All-digit 12-char short SHA matches a full 40-char commit SHA in commit_app_versions.
        ver_file = self.fx.root / "opt/all-digit-sha/.af-version"
        ver_file.parent.mkdir(parents=True, exist_ok=True)
        res_ok = self.fx.run_helper(
            f'queue_app_version "{ver_file}" "{full_sha}"\n'
            'commit_app_versions\n',
            extra_env={"AF_TARGET_VERSION": short_sha},
        )
        self.assertEqual(res_ok.returncode, 0, res_ok.stderr)
        self.assertEqual(ver_file.read_text(encoding="utf-8").strip(), full_sha)

        # 2. All-digit 8-char CalVer prefix must NEVER prefix-match a different numeric version.
        calver_file = self.fx.root / "opt/calver-reject/.af-version"
        calver_file.parent.mkdir(parents=True, exist_ok=True)
        res_calver = self.fx.run_helper(
            f'queue_app_version "{calver_file}" "202612241"\n'
            'commit_app_versions\n',
            extra_env={"AF_TARGET_VERSION": "20261224"},
        )
        self.assertNotEqual(res_calver.returncode, 0)
        self.assertFalse(calver_file.exists())

        # 3. git_checkout_version resolves an all-digit 12-char short SHA on a tagged commit.
        stub_bin = self.fx.root / "stub-git-bin"
        stub_bin.mkdir(parents=True, exist_ok=True)
        stub_git = stub_bin / "git"
        stub_git.write_text(
            "#!/usr/bin/env bash\n"
            "if [[ \"$*\" == *\"tag --points-at HEAD\"* ]]; then\n"
            "  printf 'v1.0.0\\nlatest\\n'\n"
            "elif [[ \"$*\" == *\"rev-parse --verify HEAD\"* ]]; then\n"
            f"  printf '{full_sha}\\n'\n"
            "elif [[ \"$*\" == *\"describe --tags --exact-match HEAD\"* ]]; then\n"
            "  printf 'latest\\n'\n"
            "else\n"
            "  exit 1\n"
            "fi\n",
            encoding="utf-8",
        )
        stub_git.chmod(0o755)
        res_checkout = self.fx.run_helper(
            f'PATH="{stub_bin}:$PATH" git_checkout_version "{self.fx.root}"',
            extra_env={"AF_TARGET_VERSION": short_sha},
        )
        self.assertEqual(res_checkout.returncode, 0, res_checkout.stderr)
        self.assertEqual(res_checkout.stdout.strip(), full_sha)


if __name__ == "__main__":
    unittest.main()
