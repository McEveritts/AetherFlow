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
INSTALLER = ROOT / "packages/package/install/installpackage-gitea"
ELF_BINARY = Path("/usr/bin/true").read_bytes() if Path("/usr/bin/true").exists() else (b"\x7fELF" + b"\x00" * 64)

COMMIT_A = "16dd9ee2a243503cec801788c0b041fddb0161d2"
COMMIT_B = "0a91c3d4e5f60718293a4b5c6d7e8f9012345678"
WORKFLOW_ID = b"go-gitea/gitea/.github/workflows/release-nightly.yml@refs/heads/main"
OID_1_13 = b"\x06\x0a\x2b\x06\x01\x04\x01\x83\xbf\x30\x01\x0d"


def build_sigstore_bundle(
    payload: bytes,
    commit: str = COMMIT_A,
    workflow_id: bytes = WORKFLOW_ID,
    algorithm: str = "SHA2_256",
    digest_override: bytes | None = None,
    use_oid: bool = True,
) -> bytes:
    if use_oid:
        cert = b"\x30\x82" + workflow_id + OID_1_13 + b"\x04\x2a\x0c\x28" + commit.encode("ascii")
    else:
        cert = b"mock-cert:" + workflow_id + b":" + commit.encode("ascii")
    digest_bytes = hashlib.sha256(payload).digest() if digest_override is None else digest_override
    bundle = {
        "mediaType": "application/vnd.dev.sigstore.bundle.v0.3+json",
        "verificationMaterial": {
            "certificate": {
                "rawBytes": base64.b64encode(cert).decode("ascii"),
            }
        },
        "messageSignature": {
            "messageDigest": {
                "algorithm": algorithm,
                "digest": base64.b64encode(digest_bytes).decode("ascii"),
            },
            "signature": base64.b64encode(b"mock-signature").decode("ascii"),
        },
    }
    return json.dumps(bundle).encode("utf-8")


MOCK_SHIM = r'''#!/usr/bin/env python3
import hashlib
import json
import os
from pathlib import Path
import sqlite3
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
    print("0123456789abcdef" * 4)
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

if cmd == "sudo":
    if "admin" in args and "create" in args:
        db_path = root / "var/lib/gitea/data/gitea.db"
        db_path.parent.mkdir(parents=True, exist_ok=True)
        with sqlite3.connect(db_path) as conn:
            conn.execute(
                "CREATE TABLE IF NOT EXISTS user (lower_name TEXT PRIMARY KEY, passwd TEXT, salt TEXT, passwd_hash_algo TEXT)"
            )
            conn.execute(
                "INSERT OR REPLACE INTO user (lower_name, passwd, salt, passwd_hash_algo) VALUES (?, '', '', '')",
                ("operator",),
            )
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
        if out_path:
            out_path.write_text('{"status":"pass"}\n')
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
class GiteaUpdateChannelTests(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory(prefix="af-gitea-chan-")
        self.addCleanup(self.tmp.cleanup)
        self.root = Path(self.tmp.name)
        for rel in (
            "mock-bin",
            "packages",
            "etc/gitea",
            "etc/systemd/system",
            "var/lib/gitea/data",
            "var/lib/gitea/custom",
            "var/lib/gitea/log",
            "var/log/aetherflow",
            "var/tmp",
            "usr/local/bin",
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
MASTER_USER="operator"
MASTER_PASS="fixture-pass"
require_root() {{ :; }}
load_master_credentials() {{ :; }}
af_local_readiness_python() {{ return 0; }}
wait_for_service_ready() {{ return 0; }}
''',
            encoding="utf-8",
        )

        for name in (
            "apt-get", "chown", "id", "useradd", "usermod", "getent",
            "dpkg", "openssl", "systemctl", "sudo", "curl",
        ):
            shim = self.root / "mock-bin" / name
            shim.write_text(MOCK_SHIM, encoding="utf-8")
            shim.chmod(0o755)

        installer_src = INSTALLER.read_text(encoding="utf-8")
        installer_src = replace_paths_once(
            installer_src,
            {
                "/etc/gitea": str(self.root / "etc/gitea"),
                "/var/lib/gitea": str(self.root / "var/lib/gitea"),
                "/var/log/aetherflow": str(self.root / "var/log/aetherflow"),
                "/var/tmp": str(self.root / "var/tmp"),
                "/usr/local/bin/gitea": str(self.root / "usr/local/bin/gitea"),
                "/etc/systemd/system/gitea.service": str(self.root / "etc/systemd/system/gitea.service"),
                "/install": str(self.root / "install"),
                "${SELF_DIR}/../../common.sh": str(self.root / "packages/common.sh"),
            },
        )
        self.script = self.root / "installpackage-gitea.sh"
        self.script.write_text(installer_src, encoding="utf-8")
        self.script.chmod(0o755)

        self.elf_path = self.root / "fixtures/gitea.elf"
        self.elf_path.write_bytes(ELF_BINARY)
        self.elf_sha = hashlib.sha256(ELF_BINARY).hexdigest()
        self.routes: dict[str, dict] = {}
        self.configure_default_routes()

    def configure_default_routes(self, arch: str = "linux-amd64", commit: str = COMMIT_A, binary_bytes: bytes = ELF_BINARY):
        bin_path = self.root / f"fixtures/gitea-{arch}.bin"
        bin_path.write_bytes(binary_bytes)
        bin_sha = hashlib.sha256(binary_bytes).hexdigest()

        stable_url = f"https://github.com/go-gitea/gitea/releases/download/v28.4.0/gitea-28.4.0-{arch}"
        stable_29_url = f"https://github.com/go-gitea/gitea/releases/download/v29.0.0/gitea-29.0.0-{arch}"
        nightly_asset = f"gitea-main-nightly-{arch}"
        nightly_url = f"https://dl.gitea.com/gitea/main-nightly/{nightly_asset}"

        sig_path = self.root / f"fixtures/{nightly_asset}.sigstore.json"
        sig_path.write_bytes(build_sigstore_bundle(binary_bytes, commit=commit))

        self.routes = {
            "https://api.github.com/repos/go-gitea/gitea/releases/latest": {
                "body": json.dumps({
                    "tag_name": "v28.4.0",
                    "assets": [{
                        "name": f"gitea-28.4.0-{arch}",
                        "browser_download_url": stable_url,
                        "digest": f"sha256:{bin_sha}",
                    }],
                })
            },
            "https://api.github.com/repos/go-gitea/gitea/releases/tags/v28.4.0": {
                "body": json.dumps({
                    "tag_name": "v28.4.0",
                    "assets": [{
                        "name": f"gitea-28.4.0-{arch}",
                        "browser_download_url": stable_url,
                        "digest": f"sha256:{bin_sha}",
                    }],
                })
            },
            "https://api.github.com/repos/go-gitea/gitea/releases/tags/v29.0.0": {
                "body": json.dumps({
                    "tag_name": "v29.0.0",
                    "assets": [{
                        "name": f"gitea-29.0.0-{arch}",
                        "browser_download_url": stable_29_url,
                        "digest": f"sha256:{bin_sha}",
                    }],
                })
            },
            stable_url: {"file": str(bin_path)},
            stable_29_url: {"file": str(bin_path)},
            nightly_url: {"file": str(bin_path)},
            f"{nightly_url}.sigstore.json": {"file": str(sig_path)},
            f"{nightly_url}.sha256": {"body": f"{bin_sha}  {nightly_asset}\n"},
        }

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
        self.assertEqual((self.root / "var/lib/gitea/.af-version").read_text(encoding="utf-8").strip(), "28.4.0")
        curl_urls = [
            arg for cmd in self.read_commands() if cmd[0] == "curl"
            for arg in cmd[1:] if arg.startswith("https://")
        ]
        self.assertTrue(any("github.com/go-gitea/gitea/releases/download/v28.4.0/" in u for u in curl_urls), curl_urls)
        self.assertFalse(any("dl.gitea.com" in u for u in curl_urls), curl_urls)
        app_ini = (self.root / "etc/gitea/app.ini").read_text(encoding="utf-8")
        self.assertNotIn("UPDATE_CHECKER", app_ini)

    def test_nightly_without_target_version_resolves_commit_and_verifies_sigstore(self):
        res = self.run_installer(AF_UPDATE_CHANNEL="nightly", AF_VERSION_SCHEME="commit")
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        self.assertEqual((self.root / "var/lib/gitea/.af-version").read_text(encoding="utf-8").strip(), COMMIT_A)
        curl_urls = [
            arg for cmd in self.read_commands() if cmd[0] == "curl"
            for arg in cmd[1:] if arg.startswith("https://")
        ]
        self.assertIn("https://dl.gitea.com/gitea/main-nightly/gitea-main-nightly-linux-amd64.sigstore.json", curl_urls)
        self.assertIn("https://dl.gitea.com/gitea/main-nightly/gitea-main-nightly-linux-amd64.sha256", curl_urls)
        self.assertIn("https://dl.gitea.com/gitea/main-nightly/gitea-main-nightly-linux-amd64", curl_urls)
        self.assertFalse(any("api.github.com" in u for u in curl_urls), curl_urls)

    def test_nightly_with_matching_target_version_and_arm_arches(self):
        res = self.run_installer(
            AF_UPDATE_CHANNEL="nightly",
            AF_VERSION_SCHEME="commit",
            AF_TARGET_VERSION=COMMIT_A.upper(),
        )
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        self.assertEqual((self.root / "var/lib/gitea/.af-version").read_text(encoding="utf-8").strip(), COMMIT_A)

        for dpkg_arch, gitea_arch in (("arm64", "linux-arm64"), ("armhf", "linux-arm-6")):
            self.configure_default_routes(arch=gitea_arch, commit=COMMIT_B)
            res_arch = self.run_installer(
                AF_UPDATE_CHANNEL="nightly",
                AF_VERSION_SCHEME="commit",
                AF_TARGET_VERSION=COMMIT_B,
                MOCK_ARCH=dpkg_arch,
            )
            self.assertEqual(res_arch.returncode, 0, res_arch.stdout + res_arch.stderr)
            self.assertEqual((self.root / "var/lib/gitea/.af-version").read_text(encoding="utf-8").strip(), COMMIT_B)

    def test_channel_switch_and_nightly_commit_progression(self):
        # Install stable 28.4.0 first.
        res_stable = self.run_installer(AF_UPDATE_CHANNEL="stable")
        self.assertEqual(res_stable.returncode, 0, res_stable.stdout + res_stable.stderr)

        # Without AF_CHANNEL_SWITCH=1, transitioning from SemVer 28.4.0 to a commit SHA is refused.
        refused = self.run_installer(
            AF_UPDATE_CHANNEL="nightly",
            AF_VERSION_SCHEME="commit",
            AF_CHANNEL_SWITCH="0",
            AF_TARGET_VERSION=COMMIT_A,
        )
        self.assertNotEqual(refused.returncode, 0)
        self.assertEqual((self.root / "var/lib/gitea/.af-version").read_text(encoding="utf-8").strip(), "28.4.0")

        # With AF_CHANNEL_SWITCH=1, stable -> nightly succeeds and records the 40-hex commit SHA.
        switched = self.run_installer(
            AF_UPDATE_CHANNEL="nightly",
            AF_VERSION_SCHEME="commit",
            AF_CHANNEL_SWITCH="1",
            AF_TARGET_VERSION=COMMIT_A,
        )
        self.assertEqual(switched.returncode, 0, switched.stdout + switched.stderr)
        self.assertEqual((self.root / "var/lib/gitea/.af-version").read_text(encoding="utf-8").strip(), COMMIT_A)

        # Nightly -> nightly commit update works with AF_CHANNEL_SWITCH=0 and AF_VERSION_SCHEME=commit.
        self.configure_default_routes(commit=COMMIT_B)
        updated = self.run_installer(
            AF_UPDATE_CHANNEL="nightly",
            AF_VERSION_SCHEME="commit",
            AF_CHANNEL_SWITCH="0",
            AF_TARGET_VERSION=COMMIT_B,
        )
        self.assertEqual(updated.returncode, 0, updated.stdout + updated.stderr)
        self.assertEqual((self.root / "var/lib/gitea/.af-version").read_text(encoding="utf-8").strip(), COMMIT_B)

        # Nightly -> stable with AF_CHANNEL_SWITCH=1 accepts transition back to SemVer.
        back = self.run_installer(
            AF_UPDATE_CHANNEL="stable",
            AF_VERSION_SCHEME="commit",
            AF_CHANNEL_SWITCH="1",
            AF_TARGET_VERSION="29.0.0",
        )
        self.assertEqual(back.returncode, 0, back.stdout + back.stderr)
        self.assertEqual((self.root / "var/lib/gitea/.af-version").read_text(encoding="utf-8").strip(), "29.0.0")

    def test_fail_closed_on_bad_version_commit_drift_or_invalid_channel(self):
        bad_chan = self.run_installer(AF_UPDATE_CHANNEL="beta")
        self.assertNotEqual(bad_chan.returncode, 0)
        self.assertIn("Invalid AF_UPDATE_CHANNEL", bad_chan.stderr)

        bad_ver = self.run_installer(AF_UPDATE_CHANNEL="nightly", AF_TARGET_VERSION="28.4.0")
        self.assertNotEqual(bad_ver.returncode, 0)
        self.assertIn("40-char commit SHA", bad_ver.stderr)

        # Mutable URL serves COMMIT_A while AF_TARGET_VERSION requests COMMIT_B -> fail closed.
        drift = self.run_installer(AF_UPDATE_CHANNEL="nightly", AF_TARGET_VERSION=COMMIT_B)
        self.assertNotEqual(drift.returncode, 0)
        self.assertIn("does not match requested AF_TARGET_VERSION", drift.stderr)

    def test_fail_closed_on_missing_or_mismatched_digest_or_identity(self):
        nightly_url = "https://dl.gitea.com/gitea/main-nightly/gitea-main-nightly-linux-amd64"

        # 1) Wrong workflow identity in Fulcio cert.
        bad_id_path = self.root / "fixtures/bad-id.sigstore.json"
        bad_id_path.write_bytes(build_sigstore_bundle(ELF_BINARY, workflow_id=b"attacker/gitea/evil.yml@refs/heads/main"))
        self.routes[f"{nightly_url}.sigstore.json"] = {"file": str(bad_id_path)}
        res = self.run_installer(AF_UPDATE_CHANNEL="nightly")
        self.assertNotEqual(res.returncode, 0)
        self.assertIn("workflow identity", res.stderr)

        # 2) Missing .sha256 companion file.
        self.configure_default_routes()
        del self.routes[f"{nightly_url}.sha256"]
        res = self.run_installer(AF_UPDATE_CHANNEL="nightly")
        self.assertNotEqual(res.returncode, 0)
        self.assertIn("SHA-256 manifest", res.stderr)

        # 3) Disagreement between .sigstore.json digest and .sha256 file.
        self.configure_default_routes()
        self.routes[f"{nightly_url}.sha256"] = {"body": f"{'0' * 64}  gitea-main-nightly-linux-amd64\n"}
        res = self.run_installer(AF_UPDATE_CHANNEL="nightly")
        self.assertNotEqual(res.returncode, 0)
        self.assertIn("mismatch", res.stderr)

        # 4) Non-SHA2_256 algorithm in sigstore bundle.
        self.configure_default_routes()
        bad_alg_path = self.root / "fixtures/bad-alg.sigstore.json"
        bad_alg_path.write_bytes(build_sigstore_bundle(ELF_BINARY, algorithm="SHA1"))
        self.routes[f"{nightly_url}.sigstore.json"] = {"file": str(bad_alg_path)}
        res = self.run_installer(AF_UPDATE_CHANNEL="nightly")
        self.assertNotEqual(res.returncode, 0)

        # 5) Downloaded binary bytes tampered relative to verified sigstore/.sha256 digest.
        self.configure_default_routes()
        tampered = self.root / "fixtures/tampered.elf"
        tampered.write_bytes(ELF_BINARY + b"tampered")
        self.routes[nightly_url] = {"file": str(tampered)}
        res = self.run_installer(AF_UPDATE_CHANNEL="nightly")
        self.assertNotEqual(res.returncode, 0)


if __name__ == "__main__":
    unittest.main()
