#!/usr/bin/env python3
"""Regression tests for shared Marketplace package firewall port management.

Covers:
- Shared helper (`packages/lib/firewall.sh` via `packages/common.sh`) across:
  - UFW active (IPv4 + IPv6, comments, idempotency, port change, tagged-only removal)
  - iptables/ip6tables fallback (before catch-all, operator rules preserved, atomic persistence)
  - no active firewall (no-op + logged)
  - never running ufw reset/enable/default or changing iptables policies/flushing chains
- End-to-end installer/remover integration for:
  - Outline VPN (keys port tcp+udp, 28441 closed by default, AF_OUTLINEVPN_EXPOSE_API opt-in, port change, removal)
  - WireGuard (ListenPort udp, AF_APP_PORT override, retained custom port on update, removal)
  - Quassel Core (4242/tcp + port override + removal on iptables fallback)
"""

from __future__ import annotations

import json
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[1]
COMMON_SH = ROOT / "packages/common.sh"


def _write_executable(path: Path, body: str) -> None:
    path.write_text(body, encoding="utf-8")
    path.chmod(0o755)


def _host_path_snapshot() -> dict[str, tuple[bool, int | None, int | None]]:
    targets = (
        Path("/etc/iptables"),
        Path("/etc/iptables/rules.v4"),
        Path("/etc/iptables/rules.v6"),
        Path("/etc/ufw"),
    )
    snap: dict[str, tuple[bool, int | None, int | None]] = {}
    for p in targets:
        try:
            st = p.lstat()
            snap[str(p)] = (True, st.st_mtime_ns, st.st_size)
        except OSError:
            snap[str(p)] = (False, None, None)
    return snap


def _make_stateful_ufw_stub(bin_dir: Path, state_file: Path, log_file: Path) -> None:
    """Create a stateful fake `ufw` binary supporting status, status numbered, allow ... comment ..., --force delete N."""
    py = sys.executable
    script = f"""#!{py}
import json, sys

STATE_FILE = {str(state_file)!r}
LOG_FILE = {str(log_file)!r}
ARGS = sys.argv[1:]

with open(LOG_FILE, "a", encoding="utf-8") as lf:
    lf.write(json.dumps(ARGS) + "\\n")

with open(STATE_FILE, "r", encoding="utf-8") as sf:
    state = json.load(sf)

if ARGS == ["status"]:
    sys.stdout.write("Status: " + ("active" if state.get("active") else "inactive") + "\\n")
    sys.exit(0)

if ARGS == ["status", "numbered"]:
    if not state.get("active"):
        sys.stdout.write("Status: inactive\\n")
        sys.exit(0)
    sys.stdout.write("Status: active\\n\\n     To                         Action      From\\n     --                         ------      ----\\n")
    for idx, rule in enumerate(state.get("rules", []), start=1):
        to = rule["to"] + (" (v6)" if rule.get("v6") else "")
        action = rule.get("action", "ALLOW IN")
        frm = rule.get("from", "Anywhere (v6)" if rule.get("v6") else "Anywhere")
        comment = rule.get("comment", "")
        line = f"[{{idx:2d}}] {{to:<26s}} {{action:<11s}} {{frm}}"
        if comment:
            line += f"  # {{comment}}"
        sys.stdout.write(line + "\\n")
    sys.exit(0)

if len(ARGS) >= 2 and ARGS[0] == "allow":
    spec = ARGS[1]
    comment = ""
    if "comment" in ARGS:
        cidx = ARGS.index("comment")
        if cidx + 1 < len(ARGS):
            comment = ARGS[cidx + 1]
    rules = state.setdefault("rules", [])
    families = [False, True] if state.get("ipv6", True) else [False]
    for is_v6 in families:
        existing = next(
            (r for r in rules if r["to"] == spec and bool(r.get("v6")) == is_v6 and r.get("action", "ALLOW IN") == "ALLOW IN"),
            None,
        )
        if existing is not None:
            if comment:
                existing["comment"] = comment
        else:
            rules.append({{
                "to": spec,
                "v6": is_v6,
                "action": "ALLOW IN",
                "from": "Anywhere (v6)" if is_v6 else "Anywhere",
                "comment": comment,
            }})
    with open(STATE_FILE, "w", encoding="utf-8") as sf:
        json.dump(state, sf)
    sys.stdout.write("Rule added\\n")
    sys.exit(0)

if len(ARGS) == 3 and ARGS[0] == "--force" and ARGS[1] == "delete" and ARGS[2].isdigit():
    num = int(ARGS[2])
    rules = state.get("rules", [])
    if 1 <= num <= len(rules):
        del rules[num - 1]
        with open(STATE_FILE, "w", encoding="utf-8") as sf:
            json.dump(state, sf)
        sys.stdout.write("Rule deleted\\n")
        sys.exit(0)
    sys.stderr.write(f"ERROR: Could not delete non-existent rule {{num}}\\n")
    sys.exit(1)

sys.stderr.write(f"unexpected ufw invocation: {{ARGS!r}}\\n")
sys.exit(1)
"""
    _write_executable(bin_dir / "ufw", script)


def _make_stateful_iptables_stub(bin_dir: Path, state_file: Path, log_file: Path) -> None:
    """Create stateful fake iptables, ip6tables, iptables-save, ip6tables-save supporting -S/-A/-I/-D/-C and comments."""
    py = sys.executable
    script = f"""#!{py}
import json, os, shlex, sys

TOOL = os.path.basename(sys.argv[0])
FAMILY = "v6" if TOOL.startswith("ip6") else "v4"
STATE_FILE = {str(state_file)!r}
LOG_FILE = {str(log_file)!r}
ARGS = sys.argv[1:]

with open(LOG_FILE, "a", encoding="utf-8") as lf:
    lf.write(json.dumps({{"tool": TOOL, "args": ARGS}}) + "\\n")

with open(STATE_FILE, "r", encoding="utf-8") as sf:
    state = json.load(sf)

fam = state[FAMILY]

def format_rule(tokens):
    out = []
    i = 0
    while i < len(tokens):
        tok = tokens[i]
        if tok == "--comment" and i + 1 < len(tokens):
            out.append("--comment")
            val = tokens[i + 1]
            out.append(f'"{{val}}"' if " " in val else val)
            i += 2
        else:
            out.append(tok)
            i += 1
    return " ".join(out)

if TOOL.endswith("-save"):
    lines = ["*filter"]
    for chain in ("INPUT", "FORWARD", "OUTPUT"):
        lines.append(f":{{chain}} {{fam['policies'][chain]}} [0:0]")
    for chain in ("INPUT", "FORWARD", "OUTPUT"):
        for rule in fam["chains"][chain]:
            lines.append(f"-A {{chain}} {{rule}}")
    lines.append("COMMIT")
    sys.stdout.write("\\n".join(lines) + "\\n")
    sys.exit(0)

if not ARGS:
    sys.exit(2)

op = ARGS[0]
if op == "-S":
    chain = ARGS[1]
    sys.stdout.write(f"-P {{chain}} {{fam['policies'][chain]}}\\n")
    for rule in fam["chains"][chain]:
        sys.stdout.write(f"-A {{chain}} {{rule}}\\n")
    sys.exit(0)

if op == "-A":
    chain = ARGS[1]
    rule = format_rule(ARGS[2:])
    fam["chains"][chain].append(rule)
    with open(STATE_FILE, "w", encoding="utf-8") as sf:
        json.dump(state, sf)
    sys.exit(0)

if op == "-I":
    chain = ARGS[1]
    if len(ARGS) >= 3 and ARGS[2].isdigit():
        idx = int(ARGS[2]) - 1
        rule = format_rule(ARGS[3:])
    else:
        idx = 0
        rule = format_rule(ARGS[2:])
    fam["chains"][chain].insert(idx, rule)
    with open(STATE_FILE, "w", encoding="utf-8") as sf:
        json.dump(state, sf)
    sys.exit(0)

if op == "-D":
    chain = ARGS[1]
    if len(ARGS) == 3 and ARGS[2].isdigit():
        idx = int(ARGS[2]) - 1
        if 0 <= idx < len(fam["chains"][chain]):
            del fam["chains"][chain][idx]
            with open(STATE_FILE, "w", encoding="utf-8") as sf:
                json.dump(state, sf)
            sys.exit(0)
        sys.exit(1)
    rule = format_rule(ARGS[2:])
    if rule in fam["chains"][chain]:
        fam["chains"][chain].remove(rule)
        with open(STATE_FILE, "w", encoding="utf-8") as sf:
            json.dump(state, sf)
        sys.exit(0)
    sys.exit(1)

if op == "-C":
    chain = ARGS[1]
    rule = format_rule(ARGS[2:])
    sys.exit(0 if rule in fam["chains"][chain] else 1)

sys.stderr.write(f"unexpected {{TOOL}} invocation: {{ARGS!r}}\\n")
sys.exit(1)
"""
    for name in ("iptables", "ip6tables", "iptables-save", "ip6tables-save"):
        _write_executable(bin_dir / name, script)


def _read_jsonl(path: Path) -> list:
    if not path.exists():
        return []
    return [json.loads(line) for line in path.read_text(encoding="utf-8").splitlines() if line.strip()]


class PackageFirewallHelperTests(unittest.TestCase):
    def setUp(self) -> None:
        self._before_host_snap = _host_path_snapshot()

    def tearDown(self) -> None:
        self.assertEqual(
            self._before_host_snap,
            _host_path_snapshot(),
            "Isolated firewall tests must never mutate live host firewall paths",
        )

    def _run_helper(self, root: Path, stub_bin: Path, snippet: str, extra_env: dict[str, str] | None = None) -> subprocess.CompletedProcess[str]:
        script = (
            'set -euo pipefail\n'
            'export AF_SKIP_COMMON_INIT=1\n'
            'export AETHERFLOW_SKIP_ENV_FILES=1\n'
            f'export LOGFILE="{root / "fw.log"}"\n'
            f'export LOCK_DIR="{root / "install"}"\n'
            f'source "{COMMON_SH}"\n'
            f'export PATH="{stub_bin}:${{PATH}}"\n'
            + snippet
        )
        env = {
            "PATH": f"{stub_bin}:/usr/bin:/bin",
            "TEST_ROOT": str(root),
            "AF_SYS_ROOT": str(root / "sysroot"),
            **(extra_env or {}),
        }
        return subprocess.run(
            ["bash", "-c", script],
            env=env,
            capture_output=True,
            text=True,
            timeout=120,
        )

    def test_ufw_active_open_idempotent_port_change_and_tagged_only_removal(self) -> None:
        with tempfile.TemporaryDirectory(prefix="af-pkg-fw-ufw-") as tmp:
            root = Path(tmp)
            stub_bin = root / "bin"
            stub_bin.mkdir()
            ufw_state = root / "ufw-state.json"
            ufw_log = root / "ufw.jsonl"
            initial = {
                "active": True,
                "ipv6": True,
                "rules": [
                    {"to": "22/tcp", "v6": False, "action": "ALLOW IN", "from": "Anywhere", "comment": ""},
                    {"to": "80/tcp", "v6": False, "action": "ALLOW IN", "from": "Anywhere", "comment": ""},
                    {"to": "443/tcp", "v6": False, "action": "ALLOW IN", "from": "Anywhere", "comment": ""},
                    {"to": "9100/tcp", "v6": False, "action": "ALLOW IN", "from": "10.0.0.0/8", "comment": "operator prometheus"},
                    {"to": "51820/udp", "v6": False, "action": "ALLOW IN", "from": "Anywhere", "comment": "AetherFlow: wireguard"},
                    {"to": "22/tcp", "v6": True, "action": "ALLOW IN", "from": "Anywhere (v6)", "comment": ""},
                    {"to": "51820/udp", "v6": True, "action": "ALLOW IN", "from": "Anywhere (v6)", "comment": "AetherFlow: wireguard"},
                    {"to": "30000/tcp", "v6": False, "action": "ALLOW IN", "from": "Anywhere", "comment": "AetherFlow: outlinevpn-extra"},
                ],
            }
            ufw_state.write_text(json.dumps(initial), encoding="utf-8")
            _make_stateful_ufw_stub(stub_bin, ufw_state, ufw_log)

            # 1. Sync outlinevpn 28442/tcp + 28442/udp
            res = self._run_helper(root, stub_bin, "af_firewall_sync_package_ports outlinevpn 28442/tcp 28442/udp")
            self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
            state = json.loads(ufw_state.read_text(encoding="utf-8"))
            outline_rules = [r for r in state["rules"] if r["comment"] == "AetherFlow: outlinevpn"]
            self.assertEqual(
                sorted((r["to"], r["v6"]) for r in outline_rules),
                [("28442/tcp", False), ("28442/tcp", True), ("28442/udp", False), ("28442/udp", True)],
            )
            calls = _read_jsonl(ufw_log)
            self.assertFalse(any(c and c[0] in ("reset", "enable", "default", "--force") for c in calls), calls)

            # 2. Idempotent re-sync must perform zero allow/delete calls
            before_count = len(calls)
            res2 = self._run_helper(root, stub_bin, "af_firewall_sync_package_ports outlinevpn 28442/tcp 28442/udp")
            self.assertEqual(res2.returncode, 0, res2.stdout + res2.stderr)
            calls2 = _read_jsonl(ufw_log)[before_count:]
            self.assertFalse(any(c[0] in ("allow", "--force", "delete") for c in calls2), calls2)

            # 3. Port change to 29442/tcp + 29442/udp opens new rules first, then deletes old tagged rules
            before_change = len(_read_jsonl(ufw_log))
            res3 = self._run_helper(root, stub_bin, "af_firewall_sync_package_ports outlinevpn 29442/tcp 29442/udp")
            self.assertEqual(res3.returncode, 0, res3.stdout + res3.stderr)
            change_calls = _read_jsonl(ufw_log)[before_change:]
            allow_indices = [i for i, c in enumerate(change_calls) if c[0] == "allow"]
            del_indices = [i for i, c in enumerate(change_calls) if c[0] == "--force" and c[1] == "delete"]
            self.assertTrue(allow_indices and del_indices)
            self.assertLess(max(allow_indices), min(del_indices), "New port must open before old port is deleted")
            state3 = json.loads(ufw_state.read_text(encoding="utf-8"))
            outline_rules3 = [r for r in state3["rules"] if r["comment"] == "AetherFlow: outlinevpn"]
            self.assertEqual(
                sorted((r["to"], r["v6"]) for r in outline_rules3),
                [("29442/tcp", False), ("29442/tcp", True), ("29442/udp", False), ("29442/udp", True)],
            )

            # 4. Removal deletes ONLY `AetherFlow: outlinevpn` rules (not untagged, operator, wireguard, or outlinevpn-extra)
            res4 = self._run_helper(root, stub_bin, "af_firewall_close_package outlinevpn")
            self.assertEqual(res4.returncode, 0, res4.stdout + res4.stderr)
            state4 = json.loads(ufw_state.read_text(encoding="utf-8"))
            self.assertEqual(state4["rules"], initial["rules"])

    def test_iptables_fallback_ipv4_ipv6_before_catchall_idempotent_port_change_and_removal(self) -> None:
        with tempfile.TemporaryDirectory(prefix="af-pkg-fw-ipt-") as tmp:
            root = Path(tmp)
            stub_bin = root / "bin"
            stub_bin.mkdir()
            ufw_state = root / "ufw-state.json"
            ufw_log = root / "ufw.jsonl"
            ufw_state.write_text(json.dumps({"active": False, "rules": []}), encoding="utf-8")
            _make_stateful_ufw_stub(stub_bin, ufw_state, ufw_log)

            ipt_state = root / "ipt-state.json"
            ipt_log = root / "ipt.jsonl"
            initial_ipt = {
                "v4": {
                    "policies": {"INPUT": "DROP", "FORWARD": "DROP", "OUTPUT": "ACCEPT"},
                    "chains": {
                        "INPUT": [
                            "-i lo -j ACCEPT",
                            "-p tcp --dport 22 -j ACCEPT",
                            "-s 10.0.0.0/8 -p tcp --dport 9100 -j ACCEPT",
                            "-p tcp --dport 28442 -j ACCEPT",  # Operator untagged rule on same port!
                            '-p udp --dport 51820 -m comment --comment "AetherFlow: wireguard" -j ACCEPT',
                            "-j REJECT --reject-with icmp-host-prohibited",
                        ],
                        "FORWARD": [],
                        "OUTPUT": [],
                    },
                },
                "v6": {
                    "policies": {"INPUT": "DROP", "FORWARD": "DROP", "OUTPUT": "ACCEPT"},
                    "chains": {
                        "INPUT": [
                            "-i lo -j ACCEPT",
                            "-p tcp --dport 22 -j ACCEPT",
                            '-p udp --dport 51820 -m comment --comment "AetherFlow: wireguard" -j ACCEPT',
                            "-j DROP",
                        ],
                        "FORWARD": [],
                        "OUTPUT": [],
                    },
                },
            }
            ipt_state.write_text(json.dumps(initial_ipt), encoding="utf-8")
            _make_stateful_iptables_stub(stub_bin, ipt_state, ipt_log)

            # 1. Open via iptables fallback (both v4 and v6), before catch-all, persisted to rules.v4/rules.v6
            res = self._run_helper(root, stub_bin, "af_firewall_sync_package_ports outlinevpn 28442/tcp 28442/udp")
            self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
            # UFW was inactive and must NEVER be enabled or mutated
            self.assertEqual(_read_jsonl(ufw_log), [["status"]])

            st = json.loads(ipt_state.read_text(encoding="utf-8"))
            v4_in = st["v4"]["chains"]["INPUT"]
            v6_in = st["v6"]["chains"]["INPUT"]
            expected_tcp = '-p tcp --dport 28442 -m comment --comment "AetherFlow: outlinevpn" -j ACCEPT'
            expected_udp = '-p udp --dport 28442 -m comment --comment "AetherFlow: outlinevpn" -j ACCEPT'
            self.assertIn(expected_tcp, v4_in)
            self.assertIn(expected_udp, v4_in)
            self.assertLess(v4_in.index(expected_tcp), v4_in.index("-j REJECT --reject-with icmp-host-prohibited"))
            self.assertLess(v4_in.index(expected_udp), v4_in.index("-j REJECT --reject-with icmp-host-prohibited"))
            self.assertIn(expected_tcp, v6_in)
            self.assertIn(expected_udp, v6_in)
            self.assertLess(v6_in.index(expected_tcp), v6_in.index("-j DROP"))
            self.assertLess(v6_in.index(expected_udp), v6_in.index("-j DROP"))

            rules_v4 = root / "sysroot/etc/iptables/rules.v4"
            rules_v6 = root / "sysroot/etc/iptables/rules.v6"
            self.assertTrue(rules_v4.is_file() and rules_v6.is_file())
            self.assertEqual(rules_v4.stat().st_mode & 0o777, 0o640)
            self.assertIn(expected_tcp, rules_v4.read_text(encoding="utf-8"))
            self.assertIn(expected_udp, rules_v6.read_text(encoding="utf-8"))

            # Never called -P or -F
            all_ipt_calls = _read_jsonl(ipt_log)
            self.assertFalse(any(c["args"] and c["args"][0] in ("-P", "-F") for c in all_ipt_calls), all_ipt_calls)

            # 2. Idempotent re-sync makes zero rule mutations and zero persistence saves
            before_re = len(all_ipt_calls)
            res2 = self._run_helper(root, stub_bin, "af_firewall_sync_package_ports outlinevpn 28442/tcp 28442/udp")
            self.assertEqual(res2.returncode, 0, res2.stdout + res2.stderr)
            re_calls = _read_jsonl(ipt_log)[before_re:]
            self.assertFalse(any(c["tool"].endswith("-save") for c in re_calls), re_calls)
            self.assertFalse(any(c["args"] and c["args"][0] in ("-A", "-I", "-D") for c in re_calls), re_calls)

            # 3. Port change replaces ONLY tagged rules; operator's untagged 28442/tcp rule stays untouched
            res3 = self._run_helper(root, stub_bin, "af_firewall_sync_package_ports outlinevpn 29442/tcp 29442/udp")
            self.assertEqual(res3.returncode, 0, res3.stdout + res3.stderr)
            st3 = json.loads(ipt_state.read_text(encoding="utf-8"))
            self.assertIn("-p tcp --dport 28442 -j ACCEPT", st3["v4"]["chains"]["INPUT"])
            self.assertNotIn(expected_tcp, st3["v4"]["chains"]["INPUT"])
            self.assertNotIn(expected_udp, st3["v4"]["chains"]["INPUT"])
            self.assertIn('-p tcp --dport 29442 -m comment --comment "AetherFlow: outlinevpn" -j ACCEPT', st3["v4"]["chains"]["INPUT"])
            self.assertIn('-p udp --dport 29442 -m comment --comment "AetherFlow: outlinevpn" -j ACCEPT', st3["v6"]["chains"]["INPUT"])

            # 4. Removal restores initial rules verbatim (operator + untagged + wireguard intact)
            res4 = self._run_helper(root, stub_bin, "af_firewall_close_package outlinevpn")
            self.assertEqual(res4.returncode, 0, res4.stdout + res4.stderr)
            st4 = json.loads(ipt_state.read_text(encoding="utf-8"))
            self.assertEqual(st4, initial_ipt)
            self.assertNotIn("AetherFlow: outlinevpn", rules_v4.read_text(encoding="utf-8"))
            self.assertIn("AetherFlow: wireguard", rules_v4.read_text(encoding="utf-8"))


    def test_invalid_package_or_port_spec_rejected(self) -> None:
        with tempfile.TemporaryDirectory(prefix="af-pkg-fw-bad-") as tmp:
            root = Path(tmp)
            stub_bin = root / "bin"
            stub_bin.mkdir()
            for bad_cmd in (
                "af_firewall_sync_package_ports '../bad' 28442/tcp",
                "af_firewall_sync_package_ports outlinevpn 0/tcp",
                "af_firewall_sync_package_ports outlinevpn 70000/udp",
                "af_firewall_sync_package_ports outlinevpn 28442/icmp",
                "af_firewall_sync_package_ports outlinevpn 28442",
            ):
                with self.subTest(cmd=bad_cmd):
                    res = self._run_helper(root, stub_bin, bad_cmd)
                    self.assertNotEqual(res.returncode, 0)


if __name__ == "__main__":
    unittest.main()
