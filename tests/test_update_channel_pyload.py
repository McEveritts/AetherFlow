"""Tests for pyLoad Stable (PyPI) and Nightly (develop git branch) update channels."""

import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
from installer_test_helpers import ROOT, replace_paths_once, stage_common_sh_into


INSTALLER = ROOT / "packages/package/install/installpackage-pyload"
REPO_URL = "https://github.com/pyload/pyload.git"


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
            shutil.copyfile(__file__, bin_dir / name)
            (bin_dir / name).chmod(0o755)
        (bin_dir / "pyload").write_text("#!/bin/sh\nexit 0\n", encoding="utf-8")
        (bin_dir / "pyload").chmod(0o755)
        sys.exit(0)
    sys.exit(subprocess.run(["/usr/bin/python3", *args]).returncode)
elif command == "pip":
    if args and args[0] == "install":
        # Record installed spec and detect whether installed from git source or PyPI.
        for a in args[1:]:
            if a.startswith("pyload-ng[plugins]==") or a.startswith("pyload-ng=="):
                (root / ".pip-pyload-ver").write_text(a.split("==", 1)[1], encoding="utf-8")
            elif a in ("pyload-ng[plugins]", "pyload-ng"):
                (root / ".pip-pyload-ver").write_text(os.environ.get("TEST_PYPI_VER", "0.5.0b3.dev102"), encoding="utf-8")
            elif "/source[plugins]" in a or a.endswith("/source"):
                src_dir = pathlib.Path(a.removesuffix("[plugins]"))
                if not (src_dir / "src/pyload/locale/built.mo").is_file():
                    sys.stderr.write("Locale not built before pip install!\n")
                    sys.exit(1)
                (root / ".pip-pyload-ver").write_text((src_dir / "VERSION").read_text(encoding="utf-8").strip(), encoding="utf-8")
    sys.exit(0)
elif command == "python":
    if args[:2] == ["setup.py", "build_locale"]:
        locale_dir = pathlib.Path.cwd() / "src/pyload/locale"
        locale_dir.mkdir(parents=True, exist_ok=True)
        (locale_dir / "built.mo").write_text("compiled\n", encoding="utf-8")
        sys.exit(0)
    if args and args[0] == "-c" and "importlib.metadata.version('pyload-ng')" in args[1]:
        ver_file = root / ".pip-pyload-ver"
        if ver_file.is_file():
            print(ver_file.read_text(encoding="utf-8").strip())
        sys.exit(0)
    sys.exit(0)
elif command in ("apt-get", "id", "useradd", "chown", "sleep"):
    sys.exit(0)
elif command == "systemctl":
    if args and args[0] == "is-active":
        sys.exit(0 if (root / ".svc-pyload").exists() else 3)
    elif args and args[0] in ("start", "restart", "enable"):
        (root / ".svc-pyload").touch()
    elif args and args[0] == "stop":
        (root / ".svc-pyload").unlink(missing_ok=True)
    elif args and args[0] == "show":
        active = (root / ".svc-pyload").exists()
        print(f"LoadState=loaded\nActiveState={'active' if active else 'inactive'}\nMainPID={8181 if active else 0}\nSubState={'running' if active else 'dead'}")
    sys.exit(0)
sys.exit(0)
"""


class PyloadUpdateChannelTests(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory(prefix="af-chan-pyload-")
        self.addCleanup(self.tmp.cleanup)
        self.root = Path(self.tmp.name)
        for rel in ("opt", "var/lib", "var/log/aetherflow", "etc/systemd/system", "install", "tmp"):
            (self.root / rel).mkdir(parents=True, exist_ok=True)
        self.bin_dir = self.root / "bin"
        self.bin_dir.mkdir()
        for tool in ("python3", "apt-get", "id", "useradd", "chown", "sleep", "systemctl"):
            p = self.bin_dir / tool
            p.write_text(MOCK_BIN, encoding="utf-8")
            p.chmod(0o755)

        # Build local git repo: main (HEAD) and develop (two commits ahead of main).
        self.repo = self.root / "upstream-pyload"
        self.repo.mkdir()
        self._git(self.repo, "init", "-b", "main")
        (self.repo / "VERSION").write_text("0.5.0b3\n", encoding="utf-8")
        (self.repo / "setup.py").write_text("# setup\n", encoding="utf-8")
        (self.repo / "marker.txt").write_text("main\n", encoding="utf-8")
        self._git(self.repo, "add", ".")
        self._git(self.repo, "commit", "-m", "main commit")
        self.main_sha = self._git(self.repo, "rev-parse", "HEAD")

        self._git(self.repo, "checkout", "-b", "develop")
        (self.repo / "marker.txt").write_text("develop-1\n", encoding="utf-8")
        self._git(self.repo, "add", ".")
        self._git(self.repo, "commit", "-m", "develop commit 1")
        self.dev_sha_1 = self._git(self.repo, "rev-parse", "HEAD")

        (self.repo / "marker.txt").write_text("develop-2\n", encoding="utf-8")
        self._git(self.repo, "add", ".")
        self._git(self.repo, "commit", "-m", "develop commit 2")
        self.dev_sha_2 = self._git(self.repo, "rev-parse", "HEAD")
        # Leave default HEAD on main to prove nightly explicitly resolves refs/heads/develop!
        self._git(self.repo, "checkout", "main")

        common_sh = stage_common_sh_into(self.root / "packages")
        replacements = [
            ("/opt/pyload", str(self.root / "opt/pyload")),
            ("/opt/.af-pyload-build", str(self.root / "opt/.af-pyload-build")),
            ("/var/lib/pyload", str(self.root / "var/lib/pyload")),
            ("/var/log/aetherflow", str(self.root / "var/log/aetherflow")),
            ("/etc/systemd/system/pyload.service", str(self.root / "etc/systemd/system/pyload.service")),
            (" /install", " " + str(self.root / "install")),
        ]
        common_sh.write_text(
            common_sh.read_text(encoding="utf-8")
            + f'\nexport PATH="{self.bin_dir}:$PATH"\n'
            + 'require_root() { :; }\n'
            + 'MASTER_USER=admin; MASTER_PASS=secret\n',
            encoding="utf-8",
        )
        inst_dst = self.root / "packages/package/install/installpackage-pyload"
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
        cmd_log = self.root / "commands.log"
        if cmd_log.exists():
            cmd_log.unlink()
        env = {k: v for k, v in os.environ.items() if not k.startswith(("AF_", "AETHERFLOW_"))}
        env.update(
            {
                "PATH": f"{self.bin_dir}:/usr/bin:/bin",
                "TEST_ROOT": str(self.root),
                "LOCK_DIR": str(self.root / "install"),
                "LOGFILE": str(self.root / "var/log/aetherflow/install-pyload.log"),
                "AETHERFLOW_SKIP_ENV_FILES": "1",
                "AF_JOB_SCRATCH_ROOT": str(self.root / "tmp/scratch"),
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

    def test_stable_pypi_path_unchanged(self):
        res = self._run()
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        self.assertEqual((self.root / "opt/pyload/.af-version").read_text().strip(), "0.5.0b3.dev102")
        self.assertFalse((self.root / "opt/pyload/source").exists())
        commands = (self.root / "commands.log").read_text(encoding="utf-8")
        apt_line = next(line for line in commands.splitlines() if line.startswith("apt-get install"))
        self.assertNotIn(" git", apt_line)
        self.assertIn("pip install --upgrade --no-cache-dir pyload-ng[plugins]", commands)

    def test_nightly_without_target_resolves_develop_builds_locale_and_retains_git(self):
        res = self._run(AF_UPDATE_CHANNEL="nightly", AF_VERSION_SCHEME="commit")
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        # Receipt records 40-hex commit SHA from develop (NOT main HEAD, NOT static 0.5.0b3).
        self.assertEqual((self.root / "opt/pyload/.af-version").read_text().strip(), self.dev_sha_2)
        self.assertNotEqual(self.dev_sha_2, self.main_sha)
        src_dir = self.root / "opt/pyload/source"
        self.assertTrue((src_dir / ".git").is_dir())
        self.assertEqual(self._git(src_dir, "rev-parse", "HEAD"), self.dev_sha_2)
        self.assertTrue((src_dir / "src/pyload/locale/built.mo").is_file())
        # Verify permissions are read-only for unprivileged service user.
        self.assertEqual((src_dir / "VERSION").stat().st_mode & 0o022, 0)
        commands = (self.root / "commands.log").read_text(encoding="utf-8")
        apt_line = next(line for line in commands.splitlines() if line.startswith("apt-get install"))
        self.assertIn(" git", apt_line)
        self.assertIn("pip install --no-cache-dir packaging Babel Jinja2", commands)
        self.assertIn("python setup.py build_locale", commands)

    def test_nightly_with_exact_target_and_channel_switching(self):
        # Start on stable PyPI release.
        self.assertEqual(self._run().returncode, 0)

        # Stable -> Nightly without AF_CHANNEL_SWITCH=1 fails closed.
        blocked = self._run(
            AF_UPDATE_CHANNEL="nightly",
            AF_VERSION_SCHEME="commit",
            AF_TARGET_VERSION=self.dev_sha_1,
        )
        self.assertNotEqual(blocked.returncode, 0)
        self.assertEqual((self.root / "opt/pyload/.af-version").read_text().strip(), "0.5.0b3.dev102")

        # Stable -> Nightly with AF_CHANNEL_SWITCH=1 pins exact dev_sha_1.
        switched = self._run(
            AF_UPDATE_CHANNEL="nightly",
            AF_VERSION_SCHEME="commit",
            AF_CHANNEL_SWITCH="1",
            AF_TARGET_VERSION=self.dev_sha_1,
        )
        self.assertEqual(switched.returncode, 0, switched.stdout + switched.stderr)
        self.assertEqual((self.root / "opt/pyload/.af-version").read_text().strip(), self.dev_sha_1)
        self.assertEqual((self.root / "opt/pyload/source/marker.txt").read_text().strip(), "develop-1")

        # Nightly -> Nightly update succeeds without AF_CHANNEL_SWITCH.
        updated = self._run(
            AF_UPDATE_CHANNEL="nightly",
            AF_VERSION_SCHEME="commit",
            AF_CHANNEL_SWITCH="0",
            AF_TARGET_VERSION=self.dev_sha_2,
        )
        self.assertEqual(updated.returncode, 0, updated.stdout + updated.stderr)
        self.assertEqual((self.root / "opt/pyload/.af-version").read_text().strip(), self.dev_sha_2)

        # Nightly -> Stable with AF_CHANNEL_SWITCH=1 returns to PyPI and removes /opt/pyload/source.
        back = self._run(
            AF_UPDATE_CHANNEL="stable",
            AF_VERSION_SCHEME="commit",
            AF_CHANNEL_SWITCH="1",
        )
        self.assertEqual(back.returncode, 0, back.stdout + back.stderr)
        self.assertEqual((self.root / "opt/pyload/.af-version").read_text().strip(), "0.5.0b3.dev102")
        self.assertFalse((self.root / "opt/pyload/source").exists())

    def test_fail_closed_bad_channel_bad_version_and_missing_branch(self):
        self.assertNotEqual(self._run(AF_UPDATE_CHANNEL="beta").returncode, 0)
        for bad_target in ("0.5.0b3.dev102", "v0.5.0", "develop", "1234567", "not-a-sha", "0" * 40):
            with self.subTest(bad_target=bad_target):
                res = self._run(
                    AF_UPDATE_CHANNEL="nightly",
                    AF_VERSION_SCHEME="commit",
                    AF_TARGET_VERSION=bad_target,
                )
                self.assertNotEqual(res.returncode, 0)

        # Missing develop branch fails closed when AF_TARGET_VERSION is unset.
        self._git(self.repo, "branch", "-D", "develop")
        missing = self._run(AF_UPDATE_CHANNEL="nightly", AF_VERSION_SCHEME="commit")
        self.assertNotEqual(missing.returncode, 0)


if __name__ == "__main__":
    unittest.main()
