"""Private Node.js runtime provisioning, verification, and removal tests for Outline VPN and n8n."""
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
from installer_test_helpers import ROOT, common_functions  # noqa: E402
from test_marketplace_catalog_lifecycle_matrix import InstallerFixture  # noqa: E402


def _make_fake_node_tarball(target: Path, top_dir: str, node_version: str) -> str:
    """Create a minimal .tar.xz Node.js distribution archive and return its sha256."""
    node_script = (
        "#!/bin/sh\n"
        f'if [ "$1" = "-v" ] || [ "$1" = "--version" ]; then printf "v{node_version}\\n"; exit 0; fi\n'
        'if [ "$1" = "-e" ]; then\n'
        f'  MAJOR="{node_version.split(".")[0]}"\n'
        '  case "$2" in\n'
        '    *"!== ${MAJOR}"*|*"!== "$MAJOR*) exit 0 ;;\n'
        '  esac\n'
        '  python3 -c \'import re, sys; m = re.search(r"!==\\s*(\\d+)", sys.argv[2]); '
        'sys.exit(0 if (not m or m.group(1) == sys.argv[1]) else 1)\' "$MAJOR" "$2"\n'
        '  exit $?\n'
        'fi\n'
        'exit 0\n'
    ).encode()
    npm_script = b"#!/bin/sh\nexit 0\n"
    with tarfile.open(target, "w:xz") as archive:
        for name, payload in ((f"{top_dir}/bin/node", node_script), (f"{top_dir}/bin/npm", npm_script)):
            entry = tarfile.TarInfo(name)
            entry.size = len(payload)
            entry.mode = 0o755
            archive.addfile(entry, io.BytesIO(payload))
    return hashlib.sha256(target.read_bytes()).hexdigest()


def _install_curl_node_override(fixture: InstallerFixture, *, shasums_override=None, node_version="24.23.0"):
    """Wrap fixture's curl shim inside fixture.root without modifying InstallerFixture."""
    real_curl = fixture.root / "mock-bin/curl"
    delegate = fixture.root / "orig-bin/curl"
    if not delegate.exists():
        delegate.parent.mkdir(parents=True, exist_ok=True)
        real_curl.rename(delegate)
    override_json = json.dumps({
        "delegate": str(delegate),
        "node_tar": str(fixture.root / "node.tar.xz"),
        "node_version": node_version,
        "shasums_override": shasums_override,
    })
    real_curl.write_text(
        "#!/usr/bin/python3\n"
        "import hashlib, json, os, pathlib, sys\n"
        f"CFG = json.loads({override_json!r})\n"
        "args = sys.argv[1:]\n"
        "url = next((a for a in args if a.startswith('http')), '')\n"
        "target = None\n"
        "for opt in ('-o', '-O', '--output'):\n"
        "    if opt in args:\n"
        "        target = args[args.index(opt) + 1]\n"
        "if 'nodejs.org/dist/latest-v' in url and 'SHASUMS256.txt' in url and target:\n"
        "    if CFG['shasums_override'] is not None:\n"
        "        payload = CFG['shasums_override'].encode()\n"
        "    else:\n"
        "        digest = hashlib.sha256(pathlib.Path(CFG['node_tar']).read_bytes()).hexdigest()\n"
        "        payload = f\"{digest}  node-v{CFG['node_version']}-linux-x64.tar.xz\\n\".encode()\n"
        "    pathlib.Path(target).write_bytes(payload)\n"
        "    sys.exit(0)\n"
        "os.execv(CFG['delegate'], ['curl', *args])\n"
    )
    real_curl.chmod(0o755)


class PrivateNodeRuntimeHelperTests(unittest.TestCase):
    def _run_helper(self, root: Path, arch: str, shasums_text: str, tarball: Path, command: str):
        helpers = common_functions(
            "verify_sha256",
            "verify_download_sha256",
            "download_file",
            "install_private_node_runtime",
        )
        helper_file = root / "helpers.sh"
        helper_file.write_text(helpers)
        script = f'''set -euo pipefail
source "{helper_file}"
print_error() {{ printf 'ERROR: %s\\n' "$*" >&2; }}
print_warn() {{ printf 'WARN: %s\\n' "$*" >&2; }}
log_info() {{ printf '%s\\n' "$*"; }}
uname() {{ [[ "${{1:-}}" == "-m" ]] && printf '%s\\n' "{arch}" || command uname "$@"; }}
curl() {{
    local url="" out="" prev="" arg
    for arg in "$@"; do
        if [[ "$prev" == "-o" ]]; then out="$arg"; fi
        if [[ "$arg" == https://* ]]; then url="$arg"; fi
        prev="$arg"
    done
    printf '%s\\n' "$url" >> "{root}/curl.log"
    if [[ "$url" == *SHASUMS256.txt ]]; then
        printf '%s' "$TEST_SHASUMS" > "$out"
    elif [[ "$url" == *.tar.xz ]]; then
        cp "{tarball}" "$out"
    else
        return 22
    fi
}}
{command}
'''
        env = {
            **os.environ,
            "LOGFILE": str(root / "install.log"),
            "TEST_SHASUMS": shasums_text,
        }
        return subprocess.run(["bash", "-c", script], env=env, capture_output=True, text=True, timeout=30)

    def test_installs_verified_runtime_for_x64_and_arm64_and_is_idempotent(self):
        for uname_m, node_arch, major, version in (
            ("x86_64", "x64", "22", "22.23.5"),
            ("aarch64", "arm64", "24", "24.23.0"),
        ):
            with self.subTest(arch=node_arch, major=major), tempfile.TemporaryDirectory() as tmp:
                root = Path(tmp)
                archive_name = f"node-v{version}-linux-{node_arch}.tar.xz"
                tarball = root / archive_name
                digest = _make_fake_node_tarball(tarball, f"node-v{version}-linux-{node_arch}", version)
                shasums = f"{digest}  {archive_name}\n"
                dest = root / "runtime"

                first = self._run_helper(root, uname_m, shasums, tarball, f'install_private_node_runtime {major} "{dest}"')
                self.assertEqual(first.returncode, 0, first.stdout + first.stderr)
                self.assertTrue((dest / "bin/node").is_file())
                self.assertTrue((dest / "bin/node").stat().st_mode & 0o111)
                self.assertEqual((dest / ".af-node-major").read_text().strip(), major)
                self.assertEqual((dest / ".af-node-archive").read_text().strip(), f"node-v{version}-linux-{node_arch}")
                curl_calls_first = (root / "curl.log").read_text().splitlines()
                self.assertEqual(
                    curl_calls_first,
                    [
                        f"https://nodejs.org/dist/latest-v{major}.x/SHASUMS256.txt",
                        f"https://nodejs.org/dist/latest-v{major}.x/{archive_name}",
                    ],
                )

                second = self._run_helper(root, uname_m, shasums, tarball, f'install_private_node_runtime {major} "{dest}"')
                self.assertEqual(second.returncode, 0, second.stdout + second.stderr)
                self.assertEqual(
                    (root / "curl.log").read_text().splitlines(),
                    curl_calls_first + [f"https://nodejs.org/dist/latest-v{major}.x/SHASUMS256.txt"],
                    "An up-to-date runtime must only re-check SHASUMS256.txt and skip the download",
                )

                offline = self._run_helper(root, uname_m, "", tarball, f'curl() {{ return 6; }}; install_private_node_runtime {major} "{dest}"')
                self.assertEqual(offline.returncode, 0, offline.stdout + offline.stderr)
                self.assertIn("keeping the existing private runtime", offline.stdout + offline.stderr)
                self.assertEqual((dest / ".af-node-archive").read_text().strip(), f"node-v{version}-linux-{node_arch}")

                patch_version = f"{major}.99.1"
                patch_name = f"node-v{patch_version}-linux-{node_arch}.tar.xz"
                patch_tar = root / patch_name
                patch_digest = _make_fake_node_tarball(patch_tar, f"node-v{patch_version}-linux-{node_arch}", patch_version)
                patched = self._run_helper(root, uname_m, f"{patch_digest}  {patch_name}\n", patch_tar, f'install_private_node_runtime {major} "{dest}"')
                self.assertEqual(patched.returncode, 0, patched.stdout + patched.stderr)
                self.assertEqual((dest / ".af-node-archive").read_text().strip(), f"node-v{patch_version}-linux-{node_arch}")
                self.assertEqual((root / "curl.log").read_text().splitlines()[-1], f"https://nodejs.org/dist/latest-v{major}.x/{patch_name}")
                self.assertEqual(list(root.glob(".*.af-node-*")), [])

    def test_checksum_mismatch_aborts_and_preserves_existing_runtime(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            archive22 = "node-v22.23.5-linux-x64.tar.xz"
            tar22 = root / archive22
            digest22 = _make_fake_node_tarball(tar22, "node-v22.23.5-linux-x64", "22.23.5")
            dest = root / "runtime"

            ok = self._run_helper(root, "x86_64", f"{digest22}  {archive22}\n", tar22, f'install_private_node_runtime 22 "{dest}"')
            self.assertEqual(ok.returncode, 0, ok.stdout + ok.stderr)

            archive24 = "node-v24.23.0-linux-x64.tar.xz"
            tar24 = root / archive24
            _make_fake_node_tarball(tar24, "node-v24.23.0-linux-x64", "24.23.0")
            bad_shasums = f"{'0' * 64}  {archive24}\n"

            failed = self._run_helper(root, "x86_64", bad_shasums, tar24, f'install_private_node_runtime 24 "{dest}"')
            self.assertNotEqual(failed.returncode, 0)
            self.assertIn("digest mismatch", failed.stdout + failed.stderr)
            self.assertEqual((dest / ".af-node-major").read_text().strip(), "22")
            self.assertEqual(list(root.glob(".*.af-node-*")), [])

    def test_rejects_bad_archive_name_invalid_major_and_symlink_dest(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            tar22 = root / "node.tar.xz"
            digest = _make_fake_node_tarball(tar22, "node-v22.23.5-linux-x64", "22.23.5")
            dest = root / "runtime"

            wrong_major = self._run_helper(
                root, "x86_64", f"{digest}  node-v20.20.2-linux-x64.tar.xz\n", tar22,
                f'install_private_node_runtime 22 "{dest}"',
            )
            self.assertNotEqual(wrong_major.returncode, 0)
            self.assertFalse(dest.exists())

            bad_major = self._run_helper(root, "x86_64", "", tar22, f'install_private_node_runtime 22/evil "{dest}"')
            self.assertNotEqual(bad_major.returncode, 0)

            real_dir = root / "real"
            real_dir.mkdir()
            link_dest = root / "link-runtime"
            link_dest.symlink_to(real_dir)
            symlink_res = self._run_helper(root, "x86_64", f"{digest}  node-v22.23.5-linux-x64.tar.xz\n", tar22,
                                           f'install_private_node_runtime 22 "{link_dest}"')
            self.assertNotEqual(symlink_res.returncode, 0)


class OutlineVpnPrivateNodeTests(unittest.TestCase):
    def setUp(self):
        self.fixture = InstallerFixture("outlinevpn")
        self.addCleanup(self.fixture.close)
        run = self.fixture.run
        missing_helper = str(self.fixture.root / "usr/local/bin/af-certbot-sync")
        self.fixture.run = lambda action="install", port=None, **environment: run(
            action, port, **{"AF_CERTBOT_SYNC_BIN": missing_helper, **environment})

    def test_outlinevpn_uses_private_node_22_without_ensure_node_and_remover_deletes_runtime(self):
        installer_src = (ROOT / "packages/package/install/installpackage-outlinevpn").read_text()
        self.assertIsNone(re.search(r"(?m)^\s*ensure_node\b", installer_src))

        res = self.fixture.run("install")
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)

        private_node = self.fixture.root / "opt/outlinevpn/.runtime/bin/node"
        self.assertTrue(private_node.is_file() and private_node.stat().st_mode & 0o111)
        self.assertEqual((self.fixture.root / "opt/outlinevpn/.runtime/.af-node-major").read_text().strip(), "22")

        unit = (self.fixture.root / "etc/systemd/system/af-outlinevpn.service").read_text()
        self.assertIn(f"ExecStart={private_node} {self.fixture.root / 'opt/outlinevpn/app/main.js'}", unit)

        removed = self.fixture.run("uninstall", DELETE_DATA="false")
        self.assertEqual(removed.returncode, 0, removed.stdout + removed.stderr)
        self.assertFalse((self.fixture.root / "opt/outlinevpn/.runtime").exists())
        self.assertFalse((self.fixture.root / "opt/outlinevpn").exists())

    def test_outlinevpn_private_node_checksum_mismatch_aborts_install(self):
        _install_curl_node_override(
            self.fixture,
            shasums_override=f"{'0' * 64}  node-v22.23.5-linux-x64.tar.xz\n",
        )
        res = self.fixture.run("install")
        self.assertNotEqual(res.returncode, 0)
        self.assertIn("digest mismatch", res.stdout + res.stderr)
        self.assertFalse(self.fixture.lock.exists())
        self.assertFalse((self.fixture.root / "opt/outlinevpn").exists())


class N8nPrivateNodeTests(unittest.TestCase):
    def setUp(self):
        self.fixture = InstallerFixture("n8n")
        self.addCleanup(self.fixture.close)
        run = self.fixture.run
        missing_helper = str(self.fixture.root / "usr/local/bin/af-certbot-sync")
        self.fixture.run = lambda action="install", port=None, **environment: run(
            action, port, **{"AF_CERTBOT_SYNC_BIN": missing_helper, **environment})
        _install_curl_node_override(self.fixture, node_version="24.23.0")

    def test_n8n_install_uses_private_node_24_no_ensure_node_and_remover_deletes_runtime(self):
        installer_src = (ROOT / "packages/package/install/installpackage-n8n").read_text()
        self.assertIsNone(re.search(r"(?m)^\s*ensure_node\b", installer_src))

        res = self.fixture.run("install")
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)

        runtime_dir = self.fixture.root / "opt/n8n-runtime"
        private_node = runtime_dir / "bin/node"
        self.assertTrue(private_node.is_file() and private_node.stat().st_mode & 0o111)
        self.assertEqual((runtime_dir / ".af-node-major").read_text().strip(), "24")

        unit = (self.fixture.root / "etc/systemd/system/n8n.service").read_text()
        self.assertIn(f"ExecStart={private_node} {self.fixture.root / 'opt/n8n/node_modules/.bin/n8n'}", unit)
        self.assertIn(f"Environment=PATH={runtime_dir / 'bin'}:", unit)

        wrapper = self.fixture.root / "usr/local/bin/n8n"
        self.assertTrue(wrapper.is_file() and not wrapper.is_symlink())
        self.assertTrue(wrapper.stat().st_mode & 0o111)
        wrapper_text = wrapper.read_text()
        self.assertIn(str(runtime_dir / "bin"), wrapper_text)
        self.assertIn(str(self.fixture.root / "opt/n8n/node_modules/.bin/n8n"), wrapper_text)

        self.assertEqual((self.fixture.root / "var/lib/n8n/.af-version").read_text().strip(), "2.1.0")

        removed = self.fixture.run("uninstall", DELETE_DATA="false")
        self.assertEqual(removed.returncode, 0, removed.stdout + removed.stderr)
        self.assertFalse(runtime_dir.exists())
        self.assertFalse((self.fixture.root / "opt/n8n").exists())
        self.assertFalse(wrapper.exists())

    def test_n8n_private_node_checksum_mismatch_aborts_install(self):
        _install_curl_node_override(
            self.fixture,
            shasums_override=f"{'0' * 64}  node-v24.23.0-linux-x64.tar.xz\n",
        )
        res = self.fixture.run("install")
        self.assertNotEqual(res.returncode, 0)
        self.assertIn("digest mismatch", res.stdout + res.stderr)
        self.assertFalse(self.fixture.lock.exists())
        self.assertFalse((self.fixture.root / "opt/n8n-runtime").exists())
        self.assertFalse((self.fixture.root / "etc/systemd/system/n8n.service").exists())

    def test_package_automation_probes_use_private_runtime(self):
        catalog = json.loads((ROOT / "config/package_automation.json").read_text())
        n8n_cmd = " ".join(catalog["n8n"]["version_command"])
        self.assertIn("/opt/n8n-runtime/bin", n8n_cmd)
        self.assertIn("/opt/n8n-runtime/bin/node", n8n_cmd)
        outline_cmd = catalog["outlinevpn"]["version_command"]
        self.assertEqual(outline_cmd, ["cat", "/opt/outlinevpn/.af-version"])


if __name__ == "__main__":
    unittest.main()
