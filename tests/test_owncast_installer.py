"""Owncast systemd sandbox profile rendering test."""

from __future__ import annotations

import json
from pathlib import Path
import subprocess
import unittest

ROOT = Path(__file__).resolve().parents[1]


class OwncastInstallerTests(unittest.TestCase):
    def test_n4_n9_bash_sandbox_renderer_owncast_profile(self) -> None:
        """N4/N9: Verify bash sandbox renderer (packages/system/af-systemd-sandbox) grants af-owncast ProcSubset=all and ProtectHome=yes."""
        sandbox_script = ROOT / "packages/system/af-systemd-sandbox"
        src = sandbox_script.read_text(encoding="utf-8")
        start = src.index("profile_block() {")
        end = src.index("\nremove_sandbox_dropin()", start)
        func_src = src[start:end]
        automation = json.loads((ROOT / "config/package_automation.json").read_text(encoding="utf-8"))
        profile = automation["owncast"]["sandbox_profile"]
        # node is the go hardening minus MemoryDenyWriteExecute, which Owncast 0.2.5 crashes under.
        self.assertEqual(profile, "node")
        proc = subprocess.run(
            ["bash", "-euo", "pipefail", "-c", f"{func_src}\nprofile_block {profile} af-owncast.service"],
            capture_output=True,
            text=True,
            check=False,
        )
        self.assertEqual(proc.returncode, 0, proc.stdout + proc.stderr)
        rendered = set(proc.stdout.splitlines())
        self.assertIn("ProcSubset=all", rendered)
        self.assertIn("ProtectHome=yes", rendered)
        self.assertNotIn("MemoryDenyWriteExecute=yes", rendered)
        self.assertIn("ProtectProc=invisible", rendered)
        self.assertIn("UMask=0077", rendered)


if __name__ == "__main__":
    unittest.main()
