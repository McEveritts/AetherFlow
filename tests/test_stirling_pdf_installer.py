#!/usr/bin/env python3
"""Isolated hermetic lifecycle, symlink-safety, checksum, locale, port-retention, scoped-backup,
Adoptium Java 25, auth-seed/scrub/login-verify, unpaper opt-in, rollback, and remover tests for Stirling-PDF."""
import hashlib
import json
import os
from pathlib import Path
import shutil
import stat
import subprocess
import sys
import tempfile
import time
import unittest
import zipfile

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "tests"))
from installer_test_helpers import replace_paths_once, stage_common_sh_into  # noqa: E402
import test_marketplace_catalog_lifecycle_matrix as matrix  # noqa: E402


MOCK_COMMAND = r'''#!/usr/bin/env python3
import hashlib
import ipaddress
import json
import os
from pathlib import Path
import re
import shutil
import stat
import struct
import sys
import time

DEFAULT_ROOT = "__TEST_ROOT__"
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

def log_cmd(extra=None):
    rec = {"cmd": command, "args": args, "lc_all": os.environ.get("LC_ALL", "")}
    if extra:
        rec.update(extra)
    with (root / "commands.jsonl").open("a", encoding="utf-8") as fh:
        fh.write(json.dumps(rec) + "\n")

def env_flag(name, default=""):
    return os.environ.get(name, default)

PROC_TCP_HEADER = "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n"

def _ipv4_to_proc_hex(ip_str: str) -> str:
    cleaned = (ip_str or "127.0.0.1").strip().strip("[]")
    if cleaned in ("", "*", "0.0.0.0"):
        cleaned = "0.0.0.0"
    try:
        ip_obj = ipaddress.ip_address(cleaned)
        if ip_obj.version == 4:
            word = struct.unpack("=I", ip_obj.packed)[0]
            return f"{word:08X}"
    except ValueError:
        pass
    return "0100007F"

def _ip_to_proc_entry(ip_str: str, force_tcp6_mapped: bool = False):
    cleaned = (ip_str or "127.0.0.1").strip()
    if cleaned.startswith("[") and cleaned.endswith("]"):
        cleaned = cleaned[1:-1]
    if cleaned == "*":
        return "tcp6", "00000000000000000000000000000000"
    if cleaned.lower() in ("", "localhost"):
        cleaned = "127.0.0.1"
    try:
        ip_obj = ipaddress.ip_address(cleaned)
    except ValueError:
        ip_obj = ipaddress.IPv4Address("127.0.0.1")
    if ip_obj.version == 4:
        if force_tcp6_mapped:
            mapped = ipaddress.IPv6Address(b"\x00" * 10 + b"\xff\xff" + ip_obj.packed)
            words = struct.unpack("=4I", mapped.packed)
            return "tcp6", "".join(f"{w:08X}" for w in words)
        word = struct.unpack("=I", ip_obj.packed)[0]
        return "tcp", f"{word:08X}"
    words = struct.unpack("=4I", ip_obj.packed)
    return "tcp6", "".join(f"{w:08X}" for w in words)

def _advance_clock_skew(delta_sec: int):
    skew_path_str = env_flag("AF_STIRLING_TEST_CLOCK_SKEW_FILE", "")
    if not skew_path_str or delta_sec <= 0:
        return
    skew_path = Path(skew_path_str)
    cur = 0
    if skew_path.is_file():
        try:
            cur = int(skew_path.read_text(encoding="utf-8").strip() or "0")
        except ValueError:
            cur = 0
    skew_path.write_text(f"{cur + delta_sec}\n", encoding="utf-8")

def _set_clock_skew_for_remaining(target_remaining: int):
    skew_path_str = env_flag("AF_STIRLING_TEST_CLOCK_SKEW_FILE", "")
    budget_str = env_flag("AF_STIRLING_JOB_BUDGET", "")
    start_str = env_flag("TEST_CLOCK_START_MONO", "")
    if not skew_path_str or not budget_str.isdigit():
        return
    budget = int(budget_str)
    elapsed = 0
    if start_str:
        try:
            elapsed = max(0, int(time.monotonic() - float(start_str)))
        except ValueError:
            elapsed = 0
    desired_skew = max(0, budget - elapsed - target_remaining)
    Path(skew_path_str).write_text(f"{desired_skew}\n", encoding="utf-8")

def _read_stirling_env():
    env_file = root / "etc/stirling-pdf/stirling-pdf.env"
    port = 8455
    addr = "127.0.0.1"
    if env_file.is_file():
        for raw in env_file.read_text(encoding="utf-8", errors="replace").splitlines():
            s = raw.strip()
            if not s or s.startswith("#") or "=" not in s:
                continue
            k, v = s.split("=", 1)
            v = v.strip().strip("\"'")
            if k.strip() == "SERVER_PORT" and v.isdigit():
                port = int(v)
            elif k.strip() == "SERVER_ADDRESS" and v:
                addr = v
    return addr, port

def _proc_root() -> Path:
    return Path(os.environ.get("AF_PROC_ROOT") or str(root / "proc"))

def _write_proc_pid(pid: int, ppid: int, comm: str, inode: int):
    pdir = _proc_root() / str(pid)
    fddir = pdir / "fd"
    fddir.mkdir(parents=True, exist_ok=True)
    (pdir / "stat").write_text(
        f"{pid} ({comm}) S {ppid} {pid} {pid} 0 -1 0 0 0 0 0 0 0 0 20 0 1 0 100 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 17 0 0 0 0 0 0\n",
        encoding="utf-8",
    )
    fd3 = fddir / "3"
    if fd3.exists() or fd3.is_symlink():
        fd3.unlink()
    fd3.symlink_to(f"socket:[{inode}]")

def _tcp_listen_line(slot: int, ip_hex: str, port: int, inode: int, uid: int = 998, is_v6: bool = False) -> str:
    rem_zero = "00000000000000000000000000000000" if is_v6 else "00000000"
    return (
        f"  {slot}: {ip_hex}:{port:04X} {rem_zero}:0000 0A 00000000:00000000 "
        f"00:00000000 00000000 {uid:5d}        0 {inode} 1 0000000000000000 100 0 0 10 0\n"
    )

def _clear_owned_listener():
    pr = _proc_root()
    shutil.rmtree(pr / "5432", ignore_errors=True)
    for table in ("tcp", "tcp6"):
        tcp_path = pr / "net" / table
        if tcp_path.is_file():
            lines = tcp_path.read_text(encoding="utf-8", errors="replace").splitlines(True)
            kept = [lines[0]] if lines else [PROC_TCP_HEADER]
            for ln in lines[1:]:
                if " 990001 " in ln:
                    continue
                kept.append(ln)
            tcp_path.write_text("".join(kept), encoding="utf-8")

def _set_owned_listener(addr: str, port: int):
    pr = _proc_root()
    (pr / "net").mkdir(parents=True, exist_ok=True)
    _clear_owned_listener()
    _write_proc_pid(5432, 1, "java", 990001)
    force_mapped = env_flag("TEST_LISTENER_TCP6_MAPPED", "0") == "1"
    table, ip_hex = _ip_to_proc_entry(addr, force_tcp6_mapped=force_mapped)
    tcp_path = pr / "net" / table
    existing = tcp_path.read_text(encoding="utf-8", errors="replace").splitlines(True) if tcp_path.is_file() else [PROC_TCP_HEADER]
    if not existing:
        existing = [PROC_TCP_HEADER]
    existing.append(_tcp_listen_line(len(existing) - 1, ip_hex, port, 990001, uid=998, is_v6=(table == "tcp6")))
    tcp_path.write_text("".join(existing), encoding="utf-8")

def _set_foreign_listener(addr: str, port: int, replace_all: bool = False):
    pr = _proc_root()
    (pr / "net").mkdir(parents=True, exist_ok=True)
    if replace_all:
        _clear_owned_listener()
    _write_proc_pid(9999, 1, "squatter", 880001)
    force_mapped = env_flag("TEST_LISTENER_TCP6_MAPPED", "0") == "1"
    table, ip_hex = _ip_to_proc_entry(addr, force_tcp6_mapped=force_mapped)
    tcp_path = pr / "net" / table
    existing = [PROC_TCP_HEADER] if replace_all or not tcp_path.is_file() else tcp_path.read_text(encoding="utf-8", errors="replace").splitlines(True)
    if not existing:
        existing = [PROC_TCP_HEADER]
    if not any(" 880001 " in ln for ln in existing):
        existing.append(_tcp_listen_line(len(existing) - 1, ip_hex, port, 880001, uid=1000, is_v6=(table == "tcp6")))
    tcp_path.write_text("".join(existing), encoding="utf-8")

def write_mock_java_bin(dest: Path, version: str):
    dest.parent.mkdir(parents=True, exist_ok=True)
    # Walk parents inside root so POSIX traversal checks pass
    cur = dest.parent
    while cur != root and root in cur.parents:
        cur.chmod(0o755)
        cur = cur.parent
    script = (
        "#!/bin/sh\n"
        f"printf '{{\"cmd\":\"real-java\",\"path\":\"%s\",\"lc_all\":\"%s\",\"java_tool_options\":\"%s\",\"_java_options\":\"%s\",\"jdk_java_options\":\"%s\"}}\\n' "
        f"\"{dest}\" \"${{LC_ALL:-}}\" \"${{JAVA_TOOL_OPTIONS:-}}\" \"${{_JAVA_OPTIONS:-}}\" \"${{JDK_JAVA_OPTIONS:-}}\" >> \"{root}/java-probes.jsonl\"\n"
        f"printf 'openjdk version \"{version}\" 2026-10-20 LTS\\nOpenJDK Runtime Environment Temurin\\n' >&2\n"
        "exit 0\n"
    )
    dest.write_text(script, encoding="utf-8")
    dest.chmod(0o755)

def unescape_systemd_quoted(raw: str) -> str:
    out = []
    i = 0
    n = len(raw)
    while i < n:
        ch = raw[i]
        if ch == "\\" and i + 1 < n:
            out.append(raw[i + 1])
            i += 2
        else:
            out.append(ch)
            i += 1
    return "".join(out)

def parse_initial_login_env(text: str):
    vals = {}
    for line in text.splitlines():
        s = line.strip()
        if not s or s.startswith("#") or "=" not in s:
            continue
        k, v = s.split("=", 1)
        v = v.strip()
        if len(v) >= 2 and v[0] == '"' and v[-1] == '"':
            v = unescape_systemd_quoted(v[1:-1])
        vals[k.strip()] = v
    return vals.get("SECURITY_INITIALLOGIN_USERNAME", ""), vals.get("SECURITY_INITIALLOGIN_PASSWORD", "")

if command == "chown":
    log_cmd()
    sys.exit(0)

if command == "dpkg":
    log_cmd()
    if "--print-architecture" in args:
        print(env_flag("TEST_ARCH", "amd64"))
        sys.exit(0)
    if "--configure" in args:
        if env_flag("TEST_FAILURE") == "dpkg-configure-fail":
            sys.stderr.write("dpkg: error processing package mock (--configure)\n")
            sys.exit(2)
        sys.exit(0)
    if "--compare-versions" in args:
        sys.path.insert(0, str(Path("__REPO_ROOT__") / "tests"))
        from installer_test_helpers import dpkg_compare_versions_exit_code
        sys.exit(dpkg_compare_versions_exit_code(args))
    sys.exit(0)

if command == "dpkg-query":
    log_cmd()
    state = load_state()
    pkgs = []
    if state.get("installed_jre_pkg") == "temurin-25-jre":
        pkgs.append("temurin-25-jre")
    extra = [x.strip() for x in env_flag("TEST_EXTRA_TEMURIN_PKGS", "").split(",") if x.strip()]
    for p in extra:
        if p not in pkgs:
            pkgs.append(p)
    target_pkg = args[-1] if args else "temurin-*"
    fmt = ""
    for a in args:
        if a.startswith("-f="):
            fmt = a[3:]
    if target_pkg == "temurin-*":
        if not pkgs:
            sys.exit(1)
        for p in pkgs:
            print(f"{p}\tinstalled")
        sys.exit(0)
    if target_pkg in pkgs:
        if "${Package}" in fmt:
            print(f"{target_pkg}\tinstalled")
        else:
            print("installed")
        sys.exit(0)
    sys.exit(1)

if command == "gpg":
    gnupghome = os.environ.get("GNUPGHOME", "")
    gnupghome_mode = None
    if gnupghome and Path(gnupghome).is_dir():
        gnupghome_mode = oct(Path(gnupghome).stat().st_mode & 0o777)
    log_cmd({"gnupghome": gnupghome, "gnupghome_mode": gnupghome_mode})
    failure = env_flag("TEST_FAILURE", "")
    if "--show-keys" in args:
        if failure == "adoptium-fpr-mismatch":
            print("pub:-:2048:1:DEADBEEFDEADBEEF:1637072180:::-:::scESC::::::23::0:")
            print("fpr:::::::::AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA:")
            sys.exit(0)
        if failure == "adoptium-multi-key":
            print("pub:-:2048:1:843C48A565F8F04B:1637072180:::-:::scESC::::::23::0:")
            print("fpr:::::::::3B04D753C9050D9A5D343F39843C48A565F8F04B:")
            print("pub:-:2048:1:1111111111111111:1637072180:::-:::scESC::::::23::0:")
            print("fpr:::::::::BBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBB:")
            sys.exit(0)
        fpr = env_flag("TEST_ADOPTIUM_GPG_FPR", "3B04D753C9050D9A5D343F39843C48A565F8F04B")
        print("pub:-:2048:1:843C48A565F8F04B:1637072180:::-:::scESC::::::23::0:")
        print(f"fpr:::::::::{fpr}:")
        print("uid:-::::1637072180::hash::Adoptium GPG Key <temurin-dev@eclipse.org>::::::::::0:")
        print("sub:-:2048:1:3F4A517504A9CD61:1637072180::::::e::::::23:")
        print("fpr:::::::::45B0F08FF61F64C1C1F61E173F4A517504A9CD61:")
        sys.exit(0)
    out_path = None
    in_path = None
    i = 0
    while i < len(args):
        if args[i] in ("-o", "--output") and i + 1 < len(args):
            out_path = args[i + 1]
            i += 2
            continue
        if not args[i].startswith("-"):
            in_path = args[i]
        i += 1
    if out_path and in_path and Path(in_path).is_file():
        Path(out_path).write_bytes(b"DEARMORED:" + Path(in_path).read_bytes())
        sys.exit(0)
    sys.exit(1)

if command == "id":
    log_cmd()
    if args == ["-u"]:
        print("0")
        sys.exit(0)
    if args == ["-u", "stirling-pdf"]:
        state = load_state()
        if state.get("user_stirling_pdf"):
            print("998")
            sys.exit(0)
        sys.exit(1)
    sys.exit(0)

if command == "useradd":
    log_cmd()
    state = load_state()
    state["user_stirling_pdf"] = True
    state["group_stirling_pdf"] = True
    state["useradd_args"] = args
    save_state(state)
    sys.exit(0)

if command == "getent":
    log_cmd()
    state = load_state()
    if len(args) >= 2 and args[1] == "stirling-pdf":
        if args[0] == "passwd" and state.get("user_stirling_pdf"):
            print("stirling-pdf:x:998:998::/var/lib/stirling-pdf:/usr/sbin/nologin")
            sys.exit(0)
        if args[0] == "group" and state.get("group_stirling_pdf"):
            print("stirling-pdf:x:998:")
            sys.exit(0)
        sys.exit(2)
    sys.exit(2)

if command in ("userdel", "groupdel"):
    log_cmd()
    state = load_state()
    if command == "userdel" and args and args[-1] == "stirling-pdf":
        state["user_stirling_pdf"] = False
        state["purged_user"] = True
        save_state(state)
    elif command == "groupdel" and args and args[-1] == "stirling-pdf":
        state["group_stirling_pdf"] = False
        state["purged_group"] = True
        save_state(state)
    sys.exit(0)

def has_active_adoptium_apt_source():
    def list_has_adoptium(path: Path) -> bool:
        if not path.is_file():
            return False
        for raw in path.read_text(encoding="utf-8", errors="replace").splitlines():
            active = raw.split("#", 1)[0].strip()
            if active and "packages.adoptium.net" in active.lower():
                return True
        return False

    def sources_has_adoptium(path: Path) -> bool:
        if not path.is_file():
            return False
        content = path.read_text(encoding="utf-8", errors="replace")
        for stanza in re.split(r"\r?\n[ \t]*\r?\n", content):
            fields = {}
            cur_key = None
            for raw in stanza.splitlines():
                if not raw.strip() or raw.lstrip().startswith("#"):
                    continue
                if raw[0] in (" ", "\t") and cur_key is not None:
                    fields[cur_key] += " " + raw.strip()
                    continue
                if ":" in raw:
                    k, v = raw.split(":", 1)
                    cur_key = k.strip().lower()
                    fields[cur_key] = v.strip()
            if not fields:
                continue
            if fields.get("enabled", "yes").strip().lower() in ("no", "false", "0"):
                continue
            if "packages.adoptium.net" in fields.get("uris", "").lower():
                return True
        return False

    if list_has_adoptium(root / "etc/apt/sources.list"):
        return True
    sdir = root / "etc/apt/sources.list.d"
    if sdir.is_dir():
        for p in sorted(sdir.iterdir()):
            if p.name.endswith(".list") and list_has_adoptium(p):
                return True
            if p.name.endswith(".sources") and sources_has_adoptium(p):
                return True
    return False

if command == "apt-cache":
    log_cmd()
    base_avail = {x.strip() for x in env_flag("TEST_APT_AVAILABLE", "unpaper,ocrmypdf,pngquant").split(",") if x.strip()}
    if has_active_adoptium_apt_source() and env_flag("TEST_ADOPTIUM_HAS_TEMURIN25", "1") == "1":
        base_avail.add("temurin-25-jre")
    if len(args) >= 2 and args[0] == "policy":
        pkg = args[1]
        localized = env_flag("TEST_LOCALIZED_APT", "0") == "1" and os.environ.get("LC_ALL", "") != "C"
        label = "Candidat :" if localized else "Candidate:"
        if pkg in base_avail:
            print(f"{pkg}:\n  Installed: (none)\n  {label} 1.0-mock\n")
        else:
            print(f"{pkg}:\n  Installed: (none)\n  {label} (none)\n")
        sys.exit(0)
    if len(args) >= 2 and args[0] == "rdepends":
        pkg = args[-1]
        rdeps = [x.strip() for x in env_flag("TEST_APT_RDEPENDS", "").split(",") if x.strip()]
        print(pkg)
        print("Reverse Depends:")
        for rd in rdeps:
            print(f"  {rd}")
        sys.exit(0)
    sys.exit(0)

if command == "apt-get":
    log_cmd()
    slow_apt = env_flag("TEST_SLOW_APT_SECONDS", "")
    if slow_apt:
        time.sleep(float(slow_apt))
    slow_apt_update = env_flag("TEST_SLOW_APT_UPDATE_SECONDS", "")
    if slow_apt_update and "update" in args:
        time.sleep(float(slow_apt_update))
    slow_apt_install = env_flag("TEST_SLOW_APT_INSTALL_SECONDS", "")
    if slow_apt_install and "install" in args:
        time.sleep(float(slow_apt_install))
    adv_upd = env_flag("TEST_APT_UPDATE_ADVANCE_SECONDS", "")
    if adv_upd and "update" in args:
        _advance_clock_skew(int(adv_upd))
    set_rem_upd = env_flag("TEST_APT_UPDATE_SET_REMAINING", "")
    if set_rem_upd and "update" in args:
        _set_clock_skew_for_remaining(int(set_rem_upd))
    adv_inst = env_flag("TEST_APT_INSTALL_ADVANCE_SECONDS", "")
    if adv_inst and "install" in args:
        _advance_clock_skew(int(adv_inst))
    state = load_state()
    failure = env_flag("TEST_FAILURE", "")
    if "update" in args:
        sources_file = root / "etc/apt/sources.list.d/adoptium.sources"
        if failure == "apt-update-after-adoptium" and sources_file.is_file():
            sys.stderr.write("E: Failed to fetch adoptium repo\n")
            sys.exit(100)
        if failure == "apt-update-after-adoptium-rewrite" and sources_file.is_file() and "Suites: bookworm" in sources_file.read_text(encoding="utf-8", errors="replace"):
            sys.stderr.write("E: Failed to fetch rewritten adoptium repo\n")
            sys.exit(100)
        sys.exit(0)
    if "purge" in args:
        is_sim = ("-s" in args) or ("--simulate" in args) or ("--dry-run" in args)
        if is_sim:
            if failure == "apt-simulate-purge-fail":
                sys.stderr.write("E: Unable to simulate purge\n")
                sys.exit(100)
            extra_removed = [x.strip() for x in env_flag("TEST_APT_SIMULATE_EXTRA_REMOVED", "").split(",") if x.strip()]
            extra_install = [x.strip() for x in env_flag("TEST_APT_SIMULATE_EXTRA_INSTALL", "").split(",") if x.strip()]
            print("NOTE: This is only a simulation!")
            if extra_install:
                print("The following NEW packages will be installed:")
                print("  " + " ".join(extra_install))
            removed_list = ["temurin-25-jre*"] + [f"{p}*" for p in extra_removed]
            print("The following packages will be REMOVED:")
            print("  " + " ".join(removed_list))
            for p in extra_install:
                print(f"Inst {p} [1.0-mock]")
            print("Purg temurin-25-jre [25.0.1+8-1]")
            for p in extra_removed:
                print(f"Purg {p} [1.0-mock]")
            sys.exit(0)
        if failure == "apt-purge-temurin-fail" and "temurin-25-jre" in args:
            sys.stderr.write("E: Failed to purge temurin-25-jre\n")
            sys.exit(100)
        purged = state.get("purged_pkgs", [])
        for tok in args:
            if tok in ("purge", "-y", "-qq") or tok.startswith("-"):
                continue
            if tok not in purged:
                purged.append(tok)
            if tok == "temurin-25-jre" and state.get("installed_jre_pkg") == "temurin-25-jre":
                state["installed_jre_pkg"] = None
        state["purged_pkgs"] = purged
        save_state(state)
        sys.exit(0)
    if "install" in args:
        installed = state.get("installed_pkgs", [])
        install_calls = state.get("apt_install_calls", [])
        install_calls.append(args)
        state["apt_install_calls"] = install_calls
        for tok in args:
            if tok in ("install", "-y", "-qq", "--no-install-recommends") or tok.startswith("-"):
                continue
            if tok.startswith("DPkg::"):
                continue
            if tok not in installed:
                installed.append(tok)
        state["installed_pkgs"] = installed
        arch = env_flag("TEST_ARCH", "amd64")
        ver = env_flag("TEST_INSTALLED_JAVA_VERSION", "25.0.1")
        if "temurin-25-jre" in args:
            state["installed_jre_pkg"] = "temurin-25-jre"
            state["java_version"] = ver
            real_java = root / f"usr/lib/jvm/temurin-25-jre-{arch}/bin/java"
            write_mock_java_bin(real_java, ver)
            sys_java = root / "usr/bin/java"
            sys_java.parent.mkdir(parents=True, exist_ok=True)
            if sys_java.exists() or sys_java.is_symlink():
                sys_java.unlink()
            sys_java.symlink_to(real_java)
        elif "openjdk-25-jre-headless" in args:
            state["installed_jre_pkg"] = "openjdk-25-jre-headless"
            state["java_version"] = ver
            real_java = root / f"usr/lib/jvm/java-25-openjdk-{arch}/bin/java"
            write_mock_java_bin(real_java, ver)
            sys_java = root / "usr/bin/java"
            sys_java.parent.mkdir(parents=True, exist_ok=True)
            if sys_java.exists() or sys_java.is_symlink():
                sys_java.unlink()
            sys_java.symlink_to(real_java)
        save_state(state)
    sys.exit(0)

if command == "java":
    log_cmd({
        "java_tool_options": os.environ.get("JAVA_TOOL_OPTIONS", ""),
        "_java_options": os.environ.get("_JAVA_OPTIONS", ""),
        "jdk_java_options": os.environ.get("JDK_JAVA_OPTIONS", ""),
    })
    state = load_state()
    java_ver = state.get("java_version") or env_flag("TEST_PREINSTALLED_JAVA_VERSION", "")
    if not java_ver:
        sys.exit(127)
    if "-version" in args:
        sys.stderr.write(f'openjdk version "{java_ver}" 2026-10-20 LTS\nOpenJDK Runtime Environment Temurin\n')
        sys.exit(0)
    sys.exit(0)

if command in ("systemctl", "_systemctl-py"):
    command = "systemctl"
    log_cmd()
    running = root / ".service-running"
    enabled = root / ".service-enabled"
    sub = args[0] if args else ""
    if sub in ("daemon-reload", "reset-failed"):
        sys.exit(0)
    if sub == "enable":
        enabled.touch()
        if "--now" in args:
            running.touch()
        sys.exit(0)
    if sub == "disable":
        enabled.unlink(missing_ok=True)
        sys.exit(0)
    if sub == "stop":
        running.unlink(missing_ok=True)
        _clear_owned_listener()
        sys.exit(0)
    if sub in ("start", "restart"):
        if env_flag("TEST_FAILURE") == "restart":
            sys.exit(1)
        init_env = root / "etc/stirling-pdf/initial-login.env"
        exists = init_env.is_file()
        content = init_env.read_text(encoding="utf-8") if exists else None
        mode = oct(init_env.stat().st_mode & 0o777) if exists else None
        snap = {"exists": exists, "mode": mode, "content": content}
        with (root / "activation-snapshots.jsonl").open("a", encoding="utf-8") as fh:
            fh.write(json.dumps(snap) + "\n")
        if exists and content:
            u, p = parse_initial_login_env(content)
            state = load_state()
            state["seeded_user"] = u
            state["seeded_pass_sha256"] = hashlib.sha256(p.encode("utf-8")).hexdigest()
            save_state(state)
            # Simulate Stirling-PDF creating the H2 DB on first boot
            configs_dir = root / "var/lib/stirling-pdf/configs"
            if configs_dir.is_dir() and not list(configs_dir.glob("stirling-pdf-DB-*.mv.db")):
                (configs_dir / "stirling-pdf-DB-2.3.232.mv.db").write_bytes(b"H2-bootstrapped-by-stirling-v3")
        running.touch()
        addr, port = _read_stirling_env()
        listener_mode = env_flag("TEST_LISTENER_MODE", "owned")
        if listener_mode == "foreign-after-start":
            _clear_owned_listener()
            _set_foreign_listener(addr, port, replace_all=False)
        elif listener_mode == "foreign-wildcard-after-start":
            _set_owned_listener(addr, port)
            _set_foreign_listener("0.0.0.0", port, replace_all=False)
        else:
            _set_owned_listener(addr, port)
        sys.exit(0)
    if sub == "is-active":
        is_up = running.exists()
        if "--quiet" not in args:
            print("active" if is_up else "inactive")
        sys.exit(0 if is_up else 3)
    if sub == "is-enabled":
        is_en = enabled.exists()
        if "--quiet" not in args:
            print("enabled" if is_en else "disabled")
        sys.exit(0 if is_en else 1)
    if sub == "show":
        is_up = running.exists()
        is_en = enabled.exists()
        unit_file = root / "etc/systemd/system/af-stirling-pdf.service"
        load_state_str = "loaded" if unit_file.exists() else "not-found"
        state = load_state()
        print(f"LoadState={load_state_str}")
        print(f"ActiveState={'active' if is_up else 'inactive'}")
        print(f"MainPID={5432 if is_up else 0}")
        print("ControlGroup=")
        print(f"NRestarts={state.get('n_restarts', 0)}")
        print(f"UnitFileState={'enabled' if is_en else 'disabled'}")
        sys.exit(0)
    sys.exit(0)

if command == "curl":
    url = ""
    out_file = None
    write_out = None
    data_binary = None
    max_time = None
    retry_max_time = None
    proto = None
    proto_redir = None
    method = "GET"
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
        if a == "--max-time" and i + 1 < len(args):
            max_time = args[i + 1]
            i += 2
            continue
        if a == "--retry-max-time" and i + 1 < len(args):
            retry_max_time = args[i + 1]
            i += 2
            continue
        if a == "--proto" and i + 1 < len(args):
            proto = args[i + 1]
            i += 2
            continue
        if a.startswith("--proto="):
            proto = a.split("=", 1)[1]
            i += 1
            continue
        if a == "--proto-redir" and i + 1 < len(args):
            proto_redir = args[i + 1]
            i += 2
            continue
        if a.startswith("--proto-redir="):
            proto_redir = a.split("=", 1)[1]
            i += 1
            continue
        if a == "--data-binary" and i + 1 < len(args):
            data_binary = args[i + 1]
            i += 2
            continue
        if a.startswith("--data-binary="):
            data_binary = a.split("=", 1)[1]
            i += 1
            continue
        if a in ("-K", "--config", "-H", "--header", "--connect-timeout", "--retry", "--noproxy", "--max-filesize"):
            i += 2
            continue
        if a.startswith("http://") or a.startswith("https://"):
            url = a
        i += 1

    log_cmd({
        "url": url,
        "method": method,
        "max_time": max_time,
        "retry_max_time": retry_max_time,
        "proto": proto,
        "proto_redir": proto_redir,
    })

    version = env_flag("TEST_VERSION", "3.6.1")
    failure = env_flag("TEST_FAILURE", "")
    jar_path = root / f"fixtures/Stirling-PDF-with-login-{version}.jar"
    jar_sha = hashlib.sha256(jar_path.read_bytes()).hexdigest() if jar_path.exists() else "0" * 64

    # 1a. Adoptium InRelease suite probe
    m_suite = re.fullmatch(r"https://packages\.adoptium\.net/artifactory/deb/dists/([^/]+)/InRelease", url)
    if m_suite:
        suite = m_suite.group(1)
        allowed_suites = {s.strip() for s in env_flag("TEST_ADOPTIUM_SUITES", "bookworm,trixie,jammy,noble").split(",") if s.strip()}
        if failure == "adoptium-inrelease-404" or suite not in allowed_suites:
            sys.exit(22)
        sys.exit(0)

    # 1b. Adoptium GPG signing key
    if url == "https://packages.adoptium.net/artifactory/api/gpg/key/public":
        key_file = root / "fixtures/adoptium-public.key"
        data = b"TAMPERED-KEY" if failure == "adoptium-key-mismatch" else key_file.read_bytes()
        if out_file:
            Path(out_file).write_bytes(data)
        else:
            sys.stdout.buffer.write(data)
        sys.exit(0)

    # 2. github_latest_tag redirect probe
    if url == "https://github.com/Stirling-Tools/Stirling-PDF/releases/latest":
        if write_out == "%{url_effective}":
            sys.stdout.write(f"https://github.com/Stirling-Tools/Stirling-PDF/releases/tag/v{version}")
        sys.exit(0)

    # 3. GitHub API release metadata
    if url.startswith("https://api.github.com/repos/Stirling-Tools/Stirling-PDF/releases/tags/"):
        tag_ver = url.rsplit("/", 1)[-1].lstrip("v")
        tag_jar = root / f"fixtures/Stirling-PDF-with-login-{tag_ver}.jar"
        tag_sha = hashlib.sha256(tag_jar.read_bytes()).hexdigest() if tag_jar.exists() else jar_sha
        if failure == "empty-release-json":
            sys.exit(22)
        if failure == "bad-json":
            sys.stdout.write("{not valid json")
            sys.exit(0)
        if failure == "no-checksum":
            payload = {
                "tag_name": f"v{tag_ver}",
                "assets": [
                    {
                        "name": "Stirling-PDF-with-login.jar",
                        "browser_download_url": f"https://github.com/Stirling-Tools/Stirling-PDF/releases/download/v{tag_ver}/Stirling-PDF-with-login.jar",
                    }
                ],
            }
            sys.stdout.write(json.dumps(payload))
            sys.exit(0)
        if failure == "bad-digest-algo":
            digest_val = "sha512:" + ("b" * 128)
        elif failure == "checksum-mismatch":
            digest_val = "sha256:" + ("a" * 64)
        else:
            digest_val = "sha256:" + tag_sha

        payload = {
            "tag_name": f"v{tag_ver}",
            "assets": [
                {
                    "name": "Stirling-PDF-linux-x86_64.AppImage",
                    "digest": "sha256:" + ("1" * 64),
                    "browser_download_url": f"https://github.com/Stirling-Tools/Stirling-PDF/releases/download/v{tag_ver}/Stirling-PDF-linux-x86_64.AppImage",
                },
                {
                    "name": "Stirling-PDF.jar",
                    "digest": "sha256:" + ("2" * 64),
                    "browser_download_url": f"https://github.com/Stirling-Tools/Stirling-PDF/releases/download/v{tag_ver}/Stirling-PDF.jar",
                },
                {
                    "name": "Stirling-PDF-server.jar",
                    "digest": "sha256:" + ("3" * 64),
                    "browser_download_url": f"https://github.com/Stirling-Tools/Stirling-PDF/releases/download/v{tag_ver}/Stirling-PDF-server.jar",
                },
                {
                    "name": "Stirling-PDF-with-login.jar",
                    "digest": digest_val,
                    "browser_download_url": f"https://github.com/Stirling-Tools/Stirling-PDF/releases/download/v{tag_ver}/Stirling-PDF-with-login.jar",
                },
            ],
        }
        sys.stdout.write(json.dumps(payload))
        sys.exit(0)

    # 4. JAR download
    if url.endswith("/Stirling-PDF-with-login.jar"):
        m_dl = re.search(r"/releases/download/v([^/]+)/Stirling-PDF-with-login\.jar$", url)
        dl_ver = m_dl.group(1) if m_dl else version
        dl_jar = root / f"fixtures/Stirling-PDF-with-login-{dl_ver}.jar"
        if not dl_jar.exists():
            sys.exit(22)
        if out_file:
            shutil.copyfile(dl_jar, out_file)
        jar_set_rem = env_flag("TEST_JAR_CURL_SET_REMAINING", "")
        if jar_set_rem:
            _set_clock_skew_for_remaining(int(jar_set_rem))
        sys.exit(0)

    # 5. Readiness endpoint (/api/v1/info/status)
    if "/api/v1/info/status" in url:
        adv_rd = env_flag("TEST_READINESS_CURL_ADVANCE_SECONDS", "")
        if adv_rd:
            _advance_clock_skew(int(adv_rd))
        if failure == "readiness":
            sys.exit(7)
        if not (root / ".service-running").exists():
            sys.exit(7)
        body = json.dumps({"status": "UP", "version": version})
        if out_file and out_file != "/dev/null":
            Path(out_file).write_text(body, encoding="utf-8")
        elif out_file != "/dev/null":
            sys.stdout.write(body)
        if write_out == "%{http_code}":
            sys.stdout.write("200")
        if env_flag("TEST_LISTENER_MODE") == "hijack-before-login" and not (root / "etc/stirling-pdf/initial-login.env").exists():
            addr, port = _read_stirling_env()
            _set_foreign_listener(addr, port, replace_all=True)
        sys.exit(0)

    # 6. Login verification endpoint (/api/v1/auth/login)
    if "/api/v1/auth/login" in url:
        if not (root / ".service-running").exists():
            if write_out == "%{http_code}":
                sys.stdout.write("000")
            sys.exit(7)
        payload_file = None
        payload_mode = None
        used_stdin = False
        body_obj = {}
        if data_binary == "@-":
            used_stdin = True
            raw_body = sys.stdin.read()
            if raw_body.strip():
                body_obj = json.loads(raw_body)
        elif data_binary and data_binary.startswith("@"):
            payload_file = Path(data_binary[1:])
            payload_mode = oct(payload_file.stat().st_mode & 0o777)
            body_obj = json.loads(payload_file.read_text(encoding="utf-8"))
        username = body_obj.get("username", "")
        password = body_obj.get("password", "")
        pass_sha = hashlib.sha256(password.encode("utf-8")).hexdigest() if password else ""
        seeded_files_present = list((root / "var/tmp").rglob("seeded.json"))
        resp_files_present = list((root / "var/tmp").rglob("resp.json"))
        with (root / "login-probes.jsonl").open("a", encoding="utf-8") as fh:
            fh.write(json.dumps({
                "url": url,
                "username": username,
                "password_sha256": pass_sha,
                "used_file": bool(payload_file),
                "used_stdin": used_stdin,
                "payload_mode": payload_mode,
                "out_file": out_file,
                "seeded_json_on_disk": bool(seeded_files_present),
                "resp_json_on_disk": bool(resp_files_present),
                "argv_has_password": bool(password and any((a not in (out_file, data_binary)) and (password in a) for a in args)),
            }) + "\n")

        state = load_state()
        auth_mode = env_flag("TEST_AUTH_MODE", "")
        is_default = (username == "admin" and password == "stirling")
        if auth_mode == "sso-only":
            resp = {"error": "Username/password authentication is not enabled. Please use the configured authentication method."}
            code = "403"
        elif auth_mode == "sso-only-partial":
            resp = {"error": "Username/password authentication is not enabled"}
            code = "403"
        elif auth_mode == "generic-403":
            resp = {"error": "Forbidden"}
            code = "403"
        elif is_default:
            if failure == "login-default-accepted":
                resp = {"user": {"username": "admin"}, "session": {"access_token": "bad-default-token", "expires_in": 86400}}
                code = "200"
            elif failure == "login-default-locked":
                resp = {"error": "Account is locked due to too many failed attempts"}
                code = "401"
            else:
                resp = {"error": "Invalid username or password"}
                code = "401"
                if env_flag("TEST_LISTENER_MODE") == "nrestarts-before-seeded":
                    n_restarts = int(state.get("n_restarts", 0)) + 1
                    state["n_restarts"] = n_restarts
                    save_state(state)
                    (root / ".service-nrestarts").write_text(f"{n_restarts}\n", encoding="utf-8")
        else:
            expected_user = state.get("seeded_user", "")
            expected_sha = state.get("seeded_pass_sha256", "")
            if failure == "login-seeded-fail" or username != expected_user or pass_sha != expected_sha:
                resp = {"error": "Invalid username or password"}
                code = "401"
            elif failure == "login-seeded-no-token":
                resp = {"user": {"username": username}, "session": {}}
                code = "200"
            else:
                resp = {"user": {"username": username}, "session": {"access_token": "mock-jwt-token", "expires_in": 86400}}
                code = "200"
                if env_flag("TEST_LISTENER_MODE") == "hijack-during-seeded":
                    n_restarts = int(state.get("n_restarts", 0)) + 1
                    state["n_restarts"] = n_restarts
                    save_state(state)
                    (root / ".service-nrestarts").write_text(f"{n_restarts}\n", encoding="utf-8")
        body_text = json.dumps(resp)
        if out_file:
            if out_file != "/dev/null":
                Path(out_file).write_text(body_text, encoding="utf-8")
        else:
            sys.stdout.write(body_text)
        if write_out:
            rendered_wo = write_out.replace("\\n", "\n").replace("%{http_code}", code)
            sys.stdout.write(rendered_wo)
        sys.exit(0)

    sys.stderr.write(f"Unexpected mock curl URL: {url}\n")
    sys.exit(22)

raise RuntimeError(f"Unexpected mocked command: {command} {args}")
'''


def build_fake_jar(path: Path, version: str):
    path.parent.mkdir(parents=True, exist_ok=True)
    with zipfile.ZipFile(path, "w") as zf:
        zf.writestr("META-INF/MANIFEST.MF", f"Manifest-Version: 1.0\nImplementation-Version: {version}\n")
        zf.writestr("BOOT-INF/classes/version.properties", f"version={version}\n")


def make_fake_java_script(path: Path, version: str, log_path: Path, mode: int = 0o755):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(
        "#!/bin/sh\n"
        f'printf \'{{"cmd":"custom-java","path":"%s","lc_all":"%s","java_tool_options":"%s","_java_options":"%s","jdk_java_options":"%s"}}\\n\' '
        f'"{path}" "${{LC_ALL:-}}" "${{JAVA_TOOL_OPTIONS:-}}" "${{_JAVA_OPTIONS:-}}" "${{JDK_JAVA_OPTIONS:-}}" >> "{log_path}"\n'
        f'printf \'openjdk version "{version}" 2026-10-20 LTS\\nOpenJDK Runtime Environment\\n\' >&2\n'
        "exit 0\n",
        encoding="utf-8",
    )
    path.chmod(mode)


@unittest.skipUnless(os.name == "posix" and shutil.which("bash"), "Requires Linux Bash")
class StirlingPdfInstallerTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory(dir="/var/tmp", prefix="af-stirling-pdf-test-")
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)
        # Allow real POSIX traversal checks in java_bin_accessible_by_app_user
        self.root.chmod(0o755)

        for rel in (
            "home",
            "mock-bin",
            "install",
            "opt",
            "etc/systemd/system",
            "etc/apt/keyrings",
            "etc/apt/sources.list.d",
            "var/lib",
            "var/log/aetherflow",
            "var/backups",
            "var/tmp",
            "var/tmp/aetherflow-scratch",
            "usr/bin",
            "usr/lib/jvm",
            "usr/share/tesseract-ocr/5/tessdata",
            "proc/net",
            "fixtures",
        ):
            (self.root / rel).mkdir(parents=True, exist_ok=True)

        tcp_hdr = "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n"
        (self.root / "proc/net/tcp").write_text(tcp_hdr, encoding="utf-8")
        (self.root / "proc/net/tcp6").write_text(tcp_hdr, encoding="utf-8")

        for d in (
            self.root / "mock-bin",
            self.root / "usr",
            self.root / "usr/bin",
            self.root / "usr/lib",
            self.root / "usr/lib/jvm",
            self.root / "usr/share",
            self.root / "usr/share/tesseract-ocr",
            self.root / "usr/share/tesseract-ocr/5",
            self.root / "usr/share/tesseract-ocr/5/tessdata",
        ):
            d.chmod(0o755)
        (self.root / "var/tmp/aetherflow-scratch").chmod(0o700)

        # Fake /etc/os-release (Debian 12 bookworm by default)
        (self.root / "etc/os-release").write_text(
            'ID=debian\nVERSION_ID="12"\nVERSION_CODENAME=bookworm\n',
            encoding="utf-8",
        )

        # Fake Adoptium signing key fixture + its real SHA-256
        key_bytes = b"-----BEGIN PGP PUBLIC KEY BLOCK-----\nmock-adoptium-key\n-----END PGP PUBLIC KEY BLOCK-----\n"
        (self.root / "fixtures/adoptium-public.key").write_bytes(key_bytes)
        self.adoptium_key_sha256 = hashlib.sha256(key_bytes).hexdigest()

        # Stage real common.sh + packages/lib/*.sh and rebase absolute paths into self.root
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
        self.script_path_replacements = self.path_replacements + [
            ("/usr/bin/java", f"{self.root}/usr/bin/java"),
            ("/usr/lib/jvm", f"{self.root}/usr/lib/jvm"),
            ("/usr/share/tesseract-ocr", f"{self.root}/usr/share/tesseract-ocr"),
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

        # Install mocked commands
        rendered_mock = (
            MOCK_COMMAND
            .replace("__TEST_ROOT__", str(self.root))
            .replace("__REPO_ROOT__", str(ROOT))
        )
        for cmd in (
            "apt-get",
            "apt-cache",
            "curl",
            "dpkg",
            "dpkg-query",
            "getent",
            "gpg",
            "groupdel",
            "id",
            "java",
            "useradd",
            "userdel",
        ):
            p = self.root / "mock-bin" / cmd
            p.write_text(rendered_mock, encoding="utf-8")
            p.chmod(0o755)

        systemctl_py = self.root / "mock-bin" / "_systemctl-py"
        systemctl_py.write_text(rendered_mock, encoding="utf-8")
        systemctl_py.chmod(0o755)

        # Fast /bin/sh shims for hot/simple mocks (systemctl read-only/fast paths, chown, lsb_release, gpgconf)
        sh_shims = {
            "systemctl": (
                "#!/bin/sh\n"
                f'ROOT="${{TEST_ROOT:-{self.root}}}"\n'
                'sub="$1"\n'
                'case "$sub" in\n'
                '  start|restart|stop)\n'
                f'    exec "{self.root}/mock-bin/_systemctl-py" "$@"\n'
                '    ;;\n'
                '  daemon-reload|reset-failed)\n'
                '    printf \'{"cmd":"systemctl","args":["%s"],"lc_all":"%s"}\\n\' "$sub" "${LC_ALL:-}" >> "$ROOT/commands.jsonl"\n'
                '    exit 0\n'
                '    ;;\n'
                '  enable)\n'
                '    printf \'{"cmd":"systemctl","args":["enable"],"lc_all":"%s"}\\n\' "${LC_ALL:-}" >> "$ROOT/commands.jsonl"\n'
                '    : > "$ROOT/.service-enabled"\n'
                '    case " $* " in *" --now "*) : > "$ROOT/.service-running" ;; esac\n'
                '    exit 0\n'
                '    ;;\n'
                '  disable)\n'
                '    printf \'{"cmd":"systemctl","args":["disable"],"lc_all":"%s"}\\n\' "${LC_ALL:-}" >> "$ROOT/commands.jsonl"\n'
                '    rm -f "$ROOT/.service-enabled"\n'
                '    exit 0\n'
                '    ;;\n'
                '  is-active)\n'
                '    printf \'{"cmd":"systemctl","args":["is-active"],"lc_all":"%s"}\\n\' "${LC_ALL:-}" >> "$ROOT/commands.jsonl"\n'
                '    if [ -f "$ROOT/.service-running" ]; then\n'
                '      case " $* " in *" --quiet "*) ;; *) echo active ;; esac\n'
                '      exit 0\n'
                '    else\n'
                '      case " $* " in *" --quiet "*) ;; *) echo inactive ;; esac\n'
                '      exit 3\n'
                '    fi\n'
                '    ;;\n'
                '  is-enabled)\n'
                '    printf \'{"cmd":"systemctl","args":["is-enabled"],"lc_all":"%s"}\\n\' "${LC_ALL:-}" >> "$ROOT/commands.jsonl"\n'
                '    if [ -f "$ROOT/.service-enabled" ]; then\n'
                '      case " $* " in *" --quiet "*) ;; *) echo enabled ;; esac\n'
                '      exit 0\n'
                '    else\n'
                '      case " $* " in *" --quiet "*) ;; *) echo disabled ;; esac\n'
                '      exit 1\n'
                '    fi\n'
                '    ;;\n'
                '  show)\n'
                '    printf \'{"cmd":"systemctl","args":["show"],"lc_all":"%s"}\\n\' "${LC_ALL:-}" >> "$ROOT/commands.jsonl"\n'
                '    if [ -f "$ROOT/etc/systemd/system/af-stirling-pdf.service" ]; then ls=loaded; else ls=not-found; fi\n'
                '    if [ -f "$ROOT/.service-running" ]; then as=active; pid=5432; else as=inactive; pid=0; fi\n'
                '    if [ -f "$ROOT/.service-enabled" ]; then ufs=enabled; else ufs=disabled; fi\n'
                '    nr="$(cat "$ROOT/.service-nrestarts" 2>/dev/null || echo 0)"\n'
                '    printf "LoadState=%s\\nActiveState=%s\\nMainPID=%s\\nControlGroup=\\nNRestarts=%s\\nUnitFileState=%s\\n" "$ls" "$as" "$pid" "$nr" "$ufs"\n'
                '    exit 0\n'
                '    ;;\n'
                '  *)\n'
                f'    exec "{self.root}/mock-bin/_systemctl-py" "$@"\n'
                '    ;;\n'
                'esac\n'
            ),
            "chown": (
                "#!/bin/sh\n"
                f'printf \'{{"cmd":"chown","lc_all":"%s"}}\\n\' "${{LC_ALL:-}}" >> "{self.root}/commands.jsonl"\n'
                "exit 0\n"
            ),
            "lsb_release": (
                "#!/bin/sh\n"
                f'printf \'{{"cmd":"lsb_release","lc_all":"%s"}}\\n\' "${{LC_ALL:-}}" >> "{self.root}/commands.jsonl"\n'
                'printf "%s\\n" "${TEST_CODENAME:-bookworm}"\n'
                "exit 0\n"
            ),
            "gpgconf": (
                "#!/bin/sh\n"
                f'printf \'{{"cmd":"gpgconf","args":"%s","gnupghome":"%s","lc_all":"%s"}}\\n\' "$*" "${{GNUPGHOME:-}}" "${{LC_ALL:-}}" >> "{self.root}/commands.jsonl"\n'
                "exit 0\n"
            ),
        }
        for name, script in sh_shims.items():
            sp = self.root / "mock-bin" / name
            sp.write_text(script, encoding="utf-8")
            sp.chmod(0o755)

        # Build valid fixture JARs for multiple versions
        build_fake_jar(self.root / "fixtures/Stirling-PDF-with-login-3.5.9.jar", "3.5.9")
        build_fake_jar(self.root / "fixtures/Stirling-PDF-with-login-3.6.0.jar", "3.6.0")
        build_fake_jar(self.root / "fixtures/Stirling-PDF-with-login-3.6.1.jar", "3.6.1")

        # Strict allowlisted child environment (never inherit arbitrary os.environ)
        self.base_env = {
            "PATH": f"{self.root}/mock-bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin",
            "HOME": str(self.root / "home"),
            "LANG": "C.UTF-8",
            "LC_ALL": "",
            "TMPDIR": str(self.root / "var/tmp"),
            "TEST_ROOT": str(self.root),
            "LOCK_DIR": str(self.root / "install"),
            "AF_JOB_SCRATCH_ROOT": str(self.root / "var/tmp/aetherflow-scratch"),
            "AF_RECOVERY_ROOT": str(self.root / "var/backups/aetherflow-recovery"),
            "AF_CERTBOT_SYNC_BIN": str(self.root / "usr/local/bin/af-certbot-sync"),
            "AF_STIRLING_PDF_SYSTEM_JAVA_BIN": str(self.root / "usr/bin/java"),
            "AF_STIRLING_PDF_JVM_DIR": str(self.root / "usr/lib/jvm"),
            "AF_STIRLING_PDF_TESSDATA_ROOT": str(self.root / "usr/share/tesseract-ocr"),
            "AF_PROC_ROOT": str(self.root / "proc"),
            "AF_READINESS_ATTEMPTS": "2",
            "AF_ADOPTIUM_KEY_SHA256": self.adoptium_key_sha256,
            "AETHERFLOW_SKIP_ENV_FILES": "1",
            "MASTER_USER": "alice",
            "MASTER_PASS": "Sup3rS3cretStirlingPass!",
        }

    def run_script(self, kind="install", **env_overrides):
        src_path = ROOT / f"packages/package/{kind}/{kind}package-stirling-pdf"
        rebased = replace_paths_once(src_path.read_text(encoding="utf-8"), self.script_path_replacements)
        dst_dir = self.root / f"packages/package/{kind}"
        dst_dir.mkdir(parents=True, exist_ok=True)
        dst_script = dst_dir / f"{kind}package-stirling-pdf"
        dst_script.write_text(rebased, encoding="utf-8")
        dst_script.chmod(0o755)
        env = dict(self.base_env)
        for k, v in env_overrides.items():
            if v is None:
                env.pop(k, None)
            else:
                env[k] = v
        if "AF_STIRLING_TEST_CLOCK_SKEW_FILE" in env:
            env.setdefault("TEST_CLOCK_START_MONO", str(time.monotonic()))
        return subprocess.run(
            ["bash", str(dst_script)],
            env=env,
            capture_output=True,
            text=True,
            timeout=180,
        )

    def read_env_map(self):
        env_file = self.root / "etc/stirling-pdf/stirling-pdf.env"
        out = {}
        for line in env_file.read_text(encoding="utf-8").splitlines():
            s = line.strip()
            if not s or s.startswith("#") or "=" not in s:
                continue
            k, v = s.split("=", 1)
            v = v.strip()
            if len(v) >= 2 and v[0] == v[-1] and v[0] in ("'", '"'):
                v = v[1:-1]
            out[k.strip()] = v
        return out

    def read_jsonl(self, rel_path):
        p = self.root / rel_path
        if not p.exists():
            return []
        return [json.loads(line) for line in p.read_text(encoding="utf-8").splitlines() if line.strip()]

    def test_fresh_install_defaults_adoptium_java25_config_unit_scrub_restart_and_login_verify(self):
        res = self.run_script("install", TEST_VERSION="3.6.1")
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)

        # Progress milestones emitted
        self.assertIn("[PROGRESS:10]", res.stdout)
        self.assertIn("[PROGRESS:100]", res.stdout)

        # Lock and version receipt written
        self.assertTrue((self.root / "install/.stirling-pdf.lock").is_file())
        self.assertEqual((self.root / "opt/stirling-pdf/.af-version").read_text().strip(), "3.6.1")
        self.assertTrue(zipfile.is_zipfile(self.root / "opt/stirling-pdf/Stirling-PDF-with-login.jar"))
        self.assertTrue((self.root / "opt/stirling-pdf/stirling-pdf").stat().st_mode & 0o111)

        # useradd uses --no-create-home
        state = json.loads((self.root / ".mock-state.json").read_text())
        self.assertIn("--no-create-home", state.get("useradd_args", []))
        self.assertNotIn("--create-home", state.get("useradd_args", []))

        # Adoptium signed APT repo configured + root-owned marker written; temurin-25-jre installed
        self.assertTrue((self.root / "etc/apt/keyrings/adoptium.gpg").is_file())
        sources_text = (self.root / "etc/apt/sources.list.d/adoptium.sources").read_text(encoding="utf-8")
        self.assertIn("https://packages.adoptium.net/artifactory/deb", sources_text)
        self.assertIn("Suites: bookworm", sources_text)
        self.assertIn("Architectures: amd64", sources_text)
        marker = self.root / "etc/stirling-pdf/.af-adoptium-repo-managed"
        self.assertTrue(marker.is_file())
        self.assertEqual(marker.stat().st_mode & 0o777, 0o600)
        marker_text = marker.read_text(encoding="utf-8")
        self.assertIn("package=stirling-pdf", marker_text)
        self.assertIn("installed_temurin_jre=true", marker_text)

        # MIN 5 & Re-audit #3 F4: ~403 MB JAR download passes --max-time 1200 + --retry-max-time 1200,
        # and Adoptium GPG key download is explicitly capped to <= 60s with --retry-max-time
        cmds = self.read_jsonl("commands.jsonl")
        jar_curls = [c for c in cmds if c["cmd"] == "curl" and c.get("url", "").endswith("/Stirling-PDF-with-login.jar")]
        self.assertTrue(jar_curls)
        for jc in jar_curls:
            self.assertEqual(jc.get("max_time"), "1200", f"JAR download must pass --max-time 1200: {jc}")
            self.assertEqual(jc.get("retry_max_time"), "1200", f"JAR download must pass --retry-max-time 1200: {jc}")
        key_curls = [c for c in cmds if c["cmd"] == "curl" and c.get("url", "").endswith("/api/gpg/key/public")]
        self.assertTrue(key_curls)
        for kc in key_curls:
            self.assertIsNotNone(kc.get("max_time"))
            self.assertLessEqual(int(kc["max_time"]), 60, f"Adoptium key download must be capped <= 60s: {kc}")
            self.assertIsNotNone(kc.get("retry_max_time"))
            self.assertLessEqual(int(kc["retry_max_time"]), 60, f"Adoptium key download must pass --retry-max-time <= 60s: {kc}")
        # NIT 4: AF_ADOPTIUM_KEY_SHA256 override emits visible warning
        self.assertIn("AF_ADOPTIUM_KEY_SHA256", res.stdout + res.stderr)

        # NITS 8: gpg ran with isolated 0700 GNUPGHOME outside HOME, gpgconf --kill all called, and temp dir cleaned
        gpg_calls = [c for c in cmds if c["cmd"] == "gpg"]
        self.assertTrue(gpg_calls)
        gnupg_homes = {c.get("gnupghome", "") for c in gpg_calls}
        self.assertEqual(len(gnupg_homes), 1)
        gnupghome_used = next(iter(gnupg_homes))
        self.assertTrue(gnupghome_used and not gnupghome_used.startswith(str(self.root / "home")))
        for gc in gpg_calls:
            self.assertEqual(gc.get("gnupghome_mode"), "0o700")
        gpgconf_calls = [c for c in cmds if c["cmd"] == "gpgconf"]
        self.assertTrue(
            any("--kill all" in c.get("args", "") and c.get("gnupghome") == gnupghome_used for c in gpgconf_calls),
            f"Expected gpgconf --kill all with private GNUPGHOME; got {gpgconf_calls}",
        )
        self.assertFalse(Path(gnupghome_used).exists(), "Private GNUPGHOME temp dir must be cleaned up")

        # PDF/OCR helpers installed with --no-install-recommends; unpaper and libreoffice NOT installed
        self.assertEqual(state["installed_jre_pkg"], "temurin-25-jre")
        installed_pkgs = set(state.get("installed_pkgs", []))
        for req_pkg in ("qpdf", "ghostscript", "poppler-utils", "tesseract-ocr", "tesseract-ocr-eng", "python3", "ocrmypdf", "pngquant"):
            self.assertIn(req_pkg, installed_pkgs)
        self.assertNotIn("unpaper", installed_pkgs)
        self.assertNotIn("libreoffice-nogui", installed_pkgs)
        self.assertTrue(any("--no-install-recommends" in c for c in state.get("apt_install_calls", [])))

        # Env file is 0600, canonical Java path pinned, tessdata vars clean, no duplicated UI toggles
        env_path = self.root / "etc/stirling-pdf/stirling-pdf.env"
        self.assertEqual(env_path.stat().st_mode & 0o777, 0o600)
        self.assertEqual((self.root / "etc/stirling-pdf").stat().st_mode & 0o777, 0o700)
        env_raw = env_path.read_text(encoding="utf-8")
        self.assertIn('JAVA_TOOL_OPTIONS="', env_raw)
        env_map = self.read_env_map()
        expected_java = str((self.root / "usr/lib/jvm/temurin-25-jre-amd64/bin/java").resolve())
        self.assertEqual(env_map["STIRLING_JAVA_BIN"], expected_java)
        self.assertEqual(env_map["SERVER_PORT"], "8455")
        self.assertEqual(env_map["SERVER_ADDRESS"], "127.0.0.1")
        self.assertEqual(env_map["SERVER_FORWARD_HEADERS_STRATEGY"], "NATIVE")
        self.assertEqual(env_map["SECURITY_ENABLELOGIN"], "true")
        self.assertEqual(env_map["SYSTEM_ENABLEANALYTICS"], "false")
        self.assertEqual(env_map["SYSTEM_ENABLEPOSTHOG"], "false")
        self.assertEqual(env_map["SYSTEM_ENABLESCARF"], "false")
        self.assertEqual(env_map["ORT_DISABLE_TELEMETRY"], "1")
        self.assertEqual(env_map["SYSTEM_TESSDATADIR"], str(self.root / "usr/share/tesseract-ocr/5/tessdata"))
        self.assertEqual(env_map["TESSDATA_PREFIX"], str(self.root / "usr/share/tesseract-ocr/5/tessdata"))
        self.assertNotIn("TESS_BASE_PATH", env_map)
        self.assertNotIn("SYSTEM_SHOWUPDATE", env_map)
        self.assertNotIn("SYSTEM_ENABLEFEEDBACK", env_map)
        self.assertNotIn("SYSTEM_ENABLEDESKTOPINSTALLSLIDE", env_map)
        self.assertIn("-Xmx1g", env_map["JAVA_TOOL_OPTIONS"])
        self.assertIn("-XX:+ExitOnOutOfMemoryError", env_map["JAVA_TOOL_OPTIONS"])

        # custom_settings.yml has operator-mutable UI toggles only (no security/telemetry duplication)
        custom_yml = (self.root / "var/lib/stirling-pdf/configs/custom_settings.yml").read_text(encoding="utf-8")
        self.assertIn("showUpdate: false", custom_yml)
        self.assertIn("enableFeedback: false", custom_yml)
        self.assertIn("enableDesktopInstallSlide: false", custom_yml)
        self.assertNotIn("enableLogin:", custom_yml)
        self.assertNotIn("enableAnalytics:", custom_yml)

        # Finding 7: Two activations — #1 with 0600 initial-login.env, #2 clean restart after deleting it
        snaps = self.read_jsonl("activation-snapshots.jsonl")
        self.assertEqual(len(snaps), 2)
        self.assertTrue(snaps[0]["exists"])
        self.assertEqual(snaps[0]["mode"], "0o600")
        self.assertIn('SECURITY_INITIALLOGIN_USERNAME="alice"', snaps[0]["content"])
        self.assertFalse(snaps[1]["exists"], "Second restart must occur after deleting initial-login.env")
        self.assertFalse((self.root / "etc/stirling-pdf/initial-login.env").exists())

        # LOW 6, MIN 3 & Re-audit #3 F9: Login verification checked default admin/stirling rejection + seeded login
        # via stdin and kept BOTH response bodies strictly in memory via pipe (no seeded.json or resp.json on disk)
        login_probes = self.read_jsonl("login-probes.jsonl")
        self.assertEqual(len(login_probes), 2)
        self.assertEqual(login_probes[0]["username"], "admin")
        self.assertEqual(login_probes[1]["username"], "alice")
        self.assertIsNone(login_probes[0]["out_file"], "Default-login check response body must be read from pipe, never written to disk")
        self.assertIsNone(login_probes[1]["out_file"], "Seeded login response body (JWT) must never be written to a file")
        for probe in login_probes:
            self.assertTrue(probe["used_stdin"])
            self.assertFalse(probe["used_file"])
            self.assertFalse(probe["seeded_json_on_disk"])
            self.assertFalse(probe["resp_json_on_disk"])
            self.assertFalse(probe["argv_has_password"])
        self.assertFalse(list((self.root / "var/tmp").rglob("resp.json")))
        self.assertFalse(list((self.root / "var/tmp").rglob("stirling-pdf-auth-*")))

        # Secret never leaked to stdout, stderr, logfile, or command argv
        log_text = (self.root / "var/log/aetherflow/install-stirling-pdf.log").read_text(encoding="utf-8")
        for text in (res.stdout, res.stderr, log_text, (self.root / "commands.jsonl").read_text()):
            self.assertNotIn("Sup3rS3cretStirlingPass!", text)

    def test_generated_password_flow_and_stale_generated_file_removed_on_explicit_pass(self):
        # Fresh install with NO MASTER_PASS and NO AF_CONFIG_PASS
        res = self.run_script("install", MASTER_PASS=None, AF_CONFIG_PASS=None, MASTER_USER="genadmin")
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)

        gen_file = self.root / "etc/stirling-pdf/initial-admin-credentials.txt"
        self.assertTrue(gen_file.is_file())
        self.assertEqual(gen_file.stat().st_mode & 0o777, 0o600)
        gen_text = gen_file.read_text(encoding="utf-8")
        self.assertIn("USERNAME=genadmin", gen_text)
        pw_line = [l for l in gen_text.splitlines() if l.startswith("PASSWORD=")][0]
        gen_pass = pw_line.split("=", 1)[1]
        self.assertGreaterEqual(len(gen_pass), 20)

        # Generated password verified via login and never leaked to logs/stdout/stderr
        login_probes = self.read_jsonl("login-probes.jsonl")
        self.assertEqual(login_probes[-1]["username"], "genadmin")
        self.assertEqual(login_probes[-1]["password_sha256"], hashlib.sha256(gen_pass.encode()).hexdigest())
        log_text = (self.root / "var/log/aetherflow/install-stirling-pdf.log").read_text(encoding="utf-8")
        for text in (res.stdout, res.stderr, log_text):
            self.assertNotIn(gen_pass, text)

        # Remove H2 DB and reinstall with an explicit password -> stale generated-admin file MUST be removed
        for db in (self.root / "var/lib/stirling-pdf/configs").glob("stirling-pdf-DB-*"):
            db.unlink()
        res2 = self.run_script("install", AF_PACKAGE_ACTION="reinstall", AF_CONFIG_PASS="ExplicitPass!99", MASTER_USER="expadmin")
        self.assertEqual(res2.returncode, 0, res2.stdout + res2.stderr)
        self.assertFalse(gen_file.exists(), "Stale generated-admin file must be removed when explicit password is supplied")

    def test_cors_origin_set_when_base_domain_exists(self):
        res = self.run_script("install", AETHERFLOW_BASE_DOMAIN="example.com")
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        env_map = self.read_env_map()
        self.assertEqual(env_map.get("SYSTEM_CORSALLOWEDORIGINS"), "https://stirling-pdf.example.com")

    def test_opt_in_unpaper_custom_port_bind_java_opts_and_config_pass(self):
        custom_pass = 'Custom"Pass\\With$Chars!42'
        res = self.run_script(
            "install",
            AF_APP_PORT="9455",
            AF_BIND_ADDRESS="127.0.0.2",
            AF_STIRLING_PDF_JAVA_TOOL_OPTIONS="-Djava.awt.headless=true -Xmx2g -XX:+ExitOnOutOfMemoryError",
            AF_STIRLING_PDF_UNPAPER="1",
            MASTER_USER="pdfadmin",
            AF_CONFIG_PASS=custom_pass,
        )
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)

        env_map = self.read_env_map()
        self.assertEqual(env_map["SERVER_PORT"], "9455")
        self.assertEqual(env_map["SERVER_ADDRESS"], "127.0.0.2")
        self.assertEqual(env_map["JAVA_TOOL_OPTIONS"], "-Djava.awt.headless=true -Xmx2g -XX:+ExitOnOutOfMemoryError")

        state = json.loads((self.root / ".mock-state.json").read_text())
        self.assertIn("unpaper", state.get("installed_pkgs", []))

        # Verify login used AF_CONFIG_PASS with special characters intact
        login_probes = self.read_jsonl("login-probes.jsonl")
        self.assertEqual(login_probes[-1]["username"], "pdfadmin")
        self.assertEqual(login_probes[-1]["password_sha256"], hashlib.sha256(custom_pass.encode()).hexdigest())

        curl_urls = [c.get("url", "") for c in self.read_jsonl("commands.jsonl") if c["cmd"] == "curl"]
        self.assertIn("http://127.0.0.2:9455/api/v1/info/status", curl_urls)

        log_text = (self.root / "var/log/aetherflow/install-stirling-pdf.log").read_text(encoding="utf-8")
        for text in (res.stdout, res.stderr, log_text, (self.root / "commands.jsonl").read_text()):
            self.assertNotIn(custom_pass, text)

    def test_planted_symlink_and_nondir_in_data_dir_refused_without_modifying_target(self):
        # Finding 1: Plant a symlink at logs/ -> victim_dir (mode 0755)
        res1 = self.run_script("install", TEST_VERSION="3.6.0")
        self.assertEqual(res1.returncode, 0, res1.stdout + res1.stderr)

        victim_dir = self.root / "victim-dir"
        victim_dir.mkdir(mode=0o755)
        victim_dir.chmod(0o755)

        logs_dir = self.root / "var/lib/stirling-pdf/logs"
        shutil.rmtree(logs_dir)
        logs_dir.symlink_to(victim_dir)

        res2 = self.run_script("install", AF_PACKAGE_ACTION="update", TEST_VERSION="3.6.1")
        self.assertNotEqual(res2.returncode, 0, "Update must fail when managed subdir is a symlink")
        self.assertIn("symlink", (res2.stdout + res2.stderr).lower())
        # Target directory permissions MUST remain untouched (0755, NOT changed to 0750)
        self.assertEqual(victim_dir.stat().st_mode & 0o777, 0o755)
        # Rolled back cleanly to 3.6.0
        self.assertEqual((self.root / "opt/stirling-pdf/.af-version").read_text().strip(), "3.6.0")

        # Also verify non-directory regular file planted at tmp/ is refused
        logs_dir.unlink()
        logs_dir.mkdir(mode=0o750)
        tmp_dir = self.root / "var/lib/stirling-pdf/tmp"
        shutil.rmtree(tmp_dir)
        tmp_dir.write_text("not-a-directory", encoding="utf-8")

        res3 = self.run_script("install", AF_PACKAGE_ACTION="update", TEST_VERSION="3.6.1")
        self.assertNotEqual(res3.returncode, 0)
        self.assertIn("non-directory", (res3.stdout + res3.stderr).lower())

    def test_release_metadata_failures_fail_closed_before_jar_download(self):
        # Finding 2 & Re-audit #3 F5: no-checksum, bad-digest-algo, bad-json, empty-release-json fail
        # BEFORE downloading 403 MB JAR AND BEFORE mutating host APT / Adoptium / packages
        cases = [
            ("no-checksum", "No authoritative SHA-256 digest available"),
            ("bad-digest-algo", "invalid or unsupported GitHub release digest metadata"),
            ("bad-json", "invalid or unsupported GitHub release digest metadata"),
            ("empty-release-json", "No authoritative SHA-256 digest available"),
        ]
        for mode, expected_msg in cases:
            with self.subTest(mode=mode):
                cmd_log = self.root / "commands.jsonl"
                if cmd_log.exists():
                    cmd_log.unlink()
                res = self.run_script("install", TEST_FAILURE=mode)
                self.assertNotEqual(res.returncode, 0, f"{mode} must fail closed")
                self.assertIn(expected_msg, res.stdout + res.stderr)
                cmds = self.read_jsonl("commands.jsonl")
                curl_urls = [c.get("url", "") for c in cmds if c["cmd"] == "curl"]
                self.assertFalse(
                    any(u.endswith("/Stirling-PDF-with-login.jar") for u in curl_urls),
                    f"{mode} must fail BEFORE downloading the JAR; curl_urls={curl_urls}",
                )
                self.assertFalse(
                    any(c["cmd"] == "apt-get" for c in cmds),
                    f"{mode} must fail BEFORE running apt-get; cmds={cmds}",
                )
                self.assertFalse((self.root / "etc/apt/sources.list.d/adoptium.sources").exists())
                self.assertFalse((self.root / "etc/apt/keyrings/adoptium.gpg").exists())
                self.assertFalse((self.root / "install/.stirling-pdf.lock").exists())
                self.assertFalse((self.root / "opt/stirling-pdf").exists())

        # Checksum mismatch during download also fails closed BEFORE running apt-get or adding Adoptium
        (self.root / "commands.jsonl").unlink(missing_ok=True)
        res_mm = self.run_script("install", TEST_FAILURE="checksum-mismatch")
        self.assertNotEqual(res_mm.returncode, 0)
        cmds_mm = self.read_jsonl("commands.jsonl")
        self.assertFalse(any(c["cmd"] == "apt-get" for c in cmds_mm), f"checksum-mismatch must fail before apt-get; cmds={cmds_mm}")
        self.assertFalse((self.root / "etc/apt/sources.list.d/adoptium.sources").exists())
        self.assertFalse((self.root / "install/.stirling-pdf.lock").exists())
        self.assertFalse((self.root / "opt/stirling-pdf").exists())

    def test_localized_apt_cache_and_lc_all_c_enforcement(self):
        # Finding 3: Under localized LC_ALL=fr_FR.UTF-8, mock apt-cache emits French unless LC_ALL=C
        res = self.run_script("install", LC_ALL="fr_FR.UTF-8", TEST_LOCALIZED_APT="1")
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)

        cmds = self.read_jsonl("commands.jsonl")
        for tool_name in ("apt-cache", "dpkg", "gpg"):
            tool_calls = [c for c in cmds if c["cmd"] == tool_name]
            self.assertTrue(tool_calls, f"Expected at least one {tool_name} invocation")
            for call in tool_calls:
                self.assertEqual(call.get("lc_all"), "C", f"{tool_name} must run with LC_ALL=C: {call}")

        java_probes = self.read_jsonl("java-probes.jsonl")
        self.assertTrue(java_probes)
        for probe in java_probes:
            self.assertEqual(probe.get("lc_all"), "C", f"java -version must run with LC_ALL=C: {probe}")

    def test_update_retains_configured_port_and_applies_explicit_port(self):
        # Finding 4: Install on custom port 9455
        res1 = self.run_script("install", TEST_VERSION="3.6.0", AF_APP_PORT="9455")
        self.assertEqual(res1.returncode, 0, res1.stdout + res1.stderr)
        self.assertEqual(self.read_env_map()["SERVER_PORT"], "9455")

        # Update WITHOUT AF_APP_PORT -> retains 9455 and probes :9455
        (self.root / "commands.jsonl").unlink(missing_ok=True)
        res2 = self.run_script("install", AF_PACKAGE_ACTION="update", TEST_VERSION="3.6.1", AF_APP_PORT=None)
        self.assertEqual(res2.returncode, 0, res2.stdout + res2.stderr)
        self.assertEqual(self.read_env_map()["SERVER_PORT"], "9455")
        curl_urls = [c.get("url", "") for c in self.read_jsonl("commands.jsonl") if c["cmd"] == "curl"]
        self.assertIn("http://127.0.0.1:9455/api/v1/info/status", curl_urls)

        # Update WITH explicit different AF_APP_PORT=9555 -> applies 9555 and probes :9555
        (self.root / "commands.jsonl").unlink(missing_ok=True)
        res3 = self.run_script("install", AF_PACKAGE_ACTION="update", TEST_VERSION="3.6.1", AF_APP_PORT="9555")
        self.assertEqual(res3.returncode, 0, res3.stdout + res3.stderr)
        self.assertEqual(self.read_env_map()["SERVER_PORT"], "9555")
        curl_urls3 = [c.get("url", "") for c in self.read_jsonl("commands.jsonl") if c["cmd"] == "curl"]
        self.assertIn("http://127.0.0.1:9555/api/v1/info/status", curl_urls3)

    def test_update_scoped_backup_excludes_bulk_dirs_scrubs_stale_seed_and_validates_tessdata(self):
        # Findings 5, 7, 12
        res1 = self.run_script("install", TEST_VERSION="3.6.0")
        self.assertEqual(res1.returncode, 0, res1.stdout + res1.stderr)

        # Populate configs DB + bulk dirs + stale initial-login.env + stale tessdata path + legacy TESS_BASE_PATH
        db_file = self.root / "var/lib/stirling-pdf/configs/stirling-pdf-DB-2.3.232.mv.db"
        db_file.write_bytes(b"H2-important-db-v1")
        (self.root / "var/lib/stirling-pdf/storage/huge-doc.pdf").write_bytes(b"PDF-BULK-PAYLOAD")
        (self.root / "var/lib/stirling-pdf/tmp/scratch.part").write_bytes(b"TMP-SCRATCH")
        (self.root / "var/lib/stirling-pdf/logs/stirling.log").write_text("log-line\n", encoding="utf-8")
        (self.root / "var/lib/stirling-pdf/pipeline/watchedFolders").mkdir(parents=True, exist_ok=True)
        (self.root / "var/lib/stirling-pdf/pipeline/watchedFolders/in.pdf").write_bytes(b"PIPE-IN")

        # Plant stale initial-login.env before update (must be scrubbed BEFORE backup snapshot)
        stale_init = self.root / "etc/stirling-pdf/initial-login.env"
        stale_init.write_text('SECURITY_INITIALLOGIN_PASSWORD="STALE-LEAK"\n', encoding="utf-8")
        stale_init.chmod(0o600)

        # Edit env file: stale nonexistent SYSTEM_TESSDATADIR + obsolete TESS_BASE_PATH + custom heap
        env_file = self.root / "etc/stirling-pdf/stirling-pdf.env"
        env_text = env_file.read_text(encoding="utf-8").replace("-Xmx1g", "-Xmx4g")
        env_text = env_text.replace(
            f"SYSTEM_TESSDATADIR={self.root}/usr/share/tesseract-ocr/5/tessdata",
            f"SYSTEM_TESSDATADIR={self.root}/nonexistent/tessdata",
        )
        env_text += "TESS_BASE_PATH=/old/unused\nCUSTOM_FLAG=keepme\n"
        env_file.write_text(env_text, encoding="utf-8")

        pre_update_backups = set((self.root / "opt").glob("stirling-pdf.af-backup.*"))
        res2 = self.run_script("install", AF_PACKAGE_ACTION="update", TEST_VERSION="3.6.1")
        self.assertEqual(res2.returncode, 0, res2.stdout + res2.stderr)

        # Verify scoped backup contains configs/ and etc/stirling-pdf, NOT storage/tmp/logs/pipeline, and NO stale initial-login.env
        new_backups = [p for p in (self.root / "opt").glob("stirling-pdf.af-backup.*") if p not in pre_update_backups]
        self.assertEqual(len(new_backups), 1)
        bdir = new_backups[0]
        self.assertTrue((bdir / "state/0/stirling-pdf-DB-2.3.232.mv.db").is_file())
        self.assertTrue((bdir / "data-0/stirling-pdf.env").is_file())
        self.assertFalse((bdir / "data-0/initial-login.env").exists(), "Stale initial-login.env must never land in backup")
        backup_files = [str(p) for p in bdir.rglob("*")]
        for forbidden in ("huge-doc.pdf", "scratch.part", "stirling.log", "watchedFolders"):
            self.assertFalse(any(forbidden in p for p in backup_files), f"Backup must not contain {forbidden}")

        # Verify env retention & tessdata fallback + TESS_BASE_PATH removal
        env_map = self.read_env_map()
        self.assertIn("-Xmx4g", env_map["JAVA_TOOL_OPTIONS"])
        self.assertEqual(env_map["CUSTOM_FLAG"], "keepme")
        self.assertEqual(env_map["SYSTEM_TESSDATADIR"], str(self.root / "usr/share/tesseract-ocr/5/tessdata"))
        self.assertNotIn("TESS_BASE_PATH", env_map)

        # Update with existing DB did NOT re-seed (activation #3 had no initial-login.env)
        snaps = self.read_jsonl("activation-snapshots.jsonl")
        self.assertEqual(len(snaps), 3)
        self.assertFalse(snaps[2]["exists"])

    def test_update_without_existing_db_still_seeds_and_verifies_login(self):
        # Finding 6: Update when H2 DB is absent must still seed + scrub + restart + verify login
        res1 = self.run_script("install", TEST_VERSION="3.6.0")
        self.assertEqual(res1.returncode, 0, res1.stdout + res1.stderr)
        for db in (self.root / "var/lib/stirling-pdf/configs").glob("stirling-pdf-DB-*"):
            db.unlink()
        (self.root / "activation-snapshots.jsonl").unlink(missing_ok=True)
        (self.root / "login-probes.jsonl").unlink(missing_ok=True)

        res2 = self.run_script("install", AF_PACKAGE_ACTION="update", TEST_VERSION="3.6.1", MASTER_USER="reseeded", AF_CONFIG_PASS="NewSeedPass!77")
        self.assertEqual(res2.returncode, 0, res2.stdout + res2.stderr)

        snaps = self.read_jsonl("activation-snapshots.jsonl")
        self.assertEqual(len(snaps), 2)
        self.assertTrue(snaps[0]["exists"])
        self.assertFalse(snaps[1]["exists"])
        probes = self.read_jsonl("login-probes.jsonl")
        self.assertEqual(len(probes), 2)
        self.assertEqual(probes[0]["username"], "admin")
        self.assertEqual(probes[1]["username"], "reseeded")

    def test_login_verification_failures_roll_back_cleanly(self):
        # Finding 6 & MIN 3: seeded-login-fail, seeded-no-token, and default-admin-accepted must fail and roll back
        for mode, expected_err in (
            ("login-seeded-fail", "seeded admin login verification failed"),
            ("login-seeded-no-token", "valid session access token"),
            ("login-default-accepted", "accepted upstream default admin/stirling"),
        ):
            with self.subTest(mode=mode):
                res = self.run_script("install", TEST_FAILURE=mode)
                self.assertNotEqual(res.returncode, 0)
                self.assertIn(expected_err, res.stdout + res.stderr)
                self.assertFalse((self.root / "install/.stirling-pdf.lock").exists())
                self.assertFalse((self.root / "opt/stirling-pdf").exists())
                self.assertFalse((self.root / "etc/stirling-pdf/initial-login.env").exists())
                self.assertFalse(list((self.root / "var/tmp").rglob("resp.json")))

    def test_adoptium_arch_codename_inrelease_fingerprint_and_cleanup_on_failure(self):
        # 1. armhf rejected cleanly before writing any APT files
        res_armhf = self.run_script("install", TEST_ARCH="armhf")
        self.assertNotEqual(res_armhf.returncode, 0)
        self.assertIn("Unsupported architecture", res_armhf.stdout + res_armhf.stderr)
        self.assertFalse((self.root / "etc/apt/sources.list.d/adoptium.sources").exists())
        self.assertFalse((self.root / "etc/apt/keyrings/adoptium.gpg").exists())

        # 2. InRelease 404 fails BEFORE writing keyring or sources
        res_404 = self.run_script("install", TEST_FAILURE="adoptium-inrelease-404")
        self.assertNotEqual(res_404.returncode, 0)
        self.assertIn("InRelease", res_404.stdout + res_404.stderr)
        self.assertFalse((self.root / "etc/apt/sources.list.d/adoptium.sources").exists())
        self.assertFalse((self.root / "etc/apt/keyrings/adoptium.gpg").exists())

        # 3. GPG SHA-256 mismatch fails closed
        res_sha = self.run_script("install", TEST_FAILURE="adoptium-key-mismatch")
        self.assertNotEqual(res_sha.returncode, 0)
        self.assertIn("SHA-256", res_sha.stdout + res_sha.stderr)
        self.assertFalse((self.root / "etc/apt/keyrings/adoptium.gpg").exists())
        self.assertFalse((self.root / "etc/apt/sources.list.d/adoptium.sources").exists())

        # 4. GPG primary fingerprint mismatch fails closed (even when SHA-256 matches)
        res_fpr = self.run_script("install", TEST_FAILURE="adoptium-fpr-mismatch")
        self.assertNotEqual(res_fpr.returncode, 0)
        self.assertIn("fingerprint", (res_fpr.stdout + res_fpr.stderr).lower())
        self.assertFalse((self.root / "etc/apt/keyrings/adoptium.gpg").exists())
        self.assertFalse((self.root / "etc/apt/sources.list.d/adoptium.sources").exists())

        # 5. Multiple primary keys in Adoptium keyring fails closed
        res_multi = self.run_script("install", TEST_FAILURE="adoptium-multi-key")
        self.assertNotEqual(res_multi.returncode, 0)
        self.assertIn("fingerprint", (res_multi.stdout + res_multi.stderr).lower())
        self.assertFalse((self.root / "etc/apt/keyrings/adoptium.gpg").exists())

        # 6. apt-get update failure after adding Adoptium removes adoptium.sources + adoptium.gpg
        res_upd = self.run_script("install", TEST_FAILURE="apt-update-after-adoptium")
        self.assertNotEqual(res_upd.returncode, 0)
        self.assertIn("removed Adoptium source", res_upd.stdout + res_upd.stderr)
        self.assertFalse((self.root / "etc/apt/sources.list.d/adoptium.sources").exists())
        self.assertFalse((self.root / "etc/apt/keyrings/adoptium.gpg").exists())

        # 7. temurin-25-jre unavailable after adding Adoptium removes adoptium.sources + adoptium.gpg
        res_unavail = self.run_script("install", TEST_ADOPTIUM_HAS_TEMURIN25="0")
        self.assertNotEqual(res_unavail.returncode, 0)
        self.assertIn("removed Adoptium source", res_unavail.stdout + res_unavail.stderr)
        self.assertFalse((self.root / "etc/apt/sources.list.d/adoptium.sources").exists())
        self.assertFalse((self.root / "etc/apt/keyrings/adoptium.gpg").exists())

        # 8. UBUNTU_CODENAME preferred over VERSION_CODENAME (e.g. Linux Mint wilma -> noble)
        (self.root / "etc/os-release").write_text(
            'ID=linuxmint\nVERSION_CODENAME=wilma\nUBUNTU_CODENAME=noble\n',
            encoding="utf-8",
        )
        res_ub = self.run_script("install")
        self.assertEqual(res_ub.returncode, 0, res_ub.stdout + res_ub.stderr)
        self.assertIn("Suites: noble", (self.root / "etc/apt/sources.list.d/adoptium.sources").read_text(encoding="utf-8"))

    def test_java_selection_prefers_versioned_25_resolves_symlink_checks_accessibility_and_clears_opts(self):
        # Finding 13: Pre-install Java 21 at /usr/bin/java, an inaccessible 0700 Java 25, and an accessible symlinked Java 25
        probe_log = self.root / "java-probes.jsonl"

        # /usr/bin/java is Java 21
        make_fake_java_script(self.root / "usr/bin/java", "21.0.6", probe_log, mode=0o755)

        # Inaccessible 0700 JVM dir (alphabetically earlier than temurin-25!)
        priv_dir = self.root / "usr/lib/jvm/aaa-25-private/bin"
        make_fake_java_script(priv_dir / "java", "25.0.1", probe_log, mode=0o700)
        (self.root / "usr/lib/jvm/aaa-25-private").chmod(0o700)

        # Accessible versioned Java 25 where bin/java is a symlink to real-java
        real_j25 = self.root / "usr/lib/jvm/temurin-25-jre-amd64/bin/real-java"
        make_fake_java_script(real_j25, "25.0.2", probe_log, mode=0o755)
        link_j25 = self.root / "usr/lib/jvm/temurin-25-jre-amd64/bin/java"
        link_j25.symlink_to(real_j25)
        (self.root / "usr/lib/jvm/temurin-25-jre-amd64").chmod(0o755)
        (self.root / "usr/lib/jvm/temurin-25-jre-amd64/bin").chmod(0o755)

        res = self.run_script(
            "install",
            JAVA_TOOL_OPTIONS="-Xmx999g -XX:BadOption",
            _JAVA_OPTIONS="-Xmx999g",
            JDK_JAVA_OPTIONS="-Xmx999g -XX:BadOption",
        )
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)

        # Adoptium repo NOT added because pre-installed accessible Java 25 was found
        self.assertFalse((self.root / "etc/apt/sources.list.d/adoptium.sources").exists())

        # Canonical readlink -f path stored in STIRLING_JAVA_BIN
        env_map = self.read_env_map()
        self.assertEqual(env_map["STIRLING_JAVA_BIN"], str(real_j25.resolve()))

        # JAVA_TOOL_OPTIONS, _JAVA_OPTIONS, and JDK_JAVA_OPTIONS were cleared during -version probing
        probes = self.read_jsonl("java-probes.jsonl")
        self.assertTrue(probes)
        for p in probes:
            self.assertEqual(p["java_tool_options"], "")
            self.assertEqual(p["_java_options"], "")
            self.assertEqual(p["jdk_java_options"], "")

    def test_af_target_version_and_downgrade_refusal(self):
        # Finding 15: AF_TARGET_VERSION installs exact version without /releases/latest probe
        res = self.run_script("install", AF_TARGET_VERSION="3.6.0")
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        self.assertEqual((self.root / "opt/stirling-pdf/.af-version").read_text().strip(), "3.6.0")
        curl_urls = [c.get("url", "") for c in self.read_jsonl("commands.jsonl") if c["cmd"] == "curl"]
        self.assertNotIn("https://github.com/Stirling-Tools/Stirling-PDF/releases/latest", curl_urls)

        # Downgrade refused without AF_ALLOW_DOWNGRADE=1
        res_down = self.run_script("install", AF_PACKAGE_ACTION="update", AF_TARGET_VERSION="3.5.9")
        self.assertNotEqual(res_down.returncode, 0)
        self.assertIn("downgrade", (res_down.stdout + res_down.stderr).lower())
        self.assertEqual((self.root / "opt/stirling-pdf/.af-version").read_text().strip(), "3.6.0")

    def test_invalid_inputs_rejected_with_clear_reason(self):
        invalid_cases = [
            ({"AF_PACKAGE_ACTION": "bogus"}, "Unsupported AF_PACKAGE_ACTION"),
            ({"AF_APP_PORT": "80"}, "Invalid Stirling-PDF port"),
            ({"AF_APP_PORT": "70000"}, "Invalid Stirling-PDF port"),
            ({"AF_APP_PORT": "abc"}, "Invalid Stirling-PDF port"),
            ({"AF_BIND_ADDRESS": "127.0.0.1;rm -rf /"}, "Invalid AF_BIND_ADDRESS"),
            ({"AF_STIRLING_PDF_JAVA_TOOL_OPTIONS": "-Xmx1g\nEVIL=1"}, "must be a single line"),
            ({"AF_STIRLING_PDF_JAVA_TOOL_OPTIONS": "-Xmx1g\\"}, "quotes or backslashes"),
            ({"AF_STIRLING_PDF_JAVA_TOOL_OPTIONS": '-Xmx1g "quoted"'}, "quotes or backslashes"),
            ({"AF_STIRLING_PDF_UNPAPER": "maybe"}, "Invalid AF_STIRLING_PDF_UNPAPER"),
            ({"AF_READINESS_ATTEMPTS": "0"}, "Invalid AF_READINESS_ATTEMPTS"),
            ({"AF_READINESS_TIMEOUT": "0"}, "Invalid AF_READINESS_TIMEOUT"),
            ({"AF_DOWNLOAD_MAX_TIME": "100"}, "Invalid AF_DOWNLOAD_MAX_TIME"),
            ({"MASTER_USER": "admin", "MASTER_PASS": "stirling"}, "Refusing upstream default"),
            ({"MASTER_USER": "alice", "MASTER_PASS": "adminadmin"}, "adminadmin"),
            ({"MASTER_USER": "alice", "AF_CONFIG_PASS": "adminadmin"}, "adminadmin"),
        ]
        for overrides, expected_reason in invalid_cases:
            with self.subTest(overrides=overrides):
                res = self.run_script("install", **overrides)
                self.assertNotEqual(res.returncode, 0)
                self.assertIn(expected_reason, res.stdout + res.stderr)
                self.assertFalse((self.root / "install/.stirling-pdf.lock").exists())

    def test_readiness_failure_fresh_and_update_rollback(self):
        # Fresh readiness failure leaves no lock, no unit, no initial-login.env, no auth verify dir
        res_fresh = self.run_script("install", TEST_FAILURE="readiness")
        self.assertNotEqual(res_fresh.returncode, 0)
        self.assertFalse((self.root / "install/.stirling-pdf.lock").exists())
        self.assertFalse((self.root / "opt/stirling-pdf/.af-version").exists())
        self.assertFalse((self.root / "etc/systemd/system/af-stirling-pdf.service").exists())
        self.assertFalse((self.root / "etc/stirling-pdf/initial-login.env").exists())
        self.assertFalse(list((self.root / "var/tmp").glob("stirling-pdf-auth-*")))

        # Install 3.6.0 cleanly, then fail update to 3.6.1 on readiness -> rolls back to 3.6.0
        res1 = self.run_script("install", TEST_VERSION="3.6.0")
        self.assertEqual(res1.returncode, 0, res1.stdout + res1.stderr)
        db_file = self.root / "var/lib/stirling-pdf/configs/stirling-pdf-DB-2.3.232.mv.db"
        db_file.write_bytes(b"pre-update-h2-db-bytes")

        res2 = self.run_script("install", AF_PACKAGE_ACTION="update", TEST_VERSION="3.6.1", TEST_FAILURE="readiness")
        self.assertNotEqual(res2.returncode, 0)
        self.assertEqual((self.root / "opt/stirling-pdf/.af-version").read_text().strip(), "3.6.0")
        with zipfile.ZipFile(self.root / "opt/stirling-pdf/Stirling-PDF-with-login.jar") as zf:
            self.assertIn("3.6.0", zf.read("META-INF/MANIFEST.MF").decode())
        self.assertEqual(db_file.read_bytes(), b"pre-update-h2-db-bytes")
        self.assertTrue((self.root / ".service-running").exists())

    def test_remover_delete_data_unset_repeated_remove_and_adoptium_cleanup(self):
        # Install via Adoptium (creates adoptium.sources, adoptium.gpg, and marker)
        res = self.run_script("install", TEST_VERSION="3.6.0")
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        res_upd = self.run_script("install", AF_PACKAGE_ACTION="update", TEST_VERSION="3.6.1")
        self.assertEqual(res_upd.returncode, 0, res_upd.stdout + res_upd.stderr)

        # 1. Remove with DELETE_DATA unset -> retains data, config, marker, Adoptium repo, backups, user
        rem1 = self.run_script("remove", DELETE_DATA=None)
        self.assertEqual(rem1.returncode, 0, rem1.stdout + rem1.stderr)
        self.assertFalse((self.root / "install/.stirling-pdf.lock").exists())
        self.assertTrue((self.root / "install/.stirling-pdf.retained").is_file())
        self.assertFalse((self.root / "opt/stirling-pdf").exists())
        self.assertTrue((self.root / "var/lib/stirling-pdf/configs").is_dir())
        self.assertTrue((self.root / "etc/stirling-pdf/stirling-pdf.env").is_file())
        self.assertTrue((self.root / "etc/stirling-pdf/.af-adoptium-repo-managed").is_file())
        self.assertTrue((self.root / "etc/apt/sources.list.d/adoptium.sources").is_file())
        self.assertTrue((self.root / "etc/apt/keyrings/adoptium.gpg").is_file())

        # 2. Repeated remove with DELETE_DATA unset -> idempotent success
        rem2 = self.run_script("remove", DELETE_DATA=None)
        self.assertEqual(rem2.returncode, 0, rem2.stdout + rem2.stderr)
        self.assertTrue((self.root / "install/.stirling-pdf.retained").is_file())
        self.assertTrue((self.root / "etc/apt/sources.list.d/adoptium.sources").is_file())

        # 3. Purge (DELETE_DATA=true AF_STIRLING_PURGE_JRE=1) while another temurin package is installed -> keeps Adoptium repo
        rem_keep_adoptium = self.run_script(
            "remove",
            DELETE_DATA="true",
            AF_STIRLING_PURGE_JRE="1",
            TEST_EXTRA_TEMURIN_PKGS="temurin-21-jre",
        )
        self.assertEqual(rem_keep_adoptium.returncode, 0, rem_keep_adoptium.stdout + rem_keep_adoptium.stderr)
        self.assertFalse((self.root / "var/lib/stirling-pdf").exists())
        self.assertFalse((self.root / "etc/stirling-pdf").exists())
        self.assertTrue((self.root / "etc/apt/sources.list.d/adoptium.sources").is_file())
        self.assertTrue((self.root / "etc/apt/keyrings/adoptium.gpg").is_file())

        # 4. Reinstall with pre-existing Adoptium repo (operator-owned, no managed comment) -> marker NOT written -> DELETE_DATA=true AF_STIRLING_PURGE_JRE=1 keeps Adoptium
        (self.root / "etc/apt/sources.list.d/adoptium.sources").write_text(
            "Types: deb\nURIs: https://packages.adoptium.net/artifactory/deb\nSuites: bookworm\nComponents: main\n",
            encoding="utf-8",
        )
        # Clear installed java so installer re-probes Adoptium
        shutil.rmtree(self.root / "usr/lib/jvm")
        (self.root / "usr/lib/jvm").mkdir(mode=0o755)
        (self.root / "usr/bin/java").unlink(missing_ok=True)
        (self.root / ".mock-state.json").unlink(missing_ok=True)

        res_pre = self.run_script("install", TEST_VERSION="3.6.1")
        self.assertEqual(res_pre.returncode, 0, res_pre.stdout + res_pre.stderr)
        self.assertFalse((self.root / "etc/stirling-pdf/.af-adoptium-repo-managed").exists())
        rem_pre = self.run_script("remove", DELETE_DATA="true", AF_STIRLING_PURGE_JRE="1")
        self.assertEqual(rem_pre.returncode, 0, rem_pre.stdout + rem_pre.stderr)
        self.assertTrue((self.root / "etc/apt/sources.list.d/adoptium.sources").is_file())
        self.assertTrue((self.root / "etc/apt/keyrings/adoptium.gpg").is_file())

        # 5a. Clean install adding Adoptium repo -> DELETE_DATA=true WITHOUT AF_STIRLING_PURGE_JRE=1
        #     MUST retain temurin-25-jre and Adoptium repo/keyring with warning + exact manual purge command
        (self.root / "etc/apt/sources.list.d/adoptium.sources").unlink()
        (self.root / "etc/apt/keyrings/adoptium.gpg").unlink()
        shutil.rmtree(self.root / "usr/lib/jvm")
        (self.root / "usr/lib/jvm").mkdir(mode=0o755)
        (self.root / "usr/bin/java").unlink(missing_ok=True)
        (self.root / ".mock-state.json").unlink(missing_ok=True)

        res_clean = self.run_script("install", TEST_VERSION="3.6.1")
        self.assertEqual(res_clean.returncode, 0, res_clean.stdout + res_clean.stderr)
        self.assertTrue((self.root / "etc/stirling-pdf/.af-adoptium-repo-managed").is_file())
        extra_backup = self.root / "var/backups/aetherflow-stirling-pdf.abc123"
        extra_backup.mkdir(parents=True, exist_ok=True)

        rem_default_purge = self.run_script("remove", DELETE_DATA="true")
        self.assertEqual(rem_default_purge.returncode, 0, rem_default_purge.stdout + rem_default_purge.stderr)
        out_default_purge = rem_default_purge.stdout + rem_default_purge.stderr
        self.assertIn("Retaining temurin-25-jre", out_default_purge)
        self.assertIn("apt-get purge -y temurin-25-jre", out_default_purge)
        self.assertFalse((self.root / "install/.stirling-pdf.lock").exists())
        self.assertFalse((self.root / "install/.stirling-pdf.retained").exists())
        self.assertFalse((self.root / "etc/systemd/system/af-stirling-pdf.service").exists())
        self.assertFalse((self.root / "opt/stirling-pdf").exists())
        self.assertFalse((self.root / "var/lib/stirling-pdf").exists())
        self.assertFalse((self.root / "etc/stirling-pdf").exists())
        self.assertFalse(list((self.root / "opt").glob("stirling-pdf.af-backup.*")))
        self.assertFalse(extra_backup.exists())
        self.assertTrue((self.root / "etc/apt/sources.list.d/adoptium.sources").is_file(), "Default DELETE_DATA=true must keep Adoptium repo when JRE is kept")
        self.assertTrue((self.root / "etc/apt/keyrings/adoptium.gpg").is_file(), "Default DELETE_DATA=true must keep Adoptium keyring when JRE is kept")
        state = json.loads((self.root / ".mock-state.json").read_text())
        self.assertNotIn("temurin-25-jre", state.get("purged_pkgs", []))
        self.assertTrue(state.get("purged_user"))
        self.assertTrue(state.get("purged_group"))

        # 5b. Reinstall then purge with DELETE_DATA=true AND explicit AF_STIRLING_PURGE_JRE=1 -> purges JRE + Adoptium source + keyring
        res_clean2 = self.run_script("install", TEST_VERSION="3.6.1")
        self.assertEqual(res_clean2.returncode, 0, res_clean2.stdout + res_clean2.stderr)
        self.assertTrue((self.root / "etc/stirling-pdf/.af-adoptium-repo-managed").is_file())
        rem_purge = self.run_script("remove", DELETE_DATA="true", AF_STIRLING_PURGE_JRE="1")
        self.assertEqual(rem_purge.returncode, 0, rem_purge.stdout + rem_purge.stderr)
        self.assertFalse((self.root / "etc/apt/sources.list.d/adoptium.sources").exists())
        self.assertFalse((self.root / "etc/apt/keyrings/adoptium.gpg").exists())
        state = json.loads((self.root / ".mock-state.json").read_text())
        self.assertIn("temurin-25-jre", state.get("purged_pkgs", []))

    def test_adoptium_preexisting_list_commented_and_active_and_keyring_protection(self):
        # MED 1: Pre-existing commented-out adoptium.list + apt-get update failure must clean BOTH adoptium.sources AND adoptium.gpg
        adoptium_list = self.root / "etc/apt/sources.list.d/adoptium.list"
        adoptium_list.write_text(
            "# deb [signed-by=/etc/apt/keyrings/adoptium.gpg] https://packages.adoptium.net/artifactory/deb bookworm main\n",
            encoding="utf-8",
        )
        res_commented_fail = self.run_script("install", TEST_FAILURE="apt-update-after-adoptium")
        self.assertNotEqual(res_commented_fail.returncode, 0)
        self.assertIn("removed Adoptium source", res_commented_fail.stdout + res_commented_fail.stderr)
        self.assertFalse((self.root / "etc/apt/sources.list.d/adoptium.sources").exists())
        self.assertFalse((self.root / "etc/apt/keyrings/adoptium.gpg").exists())
        self.assertTrue(adoptium_list.is_file())

        # Pre-existing active adoptium.list when temurin-25-jre is NOT installable -> refuse cleanly without writing adoptium.sources/gpg
        adoptium_list.write_text(
            "deb [signed-by=/etc/apt/keyrings/custom-adoptium.gpg] https://packages.adoptium.net/artifactory/deb jammy main\n",
            encoding="utf-8",
        )
        res_active_unavail = self.run_script("install", TEST_ADOPTIUM_HAS_TEMURIN25="0")
        self.assertNotEqual(res_active_unavail.returncode, 0)
        out_unavail = res_active_unavail.stdout + res_active_unavail.stderr
        self.assertIn("adoptium.list", out_unavail)
        self.assertIn("duplicate", out_unavail.lower())
        self.assertFalse((self.root / "etc/apt/sources.list.d/adoptium.sources").exists())
        self.assertFalse((self.root / "etc/apt/keyrings/adoptium.gpg").exists())
        self.assertTrue(adoptium_list.is_file())

        # Pre-existing active adoptium.list when temurin-25-jre IS installable -> reuse it without adding a second source
        res_active_ok = self.run_script("install", TEST_ADOPTIUM_HAS_TEMURIN25="1")
        self.assertEqual(res_active_ok.returncode, 0, res_active_ok.stdout + res_active_ok.stderr)
        self.assertFalse((self.root / "etc/apt/sources.list.d/adoptium.sources").exists())
        self.assertFalse((self.root / "etc/apt/keyrings/adoptium.gpg").exists())
        self.assertFalse((self.root / "etc/stirling-pdf/.af-adoptium-repo-managed").exists())

        # Reset Java & adoptium.list, plant another active source referencing adoptium.gpg; apt-get update failure must NOT delete adoptium.gpg
        adoptium_list.unlink()
        shutil.rmtree(self.root / "usr/lib/jvm")
        (self.root / "usr/lib/jvm").mkdir(mode=0o755)
        (self.root / "usr/bin/java").unlink(missing_ok=True)
        (self.root / ".mock-state.json").unlink(missing_ok=True)
        other_src = self.root / "etc/apt/sources.list.d/other-vendor.sources"
        other_src.write_text(
            f"Types: deb\nURIs: https://example.invalid/deb\nSuites: bookworm\nComponents: main\nSigned-By: {self.root}/etc/apt/keyrings/adoptium.gpg\n",
            encoding="utf-8",
        )
        res_keep_keyring = self.run_script("install", TEST_FAILURE="apt-update-after-adoptium")
        self.assertNotEqual(res_keep_keyring.returncode, 0)
        self.assertFalse((self.root / "etc/apt/sources.list.d/adoptium.sources").exists())
        self.assertTrue((self.root / "etc/apt/keyrings/adoptium.gpg").is_file(), "Must never delete a keyring still referenced by another active APT source")

    def test_external_db_and_sql_backup_skip_seeding_and_verify_default_rejected(self):
        # MED/LOW 3: Install cleanly first, then remove H2 DB and simulate (a) settings.yml external DB, (b) env SYSTEM_DATASOURCE_*, (c) configs/backup/db/backup_*.sql
        res0 = self.run_script("install", TEST_VERSION="3.6.0")
        self.assertEqual(res0.returncode, 0, res0.stdout + res0.stderr)
        configs_dir = self.root / "var/lib/stirling-pdf/configs"
        for db in configs_dir.glob("stirling-pdf-DB-*"):
            db.unlink()

        # (a) External DB via configs/settings.yml
        settings_yml = configs_dir / "settings.yml"
        settings_yml.write_text(
            "system:\n  datasource:\n    enableCustomDatabase: true\n    type: postgresql\n",
            encoding="utf-8",
        )
        # Re-audit #4 F4: Version-changing update/reinstall on external DB refused without AF_STIRLING_EXTERNAL_DB_BACKUP_ACK=1
        (self.root / "commands.jsonl").unlink(missing_ok=True)
        res_ext_refused = self.run_script("install", AF_PACKAGE_ACTION="update", TEST_VERSION="3.6.1")
        self.assertNotEqual(res_ext_refused.returncode, 0, "Version-changing update on external DB must fail without ack")
        out_refused = res_ext_refused.stdout + res_ext_refused.stderr
        self.assertIn("AF_STIRLING_EXTERNAL_DB_BACKUP_ACK=1", out_refused)
        self.assertIn("external database", out_refused.lower())
        self.assertEqual((self.root / "opt/stirling-pdf/.af-version").read_text().strip(), "3.6.0")
        refused_cmds = self.read_jsonl("commands.jsonl")
        self.assertFalse(any(c["cmd"] == "apt-get" for c in refused_cmds), "Must refuse before APT")
        self.assertFalse(
            any(c["cmd"] == "curl" and c.get("url", "").endswith("/Stirling-PDF-with-login.jar") for c in refused_cmds),
            "Must refuse before JAR download",
        )

        # Same-version reinstall on external DB is allowed WITHOUT ack
        (self.root / "activation-snapshots.jsonl").unlink(missing_ok=True)
        (self.root / "login-probes.jsonl").unlink(missing_ok=True)
        res_ext_same = self.run_script("install", AF_PACKAGE_ACTION="reinstall", TEST_VERSION="3.6.0")
        self.assertEqual(res_ext_same.returncode, 0, res_ext_same.stdout + res_ext_same.stderr)
        self.assertEqual((self.root / "opt/stirling-pdf/.af-version").read_text().strip(), "3.6.0")

        # Version-changing update WITH AF_STIRLING_EXTERNAL_DB_BACKUP_ACK=1 succeeds, skips seeding, checks default creds
        (self.root / "activation-snapshots.jsonl").unlink(missing_ok=True)
        (self.root / "login-probes.jsonl").unlink(missing_ok=True)
        res_ext_ok = self.run_script(
            "install",
            AF_PACKAGE_ACTION="update",
            TEST_VERSION="3.6.1",
            AF_STIRLING_EXTERNAL_DB_BACKUP_ACK="1",
        )
        self.assertEqual(res_ext_ok.returncode, 0, res_ext_ok.stdout + res_ext_ok.stderr)
        snaps = self.read_jsonl("activation-snapshots.jsonl")
        self.assertEqual(len(snaps), 1, "External DB update must not seed or trigger second restart")
        self.assertFalse(snaps[0]["exists"])
        probes = self.read_jsonl("login-probes.jsonl")
        self.assertEqual(len(probes), 1)
        self.assertEqual(probes[0]["username"], "admin")

        # External DB accepts default admin/stirling -> fail and roll back with specific external-db error
        res_ext_bad = self.run_script("install", AF_PACKAGE_ACTION="update", TEST_VERSION="3.6.1", TEST_FAILURE="login-default-accepted")
        self.assertNotEqual(res_ext_bad.returncode, 0)
        self.assertIn("external database", (res_ext_bad.stdout + res_ext_bad.stderr).lower())

        # (b) External DB via SYSTEM_DATASOURCE_* in stirling-pdf.env
        settings_yml.unlink()
        env_file = self.root / "etc/stirling-pdf/stirling-pdf.env"
        env_orig = env_file.read_text(encoding="utf-8")
        env_file.write_text(env_orig + "SYSTEM_DATASOURCE_ENABLECUSTOMDATABASE=true\n", encoding="utf-8")
        (self.root / "activation-snapshots.jsonl").unlink(missing_ok=True)
        (self.root / "login-probes.jsonl").unlink(missing_ok=True)
        res_env_ok = self.run_script("install", AF_PACKAGE_ACTION="update", TEST_VERSION="3.6.1")
        self.assertEqual(res_env_ok.returncode, 0, res_env_ok.stdout + res_env_ok.stderr)
        self.assertEqual(len(self.read_jsonl("activation-snapshots.jsonl")), 1)
        self.assertFalse(self.read_jsonl("activation-snapshots.jsonl")[0]["exists"])
        self.assertEqual(len(self.read_jsonl("login-probes.jsonl")), 1)

        # (c) Existing SQL backup under configs/backup/db/backup_*.sql
        env_file.write_text(env_orig, encoding="utf-8")
        backup_dir = configs_dir / "backup/db"
        backup_dir.mkdir(parents=True, exist_ok=True)
        (backup_dir / "backup_20261217.sql").write_text("CREATE TABLE users (id INT);\n", encoding="utf-8")
        (self.root / "activation-snapshots.jsonl").unlink(missing_ok=True)
        (self.root / "login-probes.jsonl").unlink(missing_ok=True)
        res_bak_ok = self.run_script("install", AF_PACKAGE_ACTION="update", TEST_VERSION="3.6.1")
        self.assertEqual(res_bak_ok.returncode, 0, res_bak_ok.stdout + res_bak_ok.stderr)
        self.assertEqual(len(self.read_jsonl("activation-snapshots.jsonl")), 1)
        self.assertFalse(self.read_jsonl("activation-snapshots.jsonl")[0]["exists"])
        self.assertEqual(len(self.read_jsonl("login-probes.jsonl")), 1)

        # SQL backup restores default admin/stirling -> fail and roll back with specific backup error
        res_bak_bad = self.run_script("install", AF_PACKAGE_ACTION="update", TEST_VERSION="3.6.1", TEST_FAILURE="login-default-accepted")
        self.assertNotEqual(res_bak_bad.returncode, 0)
        self.assertIn("backup", (res_bak_bad.stdout + res_bak_bad.stderr).lower())

    def test_adoptium_marker_after_failed_first_attempt_retry_and_remover_jre_purge_rules(self):
        # LOW 4 & LOW 5: First attempt adds Adoptium + installs temurin-25-jre, then fails readiness -> /etc/stirling-pdf rolled back
        res_fail = self.run_script("install", TEST_FAILURE="readiness")
        self.assertNotEqual(res_fail.returncode, 0)
        self.assertTrue((self.root / "etc/apt/sources.list.d/adoptium.sources").is_file())
        self.assertFalse((self.root / "etc/stirling-pdf/.af-adoptium-repo-managed").exists())

        # Second attempt (retry) finds already-installed temurin-25-jre and succeeds -> MUST still write marker with installed_temurin_jre=true
        res_retry = self.run_script("install")
        self.assertEqual(res_retry.returncode, 0, res_retry.stdout + res_retry.stderr)
        marker = self.root / "etc/stirling-pdf/.af-adoptium-repo-managed"
        self.assertTrue(marker.is_file(), "Marker must be written on retry whenever managed adoptium.sources exists")
        marker_text = marker.read_text(encoding="utf-8")
        self.assertIn("package=stirling-pdf", marker_text)
        self.assertIn("installed_temurin_jre=true", marker_text)

        # LOW 5a: If another installed package reverse-depends on temurin-25-jre -> keep BOTH temurin-25-jre and Adoptium repo
        rem_rdep = self.run_script("remove", DELETE_DATA="true", AF_STIRLING_PURGE_JRE="1", TEST_APT_RDEPENDS="other-java-service")
        self.assertEqual(rem_rdep.returncode, 0, rem_rdep.stdout + rem_rdep.stderr)
        state = json.loads((self.root / ".mock-state.json").read_text())
        self.assertNotIn("temurin-25-jre", state.get("purged_pkgs", []))
        self.assertTrue((self.root / "etc/apt/sources.list.d/adoptium.sources").is_file())
        self.assertTrue((self.root / "etc/apt/keyrings/adoptium.gpg").is_file())

        # LOW 5b: Reinstall, override marker to installed_temurin_jre=false -> keep temurin-25-jre AND keep Adoptium repo so it keeps getting security updates
        res_re = self.run_script("install")
        self.assertEqual(res_re.returncode, 0, res_re.stdout + res_re.stderr)
        marker.write_text(
            "package=stirling-pdf\nsources=/etc/apt/sources.list.d/adoptium.sources\nkeyring=/etc/apt/keyrings/adoptium.gpg\ninstalled_temurin_jre=false\n",
            encoding="utf-8",
        )
        rem_not_ours = self.run_script("remove", DELETE_DATA="true", AF_STIRLING_PURGE_JRE="1")
        self.assertEqual(rem_not_ours.returncode, 0, rem_not_ours.stdout + rem_not_ours.stderr)
        state = json.loads((self.root / ".mock-state.json").read_text())
        self.assertNotIn("temurin-25-jre", state.get("purged_pkgs", []))
        self.assertTrue((self.root / "etc/apt/sources.list.d/adoptium.sources").is_file())
        self.assertTrue((self.root / "etc/apt/keyrings/adoptium.gpg").is_file())

        # LOW 5c: Reinstall, fail apt-get purge -> warn and retain Adoptium repo
        res_re2 = self.run_script("install")
        self.assertEqual(res_re2.returncode, 0, res_re2.stdout + res_re2.stderr)
        rem_purge_fail = self.run_script("remove", DELETE_DATA="true", AF_STIRLING_PURGE_JRE="1", TEST_FAILURE="apt-purge-temurin-fail")
        self.assertEqual(rem_purge_fail.returncode, 0, rem_purge_fail.stdout + rem_purge_fail.stderr)
        self.assertIn("retaining Eclipse Adoptium APT repository", rem_purge_fail.stdout + rem_purge_fail.stderr)
        self.assertTrue((self.root / "etc/apt/sources.list.d/adoptium.sources").is_file())

        # LOW 4 fallback + LOW 5d: Even if marker file was removed manually, remover trusts managed header in adoptium.sources, purges temurin-25-jre (when AF_STIRLING_PURGE_JRE=1), and cleans repo+keyring
        res_re3 = self.run_script("install")
        self.assertEqual(res_re3.returncode, 0, res_re3.stdout + res_re3.stderr)
        marker.unlink()
        rem_fallback = self.run_script("remove", DELETE_DATA="true", AF_STIRLING_PURGE_JRE="1")
        self.assertEqual(rem_fallback.returncode, 0, rem_fallback.stdout + rem_fallback.stderr)
        state = json.loads((self.root / ".mock-state.json").read_text())
        self.assertIn("temurin-25-jre", state.get("purged_pkgs", []))
        self.assertFalse((self.root / "etc/apt/sources.list.d/adoptium.sources").exists())
        self.assertFalse((self.root / "etc/apt/keyrings/adoptium.gpg").exists())

    def test_username_rules_fallback_and_control_char_rejection(self):
        # Control characters still hard-fail early before apt-get or curl
        (self.root / "commands.jsonl").unlink(missing_ok=True)
        res_ctrl = self.run_script("install", MASTER_USER="bad\nuser")
        self.assertNotEqual(res_ctrl.returncode, 0)
        self.assertIn("control characters", (res_ctrl.stdout + res_ctrl.stderr).lower())
        cmds = self.read_jsonl("commands.jsonl")
        self.assertFalse(any(c["cmd"] in ("apt-get", "curl") for c in cmds))

        # Fallback to 'admin' combined with default password 'stirling' still hard-fails early
        (self.root / "commands.jsonl").unlink(missing_ok=True)
        res_def = self.run_script("install", MASTER_USER="_admin", MASTER_PASS="stirling")
        self.assertNotEqual(res_def.returncode, 0)
        self.assertIn("admin/stirling", (res_def.stdout + res_def.stderr).lower())
        cmds_def = self.read_jsonl("commands.jsonl")
        self.assertFalse(any(c["cmd"] in ("apt-get", "curl") for c in cmds_def))

        # Re-audit #3 F7: Linux-valid / UsernameRules-incompatible names (including ab..c@x.io rejected by upstream v3.6.2)
        # fall back to 'admin' with print_warn naming the reason while keeping MASTER_PASS
        fallback_users = [
            ("_admin", "start with"),
            ("a", "2-50"),
            ("a__b", "consecutive"),
            ("ab..c@x.io", "consecutive"),
            ("a" * 51, "2-50"),
            ("all_users", "reserved"),
            ("anonymoususer", "reserved"),
            ("bad user", "ascii"),
            ("admin_", "end with"),
            ("weiß", "ascii"),
            ("\u0430dmin", "ascii"),
        ]
        for bad_user, expected_fragment in fallback_users:
            with self.subTest(user=bad_user):
                # Reset H2 DB so each subTest exercises fresh-install seeding
                configs_dir = self.root / "var/lib/stirling-pdf/configs"
                if configs_dir.is_dir():
                    for db in configs_dir.glob("stirling-pdf-DB-*"):
                        db.unlink()
                (self.root / "activation-snapshots.jsonl").unlink(missing_ok=True)
                (self.root / "login-probes.jsonl").unlink(missing_ok=True)
                res = self.run_script("install", MASTER_USER=bad_user)
                self.assertEqual(res.returncode, 0, f"Username {bad_user!r} should fall back to admin: {res.stdout + res.stderr}")
                combined = (res.stdout + res.stderr).lower()
                self.assertIn(expected_fragment, combined)
                self.assertIn("falling back to 'admin'", combined)
                snaps = self.read_jsonl("activation-snapshots.jsonl")
                self.assertTrue(snaps and snaps[0]["exists"])
                self.assertIn('SECURITY_INITIALLOGIN_USERNAME="admin"', snaps[0]["content"])
                probes = self.read_jsonl("login-probes.jsonl")
                self.assertEqual(len(probes), 2)
                self.assertEqual(probes[1]["username"], "admin")

        # Valid email username (with first domain label >= 2 chars) succeeds directly without fallback warning
        configs_dir = self.root / "var/lib/stirling-pdf/configs"
        for db in configs_dir.glob("stirling-pdf-DB-*"):
            db.unlink()
        (self.root / "activation-snapshots.jsonl").unlink(missing_ok=True)
        res_email = self.run_script("install", MASTER_USER="admin@example.com")
        self.assertEqual(res_email.returncode, 0, res_email.stdout + res_email.stderr)
        self.assertNotIn("falling back to 'admin'", (res_email.stdout + res_email.stderr).lower())
        snaps_email = self.read_jsonl("activation-snapshots.jsonl")
        self.assertIn('SECURITY_INITIALLOGIN_USERNAME="admin@example.com"', snaps_email[0]["content"])

    def test_stage_app_archive_failure_before_mv_cleans_stage_dir(self):
        # NITS 8: Force stage_app_archive to fail AFTER setting its EXIT trap and BEFORE moving STAGE_DIR
        cfg_dir = self.root / "etc/stirling-pdf"
        cfg_dir.mkdir(parents=True, exist_ok=True)
        unreadable_ver = cfg_dir / ".af-version"
        unreadable_ver.write_text("3.6.0\n", encoding="utf-8")
        unreadable_ver.chmod(0o000)
        self.addCleanup(lambda: unreadable_ver.exists() and unreadable_ver.chmod(0o600))

        res = self.run_script("install", TEST_VERSION="3.6.1")
        self.assertNotEqual(res.returncode, 0)
        self.assertEqual(
            list((self.root / "opt").glob(".stirling-pdf-stage.*")),
            [],
            "STAGE_DIR must not leak in /opt when stage_app_archive fails before moving it",
        )

    def test_chown_tree_nofollow_skips_foreign_hardlinks(self):
        # LOW 7: Verify chown_tree_nofollow skips non-directories with st_nlink > 1 not owned by target uid
        src = (ROOT / "packages/package/install/installpackage-stirling-pdf").read_text(encoding="utf-8")
        start = src.index("def chown_tree_nofollow(dir_fd, uid, gid):")
        end = src.index("\n# Secure /etc/stirling-pdf", start)
        fn_src = src[start:end]

        work = self.root / "hardlink-test"
        work.mkdir(mode=0o755)
        normal = work / "normal.txt"
        normal.write_text("ok", encoding="utf-8")
        victim = self.root / "victim-root-file.txt"
        victim.write_text("secret", encoding="utf-8")
        hardlink_in_tree = work / "hardlinked.txt"
        os.link(victim, hardlink_in_tree)
        subdir = work / "sub"
        subdir.mkdir(mode=0o755)
        subfile = subdir / "inside.txt"
        subfile.write_text("nested", encoding="utf-8")

        chowned_entries = []
        fchowned_fds = []

        class _FakeOs:
            O_RDONLY = os.O_RDONLY
            O_DIRECTORY = getattr(os, "O_DIRECTORY", 0)
            O_NOFOLLOW = getattr(os, "O_NOFOLLOW", 0)
            O_CLOEXEC = getattr(os, "O_CLOEXEC", 0)
            listdir = staticmethod(os.listdir)
            open = staticmethod(os.open)
            close = staticmethod(os.close)
            lstat = staticmethod(os.lstat)

            @staticmethod
            def fchown(fd, uid, gid):
                fchowned_fds.append((fd, uid, gid))

            @staticmethod
            def chown(entry, uid, gid, dir_fd=None, follow_symlinks=True):
                chowned_entries.append((entry, uid, gid, follow_symlinks))

        ns = {
            "os": _FakeOs,
            "stat": stat,
            "DIR_FLAGS": os.O_RDONLY | getattr(os, "O_DIRECTORY", 0) | getattr(os, "O_NOFOLLOW", 0) | getattr(os, "O_CLOEXEC", 0),
        }
        exec(fn_src, ns)  # noqa: S102
        target_uid = os.getuid() + 12345  # guaranteed different from current file owner uid
        fd = os.open(work, ns["DIR_FLAGS"])
        try:
            ns["chown_tree_nofollow"](fd, target_uid, target_uid)
        finally:
            os.close(fd)

        names = [e[0] for e in chowned_entries]
        self.assertIn("normal.txt", names)
        self.assertIn("inside.txt", names)
        self.assertNotIn("hardlinked.txt", names, "Foreign hardlinked file (st_nlink > 1) must be skipped")
        self.assertTrue(all(e[3] is False for e in chowned_entries), "All chown calls must use follow_symlinks=False")

        # When already owned by target uid, hardlink is allowed
        chowned_entries.clear()
        fd2 = os.open(work, ns["DIR_FLAGS"])
        try:
            ns["chown_tree_nofollow"](fd2, os.getuid(), os.getgid())
        finally:
            os.close(fd2)
        self.assertIn("hardlinked.txt", [e[0] for e in chowned_entries])

    def test_remover_simulates_jre_purge_retains_on_virtual_dep_or_replacement_and_ignores_dispatcharr(self):
        # MAJ 1 & Re-audit #3 F2/F6: Install via Adoptium first
        res = self.run_script("install", TEST_VERSION="3.6.1")
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)

        # (a) apt-get -s purge temurin-25-jre lists an extra removed package (e.g. pdftk-java via virtual Provides)
        rem_extra = self.run_script(
            "remove",
            DELETE_DATA="true",
            AF_STIRLING_PURGE_JRE="1",
            TEST_APT_SIMULATE_EXTRA_REMOVED="pdftk-java",
        )
        self.assertEqual(rem_extra.returncode, 0, rem_extra.stdout + rem_extra.stderr)
        out_extra = rem_extra.stdout + rem_extra.stderr
        self.assertIn("pdftk-java", out_extra)
        self.assertIn("Retaining temurin-25-jre", out_extra)
        state = json.loads((self.root / ".mock-state.json").read_text())
        self.assertNotIn("temurin-25-jre", state.get("purged_pkgs", []))
        self.assertTrue((self.root / "etc/apt/sources.list.d/adoptium.sources").is_file())
        self.assertTrue((self.root / "etc/apt/keyrings/adoptium.gpg").is_file())

        # (b) Reinstall; apt-get -s purge would install a replacement JRE -> retain with warning
        res2 = self.run_script("install", TEST_VERSION="3.6.1")
        self.assertEqual(res2.returncode, 0, res2.stdout + res2.stderr)
        rem_inst = self.run_script(
            "remove",
            DELETE_DATA="true",
            AF_STIRLING_PURGE_JRE="1",
            TEST_APT_SIMULATE_EXTRA_INSTALL="openjdk-21-jre-headless",
        )
        self.assertEqual(rem_inst.returncode, 0, rem_inst.stdout + rem_inst.stderr)
        self.assertIn("openjdk-21-jre-headless", rem_inst.stdout + rem_inst.stderr)
        state = json.loads((self.root / ".mock-state.json").read_text())
        self.assertNotIn("temurin-25-jre", state.get("purged_pkgs", []))
        self.assertTrue((self.root / "etc/apt/sources.list.d/adoptium.sources").is_file())

        # (c) Reinstall; apt-get -s purge fails (exit 100) -> JRE & Adoptium repo retained with warning (F6)
        res_simf = self.run_script("install", TEST_VERSION="3.6.1")
        self.assertEqual(res_simf.returncode, 0, res_simf.stdout + res_simf.stderr)
        rem_simf = self.run_script(
            "remove",
            DELETE_DATA="true",
            AF_STIRLING_PURGE_JRE="1",
            TEST_FAILURE="apt-simulate-purge-fail",
        )
        self.assertEqual(rem_simf.returncode, 0, rem_simf.stdout + rem_simf.stderr)
        self.assertIn("apt-get -s purge temurin-25-jre failed", rem_simf.stdout + rem_simf.stderr)
        state = json.loads((self.root / ".mock-state.json").read_text())
        self.assertNotIn("temurin-25-jre", state.get("purged_pkgs", []))
        self.assertTrue((self.root / "etc/apt/sources.list.d/adoptium.sources").is_file())
        self.assertTrue((self.root / "etc/apt/keyrings/adoptium.gpg").is_file())

        # (d) Reinstall; running process whose /proc/<pid>/exe resolves under temurin-25 JVM dir -> retain with warning (F2)
        res_proc = self.run_script("install", TEST_VERSION="3.6.1")
        self.assertEqual(res_proc.returncode, 0, res_proc.stdout + res_proc.stderr)
        java_consumer = self.root / "proc/7777"
        java_consumer.mkdir(parents=True, exist_ok=True)
        (java_consumer / "exe").symlink_to(self.root / "usr/lib/jvm/temurin-25-jre-amd64/bin/java")
        rem_proc = self.run_script("remove", DELETE_DATA="true", AF_STIRLING_PURGE_JRE="1")
        shutil.rmtree(java_consumer, ignore_errors=True)
        self.assertEqual(rem_proc.returncode, 0, rem_proc.stdout + rem_proc.stderr)
        self.assertIn("pid 7777", rem_proc.stdout + rem_proc.stderr)
        state = json.loads((self.root / ".mock-state.json").read_text())
        self.assertNotIn("temurin-25-jre", state.get("purged_pkgs", []))
        self.assertTrue((self.root / "etc/apt/sources.list.d/adoptium.sources").is_file())

        # (e) Reinstall; AetherFlow Java package lock (komga) retains JRE with warning
        res3 = self.run_script("install", TEST_VERSION="3.6.1")
        self.assertEqual(res3.returncode, 0, res3.stdout + res3.stderr)
        komga_lock = self.root / "install/.komga.lock"
        komga_lock.write_text("installed\n", encoding="utf-8")
        rem_komga = self.run_script("remove", DELETE_DATA="true", AF_STIRLING_PURGE_JRE="1")
        self.assertEqual(rem_komga.returncode, 0, rem_komga.stdout + rem_komga.stderr)
        self.assertIn("komga", rem_komga.stdout + rem_komga.stderr)
        state = json.loads((self.root / ".mock-state.json").read_text())
        self.assertNotIn("temurin-25-jre", state.get("purged_pkgs", []))
        komga_lock.unlink()

        # (f) Reinstall; non-Java lock (dispatcharr) does NOT block JRE purge when AF_STIRLING_PURGE_JRE=1
        res4 = self.run_script("install", TEST_VERSION="3.6.1")
        self.assertEqual(res4.returncode, 0, res4.stdout + res4.stderr)
        dispatcharr_lock = self.root / "install/.dispatcharr.lock"
        dispatcharr_lock.write_text("installed\n", encoding="utf-8")
        rem_disp = self.run_script("remove", DELETE_DATA="true", AF_STIRLING_PURGE_JRE="1")
        self.assertEqual(rem_disp.returncode, 0, rem_disp.stdout + rem_disp.stderr)
        state = json.loads((self.root / ".mock-state.json").read_text())
        self.assertIn("temurin-25-jre", state.get("purged_pkgs", []))
        self.assertFalse((self.root / "etc/apt/sources.list.d/adoptium.sources").exists())
        self.assertFalse((self.root / "etc/apt/keyrings/adoptium.gpg").exists())

    def test_h2_update_checks_default_credentials_and_trace_lock_db_ignored(self):
        # MIN 2: Install 3.6.0 cleanly (creates stirling-pdf-DB-2.3.232.mv.db)
        res1 = self.run_script("install", TEST_VERSION="3.6.0")
        self.assertEqual(res1.returncode, 0, res1.stdout + res1.stderr)

        # (a) Regular update with existing H2 DB runs default-credential rejection check
        (self.root / "login-probes.jsonl").unlink(missing_ok=True)
        res_upd_ok = self.run_script("install", AF_PACKAGE_ACTION="update", TEST_VERSION="3.6.1")
        self.assertEqual(res_upd_ok.returncode, 0, res_upd_ok.stdout + res_upd_ok.stderr)
        probes = self.read_jsonl("login-probes.jsonl")
        self.assertEqual(len(probes), 1, "H2 DB update must verify default admin/stirling is rejected")
        self.assertEqual(probes[0]["username"], "admin")

        # (b) Existing H2 DB accepts default admin/stirling -> fail and roll back
        res_upd_bad = self.run_script(
            "install",
            AF_PACKAGE_ACTION="update",
            TEST_VERSION="3.6.1",
            TEST_FAILURE="login-default-accepted",
        )
        self.assertNotEqual(res_upd_bad.returncode, 0)
        self.assertIn("existing database", (res_upd_bad.stdout + res_upd_bad.stderr).lower())

        # (c) Only H2 *.trace.db and *.lock.db present (no *.mv.db / *.h2.db) -> treated as NO DB -> seeding + login check runs
        configs_dir = self.root / "var/lib/stirling-pdf/configs"
        for db in configs_dir.glob("stirling-pdf-DB-*"):
            db.unlink()
        (configs_dir / "stirling-pdf-DB-2.3.232.trace.db").write_text("2026-12-19 H2 trace\n", encoding="utf-8")
        (configs_dir / "stirling-pdf-DB-2.3.232.lock.db").write_text("lock\n", encoding="utf-8")
        (self.root / "activation-snapshots.jsonl").unlink(missing_ok=True)
        (self.root / "login-probes.jsonl").unlink(missing_ok=True)

        res_trace = self.run_script(
            "install",
            AF_PACKAGE_ACTION="update",
            TEST_VERSION="3.6.1",
            MASTER_USER="traceadmin",
            AF_CONFIG_PASS="TraceSeedPass!99",
        )
        self.assertEqual(res_trace.returncode, 0, res_trace.stdout + res_trace.stderr)
        snaps = self.read_jsonl("activation-snapshots.jsonl")
        self.assertEqual(len(snaps), 2, "trace.db/lock.db alone must not suppress initial admin seeding")
        self.assertTrue(snaps[0]["exists"])
        self.assertFalse(snaps[1]["exists"])
        probes_trace = self.read_jsonl("login-probes.jsonl")
        self.assertEqual(len(probes_trace), 2)
        self.assertEqual(probes_trace[0]["username"], "admin")
        self.assertEqual(probes_trace[1]["username"], "traceadmin")

    def test_remover_revalidates_adoptium_sources_before_delete(self):
        # MIN 4 & Re-audit #3 F3: Marker exists, but operator replaced adoptium.sources without the managed header ->
        # even with AF_STIRLING_PURGE_JRE=1, keep temurin-25-jre AND adoptium.sources AND keyring with warn
        res = self.run_script("install", TEST_VERSION="3.6.1")
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        sources_path = self.root / "etc/apt/sources.list.d/adoptium.sources"
        keyring_path = self.root / "etc/apt/keyrings/adoptium.gpg"
        self.assertTrue((self.root / "etc/stirling-pdf/.af-adoptium-repo-managed").is_file())

        # Operator takes over adoptium.sources (removes managed header)
        sources_path.write_text(
            "Types: deb\nURIs: https://packages.adoptium.net/artifactory/deb\nSuites: bookworm\nComponents: main\n"
            f"Signed-By: {keyring_path}\n",
            encoding="utf-8",
        )
        sources_path.chmod(0o644)

        rem = self.run_script("remove", DELETE_DATA="true", AF_STIRLING_PURGE_JRE="1")
        self.assertEqual(rem.returncode, 0, rem.stdout + rem.stderr)
        out = rem.stdout + rem.stderr
        self.assertIn("managed-source validation", out)
        state = json.loads((self.root / ".mock-state.json").read_text())
        self.assertNotIn("temurin-25-jre", state.get("purged_pkgs", []), "JRE must NOT be purged when operator took over adoptium.sources")
        self.assertTrue(sources_path.is_file(), "Unmanaged adoptium.sources must not be deleted even if marker existed")
        self.assertTrue(keyring_path.is_file(), "Keyring must be retained when adoptium.sources is retained")

        # Also test group/other-writable managed adoptium.sources -> JRE, source, and keyring all retained with warn
        sources_path.unlink()
        keyring_path.unlink()
        shutil.rmtree(self.root / "usr/lib/jvm")
        (self.root / "usr/lib/jvm").mkdir(mode=0o755)
        (self.root / "usr/bin/java").unlink(missing_ok=True)
        (self.root / ".mock-state.json").unlink(missing_ok=True)
        res2 = self.run_script("install", TEST_VERSION="3.6.1")
        self.assertEqual(res2.returncode, 0, res2.stdout + res2.stderr)
        sources_path.chmod(0o666)
        rem2 = self.run_script("remove", DELETE_DATA="true", AF_STIRLING_PURGE_JRE="1")
        self.assertEqual(rem2.returncode, 0, rem2.stdout + rem2.stderr)
        self.assertIn("managed-source validation", rem2.stdout + rem2.stderr)
        state2 = json.loads((self.root / ".mock-state.json").read_text())
        self.assertNotIn("temurin-25-jre", state2.get("purged_pkgs", []), "JRE must NOT be purged when adoptium.sources fails mode validation")
        self.assertTrue(sources_path.is_file())
        self.assertTrue(keyring_path.is_file())

    def test_download_max_time_cap_and_readiness_wall_clock_budget(self):
        # MIN 5a: AF_DOWNLOAD_MAX_TIME > 1200 is warned and capped to 1200
        res_cap = self.run_script("install", TEST_VERSION="3.6.1", AF_DOWNLOAD_MAX_TIME="2400")
        self.assertEqual(res_cap.returncode, 0, res_cap.stdout + res_cap.stderr)
        self.assertIn("Capping AF_DOWNLOAD_MAX_TIME", res_cap.stdout + res_cap.stderr)
        cmds = self.read_jsonl("commands.jsonl")
        jar_curls = [c for c in cmds if c["cmd"] == "curl" and c.get("url", "").endswith("/Stirling-PDF-with-login.jar")]
        self.assertTrue(jar_curls)
        for jc in jar_curls:
            self.assertEqual(jc.get("max_time"), "1200")

        # MIN 5b: Readiness wall-clock timeout stops waiting well before 240 attempts
        res_to = self.run_script(
            "install",
            AF_PACKAGE_ACTION="update",
            TEST_VERSION="3.6.1",
            TEST_FAILURE="readiness",
            AF_READINESS_ATTEMPTS="240",
            AF_READINESS_TIMEOUT="2",
        )
        self.assertNotEqual(res_to.returncode, 0)
        self.assertIn("total readiness budget", res_to.stdout + res_to.stderr)

    def test_unsafe_scratch_root_refused(self):
        # MIN 6 & Re-audit #3 F10: 0777, 0775, symlink, and non-sticky world-writable ancestor scratch roots refused before apt-get/curl
        bad_777 = self.root / "var/tmp/world-writable-scratch"
        bad_777.mkdir(parents=True, exist_ok=True)
        bad_777.chmod(0o777)

        bad_775 = self.root / "var/tmp/group-writable-scratch"
        bad_775.mkdir(parents=True, exist_ok=True)
        bad_775.chmod(0o775)

        real_dir = self.root / "var/tmp/real-scratch-target"
        real_dir.mkdir(parents=True, exist_ok=True)
        real_dir.chmod(0o700)
        bad_link = self.root / "var/tmp/symlink-scratch"
        bad_link.symlink_to(real_dir)

        open_parent = self.root / "var/tmp/nonsticky-open-parent"
        open_parent.mkdir(parents=True, exist_ok=True)
        open_parent.chmod(0o777)
        bad_ancestor_leaf = open_parent / "private-scratch"
        bad_ancestor_leaf.mkdir(parents=True, exist_ok=True)
        bad_ancestor_leaf.chmod(0o700)

        for path, expected in (
            (bad_777, "group/other-writable"),
            (bad_775, "group/other-writable"),
            (bad_link, "symlink"),
            (bad_ancestor_leaf, "non-sticky world-writable"),
        ):
            with self.subTest(scratch=str(path)):
                (self.root / "commands.jsonl").unlink(missing_ok=True)
                res = self.run_script("install", AF_JOB_SCRATCH_ROOT=str(path))
                self.assertNotEqual(res.returncode, 0, f"Unsafe scratch root {path} must be refused")
                self.assertIn(expected, (res.stdout + res.stderr).lower())
                cmds = self.read_jsonl("commands.jsonl")
                self.assertFalse(any(c["cmd"] in ("apt-get", "curl") for c in cmds))

    def test_adoptium_managed_sources_rewrite_cleanup_on_apt_update_failure(self):
        # MIN 7a: Pre-existing managed adoptium.sources with NO temurin-* installed -> rewritten -> apt-get update fails -> removed
        sources_path = self.root / "etc/apt/sources.list.d/adoptium.sources"
        orig_managed = (
            "# Managed by AetherFlow for stirling-pdf\n"
            "Types: deb\n"
            "URIs: https://packages.adoptium.net/artifactory/deb\n"
            "Suites: bullseye\n"
            "Components: main\n"
            "Architectures: amd64\n"
            f"Signed-By: {self.root}/etc/apt/keyrings/adoptium.gpg\n"
        )
        sources_path.write_text(orig_managed, encoding="utf-8")
        sources_path.chmod(0o644)

        res_rm = self.run_script(
            "install",
            TEST_FAILURE="apt-update-after-adoptium-rewrite",
            TEST_ADOPTIUM_HAS_TEMURIN25="0",
        )
        self.assertNotEqual(res_rm.returncode, 0)
        self.assertIn("apt-get update failed", res_rm.stdout + res_rm.stderr)
        self.assertFalse(
            sources_path.exists(),
            "Broken rewritten managed adoptium.sources must be removed when no temurin-* package is installed",
        )

        # MIN 7b: Pre-existing managed adoptium.sources WITH another temurin-* package installed -> apt-get update fails -> previous content restored
        sources_path.write_text(orig_managed, encoding="utf-8")
        sources_path.chmod(0o644)
        res_restore = self.run_script(
            "install",
            TEST_FAILURE="apt-update-after-adoptium-rewrite",
            TEST_ADOPTIUM_HAS_TEMURIN25="0",
            TEST_EXTRA_TEMURIN_PKGS="temurin-21-jre",
        )
        self.assertNotEqual(res_restore.returncode, 0)
        self.assertIn("apt-get update failed", res_restore.stdout + res_restore.stderr)
        self.assertTrue(sources_path.is_file(), "Managed adoptium.sources must be restored when temurin-* is installed")
        self.assertEqual(sources_path.read_text(encoding="utf-8"), orig_managed)

    def test_system_datasource_without_enable_custom_database_not_external_db(self):
        # NIT 2: SYSTEM_DATASOURCE_* keys without SYSTEM_DATASOURCE_ENABLECUSTOMDATABASE=true must NOT skip seeding
        res0 = self.run_script("install", TEST_VERSION="3.6.0")
        self.assertEqual(res0.returncode, 0, res0.stdout + res0.stderr)
        configs_dir = self.root / "var/lib/stirling-pdf/configs"
        for db in configs_dir.glob("stirling-pdf-DB-*"):
            db.unlink()

        # NIT 2 & Re-audit #3 F8: SYSTEM_DATASOURCE_* keys (and non-existent Spring binding SYSTEM_DATASOURCE_ENABLE_CUSTOM_DATABASE)
        # without real SYSTEM_DATASOURCE_ENABLECUSTOMDATABASE=true must NOT skip seeding
        env_file = self.root / "etc/stirling-pdf/stirling-pdf.env"
        env_orig = env_file.read_text(encoding="utf-8")
        env_file.write_text(
            env_orig
            + "SYSTEM_DATASOURCE_TYPE=postgresql\n"
            + "SYSTEM_DATASOURCE_HOSTNAME=db.internal\n"
            + "SYSTEM_DATASOURCE_ENABLE_CUSTOM_DATABASE=true\n",
            encoding="utf-8",
        )
        (self.root / "activation-snapshots.jsonl").unlink(missing_ok=True)
        (self.root / "login-probes.jsonl").unlink(missing_ok=True)

        res1 = self.run_script(
            "install",
            AF_PACKAGE_ACTION="update",
            TEST_VERSION="3.6.1",
            MASTER_USER="dsuser",
            AF_CONFIG_PASS="DsSeedPass!77",
        )
        self.assertEqual(res1.returncode, 0, res1.stdout + res1.stderr)
        snaps = self.read_jsonl("activation-snapshots.jsonl")
        self.assertEqual(len(snaps), 2, "SYSTEM_DATASOURCE_TYPE alone must not be treated as external-db")
        self.assertTrue(snaps[0]["exists"])
        self.assertFalse(snaps[1]["exists"])

        # Explicit SYSTEM_DATASOURCE_ENABLECUSTOMDATABASE=false overrides YAML enableCustomDatabase: true
        for db in configs_dir.glob("stirling-pdf-DB-*"):
            db.unlink()
        (configs_dir / "settings.yml").write_text(
            "system:\n  datasource:\n    enableCustomDatabase: true\n",
            encoding="utf-8",
        )
        env_file.write_text(
            env_orig + "SYSTEM_DATASOURCE_ENABLECUSTOMDATABASE=false\nSYSTEM_DATASOURCE_TYPE=postgresql\n",
            encoding="utf-8",
        )
        (self.root / "activation-snapshots.jsonl").unlink(missing_ok=True)
        res2 = self.run_script(
            "install",
            AF_PACKAGE_ACTION="update",
            TEST_VERSION="3.6.1",
            MASTER_USER="dsuser2",
            AF_CONFIG_PASS="DsSeedPass!88",
        )
        self.assertEqual(res2.returncode, 0, res2.stdout + res2.stderr)
        snaps2 = self.read_jsonl("activation-snapshots.jsonl")
        self.assertEqual(len(snaps2), 2, "Env enableCustomDatabase=false must override YAML true")

    def test_adoptium_key_override_warnings(self):
        # NIT 4: Both AF_ADOPTIUM_KEY_SHA256 and AF_ADOPTIUM_KEY_FINGERPRINT overrides emit visible warnings
        custom_fpr = "1111222233334444555566667777888899990000"
        res = self.run_script(
            "install",
            TEST_VERSION="3.6.1",
            AF_ADOPTIUM_KEY_FINGERPRINT=custom_fpr,
            TEST_ADOPTIUM_GPG_FPR=custom_fpr,
        )
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        out = res.stdout + res.stderr
        self.assertIn("AF_ADOPTIUM_KEY_SHA256", out)
        self.assertIn("AF_ADOPTIUM_KEY_FINGERPRINT", out)

    def _plant_foreign_listener(self, port: int = 8455, pid: int = 9999, inode: int = 880001):
        pdir = self.root / f"proc/{pid}"
        fddir = pdir / "fd"
        fddir.mkdir(parents=True, exist_ok=True)
        (pdir / "stat").write_text(
            f"{pid} (squatter) S 1 {pid} {pid} 0 -1 0 0 0 0 0 0 0 0 20 0 1 0 100 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 17 0 0 0 0 0 0\n",
            encoding="utf-8",
        )
        fd3 = fddir / "3"
        if fd3.exists() or fd3.is_symlink():
            fd3.unlink()
        fd3.symlink_to(f"socket:[{inode}]")
        hdr = "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n"
        line = (
            f"   0: 0100007F:{port:04X} 00000000:0000 0A 00000000:00000000 "
            f"00:00000000 00000000  1000        0 {inode} 1 0000000000000000 100 0 0 10 0\n"
        )
        (self.root / "proc/net/tcp").write_text(hdr + line, encoding="utf-8")

    def _clear_proc_listeners(self):
        hdr = "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n"
        (self.root / "proc/net/tcp").write_text(hdr, encoding="utf-8")
        (self.root / "proc/net/tcp6").write_text(hdr, encoding="utf-8")
        for pid in ("5432", "9999"):
            shutil.rmtree(self.root / f"proc/{pid}", ignore_errors=True)

    def test_foreign_listener_pre_start_squatting_and_midflight_hijack_never_send_credentials(self):
        secret_pass = "NeverSendToSquatter!99"

        # (a) Pre-start foreign listener on 127.0.0.1:8455 while unit is stopped -> fails BEFORE systemctl restart,
        #     sends zero login requests, writes no lock/receipt, logs clear reason.
        self._plant_foreign_listener(port=8455)
        res_pre = self.run_script("install", MASTER_PASS=secret_pass)
        self.assertNotEqual(res_pre.returncode, 0, "Pre-start foreign listener must fail closed")
        out_pre = res_pre.stdout + res_pre.stderr
        self.assertIn("already in use", out_pre.lower())
        self.assertEqual(self.read_jsonl("login-probes.jsonl"), [], "No credential request may be sent when port is occupied")
        self.assertFalse((self.root / "install/.stirling-pdf.lock").exists())
        self.assertFalse((self.root / "opt/stirling-pdf/.af-version").exists())
        self.assertNotIn(secret_pass, (self.root / "commands.jsonl").read_text(encoding="utf-8"))
        self._clear_proc_listeners()

        # (b) Post-start foreign squatter (unit looks active Type=simple, squatter answers 200/401/200) ->
        #     af_listener_owned_by_unit fails closed; NO credential request is ever sent; no lock/receipt; reason in log.
        (self.root / "login-probes.jsonl").unlink(missing_ok=True)
        res_sq = self.run_script("install", MASTER_PASS=secret_pass, TEST_LISTENER_MODE="foreign-after-start")
        self.assertNotEqual(res_sq.returncode, 0, "Foreign listener squatting port after start must fail closed")
        out_sq = res_sq.stdout + res_sq.stderr
        self.assertIn("foreign or unverified listener", out_sq.lower())
        self.assertEqual(self.read_jsonl("login-probes.jsonl"), [], "No login request may be sent to an unowned listener")
        self.assertFalse((self.root / "install/.stirling-pdf.lock").exists())
        self.assertFalse((self.root / "opt/stirling-pdf/.af-version").exists())
        log_text = (self.root / "var/log/aetherflow/install-stirling-pdf.log").read_text(encoding="utf-8")
        self.assertIn("foreign or unverified listener", log_text.lower())
        self.assertNotIn(secret_pass, log_text)
        self._clear_proc_listeners()

        # (c) Mid-flight listener hijack after readiness passes, right before login verification ->
        #     fails closed before sending credentials; zero login probes; no lock/receipt.
        (self.root / "login-probes.jsonl").unlink(missing_ok=True)
        res_hj = self.run_script("install", MASTER_PASS=secret_pass, TEST_LISTENER_MODE="hijack-before-login")
        self.assertNotEqual(res_hj.returncode, 0, "Mid-flight listener hijack before login must fail closed")
        out_hj = res_hj.stdout + res_hj.stderr
        self.assertIn("not exclusively owned", out_hj.lower())
        self.assertEqual(self.read_jsonl("login-probes.jsonl"), [], "No login request may be sent after listener hijack")
        self.assertFalse((self.root / "install/.stirling-pdf.lock").exists())
        self.assertFalse((self.root / "opt/stirling-pdf/.af-version").exists())
        self._clear_proc_listeners()

        # (d) Unexpected NRestarts increment right before seeded-login POST ->
        #     refuses BEFORE sending seeded password (only default-cred probe sent, never MASTER_PASS).
        (self.root / "login-probes.jsonl").unlink(missing_ok=True)
        res_nr = self.run_script("install", MASTER_PASS=secret_pass, TEST_LISTENER_MODE="nrestarts-before-seeded")
        self.assertNotEqual(res_nr.returncode, 0, "Unexpected NRestarts increment before seeded login must fail closed")
        self.assertIn("restarted unexpectedly", (res_nr.stdout + res_nr.stderr).lower())
        probes_nr = self.read_jsonl("login-probes.jsonl")
        self.assertEqual(len(probes_nr), 1, "Seeded password request must NOT be sent after NRestarts changed")
        self.assertEqual(probes_nr[0]["username"], "admin")
        self.assertFalse((self.root / "install/.stirling-pdf.lock").exists())
        self._clear_proc_listeners()

        # (e) Owned listener succeeds cleanly on fresh install, and foreign listener on update rolls back to 3.6.0
        res_ok = self.run_script("install", TEST_VERSION="3.6.0", MASTER_PASS=secret_pass)
        self.assertEqual(res_ok.returncode, 0, res_ok.stdout + res_ok.stderr)
        self.assertEqual((self.root / "opt/stirling-pdf/.af-version").read_text().strip(), "3.6.0")

        res_upd_sq = self.run_script(
            "install",
            AF_PACKAGE_ACTION="update",
            TEST_VERSION="3.6.1",
            TEST_LISTENER_MODE="foreign-after-start",
        )
        self.assertNotEqual(res_upd_sq.returncode, 0)
        self.assertIn("foreign or unverified listener", (res_upd_sq.stdout + res_upd_sq.stderr).lower())
        self.assertEqual((self.root / "opt/stirling-pdf/.af-version").read_text().strip(), "3.6.0")

    def test_overall_wall_clock_budget_bounds_apt_downloads_and_readiness(self):
        skew_file = self.root / ".test-clock-skew"

        # (a) Slow apt-get install is reached with deterministic clock skew and terminated by timeout --foreground
        #     when AF_STIRLING_JOB_BUDGET expires, triggering bounded dpkg --configure -a recovery.
        (self.root / "commands.jsonl").unlink(missing_ok=True)
        skew_file.write_text("0\n", encoding="utf-8")
        res_apt = self.run_script(
            "install",
            AF_STIRLING_JOB_BUDGET="300",
            AF_STIRLING_MIN_APT_BUDGET="0",
            AF_STIRLING_TEST_CLOCK_SKEW_FILE=str(skew_file),
            TEST_APT_UPDATE_SET_REMAINING="3",
            TEST_SLOW_APT_INSTALL_SECONDS="15",
        )
        self.assertNotEqual(res_apt.returncode, 0, "Slow apt-get install must fail when job budget expires")
        out_apt = (res_apt.stdout + res_apt.stderr).lower()
        self.assertIn("apt-get install exceeded the remaining job wall-clock budget", out_apt)
        self.assertFalse((self.root / "install/.stirling-pdf.lock").exists())
        cmds_apt = self.read_jsonl("commands.jsonl")
        self.assertTrue(
            any(c["cmd"] == "apt-get" and "install" in c.get("args", []) for c in cmds_apt),
            f"Expected apt-get install to be reached before budget timeout; cmds={cmds_apt}",
        )
        self.assertTrue(
            any(c["cmd"] == "dpkg" and "--configure" in c.get("args", []) and "-a" in c.get("args", []) for c in cmds_apt),
            f"Expected bounded dpkg --configure -a recovery after apt-get install timeout; cmds={cmds_apt}",
        )

        # (b) Small AF_STIRLING_JOB_BUDGET caps both JAR download and Adoptium key download --max-time / --retry-max-time
        #     and the curl shim preserves --proto =https --proto-redir =https
        (self.root / "commands.jsonl").unlink(missing_ok=True)
        res_small = self.run_script(
            "install",
            TEST_VERSION="3.6.0",
            AF_STIRLING_JOB_BUDGET="45",
            AF_STIRLING_MIN_APT_BUDGET="0",
            AF_DOWNLOAD_MAX_TIME="1200",
        )
        self.assertEqual(res_small.returncode, 0, res_small.stdout + res_small.stderr)
        cmds = self.read_jsonl("commands.jsonl")
        jar_curls = [c for c in cmds if c["cmd"] == "curl" and c.get("url", "").endswith("/Stirling-PDF-with-login.jar")]
        self.assertTrue(jar_curls)
        for jc in jar_curls:
            self.assertLessEqual(int(jc["max_time"]), 45, f"JAR --max-time must be capped to remaining budget: {jc}")
            self.assertLessEqual(int(jc["retry_max_time"]), 45, f"JAR --retry-max-time must be capped to remaining budget: {jc}")
            self.assertEqual(jc.get("proto"), "=https", f"curl shim must preserve --proto =https: {jc}")
            self.assertEqual(jc.get("proto_redir"), "=https", f"curl shim must preserve --proto-redir =https: {jc}")
        key_curls = [c for c in cmds if c["cmd"] == "curl" and c.get("url", "").endswith("/api/gpg/key/public")]
        self.assertTrue(key_curls)
        for kc in key_curls:
            self.assertLessEqual(int(kc["max_time"]), 45, f"Adoptium key --max-time must be capped to remaining budget: {kc}")
            self.assertLessEqual(int(kc["retry_max_time"]), 45, f"Adoptium key --retry-max-time must be capped to remaining budget: {kc}")
            self.assertEqual(kc.get("proto"), "=https", f"curl shim must preserve --proto =https: {kc}")
            self.assertEqual(kc.get("proto_redir"), "=https", f"curl shim must preserve --proto-redir =https: {kc}")

        # (c) Budget exhausted during update readiness via deterministic clock skew (no fragile sleep):
        #     reaches readiness, caps AF_READINESS_TIMEOUT, fails closed with readiness budget message, rolls back to 3.6.0
        (self.root / "commands.jsonl").unlink(missing_ok=True)
        skew_file.write_text("0\n", encoding="utf-8")
        res_rd = self.run_script(
            "install",
            AF_PACKAGE_ACTION="update",
            TEST_VERSION="3.6.1",
            TEST_FAILURE="readiness",
            AF_STIRLING_JOB_BUDGET="300",
            AF_STIRLING_MIN_APT_BUDGET="0",
            AF_READINESS_ATTEMPTS="240",
            AF_READINESS_TIMEOUT="900",
            AF_STIRLING_TEST_CLOCK_SKEW_FILE=str(skew_file),
            TEST_READINESS_CURL_ADVANCE_SECONDS="300",
        )
        self.assertNotEqual(res_rd.returncode, 0)
        out_rd = (res_rd.stdout + res_rd.stderr).lower()
        self.assertIn("capping readiness timeout", out_rd)
        self.assertIn("exhausted while waiting for af-stirling-pdf.service readiness", out_rd)
        cmds_rd = self.read_jsonl("commands.jsonl")
        self.assertTrue(
            any(c["cmd"] == "curl" and "/api/v1/info/status" in c.get("url", "") for c in cmds_rd),
            f"Expected readiness probe curl to be reached before budget expired; cmds={cmds_rd}",
        )
        self.assertEqual((self.root / "opt/stirling-pdf/.af-version").read_text().strip(), "3.6.0")

    def test_apt_min_budget_600s_refusal_and_dpkg_configure_recovery_failure_message(self):
        skew_file = self.root / ".test-clock-skew"

        # Re-audit #4 F2a: Refuse to start apt-get install when < 600s remain (default 600s floor)
        (self.root / "commands.jsonl").unlink(missing_ok=True)
        res_low = self.run_script("install", AF_STIRLING_JOB_BUDGET="500")
        self.assertNotEqual(res_low.returncode, 0, "Must refuse apt-get install when < 600s remain")
        out_low = res_low.stdout + res_low.stderr
        self.assertIn("refusing to start apt-get install", out_low.lower())
        self.assertIn("600s", out_low)
        cmds_low = self.read_jsonl("commands.jsonl")
        self.assertFalse(any(c["cmd"] == "apt-get" for c in cmds_low), f"No apt-get should run when <600s remain: {cmds_low}")
        self.assertFalse((self.root / "etc/apt/sources.list.d/adoptium.sources").exists())
        self.assertFalse((self.root / "etc/apt/keyrings/adoptium.gpg").exists())
        self.assertFalse((self.root / "install/.stirling-pdf.lock").exists())

        # Re-audit #4 F2b: Helper apt-get install starts >= 600s, advances skew by 200s (dropping below 600s) ->
        # Adoptium repo setup / apt-get update is refused BEFORE writing adoptium.sources or adoptium.gpg
        (self.root / "commands.jsonl").unlink(missing_ok=True)
        skew_file.write_text("0\n", encoding="utf-8")
        res_ad = self.run_script(
            "install",
            AF_STIRLING_JOB_BUDGET="750",
            AF_STIRLING_TEST_CLOCK_SKEW_FILE=str(skew_file),
            TEST_APT_INSTALL_ADVANCE_SECONDS="200",
        )
        self.assertNotEqual(res_ad.returncode, 0, "Must refuse Adoptium repo apt-get update when < 600s remain")
        out_ad = res_ad.stdout + res_ad.stderr
        self.assertIn("adoptium repo apt-get update", out_ad.lower())
        self.assertIn("600s", out_ad)
        self.assertFalse((self.root / "etc/apt/sources.list.d/adoptium.sources").exists())
        self.assertFalse((self.root / "etc/apt/keyrings/adoptium.gpg").exists())
        self.assertFalse((self.root / "install/.stirling-pdf.lock").exists())

        # Re-audit #4 F2c + Fix #6 F7: When apt-get install times out AND bounded dpkg --configure -a fails,
        # print manual recovery commands mentioning dpkg --audit, dpkg --configure -a, and apt-get -f install
        (self.root / "commands.jsonl").unlink(missing_ok=True)
        skew_file.write_text("0\n", encoding="utf-8")
        res_dpkg_fail = self.run_script(
            "install",
            AF_STIRLING_JOB_BUDGET="300",
            AF_STIRLING_MIN_APT_BUDGET="0",
            AF_STIRLING_TEST_CLOCK_SKEW_FILE=str(skew_file),
            TEST_APT_UPDATE_SET_REMAINING="3",
            TEST_SLOW_APT_INSTALL_SECONDS="15",
            TEST_FAILURE="dpkg-configure-fail",
        )
        self.assertNotEqual(res_dpkg_fail.returncode, 0)
        out_df = res_dpkg_fail.stdout + res_dpkg_fail.stderr
        self.assertIn("dpkg --audit", out_df)
        self.assertIn("dpkg --configure -a", out_df)
        self.assertIn("apt-get -f install", out_df)
        self.assertIn("manually", out_df.lower())
        cmds_df = self.read_jsonl("commands.jsonl")
        self.assertTrue(
            any(c["cmd"] == "dpkg" and "--configure" in c.get("args", []) and "-a" in c.get("args", []) for c in cmds_df),
            f"Expected dpkg --configure -a to be attempted: {cmds_df}",
        )

        # Fix #6 F7: apt-get update timeout must NOT run dpkg --configure -a (only install timeouts do)
        (self.root / "commands.jsonl").unlink(missing_ok=True)
        skew_file.write_text("0\n", encoding="utf-8")
        res_upd_to = self.run_script(
            "install",
            AF_STIRLING_JOB_BUDGET="300",
            AF_STIRLING_MIN_APT_BUDGET="0",
            AF_STIRLING_TEST_CLOCK_SKEW_FILE=str(skew_file),
            TEST_JAR_CURL_SET_REMAINING="3",
            TEST_SLOW_APT_UPDATE_SECONDS="15",
        )
        self.assertNotEqual(res_upd_to.returncode, 0)
        out_upd_to = (res_upd_to.stdout + res_upd_to.stderr).lower()
        self.assertIn("apt-get update exceeded the remaining job wall-clock budget", out_upd_to)
        cmds_upd_to = self.read_jsonl("commands.jsonl")
        self.assertFalse(
            any(c["cmd"] == "dpkg" and "--configure" in c.get("args", []) for c in cmds_upd_to),
            f"apt-get update timeout must NOT invoke dpkg --configure -a: {cmds_upd_to}",
        )

        # Verify stirling_apt_get uses timeout --foreground and stirling_now() gating cannot activate in production
        src = (ROOT / "packages/package/install/installpackage-stirling-pdf").read_text(encoding="utf-8")
        self.assertIn('timeout --foreground --kill-after=30 "$rem"', src)
        self.assertIn("timeout --foreground --kill-after=30 240 dpkg --configure -a", src)

        # Direct test of stirling_now() gating: ignores skew when APP_INSTALL_DIR=/opt/stirling-pdf,
        # when skew file is a symlink, or when skew file is outside fixture root
        fn_start = src.index("stirling_now() {")
        fn_end = src.index("\n}\n", fn_start) + 3
        fn_src = src[fn_start:fn_end]
        outside_skew = Path("/var/tmp/af-stirling-outside-skew-test")
        try:
            outside_skew.write_text("500\n", encoding="utf-8")
            sym_skew = self.root / ".sym-clock-skew"
            sym_skew.symlink_to(skew_file)
            skew_file.write_text("500\n", encoding="utf-8")
            gate_script = (
                "set -euo pipefail\n"
                "PACKAGE_NAME=stirling-pdf\n"
                "SECONDS=5\n"
                f"{fn_src}\n"
                f'APP_INSTALL_DIR="/opt/stirling-pdf"; AF_STIRLING_TEST_CLOCK_SKEW_FILE="{skew_file}"; echo "prod=$(stirling_now)"\n'
                f'APP_INSTALL_DIR="{self.root}/opt/stirling-pdf"; AF_STIRLING_TEST_CLOCK_SKEW_FILE="{sym_skew}"; echo "sym=$(stirling_now)"\n'
                f'APP_INSTALL_DIR="{self.root}/opt/stirling-pdf"; AF_STIRLING_TEST_CLOCK_SKEW_FILE="{outside_skew}"; echo "out=$(stirling_now)"\n'
                f'APP_INSTALL_DIR="{self.root}/opt/stirling-pdf"; AF_STIRLING_TEST_CLOCK_SKEW_FILE="{skew_file}"; echo "ok=$(stirling_now)"\n'
            )
            gate_res = subprocess.run(["bash", "-c", gate_script], capture_output=True, text=True, timeout=30)
            self.assertEqual(gate_res.returncode, 0, gate_res.stdout + gate_res.stderr)
            vals = dict(line.split("=", 1) for line in gate_res.stdout.strip().splitlines())
            self.assertLess(int(vals["prod"]), 50, "Real /opt/stirling-pdf must ignore clock skew")
            self.assertLess(int(vals["sym"]), 50, "Symlink skew file must be ignored")
            self.assertLess(int(vals["out"]), 50, "Skew file outside fixture root must be ignored")
            self.assertGreaterEqual(int(vals["ok"]), 505, "Valid fixture skew file must advance stirling_now()")
        finally:
            outside_skew.unlink(missing_ok=True)

    def test_non_loopback_bind_and_localhost_probe_host_mapping(self):
        # Re-audit #4 F1a: Non-loopback bind AF_BIND_ADDRESS=192.0.2.10 with own listener (0A0200C0) succeeds
        (self.root / "commands.jsonl").unlink(missing_ok=True)
        (self.root / "login-probes.jsonl").unlink(missing_ok=True)
        res_lan = self.run_script("install", AF_BIND_ADDRESS="192.0.2.10", TEST_VERSION="3.6.1")
        self.assertEqual(res_lan.returncode, 0, res_lan.stdout + res_lan.stderr)
        self.assertEqual(self.read_env_map()["SERVER_ADDRESS"], "192.0.2.10")
        self.assertIn("0A0200C0:2107", (self.root / "proc/net/tcp").read_text(encoding="utf-8"))
        curl_urls = [c.get("url", "") for c in self.read_jsonl("commands.jsonl") if c["cmd"] == "curl"]
        self.assertIn("http://192.0.2.10:8455/api/v1/info/status", curl_urls)
        self.assertIn("http://192.0.2.10:8455/api/v1/auth/login", curl_urls)
        self._clear_proc_listeners()

        # Re-audit #4 F1b: Foreign listener on 0.0.0.0:8455 alongside own 192.0.2.10 listener is refused
        (self.root / "login-probes.jsonl").unlink(missing_ok=True)
        res_wild = self.run_script(
            "install",
            AF_PACKAGE_ACTION="reinstall",
            AF_BIND_ADDRESS="192.0.2.10",
            TEST_VERSION="3.6.1",
            TEST_LISTENER_MODE="foreign-wildcard-after-start",
        )
        self.assertNotEqual(res_wild.returncode, 0, "Foreign 0.0.0.0 listener must fail non-loopback 192.0.2.10 ownership check")
        self.assertIn("foreign or unverified listener", (res_wild.stdout + res_wild.stderr).lower())
        self.assertEqual(self.read_jsonl("login-probes.jsonl"), [], "No login probe may be sent when wildcard squatter exists")
        self._clear_proc_listeners()

        # Re-audit #4 F1c: Foreign listener on 192.0.2.10:8455 (0A0200C0) is refused
        (self.root / "login-probes.jsonl").unlink(missing_ok=True)
        res_exact = self.run_script(
            "install",
            AF_PACKAGE_ACTION="reinstall",
            AF_BIND_ADDRESS="192.0.2.10",
            TEST_VERSION="3.6.1",
            TEST_LISTENER_MODE="foreign-after-start",
        )
        self.assertNotEqual(res_exact.returncode, 0, "Foreign 192.0.2.10 listener must fail ownership check")
        self.assertIn("foreign or unverified listener", (res_exact.stdout + res_exact.stderr).lower())
        self.assertEqual(self.read_jsonl("login-probes.jsonl"), [], "No login probe may be sent to foreign 192.0.2.10 listener")
        self._clear_proc_listeners()

        # Re-audit #4 F1d: AF_BIND_ADDRESS=localhost maps probe curl requests to 127.0.0.1 (never http://localhost:...)
        (self.root / "commands.jsonl").unlink(missing_ok=True)
        res_lh = self.run_script(
            "install",
            AF_PACKAGE_ACTION="reinstall",
            AF_BIND_ADDRESS="localhost",
            TEST_VERSION="3.6.1",
        )
        self.assertEqual(res_lh.returncode, 0, res_lh.stdout + res_lh.stderr)
        self.assertEqual(self.read_env_map()["SERVER_ADDRESS"], "localhost")
        lh_urls = [c.get("url", "") for c in self.read_jsonl("commands.jsonl") if c["cmd"] == "curl"]
        self.assertIn("http://127.0.0.1:8455/api/v1/info/status", lh_urls)
        self.assertIn("http://127.0.0.1:8455/api/v1/auth/login", lh_urls)
        self.assertFalse(any("://localhost:" in u for u in lh_urls), f"localhost must be mapped to 127.0.0.1 for curl: {lh_urls}")

    def test_early_admin_password_length_and_placeholder_rejection(self):
        # Re-audit #4 F3: Reject > 72 UTF-8 bytes and '${' early before any download or APT
        cases = [
            ("A" * 73, "72 utf-8 byte limit"),
            ("€" * 25, "72 utf-8 byte limit"),  # 25 chars, 75 UTF-8 bytes
            ("ValidPrefix${HOME}Suffix!", "${"),
        ]
        for bad_pass, expected_msg in cases:
            with self.subTest(pass_len=len(bad_pass.encode("utf-8")), has_placeholder="${" in bad_pass):
                (self.root / "commands.jsonl").unlink(missing_ok=True)
                res = self.run_script("install", MASTER_USER="alice", MASTER_PASS=bad_pass)
                self.assertNotEqual(res.returncode, 0, "Invalid admin password must be rejected early")
                combined = res.stdout + res.stderr
                self.assertIn(expected_msg, combined.lower())
                self.assertNotIn(bad_pass, combined, "Password must never appear in stdout/stderr")
                cmds = self.read_jsonl("commands.jsonl")
                self.assertFalse(any(c["cmd"] in ("apt-get", "curl") for c in cmds), f"Must fail before download/APT: {cmds}")
                self.assertFalse((self.root / "install/.stirling-pdf.lock").exists())

        # Exact 72-byte ASCII password is accepted
        res_ok = self.run_script("install", MASTER_USER="alice", MASTER_PASS="B" * 72)
        self.assertEqual(res_ok.returncode, 0, res_ok.stdout + res_ok.stderr)

    def test_sso_only_403_login_handling(self):
        # Re-audit #4 F5a: Fresh install in SSO-only mode (HTTP 403 'Username/password authentication is not enabled')
        # passes default-cred check and skips seeded-login verification with print_warn (never sends MASTER_PASS).
        (self.root / "login-probes.jsonl").unlink(missing_ok=True)
        res_sso = self.run_script("install", TEST_VERSION="3.6.0", TEST_AUTH_MODE="sso-only")
        self.assertEqual(res_sso.returncode, 0, res_sso.stdout + res_sso.stderr)
        out_sso = res_sso.stdout + res_sso.stderr
        self.assertIn("SSO-only", out_sso)
        self.assertIn("skipping seeded admin password login verification", out_sso.lower())
        probes_sso = self.read_jsonl("login-probes.jsonl")
        self.assertEqual(len(probes_sso), 1, "SSO-only mode must skip seeded-login POST")
        self.assertEqual(probes_sso[0]["username"], "admin")
        self.assertTrue((self.root / "install/.stirling-pdf.lock").is_file())

        # Re-audit #4 F5b: Update on existing DB in SSO-only mode also passes
        (self.root / "login-probes.jsonl").unlink(missing_ok=True)
        res_upd = self.run_script("install", AF_PACKAGE_ACTION="update", TEST_VERSION="3.6.1", TEST_AUTH_MODE="sso-only")
        self.assertEqual(res_upd.returncode, 0, res_upd.stdout + res_upd.stderr)
        self.assertEqual(len(self.read_jsonl("login-probes.jsonl")), 1)

        # Re-audit #4 F5c: Unrelated generic HTTP 403 and partial-string 403 still fail closed and roll back
        for mode in ("generic-403", "sso-only-partial"):
            with self.subTest(auth_mode=mode):
                res_403 = self.run_script("install", AF_PACKAGE_ACTION="reinstall", TEST_VERSION="3.6.1", TEST_AUTH_MODE=mode)
                self.assertNotEqual(res_403.returncode, 0, f"HTTP 403 ({mode}) must fail closed")
                self.assertIn("unexpected http 403", (res_403.stdout + res_403.stderr).lower())

    def test_post_seeded_login_listener_change_warns_to_rotate_master_pass(self):
        # Re-audit #4 F7: If MainPID/NRestarts/listener changes during seeded-login POST,
        # roll back and print_warn advising operator to rotate MASTER_PASS.
        res = self.run_script("install", TEST_LISTENER_MODE="hijack-during-seeded")
        self.assertNotEqual(res.returncode, 0, "Process identity change during seeded login must roll back")
        out = res.stdout + res.stderr
        self.assertIn("MASTER_PASS", out)
        self.assertIn("post-seeded-login", out.lower())
        self.assertFalse((self.root / "install/.stirling-pdf.lock").exists())
        self.assertFalse((self.root / "opt/stirling-pdf/.af-version").exists())

    def test_java_root_exec_trust_rejects_writable_or_non_root_binary_and_parents(self):
        # Re-audit #4 F8a: Group/world-writable java binary and java inside a group-writable parent dir
        # are skipped before running `java -version` as root.
        probe_log = self.root / "java-probes.jsonl"

        writable_bin_dir = self.root / "usr/lib/jvm/aaa-25-writable-bin/bin"
        writable_bin = writable_bin_dir / "java"
        make_fake_java_script(writable_bin, "25.0.1", probe_log, mode=0o775)
        (self.root / "usr/lib/jvm/aaa-25-writable-bin").chmod(0o755)
        writable_bin_dir.chmod(0o755)

        writable_parent_root = self.root / "usr/lib/jvm/aab-25-writable-dir"
        writable_parent_bin = writable_parent_root / "bin/java"
        make_fake_java_script(writable_parent_bin, "25.0.1", probe_log, mode=0o755)
        writable_parent_root.chmod(0o775)
        (writable_parent_root / "bin").chmod(0o755)

        # Symlink /usr/bin/java pointing into the writable parent dir must also be rejected (follows symlinks first)
        sys_java = self.root / "usr/bin/java"
        if sys_java.exists() or sys_java.is_symlink():
            sys_java.unlink()
        sys_java.symlink_to(writable_parent_bin)

        # Clean trusted Java 25 runtime
        trusted_j25 = self.root / "usr/lib/jvm/temurin-25-jre-amd64/bin/java"
        make_fake_java_script(trusted_j25, "25.0.2", probe_log, mode=0o755)
        (self.root / "usr/lib/jvm/temurin-25-jre-amd64").chmod(0o755)
        (self.root / "usr/lib/jvm/temurin-25-jre-amd64/bin").chmod(0o755)

        res = self.run_script("install", TEST_VERSION="3.6.1")
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        self.assertEqual(self.read_env_map()["STIRLING_JAVA_BIN"], str(trusted_j25.resolve()))
        probes = self.read_jsonl("java-probes.jsonl")
        probed_paths = {p["path"] for p in probes}
        self.assertIn(str(trusted_j25), probed_paths)
        self.assertNotIn(str(writable_bin), probed_paths, "Group-writable java binary must never be executed")
        self.assertNotIn(str(writable_parent_bin), probed_paths, "Java in group-writable parent dir must never be executed")

        # Re-audit #4 F8b: Verify strict root-owner + non-writable checks under simulated euid == 0
        src = (ROOT / "packages/package/install/installpackage-stirling-pdf").read_text(encoding="utf-8")
        fn_start = src.index("java_bin_safe_for_root_exec() {")
        py_start = src.index("<<'PYEOF'\n", fn_start) + len("<<'PYEOF'\n")
        py_end = src.index("\nPYEOF", py_start)
        py_body = src[py_start:py_end]
        py_body = "\n".join(line for line in py_body.splitlines() if not line.startswith("import "))

        def run_trust_check(target_path, stat_map, real_target=None):
            class _FakeStat:
                def __init__(self, mode, uid):
                    self.st_mode = mode
                    self.st_uid = uid

            class _FakeOs:
                path = type(
                    "_P",
                    (),
                    {"realpath": staticmethod(lambda p: real_target or p)},
                )
                geteuid = staticmethod(lambda: 0)

                @staticmethod
                def stat(p):
                    if p not in stat_map:
                        raise FileNotFoundError(p)
                    return _FakeStat(*stat_map[p])

            rc = 0
            try:
                exec(
                    py_body,
                    {
                        "os": _FakeOs,
                        "pathlib": __import__("pathlib"),
                        "stat": stat,
                        "sys": type("_S", (), {"argv": ["check", target_path], "exit": staticmethod(sys.exit)})(),
                    },
                )  # noqa: S102
            except SystemExit as exc:
                rc = exc.code if isinstance(exc.code, int) else 1
            return rc

        good_chain = {
            "/": (stat.S_IFDIR | 0o755, 0),
            "/usr": (stat.S_IFDIR | 0o755, 0),
            "/usr/lib": (stat.S_IFDIR | 0o755, 0),
            "/usr/lib/jvm": (stat.S_IFDIR | 0o755, 0),
            "/usr/lib/jvm/temurin-25": (stat.S_IFDIR | 0o755, 0),
            "/usr/lib/jvm/temurin-25/bin": (stat.S_IFDIR | 0o755, 0),
            "/usr/lib/jvm/temurin-25/bin/java": (stat.S_IFREG | 0o755, 0),
        }
        self.assertEqual(run_trust_check("/usr/bin/java", good_chain, real_target="/usr/lib/jvm/temurin-25/bin/java"), 0)

        non_root_bin = dict(good_chain)
        non_root_bin["/usr/lib/jvm/temurin-25/bin/java"] = (stat.S_IFREG | 0o755, 1000)
        self.assertNotEqual(run_trust_check("/usr/bin/java", non_root_bin, real_target="/usr/lib/jvm/temurin-25/bin/java"), 0)

        non_root_parent = dict(good_chain)
        non_root_parent["/usr/lib/jvm/temurin-25"] = (stat.S_IFDIR | 0o755, 1000)
        non_root_parent["/usr/lib/jvm/temurin-25/bin"] = (stat.S_IFDIR | 0o755, 0)
        self.assertNotEqual(run_trust_check("/usr/bin/java", non_root_parent, real_target="/usr/lib/jvm/temurin-25/bin/java"), 0)

        sticky_vartmp_chain = {
            "/": (stat.S_IFDIR | 0o755, 0),
            "/var": (stat.S_IFDIR | 0o755, 0),
            "/var/tmp": (stat.S_IFDIR | 0o1777, 0),
            "/var/tmp/java": (stat.S_IFREG | 0o755, 0),
        }
        self.assertNotEqual(run_trust_check("/var/tmp/java", sticky_vartmp_chain), 0, "As root (euid=0), even sticky /var/tmp parent must be rejected")

    def test_default_login_401_account_locked_rejected_via_pipe(self):
        # Re-audit #3 F9: HTTP 401 with 'Account is locked due to too many failed attempts' must NOT count
        # as 'default credentials rejected' — must fail closed and roll back without writing response to disk.
        res = self.run_script("install", TEST_FAILURE="login-default-locked")
        self.assertNotEqual(res.returncode, 0, "Ambiguous 401 (account locked) must fail closed")
        out = res.stdout + res.stderr
        self.assertIn("Account is locked", out)
        self.assertIn("Invalid username or password", out)
        self.assertFalse((self.root / "install/.stirling-pdf.lock").exists())
        self.assertFalse((self.root / "opt/stirling-pdf/.af-version").exists())
        probes = self.read_jsonl("login-probes.jsonl")
        self.assertEqual(len(probes), 1, "Must fail before attempting seeded login")
        self.assertIsNone(probes[0]["out_file"], "Default-login check response body must never be written to disk")

    def test_retained_uninstall_then_install_enforces_external_db_backup_ack(self):
        # Fix #6 F1: /etc/stirling-pdf/.af-last-version persists across default uninstall and enforces
        # AF_STIRLING_EXTERNAL_DB_BACKUP_ACK on subsequent install when version changes or is unknown.
        res0 = self.run_script("install", TEST_VERSION="3.6.0")
        self.assertEqual(res0.returncode, 0, res0.stdout + res0.stderr)
        last_ver_path = self.root / "etc/stirling-pdf/.af-last-version"
        self.assertTrue(last_ver_path.is_file())
        self.assertEqual(last_ver_path.read_text(encoding="utf-8").strip(), "3.6.0")
        self.assertEqual(stat.S_IMODE(last_ver_path.stat().st_mode), 0o644)

        configs_dir = self.root / "var/lib/stirling-pdf/configs"
        for db in configs_dir.glob("stirling-pdf-DB-*"):
            db.unlink()
        (configs_dir / "settings.yml").write_text(
            "system:\n  datasource:\n    enableCustomDatabase: true\n    type: postgresql\n",
            encoding="utf-8",
        )

        # Default uninstall (DELETE_DATA unset): removes /opt/stirling-pdf/.af-version, keeps /etc/stirling-pdf/.af-last-version
        res_rm = self.run_script("remove")
        self.assertEqual(res_rm.returncode, 0, res_rm.stdout + res_rm.stderr)
        self.assertFalse((self.root / "opt/stirling-pdf/.af-version").exists())
        self.assertTrue(last_ver_path.is_file())
        self.assertEqual(last_ver_path.read_text(encoding="utf-8").strip(), "3.6.0")

        # Install of newer version 3.6.1 without ack must be REFUSED before download/APT
        (self.root / "commands.jsonl").unlink(missing_ok=True)
        res_refused = self.run_script("install", AF_PACKAGE_ACTION="install", TEST_VERSION="3.6.1")
        self.assertNotEqual(res_refused.returncode, 0, "Retained-uninstall then newer install on external-db must require ack")
        out_refused = res_refused.stdout + res_refused.stderr
        self.assertIn("3.6.0 -> 3.6.1", out_refused)
        self.assertIn("AF_STIRLING_EXTERNAL_DB_BACKUP_ACK=1", out_refused)
        cmds_refused = self.read_jsonl("commands.jsonl")
        self.assertFalse(any(c["cmd"] == "apt-get" for c in cmds_refused), "Must refuse before APT")
        self.assertFalse(
            any(c["cmd"] == "curl" and c.get("url", "").endswith("/Stirling-PDF-with-login.jar") for c in cmds_refused),
            "Must refuse before JAR download",
        )

        # Install of SAME version 3.6.0 (matches .af-last-version) is allowed without ack
        res_same = self.run_script("install", AF_PACKAGE_ACTION="install", TEST_VERSION="3.6.0")
        self.assertEqual(res_same.returncode, 0, res_same.stdout + res_same.stderr)
        self.assertEqual(last_ver_path.read_text(encoding="utf-8").strip(), "3.6.0")

        # Retained uninstall + missing .af-last-version (unknown previous version): MUST require ack
        res_rm2 = self.run_script("remove")
        self.assertEqual(res_rm2.returncode, 0, res_rm2.stdout + res_rm2.stderr)
        last_ver_path.unlink()
        (self.root / "commands.jsonl").unlink(missing_ok=True)
        res_unk_refused = self.run_script("install", AF_PACKAGE_ACTION="install", TEST_VERSION="3.6.1")
        self.assertNotEqual(res_unk_refused.returncode, 0, "External-db install with unknown previous version must require ack")
        out_unk = res_unk_refused.stdout + res_unk_refused.stderr
        self.assertIn("unknown -> 3.6.1", out_unk)
        self.assertIn("AF_STIRLING_EXTERNAL_DB_BACKUP_ACK=1", out_unk)
        self.assertFalse(any(c["cmd"] == "apt-get" for c in self.read_jsonl("commands.jsonl")))

        # With AF_STIRLING_EXTERNAL_DB_BACKUP_ACK=1, install succeeds and writes .af-last-version (0644)
        res_ack = self.run_script(
            "install",
            AF_PACKAGE_ACTION="install",
            TEST_VERSION="3.6.1",
            AF_STIRLING_EXTERNAL_DB_BACKUP_ACK="1",
        )
        self.assertEqual(res_ack.returncode, 0, res_ack.stdout + res_ack.stderr)
        self.assertEqual(last_ver_path.read_text(encoding="utf-8").strip(), "3.6.1")
        self.assertEqual(stat.S_IMODE(last_ver_path.stat().st_mode), 0o644)

        # Symlink at .af-last-version must be rejected early by validate_config_paths (O_NOFOLLOW safety)
        decoy = self.root / "var/tmp/decoy-last-ver"
        decoy.write_text("3.6.1\n", encoding="utf-8")
        last_ver_path.unlink()
        last_ver_path.symlink_to(decoy)
        res_sym = self.run_script("install", AF_PACKAGE_ACTION="reinstall", TEST_VERSION="3.6.1")
        self.assertNotEqual(res_sym.returncode, 0, "Symlink .af-last-version must be rejected")

    def test_port_listener_detection_tcp6_mapped_wildcards_byte_order_and_fail_closed(self):
        # Fix #6 F3 + F9: stirling_port_has_any_listener decodes tcp/tcp6 with struct.pack("=I") + ipaddress,
        # normalises ::ffff:a.b.c.d in tcp6, catches specific-IP foreign listeners for wildcard binds,
        # avoids x.y.z.127 byte-order false positive, and fails closed when /proc/net/tcp is unreadable.
        hdr = "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n"

        def write_tcp6_foreign(ip_hex_32: str, port: int = 8455, inode: int = 880002):
            self._clear_proc_listeners()
            pdir = self.root / "proc/9999"
            fddir = pdir / "fd"
            fddir.mkdir(parents=True, exist_ok=True)
            (pdir / "stat").write_text(
                "9999 (squatter) S 1 9999 9999 0 -1 0 0 0 0 0 0 0 0 20 0 1 0 100 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 17 0 0 0 0 0 0\n",
                encoding="utf-8",
            )
            fd3 = fddir / "3"
            if fd3.exists() or fd3.is_symlink():
                fd3.unlink()
            fd3.symlink_to(f"socket:[{inode}]")
            line = (
                f"   0: {ip_hex_32}:{port:04X} 00000000000000000000000000000000:0000 0A "
                f"00000000:00000000 00:00000000 00000000  1000        0 {inode} 1 0000000000000000 100 0 0 10 0\n"
            )
            (self.root / "proc/net/tcp6").write_text(hdr + line, encoding="utf-8")

        # (a) Dual-stack JVM IPv4-mapped ::ffff:192.0.2.10 in /proc/net/tcp6 blocks:
        #     - exact bind 192.0.2.10
        #     - wildcard bind 0.0.0.0
        #     - wildcard bind ::
        mapped_192_0_2_10 = "0000000000000000FFFF00000A0200C0"
        for bind_addr in ("192.0.2.10", "0.0.0.0", "::"):
            with self.subTest(bind_addr=bind_addr):
                write_tcp6_foreign(mapped_192_0_2_10, port=8455)
                (self.root / "login-probes.jsonl").unlink(missing_ok=True)
                res = self.run_script("install", AF_BIND_ADDRESS=bind_addr, TEST_VERSION="3.6.1")
                self.assertNotEqual(res.returncode, 0, f"Foreign ::ffff:192.0.2.10 in tcp6 must block {bind_addr}")
                self.assertIn("already in use", (res.stdout + res.stderr).lower())
                self.assertEqual(self.read_jsonl("login-probes.jsonl"), [])

        # (b) Own dual-stack ::ffff:192.0.2.10 listener in /proc/net/tcp6 succeeds cleanly
        self._clear_proc_listeners()
        res_mapped_ok = self.run_script(
            "install",
            AF_BIND_ADDRESS="192.0.2.10",
            TEST_VERSION="3.6.1",
            TEST_LISTENER_TCP6_MAPPED="1",
        )
        self.assertEqual(res_mapped_ok.returncode, 0, res_mapped_ok.stdout + res_mapped_ok.stderr)
        self.assertIn(mapped_192_0_2_10, (self.root / "proc/net/tcp6").read_text(encoding="utf-8"))
        res_rm = self.run_script("remove", DELETE_DATA="true")
        self.assertEqual(res_rm.returncode, 0, res_rm.stdout + res_rm.stderr)
        self._clear_proc_listeners()

        # (c) Non-loopback IP ending in .127 (192.0.0.127 -> 7F0000C0 in /proc/net/tcp) must NOT be misclassified
        #     as loopback 127.x.x.x when starting Stirling-PDF on default 127.0.0.1
        non_loopback_dot127_line = (
            "   0: 7F0000C0:2107 00000000:0000 0A 00000000:00000000 "
            "00:00000000 00000000  1000        0 880003 1 0000000000000000 100 0 0 10 0\n"
        )
        (self.root / "proc/net/tcp").write_text(hdr + non_loopback_dot127_line, encoding="utf-8")
        res_dot127 = self.run_script("install", TEST_VERSION="3.6.1")
        self.assertEqual(res_dot127.returncode, 0, "192.0.0.127 must not be treated as loopback: " + res_dot127.stdout + res_dot127.stderr)
        res_rm2 = self.run_script("remove", DELETE_DATA="true")
        self.assertEqual(res_rm2.returncode, 0, res_rm2.stdout + res_rm2.stderr)

        # (d) Missing / unreadable /proc/net/tcp must fail closed (refuse to start)
        self._clear_proc_listeners()
        (self.root / "proc/net/tcp").unlink()
        (self.root / "login-probes.jsonl").unlink(missing_ok=True)
        res_unreadable = self.run_script("install", TEST_VERSION="3.6.1")
        self.assertNotEqual(res_unreadable.returncode, 0, "Unreadable/missing /proc/net/tcp must fail closed")
        self.assertIn("/proc/net/tcp is unreadable", (res_unreadable.stdout + res_unreadable.stderr).lower())
        self.assertEqual(self.read_jsonl("login-probes.jsonl"), [])
        self.assertFalse((self.root / "install/.stirling-pdf.lock").exists())
        (self.root / "proc/net/tcp").write_text(hdr, encoding="utf-8")

    def test_server_address_hostname_rejected_early_and_wildcard_binds_probe_ipv4_loopback(self):
        # Fix #6 F4: Hostnames in AF_BIND_ADDRESS are rejected early before download/APT
        (self.root / "commands.jsonl").unlink(missing_ok=True)
        res_host = self.run_script("install", AF_BIND_ADDRESS="stirling.example.com")
        self.assertNotEqual(res_host.returncode, 0, "Hostname in AF_BIND_ADDRESS must be rejected early")
        out_host = (res_host.stdout + res_host.stderr).lower()
        self.assertIn("invalid af_bind_address", out_host)
        self.assertIn("ip literal", out_host)
        cmds_host = self.read_jsonl("commands.jsonl")
        self.assertFalse(any(c["cmd"] in ("curl", "apt-get", "systemctl") for c in cmds_host), f"Must fail before download/APT/stop: {cmds_host}")

        # Fix #6 F5: 0.0.0.0 bind succeeds and probes http://127.0.0.1:8455/...
        (self.root / "commands.jsonl").unlink(missing_ok=True)
        res_v4wild = self.run_script("install", AF_BIND_ADDRESS="0.0.0.0", TEST_VERSION="3.6.1")
        self.assertEqual(res_v4wild.returncode, 0, res_v4wild.stdout + res_v4wild.stderr)
        self.assertEqual(self.read_env_map()["SERVER_ADDRESS"], "0.0.0.0")
        v4_urls = [c.get("url", "") for c in self.read_jsonl("commands.jsonl") if c["cmd"] == "curl"]
        self.assertIn("http://127.0.0.1:8455/api/v1/info/status", v4_urls)
        self.assertIn("http://127.0.0.1:8455/api/v1/auth/login", v4_urls)
        self._clear_proc_listeners()

        # Fix #6 F5: :: bind succeeds (listener in /proc/net/tcp6) and probes http://127.0.0.1:8455/... (NOT [::1])
        (self.root / "commands.jsonl").unlink(missing_ok=True)
        res_v6wild = self.run_script("install", AF_PACKAGE_ACTION="reinstall", AF_BIND_ADDRESS="::", TEST_VERSION="3.6.1")
        self.assertEqual(res_v6wild.returncode, 0, res_v6wild.stdout + res_v6wild.stderr)
        self.assertEqual(self.read_env_map()["SERVER_ADDRESS"], "::")
        self.assertIn("00000000000000000000000000000000:2107", (self.root / "proc/net/tcp6").read_text(encoding="utf-8"))
        v6_urls = [c.get("url", "") for c in self.read_jsonl("commands.jsonl") if c["cmd"] == "curl"]
        self.assertIn("http://127.0.0.1:8455/api/v1/info/status", v6_urls)
        self.assertIn("http://127.0.0.1:8455/api/v1/auth/login", v6_urls)
        self.assertFalse(any("[::1]" in u for u in v6_urls), f":: bind must probe 127.0.0.1, not [::1]: {v6_urls}")

        # Fix #6 F4: Retained hostname in SERVER_ADDRESS inside stirling-pdf.env is rejected early BEFORE stop/download
        env_file = self.root / "etc/stirling-pdf/stirling-pdf.env"
        env_file.write_text(
            env_file.read_text(encoding="utf-8").replace("SERVER_ADDRESS=::", "SERVER_ADDRESS=myhost.local"),
            encoding="utf-8",
        )
        (self.root / "commands.jsonl").unlink(missing_ok=True)
        res_ret_host = self.run_script("install", AF_PACKAGE_ACTION="update", TEST_VERSION="3.6.1")
        self.assertNotEqual(res_ret_host.returncode, 0, "Retained hostname SERVER_ADDRESS must be rejected early")
        out_ret = (res_ret_host.stdout + res_ret_host.stderr).lower()
        self.assertIn("server_address", out_ret)
        self.assertIn("ip literal", out_ret)
        cmds_ret = self.read_jsonl("commands.jsonl")
        self.assertFalse(any(c["cmd"] in ("curl", "apt-get", "systemctl") for c in cmds_ret), f"Must reject before download/stop: {cmds_ret}")

        # Passing an explicit valid AF_BIND_ADDRESS recovers from a retained hostname in stirling-pdf.env
        res_recover = self.run_script("install", AF_PACKAGE_ACTION="reinstall", AF_BIND_ADDRESS="127.0.0.1", TEST_VERSION="3.6.1")
        self.assertEqual(res_recover.returncode, 0, res_recover.stdout + res_recover.stderr)
        self.assertEqual(self.read_env_map()["SERVER_ADDRESS"], "127.0.0.1")

    def test_unit_sets_utf8_locale_and_accepts_non_ascii_password(self):
        # Fix #6 F8: Unit specifies Environment=LANG=C.UTF-8 before EnvironmentFile,
        # and a valid non-ASCII UTF-8 password (<= 72 UTF-8 bytes) seeds and logs in cleanly.
        utf8_pass = "Pässwörd€2026!"
        self.assertLessEqual(len(utf8_pass.encode("utf-8")), 72)
        res = self.run_script("install", MASTER_USER="alice", MASTER_PASS=utf8_pass, TEST_VERSION="3.6.1")
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        unit_text = (self.root / "etc/systemd/system/af-stirling-pdf.service").read_text(encoding="utf-8")
        self.assertIn("Environment=LANG=C.UTF-8", unit_text)
        self.assertLess(
            unit_text.index("Environment=LANG=C.UTF-8"),
            unit_text.index("EnvironmentFile="),
            "Environment=LANG=C.UTF-8 should precede EnvironmentFile= so operator overrides still work",
        )
        probes = self.read_jsonl("login-probes.jsonl")
        self.assertEqual(len(probes), 2)
        self.assertEqual(probes[1]["username"], "alice")
        self.assertEqual(probes[1]["password_sha256"], hashlib.sha256(utf8_pass.encode("utf-8")).hexdigest())

    def test_default_paths_are_rewritable_without_env_overrides(self):
        # Default paths must be assigned to plain variables before parameter expansion so
        # path-rewriting fixtures (like InstallerFixture.rewrite) isolate them instead of
        # falling through :-/abs/path to host paths.
        install_src = (ROOT / "packages/package/install/installpackage-stirling-pdf").read_text(encoding="utf-8")
        remove_src = (ROOT / "packages/package/remove/removepackage-stirling-pdf").read_text(encoding="utf-8")
        for forbidden in (
            ":-/var/lib/aetherflow",
            ":-/var/log/aetherflow",
            ":-/var/tmp",
            ":-/usr/bin/java",
            ":-/usr/lib/jvm",
            ":-/usr/share/tesseract-ocr",
            ":-/install",
        ):
            self.assertNotIn(forbidden, install_src)
            self.assertNotIn(forbidden, remove_src)


class StirlingPdfCatalogLifecycleContract(unittest.TestCase):
    assert_catalog_package_lifecycle = matrix.CatalogLifecycleMatrix.assert_catalog_package_lifecycle
    verify_active_state = matrix.CatalogLifecycleMatrix.verify_active_state
    verify_version_receipts_removed = matrix.CatalogLifecycleMatrix.verify_version_receipts_removed

    def test_catalog_lifecycle_contract(self):
        self.assert_catalog_package_lifecycle("stirling-pdf")


if __name__ == "__main__":
    unittest.main()
