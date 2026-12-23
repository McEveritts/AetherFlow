"""UpSnap systemd sandbox privilege confinement test."""
from pathlib import Path
import subprocess
import unittest

ROOT = Path(__file__).resolve().parents[1]


class UpSnapInstallerTests(unittest.TestCase):
    def test_sandbox_profile_grants_cap_net_raw_and_af_packet_only_to_upsnap(self):
        source = (ROOT / "packages/system/af-systemd-sandbox").read_text(encoding="utf-8")
        functions = source[source.index("usage() {"):source.index('command_name="${1:-}"')]

        def run_profile(unit):
            proc = subprocess.run(
                ["bash", "-c", "set -euo pipefail\n" + functions + f"\nprofile_block go {unit}\n"],
                capture_output=True,
                text=True,
            )
            self.assertEqual(proc.returncode, 0, proc.stderr)
            return proc.stdout.splitlines()

        upsnap_lines = run_profile("af-upsnap.service")
        self.assertIn("CapabilityBoundingSet=CAP_NET_RAW", upsnap_lines)
        self.assertIn("AmbientCapabilities=CAP_NET_RAW", upsnap_lines)
        self.assertIn("RestrictAddressFamilies=AF_UNIX AF_INET AF_INET6 AF_NETLINK AF_PACKET", upsnap_lines)
        self.assertIn("NoNewPrivileges=yes", upsnap_lines)

        other_lines = run_profile("af-glance.service")
        self.assertIn("CapabilityBoundingSet=", other_lines)
        self.assertIn("AmbientCapabilities=", other_lines)
        self.assertIn("RestrictAddressFamilies=AF_UNIX AF_INET AF_INET6 AF_NETLINK", other_lines)


if __name__ == "__main__":
    unittest.main()
