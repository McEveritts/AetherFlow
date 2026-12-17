import base64
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
from installer_test_helpers import read_common_sh_source, replace_paths_once


ROOT = Path(__file__).resolve().parents[1]
INSTALLER = ROOT / "packages/package/install/installpackage-flood"

STABLE_VER = "4.18.1"
STABLE_NEXT = "4.19.0"
NIGHTLY_VER_OLD = "0.0.0-master.ac93213"
NIGHTLY_VER_NEW = "0.0.0-master.a4c37f4"
FROZEN_LATEST_VER = "0.0.0-master.01f5a4a"
VALID_SRI = "sha512-" + base64.b64encode(hashlib.sha512(b"flood-tarball").digest()).decode("ascii")


def make_npm_version_meta(
    version: str,
    name: str = "@jesec/flood",
    integrity: str | None = VALID_SRI,
    tarball: str | None = None,
) -> dict:
    dist: dict = {}
    if tarball is None:
        dist["tarball"] = f"https://registry.npmjs.org/@jesec/flood/-/flood-{version}.tgz"
    elif tarball != "":
        dist["tarball"] = tarball
    if integrity is not None:
        dist["integrity"] = integrity
    return {
        "name": name,
        "version": version,
        "dist": dist,
        "bin": {"flood": "dist/index.js"},
        "engines": {"node": ">=22.0.0"},
    }


MOCK_SHIM = r'''#!/usr/bin/env python3
import json
import os
from pathlib import Path
import sys

root = Path(os.environ["AF_TEST_ROOT"])
cmd = Path(sys.argv[0]).name
args = sys.argv[1:]

with (root / "commands.jsonl").open("a", encoding="utf-8") as fh:
    fh.write(json.dumps([cmd, *args]) + "\n")

if cmd in ("apt-get", "chown", "id", "useradd", "usermod", "getent"):
    sys.exit(0)

if cmd == "node":
    print("v22.12.0")
    sys.exit(0)

if cmd == "dpkg":
    if "--compare-versions" in args:
        idx = args.index("--compare-versions")
        sys.path.insert(0, os.environ["AF_TEST_HELPERS_DIR"])
        from installer_test_helpers import dpkg_compare_versions_exit_code
        sys.exit(dpkg_compare_versions_exit_code(args[idx:]))
    sys.exit(0)

if cmd == "npm":
    prefix = Path(args[args.index("--prefix") + 1])
    spec = args[-1]
    if spec.startswith("@"):
        parts = spec.rsplit("@", 1)
        pkg_name, req_ver = (parts[0], parts[1]) if parts[0] else (spec, "")
    elif "@" in spec:
        pkg_name, req_ver = spec.rsplit("@", 1)
    else:
        pkg_name, req_ver = spec, ""
    pkg_ver = os.environ.get("MOCK_PKG_VER") or req_ver or os.environ.get("MOCK_DEFAULT_VER", "4.18.1")
    cli_ver = os.environ.get("MOCK_CLI_VER") or pkg_ver
    pkg_dir = prefix / "node_modules" / pkg_name
    pkg_dir.mkdir(parents=True, exist_ok=True)
    (pkg_dir / "package.json").write_text(json.dumps({"name": pkg_name, "version": pkg_ver}), encoding="utf-8")
    bin_dir = prefix / "node_modules/.bin"
    bin_dir.mkdir(parents=True, exist_ok=True)
    bin_file = bin_dir / "flood"
    bin_file.write_text(f"#!/bin/sh\nprintf '%s\\n' {json.dumps(cli_ver)}\n", encoding="utf-8")
    bin_file.chmod(0o755)
    sys.exit(0)

if cmd == "systemctl":
    sub = args[0] if args else ""
    units = [a.removesuffix(".service") for a in args[1:] if not a.startswith("-")]
    if sub == "is-active":
        active = all((root / f"active-{u}").exists() for u in units)
        sys.exit(0 if active else 3)
    if sub == "is-enabled":
        sys.exit(0 if all((root / f"enabled-{u}").exists() for u in units) else 1)
    if sub == "show":
        u = units[0] if units else ""
        active = (root / f"active-{u}").exists()
        print("LoadState=loaded")
        print("ActiveState=" + ("active" if active else "inactive"))
        print("MainPID=" + ("1234" if active else "0"))
        print("UnitFileState=" + ("enabled" if (root / f"enabled-{u}").exists() else "disabled"))
        sys.exit(0)
    if sub == "stop":
        for u in units:
            (root / f"active-{u}").unlink(missing_ok=True)
        sys.exit(0)
    if sub in ("start", "restart"):
        for u in units:
            (root / f"active-{u}").touch()
        sys.exit(0)
    if sub == "enable":
        for u in units:
            (root / f"enabled-{u}").touch()
            if "--now" in args:
                (root / f"active-{u}").touch()
        sys.exit(0)
    if sub == "disable":
        for u in units:
            (root / f"enabled-{u}").unlink(missing_ok=True)
        sys.exit(0)
    sys.exit(0)

if cmd == "curl":
    url = next((a for a in reversed(args) if a.startswith(("http://", "https://"))), "")
    out_path = None
    for i, a in enumerate(args):
        if a == "-o" and i + 1 < len(args):
            out_path = Path(args[i + 1])
    if url.startswith(("http://127.0.0.1:", "https://127.0.0.1:")):
        if "-w" in args:
            sys.stdout.write("200")
        sys.exit(0)
    routes = json.loads((root / "curl_routes.json").read_text(encoding="utf-8"))
    if url not in routes:
        sys.stderr.write(f"curl: (22) 404 Not Found: {url}\n")
        sys.exit(22)
    entry = routes[url]
    if entry.get("status", 200) != 200:
        sys.stderr.write(f"curl: (22) HTTP {entry['status']}: {url}\n")
        sys.exit(22)
    data = entry["body"].encode("utf-8")
    if out_path is not None:
        out_path.parent.mkdir(parents=True, exist_ok=True)
        out_path.write_bytes(data)
    else:
        sys.stdout.buffer.write(data)
    sys.exit(0)

raise RuntimeError(f"Unexpected mock command: {cmd} {args}")
'''


@unittest.skipUnless(shutil.which("bash") and os.name == "posix", "Requires Linux Bash")
class FloodUpdateChannelTests(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory(prefix="af-flood-chan-")
        self.addCleanup(self.tmp.cleanup)
        self.root = Path(self.tmp.name)
        for rel in (
            "mock-bin",
            "packages",
            "etc/systemd/system",
            "opt",
            "var/lib/flood",
            "var/backups/aetherflow-recovery",
            "var/log/aetherflow",
            "usr/local/bin",
            "usr/bin",
            "install",
            "tmp",
        ):
            (self.root / rel).mkdir(parents=True, exist_ok=True)
        (self.root / "var/backups/aetherflow-recovery").chmod(0o700)

        common_src = read_common_sh_source()
        common_src = replace_paths_once(
            common_src,
            {
                "/var/log/aetherflow": str(self.root / "var/log/aetherflow"),
                "/var/lib/aetherflow": str(self.root / "var/lib/aetherflow"),
                "/var/backups/aetherflow-recovery": str(self.root / "var/backups/aetherflow-recovery"),
                "/install": str(self.root / "install"),
                "/etc/systemd/system": str(self.root / "etc/systemd/system"),
                "/opt/AetherFlow": str(self.root / "opt/AetherFlow"),
            },
        )
        (self.root / "packages/real-common.sh").write_text(common_src, encoding="utf-8")
        (self.root / "packages/common.sh").write_text(
            f'''export AF_SKIP_COMMON_INIT=1
source "{self.root}/packages/real-common.sh"
export PATH="{self.root}/mock-bin:$PATH"
require_root() {{ :; }}
load_master_credentials() {{ :; }}
ensure_node() {{ :; }}
af_local_readiness_python() {{ return 0; }}
wait_for_service_ready() {{ return 0; }}
''',
            encoding="utf-8",
        )

        for name in (
            "apt-get", "chown", "id", "useradd", "usermod", "getent",
            "node", "dpkg", "npm", "systemctl", "curl",
        ):
            shim = self.root / "mock-bin" / name
            shim.write_text(MOCK_SHIM, encoding="utf-8")
            shim.chmod(0o755)

        installer_src = INSTALLER.read_text(encoding="utf-8")
        installer_src = replace_paths_once(
            installer_src,
            {
                "/opt/flood": str(self.root / "opt/flood"),
                "/var/lib/flood": str(self.root / "var/lib/flood"),
                "/var/log/aetherflow": str(self.root / "var/log/aetherflow"),
                "/usr/local/bin/flood": str(self.root / "usr/local/bin/flood"),
                "/usr/bin/flood": str(self.root / "usr/bin/flood"),
                "/etc/systemd/system/flood.service": str(self.root / "etc/systemd/system/flood.service"),
                "/install": str(self.root / "install"),
                "${SELF_DIR}/../../common.sh": str(self.root / "packages/common.sh"),
            },
        )
        self.script = self.root / "installpackage-flood.sh"
        self.script.write_text(installer_src, encoding="utf-8")
        self.script.chmod(0o755)

        self.routes: dict[str, dict] = {}
        self.configure_default_routes()

    def configure_default_routes(self, master_ver: str = NIGHTLY_VER_NEW):
        self.routes = {
            "https://registry.npmjs.org/-/package/@jesec%2Fflood/dist-tags": {
                "body": json.dumps({"latest": FROZEN_LATEST_VER, "master": master_ver})
            },
            f"https://registry.npmjs.org/@jesec%2Fflood/{NIGHTLY_VER_OLD}": {
                "body": json.dumps(make_npm_version_meta(NIGHTLY_VER_OLD))
            },
            f"https://registry.npmjs.org/@jesec%2Fflood/{NIGHTLY_VER_NEW}": {
                "body": json.dumps(make_npm_version_meta(NIGHTLY_VER_NEW))
            },
        }

    def run_installer(self, **extra_env) -> subprocess.CompletedProcess[str]:
        (self.root / "curl_routes.json").write_text(json.dumps(self.routes), encoding="utf-8")
        (self.root / "commands.jsonl").unlink(missing_ok=True)
        env = {
            **os.environ,
            "PATH": f"{self.root}/mock-bin:/usr/bin:/bin",
            "AF_TEST_ROOT": str(self.root),
            "AF_TEST_HELPERS_DIR": str(ROOT / "tests"),
            "AF_RECOVERY_ROOT": str(self.root / "var/backups/aetherflow-recovery"),
            "AF_TRANSACTION_ROOT": str(self.root / "var/backups/aetherflow-recovery"),
            "AF_TEST_DISABLE_DETACHED_HELPERS": "1",
            "LOCK_DIR": str(self.root / "install"),
            "TMPDIR": str(self.root / "tmp"),
        }
        for key in ("AF_UPDATE_CHANNEL", "AF_TARGET_VERSION", "AF_CHANNEL_SWITCH", "AF_VERSION_SCHEME", "AF_ALLOW_DOWNGRADE"):
            env.pop(key, None)
        for key, value in extra_env.items():
            if value is None:
                env.pop(key, None)
            else:
                env[key] = value
        return subprocess.run(["bash", str(self.script)], env=env, capture_output=True, text=True, timeout=30)

    def read_commands(self) -> list[list[str]]:
        path = self.root / "commands.jsonl"
        return [json.loads(line) for line in path.read_text(encoding="utf-8").splitlines()] if path.exists() else []

    def test_stable_behavior_unchanged_and_no_in_app_updater(self):
        res = self.run_installer()
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        self.assertEqual((self.root / "var/lib/flood/.af-version").read_text(encoding="utf-8").strip(), STABLE_VER)
        npm_calls = [cmd for cmd in self.read_commands() if cmd[0] == "npm"]
        self.assertEqual(len(npm_calls), 1)
        self.assertEqual(npm_calls[0][-1], "flood")
        curl_urls = [
            arg for cmd in self.read_commands() if cmd[0] == "curl"
            for arg in cmd[1:] if arg.startswith("https://")
        ]
        self.assertFalse(any("registry.npmjs.org" in u for u in curl_urls), curl_urls)
        unit_text = (self.root / "etc/systemd/system/flood.service").read_text(encoding="utf-8")
        self.assertNotIn("auto-update", unit_text.lower())

        # Stable with exact AF_TARGET_VERSION pins flood@4.18.1
        res_pin = self.run_installer(AF_UPDATE_CHANNEL="stable", AF_TARGET_VERSION=STABLE_VER)
        self.assertEqual(res_pin.returncode, 0, res_pin.stdout + res_pin.stderr)
        npm_pin = [cmd for cmd in self.read_commands() if cmd[0] == "npm"]
        self.assertEqual(npm_pin[0][-1], f"flood@{STABLE_VER}")

    def test_nightly_without_target_version_resolves_master_dist_tag_and_checks_integrity(self):
        res = self.run_installer(AF_UPDATE_CHANNEL="nightly", AF_VERSION_SCHEME="synthetic_commit")
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        self.assertEqual(
            (self.root / "var/lib/flood/.af-version").read_text(encoding="utf-8").strip(),
            NIGHTLY_VER_NEW,
        )
        npm_calls = [cmd for cmd in self.read_commands() if cmd[0] == "npm"]
        self.assertEqual(len(npm_calls), 1)
        self.assertIn("--save-exact", npm_calls[0])
        self.assertEqual(npm_calls[0][-1], f"@jesec/flood@{NIGHTLY_VER_NEW}")
        curl_urls = [
            arg for cmd in self.read_commands() if cmd[0] == "curl"
            for arg in cmd[1:] if arg.startswith("https://")
        ]
        self.assertIn("https://registry.npmjs.org/-/package/@jesec%2Fflood/dist-tags", curl_urls)
        self.assertIn(f"https://registry.npmjs.org/@jesec%2Fflood/{NIGHTLY_VER_NEW}", curl_urls)

    def test_nightly_with_target_version_pins_exact_version_without_dist_tags_lookup(self):
        res = self.run_installer(
            AF_UPDATE_CHANNEL="nightly",
            AF_VERSION_SCHEME="synthetic_commit",
            AF_TARGET_VERSION=NIGHTLY_VER_OLD,
        )
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        self.assertEqual(
            (self.root / "var/lib/flood/.af-version").read_text(encoding="utf-8").strip(),
            NIGHTLY_VER_OLD,
        )
        curl_urls = [
            arg for cmd in self.read_commands() if cmd[0] == "curl"
            for arg in cmd[1:] if arg.startswith("https://")
        ]
        self.assertNotIn("https://registry.npmjs.org/-/package/@jesec%2Fflood/dist-tags", curl_urls)
        self.assertIn(f"https://registry.npmjs.org/@jesec%2Fflood/{NIGHTLY_VER_OLD}", curl_urls)
        npm_calls = [cmd for cmd in self.read_commands() if cmd[0] == "npm"]
        self.assertEqual(npm_calls[0][-1], f"@jesec/flood@{NIGHTLY_VER_OLD}")

    def test_channel_switch_and_nightly_commit_progression(self):
        # 1) Stable 4.18.1
        res_s = self.run_installer(AF_UPDATE_CHANNEL="stable")
        self.assertEqual(res_s.returncode, 0, res_s.stdout + res_s.stderr)

        # 2) Without AF_CHANNEL_SWITCH=1, 4.18.1 -> 0.0.0-master.ac93213 is rejected and rolled back.
        refused = self.run_installer(
            AF_UPDATE_CHANNEL="nightly",
            AF_VERSION_SCHEME="synthetic_commit",
            AF_CHANNEL_SWITCH="0",
            AF_TARGET_VERSION=NIGHTLY_VER_OLD,
        )
        self.assertNotEqual(refused.returncode, 0)
        self.assertEqual((self.root / "var/lib/flood/.af-version").read_text(encoding="utf-8").strip(), STABLE_VER)

        # 3) With AF_CHANNEL_SWITCH=1, stable -> nightly succeeds.
        switched = self.run_installer(
            AF_UPDATE_CHANNEL="nightly",
            AF_VERSION_SCHEME="synthetic_commit",
            AF_CHANNEL_SWITCH="1",
            AF_TARGET_VERSION=NIGHTLY_VER_OLD,
        )
        self.assertEqual(switched.returncode, 0, switched.stdout + switched.stderr)
        self.assertEqual(
            (self.root / "var/lib/flood/.af-version").read_text(encoding="utf-8").strip(),
            NIGHTLY_VER_OLD,
        )

        # 4) Nightly -> nightly where new SHA sorts lexicographically lower (a4c37f4 < ac93213) succeeds.
        n2 = self.run_installer(
            AF_UPDATE_CHANNEL="nightly",
            AF_VERSION_SCHEME="synthetic_commit",
            AF_CHANNEL_SWITCH="0",
            AF_TARGET_VERSION=NIGHTLY_VER_NEW,
        )
        self.assertEqual(n2.returncode, 0, n2.stdout + n2.stderr)
        self.assertEqual(
            (self.root / "var/lib/flood/.af-version").read_text(encoding="utf-8").strip(),
            NIGHTLY_VER_NEW,
        )

        # 5) Switch back to stable 4.19.0 with AF_CHANNEL_SWITCH=1.
        back = self.run_installer(
            AF_UPDATE_CHANNEL="stable",
            AF_VERSION_SCHEME="synthetic_commit",
            AF_CHANNEL_SWITCH="1",
            AF_TARGET_VERSION=STABLE_NEXT,
        )
        self.assertEqual(back.returncode, 0, back.stdout + back.stderr)
        self.assertEqual((self.root / "var/lib/flood/.af-version").read_text(encoding="utf-8").strip(), STABLE_NEXT)

    def test_fail_closed_on_bad_version_or_missing_integrity(self):
        # Invalid channel
        bad_chan = self.run_installer(AF_UPDATE_CHANNEL="next")
        self.assertNotEqual(bad_chan.returncode, 0)
        self.assertIn("Invalid AF_UPDATE_CHANNEL", bad_chan.stderr)

        # Stable SemVer rejected on nightly
        bad_ver = self.run_installer(AF_UPDATE_CHANNEL="nightly", AF_TARGET_VERSION=STABLE_VER)
        self.assertNotEqual(bad_ver.returncode, 0)
        self.assertIn("0.0.0-master.<sha>", bad_ver.stderr)

        # Floating tag rejected on nightly
        floating = self.run_installer(AF_UPDATE_CHANNEL="nightly", AF_TARGET_VERSION="master")
        self.assertNotEqual(floating.returncode, 0)

        # Missing master dist-tag
        self.routes["https://registry.npmjs.org/-/package/@jesec%2Fflood/dist-tags"] = {
            "body": json.dumps({"latest": FROZEN_LATEST_VER})
        }
        no_master = self.run_installer(AF_UPDATE_CHANNEL="nightly")
        self.assertNotEqual(no_master.returncode, 0)
        self.assertEqual([c for c in self.read_commands() if c[0] == "npm"], [])

        # Missing dist.integrity
        self.configure_default_routes()
        self.routes[f"https://registry.npmjs.org/@jesec%2Fflood/{NIGHTLY_VER_NEW}"] = {
            "body": json.dumps(make_npm_version_meta(NIGHTLY_VER_NEW, integrity=None))
        }
        no_sri = self.run_installer(AF_UPDATE_CHANNEL="nightly")
        self.assertNotEqual(no_sri.returncode, 0)
        self.assertIn("integrity", no_sri.stderr)
        self.assertEqual([c for c in self.read_commands() if c[0] == "npm"], [])

        # Weak SHA-1 integrity rejected
        self.routes[f"https://registry.npmjs.org/@jesec%2Fflood/{NIGHTLY_VER_NEW}"] = {
            "body": json.dumps(make_npm_version_meta(NIGHTLY_VER_NEW, integrity="sha1-AAAAAAAAAAAAAAAAAAAAAAAAAAA="))
        }
        weak_sri = self.run_installer(AF_UPDATE_CHANNEL="nightly")
        self.assertNotEqual(weak_sri.returncode, 0)
        self.assertEqual([c for c in self.read_commands() if c[0] == "npm"], [])

        # Non-HTTPS / untrusted tarball URL rejected
        self.routes[f"https://registry.npmjs.org/@jesec%2Fflood/{NIGHTLY_VER_NEW}"] = {
            "body": json.dumps(make_npm_version_meta(NIGHTLY_VER_NEW, tarball="http://evil.example/flood.tgz"))
        }
        bad_tarball = self.run_installer(AF_UPDATE_CHANNEL="nightly")
        self.assertNotEqual(bad_tarball.returncode, 0)
        self.assertEqual([c for c in self.read_commands() if c[0] == "npm"], [])

        # Metadata version mismatch rejected
        self.routes[f"https://registry.npmjs.org/@jesec%2Fflood/{NIGHTLY_VER_NEW}"] = {
            "body": json.dumps(make_npm_version_meta(NIGHTLY_VER_OLD))
        }
        ver_mismatch = self.run_installer(AF_UPDATE_CHANNEL="nightly", AF_TARGET_VERSION=NIGHTLY_VER_NEW)
        self.assertNotEqual(ver_mismatch.returncode, 0)
        self.assertEqual([c for c in self.read_commands() if c[0] == "npm"], [])


if __name__ == "__main__":
    unittest.main()
