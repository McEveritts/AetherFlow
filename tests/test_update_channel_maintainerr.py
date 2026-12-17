"""Tests for Maintainerr Stable and Nightly (development branch) update channels."""

import io
import json
import os
from pathlib import Path
import subprocess
import sys
import tarfile
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
from installer_test_helpers import ROOT, replace_paths_once, stage_common_sh_into


INSTALLER = ROOT / "packages/package/install/installpackage-maintainerr"
REPO_URL = "https://github.com/Maintainerr/Maintainerr.git"


MOCK_BIN = r"""#!/usr/bin/python3
import hashlib, json, os, pathlib, shutil, subprocess, sys

root = pathlib.Path(os.environ["TEST_ROOT"])
command = pathlib.Path(sys.argv[0]).name
args = sys.argv[1:]

with (root / "commands.log").open("a", encoding="utf-8") as fh:
    fh.write(f"{command} {' '.join(args)}\n")

if command == "apt-get":
    sys.exit(0)
elif command == "id":
    if len(args) == 2 and args[0] in ("-u", "-g"):
        user = args[1]
        if (root / f".user-{user}").exists():
            print("1001" if user == "af-maintainerr-build" else "1002")
            sys.exit(0)
        sys.exit(1)
    sys.exit(0)
elif command == "getent":
    if len(args) >= 2 and args[0] == "group":
        grp = args[1]
        sys.exit(0 if (root / f".group-{grp}").exists() else 2)
    sys.exit(0)
elif command == "useradd":
    user = args[-1]
    (root / f".user-{user}").touch()
    (root / f".group-{user}").touch()
    sys.exit(0)
elif command == "userdel":
    user = args[-1]
    (root / f".user-{user}").unlink(missing_ok=True)
    (root / f".group-{user}").unlink(missing_ok=True)
    sys.exit(0)
elif command == "groupdel":
    grp = args[-1]
    (root / f".group-{grp}").unlink(missing_ok=True)
    sys.exit(0)
elif command in ("pgrep", "pkill"):
    sys.exit(1)
elif command in ("chown", "sleep"):
    sys.exit(0)
elif command == "runuser":
    if "--" not in args:
        sys.exit(1)
    inner = args[args.index("--") + 1:]
    child_env = {k: v for k, v in os.environ.items() if k.startswith(("GIT_CONFIG_", "TEST_"))}
    if inner and inner[0] == "env":
        inner = inner[1:]
        while inner and (inner[0].startswith("-") or "=" in inner[0]):
            if "=" in inner[0]:
                k, v = inner[0].split("=", 1)
                child_env[k] = v
            inner = inner[1:]
    child_env["PATH"] = f"{root / 'bin'}:{child_env.get('PATH', '/usr/bin:/bin')}"
    if not inner:
        sys.exit(0)
    sys.exit(subprocess.run(inner, env=child_env).returncode)
elif command == "systemctl":
    if args and args[0] == "is-active":
        sys.exit(0 if (root / ".svc-maintainerr").exists() else 3)
    elif args and args[0] in ("start", "restart", "enable"):
        (root / ".svc-maintainerr").touch()
    elif args and args[0] == "stop":
        (root / ".svc-maintainerr").unlink(missing_ok=True)
    sys.exit(0)
elif command == "curl":
    target = ""
    url = ""
    i = 0
    while i < len(args):
        if args[i] in ("-o", "--output") and i + 1 < len(args):
            target = args[i + 1]
            i += 2
            continue
        if args[i].startswith("http://") or args[i].startswith("https://"):
            url = args[i]
        i += 1
    if "api.github.com/repos/Maintainerr/Maintainerr/releases/latest" in url:
        print(json.dumps({"tag_name": os.environ.get("TEST_STABLE_TAG", "v3.34.0")}))
        sys.exit(0)
    if "nodejs.org/dist/latest-v26.x/SHASUMS256.txt" in url:
        node_tar = root / "node-v26.15.0-linux-x64.tar.xz"
        digest = hashlib.sha256(node_tar.read_bytes()).hexdigest()
        if os.environ.get("TEST_BAD_NODE_DIGEST") == "1":
            digest = "0" * 64
        line = f"{digest}  node-v26.15.0-linux-x64.tar.xz\n"
        if target:
            pathlib.Path(target).write_text(line, encoding="utf-8")
        else:
            print(line, end="")
        sys.exit(0)
    if "nodejs.org/dist/latest-v26.x/node-v26.15.0-linux-x64.tar.xz" in url:
        shutil.copyfile(root / "node-v26.15.0-linux-x64.tar.xz", target)
        sys.exit(0)
    if "/api/health/ready" in url:
        print(json.dumps({"status": "ok", "database": "ok"}))
        sys.exit(0)
    sys.exit(22)
elif command == "node":
    if "-e" in args:
        sys.exit(0)
    if len(args) >= 2 and args[0].endswith(".cjs"):
        if args[1:] == ["turbo", "build"]:
            cwd = pathlib.Path.cwd()
            for rel in (
                "apps/server/dist/main.js",
                "apps/ui/dist/index.html",
                "packages/contracts/dist/index.js",
            ):
                p = cwd / rel
                p.parent.mkdir(parents=True, exist_ok=True)
                p.write_text("built\n", encoding="utf-8")
        sys.exit(0)
    sys.exit(0)
elif command == "uname":
    if args == ["-m"]:
        print("x86_64")
        sys.exit(0)
    sys.exit(subprocess.run(["/usr/bin/uname", *args]).returncode)
sys.exit(0)
"""


class MaintainerrUpdateChannelTests(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory(prefix="af-chan-maintainerr-")
        self.addCleanup(self.tmp.cleanup)
        self.root = Path(self.tmp.name)
        for rel in ("opt", "var/lib", "var/backups", "var/log/aetherflow", "etc/systemd/system", "install", "run/lock", "tmp"):
            (self.root / rel).mkdir(parents=True, exist_ok=True)
        self.bin_dir = self.root / "bin"
        self.bin_dir.mkdir()
        for tool in ("apt-get", "id", "getent", "useradd", "userdel", "groupdel", "pgrep", "pkill", "chown", "sleep", "runuser", "systemctl", "curl", "uname"):
            p = self.bin_dir / tool
            p.write_text(MOCK_BIN, encoding="utf-8")
            p.chmod(0o755)

        node_tar = self.root / "node-v26.15.0-linux-x64.tar.xz"
        payload = MOCK_BIN.encode("utf-8")
        with tarfile.open(node_tar, "w:xz") as tf:
            for name in ("node", "npm"):
                info = tarfile.TarInfo(f"node-v26.15.0-linux-x64/bin/{name}")
                info.size = len(payload)
                info.mode = 0o755
                tf.addfile(info, io.BytesIO(payload))

        # Local git repo with main (tag v3.34.0) and development (two commits keeping package.json version=3.34.0).
        self.repo = self.root / "upstream-maintainerr"
        self.repo.mkdir()
        self._git(self.repo, "init", "-b", "main")
        self._populate_repo("3.34.0", "stable-main")
        self._git(self.repo, "add", ".")
        self._git(self.repo, "commit", "-m", "release v3.34.0")
        self._git(self.repo, "tag", "v3.34.0")
        self.stable_sha = self._git(self.repo, "rev-parse", "HEAD")

        self._git(self.repo, "checkout", "-b", "development")
        self._populate_repo("3.34.0", "dev-1")
        self._git(self.repo, "add", ".")
        self._git(self.repo, "commit", "-m", "development commit 1")
        self.dev_sha_1 = self._git(self.repo, "rev-parse", "HEAD")

        self._populate_repo("3.34.0", "dev-2")
        self._git(self.repo, "add", ".")
        self._git(self.repo, "commit", "-m", "development commit 2")
        self.dev_sha_2 = self._git(self.repo, "rev-parse", "HEAD")

        # Also create an invalid package.json commit on another branch to test fail-closed validation.
        self._git(self.repo, "checkout", "-b", "bad-pkg", self.dev_sha_2)
        self._populate_repo("not-a-semver", "bad")
        self._git(self.repo, "add", ".")
        self._git(self.repo, "commit", "-m", "invalid package.json version")
        self.bad_pkg_sha = self._git(self.repo, "rev-parse", "HEAD")
        self._git(self.repo, "checkout", "development")

        # Stage common.sh + sandbox helper + installer.
        common_sh = stage_common_sh_into(self.root / "packages")
        sandbox_helper = self.root / "packages/system/af-systemd-sandbox"
        sandbox_helper.parent.mkdir(parents=True, exist_ok=True)
        sandbox_helper.write_text("#!/bin/bash\nexit 0\n", encoding="utf-8")
        sandbox_helper.chmod(0o755)

        replacements = [
            ("/var/backups", str(self.root / "var/backups")),
            ("/var/lib", str(self.root / "var/lib")),
            ("/var/log", str(self.root / "var/log")),
            ("/etc/systemd/system", str(self.root / "etc/systemd/system")),
            ("/opt/", str(self.root / "opt") + "/"),
            ("/run/lock", str(self.root / "run/lock")),
            (" /install", " " + str(self.root / "install")),
        ]
        state_lib = self.root / "packages/lib/state_downloads.sh"
        state_lib.write_text(replace_paths_once(state_lib.read_text(encoding="utf-8"), replacements), encoding="utf-8")
        common_sh.write_text(
            common_sh.read_text(encoding="utf-8")
            + f'\nexport PATH="{self.bin_dir}:$PATH"\nrequire_root() {{ :; }}\n',
            encoding="utf-8",
        )
        inst_dst = self.root / "packages/package/install/installpackage-maintainerr"
        inst_dst.parent.mkdir(parents=True, exist_ok=True)
        inst_dst.write_text(replace_paths_once(INSTALLER.read_text(encoding="utf-8"), replacements), encoding="utf-8")
        inst_dst.chmod(0o755)
        self.installer_path = inst_dst

    def _populate_repo(self, pkg_version, marker):
        (self.repo / "package.json").write_text(
            json.dumps({"name": "maintainerr", "version": pkg_version, "packageManager": "yarn@4.17.1"}) + "\n",
            encoding="utf-8",
        )
        for rel, body in (
            (".yarn/releases/yarn-4.17.1.cjs", "// yarn stub\n"),
            ("apps/ui/.env", "VITE_APP=1\n"),
            ("apps/server/assets/font.ttf", "font\n"),
            ("marker.txt", f"{marker}\n"),
        ):
            p = self.repo / rel
            p.parent.mkdir(parents=True, exist_ok=True)
            p.write_text(body, encoding="utf-8")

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
                "LOGFILE": str(self.root / "var/log/aetherflow/install-maintainerr.log"),
                "AETHERFLOW_SKIP_ENV_FILES": "1",
                "TMPDIR": str(self.root / "tmp"),
                "AF_BUILDER_QUIESCE_SLEEP": "0.01",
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

    def test_stable_install_unchanged_and_unit_env_stable(self):
        res = self._run()
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        self.assertEqual((self.root / "opt/maintainerr/.af-version").read_text().strip(), "3.34.0")
        unit = (self.root / "etc/systemd/system/af-maintainerr.service").read_text(encoding="utf-8")
        self.assertIn("Environment=npm_package_version=3.34.0\n", unit)
        self.assertIn("Environment=VERSION_TAG=stable\n", unit)
        self.assertNotIn("Environment=GIT_SHA=", unit)

    def test_nightly_without_target_resolves_development_head_and_syncs_unit(self):
        res = self._run(AF_UPDATE_CHANNEL="nightly", AF_VERSION_SCHEME="commit")
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        self.assertEqual((self.root / "opt/maintainerr/.af-version").read_text().strip(), self.dev_sha_2)
        self.assertEqual(self._git(self.root / "opt/maintainerr", "rev-parse", "HEAD"), self.dev_sha_2)
        unit = (self.root / "etc/systemd/system/af-maintainerr.service").read_text(encoding="utf-8")
        self.assertIn("Environment=npm_package_version=3.34.0\n", unit)
        self.assertIn("Environment=VERSION_TAG=development\n", unit)
        self.assertIn(f"Environment=GIT_SHA={self.dev_sha_2}\n", unit)

    def test_nightly_with_exact_target_version_and_channel_switching(self):
        # Start on stable.
        res_stable = self._run()
        self.assertEqual(res_stable.returncode, 0, res_stable.stdout + res_stable.stderr)

        # Stable -> Nightly without AF_CHANNEL_SWITCH=1 fails closed.
        blocked = self._run(
            AF_UPDATE_CHANNEL="nightly",
            AF_VERSION_SCHEME="commit",
            AF_TARGET_VERSION=self.dev_sha_1,
        )
        self.assertNotEqual(blocked.returncode, 0)
        self.assertEqual((self.root / "opt/maintainerr/.af-version").read_text().strip(), "3.34.0")

        # Stable -> Nightly with AF_CHANNEL_SWITCH=1 pins exact dev_sha_1.
        switched = self._run(
            AF_UPDATE_CHANNEL="nightly",
            AF_VERSION_SCHEME="commit",
            AF_CHANNEL_SWITCH="1",
            AF_TARGET_VERSION=self.dev_sha_1,
        )
        self.assertEqual(switched.returncode, 0, switched.stdout + switched.stderr)
        self.assertEqual((self.root / "opt/maintainerr/.af-version").read_text().strip(), self.dev_sha_1)
        self.assertEqual((self.root / "opt/maintainerr/marker.txt").read_text().strip(), "dev-1")

        # Nightly -> Nightly update succeeds without AF_CHANNEL_SWITCH.
        updated = self._run(
            AF_UPDATE_CHANNEL="nightly",
            AF_VERSION_SCHEME="commit",
            AF_CHANNEL_SWITCH="0",
            AF_TARGET_VERSION=self.dev_sha_2,
        )
        self.assertEqual(updated.returncode, 0, updated.stdout + updated.stderr)
        self.assertEqual((self.root / "opt/maintainerr/.af-version").read_text().strip(), self.dev_sha_2)

        # Nightly -> Stable with AF_CHANNEL_SWITCH=1 restores VERSION_TAG=stable and drops GIT_SHA.
        back = self._run(
            AF_UPDATE_CHANNEL="stable",
            AF_VERSION_SCHEME="commit",
            AF_CHANNEL_SWITCH="1",
        )
        self.assertEqual(back.returncode, 0, back.stdout + back.stderr)
        self.assertEqual((self.root / "opt/maintainerr/.af-version").read_text().strip(), "3.34.0")
        unit = (self.root / "etc/systemd/system/af-maintainerr.service").read_text(encoding="utf-8")
        self.assertIn("Environment=VERSION_TAG=stable\n", unit)
        self.assertNotIn("Environment=GIT_SHA=", unit)

    def test_fail_closed_bad_channel_bad_version_bad_pkg_and_bad_digest(self):
        self.assertNotEqual(self._run(AF_UPDATE_CHANNEL="canary").returncode, 0)

        for bad_target in ("v3.34.0", "3.34.0", "development", "1234567", "bad!", "0" * 40):
            with self.subTest(bad_target=bad_target):
                res = self._run(
                    AF_UPDATE_CHANNEL="nightly",
                    AF_VERSION_SCHEME="commit",
                    AF_TARGET_VERSION=bad_target,
                )
                self.assertNotEqual(res.returncode, 0)

        # Non-SemVer package.json on nightly still fails closed.
        res_bad_pkg = self._run(
            AF_UPDATE_CHANNEL="nightly",
            AF_VERSION_SCHEME="commit",
            AF_TARGET_VERSION=self.bad_pkg_sha,
        )
        self.assertNotEqual(res_bad_pkg.returncode, 0)

        # Corrupted Node.js 26 SHA-256 fails closed.
        res_digest = self._run(
            AF_UPDATE_CHANNEL="nightly",
            AF_VERSION_SCHEME="commit",
            AF_TARGET_VERSION=self.dev_sha_2,
            TEST_BAD_NODE_DIGEST="1",
        )
        self.assertNotEqual(res_digest.returncode, 0)


if __name__ == "__main__":
    unittest.main()
