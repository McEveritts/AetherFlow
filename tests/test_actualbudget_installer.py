#!/usr/bin/env python3
"""Hermetic mocked lifecycle tests for Actual Budget installer and remover."""
import base64
import hashlib
import io
import json
import os
from pathlib import Path
import shutil
import sqlite3
import stat
import subprocess
import sys
import tarfile
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
import test_marketplace_catalog_lifecycle_matrix as matrix  # noqa: E402
from installer_test_helpers import replace_paths_once, stage_common_sh_into


ROOT = Path(__file__).resolve().parents[1]
INSTALLER_SRC = ROOT / "packages/package/install/installpackage-actualbudget"
REMOVER_SRC = ROOT / "packages/package/remove/removepackage-actualbudget"


def _make_tgz(files: dict[str, bytes]) -> bytes:
    buf = io.BytesIO()
    with tarfile.open(fileobj=buf, mode="w:gz") as tf:
        for name, content in files.items():
            info = tarfile.TarInfo(name)
            info.size = len(content)
            info.mode = 0o755 if name.endswith(".js") and "/bin/" in name else 0o644
            tf.addfile(info, io.BytesIO(content))
    return buf.getvalue()


def _make_node_tar_xz(node_script: bytes, npm_script: bytes, archive_root: str) -> bytes:
    buf = io.BytesIO()
    with tarfile.open(fileobj=buf, mode="w:xz", preset=0) as tf:
        entries = (
            ("bin/node", node_script, 0o755),
            ("bin/npm", npm_script, 0o755),
            (
                "lib/node_modules/npm/node_modules/node-gyp/bin/node-gyp.js",
                b"#!/usr/bin/env node\nconsole.log('fake-node-gyp');\n",
                0o755,
            ),
        )
        for rel, content, mode in entries:
            info = tarfile.TarInfo(f"{archive_root}/{rel}")
            info.size = len(content)
            info.mode = mode
            tf.addfile(info, io.BytesIO(content))
    return buf.getvalue()


def _sha512_integrity(data: bytes) -> str:
    return "sha512-" + base64.b64encode(hashlib.sha512(data).digest()).decode("ascii")


def _proc_tcp_line(idx: int, ip_hex: str, port: int, inode: int) -> str:
    return (
        f"  {idx}: {ip_hex}:{port:04X} 00000000:0000 0A "
        f"00000000:00000000 00000000 00000000   999        0 "
        f"{inode} 1 0000000000000000 100 0 0 10 0\n"
    )


def _create_account_sqlite(
    db_path: Path,
    auth_rows: list[tuple[str, str, str, int]] | None = None,
    sessions: list[tuple[str, int, str, str]] | None = None,
    api_keys: list[tuple[str, str]] | None = None,
) -> None:
    db_path.parent.mkdir(parents=True, exist_ok=True)
    if db_path.exists():
        db_path.unlink()
    conn = sqlite3.connect(str(db_path))
    try:
        conn.executescript(
            """
            CREATE TABLE auth (
                method TEXT PRIMARY KEY,
                display_name TEXT,
                extra_data TEXT,
                active INTEGER
            );
            CREATE TABLE users (
                id TEXT PRIMARY KEY,
                user_name TEXT,
                display_name TEXT,
                enabled INTEGER,
                owner INTEGER,
                role TEXT
            );
            CREATE TABLE sessions (
                token TEXT PRIMARY KEY,
                expires_at INTEGER,
                user_id TEXT,
                auth_method TEXT
            );
            CREATE TABLE api_keys (
                id TEXT PRIMARY KEY,
                user_id TEXT
            );
            INSERT INTO users (id, user_name, display_name, enabled, owner, role)
            VALUES ('owner-1', '', '', 1, 1, 'ADMIN');
            """
        )
        if auth_rows is None:
            auth_rows = [("password", "Password", "$argon2id$v=19$m=47104,t=1,p=1$old$oldhash", 1)]
        for row in auth_rows:
            conn.execute(
                "INSERT INTO auth (method, display_name, extra_data, active) VALUES (?, ?, ?, ?)",
                row,
            )
        for sess in sessions or []:
            conn.execute(
                "INSERT INTO sessions (token, expires_at, user_id, auth_method) VALUES (?, ?, ?, ?)",
                sess,
            )
        for ak in api_keys or []:
            conn.execute("INSERT INTO api_keys (id, user_id) VALUES (?, ?)", ak)
        conn.commit()
    finally:
        conn.close()


FAKE_NODE_PY = r'''#!/usr/bin/python3
import hashlib
import json
import os
from pathlib import Path
import re
import sqlite3
import sys

ROOT = Path("__TEST_ROOT__")
STATE = ROOT / "state"
args = sys.argv[1:]

with (ROOT / "commands.log").open("a", encoding="utf-8") as fh:
    fh.write("node " + " ".join(args) + "\n")

# Audit child env and open FDs > 2
extra_fds = []
proc_fd = Path("/proc/self/fd")
if proc_fd.is_dir():
    for entry in proc_fd.iterdir():
        if entry.name.isdigit() and int(entry.name) > 2:
            try:
                tgt = os.readlink(entry)
            except OSError:
                continue
            # Ignore python's own procfs dirfd while iterating
            if tgt.endswith("/proc/self/fd") or tgt == "/proc/self/fd":
                continue
            extra_fds.append(int(entry.name))

with (STATE / "child_audit.jsonl").open("a", encoding="utf-8") as fh:
    fh.write(json.dumps({
        "tool": "node",
        "cwd": os.getcwd(),
        "env_keys": sorted(os.environ.keys()),
        "env_vals": list(os.environ.values()),
        "extra_fds": sorted(extra_fds),
    }) + "\n")

ver_file = STATE / "fake_node_version"
node_ver = ver_file.read_text(encoding="utf-8").strip() if ver_file.is_file() else "22.24.0"
node_major = int(node_ver.split(".")[0], 10)

if args and args[0] in ("-v", "--version"):
    sys.stdout.write(f"v{node_ver}\n")
    sys.exit(0)

# 0) Bundled node-gyp invocation for better-sqlite3 native rebuild
if args and args[0].endswith("/lib/node_modules/npm/node_modules/node-gyp/bin/node-gyp.js"):
    npm_env = {k: v for k, v in os.environ.items() if k.startswith("npm_config_")}
    with (STATE / "node_gyp_invocations.jsonl").open("a", encoding="utf-8") as fh:
        fh.write(json.dumps({
            "args": args,
            "cwd": os.getcwd(),
            "npm_env": npm_env,
        }) + "\n")
    if (STATE / "fail_node_gyp").exists():
        sys.stderr.write("Simulated node-gyp rebuild failure\n")
        sys.exit(1)
    if "rebuild" not in args or "--release" not in args:
        sys.stderr.write(f"Contract violation: node-gyp must run rebuild --release, got {args}\n")
        sys.exit(96)
    if not any(a.startswith("--nodedir=") and a.endswith("/.runtime") for a in args):
        sys.stderr.write(f"Contract violation: node-gyp must pass --nodedir=<runtime>, got {args}\n")
        sys.exit(97)
    if not os.getcwd().endswith("/node_modules/better-sqlite3"):
        sys.stderr.write(f"Contract violation: node-gyp cwd must be better-sqlite3 pkg dir, got {os.getcwd()}\n")
        sys.exit(98)
    (STATE / "native_rebuilt").write_text("1\n", encoding="utf-8")
    fail_file = STATE / "fail_native_addons"
    if fail_file.is_file():
        remaining = [x.strip() for x in fail_file.read_text(encoding="utf-8").splitlines() if x.strip() and x.strip() != "better-sqlite3"]
        if remaining:
            fail_file.write_text("\n".join(remaining) + "\n", encoding="utf-8")
        else:
            fail_file.unlink()
    sys.exit(0)

if len(args) >= 2 and args[0] == "-e":
    code = args[1]
    js_argv = args[2:]

    # 0b) Resolve better-sqlite3 package directory from sync-server pkg dir
    if "better-sqlite3/package.json" in code and "require.resolve" in code:
        if not js_argv or not js_argv[0].endswith("/node_modules/@actual-app/sync-server"):
            sys.stderr.write("Contract violation: better-sqlite3 resolve must pass sync-server pkg dir\n")
            sys.exit(94)
        nm_dir = Path(js_argv[0]).parents[1]
        sys.stdout.write(str(nm_dir / "better-sqlite3"))
        sys.exit(0)

    # 1) Print process.versions.node (installer engines.node check)
    if "process.stdout.write" in code and "process.versions.node" in code:
        sys.stdout.write(node_ver)
        sys.exit(0)

    # 2) install_private_node_runtime major check
    m_maj = re.search(r"Number\(process\.versions\.node\.split\('\.'\)\[0\]\)\s*!==\s*(\d+)", code)
    if m_maj:
        want = int(m_maj.group(1), 10)
        sys.exit(0 if node_major == want else 1)

    # 3) Offline password rotation via stdin
    if "fs.readFileSync(0" in code:
        # Validate inline JS contracts: argon2.argon2id + resolve from sync-server pkgDir
        if "argon2.argon2id" not in code:
            sys.stderr.write("Contract violation: offline rotation must pass type: argon2.argon2id\n")
            sys.exit(91)
        if not js_argv or len(js_argv) < 2:
            sys.stderr.write("Missing dbPath/pkgDir args\n")
            sys.exit(92)
        db_path = Path(js_argv[0])
        pkg_dir = js_argv[1]
        if not pkg_dir.endswith("/node_modules/@actual-app/sync-server"):
            sys.stderr.write(f"Contract violation: must resolve from sync-server pkg dir, got {pkg_dir}\n")
            sys.exit(93)
        if (STATE / "fail_offline_rotate").exists():
            sys.stderr.write("Simulated offline rotation failure\n")
            sys.exit(1)
        pw = sys.stdin.read()
        if not pw:
            sys.stderr.write("Empty password\n")
            sys.exit(1)
        pw_sha = hashlib.sha256(pw.encode("utf-8")).hexdigest()
        new_hash = f"$argon2id$v=19$m=47104,t=1,p=1$mock${pw_sha}"
        conn = sqlite3.connect(str(db_path))
        try:
            rows = conn.execute("SELECT method FROM auth").fetchall()
            methods = [r[0] for r in rows]
            if any(m != "password" for m in methods):
                sys.stderr.write(f"Refusing non-password-only auth DB: {methods}\n")
                sys.exit(2)
            if len(methods) == 0:
                conn.execute(
                    "INSERT INTO auth (method, display_name, extra_data, active) VALUES ('password', 'Password', ?, 1)",
                    (new_hash,),
                )
            else:
                conn.execute(
                    "UPDATE auth SET extra_data = ?, active = 1 WHERE method = 'password'",
                    (new_hash,),
                )
            conn.execute("DELETE FROM sessions WHERE auth_method = 'password'")
            try:
                conn.execute("DELETE FROM api_keys WHERE user_id IN (SELECT id FROM users WHERE user_name = '')")
            except sqlite3.OperationalError:
                pass
            conn.commit()
        finally:
            conn.close()
        (STATE / "rotated_offline_sha256").write_text(pw_sha + "\n", encoding="utf-8")
        sys.exit(0)

    # 4) Native addon probes (better-sqlite3, argon2, bcrypt)
    for dep in ("better-sqlite3", "argon2", "bcrypt"):
        if f'"{dep}"' in code or f"'{dep}'" in code:
            if not js_argv or not js_argv[0].endswith("/node_modules/@actual-app/sync-server"):
                sys.stderr.write(f"Contract violation: {dep} must resolve from sync-server pkg dir\n")
                sys.exit(94)
            if dep == "better-sqlite3":
                # Must actually instantiate :memory: DB, run prepare('select 1').get(), and close()
                if ":memory:" not in code or ".prepare(" not in code or ".get()" not in code or ".close()" not in code:
                    sys.stderr.write("Contract violation: better-sqlite3 probe must open :memory:, prepare/get, and close\n")
                    sys.exit(95)
            with (STATE / "native_probes.log").open("a", encoding="utf-8") as fh:
                fh.write(f"{dep}:{js_argv[0]}\n")
            fail_file = STATE / "fail_native_addons"
            if fail_file.is_file():
                failing = {x.strip() for x in fail_file.read_text(encoding="utf-8").splitlines() if x.strip()}
                if dep in failing:
                    sys.stderr.write(f"Simulated native load failure for {dep}\n")
                    sys.exit(1)
            sys.exit(0)

sys.exit(0)
'''


FAKE_NPM_PY = r'''#!/usr/bin/python3
import json
import os
from pathlib import Path
import sys

ROOT = Path("__TEST_ROOT__")
STATE = ROOT / "state"
args = sys.argv[1:]
with (ROOT / "commands.log").open("a", encoding="utf-8") as fh:
    fh.write("npm " + " ".join(args) + "\n")

extra_fds = []
proc_fd = Path("/proc/self/fd")
if proc_fd.is_dir():
    for entry in proc_fd.iterdir():
        if entry.name.isdigit() and int(entry.name) > 2:
            try:
                tgt = os.readlink(entry)
            except OSError:
                continue
            if tgt.endswith("/proc/self/fd") or tgt == "/proc/self/fd":
                continue
            extra_fds.append(int(entry.name))

npm_env = {k: v for k, v in os.environ.items() if k.startswith("npm_config_")}
# Real npm >= 10 exits before resolving config when userconfig and globalconfig
# name the same file (seen on the VM drill): mirror that.
_ucfg = npm_env.get("npm_config_userconfig")
if _ucfg and os.path.realpath(_ucfg) == os.path.realpath(npm_env.get("npm_config_globalconfig") or ""):
    sys.stderr.write(f'Exit prior to config file resolving\ncause\ndouble-loading config "{_ucfg}" as "global", previously loaded as "user"\n')
    sys.exit(1)
with (STATE / "npm_invocations.jsonl").open("a", encoding="utf-8") as fh:
    fh.write(json.dumps({
        "args": args,
        "cwd": os.getcwd(),
        "npm_env": npm_env,
        "env_keys": sorted(os.environ.keys()),
        "env_vals": list(os.environ.values()),
        "extra_fds": sorted(extra_fds),
    }) + "\n")

with (STATE / "child_audit.jsonl").open("a", encoding="utf-8") as fh:
    fh.write(json.dumps({
        "tool": "npm",
        "cwd": os.getcwd(),
        "env_keys": sorted(os.environ.keys()),
        "env_vals": list(os.environ.values()),
        "extra_fds": sorted(extra_fds),
    }) + "\n")

prefix = Path(args[args.index("--prefix") + 1]) if "--prefix" in args else Path.cwd()
meta = json.loads((STATE / "npm_fixture.json").read_text(encoding="utf-8"))
version = meta["version"]
tarball = meta["tarball"]
integrity = meta["lockfile_integrity"]

if args and args[0] == "install" and "--package-lock-only" in args:
    override_file = STATE / "lockfile_override.json"
    if override_file.is_file():
        lock = json.loads(override_file.read_text(encoding="utf-8"))
    else:
        lock = {
            "name": "aetherflow-actualbudget-runtime",
            "lockfileVersion": 3,
            "requires": True,
            "packages": {
                "": {
                    "name": "aetherflow-actualbudget-runtime",
                    "dependencies": {"@actual-app/sync-server": version},
                },
                "node_modules/@actual-app/sync-server": {
                    "version": version,
                    "resolved": tarball,
                    "integrity": integrity,
                },
                "node_modules/better-sqlite3": {
                    "version": "13.2.0",
                    "resolved": "https://registry.npmjs.org/better-sqlite3/-/better-sqlite3-13.2.0.tgz",
                    "integrity": "sha512-" + ("A" * 86) + "==",
                },
            },
        }
    (prefix / "package-lock.json").write_text(json.dumps(lock, indent=2) + "\n", encoding="utf-8")
    sys.exit(0)

if args and args[0] == "ci":
    lock_file = prefix / "package-lock.json"
    if not lock_file.is_file():
        sys.stderr.write("Missing package-lock.json for npm ci\n")
        sys.exit(1)
    pkg_dir = prefix / "node_modules/@actual-app/sync-server"
    (pkg_dir / "build/bin").mkdir(parents=True, exist_ok=True)
    (pkg_dir / "package.json").write_text(
        json.dumps({"name": "@actual-app/sync-server", "version": version}) + "\n",
        encoding="utf-8",
    )
    (pkg_dir / "build/bin/actual-server.js").write_text("#!/usr/bin/env node\nconsole.log('actual');\n", encoding="utf-8")
    (pkg_dir / "build/app.js").write_text("export {};\n", encoding="utf-8")
    bs3_dir = prefix / "node_modules/better-sqlite3"
    bs3_dir.mkdir(parents=True, exist_ok=True)
    (bs3_dir / "package.json").write_text(
        json.dumps({"name": "better-sqlite3", "version": "13.2.0", "gypfile": False}) + "\n",
        encoding="utf-8",
    )

    # Optional test hook: inject symlinks into staged node_modules
    sym_file = STATE / "inject_staged_symlinks.json"
    if sym_file.is_file():
        spec = json.loads(sym_file.read_text(encoding="utf-8"))
        for item in spec:
            rel_path = prefix / item["path"]
            rel_path.parent.mkdir(parents=True, exist_ok=True)
            if item.get("type") == "file":
                rel_path.write_text(item.get("content", "x"), encoding="utf-8")
            else:
                os.symlink(item["target"], rel_path)
    sys.exit(0)

if args and args[0] == "rebuild":
    # Extract package names (positional args after rebuild, ignoring flags)
    rebuilt = []
    i = 1
    while i < len(args):
        if args[i] == "--prefix":
            i += 2
        elif args[i].startswith("-"):
            i += 1
        else:
            rebuilt.append(args[i])
            i += 1
    (STATE / "rebuilt_packages.json").write_text(json.dumps(rebuilt) + "\n", encoding="utf-8")
    # Model real better-sqlite3 13.x behavior (gypfile:false, no install script):
    # `npm rebuild better-sqlite3` is a NO-OP and must NOT fix better-sqlite3!
    effective_rebuilt = [p for p in rebuilt if p != "better-sqlite3"]
    if effective_rebuilt:
        (STATE / "native_rebuilt").write_text("1\n", encoding="utf-8")
    fail_file = STATE / "fail_native_addons"
    if fail_file.is_file() and effective_rebuilt:
        remaining = [x.strip() for x in fail_file.read_text(encoding="utf-8").splitlines() if x.strip() and x.strip() not in effective_rebuilt]
        if remaining:
            fail_file.write_text("\n".join(remaining) + "\n", encoding="utf-8")
        else:
            fail_file.unlink()
    sys.exit(0)

sys.exit(0)
'''


SYSTEMCTL_SH = r'''#!/bin/sh
ROOT="__TEST_ROOT__"
STATE="$ROOT/state"
PROC="$ROOT/proc"
printf 'systemctl %s\n' "$*" >> "$ROOT/commands.log"

cmd="${1:-}"
shift || true

unit=""
for arg in "$@"; do
    case "$arg" in
        -*) ;;
        *) unit="$arg" ;;
    esac
done
unit="${unit%.service}"

current_port() {
    env_file="$ROOT/etc/actualbudget/actualbudget.env"
    if [ -f "$env_file" ]; then
        p="$(grep -E '^ACTUAL_PORT=' "$env_file" | tail -n1 | cut -d= -f2)"
        if [ -n "$p" ]; then
            printf '%s\n' "$p"
            return 0
        fi
    fi
    printf '8460\n'
}

current_host() {
    env_file="$ROOT/etc/actualbudget/actualbudget.env"
    if [ -f "$env_file" ]; then
        h="$(grep -E '^ACTUAL_HOSTNAME=' "$env_file" | tail -n1 | cut -d= -f2)"
        if [ -n "$h" ]; then
            printf '%s\n' "$h"
            return 0
        fi
    fi
    printf '127.0.0.1\n'
}

write_proc() {
    port="$1"
    own_active="$2"
    host="$(current_host)"
    mkdir -p "$PROC/net"
    header="  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n"
    printf "$header" > "$PROC/net/tcp"
    printf "$header" > "$PROC/net/tcp6"
    port_hex="$(printf '%04X' "$port")"
    idx=0
    idx6=0
    if [ "$own_active" = "1" ] && [ ! -f "$STATE/omit_own_listener" ]; then
        mkdir -p "$PROC/4242/fd"
        printf '4242 (node) S 1 4242 4242 0 -1 4194304 0 0 0 0 0 0 0 0 20 0 1 0 1 0 0\n' > "$PROC/4242/stat"
        ln -sfn 'socket:[55501]' "$PROC/4242/fd/3"
        case "$host" in
            127.0.0.1)
                printf '  %d: 0100007F:%s 00000000:0000 0A 00000000:00000000 00000000 00000000   999        0 55501 1 0000000000000000 100 0 0 10 0\n' "$idx" "$port_hex" >> "$PROC/net/tcp"
                idx=$((idx + 1))
                ;;
            0.0.0.0)
                printf '  %d: 00000000:%s 00000000:0000 0A 00000000:00000000 00000000 00000000   999        0 55501 1 0000000000000000 100 0 0 10 0\n' "$idx" "$port_hex" >> "$PROC/net/tcp"
                idx=$((idx + 1))
                ;;
            192.168.1.10)
                printf '  %d: 0A01A8C0:%s 00000000:0000 0A 00000000:00000000 00000000 00000000   999        0 55501 1 0000000000000000 100 0 0 10 0\n' "$idx" "$port_hex" >> "$PROC/net/tcp"
                idx=$((idx + 1))
                ;;
            192.0.2.10)
                printf '  %d: 0A0200C0:%s 00000000:0000 0A 00000000:00000000 00000000 00000000   999        0 55501 1 0000000000000000 100 0 0 10 0\n' "$idx" "$port_hex" >> "$PROC/net/tcp"
                idx=$((idx + 1))
                ;;
            ::1)
                printf '  %d: 00000000000000000000000001000000:%s 00000000000000000000000000000000:0000 0A 00000000:00000000 00000000 00000000   999        0 55501 1 0000000000000000 100 0 0 10 0\n' "$idx6" "$port_hex" >> "$PROC/net/tcp6"
                idx6=$((idx6 + 1))
                ;;
            ::)
                printf '  %d: 00000000000000000000000000000000:%s 00000000000000000000000000000000:0000 0A 00000000:00000000 00000000 00000000   999        0 55501 1 0000000000000000 100 0 0 10 0\n' "$idx6" "$port_hex" >> "$PROC/net/tcp6"
                idx6=$((idx6 + 1))
                ;;
            *)
                printf '  %d: 0100007F:%s 00000000:0000 0A 00000000:00000000 00000000 00000000   999        0 55501 1 0000000000000000 100 0 0 10 0\n' "$idx" "$port_hex" >> "$PROC/net/tcp"
                idx=$((idx + 1))
                ;;
        esac
    else
        rm -rf "$PROC/4242"
    fi
    if [ -f "$STATE/foreign_listener_port" ]; then
        fport="$(cat "$STATE/foreign_listener_port")"
        fhex="$(printf '%04X' "$fport")"
        fip_hex="0100007F"
        if [ -f "$STATE/foreign_listener_ip_hex" ]; then
            fip_hex="$(cat "$STATE/foreign_listener_ip_hex")"
        fi
        mkdir -p "$PROC/9999/fd"
        printf '9999 (rogue) S 1 9999 9999 0 -1 4194304 0 0 0 0 0 0 0 0 20 0 1 0 1 0 0\n' > "$PROC/9999/stat"
        ln -sfn 'socket:[99901]' "$PROC/9999/fd/3"
        printf '  %d: %s:%s 00000000:0000 0A 00000000:00000000 00000000 00000000  1000        0 99901 1 0000000000000000 100 0 0 10 0\n' "$idx" "$fip_hex" "$fhex" >> "$PROC/net/tcp"
    fi
}

case "$cmd" in
    daemon-reload|reset-failed)
        exit 0
        ;;
    enable)
        [ -n "$unit" ] && touch "$STATE/enabled_$unit"
        exit 0
        ;;
    disable)
        [ -n "$unit" ] && rm -f "$STATE/enabled_$unit"
        exit 0
        ;;
    is-enabled)
        if [ -f "$STATE/enabled_$unit" ]; then
            exit 0
        fi
        exit 1
        ;;
    is-active)
        if [ -f "$STATE/rollback_unstable_armed" ] && [ -f "$STATE/rollback_settled" ] && [ -f "$STATE/rollback_unstable_mode" ]; then
            mode="$(cat "$STATE/rollback_unstable_mode")"
            if [ "$mode" = "inactive" ]; then
                case " $* " in
                    *" --quiet "*) ;;
                    *) printf 'failed\n' ;;
                esac
                exit 3
            fi
        fi
        if [ -f "$STATE/active_$unit" ]; then
            case " $* " in
                *" --quiet "*) ;;
                *) printf 'active\n' ;;
            esac
            exit 0
        else
            case " $* " in
                *" --quiet "*) ;;
                *) printf 'inactive\n' ;;
            esac
            exit 3
        fi
        ;;
    show)
        if [ -f "$STATE/active_$unit" ]; then
            mpid=4242
            nrest=0
            act="active"
            sub="running"
            if [ -f "$STATE/rollback_unstable_armed" ] && [ -f "$STATE/rollback_settled" ] && [ -f "$STATE/rollback_unstable_mode" ]; then
                mode="$(cat "$STATE/rollback_unstable_mode")"
                if [ "$mode" = "pid_change" ]; then
                    mpid=5353
                elif [ "$mode" = "nrestarts" ]; then
                    nrest=2
                elif [ "$mode" = "inactive" ]; then
                    act="failed"
                    sub="failed"
                    mpid=0
                fi
            fi
            printf 'LoadState=loaded\nActiveState=%s\nSubState=%s\nMainPID=%s\nNRestarts=%s\nControlGroup=\nUnitFileState=enabled\n' "$act" "$sub" "$mpid" "$nrest"
        else
            if [ -f "$ROOT/etc/systemd/system/${unit}.service" ]; then
                printf 'LoadState=loaded\nActiveState=inactive\nSubState=dead\nMainPID=0\nNRestarts=0\nControlGroup=\nUnitFileState=disabled\n'
            else
                printf 'LoadState=not-found\nActiveState=inactive\nSubState=dead\nMainPID=0\nNRestarts=0\nControlGroup=\nUnitFileState=not-found\n'
            fi
        fi
        exit 0
        ;;
    stop)
        rm -f "$STATE/active_$unit"
        write_proc "$(current_port)" 0
        exit 0
        ;;
    start|restart)
        touch "$STATE/active_$unit"
        if [ -f "$STATE/arm_rollback_unstable_on_next_restart" ]; then
            rm -f "$STATE/arm_rollback_unstable_on_next_restart"
            rm -f "$STATE/rollback_settled"
            rm -f "$STATE/fail_readiness"
            touch "$STATE/rollback_unstable_armed"
        elif [ -f "$STATE/rollback_unstable_mode" ] && [ -f "$STATE/fail_readiness" ]; then
            # Next restart after this failed start will be the rollback restart!
            touch "$STATE/arm_rollback_unstable_on_next_restart"
        fi
        if [ -f "$STATE/write_migrate_on_start" ]; then
            mkdir -p "$ROOT/var/lib/actualbudget"
            cp "$STATE/write_migrate_on_start" "$ROOT/var/lib/actualbudget/.migrate"
            rm -f "$STATE/write_migrate_on_start"
        fi
        if [ -f "$STATE/foreign_after_start_port" ]; then
            cp "$STATE/foreign_after_start_port" "$STATE/foreign_listener_port"
        fi
        write_proc "$(current_port)" 1
        exit 0
        ;;
esac
exit 0
'''


CURL_PY = r'''#!/usr/bin/python3
import hashlib
import json
import os
from pathlib import Path
import re
import sys

ROOT = Path("__TEST_ROOT__")
STATE = ROOT / "state"
args = sys.argv[1:]
with (ROOT / "commands.log").open("a", encoding="utf-8") as fh:
    fh.write("curl " + " ".join(args) + "\n")

with (STATE / "child_audit.jsonl").open("a", encoding="utf-8") as fh:
    fh.write(json.dumps({
        "tool": "curl",
        "cwd": os.getcwd(),
        "env_keys": sorted(os.environ.keys()),
        "env_vals": list(os.environ.values()),
    }) + "\n")

out_path = None
write_out = None
data_binary = None
config_file = None
url = None

i = 0
while i < len(args):
    a = args[i]
    if a in ("-o", "--output"):
        out_path = Path(args[i + 1])
        i += 2
    elif a in ("-w", "--write-out"):
        write_out = args[i + 1]
        i += 2
    elif a == "--data-binary":
        data_binary = args[i + 1]
        i += 2
    elif a in ("-K", "--config"):
        config_file = args[i + 1]
        i += 2
    elif a in ("-H", "-X", "--proto", "--proto-redir", "--retry", "--retry-max-time", "--connect-timeout", "--max-time", "--noproxy", "--max-filesize"):
        i += 2
    elif a.startswith("http://") or a.startswith("https://"):
        url = a
        i += 1
    else:
        i += 1

def emit(body_bytes: bytes, status: int = 200):
    if out_path is not None:
        out_path.parent.mkdir(parents=True, exist_ok=True)
        out_path.write_bytes(body_bytes)
    else:
        sys.stdout.buffer.write(body_bytes)
    if write_out == "%{http_code}":
        sys.stdout.write(str(status))

if not url:
    sys.exit(2)

# Node.js private runtime fetches (supports any major line, e.g. latest-v22.x or latest-v24.x)
m_sha = re.match(r"^https://nodejs\.org/dist/latest-v(\d+)\.x/SHASUMS256\.txt$", url)
if m_sha:
    maj = m_sha.group(1)
    (STATE / "requested_node_major").write_text(maj + "\n", encoding="utf-8")
    p = STATE / f"node_v{maj}_SHASUMS256.txt"
    if not p.is_file():
        p = STATE / "node_SHASUMS256.txt"
    emit(p.read_bytes(), 200)
    sys.exit(0)

m_tar = re.match(r"^https://nodejs\.org/dist/latest-v(\d+)\.x/node-v\1\.", url)
if m_tar:
    maj = m_tar.group(1)
    p = STATE / f"node_v{maj}.tar.xz"
    if not p.is_file():
        p = STATE / "node.tar.xz"
    emit(p.read_bytes(), 200)
    sys.exit(0)

# npm registry metadata, packument & tarball
if url == "https://registry.npmjs.org/@actual-app/sync-server":
    if (STATE / "fail_npm_packument").exists():
        sys.exit(22)
    meta = json.loads((STATE / "npm_fixture.json").read_text(encoding="utf-8"))
    time_map = meta.get("packument_time")
    if time_map is None:
        time_map = {meta["version"]: meta.get("publish_time", "2026-12-01T17:00:33.944Z")}
    emit(json.dumps({"name": "@actual-app/sync-server", "time": time_map}).encode("utf-8"), 200)
    sys.exit(0)
if url.startswith("https://registry.npmjs.org/@actual-app/sync-server/-/"):
    emit((STATE / "sync-server.tgz").read_bytes(), 200)
    sys.exit(0)
if url.startswith("https://registry.npmjs.org/@actual-app/sync-server/"):
    meta = json.loads((STATE / "npm_fixture.json").read_text(encoding="utf-8"))
    requested = url.rsplit("/", 1)[-1]
    if requested == "latest" and (STATE / "fail_npm_latest").exists():
        sys.exit(22)
    if requested != "latest" and requested != meta["version"]:
        meta = dict(meta)
        meta["version"] = requested
        meta["tarball"] = f"https://registry.npmjs.org/@actual-app/sync-server/-/sync-server-{requested}.tgz"
    payload = {
        "name": "@actual-app/sync-server",
        "version": meta["version"],
        "engines": {"node": meta.get("engines_node", ">=22.19.0")},
        "dist": {
            "tarball": meta["tarball"],
            "integrity": meta["dist_integrity"],
        },
    }
    emit(json.dumps(payload).encode("utf-8"), 200)
    sys.exit(0)

# Local Actual Budget HTTP endpoints
with (STATE / "http_urls.log").open("a", encoding="utf-8") as fh:
    fh.write(url + "\n")

if url.endswith("/health"):
    if (STATE / "fail_readiness").exists():
        sys.exit(7)
    emit(json.dumps({"status": "UP"}).encode("utf-8"), 200)
    sys.exit(0)

if url.endswith("/account/needs-bootstrap"):
    if (STATE / "fail_needs_bootstrap").exists():
        sys.exit(22)
    bootstrapped = (STATE / "bootstrapped").exists()
    emit(json.dumps({"status": "ok", "data": {"bootstrapped": bootstrapped}}).encode("utf-8"), 200)
    sys.exit(0)

if url.endswith("/account/bootstrap"):
    if data_binary != "@-":
        sys.stderr.write(f"Contract violation: expected --data-binary @- (stdin), got {data_binary!r}\n")
        sys.exit(1)
    if (STATE / "fail_bootstrap_http400").exists():
        emit(json.dumps({"status": "error", "reason": "invalid-password"}).encode("utf-8"), 400)
        sys.exit(0)
    body = json.loads(sys.stdin.read())
    pw = body.get("password", "")
    if not pw:
        emit(json.dumps({"status": "error", "reason": "invalid-password"}).encode("utf-8"), 400)
        sys.exit(0)
    if (STATE / "bootstrapped").exists():
        emit(json.dumps({"status": "error", "reason": "already-bootstrapped"}).encode("utf-8"), 400)
        sys.exit(0)
    (STATE / "bootstrapped").write_text("1\n", encoding="utf-8")
    (STATE / "bootstrapped_pw_sha256").write_text(
        hashlib.sha256(pw.encode("utf-8")).hexdigest() + "\n",
        encoding="utf-8",
    )
    emit(json.dumps({"status": "ok", "data": {"token": "tok-boot"}}).encode("utf-8"), 200)
    sys.exit(0)

if url.endswith("/account/login"):
    if data_binary != "@-":
        sys.stderr.write(f"Contract violation: expected --data-binary @- (stdin), got {data_binary!r}\n")
        sys.exit(1)
    body = json.loads(sys.stdin.read())
    # Enforce contract: online login body must include "loginMethod": "password"
    if body.get("loginMethod") != "password":
        emit(json.dumps({"status": "error", "reason": "missing-login-method"}).encode("utf-8"), 400)
        sys.exit(0)
    (STATE / "login_body.json").write_text(json.dumps({"loginMethod": body.get("loginMethod")}) + "\n", encoding="utf-8")
    (STATE / "login_pw_sha256").write_text(
        hashlib.sha256(body["password"].encode("utf-8")).hexdigest() + "\n",
        encoding="utf-8",
    )
    emit(json.dumps({"status": "ok", "data": {"token": "tok-session-123"}}).encode("utf-8"), 200)
    sys.exit(0)

if url.endswith("/account/change-password"):
    if data_binary != "@-":
        sys.stderr.write(f"Contract violation: expected --data-binary @- (stdin), got {data_binary!r}\n")
        sys.exit(1)
    if (STATE / "fail_change_password").exists():
        emit(json.dumps({"status": "error", "reason": "invalid-current-password"}).encode("utf-8"), 400)
        sys.exit(0)
    if not config_file or not Path(config_file).is_file():
        emit(json.dumps({"status": "error", "reason": "unauthorized"}).encode("utf-8"), 401)
        sys.exit(0)
    cfg_text = Path(config_file).read_text(encoding="utf-8")
    if "x-actual-token: tok-session-123" not in cfg_text:
        emit(json.dumps({"status": "error", "reason": "unauthorized"}).encode("utf-8"), 401)
        sys.exit(0)
    body = json.loads(sys.stdin.read())
    (STATE / "rotated_online_sha256").write_text(
        hashlib.sha256(body["password"].encode("utf-8")).hexdigest() + "\n",
        encoding="utf-8",
    )
    emit(json.dumps({"status": "ok", "data": {}}).encode("utf-8"), 200)
    sys.exit(0)

sys.stderr.write(f"Unhandled mock curl URL: {url}\n")
sys.exit(22)
'''


RUNUSER_PY = r'''#!/usr/bin/python3
import json
import os
from pathlib import Path
import sys

ROOT = Path("__TEST_ROOT__")
STATE = ROOT / "state"
args = sys.argv[1:]
with (ROOT / "commands.log").open("a", encoding="utf-8") as fh:
    fh.write("runuser " + " ".join(args) + "\n")

extra_fds = []
proc_fd = Path("/proc/self/fd")
if proc_fd.is_dir():
    for entry in proc_fd.iterdir():
        if entry.name.isdigit() and int(entry.name) > 2:
            try:
                tgt = os.readlink(entry)
            except OSError:
                continue
            if tgt.endswith("/proc/self/fd") or tgt == "/proc/self/fd":
                continue
            extra_fds.append(int(entry.name))

with (STATE / "child_audit.jsonl").open("a", encoding="utf-8") as fh:
    fh.write(json.dumps({
        "tool": "runuser",
        "cwd": os.getcwd(),
        "env_keys": sorted(os.environ.keys()),
        "env_vals": list(os.environ.values()),
        "extra_fds": sorted(extra_fds),
    }) + "\n")

cmd_args = args[args.index("--") + 1:]
exec_env = dict(os.environ)
if cmd_args and cmd_args[0] == "env":
    idx = 1
    if idx < len(cmd_args) and cmd_args[idx] == "-i":
        exec_env = {}
        idx += 1
    while idx < len(cmd_args) and "=" in cmd_args[idx] and not cmd_args[idx].startswith("-"):
        k, v = cmd_args[idx].split("=", 1)
        exec_env[k] = v
        idx += 1
    cmd_args = cmd_args[idx:]

mock_bin = str(ROOT / "mock-bin")
cur_path = exec_env.get("PATH", "/usr/local/bin:/usr/bin:/bin")
parts = [p for p in cur_path.split(os.pathsep) if p]
if mock_bin not in parts:
    insert_at = 1 if parts and parts[0].startswith(str(ROOT)) else 0
    parts.insert(insert_at, mock_bin)
exec_env["PATH"] = os.pathsep.join(parts)
os.execvpe(cmd_args[0], cmd_args, exec_env)
'''


@unittest.skipUnless(os.name == "posix" and shutil.which("bash"), "Requires Linux Bash")
class ActualBudgetInstallerTests(unittest.TestCase):
    def setUp(self):
        base_tmp = "/var/tmp" if os.path.isdir("/var/tmp") else None
        self.temp = tempfile.TemporaryDirectory(prefix="af-actualbudget-test-", dir=base_tmp)
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)
        self.state = self.root / "state"
        self.mock_bin = self.root / "mock-bin"
        self.proc_root = self.root / "proc"

        for rel in (
            "state",
            "mock-bin",
            "proc/net",
            "opt/AetherFlow/packages",
            "etc/systemd/system",
            "var/log/aetherflow",
            "var/lib/aetherflow",
            "var/tmp/scratch",
            "install",
            "home",
        ):
            (self.root / rel).mkdir(parents=True, exist_ok=True)
        (self.root / "var/tmp/scratch").chmod(0o700)
        # The installers run apt-get early when the (root-mapped) system CA bundle is missing.
        ca_bundle = self.root / "etc/ssl/certs/ca-certificates.crt"
        ca_bundle.parent.mkdir(parents=True, exist_ok=True)
        ca_bundle.write_text("# test CA bundle placeholder\n", encoding="utf-8")

        pkgs_dir = self.root / "opt/AetherFlow/packages"
        stage_common_sh_into(pkgs_dir, root=ROOT)
        replacements = [
            ("/opt/AetherFlow/packages", str(pkgs_dir)),
            ("/opt/AetherFlow/current/packages", str(pkgs_dir)),
            ("/opt/", f"{self.root}/opt/"),
            ("/var/", f"{self.root}/var/"),
            ("/etc/", f"{self.root}/etc/"),
            ("/run/", f"{self.root}/run/"),
            ("/install", f"{self.root}/install"),
            ("/home/", f"{self.root}/home/"),
        ]
        for sh_file in [pkgs_dir / "common.sh", *(pkgs_dir / "lib").glob("*.sh")]:
            txt = replace_paths_once(sh_file.read_text(encoding="utf-8"), replacements)
            if sh_file.name == "common.sh":
                txt = txt.replace(
                    'export PATH="/usr/local/nodejs/bin:',
                    f'export PATH="{self.mock_bin}:/usr/local/nodejs/bin:',
                    1,
                )
            if sh_file.name == "logging_archives.sh":
                txt = txt.replace("require_root() {", "require_root() { return 0; }\n_orig_require_root() {", 1)
            sh_file.write_text(txt, encoding="utf-8")

        # Tiny /bin/sh & python mocks
        self._write_mock(
            "apt-get",
            f"#!/bin/sh\n"
            f"printf 'apt-get %s\\n' \"$*\" >> \"{self.root}/commands.log\"\n"
            f"env >> \"{self.state}/apt_env.log\"\n"
            f"fds=\"\"\n"
            f"if [ -d /proc/self/fd ]; then\n"
            f"  for p in /proc/self/fd/*; do\n"
            f"    n=\"${{p##*/}}\"\n"
            f"    case \"$n\" in ''|*[!0-9]*) continue ;; esac\n"
            f"    [ \"$n\" -le 2 ] && continue\n"
            f"    [ -e \"$p\" ] || continue\n"
            f"    tgt=\"$(readlink \"$p\" 2>/dev/null || true)\"\n"
            f"    case \"$tgt\" in */proc/self/fd) continue ;; esac\n"
            f"    if [ -n \"$fds\" ]; then fds=\"$fds,$n\"; else fds=\"$n\"; fi\n"
            f"  done\n"
            f"fi\n"
            f"printf '{{\"tool\":\"apt-get\",\"extra_fds\":[%s],\"env_keys\":[],\"env_vals\":[]}}\\n' \"$fds\" >> \"{self.state}/child_audit.jsonl\"\n"
            f"action=\"\"\n"
            f"skip=0\n"
            f"for a in \"$@\"; do\n"
            f"  if [ \"$skip\" -eq 1 ]; then skip=0; continue; fi\n"
            f"  case \"$a\" in\n"
            f"    -o|--option|-t|--target-release|-c|--config-file) skip=1; continue ;;\n"
            f"    -*) continue ;;\n"
            f"  esac\n"
            f"  if [ -z \"$action\" ]; then action=\"$a\"; continue; fi\n"
            f"  pkg=\"${{a%%=*}}\"\n"
            f"  if [ \"$action\" = \"install\" ]; then\n"
            f"    printf '1.0\\n' > \"{self.state}/apt_installed_$pkg\"\n"
            f"  elif [ \"$action\" = \"remove\" ] || [ \"$action\" = \"purge\" ]; then\n"
            f"    rm -f \"{self.state}/apt_installed_$pkg\"\n"
            f"  fi\n"
            f"done\n"
            f"exit 0\n",
        )
        self._write_mock(
            "dpkg-query",
            f"#!/bin/sh\n"
            f"printf 'dpkg-query %s\\n' \"$*\" >> \"{self.root}/commands.log\"\n"
            f"fds=\"\"\n"
            f"if [ -d /proc/self/fd ]; then\n"
            f"  for p in /proc/self/fd/*; do\n"
            f"    n=\"${{p##*/}}\"\n"
            f"    case \"$n\" in ''|*[!0-9]*) continue ;; esac\n"
            f"    [ \"$n\" -le 2 ] && continue\n"
            f"    [ -e \"$p\" ] || continue\n"
            f"    tgt=\"$(readlink \"$p\" 2>/dev/null || true)\"\n"
            f"    case \"$tgt\" in */proc/self/fd) continue ;; esac\n"
            f"    if [ -n \"$fds\" ]; then fds=\"$fds,$n\"; else fds=\"$n\"; fi\n"
            f"  done\n"
            f"fi\n"
            f"printf '{{\"tool\":\"dpkg-query\",\"extra_fds\":[%s],\"env_keys\":[],\"env_vals\":[]}}\\n' \"$fds\" >> \"{self.state}/child_audit.jsonl\"\n"
            f"pkg=\"\"\n"
            f"for a in \"$@\"; do\n"
            f"  case \"$a\" in -*) ;; *) pkg=\"$a\" ;; esac\n"
            f"done\n"
            f"if [ -n \"$pkg\" ] && [ -f \"{self.state}/apt_installed_$pkg\" ]; then\n"
            f"  ver=\"$(cat \"{self.state}/apt_installed_$pkg\")\"\n"
            f"  printf 'installed %s\\n' \"$ver\"\n"
            f"  exit 0\n"
            f"fi\n"
            f"exit 1\n",
        )
        self._write_mock(
            "sleep",
            f"#!/bin/sh\n"
            f"printf 'sleep %s\\n' \"$*\" >> \"{self.state}/sleep_calls.log\"\n"
            f"if [ -f \"{self.state}/rollback_unstable_armed\" ]; then\n"
            f"  touch \"{self.state}/rollback_settled\"\n"
            f"fi\n"
            f"exit 0\n",
        )
        self._write_mock("chown", "#!/bin/sh\nexit 0\n")
        self._write_mock(
            "useradd",
            f"#!/bin/sh\nprintf 'useradd %s\\n' \"$*\" >> \"{self.root}/commands.log\"\n"
            f"touch \"{self.state}/user_actualbudget\"\nexit 0\n",
        )
        self._write_mock(
            "userdel",
            f"#!/bin/sh\nprintf 'userdel %s\\n' \"$*\" >> \"{self.root}/commands.log\"\n"
            f"rm -f \"{self.state}/user_actualbudget\"\nexit 0\n",
        )
        self._write_mock(
            "groupdel",
            f"#!/bin/sh\nprintf 'groupdel %s\\n' \"$*\" >> \"{self.root}/commands.log\"\nexit 0\n",
        )
        self._write_mock(
            "id",
            f"#!/bin/sh\n"
            f"if [ \"$1\" = \"-u\" ] && [ \"$2\" = \"actualbudget\" ]; then\n"
            f"  [ -f \"{self.state}/user_actualbudget\" ] || exit 1\n"
            f"  printf '999\\n'; exit 0\n"
            f"elif [ \"$1\" = \"-g\" ] && [ \"$2\" = \"actualbudget\" ]; then\n"
            f"  [ -f \"{self.state}/user_actualbudget\" ] || exit 1\n"
            f"  printf '999\\n'; exit 0\n"
            f"elif [ \"$1\" = \"-u\" ] && [ -z \"${{2:-}}\" ]; then\n"
            f"  printf '0\\n'; exit 0\n"
            f"fi\n"
            f"exec /usr/bin/id \"$@\"\n",
        )
        self._write_mock(
            "getent",
            f"#!/bin/sh\n"
            f"if [ \"$2\" = \"actualbudget\" ]; then\n"
            f"  if [ -f \"{self.state}/user_actualbudget\" ]; then\n"
            f"    printf 'actualbudget:x:999:999::/var/lib/actualbudget:/usr/sbin/nologin\\n'\n"
            f"    exit 0\n"
            f"  fi\n"
            f"  exit 2\n"
            f"fi\n"
            f"exec /usr/bin/getent \"$@\"\n",
        )
        self._write_mock("systemctl", SYSTEMCTL_SH.replace("__TEST_ROOT__", str(self.root)))
        self._write_mock("curl", CURL_PY.replace("__TEST_ROOT__", str(self.root)))
        self._write_mock("runuser", RUNUSER_PY.replace("__TEST_ROOT__", str(self.root)))

        # Prepare fake Node.js 22.24.0 archive + SHASUMS256.txt
        self.node_arch = "arm64" if os.uname().machine in ("aarch64", "arm64") else "x64"
        self._prepare_fake_node_archive("22.24.0")

        # Prepare fake @actual-app/sync-server tarball + registry metadata
        self._set_upstream_version("26.12.0")

        # Initialize empty /proc/net/tcp{,6}
        header = "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n"
        (self.proc_root / "net/tcp").write_text(header, encoding="utf-8")
        (self.proc_root / "net/tcp6").write_text(header, encoding="utf-8")

        self.app_dir = self.root / "opt/actualbudget"
        self.data_dir = self.root / "var/lib/actualbudget"
        self.migrate_file = self.data_dir / ".migrate"
        self.server_files = self.data_dir / "server-files"
        self.user_files = self.data_dir / "user-files"
        self.account_db = self.server_files / "account.sqlite"
        self.config_dir = self.root / "etc/actualbudget"
        self.env_file = self.config_dir / "actualbudget.env"
        self.config_json = self.config_dir / "config.json"
        self.unit_file = self.root / "etc/systemd/system/af-actualbudget.service"
        self.lock_file = self.root / "install/.actualbudget.lock"

    def _prepare_fake_node_archive(self, version: str):
        major = version.split(".")[0]
        archive_name = f"node-v{version}-linux-{self.node_arch}.tar.xz"
        node_bytes = _make_node_tar_xz(
            FAKE_NODE_PY.replace("__TEST_ROOT__", str(self.root)).encode("utf-8"),
            FAKE_NPM_PY.replace("__TEST_ROOT__", str(self.root)).encode("utf-8"),
            f"node-v{version}-linux-{self.node_arch}",
        )
        sha = hashlib.sha256(node_bytes).hexdigest()
        (self.state / f"node_v{major}.tar.xz").write_bytes(node_bytes)
        (self.state / f"node_v{major}_SHASUMS256.txt").write_text(
            f"{sha}  {archive_name}\n", encoding="utf-8"
        )
        if major == "22":
            self.node_archive_name = archive_name
            self.node_sha256 = sha
            (self.state / "node.tar.xz").write_bytes(node_bytes)
            (self.state / "node_SHASUMS256.txt").write_text(
                f"{sha}  {archive_name}\n", encoding="utf-8"
            )

    def _write_mock(self, name: str, content: str):
        p = self.mock_bin / name
        p.write_text(content, encoding="utf-8")
        p.chmod(0o755)

    def _set_upstream_version(
        self,
        version: str,
        dist_integrity_override: str | None = None,
        lockfile_integrity_override: str | None = None,
        engines_node: str = ">=22.19.0",
        publish_time: str = "2026-12-01T17:00:33.944Z",
        packument_time: dict[str, str] | None = None,
    ):
        tgz_bytes = _make_tgz(
            {
                "package/package.json": json.dumps({"name": "@actual-app/sync-server", "version": version}).encode(),
                "package/build/bin/actual-server.js": b"#!/usr/bin/env node\nconsole.log('actual');\n",
                "package/build/app.js": b"export {};\n",
            }
        )
        (self.state / "sync-server.tgz").write_bytes(tgz_bytes)
        real_integrity = _sha512_integrity(tgz_bytes)
        fixture = {
            "version": version,
            "tarball": f"https://registry.npmjs.org/@actual-app/sync-server/-/sync-server-{version}.tgz",
            "dist_integrity": dist_integrity_override or real_integrity,
            "lockfile_integrity": lockfile_integrity_override or (dist_integrity_override or real_integrity),
            "engines_node": engines_node,
            "publish_time": publish_time,
        }
        if packument_time is not None:
            fixture["packument_time"] = packument_time
        (self.state / "npm_fixture.json").write_text(json.dumps(fixture), encoding="utf-8")

    def _build_hermetic_env(self, extra: dict[str, str | None] | None = None) -> dict[str, str]:
        # Strict allowlist environment (never copy host os.environ).
        env = {
            "PATH": f"{self.mock_bin}:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin",
            "HOME": str(self.root / "home"),
            "LANG": "C",
            "LC_ALL": "C",
            "TMPDIR": str(self.root / "var/tmp"),
            "AF_PROC_ROOT": str(self.proc_root),
            "AF_READINESS_ATTEMPTS": "2",
            "AF_ROLLBACK_SETTLE_SECONDS": "1",
            "AF_JOB_SCRATCH_ROOT": str(self.root / "var/tmp/scratch"),
            "AETHERFLOW_MASTER_CREDS_FILE": str(self.root / "var/lib/aetherflow/.master.creds"),
            "AETHERFLOW_SKIP_ENV_FILES": "1",
            "LOCK_DIR": str(self.root / "install"),
            "AF_CERTBOT_SYNC_BIN": str(self.root / "nonexistent-certbot-sync"),
        }
        if extra:
            for k, v in extra.items():
                if v is None:
                    env.pop(k, None)
                else:
                    env[k] = v
        return env

    def _run_rebased(
        self,
        src_path: Path,
        name: str,
        env_extra: dict[str, str] | None = None,
        pass_fds: tuple[int, ...] = (),
    ):
        replacements = [
            ("/opt/AetherFlow/current/packages/common.sh", f"{self.root}/opt/AetherFlow/packages/common.sh"),
            ("/opt/AetherFlow/packages/common.sh", f"{self.root}/opt/AetherFlow/packages/common.sh"),
            ("/opt/", f"{self.root}/opt/"),
            ("/var/", f"{self.root}/var/"),
            ("/etc/", f"{self.root}/etc/"),
            ("/run/", f"{self.root}/run/"),
            ("/install", f"{self.root}/install"),
        ]
        rebased = replace_paths_once(src_path.read_text(encoding="utf-8"), replacements)
        script_dir = self.root / "opt/AetherFlow/packages/package/run"
        script_dir.mkdir(parents=True, exist_ok=True)
        script_path = script_dir / name
        script_path.write_text(rebased, encoding="utf-8")
        script_path.chmod(0o755)
        return subprocess.run(
            ["bash", str(script_path)],
            env=self._build_hermetic_env(env_extra),
            capture_output=True,
            text=True,
            timeout=120,
            pass_fds=pass_fds,
        )

    def run_install(self, pass_fds: tuple[int, ...] = (), **extra):
        return self._run_rebased(INSTALLER_SRC, "installpackage-actualbudget", extra, pass_fds=pass_fds)

    def run_remove(self, **extra):
        return self._run_rebased(REMOVER_SRC, "removepackage-actualbudget", extra)

    def commands_log(self) -> str:
        log = self.root / "commands.log"
        return log.read_text(encoding="utf-8") if log.exists() else ""

    def install_log(self) -> str:
        log = self.root / "var/log/aetherflow/install-actualbudget.log"
        return log.read_text(encoding="utf-8") if log.exists() else ""

    def npm_invocations(self) -> list[dict]:
        p = self.state / "npm_invocations.jsonl"
        if not p.is_file():
            return []
        return [json.loads(line) for line in p.read_text(encoding="utf-8").splitlines() if line.strip()]

    def node_gyp_invocations(self) -> list[dict]:
        p = self.state / "node_gyp_invocations.jsonl"
        if not p.is_file():
            return []
        return [json.loads(line) for line in p.read_text(encoding="utf-8").splitlines() if line.strip()]

    def sleep_calls(self) -> list[str]:
        p = self.state / "sleep_calls.log"
        if not p.is_file():
            return []
        return [line.strip() for line in p.read_text(encoding="utf-8").splitlines() if line.strip()]

    def child_audits(self) -> list[dict]:
        p = self.state / "child_audit.jsonl"
        if not p.is_file():
            return []
        return [json.loads(line) for line in p.read_text(encoding="utf-8").splitlines() if line.strip()]

    def http_urls(self) -> list[str]:
        p = self.state / "http_urls.log"
        if not p.is_file():
            return []
        return [line.strip() for line in p.read_text(encoding="utf-8").splitlines() if line.strip()]

    def parse_env_file(self) -> dict[str, str]:
        out = {}
        for line in self.env_file.read_text(encoding="utf-8").splitlines():
            s = line.strip()
            if s and not s.startswith("#") and "=" in s:
                k, v = s.split("=", 1)
                out[k.strip()] = v.strip()
        return out

    # 1. Fresh install: full lifecycle, wrapper --config, WorkingDirectory, lazy build-essential, npm hardening
    def test_fresh_install_full_lifecycle(self):
        secret = "SuperSecretActualPass!2026"
        res = self.run_install(AF_APP_PORT="18460", AF_PASS=secret)
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr + self.install_log())

        self.assertIn("[PROGRESS:10]", res.stdout)
        self.assertIn("[PROGRESS:100]", res.stdout)
        self.assertTrue(self.lock_file.is_file())
        self.assertEqual((self.app_dir / ".af-version").read_text(encoding="utf-8").strip(), "26.12.0")
        self.assertTrue((self.app_dir / ".runtime/bin/node").is_file())
        self.assertTrue((self.app_dir / "bin/actual-server").is_file())
        self.assertTrue((self.app_dir / "package-lock.json").is_file())

        # Finding 5 & 10: wrapper & ExecStart pass --config /etc/actualbudget/config.json;
        # ExecStartPre checks config.json exists; WorkingDirectory=/opt/actualbudget
        wrapper_txt = (self.app_dir / "bin/actual-server").read_text(encoding="utf-8")
        self.assertIn(f'--config "{self.config_json}"', wrapper_txt)
        unit_txt = self.unit_file.read_text(encoding="utf-8")
        self.assertIn(f"WorkingDirectory={self.app_dir}", unit_txt)
        self.assertIn(f"ExecStartPre=/usr/bin/test -f {self.config_json}", unit_txt)
        self.assertIn(f"ExecStart={self.app_dir}/bin/actual-server --config {self.config_json}", unit_txt)
        self.assertIn("User=actualbudget", unit_txt)
        self.assertIn("NoNewPrivileges=yes", unit_txt)
        self.assertIn("ProtectSystem=strict", unit_txt)
        self.assertIn("ProtectHome=true", unit_txt)
        self.assertIn("PrivateTmp=yes", unit_txt)
        self.assertIn(f"ReadWritePaths={self.data_dir}", unit_txt)
        self.assertNotIn("MemoryDenyWriteExecute", unit_txt)

        # Config files & permissions
        env_vals = self.parse_env_file()
        self.assertEqual(env_vals["ACTUAL_PORT"], "18460")
        self.assertEqual(env_vals["ACTUAL_HOSTNAME"], "127.0.0.1")
        self.assertEqual(env_vals["ACTUAL_TRUSTED_PROXIES"], "127.0.0.1/32,::1/128")
        self.assertEqual(env_vals["NODE_ENV"], "production")
        self.assertEqual(stat.S_IMODE(self.env_file.stat().st_mode), 0o600)
        self.assertEqual(stat.S_IMODE(self.config_json.stat().st_mode), 0o640)

        # Finding 2: build-essential/pkg-config NOT installed on normal install
        cmds = self.commands_log()
        self.assertNotIn("build-essential", cmds)
        self.assertNotIn("pkg-config", cmds)

        # Finding 6 & --before hardening: strict_ssl, registry, userconfig/globalconfig,
        # ignore_scripts, --before=<publish_time + 1 day>, --engine-strict, cwd
        npms = self.npm_invocations()
        self.assertEqual(len(npms), 2)
        lockgen, ci_call = npms[0], npms[1]
        self.assertIn("--package-lock-only", lockgen["args"])
        self.assertIn("--before=2026-12-02T17:00:33Z", lockgen["args"])
        self.assertEqual(lockgen["npm_env"]["npm_config_strict_ssl"], "true")
        self.assertEqual(lockgen["npm_env"]["npm_config_registry"], "https://registry.npmjs.org/")
        self.assertEqual(lockgen["npm_env"]["npm_config_ignore_scripts"], "true")
        self.assertTrue(lockgen["npm_env"]["npm_config_userconfig"].endswith("/empty.npmrc"))
        self.assertTrue(lockgen["npm_env"]["npm_config_globalconfig"].endswith("/empty-global.npmrc"))
        self.assertNotEqual(lockgen["npm_env"]["npm_config_userconfig"], lockgen["npm_env"]["npm_config_globalconfig"])
        self.assertEqual(ci_call["npm_env"]["npm_config_userconfig"], lockgen["npm_env"]["npm_config_userconfig"])
        self.assertEqual(ci_call["npm_env"]["npm_config_globalconfig"], lockgen["npm_env"]["npm_config_globalconfig"])
        self.assertTrue(lockgen["cwd"].endswith("/app"))
        self.assertIn("--engine-strict", ci_call["args"])
        self.assertEqual(ci_call["npm_env"]["npm_config_ignore_scripts"], "true")

        # Finding 11: native probes resolved from sync-server pkg dir
        probes = (self.state / "native_probes.log").read_text(encoding="utf-8")
        for dep in ("better-sqlite3", "argon2", "bcrypt"):
            self.assertIn(f"{dep}:", probes)
            self.assertIn("/node_modules/@actual-app/sync-server", probes)

        # Bootstrap verified & secret NEVER leaked
        expected_sha = hashlib.sha256(secret.encode("utf-8")).hexdigest()
        self.assertEqual((self.state / "bootstrapped_pw_sha256").read_text(encoding="utf-8").strip(), expected_sha)
        combined_output = res.stdout + res.stderr + cmds + self.install_log()
        self.assertNotIn(secret, combined_output)

    # 2. Finding 1 (CRITICAL): .migrate removed on failed fresh install & restored on failed update; retry works
    def test_migrate_ledger_rollback_fresh_and_update_and_retry(self):
        # Case A: Fresh install creates .migrate during start, then bootstrap returns HTTP 400 -> .migrate removed!
        (self.state / "write_migrate_on_start").write_text('{"lastRun":"m1.js","migrations":[]}\n', encoding="utf-8")
        (self.state / "fail_bootstrap_http400").write_text("1\n", encoding="utf-8")
        res_fail_fresh = self.run_install(AF_APP_PORT="8460", AF_PASS="FreshPass!123")
        self.assertNotEqual(res_fail_fresh.returncode, 0)
        self.assertIn("HTTP 400", res_fail_fresh.stdout + res_fail_fresh.stderr + self.install_log())
        self.assertFalse(self.migrate_file.exists(), ".migrate created during failed fresh install must be removed on rollback")
        self.assertFalse(self.lock_file.exists())
        self.assertFalse(self.app_dir.exists())

        # Retry fresh install succeeds cleanly
        (self.state / "fail_bootstrap_http400").unlink()
        self._set_upstream_version("26.11.0")
        (self.state / "write_migrate_on_start").write_text('{"lastRun":"26.11.js","migrations":["26.11.js"]}\n', encoding="utf-8")
        res_ok = self.run_install(AF_APP_PORT="8460", AF_PASS="FreshPass!123")
        self.assertEqual(res_ok.returncode, 0, res_ok.stdout + res_ok.stderr + self.install_log())
        self.assertTrue(self.migrate_file.is_file())
        self.assertEqual(self.migrate_file.read_text(encoding="utf-8"), '{"lastRun":"26.11.js","migrations":["26.11.js"]}\n')
        _create_account_sqlite(self.account_db)

        # Case B: Failed update mutates .migrate before failing DB health check (/account/needs-bootstrap)
        self._set_upstream_version("26.12.0")
        (self.state / "write_migrate_on_start").write_text('{"lastRun":"26.12.js","migrations":["26.11.js","26.12.js"]}\n', encoding="utf-8")
        (self.state / "fail_needs_bootstrap").write_text("1\n", encoding="utf-8")
        res_fail_upd = self.run_install(AF_PACKAGE_ACTION="update")
        self.assertNotEqual(res_fail_upd.returncode, 0)
        self.assertIn("needs-bootstrap", res_fail_upd.stdout + res_fail_upd.stderr + self.install_log())
        # .migrate MUST be restored to v26.11 state (not left at v26.12!)
        self.assertEqual(self.migrate_file.read_text(encoding="utf-8"), '{"lastRun":"26.11.js","migrations":["26.11.js"]}\n')
        self.assertEqual((self.app_dir / ".af-version").read_text(encoding="utf-8").strip(), "26.11.0")
        self.assertTrue((self.state / "active_af-actualbudget").exists())

        # Retry update succeeds cleanly
        (self.state / "fail_needs_bootstrap").unlink()
        (self.state / "write_migrate_on_start").write_text('{"lastRun":"26.12.js","migrations":["26.11.js","26.12.js"]}\n', encoding="utf-8")
        res_retry = self.run_install(AF_PACKAGE_ACTION="update")
        self.assertEqual(res_retry.returncode, 0, res_retry.stdout + res_retry.stderr + self.install_log())
        self.assertEqual((self.app_dir / ".af-version").read_text(encoding="utf-8").strip(), "26.12.0")
        self.assertEqual(self.migrate_file.read_text(encoding="utf-8"), '{"lastRun":"26.12.js","migrations":["26.11.js","26.12.js"]}\n')

        # Assert recovery.json in the backup directory lists .migrate as the 3rd state path
        backups = sorted((self.root / "opt").glob("actualbudget.af-backup.*"), key=lambda p: p.stat().st_mtime_ns)
        self.assertTrue(backups, "Expected rollback backup directory with recovery.json")
        rec = json.loads((backups[-1] / "recovery.json").read_text(encoding="utf-8"))
        self.assertEqual(len(rec["state_paths"]), 3, f"Unexpected recovery.json state_paths: {rec}")
        self.assertEqual(rec["state_paths"][0], str(self.server_files))
        self.assertEqual(rec["state_paths"][1], str(self.config_dir))
        self.assertEqual(rec["state_paths"][2], str(self.migrate_file))

    # 3. Symlinked .migrate rejected & post-rollback instability modes (pid_change, nrestarts, inactive) + default settle window
    def test_migrate_symlink_rejected_and_rollback_instability_detected(self):
        # Symlinked .migrate fails closed before downloads/apt
        self.data_dir.mkdir(parents=True, exist_ok=True)
        decoy = self.root / "decoy-migrate"
        decoy.write_text("do-not-touch\n", encoding="utf-8")
        os.symlink(decoy, self.migrate_file)
        res_sym = self.run_install(AF_APP_PORT="8460", AF_PASS="ValidPass!1")
        self.assertNotEqual(res_sym.returncode, 0)
        self.assertFalse(self.lock_file.exists())
        self.migrate_file.unlink()
        self.data_dir.rmdir()

        # Install v26.11.0 once as the baseline
        self._set_upstream_version("26.11.0")
        res_ok = self.run_install(AF_APP_PORT="8460", AF_PASS="ValidPass!1")
        self.assertEqual(res_ok.returncode, 0, res_ok.stdout + res_ok.stderr)
        _create_account_sqlite(self.account_db)

        # Test all three post-rollback instability modes (pid_change, nrestarts, inactive)
        for mode in ("pid_change", "nrestarts", "inactive"):
            with self.subTest(instability_mode=mode):
                # Clean any pending marker from previous subtest and ensure unit is active
                for pend in (self.root / "opt").glob("actualbudget.af-backup.*/.af-archive-pending"):
                    pend.unlink()
                (self.state / "active_af-actualbudget").write_text("1\n", encoding="utf-8")
                for st_file in (
                    "arm_rollback_unstable_on_next_restart",
                    "rollback_unstable_armed",
                    "rollback_settled",
                    "sleep_calls.log",
                    "http_urls.log",
                ):
                    (self.state / st_file).unlink(missing_ok=True)

                self._set_upstream_version("26.12.0")
                (self.state / "fail_readiness").write_text("1\n", encoding="utf-8")
                (self.state / "rollback_unstable_mode").write_text(mode + "\n", encoding="utf-8")

                # On pid_change, unset AF_ROLLBACK_SETTLE_SECONDS to verify default >= RestartSec+startup (10s)
                extra_env = {"AF_PACKAGE_ACTION": "update"}
                if mode == "pid_change":
                    extra_env["AF_ROLLBACK_SETTLE_SECONDS"] = None
                res_instab = self.run_install(**extra_env)
                self.assertNotEqual(res_instab.returncode, 0)
                combined = res_instab.stdout + res_instab.stderr + self.install_log()
                self.assertIn("incomplete", combined.lower())
                # Crash-looping unit must be stopped and .af-archive-pending must be preserved
                self.assertFalse((self.state / "active_af-actualbudget").exists())
                pending = list((self.root / "opt").glob("actualbudget.af-backup.*/.af-archive-pending"))
                self.assertTrue(pending, f"Incomplete rollback ({mode}) must retain .af-archive-pending")
                # Rolled-back service waited for /health before settle check
                self.assertTrue(any(u.endswith("/health") for u in self.http_urls()))
                if mode == "pid_change":
                    self.assertIn("sleep 10", self.sleep_calls(), "Default rollback settle window must be >= RestartSec+startup (10s)")

    # 4. Targeted native rebuild: better-sqlite3 via bundled node-gyp (npm rebuild is no-op),
    # argon2 via npm rebuild, and lazy build-essential/pkg-config rolled back on rebuild failure
    def test_targeted_native_addon_rebuild_only_failing_and_lazy_toolchain(self):
        # Case A: better-sqlite3 fails -> rebuilt via bundled node-gyp (NOT npm rebuild!)
        (self.state / "fail_native_addons").write_text("better-sqlite3\n", encoding="utf-8")
        res = self.run_install(AF_APP_PORT="8460", AF_PASS="RebuildPass!1")
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr + self.install_log())
        self.assertTrue((self.state / "native_rebuilt").exists())

        # npm rebuild must NOT have been called for better-sqlite3 (only bundled node-gyp)
        rebuild_calls = [c for c in self.npm_invocations() if c["args"] and c["args"][0] == "rebuild"]
        self.assertEqual(rebuild_calls, [])
        gyp_calls = self.node_gyp_invocations()
        self.assertEqual(len(gyp_calls), 1)
        self.assertIn("rebuild", gyp_calls[0]["args"])
        self.assertIn("--release", gyp_calls[0]["args"])
        self.assertTrue(any(a.startswith("--nodedir=") and a.endswith("/.runtime") for a in gyp_calls[0]["args"]))
        self.assertTrue(gyp_calls[0]["cwd"].endswith("/node_modules/better-sqlite3"))

        # build-essential & pkg-config were installed lazily and recorded via dpkg-query
        cmds = self.commands_log()
        self.assertIn("build-essential pkg-config", cmds)
        self.assertIn("dpkg-query", cmds)

        # Case B: argon2 fails -> rebuilt via npm rebuild (only argon2) with pinned offline nodedir flags
        (self.state / "npm_invocations.jsonl").unlink(missing_ok=True)
        (self.state / "node_gyp_invocations.jsonl").unlink(missing_ok=True)
        (self.state / "fail_native_addons").write_text("argon2\n", encoding="utf-8")
        _create_account_sqlite(self.account_db)
        res_argon = self.run_install(AF_PACKAGE_ACTION="reinstall")
        self.assertEqual(res_argon.returncode, 0, res_argon.stdout + res_argon.stderr + self.install_log())
        self.assertEqual(self.node_gyp_invocations(), [])
        rebuilt = json.loads((self.state / "rebuilt_packages.json").read_text(encoding="utf-8"))
        self.assertEqual(rebuilt, ["argon2"])
        rebuild_calls = [c for c in self.npm_invocations() if c["args"] and c["args"][0] == "rebuild"]
        self.assertEqual(len(rebuild_calls), 1)
        renv = rebuild_calls[0]["npm_env"]
        self.assertTrue(renv.get("npm_config_nodedir", "").endswith("/.runtime"))
        self.assertEqual(renv.get("npm_config_offline"), "true")
        self.assertEqual(renv.get("npm_config_build_from_source"), "true")
        self.assertEqual(renv.get("npm_config_force_build"), "1")
        self.assertEqual(renv.get("npm_config_ignore_scripts"), "false")

        # Case C: lazy toolchain installed when previously absent -> rebuild failure rolls back apt packages!
        (self.state / "apt_installed_build-essential").unlink(missing_ok=True)
        (self.state / "apt_installed_pkg-config").unlink(missing_ok=True)
        (self.root / "commands.log").unlink(missing_ok=True)
        (self.state / "fail_native_addons").write_text("better-sqlite3\n", encoding="utf-8")
        (self.state / "fail_node_gyp").write_text("1\n", encoding="utf-8")
        res_fail = self.run_install(AF_PACKAGE_ACTION="reinstall")
        self.assertNotEqual(res_fail.returncode, 0)
        self.assertFalse((self.state / "apt_installed_build-essential").exists(), "build-essential must be rolled back on rebuild failure")
        self.assertFalse((self.state / "apt_installed_pkg-config").exists(), "pkg-config must be rolled back on rebuild failure")
        self.assertIn("apt-get remove", self.commands_log())
        (self.state / "fail_node_gyp").unlink(missing_ok=True)
        (self.state / "fail_native_addons").unlink(missing_ok=True)

    # 5. Bind address canonicalization, gateway policy (refuse ::1/127.0.0.x/LAN unless AF_ACTUALBUDGET_ALLOW_DIRECT_BIND=1),
    # LAN bind + foreign listener, IPv6 brackets, hostname refusal, x.y.z.127 fix, 3-state scan
    def test_bind_address_canonicalisation_lan_ipv6_and_x_y_z_127(self):
        # Hostname rejected before apt/downloads
        res_bad = self.run_install(AF_APP_PORT="8460", AF_BIND_ADDRESS="actual.example.com", AF_PASS="Pass!1")
        self.assertNotEqual(res_bad.returncode, 0)
        self.assertIn("AF_BIND_ADDRESS", res_bad.stdout + res_bad.stderr + self.install_log())
        self.assertEqual(self.commands_log(), "")

        # Direct binds (::1, 127.0.0.2, 192.168.1.10) refused by default before apt/downloads
        for refused_bind in ("::1", "[::1]", "127.0.0.2", "192.168.1.10"):
            with self.subTest(refused_bind=refused_bind):
                res_ref = self.run_install(AF_APP_PORT="8460", AF_BIND_ADDRESS=refused_bind, AF_PASS="Pass!1")
                self.assertNotEqual(res_ref.returncode, 0)
                combined_ref = res_ref.stdout + res_ref.stderr + self.install_log()
                self.assertIn("AF_ACTUALBUDGET_ALLOW_DIRECT_BIND=1", combined_ref)
                self.assertEqual(self.commands_log(), "")

        # x.y.z.127 (10.0.0.127 -> 7F00000A) must NOT falsely trigger loopback conflict on 127.0.0.1!
        header = "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n"
        (self.proc_root / "9999/fd").mkdir(parents=True, exist_ok=True)
        (self.proc_root / "9999/stat").write_text(
            "9999 (other) S 1 9999 9999 0 -1 4194304 0 0 0 0 0 0 0 0 20 0 1 0 1 0 0\n",
            encoding="utf-8",
        )
        os.symlink("socket:[99901]", self.proc_root / "9999/fd/3")
        (self.proc_root / "net/tcp").write_text(header + _proc_tcp_line(0, "7F00000A", 8460, 99901), encoding="utf-8")

        # localhost canonicalises to 127.0.0.1 in ACTUAL_HOSTNAME and probe URLs
        res_lo = self.run_install(AF_APP_PORT="8460", AF_BIND_ADDRESS="localhost", AF_PASS="Pass!1")
        self.assertEqual(res_lo.returncode, 0, res_lo.stdout + res_lo.stderr + self.install_log())
        self.assertEqual(self.parse_env_file()["ACTUAL_HOSTNAME"], "127.0.0.1")
        self.assertTrue(all("http://127.0.0.1:8460/" in u for u in self.http_urls()))

        # Wildcard 0.0.0.0 and :: are gateway-compatible and allowed without AF_ACTUALBUDGET_ALLOW_DIRECT_BIND
        _create_account_sqlite(self.account_db)
        res_wild4 = self.run_install(AF_PACKAGE_ACTION="update", AF_BIND_ADDRESS="0.0.0.0")
        self.assertEqual(res_wild4.returncode, 0, res_wild4.stdout + res_wild4.stderr + self.install_log())
        self.assertEqual(self.parse_env_file()["ACTUAL_HOSTNAME"], "0.0.0.0")

        res_wild6 = self.run_install(AF_PACKAGE_ACTION="update", AF_BIND_ADDRESS="::")
        self.assertEqual(res_wild6.returncode, 0, res_wild6.stdout + res_wild6.stderr + self.install_log())
        self.assertEqual(self.parse_env_file()["ACTUAL_HOSTNAME"], "::")

        # LAN bind (192.168.1.10 -> 0A01A8C0) succeeds WITH AF_ACTUALBUDGET_ALLOW_DIRECT_BIND=1, emits gateway warning, and probes 192.168.1.10
        (self.state / "http_urls.log").unlink(missing_ok=True)
        res_lan = self.run_install(
            AF_PACKAGE_ACTION="update",
            AF_BIND_ADDRESS="192.168.1.10",
            AF_ACTUALBUDGET_ALLOW_DIRECT_BIND="1",
        )
        self.assertEqual(res_lan.returncode, 0, res_lan.stdout + res_lan.stderr + self.install_log())
        self.assertIn("gateway", (res_lan.stdout + res_lan.stderr).lower())
        self.assertEqual(self.parse_env_file()["ACTUAL_HOSTNAME"], "192.168.1.10")
        self.assertTrue(any("http://192.168.1.10:8460/account/needs-bootstrap" == u for u in self.http_urls()))

        # Runner-style update (no AF_BIND_ADDRESS, no AF_ACTUALBUDGET_ALLOW_DIRECT_BIND) retains existing direct bind with warning
        res_lan_retain = self.run_install(AF_PACKAGE_ACTION="update")
        self.assertEqual(res_lan_retain.returncode, 0, res_lan_retain.stdout + res_lan_retain.stderr + self.install_log())
        self.assertEqual(self.parse_env_file()["ACTUAL_HOSTNAME"], "192.168.1.10")
        self.assertIn("gateway", (res_lan_retain.stdout + res_lan_retain.stderr).lower())

        # LAN foreign listener on 192.168.1.10 (0A01A8C0) is rejected!
        (self.state / "foreign_listener_ip_hex").write_text("0A01A8C0\n", encoding="utf-8")
        (self.state / "foreign_after_start_port").write_text("8460\n", encoding="utf-8")
        res_lan_foreign = self.run_install(
            AF_PACKAGE_ACTION="update",
            AF_BIND_ADDRESS="192.168.1.10",
            AF_ACTUALBUDGET_ALLOW_DIRECT_BIND="1",
        )
        self.assertNotEqual(res_lan_foreign.returncode, 0)
        self.assertIn("foreign listener", (res_lan_foreign.stdout + res_lan_foreign.stderr + self.install_log()).lower())
        (self.state / "foreign_after_start_port").unlink(missing_ok=True)
        (self.state / "foreign_listener_port").unlink(missing_ok=True)
        (self.state / "foreign_listener_ip_hex").unlink(missing_ok=True)
        for pend in (self.root / "opt").glob("actualbudget.af-backup.*/.af-archive-pending"):
            pend.unlink()

        # Bracketed [::1] with AF_ACTUALBUDGET_ALLOW_DIRECT_BIND=1 writes UNBRACKETED ::1 to ACTUAL_HOSTNAME and brackets in probe URL
        (self.state / "http_urls.log").unlink(missing_ok=True)
        res_v6 = self.run_install(
            AF_PACKAGE_ACTION="update",
            AF_BIND_ADDRESS="[::1]",
            AF_ACTUALBUDGET_ALLOW_DIRECT_BIND="1",
        )
        self.assertEqual(res_v6.returncode, 0, res_v6.stdout + res_v6.stderr + self.install_log())
        self.assertEqual(self.parse_env_file()["ACTUAL_HOSTNAME"], "::1")
        self.assertTrue(any("http://[::1]:8460/health" == u for u in self.http_urls()))
        self.assertIn("gateway", (res_v6.stdout + res_v6.stderr).lower())

        # 3-state scan: missing/unreadable /proc/net/tcp refuses fail-closed!
        (self.proc_root / "net/tcp").unlink()
        res_err = self.run_install(AF_PACKAGE_ACTION="update", AF_BIND_ADDRESS="127.0.0.1")
        self.assertNotEqual(res_err.returncode, 0)
        self.assertIn("unable to inspect active tcp listeners", (res_err.stdout + res_err.stderr + self.install_log()).lower())

    # 6. Finding 4 & 7: Secrets never in child env/argv + inherited FDs > 2 closed before runuser/npm/node/apt-get/dpkg-query
    def test_secrets_unset_and_extra_fds_closed_in_children(self):
        r_fd, w_fd = os.pipe()
        os.set_inheritable(r_fd, True)
        self.addCleanup(lambda: (os.close(r_fd), os.close(w_fd)))

        secrets = {
            "MASTER_PASS": "MasterLeakSentinel!1",
            "MASTER_HA1": "Ha1LeakSentinel!2",
            "AF_PASS": "AfPassLeakSentinel!3",
            "AF_CONFIG_PASS": "ConfigPassLeakSentinel!4",
            "AF_ACTUALBUDGET_CURRENT_PASS": "CurrentPassLeakSentinel!5",
            "PASS": "GenericPassLeakSentinel!6",
        }
        res = self.run_install(pass_fds=(r_fd,), AF_APP_PORT="8460", **secrets)
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr + self.install_log())

        # Check every recorded child env (curl, runuser, npm, node, apt-get) and apt_env.log
        audits = self.child_audits()
        self.assertTrue(audits, "Expected child audit records")
        tools_seen = {rec["tool"] for rec in audits}
        self.assertIn("apt-get", tools_seen, "Expected apt-get FD audit records")
        forbidden_keys = set(secrets.keys())
        forbidden_vals = set(secrets.values())
        for rec in audits:
            leaked_keys = forbidden_keys.intersection(rec["env_keys"])
            self.assertEqual(leaked_keys, set(), f"Secret env keys leaked to {rec['tool']}: {leaked_keys}")
            for val in rec["env_vals"]:
                for sval in forbidden_vals:
                    self.assertNotIn(sval, val, f"Secret value leaked to {rec['tool']} env")
            if rec["tool"] in ("runuser", "npm", "node", "apt-get", "dpkg-query"):
                self.assertNotIn(r_fd, rec.get("extra_fds", []), f"Inherited FD {r_fd} leaked to {rec['tool']}")

        apt_env = (self.state / "apt_env.log").read_text(encoding="utf-8")
        for k, v in secrets.items():
            self.assertNotIn(f"{k}=", apt_env)
            self.assertNotIn(v, apt_env)

    # 7. Finding 6: Lockfile negative cases (non-registry resolved, sha1/missing integrity, link:true, inBundle, .., extra root dep)
    def test_lockfile_strict_validation_negative_cases(self):
        base_ver = "26.12.0"
        fixture = json.loads((self.state / "npm_fixture.json").read_text(encoding="utf-8"))
        good_integ = fixture["dist_integrity"]
        good_tarball = fixture["tarball"]

        def base_lock():
            return {
                "name": "aetherflow-actualbudget-runtime",
                "lockfileVersion": 3,
                "packages": {
                    "": {"dependencies": {"@actual-app/sync-server": base_ver}},
                    "node_modules/@actual-app/sync-server": {
                        "version": base_ver,
                        "resolved": good_tarball,
                        "integrity": good_integ,
                    },
                },
            }

        cases = []
        # non-registry resolved
        l1 = base_lock()
        l1["packages"]["node_modules/evil"] = {
            "version": "1.0.0",
            "resolved": "https://evil.example/evil/-/evil-1.0.0.tgz",
            "integrity": good_integ,
        }
        cases.append(("non-registry", l1))

        # userinfo / query in resolved URL
        l2 = base_lock()
        l2["packages"]["node_modules/evil2"] = {
            "version": "1.0.0",
            "resolved": "https://registry.npmjs.org/evil/-/evil-1.0.0.tgz?foo=1",
            "integrity": good_integ,
        }
        cases.append(("query-in-resolved", l2))

        # sha1 integrity
        l3 = base_lock()
        l3["packages"]["node_modules/weak"] = {
            "version": "1.0.0",
            "resolved": "https://registry.npmjs.org/weak/-/weak-1.0.0.tgz",
            "integrity": "sha1-" + ("A" * 27) + "=",
        }
        cases.append(("sha1-integrity", l3))

        # missing integrity
        l4 = base_lock()
        l4["packages"]["node_modules/nointeg"] = {
            "version": "1.0.0",
            "resolved": "https://registry.npmjs.org/nointeg/-/nointeg-1.0.0.tgz",
        }
        cases.append(("missing-integrity", l4))

        # link: true
        l5 = base_lock()
        l5["packages"]["node_modules/linked"] = {
            "link": True,
            "resolved": "../outside",
        }
        cases.append(("link-true", l5))

        # inBundle: true
        l6 = base_lock()
        l6["packages"]["node_modules/bundledpkg"] = {
            "version": "1.0.0",
            "inBundle": True,
            "resolved": "https://registry.npmjs.org/bundledpkg/-/bundledpkg-1.0.0.tgz",
            "integrity": good_integ,
        }
        cases.append(("inBundle", l6))

        # key outside node_modules/
        l7 = base_lock()
        l7["packages"]["../escape"] = {
            "version": "1.0.0",
            "resolved": "https://registry.npmjs.org/x/-/x-1.0.0.tgz",
            "integrity": good_integ,
        }
        cases.append(("key-outside-node_modules", l7))

        # non-dict entry
        l8 = base_lock()
        l8["packages"]["node_modules/bad"] = "not-a-dict"
        cases.append(("non-dict", l8))

        # extra root dependency in packages[""]
        l9 = base_lock()
        l9["packages"][""]["dependencies"]["extra-pkg"] = "1.0.0"
        cases.append(("extra-root-dep", l9))

        for label, bad_lock in cases:
            with self.subTest(case=label):
                (self.root / "commands.log").unlink(missing_ok=True)
                (self.state / "lockfile_override.json").write_text(json.dumps(bad_lock), encoding="utf-8")
                res = self.run_install(AF_APP_PORT="8460", AF_PASS="ValidPass!1")
                self.assertNotEqual(res.returncode, 0, f"Expected lockfile rejection for {label}")
                combined = res.stdout + res.stderr + self.install_log()
                self.assertIn("Lockfile integrity", combined, f"Missing reason for {label}")
                self.assertNotIn("npm ci", self.commands_log(), f"npm ci must not run on bad lockfile ({label})")
        (self.state / "lockfile_override.json").unlink(missing_ok=True)

    # 8. engines.node enforcement (fail closed on mismatch, reject EOL majors <22, follow major 24)
    def test_engines_node_enforcement_and_dynamic_major(self):
        # Case A: runtime 22.24.0 does NOT satisfy >=22.25.0 -> fail closed
        self._set_upstream_version("26.12.0", engines_node=">=22.25.0")
        res_fail = self.run_install(AF_APP_PORT="8460", AF_PASS="ValidPass!1")
        self.assertNotEqual(res_fail.returncode, 0)
        self.assertIn(">=22.25.0", res_fail.stdout + res_fail.stderr + self.install_log())
        self.assertFalse(self.lock_file.exists())

        # Case B: EOL-only engines.node (<22) rejected fail-closed
        for eol_range in ("^20.0.0", ">=18.0.0 <22.0.0"):
            with self.subTest(eol_range=eol_range):
                self._set_upstream_version("26.12.0", engines_node=eol_range)
                res_eol = self.run_install(AF_APP_PORT="8460", AF_PASS="ValidPass!1")
                self.assertNotEqual(res_eol.returncode, 0)
                self.assertIn("non-eol", (res_eol.stdout + res_eol.stderr + self.install_log()).lower())
                self.assertFalse(self.lock_file.exists())

        # Case C: engines.node >=24.0.0 dynamically selects Node 24
        self._prepare_fake_node_archive("24.2.0")
        (self.state / "fake_node_version").write_text("24.2.0\n", encoding="utf-8")
        self._set_upstream_version("26.12.0", engines_node=">=24.0.0")
        res_24 = self.run_install(AF_APP_PORT="8460", AF_PASS="ValidPass!1")
        self.assertEqual(res_24.returncode, 0, res_24.stdout + res_24.stderr + self.install_log())
        self.assertEqual((self.state / "requested_node_major").read_text(encoding="utf-8").strip(), "24")
        self.assertTrue(self.lock_file.is_file())

    # 9. Finding 7: Offline rotation (0-row auth insert, refuse non-password-only DB, argon2id, restore on failure) + online loginMethod
    def test_password_rotation_offline_edge_cases_and_online_failure_rollback(self):
        res = self.run_install(AF_APP_PORT="8460", AF_PASS="FirstPass!1")
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)

        # Case A: 0-row auth table -> offline rotation inserts password row
        _create_account_sqlite(self.account_db, auth_rows=[])
        res_zero = self.run_install(
            AF_PACKAGE_ACTION="reinstall",
            AF_KEEP_EXISTING_SECRETS="0",
            AF_CONFIG_PASS="ZeroRowNewPass!1",
        )
        self.assertEqual(res_zero.returncode, 0, res_zero.stdout + res_zero.stderr + self.install_log())
        conn = sqlite3.connect(str(self.account_db))
        try:
            rows = conn.execute("SELECT method, display_name, extra_data, active FROM auth").fetchall()
        finally:
            conn.close()
        self.assertEqual(len(rows), 1)
        self.assertEqual(rows[0][0], "password")
        self.assertEqual(rows[0][1], "Password")
        self.assertIn("$argon2id$", rows[0][2])
        self.assertEqual(rows[0][3], 1)

        # Case B: Non-password-only DB (openid) -> offline rotation refuses and restores account.sqlite!
        _create_account_sqlite(self.account_db, auth_rows=[("openid", "OpenID", '{"issuer":"https://idp"}', 1)])
        orig_db_bytes = self.account_db.read_bytes()
        res_oidc = self.run_install(
            AF_PACKAGE_ACTION="reinstall",
            AF_KEEP_EXISTING_SECRETS="0",
            AF_CONFIG_PASS="ShouldNotOverwrite!1",
        )
        self.assertNotEqual(res_oidc.returncode, 0)
        self.assertIn("rotate", (res_oidc.stdout + res_oidc.stderr + self.install_log()).lower())
        self.assertEqual(self.account_db.read_bytes(), orig_db_bytes)

        # Case C: Online rotation sends loginMethod="password"; failure restores account.sqlite
        _create_account_sqlite(self.account_db)
        orig_db_bytes2 = self.account_db.read_bytes()
        (self.state / "fail_change_password").write_text("1\n", encoding="utf-8")
        res_on_fail = self.run_install(
            AF_PACKAGE_ACTION="reinstall",
            AF_KEEP_EXISTING_SECRETS="0",
            AF_CONFIG_PASS="NewOnline!1",
            AF_ACTUALBUDGET_CURRENT_PASS="OldOnline!1",
        )
        self.assertNotEqual(res_on_fail.returncode, 0)
        self.assertIn("change-password", (res_on_fail.stdout + res_on_fail.stderr + self.install_log()).lower())
        self.assertEqual(json.loads((self.state / "login_body.json").read_text(encoding="utf-8"))["loginMethod"], "password")
        self.assertEqual(self.account_db.read_bytes(), orig_db_bytes2)

        # Online rotation succeeds when /account/change-password succeeds
        (self.state / "fail_change_password").unlink()
        res_on_ok = self.run_install(
            AF_PACKAGE_ACTION="reinstall",
            AF_KEEP_EXISTING_SECRETS="0",
            AF_CONFIG_PASS="NewOnlineOk!2026",
            AF_ACTUALBUDGET_CURRENT_PASS="OldOnline!1",
        )
        self.assertEqual(res_on_ok.returncode, 0, res_on_ok.stdout + res_on_ok.stderr + self.install_log())
        self.assertEqual(
            (self.state / "rotated_online_sha256").read_text(encoding="utf-8").strip(),
            hashlib.sha256(b"NewOnlineOk!2026").hexdigest(),
        )

    # 10. Finding 8: Unbootstrapped retained DB (bootstrap with creds, fail closed without creds, opt-in open setup)
    def test_unbootstrapped_retained_db_policy(self):
        # Create retained account DB without bootstrap state and without pre-existing master creds
        res_init = self.run_install(AF_APP_PORT="8460", AF_ACTUALBUDGET_ALLOW_OPEN_SETUP="1")
        self.assertEqual(res_init.returncode, 0, res_init.stdout + res_init.stderr)
        _create_account_sqlite(self.account_db, auth_rows=[])
        self.assertFalse((self.state / "bootstrapped").exists())
        master_creds = self.root / "var/lib/aetherflow/.master.creds"
        master_creds.unlink(missing_ok=True)

        # Without creds and without ALLOW_OPEN_SETUP -> fail closed & roll back
        res_fail = self.run_install(AF_PACKAGE_ACTION="update")
        self.assertNotEqual(res_fail.returncode, 0)
        self.assertIn("unbootstrapped", (res_fail.stdout + res_fail.stderr + self.install_log()).lower())

        # With ALLOW_OPEN_SETUP=1 (still without master creds) -> succeeds with warning
        master_creds.unlink(missing_ok=True)
        res_open = self.run_install(AF_PACKAGE_ACTION="update", AF_ACTUALBUDGET_ALLOW_OPEN_SETUP="1")
        self.assertEqual(res_open.returncode, 0, res_open.stdout + res_open.stderr + self.install_log())
        self.assertIn("unbootstrapped", (res_open.stdout + res_open.stderr + self.install_log()).lower())
        self.assertFalse((self.state / "bootstrapped").exists())

        # With available credentials -> bootstraps retained DB automatically!
        master_creds.unlink(missing_ok=True)
        res_boot = self.run_install(AF_PACKAGE_ACTION="update", AF_PASS="RetainedBootPass!2026")
        self.assertEqual(res_boot.returncode, 0, res_boot.stdout + res_boot.stderr + self.install_log())
        self.assertTrue((self.state / "bootstrapped").exists())
        self.assertEqual(
            (self.state / "bootstrapped_pw_sha256").read_text(encoding="utf-8").strip(),
            hashlib.sha256(b"RetainedBootPass!2026").hexdigest(),
        )

    # 11. Finding 9: Staged-tree symlink chains & cyclic symlinks rejected
    def test_staged_tree_symlink_chain_and_cycle_rejected(self):
        # Escaping 2-hop symlink chain: a -> b/escape, b -> ../..
        (self.state / "inject_staged_symlinks.json").write_text(
            json.dumps([
                {"path": "node_modules/sub/b", "target": "../.."},
                {"path": "node_modules/sub/a", "target": "b/../../etc/passwd"},
            ]),
            encoding="utf-8",
        )
        res_chain = self.run_install(AF_APP_PORT="8460", AF_PASS="ValidPass!1")
        self.assertNotEqual(res_chain.returncode, 0)
        self.assertIn("symlink", (res_chain.stdout + res_chain.stderr + self.install_log()).lower())
        self.assertFalse(self.lock_file.exists())

        # Cyclic symlink chain: x -> y, y -> x
        (self.state / "inject_staged_symlinks.json").write_text(
            json.dumps([
                {"path": "node_modules/x", "target": "y"},
                {"path": "node_modules/y", "target": "x"},
            ]),
            encoding="utf-8",
        )
        res_cyc = self.run_install(AF_APP_PORT="8460", AF_PASS="ValidPass!1")
        self.assertNotEqual(res_cyc.returncode, 0)
        self.assertIn("cyclic", (res_cyc.stdout + res_cyc.stderr + self.install_log()).lower())
        self.assertFalse(self.lock_file.exists())
        (self.state / "inject_staged_symlinks.json").unlink()

    # 12. Finding 10: v-prefixed target, preflight downgrade BEFORE apt-get, stale dir cleanup
    def test_v_prefixed_target_preflight_order_and_stale_dir_cleanup(self):
        # Create stale dirs from SIGKILLed runs + an unrelated dir + a decoy symlink
        stale_build = self.root / "opt/.actualbudget-build.Ab12Cd"
        stale_stage = self.root / "opt/.actualbudget-stage.Ef34Gh"
        stale_scratch = self.root / "var/tmp/scratch/af-actualbudget-Xy98Zw"
        unrelated = self.root / "opt/.other-app-build.123456"
        decoy_target = self.root / "opt/precious-dir"
        decoy_sym = self.root / "opt/.actualbudget-build.Sym123"
        for d in (stale_build, stale_stage, stale_scratch, unrelated, decoy_target):
            d.mkdir(parents=True, exist_ok=True)
            (d / "marker").write_text("x", encoding="utf-8")
        os.symlink(decoy_target, decoy_sym)

        # Install with v-prefixed AF_TARGET_VERSION=v26.12.0
        res = self.run_install(AF_APP_PORT="8460", AF_PASS="ValidPass!1", AF_TARGET_VERSION="v26.12.0")
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr + self.install_log())
        self.assertEqual((self.app_dir / ".af-version").read_text(encoding="utf-8").strip(), "26.12.0")
        self.assertFalse(stale_build.exists())
        self.assertFalse(stale_stage.exists())
        self.assertFalse(stale_scratch.exists())
        self.assertTrue(unrelated.is_dir())
        self.assertTrue(decoy_target.is_dir())
        self.assertTrue(decoy_sym.is_symlink())

        # Downgrade with AF_TARGET_VERSION=v26.11.0 must fail BEFORE apt-get runs!
        (self.root / "commands.log").unlink(missing_ok=True)
        res_down = self.run_install(AF_PACKAGE_ACTION="update", AF_TARGET_VERSION="v26.11.0")
        self.assertNotEqual(res_down.returncode, 0)
        self.assertIn("downgrade", (res_down.stdout + res_down.stderr + self.install_log()).lower())
        self.assertNotIn("apt-get", self.commands_log())
        self.assertNotIn("curl", self.commands_log())

    # 13. Fresh install without credentials fails closed BEFORE sourcing common.sh (two-run regression test)
    def test_fresh_install_fails_closed_without_credentials(self):
        creds_path = self.root / "var/lib/aetherflow/.master.creds"
        self.assertFalse(creds_path.exists())

        # Run 1: must fail before sourcing common.sh and MUST NOT create .master.creds
        res1 = self.run_install(AF_APP_PORT="8460")
        self.assertNotEqual(res1.returncode, 0)
        combined1 = res1.stdout + res1.stderr + self.install_log()
        self.assertIn("AF_ACTUALBUDGET_ALLOW_OPEN_SETUP=1", combined1)
        self.assertFalse(creds_path.exists(), "Failed fresh install must NOT synthesize .master.creds")
        self.assertFalse(self.lock_file.exists())
        self.assertEqual(self.commands_log(), "")

        # Run 2 (retry with identical env): must STILL fail closed and never bootstrap a random password
        res2 = self.run_install(AF_APP_PORT="8460")
        self.assertNotEqual(res2.returncode, 0)
        combined2 = res2.stdout + res2.stderr + self.install_log()
        self.assertIn("AF_ACTUALBUDGET_ALLOW_OPEN_SETUP=1", combined2)
        self.assertFalse(creds_path.exists(), "Retry after failed fresh install must STILL not synthesize .master.creds")
        self.assertFalse((self.state / "bootstrapped").exists())
        self.assertFalse(self.lock_file.exists())
        self.assertEqual(self.commands_log(), "")

    # 14. Fresh install where server reports already bootstrapped fails closed + rolls back
    def test_fresh_install_already_bootstrapped_is_fatal(self):
        (self.state / "bootstrapped").write_text("1\n", encoding="utf-8")
        res = self.run_install(AF_APP_PORT="8460", AF_PASS="FreshPass!123")
        self.assertNotEqual(res.returncode, 0)
        combined = res.stdout + res.stderr + self.install_log()
        self.assertIn("already bootstrapped", combined)
        self.assertFalse(self.lock_file.exists())
        self.assertFalse(self.app_dir.exists())
        self.assertFalse(self.unit_file.exists())

    # 15. Tarball dist.integrity mismatch & Node SHASUMS256 mismatch fail closed
    def test_tarball_and_node_integrity_mismatches_fail_closed(self):
        bad_integrity = "sha512-" + ("Z" * 86) + "=="
        self._set_upstream_version("26.12.0", dist_integrity_override=bad_integrity)
        res = self.run_install(AF_APP_PORT="8460", AF_PASS="ValidPass!123")
        self.assertNotEqual(res.returncode, 0)
        self.assertIn("SHA-512", res.stdout + res.stderr + self.install_log())
        self.assertFalse(self.lock_file.exists())

        self._set_upstream_version("26.12.0")
        (self.state / "node_v22_SHASUMS256.txt").write_text(
            ("0" * 64) + f"  {self.node_archive_name}\n", encoding="utf-8"
        )
        res2 = self.run_install(AF_APP_PORT="8460", AF_PASS="ValidPass!123")
        self.assertNotEqual(res2.returncode, 0)
        self.assertIn("SHA-256", res2.stdout + res2.stderr + self.install_log())
        self.assertFalse(self.lock_file.exists())

    # 16. Update preserves data, secrets, operator env, port (and applies explicit AF_APP_PORT)
    def test_update_preserves_data_secrets_and_port_policy(self):
        self._set_upstream_version("26.11.0")
        res = self.run_install(AF_APP_PORT="18460", AF_PASS="InitialPass!1")
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)

        _create_account_sqlite(self.account_db)
        orig_db = self.account_db.read_bytes()
        (self.user_files / "budget-main.sqlite").write_text("budget-data-precious", encoding="utf-8")
        with self.env_file.open("a", encoding="utf-8") as fh:
            fh.write("ACTUAL_UPLOAD_FILE_SIZE_LIMIT_MB=40\n")

        self._set_upstream_version("26.12.0")
        res2 = self.run_install(AF_PACKAGE_ACTION="update", AF_PASS="InheritedPassShouldNotRotate")
        self.assertEqual(res2.returncode, 0, res2.stdout + res2.stderr + self.install_log())
        self.assertEqual((self.app_dir / ".af-version").read_text(encoding="utf-8").strip(), "26.12.0")
        self.assertEqual((self.user_files / "budget-main.sqlite").read_text(encoding="utf-8"), "budget-data-precious")
        self.assertEqual(self.account_db.read_bytes(), orig_db)
        env_vals = self.parse_env_file()
        self.assertEqual(env_vals["ACTUAL_PORT"], "18460")
        self.assertEqual(env_vals["ACTUAL_UPLOAD_FILE_SIZE_LIMIT_MB"], "40")
        self.assertFalse((self.state / "rotated_offline_sha256").exists())
        self.assertFalse((self.state / "rotated_online_sha256").exists())

        res3 = self.run_install(AF_PACKAGE_ACTION="update", AF_APP_PORT="18465")
        self.assertEqual(res3.returncode, 0, res3.stdout + res3.stderr + self.install_log())
        self.assertEqual(self.parse_env_file()["ACTUAL_PORT"], "18465")

    # 17. Retained uninstall + reinstall over retained data + DELETE_DATA=true purge
    def test_retained_uninstall_reinstall_and_delete_data_purge(self):
        res = self.run_install(AF_APP_PORT="18460", AF_PASS="KeepMe!123")
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        _create_account_sqlite(self.account_db)
        orig_db = self.account_db.read_bytes()
        (self.user_files / "budget.zip").write_text("retained-budget", encoding="utf-8")

        # Create stale scratch dir + unrelated dir + symlinked scratch decoy to verify remover cleanup
        stale_rm_scratch = self.root / "var/tmp/scratch/af-actualbudget-Rm12Ab"
        unrelated_scratch = self.root / "var/tmp/scratch/af-otherapp-123456"
        decoy_target = self.root / "var/tmp/scratch/precious-target"
        decoy_sym = self.root / "var/tmp/scratch/af-actualbudget-Sym999"
        for d in (stale_rm_scratch, unrelated_scratch, decoy_target):
            d.mkdir(parents=True, exist_ok=True)
            (d / "marker").write_text("x", encoding="utf-8")
        os.symlink(decoy_target, decoy_sym)

        rem = self.run_remove()
        self.assertEqual(rem.returncode, 0, rem.stdout + rem.stderr)
        self.assertFalse(self.lock_file.exists())
        self.assertFalse(self.app_dir.exists())
        self.assertFalse(self.unit_file.exists())
        self.assertFalse(stale_rm_scratch.exists(), "Remover must delete validated stale af-actualbudget-* scratch dirs")
        self.assertTrue(unrelated_scratch.is_dir(), "Remover must preserve unrelated scratch dirs")
        self.assertTrue(decoy_target.is_dir(), "Remover must never follow symlinked scratch decoys")
        self.assertTrue(decoy_sym.is_symlink(), "Remover must leave symlinked scratch decoys untouched")
        self.assertTrue(self.account_db.is_file())
        self.assertTrue((self.user_files / "budget.zip").is_file())
        self.assertTrue(self.env_file.is_file())
        self.assertTrue((self.state / "user_actualbudget").exists())

        res2 = self.run_install(AF_PACKAGE_ACTION="install")
        self.assertEqual(res2.returncode, 0, res2.stdout + res2.stderr + self.install_log())
        self.assertTrue(self.lock_file.is_file())
        self.assertEqual(self.account_db.read_bytes(), orig_db)
        self.assertEqual((self.user_files / "budget.zip").read_text(encoding="utf-8"), "retained-budget")
        self.assertEqual(self.parse_env_file()["ACTUAL_PORT"], "18460")

        # Update creates backup, then DELETE_DATA=true purges everything
        res3 = self.run_install(AF_PACKAGE_ACTION="update")
        self.assertEqual(res3.returncode, 0, res3.stdout + res3.stderr)
        self.assertTrue(list((self.root / "opt").glob("actualbudget.af-backup.*")))

        rem_purge = self.run_remove(DELETE_DATA="true")
        self.assertEqual(rem_purge.returncode, 0, rem_purge.stdout + rem_purge.stderr)
        self.assertFalse(self.lock_file.exists())
        self.assertFalse(self.app_dir.exists())
        self.assertFalse(self.data_dir.exists())
        self.assertFalse(self.config_dir.exists())
        self.assertFalse(self.unit_file.exists())
        self.assertFalse(list((self.root / "opt").glob("actualbudget.af-backup.*")))
        self.assertFalse((self.state / "user_actualbudget").exists())
        self.assertIn("userdel actualbudget", self.commands_log())

    # 18. Foreign listener preflight & post-start rejected
    def test_foreign_listener_preflight_and_post_start_rejected(self):
        (self.proc_root / "9999/fd").mkdir(parents=True, exist_ok=True)
        (self.proc_root / "9999/stat").write_text(
            "9999 (rogue) S 1 9999 9999 0 -1 4194304 0 0 0 0 0 0 0 0 20 0 1 0 1 0 0\n",
            encoding="utf-8",
        )
        os.symlink("socket:[99901]", self.proc_root / "9999/fd/3")
        header = "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n"
        (self.proc_root / "net/tcp").write_text(header + _proc_tcp_line(0, "0100007F", 8460, 99901), encoding="utf-8")

        res_pre = self.run_install(AF_APP_PORT="8460", AF_PASS="ShouldNeverSend!1")
        self.assertNotEqual(res_pre.returncode, 0)
        self.assertIn("foreign listener", (res_pre.stdout + res_pre.stderr + self.install_log()).lower())
        self.assertFalse(self.lock_file.exists())
        pre_cmds = self.commands_log()
        self.assertNotIn("apt-get", pre_cmds)
        self.assertNotIn("curl", pre_cmds)

        (self.proc_root / "net/tcp").write_text(header, encoding="utf-8")
        (self.state / "foreign_after_start_port").write_text("8460\n", encoding="utf-8")
        res_post = self.run_install(AF_APP_PORT="8460", AF_PASS="NeverTransmitToRogue!1")
        self.assertNotEqual(res_post.returncode, 0)
        self.assertIn("foreign listener", (res_post.stdout + res_post.stderr + self.install_log()).lower())
        self.assertFalse((self.state / "bootstrapped").exists())
        self.assertFalse(self.lock_file.exists())
        self.assertFalse(self.app_dir.exists())

    # 19. Pre-existing .master.creds + symlinked config path + pinned fallback version
    def test_master_creds_symlink_config_and_fallback_version(self):
        # Symlinked env file rejected
        self.config_dir.mkdir(parents=True, exist_ok=True)
        decoy = self.root / "decoy.env"
        decoy.write_text("ACTUAL_PORT=9999\n", encoding="utf-8")
        os.symlink(decoy, self.env_file)
        res_sym = self.run_install(AF_APP_PORT="8460", AF_PASS="SymlinkTest!1")
        self.assertNotEqual(res_sym.returncode, 0)
        self.assertEqual(decoy.read_text(encoding="utf-8"), "ACTUAL_PORT=9999\n")
        self.env_file.unlink()
        self.config_dir.rmdir()

        # Pre-existing .master.creds + registry /latest failure falls back to 26.12.0
        master_pw = "PreExistingMasterSecret!2026"
        creds_path = self.root / "var/lib/aetherflow/.master.creds"
        creds_path.write_text(json.dumps({"username": "admin", "password": master_pw}) + "\n", encoding="utf-8")
        creds_path.chmod(0o600)
        (self.state / "fail_npm_latest").write_text("1\n", encoding="utf-8")

        res = self.run_install(AF_APP_PORT="8460")
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr + self.install_log())
        self.assertEqual((self.app_dir / ".af-version").read_text(encoding="utf-8").strip(), "26.12.0")
        self.assertEqual(
            (self.state / "bootstrapped_pw_sha256").read_text(encoding="utf-8").strip(),
            hashlib.sha256(master_pw.encode("utf-8")).hexdigest(),
        )
        self.assertNotIn(master_pw, res.stdout + res.stderr + self.commands_log() + self.install_log())

    # 20. Ancestor/project .npmrc refusal and missing packument publish timestamp (--before) refusal
    def test_npmrc_ancestor_and_missing_packument_time_rejected(self):
        # Case A: ancestor .npmrc under /opt/.npmrc prevents npm from ever running
        rogue_npmrc = self.root / "opt/.npmrc"
        rogue_npmrc.write_text("registry=https://evil.example/\n", encoding="utf-8")
        res_rc = self.run_install(AF_APP_PORT="8460", AF_PASS="ValidPass!1")
        self.assertNotEqual(res_rc.returncode, 0)
        self.assertIn(".npmrc", res_rc.stdout + res_rc.stderr + self.install_log())
        self.assertEqual(self.npm_invocations(), [], "npm must not execute when ancestor .npmrc exists")
        rogue_npmrc.unlink()

        # Case B: missing time[<ver>] in npm packument fails closed before npm runs
        self._set_upstream_version("26.12.0", packument_time={})
        res_notime = self.run_install(AF_APP_PORT="8460", AF_PASS="ValidPass!1")
        self.assertNotEqual(res_notime.returncode, 0)
        combined = res_notime.stdout + res_notime.stderr + self.install_log()
        self.assertIn("publish timestamp", combined.lower())
        self.assertEqual(self.npm_invocations(), [], "npm must not execute when --before timestamp cannot be derived")

    # 21. Default /var/* paths are plain variables so matrix fixture path rewriting isolates them
    def test_default_var_paths_are_rewritable_without_env_overrides(self):
        for label, src_path in (("installer", INSTALLER_SRC), ("remover", REMOVER_SRC)):
            source = src_path.read_text(encoding="utf-8")
            for forbidden in (
                ":- /var/",
                ":-/var/log/aetherflow",
                ":-/var/lib/aetherflow",
                ":-/var/tmp",
            ):
                self.assertNotIn(
                    forbidden,
                    source,
                    f"{label} must assign default /var/... paths to DEFAULT_* variables before ${{VAR:-$DEFAULT}} expansion",
                )


class ActualBudgetCatalogLifecycleContract(unittest.TestCase):
    # Reuse the catalog-wide lifecycle contract without re-running the whole matrix module.
    assert_catalog_package_lifecycle = matrix.CatalogLifecycleMatrix.assert_catalog_package_lifecycle
    verify_active_state = matrix.CatalogLifecycleMatrix.verify_active_state
    verify_version_receipts_removed = matrix.CatalogLifecycleMatrix.verify_version_receipts_removed

    def test_catalog_lifecycle_contract(self):
        self.assert_catalog_package_lifecycle("actualbudget")


if __name__ == "__main__":
    unittest.main()
