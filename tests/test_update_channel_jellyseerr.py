"""Tests for Jellyseerr/Seerr Stable and Nightly (develop branch) update channels."""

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


INSTALLER = ROOT / "packages/package/install/installpackage-jellyseerr"
REMOVER = ROOT / "packages/package/remove/removepackage-jellyseerr"
REPO_URL = "https://github.com/seerr-team/seerr.git"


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
    if args == ["-u", "jellyseerr"]:
        sys.exit(0 if (root / ".user-jellyseerr").exists() else 1)
    sys.exit(0)
elif command == "useradd":
    (root / ".user-jellyseerr").touch()
    sys.exit(0)
elif command in ("chown", "sleep"):
    sys.exit(0)
elif command == "systemctl":
    if args and args[0] == "is-active":
        sys.exit(0 if (root / ".svc-jellyseerr").exists() else 3)
    elif args and args[0] in ("start", "restart", "enable"):
        (root / ".svc-jellyseerr").touch()
    elif args and args[0] == "stop":
        (root / ".svc-jellyseerr").unlink(missing_ok=True)
    elif args and args[0] == "show":
        active = (root / ".svc-jellyseerr").exists()
        print(f"LoadState=loaded\nActiveState={'active' if active else 'inactive'}\nMainPID={4242 if active else 0}\nSubState={'running' if active else 'dead'}")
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
    if "api.github.com/repos/seerr-team/seerr/releases/latest" in url:
        print(json.dumps({"tag_name": os.environ.get("TEST_STABLE_TAG", "v3.5.2")}))
        sys.exit(0)
    if "nodejs.org/dist/latest-v22.x/SHASUMS256.txt" in url:
        node_tar = root / "node-v22.24.0-linux-x64.tar.xz"
        digest = hashlib.sha256(node_tar.read_bytes()).hexdigest()
        if os.environ.get("TEST_BAD_NODE_DIGEST") == "1":
            digest = "0" * 64
        line = f"{digest}  node-v22.24.0-linux-x64.tar.xz\n"
        if target:
            pathlib.Path(target).write_text(line, encoding="utf-8")
        else:
            print(line, end="")
        sys.exit(0)
    if "nodejs.org/dist/latest-v22.x/node-v22.24.0-linux-x64.tar.xz" in url:
        shutil.copyfile(root / "node-v22.24.0-linux-x64.tar.xz", target)
        sys.exit(0)
    if "/api/v1/status" in url:
        override = os.environ.get("TEST_STATUS_OVERRIDE")
        if override:
            print(override)
            sys.exit(0)
        app_dir = root / "opt/jellyseerr"
        pkg = json.loads((app_dir / "package.json").read_text(encoding="utf-8"))
        commit_tag = "local"
        ct_path = app_dir / "committag.json"
        if ct_path.is_file():
            commit_tag = json.loads(ct_path.read_text(encoding="utf-8")).get("commitTag", "local")
        ver = pkg["version"]
        if ver == "0.1.0":
            ver = f"develop-{commit_tag}"
        print(json.dumps({"version": ver, "commitTag": commit_tag, "restartRequired": False}))
        sys.exit(0)
    sys.exit(22)
elif command == "node":
    if "-e" in args:
        sys.exit(0)
    if "-p" in args:
        pkg = json.loads((pathlib.Path.cwd() / "package.json").read_text(encoding="utf-8"))
        print(pkg["packageManager"])
        sys.exit(0)
    sys.exit(0)
elif command == "npm":
    if "--prefix" in args:
        prefix = pathlib.Path(args[args.index("--prefix") + 1])
        bin_dir = prefix / "node_modules/.bin"
        bin_dir.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(__file__, bin_dir / "pnpm")
        (bin_dir / "pnpm").chmod(0o755)
    sys.exit(0)
elif command == "pnpm":
    if args == ["build"]:
        dist = pathlib.Path.cwd() / "dist"
        dist.mkdir(parents=True, exist_ok=True)
        (dist / "index.js").write_text("console.log('seerr');\n", encoding="utf-8")
    sys.exit(0)
elif command == "uname":
    if args == ["-m"]:
        print("x86_64")
        sys.exit(0)
    sys.exit(subprocess.run(["/usr/bin/uname", *args]).returncode)
sys.exit(0)
"""


class JellyseerrUpdateChannelTests(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory(prefix="af-chan-jellyseerr-")
        self.addCleanup(self.tmp.cleanup)
        self.root = Path(self.tmp.name)
        for rel in ("opt", "var/lib", "var/backups", "var/log/aetherflow", "etc/systemd/system", "install", "run/lock", "tmp"):
            (self.root / rel).mkdir(parents=True, exist_ok=True)
        self.bin_dir = self.root / "bin"
        self.bin_dir.mkdir()
        for tool in ("apt-get", "id", "useradd", "chown", "sleep", "systemctl", "curl", "uname"):
            p = self.bin_dir / tool
            p.write_text(MOCK_BIN, encoding="utf-8")
            p.chmod(0o755)

        # Build stub Node 22 tarball.
        node_tar = self.root / "node-v22.24.0-linux-x64.tar.xz"
        payload = MOCK_BIN.encode("utf-8")
        with tarfile.open(node_tar, "w:xz") as tf:
            for name in ("node", "npm"):
                info = tarfile.TarInfo(f"node-v22.24.0-linux-x64/bin/{name}")
                info.size = len(payload)
                info.mode = 0o755
                tf.addfile(info, io.BytesIO(payload))

        # Build local git repo with main (tag v3.5.2) and develop (two commits).
        self.repo = self.root / "upstream-seerr"
        self.repo.mkdir()
        self._git(self.repo, "init", "-b", "main")
        (self.repo / "package.json").write_text(
            json.dumps({"name": "seerr", "version": "3.5.2", "packageManager": "pnpm@10.24.0"}) + "\n",
            encoding="utf-8",
        )
        self._git(self.repo, "add", ".")
        self._git(self.repo, "commit", "-m", "release v3.5.2")
        self._git(self.repo, "tag", "v3.5.2")
        self.stable_sha = self._git(self.repo, "rev-parse", "HEAD")

        self._git(self.repo, "checkout", "-b", "develop")
        (self.repo / "package.json").write_text(
            json.dumps({"name": "seerr", "version": "0.1.0", "packageManager": "pnpm@10.24.0"}) + "\n",
            encoding="utf-8",
        )
        (self.repo / "marker.txt").write_text("develop-1\n", encoding="utf-8")
        self._git(self.repo, "add", ".")
        self._git(self.repo, "commit", "-m", "develop commit 1")
        self.dev_sha_1 = self._git(self.repo, "rev-parse", "HEAD")

        (self.repo / "marker.txt").write_text("develop-2\n", encoding="utf-8")
        self._git(self.repo, "add", ".")
        self._git(self.repo, "commit", "-m", "develop commit 2")
        self.dev_sha_2 = self._git(self.repo, "rev-parse", "HEAD")

        # Stage common.sh + lib/ and rewrite host paths for rootless test execution.
        common_sh = stage_common_sh_into(self.root / "packages")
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
        inst_dst = self.root / "packages/package/install/installpackage-jellyseerr"
        inst_dst.parent.mkdir(parents=True, exist_ok=True)
        inst_dst.write_text(replace_paths_once(INSTALLER.read_text(encoding="utf-8"), replacements), encoding="utf-8")
        inst_dst.chmod(0o755)
        self.installer_path = inst_dst

        rem_dst = self.root / "packages/package/remove/removepackage-jellyseerr"
        rem_dst.parent.mkdir(parents=True, exist_ok=True)
        rem_dst.write_text(replace_paths_once(REMOVER.read_text(encoding="utf-8"), replacements), encoding="utf-8")
        rem_dst.chmod(0o755)
        self.remover_path = rem_dst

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

    def _run(self, script, **env_overrides):
        env = {
            k: v
            for k, v in os.environ.items()
            if not k.startswith(("AF_", "AETHERFLOW_"))
        }
        env.update(
            {
                "PATH": f"{self.bin_dir}:/usr/bin:/bin",
                "TEST_ROOT": str(self.root),
                "LOCK_DIR": str(self.root / "install"),
                "LOGFILE": str(self.root / "var/log/aetherflow/install-jellyseerr.log"),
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
        return subprocess.run(["bash", str(script)], env=env, text=True, capture_output=True, timeout=30)

    def test_stable_install_unchanged(self):
        res = self._run(self.installer_path)
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        self.assertEqual((self.root / "opt/jellyseerr/.af-version").read_text().strip(), "3.5.2")
        self.assertFalse((self.root / "opt/jellyseerr/committag.json").exists())
        head = self._git(self.root / "opt/jellyseerr", "rev-parse", "HEAD")
        self.assertEqual(head, self.stable_sha)

    def test_nightly_without_target_resolves_develop_head_and_writes_committag(self):
        res = self._run(self.installer_path, AF_UPDATE_CHANNEL="nightly", AF_VERSION_SCHEME="commit")
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        self.assertEqual((self.root / "opt/jellyseerr/.af-version").read_text().strip(), self.dev_sha_2)
        head = self._git(self.root / "opt/jellyseerr", "rev-parse", "HEAD")
        self.assertEqual(head, self.dev_sha_2)
        ct_path = self.root / "opt/jellyseerr/committag.json"
        self.assertTrue(ct_path.is_file())
        self.assertEqual(json.loads(ct_path.read_text(encoding="utf-8")), {"commitTag": self.dev_sha_2})
        self.assertEqual(ct_path.stat().st_mode & 0o777, 0o644)

    def test_nightly_with_exact_target_version_pins_older_commit_and_updates(self):
        res = self._run(
            self.installer_path,
            AF_UPDATE_CHANNEL="nightly",
            AF_VERSION_SCHEME="commit",
            AF_TARGET_VERSION=self.dev_sha_1,
        )
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        self.assertEqual((self.root / "opt/jellyseerr/.af-version").read_text().strip(), self.dev_sha_1)
        self.assertEqual((self.root / "opt/jellyseerr/marker.txt").read_text().strip(), "develop-1")
        self.assertEqual(
            json.loads((self.root / "opt/jellyseerr/committag.json").read_text(encoding="utf-8")),
            {"commitTag": self.dev_sha_1},
        )

        # Nightly -> Nightly update without AF_CHANNEL_SWITCH succeeds under commit scheme.
        res2 = self._run(
            self.installer_path,
            AF_UPDATE_CHANNEL="nightly",
            AF_VERSION_SCHEME="commit",
            AF_CHANNEL_SWITCH="0",
            AF_TARGET_VERSION=self.dev_sha_2,
        )
        self.assertEqual(res2.returncode, 0, res2.stdout + res2.stderr)
        self.assertEqual((self.root / "opt/jellyseerr/.af-version").read_text().strip(), self.dev_sha_2)

    def test_channel_switch_receipts_and_remover_cleanup(self):
        # Start on stable 3.5.2.
        res = self._run(self.installer_path)
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)

        # Switching stable -> nightly WITHOUT AF_CHANNEL_SWITCH=1 fails closed.
        blocked = self._run(
            self.installer_path,
            AF_UPDATE_CHANNEL="nightly",
            AF_VERSION_SCHEME="commit",
            AF_TARGET_VERSION=self.dev_sha_2,
        )
        self.assertNotEqual(blocked.returncode, 0)
        self.assertEqual((self.root / "opt/jellyseerr/.af-version").read_text().strip(), "3.5.2")

        # With AF_CHANNEL_SWITCH=1, stable -> nightly succeeds.
        switched = self._run(
            self.installer_path,
            AF_UPDATE_CHANNEL="nightly",
            AF_VERSION_SCHEME="commit",
            AF_CHANNEL_SWITCH="1",
            AF_TARGET_VERSION=self.dev_sha_2,
        )
        self.assertEqual(switched.returncode, 0, switched.stdout + switched.stderr)
        self.assertEqual((self.root / "opt/jellyseerr/.af-version").read_text().strip(), self.dev_sha_2)
        self.assertTrue((self.root / "opt/jellyseerr/committag.json").is_file())

        # Switching back nightly -> stable with AF_CHANNEL_SWITCH=1 removes committag.json.
        back = self._run(
            self.installer_path,
            AF_UPDATE_CHANNEL="stable",
            AF_VERSION_SCHEME="commit",
            AF_CHANNEL_SWITCH="1",
        )
        self.assertEqual(back.returncode, 0, back.stdout + back.stderr)
        self.assertEqual((self.root / "opt/jellyseerr/.af-version").read_text().strip(), "3.5.2")
        self.assertFalse((self.root / "opt/jellyseerr/committag.json").exists())

        # Re-install nightly, then non-purge remove cleans up committag.json.
        re_nightly = self._run(
            self.installer_path,
            AF_UPDATE_CHANNEL="nightly",
            AF_VERSION_SCHEME="commit",
            AF_CHANNEL_SWITCH="1",
        )
        self.assertEqual(re_nightly.returncode, 0, re_nightly.stdout + re_nightly.stderr)
        self.assertTrue((self.root / "opt/jellyseerr/committag.json").is_file())

        removed = self._run(self.remover_path, DELETE_DATA="false")
        self.assertEqual(removed.returncode, 0, removed.stdout + removed.stderr)
        self.assertFalse((self.root / "opt/jellyseerr/committag.json").exists())
        self.assertFalse((self.root / "opt/jellyseerr/.af-version").exists())

    def test_fail_closed_bad_channel_bad_version_bad_digest_and_bad_status(self):
        res_chan = self._run(self.installer_path, AF_UPDATE_CHANNEL="beta")
        self.assertNotEqual(res_chan.returncode, 0)

        for bad_target in ("v3.5.2", "3.5.2", "develop", "1234567", "not-a-sha", "0" * 40):
            with self.subTest(bad_target=bad_target):
                res = self._run(
                    self.installer_path,
                    AF_UPDATE_CHANNEL="nightly",
                    AF_VERSION_SCHEME="commit",
                    AF_TARGET_VERSION=bad_target,
                )
                self.assertNotEqual(res.returncode, 0, res.stdout + res.stderr)

        # Bad Node.js SHA-256 fails closed.
        res_digest = self._run(
            self.installer_path,
            AF_UPDATE_CHANNEL="nightly",
            AF_VERSION_SCHEME="commit",
            AF_TARGET_VERSION=self.dev_sha_2,
            TEST_BAD_NODE_DIGEST="1",
        )
        self.assertNotEqual(res_digest.returncode, 0)

        # Mismatched /api/v1/status (e.g. develop-local) fails closed.
        res_status = self._run(
            self.installer_path,
            AF_UPDATE_CHANNEL="nightly",
            AF_VERSION_SCHEME="commit",
            AF_TARGET_VERSION=self.dev_sha_2,
            TEST_STATUS_OVERRIDE=json.dumps({"version": "develop-local", "commitTag": "local"}),
        )
        self.assertNotEqual(res_status.returncode, 0)


if __name__ == "__main__":
    unittest.main()
