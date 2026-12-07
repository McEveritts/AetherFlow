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
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[1]
COMMON_SH = ROOT / "packages/common.sh"
FIREWALL_LIB = ROOT / "packages/lib/firewall.sh"

sys.path.insert(0, str(Path(__file__).resolve().parent))
from installer_test_helpers import installer_common_functions, replace_paths_once  # noqa: E402
from test_marketplace_catalog_lifecycle_matrix import InstallerFixture  # noqa: E402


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
            timeout=15,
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

    def test_no_firewall_active_is_noop_and_logs(self) -> None:
        with tempfile.TemporaryDirectory(prefix="af-pkg-fw-none-") as tmp:
            root = Path(tmp)
            stub_bin = root / "bin"
            stub_bin.mkdir()

            # Case 1: Neither ufw nor iptables present in isolated fixture bin
            res = self._run_helper(root, stub_bin, "af_firewall_sync_package_ports outlinevpn 28442/tcp 28442/udp")
            self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
            self.assertIn("No active firewall detected", res.stdout + res.stderr + (root / "fw.log").read_text(encoding="utf-8"))

            # Case 2: ufw inactive + iptables default ACCEPT with no catch-all DROP/REJECT
            ufw_state = root / "ufw-state.json"
            ufw_log = root / "ufw.jsonl"
            ufw_state.write_text(json.dumps({"active": False, "rules": []}), encoding="utf-8")
            _make_stateful_ufw_stub(stub_bin, ufw_state, ufw_log)

            ipt_state = root / "ipt-state.json"
            ipt_log = root / "ipt.jsonl"
            ipt_state.write_text(
                json.dumps(
                    {
                        "v4": {"policies": {"INPUT": "ACCEPT", "FORWARD": "ACCEPT", "OUTPUT": "ACCEPT"}, "chains": {"INPUT": [], "FORWARD": [], "OUTPUT": []}},
                        "v6": {"policies": {"INPUT": "ACCEPT", "FORWARD": "ACCEPT", "OUTPUT": "ACCEPT"}, "chains": {"INPUT": [], "FORWARD": [], "OUTPUT": []}},
                    }
                ),
                encoding="utf-8",
            )
            _make_stateful_iptables_stub(stub_bin, ipt_state, ipt_log)

            res2 = self._run_helper(root, stub_bin, "af_firewall_sync_package_ports wireguard 51820/udp")
            self.assertEqual(res2.returncode, 0, res2.stdout + res2.stderr)
            self.assertEqual(_read_jsonl(ufw_log), [["status"]])
            self.assertFalse(any(c["args"] and c["args"][0] in ("-A", "-I", "-D", "-P") for c in _read_jsonl(ipt_log)))
            self.assertFalse((root / "sysroot/etc/iptables/rules.v4").exists())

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


class PackageInstallerFirewallIntegrationTests(unittest.TestCase):
    def setUp(self) -> None:
        self._before_host_snap = _host_path_snapshot()

    def tearDown(self) -> None:
        self.assertEqual(
            self._before_host_snap,
            _host_path_snapshot(),
            "Isolated package firewall integration tests must never mutate live host firewall paths",
        )

    def test_outlinevpn_installer_and_remover_firewall_lifecycle(self) -> None:
        fixture = InstallerFixture("outlinevpn")
        self.addCleanup(fixture.close)
        root = fixture.root
        ufw_state = root / "ufw-state.json"
        ufw_log = root / "ufw.jsonl"
        ufw_state.write_text(
            json.dumps(
                {
                    "active": True,
                    "ipv6": True,
                    "rules": [
                        {"to": "22/tcp", "v6": False, "action": "ALLOW IN", "from": "Anywhere", "comment": ""},
                        {"to": "22/tcp", "v6": True, "action": "ALLOW IN", "from": "Anywhere (v6)", "comment": ""},
                        {"to": "51820/udp", "v6": False, "action": "ALLOW IN", "from": "Anywhere", "comment": "AetherFlow: wireguard"},
                    ],
                }
            ),
            encoding="utf-8",
        )
        _make_stateful_ufw_stub(fixture.commands, ufw_state, ufw_log)
        missing_helper = str(root / "usr/local/bin/af-certbot-sync")

        def run(action: str = "install", **extra: str) -> subprocess.CompletedProcess[str]:
            res = fixture.run(action, AF_CERTBOT_SYNC_BIN=missing_helper, **extra)
            self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
            return res

        # 1. Default install opens 28442/tcp+udp and keeps 28441/tcp CLOSED
        run("install")
        rules = json.loads(ufw_state.read_text(encoding="utf-8"))["rules"]
        outline_specs = sorted((r["to"], r["v6"]) for r in rules if r["comment"] == "AetherFlow: outlinevpn")
        self.assertEqual(
            outline_specs,
            [("28442/tcp", False), ("28442/tcp", True), ("28442/udp", False), ("28442/udp", True)],
        )
        self.assertNotIn("AF_OUTLINEVPN_EXPOSE_API", (root / "etc/outlinevpn/outlinevpn.env").read_text(encoding="utf-8"))

        # 2. Idempotent update keeps 28442/tcp+udp open and performs no UFW writes
        before = len(_read_jsonl(ufw_log))
        run("update", AF_FIXTURE_VERSION="2.2.0")
        update_calls = _read_jsonl(ufw_log)[before:]
        self.assertFalse(any(c[0] in ("allow", "--force", "delete") for c in update_calls), update_calls)

        # 3. Reinstall with custom keys port + explicit API opt-in opens new keys port + 28441/tcp and closes old 28442
        run("reinstall", AF_FIXTURE_VERSION="2.2.0", AF_OUTLINEVPN_KEYS_PORT="29442", AF_OUTLINEVPN_EXPOSE_API="1")
        rules = json.loads(ufw_state.read_text(encoding="utf-8"))["rules"]
        outline_specs = sorted((r["to"], r["v6"]) for r in rules if r["comment"] == "AetherFlow: outlinevpn")
        self.assertEqual(
            outline_specs,
            [
                ("28441/tcp", False), ("28441/tcp", True),
                ("29442/tcp", False), ("29442/tcp", True),
                ("29442/udp", False), ("29442/udp", True),
            ],
        )
        self.assertIn("AF_OUTLINEVPN_EXPOSE_API=1", (root / "etc/outlinevpn/outlinevpn.env").read_text(encoding="utf-8"))

        # 4. Routine update preserves retained AF_OUTLINEVPN_EXPOSE_API=1 and 29442
        run("update", AF_FIXTURE_VERSION="2.3.0")
        rules = json.loads(ufw_state.read_text(encoding="utf-8"))["rules"]
        self.assertIn(("28441/tcp", False), [(r["to"], r["v6"]) for r in rules if r["comment"] == "AetherFlow: outlinevpn"])

        # 5. Reinstall with AF_OUTLINEVPN_EXPOSE_API=0 closes 28441/tcp while keeping 29442/tcp+udp
        run("reinstall", AF_FIXTURE_VERSION="2.3.0", AF_OUTLINEVPN_EXPOSE_API="0")
        rules = json.loads(ufw_state.read_text(encoding="utf-8"))["rules"]
        outline_specs = sorted((r["to"], r["v6"]) for r in rules if r["comment"] == "AetherFlow: outlinevpn")
        self.assertEqual(
            outline_specs,
            [("29442/tcp", False), ("29442/tcp", True), ("29442/udp", False), ("29442/udp", True)],
        )

        # 6. Removal deletes ONLY `AetherFlow: outlinevpn` rules; 22/tcp and wireguard remain untouched
        run("uninstall", DELETE_DATA="false")
        rules = json.loads(ufw_state.read_text(encoding="utf-8"))["rules"]
        self.assertEqual(
            [(r["to"], r["v6"], r["comment"]) for r in rules],
            [
                ("22/tcp", False, ""),
                ("22/tcp", True, ""),
                ("51820/udp", False, "AetherFlow: wireguard"),
            ],
        )

    def test_wireguard_installer_and_remover_firewall_lifecycle(self) -> None:
        with tempfile.TemporaryDirectory(prefix="af-wg-fw-", dir="/var/tmp") as tmp:
            root = Path(tmp)
            for name in ("bin", "opt/AetherFlow/packages", "etc/wireguard", "etc/sysctl.d", "var/log/aetherflow", "install", "run"):
                (root / name).mkdir(parents=True, exist_ok=True)

            def rewrite(src: str) -> str:
                prefixes = ("/opt/", "/var/", "/etc/", "/run/", "/usr/bin/", "/usr/sbin/", "/usr/share/", "/tmp/")
                out = replace_paths_once(src, [(p, str(root) + p) for p in prefixes])
                return out.replace(" /install", " " + str(root) + "/install")

            common_body = r'''
require_root() { :; }
log_info() { printf '%s\n' "$*"; }
log_error() { printf '%s\n' "$*" >&2; }
log_warn() { printf '%s\n' "$*" >&2; }
print_warn() { printf '%s\n' "$*" >&2; }
print_error() { printf '%s\n' "$*" >&2; }
report_progress() { printf '[PROGRESS:%s] %s\n' "$1" "$2"; }
write_lock() { touch "$TEST_ROOT/install/.$1.lock"; INSTALL_COMMITTED=true; }
remove_lock() { rm -f "$TEST_ROOT/install/.$1.lock"; }
lock_path() { printf '%s/install/.%s.lock\n' "$TEST_ROOT" "$1"; }
purge_systemd_unit() { :; }
''' + rewrite(
                installer_common_functions(
                    "write_app_version", "set_config_value", "safe_config_python", "validate_config_paths",
                    "af_adguard_dns_ready_for_vpn", "af_wireguard_server_ipv4", "af_sync_wireguard_client_dns",
                    "af_adguard_ensure_bind_host",
                )
            )
            (root / "opt/AetherFlow/packages/common.sh").write_text(common_body, encoding="utf-8")

            from test_network_installers import MOCK as NET_MOCK  # noqa: E402
            mock_with_restart = NET_MOCK.replace(
                "    if args[0]=='restart':raise RuntimeError('Installer must preserve live sessions with start')\n"
                "    active=root/('active-'+args[-1].removesuffix('.service'))\n"
                "    if args[0]=='start':active.touch()",
                "    active=root/('active-'+args[-1].removesuffix('.service'))\n"
                "    if args[0] in ('start','restart'):active.touch()",
            )
            for cmd in ("apt-get", "dpkg-query", "flock", "wg", "ip", "curl", "hostname", "sysctl", "systemctl"):
                _write_executable(root / "bin" / cmd, mock_with_restart)

            ufw_state = root / "ufw-state.json"
            ufw_log = root / "ufw.jsonl"
            ufw_state.write_text(
                json.dumps(
                    {
                        "active": True,
                        "ipv6": True,
                        "rules": [
                            {"to": "22/tcp", "v6": False, "action": "ALLOW IN", "from": "Anywhere", "comment": ""},
                            {"to": "22/tcp", "v6": True, "action": "ALLOW IN", "from": "Anywhere (v6)", "comment": ""},
                            {"to": "28442/tcp", "v6": False, "action": "ALLOW IN", "from": "Anywhere", "comment": "AetherFlow: outlinevpn"},
                        ],
                    }
                ),
                encoding="utf-8",
            )
            _make_stateful_ufw_stub(root / "bin", ufw_state, ufw_log)

            install_script = root / "installpackage-wireguard"
            install_script.write_text(
                rewrite((ROOT / "packages/package/install/installpackage-wireguard").read_text(encoding="utf-8")),
                encoding="utf-8",
            )
            remove_script = root / "removepackage-wireguard"
            remove_script.write_text(
                rewrite((ROOT / "packages/package/remove/removepackage-wireguard").read_text(encoding="utf-8")),
                encoding="utf-8",
            )

            base_env = {**os.environ, "PATH": f"{root / 'bin'}:{os.environ['PATH']}", "TEST_ROOT": str(root)}

            # 1. Default install opens 51820/udp (v4+v6)
            r1 = subprocess.run(["bash", str(install_script)], env=base_env, capture_output=True, text=True, timeout=20)
            self.assertEqual(r1.returncode, 0, r1.stdout + r1.stderr)
            rules = json.loads(ufw_state.read_text(encoding="utf-8"))["rules"]
            self.assertEqual(
                sorted((r["to"], r["v6"]) for r in rules if r["comment"] == "AetherFlow: wireguard"),
                [("51820/udp", False), ("51820/udp", True)],
            )

            # 2. Port override to 51900 opens 51900/udp and closes 51820/udp
            r2 = subprocess.run(
                ["bash", str(install_script)],
                env={**base_env, "AF_APP_PORT": "51900"},
                capture_output=True,
                text=True,
                timeout=20,
            )
            self.assertEqual(r2.returncode, 0, r2.stdout + r2.stderr)
            rules = json.loads(ufw_state.read_text(encoding="utf-8"))["rules"]
            self.assertEqual(
                sorted((r["to"], r["v6"]) for r in rules if r["comment"] == "AetherFlow: wireguard"),
                [("51900/udp", False), ("51900/udp", True)],
            )

            # 3. Reinstall without AF_APP_PORT preserves retained ListenPort = 51900 in wg0.conf and UFW!
            before = len(_read_jsonl(ufw_log))
            r3 = subprocess.run(["bash", str(install_script)], env=base_env, capture_output=True, text=True, timeout=20)
            self.assertEqual(r3.returncode, 0, r3.stdout + r3.stderr)
            self.assertFalse(any(c[0] in ("allow", "--force", "delete") for c in _read_jsonl(ufw_log)[before:]))

            # 4. Removal deletes ONLY `AetherFlow: wireguard` rules
            r4 = subprocess.run(["bash", str(remove_script)], env=base_env, capture_output=True, text=True, timeout=20)
            self.assertEqual(r4.returncode, 0, r4.stdout + r4.stderr)
            rules = json.loads(ufw_state.read_text(encoding="utf-8"))["rules"]
            self.assertEqual(
                [(r["to"], r["v6"], r["comment"]) for r in rules],
                [
                    ("22/tcp", False, ""),
                    ("22/tcp", True, ""),
                    ("28442/tcp", False, "AetherFlow: outlinevpn"),
                ],
            )

    def test_quassel_installer_and_remover_iptables_fallback_lifecycle(self) -> None:
        fixture = InstallerFixture("quassel")
        self.addCleanup(fixture.close)
        root = fixture.root
        ufw_state = root / "ufw-state.json"
        ufw_log = root / "ufw.jsonl"
        ufw_state.write_text(json.dumps({"active": False, "rules": []}), encoding="utf-8")
        _make_stateful_ufw_stub(fixture.commands, ufw_state, ufw_log)

        ipt_state = root / "ipt-state.json"
        ipt_log = root / "ipt.jsonl"
        initial_ipt = {
            "v4": {
                "policies": {"INPUT": "DROP", "FORWARD": "DROP", "OUTPUT": "ACCEPT"},
                "chains": {
                    "INPUT": [
                        "-i lo -j ACCEPT",
                        "-p tcp --dport 22 -j ACCEPT",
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
                        "-j DROP",
                    ],
                    "FORWARD": [],
                    "OUTPUT": [],
                },
            },
        }
        ipt_state.write_text(json.dumps(initial_ipt), encoding="utf-8")
        _make_stateful_iptables_stub(fixture.commands, ipt_state, ipt_log)

        missing_helper = str(root / "usr/local/bin/af-certbot-sync")
        extra = {"AF_CERTBOT_SYNC_BIN": missing_helper, "AF_IPTABLES_RULES_DIR": str(root / "etc/iptables")}

        # 1. Install opens 4242/tcp before catch-all on v4 + v6 and persists rules.v4/rules.v6
        res = fixture.run("install", **extra)
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        st = json.loads(ipt_state.read_text(encoding="utf-8"))
        rule_4242 = '-p tcp --dport 4242 -m comment --comment "AetherFlow: quassel" -j ACCEPT'
        self.assertIn(rule_4242, st["v4"]["chains"]["INPUT"])
        self.assertLess(st["v4"]["chains"]["INPUT"].index(rule_4242), st["v4"]["chains"]["INPUT"].index("-j REJECT --reject-with icmp-host-prohibited"))
        self.assertIn(rule_4242, st["v6"]["chains"]["INPUT"])
        self.assertLess(st["v6"]["chains"]["INPUT"].index(rule_4242), st["v6"]["chains"]["INPUT"].index("-j DROP"))
        self.assertIn(rule_4242, (root / "etc/iptables/rules.v4").read_text(encoding="utf-8"))

        # 2. Port change to 14242 replaces 4242/tcp with 14242/tcp
        res2 = fixture.run("reinstall", port=14242, **extra)
        self.assertEqual(res2.returncode, 0, res2.stdout + res2.stderr)
        st2 = json.loads(ipt_state.read_text(encoding="utf-8"))
        rule_14242 = '-p tcp --dport 14242 -m comment --comment "AetherFlow: quassel" -j ACCEPT'
        self.assertNotIn(rule_4242, st2["v4"]["chains"]["INPUT"])
        self.assertIn(rule_14242, st2["v4"]["chains"]["INPUT"])
        self.assertIn(rule_14242, st2["v6"]["chains"]["INPUT"])

        # 3. Removal deletes ONLY `AetherFlow: quassel` rules
        res3 = fixture.run("uninstall", DELETE_DATA="false", **extra)
        self.assertEqual(res3.returncode, 0, res3.stdout + res3.stderr)
        st3 = json.loads(ipt_state.read_text(encoding="utf-8"))
        self.assertEqual(st3, initial_ipt)


if __name__ == "__main__":
    unittest.main()
