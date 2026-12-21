#!/usr/bin/env python3
"""Isolated lifecycle, checksum, Java selection, admin claim, retention, and rollback tests for Komga."""
import hashlib
import ipaddress
import json
import os
from pathlib import Path
import shutil
import socket
import struct
import subprocess
import sys
import tempfile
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
import socket
import struct
import sys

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
    rec = {"cmd": command, "args": args}
    if extra:
        rec.update(extra)
    with (root / "commands.jsonl").open("a", encoding="utf-8") as fh:
        fh.write(json.dumps(rec) + "\n")

def env_flag(name, default=""):
    return os.environ.get(name, default)

def unescape_curl_quoted(raw):
    out = []
    idx = 0
    n = len(raw)
    mapping = {"\\": "\\", '"': '"', "t": "\t", "n": "\n", "r": "\r", "v": "\v"}
    while idx < n:
        ch = raw[idx]
        if ch == "\\" and idx + 1 < n:
            nxt = raw[idx + 1]
            out.append(mapping.get(nxt, nxt))
            idx += 2
        else:
            out.append(ch)
            idx += 1
    return "".join(out)

def parse_curl_stdin_config(stdin_data):
    headers = {}
    user_cred = None
    for raw_line in stdin_data.splitlines():
        line = raw_line.strip()
        if line.startswith('header = "') and line.endswith('"'):
            inner = unescape_curl_quoted(line[len('header = "'):-1])
            if ":" in inner:
                k, v = inner.split(":", 1)
                headers[k.strip()] = v.lstrip(" ")
        elif line.startswith('user = "') and line.endswith('"'):
            user_cred = unescape_curl_quoted(line[len('user = "'):-1])
    return headers, user_cred

TCP_HEADER = "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n"

def read_komga_env_listener():
    port = 8450
    addr = "127.0.0.1"
    env_file = root / "etc/komga/komga.env"
    if env_file.is_file():
        for raw_line in env_file.read_text(encoding="utf-8", errors="replace").splitlines():
            s = raw_line.strip()
            if not s or s.startswith("#") or "=" not in s:
                continue
            if s.startswith("export "):
                s = s[7:].strip()
                if "=" not in s:
                    continue
            k, v = s.split("=", 1)
            k = k.strip()
            v = v.strip().strip("'\"")
            if k == "SERVER_PORT" and v.isdigit():
                port = int(v)
            elif k == "SERVER_ADDRESS" and v:
                addr = v
    return port, addr

def ip_to_proc_hex(addr_str):
    clean = (addr_str or "127.0.0.1").strip().strip("[]")
    if clean in ("", "*"):
        clean = "0.0.0.0"
    elif clean.lower() == "localhost":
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
        f"{pid} ({comm}) S {ppid} {pid} {pid} 0 -1 4194304 0 0 0 0 0 0 0 0 20 0 1 0 100 0 0 18446744073709551615 0 0 0 0 0 0 0 0 0 0 0 0 17 0 0 0 0 0 0\n",
        encoding="utf-8",
    )
    return fd_dir

def sync_fake_proc():
    proc_root = Path(os.environ.get("AF_PROC_ROOT") or str(root / "proc"))
    net_dir = proc_root / "net"
    net_dir.mkdir(parents=True, exist_ok=True)
    for entry in list(proc_root.iterdir()):
        if entry.name.isdigit() and entry.is_dir():
            shutil.rmtree(entry, ignore_errors=True)

    state = load_state()
    listeners = list(state.get("foreign_listeners", []))
    is_up = (root / ".service-running").exists()
    komga_port, komga_addr = read_komga_env_listener()
    failure = env_flag("TEST_FAILURE", "")
    listener_in_child = env_flag("TEST_LISTENER_IN_CHILD", "") == "1"
    own_pid = 4322 if listener_in_child else 4321
    own_ppid = 4321 if listener_in_child else 1
    extra_procs = []
    if is_up and listener_in_child:
        extra_procs.append((4321, 1, "komga"))

    if is_up:
        if failure == "foreign-after-start":
            if not any(int(item["port"]) == komga_port and item.get("addr") == komga_addr for item in listeners):
                listeners.append({
                    "pid": 9999,
                    "ppid": 1,
                    "comm": "python3",
                    "uid": 1000,
                    "addr": komga_addr,
                    "port": komga_port,
                    "inode": 99991,
                })
        elif failure in ("dual-listener-after-start", "foreign-wildcard-after-start"):
            listeners.append({
                "pid": own_pid,
                "ppid": own_ppid,
                "comm": "java",
                "uid": 999,
                "addr": komga_addr,
                "port": komga_port,
                "inode": 54321,
            })
            squat_addr = "0.0.0.0" if failure == "foreign-wildcard-after-start" else "::1"
            listeners.append({
                "pid": 9999,
                "ppid": 1,
                "comm": "python3",
                "uid": 1000,
                "addr": squat_addr,
                "port": komga_port,
                "inode": 99991,
            })
        elif not state.get("komga_listener_lost", False) and not any(
            int(item["port"]) == komga_port and item.get("addr") == komga_addr for item in listeners
        ):
            listeners.append({
                "pid": own_pid,
                "ppid": own_ppid,
                "comm": "java",
                "uid": 999,
                "addr": komga_addr,
                "port": komga_port,
                "inode": 54321,
            })

    tcp_lines = [TCP_HEADER]
    tcp6_lines = [TCP_HEADER]
    fd_counters = {}
    for ep_pid, ep_ppid, ep_comm in extra_procs:
        _write_proc_stat(proc_root, ep_pid, ep_ppid, ep_comm)
    for idx, item in enumerate(listeners):
        table, ip_hex = ip_to_proc_hex(item.get("addr", "127.0.0.1"))
        port = int(item["port"])
        uid = int(item.get("uid", 1000))
        inode = int(item["inode"])
        pid = int(item["pid"])
        ppid = int(item.get("ppid", 1))
        comm = str(item.get("comm", "proc"))
        rem_hex = "00000000:0000" if table == "tcp" else "00000000000000000000000000000000:0000"
        row = (
            f"   {idx}: {ip_hex}:{port:04X} {rem_hex} 0A 00000000:00000000 "
            f"00:00000000 00000000 {uid:>5}        0 {inode} 1 0000000000000000 100 0 0 10 0\n"
        )
        if table == "tcp":
            tcp_lines.append(row)
        else:
            tcp6_lines.append(row)
        fd_dir = _write_proc_stat(proc_root, pid, ppid, comm)
        fd_num = fd_counters.get(pid, 3)
        fd_counters[pid] = fd_num + 1
        sock_link = fd_dir / str(fd_num)
        if sock_link.is_symlink() or sock_link.exists():
            sock_link.unlink()
        sock_link.symlink_to(f"socket:[{inode}]")

    (net_dir / "tcp").write_text("".join(tcp_lines), encoding="utf-8")
    (net_dir / "tcp6").write_text("".join(tcp6_lines), encoding="utf-8")

def trigger_foreign_takeover():
    state = load_state()
    komga_port, komga_addr = read_komga_env_listener()
    state["komga_listener_lost"] = True
    foreign = list(state.get("foreign_listeners", []))
    if not any(int(item["port"]) == komga_port for item in foreign):
        foreign.append({
            "pid": 9999,
            "ppid": 1,
            "comm": "python3",
            "uid": 1000,
            "addr": komga_addr,
            "port": komga_port,
            "inode": 99991,
        })
    state["foreign_listeners"] = foreign
    save_state(state)
    sync_fake_proc()

if command in ("chown", "chmod_noop"):
    log_cmd()
    sys.exit(0)

if command == "id":
    log_cmd()
    if args == ["-u"]:
        print("0")
        sys.exit(0)
    if args == ["-u", "komga"]:
        state = load_state()
        if state.get("user_komga"):
            print("999")
            sys.exit(0)
        sys.exit(1)
    sys.exit(0)

if command == "useradd":
    log_cmd()
    state = load_state()
    state["user_komga"] = True
    state["group_komga"] = True
    save_state(state)
    sys.exit(0)

if command == "getent":
    log_cmd()
    state = load_state()
    if len(args) >= 2 and args[1] == "komga":
        if args[0] == "passwd" and state.get("user_komga"):
            print("komga:x:999:999::/var/lib/komga:/usr/sbin/nologin")
            sys.exit(0)
        if args[0] == "group" and state.get("group_komga"):
            print("komga:x:999:")
            sys.exit(0)
        sys.exit(2)
    sys.exit(2)

if command in ("userdel", "groupdel"):
    log_cmd()
    state = load_state()
    if command == "userdel" and args and args[-1] == "komga":
        state["user_komga"] = False
        state["purged_user"] = True
        save_state(state)
    elif command == "groupdel" and args and args[-1] == "komga":
        state["group_komga"] = False
        state["purged_group"] = True
        save_state(state)
    sys.exit(0)

if command == "apt-cache":
    log_cmd({"lc_all": os.environ.get("LC_ALL", "")})
    avail_raw = env_flag("TEST_APT_JRE_AVAILABLE", "openjdk-21-jre-headless,openjdk-17-jre-headless,default-jre-headless")
    avail = {x.strip() for x in avail_raw.split(",") if x.strip()}
    if len(args) >= 2 and args[0] == "policy":
        pkg = args[1]
        if pkg in avail:
            print(f"{pkg}:\n  Installed: (none)\n  Candidate: 1.0-mock\n")
        else:
            print(f"{pkg}:\n  Installed: (none)\n  Candidate: (none)\n")
        sys.exit(0)
    if len(args) >= 2 and args[0] == "depends":
        pkg = args[1]
        if pkg == "default-jre-headless":
            dep_pkg = env_flag("TEST_DEFAULT_JRE_DEPENDS", "openjdk-11-jre-headless")
            print(f"default-jre-headless\n  Depends: {dep_pkg}\n  Depends: java-common\n")
        sys.exit(0)
    sys.exit(0)

if command == "apt-get":
    log_cmd()
    state = load_state()
    if "install" in args:
        for pkg in ("openjdk-21-jre-headless", "openjdk-17-jre-headless", "default-jre-headless"):
            if pkg in args:
                state["installed_jre_pkg"] = pkg
                ver_map = {
                    "openjdk-21-jre-headless": env_flag("TEST_INSTALLED_JRE21_VERSION", "21.0.6"),
                    "openjdk-17-jre-headless": env_flag("TEST_INSTALLED_JRE17_VERSION", "17.0.14"),
                    "default-jre-headless": env_flag("TEST_INSTALLED_DEFAULT_JRE_VERSION", "11.0.22"),
                }
                state["java_version"] = ver_map[pkg]
                save_state(state)
    sys.exit(0)

if command == "java":
    log_cmd({"java_tool_options": os.environ.get("JAVA_TOOL_OPTIONS", "")})
    state = load_state()
    java_ver = state.get("java_version") or env_flag("TEST_PREINSTALLED_JAVA_VERSION", "")
    if not java_ver:
        sys.exit(127)
    if "-version" in args:
        sys.stderr.write(f'openjdk version "{java_ver}" 2026-01-20\nOpenJDK Runtime Environment\n')
        sys.exit(0)
    sys.exit(0)

if command == "systemctl":
    log_cmd()
    running = root / ".service-running"
    enabled = root / ".service-enabled"
    sub = args[0] if args else ""
    if sub == "daemon-reload":
        sys.exit(0)
    if sub == "reset-failed":
        sys.exit(0)
    if sub == "enable":
        enabled.touch()
        if "--now" in args:
            running.touch()
            sync_fake_proc()
        sys.exit(0)
    if sub == "disable":
        enabled.unlink(missing_ok=True)
        sys.exit(0)
    if sub == "stop":
        running.unlink(missing_ok=True)
        sync_fake_proc()
        sys.exit(0)
    if sub in ("start", "restart"):
        if env_flag("TEST_FAILURE") == "restart":
            sys.exit(1)
        state = load_state()
        state["health_probe_count"] = 0
        save_state(state)
        running.touch()
        sync_fake_proc()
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
        unit_file = root / "etc/systemd/system/af-komga.service"
        load_state_str = "loaded" if unit_file.exists() else "not-found"
        print(f"LoadState={load_state_str}")
        print(f"ActiveState={'active' if is_up else 'inactive'}")
        print(f"MainPID={4321 if is_up else 0}")
        print("ControlGroup=")
        print(f"UnitFileState={'enabled' if is_en else 'disabled'}")
        sys.exit(0)
    sys.exit(0)

if command == "curl":
    stdin_data = ""
    if ("-K" in args and "-" in args) or "-K-" in args or "--config=-" in args:
        stdin_data = sys.stdin.read()
    url = ""
    out_file = None
    write_out = None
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
        if a in ("-K", "--config", "-H", "--header", "--connect-timeout", "--max-time", "--retry", "--proto", "--proto-redir", "--noproxy", "--max-filesize"):
            i += 2
            continue
        if a.startswith("http://") or a.startswith("https://"):
            url = a
        i += 1

    stdin_headers, stdin_user = parse_curl_stdin_config(stdin_data)
    known_secrets = [s for s in (env_flag("MASTER_PASS"), env_flag("AF_CONFIG_PASS")) if s]
    stdin_has_password = bool(
        stdin_headers.get("X-Komga-Password")
        or stdin_user
        or any(secret in stdin_data for secret in known_secrets)
    )
    argv_has_password = any(
        secret in a for secret in known_secrets for a in args
    ) or any("X-Komga-Password" in a for a in args)
    log_cmd({
        "url": url,
        "method": method,
        "used_stdin_config": bool(stdin_data),
        "stdin_header_names": sorted(stdin_headers.keys()),
        "stdin_has_user": bool(stdin_user),
        "stdin_has_password": stdin_has_password,
        "argv_has_password": argv_has_password,
    })

    default_version = env_flag("TEST_VERSION", "1.30.3")
    failure = env_flag("TEST_FAILURE", "")

    def fixture_for_version(ver):
        if failure == "non-zip-jar":
            p = root / "fixtures/non-zip.jar"
        else:
            p = root / f"fixtures/komga-{ver}.jar"
        sha = hashlib.sha256(p.read_bytes()).hexdigest() if p.exists() else "0" * 64
        return p, sha

    # 1. github_latest_tag redirect probe
    if url == "https://github.com/gotson/komga/releases/latest":
        if write_out == "%{url_effective}":
            sys.stdout.write(f"https://github.com/gotson/komga/releases/tag/{default_version}")
        sys.exit(0)

    # 2. GitHub API release metadata
    if url.startswith("https://api.github.com/repos/gotson/komga/releases/"):
        m_tag = re.search(r"/releases/tags/([^/?#]+)$", url)
        ver = m_tag.group(1) if m_tag else default_version
        _, jar_sha = fixture_for_version(ver)
        if failure == "garbage-api":
            sys.stdout.write("not-valid-json-body-200")
            sys.exit(0)
        if failure == "non-dict-api":
            sys.stdout.write('["unexpected", "list"]')
            sys.exit(0)
        if failure == "no-checksum":
            payload = {
                "tag_name": ver,
                "assets": [
                    {
                        "name": f"komga-{ver}.jar",
                        "browser_download_url": f"https://github.com/gotson/komga/releases/download/{ver}/komga-{ver}.jar",
                    }
                ],
            }
            sys.stdout.write(json.dumps(payload))
            sys.exit(0)
        if failure == "api-unavailable":
            sys.exit(22)
        api_digest = "sha256:" + ("f" * 64 if failure == "checksum-disagree" else jar_sha)
        payload = {
            "tag_name": ver,
            "assets": [
                {
                    "name": f"komga-{ver}.jar",
                    "digest": api_digest,
                    "browser_download_url": f"https://github.com/gotson/komga/releases/download/{ver}/komga-{ver}.jar",
                },
                {
                    "name": "checksums_sha256.txt",
                    "browser_download_url": f"https://github.com/gotson/komga/releases/download/{ver}/checksums_sha256.txt",
                },
            ],
        }
        sys.stdout.write(json.dumps(payload))
        sys.exit(0)

    # 3. Upstream checksums_sha256.txt
    if url.endswith("/checksums_sha256.txt"):
        m_ver = re.search(r"/releases/download/([^/]+)/checksums_sha256\.txt$", url)
        ver = m_ver.group(1) if m_ver else default_version
        _, jar_sha = fixture_for_version(ver)
        if failure in ("no-checksum", "manifest-missing"):
            sys.exit(22)
        manifest_sha = ("a" * 64) if failure == "checksum-mismatch" else jar_sha
        content = f"{manifest_sha}  komga-{ver}.jar\n"
        if out_file:
            Path(out_file).write_text(content, encoding="utf-8")
        else:
            sys.stdout.write(content)
        sys.exit(0)

    # 4. JAR download
    if url.endswith(".jar"):
        m_ver = re.search(r"/komga-([^/]+)\.jar$", url)
        ver = m_ver.group(1) if m_ver else default_version
        jar_path, _ = fixture_for_version(ver)
        if not jar_path.exists():
            sys.exit(22)
        if out_file:
            shutil.copyfile(jar_path, out_file)
        sys.exit(0)

    # 5. Readiness endpoint (/actuator/health)
    if "/actuator/health" in url:
        if failure == "readiness":
            if env_flag("TEST_MUTATE_DB_ON_FAILED_START") == "1":
                db_dir = root / "var/lib/komga"
                if db_dir.is_dir():
                    (db_dir / "database.sqlite").write_bytes(b"corrupted-by-failed-migration")
                    (db_dir / "database.sqlite-wal").write_bytes(b"corrupted-wal-bytes")
                    (db_dir / "database.sqlite-shm").write_bytes(b"corrupted-shm-bytes")
            sys.exit(7)
        if not (root / ".service-running").exists():
            sys.exit(7)
        state = load_state()
        state["health_probe_count"] = int(state.get("health_probe_count", 0)) + 1
        save_state(state)
        if failure == "foreign-before-lock" and state["health_probe_count"] >= 2:
            trigger_foreign_takeover()
        body = '{"status":"UP"}'
        if out_file and out_file != "/dev/null":
            Path(out_file).write_text(body, encoding="utf-8")
        elif out_file != "/dev/null":
            sys.stdout.write(body)
        if write_out == "%{http_code}":
            sys.stdout.write("200")
        sys.exit(0)

    # 6. Komga claim endpoint (/api/v1/claim)
    if "/api/v1/claim" in url:
        state = load_state()
        if method == "GET":
            claimed = bool(state.get("claimed", False) or env_flag("TEST_ALREADY_CLAIMED") == "1")
            if failure == "foreign-before-claim-post":
                trigger_foreign_takeover()
            sys.stdout.write(json.dumps({"isClaimed": claimed}))
            sys.exit(0)
        if method == "POST":
            headers, _ = parse_curl_stdin_config(stdin_data)
            email = headers.get("X-Komga-Email", "")
            pw = headers.get("X-Komga-Password", "")
            claims_log = root / "claims.jsonl"
            with claims_log.open("a", encoding="utf-8") as fh:
                fh.write(json.dumps({
                    "url": url,
                    "email": email,
                    "password_present": bool(pw),
                    "password_len": len(pw),
                    "password_sha256": hashlib.sha256(pw.encode("utf-8")).hexdigest() if pw else "",
                    "argv_has_secret": any("X-Komga-Password" in a for a in args),
                }) + "\n")
            if failure == "claim-fail":
                if out_file:
                    Path(out_file).write_text('{"error":"internal error"}', encoding="utf-8")
                if write_out == "%{http_code}":
                    sys.stdout.write("500")
                sys.exit(0)
            if state.get("claimed") or env_flag("TEST_ALREADY_CLAIMED") == "1" or failure == "claim-race-400":
                if out_file:
                    Path(out_file).write_text('{"message":"This server has already been claimed"}', encoding="utf-8")
                if write_out == "%{http_code}":
                    sys.stdout.write("400")
                sys.exit(0)
            state["claimed"] = True
            state["claimed_email"] = email
            state["claimed_creds_sha256"] = hashlib.sha256(f"{email}:{pw}".encode("utf-8")).hexdigest()
            save_state(state)
            if failure == "foreign-before-verify-me":
                trigger_foreign_takeover()
            if out_file:
                Path(out_file).write_text(json.dumps({"id": "1", "email": email}), encoding="utf-8")
            if write_out == "%{http_code}":
                sys.stdout.write("200")
            sys.exit(0)

    # 7. Komga ownership verification endpoint (/api/v2/users/me)
    if "/api/v2/users/me" in url:
        state = load_state()
        _, user_cred = parse_curl_stdin_config(stdin_data)
        expected_hash = state.get("claimed_creds_sha256", "")
        actual_hash = hashlib.sha256(user_cred.encode("utf-8")).hexdigest() if user_cred else ""
        matched = bool(expected_hash and actual_hash == expected_hash)
        verify_log = root / "verify_me.jsonl"
        with verify_log.open("a", encoding="utf-8") as fh:
            fh.write(json.dumps({
                "url": url,
                "used_stdin_config": bool(stdin_data),
                "argv_has_secret": any(a in ("-u", "--user") for a in args),
                "creds_matched": matched,
            }) + "\n")
        if failure == "verify-me-fail" or not matched:
            if out_file:
                Path(out_file).write_text('{"error":"Unauthorized"}', encoding="utf-8")
            if write_out == "%{http_code}":
                sys.stdout.write("401")
            sys.exit(0)
        if out_file:
            Path(out_file).write_text(
                json.dumps({"id": "1", "email": state.get("claimed_email", ""), "roles": ["ADMIN", "USER"]}),
                encoding="utf-8",
            )
        if write_out == "%{http_code}":
            sys.stdout.write("200")
        sys.exit(0)

    # Fallback: fail closed on any unexpected URL so tests never hit real network
    sys.stderr.write(f"Unexpected mock curl URL: {url}\n")
    sys.exit(22)

raise RuntimeError(f"Unexpected mocked command: {command} {args}")
'''


def build_fake_jar(path: Path, version: str):
    path.parent.mkdir(parents=True, exist_ok=True)
    with zipfile.ZipFile(path, "w") as zf:
        zf.writestr("META-INF/MANIFEST.MF", f"Manifest-Version: 1.0\nImplementation-Version: {version}\n")
        zf.writestr("BOOT-INF/classes/application.yml", f"application.version: {version}\n")


def make_fake_java_script(path: Path, version: str, mode: int = 0o755):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(
        f'#!/bin/sh\necho \'openjdk version "{version}" 2026-01-20\' >&2\nexit 0\n',
        encoding="utf-8",
    )
    path.chmod(mode)


@unittest.skipUnless(os.name == "posix" and shutil.which("bash"), "Requires Linux Bash")
class KomgaInstallerTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory(dir="/var/tmp", prefix="af-komga-test-")
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)
        # Allow the installer's real POSIX traversal check (java_bin_accessible_by_app_user)
        # to traverse into the isolated fixture root without any test-only bypass.
        self.root.chmod(0o755)
        for rel in (
            "mock-bin",
            "install",
            "opt",
            "etc/systemd/system",
            "var/lib",
            "var/log/aetherflow",
            "var/backups",
            "var/tmp",
            "usr/bin",
            "usr/lib/jvm",
            "fixtures",
        ):
            d = self.root / rel
            d.mkdir(parents=True, exist_ok=True)
        for d in (self.root / "mock-bin", self.root / "usr", self.root / "usr/bin", self.root / "usr/lib", self.root / "usr/lib/jvm"):
            d.chmod(0o755)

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
        rendered_mock = MOCK_COMMAND.replace("__TEST_ROOT__", str(self.root))
        for cmd in (
            "apt-get",
            "apt-cache",
            "chown",
            "curl",
            "getent",
            "groupdel",
            "id",
            "java",
            "systemctl",
            "useradd",
            "userdel",
        ):
            p = self.root / "mock-bin" / cmd
            p.write_text(rendered_mock, encoding="utf-8")
            p.chmod(0o755)

        # Build valid fixture JARs for multiple versions plus a non-ZIP fixture
        build_fake_jar(self.root / "fixtures/komga-1.29.2.jar", "1.29.2")
        build_fake_jar(self.root / "fixtures/komga-1.30.2.jar", "1.30.2")
        build_fake_jar(self.root / "fixtures/komga-1.30.3.jar", "1.30.3")
        (self.root / "fixtures/non-zip.jar").write_bytes(b"THIS_IS_NOT_A_VALID_JAR_OR_ZIP_ARCHIVE\n" * 8)

        # Initialize an empty hermetic fake /proc tree for af_listener_owned_by_unit
        self.proc_root = self.root / "proc"
        (self.proc_root / "net").mkdir(parents=True, exist_ok=True)
        tcp_header = "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n"
        (self.proc_root / "net/tcp").write_text(tcp_header, encoding="utf-8")
        (self.proc_root / "net/tcp6").write_text(tcp_header, encoding="utf-8")

        allowlisted_env = {
            k: os.environ[k]
            for k in ("HOME", "LANG", "LC_ALL", "TMPDIR")
            if k in os.environ
        }
        self.base_env = {
            **allowlisted_env,
            "PATH": f"{self.root}/mock-bin:{os.environ.get('PATH', '/usr/bin:/bin')}",
            "TEST_ROOT": str(self.root),
            "AF_PROC_ROOT": str(self.proc_root),
            "LOCK_DIR": str(self.root / "install"),
            "AF_JOB_SCRATCH_ROOT": str(self.root / "var/tmp"),
            "AF_RECOVERY_ROOT": str(self.root / "var/backups/aetherflow-recovery"),
            "AF_CERTBOT_SYNC_BIN": str(self.root / "usr/local/bin/af-certbot-sync"),
            "AF_KOMGA_SYSTEM_JAVA_BIN": str(self.root / "usr/bin/java"),
            "AF_KOMGA_JVM_DIR": str(self.root / "usr/lib/jvm"),
            "AF_READINESS_ATTEMPTS": "2",
            "AETHERFLOW_SKIP_ENV_FILES": "1",
            "MASTER_USER": "alice",
            "MASTER_PASS": "Sup3rS3cretKomgaPass!",
        }

    def run_script(self, kind="install", **env_overrides):
        src_path = ROOT / f"packages/package/{kind}/{kind}package-komga"
        rebased = replace_paths_once(src_path.read_text(encoding="utf-8"), self.script_path_replacements)
        dst_dir = self.root / f"packages/package/{kind}"
        dst_dir.mkdir(parents=True, exist_ok=True)
        dst_script = dst_dir / f"{kind}package-komga"
        dst_script.write_text(rebased, encoding="utf-8")
        dst_script.chmod(0o755)
        env = {**self.base_env}
        for k, v in env_overrides.items():
            if v is None:
                env.pop(k, None)
            else:
                env[k] = v
        return subprocess.run(
            ["bash", str(dst_script)],
            env=env,
            capture_output=True,
            text=True,
            timeout=90,
        )

    def read_env_map(self):
        env_file = self.root / "etc/komga/komga.env"
        out = {}
        for line in env_file.read_text(encoding="utf-8").splitlines():
            s = line.strip()
            if not s or s.startswith("#") or "=" not in s:
                continue
            k, v = s.split("=", 1)
            out[k.strip()] = v.strip()
        return out

    def read_claims(self):
        p = self.root / "claims.jsonl"
        if not p.exists():
            return []
        return [json.loads(line) for line in p.read_text(encoding="utf-8").splitlines() if line.strip()]

    def read_verify_me(self):
        p = self.root / "verify_me.jsonl"
        if not p.exists():
            return []
        return [json.loads(line) for line in p.read_text(encoding="utf-8").splitlines() if line.strip()]

    def read_commands(self):
        p = self.root / "commands.jsonl"
        if not p.exists():
            return []
        return [json.loads(line) for line in p.read_text(encoding="utf-8").splitlines() if line.strip()]

    def test_fresh_install_defaults_config_unit_checksum_and_claim(self):
        res = self.run_script("install", TEST_VERSION="1.30.3")
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)

        # Progress milestones emitted
        self.assertIn("[PROGRESS:10]", res.stdout)
        self.assertIn("[PROGRESS:100]", res.stdout)

        # Lock and version receipt written
        self.assertTrue((self.root / "install/.komga.lock").is_file())
        self.assertEqual((self.root / "opt/komga/.af-version").read_text().strip(), "1.30.3")
        self.assertTrue(zipfile.is_zipfile(self.root / "opt/komga/komga.jar"))
        self.assertTrue((self.root / "opt/komga/komga").stat().st_mode & 0o111)
        self.assertEqual((self.root / "opt").stat().st_mode & 0o777, 0o755)

        # Permissions tightened: /etc/komga 0700, komga.env 0600, application.yml 0600
        self.assertEqual((self.root / "etc/komga").stat().st_mode & 0o777, 0o700)
        env_path = self.root / "etc/komga/komga.env"
        self.assertEqual(env_path.stat().st_mode & 0o777, 0o600)
        app_yml_path = self.root / "var/lib/komga/application.yml"
        self.assertEqual(app_yml_path.stat().st_mode & 0o777, 0o600)

        env_map = self.read_env_map()
        self.assertEqual(env_map["SERVER_PORT"], "8450")
        self.assertEqual(env_map["SERVER_ADDRESS"], "127.0.0.1")
        self.assertEqual(env_map["KOMGA_CONFIGDIR"], str(self.root / "var/lib/komga"))
        self.assertEqual(env_map["SERVER_FORWARD_HEADERS_STRATEGY"], "framework")
        self.assertEqual(env_map["KOMGA_JAVA_OPTS"], "-Djava.awt.headless=true -Xmx1g")
        self.assertNotIn("JAVA_TOOL_OPTIONS", env_map)

        # Launcher passes KOMGA_JAVA_OPTS as JVM arguments
        launcher_path = self.root / "opt/komga/komga"
        launcher_text = launcher_path.read_text(encoding="utf-8")
        self.assertIn("KOMGA_JAVA_OPTS", launcher_text)
        # Execute the generated launcher against a fake java and check the exact argv.
        fake_java = self.root / "fake-java"
        fake_java.write_text('#!/bin/sh\nfor a in "$@"; do printf "<%s>\\n" "$a"; done\n', encoding="utf-8")
        fake_java.chmod(0o755)
        launched = subprocess.run(
            ["/bin/bash", str(launcher_path), "--extra arg"],
            env={
                "PATH": "/usr/bin:/bin",
                "KOMGA_JAVA_BIN": str(fake_java),
                "KOMGA_JAVA_OPTS": env_map["KOMGA_JAVA_OPTS"],
            },
            capture_output=True,
            text=True,
            timeout=60,
        )
        self.assertEqual(launched.returncode, 0, launched.stderr)
        self.assertEqual(
            launched.stdout.splitlines(),
            [
                "<-Djava.awt.headless=true>",
                "<-Xmx1g>",
                "<-jar>",
                f"<{self.root / 'opt/komga/komga.jar'}>",
                "<--extra arg>",
            ],
        )

        # Initial application.yml created without komga.config-dir
        app_yml = app_yml_path.read_text(encoding="utf-8")
        self.assertIn("forward-headers-strategy: framework", app_yml)
        self.assertNotIn("config-dir", app_yml)

        # useradd called with --no-create-home
        cmds = self.read_commands()
        useradd_cmds = [c for c in cmds if c["cmd"] == "useradd"]
        self.assertEqual(len(useradd_cmds), 1)
        self.assertIn("--no-create-home", useradd_cmds[0]["args"])
        self.assertNotIn("--create-home", useradd_cmds[0]["args"])

        # apt-cache policy invoked with LC_ALL=C
        apt_cache_cmds = [c for c in cmds if c["cmd"] == "apt-cache"]
        self.assertTrue(apt_cache_cmds)
        for c in apt_cache_cmds:
            self.assertEqual(c.get("lc_all"), "C")

        # Systemd unit hardening
        unit_text = (self.root / "etc/systemd/system/af-komga.service").read_text(encoding="utf-8")
        self.assertIn("User=komga", unit_text)
        self.assertIn("Group=komga", unit_text)
        self.assertIn("ProtectSystem=strict", unit_text)
        self.assertIn("ProtectHome=read-only", unit_text)
        self.assertIn(f"ReadWritePaths={self.root}/var/lib/komga", unit_text)
        self.assertIn("NoNewPrivileges=yes", unit_text)
        self.assertIn("PrivateTmp=yes", unit_text)
        self.assertIn("SuccessExitStatus=143", unit_text)
        self.assertNotIn("MemoryDenyWriteExecute=yes", unit_text)

        # Admin claim sent via stdin (-K -), never argv, followed by /api/v2/users/me verification
        claims = self.read_claims()
        self.assertEqual(len(claims), 1)
        self.assertEqual(claims[0]["email"], "alice@aetherflow.local")
        self.assertTrue(claims[0]["password_present"])
        self.assertFalse(claims[0]["argv_has_secret"])

        verifies = self.read_verify_me()
        self.assertEqual(len(verifies), 1)
        self.assertTrue(verifies[0]["used_stdin_config"])
        self.assertFalse(verifies[0]["argv_has_secret"])
        self.assertTrue(verifies[0]["creds_matched"])

        # Claim ran AFTER first readiness probe and BEFORE final readiness probe (finish_app_archive_update)
        curl_urls = [(c.get("method"), c.get("url")) for c in cmds if c["cmd"] == "curl"]
        health_indices = [i for i, (_, u) in enumerate(curl_urls) if "/actuator/health" in u]
        claim_post_indices = [i for i, (m, u) in enumerate(curl_urls) if m == "POST" and "/api/v1/claim" in u]
        verify_indices = [i for i, (_, u) in enumerate(curl_urls) if "/api/v2/users/me" in u]
        self.assertGreaterEqual(len(health_indices), 2)
        self.assertEqual(len(claim_post_indices), 1)
        self.assertEqual(len(verify_indices), 1)
        self.assertLess(health_indices[0], claim_post_indices[0])
        self.assertLess(claim_post_indices[0], verify_indices[0])
        self.assertLess(verify_indices[0], health_indices[-1])

        # Secret never leaked to stdout, stderr, logfile, or command logs
        log_text = (self.root / "var/log/aetherflow/install-komga.log").read_text(encoding="utf-8")
        self.assertIn("alice@aetherflow.local", log_text)
        for text in (
            res.stdout,
            res.stderr,
            log_text,
            (self.root / "commands.jsonl").read_text(),
            (self.root / "claims.jsonl").read_text(),
            (self.root / "verify_me.jsonl").read_text(),
        ):
            self.assertNotIn("Sup3rS3cretKomgaPass!", text)

        # Preferred OpenJDK 21 chosen when available
        state = json.loads((self.root / ".mock-state.json").read_text())
        self.assertEqual(state["installed_jre_pkg"], "openjdk-21-jre-headless")

    def test_fresh_install_custom_port_bind_email_and_quoted_backslash_password(self):
        special_pw = 'Custom"Claim\\Secret#42'
        res = self.run_script(
            "install",
            AF_APP_PORT="9450",
            AF_BIND_ADDRESS="127.0.0.2",
            AF_KOMGA_JAVA_TOOL_OPTIONS="-Djava.awt.headless=true -Xmx2g",
            MASTER_USER="admin@comics.example",
            AF_CONFIG_PASS=special_pw,
        )
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        env_map = self.read_env_map()
        self.assertEqual(env_map["SERVER_PORT"], "9450")
        self.assertEqual(env_map["SERVER_ADDRESS"], "127.0.0.2")
        self.assertEqual(env_map["KOMGA_JAVA_OPTS"], "-Djava.awt.headless=true -Xmx2g")

        claims = self.read_claims()
        self.assertEqual(len(claims), 1)
        self.assertEqual(claims[0]["email"], "admin@comics.example")
        self.assertEqual(claims[0]["url"], "http://127.0.0.2:9450/api/v1/claim")
        self.assertEqual(claims[0]["password_len"], len(special_pw))
        self.assertEqual(claims[0]["password_sha256"], hashlib.sha256(special_pw.encode("utf-8")).hexdigest())

        verifies = self.read_verify_me()
        self.assertEqual(len(verifies), 1)
        self.assertTrue(verifies[0]["creds_matched"])

        log_text = (self.root / "var/log/aetherflow/install-komga.log").read_text(encoding="utf-8")
        for text in (res.stdout, res.stderr, log_text, (self.root / "commands.jsonl").read_text()):
            self.assertNotIn(special_pw, text)

    def test_fresh_install_fails_closed_when_already_claimed(self):
        # Case 1: GET /api/v1/claim reports isClaimed:true on fresh install -> FATAL + rollback
        res_get = self.run_script("install", TEST_ALREADY_CLAIMED="1")
        self.assertNotEqual(res_get.returncode, 0)
        self.assertIn("already claimed", (res_get.stdout + res_get.stderr).lower())
        self.assertEqual(self.read_claims(), [])
        self.assertFalse((self.root / "install/.komga.lock").exists())
        self.assertFalse((self.root / "opt/komga").exists())
        self.assertFalse((self.root / "etc/systemd/system/af-komga.service").exists())
        self.assertFalse((self.root / "etc/komga/komga.env").exists())

        # Case 2: Race condition where POST /api/v1/claim returns HTTP 400 "already been claimed" -> FATAL + rollback
        res_race = self.run_script("install", TEST_FAILURE="claim-race-400")
        self.assertNotEqual(res_race.returncode, 0)
        self.assertIn("already claimed", (res_race.stdout + res_race.stderr).lower())
        self.assertFalse((self.root / "install/.komga.lock").exists())
        self.assertFalse((self.root / "opt/komga").exists())
        self.assertFalse((self.root / "etc/systemd/system/af-komga.service").exists())

    def test_fresh_install_claim_failure_verify_failure_and_invalid_password_rollback(self):
        # 1. Claim HTTP 500 -> rolls back cleanly
        res_500 = self.run_script("install", TEST_FAILURE="claim-fail")
        self.assertNotEqual(res_500.returncode, 0)
        self.assertFalse((self.root / "install/.komga.lock").exists())
        self.assertFalse((self.root / "opt/komga").exists())
        self.assertFalse((self.root / "etc/systemd/system/af-komga.service").exists())

        # 2. Ownership verification /api/v2/users/me returns 401 -> rolls back cleanly
        res_me = self.run_script("install", TEST_FAILURE="verify-me-fail")
        self.assertNotEqual(res_me.returncode, 0)
        self.assertIn("/api/v2/users/me", res_me.stdout + res_me.stderr)
        self.assertFalse((self.root / "install/.komga.lock").exists())
        self.assertFalse((self.root / "opt/komga").exists())
        self.assertFalse((self.root / "etc/systemd/system/af-komga.service").exists())

        # 3. Non-ASCII password rejected before claim + rollback
        (self.root / ".mock-state.json").unlink(missing_ok=True)
        (self.root / "claims.jsonl").unlink(missing_ok=True)
        res_non_ascii = self.run_script("install", AF_CONFIG_PASS="Pässw0rd!")
        self.assertNotEqual(res_non_ascii.returncode, 0)
        self.assertIn("printable ASCII", res_non_ascii.stdout + res_non_ascii.stderr)
        self.assertEqual(self.read_claims(), [])
        self.assertFalse((self.root / "install/.komga.lock").exists())
        self.assertFalse((self.root / "opt/komga").exists())

        # 4. Leading/trailing whitespace password rejected before claim + rollback
        for bad_pw in (" LeadingSpace1!", "TrailingSpace1! "):
            with self.subTest(bad_pw=bad_pw):
                res_ws = self.run_script("install", AF_CONFIG_PASS=bad_pw)
                self.assertNotEqual(res_ws.returncode, 0)
                self.assertIn("leading or trailing whitespace", res_ws.stdout + res_ws.stderr)
                self.assertEqual(self.read_claims(), [])
                self.assertFalse((self.root / "install/.komga.lock").exists())
                self.assertFalse((self.root / "opt/komga").exists())

    def test_java_selection_debian12_bookworm_openjdk17(self):
        # Debian 12: only openjdk-17-jre-headless available
        res17 = self.run_script("install", TEST_APT_JRE_AVAILABLE="openjdk-17-jre-headless")
        self.assertEqual(res17.returncode, 0, res17.stdout + res17.stderr)
        state = json.loads((self.root / ".mock-state.json").read_text())
        self.assertEqual(state["installed_jre_pkg"], "openjdk-17-jre-headless")

    def test_java_priority_permissions_probe_env_and_default_jre_depends(self):
        # Place both Java 17 and Java 21 under /usr/lib/jvm (and a 0o700 Java 25 that komga cannot execute)
        jvm17 = self.root / "usr/lib/jvm/java-17-openjdk-amd64/bin/java"
        jvm21 = self.root / "usr/lib/jvm/java-21-openjdk-amd64/bin/java"
        jvm25_private = self.root / "usr/lib/jvm/java-25-openjdk-amd64/bin/java"
        make_fake_java_script(jvm17, "17.0.14", 0o755)
        make_fake_java_script(jvm21, "21.0.6", 0o755)
        make_fake_java_script(jvm25_private, "25.0.1", 0o700)
        for p in (
            self.root / "usr/lib/jvm/java-17-openjdk-amd64",
            self.root / "usr/lib/jvm/java-17-openjdk-amd64/bin",
            self.root / "usr/lib/jvm/java-21-openjdk-amd64",
            self.root / "usr/lib/jvm/java-21-openjdk-amd64/bin",
            self.root / "usr/lib/jvm/java-25-openjdk-amd64",
            self.root / "usr/lib/jvm/java-25-openjdk-amd64/bin",
        ):
            p.chmod(0o755)

        res = self.run_script(
            "install",
            JAVA_TOOL_OPTIONS="-Xmx999m",
            TEST_PREINSTALLED_JAVA_VERSION="17.0.1",
        )
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        # Highest accessible OpenJDK (21) selected over 17 and PATH, skipping private 0o700 Java 25
        self.assertEqual(self.read_env_map()["KOMGA_JAVA_BIN"], str(jvm21))

        # Verify JAVA_TOOL_OPTIONS is cleared when probing mock-bin/java
        shutil.rmtree(self.root / "usr/lib/jvm")
        (self.root / "usr/lib/jvm").mkdir(parents=True, exist_ok=True)
        (self.root / "usr/lib/jvm").chmod(0o755)
        (self.root / "commands.jsonl").unlink(missing_ok=True)
        (self.root / "var/lib/komga/database.sqlite").write_bytes(b"existing-db")
        res_probe = self.run_script(
            "install",
            AF_PACKAGE_ACTION="update",
            JAVA_TOOL_OPTIONS="-Dnoise=1",
            TEST_PREINSTALLED_JAVA_VERSION="21.0.6",
        )
        self.assertEqual(res_probe.returncode, 0, res_probe.stdout + res_probe.stderr)
        java_cmds = [c for c in self.read_commands() if c["cmd"] == "java"]
        self.assertTrue(java_cmds)
        for jc in java_cmds:
            self.assertEqual(jc.get("java_tool_options"), "")

    def test_java_missing_or_default_jre_depends_check(self):
        # 1. No JRE packages available -> fails cleanly before modifying state
        res_none = self.run_script("install", TEST_APT_JRE_AVAILABLE="")
        self.assertNotEqual(res_none.returncode, 0)
        self.assertIn("Java 17", res_none.stdout + res_none.stderr)
        self.assertFalse((self.root / "install/.komga.lock").exists())
        self.assertFalse((self.root / "opt/komga").exists())

        # 2. Only default-jre-headless available, and apt-cache depends shows openjdk-11-jre-headless
        # -> must skip installing default-jre-headless and fail BEFORE running apt-get install default-jre-headless!
        (self.root / "commands.jsonl").unlink(missing_ok=True)
        res_old = self.run_script(
            "install",
            TEST_APT_JRE_AVAILABLE="default-jre-headless",
            TEST_DEFAULT_JRE_DEPENDS="openjdk-11-jre-headless",
            TEST_INSTALLED_DEFAULT_JRE_VERSION="11.0.22",
        )
        self.assertNotEqual(res_old.returncode, 0)
        self.assertIn("Java 17", res_old.stdout + res_old.stderr)
        self.assertFalse((self.root / "install/.komga.lock").exists())
        apt_installs = [c["args"] for c in self.read_commands() if c["cmd"] == "apt-get" and "install" in c["args"]]
        self.assertFalse(any("default-jre-headless" in a for a in apt_installs), "Should not install Java 11 default-jre-headless")

        # 3. Only default-jre-headless available, depending on openjdk-21-jre-headless -> accepted and installed
        res_ok = self.run_script(
            "install",
            TEST_APT_JRE_AVAILABLE="default-jre-headless",
            TEST_DEFAULT_JRE_DEPENDS="openjdk-21-jre-headless",
            TEST_INSTALLED_DEFAULT_JRE_VERSION="21.0.6",
        )
        self.assertEqual(res_ok.returncode, 0, res_ok.stdout + res_ok.stderr)
        state = json.loads((self.root / ".mock-state.json").read_text())
        self.assertEqual(state["installed_jre_pkg"], "default-jre-headless")

    def test_update_preserves_custom_port_quoted_env_data_resets_configdir_and_excludes_logs_lucene(self):
        res1 = self.run_script("install", TEST_VERSION="1.30.2", AF_APP_PORT="8599")
        self.assertEqual(res1.returncode, 0, res1.stdout + res1.stderr)
        self.assertEqual(len(self.read_claims()), 1)

        # Simulate operator data, logs/lucene, custom application.yml, quoted port/bind,
        # tampered KOMGA_CONFIGDIR, and legacy JAVA_TOOL_OPTIONS
        db_file = self.root / "var/lib/komga/database.sqlite"
        db_file.write_bytes(b"SQLite-komga-library-data-v1")
        logs_file = self.root / "var/lib/komga/logs/komga.log"
        logs_file.parent.mkdir(parents=True, exist_ok=True)
        logs_file.write_text("huge-log-line\n" * 100, encoding="utf-8")
        lucene_file = self.root / "var/lib/komga/lucene/segments_1"
        lucene_file.parent.mkdir(parents=True, exist_ok=True)
        lucene_file.write_bytes(b"LUCENE_INDEX_DATA" * 100)

        yml_file = self.root / "var/lib/komga/application.yml"
        yml_file.write_text("komga:\n  delete-empty-collections: false\n", encoding="utf-8")
        yml_file.chmod(0o600)

        env_file = self.root / "etc/komga/komga.env"
        env_file.write_text(
            'KOMGA_CONFIGDIR=/tmp/tampered-dir\n'
            'SERVER_PORT="8599"\n'
            "SERVER_ADDRESS='127.0.0.5'\n"
            'SERVER_FORWARD_HEADERS_STRATEGY=framework\n'
            'JAVA_TOOL_OPTIONS=-Djava.awt.headless=true -Xmx4g\n'
            'CUSTOM_OPERATOR_FLAG=enabled\n',
            encoding="utf-8",
        )
        env_file.chmod(0o600)

        # Update WITHOUT AF_APP_PORT / AETHERFLOW_APP_PORT -> must retain 8599 and 127.0.0.5!
        res2 = self.run_script("install", AF_PACKAGE_ACTION="update", TEST_VERSION="1.30.3")
        self.assertEqual(res2.returncode, 0, res2.stdout + res2.stderr)

        # Updated binary + receipt
        self.assertEqual((self.root / "opt/komga/.af-version").read_text().strip(), "1.30.3")
        with zipfile.ZipFile(self.root / "opt/komga/komga.jar") as zf:
            self.assertIn("1.30.3", zf.read("META-INF/MANIFEST.MF").decode())

        # Preserved DB, application.yml (and its 0600 mode NOT widened), custom port/bind, migrated heap, custom var
        self.assertEqual(db_file.read_bytes(), b"SQLite-komga-library-data-v1")
        self.assertIn("delete-empty-collections: false", yml_file.read_text(encoding="utf-8"))
        self.assertEqual(yml_file.stat().st_mode & 0o777, 0o600)

        env_map = self.read_env_map()
        self.assertEqual(env_map["SERVER_PORT"], "8599")
        self.assertEqual(env_map["SERVER_ADDRESS"], "127.0.0.5")
        self.assertEqual(env_map["KOMGA_CONFIGDIR"], str(self.root / "var/lib/komga"))
        self.assertEqual(env_map["KOMGA_JAVA_OPTS"], "-Djava.awt.headless=true -Xmx4g")
        self.assertNotIn("JAVA_TOOL_OPTIONS", env_map)
        self.assertEqual(env_map["CUSTOM_OPERATOR_FLAG"], "enabled")

        # Backup excluded logs/ and lucene/
        backups = list((self.root / "opt").glob("komga.af-backup.*"))
        self.assertTrue(backups)
        for bdir in backups:
            state_paths_file = bdir / "state/paths"
            if state_paths_file.exists():
                paths_txt = state_paths_file.read_text(encoding="utf-8")
                self.assertNotIn("/logs", paths_txt)
                self.assertNotIn("/lucene", paths_txt)
            self.assertFalse(list(bdir.rglob("komga.log")))
            self.assertFalse(list(bdir.rglob("segments_1")))

        # Claim was NOT re-run on update
        self.assertEqual(len(self.read_claims()), 1)

    def test_target_version_and_allow_downgrade(self):
        # 1. Install pinned AF_TARGET_VERSION=1.30.2
        res1 = self.run_script("install", AF_TARGET_VERSION="1.30.2", TEST_VERSION="1.30.3")
        self.assertEqual(res1.returncode, 0, res1.stdout + res1.stderr)
        self.assertEqual((self.root / "opt/komga/.af-version").read_text().strip(), "1.30.2")

        # 2. Update to 1.30.3
        (self.root / "var/lib/komga/database.sqlite").write_bytes(b"db-v1")
        res2 = self.run_script("install", AF_PACKAGE_ACTION="update", TEST_VERSION="1.30.3")
        self.assertEqual(res2.returncode, 0, res2.stdout + res2.stderr)
        self.assertEqual((self.root / "opt/komga/.af-version").read_text().strip(), "1.30.3")

        # 3. Downgrade via AF_TARGET_VERSION=v1.30.2 refused without AF_ALLOW_DOWNGRADE=1
        res_refused = self.run_script("install", AF_PACKAGE_ACTION="update", AF_TARGET_VERSION="v1.30.2")
        self.assertNotEqual(res_refused.returncode, 0)
        self.assertEqual((self.root / "opt/komga/.af-version").read_text().strip(), "1.30.3")

        # 4. Downgrade via AF_TARGET_VERSION=v1.30.2 allowed WITH AF_ALLOW_DOWNGRADE=1
        res_allowed = self.run_script(
            "install",
            AF_PACKAGE_ACTION="update",
            AF_TARGET_VERSION="v1.30.2",
            AF_ALLOW_DOWNGRADE="1",
        )
        self.assertEqual(res_allowed.returncode, 0, res_allowed.stdout + res_allowed.stderr)
        self.assertEqual((self.root / "opt/komga/.af-version").read_text().strip(), "1.30.2")

    def test_reinstall_preserves_data_and_updates_port(self):
        res1 = self.run_script("install", TEST_VERSION="1.30.3", AF_APP_PORT="8450")
        self.assertEqual(res1.returncode, 0, res1.stdout + res1.stderr)
        db_file = self.root / "var/lib/komga/database.sqlite"
        db_file.write_bytes(b"SQLite-retained-on-reinstall")

        res2 = self.run_script("install", AF_PACKAGE_ACTION="reinstall", TEST_VERSION="1.30.3", AF_APP_PORT="8550")
        self.assertEqual(res2.returncode, 0, res2.stdout + res2.stderr)
        self.assertEqual(db_file.read_bytes(), b"SQLite-retained-on-reinstall")
        self.assertEqual(self.read_env_map()["SERVER_PORT"], "8550")
        # Claim skipped because database.sqlite existed
        self.assertEqual(len(self.read_claims()), 1)

    def test_checksum_disagree_missing_mismatch_garbage_api_and_non_zip_jar(self):
        # 1. checksum-disagree: installer's OWN mismatch message fires BEFORE downloading JAR!
        (self.root / "commands.jsonl").unlink(missing_ok=True)
        res_dis = self.run_script("install", TEST_FAILURE="checksum-disagree")
        self.assertNotEqual(res_dis.returncode, 0)
        self.assertIn(
            "SHA-256 mismatch between checksums_sha256.txt and GitHub release asset digest",
            res_dis.stdout + res_dis.stderr,
        )
        jar_downloads = [c for c in self.read_commands() if c["cmd"] == "curl" and c.get("url", "").endswith(".jar")]
        self.assertEqual(jar_downloads, [], "Should fail closed before downloading JAR on digest disagreement")
        self.assertFalse((self.root / "install/.komga.lock").exists())

        # 2. no-checksum: fails closed BEFORE downloading JAR!
        (self.root / "commands.jsonl").unlink(missing_ok=True)
        res_none = self.run_script("install", TEST_FAILURE="no-checksum")
        self.assertNotEqual(res_none.returncode, 0)
        self.assertIn("No authoritative SHA-256 checksum", res_none.stdout + res_none.stderr)
        jar_downloads = [c for c in self.read_commands() if c["cmd"] == "curl" and c.get("url", "").endswith(".jar")]
        self.assertEqual(jar_downloads, [], "Should fail closed before downloading JAR when no checksum exists")
        self.assertFalse((self.root / "install/.komga.lock").exists())

        # 3. checksum-mismatch: fails closed without lock
        res_mm = self.run_script("install", TEST_FAILURE="checksum-mismatch")
        self.assertNotEqual(res_mm.returncode, 0)
        self.assertFalse((self.root / "install/.komga.lock").exists())
        self.assertFalse((self.root / "opt/komga").exists())

        # 4. non-zip-jar: SHA-256 matches, but artifact is not a valid ZIP/JAR -> rejected
        res_nz = self.run_script("install", TEST_FAILURE="non-zip-jar")
        self.assertNotEqual(res_nz.returncode, 0)
        self.assertIn("not a valid JAR/ZIP archive", res_nz.stdout + res_nz.stderr)
        self.assertFalse((self.root / "install/.komga.lock").exists())
        self.assertFalse((self.root / "opt/komga").exists())

        # 5. garbage-api / non-dict-api (200 OK with bad JSON) -> does NOT abort verify_download_sha256;
        # succeeds via checksums_sha256.txt!
        for api_mode in ("garbage-api", "non-dict-api"):
            with self.subTest(api_mode=api_mode):
                (self.root / ".mock-state.json").unlink(missing_ok=True)
                shutil.rmtree(self.root / "opt/komga", ignore_errors=True)
                (self.root / "install/.komga.lock").unlink(missing_ok=True)
                res_g = self.run_script("install", TEST_FAILURE=api_mode)
                self.assertEqual(res_g.returncode, 0, res_g.stdout + res_g.stderr)
                self.assertTrue((self.root / "install/.komga.lock").is_file())

    def test_checksum_falls_back_to_manifest_when_github_api_rate_limited(self):
        res = self.run_script("install", TEST_FAILURE="api-unavailable")
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        self.assertTrue((self.root / "install/.komga.lock").is_file())

    def test_checksum_falls_back_to_github_api_digest_when_manifest_missing(self):
        res = self.run_script("install", TEST_FAILURE="manifest-missing")
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        self.assertTrue((self.root / "install/.komga.lock").is_file())

    def test_symlinked_config_path_rejected(self):
        etc_komga = self.root / "etc/komga"
        etc_komga.mkdir(parents=True, exist_ok=True)
        decoy = self.root / "decoy-target"
        decoy.write_text("DO_NOT_OVERWRITE\n", encoding="utf-8")
        (etc_komga / "komga.env").symlink_to(decoy)

        res = self.run_script("install")
        self.assertNotEqual(res.returncode, 0)
        self.assertEqual(decoy.read_text(encoding="utf-8"), "DO_NOT_OVERWRITE\n")
        self.assertFalse((self.root / "install/.komga.lock").exists())
        self.assertFalse((self.root / "opt/komga").exists())

    def test_readiness_failure_fresh_install_leaves_no_lock(self):
        res = self.run_script("install", TEST_FAILURE="readiness")
        self.assertNotEqual(res.returncode, 0)
        self.assertFalse((self.root / "install/.komga.lock").exists())
        self.assertFalse((self.root / "opt/komga/.af-version").exists())
        self.assertFalse((self.root / "etc/systemd/system/af-komga.service").exists())

    def test_rollback_restores_komga_env_unit_and_db_sidecars(self):
        res1 = self.run_script("install", TEST_VERSION="1.30.2", AF_APP_PORT="8512")
        self.assertEqual(res1.returncode, 0, res1.stdout + res1.stderr)

        db_dir = self.root / "var/lib/komga"
        (db_dir / "database.sqlite").write_bytes(b"pre-update-db-bytes")
        (db_dir / "database.sqlite-wal").write_bytes(b"pre-update-wal-bytes")
        (db_dir / "database.sqlite-shm").write_bytes(b"pre-update-shm-bytes")
        (db_dir / "tasks.sqlite").write_bytes(b"pre-update-tasks-bytes")
        (db_dir / "application.yml").write_text("custom:\n  keep: true\n", encoding="utf-8")
        (db_dir / "logs").mkdir(exist_ok=True)
        (db_dir / "logs/komga.log").write_text("log-content\n", encoding="utf-8")
        (db_dir / "lucene").mkdir(exist_ok=True)
        (db_dir / "lucene/index.dat").write_bytes(b"lucene-bytes")

        unit_before = (self.root / "etc/systemd/system/af-komga.service").read_text(encoding="utf-8")
        env_before = (self.root / "etc/komga/komga.env").read_text(encoding="utf-8")

        res2 = self.run_script(
            "install",
            AF_PACKAGE_ACTION="update",
            TEST_VERSION="1.30.3",
            AF_APP_PORT="8600",
            TEST_FAILURE="readiness",
            TEST_MUTATE_DB_ON_FAILED_START="1",
        )
        self.assertNotEqual(res2.returncode, 0)

        # Rolled back cleanly to 1.30.2 including komga.env, unit, and DB + WAL/SHM sidecars
        self.assertEqual((self.root / "opt/komga/.af-version").read_text().strip(), "1.30.2")
        with zipfile.ZipFile(self.root / "opt/komga/komga.jar") as zf:
            self.assertIn("1.30.2", zf.read("META-INF/MANIFEST.MF").decode())
        self.assertEqual((self.root / "etc/komga/komga.env").read_text(encoding="utf-8"), env_before)
        self.assertEqual(self.read_env_map()["SERVER_PORT"], "8512")
        self.assertEqual((self.root / "etc/systemd/system/af-komga.service").read_text(encoding="utf-8"), unit_before)
        self.assertEqual((db_dir / "database.sqlite").read_bytes(), b"pre-update-db-bytes")
        self.assertEqual((db_dir / "database.sqlite-wal").read_bytes(), b"pre-update-wal-bytes")
        self.assertEqual((db_dir / "database.sqlite-shm").read_bytes(), b"pre-update-shm-bytes")
        self.assertEqual((db_dir / "tasks.sqlite").read_bytes(), b"pre-update-tasks-bytes")
        self.assertIn("keep: true", (db_dir / "application.yml").read_text(encoding="utf-8"))
        # Previous service was restarted by rollback
        self.assertTrue((self.root / ".service-running").exists())

    def test_retained_uninstall_purge_and_idempotent_double_removal(self):
        res = self.run_script("install", TEST_VERSION="1.30.2")
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        db_file = self.root / "var/lib/komga/database.sqlite"
        db_file.write_bytes(b"important-comics-db")
        res_upd = self.run_script("install", AF_PACKAGE_ACTION="update", TEST_VERSION="1.30.3")
        self.assertEqual(res_upd.returncode, 0, res_upd.stdout + res_upd.stderr)
        self.assertTrue(list((self.root / "opt").glob("komga.af-backup.*")))

        # Retained uninstall (DELETE_DATA=false)
        (self.root / "commands.jsonl").unlink(missing_ok=True)
        rem_ret = self.run_script("remove", DELETE_DATA="false")
        self.assertEqual(rem_ret.returncode, 0, rem_ret.stdout + rem_ret.stderr)
        self.assertIn("application data retained", rem_ret.stdout)
        # No duplicate daemon-reload (only the single one from purge_systemd_unit)
        reloads = [c for c in self.read_commands() if c["cmd"] == "systemctl" and c["args"] == ["daemon-reload"]]
        self.assertEqual(len(reloads), 1)
        self.assertFalse((self.root / "install/.komga.lock").exists())
        self.assertTrue((self.root / "install/.komga.retained").is_file())
        self.assertFalse((self.root / "etc/systemd/system/af-komga.service").exists())
        self.assertFalse((self.root / "opt/komga").exists())
        # Data, config, backups, and user retained
        self.assertEqual(db_file.read_bytes(), b"important-comics-db")
        self.assertTrue((self.root / "etc/komga/komga.env").is_file())
        self.assertTrue(list((self.root / "opt").glob("komga.af-backup.*")))
        state = json.loads((self.root / ".mock-state.json").read_text())
        self.assertTrue(state.get("user_komga"))

        # Idempotent second retained removal
        rem_ret2 = self.run_script("remove", DELETE_DATA="false")
        self.assertEqual(rem_ret2.returncode, 0, rem_ret2.stdout + rem_ret2.stderr)
        self.assertEqual(db_file.read_bytes(), b"important-comics-db")

        # Reinstall after retained uninstall, then explicit purge (DELETE_DATA=true)
        res_re = self.run_script("install", TEST_VERSION="1.30.3")
        self.assertEqual(res_re.returncode, 0, res_re.stdout + res_re.stderr)
        extra_backup = self.root / "var/backups/aetherflow-komga.abc123"
        extra_backup.mkdir(parents=True, exist_ok=True)

        rem_purge = self.run_script("remove", DELETE_DATA="true")
        self.assertEqual(rem_purge.returncode, 0, rem_purge.stdout + rem_purge.stderr)
        self.assertIn("application data purged", rem_purge.stdout)
        self.assertFalse((self.root / "install/.komga.lock").exists())
        self.assertFalse((self.root / "install/.komga.retained").exists())
        self.assertFalse((self.root / "etc/systemd/system/af-komga.service").exists())
        self.assertFalse((self.root / "opt/komga").exists())
        self.assertFalse((self.root / "var/lib/komga").exists())
        self.assertFalse((self.root / "etc/komga").exists())
        self.assertFalse(list((self.root / "opt").glob("komga.af-backup.*")))
        self.assertFalse(extra_backup.exists())
        state = json.loads((self.root / ".mock-state.json").read_text())
        self.assertTrue(state.get("purged_user"))
        self.assertTrue(state.get("purged_group"))

        # Idempotent second purge removal
        rem_purge2 = self.run_script("remove", DELETE_DATA="true")
        self.assertEqual(rem_purge2.returncode, 0, rem_purge2.stdout + rem_purge2.stderr)

    def test_disk_space_preflight_blocks_download_when_low(self):
        df_mock = self.root / "mock-bin/df"
        df_mock.write_text(
            "#!/bin/sh\n"
            "case \"$1\" in\n"
            "  -PT) printf 'Filesystem Type 1024-blocks Used Available Capacity Mounted on\\n/dev/sda1 ext4 102400 92160 10240 90%% /\\n' ;;\n"
            "  -Pk) printf 'Filesystem 1024-blocks Used Available Capacity Mounted on\\n/dev/sda1 102400 92160 10240 90%% /\\n' ;;\n"
            "  -Pi) printf 'Filesystem Inodes IUsed IFree IUse%% Mounted on\\n/dev/sda1 100000 1000 99000 1%% /\\n' ;;\n"
            "  *) exec /bin/df \"$@\" ;;\n"
            "esac\n",
            encoding="utf-8",
        )
        df_mock.chmod(0o755)

        res = self.run_script("install")
        self.assertNotEqual(res.returncode, 0)
        self.assertIn("Insufficient free disk space", res.stdout + res.stderr)
        jar_downloads = [c for c in self.read_commands() if c["cmd"] == "curl" and c.get("url", "").endswith(".jar")]
        self.assertEqual(jar_downloads, [], "Should fail disk preflight before downloading JAR")
        self.assertFalse((self.root / "install/.komga.lock").exists())

    def test_hermetic_java_isolation_and_system_java_precedence(self):
        # 1. Verify installer only references /usr/bin/java and /usr/lib/jvm in overridable defaults
        src = (ROOT / "packages/package/install/installpackage-komga").read_text(encoding="utf-8")
        self.assertEqual(src.count("/usr/bin/java"), 1)
        self.assertEqual(src.count("/usr/lib/jvm"), 1)

        # 2. Simulate an ambient host /usr/bin/java on PATH outside self.root -> must NOT leak into hermetic tests
        sim_host_bin = self.root / "sim-host-bin"
        sim_host_bin.mkdir(parents=True, exist_ok=True)
        sim_host_bin.chmod(0o755)
        make_fake_java_script(sim_host_bin / "java", "21.0.9", 0o755)

        res_isolated = self.run_script(
            "install",
            PATH=f"{self.root}/mock-bin:{sim_host_bin}:{os.environ.get('PATH', '/usr/bin:/bin')}",
            TEST_APT_JRE_AVAILABLE="",
        )
        self.assertNotEqual(res_isolated.returncode, 0)
        self.assertIn("Java 17", res_isolated.stdout + res_isolated.stderr)

        # 3. When simulated /usr/bin/java IS present in the fixture root alongside /usr/lib/jvm/java-21 and PATH java,
        # /usr/bin/java takes precedence over /usr/lib/jvm/* and PATH
        sys_java = self.root / "usr/bin/java"
        make_fake_java_script(sys_java, "17.0.14", 0o755)
        jvm21 = self.root / "usr/lib/jvm/java-21-openjdk-amd64/bin/java"
        make_fake_java_script(jvm21, "21.0.6", 0o755)
        for p in (self.root / "usr/lib/jvm/java-21-openjdk-amd64", self.root / "usr/lib/jvm/java-21-openjdk-amd64/bin"):
            p.chmod(0o755)

        res_sys = self.run_script("install", TEST_PREINSTALLED_JAVA_VERSION="21.0.6")
        self.assertEqual(res_sys.returncode, 0, res_sys.stdout + res_sys.stderr)
        self.assertEqual(self.read_env_map()["KOMGA_JAVA_BIN"], str(sys_java))

    def write_fake_proc_listeners(self, listeners):
        tcp_header = "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n"
        for entry in list(self.proc_root.iterdir()):
            if entry.name.isdigit() and entry.is_dir():
                shutil.rmtree(entry, ignore_errors=True)
        tcp_lines = [tcp_header]
        tcp6_lines = [tcp_header]
        for idx, item in enumerate(listeners):
            clean = item.get("addr", "127.0.0.1").strip().strip("[]")
            ip_obj = ipaddress.ip_address("0.0.0.0" if clean in ("", "*") else clean)
            if ip_obj.version == 4:
                val = struct.unpack("=I", socket.inet_pton(socket.AF_INET, str(ip_obj)))[0]
                table, ip_hex, rem_hex = "tcp", f"{val:08X}", "00000000:0000"
            else:
                words = struct.unpack("=4I", socket.inet_pton(socket.AF_INET6, str(ip_obj)))
                table = "tcp6"
                ip_hex = "".join(f"{w:08X}" for w in words)
                rem_hex = "00000000000000000000000000000000:0000"
            port = int(item["port"])
            uid = int(item.get("uid", 1000))
            inode = int(item["inode"])
            pid = int(item["pid"])
            ppid = int(item.get("ppid", 1))
            comm = str(item.get("comm", "squatter"))
            row = (
                f"   {idx}: {ip_hex}:{port:04X} {rem_hex} 0A 00000000:00000000 "
                f"00:00000000 00000000 {uid:>5}        0 {inode} 1 0000000000000000 100 0 0 10 0\n"
            )
            (tcp_lines if table == "tcp" else tcp6_lines).append(row)
            pid_dir = self.proc_root / str(pid)
            fd_dir = pid_dir / "fd"
            fd_dir.mkdir(parents=True, exist_ok=True)
            (pid_dir / "stat").write_text(
                f"{pid} ({comm}) S {ppid} {pid} {pid} 0 -1 4194304 0 0 0 0 0 0 0 0 20 0 1 0 100 0 0 18446744073709551615 0 0 0 0 0 0 0 0 0 0 0 0 17 0 0 0 0 0 0\n",
                encoding="utf-8",
            )
            sock_link = fd_dir / "3"
            if sock_link.is_symlink() or sock_link.exists():
                sock_link.unlink()
            sock_link.symlink_to(f"socket:[{inode}]")
        (self.proc_root / "net/tcp").write_text("".join(tcp_lines), encoding="utf-8")
        (self.proc_root / "net/tcp6").write_text("".join(tcp6_lines), encoding="utf-8")

    def set_foreign_listeners(self, listeners):
        state_file = self.root / ".mock-state.json"
        state = json.loads(state_file.read_text(encoding="utf-8")) if state_file.exists() else {}
        state["foreign_listeners"] = list(listeners)
        state_file.write_text(json.dumps(state, indent=2), encoding="utf-8")
        self.write_fake_proc_listeners(listeners)

    def test_foreign_listener_pre_start_refuses_start_and_sends_no_credentials(self):
        # A local unprivileged user squats port 8450 before af-komga.service is started.
        self.set_foreign_listeners([
            {"pid": 9999, "ppid": 1, "comm": "python3", "uid": 1000, "addr": "127.0.0.1", "port": 8450, "inode": 99991},
        ])

        res = self.run_script("install", TEST_VERSION="1.30.3")
        self.assertNotEqual(res.returncode, 0)

        log_text = (self.root / "var/log/aetherflow/install-komga.log").read_text(encoding="utf-8")
        for output in (res.stderr, log_text):
            self.assertIn("foreign process is already listening on port 8450", output)

        cmds = self.read_commands()
        # Unit was never started/restarted
        start_cmds = [c for c in cmds if c["cmd"] == "systemctl" and c["args"] and c["args"][0] in ("start", "restart")]
        self.assertEqual(start_cmds, [], f"Must not start unit while port is squatted: {start_cmds}")

        # No credential-bearing curl request or local probe was ever made
        curl_cmds = [c for c in cmds if c["cmd"] == "curl"]
        self.assertFalse(any(c.get("stdin_has_password") or c.get("argv_has_password") or c.get("used_stdin_config") for c in curl_cmds))
        self.assertFalse(any("127.0.0.1:8450" in c.get("url", "") for c in curl_cmds))
        self.assertEqual(self.read_claims(), [])
        self.assertEqual(self.read_verify_me(), [])

        # Rolled back cleanly; no lock or version receipt written
        self.assertFalse((self.root / "install/.komga.lock").exists())
        self.assertFalse((self.root / "opt/komga").exists())
        self.assertFalse((self.root / "etc/systemd/system/af-komga.service").exists())
        self.assertFalse((self.root / "etc/komga/komga.env").exists())

    def test_foreign_listener_after_start_blocks_credentials_and_rolls_back(self):
        # Port is free before start; during JVM startup a squatter binds the port (or shares it via IPv6)
        # while af-komga.service still looks active. Must fail closed with zero credentials sent.
        for mode in ("foreign-after-start", "dual-listener-after-start"):
            with self.subTest(mode=mode):
                for p in (
                    self.root / ".mock-state.json",
                    self.root / ".service-running",
                    self.root / ".service-enabled",
                    self.root / "commands.jsonl",
                    self.root / "claims.jsonl",
                    self.root / "verify_me.jsonl",
                    self.root / "var/log/aetherflow/install-komga.log",
                ):
                    p.unlink(missing_ok=True)
                self.write_fake_proc_listeners([])

                res = self.run_script("install", TEST_VERSION="1.30.3", TEST_FAILURE=mode)
                self.assertNotEqual(res.returncode, 0)

                log_text = (self.root / "var/log/aetherflow/install-komga.log").read_text(encoding="utf-8")
                for output in (res.stderr, log_text):
                    self.assertIn("not exclusively owned by active af-komga.service", output)

                curl_cmds = [c for c in self.read_commands() if c["cmd"] == "curl"]
                self.assertFalse(
                    any(c.get("stdin_has_password") or c.get("argv_has_password") or c.get("used_stdin_config") for c in curl_cmds),
                    f"Password-carrying curl request was sent under {mode}: {curl_cmds}",
                )
                self.assertEqual(self.read_claims(), [])
                self.assertEqual(self.read_verify_me(), [])
                self.assertFalse((self.root / "install/.komga.lock").exists())
                self.assertFalse((self.root / "opt/komga").exists())
                self.assertFalse((self.root / "etc/systemd/system/af-komga.service").exists())
                self.assertFalse((self.root / "etc/komga/komga.env").exists())

    def test_foreign_takeover_before_claim_post_verify_me_and_lock_fails_closed(self):
        # 1. Foreign takeover immediately before POST /api/v1/claim -> no password ever sent
        res_claim = self.run_script("install", TEST_VERSION="1.30.3", TEST_FAILURE="foreign-before-claim-post")
        self.assertNotEqual(res_claim.returncode, 0)
        log_text = (self.root / "var/log/aetherflow/install-komga.log").read_text(encoding="utf-8")
        for output in (res_claim.stderr, log_text):
            self.assertIn("Refusing admin claim request", output)
            self.assertIn("not exclusively owned by active af-komga.service", output)
        curl_cmds = [c for c in self.read_commands() if c["cmd"] == "curl"]
        self.assertFalse(
            any(c.get("stdin_has_password") or c.get("argv_has_password") or c.get("used_stdin_config") for c in curl_cmds),
            f"Password-carrying request was sent despite foreign takeover before claim POST: {curl_cmds}",
        )
        self.assertEqual(self.read_claims(), [])
        self.assertEqual(self.read_verify_me(), [])
        self.assertFalse((self.root / "install/.komga.lock").exists())
        self.assertFalse((self.root / "opt/komga").exists())

        # 2. Foreign takeover immediately before GET /api/v2/users/me -> Basic Auth request blocked
        for p in (
            self.root / ".mock-state.json",
            self.root / ".service-running",
            self.root / ".service-enabled",
            self.root / "commands.jsonl",
            self.root / "claims.jsonl",
            self.root / "verify_me.jsonl",
            self.root / "var/log/aetherflow/install-komga.log",
        ):
            p.unlink(missing_ok=True)
        self.write_fake_proc_listeners([])

        res_verify = self.run_script("install", TEST_VERSION="1.30.3", TEST_FAILURE="foreign-before-verify-me")
        self.assertNotEqual(res_verify.returncode, 0)
        log_text = (self.root / "var/log/aetherflow/install-komga.log").read_text(encoding="utf-8")
        for output in (res_verify.stderr, log_text):
            self.assertIn("Refusing admin ownership verification request", output)
            self.assertIn("not exclusively owned by active af-komga.service", output)
        curl_cmds = [c for c in self.read_commands() if c["cmd"] == "curl"]
        self.assertFalse(
            any(c.get("stdin_has_user") or "/api/v2/users/me" in c.get("url", "") for c in curl_cmds),
            f"Basic Auth verification request was sent despite foreign takeover: {curl_cmds}",
        )
        self.assertEqual(self.read_verify_me(), [])
        self.assertFalse((self.root / "install/.komga.lock").exists())
        self.assertFalse((self.root / "opt/komga").exists())

        # 3. Foreign takeover on update right before commit_app_versions / write_lock -> rolls back to v1.30.2
        for p in (
            self.root / ".mock-state.json",
            self.root / ".service-running",
            self.root / ".service-enabled",
            self.root / "commands.jsonl",
            self.root / "claims.jsonl",
            self.root / "verify_me.jsonl",
            self.root / "var/log/aetherflow/install-komga.log",
        ):
            p.unlink(missing_ok=True)
        self.write_fake_proc_listeners([])

        res_base = self.run_script("install", TEST_VERSION="1.30.2")
        self.assertEqual(res_base.returncode, 0, res_base.stdout + res_base.stderr)
        (self.root / "var/lib/komga/database.sqlite").write_bytes(b"existing-komga-db")
        (self.root / "var/log/aetherflow/install-komga.log").unlink(missing_ok=True)

        res_upd = self.run_script(
            "install",
            AF_PACKAGE_ACTION="update",
            TEST_VERSION="1.30.3",
            TEST_FAILURE="foreign-before-lock",
        )
        self.assertNotEqual(res_upd.returncode, 0)
        log_text = (self.root / "var/log/aetherflow/install-komga.log").read_text(encoding="utf-8")
        for output in (res_upd.stderr, log_text):
            self.assertIn("Refusing version receipt and lock publication", output)
            self.assertIn("not exclusively owned by active af-komga.service", output)
        # Rolled back cleanly to v1.30.2 (no v1.30.3 version receipt committed)
        self.assertEqual((self.root / "opt/komga/.af-version").read_text().strip(), "1.30.2")
        with zipfile.ZipFile(self.root / "opt/komga/komga.jar") as zf:
            self.assertIn("1.30.2", zf.read("META-INF/MANIFEST.MF").decode())

    def test_lan_bind_succeeds_for_own_listener_and_refuses_foreign_wildcard(self):
        # 1. Fresh install with specific LAN bind (192.168.1.10 -> 0A01A8C0 in /proc/net/tcp) succeeds
        res_ok = self.run_script("install", TEST_VERSION="1.30.2", AF_BIND_ADDRESS="192.168.1.10")
        self.assertEqual(res_ok.returncode, 0, res_ok.stdout + res_ok.stderr)
        self.assertTrue((self.root / "install/.komga.lock").is_file())
        self.assertEqual(self.read_env_map()["SERVER_ADDRESS"], "192.168.1.10")
        self.assertIn("0A01A8C0:2102", (self.proc_root / "net/tcp").read_text(encoding="utf-8"))
        claims = self.read_claims()
        self.assertEqual(len(claims), 1)
        self.assertEqual(claims[0]["url"], "http://192.168.1.10:8450/api/v1/claim")

        # 2. Update retaining LAN SERVER_ADDRESS in komga.env (without AF_BIND_ADDRESS) succeeds
        (self.root / "var/lib/komga/database.sqlite").write_bytes(b"lan-komga-db")
        res_upd = self.run_script("install", AF_PACKAGE_ACTION="update", TEST_VERSION="1.30.3")
        self.assertEqual(res_upd.returncode, 0, res_upd.stdout + res_upd.stderr)
        self.assertEqual((self.root / "opt/komga/.af-version").read_text().strip(), "1.30.3")
        self.assertEqual(self.read_env_map()["SERVER_ADDRESS"], "192.168.1.10")

        # 3. Foreign listener on 0.0.0.0:8450 after start alongside own LAN listener -> refused, no credentials, no lock
        for p in (
            self.root / ".mock-state.json",
            self.root / ".service-running",
            self.root / ".service-enabled",
            self.root / "commands.jsonl",
            self.root / "claims.jsonl",
            self.root / "verify_me.jsonl",
            self.root / "var/log/aetherflow/install-komga.log",
            self.root / "install/.komga.lock",
        ):
            p.unlink(missing_ok=True)
        shutil.rmtree(self.root / "opt/komga", ignore_errors=True)
        shutil.rmtree(self.root / "etc/komga", ignore_errors=True)
        shutil.rmtree(self.root / "var/lib/komga", ignore_errors=True)
        (self.root / "etc/systemd/system/af-komga.service").unlink(missing_ok=True)
        self.write_fake_proc_listeners([])

        res_wild = self.run_script(
            "install",
            TEST_VERSION="1.30.3",
            AF_BIND_ADDRESS="192.168.1.10",
            TEST_FAILURE="foreign-wildcard-after-start",
        )
        self.assertNotEqual(res_wild.returncode, 0)
        log_text = (self.root / "var/log/aetherflow/install-komga.log").read_text(encoding="utf-8")
        for output in (res_wild.stderr, log_text):
            self.assertIn("192.168.1.10", output)
            self.assertIn("not exclusively owned by active af-komga.service", output)
        curl_cmds = [c for c in self.read_commands() if c["cmd"] == "curl"]
        self.assertFalse(
            any(c.get("stdin_has_password") or c.get("argv_has_password") or c.get("used_stdin_config") for c in curl_cmds),
            f"Credential-bearing request sent despite foreign 0.0.0.0 listener: {curl_cmds}",
        )
        self.assertEqual(self.read_claims(), [])
        self.assertEqual(self.read_verify_me(), [])
        self.assertFalse((self.root / "install/.komga.lock").exists())

        # 4. Pre-start foreign listener on 0.0.0.0:8450 with LAN bind -> refused before starting, no credentials, no lock
        (self.root / "commands.jsonl").unlink(missing_ok=True)
        (self.root / "var/log/aetherflow/install-komga.log").unlink(missing_ok=True)
        self.set_foreign_listeners([
            {"pid": 9999, "ppid": 1, "comm": "python3", "uid": 1000, "addr": "0.0.0.0", "port": 8450, "inode": 99991},
        ])
        res_pre = self.run_script("install", TEST_VERSION="1.30.3", AF_BIND_ADDRESS="192.168.1.10")
        self.assertNotEqual(res_pre.returncode, 0)
        log_text = (self.root / "var/log/aetherflow/install-komga.log").read_text(encoding="utf-8")
        self.assertIn("foreign process is already listening on port 8450", log_text)
        cmds = self.read_commands()
        self.assertFalse(any(c["cmd"] == "systemctl" and c["args"] and c["args"][0] in ("start", "restart") for c in cmds))
        self.assertEqual(self.read_claims(), [])
        self.assertFalse((self.root / "install/.komga.lock").exists())

    def test_localhost_bind_maps_curl_probes_to_127_0_0_1_and_child_pid_listener_succeeds(self):
        # AF_BIND_ADDRESS=localhost records localhost in komga.env, but curl requests target 127.0.0.1
        # (never http://localhost:...) and a listener owned by a child of MainPID is accepted.
        res = self.run_script(
            "install",
            TEST_VERSION="1.30.3",
            AF_BIND_ADDRESS="localhost",
            TEST_LISTENER_IN_CHILD="1",
        )
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        self.assertEqual(self.read_env_map()["SERVER_ADDRESS"], "localhost")
        self.assertTrue((self.root / "install/.komga.lock").is_file())
        # Verify MainPID (4321) has no socket fd while child (4322) holds the listener socket
        self.assertEqual(list((self.proc_root / "4321/fd").iterdir()), [])
        self.assertTrue(list((self.proc_root / "4322/fd").iterdir()))

        curl_urls = [c.get("url", "") for c in self.read_commands() if c["cmd"] == "curl"]
        self.assertFalse(any("://localhost" in u for u in curl_urls), f"Expected 127.0.0.1, got localhost in {curl_urls}")
        claims = self.read_claims()
        self.assertEqual(len(claims), 1)
        self.assertEqual(claims[0]["url"], "http://127.0.0.1:8450/api/v1/claim")
        verifies = self.read_verify_me()
        self.assertEqual(len(verifies), 1)
        self.assertEqual(verifies[0]["url"], "http://127.0.0.1:8450/api/v2/users/me")

    def test_prestart_scan_decodes_x_y_z_127_fails_closed_on_missing_proc_and_refuses_early_on_update(self):
        # 1. Unrelated listener on 10.0.0.127 (7F00000A in little-endian /proc/net/tcp) must NOT be treated as loopback
        self.set_foreign_listeners([
            {"pid": 8888, "ppid": 1, "comm": "other", "uid": 1000, "addr": "10.0.0.127", "port": 8450, "inode": 88881},
        ])
        self.assertIn("7F00000A:2102", (self.proc_root / "net/tcp").read_text(encoding="utf-8"))
        res_ok = self.run_script("install", TEST_VERSION="1.30.2")
        self.assertEqual(res_ok.returncode, 0, res_ok.stdout + res_ok.stderr)
        self.assertTrue((self.root / "install/.komga.lock").is_file())

        # 2. Early refusal on update when a foreign listener occupies the target port (or 0.0.0.0):
        # must fail BEFORE stage_app_archive stops the old service or swaps /opt/komga.
        (self.root / "var/lib/komga/database.sqlite").write_bytes(b"live-db-v1.30.2")
        (self.root / "commands.jsonl").unlink(missing_ok=True)
        (self.root / "var/log/aetherflow/install-komga.log").unlink(missing_ok=True)
        self.set_foreign_listeners([
            {"pid": 4321, "ppid": 1, "comm": "java", "uid": 999, "addr": "127.0.0.1", "port": 8450, "inode": 54321},
            {"pid": 9999, "ppid": 1, "comm": "squatter", "uid": 1000, "addr": "::1", "port": 8450, "inode": 99991},
        ])
        res_early = self.run_script("install", AF_PACKAGE_ACTION="update", TEST_VERSION="1.30.3")
        self.assertNotEqual(res_early.returncode, 0)
        log_text = (self.root / "var/log/aetherflow/install-komga.log").read_text(encoding="utf-8")
        self.assertIn("foreign process is already listening on port 8450", log_text)
        cmds = self.read_commands()
        stop_cmds = [c for c in cmds if c["cmd"] == "systemctl" and c["args"] and c["args"][0] == "stop"]
        self.assertEqual(stop_cmds, [], f"Early refusal must not stop old service: {stop_cmds}")
        self.assertTrue((self.root / ".service-running").exists())
        self.assertEqual((self.root / "opt/komga/.af-version").read_text().strip(), "1.30.2")

        # 3. Missing /proc/net/tcp must fail CLOSED (error -> refuse), never open
        (self.root / ".service-running").unlink(missing_ok=True)
        (self.root / "commands.jsonl").unlink(missing_ok=True)
        (self.root / "var/log/aetherflow/install-komga.log").unlink(missing_ok=True)
        (self.proc_root / "net/tcp").unlink()
        res_missing = self.run_script("install", AF_PACKAGE_ACTION="update", TEST_VERSION="1.30.3")
        self.assertNotEqual(res_missing.returncode, 0)
        log_text = (self.root / "var/log/aetherflow/install-komga.log").read_text(encoding="utf-8")
        self.assertIn("unable to verify TCP listeners", log_text)
        cmds = self.read_commands()
        self.assertFalse(any(c["cmd"] == "systemctl" and c["args"] and c["args"][0] in ("start", "restart") for c in cmds))
        self.assertEqual((self.root / "opt/komga/.af-version").read_text().strip(), "1.30.2")

    def test_default_logfile_and_java_paths_are_rewritable_without_env_overrides(self):
        # Default paths must be assigned to plain variables before parameter expansion so
        # path-rewriting fixtures (like InstallerFixture.rewrite) isolate them instead of
        # falling through :-/abs/path to host /var/log/aetherflow, /usr/bin/java, or /usr/lib/jvm.
        install_src = (ROOT / "packages/package/install/installpackage-komga").read_text(encoding="utf-8")
        remove_src = (ROOT / "packages/package/remove/removepackage-komga").read_text(encoding="utf-8")
        for forbidden in (
            ":- /var/log/aetherflow",
            ":-/var/log/aetherflow",
            ":-/usr/bin/java",
            ":-/usr/lib/jvm",
        ):
            self.assertNotIn(forbidden, install_src)
            self.assertNotIn(forbidden, remove_src)


class KomgaCatalogLifecycleContract(unittest.TestCase):
    assert_catalog_package_lifecycle = matrix.CatalogLifecycleMatrix.assert_catalog_package_lifecycle
    verify_active_state = matrix.CatalogLifecycleMatrix.verify_active_state
    verify_version_receipts_removed = matrix.CatalogLifecycleMatrix.verify_version_receipts_removed

    def test_catalog_lifecycle_contract(self):
        self.assert_catalog_package_lifecycle("komga")


if __name__ == "__main__":
    unittest.main()
