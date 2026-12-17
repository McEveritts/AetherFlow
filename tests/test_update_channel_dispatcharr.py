"""Tests for Dispatcharr Stable and Nightly (dev branch) update channels."""

import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
from installer_test_helpers import ROOT, replace_paths_once, stage_common_sh_into


INSTALLER = ROOT / "packages/package/install/installpackage-dispatcharr"
REPO_URL = "https://github.com/Dispatcharr/Dispatcharr.git"


MOCK_BIN = r"""#!/usr/bin/python3
import json, os, pathlib, shutil, subprocess, sys

root = pathlib.Path(os.environ["TEST_ROOT"])
command = pathlib.Path(sys.argv[0]).name
args = sys.argv[1:]

with (root / "commands.log").open("a", encoding="utf-8") as fh:
    fh.write(f"{command} {' '.join(args)}\n")

if command == "python3.13":
    if args[:2] == ["-m", "venv"]:
        venv = pathlib.Path(args[-1])
        (venv / "bin").mkdir(parents=True, exist_ok=True)
        for name in ("python", "pip"):
            shutil.copyfile(__file__, venv / "bin" / name)
            (venv / "bin" / name).chmod(0o755)
        (venv / "bin/daphne").write_text("#!/bin/sh\nexit 0\n", encoding="utf-8")
        (venv / "bin/daphne").chmod(0o755)
        sys.exit(0)
    if args and args[0] == "-c":
        sys.exit(0)
    sys.exit(0)
elif command == "pip":
    sys.exit(0)
elif command == "python":
    if args[:2] == ["manage.py", "collectstatic"]:
        static = root / "opt/dispatcharr/static"
        static.mkdir(parents=True, exist_ok=True)
        (static / "ok").write_text("ok\n", encoding="utf-8")
    sys.exit(0)
elif command == "npm":
    if args == ["run", "build"]:
        dist = pathlib.Path.cwd() / "dist"
        dist.mkdir(parents=True, exist_ok=True)
        (dist / "index.html").write_text("<html></html>\n", encoding="utf-8")
    sys.exit(0)
elif command == "su":
    if args[:2] == ["-", "postgres"]:
        if "pg_dump" in args[-1]:
            print("-- dump")
        sys.exit(0)
    if "-c" in args:
        idx = args.index("-c")
        sys.exit(subprocess.run(["bash", "-ec", args[idx + 1]]).returncode)
    sys.exit(0)
elif command == "runuser":
    if "pg_dump" in args:
        print("-- dump")
    sys.exit(0)
elif command == "systemctl":
    units = [a for a in args[1:] if a.endswith(".service")]
    if args and args[0] == "is-active":
        up = units and (root / f".svc-{units[0]}").exists()
        sys.exit(0 if up else 3)
    elif args and args[0] in ("start", "restart", "enable"):
        for u in units:
            (root / f".svc-{u}").touch()
    elif args and args[0] == "stop":
        for u in units:
            (root / f".svc-{u}").unlink(missing_ok=True)
    elif args and args[0] == "show":
        up = units and (root / f".svc-{units[0]}").exists()
        print(f"LoadState=loaded\nActiveState={'active' if up else 'inactive'}\nMainPID={7171 if up else 0}\nSubState={'running' if up else 'dead'}")
    sys.exit(0)
elif command == "curl":
    url = next((a for a in args if a.startswith("http://") or a.startswith("https://")), "")
    if "api.github.com/repos/Dispatcharr/Dispatcharr/releases/latest" in url:
        print(json.dumps({"tag_name": os.environ.get("TEST_STABLE_TAG", "v0.34.1")}))
        sys.exit(0)
    if "/api/core/version/" in url:
        print(json.dumps({"version": "0.34.1", "timestamp": None}))
        sys.exit(0)
    sys.exit(0)
elif command in ("apt-get", "chown", "id", "useradd", "sleep"):
    sys.exit(0)
sys.exit(0)
"""


class DispatcharrUpdateChannelTests(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory(prefix="af-chan-dispatcharr-")
        self.addCleanup(self.tmp.cleanup)
        self.root = Path(self.tmp.name)
        for rel in ("opt", "var/lib", "var/log/aetherflow", "etc/systemd/system", "install", "tmp"):
            (self.root / rel).mkdir(parents=True, exist_ok=True)
        self.bin_dir = self.root / "bin"
        self.bin_dir.mkdir()
        for tool in ("python3.13", "npm", "su", "runuser", "systemctl", "curl", "apt-get", "chown", "id", "useradd", "sleep"):
            p = self.bin_dir / tool
            p.write_text(MOCK_BIN, encoding="utf-8")
            p.chmod(0o755)

        # Build local git repo: main (tag v0.34.1) and dev (two commits keeping version.py = '0.34.1').
        self.repo = self.root / "upstream-dispatcharr"
        self.repo.mkdir()
        self._git(self.repo, "init", "-b", "main")
        self._populate_repo("stable-main")
        self._git(self.repo, "add", ".")
        self._git(self.repo, "commit", "-m", "release v0.34.1")
        self._git(self.repo, "tag", "v0.34.1")
        self.stable_sha = self._git(self.repo, "rev-parse", "HEAD")

        self._git(self.repo, "checkout", "-b", "dev")
        self._populate_repo("dev-1")
        self._git(self.repo, "add", ".")
        self._git(self.repo, "commit", "-m", "dev commit 1")
        self.dev_sha_1 = self._git(self.repo, "rev-parse", "HEAD")

        self._populate_repo("dev-2")
        self._git(self.repo, "add", ".")
        self._git(self.repo, "commit", "-m", "dev commit 2")
        self.dev_sha_2 = self._git(self.repo, "rev-parse", "HEAD")

        common_sh = stage_common_sh_into(self.root / "packages")
        replacements = [
            ("/opt/", str(self.root / "opt") + "/"),
            ("/etc/", str(self.root / "etc") + "/"),
            ("/var/", str(self.root / "var") + "/"),
            ("/data", str(self.root / "data")),
            (" /install", " " + str(self.root / "install")),
        ]
        common_sh.write_text(
            common_sh.read_text(encoding="utf-8")
            + f'\nexport PATH="{self.bin_dir}:$PATH"\n'
            + 'require_root() { :; }\n'
            + 'ensure_node() { :; }\n'
            + 'MASTER_USER=admin; MASTER_PASS=secret\n'
            + 'backup_postgresql_database() { touch "$1/.af-database-ready"; }\n'
            + 'restore_postgresql_database() { return 0; }\n'
            + 'af_wait_local_web_services() { printf "%s\\n" "$1"; return 0; }\n',
            encoding="utf-8",
        )
        inst_dst = self.root / "packages/package/install/installpackage-dispatcharr"
        inst_dst.parent.mkdir(parents=True, exist_ok=True)
        inst_dst.write_text(replace_paths_once(INSTALLER.read_text(encoding="utf-8"), replacements), encoding="utf-8")
        inst_dst.chmod(0o755)
        self.installer_path = inst_dst

    def _populate_repo(self, marker):
        for rel, content in (
            ("version.py", "__version__ = '0.34.1'\n__timestamp__ = None\n"),
            ("pyproject.toml", '[project]\nname = "dispatcharr"\n'),
            ("manage.py", "#!/usr/bin/env python3\n"),
            ("frontend/package.json", '{"name":"dispatcharr-ui"}\n'),
            ("marker.txt", f"{marker}\n"),
        ):
            p = self.repo / rel
            p.parent.mkdir(parents=True, exist_ok=True)
            p.write_text(content, encoding="utf-8")

    def _git(self, cwd, *args):
        env = {
            **os.environ,
            "GIT_AUTHOR_NAME": "Test",
            "GIT_AUTHOR_EMAIL": "test@example.com",
            "GIT_COMMITTER_NAME": "Test",
            "GIT_COMMITTER_EMAIL": "test@example.com",
        }
        res = subprocess.run(["git", "-C", str(cwd), *args], env=env, text=True, capture_output=True, timeout=15)
        self.assertEqual(res.returncode, 0, res.stderr)
        return res.stdout.strip()

    def _run(self, **env_overrides):
        env = {k: v for k, v in os.environ.items() if not k.startswith(("AF_", "AETHERFLOW_"))}
        env.update(
            {
                "PATH": f"{self.bin_dir}:/usr/bin:/bin",
                "TEST_ROOT": str(self.root),
                "LOCK_DIR": str(self.root / "install"),
                "LOGFILE": str(self.root / "var/log/aetherflow/install-dispatcharr.log"),
                "AETHERFLOW_SKIP_ENV_FILES": "1",
                "TMPDIR": str(self.root / "tmp"),
                "GIT_CONFIG_NOSYSTEM": "1",
                "GIT_CONFIG_GLOBAL": os.devnull,
                "GIT_CONFIG_COUNT": "1",
                "GIT_CONFIG_KEY_0": f"url.file://{self.repo}.insteadOf",
                "GIT_CONFIG_VALUE_0": REPO_URL,
            }
        )
        for k, v in env_overrides.items():
            if v is None:
                env.pop(k, None)
            else:
                env[k] = v
        return subprocess.run(["bash", str(self.installer_path)], env=env, text=True, capture_output=True, timeout=30)

    def test_stable_install_unchanged(self):
        res = self._run()
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        self.assertEqual((self.root / "opt/dispatcharr/.af-version").read_text().strip(), "0.34.1")
        self.assertEqual(self._git(self.root / "opt/dispatcharr", "rev-parse", "HEAD"), self.stable_sha)

    def test_nightly_without_target_resolves_dev_head_and_writes_sha_receipt(self):
        res = self._run(AF_UPDATE_CHANNEL="nightly", AF_VERSION_SCHEME="commit")
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        self.assertEqual((self.root / "opt/dispatcharr/.af-version").read_text().strip(), self.dev_sha_2)
        self.assertEqual(self._git(self.root / "opt/dispatcharr", "rev-parse", "HEAD"), self.dev_sha_2)
        # version.py remains 0.34.1 on dev, while .af-version and .git record the exact 40-hex commit.
        self.assertIn("0.34.1", (self.root / "opt/dispatcharr/version.py").read_text(encoding="utf-8"))

    def test_nightly_with_exact_target_and_channel_switching(self):
        self.assertEqual(self._run().returncode, 0)

        # Stable -> Nightly without AF_CHANNEL_SWITCH=1 fails closed.
        blocked = self._run(
            AF_UPDATE_CHANNEL="nightly",
            AF_VERSION_SCHEME="commit",
            AF_TARGET_VERSION=self.dev_sha_1,
        )
        self.assertNotEqual(blocked.returncode, 0)
        self.assertEqual((self.root / "opt/dispatcharr/.af-version").read_text().strip(), "0.34.1")

        # Stable -> Nightly with AF_CHANNEL_SWITCH=1 pins exact dev_sha_1.
        switched = self._run(
            AF_UPDATE_CHANNEL="nightly",
            AF_VERSION_SCHEME="commit",
            AF_CHANNEL_SWITCH="1",
            AF_TARGET_VERSION=self.dev_sha_1,
        )
        self.assertEqual(switched.returncode, 0, switched.stdout + switched.stderr)
        self.assertEqual((self.root / "opt/dispatcharr/.af-version").read_text().strip(), self.dev_sha_1)
        self.assertEqual((self.root / "opt/dispatcharr/marker.txt").read_text().strip(), "dev-1")

        # Nightly -> Nightly update succeeds without AF_CHANNEL_SWITCH.
        updated = self._run(
            AF_UPDATE_CHANNEL="nightly",
            AF_VERSION_SCHEME="commit",
            AF_CHANNEL_SWITCH="0",
            AF_TARGET_VERSION=self.dev_sha_2,
        )
        self.assertEqual(updated.returncode, 0, updated.stdout + updated.stderr)
        self.assertEqual((self.root / "opt/dispatcharr/.af-version").read_text().strip(), self.dev_sha_2)

        # Nightly -> Stable with AF_CHANNEL_SWITCH=1 returns to 0.34.1.
        back = self._run(
            AF_UPDATE_CHANNEL="stable",
            AF_VERSION_SCHEME="commit",
            AF_CHANNEL_SWITCH="1",
        )
        self.assertEqual(back.returncode, 0, back.stdout + back.stderr)
        self.assertEqual((self.root / "opt/dispatcharr/.af-version").read_text().strip(), "0.34.1")

    def test_fail_closed_bad_channel_bad_version_and_no_fallback_on_nightly(self):
        self.assertNotEqual(self._run(AF_UPDATE_CHANNEL="edge").returncode, 0)
        for bad_target in ("v0.34.1", "0.34.1", "dev", "1234567", "not-a-sha", "0" * 40):
            with self.subTest(bad_target=bad_target):
                res = self._run(
                    AF_UPDATE_CHANNEL="nightly",
                    AF_VERSION_SCHEME="commit",
                    AF_ALLOW_RELEASE_FALLBACK="1",
                    AF_TARGET_VERSION=bad_target,
                )
                self.assertNotEqual(res.returncode, 0)

        # Missing dev branch must fail closed even when AF_ALLOW_RELEASE_FALLBACK=1.
        self._git(self.repo, "checkout", "main")
        self._git(self.repo, "branch", "-D", "dev")
        missing = self._run(
            AF_UPDATE_CHANNEL="nightly",
            AF_VERSION_SCHEME="commit",
            AF_ALLOW_RELEASE_FALLBACK="1",
        )
        self.assertNotEqual(missing.returncode, 0)


if __name__ == "__main__":
    unittest.main()
