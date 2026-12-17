import hashlib
import io
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tarfile
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
from installer_test_helpers import read_common_sh_source, replace_paths_once


ROOT = Path(__file__).resolve().parents[1]
INSTALLER = ROOT / "packages/package/install/installpackage-vaultwarden"

STABLE_VER = "1.37.5"
NIGHTLY_VER_A = "1.37.5-d181d2a2"
NIGHTLY_VER_B = "1.37.5-37b3da1b"
REGISTRY_BASE = "https://ghcr.io/v2/dani-garcia/vaultwarden/"


def make_vaultwarden_layer(version: str) -> bytes:
    buf = io.BytesIO()
    with tarfile.open(fileobj=buf, mode="w:gz") as tf:
        binary = f"#!/bin/sh\necho 'Vaultwarden {version}'\n".encode("utf-8")
        info = tarfile.TarInfo("vaultwarden")
        info.size = len(binary)
        info.mode = 0o755
        tf.addfile(info, io.BytesIO(binary))

        wv_dir = tarfile.TarInfo("web-vault")
        wv_dir.type = tarfile.DIRTYPE
        wv_dir.mode = 0o755
        tf.addfile(wv_dir)

        index_html = b"<html>web-vault</html>\n"
        idx_info = tarfile.TarInfo("web-vault/index.html")
        idx_info.size = len(index_html)
        idx_info.mode = 0o644
        tf.addfile(idx_info, io.BytesIO(index_html))
    return buf.getvalue()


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

if cmd == "dpkg":
    if "--print-architecture" in args:
        print(os.environ.get("MOCK_ARCH", "amd64"))
        sys.exit(0)
    if "--compare-versions" in args:
        idx = args.index("--compare-versions")
        sys.path.insert(0, os.environ["AF_TEST_HELPERS_DIR"])
        from installer_test_helpers import dpkg_compare_versions_exit_code
        sys.exit(dpkg_compare_versions_exit_code(args[idx:]))
    sys.exit(0)

if cmd == "openssl":
    print("a" * 64)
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
    # Drain stdin if -H @- was used.
    if "@-" in args:
        sys.stdin.read()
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
    data = Path(entry["file"]).read_bytes() if "file" in entry else entry["body"].encode("utf-8")
    if out_path is not None:
        out_path.parent.mkdir(parents=True, exist_ok=True)
        out_path.write_bytes(data)
    else:
        sys.stdout.buffer.write(data)
    sys.exit(0)

raise RuntimeError(f"Unexpected mock command: {cmd} {args}")
'''


@unittest.skipUnless(shutil.which("bash") and os.name == "posix", "Requires Linux Bash")
class VaultwardenUpdateChannelTests(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory(prefix="af-vw-chan-")
        self.addCleanup(self.tmp.cleanup)
        self.root = Path(self.tmp.name)
        for rel in (
            "mock-bin",
            "packages",
            "etc/vaultwarden",
            "etc/systemd/system",
            "opt/vaultwarden",
            "var/lib/vaultwarden/data",
            "var/log/aetherflow",
            "var/tmp",
            "install",
            "tmp",
            "fixtures",
        ):
            (self.root / rel).mkdir(parents=True, exist_ok=True)

        common_src = read_common_sh_source()
        common_src = replace_paths_once(
            common_src,
            {
                "/var/log/aetherflow": str(self.root / "var/log/aetherflow"),
                "/var/lib/aetherflow": str(self.root / "var/lib/aetherflow"),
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
af_local_readiness_python() {{ return 0; }}
wait_for_service_ready() {{ return 0; }}
''',
            encoding="utf-8",
        )

        for name in (
            "apt-get", "chown", "id", "useradd", "usermod", "getent",
            "dpkg", "openssl", "systemctl", "curl",
        ):
            shim = self.root / "mock-bin" / name
            shim.write_text(MOCK_SHIM, encoding="utf-8")
            shim.chmod(0o755)

        installer_src = INSTALLER.read_text(encoding="utf-8")
        installer_src = replace_paths_once(
            installer_src,
            {
                "/etc/vaultwarden": str(self.root / "etc/vaultwarden"),
                "/opt/vaultwarden": str(self.root / "opt/vaultwarden"),
                "/var/lib/vaultwarden": str(self.root / "var/lib/vaultwarden"),
                "/var/log/aetherflow": str(self.root / "var/log/aetherflow"),
                "/var/tmp": str(self.root / "var/tmp"),
                "/etc/systemd/system/vaultwarden.service": str(self.root / "etc/systemd/system/vaultwarden.service"),
                "/install": str(self.root / "install"),
                "${SELF_DIR}/../../common.sh": str(self.root / "packages/common.sh"),
            },
        )
        self.script = self.root / "installpackage-vaultwarden.sh"
        self.script.write_text(installer_src, encoding="utf-8")
        self.script.chmod(0o755)

        self.routes: dict[str, dict] = {}
        self.configure_oci_routes()

    def _register_oci_tag(
        self,
        tag: str,
        label_version: str | None,
        arches=("amd64", "arm64", "arm"),
        corrupt_manifest: bool = False,
        corrupt_config: bool = False,
        corrupt_layer: bool = False,
        config_arch_override: str | None = None,
    ):
        index_manifests = []
        for arch in arches:
            layer_bytes = make_vaultwarden_layer(label_version or tag)
            layer_file = self.root / f"fixtures/layer-{tag}-{arch}.tar.gz"
            layer_file.write_bytes(layer_bytes)
            layer_digest = "sha256:" + hashlib.sha256(layer_bytes).hexdigest()

            labels = {}
            if label_version is not None:
                labels["org.opencontainers.image.version"] = label_version
            cfg_obj = {
                "os": "linux",
                "architecture": config_arch_override or arch,
                "config": {"Labels": labels},
            }
            cfg_bytes = json.dumps(cfg_obj).encode("utf-8")
            cfg_digest = "sha256:" + hashlib.sha256(cfg_bytes).hexdigest()

            manifest_obj = {
                "schemaVersion": 2,
                "config": {"digest": cfg_digest},
                "layers": [{"digest": layer_digest}],
            }
            manifest_bytes = json.dumps(manifest_obj).encode("utf-8")
            manifest_digest = "sha256:" + hashlib.sha256(manifest_bytes).hexdigest()

            platform = {"os": "linux", "architecture": arch}
            if arch == "arm":
                platform["variant"] = "v7"
            index_manifests.append({"digest": manifest_digest, "platform": platform})

            if corrupt_manifest:
                self.routes[f"{REGISTRY_BASE}manifests/{manifest_digest}"] = {"body": manifest_bytes.decode("utf-8") + " "}
            else:
                self.routes[f"{REGISTRY_BASE}manifests/{manifest_digest}"] = {"body": manifest_bytes.decode("utf-8")}

            if corrupt_config:
                self.routes[f"{REGISTRY_BASE}blobs/{cfg_digest}"] = {"body": cfg_bytes.decode("utf-8") + " "}
            else:
                self.routes[f"{REGISTRY_BASE}blobs/{cfg_digest}"] = {"body": cfg_bytes.decode("utf-8")}

            if corrupt_layer:
                bad_layer = self.root / f"fixtures/bad-layer-{tag}-{arch}.tar.gz"
                bad_layer.write_bytes(layer_bytes + b"tampered")
                self.routes[f"{REGISTRY_BASE}blobs/{layer_digest}"] = {"file": str(bad_layer)}
            else:
                self.routes[f"{REGISTRY_BASE}blobs/{layer_digest}"] = {"file": str(layer_file)}

        # Add an attestation entry with unknown/unknown platform to ensure it's skipped cleanly.
        index_manifests.append({
            "digest": "sha256:" + "f" * 64,
            "platform": {"os": "unknown", "architecture": "unknown"},
        })
        self.routes[f"{REGISTRY_BASE}manifests/{tag}"] = {"body": json.dumps({"manifests": index_manifests})}

    def configure_oci_routes(self, testing_version: str | None = NIGHTLY_VER_A, **kwargs):
        self.routes = {
            "https://ghcr.io/token?scope=repository:dani-garcia/vaultwarden:pull": {
                "body": json.dumps({"token": "fixture-oci-token"})
            },
            "https://api.github.com/repos/dani-garcia/vaultwarden/releases/latest": {
                "body": json.dumps({"tag_name": STABLE_VER})
            },
        }
        self._register_oci_tag(STABLE_VER, STABLE_VER)
        self._register_oci_tag("1.38.0", "1.38.0")
        self._register_oci_tag("testing", testing_version, **kwargs)

    def run_installer(self, **extra_env) -> subprocess.CompletedProcess[str]:
        (self.root / "curl_routes.json").write_text(json.dumps(self.routes), encoding="utf-8")
        (self.root / "commands.jsonl").unlink(missing_ok=True)
        env = {
            **os.environ,
            "PATH": f"{self.root}/mock-bin:/usr/bin:/bin",
            "AF_TEST_ROOT": str(self.root),
            "AF_TEST_HELPERS_DIR": str(ROOT / "tests"),
            "AF_JOB_SCRATCH_ROOT": str(self.root / "var/tmp"),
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
        self.assertEqual((self.root / "opt/vaultwarden/.af-version").read_text(encoding="utf-8").strip(), STABLE_VER)
        curl_urls = [
            arg for cmd in self.read_commands() if cmd[0] == "curl"
            for arg in cmd[1:] if arg.startswith("https://")
        ]
        self.assertIn(f"{REGISTRY_BASE}manifests/{STABLE_VER}", curl_urls)
        self.assertNotIn(f"{REGISTRY_BASE}manifests/testing", curl_urls)
        env_file = (self.root / "etc/vaultwarden/vaultwarden.env").read_text(encoding="utf-8")
        self.assertNotIn("UPDATE", env_file)

    def test_nightly_without_target_version_pulls_testing_and_records_label(self):
        res = self.run_installer(AF_UPDATE_CHANNEL="nightly", AF_VERSION_SCHEME="synthetic_commit")
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        self.assertEqual(
            (self.root / "opt/vaultwarden/.af-version").read_text(encoding="utf-8").strip(),
            NIGHTLY_VER_A,
        )
        curl_urls = [
            arg for cmd in self.read_commands() if cmd[0] == "curl"
            for arg in cmd[1:] if arg.startswith("https://")
        ]
        self.assertIn(f"{REGISTRY_BASE}manifests/testing", curl_urls)
        self.assertFalse(any("api.github.com" in u for u in curl_urls), curl_urls)

        # armhf selects linux/arm variant v7 cleanly.
        res_arm = self.run_installer(
            AF_UPDATE_CHANNEL="nightly",
            AF_VERSION_SCHEME="synthetic_commit",
            MOCK_ARCH="armhf",
        )
        self.assertEqual(res_arm.returncode, 0, res_arm.stdout + res_arm.stderr)
        self.assertEqual(
            (self.root / "opt/vaultwarden/.af-version").read_text(encoding="utf-8").strip(),
            NIGHTLY_VER_A,
        )

    def test_nightly_with_target_version(self):
        res = self.run_installer(
            AF_UPDATE_CHANNEL="nightly",
            AF_VERSION_SCHEME="synthetic_commit",
            AF_TARGET_VERSION=NIGHTLY_VER_A,
        )
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        self.assertEqual(
            (self.root / "opt/vaultwarden/.af-version").read_text(encoding="utf-8").strip(),
            NIGHTLY_VER_A,
        )

    def test_channel_switch_and_nightly_commit_progression(self):
        # 1) Install stable 1.37.5
        res_s = self.run_installer(AF_UPDATE_CHANNEL="stable")
        self.assertEqual(res_s.returncode, 0, res_s.stdout + res_s.stderr)

        # 2) Without AF_CHANNEL_SWITCH=1, 1.37.5 -> 1.37.5-d181d2a2 is refused as downgrade.
        refused = self.run_installer(
            AF_UPDATE_CHANNEL="nightly",
            AF_VERSION_SCHEME="synthetic_commit",
            AF_CHANNEL_SWITCH="0",
            AF_TARGET_VERSION=NIGHTLY_VER_A,
        )
        self.assertNotEqual(refused.returncode, 0)
        self.assertEqual((self.root / "opt/vaultwarden/.af-version").read_text(encoding="utf-8").strip(), STABLE_VER)

        # 3) With AF_CHANNEL_SWITCH=1, stable -> nightly succeeds.
        switched = self.run_installer(
            AF_UPDATE_CHANNEL="nightly",
            AF_VERSION_SCHEME="synthetic_commit",
            AF_CHANNEL_SWITCH="1",
            AF_TARGET_VERSION=NIGHTLY_VER_A,
        )
        self.assertEqual(switched.returncode, 0, switched.stdout + switched.stderr)
        self.assertEqual(
            (self.root / "opt/vaultwarden/.af-version").read_text(encoding="utf-8").strip(),
            NIGHTLY_VER_A,
        )

        # 4) Nightly -> nightly with lower hex hash (37b3da1b < d181d2a2) succeeds under synthetic_commit.
        self.configure_oci_routes(testing_version=NIGHTLY_VER_B)
        n2 = self.run_installer(
            AF_UPDATE_CHANNEL="nightly",
            AF_VERSION_SCHEME="synthetic_commit",
            AF_CHANNEL_SWITCH="0",
            AF_TARGET_VERSION=NIGHTLY_VER_B,
        )
        self.assertEqual(n2.returncode, 0, n2.stdout + n2.stderr)
        self.assertEqual(
            (self.root / "opt/vaultwarden/.af-version").read_text(encoding="utf-8").strip(),
            NIGHTLY_VER_B,
        )

        # 5) Switch back to stable 1.38.0 with AF_CHANNEL_SWITCH=1.
        back = self.run_installer(
            AF_UPDATE_CHANNEL="stable",
            AF_VERSION_SCHEME="synthetic_commit",
            AF_CHANNEL_SWITCH="1",
            AF_TARGET_VERSION="1.38.0",
        )
        self.assertEqual(back.returncode, 0, back.stdout + back.stderr)
        self.assertEqual((self.root / "opt/vaultwarden/.af-version").read_text(encoding="utf-8").strip(), "1.38.0")

    def test_fail_closed_on_bad_version_label_mismatch_or_bad_digest(self):
        # Invalid channel
        bad_chan = self.run_installer(AF_UPDATE_CHANNEL="testing")
        self.assertNotEqual(bad_chan.returncode, 0)
        self.assertIn("Invalid AF_UPDATE_CHANNEL", bad_chan.stderr)

        # Bare stable version rejected on nightly
        bad_ver = self.run_installer(AF_UPDATE_CHANNEL="nightly", AF_TARGET_VERSION="1.37.5")
        self.assertNotEqual(bad_ver.returncode, 0)
        self.assertIn("Invalid Vaultwarden nightly target version", bad_ver.stderr)

        # Target mismatch vs live :testing label (TOCTOU drift)
        drift = self.run_installer(AF_UPDATE_CHANNEL="nightly", AF_TARGET_VERSION=NIGHTLY_VER_B)
        self.assertNotEqual(drift.returncode, 0)
        self.assertIn("version mismatch", drift.stderr)

        # Missing org.opencontainers.image.version label when AF_TARGET_VERSION unset
        self.configure_oci_routes(testing_version=None)
        missing_lbl = self.run_installer(AF_UPDATE_CHANNEL="nightly")
        self.assertNotEqual(missing_lbl.returncode, 0)
        self.assertIn("version label", missing_lbl.stderr)

        # Tampered manifest, config, and layer digests all fail closed
        for flag in ("corrupt_manifest", "corrupt_config", "corrupt_layer"):
            self.configure_oci_routes(testing_version=NIGHTLY_VER_A, **{flag: True})
            res = self.run_installer(AF_UPDATE_CHANNEL="nightly")
            self.assertNotEqual(res.returncode, 0, f"{flag} must fail closed")

        # Architecture mismatch in image config fails closed
        self.configure_oci_routes(testing_version=NIGHTLY_VER_A, config_arch_override="arm64")
        arch_err = self.run_installer(AF_UPDATE_CHANNEL="nightly")
        self.assertNotEqual(arch_err.returncode, 0)
        self.assertIn("platform mismatch", arch_err.stderr)


if __name__ == "__main__":
    unittest.main()
