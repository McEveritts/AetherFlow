#!/usr/bin/env python3
"""Isolated unit, security, bootstrap-namespace, firewall, and rollback tests for Owncast."""

from __future__ import annotations

import hashlib
import io
import json
import os
from pathlib import Path
import re
import shutil
import signal
import sqlite3
import stat
import subprocess
import sys
import time
import unittest
import zipfile

ROOT = Path(__file__).resolve().parents[1]
os.environ.setdefault("AF_TEST_SUBPROCESS_TIMEOUT", "240")
sys.path.insert(0, str(ROOT / "tests"))
from test_marketplace_catalog_lifecycle_matrix import InstallerFixture  # noqa: E402
from test_package_firewall_ports import (  # noqa: E402
    _host_path_snapshot,
    _make_stateful_iptables_stub,
    _make_stateful_ufw_stub,
    _read_jsonl,
)


def _build_owncast_zip(binary_payload: bytes = b"#!/bin/sh\necho owncast\n") -> bytes:
    buf = io.BytesIO()
    with zipfile.ZipFile(buf, "w", compression=zipfile.ZIP_DEFLATED) as zf:
        info = zipfile.ZipInfo("owncast")
        info.external_attr = (stat.S_IFREG | 0o755) << 16
        zf.writestr(info, binary_payload)
    return buf.getvalue()


def _parse_kv_file(path: Path) -> dict[str, str]:
    result: dict[str, str] = {}
    for line in path.read_text(encoding="utf-8").splitlines():
        if "=" in line and not line.lstrip().startswith("#"):
            k, v = line.split("=", 1)
            result[k] = v
    return result


def _encode_gob_string(val: str) -> bytes:
    """Encode a Go string in encoding/gob single-value wire format (matches Owncast datastore)."""
    raw = val.encode("utf-8")

    def enc_uint(n: int) -> bytes:
        if n <= 0x7F:
            return bytes([n])
        b = n.to_bytes((n.bit_length() + 7) // 8, "big")
        return bytes([256 - len(b)]) + b

    body = bytes([12, 0]) + enc_uint(len(raw)) + raw
    return enc_uint(len(body)) + body


def _write_owncast_sqlite_db(db_path: Path, rtmp_bind_address: str | None = None) -> None:
    db_path.parent.mkdir(parents=True, exist_ok=True)
    if db_path.exists():
        db_path.unlink()
    conn = sqlite3.connect(str(db_path))
    try:
        conn.execute("CREATE TABLE datastore (key TEXT PRIMARY KEY, value BLOB)")
        if rtmp_bind_address is not None:
            conn.execute(
                "INSERT INTO datastore (key, value) VALUES (?, ?)",
                ("rtmp_bind_address", _encode_gob_string(rtmp_bind_address)),
            )
        conn.commit()
    finally:
        conn.close()


def _read_real_proc_starttime(pid: int) -> str:
    text = Path(f"/proc/{pid}/stat").read_text(encoding="utf-8")
    return text[text.rfind(")") + 2:].split()[19]


class OwncastFixture(InstallerFixture):
    """InstallerFixture extended with holder-based bootstrap netns, /proc, ss, Admin API, and firewall stubs."""

    HOST_NETNS = "net:[4026531992]"
    ISOLATED_NETNS = "net:[4026539999]"
    PROBE_NETNS = "net:[4026539001]"

    def __init__(self, *, use_iptables: bool = False) -> None:
        super().__init__("owncast")
        self.events_log = self.root / "events.jsonl"
        self.api_state_file = self.root / "owncast-api-state.json"
        self.ufw_state_file = self.root / "ufw-state.json"
        self.ufw_log_file = self.root / "ufw.jsonl"
        self.ipt_state_file = self.root / "ipt-state.json"
        self.ipt_log_file = self.root / "ipt.jsonl"
        self.users_file = self.root / "fixture-users.json"
        self.py_argv_log = self.root / "python3-argv.log"
        self.bootstrap_state_file = self.root / "bootstrap-state.json"
        self.holder_state_file = self.root / "holder-state.json"
        self.holder_dir = self.root / "run/af-owncast-bootstrap"
        self.guard_sentinel = self.root / "var/lib/aetherflow-guards/owncast.start-refused"
        self.run_netns_dir = self.root / "run/netns"
        self.assets_dir = self.root / "owncast-release-assets"
        self.assets_dir.mkdir(exist_ok=True)
        self.proc_root = self.root / "proc"
        self.cgroup_root = self.root / "sys/fs/cgroup"
        self.use_iptables = use_iptables

        self.holder_state_file.write_text("{}", encoding="utf-8")
        self._init_fake_proc()
        self._reset_api_state()
        self._init_firewall_stubs(use_iptables=use_iptables)
        self._install_owncast_stubs()
        # Allow tests to pass MASTER_PASS="" explicitly to exercise CSPRNG admin-password fallback
        for rel in ("packages/common.sh", "opt/AetherFlow/packages/common.sh"):
            p = self.root / rel
            if p.is_file():
                p.write_text(
                    p.read_text(encoding="utf-8").replace(
                        "MASTER_PASS=bootstrap-password",
                        'MASTER_PASS="${MASTER_PASS-bootstrap-password}"',
                    ),
                    encoding="utf-8",
                )

    def close(self) -> None:
        # Ensure no mock holder process outlives a failed test.
        if self.holder_state_file.exists():
            try:
                holders = json.loads(self.holder_state_file.read_text(encoding="utf-8"))
                for pid_str in list(holders.keys()):
                    if pid_str.isdigit():
                        try:
                            os.kill(int(pid_str), signal.SIGKILL)
                        except OSError:
                            pass
            except Exception:
                pass
        super().close()

    def _init_fake_proc(self) -> None:
        ns1 = self.proc_root / "1/ns"
        ns1.mkdir(parents=True, exist_ok=True)
        (ns1 / self.HOST_NETNS).write_text("host-netns\n", encoding="utf-8")
        link1 = ns1 / "net"
        if link1.is_symlink() or link1.exists():
            link1.unlink()
        link1.symlink_to(self.HOST_NETNS)
        (self.proc_root / "net").mkdir(parents=True, exist_ok=True)
        self.cgroup_root.mkdir(parents=True, exist_ok=True)

    def _reset_api_state(self) -> None:
        self.api_state_file.write_text(
            json.dumps(
                {
                    "admin_password": "abc123",
                    "stream_keys": [{"key": "abc123", "comment": "Default stream key"}],
                    "rtmp_bind_address": "0.0.0.0",
                }
            ),
            encoding="utf-8",
        )

    def set_api_state(
        self,
        *,
        admin_password: str,
        stream_keys: list[dict[str, str]],
        rtmp_bind_address: str = "0.0.0.0",
    ) -> None:
        self.api_state_file.write_text(
            json.dumps(
                {
                    "admin_password": admin_password,
                    "stream_keys": stream_keys,
                    "rtmp_bind_address": rtmp_bind_address,
                }
            ),
            encoding="utf-8",
        )

    def set_release(
        self,
        version: str,
        *,
        binary_content: bytes | None = None,
        digest_override: str | None = None,
        omit_digest: bool = False,
        empty_assets: bool = False,
        bad_download_prefix: bool = False,
        tag_override: str | None = None,
    ) -> dict[str, str]:
        """Stage zip artifacts for all 4 Owncast Linux architectures and record release metadata."""
        payload = binary_content if binary_content is not None else f"#!/bin/sh\necho owncast-{version}\n".encode()
        zip_bytes = _build_owncast_zip(payload)
        actual_sha = hashlib.sha256(zip_bytes).hexdigest()
        published_digest = None if omit_digest else f"sha256:{digest_override or actual_sha}"
        tag = tag_override if tag_override is not None else f"v{version}"

        assets = []
        if not empty_assets:
            for oc_arch in ("linux-64bit", "linux-arm64", "linux-arm7", "linux-32bit"):
                name = f"owncast-{version}-{oc_arch}.zip"
                (self.assets_dir / name).write_bytes(zip_bytes)
                url_tag = "v9.9.9-wrong" if bad_download_prefix else tag
                asset: dict[str, object] = {
                    "name": name,
                    "browser_download_url": f"https://github.com/owncast/owncast/releases/download/{url_tag}/{name}",
                }
                if published_digest is not None:
                    asset["digest"] = published_digest
                assets.append(asset)

        meta = {
            "tag_name": tag,
            "assets": assets,
        }
        (self.assets_dir / "release.json").write_text(json.dumps(meta), encoding="utf-8")
        return {"version": version, "sha256": actual_sha}

    def _init_firewall_stubs(self, *, use_iptables: bool) -> None:
        if use_iptables:
            self.ufw_state_file.write_text(json.dumps({"active": False, "rules": []}), encoding="utf-8")
            _make_stateful_ufw_stub(self.commands, self.ufw_state_file, self.ufw_log_file)
            self.ipt_state_file.write_text(
                json.dumps(
                    {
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
                ),
                encoding="utf-8",
            )
            _make_stateful_iptables_stub(self.commands, self.ipt_state_file, self.ipt_log_file)
            for name in ("iptables", "ip6tables", "iptables-save", "ip6tables-save"):
                for d in (self.root / "usr/bin", self.root / "usr/sbin"):
                    shutil.copyfile(self.commands / name, d / name)
                    (d / name).chmod(0o755)
        else:
            self.ufw_state_file.write_text(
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
            _make_stateful_ufw_stub(self.commands, self.ufw_state_file, self.ufw_log_file)
            real_ufw = self.root / "real-ufw"
            shutil.copyfile(self.commands / "ufw", real_ufw)
            real_ufw.chmod(0o755)
            wrapper = (
                f"#!{sys.executable}\n"
                "import json, subprocess, sys\n"
                f"EVENTS = {str(self.events_log)!r}\n"
                f"REAL_UFW = {str(real_ufw)!r}\n"
                "args = sys.argv[1:]\n"
                "if args and args[0] in ('allow', '--force', 'delete'):\n"
                "    with open(EVENTS, 'a', encoding='utf-8') as ef:\n"
                "        ef.write(json.dumps({'event': 'ufw', 'args': args}) + '\\n')\n"
                "raise SystemExit(subprocess.run([REAL_UFW, *args]).returncode)\n"
            )
            (self.commands / "ufw").write_text(wrapper, encoding="utf-8")
            (self.commands / "ufw").chmod(0o755)

        for d in (self.root / "usr/bin", self.root / "usr/sbin"):
            shutil.copyfile(self.commands / "ufw", d / "ufw")
            (d / "ufw").chmod(0o755)

    def _install_owncast_stubs(self) -> None:
        # Fast POSIX shims for no-op host commands (flock, sleep) and direct python3
        # dispatch (recording raw argv to python3-argv.log for secret-leak assertions).
        for noop_cmd in ("flock", "sleep"):
            for directory in (self.commands, self.root / "usr/bin", self.root / "usr/sbin"):
                p = directory / noop_cmd
                p.write_text("#!/bin/sh\nexit 0\n", encoding="utf-8")
                p.chmod(0o755)
        py_shim = (
            "#!/bin/sh\n"
            f'printf "%s\\n" "$*" >> "{self.py_argv_log}"\n'
            f'exec "{sys.executable}" "$@"\n'
        )
        for directory in (self.commands, self.root / "usr/bin", self.root / "usr/sbin"):
            p = directory / "python3"
            p.write_text(py_shim, encoding="utf-8")
            p.chmod(0o755)

        real_bins = self.root / "real-bins"
        real_bins.mkdir(exist_ok=True)
        real_dpkg = real_bins / "dpkg"
        shutil.copyfile(self.commands / "dpkg", real_dpkg)
        real_dpkg.chmod(0o755)
        dpkg_stub = (
            f"#!{sys.executable}\n"
            "import os, subprocess, sys\n"
            "args = sys.argv[1:]\n"
            "if '--print-architecture' in args:\n"
            "    print(os.environ.get('AF_TEST_ARCH', 'amd64'))\n"
            "    raise SystemExit(0)\n"
            f"raise SystemExit(subprocess.run([{str(real_dpkg)!r}, *args]).returncode)\n"
        )
        for directory in (self.commands, self.root / "usr/bin", self.root / "usr/sbin"):
            p = directory / "dpkg"
            p.write_text(dpkg_stub, encoding="utf-8")
            p.chmod(0o755)

        # Stateful id/getent/useradd/userdel/groupdel shims (including realistic --user-group conflict)
        self.users_file.write_text(json.dumps({"users": [], "groups": []}), encoding="utf-8")
        acct_stub = (
            f"#!{sys.executable}\n"
            "import json, pathlib, sys\n"
            f"ROOT = pathlib.Path({str(self.root)!r})\n"
            f"USERS_FILE = pathlib.Path({str(self.users_file)!r})\n"
            "cmd = pathlib.Path(sys.argv[0]).name\n"
            "args = sys.argv[1:]\n"
            "with (ROOT / 'commands.jsonl').open('a', encoding='utf-8') as cf:\n"
            "    cf.write(json.dumps([cmd, *args]) + '\\n')\n"
            "data = json.loads(USERS_FILE.read_text(encoding='utf-8'))\n"
            "if cmd == 'useradd':\n"
            "    user = args[-1]\n"
            "    if '--user-group' in args and user in data['groups']:\n"
            "        sys.stderr.write(f'useradd: group {user} exists - if you want to add this user to that group, use -g.\\n')\n"
            "        raise SystemExit(9)\n"
            "    if user not in data['users']:\n"
            "        data['users'].append(user)\n"
            "    if '--user-group' in args and user not in data['groups']:\n"
            "        data['groups'].append(user)\n"
            "    USERS_FILE.write_text(json.dumps(data), encoding='utf-8')\n"
            "    raise SystemExit(0)\n"
            "if cmd == 'userdel':\n"
            "    user = args[-1]\n"
            "    data['users'] = [u for u in data['users'] if u != user]\n"
            "    USERS_FILE.write_text(json.dumps(data), encoding='utf-8')\n"
            "    raise SystemExit(0)\n"
            "if cmd == 'groupdel':\n"
            "    grp = args[-1]\n"
            "    data['groups'] = [g for g in data['groups'] if g != grp]\n"
            "    USERS_FILE.write_text(json.dumps(data), encoding='utf-8')\n"
            "    raise SystemExit(0)\n"
            "if cmd == 'getent' and len(args) >= 2:\n"
            "    db, name = args[0], args[1]\n"
            "    if db == 'passwd' and name in data['users']:\n"
            "        print(f'{name}:x:999:999::/var/lib/{name}:/usr/sbin/nologin')\n"
            "        raise SystemExit(0)\n"
            "    if db == 'group' and name in data['groups']:\n"
            "        print(f'{name}:x:999:')\n"
            "        raise SystemExit(0)\n"
            "    raise SystemExit(2)\n"
            "if cmd == 'id' and ('-u' in args or '-g' in args):\n"
            "    user = args[-1]\n"
            "    if user == 'root':\n"
            "        print('0')\n"
            "        raise SystemExit(0)\n"
            "    if user in data['users']:\n"
            "        print('999')\n"
            "        raise SystemExit(0)\n"
            "    raise SystemExit(1)\n"
            "raise SystemExit(0)\n"
        )
        for cmd_name in ("id", "useradd", "userdel", "groupdel", "getent"):
            for directory in (self.commands, self.root / "usr/bin", self.root / "usr/sbin"):
                p = directory / cmd_name
                p.write_text(acct_stub, encoding="utf-8")
                p.chmod(0o755)

        # Stateful systemctl stub supporting unique af-owncast-bootstrap-<pid>.service units,
        # list-units, kill -s SIGKILL escalation, ControlGroup/MainPID show, and /proc for af-owncast.
        real_systemctl = real_bins / "systemctl"
        shutil.copyfile(self.commands / "systemctl", real_systemctl)
        real_systemctl.chmod(0o755)
        systemctl_stub = f"""#!{sys.executable}
import json, os, pathlib, subprocess, sys

ROOT = pathlib.Path({str(self.root)!r})
EVENTS = pathlib.Path({str(self.events_log)!r})
REAL_SYSTEMCTL = {str(real_systemctl)!r}
BS_STATE = pathlib.Path({str(self.bootstrap_state_file)!r})
PROC_ROOT = pathlib.Path({str(self.proc_root)!r})
CGROUP_ROOT = pathlib.Path({str(self.cgroup_root)!r})

args = sys.argv[1:]
failure = os.environ.get('AF_FIXTURE_FAILURE', '')
op = next((a for a in args if not a.startswith('-')), '')
op_idx = args.index(op) if op in args else len(args)

def _extract_units(raw_args):
    out = []
    skip_next = False
    for a in raw_args:
        if skip_next:
            skip_next = False
            continue
        if a in ('-p', '-P', '--property', '-s', '--signal'):
            skip_next = True
            continue
        if a == '--' or a.startswith('-'):
            continue
        out.append(a if a.endswith(('.service', '.timer', '.socket')) else f'{{a}}.service')
    return out

norm_units = _extract_units(args[op_idx + 1:])

if op == 'is-failed' and norm_units:
    with (ROOT / 'commands.jsonl').open('a', encoding='utf-8') as cf:
        cf.write(json.dumps(['systemctl', *args]) + '\\n')
    unit = norm_units[0]
    raise SystemExit(0 if (ROOT / ('failed-' + unit)).exists() else 1)

if op == 'reset-failed' and norm_units:
    with (ROOT / 'commands.jsonl').open('a', encoding='utf-8') as cf:
        cf.write(json.dumps(['systemctl', *args]) + '\\n')
    for u in norm_units:
        (ROOT / ('failed-' + u)).unlink(missing_ok=True)
    raise SystemExit(0)

if op == 'list-units':
    with (ROOT / 'commands.jsonl').open('a', encoding='utf-8') as cf:
        cf.write(json.dumps(['systemctl', *args]) + '\\n')
    seen_u = set()
    for active_file in sorted(ROOT.glob('active-af-owncast-bootstrap*.service')):
        unit_name = active_file.name.removeprefix('active-')
        seen_u.add(unit_name)
        print(f'{{unit_name}} loaded active running Owncast Bootstrap')
    for failed_file in sorted(ROOT.glob('failed-af-owncast-bootstrap*.service')):
        unit_name = failed_file.name.removeprefix('failed-')
        if unit_name not in seen_u:
            print(f'{{unit_name}} loaded failed failed Owncast Bootstrap')
    raise SystemExit(0)

if op == 'show' and norm_units:
    with (ROOT / 'commands.jsonl').open('a', encoding='utf-8') as cf:
        cf.write(json.dumps(['systemctl', *args]) + '\\n')
    unit = norm_units[0]
    active = (ROOT / ('active-' + unit)).exists()
    if unit.startswith('af-owncast-bootstrap'):
        bs = json.loads(BS_STATE.read_text(encoding='utf-8')) if BS_STATE.exists() else {{}}
        pid = str(bs.get('pid', '0')) if (active and bs.get('unit') == unit) else '0'
        is_failed = (ROOT / ('failed-' + unit)).exists()
        state_val = 'failed' if is_failed else ('active' if active else 'inactive')
        print(f'ActiveState={{state_val}}')
        print(f'MainPID={{pid}}')
        print(f'ControlGroup=/system.slice/{{unit}}')
        print('Result=' + ('exit-code' if is_failed else 'success'))
        print('ExecMainStatus=' + ('1' if is_failed else '0'))
        raise SystemExit(0)
    if unit == 'af-owncast.service':
        pid = '51515' if active else '0'
        print(f'MainPID={{pid}}')
        print('ControlGroup=/system.slice/af-owncast.service')
        raise SystemExit(0)

if op == 'stop' and any(u.startswith('af-owncast-bootstrap') for u in norm_units):
    with (ROOT / 'commands.jsonl').open('a', encoding='utf-8') as cf:
        cf.write(json.dumps(['systemctl', *args]) + '\\n')
    for u in norm_units:
        if not u.startswith('af-owncast-bootstrap'):
            continue
        if failure in ('bootstrap-stop-needs-kill', 'bootstrap-unkillable'):
            # Simulate unresponsive bootstrap ignoring SIGTERM
            continue
        was_active = (ROOT / ('active-' + u)).exists()
        (ROOT / ('active-' + u)).unlink(missing_ok=True)
        if was_active:
            with EVENTS.open('a', encoding='utf-8') as ef:
                ef.write(json.dumps({{'event': 'bootstrap_stop', 'unit': u}}) + '\\n')
    raise SystemExit(0)

if op == 'kill' and any(u.startswith('af-owncast-bootstrap') for u in norm_units):
    with (ROOT / 'commands.jsonl').open('a', encoding='utf-8') as cf:
        cf.write(json.dumps(['systemctl', *args]) + '\\n')
    for u in norm_units:
        if not u.startswith('af-owncast-bootstrap'):
            continue
        if failure == 'bootstrap-unkillable':
            continue
        was_active = (ROOT / ('active-' + u)).exists()
        (ROOT / ('active-' + u)).unlink(missing_ok=True)
        if was_active:
            with EVENTS.open('a', encoding='utf-8') as ef:
                ef.write(json.dumps({{'event': 'bootstrap_kill', 'unit': u}}) + '\\n')
    raise SystemExit(0)

if op in ('start', 'restart') and 'af-owncast.service' in norm_units:
    # Enforce systemd [Unit] ConditionFileNotEmpty= and ConditionPathExists=! directives (R3-3).
    unit_file = ROOT / 'etc/systemd/system/af-owncast.service'
    if unit_file.is_file():
        for raw_line in unit_file.read_text(encoding='utf-8').splitlines():
            s = raw_line.strip()
            if s.startswith('ConditionFileNotEmpty='):
                cpath = pathlib.Path(s.split('=', 1)[1].strip())
                if not (cpath.is_file() and cpath.stat().st_size > 0):
                    (ROOT / 'active-af-owncast.service').unlink(missing_ok=True)
                    with EVENTS.open('a', encoding='utf-8') as ef:
                        ef.write(json.dumps({{'event': 'real_unit_condition_failed', 'condition': 'ConditionFileNotEmpty', 'path': str(cpath)}}) + '\\n')
                    raise SystemExit(0)
            elif s.startswith('ConditionPathExists=!'):
                cpath = pathlib.Path(s.split('=!', 1)[1].strip())
                if cpath.exists() or cpath.is_symlink():
                    (ROOT / 'active-af-owncast.service').unlink(missing_ok=True)
                    with EVENTS.open('a', encoding='utf-8') as ef:
                        ef.write(json.dumps({{'event': 'real_unit_condition_failed', 'condition': 'ConditionPathExists', 'path': str(cpath)}}) + '\\n')
                    raise SystemExit(0)
    with EVENTS.open('a', encoding='utf-8') as ef:
        ef.write(json.dumps({{'event': 'real_unit_start', 'op': op}}) + '\\n')
    # Populate /proc/51515 + cgroup + /proc/net/tcp for af-owncast.service listener ownership checks
    port = int(os.environ.get('AF_APP_PORT', '8505'))
    pdir = PROC_ROOT / '51515'
    (pdir / 'fd').mkdir(parents=True, exist_ok=True)
    (pdir / 'cgroup').write_text('0::/system.slice/af-owncast.service\\n', encoding='utf-8')
    (pdir / 'stat').write_text('51515 (owncast) S 1 51515 51515 0 -1 0 0 0 0 0 0 0 0 20 0 1 0 1 0 0\\n', encoding='utf-8')
    fd_link = pdir / 'fd/7'
    if fd_link.is_symlink() or fd_link.exists():
        fd_link.unlink()
    fd_link.symlink_to('socket:[88888]')
    cg_dir = CGROUP_ROOT / 'system.slice/af-owncast.service'
    cg_dir.mkdir(parents=True, exist_ok=True)
    (cg_dir / 'cgroup.procs').write_text('51515\\n', encoding='utf-8')
    tcp_hdr = '  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\\n'
    inode = '99999' if failure == 'port-squatter' else '88888'
    if failure != 'real-no-listener':
        tcp_line = f'   0: 0100007F:{{port:04X}} 00000000:0000 0A 00000000:00000000 00:00000000 00000000   999        0 {{inode}} 1 0 100 0 0 10 0\\n'
        (PROC_ROOT / 'net/tcp').write_text(tcp_hdr + tcp_line, encoding='utf-8')
    else:
        (PROC_ROOT / 'net/tcp').write_text(tcp_hdr, encoding='utf-8')

if op == 'disable' and '--now' in args and 'af-owncast.service' in norm_units:
    with EVENTS.open('a', encoding='utf-8') as ef:
        ef.write(json.dumps({{'event': 'real_unit_disable_now'}}) + '\\n')

raise SystemExit(subprocess.run([REAL_SYSTEMCTL, *args]).returncode)
"""
        for directory in (self.commands, self.root / "usr/bin", self.root / "usr/sbin"):
            p = directory / "systemctl"
            p.write_text(systemctl_stub, encoding="utf-8")
            p.chmod(0o755)

        # Stub `ip` modeling a private mount namespace (N4-1): any `ip netns add` writes an
        # empty file in /run/netns that PID1/systemd-run CANNOT see as an nsfs bind mount!
        ip_stub = f"""#!{sys.executable}
import json, os, pathlib, sys

ROOT = pathlib.Path({str(self.root)!r})
RUN_NETNS = pathlib.Path({str(self.run_netns_dir)!r})
COMMANDS = ROOT / 'commands.jsonl'

args = sys.argv[1:]
with COMMANDS.open('a', encoding='utf-8') as cf:
    cf.write(json.dumps(['ip', *args]) + '\\n')

if args and args[0] == 'netns' and len(args) >= 3 and args[1] == 'add':
    # In a private mount namespace, /run/netns/<name> appears as an empty 0-byte tmpfs file to PID1!
    RUN_NETNS.mkdir(parents=True, exist_ok=True)
    (RUN_NETNS / args[2]).write_bytes(b'')
    sys.exit(0)

print('default via 192.0.2.1 dev eth0')
sys.exit(0)
"""
        for directory in (self.commands, self.root / "usr/bin", self.root / "usr/sbin"):
            p = directory / "ip"
            p.write_text(ip_stub, encoding="utf-8")
            p.chmod(0o755)

        # Stateful `unshare` holder stub (N4-1, N4-5, N4-6):
        # Verifies `--net`, direct /proc/sys/net/ipv4/ip_nonlocal_bind write (no sysctl/procps),
        # loopback setup, and bounded `exec sleep <N>` (never infinity), populates fake /proc/<pid>
        # with real process starttime, signals readiness over stdout pipe, and stays alive until killed.
        unshare_stub = f"""#!{sys.executable}
import json, os, pathlib, re, shutil, signal, sys, time

ROOT = pathlib.Path({str(self.root)!r})
EVENTS = pathlib.Path({str(self.events_log)!r})
HOLDER_STATE = pathlib.Path({str(self.holder_state_file)!r})
PROC_ROOT = pathlib.Path({str(self.proc_root)!r})
COMMANDS = ROOT / 'commands.jsonl'
HOST_NS = {self.HOST_NETNS!r}
ISOLATED_NS = {self.ISOLATED_NETNS!r}

args = sys.argv[1:]
with COMMANDS.open('a', encoding='utf-8') as cf:
    cf.write(json.dumps(['unshare', *args]) + '\\n')

failure = os.environ.get('AF_FIXTURE_FAILURE', '')
if failure == 'holder-unshare-fail':
    sys.stderr.write('unshare: unshare failed: Operation not permitted\\n')
    sys.exit(1)

if '--net' not in args and '-n' not in args:
    sys.stderr.write('unshare stub requires --net\\n')
    sys.exit(1)

payload = ' '.join(args)
lo_up = 'ip link set lo up' in payload
ipv4_nonlocal = '/proc/sys/net/ipv4/ip_nonlocal_bind' in payload and failure != 'holder-nonlocal-ignored'
ipv6_nonlocal = '/proc/sys/net/ipv6/ip_nonlocal_bind' in payload and failure != 'holder-nonlocal-ignored'
bounded_sleep = bool(re.search(r'exec\\s+sleep\\s+[1-9][0-9]*\\b', payload)) and ('sleep infinity' not in payload)

pid = os.getpid()
pid_str = str(pid)
ns_id = HOST_NS if failure == 'holder-host-netns' else ISOLATED_NS

try:
    real_stat = pathlib.Path(f'/proc/{{pid}}/stat').read_text(encoding='utf-8')
except OSError:
    real_stat = f'{{pid}} (sleep) S 1 {{pid}} {{pid}} 0 -1 0 0 0 0 0 0 0 0 20 0 1 0 123456 0 0\\n'

pdir = PROC_ROOT / pid_str
ns_dir = pdir / 'ns'
ns_dir.mkdir(parents=True, exist_ok=True)
(ns_dir / ns_id).write_text('holder-netns\\n', encoding='utf-8')
net_link = ns_dir / 'net'
if net_link.is_symlink() or net_link.exists():
    net_link.unlink()
net_link.symlink_to(ns_id)
(pdir / 'stat').write_text(real_stat, encoding='utf-8')

state = json.loads(HOLDER_STATE.read_text(encoding='utf-8')) if HOLDER_STATE.exists() else {{}}
state[pid_str] = {{
    'pid': pid,
    'ns_id': ns_id,
    'lo_up': lo_up,
    'bounded_sleep': bounded_sleep,
    'sysctls': {{
        'net.ipv4.ip_nonlocal_bind': '1' if ipv4_nonlocal else '0',
        'net.ipv6.ip_nonlocal_bind': '1' if ipv6_nonlocal else '0',
    }},
}}
HOLDER_STATE.write_text(json.dumps(state), encoding='utf-8')

with EVENTS.open('a', encoding='utf-8') as ef:
    ef.write(json.dumps({{
        'event': 'holder_start',
        'pid': pid,
        'ns_id': ns_id,
        'lo_up': lo_up,
        'ipv4_nonlocal': ipv4_nonlocal,
        'bounded_sleep': bounded_sleep,
    }}) + '\\n')

def _on_term(signum, _frame):
    shutil.rmtree(pdir, ignore_errors=True)
    with EVENTS.open('a', encoding='utf-8') as ef:
        ef.write(json.dumps({{'event': 'holder_stop', 'pid': pid, 'signal': signum}}) + '\\n')
    sys.exit(0)

signal.signal(signal.SIGTERM, _on_term)

sys.stdout.write('ready\\n')
sys.stdout.flush()
devnull_fd = os.open(os.devnull, os.O_WRONLY)
os.dup2(devnull_fd, 1)
os.close(devnull_fd)

end_at = time.monotonic() + 60.0
while time.monotonic() < end_at:
    time.sleep(0.05)
shutil.rmtree(pdir, ignore_errors=True)
sys.exit(0)
"""
        for directory in (self.commands, self.root / "usr/bin", self.root / "usr/sbin"):
            p = directory / "unshare"
            p.write_text(unshare_stub, encoding="utf-8")
            p.chmod(0o755)

        # Stateful systemd-run stub modeling PID1's mount namespace (N4-1):
        # - REJECTS /run/netns/* (invisible empty tmpfs file from PID1's view -> EXIT_NETWORK / 225!)
        # - ACCEPTS NetworkNamespacePath=<proc_root>/<holder-pid>/ns/net for live holders
        # - Enforces --collect, RuntimeMaxSec=, and Owncast's real fatal EADDRNOTAVAIL RTMP bind
        #   behavior unless ip_nonlocal_bind=1 was set inside the holder's netns (R3-1).
        systemd_run_stub = f"""#!{sys.executable}
import ipaddress, json, os, pathlib, re, sqlite3, sys

ROOT = pathlib.Path({str(self.root)!r})
EVENTS = pathlib.Path({str(self.events_log)!r})
API_STATE = pathlib.Path({str(self.api_state_file)!r})
BS_STATE = pathlib.Path({str(self.bootstrap_state_file)!r})
HOLDER_STATE = pathlib.Path({str(self.holder_state_file)!r})
PROC_ROOT = pathlib.Path({str(self.proc_root)!r})
COMMANDS = ROOT / 'commands.jsonl'
HOST_NS = {self.HOST_NETNS!r}
ISOLATED_NS = {self.ISOLATED_NETNS!r}

args = sys.argv[1:]
with COMMANDS.open('a', encoding='utf-8') as cf:
    cf.write(json.dumps(['systemd-run', *args]) + '\\n')

failure = os.environ.get('AF_FIXTURE_FAILURE', '')
if failure == 'bootstrap-start':
    sys.exit(1)

unit = ''
props = []
has_collect = '--collect' in args
inner_cmd = args[args.index('--') + 1:] if '--' in args else []
for idx, a in enumerate(args):
    if a == '--':
        break
    if a.startswith('--unit='):
        unit = a.split('=', 1)[1]
    elif a == '--unit' and idx + 1 < len(args):
        unit = args[idx + 1]
    elif a.startswith('--property='):
        props.append(a.split('=', 1)[1])
    elif a == '--property' and idx + 1 < len(args):
        props.append(args[idx + 1])

if not unit.endswith('.service'):
    unit = unit + '.service'

# Resolve NetworkNamespacePath= from PID1's mount namespace (N4-1):
# /run/netns/* bind mounts created in the runner's private mount ns appear as empty tmpfs files to PID1!
netns_prop = next((p.split('=', 1)[1] for p in props if p.startswith('NetworkNamespacePath=')), '')
if not netns_prop:
    sys.stderr.write('systemd-run stub requires --property=NetworkNamespacePath=<path>\\n')
    sys.exit(1)
if '/run/netns/' in netns_prop:
    (ROOT / ('active-' + unit)).unlink(missing_ok=True)
    (ROOT / ('failed-' + unit)).touch()
    with EVENTS.open('a', encoding='utf-8') as ef:
        ef.write(json.dumps({{
            'event': 'bootstrap_pid1_netns_einval',
            'unit': unit,
            'path': netns_prop,
        }}) + '\\n')
    sys.stderr.write(f'PID1 cannot open private-mount-ns bind mount {{netns_prop}} (EXIT_NETWORK 225)\\n')
    sys.exit(0)

m_holder = re.match(r'^' + re.escape(str(PROC_ROOT)) + r'/([1-9][0-9]*)/ns/net$', netns_prop)
if not m_holder:
    sys.stderr.write(f'Unexpected NetworkNamespacePath={{netns_prop}} (expected <proc>/<holder-pid>/ns/net)\\n')
    sys.exit(1)

holder_pid_str = m_holder.group(1)
netns_path = pathlib.Path(netns_prop)
if not netns_path.exists():
    sys.stderr.write(f'Failed to open NetworkNamespacePath={{netns_prop}}\\n')
    sys.exit(1)
try:
    os.kill(int(holder_pid_str), 0)
except OSError:
    sys.stderr.write(f'Holder PID {{holder_pid_str}} is not alive\\n')
    sys.exit(1)

if failure == 'bootstrap-crash-collected':
    # Owncast dies right after exec (e.g. SIGSEGV under MemoryDenyWriteExecute) and
    # --collect unloads the unit: systemctl show then only returns defaults.
    with EVENTS.open('a', encoding='utf-8') as ef:
        ef.write(json.dumps({{'event': 'bootstrap_crash_collected', 'unit': unit}}) + '\\n')
    sys.exit(0)

holders_all = json.loads(HOLDER_STATE.read_text(encoding='utf-8')) if HOLDER_STATE.exists() else {{}}
ns_info = holders_all.get(holder_pid_str, {{'ns_id': ISOLATED_NS, 'lo_up': False, 'sysctls': {{}}}})

# Simulate real Owncast PopulateDefaults() when data/owncast.db does not exist yet
db_path = ROOT / 'var/lib/owncast/data/owncast.db'
db_existed = db_path.exists() and db_path.stat().st_size > 0
if not db_existed:
    db_path.parent.mkdir(parents=True, exist_ok=True)
    _conn = sqlite3.connect(str(db_path))
    try:
        _conn.execute('CREATE TABLE IF NOT EXISTS datastore (key TEXT PRIMARY KEY, value BLOB)')
        _conn.commit()
    finally:
        _conn.close()
    API_STATE.write_text(json.dumps({{
        'admin_password': 'abc123',
        'stream_keys': [{{'key': 'abc123', 'comment': 'Default stream key'}}],
        'rtmp_bind_address': '0.0.0.0',
    }}), encoding='utf-8')

# Model Owncast's real services/rtmp/rtmp.go log.Fatal(EADDRNOTAVAIL) on custom non-loopback
# RTMP bind addresses inside a loopback-only netns unless ip_nonlocal_bind=1 was configured (R3-1, R3-9).
cur_api = json.loads(API_STATE.read_text(encoding='utf-8')) if API_STATE.exists() else {{}}
rtmp_bind = str(cur_api.get('rtmp_bind_address') or '').strip()
if rtmp_bind and rtmp_bind not in ('0.0.0.0', '::', '*', 'localhost'):
    host = rtmp_bind[1:-1] if rtmp_bind.startswith('[') and rtmp_bind.endswith(']') else rtmp_bind
    host = host.split('%', 1)[0]
    try:
        ip_obj = ipaddress.ip_address(host)
    except ValueError:
        ip_obj = None
    if ip_obj is not None and not ip_obj.is_loopback and not ip_obj.is_unspecified:
        need_key = 'net.ipv6.ip_nonlocal_bind' if ip_obj.version == 6 else 'net.ipv4.ip_nonlocal_bind'
        if not ns_info.get('lo_up') or ns_info.get('sysctls', {{}}).get(need_key) != '1':
            (ROOT / ('active-' + unit)).unlink(missing_ok=True)
            (ROOT / ('failed-' + unit)).touch()
            with EVENTS.open('a', encoding='utf-8') as ef:
                ef.write(json.dumps({{
                    'event': 'bootstrap_bind_fatal',
                    'unit': unit,
                    'bind': rtmp_bind,
                    'missing_sysctl': need_key,
                }}) + '\\n')
            sys.exit(0)

# Populate /proc/42424 for the bootstrap process
pid = '42424'
pdir = PROC_ROOT / pid
ns_dir = pdir / 'ns'
ns_dir.mkdir(parents=True, exist_ok=True)
if failure == 'netns-no-isolate':
    ns_id = HOST_NS
elif failure == 'netns-wrong-ns':
    ns_id = 'net:[4026538888]'
else:
    ns_id = ns_info.get('ns_id', ISOLATED_NS)
(ns_dir / ns_id).write_text('netns-inode\\n', encoding='utf-8')
net_link = ns_dir / 'net'
if net_link.is_symlink() or net_link.exists():
    net_link.unlink()
net_link.symlink_to(ns_id)

exe_target = pathlib.Path('/bin/sh') if failure == 'bootstrap-wrong-exe' else pathlib.Path(inner_cmd[0] if inner_cmd else str(ROOT / 'opt/owncast/owncast'))
exe_link = pdir / 'exe'
if exe_link.is_symlink() or exe_link.exists():
    exe_link.unlink()
exe_link.symlink_to(exe_target)

comm_val = 'sh' if failure == 'bootstrap-wrong-exe' else 'owncast'
(pdir / 'comm').write_text(comm_val + '\\n', encoding='utf-8')
uid_val = '0' if failure == 'bootstrap-wrong-uid' else '999'
(pdir / 'status').write_text(f'Name:\\t{{comm_val}}\\nUid:\\t{{uid_val}}\\t{{uid_val}}\\t{{uid_val}}\\t{{uid_val}}\\nGid:\\t999\\t999\\t999\\t999\\n', encoding='utf-8')
cg_val = '/system.slice/other.service' if failure == 'bootstrap-wrong-cgroup' else f'/system.slice/{{unit}}'
(pdir / 'cgroup').write_text(f'0::{{cg_val}}\\n', encoding='utf-8')

(ROOT / ('failed-' + unit)).unlink(missing_ok=True)
(ROOT / ('active-' + unit)).touch()
BS_STATE.write_text(json.dumps({{'unit': unit, 'pid': pid, 'netns': ns_id, 'holder_pid': holder_pid_str}}), encoding='utf-8')
with EVENTS.open('a', encoding='utf-8') as ef:
    ef.write(json.dumps({{
        'event': 'bootstrap_start',
        'unit': unit,
        'props': props,
        'collect': has_collect,
        'holder_pid': holder_pid_str,
    }}) + '\\n')
sys.exit(0)
"""
        for directory in (self.commands, self.root / "usr/bin", self.root / "usr/sbin"):
            p = directory / "systemd-run"
            p.write_text(systemd_run_stub, encoding="utf-8")
            p.chmod(0o755)

        # journalctl stub: records argv and, for systemd's own (_PID=1) messages about a
        # bootstrap unit, replays the exit lines PID1 logs when Owncast crashes.
        journalctl_stub = f"""#!{sys.executable}
import json, pathlib, sys

ROOT = pathlib.Path({str(self.root)!r})
args = sys.argv[1:]
with (ROOT / 'commands.jsonl').open('a', encoding='utf-8') as cf:
    cf.write(json.dumps(['journalctl', *args]) + '\\n')
unit = next((a.split('=', 1)[1] for a in args if a.startswith('UNIT=')), '')
if '_PID=1' in args and unit.startswith('af-owncast-bootstrap'):
    print(f'{{unit}}: Main process exited, code=dumped, status=11/SEGV')
    print(f'{{unit}}: Failed with result \\'core-dump\\'.')
"""
        p = self.commands / "journalctl"
        p.write_text(journalctl_stub, encoding="utf-8")
        p.chmod(0o755)

        # Stateful nsenter stub verifying pinned --net=/proc/self/fd/<fd> points to isolated netns
        nsenter_stub = f"""#!{sys.executable}
import json, os, pathlib, subprocess, sys

ROOT = pathlib.Path({str(self.root)!r})
BS_STATE = pathlib.Path({str(self.bootstrap_state_file)!r})
COMMANDS = ROOT / 'commands.jsonl'
HOST_NS = {self.HOST_NETNS!r}
ISOLATED_NS = {self.ISOLATED_NETNS!r}

args = sys.argv[1:]
with COMMANDS.open('a', encoding='utf-8') as cf:
    cf.write(json.dumps(['nsenter', *args]) + '\\n')

net_arg = ''
cmd = []
idx = 0
while idx < len(args):
    a = args[idx]
    if a == '--':
        cmd = args[idx + 1:]
        break
    elif a.startswith('--net='):
        net_arg = a.split('=', 1)[1]
    elif a in ('-n', '--net') and idx + 1 < len(args) and not args[idx + 1].startswith('-'):
        net_arg = args[idx + 1]
        idx += 2
        continue
    idx += 1

if not net_arg or not cmd:
    sys.stderr.write('nsenter stub requires pinned --net=<path> and inner command\\n')
    sys.exit(1)

if not net_arg.startswith('/proc/self/fd/'):
    sys.stderr.write(f'nsenter must use pinned /proc/self/fd/<fd>, got {{net_arg!r}}\\n')
    sys.exit(1)

try:
    resolved = os.readlink(net_arg)
except OSError as exc:
    sys.stderr.write(f'Pinned netns fd {{net_arg}} unreadable: {{exc}}\\n')
    sys.exit(1)

netns_id = pathlib.Path(resolved).name
if netns_id != ISOLATED_NS or netns_id == HOST_NS:
    sys.stderr.write(f'Pinned netns fd {{net_arg}} resolved to {{netns_id!r}}, expected {{ISOLATED_NS!r}}\\n')
    sys.exit(1)

bs = json.loads(BS_STATE.read_text(encoding='utf-8')) if BS_STATE.exists() else {{}}
unit = bs.get('unit', '')
if not unit or not (ROOT / ('active-' + unit)).exists():
    sys.stderr.write(f'Bootstrap unit {{unit!r}} is not active during nsenter\\n')
    sys.exit(1)

env = dict(os.environ)
env['AF_IN_BOOTSTRAP_NS'] = '1'
res = subprocess.run(cmd, env=env)
sys.exit(res.returncode)
"""
        for directory in (self.commands, self.root / "usr/bin", self.root / "usr/sbin"):
            p = directory / "nsenter"
            p.write_text(nsenter_stub, encoding="utf-8")
            p.chmod(0o755)

        # Stateful ss stub for real-unit listener ownership verification (N6)
        ss_stub = f"""#!{sys.executable}
import json, os, pathlib, re, sys

ROOT = pathlib.Path({str(self.root)!r})
COMMANDS = ROOT / 'commands.jsonl'
args = sys.argv[1:]
with COMMANDS.open('a', encoding='utf-8') as cf:
    cf.write(json.dumps(['ss', *args]) + '\\n')

failure = os.environ.get('AF_FIXTURE_FAILURE', '')
port = os.environ.get('AF_APP_PORT', '8505')
for a in args:
    m = re.search(r'sport\\s*=\\s*:([0-9]+)', a)
    if m:
        port = m.group(1)

if failure == 'real-no-listener':
    sys.exit(0)
if failure == 'port-squatter':
    print(f'LISTEN 0 4096 127.0.0.1:{{port}} 0.0.0.0:* users:(("evil-squatter",pid=66666,fd=3))')
    sys.exit(0)
if (ROOT / 'active-af-owncast.service').exists():
    if failure == 'ss-no-pid':
        print(f'LISTEN 0 4096 127.0.0.1:{{port}} 0.0.0.0:*')
    else:
        print(f'LISTEN 0 4096 127.0.0.1:{{port}} 0.0.0.0:* users:(("owncast",pid=51515,fd=7))')
sys.exit(0)
"""
        for directory in (self.commands, self.root / "usr/bin", self.root / "usr/sbin"):
            p = directory / "ss"
            p.write_text(ss_stub, encoding="utf-8")
            p.chmod(0o755)

        # Stateful curl stub enforcing --disable as FIRST argument on all owncast curl calls,
        # handling GitHub API, zip downloads, Owncast Admin API, and optional signal injection.
        curl_stub = f"""#!{sys.executable}
import base64
import json
import os
import pathlib
import re
import signal
import sys
import time

ROOT = pathlib.Path({str(self.root)!r})
ASSETS_DIR = pathlib.Path({str(self.assets_dir)!r})
API_STATE = pathlib.Path({str(self.api_state_file)!r})
EVENTS = pathlib.Path({str(self.events_log)!r})
COMMANDS = ROOT / "commands.jsonl"

args = sys.argv[1:]
with COMMANDS.open("a", encoding="utf-8") as cf:
    cf.write(json.dumps(["curl", *args]) + "\\n")

failure = os.environ.get("AF_FIXTURE_FAILURE", "")
in_bootstrap_ns = os.environ.get("AF_IN_BOOTSTRAP_NS") == "1"
# Owncast < 0.3.0 has no RTMP bind-address setting: no rtmpserverbindaddress route
# (404) and no rtmpServerAddress in /api/admin/serverconfig (upstream v0.2.5 openapi.yaml).
api_version = os.environ.get("AF_FIXTURE_OWNCAST_API_VERSION", "0.3.0")
legacy_rtmp_api = api_version.startswith("0.2.")

# Parse curl options
stdin_cfg = ""
target = None
write_out = ""
fail_on_http = False
for idx, arg in enumerate(args):
    if arg in ("-K", "--config") and idx + 1 < len(args) and args[idx + 1] == "-":
        stdin_cfg = sys.stdin.read()
    elif arg in ("-K-", "--config=-"):
        stdin_cfg = sys.stdin.read()
    elif arg in ("-o", "--output") and idx + 1 < len(args):
        target = args[idx + 1]
    elif arg in ("-w", "--write-out") and idx + 1 < len(args):
        write_out = args[idx + 1]
    elif arg == "--fail" or (arg.startswith("-") and not arg.startswith("--") and "f" in arg[1:]):
        fail_on_http = True

url = next((a for a in args if a.startswith(("http://", "https://"))), "")

def log_event(payload):
    with EVENTS.open("a", encoding="utf-8") as ef:
        ef.write(json.dumps(payload) + "\\n")

def emit_http(status_code, body_text):
    if target != "/dev/null":
        if target:
            dst = pathlib.Path(target)
            dst.parent.mkdir(parents=True, exist_ok=True)
            dst.write_text(body_text, encoding="utf-8")
        else:
            sys.stdout.write(body_text)
    if write_out:
        rendered = write_out.replace("\\\\n", "\\n").replace("%{{http_code}}", str(status_code))
        sys.stdout.write(rendered)
    if fail_on_http and status_code >= 400:
        sys.exit(22)
    sys.exit(0)

def parse_curl_config(raw):
    method = "GET"
    headers = {{}}
    body = ""
    for line in raw.splitlines():
        line = line.strip()
        if not line or line.startswith("#"):
            continue
        m = re.match(r'^([a-zA-Z0-9_-]+)\\s*=\\s*"(.*)"$', line)
        if not m:
            continue
        k, v = m.group(1), m.group(2)
        v = v.replace('\\\\"', '"').replace("\\\\\\\\", "\\\\").replace("\\\\n", "\\n").replace("\\\\r", "\\r")
        if k == "request":
            method = v.upper()
        elif k == "header":
            if ":" in v:
                hk, hv = v.split(":", 1)
                headers[hk.strip().lower()] = hv.strip()
        elif k in ("data", "data-raw", "data-binary"):
            body = v
    return method, headers, body

def send_signal_to_installer(sig_name):
    sig = signal.SIGTERM if sig_name == "TERM" else signal.SIGINT
    cur = os.getppid()
    seen = set()
    while cur > 1 and cur not in seen:
        seen.add(cur)
        try:
            cmdline = pathlib.Path(f"/proc/{{cur}}/cmdline").read_bytes().decode("utf-8", errors="ignore")
            status = pathlib.Path(f"/proc/{{cur}}/status").read_text(encoding="utf-8", errors="ignore")
        except OSError:
            break
        if "installpackage-owncast" in cmdline:
            os.kill(cur, sig)
            time.sleep(0.2)
            sys.exit(143 if sig_name == "TERM" else 130)
        m = re.search(r"(?m)^PPid:\\s*(\\d+)", status)
        cur = int(m.group(1)) if m else 0

# 1. GitHub release API
if url.startswith("https://api.github.com/repos/owncast/owncast/releases/"):
    if not args or args[0] != "--disable":
        sys.stderr.write(f"Expected --disable as first curl arg on GitHub API call, got {{args[:2]!r}}\\n")
        sys.exit(2)
    if failure == "download":
        sys.exit(22)
    rel_file = ASSETS_DIR / "release.json"
    if not rel_file.exists():
        sys.exit(22)
    sys.stdout.write(rel_file.read_text(encoding="utf-8"))
    sys.exit(0)

# 2. GitHub release asset download (intentionally NO synthetic .sha256 sidecar!)
if url.startswith("https://github.com/owncast/owncast/releases/download/"):
    if failure == "download":
        sys.exit(22)
    bare = url.split("?", 1)[0]
    asset_name = bare.rsplit("/", 1)[-1]
    src = ASSETS_DIR / asset_name
    if not src.exists():
        sys.exit(22)
    if target:
        dst = pathlib.Path(target)
        dst.parent.mkdir(parents=True, exist_ok=True)
        dst.write_bytes(src.read_bytes())
    else:
        sys.stdout.buffer.write(src.read_bytes())
    sys.exit(0)

# 3. Owncast loopback HTTP / Admin API
if url.startswith("http://127.0.0.1:"):
    path = "/" + url.split("://", 1)[1].split("/", 1)[1] if "/" in url.split("://", 1)[1] else "/"
    if path == "/api/status":
        if in_bootstrap_ns:
            if not args or args[0] != "--disable":
                sys.stderr.write("Expected --disable as first arg on bootstrap readiness curl\\n")
                sys.exit(2)
            if failure == "bootstrap-readiness":
                sys.exit(22)
            log_event({{"event": "bootstrap_readiness", "url": url}})
            emit_http(200, json.dumps({{"online": False, "versionNumber": api_version}}))
        else:
            if failure == "readiness":
                sys.exit(22)
            log_event({{"event": "real_readiness", "url": url}})
            emit_http(200, json.dumps({{"online": False, "versionNumber": api_version}}))

    if path.startswith("/api/admin/"):
        if not in_bootstrap_ns:
            sys.stderr.write("Admin API must only be called inside isolated bootstrap namespace via nsenter!\\n")
            sys.exit(22)
        if not args or args[0] != "--disable":
            sys.stderr.write("Expected --disable as first arg on admin API curl\\n")
            sys.exit(2)
        sig_on_bs = os.environ.get("AF_FIXTURE_SIGNAL_ON_BOOTSTRAP", "")
        if sig_on_bs in ("TERM", "INT"):
            log_event({{"event": "signal_during_bootstrap", "signal": sig_on_bs, "path": path}})
            send_signal_to_installer(sig_on_bs)
        if failure == "api-rotate":
            sys.exit(22)
        method, headers, body = parse_curl_config(stdin_cfg)
        if headers.get("x-owncast-csrf-protection") != "1":
            emit_http(403, json.dumps({{"success": False, "message": "missing CSRF header"}}))
        if method == "POST" and headers.get("content-type") != "application/json":
            emit_http(400, json.dumps({{"success": False, "message": "missing content-type"}}))

        auth = headers.get("authorization", "")
        if not auth.startswith("Basic "):
            emit_http(401, "Unauthorized")
        decoded = base64.b64decode(auth[6:]).decode("utf-8")
        state = json.loads(API_STATE.read_text(encoding="utf-8"))
        expected = f"admin:{{state['admin_password']}}"
        if decoded != expected:
            if failure == "api-default-not-rejected" and decoded == "admin:abc123" and method == "GET":
                log_event({{"event": "probe_default_accepted_bug", "path": path}})
                emit_http(200, json.dumps({{"streamKeys": state["stream_keys"], "rtmpServerAddress": state["rtmp_bind_address"]}}))
            log_event({{"event": "admin_auth_401", "path": path, "method": method}})
            emit_http(401, "Unauthorized")

        if method == "POST":
            if failure == "api-http200-success-false":
                emit_http(200, json.dumps({{"success": False, "message": "rejected with HTTP 200"}}))
            if failure == "api-http200-empty":
                emit_http(200, "")
            if failure == "api-http200-nonjson":
                emit_http(200, "<html>unexpected proxy page</html>")
            if failure == "api-http500":
                emit_http(500, json.dumps({{"success": False, "message": "server error"}}))

        if path == "/api/admin/config/streamkeys" and method == "POST":
            payload = json.loads(body)
            val = payload.get("value")
            if not isinstance(val, list) or not val:
                emit_http(200, json.dumps({{"success": False, "message": "empty"}}))
            state["stream_keys"] = val
            API_STATE.write_text(json.dumps(state), encoding="utf-8")
            log_event({{"event": "rotate_streamkeys", "path": path, "key_count": len(val)}})
            emit_http(200, json.dumps({{"success": True, "message": "changed"}}))

        if path == "/api/admin/config/rtmpserverbindaddress" and method == "POST" and not legacy_rtmp_api:
            payload = json.loads(body)
            bind_val = payload.get("value")
            if not isinstance(bind_val, str) or not bind_val:
                emit_http(200, json.dumps({{"success": False, "message": "empty bind"}}))
            state["rtmp_bind_address"] = bind_val
            API_STATE.write_text(json.dumps(state), encoding="utf-8")
            log_event({{"event": "set_rtmp_bind", "path": path, "value": bind_val}})
            emit_http(200, json.dumps({{"success": True, "message": "rtmp address set"}}))

        if path == "/api/admin/config/adminpass" and method == "POST":
            payload = json.loads(body)
            new_pw = payload.get("value")
            if not isinstance(new_pw, str) or not new_pw:
                emit_http(200, json.dumps({{"success": False, "message": "empty"}}))
            state["admin_password"] = new_pw
            API_STATE.write_text(json.dumps(state), encoding="utf-8")
            log_event({{"event": "rotate_adminpass", "path": path}})
            emit_http(200, json.dumps({{"success": True, "message": "changed"}}))

        if path == "/api/admin/serverconfig" and method == "GET":
            log_event({{"event": "verify_serverconfig", "path": path}})
            if legacy_rtmp_api:
                emit_http(200, json.dumps({{"streamKeys": state["stream_keys"]}}))
            if failure == "api-missing-streamkeys":
                emit_http(200, json.dumps({{"rtmpServerAddress": state["rtmp_bind_address"]}}))
            if failure == "api-missing-rtmp-addr":
                emit_http(200, json.dumps({{"streamKeys": state["stream_keys"]}}))
            emit_http(
                200,
                json.dumps(
                    {{
                        "streamKeys": state["stream_keys"],
                        "rtmpServerAddress": state["rtmp_bind_address"],
                    }}
                ),
            )

        emit_http(404, json.dumps({{"success": False, "message": "not found"}}))

sys.exit(22)
"""
        for directory in (self.commands, self.root / "usr/bin", self.root / "usr/sbin"):
            p = directory / "curl"
            p.write_text(curl_stub, encoding="utf-8")
            p.chmod(0o755)

    def run_owncast(self, action: str = "install", port: int | str | None = None, **extra: str) -> subprocess.CompletedProcess[str]:
        env = {
            "AF_READINESS_ATTEMPTS": "2",
            "AF_IPTABLES_RULES_DIR": str(self.root / "etc/iptables"),
            "AF_PROC_ROOT": str(self.proc_root),
            "AF_CGROUP_ROOT": str(self.cgroup_root),
            **extra,
        }
        return self.run(action=action, port=port, **env)

    def ufw_owncast_rules(self) -> list[tuple[str, bool]]:
        state = json.loads(self.ufw_state_file.read_text(encoding="utf-8"))
        return sorted((r["to"], bool(r.get("v6"))) for r in state["rules"] if r.get("comment") == "AetherFlow: owncast")

    def api_state(self) -> dict[str, object]:
        return json.loads(self.api_state_file.read_text(encoding="utf-8"))

    def accounts_state(self) -> dict[str, list[str]]:
        return json.loads(self.users_file.read_text(encoding="utf-8"))

    def active_bootstrap_units(self) -> list[str]:
        return sorted(p.name.removeprefix("active-") for p in self.root.glob("active-af-owncast-bootstrap*.service"))

    def active_bootstrap_holders(self) -> list[str]:
        if not self.holder_dir.is_dir():
            return []
        return sorted(p.name for p in self.holder_dir.glob("holder-*.meta"))

    def active_bootstrap_netns(self) -> list[str]:
        return self.active_bootstrap_holders()

    def run_systemctl(self, *args: str, **extra: str) -> subprocess.CompletedProcess[str]:
        env = {
            **os.environ,
            "PATH": f"{self.commands}:{self.root / 'usr/bin'}:{self.root / 'usr/sbin'}:{os.environ.get('PATH', '')}",
            "AF_APP_PORT": "8505",
            **extra,
        }
        return subprocess.run(
            [str(self.commands / "systemctl"), *args],
            capture_output=True,
            text=True,
            env=env,
            check=False,
        )


class OwncastInstallerTests(unittest.TestCase):
    def setUp(self) -> None:
        self._before_host_snap = _host_path_snapshot()

    def tearDown(self) -> None:
        self.assertEqual(
            self._before_host_snap,
            _host_path_snapshot(),
            "Isolated Owncast tests must never mutate live host firewall paths",
        )

    def test_bootstrap_namespace_flow_hardening_ordering_and_secret_hygiene(self) -> None:
        with OwncastFixture() as fx:
            fx.set_release("0.3.0")
            # Also pass GITHUB_TOKEN to verify --disable is STILL the first curl argument (N8)
            res = fx.run_owncast("install", MASTER_PASS="", GITHUB_TOKEN="ghp_testtoken12345")
            self.assertEqual(res.returncode, 0, res.stdout + res.stderr)

            self.assertTrue(fx.lock.is_file())
            self.assertEqual((fx.root / "opt/owncast/.af-version").read_text(encoding="utf-8").strip(), "0.3.0")
            self.assertTrue((fx.root / "opt/owncast/owncast").is_file())
            self.assertEqual(fx.active_bootstrap_units(), [])
            self.assertEqual(fx.active_bootstrap_netns(), [])
            self.assertTrue((fx.root / "active-af-owncast.service").exists())

            # Zero chown -hRP / chown -R in installer (fd-based ownership used instead - N9)
            installer_src = (ROOT / "packages/package/install/installpackage-owncast").read_text(encoding="utf-8")
            self.assertNotIn("chown -hRP", installer_src)
            self.assertNotIn("chown -R", installer_src)

            # Permanent unit hardening matches sandbox profile (N4) + durable Condition* veto (R3-3)
            unit_text = (fx.root / "etc/systemd/system/af-owncast.service").read_text(encoding="utf-8")
            self.assertIn("-webserverip 127.0.0.1 -webserverport 8505 -rtmpport 1935", unit_text)
            self.assertIn(f"ConditionFileNotEmpty={fx.root / 'var/lib/owncast/data/owncast.db'}", unit_text)
            self.assertIn(f"ConditionPathExists=!{fx.guard_sentinel}", unit_text)
            for directive in (
                "User=owncast",
                "Group=owncast",
                "NoNewPrivileges=yes",
                "PrivateTmp=yes",
                "PrivateDevices=yes",
                "ProtectSystem=strict",
                "ProtectHome=yes",
                "ProtectClock=yes",
                "ProtectControlGroups=yes",
                "ProtectKernelLogs=yes",
                "ProtectKernelModules=yes",
                "ProtectKernelTunables=yes",
                "ProtectProc=invisible",
                "ProcSubset=all",
                "LockPersonality=yes",
                "RestrictNamespaces=yes",
                "RestrictRealtime=yes",
                "RestrictSUIDSGID=yes",
                "SystemCallArchitectures=native",
                "RestrictAddressFamilies=AF_UNIX AF_INET AF_INET6 AF_NETLINK",
                "CapabilityBoundingSet=",
                "AmbientCapabilities=",
                "UMask=0077",
            ):
                self.assertIn(directive, unit_text)
            # Owncast 0.2.5 segfaults under MemoryDenyWriteExecute (VM drill 155105-owncast-8631).
            self.assertNotIn("MemoryDenyWriteExecute", unit_text)
            self.assertNotIn("-adminpassword", unit_text)
            self.assertNotIn("-streamkey", unit_text)

            # Unused openssl dependency dropped; iproute2 included for ip netns + ss
            commands = [json.loads(line) for line in (fx.root / "commands.jsonl").read_text(encoding="utf-8").splitlines()]
            apt_installs = [cmd for cmd in commands if cmd[0] == "apt-get" and "install" in cmd]
            self.assertTrue(apt_installs)
            for cmd in apt_installs:
                self.assertNotIn("openssl", cmd)
                self.assertIn("ffmpeg", cmd)
                self.assertIn("iproute2", cmd)

            # Holder-process netns lifecycle via unshare --net (no ip netns / no procps sysctl, N4-1/N4-5/N4-6)
            ip_cmds = [cmd for cmd in commands if cmd[0] == "ip"]
            self.assertFalse(any(len(c) >= 2 and c[1] == "netns" for c in ip_cmds), ip_cmds)
            self.assertFalse(any(cmd[0] == "sysctl" for cmd in commands))
            unshare_cmds = [cmd for cmd in commands if cmd[0] == "unshare"]
            self.assertEqual(len(unshare_cmds), 1, unshare_cmds)
            self.assertIn("--net", unshare_cmds[0])
            unshare_text = " ".join(unshare_cmds[0])
            self.assertIn("ip link set lo up", unshare_text)
            self.assertIn("/proc/sys/net/ipv4/ip_nonlocal_bind", unshare_text)
            self.assertIn("exec sleep 900", unshare_text)
            self.assertNotIn("sleep infinity", unshare_text)

            # Uniquely-named hardened bootstrap unit with --collect, RuntimeMaxSec=300 & NetworkNamespacePath=/proc/<holder>/ns/net
            srun_cmds = [cmd for cmd in commands if cmd[0] == "systemd-run"]
            self.assertEqual(len(srun_cmds), 1)
            bs_cmd = srun_cmds[0]
            self.assertIn("--collect", bs_cmd)
            self.assertIn("--property=RuntimeMaxSec=300", bs_cmd)
            self.assertNotIn("--property=PrivateNetwork=yes", bs_cmd)
            unit_arg = next(a for a in bs_cmd if a.startswith("--unit="))
            self.assertRegex(unit_arg, r"^--unit=af-owncast-bootstrap-[0-9]+$")
            ns_arg = next(a for a in bs_cmd if a.startswith("--property=NetworkNamespacePath="))
            self.assertNotIn("/run/netns/", ns_arg)
            self.assertRegex(ns_arg, r"/proc/[1-9][0-9]*/ns/net$")
            for prop in (
                "--property=User=owncast",
                "--property=Group=owncast",
                "--property=NoNewPrivileges=yes",
                "--property=PrivateTmp=yes",
                "--property=PrivateDevices=yes",
                "--property=ProtectSystem=strict",
                "--property=ProtectHome=yes",
                "--property=ProtectClock=yes",
                "--property=ProtectControlGroups=yes",
                "--property=ProtectKernelLogs=yes",
                "--property=ProtectKernelModules=yes",
                "--property=ProtectKernelTunables=yes",
                "--property=ProtectProc=invisible",
                "--property=ProcSubset=all",
                "--property=LockPersonality=yes",
                "--property=RestrictNamespaces=yes",
                "--property=RestrictRealtime=yes",
                "--property=RestrictSUIDSGID=yes",
                "--property=SystemCallArchitectures=native",
                "--property=RestrictAddressFamilies=AF_UNIX AF_INET AF_INET6 AF_NETLINK",
                "--property=CapabilityBoundingSet=",
                "--property=AmbientCapabilities=",
                "--property=UMask=0077",
            ):
                self.assertIn(prop, bs_cmd, f"Missing bootstrap hardening property {prop}")
            self.assertFalse(
                [arg for arg in bs_cmd if "MemoryDenyWriteExecute" in arg],
                "Owncast segfaults under MemoryDenyWriteExecute; the bootstrap unit must not set it",
            )

            # nsenter uses pinned /proc/self/fd/<fd> (never PID --target) and curl has --disable first (N1, N8)
            nsenter_cmds = [cmd for cmd in commands if cmd[0] == "nsenter"]
            self.assertGreaterEqual(len(nsenter_cmds), 5)
            for nc in nsenter_cmds:
                self.assertNotIn("--target", nc)
                self.assertTrue(any(a.startswith("--net=/proc/self/fd/") for a in nc), nc)
                curl_idx = nc.index("curl")
                self.assertEqual(nc[curl_idx + 1], "--disable", nc)

            # GitHub API curl also has --disable as args[0] even with GITHUB_TOKEN set (N8)
            gh_curls = [c for c in commands if c[0] == "curl" and any("api.github.com" in a for a in c)]
            self.assertTrue(gh_curls)
            for gc in gh_curls:
                self.assertEqual(gc[1], "--disable", gc)
                self.assertNotIn("ghp_testtoken12345", " ".join(gc))

            # Account provenance receipt created with 0600 (N9)
            acct_receipt = fx.root / "etc/owncast/.af-account-created"
            self.assertTrue(acct_receipt.is_file())
            self.assertEqual(stat.S_IMODE(acct_receipt.stat().st_mode), 0o600)
            self.assertEqual(_parse_kv_file(acct_receipt), {"CREATED_USER": "1", "CREATED_GROUP": "1"})

            # Credentials receipt 0600, random >=32 chars, no defaults
            creds_file = fx.root / "etc/owncast/credentials"
            self.assertEqual(stat.S_IMODE(creds_file.stat().st_mode), 0o600)
            creds = _parse_kv_file(creds_file)
            admin_pw = creds["OWNCAST_ADMIN_PASSWORD"]
            stream_key = creds["OWNCAST_STREAM_KEY"]
            self.assertGreaterEqual(len(admin_pw), 32)
            self.assertGreaterEqual(len(stream_key), 32)
            self.assertNotEqual(admin_pw, "abc123")
            self.assertNotEqual(stream_key, "abc123")
            self.assertNotEqual(admin_pw, stream_key)

            # Server state rotated & RTMP bind address set to 0.0.0.0
            api_state = fx.api_state()
            self.assertEqual(api_state["admin_password"], admin_pw)
            self.assertEqual([k["key"] for k in api_state["stream_keys"]], [stream_key])
            self.assertEqual(api_state["rtmp_bind_address"], "0.0.0.0")

            # Secrets NEVER appear in argv, unit, env, logs, or stdout/stderr
            commands_text = (fx.root / "commands.jsonl").read_text(encoding="utf-8")
            py_argv_text = fx.py_argv_log.read_text(encoding="utf-8") if fx.py_argv_log.exists() else ""
            log_text = (fx.root / "var/log/aetherflow/install-owncast.log").read_text(encoding="utf-8")
            env_text = (fx.root / "etc/owncast/owncast.env").read_text(encoding="utf-8")
            for secret in (admin_pw, stream_key, "ghp_testtoken12345"):
                self.assertNotIn(secret, commands_text)
                self.assertNotIn(secret, py_argv_text)
                self.assertNotIn(secret, unit_text)
                self.assertNotIn(secret, env_text)
                self.assertNotIn(secret, log_text)
                self.assertNotIn(secret, res.stdout + res.stderr)
            self.assertNotIn("abc123", commands_text)
            self.assertNotIn("abc123", py_argv_text)

            # Strict chronological ordering
            events = _read_jsonl(fx.events_log)
            event_names = [e["event"] for e in events]
            self.assertEqual(fx.ufw_owncast_rules(), [("1935/tcp", False), ("1935/tcp", True)])
            idx_bs_start = event_names.index("bootstrap_start")
            idx_bs_ready = event_names.index("bootstrap_readiness")
            idx_rot_keys = event_names.index("rotate_streamkeys")
            idx_rtmp_bind = event_names.index("set_rtmp_bind")
            idx_rot_pass = event_names.index("rotate_adminpass")
            idx_verify = event_names.index("verify_serverconfig")
            idx_401 = event_names.index("admin_auth_401")
            idx_bs_stop = event_names.index("bootstrap_stop")
            idx_real_start = event_names.index("real_unit_start")
            idx_real_ready = event_names.index("real_readiness")
            idx_ufw = event_names.index("ufw")
            self.assertTrue(
                idx_bs_start
                < idx_bs_ready
                < idx_rot_keys
                < idx_rtmp_bind
                < idx_rot_pass
                < idx_verify
                < idx_401
                < idx_bs_stop
                < idx_real_start
                < idx_real_ready
                < idx_ufw,
                event_names,
            )
            self.assertIn("[PROGRESS:100]", res.stdout)

    def test_n1_netns_isolation_failures_and_identity_checks_fail_closed(self) -> None:
        """N1/N4-1/R3-6: Holder creation/netns failures, wrong netns, and wrong exe/UID/cgroup fail closed before ANY request and kill holder."""
        with OwncastFixture() as fx:
            fx.set_release("0.3.0")
            for mode in (
                "holder-unshare-fail",
                "holder-host-netns",
                "netns-no-isolate",
                "netns-wrong-ns",
                "bootstrap-wrong-exe",
                "bootstrap-wrong-uid",
                "bootstrap-wrong-cgroup",
            ):
                with self.subTest(isolation_failure=mode):
                    fx.events_log.write_text("", encoding="utf-8")
                    fx._reset_api_state()
                    res = fx.run_owncast("install", AF_FIXTURE_FAILURE=mode)
                    self.assertNotEqual(res.returncode, 0, f"Expected fail-closed for {mode}")
                    combined = (res.stdout + res.stderr).lower()
                    self.assertIn("cannot be safely initialized", combined)
                    self.assertFalse(fx.lock.exists())
                    self.assertEqual(fx.active_bootstrap_units(), [])
                    self.assertEqual(fx.active_bootstrap_holders(), [])
                    self.assertFalse((fx.root / "active-af-owncast.service").exists())
                    self.assertEqual(fx.ufw_owncast_rules(), [])
                    events = [e["event"] for e in _read_jsonl(fx.events_log)]
                    # ZERO HTTP requests (no readiness, no POSTs) may ever be sent when isolation fails!
                    self.assertNotIn("bootstrap_readiness", events)
                    self.assertNotIn("rotate_streamkeys", events)
                    self.assertNotIn("rotate_adminpass", events)
                    self.assertNotIn("real_unit_start", events)
                    if mode in ("holder-unshare-fail", "holder-host-netns"):
                        # Caught BEFORE launching Owncast at all!
                        self.assertNotIn("bootstrap_start", events)
                    else:
                        # Post-start check stopped the bootstrap and terminated the holder immediately!
                        self.assertIn("bootstrap_stop", events)
                        self.assertIn("holder_stop", events)

    def test_bootstrap_crash_after_collect_logs_systemd_exit_status(self) -> None:
        """VM drill 155105-owncast-8631: a bootstrap unit that crashes and is collected fails
        closed, and the log names systemd's exit status (from _PID=1 messages only)."""
        with OwncastFixture() as fx:
            fx.set_release("0.3.0")
            res = fx.run_owncast("install", AF_FIXTURE_FAILURE="bootstrap-crash-collected")
            self.assertNotEqual(res.returncode, 0)
            combined = res.stdout + res.stderr
            self.assertIn("failed to verify isolated network namespace", combined)
            self.assertIn("status=11/SEGV", combined)
            log_text = (fx.root / "var/log/aetherflow/install-owncast.log").read_text(encoding="utf-8")
            self.assertIn("bootstrap unit: af-owncast-bootstrap-", log_text)
            self.assertIn("status=11/SEGV", log_text)
            events = [e["event"] for e in _read_jsonl(fx.events_log)]
            self.assertIn("bootstrap_crash_collected", events)
            self.assertNotIn("bootstrap_readiness", events)
            self.assertNotIn("real_unit_start", events)
            self.assertFalse(fx.lock.exists())
            self.assertEqual(fx.active_bootstrap_units(), [])
            self.assertEqual(fx.active_bootstrap_holders(), [])
            journal_calls = [c for c in _read_jsonl(fx.root / "commands.jsonl") if c and c[0] == "journalctl"]
            self.assertTrue(journal_calls)
            for call in journal_calls:
                # Only PID1's messages: Owncast's own output may carry credentials.
                self.assertIn("_PID=1", call)
                self.assertTrue(any(a.startswith("UNIT=af-owncast-bootstrap-") and a.endswith(".service") for a in call), call)

    def test_n2_rollback_never_restarts_unproven_db_or_refusal_paths(self) -> None:
        """N2/R3-3: Rollback leaves af-owncast.service stopped/disabled with RTMP closed AND durable Condition* blocks subsequent starts until recovered."""
        with OwncastFixture() as fx:
            fx.set_release("0.3.0")
            r0 = fx.run_owncast("install", MASTER_PASS="")
            self.assertEqual(r0.returncode, 0, r0.stdout + r0.stderr)
            self.assertTrue((fx.root / "active-af-owncast.service").exists())
            self.assertEqual(fx.ufw_owncast_rules(), [("1935/tcp", False), ("1935/tcp", True)])
            creds_file = fx.root / "etc/owncast/credentials"
            db_file = fx.root / "var/lib/owncast/data/owncast.db"
            refused_sentinel = fx.guard_sentinel
            self.assertFalse(refused_sentinel.exists())
            orig_creds = _parse_kv_file(creds_file)

            # Scenario (a): credentials present, DB missing (stale_creds_no_db) + bootstrap failure
            # Must NOT restart af-owncast.service, must close RTMP firewall, and ConditionFileNotEmpty must block af-heal/UI start!
            db_file.unlink()
            fx.events_log.write_text("", encoding="utf-8")
            r_nodb = fx.run_owncast("reinstall", AF_FIXTURE_FAILURE="bootstrap-readiness")
            self.assertNotEqual(r_nodb.returncode, 0)
            self.assertFalse(db_file.exists())
            self.assertFalse((fx.root / "active-af-owncast.service").exists())
            self.assertFalse((fx.root / "enabled-af-owncast.service").exists())
            self.assertEqual(fx.ufw_owncast_rules(), [])
            self.assertNotIn("real_unit_start", [e["event"] for e in _read_jsonl(fx.events_log)])
            self.assertIn("stopped", (r_nodb.stdout + r_nodb.stderr).lower())

            # R3-3: Simulate af-heal / operator clicking Start after N2(a) rollback -> blocked by ConditionFileNotEmpty!
            fx.events_log.write_text("", encoding="utf-8")
            fx.run_systemctl("start", "af-owncast.service")
            self.assertFalse((fx.root / "active-af-owncast.service").exists())
            cond_events_a = _read_jsonl(fx.events_log)
            self.assertTrue(
                any(e["event"] == "real_unit_condition_failed" and e["condition"] == "ConditionFileNotEmpty" for e in cond_events_a),
                cond_events_a,
            )

            # Restore clean state for refusal-path checks
            r_heal = fx.run_owncast("reinstall", MASTER_PASS="")
            self.assertEqual(r_heal.returncode, 0, r_heal.stdout + r_heal.stderr)
            self.assertFalse(refused_sentinel.exists())
            orig_creds = _parse_kv_file(creds_file)

            # Scenario (b1): existing_verified where DB still accepts abc123 admin password -> refusal + sentinel
            fx.set_api_state(
                admin_password="abc123",
                stream_keys=[{"key": orig_creds["OWNCAST_STREAM_KEY"], "comment": "kept"}],
                rtmp_bind_address="0.0.0.0",
            )
            fx.events_log.write_text("", encoding="utf-8")
            r_ref1 = fx.run_owncast("update")
            self.assertNotEqual(r_ref1.returncode, 0)
            self.assertFalse((fx.root / "active-af-owncast.service").exists())
            self.assertEqual(fx.ufw_owncast_rules(), [])
            self.assertNotIn("real_unit_start", [e["event"] for e in _read_jsonl(fx.events_log)])
            self.assertTrue(refused_sentinel.is_file())
            self.assertEqual(stat.S_IMODE(refused_sentinel.stat().st_mode), 0o600)

            # R3-3: Simulate af-heal / UI Start after refusal -> blocked by ConditionPathExists=!.../.af-start-refused!
            fx.events_log.write_text("", encoding="utf-8")
            fx.run_systemctl("restart", "af-owncast.service")
            self.assertFalse((fx.root / "active-af-owncast.service").exists())
            cond_events_b1 = _read_jsonl(fx.events_log)
            self.assertTrue(
                any(e["event"] == "real_unit_condition_failed" and e["condition"] == "ConditionPathExists" for e in cond_events_b1),
                cond_events_b1,
            )

            # Scenario (b2): existing_verified where DB contains stream key 'abc123' without RESET -> refusal + sentinel
            refused_sentinel.unlink(missing_ok=True)
            fx.set_api_state(
                admin_password=orig_creds["OWNCAST_ADMIN_PASSWORD"],
                stream_keys=[
                    {"key": orig_creds["OWNCAST_STREAM_KEY"], "comment": "kept"},
                    {"key": "abc123", "comment": "Default"},
                ],
                rtmp_bind_address="0.0.0.0",
            )
            (fx.root / "active-af-owncast.service").touch()
            fx.events_log.write_text("", encoding="utf-8")
            r_ref2 = fx.run_owncast("update")
            self.assertNotEqual(r_ref2.returncode, 0)
            self.assertFalse((fx.root / "active-af-owncast.service").exists())
            self.assertEqual(fx.ufw_owncast_rules(), [])
            self.assertNotIn("real_unit_start", [e["event"] for e in _read_jsonl(fx.events_log)])
            self.assertTrue(refused_sentinel.is_file())

            # Scenario (b3): existing_verified where stored password is rejected by DB -> refusal + sentinel
            refused_sentinel.unlink(missing_ok=True)
            fx.set_api_state(
                admin_password="DifferentWebUIPass!99",
                stream_keys=[{"key": orig_creds["OWNCAST_STREAM_KEY"], "comment": "kept"}],
                rtmp_bind_address="0.0.0.0",
            )
            (fx.root / "active-af-owncast.service").touch()
            fx.events_log.write_text("", encoding="utf-8")
            r_ref3 = fx.run_owncast("update")
            self.assertNotEqual(r_ref3.returncode, 0)
            self.assertFalse((fx.root / "active-af-owncast.service").exists())
            self.assertEqual(fx.ufw_owncast_rules(), [])
            self.assertNotIn("real_unit_start", [e["event"] for e in _read_jsonl(fx.events_log)])
            self.assertTrue(refused_sentinel.is_file())

            # Scenario (b4): db_reset_credentials with unknown non-default password -> refusal + sentinel
            refused_sentinel.unlink(missing_ok=True)
            creds_file.unlink()
            (fx.root / "active-af-owncast.service").touch()
            fx.events_log.write_text("", encoding="utf-8")
            r_ref4 = fx.run_owncast("reinstall", AF_OWNCAST_RESET_CREDENTIALS="1")
            self.assertNotEqual(r_ref4.returncode, 0)
            self.assertFalse((fx.root / "active-af-owncast.service").exists())
            self.assertEqual(fx.ufw_owncast_rules(), [])
            self.assertNotIn("real_unit_start", [e["event"] for e in _read_jsonl(fx.events_log)])
            self.assertTrue(refused_sentinel.is_file())

            # R3-3 recovery: fixing credentials via AF_OWNCAST_RESET_CREDENTIALS=1 proves non-default creds,
            # automatically clears .af-start-refused, and starts af-owncast.service!
            fx._reset_api_state()
            r_recover = fx.run_owncast("reinstall", AF_OWNCAST_RESET_CREDENTIALS="1", MASTER_PASS="")
            self.assertEqual(r_recover.returncode, 0, r_recover.stdout + r_recover.stderr)
            self.assertFalse(refused_sentinel.exists())
            self.assertTrue((fx.root / "active-af-owncast.service").exists())

    def test_n3_signal_during_bootstrap_leftover_cleanup_sigkill_and_remover_guard(self) -> None:
        """N3/N4-1/R3-10: SIGTERM stops bootstrap + kills holder; SIGKILL escalation; leftover unit+holder cleaned; remover non-purge and purge report honestly."""
        with OwncastFixture() as fx:
            fx.set_release("0.3.0")

            # 1. SIGTERM delivered while bootstrap is active during fresh install
            r_sig = fx.run_owncast("install", AF_FIXTURE_SIGNAL_ON_BOOTSTRAP="TERM")
            self.assertNotEqual(r_sig.returncode, 0)
            events_sig = [e["event"] for e in _read_jsonl(fx.events_log)]
            self.assertIn("signal_during_bootstrap", events_sig)
            self.assertIn("bootstrap_stop", events_sig)
            self.assertIn("holder_stop", events_sig)
            self.assertNotIn("real_unit_start", events_sig)
            self.assertEqual(fx.active_bootstrap_units(), [])
            self.assertEqual(fx.active_bootstrap_holders(), [])
            self.assertFalse((fx.root / "active-af-owncast.service").exists())
            self.assertFalse(fx.lock.exists())
            self.assertEqual(fx.ufw_owncast_rules(), [])

            # 2. Leftover bootstrap unit AND real leftover holder process from prior SIGKILLed run are cleaned at start
            (fx.root / "active-af-owncast-bootstrap-99999.service").touch()
            stale_holder = subprocess.Popen([sys.executable, "-c", "import time; time.sleep(60)"])
            try:
                stale_start = _read_real_proc_starttime(stale_holder.pid)
                stale_pdir = fx.proc_root / str(stale_holder.pid)
                (stale_pdir / "ns").mkdir(parents=True, exist_ok=True)
                (stale_pdir / "ns" / fx.ISOLATED_NETNS).write_text("stale-holder\n", encoding="utf-8")
                (stale_pdir / "ns/net").symlink_to(fx.ISOLATED_NETNS)
                (stale_pdir / "stat").write_text(
                    Path(f"/proc/{stale_holder.pid}/stat").read_text(encoding="utf-8"),
                    encoding="utf-8",
                )
                fx.holder_dir.mkdir(parents=True, exist_ok=True)
                (fx.holder_dir / "holder-99999-deadbeef.meta").write_text(
                    f"PID={stale_holder.pid}\nSTARTTIME={stale_start}\nNETNS={fx.ISOLATED_NETNS}\n",
                    encoding="utf-8",
                )
                fx.events_log.write_text("", encoding="utf-8")
                r_clean = fx.run_owncast("install", AF_FIXTURE_FAILURE="bootstrap-stop-needs-kill")
                self.assertEqual(r_clean.returncode, 0, r_clean.stdout + r_clean.stderr)
                self.assertEqual(fx.active_bootstrap_units(), [])
                self.assertEqual(fx.active_bootstrap_holders(), [])
                kill_events = [e for e in _read_jsonl(fx.events_log) if e["event"] == "bootstrap_kill"]
                self.assertTrue(any(e["unit"] == "af-owncast-bootstrap-99999.service" for e in kill_events), kill_events)
                self.assertIsNotNone(stale_holder.wait(timeout=5), "Leftover holder process should have been terminated")
            finally:
                if stale_holder.poll() is None:
                    stale_holder.kill()
                    stale_holder.wait(timeout=5)

            # 3. R3-10: Remover non-purge (DELETE_DATA=false) MUST fail honestly & retain lock if a bootstrap unit is stuck
            (fx.root / "active-af-owncast-bootstrap-stuck.service").touch()
            r_rem_nonpurge_stuck = fx.run_owncast("remove", DELETE_DATA="false", AF_FIXTURE_FAILURE="bootstrap-unkillable")
            self.assertNotEqual(r_rem_nonpurge_stuck.returncode, 0)
            self.assertIn("incomplete", (r_rem_nonpurge_stuck.stdout + r_rem_nonpurge_stuck.stderr).lower())
            self.assertTrue(fx.lock.exists())
            self.assertTrue((fx.root / "opt/owncast/owncast").is_file())

            # 4. Remover refuses DELETE_DATA purge if a bootstrap unit remains active
            r_rem_stuck = fx.run_owncast("remove", DELETE_DATA="true", AF_FIXTURE_FAILURE="bootstrap-unkillable")
            self.assertNotEqual(r_rem_stuck.returncode, 0)
            self.assertIn("bootstrap", (r_rem_stuck.stdout + r_rem_stuck.stderr).lower())
            self.assertTrue((fx.root / "var/lib/owncast/data/owncast.db").is_file())
            self.assertTrue((fx.root / "etc/owncast/credentials").is_file())
            (fx.root / "active-af-owncast-bootstrap-stuck.service").unlink()

            # 5. R3-10: Remover non-purge cleans leftover bootstrap unit AND leftover holder cleanly and exits 0
            (fx.root / "active-af-owncast-bootstrap-leftover.service").touch()
            rem_holder = subprocess.Popen([sys.executable, "-c", "import time; time.sleep(60)"])
            try:
                rem_start = _read_real_proc_starttime(rem_holder.pid)
                rem_pdir = fx.proc_root / str(rem_holder.pid)
                (rem_pdir / "ns").mkdir(parents=True, exist_ok=True)
                (rem_pdir / "ns" / fx.ISOLATED_NETNS).write_text("rem-holder\n", encoding="utf-8")
                (rem_pdir / "ns/net").symlink_to(fx.ISOLATED_NETNS)
                (rem_pdir / "stat").write_text(
                    Path(f"/proc/{rem_holder.pid}/stat").read_text(encoding="utf-8"),
                    encoding="utf-8",
                )
                fx.holder_dir.mkdir(parents=True, exist_ok=True)
                (fx.holder_dir / "holder-leftover-cafe0001.meta").write_text(
                    f"PID={rem_holder.pid}\nSTARTTIME={rem_start}\nNETNS={fx.ISOLATED_NETNS}\n",
                    encoding="utf-8",
                )
                r_rem_ok = fx.run_owncast("remove", DELETE_DATA="false")
                self.assertEqual(r_rem_ok.returncode, 0, r_rem_ok.stdout + r_rem_ok.stderr)
                self.assertEqual(fx.active_bootstrap_units(), [])
                self.assertEqual(fx.active_bootstrap_holders(), [])
                self.assertFalse(fx.lock.exists())
                self.assertIsNotNone(rem_holder.wait(timeout=5), "Remover should have terminated leftover holder")
            finally:
                if rem_holder.poll() is None:
                    rem_holder.kill()
                    rem_holder.wait(timeout=5)

    def test_n5_expose_rtmp_preserves_custom_bind_and_toggles_cleanly(self) -> None:
        """N5/R3-1/R3-9: Custom non-loopback RTMP binds (IPv4 & IPv6) work via netns ip_nonlocal_bind=1, and fail without it (non-tautological)."""
        with OwncastFixture() as fx:
            fx.set_release("0.3.0")
            r1 = fx.run_owncast("install", AF_OWNCAST_EXPOSE_RTMP="0")
            self.assertEqual(r1.returncode, 0, r1.stdout + r1.stderr)
            self.assertEqual(fx.ufw_owncast_rules(), [])
            self.assertEqual(fx.api_state()["rtmp_bind_address"], "127.0.0.1")
            self.assertEqual(_parse_kv_file(fx.root / "etc/owncast/owncast.env")["AF_OWNCAST_EXPOSE_RTMP"], "0")
            bind_events = [e for e in _read_jsonl(fx.events_log) if e["event"] == "set_rtmp_bind"]
            self.assertEqual([e["value"] for e in bind_events], ["127.0.0.1"])

            # Routine update preserves EXPOSE_RTMP=0 and rtmp_bind_address=127.0.0.1
            fx.set_release("0.3.1")
            r2 = fx.run_owncast("update")
            self.assertEqual(r2.returncode, 0, r2.stdout + r2.stderr)
            self.assertEqual(fx.ufw_owncast_rules(), [])
            self.assertEqual(fx.api_state()["rtmp_bind_address"], "127.0.0.1")

            # Toggle 0 -> 1 updates 127.0.0.1 -> 0.0.0.0 AND opens firewall
            fx.events_log.write_text("", encoding="utf-8")
            r3 = fx.run_owncast("reinstall", AF_OWNCAST_EXPOSE_RTMP="1")
            self.assertEqual(r3.returncode, 0, r3.stdout + r3.stderr)
            self.assertEqual(fx.api_state()["rtmp_bind_address"], "0.0.0.0")
            self.assertEqual(fx.ufw_owncast_rules(), [("1935/tcp", False), ("1935/tcp", True)])
            bind_events3 = [e for e in _read_jsonl(fx.events_log) if e["event"] == "set_rtmp_bind"]
            self.assertEqual([e["value"] for e in bind_events3], ["0.0.0.0"])

            # Operator sets custom VPN/LAN IPv4 RTMP bind address (10.8.0.1):
            # 1) Negative proof (R3-1/R3-9): if ip_nonlocal_bind=1 is NOT applied in netns, mocked bootstrap crashes with EADDRNOTAVAIL!
            #    And because this is a pre-proof failure on a healthy install (R3-2), the existing service is restored & active!
            cur = fx.api_state()
            fx.set_api_state(
                admin_password=str(cur["admin_password"]),
                stream_keys=list(cur["stream_keys"]),
                rtmp_bind_address="10.8.0.1",
            )
            fx.events_log.write_text("", encoding="utf-8")
            fx.set_release("0.3.2")
            r_no_nonlocal = fx.run_owncast("update", AF_OWNCAST_EXPOSE_RTMP="1", AF_FIXTURE_FAILURE="holder-nonlocal-ignored")
            self.assertNotEqual(r_no_nonlocal.returncode, 0)
            fatal_events = [e for e in _read_jsonl(fx.events_log) if e["event"] == "bootstrap_bind_fatal"]
            self.assertTrue(fatal_events and fatal_events[0]["bind"] == "10.8.0.1", fatal_events)
            self.assertTrue((fx.root / "active-af-owncast.service").exists())
            self.assertEqual(fx.ufw_owncast_rules(), [("1935/tcp", False), ("1935/tcp", True)])
            self.assertEqual(fx.active_bootstrap_holders(), [])

            # 2) Positive proof: with installer setting net.ipv4.ip_nonlocal_bind=1 inside the private netns,
            #    update succeeds and preserves 10.8.0.1 without overwriting rtmpServerAddress!
            fx.events_log.write_text("", encoding="utf-8")
            r_custom = fx.run_owncast("update", AF_OWNCAST_EXPOSE_RTMP="1")
            self.assertEqual(r_custom.returncode, 0, r_custom.stdout + r_custom.stderr)
            self.assertEqual(fx.api_state()["rtmp_bind_address"], "10.8.0.1")
            self.assertEqual([e for e in _read_jsonl(fx.events_log) if e["event"] == "set_rtmp_bind"], [])
            self.assertEqual(fx.active_bootstrap_netns(), [])

            # 3) IPv6 custom bind (fd00::1) also works when host kernel supports ipv6 ip_nonlocal_bind
            if Path("/proc/sys/net/ipv6/ip_nonlocal_bind").exists():
                cur6 = fx.api_state()
                fx.set_api_state(
                    admin_password=str(cur6["admin_password"]),
                    stream_keys=list(cur6["stream_keys"]),
                    rtmp_bind_address="fd00::1",
                )
                fx.events_log.write_text("", encoding="utf-8")
                fx.set_release("0.3.3")
                r_custom6 = fx.run_owncast("update", AF_OWNCAST_EXPOSE_RTMP="1")
                self.assertEqual(r_custom6.returncode, 0, r_custom6.stdout + r_custom6.stderr)
                self.assertEqual(fx.api_state()["rtmp_bind_address"], "fd00::1")
                self.assertEqual([e for e in _read_jsonl(fx.events_log) if e["event"] == "set_rtmp_bind"], [])

            # Toggle 1 -> 0 enforces 127.0.0.1 even over custom bind AND closes firewall
            fx.events_log.write_text("", encoding="utf-8")
            r4 = fx.run_owncast("reinstall", AF_OWNCAST_EXPOSE_RTMP="0")
            self.assertEqual(r4.returncode, 0, r4.stdout + r4.stderr)
            self.assertEqual(fx.api_state()["rtmp_bind_address"], "127.0.0.1")
            self.assertEqual(fx.ufw_owncast_rules(), [])
            bind_events4 = [e for e in _read_jsonl(fx.events_log) if e["event"] == "set_rtmp_bind"]
            self.assertEqual([e["value"] for e in bind_events4], ["127.0.0.1"])

    def test_owncast_02x_without_rtmp_bind_api_installs_reinstalls_and_updates(self) -> None:
        """VM drill 20261220-182332-owncast-27769: Owncast 0.2.5 has no rtmpserverbindaddress
        route (HTTP 404) and no rtmpServerAddress, and always listens on all interfaces."""
        legacy = {"AF_FIXTURE_OWNCAST_API_VERSION": "0.2.5"}
        with OwncastFixture() as fx:
            fx.set_release("0.2.5")

            # A loopback-only RTMP bind can't be honoured on 0.2.x: refuse before any change.
            refused = fx.run_owncast("install", AF_OWNCAST_EXPOSE_RTMP="0", **legacy)
            self.assertNotEqual(refused.returncode, 0)
            self.assertIn("AF_OWNCAST_EXPOSE_RTMP=0 needs Owncast 0.3.0 or later", refused.stdout + refused.stderr)
            self.assertFalse((fx.root / "opt/owncast/.af-version").exists())
            self.assertNotIn("releases/download/", (fx.root / "commands.jsonl").read_text(encoding="utf-8"))
            self.assertEqual(fx.ufw_owncast_rules(), [])

            # Default (exposed) install: no bind-address call, verification still runs.
            fx.events_log.write_text("", encoding="utf-8")
            installed = fx.run_owncast("install", **legacy)
            self.assertEqual(installed.returncode, 0, installed.stdout + installed.stderr)
            self.assertEqual((fx.root / "opt/owncast/.af-version").read_text(encoding="utf-8").strip(), "0.2.5")
            events = _read_jsonl(fx.events_log)
            self.assertEqual([e for e in events if e["event"] == "set_rtmp_bind"], [])
            self.assertTrue([e for e in events if e["event"] == "verify_serverconfig"])
            log_file = fx.root / "var/log/aetherflow/install-owncast.log"
            legacy_note = "has no RTMP bind-address setting"
            self.assertIn(legacy_note, log_file.read_text(encoding="utf-8"))
            self.assertEqual(fx.ufw_owncast_rules(), [("1935/tcp", False), ("1935/tcp", True)])
            self.assertTrue((fx.root / "active-af-owncast.service").exists())

            # Reinstall over the existing 0.2.5 database (serverconfig has no rtmpServerAddress).
            fx.events_log.write_text("", encoding="utf-8")
            reinstalled = fx.run_owncast("reinstall", **legacy)
            self.assertEqual(reinstalled.returncode, 0, reinstalled.stdout + reinstalled.stderr)
            self.assertEqual([e for e in _read_jsonl(fx.events_log) if e["event"] == "set_rtmp_bind"], [])
            self.assertEqual((fx.root / "opt/owncast/.af-version").read_text(encoding="utf-8").strip(), "0.2.5")

            # 0.2.5 -> 0.3.0 takes the 0.3.0 path again and ends up bound to 0.0.0.0.
            fx.set_release("0.3.0")
            notes_before_update = log_file.read_text(encoding="utf-8").count(legacy_note)
            updated = fx.run_owncast("update")
            self.assertEqual(updated.returncode, 0, updated.stdout + updated.stderr)
            self.assertEqual((fx.root / "opt/owncast/.af-version").read_text(encoding="utf-8").strip(), "0.3.0")
            self.assertEqual(fx.api_state()["rtmp_bind_address"], "0.0.0.0")
            self.assertEqual(log_file.read_text(encoding="utf-8").count(legacy_note), notes_before_update)

    def test_n6_real_unit_listener_ownership_blocks_port_squatter_and_supports_proc_fallback(self) -> None:
        """N6: Foreign listener on 127.0.0.1:<port> fails closed before readiness/lock/firewall; /proc fallback works when ss omits pid=."""
        with OwncastFixture() as fx:
            fx.set_release("0.3.0")
            # 1. Port squatter (PID 66666 vs af-owncast MainPID 51515) fails closed BEFORE real_readiness!
            r_squat = fx.run_owncast("install", AF_FIXTURE_FAILURE="port-squatter")
            self.assertNotEqual(r_squat.returncode, 0)
            self.assertIn("outside af-owncast.service", (r_squat.stdout + r_squat.stderr).lower())
            self.assertFalse(fx.lock.exists())
            self.assertEqual(fx.ufw_owncast_rules(), [])
            events_sq = [e["event"] for e in _read_jsonl(fx.events_log)]
            self.assertNotIn("real_readiness", events_sq)

            # 2. When ss omits pid= attribution, /proc/net/tcp + /proc/51515/fd fallback succeeds!
            r_proc = fx.run_owncast("install", AF_FIXTURE_FAILURE="ss-no-pid")
            self.assertEqual(r_proc.returncode, 0, r_proc.stdout + r_proc.stderr)
            self.assertTrue(fx.lock.is_file())

    def test_n7_credential_edge_cases_abc123_key_operator_keys_and_stale_key_repair(self) -> None:
        """N7: receipt with abc123 stream key rotates safely; RESET keeps operator keys; stale receipt key repaired from DB."""
        with OwncastFixture() as fx:
            fx.set_release("0.3.0")
            r1 = fx.run_owncast("install", MASTER_PASS="")
            self.assertEqual(r1.returncode, 0, r1.stdout + r1.stderr)
            creds_file = fx.root / "etc/owncast/credentials"
            creds1 = _parse_kv_file(creds_file)
            admin_pw = creds1["OWNCAST_ADMIN_PASSWORD"]
            managed_key1 = creds1["OWNCAST_STREAM_KEY"]

            # 1. Receipt has valid admin pass + OWNCAST_STREAM_KEY=abc123; DB has abc123 + operator key
            fx.set_api_state(
                admin_password=admin_pw,
                stream_keys=[
                    {"key": "abc123", "comment": "Default"},
                    {"key": "operator-obs-key-001", "comment": "OBS Studio"},
                ],
                rtmp_bind_address="0.0.0.0",
            )
            creds_file.write_text(
                f"OWNCAST_ADMIN_USER=admin\nOWNCAST_ADMIN_PASSWORD={admin_pw}\nOWNCAST_STREAM_KEY=abc123\n",
                encoding="utf-8",
            )
            creds_file.chmod(0o600)
            r_abc_key = fx.run_owncast("update")
            self.assertEqual(r_abc_key.returncode, 0, r_abc_key.stdout + r_abc_key.stderr)
            creds2 = _parse_kv_file(creds_file)
            new_key2 = creds2["OWNCAST_STREAM_KEY"]
            self.assertNotEqual(new_key2, "abc123")
            self.assertGreaterEqual(len(new_key2), 32)
            db_keys2 = [k["key"] for k in fx.api_state()["stream_keys"]]
            self.assertNotIn("abc123", db_keys2)
            self.assertIn("operator-obs-key-001", db_keys2)
            self.assertIn(new_key2, db_keys2)

            # 2. AF_OWNCAST_RESET_CREDENTIALS=1 replaces ONLY abc123 + managed key, keeping operator-added keys!
            fx.set_api_state(
                admin_password=admin_pw,
                stream_keys=[
                    {"key": "abc123", "comment": "Default"},
                    {"key": new_key2, "comment": "AetherFlow default stream key"},
                    {"key": "operator-obs-key-001", "comment": "OBS Studio"},
                    {"key": "operator-backup-key-002", "comment": "Backup Encoder"},
                ],
                rtmp_bind_address="0.0.0.0",
            )
            r_reset = fx.run_owncast("reinstall", AF_OWNCAST_RESET_CREDENTIALS="1")
            self.assertEqual(r_reset.returncode, 0, r_reset.stdout + r_reset.stderr)
            creds3 = _parse_kv_file(creds_file)
            new_key3 = creds3["OWNCAST_STREAM_KEY"]
            self.assertNotEqual(new_key3, new_key2)
            self.assertNotEqual(new_key3, "abc123")
            db_keys3 = [k["key"] for k in fx.api_state()["stream_keys"]]
            self.assertNotIn("abc123", db_keys3)
            self.assertNotIn(new_key2, db_keys3)
            self.assertIn("operator-obs-key-001", db_keys3)
            self.assertIn("operator-backup-key-002", db_keys3)
            self.assertIn(new_key3, db_keys3)

            # 3. Stale stream key in receipt (rotated in Web UI) -> detected and repaired from DB!
            fx.set_api_state(
                admin_password=admin_pw,
                stream_keys=[
                    {"key": "webui-rotated-key-999", "comment": "Main WebUI Key"},
                ],
                rtmp_bind_address="0.0.0.0",
            )
            r_stale_key = fx.run_owncast("update")
            self.assertEqual(r_stale_key.returncode, 0, r_stale_key.stdout + r_stale_key.stderr)
            creds4 = _parse_kv_file(creds_file)
            self.assertEqual(creds4["OWNCAST_STREAM_KEY"], "webui-rotated-key-999")
            self.assertNotEqual(managed_key1, "webui-rotated-key-999")
            self.assertIn("repaired", (r_stale_key.stdout + r_stale_key.stderr).lower())
            self.assertNotIn("webui-rotated-key-999", r_stale_key.stdout + r_stale_key.stderr)
            self.assertNotIn("webui-rotated-key-999", (fx.root / "var/log/aetherflow/install-owncast.log").read_text(encoding="utf-8"))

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

    def test_password_precedence_and_arch_mapping(self) -> None:
        with OwncastFixture() as fx:
            fx.set_release("0.3.0")
            for env_key, bad_val in (
                ("AF_CONFIG_PASS", "abc123"),
                ("AF_PASS", "abc123"),
                ("AF_CONFIG_PASS", "adminadmin"),
                ("AF_PASS", "line1\nline2"),
            ):
                bad = fx.run_owncast("install", **{env_key: bad_val})
                self.assertNotEqual(bad.returncode, 0)
                self.assertFalse(fx.lock.exists())
                self.assertEqual(fx.ufw_owncast_rules(), [])

            r_master = fx.run_owncast("install", AF_TEST_ARCH="armhf")
            self.assertEqual(r_master.returncode, 0, r_master.stdout + r_master.stderr)
            self.assertEqual(_parse_kv_file(fx.root / "etc/owncast/credentials")["OWNCAST_ADMIN_PASSWORD"], "bootstrap-password")
            self.assertIn("owncast-0.3.0-linux-arm7.zip", (fx.root / "commands.jsonl").read_text(encoding="utf-8"))

            r_afpass = fx.run_owncast("reinstall", AF_PASS="AfPassOverride#2026", AF_KEEP_EXISTING_SECRETS="0", AF_TEST_ARCH="i386")
            self.assertEqual(r_afpass.returncode, 0, r_afpass.stdout + r_afpass.stderr)
            self.assertEqual(_parse_kv_file(fx.root / "etc/owncast/credentials")["OWNCAST_ADMIN_PASSWORD"], "AfPassOverride#2026")
            self.assertIn("owncast-0.3.0-linux-32bit.zip", (fx.root / "commands.jsonl").read_text(encoding="utf-8"))

            custom_pw = 'MyStr0ng"Pass:With\\Chars!'
            r_cfgpass = fx.run_owncast(
                "reinstall",
                AF_CONFIG_PASS=custom_pw,
                AF_PASS="IgnoredAfPass",
                AF_KEEP_EXISTING_SECRETS="0",
                AF_TEST_ARCH="arm64",
            )
            self.assertEqual(r_cfgpass.returncode, 0, r_cfgpass.stdout + r_cfgpass.stderr)
            self.assertEqual(_parse_kv_file(fx.root / "etc/owncast/credentials")["OWNCAST_ADMIN_PASSWORD"], custom_pw)
            self.assertEqual(fx.api_state()["admin_password"], custom_pw)
            self.assertNotIn(custom_pw, (fx.root / "commands.jsonl").read_text(encoding="utf-8"))
            self.assertIn("owncast-0.3.0-linux-arm64.zip", (fx.root / "commands.jsonl").read_text(encoding="utf-8"))

    def test_four_credential_states_and_reset_path(self) -> None:
        with OwncastFixture() as fx:
            fx.set_release("0.3.0")
            r1 = fx.run_owncast("install", MASTER_PASS="")
            self.assertEqual(r1.returncode, 0, r1.stdout + r1.stderr)
            creds1 = _parse_kv_file(fx.root / "etc/owncast/credentials")
            db_file = fx.root / "var/lib/owncast/data/owncast.db"
            creds_file = fx.root / "etc/owncast/credentials"

            # State 2: creds present, NO DB -> treated as fresh, rotated in bootstrap, receipt rewritten
            db_file.unlink()
            fx.events_log.write_text("", encoding="utf-8")
            r2 = fx.run_owncast("reinstall", MASTER_PASS="")
            self.assertEqual(r2.returncode, 0, r2.stdout + r2.stderr)
            creds2 = _parse_kv_file(creds_file)
            self.assertNotEqual(creds2["OWNCAST_ADMIN_PASSWORD"], creds1["OWNCAST_ADMIN_PASSWORD"])
            self.assertNotEqual(creds2["OWNCAST_STREAM_KEY"], creds1["OWNCAST_STREAM_KEY"])
            self.assertEqual(fx.api_state()["admin_password"], creds2["OWNCAST_ADMIN_PASSWORD"])

            # State 3a/3b: DB present, creds missing or unparseable -> fails closed at preflight
            creds_file.unlink()
            fx.events_log.write_text("", encoding="utf-8")
            r3_missing = fx.run_owncast("update")
            self.assertNotEqual(r3_missing.returncode, 0)
            self.assertIn("AF_OWNCAST_RESET_CREDENTIALS=1", r3_missing.stdout + r3_missing.stderr)
            self.assertEqual(_read_jsonl(fx.events_log), [])

            creds_file.write_text("CORRUPT_LINE_WITHOUT_KEYS\n", encoding="utf-8")
            creds_file.chmod(0o600)
            r3_unparseable = fx.run_owncast("update")
            self.assertNotEqual(r3_unparseable.returncode, 0)

            # State 3d: DB present with default abc123 + AF_OWNCAST_RESET_CREDENTIALS=1 -> safely rotated
            creds_file.unlink()
            fx._reset_api_state()
            r3_reset_default = fx.run_owncast("reinstall", AF_OWNCAST_RESET_CREDENTIALS="1", MASTER_PASS="")
            self.assertEqual(r3_reset_default.returncode, 0, r3_reset_default.stdout + r3_reset_default.stderr)
            creds3 = _parse_kv_file(creds_file)
            self.assertNotEqual(creds3["OWNCAST_ADMIN_PASSWORD"], "abc123")
            self.assertEqual(fx.api_state()["admin_password"], creds3["OWNCAST_ADMIN_PASSWORD"])

            # State 4a: Both present & valid -> verified in bootstrap, preserved with zero rotation POSTs
            fx.set_release("0.3.1")
            fx.events_log.write_text("", encoding="utf-8")
            r4_ok = fx.run_owncast("update", AF_CONFIG_PASS="IgnoredWhileKeepSecrets1", AF_KEEP_EXISTING_SECRETS="1")
            self.assertEqual(r4_ok.returncode, 0, r4_ok.stdout + r4_ok.stderr)
            self.assertEqual(_parse_kv_file(creds_file), creds3)
            events4 = [e["event"] for e in _read_jsonl(fx.events_log)]
            self.assertIn("verify_serverconfig", events4)
            self.assertNotIn("rotate_streamkeys", events4)
            self.assertNotIn("rotate_adminpass", events4)

            # State 4b: Explicit AF_FORCE_PASSWORD_ROTATION=1 rotates admin pass only
            fx.events_log.write_text("", encoding="utf-8")
            r4_rot = fx.run_owncast("reinstall", AF_KEEP_EXISTING_SECRETS="0", AF_FORCE_PASSWORD_ROTATION="1", MASTER_PASS="")
            self.assertEqual(r4_rot.returncode, 0, r4_rot.stdout + r4_rot.stderr)
            creds4 = _parse_kv_file(creds_file)
            self.assertNotEqual(creds4["OWNCAST_ADMIN_PASSWORD"], creds3["OWNCAST_ADMIN_PASSWORD"])
            self.assertEqual(creds4["OWNCAST_STREAM_KEY"], creds3["OWNCAST_STREAM_KEY"])

    def test_admin_api_failure_modes_fail_closed_and_rollback(self) -> None:
        with OwncastFixture() as fx:
            fx.set_release("0.3.0")
            for mode in (
                "api-http200-success-false",
                "api-http200-empty",
                "api-http200-nonjson",
                "api-http500",
                "api-missing-streamkeys",
                "api-missing-rtmp-addr",
                "api-default-not-rejected",
            ):
                with self.subTest(failure_mode=mode):
                    fx._reset_api_state()
                    res = fx.run_owncast("install", AF_FIXTURE_FAILURE=mode)
                    self.assertNotEqual(res.returncode, 0, f"Expected failure for {mode}, stdout={res.stdout} stderr={res.stderr}")
                    self.assertFalse(fx.lock.exists())
                    self.assertEqual(fx.active_bootstrap_units(), [])
                    self.assertFalse((fx.root / "active-af-owncast.service").exists())
                    self.assertEqual(fx.ufw_owncast_rules(), [])
                    self.assertEqual(fx.accounts_state(), {"users": [], "groups": []})

    def test_env_preservation_quoted_values_and_strict_port_validation(self) -> None:
        with OwncastFixture() as fx:
            fx.set_release("0.3.0")
            for bad_env in (
                {"AF_OWNCAST_RTMP_PORT": "01935"},
                {"AF_OWNCAST_RTMP_PORT": "80"},
                {"AF_OWNCAST_RTMP_PORT": "1023"},
                {"AF_OWNCAST_RTMP_PORT": "65536"},
                {"AF_OWNCAST_RTMP_PORT": "notaport"},
                {"AF_OWNCAST_RTMP_PORT": "8505"},
            ):
                bad = fx.run_owncast("install", **bad_env)
                self.assertNotEqual(bad.returncode, 0, f"Expected failure for {bad_env}")
                self.assertFalse(fx.lock.exists())
                self.assertEqual(fx.ufw_owncast_rules(), [])
            bad_web = fx.run_owncast("install", port="08505")
            self.assertNotEqual(bad_web.returncode, 0)

            r1 = fx.run_owncast("install")
            self.assertEqual(r1.returncode, 0, r1.stdout + r1.stderr)

            env_file = fx.root / "etc/owncast/owncast.env"
            env_file.write_text(
                "# Operator custom Owncast environment\n"
                "TZ=America/New_York\n"
                "GOMEMLIMIT=512MiB\n"
                'AF_OWNCAST_WEB_HOST="127.0.0.1"\n'
                "AF_OWNCAST_WEB_PORT='8505'\n"
                'AF_OWNCAST_RTMP_PORT="1937"\n'
                'export AF_OWNCAST_EXPOSE_RTMP="1"\n',
                encoding="utf-8",
            )

            fx.set_release("0.3.1")
            r2 = fx.run_owncast("update")
            self.assertEqual(r2.returncode, 0, r2.stdout + r2.stderr)

            updated_env = env_file.read_text(encoding="utf-8")
            self.assertIn("# Operator custom Owncast environment", updated_env)
            self.assertIn("TZ=America/New_York", updated_env)
            self.assertIn("GOMEMLIMIT=512MiB", updated_env)
            kv = _parse_kv_file(env_file)
            self.assertEqual(kv["AF_OWNCAST_RTMP_PORT"], "1937")
            self.assertEqual(kv["AF_OWNCAST_WEB_PORT"], "8505")
            self.assertEqual(fx.ufw_owncast_rules(), [("1937/tcp", False), ("1937/tcp", True)])
            self.assertIn("-rtmpport 1937", (fx.root / "etc/systemd/system/af-owncast.service").read_text(encoding="utf-8"))

    def test_version_pinning_empty_assets_bad_prefix_and_downgrade_refusal(self) -> None:
        with OwncastFixture() as fx:
            for bad_ver in ("latest", "main", "stable", "../0.3.0", "v0.3", "0.3.0/../../etc"):
                bad = fx.run_owncast("install", AF_TARGET_VERSION=bad_ver)
                self.assertNotEqual(bad.returncode, 0, f"Expected rejection for {bad_ver}")
                self.assertFalse(fx.lock.exists())

            fx.set_release("0.3.0", empty_assets=True)
            self.assertNotEqual(fx.run_owncast("install").returncode, 0)
            self.assertFalse((fx.root / "opt/owncast").exists())

            fx.set_release("0.3.0", bad_download_prefix=True)
            self.assertNotEqual(fx.run_owncast("install").returncode, 0)
            self.assertFalse((fx.root / "opt/owncast").exists())

            fx.set_release("0.3.1")
            self.assertNotEqual(fx.run_owncast("install", AF_TARGET_VERSION="0.3.0").returncode, 0)
            self.assertFalse((fx.root / "opt/owncast").exists())

            ok_pin = fx.run_owncast("install", AF_TARGET_VERSION="v0.3.1")
            self.assertEqual(ok_pin.returncode, 0, ok_pin.stdout + ok_pin.stderr)
            self.assertEqual((fx.root / "opt/owncast/.af-version").read_text(encoding="utf-8").strip(), "0.3.1")

            fx.set_release("0.3.0")
            fx.events_log.write_text("", encoding="utf-8")
            refused = fx.run_owncast("update", AF_TARGET_VERSION="0.3.0")
            self.assertNotEqual(refused.returncode, 0)
            self.assertEqual((fx.root / "opt/owncast/.af-version").read_text(encoding="utf-8").strip(), "0.3.1")
            self.assertEqual(_read_jsonl(fx.events_log), [])

            allowed = fx.run_owncast("update", AF_TARGET_VERSION="0.3.0", AF_ALLOW_DOWNGRADE="1")
            self.assertEqual(allowed.returncode, 0, allowed.stdout + allowed.stderr)
            self.assertEqual((fx.root / "opt/owncast/.af-version").read_text(encoding="utf-8").strip(), "0.3.0")

    def test_post_firewall_failure_reverts_firewall_and_preserves_preexisting_accounts(self) -> None:
        """Covers post-firewall rollback, pre-existing group/user provenance receipts on purge (N9)."""
        with OwncastFixture() as fx:
            fx.set_release("0.3.0")
            # 1. Pre-existing owncast group without user: useradd -g succeeds; failed fresh install cleans user but keeps group
            fx.users_file.write_text(json.dumps({"users": [], "groups": ["owncast"]}), encoding="utf-8")
            fx.lock.mkdir(parents=True, exist_ok=True)
            failed_fresh = fx.run_owncast("install")
            self.assertNotEqual(failed_fresh.returncode, 0)
            self.assertEqual(fx.ufw_owncast_rules(), [])
            self.assertEqual(fx.accounts_state(), {"users": [], "groups": ["owncast"]})
            self.assertFalse((fx.root / "etc/systemd/system/af-owncast.service").exists())
            self.assertFalse((fx.root / "var/lib/owncast").exists())
            fx.lock.rmdir()

            # 2. Successful install with pre-existing group -> receipt records CREATED_USER=1, CREATED_GROUP=0
            r1 = fx.run_owncast("install")
            self.assertEqual(r1.returncode, 0, r1.stdout + r1.stderr)
            self.assertEqual(fx.ufw_owncast_rules(), [("1935/tcp", False), ("1935/tcp", True)])
            self.assertEqual(fx.accounts_state(), {"users": ["owncast"], "groups": ["owncast"]})
            self.assertEqual(
                _parse_kv_file(fx.root / "etc/owncast/.af-account-created"),
                {"CREATED_USER": "1", "CREATED_GROUP": "0"},
            )

            # 3. Update changing RTMP port 1935 -> 1940 failing at write_lock (after proven pre-run DB):
            # firewall MUST revert back from 1940/tcp to 1935/tcp and restart proven af-owncast.service!
            fx.lock.unlink()
            fx.lock.mkdir(parents=True, exist_ok=True)
            fx.set_release("0.3.1")
            failed_upd = fx.run_owncast("update", AF_OWNCAST_RTMP_PORT="1940")
            self.assertNotEqual(failed_upd.returncode, 0)
            ufw_events = [e["args"] for e in _read_jsonl(fx.events_log) if e["event"] == "ufw"]
            self.assertTrue(any("1940/tcp" in a for a in ufw_events), ufw_events)
            self.assertEqual(fx.ufw_owncast_rules(), [("1935/tcp", False), ("1935/tcp", True)])
            self.assertEqual((fx.root / "opt/owncast/.af-version").read_text(encoding="utf-8").strip(), "0.3.0")
            self.assertEqual(_parse_kv_file(fx.root / "etc/owncast/owncast.env")["AF_OWNCAST_RTMP_PORT"], "1935")
            self.assertTrue((fx.root / "active-af-owncast.service").exists())
            fx.lock.rmdir()

            # 4. Purge removes user (created by installer) while PRESERVING pre-existing group!
            r_purge_grp = fx.run_owncast("remove", DELETE_DATA="true")
            self.assertEqual(r_purge_grp.returncode, 0, r_purge_grp.stdout + r_purge_grp.stderr)
            self.assertEqual(fx.accounts_state(), {"users": [], "groups": ["owncast"]})

            # 5. Pre-existing owncast user AND group BEFORE first install -> purge preserves BOTH!
            fx.users_file.write_text(json.dumps({"users": ["owncast"], "groups": ["owncast"]}), encoding="utf-8")
            fx._reset_api_state()
            r_pre = fx.run_owncast("install")
            self.assertEqual(r_pre.returncode, 0, r_pre.stdout + r_pre.stderr)
            self.assertEqual(
                _parse_kv_file(fx.root / "etc/owncast/.af-account-created"),
                {"CREATED_USER": "0", "CREATED_GROUP": "0"},
            )
            r_purge_pre = fx.run_owncast("remove", DELETE_DATA="true")
            self.assertEqual(r_purge_pre.returncode, 0, r_purge_pre.stdout + r_purge_pre.stderr)
            self.assertEqual(fx.accounts_state(), {"users": ["owncast"], "groups": ["owncast"]})

    def test_digest_mismatch_missing_digest_and_symlink_hardlink_rejection(self) -> None:
        with OwncastFixture() as fx:
            fx.set_release("0.3.0", digest_override="0" * 64)
            self.assertNotEqual(fx.run_owncast("install").returncode, 0)
            self.assertFalse((fx.root / "opt/owncast").exists())
            self.assertEqual(fx.ufw_owncast_rules(), [])

            fx.set_release("0.3.0", omit_digest=True)
            self.assertNotEqual(fx.run_owncast("install").returncode, 0)
            self.assertFalse((fx.root / "opt/owncast").exists())

            decoy = fx.root / "tmp/decoy-dir"
            decoy.mkdir(parents=True, exist_ok=True)
            (fx.root / "var/lib/owncast").mkdir(parents=True, exist_ok=True)
            (fx.root / "var/lib/owncast/data").symlink_to(decoy)
            fx.set_release("0.3.0")
            self.assertNotEqual(fx.run_owncast("install").returncode, 0)
            self.assertFalse(fx.lock.exists())
            (fx.root / "var/lib/owncast/data").unlink()

            # Hardlink on owncast.db rejected at path validation
            (fx.root / "var/lib/owncast/data").mkdir(parents=True, exist_ok=True)
            real_db = fx.root / "tmp/other-db"
            real_db.write_text("db-content\n", encoding="utf-8")
            os.link(real_db, fx.root / "var/lib/owncast/data/owncast.db")
            self.assertNotEqual(fx.run_owncast("install").returncode, 0)
            self.assertFalse(fx.lock.exists())
            (fx.root / "var/lib/owncast/data/owncast.db").unlink()

    def test_r3_2_pre_proof_failure_on_healthy_install_restores_and_keeps_firewall(self) -> None:
        """R3-2/R3-9: Failure before credential proof on a healthy active install restores previous version, restarts service, and keeps firewall open."""
        with OwncastFixture() as fx:
            fx.set_release("0.3.0")
            r1 = fx.run_owncast("install", MASTER_PASS="")
            self.assertEqual(r1.returncode, 0, r1.stdout + r1.stderr)
            self.assertTrue((fx.root / "active-af-owncast.service").exists())
            self.assertEqual(fx.ufw_owncast_rules(), [("1935/tcp", False), ("1935/tcp", True)])

            fx.set_release("0.3.1")
            for mode in ("bootstrap-readiness", "holder-unshare-fail"):
                with self.subTest(pre_proof_failure=mode):
                    fx.events_log.write_text("", encoding="utf-8")
                    r_fail = fx.run_owncast("update", AF_FIXTURE_FAILURE=mode)
                    self.assertNotEqual(r_fail.returncode, 0)
                    self.assertTrue((fx.root / "active-af-owncast.service").exists())
                    self.assertEqual(fx.ufw_owncast_rules(), [("1935/tcp", False), ("1935/tcp", True)])
                    self.assertEqual((fx.root / "opt/owncast/.af-version").read_text(encoding="utf-8").strip(), "0.3.0")
                    self.assertTrue(fx.lock.is_file())
                    self.assertFalse(fx.guard_sentinel.exists())
                    self.assertEqual(fx.active_bootstrap_units(), [])
                    self.assertEqual(fx.active_bootstrap_holders(), [])

    def test_r3_4_failure_inside_stage_app_archive(self) -> None:
        """R3-4/R3-9: Failure inside stage_app_archive (ENOSPC on cp -a) never restarts af-owncast without a DB and closes RTMP, while healthy installs restore cleanly."""
        with OwncastFixture() as fx:
            fx.set_release("0.3.0")
            r1 = fx.run_owncast("install", MASTER_PASS="")
            self.assertEqual(r1.returncode, 0, r1.stdout + r1.stderr)

            # Wrap cp to fail on stage_app_archive's snapshot of /var/lib/owncast (.../data-0)
            cp_wrapper = fx.commands / "cp"
            cp_wrapper.write_text(
                "#!/bin/bash\n"
                'last="${!#}"\n'
                'if [[ -n "${AF_PROBE_FAIL_CP:-}" && "$last" == */data-0 ]]; then\n'
                '    echo "cp: No space left on device" >&2\n'
                '    exit 1\n'
                'fi\n'
                'exec /usr/bin/cp "$@"\n',
                encoding="utf-8",
            )
            cp_wrapper.chmod(0o755)
            for d in (fx.root / "usr/bin", fx.root / "usr/sbin"):
                shutil.copyfile(cp_wrapper, d / "cp")
                (d / "cp").chmod(0o755)

            # Case 1: Healthy active install failing inside stage_app_archive -> restored & running, firewall open!
            fx.events_log.write_text("", encoding="utf-8")
            fx.set_release("0.3.1")
            r_healthy = fx.run_owncast("update", AF_PROBE_FAIL_CP="1")
            self.assertNotEqual(r_healthy.returncode, 0)
            self.assertIn("No space left", r_healthy.stdout + r_healthy.stderr)
            self.assertTrue((fx.root / "active-af-owncast.service").exists())
            self.assertEqual(fx.ufw_owncast_rules(), [("1935/tcp", False), ("1935/tcp", True)])

            # Case 2: Unsafe N2(a) state (receipt present, DB missing, unit stopped) failing inside stage_app_archive
            # -> MUST NOT restart af-owncast without a DB, MUST close RTMP firewall!
            db_file = fx.root / "var/lib/owncast/data/owncast.db"
            db_file.unlink()
            (fx.root / "active-af-owncast.service").unlink(missing_ok=True)
            fx.events_log.write_text("", encoding="utf-8")
            r_unsafe = fx.run_owncast("reinstall", AF_PROBE_FAIL_CP="1", MASTER_PASS="")
            self.assertNotEqual(r_unsafe.returncode, 0)
            self.assertFalse(db_file.exists())
            self.assertFalse((fx.root / "active-af-owncast.service").exists())
            self.assertNotIn("real_unit_start", [e["event"] for e in _read_jsonl(fx.events_log)])
            self.assertEqual(fx.ufw_owncast_rules(), [])

            # Subsequent start attempt is also durably blocked by ConditionFileNotEmpty
            fx.events_log.write_text("", encoding="utf-8")
            fx.run_systemctl("start", "af-owncast.service")
            self.assertFalse((fx.root / "active-af-owncast.service").exists())
            self.assertTrue(
                any(e["event"] == "real_unit_condition_failed" and e["condition"] == "ConditionFileNotEmpty" for e in _read_jsonl(fx.events_log))
            )

    def test_r3_5_r3_9_ownership_walk_skips_mounts_specials_hardlinks_and_enforces_real_ownership(self) -> None:
        """R3-5/R3-9: Ownership walk skips cross-device mounts, FIFOs, hardlinks, and symlinks with warnings; real fchown ownership asserted."""
        with OwncastFixture() as fx:
            fx.set_release("0.3.0")
            r1 = fx.run_owncast("install", MASTER_PASS="")
            self.assertEqual(r1.returncode, 0, r1.stdout + r1.stderr)

            # Place a FIFO, a hardlink, and a symlink inside /var/lib/owncast/data/ -> update MUST succeed with warnings!
            data_dir = fx.root / "var/lib/owncast/data"
            fifo_path = data_dir / "operator.fifo"
            os.mkfifo(fifo_path)
            outside = fx.root / "tmp/outside-hardlink-target"
            outside.write_text("root-owned\n", encoding="utf-8")
            os.link(outside, data_dir / "linked-file")
            (data_dir / "sym-link").symlink_to(outside)

            fx.set_release("0.3.1")
            r_upd = fx.run_owncast("update")
            self.assertEqual(r_upd.returncode, 0, r_upd.stdout + r_upd.stderr)
            combined = (r_upd.stdout + r_upd.stderr).lower()
            self.assertIn("skipping special file", combined)
            self.assertIn("skipping hardlinked file", combined)
            self.assertTrue((fx.root / "active-af-owncast.service").exists())

        # Real-kernel fchown + real cross-device tmpfs mount test inside unprivileged user namespace (R3-5, R3-9).
        probe_ns = subprocess.run(
            ["unshare", "--map-root-user", "--map-users=1:100000:65535", "--map-groups=1:100000:65535", "--mount", "--", "true"],
            capture_output=True,
            text=True,
            check=False,
        )
        if probe_ns.returncode != 0:
            self.skipTest(f"Unprivileged userns+subuid mount unavailable on this host: {probe_ns.stderr.strip()}")

        installer_path = str(ROOT / "packages/package/install/installpackage-owncast")
        script = r"""
set -euo pipefail
INSTALLER="$1"
mount -t tmpfs -o mode=0755 tmpfs /mnt
mkdir -p /mnt/opt/owncast /mnt/var/lib/owncast/data/hls /mnt/etc/owncast /mnt/tmp
mount -t tmpfs -o mode=0755 tmpfs /mnt/var/lib/owncast/data/hls
printf '#!/bin/sh\n' > /mnt/opt/owncast/owncast
chmod 0755 /mnt/opt/owncast/owncast
printf 'db\n' > /mnt/var/lib/owncast/data/owncast.db
printf 'hls-seg\n' > /mnt/var/lib/owncast/data/hls/seg.ts
mkfifo /mnt/var/lib/owncast/data/test.fifo
printf 'outside\n' > /mnt/tmp/outside.txt
ln /mnt/tmp/outside.txt /mnt/var/lib/owncast/data/hl.txt
ln -s /mnt/tmp/outside.txt /mnt/var/lib/owncast/data/sl.txt
printf 'AF_OWNCAST_WEB_PORT=8505\n' > /mnt/etc/owncast/owncast.env
printf 'CREATED_USER=1\nCREATED_GROUP=1\n' > /mnt/etc/owncast/.af-account-created
printf 'OWNCAST_ADMIN_PASSWORD=x\nOWNCAST_STREAM_KEY=y\n' > /mnt/etc/owncast/credentials

print_error() { printf 'ERR: %s\n' "$*" >&2; }
print_warn() { printf 'WARN: %s\n' "$*"; }
owncast_resolve_uid() { echo 999; }
owncast_resolve_gid() { echo 999; }

extract() { awk -v fn="$1" '$0 == fn "() {" {p=1} p {print} p && /<<.PYEOF/ {h=1; next} p && h && $0 == "PYEOF" {h=0; next} p && !h && $0 == "}" {exit}' "$INSTALLER"; }
eval "$(extract owncast_apply_managed_ownership)"

APP_USER=owncast
APP_DIR=/mnt/opt/owncast
APP_BINARY=/mnt/opt/owncast/owncast
STATE_DIR=/mnt/var/lib/owncast
CONFIG_DIR=/mnt/etc/owncast
ENV_FILE=/mnt/etc/owncast/owncast.env
ACCOUNT_RECEIPT_FILE=/mnt/etc/owncast/.af-account-created
CREDS_FILE=/mnt/etc/owncast/credentials
START_REFUSED_SENTINEL=/mnt/var/lib/aetherflow-guards/owncast.start-refused

owncast_apply_managed_ownership
stat -c 'CHECK %n %u:%g %a' \
    /mnt/opt/owncast \
    /mnt/opt/owncast/owncast \
    /mnt/var/lib/owncast \
    /mnt/var/lib/owncast/data \
    /mnt/var/lib/owncast/data/owncast.db \
    /mnt/var/lib/owncast/data/hls \
    /mnt/var/lib/owncast/data/hls/seg.ts \
    /mnt/var/lib/owncast/data/test.fifo \
    /mnt/var/lib/owncast/data/hl.txt \
    /mnt/tmp/outside.txt \
    /mnt/etc/owncast \
    /mnt/etc/owncast/owncast.env \
    /mnt/etc/owncast/.af-account-created \
    /mnt/etc/owncast/credentials
"""
        proc = subprocess.run(
            [
                "unshare",
                "--map-root-user",
                "--map-users=1:100000:65535",
                "--map-groups=1:100000:65535",
                "--mount",
                "--",
                "bash",
                "-c",
                script,
                "_",
                installer_path,
            ],
            capture_output=True,
            text=True,
            check=False,
        )
        self.assertEqual(proc.returncode, 0, proc.stdout + proc.stderr)
        out = proc.stdout
        self.assertIn("WARN: Skipping cross-device mount inside managed tree: /mnt/var/lib/owncast/data/hls", out)
        self.assertIn("WARN: Skipping special file inside managed tree: /mnt/var/lib/owncast/data/test.fifo", out)
        self.assertIn("WARN: Skipping hardlinked file inside managed tree: /mnt/var/lib/owncast/data/hl.txt", out)
        checks = {}
        for line in out.splitlines():
            if line.startswith("CHECK "):
                _, p, ug, mode = line.split()
                checks[p] = (ug, mode)
        self.assertEqual(checks["/mnt/opt/owncast"], ("0:0", "755"))
        self.assertEqual(checks["/mnt/opt/owncast/owncast"], ("0:0", "755"))
        self.assertEqual(checks["/mnt/var/lib/owncast"][0], "999:999")
        self.assertEqual(checks["/mnt/var/lib/owncast/data"][0], "999:999")
        self.assertEqual(checks["/mnt/var/lib/owncast/data/owncast.db"][0], "999:999")
        # Cross-device mount, file inside mount, FIFO, and hardlink MUST retain 0:0 (never chowned)!
        self.assertEqual(checks["/mnt/var/lib/owncast/data/hls"][0], "0:0")
        self.assertEqual(checks["/mnt/var/lib/owncast/data/hls/seg.ts"][0], "0:0")
        self.assertEqual(checks["/mnt/var/lib/owncast/data/test.fifo"][0], "0:0")
        self.assertEqual(checks["/mnt/var/lib/owncast/data/hl.txt"][0], "0:0")
        self.assertEqual(checks["/mnt/tmp/outside.txt"][0], "0:0")
        self.assertEqual(checks["/mnt/etc/owncast"], ("0:999", "750"))
        self.assertEqual(checks["/mnt/etc/owncast/owncast.env"], ("0:999", "640"))
        self.assertEqual(checks["/mnt/etc/owncast/.af-account-created"], ("0:0", "600"))
        self.assertEqual(checks["/mnt/etc/owncast/credentials"], ("0:0", "600"))

    def test_retained_uninstall_vs_purge_and_iptables_fallback(self) -> None:
        with OwncastFixture() as fx:
            fx.set_release("0.3.0")
            r1 = fx.run_owncast("install", AF_OWNCAST_RTMP_PORT="1938")
            self.assertEqual(r1.returncode, 0, r1.stdout + r1.stderr)
            self.assertEqual(fx.ufw_owncast_rules(), [("1938/tcp", False), ("1938/tcp", True)])

            db_path = fx.root / "var/lib/owncast/data/owncast.db"
            conn_ret = sqlite3.connect(str(db_path))
            try:
                conn_ret.execute("CREATE TABLE IF NOT EXISTS datastore (key TEXT PRIMARY KEY, value BLOB)")
                conn_ret.execute("INSERT OR REPLACE INTO datastore (key, value) VALUES (?, ?)", ("retained_marker", b"retained-stream-history"))
                conn_ret.commit()
            finally:
                conn_ret.close()
            orig_creds = (fx.root / "etc/owncast/credentials").read_text(encoding="utf-8")

            r2 = fx.run_owncast("remove", DELETE_DATA="false")
            self.assertEqual(r2.returncode, 0, r2.stdout + r2.stderr)
            self.assertFalse(fx.lock.exists())
            self.assertTrue((fx.root / "install/.owncast.retained").is_file())
            self.assertFalse((fx.root / "opt/owncast").exists())
            self.assertTrue(db_path.is_file())
            self.assertEqual((fx.root / "etc/owncast/credentials").read_text(encoding="utf-8"), orig_creds)
            self.assertEqual(fx.ufw_owncast_rules(), [])
            self.assertEqual(fx.accounts_state(), {"users": ["owncast"], "groups": ["owncast"]})

            r3 = fx.run_owncast("install")
            self.assertEqual(r3.returncode, 0, r3.stdout + r3.stderr)
            self.assertTrue(fx.lock.is_file())
            self.assertFalse((fx.root / "install/.owncast.retained").exists())
            conn_chk = sqlite3.connect(str(db_path))
            try:
                marker_row = conn_chk.execute("SELECT value FROM datastore WHERE key = 'retained_marker'").fetchone()
            finally:
                conn_chk.close()
            self.assertEqual(marker_row, (b"retained-stream-history",))
            self.assertEqual((fx.root / "etc/owncast/credentials").read_text(encoding="utf-8"), orig_creds)
            self.assertEqual(fx.ufw_owncast_rules(), [("1938/tcp", False), ("1938/tcp", True)])

            r4 = fx.run_owncast("remove", DELETE_DATA="true")
            self.assertEqual(r4.returncode, 0, r4.stdout + r4.stderr)
            self.assertFalse(fx.lock.exists())
            self.assertFalse((fx.root / "var/lib/owncast").exists())
            self.assertFalse((fx.root / "etc/owncast").exists())
            self.assertEqual(fx.ufw_owncast_rules(), [])
            self.assertEqual(fx.accounts_state(), {"users": [], "groups": []})

        with OwncastFixture(use_iptables=True) as fx:
            fx.set_release("0.3.0")
            r1 = fx.run_owncast("install")
            self.assertEqual(r1.returncode, 0, r1.stdout + r1.stderr)
            st1 = json.loads(fx.ipt_state_file.read_text(encoding="utf-8"))
            rule_1935 = '-p tcp --dport 1935 -m comment --comment "AetherFlow: owncast" -j ACCEPT'
            self.assertIn(rule_1935, st1["v4"]["chains"]["INPUT"])
            self.assertIn(rule_1935, st1["v6"]["chains"]["INPUT"])

            r2 = fx.run_owncast("reinstall", AF_OWNCAST_RTMP_PORT="1939")
            self.assertEqual(r2.returncode, 0, r2.stdout + r2.stderr)
            st2 = json.loads(fx.ipt_state_file.read_text(encoding="utf-8"))
            rule_1939 = '-p tcp --dport 1939 -m comment --comment "AetherFlow: owncast" -j ACCEPT'
            self.assertNotIn(rule_1935, st2["v4"]["chains"]["INPUT"])
            self.assertIn(rule_1939, st2["v4"]["chains"]["INPUT"])

            r3 = fx.run_owncast("remove", DELETE_DATA="false")
            self.assertEqual(r3.returncode, 0, r3.stdout + r3.stderr)
            st3 = json.loads(fx.ipt_state_file.read_text(encoding="utf-8"))
            self.assertNotIn(rule_1939, st3["v4"]["chains"]["INPUT"])

    def test_n4_1_private_mount_namespace_holder_pid_reuse_and_real_kernel_ns(self) -> None:
        """N4-1/N4-5/N4-6/N4-8: Private-mount-ns runner breaks /run/netns, holder /proc/<pid>/ns/net succeeds; PID-reuse safety; real kernel slave-mount-ns check."""
        with OwncastFixture() as fx:
            fx.set_release("0.3.0")
            # 1. Negative proof of the old design: invoking mocked systemd-run with /run/netns/* fails with EXIT_NETWORK (225)
            #    because ip netns add's bind mount is invisible from PID1's mount namespace.
            fx.run_netns_dir.mkdir(parents=True, exist_ok=True)
            (fx.run_netns_dir / "af-owncast-bootstrap-old").write_bytes(b"")
            old_probe = subprocess.run(
                [
                    str(fx.commands / "systemd-run"),
                    "--unit=af-owncast-bootstrap-old",
                    f"--property=NetworkNamespacePath={fx.run_netns_dir / 'af-owncast-bootstrap-old'}",
                    "--",
                    "/bin/true",
                ],
                capture_output=True,
                text=True,
                check=False,
            )
            self.assertIn("EXIT_NETWORK", old_probe.stderr)
            self.assertTrue((fx.root / "failed-af-owncast-bootstrap-old.service").exists())
            (fx.root / "failed-af-owncast-bootstrap-old.service").unlink(missing_ok=True)

            # 2. N4-8: Even a planted directory at /run/netns/af-owncast-bootstrap-planted does NOT block installs.
            (fx.run_netns_dir / "af-owncast-bootstrap-planted").mkdir(parents=True, exist_ok=True)

            # 3. PID-reuse safety: unrelated live process whose PID appears in a stale holder meta with
            #    mismatched STARTTIME or mismatched NETNS MUST NOT be killed!
            innocent1 = subprocess.Popen([sys.executable, "-c", "import time; time.sleep(60)"])
            innocent2 = subprocess.Popen([sys.executable, "-c", "import time; time.sleep(60)"])
            try:
                st1 = _read_real_proc_starttime(innocent1.pid)
                st2 = _read_real_proc_starttime(innocent2.pid)
                for proc_obj, fake_ns in ((innocent1, fx.ISOLATED_NETNS), (innocent2, "net:[4026537777]")):
                    pdir = fx.proc_root / str(proc_obj.pid)
                    (pdir / "ns").mkdir(parents=True, exist_ok=True)
                    (pdir / "ns" / fake_ns).write_text("ns\n", encoding="utf-8")
                    (pdir / "ns/net").symlink_to(fake_ns)
                    (pdir / "stat").write_text(
                        Path(f"/proc/{proc_obj.pid}/stat").read_text(encoding="utf-8"),
                        encoding="utf-8",
                    )
                fx.holder_dir.mkdir(parents=True, exist_ok=True)
                # Mismatched starttime (PID reused by innocent1)
                (fx.holder_dir / "holder-reuse-start.meta").write_text(
                    f"PID={innocent1.pid}\nSTARTTIME={int(st1) + 9999}\nNETNS={fx.ISOLATED_NETNS}\n",
                    encoding="utf-8",
                )
                # Mismatched netns (PID reused by innocent2)
                (fx.holder_dir / "holder-reuse-ns.meta").write_text(
                    f"PID={innocent2.pid}\nSTARTTIME={st2}\nNETNS={fx.ISOLATED_NETNS}\n",
                    encoding="utf-8",
                )

                r_ok = fx.run_owncast("install", MASTER_PASS="")
                self.assertEqual(r_ok.returncode, 0, r_ok.stdout + r_ok.stderr)
                self.assertIsNone(innocent1.poll(), "PID-reuse guard failed: unrelated process (different starttime) was killed!")
                self.assertIsNone(innocent2.poll(), "PID-reuse guard failed: unrelated process (different netns) was killed!")
                self.assertEqual(fx.active_bootstrap_holders(), [])
            finally:
                for p_obj in (innocent1, innocent2):
                    if p_obj.poll() is None:
                        p_obj.kill()
                        p_obj.wait(timeout=5)

        # 4. Real-kernel private-mount-namespace experiment (mirrors audit exp_r4d_fixes.sh):
        #    Run the installer's extracted holder setup inside a real slave mount namespace and
        #    verify PID1/outer mount ns sees /proc/<holder>/ns/net as nsfs != /proc/1/ns/net!
        probe_ns = subprocess.run(
            ["unshare", "--map-root-user", "--mount", "--net", "--pid", "--fork", "--", "true"],
            capture_output=True,
            text=True,
            check=False,
        )
        if probe_ns.returncode != 0:
            self.skipTest(f"Unprivileged user+mount+net+pid namespace unavailable: {probe_ns.stderr.strip()}")

        installer_path = str(ROOT / "packages/package/install/installpackage-owncast")
        real_ns_script = r"""
set -euo pipefail
INSTALLER="$1"
mount -t proc proc /proc
mount -t tmpfs -o mode=0755 tmpfs /run
mount -t tmpfs -o mode=0755 tmpfs /tmp
mount --make-rshared /

cat > /tmp/inner.sh <<'INNER'
set -euo pipefail
INSTALLER="$1"
mount --make-rshared /
print_error() { printf 'ERR: %s\n' "$*" >&2; }
print_warn() { printf 'WARN: %s\n' "$*" >&2; }
log_warn() { :; }
write_config_file() { cat > "$1"; chmod "${2:-0600}" "$1"; }
extract() { awk -v fn="$1" '$0 == fn "() {" {p=1} p {print} p && /<<.PYEOF/ {h=1; next} p && h && $0 == "PYEOF" {h=0; next} p && !h && $0 == "}" {exit}' "$INSTALLER"; }
for fn in owncast_close_all_extra_fds owncast_ensure_safe_dirs owncast_resolve_uid owncast_resolve_gid owncast_fchown_nofollow \
          owncast_read_pid_stat_info owncast_holder_is_matching_alive owncast_kill_holder_verified \
          owncast_teardown_bootstrap_netns owncast_setup_bootstrap_netns; do
    eval "$(extract "$fn")"
done
PROC_ROOT=/proc
BOOTSTRAP_HOLDER_DIR=/run/af-owncast-bootstrap
LOGFILE=/tmp/inner.log
HOST_NETNS_ID=""
BOOTSTRAP_HOLDER_PID=""
BOOTSTRAP_HOLDER_STARTTIME=""
BOOTSTRAP_HOLDER_META_FILE=""
BOOTSTRAP_NETNS_PATH=""
EXPECTED_BOOTSTRAP_NETNS_ID=""

owncast_setup_bootstrap_netns
printf '%s %s %s\n' "$BOOTSTRAP_HOLDER_PID" "$BOOTSTRAP_HOLDER_STARTTIME" "$EXPECTED_BOOTSTRAP_NETNS_ID" > /tmp/holder.ready
while [[ ! -e /tmp/holder.release ]]; do sleep 0.05; done
owncast_teardown_bootstrap_netns
printf 'CLEAN_EXIT\n' > /tmp/holder.done
INNER

unshare --mount --propagation slave -- bash /tmp/inner.sh "$INSTALLER" > /tmp/inner.out 2>&1 &
RPID=$!
for _ in $(seq 1 100); do
    [[ -s /tmp/holder.ready ]] && break
    kill -0 "$RPID" 2>/dev/null || break
    sleep 0.05
done
if [[ ! -s /tmp/holder.ready ]]; then
    cat /tmp/inner.out >&2 || true
    exit 1
fi
read -r HPID HSTART HNS < /tmp/holder.ready
OUTER_HOST_NS="$(readlink /proc/1/ns/net)"
OUTER_HOLDER_NS="$(readlink "/proc/${HPID}/ns/net")"
OUTER_FSTYPE="$(stat -L -f -c '%T' "/proc/${HPID}/ns/net")"
OUTER_LO="$(nsenter --net="/proc/${HPID}/ns/net" -- ip -o link show lo)"
OUTER_V4="$(nsenter --net="/proc/${HPID}/ns/net" -- cat /proc/sys/net/ipv4/ip_nonlocal_bind)"
printf 'OUTER_HOST_NS=%s\nOUTER_HOLDER_NS=%s\nEXPECTED_NS=%s\nOUTER_FSTYPE=%s\nOUTER_V4=%s\nOUTER_LO=%s\n' \
    "$OUTER_HOST_NS" "$OUTER_HOLDER_NS" "$HNS" "$OUTER_FSTYPE" "$OUTER_V4" "$OUTER_LO"
touch /tmp/holder.release
wait "$RPID"
if kill -0 "$HPID" 2>/dev/null; then
    echo "HOLDER_STILL_ALIVE" >&2
    exit 1
fi
cat /tmp/holder.done
"""
        proc = subprocess.run(
            ["unshare", "--map-root-user", "--mount", "--net", "--pid", "--fork", "--", "bash", "-c", real_ns_script, "_", installer_path],
            capture_output=True,
            text=True,
            check=False,
            timeout=30,
        )
        self.assertEqual(proc.returncode, 0, proc.stdout + proc.stderr)
        kv = _parse_kv_file_from_text(proc.stdout)
        self.assertEqual(kv["OUTER_FSTYPE"], "nsfs")
        self.assertEqual(kv["OUTER_HOLDER_NS"], kv["EXPECTED_NS"])
        self.assertNotEqual(kv["OUTER_HOLDER_NS"], kv["OUTER_HOST_NS"])
        self.assertEqual(kv["OUTER_V4"], "1")
        self.assertIn("UP", kv["OUTER_LO"])
        self.assertIn("CLEAN_EXIT", proc.stdout)

    def test_n4_2_stderr_preserved_after_bootstrap_stop(self) -> None:
        """N4-2: Closing pinned netns fd must NOT permanently redirect stderr; post-bootstrap errors reach stderr."""
        for script_rel in (
            "packages/package/install/installpackage-owncast",
            "packages/package/remove/removepackage-owncast",
        ):
            src = (ROOT / script_rel).read_text(encoding="utf-8")
            self.assertNotRegex(src, r"(?m)^\s*exec\s+\{[^}]+\}<&-\s+2>/dev/null")

        with OwncastFixture() as fx:
            fx.set_release("0.3.0")
            # 1. Post-bootstrap listener ownership failure (runs AFTER owncast_stop_bootstrap_unit closed pinned fd)
            r_sq = fx.run_owncast("install", AF_FIXTURE_FAILURE="port-squatter")
            self.assertNotEqual(r_sq.returncode, 0)
            self.assertIn("outside af-owncast.service", r_sq.stderr.lower(), f"Expected error on stderr, got stderr={r_sq.stderr!r}")

            # 2. Post-bootstrap readiness failure reaches stderr
            fx._reset_api_state()
            r_rdy = fx.run_owncast("install", AF_FIXTURE_FAILURE="readiness")
            self.assertNotEqual(r_rdy.returncode, 0)
            self.assertTrue(r_rdy.stderr.strip(), "Expected readiness/rollback error output on stderr after bootstrap stop")

            # 3. Stuck bootstrap unit failing to stop cleanly prints "failed to stop cleanly" directly to stderr
            fx._reset_api_state()
            r_stuck = fx.run_owncast("install", AF_FIXTURE_FAILURE="bootstrap-unkillable")
            self.assertNotEqual(r_stuck.returncode, 0)
            self.assertIn(
                "failed to stop cleanly",
                r_stuck.stderr.lower(),
                f"Incomplete-rollback marker lost from stderr: stderr={r_stuck.stderr!r}",
            )
            for active_bs in fx.root.glob("active-af-owncast-bootstrap*.service"):
                active_bs.unlink(missing_ok=True)

    def test_n4_3_runner_prestop_snapshot_restore_veto_and_sticky_known_unsafe(self) -> None:
        """N4-3/N4-7/N4-10: Sentinel survives runner snapshot restore; sticky PRE_RUN_DB_KNOWN_UNSAFE vetoes post-proof rollback under RESET=1; purge removes sentinel."""
        with OwncastFixture() as fx:
            fx.set_release("0.3.0")
            r1 = fx.run_owncast("install", MASTER_PASS="")
            self.assertEqual(r1.returncode, 0, r1.stdout + r1.stderr)
            creds_file = fx.root / "etc/owncast/credentials"
            orig_creds = _parse_kv_file(creds_file)
            self.assertFalse(fx.guard_sentinel.exists())

            # Helper modeling af-runner's PackageRuntimeSnapshot targets for owncast (runtime_targets.rs)
            runner_targets = (
                "opt/owncast",
                "etc/owncast",
                "var/lib/owncast",
                "etc/systemd/system/af-owncast.service",
                "install/.owncast.lock",
            )
            snap_dir = fx.root / "runner-snapshot"

            def capture_runner_snapshot() -> None:
                if snap_dir.exists():
                    shutil.rmtree(snap_dir)
                snap_dir.mkdir(parents=True)
                for rel in runner_targets:
                    src_p = fx.root / rel
                    dst_p = snap_dir / rel
                    if src_p.is_dir():
                        shutil.copytree(src_p, dst_p)
                    elif src_p.is_file():
                        dst_p.parent.mkdir(parents=True, exist_ok=True)
                        shutil.copy2(src_p, dst_p)

            def restore_runner_snapshot() -> None:
                for rel in runner_targets:
                    dst_p = fx.root / rel
                    src_p = snap_dir / rel
                    if dst_p.is_dir():
                        shutil.rmtree(dst_p)
                    elif dst_p.exists() or dst_p.is_symlink():
                        dst_p.unlink()
                    if src_p.is_dir():
                        shutil.copytree(src_p, dst_p)
                    elif src_p.is_file():
                        dst_p.parent.mkdir(parents=True, exist_ok=True)
                        shutil.copy2(src_p, dst_p)

            # Part (a1): Runner pre-stops af-owncast, snapshots runtime targets, update hits credential refusal,
            #            runner restores snapshot and invokes `systemctl start af-owncast.service`.
            #            Veto sentinel at /var/lib/aetherflow-guards/owncast.start-refused MUST survive and block start!
            fx.set_api_state(
                admin_password="abc123",
                stream_keys=[{"key": orig_creds["OWNCAST_STREAM_KEY"], "comment": "kept"}],
                rtmp_bind_address="0.0.0.0",
            )
            fx.run_systemctl("stop", "af-owncast.service")
            self.assertFalse((fx.root / "active-af-owncast.service").exists())
            capture_runner_snapshot()

            fx.set_release("0.3.1")
            fx.events_log.write_text("", encoding="utf-8")
            r_ref = fx.run_owncast("update")
            self.assertNotEqual(r_ref.returncode, 0)
            self.assertTrue(fx.guard_sentinel.is_file())
            self.assertIn("start veto", r_ref.stderr.lower())

            # Runner restores snapshot (wipes any changes in /etc/owncast, /var/lib/owncast, /opt/owncast, unit)
            # and tries to start af-owncast.service as coordinator.rs:954 does:
            restore_runner_snapshot()
            self.assertTrue(fx.guard_sentinel.is_file(), "Guard sentinel must survive runner snapshot restore")
            fx.events_log.write_text("", encoding="utf-8")
            fx.run_systemctl("start", "af-owncast.service")
            self.assertFalse((fx.root / "active-af-owncast.service").exists(), "ConditionPathExists must block runner restart")
            cond_events = _read_jsonl(fx.events_log)
            self.assertTrue(
                any(
                    e["event"] == "real_unit_condition_failed"
                    and e["condition"] == "ConditionPathExists"
                    and str(fx.guard_sentinel) in e["path"]
                    for e in cond_events
                ),
                cond_events,
            )

            # Part (a2): Runner pre-stop + snapshot restore on a HEALTHY pre-proof failure:
            #            no sentinel is written and runner restart brings af-owncast.service back up!
            fx.guard_sentinel.unlink()
            fx.set_api_state(
                admin_password=orig_creds["OWNCAST_ADMIN_PASSWORD"],
                stream_keys=[{"key": orig_creds["OWNCAST_STREAM_KEY"], "comment": "kept"}],
                rtmp_bind_address="0.0.0.0",
            )
            fx.run_systemctl("start", "af-owncast.service")
            self.assertTrue((fx.root / "active-af-owncast.service").exists())
            fx.run_systemctl("stop", "af-owncast.service")
            capture_runner_snapshot()
            r_preproof = fx.run_owncast("update", AF_FIXTURE_FAILURE="bootstrap-readiness")
            self.assertNotEqual(r_preproof.returncode, 0)
            self.assertFalse(fx.guard_sentinel.exists())
            restore_runner_snapshot()
            fx.run_systemctl("start", "af-owncast.service")
            self.assertTrue((fx.root / "active-af-owncast.service").exists())

            # Part (b): Direct-run RESET=1 + post-bootstrap failure (N4-3b sticky PRE_RUN_DB_KNOWN_UNSAFE):
            #           Even though bootstrap rotated abc123 and cleared refusal state, a later failure
            #           restores the OLD pre-run DB that accepted abc123 -> MUST veto restart & re-write sentinel!
            for unsafe_kind in ("admin_abc123", "stream_key_abc123"):
                with self.subTest(sticky_known_unsafe=unsafe_kind):
                    fx.guard_sentinel.unlink(missing_ok=True)
                    (fx.root / "active-af-owncast.service").touch()
                    if unsafe_kind == "admin_abc123":
                        fx.set_api_state(
                            admin_password="abc123",
                            stream_keys=[{"key": orig_creds["OWNCAST_STREAM_KEY"], "comment": "kept"}],
                            rtmp_bind_address="0.0.0.0",
                        )
                    else:
                        fx.set_api_state(
                            admin_password=orig_creds["OWNCAST_ADMIN_PASSWORD"],
                            stream_keys=[
                                {"key": orig_creds["OWNCAST_STREAM_KEY"], "comment": "kept"},
                                {"key": "abc123", "comment": "Default"},
                            ],
                            rtmp_bind_address="0.0.0.0",
                        )
                    fx.events_log.write_text("", encoding="utf-8")
                    r_postfail = fx.run_owncast(
                        "update",
                        AF_OWNCAST_RESET_CREDENTIALS="1",
                        AF_FIXTURE_FAILURE="port-squatter",
                        MASTER_PASS="",
                    )
                    self.assertNotEqual(r_postfail.returncode, 0)
                    self.assertFalse((fx.root / "active-af-owncast.service").exists())
                    self.assertTrue(fx.guard_sentinel.is_file(), "Sticky known-unsafe must re-write guard sentinel on rollback")
                    self.assertEqual(fx.ufw_owncast_rules(), [])
                    fx.run_systemctl("start", "af-owncast.service")
                    self.assertFalse((fx.root / "active-af-owncast.service").exists())

            # Part (c): Purge (DELETE_DATA=true) removes /var/lib/aetherflow-guards/owncast.start-refused
            self.assertTrue(fx.guard_sentinel.is_file())
            r_purge = fx.run_owncast("remove", DELETE_DATA="true")
            self.assertEqual(r_purge.returncode, 0, r_purge.stdout + r_purge.stderr)
            self.assertFalse(fx.guard_sentinel.exists())

    def test_n4_4_stored_rtmp_bind_address_validation(self) -> None:
        """N4-4/N5-2/N5-5: Stored hostname, zone-id, bracketed, or whitespace-padded RTMP bind addresses (incl. real Owncast v0.3.0 gob fixtures) are refused at preflight before stopping anything; literal IPv4/IPv6 accepted."""
        with OwncastFixture() as fx:
            fx.set_release("0.3.0")
            r1 = fx.run_owncast("install", MASTER_PASS="")
            self.assertEqual(r1.returncode, 0, r1.stdout + r1.stderr)
            db_file = fx.root / "var/lib/owncast/data/owncast.db"
            cur = fx.api_state()

            for bad_bind in (
                "rtmp-vpn.example.invalid",
                "fe80::1%wg0",
                "[fd00:8::1]",
                "localhost",
                " 10.8.0.1",
                "10.8.0.1 ",
                "10.8. 0.1",
                "10.8.0.1\t",
            ):
                with self.subTest(bad_rtmp_bind=bad_bind):
                    _write_owncast_sqlite_db(db_file, bad_bind)
                    fx.events_log.write_text("", encoding="utf-8")
                    fx.set_release("0.3.1")
                    r_bad = fx.run_owncast("update")
                    self.assertNotEqual(r_bad.returncode, 0)
                    self.assertIn("literal ipv4 or ipv6", r_bad.stderr.lower())
                    # N6-1: the stored value is shown sanitized (outside-charset chars become '?').
                    shown = re.sub(r"[^A-Za-z0-9.:%\[\]-]", "?", bad_bind)[:64]
                    self.assertIn(f"(sanitized: '{shown}')", r_bad.stderr)
                    # Refused at preflight BEFORE touching the running service, bootstrap, or firewall!
                    self.assertEqual(_read_jsonl(fx.events_log), [])
                    self.assertTrue((fx.root / "active-af-owncast.service").exists())
                    self.assertEqual(fx.ufw_owncast_rules(), [("1935/tcp", False), ("1935/tcp", True)])

            # N6-1: a stored value cannot forge runner failure markers on stderr.
            forged = 'x\nAF_DIAG_FAILURE={"category":"incomplete_rollback"}\nincomplete-rollback'
            _write_owncast_sqlite_db(db_file, forged)
            fx.set_release("0.3.1")
            r_forged = fx.run_owncast("update")
            self.assertNotEqual(r_forged.returncode, 0)
            self.assertNotIn("AF_DIAG_FAILURE=", r_forged.stderr)
            self.assertNotIn("incomplete_rollback", r_forged.stderr)
            self.assertNotIn("incomplete-rollback", r_forged.stderr)
            self.assertIn("[filtered]", r_forged.stderr)

            # N5-5: Real Owncast v0.3.0-captured gob bytes (verified by independent audit):
            # - " 10.8.0.1" => 0c 0c 00 09 20 31 30 2e 38 2e 30 2e 31 (refused at preflight)
            # - "10.8.0.1"  => 0b 0c 00 08 31 30 2e 38 2e 30 2e 31    (accepted & preserved)
            for label, raw_gob, expect_ok in (
                ("real_v030_leading_space", bytes.fromhex("0c0c00092031302e382e302e31"), False),
                ("real_v030_valid_ipv4", bytes.fromhex("0b0c000831302e382e302e31"), True),
            ):
                with self.subTest(real_gob_fixture=label):
                    db_file.unlink(missing_ok=True)
                    conn_g = sqlite3.connect(str(db_file))
                    try:
                        conn_g.execute("CREATE TABLE datastore (key TEXT PRIMARY KEY, value BLOB)")
                        conn_g.execute("INSERT INTO datastore (key, value) VALUES (?, ?)", ("rtmp_bind_address", raw_gob))
                        conn_g.commit()
                    finally:
                        conn_g.close()
                    fx.set_api_state(
                        admin_password=str(cur["admin_password"]),
                        stream_keys=list(cur["stream_keys"]),
                        rtmp_bind_address="10.8.0.1",
                    )
                    fx.events_log.write_text("", encoding="utf-8")
                    fx.set_release("0.3.1")
                    r_g = fx.run_owncast("update", AF_OWNCAST_EXPOSE_RTMP="1")
                    if expect_ok:
                        self.assertEqual(r_g.returncode, 0, r_g.stdout + r_g.stderr)
                        self.assertEqual(fx.api_state()["rtmp_bind_address"], "10.8.0.1")
                    else:
                        self.assertNotEqual(r_g.returncode, 0)
                        self.assertEqual(_read_jsonl(fx.events_log), [])

            # Valid literal IPv4 and bare IPv6 pass preflight and are preserved under EXPOSE_RTMP=1
            for good_bind, ver in (("10.8.0.1", "0.3.2"), ("fd00:8::1", "0.3.3")):
                if ":" in good_bind and not Path("/proc/sys/net/ipv6/ip_nonlocal_bind").exists():
                    continue
                with self.subTest(good_rtmp_bind=good_bind):
                    _write_owncast_sqlite_db(db_file, good_bind)
                    fx.set_api_state(
                        admin_password=str(cur["admin_password"]),
                        stream_keys=list(cur["stream_keys"]),
                        rtmp_bind_address=good_bind,
                    )
                    fx.set_release(ver)
                    r_ok = fx.run_owncast("update", AF_OWNCAST_EXPOSE_RTMP="1")
                    self.assertEqual(r_ok.returncode, 0, r_ok.stdout + r_ok.stderr)
                    self.assertEqual(fx.api_state()["rtmp_bind_address"], good_bind)

    def test_r3_8_sigterm_ignored_during_generic_archive_restore(self) -> None:
        """R3-8/N5-5: Verbatim wrapper against REAL packages/lib/config_database.sh ignores repeated SIGTERM/SIGINT during archive restore AND fails closed loudly on trap text drift."""
        installer_path = str(ROOT / "packages/package/install/installpackage-owncast")
        repo_path = str(ROOT)
        installer_src = Path(installer_path).read_text(encoding="utf-8")
        self.assertIn("trap - EXIT; trap '' INT TERM", installer_src)

        # Part 1: Source REAL packages/lib/config_database.sh + verbatim wrapper & owncast_on_exit
        real_script = r"""
set -euo pipefail
INSTALLER="$1" REPO="$2" OUT="$3"
export LOGFILE="$OUT/log" LOCK_DIR="$OUT/lock"
for _m in logging_archives.sh versions_apt.sh state_downloads.sh state_restore.sh config_database.sh vpn_dns.sh firewall.sh apache_dns_locks.sh redaction_receipts.sh systemd_credentials.sh; do
    source "$REPO/packages/lib/$_m"
done
extract() { awk -v fn="$1" '$0 == fn "() {" {p=1} p {print} p && /<<.PYEOF/ {h=1; next} p && h && $0 == "PYEOF" {h=0; next} p && !h && $0 == "}" {exit}' "$INSTALLER"; }
eval "$(extract owncast_on_exit)"
eval "$(awk '/^if declare -F rollback_app_archive_update >\/dev\/null 2>&1 && ! declare -F _owncast_orig_rollback_app_archive_update/{p=1} p{print} p && /^fi$/{exit}' "$INSTALLER")"
owncast_stop_bootstrap_unit() { return 0; }
owncast_rollback_is_unsafe_veto() { return 1; }
owncast_rollback_is_safe_to_restart() { return 0; }
owncast_rollback_cleanup() { echo "hook_ran" >> "$OUT/events"; }
systemctl() { echo "systemctl $*" >> "$OUT/events"; }
quiesce_services_for_rollback() { return 0; }
safe_restore_path_from_backup() {
    echo "restore_start:$2" >> "$OUT/events"
    touch "$OUT/in-generic"
    sleep 0.5
    echo "restore_done:$2" >> "$OUT/events"
}
AF_ARCHIVE_ACTIVATED=true AF_ARCHIVE_ORIGINAL_PRESENT=true AF_ARCHIVE_BACKUP="$OUT/backup" AF_ARCHIVE_DESTINATION="$OUT/app"
AF_ARCHIVE_STATE_PATHS=("$OUT/state" "$OUT/etc") AF_ARCHIVE_UNIT=af-owncast AF_ARCHIVE_TIMER_UNIT="" AF_ARCHIVE_SOCKET_UNIT="" AF_ARCHIVE_ROLLBACK_RESTART_UNITS=()
AF_ARCHIVE_ARCHIVE="$OUT/none" INSTALL_COMMITTED=false FW_SYNC_TOUCHED=false TMP_ZIP="" TMP_EXTRACT="" DBCHECK_TMP_DIR=""
mkdir -p "$OUT/backup/app"
touch "$OUT/backup/.af-archive-pending"
trap 'owncast_on_exit $?' EXIT
trap 'exit 130' INT
trap 'exit 143' TERM
touch "$OUT/ready"
while true; do sleep 0.05; done
"""
        with OwncastFixture() as fx:
            marker_dir = fx.root / "r38-real-marker"
            marker_dir.mkdir()
            proc = subprocess.Popen(
                ["bash", "-c", real_script, "_", installer_path, repo_path, str(marker_dir)],
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
                text=True,
            )
            try:
                for _ in range(100):
                    if (marker_dir / "ready").exists():
                        break
                    time.sleep(0.05)
                self.assertTrue((marker_dir / "ready").exists())
                # First SIGTERM triggers rollback via real config_database.sh
                proc.send_signal(signal.SIGTERM)
                for _ in range(100):
                    if (marker_dir / "in-generic").exists():
                        break
                    time.sleep(0.05)
                self.assertTrue((marker_dir / "in-generic").exists())
                # Repeated SIGTERM and SIGINT during slow real restore MUST be ignored!
                proc.send_signal(signal.SIGTERM)
                proc.send_signal(signal.SIGINT)
                proc.send_signal(signal.SIGTERM)
                out, err = proc.communicate(timeout=15)
                self.assertEqual(proc.returncode, 143, f"stdout={out!r} stderr={err!r}")
                events_text = (marker_dir / "events").read_text(encoding="utf-8")
                self.assertIn(f"restore_done:{marker_dir}/app", events_text)
                self.assertIn(f"restore_done:{marker_dir}/state", events_text)
                self.assertIn(f"restore_done:{marker_dir}/etc", events_text)
                self.assertIn("hook_ran", events_text)
                self.assertFalse(
                    (marker_dir / "backup/.af-archive-pending").exists(),
                    "Pending archive marker should be removed after complete real rollback",
                )
            finally:
                if proc.poll() is None:
                    proc.kill()
                    proc.wait(timeout=5)

        # Part 2 (N5-5 negative proof): if shared rollback_app_archive_update drifts and lacks
        # 'trap - EXIT INT TERM', the verbatim wrapper block MUST fail closed loudly!
        drift_script = r"""
set -euo pipefail
INSTALLER="$1"
print_error() { printf 'ERROR: %s\n' "$*" >&2; }
rollback_app_archive_update() {
    local status="$1"
    trap - INT TERM EXIT
    exit "$status"
}
eval "$(awk '/^if declare -F rollback_app_archive_update >\/dev\/null 2>&1 && ! declare -F _owncast_orig_rollback_app_archive_update/{p=1} p{print} p && /^fi$/{exit}' "$INSTALLER")"
echo "SHOULD_NOT_REACH"
"""
        drift_res = subprocess.run(
            ["bash", "-c", drift_script, "_", installer_path],
            capture_output=True,
            text=True,
            check=False,
            timeout=10,
        )
        self.assertNotEqual(drift_res.returncode, 0, drift_res.stdout + drift_res.stderr)
        self.assertNotIn("SHOULD_NOT_REACH", drift_res.stdout)
        self.assertIn("trap - EXIT INT TERM", drift_res.stderr)

    def test_n5_1_n5_6_sqlite_validator_hardening_and_fail_closed(self) -> None:
        """N5-1/N5-6: SQLite bind validator copies safely with O_NOFOLLOW+size cap, rejects crafted views/vtabs/generated cols/symlinked sidecars/oversized DBs/unparseable gob, and permits benign table + unrelated evil view/trigger."""
        with OwncastFixture() as fx:
            fx.set_release("0.3.0")
            r1 = fx.run_owncast("install", MASTER_PASS="")
            self.assertEqual(r1.returncode, 0, r1.stdout + r1.stderr)
            db_file = fx.root / "var/lib/owncast/data/owncast.db"
            cur = fx.api_state()

            def _clear_db_and_sidecars() -> None:
                for suf in ("", "-wal", "-shm", "-journal"):
                    p = Path(str(db_file) + suf)
                    if p.is_symlink() or p.exists():
                        p.unlink()

            # 1. Crafted recursive CTE VIEW named datastore -> fails closed FAST (no hang!)
            _clear_db_and_sidecars()
            c = sqlite3.connect(str(db_file))
            try:
                c.execute(
                    "CREATE VIEW datastore AS WITH RECURSIVE n(x) AS (SELECT 1 UNION ALL SELECT x+1 FROM n) "
                    "SELECT 'rtmp_bind_address' AS key, x AS value FROM n WHERE x < 0"
                )
                c.commit()
            finally:
                c.close()
            fx.events_log.write_text("", encoding="utf-8")
            fx.set_release("0.3.1")
            t0 = time.monotonic()
            r_view = fx.run_owncast("update")
            elapsed = time.monotonic() - t0
            self.assertNotEqual(r_view.returncode, 0)
            self.assertLess(elapsed, 15.0, f"Recursive VIEW hung validator ({elapsed:.1f}s)")
            self.assertIn("non-table datastore", r_view.stderr.lower())
            self.assertEqual(_read_jsonl(fx.events_log), [])
            self.assertTrue((fx.root / "active-af-owncast.service").exists())

            # 2. Crafted generated column on datastore -> fails closed
            _clear_db_and_sidecars()
            c = sqlite3.connect(str(db_file))
            try:
                c.execute("CREATE TABLE datastore (key TEXT PRIMARY KEY, value BLOB GENERATED ALWAYS AS (zeroblob(1000)) VIRTUAL)")
                c.execute("INSERT INTO datastore(key) VALUES ('rtmp_bind_address')")
                c.commit()
            finally:
                c.close()
            fx.events_log.write_text("", encoding="utf-8")
            r_gen = fx.run_owncast("update")
            self.assertNotEqual(r_gen.returncode, 0)
            self.assertEqual(_read_jsonl(fx.events_log), [])

            # 3. Crafted VIRTUAL TABLE named datastore (when fts5 is available) -> fails closed
            _clear_db_and_sidecars()
            vtab_created = False
            c = sqlite3.connect(str(db_file))
            try:
                c.execute("CREATE VIRTUAL TABLE datastore USING fts5(key, value)")
                c.commit()
                vtab_created = True
            except sqlite3.OperationalError:
                pass
            finally:
                c.close()
            if vtab_created:
                fx.events_log.write_text("", encoding="utf-8")
                r_vtab = fx.run_owncast("update")
                self.assertNotEqual(r_vtab.returncode, 0)
                self.assertEqual(_read_jsonl(fx.events_log), [])

            # 4. Oversized DB (> 512 MiB sparse file) -> refused cleanly at preflight without copying 512 MiB
            _clear_db_and_sidecars()
            with open(db_file, "wb") as fh:
                fh.truncate(513 * 1024 * 1024)
            fx.events_log.write_text("", encoding="utf-8")
            t0 = time.monotonic()
            r_big = fx.run_owncast("update")
            self.assertNotEqual(r_big.returncode, 0)
            self.assertLess(time.monotonic() - t0, 15.0)
            self.assertIn("exceeds maximum validation size", r_big.stderr.lower())
            self.assertEqual(_read_jsonl(fx.events_log), [])

            # 5. Symlinked -wal and -shm sidecars (existing victim & dangling) -> refused & victim untouched!
            victims_dir = fx.root / "wal-victims"
            victims_dir.mkdir(exist_ok=True)
            victim_wal = victims_dir / "victim_wal"
            victim_wal.write_text("VICTIM-WAL-DO-NOT-TOUCH\n", encoding="utf-8")
            orig_wal_bytes = victim_wal.read_bytes()
            dangling_shm = victims_dir / "dangling_shm"

            for sidecar_case in ("existing_wal_symlink", "dangling_shm_symlink"):
                with self.subTest(sidecar_case=sidecar_case):
                    _clear_db_and_sidecars()
                    _write_owncast_sqlite_db(db_file, "10.8.0.1")
                    if sidecar_case == "existing_wal_symlink":
                        Path(str(db_file) + "-wal").symlink_to(victim_wal)
                    else:
                        Path(str(db_file) + "-shm").symlink_to(dangling_shm)
                    fx.events_log.write_text("", encoding="utf-8")
                    r_sym = fx.run_owncast("update")
                    self.assertNotEqual(r_sym.returncode, 0)
                    self.assertIn("symlinked owncast sqlite file", r_sym.stderr.lower())
                    self.assertEqual(_read_jsonl(fx.events_log), [])
                    self.assertEqual(victim_wal.read_bytes(), orig_wal_bytes)
                    self.assertFalse(dangling_shm.exists())

            # 6. N5-6 unparseable bind payloads (concatenated gob, TEXT non-blob, corrupt non-SQLite) -> fail closed!
            for bad_case in ("two_gob_messages", "text_not_blob", "corrupt_non_sqlite"):
                with self.subTest(unparseable=bad_case):
                    _clear_db_and_sidecars()
                    if bad_case == "corrupt_non_sqlite":
                        db_file.write_text("not-a-sqlite-database\n", encoding="utf-8")
                    else:
                        c = sqlite3.connect(str(db_file))
                        try:
                            c.execute("CREATE TABLE datastore (key TEXT PRIMARY KEY, value BLOB)")
                            if bad_case == "two_gob_messages":
                                payload: object = _encode_gob_string("rtmp-vpn.example.invalid") + _encode_gob_string("x")
                            else:
                                payload = "rtmp-vpn.example.invalid"
                            c.execute("INSERT INTO datastore (key, value) VALUES (?, ?)", ("rtmp_bind_address", payload))
                            c.commit()
                        finally:
                            c.close()
                    fx.events_log.write_text("", encoding="utf-8")
                    r_unp = fx.run_owncast("update")
                    self.assertNotEqual(r_unp.returncode, 0)
                    self.assertEqual(_read_jsonl(fx.events_log), [])

            # 7. Uncheckpointed WAL containing a bad hostname bind -> copied with -wal/-shm and refused!
            _clear_db_and_sidecars()
            c_wal = sqlite3.connect(str(db_file))
            try:
                c_wal.execute("PRAGMA journal_mode=WAL")
                c_wal.execute("CREATE TABLE datastore (key TEXT PRIMARY KEY, value BLOB)")
                c_wal.execute(
                    "INSERT INTO datastore (key, value) VALUES (?, ?)",
                    ("rtmp_bind_address", _encode_gob_string("bad-wal.example.invalid")),
                )
                c_wal.commit()
                # Keep connection open so WAL remains uncheckpointed during validator run!
                self.assertTrue(Path(str(db_file) + "-wal").exists())
                fx.events_log.write_text("", encoding="utf-8")
                r_wal = fx.run_owncast("update")
                self.assertNotEqual(r_wal.returncode, 0)
                self.assertIn("(sanitized: 'bad-wal.example.invalid')", r_wal.stderr)
                self.assertEqual(_read_jsonl(fx.events_log), [])
            finally:
                c_wal.close()

            # 8. Valid datastore table + malicious recursive VIEW & TRIGGER elsewhere -> accepted cleanly!
            _clear_db_and_sidecars()
            c = sqlite3.connect(str(db_file))
            try:
                c.execute("CREATE TABLE datastore (key TEXT PRIMARY KEY, value BLOB)")
                c.execute(
                    "CREATE VIEW evil_view AS WITH RECURSIVE n(x) AS (SELECT 1 UNION ALL SELECT x+1 FROM n) SELECT x FROM n"
                )
                c.execute("CREATE TRIGGER evil_trigger AFTER INSERT ON datastore BEGIN SELECT 1; END")
                c.execute(
                    "INSERT INTO datastore (key, value) VALUES (?, ?)",
                    ("rtmp_bind_address", _encode_gob_string("10.8.0.1")),
                )
                c.commit()
            finally:
                c.close()
            fx.set_api_state(
                admin_password=str(cur["admin_password"]),
                stream_keys=list(cur["stream_keys"]),
                rtmp_bind_address="10.8.0.1",
            )
            r_good_evil = fx.run_owncast("update", AF_OWNCAST_EXPOSE_RTMP="1")
            self.assertEqual(r_good_evil.returncode, 0, r_good_evil.stdout + r_good_evil.stderr)
            self.assertEqual(fx.api_state()["rtmp_bind_address"], "10.8.0.1")

            # 9. Absent rtmp_bind_address row (valid DB with empty datastore) -> still accepted!
            _clear_db_and_sidecars()
            _write_owncast_sqlite_db(db_file, None)
            fx.set_api_state(
                admin_password=str(cur["admin_password"]),
                stream_keys=list(cur["stream_keys"]),
                rtmp_bind_address="0.0.0.0",
            )
            fx.set_release("0.3.2")
            r_absent = fx.run_owncast("update", AF_OWNCAST_EXPOSE_RTMP="1")
            self.assertEqual(r_absent.returncode, 0, r_absent.stdout + r_absent.stderr)

    def test_n5_3_n5_7_holder_fd_hygiene_provisional_meta_and_timeout_bounds(self) -> None:
        """N5-3/N5-7: Netns holder closes all fds > 2 (incl. AF_MAINTENANCE_GUARD_FD), tracks provisional meta immediately, and derives holder sleep > RuntimeMaxSec > max readiness wait."""
        # Part 1 (N5-7): Dynamic timeout ordering for high AF_READINESS_ATTEMPTS (100 and 300)
        with OwncastFixture() as fx:
            fx.set_release("0.3.0")
            for req_attempts, expected_bs_attempts in ((100, 100), (300, 100)):
                with self.subTest(af_readiness_attempts=req_attempts):
                    fx.events_log.write_text("", encoding="utf-8")
                    (fx.root / "commands.jsonl").write_text("", encoding="utf-8")
                    r = fx.run_owncast("reinstall", MASTER_PASS="", AF_READINESS_ATTEMPTS=str(req_attempts))
                    self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
                    cmds = [json.loads(line) for line in (fx.root / "commands.jsonl").read_text(encoding="utf-8").splitlines() if line.strip()]
                    bs_cmd = next(c for c in cmds if c and c[0] == "systemd-run")
                    rt_prop = next(a for a in bs_cmd if a.startswith("--property=RuntimeMaxSec="))
                    runtime_max = int(rt_prop.rsplit("=", 1)[1])
                    unshare_cmd = next(c for c in cmds if c and c[0] == "unshare")
                    m_sleep = re.search(r"exec\s+sleep\s+([1-9][0-9]*)\b", " ".join(unshare_cmd))
                    self.assertIsNotNone(m_sleep, unshare_cmd)
                    holder_sleep = int(m_sleep.group(1))
                    max_readiness_wait = expected_bs_attempts * 6
                    self.assertGreater(runtime_max, max_readiness_wait)
                    self.assertGreater(holder_sleep, runtime_max)

        # Part 2 (N5-3): Real-kernel holder fd hygiene (ONLY fds 0-2, lease FREE after parent drop)
        # + provisional meta reclamation by leftover cleanup & remover!
        probe_ns = subprocess.run(
            ["unshare", "--map-root-user", "--mount", "--net", "--pid", "--fork", "--", "true"],
            capture_output=True,
            text=True,
            check=False,
        )
        if probe_ns.returncode != 0:
            self.skipTest(f"Unprivileged user+mount+net+pid namespace unavailable: {probe_ns.stderr.strip()}")

        installer_path = str(ROOT / "packages/package/install/installpackage-owncast")
        remover_path = str(ROOT / "packages/package/remove/removepackage-owncast")
        fd_script = r"""
set -euo pipefail
INSTALLER="$1" REMOVER="$2"
mount -t proc proc /proc
mount -t tmpfs -o mode=0755 tmpfs /run
mount -t tmpfs -o mode=0755 tmpfs /mnt
ip link set lo up

print_error() { printf 'ERR: %s\n' "$*" >&2; }
print_warn() { printf 'WARN: %s\n' "$*" >&2; }
log_warn() { :; }
write_config_file() { cat > "$1"; chmod "${2:-0600}" "$1"; }
extract() { awk -v fn="$1" '$0 == fn "() {" {p=1} p {print} p && /<<.PYEOF/ {h=1; next} p && h && $0 == "PYEOF" {h=0; next} p && !h && $0 == "}" {exit}' "$2"; }

for fn in owncast_close_all_extra_fds owncast_ensure_safe_dirs owncast_resolve_uid owncast_resolve_gid \
          owncast_fchown_nofollow owncast_read_pid_stat_info owncast_holder_is_matching_alive \
          owncast_kill_holder_verified owncast_read_holder_meta owncast_teardown_bootstrap_netns \
          owncast_cleanup_leftover_holders owncast_setup_bootstrap_netns; do
    eval "$(extract "$fn" "$INSTALLER")"
done

PROC_ROOT=/proc
BOOTSTRAP_HOLDER_DIR=/run/af-owncast-bootstrap
LOGFILE=/mnt/holder.log
HOST_NETNS_ID=""
BOOTSTRAP_HOLDER_PID=""
BOOTSTRAP_HOLDER_STARTTIME=""
BOOTSTRAP_HOLDER_META_FILE=""
BOOTSTRAP_NETNS_PATH=""
EXPECTED_BOOTSTRAP_NETNS_ID=""
BOOTSTRAP_HOLDER_SLEEP_SEC=900

LOCK=/mnt/maint.lock
: > "$LOCK"
exec 7<>"$LOCK"
flock -x -n 7
exec 9<>"$LOCK"
export AF_MAINTENANCE_GUARD_FD=7

owncast_setup_bootstrap_netns
HPID="$BOOTSTRAP_HOLDER_PID"

# Verify holder open fds are STRICTLY subset of {0, 1, 2} (no fd 7, no fd 9, nothing > 2)
HOLDER_FDS="$(for f in /proc/$HPID/fd/*; do printf '%s ' "${f##*/}"; done)"
echo "HOLDER_FDS=${HOLDER_FDS}"
EXTRA_COUNT=0
for f in /proc/$HPID/fd/*; do
    n="${f##*/}"
    if [[ "$n" =~ ^[0-9]+$ ]] && (( n > 2 )); then
        EXTRA_COUNT=$((EXTRA_COUNT + 1))
    fi
done
echo "EXTRA_COUNT=${EXTRA_COUNT}"
ENV_HAS_GUARD="$(tr '\0' '\n' < "/proc/$HPID/environ" | grep -c '^AF_MAINTENANCE_GUARD_FD=' || true)"
echo "ENV_HAS_GUARD=${ENV_HAS_GUARD}"

# Drop parent's flock fd 7 while holder is STILL alive -> lease MUST be free immediately!
exec 7>&-
exec 9>&-
if flock -x -n "$LOCK" true; then
    echo "LEASE_STATUS=FREE"
else
    echo "LEASE_STATUS=HELD"
fi

# Verify provisional NETNS=pending meta is safely reclaimed by owncast_cleanup_leftover_holders
# AND does NOT kill an unrelated host-netns process!
sleep 60 &
INNOCENT_PID=$!
INNOCENT_START="$(owncast_read_pid_stat_info "$INNOCENT_PID" /proc | cut -d' ' -f2)"
printf 'PID=%s\nSTARTTIME=%s\nNETNS=pending\n' "$INNOCENT_PID" "$INNOCENT_START" > "$BOOTSTRAP_HOLDER_DIR/holder-innocent.meta"
chmod 0600 "$BOOTSTRAP_HOLDER_DIR/holder-innocent.meta"
printf 'PID=%s\nSTARTTIME=%s\nNETNS=pending\n' "$HPID" "$BOOTSTRAP_HOLDER_STARTTIME" > "$BOOTSTRAP_HOLDER_META_FILE"
chmod 0600 "$BOOTSTRAP_HOLDER_META_FILE"

BOOTSTRAP_HOLDER_PID=""
BOOTSTRAP_HOLDER_STARTTIME=""
EXPECTED_BOOTSTRAP_NETNS_ID=""
owncast_cleanup_leftover_holders
echo "HOLDER_AFTER_PROV_CLEAN=$(kill -0 "$HPID" 2>/dev/null && echo ALIVE || echo GONE)"
echo "INNOCENT_AFTER_PROV_CLEAN=$(kill -0 "$INNOCENT_PID" 2>/dev/null && echo ALIVE || echo GONE)"

# Verify remover's owncast_cleanup_bootstrap_holders also handles NETNS=pending
owncast_setup_bootstrap_netns
HPID2="$BOOTSTRAP_HOLDER_PID"
printf 'PID=%s\nSTARTTIME=%s\nNETNS=pending\n' "$HPID2" "$BOOTSTRAP_HOLDER_STARTTIME" > "$BOOTSTRAP_HOLDER_META_FILE"
chmod 0600 "$BOOTSTRAP_HOLDER_META_FILE"
for fn in owncast_holder_is_matching_alive owncast_read_holder_meta owncast_cleanup_bootstrap_holders; do
    eval "$(extract "$fn" "$REMOVER")"
done
owncast_cleanup_bootstrap_holders
echo "HOLDER2_AFTER_REMOVER_CLEAN=$(kill -0 "$HPID2" 2>/dev/null && echo ALIVE || echo GONE)"

kill -KILL "$INNOCENT_PID" 2>/dev/null || true
wait "$INNOCENT_PID" 2>/dev/null || true
"""
        proc = subprocess.run(
            ["unshare", "--map-root-user", "--mount", "--net", "--pid", "--fork", "--", "bash", "-c", fd_script, "_", installer_path, remover_path],
            capture_output=True,
            text=True,
            check=False,
            timeout=30,
        )
        self.assertEqual(proc.returncode, 0, proc.stdout + proc.stderr)
        kv = _parse_kv_file_from_text(proc.stdout)
        self.assertEqual(kv["EXTRA_COUNT"], "0", proc.stdout)
        self.assertEqual(kv["ENV_HAS_GUARD"], "0", proc.stdout)
        self.assertEqual(kv["LEASE_STATUS"], "FREE", proc.stdout)
        self.assertEqual(kv["HOLDER_AFTER_PROV_CLEAN"], "GONE", proc.stdout)
        self.assertEqual(kv["INNOCENT_AFTER_PROV_CLEAN"], "ALIVE", proc.stdout)
        self.assertEqual(kv["HOLDER2_AFTER_REMOVER_CLEAN"], "GONE", proc.stdout)

    def test_n5_8_guard_dir_0700_no_rechmod_and_ownership_checks(self) -> None:
        """N5-8: /var/lib/aetherflow-guards is created once as 0700, never re-chmodded when existing, and refuses symlinks, group/world-writable, or non-root-owned dirs."""
        with OwncastFixture() as fx:
            fx.set_release("0.3.0")
            r1 = fx.run_owncast("install", MASTER_PASS="")
            self.assertEqual(r1.returncode, 0, r1.stdout + r1.stderr)
            orig_creds = _parse_kv_file(fx.root / "etc/owncast/credentials")
            guard_dir = fx.guard_sentinel.parent
            self.assertFalse(guard_dir.exists())

            # 1. First veto creates guard dir as 0700 (not 0755)
            fx.set_api_state(
                admin_password="abc123",
                stream_keys=[{"key": orig_creds["OWNCAST_STREAM_KEY"], "comment": "kept"}],
                rtmp_bind_address="0.0.0.0",
            )
            fx.set_release("0.3.1")
            r_veto1 = fx.run_owncast("update")
            self.assertNotEqual(r_veto1.returncode, 0)
            self.assertTrue(fx.guard_sentinel.is_file())
            self.assertEqual(stat.S_IMODE(guard_dir.stat().st_mode), 0o700)
            # N5-4 installer-side diagnostic receipt emitted on veto
            self.assertIn("AF_DIAG_FAILURE=", r_veto1.stderr)
            self.assertIn('"start_veto"', r_veto1.stderr)

            # 2. Existing guard dir with mode 0750 is NOT chmodded to 0755 on subsequent veto
            fx.guard_sentinel.unlink()
            guard_dir.chmod(0o750)
            r_veto2 = fx.run_owncast("update")
            self.assertNotEqual(r_veto2.returncode, 0)
            self.assertTrue(fx.guard_sentinel.is_file())
            self.assertEqual(stat.S_IMODE(guard_dir.stat().st_mode), 0o750)

            # 3. Direct unit check of owncast_ensure_guard_dir on symlink, group-writable, and non-root owner (real euid 0)
            installer_path = str(ROOT / "packages/package/install/installpackage-owncast")
            probe_userns = subprocess.run(
                [
                    "unshare",
                    "--map-root-user",
                    "--map-users=1:100000:65535",
                    "--map-groups=1:100000:65535",
                    "--",
                    "true",
                ],
                capture_output=True,
                text=True,
                check=False,
            )
            if probe_userns.returncode == 0:
                guard_script = r"""
set -euo pipefail
INSTALLER="$1"
TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT
extract() { awk -v fn="$1" '$0 == fn "() {" {p=1} p {print} p && /<<.PYEOF/ {h=1; next} p && h && $0 == "PYEOF" {h=0; next} p && !h && $0 == "}" {exit}' "$INSTALLER"; }
eval "$(extract owncast_ensure_guard_dir)"

# Create once -> 0700 0:0
GUARD_DIR="$TMP/g_fresh"
owncast_ensure_guard_dir
printf 'FRESH=%s\n' "$(stat -c '%a:%u:%g' "$GUARD_DIR")"

# Existing 0750 root:root -> preserved, not re-chmodded
chmod 0750 "$GUARD_DIR"
owncast_ensure_guard_dir
printf 'PRESERVED=%s\n' "$(stat -c '%a:%u:%g' "$GUARD_DIR")"

# Symlink -> refused
ln -s "$GUARD_DIR" "$TMP/g_sym"
GUARD_DIR="$TMP/g_sym"
if owncast_ensure_guard_dir 2>/dev/null; then echo "SYM=ACCEPTED"; else echo "SYM=REFUSED"; fi

# Group-writable -> refused
mkdir -m 0770 "$TMP/g_gwrite"
GUARD_DIR="$TMP/g_gwrite"
if owncast_ensure_guard_dir 2>/dev/null; then echo "GWRITE=ACCEPTED"; else echo "GWRITE=REFUSED"; fi

# Non-root-owned -> refused
mkdir -m 0700 "$TMP/g_nonroot"
chown 999:999 "$TMP/g_nonroot"
GUARD_DIR="$TMP/g_nonroot"
if owncast_ensure_guard_dir 2>/dev/null; then echo "NONROOT=ACCEPTED"; else echo "NONROOT=REFUSED"; fi
"""
                gres = subprocess.run(
                    [
                        "unshare",
                        "--map-root-user",
                        "--map-users=1:100000:65535",
                        "--map-groups=1:100000:65535",
                        "--",
                        "bash",
                        "-c",
                        guard_script,
                        "_",
                        installer_path,
                    ],
                    capture_output=True,
                    text=True,
                    check=False,
                    timeout=20,
                )
                self.assertEqual(gres.returncode, 0, gres.stdout + gres.stderr)
                gkv = _parse_kv_file_from_text(gres.stdout)
                self.assertEqual(gkv["FRESH"], "700:0:0")
                self.assertEqual(gkv["PRESERVED"], "750:0:0")
                self.assertEqual(gkv["SYM"], "REFUSED")
                self.assertEqual(gkv["GWRITE"], "REFUSED")
                self.assertEqual(gkv["NONROOT"], "REFUSED")


def _parse_kv_file_from_text(text: str) -> dict[str, str]:
    result: dict[str, str] = {}
    for line in text.splitlines():
        if "=" in line and not line.lstrip().startswith("#"):
            k, v = line.split("=", 1)
            result[k.strip()] = v.strip()
    return result

class OwncastCatalogLifecycleContract(unittest.TestCase):
    """Shared catalog lifecycle contract (install, update, reinstall, remove, retained reinstall, purge)."""

    def test_catalog_lifecycle_contract(self):
        import test_marketplace_catalog_lifecycle_matrix as matrix

        matrix.CatalogLifecycleMatrix.assert_catalog_package_lifecycle(self, "owncast")

    def verify_active_state(self, *args, **kwargs):
        import test_marketplace_catalog_lifecycle_matrix as matrix

        return matrix.CatalogLifecycleMatrix.verify_active_state(self, *args, **kwargs)

    def verify_version_receipts_removed(self, *args, **kwargs):
        import test_marketplace_catalog_lifecycle_matrix as matrix

        return matrix.CatalogLifecycleMatrix.verify_version_receipts_removed(self, *args, **kwargs)


if __name__ == "__main__":
    unittest.main()
