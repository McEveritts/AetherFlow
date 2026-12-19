#!/usr/bin/env python3
"""Update-channel (Stable / Nightly) installer tests for Home Assistant."""

import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
from installer_test_helpers import ROOT, installer_common_functions

REBASE_PREFIXES = (
    "/opt",
    "/var",
    "/etc",
    "/usr/local",
    "/srv",
    "/home",
    "/run",
    "/install",
    "/tmp",
)
REBASE_PATTERN = re.compile(
    r"(?<![\w/.-])("
    + "|".join(re.escape(prefix) for prefix in REBASE_PREFIXES)
    + r")(?=/|[^\w.-]|$)"
)


def rebase(source: str, root: Path) -> str:
    return REBASE_PATTERN.sub(lambda m: str(root) + m.group(0), source)


MOCK_BIN = r'''#!/usr/bin/env python3
import json
import os
import pathlib
import stat
import sys

root = pathlib.Path(os.environ["AF_HA_TEST_ROOT"])
cmd = pathlib.Path(sys.argv[0]).name
args = sys.argv[1:]

with (root / "commands.jsonl").open("a", encoding="utf-8") as fh:
    fh.write(json.dumps([cmd, *args]) + "\n")

if cmd == "curl":
    url = next((a for a in reversed(args) if a.startswith("http://") or a.startswith("https://")), "")
    out = args[args.index("-o") + 1] if "-o" in args else None
    if "api.github.com/repos/home-assistant/core/releases" in url:
        page = "2" if "page=2" in url else "1"
        if page == "1":
            payload = os.environ.get("MOCK_GH_RELEASES_JSON", "[]")
        else:
            payload = "[]"
        if out:
            pathlib.Path(out).write_text(payload, encoding="utf-8")
        else:
            sys.stdout.write(payload)
        sys.exit(0)
    if "pypi.org/pypi/homeassistant/" in url:
        if os.environ.get("MOCK_PYPI_FAIL") == "1":
            sys.exit(22)
        payload = os.environ.get("MOCK_PYPI_JSON", "{}")
        if out:
            pathlib.Path(out).write_text(payload, encoding="utf-8")
        else:
            sys.stdout.write(payload)
        sys.exit(0)
    if "files.pythonhosted.org/" in url:
        blob = os.environ.get("MOCK_WHEEL_BYTES", "fake-homeassistant-wheel-payload").encode("utf-8")
        if out:
            pathlib.Path(out).write_bytes(blob)
        else:
            sys.stdout.buffer.write(blob)
        sys.exit(0)
    sys.stderr.write(f"Unexpected curl URL: {url}\n")
    sys.exit(22)

if cmd == "sudo":
    stdin_script = sys.stdin.read()
    with (root / "sudo_invocations.jsonl").open("a", encoding="utf-8") as fh:
        fh.write(json.dumps({"args": args, "stdin": stdin_script}) + "\n")
    bin_dir = root / "srv/homeassistant/bin"
    bin_dir.mkdir(parents=True, exist_ok=True)
    for tool in ("python", "pip"):
        p = bin_dir / tool
        p.write_text("#!/bin/sh\nexit 0\n", encoding="utf-8")
        p.chmod(0o755)
    hass_ver = os.environ.get("MOCK_HASS_VERSION", "2026.12.2")
    hass = bin_dir / "hass"
    hass.write_text(f"#!/bin/sh\nprintf '%s\\n' {json.dumps(hass_ver)}\n", encoding="utf-8")
    hass.chmod(0o755)
    sys.exit(0)

if cmd == "systemctl":
    sub = args[0] if args else ""
    units = [a.removesuffix(".service") for a in args[1:] if not a.startswith("-")]
    if sub == "is-active":
        active = all((root / f"active-{u}").exists() for u in units)
        sys.exit(0 if active else 3)
    if sub == "is-enabled":
        enabled = all((root / f"enabled-{u}").exists() for u in units)
        sys.exit(0 if enabled else 1)
    if sub == "show":
        unit = units[0] if units else ""
        active = (root / f"active-{unit}").exists()
        print("LoadState=loaded")
        print("ActiveState=" + ("active" if active else "inactive"))
        print("MainPID=" + ("1234" if active else "0"))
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
    sys.exit(0)

if cmd in ("apt-get", "chown", "id", "useradd", "flock", "sleep"):
    sys.exit(0)

raise RuntimeError(f"Unexpected mock command: {cmd} {args}")
'''


class HomeAssistantUpdateChannelTests(unittest.TestCase):
    def setUp(self):
        self._tmp = tempfile.TemporaryDirectory(prefix="af-ha-chan-")
        self.addCleanup(self._tmp.cleanup)
        self.root = Path(self._tmp.name)
        for rel in (
            "mock-bin",
            "opt/AetherFlow/packages",
            "var/log/aetherflow",
            "var/backups",
            "var/tmp",
            "etc/systemd/system",
            "srv",
            "home/homeassistant/.homeassistant",
            "run/lock",
            "install",
            "tmp",
        ):
            (self.root / rel).mkdir(parents=True, exist_ok=True)

        common = self.root / "opt/AetherFlow/packages/common.sh"
        common.write_text(
            f'''set -euo pipefail
MASTER_USER=operator
MASTER_PASS="fixture-pass"
require_root() {{ :; }}
load_master_credentials() {{ :; }}
log_info() {{ printf '%s\\n' "$*" >> "$LOGFILE"; }}
log_error() {{ printf '%s\\n' "$*" >&2; }}
print_error() {{ printf '%s\\n' "$*" >&2; }}
print_warn() {{ printf '%s\\n' "$*" >&2; }}
report_progress() {{ :; }}
write_lock() {{ touch "{self.root}/install/.$1.lock"; }}
'''
            + rebase(
                installer_common_functions(
                    "github_latest_tag",
                    "set_config_value",
                ),
                self.root,
            ),
            encoding="utf-8",
        )

        for name in ("apt-get", "chown", "id", "useradd", "curl", "sudo", "systemctl", "flock", "sleep"):
            p = self.root / "mock-bin" / name
            p.write_text(MOCK_BIN, encoding="utf-8")
            p.chmod(0o755)

        src = (ROOT / "packages/package/install/installpackage-homeassistant").read_text(encoding="utf-8")
        self.script = self.root / "installpackage-homeassistant.sh"
        self.script.write_text(rebase(src, self.root), encoding="utf-8")

    def run_installer(self, **extra_env):
        env = {
            k: v
            for k, v in os.environ.items()
            if k
            not in (
                "AF_UPDATE_CHANNEL",
                "AF_CHANNEL_SWITCH",
                "AF_VERSION_SCHEME",
                "AF_TARGET_VERSION",
                "AF_PACKAGE_VERSION",
                "AETHERFLOW_PACKAGE_VERSION",
                "AF_ALLOW_DOWNGRADE",
                "AF_GITHUB_TOKEN",
                "GITHUB_TOKEN",
            )
        }
        env.update(
            {
                "PATH": f"{self.root}/mock-bin:/usr/bin:/bin",
                "TMPDIR": str(self.root / "tmp"),
                "AF_HA_TEST_ROOT": str(self.root),
                "TEST_ROOT": str(self.root),
                "AETHERFLOW_FS_ROOT": str(self.root),
                "AETHERFLOW_SKIP_ENV_FILES": "1",
            }
        )
        for k, v in extra_env.items():
            if v is None:
                env.pop(k, None)
            else:
                env[k] = v
        return subprocess.run(
            ["bash", str(self.script)],
            env=env,
            text=True,
            capture_output=True,
            timeout=20,
        )

    def make_pypi_json(self, version: str, payload: bytes, sha256: str | None = None, yanked: bool = False) -> str:
        digest = hashlib.sha256(payload).hexdigest() if sha256 is None else sha256
        return json.dumps(
            {
                "info": {"version": version},
                "urls": [
                    {
                        "packagetype": "bdist_wheel",
                        "filename": f"homeassistant-{version}-py3-none-any.whl",
                        "url": f"https://files.pythonhosted.org/packages/aa/bb/homeassistant-{version}-py3-none-any.whl",
                        "yanked": yanked,
                        "digests": {"sha256": digest} if digest is not None else {},
                    }
                ],
            }
        )

    def read_sudo_invocations(self):
        p = self.root / "sudo_invocations.jsonl"
        if not p.exists():
            return []
        return [json.loads(line) for line in p.read_text(encoding="utf-8").splitlines()]

    def read_commands(self):
        p = self.root / "commands.jsonl"
        if not p.exists():
            return []
        return [json.loads(line) for line in p.read_text(encoding="utf-8").splitlines()]

    def test_stable_path_unchanged(self):
        res = self.run_installer(
            AF_UPDATE_CHANNEL="stable",
            AF_TARGET_VERSION="2026.12.2",
            MOCK_HASS_VERSION="2026.12.2",
        )
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        receipt = (self.root / "srv/homeassistant/.af-version").read_text(encoding="utf-8").strip()
        self.assertEqual(receipt, "2026.12.2")
        sudos = self.read_sudo_invocations()
        self.assertEqual(len(sudos), 1)
        self.assertIn('pip install --upgrade "homeassistant==2026.12.2"', sudos[0]["stdin"])
        self.assertNotIn("--pre", sudos[0]["stdin"])
        curl_cmds = [c for c in self.read_commands() if c[0] == "curl"]
        self.assertEqual(curl_cmds, [])

    def test_nightly_with_target_version_verifies_sha256_and_passes_pre(self):
        wheel = b"verified-homeassistant-beta-wheel"
        pypi_json = self.make_pypi_json("2026.12.0b7", wheel)
        res = self.run_installer(
            AF_UPDATE_CHANNEL="nightly",
            AF_VERSION_SCHEME="pep440",
            AF_TARGET_VERSION="2026.12.0b7",
            MOCK_PYPI_JSON=pypi_json,
            MOCK_WHEEL_BYTES=wheel.decode("utf-8"),
            MOCK_HASS_VERSION="2026.12.0b7",
        )
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        receipt = (self.root / "srv/homeassistant/.af-version").read_text(encoding="utf-8").strip()
        self.assertEqual(receipt, "2026.12.0b7")
        sudos = self.read_sudo_invocations()
        self.assertEqual(len(sudos), 1)
        self.assertIn("--pre", sudos[0]["args"])
        self.assertTrue(
            any(a.endswith("homeassistant-2026.12.0b7-py3-none-any.whl") for a in sudos[0]["args"]),
            sudos[0]["args"],
        )

    def test_nightly_without_target_version_discovers_highest_pep440_release(self):
        wheel = b"verified-homeassistant-2027-beta-wheel"
        releases = [
            {"tag_name": "2026.12.2", "draft": False, "prerelease": False},
            {"tag_name": "2027.1.0b0", "draft": False, "prerelease": True},
            {"tag_name": "2027.1.0b2", "draft": False, "prerelease": True},
            {"tag_name": "2027.2.0b0", "draft": True, "prerelease": True},
        ]
        pypi_json = self.make_pypi_json("2027.1.0b2", wheel)
        res = self.run_installer(
            AF_UPDATE_CHANNEL="nightly",
            AF_VERSION_SCHEME="pep440",
            MOCK_GH_RELEASES_JSON=json.dumps(releases),
            MOCK_PYPI_JSON=pypi_json,
            MOCK_WHEEL_BYTES=wheel.decode("utf-8"),
            MOCK_HASS_VERSION="2027.1.0b2",
        )
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        receipt = (self.root / "srv/homeassistant/.af-version").read_text(encoding="utf-8").strip()
        self.assertEqual(receipt, "2027.1.0b2")
        sudos = self.read_sudo_invocations()
        self.assertIn("--pre", sudos[0]["args"])

    def test_nightly_final_release_omits_pre_flag(self):
        wheel = b"verified-homeassistant-final-wheel"
        pypi_json = self.make_pypi_json("2026.12.2", wheel)
        res = self.run_installer(
            AF_UPDATE_CHANNEL="nightly",
            AF_VERSION_SCHEME="pep440",
            AF_TARGET_VERSION="2026.12.2",
            MOCK_PYPI_JSON=pypi_json,
            MOCK_WHEEL_BYTES=wheel.decode("utf-8"),
            MOCK_HASS_VERSION="2026.12.2",
        )
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        sudos = self.read_sudo_invocations()
        self.assertNotIn("--pre", sudos[0]["args"])

    def test_channel_switch_receipt_transitions(self):
        # Seed installed 2026.12.0b7 -> upgrade to stable 2026.12.0 with pep440 scheme
        (self.root / "srv/homeassistant").mkdir(parents=True, exist_ok=True)
        (self.root / "srv/homeassistant/.af-version").write_text("2026.12.0b7\n", encoding="utf-8")
        res = self.run_installer(
            AF_UPDATE_CHANNEL="stable",
            AF_CHANNEL_SWITCH="1",
            AF_VERSION_SCHEME="pep440",
            AF_TARGET_VERSION="2026.12.0",
            MOCK_HASS_VERSION="2026.12.0",
        )
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        self.assertEqual(
            (self.root / "srv/homeassistant/.af-version").read_text(encoding="utf-8").strip(),
            "2026.12.0",
        )
        self.assertIn("Channel switch", res.stderr)

        # Real downgrade without AF_CHANNEL_SWITCH is rejected
        wheel = b"beta-wheel"
        res_down = self.run_installer(
            AF_UPDATE_CHANNEL="nightly",
            AF_CHANNEL_SWITCH="0",
            AF_VERSION_SCHEME="pep440",
            AF_TARGET_VERSION="2026.12.0b7",
            MOCK_PYPI_JSON=self.make_pypi_json("2026.12.0b7", wheel),
            MOCK_WHEEL_BYTES=wheel.decode("utf-8"),
            MOCK_HASS_VERSION="2026.12.0b7",
        )
        self.assertNotEqual(res_down.returncode, 0)
        self.assertIn("Refusing to downgrade", res_down.stderr)

    def test_nightly_fails_closed_on_missing_digest_or_mismatch(self):
        wheel = b"wheel-bytes"
        missing_digest_json = json.dumps(
            {
                "info": {"version": "2026.12.0b7"},
                "urls": [
                    {
                        "packagetype": "bdist_wheel",
                        "filename": "homeassistant-2026.12.0b7-py3-none-any.whl",
                        "url": "https://files.pythonhosted.org/packages/aa/bb/homeassistant-2026.12.0b7-py3-none-any.whl",
                        "yanked": False,
                        "digests": {},
                    }
                ],
            }
        )
        res_missing = self.run_installer(
            AF_UPDATE_CHANNEL="nightly",
            AF_VERSION_SCHEME="pep440",
            AF_TARGET_VERSION="2026.12.0b7",
            MOCK_PYPI_JSON=missing_digest_json,
            MOCK_WHEEL_BYTES=wheel.decode("utf-8"),
            MOCK_HASS_VERSION="2026.12.0b7",
        )
        self.assertNotEqual(res_missing.returncode, 0)
        self.assertIn("SHA-256", res_missing.stderr)

        bad_digest_json = self.make_pypi_json("2026.12.0b7", wheel, sha256="0" * 64)
        res_mismatch = self.run_installer(
            AF_UPDATE_CHANNEL="nightly",
            AF_VERSION_SCHEME="pep440",
            AF_TARGET_VERSION="2026.12.0b7",
            MOCK_PYPI_JSON=bad_digest_json,
            MOCK_WHEEL_BYTES=wheel.decode("utf-8"),
            MOCK_HASS_VERSION="2026.12.0b7",
        )
        self.assertNotEqual(res_mismatch.returncode, 0)
        log_path = self.root / "var/log/aetherflow/install-homeassistant.log"
        combined = res_mismatch.stderr + (log_path.read_text(encoding="utf-8") if log_path.exists() else "")
        self.assertIn("mismatch", combined.lower())

    def test_nightly_fails_closed_on_bad_version_or_bad_channel(self):
        for bad_ver in ("latest", "beta", "2026.12.0-beta.1", "2026.12.0;id"):
            with self.subTest(bad_ver=bad_ver):
                res = self.run_installer(
                    AF_UPDATE_CHANNEL="nightly",
                    AF_VERSION_SCHEME="pep440",
                    AF_TARGET_VERSION=bad_ver,
                )
                self.assertNotEqual(res.returncode, 0)

        res_bad_chan = self.run_installer(AF_UPDATE_CHANNEL="canary")
        self.assertNotEqual(res_bad_chan.returncode, 0)
        self.assertIn("Invalid AF_UPDATE_CHANNEL", res_bad_chan.stderr)


if __name__ == "__main__":
    unittest.main()
