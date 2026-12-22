"""Private Node.js runtime provisioning and verification tests."""
import hashlib
import io
import os
from pathlib import Path
import subprocess
import sys
import tarfile
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
from installer_test_helpers import common_functions  # noqa: E402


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


if __name__ == "__main__":
    unittest.main()
