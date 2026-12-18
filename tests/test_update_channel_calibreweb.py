"""Tests for Calibre-Web Stable and Nightly (master branch) update channels."""

import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
from installer_test_helpers import ROOT, replace_paths_once, stage_common_sh_into


INSTALLER = ROOT / "packages/package/install/installpackage-calibreweb"
REPO_URL = "https://github.com/janeczku/calibre-web.git"


MOCK_BIN = r"""#!/usr/bin/python3
import os, pathlib, shutil, subprocess, sys

root = pathlib.Path(os.environ["TEST_ROOT"])
command = pathlib.Path(sys.argv[0]).name
args = sys.argv[1:]

with (root / "commands.log").open("a", encoding="utf-8") as fh:
    fh.write(f"{command} {' '.join(args)}\n")

if command == "python3":
    if len(args) >= 3 and args[0] == "-m" and args[1] == "venv":
        venv = pathlib.Path(args[2])
        bin_dir = venv / "bin"
        bin_dir.mkdir(parents=True, exist_ok=True)
        for name in ("python", "pip"):
            dst = bin_dir / name
            dst.write_text("#!/bin/sh\nexit 0\n", encoding="utf-8")
            dst.chmod(0o755)
        sys.exit(0)
    sys.exit(subprocess.run(["/usr/bin/python3", *args]).returncode)
elif command == "apt-get":
    sys.exit(0)
elif command in ("id", "useradd", "chown", "sleep", "pkill"):
    sys.exit(0)
elif command == "systemctl":
    if args and args[0] == "is-active":
        sys.exit(0 if (root / ".svc-calibreweb").exists() else 3)
    elif args and args[0] == "is-enabled":
        sys.exit(0 if (root / ".svc-calibreweb").exists() else 1)
    elif args and args[0] in ("start", "restart", "enable"):
        (root / ".svc-calibreweb").touch()
    elif args and args[0] == "stop":
        (root / ".svc-calibreweb").unlink(missing_ok=True)
    elif args and args[0] == "show":
        active = (root / ".svc-calibreweb").exists()
        print(f"LoadState=loaded\nActiveState={'active' if active else 'inactive'}\nMainPID={6161 if active else 0}\nSubState={'running' if active else 'dead'}")
    sys.exit(0)
elif command == "curl":
    if any("http_code" in a for a in args):
        print("200")
    else:
        print("OK")
    sys.exit(0)
sys.exit(0)
"""


class CalibreWebUpdateChannelTests(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory(prefix="af-chan-calibreweb-")
        self.addCleanup(self.tmp.cleanup)
        self.root = Path(self.tmp.name)
        for rel in ("opt", "var/lib", "var/backups", "var/log/aetherflow", "etc/systemd/system", "install", "run/lock", "tmp"):
            (self.root / rel).mkdir(parents=True, exist_ok=True)
        self.bin_dir = self.root / "bin"
        self.bin_dir.mkdir()
        for tool in ("python3", "apt-get", "id", "useradd", "chown", "sleep", "pkill", "systemctl", "curl"):
            p = self.bin_dir / tool
            p.write_text(MOCK_BIN, encoding="utf-8")
            p.chmod(0o755)

        # Build local git repo: master has tag 0.6.28 plus two newer master commits.
        self.repo = self.root / "upstream-calibreweb"
        self.repo.mkdir()
        self._git(self.repo, "init", "-b", "master")
        (self.repo / "cps.py").write_text("#!/usr/bin/env python3\n# stable\n", encoding="utf-8")
        (self.repo / "cps").mkdir()
        (self.repo / "cps/constants.py").write_text("STABLE_VERSION = '0.6.28'\n", encoding="utf-8")
        (self.repo / "requirements.txt").write_text("Flask\n", encoding="utf-8")
        self._git(self.repo, "add", ".")
        self._git(self.repo, "commit", "-m", "release 0.6.28")
        self._git(self.repo, "tag", "0.6.28")
        self.stable_sha = self._git(self.repo, "rev-parse", "HEAD")

        (self.repo / "cps.py").write_text("#!/usr/bin/env python3\n# master-1\n", encoding="utf-8")
        self._git(self.repo, "add", ".")
        self._git(self.repo, "commit", "-m", "master commit 1")
        self.master_sha_1 = self._git(self.repo, "rev-parse", "HEAD")

        (self.repo / "cps.py").write_text("#!/usr/bin/env python3\n# master-2\n", encoding="utf-8")
        self._git(self.repo, "add", ".")
        self._git(self.repo, "commit", "-m", "master commit 2")
        self.master_sha_2 = self._git(self.repo, "rev-parse", "HEAD")

        common_sh = stage_common_sh_into(self.root / "packages")
        replacements = [
            ("/var/backups", str(self.root / "var/backups")),
            ("/var/lib", str(self.root / "var/lib")),
            ("/var/log", str(self.root / "var/log")),
            ("/etc/systemd/system", str(self.root / "etc/systemd/system")),
            ("/opt/", str(self.root / "opt") + "/"),
            ("/run/lock", str(self.root / "run/lock")),
            (" /install", " " + str(self.root / "install")),
            (" /opt ", " " + str(self.root / "opt") + " "),
        ]
        state_lib = self.root / "packages/lib/state_downloads.sh"
        state_lib.write_text(replace_paths_once(state_lib.read_text(encoding="utf-8"), replacements), encoding="utf-8")
        common_sh.write_text(
            common_sh.read_text(encoding="utf-8")
            + f'\nexport PATH="{self.bin_dir}:$PATH"\n'
            + 'require_root() { :; }\n'
            + 'af_wait_local_web_services() { printf "%s\\n" "$1"; return 0; }\n',
            encoding="utf-8",
        )
        inst_dst = self.root / "packages/package/install/installpackage-calibreweb"
        inst_dst.parent.mkdir(parents=True, exist_ok=True)
        inst_dst.write_text(replace_paths_once(INSTALLER.read_text(encoding="utf-8"), replacements), encoding="utf-8")
        inst_dst.chmod(0o755)
        self.installer_path = inst_dst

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
                "LOGFILE": str(self.root / "var/log/aetherflow/install-calibreweb.log"),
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
        self.assertEqual((self.root / "opt/calibre-web/.af-version").read_text().strip(), "0.6.28")
        self.assertEqual(self._git(self.root / "opt/calibre-web", "rev-parse", "HEAD"), self.stable_sha)
        # Reclaimed app tree is not group/world writable (in-app updater fails closed).
        self.assertEqual((self.root / "opt/calibre-web/cps.py").stat().st_mode & 0o022, 0)

    def test_nightly_without_target_resolves_master_head(self):
        res = self._run(AF_UPDATE_CHANNEL="nightly", AF_VERSION_SCHEME="commit")
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        self.assertEqual((self.root / "opt/calibre-web/.af-version").read_text().strip(), self.master_sha_2)
        self.assertEqual(self._git(self.root / "opt/calibre-web", "rev-parse", "HEAD"), self.master_sha_2)
        self.assertTrue((self.root / "opt/calibre-web/.git").is_dir())
        self.assertEqual((self.root / "opt/calibre-web/cps.py").stat().st_mode & 0o022, 0)

    def test_nightly_with_exact_target_and_channel_switching(self):
        self.assertEqual(self._run().returncode, 0)

        # Stable -> Nightly without AF_CHANNEL_SWITCH=1 fails closed.
        blocked = self._run(
            AF_UPDATE_CHANNEL="nightly",
            AF_VERSION_SCHEME="commit",
            AF_TARGET_VERSION=self.master_sha_1,
        )
        self.assertNotEqual(blocked.returncode, 0)
        self.assertEqual((self.root / "opt/calibre-web/.af-version").read_text().strip(), "0.6.28")

        # Stable -> Nightly with AF_CHANNEL_SWITCH=1 pins master_sha_1.
        switched = self._run(
            AF_UPDATE_CHANNEL="nightly",
            AF_VERSION_SCHEME="commit",
            AF_CHANNEL_SWITCH="1",
            AF_TARGET_VERSION=self.master_sha_1,
        )
        self.assertEqual(switched.returncode, 0, switched.stdout + switched.stderr)
        self.assertEqual((self.root / "opt/calibre-web/.af-version").read_text().strip(), self.master_sha_1)
        self.assertIn("master-1", (self.root / "opt/calibre-web/cps.py").read_text(encoding="utf-8"))

        # Nightly -> Nightly update succeeds without AF_CHANNEL_SWITCH.
        updated = self._run(
            AF_UPDATE_CHANNEL="nightly",
            AF_VERSION_SCHEME="commit",
            AF_CHANNEL_SWITCH="0",
            AF_TARGET_VERSION=self.master_sha_2,
        )
        self.assertEqual(updated.returncode, 0, updated.stdout + updated.stderr)
        self.assertEqual((self.root / "opt/calibre-web/.af-version").read_text().strip(), self.master_sha_2)

        # Nightly -> Stable with AF_CHANNEL_SWITCH=1 returns to 0.6.28.
        back = self._run(
            AF_UPDATE_CHANNEL="stable",
            AF_VERSION_SCHEME="commit",
            AF_CHANNEL_SWITCH="1",
        )
        self.assertEqual(back.returncode, 0, back.stdout + back.stderr)
        self.assertEqual((self.root / "opt/calibre-web/.af-version").read_text().strip(), "0.6.28")

    def test_fail_closed_bad_channel_and_bad_version(self):
        self.assertNotEqual(self._run(AF_UPDATE_CHANNEL="invalid").returncode, 0)
        for bad_target in ("0.6.28", "v0.6.28", "master", "1234567", "not-a-sha", "0" * 40):
            with self.subTest(bad_target=bad_target):
                res = self._run(
                    AF_UPDATE_CHANNEL="nightly",
                    AF_VERSION_SCHEME="commit",
                    AF_TARGET_VERSION=bad_target,
                )
                self.assertNotEqual(res.returncode, 0)


if __name__ == "__main__":
    unittest.main()
