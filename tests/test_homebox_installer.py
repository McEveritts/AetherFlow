#!/usr/bin/env python3
"""Isolated mocked lifecycle tests for the HomeBox AetherMarketplace installer and remover."""

import hashlib
import io
import json
import os
from pathlib import Path
import shutil
import signal
import sqlite3
import stat
import subprocess
import sys
import tarfile
import tempfile
import time
import unittest

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "tests"))
from installer_test_helpers import (  # noqa: E402
    replace_paths_once,
    stage_common_sh_into,
)
import test_marketplace_catalog_lifecycle_matrix as matrix  # noqa: E402


# Cold-path mock driver (dpkg, id, useradd, getent, userdel, groupdel)
COLD_MOCK_DRIVER = r'''#!/usr/bin/env python3
import json
import os
from pathlib import Path
import sys

DEFAULT_ROOT = "__TEST_ROOT__"
HELPERS_DIR = "__HELPERS_DIR__"
root = Path(os.environ.get("TEST_ROOT") or DEFAULT_ROOT)
command = Path(sys.argv[0]).name
args = sys.argv[1:]
state_file = root / ".mock-state.json"


def load_state():
    if state_file.exists():
        return json.loads(state_file.read_text(encoding="utf-8"))
    return {}


def save_state(state):
    state_file.write_text(json.dumps(state, indent=2), encoding="utf-8")


def log_cmd():
    with (root / "commands.jsonl").open("a", encoding="utf-8") as fh:
        fh.write(json.dumps({"cmd": command, "args": args}) + "\n")


if command == "dpkg":
    log_cmd()
    if "--print-architecture" in args:
        print(os.environ.get("TEST_ARCH", "amd64"))
        sys.exit(0)
    if "--compare-versions" in args:
        sys.path.insert(0, HELPERS_DIR)
        from installer_test_helpers import dpkg_compare_versions_exit_code
        idx = args.index("--compare-versions")
        sys.exit(dpkg_compare_versions_exit_code(args[idx:]))
    sys.exit(0)

if command == "id":
    log_cmd()
    if args == ["-u"]:
        print("0")
        sys.exit(0)
    if len(args) == 2 and args[0] in ("-u", "-g", "-G"):
        state = load_state()
        target = args[1]
        user_meta = state.get("user_meta", {}).get(target, {})
        env_uid = os.environ.get("TEST_HOMEBOX_UID") if target == "homebox" else None
        env_gid = os.environ.get("TEST_HOMEBOX_GID") if target == "homebox" else None
        env_groups = os.environ.get("TEST_HOMEBOX_GROUPS") if target == "homebox" else None
        if target in state.get("users", []) or (target == "homebox" and env_uid is not None):
            primary_gid = env_gid if env_gid is not None else str(user_meta.get("gid", 999))
            if args[0] == "-u":
                val = env_uid if env_uid is not None else str(user_meta.get("uid", 999))
            elif args[0] == "-g":
                val = primary_gid
            else:
                if env_groups is not None:
                    val = env_groups
                elif "groups" in user_meta:
                    val = " ".join(str(x) for x in user_meta["groups"])
                else:
                    val = primary_gid
            print(val)
            sys.exit(0)
        sys.exit(1)
    sys.exit(0)

if command == "useradd":
    log_cmd()
    state = load_state()
    users = set(state.get("users", []))
    groups = set(state.get("groups", []))
    users.add(args[-1])
    groups.add(args[-1])
    state["users"] = sorted(users)
    state["groups"] = sorted(groups)
    save_state(state)
    sys.exit(0)

if command == "getent":
    log_cmd()
    state = load_state()
    if len(args) >= 2:
        db_name, target = args[0], args[1]
        if db_name == "passwd":
            user_meta = state.get("user_meta", {}).get(target, {})
            env_uid = os.environ.get("TEST_HOMEBOX_UID") if target == "homebox" else None
            if target in state.get("users", []) or (target == "homebox" and env_uid is not None):
                uid = env_uid if env_uid is not None else str(user_meta.get("uid", 999))
                gid = (
                    os.environ.get("TEST_HOMEBOX_GID")
                    if target == "homebox" and os.environ.get("TEST_HOMEBOX_GID") is not None
                    else str(user_meta.get("gid", 999))
                )
                shell = (
                    os.environ.get("TEST_HOMEBOX_SHELL")
                    if target == "homebox" and os.environ.get("TEST_HOMEBOX_SHELL") is not None
                    else str(user_meta.get("shell", "/usr/sbin/nologin"))
                )
                home = str(user_meta.get("home", f"/var/lib/{target}"))
                print(f"{target}:x:{uid}:{gid}::{home}:{shell}")
                sys.exit(0)
        if db_name == "group":
            group_meta = state.get("group_meta", {})
            if target in state.get("groups", []) or (
                target == "homebox" and os.environ.get("TEST_HOMEBOX_GROUP_GID") is not None
            ):
                gr_gid = (
                    os.environ.get("TEST_HOMEBOX_GROUP_GID")
                    if target == "homebox" and os.environ.get("TEST_HOMEBOX_GROUP_GID") is not None
                    else str(group_meta.get(target, {}).get("gid", 999))
                )
                print(f"{target}:x:{gr_gid}:")
                sys.exit(0)
            if target.isdigit():
                gid_int = int(target, 10)
                if gid_int == 0:
                    print("root:x:0:")
                    sys.exit(0)
                for gname in state.get("groups", []):
                    ggid = int(group_meta.get(gname, {}).get("gid", 999))
                    if gname == "homebox" and os.environ.get("TEST_HOMEBOX_GROUP_GID", "").isdigit():
                        ggid = int(os.environ["TEST_HOMEBOX_GROUP_GID"], 10)
                    if ggid == gid_int:
                        print(f"{gname}:x:{ggid}:")
                        sys.exit(0)
                builtin_groups = {100: "users", 27: "sudo", 1000: "alice"}
                if gid_int in builtin_groups:
                    print(f"{builtin_groups[gid_int]}:x:{gid_int}:")
                    sys.exit(0)
    sys.exit(2)

if command in ("userdel", "groupdel"):
    log_cmd()
    state = load_state()
    target = args[-1]
    if command == "userdel":
        if os.environ.get("TEST_USERDEL_BUSY") == "1":
            sys.stderr.write(f"userdel: user {target} is currently used by process 99999\n")
            sys.exit(8)
        pids_file = root / ".mock-homebox-pids"
        if target == "homebox" and pids_file.exists():
            root_bytes = str(root).encode("utf-8")
            hb_uid = int(
                os.environ.get("TEST_HOMEBOX_UID")
                or state.get("user_meta", {}).get("homebox", {}).get("uid", 999)
            )
            for raw_line in pids_file.read_text(encoding="utf-8").splitlines():
                raw_line = raw_line.strip()
                if not raw_line:
                    continue
                if "\t" in raw_line:
                    uid_s, pid_s = raw_line.split("\t", 1)
                    if not (uid_s.isdigit() and pid_s.isdigit()):
                        continue
                    rec_uid, pid = int(uid_s), int(pid_s)
                elif raw_line.isdigit():
                    rec_uid, pid = 999, int(raw_line)
                else:
                    continue
                if rec_uid != hb_uid:
                    continue
                try:
                    os.kill(pid, 0)
                except OSError:
                    continue
                try:
                    stat_txt = Path(f"/proc/{pid}/stat").read_text(encoding="utf-8", errors="ignore")
                    rp = stat_txt.rfind(")")
                    if rp != -1 and stat_txt[rp + 2:].split()[0] in ("Z", "X"):
                        continue
                    cmdline = Path(f"/proc/{pid}/cmdline").read_bytes()
                except (OSError, IndexError):
                    continue
                if root_bytes in cmdline:
                    sys.stderr.write(f"userdel: user {target} is currently used by process {pid}\n")
                    sys.exit(8)
        state["users"] = [u for u in state.get("users", []) if u != target]
        state["purged_user"] = target
    else:
        state["groups"] = [g for g in state.get("groups", []) if g != target]
        state["purged_group"] = target
    save_state(state)
    sys.exit(0)

raise RuntimeError(f"Unhandled cold mock command: {command} {args}")
'''

# Mock pgrep/pkill operating ONLY on registered mock processes belonging to TEST_ROOT
# (verified via /proc/<pid>/cmdline containing TEST_ROOT so host processes are never touched),
# honouring both -u <uid|user> and -s <sid> arguments strictly.
MOCK_PROC_USER_TOOL = r'''#!/usr/bin/env python3
import json
import os
from pathlib import Path
import signal
import sys

ROOT = Path("__TEST_ROOT__")
cmd = Path(sys.argv[0]).name
args = sys.argv[1:]

with (ROOT / "sh-commands.log").open("a", encoding="utf-8") as _lf:
    _lf.write(f"{cmd}\t{' '.join(args)}\n")

if cmd == "pgrep" and os.environ.get("TEST_PGREP_EXIT_CODE", "").isdigit():
    sys.exit(int(os.environ["TEST_PGREP_EXIT_CODE"], 10))


def _resolve_target_uid(raw_user: str) -> int | None:
    if raw_user.isdigit():
        return int(raw_user, 10)
    if raw_user == "homebox":
        env_uid = os.environ.get("TEST_HOMEBOX_UID", "")
        if env_uid.isdigit():
            return int(env_uid, 10)
        state_file = ROOT / ".mock-state.json"
        if state_file.exists():
            st = json.loads(state_file.read_text(encoding="utf-8"))
            if "homebox" in st.get("users", []):
                return int(st.get("user_meta", {}).get("homebox", {}).get("uid", 999))
        return 999
    return None


def find_live_registered_pids(filter_uid: int | None = None, filter_sid: int | None = None):
    pids_file = ROOT / ".mock-homebox-pids"
    if not pids_file.exists():
        return []
    root_bytes = str(ROOT).encode("utf-8")
    live = []
    seen = set()
    for line in pids_file.read_text(encoding="utf-8").splitlines():
        s = line.strip()
        if not s:
            continue
        if "\t" in s:
            uid_s, pid_s = s.split("\t", 1)
            if not (uid_s.isdigit() and pid_s.isdigit()):
                continue
            rec_uid, pid = int(uid_s, 10), int(pid_s, 10)
        elif s.isdigit():
            rec_uid, pid = 999, int(s, 10)
        else:
            continue
        if pid in seen or pid <= 1 or pid == os.getpid():
            continue
        if filter_uid is not None and rec_uid != filter_uid:
            continue
        try:
            os.kill(pid, 0)
        except OSError:
            continue
        try:
            stat_txt = Path(f"/proc/{pid}/stat").read_text(encoding="utf-8", errors="ignore")
            rp = stat_txt.rfind(")")
            if rp != -1 and stat_txt[rp + 2:].split()[0] in ("Z", "X"):
                continue
            cmdline = Path(f"/proc/{pid}/cmdline").read_bytes()
        except (OSError, IndexError):
            continue
        if root_bytes not in cmdline:
            continue
        if filter_sid is not None:
            try:
                if os.getsid(pid) != filter_sid:
                    continue
            except OSError:
                continue
        seen.add(pid)
        live.append(pid)
    return live


target_user = None
target_sid = None
sig = signal.SIGTERM
i = 0
while i < len(args):
    a = args[i]
    if a == "-u" and i + 1 < len(args):
        target_user = args[i + 1]
        i += 2
        continue
    if a == "-s" and i + 1 < len(args):
        if args[i + 1].isdigit():
            target_sid = int(args[i + 1], 10)
        else:
            sys.exit(1)
        i += 2
        continue
    if a in ("-TERM", "-15"):
        sig = signal.SIGTERM
    elif a in ("-KILL", "-9"):
        sig = signal.SIGKILL
    i += 1

filter_uid = None
if target_user is not None:
    filter_uid = _resolve_target_uid(target_user)
    if filter_uid is None:
        sys.exit(1)

if filter_uid is None and target_sid is None:
    sys.exit(1)

pids = find_live_registered_pids(filter_uid=filter_uid, filter_sid=target_sid)
if not pids:
    sys.exit(1)

if cmd == "pgrep":
    for pid in pids:
        print(pid)
    sys.exit(0)

if cmd == "pkill":
    for pid in pids:
        try:
            os.kill(pid, sig)
        except OSError:
            pass
    sys.exit(0)

sys.exit(1)
'''

# Helper invoked by SH_SYSTEMCTL_SHIM to maintain a realistic fake AF_PROC_ROOT
# (/proc/net/tcp, /proc/net/tcp6, /proc/<MainPID>/stat, /proc/<MainPID>/fd/3)
# for testing af_listener_owned_by_unit without touching the real host /proc.
UPDATE_PROC_NET_HELPER = r'''#!/usr/bin/env python3
import ipaddress
import json
import os
from pathlib import Path
import struct
import sys

ROOT = Path("__TEST_ROOT__")
PROC = ROOT / "proc"
TCP_HEADER = "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode"
UNIT_PID = 4321
UNIT_INODE = 10001
HOST_PID_NS = "pid:[4026531836]"


def _read_configured_net() -> tuple[str, int]:
    host = "127.0.0.1"
    port = 8459
    env_file = ROOT / "etc/homebox/homebox.env"
    if env_file.is_file():
        for line in env_file.read_text(encoding="utf-8").splitlines():
            s = line.strip()
            if s.startswith("HBOX_WEB_PORT="):
                raw = s.split("=", 1)[1].strip().strip('"' + "'")
                if raw.isdigit() and 1 <= int(raw) <= 65535:
                    port = int(raw)
            elif s.startswith("HBOX_WEB_HOST="):
                raw = s.split("=", 1)[1].strip().strip('"' + "'")
                if raw:
                    host = raw
    else:
        raw_env = os.environ.get("AF_APP_PORT", "")
        if raw_env.isdigit() and 1 <= int(raw_env) <= 65535:
            port = int(raw_env)
        raw_bind = os.environ.get("AF_BIND_ADDRESS", "")
        if raw_bind:
            host = raw_bind
    return host, port


def _encode_ip_for_proc(host: str) -> tuple[bool, str]:
    raw = host.strip()
    if raw.startswith("[") and raw.endswith("]"):
        raw = raw[1:-1]
    low = raw.lower()
    if low in ("", "*", "0.0.0.0"):
        return False, "00000000"
    if low == "localhost":
        return False, "0100007F"
    if low == "::":
        return True, "00000000000000000000000000000000"
    if low == "::1":
        return True, "00000000000000000000000001000000"
    ip = ipaddress.ip_address(raw)
    if isinstance(ip, ipaddress.IPv4Address):
        word = struct.unpack("=I", ip.packed)[0]
        return False, f"{word:08X}"
    words = struct.unpack("=4I", ip.packed)
    return True, "".join(f"{w:08X}" for w in words)


def _tcp_line(sl: int, ip_hex: str, port: int, uid: int, inode: int) -> str:
    return (
        f"  {sl}: {ip_hex}:{port:04X} 00000000:0000 0A "
        f"00000000:00000000 00:00000000 00000000   {uid}        0 {inode} "
        f"1 0000000000000000 100 0 0 10 0"
    )


def _write_proc(unit_active: bool):
    (PROC / "net").mkdir(parents=True, exist_ok=True)
    self_ns_dir = PROC / "self/ns"
    self_ns_dir.mkdir(parents=True, exist_ok=True)
    self_pid_ns = self_ns_dir / "pid"
    if self_pid_ns.is_symlink() or self_pid_ns.exists():
        self_pid_ns.unlink()
    self_pid_ns.symlink_to(HOST_PID_NS)
    foreign_path = ROOT / ".mock-foreign-listeners.json"
    foreign = []
    if foreign_path.exists():
        foreign = json.loads(foreign_path.read_text(encoding="utf-8"))

    v4_lines = [TCP_HEADER]
    v6_lines = [TCP_HEADER]
    sl_v4 = 0
    sl_v6 = 0

    for item in foreign:
        port = int(item["port"])
        inode = int(item.get("inode", 99999))
        ip_hex = item.get("ip_hex", "0100007F")
        is_v6 = bool(item.get("is_v6", False))
        uid = int(item.get("uid", 1000))
        if is_v6:
            v6_lines.append(_tcp_line(sl_v6, ip_hex, port, uid, inode))
            sl_v6 += 1
        else:
            v4_lines.append(_tcp_line(sl_v4, ip_hex, port, uid, inode))
            sl_v4 += 1

    unit_dir = PROC / str(UNIT_PID)
    if unit_active and os.environ.get("TEST_NO_UNIT_LISTENER") != "1":
        host, port = _read_configured_net()
        is_v6, ip_hex = _encode_ip_for_proc(host)
        if is_v6:
            v6_lines.append(_tcp_line(sl_v6, ip_hex, port, 999, UNIT_INODE))
            sl_v6 += 1
        else:
            v4_lines.append(_tcp_line(sl_v4, ip_hex, port, 999, UNIT_INODE))
            sl_v4 += 1
        (unit_dir / "fd").mkdir(parents=True, exist_ok=True)
        (unit_dir / "stat").write_text(
            f"{UNIT_PID} (homebox) S 1 {UNIT_PID} {UNIT_PID} 0 -1 4194304 0 0 0 0 0 0 0 0 20 0 1 0 1 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 17 0 0 0 0 0 0\n",
            encoding="utf-8",
        )
        fd3 = unit_dir / "fd/3"
        if fd3.is_symlink() or fd3.exists():
            fd3.unlink()
        fd3.symlink_to(f"socket:[{UNIT_INODE}]")

        post_foreign = os.environ.get("TEST_POST_START_FOREIGN_LISTENER", "")
        if post_foreign:
            if ":" in post_foreign:
                pf_port_s, pf_hex = post_foreign.split(":", 1)
            else:
                pf_port_s, pf_hex = post_foreign, "0100007F"
            if pf_port_s.isdigit():
                if len(pf_hex) == 32:
                    v6_lines.append(_tcp_line(sl_v6, pf_hex, int(pf_port_s), 1000, 88888))
                    sl_v6 += 1
                else:
                    v4_lines.append(_tcp_line(sl_v4, pf_hex, int(pf_port_s), 1000, 88888))
                    sl_v4 += 1
    else:
        fd3 = unit_dir / "fd/3"
        if fd3.is_symlink() or fd3.exists():
            fd3.unlink()

    (PROC / "net/tcp").write_text("\n".join(v4_lines) + "\n", encoding="utf-8")
    (PROC / "net/tcp6").write_text("\n".join(v6_lines) + "\n", encoding="utf-8")


if __name__ == "__main__":
    action = sys.argv[1] if len(sys.argv) > 1 else "stop"
    _write_proc(unit_active=(action == "start"))
'''


# Hot-path /bin/sh shims (systemctl, curl, sleep, chown, apt-get, mountpoint, runuser)
SH_SLEEP_SHIM = r'''#!/bin/sh
case "${1:-}" in
    0.*) exec /bin/sleep 0.1 ;;
    *) exit 0 ;;
esac
'''

SH_MOUNTPOINT_SHIM = r'''#!/bin/sh
target=""
for arg in "$@"; do
    case "$arg" in
        --) continue ;;
        -*) continue ;;
        *) target="$arg" ;;
    esac
done
if [ -n "${TEST_MOUNTPOINTS:-}" ] && [ -n "$target" ]; then
    old_ifs="$IFS"
    IFS=":"
    for mp in $TEST_MOUNTPOINTS; do
        if [ "$target" = "$mp" ]; then
            IFS="$old_ifs"
            exit 0
        fi
    done
    IFS="$old_ifs"
fi
exit 1
'''

SH_APT_GET_SHIM = r'''#!/bin/sh
printf 'apt-get\t%s\n' "$*" >> "__TEST_ROOT__/sh-commands.log"
exit 0
'''

SH_CHOWN_SHIM = r'''#!/bin/sh
ROOT="${TEST_ROOT:-__TEST_ROOT__}"
printf 'chown\t%s\n' "$*" >> "${ROOT}/sh-commands.log"
rec=0
owner=""
for arg in "$@"; do
    case "$arg" in
        -*)
            case "$arg" in
                *R*) rec=1 ;;
            esac
            ;;
        *)
            if [ -z "$owner" ]; then
                owner="$arg"
            else
                printf '%s\t%s\t%s\n' "$owner" "$rec" "$arg" >> "${ROOT}/.mock-owners.tsv"
            fi
            ;;
    esac
done
exit 0
'''

# Helper used by setpriv/runuser shims and mock HomeBox binary to simulate
# Linux kernel ancestor-directory traversal and permission checks for the
# unprivileged 'homebox' user inside a non-root test root.
# Inside ROOT, user, group, and other bits are checked against tracked mock
# ownership (.mock-owners.tsv). Outside ROOT (e.g. host /var/tmp), the
# unprivileged homebox account is neither the test runner UID nor a member of
# host groups, so ancestor traversal and target access check "other" bits.
HOMEBOX_ACCESS_CHECKER = r'''#!/usr/bin/env python3
import os
from pathlib import Path
import posixpath
import sys

ROOT = Path("__TEST_ROOT__")


def load_owners():
    owners = []
    tsv = ROOT / ".mock-owners.tsv"
    if tsv.exists():
        for line in tsv.read_text(encoding="utf-8").splitlines():
            parts = line.split("\t")
            if len(parts) == 3:
                owners.append((parts[0], parts[1] == "1", posixpath.normpath(parts[2])))
    return owners


def owner_of(path_str: str, owners) -> tuple[str, str]:
    norm = posixpath.normpath(path_str)
    result = "root:root"
    for owner, recursive, target in owners:
        if norm == target:
            result = owner
        elif recursive and norm.startswith(target + "/"):
            result = owner
    if ":" in result:
        u, g = result.split(":", 1)
    else:
        u, g = result, result
    return (u, g)


def mode_allows(mode: int, user_name: str, group_name: str, need_mode: str) -> bool:
    bit_map = {
        "r": (0o400, 0o040, 0o004),
        "w": (0o200, 0o020, 0o002),
        "x": (0o100, 0o010, 0o001),
    }
    u_bit, g_bit, o_bit = bit_map.get(need_mode, (0o400, 0o040, 0o004))
    if user_name == "homebox":
        return bool(mode & u_bit)
    if group_name == "homebox":
        return bool(mode & g_bit)
    return bool(mode & o_bit)


def check_access(target_raw: str, need_mode: str) -> bool:
    root_norm = posixpath.normpath(str(ROOT))
    norm = posixpath.normpath(target_raw)
    if norm != root_norm and not norm.startswith(root_norm + "/"):
        # Outside disposable test root: unprivileged homebox is neither the host
        # test-runner UID nor a member of host groups, so check ancestor traverse
        # and target access via "other" bits directly on real filesystem stat.
        parts = [p for p in norm.lstrip("/").split("/") if p]
        cur = "/"
        for comp in parts[:-1]:
            cur = posixpath.join(cur, comp)
            try:
                st = os.stat(cur)
            except OSError:
                return False
            if not (st.st_mode & 0o001):
                return False
        try:
            st = os.stat(norm)
        except OSError:
            return False
        mode = st.st_mode & 0o777
        if need_mode == "w":
            return bool(mode & 0o002)
        if need_mode == "x":
            return bool(mode & 0o001)
        return bool(mode & 0o004)

    owners = load_owners()
    rel = norm[len(root_norm):].lstrip("/")
    parts = [p for p in rel.split("/") if p]
    cur = root_norm
    # Check execute (traverse) permission on every strict ancestor inside ROOT.
    for comp in parts[:-1]:
        cur = posixpath.join(cur, comp)
        try:
            st = os.stat(cur)
        except OSError:
            return False
        mode = st.st_mode & 0o777
        u, g = owner_of(cur, owners)
        if not mode_allows(mode, u, g, "x"):
            sys.stderr.write(
                f"mock-access: homebox cannot traverse ancestor {cur} (mode={oct(mode)}, owner={u}:{g})\n"
            )
            return False

    try:
        st = os.stat(norm)
    except OSError:
        return False
    mode = st.st_mode & 0o777
    u, g = owner_of(norm, owners)
    ok = mode_allows(mode, u, g, need_mode)
    if not ok:
        sys.stderr.write(
            f"mock-access: homebox lacks -{need_mode} on {norm} (mode={oct(mode)}, owner={u}:{g})\n"
        )
    return ok


def main():
    if len(sys.argv) != 3:
        sys.exit(2)
    need_mode, target = sys.argv[1], sys.argv[2]
    sys.exit(0 if check_access(target, need_mode) else 1)


if __name__ == "__main__":
    main()
'''

SH_RUNUSER_SHIM = r'''#!/bin/sh
ROOT="${TEST_ROOT:-__TEST_ROOT__}"
printf 'runuser\t%s\n' "$*" >> "${ROOT}/sh-commands.log"
{
    printf '=== runuser %s ===\n' "$*"
    env
} >> "${ROOT}/priv-env.log"
while [ "$#" -gt 0 ]; do
    case "$1" in
        -u)
            shift 2
            ;;
        --)
            shift
            break
            ;;
        *)
            break
            ;;
    esac
done
if [ "$#" -eq 3 ] && [ "$1" = "test" ]; then
    case "$2" in
        -w) exec "__MOCK_BIN__/_check_homebox_access.py" w "$3" ;;
        -x) exec "__MOCK_BIN__/_check_homebox_access.py" x "$3" ;;
        -r) exec "__MOCK_BIN__/_check_homebox_access.py" r "$3" ;;
    esac
fi
exec "$@"
'''

SH_SETPRIV_SHIM = r'''#!/bin/sh
ROOT="${TEST_ROOT:-__TEST_ROOT__}"
printf 'setpriv\t%s\n' "$*" >> "${ROOT}/sh-commands.log"
{
    printf '=== setpriv %s ===\n' "$*"
    env
} >> "${ROOT}/priv-env.log"
while [ "$#" -gt 0 ]; do
    case "$1" in
        --)
            shift
            break
            ;;
        --reuid=*|--regid=*|--clear-groups|--init-groups|--no-new-privs|--nnp)
            shift
            ;;
        --reuid|--regid)
            shift 2
            ;;
        *)
            break
            ;;
    esac
done
if [ "$#" -eq 3 ] && [ "$1" = "test" ]; then
    case "$2" in
        -w) exec "__MOCK_BIN__/_check_homebox_access.py" w "$3" ;;
        -x) exec "__MOCK_BIN__/_check_homebox_access.py" x "$3" ;;
        -r) exec "__MOCK_BIN__/_check_homebox_access.py" r "$3" ;;
    esac
fi
exec "$@"
'''

SH_SYSTEMCTL_SHIM = r'''#!/bin/sh
ROOT="${TEST_ROOT:-__TEST_ROOT__}"
printf 'systemctl\t%s\n' "$*" >> "${ROOT}/sh-commands.log"

action=""
unit=""
has_now=0
has_quiet=0
for arg in "$@"; do
    case "$arg" in
        --) continue ;;
        --now) has_now=1 ;;
        --quiet) has_quiet=1 ;;
        -*) continue ;;
        *)
            if [ -z "$action" ]; then
                action="$arg"
            else
                unit="$arg"
            fi
            ;;
    esac
done

unit_base="${unit%.service}"
running="${ROOT}/.svc-${unit_base}.running"
enabled="${ROOT}/.svc-${unit_base}.enabled"
unit_file="${ROOT}/etc/systemd/system/${unit_base}.service"

case "$action" in
    daemon-reload)
        if [ "${TEST_FAILURE:-}" = "daemon-reload" ]; then
            exit 1
        fi
        if [ "${TEST_FAILURE:-}" = "first-daemon-reload" ]; then
            dr_flag="${ROOT}/.mock-daemon-reload-first"
            if [ ! -f "$dr_flag" ]; then
                : > "$dr_flag"
                exit 1
            fi
        fi
        if [ "${TEST_FAILURE:-}" = "final-daemon-reload" ]; then
            dr_flag="${ROOT}/.mock-daemon-reload-seen"
            if [ -f "$dr_flag" ]; then
                exit 1
            fi
            : > "$dr_flag"
        fi
        exit 0
        ;;
    reset-failed)
        exit 0
        ;;
    enable)
        : > "$enabled"
        if [ "$has_now" -eq 1 ]; then
            : > "$running"
            if [ "$unit_base" = "af-homebox" ]; then
                "__MOCK_BIN__/_update_proc_net.py" start
            fi
        fi
        exit 0
        ;;
    disable)
        rm -f "$enabled"
        exit 0
        ;;
    stop)
        rm -f "$running"
        if [ "$unit_base" = "af-homebox" ]; then
            "__MOCK_BIN__/_update_proc_net.py" stop
        fi
        exit 0
        ;;
    start|restart)
        if [ "${TEST_FAILURE:-}" = "restart" ] && [ "$unit_base" = "af-homebox" ]; then
            exit 1
        fi
        : > "$running"
        if [ "$unit_base" = "af-homebox" ]; then
            "__MOCK_BIN__/_update_proc_net.py" start
        fi
        exit 0
        ;;
    is-active)
        if [ -f "$running" ]; then
            [ "$has_quiet" -eq 1 ] || echo "active"
            exit 0
        else
            [ "$has_quiet" -eq 1 ] || echo "inactive"
            exit 3
        fi
        ;;
    is-enabled)
        if [ -f "$enabled" ]; then
            [ "$has_quiet" -eq 1 ] || echo "enabled"
            exit 0
        else
            [ "$has_quiet" -eq 1 ] || echo "disabled"
            exit 1
        fi
        ;;
    show)
        is_up=0; [ -f "$running" ] && is_up=1
        is_en=0; [ -f "$enabled" ] && is_en=1
        load="not-found"; [ -f "$unit_file" ] && load="loaded"
        if [ "$is_en" -eq 1 ]; then
            ufs="enabled"
        elif [ -f "$unit_file" ]; then
            ufs="disabled"
        else
            ufs="not-found"
        fi
        echo "LoadState=${load}"
        if [ "$is_up" -eq 1 ]; then
            echo "ActiveState=active"
            echo "MainPID=4321"
            echo "ControlGroup="
        else
            echo "ActiveState=inactive"
            echo "MainPID=0"
            echo "ControlGroup="
        fi
        echo "UnitFileState=${ufs}"
        exit 0
        ;;
esac
exit 0
'''

SH_CURL_SHIM = r'''#!/bin/sh
ROOT="${TEST_ROOT:-__TEST_ROOT__}"
VERSION="${TEST_VERSION:-0.27.1}"
ARCH="${TEST_ARCH:-amd64}"
FAILURE="${TEST_FAILURE:-}"
CHECKSUM_MODE="${TEST_CHECKSUM_MODE:-both}"

case "$ARCH" in
    amd64) HB_ARCH="x86_64" ;;
    arm64) HB_ARCH="arm64" ;;
    riscv64) HB_ARCH="riscv64" ;;
    *) HB_ARCH="x86_64" ;;
esac

url=""
out_file=""
write_out=""
method="GET"
unix_sock=""
data_binary=""

# Parse arguments without destroying "$@"
set -- "$@"
i=1
n=$#
skip_next=0
prev=""
for arg in "$@"; do
    if [ "$skip_next" -eq 1 ]; then
        case "$prev" in
            -o|--output) out_file="$arg" ;;
            -w|--write-out) write_out="$arg" ;;
            -X|--request) method="$arg" ;;
            --unix-socket) unix_sock="$arg" ;;
            --data-binary) data_binary="$arg" ;;
        esac
        skip_next=0
        prev=""
        continue
    fi
    case "$arg" in
        -o|--output|-w|--write-out|-X|--request|--unix-socket|--data-binary|-H|--header|--connect-timeout|--max-time|--retry|--proto|--proto-redir|--noproxy|--max-filesize|-K|--config)
            skip_next=1
            prev="$arg"
            ;;
        http://*|https://*)
            url="$arg"
            ;;
    esac
done

printf 'curl\t%s\t%s\t%s\n' "$method" "$url" "${unix_sock:-tcp}" >> "${ROOT}/sh-commands.log"

# Unix-socket requests: delegate to real /usr/bin/curl against the mock HomeBox Unix socket server!
if [ -n "$unix_sock" ]; then
    payload_mode=""
    case "$data_binary" in
        @*)
            pfile="${data_binary#@}"
            if [ -f "$pfile" ]; then
                payload_mode="$(stat -c '0o%a' "$pfile" 2>/dev/null || true)"
            fi
            ;;
    esac
    printf '%s\t%s\t%s\t%s\t%s\n' "$method" "$url" "$unix_sock" "$data_binary" "$payload_mode" >> "${ROOT}/unix-curl.log"
    case "$url" in
        */api/v1/users/register*)
            if [ "${TEST_REGISTER_STATUS:-}" = "connfail" ]; then
                exit 7
            fi
            ;;
    esac
    exec /usr/bin/curl "$@"
fi

# Live TCP /api/v1/status probe (wait_for_service_ready + post-start lockdown verification)
case "$url" in
    */api/v1/status*)
        printf '%s\n' "$url" >> "${ROOT}/readiness.log"
        if [ "$FAILURE" = "readiness" ]; then
            exit 7
        fi
        if [ ! -f "${ROOT}/.svc-af-homebox.running" ]; then
            exit 7
        fi
        if [ "$FAILURE" = "live-status-connfail" ] && [ -n "$out_file" ] && [ "$out_file" != "/dev/null" ]; then
            exit 7
        fi
        allow_reg="false"
        if [ -n "${TEST_LIVE_STATUS_ALLOW_REG:-}" ]; then
            allow_reg="${TEST_LIVE_STATUS_ALLOW_REG}"
        elif [ -f "${ROOT}/etc/homebox/homebox.env" ] && grep -q '^HBOX_OPTIONS_ALLOW_REGISTRATION=true$' "${ROOT}/etc/homebox/homebox.env"; then
            allow_reg="true"
        fi
        title="${TEST_LIVE_STATUS_TITLE:-Homebox}"
        body="{\"health\":true,\"title\":\"${title}\",\"allowRegistration\":${allow_reg},\"build\":{\"version\":\"v${VERSION}\"}}"
        if [ -n "$out_file" ] && [ "$out_file" != "/dev/null" ]; then
            printf '%s' "$body" > "$out_file"
        elif [ "$out_file" != "/dev/null" ]; then
            printf '%s' "$body"
        fi
        if [ "$write_out" = "%{http_code}" ]; then
            printf '200'
        fi
        exit 0
        ;;
esac

# 1. github_latest_tag redirect lookup
if [ "$url" = "https://github.com/sysadminsmedia/homebox/releases/latest" ]; then
    if [ "$FAILURE" = "discovery-fail" ]; then
        exit 22
    fi
    if [ "$write_out" = "%{url_effective}" ]; then
        printf 'https://github.com/sysadminsmedia/homebox/releases/tag/v%s' "$VERSION"
    fi
    exit 0
fi

# 2. GitHub API release metadata (>220 KiB pre-generated JSON)
case "$url" in
    https://api.github.com/repos/sysadminsmedia/homebox/releases/*)
        if [ "$FAILURE" = "api-unavailable" ] || [ "$FAILURE" = "discovery-fail" ] || [ "$CHECKSUM_MODE" = "manifest_only" ]; then
            exit 22
        fi
        src="${ROOT}/releases/v${VERSION}/api-${HB_ARCH}-${CHECKSUM_MODE}.json"
        if [ ! -f "$src" ]; then
            src="${ROOT}/releases/v${VERSION}/api-${HB_ARCH}-both.json"
        fi
        if [ ! -f "$src" ]; then
            exit 22
        fi
        if [ -n "$out_file" ] && [ "$out_file" != "/dev/null" ]; then
            cp "$src" "$out_file"
        else
            cat "$src"
        fi
        exit 0
        ;;
esac

# 3. Release tarball download
case "$url" in
    *.tar.gz)
        asset_name="${url##*/}"
        rest="${url#*/releases/download/}"
        tag_part="${rest%%/*}"
        src="${ROOT}/releases/${tag_part}/${asset_name}"
        if [ ! -f "$src" ]; then
            exit 22
        fi
        if [ -n "$out_file" ]; then
            cp "$src" "$out_file"
        else
            cat "$src"
        fi
        exit 0
        ;;
esac

# 4. checksums.txt download
case "$url" in
    */checksums.txt)
        if [ "$CHECKSUM_MODE" = "missing" ] || [ "$CHECKSUM_MODE" = "api_only" ]; then
            exit 22
        fi
        rest="${url#*/releases/download/}"
        tag_part="${rest%%/*}"
        src="${ROOT}/releases/${tag_part}/checksums-${HB_ARCH}-${CHECKSUM_MODE}.txt"
        if [ ! -f "$src" ]; then
            src="${ROOT}/releases/${tag_part}/checksums-${HB_ARCH}-both.txt"
        fi
        if [ ! -f "$src" ]; then
            exit 22
        fi
        if [ -n "$out_file" ]; then
            cp "$src" "$out_file"
        else
            cat "$src"
        fi
        exit 0
        ;;
esac

exit 22
'''


# Realistic mock HomeBox binary packaged inside test tarballs:
# Speaks real HTTP over AF_UNIX when HBOX_WEB_HOST="unix?path=<sock>&mode=600"
# and creates a real SQLite users table when POST /api/v1/users/register succeeds.
MOCK_HOMEBOX_BINARY = r'''#!/usr/bin/python3
import ctypes
import http.server
import json
import os
from pathlib import Path
import shutil
import signal
import socketserver
import sqlite3
import sys
import urllib.parse

TEST_ROOT = Path("__TEST_ROOT__")
VERSION = "__VERSION__"
ARCH = "__ARCH__"


def _get_pdeathsig() -> int:
    try:
        libc = ctypes.CDLL(None, use_errno=True)
        libc.prctl.argtypes = [ctypes.c_int, ctypes.c_ulong, ctypes.c_ulong, ctypes.c_ulong, ctypes.c_ulong]
        libc.prctl.restype = ctypes.c_int
        sig = ctypes.c_int(0)
        if libc.prctl(2, ctypes.addressof(sig), 0, 0, 0) == 0:
            return sig.value
    except Exception:
        pass
    return -1


def main():
    web_host = os.environ.get("HBOX_WEB_HOST", "")
    if not web_host.startswith("unix?"):
        print(f"HomeBox {VERSION} ({ARCH})")
        return 0

    parsed = urllib.parse.urlparse(web_host)
    qs = urllib.parse.parse_qs(parsed.query)
    sock_path = (qs.get("path") or [""])[0]
    mode_str = (qs.get("mode") or ["600"])[0]
    if not sock_path:
        sys.stderr.write("Missing unix socket path\n")
        return 1

    # Verify simulated kernel traversal + write permissions for homebox uid on socket parent.
    checker = TEST_ROOT / "mock-bin" / "_check_homebox_access.py"
    if checker.exists():
        import subprocess as _sp
        chk = _sp.run([sys.executable, str(checker), "w", str(Path(sock_path).parent)])
        if chk.returncode != 0:
            sys.stderr.write(f"Permission denied creating unix socket in {Path(sock_path).parent}\n")
            return 1

    ctrl = {}
    ctrl_path = TEST_ROOT / ".mock-seed-control.json"
    if ctrl_path.exists():
        ctrl = json.loads(ctrl_path.read_text(encoding="utf-8"))

    # Register PID so mock pgrep/pkill/userdel and fake AF_PROC_ROOT know this homebox-owned process is alive
    # (unless a test explicitly disables fake proc registration to prove stop_seed_process_group works alone).
    fake_proc_dir = None
    if not ctrl.get("skip_fake_proc_registration"):
        with (TEST_ROOT / ".mock-homebox-pids").open("a", encoding="utf-8") as fh:
            fh.write(f"999\t{os.getpid()}\n")
        fake_proc_dir = TEST_ROOT / "proc" / str(os.getpid())
        (fake_proc_dir / "ns").mkdir(parents=True, exist_ok=True)
        ns_link = fake_proc_dir / "ns/pid"
        if ns_link.is_symlink() or ns_link.exists():
            ns_link.unlink()
        ns_link.symlink_to("pid:[4026531836]")
        exe_link = fake_proc_dir / "exe"
        if exe_link.is_symlink() or exe_link.exists():
            exe_link.unlink()
        exe_link.symlink_to(str(TEST_ROOT / "opt/homebox/homebox"))
        (fake_proc_dir / "status").write_text("Name:\thomebox\nUid:\t999\t999\t999\t999\n", encoding="utf-8")

    # Record non-secret metadata + PID/PGID/SID/PDEATHSIG + /run/af-homebox-seed mode + full env key names
    (TEST_ROOT / "seed-instance.json").write_text(
        json.dumps({
            "version": VERSION,
            "arch": ARCH,
            "pid": os.getpid(),
            "pgid": os.getpgrp(),
            "sid": os.getsid(0),
            "pdeathsig": _get_pdeathsig(),
            "cwd": os.getcwd(),
            "web_host": web_host,
            "sock_path": sock_path,
            "seed_base_mode": oct(Path(sock_path).parent.parent.stat().st_mode & 0o777),
            "sock_dir_mode": oct(Path(sock_path).parent.stat().st_mode & 0o777),
            "allow_registration": os.environ.get("HBOX_OPTIONS_ALLOW_REGISTRATION"),
            "trust_proxy": os.environ.get("HBOX_OPTIONS_TRUST_PROXY"),
            "pepper_len": len(os.environ.get("HBOX_AUTH_API_KEY_PEPPER", "")),
            "env_keys": sorted(os.environ.keys()),
        }, indent=2),
        encoding="utf-8",
    )

    if ctrl.get("premature_exit"):
        sys.stderr.write("simulated premature seed exit\n")
        if fake_proc_dir is not None:
            shutil.rmtree(fake_proc_dir, ignore_errors=True)
        return 1

    db_raw = os.environ.get("HBOX_DATABASE_SQLITE_PATH", "")
    db_file = Path(db_raw.split("?", 1)[0]) if db_raw else (Path(os.getcwd()) / "homebox.db")

    stop = False

    def handle_sig(_signum, _frame):
        nonlocal stop
        stop = True

    signal.signal(signal.SIGTERM, handle_sig)
    signal.signal(signal.SIGINT, handle_sig)

    class Handler(http.server.BaseHTTPRequestHandler):
        def log_message(self, format, *args):
            pass

        def do_GET(self):
            if self.path == "/api/v1/status":
                allow_reg = ctrl.get("status_allow_reg")
                if allow_reg is None:
                    allow_reg = os.environ.get("HBOX_OPTIONS_ALLOW_REGISTRATION", "false").lower() == "true"
                body = json.dumps({
                    "health": True,
                    "title": ctrl.get("status_title", "Homebox"),
                    "allowRegistration": allow_reg,
                    "build": {"version": f"v{VERSION}"},
                }).encode("utf-8")
                self.send_response(200)
                self.send_header("Content-Type", "application/json")
                self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                self.wfile.write(body)
                return
            self.send_response(404)
            self.end_headers()

        def do_POST(self):
            if self.path == "/api/v1/users/register":
                length = int(self.headers.get("Content-Length", "0"))
                raw = self.rfile.read(length)
                data = json.loads(raw.decode("utf-8"))
                with (TEST_ROOT / "register.jsonl").open("a", encoding="utf-8") as fh:
                    fh.write(json.dumps({
                        "sock_path": sock_path,
                        "name": data.get("name"),
                        "email": data.get("email"),
                        "password_len": len(data.get("password", "")),
                    }) + "\n")

                reg_status = int(ctrl.get("register_status", 204))
                if reg_status in (200, 201, 204):
                    db_file.parent.mkdir(parents=True, exist_ok=True)
                    conn = sqlite3.connect(str(db_file))
                    try:
                        conn.execute(
                            "CREATE TABLE IF NOT EXISTS users ("
                            "id TEXT PRIMARY KEY, name TEXT NOT NULL, email TEXT NOT NULL UNIQUE, password TEXT NOT NULL)"
                        )
                        conn.execute(
                            "INSERT INTO users (id, name, email, password) VALUES (?, ?, ?, ?)",
                            ("u-1", data.get("name", ""), data.get("email", ""), "hashed-pw"),
                        )
                        for idx, extra_email in enumerate(ctrl.get("extra_users", []), start=2):
                            conn.execute(
                                "INSERT INTO users (id, name, email, password) VALUES (?, ?, ?, ?)",
                                (f"u-{idx}", f"extra{idx}", extra_email, "hashed-pw"),
                            )
                        conn.commit()
                    finally:
                        conn.close()
                    self.send_response(reg_status)
                    self.send_header("Content-Length", "0")
                    self.end_headers()
                    return

                err_body = b'{"error":"registration rejected"}'
                self.send_response(reg_status)
                self.send_header("Content-Type", "application/json")
                self.send_header("Content-Length", str(len(err_body)))
                self.end_headers()
                self.wfile.write(err_body)
                return
            self.send_response(404)
            self.end_headers()

    class UnixHTTPServer(socketserver.UnixStreamServer):
        allow_reuse_address = True

    if os.path.exists(sock_path) or os.path.islink(sock_path):
        os.unlink(sock_path)
    bind_target = sock_path
    if ctrl.get("symlink_socket"):
        bind_target = str(Path(sock_path).parent / "real.sock")
        if os.path.exists(bind_target):
            os.unlink(bind_target)
    srv = UnixHTTPServer(bind_target, Handler)
    os.chmod(bind_target, int(mode_str, 8))
    if ctrl.get("symlink_socket"):
        os.symlink(bind_target, sock_path)
    srv.timeout = 0.05
    try:
        while not stop:
            srv.handle_request()
    finally:
        srv.server_close()
        for p_rm in (sock_path, bind_target):
            if os.path.exists(p_rm) or os.path.islink(p_rm):
                try:
                    os.unlink(p_rm)
                except OSError:
                    pass
        if fake_proc_dir is not None:
            shutil.rmtree(fake_proc_dir, ignore_errors=True)
    return 0


if __name__ == "__main__":
    sys.exit(main())
'''


def _parse_env_file(path: Path) -> dict[str, str]:
    out = {}
    for line in path.read_text(encoding="utf-8").splitlines():
        s = line.strip()
        if not s or s.startswith("#") or "=" not in s:
            continue
        k, v = s.split("=", 1)
        out[k.strip()] = v.strip()
    return out


def _create_sqlite_db(path: Path, emails: list[str]):
    path.parent.mkdir(parents=True, exist_ok=True)
    conn = sqlite3.connect(str(path))
    try:
        conn.execute(
            "CREATE TABLE IF NOT EXISTS users ("
            "id TEXT PRIMARY KEY, name TEXT NOT NULL, email TEXT NOT NULL UNIQUE, password TEXT NOT NULL)"
        )
        for idx, email in enumerate(emails, start=1):
            conn.execute(
                "INSERT INTO users (id, name, email, password) VALUES (?, ?, ?, ?)",
                (f"u-{idx}", email.split("@", 1)[0], email, "hashed"),
            )
        conn.commit()
    finally:
        conn.close()


@unittest.skipUnless(os.name == "posix" and shutil.which("bash"), "Requires Linux Bash")
class HomeBoxInstallerTests(unittest.TestCase):
    def setUp(self):
        self.root = Path(tempfile.mkdtemp(prefix="af-hb-", dir="/var/tmp"))
        self.mock_bin = self.root / "mock-bin"
        self.mock_bin.mkdir(parents=True)
        for sub in (
            "opt",
            "run",
            "var/lib/aetherflow",
            "var/log/aetherflow",
            "var/backups",
            "var/tmp",
            "var/tmp/aetherflow-scratch",
            "etc/systemd/system",
            "etc/Swizzin",
            "install",
            "releases",
        ):
            (self.root / sub).mkdir(parents=True, exist_ok=True)
        # Simulate af-runner's root-only 0700 AF_JOB_SCRATCH_ROOT.
        (self.root / "var/tmp/aetherflow-scratch").chmod(0o700)
        # The installers run apt-get early when the (root-mapped) system CA bundle is missing.
        ca_bundle = self.root / "etc/ssl/certs/ca-certificates.crt"
        ca_bundle.parent.mkdir(parents=True, exist_ok=True)
        ca_bundle.write_text("# test CA bundle placeholder\n", encoding="utf-8")

        # Stage common.sh + lib/*.sh and rebase system paths into disposable root
        self.packages_dir = self.root / "packages"
        stage_common_sh_into(self.packages_dir, ROOT)

        self.replacements = {
            "/var/log/aetherflow/install-": f"{self.root}/var/log/aetherflow/install-",
            "/var/log/aetherflow/install.log": f"{self.root}/var/log/aetherflow/install.log",
            "/var/log/aetherflow/remove-": f"{self.root}/var/log/aetherflow/remove-",
            "/etc/systemd/system/": f"{self.root}/etc/systemd/system/",
            "/run/af-homebox-seed": f"{self.root}/run/af-homebox-seed",
            "/opt/": f"{self.root}/opt/",
            "/var/": f"{self.root}/var/",
            "/etc/": f"{self.root}/etc/",
            "/home/": f"{self.root}/home/",
            "/install": f"{self.root}/install",
            "/usr/local/bin/af-certbot-sync": f"{self.root}/usr/local/bin/af-certbot-sync",
        }

        for sh_file in [self.packages_dir / "common.sh", *(self.packages_dir / "lib").glob("*.sh")]:
            src = sh_file.read_text(encoding="utf-8")
            sh_file.write_text(replace_paths_once(src, self.replacements), encoding="utf-8")

        common_path = self.packages_dir / "common.sh"
        common_src = common_path.read_text(encoding="utf-8")
        common_src += (
            '\nif [[ -n "${TEST_OVERRIDE_PATH:-}" ]]; then\n'
            '    export PATH="$TEST_OVERRIDE_PATH"\n'
            'else\n'
            f'    export PATH="{self.mock_bin}:$PATH"\n'
            'fi\n'
            'require_root() { :; }\n'
        )
        common_path.write_text(common_src, encoding="utf-8")

        install_dir = self.packages_dir / "package/install"
        remove_dir = self.packages_dir / "package/remove"
        install_dir.mkdir(parents=True, exist_ok=True)
        remove_dir.mkdir(parents=True, exist_ok=True)

        self.installer = install_dir / "installpackage-homebox"
        self.remover = remove_dir / "removepackage-homebox"
        self.installer.write_text(
            replace_paths_once(
                (ROOT / "packages/package/install/installpackage-homebox").read_text(encoding="utf-8"),
                self.replacements,
            ),
            encoding="utf-8",
        )
        self.remover.write_text(
            replace_paths_once(
                (ROOT / "packages/package/remove/removepackage-homebox").read_text(encoding="utf-8"),
                self.replacements,
            ),
            encoding="utf-8",
        )
        self.installer.chmod(0o755)
        self.remover.chmod(0o755)

        # Install homebox traversal/access checker helper
        checker = self.mock_bin / "_check_homebox_access.py"
        checker.write_text(
            HOMEBOX_ACCESS_CHECKER.replace("__TEST_ROOT__", str(self.root)),
            encoding="utf-8",
        )
        checker.chmod(0o755)

        # Install fake /proc net/tcp + unit fd helper
        proc_helper = self.mock_bin / "_update_proc_net.py"
        proc_helper.write_text(
            UPDATE_PROC_NET_HELPER.replace("__TEST_ROOT__", str(self.root)),
            encoding="utf-8",
        )
        proc_helper.chmod(0o755)
        subprocess.run([str(proc_helper), "stop"], check=True)

        # Install mock pgrep/pkill scoped strictly to TEST_ROOT processes
        proc_user = self.mock_bin / "_mock_proc_user.py"
        proc_user.write_text(
            MOCK_PROC_USER_TOOL.replace("__TEST_ROOT__", str(self.root)),
            encoding="utf-8",
        )
        proc_user.chmod(0o755)
        for cmd in ("pgrep", "pkill"):
            (self.mock_bin / cmd).symlink_to(proc_user)

        # Install /bin/sh shims for hot-path mocks
        for name, body in (
            ("sleep", SH_SLEEP_SHIM),
            ("mountpoint", SH_MOUNTPOINT_SHIM),
            ("apt-get", SH_APT_GET_SHIM),
            ("chown", SH_CHOWN_SHIM),
            ("runuser", SH_RUNUSER_SHIM),
            ("setpriv", SH_SETPRIV_SHIM),
            ("systemctl", SH_SYSTEMCTL_SHIM),
            ("curl", SH_CURL_SHIM),
        ):
            shim = self.mock_bin / name
            shim.write_text(
                body.replace("__TEST_ROOT__", str(self.root)).replace("__MOCK_BIN__", str(self.mock_bin)),
                encoding="utf-8",
            )
            shim.chmod(0o755)

        # Install Python cold-path mock driver
        cold_src = (
            COLD_MOCK_DRIVER
            .replace("__TEST_ROOT__", str(self.root))
            .replace("__HELPERS_DIR__", str(ROOT / "tests"))
        )
        cold_driver = self.mock_bin / "_cold_mock.py"
        cold_driver.write_text(cold_src, encoding="utf-8")
        cold_driver.chmod(0o755)
        for cmd in ("dpkg", "getent", "groupdel", "id", "useradd", "userdel"):
            (self.mock_bin / cmd).symlink_to(cold_driver)

        # Build realistic flat HomeBox tarballs + pre-generated checksums and >220 KiB API JSONs
        self._build_release_artifacts("0.27.0", "x86_64")
        self._build_release_artifacts("0.27.1", "x86_64")
        self._build_release_artifacts("0.27.1", "arm64")

    def _find_root_processes(self) -> list[tuple[int, str]]:
        root_bytes = str(self.root).encode("utf-8")
        self_pid = os.getpid()
        survivors = []
        for entry in Path("/proc").iterdir():
            if not entry.name.isdigit():
                continue
            pid = int(entry.name)
            if pid <= 1 or pid == self_pid:
                continue
            try:
                cmdline = (entry / "cmdline").read_bytes()
            except OSError:
                continue
            if root_bytes in cmdline:
                survivors.append((pid, cmdline.replace(b"\x00", b" ").decode("utf-8", errors="replace").strip()))
        return survivors

    def _safe_kill_root_pid(self, pid: int, sig: int) -> bool:
        """Signal pid ONLY after verifying /proc/<pid>/cmdline belongs to self.root (using pidfd when available)."""
        root_bytes = str(self.root).encode("utf-8")
        pidfd = None
        if hasattr(os, "pidfd_open") and hasattr(signal, "pidfd_send_signal"):
            try:
                pidfd = os.pidfd_open(pid, 0)
            except ProcessLookupError:
                return False
            except OSError:
                pidfd = None
        try:
            try:
                cmdline = Path(f"/proc/{pid}/cmdline").read_bytes()
            except OSError:
                return False
            if root_bytes not in cmdline:
                return False
            try:
                if pidfd is not None:
                    signal.pidfd_send_signal(pidfd, sig)
                else:
                    os.kill(pid, sig)
            except OSError:
                return False
            return True
        finally:
            if pidfd is not None:
                os.close(pidfd)

    def _kill_pids(self, pids: list[int]):
        # First pass: SIGTERM only processes verified to belong to self.root.
        for pid in pids:
            self._safe_kill_root_pid(pid, signal.SIGTERM)
        for _ in range(20):
            if not self._find_root_processes():
                return
            time.sleep(0.05)
        # Re-scan /proc (cmdline match) immediately before SIGKILL so we never signal a reused PID.
        remaining = [pid for pid, _ in self._find_root_processes()]
        if not remaining:
            return
        for pid in remaining:
            self._safe_kill_root_pid(pid, signal.SIGKILL)
        for _ in range(20):
            if not self._find_root_processes():
                return
            time.sleep(0.05)

    def _assert_pid_dead(self, pid: int, context: str = ""):
        # Wait briefly in case reaping is in flight, then assert dead
        for _ in range(10):
            try:
                os.kill(pid, 0)
            except ProcessLookupError:
                return
            except PermissionError:
                self.fail(f"PID {pid} still alive (EPERM) {context}")
            time.sleep(0.05)
        self.fail(f"Mock HomeBox PID {pid} is still alive {context}")

    def _set_foreign_listeners(self, entries: list[dict] | None):
        path = self.root / ".mock-foreign-listeners.json"
        if not entries:
            path.unlink(missing_ok=True)
        else:
            path.write_text(json.dumps(entries), encoding="utf-8")
        is_running = (self.root / ".svc-af-homebox.running").is_file()
        subprocess.run(
            [str(self.mock_bin / "_update_proc_net.py"), "start" if is_running else "stop"],
            check=True,
        )

    def tearDown(self):
        survivors = self._find_root_processes()
        if survivors:
            self._kill_pids([pid for pid, _ in survivors])
        shutil.rmtree(self.root, ignore_errors=True)
        if survivors:
            self.fail(f"Leaked mock processes survived for test root: {survivors}")

    def _build_release_artifacts(self, version: str, arch: str) -> Path:
        rel_dir = self.root / "releases" / f"v{version}"
        rel_dir.mkdir(parents=True, exist_ok=True)
        asset_name = f"homebox_Linux_{arch}.tar.gz"
        tar_path = rel_dir / asset_name
        binary_text = (
            MOCK_HOMEBOX_BINARY
            .replace("__TEST_ROOT__", str(self.root))
            .replace("__VERSION__", version)
            .replace("__ARCH__", arch)
        )
        binary_bytes = binary_text.encode("utf-8")
        with tarfile.open(tar_path, "w:gz") as tf:
            info = tarfile.TarInfo(name="homebox")
            info.size = len(binary_bytes)
            info.mode = 0o755
            tf.addfile(info, io.BytesIO(binary_bytes))

        digest = hashlib.sha256(tar_path.read_bytes()).hexdigest()

        # Pre-generate checksums.txt variants
        (rel_dir / f"checksums-{arch}-both.txt").write_text(f"{digest}  {asset_name}\n", encoding="utf-8")
        (rel_dir / f"checksums-{arch}-manifest_only.txt").write_text(f"{digest}  {asset_name}\n", encoding="utf-8")
        (rel_dir / f"checksums-{arch}-mismatch.txt").write_text(f"{'0' * 64}  {asset_name}\n", encoding="utf-8")
        (rel_dir / f"checksums-{arch}-api_disagrees.txt").write_text(f"{digest}  {asset_name}\n", encoding="utf-8")

        # Pre-generate >220 KiB GitHub API release metadata variants (proves no E2BIG)
        extra_assets = [
            {
                "name": f"homebox_extra_{idx}.tar.gz.sbom.json",
                "browser_download_url": f"https://github.com/sysadminsmedia/homebox/releases/download/v{version}/homebox_extra_{idx}.tar.gz.sbom.json",
                "digest": "sha256:" + ("a" * 64),
                "label": "x" * 2048,
            }
            for idx in range(120)
        ]
        for mode, api_digest in (
            ("both", f"sha256:{digest}"),
            ("api_only", f"sha256:{digest}"),
            ("mismatch", f"sha256:{'0' * 64}"),
            ("api_disagrees", f"sha256:{'f' * 64}"),
            ("missing", None),
        ):
            asset = {
                "name": asset_name,
                "browser_download_url": f"https://github.com/sysadminsmedia/homebox/releases/download/v{version}/{asset_name}",
            }
            if api_digest is not None:
                asset["digest"] = api_digest
            payload = json.dumps({
                "tag_name": f"v{version}",
                "name": f"v{version}",
                "body": "Release notes " + ("changelog entry\n" * 2000),
                "assets": [asset, *extra_assets],
            })
            assert len(payload.encode("utf-8")) > 220 * 1024
            (rel_dir / f"api-{arch}-{mode}.json").write_text(payload, encoding="utf-8")

        return tar_path

    def _set_seed_control(self, data: dict | None):
        ctrl_path = self.root / ".mock-seed-control.json"
        if data is None:
            ctrl_path.unlink(missing_ok=True)
        else:
            ctrl_path.write_text(json.dumps(data), encoding="utf-8")

    def _base_env(self, extra=None):
        # Strictly hermetic child env constructed from an explicit allowlist
        # (never inherits ambient host os.environ).
        env = {
            "PATH": f"{self.mock_bin}:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin",
            "HOME": str(self.root),
            "LANG": "C.UTF-8",
            "LC_ALL": "C",
            "TMPDIR": str(self.root / "var/tmp"),
            "TEST_ROOT": str(self.root),
            "TEST_VERSION": "0.27.1",
            "TEST_ARCH": "amd64",
            "TEST_CHECKSUM_MODE": "both",
            "LOCK_DIR": str(self.root / "install"),
            "AF_JOB_SCRATCH_ROOT": str(self.root / "var/tmp/aetherflow-scratch"),
            "AF_CERTBOT_SYNC_BIN": "/bin/true",
            "AF_SKIP_HOST_DOMAIN_ENV": "1",
            "AETHERFLOW_SKIP_ENV_FILES": "1",
            "AETHERFLOW_MASTER_CREDS_FILE": str(self.root / "var/lib/aetherflow/.master.creds"),
            "AF_PROC_ROOT": str(self.root / "proc"),
            "AF_READINESS_ATTEMPTS": "2",
        }
        if extra:
            env.update(extra)
        return env

    def _run_script(self, script: Path, extra_env=None):
        res = subprocess.run(
            ["bash", str(script)],
            env=self._base_env(extra_env),
            capture_output=True,
            text=True,
            timeout=120,
        )
        stderr_lower = res.stderr.lower()
        for forbidden in (
            "value too great",
            "unbound variable",
            "syntax error",
            "command not found",
            "bad substitution",
            "integer expression expected",
            "ambiguous redirect",
        ):
            self.assertNotIn(
                forbidden,
                stderr_lower,
                f"Bash runtime error ({forbidden!r}) in stderr of {script.name}:\n{res.stderr}",
            )
        return res

    def _register_mock_proc(
        self,
        pid: int,
        uid: int,
        exe_path: str,
        pid_ns: str = "pid:[4026531836]",
        write_proc: bool = True,
    ):
        with (self.root / ".mock-homebox-pids").open("a", encoding="utf-8") as fh:
            fh.write(f"{uid}\t{pid}\n")
        if write_proc:
            pdir = self.root / "proc" / str(pid)
            (pdir / "ns").mkdir(parents=True, exist_ok=True)
            ns_link = pdir / "ns/pid"
            if ns_link.is_symlink() or ns_link.exists():
                ns_link.unlink()
            ns_link.symlink_to(pid_ns)
            exe_link = pdir / "exe"
            if exe_link.is_symlink() or exe_link.exists():
                exe_link.unlink()
            exe_link.symlink_to(exe_path)
            (pdir / "status").write_text(
                f"Name:\tmockproc\nUid:\t{uid}\t{uid}\t{uid}\t{uid}\n",
                encoding="utf-8",
            )

    def _make_filtered_path(self, tag: str, exclude: set[str]) -> str:
        fdir = self.root / f"filtered-bin-{tag}"
        if fdir.exists():
            shutil.rmtree(fdir)
        fdir.mkdir(parents=True)
        for src_dir in (self.mock_bin, Path("/usr/local/sbin"), Path("/usr/local/bin"), Path("/usr/sbin"), Path("/usr/bin"), Path("/sbin"), Path("/bin")):
            if not src_dir.is_dir():
                continue
            for entry in src_dir.iterdir():
                name = entry.name
                if name in exclude:
                    continue
                dst = fdir / name
                if dst.exists() or dst.is_symlink():
                    continue
                try:
                    if not os.access(entry, os.X_OK):
                        continue
                except OSError:
                    continue
                dst.symlink_to(entry)
        return str(fdir)

    def _read_sh_commands(self):
        log = self.root / "sh-commands.log"
        if not log.exists():
            return []
        rows = []
        for line in log.read_text(encoding="utf-8").splitlines():
            if not line.strip():
                continue
            parts = line.split("\t")
            rows.append(parts)
        return rows

    def test_fresh_install_unix_socket_seeding_lockdown_and_allowlisted_env(self):
        secret_pass = "SuperSecretPass123!"
        canary_val = "SHOULD-NOT-LEAK-TO-HOMEBOX"
        scratch_root = self.root / "var/tmp/aetherflow-scratch"
        self.assertEqual(stat.S_IMODE(scratch_root.stat().st_mode), 0o700)
        # Prove our traversal checker genuinely blocks homebox access inside the 0700 scratch root
        # and respects group permission bits (root:homebox 0770 passes; root:root 0770 fails).
        probe_dir = scratch_root / "probe-subdir"
        probe_dir.mkdir(mode=0o700)
        (self.root / ".mock-owners.tsv").write_text(f"homebox:homebox\t0\t{probe_dir}\n", encoding="utf-8")
        chk = subprocess.run(
            [str(self.mock_bin / "setpriv"), "--reuid=999", "--regid=999", "--", "test", "-w", str(probe_dir)],
            env=self._base_env(),
            capture_output=True,
            text=True,
        )
        self.assertNotEqual(chk.returncode, 0, "Traversal checker must reject homebox access under 0700 scratch root")
        probe_dir.rmdir()

        grp_dir = self.root / "run/group-probe"
        grp_dir.mkdir()
        grp_dir.chmod(0o770)
        (self.root / ".mock-owners.tsv").write_text(f"root:homebox\t0\t{grp_dir}\n", encoding="utf-8")
        chk_grp_ok = subprocess.run(
            [str(self.mock_bin / "setpriv"), "--reuid=999", "--regid=999", "--", "test", "-w", str(grp_dir)],
            env=self._base_env(),
            capture_output=True,
            text=True,
        )
        self.assertEqual(chk_grp_ok.returncode, 0, "Access checker should allow group-writable root:homebox dir")
        (self.root / ".mock-owners.tsv").write_text(f"root:root\t0\t{grp_dir}\n", encoding="utf-8")
        chk_grp_deny = subprocess.run(
            [str(self.mock_bin / "setpriv"), "--reuid=999", "--regid=999", "--", "test", "-w", str(grp_dir)],
            env=self._base_env(),
            capture_output=True,
            text=True,
        )
        self.assertNotEqual(chk_grp_deny.returncode, 0, "Access checker must deny root:root 0770 dir to homebox")
        grp_dir.rmdir()
        (self.root / ".mock-owners.tsv").unlink(missing_ok=True)
        (self.root / "sh-commands.log").unlink(missing_ok=True)
        (self.root / "priv-env.log").unlink(missing_ok=True)

        # Poison shared scratch root with a bogus checksums.txt to prove download uses private 0700 dir
        (self.root / "var/tmp/checksums.txt").write_text(f"{'0' * 64}  homebox_Linux_x86_64.tar.gz\n", encoding="utf-8")
        (scratch_root / "checksums.txt").write_text(f"{'0' * 64}  homebox_Linux_x86_64.tar.gz\n", encoding="utf-8")

        res = self._run_script(
            self.installer,
            {
                "AF_PACKAGE_ACTION": "install",
                "AF_APP_PORT": "08459",  # leading zero normalized to 8459
                "MASTER_USER": "alice",
                "AF_CONFIG_PASS": secret_pass,
                "AETHERFLOW_BASE_DOMAIN": "example.test",
                "AF_CANARY_SECRET": canary_val,
            },
        )
        self.assertEqual(res.returncode, 0, f"stdout:\n{res.stdout}\nstderr:\n{res.stderr}")

        # Verify lock, binary, version receipt
        self.assertTrue((self.root / "install/.homebox.lock").is_file())
        binary = self.root / "opt/homebox/homebox"
        self.assertTrue(binary.is_file())
        self.assertIn('VERSION = "0.27.1"', binary.read_text(encoding="utf-8"))
        self.assertEqual((self.root / "opt/homebox/.af-version").read_text(encoding="utf-8").strip(), "0.27.1")

        # Verify homebox.env permissions & contents (HBOX_OPTIONS_HOSTNAME omitted, port normalized)
        env_path = self.root / "etc/homebox/homebox.env"
        self.assertTrue(env_path.is_file())
        self.assertEqual(stat.S_IMODE(env_path.stat().st_mode), 0o600)
        cfg = _parse_env_file(env_path)
        self.assertEqual(cfg["HBOX_MODE"], "production")
        self.assertEqual(cfg["HBOX_WEB_HOST"], "127.0.0.1")
        self.assertEqual(cfg["HBOX_WEB_PORT"], "8459")
        self.assertEqual(cfg["HBOX_STORAGE_CONN_STRING"], f"file://{self.root}/var/lib/homebox?no_tmp_dir=true")
        self.assertEqual(cfg["HBOX_STORAGE_PREFIX_PATH"], "data")
        self.assertEqual(cfg["HBOX_DATABASE_DRIVER"], "sqlite3")
        self.assertTrue(cfg["HBOX_DATABASE_SQLITE_PATH"].startswith(f"{self.root}/var/lib/homebox/homebox.db?"))
        self.assertGreaterEqual(len(cfg["HBOX_AUTH_API_KEY_PEPPER"]), 32)
        self.assertEqual(cfg["HBOX_OPTIONS_ALLOW_REGISTRATION"], "false")
        self.assertEqual(cfg["HBOX_OPTIONS_ALLOW_LOCAL_LOGIN"], "true")
        self.assertEqual(cfg["HBOX_OPTIONS_TRUST_PROXY"], "true")
        self.assertEqual(cfg["HBOX_OPTIONS_ALLOW_ANALYTICS"], "false")
        self.assertEqual(cfg["HBOX_OPTIONS_GITHUB_RELEASE_CHECK"], "false")
        self.assertEqual(cfg["HBOX_OTEL_ENABLED"], "false")
        self.assertNotIn("HBOX_OPTIONS_HOSTNAME", cfg)

        # Verify Unix-socket seeding ran via dedicated /run/af-homebox-seed (0711, never 0700 scratch root),
        # ran in its own setsid session/pgrp, is DEAD after seeding, and never loosened scratch root.
        self.assertEqual(stat.S_IMODE(scratch_root.stat().st_mode), 0o700)
        seed_meta = json.loads((self.root / "seed-instance.json").read_text(encoding="utf-8"))
        self.assertEqual(seed_meta["pid"], seed_meta["pgid"], "Seed instance must be its own process group leader (setsid)")
        self.assertEqual(seed_meta["pid"], seed_meta["sid"], "Seed instance must be its own session leader (setsid)")
        self.assertEqual(seed_meta["pdeathsig"], int(signal.SIGKILL), "Seed instance must have PR_SET_PDEATHSIG=SIGKILL")
        self._assert_pid_dead(seed_meta["pid"], "after successful seeding")
        self.assertEqual(self._find_root_processes(), [], "No mock processes may survive after install")
        self.assertTrue(seed_meta["web_host"].startswith("unix?path="))
        self.assertIn("&mode=600", seed_meta["web_host"])
        self.assertTrue(
            seed_meta["sock_path"].startswith(str(self.root / "run/af-homebox-seed") + "/"),
            f"Expected seed socket under /run/af-homebox-seed, got {seed_meta['sock_path']}",
        )
        self.assertEqual(seed_meta["seed_base_mode"], "0o711")
        self.assertEqual(seed_meta["sock_dir_mode"], "0o700")
        self.assertEqual(seed_meta["allow_registration"], "true")
        self.assertEqual(seed_meta["trust_proxy"], "false")
        self.assertGreaterEqual(seed_meta["pepper_len"], 32)
        # Allowlisted env: canary secret and passwords were NOT leaked into setpriv/runuser/test/HomeBox
        self.assertNotIn("AF_CANARY_SECRET", seed_meta["env_keys"])
        self.assertNotIn("TEST_ROOT", seed_meta["env_keys"])
        self.assertNotIn("AF_CONFIG_PASS", seed_meta["env_keys"])
        self.assertNotIn("MASTER_PASS", seed_meta["env_keys"])
        self.assertNotIn("AF_PASS", seed_meta["env_keys"])
        priv_env_log = (self.root / "priv-env.log").read_text(encoding="utf-8")
        self.assertTrue(priv_env_log.strip(), "Expected setpriv/runuser invocations to be recorded")
        for forbidden in ("AF_CONFIG_PASS=", "MASTER_PASS=", "AF_PASS=", "MASTER_HA1=", "AF_CANARY_SECRET=", secret_pass, canary_val):
            self.assertNotIn(forbidden, priv_env_log, f"Secret/env leaked before privilege drop: {forbidden}")
        # Socket directory and empty base cleaned up after seeding
        self.assertFalse(Path(seed_meta["sock_path"]).parent.exists())
        self.assertFalse((self.root / "run/af-homebox-seed").exists())

        # Verify curl --unix-socket posted a 0600 file (never argv)
        unix_calls = (self.root / "unix-curl.log").read_text(encoding="utf-8").splitlines()
        reg_unix_calls = [line.split("\t") for line in unix_calls if "/api/v1/users/register" in line]
        self.assertEqual(len(reg_unix_calls), 1)
        self.assertEqual(reg_unix_calls[0][0], "POST")
        self.assertTrue(reg_unix_calls[0][3].startswith("@"))
        self.assertEqual(reg_unix_calls[0][4], "0o600")

        reg_log = [json.loads(line) for line in (self.root / "register.jsonl").read_text(encoding="utf-8").splitlines()]
        self.assertEqual(len(reg_log), 1)
        self.assertEqual(reg_log[0]["email"], "alice@aetherflow.local")
        self.assertEqual(reg_log[0]["name"], "alice")
        self.assertEqual(reg_log[0]["password_len"], len(secret_pass))

        # Verify SQLite DB has exactly 1 user and 0600 permissions
        db_path = self.root / "var/lib/homebox/homebox.db"
        self.assertTrue(db_path.is_file())
        self.assertEqual(stat.S_IMODE(db_path.stat().st_mode), 0o600)
        conn = sqlite3.connect(str(db_path))
        try:
            users = conn.execute("SELECT email FROM users").fetchall()
        finally:
            conn.close()
        self.assertEqual(users, [("alice@aetherflow.local",)])

        # Verify systemd unit hardening
        unit_text = (self.root / "etc/systemd/system/af-homebox.service").read_text(encoding="utf-8")
        for expected_line in (
            "User=homebox",
            "Group=homebox",
            f"WorkingDirectory={self.root}/var/lib/homebox",
            f"EnvironmentFile={self.root}/etc/homebox/homebox.env",
            f"ExecStart={self.root}/opt/homebox/homebox",
            "UMask=0077",
            "NoNewPrivileges=yes",
            "ProtectSystem=strict",
            "CapabilityBoundingSet=",
            f"ReadWritePaths={self.root}/var/lib/homebox",
        ):
            self.assertIn(expected_line, unit_text)

        # Verify final progress message tells operator the login email and registration toggle
        self.assertIn("[PROGRESS:100]", res.stdout)
        self.assertIn("alice@aetherflow.local", res.stdout)
        self.assertIn("HBOX_OPTIONS_ALLOW_REGISTRATION=true", res.stdout)

        # Verify secrets never leaked into logs or shell command argv
        install_log = (self.root / "var/log/aetherflow/install-homebox.log").read_text(encoding="utf-8")
        self.assertNotIn(secret_pass, install_log)
        self.assertNotIn(secret_pass, res.stdout)
        self.assertNotIn(secret_pass, res.stderr)
        self.assertNotIn(cfg["HBOX_AUTH_API_KEY_PEPPER"], install_log)
        for row in self._read_sh_commands():
            joined = " ".join(row)
            self.assertNotIn(secret_pass, joined)
            self.assertNotIn(cfg["HBOX_AUTH_API_KEY_PEPPER"], joined)
            if row[0] == "chown":
                self.assertTrue(
                    any(flag in row[1].split() for flag in ("-h", "-hRP")),
                    f"Unsafe chown without -h: {row}",
                )

    def test_fresh_install_email_master_user_and_api_digest_fallback(self):
        res = self._run_script(
            self.installer,
            {
                "AF_PACKAGE_ACTION": "install",
                "TEST_CHECKSUM_MODE": "api_only",
                "TEST_ARCH": "arm64",
                "MASTER_USER": "admin@custom.org",
                "MASTER_PASS": "AnotherPass123!",
            },
        )
        self.assertEqual(res.returncode, 0, f"stdout:\n{res.stdout}\nstderr:\n{res.stderr}")
        self.assertTrue((self.root / "install/.homebox.lock").is_file())
        self.assertIn('ARCH = "arm64"', (self.root / "opt/homebox/homebox").read_text(encoding="utf-8"))
        self.assertIn("admin@custom.org", res.stdout)

        reg_log = [json.loads(line) for line in (self.root / "register.jsonl").read_text(encoding="utf-8").splitlines()]
        self.assertEqual(len(reg_log), 1)
        self.assertEqual(reg_log[0]["email"], "admin@custom.org")
        self.assertEqual(reg_log[0]["name"], "admin")

    def test_fresh_install_without_credentials_fails_closed_by_default(self):
        # 1. Missing credentials
        res = self._run_script(
            self.installer,
            {"AF_PACKAGE_ACTION": "install"},
        )
        self.assertNotEqual(res.returncode, 0)
        combined = res.stdout + "\n" + res.stderr
        self.assertIn("AF_HOMEBOX_ALLOW_REGISTRATION=true", combined)
        self.assertIn("MASTER_USER", combined)
        self.assertFalse((self.root / "install/.homebox.lock").exists())
        self.assertFalse((self.root / "opt/homebox").exists())

        # 2. Email exceeding 255 characters fails closed with explicit reason
        long_email = ("a" * 60) + "@" + ("b" * 50) + "." + ("c" * 50) + "." + ("d" * 50) + "." + ("e" * 50) + ".com"
        self.assertGreater(len(long_email), 255)
        res_long = self._run_script(
            self.installer,
            {
                "AF_PACKAGE_ACTION": "install",
                "MASTER_USER": long_email,
                "AF_CONFIG_PASS": "StrongPass123!",
            },
        )
        self.assertNotEqual(res_long.returncode, 0)
        self.assertIn("255", res_long.stdout + "\n" + res_long.stderr)
        self.assertFalse((self.root / "install/.homebox.lock").exists())

    def test_fresh_install_without_credentials_opt_in_allow_registration_warns(self):
        res = self._run_script(
            self.installer,
            {
                "AF_PACKAGE_ACTION": "install",
                "AF_HOMEBOX_ALLOW_REGISTRATION": "true",
            },
        )
        self.assertEqual(res.returncode, 0, f"stdout:\n{res.stdout}\nstderr:\n{res.stderr}")
        self.assertTrue((self.root / "install/.homebox.lock").is_file())
        self.assertFalse((self.root / "register.jsonl").exists())
        cfg = _parse_env_file(self.root / "etc/homebox/homebox.env")
        self.assertEqual(cfg["HBOX_OPTIONS_ALLOW_REGISTRATION"], "true")
        combined = res.stdout + "\n" + res.stderr
        self.assertIn("OPEN", combined)
        self.assertIn("AF_HOMEBOX_ALLOW_REGISTRATION=true", combined)

    def test_fresh_install_seeding_http_500_409_403_and_connfail_are_fatal_and_roll_back(self):
        cases = [
            ("500", {"register_status": 500}, {}, "HTTP 500"),
            ("409", {"register_status": 409}, {}, "HTTP 409"),
            ("403", {"register_status": 403}, {}, "HTTP 403"),
            ("connfail", {"register_status": 204}, {"TEST_REGISTER_STATUS": "connfail"}, "curl exit 7"),
        ]
        for label, ctrl, extra_env, expected_reason in cases:
            with self.subTest(case=label):
                for rel in (
                    "opt/homebox", "etc/homebox", "var/lib/homebox",
                    "install/.homebox.lock", "etc/systemd/system/af-homebox.service",
                    "register.jsonl", "readiness.log", "unix-curl.log", "seed-instance.json",
                ):
                    p = self.root / rel
                    if p.is_dir():
                        shutil.rmtree(p)
                    else:
                        p.unlink(missing_ok=True)
                for bkp in (self.root / "opt").glob("homebox.af-backup.*"):
                    shutil.rmtree(bkp, ignore_errors=True)

                self._set_seed_control(ctrl)
                env = {
                    "AF_PACKAGE_ACTION": "install",
                    "MASTER_USER": "alice",
                    "AF_CONFIG_PASS": "StrongPass123!",
                }
                env.update(extra_env)
                res = self._run_script(self.installer, env)
                self.assertNotEqual(res.returncode, 0, f"Expected fatal failure for {label}")
                self.assertIn(expected_reason, res.stdout + "\n" + res.stderr)
                # Finding 1: seed HomeBox process MUST be dead after failure, userdel MUST succeed,
                # and NO .af-archive-pending backup may block subsequent retries.
                seed_meta_path = self.root / "seed-instance.json"
                self.assertTrue(seed_meta_path.is_file(), f"{label}: expected seed instance metadata")
                seed_meta = json.loads(seed_meta_path.read_text(encoding="utf-8"))
                self._assert_pid_dead(seed_meta["pid"], f"after failed seeding ({label})")
                self.assertEqual(self._find_root_processes(), [], f"{label}: leaked processes after rollback")
                state = json.loads((self.root / ".mock-state.json").read_text(encoding="utf-8"))
                self.assertNotIn("homebox", state.get("users", []), f"{label}: rollback must purge newly created user")
                pending = list((self.root / "opt").glob("homebox.af-backup.*/.af-archive-pending"))
                self.assertEqual(pending, [], f"{label}: incomplete rollback left .af-archive-pending: {pending}")
                self.assertFalse((self.root / "install/.homebox.lock").exists())
                self.assertFalse((self.root / "opt/homebox").exists())
                self.assertFalse((self.root / "etc/homebox").exists())
                self.assertFalse((self.root / "var/lib/homebox").exists())
                self.assertFalse((self.root / "etc/systemd/system/af-homebox.service").exists())

        self._set_seed_control(None)
        # Prove a clean retry succeeds after failed fresh install rollback (not blocked by .af-archive-pending)
        res_retry = self._run_script(
            self.installer,
            {
                "AF_PACKAGE_ACTION": "install",
                "MASTER_USER": "alice",
                "AF_CONFIG_PASS": "StrongPass123!",
            },
        )
        self.assertEqual(res_retry.returncode, 0, f"Retry after rollback failed:\n{res_retry.stdout}\n{res_retry.stderr}")
        self.assertTrue((self.root / "install/.homebox.lock").is_file())

    def test_post_seeding_verification_rejects_wrong_user_count_or_unlocked_live_status(self):
        # 1. Extra user present after seeding -> SQLite verification fails and rolls back
        self._set_seed_control({"register_status": 204, "extra_users": ["intruder@evil.test"]})
        res1 = self._run_script(
            self.installer,
            {
                "AF_PACKAGE_ACTION": "install",
                "MASTER_USER": "alice",
                "AF_CONFIG_PASS": "StrongPass123!",
            },
        )
        self.assertNotEqual(res1.returncode, 0)
        self.assertIn("Post-seeding SQLite verification failed", res1.stdout + "\n" + res1.stderr)
        self.assertFalse((self.root / "install/.homebox.lock").exists())
        self.assertFalse((self.root / "opt/homebox").exists())

        # 2. Live /api/v1/status still reports allowRegistration=true -> fails and rolls back
        self._set_seed_control(None)
        res2 = self._run_script(
            self.installer,
            {
                "AF_PACKAGE_ACTION": "install",
                "MASTER_USER": "alice",
                "AF_CONFIG_PASS": "StrongPass123!",
                "TEST_LIVE_STATUS_ALLOW_REG": "true",
            },
        )
        self.assertNotEqual(res2.returncode, 0)
        self.assertIn("/api/v1/status verification failed", res2.stdout + "\n" + res2.stderr)
        self.assertFalse((self.root / "install/.homebox.lock").exists())
        self.assertFalse((self.root / "opt/homebox").exists())

    def test_non_loopback_bind_disables_trust_proxy(self):
        res = self._run_script(
            self.installer,
            {
                "AF_PACKAGE_ACTION": "install",
                "AF_BIND_ADDRESS": "0.0.0.0",
                "MASTER_USER": "alice",
                "AF_CONFIG_PASS": "StrongPass123!",
            },
        )
        self.assertEqual(res.returncode, 0, f"stdout:\n{res.stdout}\nstderr:\n{res.stderr}")
        cfg = _parse_env_file(self.root / "etc/homebox/homebox.env")
        self.assertEqual(cfg["HBOX_WEB_HOST"], "0.0.0.0")
        self.assertEqual(cfg["HBOX_OPTIONS_TRUST_PROXY"], "false")
        self.assertIn("HBOX_OPTIONS_TRUST_PROXY=false", res.stdout + "\n" + res.stderr)

    def test_update_preserves_port_or_applies_explicit_port_and_registration_override(self):
        # 1. Fresh install v0.27.0 on custom port 8499
        res1 = self._run_script(
            self.installer,
            {
                "AF_PACKAGE_ACTION": "install",
                "TEST_VERSION": "0.27.0",
                "AF_APP_PORT": "8499",
                "MASTER_USER": "alice",
                "AF_CONFIG_PASS": "InitialPass123!",
            },
        )
        self.assertEqual(res1.returncode, 0, res1.stderr)
        orig_cfg = _parse_env_file(self.root / "etc/homebox/homebox.env")
        orig_pepper = orig_cfg["HBOX_AUTH_API_KEY_PEPPER"]
        self.assertEqual(orig_cfg["HBOX_WEB_PORT"], "8499")
        self.assertEqual(orig_cfg["HBOX_OPTIONS_ALLOW_REGISTRATION"], "false")

        # Populate WAL + SHM + large attachment under /var/lib/homebox/data
        db_file = self.root / "var/lib/homebox/homebox.db"
        orig_db_bytes = db_file.read_bytes()
        (self.root / "var/lib/homebox/homebox.db-wal").write_bytes(b"wal-bytes")
        (self.root / "var/lib/homebox/homebox.db-shm").write_bytes(b"shm-bytes")
        attach_dir = self.root / "var/lib/homebox/data/photos"
        attach_dir.mkdir(parents=True, exist_ok=True)
        attach_file = attach_dir / "receipt.jpg"
        attach_file.write_bytes(b"JPEG-ATTACHMENT-SENTINEL")

        (self.root / "register.jsonl").unlink(missing_ok=True)
        (self.root / "readiness.log").unlink(missing_ok=True)
        pre_update_backups = {p.name for p in (self.root / "opt").glob("homebox.af-backup.*")}

        # 2. Update to v0.27.1 WITHOUT AF_APP_PORT -> preserves 8499 and registration=false
        res2 = self._run_script(
            self.installer,
            {
                "AF_PACKAGE_ACTION": "update",
                "TEST_VERSION": "0.27.1",
            },
        )
        self.assertEqual(res2.returncode, 0, f"stdout:\n{res2.stdout}\nstderr:\n{res2.stderr}")
        new_cfg = _parse_env_file(self.root / "etc/homebox/homebox.env")
        self.assertEqual(new_cfg["HBOX_WEB_PORT"], "8499")
        self.assertEqual(new_cfg["HBOX_AUTH_API_KEY_PEPPER"], orig_pepper)
        self.assertEqual(new_cfg["HBOX_OPTIONS_ALLOW_REGISTRATION"], "false")
        self.assertEqual((self.root / "opt/homebox/.af-version").read_text(encoding="utf-8").strip(), "0.27.1")
        self.assertEqual(db_file.read_bytes(), orig_db_bytes)
        self.assertEqual(attach_file.read_bytes(), b"JPEG-ATTACHMENT-SENTINEL")
        self.assertFalse((self.root / "register.jsonl").exists())

        probes = (self.root / "readiness.log").read_text(encoding="utf-8").splitlines()
        self.assertTrue(any(p == "http://127.0.0.1:8499/api/v1/status" for p in probes))

        # Rollback backup snapshotted DB + WAL + SHM + env, NOT attachments
        new_backups = [
            p for p in (self.root / "opt").glob("homebox.af-backup.*")
            if p.name not in pre_update_backups
        ]
        self.assertEqual(len(new_backups), 1)
        latest_backup = new_backups[0]
        self.assertTrue((latest_backup / "data-0").is_file())
        self.assertEqual((latest_backup / "data-0").read_bytes(), orig_db_bytes)
        self.assertFalse(any(p.name == "receipt.jpg" for p in latest_backup.rglob("*")))

        # 3. Update WITH explicit different AF_APP_PORT=08511 + AF_HOMEBOX_ALLOW_REGISTRATION=true
        (self.root / "readiness.log").unlink(missing_ok=True)
        res3 = self._run_script(
            self.installer,
            {
                "AF_PACKAGE_ACTION": "update",
                "TEST_VERSION": "0.27.1",
                "AF_APP_PORT": "08511",
                "AF_HOMEBOX_ALLOW_REGISTRATION": "true",
            },
        )
        self.assertEqual(res3.returncode, 0, f"stdout:\n{res3.stdout}\nstderr:\n{res3.stderr}")
        upd_cfg = _parse_env_file(self.root / "etc/homebox/homebox.env")
        self.assertEqual(upd_cfg["HBOX_WEB_PORT"], "8511")
        self.assertEqual(upd_cfg["HBOX_OPTIONS_ALLOW_REGISTRATION"], "true")
        self.assertEqual(upd_cfg["HBOX_AUTH_API_KEY_PEPPER"], orig_pepper)
        probes3 = (self.root / "readiness.log").read_text(encoding="utf-8").splitlines()
        self.assertTrue(any(p == "http://127.0.0.1:8511/api/v1/status" for p in probes3))

    def test_env_lost_with_retained_db_defaults_registration_false_and_warns_pepper(self):
        # Pre-seed an existing SQLite DB with NO homebox.env (simulating lost env file)
        db_file = self.root / "var/lib/homebox/homebox.db"
        _create_sqlite_db(db_file, ["existing@example.test"])
        self.assertFalse((self.root / "etc/homebox/homebox.env").exists())

        res = self._run_script(
            self.installer,
            {"AF_PACKAGE_ACTION": "reinstall"},
        )
        self.assertEqual(res.returncode, 0, f"stdout:\n{res.stdout}\nstderr:\n{res.stderr}")
        cfg = _parse_env_file(self.root / "etc/homebox/homebox.env")
        self.assertEqual(cfg["HBOX_OPTIONS_ALLOW_REGISTRATION"], "false")
        self.assertGreaterEqual(len(cfg["HBOX_AUTH_API_KEY_PEPPER"]), 32)
        self.assertFalse((self.root / "register.jsonl").exists())
        combined = res.stdout + "\n" + res.stderr
        self.assertIn("HBOX_AUTH_API_KEY_PEPPER", combined)
        self.assertIn("invalidated", combined)

    def test_non_sqlite_database_driver_refused_with_clear_reason(self):
        # 1. Retained PostgreSQL config in homebox.env -> refused before stopping service or downloading
        env_path = self.root / "etc/homebox/homebox.env"
        env_path.parent.mkdir(parents=True, exist_ok=True)
        env_path.write_text(
            "HBOX_DATABASE_DRIVER=postgres\n"
            "HBOX_DATABASE_HOST=127.0.0.1\n"
            "HBOX_DATABASE_PORT=5432\n"
            "HBOX_WEB_PORT=8459\n"
            "HBOX_AUTH_API_KEY_PEPPER=" + ("p" * 48) + "\n",
            encoding="utf-8",
        )
        res = self._run_script(self.installer, {"AF_PACKAGE_ACTION": "update"})
        self.assertNotEqual(res.returncode, 0)
        combined = res.stdout + "\n" + res.stderr
        self.assertIn("postgres", combined)
        self.assertIn("not SQLite", combined)
        curl_calls = [r for r in self._read_sh_commands() if r[0] == "curl"]
        self.assertEqual(curl_calls, [])

        # 2. Fresh install with HBOX_DATABASE_DRIVER=postgres env var -> refused
        env_path.unlink()
        res2 = self._run_script(
            self.installer,
            {
                "AF_PACKAGE_ACTION": "install",
                "HBOX_DATABASE_DRIVER": "postgres",
                "MASTER_USER": "alice",
                "AF_CONFIG_PASS": "StrongPass123!",
            },
        )
        self.assertNotEqual(res2.returncode, 0)
        self.assertIn("postgres", res2.stdout + "\n" + res2.stderr)

    def test_readiness_attempts_arg_respected_and_rollback_works(self):
        # 1. Invalid AF_READINESS_ATTEMPTS rejected early with clear reason
        res_bad = self._run_script(
            self.installer,
            {
                "AF_PACKAGE_ACTION": "install",
                "AF_READINESS_ATTEMPTS": "0",
                "MASTER_USER": "alice",
                "AF_CONFIG_PASS": "StrongPass123!",
            },
        )
        self.assertNotEqual(res_bad.returncode, 0)
        self.assertIn("AF_READINESS_ATTEMPTS", res_bad.stdout + "\n" + res_bad.stderr)

        # 2. Fresh install readiness failure with AF_READINESS_ATTEMPTS=3 -> exactly 3 probes, full rollback
        res_fresh = self._run_script(
            self.installer,
            {
                "AF_PACKAGE_ACTION": "install",
                "AF_READINESS_ATTEMPTS": "3",
                "TEST_FAILURE": "readiness",
                "MASTER_USER": "alice",
                "AF_CONFIG_PASS": "StrongPass123!",
            },
        )
        self.assertNotEqual(res_fresh.returncode, 0)
        probes = (self.root / "readiness.log").read_text(encoding="utf-8").splitlines()
        self.assertEqual(len(probes), 3, f"Expected exactly 3 readiness attempts, got {len(probes)}")
        self.assertFalse((self.root / "install/.homebox.lock").exists())
        self.assertFalse((self.root / "opt/homebox").exists())
        self.assertFalse((self.root / "etc/systemd/system/af-homebox.service").exists())

        # 3. Install 0.27.0 cleanly, then fail readiness on update to 0.27.1 -> rolls back to 0.27.0
        res_ok = self._run_script(
            self.installer,
            {
                "AF_PACKAGE_ACTION": "install",
                "TEST_VERSION": "0.27.0",
                "AF_APP_PORT": "8459",
                "MASTER_USER": "alice",
                "AF_CONFIG_PASS": "StrongPass123!",
            },
        )
        self.assertEqual(res_ok.returncode, 0, res_ok.stderr)
        db_file = self.root / "var/lib/homebox/homebox.db"
        orig_db = db_file.read_bytes()
        orig_env = (self.root / "etc/homebox/homebox.env").read_text(encoding="utf-8")

        (self.root / "readiness.log").unlink(missing_ok=True)
        res_upd = self._run_script(
            self.installer,
            {
                "AF_PACKAGE_ACTION": "update",
                "TEST_VERSION": "0.27.1",
                "AF_READINESS_ATTEMPTS": "2",
                "TEST_FAILURE": "readiness",
            },
        )
        self.assertNotEqual(res_upd.returncode, 0)
        upd_probes = (self.root / "readiness.log").read_text(encoding="utf-8").splitlines()
        self.assertEqual(len(upd_probes), 2)
        self.assertEqual((self.root / "opt/homebox/.af-version").read_text(encoding="utf-8").strip(), "0.27.0")
        self.assertIn('VERSION = "0.27.0"', (self.root / "opt/homebox/homebox").read_text(encoding="utf-8"))
        self.assertEqual(db_file.read_bytes(), orig_db)
        self.assertEqual((self.root / "etc/homebox/homebox.env").read_text(encoding="utf-8"), orig_env)
        self.assertTrue((self.root / ".svc-af-homebox.running").exists())

    def test_checksum_mismatch_disagreement_and_missing_fail_closed_with_reason(self):
        cases = [
            ("mismatch", "Verified download failed"),
            ("api_disagrees", "SHA-256 mismatch between checksums.txt and GitHub release asset digest"),
            ("missing", "No valid 64-hex SHA-256 checksum available"),
        ]
        for mode, expected_reason in cases:
            with self.subTest(checksum_mode=mode):
                res = self._run_script(
                    self.installer,
                    {
                        "AF_PACKAGE_ACTION": "install",
                        "TEST_CHECKSUM_MODE": mode,
                        "MASTER_USER": "alice",
                        "AF_CONFIG_PASS": "StrongPass123!",
                    },
                )
                self.assertNotEqual(res.returncode, 0, f"Expected failure for mode={mode}")
                self.assertIn(expected_reason, res.stdout + "\n" + res.stderr)
                self.assertFalse((self.root / "install/.homebox.lock").exists())
                self.assertFalse((self.root / "opt/homebox").exists())

    def test_downgrade_rejected_before_stopping_service(self):
        res1 = self._run_script(
            self.installer,
            {
                "AF_PACKAGE_ACTION": "install",
                "TEST_VERSION": "0.27.1",
                "MASTER_USER": "alice",
                "AF_CONFIG_PASS": "StrongPass123!",
            },
        )
        self.assertEqual(res1.returncode, 0, res1.stderr)
        (self.root / "sh-commands.log").unlink(missing_ok=True)

        res2 = self._run_script(
            self.installer,
            {
                "AF_PACKAGE_ACTION": "update",
                "TEST_VERSION": "0.27.0",
            },
        )
        self.assertNotEqual(res2.returncode, 0)
        self.assertIn("downgrade", (res2.stdout + "\n" + res2.stderr).lower())
        self.assertEqual((self.root / "opt/homebox/.af-version").read_text(encoding="utf-8").strip(), "0.27.1")
        stop_calls = [
            r for r in self._read_sh_commands()
            if r[0] == "systemctl" and "stop" in r[1].split()
        ]
        self.assertEqual(stop_calls, [], "Service must not be stopped when downgrade check fails")
        self.assertTrue((self.root / ".svc-af-homebox.running").exists())

    def test_symlinked_runtime_paths_rejected_with_reason(self):
        outside = self.root / "outside-target"
        outside.mkdir()
        (self.root / "var/lib/homebox").mkdir(parents=True)
        (self.root / "var/lib/homebox/data").symlink_to(outside)

        res = self._run_script(
            self.installer,
            {
                "AF_PACKAGE_ACTION": "install",
                "MASTER_USER": "alice",
                "AF_CONFIG_PASS": "StrongPass123!",
            },
        )
        self.assertNotEqual(res.returncode, 0)
        self.assertIn("symlink", (res.stdout + "\n" + res.stderr).lower())
        self.assertFalse((self.root / "install/.homebox.lock").exists())
        self.assertFalse((self.root / "opt/homebox").exists())

    def test_unsupported_architecture_rejected_early_with_reason(self):
        res = self._run_script(
            self.installer,
            {
                "AF_PACKAGE_ACTION": "install",
                "TEST_ARCH": "armhf",
                "MASTER_USER": "alice",
                "AF_CONFIG_PASS": "StrongPass123!",
            },
        )
        self.assertNotEqual(res.returncode, 0)
        self.assertIn("Unsupported architecture", res.stdout + "\n" + res.stderr)
        self.assertFalse((self.root / "install/.homebox.lock").exists())
        curl_calls = [r for r in self._read_sh_commands() if r[0] == "curl"]
        self.assertEqual(curl_calls, [])

    def test_retained_uninstall_reinstall_and_delete_data_purges_custom_paths(self):
        # 1. Fresh install
        res1 = self._run_script(
            self.installer,
            {
                "AF_PACKAGE_ACTION": "install",
                "AF_APP_PORT": "8477",
                "MASTER_USER": "alice",
                "AF_CONFIG_PASS": "PurgeTestPass123!",
            },
        )
        self.assertEqual(res1.returncode, 0, res1.stderr)
        orig_pepper = _parse_env_file(self.root / "etc/homebox/homebox.env")["HBOX_AUTH_API_KEY_PEPPER"]

        # Configure BOTH:
        #   (a) a pre-existing operator-owned custom SQLite DB dir (depth >= 3, homebox-owned):
        #       must NOT be chowned, must NOT be recorded in .af-managed-paths, and must SURVIVE DELETE_DATA=true.
        #   (b) a non-existent custom storage dir (depth >= 3):
        #       installer creates it, records ONLY it in .af-managed-paths, and DELETE_DATA=true purges it.
        custom_db_dir = self.root / "var/lib/homebox-custom"
        custom_db = custom_db_dir / "custom.db"
        _create_sqlite_db(custom_db, ["alice@aetherflow.local"])
        (custom_db_dir / "custom.db-wal").write_bytes(b"custom-wal")
        # Simulate pre-existing directory already owned by homebox:homebox
        with (self.root / ".mock-owners.tsv").open("a", encoding="utf-8") as fh:
            fh.write(f"homebox:homebox\t1\t{custom_db_dir}\n")

        managed_storage_base = self.root / "srv/homebox/managed-store"
        self.assertFalse(managed_storage_base.exists())

        env_path = self.root / "etc/homebox/homebox.env"
        env_text = env_path.read_text(encoding="utf-8")
        env_text = env_text.replace(
            f"HBOX_DATABASE_SQLITE_PATH={self.root}/var/lib/homebox/homebox.db?",
            f"HBOX_DATABASE_SQLITE_PATH={custom_db}?",
        )
        env_text = env_text.replace(
            f"HBOX_STORAGE_CONN_STRING=file://{self.root}/var/lib/homebox?no_tmp_dir=true",
            f"HBOX_STORAGE_CONN_STRING=file://{managed_storage_base}?no_tmp_dir=true",
        )
        env_path.write_text(env_text, encoding="utf-8")
        (self.root / "sh-commands.log").unlink(missing_ok=True)

        # Finding 5 (LEAD decision): With existing homebox.env/lock, a missing custom
        # directory MUST fail closed before stopping anything unless AF_HOMEBOX_RECREATE_MISSING=1.
        res_upd_blocked = self._run_script(self.installer, {"AF_PACKAGE_ACTION": "update"})
        self.assertNotEqual(res_upd_blocked.returncode, 0)
        combined_blocked = res_upd_blocked.stdout + "\n" + res_upd_blocked.stderr
        self.assertIn("not mounted", combined_blocked)
        self.assertIn("AF_HOMEBOX_RECREATE_MISSING=1", combined_blocked)
        self.assertFalse(managed_storage_base.exists())
        stop_calls_blocked = [r for r in self._read_sh_commands() if r[0] == "systemctl" and "stop" in r[1].split()]
        self.assertEqual(stop_calls_blocked, [], "Service must not be stopped when missing custom dir fails closed")
        (self.root / "sh-commands.log").unlink(missing_ok=True)

        # With explicit AF_HOMEBOX_RECREATE_MISSING=1, installer creates managed_storage_base and records
        # both the custom dir and its newly created intermediate parent (srv/homebox) with st_dev/st_ino.
        res_upd = self._run_script(
            self.installer,
            {
                "AF_PACKAGE_ACTION": "update",
                "AF_HOMEBOX_RECREATE_MISSING": "1",
            },
        )
        self.assertEqual(res_upd.returncode, 0, f"stdout:\n{res_upd.stdout}\nstderr:\n{res_upd.stderr}")
        self.assertTrue((managed_storage_base / "data").is_dir())
        managed_paths = self.root / "etc/homebox/.af-managed-paths"
        self.assertTrue(managed_paths.is_file())
        st_store = os.lstat(managed_storage_base)
        st_parent = os.lstat(managed_storage_base.parent)
        recorded_lines = [ln.strip() for ln in managed_paths.read_text(encoding="utf-8").splitlines() if ln.strip()]
        expected_dir_rec = f"dir\t{st_store.st_dev}\t{st_store.st_ino}\t{managed_storage_base}"
        expected_parent_rec = f"parent\t{st_parent.st_dev}\t{st_parent.st_ino}\t{managed_storage_base.parent}"
        self.assertEqual(recorded_lines, [expected_dir_rec, expected_parent_rec])
        self.assertNotIn(str(custom_db_dir), "\n".join(recorded_lines))
        self.assertNotIn(str(custom_db), "\n".join(recorded_lines))
        # Pre-existing custom_db_dir must never have been chowned
        chown_rows = [r for r in self._read_sh_commands() if r[0] == "chown"]
        self.assertFalse(
            any(str(custom_db_dir) in r[1] for r in chown_rows),
            f"Pre-existing custom dir was unexpectedly chowned: {chown_rows}",
        )

        # 2. Ordinary uninstall (DELETE_DATA=false) retains DB, custom DB, managed storage, env, and user
        rem1 = self._run_script(self.remover, {"DELETE_DATA": "false"})
        self.assertEqual(rem1.returncode, 0, f"stdout:\n{rem1.stdout}\nstderr:\n{rem1.stderr}")
        self.assertFalse((self.root / "opt/homebox").exists())
        self.assertFalse((self.root / "etc/systemd/system/af-homebox.service").exists())
        self.assertFalse((self.root / "install/.homebox.lock").exists())
        self.assertTrue((self.root / "install/.homebox.retained").is_file())
        self.assertTrue(custom_db.is_file())
        self.assertTrue((managed_storage_base / "data").is_dir())
        self.assertTrue(env_path.is_file())
        state = json.loads((self.root / ".mock-state.json").read_text(encoding="utf-8"))
        self.assertIn("homebox", state.get("users", []))

        # 3. Reinstall after retained uninstall preserves pepper, port, custom DB, managed manifest, and does not re-register
        (self.root / "register.jsonl").unlink(missing_ok=True)
        res2 = self._run_script(
            self.installer,
            {
                "AF_PACKAGE_ACTION": "install",
                "MASTER_USER": "alice",
                "AF_CONFIG_PASS": "PurgeTestPass123!",
            },
        )
        self.assertEqual(res2.returncode, 0, res2.stderr)
        self.assertEqual(
            _parse_env_file(env_path)["HBOX_AUTH_API_KEY_PEPPER"],
            orig_pepper,
        )
        self.assertEqual(_parse_env_file(env_path)["HBOX_WEB_PORT"], "8477")
        self.assertFalse((self.root / "register.jsonl").exists())
        # Manifest retains installer-created managed_storage_base and its parent with original dev/ino across reinstall
        self.assertEqual(
            [ln.strip() for ln in managed_paths.read_text(encoding="utf-8").splitlines() if ln.strip()],
            [expected_dir_rec, expected_parent_rec],
        )

        # 4. Explicit purge (DELETE_DATA=true) removes default dirs, installer-created custom storage dir,
        #    AND its now-empty installer-created parent dir (srv/homebox), while preserving pre-existing custom_db_dir!
        rem2 = self._run_script(self.remover, {"DELETE_DATA": "true"})
        self.assertEqual(rem2.returncode, 0, f"stdout:\n{rem2.stdout}\nstderr:\n{rem2.stderr}")
        self.assertFalse((self.root / "opt/homebox").exists())
        self.assertEqual(list((self.root / "opt").glob("homebox.af-backup.*")), [])
        self.assertFalse((self.root / "var/lib/homebox").exists())
        self.assertFalse((self.root / "etc/homebox").exists())
        self.assertFalse(managed_storage_base.exists())
        self.assertFalse(managed_storage_base.parent.exists(), "Empty installer-created parent dir should be rmdir'd")
        self.assertTrue(custom_db.is_file(), "Pre-existing operator custom DB must not be purged")
        self.assertTrue((custom_db_dir / "custom.db-wal").is_file())
        self.assertFalse((self.root / "install/.homebox.lock").exists())
        self.assertFalse((self.root / "install/.homebox.retained").exists())
        state = json.loads((self.root / ".mock-state.json").read_text(encoding="utf-8"))
        self.assertNotIn("homebox", state.get("users", []))
        self.assertNotIn("homebox", state.get("groups", []))
        self.assertEqual(state.get("purged_user"), "homebox")

    def test_symlinked_seed_socket_rejected_and_rolled_back(self):
        # NIT 9: symlinked Unix seeding socket must be rejected with clear reason and rolled back
        self._set_seed_control({"symlink_socket": True})
        res = self._run_script(
            self.installer,
            {
                "AF_PACKAGE_ACTION": "install",
                "MASTER_USER": "alice",
                "AF_CONFIG_PASS": "StrongPass123!",
            },
        )
        self._set_seed_control(None)
        self.assertNotEqual(res.returncode, 0)
        self.assertIn("symlinked", (res.stdout + "\n" + res.stderr).lower())
        self.assertFalse((self.root / "install/.homebox.lock").exists())
        self.assertFalse((self.root / "opt/homebox").exists())
        self.assertFalse((self.root / "run/af-homebox-seed").exists())

    def test_custom_paths_reject_protected_shallow_unknown_storage_and_non_db_names(self):
        # MAJ 2 + MIN 4: protected/shallow DB dirs, non-.db filenames, and unsupported storage URLs refused early
        env_path = self.root / "etc/homebox/homebox.env"
        env_path.parent.mkdir(parents=True, exist_ok=True)
        pepper = "p" * 48
        cases = [
            (
                "protected-var-lib",
                f"HBOX_DATABASE_SQLITE_PATH={self.root}/var/lib/homebox.db\n"
                f"HBOX_STORAGE_CONN_STRING=file://{self.root}/var/lib/homebox?no_tmp_dir=true\n"
                "HBOX_STORAGE_PREFIX_PATH=data\n",
                "protected",
            ),
            (
                "shallow-srv-shared",
                f"HBOX_DATABASE_SQLITE_PATH={self.root}/srv/shared/homebox.db\n"
                f"HBOX_STORAGE_CONN_STRING=file://{self.root}/var/lib/homebox?no_tmp_dir=true\n"
                "HBOX_STORAGE_PREFIX_PATH=data\n",
                "shallow",
            ),
            (
                "protected-etc-tree",
                f"HBOX_DATABASE_SQLITE_PATH={self.root}/etc/homebox/sub/homebox.db\n"
                f"HBOX_STORAGE_CONN_STRING=file://{self.root}/var/lib/homebox?no_tmp_dir=true\n"
                "HBOX_STORAGE_PREFIX_PATH=data\n",
                "protected",
            ),
            (
                "protected-home-tree",
                f"HBOX_DATABASE_SQLITE_PATH={self.root}/home/alice/homebox/homebox.db\n"
                f"HBOX_STORAGE_CONN_STRING=file://{self.root}/var/lib/homebox?no_tmp_dir=true\n"
                "HBOX_STORAGE_PREFIX_PATH=data\n",
                "protected",
            ),
            (
                "non-db-extension",
                f"HBOX_DATABASE_SQLITE_PATH={self.root}/var/lib/homebox/custom.sqlite3\n"
                f"HBOX_STORAGE_CONN_STRING=file://{self.root}/var/lib/homebox?no_tmp_dir=true\n"
                "HBOX_STORAGE_PREFIX_PATH=data\n",
                ".db",
            ),
            (
                "unsupported-s3-storage",
                f"HBOX_DATABASE_SQLITE_PATH={self.root}/var/lib/homebox/homebox.db\n"
                "HBOX_STORAGE_CONN_STRING=s3://my-bucket?region=us-east-1\n"
                "HBOX_STORAGE_PREFIX_PATH=.data\n",
                "HBOX_STORAGE_CONN_STRING",
            ),
            (
                "unsupported-file-netloc",
                f"HBOX_DATABASE_SQLITE_PATH={self.root}/var/lib/homebox/homebox.db\n"
                f"HBOX_STORAGE_CONN_STRING=file://localhost{self.root}/srv/homebox/store\n"
                "HBOX_STORAGE_PREFIX_PATH=data\n",
                "HBOX_STORAGE_CONN_STRING",
            ),
            (
                "traversal-relative-storage",
                f"HBOX_DATABASE_SQLITE_PATH={self.root}/var/lib/homebox/homebox.db\n"
                "HBOX_STORAGE_CONN_STRING=file:///./../../escape\n"
                "HBOX_STORAGE_PREFIX_PATH=.data\n",
                "HBOX_STORAGE_CONN_STRING",
            ),
            (
                "double-slash-storage-etc-bypass",
                f"HBOX_DATABASE_SQLITE_PATH={self.root}/var/lib/homebox/homebox.db\n"
                "HBOX_STORAGE_CONN_STRING=file:////etc/systemd/system/ssh.service.d\n"
                "HBOX_STORAGE_PREFIX_PATH=data\n",
                "non-canonical",
            ),
            (
                "triple-slash-storage-etc-bypass",
                f"HBOX_DATABASE_SQLITE_PATH={self.root}/var/lib/homebox/homebox.db\n"
                "HBOX_STORAGE_CONN_STRING=file://///etc/systemd/system/ssh.service.d\n"
                "HBOX_STORAGE_PREFIX_PATH=data\n",
                "non-canonical",
            ),
            (
                "percent-encoded-double-slash-storage",
                f"HBOX_DATABASE_SQLITE_PATH={self.root}/var/lib/homebox/homebox.db\n"
                "HBOX_STORAGE_CONN_STRING=file:///%2fetc/systemd/system/ssh.service.d\n"
                "HBOX_STORAGE_PREFIX_PATH=data\n",
                "non-canonical",
            ),
            (
                "double-slash-db-etc-bypass",
                "HBOX_DATABASE_SQLITE_PATH=//etc/systemd/system/evil.db\n"
                f"HBOX_STORAGE_CONN_STRING=file://{self.root}/var/lib/homebox?no_tmp_dir=true\n"
                "HBOX_STORAGE_PREFIX_PATH=data\n",
                "HBOX_DATABASE_SQLITE_PATH",
            ),
            (
                "interior-double-slash-db",
                f"HBOX_DATABASE_SQLITE_PATH={self.root}/etc//systemd/system/evil.db\n"
                f"HBOX_STORAGE_CONN_STRING=file://{self.root}/var/lib/homebox?no_tmp_dir=true\n"
                "HBOX_STORAGE_PREFIX_PATH=data\n",
                "HBOX_DATABASE_SQLITE_PATH",
            ),
            (
                "dot-segment-non-canonical-db",
                f"HBOX_DATABASE_SQLITE_PATH={self.root}/srv/homebox/./data/homebox.db\n"
                f"HBOX_STORAGE_CONN_STRING=file://{self.root}/var/lib/homebox?no_tmp_dir=true\n"
                "HBOX_STORAGE_PREFIX_PATH=data\n",
                "HBOX_DATABASE_SQLITE_PATH",
            ),
            (
                "archive-backup-prefix-db",
                f"HBOX_DATABASE_SQLITE_PATH={self.root}/opt/homebox.af-backup.old123/data/homebox.db\n"
                f"HBOX_STORAGE_CONN_STRING=file://{self.root}/var/lib/homebox?no_tmp_dir=true\n"
                "HBOX_STORAGE_PREFIX_PATH=data\n",
                ".af-backup.",
            ),
            (
                "archive-backup-prefix-storage",
                f"HBOX_DATABASE_SQLITE_PATH={self.root}/var/lib/homebox/homebox.db\n"
                f"HBOX_STORAGE_CONN_STRING=file://{self.root}/opt/homebox.af-backup.old123/store?no_tmp_dir=true\n"
                "HBOX_STORAGE_PREFIX_PATH=data\n",
                ".af-backup.",
            ),
        ]
        for label, body, expected_reason in cases:
            with self.subTest(case=label):
                (self.root / "sh-commands.log").unlink(missing_ok=True)
                env_path.write_text(
                    "HBOX_DATABASE_DRIVER=sqlite3\n"
                    "HBOX_WEB_PORT=8459\n"
                    "HBOX_OPTIONS_ALLOW_REGISTRATION=false\n"
                    f"HBOX_AUTH_API_KEY_PEPPER={pepper}\n"
                    + body,
                    encoding="utf-8",
                )
                res = self._run_script(self.installer, {"AF_PACKAGE_ACTION": "update"})
                self.assertNotEqual(res.returncode, 0, f"Expected refusal for {label}")
                combined = (res.stdout + "\n" + res.stderr).lower()
                self.assertIn(expected_reason.lower(), combined, f"{label}: output was:\n{combined}")
                chown_calls = [r for r in self._read_sh_commands() if r[0] == "chown"]
                self.assertEqual(chown_calls, [], f"{label}: must not chown before validation")
                curl_calls = [r for r in self._read_sh_commands() if r[0] == "curl"]
                self.assertEqual(curl_calls, [], f"{label}: must fail before downloading")

    def test_upstream_relative_storage_file_dot_slash_parsed_relative_to_data_dir(self):
        # MAJ 2: file:///./ with omitted prefix defaults to <APP_DATA_DIR>/.data (matching upstream v0.27.x)
        env_path = self.root / "etc/homebox/homebox.env"
        env_path.parent.mkdir(parents=True, exist_ok=True)
        default_rel_db = self.root / "var/lib/homebox/.data/homebox.db"
        _create_sqlite_db(default_rel_db, ["alice@aetherflow.local"])
        env_path.write_text(
            "HBOX_DATABASE_DRIVER=sqlite3\n"
            "HBOX_WEB_PORT=8459\n"
            "HBOX_STORAGE_CONN_STRING=file:///./\n"
            "HBOX_OPTIONS_ALLOW_REGISTRATION=false\n"
            f"HBOX_AUTH_API_KEY_PEPPER={'p' * 48}\n",
            encoding="utf-8",
        )
        res = self._run_script(self.installer, {"AF_PACKAGE_ACTION": "update"})
        self.assertEqual(res.returncode, 0, f"stdout:\n{res.stdout}\nstderr:\n{res.stderr}")
        self.assertTrue((self.root / "var/lib/homebox/.data").is_dir())
        # Relative storage inside APP_DATA_DIR does not need a custom managed-paths manifest
        self.assertFalse((self.root / "etc/homebox/.af-managed-paths").exists())

    def test_update_missing_allow_registration_writes_false_and_verifies_live_lockdown(self):
        # MIN 3: upstream defaults HBOX_OPTIONS_ALLOW_REGISTRATION to true; update with missing key
        # must write explicit false, warn, verify live /api/v1/status lockdown, and report live state.
        res1 = self._run_script(
            self.installer,
            {
                "AF_PACKAGE_ACTION": "install",
                "TEST_VERSION": "0.27.0",
                "MASTER_USER": "alice",
                "AF_CONFIG_PASS": "StrongPass123!",
            },
        )
        self.assertEqual(res1.returncode, 0, res1.stderr)
        env_path = self.root / "etc/homebox/homebox.env"
        lines = [
            ln for ln in env_path.read_text(encoding="utf-8").splitlines()
            if not ln.strip().startswith("HBOX_OPTIONS_ALLOW_REGISTRATION=")
        ]
        env_path.write_text("\n".join(lines) + "\n", encoding="utf-8")

        # 1. If live /api/v1/status still reports allowRegistration=true on update -> fails and rolls back!
        res_fail = self._run_script(
            self.installer,
            {
                "AF_PACKAGE_ACTION": "update",
                "TEST_VERSION": "0.27.1",
                "TEST_LIVE_STATUS_ALLOW_REG": "true",
            },
        )
        self.assertNotEqual(res_fail.returncode, 0)
        self.assertIn("/api/v1/status verification failed", res_fail.stdout + "\n" + res_fail.stderr)
        self.assertEqual((self.root / "opt/homebox/.af-version").read_text(encoding="utf-8").strip(), "0.27.0")

        # 2. Normal update with missing HBOX_OPTIONS_ALLOW_REGISTRATION -> writes explicit false + warns + reports live state
        res_ok = self._run_script(
            self.installer,
            {
                "AF_PACKAGE_ACTION": "update",
                "TEST_VERSION": "0.27.1",
            },
        )
        self.assertEqual(res_ok.returncode, 0, f"stdout:\n{res_ok.stdout}\nstderr:\n{res_ok.stderr}")
        cfg = _parse_env_file(env_path)
        self.assertEqual(cfg["HBOX_OPTIONS_ALLOW_REGISTRATION"], "false")
        combined = res_ok.stdout + "\n" + res_ok.stderr
        self.assertIn("missing from", combined)
        self.assertIn("live registration=false", res_ok.stdout)

    def test_existing_env_and_lock_with_missing_db_fails_closed_or_reseeds_or_opts_in(self):
        # Finding 5 (LEAD decision): When env/lock exist and SQLite DB is missing, fail closed
        # BEFORE stopping anything (even with MASTER_USER/MASTER_PASS or AF_HOMEBOX_ALLOW_REGISTRATION=true)
        # unless AF_HOMEBOX_RECREATE_MISSING=1 is set explicitly.
        res1 = self._run_script(
            self.installer,
            {
                "AF_PACKAGE_ACTION": "install",
                "MASTER_USER": "alice",
                "AF_CONFIG_PASS": "StrongPass123!",
            },
        )
        self.assertEqual(res1.returncode, 0, res1.stderr)
        db_file = self.root / "var/lib/homebox/homebox.db"
        self.assertTrue(db_file.is_file())
        db_file.unlink()
        (self.root / "var/lib/aetherflow/.master.creds").unlink(missing_ok=True)
        (self.root / "register.jsonl").unlink(missing_ok=True)
        (self.root / "sh-commands.log").unlink(missing_ok=True)

        # 1a. Even WITH MASTER_USER/MASTER_PASS (like af-runner passes), missing DB fails closed without AF_HOMEBOX_RECREATE_MISSING=1
        res_fail_runner = self._run_script(
            self.installer,
            {
                "AF_PACKAGE_ACTION": "update",
                "MASTER_USER": "bob",
                "MASTER_PASS": "ReseedPass123!",
            },
        )
        self.assertNotEqual(res_fail_runner.returncode, 0)
        combined_runner = res_fail_runner.stdout + "\n" + res_fail_runner.stderr
        self.assertIn("not mounted", combined_runner)
        self.assertIn("AF_HOMEBOX_RECREATE_MISSING=1", combined_runner)
        self.assertFalse(db_file.exists())
        self.assertEqual(
            [r for r in self._read_sh_commands() if r[0] == "systemctl" and "stop" in r[1].split()],
            [],
            "Must fail closed before stopping service",
        )

        # 1b. With AF_HOMEBOX_RECREATE_MISSING=1 but NO credentials and NO allow-registration -> still fails closed
        res_fail_nocreds = self._run_script(
            self.installer,
            {
                "AF_PACKAGE_ACTION": "update",
                "AF_HOMEBOX_RECREATE_MISSING": "1",
            },
        )
        self.assertNotEqual(res_fail_nocreds.returncode, 0)
        combined_fail = res_fail_nocreds.stdout + "\n" + res_fail_nocreds.stderr
        self.assertIn("missing or empty", combined_fail)
        self.assertIn("AF_HOMEBOX_ALLOW_REGISTRATION=true", combined_fail)
        self.assertFalse(db_file.exists())

        # 2. With AF_HOMEBOX_RECREATE_MISSING=1 and valid credentials -> warns and reseeds over Unix socket
        res_reseed = self._run_script(
            self.installer,
            {
                "AF_PACKAGE_ACTION": "update",
                "AF_HOMEBOX_RECREATE_MISSING": "1",
                "MASTER_USER": "bob",
                "MASTER_PASS": "ReseedPass123!",
            },
        )
        self.assertEqual(res_reseed.returncode, 0, f"stdout:\n{res_reseed.stdout}\nstderr:\n{res_reseed.stderr}")
        self.assertIn("Reseeding missing", res_reseed.stdout + "\n" + res_reseed.stderr)
        self.assertTrue(db_file.is_file())
        conn = sqlite3.connect(str(db_file))
        try:
            users = conn.execute("SELECT email FROM users").fetchall()
        finally:
            conn.close()
        self.assertEqual(users, [("bob@aetherflow.local",)])
        self.assertEqual(_parse_env_file(self.root / "etc/homebox/homebox.env")["HBOX_OPTIONS_ALLOW_REGISTRATION"], "false")

        # 3. Missing DB again, without credentials, WITH explicit AF_HOMEBOX_RECREATE_MISSING=1 + AF_HOMEBOX_ALLOW_REGISTRATION=true -> warns OPEN & succeeds
        db_file.unlink()
        (self.root / "var/lib/aetherflow/.master.creds").unlink(missing_ok=True)
        (self.root / "register.jsonl").unlink(missing_ok=True)
        res_open = self._run_script(
            self.installer,
            {
                "AF_PACKAGE_ACTION": "update",
                "AF_HOMEBOX_RECREATE_MISSING": "1",
                "AF_HOMEBOX_ALLOW_REGISTRATION": "true",
            },
        )
        self.assertEqual(res_open.returncode, 0, f"stdout:\n{res_open.stdout}\nstderr:\n{res_open.stderr}")
        self.assertEqual(_parse_env_file(self.root / "etc/homebox/homebox.env")["HBOX_OPTIONS_ALLOW_REGISTRATION"], "true")
        self.assertIn("OPEN", res_open.stdout + "\n" + res_open.stderr)
        self.assertFalse((self.root / "register.jsonl").exists())

    def test_remover_warns_on_manifest_errors_protected_entries_and_safe_rm_rf_refusal_and_reaches_remove_lock(self):
        # Findings 2, 5, 6: remover never hides manifest errors, refuses // paths, /etc/homebox, /srv/shared,
        # /var/lib, legacy unverified entries, and mountpoints, removes valid matching dev/ino dir, and reaches remove_lock.
        res1 = self._run_script(
            self.installer,
            {
                "AF_PACKAGE_ACTION": "install",
                "MASTER_USER": "alice",
                "AF_CONFIG_PASS": "RemoverPass123!",
            },
        )
        self.assertEqual(res1.returncode, 0, res1.stderr)

        # Case A: Symlinked manifest -> warns visibly, skips manifest, still cleans up & removes lock
        evil_target = self.root / "srv/shared"
        evil_target.mkdir(parents=True, exist_ok=True)
        (evil_target / "keep.txt").write_text("do-not-delete", encoding="utf-8")
        manifest = self.root / "etc/homebox/.af-managed-paths"
        manifest.symlink_to(evil_target / "keep.txt")

        rem_sym = self._run_script(self.remover, {"DELETE_DATA": "true"})
        self.assertEqual(rem_sym.returncode, 0, f"stdout:\n{rem_sym.stdout}\nstderr:\n{rem_sym.stderr}")
        self.assertIn("Refusing symlinked custom path manifest", rem_sym.stdout + "\n" + rem_sym.stderr)
        self.assertTrue((evil_target / "keep.txt").is_file())
        self.assertFalse((self.root / "install/.homebox.lock").exists())

        # Case B: Reinstall, then tamper manifest with // bypass, /etc/homebox, /srv/shared, /var/lib,
        # legacy entry without dev/ino, a mountpoint dir, and a valid installer-created custom dir.
        res2 = self._run_script(
            self.installer,
            {
                "AF_PACKAGE_ACTION": "install",
                "MASTER_USER": "alice",
                "AF_CONFIG_PASS": "RemoverPass123!",
            },
        )
        self.assertEqual(res2.returncode, 0, res2.stderr)

        mp_dir = self.root / "srv/homebox/mounted-data"
        mp_dir.mkdir(parents=True, exist_ok=True)
        (mp_dir / "sentinel.txt").write_text("mountpoint-data", encoding="utf-8")
        valid_dir = self.root / "srv/homebox/removable-data"
        valid_dir.mkdir(parents=True, exist_ok=True)
        (valid_dir / "old.txt").write_text("purge-me", encoding="utf-8")
        etc_other = self.root / "etc/other-app/sub"
        etc_other.mkdir(parents=True, exist_ok=True)
        (etc_other / "keep.conf").write_text("keep", encoding="utf-8")
        bkp_custom = self.root / "opt/homebox.af-backup.foreign/custom"
        bkp_custom.mkdir(parents=True, exist_ok=True)
        (bkp_custom / "keep.txt").write_text("keep-bkp", encoding="utf-8")

        def _rec(kind: str, p: Path, override_path: str | None = None) -> str:
            st = os.lstat(p)
            return f"{kind}\t{st.st_dev}\t{st.st_ino}\t{override_path or str(p)}"

        manifest.write_text(
            "\n".join([
                _rec("dir", self.root / "etc/homebox"),
                _rec("dir", etc_other),
                _rec("dir", etc_other, f"//{str(etc_other).lstrip('/')}"),
                _rec("dir", bkp_custom),
                _rec("dir", evil_target),
                _rec("dir", self.root / "var/lib"),
                f"{valid_dir}-legacy-no-dev-ino",
                _rec("dir", mp_dir),
                _rec("dir", valid_dir),
            ]) + "\n",
            encoding="utf-8",
        )

        rem_mixed = self._run_script(
            self.remover,
            {
                "DELETE_DATA": "true",
                "TEST_MOUNTPOINTS": str(mp_dir),
            },
        )
        self.assertEqual(rem_mixed.returncode, 0, f"stdout:\n{rem_mixed.stdout}\nstderr:\n{rem_mixed.stderr}")
        combined = rem_mixed.stdout + "\n" + rem_mixed.stderr
        self.assertIn("Skipping managed core HomeBox path listed in manifest", combined)
        self.assertIn("Skipping path under protected tree in HomeBox manifest", combined)
        self.assertIn("Skipping archive backup path under", combined)
        self.assertIn("Skipping non-canonical duplicate-slash custom HomeBox path in manifest", combined)
        self.assertIn("Skipping shallow custom path", combined)
        self.assertIn("Skipping protected system/shared path in HomeBox manifest", combined)
        self.assertIn("missing kind/dev/ino", combined)
        self.assertIn("refused by safe_rm_rf", combined)
        # Protected, //, shallow, and mountpoint targets survived; valid dir and lock were removed
        self.assertTrue((evil_target / "keep.txt").is_file())
        self.assertTrue((etc_other / "keep.conf").is_file())
        self.assertTrue((mp_dir / "sentinel.txt").is_file())
        self.assertFalse(valid_dir.exists())
        self.assertFalse((self.root / "install/.homebox.lock").exists())
        self.assertFalse((self.root / "opt/homebox").exists())

    def test_remover_stops_lingering_homebox_process_before_userdel_and_mock_userdel_rejects_live_process(self):
        # Finding 1 + 7: realistic mock userdel fails when a homebox-owned process is alive;
        # remover stops remaining homebox-user processes before userdel so removal succeeds cleanly.
        res = self._run_script(
            self.installer,
            {
                "AF_PACKAGE_ACTION": "install",
                "MASTER_USER": "alice",
                "AF_CONFIG_PASS": "StrongPass123!",
            },
        )
        self.assertEqual(res.returncode, 0, res.stderr)

        # Spawn a lingering dummy process tagged with self.root and registered as homebox-owned.
        lingering = subprocess.Popen(
            [sys.executable, "-c", "import time, sys; time.sleep(60)", str(self.root / "lingering-homebox")],
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        )
        try:
            self._register_mock_proc(lingering.pid, 999, str(self.root / "opt/homebox/homebox"))

            # Prove realistic mock userdel refuses while the homebox process is alive
            chk_del = subprocess.run(
                [str(self.mock_bin / "userdel"), "homebox"],
                env=self._base_env(),
                capture_output=True,
                text=True,
            )
            self.assertEqual(chk_del.returncode, 8, f"Expected busy userdel exit 8, got {chk_del.returncode}")
            self.assertIn("currently used by process", chk_del.stderr)

            # Now run remover with DELETE_DATA=true -> must stop lingering process and purge user cleanly
            rem = self._run_script(self.remover, {"DELETE_DATA": "true"})
            self.assertEqual(rem.returncode, 0, f"stdout:\n{rem.stdout}\nstderr:\n{rem.stderr}")
            lingering.wait(timeout=5)
            self._assert_pid_dead(lingering.pid, "after remover stopped homebox processes")
            state = json.loads((self.root / ".mock-state.json").read_text(encoding="utf-8"))
            self.assertNotIn("homebox", state.get("users", []))
            self.assertEqual(state.get("purged_user"), "homebox")
            self.assertFalse((self.root / "install/.homebox.lock").exists())
        finally:
            if lingering.poll() is None:
                lingering.kill()
                lingering.wait(timeout=5)

    def test_foreign_listener_refused_before_start_and_rolls_back_post_start(self):
        # Finding 4: foreign listener on target loopback/wildcard port refused before start
        # and caught by af_listener_owned_by_unit before /api/v1/status and write_lock.
        self._set_foreign_listeners([{"port": 8459, "inode": 99999, "ip_hex": "0100007F", "uid": 1000}])
        res_pre = self._run_script(
            self.installer,
            {
                "AF_PACKAGE_ACTION": "install",
                "MASTER_USER": "alice",
                "AF_CONFIG_PASS": "StrongPass123!",
            },
        )
        self.assertNotEqual(res_pre.returncode, 0)
        self.assertIn("foreign listener", (res_pre.stdout + "\n" + res_pre.stderr).lower())
        self.assertFalse((self.root / "install/.homebox.lock").exists())
        self.assertFalse((self.root / "opt/homebox").exists())
        self.assertEqual([r for r in self._read_sh_commands() if r[0] == "curl"], [])

        # Clear pre-start foreign listener, then simulate a foreign listener appearing on port 8459
        # concurrently with af-homebox startup -> af_listener_owned_by_unit fails before lockdown/lock & rolls back.
        self._set_foreign_listeners(None)
        res_post = self._run_script(
            self.installer,
            {
                "AF_PACKAGE_ACTION": "install",
                "MASTER_USER": "alice",
                "AF_CONFIG_PASS": "StrongPass123!",
                "TEST_POST_START_FOREIGN_LISTENER": "8459",
            },
        )
        self.assertNotEqual(res_post.returncode, 0)
        self.assertIn("not exclusively owned by af-homebox.service", res_post.stdout + "\n" + res_post.stderr)
        self.assertFalse((self.root / "install/.homebox.lock").exists())
        self.assertFalse((self.root / "opt/homebox").exists())

    def test_remover_skips_custom_dir_when_dev_ino_mismatches_and_preserves_nonempty_parent(self):
        # Finding 5 + 8: if a recorded custom directory's dev/ino changes (e.g. an external volume
        # is later mounted there), remover skips it with print_warn; non-empty parent dirs also survive.
        res1 = self._run_script(
            self.installer,
            {
                "AF_PACKAGE_ACTION": "install",
                "MASTER_USER": "alice",
                "AF_CONFIG_PASS": "StrongPass123!",
            },
        )
        self.assertEqual(res1.returncode, 0, res1.stderr)

        managed_store = self.root / "srv/homebox/managed-store"
        env_path = self.root / "etc/homebox/homebox.env"
        env_path.write_text(
            env_path.read_text(encoding="utf-8").replace(
                f"HBOX_STORAGE_CONN_STRING=file://{self.root}/var/lib/homebox?no_tmp_dir=true",
                f"HBOX_STORAGE_CONN_STRING=file://{managed_store}?no_tmp_dir=true",
            ),
            encoding="utf-8",
        )
        res_upd = self._run_script(
            self.installer,
            {"AF_PACKAGE_ACTION": "update", "AF_HOMEBOX_RECREATE_MISSING": "1"},
        )
        self.assertEqual(res_upd.returncode, 0, res_upd.stderr)
        self.assertTrue(managed_store.is_dir())

        # Replace managed_store with a brand-new directory guaranteed to have a distinct inode
        # (create replacement BEFORE removing the old dir so the filesystem cannot reuse its inode),
        # and place a sibling dir inside srv/homebox so the parent is non-empty.
        orig_ino = os.lstat(managed_store).st_ino
        replacement_store = managed_store.with_name("managed-store-replacement")
        replacement_store.mkdir(mode=0o750)
        self.assertNotEqual(os.lstat(replacement_store).st_ino, orig_ino)
        shutil.rmtree(managed_store)
        replacement_store.rename(managed_store)
        self.assertNotEqual(os.lstat(managed_store).st_ino, orig_ino)
        sentinel = managed_store / "mounted-volume-data.txt"
        sentinel.write_text("precious-operator-data", encoding="utf-8")
        sibling = managed_store.parent / "other-app-dir"
        sibling.mkdir()
        (sibling / "keep.txt").write_text("keep", encoding="utf-8")

        rem = self._run_script(self.remover, {"DELETE_DATA": "true"})
        self.assertEqual(rem.returncode, 0, f"stdout:\n{rem.stdout}\nstderr:\n{rem.stderr}")
        combined = rem.stdout + "\n" + rem.stderr
        self.assertIn("device/inode", combined)
        self.assertTrue(sentinel.is_file(), "Directory with mismatched dev/ino must NOT be deleted")
        self.assertTrue((sibling / "keep.txt").is_file(), "Non-empty parent dir must NOT be deleted")
        self.assertFalse((self.root / "install/.homebox.lock").exists())

    def test_remover_warns_and_removes_lock_when_userdel_busy_or_daemon_reload_fails(self):
        # Finding 6: unguarded purge_system_user or final daemon-reload failure must warn-and-continue
        # so remove_lock ALWAYS runs.
        res1 = self._run_script(
            self.installer,
            {
                "AF_PACKAGE_ACTION": "install",
                "MASTER_USER": "alice",
                "AF_CONFIG_PASS": "StrongPass123!",
            },
        )
        self.assertEqual(res1.returncode, 0, res1.stderr)
        self.assertTrue((self.root / "install/.homebox.lock").is_file())

        rem = self._run_script(
            self.remover,
            {
                "DELETE_DATA": "true",
                "TEST_USERDEL_BUSY": "1",
                "TEST_FAILURE": "final-daemon-reload",
            },
        )
        self.assertEqual(rem.returncode, 0, f"stdout:\n{rem.stdout}\nstderr:\n{rem.stderr}")
        combined = rem.stdout + "\n" + rem.stderr
        self.assertIn("Failed to purge system account", combined)
        self.assertIn("systemctl daemon-reload returned non-zero", combined)
        self.assertFalse((self.root / "install/.homebox.lock").exists(), "Lock must still be cleared")

    def test_stale_seed_dirs_cleaned_and_no_work_dir_leak_on_stage_failure(self):
        # Finding 8: stale /run/af-homebox-seed/s.* cleaned in installer preflight and remover;
        # WORK_DIR removed before stage_app_archive so staging failure leaves zero scratch dirs.
        stale_inst = self.root / "run/af-homebox-seed/s.stale01"
        stale_inst.mkdir(parents=True)
        (stale_inst / "s.sock").write_text("stale", encoding="utf-8")

        # Trigger a stage_app_archive failure via a pending backup marker
        pending_bkp = self.root / "opt/homebox.af-backup.ABC123"
        pending_bkp.mkdir(parents=True)
        (pending_bkp / ".af-archive-owner").write_text("af-homebox\n", encoding="utf-8")
        (pending_bkp / ".af-archive-pending").write_text("", encoding="utf-8")

        scratch_root = self.root / "var/tmp/aetherflow-scratch"
        res_fail = self._run_script(
            self.installer,
            {
                "AF_PACKAGE_ACTION": "install",
                "MASTER_USER": "alice",
                "AF_CONFIG_PASS": "StrongPass123!",
            },
        )
        self.assertNotEqual(res_fail.returncode, 0)
        self.assertIn("interrupted application update", res_fail.stdout + "\n" + res_fail.stderr)
        # Stale seed dir was cleaned during preflight
        self.assertFalse(stale_inst.exists())
        # WORK_DIR was removed before stage_app_archive, and STAGED_TAR cleaned on exit
        leftover_work = list(scratch_root.glob("homebox-work-*"))
        leftover_post = list(scratch_root.glob("homebox-post-*"))
        leftover_tars = list(scratch_root.glob("homebox-archive.*"))
        self.assertEqual(leftover_work, [], f"WORK_DIR leaked in scratch root: {leftover_work}")
        self.assertEqual(leftover_post, [], f"Post-stage WORK_DIR leaked: {leftover_post}")
        self.assertEqual(leftover_tars, [], f"STAGED_TAR leaked in scratch root: {leftover_tars}")

        # Remover also cleans stale /run/af-homebox-seed/s.*
        stale_rem = self.root / "run/af-homebox-seed/s.stale02"
        stale_rem.mkdir(parents=True)
        (stale_rem / "s.sock").write_text("stale", encoding="utf-8")
        rem = self._run_script(self.remover, {"DELETE_DATA": "false"})
        self.assertEqual(rem.returncode, 0, rem.stderr)
        self.assertFalse(stale_rem.exists())
        self.assertFalse((self.root / "run/af-homebox-seed").exists())

    def test_credential_precedence_config_pass_ignored_on_update_and_go_bool_validation(self):
        # Finding 9:
        # 1) Go strconv.ParseBool rejects non-Go spellings (yes, on, TrUe, 2) and accepts T/F/True/False/1/0
        for bad_bool in ("yes", "on", "no", "off", "TrUe", "FaLsE", "2"):
            with self.subTest(bad_bool=bad_bool):
                res_b = self._run_script(
                    self.installer,
                    {
                        "AF_PACKAGE_ACTION": "install",
                        "AF_HOMEBOX_ALLOW_REGISTRATION": bad_bool,
                        "MASTER_USER": "alice",
                        "MASTER_PASS": "RunnerPass123!",
                    },
                )
                self.assertNotEqual(res_b.returncode, 0, f"Expected Go ParseBool rejection for {bad_bool!r}")
                self.assertIn("strconv.ParseBool", res_b.stdout + "\n" + res_b.stderr)

        # 2) AF_CONFIG_USER without AF_CONFIG_PASS must NOT silently mix with MASTER_PASS
        res_mix = self._run_script(
            self.installer,
            {
                "AF_PACKAGE_ACTION": "install",
                "AF_CONFIG_USER": "bob",
                "MASTER_PASS": "RunnerPass123!",
            },
        )
        self.assertNotEqual(res_mix.returncode, 0)
        self.assertIn("AF_CONFIG_USER is set without AF_CONFIG_PASS", res_mix.stdout + "\n" + res_mix.stderr)

        # 3) Ambient AF_PASS must NOT silently override runner's MASTER_PASS when MASTER_USER is used;
        #    also verify Go bool spelling 'F' is accepted for AF_HOMEBOX_ALLOW_REGISTRATION.
        runner_pass = "RunnerPass123!"
        ambient_pass = "AmbientWrongPassMuchLonger999!"
        res_ok = self._run_script(
            self.installer,
            {
                "AF_PACKAGE_ACTION": "install",
                "AF_HOMEBOX_ALLOW_REGISTRATION": "F",
                "MASTER_USER": "alice",
                "MASTER_PASS": runner_pass,
                "AF_PASS": ambient_pass,
            },
        )
        self.assertEqual(res_ok.returncode, 0, f"stdout:\n{res_ok.stdout}\nstderr:\n{res_ok.stderr}")
        reg_log = [json.loads(ln) for ln in (self.root / "register.jsonl").read_text(encoding="utf-8").splitlines()]
        self.assertEqual(len(reg_log), 1)
        self.assertEqual(
            reg_log[0]["password_len"],
            len(runner_pass),
            "MASTER_PASS must take precedence over ambient AF_PASS when paired with MASTER_USER",
        )
        combined_ok = res_ok.stdout + "\n" + res_ok.stderr
        self.assertIn("MASTER_USER/MASTER_PASS", combined_ok)
        self.assertNotIn(runner_pass, combined_ok)
        self.assertNotIn(ambient_pass, combined_ok)
        priv_env = (self.root / "priv-env.log").read_text(encoding="utf-8")
        self.assertNotIn(runner_pass, priv_env)
        self.assertNotIn(ambient_pass, priv_env)

        # 4) Update on existing DB with AF_CONFIG_PASS prints info line that AF_CONFIG_PASS is ignored
        ignored_pass = "IgnoredUpdatePass456!"
        res_upd = self._run_script(
            self.installer,
            {
                "AF_PACKAGE_ACTION": "update",
                "AF_CONFIG_PASS": ignored_pass,
            },
        )
        self.assertEqual(res_upd.returncode, 0, f"stdout:\n{res_upd.stdout}\nstderr:\n{res_upd.stderr}")
        combined_upd = res_upd.stdout + "\n" + res_upd.stderr
        self.assertIn("Ignoring AF_CONFIG_PASS", combined_upd)
        self.assertNotIn(ignored_pass, combined_upd)

        # 5) Invalid Go bool in homebox.env (e.g. TrUe) is rejected on update
        env_path = self.root / "etc/homebox/homebox.env"
        env_path.write_text(
            env_path.read_text(encoding="utf-8").replace(
                "HBOX_OPTIONS_ALLOW_REGISTRATION=false",
                "HBOX_OPTIONS_ALLOW_REGISTRATION=TrUe",
            ),
            encoding="utf-8",
        )
        res_bad_env = self._run_script(self.installer, {"AF_PACKAGE_ACTION": "update"})
        self.assertNotEqual(res_bad_env.returncode, 0)
        self.assertIn("Failed to parse or validate existing HomeBox configuration", res_bad_env.stdout + "\n" + res_bad_env.stderr)

    def test_preflight_refuses_invalid_existing_homebox_account_and_remover_refuses_uid0(self):
        # Finding 1 (a, b, c):
        # 1) Install preflight refuses existing homebox accounts with uid=0, uid outside SYS_UID_MIN..SYS_UID_MAX
        #    (both default 100..999 and custom /etc/login.defs), non-system primary group, or interactive shell,
        #    before any mutation and without ever invoking pkill.
        cases = [
            (
                "uid-0",
                {"TEST_HOMEBOX_UID": "0", "TEST_HOMEBOX_GID": "0"},
                None,
                "root UID",
            ),
            (
                "uid-1000-outside-default-sys-range",
                {"TEST_HOMEBOX_UID": "1000", "TEST_HOMEBOX_GID": "999", "TEST_HOMEBOX_GROUP_GID": "999"},
                None,
                "outside the system UID range",
            ),
            (
                "uid-950-outside-custom-login-defs",
                {"TEST_HOMEBOX_UID": "950", "TEST_HOMEBOX_GID": "950", "TEST_HOMEBOX_GROUP_GID": "950"},
                "SYS_UID_MIN 200\nSYS_UID_MAX 899\nSYS_GID_MIN 200\nSYS_GID_MAX 999\n",
                "200..899",
            ),
            (
                "uid-600-outside-commented-sys-uid-max-fallback-uid-min-minus-1",
                {"TEST_HOMEBOX_UID": "600", "TEST_HOMEBOX_GID": "600", "TEST_HOMEBOX_GROUP_GID": "600"},
                "#SYS_UID_MAX 999\nUID_MIN 500\n#SYS_GID_MAX 999\nGID_MIN 500\n",
                "100..499",
            ),
            (
                "wrong-primary-group-users",
                {"TEST_HOMEBOX_UID": "999", "TEST_HOMEBOX_GID": "100", "TEST_HOMEBOX_GROUP_GID": "999"},
                None,
                "does not match system group 'homebox'",
            ),
            (
                "supplementary-group-membership",
                {
                    "TEST_HOMEBOX_UID": "999",
                    "TEST_HOMEBOX_GID": "999",
                    "TEST_HOMEBOX_GROUP_GID": "999",
                    "TEST_HOMEBOX_GROUPS": "999 27",
                },
                None,
                "supplementary or mismatched group memberships",
            ),
            (
                "interactive-shell-bash",
                {
                    "TEST_HOMEBOX_UID": "999",
                    "TEST_HOMEBOX_GID": "999",
                    "TEST_HOMEBOX_GROUP_GID": "999",
                    "TEST_HOMEBOX_SHELL": "/bin/bash",
                },
                None,
                "/bin/bash",
            ),
        ]
        login_defs = self.root / "etc/login.defs"
        for label, extra_acct_env, login_defs_body, expected_reason in cases:
            with self.subTest(case=label):
                (self.root / "sh-commands.log").unlink(missing_ok=True)
                if login_defs_body is None:
                    login_defs.unlink(missing_ok=True)
                else:
                    login_defs.write_text(login_defs_body, encoding="utf-8")
                env = {
                    "AF_PACKAGE_ACTION": "install",
                    "MASTER_USER": "alice",
                    "AF_CONFIG_PASS": "StrongPass123!",
                }
                env.update(extra_acct_env)
                res = self._run_script(self.installer, env)
                self.assertNotEqual(res.returncode, 0, f"Expected preflight refusal for {label}")
                combined = res.stdout + "\n" + res.stderr
                self.assertIn(expected_reason, combined, f"{label}: output:\n{combined}")
                cmds = self._read_sh_commands()
                self.assertEqual([r for r in cmds if r[0] == "pkill"], [], f"{label}: pkill must never be called")
                self.assertEqual(
                    [r for r in cmds if r[0] == "pgrep" and "-u 0" in r[1]],
                    [],
                    f"{label}: pgrep -u 0 must never be called",
                )
                self.assertEqual([r for r in cmds if r[0] == "pgrep"], [], f"{label}: pgrep must never be called at preflight refusal")
                self.assertEqual([r for r in cmds if r[0] == "curl"], [], f"{label}: must fail before any download")
                self.assertFalse((self.root / "opt/homebox").exists())
                self.assertFalse((self.root / "install/.homebox.lock").exists())

        login_defs.unlink(missing_ok=True)

        # 2) Remover with id -u homebox -> 0 refuses to signal processes, never calls pkill or pgrep -u 0,
        #    emits no bash runtime errors (checked by _run_script), and logs the refusal reason.
        res_ok = self._run_script(
            self.installer,
            {
                "AF_PACKAGE_ACTION": "install",
                "MASTER_USER": "alice",
                "AF_CONFIG_PASS": "StrongPass123!",
            },
        )
        self.assertEqual(res_ok.returncode, 0, res_ok.stderr)
        (self.root / "sh-commands.log").unlink(missing_ok=True)

        rem = self._run_script(
            self.remover,
            {
                "DELETE_DATA": "false",
                "TEST_HOMEBOX_UID": "0",
            },
        )
        self.assertEqual(rem.returncode, 0, f"stdout:\n{rem.stdout}\nstderr:\n{rem.stderr}")
        combined_rem = rem.stdout + "\n" + rem.stderr
        self.assertIn("invalid or root UID", combined_rem)
        cmds_rem = self._read_sh_commands()
        pkill_calls = [r for r in cmds_rem if r[0] == "pkill"]
        pgrep_uid0_calls = [r for r in cmds_rem if r[0] == "pgrep" and "-u 0" in r[1]]
        pgrep_calls = [r for r in cmds_rem if r[0] == "pgrep"]
        self.assertEqual(pkill_calls, [], f"pkill must never be called for uid 0: {pkill_calls}")
        self.assertEqual(pgrep_uid0_calls, [], f"pgrep -u 0 must never be called: {pgrep_uid0_calls}")
        self.assertEqual(pgrep_calls, [], f"pgrep must never be called for uid 0: {pgrep_calls}")
        self.assertFalse((self.root / "install/.homebox.lock").exists())

    def test_process_cleanup_scoped_to_host_pid_ns_and_homebox_exe_in_pgrep_and_proc_fallback(self):
        # Finding 2 & 8: Test BOTH the pgrep path and the /proc fallback (hiding pgrep/pkill from PATH).
        # Only host-PID-ns processes owned by homebox uid whose /proc/<pid>/exe resolves to HomeBox
        # (including " (deleted)" and staged/backup tree paths) may be killed; same-uid processes with
        # another exe, processes in another PID namespace, and different-uid processes MUST survive.
        for mode in ("pgrep", "proc_fallback"):
            with self.subTest(mode=mode):
                res = self._run_script(
                    self.installer,
                    {
                        "AF_PACKAGE_ACTION": "install",
                        "MASTER_USER": "alice",
                        "AF_CONFIG_PASS": "StrongPass123!",
                    },
                )
                self.assertEqual(res.returncode, 0, res.stderr)
                (self.root / ".mock-homebox-pids").unlink(missing_ok=True)
                (self.root / "sh-commands.log").unlink(missing_ok=True)

                def _spawn_tagged(tag: str):
                    return subprocess.Popen(
                        [sys.executable, "-c", "import time, sys; time.sleep(60)", str(self.root / tag)],
                        stdout=subprocess.DEVNULL,
                        stderr=subprocess.DEVNULL,
                    )

                p_hb = _spawn_tagged(f"hb-live-{mode}")
                p_hb_del = _spawn_tagged(f"hb-del-{mode}")
                p_hb_bkp = _spawn_tagged(f"hb-bkp-{mode}")
                p_other_exe = _spawn_tagged(f"same-uid-postgres-{mode}")
                p_other_ns = _spawn_tagged(f"container-ns-hb-{mode}")
                p_other_uid = _spawn_tagged(f"other-uid-hb-{mode}")
                all_procs = (p_hb, p_hb_del, p_hb_bkp, p_other_exe, p_other_ns, p_other_uid)
                try:
                    self._register_mock_proc(p_hb.pid, 999, str(self.root / "opt/homebox/homebox"))
                    self._register_mock_proc(p_hb_del.pid, 999, f"{self.root}/opt/homebox/homebox (deleted)")
                    self._register_mock_proc(p_hb_bkp.pid, 999, f"{self.root}/opt/homebox.af-backup.ABC123/app/homebox")
                    self._register_mock_proc(p_other_exe.pid, 999, "/usr/lib/postgresql/16/bin/postgres")
                    self._register_mock_proc(
                        p_other_ns.pid,
                        999,
                        str(self.root / "opt/homebox/homebox"),
                        pid_ns="pid:[4026539999]",
                    )
                    self._register_mock_proc(p_other_uid.pid, 1001, str(self.root / "opt/homebox/homebox"))

                    rem_env = {"DELETE_DATA": "false"}
                    if mode == "proc_fallback":
                        rem_env["TEST_OVERRIDE_PATH"] = self._make_filtered_path("no-pgrep", {"pgrep", "pkill"})

                    rem = self._run_script(self.remover, rem_env)
                    self.assertEqual(rem.returncode, 0, f"mode={mode}\nstdout:\n{rem.stdout}\nstderr:\n{rem.stderr}")

                    # Matching host-ns HomeBox processes MUST be terminated
                    for proc, label in (
                        (p_hb, "homebox binary"),
                        (p_hb_del, "deleted homebox binary"),
                        (p_hb_bkp, "backup homebox binary"),
                    ):
                        proc.wait(timeout=5)
                        self._assert_pid_dead(proc.pid, f"{mode}: {label} should be killed")

                    # Non-matching processes MUST NOT be killed
                    self.assertIsNone(p_other_exe.poll(), f"{mode}: same-uid process with other exe MUST survive")
                    self.assertIsNone(p_other_ns.poll(), f"{mode}: process in another PID namespace MUST survive")
                    self.assertIsNone(p_other_uid.poll(), f"{mode}: different-uid process MUST survive")

                    cmds = self._read_sh_commands()
                    pgrep_calls = [r for r in cmds if r[0] == "pgrep"]
                    pkill_calls = [r for r in cmds if r[0] == "pkill"]
                    self.assertEqual(pkill_calls, [], f"{mode}: UID-wide pkill must never be called")
                    if mode == "pgrep":
                        self.assertTrue(pgrep_calls, "pgrep path should invoke pgrep -u")
                    else:
                        self.assertEqual(pgrep_calls, [], "/proc fallback must run without pgrep on PATH")
                finally:
                    for proc in all_procs:
                        if proc.poll() is None:
                            proc.kill()
                            proc.wait(timeout=5)
                        shutil.rmtree(self.root / "proc" / str(proc.pid), ignore_errors=True)

    def test_seed_pdeathsig_kills_child_on_parent_sigkill_and_preflight_cleans_leftover_seed(self):
        # Finding 3:
        # 1) Directly verify PR_SET_PDEATHSIG(SIGKILL) kills a setsid child immediately if its parent is SIGKILLed.
        child_pid_file = self.root / "pdeathsig-child.pid"
        parent_code = (
            "import ctypes, os, signal, subprocess, sys, time\n"
            "child_code = ("
            "'import ctypes, os, signal, sys, time; '"
            "'libc = ctypes.CDLL(None, use_errno=True); '"
            "'libc.prctl.argtypes = [ctypes.c_int, ctypes.c_ulong, ctypes.c_ulong, ctypes.c_ulong, ctypes.c_ulong]; '"
            "'libc.prctl.restype = ctypes.c_int; '"
            "'(libc.prctl(1, int(signal.SIGKILL), 0, 0, 0) == 0) or sys.exit(1); '"
            "'(os.getppid() == int(sys.argv[1], 10)) or sys.exit(1); '"
            "'open(sys.argv[2], \"w\").write(str(os.getpid())); '"
            "'time.sleep(60)'"
            ")\n"
            "p = subprocess.Popen(['setsid', sys.executable, '-I', '-c', child_code, str(os.getpid()), sys.argv[1]])\n"
            "time.sleep(60)\n"
        )
        parent = subprocess.Popen(
            [sys.executable, "-I", "-c", parent_code, str(child_pid_file), str(self.root / "pdeath-parent")],
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        )
        child_pid = None
        child_dead = False
        try:
            for _ in range(50):
                if child_pid_file.is_file() and child_pid_file.read_text(encoding="utf-8").strip().isdigit():
                    child_pid = int(child_pid_file.read_text(encoding="utf-8").strip())
                    break
                time.sleep(0.05)
            self.assertIsNotNone(child_pid, "Expected setsid child with PR_SET_PDEATHSIG to start")
            # SIGKILL parent abruptly (simulating af-runner SIGKILLing the installer job)
            os.kill(parent.pid, signal.SIGKILL)
            parent.wait(timeout=5)
            self._assert_pid_dead(child_pid, "setsid child must die immediately via PR_SET_PDEATHSIG(SIGKILL)")
            child_dead = True
        finally:
            if parent.poll() is None:
                parent.kill()
                parent.wait(timeout=5)
            if child_pid is not None and not child_dead:
                self._safe_kill_root_pid(child_pid, signal.SIGKILL)

        # 2) Preflight when af-homebox is NOT active stops leftover HomeBox seed processes (exe match)
        #    and removes stale seed dirs, without killing unrelated same-UID processes.
        state_file = self.root / ".mock-state.json"
        state_file.write_text(json.dumps({"users": ["homebox"], "groups": ["homebox"]}), encoding="utf-8")
        stale_dir = self.root / "run/af-homebox-seed/s.leftover99"
        stale_dir.mkdir(parents=True)
        (stale_dir / "s.sock").write_text("stale", encoding="utf-8")

        leftover_seed = subprocess.Popen(
            [sys.executable, "-c", "import time, sys; time.sleep(60)", str(self.root / "leftover-seed")],
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        )
        unrelated_proc = subprocess.Popen(
            [sys.executable, "-c", "import time, sys; time.sleep(60)", str(self.root / "unrelated-same-uid")],
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        )
        try:
            self._register_mock_proc(leftover_seed.pid, 999, str(self.root / "opt/homebox/homebox"))
            self._register_mock_proc(unrelated_proc.pid, 999, "/usr/bin/redis-server")

            res = self._run_script(
                self.installer,
                {
                    "AF_PACKAGE_ACTION": "install",
                    "MASTER_USER": "alice",
                    "AF_CONFIG_PASS": "StrongPass123!",
                },
            )
            self.assertEqual(res.returncode, 0, f"stdout:\n{res.stdout}\nstderr:\n{res.stderr}")
            leftover_seed.wait(timeout=5)
            self._assert_pid_dead(leftover_seed.pid, "leftover seed process must be stopped at preflight")
            self.assertIsNone(unrelated_proc.poll(), "unrelated same-UID process must NOT be killed at preflight")
            self.assertFalse(stale_dir.exists(), "stale seed dir must be removed at preflight")
        finally:
            for p in (leftover_seed, unrelated_proc):
                if p.poll() is None:
                    p.kill()
                    p.wait(timeout=5)
                shutil.rmtree(self.root / "proc" / str(p.pid), ignore_errors=True)

    def test_missing_setpriv_or_setsid_fails_closed_without_fallbacks(self):
        # Finding 4: require setpriv and setsid (util-linux); drop runuser and no-setsid fallbacks.
        for missing_tool in ("setpriv", "setsid"):
            with self.subTest(missing=missing_tool):
                (self.root / "sh-commands.log").unlink(missing_ok=True)
                filtered = self._make_filtered_path(f"no-{missing_tool}", {missing_tool})
                res = self._run_script(
                    self.installer,
                    {
                        "AF_PACKAGE_ACTION": "install",
                        "MASTER_USER": "alice",
                        "AF_CONFIG_PASS": "StrongPass123!",
                        "TEST_OVERRIDE_PATH": filtered,
                    },
                )
                self.assertNotEqual(res.returncode, 0, f"Must fail closed when {missing_tool} is missing")
                combined = res.stdout + "\n" + res.stderr
                self.assertIn(missing_tool, combined)
                self.assertIn("util-linux", combined)
                cmds = self._read_sh_commands()
                self.assertEqual([r for r in cmds if r[0] == "runuser"], [], "runuser fallback must not exist")
                self.assertFalse((self.root / "install/.homebox.lock").exists())
                self.assertFalse((self.root / "opt/homebox").exists())

    def test_remover_handles_first_daemon_reload_failure_in_purge_systemd_unit(self):
        # Finding 5: when the FIRST systemctl daemon-reload (inside purge_systemd_unit) fails,
        # remover warns visibly and still completes cleanup + remove_lock.
        for fail_mode in ("first-daemon-reload", "daemon-reload"):
            with self.subTest(fail_mode=fail_mode):
                res1 = self._run_script(
                    self.installer,
                    {
                        "AF_PACKAGE_ACTION": "install",
                        "MASTER_USER": "alice",
                        "AF_CONFIG_PASS": "StrongPass123!",
                    },
                )
                self.assertEqual(res1.returncode, 0, res1.stderr)
                self.assertTrue((self.root / "install/.homebox.lock").is_file())
                (self.root / ".mock-daemon-reload-first").unlink(missing_ok=True)

                rem = self._run_script(
                    self.remover,
                    {
                        "DELETE_DATA": "false",
                        "TEST_FAILURE": fail_mode,
                    },
                )
                self.assertEqual(rem.returncode, 0, f"stdout:\n{rem.stdout}\nstderr:\n{rem.stderr}")
                combined = rem.stdout + "\n" + rem.stderr
                self.assertIn("purge_systemd_unit returned non-zero", combined)
                self.assertFalse((self.root / "opt/homebox").exists())
                self.assertFalse((self.root / "etc/systemd/system/af-homebox.service").exists())
                self.assertFalse((self.root / "install/.homebox.lock").exists(), "Lock must still be cleared")

    def test_non_loopback_specific_ip_listener_ownership_and_localhost_curl_mapping(self):
        # Finding 7 + LEAD UPDATE:
        # 1) Specific non-loopback AF_BIND_ADDRESS=192.168.1.10 passes 192.168.1.10 as 3rd arg to
        #    af_listener_owned_by_unit, succeeds even when an unrelated IP (192.0.2.10 -> 0A0200C0)
        #    has a foreign listener on the same port, and sets HBOX_OPTIONS_TRUST_PROXY=false.
        self._set_foreign_listeners([{"port": 8459, "inode": 77777, "ip_hex": "0A0200C0", "uid": 1000}])
        res_lan = self._run_script(
            self.installer,
            {
                "AF_PACKAGE_ACTION": "install",
                "AF_BIND_ADDRESS": "192.168.1.10",
                "MASTER_USER": "alice",
                "AF_CONFIG_PASS": "StrongPass123!",
            },
        )
        self.assertEqual(res_lan.returncode, 0, f"stdout:\n{res_lan.stdout}\nstderr:\n{res_lan.stderr}")
        cfg_lan = _parse_env_file(self.root / "etc/homebox/homebox.env")
        self.assertEqual(cfg_lan["HBOX_WEB_HOST"], "192.168.1.10")
        self.assertEqual(cfg_lan["HBOX_OPTIONS_TRUST_PROXY"], "false")
        probes_lan = (self.root / "readiness.log").read_text(encoding="utf-8").splitlines()
        self.assertTrue(any(p == "http://192.168.1.10:8459/api/v1/status" for p in probes_lan))

        # 2) Foreign listener on the SAME non-loopback IP (192.168.1.10 -> 0A01A8C0) post-start MUST
        #    be caught by af_listener_owned_by_unit and rolled back!
        self._set_foreign_listeners(None)
        rem = self._run_script(self.remover, {"DELETE_DATA": "true"})
        self.assertEqual(rem.returncode, 0, rem.stderr)
        res_lan_foreign = self._run_script(
            self.installer,
            {
                "AF_PACKAGE_ACTION": "install",
                "AF_BIND_ADDRESS": "192.168.1.10",
                "MASTER_USER": "alice",
                "AF_CONFIG_PASS": "StrongPass123!",
                "TEST_POST_START_FOREIGN_LISTENER": "8459:0A01A8C0",
            },
        )
        self.assertNotEqual(res_lan_foreign.returncode, 0)
        self.assertIn(
            "not exclusively owned by af-homebox.service",
            res_lan_foreign.stdout + "\n" + res_lan_foreign.stderr,
        )
        self.assertFalse((self.root / "install/.homebox.lock").exists())
        self.assertFalse((self.root / "opt/homebox").exists())

        # 3) AF_BIND_ADDRESS=localhost maps curl probes to 127.0.0.1 (never http://localhost:...).
        (self.root / "readiness.log").unlink(missing_ok=True)
        res_lh = self._run_script(
            self.installer,
            {
                "AF_PACKAGE_ACTION": "install",
                "AF_BIND_ADDRESS": "localhost",
                "MASTER_USER": "alice",
                "AF_CONFIG_PASS": "StrongPass123!",
            },
        )
        self.assertEqual(res_lh.returncode, 0, f"stdout:\n{res_lh.stdout}\nstderr:\n{res_lh.stderr}")
        probes_lh = (self.root / "readiness.log").read_text(encoding="utf-8").splitlines()
        self.assertTrue(probes_lh, "Expected readiness/live probes")
        for url in probes_lh:
            self.assertNotIn("http://localhost", url, f"localhost must be mapped to 127.0.0.1 for curl: {url}")
            self.assertIn("http://127.0.0.1:8459/api/v1/status", url)

    def test_seed_failure_kills_seed_via_process_group_without_pkill_backstop(self):
        # Finding 8: hide pgrep/pkill from PATH AND disable fake /proc registration for the seed so
        # neither pkill nor stop_homebox_user_processes can act as a backstop; prove stop_seed_process_group
        # alone terminates the seed cleanly on failure and leaves zero leaked processes.
        self._set_seed_control({"register_status": 500, "skip_fake_proc_registration": True})
        filtered = self._make_filtered_path("no-pkill-seed-fail", {"pgrep", "pkill"})
        res = self._run_script(
            self.installer,
            {
                "AF_PACKAGE_ACTION": "install",
                "MASTER_USER": "alice",
                "AF_CONFIG_PASS": "StrongPass123!",
                "TEST_OVERRIDE_PATH": filtered,
            },
        )
        self._set_seed_control(None)
        self.assertNotEqual(res.returncode, 0)
        self.assertIn("HTTP 500", res.stdout + "\n" + res.stderr)
        seed_meta = json.loads((self.root / "seed-instance.json").read_text(encoding="utf-8"))
        self._assert_pid_dead(seed_meta["pid"], "stop_seed_process_group must kill seed without pkill backstop")
        self.assertEqual(self._find_root_processes(), [], "No leaked mock processes after seed failure without pkill")
        cmds = self._read_sh_commands()
        self.assertEqual([r for r in cmds if r[0] in ("pgrep", "pkill")], [])
        self.assertFalse((self.root / "install/.homebox.lock").exists())
        self.assertFalse((self.root / "opt/homebox").exists())

    def test_sigkill_escalation_uses_pidfd_for_sigterm_ignoring_homebox_process(self):
        # Finding 3: a HomeBox process ignoring SIGTERM must be escalated to SIGKILL via fresh
        # check+signal (pidfd_open -> /proc ns/exe/uid verify -> pidfd_send_signal), while an
        # unrelated same-UID process survives untouched.
        res = self._run_script(
            self.installer,
            {
                "AF_PACKAGE_ACTION": "install",
                "MASTER_USER": "alice",
                "AF_CONFIG_PASS": "StrongPass123!",
            },
        )
        self.assertEqual(res.returncode, 0, res.stderr)
        (self.root / ".mock-homebox-pids").unlink(missing_ok=True)

        p_stubborn = subprocess.Popen(
            [
                sys.executable,
                "-c",
                "import signal, sys, time; signal.signal(signal.SIGTERM, signal.SIG_IGN); time.sleep(60)",
                str(self.root / "stubborn-sigterm-ign-homebox"),
            ],
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        )
        p_unrelated = subprocess.Popen(
            [sys.executable, "-c", "import time, sys; time.sleep(60)", str(self.root / "stubborn-unrelated")],
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        )
        try:
            # Brief sleep so p_stubborn installs its SIG_IGN handler before remover runs.
            time.sleep(0.15)
            self._register_mock_proc(p_stubborn.pid, 999, str(self.root / "opt/homebox/homebox"))
            self._register_mock_proc(p_unrelated.pid, 999, "/usr/bin/redis-server")

            rem = self._run_script(self.remover, {"DELETE_DATA": "false"})
            self.assertEqual(rem.returncode, 0, f"stdout:\n{rem.stdout}\nstderr:\n{rem.stderr}")
            rc = p_stubborn.wait(timeout=5)
            self.assertEqual(rc, -signal.SIGKILL, f"Expected SIGKILL termination, got rc={rc}")
            self._assert_pid_dead(p_stubborn.pid, "SIGTERM-ignoring HomeBox process must be SIGKILLed")
            self.assertIsNone(p_unrelated.poll(), "Unrelated same-UID process must survive SIGKILL escalation")
        finally:
            for p in (p_stubborn, p_unrelated):
                if p.poll() is None:
                    p.kill()
                    p.wait(timeout=5)
                shutil.rmtree(self.root / "proc" / str(p.pid), ignore_errors=True)

    def test_stale_seed_dir_refused_by_safe_rm_rf_fails_closed_in_installer_and_warns_in_remover(self):
        # Finding 4: drop `|| rm -rf` fallback after safe_rm_rf on stale seed dirs:
        # installer fails closed; remover prints a warning, preserves the mountpoint, and clears lock.
        res1 = self._run_script(
            self.installer,
            {
                "AF_PACKAGE_ACTION": "install",
                "MASTER_USER": "alice",
                "AF_CONFIG_PASS": "StrongPass123!",
            },
        )
        self.assertEqual(res1.returncode, 0, res1.stderr)

        mounted_stale = self.root / "run/af-homebox-seed/s.mounted01"
        mounted_stale.mkdir(parents=True)
        sentinel = mounted_stale / "keep-mount-data.txt"
        sentinel.write_text("do-not-delete-mountpoint", encoding="utf-8")

        # 1) Installer must fail closed when safe_rm_rf refuses the mountpoint
        res_inst = self._run_script(
            self.installer,
            {
                "AF_PACKAGE_ACTION": "update",
                "TEST_MOUNTPOINTS": str(mounted_stale),
            },
        )
        self.assertNotEqual(res_inst.returncode, 0, "Installer must fail closed when safe_rm_rf refuses stale seed dir")
        self.assertIn("Failed to safely remove stale HomeBox seeding directory", res_inst.stdout + "\n" + res_inst.stderr)
        self.assertTrue(sentinel.is_file(), "Mountpoint contents must NOT be deleted by rm -rf fallback in installer")

        # 2) Remover must print_warn, skip the mountpoint, and still finish + remove lock
        rem = self._run_script(
            self.remover,
            {
                "DELETE_DATA": "false",
                "TEST_MOUNTPOINTS": str(mounted_stale),
            },
        )
        self.assertEqual(rem.returncode, 0, f"stdout:\n{rem.stdout}\nstderr:\n{rem.stderr}")
        self.assertIn("Skipping stale HomeBox seeding directory refused by safe_rm_rf", rem.stdout + "\n" + rem.stderr)
        self.assertTrue(sentinel.is_file(), "Mountpoint contents must NOT be deleted by rm -rf fallback in remover")
        self.assertFalse((self.root / "install/.homebox.lock").exists())

    def test_remover_validates_account_before_purge_and_preserves_slash_home_homebox(self):
        # Finding 6:
        # 1) Valid system 'homebox' account with DELETE_DATA=true is purged via --keep-home so
        #    /home/homebox is NEVER touched (only /var/lib/homebox is purged).
        res1 = self._run_script(
            self.installer,
            {
                "AF_PACKAGE_ACTION": "install",
                "MASTER_USER": "alice",
                "AF_CONFIG_PASS": "StrongPass123!",
            },
        )
        self.assertEqual(res1.returncode, 0, res1.stderr)
        home_dir = self.root / "home/homebox"
        home_dir.mkdir(parents=True, exist_ok=True)
        home_sentinel = home_dir / "unrelated-home.txt"
        home_sentinel.write_text("must-survive", encoding="utf-8")

        rem_valid = self._run_script(self.remover, {"DELETE_DATA": "true"})
        self.assertEqual(rem_valid.returncode, 0, f"stdout:\n{rem_valid.stdout}\nstderr:\n{rem_valid.stderr}")
        state_valid = json.loads((self.root / ".mock-state.json").read_text(encoding="utf-8"))
        self.assertNotIn("homebox", state_valid.get("users", []))
        self.assertEqual(state_valid.get("purged_user"), "homebox")
        self.assertFalse((self.root / "var/lib/homebox").exists())
        self.assertTrue(home_sentinel.is_file(), "/home/homebox must NEVER be removed by purge_system_user")

        # 2) Non-system 'homebox' user (UID 1000 / interactive shell, or supplementary group) with
        #    DELETE_DATA=true: remover warns, skips userdel/groupdel, preserves /home/homebox, and removes lock.
        non_sys_cases = [
            (
                "human-uid-1000-bash",
                {
                    "TEST_HOMEBOX_UID": "1000",
                    "TEST_HOMEBOX_GID": "1000",
                    "TEST_HOMEBOX_GROUP_GID": "1000",
                    "TEST_HOMEBOX_SHELL": "/bin/bash",
                },
                "outside the system UID range",
            ),
            (
                "supplementary-group-sudo",
                {
                    "TEST_HOMEBOX_UID": "999",
                    "TEST_HOMEBOX_GID": "999",
                    "TEST_HOMEBOX_GROUP_GID": "999",
                    "TEST_HOMEBOX_GROUPS": "999 27",
                },
                "supplementary or mismatched group memberships",
            ),
        ]
        for label, acct_env, expected_reason in non_sys_cases:
            with self.subTest(case=label):
                res_i = self._run_script(
                    self.installer,
                    {
                        "AF_PACKAGE_ACTION": "install",
                        "MASTER_USER": "alice",
                        "AF_CONFIG_PASS": "StrongPass123!",
                    },
                )
                self.assertEqual(res_i.returncode, 0, res_i.stderr)
                home_dir.mkdir(parents=True, exist_ok=True)
                home_sentinel.write_text("human-user-files", encoding="utf-8")
                (self.root / "commands.jsonl").unlink(missing_ok=True)

                rem_env = {"DELETE_DATA": "true"}
                rem_env.update(acct_env)
                rem_ns = self._run_script(self.remover, rem_env)
                self.assertEqual(rem_ns.returncode, 0, f"{label}\nstdout:\n{rem_ns.stdout}\nstderr:\n{rem_ns.stderr}")
                combined = rem_ns.stdout + "\n" + rem_ns.stderr
                self.assertIn(expected_reason, combined, f"{label}: output:\n{combined}")
                self.assertIn("Skipping account purge for 'homebox'", combined)
                state = json.loads((self.root / ".mock-state.json").read_text(encoding="utf-8"))
                self.assertIn("homebox", state.get("users", []), f"{label}: non-system user must NOT be deleted")
                self.assertTrue(home_sentinel.is_file(), f"{label}: /home/homebox must remain untouched")
                self.assertFalse((self.root / "install/.homebox.lock").exists(), f"{label}: lock must still be cleared")
                cold_cmds = [
                    json.loads(ln)["cmd"]
                    for ln in (self.root / "commands.jsonl").read_text(encoding="utf-8").splitlines()
                    if ln.strip()
                ]
                self.assertNotIn("userdel", cold_cmds, f"{label}: userdel must not run for non-system user")
                self.assertNotIn("groupdel", cold_cmds, f"{label}: groupdel must not run for non-system user")

    def test_pgrep_exit_2_and_3_fall_back_to_proc_scan(self):
        # Nit n4: pgrep returning exit 2 (syntax) or 3 (fatal error) must fall back to /proc scan
        # rather than treating the error as "no processes found".
        for exit_code in ("2", "3"):
            with self.subTest(pgrep_exit=exit_code):
                res = self._run_script(
                    self.installer,
                    {
                        "AF_PACKAGE_ACTION": "install",
                        "MASTER_USER": "alice",
                        "AF_CONFIG_PASS": "StrongPass123!",
                    },
                )
                self.assertEqual(res.returncode, 0, res.stderr)
                (self.root / ".mock-homebox-pids").unlink(missing_ok=True)
                (self.root / "sh-commands.log").unlink(missing_ok=True)

                p_hb = subprocess.Popen(
                    [sys.executable, "-c", "import time, sys; time.sleep(60)", str(self.root / f"pgrep-err-{exit_code}")],
                    stdout=subprocess.DEVNULL,
                    stderr=subprocess.DEVNULL,
                )
                p_other = subprocess.Popen(
                    [sys.executable, "-c", "import time, sys; time.sleep(60)", str(self.root / f"pgrep-other-{exit_code}")],
                    stdout=subprocess.DEVNULL,
                    stderr=subprocess.DEVNULL,
                )
                try:
                    self._register_mock_proc(p_hb.pid, 999, str(self.root / "opt/homebox/homebox"))
                    self._register_mock_proc(p_other.pid, 999, "/usr/bin/redis-server")

                    rem = self._run_script(
                        self.remover,
                        {
                            "DELETE_DATA": "false",
                            "TEST_PGREP_EXIT_CODE": exit_code,
                        },
                    )
                    self.assertEqual(rem.returncode, 0, f"exit={exit_code}\nstdout:\n{rem.stdout}\nstderr:\n{rem.stderr}")
                    p_hb.wait(timeout=5)
                    self._assert_pid_dead(p_hb.pid, f"pgrep exit {exit_code} must fall back to /proc and stop HomeBox")
                    self.assertIsNone(p_other.poll(), f"pgrep exit {exit_code}: unrelated same-UID process must survive")
                    pgrep_calls = [r for r in self._read_sh_commands() if r[0] == "pgrep"]
                    self.assertTrue(pgrep_calls, f"Expected pgrep to be invoked before falling back on exit {exit_code}")
                finally:
                    for p in (p_hb, p_other):
                        if p.poll() is None:
                            p.kill()
                            p.wait(timeout=5)
                        shutil.rmtree(self.root / "proc" / str(p.pid), ignore_errors=True)

    def test_update_sweeps_leftover_seed_process_after_stage_stops_active_service(self):
        # Nit n2: when af-homebox.service IS active at preflight, preflight skips process cleanup,
        # so an orphaned seed process must still be swept immediately after stage_app_archive stops the service.
        res1 = self._run_script(
            self.installer,
            {
                "AF_PACKAGE_ACTION": "install",
                "TEST_VERSION": "0.27.0",
                "MASTER_USER": "alice",
                "AF_CONFIG_PASS": "StrongPass123!",
            },
        )
        self.assertEqual(res1.returncode, 0, res1.stderr)
        self.assertTrue((self.root / ".svc-af-homebox.running").is_file())
        (self.root / ".mock-homebox-pids").unlink(missing_ok=True)

        p_orphan_seed = subprocess.Popen(
            [sys.executable, "-c", "import time, sys; time.sleep(60)", str(self.root / "orphan-seed-active-svc")],
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        )
        p_unrelated = subprocess.Popen(
            [sys.executable, "-c", "import time, sys; time.sleep(60)", str(self.root / "unrelated-active-svc")],
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        )
        try:
            self._register_mock_proc(p_orphan_seed.pid, 999, str(self.root / "opt/homebox/homebox"))
            self._register_mock_proc(p_unrelated.pid, 999, "/usr/bin/redis-server")

            res2 = self._run_script(
                self.installer,
                {
                    "AF_PACKAGE_ACTION": "update",
                    "TEST_VERSION": "0.27.1",
                },
            )
            self.assertEqual(res2.returncode, 0, f"stdout:\n{res2.stdout}\nstderr:\n{res2.stderr}")
            p_orphan_seed.wait(timeout=5)
            self._assert_pid_dead(p_orphan_seed.pid, "orphan seed process must be swept after stage_app_archive stops service")
            self.assertIsNone(p_unrelated.poll(), "unrelated same-UID process must survive post-stage sweep")
        finally:
            for p in (p_orphan_seed, p_unrelated):
                if p.poll() is None:
                    p.kill()
                    p.wait(timeout=5)
                shutil.rmtree(self.root / "proc" / str(p.pid), ignore_errors=True)

    def test_default_paths_are_rewritable_without_env_overrides(self):
        installer_src = (ROOT / "packages/package/install/installpackage-homebox").read_text(encoding="utf-8")
        remover_src = (ROOT / "packages/package/remove/removepackage-homebox").read_text(encoding="utf-8")
        for label, src in (("installpackage-homebox", installer_src), ("removepackage-homebox", remover_src)):
            for forbidden in (":-/" + "var/log/aetherflow", ":-/" + "var/lib/aetherflow", ":-/" + "var/tmp"):
                self.assertNotIn(
                    forbidden,
                    src,
                    f"{label} must assign default paths to plain variables before parameter expansion so fixture path rewriting captures them",
                )
        self.assertIn('_AF_DEFAULT_PRIMARY_CREDS_FILE="/var/lib/aetherflow/.master.creds"', installer_src)
        self.assertIn('DEFAULT_LOGFILE="/var/log/aetherflow/install-${PACKAGE_NAME}.log"', installer_src)
        self.assertIn('DEFAULT_SCRATCH_ROOT="/var/tmp"', installer_src)
        self.assertIn('DEFAULT_LOGFILE="/var/log/aetherflow/remove-${PACKAGE_NAME}.log"', remover_src)


@unittest.skipUnless(os.name == "posix" and shutil.which("bash"), "Requires Linux Bash")
class HomeBoxCatalogLifecycleContract(unittest.TestCase):
    assert_catalog_package_lifecycle = matrix.CatalogLifecycleMatrix.assert_catalog_package_lifecycle
    verify_active_state = matrix.CatalogLifecycleMatrix.verify_active_state
    verify_version_receipts_removed = matrix.CatalogLifecycleMatrix.verify_version_receipts_removed

    def test_catalog_lifecycle_contract(self):
        self.assert_catalog_package_lifecycle("homebox")


if __name__ == "__main__":
    unittest.main()
