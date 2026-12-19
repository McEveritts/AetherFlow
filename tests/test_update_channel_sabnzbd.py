#!/usr/bin/env python3
"""Update-channel (Stable / Nightly) installer tests for SABnzbd."""

import hashlib
import io
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tarfile
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
from installer_test_helpers import ROOT, installer_common_functions

REBASE_PREFIXES = (
    "/opt",
    "/var",
    "/etc",
    "/usr/local",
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


def build_sab_tarball(version: str) -> bytes:
    buf = io.BytesIO()
    with tarfile.open(fileobj=buf, mode="w:gz") as tf:
        for rel, body, mode in (
            (f"SABnzbd-{version}/SABnzbd.py", f"#!/usr/bin/env python3\n# {version}\n".encode(), 0o755),
            (f"SABnzbd-{version}/requirements.txt", b"\n", 0o644),
        ):
            info = tarfile.TarInfo(rel)
            info.size = len(body)
            info.mode = mode
            tf.addfile(info, io.BytesIO(body))
    return buf.getvalue()


MOCK_BIN = r'''#!/usr/bin/python3
import hashlib
import json
import os
import pathlib
import shutil
import sys

root = pathlib.Path(os.environ["AF_SAB_TEST_ROOT"])
cmd = pathlib.Path(sys.argv[0]).name
args = sys.argv[1:]

with (root / "commands.jsonl").open("a", encoding="utf-8") as fh:
    fh.write(json.dumps([cmd, *args]) + "\n")

if cmd == "curl":
    url = next((a for a in reversed(args) if a.startswith("http://") or a.startswith("https://")), "")
    out = args[args.index("-o") + 1] if "-o" in args else None

    if "github.com/sabnzbd/sabnzbd/releases/latest" in url and "-w" in args:
        tag = os.environ.get("MOCK_STABLE_TAG", "5.2.0")
        sys.stdout.write(f"https://github.com/sabnzbd/sabnzbd/releases/tag/{tag}")
        sys.exit(0)

    if "api.github.com/repos/sabnzbd/sabnzbd/releases?" in url:
        payload = os.environ.get("MOCK_GH_RELEASES_JSON", "[]") if "page=1" in url else "[]"
        if out:
            pathlib.Path(out).write_text(payload, encoding="utf-8")
        else:
            sys.stdout.write(payload)
        sys.exit(0)

    if "api.github.com/repos/sabnzbd/sabnzbd/releases/tags/" in url:
        tag = url.rsplit("/tags/", 1)[1]
        if os.environ.get("MOCK_MISSING_DIGEST") == "1":
            rel = {
                "tag_name": tag,
                "assets": [
                    {
                        "name": f"SABnzbd-{tag}-src.tar.gz",
                        "browser_download_url": f"https://github.com/sabnzbd/sabnzbd/releases/download/{tag}/SABnzbd-{tag}-src.tar.gz",
                    }
                ],
            }
        else:
            digest = os.environ.get("MOCK_ASSET_SHA256", "")
            rel = {
                "tag_name": tag,
                "assets": [
                    {
                        "name": f"SABnzbd-{tag}-src.tar.gz",
                        "browser_download_url": f"https://github.com/sabnzbd/sabnzbd/releases/download/{tag}/SABnzbd-{tag}-src.tar.gz",
                        "digest": f"sha256:{digest}",
                    }
                ],
            }
        payload = json.dumps(rel)
        if out:
            pathlib.Path(out).write_text(payload, encoding="utf-8")
        else:
            sys.stdout.write(payload)
        sys.exit(0)

    if "github.com/sabnzbd/sabnzbd/releases/download/" in url and url.endswith("-src.tar.gz"):
        src_tar = root / "fixture-sab.tar.gz"
        if out:
            shutil.copyfile(src_tar, out)
        else:
            sys.stdout.buffer.write(src_tar.read_bytes())
        sys.exit(0)

    # Checksum sidecar fallback URLs (should fail closed when digest is missing)
    sys.exit(22)

if cmd == "python3":
    if len(args) >= 3 and args[0] == "-m" and args[1] == "venv":
        venv_dir = pathlib.Path(args[2])
        (venv_dir / "bin").mkdir(parents=True, exist_ok=True)
        for tool in ("python3", "python", "pip"):
            p = venv_dir / "bin" / tool
            p.write_text("#!/bin/sh\nexit 0\n", encoding="utf-8")
            p.chmod(0o755)
        sys.exit(0)
    os.execv(os.environ["AF_REAL_PYTHON"], [os.environ["AF_REAL_PYTHON"], *args])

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

if cmd in ("apt-get", "chown", "id", "useradd", "flock", "sleep", "runuser", "pkill"):
    sys.exit(0)

raise RuntimeError(f"Unexpected mock command: {cmd} {args}")
'''


class SabnzbdUpdateChannelTests(unittest.TestCase):
    def setUp(self):
        self._tmp = tempfile.TemporaryDirectory(prefix="af-sab-chan-")
        self.addCleanup(self._tmp.cleanup)
        self.root = Path(self._tmp.name)
        for rel in (
            "mock-bin",
            "opt/AetherFlow/packages",
            "var/log/aetherflow",
            "var/lib/sabnzbd",
            "var/backups",
            "var/tmp",
            "etc/systemd/system",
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
get_base_domain() {{ :; }}
derive_app_password() {{ printf 'derived-sab-pass\\n'; }}
set_config_file_mode() {{ chmod "$1" "$2" 2>/dev/null || true; }}
write_lock() {{ touch "{self.root}/install/.$1.lock"; }}
'''
            + rebase(
                installer_common_functions(
                    "github_latest_tag",
                    "set_config_value",
                    "write_config_file",
                    "retained_bind_address",
                ),
                self.root,
            )
            + "\nwait_for_service_ready() { :; }\n",
            encoding="utf-8",
        )

        for name in (
            "apt-get", "chown", "id", "useradd", "curl", "python3",
            "systemctl", "flock", "sleep", "runuser", "pkill",
        ):
            p = self.root / "mock-bin" / name
            p.write_text(MOCK_BIN, encoding="utf-8")
            p.chmod(0o755)

        src = (ROOT / "packages/package/install/installpackage-sabnzbd").read_text(encoding="utf-8")
        self.script = self.root / "installpackage-sabnzbd.sh"
        self.script.write_text(rebase(src, self.root), encoding="utf-8")

    def stage_tarball(self, version: str) -> str:
        blob = build_sab_tarball(version)
        (self.root / "fixture-sab.tar.gz").write_bytes(blob)
        return hashlib.sha256(blob).hexdigest()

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
                "AF_ALLOW_DOWNGRADE",
                "AF_GITHUB_TOKEN",
                "GITHUB_TOKEN",
            )
        }
        env.update(
            {
                "PATH": f"{self.root}/mock-bin:/usr/bin:/bin",
                "TMPDIR": str(self.root / "tmp"),
                "AF_SAB_TEST_ROOT": str(self.root),
                "AF_REAL_PYTHON": sys.executable,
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
            timeout=25,
        )

    def read_commands(self):
        p = self.root / "commands.jsonl"
        if not p.exists():
            return []
        return [json.loads(line) for line in p.read_text(encoding="utf-8").splitlines()]

    def test_stable_unchanged_and_disables_check_new_rel(self):
        sha = self.stage_tarball("5.2.0")
        res = self.run_installer(
            AF_UPDATE_CHANNEL="stable",
            MOCK_STABLE_TAG="5.2.0",
            MOCK_ASSET_SHA256=sha,
        )
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        self.assertEqual((self.root / "opt/SABnzbd/.af-version").read_text(encoding="utf-8").strip(), "5.2.0")
        ini = (self.root / "var/lib/sabnzbd/sabnzbd.ini").read_text(encoding="utf-8")
        self.assertRegex(ini, r"(?m)^check_new_rel\s*=\s*0$")

    def test_nightly_with_target_version_downloads_verified_rc_and_disables_updater(self):
        # Pre-seed an existing sabnzbd.ini with check_new_rel = 1 to verify updates flip it to 0
        ini_path = self.root / "var/lib/sabnzbd/sabnzbd.ini"
        ini_path.write_text("[misc]\nport = 8085\nhost = 127.0.0.1\ncheck_new_rel = 1\n", encoding="utf-8")
        ini_path.chmod(0o600)

        sha = self.stage_tarball("5.2.0RC4")
        res = self.run_installer(
            AF_UPDATE_CHANNEL="nightly",
            AF_VERSION_SCHEME="pep440",
            AF_TARGET_VERSION="5.2.0RC4",
            MOCK_ASSET_SHA256=sha,
        )
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        self.assertEqual((self.root / "opt/SABnzbd/.af-version").read_text(encoding="utf-8").strip(), "5.2.0RC4")
        ini = ini_path.read_text(encoding="utf-8")
        self.assertRegex(ini, r"(?m)^check_new_rel\s*=\s*0$")
        self.assertEqual(ini_path.stat().st_mode & 0o777, 0o600)
        urls = [a for c in self.read_commands() if c[0] == "curl" for a in c[1:] if a.startswith("https://")]
        self.assertIn(
            "https://github.com/sabnzbd/sabnzbd/releases/download/5.2.0RC4/SABnzbd-5.2.0RC4-src.tar.gz",
            urls,
        )

    def test_nightly_without_target_version_picks_highest_pep440_release(self):
        sha = self.stage_tarball("5.3.0Beta1")
        releases = [
            {"tag_name": "5.2.0", "draft": False, "prerelease": False},
            {"tag_name": "5.2.0RC4", "draft": False, "prerelease": True},
            {"tag_name": "5.3.0Beta1", "draft": False, "prerelease": True},
            {"tag_name": "5.4.0Alpha1", "draft": True, "prerelease": True},
        ]
        res = self.run_installer(
            AF_UPDATE_CHANNEL="nightly",
            AF_VERSION_SCHEME="pep440",
            MOCK_GH_RELEASES_JSON=json.dumps(releases),
            MOCK_ASSET_SHA256=sha,
        )
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        self.assertEqual((self.root / "opt/SABnzbd/.af-version").read_text(encoding="utf-8").strip(), "5.3.0Beta1")

    def test_channel_switch_and_pep440_prerelease_to_final_receipt(self):
        # 5.2.0Beta2 -> 5.2.0RC4 -> 5.2.0 (pep440 progression + channel switch)
        (self.root / "opt/SABnzbd").mkdir(parents=True, exist_ok=True)
        (self.root / "opt/SABnzbd/.af-version").write_text("5.2.0RC4\n", encoding="utf-8")
        sha = self.stage_tarball("5.2.0")
        res = self.run_installer(
            AF_UPDATE_CHANNEL="stable",
            AF_CHANNEL_SWITCH="1",
            AF_VERSION_SCHEME="pep440",
            AF_TARGET_VERSION="5.2.0",
            MOCK_ASSET_SHA256=sha,
        )
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        self.assertEqual((self.root / "opt/SABnzbd/.af-version").read_text(encoding="utf-8").strip(), "5.2.0")
        self.assertIn("Channel switch", res.stderr)

        # Downgrade 5.2.0 -> 5.2.0RC4 without AF_CHANNEL_SWITCH is refused
        sha_rc = self.stage_tarball("5.2.0RC4")
        res_down = self.run_installer(
            AF_UPDATE_CHANNEL="nightly",
            AF_CHANNEL_SWITCH="0",
            AF_VERSION_SCHEME="pep440",
            AF_TARGET_VERSION="5.2.0RC4",
            MOCK_ASSET_SHA256=sha_rc,
        )
        self.assertNotEqual(res_down.returncode, 0)
        self.assertIn("Refusing to downgrade", res_down.stderr)

    def test_nightly_fails_closed_on_missing_digest_or_bad_version(self):
        self.stage_tarball("5.2.0RC4")
        log_path = self.root / "var/log/aetherflow/install-sabnzbd.log"
        res_missing = self.run_installer(
            AF_UPDATE_CHANNEL="nightly",
            AF_VERSION_SCHEME="pep440",
            AF_TARGET_VERSION="5.2.0RC4",
            MOCK_MISSING_DIGEST="1",
        )
        self.assertNotEqual(res_missing.returncode, 0)
        combined = res_missing.stderr + (log_path.read_text(encoding="utf-8") if log_path.exists() else "")
        self.assertIn("SHA-256", combined)

        res_mismatch = self.run_installer(
            AF_UPDATE_CHANNEL="nightly",
            AF_VERSION_SCHEME="pep440",
            AF_TARGET_VERSION="5.2.0RC4",
            MOCK_ASSET_SHA256="0" * 64,
        )
        self.assertNotEqual(res_mismatch.returncode, 0)
        combined = res_mismatch.stderr + (log_path.read_text(encoding="utf-8") if log_path.exists() else "")
        self.assertIn("mismatch", combined.lower())

        for bad_ver in ("latest", "5.2.0-rc4", "5.2.0rc4", "5.2.0;id"):
            with self.subTest(bad_ver=bad_ver):
                res_bad = self.run_installer(
                    AF_UPDATE_CHANNEL="nightly",
                    AF_VERSION_SCHEME="pep440",
                    AF_TARGET_VERSION=bad_ver,
                )
                self.assertNotEqual(res_bad.returncode, 0)

        res_bad_chan = self.run_installer(AF_UPDATE_CHANNEL="beta")
        self.assertNotEqual(res_bad_chan.returncode, 0)
        self.assertIn("Invalid AF_UPDATE_CHANNEL", res_bad_chan.stderr)


if __name__ == "__main__":
    unittest.main()
