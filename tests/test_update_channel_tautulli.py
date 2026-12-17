"""Tests for Tautulli Stable and Nightly (nightly branch) update channels."""

import configparser
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
from installer_test_helpers import ROOT, replace_paths_once, stage_common_sh_into


INSTALLER = ROOT / "packages/package/install/installpackage-tautulli"
REPO_URL = "https://github.com/Tautulli/Tautulli.git"


MOCK_BIN = r"""#!/usr/bin/python3
import os, pathlib, sys

root = pathlib.Path(os.environ["TEST_ROOT"])
command = pathlib.Path(sys.argv[0]).name
args = sys.argv[1:]

with (root / "commands.log").open("a", encoding="utf-8") as fh:
    fh.write(f"{command} {' '.join(args)}\n")

if command == "apt-get":
    sys.exit(0)
elif command == "id":
    sys.exit(0)
elif command in ("useradd", "chown", "sleep"):
    sys.exit(0)
elif command == "systemctl":
    if args and args[0] == "is-active":
        sys.exit(0 if (root / ".svc-tautulli").exists() else 3)
    elif args and args[0] == "is-enabled":
        sys.exit(0 if (root / ".svc-tautulli").exists() else 1)
    elif args and args[0] in ("start", "restart", "enable"):
        (root / ".svc-tautulli").touch()
    elif args and args[0] == "stop":
        (root / ".svc-tautulli").unlink(missing_ok=True)
    elif args and args[0] == "show":
        active = (root / ".svc-tautulli").exists()
        print(f"LoadState=loaded\nActiveState={'active' if active else 'inactive'}\nMainPID={5151 if active else 0}\nSubState={'running' if active else 'dead'}")
    sys.exit(0)
elif command == "curl":
    if any("http_code" in a for a in args):
        print("200")
    else:
        print("OK")
    sys.exit(0)
sys.exit(0)
"""


class TautulliUpdateChannelTests(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory(prefix="af-chan-tautulli-")
        self.addCleanup(self.tmp.cleanup)
        self.root = Path(self.tmp.name)
        for rel in ("opt", "var/lib", "var/backups", "var/log/aetherflow", "etc/systemd/system", "install", "run/lock", "tmp"):
            (self.root / rel).mkdir(parents=True, exist_ok=True)
        self.bin_dir = self.root / "bin"
        self.bin_dir.mkdir()
        for tool in ("apt-get", "id", "useradd", "chown", "sleep", "systemctl", "curl"):
            p = self.bin_dir / tool
            p.write_text(MOCK_BIN, encoding="utf-8")
            p.chmod(0o755)

        # Build local git repo with master (tag v2.19.2) and nightly (two commits).
        self.repo = self.root / "upstream-tautulli"
        self.repo.mkdir()
        self._git(self.repo, "init", "-b", "master")
        (self.repo / "Tautulli.py").write_text("#!/usr/bin/env python3\n# stable\n", encoding="utf-8")
        self._git(self.repo, "add", ".")
        self._git(self.repo, "commit", "-m", "release v2.19.2")
        self._git(self.repo, "tag", "v2.19.2")
        self.stable_sha = self._git(self.repo, "rev-parse", "HEAD")

        self._git(self.repo, "checkout", "-b", "nightly")
        (self.repo / "Tautulli.py").write_text("#!/usr/bin/env python3\n# nightly-1\n", encoding="utf-8")
        self._git(self.repo, "add", ".")
        self._git(self.repo, "commit", "-m", "nightly commit 1")
        self.nightly_sha_1 = self._git(self.repo, "rev-parse", "HEAD")

        (self.repo / "Tautulli.py").write_text("#!/usr/bin/env python3\n# nightly-2\n", encoding="utf-8")
        self._git(self.repo, "add", ".")
        self._git(self.repo, "commit", "-m", "nightly commit 2")
        self.nightly_sha_2 = self._git(self.repo, "rev-parse", "HEAD")

        common_sh = stage_common_sh_into(self.root / "packages")
        replacements = [
            ("/var/backups", str(self.root / "var/backups")),
            ("/var/lib", str(self.root / "var/lib")),
            ("/var/log", str(self.root / "var/log")),
            ("/etc/systemd/system", str(self.root / "etc/systemd/system")),
            ("/etc/tautulli", str(self.root / "etc/tautulli")),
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
            + 'MASTER_USER=admin; MASTER_PASS=secret\n'
            + 'wait_for_service_ready() { return 0; }\n',
            encoding="utf-8",
        )
        inst_dst = self.root / "packages/package/install/installpackage-tautulli"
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
                "LOGFILE": str(self.root / "var/log/aetherflow/install-tautulli.log"),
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

    def _parse_config(self):
        cfg = configparser.ConfigParser(interpolation=None)
        cfg.read(self.root / "var/lib/tautulli/config.ini", encoding="utf-8")
        return cfg

    def test_stable_install_unchanged_and_disables_in_app_updater_on_master(self):
        res = self._run()
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        self.assertEqual((self.root / "opt/Tautulli/.af-version").read_text().strip(), "2.19.2")
        self.assertEqual(self._git(self.root / "opt/Tautulli", "rev-parse", "HEAD"), self.stable_sha)
        cfg = self._parse_config()
        self.assertEqual(cfg.get("General", "check_github"), "0")
        self.assertEqual(cfg.get("General", "check_github_on_startup"), "0")
        self.assertEqual(cfg.get("General", "plexpy_auto_update"), "0")
        self.assertEqual(cfg.get("General", "do_not_override_git_branch"), "1")
        self.assertEqual(cfg.get("General", "git_branch"), "master")
        self.assertEqual((self.root / "var/lib/tautulli/config.ini").stat().st_mode & 0o777, 0o600)

    def test_nightly_without_target_resolves_nightly_branch_and_syncs_config_ini(self):
        # Seed pre-existing config.ini with updater turned on and extra section to verify preservation.
        cfg_path = self.root / "var/lib/tautulli/config.ini"
        cfg_path.parent.mkdir(parents=True, exist_ok=True)
        cfg_path.write_text(
            "[General]\n"
            "http_port = 8181\n"
            "check_github = 1\n"
            "check_github_on_startup = 1\n"
            "plexpy_auto_update = 1\n"
            "do_not_override_git_branch = 0\n"
            "git_branch = master\n"
            "custom_setting = keep-me\n"
            "\n"
            "[Monitoring]\n"
            "movie_notify_enable = 1\n",
            encoding="utf-8",
        )
        cfg_path.chmod(0o600)

        res = self._run(AF_UPDATE_CHANNEL="nightly", AF_VERSION_SCHEME="commit")
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        self.assertEqual((self.root / "opt/Tautulli/.af-version").read_text().strip(), self.nightly_sha_2)
        self.assertEqual(self._git(self.root / "opt/Tautulli", "rev-parse", "HEAD"), self.nightly_sha_2)
        cfg = self._parse_config()
        self.assertEqual(cfg.get("General", "check_github"), "0")
        self.assertEqual(cfg.get("General", "check_github_on_startup"), "0")
        self.assertEqual(cfg.get("General", "plexpy_auto_update"), "0")
        self.assertEqual(cfg.get("General", "do_not_override_git_branch"), "1")
        self.assertEqual(cfg.get("General", "git_branch"), "nightly")
        self.assertEqual(cfg.get("General", "custom_setting"), "keep-me")
        self.assertEqual(cfg.get("Monitoring", "movie_notify_enable"), "1")

    def test_nightly_with_exact_target_and_channel_switching(self):
        # Start on stable.
        self.assertEqual(self._run().returncode, 0)

        # Stable -> Nightly without AF_CHANNEL_SWITCH fails closed.
        blocked = self._run(
            AF_UPDATE_CHANNEL="nightly",
            AF_VERSION_SCHEME="commit",
            AF_TARGET_VERSION=self.nightly_sha_1,
        )
        self.assertNotEqual(blocked.returncode, 0)
        self.assertEqual((self.root / "opt/Tautulli/.af-version").read_text().strip(), "2.19.2")

        # Stable -> Nightly with AF_CHANNEL_SWITCH=1 pins exact nightly_sha_1.
        switched = self._run(
            AF_UPDATE_CHANNEL="nightly",
            AF_VERSION_SCHEME="commit",
            AF_CHANNEL_SWITCH="1",
            AF_TARGET_VERSION=self.nightly_sha_1,
        )
        self.assertEqual(switched.returncode, 0, switched.stdout + switched.stderr)
        self.assertEqual((self.root / "opt/Tautulli/.af-version").read_text().strip(), self.nightly_sha_1)
        self.assertIn("nightly-1", (self.root / "opt/Tautulli/Tautulli.py").read_text(encoding="utf-8"))
        self.assertEqual(self._parse_config().get("General", "git_branch"), "nightly")

        # Nightly -> Nightly update without AF_CHANNEL_SWITCH succeeds.
        updated = self._run(
            AF_UPDATE_CHANNEL="nightly",
            AF_VERSION_SCHEME="commit",
            AF_CHANNEL_SWITCH="0",
            AF_TARGET_VERSION=self.nightly_sha_2,
        )
        self.assertEqual(updated.returncode, 0, updated.stdout + updated.stderr)
        self.assertEqual((self.root / "opt/Tautulli/.af-version").read_text().strip(), self.nightly_sha_2)

        # Nightly -> Stable with AF_CHANNEL_SWITCH=1 resets git_branch to master.
        back = self._run(
            AF_UPDATE_CHANNEL="stable",
            AF_VERSION_SCHEME="commit",
            AF_CHANNEL_SWITCH="1",
        )
        self.assertEqual(back.returncode, 0, back.stdout + back.stderr)
        self.assertEqual((self.root / "opt/Tautulli/.af-version").read_text().strip(), "2.19.2")
        self.assertEqual(self._parse_config().get("General", "git_branch"), "master")

    def test_fail_closed_bad_channel_and_bad_version(self):
        self.assertNotEqual(self._run(AF_UPDATE_CHANNEL="beta").returncode, 0)
        for bad_target in ("v2.19.2", "2.19.2", "nightly", "1234567", "not-a-sha", "0" * 40):
            with self.subTest(bad_target=bad_target):
                res = self._run(
                    AF_UPDATE_CHANNEL="nightly",
                    AF_VERSION_SCHEME="commit",
                    AF_TARGET_VERSION=bad_target,
                )
                self.assertNotEqual(res.returncode, 0)


if __name__ == "__main__":
    unittest.main()
