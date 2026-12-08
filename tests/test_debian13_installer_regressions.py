import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tarfile
import io
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
from installer_test_helpers import common_functions
from test_marketplace_catalog_lifecycle_matrix import InstallerFixture


ROOT = Path(__file__).resolve().parents[1]


@unittest.skipUnless(
    os.name == "posix" and shutil.which("bash"),
    "requires POSIX bash",
)
class Debian13InstallerRegressionTests(unittest.TestCase):
    def test_sync_node_global_bins_never_mirrors_system_usr_bin(self):
        helper = common_functions("sync_node_global_bins")
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            fake_usr_bin = root / "usr/bin"
            fake_local_bin = root / "usr/local/bin"
            fake_node_bin = root / "usr/local/nodejs/bin"
            for d in (fake_usr_bin, fake_local_bin, fake_node_bin):
                d.mkdir(parents=True, exist_ok=True)
            (fake_usr_bin / "autoscan").write_text("#!/bin/sh\necho autoconf\n", encoding="utf-8")
            (fake_usr_bin / "autoscan").chmod(0o755)
            (fake_node_bin / "custom-node-cli").write_text("#!/bin/sh\necho ok\n", encoding="utf-8")
            (fake_node_bin / "custom-node-cli").chmod(0o755)

            rebased = (
                helper
                .replace('"/usr/local/nodejs/bin"', f'"{fake_node_bin}"')
                .replace('"/usr/local/bin"', f'"{fake_local_bin}"')
                .replace('"/usr/local/bin/${bin_name}"', f'"{fake_local_bin}/${{bin_name}}"')
                .replace('"/usr/bin/${core_bin}"', f'"{fake_usr_bin}/${{core_bin}}"')
                .replace('"/usr/local/bin/${core_bin}"', f'"{fake_local_bin}/${{core_bin}}"')
                .replace('"/usr/local/nodejs/bin/${core_bin}"', f'"{fake_node_bin}/${{core_bin}}"')
                .replace('/usr/bin|/usr/sbin|/usr/local/bin', f'{fake_usr_bin}|/usr/bin|/usr/sbin|{fake_local_bin}|/usr/local/bin')
            )
            script = (
                "set -euo pipefail\n"
                "command_exists() { [[ \"$1\" == npm ]]; }\n"
                f"npm() {{ printf '%s\\n' \"{root}/usr\"; }}\n"
                f"{rebased}\n"
                "sync_node_global_bins\n"
            )
            res = subprocess.run(["bash", "-c", script], capture_output=True, text=True, timeout=15)
            self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
            self.assertFalse((fake_local_bin / "autoscan").exists())
            self.assertFalse((fake_local_bin / "autoscan").is_symlink())
            self.assertTrue((fake_local_bin / "custom-node-cli").is_symlink())


if __name__ == "__main__":
    unittest.main()
