#!/usr/bin/env python3
"""Isolated lifecycle, checksum, PyPI hash-locked venv, offline auth seeding, retention, security, and rollback tests for Kapowarr."""
import base64
import hashlib
import json
import os
from pathlib import Path
import shutil
import sqlite3
import subprocess
import sys
import tempfile
import unittest
import zipfile

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "tests"))
from installer_test_helpers import replace_paths_once, stage_common_sh_into  # noqa: E402
import test_marketplace_catalog_lifecycle_matrix as matrix  # noqa: E402


WHEEL_CATALOG = {
    ("flask", "3.0.3"): {
        "filename": "flask-3.0.3-py3-none-any.whl",
        "url": "https://files.pythonhosted.org/packages/aa/bb/flask-3.0.3-py3-none-any.whl",
        "sha256": "1" * 64,
    },
    ("waitress", "3.0.2"): {
        "filename": "waitress-3.0.2-py3-none-any.whl",
        "url": "https://files.pythonhosted.org/packages/cc/dd/waitress-3.0.2-py3-none-any.whl",
        "sha256": "2" * 64,
    },
    ("cryptography", "46.0.5"): {
        "filename": "cryptography-46.0.5-cp311-abi3-manylinux_2_28_x86_64.whl",
        "url": "https://files.pythonhosted.org/packages/ee/ff/cryptography-46.0.5-cp311-abi3-manylinux_2_28_x86_64.whl",
        "sha256": "3" * 64,
    },
}


# Fast /bin/sh shim for systemctl (hot during readiness polling)
SYSTEMCTL_SHIM = r'''#!/bin/sh
ROOT="__TEST_ROOT__"
CMD_LOG="${ROOT}/commands.jsonl"
RUNNING="${ROOT}/.service-running"
ENABLED="${ROOT}/.service-enabled"
CFG="${ROOT}/.test-config.json"
SUB="${1:-}"

printf '{"cmd":"systemctl","sub":"%s","args":"%s"}\n' "$SUB" "$*" >> "$CMD_LOG"

case "$SUB" in
    daemon-reload|reset-failed)
        exit 0
        ;;
    enable)
        : > "$ENABLED"
        for a in "$@"; do
            if [ "$a" = "--now" ]; then
                : > "$RUNNING"
                "${ROOT}/mock-bin/_mock_python" sync-proc || true
            fi
        done
        exit 0
        ;;
    disable)
        rm -f "$ENABLED"
        exit 0
        ;;
    stop)
        rm -f "$RUNNING"
        "${ROOT}/mock-bin/_mock_python" sync-proc || true
        exit 0
        ;;
    start|restart)
        if grep -q '"failure": "restart"' "$CFG" 2>/dev/null; then
            exit 1
        fi
        : > "$RUNNING"
        "${ROOT}/mock-bin/_mock_python" sync-proc || true
        exit 0
        ;;
    is-active)
        if [ -f "$RUNNING" ]; then
            case " $* " in *" --quiet "*) ;; *) echo "active" ;; esac
            exit 0
        else
            case " $* " in *" --quiet "*) ;; *) echo "inactive" ;; esac
            exit 3
        fi
        ;;
    is-enabled)
        if [ -f "$ENABLED" ]; then
            case " $* " in *" --quiet "*) ;; *) echo "enabled" ;; esac
            exit 0
        else
            case " $* " in *" --quiet "*) ;; *) echo "disabled" ;; esac
            exit 1
        fi
        ;;
    show)
        LOAD="not-found"
        [ -f "${ROOT}/etc/systemd/system/af-kapowarr.service" ] && LOAD="loaded"
        if [ -f "$RUNNING" ]; then
            ACT="active"; PID="5432"
        else
            ACT="inactive"; PID="0"
        fi
        if [ -f "$ENABLED" ]; then
            UFS="enabled"
        else
            UFS="disabled"
        fi
        printf 'LoadState=%s\nActiveState=%s\nMainPID=%s\nControlGroup=\nUnitFileState=%s\n' "$LOAD" "$ACT" "$PID" "$UFS"
        exit 0
        ;;
esac
exit 0
'''


# Fast /bin/sh shim for dpkg
DPKG_SHIM = r'''#!/bin/sh
ROOT="__TEST_ROOT__"
CFG="${ROOT}/.test-config.json"
if [ "${1:-}" = "--print-architecture" ]; then
    if grep -q '"arch": "arm64"' "$CFG" 2>/dev/null; then
        echo "arm64"
    else
        echo "amd64"
    fi
    exit 0
fi
exit 0
'''


# Fast /bin/sh shim for chown (logs invocations, never follows symlinks)
CHOWN_SHIM = r'''#!/bin/sh
ROOT="__TEST_ROOT__"
printf '{"cmd":"chown","args":"%s"}\n' "$*" >> "${ROOT}/commands.jsonl"
exit 0
'''


# Fast /bin/sh wrapper for curl that short-circuits readiness failures without spawning Python
CURL_WRAPPER = r'''#!/bin/sh
ROOT="__TEST_ROOT__"
CFG="${ROOT}/.test-config.json"
if grep -q '"failure": "readiness"' "$CFG" 2>/dev/null; then
    for a in "$@"; do
        case "$a" in
            */api/public) exit 7 ;;
        esac
    done
fi
exec "${ROOT}/mock-bin/_mock_python" curl "$@"
'''


MOCK_PYTHON = r'''#!__REAL_PYTHON3__
import base64
import hashlib
import ipaddress
import json
import os
from pathlib import Path
import shutil
import socket
import sqlite3
import struct
import sys

ROOT = Path("__TEST_ROOT__")
REAL_PYTHON3 = "__REAL_PYTHON3__"
CATALOG = __WHEEL_CATALOG__

command = Path(sys.argv[0]).name
args = sys.argv[1:]
if command == "_mock_python":
    command = args[0]
    args = args[1:]

state_file = ROOT / ".mock-state.json"
cfg_file = ROOT / ".test-config.json"


def load_json(path):
    if path.exists():
        return json.loads(path.read_text(encoding="utf-8"))
    return {}


def save_state(state):
    state_file.write_text(json.dumps(state, indent=2), encoding="utf-8")


def log_cmd(extra=None):
    rec = {"cmd": command, "args": args}
    if extra:
        rec.update(extra)
    with (ROOT / "commands.jsonl").open("a", encoding="utf-8") as fh:
        fh.write(json.dumps(rec) + "\n")


cfg = load_json(cfg_file)
failure = cfg.get("failure", "")


def read_kapowarr_env_listener():
    port = 8451
    host = "127.0.0.1"
    env_file = ROOT / "etc/kapowarr/kapowarr.env"
    if env_file.is_file():
        for line in env_file.read_text(encoding="utf-8").splitlines():
            s = line.strip()
            if not s or s.startswith("#") or "=" not in s:
                continue
            if s.startswith("export "):
                s = s[7:].strip()
                if "=" not in s:
                    continue
            k, v = s.split("=", 1)
            k = k.strip()
            v = v.strip().strip("'\"")
            if k == "KAPOWARR_PORT" and v.isdigit():
                port = int(v)
            elif k == "KAPOWARR_HOST" and v:
                host = v
    return port, host


def ip_to_proc_hex(addr_str):
    clean = (addr_str or "127.0.0.1").strip().strip("[]")
    if clean in ("", "*"):
        clean = "0.0.0.0"
    elif clean == "localhost":
        clean = "127.0.0.1"
    ip_obj = ipaddress.ip_address(clean)
    if ip_obj.version == 4:
        val = struct.unpack("=I", socket.inet_pton(socket.AF_INET, str(ip_obj)))[0]
        return "tcp", f"{val:08X}"
    words = struct.unpack("=4I", socket.inet_pton(socket.AF_INET6, str(ip_obj)))
    return "tcp6", "".join(f"{w:08X}" for w in words)


def _write_proc_stat(proc_root, pid, ppid, comm):
    pid_dir = proc_root / str(pid)
    fd_dir = pid_dir / "fd"
    fd_dir.mkdir(parents=True, exist_ok=True)
    (pid_dir / "stat").write_text(
        f"{pid} ({comm}) S {ppid} {pid} {pid} 0 -1 4194304 0 0 0 0 0 0 0 0 20 0 1 0 100 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 17 0 0 0 0 0 0\n",
        encoding="utf-8",
    )
    return fd_dir


def write_fake_proc(listeners, extra_procs=()):
    proc_root = Path(os.environ.get("AF_PROC_ROOT") or str(ROOT / "proc"))
    net_dir = proc_root / "net"
    net_dir.mkdir(parents=True, exist_ok=True)
    for entry in list(proc_root.iterdir()):
        if entry.name.isdigit() and entry.is_dir():
            shutil.rmtree(entry, ignore_errors=True)

    header = "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n"
    v4_lines = [header]
    v6_lines = [header]
    fd_counts = {}
    for ep_pid, ep_ppid, ep_comm in extra_procs:
        _write_proc_stat(proc_root, ep_pid, ep_ppid, ep_comm)
    for idx, item in enumerate(listeners):
        pid = int(item["pid"])
        ppid = int(item.get("ppid", 1))
        comm = str(item.get("comm", "python3"))
        uid = int(item.get("uid", 998))
        port = int(item["port"])
        inode = int(item["inode"])
        table, ip_hex = ip_to_proc_hex(item.get("addr", "127.0.0.1"))
        port_hex = f"{port:04X}"
        if table == "tcp":
            v4_lines.append(
                f"   {idx}: {ip_hex}:{port_hex} 00000000:0000 0A "
                f"00000000:00000000 00:00000000 00000000 {uid:5d}        0 {inode} "
                f"1 0000000000000000 100 0 0 10 0\n"
            )
        else:
            v6_lines.append(
                f"   {idx}: {ip_hex}:{port_hex} 00000000000000000000000000000000:0000 0A "
                f"00000000:00000000 00:00000000 00000000 {uid:5d}        0 {inode} "
                f"1 0000000000000000 100 0 0 10 0\n"
            )
        fd_dir = _write_proc_stat(proc_root, pid, ppid, comm)
        fd_num = fd_counts.get(pid, 3)
        fd_counts[pid] = fd_num + 1
        fd_link = fd_dir / str(fd_num)
        if fd_link.exists() or fd_link.is_symlink():
            fd_link.unlink()
        os.symlink(f"socket:[{inode}]", fd_link)

    tcp_path = net_dir / "tcp"
    if cfg.get("missing_proc_tcp"):
        tcp_path.unlink(missing_ok=True)
    else:
        tcp_path.write_text("".join(v4_lines), encoding="utf-8")
    (net_dir / "tcp6").write_text("".join(v6_lines), encoding="utf-8")


def sync_fake_proc():
    listeners = list(cfg.get("foreign_listeners", []))
    is_up = (ROOT / ".service-running").exists()
    port, host = read_kapowarr_env_listener()
    listener_in_child = bool(cfg.get("listener_in_child", False))
    own_pid = 5433 if listener_in_child else 5432
    own_ppid = 5432 if listener_in_child else 1
    extra_procs = [(5432, 1, "python3")] if (is_up and listener_in_child) else []
    if is_up:
        if failure == "foreign-after-start":
            listeners.append({
                "pid": 9999,
                "ppid": 1,
                "comm": "python3",
                "uid": 1000,
                "addr": host,
                "port": port,
                "inode": 99991,
            })
        elif failure in ("dual-listener-after-start", "foreign-wildcard-after-start"):
            listeners.append({
                "pid": own_pid,
                "ppid": own_ppid,
                "comm": "python3",
                "uid": 998,
                "addr": host,
                "port": port,
                "inode": 54321,
            })
            if failure == "foreign-wildcard-after-start":
                squat_addr = "0.0.0.0"
            elif ":" in host:
                squat_addr = "::" if host != "::" else "127.0.0.1"
            else:
                squat_addr = "::1"
            listeners.append({
                "pid": 9999,
                "ppid": 1,
                "comm": "python3",
                "uid": 1000,
                "addr": squat_addr,
                "port": port,
                "inode": 99991,
            })
        else:
            listeners.append({
                "pid": own_pid,
                "ppid": own_ppid,
                "comm": "python3",
                "uid": 998,
                "addr": host,
                "port": port,
                "inode": 54321,
            })
    write_fake_proc(listeners, extra_procs=extra_procs)


if command == "sync-proc":
    sync_fake_proc()
    sys.exit(0)


if command in ("python3", "_mock_python3"):
    if args[:1] == ["-I"]:
        # Installer runs `python3 -I -m venv` so a cwd-planted venv.py can never shadow the stdlib.
        args = args[1:]
    if len(args) >= 2 and args[0] == "-c" and "ensurepip" in args[1]:
        print(cfg.get("ensurepip_version", "24.0"))
        sys.exit(0)
    if len(args) >= 3 and args[0] == "-m" and args[1] == "venv":
        env_keys = sorted(os.environ.keys())
        with (ROOT / "build-envs.jsonl").open("a", encoding="utf-8") as fh:
            fh.write(json.dumps({
                "tool": "venv",
                "dest": args[2],
                "env_keys": env_keys,
                "HOME": os.environ.get("HOME", ""),
                "TMPDIR": os.environ.get("TMPDIR", ""),
                "PIP_CONFIG_FILE": os.environ.get("PIP_CONFIG_FILE", ""),
                "PYTHONNOUSERSITE": os.environ.get("PYTHONNOUSERSITE", ""),
                "has_master_pass": "MASTER_PASS" in os.environ,
                "has_config_pass": "AF_CONFIG_PASS" in os.environ,
                "has_af_pass": "AF_PASS" in os.environ,
            }) + "\n")
        log_cmd()
        if failure == "venv":
            sys.stderr.write("mock venv creation failure\n")
            sys.exit(1)
        venv_dir = Path(args[2])
        bin_dir = venv_dir / "bin"
        site_dir = venv_dir / "site-packages"
        bin_dir.mkdir(parents=True, exist_ok=True)
        site_dir.mkdir(parents=True, exist_ok=True)

        # Minimal flask stub so real offline seeding executes cleanly in tests
        (site_dir / "flask.py").write_text(
            "class _G:\n"
            "    pass\n"
            "g = _G()\n"
            "class _AppContext:\n"
            "    def __init__(self, app):\n"
            "        self.app = app\n"
            "    def __enter__(self):\n"
            "        return self\n"
            "    def __exit__(self, exc_type, exc_val, exc_tb):\n"
            "        for fn in self.app._teardowns:\n"
            "            fn(exc_val)\n"
            "        return False\n"
            "class Flask:\n"
            "    def __init__(self, name):\n"
            "        self.name = name\n"
            "        self._teardowns = []\n"
            "    def teardown_appcontext(self, fn):\n"
            "        self._teardowns.append(fn)\n"
            "    def app_context(self):\n"
            "        return _AppContext(self)\n",
            encoding="utf-8",
        )

        # Venv python3 shim that adds venv's site-packages even when invoked with -I
        py_shim = bin_dir / "python3"
        py_shim.write_text(
            f"#!{REAL_PYTHON3}\n"
            f"import os, pathlib, sys\n"
            f"venv_site = str(pathlib.Path(__file__).resolve().parent.parent / 'site-packages')\n"
            f"args = sys.argv[1:]\n"
            f"if len(args) >= 2 and args[0] == '-I' and args[1] == '-c':\n"
            f"    code = f'import sys; sys.path.insert(0, {{venv_site!r}})\\n' + args[2]\n"
            f"    os.execv({REAL_PYTHON3!r}, [{REAL_PYTHON3!r}, '-I', '-c', code, *args[3:]])\n"
            f"os.execv({REAL_PYTHON3!r}, [{REAL_PYTHON3!r}, *args])\n",
            encoding="utf-8",
        )
        py_shim.chmod(0o755)

        pip_shim = bin_dir / "pip"
        pip_shim.write_text(
            f"#!{venv_dir}/bin/python3\n"
            f"import json, os, sys\n"
            f"from pathlib import Path\n"
            f"root = Path({str(ROOT)!r})\n"
            f"cfg = json.loads((root / '.test-config.json').read_text(encoding='utf-8')) if (root / '.test-config.json').exists() else {{}}\n"
            f"catalog = {json.dumps(CATALOG)}\n"
            f"argv = sys.argv[1:]\n"
            f"with (root / 'build-envs.jsonl').open('a', encoding='utf-8') as fh:\n"
            f"    fh.write(json.dumps({{\n"
            f"        'tool': 'pip',\n"
            f"        'args': argv,\n"
            f"        'HOME': os.environ.get('HOME', ''),\n"
            f"        'TMPDIR': os.environ.get('TMPDIR', ''),\n"
            f"        'PIP_CONFIG_FILE': os.environ.get('PIP_CONFIG_FILE', ''),\n"
            f"        'PYTHONNOUSERSITE': os.environ.get('PYTHONNOUSERSITE', ''),\n"
            f"        'has_master_pass': 'MASTER_PASS' in os.environ,\n"
            f"        'has_config_pass': 'AF_CONFIG_PASS' in os.environ,\n"
            f"        'has_af_pass': 'AF_PASS' in os.environ,\n"
            f"    }}) + '\\n')\n"
            f"lock_content = None\n"
            f"if '-r' in argv:\n"
            f"    ridx = argv.index('-r')\n"
            f"    if ridx + 1 < len(argv) and Path(argv[ridx + 1]).is_file():\n"
            f"        lock_content = Path(argv[ridx + 1]).read_text(encoding='utf-8')\n"
            f"with (root / 'pip.jsonl').open('a', encoding='utf-8') as fh:\n"
            f"    fh.write(json.dumps({{'args': argv, 'req_content': lock_content}}) + '\\n')\n"
            f"if '--version' in argv:\n"
            f"    ver = cfg.get('pip_version', '24.0')\n"
            f"    print(f'pip {{ver}} from {venv_dir}/lib/python3.12/site-packages/pip (python 3.12)')\n"
            f"    sys.exit(0)\n"
            f"if '--dry-run' in argv and '--report' in argv:\n"
            f"    if cfg.get('failure') == 'pip-dry-run':\n"
            f"        sys.stderr.write('mock pip dry-run failure\\n')\n"
            f"        sys.exit(1)\n"
            f"    rep_path = Path(argv[argv.index('--report') + 1])\n"
            f"    items = []\n"
            f"    for key, info in catalog.items():\n"
            f"        name, ver = key.split('==', 1)\n"
            f"        url = info['url']\n"
            f"        sha = info['sha256']\n"
            f"        if cfg.get('failure') == 'report-bad-host' and name == 'flask':\n"
            f"            url = 'https://evil.example/flask-3.0.3-py3-none-any.whl'\n"
            f"        if cfg.get('failure') == 'report-yanked' and name == 'flask':\n"
            f"            yanked = True\n"
            f"        else:\n"
            f"            yanked = False\n"
            f"        if cfg.get('failure') == 'pypi-hash-mismatch' and name == 'flask':\n"
            f"            sha = 'f' * 64\n"
            f"        items.append({{\n"
            f"            'metadata': {{'name': name, 'version': ver}},\n"
            f"            'is_yanked': yanked,\n"
            f"            'download_info': {{\n"
            f"                'url': url,\n"
            f"                'archive_info': {{'hashes': {{'sha256': sha}}, 'hash': 'sha256=' + sha}},\n"
            f"            }},\n"
            f"        }})\n"
            f"    rep_path.write_text(json.dumps({{'version': '1', 'install': items}}), encoding='utf-8')\n"
            f"    sys.exit(0)\n"
            f"if cfg.get('failure') == 'pip':\n"
            f"    sys.stderr.write('mock pip install failure\\n')\n"
            f"    sys.exit(1)\n"
            f"sys.exit(0)\n",
            encoding="utf-8",
        )
        pip_shim.chmod(0o755)

        activate = bin_dir / "activate"
        activate.write_text(f'VIRTUAL_ENV="{venv_dir}"\nexport VIRTUAL_ENV\n', encoding="utf-8")
        activate.chmod(0o644)

        activate_ps1 = bin_dir / "Activate.ps1"
        activate_ps1.write_text(f'$env:VIRTUAL_ENV = "{venv_dir}"\n', encoding="utf-8")
        activate_ps1.chmod(0o644)

        pyvenv_cfg = venv_dir / "pyvenv.cfg"
        pyvenv_cfg.write_text(
            f"home = /usr/bin\ninclude-system-site-packages = false\ncommand = /usr/bin/python3 -m venv {venv_dir}\n",
            encoding="utf-8",
        )
        sys.exit(0)
    os.execv(REAL_PYTHON3, [REAL_PYTHON3, *args])

if command == "id":
    log_cmd()
    if args == ["-u"]:
        print("0")
        sys.exit(0)
    if args == ["-u", "kapowarr"]:
        state = load_json(state_file)
        if state.get("user_kapowarr"):
            print("998")
            sys.exit(0)
        sys.exit(1)
    sys.exit(0)

if command == "useradd":
    log_cmd()
    state = load_json(state_file)
    # Simulate real useradd: fails if --user-group is passed when group already exists
    if "--user-group" in args and state.get("group_kapowarr"):
        sys.stderr.write("useradd: group kapowarr exists - if you want to add this user to that group, use -g.\n")
        sys.exit(9)
    state["user_kapowarr"] = True
    state["group_kapowarr"] = True
    save_state(state)
    sys.exit(0)

if command == "getent":
    log_cmd()
    state = load_json(state_file)
    if len(args) >= 2 and args[1] == "kapowarr":
        if args[0] == "passwd" and state.get("user_kapowarr"):
            print("kapowarr:x:998:998::/var/lib/kapowarr:/usr/sbin/nologin")
            sys.exit(0)
        if args[0] == "group" and state.get("group_kapowarr"):
            print("kapowarr:x:998:")
            sys.exit(0)
        sys.exit(2)
    sys.exit(2)

if command in ("userdel", "groupdel"):
    log_cmd()
    state = load_json(state_file)
    if command == "userdel" and args and args[-1] == "kapowarr":
        state["user_kapowarr"] = False
        state["purged_user"] = True
        save_state(state)
    elif command == "groupdel" and args and args[-1] == "kapowarr":
        state["group_kapowarr"] = False
        state["purged_group"] = True
        save_state(state)
    sys.exit(0)

if command == "apt-get":
    log_cmd()
    sys.exit(0)

if command == "curl":
    stdin_data = ""
    if ("-K" in args and "-" in args) or "-K-" in args or "--config=-" in args:
        stdin_data = sys.stdin.read()

    url = ""
    out_file = None
    write_out = None
    method = "GET"
    data_arg = None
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
        if a in ("-X", "--request") and i + 1 < len(args):
            method = args[i + 1]
            i += 2
            continue
        if a in ("-d", "--data", "--data-binary") and i + 1 < len(args):
            data_arg = args[i + 1]
            i += 2
            continue
        if a in ("-K", "--config", "-H", "--header", "--connect-timeout", "--max-time", "--retry", "--proto", "--proto-redir", "--noproxy", "--max-filesize"):
            i += 2
            continue
        if a.startswith("http://") or a.startswith("https://"):
            url = a
        i += 1

    if not url and stdin_data:
        for line in stdin_data.splitlines():
            s = line.strip()
            if s.startswith('url = "') and s.endswith('"'):
                url = s[len('url = "'):-1].replace('\\"', '"').replace('\\\\', '\\')
                break

    logged_url = url.split("?", 1)[0]
    log_cmd({
        "url": logged_url,
        "method": method,
        "argv_has_api_key": any("api_key=" in a for a in args),
    })

    version = cfg.get("version", "1.3.2")
    tag = cfg.get("tag", f"V{version}")
    zip_path = ROOT / f"fixtures/kapowarr-{version}.zip"
    zip_sha = hashlib.sha256(zip_path.read_bytes()).hexdigest() if zip_path.exists() else "0" * 64

    def write_resp(body_text):
        if out_file and out_file != "/dev/null":
            Path(out_file).write_text(body_text, encoding="utf-8")
        elif out_file != "/dev/null":
            sys.stdout.write(body_text)

    # 1. github_latest_tag redirect probe
    if url == "https://github.com/Casvt/Kapowarr/releases/latest":
        if write_out == "%{url_effective}":
            sys.stdout.write(f"https://github.com/Casvt/Kapowarr/releases/tag/{tag}")
        sys.exit(0)

    # 2. GitHub API release metadata
    if url.startswith("https://api.github.com/repos/Casvt/Kapowarr/releases/tags/"):
        requested_tag = url.rsplit("/", 1)[-1]
        if requested_tag != tag:
            sys.exit(22)
        if failure == "missing-zip-asset":
            write_resp(json.dumps({"tag_name": tag, "assets": []}))
            sys.exit(0)
        if failure == "no-checksum":
            payload = {
                "tag_name": tag,
                "assets": [{
                    "name": "Kapowarr-release.zip",
                    "browser_download_url": f"https://github.com/Casvt/Kapowarr/releases/download/{tag}/Kapowarr-release.zip",
                }],
            }
            write_resp(json.dumps(payload))
            sys.exit(0)
        if failure == "bad-digest-algo":
            payload = {
                "tag_name": tag,
                "assets": [{
                    "name": "Kapowarr-release.zip",
                    "digest": "md5:0123456789abcdef0123456789abcdef",
                    "browser_download_url": f"https://github.com/Casvt/Kapowarr/releases/download/{tag}/Kapowarr-release.zip",
                }],
            }
            write_resp(json.dumps(payload))
            sys.exit(0)
        api_digest = "sha256:" + ("a" * 64 if failure == "checksum-mismatch" else zip_sha)
        payload = {
            "tag_name": tag,
            "assets": [{
                "name": "Kapowarr-release.zip",
                "digest": api_digest,
                "browser_download_url": f"https://github.com/Casvt/Kapowarr/releases/download/{tag}/Kapowarr-release.zip",
            }],
        }
        write_resp(json.dumps(payload))
        sys.exit(0)

    # 3. Release ZIP download
    if url.endswith("/Kapowarr-release.zip"):
        if not zip_path.exists():
            sys.exit(22)
        if out_file:
            shutil.copyfile(zip_path, out_file)
        sys.exit(0)

    # 4. PyPI JSON API (https://pypi.org/pypi/<name>/<version>/json)
    if url.startswith("https://pypi.org/pypi/") and url.endswith("/json"):
        rel = url[len("https://pypi.org/pypi/"):-len("/json")]
        parts = rel.split("/")
        if len(parts) != 2:
            sys.exit(22)
        pkg_name, pkg_ver = parts[0], parts[1]
        key = f"{pkg_name}=={pkg_ver}"
        info = CATALOG.get(key)
        if not info:
            sys.exit(22)
        if failure == "pypi-http-error" and pkg_name == "flask":
            sys.exit(22)
        entry = {
            "filename": info["filename"],
            "packagetype": "bdist_wheel",
            "url": info["url"],
            "yanked": False,
            "digests": {"sha256": info["sha256"]},
        }
        if failure == "pypi-missing-hash" and pkg_name == "flask":
            entry["digests"] = {}
        elif failure == "pypi-yanked" and pkg_name == "flask":
            entry["yanked"] = True
        elif failure == "pypi-bad-url" and pkg_name == "flask":
            entry["url"] = "https://mirror.evil.example/" + info["filename"]
        write_resp(json.dumps({"info": {"name": pkg_name, "version": pkg_ver}, "urls": [entry]}))
        sys.exit(0)

    # Helper: read live Kapowarr.db config values
    def read_db_config():
        db_path = ROOT / "var/lib/kapowarr/Kapowarr.db"
        if not db_path.is_file():
            return {}
        conn = sqlite3.connect(str(db_path))
        try:
            rows = conn.execute("SELECT key, value FROM config").fetchall()
            return {k: v for k, v in rows}
        except sqlite3.Error:
            return {}
        finally:
            conn.close()

    def hash_cred(salt, value):
        if isinstance(salt, str):
            salt = salt.encode("utf-8")
        return base64.urlsafe_b64encode(
            hashlib.pbkdf2_hmac("sha256", value.encode("utf-8"), salt, 100_000)
        ).decode("ascii")

    # 5. Readiness / public status endpoint (/api/public)
    if url.endswith("/api/public"):
        if failure == "readiness":
            sys.exit(7)
        if not (ROOT / ".service-running").exists():
            sys.exit(7)
        db_cfg = read_db_config()
        db_url_base = db_cfg.get("url_base") or ""
        if isinstance(db_url_base, bytes):
            db_url_base = db_url_base.decode("utf-8", errors="ignore")
        expected_path = f"{db_url_base}/api/public"
        if not url.endswith(expected_path) or (db_url_base == "" and url.count("/api/public") != 1):
            sys.exit(22)
        if "live_auth_method_override" in cfg:
            auth_method = int(cfg["live_auth_method_override"])
        else:
            has_u = bool(db_cfg.get("auth_username"))
            has_p = bool(db_cfg.get("auth_password"))
            auth_method = 2 if (has_u and has_p) else (1 if has_p else 0)
        body = json.dumps({"error": None, "result": {"authentication_method": auth_method}})
        write_resp(body)
        if failure == "foreign-before-auth" and out_file and out_file != "/dev/null":
            port, host = read_kapowarr_env_listener()
            write_fake_proc([{
                "pid": 9999,
                "ppid": 1,
                "comm": "python3",
                "uid": 1000,
                "addr": host,
                "port": port,
                "inode": 99991,
            }])
        elif failure == "foreign-before-lock":
            state = load_json(state_file)
            cnt = int(state.get("public_probe_count", 0)) + 1
            state["public_probe_count"] = cnt
            save_state(state)
            if cnt >= 3:
                port, host = read_kapowarr_env_listener()
                write_fake_proc([{
                    "pid": 9999,
                    "ppid": 1,
                    "comm": "python3",
                    "uid": 1000,
                    "addr": host,
                    "port": port,
                    "inode": 99991,
                }])
        if write_out == "%{http_code}":
            sys.stdout.write("200")
        sys.exit(0)

    # 6. Post-start login verification endpoint (POST /api/auth)
    if url.endswith("/api/auth") and method == "POST":
        if failure == "auth-verify-fail":
            write_resp(json.dumps({"error": "PasswordInvalid", "result": {}}))
            if write_out == "%{http_code}":
                sys.stdout.write("401")
            sys.exit(0)
        payload = {}
        payload_mode = None
        if data_arg and data_arg.startswith("@"):
            p = Path(data_arg[1:])
            payload_mode = p.stat().st_mode & 0o777
            payload = json.loads(p.read_text(encoding="utf-8"))
        elif data_arg:
            payload = json.loads(data_arg)
        db_cfg = read_db_config()
        salt = db_cfg.get("auth_salt") or b""
        u_hash = db_cfg.get("auth_username") or ""
        p_hash = db_cfg.get("auth_password") or ""
        api_key = db_cfg.get("api_key") or ""
        given_u = payload.get("username") or ""
        given_p = payload.get("password") or ""
        ok = True
        if p_hash:
            if u_hash:
                ok = ok and (hash_cred(salt, given_u) == u_hash)
            ok = ok and (hash_cred(salt, given_p) == p_hash)
        with (ROOT / "auth-verifications.jsonl").open("a", encoding="utf-8") as fh:
            fh.write(json.dumps({
                "url": logged_url,
                "username": given_u,
                "password_len": len(given_p),
                "payload_mode": payload_mode,
                "argv_has_password": any(given_p and given_p in a for a in args),
                "verified_ok": ok,
            }) + "\n")
        if not ok:
            write_resp(json.dumps({"error": "PasswordInvalid", "result": {}}))
            if write_out == "%{http_code}":
                sys.stdout.write("401")
            sys.exit(0)
        write_resp(json.dumps({"error": None, "result": {"api_key": api_key}}))
        if write_out == "%{http_code}":
            sys.stdout.write("200")
        sys.exit(0)

    sys.stderr.write(f"Unexpected mock curl URL: {logged_url}\n")
    sys.exit(22)

raise RuntimeError(f"Unexpected mocked command: {command} {args}")
'''


FAKE_DB_PY = r'''# -*- coding: utf-8 -*-
import os
import sqlite3
from flask import g

class DBConnection:
    default_file = ""
    _inst = None

    def __new__(cls):
        if cls._inst is None or cls._inst._closed:
            cls._inst = super().__new__(cls)
            cls._inst._conn = sqlite3.connect(cls.default_file)
            cls._inst._closed = False
        return cls._inst

    def cursor(self):
        return self._conn.cursor()

    def commit(self):
        self._conn.commit()

    def merge_wal_files(self):
        self._conn.execute("PRAGMA wal_checkpoint(TRUNCATE);")

    def close(self):
        if not self._closed:
            self._conn.commit()
            self._conn.close()
            self._closed = True


def set_db_location(db_folder):
    os.makedirs(db_folder, exist_ok=True)
    DBConnection.default_file = os.path.join(db_folder, "Kapowarr.db")
    if DBConnection._inst is not None:
        DBConnection._inst.close()
        DBConnection._inst = None


def get_db():
    return DBConnection().cursor()


def commit():
    DBConnection().commit()


def close_db(e=None):
    if DBConnection._inst is not None:
        DBConnection._inst.close()
        DBConnection._inst = None


def setup_db():
    from backend.internals.settings import Settings
    c = get_db()
    c.execute("PRAGMA journal_mode = wal;")
    c.execute("CREATE TABLE IF NOT EXISTS config (key VARCHAR(100) PRIMARY KEY, value BLOB);")
    commit()
    s = Settings()
    sv = s.get_settings()
    if not sv.api_key:
        # Simulate upstream initial key generation (recorded in initial_api_key row for tests)
        s.generate_api_key()
        c.execute("INSERT OR IGNORE INTO config(key, value) VALUES ('_test_initial_api_key', ?)", (s.get_settings().api_key,))
        commit()
'''


FAKE_SETTINGS_PY = r'''# -*- coding: utf-8 -*-
import base64
from dataclasses import dataclass
import hashlib
import logging
import os
from secrets import token_bytes
from backend.internals.db import commit, get_db

LOGGER = logging.getLogger("Kapowarr")


def hash_credential(salt, credential):
    if isinstance(salt, str):
        salt = salt.encode("utf-8")
    return base64.urlsafe_b64encode(
        hashlib.pbkdf2_hmac("sha256", credential.encode("utf-8"), salt, 100_000)
    ).decode("ascii")


@dataclass(frozen=True)
class SettingsValues:
    auth_username: str = ""
    auth_password: str = ""
    api_key: str = ""
    host: str = "0.0.0.0"
    port: int = 5656
    url_base: str = ""
    auth_salt: bytes = b""


class Settings:
    def __init__(self):
        defaults = {
            "auth_username": "",
            "auth_password": "",
            "api_key": "",
            "host": "0.0.0.0",
            "port": 5656,
            "url_base": "",
            "auth_salt": token_bytes(32),
        }
        get_db().executemany(
            "INSERT OR IGNORE INTO config(key, value) VALUES (?, ?);",
            defaults.items(),
        )
        commit()
        self._cache = None

    def clear_cache(self):
        self._cache = None

    def get_settings(self):
        if self._cache is not None:
            return self._cache
        rows = dict(get_db().execute("SELECT key, value FROM config;").fetchall())
        kwargs = {}
        for field in SettingsValues.__dataclass_fields__:
            if field in rows:
                kwargs[field] = rows[field]
        self._cache = SettingsValues(**kwargs)
        return self._cache

    @property
    def sv(self):
        return self.get_settings()

    def update(self, data, from_public=False):
        formatted = {}
        for k, v in data.items():
            if k == "auth_username":
                formatted[k] = hash_credential(self.sv.auth_salt, v) if v else ""
            elif k == "auth_password":
                formatted[k] = hash_credential(self.sv.auth_salt, v) if v else ""
            elif k == "url_base":
                formatted[k] = ("/" + v.lstrip("/")).rstrip("/") if v else ""
            else:
                formatted[k] = v
        get_db().executemany(
            "UPDATE config SET value = ? WHERE key = ?;",
            ((v, k) for k, v in formatted.items()),
        )
        self.clear_cache()
        # Intentionally noisy like upstream Kapowarr to verify log/stdout suppression
        LOGGER.info(f"Settings changed: {formatted}")
        print(f"Settings changed: {formatted}")

    def generate_api_key(self):
        api_key = os.urandom(16).hex()
        self.update({"api_key": api_key}, from_public=False)
        self.clear_cache()
        LOGGER.info(f"Setting api key regenerated: {api_key}")
        print(f"Setting api key regenerated: {api_key}")
'''


def build_fake_kapowarr_zip(path: Path, version: str):
    path.parent.mkdir(parents=True, exist_ok=True)
    reqs = "flask ~= 3.0\nwaitress ~= 3.0\ncryptography >= 46.0.5\n"
    with zipfile.ZipFile(path, "w") as zf:
        zf.writestr("Kapowarr.py", f"#!/usr/bin/env python3\n# Kapowarr {version}\n")
        zf.writestr("pyproject.toml", f'[project]\nname = "Kapowarr"\nversion = "{version}"\n')
        zf.writestr("requirements.txt", reqs)
        zf.writestr("backend/__init__.py", "")
        zf.writestr("backend/internals/__init__.py", "")
        zf.writestr("backend/internals/db.py", FAKE_DB_PY)
        zf.writestr("backend/internals/settings.py", FAKE_SETTINGS_PY)
        zf.writestr("backend/lib/rar_linux_64", b"\x7fELFmockrar_linux")
        zf.writestr("backend/lib/rar_bsd_64", b"\x7fELFmockrar_bsd")
        zf.writestr("backend/lib/rar_windows_64.exe", b"MZmockrar_win")
        zf.writestr("__pycache__/Kapowarr.cpython-312.pyc", b"stale-pyc")


def seed_sqlite_config(db_path: Path, values: dict):
    db_path.parent.mkdir(parents=True, exist_ok=True)
    conn = sqlite3.connect(str(db_path))
    conn.execute("CREATE TABLE IF NOT EXISTS config (key VARCHAR(100) PRIMARY KEY, value BLOB)")
    for k, v in values.items():
        conn.execute("INSERT OR REPLACE INTO config (key, value) VALUES (?, ?)", (k, v))
    conn.commit()
    conn.close()


def read_sqlite_config(db_path: Path) -> dict:
    conn = sqlite3.connect(str(db_path))
    try:
        return dict(conn.execute("SELECT key, value FROM config").fetchall())
    finally:
        conn.close()


@unittest.skipUnless(os.name == "posix" and shutil.which("bash"), "Requires Linux Bash")
class KapowarrInstallerTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory(dir="/var/tmp", prefix="af-kapowarr-test-")
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)
        for rel in (
            "mock-bin",
            "install",
            "opt",
            "etc/systemd/system",
            "var/lib",
            "var/log/aetherflow",
            "var/backups",
            "var/tmp",
            "home-root",
            "fixtures",
        ):
            (self.root / rel).mkdir(parents=True, exist_ok=True)

        packages_dir = self.root / "packages"
        stage_common_sh_into(packages_dir, root=ROOT)
        self.path_replacements = [
            ("/var/log/aetherflow/install-", f"{self.root}/var/log/aetherflow/install-"),
            ("/var/log/aetherflow/install.log", f"{self.root}/var/log/aetherflow/install.log"),
            ("/var/log/aetherflow/remove-", f"{self.root}/var/log/aetherflow/remove-"),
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

        # Install fast /bin/sh shims for hot commands
        for name, template in (
            ("systemctl", SYSTEMCTL_SHIM),
            ("dpkg", DPKG_SHIM),
            ("chown", CHOWN_SHIM),
            ("curl", CURL_WRAPPER),
        ):
            p = self.root / "mock-bin" / name
            p.write_text(template.replace("__TEST_ROOT__", str(self.root)), encoding="utf-8")
            p.chmod(0o755)

        catalog_str_keys = {f"{k[0]}=={k[1]}": v for k, v in WHEEL_CATALOG.items()}
        rendered_mock = (
            MOCK_PYTHON
            .replace("__TEST_ROOT__", str(self.root))
            .replace("__REAL_PYTHON3__", sys.executable)
            .replace("__WHEEL_CATALOG__", json.dumps(catalog_str_keys))
        )
        mock_py = self.root / "mock-bin" / "_mock_python"
        mock_py.write_text(rendered_mock, encoding="utf-8")
        mock_py.chmod(0o755)

        for cmd in ("apt-get", "getent", "groupdel", "id", "useradd", "userdel"):
            p = self.root / "mock-bin" / cmd
            p.write_text(rendered_mock, encoding="utf-8")
            p.chmod(0o755)

        py_wrapper = self.root / "mock-bin" / "python3"
        py_wrapper.write_text(
            f"#!/bin/sh\n"
            f'if [ "${{1:-}}" = "-m" ] && [ "${{2:-}}" = "venv" ]; then\n'
            f'    exec "{mock_py}" python3 "$@"\n'
            f"fi\n"
            f'if [ "${{1:-}}" = "-I" ] && [ "${{2:-}}" = "-m" ] && [ "${{3:-}}" = "venv" ]; then\n'
            f'    exec "{mock_py}" python3 "$@"\n'
            f"fi\n"
            f'if [ "${{1:-}}" = "-I" ] && [ "${{2:-}}" = "-c" ]; then\n'
            f'    case "${{3:-}}" in *ensurepip*) exec "{mock_py}" python3 "$@" ;; esac\n'
            f"fi\n"
            f'exec "{sys.executable}" "$@"\n',
            encoding="utf-8",
        )
        py_wrapper.chmod(0o755)

        build_fake_kapowarr_zip(self.root / "fixtures/kapowarr-1.3.0.zip", "1.3.0")
        build_fake_kapowarr_zip(self.root / "fixtures/kapowarr-1.3.1.zip", "1.3.1")
        build_fake_kapowarr_zip(self.root / "fixtures/kapowarr-1.3.2.zip", "1.3.2")

        # Hermetic fake /proc tree for af_listener_owned_by_unit
        self.proc_root = self.root / "proc"
        (self.proc_root / "net").mkdir(parents=True, exist_ok=True)
        tcp_header = "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n"
        (self.proc_root / "net/tcp").write_text(tcp_header, encoding="utf-8")
        (self.proc_root / "net/tcp6").write_text(tcp_header, encoding="utf-8")

        # Hermetic allowlisted base environment (never **os.environ)
        self.base_env = {
            "PATH": f"{self.root}/mock-bin:/usr/local/bin:/usr/bin:/bin",
            "HOME": str(self.root / "home-root"),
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
            "AF_KAPOWARR_READINESS_ATTEMPTS": "2",
            "AF_READINESS_ATTEMPTS": "2",
            "AETHERFLOW_SKIP_ENV_FILES": "1",
            "MASTER_USER": "alice",
            "MASTER_PASS": "Sup3rS3cretKapowarrPass!",
        }

    def run_script(self, kind="install", test_cfg=None, unset_env=(), **env_overrides):
        cfg = {"version": "1.3.2", "arch": "amd64", "pip_version": "24.0"}
        if test_cfg:
            cfg.update(test_cfg)
        (self.root / ".test-config.json").write_text(json.dumps(cfg, indent=2), encoding="utf-8")

        src_path = ROOT / f"packages/package/{kind}/{kind}package-kapowarr"
        rebased = replace_paths_once(src_path.read_text(encoding="utf-8"), self.path_replacements)
        dst_dir = self.root / f"packages/package/{kind}"
        dst_dir.mkdir(parents=True, exist_ok=True)
        dst_script = dst_dir / f"{kind}package-kapowarr"
        dst_script.write_text(rebased, encoding="utf-8")
        dst_script.chmod(0o755)

        env = dict(self.base_env)
        for k in unset_env:
            env.pop(k, None)
        env.update(env_overrides)
        subprocess.run(
            [str(self.root / "mock-bin/_mock_python"), "sync-proc"],
            env=env,
            check=True,
            capture_output=True,
            text=True,
            timeout=30,
        )
        return subprocess.run(
            ["bash", str(dst_script)],
            env=env,
            capture_output=True,
            text=True,
            timeout=90,
        )

    def read_env_map(self):
        env_file = self.root / "etc/kapowarr/kapowarr.env"
        out = {}
        for line in env_file.read_text(encoding="utf-8").splitlines():
            s = line.strip()
            if not s or s.startswith("#") or "=" not in s:
                continue
            k, v = s.split("=", 1)
            out[k.strip()] = v.strip()
        return out

    def read_jsonl(self, name):
        p = self.root / name
        if not p.exists():
            return []
        return [json.loads(line) for line in p.read_text(encoding="utf-8").splitlines() if line.strip()]

    def read_install_log(self):
        log_path = self.root / "var/log/aetherflow/install-kapowarr.log"
        return log_path.read_text(encoding="utf-8") if log_path.exists() else ""

    def test_fresh_install_hashed_lock_offline_seed_db_staging_and_no_leaks(self):
        res = self.run_script("install", test_cfg={"version": "1.3.2"})
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)

        # Progress milestones, lock, version receipt
        self.assertIn("[PROGRESS:10]", res.stdout)
        self.assertIn("[PROGRESS:100]", res.stdout)
        self.assertTrue((self.root / "install/.kapowarr.lock").is_file())
        self.assertEqual((self.root / "opt/kapowarr/.af-version").read_text().strip(), "1.3.2")
        self.assertIn("Kapowarr 1.3.2", (self.root / "opt/kapowarr/Kapowarr.py").read_text())
        self.assertTrue((self.root / "opt/kapowarr/Kapowarr.py").stat().st_mode & 0o111)
        self.assertFalse((self.root / "opt/kapowarr/__pycache__").exists())

        # Hash-pinned dependency lock kept as audit evidence (0644); venv built in isolated mode.
        req_lock = self.root / "opt/kapowarr/.af-requirements.lock"
        self.assertTrue(req_lock.is_file())
        self.assertEqual(req_lock.stat().st_mode & 0o777, 0o644)
        self.assertIn("--hash=sha256:", req_lock.read_text())

        # RAR binaries: non-Linux deleted; rar_linux_64 executable on amd64
        self.assertTrue((self.root / "opt/kapowarr/backend/lib/rar_linux_64").stat().st_mode & 0o111)
        self.assertFalse((self.root / "opt/kapowarr/backend/lib/rar_bsd_64").exists())
        self.assertFalse((self.root / "opt/kapowarr/backend/lib/rar_windows_64.exe").exists())

        # APT packages: python3-venv + libstdc++6 on amd64; NO build toolchain / python3-pip
        apt_calls = [c for c in self.read_jsonl("commands.jsonl") if c["cmd"] == "apt-get" and "install" in c["args"]]
        self.assertEqual(len(apt_calls), 1)
        apt_pkgs = apt_calls[0]["args"]
        for required in ("curl", "ca-certificates", "python3", "python3-venv", "libstdc++6"):
            self.assertIn(required, apt_pkgs)
        for dropped in ("build-essential", "python3-dev", "libffi-dev", "libssl-dev", "pkg-config", "python3-pip"):
            self.assertNotIn(dropped, apt_pkgs)

        # useradd uses --no-create-home
        useradd_calls = [c for c in self.read_jsonl("commands.jsonl") if c["cmd"] == "useradd"]
        self.assertEqual(len(useradd_calls), 1)
        self.assertIn("--no-create-home", useradd_calls[0]["args"])
        self.assertNotIn("--create-home", useradd_calls[0]["args"])

        # db_staging directory and root-owned /opt/kapowarr/db symlink
        db_staging = self.root / "var/lib/kapowarr/db_staging"
        self.assertTrue(db_staging.is_dir())
        self.assertEqual(db_staging.stat().st_mode & 0o777, 0o750)
        db_link = self.root / "opt/kapowarr/db"
        self.assertTrue(db_link.is_symlink())
        self.assertEqual(os.readlink(db_link), str(db_staging))

        # Pip calls: --version, --dry-run --report, then --require-hashes --no-deps --only-binary=:all:
        # NO --upgrade pip wheel setuptools
        pip_calls = self.read_jsonl("pip.jsonl")
        self.assertEqual(len(pip_calls), 3)
        for call in pip_calls:
            self.assertNotIn("--upgrade", call["args"])
            self.assertIn("--isolated", call["args"])
        dry_run_args = pip_calls[1]["args"]
        for flag in ("--dry-run", "--ignore-installed", "--only-binary=:all:", "--report"):
            self.assertIn(flag, dry_run_args)
        install_args = pip_calls[2]["args"]
        for flag in ("--no-cache-dir", "--require-hashes", "--no-deps", "--only-binary=:all:", "-r"):
            self.assertIn(flag, install_args)
        lock_text = pip_calls[2]["req_content"]
        self.assertIn("flask==3.0.3", lock_text)
        self.assertIn("--hash=sha256:" + ("1" * 64), lock_text)
        self.assertIn("waitress==3.0.2", lock_text)
        self.assertIn("--hash=sha256:" + ("2" * 64), lock_text)
        self.assertIn("cryptography==46.0.5", lock_text)
        self.assertIn("--hash=sha256:" + ("3" * 64), lock_text)

        # Build environments scrubbed: no MASTER_PASS / AF_CONFIG_PASS / AF_PASS, private HOME, PIP_CONFIG_FILE=/dev/null
        build_envs = self.read_jsonl("build-envs.jsonl")
        self.assertGreaterEqual(len(build_envs), 4)
        for be in build_envs:
            self.assertFalse(be["has_master_pass"], f"MASTER_PASS leaked into {be}")
            self.assertFalse(be["has_config_pass"], f"AF_CONFIG_PASS leaked into {be}")
            self.assertFalse(be["has_af_pass"], f"AF_PASS leaked into {be}")
            self.assertEqual(be["PIP_CONFIG_FILE"], "/dev/null")
            self.assertEqual(be["PYTHONNOUSERSITE"], "1")
            self.assertNotEqual(be["HOME"], str(self.root / "var/lib/kapowarr"))

        # Venv relocated cleanly from staging path (shebang on console scripts, activate*, pyvenv.cfg)
        venv_dir = self.root / "opt/kapowarr/venv"
        pip_lines = (venv_dir / "bin/pip").read_text(encoding="utf-8").splitlines()
        self.assertTrue(pip_lines, "venv/bin/pip should not be empty")
        self.assertEqual(pip_lines[0], f"#!{venv_dir}/bin/python3")
        self.assertNotIn(".kapowarr-stage.", pip_lines[0])
        self.assertNotIn(".kapowarr-stage.", (venv_dir / "bin/activate").read_text(encoding="utf-8"))
        self.assertNotIn(".kapowarr-stage.", (venv_dir / "bin/Activate.ps1").read_text(encoding="utf-8"))
        self.assertNotIn(".kapowarr-stage.", (venv_dir / "pyvenv.cfg").read_text(encoding="utf-8"))
        self.assertFalse(list((self.root / "opt").glob(".kapowarr-stage.*")))
        unit_text = (self.root / "etc/systemd/system/af-kapowarr.service").read_text(encoding="utf-8")
        self.assertIn(f"ExecStart={venv_dir}/bin/python3 {self.root}/opt/kapowarr/Kapowarr.py", unit_text)

        # Offline DB seeding hashed credentials and rotated api_key
        db_cfg = read_sqlite_config(self.root / "var/lib/kapowarr/Kapowarr.db")
        self.assertTrue(db_cfg.get("auth_username"))
        self.assertTrue(db_cfg.get("auth_password"))
        self.assertNotEqual(db_cfg["auth_username"], "alice")
        self.assertNotEqual(db_cfg["auth_password"], "Sup3rS3cretKapowarrPass!")
        self.assertTrue(db_cfg.get("api_key"))
        self.assertNotEqual(db_cfg["api_key"], db_cfg.get("_test_initial_api_key"))

        # Post-start login verification ran with 0600 file and zero password in argv
        verifs = self.read_jsonl("auth-verifications.jsonl")
        self.assertEqual(len(verifs), 1)
        self.assertEqual(verifs[0]["username"], "alice")
        self.assertEqual(verifs[0]["password_len"], len("Sup3rS3cretKapowarrPass!"))
        self.assertEqual(verifs[0]["payload_mode"], 0o600)
        self.assertFalse(verifs[0]["argv_has_password"])
        self.assertTrue(verifs[0]["verified_ok"])

        # Secrets (password and both api keys) never leaked anywhere
        log_text = self.read_install_log()
        cmds_text = (self.root / "commands.jsonl").read_text(encoding="utf-8")
        for secret in ("Sup3rS3cretKapowarrPass!", db_cfg["api_key"], db_cfg.get("_test_initial_api_key", "")):
            if not secret:
                continue
            for text in (res.stdout, res.stderr, log_text, cmds_text):
                self.assertNotIn(secret, text)

    def test_fresh_install_with_auth_already_set_fails_closed(self):
        # Pre-seed Kapowarr.db with existing auth on a fresh install (no lock, no .retained)
        seed_sqlite_config(
            self.root / "var/lib/kapowarr/Kapowarr.db",
            {
                "auth_salt": b"0" * 32,
                "auth_username": "preexisting-user-hash",
                "auth_password": "preexisting-pass-hash",
                "api_key": "preexistingapikey0123456789abcde",
                "url_base": "",
            },
        )
        res = self.run_script("install", test_cfg={"version": "1.3.2"})
        self.assertNotEqual(res.returncode, 0)
        combined = res.stdout + res.stderr + self.read_install_log()
        self.assertIn("already-configured", combined)
        self.assertFalse((self.root / "install/.kapowarr.lock").exists())
        self.assertNotIn("Sup3rS3cretKapowarrPass!", combined)

    def test_fresh_install_without_password_fails_closed(self):
        res = self.run_script(
            "install",
            test_cfg={"version": "1.3.2"},
            unset_env=("MASTER_PASS",),
        )
        self.assertNotEqual(res.returncode, 0)
        combined = res.stdout + res.stderr + self.read_install_log()
        self.assertIn("admin password is required", combined)
        self.assertFalse((self.root / "install/.kapowarr.lock").exists())
        self.assertFalse((self.root / "opt/kapowarr").exists())

    def test_retained_auth_method_0_is_seeded_and_api_key_rotated(self):
        res1 = self.run_script("install", test_cfg={"version": "1.3.1"})
        self.assertEqual(res1.returncode, 0, res1.stdout + res1.stderr)

        # Simulate retained instance whose auth was disabled (method=0) with an old api_key
        old_key = "oldunauthenticatedkey01234567890"
        seed_sqlite_config(
            self.root / "var/lib/kapowarr/Kapowarr.db",
            {
                "auth_username": "",
                "auth_password": "",
                "api_key": old_key,
            },
        )

        # Update with AF_KEEP_EXISTING_SECRETS=true must still initialize method=0 and rotate api_key
        res2 = self.run_script(
            "install",
            test_cfg={"version": "1.3.2"},
            AF_PACKAGE_ACTION="update",
            AF_KEEP_EXISTING_SECRETS="true",
            AF_PASS="RotatedRetainedPass#42",
        )
        self.assertEqual(res2.returncode, 0, res2.stdout + res2.stderr)

        db_cfg = read_sqlite_config(self.root / "var/lib/kapowarr/Kapowarr.db")
        self.assertTrue(db_cfg.get("auth_username"))
        self.assertTrue(db_cfg.get("auth_password"))
        self.assertTrue(db_cfg.get("api_key"))
        self.assertNotEqual(db_cfg["api_key"], old_key)

        verifs = self.read_jsonl("auth-verifications.jsonl")
        self.assertEqual(len(verifs), 2)
        self.assertTrue(verifs[-1]["verified_ok"])
        self.assertNotIn("RotatedRetainedPass#42", self.read_install_log())
        self.assertNotIn(db_cfg["api_key"], self.read_install_log())

    def test_update_port_retention_and_explicit_port_override(self):
        res1 = self.run_script("install", test_cfg={"version": "1.3.1"}, AF_APP_PORT="9451", AF_BIND_ADDRESS="127.0.0.2")
        self.assertEqual(res1.returncode, 0, res1.stdout + res1.stderr)
        self.assertEqual(self.read_env_map()["KAPOWARR_PORT"], "9451")

        # Quote retained values in kapowarr.env and add custom TZ + custom folder override
        env_file = self.root / "etc/kapowarr/kapowarr.env"
        env_file.write_text(
            'KAPOWARR_HOST="127.0.0.2"\n'
            'KAPOWARR_PORT="9451"\n'
            'KAPOWARR_DB_FOLDER="/custom/db"\n'
            'KAPOWARR_TEMP_DOWNLOAD_FOLDER="/custom/tmp"\n'
            'KAPOWARR_LOG_FOLDER="/custom/logs"\n'
            'TZ=America/New_York\n',
            encoding="utf-8",
        )

        # Update WITHOUT AF_APP_PORT retains 9451 and unquoted 127.0.0.2, overrides managed folders with warning
        res2 = self.run_script("install", test_cfg={"version": "1.3.2"}, AF_PACKAGE_ACTION="update")
        self.assertEqual(res2.returncode, 0, res2.stdout + res2.stderr)
        env_map = self.read_env_map()
        self.assertEqual(env_map["KAPOWARR_PORT"], "9451")
        self.assertEqual(env_map["KAPOWARR_HOST"], "127.0.0.2")
        self.assertEqual(env_map["KAPOWARR_DB_FOLDER"], str(self.root / "var/lib/kapowarr"))
        self.assertEqual(env_map["KAPOWARR_TEMP_DOWNLOAD_FOLDER"], str(self.root / "var/lib/kapowarr/temp_downloads"))
        self.assertEqual(env_map["KAPOWARR_LOG_FOLDER"], str(self.root / "var/lib/kapowarr/logs"))
        self.assertEqual(env_map["TZ"], "America/New_York")
        self.assertIn("Overrode custom KAPOWARR_DB_FOLDER", res2.stdout + res2.stderr)

        # Explicit different AF_APP_PORT IS applied
        res3 = self.run_script("install", test_cfg={"version": "1.3.2"}, AF_PACKAGE_ACTION="reinstall", AF_APP_PORT="9551")
        self.assertEqual(res3.returncode, 0, res3.stdout + res3.stderr)
        self.assertEqual(self.read_env_map()["KAPOWARR_PORT"], "9551")

    def test_url_base_reset_by_default_and_explicit_override_and_slash(self):
        res1 = self.run_script("install", test_cfg={"version": "1.3.1"})
        self.assertEqual(res1.returncode, 0, res1.stdout + res1.stderr)
        orig_key = read_sqlite_config(self.root / "var/lib/kapowarr/Kapowarr.db")["api_key"]

        # Set a custom retained url_base='/comics' in DB
        seed_sqlite_config(self.root / "var/lib/kapowarr/Kapowarr.db", {"url_base": "/comics"})

        # Update WITHOUT AF_KAPOWARR_URL_BASE resets url_base to '' with warning, preserves existing api_key
        res2 = self.run_script("install", test_cfg={"version": "1.3.2"}, AF_PACKAGE_ACTION="update")
        self.assertEqual(res2.returncode, 0, res2.stdout + res2.stderr)
        db_cfg = read_sqlite_config(self.root / "var/lib/kapowarr/Kapowarr.db")
        self.assertEqual(db_cfg["url_base"], "")
        self.assertEqual(db_cfg["api_key"], orig_key)
        self.assertIn("Reset retained Kapowarr url_base ('/comics') to ''", res2.stdout + res2.stderr)

        # Retained url_base='/' does not crash and normalizes cleanly to ''
        seed_sqlite_config(self.root / "var/lib/kapowarr/Kapowarr.db", {"url_base": "/"})
        res3 = self.run_script("install", test_cfg={"version": "1.3.2"}, AF_PACKAGE_ACTION="reinstall")
        self.assertEqual(res3.returncode, 0, res3.stdout + res3.stderr)
        self.assertEqual(read_sqlite_config(self.root / "var/lib/kapowarr/Kapowarr.db")["url_base"], "")

        # Explicit AF_KAPOWARR_URL_BASE='/comics' is kept and probed at /comics/api/public
        res4 = self.run_script(
            "install",
            test_cfg={"version": "1.3.2"},
            AF_PACKAGE_ACTION="reinstall",
            AF_KAPOWARR_URL_BASE="/comics",
        )
        self.assertEqual(res4.returncode, 0, res4.stdout + res4.stderr)
        self.assertEqual(read_sqlite_config(self.root / "var/lib/kapowarr/Kapowarr.db")["url_base"], "/comics")
        curl_urls = [c.get("url", "") for c in self.read_jsonl("commands.jsonl") if c["cmd"] == "curl"]
        self.assertTrue(any(u.endswith("/comics/api/public") for u in curl_urls))

    def test_digest_missing_fails_closed_and_operator_sha256_override_works(self):
        # Missing GitHub digest without override fails closed with missing-digest reason (not URL-as-hash bug)
        res_fail = self.run_script("install", test_cfg={"version": "1.3.2", "failure": "no-checksum"})
        self.assertNotEqual(res_fail.returncode, 0)
        combined_fail = res_fail.stdout + res_fail.stderr + self.read_install_log()
        self.assertIn("Missing required SHA-256 digest", combined_fail)
        self.assertNotIn("Malformed SHA-256 digest", combined_fail)
        self.assertFalse((self.root / "install/.kapowarr.lock").exists())

        # Missing GitHub digest WITH operator override AF_KAPOWARR_SHA256 succeeds
        zip_sha = hashlib.sha256((self.root / "fixtures/kapowarr-1.3.2.zip").read_bytes()).hexdigest()
        res_ok = self.run_script(
            "install",
            test_cfg={"version": "1.3.2", "failure": "no-checksum"},
            AF_KAPOWARR_SHA256=zip_sha,
        )
        self.assertEqual(res_ok.returncode, 0, res_ok.stdout + res_ok.stderr)
        self.assertTrue((self.root / "install/.kapowarr.lock").is_file())

    def test_pypi_verification_failures_and_old_pip_fail_closed(self):
        cases = [
            ("pypi-missing-hash", "PyPI SHA-256"),
            ("pypi-yanked", "PyPI SHA-256"),
            ("pypi-bad-url", "PyPI SHA-256"),
            ("pypi-hash-mismatch", "PyPI SHA-256"),
            ("report-bad-host", "pip dependency resolution report"),
            ("report-yanked", "pip dependency resolution report"),
        ]
        for fail_mode, expected_msg in cases:
            with self.subTest(fail_mode=fail_mode):
                res = self.run_script("install", test_cfg={"version": "1.3.2", "failure": fail_mode})
                self.assertNotEqual(res.returncode, 0, f"{fail_mode} must fail closed")
                combined = res.stdout + res.stderr + self.read_install_log()
                self.assertIn(expected_msg, combined)
                self.assertNotIn("Sup3rS3cretKapowarrPass!", combined)
                self.assertFalse((self.root / "install/.kapowarr.lock").exists())

        # Pip 22.0.2 (Ubuntu 22.04) fails closed with clear message
        res_old_pip = self.run_script("install", test_cfg={"version": "1.3.2", "pip_version": "22.0.2"})
        self.assertNotEqual(res_old_pip.returncode, 0)
        combined_pip = res_old_pip.stdout + res_old_pip.stderr + self.read_install_log()
        self.assertIn("pip >= 22.2", combined_pip)
        self.assertIn("22.0.2", combined_pip)
        self.assertFalse((self.root / "install/.kapowarr.lock").exists())

    def test_old_bundled_pip_fails_before_user_creation_or_download(self):
        # Ubuntu 22.04: python3-venv bundles pip 22.0.2 -> refuse before useradd/download/extract.
        res = self.run_script("install", test_cfg={"version": "1.3.2", "ensurepip_version": "22.0.2"})
        self.assertNotEqual(res.returncode, 0)
        combined = res.stdout + res.stderr + self.read_install_log()
        self.assertIn("python3-venv bundles pip 22.0.2", combined)
        commands = [c["cmd"] for c in self.read_jsonl("commands.jsonl")] if (self.root / "commands.jsonl").exists() else []
        self.assertNotIn("useradd", commands)
        self.assertFalse((self.root / "opt/kapowarr").exists())
        self.assertFalse((self.root / "install/.kapowarr.lock").exists())

    def test_bind_address_validation_rejects_brackets_and_leading_dash(self):
        for bad_bind in ("[::1]", "-o", "--host", "not-an-ip.example", "127.0.0.1 evil"):
            with self.subTest(bad_bind=bad_bind):
                res = self.run_script("install", test_cfg={"version": "1.3.2"}, AF_BIND_ADDRESS=bad_bind)
                self.assertNotEqual(res.returncode, 0)
                self.assertIn("Invalid bind address", res.stdout + res.stderr + self.read_install_log())
                self.assertFalse((self.root / "install/.kapowarr.lock").exists())

        # Valid IPv6 unbracketed and localhost accepted
        res_v6 = self.run_script("install", test_cfg={"version": "1.3.2"}, AF_BIND_ADDRESS="::1")
        self.assertEqual(res_v6.returncode, 0, res_v6.stdout + res_v6.stderr)
        self.assertEqual(self.read_env_map()["KAPOWARR_HOST"], "::1")

    def test_arm64_rar_not_executable_and_warns_without_libstdcpp(self):
        res = self.run_script("install", test_cfg={"version": "1.3.2", "arch": "arm64"})
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        rar_path = self.root / "opt/kapowarr/backend/lib/rar_linux_64"
        self.assertTrue(rar_path.is_file())
        self.assertEqual(rar_path.stat().st_mode & 0o111, 0, "rar_linux_64 must not be executable on arm64")
        self.assertFalse((self.root / "opt/kapowarr/backend/lib/rar_bsd_64").exists())
        self.assertFalse((self.root / "opt/kapowarr/backend/lib/rar_windows_64.exe").exists())
        self.assertIn("RAR/CBR conversion is unsupported", res.stdout + res.stderr)
        apt_calls = [c for c in self.read_jsonl("commands.jsonl") if c["cmd"] == "apt-get" and "install" in c["args"]]
        self.assertNotIn("libstdc++6", apt_calls[0]["args"])

    def test_symlink_in_data_dir_not_followed_by_root_chmod(self):
        # 1. Symlink at managed subdir refuses install and never modifies target permissions
        outside_dir = self.root / "outside-target"
        outside_dir.mkdir(mode=0o700)
        outside_dir.chmod(0o700)
        data_dir = self.root / "var/lib/kapowarr"
        data_dir.mkdir(parents=True, exist_ok=True)
        (data_dir / "logs").symlink_to(outside_dir)

        res_bad = self.run_script("install", test_cfg={"version": "1.3.2"})
        self.assertNotEqual(res_bad.returncode, 0)
        self.assertEqual(outside_dir.stat().st_mode & 0o777, 0o700)
        self.assertFalse((self.root / "install/.kapowarr.lock").exists())

        # Remove bad subdir symlink and plant a stray file symlink inside data_dir
        (data_dir / "logs").unlink()
        outside_file = self.root / "outside-secret.txt"
        outside_file.write_text("sensitive", encoding="utf-8")
        outside_file.chmod(0o600)
        (data_dir / "evil-link").symlink_to(outside_file)

        res_ok = self.run_script("install", test_cfg={"version": "1.3.2"})
        self.assertEqual(res_ok.returncode, 0, res_ok.stdout + res_ok.stderr)
        # Stray symlink target mode untouched (0600)
        self.assertEqual(outside_file.stat().st_mode & 0o777, 0o600)

    def test_scoped_backup_excludes_temp_downloads_and_logs(self):
        res1 = self.run_script("install", test_cfg={"version": "1.3.1"})
        self.assertEqual(res1.returncode, 0, res1.stdout + res1.stderr)
        before_backups = set((self.root / "opt").glob("kapowarr.af-backup.*"))
        self.assertEqual(len(before_backups), 1)
        (self.root / "var/lib/kapowarr/temp_downloads/huge.cbz").write_bytes(b"BIG-TEMP-PAYLOAD")
        (self.root / "var/lib/kapowarr/logs/Kapowarr.log").write_text("log data\n", encoding="utf-8")

        res2 = self.run_script("install", test_cfg={"version": "1.3.2"}, AF_PACKAGE_ACTION="update")
        self.assertEqual(res2.returncode, 0, res2.stdout + res2.stderr)

        # stage_app_archive creates one transaction/backup directory per install/update,
        # and finish_app_archive_update / write_lock retain the newest 2 completed backups.
        after_backups = set((self.root / "opt").glob("kapowarr.af-backup.*"))
        self.assertEqual(len(after_backups), 2)
        new_backups = list(after_backups - before_backups)
        self.assertEqual(len(new_backups), 1)
        backup = new_backups[0]
        self.assertTrue((backup / "app").is_dir())
        recovery = json.loads((backup / "recovery.json").read_text(encoding="utf-8"))
        self.assertIn(str(self.root / "var/lib/kapowarr/Kapowarr.db"), recovery["state_paths"])
        self.assertIn(str(self.root / "var/lib/kapowarr/Kapowarr.db-wal"), recovery["state_paths"])
        self.assertIn(str(self.root / "var/lib/kapowarr/Kapowarr.db-shm"), recovery["state_paths"])
        self.assertIn(str(self.root / "etc/kapowarr"), recovery["state_paths"])
        self.assertNotIn(str(self.root / "var/lib/kapowarr"), recovery["state_paths"])
        # Confirm huge.cbz and logs were NOT copied into any backup
        for bdir in after_backups:
            copied_names = [p.name for p in bdir.rglob("*")]
            self.assertNotIn("huge.cbz", copied_names)
            self.assertNotIn("Kapowarr.log", copied_names)

    def test_post_start_auth_verify_and_readiness_failures_roll_back(self):
        # 1. Post-start login verification failure rolls back fresh install cleanly
        res_auth = self.run_script("install", test_cfg={"version": "1.3.2", "failure": "auth-verify-fail"})
        self.assertNotEqual(res_auth.returncode, 0)
        self.assertIn("post-start login verification failed", res_auth.stdout + res_auth.stderr + self.read_install_log())
        self.assertFalse((self.root / "install/.kapowarr.lock").exists())
        self.assertFalse((self.root / "opt/kapowarr").exists())
        self.assertFalse((self.root / "etc/systemd/system/af-kapowarr.service").exists())

        # 2. Readiness failure on fresh install leaves no lock/unit
        res_rdy = self.run_script("install", test_cfg={"version": "1.3.2", "failure": "readiness"})
        self.assertNotEqual(res_rdy.returncode, 0)
        self.assertFalse((self.root / "install/.kapowarr.lock").exists())
        self.assertFalse((self.root / "etc/systemd/system/af-kapowarr.service").exists())

        # 3. Readiness failure on update rolls back to previous version & DB
        res1 = self.run_script("install", test_cfg={"version": "1.3.1"})
        self.assertEqual(res1.returncode, 0, res1.stdout + res1.stderr)
        seed_sqlite_config(self.root / "var/lib/kapowarr/Kapowarr.db", {"comicvine_api_key": "keep-me"})

        res_upd = self.run_script(
            "install",
            test_cfg={"version": "1.3.2", "failure": "readiness"},
            AF_PACKAGE_ACTION="update",
        )
        self.assertNotEqual(res_upd.returncode, 0)
        self.assertEqual((self.root / "opt/kapowarr/.af-version").read_text().strip(), "1.3.1")
        self.assertEqual(read_sqlite_config(self.root / "var/lib/kapowarr/Kapowarr.db")["comicvine_api_key"], "keep-me")
        self.assertTrue((self.root / ".service-running").exists())

    def test_stale_group_useradd_and_remover_stage_cleanup_and_messages(self):
        # Pre-populate a stale kapowarr group (no user yet) to verify useradd --gid fallback
        (self.root / ".mock-state.json").write_text(json.dumps({"group_kapowarr": True}), encoding="utf-8")
        res1 = self.run_script("install", test_cfg={"version": "1.3.1"})
        self.assertEqual(res1.returncode, 0, res1.stdout + res1.stderr)
        useradd_calls = [c for c in self.read_jsonl("commands.jsonl") if c["cmd"] == "useradd"]
        self.assertIn("--gid", useradd_calls[-1]["args"])
        self.assertIn("--no-create-home", useradd_calls[-1]["args"])

        # Plant a stale staging dir and verify retained uninstall cleans it unconditionally with accurate message
        stale_stage = self.root / "opt/.kapowarr-stage.stale99"
        stale_stage.mkdir(parents=True, exist_ok=True)
        (self.root / "commands.jsonl").unlink(missing_ok=True)

        rem_ret = self.run_script("remove", DELETE_DATA="false")
        self.assertEqual(rem_ret.returncode, 0, rem_ret.stdout + rem_ret.stderr)
        self.assertFalse(stale_stage.exists(), "Stale stage dir must be cleaned even when DELETE_DATA=false")
        self.assertIn("retained", rem_ret.stdout)
        self.assertNotIn("unless DELETE_DATA=true", rem_ret.stdout)
        self.assertTrue((self.root / "install/.kapowarr.retained").is_file())
        self.assertTrue((self.root / "var/lib/kapowarr/Kapowarr.db").is_file())
        # Verify no duplicate systemctl daemon-reload (only 1 from purge_systemd_unit)
        reloads = [c for c in self.read_jsonl("commands.jsonl") if c["cmd"] == "systemctl" and c.get("sub") == "daemon-reload"]
        self.assertEqual(len(reloads), 1)

        # Reinstall after retained uninstall preserves existing DB, then DELETE_DATA=true purges everything
        res_re = self.run_script("install", test_cfg={"version": "1.3.2"})
        self.assertEqual(res_re.returncode, 0, res_re.stdout + res_re.stderr)

        rem_purge = self.run_script("remove", DELETE_DATA="true")
        self.assertEqual(rem_purge.returncode, 0, rem_purge.stdout + rem_purge.stderr)
        self.assertIn("purged", rem_purge.stdout)
        self.assertFalse((self.root / "install/.kapowarr.lock").exists())
        self.assertFalse((self.root / "install/.kapowarr.retained").exists())
        self.assertFalse((self.root / "var/lib/kapowarr").exists())
        self.assertFalse((self.root / "etc/kapowarr").exists())
        self.assertFalse(list((self.root / "opt").glob("kapowarr.af-backup.*")))
        state = json.loads((self.root / ".mock-state.json").read_text(encoding="utf-8"))
        self.assertTrue(state.get("purged_user"))
        self.assertTrue(state.get("purged_group"))

    def test_foreign_listener_before_start_refused_without_starting_or_sending_auth(self):
        res = self.run_script(
            "install",
            test_cfg={
                "version": "1.3.2",
                "foreign_listeners": [{
                    "pid": 9999,
                    "ppid": 1,
                    "comm": "nc",
                    "uid": 1000,
                    "addr": "127.0.0.1",
                    "port": 8451,
                    "inode": 99991,
                }],
            },
        )
        self.assertNotEqual(res.returncode, 0)
        combined = res.stdout + res.stderr + self.read_install_log()
        self.assertIn("foreign process is already listening on port 8451", combined)
        self.assertNotIn("Sup3rS3cretKapowarrPass!", combined)
        self.assertFalse((self.root / "install/.kapowarr.lock").exists())
        self.assertFalse((self.root / "opt/kapowarr").exists())
        self.assertFalse((self.root / "etc/systemd/system/af-kapowarr.service").exists())

        cmds = self.read_jsonl("commands.jsonl")
        self.assertFalse(
            any(c["cmd"] == "systemctl" and c.get("sub") in ("start", "restart") for c in cmds),
            "Service must not be started when a foreign process already listens on the target port",
        )
        self.assertFalse(
            any(c["cmd"] == "curl" and c.get("url", "").endswith("/api/auth") for c in cmds),
            "Login payload must never be sent to a foreign listener",
        )
        self.assertEqual(self.read_jsonl("auth-verifications.jsonl"), [])

    def test_foreign_or_dual_listener_after_start_blocks_auth_payload_and_rolls_back(self):
        for fail_mode in ("foreign-after-start", "dual-listener-after-start"):
            with self.subTest(fail_mode=fail_mode):
                (self.root / "commands.jsonl").unlink(missing_ok=True)
                (self.root / "auth-verifications.jsonl").unlink(missing_ok=True)
                res = self.run_script("install", test_cfg={"version": "1.3.2", "failure": fail_mode})
                self.assertNotEqual(res.returncode, 0)
                combined = res.stdout + res.stderr + self.read_install_log()
                self.assertIn("not exclusively owned by active af-kapowarr.service", combined)
                self.assertNotIn("Sup3rS3cretKapowarrPass!", combined)
                self.assertFalse((self.root / "install/.kapowarr.lock").exists())
                self.assertFalse((self.root / "opt/kapowarr").exists())
                self.assertFalse((self.root / "etc/systemd/system/af-kapowarr.service").exists())

                cmds = self.read_jsonl("commands.jsonl")
                self.assertFalse(
                    any(c["cmd"] == "curl" and c.get("url", "").endswith("/api/auth") for c in cmds),
                    f"Login payload must never be sent under {fail_mode}",
                )
                self.assertEqual(self.read_jsonl("auth-verifications.jsonl"), [])

    def test_foreign_listener_before_auth_post_blocks_login_payload_and_rolls_back(self):
        res = self.run_script("install", test_cfg={"version": "1.3.2", "failure": "foreign-before-auth"})
        self.assertNotEqual(res.returncode, 0)
        combined = res.stdout + res.stderr + self.read_install_log()
        self.assertIn("post-start login verification", combined)
        self.assertIn("not exclusively owned by active af-kapowarr.service", combined)
        self.assertNotIn("Sup3rS3cretKapowarrPass!", combined)
        self.assertFalse((self.root / "install/.kapowarr.lock").exists())
        self.assertFalse((self.root / "opt/kapowarr").exists())
        self.assertFalse((self.root / "etc/systemd/system/af-kapowarr.service").exists())

        cmds = self.read_jsonl("commands.jsonl")
        self.assertTrue(
            any(c["cmd"] == "curl" and c.get("url", "").endswith("/api/public") for c in cmds),
            "Expected /api/public probe before listener hijack",
        )
        self.assertFalse(
            any(c["cmd"] == "curl" and c.get("url", "").endswith("/api/auth") for c in cmds),
            "POST /api/auth must never be sent once a foreign listener owns the port",
        )
        self.assertEqual(self.read_jsonl("auth-verifications.jsonl"), [])

    def test_foreign_listener_before_lock_rolls_back_without_publishing_receipt_or_lock(self):
        res1 = self.run_script("install", test_cfg={"version": "1.3.1"})
        self.assertEqual(res1.returncode, 0, res1.stdout + res1.stderr)
        self.assertEqual((self.root / "opt/kapowarr/.af-version").read_text().strip(), "1.3.1")

        # Reset public probe counter before update
        state_path = self.root / ".mock-state.json"
        state = json.loads(state_path.read_text(encoding="utf-8")) if state_path.exists() else {}
        state["public_probe_count"] = 0
        state_path.write_text(json.dumps(state), encoding="utf-8")

        res2 = self.run_script(
            "install",
            test_cfg={"version": "1.3.2", "failure": "foreign-before-lock"},
            AF_PACKAGE_ACTION="update",
        )
        self.assertNotEqual(res2.returncode, 0)
        combined = res2.stdout + res2.stderr + self.read_install_log()
        self.assertIn("version receipt and lock publication", combined)
        self.assertIn("not exclusively owned by active af-kapowarr.service", combined)
        self.assertEqual((self.root / "opt/kapowarr/.af-version").read_text().strip(), "1.3.1")
        self.assertIn("Kapowarr 1.3.1", (self.root / "opt/kapowarr/Kapowarr.py").read_text())

        # Verify login listener-ownership guard runs BEFORE the plaintext login payload is written
        src = (ROOT / "packages/package/install/installpackage-kapowarr").read_text(encoding="utf-8")
        guard_pos = src.index('require_kapowarr_listener_owned "post-start login verification"')
        payload_pos = src.index('LOGIN_PAYLOAD_FILE="${WORK_DIR}/auth-login.json"')
        self.assertLess(guard_pos, payload_pos, "Listener ownership guard must precede writing plaintext login payload")

    def test_lan_bind_succeeds_for_own_listener_and_refuses_foreign_wildcard(self):
        # 1. Fresh install with specific LAN bind (192.168.1.10 -> 0A01A8C0 in /proc/net/tcp) succeeds
        res_ok = self.run_script("install", test_cfg={"version": "1.3.1"}, AF_BIND_ADDRESS="192.168.1.10")
        self.assertEqual(res_ok.returncode, 0, res_ok.stdout + res_ok.stderr)
        self.assertTrue((self.root / "install/.kapowarr.lock").is_file())
        self.assertEqual(self.read_env_map()["KAPOWARR_HOST"], "192.168.1.10")
        self.assertIn("0A01A8C0:2103", (self.proc_root / "net/tcp").read_text(encoding="utf-8"))
        verifs = self.read_jsonl("auth-verifications.jsonl")
        self.assertEqual(len(verifs), 1)
        self.assertEqual(verifs[0]["url"], "http://192.168.1.10:8451/api/auth")

        # 2. Update retaining LAN KAPOWARR_HOST (without AF_BIND_ADDRESS) succeeds
        res_upd = self.run_script("install", test_cfg={"version": "1.3.2"}, AF_PACKAGE_ACTION="update")
        self.assertEqual(res_upd.returncode, 0, res_upd.stdout + res_upd.stderr)
        self.assertEqual((self.root / "opt/kapowarr/.af-version").read_text().strip(), "1.3.2")
        self.assertEqual(self.read_env_map()["KAPOWARR_HOST"], "192.168.1.10")

        # 3. Clean slate: foreign listener on 0.0.0.0:8451 after start alongside own LAN listener -> refused, no auth, no lock
        for p in (
            self.root / ".service-running",
            self.root / ".service-enabled",
            self.root / "commands.jsonl",
            self.root / "auth-verifications.jsonl",
            self.root / "install/.kapowarr.lock",
            self.root / "var/log/aetherflow/install-kapowarr.log",
            self.root / "etc/systemd/system/af-kapowarr.service",
        ):
            p.unlink(missing_ok=True)
        shutil.rmtree(self.root / "opt/kapowarr", ignore_errors=True)
        shutil.rmtree(self.root / "etc/kapowarr", ignore_errors=True)
        shutil.rmtree(self.root / "var/lib/kapowarr", ignore_errors=True)

        res_wild = self.run_script(
            "install",
            test_cfg={"version": "1.3.2", "failure": "foreign-wildcard-after-start"},
            AF_BIND_ADDRESS="192.168.1.10",
        )
        self.assertNotEqual(res_wild.returncode, 0)
        combined = res_wild.stdout + res_wild.stderr + self.read_install_log()
        self.assertIn("192.168.1.10", combined)
        self.assertIn("not exclusively owned by active af-kapowarr.service", combined)
        self.assertNotIn("Sup3rS3cretKapowarrPass!", combined)
        self.assertFalse((self.root / "install/.kapowarr.lock").exists())
        cmds = self.read_jsonl("commands.jsonl")
        self.assertFalse(any(c["cmd"] == "curl" and c.get("url", "").endswith("/api/auth") for c in cmds))
        self.assertEqual(self.read_jsonl("auth-verifications.jsonl"), [])

        # 4. Pre-start foreign listener on 0.0.0.0:8451 with LAN bind -> refused before starting, no auth, no lock
        (self.root / "commands.jsonl").unlink(missing_ok=True)
        (self.root / "var/log/aetherflow/install-kapowarr.log").unlink(missing_ok=True)
        res_pre = self.run_script(
            "install",
            test_cfg={
                "version": "1.3.2",
                "foreign_listeners": [{
                    "pid": 9999,
                    "ppid": 1,
                    "comm": "nc",
                    "uid": 1000,
                    "addr": "0.0.0.0",
                    "port": 8451,
                    "inode": 99991,
                }],
            },
            AF_BIND_ADDRESS="192.168.1.10",
        )
        self.assertNotEqual(res_pre.returncode, 0)
        combined = res_pre.stdout + res_pre.stderr + self.read_install_log()
        self.assertIn("foreign process is already listening on port 8451", combined)
        cmds = self.read_jsonl("commands.jsonl")
        self.assertFalse(any(c["cmd"] == "systemctl" and c.get("sub") in ("start", "restart") for c in cmds))
        self.assertFalse(any(c["cmd"] == "curl" and c.get("url", "").endswith("/api/auth") for c in cmds))
        self.assertFalse((self.root / "install/.kapowarr.lock").exists())

    def test_localhost_bind_maps_curl_probes_to_127_0_0_1_and_child_pid_listener_succeeds(self):
        res = self.run_script(
            "install",
            test_cfg={"version": "1.3.2", "listener_in_child": True},
            AF_BIND_ADDRESS="localhost",
        )
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        self.assertEqual(self.read_env_map()["KAPOWARR_HOST"], "localhost")
        self.assertTrue((self.root / "install/.kapowarr.lock").is_file())
        # Verify MainPID (5432) has no socket fd while child (5433) owns the listener socket
        self.assertEqual(list((self.proc_root / "5432/fd").iterdir()), [])
        self.assertTrue(list((self.proc_root / "5433/fd").iterdir()))

        curl_urls = [c.get("url", "") for c in self.read_jsonl("commands.jsonl") if c["cmd"] == "curl"]
        self.assertFalse(any("://localhost" in u for u in curl_urls), f"Expected 127.0.0.1, got localhost in {curl_urls}")
        verifs = self.read_jsonl("auth-verifications.jsonl")
        self.assertEqual(len(verifs), 1)
        self.assertEqual(verifs[0]["url"], "http://127.0.0.1:8451/api/auth")

    def test_prestart_scan_decodes_x_y_z_127_fails_closed_on_missing_proc_and_refuses_early_before_seeding(self):
        # 1. Unrelated listener on 10.0.0.127 (7F00000A in little-endian /proc/net/tcp) must NOT be treated as loopback
        res_ok = self.run_script(
            "install",
            test_cfg={
                "version": "1.3.1",
                "foreign_listeners": [{
                    "pid": 8888,
                    "ppid": 1,
                    "comm": "other",
                    "uid": 1000,
                    "addr": "10.0.0.127",
                    "port": 8451,
                    "inode": 88881,
                }],
            },
        )
        self.assertEqual(res_ok.returncode, 0, res_ok.stdout + res_ok.stderr)
        self.assertIn("7F00000A:2103", (self.proc_root / "net/tcp").read_text(encoding="utf-8"))
        self.assertTrue((self.root / "install/.kapowarr.lock").is_file())

        # 2. Early refusal on update with foreign listener: must fail BEFORE stage_app_archive stops the old service,
        # swaps /opt/kapowarr, or runs offline DB seeding / API-key rotation (even when DB auth is method=0).
        sentinel_key = "preexistingapikeymustnotrotate00"
        seed_sqlite_config(
            self.root / "var/lib/kapowarr/Kapowarr.db",
            {"auth_username": "", "auth_password": "", "api_key": sentinel_key},
        )
        (self.root / "commands.jsonl").unlink(missing_ok=True)
        (self.root / "var/log/aetherflow/install-kapowarr.log").unlink(missing_ok=True)
        res_early = self.run_script(
            "install",
            test_cfg={
                "version": "1.3.2",
                "foreign_listeners": [{
                    "pid": 9999,
                    "ppid": 1,
                    "comm": "squatter",
                    "uid": 1000,
                    "addr": "::1",
                    "port": 8451,
                    "inode": 99991,
                }],
            },
            AF_PACKAGE_ACTION="update",
        )
        self.assertNotEqual(res_early.returncode, 0)
        combined = res_early.stdout + res_early.stderr + self.read_install_log()
        self.assertIn("foreign process is already listening on port 8451", combined)
        cmds = self.read_jsonl("commands.jsonl")
        self.assertFalse(any(c["cmd"] == "systemctl" and c.get("sub") == "stop" for c in cmds))
        self.assertTrue((self.root / ".service-running").exists())
        self.assertEqual((self.root / "opt/kapowarr/.af-version").read_text().strip(), "1.3.1")
        # Offline DB seeding / API-key rotation did NOT execute
        db_cfg = read_sqlite_config(self.root / "var/lib/kapowarr/Kapowarr.db")
        self.assertEqual(db_cfg["api_key"], sentinel_key)
        self.assertEqual(db_cfg["auth_password"], "")

        # 3. Missing /proc/net/tcp fails CLOSED (error -> refuse), never open
        (self.root / ".service-running").unlink(missing_ok=True)
        (self.root / "commands.jsonl").unlink(missing_ok=True)
        (self.root / "var/log/aetherflow/install-kapowarr.log").unlink(missing_ok=True)
        res_missing = self.run_script(
            "install",
            test_cfg={"version": "1.3.2", "missing_proc_tcp": True},
            AF_PACKAGE_ACTION="update",
        )
        self.assertNotEqual(res_missing.returncode, 0)
        combined = res_missing.stdout + res_missing.stderr + self.read_install_log()
        self.assertIn("unable to verify TCP listeners", combined)
        cmds = self.read_jsonl("commands.jsonl")
        self.assertFalse(any(c["cmd"] == "systemctl" and c.get("sub") in ("start", "restart") for c in cmds))
        self.assertEqual((self.root / "opt/kapowarr/.af-version").read_text().strip(), "1.3.1")

    def test_default_paths_are_rewritable_without_env_overrides(self):
        # Default paths must be assigned to plain variables before parameter expansion so
        # path-rewriting fixtures (like InstallerFixture.rewrite) isolate them instead of
        # falling through :-/var/... to host /var/log/aetherflow, /var/lib/aetherflow, or /var/tmp.
        install_src = (ROOT / "packages/package/install/installpackage-kapowarr").read_text(encoding="utf-8")
        remove_src = (ROOT / "packages/package/remove/removepackage-kapowarr").read_text(encoding="utf-8")
        for forbidden in (
            ":-/var/log/aetherflow",
            ":-/var/lib/aetherflow",
            ":-/var/tmp",
        ):
            self.assertNotIn(forbidden, install_src)
            self.assertNotIn(forbidden, remove_src)


class KapowarrCatalogLifecycleContract(unittest.TestCase):
    assert_catalog_package_lifecycle = matrix.CatalogLifecycleMatrix.assert_catalog_package_lifecycle
    verify_active_state = matrix.CatalogLifecycleMatrix.verify_active_state
    verify_version_receipts_removed = matrix.CatalogLifecycleMatrix.verify_version_receipts_removed

    def test_catalog_lifecycle_contract(self):
        self.assert_catalog_package_lifecycle("kapowarr")


if __name__ == "__main__":
    unittest.main()
