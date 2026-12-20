"""Tests for Mylar3 Stable (tag) and Nightly (nightly branch) update channels."""

import configparser
import hashlib
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
from installer_test_helpers import ROOT, find_unrebased_host_paths, rebase_host_paths, stage_common_sh_into


INSTALLER = ROOT / "packages/package/install/installpackage-mylar3"
REPO_URL = "https://github.com/MylarComics/mylar3.git"


MOCK_BIN = r"""#!/usr/bin/python3
import hashlib, json, os, pathlib, sys

root = pathlib.Path(os.environ["TEST_ROOT"])
command = pathlib.Path(sys.argv[0]).name
args = sys.argv[1:]

with (root / "commands.log").open("a", encoding="utf-8") as fh:
    fh.write(f"{command} {' '.join(args)}\n")

if command == "apt-get":
    sys.exit(0)
elif command == "dpkg":
    if "--print-architecture" in args:
        print("amd64")
    sys.exit(0)
elif command == "id":
    sys.exit(0)
elif command in ("useradd", "chown", "sleep", "pkill"):
    sys.exit(0)
elif command == "systemctl":
    if args and args[0] == "is-active":
        sys.exit(0 if (root / ".svc-mylar3").exists() else 3)
    elif args and args[0] == "is-enabled":
        sys.exit(0 if (root / ".svc-mylar3").exists() else 1)
    elif args and args[0] in ("start", "restart", "enable"):
        (root / ".svc-mylar3").touch()
    elif args and args[0] == "stop":
        (root / ".svc-mylar3").unlink(missing_ok=True)
    elif args and args[0] == "show":
        active = (root / ".svc-mylar3").exists()
        print(f"LoadState=loaded\nActiveState={'active' if active else 'inactive'}\nMainPID={5252 if active else 0}\nSubState={'running' if active else 'dead'}")
    sys.exit(0)
elif command == "curl":
    if any("http_code" in a for a in args):
        print("200")
    else:
        print("OK")
    sys.exit(0)
elif command == "pip":
    if "--help" in args:
        print("--report")
        sys.exit(0)
    if "--report" in args:
        report_path = pathlib.Path(args[args.index("--report") + 1])
        sha = hashlib.sha256(b"mylar3-channel-test-dep").hexdigest()
        items = [
            {
                "metadata": {"name": "CherryPy", "version": "18.10.0"},
                "download_info": {
                    "url": "https://files.pythonhosted.org/packages/test/cherrypy-18.10.0-py2.py3-none-any.whl",
                    "archive_info": {"hashes": {"sha256": sha}},
                },
            },
        ]
        if any(arg == "setuptools" or arg.startswith("setuptools=") for arg in args):
            items.append(
                {
                    "metadata": {"name": "setuptools", "version": "84.2.1"},
                    "download_info": {
                        "url": "https://files.pythonhosted.org/packages/test/setuptools-84.2.1-py3-none-any.whl",
                        "archive_info": {"hashes": {"sha256": sha}},
                    },
                }
            )
        payload = {"version": "1", "install": items}
        report_path.write_text(json.dumps(payload), encoding="utf-8")
        sys.exit(0)
    if "-r" in args:
        req_file = pathlib.Path(args[args.index("-r") + 1])
        lines = [line.strip() for line in req_file.read_text(encoding="utf-8").splitlines() if line.strip() and not line.strip().startswith("#")]
        if "--require-hashes" in args and not all("--hash=sha256:" in line for line in lines):
            sys.exit(74)
    sys.exit(0)
sys.exit(0)
"""


MOCK_PYTHON3 = r"""#!/usr/bin/python3
import os, pathlib, sys

args = sys.argv[1:]
if len(args) >= 3 and args[0] == "-m" and args[1] == "venv":
    venv_dir = pathlib.Path(args[2])
    bin_dir = venv_dir / "bin"
    bin_dir.mkdir(parents=True, exist_ok=True)
    py_link = bin_dir / "python"
    if py_link.exists() or py_link.is_symlink():
        py_link.unlink()
    py_link.symlink_to("/usr/bin/python3")
    pip_dst = bin_dir / "pip"
    pip_src = pathlib.Path(os.environ["TEST_BIN_DIR"]) / "pip"
    pip_dst.write_text(pip_src.read_text(encoding="utf-8"), encoding="utf-8")
    pip_dst.chmod(0o755)
    sys.exit(0)

os.execv("/usr/bin/python3", ["/usr/bin/python3", *args])
"""


class Mylar3UpdateChannelTests(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory(prefix="af-chan-mylar3-")
        self.addCleanup(self.tmp.cleanup)
        self.root = Path(self.tmp.name)
        for rel in ("opt", "etc/mylar3", "var/lib/mylar3", "var/tmp", "var/backups", "var/log/aetherflow", "etc/systemd/system", "install", "run/lock", "tmp"):
            (self.root / rel).mkdir(parents=True, exist_ok=True)
        self.bin_dir = self.root / "bin"
        self.bin_dir.mkdir()
        for tool in ("apt-get", "dpkg", "id", "useradd", "chown", "sleep", "systemctl", "curl", "pip", "pkill"):
            p = self.bin_dir / tool
            p.write_text(MOCK_BIN, encoding="utf-8")
            p.chmod(0o755)
        py_stub = self.bin_dir / "python3"
        py_stub.write_text(MOCK_PYTHON3, encoding="utf-8")
        py_stub.chmod(0o755)

        # Build local git repo with stable tags (v0.10.0, v0.11.0, pre-release v0.12.0-beta.1) and nightly branch (2 commits).
        self.repo = self.root / "upstream-mylar3"
        self.repo.mkdir()
        self._git(self.repo, "init", "-b", "stable")
        self._write_source(self.repo, "v0.10.0")
        self._git(self.repo, "add", ".")
        self._git(self.repo, "commit", "-m", "release v0.10.0")
        self._git(self.repo, "tag", "v0.10.0")

        self._write_source(self.repo, "v0.11.0")
        self._git(self.repo, "add", ".")
        self._git(self.repo, "commit", "-m", "release v0.11.0")
        self._git(self.repo, "tag", "v0.11.0")
        self.stable_sha = self._git(self.repo, "rev-parse", "HEAD")

        self._git(self.repo, "checkout", "-b", "nightly")
        self._write_source(self.repo, "nightly-1")
        self._git(self.repo, "add", ".")
        self._git(self.repo, "commit", "-m", "nightly commit 1")
        self.nightly_sha_1 = self._git(self.repo, "rev-parse", "HEAD")
        self._git(self.repo, "tag", "v0.12.0-beta.1")

        self._write_source(self.repo, "nightly-2")
        self._git(self.repo, "add", ".")
        self._git(self.repo, "commit", "-m", "nightly commit 2")
        self.nightly_sha_2 = self._git(self.repo, "rev-parse", "HEAD")

        self._git(self.repo, "checkout", "stable")

        common_sh = stage_common_sh_into(self.root / "packages", rebase_root=self.root)
        common_sh.write_text(
            common_sh.read_text(encoding="utf-8")
            + f'\nexport PATH="{self.bin_dir}:$PATH"\n'
            + 'require_root() { :; }\n'
            + 'MASTER_USER=admin; MASTER_PASS=secret\n'
            + 'wait_for_service_ready() { return 0; }\n',
            encoding="utf-8",
        )
        inst_dst = self.root / "packages/package/install/installpackage-mylar3"
        inst_dst.parent.mkdir(parents=True, exist_ok=True)
        inst_rebased = rebase_host_paths(INSTALLER.read_text(encoding="utf-8"), self.root)
        self.assertEqual(find_unrebased_host_paths(inst_rebased, self.root), [])
        inst_dst.write_text(inst_rebased, encoding="utf-8")
        inst_dst.chmod(0o755)
        self.installer_path = inst_dst

    @staticmethod
    def _write_source(repo_dir, marker):
        (repo_dir / "Mylar.py").write_text(f"#!/usr/bin/env python3\n# {marker}\n", encoding="utf-8")
        (repo_dir / "requirements.txt").write_text("natsort>=3.5.2\n", encoding="utf-8")
        (repo_dir / "ascii_logo.nfo").write_text("MYLAR3\n", encoding="utf-8")
        natsort_dir = repo_dir / "lib" / "natsort"
        natsort_dir.mkdir(parents=True, exist_ok=True)
        (natsort_dir / "__init__.py").write_text("def natsorted(items):\n    return sorted(items)\n", encoding="utf-8")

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
                "TEST_BIN_DIR": str(self.bin_dir),
                "AETHERFLOW_FS_ROOT": str(self.root),
                "LOCK_DIR": str(self.root / "install"),
                "LOGFILE": str(self.root / "var/log/aetherflow/install-mylar3.log"),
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
        cfg.read(self.root / "etc/mylar3/config.ini", encoding="utf-8")
        return cfg

    def test_stable_install_ignores_prerelease_strips_git_and_disables_updater(self):
        res = self._run()
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        self.assertEqual((self.root / "opt/mylar3/.af-version").read_text().strip(), "0.11.0")
        self.assertIn("v0.11.0", (self.root / "opt/mylar3/Mylar.py").read_text(encoding="utf-8"))
        self.assertFalse((self.root / "opt/mylar3/.git").exists())
        self.assertIn(self.stable_sha, (self.root / "opt/mylar3/.LAST_RELEASE").read_text(encoding="utf-8"))
        cfg = self._parse_config()
        self.assertEqual(cfg.get("General", "auto_update"), "False")
        self.assertEqual(cfg.get("Git", "check_github"), "False")
        self.assertEqual(cfg.get("Git", "check_github_on_startup"), "False")
        self.assertEqual(cfg.get("Git", "git_branch"), "stable")
        self.assertEqual((self.root / "etc/mylar3/config.ini").stat().st_mode & 0o777, 0o600)

    def test_nightly_without_target_resolves_nightly_branch_and_preserves_operator_config(self):
        cfg_path = self.root / "etc/mylar3/config.ini"
        cfg_path.write_text(
            "[General]\n"
            "auto_update = True\n"
            "custom_flag = keep-me\n"
            "\n"
            "[Interface]\n"
            "http_host = 127.0.0.1\n"
            "http_port = 8092\n"
            "http_password = encrypted_existing_secret_value_longer_than_32\n"
            "\n"
            "[API]\n"
            "api_enabled = True\n"
            "api_key = encrypted_existing_api_key_longer_than_32\n"
            "\n"
            "[Git]\n"
            "git_branch = stable\n"
            "check_github = True\n"
            "check_github_on_startup = True\n",
            encoding="utf-8",
        )
        cfg_path.chmod(0o600)

        res = self._run(AF_UPDATE_CHANNEL="nightly", AF_VERSION_SCHEME="commit")
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        self.assertEqual((self.root / "opt/mylar3/.af-version").read_text().strip(), self.nightly_sha_2)
        self.assertIn("nightly-2", (self.root / "opt/mylar3/Mylar.py").read_text(encoding="utf-8"))
        self.assertFalse((self.root / "opt/mylar3/.git").exists())
        self.assertIn(self.nightly_sha_2, (self.root / "opt/mylar3/.LAST_RELEASE").read_text(encoding="utf-8"))
        cfg = self._parse_config()
        self.assertEqual(cfg.get("General", "auto_update"), "False")
        self.assertEqual(cfg.get("General", "custom_flag"), "keep-me")
        self.assertEqual(cfg.get("Git", "git_branch"), "nightly")
        self.assertEqual(cfg.get("Git", "check_github"), "False")
        self.assertEqual(cfg.get("Git", "check_github_on_startup"), "False")
        self.assertEqual(cfg.get("Interface", "http_password"), "encrypted_existing_secret_value_longer_than_32")
        self.assertEqual(cfg.get("API", "api_key"), "encrypted_existing_api_key_longer_than_32")

    def test_nightly_with_exact_target_and_channel_switching(self):
        self.assertEqual(self._run().returncode, 0)

        # Stable -> Nightly without AF_CHANNEL_SWITCH fails closed.
        blocked = self._run(
            AF_UPDATE_CHANNEL="nightly",
            AF_VERSION_SCHEME="commit",
            AF_TARGET_VERSION=self.nightly_sha_1,
        )
        self.assertNotEqual(blocked.returncode, 0)
        self.assertEqual((self.root / "opt/mylar3/.af-version").read_text().strip(), "0.11.0")

        # Stable -> Nightly with AF_CHANNEL_SWITCH=1 pins exact nightly_sha_1.
        switched = self._run(
            AF_UPDATE_CHANNEL="nightly",
            AF_VERSION_SCHEME="commit",
            AF_CHANNEL_SWITCH="1",
            AF_TARGET_VERSION=self.nightly_sha_1,
        )
        self.assertEqual(switched.returncode, 0, switched.stdout + switched.stderr)
        self.assertEqual((self.root / "opt/mylar3/.af-version").read_text().strip(), self.nightly_sha_1)
        self.assertIn("nightly-1", (self.root / "opt/mylar3/Mylar.py").read_text(encoding="utf-8"))
        self.assertEqual(self._parse_config().get("Git", "git_branch"), "nightly")

        # Nightly -> Nightly without AF_CHANNEL_SWITCH succeeds.
        updated = self._run(
            AF_UPDATE_CHANNEL="nightly",
            AF_VERSION_SCHEME="commit",
            AF_CHANNEL_SWITCH="0",
            AF_TARGET_VERSION=self.nightly_sha_2,
        )
        self.assertEqual(updated.returncode, 0, updated.stdout + updated.stderr)
        self.assertEqual((self.root / "opt/mylar3/.af-version").read_text().strip(), self.nightly_sha_2)

        # Nightly -> Stable without AF_CHANNEL_SWITCH fails closed.
        blocked_back = self._run(
            AF_UPDATE_CHANNEL="stable",
            AF_VERSION_SCHEME="commit",
            AF_CHANNEL_SWITCH="0",
        )
        self.assertNotEqual(blocked_back.returncode, 0)
        self.assertEqual((self.root / "opt/mylar3/.af-version").read_text().strip(), self.nightly_sha_2)

        # Nightly -> Stable with AF_CHANNEL_SWITCH=1 resets git_branch to stable.
        back = self._run(
            AF_UPDATE_CHANNEL="stable",
            AF_VERSION_SCHEME="commit",
            AF_CHANNEL_SWITCH="1",
        )
        self.assertEqual(back.returncode, 0, back.stdout + back.stderr)
        self.assertEqual((self.root / "opt/mylar3/.af-version").read_text().strip(), "0.11.0")
        self.assertEqual(self._parse_config().get("Git", "git_branch"), "stable")

    def test_fail_closed_bad_channel_and_bad_version(self):
        self.assertNotEqual(self._run(AF_UPDATE_CHANNEL="beta").returncode, 0)
        for bad_target in ("v0.11.0", "0.11.0", "nightly", "1234567", "not-a-sha", "0" * 40):
            with self.subTest(bad_target=bad_target):
                res = self._run(
                    AF_UPDATE_CHANNEL="nightly",
                    AF_VERSION_SCHEME="commit",
                    AF_TARGET_VERSION=bad_target,
                )
                self.assertNotEqual(res.returncode, 0)


if __name__ == "__main__":
    unittest.main()
