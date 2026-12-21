#!/usr/bin/env python3
"""Isolated mocked lifecycle tests for the Opengist AetherMarketplace installer and remover."""
import hashlib
import io
import json
import os
from pathlib import Path
import shutil
import sqlite3
import subprocess
import sys
import tarfile
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "tests"))
from installer_test_helpers import (  # noqa: E402
    replace_paths_once,
    stage_common_sh_into,
)
import test_marketplace_catalog_lifecycle_matrix as matrix  # noqa: E402


SH_SLEEP = """#!/bin/sh
exit 0
"""

SH_MOUNTPOINT = """#!/bin/sh
exit 1
"""

SH_UNAME = """#!/bin/sh
if [ "$1" = "-m" ] && [ -n "${TEST_UNAME_M:-}" ]; then
    printf '%s\\n' "$TEST_UNAME_M"
    exit 0
fi
exec /bin/uname "$@"
"""

SH_CHOWN = """#!/bin/sh
ROOT="${TEST_ROOT:-__TEST_ROOT__}"
printf '%s\\n' "$*" >> "$ROOT/chown.log"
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
    daemon-reload|reset-failed)
        exit 0
        ;;
    enable)
        : > "$enabled"
        if [ "$has_now" -eq 1 ]; then
            : > "$running"
            if [ "$unit_base" = "af-opengist" ] && [ -x "$ROOT/mock-bin/sync_fake_proc.py" ]; then
                "$ROOT/mock-bin/sync_fake_proc.py" start
            fi
        fi
        exit 0
        ;;
    disable)
        rm -f "$enabled"
        exit 0
        ;;
    stop)
        if [ "$unit_base" = "af-opengist" ] && [ "${TEST_FAILURE:-}" = "stop" ]; then
            exit 1
        fi
        if [ "$unit_base" = "af-opengist" ] && [ -f "$ROOT/.create-hot-journal-on-stop" ]; then
            journal_path="$(cat "$ROOT/.create-hot-journal-on-stop")"
            rm -f "$ROOT/.create-hot-journal-on-stop"
            printf 'hot-delete-journal-bytes' > "$journal_path"
        fi
        rm -f "$running"
        if [ "$unit_base" = "af-opengist" ] && [ -x "$ROOT/mock-bin/sync_fake_proc.py" ]; then
            "$ROOT/mock-bin/sync_fake_proc.py" stop
        fi
        exit 0
        ;;
    start|restart)
        if [ "$unit_base" = "af-opengist" ]; then
            if [ "${TEST_FAILURE:-}" = "restart" ]; then
                exit 1
            fi
            if [ -f "$ROOT/.fail-restart-once" ]; then
                rm -f "$ROOT/.fail-restart-once"
                exit 1
            fi
        fi
        : > "$running"
        if [ "$unit_base" = "af-opengist" ] && [ -x "$ROOT/mock-bin/sync_fake_proc.py" ]; then
            "$ROOT/mock-bin/sync_fake_proc.py" start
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
        printf 'LoadState=%s\\nActiveState=%s\\nMainPID=%s\\nUnitFileState=%s\\n' "$load" "$active" "$pid" "$ufs"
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
    */healthcheck*)
        printf '%s\\n' "$url" >> "$ROOT/readiness.log"
        if [ "${TEST_FAILURE:-}" = "readiness" ] || [ ! -f "$ROOT/.svc-af-opengist.running" ]; then
            exit 7
        fi
        body='{"opengist":"ok","database":"ok"}'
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

exec python3 "$ROOT/mock-bin/mock_command.py" curl "$@"
"""


SYNC_FAKE_PROC = r'''#!/usr/bin/env python3
import ipaddress
import json
import os
from pathlib import Path
import re
import shutil
import socket
import struct
import sys

DEFAULT_ROOT = "__TEST_ROOT__"
root = Path(os.environ.get("TEST_ROOT") or DEFAULT_ROOT)
action = sys.argv[1] if len(sys.argv) > 1 else "sync"
proc_root = Path(os.environ.get("AF_PROC_ROOT") or str(root / "proc"))
TCP_HEADER = "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n"


def read_opengist_config():
    cfg_path = root / "etc/opengist/config.yml"
    host = "127.0.0.1"
    port = 8458
    og_home = str(root / "var/lib/opengist")
    if not cfg_path.is_file():
        return host, port, og_home
    raw = cfg_path.read_text(encoding="utf-8", errors="ignore")
    parsed = None
    try:
        import yaml
        doc = yaml.safe_load(raw)
        if isinstance(doc, dict):
            parsed = doc
    except Exception:
        parsed = None
    if parsed is not None:
        if parsed.get("http.host") not in (None, ""):
            host = str(parsed["http.host"]).strip()
        if parsed.get("http.port") not in (None, ""):
            try:
                port = int(str(parsed["http.port"]).strip(), 0)
            except ValueError:
                pass
        if parsed.get("opengist-home") not in (None, ""):
            og_home = str(parsed["opengist-home"]).strip()
        return host, port, og_home
    for line in raw.splitlines():
        stripped = line.strip()
        if not stripped or stripped.startswith("#") or line[0] in (" ", "\t"):
            continue
        m = re.match(r"^([A-Za-z0-9_.-]+)\s*:\s*(.*)$", stripped)
        if not m:
            continue
        k, v = m.group(1), m.group(2).strip()
        if v and v[0] in ('"', "'"):
            q = v[0]
            end_q = v.find(q, 1)
            v = v[1:end_q] if end_q != -1 else v.strip(q)
        else:
            v = re.split(r"(?:^|[ \t])#", v, maxsplit=1)[0].strip()
        if k == "http.host" and v and v not in ("~", "null", "Null", "NULL"):
            host = v
        elif k == "http.port" and v.isdecimal():
            port = int(v)
        elif k == "opengist-home" and v:
            og_home = v
    return host, port, og_home


def ip_to_proc_hex(addr_str):
    clean = (addr_str or "127.0.0.1").strip().strip("[]")
    if clean.lower() == "localhost":
        clean = "127.0.0.1"
    elif clean in ("", "*"):
        clean = "0.0.0.0"
    ip_obj = ipaddress.ip_address(clean)
    if ip_obj.version == 4:
        val = struct.unpack("=I", socket.inet_pton(socket.AF_INET, str(ip_obj)))[0]
        return "tcp", f"{val:08X}"
    words = struct.unpack("=4I", socket.inet_pton(socket.AF_INET6, str(ip_obj)))
    return "tcp6", "".join(f"{w:08X}" for w in words)


def maybe_create_upstream_init_files(og_home):
    marker = root / ".create-init-files-on-start"
    if not marker.exists():
        return
    home_dir = Path(og_home)
    if not home_dir.is_dir():
        return
    created = []
    gitconfig = home_dir / ".gitconfig"
    gitconfig.write_text("[user]\n\tname = Opengist\n", encoding="utf-8")
    created.append(gitconfig)
    for sub in ("symlinks", "sessions", "repos", "tmp", "custom", "log"):
        d = home_dir / sub
        d.mkdir(exist_ok=True)
        created.append(d)
    for rel, content in (
        ("sessions/sess1", "session-data"),
        ("repos/placeholder", "repo-init"),
        ("tmp/tmpfile", "tmp-data"),
        ("custom/custom.txt", "custom-data"),
        ("log/opengist.log", "started\n"),
    ):
        f = home_dir / rel
        f.write_text(content, encoding="utf-8")
        created.append(f)
    sym_dir = home_dir / "symlinks"
    for link_name, target in (
        ("opengist", root / "opt/opengist/opengist"),
        ("config.yml", root / "etc/opengist/config.yml"),
    ):
        lp = sym_dir / link_name
        if not lp.exists() and not lp.is_symlink():
            lp.symlink_to(target)
    extra_target = marker.read_text(encoding="utf-8").strip()
    if extra_target:
        lp = sym_dir / "outside-link"
        if not lp.exists() and not lp.is_symlink():
            lp.symlink_to(extra_target)
    stat_map_path = os.environ.get("TEST_STAT_MAP_FILE", "")
    if stat_map_path and Path(stat_map_path).is_file():
        sm = json.loads(Path(stat_map_path).read_text(encoding="utf-8"))
        for item in created:
            st = item.lstat()
            sm[f"{st.st_dev}:{st.st_ino}"] = {"uid": 999, "gid": 999}
        Path(stat_map_path).write_text(json.dumps(sm), encoding="utf-8")


def sync():
    if os.environ.get("TEST_PROC_UNREADABLE") == "1":
        return
    net_dir = proc_root / "net"
    net_dir.mkdir(parents=True, exist_ok=True)
    for entry in list(proc_root.iterdir()):
        if entry.name.isdigit() and entry.is_dir():
            shutil.rmtree(entry, ignore_errors=True)

    host, port, og_home = read_opengist_config()
    if action == "start":
        maybe_create_upstream_init_files(og_home)

    foreign_path = root / ".mock-foreign-listeners.json"
    listeners = []
    if foreign_path.is_file():
        listeners = list(json.loads(foreign_path.read_text(encoding="utf-8")))

    is_up = (root / ".svc-af-opengist.running").exists()
    failure = os.environ.get("TEST_FAILURE", "")
    if is_up:
        if failure == "foreign-after-start":
            listeners.append({"pid": 9876, "addr": host, "port": port})
            (proc_root / "4321" / "fd").mkdir(parents=True, exist_ok=True)
        else:
            listeners.append({"pid": 4321, "addr": host, "port": port})
            if failure == "both-owned-and-foreign":
                listeners.append({"pid": 9876, "addr": host, "port": port})
            elif failure == "foreign-127-after-start":
                listeners.append({"pid": 9876, "addr": "127.0.0.1", "port": port})

    tcp_lines = [TCP_HEADER]
    tcp6_lines = [TCP_HEADER]
    inode = 10001
    for idx, item in enumerate(listeners):
        pid = int(item["pid"])
        l_port = int(item["port"])
        table, ip_hex = ip_to_proc_hex(str(item.get("addr", "127.0.0.1")))
        port_hex = f"{l_port:04X}"
        rem = ("0" * 32 + ":0000") if table == "tcp6" else "00000000:0000"
        row = f"  {idx}: {ip_hex}:{port_hex} {rem} 0A 00000000:00000000 00:00000000 00000000 0 0 {inode} 1 0\n"
        if table == "tcp6":
            tcp6_lines.append(row)
        else:
            tcp_lines.append(row)
        fd_dir = proc_root / str(pid) / "fd"
        fd_dir.mkdir(parents=True, exist_ok=True)
        fd_num = 3
        while (fd_dir / str(fd_num)).exists() or (fd_dir / str(fd_num)).is_symlink():
            fd_num += 1
        (fd_dir / str(fd_num)).symlink_to(f"socket:[{inode}]")
        inode += 1

    (net_dir / "tcp").write_text("".join(tcp_lines), encoding="utf-8")
    (net_dir / "tcp6").write_text("".join(tcp6_lines), encoding="utf-8")


sync()
'''


MOCK_COMMAND = r'''#!/usr/bin/env python3
import hashlib
import json
import os
from pathlib import Path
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
    rec = {"cmd": command, "args": args}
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

if command == "apt-get":
    log_cmd()
    sys.exit(0)

if command == "id":
    log_cmd()
    if args == ["-u"]:
        print("0")
        sys.exit(0)
    if len(args) == 2 and args[0] == "-u":
        state = load_state()
        if args[1] in state.get("users", []):
            print("999")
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
        if db_name == "passwd" and target in state.get("users", []):
            print(f"{target}:x:999:999::/var/lib/{target}:/usr/sbin/nologin")
            sys.exit(0)
        if db_name == "group" and target in state.get("groups", []):
            print(f"{target}:x:999:")
            sys.exit(0)
    sys.exit(2)

if command in ("userdel", "groupdel"):
    log_cmd()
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

if command == "ufw":
    log_cmd()
    if not (root / ".ufw-active").exists():
        print("Status: inactive")
        sys.exit(0)
    if args == ["status"]:
        print("Status: active")
        sys.exit(0)
    if args == ["status", "numbered"]:
        print("Status: active")
        print("")
        print("     To                         Action      From")
        print("     --                         ------      ----")
        print("[ 1] 22/tcp                     ALLOW IN    Anywhere")
        print("[ 2] 2222/tcp                   ALLOW IN    Anywhere                   # AetherFlow: opengist")
        print("[ 3] 2222/tcp (v6)              ALLOW IN    Anywhere (v6)              # AetherFlow: opengist")
        sys.exit(0)
    if len(args) >= 3 and args[0] == "--force" and args[1] == "delete":
        if env_flag("TEST_FAILURE") == "ufw-delete-fail":
            sys.stderr.write("ERROR: mock ufw delete failed\n")
            sys.exit(1)
        with (root / "ufw-deleted.log").open("a", encoding="utf-8") as fh:
            fh.write(args[2] + "\n")
        sys.exit(0)
    sys.exit(0)

if command in ("pg_dump", "psql", "mysqldump", "mysql"):
    # Ensure DB passwords are passed via env (PGPASSWORD / MYSQL_PWD), never in argv.
    log_cmd({
        "has_pgpassword": bool(os.environ.get("PGPASSWORD")),
        "pgsslmode": os.environ.get("PGSSLMODE", ""),
        "has_mysql_pwd": bool(os.environ.get("MYSQL_PWD")),
    })
    failure = env_flag("TEST_FAILURE", "")
    if command == "pg_dump":
        if failure == "db-backup-fail":
            sys.stderr.write("pg_dump: mock connection refused\n")
            sys.exit(1)
        sys.stdout.write("-- mock pg_dump backup\nSELECT 1;\n")
        sys.exit(0)
    if command == "psql":
        if failure == "db-backup-fail":
            sys.stderr.write("psql: mock preflight failed\n")
            sys.exit(1)
        if "--single-transaction" in args and "--command=ROLLBACK" not in args:
            with (root / "db-restore.log").open("a", encoding="utf-8") as fh:
                fh.write("postgres-restore\n")
        sys.stdout.write("SELECT 1;\n")
        sys.exit(0)
    if command == "mysqldump":
        if failure == "db-backup-fail":
            sys.stderr.write("mysqldump: mock connection refused\n")
            sys.exit(1)
        sys.stdout.write("-- mock mysqldump backup\nSELECT 1;\n")
        sys.exit(0)
    if command == "mysql":
        with (root / "db-restore.log").open("a", encoding="utf-8") as fh:
            fh.write("mysql-restore\n")
        sys.exit(0)

if command == "curl":
    url = ""
    out_file = None
    write_out = None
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
        if a in ("-H", "--header", "--connect-timeout", "--max-time", "--retry", "--proto", "--proto-redir", "--noproxy", "--max-filesize", "-K", "--config"):
            i += 2
            continue
        if a.startswith("http://") or a.startswith("https://"):
            url = a
        i += 1

    log_cmd({"url": url})

    version = env_flag("TEST_VERSION", "1.16.0")
    test_arch = env_flag("TEST_ARCH", "amd64")
    if test_arch == "armhf" and env_flag("TEST_UNAME_M", "") == "armv6l":
        og_arch = "linux-armv6"
    else:
        arch_map = {
            "amd64": "linux-amd64",
            "arm64": "linux-arm64",
            "armhf": "linux-armv7",
            "i386": "linux-386",
        }
        og_arch = arch_map.get(test_arch, "linux-amd64")
    failure = env_flag("TEST_FAILURE", "")

    # 1. github_latest_tag redirect lookup
    if url == "https://github.com/thomiceli/opengist/releases/latest":
        if failure == "discovery-fail":
            sys.exit(22)
        if write_out == "%{url_effective}":
            sys.stdout.write(f"https://github.com/thomiceli/opengist/releases/tag/v{version}")
        sys.exit(0)

    # 2. GitHub API release metadata
    if url.startswith("https://api.github.com/repos/thomiceli/opengist/releases/"):
        if failure in ("api-unavailable", "discovery-fail"):
            sys.exit(22)
        if failure == "api-bad-json":
            bad = "{not valid json"
            if out_file:
                Path(out_file).write_text(bad, encoding="utf-8")
            else:
                sys.stdout.write(bad)
            sys.exit(0)
        req_ver = version
        if "/releases/tags/" in url:
            req_ver = url.rsplit("/releases/tags/", 1)[1].lstrip("vV")
        asset_name = f"opengist{req_ver}-{og_arch}.tar.gz"
        tar_path = root / "fixtures" / asset_name
        tar_sha = hashlib.sha256(tar_path.read_bytes()).hexdigest() if tar_path.exists() else "0" * 64
        dl_url = f"https://github.com/thomiceli/opengist/releases/download/v{req_ver}/{asset_name}"
        if failure == "no-checksum":
            asset_obj = {"name": asset_name, "browser_download_url": dl_url}
        else:
            if failure == "checksum-disagree":
                api_digest = "sha256:" + ("f" * 64)
            elif failure == "checksum-mismatch":
                api_digest = "sha256:" + ("a" * 64)
            else:
                api_digest = "sha256:" + tar_sha
            asset_obj = {"name": asset_name, "digest": api_digest, "browser_download_url": dl_url}
        payload = {
            "tag_name": f"v{req_ver}",
            "assets": [
                asset_obj,
                {
                    "name": "checksums.txt",
                    "browser_download_url": f"https://github.com/thomiceli/opengist/releases/download/v{req_ver}/checksums.txt",
                },
            ],
        }
        data = json.dumps(payload)
        if out_file:
            Path(out_file).write_text(data, encoding="utf-8")
        else:
            sys.stdout.write(data)
        sys.exit(0)

    # 3. Upstream checksums.txt
    if url.endswith("/checksums.txt"):
        if failure in ("no-checksum", "manifest-missing"):
            sys.exit(22)
        req_tag = url.rsplit("/", 2)[1]
        req_ver = req_tag.lstrip("vV")
        asset_name = f"opengist{req_ver}-{og_arch}.tar.gz"
        tar_path = root / "fixtures" / asset_name
        tar_sha = hashlib.sha256(tar_path.read_bytes()).hexdigest() if tar_path.exists() else "0" * 64
        manifest_sha = ("a" * 64) if failure == "checksum-mismatch" else tar_sha
        content = f"{manifest_sha} {asset_name}\n"
        if out_file:
            Path(out_file).write_text(content, encoding="utf-8")
        else:
            sys.stdout.write(content)
        sys.exit(0)

    # 4. Release tarball download
    if url.startswith("https://github.com/thomiceli/opengist/releases/download/") and url.endswith(".tar.gz"):
        asset_name = url.rsplit("/", 1)[1]
        tar_path = root / "fixtures" / asset_name
        if not tar_path.exists():
            sys.exit(22)
        raw = tar_path.read_bytes()
        if failure == "corrupt-tar":
            raw = raw + b"CORRUPTED"
        if out_file:
            Path(out_file).write_bytes(raw)
        else:
            sys.stdout.buffer.write(raw)
        sys.exit(0)

    sys.stderr.write(f"Unexpected mock curl URL: {url}\n")
    sys.exit(22)

raise RuntimeError(f"Unhandled mock command: {command} {args}")
'''


def make_fake_opengist_binary(version: str) -> bytes:
    """Create a mock opengist binary supporting `version` and `admin create-user --password-stdin`."""
    script = f'''#!/usr/bin/env python3
import json
import os
from pathlib import Path
import re
import sqlite3
import sys

ROOT = Path(__file__).resolve().parents[2]
VERSION = {version!r}
args = sys.argv[1:]

if args and args[0] == "version":
    print(f"Opengist {{VERSION}}")
    sys.exit(0)

config_path = ""
idx = 0
while idx < len(args):
    if args[idx] in ("--config", "-c") and idx + 1 < len(args):
        config_path = args[idx + 1]
        idx += 2
    else:
        break

sub = args[idx:]
if len(sub) >= 2 and sub[0] == "admin" and sub[1] == "create-user":
    sub_args = sub[2:]
    assert "--password" not in sub_args and "-p" not in sub_args, "Password must never be passed on argv"
    assert "--password-stdin" in sub_args, "Must pass --password-stdin"
    username = sub_args[sub_args.index("--username") + 1]
    is_admin = "--admin" in sub_args
    raw_pw = sys.stdin.readline().rstrip("\\r\\n")
    assert raw_pw, "Empty password on stdin"

    # Enforce upstream v1.16.0 username validator rules (case-sensitive reserved names)
    assert 1 <= len(username) <= 24, f"Username exceeds 24 chars: {{username!r}}"
    assert re.fullmatch(r"[A-Za-z0-9-]+", username) and re.search(r"[A-Za-z0-9]", username), f"Invalid username: {{username!r}}"
    assert username not in {{"api", "assets", "init", "healthcheck", "preview", "metrics", "mfa", "webauthn", "oauth"}}, f"Reserved username: {{username!r}}"

    mode_file = ROOT / ".mock-create-user-mode"
    mode = mode_file.read_text(encoding="utf-8").strip() if mode_file.exists() else ""
    if mode == "already-exists":
        # Upstream internal/cli/admin.go returns exit 0 on existing user!
        print(f"User {{username}} already exists; nothing to do.")
        sys.exit(0)
    if mode == "benign-already-exists":
        print("INFO: cache directory already exists")

    # Parse opengist-home, db-uri, and db-filename from config.yml (mirroring upstream internal/db/db.go)
    import posixpath, urllib.parse
    assert config_path and Path(config_path).is_file(), f"Missing config file: {{config_path}}"
    cfg_vals = {{}}
    for line in Path(config_path).read_text(encoding="utf-8").splitlines():
        stripped = line.strip()
        if not stripped or stripped.startswith("#") or line[0] in (" ", "\\t"):
            continue
        m = re.match(r"^([A-Za-z0-9_.-]+)\\s*:\\s*(.*)$", stripped)
        if not m:
            continue
        k, v = m.group(1), m.group(2).strip()
        if v and v[0] in ('"', "'"):
            q = v[0]
            end_q = v.find(q, 1)
            v = v[1:end_q] if end_q != -1 else v.strip(q)
        else:
            m_comment = re.search(r"(?:^|[ \t])#", v)
            if m_comment:
                v = v[:m_comment.start()]
            v = v.strip()
        cfg_vals[k] = v

    og_home = cfg_vals.get("opengist-home", "").strip()
    assert og_home, "opengist-home missing in config.yml"

    if "db-uri" in cfg_vals:
        raw_uri = cfg_vals["db-uri"].strip()
        if not raw_uri:
            raw_uri = cfg_vals.get("db-filename", "").strip()
    else:
        raw_uri = "opengist.db"
    assert raw_uri, "db-uri resolved empty"

    parsed_uri = urllib.parse.urlparse(raw_uri)
    scheme = parsed_uri.scheme.lower()
    if scheme == "":
        # Go filepath.Join(og_home, raw_uri) joins even leading '/' under og_home.
        db_path = Path(posixpath.normpath(posixpath.join(og_home, raw_uri.lstrip("/"))))
    elif scheme == "file":
        p_part = urllib.parse.unquote(parsed_uri.path or "")
        if p_part.startswith("/"):
            db_path = Path(posixpath.normpath(p_part))
        else:
            db_path = Path(os.getcwd()) / p_part
    else:
        raise AssertionError(f"Mock create-user called for non-SQLite db-uri: {{raw_uri!r}}")

    db_path.parent.mkdir(parents=True, exist_ok=True)
    conn = sqlite3.connect(str(db_path))
    try:
        conn.execute(
            "CREATE TABLE IF NOT EXISTS users ("
            "id INTEGER PRIMARY KEY AUTOINCREMENT, "
            "username TEXT UNIQUE NOT NULL, "
            "password_len INTEGER NOT NULL, "
            "is_admin INTEGER NOT NULL)"
        )
        conn.execute(
            'CREATE TABLE IF NOT EXISTS admin_settings ("key" TEXT UNIQUE NOT NULL, "value" TEXT NOT NULL)'
        )
        for k, v in (
            ("disable-signup", "0"),
            ("require-login", "0"),
            ("allow-gists-without-login", "0"),
            ("disable-login-form", "0"),
            ("disable-gravatar", "0"),
        ):
            conn.execute(
                'INSERT OR IGNORE INTO admin_settings ("key", "value") VALUES (?, ?)',
                (k, v),
            )
        if mode != "no-admin-row":
            conn.execute(
                "INSERT OR IGNORE INTO users (username, password_len, is_admin) VALUES (?, ?, ?)",
                (username, len(raw_pw), 1 if is_admin else 0),
            )
        conn.commit()
    finally:
        conn.close()

    with (ROOT / "seed-events.jsonl").open("a", encoding="utf-8") as fh:
        fh.write(json.dumps({{
            "version": VERSION,
            "username": username,
            "is_admin": is_admin,
            "password_len": len(raw_pw),
            "home_env": os.environ.get("HOME", ""),
            "env_keys": sorted(os.environ.keys()),
            "config_path": config_path,
            "db_path": str(db_path),
        }}) + "\\n")
    print(f"User {{username}} has been created" + (" with administrator privileges" if is_admin else "") + ".")
    sys.exit(0)

sys.exit(0)
'''
    return script.encode("utf-8")


def build_opengist_tarball(dest: Path, version: str):
    """Build a .tar.gz matching the upstream opengist/ tarball layout."""
    dest.parent.mkdir(parents=True, exist_ok=True)
    binary_bytes = make_fake_opengist_binary(version)
    with tarfile.open(dest, "w:gz") as tf:
        dir_info = tarfile.TarInfo("opengist")
        dir_info.type = tarfile.DIRTYPE
        dir_info.mode = 0o755
        tf.addfile(dir_info)

        bin_info = tarfile.TarInfo("opengist/opengist")
        bin_info.size = len(binary_bytes)
        bin_info.mode = 0o755
        tf.addfile(bin_info, io.BytesIO(binary_bytes))

        for name, content in (
            ("opengist/config.yml", b"# upstream sample config.yml\nhttp.port: 6157\n"),
            ("opengist/LICENSE", b"AGPL-3.0\n"),
            ("opengist/README.md", f"# Opengist {version}\n".encode("utf-8")),
        ):
            info = tarfile.TarInfo(name)
            info.size = len(content)
            info.mode = 0o644
            tf.addfile(info, io.BytesIO(content))


@unittest.skipUnless(os.name == "posix" and shutil.which("bash"), "Requires Linux Bash")
class OpengistInstallerTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls._fixture_temp = tempfile.TemporaryDirectory(dir="/var/tmp", prefix="af-opengist-fixtures-")
        cls.fixture_dir = Path(cls._fixture_temp.name)
        for ver in ("1.15.0", "1.16.0", "1.17.0"):
            for arch in ("linux-amd64", "linux-arm64"):
                build_opengist_tarball(
                    cls.fixture_dir / f"opengist{ver}-{arch}.tar.gz",
                    ver,
                )
        for arch in ("linux-armv6", "linux-armv7"):
            build_opengist_tarball(
                cls.fixture_dir / f"opengist1.16.0-{arch}.tar.gz",
                "1.16.0",
            )

    @classmethod
    def tearDownClass(cls):
        cls._fixture_temp.cleanup()

    def setUp(self):
        self.temp = tempfile.TemporaryDirectory(dir="/var/tmp", prefix="af-opengist-test-")
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)

        for rel in (
            "home",
            "mock-bin",
            "install",
            "opt",
            "etc/systemd/system",
            "var/lib",
            "var/log/aetherflow",
            "var/backups",
            "var/tmp",
        ):
            cur = self.root
            for part in Path(rel).parts:
                cur = cur / part
                cur.mkdir(exist_ok=True)
                cur.chmod(0o755)
        shutil.copytree(self.fixture_dir, self.root / "fixtures")

        packages_dir = self.root / "packages"
        stage_common_sh_into(packages_dir, root=ROOT)

        self.path_replacements = [
            ("/var/log/aetherflow/install-", f"{self.root}/var/log/aetherflow/install-"),
            ("/var/log/aetherflow/install.log", f"{self.root}/var/log/aetherflow/install.log"),
            ("/var/log/aetherflow/remove-", f"{self.root}/var/log/aetherflow/remove-"),
            ("/etc/systemd/system/", f"{self.root}/etc/systemd/system/"),
            ("/opt/", f"{self.root}/opt/"),
            ("/var/", f"{self.root}/var/"),
            ("/etc/", f"{self.root}/etc/"),
            ("/install", f"{self.root}/install"),
            ("/usr/local/bin/af-certbot-sync", f"{self.root}/usr/local/bin/af-certbot-sync"),
        ]

        for sh_file in [packages_dir / "common.sh", *(packages_dir / "lib").glob("*.sh")]:
            rebased = replace_paths_once(sh_file.read_text(encoding="utf-8"), self.path_replacements)
            sh_file.write_text(rebased, encoding="utf-8")

        common_path = packages_dir / "common.sh"
        common_src = common_path.read_text(encoding="utf-8")
        common_src += (
            f'\nexport PATH="{self.root}/mock-bin:$PATH"\n'
            'require_root() { :; }\n'
        )
        common_path.write_text(common_src, encoding="utf-8")

        # Install fast /bin/sh shims for hot mocks
        sh_shims = {
            "sleep": SH_SLEEP,
            "mountpoint": SH_MOUNTPOINT,
            "uname": SH_UNAME,
            "chown": SH_CHOWN.replace("__TEST_ROOT__", str(self.root)),
            "systemctl": SH_SYSTEMCTL.replace("__TEST_ROOT__", str(self.root)),
            "curl": SH_CURL.replace("__TEST_ROOT__", str(self.root)),
        }
        for name, body in sh_shims.items():
            p = self.root / "mock-bin" / name
            p.write_text(body, encoding="utf-8")
            p.chmod(0o755)

        rendered_mock = (
            MOCK_COMMAND
            .replace("__TEST_ROOT__", str(self.root))
            .replace("__HELPERS_DIR__", str(ROOT / "tests"))
        )
        mock_py = self.root / "mock-bin" / "mock_command.py"
        mock_py.write_text(rendered_mock, encoding="utf-8")
        mock_py.chmod(0o755)

        for cmd in (
            "apt-get",
            "dpkg",
            "getent",
            "groupdel",
            "id",
            "mysql",
            "mysqldump",
            "pg_dump",
            "psql",
            "runuser",
            "ufw",
            "useradd",
            "userdel",
        ):
            p = self.root / "mock-bin" / cmd
            p.write_text(rendered_mock, encoding="utf-8")
            p.chmod(0o755)

        self.proc_root = self.root / "proc"
        (self.proc_root / "net").mkdir(parents=True, exist_ok=True)
        tcp_header = "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n"
        (self.proc_root / "net/tcp").write_text(tcp_header, encoding="utf-8")
        (self.proc_root / "net/tcp6").write_text(tcp_header, encoding="utf-8")

        sync_proc_script = self.root / "mock-bin" / "sync_fake_proc.py"
        sync_proc_script.write_text(
            SYNC_FAKE_PROC.replace("__TEST_ROOT__", str(self.root)),
            encoding="utf-8",
        )
        sync_proc_script.chmod(0o755)

        self.app_dir = self.root / "opt/opengist"
        self.binary = self.app_dir / "opengist"
        self.version_file = self.app_dir / ".af-version"
        self.data_dir = self.root / "var/lib/opengist"
        self.db_file = self.data_dir / "opengist.db"
        self.config_dir = self.root / "etc/opengist"
        self.config_file = self.config_dir / "config.yml"
        self.unit_file = self.root / "etc/systemd/system/af-opengist.service"
        self.lock_file = self.root / "install/.opengist.lock"
        self.retained_file = self.root / "install/.opengist.retained"

        # Strict allowlisted hermetic environment (never **os.environ) with mock-bin first in PATH.
        self.base_env = {
            "PATH": f"{self.root}/mock-bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin",
            "HOME": str(self.root / "home"),
            "LANG": "C.UTF-8",
            "LC_ALL": "C.UTF-8",
            "TMPDIR": str(self.root / "var/tmp"),
            "TEST_ROOT": str(self.root),
            "AF_PROC_ROOT": str(self.proc_root),
            "LOCK_DIR": str(self.root / "install"),
            "AF_JOB_SCRATCH_ROOT": str(self.root / "var/tmp"),
            "AF_RECOVERY_ROOT": str(self.root / "var/backups/aetherflow-recovery"),
            "AF_CERTBOT_SYNC_BIN": str(self.root / "usr/local/bin/af-certbot-sync"),
            "AETHERFLOW_MASTER_CREDS_FILE": str(self.root / "var/lib/aetherflow/.master.creds"),
            "AF_OPENGIST_READINESS_ATTEMPTS": "2",
            "AETHERFLOW_SKIP_ENV_FILES": "1",
            "MASTER_USER": "afadmin",
            "MASTER_PASS": "Sup3rS3cretOpengistPass!",
        }

    def run_script(self, kind="install", **env_overrides):
        src_path = ROOT / f"packages/package/{kind}/{kind}package-opengist"
        rebased = replace_paths_once(src_path.read_text(encoding="utf-8"), self.path_replacements)
        dst_dir = self.root / f"packages/package/{kind}"
        dst_dir.mkdir(parents=True, exist_ok=True)
        dst_script = dst_dir / f"{kind}package-opengist"
        dst_script.write_text(rebased, encoding="utf-8")
        dst_script.chmod(0o755)
        env = dict(self.base_env)
        for k, v in env_overrides.items():
            if v is None:
                env.pop(k, None)
            else:
                env[k] = str(v)
        return subprocess.run(
            ["bash", str(dst_script)],
            env=env,
            capture_output=True,
            text=True,
            timeout=120,
        )

    def read_commands(self):
        p = self.root / "commands.jsonl"
        if not p.exists():
            return []
        return [json.loads(line) for line in p.read_text(encoding="utf-8").splitlines() if line.strip()]

    def read_seed_events(self):
        p = self.root / "seed-events.jsonl"
        if not p.exists():
            return []
        return [json.loads(line) for line in p.read_text(encoding="utf-8").splitlines() if line.strip()]

    def read_yaml_key(self, key: str) -> str:
        for line in self.config_file.read_text(encoding="utf-8").splitlines():
            stripped = line.strip()
            if not stripped or stripped.startswith("#"):
                continue
            if stripped.startswith(f"{key}:"):
                return stripped.split(":", 1)[1].strip().strip('"').strip("'")
        return ""

    def read_db_setting(self, key: str) -> str:
        conn = sqlite3.connect(str(self.db_file))
        try:
            row = conn.execute('SELECT "value" FROM admin_settings WHERE "key" = ?', (key,)).fetchone()
            return row[0] if row else ""
        finally:
            conn.close()

    def test_fresh_install_defaults_config_unit_checksum_admin_seed_and_secret_hygiene(self):
        res = self.run_script(
            "install",
            TEST_VERSION="1.16.0",
            AETHERFLOW_BASE_DOMAIN="example.org",
            OG_HTTP_PORT="9999",
            AF_DECOY_SECRET="ShouldNeverLeakToOpengist!",
        )
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)

        # Progress milestones 0..100 and effective admin username reported
        self.assertIn("[PROGRESS:10]", res.stdout)
        self.assertIn("[PROGRESS:45]", res.stdout)
        self.assertIn("[PROGRESS:90]", res.stdout)
        self.assertIn("[PROGRESS:100]", res.stdout)
        self.assertIn("admin user: afadmin", res.stdout)

        # git and python3-yaml runtime dependencies installed via apt-get
        apt_calls = [c["args"] for c in self.read_commands() if c["cmd"] == "apt-get" and "install" in c["args"]]
        self.assertTrue(any("git" in args for args in apt_calls), f"git missing from apt-get install: {apt_calls}")
        self.assertTrue(any("python3-yaml" in args for args in apt_calls), f"python3-yaml missing from apt-get install: {apt_calls}")

        # Binary, app dir mode (under umask 077), version receipt, and lock
        self.assertTrue(self.binary.is_file())
        self.assertEqual(self.app_dir.stat().st_mode & 0o777, 0o755)
        self.assertEqual(self.binary.stat().st_mode & 0o777, 0o755)
        self.assertEqual(self.version_file.read_text(encoding="utf-8"), "1.16.0\n")
        self.assertTrue(self.lock_file.is_file())
        self.assertFalse(self.retained_file.exists())

        # Config file permissions (root:opengist 0640) and canonical v1.16 settings
        self.assertTrue(self.config_file.is_file())
        self.assertEqual(self.config_file.stat().st_mode & 0o777, 0o640)
        chown_log = (self.root / "chown.log").read_text(encoding="utf-8")
        self.assertIn(f"-h root:opengist {self.config_dir} {self.config_file}", chown_log)
        self.assertEqual(self.read_yaml_key("log-level"), "info")
        self.assertEqual(self.read_yaml_key("opengist-home"), str(self.data_dir))
        self.assertEqual(self.read_yaml_key("http.host"), "127.0.0.1")
        self.assertEqual(self.read_yaml_key("http.port"), "8458")
        self.assertEqual(self.read_yaml_key("ssh.git-enabled"), "disabled")
        self.assertNotIn('"builtin" or "host"', self.config_file.read_text(encoding="utf-8"))
        self.assertEqual(self.read_yaml_key("external-url"), "https://opengist.example.org")

        secret_key = self.read_yaml_key("secret-key")
        self.assertEqual(len(secret_key.encode("utf-8")), 32)

        # Admin seeded via stdin with --admin under env -i, and disable-signup='1'
        seeds = self.read_seed_events()
        self.assertEqual(len(seeds), 1)
        self.assertEqual(seeds[0]["username"], "afadmin")
        self.assertTrue(seeds[0]["is_admin"])
        self.assertEqual(seeds[0]["password_len"], len("Sup3rS3cretOpengistPass!"))
        self.assertEqual(seeds[0]["home_env"], str(self.data_dir))
        self.assertNotIn("MASTER_PASS", seeds[0]["env_keys"])
        self.assertNotIn("AF_DECOY_SECRET", seeds[0]["env_keys"])
        self.assertNotIn("OG_HTTP_PORT", seeds[0]["env_keys"])
        self.assertTrue(set(seeds[0]["env_keys"]).issubset({"HOME", "LC_ALL", "PATH", "PWD"}))
        self.assertEqual(self.read_db_setting("disable-signup"), "1")
        self.assertEqual(self.db_file.stat().st_mode & 0o777, 0o600)

        # Neither secret-key nor admin password leaked anywhere (stdout, stderr, LOGFILE, argv)
        log_text = (self.root / "var/log/aetherflow/install-opengist.log").read_text(encoding="utf-8")
        cmds_text = (self.root / "commands.jsonl").read_text(encoding="utf-8")
        for blob in (res.stdout, res.stderr, log_text, cmds_text):
            self.assertNotIn(secret_key, blob)
            self.assertNotIn("Sup3rS3cretOpengistPass!", blob)

        # Systemd unit hardening directives
        unit = self.unit_file.read_text(encoding="utf-8")
        self.assertEqual(self.unit_file.stat().st_mode & 0o777, 0o644)
        for directive in (
            "User=opengist",
            "Group=opengist",
            f"Environment=HOME={self.data_dir}",
            f"ExecStart={self.binary} --config {self.config_file}",
            "UMask=0077",
            "NoNewPrivileges=yes",
            "ProtectSystem=strict",
            "ProtectHome=true",
            "PrivateTmp=yes",
            "ProtectKernelLogs=yes",
            "SystemCallArchitectures=native",
            "RestrictNamespaces=yes",
            "LockPersonality=yes",
            "RestrictSUIDSGID=yes",
            "CapabilityBoundingSet=",
            "AmbientCapabilities=",
            f"ReadWritePaths={self.data_dir}",
            f"ReadOnlyPaths={self.config_dir}",
        ):
            self.assertIn(directive, unit)

        # Readiness probed /healthcheck on 127.0.0.1:8458
        readiness = (self.root / "readiness.log").read_text(encoding="utf-8")
        self.assertIn("http://127.0.0.1:8458/healthcheck", readiness)

    def test_custom_port_bind_arm64_config_pass_and_allow_signup_override(self):
        res = self.run_script(
            "install",
            TEST_VERSION="1.16.0",
            TEST_ARCH="arm64",
            AF_APP_PORT="9458",
            AF_BIND_ADDRESS="127.0.0.2",
            AF_OPENGIST_ALLOW_DIRECT_BIND="1",
            AF_CONFIG_PASS="OverrideAdminPass#99",
            AF_OPENGIST_ALLOW_SIGNUP="true",
        )
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        self.assertIn("AF_OPENGIST_ALLOW_DIRECT_BIND=1", res.stderr)
        self.assertEqual(self.read_yaml_key("http.host"), "127.0.0.2")
        self.assertEqual(self.read_yaml_key("http.port"), "9458")
        self.assertEqual(self.read_yaml_key("external-url"), "")
        readiness = (self.root / "readiness.log").read_text(encoding="utf-8")
        self.assertIn("http://127.0.0.2:9458/healthcheck", readiness)

        seeds = self.read_seed_events()
        self.assertEqual(len(seeds), 1)
        self.assertEqual(seeds[0]["password_len"], len("OverrideAdminPass#99"))
        self.assertEqual(self.read_db_setting("disable-signup"), "0")
        self.assertIn("AF_OPENGIST_ALLOW_SIGNUP=true", res.stderr)

        # Override password must not appear in logfile or argv
        log_text = (self.root / "var/log/aetherflow/install-opengist.log").read_text(encoding="utf-8")
        cmds_text = (self.root / "commands.jsonl").read_text(encoding="utf-8")
        for blob in (res.stdout, res.stderr, log_text, cmds_text):
            self.assertNotIn("OverrideAdminPass#99", blob)

        # Verify arm64 tarball URL was requested
        urls = [c.get("url", "") for c in self.read_commands() if c["cmd"] == "curl"]
        self.assertTrue(any("opengist1.16.0-linux-arm64.tar.gz" in u for u in urls))

    def test_username_mapping_underscore_and_truncation(self):
        cases = [
            ("john_doe", "john-doe"),
            ("user_with_a_very_long_name_123", "user-with-a-very-long-na"),
            ("abcdefghijklmnopqrstuvw_123456", "abcdefghijklmnopqrstuvw"),
        ]
        for raw_user, expected_user in cases:
            with self.subTest(raw_user=raw_user):
                # Reset state between subtests
                self.run_script("remove", DELETE_DATA="true")
                for p in (self.root / "seed-events.jsonl", self.root / "commands.jsonl"):
                    p.unlink(missing_ok=True)
                res = self.run_script("install", MASTER_USER=raw_user)
                self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
                self.assertIn("[WARN]", res.stderr)
                self.assertIn(expected_user, res.stderr)
                self.assertIn(f"admin user: {expected_user}", res.stdout)
                seeds = self.read_seed_events()
                self.assertEqual(len(seeds), 1)
                self.assertEqual(seeds[0]["username"], expected_user)
                self.assertEqual(self.read_db_setting("disable-signup"), "1")

    def test_invalid_or_missing_credentials_fail_closed_unless_allow_signup(self):
        bad_cases = [
            {"MASTER_USER": "healthcheck"},
            {"MASTER_USER": "___"},
            {"MASTER_USER": None},
            {"MASTER_PASS": None},
        ]
        creds_file = self.root / "var/lib/aetherflow/.master.creds"
        for overrides in bad_cases:
            with self.subTest(mode="fail-closed", overrides=overrides):
                creds_file.unlink(missing_ok=True)
                res = self.run_script("install", **overrides)
                self.assertNotEqual(res.returncode, 0, f"Expected failure for {overrides}")
                self.assertIn("Cannot seed initial Opengist admin account", res.stderr)
                self.assertFalse(self.binary.exists())
                self.assertFalse(self.lock_file.exists())

        for overrides in bad_cases:
            with self.subTest(mode="allow-signup", overrides=overrides):
                self.run_script("remove", DELETE_DATA="true")
                creds_file.unlink(missing_ok=True)
                (self.root / "seed-events.jsonl").unlink(missing_ok=True)
                res = self.run_script("install", AF_OPENGIST_ALLOW_SIGNUP="true", **overrides)
                self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
                self.assertIn("[WARN]", res.stderr)
                self.assertIn("/-/register", res.stderr)
                self.assertIn("first registrant becomes admin", res.stderr)
                self.assertEqual(self.read_seed_events(), [])
                self.assertFalse(self.db_file.exists())
                self.assertTrue(self.lock_file.is_file())

    def test_create_user_already_exists_on_fresh_install_is_fatal(self):
        (self.root / ".mock-create-user-mode").write_text("already-exists\n", encoding="utf-8")
        res = self.run_script("install", TEST_VERSION="1.16.0")
        self.assertNotEqual(res.returncode, 0, "already exists on fresh install must be fatal")
        self.assertIn("already exists on a fresh install", res.stderr)
        self.assertFalse(self.lock_file.exists())
        self.assertFalse(self.binary.exists())
        self.assertFalse(self.config_file.exists())

    def test_post_seeding_verification_rejects_missing_admin_row(self):
        (self.root / ".mock-create-user-mode").write_text("no-admin-row\n", encoding="utf-8")
        res = self.run_script("install", TEST_VERSION="1.16.0")
        self.assertNotEqual(res.returncode, 0)
        self.assertIn("Post-seeding verification failed", res.stderr)
        self.assertFalse(self.lock_file.exists())

    def test_custom_port_retention_on_update_and_explicit_port_change(self):
        # Fresh install on custom port 9458
        res1 = self.run_script("install", TEST_VERSION="1.16.0", AF_APP_PORT="9458")
        self.assertEqual(res1.returncode, 0, res1.stdout + res1.stderr)
        self.assertEqual(self.read_yaml_key("http.port"), "9458")

        # Update WITHOUT AF_APP_PORT must keep 9458
        (self.root / "readiness.log").unlink(missing_ok=True)
        res2 = self.run_script(
            "install",
            TEST_VERSION="1.17.0",
            AF_PACKAGE_ACTION="update",
            AF_APP_PORT=None,
            AETHERFLOW_APP_PORT=None,
        )
        self.assertEqual(res2.returncode, 0, res2.stdout + res2.stderr)
        self.assertEqual(self.read_yaml_key("http.port"), "9458")
        readiness2 = (self.root / "readiness.log").read_text(encoding="utf-8")
        self.assertIn("http://127.0.0.1:9458/healthcheck", readiness2)
        self.assertNotIn(":8458/", readiness2)
        self.assertIn(":9458", res2.stdout)

        # Update WITH explicit different AF_APP_PORT must apply 9460
        (self.root / "readiness.log").unlink(missing_ok=True)
        res3 = self.run_script(
            "install",
            TEST_VERSION="1.17.0",
            AF_PACKAGE_ACTION="update",
            AF_APP_PORT="9460",
        )
        self.assertEqual(res3.returncode, 0, res3.stdout + res3.stderr)
        self.assertEqual(self.read_yaml_key("http.port"), "9460")
        readiness3 = (self.root / "readiness.log").read_text(encoding="utf-8")
        self.assertIn("http://127.0.0.1:9460/healthcheck", readiness3)
        self.assertIn(":9460", res3.stdout)

    def test_update_preserves_data_repos_secret_key_custom_config_and_scoped_backup(self):
        res1 = self.run_script(
            "install",
            TEST_VERSION="1.16.0",
            AETHERFLOW_BASE_DOMAIN="example.org",
        )
        self.assertEqual(res1.returncode, 0, res1.stdout + res1.stderr)

        orig_secret = self.read_yaml_key("secret-key")
        with self.config_file.open("a", encoding="utf-8") as fh:
            fh.write('\ncustom.name: "My Gist Server"\n')
        repos_dir = self.data_dir / "repos" / "afadmin"
        repos_dir.mkdir(parents=True, exist_ok=True)
        (repos_dir / "gist1.git").write_text("git-repo-marker", encoding="utf-8")
        # Operator explicitly re-enables signups in DB
        conn = sqlite3.connect(str(self.db_file))
        conn.execute('UPDATE admin_settings SET "value" = ? WHERE "key" = ?', ("0", "disable-signup"))
        conn.commit()
        conn.close()

        res2 = self.run_script(
            "install",
            TEST_VERSION="1.17.0",
            AF_PACKAGE_ACTION="update",
            AF_APP_PORT="8499",
            AETHERFLOW_BASE_DOMAIN="other.example.net",
        )
        self.assertEqual(res2.returncode, 0, res2.stdout + res2.stderr)

        self.assertEqual(self.version_file.read_text(encoding="utf-8"), "1.17.0\n")
        self.assertEqual(self.read_yaml_key("secret-key"), orig_secret)
        self.assertEqual(self.read_yaml_key("http.port"), "8499")
        self.assertEqual(self.read_yaml_key("external-url"), "https://opengist.example.org")
        self.assertIn('custom.name: "My Gist Server"', self.config_file.read_text(encoding="utf-8"))
        self.assertEqual(self.config_file.stat().st_mode & 0o777, 0o640)
        self.assertEqual((repos_dir / "gist1.git").read_text(encoding="utf-8"), "git-repo-marker")
        # Admin seeding did NOT re-run and operator's disable-signup=0 was preserved
        self.assertEqual(len(self.read_seed_events()), 1)
        self.assertEqual(self.read_db_setting("disable-signup"), "0")

        # Scoped backup snapshotted config.yml (stage_app_archive) and opengist.db + sidecars
        # (backup_configured_database), NOT repos/
        backups = sorted((self.root / "opt").glob("opengist.af-backup.*"))
        self.assertTrue(backups)
        latest_backup = backups[-1]
        recovery = json.loads((latest_backup / "recovery.json").read_text(encoding="utf-8"))
        self.assertIn(str(self.config_file), recovery["state_paths"])
        self.assertNotIn(str(self.data_dir), recovery["state_paths"])
        db_state_paths = (latest_backup / "database/state/paths").read_text(encoding="utf-8").splitlines()
        self.assertEqual(
            db_state_paths,
            [
                str(self.db_file),
                f"{self.db_file}-wal",
                f"{self.db_file}-shm",
                f"{self.db_file}-journal",
            ],
        )
        self.assertFalse(any(p.name == "gist1.git" for p in latest_backup.rglob("*")))

    def test_reinstall_preserves_data_and_secrets(self):
        res1 = self.run_script("install", TEST_VERSION="1.16.0")
        self.assertEqual(res1.returncode, 0, res1.stdout + res1.stderr)
        orig_secret = self.read_yaml_key("secret-key")
        (self.data_dir / "keep.txt").write_text("keep-me", encoding="utf-8")

        res2 = self.run_script(
            "install",
            TEST_VERSION="1.16.0",
            AF_PACKAGE_ACTION="reinstall",
            AF_UPDATE_CHANNEL="stable",
        )
        self.assertEqual(res2.returncode, 0, res2.stdout + res2.stderr)
        self.assertEqual(self.read_yaml_key("secret-key"), orig_secret)
        self.assertEqual((self.data_dir / "keep.txt").read_text(encoding="utf-8"), "keep-me")
        self.assertEqual(len(self.read_seed_events()), 1)
        self.assertTrue(self.lock_file.is_file())

    def test_non_default_db_uri_handled_explicitly(self):
        # 1. Pre-existing config with PostgreSQL db-uri on first install (no lock, no .af-version):
        #    MUST fail closed unless AF_OPENGIST_ALLOW_SIGNUP=true (otherwise /-/register is open).
        self.config_dir.mkdir(parents=True, exist_ok=True)
        self.config_file.write_text(
            'opengist-home: ' + str(self.data_dir) + '\n'
            'db-uri: "postgres://opengist:PgS3cretPass!@127.0.0.1:5432/opengist"\n'
            'http.host: "127.0.0.1"\n'
            'http.port: 8458\n'
            'ssh.git-enabled: disabled\n',
            encoding="utf-8",
        )
        res_pg_blocked = self.run_script("install", TEST_VERSION="1.16.0", MASTER_PASS=None)
        self.assertNotEqual(res_pg_blocked.returncode, 0, "First external DB install must fail closed")
        self.assertIn("AF_OPENGIST_ALLOW_SIGNUP=true", res_pg_blocked.stderr)
        self.assertIn("/-/register", res_pg_blocked.stderr)
        self.assertFalse(self.binary.exists())
        self.assertFalse(self.lock_file.exists())

        # 1b. With explicit AF_OPENGIST_ALLOW_SIGNUP=true, first external DB install warns,
        #     backs up external DB via pg_dump/psql without leaking password, and succeeds.
        res_pg = self.run_script(
            "install",
            TEST_VERSION="1.16.0",
            MASTER_PASS=None,
            AF_OPENGIST_ALLOW_SIGNUP="true",
        )
        self.assertEqual(res_pg.returncode, 0, res_pg.stdout + res_pg.stderr)
        self.assertIn("[WARN]", res_pg.stderr)
        self.assertIn("/-/register", res_pg.stderr)
        self.assertEqual(self.read_seed_events(), [])
        self.assertFalse(self.db_file.exists())
        self.assertIn("postgres://opengist:PgS3cretPass!@127.0.0.1:5432/opengist", self.config_file.read_text(encoding="utf-8"))
        # DB password must never leak to stdout, stderr, logfile, or command argv
        log_text = (self.root / "var/log/aetherflow/install-opengist.log").read_text(encoding="utf-8")
        cmds_text = (self.root / "commands.jsonl").read_text(encoding="utf-8")
        for blob in (res_pg.stdout, res_pg.stderr, log_text, cmds_text):
            self.assertNotIn("PgS3cretPass!", blob)
        pg_dump_calls = [c for c in self.read_commands() if c["cmd"] == "pg_dump"]
        self.assertTrue(pg_dump_calls, "Expected pg_dump backup call for external PostgreSQL")
        self.assertTrue(pg_dump_calls[0]["has_pgpassword"])

        # 2. Pre-existing config with custom SQLite db-uri and existing DB: skips seeding, retains custom.db
        self.run_script("remove", DELETE_DATA="true")
        self.config_dir.mkdir(parents=True, exist_ok=True)
        self.data_dir.mkdir(parents=True, exist_ok=True)
        custom_db = self.data_dir / "custom.db"
        custom_db.write_bytes(b"custom-sqlite-db-placeholder")
        self.config_file.write_text(
            f'opengist-home: {self.data_dir}\n'
            'db-uri: custom.db\n'
            'http.host: "127.0.0.1"\n'
            'http.port: 8458\n'
            'ssh.git-enabled: disabled\n',
            encoding="utf-8",
        )
        res_custom = self.run_script("install", TEST_VERSION="1.16.0")
        self.assertEqual(res_custom.returncode, 0, res_custom.stdout + res_custom.stderr)
        self.assertEqual(self.read_seed_events(), [])
        self.assertFalse(self.db_file.exists())
        self.assertTrue(custom_db.exists())

        # 3. Fresh install (no config.yml) with non-default OG_DB_URI in env: fails closed explicitly
        #    and NEVER leaks the DSN password to stdout, stderr, or LOGFILE.
        self.run_script("remove", DELETE_DATA="true")
        log_path = self.root / "var/log/aetherflow/install-opengist.log"
        log_path.unlink(missing_ok=True)
        res_env_db = self.run_script(
            "install",
            TEST_VERSION="1.16.0",
            OG_DB_URI="postgres://opengist:EnvSecretPass99!@127.0.0.1:5432/opengist",
        )
        self.assertNotEqual(res_env_db.returncode, 0)
        self.assertIn("Non-default OG_DB_URI", res_env_db.stderr)
        self.assertIn("postgres", res_env_db.stderr)
        self.assertFalse(self.lock_file.exists())
        log_text = log_path.read_text(encoding="utf-8") if log_path.exists() else ""
        for blob in (res_env_db.stdout, res_env_db.stderr, log_text):
            self.assertNotIn("EnvSecretPass99!", blob)

    def test_symlinked_data_subdir_rejected(self):
        outside_target = self.root / "outside-target"
        outside_target.mkdir(parents=True, exist_ok=True)
        self.data_dir.mkdir(parents=True, exist_ok=True)
        (self.data_dir / "repos").symlink_to(outside_target)

        res = self.run_script("install", TEST_VERSION="1.16.0")
        self.assertNotEqual(res.returncode, 0)
        self.assertIn("Refusing symlinked subdirectory", res.stderr)
        self.assertFalse(self.binary.exists())
        self.assertFalse(self.lock_file.exists())

    def test_downgrade_blocked_unless_explicitly_allowed(self):
        res1 = self.run_script("install", TEST_VERSION="1.17.0")
        self.assertEqual(res1.returncode, 0, res1.stdout + res1.stderr)

        res_blocked = self.run_script(
            "install",
            TEST_VERSION="1.16.0",
            AF_TARGET_VERSION="1.16.0",
        )
        self.assertNotEqual(res_blocked.returncode, 0)
        self.assertEqual(self.version_file.read_text(encoding="utf-8"), "1.17.0\n")

        res_allowed = self.run_script(
            "install",
            TEST_VERSION="1.16.0",
            AF_TARGET_VERSION="1.16.0",
            AF_ALLOW_DOWNGRADE="1",
        )
        self.assertEqual(res_allowed.returncode, 0, res_allowed.stdout + res_allowed.stderr)
        self.assertEqual(self.version_file.read_text(encoding="utf-8"), "1.16.0\n")

    def test_checksum_disagreement_missing_and_bad_json_fail_before_tarball_download(self):
        cases = [
            ("checksum-disagree", "SHA-256 mismatch between checksums.txt and GitHub release asset digest"),
            ("no-checksum", "No expected SHA-256 checksum available"),
            ("api-bad-json", "Failed to parse GitHub release metadata"),
        ]
        for mode, expected_msg in cases:
            with self.subTest(mode=mode):
                (self.root / "commands.jsonl").unlink(missing_ok=True)
                res = self.run_script("install", TEST_FAILURE=mode)
                self.assertNotEqual(res.returncode, 0, f"{mode} must fail closed")
                self.assertIn(expected_msg, res.stderr)
                # Verify NO tarball download was attempted
                curl_urls = [c.get("url", "") for c in self.read_commands() if c["cmd"] == "curl"]
                self.assertFalse(
                    any(u.endswith(".tar.gz") for u in curl_urls),
                    f"Tarball download should not happen for {mode}: {curl_urls}",
                )
                self.assertFalse(self.binary.exists())
                self.assertFalse(self.lock_file.exists())

    def test_checksum_mismatch_and_corrupt_tar_fail_closed_with_reason(self):
        for mode in ("checksum-mismatch", "corrupt-tar"):
            with self.subTest(mode=mode):
                res = self.run_script("install", TEST_FAILURE=mode)
                self.assertNotEqual(res.returncode, 0, f"{mode} must fail closed")
                self.assertIn("Verified download failed", res.stderr)
                self.assertFalse(self.binary.exists())
                self.assertFalse(self.lock_file.exists())

    def test_checksum_fallback_when_api_rate_limited_or_manifest_missing(self):
        res_no_api = self.run_script("install", TEST_FAILURE="api-unavailable")
        self.assertEqual(res_no_api.returncode, 0, res_no_api.stdout + res_no_api.stderr)
        self.assertTrue(self.lock_file.is_file())

        # Remove cleanly and test manifest-missing with GitHub API digest
        self.run_script("remove", DELETE_DATA="true")
        res_no_manifest = self.run_script("install", TEST_FAILURE="manifest-missing")
        self.assertEqual(res_no_manifest.returncode, 0, res_no_manifest.stdout + res_no_manifest.stderr)
        self.assertTrue(self.lock_file.is_file())

    def test_pinned_fallback_version_when_discovery_unavailable_and_opt_in_set(self):
        res = self.run_script(
            "install",
            TEST_FAILURE="discovery-fail",
            AF_ALLOW_RELEASE_FALLBACK="1",
        )
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        self.assertEqual(self.version_file.read_text(encoding="utf-8"), "1.16.0\n")
        self.assertTrue(self.lock_file.is_file())

    def test_restart_failure_rolls_back_fresh_and_update(self):
        # 1. Fresh install restart failure rolls back completely, including purging created opengist user
        res_fresh = self.run_script("install", TEST_VERSION="1.16.0", TEST_FAILURE="restart")
        self.assertNotEqual(res_fresh.returncode, 0)
        self.assertFalse(self.lock_file.exists())
        self.assertFalse(self.app_dir.exists())
        self.assertFalse(self.config_file.exists())
        self.assertFalse(self.unit_file.exists())
        self.assertFalse(self.db_file.exists())
        state_fresh = json.loads((self.root / ".mock-state.json").read_text(encoding="utf-8"))
        self.assertNotIn("opengist", state_fresh.get("users", []))
        self.assertEqual(state_fresh.get("purged_user"), "opengist")
        self.assertEqual(list((self.root / "var/tmp").glob("opengist-*")), [])

        # 2. Update restart failure rolls back to previous version, keeps opengist user, and restarts it
        res1 = self.run_script("install", TEST_VERSION="1.16.0")
        self.assertEqual(res1.returncode, 0, res1.stdout + res1.stderr)
        prev_cfg = self.config_file.read_text(encoding="utf-8")
        prev_bin = self.binary.read_bytes()

        (self.root / ".fail-restart-once").touch()
        res_upd = self.run_script(
            "install",
            TEST_VERSION="1.17.0",
            AF_PACKAGE_ACTION="update",
            AF_APP_PORT="8499",
        )
        self.assertNotEqual(res_upd.returncode, 0)
        self.assertEqual(self.version_file.read_text(encoding="utf-8"), "1.16.0\n")
        self.assertEqual(self.binary.read_bytes(), prev_bin)
        self.assertEqual(self.config_file.read_text(encoding="utf-8"), prev_cfg)
        self.assertTrue((self.root / ".svc-af-opengist.running").exists())
        state_upd = json.loads((self.root / ".mock-state.json").read_text(encoding="utf-8"))
        self.assertIn("opengist", state_upd.get("users", []))
        self.assertEqual(list((self.root / "var/tmp").glob("opengist-*")), [])

    def test_readiness_failure_on_fresh_install_rolls_back_with_no_lock(self):
        res = self.run_script("install", TEST_FAILURE="readiness")
        self.assertNotEqual(res.returncode, 0)
        self.assertFalse(self.lock_file.exists())
        self.assertFalse(self.app_dir.exists())
        self.assertFalse(self.config_file.exists())
        self.assertFalse(self.unit_file.exists())
        self.assertFalse(self.db_file.exists())
        state = json.loads((self.root / ".mock-state.json").read_text(encoding="utf-8"))
        self.assertNotIn("opengist", state.get("users", []))
        self.assertEqual(state.get("purged_user"), "opengist")
        self.assertEqual(list((self.root / "var/tmp").glob("opengist-*")), [])
        # Explicit attempts=2 should cap readiness probes to 2
        probes = [l for l in (self.root / "readiness.log").read_text(encoding="utf-8").splitlines() if l.strip()]
        self.assertEqual(len(probes), 2)

    def test_readiness_failure_on_update_rolls_back_to_previous_version(self):
        res1 = self.run_script("install", TEST_VERSION="1.16.0")
        self.assertEqual(res1.returncode, 0, res1.stdout + res1.stderr)
        prev_cfg = self.config_file.read_text(encoding="utf-8")
        prev_unit = self.unit_file.read_text(encoding="utf-8")
        prev_bin = self.binary.read_bytes()
        (self.data_dir / "repo-marker.txt").write_text("pre-update-gist", encoding="utf-8")

        res2 = self.run_script(
            "install",
            TEST_VERSION="1.17.0",
            AF_PACKAGE_ACTION="update",
            AF_APP_PORT="8499",
            TEST_FAILURE="readiness",
        )
        self.assertNotEqual(res2.returncode, 0)
        readiness = (self.root / "readiness.log").read_text(encoding="utf-8")
        self.assertIn("http://127.0.0.1:8499/healthcheck", readiness)
        self.assertEqual(self.version_file.read_text(encoding="utf-8"), "1.16.0\n")
        self.assertEqual(self.binary.read_bytes(), prev_bin)
        self.assertEqual(self.config_file.read_text(encoding="utf-8"), prev_cfg)
        self.assertEqual(self.unit_file.read_text(encoding="utf-8"), prev_unit)
        self.assertEqual((self.data_dir / "repo-marker.txt").read_text(encoding="utf-8"), "pre-update-gist")
        self.assertTrue((self.root / ".svc-af-opengist.running").exists())

    def test_retained_uninstall_closes_firewall_and_explicit_delete_data_purge(self):
        res_inst = self.run_script("install", TEST_VERSION="1.16.0")
        self.assertEqual(res_inst.returncode, 0, res_inst.stdout + res_inst.stderr)
        res_upd = self.run_script("install", TEST_VERSION="1.17.0", AF_PACKAGE_ACTION="update")
        self.assertEqual(res_upd.returncode, 0, res_upd.stdout + res_upd.stderr)
        self.assertTrue(list((self.root / "opt").glob("opengist.af-backup.*")))

        extra_backup = self.root / "var/backups/aetherflow-opengist.test"
        extra_backup.mkdir(parents=True, exist_ok=True)
        saved_cfg = self.config_file.read_text(encoding="utf-8")
        (self.data_dir / "gist-data.txt").write_text("keep-across-uninstall", encoding="utf-8")

        # Activate mock UFW with AetherFlow: opengist rules (e.g. operator-opened SSH port)
        (self.root / ".ufw-active").touch()

        # 1. Retained uninstall (default DELETE_DATA!=true) closes opengist firewall rules
        res_rm = self.run_script("remove")
        self.assertEqual(res_rm.returncode, 0, res_rm.stdout + res_rm.stderr)
        self.assertFalse(self.app_dir.exists())
        self.assertFalse(self.unit_file.exists())
        self.assertFalse(self.lock_file.exists())
        self.assertTrue(self.retained_file.is_file())
        self.assertEqual(self.config_file.read_text(encoding="utf-8"), saved_cfg)
        self.assertEqual((self.data_dir / "gist-data.txt").read_text(encoding="utf-8"), "keep-across-uninstall")
        self.assertTrue(list((self.root / "opt").glob("opengist.af-backup.*")))
        self.assertTrue(extra_backup.exists())
        state = json.loads((self.root / ".mock-state.json").read_text(encoding="utf-8"))
        self.assertIn("opengist", state.get("users", []))
        deleted_rules = (self.root / "ufw-deleted.log").read_text(encoding="utf-8").splitlines()
        self.assertEqual(deleted_rules, ["3", "2"])

        # 2. Explicit DELETE_DATA=true purge
        res_purge = self.run_script("remove", DELETE_DATA="true")
        self.assertEqual(res_purge.returncode, 0, res_purge.stdout + res_purge.stderr)
        self.assertFalse(self.data_dir.exists())
        self.assertFalse(self.config_dir.exists())
        self.assertFalse(self.lock_file.exists())
        self.assertFalse(self.retained_file.exists())
        self.assertFalse(list((self.root / "opt").glob("opengist.af-backup.*")))
        self.assertFalse(extra_backup.exists())
        state = json.loads((self.root / ".mock-state.json").read_text(encoding="utf-8"))
        self.assertEqual(state.get("purged_user"), "opengist")
        self.assertEqual(state.get("purged_group"), "opengist")

    def test_invalid_inputs_rejected_before_mutation(self):
        for bad_port in ("80", "65536", "8458;id", "abc"):
            with self.subTest(port=bad_port):
                res = self.run_script("install", AF_APP_PORT=bad_port)
                self.assertNotEqual(res.returncode, 0)
                self.assertIn("AF_APP_PORT must be between 1024 and 65535", res.stderr)
                self.assertFalse((self.root / "commands.jsonl").exists())

        res_bind = self.run_script("install", AF_BIND_ADDRESS="127.0.0.1;rm -rf /")
        self.assertNotEqual(res_bind.returncode, 0)
        self.assertIn("Invalid AF_BIND_ADDRESS", res_bind.stderr)
        self.assertFalse((self.root / "commands.jsonl").exists())

        res_act = self.run_script("install", AF_PACKAGE_ACTION="explode")
        self.assertNotEqual(res_act.returncode, 0)
        self.assertIn("Unsupported AF_PACKAGE_ACTION", res_act.stderr)
        self.assertFalse((self.root / "commands.jsonl").exists())

        res_att = self.run_script("install", AF_OPENGIST_READINESS_ATTEMPTS="0")
        self.assertNotEqual(res_att.returncode, 0)
        self.assertIn("AF_OPENGIST_READINESS_ATTEMPTS", res_att.stderr)
        self.assertFalse((self.root / "commands.jsonl").exists())

        res_signup = self.run_script("install", AF_OPENGIST_ALLOW_SIGNUP="maybe")
        self.assertNotEqual(res_signup.returncode, 0)
        self.assertIn("Invalid AF_OPENGIST_ALLOW_SIGNUP", res_signup.stderr)
        self.assertFalse((self.root / "commands.jsonl").exists())

        res_arch = self.run_script("install", TEST_ARCH="riscv64")
        self.assertNotEqual(res_arch.returncode, 0)
        self.assertIn("Unsupported architecture", res_arch.stderr)
        self.assertFalse(self.lock_file.exists())

    def test_existing_config_with_missing_sqlite_db_seeds_configured_path(self):
        # 1. Retained config.yml present, default /var/lib/opengist deleted -> reinstall MUST seed & lock signup
        self.config_dir.mkdir(parents=True, exist_ok=True)
        self.config_file.write_text(
            f'opengist-home: {self.data_dir}\n'
            'db-uri: opengist.db\n'
            'secret-key: "0123456789abcdef0123456789abcdef"\n'
            'http.host: "127.0.0.1"\n'
            'http.port: 8458\n'
            'ssh.git-enabled: disabled\n',
            encoding="utf-8",
        )
        # Missing credentials must fail closed even when config.yml already exists
        creds_file = self.root / "var/lib/aetherflow/.master.creds"
        creds_file.unlink(missing_ok=True)
        res_nocreds = self.run_script("install", TEST_VERSION="1.16.0", MASTER_PASS=None)
        self.assertNotEqual(res_nocreds.returncode, 0)
        self.assertIn("Cannot seed initial Opengist admin account", res_nocreds.stderr)
        self.assertFalse(self.db_file.exists())

        # With valid credentials, seeds opengist.db, locks disable-signup=1, and preserves existing secret-key
        creds_file.unlink(missing_ok=True)
        res_def = self.run_script("install", TEST_VERSION="1.16.0")
        self.assertEqual(res_def.returncode, 0, res_def.stdout + res_def.stderr)
        self.assertEqual(self.read_yaml_key("secret-key"), "0123456789abcdef0123456789abcdef")
        self.assertTrue(self.db_file.is_file())
        self.assertEqual(self.read_db_setting("disable-signup"), "1")
        seeds = self.read_seed_events()
        self.assertEqual(len(seeds), 1)
        self.assertEqual(seeds[0]["db_path"], str(self.db_file))

        # 2. Pre-provisioned config.yml with custom relative db-uri: custom.db (missing) -> seeds custom.db
        self.run_script("remove", DELETE_DATA="true")
        (self.root / "seed-events.jsonl").unlink(missing_ok=True)
        self.config_dir.mkdir(parents=True, exist_ok=True)
        custom_db = self.data_dir / "custom.db"
        self.config_file.write_text(
            f'opengist-home: {self.data_dir}\n'
            'db-uri: custom.db\n'
            'http.host: "127.0.0.1"\n'
            'http.port: 8458\n'
            'ssh.git-enabled: disabled\n',
            encoding="utf-8",
        )
        res_custom = self.run_script("install", TEST_VERSION="1.16.0")
        self.assertEqual(res_custom.returncode, 0, res_custom.stdout + res_custom.stderr)
        self.assertTrue(custom_db.is_file())
        self.assertFalse(self.db_file.exists())
        conn = sqlite3.connect(str(custom_db))
        try:
            row = conn.execute('SELECT "value" FROM admin_settings WHERE "key" = ?', ("disable-signup",)).fetchone()
            self.assertEqual(row[0], "1")
        finally:
            conn.close()
        seeds2 = self.read_seed_events()
        self.assertEqual(len(seeds2), 1)
        self.assertEqual(seeds2[0]["db_path"], str(custom_db))

        # 3. Pre-provisioned config.yml with file:///... SQLite path outside /var/lib/opengist -> seeds it
        self.run_script("remove", DELETE_DATA="true")
        (self.root / "seed-events.jsonl").unlink(missing_ok=True)
        ext_db_dir = self.root / "srv/opengist-db"
        ext_db = ext_db_dir / "alt.db"
        self.config_dir.mkdir(parents=True, exist_ok=True)
        self.config_file.write_text(
            f'opengist-home: {self.data_dir}\n'
            f'db-uri: "file://{ext_db}"\n'
            'http.host: "127.0.0.1"\n'
            'http.port: 8458\n'
            'ssh.git-enabled: disabled\n',
            encoding="utf-8",
        )
        res_file_uri = self.run_script("install", TEST_VERSION="1.16.0")
        self.assertEqual(res_file_uri.returncode, 0, res_file_uri.stdout + res_file_uri.stderr)
        self.assertTrue(ext_db.is_file())
        self.assertIn(str(ext_db_dir), self.unit_file.read_text(encoding="utf-8"))
        seeds3 = self.read_seed_events()
        self.assertEqual(len(seeds3), 1)
        self.assertEqual(seeds3[0]["db_path"], str(ext_db))

    def test_external_db_update_backup_failure_and_rollback_restore(self):
        # Install initial Opengist backed by external PostgreSQL (explicit opt-in for first install)
        self.config_dir.mkdir(parents=True, exist_ok=True)
        self.config_file.write_text(
            f'opengist-home: {self.data_dir}\n'
            'db-uri: "postgres://oguser:Sup3rPgPass!@127.0.0.1:5432/opengist_prod?sslmode=require"\n'
            'http.host: "127.0.0.1"\n'
            'http.port: 8458\n'
            'ssh.git-enabled: disabled\n',
            encoding="utf-8",
        )
        res1 = self.run_script(
            "install",
            TEST_VERSION="1.16.0",
            AF_OPENGIST_ALLOW_SIGNUP="true",
        )
        self.assertEqual(res1.returncode, 0, res1.stdout + res1.stderr)
        prev_bin = self.binary.read_bytes()

        # 1. Update when pg_dump fails -> aborts cleanly, rolls back binary, does NOT leak password
        (self.root / "commands.jsonl").unlink(missing_ok=True)
        res_fail_bak = self.run_script(
            "install",
            TEST_VERSION="1.17.0",
            AF_PACKAGE_ACTION="update",
            TEST_FAILURE="db-backup-fail",
        )
        self.assertNotEqual(res_fail_bak.returncode, 0)
        self.assertIn("Cannot back up configured Opengist postgres database", res_fail_bak.stderr)
        self.assertEqual(self.version_file.read_text(encoding="utf-8"), "1.16.0\n")
        self.assertEqual(self.binary.read_bytes(), prev_bin)
        self.assertNotIn("Sup3rPgPass!", res_fail_bak.stderr + res_fail_bak.stdout)

        # 2. Update when backup succeeds but readiness fails -> restore_configured_database runs psql restore
        (self.root / "commands.jsonl").unlink(missing_ok=True)
        (self.root / "db-restore.log").unlink(missing_ok=True)
        res_fail_ready = self.run_script(
            "install",
            TEST_VERSION="1.17.0",
            AF_PACKAGE_ACTION="update",
            TEST_FAILURE="readiness",
        )
        self.assertNotEqual(res_fail_ready.returncode, 0)
        self.assertEqual(self.version_file.read_text(encoding="utf-8"), "1.16.0\n")
        self.assertEqual(self.binary.read_bytes(), prev_bin)
        self.assertTrue((self.root / "db-restore.log").is_file(), "Expected psql restore on rollback")
        self.assertIn("postgres-restore", (self.root / "db-restore.log").read_text(encoding="utf-8"))

        # 3. Healthy PostgreSQL update succeeds with PGSSLMODE=require and no password leak
        (self.root / "commands.jsonl").unlink(missing_ok=True)
        res_ok = self.run_script(
            "install",
            TEST_VERSION="1.17.0",
            AF_PACKAGE_ACTION="update",
        )
        self.assertEqual(res_ok.returncode, 0, res_ok.stdout + res_ok.stderr)
        self.assertEqual(self.version_file.read_text(encoding="utf-8"), "1.17.0\n")
        pg_calls = [c for c in self.read_commands() if c["cmd"] == "pg_dump"]
        self.assertTrue(pg_calls)
        self.assertEqual(pg_calls[0]["pgsslmode"], "require")
        log_text = (self.root / "var/log/aetherflow/install-opengist.log").read_text(encoding="utf-8")
        cmds_text = (self.root / "commands.jsonl").read_text(encoding="utf-8")
        for blob in (res_ok.stdout, res_ok.stderr, log_text, cmds_text):
            self.assertNotIn("Sup3rPgPass!", blob)

        # 4. External MySQL update backs up via mysqldump and aborts on failure
        self.config_file.write_text(
            f'opengist-home: {self.data_dir}\n'
            'db-uri: "mysql://oguser:MyS3cretPw!@127.0.0.1:3306/opengist_mysql"\n'
            'http.host: "127.0.0.1"\n'
            'http.port: 8458\n'
            'ssh.git-enabled: disabled\n',
            encoding="utf-8",
        )
        res_my_fail = self.run_script(
            "install",
            TEST_VERSION="1.17.0",
            AF_PACKAGE_ACTION="reinstall",
            TEST_FAILURE="db-backup-fail",
        )
        self.assertNotEqual(res_my_fail.returncode, 0)
        self.assertIn("Cannot back up configured Opengist mysql database", res_my_fail.stderr)
        self.assertNotIn("MyS3cretPw!", res_my_fail.stderr + res_my_fail.stdout)

        (self.root / "commands.jsonl").unlink(missing_ok=True)
        res_my_ok = self.run_script(
            "install",
            TEST_VERSION="1.17.0",
            AF_PACKAGE_ACTION="reinstall",
        )
        self.assertEqual(res_my_ok.returncode, 0, res_my_ok.stdout + res_my_ok.stderr)
        my_calls = [c for c in self.read_commands() if c["cmd"] == "mysqldump"]
        self.assertTrue(my_calls)
        self.assertTrue(my_calls[0]["has_mysql_pwd"])
        self.assertNotIn("MyS3cretPw!", (self.root / "commands.jsonl").read_text(encoding="utf-8"))

    def test_retained_config_backfills_missing_host_and_ssh_and_rewrites_wildcard_host(self):
        # 1. Retained config missing http.host, http.port, and ssh.git-enabled -> all three written safely
        self.config_dir.mkdir(parents=True, exist_ok=True)
        self.config_file.write_text(
            f'opengist-home: {self.data_dir}\n'
            'db-uri: opengist.db\n',
            encoding="utf-8",
        )
        res1 = self.run_script("install", TEST_VERSION="1.16.0")
        self.assertEqual(res1.returncode, 0, res1.stdout + res1.stderr)
        self.assertEqual(self.read_yaml_key("http.host"), "127.0.0.1")
        self.assertEqual(self.read_yaml_key("http.port"), "8458")
        self.assertEqual(self.read_yaml_key("ssh.git-enabled"), "disabled")

        # 2. Wildcard http.host values (all IPv4/IPv6/mapped unspecified spellings) rewritten to 127.0.0.1 with print_warn
        for raw_host in (
            '"0.0.0.0"',
            '"::"',
            '"::0"',
            '"0:0:0:0:0:0:0:0"',
            '"[::0]"',
            '"::ffff:0.0.0.0"',
            '"[::ffff:0.0.0.0]"',
            '"*"',
            '""',
        ):
            with self.subTest(wildcard=raw_host):
                self.config_file.write_text(
                    f'opengist-home: {self.data_dir}\n'
                    'db-uri: opengist.db\n'
                    f'http.host: {raw_host}\n'
                    'http.port: 8458\n'
                    'ssh.git-enabled: builtin\n',
                    encoding="utf-8",
                )
                res_wc = self.run_script("install", TEST_VERSION="1.16.0", AF_PACKAGE_ACTION="reinstall")
                self.assertEqual(res_wc.returncode, 0, res_wc.stdout + res_wc.stderr)
                self.assertIn("[WARN]", res_wc.stderr)
                self.assertIn("Rewriting wildcard Opengist http.host", res_wc.stderr)
                self.assertEqual(self.read_yaml_key("http.host"), "127.0.0.1")
                # Operator's explicit ssh.git-enabled: builtin must be preserved
                self.assertEqual(self.read_yaml_key("ssh.git-enabled"), "builtin")

        # 3. Explicit AF_BIND_ADDRESS overrides missing or wildcard http.host without rewriting to 127.0.0.1
        self.config_file.write_text(
            f'opengist-home: {self.data_dir}\n'
            'db-uri: opengist.db\n'
            'http.port: 8458\n',
            encoding="utf-8",
        )
        res_exp = self.run_script(
            "install",
            TEST_VERSION="1.16.0",
            AF_PACKAGE_ACTION="reinstall",
            AF_BIND_ADDRESS="0.0.0.0",
        )
        self.assertEqual(res_exp.returncode, 0, res_exp.stdout + res_exp.stderr)
        self.assertEqual(self.read_yaml_key("http.host"), "0.0.0.0")
        self.assertEqual(self.read_yaml_key("ssh.git-enabled"), "disabled")

    def test_opengist_home_validation_rejects_unsafe_and_accepts_dedicated_dir(self):
        self.config_dir.mkdir(parents=True, exist_ok=True)
        unsafe_homes = [
            "/",
            "/var",
            "/var/lib",
            f"{self.root}/var/lib",
            "/srv",
            "/data",
            f"{self.root}/data",
            "/etc",
            "/etc/opengist-bad",
            "/usr/local/opengist",
            "/root/opengist",
            "/tmp/opengist",
            "/home/alice",
            "/opengist",
            "/opt/AetherFlow",
            f"{self.root}/opt/AetherFlow",
            "/var/lib/aetherflow",
            f"{self.root}/var/lib/aetherflow",
            "/install/og",
            f"{self.root}/install/og",
            "/var/lib/postgresql",
            f"{self.root}/var/lib/postgresql",
            f"{self.root}/var/tmp/opengist",
            f"{self.root}/var/log/opengist",
            f"{self.root}/srv/my opengist",
        ]
        for bad_home in unsafe_homes:
            with self.subTest(opengist_home=bad_home):
                self.config_file.write_text(
                    f'opengist-home: "{bad_home}"\n'
                    'db-uri: opengist.db\n'
                    'http.host: "127.0.0.1"\n'
                    'http.port: 8458\n'
                    'ssh.git-enabled: disabled\n',
                    encoding="utf-8",
                )
                res = self.run_script("install", TEST_VERSION="1.16.0")
                self.assertNotEqual(res.returncode, 0, f"Expected rejection for opengist-home={bad_home!r}")
                self.assertIn("Failed to parse or validate existing Opengist configuration", res.stderr)
                self.assertFalse(self.binary.exists())

        # Disallowed SQLite file:// parent directories (e.g. /var/lib/mysql) must also be rejected
        for bad_db_uri in (
            "file:///var/lib/mysql/og.db",
            f"file://{self.root}/var/lib/mysql/og.db",
            f"file://{self.root}/opt/AetherFlow/og.db",
            f"file://{self.root}/install/og/og.db",
        ):
            with self.subTest(bad_db_uri=bad_db_uri):
                self.config_file.write_text(
                    f'opengist-home: {self.data_dir}\n'
                    f'db-uri: "{bad_db_uri}"\n'
                    'http.host: "127.0.0.1"\n'
                    'http.port: 8458\n'
                    'ssh.git-enabled: disabled\n',
                    encoding="utf-8",
                )
                res = self.run_script("install", TEST_VERSION="1.16.0")
                self.assertNotEqual(res.returncode, 0, f"Expected rejection for db-uri={bad_db_uri!r}")
                self.assertIn("Failed to parse or validate existing Opengist configuration", res.stderr)
                self.assertFalse(self.binary.exists())

        # Valid dedicated allowlisted directories (/srv/*, /data/*, /var/lib/opengist*) succeed
        for label, custom_home in (
            ("srv", self.root / "srv/opengist-custom"),
            ("data", self.root / "data/opengist-store"),
            ("var-lib-opengist-alt", self.root / "var/lib/opengist-alt"),
        ):
            with self.subTest(allowed=label):
                self.run_script("remove", DELETE_DATA="true")
                self.config_dir.mkdir(parents=True, exist_ok=True)
                self.config_file.write_text(
                    f'opengist-home: {custom_home}\n'
                    'db-uri: opengist.db\n'
                    'http.host: "127.0.0.1"\n'
                    'http.port: 8458\n'
                    'ssh.git-enabled: disabled\n',
                    encoding="utf-8",
                )
                res_ok = self.run_script("install", TEST_VERSION="1.16.0")
                self.assertEqual(res_ok.returncode, 0, res_ok.stdout + res_ok.stderr)
                self.assertTrue((custom_home / "opengist.db").is_file())
                self.assertIn(f"ReadWritePaths={self.data_dir} {custom_home}", self.unit_file.read_text(encoding="utf-8"))

    def test_missing_config_with_existing_db_fails_closed_unless_regenerate_secret(self):
        # Fresh install creates both config.yml and opengist.db
        res1 = self.run_script("install", TEST_VERSION="1.16.0")
        self.assertEqual(res1.returncode, 0, res1.stdout + res1.stderr)
        orig_secret = self.read_yaml_key("secret-key")
        self.assertEqual(len(self.read_seed_events()), 1)

        # Delete config.yml while keeping opengist.db
        self.config_file.unlink()

        # Re-run without AF_OPENGIST_REGENERATE_SECRET -> fails closed explaining TOTP/MFA lockout
        res_blocked = self.run_script("install", TEST_VERSION="1.16.0", AF_PACKAGE_ACTION="reinstall")
        self.assertNotEqual(res_blocked.returncode, 0)
        self.assertIn("TOTP/MFA", res_blocked.stderr)
        self.assertIn("AF_OPENGIST_REGENERATE_SECRET=1", res_blocked.stderr)
        self.assertFalse(self.config_file.exists())

        # Re-run with AF_OPENGIST_REGENERATE_SECRET=1 -> warns, regenerates 32-byte secret-key, does NOT re-seed
        res_optin = self.run_script(
            "install",
            TEST_VERSION="1.16.0",
            AF_PACKAGE_ACTION="reinstall",
            AF_OPENGIST_REGENERATE_SECRET="1",
        )
        self.assertEqual(res_optin.returncode, 0, res_optin.stdout + res_optin.stderr)
        self.assertIn("[WARN]", res_optin.stderr)
        self.assertIn("TOTP/MFA", res_optin.stderr)
        new_secret = self.read_yaml_key("secret-key")
        self.assertEqual(len(new_secret.encode("utf-8")), 32)
        self.assertNotEqual(new_secret, orig_secret)
        self.assertEqual(len(self.read_seed_events()), 1)

    def test_remover_propagates_firewall_close_failure(self):
        res_inst = self.run_script("install", TEST_VERSION="1.16.0")
        self.assertEqual(res_inst.returncode, 0, res_inst.stdout + res_inst.stderr)
        (self.root / ".ufw-active").touch()

        res_rm = self.run_script("remove", TEST_FAILURE="ufw-delete-fail")
        self.assertNotEqual(res_rm.returncode, 0, "Remover must propagate af_firewall_close_package failure")

    def test_config_parser_upstream_edge_cases(self):
        self.config_dir.mkdir(parents=True, exist_ok=True)

        # 1. Schemeless absolute db-uri rejected explicitly
        self.config_file.write_text(
            f'opengist-home: {self.data_dir}\n'
            'db-uri: /srv/opengist/custom.db\n',
            encoding="utf-8",
        )
        res_abs = self.run_script("install", TEST_VERSION="1.16.0")
        self.assertNotEqual(res_abs.returncode, 0)
        self.assertIn("Schemeless absolute db-uri", res_abs.stderr)

        # 2. Missing opengist-home rejected explicitly
        self.config_file.write_text(
            'db-uri: opengist.db\n'
            'http.host: "127.0.0.1"\n'
            'http.port: 8458\n',
            encoding="utf-8",
        )
        res_nohome = self.run_script("install", TEST_VERSION="1.16.0")
        self.assertNotEqual(res_nohome.returncode, 0)
        self.assertIn("Missing or empty 'opengist-home'", res_nohome.stderr)

        # 3. Deprecated db-filename without explicit empty db-uri rejected explicitly
        self.config_file.write_text(
            f'opengist-home: {self.data_dir}\n'
            'db-filename: legacy.db\n',
            encoding="utf-8",
        )
        res_dbfn = self.run_script("install", TEST_VERSION="1.16.0")
        self.assertNotEqual(res_dbfn.returncode, 0)
        self.assertIn("Deprecated 'db-filename'", res_dbfn.stderr)

        # 4. Explicit db-uri: "" + db-filename: legacy.db mirrors upstream and seeds legacy.db
        self.config_file.write_text(
            f'opengist-home: {self.data_dir}\n'
            'db-uri: ""\n'
            'db-filename: legacy.db\n'
            'http.host: "127.0.0.1"\n'
            'http.port: 8458\n'
            'ssh.git-enabled: disabled\n',
            encoding="utf-8",
        )
        res_legacy_ok = self.run_script("install", TEST_VERSION="1.16.0")
        self.assertEqual(res_legacy_ok.returncode, 0, res_legacy_ok.stdout + res_legacy_ok.stderr)
        self.assertTrue((self.data_dir / "legacy.db").is_file())
        self.assertFalse(self.db_file.exists())

    def test_minimum_version_below_1_16_0_rejected_up_front(self):
        for old_ver in ("1.15.9", "1.15.0", "v1.14.0", "1.16.0-rc1", "0.9.5"):
            with self.subTest(version=old_ver):
                (self.root / "commands.jsonl").unlink(missing_ok=True)
                res = self.run_script("install", AF_TARGET_VERSION=old_ver)
                self.assertNotEqual(res.returncode, 0, f"Version {old_ver} must be rejected")
                self.assertIn("1.16.0", res.stderr)
                self.assertFalse((self.root / "commands.jsonl").exists())
                self.assertFalse(self.binary.exists())
                self.assertFalse(self.lock_file.exists())

    def _run_installer_yaml_mode(self, parser_mode: str, **env_overrides):
        src = (ROOT / "packages/package/install/installpackage-opengist").read_text(encoding="utf-8")
        if parser_mode == "line-fallback":
            # Simulate python3-yaml absent during preflight (before apt-get install python3-yaml),
            # while allowing the post-write --require-pyyaml verification to use PyYAML.
            src = src.replace(
                "    import yaml as _yaml",
                "    if not require_pyyaml:\n        raise ImportError('forced pre-apt fallback')\n    import yaml as _yaml",
            )
        elif parser_mode == "no-pyyaml-anywhere":
            src = src.replace("    import yaml as _yaml", "    raise ImportError('forced no pyyaml')")
        rebased = replace_paths_once(src, self.path_replacements)
        dst_dir = self.root / "packages/package/install"
        dst_dir.mkdir(parents=True, exist_ok=True)
        dst_script = dst_dir / "installpackage-opengist"
        dst_script.write_text(rebased, encoding="utf-8")
        dst_script.chmod(0o755)
        env = dict(self.base_env)
        for k, v in env_overrides.items():
            if v is None:
                env.pop(k, None)
            else:
                env[k] = str(v)
        return subprocess.run(
            ["bash", str(dst_script)],
            env=env,
            capture_output=True,
            text=True,
            timeout=120,
        )

    def _has_pyyaml(self) -> bool:
        proc = subprocess.run(
            ["python3", "-I", "-c", "import yaml"],
            capture_output=True,
            text=True,
            timeout=30,
        )
        return proc.returncode == 0

    def test_yaml_null_tilde_and_hash_values_parsed_consistently(self):
        # Test both PyYAML (default) and the fallback line-based YAML parser.
        has_pyyaml = self._has_pyyaml()
        for parser_mode in ("pyyaml", "line-fallback"):
            with self.subTest(parser_mode=parser_mode):
                if parser_mode == "pyyaml" and not has_pyyaml:
                    self.skipTest("PyYAML not installed in test python3 -I environment")
                self.run_script("remove", DELETE_DATA="true")
                self.config_dir.mkdir(parents=True, exist_ok=True)
                custom_home = self.root / "srv/og-yaml-home"
                for null_tok in ("null", "~"):
                    self.config_file.write_text(
                        f"opengist-home: {custom_home} # inline comment after whitespace\n"
                        "db-uri: opengist.db\n"
                        "external-url: https://opengist.example.org/app#frag # trailing comment\n"
                        f"http.host: {null_tok}\n"
                        "http.port: 8458\n"
                        f"ssh.git-enabled: {null_tok}\n",
                        encoding="utf-8",
                    )
                    res = self._run_installer_yaml_mode(parser_mode, TEST_VERSION="1.16.0")
                    self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
                    self.assertEqual(self.read_yaml_key("http.host"), "127.0.0.1")
                    self.assertEqual(self.read_yaml_key("ssh.git-enabled"), "disabled")
                    self.assertEqual(self.read_yaml_key("external-url"), "https://opengist.example.org/app#frag # trailing comment")
                    self.assertTrue((custom_home / "opengist.db").is_file())
                    self.assertIn(f"ReadWritePaths={self.data_dir} {custom_home}", self.unit_file.read_text(encoding="utf-8"))
                    # Reset for next null_tok sub-iteration
                    self.run_script("remove", DELETE_DATA="true")
                    shutil.rmtree(custom_home, ignore_errors=True)
                    self.config_dir.mkdir(parents=True, exist_ok=True)

    def test_symlinked_custom_home_and_db_dir_refused(self):
        real_target = self.root / "real-target"
        real_target.mkdir(parents=True, exist_ok=True)
        (self.root / "srv").mkdir(parents=True, exist_ok=True)

        # 1. Symlinked custom opengist-home refused
        link_home = self.root / "srv/og-home-link"
        link_home.symlink_to(real_target)
        self.config_dir.mkdir(parents=True, exist_ok=True)
        self.config_file.write_text(
            f'opengist-home: {link_home}\n'
            'db-uri: opengist.db\n'
            'http.host: "127.0.0.1"\n'
            'http.port: 8458\n'
            'ssh.git-enabled: disabled\n',
            encoding="utf-8",
        )
        res_home = self.run_script("install", TEST_VERSION="1.16.0")
        self.assertNotEqual(res_home.returncode, 0)
        self.assertIn("Refusing symlinked or unsafe configured opengist-home", res_home.stderr)
        self.assertFalse(self.binary.exists())

        # 2. Symlinked SQLite db parent dir refused
        link_db_dir = self.root / "srv/og-db-link"
        link_db_dir.symlink_to(real_target)
        self.config_file.write_text(
            f'opengist-home: {self.data_dir}\n'
            f'db-uri: "file://{link_db_dir}/alt.db"\n'
            'http.host: "127.0.0.1"\n'
            'http.port: 8458\n'
            'ssh.git-enabled: disabled\n',
            encoding="utf-8",
        )
        res_db = self.run_script("install", TEST_VERSION="1.16.0")
        self.assertNotEqual(res_db.returncode, 0)
        self.assertIn("Refusing symlinked database parent directory", res_db.stderr)
        self.assertFalse(self.binary.exists())

    def test_created_parent_dirs_have_0755_mode_and_cleaned_up_on_rollback(self):
        # 1. Fresh install with nested custom opengist-home creates intermediate parents as 0755 (not 0700 under umask 077)
        parent1 = self.root / "srv"
        parent2 = parent1 / "nested-parent"
        custom_home = parent2 / "opengist-home"
        self.config_dir.mkdir(parents=True, exist_ok=True)
        self.config_file.write_text(
            f'opengist-home: {custom_home}\n'
            'db-uri: opengist.db\n'
            'http.host: "127.0.0.1"\n'
            'http.port: 8458\n'
            'ssh.git-enabled: disabled\n',
            encoding="utf-8",
        )
        res_ok = self.run_script("install", TEST_VERSION="1.16.0")
        self.assertEqual(res_ok.returncode, 0, res_ok.stdout + res_ok.stderr)
        self.assertEqual(parent1.stat().st_mode & 0o777, 0o755)
        self.assertEqual(parent2.stat().st_mode & 0o777, 0o755)
        self.assertEqual(custom_home.stat().st_mode & 0o777, 0o750)

        # 2. Failed install with newly created intermediate parents removes both leaf AND created parents on rollback
        self.run_script("remove", DELETE_DATA="true")
        shutil.rmtree(parent1, ignore_errors=True)
        # Keep a sibling pre-existing parent to ensure rollback does not touch pre-existing parents
        preexisting = self.root / "data/existing-parent"
        preexisting.mkdir(parents=True, exist_ok=True)
        (preexisting / "keep.txt").write_text("unrelated", encoding="utf-8")
        new_sub = preexisting / "created-sub"
        new_leaf = new_sub / "opengist-fail"

        self.config_dir.mkdir(parents=True, exist_ok=True)
        self.config_file.write_text(
            f'opengist-home: {new_leaf}\n'
            'db-uri: opengist.db\n'
            'http.host: "127.0.0.1"\n'
            'http.port: 8458\n'
            'ssh.git-enabled: disabled\n',
            encoding="utf-8",
        )
        res_fail = self.run_script("install", TEST_VERSION="1.16.0", TEST_FAILURE="readiness")
        self.assertNotEqual(res_fail.returncode, 0)
        self.assertFalse(new_leaf.exists(), "Created leaf dir must be removed on rollback")
        self.assertFalse(new_sub.exists(), "Created intermediate parent dir must be removed on rollback")
        self.assertTrue((preexisting / "keep.txt").is_file(), "Pre-existing parent must remain untouched")

    def _install_root_ownership_python_wrapper(self):
        """Install a test-only python3 wrapper simulating euid=0 with inode uid/gid tracking."""
        stat_map_file = self.root / "stat-uid-map.json"
        fchown_log = self.root / "fchown-calls.jsonl"

        real_python = shutil.which("python3")
        wrapper = self.root / "mock-bin" / "python3"
        # Collect inodes of ancestors strictly above self.root (e.g. /var/tmp which is 01777 on host)
        # so the mock simulates root-owned 0755 system ancestors above TEST_ROOT while keeping
        # EVERY real inode inside TEST_ROOT completely unmasked.
        host_ancestor_inodes = []
        cur = self.root.parent
        while True:
            st = cur.stat()
            host_ancestor_inodes.append(f"{st.st_dev}:{st.st_ino}")
            if cur.parent == cur:
                break
            cur = cur.parent

        wrapper_src = (
            f"#!{real_python}\n"
            + r'''import os, subprocess, sys

real_py = __REAL_PY__
args = sys.argv[1:]
stat_map_path = os.environ.get("TEST_STAT_MAP_FILE", "")
if not stat_map_path or "-" not in args:
    os.execv(real_py, [real_py] + args)

script_src = sys.stdin.read()
if "can_adopt_existing_dir" not in script_src and "restore_adopted_dir" not in script_src:
    proc = subprocess.run([real_py] + args, input=script_src, text=True)
    sys.exit(proc.returncode)

preamble = (
    'import grp as _grp, json as _json, os as _os, pwd as _pwd, stat as _stat, types as _types\n'
    '_REAL_FSTAT = _os.fstat\n'
    '_STAT_MAP_PATH = ' + repr(stat_map_path) + '\n'
    '_STAT_MAP = _json.loads(open(_STAT_MAP_PATH, encoding="utf-8").read())\n'
    '_HOST_ANCESTORS = set(' + repr(__HOST_ANCESTORS__) + ')\n'
    '_FCHOWN_LOG = ' + repr(__FCHOWN_LOG__) + '\n'
    '_MOCK_STATE_PATH = ' + repr(__MOCK_STATE__) + '\n'
    'class _StatProxy:\n'
    '    def __init__(self, real, uid, gid, mode=None):\n'
    '        self._real = real\n'
    '        self.st_uid = uid\n'
    '        self.st_gid = gid\n'
    '        self._mode = mode\n'
    '    @property\n'
    '    def st_mode(self):\n'
    '        return self._mode if self._mode is not None else self._real.st_mode\n'
    '    def __getattr__(self, name):\n'
    '        return getattr(self._real, name)\n'
    'def _fake_fstat(fd):\n'
    '    st = _REAL_FSTAT(fd)\n'
    '    key = f"{st.st_dev}:{st.st_ino}"\n'
    '    if key in _HOST_ANCESTORS:\n'
    '        return _StatProxy(st, 0, 0, _stat.S_IFMT(st.st_mode) | 0o755)\n'
    '    entry = _STAT_MAP.get(key, 0)\n'
    '    if isinstance(entry, dict):\n'
    '        return _StatProxy(st, entry.get("uid", 0), entry.get("gid", 0))\n'
    '    return _StatProxy(st, entry, entry)\n'
    'def _load_users():\n'
    '    try:\n'
    '        return _json.loads(open(_MOCK_STATE_PATH, encoding="utf-8").read())\n'
    '    except FileNotFoundError:\n'
    '        return {}\n'
    'def _fake_getpwnam(name):\n'
    '    if name == "root":\n'
    '        return _types.SimpleNamespace(pw_uid=0, pw_gid=0)\n'
    '    if name == "opengist":\n'
    '        st = _load_users()\n'
    '        if "opengist" in st.get("users", []):\n'
    '            return _types.SimpleNamespace(pw_uid=999, pw_gid=999)\n'
    '    raise KeyError(name)\n'
    'def _fake_getgrnam(name):\n'
    '    if name == "root":\n'
    '        return _types.SimpleNamespace(gr_gid=0)\n'
    '    if name == "opengist":\n'
    '        st = _load_users()\n'
    '        if "opengist" in st.get("groups", []):\n'
    '            return _types.SimpleNamespace(gr_gid=999)\n'
    '    raise KeyError(name)\n'
    'def _fake_fchown(fd, uid, gid):\n'
    '    st = _REAL_FSTAT(fd)\n'
    '    key = f"{st.st_dev}:{st.st_ino}"\n'
    '    _STAT_MAP[key] = {"uid": uid, "gid": gid}\n'
    '    with open(_STAT_MAP_PATH, "w", encoding="utf-8") as mf:\n'
    '        mf.write(_json.dumps(_STAT_MAP))\n'
    '    with open(_FCHOWN_LOG, "a", encoding="utf-8") as fh:\n'
    '        fh.write(_json.dumps({"ino": st.st_ino, "uid": uid, "gid": gid}) + "\\n")\n'
    '_os.geteuid = lambda: 0\n'
    '_os.fstat = _fake_fstat\n'
    '_os.fchown = _fake_fchown\n'
    '_pwd.getpwnam = _fake_getpwnam\n'
    '_grp.getgrnam = _fake_getgrnam\n'
)
proc = subprocess.run([real_py] + args, input=preamble + "\n" + script_src, text=True)
sys.exit(proc.returncode)
'''
        ).replace("__REAL_PY__", repr(real_python)).replace("__FCHOWN_LOG__", repr(str(fchown_log))).replace("__MOCK_STATE__", repr(str(self.root / ".mock-state.json"))).replace("__HOST_ANCESTORS__", repr(host_ancestor_inodes))
        wrapper.write_text(wrapper_src, encoding="utf-8")
        wrapper.chmod(0o755)

        def write_stat_map(mapping):
            by_inode = {}
            for path_obj, uid in mapping.items():
                st = path_obj.stat()
                by_inode[f"{st.st_dev}:{st.st_ino}"] = uid
            stat_map_file.write_text(json.dumps(by_inode), encoding="utf-8")

        return stat_map_file, fchown_log, write_stat_map

    def test_preexisting_foreign_owned_and_nonempty_root_dirs_refused(self):
        stat_map_file, fchown_log, write_stat_map = self._install_root_ownership_python_wrapper()

        self.config_dir.mkdir(parents=True, exist_ok=True)
        self.config_dir.chmod(0o755)
        (self.root / "srv").mkdir(exist_ok=True)
        (self.root / "srv").chmod(0o755)
        # 1. Pre-existing foreign-owned empty dir (uid=1000) -> refused before chown/chmod
        foreign_dir = self.root / "srv/foreign-empty"
        foreign_dir.mkdir(parents=True, exist_ok=True)
        foreign_dir.chmod(0o755)
        write_stat_map({self.config_dir: 0, foreign_dir: 1000})
        self.config_file.write_text(
            f'opengist-home: {foreign_dir}\n'
            'db-uri: opengist.db\n'
            'http.host: "127.0.0.1"\n'
            'http.port: 8458\n'
            'ssh.git-enabled: disabled\n',
            encoding="utf-8",
        )
        res_foreign = self.run_script("install", TEST_VERSION="1.16.0", TEST_STAT_MAP_FILE=str(stat_map_file))
        self.assertNotEqual(res_foreign.returncode, 0)
        self.assertIn("Refusing to modify pre-existing", res_foreign.stderr)
        self.assertEqual(foreign_dir.stat().st_mode & 0o777, 0o755)
        self.assertFalse(fchown_log.exists())
        self.assertFalse(self.binary.exists())

        # 2. Pre-existing root-owned NON-empty dir (uid=0, has file) -> refused before chown/chmod
        root_nonempty = self.root / "srv/root-nonempty"
        root_nonempty.mkdir(parents=True, exist_ok=True)
        root_nonempty.chmod(0o755)
        (root_nonempty / "important.dat").write_text("do-not-chown", encoding="utf-8")
        write_stat_map({self.config_dir: 0, root_nonempty: 0})
        self.config_file.write_text(
            f'opengist-home: {root_nonempty}\n'
            'db-uri: opengist.db\n'
            'http.host: "127.0.0.1"\n'
            'http.port: 8458\n'
            'ssh.git-enabled: disabled\n',
            encoding="utf-8",
        )
        res_root_ne = self.run_script("install", TEST_VERSION="1.16.0", TEST_STAT_MAP_FILE=str(stat_map_file))
        self.assertNotEqual(res_root_ne.returncode, 0)
        self.assertIn("Refusing to modify pre-existing", res_root_ne.stderr)
        self.assertEqual(root_nonempty.stat().st_mode & 0o777, 0o755)
        self.assertFalse(self.binary.exists())

        # 3. Pre-existing root-owned EMPTY dir (uid=0, empty) -> allowed & chowned to opengist (999:999) 0750
        root_empty = self.root / "srv/root-empty"
        root_empty.mkdir(parents=True, exist_ok=True)
        root_empty.chmod(0o755)
        write_stat_map({self.config_dir: 0, root_empty: 0})
        self.config_file.write_text(
            f'opengist-home: {root_empty}\n'
            'db-uri: opengist.db\n'
            'http.host: "127.0.0.1"\n'
            'http.port: 8458\n'
            'ssh.git-enabled: disabled\n',
            encoding="utf-8",
        )
        res_root_e = self.run_script("install", TEST_VERSION="1.16.0", TEST_STAT_MAP_FILE=str(stat_map_file))
        self.assertEqual(res_root_e.returncode, 0, res_root_e.stdout + res_root_e.stderr)
        self.assertEqual(root_empty.stat().st_mode & 0o777, 0o750)
        fchowns = [json.loads(l) for l in fchown_log.read_text(encoding="utf-8").splitlines() if l.strip()]
        self.assertTrue(
            any(rec["ino"] == root_empty.stat().st_ino and rec["uid"] == 999 and rec["gid"] == 999 for rec in fchowns),
            f"Expected fchown(999, 999) on {root_empty}: {fchowns}",
        )

        # 4. Pre-existing opengist-owned NON-empty dir (uid=999) -> allowed on reinstall
        (root_empty / "repos-marker").write_text("ok", encoding="utf-8")
        write_stat_map({self.config_dir: 0, self.data_dir: 999, root_empty: 999})
        res_og = self.run_script("install", TEST_VERSION="1.16.0", AF_PACKAGE_ACTION="reinstall", TEST_STAT_MAP_FILE=str(stat_map_file))
        self.assertEqual(res_og.returncode, 0, res_og.stdout + res_og.stderr)
        self.assertEqual((root_empty / "repos-marker").read_text(encoding="utf-8"), "ok")

    def test_external_db_reinstall_after_retained_uninstall_succeeds(self):
        self.config_dir.mkdir(parents=True, exist_ok=True)
        self.config_file.write_text(
            f'opengist-home: {self.data_dir}\n'
            'db-uri: "postgres://oguser:PgRetainPass!@127.0.0.1:5432/opengist_prod"\n'
            'http.host: "127.0.0.1"\n'
            'http.port: 8458\n'
            'ssh.git-enabled: disabled\n',
            encoding="utf-8",
        )
        res1 = self.run_script("install", TEST_VERSION="1.16.0", AF_OPENGIST_ALLOW_SIGNUP="true")
        self.assertEqual(res1.returncode, 0, res1.stdout + res1.stderr)
        self.assertTrue(self.lock_file.is_file())

        # Default retained uninstall removes lock & /opt/opengist, writes /install/.opengist.retained
        res_rm = self.run_script("remove")
        self.assertEqual(res_rm.returncode, 0, res_rm.stdout + res_rm.stderr)
        self.assertFalse(self.lock_file.exists())
        self.assertFalse(self.version_file.exists())
        self.assertTrue(self.retained_file.is_file())

        # Reinstall WITHOUT AF_OPENGIST_ALLOW_SIGNUP=true must succeed because .opengist.retained proves prior install
        res_re = self.run_script("install", TEST_VERSION="1.16.0", AF_PACKAGE_ACTION="install")
        self.assertEqual(res_re.returncode, 0, res_re.stdout + res_re.stderr)
        self.assertTrue(self.lock_file.is_file())
        self.assertFalse(self.retained_file.exists())

    def test_external_db_socket_uri_and_missing_clients_refused_before_stop(self):
        # Establish a running service marker to verify systemctl stop is NEVER called
        (self.root / ".svc-af-opengist.running").touch()
        self.config_dir.mkdir(parents=True, exist_ok=True)

        # 1. PostgreSQL Unix socket URI without password refused before stopping service
        for label, dsn, expected_err in (
            (
                "pg-socket-nopass",
                "postgres://opengist@/opengist?socket=/var/run/postgresql",
                "PostgreSQL Unix socket db-uri without a password is not supported",
            ),
            (
                "mysql-socket",
                "mysql://opengist:pw@/opengist?socket=/var/run/mysqld/mysqld.sock",
                "MySQL/MariaDB Unix socket db-uri",
            ),
        ):
            with self.subTest(case=label):
                (self.root / "systemctl.log").unlink(missing_ok=True)
                self.config_file.write_text(
                    f'opengist-home: {self.data_dir}\n'
                    f'db-uri: "{dsn}"\n'
                    'http.host: "127.0.0.1"\n'
                    'http.port: 8458\n'
                    'ssh.git-enabled: disabled\n',
                    encoding="utf-8",
                )
                res = self.run_script("install", TEST_VERSION="1.16.0", AF_OPENGIST_ALLOW_SIGNUP="true")
                self.assertNotEqual(res.returncode, 0)
                self.assertIn(expected_err, res.stderr)
                self.assertFalse((self.root / "systemctl.log").exists(), "Service must not be stopped")
                self.assertTrue((self.root / ".svc-af-opengist.running").exists())

        # Override command_exists in this test's staged common.sh so host-installed pg_dump/mysqldump
        # cannot make the missing-client preflight test non-hermetic.
        staged_common = self.root / "packages/common.sh"
        staged_common.write_text(
            staged_common.read_text(encoding="utf-8")
            + '\ncommand_exists() {\n    [[ -n "${TEST_MISSING_CMD:-}" && "$1" == "$TEST_MISSING_CMD" ]] && return 1\n    command -v "$1" >/dev/null 2>&1\n}\n',
            encoding="utf-8",
        )

        # 2. Missing pg_dump -> requests postgresql-client via apt-get, then fails BEFORE stopping service
        (self.root / "commands.jsonl").unlink(missing_ok=True)
        (self.root / "systemctl.log").unlink(missing_ok=True)
        self.config_file.write_text(
            f'opengist-home: {self.data_dir}\n'
            'db-uri: "postgres://oguser:PgPass!@127.0.0.1:5432/opengist"\n'
            'http.host: "127.0.0.1"\n'
            'http.port: 8458\n'
            'ssh.git-enabled: disabled\n',
            encoding="utf-8",
        )
        res_nopg = self.run_script(
            "install",
            TEST_VERSION="1.16.0",
            AF_OPENGIST_ALLOW_SIGNUP="true",
            TEST_MISSING_CMD="pg_dump",
        )
        apt_calls = [c["args"] for c in self.read_commands() if c["cmd"] == "apt-get" and "install" in c["args"]]
        self.assertTrue(
            any("postgresql-client" in args for args in apt_calls),
            f"Expected postgresql-client in apt-get install: {apt_calls}",
        )
        self.assertNotEqual(res_nopg.returncode, 0)
        self.assertIn("pg_dump and psql", res_nopg.stderr)
        self.assertFalse((self.root / "systemctl.log").exists())
        self.assertTrue((self.root / ".svc-af-opengist.running").exists())

        # 3. Missing mysqldump -> requests default-mysql-client via apt-get, and refuses before stop
        (self.root / "commands.jsonl").unlink(missing_ok=True)
        (self.root / "systemctl.log").unlink(missing_ok=True)
        self.config_file.write_text(
            f'opengist-home: {self.data_dir}\n'
            'db-uri: "mysql://oguser:MyPass!@127.0.0.1:3306/opengist"\n'
            'http.host: "127.0.0.1"\n'
            'http.port: 8458\n'
            'ssh.git-enabled: disabled\n',
            encoding="utf-8",
        )
        res_nomy = self.run_script(
            "install",
            TEST_VERSION="1.16.0",
            AF_OPENGIST_ALLOW_SIGNUP="true",
            TEST_MISSING_CMD="mysqldump",
        )
        apt_calls_my = [c["args"] for c in self.read_commands() if c["cmd"] == "apt-get" and "install" in c["args"]]
        self.assertTrue(
            any("default-mysql-client" in args for args in apt_calls_my),
            f"Expected default-mysql-client in apt-get install: {apt_calls_my}",
        )
        self.assertNotEqual(res_nomy.returncode, 0)
        self.assertIn("mysqldump and mysql", res_nomy.stderr)
        self.assertFalse((self.root / "systemctl.log").exists())
        self.assertTrue((self.root / ".svc-af-opengist.running").exists())

    def test_malformed_dsn_port_never_leaks_password(self):
        self.config_dir.mkdir(parents=True, exist_ok=True)
        log_path = self.root / "var/log/aetherflow/install-opengist.log"
        cases = [
            ("postgres://og:PgPortLeak77!/opengist", "PgPortLeak77!"),
            ("mysql://og:MyPortLeak88!/opengist", "MyPortLeak88!"),
        ]
        for bad_dsn, secret in cases:
            with self.subTest(secret=secret):
                log_path.unlink(missing_ok=True)
                self.config_file.write_text(
                    f'opengist-home: {self.data_dir}\n'
                    f'db-uri: "{bad_dsn}"\n'
                    'http.host: "127.0.0.1"\n'
                    'http.port: 8458\n'
                    'ssh.git-enabled: disabled\n',
                    encoding="utf-8",
                )
                res = self.run_script("install", TEST_VERSION="1.16.0")
                self.assertNotEqual(res.returncode, 0)
                self.assertIn("Invalid port", res.stderr)
                log_text = log_path.read_text(encoding="utf-8") if log_path.exists() else ""
                for blob in (res.stdout, res.stderr, log_text):
                    self.assertNotIn(secret, blob)

    def test_non_dot_db_sqlite_sidecars_snapshotted_and_restored_on_rollback(self):
        self.config_dir.mkdir(parents=True, exist_ok=True)
        self.data_dir.mkdir(parents=True, exist_ok=True)
        sqlite_db = self.data_dir / "custom.sqlite"
        sqlite_wal = self.data_dir / "custom.sqlite-wal"
        sqlite_shm = self.data_dir / "custom.sqlite-shm"
        self.config_file.write_text(
            f'opengist-home: {self.data_dir}\n'
            'db-uri: custom.sqlite\n'
            'http.host: "127.0.0.1"\n'
            'http.port: 8458\n'
            'ssh.git-enabled: disabled\n',
            encoding="utf-8",
        )
        res1 = self.run_script("install", TEST_VERSION="1.16.0")
        self.assertEqual(res1.returncode, 0, res1.stdout + res1.stderr)
        self.assertTrue(sqlite_db.is_file())
        orig_db = sqlite_db.read_bytes()
        sqlite_wal.write_bytes(b"wal-v1-bytes")
        sqlite_shm.write_bytes(b"shm-v1-bytes")

        # Trigger failed update; verify database backup snapshotted all sidecars and restored them cleanly
        res2 = self.run_script(
            "install",
            TEST_VERSION="1.17.0",
            AF_PACKAGE_ACTION="update",
            TEST_FAILURE="readiness",
        )
        self.assertNotEqual(res2.returncode, 0)
        self.assertEqual(sqlite_db.read_bytes(), orig_db)
        self.assertEqual(sqlite_wal.read_bytes(), b"wal-v1-bytes")
        self.assertEqual(sqlite_shm.read_bytes(), b"shm-v1-bytes")
        backups = sorted((self.root / "opt").glob("opengist.af-backup.*"))
        self.assertTrue(backups)
        state_paths = (backups[-1] / "database/state/paths").read_text(encoding="utf-8").splitlines()
        self.assertEqual(
            state_paths,
            [str(sqlite_db), str(sqlite_wal), str(sqlite_shm), f"{sqlite_db}-journal"],
        )

    def test_password_rotation_request_on_existing_db_warns_without_leaking_secret(self):
        res1 = self.run_script("install", TEST_VERSION="1.16.0")
        self.assertEqual(res1.returncode, 0, res1.stdout + res1.stderr)

        log_path = self.root / "var/log/aetherflow/install-opengist.log"
        for label, extra_env in (
            ("config-pass", {"AF_CONFIG_PASS": "RotateAttemptSecret!42"}),
            ("force-rotation", {"AF_FORCE_PASSWORD_ROTATION": "1"}),
        ):
            with self.subTest(mode=label):
                log_path.unlink(missing_ok=True)
                res2 = self.run_script(
                    "install",
                    TEST_VERSION="1.16.0",
                    AF_PACKAGE_ACTION="reinstall",
                    **extra_env,
                )
                self.assertEqual(res2.returncode, 0, res2.stdout + res2.stderr)
                self.assertIn("[WARN]", res2.stderr)
                self.assertIn("automated password rotation is not supported", res2.stderr)
                self.assertIn("argv", res2.stderr)
                self.assertEqual(len(self.read_seed_events()), 1)
                log_text = log_path.read_text(encoding="utf-8") if log_path.exists() else ""
                for blob in (res2.stdout, res2.stderr, log_text):
                    self.assertNotIn("RotateAttemptSecret!42", blob)

    def test_stage_app_archive_errexit_cp_failure_and_stop_failure(self):
        # Establish a healthy 1.16.0 installation first
        res1 = self.run_script("install", TEST_VERSION="1.16.0")
        self.assertEqual(res1.returncode, 0, res1.stdout + res1.stderr)
        orig_db = self.db_file.read_bytes()
        orig_cfg = self.config_file.read_text(encoding="utf-8")
        orig_bin = self.binary.read_bytes()
        orig_lock = self.lock_file.read_bytes()
        self.assertEqual(self.version_file.read_text(encoding="utf-8"), "1.16.0\n")

        real_cp = shutil.which("cp")
        cp_shim = self.root / "mock-bin" / "cp"

        # (a1) cp failing on */data-0 during update + readiness failure:
        #      stage_app_archive MUST abort under set -e before activating/swapping,
        #      leaving the live DB byte-identical and lock unchanged.
        cp_shim.write_text(
            f"#!/bin/sh\n"
            f'for arg in "$@"; do\n'
            f'    case "$arg" in\n'
            f'        */data-0) exit 1 ;;\n'
            f'    esac\n'
            f'done\n'
            f'exec "{real_cp}" "$@"\n',
            encoding="utf-8",
        )
        cp_shim.chmod(0o755)
        res_cp_data0 = self.run_script(
            "install",
            TEST_VERSION="1.17.0",
            AF_PACKAGE_ACTION="update",
            TEST_FAILURE="readiness",
        )
        self.assertNotEqual(res_cp_data0.returncode, 0, "cp failure on */data-0 must abort update")
        self.assertEqual(self.db_file.read_bytes(), orig_db)
        self.assertEqual(self.config_file.read_text(encoding="utf-8"), orig_cfg)
        self.assertEqual(self.binary.read_bytes(), orig_bin)
        self.assertEqual(self.version_file.read_text(encoding="utf-8"), "1.16.0\n")
        self.assertEqual(self.lock_file.read_bytes(), orig_lock)
        self.assertTrue((self.root / ".svc-af-opengist.running").exists())
        self.assertEqual(list((self.root / "var/tmp").glob("opengist-*")), [])

        # (a2) cp failing on */database/state/0 during SQLite DB backup + readiness failure:
        #      backup_configured_database MUST fail and rollback MUST NOT delete live DB.
        cp_shim.write_text(
            f"#!/bin/sh\n"
            f'for arg in "$@"; do\n'
            f'    case "$arg" in\n'
            f'        */database/state/0) exit 1 ;;\n'
            f'    esac\n'
            f'done\n'
            f'exec "{real_cp}" "$@"\n',
            encoding="utf-8",
        )
        cp_shim.chmod(0o755)
        res_cp_db = self.run_script(
            "install",
            TEST_VERSION="1.17.0",
            AF_PACKAGE_ACTION="update",
            TEST_FAILURE="readiness",
        )
        self.assertNotEqual(res_cp_db.returncode, 0, "cp failure on */database/state/0 must abort update")
        self.assertIn("Cannot back up configured Opengist SQLite database", res_cp_db.stderr)
        self.assertEqual(self.db_file.read_bytes(), orig_db)
        self.assertEqual(self.config_file.read_text(encoding="utf-8"), orig_cfg)
        self.assertEqual(self.binary.read_bytes(), orig_bin)
        self.assertEqual(self.version_file.read_text(encoding="utf-8"), "1.16.0\n")
        self.assertEqual(self.lock_file.read_bytes(), orig_lock)
        self.assertEqual(list((self.root / "var/tmp").glob("opengist-*")), [])

        # (b) systemctl stop af-opengist failing -> must abort before any binary swap or DB copy.
        cp_shim.unlink()
        prev_backups = set((self.root / "opt").glob("opengist.af-backup.*"))
        res_stop = self.run_script(
            "install",
            TEST_VERSION="1.17.0",
            AF_PACKAGE_ACTION="update",
            TEST_FAILURE="stop",
        )
        self.assertNotEqual(res_stop.returncode, 0, "systemctl stop failure must abort update")
        self.assertEqual(self.db_file.read_bytes(), orig_db)
        self.assertEqual(self.binary.read_bytes(), orig_bin)
        self.assertEqual(self.version_file.read_text(encoding="utf-8"), "1.16.0\n")
        self.assertEqual(self.lock_file.read_bytes(), orig_lock)
        self.assertTrue((self.root / ".svc-af-opengist.running").exists())
        new_backups = set((self.root / "opt").glob("opengist.af-backup.*")) - prev_backups
        for bak in new_backups:
            self.assertFalse((bak / "app").exists(), "Binary must not be swapped when stop fails")
            self.assertFalse((bak / "data-0").exists(), "State copy must not run when stop fails")
            self.assertFalse((bak / "database").exists(), "DB backup must not run when stop fails")
        self.assertEqual(list((self.root / "var/tmp").glob("opengist-*")), [])

    def test_fallback_yaml_parser_refuses_complex_syntax_and_matches_pyyaml(self):
        has_pyyaml = self._has_pyyaml()
        self.config_dir.mkdir(parents=True, exist_ok=True)

        # 1. Block scalar db-uri (>- + indented postgres URI):
        #    PyYAML parses as external postgres (hits first-install guard);
        #    fallback MUST refuse naming db-uri and python3-yaml (never misparse as SQLite).
        block_cfg = (
            f"opengist-home: {self.data_dir}\n"
            "db-uri: >-\n"
            "  postgres://og:pw@127.0.0.1:5432/opengist\n"
            'http.host: "127.0.0.1"\n'
            "http.port: 8458\n"
            "ssh.git-enabled: disabled\n"
        )
        self.config_file.write_text(block_cfg, encoding="utf-8")
        res_fb_block = self._run_installer_yaml_mode("line-fallback", TEST_VERSION="1.16.0")
        self.assertNotEqual(res_fb_block.returncode, 0)
        self.assertIn("db-uri", res_fb_block.stderr)
        self.assertIn("python3-yaml", res_fb_block.stderr)
        if has_pyyaml:
            res_py_block = self._run_installer_yaml_mode("pyyaml", TEST_VERSION="1.16.0")
            self.assertNotEqual(res_py_block.returncode, 0)
            self.assertIn("external postgres database", res_py_block.stderr)

        # 2. Double-quoted hex/unicode escapes ("\x30.0.0.0", "\u0030.0.0.0"):
        #    PyYAML decodes them as wildcard 0.0.0.0 and rewrites to 127.0.0.1;
        #    fallback MUST refuse naming http.host and python3-yaml.
        for esc_host in (r'"\x30.0.0.0"', r'"\u0030.0.0.0"'):
            with self.subTest(esc_host=esc_host):
                self.config_file.write_text(
                    f"opengist-home: {self.data_dir}\n"
                    "db-uri: opengist.db\n"
                    f"http.host: {esc_host}\n"
                    "http.port: 8458\n"
                    "ssh.git-enabled: disabled\n",
                    encoding="utf-8",
                )
                res_fb = self._run_installer_yaml_mode("line-fallback", TEST_VERSION="1.16.0")
                self.assertNotEqual(res_fb.returncode, 0)
                self.assertIn("http.host", res_fb.stderr)
                self.assertIn("python3-yaml", res_fb.stderr)
                if has_pyyaml:
                    res_py = self._run_installer_yaml_mode("pyyaml", TEST_VERSION="1.16.0", AF_PACKAGE_ACTION="reinstall")
                    self.assertEqual(res_py.returncode, 0, res_py.stdout + res_py.stderr)
                    self.assertIn("Rewriting wildcard Opengist http.host", res_py.stderr)
                    self.assertEqual(self.read_yaml_key("http.host"), "127.0.0.1")

        # 3. Quoted keys, nested sections, anchors/aliases, tags, flow mappings, backticks:
        fallback_refusals = [
            ("quoted-key", f'opengist-home: {self.data_dir}\n"http.host": "0.0.0.0"\nhttp.port: 8458\n', "python3-yaml"),
            ("nested-section", f"opengist-home: {self.data_dir}\nhttp:\n  host: 0.0.0.0\n", "python3-yaml"),
            ("anchor", f'opengist-home: {self.data_dir}\nhttp.host: &h "0.0.0.0"\nhttp.port: 8458\n', "http.host"),
            ("alias", f"opengist-home: {self.data_dir}\nhttp.host: *h\nhttp.port: 8458\n", "http.host"),
            ("tag", f"opengist-home: {self.data_dir}\nhttp.host: !!str 0.0.0.0\nhttp.port: 8458\n", "http.host"),
            ("flow-mapping", '{opengist-home: "' + str(self.data_dir) + '", http.host: "0.0.0.0"}\n', "python3-yaml"),
            ("flow-value", f"opengist-home: {self.data_dir}\nhttp.port: [8458]\n", "http.port"),
            ("backtick-value", f"opengist-home: {self.data_dir}\nhttp.host: `0.0.0.0`\n", "http.host"),
            ("hex-port", f'opengist-home: {self.data_dir}\nhttp.host: "127.0.0.1"\nhttp.port: 0x210a\n', "http.port"),
            ("underscore-port", f'opengist-home: {self.data_dir}\nhttp.host: "127.0.0.1"\nhttp.port: 8_458\n', "http.port"),
            ("octal-port", f'opengist-home: {self.data_dir}\nhttp.host: "127.0.0.1"\nhttp.port: 020412\n', "http.port"),
        ]
        for label, cfg_text, expected_token in fallback_refusals:
            with self.subTest(fallback_refusal=label):
                self.config_file.write_text(cfg_text, encoding="utf-8")
                res_fb = self._run_installer_yaml_mode("line-fallback", TEST_VERSION="1.16.0")
                self.assertNotEqual(res_fb.returncode, 0, f"Fallback must refuse {label}")
                self.assertIn(expected_token, res_fb.stderr)
                self.assertIn("python3-yaml", res_fb.stderr)

        # 4. PyYAML parity on hex/underscore ports and nested-section refusal:
        if has_pyyaml:
            self.config_file.write_text(
                f"opengist-home: {self.data_dir}\nhttp:\n  host: 0.0.0.0\n",
                encoding="utf-8",
            )
            res_py_nested = self._run_installer_yaml_mode("pyyaml", TEST_VERSION="1.16.0")
            self.assertNotEqual(res_py_nested.returncode, 0)
            self.assertIn("Nested YAML section 'http:'", res_py_nested.stderr)

            for port_lit in ("0x210a", "8_458"):
                with self.subTest(pyyaml_port=port_lit):
                    (self.root / "readiness.log").unlink(missing_ok=True)
                    self.config_file.write_text(
                        f"opengist-home: {self.data_dir}\n"
                        "db-uri: opengist.db\n"
                        'http.host: "127.0.0.1"\n'
                        f"http.port: {port_lit}\n"
                        "ssh.git-enabled: disabled\n",
                        encoding="utf-8",
                    )
                    res_py_port = self._run_installer_yaml_mode("pyyaml", TEST_VERSION="1.16.0", AF_PACKAGE_ACTION="reinstall")
                    self.assertEqual(res_py_port.returncode, 0, res_py_port.stdout + res_py_port.stderr)
                    readiness = (self.root / "readiness.log").read_text(encoding="utf-8")
                    self.assertIn("http://127.0.0.1:8458/healthcheck", readiness)

    def test_db_uri_password_special_chars_never_leak_in_errors(self):
        self.config_dir.mkdir(parents=True, exist_ok=True)
        log_path = self.root / "var/log/aetherflow/install-opengist.log"
        cases = [
            ("pg-slash", "postgres://oguser:SecrSlashA/TailLeakB@db.example:5432/opengist", ("SecrSlashA", "TailLeakB", "db.example")),
            ("my-slash", "mysql://oguser:MySlashA/MyTailB@db.example:3306/opengist", ("MySlashA", "MyTailB", "db.example")),
            ("pg-hash", "postgres://oguser:SecrHashA#HashTailB@db.example:5432/opengist", ("SecrHashA", "HashTailB")),
            ("my-hash", "mysql://oguser:MyHashA#MyHashTailB@db.example:3306/opengist", ("MyHashA", "MyHashTailB")),
            ("pg-qmark", "postgres://oguser:SecrQmarkA?sslmode=QmarkTailB@db.example:5432/opengist", ("SecrQmarkA", "QmarkTailB")),
            ("my-qmark", "mysql://oguser:MyQmarkA?MyQmarkTailB@db.example:3306/opengist", ("MyQmarkA", "MyQmarkTailB")),
            ("pg-at-bad-db", "postgres://oguser:SecrAtA@AtTailB@db.example:5432/bad-db!", ("SecrAtA", "AtTailB")),
            ("my-at-bad-db", "mysql://oguser:MyAtA@MyAtTailB@db.example:3306/bad-db!", ("MyAtA", "MyAtTailB")),
        ]
        for label, bad_dsn, forbidden_fragments in cases:
            with self.subTest(case=label):
                log_path.unlink(missing_ok=True)
                self.config_file.write_text(
                    f"opengist-home: {self.data_dir}\n"
                    f'db-uri: "{bad_dsn}"\n'
                    'http.host: "127.0.0.1"\n'
                    "http.port: 8458\n"
                    "ssh.git-enabled: disabled\n",
                    encoding="utf-8",
                )
                res = self.run_script("install", TEST_VERSION="1.16.0")
                self.assertNotEqual(res.returncode, 0, f"{label} must fail")
                self.assertIn("Failed to parse or validate existing Opengist configuration", res.stderr)
                log_text = log_path.read_text(encoding="utf-8") if log_path.exists() else ""
                for blob in (res.stdout, res.stderr, log_text):
                    for frag in forbidden_fragments:
                        self.assertNotIn(frag, blob, f"Password fragment {frag!r} leaked for {label}")

    def test_adopted_empty_root_dir_restored_on_failed_fresh_install_rollback(self):
        stat_map_file, fchown_log, write_stat_map = self._install_root_ownership_python_wrapper()

        # Pre-create empty root-owned /var/lib/opengist and custom /srv/root-adopted (0755, uid=0)
        self.config_dir.mkdir(parents=True, exist_ok=True)
        self.config_dir.chmod(0o755)
        self.data_dir.mkdir(parents=True, exist_ok=True)
        self.data_dir.chmod(0o755)
        (self.root / "srv").mkdir(exist_ok=True)
        (self.root / "srv").chmod(0o755)
        custom_adopted = self.root / "srv/root-adopted"
        custom_adopted.mkdir(parents=True, exist_ok=True)
        custom_adopted.chmod(0o755)
        write_stat_map({self.config_dir: 0, self.data_dir: 0, custom_adopted: 0})

        self.config_file.write_text(
            f"opengist-home: {custom_adopted}\n"
            "db-uri: opengist.db\n"
            'http.host: "127.0.0.1"\n'
            "http.port: 8458\n"
            "ssh.git-enabled: disabled\n",
            encoding="utf-8",
        )

        # Arrange for mocked service start to create upstream Initialize() files (.gitconfig,
        # symlinks/, sessions/, repos/, tmp/, custom/, log/) including a symlink pointing to an
        # outside sentinel file (rollback must unlink the symlink without touching its target).
        outside_sentinel = self.root / "outside-sentinel.txt"
        outside_sentinel.write_text("must-not-be-deleted", encoding="utf-8")
        (self.root / ".create-init-files-on-start").write_text(str(outside_sentinel), encoding="utf-8")

        # 1. Failed fresh install (readiness failure) adopts dirs, mocked start populates
        #    upstream Initialize files, then rollback empties the adopted empty dir,
        #    restores uid=0, gid=0, mode=0755 on both adopted dirs, AND purges opengist user.
        res_fail = self.run_script(
            "install",
            TEST_VERSION="1.16.0",
            TEST_FAILURE="readiness",
            TEST_STAT_MAP_FILE=str(stat_map_file),
        )
        self.assertNotEqual(res_fail.returncode, 0)
        state = json.loads((self.root / ".mock-state.json").read_text(encoding="utf-8"))
        self.assertNotIn("opengist", state.get("users", []))
        self.assertEqual(self.data_dir.stat().st_mode & 0o777, 0o755)
        self.assertEqual(custom_adopted.stat().st_mode & 0o777, 0o755)
        self.assertEqual(
            list(custom_adopted.iterdir()),
            [],
            f"Adopted empty dir must be emptied on failed fresh-install rollback: {list(custom_adopted.iterdir())}",
        )
        self.assertEqual(
            list(self.data_dir.iterdir()),
            [],
            f"Adopted empty data_dir must be emptied on failed fresh-install rollback: {list(self.data_dir.iterdir())}",
        )
        self.assertTrue(outside_sentinel.is_file(), "Symlink target outside adopted dir must remain untouched")
        self.assertEqual(outside_sentinel.read_text(encoding="utf-8"), "must-not-be-deleted")

        persisted_map = json.loads(stat_map_file.read_text(encoding="utf-8"))
        for adopted_dir in (self.data_dir, custom_adopted):
            st = adopted_dir.stat()
            key = f"{st.st_dev}:{st.st_ino}"
            self.assertEqual(
                persisted_map.get(key),
                {"uid": 0, "gid": 0},
                f"Adopted dir {adopted_dir} was not restored to root:root on rollback: {persisted_map.get(key)}",
            )

        # 2. Retry install immediately using the SAME persisted stat map must succeed
        #    (proving no orphan uid or Initialize files remained in the adopted directories).
        res_retry = self.run_script(
            "install",
            TEST_VERSION="1.16.0",
            TEST_STAT_MAP_FILE=str(stat_map_file),
        )
        self.assertEqual(res_retry.returncode, 0, res_retry.stdout + res_retry.stderr)
        self.assertTrue((custom_adopted / "opengist.db").is_file())
        self.assertTrue((custom_adopted / ".gitconfig").is_file())
        self.assertEqual(custom_adopted.stat().st_mode & 0o777, 0o750)

    def test_hot_sqlite_journal_created_at_stop_time_is_snapshotted_and_restored(self):
        # 1. Fresh install on default opengist.db (no -journal exists pre-stop)
        res1 = self.run_script("install", TEST_VERSION="1.16.0")
        self.assertEqual(res1.returncode, 0, res1.stdout + res1.stderr)
        journal_path = self.data_dir / "opengist.db-journal"
        self.assertFalse(journal_path.exists())
        orig_db = self.db_file.read_bytes()

        # 2. Arrange for systemctl stop to leave a hot -journal (simulating journal_mode=DELETE)
        prev_backups = set((self.root / "opt").glob("opengist.af-backup.*"))
        (self.root / ".create-hot-journal-on-stop").write_text(str(journal_path), encoding="utf-8")
        res2 = self.run_script(
            "install",
            TEST_VERSION="1.17.0",
            AF_PACKAGE_ACTION="update",
            TEST_FAILURE="readiness",
        )
        self.assertNotEqual(res2.returncode, 0)
        self.assertEqual(self.db_file.read_bytes(), orig_db)
        self.assertTrue(journal_path.is_file(), "Hot -journal left at stop time must be snapshotted and restored")
        self.assertEqual(journal_path.read_bytes(), b"hot-delete-journal-bytes")
        new_backups = sorted(set((self.root / "opt").glob("opengist.af-backup.*")) - prev_backups)
        self.assertEqual(len(new_backups), 1)
        self.assertEqual((new_backups[0] / "database/state/3").read_bytes(), b"hot-delete-journal-bytes")

    def test_postgres_unix_socket_peer_auth_refused_and_password_socket_supported(self):
        (self.root / ".svc-af-opengist.running").touch()
        self.config_dir.mkdir(parents=True, exist_ok=True)

        # 1. Peer-auth / no-password Unix socket URIs (?socket=, hostless) refused before stop
        for label, dsn in (
            ("socket-param", "postgres://opengist@/opengist?socket=/var/run/postgresql"),
            ("hostless-local", "postgres://opengist@/opengist"),
        ):
            with self.subTest(case=label):
                (self.root / "systemctl.log").unlink(missing_ok=True)
                self.config_file.write_text(
                    f"opengist-home: {self.data_dir}\n"
                    f'db-uri: "{dsn}"\n'
                    'http.host: "127.0.0.1"\n'
                    "http.port: 8458\n"
                    "ssh.git-enabled: disabled\n",
                    encoding="utf-8",
                )
                res = self.run_script("install", TEST_VERSION="1.16.0", AF_OPENGIST_ALLOW_SIGNUP="true")
                self.assertNotEqual(res.returncode, 0)
                self.assertIn("peer auth", res.stderr)
                self.assertIn("pg_hba.conf", res.stderr)
                self.assertIn("scram-sha-256", res.stderr)
                self.assertFalse((self.root / "systemctl.log").exists())

        # 2. Unix socket WITH password (pg_hba scram-sha-256/md5) succeeds and passes --host=/var/run/postgresql
        (self.root / "commands.jsonl").unlink(missing_ok=True)
        self.config_file.write_text(
            f"opengist-home: {self.data_dir}\n"
            'db-uri: "postgres://oguser:SockPass123!@/opengist?socket=/var/run/postgresql"\n'
            'http.host: "127.0.0.1"\n'
            "http.port: 8458\n"
            "ssh.git-enabled: disabled\n",
            encoding="utf-8",
        )
        res_ok = self.run_script("install", TEST_VERSION="1.16.0", AF_OPENGIST_ALLOW_SIGNUP="true")
        self.assertEqual(res_ok.returncode, 0, res_ok.stdout + res_ok.stderr)
        pg_calls = [c for c in self.read_commands() if c["cmd"] == "pg_dump"]
        self.assertTrue(pg_calls)
        self.assertIn("--host=/var/run/postgresql", pg_calls[0]["args"])
        self.assertTrue(pg_calls[0]["has_pgpassword"])
        self.assertNotIn("SockPass123!", res_ok.stdout + res_ok.stderr + (self.root / "commands.jsonl").read_text(encoding="utf-8"))

    def test_managed_paths_reject_systemd_specifiers_and_disallowed_chars(self):
        self.config_dir.mkdir(parents=True, exist_ok=True)
        bad_homes = [
            f"{self.root}/srv/og%u",
            f"{self.root}/srv/og%i",
            f"{self.root}/srv/og\\sub",
            f'{self.root}/srv/og"q',
            f"{self.root}/srv/og$HOME",
            f"{self.root}/srv/og;id",
            f"{self.root}/srv/og#1",
            f"{self.root}/srv//opengist",
            f"{self.root}/srv/opengist/.",
            f"{self.root}/srv/./opengist",
        ]
        for bad_home in bad_homes:
            with self.subTest(bad_home=bad_home):
                (self.root / "commands.jsonl").unlink(missing_ok=True)
                self.config_file.write_text(
                    f"opengist-home: '{bad_home}'\n"
                    "db-uri: opengist.db\n"
                    'http.host: "127.0.0.1"\n'
                    "http.port: 8458\n"
                    "ssh.git-enabled: disabled\n",
                    encoding="utf-8",
                )
                res = self.run_script("install", TEST_VERSION="1.16.0")
                self.assertNotEqual(res.returncode, 0, f"Must reject {bad_home!r}")
                self.assertIn("Disallowed", res.stderr)
                cmds = [c["cmd"] for c in self.read_commands()]
                self.assertTrue(set(cmds).issubset({"dpkg", "id"}), f"Unexpected commands before refusal: {cmds}")
                self.assertFalse(self.binary.exists())
                self.assertFalse(self.lock_file.exists())

        # Also reject systemd specifiers or // in SQLite file:// or relative db-uri
        for bad_uri in (
            f"file://{self.root}/srv/og%u/og.db",
            f"file://{self.root}/srv/og//og.db",
            "sub%u/og.db",
        ):
            with self.subTest(bad_uri=bad_uri):
                (self.root / "commands.jsonl").unlink(missing_ok=True)
                self.config_file.write_text(
                    f"opengist-home: {self.data_dir}\n"
                    f"db-uri: '{bad_uri}'\n"
                    'http.host: "127.0.0.1"\n'
                    "http.port: 8458\n"
                    "ssh.git-enabled: disabled\n",
                    encoding="utf-8",
                )
                res = self.run_script("install", TEST_VERSION="1.16.0")
                self.assertNotEqual(res.returncode, 0, f"Must reject {bad_uri!r}")
                self.assertIn("Disallowed", res.stderr)
                cmds = [c["cmd"] for c in self.read_commands()]
                self.assertTrue(set(cmds).issubset({"dpkg", "id"}), f"Unexpected commands before refusal: {cmds}")
                self.assertFalse(self.binary.exists())
                self.assertFalse(self.lock_file.exists())

    def test_untrusted_ancestor_directory_refused(self):
        stat_map_file, fchown_log, write_stat_map = self._install_root_ownership_python_wrapper()
        self.config_dir.mkdir(parents=True, exist_ok=True)
        self.config_dir.chmod(0o755)
        (self.root / "srv").mkdir(exist_ok=True)
        (self.root / "srv").chmod(0o755)

        # 1. User-owned ancestor (/srv/alice owned by uid 1000) -> refused before any mutation
        alice_dir = self.root / "srv/alice"
        alice_leaf = alice_dir / "og"
        alice_leaf.mkdir(parents=True, exist_ok=True)
        alice_dir.chmod(0o755)
        alice_leaf.chmod(0o755)
        write_stat_map({self.config_dir: 0, alice_dir: 1000, alice_leaf: 0})
        self.config_file.write_text(
            f"opengist-home: {alice_leaf}\n"
            "db-uri: opengist.db\n"
            'http.host: "127.0.0.1"\n'
            "http.port: 8458\n"
            "ssh.git-enabled: disabled\n",
            encoding="utf-8",
        )
        res_alice = self.run_script("install", TEST_VERSION="1.16.0", TEST_STAT_MAP_FILE=str(stat_map_file))
        self.assertNotEqual(res_alice.returncode, 0)
        self.assertIn("Refusing untrusted ancestor directory", res_alice.stderr)
        self.assertIn(str(alice_dir), res_alice.stderr)
        self.assertFalse(fchown_log.exists())
        self.assertFalse(self.binary.exists())

        # 2. Group-writable (0775), world-writable (0757), and sticky (01755) root ancestors -> all refused
        for label, bad_mode in (("group-writable", 0o775), ("world-writable", 0o757), ("sticky", 0o1755)):
            with self.subTest(ancestor_mode=label):
                anc = self.root / f"srv/anc-{label}"
                leaf = anc / "og"
                anc.mkdir(parents=True, exist_ok=True)
                anc.chmod(bad_mode)
                write_stat_map({self.config_dir: 0, anc: 0})
                self.config_file.write_text(
                    f"opengist-home: {leaf}\n"
                    "db-uri: opengist.db\n"
                    'http.host: "127.0.0.1"\n'
                    "http.port: 8458\n"
                    "ssh.git-enabled: disabled\n",
                    encoding="utf-8",
                )
                res = self.run_script("install", TEST_VERSION="1.16.0", TEST_STAT_MAP_FILE=str(stat_map_file))
                self.assertNotEqual(res.returncode, 0, f"Must refuse {label} ancestor")
                self.assertIn("Refusing untrusted ancestor directory", res.stderr)
                self.assertIn(str(anc), res.stderr)
                self.assertFalse(leaf.exists())
                self.assertFalse(self.binary.exists())

        # 3. Clean root-owned 0755 ancestor succeeds
        clean_anc = self.root / "srv/anc-clean"
        clean_leaf = clean_anc / "og"
        clean_anc.mkdir(parents=True, exist_ok=True)
        clean_anc.chmod(0o755)
        write_stat_map({self.config_dir: 0, clean_anc: 0})
        self.config_file.write_text(
            f"opengist-home: {clean_leaf}\n"
            "db-uri: opengist.db\n"
            'http.host: "127.0.0.1"\n'
            "http.port: 8458\n"
            "ssh.git-enabled: disabled\n",
            encoding="utf-8",
        )
        res_clean = self.run_script("install", TEST_VERSION="1.16.0", TEST_STAT_MAP_FILE=str(stat_map_file))
        self.assertEqual(res_clean.returncode, 0, res_clean.stdout + res_clean.stderr)
        self.assertTrue((clean_leaf / "opengist.db").is_file())

    def test_nits_reserved_case_prerelease_numeric_armv6_and_exact_already_exists(self):
        # 1. Reserved username check matches upstream case-sensitivity:
        #    "API" and "Healthcheck" succeed; lowercase "api" fails.
        res_upper = self.run_script("install", TEST_VERSION="1.16.0", MASTER_USER="API")
        self.assertEqual(res_upper.returncode, 0, res_upper.stdout + res_upper.stderr)
        self.assertEqual(self.read_seed_events()[0]["username"], "API")

        self.run_script("remove", DELETE_DATA="true")
        res_lower = self.run_script("install", TEST_VERSION="1.16.0", MASTER_USER="api")
        self.assertNotEqual(res_lower.returncode, 0)
        self.assertIn("reserved Opengist route name", res_lower.stderr)

        # 2. Prerelease numeric comparison: rc10 > rc9, rc9 < rc10, 1.16.0-rc10 < 1.16.0, 1.16.1-rc1 >= 1.16.0
        installer_src = (ROOT / "packages/package/install/installpackage-opengist").read_text(encoding="utf-8")
        fn_start = installer_src.index("opengist_version_meets_minimum() {")
        fn_end = installer_src.index("\n}\n", fn_start) + 3
        fn_def = installer_src[fn_start:fn_end]
        for v1, v2, expected_rc in (
            ("1.16.0-rc10", "1.16.0-rc9", 0),
            ("1.16.0-rc9", "1.16.0-rc10", 1),
            ("1.16.0-rc.10", "1.16.0-rc.9", 0),
            ("1.16.0-rc.9", "1.16.0-rc.10", 1),
            ("1.16.0-rc10", "1.16.0", 1),
            ("1.16.1-rc1", "1.16.0", 0),
        ):
            with self.subTest(v1=v1, v2=v2):
                proc = subprocess.run(
                    ["bash", "-c", f'{fn_def}\nopengist_version_meets_minimum "$1" "$2"', "_", v1, v2],
                    env=dict(self.base_env),
                    capture_output=True,
                    text=True,
                    timeout=30,
                )
                self.assertEqual(proc.returncode, expected_rc, f"{v1} vs {v2}: {proc.stderr}")

        # 3. armhf + uname -m armv6l selects linux-armv6; armv7l selects linux-armv7
        for uname_m, expected_asset in (
            ("armv6l", "opengist1.16.0-linux-armv6.tar.gz"),
            ("armv7l", "opengist1.16.0-linux-armv7.tar.gz"),
        ):
            with self.subTest(uname_m=uname_m):
                self.run_script("remove", DELETE_DATA="true")
                (self.root / "commands.jsonl").unlink(missing_ok=True)
                res_arm = self.run_script("install", TEST_VERSION="1.16.0", TEST_ARCH="armhf", TEST_UNAME_M=uname_m)
                self.assertEqual(res_arm.returncode, 0, res_arm.stdout + res_arm.stderr)
                urls = [c.get("url", "") for c in self.read_commands() if c["cmd"] == "curl"]
                self.assertTrue(any(expected_asset in u for u in urls), f"Expected {expected_asset} in {urls}")

        # 4. Seed output containing benign "already exists" text does NOT false-positive
        self.run_script("remove", DELETE_DATA="true")
        (self.root / ".mock-create-user-mode").write_text("benign-already-exists\n", encoding="utf-8")
        res_benign = self.run_script("install", TEST_VERSION="1.16.0")
        self.assertEqual(res_benign.returncode, 0, res_benign.stdout + res_benign.stderr)
        self.assertTrue(self.lock_file.is_file())

    def _set_foreign_listeners(self, listeners):
        foreign_path = self.root / ".mock-foreign-listeners.json"
        if listeners:
            foreign_path.write_text(json.dumps(listeners), encoding="utf-8")
        else:
            foreign_path.unlink(missing_ok=True)
        subprocess.run(
            [str(self.root / "mock-bin/sync_fake_proc.py"), "sync"],
            env=dict(self.base_env),
            check=True,
            timeout=30,
        )

    def test_listener_ownership_foreign_refused_owned_and_lan_bind_ok(self):
        # 1. Foreign listener on 127.0.0.1:8458 BEFORE restart -> refused before systemctl restart
        self._set_foreign_listeners([{"pid": 9876, "addr": "127.0.0.1", "port": 8458}])
        (self.root / "systemctl.log").unlink(missing_ok=True)
        res_pre = self.run_script("install", TEST_VERSION="1.16.0")
        self.assertNotEqual(res_pre.returncode, 0, "Foreign pre-start listener must be refused")
        self.assertIn("foreign process is already listening", res_pre.stderr)
        self.assertFalse(self.lock_file.exists())
        self.assertFalse(self.binary.exists())
        sys_log = (self.root / "systemctl.log").read_text(encoding="utf-8") if (self.root / "systemctl.log").exists() else ""
        self.assertNotIn("restart af-opengist", sys_log)

        # 2. Foreign squatter answering 200 AFTER start (foreign MainPID) -> refused & rolled back
        self._set_foreign_listeners([])
        res_post = self.run_script("install", TEST_VERSION="1.16.0", TEST_FAILURE="foreign-after-start")
        self.assertNotEqual(res_post.returncode, 0, "Foreign listener after start must be refused")
        self.assertIn("not exclusively owned by active af-opengist.service", res_post.stderr)
        self.assertFalse(self.lock_file.exists())
        self.assertFalse(self.version_file.exists())
        self.assertFalse(self.binary.exists())

        # 3. Unreadable /proc/net/tcp -> fails closed before restart
        (self.proc_root / "net/tcp").unlink(missing_ok=True)
        res_noproc = self.run_script("install", TEST_VERSION="1.16.0", TEST_PROC_UNREADABLE="1")
        self.assertNotEqual(res_noproc.returncode, 0, "Missing /proc/net/tcp must fail closed")
        self.assertIn("unable to verify port", res_noproc.stderr)
        self.assertFalse(self.lock_file.exists())

        # Restore fake /proc cleanly
        self._set_foreign_listeners([])

        # 4. Owned loopback listener succeeds, and http.host=localhost probes 127.0.0.1 (never localhost)
        self.config_dir.mkdir(parents=True, exist_ok=True)
        self.config_file.write_text(
            f"opengist-home: {self.data_dir}\n"
            "db-uri: opengist.db\n"
            'http.host: "localhost"\n'
            "http.port: 8458\n"
            "ssh.git-enabled: disabled\n",
            encoding="utf-8",
        )
        (self.root / "readiness.log").unlink(missing_ok=True)
        res_local = self.run_script("install", TEST_VERSION="1.16.0")
        self.assertEqual(res_local.returncode, 0, res_local.stdout + res_local.stderr)
        self.assertTrue(self.lock_file.is_file())
        readiness = (self.root / "readiness.log").read_text(encoding="utf-8")
        self.assertIn("http://127.0.0.1:8458/healthcheck", readiness)
        self.assertNotIn("localhost", readiness)

        # 5. LAN bind (AF_BIND_ADDRESS=192.168.1.10 -> 0A01A8C0) with explicit direct-bind opt-in:
        #    - Unrelated listener on 192.0.2.10 (0A0200C0) does NOT block 192.168.1.10 -> succeeds!
        self.run_script("remove", DELETE_DATA="true")
        self._set_foreign_listeners([{"pid": 9877, "addr": "192.0.2.10", "port": 8458}])
        (self.root / "readiness.log").unlink(missing_ok=True)
        res_lan_ok = self.run_script(
            "install",
            TEST_VERSION="1.16.0",
            AF_BIND_ADDRESS="192.168.1.10",
            AF_OPENGIST_ALLOW_DIRECT_BIND="1",
        )
        self.assertEqual(res_lan_ok.returncode, 0, res_lan_ok.stdout + res_lan_ok.stderr)
        self.assertTrue(self.lock_file.is_file())
        tcp_text = (self.proc_root / "net/tcp").read_text(encoding="utf-8")
        self.assertIn("0A01A8C0:210A", tcp_text)
        self.assertIn("0A0200C0:210A", tcp_text)
        self.assertIn("http://192.168.1.10:8458/healthcheck", (self.root / "readiness.log").read_text(encoding="utf-8"))

        #    - Foreign wildcard 0.0.0.0 listener on port 8458 blocks LAN bind 192.168.1.10 -> refused!
        self.run_script("remove", DELETE_DATA="true")
        self._set_foreign_listeners([{"pid": 9878, "addr": "0.0.0.0", "port": 8458}])
        res_lan_wc = self.run_script(
            "install",
            TEST_VERSION="1.16.0",
            AF_BIND_ADDRESS="192.168.1.10",
            AF_OPENGIST_ALLOW_DIRECT_BIND="1",
        )
        self.assertNotEqual(res_lan_wc.returncode, 0, "Foreign 0.0.0.0 listener must block LAN bind")
        self.assertIn("foreign process is already listening", res_lan_wc.stderr)
        self.assertFalse(self.lock_file.exists())

    def test_valid_upstream_config_extra_keys_accepted_in_pyyaml_and_fallback(self):
        has_pyyaml = self._has_pyyaml()
        cfg = (
            f"opengist-home: {self.data_dir}\n"
            "db-uri: opengist.db\n"
            'http.host: "127.0.0.1"\n'
            "http.port: 8458\n"
            "ssh.git-enabled: disabled\n"
            "unix-socket-permissions: 0666\n"
            "custom.name: 2026-01-01\n"
            "custom.static-links:\n"
            "  - name: Documentation\n"
            "    path: /docs\n"
            "  - name: Status\n"
            "    path: /status\n"
        )
        for parser_mode in ("pyyaml", "line-fallback"):
            with self.subTest(parser_mode=parser_mode):
                if parser_mode == "pyyaml" and not has_pyyaml:
                    self.skipTest("PyYAML not installed in test python3 -I environment")
                self.run_script("remove", DELETE_DATA="true")
                self.config_dir.mkdir(parents=True, exist_ok=True)
                self.config_file.write_text(cfg, encoding="utf-8")
                res = self._run_installer_yaml_mode(parser_mode, TEST_VERSION="1.16.0")
                self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
                self.assertTrue(self.lock_file.is_file())
                # Extra upstream settings preserved untouched
                saved = self.config_file.read_text(encoding="utf-8")
                self.assertIn("unix-socket-permissions: 0666", saved)
                self.assertIn("custom.name: 2026-01-01", saved)
                self.assertIn("custom.static-links:", saved)

    def test_nested_opengist_home_under_default_rejected_early(self):
        self.config_dir.mkdir(parents=True, exist_ok=True)
        nested_home = self.data_dir / "nested-sub"
        self.config_file.write_text(
            f"opengist-home: {nested_home}\n"
            "db-uri: opengist.db\n"
            'http.host: "127.0.0.1"\n'
            "http.port: 8458\n"
            "ssh.git-enabled: disabled\n",
            encoding="utf-8",
        )
        (self.root / "commands.jsonl").unlink(missing_ok=True)
        res = self.run_script("install", TEST_VERSION="1.16.0")
        self.assertNotEqual(res.returncode, 0, "opengist-home nested under /var/lib/opengist/ must be rejected early")
        self.assertIn("Refusing nested opengist-home", res.stderr)
        cmds = [c["cmd"] for c in self.read_commands()]
        self.assertTrue(set(cmds).issubset({"dpkg", "id"}), f"Unexpected commands before refusal: {cmds}")
        self.assertFalse(self.binary.exists())
        self.assertFalse(self.lock_file.exists())

    def test_leading_zero_http_port_rejected_in_pyyaml_and_fallback(self):
        has_pyyaml = self._has_pyyaml()
        self.config_dir.mkdir(parents=True, exist_ok=True)
        for parser_mode in ("pyyaml", "line-fallback"):
            if parser_mode == "pyyaml" and not has_pyyaml:
                continue
            for bad_port in ("010000", "020412", '"010000"', "'08458'", "08458"):
                with self.subTest(parser_mode=parser_mode, bad_port=bad_port):
                    self.config_file.write_text(
                        f"opengist-home: {self.data_dir}\n"
                        "db-uri: opengist.db\n"
                        'http.host: "127.0.0.1"\n'
                        f"http.port: {bad_port}\n"
                        "ssh.git-enabled: disabled\n",
                        encoding="utf-8",
                    )
                    res = self._run_installer_yaml_mode(parser_mode, TEST_VERSION="1.16.0")
                    self.assertNotEqual(res.returncode, 0, f"Leading-zero http.port {bad_port} must be rejected in {parser_mode}")
                    self.assertIn("http.port", res.stderr)
                    self.assertFalse(self.lock_file.exists())

    def test_error_redaction_file_uri_and_fallback_backslash_escape(self):
        self.config_dir.mkdir(parents=True, exist_ok=True)
        log_path = self.root / "var/log/aetherflow/install-opengist.log"

        # 1. file://user:pass@host/path.db must not leak credentials in error/logs
        log_path.unlink(missing_ok=True)
        self.config_file.write_text(
            f"opengist-home: {self.data_dir}\n"
            'db-uri: "file://alice:SuperSecretFilePass99@db.local/opengist.db"\n'
            'http.host: "127.0.0.1"\n'
            "http.port: 8458\n"
            "ssh.git-enabled: disabled\n",
            encoding="utf-8",
        )
        res_file = self.run_script("install", TEST_VERSION="1.16.0")
        self.assertNotEqual(res_file.returncode, 0)
        self.assertIn("Disallowed", res_file.stderr)
        log_text = log_path.read_text(encoding="utf-8") if log_path.exists() else ""
        for blob in (res_file.stdout, res_file.stderr, log_text):
            self.assertNotIn("SuperSecretFilePass99", blob)
            self.assertNotIn("alice:", blob)

        # 2. Fallback backslash escape error must NOT print the escaped character
        log_path.unlink(missing_ok=True)
        self.config_file.write_text(
            f"opengist-home: {self.data_dir}\n"
            r'db-uri: "postgres://og:pw\qBackslashSecret@127.0.0.1:5432/og"' + "\n"
            'http.host: "127.0.0.1"\n'
            "http.port: 8458\n"
            "ssh.git-enabled: disabled\n",
            encoding="utf-8",
        )
        res_esc = self._run_installer_yaml_mode("line-fallback", TEST_VERSION="1.16.0")
        self.assertNotEqual(res_esc.returncode, 0)
        self.assertIn("Unsupported backslash escape in double-quoted value for 'db-uri'", res_esc.stderr)
        log_text = log_path.read_text(encoding="utf-8") if log_path.exists() else ""
        for blob in (res_esc.stdout, res_esc.stderr, log_text):
            self.assertNotIn(r"\q", blob)
            self.assertNotIn("BackslashSecret", blob)

    def test_db_uri_host_query_param_refused(self):
        (self.root / ".svc-af-opengist.running").touch()
        self.config_dir.mkdir(parents=True, exist_ok=True)
        cases = [
            ("pg-host-socket-with-pass", "postgres://oguser:PgPass!@/opengist?host=/var/run/postgresql"),
            ("pg-host-socket-no-pass", "postgres://oguser@/opengist?host=/var/run/postgresql"),
            ("pg-host-tcp", "postgres://oguser:PgPass!@/opengist?host=127.0.0.1"),
            ("mysql-host-tcp", "mysql://oguser:MyPass!@/opengist?host=127.0.0.1"),
        ]
        for label, dsn in cases:
            with self.subTest(case=label):
                (self.root / "systemctl.log").unlink(missing_ok=True)
                self.config_file.write_text(
                    f"opengist-home: {self.data_dir}\n"
                    f'db-uri: "{dsn}"\n'
                    'http.host: "127.0.0.1"\n'
                    "http.port: 8458\n"
                    "ssh.git-enabled: disabled\n",
                    encoding="utf-8",
                )
                res = self.run_script("install", TEST_VERSION="1.16.0", AF_OPENGIST_ALLOW_SIGNUP="true")
                self.assertNotEqual(res.returncode, 0, f"{label} must be refused")
                self.assertIn("?host=", res.stderr)
                self.assertFalse((self.root / "systemctl.log").exists(), "Service must not be stopped")

    def test_exposed_ssh_builtin_and_metrics_warn_without_mutating_config(self):
        # 1. Pre-provisioned ssh.git-enabled: builtin (default ssh.host 0.0.0.0) + metrics.enabled: true (0.0.0.0)
        #    -> emits visible [WARN] for both and preserves config untouched!
        self.config_dir.mkdir(parents=True, exist_ok=True)
        self.config_file.write_text(
            f"opengist-home: {self.data_dir}\n"
            "db-uri: opengist.db\n"
            'http.host: "127.0.0.1"\n'
            "http.port: 8458\n"
            "ssh.git-enabled: builtin\n"
            'ssh.host: "0.0.0.0"\n'
            "metrics.enabled: true\n"
            'metrics.host: "0.0.0.0"\n',
            encoding="utf-8",
        )
        res_exp = self.run_script("install", TEST_VERSION="1.16.0")
        self.assertEqual(res_exp.returncode, 0, res_exp.stdout + res_exp.stderr)
        self.assertIn("[WARN]", res_exp.stderr)
        self.assertIn("ssh.git-enabled: builtin", res_exp.stderr)
        self.assertIn("0.0.0.0:2222", res_exp.stderr)
        self.assertIn("metrics.enabled: true", res_exp.stderr)
        self.assertIn("0.0.0.0:6158", res_exp.stderr)
        self.assertIn("without automatic firewall sync", res_exp.stderr)
        # Config must NOT be silently changed
        self.assertEqual(self.read_yaml_key("ssh.git-enabled"), "builtin")
        self.assertEqual(self.read_yaml_key("ssh.host"), "0.0.0.0")
        self.assertEqual(self.read_yaml_key("metrics.enabled"), "true")
        self.assertEqual(self.read_yaml_key("metrics.host"), "0.0.0.0")

        # 2. Omitted ssh.host / metrics.host default to 0.0.0.0 upstream -> also warns
        self.config_file.write_text(
            f"opengist-home: {self.data_dir}\n"
            "db-uri: opengist.db\n"
            'http.host: "127.0.0.1"\n'
            "http.port: 8458\n"
            "ssh.git-enabled: builtin\n"
            "metrics.enabled: true\n",
            encoding="utf-8",
        )
        res_def = self.run_script("install", TEST_VERSION="1.16.0", AF_PACKAGE_ACTION="reinstall")
        self.assertEqual(res_def.returncode, 0, res_def.stdout + res_def.stderr)
        self.assertIn("0.0.0.0:2222", res_def.stderr)
        self.assertIn("0.0.0.0:6158", res_def.stderr)

        # 3. Loopback-bound ssh.host and metrics.host -> no exposure warnings
        self.config_file.write_text(
            f"opengist-home: {self.data_dir}\n"
            "db-uri: opengist.db\n"
            'http.host: "127.0.0.1"\n'
            "http.port: 8458\n"
            "ssh.git-enabled: builtin\n"
            'ssh.host: "127.0.0.1"\n'
            "metrics.enabled: true\n"
            'metrics.host: "127.0.0.1"\n',
            encoding="utf-8",
        )
        res_lo = self.run_script("install", TEST_VERSION="1.16.0", AF_PACKAGE_ACTION="reinstall")
        self.assertEqual(res_lo.returncode, 0, res_lo.stdout + res_lo.stderr)
        self.assertNotIn("without automatic firewall sync", res_lo.stderr)

    def test_direct_bind_policy_refused_by_default_and_opt_in_blocks_127_squatter(self):
        # 1. Invalid AF_OPENGIST_ALLOW_DIRECT_BIND value rejected early
        res_bad_flag = self.run_script("install", AF_OPENGIST_ALLOW_DIRECT_BIND="maybe")
        self.assertNotEqual(res_bad_flag.returncode, 0)
        self.assertIn("Invalid AF_OPENGIST_ALLOW_DIRECT_BIND", res_bad_flag.stderr)
        self.assertFalse((self.root / "commands.jsonl").exists())

        # 2. Specific non-loopback IPs, ::1, and 127.0.0.x refused early by default (AF_BIND_ADDRESS)
        (self.root / ".svc-af-opengist.running").touch()
        for addr in ("192.168.1.10", "127.0.0.2", "::1", "[::1]", "2001:db8::1"):
            with self.subTest(af_bind=addr):
                (self.root / "commands.jsonl").unlink(missing_ok=True)
                (self.root / "systemctl.log").unlink(missing_ok=True)
                res = self.run_script("install", TEST_VERSION="1.16.0", AF_BIND_ADDRESS=addr)
                self.assertNotEqual(res.returncode, 0, f"{addr} must be refused without opt-in")
                self.assertIn("127.0.0.1", res.stderr)
                self.assertIn("AF_OPENGIST_ALLOW_DIRECT_BIND=1", res.stderr)
                cmds = [c["cmd"] for c in self.read_commands()]
                self.assertTrue(set(cmds).issubset({"dpkg", "id"}), f"Unexpected commands before refusal: {cmds}")
                self.assertFalse((self.root / "systemctl.log").exists(), "Service must not be stopped")

        # 3. Retained non-loopback / ::1 / 127.0.0.x http.host refused early by default
        self.config_dir.mkdir(parents=True, exist_ok=True)
        for kept_host in ("192.168.1.10", "127.0.0.2", "::1"):
            with self.subTest(kept_host=kept_host):
                (self.root / "commands.jsonl").unlink(missing_ok=True)
                (self.root / "systemctl.log").unlink(missing_ok=True)
                self.config_file.write_text(
                    f"opengist-home: {self.data_dir}\n"
                    "db-uri: opengist.db\n"
                    f'http.host: "{kept_host}"\n'
                    "http.port: 8458\n"
                    "ssh.git-enabled: disabled\n",
                    encoding="utf-8",
                )
                res = self.run_script("install", TEST_VERSION="1.16.0")
                self.assertNotEqual(res.returncode, 0, f"Kept {kept_host} must be refused without opt-in")
                self.assertIn("AF_OPENGIST_ALLOW_DIRECT_BIND=1", res.stderr)
                cmds = [c["cmd"] for c in self.read_commands()]
                self.assertTrue(set(cmds).issubset({"dpkg", "id"}), f"Unexpected commands before refusal: {cmds}")
                self.assertFalse((self.root / "systemctl.log").exists(), "Service must not be stopped")

        # 4. Wildcards (0.0.0.0 and ::) are allowed by default without AF_OPENGIST_ALLOW_DIRECT_BIND
        (self.root / ".svc-af-opengist.running").unlink(missing_ok=True)
        for wc in ("0.0.0.0", "::", "[::]"):
            with self.subTest(wildcard_allowed=wc):
                self.run_script("remove", DELETE_DATA="true")
                self._set_foreign_listeners([])
                res = self.run_script("install", TEST_VERSION="1.16.0", AF_BIND_ADDRESS=wc)
                self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
                expected_written = "::" if wc == "[::]" else wc
                self.assertEqual(self.read_yaml_key("http.host"), expected_written)
                self.assertTrue(self.lock_file.is_file())

        # 5. Direct-bind opt-in: foreign 127.0.0.1 listener BEFORE restart is refused before restart
        self.run_script("remove", DELETE_DATA="true")
        self._set_foreign_listeners([{"pid": 9876, "addr": "127.0.0.1", "port": 8458}])
        (self.root / "systemctl.log").unlink(missing_ok=True)
        res_pre127 = self.run_script(
            "install",
            TEST_VERSION="1.16.0",
            AF_BIND_ADDRESS="192.168.1.10",
            AF_OPENGIST_ALLOW_DIRECT_BIND="1",
        )
        self.assertNotEqual(res_pre127.returncode, 0, "Foreign 127.0.0.1 listener must be refused under direct-bind opt-in")
        self.assertIn("foreign process is already listening", res_pre127.stderr)
        self.assertIn("127.0.0.1", res_pre127.stderr)
        sys_log = (self.root / "systemctl.log").read_text(encoding="utf-8") if (self.root / "systemctl.log").exists() else ""
        self.assertNotIn("restart af-opengist", sys_log)
        self.assertFalse(self.lock_file.exists())

        # 6. Direct-bind opt-in: foreign 127.0.0.1 squatter appearing AFTER start is refused & rolled back
        self._set_foreign_listeners([])
        res_post127 = self.run_script(
            "install",
            TEST_VERSION="1.16.0",
            AF_BIND_ADDRESS="192.168.1.10",
            AF_OPENGIST_ALLOW_DIRECT_BIND="1",
            TEST_FAILURE="foreign-127-after-start",
        )
        self.assertNotEqual(res_post127.returncode, 0, "Post-start foreign 127.0.0.1 squatter must be refused")
        self.assertIn("foreign process is already listening", res_post127.stderr)
        self.assertIn("127.0.0.1", res_post127.stderr)
        self.assertFalse(self.lock_file.exists())
        self.assertFalse(self.binary.exists())

        # 7. Direct-bind opt-in succeeds cleanly with gateway warning when 127.0.0.1 is free
        self._set_foreign_listeners([])
        self.config_dir.mkdir(parents=True, exist_ok=True)
        self.config_file.write_text(
            f"opengist-home: {self.data_dir}\n"
            "db-uri: opengist.db\n"
            'http.host: "192.168.1.10"\n'
            "http.port: 8458\n"
            "ssh.git-enabled: disabled\n",
            encoding="utf-8",
        )
        res_kept_ok = self.run_script("install", TEST_VERSION="1.16.0", AF_OPENGIST_ALLOW_DIRECT_BIND="1")
        self.assertEqual(res_kept_ok.returncode, 0, res_kept_ok.stdout + res_kept_ok.stderr)
        self.assertIn("[WARN]", res_kept_ok.stderr)
        self.assertIn("gateway route will not work", res_kept_ok.stderr)
        self.assertTrue(self.lock_file.is_file())

    def test_fallback_rejects_multiline_unread_values_and_post_write_pyyaml_verifies(self):
        has_pyyaml = self._has_pyyaml()
        self.config_dir.mkdir(parents=True, exist_ok=True)

        # 1. Fallback rejects multi-line quoted and flow values under unread keys
        multiline_unread_cases = [
            (
                "unclosed-dquote",
                f'opengist-home: {self.data_dir}\ncustom.desc: "hello\nhttp.host: 127.0.0.1\n"\nhttp.host: "0.0.0.0"\nhttp.port: 8458\nssh.git-enabled: disabled\n',
                "custom.desc",
            ),
            (
                "unclosed-squote",
                f"opengist-home: {self.data_dir}\ncustom.desc: 'hello\nhttp.host: 127.0.0.1\n'\nhttp.host: \"0.0.0.0\"\nhttp.port: 8458\nssh.git-enabled: disabled\n",
                "custom.desc",
            ),
            (
                "unclosed-flow-seq",
                f'opengist-home: {self.data_dir}\ncustom.links: [\n  "a"\n]\nhttp.host: "127.0.0.1"\nhttp.port: 8458\nssh.git-enabled: disabled\n',
                "custom.links",
            ),
            (
                "unclosed-flow-map",
                f'opengist-home: {self.data_dir}\ncustom.meta: {{\n  a: 1\n}}\nhttp.host: "127.0.0.1"\nhttp.port: 8458\nssh.git-enabled: disabled\n',
                "custom.meta",
            ),
            (
                "flow-seq-bracket-in-quote",
                f'opengist-home: {self.data_dir}\ncustom.links: ["a]"\n]\nhttp.host: "127.0.0.1"\nhttp.port: 8458\nssh.git-enabled: disabled\n',
                "custom.links",
            ),
            (
                "indented-unclosed-dquote",
                f'opengist-home: {self.data_dir}\ncustom.static-links:\n  - name: "unclosed\nhttp.host: 127.0.0.1\n"\nhttp.host: "0.0.0.0"\nhttp.port: 8458\nssh.git-enabled: disabled\n',
                "custom.static-links",
            ),
        ]
        for label, cfg_text, expected_key in multiline_unread_cases:
            with self.subTest(case=label):
                self.config_file.write_text(cfg_text, encoding="utf-8")
                res = self._run_installer_yaml_mode("line-fallback", TEST_VERSION="1.16.0")
                self.assertNotEqual(res.returncode, 0, f"Fallback must reject {label}")
                self.assertIn(expected_key, res.stderr)
                self.assertIn("python3-yaml", res.stderr)
                self.assertFalse(self.lock_file.exists())

        # 2. Valid single-line quoted/flow unread values and unread block scalars still pass fallback
        if has_pyyaml:
            self.run_script("remove", DELETE_DATA="true")
            self.config_dir.mkdir(parents=True, exist_ok=True)
            self.config_file.write_text(
                f"opengist-home: {self.data_dir}\n"
                "db-uri: opengist.db\n"
                'http.host: "127.0.0.1"\n'
                "http.port: 8458\n"
                "ssh.git-enabled: disabled\n"
                'custom.name: "My \\"Quoted\\" Gist"\n'
                "custom.alt: 'It''s fine'\n"
                'custom.tags: [a, "b]c"] # inline comment\n'
                'custom.meta: {k: "v}x"}\n'
                "custom.banner: |\n"
                '  "literal quote inside block scalar\n',
                encoding="utf-8",
            )
            res_ok = self._run_installer_yaml_mode("line-fallback", TEST_VERSION="1.16.0")
            self.assertEqual(res_ok.returncode, 0, res_ok.stdout + res_ok.stderr)
            self.assertTrue(self.lock_file.is_file())

        # 3. Post-write verification fails closed when PyYAML is unavailable after apt-get
        self.run_script("remove", DELETE_DATA="true")
        (self.root / "systemctl.log").unlink(missing_ok=True)
        res_nopy = self._run_installer_yaml_mode("no-pyyaml-anywhere", TEST_VERSION="1.16.0")
        self.assertNotEqual(res_nopy.returncode, 0, "Post-write verify must require PyYAML")
        self.assertIn("PyYAML (python3-yaml) is required", res_nopy.stderr)
        self.assertIn("Post-write PyYAML verification failed", res_nopy.stderr)
        sys_log = (self.root / "systemctl.log").read_text(encoding="utf-8") if (self.root / "systemctl.log").exists() else ""
        self.assertNotIn("restart af-opengist", sys_log)
        self.assertFalse(self.lock_file.exists())

        # 4. Post-write PyYAML verification catches broken line-rewrite on multi-line http.host block scalar
        if has_pyyaml:
            self.run_script("remove", DELETE_DATA="true")
            self.config_dir.mkdir(parents=True, exist_ok=True)
            (self.root / "systemctl.log").unlink(missing_ok=True)
            self.config_file.write_text(
                f"opengist-home: {self.data_dir}\n"
                "db-uri: opengist.db\n"
                "http.host: >-\n"
                "  0.0.0.0\n"
                "http.port: 8458\n"
                "ssh.git-enabled: disabled\n",
                encoding="utf-8",
            )
            res_corrupt = self._run_installer_yaml_mode("pyyaml", TEST_VERSION="1.16.0")
            self.assertNotEqual(res_corrupt.returncode, 0, "Post-write PyYAML check must catch corrupted rewrite")
            self.assertIn("Post-write PyYAML verification failed", res_corrupt.stderr)
            sys_log = (self.root / "systemctl.log").read_text(encoding="utf-8") if (self.root / "systemctl.log").exists() else ""
            self.assertNotIn("restart af-opengist", sys_log)
            self.assertFalse(self.lock_file.exists())

    def test_pyyaml_explicit_tag_constructor_errors_never_leak_secrets(self):
        if not self._has_pyyaml():
            self.skipTest("PyYAML not installed in test python3 -I environment")
        self.config_dir.mkdir(parents=True, exist_ok=True)
        log_path = self.root / "var/log/aetherflow/install-opengist.log"
        cases = [
            (
                "explicit-int",
                f'opengist-home: {self.data_dir}\ndb-uri: opengist.db\nhttp.host: "127.0.0.1"\nhttp.port: 8458\nssh.git-enabled: disabled\nsecret-key: !!int "IntTagSecret999!"\n',
                "IntTagSecret999!",
            ),
            (
                "explicit-float",
                f'opengist-home: {self.data_dir}\ndb-uri: !!float "postgres://og:FloatTagSecret888!@127.0.0.1:5432/og"\nhttp.host: "127.0.0.1"\nhttp.port: 8458\nssh.git-enabled: disabled\n',
                "FloatTagSecret888!",
            ),
            (
                "explicit-bool",
                f'opengist-home: {self.data_dir}\ndb-uri: opengist.db\nhttp.host: "127.0.0.1"\nhttp.port: 8458\nssh.git-enabled: disabled\nsecret-key: !!bool "BoolTagSecret777!"\n',
                "BoolTagSecret777!",
            ),
        ]
        for label, cfg_text, secret in cases:
            with self.subTest(case=label):
                log_path.unlink(missing_ok=True)
                self.config_file.write_text(cfg_text, encoding="utf-8")
                res = self._run_installer_yaml_mode("pyyaml", TEST_VERSION="1.16.0")
                self.assertNotEqual(res.returncode, 0, f"{label} must fail closed")
                self.assertIn("Malformed or invalid YAML", res.stderr)
                log_text = log_path.read_text(encoding="utf-8") if log_path.exists() else ""
                for blob in (res.stdout, res.stderr, log_text):
                    self.assertNotIn(secret, blob, f"Secret leaked for {label}")
                    self.assertNotIn(secret.lower(), blob.lower(), f"Lowercased secret leaked for {label}")

    def test_exposure_warnings_cover_all_upstream_ssh_and_metrics_truthy_forms(self):
        has_pyyaml = self._has_pyyaml()
        ssh_truthy_vals = ("true", '"true"', "True", "t", '"T"', "1", '"1"', "yes", '"YES"', "on", '"On"', "builtin", '"BUILTIN"')
        metrics_truthy_vals = ("y", "Y", "yes", "Yes", "YES", "on", "On", "ON", "true", "True", "TRUE")
        falsy_pairs = (("false", "false"), ('"0"', "n"), ("f", "N"), ("no", "no"), ("off", "off"), ("disabled", "False"))

        # 1. Exhaustive matrix on read_opengist_config_metadata for both PyYAML and line-fallback
        #    (source common.sh once per parser mode and pair ssh + metrics checks to stay fast under load).
        src = (ROOT / "packages/package/install/installpackage-opengist").read_text(encoding="utf-8")
        fn_start = src.index("read_opengist_config_metadata() {")
        fn_end = src.index("\nrequire_opengist_listener_owned() {", fn_start)
        fn_def_pyyaml = src[fn_start:fn_end]
        fn_def_fallback = fn_def_pyyaml.replace(
            "    import yaml as _yaml",
            "    raise ImportError('forced fallback')",
        )
        self.config_dir.mkdir(parents=True, exist_ok=True)

        matrix_cases = []
        for idx, ssh_val in enumerate(ssh_truthy_vals):
            metrics_val = metrics_truthy_vals[idx % len(metrics_truthy_vals)]
            matrix_cases.append((f"truthy-{idx}", ssh_val, metrics_val, "0.0.0.0:2222", "0.0.0.0:6158"))
        for idx, (ssh_off, metrics_off) in enumerate(falsy_pairs):
            matrix_cases.append((f"falsy-{idx}", ssh_off, metrics_off, "", ""))

        case_files = []
        for label, ssh_val, metrics_val, exp_ssh, exp_metrics in matrix_cases:
            cfg_p = self.config_dir / f"matrix-{label}.yml"
            cfg_p.write_text(
                f'opengist-home: {self.data_dir}\ndb-uri: opengist.db\nhttp.host: "127.0.0.1"\nhttp.port: 8458\n'
                f"ssh.git-enabled: {ssh_val}\nmetrics.enabled: {metrics_val}\n",
                encoding="utf-8",
            )
            case_files.append((label, ssh_val, metrics_val, cfg_p, exp_ssh, exp_metrics))

        for parser_mode in ("pyyaml", "line-fallback"):
            if parser_mode == "pyyaml" and not has_pyyaml:
                continue
            fn_def = fn_def_pyyaml if parser_mode == "pyyaml" else fn_def_fallback
            loop_lines = [f'source "{self.root}/packages/common.sh"', fn_def]
            for label, _s, _m, cfg_p, _es, _em in case_files:
                loop_lines.append(f'printf "===%s===\\n" "{label}"')
                loop_lines.append(f'read_opengist_config_metadata "{cfg_p}" "{self.data_dir}" --no-secrets')
            proc = subprocess.run(
                ["bash", "-euo", "pipefail", "-c", "\n".join(loop_lines) + "\n"],
                env=dict(self.base_env),
                capture_output=True,
                text=True,
                timeout=120,
            )
            self.assertEqual(proc.returncode, 0, f"{parser_mode} matrix failed: {proc.stderr}")
            blocks = {}
            cur_label = None
            for line in proc.stdout.splitlines():
                if line.startswith("===") and line.endswith("==="):
                    cur_label = line[3:-3]
                    blocks[cur_label] = []
                elif cur_label is not None:
                    blocks[cur_label].append(line)
            for label, ssh_val, metrics_val, _cfg_p, exp_ssh, exp_metrics in case_files:
                with self.subTest(matrix=label, parser_mode=parser_mode, ssh_val=ssh_val, metrics_val=metrics_val):
                    lines = blocks[label]
                    self.assertEqual(lines[16], exp_ssh, f"SSH mismatch for {ssh_val!r}: {lines}")
                    self.assertEqual(lines[17], exp_metrics, f"Metrics mismatch for {metrics_val!r}: {lines}")

        # 2. End-to-end installer runs verifying visible [WARN] emission for representative forms
        for parser_mode in ("pyyaml", "line-fallback"):
            if parser_mode == "pyyaml" and not has_pyyaml:
                continue
            for ssh_val, metrics_val in (('"YES"', "Y"), ("1", "On")):
                with self.subTest(e2e="truthy", parser_mode=parser_mode, ssh_val=ssh_val, metrics_val=metrics_val):
                    self.config_file.write_text(
                        f"opengist-home: {self.data_dir}\n"
                        "db-uri: opengist.db\n"
                        'http.host: "127.0.0.1"\n'
                        "http.port: 8458\n"
                        f"ssh.git-enabled: {ssh_val}\n"
                        f"metrics.enabled: {metrics_val}\n",
                        encoding="utf-8",
                    )
                    res = self._run_installer_yaml_mode(parser_mode, TEST_VERSION="1.16.0", AF_PACKAGE_ACTION="reinstall")
                    self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
                    self.assertIn("ssh.git-enabled: builtin", res.stderr)
                    self.assertIn("0.0.0.0:2222", res.stderr)
                    self.assertIn("metrics.enabled: true", res.stderr)
                    self.assertIn("0.0.0.0:6158", res.stderr)

            self.config_file.write_text(
                f"opengist-home: {self.data_dir}\n"
                "db-uri: opengist.db\n"
                'http.host: "127.0.0.1"\n'
                "http.port: 8458\n"
                "ssh.git-enabled: f\n"
                "metrics.enabled: N\n",
                encoding="utf-8",
            )
            res_off = self._run_installer_yaml_mode(parser_mode, TEST_VERSION="1.16.0", AF_PACKAGE_ACTION="reinstall")
            self.assertEqual(res_off.returncode, 0, res_off.stdout + res_off.stderr)
            self.assertNotIn("without automatic firewall sync", res_off.stderr)

    def test_hostnames_in_bind_address_and_http_host_rejected_early(self):
        (self.root / ".svc-af-opengist.running").touch()

        # 1. Hostnames and malformed literals in AF_BIND_ADDRESS rejected before any command runs
        for bad_bind in ("opengist.example.com", "myhost", "localhost.localdomain", "*", "[127.0.0.1]", "fe80::1%eth0"):
            with self.subTest(af_bind=bad_bind):
                (self.root / "commands.jsonl").unlink(missing_ok=True)
                (self.root / "systemctl.log").unlink(missing_ok=True)
                res = self.run_script("install", TEST_VERSION="1.16.0", AF_BIND_ADDRESS=bad_bind)
                self.assertNotEqual(res.returncode, 0, f"AF_BIND_ADDRESS={bad_bind!r} must be rejected")
                self.assertIn("Invalid AF_BIND_ADDRESS", res.stderr)
                self.assertFalse((self.root / "commands.jsonl").exists())
                self.assertFalse((self.root / "systemctl.log").exists())

        # 2. Hostnames and invalid bracketed literals in retained http.host rejected before apt/download/stop
        self.config_dir.mkdir(parents=True, exist_ok=True)
        for bad_host in ("opengist.example.com", "myhost", "[127.0.0.1]", "[not-an-ip]", "fe80::1%eth0"):
            with self.subTest(http_host=bad_host):
                (self.root / "commands.jsonl").unlink(missing_ok=True)
                (self.root / "systemctl.log").unlink(missing_ok=True)
                self.config_file.write_text(
                    f"opengist-home: {self.data_dir}\n"
                    "db-uri: opengist.db\n"
                    f'http.host: "{bad_host}"\n'
                    "http.port: 8458\n"
                    "ssh.git-enabled: disabled\n",
                    encoding="utf-8",
                )
                res = self.run_script("install", TEST_VERSION="1.16.0")
                self.assertNotEqual(res.returncode, 0, f"http.host={bad_host!r} must be rejected")
                self.assertIn("Invalid configured Opengist http.host", res.stderr)
                cmds = [c["cmd"] for c in self.read_commands()]
                self.assertTrue(set(cmds).issubset({"dpkg", "id"}), f"Unexpected commands before refusal: {cmds}")
                self.assertFalse((self.root / "systemctl.log").exists())

    def test_pyyaml_rejects_non_plain_string_merge_and_duplicate_top_level_keys(self):
        if not self._has_pyyaml():
            self.skipTest("PyYAML not installed in test python3 -I environment")
        self.config_dir.mkdir(parents=True, exist_ok=True)
        (self.root / ".svc-af-opengist.running").touch()

        bad_key_cases = [
            (
                "binary-key",
                f'opengist-home: {self.data_dir}\ndb-uri: opengist.db\n!!binary aHR0cC5ob3N0: "0.0.0.0"\nhttp.port: 8458\nssh.git-enabled: disabled\n',
                "non-plain-string or merge",
            ),
            (
                "merge-key",
                f'opengist-home: {self.data_dir}\ndb-uri: opengist.db\nbase: &base\n  http.host: "0.0.0.0"\n<<: *base\nhttp.port: 8458\nssh.git-enabled: disabled\n',
                "non-plain-string or merge",
            ),
            (
                "quoted-key",
                f'opengist-home: {self.data_dir}\ndb-uri: opengist.db\n"http.host": "127.0.0.1"\nhttp.port: 8458\nssh.git-enabled: disabled\n',
                "non-plain-string or merge",
            ),
            (
                "int-key",
                f'opengist-home: {self.data_dir}\ndb-uri: opengist.db\n123: foo\nhttp.host: "127.0.0.1"\nhttp.port: 8458\nssh.git-enabled: disabled\n',
                "non-plain-string or merge",
            ),
            (
                "duplicate-http-host",
                f'opengist-home: {self.data_dir}\ndb-uri: opengist.db\nhttp.host: "127.0.0.1"\nhttp.host: "0.0.0.0"\nhttp.port: 8458\nssh.git-enabled: disabled\n',
                "Duplicate top-level key 'http.host'",
            ),
            (
                "duplicate-custom-key",
                f'opengist-home: {self.data_dir}\ndb-uri: opengist.db\nhttp.host: "127.0.0.1"\nhttp.port: 8458\nssh.git-enabled: disabled\ncustom.name: a\ncustom.name: b\n',
                "Duplicate top-level key 'custom.name'",
            ),
        ]
        for label, cfg_text, expected_msg in bad_key_cases:
            with self.subTest(case=label):
                (self.root / "systemctl.log").unlink(missing_ok=True)
                self.config_file.write_text(cfg_text, encoding="utf-8")
                res = self._run_installer_yaml_mode("pyyaml", TEST_VERSION="1.16.0")
                self.assertNotEqual(res.returncode, 0, f"{label} must be rejected")
                self.assertIn(expected_msg, res.stderr)
                self.assertFalse((self.root / "systemctl.log").exists())

        # Duplicate top-level key also rejected in line-fallback mode
        self.config_file.write_text(
            f'opengist-home: {self.data_dir}\ndb-uri: opengist.db\nhttp.host: "127.0.0.1"\nhttp.host: "0.0.0.0"\nhttp.port: 8458\nssh.git-enabled: disabled\n',
            encoding="utf-8",
        )
        res_fb_dup = self._run_installer_yaml_mode("line-fallback", TEST_VERSION="1.16.0")
        self.assertNotEqual(res_fb_dup.returncode, 0)
        self.assertIn("Duplicate top-level key 'http.host'", res_fb_dup.stderr)

    def test_bracketed_ipv6_http_host_rewritten_without_brackets(self):
        self.config_dir.mkdir(parents=True, exist_ok=True)
        for bracketed, unbracketed, expected_probe in (
            ("[::1]", "::1", "http://[::1]:8458/healthcheck"),
            ("[2001:db8::1]", "2001:db8::1", "http://[2001:db8::1]:8458/healthcheck"),
        ):
            with self.subTest(bracketed=bracketed):
                self.run_script("remove", DELETE_DATA="true")
                self.config_dir.mkdir(parents=True, exist_ok=True)
                self.config_file.write_text(
                    f"opengist-home: {self.data_dir}\n"
                    "db-uri: opengist.db\n"
                    f'http.host: "{bracketed}"\n'
                    "http.port: 8458\n"
                    "ssh.git-enabled: disabled\n",
                    encoding="utf-8",
                )
                # Refused without AF_OPENGIST_ALLOW_DIRECT_BIND=1
                res_blocked = self.run_script("install", TEST_VERSION="1.16.0")
                self.assertNotEqual(res_blocked.returncode, 0)
                self.assertIn("AF_OPENGIST_ALLOW_DIRECT_BIND=1", res_blocked.stderr)

                # With AF_OPENGIST_ALLOW_DIRECT_BIND=1, rewrites without brackets so Go net.JoinHostPort won't emit [[...]]
                (self.root / "readiness.log").unlink(missing_ok=True)
                res_ok = self.run_script("install", TEST_VERSION="1.16.0", AF_OPENGIST_ALLOW_DIRECT_BIND="1")
                self.assertEqual(res_ok.returncode, 0, res_ok.stdout + res_ok.stderr)
                self.assertEqual(self.read_yaml_key("http.host"), unbracketed)
                self.assertNotIn(bracketed, self.config_file.read_text(encoding="utf-8"))
                self.assertIn(expected_probe, (self.root / "readiness.log").read_text(encoding="utf-8"))
                self.assertTrue(self.lock_file.is_file())

    def test_default_paths_are_rewritable_without_env_overrides(self):
        installer_src = (ROOT / "packages/package/install/installpackage-opengist").read_text(encoding="utf-8")
        remover_src = (ROOT / "packages/package/remove/removepackage-opengist").read_text(encoding="utf-8")
        for label, src in (("installpackage-opengist", installer_src), ("removepackage-opengist", remover_src)):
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
class OpengistCatalogLifecycleContract(unittest.TestCase):
    assert_catalog_package_lifecycle = matrix.CatalogLifecycleMatrix.assert_catalog_package_lifecycle
    verify_active_state = matrix.CatalogLifecycleMatrix.verify_active_state
    verify_version_receipts_removed = matrix.CatalogLifecycleMatrix.verify_version_receipts_removed

    def test_catalog_lifecycle_contract(self):
        self.assert_catalog_package_lifecycle("opengist")


if __name__ == "__main__":
    unittest.main()
