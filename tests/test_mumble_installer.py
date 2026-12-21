#!/usr/bin/env python3
"""Isolated hermetic unit tests for the Mumble Server Marketplace installer and remover.

Exercises the real `installpackage-mumble` and `removepackage-mumble` scripts rebased
into a disposable temporary root under `/var/tmp` with fast mocked host commands
(`apt-get`, `dpkg-query`, `debconf-set-selections`, `systemctl`, `ss`, `runuser`, `ufw`,
`iptables`/`ip6tables`, `mumble-server`/`murmurd`, and user-management commands).
Never touches live host files, services, or firewall rules.
"""

from __future__ import annotations

import json
import os
from pathlib import Path
import re
import shlex
import shutil
import socket
import sqlite3
import struct
import subprocess
import sys
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[1]
INSTALL_SCRIPT = ROOT / "packages/package/install/installpackage-mumble"
REMOVE_SCRIPT = ROOT / "packages/package/remove/removepackage-mumble"

sys.path.insert(0, str(Path(__file__).resolve().parent))
from installer_test_helpers import (  # noqa: E402
    installer_common_functions,
    replace_paths_once,
)
from test_package_firewall_ports import (  # noqa: E402
    _host_path_snapshot,
    _make_stateful_iptables_stub,
    _make_stateful_ufw_stub,
)
import test_marketplace_catalog_lifecycle_matrix as matrix  # noqa: E402

# Cache static script sources & extracted common.sh helpers once at import time
_CACHED_INSTALL_SOURCE = INSTALL_SCRIPT.read_text(encoding="utf-8")
_CACHED_REMOVE_SOURCE = REMOVE_SCRIPT.read_text(encoding="utf-8")
_CACHED_COMMON_HELPERS = installer_common_functions(
    "write_config_file",
    "set_config_file_mode",
    "set_config_value",
    "purge_systemd_unit",
    "purge_system_user",
    "purge_app_backups",
    "lock_path",
    "retained_lock_path",
    "legacy_swizzin_lock_path",
    "remove_legacy_swizzin_lock",
    "has_lock",
    "write_lock",
    "remove_lock",
    "report_progress",
)

DEBIAN13_INI_TEMPLATE = """\
; Mumble Server 1.5 configuration (Debian 13 / Ubuntu 24.04 style)
database=
;dbus=session
ice="tcp -h 127.0.0.1 -p 6502"
;icesecretread=
icesecretwrite=
;grpc="127.0.0.1:50051"
;logfile=mumble-server.log
;pidfile=/run/mumble-server/mumble-server.pid
welcometext="<br />Welcome to this server running <b>Mumble</b>.<br />Enjoy your stay!<br />"
port=64738
;host=
serverpassword=
bandwidth=558000
users=100
allowping=true
;uname=

[Ice]
Ice.Warn.UnknownProperties=1
Ice.MessageSizeMax=65536
"""

DEBIAN12_INI_TEMPLATE = """\
; Mumble Server 1.3 configuration (Debian 12 / Ubuntu 22.04 style)
database=/var/lib/mumble-server/mumble-server.sqlite
dbus=system
#ice="tcp -h 127.0.0.1 -p 6502"
;icesecretread=
icesecretwrite=
grpc="127.0.0.1:50051"
logfile=/var/log/mumble-server/mumble-server.log
pidfile=/run/mumble-server/mumble-server.pid
welcometext="<br />Welcome to this server running <b>Murmur</b>.<br />Enjoy your stay!<br />"
port=64738
;host=
serverpassword=
bandwidth=72000
users=100
allowping=true
uname=mumble-server

[Ice]
Ice.Warn.UnknownProperties=1
Ice.MessageSizeMax=65536
"""

ENV_ALLOWLIST = ("PATH", "HOME", "LANG", "LC_ALL", "TMPDIR")


def _write_executable(path: Path, body: str) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(body, encoding="utf-8")
    path.chmod(0o755)


def _read_sqlite_superuser(db_path: Path) -> str | None:
    if not db_path.is_file():
        return None
    conn = sqlite3.connect(str(db_path))
    try:
        cur = conn.cursor()
        cur.execute("SELECT pw FROM users WHERE user_id = 0 LIMIT 1")
        row = cur.fetchone()
        return row[0] if row else None
    finally:
        conn.close()


def _encode_proc_ipv4(ip: str) -> str:
    val = struct.unpack("=I", socket.inet_pton(socket.AF_INET, ip))[0]
    return f"{val:08X}"


def _encode_proc_ipv6(ip: str) -> str:
    raw = socket.inet_pton(socket.AF_INET6, ip)
    words = struct.unpack("=4I", raw)
    return "".join(f"{w:08X}" for w in words)


def _qt_qsettings_parse_ini_value(raw_line_value: str) -> tuple[bool, str | list[str] | None]:
    """Faithful Python re-implementation of Qt QSettings INI parsing
    (readIniLine comment stripping + iniUnescapedStringList + stringToVariant
    from qtbase/src/corelib/io/qsettings.cpp).

    Returns (is_list, parsed_value). For Mumble's `serverpassword` (QString),
    is_list MUST be False and parsed_value MUST be a str (not None / Invalid).
    """
    # 1. readIniLine: stop at unquoted ';', handle '\\' escapes and '"' toggling
    in_quotes = False
    i = 0
    n = len(raw_line_value)
    end = n
    while i < n:
        ch = raw_line_value[i]
        if ch == "\\":
            i += 2
            continue
        if ch == '"':
            in_quotes = not in_quotes
        elif ch == ";" and not in_quotes:
            end = i
            break
        i += 1
    s = raw_line_value[:end]

    # 2. iniUnescapedStringList
    esc_map = {
        "a": "\a", "b": "\b", "f": "\f", "n": "\n", "r": "\r",
        "t": "\t", "v": "\v", '"': '"', "?": "?", "'": "'", "\\": "\\",
    }
    is_list = False
    str_list: list[str] = []
    cur: list[str] = []
    in_quotes = False
    cur_quoted = False
    chop_limit = 0
    i = 0
    n = len(s)

    def skip_spaces(pos: int) -> int:
        while pos < n and s[pos] in (" ", "\t"):
            pos += 1
        return pos

    i = skip_spaces(i)
    while i < n:
        ch = s[i]
        if ch == "\\":
            i += 1
            if i >= n:
                break
            ec = s[i]
            i += 1
            if ec in esc_map:
                cur.append(esc_map[ec])
                chop_limit = len(cur)
            elif ec == "x":
                hx = []
                while i < n and len(hx) < 4 and s[i] in "0123456789abcdefABCDEF":
                    hx.append(s[i])
                    i += 1
                if hx:
                    cur.append(chr(int("".join(hx), 16)))
                    chop_limit = len(cur)
            elif ec in "01234567":
                oc = [ec]
                while i < n and len(oc) < 3 and s[i] in "01234567":
                    oc.append(s[i])
                    i += 1
                cur.append(chr(int("".join(oc), 8)))
                chop_limit = len(cur)
            continue
        if ch == '"':
            i += 1
            cur_quoted = True
            in_quotes = not in_quotes
            if not in_quotes:
                i = skip_spaces(i)
            continue
        if ch == "," and not in_quotes:
            if not cur_quoted:
                while len(cur) > chop_limit and cur[-1] in (" ", "\t"):
                    cur.pop()
            is_list = True
            str_list.append("".join(cur))
            cur = []
            cur_quoted = False
            chop_limit = 0
            i = skip_spaces(i + 1)
            continue
        cur.append(ch)
        i += 1

    if not cur_quoted:
        while len(cur) > chop_limit and cur[-1] in (" ", "\t"):
            cur.pop()
    tail = "".join(cur)

    def string_to_variant(val: str) -> str | None:
        if val.startswith("@"):
            if val.endswith(")"):
                if val == "@Invalid()":
                    return None
                if val.startswith(("@ByteArray(", "@Variant(", "@DateTime(", "@Rect(", "@Size(", "@Point(")):
                    return None  # non-QString QVariant
                if val.startswith("@String("):
                    return val[8:-1]
            if val.startswith("@@"):
                return val[1:]
        return val

    if is_list:
        str_list.append(tail)
        return True, str_list
    return False, string_to_variant(tail)


PY_APT_AND_MUMBLE_MOCK = """#!{python}
import json, os, re, shutil, sqlite3, sys
from pathlib import Path

ROOT = Path({root!r})
STATE = ROOT / "state"
CMD = Path(sys.argv[0]).name
ARGS = sys.argv[1:]

with (ROOT / "commands.log").open("a", encoding="utf-8") as fh:
    fh.write(CMD + "\\t" + " ".join(ARGS) + "\\n")

def flag(name, default=""):
    fp = STATE / "flags" / name
    if fp.is_file():
        return fp.read_text(encoding="utf-8").strip()
    return os.environ.get(name, default)

def read_text(p, default=""):
    return p.read_text(encoding="utf-8").strip() if p.is_file() else default

def unit_mode():
    for rel in (
        "etc/systemd/system/mumble-server.service",
        "usr/lib/systemd/system/mumble-server.service",
        "lib/systemd/system/mumble-server.service",
    ):
        p = ROOT / rel
        if p.is_file() and not p.is_symlink():
            return "native"
    if (ROOT / "etc/init.d/mumble-server").is_file():
        return "sysv"
    return "none"

def read_active_ini():
    for rel in ("etc/mumble/mumble-server.ini", "etc/mumble-server.ini"):
        p = ROOT / rel
        if p.is_file() and not p.is_symlink():
            return p
    return None

def parse_ini_value(ini_path, key):
    if ini_path is None or not ini_path.is_file():
        return ""
    section = ""
    found = ""
    for line in ini_path.read_text(encoding="utf-8").splitlines():
        sm = re.match(r"^\\s*\\[([^\\]]+)\\]\\s*$", line)
        if sm:
            section = sm.group(1).strip()
            continue
        if section != "" and section.lower() != "general":
            continue
        m = re.match(r"^\\s*" + re.escape(key) + r"\\s*=\\s*(.*)$", line, re.IGNORECASE)
        if m:
            found = m.group(1).strip().strip("\\"'")
    return found

if CMD == "dpkg":
    if "--compare-versions" in ARGS:
        sys.path.insert(0, {tests_dir!r})
        from installer_test_helpers import dpkg_compare_versions_exit_code
        sys.exit(dpkg_compare_versions_exit_code(ARGS))
    sys.exit(0)

if CMD == "apt-get":
    layout = flag("TEST_MUMBLE_LAYOUT", "debian13")
    avail_ver = flag("TEST_APT_VERSION", "1.5.735-5+deb13u1" if layout == "debian13" else "1.3.4-4")
    subcmd = next((a for a in ARGS if a in ("update", "install", "remove", "purge")), "")

    if subcmd == "update":
        if flag("TEST_FAIL_APT_UPDATE") == "1":
            sys.stderr.write("E: Failed to fetch archive\\n")
            sys.exit(100)
        sys.exit(0)

    if subcmd == "install":
        if flag("TEST_FAIL_APT_INSTALL") == "1":
            sys.stderr.write("E: Sub-process /usr/bin/dpkg returned an error code (1)\\n")
            sys.exit(100)
        force_confmiss = any("--force-confmiss" in a for a in ARGS)
        keep_conf_missing = flag("TEST_KEEP_CONF_MISSING") == "1"
        pkg_specs = []
        skip_next = False
        for a in ARGS:
            if skip_next:
                skip_next = False
                continue
            if a in ("-o", "--option", "-t", "--target-release", "--default-release", "-c", "--config-file"):
                skip_next = True
                continue
            if a.startswith("-") or a == "install":
                continue
            pkg_specs.append(a)

        for spec in pkg_specs:
            pkg, ver = spec.split("=", 1) if "=" in spec else (spec, avail_ver)
            if pkg != "mumble-server":
                continue

            prev_status = read_text(STATE / "apt.status")
            # Real dpkg behavior: if package is in config-files (rc) or installed state
            # and conffile was deleted, dpkg does NOT recreate it unless --force-confmiss is passed.
            should_unpack_conffile = (prev_status == "") or force_confmiss
            if keep_conf_missing:
                should_unpack_conffile = False

            (STATE / "users").mkdir(parents=True, exist_ok=True)
            (STATE / "groups").mkdir(parents=True, exist_ok=True)
            (STATE / "users/mumble-server").write_text(str(ROOT / "var/lib/mumble-server") + "\\n", encoding="utf-8")
            (STATE / "groups/mumble-server").write_text("mumble-server\\n", encoding="utf-8")
            (ROOT / "var/lib/mumble-server").mkdir(parents=True, exist_ok=True)
            (ROOT / "var/log/mumble-server").mkdir(parents=True, exist_ok=True)

            files = []
            eff_layout = "debian12" if ver.startswith("1.3.") else layout
            if eff_layout == "debian13":
                ini = ROOT / "etc/mumble/mumble-server.ini"
                ini.parent.mkdir(parents=True, exist_ok=True)
                legacy_ini = ROOT / "etc/mumble-server.ini"
                # Simulate Debian 13 mv_conffile / preinst moving /etc/mumble-server.ini -> /etc/mumble/mumble-server.ini
                # and removing the old SysV init script and /usr/sbin/murmurd binary.
                if legacy_ini.is_file() and not ini.exists():
                    shutil.move(str(legacy_ini), str(ini))
                (ROOT / "usr/sbin/murmurd").unlink(missing_ok=True)
                (ROOT / "etc/init.d/mumble-server").unlink(missing_ok=True)
                if not ini.exists() and should_unpack_conffile:
                    ini.write_text({deb13_ini!r}, encoding="utf-8")
                    ini.chmod(0o640)
                unit = ROOT / "usr/lib/systemd/system/mumble-server.service"
                unit.parent.mkdir(parents=True, exist_ok=True)
                unit.write_text(
                    "[Unit]\\nDescription=Mumble server\\n[Service]\\n"
                    f"ExecStart={{ROOT}}/usr/bin/mumble-server -ini {{ROOT}}/etc/mumble/mumble-server.ini -fg\\n"
                    "User=mumble-server\\nGroup=mumble-server\\n[Install]\\nWantedBy=multi-user.target\\n",
                    encoding="utf-8",
                )
                server_bin = ROOT / "usr/bin/mumble-server"
                server_bin.parent.mkdir(parents=True, exist_ok=True)
                shutil.copy2(ROOT / "mock-bin/mumble-server-impl", server_bin)
                server_bin.chmod(0o755)
                files = [str(ini), str(unit), str(server_bin)]
            else:
                (ROOT / "usr/bin/mumble-server").unlink(missing_ok=True)
                (ROOT / "usr/lib/systemd/system/mumble-server.service").unlink(missing_ok=True)
                ini = ROOT / "etc/mumble-server.ini"
                ini.parent.mkdir(parents=True, exist_ok=True)
                if not ini.exists() and should_unpack_conffile:
                    ini.write_text(
                        {deb12_ini!r}
                        .replace("/var/lib/mumble-server", str(ROOT / "var/lib/mumble-server"))
                        .replace("/var/log/mumble-server", str(ROOT / "var/log/mumble-server")),
                        encoding="utf-8",
                    )
                    ini.chmod(0o640)
                initd = ROOT / "etc/init.d/mumble-server"
                initd.parent.mkdir(parents=True, exist_ok=True)
                initd.write_text(f"#!/bin/sh\\nINIFILE={{ROOT}}/etc/mumble-server.ini\\n", encoding="utf-8")
                initd.chmod(0o755)
                default_f = ROOT / "etc/default/mumble-server"
                default_f.parent.mkdir(parents=True, exist_ok=True)
                if not default_f.exists() and should_unpack_conffile:
                    default_f.write_text("MURMUR_USE_CAPABILITIES=0\\n", encoding="utf-8")
                server_bin = ROOT / "usr/sbin/murmurd"
                server_bin.parent.mkdir(parents=True, exist_ok=True)
                shutil.copy2(ROOT / "mock-bin/mumble-server-impl", server_bin)
                server_bin.chmod(0o755)
                files = [str(ini), str(initd), str(default_f), str(server_bin)]

            (STATE / "apt.status").write_text("installed\\n", encoding="utf-8")
            (STATE / "apt.version").write_text(ver + "\\n", encoding="utf-8")
            (STATE / "apt.files").write_text("\\n".join(files) + "\\n", encoding="utf-8")

            if flag("TEST_POSTINST_INIT_DB") == "1":
                db_p = ROOT / "var/lib/mumble-server/mumble-server.sqlite"
                if not db_p.exists():
                    conn = sqlite3.connect(str(db_p))
                    try:
                        conn.execute("CREATE TABLE IF NOT EXISTS users (server_id INTEGER NOT NULL, user_id INTEGER NOT NULL, name TEXT NOT NULL, pw TEXT, PRIMARY KEY (server_id, user_id))")
                        conn.execute("INSERT OR REPLACE INTO users(server_id, user_id, name, pw) VALUES (1, 0, 'SuperUser', 'postinst-ephemeral-pw')")
                        conn.commit()
                    finally:
                        conn.close()

            (STATE / "svc.active").write_text("1\\n", encoding="utf-8")
            (STATE / "svc.enabled").write_text("1\\n", encoding="utf-8")
            (STATE / "svc.mode").write_text(unit_mode() + "\\n", encoding="utf-8")
        sys.exit(0)

    if subcmd in ("remove", "purge"):
        for pkg in [a for a in ARGS if a == "mumble-server"]:
            if (STATE / "apt.status").is_file():
                for bin_rel in ("usr/bin/mumble-server", "usr/sbin/murmurd", "usr/lib/systemd/system/mumble-server.service"):
                    (ROOT / bin_rel).unlink(missing_ok=True)
                if subcmd == "purge":
                    (STATE / "apt.status").unlink(missing_ok=True)
                    (STATE / "apt.version").unlink(missing_ok=True)
                    (STATE / "apt.files").unlink(missing_ok=True)
                    shutil.rmtree(ROOT / "var/lib/mumble-server", ignore_errors=True)
                    shutil.rmtree(ROOT / "var/log/mumble-server", ignore_errors=True)
                    shutil.rmtree(ROOT / "etc/mumble", ignore_errors=True)
                    (ROOT / "etc/mumble-server.ini").unlink(missing_ok=True)
                    (ROOT / "etc/default/mumble-server").unlink(missing_ok=True)
                    (ROOT / "etc/init.d/mumble-server").unlink(missing_ok=True)
                    (STATE / "users/mumble-server").unlink(missing_ok=True)
                    (STATE / "groups/mumble-server").unlink(missing_ok=True)
                else:
                    (STATE / "apt.status").write_text("config-files\\n", encoding="utf-8")
        sys.exit(0)

    sys.exit(0)

if CMD in ("mumble-server", "murmurd", "mumble-server-impl"):
    if "-supw" in ARGS:
        sys.stderr.write("SECURITY VIOLATION: -supw must never be used on argv!\\n")
        sys.exit(99)
    if "-readsupw" in ARGS:
        (ROOT / "readsupw-env.json").write_text(json.dumps(dict(os.environ), indent=2), encoding="utf-8")
        if flag("TEST_FAIL_READSUPW") == "1":
            sys.stderr.write("Failed to set SuperUser password\\n")
            sys.exit(1)
        raw_bytes = sys.stdin.buffer.read()
        line_bytes = raw_bytes[:254].split(b"\\n", 1)[0].split(b"\\r", 1)[0]
        pw = line_bytes.decode("latin-1")
        if not pw:
            sys.stderr.write("Empty password on stdin\\n")
            sys.exit(1)
        ini_path = Path(ARGS[ARGS.index("-ini") + 1]) if "-ini" in ARGS else read_active_ini()
        db_val = parse_ini_value(ini_path, "database")
        db_path = Path(db_val) if db_val else (ROOT / "var/lib/mumble-server/mumble-server.sqlite")
        db_path.parent.mkdir(parents=True, exist_ok=True)
        conn = sqlite3.connect(str(db_path))
        try:
            conn.execute(
                "CREATE TABLE IF NOT EXISTS users ("
                "server_id INTEGER NOT NULL, user_id INTEGER NOT NULL, "
                "name TEXT NOT NULL, pw TEXT, PRIMARY KEY (server_id, user_id))"
            )
            conn.execute(
                "INSERT OR REPLACE INTO users(server_id, user_id, name, pw) VALUES (1, 0, 'SuperUser', ?)",
                (pw,),
            )
            conn.commit()
        finally:
            conn.close()
        meta_p = ROOT / "readsupw-meta.json"
        meta = json.loads(meta_p.read_text(encoding="utf-8")) if meta_p.is_file() else {{"count": 0}}
        meta["count"] = int(meta.get("count", 0)) + 1
        meta["last_binary"] = CMD
        meta_p.write_text(json.dumps(meta, indent=2), encoding="utf-8")
        print("Password for 'SuperUser' set")
        sys.exit(0)
    sys.exit(0)

sys.stderr.write(f"Unhandled python mock command: {{CMD}} {{ARGS!r}}\\n")
sys.exit(1)
"""


def _build_sh_mocks(root: Path) -> dict[str, str]:
    r = shlex.quote(str(root))
    s = shlex.quote(str(root / "state"))
    return {
        "sleep": "#!/bin/sh\nexit 0\n",
        "mountpoint": "#!/bin/sh\nexit 1\n",
        "chown": f"#!/bin/sh\nprintf '%s\\n' \"$*\" >> {r}/chown.log\nexit 0\n",
        "debconf-set-selections": (
            f"#!/bin/sh\n"
            f"printf 'debconf-set-selections\\t%s\\n' \"$*\" >> {r}/commands.log\n"
            f"cat >> {r}/debconf.log\n"
            f"exit 0\n"
        ),
        "runuser": (
            f"#!/bin/sh\n"
            f"printf 'runuser\\t%s\\n' \"$*\" >> {r}/commands.log\n"
            f"while [ \"$#\" -gt 0 ]; do\n"
            f"  if [ \"$1\" = \"--\" ]; then shift; exec \"$@\"; fi\n"
            f"  shift\n"
            f"done\n"
            f"echo 'runuser mock requires --' >&2\n"
            f"exit 2\n"
        ),
        "id": (
            f"#!/bin/sh\n"
            f"if [ \"$1\" = \"-u\" ] && [ -n \"$2\" ]; then\n"
            f"  [ -f {s}/users/\"$2\" ] && {{ echo 999; exit 0; }} || exit 1\n"
            f"fi\n"
            f"if [ \"$1\" = \"-gn\" ] && [ -n \"$2\" ]; then\n"
            f"  [ -f {s}/users/\"$2\" ] && {{ echo \"$2\"; exit 0; }} || exit 1\n"
            f"fi\n"
            f"echo 0\n"
        ),
        "getent": (
            f"#!/bin/sh\n"
            f"db=\"$1\"; key=\"$2\"\n"
            f"if [ \"$db\" = \"passwd\" ]; then\n"
            f"  if [ -f {s}/users/\"$key\" ]; then\n"
            f"    home=$(cat {s}/users/\"$key\")\n"
            f"    printf '%s:x:999:999::%s:/usr/sbin/nologin\\n' \"$key\" \"$home\"\n"
            f"    exit 0\n"
            f"  fi\n"
            f"  exit 2\n"
            f"fi\n"
            f"if [ \"$db\" = \"group\" ]; then\n"
            f"  if [ \"$key\" = \"adm\" ] && [ ! -f {s}/flags/TEST_NO_ADM_GROUP ]; then\n"
            f"    echo 'adm:x:4:'\n"
            f"    exit 0\n"
            f"  fi\n"
            f"  if [ -f {s}/groups/\"$key\" ]; then\n"
            f"    printf '%s:x:999:\\n' \"$key\"\n"
            f"    exit 0\n"
            f"  fi\n"
            f"  exit 2\n"
            f"fi\n"
            f"if [ \"$db\" = \"ahosts\" ]; then\n"
            f"  if [ -f {s}/ahosts/\"$key\" ]; then\n"
            f"    cat {s}/ahosts/\"$key\"\n"
            f"    exit 0\n"
            f"  fi\n"
            f"  if [ \"$key\" = \"localhost\" ]; then\n"
            f"    printf '127.0.0.1       STREAM localhost\\n127.0.0.1       DGRAM\\n'\n"
            f"    exit 0\n"
            f"  fi\n"
            f"  exit 2\n"
            f"fi\n"
            f"exit 2\n"
        ),
        "useradd": (
            f"#!/bin/sh\n"
            f"mkdir -p {s}/users {s}/groups\n"
            f"home={r}/home\n"
            f"last=\"\"\n"
            f"while [ \"$#\" -gt 0 ]; do\n"
            f"  if [ \"$1\" = \"--home-dir\" ] && [ -n \"$2\" ]; then home=\"$2\"; shift 2; continue; fi\n"
            f"  last=\"$1\"; shift\n"
            f"done\n"
            f"printf '%s\\n' \"$home\" > {s}/users/\"$last\"\n"
            f"printf '%s\\n' \"$last\" > {s}/groups/\"$last\"\n"
            f"exit 0\n"
        ),
        "userdel": f"#!/bin/sh\nlast=\"\"\nfor a in \"$@\"; do last=\"$a\"; done\nrm -f {s}/users/\"$last\"\nexit 0\n",
        "groupdel": f"#!/bin/sh\nlast=\"\"\nfor a in \"$@\"; do last=\"$a\"; done\nrm -f {s}/groups/\"$last\"\nexit 0\n",
        "dpkg-query": (
            f"#!/bin/sh\n"
            f"printf 'dpkg-query\\t%s\\n' \"$*\" >> {r}/commands.log\n"
            f"if [ \"$1\" = \"-L\" ]; then\n"
            f"  [ \"$2\" = \"mumble-server\" ] || exit 1\n"
            f"  [ -f {s}/apt.status ] && [ \"$(cat {s}/apt.status)\" = \"installed\" ] || exit 1\n"
            f"  [ -f {s}/apt.files ] && cat {s}/apt.files\n"
            f"  exit 0\n"
            f"fi\n"
            f"if [ \"$1\" = \"-W\" ]; then\n"
            f"  pkg=\"\"; fmt=\"\"\n"
            f"  for a in \"$@\"; do\n"
            f"    case \"$a\" in -f=*) fmt=\"${{a#-f=}}\" ;; -*) ;; *) pkg=\"$a\" ;; esac\n"
            f"  done\n"
            f"  [ \"$pkg\" = \"mumble-server\" ] && [ -f {s}/apt.status ] || exit 1\n"
            f"  st=$(cat {s}/apt.status); ver=$(cat {s}/apt.version)\n"
            f"  case \"$fmt\" in\n"
            f"    *db:Status-Status*) printf '%s %s\\n' \"$st\" \"$ver\" ;;\n"
            f"    *) printf '%s\\n' \"$ver\" ;;\n"
            f"  esac\n"
            f"  exit 0\n"
            f"fi\n"
            f"exit 0\n"
        ),
        "systemctl": (
            f"#!/bin/sh\n"
            f"printf 'systemctl\\t%s\\n' \"$*\" >> {r}/commands.log\n"
            f"sub=\"$1\"\n"
            f"unit_mode() {{\n"
            f"  if [ -f {r}/etc/systemd/system/mumble-server.service ] && [ ! -L {r}/etc/systemd/system/mumble-server.service ]; then echo native; return; fi\n"
            f"  if [ -f {r}/usr/lib/systemd/system/mumble-server.service ] && [ ! -L {r}/usr/lib/systemd/system/mumble-server.service ]; then echo native; return; fi\n"
            f"  if [ -f {r}/lib/systemd/system/mumble-server.service ] && [ ! -L {r}/lib/systemd/system/mumble-server.service ]; then echo native; return; fi\n"
            f"  if [ -f {r}/etc/init.d/mumble-server ]; then echo sysv; return; fi\n"
            f"  echo none\n"
            f"}}\n"
            f"native_unit_path() {{\n"
            f"  for p in {r}/etc/systemd/system/mumble-server.service {r}/usr/lib/systemd/system/mumble-server.service {r}/lib/systemd/system/mumble-server.service; do\n"
            f"    if [ -f \"$p\" ] && [ ! -L \"$p\" ]; then echo \"$p\"; return; fi\n"
            f"  done\n"
            f"}}\n"
            f"get_flag() {{ [ -f {s}/flags/\"$1\" ] && cat {s}/flags/\"$1\" || echo \"$2\"; }}\n"
            f"if [ \"$sub\" = \"daemon-reload\" ]; then\n"
            f"  [ -f {s}/svc.mode ] && unit_mode > {s}/svc.mode\n"
            f"  exit 0\n"
            f"fi\n"
            f"if [ \"$sub\" = \"cat\" ]; then\n"
            f"  up=$(native_unit_path)\n"
            f"  if [ -n \"$up\" ]; then\n"
            f"    printf '# %s\\n' \"$up\"; cat \"$up\"; printf '\\n'\n"
            f"    for d in {r}/lib/systemd/system/mumble-server.service.d {r}/usr/lib/systemd/system/mumble-server.service.d {r}/etc/systemd/system/mumble-server.service.d; do\n"
            f"      if [ -d \"$d\" ]; then\n"
            f"        for f in \"$d\"/*.conf; do\n"
            f"          if [ -f \"$f\" ] && [ ! -L \"$f\" ]; then printf '# %s\\n' \"$f\"; cat \"$f\"; printf '\\n'; fi\n"
            f"        done\n"
            f"      fi\n"
            f"    done\n"
            f"    exit 0\n"
            f"  fi\n"
            f"  if [ -f {r}/etc/init.d/mumble-server ]; then\n"
            f"    printf '# /run/systemd/generator.late/mumble-server.service\\n[Unit]\\nSourcePath=/etc/init.d/mumble-server\\n[Service]\\nType=forking\\nRemainAfterExit=yes\\nExecStart=%s/etc/init.d/mumble-server start\\n' {r}\n"
            f"    exit 0\n"
            f"  fi\n"
            f"  exit 1\n"
            f"fi\n"
            f"act=$([ -f {s}/svc.active ] && cat {s}/svc.active || echo 0)\n"
            f"en=$([ -f {s}/svc.enabled ] && cat {s}/svc.enabled || echo 0)\n"
            f"mode=$([ -f {s}/svc.mode ] && cat {s}/svc.mode || unit_mode)\n"
            f"fail_act=$(get_flag TEST_FAIL_ACTIVE 0)\n"
            f"force_sysv=$(get_flag TEST_FORCE_SYSV_REMAIN_AFTER_EXIT 0)\n"
            f"[ \"$force_sysv\" = \"1\" ] && mode=sysv\n"
            f"is_up=0; [ \"$act\" = \"1\" ] && [ \"$fail_act\" != \"1\" ] && is_up=1\n"
            f"case \"$sub\" in\n"
            f"  is-active)\n"
            f"    quiet=0; for a in \"$@\"; do [ \"$a\" = \"--quiet\" ] && quiet=1; done\n"
            f"    if [ \"$is_up\" = \"1\" ]; then [ \"$quiet\" = \"0\" ] && echo active; exit 0; fi\n"
            f"    [ \"$quiet\" = \"0\" ] && echo inactive; exit 3 ;;\n"
            f"  is-enabled)\n"
            f"    quiet=0; for a in \"$@\"; do [ \"$a\" = \"--quiet\" ] && quiet=1; done\n"
            f"    if [ \"$en\" = \"1\" ]; then [ \"$quiet\" = \"0\" ] && echo enabled; exit 0; fi\n"
            f"    [ \"$quiet\" = \"0\" ] && echo disabled; exit 1 ;;\n"
            f"  show)\n"
            f"    ls=loaded; [ \"$mode\" = \"none\" ] && [ \"$is_up\" = \"0\" ] && ls=not-found\n"
            f"    as=inactive; [ \"$is_up\" = \"1\" ] && as=active\n"
            f"    mp=0; cg=\"\"\n"
            f"    if [ \"$is_up\" = \"1\" ] && [ \"$mode\" = \"native\" ]; then\n"
            f"      mp=$(get_flag TEST_UNIT_MAIN_PID 4321)\n"
            f"      cg=/system.slice/mumble-server.service\n"
            f"    fi\n"
            f"    ufs=disabled; [ \"$en\" = \"1\" ] && ufs=enabled; [ \"$en\" != \"1\" ] && [ \"$mode\" = \"sysv\" ] && ufs=generated\n"
            f"    printf 'LoadState=%s\\nActiveState=%s\\nMainPID=%s\\nControlGroup=%s\\nUnitFileState=%s\\n' \"$ls\" \"$as\" \"$mp\" \"$cg\" \"$ufs\"\n"
            f"    exit 0 ;;\n"
            f"  stop)\n"
            f"    if [ \"$(get_flag TEST_FAIL_STOP 0)\" = \"1\" ]; then echo 'Failed to stop unit' >&2; exit 1; fi\n"
            f"    echo 0 > {s}/svc.active; exit 0 ;;\n"
            f"  enable)\n"
            f"    echo 1 > {s}/svc.enabled; unit_mode > {s}/svc.mode\n"
            f"    up=$(native_unit_path)\n"
            f"    if [ -n \"$up\" ]; then\n"
            f"      mkdir -p {r}/etc/systemd/system/multi-user.target.wants\n"
            f"      ln -sfn \"$up\" {r}/etc/systemd/system/multi-user.target.wants/mumble-server.service\n"
            f"    fi\n"
            f"    for a in \"$@\"; do [ \"$a\" = \"--now\" ] && echo 1 > {s}/svc.active; done\n"
            f"    exit 0 ;;\n"
            f"  disable)\n"
            f"    echo 0 > {s}/svc.enabled\n"
            f"    rm -f {r}/etc/systemd/system/multi-user.target.wants/mumble-server.service\n"
            f"    exit 0 ;;\n"
            f"  start|restart)\n"
            f"    if [ \"$sub\" = \"restart\" ] && [ \"$(get_flag TEST_FAIL_RESTART 0)\" = \"1\" ]; then\n"
            f"      echo 0 > {s}/svc.active; echo 'Job for unit failed.' >&2; exit 1\n"
            f"    fi\n"
            f"    echo 1 > {s}/svc.active; unit_mode > {s}/svc.mode; exit 0 ;;\n"
            f"  reset-failed) exit 0 ;;\n"
            f"esac\n"
            f"exit 0\n"
        ),
        "ss": (
            f"#!/bin/sh\n"
            f"get_flag() {{ [ -f {s}/flags/\"$1\" ] && cat {s}/flags/\"$1\" || echo \"$2\"; }}\n"
            f"[ \"$(get_flag TEST_FAIL_READINESS 0)\" = \"1\" ] && exit 0\n"
            f"act=$([ -f {s}/svc.active ] && cat {s}/svc.active || echo 0)\n"
            f"[ \"$act\" = \"1\" ] || exit 0\n"
            f"mode=$([ -f {s}/svc.mode ] && cat {s}/svc.mode || echo none)\n"
            f"[ \"$(get_flag TEST_FORCE_SYSV_REMAIN_AFTER_EXIT 0)\" = \"1\" ] && exit 0\n"
            f"[ \"$mode\" = \"native\" ] || exit 0\n"
            f"ini=\"\"\n"
            f"for p in {r}/etc/mumble/mumble-server.ini {r}/etc/mumble-server.ini; do\n"
            f"  if [ -f \"$p\" ] && [ ! -L \"$p\" ]; then ini=\"$p\"; break; fi\n"
            f"done\n"
            f"port=64738; hosts=0.0.0.0\n"
            f"if [ -n \"$ini\" ]; then\n"
            f"  p_val=$(awk -F= 'BEGIN{{sec=\"\"}} /^[[:space:]]*\\[.*\\][[:space:]]*$/{{sec=tolower($0); gsub(/^[[:space:]]*\\[|\\][[:space:]]*$/, \"\", sec); next}} (sec==\"\" || sec==\"general\") && tolower($1) ~ /^[[:space:]]*port[[:space:]]*$/ {{v=$2; sub(/;.*$/, \"\", v); gsub(/^[[:space:]\"\\x27]+|[[:space:]\"\\x27]+$/, \"\", v); p=v}} END{{print p}}' \"$ini\")\n"
            f"  [ -n \"$p_val\" ] && port=\"$p_val\"\n"
            f"  h_val=$(awk -F= 'BEGIN{{sec=\"\"}} /^[[:space:]]*\\[.*\\][[:space:]]*$/{{sec=tolower($0); gsub(/^[[:space:]]*\\[|\\][[:space:]]*$/, \"\", sec); next}} (sec==\"\" || sec==\"general\") && tolower($1) ~ /^[[:space:]]*host[[:space:]]*$/ {{v=$2; sub(/;.*$/, \"\", v); gsub(/^[[:space:]\"\\x27]+|[[:space:]\"\\x27]+$/, \"\", v); h=v}} END{{print h}}' \"$ini\")\n"
            f"  [ -n \"$h_val\" ] && [ \"$h_val\" != \"*\" ] && hosts=\"$h_val\"\n"
            f"fi\n"
            f"override_addrs=$(get_flag TEST_SS_BIND_ADDRS \"\")\n"
            f"[ -n \"$override_addrs\" ] && hosts=\"$override_addrs\"\n"
            f"args=\" $* \"\n"
            f"case \"$args\" in *\"sport = :$port\"*) ;; *) exit 0 ;; esac\n"
            f"fpid=$(get_flag TEST_FOREIGN_PORT_PID \"\")\n"
            f"if [ -n \"$fpid\" ]; then opid=\"$fpid\"; pname=other-daemon; else opid=$(get_flag TEST_UNIT_MAIN_PID 4321); pname=mumble-server; fi\n"
            f"pcol=\"\"; case \"$args\" in *\"-ltnp \"*|*\"-lunp \"*) pcol=\" users:((\\\"$pname\\\",pid=$opid,fd=12))\" ;; esac\n"
            f"emit_addr() {{\n"
            f"  a=\"$1\"\n"
            f"  case \"$a\" in *:* ) fmt=\"[$a]:$port\"; peer=\"[::]:*\" ;; * ) fmt=\"$a:$port\"; peer=\"0.0.0.0:*\" ;; esac\n"
            f"  case \"$args\" in\n"
            f"    *\" -ltn\"*) [ \"$(get_flag TEST_NO_TCP_LISTENER 0)\" = \"1\" ] || printf 'LISTEN 0 128 %s %s%s\\n' \"$fmt\" \"$peer\" \"$pcol\" ;;\n"
            f"    *\" -lun\"*) [ \"$(get_flag TEST_NO_UDP_LISTENER 0)\" = \"1\" ] || printf 'UNCONN 0 0 %s %s%s\\n' \"$fmt\" \"$peer\" \"$pcol\" ;;\n"
            f"  esac\n"
            f"}}\n"
            f"for h in $hosts; do\n"
            f"  case \"$h\" in\n"
            f"    *:*|[0-9]*.[0-9]*.[0-9]*.[0-9]*) emit_addr \"$h\" ;;\n"
            f"    *)\n"
            f"      if [ -f {s}/ahosts/\"$h\" ]; then\n"
            f"        for rip in $(awk '{{if (!seen[$1]++) print $1}}' {s}/ahosts/\"$h\"); do emit_addr \"$rip\"; done\n"
            f"      elif [ \"$h\" = \"localhost\" ]; then\n"
            f"        emit_addr 127.0.0.1\n"
            f"      else\n"
            f"        emit_addr \"$h\"\n"
            f"      fi ;;\n"
            f"  esac\n"
            f"done\n"
            f"exit 0\n"
        ),
    }


class MumbleFixture:
    """Disposable filesystem + mocked host toolchain for Mumble lifecycle tests."""

    def __init__(self, layout: str = "debian13", firewall: str = "ufw") -> None:
        self.layout = layout
        self.firewall = firewall
        self._tmp = tempfile.TemporaryDirectory(prefix="af-mumble-test-", dir="/var/tmp")
        self.root = Path(self._tmp.name)
        for rel in (
            "mock-bin",
            "state/users",
            "state/groups",
            "state/flags",
            "state/ahosts",
            "opt/AetherFlow/packages",
            "etc/systemd/system",
            "etc/mumble",
            "etc/default",
            "etc/init.d",
            "usr/bin",
            "usr/sbin",
            "usr/lib/systemd/system",
            "lib/systemd/system",
            "usr/share/mumble-server",
            "var/lib/mumble-server",
            "var/lib/aetherflow",
            "var/log/mumble-server",
            "var/log/aetherflow",
            "var/backups",
            "install",
            "home",
            "fake-cgroup",
            "fake-proc/net",
        ):
            (self.root / rel).mkdir(parents=True, exist_ok=True)
        shutil.rmtree(self.root / "etc/mumble")
        shutil.rmtree(self.root / "var/lib/mumble-server")
        shutil.rmtree(self.root / "var/log/mumble-server")

        self.ufw_state = self.root / "ufw-state.json"
        self.ufw_log = self.root / "ufw.jsonl"
        self.ipt_state = self.root / "ipt-state.json"
        self.ipt_log = self.root / "ipt.jsonl"

        self._setup_mocks()
        self._setup_common_and_scripts()

    def close(self) -> None:
        self._tmp.cleanup()

    def rewrite(self, source: str) -> str:
        prefixes = (
            "/opt/",
            "/var/",
            "/etc/",
            "/usr/lib/systemd/system/",
            "/lib/systemd/system/",
            "/usr/bin/mumble-server",
            "/usr/sbin/murmurd",
            "/usr/share/mumble-server",
            "/home/",
            "/install/",
            ":-/install}",
        )
        mapping = [
            (p, f":-{self.root}/install}}" if p == ":-/install}" else str(self.root) + p)
            for p in prefixes
        ]
        return replace_paths_once(source, mapping)

    def _setup_mocks(self) -> None:
        # Fast /bin/sh shims for hot host commands
        for name, body in _build_sh_mocks(self.root).items():
            _write_executable(self.root / "mock-bin" / name, body)

        real_flock = shutil.which("flock", path="/usr/bin:/bin")
        _write_executable(
            self.root / "mock-bin/flock",
            f"#!/bin/sh\nexec {shlex.quote(real_flock)} \"$@\"\n" if real_flock else "#!/bin/sh\nexit 0\n",
        )

        # Python mocks ONLY for apt-get, dpkg --compare-versions, and mumble-server SQLite
        rendered = PY_APT_AND_MUMBLE_MOCK.format(
            python=sys.executable,
            root=str(self.root),
            tests_dir=str(Path(__file__).resolve().parent),
            deb13_ini=DEBIAN13_INI_TEMPLATE,
            deb12_ini=DEBIAN12_INI_TEMPLATE,
        )
        for name in ("apt-get", "dpkg", "mumble-server-impl"):
            _write_executable(self.root / "mock-bin" / name, rendered)

        if self.firewall == "ufw":
            self.ufw_state.write_text(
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
            _make_stateful_ufw_stub(self.root / "mock-bin", self.ufw_state, self.ufw_log)
        elif self.firewall == "iptables":
            self.ufw_state.write_text(json.dumps({"active": False, "rules": []}), encoding="utf-8")
            _make_stateful_ufw_stub(self.root / "mock-bin", self.ufw_state, self.ufw_log)
            self.ipt_state.write_text(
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
            _make_stateful_iptables_stub(self.root / "mock-bin", self.ipt_state, self.ipt_log)

    def _setup_common_and_scripts(self) -> None:
        helpers = self.rewrite(_CACHED_COMMON_HELPERS)
        common_body = (
            'export LOCK_DIR="${LOCK_DIR:-' + str(self.root / "install") + '}"\n'
            'export AF_TEST_DISABLE_DETACHED_HELPERS=1\n'
            'export AF_CERTBOT_SYNC_BIN="' + str(self.root / "usr/local/bin/af-certbot-sync") + '"\n'
            'require_root() { :; }\n'
            'timestamp() { date "+%Y-%m-%d %H:%M:%S"; }\n'
            'log() {\n'
            '    local target="${LOGFILE:-/dev/null}"\n'
            '    [[ "$target" != "/dev/null" ]] || return 0\n'
            '    mkdir -p "$(dirname "$target")"\n'
            '    printf \'[%s] %s\\n\' "$(timestamp)" "$*" >> "$target"\n'
            '}\n'
            'log_info() { log "[INFO] $*"; }\n'
            'log_warn() { log "[WARN] $*"; }\n'
            'log_error() { log "[ERROR] $*"; }\n'
            'print_info() { printf \'[INFO] %s\\n\' "$*"; log_info "$*"; }\n'
            'print_warn() { printf \'[WARN] %s\\n\' "$*" >&2; log_warn "$*"; }\n'
            'print_error() { printf \'[ERROR] %s\\n\' "$*" >&2; log_error "$*"; }\n'
            + helpers
        )
        (self.root / "opt/AetherFlow/packages/common.sh").write_text(common_body, encoding="utf-8")

        self.install_script = self.root / "installpackage-mumble"
        self.install_script.write_text(self.rewrite(_CACHED_INSTALL_SOURCE), encoding="utf-8")
        self.install_script.chmod(0o755)

        self.remove_script = self.root / "removepackage-mumble"
        self.remove_script.write_text(self.rewrite(_CACHED_REMOVE_SOURCE), encoding="utf-8")
        self.remove_script.chmod(0o755)

    def _base_env(self, path_override: str | None = None) -> dict[str, str]:
        # Hermetic allowlist (never inherit full os.environ)
        env: dict[str, str] = {}
        for key in ENV_ALLOWLIST:
            val = os.environ.get(key)
            if val is not None:
                env[key] = val
        base_path = env.get("PATH", "/usr/sbin:/usr/bin:/sbin:/bin")
        env["PATH"] = path_override if path_override is not None else f"{self.root / 'mock-bin'}:{base_path}"
        env.setdefault("LC_ALL", "C")
        env.setdefault("HOME", str(self.root / "home"))
        env.setdefault("TMPDIR", "/var/tmp")
        return env

    def _write_test_flags(self, flags: dict[str, str]) -> None:
        flags_dir = self.root / "state/flags"
        for old in flags_dir.iterdir():
            old.unlink()
        for k, v in flags.items():
            (flags_dir / k).write_text(str(v) + "\n", encoding="utf-8")

    def run_install(self, path_override: str | None = None, **extra_env: str) -> subprocess.CompletedProcess[str]:
        flags = {"TEST_MUMBLE_LAYOUT": self.layout}
        for k, v in extra_env.items():
            if k.startswith("TEST_"):
                flags[k] = v
        self._write_test_flags(flags)

        env = {
            **self._base_env(path_override=path_override),
            "TEST_ROOT": str(self.root),
            "AETHERFLOW_FS_ROOT": str(self.root),
            "AF_SYS_ROOT": str(self.root),
            "AF_IPTABLES_RULES_DIR": str(self.root / "etc/iptables"),
            "AF_RECOVERY_ROOT": str(self.root / "var/backups/aetherflow-recovery"),
            "AF_CGROUP_ROOT": str(self.root / "fake-cgroup"),
            "AF_PROC_ROOT": str(self.root / "fake-proc"),
            "AF_READINESS_ATTEMPTS": "2",
            "TEST_MUMBLE_LAYOUT": self.layout,
            "MASTER_USER": "admin",
            "MASTER_PASS": "MasterSeedSecret_99!",
            **extra_env,
        }
        return subprocess.run(
            ["bash", str(self.install_script)],
            env=env,
            capture_output=True,
            text=True,
            timeout=120,
        )

    def run_remove(self, **extra_env: str) -> subprocess.CompletedProcess[str]:
        flags = {"TEST_MUMBLE_LAYOUT": self.layout}
        for k, v in extra_env.items():
            if k.startswith("TEST_"):
                flags[k] = v
        self._write_test_flags(flags)

        env = {
            **self._base_env(),
            "TEST_ROOT": str(self.root),
            "AETHERFLOW_FS_ROOT": str(self.root),
            "AF_SYS_ROOT": str(self.root),
            "AF_IPTABLES_RULES_DIR": str(self.root / "etc/iptables"),
            "AF_CGROUP_ROOT": str(self.root / "fake-cgroup"),
            "AF_PROC_ROOT": str(self.root / "fake-proc"),
            "TEST_MUMBLE_LAYOUT": self.layout,
            **extra_env,
        }
        return subprocess.run(
            ["bash", str(self.remove_script)],
            env=env,
            capture_output=True,
            text=True,
            timeout=120,
        )

    @property
    def ini_path(self) -> Path:
        return self.root / (
            "etc/mumble/mumble-server.ini" if self.layout == "debian13" else "etc/mumble-server.ini"
        )

    @property
    def db_path(self) -> Path:
        return self.root / "var/lib/mumble-server/mumble-server.sqlite"

    @property
    def receipt_path(self) -> Path:
        return self.root / "var/lib/aetherflow/mumble/.af-version"

    @property
    def legacy_receipt_path(self) -> Path:
        return self.root / "var/lib/mumble-server/.af-version"

    @property
    def creds_path(self) -> Path:
        return self.root / "opt/AetherFlow/logs/mumble_credentials.txt"

    @property
    def native_unit_path(self) -> Path:
        return self.root / "etc/systemd/system/mumble-server.service"

    @property
    def native_dropin_dir(self) -> Path:
        return self.root / "etc/systemd/system/mumble-server.service.d"

    @property
    def wants_symlink_path(self) -> Path:
        return self.root / "etc/systemd/system/multi-user.target.wants/mumble-server.service"

    def set_ahosts(self, hostname: str, ips: list[str]) -> None:
        lines = []
        for ip in ips:
            lines.append(f"{ip}       STREAM {hostname}")
            lines.append(f"{ip}       DGRAM")
        (self.root / "state/ahosts" / hostname).write_text("\n".join(lines) + "\n", encoding="utf-8")

    def make_path_without_ss(self) -> str:
        no_ss_bin = self.root / "no-ss-bin"
        if not no_ss_bin.exists():
            no_ss_bin.mkdir()
            for entry in (self.root / "mock-bin").iterdir():
                if entry.name != "ss":
                    shutil.copy2(entry, no_ss_bin / entry.name)
        sys_bin = self.root / "sys-bin-no-ss"
        if not sys_bin.exists():
            sys_bin.mkdir()
            for d in ("/usr/sbin", "/usr/bin", "/sbin", "/bin"):
                dp = Path(d)
                if not dp.is_dir():
                    continue
                for item in dp.iterdir():
                    if item.name == "ss":
                        continue
                    dst = sys_bin / item.name
                    if not dst.exists():
                        try:
                            dst.symlink_to(item)
                        except OSError:
                            pass
        return f"{no_ss_bin}:{sys_bin}"

    @property
    def lock_path(self) -> Path:
        return self.root / "install/.mumble.lock"

    @property
    def retained_path(self) -> Path:
        return self.root / "install/.mumble.retained"

    def commands(self) -> list[tuple[str, list[str]]]:
        p = self.root / "commands.log"
        if not p.is_file():
            return []
        out: list[tuple[str, list[str]]] = []
        for line in p.read_text(encoding="utf-8").splitlines():
            if "\t" in line:
                cmd, rest = line.split("\t", 1)
                out.append((cmd, rest.split() if rest else []))
        return out

    def commands_raw(self) -> str:
        p = self.root / "commands.log"
        return p.read_text(encoding="utf-8") if p.is_file() else ""

    def readsupw_count(self) -> int:
        meta_path = self.root / "readsupw-meta.json"
        if not meta_path.is_file():
            return 0
        return int(json.loads(meta_path.read_text(encoding="utf-8")).get("count", 0))

    def chown_lines(self) -> list[str]:
        p = self.root / "chown.log"
        return p.read_text(encoding="utf-8").splitlines() if p.is_file() else []

    def has_user(self, name: str) -> bool:
        return (self.root / "state/users" / name).is_file()

    def has_group(self, name: str) -> bool:
        return (self.root / "state/groups" / name).is_file()

    def apt_status(self) -> str:
        p = self.root / "state/apt.status"
        return p.read_text(encoding="utf-8").strip() if p.is_file() else ""


@unittest.skipUnless(os.name == "posix" and shutil.which("bash"), "Requires Linux Bash")
class MumbleInstallerTests(unittest.TestCase):
    def setUp(self) -> None:
        self._before_host_snap = _host_path_snapshot()

    def tearDown(self) -> None:
        self.assertEqual(
            self._before_host_snap,
            _host_path_snapshot(),
            "Isolated Mumble tests must never touch host firewall paths",
        )

    def test_fresh_install_debian13_random_superuser_receipt_env_isolation_and_firewall(self) -> None:
        fx = MumbleFixture(layout="debian13", firewall="ufw")
        self.addCleanup(fx.close)

        # Runner-style install: AF_CONFIG_PASS is NOT set; must NOT reuse MASTER_PASS!
        res = fx.run_install(TEST_POSTINST_INIT_DB="1")
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)

        # Progress milestones start at 0 and end at 100, monotonically increasing
        progress = [int(m) for m in re.findall(r"\[PROGRESS:(\d+)\]", res.stdout)]
        self.assertGreaterEqual(len(progress), 7)
        self.assertEqual(progress[0], 0)
        self.assertEqual(progress[-1], 100)
        self.assertEqual(progress, sorted(progress))

        # Vendor unit kept on Debian 13 (no custom unit in /etc/systemd/system)
        self.assertFalse(fx.native_unit_path.exists())

        # Config written at Debian 13 path with expected settings, RPCs disabled, [Ice] preserved
        self.assertTrue(fx.ini_path.is_file())
        self.assertEqual(fx.ini_path.stat().st_mode & 0o777, 0o640)
        ini_text = fx.ini_path.read_text(encoding="utf-8")
        self.assertIn("port=64738\n", ini_text)
        self.assertIn(f"database={fx.db_path}\n", ini_text)
        self.assertIn("serverpassword=\n", ini_text)
        self.assertIn("users=100\n", ini_text)
        self.assertIn("AetherFlow", ini_text)
        top_section = ini_text.split("[Ice]", 1)[0]
        self.assertNotRegex(top_section, r"(?im)^\s*(ice|grpc|dbus)\s*=")
        self.assertIn("[Ice]\nIce.Warn.UnknownProperties=1", ini_text)

        # SuperUser password randomly generated (NOT MASTER_PASS, NOT postinst ephemeral password)
        supw = _read_sqlite_superuser(fx.db_path)
        self.assertIsNotNone(supw)
        assert supw is not None
        self.assertNotEqual(supw, "MasterSeedSecret_99!")
        self.assertNotEqual(supw, "postinst-ephemeral-pw")
        self.assertGreaterEqual(len(supw), 24)
        self.assertLessEqual(len(supw), 64)
        self.assertTrue(all(0x20 <= ord(c) <= 0x7E for c in supw))
        self.assertEqual(fx.readsupw_count(), 1)

        # Stored in 0600 root-only receipt; path printed, password NEVER printed/logged
        self.assertTrue(fx.creds_path.is_file())
        self.assertEqual(fx.creds_path.stat().st_mode & 0o777, 0o600)
        self.assertEqual(fx.creds_path.parent.stat().st_mode & 0o777, 0o700)
        self.assertIn(supw, fx.creds_path.read_text(encoding="utf-8"))
        self.assertIn(str(fx.creds_path), res.stdout)

        cmds_raw = fx.commands_raw()
        debconf_raw = (fx.root / "debconf.log").read_text(encoding="utf-8")
        log_raw = (fx.root / "var/log/aetherflow/install-mumble.log").read_text(encoding="utf-8")
        for blob_name, blob in (
            ("argv", cmds_raw),
            ("debconf", debconf_raw),
            ("stdout+stderr", res.stdout + res.stderr),
            ("install log", log_raw),
        ):
            self.assertNotIn(supw, blob, f"SuperUser password leaked into {blob_name}")
        self.assertNotIn("-supw", cmds_raw)
        self.assertIn("-readsupw", cmds_raw)
        self.assertNotIn("mumble-server/start_daemon", debconf_raw)
        self.assertIn("mumble-server/password password", debconf_raw)

        # runuser invoked with clean env -i (no MASTER_PASS or host vars leaked!)
        readsupw_env = json.loads((fx.root / "readsupw-env.json").read_text(encoding="utf-8"))
        self.assertNotIn("MASTER_PASS", readsupw_env)
        self.assertNotIn("AF_CONFIG_PASS", readsupw_env)
        self.assertEqual(readsupw_env.get("LC_ALL"), "C")
        self.assertEqual(readsupw_env.get("PATH"), "/usr/sbin:/usr/bin:/sbin:/bin")

        # apt-get install passed --force-confdef and --force-confold
        apt_install_calls = [args for cmd, args in fx.commands() if cmd == "apt-get" and "install" in args]
        self.assertTrue(apt_install_calls)
        self.assertIn("Dpkg::Options::=--force-confdef", apt_install_calls[0])
        self.assertIn("Dpkg::Options::=--force-confold", apt_install_calls[0])

        # LOG_DIR keeps mumble-server:adm group when adm exists; chown uses -h
        chown_log = fx.chown_lines()
        self.assertTrue(any(f"mumble-server:adm {fx.root}/var/log/mumble-server" in line for line in chown_log), chown_log)
        self.assertTrue(all("-h" in line for line in chown_log), chown_log)

        # Version receipt is outside service-writable DATA_DIR
        self.assertEqual(fx.receipt_path.read_text(encoding="utf-8").strip(), "1.5.735-5+deb13u1")
        self.assertFalse(fx.legacy_receipt_path.exists())
        self.assertTrue(fx.lock_path.is_file())

        # Firewall opened both 64738/tcp and 64738/udp for IPv4 + IPv6 with AetherFlow: mumble tag
        ufw_rules = json.loads(fx.ufw_state.read_text(encoding="utf-8"))["rules"]
        mumble_rules = sorted((r["to"], r["v6"]) for r in ufw_rules if r["comment"] == "AetherFlow: mumble")
        self.assertEqual(
            mumble_rules,
            [("64738/tcp", False), ("64738/tcp", True), ("64738/udp", False), ("64738/udp", True)],
        )

    def test_fresh_install_debian13_explicit_passwords_and_log_group_fallback(self) -> None:
        fx = MumbleFixture(layout="debian13", firewall="ufw")
        self.addCleanup(fx.close)

        su_secret = "ExplicitSuperUser!42"
        srv_secret = "VoiceRoomPass#99"
        res = fx.run_install(
            AF_MUMBLE_SUPERUSER_PASSWORD=su_secret,
            AF_MUMBLE_SERVER_PASSWORD=srv_secret,
            TEST_NO_ADM_GROUP="1",
        )
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)

        self.assertEqual(_read_sqlite_superuser(fx.db_path), su_secret)
        self.assertIn(f'serverpassword="{srv_secret}"\n', fx.ini_path.read_text(encoding="utf-8"))
        cmds_raw = fx.commands_raw()
        log_raw = (fx.root / "var/log/aetherflow/install-mumble.log").read_text(encoding="utf-8")
        for secret in (su_secret, srv_secret):
            self.assertNotIn(secret, cmds_raw)
            self.assertNotIn(secret, res.stdout + res.stderr)
            self.assertNotIn(secret, log_raw)

        chown_log = fx.chown_lines()
        self.assertTrue(
            any(f"mumble-server:mumble-server {fx.root}/var/log/mumble-server" in line for line in chown_log),
            chown_log,
        )

    def test_fresh_install_debian12_installs_native_unit_and_lifecycle_update_rollback_remove(self) -> None:
        fx = MumbleFixture(layout="debian12", firewall="iptables")
        self.addCleanup(fx.close)

        res = fx.run_install()
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)

        # Native systemd unit installed overriding SysV RemainAfterExit wrapper
        self.assertTrue(fx.native_unit_path.is_file())
        unit_text = fx.native_unit_path.read_text(encoding="utf-8")
        self.assertIn("Type=simple\n", unit_text)
        self.assertIn("User=mumble-server\n", unit_text)
        self.assertIn("Group=mumble-server\n", unit_text)
        self.assertIn(f"ExecStart={fx.root}/usr/sbin/murmurd -fg -ini {fx.ini_path}\n", unit_text)
        self.assertIn("Restart=on-failure\n", unit_text)
        self.assertIn("RuntimeDirectory=mumble-server\n", unit_text)

        self.assertTrue(fx.ini_path.is_file())
        self.assertFalse((fx.root / "etc/mumble/mumble-server.ini").exists())
        ini_text = fx.ini_path.read_text(encoding="utf-8")
        top_section = ini_text.split("[Ice]", 1)[0]
        self.assertNotRegex(top_section, r"(?im)^\s*(ice|grpc|dbus)\s*=")
        self.assertIn("port=64738\n", top_section)

        supw = _read_sqlite_superuser(fx.db_path)
        self.assertIsNotNone(supw)
        self.assertNotEqual(supw, "MasterSeedSecret_99!")
        cmds = fx.commands()
        self.assertTrue(any(cmd == "murmurd" and "-readsupw" in args for cmd, args in cmds), cmds)

        # iptables fallback opened 64738/tcp and 64738/udp before catch-all on v4 + v6
        ipt = json.loads(fx.ipt_state.read_text(encoding="utf-8"))
        tcp_rule = '-p tcp --dport 64738 -m comment --comment "AetherFlow: mumble" -j ACCEPT'
        udp_rule = '-p udp --dport 64738 -m comment --comment "AetherFlow: mumble" -j ACCEPT'
        for fam, catchall in (("v4", "-j REJECT --reject-with icmp-host-prohibited"), ("v6", "-j DROP")):
            chain = ipt[fam]["chains"]["INPUT"]
            self.assertIn(tcp_rule, chain)
            self.assertIn(udp_rule, chain)
            self.assertLess(chain.index(tcp_rule), chain.index(catchall))
            self.assertLess(chain.index(udp_rule), chain.index(catchall))

        self.assertEqual(fx.receipt_path.read_text(encoding="utf-8").strip(), "1.3.4-4")
        self.assertTrue(fx.lock_path.is_file())

        # Debian 12 update succeeds and preserves SuperUser password & native unit
        res_upd = fx.run_install(AF_PACKAGE_ACTION="update", TEST_APT_VERSION="1.3.4-5")
        self.assertEqual(res_upd.returncode, 0, res_upd.stdout + res_upd.stderr)
        self.assertEqual(fx.receipt_path.read_text(encoding="utf-8").strip(), "1.3.4-5")
        self.assertEqual(_read_sqlite_superuser(fx.db_path), supw)
        self.assertEqual(fx.readsupw_count(), 1)

        # Debian 12 failed update rolls back version & restores native unit
        res_fail_upd = fx.run_install(
            AF_PACKAGE_ACTION="update",
            TEST_APT_VERSION="1.3.4-99",
            TEST_FAIL_READINESS="1",
        )
        self.assertNotEqual(res_fail_upd.returncode, 0)
        self.assertIn("did not become ready", res_fail_upd.stdout + res_fail_upd.stderr)
        self.assertEqual(fx.receipt_path.read_text(encoding="utf-8").strip(), "1.3.4-5")
        self.assertTrue(fx.native_unit_path.is_file())

        # Debian 12 retained uninstall removes OUR native unit file even with DELETE_DATA=false,
        # while retaining DB, ini, and credentials receipt!
        res_rm = fx.run_remove(DELETE_DATA="false")
        self.assertEqual(res_rm.returncode, 0, res_rm.stdout + res_rm.stderr)
        self.assertFalse(fx.native_unit_path.exists())
        self.assertFalse(fx.lock_path.exists())
        self.assertTrue(fx.retained_path.is_file())
        self.assertTrue(fx.db_path.is_file())
        self.assertTrue(fx.ini_path.is_file())
        self.assertTrue(fx.creds_path.is_file())

        # Full purge removes everything including credentials receipt
        res_purge = fx.run_remove(DELETE_DATA="true")
        self.assertEqual(res_purge.returncode, 0, res_purge.stdout + res_purge.stderr)
        self.assertFalse(fx.db_path.exists())
        self.assertFalse(fx.ini_path.exists())
        self.assertFalse(fx.creds_path.exists())

    def test_sysv_remain_after_exit_dead_murmurd_fails_readiness(self) -> None:
        fx = MumbleFixture(layout="debian12", firewall="ufw")
        self.addCleanup(fx.close)

        res = fx.run_install(TEST_FORCE_SYSV_REMAIN_AFTER_EXIT="1")
        self.assertNotEqual(res.returncode, 0)
        self.assertIn("did not become ready with unit-owned TCP/UDP listeners", res.stdout + res.stderr)
        self.assertFalse(fx.lock_path.exists())
        self.assertFalse(fx.native_unit_path.exists())

    def test_dpkg_rc_state_missing_conffile_recovered_via_force_confmiss_and_fails_if_still_missing(self) -> None:
        fx = MumbleFixture(layout="debian13", firewall="ufw")
        self.addCleanup(fx.close)

        res_fail = fx.run_install(TEST_FAIL_READINESS="1")
        self.assertNotEqual(res_fail.returncode, 0)
        self.assertFalse(fx.ini_path.exists())
        self.assertEqual(fx.apt_status(), "config-files")

        res_retry = fx.run_install()
        self.assertEqual(res_retry.returncode, 0, res_retry.stdout + res_retry.stderr)
        self.assertIn("--force-confmiss", res_retry.stderr)
        self.assertTrue(fx.ini_path.is_file())
        self.assertTrue(fx.lock_path.is_file())
        apt_calls = [args for cmd, args in fx.commands() if cmd == "apt-get" and "install" in args]
        self.assertTrue(
            any("--reinstall" in args and "Dpkg::Options::=--force-confmiss" in args for args in apt_calls),
            apt_calls,
        )

        fx2 = MumbleFixture(layout="debian13", firewall="ufw")
        self.addCleanup(fx2.close)
        res_still_missing = fx2.run_install(TEST_KEEP_CONF_MISSING="1")
        self.assertNotEqual(res_still_missing.returncode, 0)
        self.assertIn("still missing after apt-get --reinstall --force-confmiss", res_still_missing.stdout + res_still_missing.stderr)
        self.assertFalse(fx2.lock_path.exists())

    def test_empty_config_fallback_template_includes_version_appropriate_keys(self) -> None:
        fx12 = MumbleFixture(layout="debian12", firewall="ufw")
        self.addCleanup(fx12.close)
        fx12.ini_path.parent.mkdir(parents=True, exist_ok=True)
        fx12.ini_path.write_text("", encoding="utf-8")
        res12 = fx12.run_install()
        self.assertEqual(res12.returncode, 0, res12.stdout + res12.stderr)
        ini12 = fx12.ini_path.read_text(encoding="utf-8")
        self.assertIn(f"logfile={fx12.root}/var/log/mumble-server/mumble-server.log\n", ini12)
        self.assertIn("pidfile=/run/mumble-server/mumble-server.pid\n", ini12)
        self.assertIn("uname=mumble-server\n", ini12)

        fx13 = MumbleFixture(layout="debian13", firewall="ufw")
        self.addCleanup(fx13.close)
        fx13.ini_path.parent.mkdir(parents=True, exist_ok=True)
        fx13.ini_path.write_text("   \n", encoding="utf-8")
        res13 = fx13.run_install()
        self.assertEqual(res13.returncode, 0, res13.stdout + res13.stderr)
        ini13 = fx13.ini_path.read_text(encoding="utf-8")
        self.assertIn(";logfile=mumble-server.log\n", ini13)
        self.assertIn(";pidfile=/run/mumble-server/mumble-server.pid\n", ini13)
        self.assertIn(";uname=\n", ini13)

    def test_general_section_ini_disables_rpcs_deduplicates_keys_and_preserves_operator_cleared_values(self) -> None:
        fx = MumbleFixture(layout="debian13", firewall="ufw")
        self.addCleanup(fx.close)

        fx.ini_path.parent.mkdir(parents=True, exist_ok=True)
        fx.ini_path.write_text(
            "; Pre-section keys\n"
            "port=64738\n"
            "database=/tmp/old-wrong.sqlite\n"
            "welcometext=\n"
            ";users=100\n"
            "\n"
            "[General]\n"
            'ice="tcp -h 127.0.0.1 -p 6502"\n'
            'grpc="127.0.0.1:50051"\n'
            "port=64750\n"
            f"database={fx.db_path}\n"
            "\n"
            "[%General]\n"
            "dbus=system\n"
            "port=64755\n"
            "\n"
            "[Ice]\n"
            "Ice.Warn.UnknownProperties=1\n",
            encoding="utf-8",
        )

        # Pre-existing ini WITHOUT DB SuperUser password must STILL seed SuperUser password!
        res = fx.run_install(AF_PACKAGE_ACTION="update")
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)

        ini_text = fx.ini_path.read_text(encoding="utf-8")
        # [%General] is Qt's "General/" group, NOT top-level — must be left untouched!
        before_pct_general = ini_text.split("[%General]", 1)[0]
        pct_general_section = ini_text.split("[%General]", 1)[1].split("[Ice]", 1)[0]
        self.assertNotRegex(before_pct_general, r"(?im)^\s*(ice|grpc|dbus)\s*=")
        active_ports = re.findall(r"(?im)^\s*port\s*=\s*(.*)$", before_pct_general)
        self.assertEqual(active_ports, ["64750"])
        active_dbs = re.findall(r"(?im)^\s*database\s*=\s*(.*)$", before_pct_general)
        self.assertEqual(active_dbs, [str(fx.db_path)])
        self.assertIn("welcometext=\n", before_pct_general)
        self.assertNotRegex(before_pct_general, r"(?im)^\s*users\s*=")
        self.assertIn("dbus=system\n", pct_general_section)
        self.assertIn("port=64755\n", pct_general_section)
        self.assertIn("[Ice]\nIce.Warn.UnknownProperties=1", ini_text)
        self.assertIsNotNone(_read_sqlite_superuser(fx.db_path))
        self.assertEqual(fx.readsupw_count(), 1)

    def test_port_held_by_foreign_process_or_missing_udp_or_tcp_fails_readiness(self) -> None:
        for label, extra in (
            ("foreign_pid", {"TEST_FOREIGN_PORT_PID": "9999"}),
            ("no_udp", {"TEST_NO_UDP_LISTENER": "1"}),
            ("no_tcp", {"TEST_NO_TCP_LISTENER": "1"}),
        ):
            with self.subTest(case=label):
                fx = MumbleFixture(layout="debian13", firewall="ufw")
                self.addCleanup(fx.close)
                res = fx.run_install(**extra)
                self.assertNotEqual(res.returncode, 0)
                self.assertIn("did not become ready with unit-owned TCP/UDP listeners", res.stdout + res.stderr)
                self.assertFalse(fx.lock_path.exists())
                ufw_rules = json.loads(fx.ufw_state.read_text(encoding="utf-8"))["rules"]
                self.assertEqual([r for r in ufw_rules if r["comment"] == "AetherFlow: mumble"], [])

    def test_python_readiness_fallback_verifies_tcp_udp_owner_and_configured_host(self) -> None:
        fx = MumbleFixture(layout="debian13", firewall="ufw")
        self.addCleanup(fx.close)

        no_ss_bin = fx.root / "no-ss-bin"
        no_ss_bin.mkdir()
        for entry in (fx.root / "mock-bin").iterdir():
            if entry.name != "ss":
                shutil.copy2(entry, no_ss_bin / entry.name)
        sys_bin = fx.root / "sys-bin-no-ss"
        sys_bin.mkdir()
        for d in ("/usr/sbin", "/usr/bin", "/sbin", "/bin"):
            dp = Path(d)
            if not dp.is_dir():
                continue
            for item in dp.iterdir():
                if item.name == "ss":
                    continue
                dst = sys_bin / item.name
                if not dst.exists():
                    try:
                        dst.symlink_to(item)
                    except OSError:
                        pass
        path_without_ss = f"{no_ss_bin}:{sys_bin}"

        fx.ini_path.parent.mkdir(parents=True, exist_ok=True)
        fx.ini_path.write_text(
            f"database={fx.db_path}\nport=64742\nhost=127.0.0.1\nserverpassword=\n",
            encoding="utf-8",
        )

        pid_fd_dir = fx.root / "fake-proc/4321/fd"
        pid_fd_dir.mkdir(parents=True, exist_ok=True)
        (fx.root / "fake-proc/4321/stat").write_text("4321 (mumble-server) S 1 4321 4321 0 -1\n", encoding="utf-8")
        (pid_fd_dir / "3").symlink_to("socket:[10001]")
        (pid_fd_dir / "4").symlink_to("socket:[10002]")
        hex_ip = _encode_proc_ipv4("127.0.0.1")
        hex_port = f"{64742:04X}"
        (fx.root / "fake-proc/net/tcp").write_text(
            "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n"
            f"   0: {hex_ip}:{hex_port} 00000000:0000 0A 00000000:00000000 00:00000000 00000000 999 0 10001 1 0\n",
            encoding="utf-8",
        )
        (fx.root / "fake-proc/net/udp").write_text(
            "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n",
            encoding="utf-8",
        )

        res_no_udp = fx.run_install(path_override=path_without_ss, AF_PACKAGE_ACTION="update")
        self.assertNotEqual(res_no_udp.returncode, 0)
        self.assertIn("did not become ready with unit-owned TCP/UDP listeners", res_no_udp.stdout + res_no_udp.stderr)

        wrong_ip = _encode_proc_ipv4("10.0.0.5")
        (fx.root / "fake-proc/net/udp").write_text(
            "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n"
            f"   0: {wrong_ip}:{hex_port} 00000000:0000 07 00000000:00000000 00:00000000 00000000 999 0 10002 1 0\n",
            encoding="utf-8",
        )
        res_wrong_host = fx.run_install(path_override=path_without_ss, AF_PACKAGE_ACTION="update")
        self.assertNotEqual(res_wrong_host.returncode, 0)
        self.assertIn("did not become ready", res_wrong_host.stdout + res_wrong_host.stderr)

        (fx.root / "fake-proc/net/udp").write_text(
            "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n"
            f"   0: {hex_ip}:{hex_port} 00000000:0000 07 00000000:00000000 00:00000000 00000000 999 0 10002 1 0\n",
            encoding="utf-8",
        )
        res_ok = fx.run_install(path_override=path_without_ss, AF_PACKAGE_ACTION="update")
        self.assertEqual(res_ok.returncode, 0, res_ok.stdout + res_ok.stderr)
        self.assertTrue(fx.lock_path.is_file())

    def test_update_preserves_operator_config_port_and_superuser_password(self) -> None:
        fx = MumbleFixture(layout="debian13", firewall="ufw")
        self.addCleanup(fx.close)

        res1 = fx.run_install(AF_CONFIG_PASS="InitialSuperPass#1", AF_APP_PORT="64740")
        self.assertEqual(res1.returncode, 0, res1.stdout + res1.stderr)

        ini_text = fx.ini_path.read_text(encoding="utf-8")
        ini_text = ini_text.replace("serverpassword=\n", "serverpassword=OperatorRoomSecret\n")
        ini_text = re.sub(r"^welcometext=.*$", 'welcometext="Custom Clan Server"', ini_text, flags=re.M)
        ini_text = re.sub(r"^users=.*$", "users=250", ini_text, flags=re.M)
        fx.ini_path.write_text(ini_text, encoding="utf-8")

        res2 = fx.run_install(AF_PACKAGE_ACTION="update", TEST_APT_VERSION="1.5.800-1+deb13u1")
        self.assertEqual(res2.returncode, 0, res2.stdout + res2.stderr)

        updated_ini = fx.ini_path.read_text(encoding="utf-8")
        self.assertIn("port=64740\n", updated_ini)
        self.assertIn("serverpassword=OperatorRoomSecret\n", updated_ini)
        self.assertIn('welcometext="Custom Clan Server"\n', updated_ini)
        self.assertIn("users=250\n", updated_ini)
        self.assertEqual(_read_sqlite_superuser(fx.db_path), "InitialSuperPass#1")
        self.assertEqual(fx.readsupw_count(), 1)
        self.assertEqual(fx.receipt_path.read_text(encoding="utf-8").strip(), "1.5.800-1+deb13u1")

        res3 = fx.run_install(
            AF_PACKAGE_ACTION="update",
            TEST_APT_VERSION="1.5.801-1+deb13u1",
            AF_CONFIG_PASS="BlockedRotationPass",
            AF_KEEP_EXISTING_SECRETS="1",
        )
        self.assertEqual(res3.returncode, 0, res3.stdout + res3.stderr)
        self.assertEqual(_read_sqlite_superuser(fx.db_path), "InitialSuperPass#1")
        self.assertEqual(fx.readsupw_count(), 1)

    def test_empty_explicit_password_variables_fall_through_and_existing_rpc_disable_warns(self) -> None:
        fx = MumbleFixture(layout="debian13", firewall="ufw")
        self.addCleanup(fx.close)
        res = fx.run_install(AF_MUMBLE_SUPERUSER_PASSWORD="", AF_CONFIG_PASS="", AF_PASS="FallThrough!42")
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        self.assertEqual(_read_sqlite_superuser(fx.db_path), "FallThrough!42")

        # Operator re-enables Ice on loopback; the update disables it again but says so.
        ini = fx.ini_path.read_text(encoding="utf-8")
        fx.ini_path.write_text('ice="tcp -h 127.0.0.1 -p 6502"\n' + ini, encoding="utf-8")
        res2 = fx.run_install(AF_PACKAGE_ACTION="update")
        self.assertEqual(res2.returncode, 0, res2.stdout + res2.stderr)
        self.assertIn("disabled Mumble RPC setting 'ice'", res2.stdout + res2.stderr)
        self.assertNotRegex(fx.ini_path.read_text(encoding="utf-8"), r"(?m)^ice=")

    def test_reinstall_port_override_and_explicit_password_rotation(self) -> None:
        fx = MumbleFixture(layout="debian13", firewall="ufw")
        self.addCleanup(fx.close)

        res1 = fx.run_install(AF_CONFIG_PASS="FirstPass!1")
        self.assertEqual(res1.returncode, 0, res1.stdout + res1.stderr)

        res2 = fx.run_install(
            AF_PACKAGE_ACTION="reinstall",
            AF_APP_PORT="64800",
            AF_CONFIG_PASS="RotatedPass!2",
        )
        self.assertEqual(res2.returncode, 0, res2.stdout + res2.stderr)

        self.assertIn("port=64800\n", fx.ini_path.read_text(encoding="utf-8"))
        self.assertEqual(_read_sqlite_superuser(fx.db_path), "RotatedPass!2")
        self.assertEqual(fx.readsupw_count(), 2)
        self.assertIn("RotatedPass!2", fx.creds_path.read_text(encoding="utf-8"))
        self.assertNotIn("RotatedPass!2", fx.commands_raw())

        ufw_rules = json.loads(fx.ufw_state.read_text(encoding="utf-8"))["rules"]
        mumble_rules = sorted((r["to"], r["v6"]) for r in ufw_rules if r["comment"] == "AetherFlow: mumble")
        self.assertEqual(
            mumble_rules,
            [("64800/tcp", False), ("64800/tcp", True), ("64800/udp", False), ("64800/udp", True)],
        )

    def test_invalid_and_privileged_ports_rejected_with_reason(self) -> None:
        fx = MumbleFixture(layout="debian13", firewall="ufw")
        self.addCleanup(fx.close)
        for bad_port in ("abc", "70000", "064738", "-1", "80", "443", "1023"):
            with self.subTest(bad_port=bad_port):
                res = fx.run_install(AF_APP_PORT=bad_port)
                self.assertNotEqual(res.returncode, 0)
                self.assertIn("between 1024 and 65535", res.stdout + res.stderr)
                self.assertFalse(fx.lock_path.exists())
                self.assertFalse(fx.ini_path.exists())

    def test_superuser_password_validation_empty_newline_charset_and_length(self) -> None:
        fx = MumbleFixture(layout="debian13", firewall="ufw")
        self.addCleanup(fx.close)
        cases = [
            # An exported-but-empty variable is ignored (falls through to the next source); see
            # test_empty_explicit_password_variables_fall_through_and_existing_rpc_disable_warns.
            ("newline", "Bad\nPass", "must not contain newline"),
            ("cr", "Bad\rPass", "must not contain newline"),
            ("non_ascii", "Pässwörd!", "printable ASCII"),
            ("tab_ctrl", "Bad\tPass", "printable ASCII"),
            ("too_long_255", "A" * 255, "exceeds 254 bytes"),
        ]
        for label, bad_pw, expected_reason in cases:
            with self.subTest(case=label):
                res = fx.run_install(AF_MUMBLE_SUPERUSER_PASSWORD=bad_pw)
                self.assertNotEqual(res.returncode, 0)
                self.assertIn(expected_reason, res.stdout + res.stderr)
                self.assertFalse(fx.lock_path.exists())
                self.assertEqual(fx.readsupw_count(), 0)

        # Boundary: exactly 254 printable ASCII bytes MUST succeed!
        pw_254 = "B" * 254
        res_ok = fx.run_install(AF_MUMBLE_SUPERUSER_PASSWORD=pw_254)
        self.assertEqual(res_ok.returncode, 0, res_ok.stdout + res_ok.stderr)
        self.assertEqual(_read_sqlite_superuser(fx.db_path), pw_254)

    def test_fault_injection_apt_update_install_active_restart_readsupw(self) -> None:
        faults = [
            ("apt_update", {"TEST_FAIL_APT_UPDATE": "1"}, "apt-get update failed"),
            ("apt_install", {"TEST_FAIL_APT_INSTALL": "1"}, "Failed to install mumble-server via APT"),
            ("active", {"TEST_FAIL_ACTIVE": "1"}, "is not active"),
            ("restart", {"TEST_FAIL_RESTART": "1"}, "Failed to restart mumble-server.service"),
            ("readsupw", {"TEST_FAIL_READSUPW": "1"}, "Failed to set Mumble SuperUser password via -readsupw"),
        ]
        for label, extra, expected_reason in faults:
            with self.subTest(fault=label):
                fx = MumbleFixture(layout="debian13", firewall="ufw")
                self.addCleanup(fx.close)
                res = fx.run_install(**extra)
                self.assertNotEqual(res.returncode, 0)
                self.assertIn(expected_reason, res.stdout + res.stderr)
                self.assertFalse(fx.lock_path.exists())
                self.assertFalse(fx.receipt_path.exists())
                self.assertFalse(fx.creds_path.exists())
                ufw_rules = json.loads(fx.ufw_state.read_text(encoding="utf-8"))["rules"]
                self.assertEqual([r for r in ufw_rules if r["comment"] == "AetherFlow: mumble"], [])

    def test_firewall_rolled_back_on_post_sync_failure_fresh_and_update(self) -> None:
        fx = MumbleFixture(layout="debian13", firewall="ufw")
        self.addCleanup(fx.close)
        common_path = fx.root / "opt/AetherFlow/packages/common.sh"
        common_path.write_text(
            common_path.read_text(encoding="utf-8")
            + '\nwrite_lock() { if [[ "${TEST_FAIL_WRITE_LOCK:-0}" == "1" ]]; then print_error "Simulated post-sync lock write failure"; return 1; fi; touch "$(lock_path "$1")"; INSTALL_COMMITTED=true; }\n',
            encoding="utf-8",
        )

        res_fresh = fx.run_install(TEST_FAIL_WRITE_LOCK="1")
        self.assertNotEqual(res_fresh.returncode, 0)
        self.assertIn("Simulated post-sync lock write failure", res_fresh.stdout + res_fresh.stderr)
        ufw_rules = json.loads(fx.ufw_state.read_text(encoding="utf-8"))["rules"]
        self.assertEqual([r for r in ufw_rules if r["comment"] == "AetherFlow: mumble"], [])
        self.assertFalse(fx.receipt_path.exists())

        res_ok = fx.run_install(AF_APP_PORT="64738")
        self.assertEqual(res_ok.returncode, 0, res_ok.stdout + res_ok.stderr)

        res_re_fail = fx.run_install(
            AF_PACKAGE_ACTION="reinstall",
            AF_APP_PORT="64888",
            TEST_FAIL_WRITE_LOCK="1",
        )
        self.assertNotEqual(res_re_fail.returncode, 0)
        self.assertIn("Simulated post-sync lock write failure", res_re_fail.stdout + res_re_fail.stderr)
        ufw_rules_after = json.loads(fx.ufw_state.read_text(encoding="utf-8"))["rules"]
        mumble_rules = sorted((r["to"], r["v6"]) for r in ufw_rules_after if r["comment"] == "AetherFlow: mumble")
        self.assertEqual(
            mumble_rules,
            [("64738/tcp", False), ("64738/tcp", True), ("64738/udp", False), ("64738/udp", True)],
        )

    def test_symlinked_config_log_dir_and_remover_receipt_and_stop_failure_fail_closed(self) -> None:
        # 1. Symlinked config
        fx = MumbleFixture(layout="debian13", firewall="ufw")
        self.addCleanup(fx.close)
        (fx.root / "etc/mumble").mkdir(parents=True, exist_ok=True)
        outside = fx.root / "outside-target.ini"
        outside.write_text("port=12345\n", encoding="utf-8")
        (fx.root / "etc/mumble/mumble-server.ini").symlink_to(outside)

        res = fx.run_install()
        self.assertNotEqual(res.returncode, 0)
        self.assertIn("unsafe or symlinked", res.stdout + res.stderr)
        self.assertFalse(fx.lock_path.exists())
        self.assertEqual(outside.read_text(encoding="utf-8"), "port=12345\n")

        # 2. Symlinked LOG_DIR
        fx_log = MumbleFixture(layout="debian13", firewall="ufw")
        self.addCleanup(fx_log.close)
        outside_dir = fx_log.root / "outside-log-dir"
        outside_dir.mkdir()
        (fx_log.root / "var/log/mumble-server").symlink_to(outside_dir)

        res_log = fx_log.run_install()
        self.assertNotEqual(res_log.returncode, 0)
        self.assertIn("symlinked Mumble log directory", res_log.stdout + res_log.stderr)
        self.assertFalse(fx_log.lock_path.exists())

        # 3. Symlinked .af-version receipt + stop failure rejected by remover
        fx_rm = MumbleFixture(layout="debian13", firewall="ufw")
        self.addCleanup(fx_rm.close)
        res_in = fx_rm.run_install()
        self.assertEqual(res_in.returncode, 0, res_in.stdout + res_in.stderr)

        res_stop_fail = fx_rm.run_remove(DELETE_DATA="true", TEST_FAIL_STOP="1")
        self.assertNotEqual(res_stop_fail.returncode, 0)
        self.assertIn("Cannot prove mumble-server.service is stopped", res_stop_fail.stdout + res_stop_fail.stderr)
        self.assertTrue(fx_rm.db_path.is_file())

        victim = fx_rm.root / "victim-file"
        victim.write_text("do-not-delete\n", encoding="utf-8")
        fx_rm.receipt_path.unlink()
        fx_rm.receipt_path.symlink_to(victim)

        res_rm = fx_rm.run_remove(DELETE_DATA="false")
        self.assertNotEqual(res_rm.returncode, 0)
        self.assertIn("unsafe or symlinked version receipt", res_rm.stdout + res_rm.stderr)
        self.assertTrue(victim.is_file())

    def test_execstart_dropin_reset_and_prefixes_detected(self) -> None:
        fx = MumbleFixture(layout="debian13", firewall="ufw")
        self.addCleanup(fx.close)

        dropin_dir = fx.root / "etc/systemd/system/mumble-server.service.d"
        dropin_dir.mkdir(parents=True, exist_ok=True)
        custom_ini = fx.root / "etc/mumble/custom-dropin.ini"
        custom_ini.parent.mkdir(parents=True, exist_ok=True)
        custom_ini.write_text(DEBIAN13_INI_TEMPLATE, encoding="utf-8")
        (dropin_dir / "10-custom.conf").write_text(
            "[Service]\n"
            "# ExecStart=/usr/bin/mumble-server -ini /etc/mumble/commented.ini -fg\n"
            "ExecStart=\n"
            f"ExecStart=-@{fx.root}/usr/bin/mumble-server -ini {custom_ini} -fg\n",
            encoding="utf-8",
        )

        res = fx.run_install()
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        self.assertIn(f"database={fx.db_path}\n", custom_ini.read_text(encoding="utf-8"))
        self.assertNotRegex(custom_ini.read_text(encoding="utf-8").split("[Ice]", 1)[0], r"(?im)^\s*(ice|grpc|dbus)\s*=")

    def test_retained_uninstall_closes_firewall_and_keeps_data_then_reinstall_preserves(self) -> None:
        fx = MumbleFixture(layout="debian13", firewall="ufw")
        self.addCleanup(fx.close)

        res_in = fx.run_install(AF_CONFIG_PASS="KeepMe!2026", AF_APP_PORT="64777")
        self.assertEqual(res_in.returncode, 0, res_in.stdout + res_in.stderr)
        backup_dir = fx.root / "var/backups/aetherflow-mumble.abc123"
        backup_dir.mkdir(parents=True, exist_ok=True)
        (backup_dir / "marker").write_text("keep", encoding="utf-8")

        res_rm = fx.run_remove(DELETE_DATA="false")
        self.assertEqual(res_rm.returncode, 0, res_rm.stdout + res_rm.stderr)

        rm_progress = [int(m) for m in re.findall(r"\[PROGRESS:(\d+)\]", res_rm.stdout)]
        self.assertEqual(rm_progress[0], 0)
        self.assertEqual(rm_progress[-1], 100)
        self.assertEqual(rm_progress, sorted(rm_progress))

        reload_calls = [args for cmd, args in fx.commands() if cmd == "systemctl" and args[:1] == ["daemon-reload"]]
        self.assertEqual(len(reload_calls), 3)

        self.assertFalse(fx.lock_path.exists())
        self.assertTrue(fx.retained_path.is_file())
        self.assertFalse(fx.receipt_path.exists())

        self.assertTrue(fx.db_path.is_file())
        self.assertTrue(fx.ini_path.is_file())
        self.assertTrue(fx.creds_path.is_file())
        self.assertTrue(backup_dir.is_dir())
        self.assertTrue(fx.has_user("mumble-server"))
        apt_calls = [args for cmd, args in fx.commands() if cmd == "apt-get"]
        self.assertTrue(any("remove" in args and "mumble-server" in args for args in apt_calls), apt_calls)
        self.assertFalse(any("purge" in args for args in apt_calls), apt_calls)

        ufw_rules = json.loads(fx.ufw_state.read_text(encoding="utf-8"))["rules"]
        self.assertEqual([r for r in ufw_rules if r["comment"] == "AetherFlow: mumble"], [])
        self.assertTrue(any(r["comment"] == "AetherFlow: wireguard" for r in ufw_rules))

        res_re = fx.run_install()
        self.assertEqual(res_re.returncode, 0, res_re.stdout + res_re.stderr)
        self.assertIn("port=64777\n", fx.ini_path.read_text(encoding="utf-8"))
        self.assertEqual(_read_sqlite_superuser(fx.db_path), "KeepMe!2026")
        self.assertEqual(fx.readsupw_count(), 1)

    def test_delete_data_true_purges_package_data_config_creds_backups_and_user(self) -> None:
        fx = MumbleFixture(layout="debian13", firewall="ufw")
        self.addCleanup(fx.close)

        res_in = fx.run_install(AF_CONFIG_PASS="PurgeMe!99")
        self.assertEqual(res_in.returncode, 0, res_in.stdout + res_in.stderr)
        backup_dir = fx.root / "var/backups/aetherflow-mumble.xyz789"
        backup_dir.mkdir(parents=True, exist_ok=True)
        other_backup = fx.root / "var/backups/aetherflow-quassel.keep01"
        other_backup.mkdir(parents=True, exist_ok=True)

        res_rm = fx.run_remove(DELETE_DATA="true")
        self.assertEqual(res_rm.returncode, 0, res_rm.stdout + res_rm.stderr)

        self.assertFalse(fx.lock_path.exists())
        self.assertFalse(fx.retained_path.exists())
        self.assertFalse(fx.creds_path.exists())
        self.assertFalse(fx.receipt_path.exists())
        self.assertFalse((fx.root / "var/lib/mumble-server").exists())
        self.assertFalse((fx.root / "var/log/mumble-server").exists())
        self.assertFalse((fx.root / "etc/mumble").exists())
        self.assertFalse((fx.root / "etc/mumble-server.ini").exists())
        self.assertFalse(backup_dir.exists())
        self.assertTrue(other_backup.is_dir(), "Purge must never delete another package's backups")

        self.assertFalse(fx.has_user("mumble-server"))
        self.assertFalse(fx.has_group("mumble-server"))

        apt_calls = [args for cmd, args in fx.commands() if cmd == "apt-get"]
        self.assertTrue(any("purge" in args and "mumble-server" in args for args in apt_calls), apt_calls)

        ufw_rules = json.loads(fx.ufw_state.read_text(encoding="utf-8"))["rules"]
        self.assertEqual([r for r in ufw_rules if r["comment"] == "AetherFlow: mumble"], [])

    def test_distro_upgrade_debian12_to_debian13_transitions_unit_and_rolls_back_cleanly(self) -> None:
        fx = MumbleFixture(layout="debian12", firewall="ufw")
        self.addCleanup(fx.close)

        res_d12 = fx.run_install(AF_CONFIG_PASS="DistroUpgradePass!1", AF_APP_PORT="64745")
        self.assertEqual(res_d12.returncode, 0, res_d12.stdout + res_d12.stderr)
        self.assertTrue(fx.native_unit_path.is_file())
        self.assertTrue((fx.root / "etc/mumble-server.ini").is_file())
        self.assertTrue((fx.root / "usr/sbin/murmurd").is_file())
        self.assertTrue(fx.wants_symlink_path.is_symlink())

        # Add both an AetherFlow-marked drop-in and an operator drop-in.
        fx.native_dropin_dir.mkdir(parents=True, exist_ok=True)
        af_dropin = fx.native_dropin_dir / "10-af-compat.conf"
        op_dropin = fx.native_dropin_dir / "20-operator.conf"
        af_dropin.write_text(
            "# Managed by AetherFlow (native systemd unit for SysV-only mumble-server)\n[Service]\nLimitNOFILE=4096\n",
            encoding="utf-8",
        )
        op_dropin.write_text("[Service]\nNice=-5\n", encoding="utf-8")

        # 1. Failed Debian 12 -> Debian 13 distro upgrade must restore the native /etc unit,
        # drop-ins, /etc/mumble-server.ini, /usr/sbin/murmurd, and enabled wants symlink.
        fx.layout = "debian13"
        res_fail = fx.run_install(
            AF_PACKAGE_ACTION="update",
            TEST_APT_VERSION="1.5.735-5+deb13u1",
            TEST_FAIL_READINESS="1",
        )
        self.assertNotEqual(res_fail.returncode, 0)
        self.assertIn("did not become ready", res_fail.stdout + res_fail.stderr)
        self.assertTrue(fx.native_unit_path.is_file(), "Rollback must restore AetherFlow native unit")
        self.assertTrue(af_dropin.is_file(), "Rollback must restore marked drop-in")
        self.assertTrue(op_dropin.is_file(), "Rollback must preserve operator drop-in")
        self.assertTrue((fx.root / "etc/mumble-server.ini").is_file(), "Rollback must restore Debian 12 INI")
        self.assertFalse((fx.root / "etc/mumble/mumble-server.ini").exists())
        self.assertTrue(fx.wants_symlink_path.is_symlink() and fx.wants_symlink_path.exists())
        self.assertEqual(fx.receipt_path.read_text(encoding="utf-8").strip(), "1.3.4-4")

        # 2. Successful Debian 12 -> Debian 13 distro upgrade removes only our marked unit/drop-in
        # BEFORE config/binary detection, picks up the migrated /etc/mumble/mumble-server.ini,
        # switches to the vendor unit + /usr/bin/mumble-server, and preserves operator drop-ins & config.
        res_ok = fx.run_install(
            AF_PACKAGE_ACTION="update",
            TEST_APT_VERSION="1.5.735-5+deb13u1",
        )
        self.assertEqual(res_ok.returncode, 0, res_ok.stdout + res_ok.stderr)
        self.assertFalse(fx.native_unit_path.exists(), "Obsolete AetherFlow SysV-compat unit must be removed")
        self.assertFalse(af_dropin.exists(), "AetherFlow-marked drop-in must be removed")
        self.assertTrue(op_dropin.is_file(), "Operator drop-in must never be deleted")
        self.assertEqual(op_dropin.read_text(encoding="utf-8"), "[Service]\nNice=-5\n")
        self.assertTrue((fx.root / "usr/lib/systemd/system/mumble-server.service").is_file())
        self.assertTrue((fx.root / "etc/mumble/mumble-server.ini").is_file())
        self.assertIn("port=64745\n", (fx.root / "etc/mumble/mumble-server.ini").read_text(encoding="utf-8"))
        self.assertEqual(_read_sqlite_superuser(fx.db_path), "DistroUpgradePass!1")
        self.assertEqual(fx.receipt_path.read_text(encoding="utf-8").strip(), "1.5.735-5+deb13u1")
        self.assertTrue(fx.wants_symlink_path.is_symlink() and fx.wants_symlink_path.exists())
        self.assertIn("usr/lib/systemd/system/mumble-server.service", str(fx.wants_symlink_path.resolve()))

    def test_readiness_multi_host_and_hostname_resolution_ss_and_proc_fallback(self) -> None:
        # Part A: ss path with host="10.0.0.5 fd00::5" and host=voice.example.com
        fx = MumbleFixture(layout="debian13", firewall="ufw")
        self.addCleanup(fx.close)
        fx.set_ahosts("voice.example.com", ["10.0.0.5", "fd00::5"])

        fx.ini_path.parent.mkdir(parents=True, exist_ok=True)
        fx.ini_path.write_text(
            f'database={fx.db_path}\nport=64751\nhost="10.0.0.5 fd00::5"\nserverpassword=\n',
            encoding="utf-8",
        )
        # Missing fd00::5 must fail readiness (every resolved address must be bound)
        res_partial = fx.run_install(AF_PACKAGE_ACTION="update", TEST_SS_BIND_ADDRS="10.0.0.5")
        self.assertNotEqual(res_partial.returncode, 0)
        self.assertIn("did not become ready", res_partial.stdout + res_partial.stderr)

        # Binding both 10.0.0.5 and fd00::5 succeeds
        res_multi_ok = fx.run_install(AF_PACKAGE_ACTION="update", TEST_SS_BIND_ADDRS="10.0.0.5 fd00::5")
        self.assertEqual(res_multi_ok.returncode, 0, res_multi_ok.stdout + res_multi_ok.stderr)

        # Hostname resolution via getent ahosts
        fx.ini_path.write_text(
            f"database={fx.db_path}\nport=64751\nhost=unresolvable.invalid\nserverpassword=\n",
            encoding="utf-8",
        )
        res_bad_dns = fx.run_install(AF_PACKAGE_ACTION="update")
        self.assertNotEqual(res_bad_dns.returncode, 0)
        self.assertIn("did not become ready", res_bad_dns.stdout + res_bad_dns.stderr)

        fx.ini_path.write_text(
            f"database={fx.db_path}\nport=64751\nhost=voice.example.com\nserverpassword=\n",
            encoding="utf-8",
        )
        res_dns_partial = fx.run_install(AF_PACKAGE_ACTION="update", TEST_SS_BIND_ADDRS="10.0.0.5")
        self.assertNotEqual(res_dns_partial.returncode, 0)
        self.assertIn("did not become ready", res_dns_partial.stdout + res_dns_partial.stderr)

        res_dns_ok = fx.run_install(AF_PACKAGE_ACTION="update")
        self.assertEqual(res_dns_ok.returncode, 0, res_dns_ok.stdout + res_dns_ok.stderr)

        # Part B: /proc Python fallback with multi-host and hostname resolution
        path_no_ss = fx.make_path_without_ss()
        pid_fd_dir = fx.root / "fake-proc/4321/fd"
        pid_fd_dir.mkdir(parents=True, exist_ok=True)
        (fx.root / "fake-proc/4321/stat").write_text("4321 (mumble-server) S 1 4321 4321 0 -1\n", encoding="utf-8")
        for fd_num, inode in (("3", "20001"), ("4", "20002"), ("5", "20003"), ("6", "20004")):
            (pid_fd_dir / fd_num).symlink_to(f"socket:[{inode}]")
        v4_hex = _encode_proc_ipv4("10.0.0.5")
        v6_hex = _encode_proc_ipv6("fd00::5")
        port_hex = f"{64751:04X}"
        hdr = "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n"
        (fx.root / "fake-proc/net/tcp").write_text(
            hdr + f"   0: {v4_hex}:{port_hex} 00000000:0000 0A 00000000:00000000 00:00000000 00000000 999 0 20001 1 0\n",
            encoding="utf-8",
        )
        (fx.root / "fake-proc/net/udp").write_text(
            hdr + f"   0: {v4_hex}:{port_hex} 00000000:0000 07 00000000:00000000 00:00000000 00000000 999 0 20002 1 0\n",
            encoding="utf-8",
        )
        # Missing IPv6 listeners -> must fail
        (fx.root / "fake-proc/net/tcp6").write_text(hdr, encoding="utf-8")
        (fx.root / "fake-proc/net/udp6").write_text(hdr, encoding="utf-8")
        res_proc_partial = fx.run_install(path_override=path_no_ss, AF_PACKAGE_ACTION="update")
        self.assertNotEqual(res_proc_partial.returncode, 0)
        self.assertIn("did not become ready", res_proc_partial.stdout + res_proc_partial.stderr)

        # Add IPv6 listeners -> hostname voice.example.com and literal "10.0.0.5 fd00::5" both succeed
        (fx.root / "fake-proc/net/tcp6").write_text(
            hdr + f"   0: {v6_hex}:{port_hex} 00000000000000000000000000000000:0000 0A 00000000:00000000 00:00000000 00000000 999 0 20003 1 0\n",
            encoding="utf-8",
        )
        (fx.root / "fake-proc/net/udp6").write_text(
            hdr + f"   0: {v6_hex}:{port_hex} 00000000000000000000000000000000:0000 07 00000000:00000000 00:00000000 00000000 999 0 20004 1 0\n",
            encoding="utf-8",
        )
        res_proc_dns_ok = fx.run_install(path_override=path_no_ss, AF_PACKAGE_ACTION="update")
        self.assertEqual(res_proc_dns_ok.returncode, 0, res_proc_dns_ok.stdout + res_proc_dns_ok.stderr)

        fx.ini_path.write_text(
            f'database={fx.db_path}\nport=64751\nhost="10.0.0.5 fd00::5"\nserverpassword=\n',
            encoding="utf-8",
        )
        res_proc_multi_ok = fx.run_install(path_override=path_no_ss, AF_PACKAGE_ACTION="update")
        self.assertEqual(res_proc_multi_ok.returncode, 0, res_proc_multi_ok.stdout + res_proc_multi_ok.stderr)

    def test_server_password_qsettings_escaping_roundtrip_and_control_char_rejection(self) -> None:
        fx = MumbleFixture(layout="debian13", firewall="ufw")
        self.addCleanup(fx.close)

        # Control characters must be rejected with clear error reasons
        for label, bad_pw, expected_reason in (
            ("newline", "bad\npass", "must not contain newline"),
            ("cr", "bad\rpass", "must not contain newline"),
            ("tab", "bad\tpass", "must not contain control characters"),
            ("bel", "bad\x07pass", "must not contain control characters"),
        ):
            with self.subTest(bad=label):
                res = fx.run_install(AF_MUMBLE_SERVER_PASSWORD=bad_pw)
                self.assertNotEqual(res.returncode, 0)
                self.assertIn(expected_reason, res.stdout + res.stderr)
                self.assertFalse(fx.lock_path.exists())

        # Tricky QSettings INI metacharacters must round-trip as a single exact QString
        tricky_passwords = [
            "pass,with,commas",
            "semi;colon;comment",
            'quote"inside"and\\backslash',
            "trailing\\backslash\\",
            "  leading and trailing spaces  ",
            'eq=sign,semi;quote"bs\\',
            "@Invalid()",
            "@ByteArray(raw)",
            "@@already-at",
        ]
        for pw in tricky_passwords:
            with self.subTest(pw=pw):
                res = fx.run_install(AF_MUMBLE_SERVER_PASSWORD=pw)
                self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
                ini_text = fx.ini_path.read_text(encoding="utf-8")
                m = re.search(r"(?m)^serverpassword=(.*)$", ini_text)
                self.assertIsNotNone(m, ini_text)
                assert m is not None
                raw_val = m.group(1)
                self.assertTrue(raw_val.startswith('"') and raw_val.endswith('"'), raw_val)
                is_list, parsed = _qt_qsettings_parse_ini_value(raw_val)
                self.assertFalse(is_list, f"QSettings parsed {raw_val!r} as QStringList instead of QString!")
                self.assertEqual(parsed, pw)

    def test_disablesu_null_pw_preserved_on_update_unless_explicit_or_forced(self) -> None:
        fx = MumbleFixture(layout="debian13", firewall="ufw")
        self.addCleanup(fx.close)

        res_in = fx.run_install()
        self.assertEqual(res_in.returncode, 0, res_in.stdout + res_in.stderr)
        self.assertEqual(fx.readsupw_count(), 1)

        # Simulate `mumble-server -disablesu` storing pw = NULL on user_id = 0
        conn = sqlite3.connect(str(fx.db_path))
        try:
            conn.execute("UPDATE users SET pw = NULL WHERE user_id = 0")
            conn.commit()
        finally:
            conn.close()
        self.assertIsNone(_read_sqlite_superuser(fx.db_path))

        # 1. Update with AF_KEEP_EXISTING_SECRETS=1 must keep SuperUser disabled (pw=NULL)
        res_u1 = fx.run_install(AF_PACKAGE_ACTION="update", AF_KEEP_EXISTING_SECRETS="1")
        self.assertEqual(res_u1.returncode, 0, res_u1.stdout + res_u1.stderr)
        self.assertIsNone(_read_sqlite_superuser(fx.db_path))
        self.assertEqual(fx.readsupw_count(), 1)

        # 2. Update with default env (no explicit pass, no force rotation) also keeps SuperUser disabled
        res_u2 = fx.run_install(AF_PACKAGE_ACTION="update")
        self.assertEqual(res_u2.returncode, 0, res_u2.stdout + res_u2.stderr)
        self.assertIsNone(_read_sqlite_superuser(fx.db_path))
        self.assertEqual(fx.readsupw_count(), 1)

        # 3. Update with explicit password re-enables SuperUser
        res_u3 = fx.run_install(
            AF_PACKAGE_ACTION="update",
            AF_KEEP_EXISTING_SECRETS="0",
            AF_MUMBLE_SUPERUSER_PASSWORD="ReEnabledSuper!42",
        )
        self.assertEqual(res_u3.returncode, 0, res_u3.stdout + res_u3.stderr)
        self.assertEqual(_read_sqlite_superuser(fx.db_path), "ReEnabledSuper!42")
        self.assertEqual(fx.readsupw_count(), 2)

        # 4. Disable again, then AF_FORCE_PASSWORD_ROTATION=1 re-enables with random password
        conn = sqlite3.connect(str(fx.db_path))
        try:
            conn.execute("UPDATE users SET pw = NULL WHERE user_id = 0")
            conn.commit()
        finally:
            conn.close()
        res_u4 = fx.run_install(
            AF_PACKAGE_ACTION="update",
            AF_KEEP_EXISTING_SECRETS="0",
            AF_FORCE_PASSWORD_ROTATION="1",
        )
        self.assertEqual(res_u4.returncode, 0, res_u4.stdout + res_u4.stderr)
        new_pw = _read_sqlite_superuser(fx.db_path)
        self.assertIsNotNone(new_pw)
        assert new_pw is not None
        self.assertGreaterEqual(len(new_pw), 24)
        self.assertEqual(fx.readsupw_count(), 3)

    def test_firewall_rollback_default_port_and_incomplete_rollback_receipt(self) -> None:
        fx = MumbleFixture(layout="debian13", firewall="ufw")
        self.addCleanup(fx.close)
        common_path = fx.root / "opt/AetherFlow/packages/common.sh"
        common_path.write_text(
            common_path.read_text(encoding="utf-8")
            + '\nwrite_lock() { if [[ "${TEST_FAIL_WRITE_LOCK:-0}" == "1" ]]; then print_error "Simulated lock failure"; return 1; fi; touch "$(lock_path "$1")"; INSTALL_COMMITTED=true; }\n'
            + 'af_firewall_sync_package_ports_orig() { :; }\n',
            encoding="utf-8",
        )

        # Install active mumble, then remove port= line from INI so PREVIOUS_LISTEN_PORT="" (default 64738)
        res_ok = fx.run_install()
        self.assertEqual(res_ok.returncode, 0, res_ok.stdout + res_ok.stderr)
        ini_no_port = re.sub(r"(?m)^port=.*\n", "", fx.ini_path.read_text(encoding="utf-8"))
        fx.ini_path.write_text(ini_no_port, encoding="utf-8")

        # Update with explicit port 64888 that fails after firewall sync:
        # rollback MUST re-sync 64738/tcp + 64738/udp (NOT close firewall!).
        res_rb = fx.run_install(
            AF_PACKAGE_ACTION="update",
            AF_APP_PORT="64888",
            TEST_FAIL_WRITE_LOCK="1",
        )
        self.assertNotEqual(res_rb.returncode, 0)
        ufw_rules = json.loads(fx.ufw_state.read_text(encoding="utf-8"))["rules"]
        mumble_rules = sorted((r["to"], r["v6"]) for r in ufw_rules if r["comment"] == "AetherFlow: mumble")
        self.assertEqual(
            mumble_rules,
            [("64738/tcp", False), ("64738/tcp", True), ("64738/udp", False), ("64738/udp", True)],
        )

        # Now inject a firewall rollback failure: must emit incomplete_rollback receipt!
        fx2 = MumbleFixture(layout="debian13", firewall="ufw")
        self.addCleanup(fx2.close)
        common_path2 = fx2.root / "opt/AetherFlow/packages/common.sh"
        common_path2.write_text(
            common_path2.read_text(encoding="utf-8")
            + '\nwrite_lock() { print_error "Simulated post-sync failure"; return 1; }\n'
            + 'af_firewall_close_package() { return 1; }\n',
            encoding="utf-8",
        )
        res_inc = fx2.run_install()
        self.assertNotEqual(res_inc.returncode, 0)
        diag_match = re.search(r"AF_DIAG_FAILURE=(\{.*\})", res_inc.stderr)
        self.assertIsNotNone(diag_match, res_inc.stderr)
        assert diag_match is not None
        diag = json.loads(diag_match.group(1))
        self.assertEqual(diag["stage"], "rollback")
        self.assertEqual(diag["category"], "incomplete_rollback")
        self.assertIn("incomplete", diag["summary"].lower())

    def test_update_app_port_override_zero_ignored_and_privileged_port_migration(self) -> None:
        fx = MumbleFixture(layout="debian13", firewall="ufw")
        self.addCleanup(fx.close)

        res1 = fx.run_install(AF_APP_PORT="64740")
        self.assertEqual(res1.returncode, 0, res1.stdout + res1.stderr)
        self.assertIn("port=64740\n", fx.ini_path.read_text(encoding="utf-8"))

        # AF_APP_PORT=0 on update is NOT treated as an override (preserves 64740)
        res_zero = fx.run_install(AF_PACKAGE_ACTION="update", AF_APP_PORT="0")
        self.assertEqual(res_zero.returncode, 0, res_zero.stdout + res_zero.stderr)
        self.assertIn("port=64740\n", fx.ini_path.read_text(encoding="utf-8"))

        # Explicit AF_APP_PORT on update applies the new protocol port and resyncs firewall
        res_ovr = fx.run_install(AF_PACKAGE_ACTION="update", AF_APP_PORT="64810")
        self.assertEqual(res_ovr.returncode, 0, res_ovr.stdout + res_ovr.stderr)
        self.assertIn("port=64810\n", fx.ini_path.read_text(encoding="utf-8"))
        ufw_rules = json.loads(fx.ufw_state.read_text(encoding="utf-8"))["rules"]
        mumble_rules = sorted((r["to"], r["v6"]) for r in ufw_rules if r["comment"] == "AetherFlow: mumble")
        self.assertEqual(
            mumble_rules,
            [("64810/tcp", False), ("64810/tcp", True), ("64810/udp", False), ("64810/udp", True)],
        )

        # Existing privileged port < 1024: fails without override, succeeds with explicit unprivileged override
        fx.ini_path.write_text(
            re.sub(r"(?m)^port=.*$", "port=443", fx.ini_path.read_text(encoding="utf-8")),
            encoding="utf-8",
        )
        res_priv_fail = fx.run_install(AF_PACKAGE_ACTION="update")
        self.assertNotEqual(res_priv_fail.returncode, 0)
        self.assertIn("privileged (< 1024)", res_priv_fail.stdout + res_priv_fail.stderr)

        res_priv_migrate = fx.run_install(AF_PACKAGE_ACTION="update", AF_APP_PORT="64820")
        self.assertEqual(res_priv_migrate.returncode, 0, res_priv_migrate.stdout + res_priv_migrate.stderr)
        self.assertIn("port=64820\n", fx.ini_path.read_text(encoding="utf-8"))

    def test_unit_and_dropin_ownership_checks_installer_and_remover(self) -> None:
        # 1. Debian 12 installer must refuse to overwrite a non-AetherFlow /etc unit
        fx12 = MumbleFixture(layout="debian12", firewall="ufw")
        self.addCleanup(fx12.close)
        custom_unit_body = "[Unit]\nDescription=Operator Custom Mumble\n[Service]\nExecStart=/usr/sbin/murmurd -fg -ini /etc/mumble-server.ini\n"
        fx12.native_unit_path.write_text(custom_unit_body, encoding="utf-8")

        res_refuse = fx12.run_install()
        self.assertNotEqual(res_refuse.returncode, 0)
        self.assertIn("Refusing to overwrite non-AetherFlow systemd unit", res_refuse.stdout + res_refuse.stderr)
        self.assertEqual(fx12.native_unit_path.read_text(encoding="utf-8"), custom_unit_body)

        # 2. Remover leaves non-AetherFlow /etc unit and operator drop-ins untouched,
        # while deleting only files carrying NATIVE_UNIT_MARKER.
        fx13 = MumbleFixture(layout="debian13", firewall="ufw")
        self.addCleanup(fx13.close)
        res_in = fx13.run_install()
        self.assertEqual(res_in.returncode, 0, res_in.stdout + res_in.stderr)

        fx13.native_unit_path.write_text(custom_unit_body, encoding="utf-8")
        fx13.native_dropin_dir.mkdir(parents=True, exist_ok=True)
        op_dropin = fx13.native_dropin_dir / "20-operator.conf"
        af_dropin = fx13.native_dropin_dir / "10-af.conf"
        op_dropin.write_text("[Service]\nCPUQuota=50%\n", encoding="utf-8")
        af_dropin.write_text(
            "# Managed by AetherFlow (native systemd unit for SysV-only mumble-server)\n[Service]\nLimitNOFILE=4096\n",
            encoding="utf-8",
        )

        res_rm = fx13.run_remove(DELETE_DATA="false")
        self.assertEqual(res_rm.returncode, 0, res_rm.stdout + res_rm.stderr)
        self.assertTrue(fx13.native_unit_path.is_file(), "Remover must never delete non-AetherFlow unit")
        self.assertEqual(fx13.native_unit_path.read_text(encoding="utf-8"), custom_unit_body)
        self.assertTrue(op_dropin.is_file(), "Remover must never delete operator drop-ins")
        self.assertFalse(af_dropin.exists(), "Remover must delete AetherFlow-marked drop-ins")

    def test_failed_fresh_install_debian12_leaves_no_dangling_wants_symlink(self) -> None:
        fx = MumbleFixture(layout="debian12", firewall="ufw")
        self.addCleanup(fx.close)

        res_fail = fx.run_install(TEST_FAIL_READINESS="1")
        self.assertNotEqual(res_fail.returncode, 0)
        self.assertIn("did not become ready", res_fail.stdout + res_fail.stderr)
        self.assertFalse(fx.native_unit_path.exists())
        self.assertFalse(
            fx.wants_symlink_path.is_symlink() or fx.wants_symlink_path.exists(),
            "Failed fresh Debian 12 install must not leave a dangling multi-user.target.wants symlink",
        )

    def test_legacy_version_receipt_migrated_and_removed_without_reinstall(self) -> None:
        fx = MumbleFixture(layout="debian13", firewall="ufw")
        self.addCleanup(fx.close)

        # First install normally, then simulate legacy layout (only /var/lib/mumble-server/.af-version)
        res_in = fx.run_install()
        self.assertEqual(res_in.returncode, 0, res_in.stdout + res_in.stderr)
        ver = fx.receipt_path.read_text(encoding="utf-8").strip()
        fx.legacy_receipt_path.write_text(ver + "\n", encoding="utf-8")
        fx.receipt_path.unlink()
        (fx.root / "commands.log").unlink(missing_ok=True)

        # Update from legacy receipt: must NOT force --reinstall, writes new receipt, deletes legacy receipt
        res_mig = fx.run_install(AF_PACKAGE_ACTION="update")
        self.assertEqual(res_mig.returncode, 0, res_mig.stdout + res_mig.stderr)
        self.assertEqual(fx.receipt_path.read_text(encoding="utf-8").strip(), ver)
        self.assertFalse(fx.legacy_receipt_path.exists(), "Legacy receipt must be removed after commit_app_versions")
        apt_calls_1 = [args for cmd, args in fx.commands() if cmd == "apt-get" and "install" in args]
        self.assertTrue(apt_calls_1)
        self.assertFalse(any("--reinstall" in args for args in apt_calls_1), apt_calls_1)

        # Subsequent update with legacy receipt absent: still must NOT force --reinstall
        (fx.root / "commands.log").unlink(missing_ok=True)
        res_upd2 = fx.run_install(AF_PACKAGE_ACTION="update")
        self.assertEqual(res_upd2.returncode, 0, res_upd2.stdout + res_upd2.stderr)
        apt_calls_2 = [args for cmd, args in fx.commands() if cmd == "apt-get" and "install" in args]
        self.assertTrue(apt_calls_2)
        self.assertFalse(any("--reinstall" in args for args in apt_calls_2), apt_calls_2)

    def test_default_logfile_and_lock_dir_paths_are_rewritable_without_env_overrides(self) -> None:
        # Default paths must be assigned to plain variables before parameter expansion so
        # path-rewriting fixtures (like InstallerFixture.rewrite) isolate them instead of
        # falling through :-/abs/path to host /var/log/aetherflow or /install.
        install_src = INSTALL_SCRIPT.read_text(encoding="utf-8")
        remove_src = REMOVE_SCRIPT.read_text(encoding="utf-8")
        for forbidden in (
            ":- /var/log/aetherflow",
            ":-/var/log/aetherflow",
            ":- /install",
            ":-/install",
        ):
            self.assertNotIn(forbidden, install_src)
            self.assertNotIn(forbidden, remove_src)


class MumbleCatalogLifecycleContract(unittest.TestCase):
    assert_catalog_package_lifecycle = matrix.CatalogLifecycleMatrix.assert_catalog_package_lifecycle
    verify_active_state = matrix.CatalogLifecycleMatrix.verify_active_state
    verify_version_receipts_removed = matrix.CatalogLifecycleMatrix.verify_version_receipts_removed

    def test_catalog_lifecycle_contract(self) -> None:
        self.assert_catalog_package_lifecycle("mumble")


if __name__ == "__main__":
    unittest.main()
