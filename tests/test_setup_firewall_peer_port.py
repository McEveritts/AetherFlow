"""The setup firewall lets paired servers reach the peer API, and only through their tunnel."""

import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest


ROOT = Path(__file__).resolve().parents[1]
SECURITY_SH = ROOT / "setup/modules/04-security.sh"


@unittest.skipUnless(os.name == "posix" and shutil.which("bash"), "requires POSIX bash")
class SetupFirewallPeerPortTests(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory(prefix="af-setup-firewall-")
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.cmd_log = self.root / "commands.log"
        self.mock_bin = self.root / "mock-bin"
        self.mock_bin.mkdir()
        # -C asks whether a rule exists. Answering no makes setup add every rule.
        body = '#!/bin/bash\nprintf "%s %s\\n" "${0##*/}" "$*" >> "$CMD_LOG"\n[[ "$1" != "-C" ]]\n'
        for tool in ("ufw", "iptables", "ip6tables", "systemctl"):
            script = self.mock_bin / tool
            script.write_text(body, encoding="utf-8")
            script.chmod(0o755)

    def _run(self, snippet: str, peer_port=None) -> list[str]:
        env = {
            **os.environ,
            "PATH": f"{self.mock_bin}:/usr/bin:/bin",
            "CMD_LOG": str(self.cmd_log),
            "OUTTO": str(self.root / "setup.log"),
        }
        env.pop("AF_PEER_LISTEN_PORT", None)
        if peer_port is not None:
            env["AF_PEER_LISTEN_PORT"] = peer_port
        self.cmd_log.unlink(missing_ok=True)
        res = subprocess.run(
            ["bash", "-c", f'set -euo pipefail\nsource "{SECURITY_SH}"\n{snippet}\n'],
            env=env,
            capture_output=True,
            text=True,
            timeout=15,
        )
        self.assertEqual(res.returncode, 0, res.stderr)
        return self.cmd_log.read_text(encoding="utf-8").splitlines()

    def test_ufw_allows_the_peer_port_on_the_tunnel_only(self):
        for configured, expected in ((None, "9443"), ("9555", "9555"), ("0", "9443"), ("9443; id", "9443")):
            with self.subTest(configured=configured):
                cmds = self._run('_setup_firewall_ufw "22/tcp 443/tcp"', configured)
                rule = f"ufw allow in on afpeer0 to any port {expected} proto tcp"
                self.assertIn(rule, cmds)
                self.assertLess(cmds.index(rule), cmds.index("ufw --force enable"))
                self.assertEqual([c for c in cmds if expected in c], [rule])

    def test_iptables_allows_the_peer_port_on_the_tunnel_only(self):
        for tool in ("iptables", "ip6tables"):
            with self.subTest(tool=tool):
                cmds = self._run(f'_fw_apply_iptables_family {tool} "22/tcp 443/tcp"')
                rule = f"{tool} -A INPUT -i afpeer0 -p tcp --dport 9443 -j ACCEPT"
                self.assertIn(rule, cmds)
                self.assertLess(cmds.index(rule), cmds.index(f"{tool} -P INPUT DROP"))
                self.assertEqual([c for c in cmds if "9443" in c and " -A " in c], [rule])


if __name__ == "__main__":
    unittest.main()
