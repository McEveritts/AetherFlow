#!/usr/bin/env python3
"""Isolated mocked lifecycle tests for the Glance AetherMarketplace installer and remover."""
import base64
import hashlib
import io
import ipaddress
import json
import os
from pathlib import Path
import re
import shutil
import socket
import stat
import struct
import subprocess
import sys
import tarfile
import tempfile
import unittest

import yaml

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "tests"))
from installer_test_helpers import (  # noqa: E402
    replace_paths_once,
    stage_common_sh_into,
)
import test_marketplace_catalog_lifecycle_matrix as matrix  # noqa: E402


def _format_proc_ip_hex(ip_str):
    """Return (table_name, hex_ip) in Linux /proc/net/tcp{,6} format."""
    addr = ipaddress.ip_address(ip_str)
    if addr.version == 4:
        val = struct.unpack("=I", socket.inet_pton(socket.AF_INET, str(addr)))[0]
        return "tcp", f"{val:08X}"
    words = struct.unpack("=4I", socket.inet_pton(socket.AF_INET6, str(addr)))
    return "tcp6", "".join(f"{w:08X}" for w in words)


def _format_proc_tcp_line(sl, ip_hex, port, inode, is_v6=False):
    rem = ("0" * 32) if is_v6 else ("0" * 8)
    return (
        f"  {sl}: {ip_hex}:{port:04X} {rem}:0000 0A 00000000:00000000 "
        f"00:00000000 00000000     0        0 {inode} 1 0000000000000000 100 0 0 10 0\n"
    )


SH_SLEEP = """#!/bin/sh
exit 0
"""

SH_MOUNTPOINT = """#!/bin/sh
target=""
for arg in "$@"; do
    case "$arg" in
        -*) continue ;;
        *) target="$arg" ;;
    esac
done
if [ -n "${TEST_MOUNTPOINT_PATH:-}" ] && [ "$target" = "$TEST_MOUNTPOINT_PATH" ]; then
    exit 0
fi
exit 1
"""

SH_CHOWN = """#!/bin/sh
ROOT="${TEST_ROOT:-__TEST_ROOT__}"
printf '%s\\n' "$*" >> "$ROOT/chown.log"
exit 0
"""

SH_APT_GET = """#!/bin/sh
ROOT="${TEST_ROOT:-__TEST_ROOT__}"
printf '{"cmd":"apt-get","args":' >> "$ROOT/commands.jsonl"
sep=""
printf '[' >> "$ROOT/commands.jsonl"
for a in "$@"; do
    printf '%s"%s"' "$sep" "$a" >> "$ROOT/commands.jsonl"
    sep=","
done
printf ']}\\n' >> "$ROOT/commands.jsonl"
exit 0
"""

SH_UFW = """#!/bin/sh
ROOT="${TEST_ROOT:-__TEST_ROOT__}"
printf 'Status: inactive\\n'
exit 0
"""

SH_SYSTEMCTL = """#!/bin/sh
ROOT="${TEST_ROOT:-__TEST_ROOT__}"
printf '%s\\n' "$*" >> "$ROOT/systemctl.log"

action=""
unit=""
has_now=0
has_quiet=0
for arg in "$@"; do
    case "$arg" in
        --) continue ;;
        --now) has_now=1; continue ;;
        --quiet|-q) has_quiet=1; continue ;;
        --property=*) continue ;;
        -*) continue ;;
    esac
    if [ -z "$action" ]; then
        action="$arg"
    else
        unit="$arg"
    fi
done

unit_base="${unit%.service}"
running="$ROOT/.svc-${unit_base}.running"
enabled="$ROOT/.svc-${unit_base}.enabled"
unit_file="$ROOT/etc/systemd/system/${unit_base}.service"

case "$action" in
    daemon-reload)
        if [ "${TEST_FAILURE:-}" = "daemon-reload" ]; then
            exit 1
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
            if [ "$unit_base" = "af-glance" ]; then
                python3 "$ROOT/mock-bin/proc_sync.py" start
            fi
        fi
        exit 0
        ;;
    disable)
        rm -f "$enabled"
        exit 0
        ;;
    stop)
        if [ "$unit_base" = "af-glance" ]; then
            if [ "${TEST_FAILURE:-}" = "stop" ]; then
                exit 1
            fi
        fi
        rm -f "$running"
        if [ "$unit_base" = "af-glance" ]; then
            python3 "$ROOT/mock-bin/proc_sync.py" stop
            if [ "${TEST_CORRUPT_CFG_ON_STOP:-}" = "1" ] && [ -f "$ROOT/etc/glance/glance.yml" ]; then
                printf 'server: [unclosed-flow\\n' > "$ROOT/etc/glance/glance.yml"
                rm -f "$ROOT/.corrupt-once" 2>/dev/null || true
            fi
        fi
        exit 0
        ;;
    start|restart)
        if [ "$unit_base" = "af-glance" ]; then
            if [ "${TEST_FAILURE:-}" = "restart" ]; then
                exit 1
            fi
        fi
        : > "$running"
        if [ "$unit_base" = "af-glance" ]; then
            python3 "$ROOT/mock-bin/proc_sync.py" start
        fi
        exit 0
        ;;
    is-active)
        if [ -f "$running" ]; then
            [ "$has_quiet" -eq 1 ] || printf 'active\\n'
            exit 0
        else
            [ "$has_quiet" -eq 1 ] || printf 'inactive\\n'
            exit 3
        fi
        ;;
    is-enabled)
        if [ -f "$enabled" ]; then
            [ "$has_quiet" -eq 1 ] || printf 'enabled\\n'
            exit 0
        else
            [ "$has_quiet" -eq 1 ] || printf 'disabled\\n'
            exit 1
        fi
        ;;
    show)
        load="not-found"
        [ -f "$unit_file" ] && load="loaded"
        if [ -f "$running" ]; then
            active="active"
            pid=4321
        else
            active="inactive"
            pid=0
        fi
        if [ -f "$enabled" ]; then
            ufs="enabled"
        elif [ -f "$unit_file" ]; then
            ufs="disabled"
        else
            ufs="not-found"
        fi
        printf 'LoadState=%s\\nActiveState=%s\\nMainPID=%s\\nControlGroup=\\nUnitFileState=%s\\n' "$load" "$active" "$pid" "$ufs"
        exit 0
        ;;
esac
exit 0
"""

SH_CURL = """#!/bin/sh
ROOT="${TEST_ROOT:-__TEST_ROOT__}"
url=""
out_file=""
write_out=""
skip_next=0
for arg in "$@"; do
    if [ "$skip_next" -eq 1 ]; then
        skip_next=0
        continue
    fi
    if [ "$skip_next" -eq 2 ]; then
        out_file="$arg"
        skip_next=0
        continue
    fi
    if [ "$skip_next" -eq 3 ]; then
        write_out="$arg"
        skip_next=0
        continue
    fi
    case "$arg" in
        -o|--output) skip_next=2 ;;
        -w|--write-out) skip_next=3 ;;
        -H|--header|--connect-timeout|--max-time|--retry|--proto|--proto-redir|--noproxy|--max-filesize|-K|--config) skip_next=1 ;;
        http://*|https://*) url="$arg" ;;
    esac
done

case "$url" in
    */api/healthz*)
        printf '%s\\n' "$url" >> "$ROOT/readiness.log"
        if [ "${TEST_FAILURE:-}" = "readiness" ] || [ ! -f "$ROOT/.svc-af-glance.running" ]; then
            exit 7
        fi
        if [ -n "$out_file" ] && [ "$out_file" != "/dev/null" ]; then
            : > "$out_file"
        fi
        if [ "$write_out" = "%{http_code}" ]; then
            printf '200'
        fi
        exit 0
        ;;
esac

exec python3 "$ROOT/mock-bin/mock_command.py" curl "$@"
"""


PROC_SYNC_PY = r'''#!/usr/bin/env python3
"""Maintains fake AF_PROC_ROOT tcp/tcp6 tables and MainPID/foreign socket fds for tests."""
import ipaddress
import json
import os
from pathlib import Path
import re
import socket
import struct
import sys

ROOT = Path(os.environ.get("TEST_ROOT") or "__TEST_ROOT__")
PROC_ROOT = Path(os.environ.get("AF_PROC_ROOT") or str(ROOT / "proc"))
STATE_FILE = ROOT / ".proc-listeners.json"

TCP_HEADER = "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n"

def format_proc_ip_hex(ip_str):
    addr = ipaddress.ip_address(ip_str)
    if addr.version == 4:
        val = struct.unpack("=I", socket.inet_pton(socket.AF_INET, str(addr)))[0]
        return "tcp", f"{val:08X}"
    words = struct.unpack("=4I", socket.inet_pton(socket.AF_INET6, str(addr)))
    return "tcp6", "".join(f"{w:08X}" for w in words)

def format_line(sl, ip_hex, port, inode, is_v6=False):
    rem = ("0" * 32) if is_v6 else ("0" * 8)
    return (
        f"  {sl}: {ip_hex}:{port:04X} {rem}:0000 0A 00000000:00000000 "
        f"00:00000000 00000000     0        0 {inode} 1 0000000000000000 100 0 0 10 0\n"
    )

def load_listeners():
    if STATE_FILE.exists():
        return json.loads(STATE_FILE.read_text(encoding="utf-8"))
    return []

def save_and_render(entries):
    STATE_FILE.write_text(json.dumps(entries, indent=2), encoding="utf-8")
    (PROC_ROOT / "net").mkdir(parents=True, exist_ok=True)
    tcp_lines = [TCP_HEADER]
    tcp6_lines = [TCP_HEADER]
    pids = set()
    for e in entries:
        pids.add(int(e["pid"]))
    # Clear old socket symlinks for known pids
    for pid_dir in PROC_ROOT.iterdir():
        if pid_dir.name.isdigit():
            fd_dir = pid_dir / "fd"
            if fd_dir.is_dir():
                for f in fd_dir.iterdir():
                    f.unlink(missing_ok=True)
    sl4 = 0
    sl6 = 0
    fd_counter = {}
    for e in entries:
        pid = int(e["pid"])
        port = int(e["port"])
        host = e["host"]
        inode = int(e["inode"])
        table, ip_hex = format_proc_ip_hex(host)
        if table == "tcp":
            tcp_lines.append(format_line(sl4, ip_hex, port, inode, is_v6=False))
            sl4 += 1
        else:
            tcp6_lines.append(format_line(sl6, ip_hex, port, inode, is_v6=True))
            sl6 += 1
        pdir = PROC_ROOT / str(pid)
        fdir = pdir / "fd"
        fdir.mkdir(parents=True, exist_ok=True)
        (pdir / "stat").write_text(f"{pid} (glance) S 1 1 1 0 -1 0 0 0 0 0 0 0 0 0 20 0 1 0 1 0 0\n", encoding="utf-8")
        fd_num = fd_counter.get(pid, 3)
        fd_counter[pid] = fd_num + 1
        link = fdir / str(fd_num)
        link.unlink(missing_ok=True)
        link.symlink_to(f"socket:[{inode}]")
    (PROC_ROOT / "net" / "tcp").write_text("".join(tcp_lines), encoding="utf-8")
    (PROC_ROOT / "net" / "tcp6").write_text("".join(tcp6_lines), encoding="utf-8")

def _expand_includes(path, depth=0):
    if depth > 10 or not path.is_file():
        return ""
    raw = path.read_text(encoding="utf-8", errors="ignore")
    inc_re = re.compile(r"(?m)^([ \t]*)(?:-[ \t]*)?(?:!|\$)include:[ \t]*(.+)$")
    def _repl(m):
        indent = m.group(1)
        inc_p = Path(m.group(2).strip())
        if not inc_p.is_absolute():
            inc_p = path.parent / inc_p
        sub = _expand_includes(inc_p, depth + 1)
        return "\n".join((indent + ln) if ln else "" for ln in sub.split("\n"))
    return inc_re.sub(_repl, raw)

def detect_glance_host_port():
    port = int(os.environ.get("AF_APP_PORT") or "8464")
    host = "127.0.0.1"
    cfg_path = ROOT / "etc/glance/glance.yml"
    if cfg_path.is_file():
        raw = _expand_includes(cfg_path)
        # Quick scan for server.host and server.port
        in_srv = False
        for line in raw.split("\n"):
            s = line.strip()
            if not s or s.startswith("#"):
                continue
            ind = len(line) - len(line.lstrip(" "))
            if ind == 0:
                in_srv = bool(re.match(r"^(?:server|\"server\"|'server')\s*:", line))
                continue
            if in_srv:
                m_p = re.match(r"^[ ]+(?:port|\"port\"|'port')\s*:\s*[\"']?([0-9]+)[\"']?", line)
                if m_p:
                    port = int(m_p.group(1))
                m_h = re.match(r"^[ ]+(?:host|\"host\"|'host')\s*:\s*[\"']?([^\"'#\s]+)[\"']?", line)
                if m_h:
                    h = m_h.group(1).strip()
                    if h.startswith("[") and h.endswith("]"):
                        h = h[1:-1]
                    if h and "${" not in h and h != "*":
                        if h.lower() == "localhost":
                            host = "127.0.0.1"
                        else:
                            try:
                                ipaddress.ip_address(h)
                                host = h
                            except ValueError:
                                pass
    return host, port

action = sys.argv[1] if len(sys.argv) > 1 else ""
entries = load_listeners()
# Always drop previous af-glance (pid 4321) entries
entries = [e for e in entries if int(e["pid"]) != 4321]

if action == "start":
    mode = os.environ.get("TEST_LISTENER_MODE", "owned")
    host, port = detect_glance_host_port()
    if mode == "owned":
        entries.append({"pid": 4321, "host": host, "port": port, "inode": 43210})
    elif mode == "foreign-after-start":
        # Unit stays active (MainPID=4321), but a foreign process (PID=9999) holds the port!
        entries.append({"pid": 9999, "host": host, "port": port, "inode": 99991})
    elif mode == "nonloopback-plus-foreign-loopback":
        # Unit owns the non-loopback IP, while a foreign process squats 127.0.0.1:<port>!
        entries.append({"pid": 4321, "host": host, "port": port, "inode": 43210})
        entries.append({"pid": 9999, "host": "127.0.0.1", "port": port, "inode": 99992})
    elif mode == "nonloopback-plus-unrelated-dot127":
        # Unit owns the non-loopback IP, while an unrelated process listens on 10.0.0.127:<port>.
        entries.append({"pid": 4321, "host": host, "port": port, "inode": 43210})
        entries.append({"pid": 8888, "host": "10.0.0.127", "port": port, "inode": 88881})
    elif mode == "none":
        # Unit stays active but failed to bind any socket
        pass
    # Also ensure /proc/4321 exists so af_listener_owned_by_unit sees MainPID is alive
    pdir = PROC_ROOT / "4321"
    (pdir / "fd").mkdir(parents=True, exist_ok=True)
    (pdir / "stat").write_text("4321 (glance) S 1 1 1 0 -1 0 0 0 0 0 0 0 0 0 20 0 1 0 1 0 0\n", encoding="utf-8")

save_and_render(entries)
'''


MOCK_COMMAND = r'''#!/usr/bin/env python3
import hashlib
import json
import os
from pathlib import Path
import shutil
import sys

DEFAULT_ROOT = "__TEST_ROOT__"
HELPERS_DIR = "__HELPERS_DIR__"
root = Path(os.environ.get("TEST_ROOT") or DEFAULT_ROOT)
if Path(sys.argv[0]).name == "mock_command.py":
    command = sys.argv[1]
    args = sys.argv[2:]
else:
    command = Path(sys.argv[0]).name
    args = sys.argv[1:]

state_file = root / ".mock-state.json"

def load_state():
    if state_file.exists():
        return json.loads(state_file.read_text(encoding="utf-8"))
    return {}

def save_state(state):
    state_file.write_text(json.dumps(state, indent=2), encoding="utf-8")

def log_cmd(extra=None):
    rec = {
        "cmd": command,
        "args": args,
        "leaked_secret_env": sorted(
            k for k in ("MASTER_PASS", "MASTER_HA1", "AF_PASS", "AF_CONFIG_PASS")
            if k in os.environ
        ),
    }
    if extra:
        rec.update(extra)
    with (root / "commands.jsonl").open("a", encoding="utf-8") as fh:
        fh.write(json.dumps(rec) + "\n")

def env_flag(name, default=""):
    return os.environ.get(name, default)

if command == "dpkg":
    log_cmd()
    if "--print-architecture" in args:
        print(env_flag("TEST_ARCH", "amd64"))
        sys.exit(0)
    if "--compare-versions" in args:
        sys.path.insert(0, HELPERS_DIR)
        from installer_test_helpers import dpkg_compare_versions_exit_code
        sys.exit(dpkg_compare_versions_exit_code(args))
    sys.exit(0)

if command == "id":
    log_cmd()
    if args == ["-u"]:
        print("0")
        sys.exit(0)
    if len(args) == 2 and args[0] == "-u":
        state = load_state()
        if args[1] in state.get("users", []):
            print(env_flag("TEST_GLANCE_UID", "999"))
            sys.exit(0)
        sys.exit(1)
    if len(args) == 2 and args[0] == "-G":
        state = load_state()
        if args[1] in state.get("users", []):
            print(env_flag("TEST_GLANCE_GIDS", env_flag("TEST_GLANCE_GID", "999")))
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
        uid_s = env_flag("TEST_GLANCE_UID", "999")
        gid_s = env_flag("TEST_GLANCE_GID", "999")
        shell_s = env_flag("TEST_GLANCE_SHELL", "/usr/sbin/nologin")
        if db_name == "passwd" and target in state.get("users", []):
            print(f"{target}:x:{uid_s}:{gid_s}::/var/lib/{target}:{shell_s}")
            sys.exit(0)
        if db_name == "group":
            if target in state.get("groups", []):
                print(f"{target}:x:{gid_s}:")
                sys.exit(0)
            if target == gid_s and "glance" in state.get("groups", []):
                print(f"glance:x:{gid_s}:")
                sys.exit(0)
    sys.exit(2)

if command in ("userdel", "groupdel"):
    log_cmd()
    if command == "userdel" and env_flag("TEST_FAILURE") == "userdel":
        sys.stderr.write("userdel: simulated user busy error\n")
        sys.exit(8)
    state = load_state()
    target = args[-1]
    if command == "userdel":
        state["users"] = [u for u in state.get("users", []) if u != target]
        state["purged_user"] = target
    else:
        state["groups"] = [g for g in state.get("groups", []) if g != target]
        state["purged_group"] = target
    save_state(state)
    sys.exit(0)

if command == "runuser":
    log_cmd()
    sep = args.index("--")
    sub_cmd = args[sep + 1:]
    os.execvp(sub_cmd[0], sub_cmd)

if command == "curl":
    url = ""
    out_file = ""
    write_out = ""
    i = 0
    while i < len(args):
        a = args[i]
        if a in ("-o", "--output") and i + 1 < len(args):
            out_file = args[i + 1]
            i += 2
            continue
        if a in ("-w", "--write-out") and i + 1 < len(args):
            write_out = args[i + 1]
            i += 2
            continue
        if a in ("-H", "--header", "--connect-timeout", "--max-time", "--retry", "--proto", "--proto-redir", "--noproxy", "--max-filesize", "-K", "--config") and i + 1 < len(args):
            i += 2
            continue
        if a.startswith("http://") or a.startswith("https://"):
            url = a
        i += 1

    log_cmd({"url": url, "out_file": out_file})

    latest_ver = env_flag("TEST_LATEST_VERSION", "0.8.8")
    assets_dir = root / "release-assets"

    if url == "https://github.com/glanceapp/glance/releases/latest":
        if env_flag("TEST_FAILURE") == "github-unreachable":
            sys.exit(22)
        if write_out == "%{url_effective}":
            sys.stdout.write(f"https://github.com/glanceapp/glance/releases/tag/v{latest_ver}")
        sys.exit(0)

    if url.startswith("https://api.github.com/repos/glanceapp/glance/releases/"):
        if env_flag("TEST_FAILURE") in ("github-unreachable", "metadata-fetch"):
            sys.stderr.write("curl: (22) The requested URL returned error: 403 rate limit exceeded\n")
            sys.exit(22)
        if url.endswith("/latest"):
            tag = f"v{latest_ver}"
        else:
            tag = url.rsplit("/", 1)[-1]
        ver = tag.lstrip("v")
        assets = []
        meta_mode = env_flag("TEST_METADATA_MODE")
        for arch_slug in ("linux-amd64", "linux-arm64", "linux-armv7", "linux-386"):
            fname = f"glance-{arch_slug}.tar.gz"
            tar_path = assets_dir / ver / fname
            if tar_path.exists():
                digest_hex = hashlib.sha256(tar_path.read_bytes()).hexdigest()
                if env_flag("TEST_CHECKSUM_MODE") == "mismatch":
                    digest_hex = "0" * 64
                dl_url = f"https://github.com/glanceapp/glance/releases/download/{tag}/{fname}"
                if meta_mode == "url-mismatch":
                    dl_url = f"https://evil.example/releases/download/{tag}/{fname}"
                entry = {
                    "name": fname,
                    "browser_download_url": dl_url,
                }
                if env_flag("TEST_CHECKSUM_MODE") != "missing":
                    entry["digest"] = f"sha256:{digest_hex}"
                assets.append(entry)
        resp_tag = "v9.9.9" if meta_mode == "tag-mismatch" else tag
        payload = json.dumps({"tag_name": resp_tag, "assets": assets}).encode("utf-8")
        if out_file and out_file != "/dev/null":
            Path(out_file).write_bytes(payload)
        else:
            sys.stdout.buffer.write(payload)
        sys.exit(0)

    if url.startswith("https://github.com/glanceapp/glance/releases/download/"):
        parts = url.split("/")
        tag = parts[-2]
        fname = parts[-1]
        ver = tag.lstrip("v")
        tar_path = assets_dir / ver / fname
        if not tar_path.exists():
            sys.stderr.write(f"404 Not Found: {url}\n")
            sys.exit(22)
        if out_file and out_file != "/dev/null":
            shutil.copy2(tar_path, out_file)
        else:
            sys.stdout.buffer.write(tar_path.read_bytes())
        sys.exit(0)

    sys.stderr.write(f"Unexpected mock curl URL: {url}\n")
    sys.exit(22)

log_cmd()
sys.exit(0)
'''


FAKE_GLANCE_BIN = r'''#!/usr/bin/env python3
import json
import os
from pathlib import Path
import re
import sys

import yaml

VERSION = "__VERSION__"
TEST_ROOT = "__TEST_ROOT__"

def log_call(argv):
    with (Path(TEST_ROOT) / "glance-bin.jsonl").open("a", encoding="utf-8") as fh:
        fh.write(json.dumps({"version": VERSION, "argv": argv, "cwd": os.getcwd()}) + "\n")

args = sys.argv[1:]
log_call(args)

if len(args) == 1 and args[0] in ("--version", "-v", "version"):
    print(f"v{VERSION}")
    sys.exit(0)

config_path = "glance.yml"
pos = []
i = 0
while i < len(args):
    if args[i] == "--config" and i + 1 < len(args):
        config_path = args[i + 1]
        i += 2
        continue
    if args[i].startswith("--config="):
        config_path = args[i].split("=", 1)[1]
        i += 1
        continue
    pos.append(args[i])
    i += 1

if pos and pos[0] == "password:hash":
    sys.stderr.write("ERROR: installer must never pass plaintext password on argv via password:hash\n")
    sys.exit(99)

INCLUDE_RE = re.compile(r"(?m)^([ \t]*)(?:-[ \t]*)?(?:!|\$)include:[ \t]*(.+)$")

def parse_yaml_includes(main_path, depth=0):
    if depth > 20:
        raise ValueError("recursion depth limit of 20 reached")
    p = Path(main_path).resolve()
    text = p.read_text(encoding="utf-8")
    def _repl(m):
        indent = m.group(1)
        inc_raw = m.group(2).strip()
        inc_path = Path(inc_raw)
        if not inc_path.is_absolute():
            inc_path = p.parent / inc_path
        inc_text = parse_yaml_includes(inc_path, depth + 1)
        return "\n".join((indent + ln) if ln else "" for ln in inc_text.splitlines())
    return INCLUDE_RE.sub(_repl, text)

if pos == ["config:print"]:
    try:
        resolved = parse_yaml_includes(config_path)
    except Exception as exc:
        sys.stderr.write(f"Could not parse config file: {exc}\n")
        sys.exit(1)
    sys.stdout.write(resolved + ("\n" if not resolved.endswith("\n") else ""))
    sys.exit(0)

if pos == ["config:validate"]:
    fail_marker = Path(TEST_ROOT) / ".fail-config-validate"
    if fail_marker.exists():
        sys.stderr.write("Config file is invalid: simulated config:validate failure\n")
        sys.exit(1)
    try:
        raw = parse_yaml_includes(config_path)
    except Exception as exc:
        sys.stderr.write(f"Could not parse config file: {exc}\n")
        sys.exit(1)
    # Upstream config:validate runs parseConfigVariables over the full include-resolved
    # text INCLUDING comments (ignoring escaped \${...}).
    if re.search(r"(^|[^\\])\$\{", raw, re.MULTILINE):
        sys.stderr.write("Config file is invalid: parsing variable: environment variable not found\n")
        sys.exit(1)
    # yaml.v3 rejects leading-zero integers such as 08464 for uint16 port.
    if re.search(r"(?m)^[ \t]+port[ \t]*:[ \t]*0[0-9]+[ \t]*(?:#.*)?$", raw):
        sys.stderr.write("Config file is invalid: yaml: unmarshal errors: cannot unmarshal leading-zero port into uint16\n")
        sys.exit(1)

    try:
        doc = yaml.safe_load(raw)
    except yaml.YAMLError as exc:
        sys.stderr.write(f"Config file is invalid: YAML syntax error: {exc}\n")
        sys.exit(1)
    if not isinstance(doc, dict):
        sys.stderr.write("Config file is invalid: top-level must be mapping\n")
        sys.exit(1)
    pages = doc.get("pages")
    if not isinstance(pages, list) or len(pages) == 0:
        sys.stderr.write("Config file is invalid: no pages configured\n")
        sys.exit(1)
    for idx, page in enumerate(pages, 1):
        cols = page.get("columns") if isinstance(page, dict) else None
        if not isinstance(cols, list) or len(cols) == 0 or len(cols) > 3:
            sys.stderr.write(f"Config file is invalid: page {idx} columns invalid\n")
            sys.exit(1)
        full_count = sum(1 for c in cols if isinstance(c, dict) and c.get("size") == "full")
        if full_count not in (1, 2):
            sys.stderr.write(f"Config file is invalid: page {idx} must have 1 or 2 full columns\n")
            sys.exit(1)
    srv = doc.get("server") or {}
    if isinstance(srv, dict) and srv.get("assets-path"):
        assets_p = Path(srv["assets-path"])
        if not assets_p.is_absolute():
            assets_p = Path(os.getcwd()) / assets_p
        if not assets_p.is_dir():
            sys.stderr.write(f"Config file is invalid: assets directory does not exist: {srv['assets-path']}\n")
            sys.exit(1)
    # Note: upstream Glance config:validate checks basic auth user structure, NOT base64 secret-key decoding
    # (secret-key decoding happens at server startup in upstream Glance).
    auth = doc.get("auth")
    if isinstance(auth, dict) and isinstance(auth.get("users"), dict):
        for uname, uobj in auth["users"].items():
            if len(str(uname)) < 3:
                sys.stderr.write("Config file is invalid: usernames must be at least 3 characters\n")
                sys.exit(1)
            pw = uobj.get("password", "") if isinstance(uobj, dict) else ""
            pwh = uobj.get("password-hash", "") if isinstance(uobj, dict) else ""
            if not pw and not pwh:
                sys.stderr.write(f"Config file is invalid: user {uname} must have password or password-hash\n")
                sys.exit(1)
    sys.exit(0)

sys.stderr.write(f"Unknown mock glance command: {args}\n")
sys.exit(1)
'''


class GlanceInstallerTest(unittest.TestCase):
    def setUp(self):
        self._tmp = tempfile.TemporaryDirectory(prefix="af-glance-test-", dir="/var/tmp")
        self.root = Path(self._tmp.name)
        for rel in (
            "opt/AetherFlow/packages/package/install",
            "opt/AetherFlow/packages/package/remove",
            "opt/AetherFlow/logs",
            "etc/systemd/system",
            "var/lib/aetherflow",
            "var/log/aetherflow",
            "var/backups/aetherflow-recovery",
            "var/tmp/scratch",
            "install",
            "home",
            "mock-bin",
            "release-assets",
            "proc/net",
        ):
            (self.root / rel).mkdir(parents=True, exist_ok=True)
        (self.root / "var/tmp/scratch").chmod(0o700)

        self.proc_root = self.root / "proc"
        header = "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n"
        (self.proc_root / "net/tcp").write_text(header, encoding="utf-8")
        (self.proc_root / "net/tcp6").write_text(header, encoding="utf-8")

        self.packages_dir = self.root / "opt/AetherFlow/packages"
        stage_common_sh_into(self.packages_dir)

        self.path_replacements = [
            ("/var/log/aetherflow/install-", f"{self.root}/var/log/aetherflow/install-"),
            ("/var/log/aetherflow/install.log", f"{self.root}/var/log/aetherflow/install.log"),
            ("/var/log/aetherflow/remove-", f"{self.root}/var/log/aetherflow/remove-"),
            ("/etc/systemd/system/", f"{self.root}/etc/systemd/system/"),
            ("/opt/", f"{self.root}/opt/"),
            ("/var/", f"{self.root}/var/"),
            ("/etc/", f"{self.root}/etc/"),
            ("/install", f"{self.root}/install"),
            ("/home/", f"{self.root}/home/"),
            ("/usr/local/bin/af-certbot-sync", f"{self.root}/usr/local/bin/af-certbot-sync"),
        ]

        for sh_path in [self.packages_dir / "common.sh", *sorted((self.packages_dir / "lib").glob("*.sh"))]:
            src = sh_path.read_text(encoding="utf-8")
            sh_path.write_text(replace_paths_once(src, self.path_replacements), encoding="utf-8")

        common_path = self.packages_dir / "common.sh"
        common_path.write_text(
            common_path.read_text(encoding="utf-8")
            + f'\nexport PATH="{self.root}/mock-bin:$PATH"\nrequire_root() {{ :; }}\n',
            encoding="utf-8",
        )

        self.installer = self.packages_dir / "package/install/installpackage-glance"
        self.remover = self.packages_dir / "package/remove/removepackage-glance"
        for src_rel, dst in (
            ("packages/package/install/installpackage-glance", self.installer),
            ("packages/package/remove/removepackage-glance", self.remover),
        ):
            raw = (ROOT / src_rel).read_text(encoding="utf-8")
            dst.write_text(replace_paths_once(raw, self.path_replacements), encoding="utf-8")
            dst.chmod(0o755)

        self._install_mocks()
        for ver in ("0.8.7", "0.8.8", "0.8.9"):
            self._build_release_tarball(ver, "linux-amd64")

    def tearDown(self):
        self._tmp.cleanup()

    def _install_mocks(self):
        mock_bin = self.root / "mock-bin"
        root_str = str(self.root)
        helpers_str = str(ROOT / "tests")

        for name, content in (
            ("sleep", SH_SLEEP),
            ("mountpoint", SH_MOUNTPOINT),
            ("chown", SH_CHOWN),
            ("apt-get", SH_APT_GET),
            ("ufw", SH_UFW),
            ("systemctl", SH_SYSTEMCTL),
            ("curl", SH_CURL),
            ("proc_sync.py", PROC_SYNC_PY),
        ):
            p = mock_bin / name
            p.write_text(content.replace("__TEST_ROOT__", root_str), encoding="utf-8")
            p.chmod(0o755)

        py_mock = mock_bin / "mock_command.py"
        py_mock.write_text(
            MOCK_COMMAND.replace("__TEST_ROOT__", root_str).replace("__HELPERS_DIR__", helpers_str),
            encoding="utf-8",
        )
        py_mock.chmod(0o755)

        for cmd in ("dpkg", "id", "useradd", "getent", "userdel", "groupdel", "runuser"):
            link = mock_bin / cmd
            if link.exists() or link.is_symlink():
                link.unlink()
            link.symlink_to(py_mock)

    def _set_foreign_listener(self, port, host="127.0.0.1", pid=9999, inode=99990):
        state_file = self.root / ".proc-listeners.json"
        entries = json.loads(state_file.read_text(encoding="utf-8")) if state_file.exists() else []
        entries = [e for e in entries if not (int(e["pid"]) == pid and int(e["port"]) == port)]
        entries.append({"pid": pid, "host": host, "port": port, "inode": inode})
        state_file.write_text(json.dumps(entries, indent=2), encoding="utf-8")
        subprocess.run(
            ["python3", str(self.root / "mock-bin/proc_sync.py"), "render"],
            env={
                "PATH": "/usr/bin:/bin",
                "TEST_ROOT": str(self.root),
                "AF_PROC_ROOT": str(self.proc_root),
            },
            check=True,
            timeout=30,
        )

    def _build_release_tarball(self, version, arch_slug):
        ver_dir = self.root / "release-assets" / version
        ver_dir.mkdir(parents=True, exist_ok=True)
        tar_path = ver_dir / f"glance-{arch_slug}.tar.gz"
        bin_bytes = (
            FAKE_GLANCE_BIN
            .replace("__VERSION__", version)
            .replace("__TEST_ROOT__", str(self.root))
            .encode("utf-8")
        )
        with tarfile.open(tar_path, "w:gz") as tf:
            info = tarfile.TarInfo(name="glance")
            info.size = len(bin_bytes)
            info.mode = 0o755
            tf.addfile(info, io.BytesIO(bin_bytes))
        return tar_path

    def _build_env(self, extra=None):
        env = {
            "PATH": f"{self.root / 'mock-bin'}:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin",
            "HOME": str(self.root / "home"),
            "LANG": "C.UTF-8",
            "LC_ALL": "C.UTF-8",
            "TMPDIR": str(self.root / "var/tmp"),
            "TEST_ROOT": str(self.root),
            "AF_PROC_ROOT": str(self.proc_root),
            "LOCK_DIR": str(self.root / "install"),
            "AETHERFLOW_MASTER_CREDS_FILE": str(self.root / "var/lib/aetherflow/.master.creds"),
            "AETHERFLOW_SKIP_ENV_FILES": "1",
            "AF_JOB_SCRATCH_ROOT": str(self.root / "var/tmp/scratch"),
            "AF_GLANCE_READINESS_ATTEMPTS": "2",
            "AF_CERTBOT_SYNC_BIN": "/bin/true",
            "TEST_LATEST_VERSION": "0.8.8",
        }
        if extra:
            for k, v in extra.items():
                if v is None:
                    env.pop(k, None)
                else:
                    env[k] = str(v)
        return env

    def _run(self, script, extra_env=None):
        return subprocess.run(
            ["bash", str(script)],
            env=self._build_env(extra_env),
            capture_output=True,
            text=True,
            timeout=120,
        )

    def _verify_bcrypt_password(self, bcrypt_hash, plaintext):
        try:
            import bcrypt as _bcrypt
        except ImportError:
            _bcrypt = None
        if _bcrypt is not None:
            return _bcrypt.checkpw(plaintext.encode("utf-8"), bcrypt_hash.encode("ascii"))
        htpasswd = shutil.which("htpasswd")
        if not htpasswd:
            self.skipTest("neither python3-bcrypt nor htpasswd is available on host")
        ht_file = self.root / ".htpasswd-verify"
        ht_file.write_text(f"u:{bcrypt_hash}\n", encoding="utf-8")
        res = subprocess.run(
            [htpasswd, "-vi", str(ht_file), "u"],
            input=plaintext.encode("utf-8"),
            capture_output=True,
            timeout=30,
        )
        ht_file.unlink(missing_ok=True)
        return res.returncode == 0

    def _read_install_log(self):
        p = self.root / "var/log/aetherflow/install-glance.log"
        return p.read_text(encoding="utf-8") if p.exists() else ""

    def _read_glance_bin_calls(self):
        p = self.root / "glance-bin.jsonl"
        if not p.exists():
            return []
        return [json.loads(line) for line in p.read_text(encoding="utf-8").splitlines() if line.strip()]

    def _read_commands(self):
        p = self.root / "commands.jsonl"
        if not p.exists():
            return []
        return [json.loads(line) for line in p.read_text(encoding="utf-8").splitlines() if line.strip()]

    def _read_chown_log(self):
        p = self.root / "chown.log"
        return p.read_text(encoding="utf-8") if p.exists() else ""

    def test_fresh_install_default_port_and_auth(self):
        res = self._run(
            self.installer,
            {
                "MASTER_USER": "afadmin",
                "MASTER_PASS": "Sup3rS3cret!Pass",
                "AF_UPDATE_CHANNEL": "stable",
            },
        )
        self.assertEqual(res.returncode, 0, msg=f"STDOUT:\n{res.stdout}\nSTDERR:\n{res.stderr}\nLOG:\n{self._read_install_log()}")

        self.assertIn("[PROGRESS:100]", res.stdout)
        self.assertTrue((self.root / "install/.glance.lock").is_file())
        self.assertEqual((self.root / "opt/glance/.af-version").read_text(encoding="utf-8").strip(), "0.8.8")
        self.assertTrue((self.root / "opt/glance/glance").is_file())

        # Extracted and managed paths have explicit service-usable modes despite umask 077
        self.assertEqual(stat.S_IMODE((self.root / "opt/glance").stat().st_mode), 0o755)
        self.assertEqual(stat.S_IMODE((self.root / "opt/glance/glance").stat().st_mode), 0o755)
        self.assertEqual(stat.S_IMODE((self.root / "etc/glance").stat().st_mode), 0o750)
        self.assertEqual(stat.S_IMODE((self.root / "var/lib/glance").stat().st_mode), 0o750)
        self.assertEqual(stat.S_IMODE((self.root / "var/lib/glance/assets").stat().st_mode), 0o750)
        self.assertEqual(stat.S_IMODE((self.root / "etc/systemd/system/af-glance.service").stat().st_mode), 0o644)

        # tzdata is included in apt-get install deps (Finding 15)
        apt_calls = [c["args"] for c in self._read_commands() if c["cmd"] == "apt-get" and "install" in c["args"]]
        self.assertTrue(any("tzdata" in args for args in apt_calls), msg=f"apt calls: {apt_calls}")

        # Redundant chown -h on CONFIG_FILE was removed (Finding 15)
        self.assertNotIn("glance.yml", self._read_chown_log())

        # Scratch root mode is strictly 0700 (Finding 7)
        self.assertEqual(stat.S_IMODE((self.root / "var/tmp/scratch").stat().st_mode), 0o700)

        cfg_path = self.root / "etc/glance/glance.yml"
        self.assertTrue(cfg_path.is_file())
        self.assertEqual(stat.S_IMODE(cfg_path.stat().st_mode), 0o640)
        cfg_text = cfg_path.read_text(encoding="utf-8")
        self.assertNotIn("Sup3rS3cret!Pass", cfg_text)
        self.assertNotIn("Sup3rS3cret!Pass", self._read_install_log())
        self.assertNotIn("Sup3rS3cret!Pass", res.stdout + res.stderr)
        # Username key is single-quoted (Finding 6)
        self.assertIn("    'afadmin':", cfg_text)

        doc = yaml.safe_load(cfg_text)
        self.assertEqual(doc["server"]["host"], "127.0.0.1")
        self.assertEqual(doc["server"]["port"], 8464)
        self.assertTrue(doc["server"]["proxied"])
        self.assertEqual(doc["server"]["assets-path"], str(self.root / "var/lib/glance/assets"))
        self.assertTrue((self.root / "var/lib/glance/assets").is_dir())

        secret_bytes = base64.b64decode(doc["auth"]["secret-key"], validate=True)
        self.assertEqual(len(secret_bytes), 64)

        user_entry = doc["auth"]["users"]["afadmin"]
        self.assertNotIn("password", user_entry)
        pw_hash = user_entry["password-hash"]
        self.assertRegex(pw_hash, r"^\$2[ab]\$10\$[./A-Za-z0-9]{53}$")
        self.assertTrue(self._verify_bcrypt_password(pw_hash, "Sup3rS3cret!Pass"))
        self.assertFalse(self._verify_bcrypt_password(pw_hash, "WrongPassword!"))

        bin_calls = self._read_glance_bin_calls()
        validate_calls = [c for c in bin_calls if c["argv"] == ["--config", str(cfg_path), "config:validate"]]
        self.assertTrue(validate_calls)
        self.assertEqual(validate_calls[-1]["cwd"], str(self.root / "var/lib/glance"))
        self.assertFalse(any("password:hash" in c["argv"] for c in bin_calls))

        # Systemd unit hardening (Finding 13)
        unit_text = (self.root / "etc/systemd/system/af-glance.service").read_text(encoding="utf-8")
        self.assertIn("User=glance", unit_text)
        self.assertIn("Group=glance", unit_text)
        self.assertIn(f"ExecStart={self.root / 'opt/glance/glance'} --config {cfg_path}", unit_text)
        self.assertIn("ProtectSystem=strict", unit_text)
        self.assertIn("NoNewPrivileges=yes", unit_text)
        self.assertIn("ProtectHome=true", unit_text)
        self.assertIn("PrivateTmp=yes", unit_text)
        self.assertIn("MemoryDenyWriteExecute=yes", unit_text)
        self.assertIn("ProtectProc=invisible", unit_text)
        self.assertIn(f"ReadWritePaths={self.root / 'var/lib/glance'}", unit_text)
        self.assertIn(f"ReadOnlyPaths={self.root / 'etc/glance'}", unit_text)

        readiness_log = (self.root / "readiness.log").read_text(encoding="utf-8")
        self.assertIn("http://127.0.0.1:8464/api/healthz", readiness_log)

    def test_no_secrets_in_any_command_argv(self):
        """Finding 1: neither auth.secret-key, plaintext password, nor bcrypt hash may appear in any argv."""
        argv_log = self.root / "all-argv.log"
        real_python = shutil.which("python3")
        real_openssl = shutil.which("openssl")
        real_htpasswd = shutil.which("htpasswd")
        wrap_dir = self.root / "argv-wrap-bin"
        wrap_dir.mkdir(parents=True, exist_ok=True)

        def make_wrapper(name, target_path):
            w = wrap_dir / name
            w.write_text(
                f'#!/bin/sh\n'
                f'printf "%s|" "{name}" >> "{argv_log}"\n'
                f'for a in "$@"; do printf "%s " "$a" >> "{argv_log}"; done\n'
                f'printf "\\n" >> "{argv_log}"\n'
                f'exec "{target_path}" "$@"\n',
                encoding="utf-8",
            )
            w.chmod(0o755)

        make_wrapper("python3", real_python)
        if real_openssl:
            make_wrapper("openssl", real_openssl)
        if real_htpasswd:
            make_wrapper("htpasswd", real_htpasswd)
        for cmd in (self.root / "mock-bin").iterdir():
            if cmd.name.endswith(".py"):
                continue
            make_wrapper(cmd.name, str(cmd))

        # Rebase common.sh PATH override to prefer argv-wrap-bin
        common_path = self.packages_dir / "common.sh"
        common_path.write_text(
            common_path.read_text(encoding="utf-8") + f'\nexport PATH="{wrap_dir}:$PATH"\n',
            encoding="utf-8",
        )

        pw1 = "ArgvLeakTestPass!1"
        pw2 = "ArgvLeakRotated!2"
        res1 = self._run(
            self.installer,
            {
                "PATH": f"{wrap_dir}:{self.root / 'mock-bin'}:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin",
                "MASTER_USER": "afadmin",
                "MASTER_PASS": pw1,
            },
        )
        self.assertEqual(res1.returncode, 0, msg=f"STDERR:\n{res1.stderr}\nLOG:\n{self._read_install_log()}")

        cfg_path = self.root / "etc/glance/glance.yml"
        doc1 = yaml.safe_load(cfg_path.read_text(encoding="utf-8"))
        sk1 = doc1["auth"]["secret-key"]
        h1 = doc1["auth"]["users"]["afadmin"]["password-hash"]

        res2 = self._run(
            self.installer,
            {
                "PATH": f"{wrap_dir}:{self.root / 'mock-bin'}:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin",
                "AF_PACKAGE_ACTION": "reinstall",
                "MASTER_USER": "afadmin",
                "AF_CONFIG_PASS": pw2,
                "AF_GLANCE_ROTATE_SECRET_KEY": "1",
            },
        )
        self.assertEqual(res2.returncode, 0, msg=f"STDERR:\n{res2.stderr}\nLOG:\n{self._read_install_log()}")
        doc2 = yaml.safe_load(cfg_path.read_text(encoding="utf-8"))
        sk2 = doc2["auth"]["secret-key"]
        h2 = doc2["auth"]["users"]["afadmin"]["password-hash"]
        self.assertNotEqual(sk1, sk2)
        self.assertNotEqual(h1, h2)

        logged_argv = argv_log.read_text(encoding="utf-8")
        self.assertIn("python3|", logged_argv)
        for secret in (pw1, pw2, sk1, sk2, h1, h2):
            self.assertNotIn(secret, logged_argv, msg=f"Secret leaked into argv log: {secret[:12]}...")

    def test_pre_start_foreign_listener_refused_with_rollback(self):
        """Finding 2: foreign process already bound to 127.0.0.1:8464 refuses start and rolls back."""
        self._set_foreign_listener(8464, host="127.0.0.1", pid=9999, inode=99990)
        res = self._run(
            self.installer,
            {"MASTER_USER": "afadmin", "MASTER_PASS": "ValidPass!123"},
        )
        self.assertNotEqual(res.returncode, 0)
        combined = res.stdout + res.stderr + self._read_install_log()
        self.assertRegex(combined, r"(?i)foreign process.*already listening|not exclusively owned")
        self.assertFalse((self.root / "install/.glance.lock").exists())
        self.assertFalse((self.root / "opt/glance").exists())
        self.assertFalse((self.root / "etc/glance").exists())

    def test_post_start_foreign_squatter_refused_with_rollback(self):
        """Finding 2: squatter answering /api/healthz while unit stays active fails ownership check & rolls back."""
        # First install v0.8.8 cleanly
        res1 = self._run(
            self.installer,
            {"MASTER_USER": "afadmin", "MASTER_PASS": "ValidPass!123", "TEST_LATEST_VERSION": "0.8.8"},
        )
        self.assertEqual(res1.returncode, 0, msg=res1.stderr)
        cfg_before = (self.root / "etc/glance/glance.yml").read_text(encoding="utf-8")

        # Update to v0.8.9, but simulate a squatter grabbing port 8464 after start
        res2 = self._run(
            self.installer,
            {
                "AF_PACKAGE_ACTION": "update",
                "AF_KEEP_EXISTING_SECRETS": "1",
                "TEST_LATEST_VERSION": "0.8.9",
                "TEST_LISTENER_MODE": "foreign-after-start",
            },
        )
        self.assertNotEqual(res2.returncode, 0)
        combined = res2.stdout + res2.stderr + self._read_install_log()
        self.assertRegex(combined, r"(?i)not exclusively owned|foreign listener")
        # Rolled back cleanly to v0.8.8
        self.assertEqual((self.root / "opt/glance/.af-version").read_text(encoding="utf-8").strip(), "0.8.8")
        self.assertIn('VERSION = "0.8.8"', (self.root / "opt/glance/glance").read_text(encoding="utf-8"))
        self.assertEqual((self.root / "etc/glance/glance.yml").read_text(encoding="utf-8"), cfg_before)

    def test_nonloopback_bind_sets_proxied_false_warns_and_verifies_listener(self):
        """Findings 1, 2 & 12: non-loopback direct AF_BIND_ADDRESS requires AF_GLANCE_ALLOW_DIRECT_BIND=1, sets proxied: false, warns, and verifies exact IP ownership."""
        res = self._run(
            self.installer,
            {
                "MASTER_USER": "afadmin",
                "MASTER_PASS": "ValidPass!123",
                "AF_BIND_ADDRESS": "192.0.2.10",
                "AF_APP_PORT": "8490",
                "AF_GLANCE_ALLOW_DIRECT_BIND": "1",
            },
        )
        self.assertEqual(res.returncode, 0, msg=f"STDERR:\n{res.stderr}\nLOG:\n{self._read_install_log()}")
        combined = res.stdout + res.stderr + self._read_install_log()
        self.assertIn("AF_GLANCE_ALLOW_DIRECT_BIND=1", combined)
        self.assertIn("127.0.0.1:8490 must stay free", combined)
        self.assertIn("directly exposed", combined)
        self.assertIn("proxied: false", combined)
        doc = yaml.safe_load((self.root / "etc/glance/glance.yml").read_text(encoding="utf-8"))
        self.assertEqual(doc["server"]["host"], "192.0.2.10")
        self.assertIs(doc["server"]["proxied"], False)

        # Now verify a foreign squatter on that non-loopback IP fails closed with rollback
        res2 = self._run(
            self.installer,
            {
                "AF_PACKAGE_ACTION": "reinstall",
                "AF_BIND_ADDRESS": "192.0.2.10",
                "AF_APP_PORT": "8490",
                "AF_GLANCE_ALLOW_DIRECT_BIND": "1",
                "AF_KEEP_EXISTING_SECRETS": "1",
                "TEST_LISTENER_MODE": "foreign-after-start",
            },
        )
        self.assertNotEqual(res2.returncode, 0)
        combined2 = res2.stdout + res2.stderr + self._read_install_log()
        self.assertRegex(combined2, r"(?i)not exclusively owned|foreign listener")

    def test_stage_cp_backup_failure_preserves_live_config(self):
        """Finding 3: failing cp -a of glance.yml into data-0 must abort stage_app_archive (errexit active)."""
        res1 = self._run(
            self.installer,
            {"MASTER_USER": "afadmin", "MASTER_PASS": "ValidPass!123", "TEST_LATEST_VERSION": "0.8.8"},
        )
        self.assertEqual(res1.returncode, 0, msg=res1.stderr)
        cfg_path = self.root / "etc/glance/glance.yml"
        cfg_before = cfg_path.read_text(encoding="utf-8")

        real_cp = shutil.which("cp")
        cp_mock = self.root / "mock-bin/cp"
        cp_mock.write_text(
            f'#!/bin/sh\n'
            f'for a in "$@"; do\n'
            f'    case "$a" in\n'
            f'        */data-0) echo "cp: simulated backup write error" >&2; exit 1 ;;\n'
            f'    esac\n'
            f'done\n'
            f'exec "{real_cp}" "$@"\n',
            encoding="utf-8",
        )
        cp_mock.chmod(0o755)
        try:
            res2 = self._run(
                self.installer,
                {
                    "AF_PACKAGE_ACTION": "update",
                    "AF_APP_PORT": "8888",
                    "AF_KEEP_EXISTING_SECRETS": "1",
                    "TEST_LATEST_VERSION": "0.8.9",
                    "TEST_FAILURE": "readiness",
                },
            )
        finally:
            cp_mock.unlink(missing_ok=True)

        self.assertNotEqual(res2.returncode, 0)
        combined = res2.stdout + res2.stderr + self._read_install_log()
        self.assertIn("simulated backup write error", combined)
        # Live glance.yml must be byte-identical and binary must NOT have been swapped
        self.assertEqual(cfg_path.read_text(encoding="utf-8"), cfg_before)
        self.assertEqual((self.root / "opt/glance/.af-version").read_text(encoding="utf-8").strip(), "0.8.8")
        self.assertIn('VERSION = "0.8.8"', (self.root / "opt/glance/glance").read_text(encoding="utf-8"))

    def test_stage_systemctl_stop_failure_aborts_before_binary_swap(self):
        """Finding 3: failing systemctl stop inside stage_app_archive must abort before any binary swap."""
        res1 = self._run(
            self.installer,
            {"MASTER_USER": "afadmin", "MASTER_PASS": "ValidPass!123", "TEST_LATEST_VERSION": "0.8.8"},
        )
        self.assertEqual(res1.returncode, 0, msg=res1.stderr)
        cfg_before = (self.root / "etc/glance/glance.yml").read_text(encoding="utf-8")

        res2 = self._run(
            self.installer,
            {
                "AF_PACKAGE_ACTION": "update",
                "AF_KEEP_EXISTING_SECRETS": "1",
                "TEST_LATEST_VERSION": "0.8.9",
                "TEST_FAILURE": "stop",
            },
        )
        self.assertNotEqual(res2.returncode, 0)
        combined = res2.stdout + res2.stderr + self._read_install_log()
        self.assertRegex(combined, r"(?i)cannot prove.*stopped|refusing teardown")
        self.assertEqual((self.root / "opt/glance/.af-version").read_text(encoding="utf-8").strip(), "0.8.8")
        self.assertIn('VERSION = "0.8.8"', (self.root / "opt/glance/glance").read_text(encoding="utf-8"))
        self.assertEqual((self.root / "etc/glance/glance.yml").read_text(encoding="utf-8"), cfg_before)

    def test_config_validate_runs_from_working_dir_and_prints_first_error(self):
        """Finding 4: relative assets-path validates from /var/lib/glance; validation error prints first line."""
        res1 = self._run(
            self.installer,
            {"MASTER_USER": "afadmin", "MASTER_PASS": "ValidPass!123", "TEST_LATEST_VERSION": "0.8.8"},
        )
        self.assertEqual(res1.returncode, 0, msg=res1.stderr)
        cfg_path = self.root / "etc/glance/glance.yml"
        cfg_text = cfg_path.read_text(encoding="utf-8")
        # Switch assets-path to relative "assets" (valid only from WorkingDirectory=/var/lib/glance)
        cfg_text = re.sub(r"assets-path:.*", "assets-path: assets", cfg_text)
        cfg_path.write_text(cfg_text, encoding="utf-8")

        res2 = self._run(
            self.installer,
            {"AF_PACKAGE_ACTION": "update", "AF_KEEP_EXISTING_SECRETS": "1", "TEST_LATEST_VERSION": "0.8.9"},
        )
        self.assertEqual(res2.returncode, 0, msg=f"STDERR:\n{res2.stderr}\nLOG:\n{self._read_install_log()}")
        bin_calls = self._read_glance_bin_calls()
        self.assertEqual(bin_calls[-1]["cwd"], str(self.root / "var/lib/glance"))

        # Now simulate a config:validate failure and verify the validator's first error line is printed
        (self.root / ".fail-config-validate").write_text("1", encoding="utf-8")
        res3 = self._run(
            self.installer,
            {"AF_PACKAGE_ACTION": "reinstall", "AF_KEEP_EXISTING_SECRETS": "1", "TEST_LATEST_VERSION": "0.8.9"},
        )
        self.assertNotEqual(res3.returncode, 0)
        combined = res3.stdout + res3.stderr + self._read_install_log()
        self.assertIn("simulated config:validate failure", combined)

    def test_env_var_config_skips_validate_and_preserves_expr_port_host(self):
        """Finding 4: ${VAR} config skips config:validate with warning and never rewrites ${...} port/host."""
        res1 = self._run(
            self.installer,
            {"MASTER_USER": "afadmin", "MASTER_PASS": "ValidPass!123", "TEST_LATEST_VERSION": "0.8.8"},
        )
        self.assertEqual(res1.returncode, 0, msg=res1.stderr)

        cfg_path = self.root / "etc/glance/glance.yml"
        env_cfg = (
            "server:\n"
            "  host: ${GLANCE_HOST}\n"
            "  port: ${GLANCE_PORT}\n"
            "  proxied: true\n"
            "pages:\n"
            "  - name: Home\n"
            "    columns:\n"
            "      - size: full\n"
            "        widgets:\n"
            "          - type: custom-api\n"
            "            headers:\n"
            "              Authorization: Bearer ${MY_API_TOKEN}\n"
        )
        cfg_path.write_text(env_cfg, encoding="utf-8")
        (self.root / "glance-bin.jsonl").unlink(missing_ok=True)

        # Runner always passes AF_APP_PORT; also pass AF_BIND_ADDRESS to verify neither clobbers ${...}
        res2 = self._run(
            self.installer,
            {
                "AF_PACKAGE_ACTION": "update",
                "AF_APP_PORT": "8464",
                "AF_BIND_ADDRESS": "127.0.0.1",
                "AF_KEEP_EXISTING_SECRETS": "1",
                "TEST_LATEST_VERSION": "0.8.9",
            },
        )
        self.assertEqual(res2.returncode, 0, msg=f"STDERR:\n{res2.stderr}\nLOG:\n{self._read_install_log()}")
        combined = res2.stdout + res2.stderr + self._read_install_log()
        self.assertIn("Skipping Glance config:validate", combined)
        self.assertIn("Preserving environment-referenced server.port", combined)
        self.assertIn("Preserving environment-referenced server.host", combined)
        # Config preserved byte-for-byte (neither ${GLANCE_HOST} nor ${GLANCE_PORT} rewritten)
        self.assertEqual(cfg_path.read_text(encoding="utf-8"), env_cfg)
        # config:validate was NOT invoked
        self.assertEqual(self._read_glance_bin_calls(), [])

    def test_include_directives_handling(self):
        """Finding 3 (re-audit #2): real upstream !include: and $include: line syntax."""
        res1 = self._run(
            self.installer,
            {"MASTER_USER": "afadmin", "MASTER_PASS": "ValidPass!123", "TEST_LATEST_VERSION": "0.8.8"},
        )
        self.assertEqual(res1.returncode, 0, msg=res1.stderr)
        cfg_dir = self.root / "etc/glance"
        cfg_path = cfg_dir / "glance.yml"

        # Included page file (real Glance format for `pages:\n  - !include: home.yml`)
        (cfg_dir / "home.yml").write_text(
            "- name: Home\n"
            "  columns:\n"
            "    - size: full\n"
            "      widgets:\n"
            "        - type: clock\n",
            encoding="utf-8",
        )
        # Included server block for `server:\n  !include: server.yml`
        (cfg_dir / "server.yml").write_text(
            "host: 127.0.0.1\n"
            "port: 8464\n",
            encoding="utf-8",
        )
        # Top-level server include file for `!include: top-server.yml` / `$include: top-server.yml`
        (cfg_dir / "top-server.yml").write_text(
            "server:\n"
            "  host: 127.0.0.1\n"
            "  port: 8464\n",
            encoding="utf-8",
        )

        # 1. Real upstream `pages:\n  - !include: home.yml` parses cleanly and still allows server.port patch
        inc_pages_cfg = (
            "server:\n"
            '  host: "127.0.0.1"\n'
            "  port: 8464\n"
            "pages:\n"
            "  - !include: home.yml\n"
        )
        cfg_path.write_text(inc_pages_cfg, encoding="utf-8")
        res_inc_pages = self._run(
            self.installer,
            {
                "AF_PACKAGE_ACTION": "update",
                "AF_APP_PORT": "8555",
                "AF_KEEP_EXISTING_SECRETS": "1",
                "TEST_LATEST_VERSION": "0.8.9",
            },
        )
        self.assertEqual(res_inc_pages.returncode, 0, msg=f"STDERR:\n{res_inc_pages.stderr}\nLOG:\n{self._read_install_log()}")
        patched = cfg_path.read_text(encoding="utf-8")
        self.assertIn("port: 8555", patched)
        self.assertIn("  - !include: home.yml", patched)

        # 2. `server:\n  !include: server.yml` with no explicit change -> skips patching and succeeds
        in_srv_bang_cfg = (
            "server:\n"
            "  !include: server.yml\n"
            "pages:\n"
            "  - !include: home.yml\n"
        )
        cfg_path.write_text(in_srv_bang_cfg, encoding="utf-8")
        res_srv_bang_skip = self._run(
            self.installer,
            {"AF_PACKAGE_ACTION": "reinstall", "AF_KEEP_EXISTING_SECRETS": "1", "TEST_LATEST_VERSION": "0.8.9"},
        )
        self.assertEqual(res_srv_bang_skip.returncode, 0, msg=f"STDERR:\n{res_srv_bang_skip.stderr}\nLOG:\n{self._read_install_log()}")
        self.assertEqual(cfg_path.read_text(encoding="utf-8"), in_srv_bang_cfg)
        self.assertIn("skipping automated server patching", res_srv_bang_skip.stdout + res_srv_bang_skip.stderr + self._read_install_log())

        # 3. `server:\n  !include: server.yml` with explicit AF_APP_PORT -> fails closed BEFORE download/stop
        (self.root / "commands.jsonl").unlink(missing_ok=True)
        res_srv_bang_refuse = self._run(
            self.installer,
            {
                "AF_PACKAGE_ACTION": "reinstall",
                "AF_APP_PORT": "8999",
                "AF_KEEP_EXISTING_SECRETS": "1",
                "TEST_LATEST_VERSION": "0.8.9",
            },
        )
        self.assertNotEqual(res_srv_bang_refuse.returncode, 0)
        self.assertIn("manage server.host/port yourself", res_srv_bang_refuse.stdout + res_srv_bang_refuse.stderr + self._read_install_log())
        self.assertEqual(cfg_path.read_text(encoding="utf-8"), in_srv_bang_cfg)
        self.assertEqual([c for c in self._read_commands() if c["cmd"] == "curl"], [])

        # 4. Top-level `$include: top-server.yml` and `!include: top-server.yml` skip when unchanged, refuse on port change
        for directive in ("$include: top-server.yml", "!include: top-server.yml"):
            with self.subTest(directive=directive):
                top_inc_cfg = (
                    f"{directive}\n"
                    "pages:\n"
                    "  - !include: home.yml\n"
                )
                cfg_path.write_text(top_inc_cfg, encoding="utf-8")
                res_skip = self._run(
                    self.installer,
                    {"AF_PACKAGE_ACTION": "reinstall", "AF_KEEP_EXISTING_SECRETS": "1", "TEST_LATEST_VERSION": "0.8.9"},
                )
                self.assertEqual(res_skip.returncode, 0, msg=f"STDERR:\n{res_skip.stderr}\nLOG:\n{self._read_install_log()}")
                self.assertEqual(cfg_path.read_text(encoding="utf-8"), top_inc_cfg)
                self.assertIn("skipping automated server patching", res_skip.stdout + res_skip.stderr + self._read_install_log())

                (self.root / "commands.jsonl").unlink(missing_ok=True)
                res_refuse = self._run(
                    self.installer,
                    {
                        "AF_PACKAGE_ACTION": "reinstall",
                        "AF_APP_PORT": "8999",
                        "AF_KEEP_EXISTING_SECRETS": "1",
                        "TEST_LATEST_VERSION": "0.8.9",
                    },
                )
                self.assertNotEqual(res_refuse.returncode, 0)
                self.assertIn("manage server.host/port yourself", res_refuse.stdout + res_refuse.stderr + self._read_install_log())
                self.assertEqual(cfg_path.read_text(encoding="utf-8"), top_inc_cfg)
                self.assertEqual([c for c in self._read_commands() if c["cmd"] == "curl"], [])

        # 5. In-server `$include:` alongside keys with explicit port change -> fails closed BEFORE download/stop
        in_srv_inc_cfg = (
            "server:\n"
            "  $include: server.yml\n"
            '  host: "127.0.0.1"\n'
            "  port: 8464\n"
            "pages:\n"
            "  - !include: home.yml\n"
        )
        cfg_path.write_text(in_srv_inc_cfg, encoding="utf-8")
        (self.root / "commands.jsonl").unlink(missing_ok=True)
        res_refuse2 = self._run(
            self.installer,
            {
                "AF_PACKAGE_ACTION": "reinstall",
                "AF_APP_PORT": "8999",
                "AF_KEEP_EXISTING_SECRETS": "1",
                "TEST_LATEST_VERSION": "0.8.9",
            },
        )
        self.assertNotEqual(res_refuse2.returncode, 0)
        self.assertIn("manage server.host/port yourself", res_refuse2.stdout + res_refuse2.stderr + self._read_install_log())
        self.assertEqual([c for c in self._read_commands() if c["cmd"] == "curl"], [])

    def test_yaml_patcher_quoted_keys_comments_and_insertion_order(self):
        """Finding 5: match quoted keys, preserve trailing # comments, insert before next section's comments."""
        res1 = self._run(
            self.installer,
            {"MASTER_USER": "afadmin", "MASTER_PASS": "ValidPass!123", "TEST_LATEST_VERSION": "0.8.8"},
        )
        self.assertEqual(res1.returncode, 0, msg=res1.stderr)
        cfg_path = self.root / "etc/glance/glance.yml"

        # Case A: quoted keys + trailing comments preserved + host always quoted
        quoted_cfg = (
            '"server":\n'
            '  "host": "0.0.0.0" # local bind comment\n'
            "  'port': 8464 # port comment\n"
            "pages:\n"
            "  - name: Home\n"
            "    columns:\n"
            "      - size: full\n"
            "        widgets:\n"
            "          - type: clock\n"
        )
        cfg_path.write_text(quoted_cfg, encoding="utf-8")
        res2 = self._run(
            self.installer,
            {
                "AF_PACKAGE_ACTION": "update",
                "AF_APP_PORT": "8601",
                "AF_KEEP_EXISTING_SECRETS": "1",
                "TEST_LATEST_VERSION": "0.8.9",
            },
        )
        self.assertEqual(res2.returncode, 0, msg=f"STDERR:\n{res2.stderr}\nLOG:\n{self._read_install_log()}")
        text2 = cfg_path.read_text(encoding="utf-8")
        self.assertIn('  host: "127.0.0.1" # local bind comment\n', text2)
        self.assertIn("  port: 8601 # port comment\n", text2)

        # Case B: missing server.host inserted BEFORE column-0 comment belonging to next section
        missing_host_cfg = (
            "server:\n"
            "  port: 8601\n"
            "\n"
            "# Pages section header comment\n"
            "pages:\n"
            "  - name: Home\n"
            "    columns:\n"
            "      - size: full\n"
            "        widgets:\n"
            "          - type: clock\n"
        )
        cfg_path.write_text(missing_host_cfg, encoding="utf-8")
        res3 = self._run(
            self.installer,
            {"AF_PACKAGE_ACTION": "reinstall", "AF_KEEP_EXISTING_SECRETS": "1", "TEST_LATEST_VERSION": "0.8.9"},
        )
        self.assertEqual(res3.returncode, 0, msg=f"STDERR:\n{res3.stderr}\nLOG:\n{self._read_install_log()}")
        text3 = cfg_path.read_text(encoding="utf-8")
        self.assertLess(text3.index('  host: "127.0.0.1"'), text3.index("# Pages section header comment"))

    def test_yaml_preflight_refuses_block_scalars_and_flow_users(self):
        """Finding 5: block scalars on patched keys and flow auth.users refused BEFORE download/stop."""
        cfg_dir = self.root / "etc/glance"
        cfg_dir.mkdir(parents=True, exist_ok=True)
        cfg_path = cfg_dir / "glance.yml"

        # 1. Block scalar on server.host (wildcard -> would patch)
        block_cfg = (
            "server:\n"
            "  host: |-\n"
            "    0.0.0.0\n"
            "  port: 8464\n"
            "pages:\n"
            "  - name: Home\n"
            "    columns:\n"
            "      - size: full\n"
            "        widgets:\n"
            "          - type: clock\n"
        )
        cfg_path.write_text(block_cfg, encoding="utf-8")
        res1 = self._run(self.installer, {"AF_PACKAGE_ACTION": "update"})
        self.assertNotEqual(res1.returncode, 0)
        self.assertRegex(res1.stdout + res1.stderr + self._read_install_log(), r"(?i)block.*scalar")
        self.assertEqual([c for c in self._read_commands() if c["cmd"] == "curl"], [])

        # 2. Flow-style auth.users when rotating password
        flow_users_cfg = (
            "server:\n"
            '  host: "127.0.0.1"\n'
            "  port: 8464\n"
            "auth:\n"
            "  secret-key: 'AAAA'\n"
            "  users: { afadmin: { password-hash: '$2a$10$aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa' } }\n"
            "pages:\n"
            "  - name: Home\n"
            "    columns:\n"
            "      - size: full\n"
            "        widgets:\n"
            "          - type: clock\n"
        )
        cfg_path.write_text(flow_users_cfg, encoding="utf-8")
        (self.root / "commands.jsonl").unlink(missing_ok=True)
        res3 = self._run(
            self.installer,
            {"AF_PACKAGE_ACTION": "reinstall", "MASTER_USER": "afadmin", "AF_CONFIG_PASS": "NewPass!123"},
        )
        self.assertNotEqual(res3.returncode, 0)
        self.assertRegex(res3.stdout + res3.stderr + self._read_install_log(), r"(?i)flow-style or null")
        self.assertEqual([c for c in self._read_commands() if c["cmd"] == "curl"], [])

    def test_fallback_parser_strips_comments_before_quotes(self):
        """Finding 5: fallback YAML parser handles quoted values followed by # comments."""
        cfg_dir = self.root / "etc/glance"
        cfg_dir.mkdir(parents=True, exist_ok=True)
        cfg_path = cfg_dir / "glance.yml"
        cfg_text = (
            "server:\n"
            '  host: "127.0.0.1" # local loopback\n'
            '  port: "8477" # custom port\n'
            "pages:\n"
            "  - name: Home\n"
            "    columns:\n"
            "      - size: full\n"
            "        widgets:\n"
            "          - type: clock\n"
        )
        cfg_path.write_text(cfg_text, encoding="utf-8")
        res = self._run(
            self.installer,
            {
                "AF_PACKAGE_ACTION": "install",
                "AF_GLANCE_TEST_NO_PYYAML": "1",
            },
        )
        self.assertEqual(res.returncode, 0, msg=f"STDERR:\n{res.stderr}\nLOG:\n{self._read_install_log()}")
        self.assertEqual(cfg_path.read_text(encoding="utf-8"), cfg_text)
        readiness_log = (self.root / "readiness.log").read_text(encoding="utf-8")
        self.assertIn("http://127.0.0.1:8477/api/healthz", readiness_log)

    def test_special_usernames_quoted_and_rotatable(self):
        """Finding 6: @admin, yes, 1234, null usernames are single-quoted and rotatable."""
        for special_user in ("@admin", "yes", "1234", "null"):
            with self.subTest(user=special_user):
                # Clean slate for each subtest
                cfg_path = self.root / "etc/glance/glance.yml"
                cfg_path.unlink(missing_ok=True)
                res1 = self._run(
                    self.installer,
                    {"MASTER_USER": special_user, "MASTER_PASS": "InitSpec!123"},
                )
                self.assertEqual(res1.returncode, 0, msg=f"user={special_user}\nSTDERR:\n{res1.stderr}\nLOG:\n{self._read_install_log()}")
                raw = cfg_path.read_text(encoding="utf-8")
                self.assertIn(f"    '{special_user}':", raw)
                doc1 = yaml.safe_load(raw)
                self.assertIn(special_user, doc1["auth"]["users"])
                h1 = doc1["auth"]["users"][special_user]["password-hash"]

                res2 = self._run(
                    self.installer,
                    {
                        "AF_PACKAGE_ACTION": "reinstall",
                        "MASTER_USER": special_user,
                        "AF_CONFIG_PASS": "RotSpec!456",
                    },
                )
                self.assertEqual(res2.returncode, 0, msg=f"user={special_user}\nSTDERR:\n{res2.stderr}\nLOG:\n{self._read_install_log()}")
                doc2 = yaml.safe_load(cfg_path.read_text(encoding="utf-8"))
                h2 = doc2["auth"]["users"][special_user]["password-hash"]
                self.assertNotEqual(h1, h2)
                self.assertTrue(self._verify_bcrypt_password(h2, "RotSpec!456"))

    def test_unbracketed_ipv6_host_repaired_on_update(self):
        """Finding 9 & re-audit #3 Finding 1: unbracketed ::ffff:127.0.0.1 repaired directly; ::1 refused without opt-in and repaired with AF_GLANCE_ALLOW_DIRECT_BIND=1."""
        cfg_dir = self.root / "etc/glance"
        cfg_dir.mkdir(parents=True, exist_ok=True)
        cfg_path = cfg_dir / "glance.yml"

        # 1. Gateway-reachable unbracketed ::ffff:127.0.0.1 repaired to [::ffff:127.0.0.1] without opt-in, probed on 127.0.0.1
        cfg_path.write_text(
            "server:\n"
            '  host: "::ffff:127.0.0.1" # ipv4-mapped loopback\n'
            "  port: 8464\n"
            "pages:\n"
            "  - name: Home\n"
            "    columns:\n"
            "      - size: full\n"
            "        widgets:\n"
            "          - type: clock\n",
            encoding="utf-8",
        )
        res_v4m = self._run(self.installer, {"AF_PACKAGE_ACTION": "update"})
        self.assertEqual(res_v4m.returncode, 0, msg=f"STDERR:\n{res_v4m.stderr}\nLOG:\n{self._read_install_log()}")
        text_v4m = cfg_path.read_text(encoding="utf-8")
        self.assertIn('  host: "[::ffff:127.0.0.1]" # ipv4-mapped loopback\n', text_v4m)
        self.assertIn("http://127.0.0.1:8464/api/healthz", (self.root / "readiness.log").read_text(encoding="utf-8"))

        # 2. Unbracketed ::1 is refused before download without AF_GLANCE_ALLOW_DIRECT_BIND=1
        cfg_path.write_text(
            "server:\n"
            '  host: "::1" # ipv6 loopback\n'
            "  port: 8464\n"
            "pages:\n"
            "  - name: Home\n"
            "    columns:\n"
            "      - size: full\n"
            "        widgets:\n"
            "          - type: clock\n",
            encoding="utf-8",
        )
        (self.root / "commands.jsonl").unlink(missing_ok=True)
        res_refuse = self._run(self.installer, {"AF_PACKAGE_ACTION": "update"})
        self.assertNotEqual(res_refuse.returncode, 0)
        self.assertIn("AF_GLANCE_ALLOW_DIRECT_BIND=1", res_refuse.stdout + res_refuse.stderr + self._read_install_log())
        self.assertEqual([c for c in self._read_commands() if c["cmd"] == "curl"], [])

        # 3. With AF_GLANCE_ALLOW_DIRECT_BIND=1, unbracketed ::1 is repaired to [::1] and probed directly
        (self.root / "readiness.log").unlink(missing_ok=True)
        res = self._run(self.installer, {"AF_PACKAGE_ACTION": "update", "AF_GLANCE_ALLOW_DIRECT_BIND": "1"})
        self.assertEqual(res.returncode, 0, msg=f"STDERR:\n{res.stderr}\nLOG:\n{self._read_install_log()}")
        text = cfg_path.read_text(encoding="utf-8")
        self.assertIn('  host: "[::1]" # ipv6 loopback\n', text)
        doc = yaml.safe_load(text)
        self.assertEqual(doc["server"]["host"], "[::1]")
        self.assertIn("http://[::1]:8464/api/healthz", (self.root / "readiness.log").read_text(encoding="utf-8"))

    def test_empty_zero_byte_config_fails_closed(self):
        """Finding 10: existing 0-byte glance.yml must fail closed BEFORE download/stop (never overwritten)."""
        cfg_dir = self.root / "etc/glance"
        cfg_dir.mkdir(parents=True, exist_ok=True)
        cfg_path = cfg_dir / "glance.yml"
        cfg_path.write_text("", encoding="utf-8")

        res = self._run(
            self.installer,
            {"MASTER_USER": "afadmin", "MASTER_PASS": "ValidPass!123"},
        )
        self.assertNotEqual(res.returncode, 0)
        combined = res.stdout + res.stderr + self._read_install_log()
        self.assertRegex(combined, r"(?i)empty|malformed")
        self.assertEqual(cfg_path.read_text(encoding="utf-8"), "")
        self.assertEqual([c for c in self._read_commands() if c["cmd"] == "curl"], [])

    def test_min_version_0_8_8_and_release_metadata_errors(self):
        """Finding 1 (re-audit #2): MIN_GLANCE_VERSION=0.8.8 (refuse 0.8.7, accept 0.8.8) & release metadata errors."""
        # 1a. 0.8.7 rejected (below 0.8.8)
        res_old = self._run(
            self.installer,
            {"MASTER_USER": "afadmin", "MASTER_PASS": "ValidPass!123", "AF_TARGET_VERSION": "0.8.7"},
        )
        self.assertNotEqual(res_old.returncode, 0)
        combined_old = res_old.stdout + res_old.stderr + self._read_install_log()
        self.assertIn("0.8.8", combined_old)
        self.assertIn("GHSA-96x7-3hwp-rcfc", combined_old)
        self.assertEqual([c for c in self._read_commands() if c["cmd"] == "curl"], [])

        # 1b. Resolved latest version 0.8.7 rejected
        res_latest_old = self._run(
            self.installer,
            {"MASTER_USER": "afadmin", "MASTER_PASS": "ValidPass!123", "TEST_LATEST_VERSION": "0.8.7"},
        )
        self.assertNotEqual(res_latest_old.returncode, 0)
        self.assertIn("0.8.8", res_latest_old.stdout + res_latest_old.stderr + self._read_install_log())

        # 1c. Exact minimum version 0.8.8 accepted
        res_exact = self._run(
            self.installer,
            {"MASTER_USER": "afadmin", "MASTER_PASS": "ValidPass!123", "AF_TARGET_VERSION": "0.8.8"},
        )
        self.assertEqual(res_exact.returncode, 0, msg=f"STDERR:\n{res_exact.stderr}\nLOG:\n{self._read_install_log()}")
        self.assertEqual((self.root / "opt/glance/.af-version").read_text(encoding="utf-8").strip(), "0.8.8")
        # Clean config/install for metadata error checks below
        res_rm = self._run(self.remover, {"DELETE_DATA": "true"})
        self.assertEqual(res_rm.returncode, 0, msg=res_rm.stderr)

        # 2. Failed release-metadata fetch reported separately from missing digest
        res_fetch = self._run(
            self.installer,
            {"MASTER_USER": "afadmin", "MASTER_PASS": "ValidPass!123", "TEST_FAILURE": "metadata-fetch"},
        )
        self.assertNotEqual(res_fetch.returncode, 0)
        combined_fetch = res_fetch.stdout + res_fetch.stderr + self._read_install_log()
        self.assertIn("Failed to fetch GitHub release metadata", combined_fetch)
        self.assertNotIn("Missing required SHA-256", combined_fetch)

        # 3. tag_name mismatch rejected
        res_tag = self._run(
            self.installer,
            {"MASTER_USER": "afadmin", "MASTER_PASS": "ValidPass!123", "TEST_METADATA_MODE": "tag-mismatch"},
        )
        self.assertNotEqual(res_tag.returncode, 0)
        self.assertIn("Failed to parse or verify GitHub release metadata", res_tag.stdout + res_tag.stderr + self._read_install_log())

        # 4. asset url mismatch (even with matching name) rejected
        res_url = self._run(
            self.installer,
            {"MASTER_USER": "afadmin", "MASTER_PASS": "ValidPass!123", "TEST_METADATA_MODE": "url-mismatch"},
        )
        self.assertNotEqual(res_url.returncode, 0)
        self.assertIn("Missing required SHA-256", res_url.stdout + res_url.stderr + self._read_install_log())

    def test_both_bcrypt_backends_python_stub_and_htpasswd(self):
        """Finding 14: explicitly exercise both python3-bcrypt backend (via stub) and htpasswd fallback."""
        stub_dir = self.root / "bcrypt-stub"
        stub_dir.mkdir(parents=True, exist_ok=True)
        marker = self.root / ".bcrypt-stub-used"
        stub_hash = "$2a$10$" + ("A" * 53)
        (stub_dir / "bcrypt.py").write_text(
            f'from pathlib import Path\n'
            f'def gensalt(rounds=10, prefix=b"2a"):\n'
            f'    return b"$2a$10$stubsalt"\n'
            f'def hashpw(pw, salt):\n'
            f'    Path({str(marker)!r}).write_text(f"len={{len(pw)}}", encoding="utf-8")\n'
            f'    return {stub_hash.encode("ascii")!r}\n',
            encoding="utf-8",
        )

        # 1. Force python3-bcrypt backend
        res_py = self._run(
            self.installer,
            {
                "MASTER_USER": "afadmin",
                "MASTER_PASS": "StubBackend!1",
                "AF_GLANCE_TEST_BCRYPT_STUB_DIR": str(stub_dir),
            },
        )
        self.assertEqual(res_py.returncode, 0, msg=f"STDERR:\n{res_py.stderr}\nLOG:\n{self._read_install_log()}")
        self.assertTrue(marker.is_file(), msg="python3-bcrypt backend was not exercised")
        doc_py = yaml.safe_load((self.root / "etc/glance/glance.yml").read_text(encoding="utf-8"))
        self.assertEqual(doc_py["auth"]["users"]["afadmin"]["password-hash"], stub_hash)

        # 2. Force htpasswd fallback on fresh install (use hermetic mock htpasswd if apache2-utils is absent on host)
        (self.root / "etc/glance/glance.yml").unlink()
        mock_htpasswd = self.root / "mock-bin/htpasswd"
        htpasswd_marker = self.root / ".htpasswd-mock-used"
        created_mock_htpasswd = False
        if not shutil.which("htpasswd"):
            try:
                import bcrypt as _host_bcrypt  # noqa: F401  (the mock htpasswd hashes with it)
            except ImportError:
                self.skipTest("neither apache2-utils htpasswd nor python3-bcrypt is available on host")
            mock_htpasswd.write_text(
                "#!/usr/bin/env python3\n"
                "import bcrypt, sys\n"
                "from pathlib import Path\n"
                "if sys.argv[1:] != ['-niB', '-C', '10', 'glanceuser']:\n"
                "    sys.stderr.write(f'Unexpected htpasswd argv: {sys.argv[1:]}\\n')\n"
                "    raise SystemExit(2)\n"
                "pw = sys.stdin.buffer.readline().rstrip(b'\\r\\n')\n"
                "digest = bcrypt.hashpw(pw, bcrypt.gensalt(rounds=10, prefix=b'2b')).decode('ascii')\n"
                "digest = '$2y$' + digest[4:]\n"
                f"Path({str(htpasswd_marker)!r}).write_text('used', encoding='utf-8')\n"
                "print(f'glanceuser:{digest}')\n",
                encoding="utf-8",
            )
            mock_htpasswd.chmod(0o755)
            created_mock_htpasswd = True
        try:
            res_ht = self._run(
                self.installer,
                {
                    "MASTER_USER": "afadmin",
                    "MASTER_PASS": "HtpasswdBack!2",
                    "AF_GLANCE_TEST_BCRYPT_MODE": "htpasswd",
                },
            )
        finally:
            if created_mock_htpasswd:
                mock_htpasswd.unlink(missing_ok=True)
        self.assertEqual(res_ht.returncode, 0, msg=f"STDERR:\n{res_ht.stderr}\nLOG:\n{self._read_install_log()}")
        if created_mock_htpasswd:
            self.assertTrue(htpasswd_marker.is_file(), msg="mock htpasswd backend was not invoked")
        doc_ht = yaml.safe_load((self.root / "etc/glance/glance.yml").read_text(encoding="utf-8"))
        ht_hash = doc_ht["auth"]["users"]["afadmin"]["password-hash"]
        self.assertNotEqual(ht_hash, stub_hash)
        self.assertTrue(ht_hash.startswith("$2a$10$"), msg=f"expected $2a$10$ normalized hash, got {ht_hash!r}")
        self.assertTrue(self._verify_bcrypt_password(ht_hash, "HtpasswdBack!2"))

    def test_preexisting_master_creds_file_seeds_auth(self):
        """Finding 14: pre-existing .master.creds seeds initial auth without env vars."""
        creds_file = self.root / "var/lib/aetherflow/.master.creds"
        creds_file.write_text(
            json.dumps({"username": "storeadmin", "password": "FromMasterStore!9"}),
            encoding="utf-8",
        )
        creds_file.chmod(0o600)
        res = self._run(self.installer)
        self.assertEqual(res.returncode, 0, msg=f"STDERR:\n{res.stderr}\nLOG:\n{self._read_install_log()}")
        doc = yaml.safe_load((self.root / "etc/glance/glance.yml").read_text(encoding="utf-8"))
        self.assertIn("storeadmin", doc["auth"]["users"])
        self.assertTrue(
            self._verify_bcrypt_password(doc["auth"]["users"]["storeadmin"]["password-hash"], "FromMasterStore!9")
        )

    def test_force_password_rotation_missing_user_and_secret_key_rotation(self):
        """Findings 14 & 15: AF_FORCE_PASSWORD_ROTATION, rotating non-existent user, AF_GLANCE_ROTATE_SECRET_KEY."""
        res1 = self._run(
            self.installer,
            {"MASTER_USER": "afadmin", "MASTER_PASS": "StartPass!1"},
        )
        self.assertEqual(res1.returncode, 0, msg=res1.stderr)
        cfg_path = self.root / "etc/glance/glance.yml"
        doc1 = yaml.safe_load(cfg_path.read_text(encoding="utf-8"))
        sk1 = doc1["auth"]["secret-key"]
        h1 = doc1["auth"]["users"]["afadmin"]["password-hash"]

        # 1. AF_FORCE_PASSWORD_ROTATION=1 with MASTER_PASS rotates password and preserves secret-key
        res2 = self._run(
            self.installer,
            {
                "AF_PACKAGE_ACTION": "reinstall",
                "AF_FORCE_PASSWORD_ROTATION": "1",
                "MASTER_USER": "afadmin",
                "MASTER_PASS": "ForcedRotPass!2",
            },
        )
        self.assertEqual(res2.returncode, 0, msg=res2.stderr)
        doc2 = yaml.safe_load(cfg_path.read_text(encoding="utf-8"))
        h2 = doc2["auth"]["users"]["afadmin"]["password-hash"]
        self.assertEqual(doc2["auth"]["secret-key"], sk1)
        self.assertNotEqual(h2, h1)
        self.assertTrue(self._verify_bcrypt_password(h2, "ForcedRotPass!2"))

        # 2. Rotating a user NOT in auth.users warns and keeps config untouched
        cfg_before_missing = cfg_path.read_text(encoding="utf-8")
        res3 = self._run(
            self.installer,
            {
                "AF_PACKAGE_ACTION": "reinstall",
                "AF_FORCE_PASSWORD_ROTATION": "1",
                "MASTER_USER": "otheruser",
                "MASTER_PASS": "OtherPass!3",
            },
        )
        self.assertEqual(res3.returncode, 0, msg=res3.stderr)
        self.assertIn("not present in auth.users", res3.stdout + res3.stderr + self._read_install_log())
        self.assertEqual(cfg_path.read_text(encoding="utf-8"), cfg_before_missing)

        # 3. AF_GLANCE_ROTATE_SECRET_KEY=1 blocked by AF_KEEP_EXISTING_SECRETS=1
        res4 = self._run(
            self.installer,
            {
                "AF_PACKAGE_ACTION": "reinstall",
                "AF_KEEP_EXISTING_SECRETS": "1",
                "AF_GLANCE_ROTATE_SECRET_KEY": "1",
            },
        )
        self.assertEqual(res4.returncode, 0, msg=res4.stderr)
        self.assertEqual(yaml.safe_load(cfg_path.read_text(encoding="utf-8"))["auth"]["secret-key"], sk1)

        # 4. AF_GLANCE_ROTATE_SECRET_KEY=1 rotates secret-key when AF_KEEP_EXISTING_SECRETS is not truthy
        res5 = self._run(
            self.installer,
            {
                "AF_PACKAGE_ACTION": "reinstall",
                "AF_GLANCE_ROTATE_SECRET_KEY": "1",
            },
        )
        self.assertEqual(res5.returncode, 0, msg=res5.stderr)
        doc5 = yaml.safe_load(cfg_path.read_text(encoding="utf-8"))
        sk5 = doc5["auth"]["secret-key"]
        self.assertNotEqual(sk5, sk1)
        self.assertEqual(len(base64.b64decode(sk5, validate=True)), 64)
        self.assertEqual(doc5["auth"]["users"]["afadmin"]["password-hash"], h2)

    def test_wildcard_host_rewrite_and_runner_contract_update(self):
        """Finding 14: wildcard host rewritten to 127.0.0.1; runner-contract update preserves config/secrets."""
        res1 = self._run(
            self.installer,
            {"MASTER_USER": "afadmin", "MASTER_PASS": "InitPass!1", "TEST_LATEST_VERSION": "0.8.8"},
        )
        self.assertEqual(res1.returncode, 0, msg=res1.stderr)
        cfg_path = self.root / "etc/glance/glance.yml"

        # Runner-contract update: AF_APP_PORT=8464 + MASTER_PASS set, AF_PASS stripped, AF_KEEP_EXISTING_SECRETS=1
        cfg_before = cfg_path.read_text(encoding="utf-8")
        res_runner = self._run(
            self.installer,
            {
                "AF_PACKAGE_ACTION": "update",
                "AF_APP_PORT": "8464",
                "AF_KEEP_EXISTING_SECRETS": "1",
                "MASTER_USER": "afadmin",
                "MASTER_PASS": "NewMasterShouldNotRotate!2",
                "AF_PASS": None,
                "TEST_LATEST_VERSION": "0.8.9",
            },
        )
        self.assertEqual(res_runner.returncode, 0, msg=res_runner.stderr)
        self.assertEqual(cfg_path.read_text(encoding="utf-8"), cfg_before)

        # Wildcard host rewrite (0.0.0.0 -> "127.0.0.1" with warning)
        cfg_path.write_text(re.sub(r'host:\s*"?127\.0\.0\.1"?', "host: 0.0.0.0", cfg_before), encoding="utf-8")
        res_wc = self._run(
            self.installer,
            {"AF_PACKAGE_ACTION": "reinstall", "AF_KEEP_EXISTING_SECRETS": "1", "TEST_LATEST_VERSION": "0.8.9"},
        )
        self.assertEqual(res_wc.returncode, 0, msg=res_wc.stderr)
        self.assertIn("Rewriting wildcard Glance server.host", res_wc.stdout + res_wc.stderr + self._read_install_log())
        self.assertEqual(yaml.safe_load(cfg_path.read_text(encoding="utf-8"))["server"]["host"], "127.0.0.1")

    def test_rollback_after_patch_failure(self):
        """Finding 14: failure during post-stage config patching rolls back binary and restores valid config."""
        res1 = self._run(
            self.installer,
            {"MASTER_USER": "afadmin", "MASTER_PASS": "ValidPass!123", "TEST_LATEST_VERSION": "0.8.8"},
        )
        self.assertEqual(res1.returncode, 0, msg=res1.stderr)
        cfg_path = self.root / "etc/glance/glance.yml"
        cfg_before = cfg_path.read_text(encoding="utf-8")

        real_cp = shutil.which("cp")
        cp_hook = self.root / "mock-bin/cp"
        cp_hook.write_text(
            f'#!/bin/sh\n'
            f'"{real_cp}" "$@"\n'
            f'rc=$?\n'
            f'for a in "$@"; do\n'
            f'    case "$a" in\n'
            f'        */data-0) printf "server: [broken-after-backup\\n" > "{cfg_path}" ;;\n'
            f'    esac\n'
            f'done\n'
            f'exit $rc\n',
            encoding="utf-8",
        )
        cp_hook.chmod(0o755)
        try:
            res2 = self._run(
                self.installer,
                {
                    "AF_PACKAGE_ACTION": "update",
                    "AF_APP_PORT": "8911",
                    "AF_KEEP_EXISTING_SECRETS": "1",
                    "TEST_LATEST_VERSION": "0.8.9",
                },
            )
        finally:
            cp_hook.unlink(missing_ok=True)

        self.assertNotEqual(res2.returncode, 0)
        combined = res2.stdout + res2.stderr + self._read_install_log()
        self.assertIn("Failed to patch", combined)
        # Rolled back cleanly to v0.8.8 and restored the backed-up valid glance.yml
        self.assertEqual((self.root / "opt/glance/.af-version").read_text(encoding="utf-8").strip(), "0.8.8")
        self.assertIn('VERSION = "0.8.8"', (self.root / "opt/glance/glance").read_text(encoding="utf-8"))
        self.assertEqual(cfg_path.read_text(encoding="utf-8"), cfg_before)
        self.assertTrue((self.root / ".svc-af-glance.running").exists())

    def test_scratch_root_symlink_refused(self):
        """Finding 7: symlinked AF_JOB_SCRATCH_ROOT is refused before download."""
        real_dir = self.root / "var/tmp/real-scratch"
        real_dir.mkdir(parents=True, exist_ok=True)
        link_dir = self.root / "var/tmp/link-scratch"
        link_dir.symlink_to(real_dir)
        res = self._run(
            self.installer,
            {
                "MASTER_USER": "afadmin",
                "MASTER_PASS": "ValidPass!123",
                "AF_JOB_SCRATCH_ROOT": str(link_dir),
            },
        )
        self.assertNotEqual(res.returncode, 0)
        self.assertRegex(res.stdout + res.stderr + self._read_install_log(), r"(?i)symlink")
        self.assertEqual([c for c in self._read_commands() if c["cmd"] == "curl"], [])

    def test_fresh_install_fails_closed_without_creds(self):
        res = self._run(self.installer)
        self.assertNotEqual(res.returncode, 0)
        combined = res.stdout + res.stderr + self._read_install_log()
        self.assertIn("AF_GLANCE_ALLOW_NO_AUTH=1", combined)
        self.assertFalse((self.root / "install/.glance.lock").exists())
        self.assertFalse((self.root / "opt/glance/glance").exists())
        curl_urls = [c.get("url", "") for c in self._read_commands() if c["cmd"] == "curl"]
        self.assertEqual(curl_urls, [])

    def test_fresh_install_allow_no_auth_opt_in(self):
        res = self._run(self.installer, {"AF_GLANCE_ALLOW_NO_AUTH": "1"})
        self.assertEqual(res.returncode, 0, msg=f"STDERR:\n{res.stderr}\nLOG:\n{self._read_install_log()}")
        combined = res.stdout + res.stderr + self._read_install_log()
        self.assertIn("AF_GLANCE_ALLOW_NO_AUTH=1", combined)
        doc = yaml.safe_load((self.root / "etc/glance/glance.yml").read_text(encoding="utf-8"))
        self.assertNotIn("auth", doc)
        self.assertTrue((self.root / "install/.glance.lock").is_file())

    def test_fresh_install_custom_port_and_ipv6_bind(self):
        """Re-audit #3 Finding 1: ::1 refused without opt-in; works with AF_GLANCE_ALLOW_DIRECT_BIND=1; ::ffff:127.0.0.1 and :: work directly and probe 127.0.0.1."""
        # 1. ::1 refused before download without AF_GLANCE_ALLOW_DIRECT_BIND=1
        res_refused = self._run(
            self.installer,
            {
                "MASTER_USER": "afadmin",
                "AF_PASS": "RunnerPass99!",
                "AF_APP_PORT": "9123",
                "AF_BIND_ADDRESS": "::1",
            },
        )
        self.assertNotEqual(res_refused.returncode, 0)
        self.assertIn("AF_GLANCE_ALLOW_DIRECT_BIND=1", res_refused.stdout + res_refused.stderr + self._read_install_log())
        self.assertEqual([c for c in self._read_commands() if c["cmd"] == "curl"], [])

        # 2. ::1 succeeds with explicit AF_GLANCE_ALLOW_DIRECT_BIND=1 and warns about gateway + 127.0.0.1
        res = self._run(
            self.installer,
            {
                "MASTER_USER": "afadmin",
                "AF_PASS": "RunnerPass99!",
                "AF_APP_PORT": "9123",
                "AF_BIND_ADDRESS": "::1",
                "AF_GLANCE_ALLOW_DIRECT_BIND": "1",
            },
        )
        self.assertEqual(res.returncode, 0, msg=f"STDERR:\n{res.stderr}\nLOG:\n{self._read_install_log()}")
        combined = res.stdout + res.stderr + self._read_install_log()
        self.assertIn("AF_GLANCE_ALLOW_DIRECT_BIND=1", combined)
        self.assertIn("127.0.0.1:9123 must stay free", combined)
        doc = yaml.safe_load((self.root / "etc/glance/glance.yml").read_text(encoding="utf-8"))
        self.assertEqual(doc["server"]["host"], "[::1]")
        self.assertEqual(doc["server"]["port"], 9123)
        self.assertTrue(doc["server"]["proxied"])
        readiness_log = (self.root / "readiness.log").read_text(encoding="utf-8")
        self.assertIn("http://[::1]:9123/api/healthz", readiness_log)

        # 3. Gateway-reachable ::ffff:127.0.0.1 and :: succeed WITHOUT AF_GLANCE_ALLOW_DIRECT_BIND and probe 127.0.0.1
        for bind_in, expected_host, expected_proxied in (
            ("::ffff:127.0.0.1", "[::ffff:127.0.0.1]", True),
            ("::", "[::]", False),
        ):
            with self.subTest(bind=bind_in):
                (self.root / "etc/glance/glance.yml").unlink(missing_ok=True)
                (self.root / "readiness.log").unlink(missing_ok=True)
                res_gw = self._run(
                    self.installer,
                    {
                        "MASTER_USER": "afadmin",
                        "AF_PASS": "RunnerPass99!",
                        "AF_APP_PORT": "9124",
                        "AF_BIND_ADDRESS": bind_in,
                    },
                )
                self.assertEqual(res_gw.returncode, 0, msg=f"bind={bind_in}\nSTDERR:\n{res_gw.stderr}\nLOG:\n{self._read_install_log()}")
                doc_gw = yaml.safe_load((self.root / "etc/glance/glance.yml").read_text(encoding="utf-8"))
                self.assertEqual(doc_gw["server"]["host"], expected_host)
                self.assertIs(doc_gw["server"]["proxied"], expected_proxied)
                rlog_gw = (self.root / "readiness.log").read_text(encoding="utf-8")
                self.assertIn("http://127.0.0.1:9124/api/healthz", rlog_gw)
                self.assertNotIn("[::1]", rlog_gw)

    def test_update_preserves_operator_config_secrets_and_port(self):
        res1 = self._run(
            self.installer,
            {
                "MASTER_USER": "afadmin",
                "MASTER_PASS": "InitialPass123!",
                "AF_APP_PORT": "8500",
                "TEST_LATEST_VERSION": "0.8.8",
            },
        )
        self.assertEqual(res1.returncode, 0, msg=res1.stderr)
        self.assertEqual((self.root / "opt/glance/.af-version").read_text(encoding="utf-8").strip(), "0.8.8")

        cfg_path = self.root / "etc/glance/glance.yml"
        original_cfg = cfg_path.read_text(encoding="utf-8") + "\n# Operator custom comment\n"
        cfg_path.write_text(original_cfg, encoding="utf-8")
        orig_doc = yaml.safe_load(original_cfg)

        asset_file = self.root / "var/lib/glance/assets/custom.css"
        asset_file.write_text("body { color: #fff; }\n", encoding="utf-8")

        res2 = self._run(
            self.installer,
            {
                "AF_PACKAGE_ACTION": "update",
                "AF_KEEP_EXISTING_SECRETS": "1",
                "MASTER_USER": "afadmin",
                "AF_PASS": "ShouldBeIgnored123!",
                "TEST_LATEST_VERSION": "0.8.9",
            },
        )
        self.assertEqual(res2.returncode, 0, msg=f"STDERR:\n{res2.stderr}\nLOG:\n{self._read_install_log()}")
        self.assertEqual((self.root / "opt/glance/.af-version").read_text(encoding="utf-8").strip(), "0.8.9")
        self.assertEqual(cfg_path.read_text(encoding="utf-8"), original_cfg)
        updated_doc = yaml.safe_load(cfg_path.read_text(encoding="utf-8"))
        self.assertEqual(updated_doc["auth"]["secret-key"], orig_doc["auth"]["secret-key"])
        self.assertEqual(updated_doc["auth"]["users"]["afadmin"]["password-hash"], orig_doc["auth"]["users"]["afadmin"]["password-hash"])
        self.assertEqual(asset_file.read_text(encoding="utf-8"), "body { color: #fff; }\n")

    def test_update_applies_explicit_port_change_and_preserves_rest(self):
        res1 = self._run(
            self.installer,
            {
                "MASTER_USER": "afadmin",
                "MASTER_PASS": "InitialPass123!",
                "TEST_LATEST_VERSION": "0.8.8",
            },
        )
        self.assertEqual(res1.returncode, 0, msg=res1.stderr)
        cfg_path = self.root / "etc/glance/glance.yml"
        orig_text = cfg_path.read_text(encoding="utf-8") + "\n# keep-me-comment\n"
        cfg_path.write_text(orig_text, encoding="utf-8")
        orig_doc = yaml.safe_load(orig_text)

        res2 = self._run(
            self.installer,
            {
                "AF_PACKAGE_ACTION": "update",
                "AF_APP_PORT": "8888",
                "AF_KEEP_EXISTING_SECRETS": "1",
                "TEST_LATEST_VERSION": "0.8.9",
            },
        )
        self.assertEqual(res2.returncode, 0, msg=res2.stderr)
        new_text = cfg_path.read_text(encoding="utf-8")
        new_doc = yaml.safe_load(new_text)
        self.assertEqual(new_doc["server"]["port"], 8888)
        self.assertEqual(new_doc["server"]["host"], "127.0.0.1")
        self.assertEqual(new_doc["auth"]["secret-key"], orig_doc["auth"]["secret-key"])
        self.assertEqual(new_doc["auth"]["users"]["afadmin"]["password-hash"], orig_doc["auth"]["users"]["afadmin"]["password-hash"])
        self.assertIn("# keep-me-comment", new_text)
        readiness_lines = (self.root / "readiness.log").read_text(encoding="utf-8").splitlines()
        self.assertEqual(readiness_lines[-1], "http://127.0.0.1:8888/api/healthz")

    def test_update_password_rotation_rules(self):
        res1 = self._run(
            self.installer,
            {"MASTER_USER": "afadmin", "MASTER_PASS": "OldPassword!1", "TEST_LATEST_VERSION": "0.8.8"},
        )
        self.assertEqual(res1.returncode, 0, msg=res1.stderr)
        cfg_path = self.root / "etc/glance/glance.yml"
        orig_doc = yaml.safe_load(cfg_path.read_text(encoding="utf-8"))
        orig_sk = orig_doc["auth"]["secret-key"]
        orig_hash = orig_doc["auth"]["users"]["afadmin"]["password-hash"]

        res2 = self._run(
            self.installer,
            {
                "AF_PACKAGE_ACTION": "update",
                "MASTER_USER": "afadmin",
                "AF_PASS": "InheritedAfPass!2",
                "TEST_LATEST_VERSION": "0.8.9",
            },
        )
        self.assertEqual(res2.returncode, 0, msg=res2.stderr)
        doc2 = yaml.safe_load(cfg_path.read_text(encoding="utf-8"))
        self.assertEqual(doc2["auth"]["users"]["afadmin"]["password-hash"], orig_hash)

        res3 = self._run(
            self.installer,
            {
                "AF_PACKAGE_ACTION": "reinstall",
                "AF_KEEP_EXISTING_SECRETS": "1",
                "MASTER_USER": "afadmin",
                "AF_CONFIG_PASS": "BlockedRotation!3",
                "TEST_LATEST_VERSION": "0.8.9",
            },
        )
        self.assertEqual(res3.returncode, 0, msg=res3.stderr)
        doc3 = yaml.safe_load(cfg_path.read_text(encoding="utf-8"))
        self.assertEqual(doc3["auth"]["users"]["afadmin"]["password-hash"], orig_hash)

        res4 = self._run(
            self.installer,
            {
                "AF_PACKAGE_ACTION": "reinstall",
                "MASTER_USER": "afadmin",
                "AF_CONFIG_PASS": "RotatedPassword!4",
                "TEST_LATEST_VERSION": "0.8.9",
            },
        )
        self.assertEqual(res4.returncode, 0, msg=res4.stderr)
        doc4 = yaml.safe_load(cfg_path.read_text(encoding="utf-8"))
        new_hash = doc4["auth"]["users"]["afadmin"]["password-hash"]
        self.assertEqual(doc4["auth"]["secret-key"], orig_sk)
        self.assertNotEqual(new_hash, orig_hash)
        self.assertTrue(self._verify_bcrypt_password(new_hash, "RotatedPassword!4"))
        self.assertFalse(self._verify_bcrypt_password(new_hash, "OldPassword!1"))

    def test_reinstall_preserves_config_and_secrets(self):
        res1 = self._run(
            self.installer,
            {"MASTER_USER": "afadmin", "MASTER_PASS": "StablePass!123"},
        )
        self.assertEqual(res1.returncode, 0, msg=res1.stderr)
        cfg_before = (self.root / "etc/glance/glance.yml").read_text(encoding="utf-8")

        res2 = self._run(
            self.installer,
            {"AF_PACKAGE_ACTION": "reinstall", "AF_KEEP_EXISTING_SECRETS": "1"},
        )
        self.assertEqual(res2.returncode, 0, msg=res2.stderr)
        self.assertEqual((self.root / "etc/glance/glance.yml").read_text(encoding="utf-8"), cfg_before)
        self.assertTrue((self.root / "install/.glance.lock").is_file())

    def test_checksum_mismatch_fails_closed_no_lock(self):
        res = self._run(
            self.installer,
            {
                "MASTER_USER": "afadmin",
                "MASTER_PASS": "ValidPass!123",
                "TEST_CHECKSUM_MODE": "mismatch",
            },
        )
        self.assertNotEqual(res.returncode, 0)
        combined = res.stdout + res.stderr + self._read_install_log()
        self.assertRegex(combined, r"(?i)sha-?256.*mismatch|verified download failed")
        self.assertFalse((self.root / "install/.glance.lock").exists())
        self.assertFalse((self.root / "opt/glance/glance").exists())

    def test_missing_github_digest_fails_closed_no_lock(self):
        res = self._run(
            self.installer,
            {
                "MASTER_USER": "afadmin",
                "MASTER_PASS": "ValidPass!123",
                "TEST_CHECKSUM_MODE": "missing",
            },
        )
        self.assertNotEqual(res.returncode, 0)
        combined = res.stdout + res.stderr + self._read_install_log()
        self.assertIn("Missing required SHA-256", combined)
        self.assertFalse((self.root / "install/.glance.lock").exists())
        download_urls = [
            c.get("url", "") for c in self._read_commands()
            if c["cmd"] == "curl" and "/releases/download/" in c.get("url", "")
        ]
        self.assertEqual(download_urls, [])

    def test_config_validate_failure_rolls_back_update(self):
        res1 = self._run(
            self.installer,
            {"MASTER_USER": "afadmin", "MASTER_PASS": "ValidPass!123", "TEST_LATEST_VERSION": "0.8.8"},
        )
        self.assertEqual(res1.returncode, 0, msg=res1.stderr)
        cfg_before = (self.root / "etc/glance/glance.yml").read_text(encoding="utf-8")

        (self.root / ".fail-config-validate").write_text("1", encoding="utf-8")
        res2 = self._run(
            self.installer,
            {
                "AF_PACKAGE_ACTION": "update",
                "AF_APP_PORT": "8901",
                "AF_KEEP_EXISTING_SECRETS": "1",
                "TEST_LATEST_VERSION": "0.8.9",
            },
        )
        self.assertNotEqual(res2.returncode, 0)
        combined = res2.stdout + res2.stderr + self._read_install_log()
        self.assertIn("config:validate", combined)
        self.assertIn("simulated config:validate failure", combined)
        self.assertEqual((self.root / "opt/glance/.af-version").read_text(encoding="utf-8").strip(), "0.8.8")
        self.assertIn('VERSION = "0.8.8"', (self.root / "opt/glance/glance").read_text(encoding="utf-8"))
        self.assertEqual((self.root / "etc/glance/glance.yml").read_text(encoding="utf-8"), cfg_before)
        self.assertTrue((self.root / ".svc-af-glance.running").exists())

    def test_readiness_failure_rolls_back_fresh_install(self):
        res = self._run(
            self.installer,
            {
                "MASTER_USER": "afadmin",
                "MASTER_PASS": "ValidPass!123",
                "TEST_FAILURE": "readiness",
            },
        )
        self.assertNotEqual(res.returncode, 0)
        combined = res.stdout + res.stderr + self._read_install_log()
        self.assertRegex(combined, r"(?i)did not become ready|readiness|failed")
        self.assertFalse((self.root / "install/.glance.lock").exists())
        self.assertFalse((self.root / "opt/glance").exists())
        self.assertFalse((self.root / "etc/glance").exists())
        self.assertFalse((self.root / "var/lib/glance").exists())
        self.assertFalse((self.root / "etc/systemd/system/af-glance.service").exists())
        state = json.loads((self.root / ".mock-state.json").read_text(encoding="utf-8"))
        self.assertNotIn("glance", state.get("users", []))

    def test_readiness_failure_rolls_back_update(self):
        res1 = self._run(
            self.installer,
            {"MASTER_USER": "afadmin", "MASTER_PASS": "ValidPass!123", "TEST_LATEST_VERSION": "0.8.8"},
        )
        self.assertEqual(res1.returncode, 0, msg=res1.stderr)
        cfg_before = (self.root / "etc/glance/glance.yml").read_text(encoding="utf-8")

        res2 = self._run(
            self.installer,
            {
                "AF_PACKAGE_ACTION": "update",
                "AF_APP_PORT": "8902",
                "AF_KEEP_EXISTING_SECRETS": "1",
                "TEST_LATEST_VERSION": "0.8.9",
                "TEST_FAILURE": "readiness",
            },
        )
        self.assertNotEqual(res2.returncode, 0)
        combined = res2.stdout + res2.stderr + self._read_install_log()
        self.assertRegex(combined, r"(?i)did not become ready|readiness")
        self.assertEqual((self.root / "opt/glance/.af-version").read_text(encoding="utf-8").strip(), "0.8.8")
        self.assertIn('VERSION = "0.8.8"', (self.root / "opt/glance/glance").read_text(encoding="utf-8"))
        self.assertEqual((self.root / "etc/glance/glance.yml").read_text(encoding="utf-8"), cfg_before)
        self.assertTrue((self.root / ".svc-af-glance.running").exists())

    def test_unexpected_flow_yaml_refused_with_warning(self):
        cfg_dir = self.root / "etc/glance"
        cfg_dir.mkdir(parents=True, exist_ok=True)
        cfg_path = cfg_dir / "glance.yml"
        flow_cfg = "server: { host: 0.0.0.0, port: 8464 }\npages:\n  - name: Home\n    columns:\n      - size: full\n        widgets:\n          - type: clock\n"
        cfg_path.write_text(flow_cfg, encoding="utf-8")

        res = self._run(self.installer, {"AF_PACKAGE_ACTION": "update"})
        self.assertNotEqual(res.returncode, 0)
        combined = res.stdout + res.stderr + self._read_install_log()
        self.assertIn("flow-style", combined)
        self.assertEqual(cfg_path.read_text(encoding="utf-8"), flow_cfg)

    def test_retained_uninstall_and_install_over_retained_data(self):
        res1 = self._run(
            self.installer,
            {"MASTER_USER": "afadmin", "MASTER_PASS": "RetainedPass!1"},
        )
        self.assertEqual(res1.returncode, 0, msg=res1.stderr)
        cfg_path = self.root / "etc/glance/glance.yml"
        cfg_before = cfg_path.read_text(encoding="utf-8")
        asset_file = self.root / "var/lib/glance/assets/note.txt"
        asset_file.write_text("keep-me", encoding="utf-8")

        res_rm = self._run(self.remover)
        self.assertEqual(res_rm.returncode, 0, msg=res_rm.stderr)
        self.assertIn("application data and configuration retained.", res_rm.stdout)
        self.assertFalse((self.root / "install/.glance.lock").exists())
        self.assertTrue((self.root / "install/.glance.retained").is_file())
        self.assertFalse((self.root / "opt/glance").exists())
        self.assertFalse((self.root / "etc/systemd/system/af-glance.service").exists())
        self.assertTrue(cfg_path.is_file())
        self.assertEqual(cfg_path.read_text(encoding="utf-8"), cfg_before)
        self.assertTrue(asset_file.is_file())
        state = json.loads((self.root / ".mock-state.json").read_text(encoding="utf-8"))
        self.assertIn("glance", state.get("users", []))

        res_re = self._run(self.installer, {"AF_PACKAGE_ACTION": "install"})
        self.assertEqual(res_re.returncode, 0, msg=f"STDERR:\n{res_re.stderr}\nLOG:\n{self._read_install_log()}")
        self.assertTrue((self.root / "install/.glance.lock").is_file())
        self.assertEqual(cfg_path.read_text(encoding="utf-8"), cfg_before)
        self.assertEqual(asset_file.read_text(encoding="utf-8"), "keep-me")

    def test_purge_uninstall_deletes_data_config_backups_and_user_keeps_home(self):
        """Findings 8 & 15: DELETE_DATA=true purges app data/user, uses --keep-home, and reports purge."""
        res1 = self._run(
            self.installer,
            {"MASTER_USER": "afadmin", "MASTER_PASS": "PurgePass!1", "TEST_LATEST_VERSION": "0.8.8"},
        )
        self.assertEqual(res1.returncode, 0, msg=res1.stderr)
        res2 = self._run(
            self.installer,
            {"AF_PACKAGE_ACTION": "update", "AF_KEEP_EXISTING_SECRETS": "1", "TEST_LATEST_VERSION": "0.8.9"},
        )
        self.assertEqual(res2.returncode, 0, msg=res2.stderr)

        archive_backups = list((self.root / "opt").glob("glance.af-backup.*"))
        self.assertGreaterEqual(len(archive_backups), 1)
        legacy_backup = self.root / "var/backups/aetherflow-glance.test"
        legacy_backup.mkdir(parents=True, exist_ok=True)
        (legacy_backup / "marker").write_text("x", encoding="utf-8")

        # Unrelated /home/glance directory must NOT be deleted (--keep-home)
        unrelated_home = self.root / "home/glance"
        unrelated_home.mkdir(parents=True, exist_ok=True)
        unrelated_file = unrelated_home / "unrelated.txt"
        unrelated_file.write_text("do-not-delete", encoding="utf-8")

        res_purge = self._run(self.remover, {"DELETE_DATA": "true"})
        self.assertEqual(res_purge.returncode, 0, msg=res_purge.stderr)
        self.assertIn("purged.", res_purge.stdout)
        self.assertNotIn("unless DELETE_DATA=true", res_purge.stdout)
        self.assertFalse((self.root / "install/.glance.lock").exists())
        self.assertFalse((self.root / "install/.glance.retained").exists())
        self.assertFalse((self.root / "opt/glance").exists())
        self.assertFalse((self.root / "etc/glance").exists())
        self.assertFalse((self.root / "var/lib/glance").exists())
        self.assertFalse((self.root / "etc/systemd/system/af-glance.service").exists())
        self.assertEqual(list((self.root / "opt").glob("glance.af-backup.*")), [])
        self.assertFalse(legacy_backup.exists())
        self.assertTrue(unrelated_file.is_file())
        self.assertEqual(unrelated_file.read_text(encoding="utf-8"), "do-not-delete")

        state = json.loads((self.root / ".mock-state.json").read_text(encoding="utf-8"))
        self.assertNotIn("glance", state.get("users", []))
        self.assertNotIn("glance", state.get("groups", []))

    def test_downgrade_refused_without_allow_downgrade(self):
        res1 = self._run(
            self.installer,
            {"MASTER_USER": "afadmin", "MASTER_PASS": "ValidPass!123", "TEST_LATEST_VERSION": "0.8.9"},
        )
        self.assertEqual(res1.returncode, 0, msg=res1.stderr)

        res2 = self._run(
            self.installer,
            {
                "AF_PACKAGE_ACTION": "update",
                "AF_TARGET_VERSION": "0.8.8",
                "AF_KEEP_EXISTING_SECRETS": "1",
            },
        )
        self.assertNotEqual(res2.returncode, 0)
        combined = res2.stdout + res2.stderr + self._read_install_log()
        self.assertIn("downgrade", combined.lower())
        self.assertEqual((self.root / "opt/glance/.af-version").read_text(encoding="utf-8").strip(), "0.8.9")

    def test_env_var_in_comment_and_included_file_skips_validate(self):
        """Findings 2 & 10 (re-audit #2): ${...} in comments and inside !include:/$include: files skips config:validate; escaped \\${...} still validates."""
        cfg_dir = self.root / "etc/glance"
        cfg_dir.mkdir(parents=True, exist_ok=True)
        cfg_path = cfg_dir / "glance.yml"

        # Case A: ${...} inside a comment in glance.yml
        cfg_path.write_text(
            "server:\n"
            '  host: "127.0.0.1"\n'
            "  port: 8464\n"
            "# example: ${COMMENT_ONLY_VAR}\n"
            "pages:\n"
            "  - name: Home\n"
            "    columns:\n"
            "      - size: full\n"
            "        widgets:\n"
            "          - type: clock\n",
            encoding="utf-8",
        )
        res_comment = self._run(self.installer, {"AF_PACKAGE_ACTION": "update"})
        self.assertEqual(res_comment.returncode, 0, msg=f"STDERR:\n{res_comment.stderr}\nLOG:\n{self._read_install_log()}")
        self.assertIn("Skipping Glance config:validate", res_comment.stdout + res_comment.stderr + self._read_install_log())
        self.assertEqual(self._read_glance_bin_calls(), [])

        # Case B: ${...} inside an included file (`pages:\n  - !include: home.yml`)
        (cfg_dir / "home.yml").write_text(
            "- name: Home\n"
            "  columns:\n"
            "    - size: full\n"
            "      widgets:\n"
            "        - type: custom-api\n"
            "          headers:\n"
            "            Authorization: Bearer ${INCLUDED_API_TOKEN}\n",
            encoding="utf-8",
        )
        cfg_path.write_text(
            "server:\n"
            '  host: "127.0.0.1"\n'
            "  port: 8464\n"
            "pages:\n"
            "  - !include: home.yml\n",
            encoding="utf-8",
        )
        (self.root / "glance-bin.jsonl").unlink(missing_ok=True)
        res_inc_env = self._run(self.installer, {"AF_PACKAGE_ACTION": "reinstall"})
        self.assertEqual(res_inc_env.returncode, 0, msg=f"STDERR:\n{res_inc_env.stderr}\nLOG:\n{self._read_install_log()}")
        self.assertIn("Skipping Glance config:validate", res_inc_env.stdout + res_inc_env.stderr + self._read_install_log())
        bin_calls_b = self._read_glance_bin_calls()
        self.assertTrue(any("config:print" in c["argv"] for c in bin_calls_b))
        self.assertFalse(any("config:validate" in c["argv"] for c in bin_calls_b))

        # Case C: ${...} inside a comment of an included file also skips config:validate
        (cfg_dir / "home.yml").write_text(
            "- name: Home\n"
            "  # ${COMMENT_IN_INCLUDE}\n"
            "  columns:\n"
            "    - size: full\n"
            "      widgets:\n"
            "        - type: clock\n",
            encoding="utf-8",
        )
        (self.root / "glance-bin.jsonl").unlink(missing_ok=True)
        res_inc_cmt = self._run(self.installer, {"AF_PACKAGE_ACTION": "reinstall"})
        self.assertEqual(res_inc_cmt.returncode, 0, msg=f"STDERR:\n{res_inc_cmt.stderr}\nLOG:\n{self._read_install_log()}")
        bin_calls_c = self._read_glance_bin_calls()
        self.assertTrue(any("config:print" in c["argv"] for c in bin_calls_c))
        self.assertFalse(any("config:validate" in c["argv"] for c in bin_calls_c))

        # Case D: included file WITHOUT ${...} runs BOTH config:print and config:validate
        (cfg_dir / "home.yml").write_text(
            "- name: Home\n"
            "  columns:\n"
            "    - size: full\n"
            "      widgets:\n"
            "        - type: clock\n",
            encoding="utf-8",
        )
        (self.root / "glance-bin.jsonl").unlink(missing_ok=True)
        res_inc_clean = self._run(self.installer, {"AF_PACKAGE_ACTION": "reinstall"})
        self.assertEqual(res_inc_clean.returncode, 0, msg=f"STDERR:\n{res_inc_clean.stderr}\nLOG:\n{self._read_install_log()}")
        bin_calls_d = self._read_glance_bin_calls()
        self.assertTrue(any("config:print" in c["argv"] for c in bin_calls_d))
        self.assertTrue(any("config:validate" in c["argv"] for c in bin_calls_d))

        # Case E: escaped \${LITERAL} does NOT skip config:validate
        cfg_path.write_text(
            "server:\n"
            '  host: "127.0.0.1"\n'
            "  port: 8464\n"
            "# literal \\${NOT_AN_ENV_VAR}\n"
            "pages:\n"
            "  - name: Home\n"
            "    columns:\n"
            "      - size: full\n"
            "        widgets:\n"
            "          - type: clock\n",
            encoding="utf-8",
        )
        (self.root / "glance-bin.jsonl").unlink(missing_ok=True)
        res_escaped = self._run(self.installer, {"AF_PACKAGE_ACTION": "reinstall"})
        self.assertEqual(res_escaped.returncode, 0, msg=f"STDERR:\n{res_escaped.stderr}\nLOG:\n{self._read_install_log()}")
        self.assertTrue(any("config:validate" in c["argv"] for c in self._read_glance_bin_calls()))

    def test_proxied_policy_effective_bind_and_loopback_restore(self):
        """Finding 4 (re-audit #2) & Finding 1 (re-audit #3): retained non-loopback requires AF_GLANCE_ALLOW_DIRECT_BIND=1, enforces proxied: false; explicit loopback restores proxied:true; plain update preserves operator loopback proxied:false."""
        cfg_dir = self.root / "etc/glance"
        cfg_dir.mkdir(parents=True, exist_ok=True)
        cfg_path = cfg_dir / "glance.yml"

        # Case A0: retained non-loopback host: 192.0.2.10 updated WITHOUT AF_BIND_ADDRESS or opt-in -> refused before download
        cfg_path.write_text(
            "server:\n"
            '  host: "192.0.2.10"\n'
            "  port: 8490\n"
            "  proxied: true\n"
            "pages:\n"
            "  - name: Home\n"
            "    columns:\n"
            "      - size: full\n"
            "        widgets:\n"
            "          - type: clock\n",
            encoding="utf-8",
        )
        res_a0 = self._run(self.installer, {"AF_PACKAGE_ACTION": "update"})
        self.assertNotEqual(res_a0.returncode, 0)
        self.assertIn("AF_GLANCE_ALLOW_DIRECT_BIND=1", res_a0.stdout + res_a0.stderr + self._read_install_log())
        self.assertEqual([c for c in self._read_commands() if c["cmd"] == "curl"], [])

        # Case A: retained non-loopback host: 192.0.2.10 with proxied: true updated WITH AF_GLANCE_ALLOW_DIRECT_BIND=1 -> patched to proxied: false
        res_a = self._run(self.installer, {"AF_PACKAGE_ACTION": "update", "AF_GLANCE_ALLOW_DIRECT_BIND": "1"})
        self.assertEqual(res_a.returncode, 0, msg=f"STDERR:\n{res_a.stderr}\nLOG:\n{self._read_install_log()}")
        doc_a = yaml.safe_load(cfg_path.read_text(encoding="utf-8"))
        self.assertEqual(doc_a["server"]["host"], "192.0.2.10")
        self.assertIs(doc_a["server"]["proxied"], False)
        self.assertIn("setting server.proxied: false", res_a.stdout + res_a.stderr + self._read_install_log())

        # Case B: switching back to loopback with explicit AF_BIND_ADDRESS=127.0.0.1 -> patches proxied back to true
        res_b = self._run(
            self.installer,
            {"AF_PACKAGE_ACTION": "reinstall", "AF_BIND_ADDRESS": "127.0.0.1"},
        )
        self.assertEqual(res_b.returncode, 0, msg=f"STDERR:\n{res_b.stderr}\nLOG:\n{self._read_install_log()}")
        doc_b = yaml.safe_load(cfg_path.read_text(encoding="utf-8"))
        self.assertEqual(doc_b["server"]["host"], "127.0.0.1")
        self.assertIs(doc_b["server"]["proxied"], True)
        self.assertIn("setting server.proxied: true", res_b.stdout + res_b.stderr + self._read_install_log())

        # Case C: operator manually sets proxied: false on loopback; plain update (no AF_BIND_ADDRESS) warns & preserves it
        cfg_path.write_text(
            cfg_path.read_text(encoding="utf-8").replace("proxied: true", "proxied: false"),
            encoding="utf-8",
        )
        res_c = self._run(self.installer, {"AF_PACKAGE_ACTION": "reinstall"})
        self.assertEqual(res_c.returncode, 0, msg=f"STDERR:\n{res_c.stderr}\nLOG:\n{self._read_install_log()}")
        doc_c = yaml.safe_load(cfg_path.read_text(encoding="utf-8"))
        self.assertIs(doc_c["server"]["proxied"], False)
        self.assertIn("global login lockouts", res_c.stdout + res_c.stderr + self._read_install_log())

    def test_nonloopback_listener_ownership_loopback_squatter_and_localhost_mapping(self):
        """Finding 5 + LEAD UPDATE: shared af_listener_owned_by_unit 3rd arg, loopback squatter refusal on direct bind, dot-127 decode, localhost->127.0.0.1."""
        # 1. Non-loopback direct bind succeeds even when unrelated process listens on 10.0.0.127:8490 (proper /proc decode)
        res_ok = self._run(
            self.installer,
            {
                "MASTER_USER": "afadmin",
                "MASTER_PASS": "ValidPass!123",
                "AF_BIND_ADDRESS": "192.0.2.10",
                "AF_APP_PORT": "8490",
                "AF_GLANCE_ALLOW_DIRECT_BIND": "1",
                "TEST_LISTENER_MODE": "nonloopback-plus-unrelated-dot127",
            },
        )
        self.assertEqual(res_ok.returncode, 0, msg=f"STDERR:\n{res_ok.stderr}\nLOG:\n{self._read_install_log()}")
        self.assertIn("http://192.0.2.10:8490/api/healthz", (self.root / "readiness.log").read_text(encoding="utf-8"))

        # 2. Post-start foreign loopback listener on 127.0.0.1:8490 while unit owns 192.0.2.10:8490 -> REFUSED & rolled back
        res_post_lb = self._run(
            self.installer,
            {
                "AF_PACKAGE_ACTION": "update",
                "AF_BIND_ADDRESS": "192.0.2.10",
                "AF_APP_PORT": "8490",
                "AF_GLANCE_ALLOW_DIRECT_BIND": "1",
                "AF_KEEP_EXISTING_SECRETS": "1",
                "TEST_LATEST_VERSION": "0.8.9",
                "TEST_LISTENER_MODE": "nonloopback-plus-foreign-loopback",
            },
        )
        self.assertNotEqual(res_post_lb.returncode, 0)
        combined_post = res_post_lb.stdout + res_post_lb.stderr + self._read_install_log()
        self.assertRegex(combined_post, r"(?i)foreign loopback listener")
        self.assertEqual((self.root / "opt/glance/.af-version").read_text(encoding="utf-8").strip(), "0.8.8")

        # 3. Pre-start foreign loopback listener on 127.0.0.1:8495 while installing with AF_BIND_ADDRESS=192.0.2.10 -> REFUSED
        res_rm = self._run(self.remover, {"DELETE_DATA": "true"})
        self.assertEqual(res_rm.returncode, 0, msg=res_rm.stderr)
        self._set_foreign_listener(8495, host="127.0.0.1", pid=9999, inode=99995)
        res_pre_lb = self._run(
            self.installer,
            {
                "MASTER_USER": "afadmin",
                "MASTER_PASS": "ValidPass!123",
                "AF_BIND_ADDRESS": "192.0.2.10",
                "AF_APP_PORT": "8495",
                "AF_GLANCE_ALLOW_DIRECT_BIND": "1",
            },
        )
        self.assertNotEqual(res_pre_lb.returncode, 0)
        self.assertRegex(res_pre_lb.stdout + res_pre_lb.stderr + self._read_install_log(), r"(?i)foreign process.*already listening")
        self.assertFalse((self.root / "install/.glance.lock").exists())

        # 4. AF_BIND_ADDRESS=localhost normalizes to 127.0.0.1 and maps curl probe to 127.0.0.1 (never http://localhost:...)
        (self.root / ".proc-listeners.json").unlink(missing_ok=True)
        (self.root / "readiness.log").unlink(missing_ok=True)
        res_lh = self._run(
            self.installer,
            {
                "MASTER_USER": "afadmin",
                "MASTER_PASS": "ValidPass!123",
                "AF_BIND_ADDRESS": "localhost",
                "AF_APP_PORT": "8496",
            },
        )
        self.assertEqual(res_lh.returncode, 0, msg=f"STDERR:\n{res_lh.stderr}\nLOG:\n{self._read_install_log()}")
        doc_lh = yaml.safe_load((self.root / "etc/glance/glance.yml").read_text(encoding="utf-8"))
        self.assertEqual(doc_lh["server"]["host"], "127.0.0.1")
        rlog = (self.root / "readiness.log").read_text(encoding="utf-8")
        self.assertIn("http://127.0.0.1:8496/api/healthz", rlog)
        self.assertNotIn("http://localhost:", rlog)

    def test_null_server_mapping_treated_as_empty_block(self):
        """Finding 6 (re-audit #2): server: null and server: ~ are treated as empty blocks and populated cleanly."""
        cfg_dir = self.root / "etc/glance"
        cfg_dir.mkdir(parents=True, exist_ok=True)
        cfg_path = cfg_dir / "glance.yml"

        for hdr in ("server: null", "server: ~ # keep server comment"):
            with self.subTest(header=hdr):
                cfg_path.write_text(
                    f"{hdr}\n"
                    "pages:\n"
                    "  - name: Home\n"
                    "    columns:\n"
                    "      - size: full\n"
                    "        widgets:\n"
                    "          - type: clock\n",
                    encoding="utf-8",
                )
                res = self._run(self.installer, {"AF_PACKAGE_ACTION": "update"})
                self.assertEqual(res.returncode, 0, msg=f"header={hdr}\nSTDERR:\n{res.stderr}\nLOG:\n{self._read_install_log()}")
                text = cfg_path.read_text(encoding="utf-8")
                doc = yaml.safe_load(text)
                self.assertEqual(doc["server"]["host"], "127.0.0.1")
                self.assertEqual(doc["server"]["port"], 8464)
                if "# keep server comment" in hdr:
                    self.assertIn("# keep server comment", text)

    def test_host_scalar_always_quoted_including_null_keyword(self):
        """Finding 7 (re-audit #2): server.host is always quoted so keywords like null never parse as YAML null."""
        res = self._run(
            self.installer,
            {"MASTER_USER": "afadmin", "MASTER_PASS": "ValidPass!123"},
        )
        self.assertEqual(res.returncode, 0, msg=res.stderr)
        cfg_text = (self.root / "etc/glance/glance.yml").read_text(encoding="utf-8")
        self.assertIn('  host: "127.0.0.1"\n', cfg_text)

        # Also exercise write_glance_initial_config and patch_glance_config_safe directly with host="null"
        test_cfg = self.root / "etc/glance/null-host-test.yml"
        cmd = (
            f'source "{self.packages_dir / "common.sh"}"\n'
            f'eval "$(awk \'/^write_glance_initial_config\\(\\) \\{{/,/^\\}}/\' "{self.installer}")"\n'
            f'eval "$(awk \'/^patch_glance_config_safe\\(\\) \\{{/,/^\\}}/\' "{self.installer}")"\n'
            f'write_glance_initial_config "{test_cfg}" root glance 0640 "null" 8464 false "{self.root / "var/lib/glance/assets"}" "" "" ""\n'
        )
        r_init = subprocess.run(["bash", "-c", cmd], env=self._build_env(), capture_output=True, text=True, timeout=30)
        self.assertEqual(r_init.returncode, 0, msg=r_init.stderr)
        raw_init = test_cfg.read_text(encoding="utf-8")
        self.assertIn('  host: "null"\n', raw_init)
        self.assertEqual(yaml.safe_load(raw_init)["server"]["host"], "null")

        cmd_patch = (
            f'source "{self.packages_dir / "common.sh"}"\n'
            f'eval "$(awk \'/^patch_glance_config_safe\\(\\) \\{{/,/^\\}}/\' "{self.installer}")"\n'
            f'patch_glance_config_safe "{test_cfg}" "yes" "" "" "" "" ""\n'
        )
        r_patch = subprocess.run(["bash", "-c", cmd_patch], env=self._build_env(), capture_output=True, text=True, timeout=30)
        self.assertEqual(r_patch.returncode, 0, msg=r_patch.stderr)
        raw_patch = test_cfg.read_text(encoding="utf-8")
        self.assertIn('  host: "yes"\n', raw_patch)
        self.assertEqual(yaml.safe_load(raw_patch)["server"]["host"], "yes")

    def test_leading_zero_port_normalized_base10(self):
        """Finding 8 (re-audit #2): AF_APP_PORT=08464 / 08500 is normalized to base-10 integer for yaml.v3."""
        res1 = self._run(
            self.installer,
            {"MASTER_USER": "afadmin", "MASTER_PASS": "ValidPass!123", "AF_APP_PORT": "08464"},
        )
        self.assertEqual(res1.returncode, 0, msg=f"STDERR:\n{res1.stderr}\nLOG:\n{self._read_install_log()}")
        cfg_path = self.root / "etc/glance/glance.yml"
        self.assertIn("  port: 8464\n", cfg_path.read_text(encoding="utf-8"))
        self.assertNotIn("08464", cfg_path.read_text(encoding="utf-8"))

        res2 = self._run(
            self.installer,
            {"AF_PACKAGE_ACTION": "update", "AF_APP_PORT": "08500", "AF_KEEP_EXISTING_SECRETS": "1"},
        )
        self.assertEqual(res2.returncode, 0, msg=f"STDERR:\n{res2.stderr}\nLOG:\n{self._read_install_log()}")
        self.assertIn("  port: 8500\n", cfg_path.read_text(encoding="utf-8"))
        self.assertNotIn("08500", cfg_path.read_text(encoding="utf-8"))

    def test_remover_unsets_secrets_stops_stray_procs_and_guards_teardown(self):
        """Finding 9 (re-audit #2): remover unsets secrets, stops stray glance procs, and guards userdel/daemon-reload so remove_lock runs."""
        res1 = self._run(
            self.installer,
            {"MASTER_USER": "afadmin", "MASTER_PASS": "RemoveSec!1"},
        )
        self.assertEqual(res1.returncode, 0, msg=res1.stderr)

        # 1. Spawn a real disposable stray binary at $TEST_ROOT/opt/glance/glance (copy of /bin/sleep)
        real_sleep = shutil.which("sleep")
        stray_bin = self.root / "opt/glance/glance"
        shutil.copy2(real_sleep, stray_bin)
        stray_bin.chmod(0o755)
        stray_proc = subprocess.Popen([str(stray_bin), "60"])
        try:
            # Verify remover terminates the stray process AND does not leak secret env vars to child commands
            (self.root / "commands.jsonl").unlink(missing_ok=True)
            res_rm1 = self._run(
                self.remover,
                {
                    "MASTER_PASS": "ShouldBeUnset1",
                    "MASTER_HA1": "ShouldBeUnset2",
                    "AF_PASS": "ShouldBeUnset3",
                    "AF_CONFIG_PASS": "ShouldBeUnset4",
                    "AF_PROC_ROOT": "/proc",
                    "TEST_GLANCE_UID": str(os.getuid()),
                    "TEST_GLANCE_GID": str(os.getgid()),
                },
            )
            self.assertEqual(res_rm1.returncode, 0, msg=f"STDERR:\n{res_rm1.stderr}")
            try:
                stray_proc.wait(timeout=10)
            except subprocess.TimeoutExpired:
                stray_proc.kill()
                self.fail("Stray glance process was not terminated by removepackage-glance")
            self.assertIsNotNone(stray_proc.returncode)
            self.assertFalse((self.root / "install/.glance.lock").exists())
            cmds = self._read_commands()
            self.assertTrue(len(cmds) > 0)
            for c in cmds:
                self.assertEqual(c.get("leaked_secret_env", []), [], msg=f"Secret env leaked to {c}")
        finally:
            if stray_proc.poll() is None:
                stray_proc.kill()
                stray_proc.wait(timeout=5)

        # 2. Reinstall, then purge with BOTH userdel failure and daemon-reload failure -> warns and STILL removes lock!
        res2 = self._run(self.installer, {"AF_PACKAGE_ACTION": "install"})
        self.assertEqual(res2.returncode, 0, msg=res2.stderr)
        self.assertTrue((self.root / "install/.glance.lock").is_file())
        res_rm2 = self._run(
            self.remover,
            {"DELETE_DATA": "true", "TEST_FAILURE": "userdel"},
        )
        self.assertEqual(res_rm2.returncode, 0, msg=f"STDERR:\n{res_rm2.stderr}")
        self.assertFalse((self.root / "install/.glance.lock").exists())
        self.assertIn("Failed to purge system account", res_rm2.stdout + res_rm2.stderr)

        # 3. Reinstall, then purge with daemon-reload failing -> warns and STILL removes lock!
        res3 = self._run(self.installer, {"MASTER_USER": "afadmin", "MASTER_PASS": "RemoveSec!2"})
        self.assertEqual(res3.returncode, 0, msg=res3.stderr)
        self.assertTrue((self.root / "install/.glance.lock").is_file())
        res_rm3 = self._run(
            self.remover,
            {"DELETE_DATA": "true", "TEST_FAILURE": "daemon-reload"},
        )
        self.assertEqual(res_rm3.returncode, 0, msg=f"STDERR:\n{res_rm3.stderr}")
        self.assertFalse((self.root / "install/.glance.lock").exists())
        self.assertIn("daemon-reload", res_rm3.stdout + res_rm3.stderr)

        # 4. Reinstall, then purge when glance UID is non-system (1500) -> skips userdel, warns, STILL removes lock!
        res4 = self._run(self.installer, {"MASTER_USER": "afadmin", "MASTER_PASS": "RemoveSec!3"})
        self.assertEqual(res4.returncode, 0, msg=res4.stderr)
        res_rm4 = self._run(
            self.remover,
            {"DELETE_DATA": "true", "TEST_GLANCE_UID": "1500", "TEST_GLANCE_GID": "1500"},
        )
        self.assertEqual(res_rm4.returncode, 0, msg=f"STDERR:\n{res_rm4.stderr}")
        self.assertFalse((self.root / "install/.glance.lock").exists())
        self.assertIn("outside the system UID range", res_rm4.stdout + res_rm4.stderr)

    def test_simulated_root_dir_ownership_adoption_and_fchown(self):
        """Finding 10 (re-audit #2): exercise root-only ownership validation, adoption checks, and fchown without real root."""
        uid_map = json.dumps({"root": 0, "glance": 999})
        gid_map = json.dumps({"root": 0, "glance": 999})
        fchown_log = self.root / "fchown.log"
        data_dir = self.root / "var/lib/glance"
        assets_dir = data_dir / "assets"
        cfg_dir = self.root / "etc/glance"
        cfg_file = cfg_dir / "glance.yml"

        # 1. Pre-existing foreign-owned empty /var/lib/glance (uid 1234) -> refused BEFORE download
        data_dir.mkdir(parents=True, exist_ok=True)
        res_foreign = self._run(
            self.installer,
            {
                "MASTER_USER": "afadmin",
                "MASTER_PASS": "ValidPass!123",
                "AF_GLANCE_TEST_SIMULATE_ROOT": "1",
                "AF_GLANCE_TEST_UID_MAP": uid_map,
                "AF_GLANCE_TEST_GID_MAP": gid_map,
                "AF_GLANCE_TEST_PATH_UIDS": json.dumps({str(data_dir): 1234}),
                "AF_GLANCE_TEST_FCHOWN_LOG": str(fchown_log),
            },
        )
        self.assertNotEqual(res_foreign.returncode, 0)
        self.assertRegex(res_foreign.stdout + res_foreign.stderr + self._read_install_log(), r"(?i)owned by uid 1234|must be owned by 'glance'")
        self.assertEqual([c for c in self._read_commands() if c["cmd"] == "curl"], [])

        # 2. Pre-existing non-empty root-owned /var/lib/glance (uid 0) -> refused BEFORE download
        (data_dir / "foreign-file.txt").write_text("do-not-adopt", encoding="utf-8")
        (self.root / "commands.jsonl").unlink(missing_ok=True)
        res_nonempty_root = self._run(
            self.installer,
            {
                "MASTER_USER": "afadmin",
                "MASTER_PASS": "ValidPass!123",
                "AF_GLANCE_TEST_SIMULATE_ROOT": "1",
                "AF_GLANCE_TEST_UID_MAP": uid_map,
                "AF_GLANCE_TEST_GID_MAP": gid_map,
                "AF_GLANCE_TEST_PATH_UIDS": json.dumps({str(data_dir): 0}),
                "AF_GLANCE_TEST_FCHOWN_LOG": str(fchown_log),
            },
        )
        self.assertNotEqual(res_nonempty_root.returncode, 0)
        self.assertRegex(res_nonempty_root.stdout + res_nonempty_root.stderr + self._read_install_log(), r"(?i)empty=False|non-empty root-owned")
        self.assertEqual([c for c in self._read_commands() if c["cmd"] == "curl"], [])

        # 3. Pre-existing EMPTY root-owned /var/lib/glance (uid 0) -> allowed, adopted, and fchown recorded for dirs & config
        (data_dir / "foreign-file.txt").unlink()
        fchown_log.unlink(missing_ok=True)
        res_empty_root = self._run(
            self.installer,
            {
                "MASTER_USER": "afadmin",
                "MASTER_PASS": "ValidPass!123",
                "AF_GLANCE_TEST_SIMULATE_ROOT": "1",
                "AF_GLANCE_TEST_UID_MAP": uid_map,
                "AF_GLANCE_TEST_GID_MAP": gid_map,
                "AF_GLANCE_TEST_PATH_UIDS": json.dumps({str(data_dir): 0}),
                "AF_GLANCE_TEST_FCHOWN_LOG": str(fchown_log),
            },
        )
        self.assertEqual(res_empty_root.returncode, 0, msg=f"STDERR:\n{res_empty_root.stderr}\nLOG:\n{self._read_install_log()}")
        fchown_lines = fchown_log.read_text(encoding="utf-8").splitlines()
        self.assertIn(f"dir|{cfg_dir}|0|999", fchown_lines)
        self.assertIn(f"dir|{data_dir}|999|999", fchown_lines)
        self.assertIn(f"dir|{assets_dir}|999|999", fchown_lines)
        self.assertIn(f"init|{cfg_file}|0|999", fchown_lines)
        self.assertIn(f"file|{cfg_file}|0|999", fchown_lines)

        # 4. Pre-existing non-empty glance-owned /var/lib/glance (uid 999) + root-owned /etc/glance -> update succeeds
        fchown_log.unlink(missing_ok=True)
        res_owned = self._run(
            self.installer,
            {
                "AF_PACKAGE_ACTION": "update",
                "AF_KEEP_EXISTING_SECRETS": "1",
                "TEST_LATEST_VERSION": "0.8.9",
                "AF_GLANCE_TEST_SIMULATE_ROOT": "1",
                "AF_GLANCE_TEST_UID_MAP": uid_map,
                "AF_GLANCE_TEST_GID_MAP": gid_map,
                "AF_GLANCE_TEST_PATH_UIDS": json.dumps({
                    str(cfg_dir): 0,
                    str(data_dir): 999,
                    str(assets_dir): 999,
                }),
                "AF_GLANCE_TEST_FCHOWN_LOG": str(fchown_log),
            },
        )
        self.assertEqual(res_owned.returncode, 0, msg=f"STDERR:\n{res_owned.stderr}\nLOG:\n{self._read_install_log()}")
        fchown_lines2 = fchown_log.read_text(encoding="utf-8").splitlines()
        self.assertIn(f"dir|{data_dir}|999|999", fchown_lines2)
        self.assertIn(f"file|{cfg_file}|0|999", fchown_lines2)

    def test_gateway_unreachable_and_hostname_binds_refused_and_direct_squatter_scan(self):
        """Re-audit #3 Findings 1 & 4: refuse gateway-unreachable & hostname binds before download; accept wildcards probing 127.0.0.1; keep 127.0.0.1 squatter scan on ::1 and 127.0.0.2 opt-in."""
        # 1. Gateway-unreachable IPs and hostnames refused BEFORE any download
        for bad_host in ("192.0.2.10", "::1", "[::1]", "127.0.0.2", "2001:db8::1", "myhost.local", "fe80::1%eth0"):
            with self.subTest(bad_host=bad_host):
                (self.root / "commands.jsonl").unlink(missing_ok=True)
                res = self._run(
                    self.installer,
                    {
                        "MASTER_USER": "afadmin",
                        "MASTER_PASS": "ValidPass!123",
                        "AF_BIND_ADDRESS": bad_host,
                    },
                )
                self.assertNotEqual(res.returncode, 0, msg=f"Expected refusal for {bad_host}")
                combined = res.stdout + res.stderr + self._read_install_log()
                self.assertRegex(combined, r"(?i)gateway-unreachable|hostnames are not supported|zone identifiers|AF_GLANCE_ALLOW_DIRECT_BIND")
                self.assertEqual([c for c in self._read_commands() if c["cmd"] == "curl"], [])

        # 2. Hostname STILL refused even with AF_GLANCE_ALLOW_DIRECT_BIND=1
        (self.root / "commands.jsonl").unlink(missing_ok=True)
        res_hn = self._run(
            self.installer,
            {
                "MASTER_USER": "afadmin",
                "MASTER_PASS": "ValidPass!123",
                "AF_BIND_ADDRESS": "myhost.local",
                "AF_GLANCE_ALLOW_DIRECT_BIND": "1",
            },
        )
        self.assertNotEqual(res_hn.returncode, 0)
        self.assertIn("hostnames are not supported", res_hn.stdout + res_hn.stderr + self._read_install_log())
        self.assertEqual([c for c in self._read_commands() if c["cmd"] == "curl"], [])

        # 3. Gateway-reachable 0.0.0.0 accepted without opt-in, sets proxied: false, probes 127.0.0.1
        (self.root / "readiness.log").unlink(missing_ok=True)
        res_wc = self._run(
            self.installer,
            {
                "MASTER_USER": "afadmin",
                "MASTER_PASS": "ValidPass!123",
                "AF_BIND_ADDRESS": "0.0.0.0",
                "AF_APP_PORT": "8510",
            },
        )
        self.assertEqual(res_wc.returncode, 0, msg=f"STDERR:\n{res_wc.stderr}\nLOG:\n{self._read_install_log()}")
        doc_wc = yaml.safe_load((self.root / "etc/glance/glance.yml").read_text(encoding="utf-8"))
        self.assertEqual(doc_wc["server"]["host"], "0.0.0.0")
        self.assertIs(doc_wc["server"]["proxied"], False)
        self.assertIn("http://127.0.0.1:8510/api/healthz", (self.root / "readiness.log").read_text(encoding="utf-8"))

        # 4. Direct-bind opt-in for ::1 and 127.0.0.2 still enforces pre-start and post-start 127.0.0.1 squatter scan
        for direct_lb in ("::1", "127.0.0.2"):
            with self.subTest(direct_loopback=direct_lb):
                res_rm = self._run(self.remover, {"DELETE_DATA": "true"})
                self.assertEqual(res_rm.returncode, 0, msg=res_rm.stderr)
                (self.root / ".proc-listeners.json").unlink(missing_ok=True)
                # Pre-start 127.0.0.1 squatter refused
                self._set_foreign_listener(8512, host="127.0.0.1", pid=9999, inode=99912)
                res_pre = self._run(
                    self.installer,
                    {
                        "MASTER_USER": "afadmin",
                        "MASTER_PASS": "ValidPass!123",
                        "AF_BIND_ADDRESS": direct_lb,
                        "AF_APP_PORT": "8512",
                        "AF_GLANCE_ALLOW_DIRECT_BIND": "1",
                    },
                )
                self.assertNotEqual(res_pre.returncode, 0)
                self.assertRegex(res_pre.stdout + res_pre.stderr + self._read_install_log(), r"(?i)foreign process.*already listening")

                # Clear pre-start squatter, then simulate post-start 127.0.0.1 squatter alongside unit on direct_lb -> refused & rolled back
                (self.root / ".proc-listeners.json").unlink(missing_ok=True)
                res_post = self._run(
                    self.installer,
                    {
                        "MASTER_USER": "afadmin",
                        "MASTER_PASS": "ValidPass!123",
                        "AF_BIND_ADDRESS": direct_lb,
                        "AF_APP_PORT": "8513",
                        "AF_GLANCE_ALLOW_DIRECT_BIND": "1",
                        "TEST_LISTENER_MODE": "nonloopback-plus-foreign-loopback",
                    },
                )
                self.assertNotEqual(res_post.returncode, 0)
                self.assertRegex(res_post.stdout + res_post.stderr + self._read_install_log(), r"(?i)not exclusively owned|foreign loopback listener")
                self.assertFalse((self.root / "install/.glance.lock").exists())

    def test_wildcard_host_rewrite_also_sets_proxied_true(self):
        """Re-audit #3 Finding 2: rewriting wildcard host (0.0.0.0 / [::]) back to 127.0.0.1 also sets proxied: true."""
        cfg_dir = self.root / "etc/glance"
        cfg_dir.mkdir(parents=True, exist_ok=True)
        cfg_path = cfg_dir / "glance.yml"

        for wc_host, proxied_line in (('0.0.0.0', '  proxied: false\n'), ('"[::]"', '')):
            with self.subTest(wc_host=wc_host, proxied_line=proxied_line.strip()):
                cfg_path.write_text(
                    "server:\n"
                    f"  host: {wc_host}\n"
                    "  port: 8464\n"
                    f"{proxied_line}"
                    "pages:\n"
                    "  - name: Home\n"
                    "    columns:\n"
                    "      - size: full\n"
                    "        widgets:\n"
                    "          - type: clock\n",
                    encoding="utf-8",
                )
                res = self._run(self.installer, {"AF_PACKAGE_ACTION": "update"})
                self.assertEqual(res.returncode, 0, msg=f"STDERR:\n{res.stderr}\nLOG:\n{self._read_install_log()}")
                combined = res.stdout + res.stderr + self._read_install_log()
                self.assertIn("setting server.proxied: true", combined)
                doc = yaml.safe_load(cfg_path.read_text(encoding="utf-8"))
                self.assertEqual(doc["server"]["host"], "127.0.0.1")
                self.assertIs(doc["server"]["proxied"], True)

    def test_include_server_policy_and_config_print_timeout_wrapping(self):
        """Re-audit #3 Findings 3 & 5: enforce server.* policy on expanded config:print output; wrap config:print & config:validate in timeout -k5 60; refuse rc 20."""
        # Baseline clean v0.8.8 install so rollback can be verified
        res0 = self._run(
            self.installer,
            {"MASTER_USER": "afadmin", "MASTER_PASS": "ValidPass!123", "TEST_LATEST_VERSION": "0.8.8"},
        )
        self.assertEqual(res0.returncode, 0, msg=res0.stderr)
        cfg_dir = self.root / "etc/glance"
        cfg_path = cfg_dir / "glance.yml"
        (cfg_dir / "home.yml").write_text(
            "- name: Home\n"
            "  columns:\n"
            "    - size: full\n"
            "      widgets:\n"
            "        - type: clock\n",
            encoding="utf-8",
        )
        inc_main = (
            "server:\n"
            "  !include: server.yml\n"
            "pages:\n"
            "  - !include: home.yml\n"
        )
        cfg_path.write_text(inc_main, encoding="utf-8")

        # 1. Gateway-unreachable host in included server.yml -> refused with guidance & rolled back
        (cfg_dir / "server.yml").write_text("host: 192.0.2.10\nport: 8464\nproxied: false\n", encoding="utf-8")
        res_unreach = self._run(self.installer, {"AF_PACKAGE_ACTION": "update", "TEST_LATEST_VERSION": "0.8.9"})
        self.assertNotEqual(res_unreach.returncode, 0)
        self.assertRegex(res_unreach.stdout + res_unreach.stderr + self._read_install_log(), r"(?i)gateway-unreachable.*included|AF_GLANCE_ALLOW_DIRECT_BIND=1")
        self.assertEqual((self.root / "opt/glance/.af-version").read_text(encoding="utf-8").strip(), "0.8.8")

        # 2. Non-loopback 0.0.0.0 in included server.yml with proxied: true (and omitted) -> refused & rolled back
        for srv_yaml in ("host: 0.0.0.0\nport: 8464\nproxied: true\n", "host: 0.0.0.0\nport: 8464\n"):
            with self.subTest(srv_yaml=srv_yaml):
                (cfg_dir / "server.yml").write_text(srv_yaml, encoding="utf-8")
                res_np = self._run(self.installer, {"AF_PACKAGE_ACTION": "update", "TEST_LATEST_VERSION": "0.8.9"})
                self.assertNotEqual(res_np.returncode, 0)
                self.assertRegex(res_np.stdout + res_np.stderr + self._read_install_log(), r"(?i)without server\.proxied: false|Set 'proxied: false'")
                self.assertEqual((self.root / "opt/glance/.af-version").read_text(encoding="utf-8").strip(), "0.8.8")

        # 3. Mismatched port in included server.yml -> refused with guidance & rolled back
        (cfg_dir / "server.yml").write_text("host: 127.0.0.1\nport: 9999\n", encoding="utf-8")
        res_port = self._run(self.installer, {"AF_PACKAGE_ACTION": "update", "TEST_LATEST_VERSION": "0.8.9"})
        self.assertNotEqual(res_port.returncode, 0)
        self.assertRegex(res_port.stdout + res_port.stderr + self._read_install_log(), r"(?i)server\.port \(9999\).*does not match expected port 8464")
        self.assertEqual((self.root / "opt/glance/.af-version").read_text(encoding="utf-8").strip(), "0.8.8")

        # 4. Hostname in included server.yml -> refused even with ${VAR} comment present in glance.yml!
        cfg_path.write_text("# comment ${SOME_VAR}\n" + inc_main, encoding="utf-8")
        (cfg_dir / "server.yml").write_text("host: myhost.local\nport: 8464\n", encoding="utf-8")
        res_hn = self._run(self.installer, {"AF_PACKAGE_ACTION": "update", "TEST_LATEST_VERSION": "0.8.9"})
        self.assertNotEqual(res_hn.returncode, 0)
        self.assertRegex(res_hn.stdout + res_hn.stderr + self._read_install_log(), r"(?i)hostnames are not supported")
        self.assertEqual((self.root / "opt/glance/.af-version").read_text(encoding="utf-8").strip(), "0.8.8")
        cfg_path.write_text(inc_main, encoding="utf-8")

        # 5. Missing included file -> config:print fails -> refused explicitly on rc 20 & rolled back
        (cfg_dir / "server.yml").unlink()
        res_rc20 = self._run(self.installer, {"AF_PACKAGE_ACTION": "update", "TEST_LATEST_VERSION": "0.8.9"})
        self.assertNotEqual(res_rc20.returncode, 0)
        self.assertRegex(res_rc20.stdout + res_rc20.stderr + self._read_install_log(), r"(?i)config:print.*rc 20|rc 20")
        self.assertEqual((self.root / "opt/glance/.af-version").read_text(encoding="utf-8").strip(), "0.8.8")

        # 6. Direct-bind opt-in with included 192.0.2.10 + proxied: false succeeds and probes 192.0.2.10
        (cfg_dir / "server.yml").write_text("host: 192.0.2.10\nport: 8464\nproxied: false\n", encoding="utf-8")
        (self.root / "readiness.log").unlink(missing_ok=True)
        res_direct_inc = self._run(
            self.installer,
            {"AF_PACKAGE_ACTION": "update", "AF_GLANCE_ALLOW_DIRECT_BIND": "1", "TEST_LATEST_VERSION": "0.8.9"},
        )
        self.assertEqual(res_direct_inc.returncode, 0, msg=f"STDERR:\n{res_direct_inc.stderr}\nLOG:\n{self._read_install_log()}")
        self.assertIn("AF_GLANCE_ALLOW_DIRECT_BIND=1", res_direct_inc.stdout + res_direct_inc.stderr + self._read_install_log())
        self.assertIn("http://192.0.2.10:8464/api/healthz", (self.root / "readiness.log").read_text(encoding="utf-8"))

        # 7. Non-loopback gateway-reachable 0.0.0.0 + proxied: false in include succeeds and probes 127.0.0.1;
        #    also verify `timeout -k5 60` wraps BOTH config:print and config:validate!
        (cfg_dir / "server.yml").write_text("host: 0.0.0.0\nport: 8464\nproxied: false\n", encoding="utf-8")
        timeout_log = self.root / "timeout-calls.log"
        real_timeout = shutil.which("timeout")
        timeout_mock = self.root / "mock-bin/timeout"
        timeout_mock.write_text(
            f'#!/bin/sh\n'
            f'printf "%s\\n" "$*" >> "{timeout_log}"\n'
            f'if [ "${{TEST_TIMEOUT_FAIL:-}}" = "1" ]; then exit 124; fi\n'
            f'if [ "${{TEST_TIMEOUT_FAIL:-}}" = "validate" ]; then\n'
            f'    case "$*" in *config:validate*) exit 124 ;; esac\n'
            f'fi\n'
            f'exec "{real_timeout}" "$@"\n',
            encoding="utf-8",
        )
        timeout_mock.chmod(0o755)
        try:
            (self.root / "readiness.log").unlink(missing_ok=True)
            res_ok = self._run(self.installer, {"AF_PACKAGE_ACTION": "reinstall", "TEST_LATEST_VERSION": "0.8.9"})
            self.assertEqual(res_ok.returncode, 0, msg=f"STDERR:\n{res_ok.stderr}\nLOG:\n{self._read_install_log()}")
            self.assertIn("http://127.0.0.1:8464/api/healthz", (self.root / "readiness.log").read_text(encoding="utf-8"))
            tcalls = timeout_log.read_text(encoding="utf-8").splitlines()
            self.assertTrue(any(ln.startswith("-k5 60 runuser ") and "config:print" in ln for ln in tcalls), msg=f"timeout calls: {tcalls}")
            self.assertTrue(any(ln.startswith("-k5 60 runuser ") and "config:validate" in ln for ln in tcalls), msg=f"timeout calls: {tcalls}")

            # Simulated timeout (rc 124) on config:print fails closed on rc 20
            res_to = self._run(
                self.installer,
                {"AF_PACKAGE_ACTION": "reinstall", "TEST_LATEST_VERSION": "0.8.9", "TEST_TIMEOUT_FAIL": "1"},
            )
            self.assertNotEqual(res_to.returncode, 0)
            self.assertRegex(res_to.stdout + res_to.stderr + self._read_install_log(), r"(?i)timed out after 60s")

            # Simulated timeout (rc 124) on config:validate fails closed and rolls back
            res_to_val = self._run(
                self.installer,
                {"AF_PACKAGE_ACTION": "reinstall", "TEST_LATEST_VERSION": "0.8.9", "TEST_TIMEOUT_FAIL": "validate"},
            )
            self.assertNotEqual(res_to_val.returncode, 0)
            self.assertRegex(res_to_val.stdout + res_to_val.stderr + self._read_install_log(), r"(?i)configuration validation timed out after 60s")
        finally:
            timeout_mock.unlink(missing_ok=True)

    def test_env_var_server_host_warns_policy_not_evaluated(self):
        """Re-audit #3 Finding 6: print_warn whenever server.host is a ${VAR} expression (direct or included), even without AF_BIND_ADDRESS."""
        cfg_dir = self.root / "etc/glance"
        cfg_dir.mkdir(parents=True, exist_ok=True)
        cfg_path = cfg_dir / "glance.yml"

        # 1. Direct server.host: ${GLANCE_HOST} without AF_BIND_ADDRESS
        cfg_path.write_text(
            "server:\n"
            "  host: ${GLANCE_HOST}\n"
            "  port: 8464\n"
            "pages:\n"
            "  - name: Home\n"
            "    columns:\n"
            "      - size: full\n"
            "        widgets:\n"
            "          - type: clock\n",
            encoding="utf-8",
        )
        res1 = self._run(self.installer, {"AF_PACKAGE_ACTION": "update"})
        self.assertEqual(res1.returncode, 0, msg=f"STDERR:\n{res1.stderr}\nLOG:\n{self._read_install_log()}")
        self.assertRegex(res1.stdout + res1.stderr + self._read_install_log(), r"(?i)server\.host.*environment variable expression.*cannot be statically evaluated")

        # 2. Included server.host: ${GLANCE_HOST}
        (cfg_dir / "server.yml").write_text("host: ${GLANCE_HOST}\nport: 8464\n", encoding="utf-8")
        cfg_path.write_text(
            "server:\n"
            "  !include: server.yml\n"
            "pages:\n"
            "  - name: Home\n"
            "    columns:\n"
            "      - size: full\n"
            "        widgets:\n"
            "          - type: clock\n",
            encoding="utf-8",
        )
        res2 = self._run(self.installer, {"AF_PACKAGE_ACTION": "reinstall"})
        self.assertEqual(res2.returncode, 0, msg=f"STDERR:\n{res2.stderr}\nLOG:\n{self._read_install_log()}")
        self.assertRegex(res2.stdout + res2.stderr + self._read_install_log(), r"(?i)included.*environment variable expression.*cannot be statically evaluated")

    def test_unicode_line_separator_not_split_as_include(self):
        """Re-audit #3 Finding 7: split('\\n') only — Unicode line separators (U+2028 / U+0085) inside YAML strings do not create fake include directives."""
        cfg_dir = self.root / "etc/glance"
        cfg_dir.mkdir(parents=True, exist_ok=True)
        cfg_path = cfg_dir / "glance.yml"
        cfg_path.write_text(
            "server:\n"
            '  host: "127.0.0.1"\n'
            "  port: 8464\n"
            "pages:\n"
            '  - name: "Home\u2028!include: should-not-be-detected.yml"\n'
            "    columns:\n"
            "      - size: full\n"
            "        widgets:\n"
            "          - type: clock\n"
            '            title: "Clock\u0085$include: also-ignored.yml"\n',
            encoding="utf-8",
        )
        res = self._run(
            self.installer,
            {"AF_PACKAGE_ACTION": "update", "AF_APP_PORT": "8544", "AF_KEEP_EXISTING_SECRETS": "1"},
        )
        self.assertEqual(res.returncode, 0, msg=f"STDERR:\n{res.stderr}\nLOG:\n{self._read_install_log()}")
        updated = cfg_path.read_text(encoding="utf-8")
        self.assertIn("  port: 8544\n", updated)
        # config:print was NOT triggered because no real \n-delimited include line exists
        self.assertFalse(any("config:print" in c["argv"] for c in self._read_glance_bin_calls()))

    def test_remover_guards_install_dir_safe_rm_rf_and_exits_on_stop_failure(self):
        """Re-audit #3 Finding 8: safe_rm_rf failure on APP_INSTALL_DIR warns & clears lock; service stop failure deliberately exits non-zero and preserves data."""
        res1 = self._run(
            self.installer,
            {"MASTER_USER": "afadmin", "MASTER_PASS": "RemoveGuard!1"},
        )
        self.assertEqual(res1.returncode, 0, msg=res1.stderr)

        # 1. Service stop failure deliberately aborts removal before deleting binaries, config, or lock
        res_stop_fail = self._run(
            self.remover,
            {"DELETE_DATA": "true", "TEST_FAILURE": "stop"},
        )
        self.assertNotEqual(res_stop_fail.returncode, 0)
        self.assertRegex(res_stop_fail.stdout + res_stop_fail.stderr, r"(?i)refusing teardown and data deletion")
        self.assertTrue((self.root / "install/.glance.lock").is_file())
        self.assertTrue((self.root / "opt/glance/glance").is_file())
        self.assertTrue((self.root / "etc/glance/glance.yml").is_file())

        # 2. safe_rm_rf refusal on APP_INSTALL_DIR (simulated mount point) warns, continues, and clears lock
        res_mp = self._run(
            self.remover,
            {"TEST_MOUNTPOINT_PATH": str(self.root / "opt/glance")},
        )
        self.assertEqual(res_mp.returncode, 0, msg=f"STDERR:\n{res_mp.stderr}")
        self.assertIn("Skipping Glance install directory", res_mp.stdout + res_mp.stderr)
        self.assertTrue((self.root / "opt/glance").is_dir())
        self.assertFalse((self.root / "install/.glance.lock").exists())

    def test_default_paths_are_rewritable_without_env_overrides(self):
        installer_src = (ROOT / "packages/package/install/installpackage-glance").read_text(encoding="utf-8")
        remover_src = (ROOT / "packages/package/remove/removepackage-glance").read_text(encoding="utf-8")
        for label, src in (("installpackage-glance", installer_src), ("removepackage-glance", remover_src)):
            for forbidden in (":-/" + "var/log/aetherflow", ":-/" + "var/lib/aetherflow", ":-/" + "var/tmp"):
                self.assertNotIn(
                    forbidden,
                    src,
                    f"{label} must assign default paths to plain variables before parameter expansion so fixture path rewriting captures them",
                )
        self.assertIn('_AF_DEFAULT_PRIMARY_CREDS_FILE="/var/lib/aetherflow/.master.creds"', installer_src)
        self.assertIn('DEFAULT_LOGFILE="/var/log/aetherflow/install-${PACKAGE_NAME}.log"', installer_src)
        self.assertIn('DEFAULT_SCRATCH_ROOT="/var/tmp/aetherflow-scratch"', installer_src)
        self.assertIn('DEFAULT_LOGFILE="/var/log/aetherflow/remove-${PACKAGE_NAME}.log"', remover_src)


@unittest.skipUnless(os.name == "posix" and shutil.which("bash"), "Requires Linux Bash")
class GlanceCatalogLifecycleContract(unittest.TestCase):
    assert_catalog_package_lifecycle = matrix.CatalogLifecycleMatrix.assert_catalog_package_lifecycle
    verify_active_state = matrix.CatalogLifecycleMatrix.verify_active_state
    verify_version_receipts_removed = matrix.CatalogLifecycleMatrix.verify_version_receipts_removed

    def test_catalog_lifecycle_contract(self):
        self.assert_catalog_package_lifecycle("glance")


if __name__ == "__main__":
    unittest.main()
