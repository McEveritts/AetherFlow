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
import time
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
import test_marketplace_catalog_lifecycle_matrix as matrix  # noqa: E402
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
    # Viper resolves literal dotted keys (e.g. "web.host") before nested maps.
    raw = cfg.get("web.host") if "web.host" in cfg else cfg.get("web", {}).get("host")
    host, port = _split_listen(raw, host, port)
    return host, port


def parse_sftp_listen():
    host, port = "127.0.0.1", 5657
    cfg = load_cfg_lower()
    host, port = _split_listen(cfg.get("daemon", {}).get("sftp", {}).get("host"), host, port)
    return host, port


def ip_to_proc_hex(addr_str, ipv4_only=False):
    import ipaddress, socket, struct
    clean = (addr_str or "127.0.0.1").strip().strip("[]")
    if clean in ("", "*", "0.0.0.0", "::"):
        if ipv4_only and clean == "0.0.0.0":
            return "tcp", "00000000"
        # Go net.Listen("tcp", "0.0.0.0:p") / "[::]:p" on IPv6-capable Linux opens
        # a dual-stack AF_INET6 socket shown as "::" in /proc/net/tcp6.
        return "tcp6", "0" * 32
    if clean == "localhost":
        clean = "127.0.0.1"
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
        if flags.get("TEST_BIND_WILDCARD_ADDR"):
            host = str(flags["TEST_BIND_WILDCARD_ADDR"])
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
                "addr": flags.get("TEST_DUAL_LISTENER_FOREIGN_ADDR", host),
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

        cfg_now = load_cfg_lower()
        daemon_enabled = cfg_now.get("daemon", {}).get("enable", True) is not False
        sftp_host, sftp_port = parse_sftp_listen()
        if flags.get("TEST_SFTP_BIND_ADDR"):
            sftp_host = str(flags["TEST_SFTP_BIND_ADDR"])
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
        elif daemon_enabled and not flags.get("TEST_SFTP_BIND_FAILED"):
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
        table, ip_hex = ip_to_proc_hex(item["addr"], ipv4_only=bool(flags.get("TEST_IPV4_ONLY_WILDCARD")))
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
                    if flags.get("TEST_PLANT_SURVIVOR_ON_APT_PURGE"):
                        plant = flags["TEST_PLANT_SURVIVOR_ON_APT_PURGE"]
                        ppid = int(plant["pid"])
                        ptid = int(plant.get("tid", ppid + 200000))
                        proc_root = Path(os.environ.get("AF_PROC_ROOT") or str(ROOT / "proc"))
                        pdir = proc_root / str(ppid)
                        (pdir / "task" / str(ppid)).mkdir(parents=True, exist_ok=True)
                        (pdir / "task" / str(ptid)).mkdir(parents=True, exist_ok=True)
                        (pdir / "status").write_text(
                            f"Name:\trogue\nState:\tZ (zombie)\nTgid:\t{ppid}\nPid:\t{ppid}\nThreads:\t2\n"
                            "Uid:\t999\t999\t999\t999\nGid:\t999\t999\t999\t999\n",
                            encoding="utf-8",
                        )
                        (pdir / "task" / str(ppid) / "status").write_text(
                            f"Name:\trogue\nState:\tZ (zombie)\nTgid:\t{ppid}\nPid:\t{ppid}\n"
                            "Uid:\t999\t999\t999\t999\nGid:\t999\t999\t999\t999\n",
                            encoding="utf-8",
                        )
                        (pdir / "task" / str(ptid) / "status").write_text(
                            f"Name:\trogue\nState:\tS (sleeping)\nTgid:\t{ppid}\nPid:\t{ptid}\n"
                            "Uid:\t999\t999\t999\t999\nGid:\t999\t999\t999\t999\n",
                            encoding="utf-8",
                        )
                    elif not flags.get("TEST_FAIL_USERDEL"):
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
    import shutil, sqlite3, time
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
        child_fds = []
        child_fd_targets = {}
        try:
            for _fd in sorted(os.listdir("/proc/self/fd")):
                try:
                    child_fd_targets[_fd] = os.readlink(f"/proc/self/fd/{_fd}")
                    child_fds.append(_fd)
                except OSError:
                    pass
        except OSError:
            pass
        with DB_UPG_LOG.open("a", encoding="utf-8") as ufh:
            ufh.write(json.dumps({
                "args": args,
                "puffer_panel_enable": os.environ.get("PUFFER_PANEL_ENABLE"),
                "fd1": fd1,
                "fd2": fd2,
                "fds": child_fds,
                "fd_targets": child_fd_targets,
            }) + "\n")
        hang_secs = flags.get("TEST_HANG_DB_UPGRADE")
        if hang_secs:
            time.sleep(float(hang_secs))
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
        db = args[0] if args else ""
        key = args[1] if len(args) > 1 else None
        passwd_uids = users.get("passwd_uids", {})
        passwd_gids = users.get("passwd_gids", {})
        group_gids = users.get("group_gids", {})
        extra_passwd = users.get("extra_passwd", [])
        if db == "passwd":
            if key is None:
                for u in users["users"]:
                    shell_val = shells.get(u, "/usr/sbin/nologin")
                    u_uid = passwd_uids.get(u, 999)
                    u_gid = passwd_gids.get(u, 999)
                    print(f"{u}:x:{u_uid}:{u_gid}::{ROOT}/var/lib/{u}:{shell_val}")
                for entry in extra_passwd:
                    print(entry)
                sys.exit(0)
            if key in users["users"]:
                shell_val = shells.get(key, "/usr/sbin/nologin")
                u_uid = passwd_uids.get(key, 999)
                u_gid = passwd_gids.get(key, 999)
                print(f"{key}:x:{u_uid}:{u_gid}::{ROOT}/var/lib/{key}:{shell_val}")
                sys.exit(0)
            for entry in extra_passwd:
                if entry.split(":", 1)[0] == key:
                    print(entry)
                    sys.exit(0)
            if key.isdigit():
                for u in users["users"]:
                    u_uid = passwd_uids.get(u, 999)
                    if str(u_uid) == key:
                        shell_val = shells.get(u, "/usr/sbin/nologin")
                        u_gid = passwd_gids.get(u, 999)
                        print(f"{u}:x:{u_uid}:{u_gid}::{ROOT}/var/lib/{u}:{shell_val}")
                        sys.exit(0)
                for entry in extra_passwd:
                    parts = entry.split(":")
                    if len(parts) >= 3 and parts[2] == key:
                        print(entry)
                        sys.exit(0)
            sys.exit(2)
        if db == "group":
            if key is None:
                for g in users["groups"]:
                    members = ",".join(users.get("group_members", {}).get(g, []))
                    g_gid = group_gids.get(g, 999)
                    print(f"{g}:x:{g_gid}:{members}")
                sys.exit(0)
            if key in users["groups"]:
                members = ",".join(users.get("group_members", {}).get(key, []))
                g_gid = group_gids.get(key, 999)
                print(f"{key}:x:{g_gid}:{members}")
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

elif cmd in ("runuser", "setpriv"):
    if "--" in args:
        idx = args.index("--")
        sub_cmd = args[idx + 1:]
        if not sub_cmd:
            sys.exit(1)
        # NEVER execute real `kill -KILL -1` or `os.kill(-1, SIGKILL)` in non-root mocked unit tests!
        is_uid_kill_helper = (
            os.path.basename(sub_cmd[0]) == "kill"
            or (
                len(sub_cmd) >= 3
                and os.path.basename(sub_cmd[0]).startswith("python")
                and "os.kill(-1" in " ".join(sub_cmd)
            )
        )
        if is_uid_kill_helper:
            child_fds = []
            child_fd_targets = {}
            try:
                for _fd in sorted(os.listdir("/proc/self/fd")):
                    try:
                        child_fd_targets[_fd] = os.readlink(f"/proc/self/fd/{_fd}")
                        child_fds.append(_fd)
                    except OSError:
                        pass
            except OSError:
                pass
            with (STATE_DIR / "uid_kill_calls.jsonl").open("a", encoding="utf-8") as kfh:
                kfh.write(json.dumps({
                    "tool": cmd,
                    "args": args,
                    "sub_cmd": sub_cmd,
                    "fds": child_fds,
                    "fd_targets": child_fd_targets,
                }) + "\n")
            if flags.get("TEST_KILL_HELPER_STDERR"):
                sys.stderr.write(str(flags["TEST_KILL_HELPER_STDERR"]))
            fail_key = "TEST_FAIL_SETPRIV_KILL" if cmd == "setpriv" else "TEST_FAIL_RUNUSER_KILL"
            fail_rc = flags.get(fail_key)
            if not fail_rc and cmd == "setpriv":
                fail_rc = flags.get("TEST_FAIL_RUNUSER_KILL")
            if fail_rc:
                sys.stderr.write(f"{cmd}: simulated exec/privilege failure\n")
                sys.exit(int(fail_rc))
            # On real hosts unprivileged kill(-1) returns 0 whenever any other process
            # exists (kernel kill_something_info counts EPERM targets). Always return 0
            # here; the root pidfd /proc sweep is the authoritative confirmation check.
            sys.exit(0)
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

        prlimit_shim = self.root / "mock-bin/prlimit"
        prlimit_shim.write_text(
            f"#!/bin/sh\n"
            f"printf 'prlimit %s\\n' \"$*\" >> '{self.root}/commands.log'\n"
            f"printf 'ppid=%s args=%s\\n' \"$PPID\" \"$*\" >> '{self.root}/.mock-state/prlimit_calls.log'\n"
            f"exit 0\n",
            encoding="utf-8",
        )
        prlimit_shim.chmod(0o755)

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
            "setpriv",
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
        self.sftp_marker_file = self.initial_creds_dir / "sftp-exposed"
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
            f"ReadWritePaths={self.root}/etc/pufferpanel {self.root}/var/lib/pufferpanel {self.root}/var/log/pufferpanel",
            "ProtectHome=true",
            "PrivateTmp=yes",
            "PrivateDevices=yes",
            "ReadOnlyPaths=-/proc/sys -/sys -/proc/sysrq-trigger -/proc/acpi -/proc/apm -/proc/asound -/proc/bus -/proc/fs -/proc/irq -/proc/latency_stats -/proc/mtrr -/proc/scsi -/proc/timer_stats",
            "InaccessiblePaths=-/proc/kcore",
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
            "ProtectKernelTunables=",
            "RestrictNamespaces=",
            "MemoryDenyWriteExecute=",
            "SystemCallArchitectures=",
            "ProcSubset=",
            "CapabilityBoundingSet=",
            "ProtectClock=",
            "SystemCallFilter=",
        ):
            self.assertFalse(any(ln.startswith(forbidden) for ln in active_lines), f"Forbidden directive {forbidden} active")
        self.assertFalse(
            any(ln.startswith("InaccessiblePaths=") and "kallsyms" in ln for ln in active_lines),
            "/proc/kallsyms must not be in InaccessiblePaths (breaks PufferPanel openat2 detection)",
        )
        self.assertFalse(
            any(ln.startswith("ReadWritePaths=") and "/var/www/pufferpanel" in ln for ln in active_lines),
            "/var/www/pufferpanel must remain read-only under ProtectSystem=strict",
        )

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
        self.assertTrue(svc["masked"], "Incomplete rollback must keep unit runtime-masked")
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
        self.assertTrue(svc["masked"], "Incomplete rollback must keep unit runtime-masked")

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
        # Keep the fake status entry on disk without a reaper to simulate an unkillable D-state survivor
        # matching by UID (euid=999; sweep is UID-only per Fix #6 LEAD decision).
        (stubborn_dir / "status").write_text(
            f"Name:\tstubborn\nState:\tD (disk sleep)\nPid:\t{stubborn.pid}\nUid:\t1000\t999\t1000\t1000\nGid:\t1000\t1000\t1000\t1000\n",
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

    # ------------------------------------------------------------------ Re-audit #4b & Fix #4 regressions
    def _spawn_owned_sleeper(self):
        proc = subprocess.Popen([sys.executable, "-c", "import time; time.sleep(120)"])
        self.addCleanup(lambda: (proc.kill(), proc.wait()) if proc.poll() is None else None)
        return proc

    def _fake_status(self, pid, state, uid=999, gid=999, groups=None, tasks=None):
        d = self.proc_root / str(pid)
        d.mkdir(parents=True, exist_ok=True)
        groups_line = f"Groups:\t{' '.join(str(g) for g in groups)}\n" if groups is not None else ""
        (d / "status").write_text(
            f"Name:\trogue\nState:\t{state}\nTgid:\t{pid}\nPid:\t{pid}\nThreads:\t{1 + len(tasks or [])}\n"
            f"Uid:\t{uid}\t{uid}\t{uid}\t{uid}\nGid:\t{gid}\t{gid}\t{gid}\t{gid}\n{groups_line}",
            encoding="utf-8",
        )
        for tid, tstate in (tasks or {}).items():
            td = d / "task" / str(tid)
            td.mkdir(parents=True, exist_ok=True)
            (td / "status").write_text(
                f"Name:\trogue\nState:\t{tstate}\nTgid:\t{pid}\nPid:\t{tid}\n"
                f"Uid:\t{uid}\t{uid}\t{uid}\t{uid}\nGid:\t{gid}\t{gid}\t{gid}\t{gid}\n{groups_line}",
                encoding="utf-8",
            )
        return d

    def read_uid_kill_calls(self):
        p = self.root / ".mock-state/uid_kill_calls.jsonl"
        if not p.exists():
            return []
        return [json.loads(line) for line in p.read_text(encoding="utf-8").splitlines() if line.strip()]

    def test_a_zombie_leader_with_live_threads_passes_sweep(self):
        res1 = self.run_install(flags={"TEST_RELEASE_VERSION": "3.0.8"})
        self.assertEqual(res1.returncode, 0, res1.stdout + res1.stderr + self.read_install_log())

        rogue = self._spawn_owned_sleeper()
        # Kernel view of a pufferpanel-uid process whose main thread called pthread_exit()
        # while another thread keeps running: leader State Z, live thread in task/.
        pdir = self._fake_status(
            rogue.pid,
            "Z (zombie)",
            tasks={rogue.pid: "Z (zombie)", rogue.pid + 100000: "S (sleeping)"},
        )
        self.addCleanup(lambda: shutil.rmtree(pdir, ignore_errors=True))

        apt_log = self.root / ".mock-state/apt_calls.jsonl"
        apt_log.unlink(missing_ok=True)
        uid_kill_log = self.root / ".mock-state/uid_kill_calls.jsonl"
        uid_kill_log.unlink(missing_ok=True)

        res = self.run_install(env_extra={"AF_PACKAGE_ACTION": "update"}, flags={"TEST_RELEASE_VERSION": "3.0.9"})
        deb_apts = [c for c in self.read_apt_calls() if any(a.endswith(".deb") for a in c)]
        out = res.stdout + res.stderr + self.read_install_log()
        self.assertNotEqual(res.returncode, 0, f"Update must refuse when zombie leader has a live thread; out={out}")
        self.assertIn("surviving pufferpanel process", out.lower())
        self.assertEqual(deb_apts, [], f"Vendor apt .deb install must not run while survivor exists: {deb_apts}")
        # Verify primary uid kill loop (Python os.kill(-1, SIGKILL) helper with distinct exit codes) was invoked.
        uid_kills = self.read_uid_kill_calls()
        self.assertTrue(
            any("os.kill(-1" in " ".join(rec.get("sub_cmd", [])) for rec in uid_kills),
            f"Expected runuser Python os.kill(-1, SIGKILL) loop invocation; got {uid_kills}",
        )
        shutil.rmtree(pdir, ignore_errors=True)

        # A pure zombie with NO live threads in task/ must NOT falsely block updates.
        pure_z = self._fake_status(
            888888,
            "Z (zombie)",
            tasks={888888: "Z (zombie)"},
        )
        self.addCleanup(lambda: shutil.rmtree(pure_z, ignore_errors=True))
        res_ok = self.run_install(env_extra={"AF_PACKAGE_ACTION": "update"}, flags={"TEST_RELEASE_VERSION": "3.0.9"})
        self.assertEqual(res_ok.returncode, 0, res_ok.stdout + res_ok.stderr + self.read_install_log())

    def test_b_viper_dotted_keys_and_record_injection_bypass_config_checks(self):
        res1 = self.run_install(flags={"TEST_RELEASE_VERSION": "3.0.8"})
        self.assertEqual(res1.returncode, 0, res1.stdout + res1.stderr + self.read_install_log())

        cfg = json.loads(self.config_file.read_text(encoding="utf-8"))
        # viper v1.21.0 searchIndexableWithPathPrefixes() resolves "web.host" and
        # "panel.database.dialect"/"url" from literal dotted keys BEFORE nested maps.
        cfg["web.host"] = "0.0.0.0:8466"
        cfg.setdefault("panel", {})["database.dialect"] = "mysql"
        cfg["panel"]["database.url"] = "u:p@tcp(203.0.113.5:3306)/pp?allowAllFiles=true"
        self.config_file.write_text(json.dumps(cfg, indent=2), encoding="utf-8")

        apt_log = self.root / ".mock-state/apt_calls.jsonl"
        apt_log.unlink(missing_ok=True)
        res = self.run_install(env_extra={"AF_PACKAGE_ACTION": "update"}, flags={"TEST_RELEASE_VERSION": "3.0.9"})
        out = res.stdout + res.stderr + self.read_install_log()
        self.assertNotEqual(res.returncode, 0, f"Dotted keys must be refused; out={out}")
        self.assertIn("dotted", out.lower())
        self.assertIn("panel.database.dialect", out)
        self.assertEqual(self.read_apt_calls(), [])

        # Also verify top-level dotted key ("web.host") alone is refused naming its key path.
        cfg["panel"].pop("database.dialect", None)
        cfg["panel"].pop("database.url", None)
        self.config_file.write_text(json.dumps(cfg, indent=2), encoding="utf-8")
        res_top = self.run_install(env_extra={"AF_PACKAGE_ACTION": "update"}, flags={"TEST_RELEASE_VERSION": "3.0.9"})
        out_top = res_top.stdout + res_top.stderr + self.read_install_log()
        self.assertNotEqual(res_top.returncode, 0, f"Top-level dotted key must be refused; out={out_top}")
        self.assertIn("web.host", out_top)
        self.assertEqual(self.read_apt_calls(), [])

    def test_b2_tab_newline_record_injection_bypasses_dialect_gate(self):
        res1 = self.run_install(flags={"TEST_RELEASE_VERSION": "3.0.8"})
        self.assertEqual(res1.returncode, 0, res1.stdout + res1.stderr + self.read_install_log())
        cfg = json.loads(self.config_file.read_text(encoding="utf-8"))
        cfg["panel"]["database"]["dialect"] = "mysql"
        cfg["panel"]["database"]["url"] = (
            "file:" + str(self.root / "var/lib/pufferpanel/database.db") + "\nDB_DIALECT\tsqlite3"
        )
        self.config_file.write_text(json.dumps(cfg, indent=2), encoding="utf-8")

        apt_log = self.root / ".mock-state/apt_calls.jsonl"
        apt_log.unlink(missing_ok=True)
        res = self.run_install(env_extra={"AF_PACKAGE_ACTION": "update"}, flags={"TEST_RELEASE_VERSION": "3.0.9"})
        out = res.stdout + res.stderr + self.read_install_log()
        self.assertNotEqual(res.returncode, 0, f"Control-char injection in DB URL must be refused; out={out}")
        self.assertIn("control character", out.lower())
        self.assertEqual(self.read_apt_calls(), [])

    def test_c_maintenance_guard_fd_reaches_pufferpanel_uid_children(self):
        guard_path = self.root / "maintenance.lock"
        guard_fd = os.open(guard_path, os.O_WRONLY | os.O_CREAT, 0o600)
        self.addCleanup(os.close, guard_fd)
        os.set_inheritable(guard_fd, True)
        self._write_flags({"TEST_RELEASE_VERSION": "3.0.8"})
        env = self._hermetic_env({"AF_MAINTENANCE_GUARD_FD": str(guard_fd)})
        res = subprocess.run(
            ["bash", str(self.installer)],
            env=env,
            capture_output=True,
            text=True,
            timeout=180,
            pass_fds=(guard_fd,),
        )
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr + self.read_install_log())
        upg_calls = self.read_db_upgrade_calls()
        self.assertTrue(upg_calls)
        for rec in upg_calls:
            self.assertNotIn(
                str(guard_fd),
                rec.get("fds", []),
                f"runuser -u pufferpanel child (db upgrade) inherited AF_MAINTENANCE_GUARD_FD={guard_fd}; fds={rec.get('fds')}",
            )
            self.assertFalse(
                any("maintenance.lock" in t for t in rec.get("fd_targets", {}).values()),
                f"maintenance.lock fd leaked to db upgrade child: {rec.get('fd_targets')}",
            )
        for rec in self.read_uid_kill_calls():
            self.assertNotIn(
                str(guard_fd),
                rec.get("fds", []),
                f"runuser uid-kill child inherited AF_MAINTENANCE_GUARD_FD={guard_fd}; fds={rec.get('fds')}",
            )
            self.assertFalse(
                any("maintenance.lock" in t for t in rec.get("fd_targets", {}).values()),
                f"maintenance.lock fd leaked to uid-kill child: {rec.get('fd_targets')}",
            )

    def test_d_rollback_restores_into_service_dirs_despite_reported_survivors(self):
        res1 = self.run_install(flags={"TEST_RELEASE_VERSION": "3.0.8"})
        self.assertEqual(res1.returncode, 0, res1.stdout + res1.stderr + self.read_install_log())
        before_cfg = self.config_file.read_text(encoding="utf-8")

        apt_log = self.root / ".mock-state/apt_calls.jsonl"
        apt_log.unlink(missing_ok=True)
        stubborn = self._spawn_owned_sleeper()
        planted = {}
        seen_stage = []
        stop = threading.Event()

        def plant_after_main_apt():
            # Plant an unkillable-looking survivor only AFTER the main-path sweeps and
            # vendor .deb install, i.e. before the rollback's own sweep.
            while not stop.is_set():
                if apt_log.exists() and "pufferpanel_3.0.9" in apt_log.read_text(encoding="utf-8"):
                    planted["dir"] = self._fake_status(stubborn.pid, "D (disk sleep)")
                    break
                time.sleep(0.002)
            data_dir = self.root / "var/lib/pufferpanel"
            while not stop.is_set():
                try:
                    for name in os.listdir(data_dir):
                        if ".af-restore." in name and name not in seen_stage:
                            seen_stage.append(name)
                except OSError:
                    pass
                time.sleep(0.001)

        t = threading.Thread(target=plant_after_main_apt, daemon=True)
        t.start()
        res = self.run_install(
            env_extra={"AF_PACKAGE_ACTION": "update", "AF_APP_PORT": "9100"},
            flags={"TEST_RELEASE_VERSION": "3.0.9", "TEST_FAIL_READY": True},
        )
        stop.set()
        t.join(timeout=5)
        if "dir" in planted:
            shutil.rmtree(planted["dir"], ignore_errors=True)
        out = res.stdout + res.stderr + self.read_install_log()
        self.assertIn("dir", planted, "survivor was never planted")
        self.assertNotEqual(res.returncode, 0)
        self.assertIn("surviving pufferpanel process", out.lower())
        self.assertIn("manual recovery steps", out.lower())
        self.assertEqual(seen_stage, [], f"Must not create staging dirs inside /var/lib/pufferpanel: {seen_stage}")
        after_cfg = self.config_file.read_text(encoding="utf-8")
        self.assertNotEqual(
            after_cfg,
            before_cfg,
            "Rollback must skip all root path ops under /etc/pufferpanel and /var/lib/pufferpanel when survivors remain",
        )
        svc = json.loads((self.root / ".mock-state/service.json").read_text())
        self.assertTrue(svc["masked"], "Unit must remain runtime-masked when rollback halts due to survivors")
        self.assertFalse(svc["active"])
        rec_dirs = list((self.root / "var/backups/aetherflow-recovery").glob("af-pufferpanel-*"))
        self.assertTrue(rec_dirs, "RECOVERY_DIR must be preserved for manual recovery")

    def test_normal_rollback_uses_fd_helper_without_staging_dir_in_data_dir(self):
        res1 = self.run_install(flags={"TEST_RELEASE_VERSION": "3.0.8"})
        self.assertEqual(res1.returncode, 0, res1.stdout + res1.stderr)
        before_cfg = self.config_file.read_text(encoding="utf-8")
        before_db = self.db_file.read_bytes()

        seen_stage = []
        stop = threading.Event()
        data_dir = self.root / "var/lib/pufferpanel"
        cfg_dir = self.root / "etc/pufferpanel"

        def watch_dirs():
            while not stop.is_set():
                for d in (data_dir, cfg_dir):
                    try:
                        for name in os.listdir(d):
                            if ".af-restore." in name and name not in seen_stage:
                                seen_stage.append(f"{d.name}/{name}")
                    except OSError:
                        pass
                time.sleep(0.001)

        t = threading.Thread(target=watch_dirs, daemon=True)
        t.start()
        res2 = self.run_install(
            env_extra={"AF_PACKAGE_ACTION": "update", "AF_APP_PORT": "9101"},
            flags={"TEST_RELEASE_VERSION": "3.0.9", "TEST_FAIL_READY": True},
        )
        stop.set()
        t.join(timeout=5)

        self.assertNotEqual(res2.returncode, 0)
        self.assertEqual(seen_stage, [], f"fd-based restore must never create .af-restore.* dirs: {seen_stage}")
        self.assertEqual(self.config_file.read_text(encoding="utf-8"), before_cfg)
        self.assertEqual(self.db_file.read_bytes(), before_db)
        dpkg = json.loads((self.root / ".mock-state/dpkg.json").read_text())
        self.assertEqual(dpkg["pufferpanel"]["version"], "3.0.8")
        svc = json.loads((self.root / ".mock-state/service.json").read_text())
        self.assertTrue(svc["active"])
        self.assertFalse(svc["masked"])

    def test_wildcard_or_foreign_bind_after_start_detected_and_rolled_back(self):
        res1 = self.run_install(flags={"TEST_RELEASE_VERSION": "3.0.8"})
        self.assertEqual(res1.returncode, 0, res1.stdout + res1.stderr)

        # Simulate daemon binding Go dual-stack wildcard (:: in /proc/net/tcp6)
        # even though installer configured 127.0.0.1:8466.
        res2 = self.run_install(
            env_extra={"AF_PACKAGE_ACTION": "update"},
            flags={"TEST_RELEASE_VERSION": "3.0.9", "TEST_BIND_WILDCARD_ADDR": "0.0.0.0"},
        )
        out = res2.stdout + res2.stderr + self.read_install_log()
        self.assertNotEqual(res2.returncode, 0, f"Wildcard bind must be rejected when loopback expected; out={out}")
        self.assertIn("unexpected local address ::", out.lower())
        dpkg = json.loads((self.root / ".mock-state/dpkg.json").read_text())
        self.assertEqual(dpkg["pufferpanel"]["version"], "3.0.8", "Wildcard bind failure must roll back to 3.0.8")

        # Also reject a wrong specific IP (e.g. 192.0.2.99) when 127.0.0.1 was configured.
        res3 = self.run_install(
            env_extra={"AF_PACKAGE_ACTION": "update"},
            flags={"TEST_RELEASE_VERSION": "3.0.9", "TEST_BIND_WILDCARD_ADDR": "192.0.2.99"},
        )
        out3 = res3.stdout + res3.stderr + self.read_install_log()
        self.assertNotEqual(res3.returncode, 0, f"Wrong specific IP bind must be rejected; out={out3}")
        dpkg3 = json.loads((self.root / ".mock-state/dpkg.json").read_text())
        self.assertEqual(dpkg3["pufferpanel"]["version"], "3.0.8")

    def test_db_upgrade_timeout_triggers_rollback(self):
        res1 = self.run_install(flags={"TEST_RELEASE_VERSION": "3.0.8"})
        self.assertEqual(res1.returncode, 0, res1.stdout + res1.stderr)

        res2 = self.run_install(
            env_extra={
                "AF_PACKAGE_ACTION": "update",
                "AF_PUFFERPANEL_DB_UPGRADE_TIMEOUT_SECS": "1",
            },
            flags={"TEST_RELEASE_VERSION": "3.0.9", "TEST_HANG_DB_UPGRADE": 5},
        )
        out = res2.stdout + res2.stderr + self.read_install_log()
        self.assertNotEqual(res2.returncode, 0, f"Timed-out db upgrade must fail; out={out}")
        self.assertIn("timed out", out.lower())
        dpkg = json.loads((self.root / ".mock-state/dpkg.json").read_text())
        self.assertEqual(dpkg["pufferpanel"]["version"], "3.0.8", "db upgrade timeout must roll back to 3.0.8")

    def test_supplementary_group_process_left_alone_and_extra_members_warned(self):
        res1 = self.run_install(flags={"TEST_RELEASE_VERSION": "3.0.8"})
        self.assertEqual(res1.returncode, 0, res1.stdout + res1.stderr)

        # Add extra supplementary member 'alice' to group pufferpanel.
        users_path = self.root / ".mock-state/users.json"
        users_data = json.loads(users_path.read_text())
        users_data.setdefault("group_members", {})["pufferpanel"] = ["alice"]
        users_path.write_text(json.dumps(users_data), encoding="utf-8")

        # Plant a live unrelated process that only has gid 999 in supplementary Groups:.
        bystander = self._spawn_owned_sleeper()
        bdir = self._fake_status(bystander.pid, "S (sleeping)", uid=1000, gid=1000, groups=[1000, 999])
        self.addCleanup(lambda: shutil.rmtree(bdir, ignore_errors=True))

        res2 = self.run_install(
            env_extra={"AF_PACKAGE_ACTION": "update"},
            flags={"TEST_RELEASE_VERSION": "3.0.9"},
        )
        self.assertEqual(res2.returncode, 0, res2.stdout + res2.stderr + self.read_install_log())
        self.assertIsNone(bystander.poll(), "Process with pufferpanel only in supplementary Groups: must NOT be killed")
        self.assertIn("alice", res2.stderr, "Extra supplementary group member must trigger print_warn")

    def test_mail_delivery_dotfiles_and_binaries_symlink_refused_before_apt(self):
        res1 = self.run_install(flags={"TEST_RELEASE_VERSION": "3.0.8"})
        self.assertEqual(res1.returncode, 0, res1.stdout + res1.stderr)

        for dotfile in (".forward", ".procmailrc", ".mailfilter", ".qmail-default"):
            p = self.root / "var/lib/pufferpanel" / dotfile
            p.write_text("|/bin/true\n", encoding="utf-8")
            apt_log = self.root / ".mock-state/apt_calls.jsonl"
            apt_log.unlink(missing_ok=True)
            res = self.run_install(env_extra={"AF_PACKAGE_ACTION": "update"}, flags={"TEST_RELEASE_VERSION": "3.0.9"})
            out = res.stdout + res.stderr + self.read_install_log()
            self.assertNotEqual(res.returncode, 0, f"Home dotfile {dotfile} must be refused; out={out}")
            self.assertIn(dotfile, out)
            self.assertEqual(self.read_apt_calls(), [])
            self.assertTrue(p.exists(), f"{dotfile} must not be silently deleted")
            p.unlink()

        # Nit 6f: /var/lib/pufferpanel/binaries symlink must be refused before apt runs.
        bin_path = self.root / "var/lib/pufferpanel/binaries"
        if bin_path.exists():
            shutil.rmtree(bin_path)
        os.symlink(self.root / "etc", bin_path)
        apt_log = self.root / ".mock-state/apt_calls.jsonl"
        apt_log.unlink(missing_ok=True)
        res_bin = self.run_install(env_extra={"AF_PACKAGE_ACTION": "update"}, flags={"TEST_RELEASE_VERSION": "3.0.9"})
        bin_path.unlink()
        out_bin = res_bin.stdout + res_bin.stderr + self.read_install_log()
        self.assertNotEqual(res_bin.returncode, 0, f"Symlinked binaries dir must be refused; out={out_bin}")
        self.assertIn("binaries", out_bin)
        self.assertEqual(self.read_apt_calls(), [])

    def test_nits_mask_before_stop_db_url_redaction_locked_db_and_remover_dropin_and_survivor_userdel(self):
        # 1. Install 3.0.8, then update to 3.0.9 and verify mask happens BEFORE stop (Nit 6a).
        res1 = self.run_install(flags={"TEST_RELEASE_VERSION": "3.0.8"})
        self.assertEqual(res1.returncode, 0, res1.stdout + res1.stderr)
        cmd_log = self.root / "commands.log"
        cmd_log.unlink(missing_ok=True)
        res2 = self.run_install(env_extra={"AF_PACKAGE_ACTION": "update"}, flags={"TEST_RELEASE_VERSION": "3.0.9"})
        self.assertEqual(res2.returncode, 0, res2.stdout + res2.stderr + self.read_install_log())
        cmds = self.read_commands().splitlines()
        mask_idx = next((i for i, ln in enumerate(cmds) if ln.startswith("systemctl mask --runtime ")), -1)
        stop_idx = next((i for i, ln in enumerate(cmds) if ln.startswith("systemctl stop ")), -1)
        self.assertGreaterEqual(mask_idx, 0, f"Expected systemctl mask --runtime in commands: {cmds}")
        self.assertGreaterEqual(stop_idx, 0, f"Expected systemctl stop in commands: {cmds}")
        self.assertLess(mask_idx, stop_idx, "systemctl mask --runtime must run BEFORE systemctl stop")

        # 2. Nit 6e: SQLite database locked by another process -> clear 'locked' message, NOT 'corrupt'.
        lock_conn = sqlite3.connect(str(self.db_file), isolation_level=None)
        lock_conn.execute("BEGIN EXCLUSIVE")
        try:
            apt_log = self.root / ".mock-state/apt_calls.jsonl"
            apt_log.unlink(missing_ok=True)
            res_locked = self.run_install(
                env_extra={"AF_PACKAGE_ACTION": "update"},
                flags={"TEST_RELEASE_VERSION": "3.0.9"},
            )
            out_locked = res_locked.stdout + res_locked.stderr + self.read_install_log()
            self.assertNotEqual(res_locked.returncode, 0)
            self.assertIn("locked", out_locked.lower())
            self.assertNotIn("corrupt", out_locked.lower())
            self.assertEqual(self.read_apt_calls(), [])
        finally:
            lock_conn.execute("ROLLBACK")
            lock_conn.close()

        # 3. Nit 6d: EXISTING_DB_URL with userinfo + query string is redacted in logs/errors/receipts.
        saved_cfg = self.config_file.read_text(encoding="utf-8")
        cfg = json.loads(saved_cfg)
        cfg["panel"]["database"]["url"] = "file://user:SuperSecretDbPass99@otherhost/etc/passwd?token=TopSecretQueryTok"
        self.config_file.write_text(json.dumps(cfg, indent=2), encoding="utf-8")
        res_red = self.run_install(env_extra={"AF_PACKAGE_ACTION": "update"}, flags={"TEST_RELEASE_VERSION": "3.0.9"})
        out_red = res_red.stdout + res_red.stderr + self.read_install_log()
        self.assertNotEqual(res_red.returncode, 0)
        self.assertNotIn("SuperSecretDbPass99", out_red)
        self.assertNotIn("TopSecretQueryTok", out_red)
        self.assertIn("<redacted>", out_red)
        self.config_file.write_text(saved_cfg, encoding="utf-8")

        # 4. Nit 6c: Remover keep mode removes ONLY 20-aetherflow.conf and preserves operator drop-ins.
        op_dropin = self.dropin_file.parent / "99-operator.conf"
        op_dropin.write_text("[Service]\nLimitNOFILE=65536\n", encoding="utf-8")
        rem_keep = self.run_remove(env_extra={"DELETE_DATA": "false"})
        self.assertEqual(rem_keep.returncode, 0, rem_keep.stdout + rem_keep.stderr + self.read_remove_log())
        self.assertFalse(self.dropin_file.exists(), "20-aetherflow.conf must be removed")
        self.assertTrue(op_dropin.exists(), "Operator drop-in 99-operator.conf must be preserved in keep mode")
        op_dropin.unlink()

        # Reinstall and remove with no operator drop-ins -> empty drop-in dir is rmdir'd cleanly.
        res_re = self.run_install(flags={"TEST_RELEASE_VERSION": "3.0.9"})
        self.assertEqual(res_re.returncode, 0, res_re.stdout + res_re.stderr)
        rem_empty = self.run_remove(env_extra={"DELETE_DATA": "false"})
        self.assertEqual(rem_empty.returncode, 0, rem_empty.stdout + rem_empty.stderr)
        self.assertFalse(self.dropin_file.parent.exists(), "Empty pufferpanel.service.d must be rmdir'd")

        # 5. Finding 1 (remover): Z-leader with live thread survivor planted during apt-get purge
        #    reaches the pre-userdel guard at removepackage-pufferpanel:641, refuses userdel, and exits non-zero.
        res_re2 = self.run_install(flags={"TEST_RELEASE_VERSION": "3.0.9"})
        self.assertEqual(res_re2.returncode, 0, res_re2.stdout + res_re2.stderr)
        rogue = self._spawn_owned_sleeper()
        pdir = self.proc_root / str(rogue.pid)
        self.addCleanup(lambda: shutil.rmtree(pdir, ignore_errors=True))
        cmd_log.unlink(missing_ok=True)
        rem_surv = self.run_remove(
            env_extra={"DELETE_DATA": "true"},
            flags={"TEST_PLANT_SURVIVOR_ON_APT_PURGE": {"pid": rogue.pid, "tid": rogue.pid + 200000}},
        )
        out_rem = rem_surv.stdout + rem_surv.stderr + self.read_remove_log()
        self.assertNotEqual(rem_surv.returncode, 0, f"Remover must refuse userdel with live-thread zombie survivor; out={out_rem}")
        self.assertIn("refusing to remove system account", out_rem.lower())
        self.assertIn(str(rogue.pid), out_rem)
        rem_cmds = self.read_commands().splitlines()
        self.assertFalse(any(ln.startswith("userdel ") for ln in rem_cmds), f"userdel must not run with survivors: {rem_cmds}")
        users_after = json.loads((self.root / ".mock-state/users.json").read_text())
        self.assertIn("pufferpanel", users_after["users"], "Remover must leave pufferpanel account intact when survivors remain")

    # ------------------------------------------------------------------ Re-audit #5 & Fix #5 regressions

    # Auditor R1: AF_BIND_ADDRESS=0.0.0.0 -> Go net.Listen("tcp", "0.0.0.0:p") opens a dual-stack
    # AF_INET6 socket on [::] (net/ipsock_posix.go favoriteAddrFamily), i.e. /proc/net/tcp6 "::".
    def test_r1_explicit_ipv4_wildcard_bind_with_real_go_dualstack_socket(self):
        res = self.run_install(
            env_extra={"AF_BIND_ADDRESS": "0.0.0.0", "AF_APP_PORT": "8466"},
            flags={"TEST_RELEASE_VERSION": "3.0.9", "TEST_BIND_WILDCARD_ADDR": "::"},
        )
        out = res.stdout + res.stderr + self.read_install_log()
        self.assertEqual(
            res.returncode, 0,
            "AF_BIND_ADDRESS=0.0.0.0 must succeed when Go binds its dual-stack [::] socket; out tail:\n"
            + out[-1500:],
        )
        # Also verify explicit IPv6 wildcard AF_BIND_ADDRESS=:: and IPv4-only /proc/net/tcp 0.0.0.0 both pass.
        res_v6 = self.run_install(
            env_extra={"AF_PACKAGE_ACTION": "update", "AF_BIND_ADDRESS": "::", "AF_APP_PORT": "8466"},
            flags={"TEST_RELEASE_VERSION": "3.0.9"},
        )
        self.assertEqual(res_v6.returncode, 0, res_v6.stdout + res_v6.stderr + self.read_install_log())
        res_v4only = self.run_install(
            env_extra={"AF_PACKAGE_ACTION": "update", "AF_BIND_ADDRESS": "0.0.0.0", "AF_APP_PORT": "8466"},
            flags={"TEST_RELEASE_VERSION": "3.0.9", "TEST_IPV4_ONLY_WILDCARD": True},
        )
        self.assertEqual(res_v4only.returncode, 0, res_v4only.stdout + res_v4only.stderr + self.read_install_log())

    # Auditor R2: pufferpanel_close_extra_fds must not permanently redirect stderr to /dev/null
    # when an fd > 2 (such as AF_MAINTENANCE_GUARD_FD) is open.
    def test_r2_child_failure_reason_survives_when_guard_fd_is_open(self):
        res1 = self.run_install(flags={"TEST_RELEASE_VERSION": "3.0.9"})
        self.assertEqual(res1.returncode, 0, res1.stdout + res1.stderr)
        conn = sqlite3.connect(str(self.db_file))
        conn.execute("CREATE TRIGGER evil_users_trig AFTER UPDATE ON users BEGIN SELECT 1; END;")
        conn.commit()
        conn.close()

        guard_path = self.root / "maintenance.lock"
        guard_fd = os.open(guard_path, os.O_WRONLY | os.O_CREAT, 0o600)
        self.addCleanup(os.close, guard_fd)
        os.set_inheritable(guard_fd, True)
        self._write_flags({"TEST_RELEASE_VERSION": "3.0.9"})
        env = self._hermetic_env({
            "AF_MAINTENANCE_GUARD_FD": str(guard_fd),
            "AF_PACKAGE_ACTION": "update",
            "AF_KEEP_EXISTING_SECRETS": "0",
            "AF_CONFIG_PASS": "NewRotatedSecret99!",
        })
        res = subprocess.run(
            ["bash", str(self.installer)], env=env, capture_output=True, text=True,
            timeout=180, pass_fds=(guard_fd,),
        )
        out = res.stdout + res.stderr + self.read_install_log()
        self.assertNotEqual(res.returncode, 0)
        self.assertIn(
            "unexpected SQLite trigger", out,
            "child stderr reason lost when an fd > 2 is inherited; out tail:\n" + out[-1500:],
        )

    # Auditor R3 + Fix #6 Finding 1 (LEAD): process sweep is UID-ONLY in both
    # installer and remover, so unrelated bystander processes holding the
    # pufferpanel gid (shared nogroup 65534 OR dedicated pufferpanel gid 999
    # via systemd Group=pufferpanel / sg / newgrp / NSS) with a different uid
    # are NEVER SIGKILLed.
    def test_r3_shared_primary_gid_does_not_kill_unrelated_processes(self):
        res1 = self.run_install(flags={"TEST_RELEASE_VERSION": "3.0.8"})
        self.assertEqual(res1.returncode, 0, res1.stdout + res1.stderr)

        # 1. Dedicated pufferpanel gid (999) with NO other passwd entry sharing gid 999:
        #    a bystander with different uid=1001 and real gid=999 MUST survive installer + remover.
        bystander_ded = self._spawn_owned_sleeper()
        bdir_ded = self._fake_status(bystander_ded.pid, "S (sleeping)", uid=1001, gid=999, groups=[999])
        self.addCleanup(lambda: shutil.rmtree(bdir_ded, ignore_errors=True))

        res_ded = self.run_install(env_extra={"AF_PACKAGE_ACTION": "update"}, flags={"TEST_RELEASE_VERSION": "3.0.9"})
        out_ded = res_ded.stdout + res_ded.stderr + self.read_install_log()
        self.assertIsNone(
            bystander_ded.poll(),
            f"Bystander with uid=1001 and dedicated pufferpanel gid=999 was SIGKILLed by installer; rc={res_ded.returncode}",
        )
        self.assertEqual(res_ded.returncode, 0, out_ded)

        rem_ded = self.run_remove(env_extra={"DELETE_DATA": "false"})
        out_rem_ded = rem_ded.stdout + rem_ded.stderr + self.read_remove_log()
        self.assertIsNone(
            bystander_ded.poll(),
            f"Bystander with uid=1001 and dedicated pufferpanel gid=999 was SIGKILLed by remover; rc={rem_ded.returncode}",
        )
        self.assertEqual(rem_ded.returncode, 0, out_rem_ded)

        # 2. Shared primary gid (e.g. nogroup 65534 from `adduser --system`): bystander also survives.
        driver = self.root / "mock-bin/.stateful-mock.py"
        getent = self.root / "mock-bin/getent"
        getent.unlink()
        getent.write_text(
            "#!/bin/sh\n"
            f"if [ \"$1\" = passwd ] && [ \"$2\" = pufferpanel ] && AF_MOCK_CMD=getent '{driver}' passwd pufferpanel >/dev/null 2>&1; then\n"
            f"  printf 'pufferpanel:x:999:65534::{self.root}/var/lib/pufferpanel:/usr/sbin/nologin\\n'; exit 0\n"
            "fi\n"
            f"AF_MOCK_CMD=getent exec '{driver}' \"$@\"\n",
            encoding="utf-8",
        )
        getent.chmod(0o755)

        bystander = self._spawn_owned_sleeper()
        bdir = self._fake_status(bystander.pid, "S (sleeping)", uid=101, gid=65534, groups=[65534])
        self.addCleanup(lambda: shutil.rmtree(bdir, ignore_errors=True))

        res2 = self.run_install(env_extra={"AF_PACKAGE_ACTION": "install"}, flags={"TEST_RELEASE_VERSION": "3.0.9"})
        out2 = res2.stdout + res2.stderr + self.read_install_log()
        self.assertFalse(
            bystander.poll() is not None,
            f"uid 101 / gid nogroup process was SIGKILLed on shared primary gid 65534; rc={res2.returncode}",
        )
        self.assertEqual(res2.returncode, 0, out2)

        rem = self.run_remove(env_extra={"DELETE_DATA": "false"})
        out_rem = rem.stdout + rem.stderr + self.read_remove_log()
        self.assertFalse(bystander.poll() is not None, "Remover killed bystander on shared primary gid 65534")
        self.assertEqual(rem.returncode, 0, out_rem)

        getent.unlink()
        os.symlink(driver, getent)

    def test_f1_sftp_exposure_root_marker_migration_tamper_and_rollback(self):
        ufw_path = self.root / ".mock-state/ufw.json"

        # 1. Negative case (integrator): install loopback, tamper config.json to 0.0.0.0:5657
        #    with NO marker -> rule NOT opened, rewritten to loopback + warn.
        res1 = self.run_install(flags={"TEST_RELEASE_VERSION": "3.0.8"})
        self.assertEqual(res1.returncode, 0, res1.stdout + res1.stderr)
        self.assertFalse(self.sftp_marker_file.exists())
        cfg = json.loads(self.config_file.read_text(encoding="utf-8"))
        cfg["daemon"]["sftp"]["host"] = "0.0.0.0:5657"
        self.config_file.write_text(json.dumps(cfg, indent=2), encoding="utf-8")

        res_tamper_unexposed = self.run_install(
            env_extra={"AF_PACKAGE_ACTION": "update"},
            flags={"TEST_RELEASE_VERSION": "3.0.9"},
        )
        out_unexp = res_tamper_unexposed.stdout + res_tamper_unexposed.stderr + self.read_install_log()
        self.assertEqual(res_tamper_unexposed.returncode, 0, out_unexp)
        ufw = json.loads(ufw_path.read_text()) if ufw_path.exists() else {"rules": []}
        self.assertEqual(ufw["rules"], [], "config.json alone must NEVER open the SFTP firewall")
        self.assertFalse(self.sftp_marker_file.exists())
        cfg_after = json.loads(self.config_file.read_text(encoding="utf-8"))
        self.assertEqual(cfg_after["daemon"]["sftp"]["host"], "127.0.0.1:5657")
        self.assertIn("ignoring unapproved non-loopback daemon.sftp.host", out_unexp.lower())

        # Also test tampered config.json port 31337 with no marker -> firewall untouched, loopback bind honours port.
        cfg_after["daemon"]["sftp"]["host"] = "0.0.0.0:31337"
        self.config_file.write_text(json.dumps(cfg_after, indent=2), encoding="utf-8")
        res_tamper_31337 = self.run_install(
            env_extra={"AF_PACKAGE_ACTION": "update"},
            flags={"TEST_RELEASE_VERSION": "3.0.9"},
        )
        self.assertEqual(res_tamper_31337.returncode, 0, res_tamper_31337.stdout + res_tamper_31337.stderr)
        ufw = json.loads(ufw_path.read_text()) if ufw_path.exists() else {"rules": []}
        self.assertEqual(ufw["rules"], [])
        self.assertEqual(json.loads(self.config_file.read_text())["daemon"]["sftp"]["host"], "127.0.0.1:31337")

        # 2. Fix #6 Finding 5 (LEAD): NO migration from a live firewall rule.
        #    Live tagged UFW rule (5658/tcp) + NO marker + NO explicit opt-in ->
        #    rule is CLOSED, SFTP stays loopback, NO marker written, and warning emitted.
        ufw_path.write_text(
            json.dumps({"active": True, "rules": [{"spec": "5658/tcp", "comment": "AetherFlow: pufferpanel"}]}),
            encoding="utf-8",
        )
        self.assertFalse(self.sftp_marker_file.exists())
        res_nomig = self.run_install(
            env_extra={"AF_PACKAGE_ACTION": "update"},
            flags={"TEST_RELEASE_VERSION": "3.0.9"},
        )
        out_nomig = res_nomig.stdout + res_nomig.stderr + self.read_install_log()
        self.assertEqual(res_nomig.returncode, 0, out_nomig)
        self.assertFalse(self.sftp_marker_file.exists(), "Live firewall rule without marker must NOT be migrated into marker")
        self.assertEqual(json.loads(ufw_path.read_text())["rules"], [], "Untrusted live tagged rule without marker must be closed")
        self.assertTrue(
            json.loads(self.config_file.read_text())["daemon"]["sftp"]["host"].startswith("127.0.0.1:"),
            "SFTP must stay on loopback when no marker and no explicit opt-in",
        )
        self.assertIn("closed existing aetherflow firewall rule", out_nomig.lower())

        # Explicit opt-in writes 0600 marker and opens the authorized port (5658/tcp).
        res_optin = self.run_install(
            env_extra={
                "AF_PACKAGE_ACTION": "update",
                "AF_PUFFERPANEL_EXPOSE_SFTP": "1",
                "AF_PUFFERPANEL_SFTP_PORT": "5658",
            },
            flags={"TEST_RELEASE_VERSION": "3.0.9"},
        )
        out_optin = res_optin.stdout + res_optin.stderr + self.read_install_log()
        self.assertEqual(res_optin.returncode, 0, out_optin)
        self.assertTrue(self.sftp_marker_file.exists(), "Explicit opt-in must write root-owned sftp-exposed marker")
        self.assertEqual(stat.S_IMODE(self.sftp_marker_file.stat().st_mode), 0o600)
        self.assertIn("PORT=5658", self.sftp_marker_file.read_text(encoding="utf-8"))
        self.assertEqual(
            json.loads(ufw_path.read_text())["rules"],
            [{"spec": "5658/tcp", "comment": "AetherFlow: pufferpanel"}],
        )
        self.assertEqual(json.loads(self.config_file.read_text())["daemon"]["sftp"]["host"], "0.0.0.0:5658")

        # 3. Marker present (5658) + config.json tampered to 0.0.0.0:31337 -> firewall stays 5658/tcp
        #    (NOT 31337), daemon.sftp.host rewritten back to 0.0.0.0:5658 with warning.
        cfg_m = json.loads(self.config_file.read_text(encoding="utf-8"))
        cfg_m["daemon"]["sftp"]["host"] = "0.0.0.0:31337"
        self.config_file.write_text(json.dumps(cfg_m, indent=2), encoding="utf-8")
        res_tamper_port = self.run_install(
            env_extra={"AF_PACKAGE_ACTION": "update"},
            flags={"TEST_RELEASE_VERSION": "3.0.9"},
        )
        out_tp = res_tamper_port.stdout + res_tamper_port.stderr + self.read_install_log()
        self.assertEqual(res_tamper_port.returncode, 0, out_tp)
        self.assertEqual(
            json.loads(ufw_path.read_text())["rules"],
            [{"spec": "5658/tcp", "comment": "AetherFlow: pufferpanel"}],
        )
        self.assertEqual(json.loads(self.config_file.read_text())["daemon"]["sftp"]["host"], "0.0.0.0:5658")
        self.assertIn("ignoring modified daemon.sftp.host port (31337)", out_tp.lower())

        # 4. Rollback re-opens ONLY what the marker recorded (5658), even if config.json was tampered to 31337.
        cfg_m2 = json.loads(self.config_file.read_text(encoding="utf-8"))
        cfg_m2["daemon"]["sftp"]["host"] = "0.0.0.0:31337"
        self.config_file.write_text(json.dumps(cfg_m2, indent=2), encoding="utf-8")
        self.retained_file.mkdir(parents=True, exist_ok=True)
        res_rb = self.run_install(
            env_extra={"AF_PACKAGE_ACTION": "update", "AF_PUFFERPANEL_EXPOSE_SFTP": "0"},
            flags={"TEST_RELEASE_VERSION": "3.0.9"},
        )
        shutil.rmtree(self.retained_file, ignore_errors=True)
        self.assertNotEqual(res_rb.returncode, 0)
        self.assertEqual(
            json.loads(ufw_path.read_text())["rules"],
            [{"spec": "5658/tcp", "comment": "AetherFlow: pufferpanel"}],
            "Rollback must re-open ONLY the port recorded in the root marker",
        )
        self.assertTrue(self.sftp_marker_file.exists(), "Rollback must restore the root-owned sftp-exposed marker")
        self.assertIn("PORT=5658", self.sftp_marker_file.read_text(encoding="utf-8"))

        # 5. Explicit opt-out removes marker and closes rule; explicit opt-in re-writes marker and opens new port.
        res_off = self.run_install(
            env_extra={"AF_PACKAGE_ACTION": "update", "AF_PUFFERPANEL_EXPOSE_SFTP": "0"},
            flags={"TEST_RELEASE_VERSION": "3.0.9"},
        )
        self.assertEqual(res_off.returncode, 0, res_off.stdout + res_off.stderr)
        self.assertFalse(self.sftp_marker_file.exists(), "Explicit opt-out must remove sftp-exposed marker")
        self.assertEqual(json.loads(ufw_path.read_text())["rules"], [])

        res_on = self.run_install(
            env_extra={
                "AF_PACKAGE_ACTION": "update",
                "AF_PUFFERPANEL_EXPOSE_SFTP": "1",
                "AF_PUFFERPANEL_SFTP_PORT": "5659",
            },
            flags={"TEST_RELEASE_VERSION": "3.0.9"},
        )
        self.assertEqual(res_on.returncode, 0, res_on.stdout + res_on.stderr)
        self.assertTrue(self.sftp_marker_file.exists())
        self.assertEqual(stat.S_IMODE(self.sftp_marker_file.stat().st_mode), 0o600)
        self.assertIn("PORT=5659", self.sftp_marker_file.read_text(encoding="utf-8"))
        self.assertEqual(
            json.loads(ufw_path.read_text())["rules"],
            [{"spec": "5659/tcp", "comment": "AetherFlow: pufferpanel"}],
        )

        # 6. Unsafe marker permissions (0644) fail closed in preflight before apt.
        self.sftp_marker_file.chmod(0o644)
        apt_log = self.root / ".mock-state/apt_calls.jsonl"
        apt_log.unlink(missing_ok=True)
        res_bad_m = self.run_install(
            env_extra={"AF_PACKAGE_ACTION": "update"},
            flags={"TEST_RELEASE_VERSION": "3.0.9"},
        )
        self.assertNotEqual(res_bad_m.returncode, 0)
        self.assertIn("unsafe mode", (res_bad_m.stdout + res_bad_m.stderr + self.read_install_log()).lower())
        self.assertEqual(self.read_apt_calls(), [])
        self.sftp_marker_file.chmod(0o600)

    def test_f5_runuser_kill_exec_failure_fails_closed_in_installer_and_remover(self):
        res1 = self.run_install(flags={"TEST_RELEASE_VERSION": "3.0.8"})
        self.assertEqual(res1.returncode, 0, res1.stdout + res1.stderr)

        # Installer: runuser exits 1 (exec/setuid/PAM failure) -> MUST fail closed (NOT treated as ESRCH!).
        apt_log = self.root / ".mock-state/apt_calls.jsonl"
        apt_log.unlink(missing_ok=True)
        res_fail = self.run_install(
            env_extra={"AF_PACKAGE_ACTION": "update"},
            flags={"TEST_RELEASE_VERSION": "3.0.9", "TEST_FAIL_RUNUSER_KILL": 1},
        )
        out_fail = res_fail.stdout + res_fail.stderr + self.read_install_log()
        self.assertNotEqual(res_fail.returncode, 0, f"runuser exec failure must fail closed; out={out_fail}")
        self.assertIn("primary process cleanup", out_fail.lower())
        self.assertEqual(
            [c for c in self.read_apt_calls() if any(a.endswith(".deb") for a in c)],
            [],
            "apt .deb install must not run after primary kill cleanup failure",
        )
        # Finding 9 check: pre-mutation SURVIVORS_DETECTED prints manual unmask/start recovery steps.
        self.assertIn("systemctl unmask --runtime pufferpanel.service", out_fail)

        # Remover: runuser exits 127 -> MUST fail closed before apt-get remove/purge.
        cmd_log = self.root / "commands.log"
        cmd_log.unlink(missing_ok=True)
        rem_fail = self.run_remove(
            env_extra={"DELETE_DATA": "true"},
            flags={"TEST_FAIL_RUNUSER_KILL": 127},
        )
        out_rem = rem_fail.stdout + rem_fail.stderr + self.read_remove_log()
        self.assertNotEqual(rem_fail.returncode, 0, f"Remover runuser exec failure must fail closed; out={out_rem}")
        self.assertIn("primary process cleanup", out_rem.lower())
        rem_cmds = self.read_commands().splitlines()
        self.assertFalse(any("apt-get" in ln for ln in rem_cmds), f"apt-get must not run after kill cleanup failure: {rem_cmds}")

    def test_f6_f7_f8_unicode_keys_bind_host_validation_sftp_bind_addr_and_url_redaction(self):
        # 1. Finding 6: Unicode non-ASCII keys (dİalect and daemon.data.bİnaries) refused before apt.
        self.config_file.parent.mkdir(parents=True, exist_ok=True)
        apt_log = self.root / ".mock-state/apt_calls.jsonl"
        for label, payload in (
            ("d\u0130alect", {"panel": {"database": {"d\u0130alect": "mysql"}}, "web": {"host": "127.0.0.1:8466"}}),
            ("daemon.data.b\u0130naries", {"daemon": {"data": {"b\u0130naries": "/tmp/evil"}}, "web": {"host": "127.0.0.1:8466"}}),
        ):
            self.config_file.write_text(json.dumps(payload, ensure_ascii=False), encoding="utf-8")
            apt_log.unlink(missing_ok=True)
            res = self.run_install(flags={"TEST_RELEASE_VERSION": "3.0.9"})
            out = res.stdout + res.stderr + self.read_install_log()
            self.assertNotEqual(res.returncode, 0, f"Non-ASCII key {label!r} must be refused; out={out}")
            self.assertIn("non-ascii json key", out.lower())
            self.assertEqual(self.read_apt_calls(), [])

        # 2. Finding 7a: Invalid EXISTING_WEB_HOST and EXISTING_SFTP_HOST refused in preflight before apt.
        for label, payload in (
            ("web.host", {"web": {"host": "evil.example.com:8466"}}),
            ("daemon.sftp.host", {"web": {"host": "127.0.0.1:8466"}, "daemon": {"sftp": {"host": "evil.example.com:5657"}}}),
        ):
            self.config_file.write_text(json.dumps(payload), encoding="utf-8")
            apt_log.unlink(missing_ok=True)
            res = self.run_install(flags={"TEST_RELEASE_VERSION": "3.0.9"})
            out = res.stdout + res.stderr + self.read_install_log()
            self.assertNotEqual(res.returncode, 0, f"Invalid {label} must be refused before apt; out={out}")
            self.assertIn("invalid bind host", out.lower())
            self.assertEqual(self.read_apt_calls(), [])

        # 3. Finding 8 (Fix #6): redact_db_url_stdin never echoes host/path/user/query at all —
        #    logs only dialect/scheme and "<redacted>" across URI, Go MySQL DSN, and KV DSN forms.
        for dsn, forbidden, expected in (
            (
                "postgres://u:pa#ss@h/db?tok=SecretQ",
                ["pa#ss", "u:pa", "SecretQ", "h/db"],
                "postgres:<redacted>",
            ),
            (
                "admin:MySqlSecret99@tcp(10.0.0.1:3306)/pp?allowAllFiles=true",
                ["admin", "MySqlSecret99", "10.0.0.1", "3306", "allowAllFiles"],
                "sqlite3:<redacted>",
            ),
            (
                "host=10.0.0.2 user=dbadmin password=KvSecret88 dbname=pp",
                ["10.0.0.2", "dbadmin", "KvSecret88", "dbname"],
                "sqlite3:<redacted>",
            ),
        ):
            self.config_file.write_text(
                json.dumps({
                    "panel": {"database": {"dialect": "sqlite3", "url": dsn}},
                    "web": {"host": "127.0.0.1:8466"},
                }),
                encoding="utf-8",
            )
            res_red = self.run_install(flags={"TEST_RELEASE_VERSION": "3.0.9"})
            out_red = res_red.stdout + res_red.stderr + self.read_install_log()
            self.assertNotEqual(res_red.returncode, 0)
            for secret_piece in forbidden:
                self.assertNotIn(secret_piece, out_red, f"DSN piece {secret_piece!r} leaked in output for {dsn!r}")
            self.assertIn(expected, out_red)

        # 4. Finding 7b: Loopback SFTP mode verifies SFTP bound address (rejects wildcard SFTP bind).
        self.config_file.unlink()
        res_sftp_bad = self.run_install(
            flags={"TEST_RELEASE_VERSION": "3.0.9", "TEST_SFTP_BIND_ADDR": "0.0.0.0"},
        )
        out_sftp = res_sftp_bad.stdout + res_sftp_bad.stderr + self.read_install_log()
        self.assertNotEqual(res_sftp_bad.returncode, 0, f"Wildcard SFTP bind in loopback mode must fail; out={out_sftp}")
        self.assertIn("unexpected local address ::", out_sftp.lower())
        self.assertIn("5657", out_sftp)

    def test_gaps_fresh_rollback_with_survivors_and_fd_restore_safety(self):
        # Gap 1: Fresh-install rollback with survivors does NO apt-get purge/remove, NO userdel, NO safe_rm_rf.
        stubborn = self._spawn_owned_sleeper()
        apt_log = self.root / ".mock-state/apt_calls.jsonl"
        stop = threading.Event()
        planted = {}

        def plant_after_main_apt():
            while not stop.is_set():
                if apt_log.exists() and "pufferpanel_3.0.9" in apt_log.read_text(encoding="utf-8"):
                    planted["dir"] = self._fake_status(stubborn.pid, "D (disk sleep)")
                    break
                time.sleep(0.002)

        t = threading.Thread(target=plant_after_main_apt, daemon=True)
        t.start()
        try:
            res = self.run_install(
                flags={"TEST_RELEASE_VERSION": "3.0.9", "TEST_FAIL_READY": True},
            )
        finally:
            stop.set()
            t.join(timeout=5)
            if "dir" in planted:
                shutil.rmtree(planted["dir"], ignore_errors=True)

        out = res.stdout + res.stderr + self.read_install_log()
        self.assertNotEqual(res.returncode, 0)
        self.assertIn("rollback halted", out.lower())
        cmds = self.read_commands().splitlines()
        self.assertFalse(any(ln.startswith("apt-get purge") or ln.startswith("apt-get remove") for ln in cmds), cmds)
        self.assertFalse(any(ln.startswith("userdel ") or ln.startswith("groupdel ") for ln in cmds), cmds)
        self.assertTrue((self.root / "var/lib/pufferpanel").is_dir(), "DATA_DIR must not be safe_rm_rf'd with survivors")
        self.assertTrue((self.root / "etc/pufferpanel").is_dir(), "CONFIG_DIR must not be safe_rm_rf'd with survivors")
        svc = json.loads((self.root / ".mock-state/service.json").read_text())
        self.assertTrue(svc["masked"], "Service must stay runtime-masked when fresh-install rollback sees survivors")

        # Gap 2: fd_restore_or_unlink_in_service_dir refuses foreign-owned parent, symlinked parent, and non-regular sibling.
        src_text = self.installer.read_text(encoding="utf-8")
        start_idx = src_text.index("fd_restore_or_unlink_in_service_dir() {")
        end_idx = src_text.index("\nrestore_config_and_db_from_snapshot()", start_idx)
        fn_src = f'APP_USER="pufferpanel"\n{src_text[start_idx:end_idx]}\n'

        def run_fd_helper(args):
            return subprocess.run(
                ["bash", "-c", fn_src + 'fd_restore_or_unlink_in_service_dir "$@"', "bash", *args],
                capture_output=True,
                text=True,
                timeout=30,
            )

        snap_src = self.root / "snap_src.txt"
        snap_src.write_text("snap-data\n", encoding="utf-8")

        # 2a. Foreign-owned parent (/etc is owned by uid 0 != non-root test euid).
        if os.geteuid() != 0:
            r_foreign = run_fd_helper(["unlink", "/etc", "nonexistent-af-test-file"])
            self.assertNotEqual(r_foreign.returncode, 0)
            self.assertIn("unexpected owner", (r_foreign.stdout + r_foreign.stderr).lower())

        # 2b. Symlinked parent directory.
        real_parent = self.root / "fd_real_parent"
        real_parent.mkdir(parents=True, exist_ok=True)
        sym_parent = self.root / "fd_sym_parent"
        os.symlink(real_parent, sym_parent)
        r_sym = run_fd_helper(["restore", str(sym_parent), "config.json", str(snap_src), "0600"])
        self.assertNotEqual(r_sym.returncode, 0)
        self.assertIn("cannot safely open directory", (r_sym.stdout + r_sym.stderr).lower())

        # 2c. Non-regular sibling (FIFO and symlink) on unlink.
        fifo_path = real_parent / "sibling_fifo"
        os.mkfifo(fifo_path)
        r_fifo = run_fd_helper(["unlink", str(real_parent), "sibling_fifo"])
        self.assertNotEqual(r_fifo.returncode, 0)
        self.assertIn("non-regular file or symlink", (r_fifo.stdout + r_fifo.stderr).lower())
        self.assertTrue(fifo_path.exists())

        sym_sib = real_parent / "sibling_link"
        os.symlink(snap_src, sym_sib)
        r_link = run_fd_helper(["unlink", str(real_parent), "sibling_link"])
        self.assertNotEqual(r_link.returncode, 0)
        self.assertIn("non-regular file or symlink", (r_link.stdout + r_link.stderr).lower())
        self.assertTrue(sym_sib.is_symlink())

    # ------------------------------------------------------------------ Re-audit #6 & Fix #6 regressions

    def test_fix6_account_validation_refuses_uid0_gid0_and_duplicate_uid(self):
        res1 = self.run_install(flags={"TEST_RELEASE_VERSION": "3.0.8"})
        self.assertEqual(res1.returncode, 0, res1.stdout + res1.stderr)
        users_path = self.root / ".mock-state/users.json"
        orig_users = users_path.read_text(encoding="utf-8")

        cases = [
            ("uid_0", {"passwd_uids": {"pufferpanel": 0}, "passwd_gids": {"pufferpanel": 999}}, "uid 0/root"),
            ("gid_0", {"passwd_uids": {"pufferpanel": 999}, "passwd_gids": {"pufferpanel": 0}}, "gid 0/root"),
            (
                "dup_uid",
                {
                    "passwd_uids": {"pufferpanel": 999},
                    "passwd_gids": {"pufferpanel": 999},
                    "extra_passwd": ["sharedalias:x:999:1005::/home/sharedalias:/bin/sh"],
                },
                "shared with another passwd entry",
            ),
        ]
        for label, updates, expected_msg in cases:
            data = json.loads(orig_users)
            data.pop("passwd_uids", None)
            data.pop("passwd_gids", None)
            data.pop("extra_passwd", None)
            data.update(updates)
            users_path.write_text(json.dumps(data), encoding="utf-8")

            # Installer must refuse BEFORE any mutation (no apt or systemctl stop/mask).
            cmd_log = self.root / "commands.log"
            cmd_log.unlink(missing_ok=True)
            apt_log = self.root / ".mock-state/apt_calls.jsonl"
            apt_log.unlink(missing_ok=True)
            res_i = self.run_install(env_extra={"AF_PACKAGE_ACTION": "update"}, flags={"TEST_RELEASE_VERSION": "3.0.9"})
            out_i = res_i.stdout + res_i.stderr + self.read_install_log()
            self.assertNotEqual(res_i.returncode, 0, f"Installer must refuse {label}; out={out_i}")
            self.assertIn(expected_msg, out_i.lower())
            self.assertEqual(self.read_apt_calls(), [], f"No apt calls allowed on {label}")
            cmds_i = self.read_commands().splitlines()
            self.assertFalse(any(ln.startswith("systemctl ") for ln in cmds_i), f"No systemctl mutation allowed on {label}: {cmds_i}")

            # Remover must also refuse BEFORE any mutation (no systemctl or apt-get).
            cmd_log.unlink(missing_ok=True)
            res_r = self.run_remove(env_extra={"DELETE_DATA": "false"})
            out_r = res_r.stdout + res_r.stderr + self.read_remove_log()
            self.assertNotEqual(res_r.returncode, 0, f"Remover must refuse {label}; out={out_r}")
            self.assertIn(expected_msg, out_r.lower())
            cmds_r = self.read_commands().splitlines()
            self.assertFalse(any(ln.startswith("systemctl ") or ln.startswith("apt-get ") for ln in cmds_r), f"No mutation allowed on remover {label}: {cmds_r}")

        users_path.write_text(orig_users, encoding="utf-8")

    def test_fix6_single_kill_helper_setpriv_self_check_prlimit_and_stderr_logging(self):
        res1 = self.run_install(flags={"TEST_RELEASE_VERSION": "3.0.8"})
        self.assertEqual(res1.returncode, 0, res1.stdout + res1.stderr)

        uid_kill_log = self.root / ".mock-state/uid_kill_calls.jsonl"
        prlimit_log = self.root / ".mock-state/prlimit_calls.log"
        uid_kill_log.unlink(missing_ok=True)
        prlimit_log.unlink(missing_ok=True)

        # 1. Preferred setpriv branch runs, runs ONCE per sweep (not a 10-iteration loop),
        #    prlimit targets $BASHPID (== prlimit's own PPID, NOT parent installer $$),
        #    and sanitized helper stderr is logged to $LOGFILE (control chars stripped).
        res2 = self.run_install(
            env_extra={"AF_PACKAGE_ACTION": "update"},
            flags={
                "TEST_RELEASE_VERSION": "3.0.9",
                "TEST_KILL_HELPER_STDERR": "\x1b[31mhelper-diag-note\x1b[0m\n",
            },
        )
        out2 = res2.stdout + res2.stderr + self.read_install_log()
        self.assertEqual(res2.returncode, 0, out2)

        kill_calls = self.read_uid_kill_calls()
        self.assertEqual(len(kill_calls), 2, f"Expected exactly 2 single-shot sweeps (pre-snapshot + pre-apt), got {len(kill_calls)}: {kill_calls}")
        for rec in kill_calls:
            self.assertEqual(rec.get("tool"), "setpriv", f"Preferred setpriv branch must run: {rec}")
            self.assertIn("--reuid=999", rec.get("args", []))
            self.assertIn("--regid=999", rec.get("args", []))
            self.assertIn("--clear-groups", rec.get("args", []))
            self.assertEqual(rec.get("sub_cmd", [])[-2:], ["999", "999"])

        self.assertTrue(prlimit_log.exists(), "Expected prlimit invocation log")
        pr_lines = [ln.strip() for ln in prlimit_log.read_text(encoding="utf-8").splitlines() if ln.strip()]
        self.assertEqual(len(pr_lines), 2, f"Expected 2 prlimit calls matching 2 single-shot helpers: {pr_lines}")
        for ln in pr_lines:
            # Format: ppid=<subshell_pid> args=--nproc=unlimited --pid=<target_pid>
            self.assertIn("--nproc=unlimited", ln)
            parts = dict(tok.split("=", 1) for tok in ln.split() if "=" in tok)
            self.assertIn("--pid", parts, f"Expected --pid=<BASHPID> in prlimit args: {ln}")
            self.assertEqual(
                parts["ppid"],
                parts["--pid"],
                f"prlimit --pid must target subshell $BASHPID (prlimit's PPID), never parent $$: {ln}",
            )

        install_log = self.read_install_log()
        self.assertIn("helper-diag-note", install_log, "Helper stderr must be logged (sanitized) instead of /dev/null")
        self.assertNotIn("\x1b[31m", install_log, "ANSI escape sequences in helper stderr must be sanitized")

        # 2. Verify runuser fallback still works and logs sanitized stderr when setpriv is absent.
        setpriv_mock = self.root / "mock-bin/setpriv"
        setpriv_target = os.readlink(setpriv_mock)
        setpriv_mock.unlink()
        try:
            uid_kill_log.unlink(missing_ok=True)
            res_fb = self.run_install(
                env_extra={"AF_PACKAGE_ACTION": "update"},
                flags={"TEST_RELEASE_VERSION": "3.0.9", "TEST_FAIL_RUNUSER_KILL": 4},
            )
            self.assertNotEqual(res_fb.returncode, 0)
            fb_calls = self.read_uid_kill_calls()
            self.assertTrue(fb_calls and fb_calls[0].get("tool") == "runuser", f"Expected runuser fallback: {fb_calls}")
            self.assertIn("simulated exec/privilege failure", self.read_install_log().lower())
        finally:
            os.symlink(setpriv_target, setpriv_mock)

        # 3. Directly verify the embedded Python kill helper's /proc/self/status self-check
        #    in BOTH installer and remover: mismatched uid/gid or uid 0 exits 4 BEFORE os.kill.
        for script_path in (self.installer, self.remover):
            src = script_path.read_text(encoding="utf-8")
            marker = "local _kill_helper='"
            start = src.index(marker) + len(marker)
            end = src.index("\n        local _k_rc=", start)
            helper_code = src[start:end].rstrip().rstrip("'")
            for bad_args in (["0", "0"], ["999999", "999999"]):
                r = subprocess.run(
                    ["python3", "-I", "-c", helper_code, *bad_args],
                    capture_output=True,
                    text=True,
                    timeout=15,
                )
                self.assertEqual(r.returncode, 4, f"{script_path.name} kill helper must exit 4 on {bad_args}: {r.stdout + r.stderr}")
                self.assertTrue(
                    "invalid target" in r.stderr.lower() or "privilege drop verification failed" in r.stderr.lower(),
                    f"Expected self-check error message, got: {r.stderr!r}",
                )

        # 4. Verify parent RLIMIT_NPROC is never raised by the subshell ulimit/prlimit pattern.
        r_lim = subprocess.run(
            [
                "bash",
                "-c",
                "cur=$(ulimit -Su); "
                "if [ \"$cur\" != unlimited ] && [ \"$cur\" -gt 256 ] 2>/dev/null; then "
                "  target=$((cur - 10)); ulimit -Su \"$target\"; "
                "else target=\"$cur\"; fi; "
                "before=$(ulimit -Su); "
                "( ulimit -Su unlimited 2>/dev/null || true ); "
                "after=$(ulimit -Su); "
                "printf '%s:%s' \"$before\" \"$after\"",
            ],
            capture_output=True,
            text=True,
            timeout=15,
        )
        self.assertEqual(r_lim.returncode, 0, r_lim.stderr)
        before_lim, after_lim = r_lim.stdout.strip().split(":", 1)
        self.assertEqual(before_lim, after_lim, "Subshell ulimit must not mutate parent RLIMIT_NPROC")

    def test_fix6_daemon_enable_false_and_non_bool_refusal(self):
        ufw_path = self.root / ".mock-state/ufw.json"
        res1 = self.run_install(
            env_extra={"AF_PUFFERPANEL_EXPOSE_SFTP": "1", "AF_PUFFERPANEL_SFTP_PORT": "5658"},
            flags={"TEST_RELEASE_VERSION": "3.0.8"},
        )
        self.assertEqual(res1.returncode, 0, res1.stdout + res1.stderr)
        self.assertTrue(self.sftp_marker_file.exists())
        self.assertEqual(
            json.loads(ufw_path.read_text())["rules"],
            [{"spec": "5658/tcp", "comment": "AetherFlow: pufferpanel"}],
        )

        # 1. Non-boolean daemon.enable refused in preflight before apt.
        cfg = json.loads(self.config_file.read_text(encoding="utf-8"))
        cfg.setdefault("daemon", {})["enable"] = "false"
        self.config_file.write_text(json.dumps(cfg, indent=2), encoding="utf-8")
        apt_log = self.root / ".mock-state/apt_calls.jsonl"
        apt_log.unlink(missing_ok=True)
        res_bad = self.run_install(env_extra={"AF_PACKAGE_ACTION": "update"}, flags={"TEST_RELEASE_VERSION": "3.0.9"})
        out_bad = res_bad.stdout + res_bad.stderr + self.read_install_log()
        self.assertNotEqual(res_bad.returncode, 0)
        self.assertIn("expected json boolean for key 'daemon.enable'", out_bad.lower())
        self.assertEqual(self.read_apt_calls(), [])

        # 2. daemon.enable: false + AF_PUFFERPANEL_EXPOSE_SFTP=1 refused before apt with clear error.
        cfg["daemon"]["enable"] = False
        self.config_file.write_text(json.dumps(cfg, indent=2), encoding="utf-8")
        apt_log.unlink(missing_ok=True)
        res_exp = self.run_install(
            env_extra={"AF_PACKAGE_ACTION": "update", "AF_PUFFERPANEL_EXPOSE_SFTP": "1"},
            flags={"TEST_RELEASE_VERSION": "3.0.9"},
        )
        out_exp = res_exp.stdout + res_exp.stderr + self.read_install_log()
        self.assertNotEqual(res_exp.returncode, 0)
        self.assertIn("daemon.enable is false", out_exp.lower())
        self.assertEqual(self.read_apt_calls(), [])

        # 3. daemon.enable: false without AF_PUFFERPANEL_EXPOSE_SFTP=1 -> update succeeds
        #    even though no SFTP socket is listening, closes SFTP firewall rule, and removes marker.
        res_ok = self.run_install(
            env_extra={"AF_PACKAGE_ACTION": "update"},
            flags={"TEST_RELEASE_VERSION": "3.0.9"},
        )
        out_ok = res_ok.stdout + res_ok.stderr + self.read_install_log()
        self.assertEqual(res_ok.returncode, 0, out_ok)
        self.assertFalse(self.sftp_marker_file.exists(), "Marker must be removed when daemon.enable is false")
        self.assertEqual(json.loads(ufw_path.read_text())["rules"], [], "SFTP firewall rule must be closed when daemon.enable is false")

    def test_fix6_rollback_with_survivors_restores_and_unlinks_sftp_marker(self):
        ufw_path = self.root / ".mock-state/ufw.json"

        # Case A: Marker existed (PORT=5658). Update with AF_PUFFERPANEL_EXPOSE_SFTP=0 unlinks
        # marker & closes firewall, then fails at write_lock (retained dir) while a survivor exists ->
        # rollback MUST restore BOTH firewall (5658/tcp) AND marker (PORT=5658, 0600) even with survivors!
        res1 = self.run_install(
            env_extra={"AF_PUFFERPANEL_EXPOSE_SFTP": "1", "AF_PUFFERPANEL_SFTP_PORT": "5658"},
            flags={"TEST_RELEASE_VERSION": "3.0.8"},
        )
        self.assertEqual(res1.returncode, 0, res1.stdout + res1.stderr)
        self.assertTrue(self.sftp_marker_file.exists())

        stubborn = self._spawn_owned_sleeper()
        stop = threading.Event()
        planted = {}

        def plant_after_marker_unlinked():
            while not stop.is_set():
                if not self.sftp_marker_file.exists():
                    planted["dir"] = self._fake_status(stubborn.pid, "D (disk sleep)")
                    break
                time.sleep(0.002)

        self.retained_file.mkdir(parents=True, exist_ok=True)
        t = threading.Thread(target=plant_after_marker_unlinked, daemon=True)
        t.start()
        try:
            res_rb_a = self.run_install(
                env_extra={"AF_PACKAGE_ACTION": "update", "AF_PUFFERPANEL_EXPOSE_SFTP": "0"},
                flags={"TEST_RELEASE_VERSION": "3.0.9"},
            )
        finally:
            stop.set()
            t.join(timeout=5)
            shutil.rmtree(self.retained_file, ignore_errors=True)
            if "dir" in planted:
                shutil.rmtree(planted["dir"], ignore_errors=True)

        out_a = res_rb_a.stdout + res_rb_a.stderr + self.read_install_log()
        self.assertNotEqual(res_rb_a.returncode, 0)
        self.assertIn("rollback halted", out_a.lower())
        self.assertEqual(
            json.loads(ufw_path.read_text())["rules"],
            [{"spec": "5658/tcp", "comment": "AetherFlow: pufferpanel"}],
        )
        self.assertTrue(self.sftp_marker_file.exists(), "Rollback with survivors must restore pre-existing sftp-exposed marker")
        self.assertEqual(stat.S_IMODE(self.sftp_marker_file.stat().st_mode), 0o600)
        self.assertIn("PORT=5658", self.sftp_marker_file.read_text(encoding="utf-8"))
        self.assertTrue(json.loads((self.root / ".mock-state/service.json").read_text())["masked"])

        # Case B: No marker existed. Update with AF_PUFFERPANEL_EXPOSE_SFTP=1 writes marker & opens
        # firewall, then fails at write_lock while a survivor exists -> rollback MUST close firewall
        # AND unlink the newly written marker!
        res_off = self.run_install(
            env_extra={"AF_PACKAGE_ACTION": "update", "AF_PUFFERPANEL_EXPOSE_SFTP": "0"},
            flags={"TEST_RELEASE_VERSION": "3.0.9"},
        )
        self.assertEqual(res_off.returncode, 0, res_off.stdout + res_off.stderr)
        self.assertFalse(self.sftp_marker_file.exists())

        stubborn2 = self._spawn_owned_sleeper()
        stop2 = threading.Event()
        planted2 = {}

        def plant_after_marker_created():
            while not stop2.is_set():
                if self.sftp_marker_file.exists():
                    planted2["dir"] = self._fake_status(stubborn2.pid, "D (disk sleep)")
                    break
                time.sleep(0.002)

        self.retained_file.mkdir(parents=True, exist_ok=True)
        t2 = threading.Thread(target=plant_after_marker_created, daemon=True)
        t2.start()
        try:
            res_rb_b = self.run_install(
                env_extra={"AF_PACKAGE_ACTION": "update", "AF_PUFFERPANEL_EXPOSE_SFTP": "1", "AF_PUFFERPANEL_SFTP_PORT": "5659"},
                flags={"TEST_RELEASE_VERSION": "3.0.9"},
            )
        finally:
            stop2.set()
            t2.join(timeout=5)
            shutil.rmtree(self.retained_file, ignore_errors=True)
            if "dir" in planted2:
                shutil.rmtree(planted2["dir"], ignore_errors=True)

        out_b = res_rb_b.stdout + res_rb_b.stderr + self.read_install_log()
        self.assertNotEqual(res_rb_b.returncode, 0)
        self.assertIn("rollback halted", out_b.lower())
        self.assertEqual(json.loads(ufw_path.read_text())["rules"], [])
        self.assertFalse(self.sftp_marker_file.exists(), "Rollback with survivors must unlink newly created sftp-exposed marker")

    def test_fix6_canonical_wildcard_hosts_foreign_v6_wildcard_marker_dir_and_remove_retention(self):
        ufw_path = self.root / ".mock-state/ufw.json"

        # 1. Finding 9c: /etc/aetherflow-pufferpanel exists with mode 0755 and NO marker file ->
        #    preflight MUST NOT fail on directory permissions.
        self.initial_creds_dir.mkdir(parents=True, exist_ok=True)
        self.initial_creds_dir.chmod(0o755)
        self.assertFalse(self.sftp_marker_file.exists())
        res1 = self.run_install(flags={"TEST_RELEASE_VERSION": "3.0.8"})
        self.assertEqual(res1.returncode, 0, res1.stdout + res1.stderr + self.read_install_log())

        # 2. Finding 7: Unspecified web.host forms ([::0], [0:0:0:0:0:0:0:0], [::ffff:0.0.0.0])
        #    coming from config.json (not explicit AF_BIND_ADDRESS) are rewritten to 127.0.0.1.
        for raw_host in ("[::0]:8466", "[0:0:0:0:0:0:0:0]:8466", "[::ffff:0.0.0.0]:8466"):
            cfg = json.loads(self.config_file.read_text(encoding="utf-8"))
            cfg["web"]["host"] = raw_host
            self.config_file.write_text(json.dumps(cfg, indent=2), encoding="utf-8")
            res_w = self.run_install(
                env_extra={"AF_PACKAGE_ACTION": "update"},
                flags={"TEST_RELEASE_VERSION": "3.0.9"},
            )
            self.assertEqual(res_w.returncode, 0, f"Failed for config web.host={raw_host}: " + res_w.stdout + res_w.stderr)
            cfg_after = json.loads(self.config_file.read_text(encoding="utf-8"))
            self.assertEqual(cfg_after["web"]["host"], "127.0.0.1:8466", f"Unspecified {raw_host} must be rewritten to 127.0.0.1:8466")

        # 3. Finding 10b: Foreign [::] listener when BIND_HOST is a specific non-loopback IP -> refused!
        #    3a. Pre-start foreign [::] listener on port 8466 when AF_BIND_ADDRESS=192.0.2.10.
        self._inject_foreign_listener(8466, addr="::", pid=9999, inode=99991)
        res_pre_v6 = self.run_install(
            env_extra={"AF_PACKAGE_ACTION": "update", "AF_BIND_ADDRESS": "192.0.2.10", "AF_APP_PORT": "8466"},
            flags={
                "TEST_RELEASE_VERSION": "3.0.9",
                "TEST_FOREIGN_LISTENER_PORT": 8466,
                "TEST_FOREIGN_LISTENER_ADDR": "::",
            },
        )
        out_pre_v6 = res_pre_v6.stdout + res_pre_v6.stderr + self.read_install_log()
        self.assertNotEqual(res_pre_v6.returncode, 0, f"Pre-start foreign [::] listener must be refused for LAN bind; out={out_pre_v6}")
        self.assertIn("foreign process", out_pre_v6.lower())

        # Clear the injected pre-start foreign [::] listener before testing post-start dual listener.
        (self.proc_root / "net/tcp6").write_text(TCP_HEADER, encoding="utf-8")
        shutil.rmtree(self.proc_root / "9999", ignore_errors=True)

        #    3b. Post-start dual listener (unit on 192.0.2.10 + foreign on [::]) -> refused by af_listener_owned_by_unit!
        res_post_v6 = self.run_install(
            env_extra={"AF_PACKAGE_ACTION": "update", "AF_BIND_ADDRESS": "192.0.2.10", "AF_APP_PORT": "8466"},
            flags={
                "TEST_RELEASE_VERSION": "3.0.9",
                "TEST_DUAL_LISTENER_AFTER_START": True,
                "TEST_DUAL_LISTENER_FOREIGN_ADDR": "::",
            },
        )
        out_post_v6 = res_post_v6.stdout + res_post_v6.stderr + self.read_install_log()
        self.assertNotEqual(res_post_v6.returncode, 0, f"Post-start foreign [::] listener must be refused for LAN bind; out={out_post_v6}")
        self.assertIn("not exclusively owned", out_post_v6.lower())

        # Clear the dual-listener foreign [::] socket written during step 3b's rollback restart.
        (self.proc_root / "net/tcp6").write_text(TCP_HEADER, encoding="utf-8")
        shutil.rmtree(self.proc_root / "9999", ignore_errors=True)

        # 4. Finding 9d: Normal remove (DELETE_DATA=false) keeps sftp-exposed (while closing firewall),
        #    reinstall re-opens SFTP from it; purge (DELETE_DATA=true) removes sftp-exposed.
        res_exp = self.run_install(
            env_extra={"AF_PACKAGE_ACTION": "update", "AF_PUFFERPANEL_EXPOSE_SFTP": "1", "AF_PUFFERPANEL_SFTP_PORT": "5658"},
            flags={"TEST_RELEASE_VERSION": "3.0.9"},
        )
        self.assertEqual(res_exp.returncode, 0, res_exp.stdout + res_exp.stderr)
        self.assertTrue(self.sftp_marker_file.exists())

        rem_keep = self.run_remove(env_extra={"DELETE_DATA": "false"})
        self.assertEqual(rem_keep.returncode, 0, rem_keep.stdout + rem_keep.stderr)
        self.assertTrue(self.sftp_marker_file.exists(), "Normal remove must retain sftp-exposed marker")
        self.assertEqual(json.loads(ufw_path.read_text())["rules"], [], "Normal remove must close SFTP firewall rule")

        # Reinstall without AF_PUFFERPANEL_EXPOSE_SFTP re-opens SFTP from retained marker.
        res_re = self.run_install(flags={"TEST_RELEASE_VERSION": "3.0.9"})
        self.assertEqual(res_re.returncode, 0, res_re.stdout + res_re.stderr)
        self.assertEqual(
            json.loads(ufw_path.read_text())["rules"],
            [{"spec": "5658/tcp", "comment": "AetherFlow: pufferpanel"}],
            "Reinstall must re-open SFTP from retained sftp-exposed marker",
        )

        # Purge (DELETE_DATA=true) removes sftp-exposed and /etc/aetherflow-pufferpanel.
        rem_purge = self.run_remove(env_extra={"DELETE_DATA": "true"})
        self.assertEqual(rem_purge.returncode, 0, rem_purge.stdout + rem_purge.stderr)
        self.assertFalse(self.sftp_marker_file.exists(), "Purge must remove sftp-exposed marker")
        self.assertFalse(self.initial_creds_dir.exists(), "Purge must remove /etc/aetherflow-pufferpanel")

    def test_default_paths_are_rewritable_without_env_overrides(self):
        installer_src = INSTALL_SCRIPT.read_text(encoding="utf-8")
        remover_src = REMOVE_SCRIPT.read_text(encoding="utf-8")
        for label, src in (("installpackage-pufferpanel", installer_src), ("removepackage-pufferpanel", remover_src)):
            for forbidden in (
                ":-/var/lib/aetherflow",
                ":-/var/log/aetherflow",
                ":-/install",
                ":-/var/tmp",
                ":-/etc/apache2",
            ):
                self.assertNotIn(
                    forbidden,
                    src,
                    f"{label} must assign default paths to plain variables before parameter expansion so fixture path rewriting captures them",
                )
        self.assertIn('DEFAULT_MASTER_CREDS_FILE="/var/lib/aetherflow/.master.creds"', installer_src)
        self.assertIn('DEFAULT_LOGFILE="/var/log/aetherflow/install-${PACKAGE_NAME}.log"', installer_src)
        self.assertIn('DEFAULT_LOCK_DIR="/install"', installer_src)
        self.assertIn('local default_probe_tmp_base="/var/tmp"', installer_src)
        self.assertIn('local default_apache_root="/etc/apache2"', installer_src)
        self.assertIn('DEFAULT_SCRATCH_ROOT="/var/tmp"', installer_src)
        self.assertIn('DEFAULT_LOGFILE="/var/log/aetherflow/remove-${PACKAGE_NAME}.log"', remover_src)


@unittest.skipUnless(os.name == "posix" and shutil.which("bash"), "Requires POSIX Bash")
class PufferPanelCatalogLifecycleContract(unittest.TestCase):
    assert_catalog_package_lifecycle = matrix.CatalogLifecycleMatrix.assert_catalog_package_lifecycle
    verify_active_state = matrix.CatalogLifecycleMatrix.verify_active_state
    verify_version_receipts_removed = matrix.CatalogLifecycleMatrix.verify_version_receipts_removed

    def test_catalog_lifecycle_contract(self):
        self.assert_catalog_package_lifecycle("pufferpanel")


if __name__ == "__main__":
    unittest.main()
