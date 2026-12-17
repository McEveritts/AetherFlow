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
INSTALLER = ROOT / "packages/package/install/installpackage-kasmvnc"

SHA_A = "87a127408e894222e79c305252759f573a4278c7"
SHA_B = "427f1df01244e072da1e606c1497a2596e9e5081"
S3_BASE = "https://kasmweb-build-artifacts.s3.amazonaws.com"


def make_preview_html(ver: str, sha: str, arches=("amd64", "arm64")) -> str:
    links = []
    for arch in arches:
        stem = f"/kasmvnc/{sha}/kasmvncserver_portable_{ver}_master_{sha[:6]}_adapters_{arch}"
        links.append(f"<a href={stem}.dbgsym.deb>dbgsym</a><br>")
        links.append(f"<a href={stem}.deb>deb</a><br>")
        links.append(f"<a href={stem}.sha256>sha256</a><br>")
    return "<!doctype html><html><body>" + "".join(links) + "</body></html>\n"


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

state_file = root / "dpkg-state.json"

def load_state():
    return json.loads(state_file.read_text(encoding="utf-8")) if state_file.exists() else {}

def save_state(state):
    state_file.write_text(json.dumps(state), encoding="utf-8")

if cmd in ("chown", "id", "useradd", "usermod", "getent", "sleep"):
    sys.exit(0)

if cmd == "kasmvncpasswd":
    Path(args[-1]).write_text("hashed-test-password\n", encoding="utf-8")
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

if cmd == "dpkg-deb":
    # Args: -f <deb> Version
    deb_path = Path(args[1])
    meta = json.loads(deb_path.read_text(encoding="utf-8"))
    print(meta["deb_version"])
    sys.exit(0)

if cmd == "dpkg-query":
    state = load_state()
    installed = state.get("kasmvncserver")
    if any("db:Status-Status" in a for a in args):
        if installed:
            print(f"installed {installed}")
            sys.exit(0)
        sys.exit(1)
    if installed:
        print(installed)
        sys.exit(0)
    sys.exit(1)

if cmd == "apt-get":
    if args and args[0] == "install":
        deb_args = [a for a in args if a.endswith(".deb")]
        if deb_args:
            meta = json.loads(Path(deb_args[-1]).read_text(encoding="utf-8"))
            state = load_state()
            state["kasmvncserver"] = meta["deb_version"]
            save_state(state)
            prov_path = root / "usr/share/doc/kasmvncserver/provenance.json"
            prov_path.parent.mkdir(parents=True, exist_ok=True)
            if prov_path.is_symlink() or prov_path.exists():
                prov_path.unlink()
            mode = os.environ.get("MOCK_PROVENANCE_MODE", "from_deb")
            if mode == "from_deb":
                if "provenance" in meta:
                    prov_path.write_text(json.dumps(meta["provenance"]), encoding="utf-8")
            elif mode == "missing":
                pass
            elif mode == "symlink":
                outside = root / "outside-prov.json"
                outside.write_text(json.dumps(meta.get("provenance", {})), encoding="utf-8")
                prov_path.symlink_to(outside)
            elif mode == "mismatch":
                prov_path.write_text(json.dumps({"version": "1.5.3", "revision": "0" * 40}), encoding="utf-8")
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
        sys.exit(0)
    if sub == "disable":
        for u in units:
            (root / f"enabled-{u}").unlink(missing_ok=True)
        sys.exit(0)
    sys.exit(0)

if cmd == "curl":
    if "-w" in args:
        sys.stdout.write("401")
        sys.exit(0)
    url = next((a for a in reversed(args) if a.startswith(("http://", "https://"))), "")
    out_path = None
    for i, a in enumerate(args):
        if a == "-o" and i + 1 < len(args):
            out_path = Path(args[i + 1])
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
class KasmVncUpdateChannelTests(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory(prefix="af-kasmvnc-chan-")
        self.addCleanup(self.tmp.cleanup)
        self.root = Path(self.tmp.name)
        for rel in (
            "mock-bin",
            "packages",
            "etc/kasmvnc",
            "etc/systemd/system",
            "var/lib/kasmvnc/.vnc",
            "var/lib/aetherflow/apt-reinstall-required",
            "var/backups/aetherflow-recovery",
            "var/log/aetherflow",
            "usr/local/bin",
            "usr/bin",
            "usr/share/doc/kasmvncserver",
            "install",
            "tmp/af-scratch",
            "opt",
        ):
            (self.root / rel).mkdir(parents=True, exist_ok=True)
        (self.root / "var/backups/aetherflow-recovery").chmod(0o700)
        self.set_os_release("debian", "bookworm")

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
check_disk_space() {{ :; }}
af_prepare_job_scratch() {{
    export AF_JOB_SCRATCH_DIR="{self.root}/tmp/af-scratch"
    mkdir -p "$AF_JOB_SCRATCH_DIR"
}}
af_cleanup_job_scratch() {{ :; }}
install() {{
    local args=() last=""
    while [[ "$#" -gt 0 ]]; do
        case "$1" in
            -o|-g) shift 2 ;;
            *) args+=("$1"); shift ;;
        esac
    done
    command install "${{args[@]}}"
}}
''',
            encoding="utf-8",
        )

        for name in (
            "chown", "id", "useradd", "usermod", "getent", "sleep",
            "kasmvncpasswd", "dpkg", "dpkg-deb", "dpkg-query", "apt-get",
            "systemctl", "curl",
        ):
            shim = self.root / "mock-bin" / name
            shim.write_text(MOCK_SHIM, encoding="utf-8")
            shim.chmod(0o755)

        installer_src = INSTALLER.read_text(encoding="utf-8")
        installer_src = replace_paths_once(
            installer_src,
            {
                "/etc/os-release": str(self.root / "etc/os-release"),
                "/etc/kasmvnc": str(self.root / "etc/kasmvnc"),
                "/var/lib/kasmvnc": str(self.root / "var/lib/kasmvnc"),
                "/var/log/aetherflow": str(self.root / "var/log/aetherflow"),
                "/usr/local/bin/af-kasmvnc-start": str(self.root / "usr/local/bin/af-kasmvnc-start"),
                "/etc/systemd/system/af-kasmvnc.service": str(self.root / "etc/systemd/system/af-kasmvnc.service"),
                "/usr/bin/kasmvncpasswd": str(self.root / "mock-bin/kasmvncpasswd"),
                "/usr/bin/Xkasmvnc": str(self.root / "usr/bin/Xkasmvnc"),
                "/usr/bin/kasmvncserver": str(self.root / "usr/bin/kasmvncserver"),
                "/usr/bin/vncserver": str(self.root / "usr/bin/vncserver"),
                "/usr/bin/Xvnc": str(self.root / "usr/bin/Xvnc"),
                "/usr/lib/kasmvnc": str(self.root / "usr/lib/kasmvnc"),
                "/usr/share/kasmvnc": str(self.root / "usr/share/kasmvnc"),
                "/usr/lib/kasmvncserver": str(self.root / "usr/lib/kasmvncserver"),
                "/usr/share/kasmvncserver": str(self.root / "usr/share/kasmvncserver"),
                "/usr/share/doc/kasmvncserver/provenance.json": str(self.root / "usr/share/doc/kasmvncserver/provenance.json"),
                "/install": str(self.root / "install"),
                "${SELF_DIR}/../../common.sh": str(self.root / "packages/common.sh"),
            },
        )
        self.script = self.root / "installpackage-kasmvnc.sh"
        self.script.write_text(installer_src, encoding="utf-8")
        self.script.chmod(0o755)

        self.routes: dict[str, dict] = {}
        self.configure_default_routes()

    def set_os_release(self, distro: str, codename: str):
        (self.root / "etc/os-release").write_text(
            f"ID={distro}\nVERSION_CODENAME={codename}\n",
            encoding="utf-8",
        )

    def configure_default_routes(self, preview_sha: str = SHA_B):
        self.routes = {}

        # Stable 1.5.2 (bookworm + bullseye) and 1.5.3 (bookworm)
        for ver, deb_ver, codename in (
            ("1.5.2", "1.5.2-1", "bookworm"),
            ("1.5.2", "1.5.2-1", "bullseye"),
            ("1.5.3", "1.5.3-1", "bookworm"),
        ):
            deb_name = f"kasmvncserver_debian_{codename}_{ver}_amd64.deb"
            deb_url = f"https://github.com/kasmtech/KasmVNC/releases/download/v{ver}/{deb_name}"
            deb_body = json.dumps({"deb_version": deb_ver})
            deb_sha = hashlib.sha256(deb_body.encode("utf-8")).hexdigest()
            self.routes[deb_url] = {"body": deb_body}
            tag_url = f"https://api.github.com/repos/kasmtech/KasmVNC/releases/tags/v{ver}"
            existing = json.loads(self.routes[tag_url]["body"]) if tag_url in self.routes else {"tag_name": f"v{ver}", "assets": []}
            existing["assets"].append({
                "name": deb_name,
                "browser_download_url": deb_url,
                "digest": f"sha256:{deb_sha}",
            })
            self.routes[tag_url] = {"body": json.dumps(existing)}
            if ver == "1.5.2":
                self.routes["https://api.github.com/repos/kasmtech/KasmVNC/releases/latest"] = {"body": json.dumps(existing)}

        # Nightly preview builds for SHA_A and SHA_B on amd64 and arm64
        self.routes[f"{S3_BASE}/kasmvnc/preview-builds/index.html"] = {
            "body": make_preview_html("1.5.3", preview_sha, arches=("amd64", "arm64"))
        }
        for sha in (SHA_A, SHA_B):
            for arch in ("amd64", "arm64"):
                asset = f"kasmvncserver_portable_1.5.3_master_{sha[:6]}_adapters_{arch}.deb"
                deb_url = f"{S3_BASE}/kasmvnc/{sha}/{asset}"
                sha_url = f"{S3_BASE}/kasmvnc/{sha}/{asset[:-4]}.sha256"
                deb_body = json.dumps({
                    "deb_version": "1.5.3-1+portable",
                    "provenance": {
                        "format": "kasmvnc-portable-build-provenance-v1",
                        "version": "1.5.3",
                        "revision": sha,
                        "architecture": arch,
                    },
                })
                deb_sha = hashlib.sha256(deb_body.encode("utf-8")).hexdigest()
                self.routes[deb_url] = {"body": deb_body}
                self.routes[sha_url] = {
                    "body": f"{deb_sha}  {asset}\n{'a' * 64}  {asset[:-4]}.rpm\n"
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
        self.assertEqual((self.root / "var/lib/kasmvnc/.af-version").read_text(encoding="utf-8").strip(), "1.5.2-1")
        curl_urls = [
            arg for cmd in self.read_commands() if cmd[0] == "curl"
            for arg in cmd[1:] if arg.startswith("https://")
        ]
        self.assertTrue(any("github.com/kasmtech/KasmVNC" in u for u in curl_urls), curl_urls)
        self.assertFalse(any("kasmweb-build-artifacts" in u for u in curl_urls), curl_urls)
        apt_calls = [cmd for cmd in self.read_commands() if cmd[0] == "apt-get" and "install" in cmd]
        self.assertFalse(any("--allow-downgrades" in cmd for cmd in apt_calls), apt_calls)
        cfg = (self.root / "etc/kasmvnc/kasmvnc.yaml").read_text(encoding="utf-8")
        self.assertIn("websocket_port: 6081", cfg)
        self.assertNotIn("update", cfg.lower())

    def test_nightly_without_target_version_scrapes_preview_index_and_reads_provenance(self):
        res = self.run_installer(AF_UPDATE_CHANNEL="nightly", AF_VERSION_SCHEME="synthetic_commit")
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        self.assertEqual(
            (self.root / "var/lib/kasmvnc/.af-version").read_text(encoding="utf-8").strip(),
            f"1.5.3-{SHA_B}",
        )
        curl_urls = [
            arg for cmd in self.read_commands() if cmd[0] == "curl"
            for arg in cmd[1:] if arg.startswith("https://")
        ]
        self.assertIn(f"{S3_BASE}/kasmvnc/preview-builds/index.html", curl_urls)
        self.assertIn(
            f"{S3_BASE}/kasmvnc/{SHA_B}/kasmvncserver_portable_1.5.3_master_{SHA_B[:6]}_adapters_amd64.sha256",
            curl_urls,
        )
        self.assertFalse(any("api.github.com" in u for u in curl_urls), curl_urls)

        # arm64 picks the arm64 portable build cleanly.
        res_arm64 = self.run_installer(
            AF_UPDATE_CHANNEL="nightly",
            AF_VERSION_SCHEME="synthetic_commit",
            MOCK_ARCH="arm64",
        )
        self.assertEqual(res_arm64.returncode, 0, res_arm64.stdout + res_arm64.stderr)
        arm_urls = [
            arg for cmd in self.read_commands() if cmd[0] == "curl"
            for arg in cmd[1:] if arg.startswith("https://")
        ]
        self.assertTrue(any("_adapters_arm64.deb" in u for u in arm_urls), arm_urls)

    def test_nightly_with_target_version_pins_immutable_s3_commit(self):
        res = self.run_installer(
            AF_UPDATE_CHANNEL="nightly",
            AF_VERSION_SCHEME="synthetic_commit",
            AF_TARGET_VERSION=f"1.5.3-{SHA_A}",
        )
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        self.assertEqual(
            (self.root / "var/lib/kasmvnc/.af-version").read_text(encoding="utf-8").strip(),
            f"1.5.3-{SHA_A}",
        )
        curl_urls = [
            arg for cmd in self.read_commands() if cmd[0] == "curl"
            for arg in cmd[1:] if arg.startswith("https://")
        ]
        self.assertNotIn(f"{S3_BASE}/kasmvnc/preview-builds/index.html", curl_urls)
        self.assertIn(
            f"{S3_BASE}/kasmvnc/{SHA_A}/kasmvncserver_portable_1.5.3_master_{SHA_A[:6]}_adapters_amd64.deb",
            curl_urls,
        )

    def test_rejects_bullseye_and_focal_on_nightly_only(self):
        for distro, codename in (("debian", "bullseye"), ("ubuntu", "focal")):
            self.set_os_release(distro, codename)
            res = self.run_installer(AF_UPDATE_CHANNEL="nightly")
            self.assertNotEqual(res.returncode, 0)
            self.assertIn("OpenSSL 3", res.stderr)
            self.assertEqual(
                [c for c in self.read_commands() if c[0] == "apt-get"],
                [],
                "should fail before invoking apt-get",
            )

        # Debian bullseye still works on stable.
        self.set_os_release("debian", "bullseye")
        stable_res = self.run_installer(AF_UPDATE_CHANNEL="stable")
        self.assertEqual(stable_res.returncode, 0, stable_res.stdout + stable_res.stderr)

    def test_channel_switch_and_nightly_reinstall_apt_flags_and_receipts(self):
        # 1) Install stable 1.5.2-1
        res_s = self.run_installer(AF_UPDATE_CHANNEL="stable")
        self.assertEqual(res_s.returncode, 0, res_s.stdout + res_s.stderr)

        # 2) Switch stable -> nightly (1.5.3-SHA_A) with AF_CHANNEL_SWITCH=1
        res_n1 = self.run_installer(
            AF_UPDATE_CHANNEL="nightly",
            AF_VERSION_SCHEME="synthetic_commit",
            AF_CHANNEL_SWITCH="1",
            AF_TARGET_VERSION=f"1.5.3-{SHA_A}",
        )
        self.assertEqual(res_n1.returncode, 0, res_n1.stdout + res_n1.stderr)
        self.assertEqual(
            (self.root / "var/lib/kasmvnc/.af-version").read_text(encoding="utf-8").strip(),
            f"1.5.3-{SHA_A}",
        )
        apt_n1 = [cmd for cmd in self.read_commands() if cmd[0] == "apt-get" and "install" in cmd]
        prereq_calls = [cmd for cmd in apt_n1 if not any(a.endswith(".deb") for a in cmd)]
        deb_calls = [cmd for cmd in apt_n1 if any(a.endswith(".deb") for a in cmd)]
        self.assertTrue(deb_calls)
        self.assertFalse(any("--allow-downgrades" in cmd for cmd in prereq_calls), prereq_calls)
        self.assertTrue(any("--allow-downgrades" in cmd for cmd in deb_calls), deb_calls)
        self.assertTrue(any("Dpkg::Options::=--force-confold" in cmd for cmd in deb_calls), deb_calls)

        # 3) Nightly -> Nightly (SHA_A -> SHA_B, where SHA_B < SHA_A hex, same dpkg version 1.5.3-1+portable)
        res_n2 = self.run_installer(
            AF_UPDATE_CHANNEL="nightly",
            AF_VERSION_SCHEME="synthetic_commit",
            AF_CHANNEL_SWITCH="0",
            AF_TARGET_VERSION=f"1.5.3-{SHA_B}",
        )
        self.assertEqual(res_n2.returncode, 0, res_n2.stdout + res_n2.stderr)
        self.assertEqual(
            (self.root / "var/lib/kasmvnc/.af-version").read_text(encoding="utf-8").strip(),
            f"1.5.3-{SHA_B}",
        )
        deb_calls_n2 = [
            cmd for cmd in self.read_commands()
            if cmd[0] == "apt-get" and "install" in cmd and any(a.endswith(".deb") for a in cmd)
        ]
        self.assertTrue(any("--reinstall" in cmd for cmd in deb_calls_n2), deb_calls_n2)

        # 4) Switch nightly (dpkg 1.5.3-1+portable) -> stable (dpkg 1.5.2-1) with AF_CHANNEL_SWITCH=1
        res_back_ok = self.run_installer(
            AF_UPDATE_CHANNEL="stable",
            AF_VERSION_SCHEME="synthetic_commit",
            AF_CHANNEL_SWITCH="1",
        )
        self.assertEqual(res_back_ok.returncode, 0, res_back_ok.stdout + res_back_ok.stderr)
        self.assertEqual((self.root / "var/lib/kasmvnc/.af-version").read_text(encoding="utf-8").strip(), "1.5.2-1")
        deb_calls_back = [
            cmd for cmd in self.read_commands()
            if cmd[0] == "apt-get" and "install" in cmd and any(a.endswith(".deb") for a in cmd)
        ]
        self.assertTrue(any("--allow-downgrades" in cmd for cmd in deb_calls_back), deb_calls_back)

    def test_fail_closed_on_bad_version_missing_digest_or_bad_provenance(self):
        # Invalid channel
        bad_chan = self.run_installer(AF_UPDATE_CHANNEL="preview")
        self.assertNotEqual(bad_chan.returncode, 0)
        self.assertIn("Invalid AF_UPDATE_CHANNEL", bad_chan.stderr)

        # Bad target version (missing 40-hex commit SHA)
        bad_ver = self.run_installer(AF_UPDATE_CHANNEL="nightly", AF_TARGET_VERSION="1.5.3")
        self.assertNotEqual(bad_ver.returncode, 0)
        self.assertIn("Invalid KasmVNC nightly target version", bad_ver.stderr)

        # Missing entry in .sha256 manifest
        sha_url = f"{S3_BASE}/kasmvnc/{SHA_B}/kasmvncserver_portable_1.5.3_master_{SHA_B[:6]}_adapters_amd64.sha256"
        self.routes[sha_url] = {"body": f"{'a' * 64}  unrelated.rpm\n"}
        missing_digest = self.run_installer(AF_UPDATE_CHANNEL="nightly", AF_TARGET_VERSION=f"1.5.3-{SHA_B}")
        self.assertNotEqual(missing_digest.returncode, 0)
        self.assertIn("missing a valid digest", missing_digest.stderr)

        # Corrupt .deb payload (SHA-256 mismatch)
        self.configure_default_routes()
        deb_url = f"{S3_BASE}/kasmvnc/{SHA_B}/kasmvncserver_portable_1.5.3_master_{SHA_B[:6]}_adapters_amd64.deb"
        self.routes[deb_url] = {"body": json.dumps({"deb_version": "1.5.3-1+portable", "tampered": True})}
        bad_deb = self.run_installer(AF_UPDATE_CHANNEL="nightly", AF_TARGET_VERSION=f"1.5.3-{SHA_B}")
        self.assertNotEqual(bad_deb.returncode, 0)

        # Missing, symlinked, or mismatched provenance.json
        self.configure_default_routes()
        for mode in ("missing", "symlink", "mismatch"):
            bad_prov = self.run_installer(
                AF_UPDATE_CHANNEL="nightly",
                AF_TARGET_VERSION=f"1.5.3-{SHA_B}",
                MOCK_PROVENANCE_MODE=mode,
            )
            self.assertNotEqual(bad_prov.returncode, 0, f"provenance mode {mode} must fail closed")


if __name__ == "__main__":
    unittest.main()
