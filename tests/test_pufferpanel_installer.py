#!/usr/bin/env python3
"""Isolated, fully mocked lifecycle & security regression tests for PufferPanel native installer & remover."""
import hashlib
import ipaddress
import json
import os
from pathlib import Path
import shutil
import socket
import sqlite3
import stat
import struct
import subprocess
import sys
import tempfile
import threading
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
from installer_test_helpers import (
    dpkg_compare_versions_exit_code,
    replace_paths_once,
    stage_common_sh_into,
)

ROOT = Path(__file__).resolve().parents[1]
INSTALL_SCRIPT = ROOT / "packages/package/install/installpackage-pufferpanel"
REMOVE_SCRIPT = ROOT / "packages/package/remove/removepackage-pufferpanel"

REAL_BIN_PATH = "/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin"
TCP_HEADER = "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n"

STATEFUL_MOCK = r'''#!/usr/bin/python3
import json
import os
from pathlib import Path
import sys

ROOT = Path("__TEST_ROOT__")
STATE_DIR = ROOT / ".mock-state"
STATE_DIR.mkdir(parents=True, exist_ok=True)
CMD_LOG = ROOT / "commands.log"
APT_LOG = STATE_DIR / "apt_calls.jsonl"
LEAK_LOG = STATE_DIR / "env_leaks.log"
CFG_FILE = ROOT / "etc/pufferpanel/config.json"
DB_FILE = ROOT / "var/lib/pufferpanel/database.db"
DPKG_STATE = STATE_DIR / "dpkg.json"
SVC_STATE = STATE_DIR / "service.json"
UFW_STATE = STATE_DIR / "ufw.json"
USERS_STATE = STATE_DIR / "users.json"
CRON_STATE = STATE_DIR / "crontabs.json"
AT_STATE = STATE_DIR / "atjobs.json"
DB_UPG_LOG = STATE_DIR / "db_upgrade_calls.jsonl"
ENV_FILE = STATE_DIR / "test-flags.json"
TCP_HEADER = "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n"

flags = json.loads(ENV_FILE.read_text()) if ENV_FILE.exists() else {}
cmd = os.environ.pop("AF_MOCK_CMD", None) or Path(sys.argv[0]).name
args = sys.argv[1:]

with CMD_LOG.open("a", encoding="utf-8") as fh:
    fh.write(cmd + " " + " ".join(args) + "\n")

# Always audit child env and argv for secret leakage.
FORBIDDEN_ENV = ("MASTER_PASS", "MASTER_HA1", "AF_CONFIG_PASS", "AF_PASS", "ADMIN_PASS")
for k in FORBIDDEN_ENV:
    if k in os.environ and os.environ.get(k):
        with LEAK_LOG.open("a", encoding="utf-8") as lfh:
            lfh.write(f"ENV:{cmd}:{k}\n")
watch_secret = flags.get("TEST_WATCH_SECRET", "")
if watch_secret:
    joined_args = " ".join(args)
    if watch_secret in joined_args:
        with LEAK_LOG.open("a", encoding="utf-8") as lfh:
            lfh.write(f"ARGV:{cmd}\n")
    for k, v in os.environ.items():
        if watch_secret in str(v):
            with LEAK_LOG.open("a", encoding="utf-8") as lfh:
                lfh.write(f"ENVVAL:{cmd}:{k}\n")


def load_json(path, default):
    if path.exists():
        return json.loads(path.read_text())
    return default


def save_json(path, data):
    path.write_text(json.dumps(data, indent=2, sort_keys=True))


def _split_listen(raw, default_host, default_port):
    val = str(raw or "").strip()
    if val.startswith("[") and "]:" in val:
        h, p = val[1:].split("]:", 1)
        if p.isdigit():
            return h, int(p)
    elif ":" in val:
        h, p = val.rsplit(":", 1)
        if p.isdigit():
            return h, int(p)
    return default_host, default_port


def fold_lower(obj):
    if isinstance(obj, dict):
        return {str(k).lower(): fold_lower(v) for k, v in obj.items()}
    if isinstance(obj, list):
        return [fold_lower(x) for x in obj]
    return obj


def load_cfg_lower():
    if CFG_FILE.is_file():
        try:
            return fold_lower(json.loads(CFG_FILE.read_text()))
        except Exception:
            pass
    return {}


def parse_web_listen():
    host, port = "127.0.0.1", 8466
    cfg = load_cfg_lower()
    host, port = _split_listen(cfg.get("web", {}).get("host"), host, port)
    return host, port


def parse_sftp_listen():
    host, port = "127.0.0.1", 5657
    cfg = load_cfg_lower()
    host, port = _split_listen(cfg.get("daemon", {}).get("sftp", {}).get("host"), host, port)
    return host, port


def ip_to_proc_hex(addr_str):
    import ipaddress, socket, struct
    clean = (addr_str or "127.0.0.1").strip().strip("[]")
    if clean in ("", "*", "localhost"):
        clean = "127.0.0.1" if clean == "localhost" else "0.0.0.0"
    ip_obj = ipaddress.ip_address(clean)
    if ip_obj.version == 4:
        val = struct.unpack("=I", socket.inet_pton(socket.AF_INET, str(ip_obj)))[0]
        return "tcp", f"{val:08X}"
    words = struct.unpack("=4I", socket.inet_pton(socket.AF_INET6, str(ip_obj)))
    return "tcp6", "".join(f"{w:08X}" for w in words)


def sync_fake_proc(svc):
    import shutil
    proc_root = Path(os.environ.get("AF_PROC_ROOT") or str(ROOT / "proc"))
    net_dir = proc_root / "net"
    net_dir.mkdir(parents=True, exist_ok=True)
    for entry in list(proc_root.iterdir()):
        if entry.name.isdigit() and entry.is_dir() and not (entry / "status").exists():
            shutil.rmtree(entry, ignore_errors=True)

    listeners = []
    foreign_port = flags.get("TEST_FOREIGN_LISTENER_PORT")
    if foreign_port:
        listeners.append({
            "pid": 9999,
            "ppid": 1,
            "comm": "foreign",
            "uid": 1000,
            "addr": flags.get("TEST_FOREIGN_LISTENER_ADDR", "127.0.0.1"),
            "port": int(foreign_port),
            "inode": 99991,
        })

    if svc.get("active"):
        host, port = parse_web_listen()
        if flags.get("TEST_FOREIGN_AFTER_START"):
            listeners.append({
                "pid": 9999,
                "ppid": 1,
                "comm": "foreign",
                "uid": 1000,
                "addr": host,
                "port": port,
                "inode": 99992,
            })
        elif flags.get("TEST_DUAL_LISTENER_AFTER_START"):
            listeners.append({
                "pid": 4242,
                "ppid": 1,
                "comm": "pufferpanel",
                "uid": 999,
                "addr": host,
                "port": port,
                "inode": 50001,
            })
            listeners.append({
                "pid": 9999,
                "ppid": 1,
                "comm": "foreign",
                "uid": 1000,
                "addr": host,
                "port": port,
                "inode": 99993,
            })
        else:
            listeners.append({
                "pid": 4242,
                "ppid": 1,
                "comm": "pufferpanel",
                "uid": 999,
                "addr": host,
                "port": port,
                "inode": 50001,
            })

        sftp_host, sftp_port = parse_sftp_listen()
        if flags.get("TEST_FOREIGN_SFTP_LISTENER"):
            listeners.append({
                "pid": 9998,
                "ppid": 1,
                "comm": "foreign-sftp",
                "uid": 1000,
                "addr": sftp_host,
                "port": sftp_port,
                "inode": 99994,
            })
        elif not flags.get("TEST_SFTP_BIND_FAILED"):
            listeners.append({
                "pid": 4242,
                "ppid": 1,
                "comm": "pufferpanel",
                "uid": 999,
                "addr": sftp_host,
                "port": sftp_port,
                "inode": 50002,
            })

    v4_lines = [TCP_HEADER]
    v6_lines = [TCP_HEADER]
    idx4 = 0
    idx6 = 0
    for item in listeners:
        table, ip_hex = ip_to_proc_hex(item["addr"])
        port_hex = f"{int(item['port']):04X}"
        inode = int(item["inode"])
        uid = int(item["uid"])
        if table == "tcp":
            rem = "00000000:0000"
            v4_lines.append(
                f"   {idx4}: {ip_hex}:{port_hex} {rem} 0A 00000000:00000000 00:00000000 00000000  {uid}        0 {inode} 1 0000000000000000 100 0 0 10 0\n"
            )
            idx4 += 1
        else:
            rem = "00000000000000000000000000000000:0000"
            v6_lines.append(
                f"   {idx6}: {ip_hex}:{port_hex} {rem} 0A 00000000:00000000 00:00000000 00000000  {uid}        0 {inode} 1 0000000000000000 100 0 0 10 0\n"
            )
            idx6 += 1
        pid_dir = proc_root / str(item["pid"])
        fd_dir = pid_dir / "fd"
        fd_dir.mkdir(parents=True, exist_ok=True)
        (pid_dir / "stat").write_text(
            f"{item['pid']} ({item['comm']}) S {item['ppid']} {item['pid']} {item['pid']} 0 -1 4194304 0 0 0 0 0 0 0 0 20 0 1 0 10 0 0\n",
            encoding="utf-8",
        )
        link_path = fd_dir / f"{3 + (inode % 100)}"
        if link_path.exists() or link_path.is_symlink():
            link_path.unlink()
        os.symlink(f"socket:[{inode}]", link_path)

    (net_dir / "tcp").write_text("".join(v4_lines), encoding="utf-8")
    (net_dir / "tcp6").write_text("".join(v6_lines), encoding="utf-8")


def resolve_configured_db_path():
    cfg = load_cfg_lower()
    if cfg:
        db = cfg.get("panel", {}).get("database", {})
        dialect = str(db.get("dialect") or "sqlite3").strip().lower()
        if dialect != "sqlite3":
            return None
        url = str(db.get("url") or "").strip()
        if url:
            base = url.split("?", 1)[0].split("#", 1)[0]
            if base.startswith("file:"):
                base = base[5:]
            if base.startswith("/"):
                return Path(base)
    return DB_FILE


def init_pufferpanel_schema(db_path: Path):
    import sqlite3
    if db_path is None:
        return
    db_path.parent.mkdir(parents=True, exist_ok=True)
    conn = sqlite3.connect(str(db_path))
    try:
        conn.executescript(
            """
            CREATE TABLE IF NOT EXISTS users (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                username TEXT NOT NULL UNIQUE,
                email TEXT NOT NULL UNIQUE,
                password TEXT NOT NULL,
                otp_secret TEXT DEFAULT '',
                otp_active INTEGER NOT NULL DEFAULT 0,
                allow_passwordless_login INTEGER NOT NULL DEFAULT 1,
                created_at TEXT,
                updated_at TEXT
            );
            CREATE TABLE IF NOT EXISTS permissions (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                user_id INTEGER,
                client_id INTEGER,
                server_identifier TEXT,
                scopes TEXT NOT NULL DEFAULT ''
            );
            CREATE TABLE IF NOT EXISTS sessions (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                token TEXT NOT NULL UNIQUE,
                expiration_time TEXT NOT NULL,
                user_id INTEGER,
                client_id INTEGER,
                server_identifier TEXT
            );
            CREATE TABLE IF NOT EXISTS schema_meta (
                key TEXT PRIMARY KEY,
                value TEXT
            );
            """
        )
        if flags.get("TEST_PREPOPULATE_USER_IN_DB_UPGRADE"):
            cur = conn.execute("SELECT COUNT(*) FROM users")
            if cur.fetchone()[0] == 0:
                conn.execute(
                    "INSERT INTO users (username, email, password) VALUES (?, ?, ?)",
                    ("rogue", "rogue@example.test", "$2b$10$" + "a" * 53),
                )
        conn.commit()
    finally:
        conn.close()


if cmd == "dpkg":
    if args == ["--print-architecture"]:
        print(flags.get("TEST_ARCH", "amd64"))
        sys.exit(0)
    if "--compare-versions" in args:
        sys.path.insert(0, "__HELPERS_DIR__")
        from installer_test_helpers import dpkg_compare_versions_exit_code
        sys.exit(dpkg_compare_versions_exit_code(args))
    sys.exit(0)

elif cmd == "dpkg-deb":
    if len(args) >= 3 and args[0] == "-f":
        deb_path = Path(args[1])
        field = args[2]
        meta = json.loads(deb_path.read_text(encoding="utf-8"))
        val = meta.get(field, "")
        if val:
            print(val)
        sys.exit(0)
    sys.exit(1)

elif cmd == "dpkg-query":
    dpkg = load_json(DPKG_STATE, {})
    pkg = args[-1] if args else ""
    info = dpkg.get(pkg)
    if not info:
        sys.exit(1)
    fmt = ""
    for a in args:
        if a.startswith("-f="):
            fmt = a[3:]
    out = (
        fmt.replace("${db:Status-Status}", info.get("status", "not-installed"))
        .replace("${Version}", info.get("version", ""))
        .replace("\\n", "\n")
    )
    sys.stdout.write(out)
    sys.exit(0)

elif cmd == "apt-get":
    import shutil, sqlite3
    sys.path.insert(0, "__HELPERS_DIR__")
    from installer_test_helpers import dpkg_compare_versions_exit_code

    with APT_LOG.open("a", encoding="utf-8") as afh:
        afh.write(json.dumps({
            "args": args,
            "puffer_panel_enable": os.environ.get("PUFFER_PANEL_ENABLE"),
            "puffer_daemon_data_root": os.environ.get("PUFFER_DAEMON_DATA_ROOT"),
        }) + "\n")

    dpkg = load_json(DPKG_STATE, {})
    svc = load_json(SVC_STATE, {"active": False, "enabled": False, "masked": False})
    if "update" in args:
        sys.exit(0)
    if "install" in args:
        deb_args = [a for a in args if a.endswith(".deb")]
        for deb in deb_args:
            meta = json.loads(Path(deb).read_text(encoding="utf-8"))
            pkg = meta["Package"]
            ver = meta["Version"]
            prev = dpkg.get(pkg)
            if prev and prev.get("status") == "installed":
                prev_ver = prev.get("version", "")
                if prev_ver:
                    is_eq = dpkg_compare_versions_exit_code(["--compare-versions", ver, "eq", prev_ver]) == 0
                    is_lt = dpkg_compare_versions_exit_code(["--compare-versions", ver, "lt", prev_ver]) == 0
                    if is_eq and "--reinstall" not in args:
                        sys.stderr.write(f"E: Package {pkg} ({ver}) is already installed; refusing same-version install without --reinstall.\n")
                        sys.exit(1)
                    if is_lt and "--allow-downgrades" not in args:
                        sys.stderr.write(f"E: Packages were downgraded ({prev_ver} -> {ver}) and -y was used without --allow-downgrades.\n")
                        sys.exit(1)

                    # Simulate real upstream preupgrade.sh:
                    # `if [ -f "/var/lib/pufferpanel/database.db" ]; then cp -f ... database-RESTORE.db; fi`
                    # shutil.copyfile follows a planted symlink just like GNU cp -f!
                    restore_copy = DB_FILE.parent / "database-RESTORE.db"
                    restore_was_symlink = restore_copy.is_symlink()
                    save_json(
                        STATE_DIR / "preupgrade_restore_observation.json",
                        {
                            "restore_existed_before_preinst": restore_copy.exists() or restore_was_symlink,
                            "restore_was_symlink_before_preinst": restore_was_symlink,
                        },
                    )
                    if DB_FILE.is_file():
                        shutil.copyfile(DB_FILE, restore_copy)
                        restore_copy.chmod(0o644)
                    cfg_db = resolve_configured_db_path()

                    # On downgrade (rollback), verify config.json & DB were already restored
                    # while unit was masked AND PUFFER_PANEL_ENABLE=false disabled root db upgrade!
                    if is_lt:
                        rb_obs = {
                            "service_masked_during_prev_deb": bool(svc.get("masked", False)),
                            "config_web_host_during_prev_deb": None,
                            "db_schema_marker_during_prev_deb": None,
                            "puffer_panel_enable": os.environ.get("PUFFER_PANEL_ENABLE"),
                            "puffer_daemon_data_root": os.environ.get("PUFFER_DAEMON_DATA_ROOT"),
                        }
                        if CFG_FILE.is_file():
                            try:
                                rb_obs["config_web_host_during_prev_deb"] = load_cfg_lower().get("web", {}).get("host")
                            except Exception:
                                pass
                        if cfg_db is not None and cfg_db.is_file():
                            try:
                                c = sqlite3.connect(str(cfg_db))
                                r = c.execute("SELECT value FROM schema_meta WHERE key = 'ver'").fetchone()
                                rb_obs["db_schema_marker_during_prev_deb"] = r[0] if r else None
                                c.close()
                            except Exception:
                                pass
                        save_json(STATE_DIR / "rollback_prev_deb_observation.json", rb_obs)
                        if flags.get("TEST_VENDOR_DOWNGRADE_FAILS_ON_NEW_SCHEMA") and rb_obs["db_schema_marker_during_prev_deb"] == "3.0.9":
                            sys.stderr.write("ERROR: vendor postinst db upgrade failed on future 3.0.9 schema!\n")
                            sys.exit(1)

            postinst_db_upgrade_ran = False
            # Record pre-install config + mask observations for assertion.
            obs = {
                "config_existed_before_apt": CFG_FILE.is_file(),
                "config_web_host_before_apt": None,
                "service_masked_before_apt": bool(svc.get("masked", False)),
                "had_force_confold": any("--force-confold" in a for a in args),
                "deb_stage_dir": str(Path(deb).parent),
                "puffer_panel_enable": os.environ.get("PUFFER_PANEL_ENABLE"),
                "puffer_daemon_data_root": os.environ.get("PUFFER_DAEMON_DATA_ROOT"),
                "postinst_db_upgrade_ran": False,
            }
            if CFG_FILE.is_file():
                try:
                    obs["config_web_host_before_apt"] = load_cfg_lower().get("web", {}).get("host")
                except Exception:
                    obs["config_web_host_before_apt"] = "<parse-error>"

            # Simulate conffile handling: write stock 0.0.0.0:8080 if absent, or .dpkg-dist if requested.
            if not CFG_FILE.exists():
                CFG_FILE.parent.mkdir(parents=True, exist_ok=True)
                CFG_FILE.write_text(json.dumps({"web": {"host": "0.0.0.0:8080"}}))
            elif flags.get("TEST_EMIT_DPKG_DIST"):
                (CFG_FILE.parent / "config.json.dpkg-dist").write_text(json.dumps({"web": {"host": "0.0.0.0:8080"}}))

            # Simulate postinst: create dirs; honor PUFFER_PANEL_ENABLE=false (v3.0.9 cmd/dbupgrade.go exits 0 before opening DB).
            for d in ("etc/pufferpanel", "var/lib/pufferpanel", "var/log/pufferpanel", "var/www/pufferpanel"):
                (ROOT / d).mkdir(parents=True, exist_ok=True)
            cfg_db = resolve_configured_db_path()
            panel_disabled = os.environ.get("PUFFER_PANEL_ENABLE", "").strip().lower() == "false"
            if cfg_db is not None:
                if panel_disabled or flags.get("TEST_SKIP_POSTINST_DB_UPGRADE"):
                    cfg_db.parent.mkdir(parents=True, exist_ok=True)
                    if not cfg_db.exists():
                        cfg_db.touch()
                else:
                    postinst_db_upgrade_ran = True
                    if cfg_db.exists():
                        num = 0
                        while (cfg_db.parent / f"{cfg_db.name}.{num}.backup").exists():
                            num += 1
                        if flags.get("TEST_EMIT_VENDOR_DB_BACKUP") or cfg_db.parent != (ROOT / "var/lib/pufferpanel"):
                            vbak = cfg_db.parent / f"{cfg_db.name}.{num}.backup"
                            shutil.copyfile(cfg_db, vbak)
                            vbak.chmod(0o644)
                    init_pufferpanel_schema(cfg_db)
                    conn = sqlite3.connect(str(cfg_db))
                    conn.execute("INSERT OR REPLACE INTO schema_meta (key, value) VALUES ('ver', ?)", (ver,))
                    conn.commit()
                    conn.close()
                    if flags.get("TEST_EMIT_VENDOR_DB_BACKUP") and not list(cfg_db.parent.glob(f"{cfg_db.name}.*.backup")):
                        vbak = cfg_db.parent / f"{cfg_db.name}.1.backup"
                        shutil.copyfile(cfg_db, vbak)
                        vbak.chmod(0o644)

            obs["postinst_db_upgrade_ran"] = postinst_db_upgrade_ran
            save_json(STATE_DIR / "pre_apt_observation.json", obs)

            dpkg[pkg] = {"status": "installed", "version": ver}
            save_json(DPKG_STATE, dpkg)
        sys.exit(0)
    if "remove" in args or "purge" in args:
        is_purge = "purge" in args
        for pkg in ("pufferpanel",):
            if pkg in args and pkg in dpkg:
                if is_purge:
                    dpkg.pop(pkg, None)
                    # Simulate real upstream purge.sh: raw rm -rf + userdel!
                    for d in ("etc/pufferpanel", "var/log/pufferpanel", "var/lib/pufferpanel", "var/www/pufferpanel"):
                        target = ROOT / d
                        if target.is_symlink():
                            target.unlink()
                        elif target.exists():
                            shutil.rmtree(target, ignore_errors=True)
                    if not flags.get("TEST_FAIL_USERDEL"):
                        users = load_json(USERS_STATE, {"users": [], "groups": []})
                        if "pufferpanel" in users["users"]:
                            users["users"].remove("pufferpanel")
                        if "pufferpanel" in users["groups"]:
                            users["groups"].remove("pufferpanel")
                        save_json(USERS_STATE, users)
                else:
                    dpkg[pkg]["status"] = "config-files"
        save_json(DPKG_STATE, dpkg)
        sys.exit(0)
    sys.exit(0)

elif cmd == "pufferpanel":
    import shutil, sqlite3
    if "db" in args and "upgrade" in args:
        fd1 = fd2 = ""
        try:
            fd1 = os.readlink("/proc/self/fd/1")
        except OSError:
            pass
        try:
            fd2 = os.readlink("/proc/self/fd/2")
        except OSError:
            pass
        with DB_UPG_LOG.open("a", encoding="utf-8") as ufh:
            ufh.write(json.dumps({
                "args": args,
                "puffer_panel_enable": os.environ.get("PUFFER_PANEL_ENABLE"),
                "fd1": fd1,
                "fd2": fd2,
            }) + "\n")
        if flags.get("TEST_CHILD_NOISY_OUTPUT"):
            sys.stdout.write("\x1b[31mFAKE-ANSI\x1b[0m" + ("A" * 70000) + "\n")
            sys.stdout.flush()
        dpkg = load_json(DPKG_STATE, {})
        ver = dpkg.get("pufferpanel", {}).get("version", "3.0.9")
        cfg_db = resolve_configured_db_path()
        if cfg_db is not None:
            if cfg_db.exists():
                num = 0
                while (cfg_db.parent / f"{cfg_db.name}.{num}.backup").exists():
                    num += 1
                if flags.get("TEST_EMIT_VENDOR_DB_BACKUP") or cfg_db.parent != (ROOT / "var/lib/pufferpanel"):
                    vbak = cfg_db.parent / f"{cfg_db.name}.{num}.backup"
                    shutil.copyfile(cfg_db, vbak)
                    vbak.chmod(0o644)
            init_pufferpanel_schema(cfg_db)
            conn = sqlite3.connect(str(cfg_db))
            conn.execute("INSERT OR REPLACE INTO schema_meta (key, value) VALUES ('ver', ?)", (ver,))
            conn.commit()
            conn.close()
            if flags.get("TEST_EMIT_VENDOR_DB_BACKUP") and not list(cfg_db.parent.glob(f"{cfg_db.name}.*.backup")):
                vbak = cfg_db.parent / f"{cfg_db.name}.1.backup"
                shutil.copyfile(cfg_db, vbak)
                vbak.chmod(0o644)
        sys.exit(0)
    sys.exit(0)

elif cmd == "systemctl":
    svc = load_json(SVC_STATE, {"active": False, "enabled": False, "masked": False})
    sub = args[0] if args else ""
    if sub == "daemon-reload":
        sys.exit(0)
    elif sub == "mask":
        svc["masked"] = True
        save_json(SVC_STATE, svc)
        sys.exit(0)
    elif sub == "unmask":
        svc["masked"] = False
        save_json(SVC_STATE, svc)
        sys.exit(0)
    elif sub == "enable":
        svc["enabled"] = True
        save_json(SVC_STATE, svc)
        sys.exit(0)
    elif sub == "disable":
        svc["enabled"] = False
        save_json(SVC_STATE, svc)
        sys.exit(0)
    elif sub in ("start", "restart"):
        if svc.get("masked"):
            sys.stderr.write("Unit pufferpanel.service is masked.\n")
            sys.exit(1)
        svc["active"] = True
        save_json(SVC_STATE, svc)
        sync_fake_proc(svc)
        sys.exit(0)
    elif sub == "stop":
        svc["active"] = False
        save_json(SVC_STATE, svc)
        sync_fake_proc(svc)
        sys.exit(0)
    elif sub == "reset-failed":
        sys.exit(0)
    elif sub == "is-active":
        up = bool(svc.get("active"))
        if "--quiet" not in args:
            print("active" if up else "inactive")
        sys.exit(0 if up else 3)
    elif sub == "is-enabled":
        en = bool(svc.get("enabled"))
        if "--quiet" not in args:
            print("enabled" if en else "disabled")
        sys.exit(0 if en else 1)
    elif sub == "show":
        up = bool(svc.get("active"))
        en = bool(svc.get("enabled"))
        masked = bool(svc.get("masked"))
        load_state = "masked" if masked else "loaded"
        active_state = "active" if up else "inactive"
        main_pid = 4242 if up else 0
        unit_file_state = "masked" if masked else ("enabled" if en else "disabled")
        print(f"LoadState={load_state}")
        print(f"ActiveState={active_state}")
        print(f"MainPID={main_pid}")
        print("ControlGroup=")
        print(f"UnitFileState={unit_file_state}")
        print(f"KillMode={flags.get('TEST_KILL_MODE', 'control-group')}")
        sys.exit(0)
    sys.exit(0)

elif cmd == "curl":
    import hashlib, shutil
    out_file = None
    write_fmt = None
    url = ""
    i = 0
    while i < len(args):
        if args[i] in ("-o", "--output") and i + 1 < len(args):
            out_file = Path(args[i + 1])
            i += 2
            continue
        if args[i] == "-w" and i + 1 < len(args):
            write_fmt = args[i + 1]
            i += 2
            continue
        if args[i].startswith("http://") or args[i].startswith("https://"):
            url = args[i]
        i += 1

    if "/api/config" in url:
        with (STATE_DIR / "ready_urls.log").open("a", encoding="utf-8") as ufh:
            ufh.write(url + "\n")
        svc = load_json(SVC_STATE, {"active": False})
        if flags.get("TEST_FAIL_READY") or not svc.get("active"):
            if write_fmt == "%{http_code}":
                sys.stdout.write("000")
            sys.exit(7)
        cfg = load_cfg_lower()
        web_host = cfg.get("web", {}).get("host", "")
        expected_port = web_host.rsplit(":", 1)[-1] if ":" in web_host else ""
        if expected_port and f":{expected_port}/api/config" not in url:
            if write_fmt == "%{http_code}":
                sys.stdout.write("000")
            sys.exit(7)
        reg_val = bool(cfg.get("panel", {}).get("registrationenabled", False))
        if flags.get("TEST_WRONG_REG_ENABLED_IN_READY"):
            reg_val = not reg_val
        body = json.dumps({
            "branding": {"name": "PufferPanel"},
            "registrationEnabled": reg_val,
            "themes": {"active": "PufferPanel", "available": [], "settings": "{}"},
        })
        if out_file:
            out_file.write_text(body, encoding="utf-8")
        else:
            sys.stdout.write(body)
        if write_fmt == "%{http_code}":
            sys.stdout.write("200")
        sys.exit(0)

    if url.startswith("https://api.github.com/repos/pufferpanel/pufferpanel/releases/"):
        if flags.get("TEST_GITHUB_API_FAIL"):
            sys.exit(22)
        ver = flags.get("TEST_RELEASE_VERSION", "3.0.9")
        if "/releases/tags/" in url:
            req_tag = url.rsplit("/", 1)[-1].lstrip("vV")
            ver = req_tag
        if ver in (flags.get("TEST_UNAVAILABLE_VERSIONS") or []):
            sys.exit(22)
        fixture_path = ROOT / "fixtures" / f"pufferpanel_{ver}_amd64.deb"
        if not fixture_path.exists():
            sys.exit(22)
        real_sha = hashlib.sha256(fixture_path.read_bytes()).hexdigest()
        if flags.get("TEST_BAD_CHECKSUM"):
            digest_val = "sha256:" + ("0" * 64)
        elif flags.get("TEST_MISSING_CHECKSUM"):
            digest_val = None
        else:
            digest_val = "sha256:" + real_sha
        asset = {
            "name": f"pufferpanel_{ver}_amd64.deb",
            "browser_download_url": f"https://github.com/pufferpanel/pufferpanel/releases/download/v{ver}/pufferpanel_{ver}_amd64.deb",
        }
        if digest_val is not None:
            asset["digest"] = digest_val
        payload = json.dumps({"tag_name": f"v{ver}", "assets": [asset]})
        if out_file:
            out_file.write_text(payload, encoding="utf-8")
        else:
            sys.stdout.write(payload)
        sys.exit(0)

    if url.startswith("https://github.com/pufferpanel/pufferpanel/releases/download/"):
        asset_name = url.rsplit("/", 1)[-1]
        fixture_path = ROOT / "fixtures" / asset_name
        if not fixture_path.exists():
            sys.exit(22)
        if out_file:
            shutil.copyfile(fixture_path, out_file)
        else:
            sys.stdout.buffer.write(fixture_path.read_bytes())
        sys.exit(0)

    sys.exit(22)

elif cmd == "ufw":
    ufw = load_json(UFW_STATE, {"active": True, "rules": []})
    if args == ["status"]:
        print("Status: active" if ufw.get("active") else "Status: inactive")
        sys.exit(0)
    if args == ["status", "numbered"]:
        print("Status: active" if ufw.get("active") else "Status: inactive")
        for idx, r in enumerate(ufw.get("rules", []), start=1):
            print(f"[ {idx}] {r['spec']}                   ALLOW IN    Anywhere                   # {r['comment']}")
        sys.exit(0)
    if args and args[0] == "allow":
        spec = args[1]
        comment = ""
        if "comment" in args:
            cidx = args.index("comment")
            if cidx + 1 < len(args):
                comment = args[cidx + 1]
        rules = ufw.setdefault("rules", [])
        if not any(r["spec"] == spec and r["comment"] == comment for r in rules):
            rules.append({"spec": spec, "comment": comment})
        save_json(UFW_STATE, ufw)
        sys.exit(0)
    if "delete" in args:
        if flags.get("TEST_FAIL_UFW_DELETE"):
            sys.stderr.write("ERROR: simulated ufw delete failure\n")
            sys.exit(1)
        num = int(args[-1])
        rules = ufw.setdefault("rules", [])
        if 1 <= num <= len(rules):
            rules.pop(num - 1)
        save_json(UFW_STATE, ufw)
        sys.exit(0)
    sys.exit(0)

elif cmd in ("id", "useradd", "usermod", "userdel", "groupdel", "getent"):
    users = load_json(USERS_STATE, {"users": [], "groups": [], "shells": {}})
    shells = users.setdefault("shells", {})
    if cmd == "id":
        if "-u" in args:
            if len(args) == 1:
                print("0")
                sys.exit(0)
            target = args[-1]
            sys.exit(0 if target in users["users"] else 1)
        print("uid=0(root) gid=0(root)")
        sys.exit(0)
    elif cmd == "useradd":
        target = args[-1]
        if target not in users["users"]:
            users["users"].append(target)
        if target not in users["groups"]:
            users["groups"].append(target)
        shell_val = "/usr/sbin/nologin"
        for i, a in enumerate(args):
            if a in ("-s", "--shell") and i + 1 < len(args):
                shell_val = args[i + 1]
        shells[target] = shell_val
        save_json(USERS_STATE, users)
        sys.exit(0)
    elif cmd == "usermod":
        target = args[-1]
        if target not in users["users"]:
            sys.exit(6)
        for i, a in enumerate(args):
            if a in ("-s", "--shell") and i + 1 < len(args):
                shells[target] = args[i + 1]
        save_json(USERS_STATE, users)
        sys.exit(0)
    elif cmd == "getent":
        db, key = args[0], args[1]
        if db == "passwd":
            if key in users["users"]:
                shell_val = shells.get(key, "/usr/sbin/nologin")
                print(f"{key}:x:999:999::{ROOT}/var/lib/{key}:{shell_val}")
                sys.exit(0)
            sys.exit(2)
        if db == "group":
            if key in users["groups"]:
                print(f"{key}:x:999:")
                sys.exit(0)
            sys.exit(2)
        sys.exit(2)
    elif cmd == "userdel":
        if flags.get("TEST_FAIL_USERDEL"):
            sys.stderr.write("userdel: simulated userdel failure\n")
            sys.exit(8)
        target = args[-1]
        if target in users["users"]:
            users["users"].remove(target)
        shells.pop(target, None)
        save_json(USERS_STATE, users)
        sys.exit(0)
    elif cmd == "groupdel":
        target = args[-1]
        if target in users["groups"]:
            users["groups"].remove(target)
        save_json(USERS_STATE, users)
        sys.exit(0)

elif cmd == "crontab":
    crons = load_json(CRON_STATE, {})
    target = "root"
    if "-u" in args:
        idx = args.index("-u")
        if idx + 1 < len(args):
            target = args[idx + 1]
    if "-l" in args:
        if target in crons and crons[target]:
            print(crons[target])
            sys.exit(0)
        sys.stderr.write(f"no crontab for {target}\n")
        sys.exit(1)
    if "-r" in args:
        crons.pop(target, None)
        save_json(CRON_STATE, crons)
        sys.exit(0)
    sys.exit(0)

elif cmd == "atq":
    jobs = load_json(AT_STATE, [])
    for j in jobs:
        print(f"{j['id']}\tMon Dec 21 00:00:00 2026 a {j['user']}")
    sys.exit(0)

elif cmd == "atrm":
    jobs = load_json(AT_STATE, [])
    rm_ids = {str(a) for a in args}
    jobs = [j for j in jobs if str(j["id"]) not in rm_ids]
    save_json(AT_STATE, jobs)
    sys.exit(0)

elif cmd == "htpasswd":
    import hashlib
    pw = sys.stdin.read().rstrip("\r\n")
    user = args[-1] if args else "user"
    alphabet = "./ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789"
    digest = hashlib.sha512(pw.encode("utf-8")).digest()
    body = "".join(alphabet[b % len(alphabet)] for b in digest[:53])
    print(f"{user}:$2y$10${body}")
    sys.exit(0)

elif cmd == "runuser":
    if "--" in args:
        idx = args.index("--")
        sub_cmd = args[idx + 1:]
        if not sub_cmd:
            sys.exit(1)
        os.execvp(sub_cmd[0], sub_cmd)
    sys.exit(1)

elif cmd == "af-certbot-sync":
    sys.exit(0)

else:
    sys.stderr.write(f"Unexpected mock command: {cmd}\n")
    sys.exit(1)
'''


@unittest.skipUnless(os.name == "posix" and shutil.which("bash"), "Requires POSIX Bash")
class PufferPanelInstallerTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory(dir="/var/tmp", prefix="af-pufferpanel-test-")
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)
        for rel in (
            "mock-bin",
            "fixtures",
            "install",
            "etc/systemd/system",
            "var/log/aetherflow",
            "var/lib/aetherflow",
            "var/backups/aetherflow-recovery",
            "var/tmp/scratch",
            "opt/AetherFlow/packages",
            "home/tester",
            "proc/net",
            "proc/self",
            "proc/sys/fs",
        ):
            (self.root / rel).mkdir(parents=True, exist_ok=True)
        (self.root / "var/backups/aetherflow-recovery").chmod(0o700)
        (self.root / "var/tmp/scratch").chmod(0o700)
        (self.root / "var/tmp").chmod(0o755)

        # Initialize hermetic fake /proc tree for af_listener_owned_by_unit, sysctl checks, and remover mountinfo.
        self.proc_root = self.root / "proc"
        (self.proc_root / "net/tcp").write_text(TCP_HEADER, encoding="utf-8")
        (self.proc_root / "net/tcp6").write_text(TCP_HEADER, encoding="utf-8")
        (self.proc_root / "sys/fs/protected_hardlinks").write_text("1\n", encoding="utf-8")
        (self.proc_root / "sys/fs/protected_symlinks").write_text("1\n", encoding="utf-8")
        self.mountinfo_file = self.proc_root / "self/mountinfo"
        self._write_mountinfo(["/"])

        # Stage real common.sh + lib/*.sh and rebase hardcoded host paths into self.root.
        pkg_dir = self.root / "opt/AetherFlow/packages"
        stage_common_sh_into(pkg_dir, ROOT)
        self._rebase_file(pkg_dir / "common.sh")
        common_src = (pkg_dir / "common.sh").read_text(encoding="utf-8")
        (pkg_dir / "common.sh").write_text(
            common_src.replace(
                'export PATH="/usr/local/nodejs/bin:',
                f'export PATH="{self.root}/mock-bin:/usr/local/nodejs/bin:',
                1,
            ),
            encoding="utf-8",
        )
        for lib_file in (pkg_dir / "lib").glob("*.sh"):
            self._rebase_file(lib_file)

        log_lib = pkg_dir / "lib/logging_archives.sh"
        log_src = log_lib.read_text(encoding="utf-8")
        log_lib.write_text(
            log_src.replace("require_root() {", "require_root() { return 0; ", 1),
            encoding="utf-8",
        )

        # Fast /bin/sh shims for hot/simple commands; record chown calls for ownership assertions.
        sleep_shim = self.root / "mock-bin/sleep"
        sleep_shim.write_text("#!/bin/sh\nexit 0\n", encoding="utf-8")
        sleep_shim.chmod(0o755)

        chown_shim = self.root / "mock-bin/chown"
        chown_shim.write_text(
            f"#!/bin/sh\nprintf 'chown %s\\n' \"$*\" >> '{self.root}/commands.log'\n"
            f"printf '%s\\n' \"$*\" >> '{self.root}/chown.log'\nexit 0\n",
            encoding="utf-8",
        )
        chown_shim.chmod(0o755)

        certbot_shim = self.root / "mock-bin/af-certbot-sync"
        certbot_shim.write_text(
            f"#!/bin/sh\nprintf 'af-certbot-sync %s\\n' \"$*\" >> '{self.root}/commands.log'\nexit 0\n",
            encoding="utf-8",
        )
        certbot_shim.chmod(0o755)

        # Install stateful mock driver once and link/shim hot commands.
        rendered = (
            STATEFUL_MOCK.replace("__TEST_ROOT__", str(self.root))
            .replace("__HELPERS_DIR__", str(Path(__file__).resolve().parent))
        )
        driver = self.root / "mock-bin/.stateful-mock.py"
        driver.write_text(rendered, encoding="utf-8")
        driver.chmod(0o755)
        for name in (
            "apt-get",
            "dpkg",
            "dpkg-deb",
            "dpkg-query",
            "pufferpanel",
            "systemctl",
            "curl",
            "ufw",
            "id",
            "useradd",
            "usermod",
            "userdel",
            "groupdel",
            "getent",
            "crontab",
            "atq",
            "atrm",
            "htpasswd",
            "runuser",
        ):
            p = self.root / "mock-bin" / name
            if p.exists() or p.is_symlink():
                p.unlink()
            os.symlink(driver, p)

        # Tiny /bin/sh fast paths for zero-state/trivial hot mock calls (still auditing env & logging commands).
        leak_check_sh = (
            f"for _k in MASTER_PASS MASTER_HA1 AF_CONFIG_PASS AF_PASS ADMIN_PASS; do "
            f"eval \"_v=\\${{$_k:-}}\"; "
            f"[ -z \"$_v\" ] || printf 'ENV:%s:%s\\n' \"$_CMD\" \"$_k\" >> '{self.root}/.mock-state/env_leaks.log'; "
            f"done\n"
        )
        # Fast-path crontab when no crontabs.json exists.
        (self.root / "mock-bin/crontab").unlink()
        (self.root / "mock-bin/crontab").write_text(
            f"#!/bin/sh\n_CMD=crontab\n{leak_check_sh}"
            f"if [ ! -f '{self.root}/.mock-state/crontabs.json' ] && [ ! -s '{self.root}/.mock-state/test-flags.json' -o \"$(cat '{self.root}/.mock-state/test-flags.json' 2>/dev/null)\" = '{{}}' ]; then\n"
            f"  printf 'crontab %s\\n' \"$*\" >> '{self.root}/commands.log'\n"
            f"  printf 'no crontab\\n' >&2\n"
            f"  exit 1\n"
            f"fi\n"
            f"AF_MOCK_CMD=crontab exec '{driver}' \"$@\"\n",
            encoding="utf-8",
        )
        (self.root / "mock-bin/crontab").chmod(0o755)

        # Fast-path atq when no atjobs.json exists.
        (self.root / "mock-bin/atq").unlink()
        (self.root / "mock-bin/atq").write_text(
            f"#!/bin/sh\n_CMD=atq\n{leak_check_sh}"
            f"if [ ! -f '{self.root}/.mock-state/atjobs.json' ] && [ ! -s '{self.root}/.mock-state/test-flags.json' -o \"$(cat '{self.root}/.mock-state/test-flags.json' 2>/dev/null)\" = '{{}}' ]; then\n"
            f"  printf 'atq %s\\n' \"$*\" >> '{self.root}/commands.log'\n"
            f"  exit 0\n"
            f"fi\n"
            f"AF_MOCK_CMD=atq exec '{driver}' \"$@\"\n",
            encoding="utf-8",
        )
        (self.root / "mock-bin/atq").chmod(0o755)

        # Fast-path systemctl daemon-reload and reset-failed.
        (self.root / "mock-bin/systemctl").unlink()
        (self.root / "mock-bin/systemctl").write_text(
            f"#!/bin/sh\n_CMD=systemctl\n{leak_check_sh}"
            f"case \"$1\" in\n"
            f"  daemon-reload|reset-failed)\n"
            f"    if [ ! -s '{self.root}/.mock-state/test-flags.json' ] || [ \"$(cat '{self.root}/.mock-state/test-flags.json' 2>/dev/null)\" = '{{}}' ]; then\n"
            f"      printf 'systemctl %s\\n' \"$*\" >> '{self.root}/commands.log'\n"
            f"      exit 0\n"
            f"    fi\n"
            f"    ;;\n"
            f"esac\n"
            f"AF_MOCK_CMD=systemctl exec '{driver}' \"$@\"\n",
            encoding="utf-8",
        )
        (self.root / "mock-bin/systemctl").chmod(0o755)

        # Create mock .deb fixture artifacts for v3.0.8 and v3.0.9.
        for ver in ("3.0.8", "3.0.9"):
            deb = self.root / "fixtures" / f"pufferpanel_{ver}_amd64.deb"
            deb.write_text(
                json.dumps({"Package": "pufferpanel", "Version": ver, "Architecture": "amd64"}) + "\n",
                encoding="utf-8",
            )

        # Stage rebased installer & remover scripts.
        self.installer = self.root / "opt/AetherFlow/packages/package/install/installpackage-pufferpanel"
        self.remover = self.root / "opt/AetherFlow/packages/package/remove/removepackage-pufferpanel"
        self.installer.parent.mkdir(parents=True, exist_ok=True)
        self.remover.parent.mkdir(parents=True, exist_ok=True)
        shutil.copy2(INSTALL_SCRIPT, self.installer)
        shutil.copy2(REMOVE_SCRIPT, self.remover)
        self._rebase_file(self.installer)
        self._rebase_file(self.remover)

        self.config_file = self.root / "etc/pufferpanel/config.json"
        self.db_file = self.root / "var/lib/pufferpanel/database.db"
        self.initial_creds_dir = self.root / "etc/aetherflow-pufferpanel"
        self.initial_creds_file = self.initial_creds_dir / "initial-admin-credentials"
        self.version_file = self.initial_creds_dir / ".af-version"
        self.legacy_version_file = self.root / "var/lib/pufferpanel/.af-version"
        self.lock_file = self.root / "install/.pufferpanel.lock"
        self.retained_file = self.root / "install/.pufferpanel.retained"
        self.dropin_file = self.root / "etc/systemd/system/pufferpanel.service.d/20-aetherflow.conf"
        self.deb_backup = self.root / "var/backups/aetherflow-pufferpanel/installed.deb"
        self.deb_backup_meta = self.root / "var/backups/aetherflow-pufferpanel/installed.version"

    def _write_mountinfo(self, mountpoints):
        lines = []
        for idx, mp in enumerate(mountpoints, start=1):
            lines.append(f"{idx} 0 8:{idx} / {mp} rw,relatime - ext4 /dev/sda{idx} rw\n")
        self.mountinfo_file.write_text("".join(lines), encoding="utf-8")

    def _inject_foreign_listener(self, port, addr="127.0.0.1", pid=9999, inode=99991):
        clean = addr.strip().strip("[]")
        ip_obj = ipaddress.ip_address(clean)
        port_hex = f"{int(port):04X}"
        if ip_obj.version == 4:
            val = struct.unpack("=I", socket.inet_pton(socket.AF_INET, str(ip_obj)))[0]
            ip_hex = f"{val:08X}"
            line = (
                f"   0: {ip_hex}:{port_hex} 00000000:0000 0A 00000000:00000000 "
                f"00:00000000 00000000  1000        0 {inode} 1 0000000000000000 100 0 0 10 0\n"
            )
            (self.proc_root / "net/tcp").write_text(TCP_HEADER + line, encoding="utf-8")
        else:
            words = struct.unpack("=4I", socket.inet_pton(socket.AF_INET6, str(ip_obj)))
            ip_hex = "".join(f"{w:08X}" for w in words)
            line = (
                f"   0: {ip_hex}:{port_hex} 00000000000000000000000000000000:0000 0A 00000000:00000000 "
                f"00:00000000 00000000  1000        0 {inode} 1 0000000000000000 100 0 0 10 0\n"
            )
            (self.proc_root / "net/tcp6").write_text(TCP_HEADER + line, encoding="utf-8")
        pid_dir = self.proc_root / str(pid)
        fd_dir = pid_dir / "fd"
        fd_dir.mkdir(parents=True, exist_ok=True)
        (pid_dir / "stat").write_text(
            f"{pid} (foreign) S 1 {pid} {pid} 0 -1 4194304 0 0 0 0 0 0 0 0 20 0 1 0 10 0 0\n",
            encoding="utf-8",
        )
        link_path = fd_dir / "3"
        if link_path.exists() or link_path.is_symlink():
            link_path.unlink()
        os.symlink(f"socket:[{inode}]", link_path)

    def _rebase_file(self, path: Path):
        src = path.read_text(encoding="utf-8")
        replacements = [
            ("/etc/", f"{self.root}/etc/"),
            ("/var/", f"{self.root}/var/"),
            ("/opt/AetherFlow/", f"{self.root}/opt/AetherFlow/"),
            ("/install/", f"{self.root}/install/"),
            ("/install\"", f"{self.root}/install\""),
            ("/install'", f"{self.root}/install'"),
            (":-/install}", f":-{self.root}/install}}"),
            ("/usr/local/bin/af-certbot-sync", f"{self.root}/mock-bin/af-certbot-sync"),
        ]
        path.write_text(replace_paths_once(src, replacements), encoding="utf-8")

    def _hermetic_env(self, extra=None):
        env = {
            "PATH": f"{self.root}/mock-bin:{REAL_BIN_PATH}",
            "HOME": str(self.root / "home/tester"),
            "LANG": "C.UTF-8",
            "LC_ALL": "C.UTF-8",
            "TMPDIR": str(self.root / "var/tmp"),
            "TEST_ROOT": str(self.root),
            "AETHERFLOW_FS_ROOT": str(self.root),
            "AF_PROC_ROOT": str(self.proc_root),
            "AF_RECOVERY_ROOT": str(self.root / "var/backups/aetherflow-recovery"),
            "AF_JOB_SCRATCH_ROOT": str(self.root / "var/tmp/scratch"),
            "AETHERFLOW_MASTER_CREDS_FILE": str(self.root / "var/lib/aetherflow/.master.creds"),
            "AETHERFLOW_SKIP_ENV_FILES": "1",
            "LOCK_DIR": str(self.root / "install"),
            "AF_READINESS_ATTEMPTS": "2",
            "AF_CERTBOT_SYNC_BIN": str(self.root / "mock-bin/af-certbot-sync"),
        }
        if extra:
            env.update(extra)
        return env

    def _write_flags(self, flags=None):
        state_dir = self.root / ".mock-state"
        state_dir.mkdir(parents=True, exist_ok=True)
        (state_dir / "test-flags.json").write_text(json.dumps(flags or {}), encoding="utf-8")

    def run_install(self, env_extra=None, flags=None):
        self._write_flags(flags)
        return subprocess.run(
            ["bash", str(self.installer)],
            env=self._hermetic_env(env_extra),
            capture_output=True,
            text=True,
            timeout=180,
        )

    def run_remove(self, env_extra=None, flags=None):
        self._write_flags(flags)
        return subprocess.run(
            ["bash", str(self.remover)],
            env=self._hermetic_env(env_extra),
            capture_output=True,
            text=True,
            timeout=180,
        )

    def read_commands(self):
        p = self.root / "commands.log"
        return p.read_text(encoding="utf-8") if p.exists() else ""

    def read_chown_calls(self):
        p = self.root / "chown.log"
        return p.read_text(encoding="utf-8").splitlines() if p.exists() else []

    def read_apt_calls(self):
        p = self.root / ".mock-state/apt_calls.jsonl"
        if not p.exists():
            return []
        return [json.loads(line)["args"] for line in p.read_text(encoding="utf-8").splitlines() if line.strip()]

    def read_apt_call_records(self):
        p = self.root / ".mock-state/apt_calls.jsonl"
        if not p.exists():
            return []
        return [json.loads(line) for line in p.read_text(encoding="utf-8").splitlines() if line.strip()]

    def read_db_upgrade_calls(self):
        p = self.root / ".mock-state/db_upgrade_calls.jsonl"
        if not p.exists():
            return []
        return [json.loads(line) for line in p.read_text(encoding="utf-8").splitlines() if line.strip()]

    def read_env_leaks(self):
        p = self.root / ".mock-state/env_leaks.log"
        return p.read_text(encoding="utf-8") if p.exists() else ""

    def read_install_log(self):
        p = self.root / "var/log/aetherflow/install-pufferpanel.log"
        return p.read_text(encoding="utf-8") if p.exists() else ""

    def read_remove_log(self):
        p = self.root / "var/log/aetherflow/remove-pufferpanel.log"
        return p.read_text(encoding="utf-8") if p.exists() else ""

    def read_db_users(self, db_path=None):
        conn = sqlite3.connect(str(db_path or self.db_file))
        try:
            users = conn.execute("SELECT id, username, email, password FROM users ORDER BY id").fetchall()
            perms = conn.execute("SELECT user_id, server_identifier, scopes FROM permissions ORDER BY id").fetchall()
            return users, perms
        finally:
            conn.close()

    def parse_initial_creds_file(self):
        result = {}
        for line in self.initial_creds_file.read_text(encoding="utf-8").splitlines():
            if "=" in line and not line.startswith("#"):
                k, v = line.split("=", 1)
                result[k.strip()] = v.strip()
        return result

    def test_fresh_install_default_random_creds_hardening_chown_and_cleanups(self):
        master_secret = "HostMasterSecretPass123!"
        res = self.run_install(
            env_extra={
                "MASTER_USER": "..Admin..User..",
                "MASTER_PASS": master_secret,
                "AF_APP_PORT": "8466",
            },
            flags={
                "TEST_WATCH_SECRET": master_secret,
                "TEST_EMIT_DPKG_DIST": True,
                "TEST_EMIT_VENDOR_DB_BACKUP": True,
            },
        )
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr + self.read_install_log())

        # Pre-apt observation: loopback pre-seed, unit masked, --force-confold, staging dir directly under /var/tmp (not 0700 scratch),
        # and PUFFER_PANEL_ENABLE=false + PUFFER_DAEMON_DATA_ROOT disable vendor postinst root db upgrade.
        obs = json.loads((self.root / ".mock-state/pre_apt_observation.json").read_text())
        self.assertTrue(obs["config_existed_before_apt"])
        self.assertEqual(obs["config_web_host_before_apt"], "127.0.0.1:8466")
        self.assertTrue(obs["service_masked_before_apt"])
        self.assertTrue(obs["had_force_confold"])
        self.assertEqual(obs["puffer_panel_enable"], "false")
        self.assertEqual(obs["puffer_daemon_data_root"], str(self.root / "var/lib/pufferpanel"))
        self.assertFalse(obs["postinst_db_upgrade_ran"])
        self.assertEqual(Path(obs["deb_stage_dir"]).parent, self.root / "var/tmp")
        self.assertNotIn("scratch", obs["deb_stage_dir"])

        # Unused jq / sqlite3 dropped from apt-get prerequisites; DPkg::Lock::Timeout on every apt-get call.
        apt_calls = self.read_apt_calls()
        self.assertTrue(apt_calls)
        for call in apt_calls:
            self.assertTrue(
                any("DPkg::Lock::Timeout=" in a for a in call),
                f"Missing DPkg::Lock::Timeout in apt-get call: {call}",
            )
        prereq_calls = [c for c in apt_calls if "apache2-utils" in c]
        self.assertEqual(len(prereq_calls), 1)
        self.assertNotIn("jq", prereq_calls[0])
        self.assertNotIn("sqlite3", prereq_calls[0])
        self.assertIn("openssl", prereq_calls[0])

        # Config contents (canonical lowercase keys matching Viper), stale config.json.dpkg-dist removed, vendor DB backup tightened to 0600.
        cfg = json.loads(self.config_file.read_text())
        self.assertEqual(cfg["web"]["host"], "127.0.0.1:8466")
        self.assertEqual(cfg["daemon"]["sftp"]["host"], "127.0.0.1:5657")
        self.assertFalse(cfg["panel"]["registrationenabled"])
        self.assertEqual(len(cfg["panel"]["sessionkey"]), 64)
        self.assertEqual(cfg["security"]["trustedproxies"], ["127.0.0.1", "::1"])
        self.assertEqual(stat.S_IMODE(self.config_file.stat().st_mode), 0o600)
        self.assertFalse((self.root / "etc/pufferpanel/config.json.dpkg-dist").exists())
        vbaks = sorted((self.root / "var/lib/pufferpanel").glob("database.db.*.backup"))
        self.assertTrue(vbaks)
        for vbak in vbaks:
            self.assertEqual(stat.S_IMODE(vbak.stat().st_mode), 0o600)

        # Default fresh install uses generated random password (>=24 chars) in root-only 0600 file,
        # NOT MASTER_PASS; email local part collapsed/stripped dots and lowercased.
        self.assertTrue(self.initial_creds_file.exists())
        self.assertEqual(stat.S_IMODE(self.initial_creds_dir.stat().st_mode), 0o700)
        self.assertEqual(stat.S_IMODE(self.initial_creds_file.stat().st_mode), 0o600)
        creds = self.parse_initial_creds_file()
        self.assertGreaterEqual(len(creds["PASSWORD"]), 24)
        self.assertNotEqual(creds["PASSWORD"], master_secret)
        self.assertEqual(creds["EMAIL"], "admin.user@pufferpanel.local")

        users, perms = self.read_db_users()
        self.assertEqual(len(users), 1)
        uid, uname, email, pw_hash = users[0]
        self.assertEqual(email, "admin.user@pufferpanel.local")
        self.assertRegex(pw_hash, r"^\$2[ab]\$10\$[./A-Za-z0-9]{53}$")
        self.assertEqual(perms, [(uid, None, "admin")])

        # Warning tells operator where credentials file is, without leaking either password.
        combined = res.stdout + res.stderr + self.read_commands() + self.read_install_log()
        self.assertIn("initial-admin-credentials", res.stderr)
        self.assertNotIn(creds["PASSWORD"], combined)
        self.assertNotIn(master_secret, combined)
        self.assertEqual(self.read_env_leaks(), "")
        self.assertNotIn("docker", self.read_commands().lower())
        self.assertIn("[PROGRESS:0]", res.stdout)
        self.assertIn("[PROGRESS:100]", res.stdout)

        # Ownership/permissions use O_NOFOLLOW fd fchown+fchmod (never path-based chown CLI).
        self.assertEqual(self.read_chown_calls(), [])
        self.assertEqual(stat.S_IMODE(self.db_file.stat().st_mode), 0o600)
        self.assertFalse(self.legacy_version_file.exists())

        # Systemd hardening drop-in checks (present directives & omitted forbidden directives).
        dropin = self.dropin_file.read_text(encoding="utf-8")
        for required in (
            "KillMode=control-group",
            "NoNewPrivileges=yes",
            "ProtectSystem=strict",
            "ReadWritePaths=",
            "ProtectHome=true",
            "PrivateTmp=yes",
            "PrivateDevices=yes",
            "ProtectKernelTunables=yes",
            "ProtectKernelModules=yes",
            "ProtectKernelLogs=yes",
            "ProtectControlGroups=yes",
            "RestrictSUIDSGID=yes",
            "RestrictRealtime=yes",
            "LockPersonality=yes",
            "RestrictAddressFamilies=AF_UNIX AF_INET AF_INET6 AF_NETLINK",
        ):
            self.assertIn(required, dropin)
        active_lines = [ln.strip() for ln in dropin.splitlines() if ln.strip() and not ln.strip().startswith("#")]
        for forbidden in (
            "RestrictNamespaces=",
            "MemoryDenyWriteExecute=",
            "SystemCallArchitectures=",
            "ProcSubset=",
            "CapabilityBoundingSet=",
            "ProtectClock=",
            "SystemCallFilter=",
        ):
            self.assertFalse(any(ln.startswith(forbidden) for ln in active_lines), f"Forbidden directive {forbidden} active")

        self.assertEqual(self.version_file.read_text().strip(), "3.0.9")
        self.assertTrue(self.lock_file.exists())
        self.assertTrue(self.deb_backup.exists())
        self.assertEqual(stat.S_IMODE(self.deb_backup.stat().st_mode), 0o600)

    def test_fresh_install_use_master_password_opt_in_and_fail_closed(self):
        # Opt-in without MASTER_PASS must fail closed before download.
        res_fail = self.run_install(
            env_extra={"AF_APP_PORT": "8466", "AF_PUFFERPANEL_USE_MASTER_PASSWORD": "1"}
        )
        self.assertNotEqual(res_fail.returncode, 0)
        combined_fail = res_fail.stdout + res_fail.stderr + self.read_install_log()
        self.assertIn("AF_PUFFERPANEL_USE_MASTER_PASSWORD=1", combined_fail)
        self.assertIn("admin password is unset", combined_fail)
        self.assertNotIn("curl ", self.read_commands())
        self.assertNotIn("apt-get ", self.read_commands())

        # Opt-in WITH MASTER_PASS succeeds, emits risk warning, and does not create initial-admin-credentials.
        secret = "OptInMasterSecret123!"
        res_ok = self.run_install(
            env_extra={
                "MASTER_USER": "admin",
                "MASTER_PASS": secret,
                "AF_PUFFERPANEL_USE_MASTER_PASSWORD": "1",
            },
            flags={"TEST_WATCH_SECRET": secret},
        )
        self.assertEqual(res_ok.returncode, 0, res_ok.stdout + res_ok.stderr + self.read_install_log())
        self.assertIn("AF_PUFFERPANEL_USE_MASTER_PASSWORD=1", res_ok.stderr)
        self.assertFalse(self.initial_creds_file.exists())
        self.assertNotIn(secret, res_ok.stdout + res_ok.stderr + self.read_commands() + self.read_install_log())
        self.assertEqual(self.read_env_leaks(), "")

    def test_env_and_argv_never_leak_secrets_including_python3_and_htpasswd(self):
        # Wrap python3 itself in mock-bin/python3 to verify even python3 and htpasswd
        # never see MASTER_PASS / MASTER_HA1 / AF_CONFIG_PASS / AF_PASS in env or argv.
        real_py = shutil.which("python3")
        py_audit_log = self.root / ".mock-state/python3_leaks.log"
        py_wrapper = self.root / "mock-bin/python3"
        secret = "SuperSecretLeakAudit99!"
        py_wrapper.write_text(
            f"#!/bin/sh\n"
            f"for v in MASTER_PASS MASTER_HA1 AF_CONFIG_PASS AF_PASS ADMIN_PASS; do\n"
            f"  eval \"val=\\${{$v:-}}\"\n"
            f"  if [ -n \"$val\" ]; then printf 'PYENV:%s\\n' \"$v\" >> '{py_audit_log}'; fi\n"
            f"done\n"
            f"case \"$*\" in *'{secret}'*) printf 'PYARGV\\n' >> '{py_audit_log}' ;; esac\n"
            f"exec '{real_py}' \"$@\"\n",
            encoding="utf-8",
        )
        py_wrapper.chmod(0o755)

        res = self.run_install(
            env_extra={
                "MASTER_USER": "admin",
                "MASTER_PASS": secret,
                "MASTER_HA1": "deadbeef1234567890",
                "AF_CONFIG_PASS": secret,
            },
            flags={"TEST_WATCH_SECRET": secret},
        )
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr + self.read_install_log())
        self.assertEqual(self.read_env_leaks(), "")
        self.assertFalse(py_audit_log.exists(), py_audit_log.read_text() if py_audit_log.exists() else "")
        # Verify no admin-pass.tmp was written to disk.
        self.assertNotIn("admin-pass.tmp", self.read_install_log())

    def test_targeted_install_and_update_with_v_prefixed_version(self):
        res1 = self.run_install(
            env_extra={"AF_TARGET_VERSION": "v3.0.8"},
            flags={"TEST_RELEASE_VERSION": "3.0.8"},
        )
        self.assertEqual(res1.returncode, 0, res1.stdout + res1.stderr + self.read_install_log())
        self.assertEqual(self.version_file.read_text().strip(), "3.0.8")
        self.assertTrue(self.lock_file.exists())

        res2 = self.run_install(
            env_extra={"AF_PACKAGE_ACTION": "update", "AF_TARGET_VERSION": "v3.0.9"},
            flags={"TEST_RELEASE_VERSION": "3.0.9"},
        )
        self.assertEqual(res2.returncode, 0, res2.stdout + res2.stderr + self.read_install_log())
        self.assertEqual(self.version_file.read_text().strip(), "3.0.9")

    def test_fresh_install_allow_open_setup_and_update_does_not_seed(self):
        res = self.run_install(
            env_extra={"AF_APP_PORT": "8466", "AF_PUFFERPANEL_ALLOW_OPEN_SETUP": "1"}
        )
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        combined = res.stdout + res.stderr + self.read_install_log()
        self.assertIn("sudo -u pufferpanel /usr/sbin/pufferpanel --config", combined)
        self.assertIn("user add", combined)
        self.assertEqual(self.read_db_users()[0], [])
        self.assertFalse(self.initial_creds_file.exists())

        # Subsequent update over 0-user open-setup install must NOT seed an admin user.
        res2 = self.run_install(env_extra={"AF_PACKAGE_ACTION": "update"})
        self.assertEqual(res2.returncode, 0, res2.stdout + res2.stderr)
        self.assertEqual(self.read_db_users()[0], [])
        self.assertFalse(self.initial_creds_file.exists())

    def test_fresh_install_rejects_already_populated_db_during_seeding(self):
        res = self.run_install(flags={"TEST_PREPOPULATE_USER_IN_DB_UPGRADE": True})
        self.assertNotEqual(res.returncode, 0)
        combined = res.stdout + res.stderr + self.read_install_log()
        self.assertIn("already contains user accounts", combined)
        self.assertFalse(self.lock_file.exists())

    def test_apt_flags_reinstall_and_allow_downgrade(self):
        res1 = self.run_install(flags={"TEST_RELEASE_VERSION": "3.0.9"})
        self.assertEqual(res1.returncode, 0, res1.stdout + res1.stderr)

        # Same-version reinstall MUST pass --reinstall (apt mock rejects without it).
        res_re = self.run_install(
            env_extra={"AF_PACKAGE_ACTION": "reinstall", "AF_KEEP_EXISTING_SECRETS": "1"},
            flags={"TEST_RELEASE_VERSION": "3.0.9"},
        )
        self.assertEqual(res_re.returncode, 0, res_re.stdout + res_re.stderr + self.read_install_log())
        deb_installs = [c for c in self.read_apt_calls() if any(a.endswith(".deb") for a in c)]
        self.assertIn("--reinstall", deb_installs[-1])

        # Downgrade WITHOUT AF_ALLOW_DOWNGRADE=1 must be refused before mutation.
        res_refused = self.run_install(
            env_extra={"AF_PACKAGE_ACTION": "update", "AF_TARGET_VERSION": "v3.0.8"},
            flags={"TEST_RELEASE_VERSION": "3.0.8"},
        )
        self.assertNotEqual(res_refused.returncode, 0)
        self.assertIn("downgrade", (res_refused.stdout + res_refused.stderr).lower())
        self.assertEqual(self.version_file.read_text().strip(), "3.0.9")

        # Downgrade WITH AF_ALLOW_DOWNGRADE=1 MUST pass --allow-downgrades and succeed.
        res_down = self.run_install(
            env_extra={
                "AF_PACKAGE_ACTION": "update",
                "AF_TARGET_VERSION": "v3.0.8",
                "AF_ALLOW_DOWNGRADE": "1",
            },
            flags={"TEST_RELEASE_VERSION": "3.0.8"},
        )
        self.assertEqual(res_down.returncode, 0, res_down.stdout + res_down.stderr + self.read_install_log())
        deb_installs = [c for c in self.read_apt_calls() if any(a.endswith(".deb") for a in c)]
        self.assertIn("--allow-downgrades", deb_installs[-1])
        self.assertEqual(self.version_file.read_text().strip(), "3.0.8")

    def test_listener_ownership_refuses_foreign_before_start_and_after_readiness(self):
        # 1. Pre-existing foreign listener on APP_PORT -> fail closed BEFORE download/apt.
        self._inject_foreign_listener(8466)
        res_pre = self.run_install(
            env_extra={"AF_APP_PORT": "8466"},
            flags={"TEST_FOREIGN_LISTENER_PORT": 8466},
        )
        self.assertNotEqual(res_pre.returncode, 0)
        self.assertIn("foreign process is already listening", res_pre.stdout + res_pre.stderr)
        self.assertNotIn("apt-get install", self.read_commands())
        self.assertFalse(self.lock_file.exists())

        # Clear foreign listener for clean test of post-readiness check.
        (self.proc_root / "net/tcp").write_text(TCP_HEADER, encoding="utf-8")
        shutil.rmtree(self.proc_root / "9999", ignore_errors=True)

        # 2. Dual/foreign listener after start -> curl passes, af_listener_owned_by_unit fails
        #    BEFORE firewall sync, commit_app_versions, write_lock, and .deb cache update.
        res_post = self.run_install(
            env_extra={"AF_APP_PORT": "8466", "AF_PUFFERPANEL_EXPOSE_SFTP": "1"},
            flags={"TEST_DUAL_LISTENER_AFTER_START": True},
        )
        self.assertNotEqual(res_post.returncode, 0)
        self.assertIn("not exclusively owned", res_post.stdout + res_post.stderr)
        self.assertFalse(self.lock_file.exists())
        self.assertFalse(self.deb_backup.exists())
        self.assertFalse(self.version_file.exists())
        ufw_path = self.root / ".mock-state/ufw.json"
        ufw = json.loads(ufw_path.read_text()) if ufw_path.exists() else {"rules": []}
        self.assertEqual(ufw["rules"], [])

    def test_firewall_timing_rollback_and_fail_closed(self):
        # 1. Failed fresh install with EXPOSE_SFTP=1 leaves NO firewall rule.
        res_fail = self.run_install(
            env_extra={"AF_PUFFERPANEL_EXPOSE_SFTP": "1", "AF_PUFFERPANEL_SFTP_PORT": "5658"},
            flags={"TEST_FAIL_READY": True},
        )
        self.assertNotEqual(res_fail.returncode, 0)
        ufw_path = self.root / ".mock-state/ufw.json"
        ufw = json.loads(ufw_path.read_text()) if ufw_path.exists() else {"rules": []}
        self.assertEqual(ufw["rules"], [])

        # 2. Successful install with EXPOSE_SFTP=1 opens 5658/tcp.
        res_ok = self.run_install(
            env_extra={"AF_PUFFERPANEL_EXPOSE_SFTP": "1", "AF_PUFFERPANEL_SFTP_PORT": "5658"}
        )
        self.assertEqual(res_ok.returncode, 0, res_ok.stdout + res_ok.stderr)
        ufw = json.loads(ufw_path.read_text())
        self.assertEqual(ufw["rules"], [{"spec": "5658/tcp", "comment": "AetherFlow: pufferpanel"}])

        # 3. Failed update 1 -> 0 (ufw close itself fails -> fail closed, no `|| true` swallowing).
        res_fw_err = self.run_install(
            env_extra={"AF_PACKAGE_ACTION": "update", "AF_PUFFERPANEL_EXPOSE_SFTP": "0"},
            flags={"TEST_FAIL_UFW_DELETE": True},
        )
        self.assertNotEqual(res_fw_err.returncode, 0)
        self.assertIn("Failed to delete UFW rule", res_fw_err.stdout + res_fw_err.stderr + self.read_install_log())
        ufw = json.loads(ufw_path.read_text())
        self.assertEqual(ufw["rules"], [{"spec": "5658/tcp", "comment": "AetherFlow: pufferpanel"}])

        # 4. Failed update 1 -> 0 where firewall close succeeds, then write_lock fails BEFORE
        #    committing (unsafe directory at .pufferpanel.retained) -> rollback RESTORES open rule!
        self.retained_file.mkdir(parents=True, exist_ok=True)
        res_rb = self.run_install(
            env_extra={"AF_PACKAGE_ACTION": "update", "AF_PUFFERPANEL_EXPOSE_SFTP": "0"},
        )
        shutil.rmtree(self.retained_file, ignore_errors=True)
        self.assertNotEqual(res_rb.returncode, 0)
        ufw = json.loads(ufw_path.read_text())
        self.assertEqual(ufw["rules"], [{"spec": "5658/tcp", "comment": "AetherFlow: pufferpanel"}])
        cfg = json.loads(self.config_file.read_text())
        self.assertEqual(cfg["daemon"]["sftp"]["host"], "0.0.0.0:5658")

        # 5. Clean update 1 -> 0 succeeds and closes the firewall rule.
        res_close = self.run_install(
            env_extra={"AF_PACKAGE_ACTION": "update", "AF_PUFFERPANEL_EXPOSE_SFTP": "0"}
        )
        self.assertEqual(res_close.returncode, 0, res_close.stdout + res_close.stderr)
        ufw = json.loads(ufw_path.read_text())
        self.assertEqual(ufw["rules"], [])

    def test_update_rollback_order_journal_and_independent_was_enabled(self):
        res1 = self.run_install(
            env_extra={"AF_APP_PORT": "8466"},
            flags={"TEST_RELEASE_VERSION": "3.0.8"},
        )
        self.assertEqual(res1.returncode, 0, res1.stdout + res1.stderr)
        orig_cfg_text = self.config_file.read_text()
        orig_users = self.read_db_users()[0]

        # Add a -journal sidecar and set WAS_ACTIVE=true, WAS_ENABLED=false to test independent rollback.
        journal = self.root / "var/lib/pufferpanel/database.db-journal"
        journal.write_bytes(b"orig-journal-bytes")
        svc_path = self.root / ".mock-state/service.json"
        svc = json.loads(svc_path.read_text())
        svc["active"] = True
        svc["enabled"] = False
        svc_path.write_text(json.dumps(svc))

        # Upgrade 3.0.8 -> 3.0.9 on port 8499 with readiness failing AND vendor downgrade checking
        # that config.json + DB were ALREADY restored BEFORE prev.deb postinst ran!
        res2 = self.run_install(
            env_extra={
                "AF_PACKAGE_ACTION": "update",
                "AF_APP_PORT": "8499",
                "AF_KEEP_EXISTING_SECRETS": "1",
            },
            flags={
                "TEST_RELEASE_VERSION": "3.0.9",
                "TEST_FAIL_READY": True,
                "TEST_VENDOR_DOWNGRADE_FAILS_ON_NEW_SCHEMA": True,
            },
        )
        self.assertNotEqual(res2.returncode, 0)
        self.assertIn("did not become ready", res2.stdout + res2.stderr + self.read_install_log())

        # Verify rollback order observation recorded during prev.deb install.
        rb_obs = json.loads((self.root / ".mock-state/rollback_prev_deb_observation.json").read_text())
        self.assertTrue(rb_obs["service_masked_during_prev_deb"])
        self.assertEqual(rb_obs["config_web_host_during_prev_deb"], "127.0.0.1:8466")
        self.assertEqual(rb_obs["db_schema_marker_during_prev_deb"], "3.0.8")
        self.assertEqual(rb_obs["puffer_panel_enable"], "false")
        self.assertEqual(rb_obs["puffer_daemon_data_root"], str(self.root / "var/lib/pufferpanel"))

        # Verify DB, -journal (checked BEFORE opening SQLite RW), config, version, lock, and independent active/enabled!
        dpkg = json.loads((self.root / ".mock-state/dpkg.json").read_text())
        self.assertEqual(dpkg["pufferpanel"]["version"], "3.0.8")
        self.assertEqual(self.version_file.read_text().strip(), "3.0.8")
        self.assertEqual(self.config_file.read_text(), orig_cfg_text)
        self.assertTrue(journal.exists())
        self.assertEqual(journal.read_bytes(), b"orig-journal-bytes")
        self.assertEqual(self.read_db_users()[0], orig_users)
        self.assertTrue(self.lock_file.exists())
        svc_after = json.loads(svc_path.read_text())
        self.assertTrue(svc_after["active"])
        self.assertFalse(svc_after["enabled"])
        self.assertFalse(svc_after["masked"])

    def test_update_rollback_without_cached_deb_reports_incomplete_rollback(self):
        res1 = self.run_install(flags={"TEST_RELEASE_VERSION": "3.0.8"})
        self.assertEqual(res1.returncode, 0, res1.stdout + res1.stderr)
        # Remove cached .deb and make 3.0.8 unavailable on GitHub; opt into AF_PUFFERPANEL_ALLOW_NO_ROLLBACK=1.
        self.deb_backup.unlink()

        res2 = self.run_install(
            env_extra={"AF_PACKAGE_ACTION": "update", "AF_PUFFERPANEL_ALLOW_NO_ROLLBACK": "1"},
            flags={
                "TEST_RELEASE_VERSION": "3.0.9",
                "TEST_UNAVAILABLE_VERSIONS": ["3.0.8"],
                "TEST_FAIL_READY": True,
            },
        )
        self.assertNotEqual(res2.returncode, 0)
        combined = res2.stdout + res2.stderr + self.read_install_log()
        self.assertIn("AF_PUFFERPANEL_ALLOW_NO_ROLLBACK=1", combined)
        self.assertIn("no cached previous .deb available", combined)
        self.assertIn("Rollback incomplete", combined)
        svc = json.loads((self.root / ".mock-state/service.json").read_text())
        self.assertFalse(svc["active"])
        self.assertFalse(svc["masked"])
        # Recovery backup dir must be preserved on incomplete rollback.
        rec_dirs = list((self.root / "var/backups/aetherflow-recovery").glob("af-pufferpanel-*"))
        self.assertTrue(rec_dirs)

    def test_cached_deb_version_mismatch_ignored_and_reports_incomplete_rollback(self):
        res1 = self.run_install(flags={"TEST_RELEASE_VERSION": "3.0.8"})
        self.assertEqual(res1.returncode, 0, res1.stdout + res1.stderr)
        # Tamper with cached .deb payload so its Version != installed.version (3.0.8),
        # and make 3.0.8 unavailable on GitHub with AF_PUFFERPANEL_ALLOW_NO_ROLLBACK=1.
        self.deb_backup.write_text(
            json.dumps({"Package": "pufferpanel", "Version": "3.0.9", "Architecture": "amd64"}) + "\n",
            encoding="utf-8",
        )

        res2 = self.run_install(
            env_extra={"AF_PACKAGE_ACTION": "update", "AF_PUFFERPANEL_ALLOW_NO_ROLLBACK": "1"},
            flags={
                "TEST_RELEASE_VERSION": "3.0.9",
                "TEST_UNAVAILABLE_VERSIONS": ["3.0.8"],
                "TEST_FAIL_READY": True,
            },
        )
        self.assertNotEqual(res2.returncode, 0)
        combined = res2.stdout + res2.stderr + self.read_install_log()
        self.assertIn("Ignoring mismatched rollback .deb cache", combined)
        self.assertIn("Rollback incomplete", combined)

    def test_snapshot_failure_after_stop_restarts_previously_active_service(self):
        res1 = self.run_install(flags={"TEST_RELEASE_VERSION": "3.0.8"})
        self.assertEqual(res1.returncode, 0, res1.stdout + res1.stderr)
        # Make an extra file inside /etc/pufferpanel unreadable (0000) so `cp -a "$CONFIG_DIR"` fails
        # AFTER `stop_systemd_unit` and BEFORE `STATE_MUTATED=true`.
        unreadable = self.root / "etc/pufferpanel/unreadable.tmp"
        unreadable.write_text("x", encoding="utf-8")
        unreadable.chmod(0o000)
        self.addCleanup(lambda: unreadable.chmod(0o600) if unreadable.exists() else None)

        res2 = self.run_install(
            env_extra={"AF_PACKAGE_ACTION": "update"},
            flags={"TEST_RELEASE_VERSION": "3.0.9"},
        )
        self.assertNotEqual(res2.returncode, 0)
        svc = json.loads((self.root / ".mock-state/service.json").read_text())
        self.assertTrue(svc["active"], "Service stopped before failed snapshot must be restarted")
        self.assertTrue(self.config_file.exists())

    def test_snapshot_restore_failure_reports_incomplete_rollback_and_stays_stopped(self):
        res1 = self.run_install(flags={"TEST_RELEASE_VERSION": "3.0.8"})
        self.assertEqual(res1.returncode, 0, res1.stdout + res1.stderr)

        # Sabotage `safe_restore_path_from_backup` inside staged state_downloads.sh so rollback fails cleanly.
        sd = self.root / "opt/AetherFlow/packages/lib/state_downloads.sh"
        sd.write_text(
            sd.read_text(encoding="utf-8").replace(
                "safe_restore_path_from_backup() {",
                "safe_restore_path_from_backup() { return 1; ",
                1,
            ),
            encoding="utf-8",
        )

        res2 = self.run_install(
            env_extra={"AF_PACKAGE_ACTION": "update"},
            flags={"TEST_RELEASE_VERSION": "3.0.9", "TEST_FAIL_READY": True},
        )
        self.assertNotEqual(res2.returncode, 0)
        self.assertIn("Rollback incomplete", res2.stdout + res2.stderr + self.read_install_log())
        svc = json.loads((self.root / ".mock-state/service.json").read_text())
        self.assertFalse(svc["active"], "Incomplete rollback must NOT restart the service")

    def test_fresh_install_failure_over_preexisting_data_dir_never_purges_or_deletes_user(self):
        # Pre-create /var/lib/pufferpanel with operator game world AND pre-existing pufferpanel user,
        # without any lock/config/DB/dpkg package.
        world = self.root / "var/lib/pufferpanel/servers/mc/world.dat"
        world.parent.mkdir(parents=True, exist_ok=True)
        world.write_text("precious-world-data", encoding="utf-8")
        (self.root / ".mock-state").mkdir(parents=True, exist_ok=True)
        (self.root / ".mock-state/users.json").write_text(
            json.dumps({"users": ["pufferpanel"], "groups": ["pufferpanel"]}),
            encoding="utf-8",
        )

        res = self.run_install(flags={"TEST_FAIL_READY": True})
        self.assertNotEqual(res.returncode, 0)
        self.assertIn("did not become ready", res.stdout + res.stderr + self.read_install_log())
        # Must NOT have run `apt-get purge` (which would rm -rf /var/lib/pufferpanel and userdel)!
        self.assertFalse(any("purge" in c for c in self.read_apt_calls()))
        self.assertEqual(world.read_text(encoding="utf-8"), "precious-world-data")
        users_state = json.loads((self.root / ".mock-state/users.json").read_text())
        self.assertIn("pufferpanel", users_state["users"])
        # Installer-created config.json and initial-admin-credentials must be cleaned up.
        self.assertFalse(self.config_file.exists())
        self.assertFalse(self.initial_creds_file.exists())
        self.assertFalse(self.lock_file.exists())

    def test_rotation_targets_admin_only_and_revokes_admin_sessions(self):
        res1 = self.run_install(env_extra={"MASTER_USER": "realadmin"})
        self.assertEqual(res1.returncode, 0, res1.stdout + res1.stderr)
        orig_admin_hash = self.read_db_users()[0][0][3]

        # Insert a NON-admin user with username 'admin' (matching default lookup) and sessions for both.
        conn = sqlite3.connect(str(self.db_file))
        conn.execute(
            "INSERT INTO users (username, email, password) VALUES (?, ?, ?)",
            ("admin", "admin@pufferpanel.local", "$2b$10$" + "n" * 53),
        )
        non_admin_id = conn.execute("SELECT id FROM users WHERE username = 'admin'").fetchone()[0]
        admin_id = conn.execute("SELECT id FROM users WHERE username = 'realadmin'").fetchone()[0]
        conn.execute(
            "INSERT INTO permissions (user_id, server_identifier, scopes) VALUES (?, ?, ?)",
            (non_admin_id, "srv1", "server.view"),
        )
        conn.execute(
            "INSERT INTO sessions (token, expiration_time, user_id) VALUES (?, ?, ?)",
            ("admin-tok-1", "2099-01-01T00:00:00Z", admin_id),
        )
        conn.execute(
            "INSERT INTO sessions (token, expiration_time, user_id) VALUES (?, ?, ?)",
            ("user-tok-1", "2099-01-01T00:00:00Z", non_admin_id),
        )
        conn.commit()
        conn.close()

        # Inherited AF_PASS must NEVER rotate.
        res_ign = self.run_install(
            env_extra={"AF_PACKAGE_ACTION": "update", "AF_KEEP_EXISTING_SECRETS": "0", "AF_PASS": "IgnoredPass99!"}
        )
        self.assertEqual(res_ign.returncode, 0, res_ign.stdout + res_ign.stderr)

        # Rotate with explicit AF_CONFIG_PASS while AF_CONFIG_USER=admin (the NON-admin username!).
        # Rotation MUST skip non-admin 'admin' and rotate 'realadmin' (who has global admin scope)
        # AND revoke ONLY realadmin's sessions!
        res_rot = self.run_install(
            env_extra={
                "AF_PACKAGE_ACTION": "update",
                "AF_KEEP_EXISTING_SECRETS": "0",
                "AF_CONFIG_USER": "admin",
                "AF_CONFIG_PASS": "RotatedAdminSecret99!",
            },
            flags={"TEST_WATCH_SECRET": "RotatedAdminSecret99!"},
        )
        self.assertEqual(res_rot.returncode, 0, res_rot.stdout + res_rot.stderr + self.read_install_log())
        self.assertEqual(self.read_env_leaks(), "")

        conn = sqlite3.connect(str(self.db_file))
        non_admin_hash = conn.execute("SELECT password FROM users WHERE id = ?", (non_admin_id,)).fetchone()[0]
        new_admin_hash = conn.execute("SELECT password FROM users WHERE id = ?", (admin_id,)).fetchone()[0]
        remaining_sessions = conn.execute("SELECT token, user_id FROM sessions ORDER BY id").fetchall()
        conn.close()

        self.assertEqual(non_admin_hash, "$2b$10$" + "n" * 53)
        self.assertNotEqual(new_admin_hash, orig_admin_hash)
        self.assertEqual(remaining_sessions, [("user-tok-1", non_admin_id)])

    def test_custom_sqlite_path_and_non_sqlite_dialect(self):
        # 1. Custom SQLite path in existing config.json.
        custom_dir = self.root / "var/lib/pufferpanel/customdb"
        custom_dir.mkdir(parents=True, exist_ok=True)
        custom_db = custom_dir / "panel.db"
        conn = sqlite3.connect(str(custom_db))
        conn.executescript(
            """
            CREATE TABLE users (id INTEGER PRIMARY KEY, username TEXT, email TEXT, password TEXT);
            CREATE TABLE permissions (id INTEGER PRIMARY KEY, user_id INTEGER, server_identifier TEXT, scopes TEXT);
            INSERT INTO users (id, username, email, password) VALUES (1, 'opadmin', 'op@example.test', '$2b$10$aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa');
            INSERT INTO permissions (user_id, server_identifier, scopes) VALUES (1, NULL, 'admin');
            """
        )
        conn.commit()
        conn.close()
        self.config_file.parent.mkdir(parents=True, exist_ok=True)
        self.config_file.write_text(
            json.dumps({
                "panel": {"database": {"dialect": "sqlite3", "url": f"file:{custom_db}?cache=shared"}},
                "web": {"host": "127.0.0.1:8466"},
            }),
            encoding="utf-8",
        )
        res1 = self.run_install(env_extra={"AF_PACKAGE_ACTION": "update"})
        self.assertEqual(res1.returncode, 0, res1.stdout + res1.stderr + self.read_install_log())
        cfg1 = json.loads(self.config_file.read_text())
        self.assertEqual(cfg1["panel"]["database"]["url"], f"file:{custom_db}?cache=shared")
        self.assertEqual(stat.S_IMODE(custom_db.stat().st_mode), 0o600)
        self.assertEqual(len(self.read_db_users(custom_db)[0]), 1)

        # 2. Non-SQLite dialect (postgresql): refused by default without AF_PUFFERPANEL_ALLOW_EXTERNAL_DB=1,
        #    accepted with root opt-in (vendor root db upgrade still disabled; unprivileged db upgrade runs),
        #    and fails closed if rotation is requested.
        cfg1["panel"]["database"] = {"dialect": "postgresql", "url": "postgres://pp:pw@127.0.0.1/pp"}
        self.config_file.write_text(json.dumps(cfg1), encoding="utf-8")
        apt_log = self.root / ".mock-state/apt_calls.jsonl"
        apt_log.unlink(missing_ok=True)
        res_pg_refused = self.run_install(env_extra={"AF_PACKAGE_ACTION": "update"})
        self.assertNotEqual(res_pg_refused.returncode, 0)
        self.assertIn("AF_PUFFERPANEL_ALLOW_EXTERNAL_DB=1", res_pg_refused.stdout + res_pg_refused.stderr + self.read_install_log())
        self.assertEqual(self.read_apt_calls(), [])

        res_pg = self.run_install(
            env_extra={"AF_PACKAGE_ACTION": "update", "AF_PUFFERPANEL_ALLOW_EXTERNAL_DB": "1"}
        )
        self.assertEqual(res_pg.returncode, 0, res_pg.stdout + res_pg.stderr + self.read_install_log())
        self.assertIn("AF_PUFFERPANEL_ALLOW_EXTERNAL_DB=1", res_pg.stderr)
        cfg_pg = json.loads(self.config_file.read_text())
        self.assertEqual(cfg_pg["panel"]["database"]["dialect"], "postgresql")

        res_pg_rot = self.run_install(
            env_extra={
                "AF_PACKAGE_ACTION": "update",
                "AF_PUFFERPANEL_ALLOW_EXTERNAL_DB": "1",
                "AF_KEEP_EXISTING_SECRETS": "0",
                "AF_FORCE_PASSWORD_ROTATION": "1",
            }
        )
        self.assertNotEqual(res_pg_rot.returncode, 0)
        self.assertIn("not local SQLite", res_pg_rot.stdout + res_pg_rot.stderr)

    def test_update_preserves_data_secrets_port_and_honors_explicit_port(self):
        res1 = self.run_install(
            env_extra={"AF_APP_PORT": "8477"},
            flags={"TEST_RELEASE_VERSION": "3.0.8"},
        )
        self.assertEqual(res1.returncode, 0, res1.stdout + res1.stderr)
        orig_cfg = json.loads(self.config_file.read_text())
        orig_cfg["customOperatorKey"] = "keep-me"
        self.config_file.write_text(json.dumps(orig_cfg, indent=2))
        orig_users, _ = self.read_db_users()

        world_file = self.root / "var/lib/pufferpanel/servers/mc/world.dat"
        world_file.parent.mkdir(parents=True, exist_ok=True)
        world_file.write_text("survival-world-data")

        res2 = self.run_install(
            env_extra={"AF_PACKAGE_ACTION": "update", "AF_KEEP_EXISTING_SECRETS": "1"},
            flags={"TEST_RELEASE_VERSION": "3.0.9"},
        )
        self.assertEqual(res2.returncode, 0, res2.stdout + res2.stderr)
        cfg2 = json.loads(self.config_file.read_text())
        self.assertEqual(cfg2["web"]["host"], "127.0.0.1:8477")
        self.assertEqual(cfg2["panel"]["sessionkey"], orig_cfg["panel"]["sessionkey"])
        self.assertEqual(cfg2["customoperatorkey"], "keep-me")
        self.assertEqual(world_file.read_text(), "survival-world-data")
        self.assertEqual(self.read_db_users()[0], orig_users)

        res3 = self.run_install(
            env_extra={"AF_PACKAGE_ACTION": "update", "AF_APP_PORT": "8488", "AF_KEEP_EXISTING_SECRETS": "1"},
            flags={"TEST_RELEASE_VERSION": "3.0.9"},
        )
        self.assertEqual(res3.returncode, 0, res3.stdout + res3.stderr)
        self.assertEqual(json.loads(self.config_file.read_text())["web"]["host"], "127.0.0.1:8488")

    def test_readiness_verifies_registration_enabled_matches_intent(self):
        res = self.run_install(flags={"TEST_WRONG_REG_ENABLED_IN_READY": True})
        self.assertNotEqual(res.returncode, 0)
        self.assertIn("did not become ready", res.stdout + res.stderr + self.read_install_log())
        self.assertFalse(self.lock_file.exists())

    def test_checksum_mismatch_and_missing_checksum_fail_closed(self):
        res1 = self.run_install(flags={"TEST_BAD_CHECKSUM": True})
        self.assertNotEqual(res1.returncode, 0)
        self.assertIn("SHA-256", res1.stdout + res1.stderr + self.read_install_log())
        self.assertNotIn("apt-get install", self.read_commands())
        self.assertFalse(self.lock_file.exists())

        res2 = self.run_install(flags={"TEST_MISSING_CHECKSUM": True})
        self.assertNotEqual(res2.returncode, 0)
        self.assertIn("Missing required SHA-256 digest", res2.stdout + res2.stderr + self.read_install_log())
        self.assertFalse(self.lock_file.exists())

    def test_remover_refuses_symlinks_mountpoints_and_nested_mounts_before_purge(self):
        res1 = self.run_install()
        self.assertEqual(res1.returncode, 0, res1.stdout + res1.stderr)
        world = self.root / "var/lib/pufferpanel/servers/mc/world.dat"
        world.parent.mkdir(parents=True, exist_ok=True)
        world.write_text("mounted-world", encoding="utf-8")

        # 1. Mountpoint directly at /var/lib/pufferpanel -> refused BEFORE apt-get purge!
        data_dir = str(self.root / "var/lib/pufferpanel")
        self._write_mountinfo(["/", data_dir])
        rem_mp = self.run_remove(env_extra={"DELETE_DATA": "true"})
        self.assertNotEqual(rem_mp.returncode, 0)
        self.assertIn("mountpoint", (rem_mp.stdout + rem_mp.stderr).lower())
        self.assertTrue(world.exists())
        self.assertIn("pufferpanel", json.loads((self.root / ".mock-state/dpkg.json").read_text()))

        # 2. Nested mountpoint beneath /var/lib/pufferpanel/servers -> refused BEFORE apt-get purge!
        self._write_mountinfo(["/", f"{data_dir}/servers"])
        rem_nested = self.run_remove(env_extra={"DELETE_DATA": "true"})
        self.assertNotEqual(rem_nested.returncode, 0)
        self.assertIn("exists beneath", rem_nested.stdout + rem_nested.stderr)
        self.assertTrue(world.exists())

        # Restore normal mountinfo.
        self._write_mountinfo(["/"])

        # 3. Symlinked purge directory (/var/log/pufferpanel -> /tmp/elsewhere) -> refused BEFORE apt-get purge!
        log_dir = self.root / "var/log/pufferpanel"
        shutil.rmtree(log_dir)
        decoy = self.root / "var/tmp/decoy"
        decoy.mkdir(parents=True, exist_ok=True)
        os.symlink(decoy, log_dir)
        rem_sym = self.run_remove(env_extra={"DELETE_DATA": "true"})
        self.assertNotEqual(rem_sym.returncode, 0)
        self.assertIn("symlinked path", rem_sym.stdout + rem_sym.stderr)
        self.assertTrue(world.exists())
        log_dir.unlink()
        log_dir.mkdir(parents=True, exist_ok=True)

        # 4. Symlinked .af-version receipt -> refused before rm -f!
        self.version_file.unlink()
        os.symlink(decoy, self.version_file)
        rem_rcpt = self.run_remove(env_extra={"DELETE_DATA": "false"})
        self.assertNotEqual(rem_rcpt.returncode, 0)
        self.assertIn("version receipt", rem_rcpt.stdout + rem_rcpt.stderr)
        self.assertTrue(self.lock_file.exists())

    def test_retained_uninstall_reinstall_and_purge_cleans_initial_creds(self):
        res1 = self.run_install(env_extra={"AF_PUFFERPANEL_EXPOSE_SFTP": "1"})
        self.assertEqual(res1.returncode, 0, res1.stdout + res1.stderr)
        self.assertTrue(self.initial_creds_file.exists())
        orig_key = json.loads(self.config_file.read_text())["panel"]["sessionkey"]
        orig_users = self.read_db_users()[0]
        world = self.root / "var/lib/pufferpanel/servers/mc/world.dat"
        world.parent.mkdir(parents=True, exist_ok=True)
        world.write_text("retained-world")

        # Ordinary uninstall retains config, DB, worlds, initial creds dir, and user.
        rem1 = self.run_remove(env_extra={"DELETE_DATA": "false"})
        self.assertEqual(rem1.returncode, 0, rem1.stdout + rem1.stderr)
        self.assertFalse(self.lock_file.exists())
        self.assertTrue(self.retained_file.exists())
        self.assertFalse(self.dropin_file.exists())
        self.assertFalse(self.version_file.exists())
        self.assertTrue(self.config_file.exists())
        self.assertTrue(self.db_file.exists())
        self.assertTrue(self.initial_creds_file.exists())
        self.assertEqual(world.read_text(), "retained-world")
        self.assertIn("[PROGRESS:0]", rem1.stdout)
        self.assertIn("[PROGRESS:100]", rem1.stdout)

        # Reinstall over retained data preserves everything.
        res2 = self.run_install(env_extra={"AF_PACKAGE_ACTION": "install"})
        self.assertEqual(res2.returncode, 0, res2.stdout + res2.stderr)
        self.assertEqual(json.loads(self.config_file.read_text())["panel"]["sessionkey"], orig_key)
        self.assertEqual(self.read_db_users()[0], orig_users)

        # Purge (DELETE_DATA=true) removes data, config, backups, initial-admin-credentials, firewall, and user.
        rem2 = self.run_remove(env_extra={"DELETE_DATA": "true"})
        self.assertEqual(rem2.returncode, 0, rem2.stdout + rem2.stderr)
        self.assertFalse(self.lock_file.exists())
        self.assertFalse(self.retained_file.exists())
        for d in (
            "var/lib/pufferpanel",
            "etc/pufferpanel",
            "var/log/pufferpanel",
            "var/www/pufferpanel",
            "var/backups/aetherflow-pufferpanel",
            "etc/aetherflow-pufferpanel",
        ):
            self.assertFalse((self.root / d).exists(), f"Expected {d} to be purged")
        self.assertNotIn("pufferpanel", json.loads((self.root / ".mock-state/dpkg.json").read_text()))
        self.assertEqual(json.loads((self.root / ".mock-state/ufw.json").read_text())["rules"], [])
        users_state = json.loads((self.root / ".mock-state/users.json").read_text())
        self.assertNotIn("pufferpanel", users_state["users"])
        self.assertNotIn("pufferpanel", users_state["groups"])

    # --- Re-audit #2 regression tests (Findings 1-12) ---

    def test_db_url_outside_data_dir_refused_before_apt(self):
        self.config_file.parent.mkdir(parents=True, exist_ok=True)
        etc_shadow = self.root / "etc/shadow"
        etc_shadow.write_text("root:*:19000:0:99999:7:::\n", encoding="utf-8")
        etc_preload = self.root / "etc/ld.so.preload"

        # Symlink inside /var/lib/pufferpanel escaping to /etc.
        escape_link = self.root / "var/lib/pufferpanel/escape"
        escape_link.parent.mkdir(parents=True, exist_ok=True)
        os.symlink(self.root / "etc", escape_link)

        bad_urls = [
            f"{etc_preload}",
            f"file:{etc_shadow}?cache=shared",
            f"file:{self.root}/var/lib/pufferpanel/../../etc/shadow",
            "relative-outside.db",
            f"file:{escape_link}/shadow",
        ]
        for bad_url in bad_urls:
            self.config_file.write_text(
                json.dumps({
                    "panel": {"database": {"dialect": "sqlite3", "url": bad_url}},
                    "web": {"host": "127.0.0.1:8466"},
                }),
                encoding="utf-8",
            )
            res = self.run_install(env_extra={"AF_PACKAGE_ACTION": "update"})
            self.assertNotEqual(res.returncode, 0, f"Expected refusal for DB URL {bad_url}")
            combined = res.stdout + res.stderr + self.read_install_log()
            self.assertTrue(
                "outside" in combined.lower() or "symlink" in combined.lower() or "refusing" in combined.lower(),
                f"Expected clear refusal reason for {bad_url}, got: {combined}",
            )
            self.assertEqual(self.read_apt_calls(), [], f"apt-get must never run for {bad_url}")
            self.assertFalse(etc_preload.exists(), f"{etc_preload} must never be created")
            self.assertFalse((self.root / "etc/shadow.0.backup").exists(), "shadow.0.backup must never be created")
            self.assertFalse(self.dropin_file.exists())

    def test_installer_db_upgrade_and_admin_seed_run_unprivileged_with_env_i(self):
        secret = "UnprivSeedSecret99!"
        res = self.run_install(
            env_extra={"AF_CONFIG_PASS": secret},
            flags={
                "TEST_SKIP_POSTINST_DB_UPGRADE": True,
                "TEST_WATCH_SECRET": secret,
            },
        )
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr + self.read_install_log())
        cmds = self.read_commands()
        self.assertTrue(
            any("runuser -u pufferpanel -- env -i" in line and "db upgrade" in line for line in cmds.splitlines()),
            f"Expected unprivileged runuser db upgrade in commands:\n{cmds}",
        )
        self.assertTrue(
            any("runuser -u pufferpanel -- env -i" in line and "python3 -I -c" in line for line in cmds.splitlines()),
            f"Expected unprivileged runuser SQLite admin seed in commands:\n{cmds}",
        )
        self.assertEqual(self.read_env_leaks(), "")
        self.assertEqual(len(self.read_db_users()[0]), 1)

    def test_planted_restore_symlink_unlinked_and_unsafe_db_or_dpkg_dist_refused(self):
        # Install clean 3.0.8 first.
        res1 = self.run_install(flags={"TEST_RELEASE_VERSION": "3.0.8"})
        self.assertEqual(res1.returncode, 0, res1.stdout + res1.stderr)

        # 1. Plant database-RESTORE.db -> root_bashrc before upgrade 3.0.8 -> 3.0.9.
        #    Installer MUST unlink the symlink before apt-get so decoy target is untouched.
        decoy_bashrc = self.root / "var/tmp/root_bashrc"
        decoy_bashrc.write_text("# pristine root bashrc\n", encoding="utf-8")
        restore_link = self.root / "var/lib/pufferpanel/database-RESTORE.db"
        if restore_link.exists() or restore_link.is_symlink():
            restore_link.unlink()
        os.symlink(decoy_bashrc, restore_link)

        res_upg = self.run_install(
            env_extra={"AF_PACKAGE_ACTION": "update"},
            flags={"TEST_RELEASE_VERSION": "3.0.9"},
        )
        self.assertEqual(res_upg.returncode, 0, res_upg.stdout + res_upg.stderr + self.read_install_log())
        self.assertEqual(decoy_bashrc.read_text(encoding="utf-8"), "# pristine root bashrc\n")
        pre_obs = json.loads((self.root / ".mock-state/preupgrade_restore_observation.json").read_text())
        self.assertFalse(pre_obs["restore_existed_before_preinst"])
        self.assertFalse(pre_obs["restore_was_symlink_before_preinst"])

        # Clear apt log to assert none of the unsafe-target cases below ever reach apt-get.
        apt_log = self.root / ".mock-state/apt_calls.jsonl"
        orig_db_bytes = self.db_file.read_bytes()

        # 2. Hardlinked database.db (nlink == 2) -> refused BEFORE apt-get.
        apt_log.unlink(missing_ok=True)
        hardlink_peer = self.root / "var/lib/pufferpanel/db-hardlink-peer"
        os.link(self.db_file, hardlink_peer)
        res_hl = self.run_install(env_extra={"AF_PACKAGE_ACTION": "update"})
        hardlink_peer.unlink()
        self.assertNotEqual(res_hl.returncode, 0)
        self.assertIn("hardlinked", (res_hl.stdout + res_hl.stderr + self.read_install_log()).lower())
        self.assertEqual(self.read_apt_calls(), [])

        # 3. Symlinked database.db (to existing file) -> refused BEFORE apt-get, target untouched.
        apt_log.unlink(missing_ok=True)
        self.db_file.unlink()
        os.symlink(decoy_bashrc, self.db_file)
        res_sym = self.run_install(env_extra={"AF_PACKAGE_ACTION": "update"})
        self.assertNotEqual(res_sym.returncode, 0)
        self.assertIn("symlink", (res_sym.stdout + res_sym.stderr + self.read_install_log()).lower())
        self.assertEqual(self.read_apt_calls(), [])
        self.assertEqual(decoy_bashrc.read_text(encoding="utf-8"), "# pristine root bashrc\n")

        # 4. Dangling symlink database.db -> refused BEFORE apt-get, target never created.
        apt_log.unlink(missing_ok=True)
        dangling_target = self.root / "var/tmp/dangling-target-should-not-exist"
        self.db_file.unlink()
        os.symlink(dangling_target, self.db_file)
        res_dang = self.run_install(env_extra={"AF_PACKAGE_ACTION": "update"})
        self.assertNotEqual(res_dang.returncode, 0)
        self.assertIn("symlink", (res_dang.stdout + res_dang.stderr + self.read_install_log()).lower())
        self.assertEqual(self.read_apt_calls(), [])
        self.assertFalse(dangling_target.exists())

        # Restore real DB for remaining sub-checks.
        self.db_file.unlink()
        self.db_file.write_bytes(orig_db_bytes)

        # 5. Symlinked database.db.0.backup -> refused BEFORE apt-get.
        apt_log.unlink(missing_ok=True)
        bak_link = self.root / "var/lib/pufferpanel/database.db.0.backup"
        os.symlink(decoy_bashrc, bak_link)
        res_bak = self.run_install(env_extra={"AF_PACKAGE_ACTION": "update"})
        bak_link.unlink()
        self.assertNotEqual(res_bak.returncode, 0)
        self.assertIn("symlink", (res_bak.stdout + res_bak.stderr + self.read_install_log()).lower())
        self.assertEqual(self.read_apt_calls(), [])

        # 6. Symlinked /etc/pufferpanel/config.json.dpkg-dist -> refused BEFORE apt-get.
        apt_log.unlink(missing_ok=True)
        dist_link = self.root / "etc/pufferpanel/config.json.dpkg-dist"
        os.symlink(decoy_bashrc, dist_link)
        res_dist = self.run_install(env_extra={"AF_PACKAGE_ACTION": "update"})
        dist_link.unlink()
        self.assertNotEqual(res_dist.returncode, 0)
        self.assertIn("symlink", (res_dist.stdout + res_dist.stderr + self.read_install_log()).lower())
        self.assertEqual(self.read_apt_calls(), [])

        # 7. Corrupt SQLite DB (sqlite3.DatabaseError) -> preflight FAILS CLOSED instead of "no users".
        apt_log.unlink(missing_ok=True)
        self.db_file.write_bytes(b"NOT A VALID SQLITE DATABASE FILE AT ALL" * 8)
        res_corrupt = self.run_install(env_extra={"AF_PACKAGE_ACTION": "update"})
        self.assertNotEqual(res_corrupt.returncode, 0)
        combined_corrupt = res_corrupt.stdout + res_corrupt.stderr + self.read_install_log()
        self.assertIn("corrupt or unreadable", combined_corrupt)
        self.assertEqual(self.read_apt_calls(), [])

    def test_sftp_firewall_requires_sftp_listener_ownership(self):
        # 1. Foreign process owns the SFTP port when AF_PUFFERPANEL_EXPOSE_SFTP=1 -> fail closed & rollback.
        res_foreign = self.run_install(
            env_extra={"AF_PUFFERPANEL_EXPOSE_SFTP": "1", "AF_PUFFERPANEL_SFTP_PORT": "5658"},
            flags={"TEST_FOREIGN_SFTP_LISTENER": True},
        )
        self.assertNotEqual(res_foreign.returncode, 0)
        combined = res_foreign.stdout + res_foreign.stderr + self.read_install_log()
        self.assertIn("SFTP", combined)
        self.assertIn("not exclusively owned", combined)
        self.assertFalse(self.lock_file.exists())
        ufw_path = self.root / ".mock-state/ufw.json"
        ufw = json.loads(ufw_path.read_text()) if ufw_path.exists() else {"rules": []}
        self.assertEqual(ufw["rules"], [])

        # 2. SFTP bind failure (no listener on SFTP port at all) -> fail closed & rollback.
        res_unbind = self.run_install(
            env_extra={"AF_PUFFERPANEL_EXPOSE_SFTP": "1", "AF_PUFFERPANEL_SFTP_PORT": "5658"},
            flags={"TEST_SFTP_BIND_FAILED": True},
        )
        self.assertNotEqual(res_unbind.returncode, 0)
        combined2 = res_unbind.stdout + res_unbind.stderr + self.read_install_log()
        self.assertIn("SFTP", combined2)
        self.assertFalse(self.lock_file.exists())
        ufw = json.loads(ufw_path.read_text()) if ufw_path.exists() else {"rules": []}
        self.assertEqual(ufw["rules"], [])

    def test_lan_bind_install_update_and_localhost_curl_mapping(self):
        # 1. LAN bind install (192.168.1.10 -> 0A01A8C0 in fake /proc/net/tcp) succeeds.
        res1 = self.run_install(
            env_extra={"AF_BIND_ADDRESS": "192.168.1.10", "AF_APP_PORT": "8466"},
            flags={"TEST_RELEASE_VERSION": "3.0.8"},
        )
        self.assertEqual(res1.returncode, 0, res1.stdout + res1.stderr + self.read_install_log())
        cfg1 = json.loads(self.config_file.read_text())
        self.assertEqual(cfg1["web"]["host"], "192.168.1.10:8466")
        self.assertTrue(self.lock_file.exists())

        # 2. Subsequent update without AF_BIND_ADDRESS preserves 192.168.1.10 and succeeds.
        res2 = self.run_install(
            env_extra={"AF_PACKAGE_ACTION": "update"},
            flags={"TEST_RELEASE_VERSION": "3.0.9"},
        )
        self.assertEqual(res2.returncode, 0, res2.stdout + res2.stderr + self.read_install_log())
        cfg2 = json.loads(self.config_file.read_text())
        self.assertEqual(cfg2["web"]["host"], "192.168.1.10:8466")

        # 3. AF_BIND_ADDRESS=localhost maps curl readiness probe to 127.0.0.1 (never 'localhost').
        ready_urls = self.root / ".mock-state/ready_urls.log"
        ready_urls.unlink(missing_ok=True)
        res3 = self.run_install(
            env_extra={"AF_PACKAGE_ACTION": "update", "AF_BIND_ADDRESS": "localhost"},
            flags={"TEST_RELEASE_VERSION": "3.0.9"},
        )
        self.assertEqual(res3.returncode, 0, res3.stdout + res3.stderr + self.read_install_log())
        urls = ready_urls.read_text(encoding="utf-8").splitlines()
        self.assertTrue(urls)
        self.assertTrue(all("http://127.0.0.1:8466/api/config" == u for u in urls), urls)

    def test_proc_scan_x_y_z_127_tcp6_and_malformed_lines(self):
        # 1. Foreign listener on 10.0.0.127:8466 (7F00000A) is NOT loopback:
        #    MUST be refused when binding 10.0.0.127, and MUST NOT falsely block 127.0.0.1!
        self._inject_foreign_listener(8466, addr="10.0.0.127")
        res_10 = self.run_install(
            env_extra={"AF_BIND_ADDRESS": "10.0.0.127", "AF_APP_PORT": "8466"},
            flags={"TEST_FOREIGN_LISTENER_PORT": 8466, "TEST_FOREIGN_LISTENER_ADDR": "10.0.0.127"},
        )
        self.assertNotEqual(res_10.returncode, 0)
        self.assertIn("foreign process is already listening", res_10.stdout + res_10.stderr)
        self.assertEqual(self.read_apt_calls(), [])

        res_loop = self.run_install(
            env_extra={"AF_BIND_ADDRESS": "127.0.0.1", "AF_APP_PORT": "8466"},
            flags={"TEST_FOREIGN_LISTENER_PORT": 8466, "TEST_FOREIGN_LISTENER_ADDR": "10.0.0.127"},
        )
        self.assertEqual(res_loop.returncode, 0, res_loop.stdout + res_loop.stderr + self.read_install_log())

        # Clean up service so next checks run against stopped service.
        rem = self.run_remove(env_extra={"DELETE_DATA": "true"})
        self.assertEqual(rem.returncode, 0, rem.stdout + rem.stderr)

        # 2. Foreign listener in /proc/net/tcp6 on [::]:8466 -> refused.
        (self.proc_root / "net/tcp").write_text(TCP_HEADER, encoding="utf-8")
        self._inject_foreign_listener(8466, addr="::")
        res_v6 = self.run_install(env_extra={"AF_BIND_ADDRESS": "127.0.0.1", "AF_APP_PORT": "8466"})
        self.assertNotEqual(res_v6.returncode, 0)
        self.assertIn("foreign process is already listening", res_v6.stdout + res_v6.stderr)

        # 3. Malformed line in /proc/net/tcp -> MUST fail closed (never ignore parse error).
        (self.proc_root / "net/tcp6").write_text(TCP_HEADER, encoding="utf-8")
        (self.proc_root / "net/tcp").write_text(TCP_HEADER + "   0: GARBAGE_HEX_LINE\n", encoding="utf-8")
        res_bad = self.run_install(env_extra={"AF_BIND_ADDRESS": "127.0.0.1", "AF_APP_PORT": "8466"})
        self.assertNotEqual(res_bad.returncode, 0)
        self.assertIn("failed to parse listening sockets", res_bad.stdout + res_bad.stderr + self.read_install_log())

    def test_custom_game_data_paths_outside_data_dir_refused(self):
        self.config_file.parent.mkdir(parents=True, exist_ok=True)
        cases = [
            {"daemon": {"data": {"servers": "/srv/games"}}},
            {"daemon": {"data": {"backups": {"folder": "/mnt/backups"}}}},
            {"daemon": {"data": {"binaries": "/opt/pp-bins"}}},
            {"daemon": {"data": {"cache": "/tmp/pp-cache"}}},
            {"daemon": {"data": {"root": "/srv/pufferpanel"}}},
        ]
        for cfg_obj in cases:
            cfg_obj["web"] = {"host": "127.0.0.1:8466"}
            self.config_file.write_text(json.dumps(cfg_obj), encoding="utf-8")
            res = self.run_install(env_extra={"AF_PACKAGE_ACTION": "update"})
            self.assertNotEqual(res.returncode, 0, f"Expected refusal for {cfg_obj}")
            combined = res.stdout + res.stderr + self.read_install_log()
            self.assertIn("ProtectSystem=strict", combined)
            self.assertEqual(self.read_apt_calls(), [])

    def test_cookies_secure_and_master_url_tied_to_actual_tls_state(self):
        # 1. BASE_DOMAIN set, NO TLS -> cookies.secure NOT forced True, masterUrl uses http://.
        res_plain = self.run_install(env_extra={"AETHERFLOW_BASE_DOMAIN": "example.test"})
        self.assertEqual(res_plain.returncode, 0, res_plain.stdout + res_plain.stderr + self.read_install_log())
        cfg_plain = json.loads(self.config_file.read_text())
        self.assertNotEqual(cfg_plain.get("panel", {}).get("web", {}).get("cookies", {}).get("secure"), True)
        self.assertEqual(cfg_plain["panel"]["settings"]["masterurl"], "http://pufferpanel.example.test")

        # 2. AetherFlow app_ingress_configs SQLite row with external_access_enabled=1, tls_enabled=1 ->
        #    cookies.secure=True and masterUrl uses https://.
        rem = self.run_remove(env_extra={"DELETE_DATA": "true"})
        self.assertEqual(rem.returncode, 0, rem.stdout + rem.stderr)
        af_db = self.root / "var/lib/aetherflow/aetherflow.sqlite"
        conn = sqlite3.connect(str(af_db))
        conn.execute(
            "CREATE TABLE app_ingress_configs ("
            "app_name TEXT PRIMARY KEY, public_domain TEXT, external_access_enabled INTEGER, "
            "listen_port INTEGER, tls_enabled INTEGER)"
        )
        conn.execute(
            "INSERT INTO app_ingress_configs VALUES ('pufferpanel', 'panel.example.test', 1, 8466, 1)"
        )
        conn.commit()
        conn.close()

        res_tls_db = self.run_install(
            env_extra={"AETHERFLOW_BASE_DOMAIN": "example.test", "AF_DB_PATH": str(af_db)}
        )
        self.assertEqual(res_tls_db.returncode, 0, res_tls_db.stdout + res_tls_db.stderr + self.read_install_log())
        cfg_tls_db = json.loads(self.config_file.read_text())
        self.assertIs(cfg_tls_db["panel"]["web"]["cookies"]["secure"], True)
        self.assertEqual(cfg_tls_db["panel"]["settings"]["masterurl"], "https://panel.example.test")

        # 3. Apache vhost with SSLEngine on (no SQLite DB) -> cookies.secure=True and https:// masterUrl.
        rem2 = self.run_remove(env_extra={"DELETE_DATA": "true"})
        self.assertEqual(rem2.returncode, 0, rem2.stdout + rem2.stderr)
        af_db.unlink()
        vhost = self.root / "etc/apache2/sites-available/pufferpanel.conf"
        vhost.parent.mkdir(parents=True, exist_ok=True)
        vhost.write_text("<VirtualHost *:443>\n    SSLEngine on\n</VirtualHost>\n", encoding="utf-8")
        res_tls_vhost = self.run_install(env_extra={"AETHERFLOW_BASE_DOMAIN": "example.test"})
        self.assertEqual(res_tls_vhost.returncode, 0, res_tls_vhost.stdout + res_tls_vhost.stderr)
        cfg_tls_vhost = json.loads(self.config_file.read_text())
        self.assertIs(cfg_tls_vhost["panel"]["web"]["cookies"]["secure"], True)
        self.assertEqual(cfg_tls_vhost["panel"]["settings"]["masterurl"], "https://pufferpanel.example.test")

    def test_tampered_legacy_version_receipt_cannot_block_updates(self):
        res1 = self.run_install(flags={"TEST_RELEASE_VERSION": "3.0.8"})
        self.assertEqual(res1.returncode, 0, res1.stdout + res1.stderr)
        # Game server running as pufferpanel writes 99.0 to /var/lib/pufferpanel/.af-version!
        self.legacy_version_file.write_text("99.0\n", encoding="utf-8")

        res2 = self.run_install(
            env_extra={"AF_PACKAGE_ACTION": "update"},
            flags={"TEST_RELEASE_VERSION": "3.0.9"},
        )
        self.assertEqual(res2.returncode, 0, res2.stdout + res2.stderr + self.read_install_log())
        self.assertEqual(self.version_file.read_text().strip(), "3.0.9")

    def test_first_managed_update_fetches_installed_deb_or_refuses_without_override(self):
        # Install 3.0.8, then remove rollback cache to simulate a pre-existing vendor install.
        res1 = self.run_install(flags={"TEST_RELEASE_VERSION": "3.0.8"})
        self.assertEqual(res1.returncode, 0, res1.stdout + res1.stderr)
        self.deb_backup.unlink()
        self.deb_backup_meta.unlink()

        # 1. When 3.0.8 IS unavailable on GitHub and AF_PUFFERPANEL_ALLOW_NO_ROLLBACK is NOT set:
        #    update MUST be refused BEFORE stopping service or calling apt-get.
        apt_log = self.root / ".mock-state/apt_calls.jsonl"
        apt_log.unlink(missing_ok=True)
        res_refused = self.run_install(
            env_extra={"AF_PACKAGE_ACTION": "update"},
            flags={"TEST_RELEASE_VERSION": "3.0.9", "TEST_UNAVAILABLE_VERSIONS": ["3.0.8"]},
        )
        self.assertNotEqual(res_refused.returncode, 0)
        self.assertIn("AF_PUFFERPANEL_ALLOW_NO_ROLLBACK=1", res_refused.stdout + res_refused.stderr + self.read_install_log())
        self.assertEqual(self.read_apt_calls(), [])
        svc = json.loads((self.root / ".mock-state/service.json").read_text())
        self.assertTrue(svc["active"], "Service must remain active when preflight refuses update")

        # 2. When 3.0.8 IS available on GitHub: installer fetches digest-verified 3.0.8 into rollback
        #    cache BEFORE mutating, so a failed 3.0.9 upgrade automatically rolls back to 3.0.8!
        res_autofetch = self.run_install(
            env_extra={"AF_PACKAGE_ACTION": "update"},
            flags={"TEST_RELEASE_VERSION": "3.0.9", "TEST_FAIL_READY": True},
        )
        self.assertNotEqual(res_autofetch.returncode, 0)
        self.assertIn("did not become ready", res_autofetch.stdout + res_autofetch.stderr + self.read_install_log())
        self.assertTrue(self.deb_backup.exists())
        dpkg = json.loads((self.root / ".mock-state/dpkg.json").read_text())
        self.assertEqual(dpkg["pufferpanel"]["version"], "3.0.8")
        svc_after = json.loads((self.root / ".mock-state/service.json").read_text())
        self.assertTrue(svc_after["active"])

    def test_vendor_db_backups_pruned_to_newest_two(self):
        res1 = self.run_install(flags={"TEST_RELEASE_VERSION": "3.0.8"})
        self.assertEqual(res1.returncode, 0, res1.stdout + res1.stderr)
        data_dir = self.root / "var/lib/pufferpanel"
        for n in range(4):
            p = data_dir / f"database.db.{n}.backup"
            p.write_bytes(b"backup-data-" + str(n).encode())
            p.chmod(0o644)

        res2 = self.run_install(
            env_extra={"AF_PACKAGE_ACTION": "update"},
            flags={"TEST_RELEASE_VERSION": "3.0.9", "TEST_EMIT_VENDOR_DB_BACKUP": True},
        )
        self.assertEqual(res2.returncode, 0, res2.stdout + res2.stderr + self.read_install_log())
        remaining = sorted(p.name for p in data_dir.glob("database.db.*.backup"))
        self.assertEqual(len(remaining), 2, f"Expected newest 2 backups, found: {remaining}")
        for name in remaining:
            self.assertEqual(stat.S_IMODE((data_dir / name).stat().st_mode), 0o600)

    def test_remover_mountinfo_octal_escapes_refused(self):
        res1 = self.run_install()
        self.assertEqual(res1.returncode, 0, res1.stdout + res1.stderr)
        data_dir = str(self.root / "var/lib/pufferpanel")

        # 1. Space encoded as \040 in mountinfo -> detected and refused before purge.
        self._write_mountinfo(["/", f"{data_dir}/servers/my\\040world"])
        rem_sp = self.run_remove(env_extra={"DELETE_DATA": "true"})
        self.assertNotEqual(rem_sp.returncode, 0)
        self.assertIn("exists beneath", rem_sp.stdout + rem_sp.stderr)
        self.assertIn("my world", rem_sp.stdout + rem_sp.stderr)

        # 2. Backslash encoded as \134 (and literal \134040) -> detected and refused before purge.
        self._write_mountinfo(["/", f"{data_dir}/servers/back\\134slash"])
        rem_bs = self.run_remove(env_extra={"DELETE_DATA": "true"})
        self.assertNotEqual(rem_bs.returncode, 0)
        self.assertIn("exists beneath", rem_bs.stdout + rem_bs.stderr)
        self.assertIn("back\\slash", rem_bs.stdout + rem_bs.stderr)

        self._write_mountinfo(["/", f"{data_dir}/servers/lit\\134040name"])
        rem_lit = self.run_remove(env_extra={"DELETE_DATA": "true"})
        self.assertNotEqual(rem_lit.returncode, 0)
        self.assertIn("lit\\040name", rem_lit.stdout + rem_lit.stderr)

    # --- Re-audit #3 regression tests (Findings 1-10) ---

    def test_case_folded_keys_collision_and_size_cap_fail_closed(self):
        self.config_file.parent.mkdir(parents=True, exist_ok=True)
        etc_shadow = self.root / "etc/shadow"
        etc_shadow.write_text("root:*:19000:0:99999:7:::\n", encoding="utf-8")
        apt_log = self.root / ".mock-state/apt_calls.jsonl"

        # 1. Uppercase-only bypass: {"PANEL": {"DATABASE": {"URL": "/etc/shadow"}}} -> caught and refused before apt.
        apt_log.unlink(missing_ok=True)
        self.config_file.write_text(
            json.dumps({
                "PANEL": {"DATABASE": {"DIALECT": "sqlite3", "URL": f"file:{etc_shadow}"}},
                "WEB": {"HOST": "127.0.0.1:8466"},
            }),
            encoding="utf-8",
        )
        res_upper = self.run_install(env_extra={"AF_PACKAGE_ACTION": "update"})
        self.assertNotEqual(res_upper.returncode, 0)
        self.assertIn("outside", (res_upper.stdout + res_upper.stderr + self.read_install_log()).lower())
        self.assertEqual(self.read_apt_calls(), [])

        # 2. Top-level case collision ("panel" + "PANEL") -> refused before apt.
        apt_log.unlink(missing_ok=True)
        self.config_file.write_text(
            json.dumps({
                "panel": {"database": {"dialect": "sqlite3", "url": f"file:{self.db_file}"}},
                "PANEL": {"database": {"dialect": "sqlite3", "url": f"file:{etc_shadow}"}},
                "web": {"host": "127.0.0.1:8466"},
            }),
            encoding="utf-8",
        )
        res_col1 = self.run_install(env_extra={"AF_PACKAGE_ACTION": "update"})
        self.assertNotEqual(res_col1.returncode, 0)
        self.assertIn("case-colliding", (res_col1.stdout + res_col1.stderr + self.read_install_log()).lower())
        self.assertEqual(self.read_apt_calls(), [])

        # 3. Nested case collision ("url" + "URL") -> refused before apt.
        apt_log.unlink(missing_ok=True)
        self.config_file.write_text(
            '{"panel":{"database":{"dialect":"sqlite3","url":"file:' + str(self.db_file)
            + '","URL":"file:' + str(etc_shadow) + '"}},"web":{"host":"127.0.0.1:8466"}}',
            encoding="utf-8",
        )
        res_col2 = self.run_install(env_extra={"AF_PACKAGE_ACTION": "update"})
        self.assertNotEqual(res_col2.returncode, 0)
        self.assertIn("case-colliding", (res_col2.stdout + res_col2.stderr + self.read_install_log()).lower())
        self.assertEqual(self.read_apt_calls(), [])

        # 4. Oversized config.json (> 1 MiB) -> refused before apt.
        apt_log.unlink(missing_ok=True)
        self.config_file.write_text(
            '{"web":{"host":"127.0.0.1:8466"},"pad":"' + ("x" * (1048576 + 1024)) + '"}',
            encoding="utf-8",
        )
        res_big = self.run_install(env_extra={"AF_PACKAGE_ACTION": "update"})
        self.assertNotEqual(res_big.returncode, 0)
        self.assertIn("maximum allowed size", (res_big.stdout + res_big.stderr + self.read_install_log()).lower())
        self.assertEqual(self.read_apt_calls(), [])

    def test_non_sqlite_mysql_attack_refused_and_vendor_root_db_upgrade_always_disabled(self):
        # 1. Attacker injects mysql allowAllFiles=true DSN into config.json -> refused without root opt-in.
        self.config_file.parent.mkdir(parents=True, exist_ok=True)
        self.config_file.write_text(
            json.dumps({
                "panel": {
                    "database": {
                        "dialect": "mysql",
                        "url": "evil:pw@tcp(127.0.0.1:3306)/puffer?allowAllFiles=true",
                    }
                },
                "web": {"host": "127.0.0.1:8466"},
            }),
            encoding="utf-8",
        )
        res_refused = self.run_install(env_extra={"AF_PACKAGE_ACTION": "update"})
        self.assertNotEqual(res_refused.returncode, 0)
        self.assertIn("AF_PUFFERPANEL_ALLOW_EXTERNAL_DB=1", res_refused.stdout + res_refused.stderr + self.read_install_log())
        self.assertEqual(self.read_apt_calls(), [])

        # 2. Fresh SQLite install + update over non-empty DB:
        #    EVERY apt-get install passes PUFFER_PANEL_ENABLE=false & PUFFER_DAEMON_DATA_ROOT,
        #    vendor postinst NEVER runs db upgrade, and our unprivileged runuser db upgrade ALWAYS runs!
        self.config_file.unlink()
        res1 = self.run_install(flags={"TEST_RELEASE_VERSION": "3.0.8"})
        self.assertEqual(res1.returncode, 0, res1.stdout + res1.stderr + self.read_install_log())
        self.assertGreater(self.db_file.stat().st_size, 0)
        upg_count_1 = len(self.read_db_upgrade_calls())
        self.assertEqual(upg_count_1, 1)

        res2 = self.run_install(
            env_extra={"AF_PACKAGE_ACTION": "update"},
            flags={"TEST_RELEASE_VERSION": "3.0.9"},
        )
        self.assertEqual(res2.returncode, 0, res2.stdout + res2.stderr + self.read_install_log())
        upg_calls = self.read_db_upgrade_calls()
        self.assertEqual(len(upg_calls), 2, "Unprivileged db upgrade must run on updates over non-empty DB too")
        for call in upg_calls:
            self.assertIsNone(call["puffer_panel_enable"])
        install_apts = [r for r in self.read_apt_call_records() if "install" in r["args"]]
        self.assertTrue(install_apts)
        for rec in install_apts:
            self.assertEqual(rec["puffer_panel_enable"], "false", f"Missing PUFFER_PANEL_ENABLE=false on {rec}")
            self.assertEqual(rec["puffer_daemon_data_root"], str(self.root / "var/lib/pufferpanel"))
        obs = json.loads((self.root / ".mock-state/pre_apt_observation.json").read_text())
        self.assertFalse(obs["postinst_db_upgrade_ran"])

    def test_process_sweep_nologin_cron_at_ssh_and_killmode(self):
        # 1. Install baseline 3.0.8.
        res1 = self.run_install(flags={"TEST_RELEASE_VERSION": "3.0.8"})
        self.assertEqual(res1.returncode, 0, res1.stdout + res1.stderr + self.read_install_log())

        # 2. Plant /var/lib/pufferpanel/.ssh -> refused BEFORE apt-get and NOT deleted!
        ssh_dir = self.root / "var/lib/pufferpanel/.ssh"
        ssh_dir.mkdir(parents=True, exist_ok=True)
        auth_keys = ssh_dir / "authorized_keys"
        auth_keys.write_text("ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAItest\n", encoding="utf-8")
        apt_log = self.root / ".mock-state/apt_calls.jsonl"
        apt_log.unlink(missing_ok=True)
        res_ssh = self.run_install(env_extra={"AF_PACKAGE_ACTION": "update"})
        self.assertNotEqual(res_ssh.returncode, 0)
        self.assertIn(".ssh", res_ssh.stdout + res_ssh.stderr + self.read_install_log())
        self.assertEqual(self.read_apt_calls(), [])
        self.assertTrue(auth_keys.exists(), "Operator .ssh directory must never be deleted silently")
        shutil.rmtree(ssh_dir)

        # 3. Adopted account with /bin/bash + crontab + at job + surviving real test-owned child process:
        #    update must lock shell to /usr/sbin/nologin, remove crontab & at job with print_warn,
        #    and pidfd-SIGKILL the surviving pufferpanel process!
        users_path = self.root / ".mock-state/users.json"
        users_data = json.loads(users_path.read_text())
        users_data.setdefault("shells", {})["pufferpanel"] = "/bin/bash"
        users_path.write_text(json.dumps(users_data), encoding="utf-8")
        (self.root / ".mock-state/crontabs.json").write_text(
            json.dumps({"pufferpanel": "* * * * * /bin/true\n"}),
            encoding="utf-8",
        )
        (self.root / ".mock-state/atjobs.json").write_text(
            json.dumps([
                {"id": 42, "user": "pufferpanel"},
                {"id": 99, "user": "root"},
            ]),
            encoding="utf-8",
        )

        # Spawn a real disposable child process owned by this test and wire a reaper thread
        # to remove its fake /proc/<pid> entry the instant SIGKILL terminates it.
        rogue = subprocess.Popen([sys.executable, "-c", "import time; time.sleep(60)"])
        self.addCleanup(lambda: (rogue.kill(), rogue.wait()) if rogue.poll() is None else None)
        rogue_proc_dir = self.proc_root / str(rogue.pid)
        rogue_proc_dir.mkdir(parents=True, exist_ok=True)
        (rogue_proc_dir / "status").write_text(
            f"Name:\trogue-srv\nState:\tS (sleeping)\nPid:\t{rogue.pid}\nUid:\t999\t999\t999\t999\nGid:\t999\t999\t999\t999\n",
            encoding="utf-8",
        )

        def _reap_rogue():
            rogue.wait()
            shutil.rmtree(rogue_proc_dir, ignore_errors=True)

        reaper = threading.Thread(target=_reap_rogue, daemon=True)
        reaper.start()

        res_upg = self.run_install(
            env_extra={"AF_PACKAGE_ACTION": "update"},
            flags={"TEST_RELEASE_VERSION": "3.0.9"},
        )
        reaper.join(timeout=5)
        self.assertEqual(res_upg.returncode, 0, res_upg.stdout + res_upg.stderr + self.read_install_log())
        self.assertIsNotNone(rogue.poll(), "Surviving pufferpanel process must be SIGKILLed via pidfd")
        self.assertEqual(json.loads(users_path.read_text())["shells"]["pufferpanel"], "/usr/sbin/nologin")
        self.assertEqual(json.loads((self.root / ".mock-state/crontabs.json").read_text()), {})
        self.assertEqual(json.loads((self.root / ".mock-state/atjobs.json").read_text()), [{"id": 99, "user": "root"}])
        self.assertIn("crontab", res_upg.stderr.lower())
        self.assertIn("at job", res_upg.stderr.lower())

        # 4. Unkillable/persisting process entry in /proc/<pid>/status -> FAIL CLOSED before apt-get!
        apt_log.unlink(missing_ok=True)
        stubborn = subprocess.Popen([sys.executable, "-c", "import time; time.sleep(60)"])
        self.addCleanup(lambda: (stubborn.kill(), stubborn.wait()) if stubborn.poll() is None else None)
        stubborn_dir = self.proc_root / str(stubborn.pid)
        stubborn_dir.mkdir(parents=True, exist_ok=True)
        # Keep the fake status entry on disk without a reaper to simulate an unkillable D-state survivor.
        (stubborn_dir / "status").write_text(
            f"Name:\tstubborn\nState:\tD (disk sleep)\nPid:\t{stubborn.pid}\nUid:\t1000\t1000\t1000\t1000\nGid:\t1000\t999\t1000\t1000\n",
            encoding="utf-8",
        )
        res_surv = self.run_install(env_extra={"AF_PACKAGE_ACTION": "update"})
        shutil.rmtree(stubborn_dir, ignore_errors=True)
        if stubborn.poll() is None:
            stubborn.kill()
        stubborn.wait()
        self.assertNotEqual(res_surv.returncode, 0)
        self.assertIn("surviving pufferpanel process", (res_surv.stdout + res_surv.stderr + self.read_install_log()).lower())
        deb_apts = [c for c in self.read_apt_calls() if any(a.endswith(".deb") for a in c)]
        self.assertEqual(deb_apts, [])

        # 5. Conflicting drop-in overriding KillMode=process -> FAIL CLOSED and rollback!
        res_km = self.run_install(
            env_extra={"AF_PACKAGE_ACTION": "update"},
            flags={"TEST_RELEASE_VERSION": "3.0.9", "TEST_KILL_MODE": "process"},
        )
        self.assertNotEqual(res_km.returncode, 0)
        self.assertIn("KillMode=control-group", res_km.stdout + res_km.stderr + self.read_install_log())

    def test_preflight_db_probe_runs_unprivileged_as_pufferpanel(self):
        res1 = self.run_install(flags={"TEST_RELEASE_VERSION": "3.0.8"})
        self.assertEqual(res1.returncode, 0, res1.stdout + res1.stderr)
        cmd_log = self.root / "commands.log"
        cmd_log.unlink(missing_ok=True)

        # On update with existing pufferpanel user, preflight_db_has_users must invoke runuser -u pufferpanel -- env -i python3 -I.
        res2 = self.run_install(
            env_extra={"AF_PACKAGE_ACTION": "update"},
            flags={"TEST_RELEASE_VERSION": "3.0.9"},
        )
        self.assertEqual(res2.returncode, 0, res2.stdout + res2.stderr + self.read_install_log())
        cmds = self.read_commands().splitlines()
        self.assertTrue(
            any("runuser -u pufferpanel -- env -i" in line and "python3 -I -c" in line and "sqlite3" in line for line in cmds),
            "Expected unprivileged preflight_db_has_users via runuser in commands:\n" + "\n".join(cmds),
        )

    def test_kernel_link_protections_required_before_apt(self):
        # 1. fs.protected_hardlinks=0 -> fail closed before apt-get.
        (self.proc_root / "sys/fs/protected_hardlinks").write_text("0\n", encoding="utf-8")
        res_hl = self.run_install()
        self.assertNotEqual(res_hl.returncode, 0)
        self.assertIn("protected_hardlinks", res_hl.stdout + res_hl.stderr + self.read_install_log())
        self.assertEqual(self.read_apt_calls(), [])
        (self.proc_root / "sys/fs/protected_hardlinks").write_text("1\n", encoding="utf-8")

        # 2. fs.protected_symlinks=0 -> fail closed before apt-get.
        (self.proc_root / "sys/fs/protected_symlinks").write_text("0\n", encoding="utf-8")
        res_sl = self.run_install()
        self.assertNotEqual(res_sl.returncode, 0)
        self.assertIn("protected_symlinks", res_sl.stdout + res_sl.stderr + self.read_install_log())
        self.assertEqual(self.read_apt_calls(), [])
        (self.proc_root / "sys/fs/protected_symlinks").write_text("1\n", encoding="utf-8")

    def test_viper_lowercase_config_preserved_on_update(self):
        res1 = self.run_install(flags={"TEST_RELEASE_VERSION": "3.0.8"})
        self.assertEqual(res1.returncode, 0, res1.stdout + res1.stderr)

        # Simulate Viper's viper.WriteConfig() rewriting config.json with all-lowercase keys
        # and operator-configured registrationenabled, masterurl, sessionkey, trustedproxies.
        custom_session = "f" * 64
        viper_cfg = {
            "logs": str(self.root / "var/log/pufferpanel"),
            "panel": {
                "database": {"dialect": "sqlite3", "url": f"file:{self.db_file}?cache=shared"},
                "registrationenabled": True,
                "sessionkey": custom_session,
                "settings": {"masterurl": "https://games.custom.example"},
                "web": {"files": str(self.root / "var/www/pufferpanel")},
            },
            "daemon": {
                "auth": {"url": "http://127.0.0.1:8466"},
                "data": {"root": str(self.root / "var/lib/pufferpanel")},
                "sftp": {"host": "127.0.0.1:5657"},
            },
            "security": {"trustedproxies": ["127.0.0.1", "10.0.0.5"]},
            "web": {"host": "127.0.0.1:8466"},
        }
        self.config_file.write_text(json.dumps(viper_cfg, indent=2), encoding="utf-8")

        res2 = self.run_install(
            env_extra={"AF_PACKAGE_ACTION": "update", "AETHERFLOW_BASE_DOMAIN": "example.test"},
            flags={"TEST_RELEASE_VERSION": "3.0.9"},
        )
        self.assertEqual(res2.returncode, 0, res2.stdout + res2.stderr + self.read_install_log())
        cfg2 = json.loads(self.config_file.read_text())
        self.assertIs(cfg2["panel"]["registrationenabled"], True)
        self.assertEqual(cfg2["panel"]["settings"]["masterurl"], "https://games.custom.example")
        self.assertEqual(cfg2["panel"]["sessionkey"], custom_session)
        self.assertEqual(cfg2["security"]["trustedproxies"], ["127.0.0.1", "10.0.0.5"])

    def test_tls_toggled_after_install_updates_cookies_and_managed_masterurl_only(self):
        # 1. Fresh plain-HTTP install with BASE_DOMAIN=example.test.
        res1 = self.run_install(
            env_extra={"AETHERFLOW_BASE_DOMAIN": "example.test"},
            flags={"TEST_RELEASE_VERSION": "3.0.8"},
        )
        self.assertEqual(res1.returncode, 0, res1.stdout + res1.stderr)
        cfg1 = json.loads(self.config_file.read_text())
        self.assertEqual(cfg1["panel"]["settings"]["masterurl"], "http://pufferpanel.example.test")
        self.assertNotEqual(cfg1.get("panel", {}).get("web", {}).get("cookies", {}).get("secure"), True)

        # 2. Enable TLS after install (Apache SSLEngine on) and run update ->
        #    cookies.secure becomes True AND installer-managed masterurl flips to https://!
        vhost = self.root / "etc/apache2/sites-available/pufferpanel.conf"
        vhost.parent.mkdir(parents=True, exist_ok=True)
        vhost.write_text("<VirtualHost *:443>\n    SSLEngine on\n</VirtualHost>\n", encoding="utf-8")
        res2 = self.run_install(
            env_extra={"AF_PACKAGE_ACTION": "update", "AETHERFLOW_BASE_DOMAIN": "example.test"},
            flags={"TEST_RELEASE_VERSION": "3.0.9"},
        )
        self.assertEqual(res2.returncode, 0, res2.stdout + res2.stderr + self.read_install_log())
        cfg2 = json.loads(self.config_file.read_text())
        self.assertIs(cfg2["panel"]["web"]["cookies"]["secure"], True)
        self.assertEqual(cfg2["panel"]["settings"]["masterurl"], "https://pufferpanel.example.test")

        # 3. Operator sets a custom masterurl; toggling TLS OFF then ON updates cookies.secure
        #    but MUST NOT overwrite the operator's custom masterurl!
        cfg2["panel"]["settings"]["masterurl"] = "http://operator.custom.example"
        self.config_file.write_text(json.dumps(cfg2, indent=2), encoding="utf-8")
        vhost.unlink()
        res3 = self.run_install(
            env_extra={"AF_PACKAGE_ACTION": "update", "AETHERFLOW_BASE_DOMAIN": "example.test"},
            flags={"TEST_RELEASE_VERSION": "3.0.9"},
        )
        self.assertEqual(res3.returncode, 0, res3.stdout + res3.stderr)
        cfg3 = json.loads(self.config_file.read_text())
        self.assertIs(cfg3["panel"]["web"]["cookies"]["secure"], False)
        self.assertEqual(cfg3["panel"]["settings"]["masterurl"], "http://operator.custom.example")

    def test_rotation_refuses_sqlite_triggers_and_child_output_isolated_from_logfile(self):
        # 1. Install with noisy child output (ANSI escapes + >64 KiB) and verify child never gets $LOGFILE FD.
        res1 = self.run_install(flags={"TEST_CHILD_NOISY_OUTPUT": True})
        self.assertEqual(res1.returncode, 0, res1.stdout + res1.stderr + self.read_install_log())
        upg_calls = self.read_db_upgrade_calls()
        self.assertEqual(len(upg_calls), 1)
        self.assertNotIn("install-pufferpanel.log", upg_calls[0]["fd1"])
        self.assertNotIn("install-pufferpanel.log", upg_calls[0]["fd2"])
        log_text = self.read_install_log()
        self.assertNotIn("\x1b[31m", log_text, "ANSI control characters from pufferpanel child must be stripped")

        # 2. Plant a malicious trigger on users table -> password rotation MUST fail closed!
        conn = sqlite3.connect(str(self.db_file))
        conn.execute(
            "CREATE TRIGGER evil_users_trig AFTER UPDATE ON users BEGIN SELECT 1; END;"
        )
        conn.commit()
        conn.close()

        res_rot = self.run_install(
            env_extra={
                "AF_PACKAGE_ACTION": "update",
                "AF_KEEP_EXISTING_SECRETS": "0",
                "AF_CONFIG_PASS": "NewRotatedSecret99!",
            }
        )
        self.assertNotEqual(res_rot.returncode, 0)
        self.assertIn("unexpected SQLite trigger", res_rot.stdout + res_rot.stderr + self.read_install_log())

    def test_oversized_config_dir_snapshot_refused(self):
        res1 = self.run_install(flags={"TEST_RELEASE_VERSION": "3.0.8"})
        self.assertEqual(res1.returncode, 0, res1.stdout + res1.stderr)
        bloat = self.root / "etc/pufferpanel/bloat.bin"
        with bloat.open("wb") as fh:
            fh.truncate(17 * 1024 * 1024)

        apt_log = self.root / ".mock-state/apt_calls.jsonl"
        apt_log.unlink(missing_ok=True)
        res2 = self.run_install(
            env_extra={"AF_PACKAGE_ACTION": "update"},
            flags={"TEST_RELEASE_VERSION": "3.0.9"},
        )
        bloat.unlink()
        self.assertNotEqual(res2.returncode, 0)
        self.assertIn("exceeds maximum allowed size", res2.stdout + res2.stderr + self.read_install_log())
        deb_apts = [c for c in self.read_apt_calls() if any(a.endswith(".deb") for a in c)]
        self.assertEqual(deb_apts, [])
        svc = json.loads((self.root / ".mock-state/service.json").read_text())
        self.assertTrue(svc["active"], "Previously active service must be restarted when snapshot pre-check fails")

    def test_remover_process_sweep_and_userdel_failure_still_finalizes_purge(self):
        res1 = self.run_install()
        self.assertEqual(res1.returncode, 0, res1.stdout + res1.stderr)

        # 1. Surviving pufferpanel process during remove -> fails closed BEFORE apt-get purge!
        stubborn = subprocess.Popen([sys.executable, "-c", "import time; time.sleep(60)"])
        self.addCleanup(lambda: (stubborn.kill(), stubborn.wait()) if stubborn.poll() is None else None)
        stubborn_dir = self.proc_root / str(stubborn.pid)
        stubborn_dir.mkdir(parents=True, exist_ok=True)
        (stubborn_dir / "status").write_text(
            f"Name:\tstubborn\nState:\tD (disk sleep)\nPid:\t{stubborn.pid}\nUid:\t999\t999\t999\t999\nGid:\t999\t999\t999\t999\n",
            encoding="utf-8",
        )
        rem_surv = self.run_remove(env_extra={"DELETE_DATA": "true"})
        shutil.rmtree(stubborn_dir, ignore_errors=True)
        if stubborn.poll() is None:
            stubborn.kill()
        stubborn.wait()
        self.assertNotEqual(rem_surv.returncode, 0)
        self.assertIn("surviving pufferpanel process", (rem_surv.stdout + rem_surv.stderr + self.read_remove_log()).lower())
        self.assertTrue(self.lock_file.exists())

        # 2. userdel failure during DELETE_DATA=true purge -> warns via print_warn and STILL removes lock/backups/creds!
        rem_ud = self.run_remove(
            env_extra={"DELETE_DATA": "true"},
            flags={"TEST_FAIL_USERDEL": True},
        )
        self.assertEqual(rem_ud.returncode, 0, rem_ud.stdout + rem_ud.stderr + self.read_remove_log())
        self.assertIn("Failed to remove system account/group", rem_ud.stderr)
        self.assertFalse(self.lock_file.exists())
        self.assertFalse(self.retained_file.exists())
        self.assertFalse(self.deb_backup.exists())
        self.assertFalse(self.initial_creds_dir.exists())
        self.assertFalse((self.root / "var/lib/pufferpanel").exists())


if __name__ == "__main__":
    unittest.main()
