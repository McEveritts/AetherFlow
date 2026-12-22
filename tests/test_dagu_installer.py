#!/usr/bin/env python3
"""Isolated mocked lifecycle, security, checksum, auth, rollback, and uninstall tests for Dagu."""

import hashlib
import io
import json
import os
from pathlib import Path
import shutil
import stat
import subprocess
import sys
import tarfile
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
from installer_test_helpers import replace_paths_once, stage_common_sh_into
import test_marketplace_catalog_lifecycle_matrix as matrix


ROOT = Path(__file__).resolve().parents[1]
SUBPROCESS_TIMEOUT = 120
ENV_ALLOWLIST = ("PATH", "HOME", "LANG", "LC_ALL", "TMPDIR")

MOCK_HOST_COMMAND = r'''#!/usr/bin/python3
import hashlib
import json
import os
from pathlib import Path
import shutil
import stat
import sys

root = Path(os.environ["AF_TEST_ROOT"])
state_file = root / ".mock-state.json"
state = json.loads(state_file.read_text(encoding="utf-8")) if state_file.exists() else {}

command = os.environ.pop("AF_MOCK_CMD", "") or Path(sys.argv[0]).name
args = sys.argv[1:]

with (root / "commands.jsonl").open("a", encoding="utf-8") as fh:
    fh.write(json.dumps([command, *args]) + "\n")

if command in ("apt-get", "chown"):
    sys.exit(0)

if command == "uname":
    if "-m" in args:
        print(os.environ.get("AF_TEST_UNAME_M", "x86_64"))
        sys.exit(0)
    print("Linux")
    sys.exit(0)

if command == "df":
    avail_kb = os.environ.get("AF_TEST_DF_AVAIL_KB")
    if avail_kb is not None:
        if "-PT" in args:
            print("Filesystem Type 1024-blocks Used Available Capacity Mounted on")
            print(f"/dev/mock ext4 10485760 1000000 {avail_kb} 10% /")
            sys.exit(0)
        if "-Pk" in args:
            print("Filesystem 1024-blocks Used Available Capacity Mounted on")
            print(f"/dev/mock 10485760 1000000 {avail_kb} 10% /")
            sys.exit(0)
        if "-Pi" in args:
            print("Filesystem Inodes IUsed IFree IUse% Mounted on")
            print("/dev/mock 1000000 1000 999000 1% /")
            sys.exit(0)
    real_df = shutil.which("df", path="/usr/bin:/bin")
    os.execv(real_df, [real_df, *args])

if command == "dpkg":
    if "--print-architecture" in args:
        print(os.environ.get("AF_TEST_ARCH", "amd64"))
        sys.exit(0)
    if "--compare-versions" in args:
        idx = args.index("--compare-versions")
        sys.path.insert(0, str(Path(os.environ["AF_REPO_ROOT"]) / "tests"))
        from installer_test_helpers import dpkg_compare_versions_exit_code
        sys.exit(dpkg_compare_versions_exit_code(args[idx:]))
    if "-s" in args:
        pkg = args[args.index("-s") + 1] if args.index("-s") + 1 < len(args) else ""
        if pkg == "dagu" and os.environ.get("AF_TEST_DPKG_DAGU_INSTALLED") == "1":
            print("Package: dagu\nStatus: install ok installed")
            sys.exit(0)
        sys.exit(1)
    sys.exit(0)

users_file = root / ".mock-users.json"
groups_file = root / ".mock-groups.json"
users = json.loads(users_file.read_text(encoding="utf-8")) if users_file.exists() else {}
groups = json.loads(groups_file.read_text(encoding="utf-8")) if groups_file.exists() else {}

def save_accounts():
    users_file.write_text(json.dumps(users, sort_keys=True), encoding="utf-8")
    groups_file.write_text(json.dumps(groups, sort_keys=True), encoding="utf-8")

if command == "id":
    target = args[-1] if args and not args[-1].startswith("-") else ""
    if target not in users:
        sys.exit(1)
    rec = users[target]
    if "-u" in args:
        print(rec["uid"])
    elif "-gn" in args:
        print(rec["group"])
    elif "-Gn" in args:
        print(" ".join(rec.get("groups", [rec["group"]])))
    else:
        print(f"uid={rec['uid']}({target}) gid={rec['gid']}({rec['group']})")
    sys.exit(0)

if command == "useradd":
    user = args[-1]
    gid_group = user
    if "--gid" in args:
        gid_group = args[args.index("--gid") + 1]
    gid = groups[gid_group]["gid"] if gid_group in groups else 999
    if gid_group not in groups:
        groups[gid_group] = {"gid": gid}
    users[user] = {"uid": 999, "gid": gid, "group": gid_group, "groups": [gid_group]}
    save_accounts()
    sys.exit(0)

if command == "getent":
    db = args[0] if args else ""
    name = args[1] if len(args) > 1 else None
    if db == "passwd":
        if name is None:
            for uname, rec in sorted(users.items()):
                print(f"{uname}:x:{rec['uid']}:{rec['gid']}::/var/lib/{uname}:/usr/sbin/nologin")
            sys.exit(0)
        if name in users:
            rec = users[name]
            print(f"{name}:x:{rec['uid']}:{rec['gid']}::/var/lib/{name}:/usr/sbin/nologin")
            sys.exit(0)
        sys.exit(2)
    if db == "group":
        if name is None:
            for gname, rec in sorted(groups.items()):
                members = ",".join(rec.get("members", []))
                print(f"{gname}:x:{rec['gid']}:{members}")
            sys.exit(0)
        if name in groups:
            rec = groups[name]
            members = ",".join(rec.get("members", []))
            print(f"{name}:x:{rec['gid']}:{members}")
            sys.exit(0)
        sys.exit(2)
    sys.exit(2)

if command == "userdel":
    if os.environ.get("AF_TEST_FAIL_USERDEL") == "1":
        sys.stderr.write("mock userdel failure\n")
        sys.exit(1)
    users.pop(args[-1], None)
    save_accounts()
    sys.exit(0)

if command == "groupdel":
    groups.pop(args[-1], None)
    save_accounts()
    sys.exit(0)

if command == "systemctl":
    import ipaddress as _ipaddress
    import re as _re
    import struct as _struct
    running_file = root / ".mock-running.json"
    enabled_file = root / ".mock-enabled.json"
    server_file = root / ".mock-server.json"
    running = set(json.loads(running_file.read_text(encoding="utf-8"))) if running_file.exists() else set()
    enabled = set(json.loads(enabled_file.read_text(encoding="utf-8"))) if enabled_file.exists() else set()

    def norm_unit(raw):
        return raw if raw.endswith((".service", ".timer", ".socket")) else raw + ".service"

    def is_unit_masked(unit_name):
        uf = root / "etc/systemd/system" / unit_name
        return uf.is_symlink() and os.readlink(uf) == "/dev/null"

    def save_units():
        running_file.write_text(json.dumps(sorted(running)), encoding="utf-8")
        enabled_file.write_text(json.dumps(sorted(enabled)), encoding="utf-8")

    def clear_mock_proc():
        proc_dir = root / "proc"
        if proc_dir.exists():
            shutil.rmtree(proc_dir, ignore_errors=True)

    def write_mock_proc(host_val, port_num):
        proc_dir = root / "proc"
        clear_mock_proc()
        (proc_dir / "net").mkdir(parents=True, exist_ok=True)
        inode = "98765"
        port_hex = f"{port_num:04X}"
        override_ip = os.environ.get("AF_TEST_PROC_LISTEN_IP", "").strip()
        h = override_ip if override_ip else (host_val.strip("[]") if host_val else "127.0.0.1")
        if h in ("", "*", "localhost"):
            h = "127.0.0.1"
        v4_lines = ["  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode"]
        v6_lines = ["  sl  local_address                         remote_address                        st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode"]
        try:
            addr = _ipaddress.ip_address(h)
        except ValueError:
            addr = _ipaddress.IPv4Address("127.0.0.1")
        if isinstance(addr, _ipaddress.IPv4Address):
            ip_hex = f"{_struct.unpack('=I', addr.packed)[0]:08X}"
            v4_lines.append(
                f"   0: {ip_hex}:{port_hex} 00000000:0000 0A 00000000:00000000 00:00000000 00000000   999        0 {inode} 1 0000000000000000 100 0 0 10 0"
            )
        else:
            words = _struct.unpack("=4I", addr.packed)
            ip6_hex = "".join(f"{w:08X}" for w in words)
            v6_lines.append(
                f"   0: {ip6_hex}:{port_hex} 00000000000000000000000000000000:0000 0A 00000000:00000000 00:00000000 00000000   999        0 {inode} 1 0000000000000000 100 0 0 10 0"
            )
        (proc_dir / "net/tcp").write_text("\n".join(v4_lines) + "\n", encoding="utf-8")
        (proc_dir / "net/tcp6").write_text("\n".join(v6_lines) + "\n", encoding="utf-8")

        # MainPID is 4321; when AF_TEST_FOREIGN_LISTENER=1, socket belongs to foreign PID 9999.
        (proc_dir / "4321/fd").mkdir(parents=True, exist_ok=True)
        (proc_dir / "4321/stat").write_text("4321 (dagu) S 1 4321 4321 0 -1 0 0 0 0 0 0 0 0 0 20 0 1 0 1 0 0\n", encoding="utf-8")
        if os.environ.get("AF_TEST_FOREIGN_LISTENER") == "1":
            (proc_dir / "9999/fd").mkdir(parents=True, exist_ok=True)
            (proc_dir / "9999/stat").write_text("9999 (foreign) S 1 9999 9999 0 -1 0 0 0 0 0 0 0 0 0 20 0 1 0 1 0 0\n", encoding="utf-8")
            os.symlink(f"socket:[{inode}]", proc_dir / "9999/fd/3")
        else:
            os.symlink(f"socket:[{inode}]", proc_dir / "4321/fd/3")

    def count_valid_users(udir):
        # Independent model of upstream Dagu v2.30.1 (internal/cmn/dirlock/dirlock.go,
        # internal/persis/file/collection.go, internal/auth/user.go, internal/persis/store/user.go).
        import datetime as _dt
        if not udir.is_dir():
            return 0
        rfc3339_pat = _re.compile(
            r"^(\d{4})-(\d{2})-(\d{2})T(\d{2}):(\d{2}):(\d{2})(?:\.(\d{1,9}))?(Z|[+-]\d{2}:\d{2})$"
        )
        def _valid_ts(val):
            if not isinstance(val, str):
                return False
            m = rfc3339_pat.match(val)
            if not m:
                return False
            tz = m.group(8)
            if tz != "Z" and (int(tz[1:3]) > 23 or int(tz[4:6]) > 59):
                return False
            try:
                _dt.datetime(*(int(m.group(i)) for i in range(1, 7)))
            except ValueError:
                return False
            return True
        str_fields = {
            "id", "username", "password_hash", "role", "auth_provider",
            "oidc_issuer", "oidc_subject", "trusted_proxy_source", "trusted_proxy_user",
        }
        time_fields = {"created_at", "updated_at", "password_changed_at"}
        cnt = 0
        for dirpath, dirnames, filenames in os.walk(udir, followlinks=False):
            dirnames[:] = [
                d for d in dirnames
                if d != ".dagu_record_locks"
                and d != ".dagu_lock"
                and not d.startswith(".dagu_lock.releasing.")
            ]
            for fname in sorted(filenames):
                if not fname.endswith(".json"):
                    continue
                f = Path(dirpath) / fname
                if f.is_symlink() or not f.is_file():
                    continue
                try:
                    doc = json.loads(f.read_text(encoding="utf-8"))
                except Exception:
                    continue
                if doc is None:
                    cnt += 1
                    continue
                if not isinstance(doc, dict):
                    continue
                ok = True
                for k, v in doc.items():
                    lk = k.lower()
                    if v is None:
                        continue
                    if lk in str_fields and not isinstance(v, str):
                        ok = False
                        break
                    if lk in time_fields and not _valid_ts(v):
                        ok = False
                        break
                    if lk == "is_disabled" and not isinstance(v, bool):
                        ok = False
                        break
                    if lk == "workspace_access" and not isinstance(v, dict):
                        ok = False
                        break
                    if lk == "project_grants" and not isinstance(v, list):
                        ok = False
                        break
                if ok:
                    cnt += 1
        return cnt

    def simulate_dagu_start(unit_name):
        if unit_name != "af-dagu.service":
            return True
        if is_unit_masked(unit_name):
            return False
        unit_file = root / "etc/systemd/system" / unit_name
        cfg_path = root / "etc/dagu/config.yaml"
        if unit_file.is_file():
            utxt = unit_file.read_text(encoding="utf-8")
            m_cfg = _re.search(r"--config\s+(\S+)", utxt)
            if m_cfg:
                cfg_path = Path(m_cfg.group(1))
        if not cfg_path.is_file():
            return False
        cfg_text = cfg_path.read_text(encoding="utf-8")
        m_host = _re.search(r'(?m)^host\s*:\s*([^\r\n#]*)', cfg_text)
        m_port = _re.search(r'(?m)^port\s*:\s*([^\r\n#]*)', cfg_text)
        m_bp = _re.search(r'(?m)^base_path\s*:\s*([^\r\n#]*)', cfg_text)
        m_ap = _re.search(r'(?m)^api_base_path\s*:\s*([^\r\n#]*)', cfg_text)
        m_au = _re.search(r'(?m)^api_base_url\s*:\s*([^\r\n#]*)', cfg_text)
        m_hl = _re.search(r'(?m)^headless\s*:\s*([^\r\n#]*)', cfg_text)
        host_val = m_host.group(1).strip().strip('"\'') if m_host else ""
        port_val = m_port.group(1).strip().strip('"\'') if m_port else "8080"
        base_path_val = m_bp.group(1).strip().strip('"\'') if m_bp else ""
        api_base_val = m_ap.group(1).strip().strip('"\'') if m_ap else ""
        api_url_val = m_au.group(1).strip().strip('"\'') if m_au else ""
        headless_val = (m_hl.group(1).strip().strip('"\'').lower() in ("true", "1", "yes", "on")) if m_hl else False
        # Match upstream: api_base_url overrides api_base_path.
        eff_api_base = api_url_val if api_url_val else (api_base_val if api_base_val else "/api/v1")
        bp_segs = [s for s in base_path_val.strip("/").split("/") if s]
        ap_segs = [s for s in eff_api_base.strip("/").split("/") if s]
        ui_base_path = ("/" + "/".join(bp_segs)) if bp_segs else ""
        api_mount_path = "/" + "/".join(bp_segs + ap_segs)

        # Extract auth.mode (default builtin when omitted)
        auth_mode_val = "builtin"
        in_auth = False
        for ln in cfg_text.splitlines():
            st_ln = ln.strip()
            if not in_auth:
                if _re.match(r'^auth\s*:\s*(?:#.*)?$', ln):
                    in_auth = True
                continue
            if not st_ln or st_ln.startswith("#"):
                continue
            if not ln[0].isspace():
                break
            mm = _re.match(r'^[ \t]+mode\s*:\s*([^\r\n#]*)', ln)
            if mm:
                mv = mm.group(1).strip().strip('"\'')
                if mv:
                    auth_mode_val = mv
                break

        # Extract initial_admin block if present
        has_ia = False
        ia_user = None
        ia_pass_file = None
        lines = cfg_text.splitlines()
        in_ia = False
        ia_indent = 0
        for ln in lines:
            st_ln = ln.strip()
            if not in_ia:
                m_ia = _re.match(r'^([ \t]*)initial_admin\s*:\s*(?:#.*)?$', ln)
                if m_ia:
                    in_ia = True
                    has_ia = True
                    ia_indent = len(m_ia.group(1))
                continue
            if not st_ln or st_ln.startswith("#"):
                continue
            cur_indent = len(ln) - len(ln.lstrip(" \t"))
            if cur_indent <= ia_indent:
                break
            mu = _re.match(r'^[ \t]+username\s*:\s*([^\r\n#]*)', ln)
            mp = _re.match(r'^[ \t]+password_file\s*:\s*([^\r\n#]*)', ln)
            if mu:
                ia_user = mu.group(1).strip().strip('"\'')
            if mp:
                ia_pass_file = mp.group(1).strip().strip('"\'')

        # Extract users_dir / data_dir from paths: block and flat data_dir (flat wins upstream!)
        in_paths = False
        data_dir_val = str(root / "var/lib/dagu/data")
        users_dir_val = None
        for ln in lines:
            st_ln = ln.strip()
            if not in_paths:
                if _re.match(r'^paths\s*:\s*(?:#.*)?$', ln):
                    in_paths = True
                continue
            if not st_ln or st_ln.startswith("#"):
                continue
            if not ln[0].isspace():
                break
            md = _re.match(r'^[ \t]+data_dir\s*:\s*([^\r\n#]*)', ln)
            mu2 = _re.match(r'^[ \t]+users_dir\s*:\s*([^\r\n#]*)', ln)
            if md:
                data_dir_val = md.group(1).strip().strip('"\'')
            if mu2:
                users_dir_val = mu2.group(1).strip().strip('"\'')
        m_flat_data = _re.search(r'(?m)^data_dir\s*:\s*([^\r\n#]*)', cfg_text)
        if m_flat_data:
            fdv = m_flat_data.group(1).strip().strip('"\'')
            if fdv:
                data_dir_val = fdv
        users_dir = Path(users_dir_val) if users_dir_val else (Path(data_dir_val) / "users")

        pass_exists = False
        pass_mode = None
        pass_sha = None
        if ia_pass_file:
            pf = Path(ia_pass_file)
            if pf.is_file():
                pass_exists = True
                pass_mode = stat.S_IMODE(pf.stat().st_mode)
                raw_pw = pf.read_text(encoding="utf-8").rstrip("\r\n")
                pass_sha = hashlib.sha256(raw_pw.encode("utf-8")).hexdigest()
            else:
                return False

        snap = {
            "config_path": str(cfg_path),
            "host": host_val,
            "port": port_val,
            "auth_mode": auth_mode_val,
            "api_mount_path": api_mount_path,
            "has_initial_admin": has_ia,
            "username": ia_user,
            "password_file": ia_pass_file,
            "password_file_exists": pass_exists,
            "password_file_mode": pass_mode,
            "password_sha256": pass_sha,
        }
        with (root / "start-snapshots.jsonl").open("a", encoding="utf-8") as fh:
            fh.write(json.dumps(snap) + "\n")

        # Simulate Dagu v2.30.1 auto-provisioning before HTTP listener starts (builtin mode only).
        if auth_mode_val == "builtin" and has_ia and ia_user and pass_exists and os.environ.get("AF_TEST_SKIP_INITIAL_ADMIN_CREATE") != "1":
            users_dir.mkdir(parents=True, exist_ok=True)
            if count_valid_users(users_dir) == 0:
                user_doc = {
                    "id": "00000000-0000-0000-0000-000000000001",
                    "username": ia_user,
                    "role": "admin",
                    "password_hash": "$2a$10$mockhash",
                }
                (users_dir / "00000000-0000-0000-0000-000000000001.json").write_text(
                    json.dumps(user_doc), encoding="utf-8"
                )
                if os.environ.get("AF_TEST_SEED_EXTRA_USER") == "1":
                    extra_doc = {
                        "id": "00000000-0000-0000-0000-000000000002",
                        "username": "attacker",
                        "role": "admin",
                        "password_hash": "$2a$10$mockhash",
                    }
                    (users_dir / "00000000-0000-0000-0000-000000000002.json").write_text(
                        json.dumps(extra_doc), encoding="utf-8"
                    )

        # Optional test hook: wipe valid users after restart to test post-readiness /auth/setup gate
        if os.environ.get("AF_TEST_WIPE_USERS_ON_RESTART") == "1":
            marker = root / ".mock-wiped-users-on-restart"
            if not marker.exists():
                marker.write_text("1", encoding="utf-8")
                if users_dir.is_dir():
                    for f in users_dir.rglob("*.json"):
                        f.unlink()

        # Optional test hook: mutate auth subtrees on first restart to test rollback restore
        if os.environ.get("AF_TEST_MUTATE_AUTH_ON_RESTART") == "1":
            marker = root / ".mock-mutated-auth"
            if not marker.exists():
                marker.write_text("1", encoding="utf-8")
                d_root = Path(data_dir_val)
                for sub_name in ("users", "auth", "apikeys", "service-accounts", "workspaces"):
                    sd = d_root / sub_name
                    if sd.is_dir():
                        for child in sd.iterdir():
                            if child.is_file():
                                child.write_text("CORRUPTED", encoding="utf-8")
                        (sd / "rogue.json").write_text('{"rogue":true}', encoding="utf-8")

        port_num = int(port_val) if port_val.isdigit() else 8462
        write_mock_proc(host_val, port_num)
        srv_state = {
            "host": host_val,
            "port": port_num,
            "auth_mode": auth_mode_val,
            "headless": headless_val,
            "ui_base_path": ui_base_path,
            "api_mount_path": api_mount_path,
            "users_dir": str(users_dir),
            "admin_username": ia_user,
            "admin_password_sha256": pass_sha,
        }
        server_file.write_text(json.dumps(srv_state), encoding="utf-8")
        return True

    sub = args[0] if args else ""
    unit_arg = next((a for a in reversed(args[1:]) if not a.startswith("-")), "")
    unit = norm_unit(unit_arg) if unit_arg else ""

    if sub in ("daemon-reload", "reset-failed"):
        sys.exit(0)
    if sub == "mask":
        if os.environ.get("AF_TEST_FAIL_MASK") == "1":
            sys.stderr.write(f"Failed to mask unit: mock mask failure for {unit}\n")
            sys.exit(1)
        uf = root / "etc/systemd/system" / unit
        if uf.exists() and not uf.is_symlink():
            sys.stderr.write(f"Failed to mask unit: File {uf} already exists.\n")
            sys.exit(1)
        if uf.is_symlink():
            uf.unlink()
        os.symlink("/dev/null", uf)
        sys.exit(0)
    if sub == "unmask":
        uf = root / "etc/systemd/system" / unit
        if uf.is_symlink() and os.readlink(uf) == "/dev/null":
            uf.unlink()
        sys.exit(0)
    if sub == "enable":
        if is_unit_masked(unit):
            sys.stderr.write(f"Failed to enable unit: Unit file {unit} is masked.\n")
            sys.exit(1)
        enabled.add(unit)
        if "--now" in args:
            if not simulate_dagu_start(unit):
                sys.exit(1)
            running.add(unit)
        save_units()
        sys.exit(0)
    if sub == "disable":
        enabled.discard(unit)
        save_units()
        sys.exit(0)
    if sub == "start":
        if not simulate_dagu_start(unit):
            sys.exit(1)
        running.add(unit)
        save_units()
        sys.exit(0)
    if sub == "restart":
        fail_mode = os.environ.get("AF_TEST_FAIL_RESTART", "")
        if fail_mode == "1":
            sys.exit(1)
        if fail_mode == "once":
            marker = root / ".mock-restart-failed-once"
            if not marker.exists():
                marker.write_text("1", encoding="utf-8")
                sys.exit(1)
        if not simulate_dagu_start(unit):
            sys.exit(1)
        running.add(unit)
        save_units()
        sys.exit(0)
    if sub == "stop":
        if os.environ.get("AF_TEST_FAIL_ROLLBACK_STOP") == "1" and unit == "af-dagu.service":
            stop_cnt_file = root / ".mock-stop-count"
            cnt = int(stop_cnt_file.read_text(encoding="utf-8")) if stop_cnt_file.exists() else 0
            cnt += 1
            stop_cnt_file.write_text(str(cnt), encoding="utf-8")
            if cnt >= 2:
                sys.exit(1)
        running.discard(unit)
        save_units()
        if unit == "af-dagu.service":
            clear_mock_proc()
        if os.environ.get("AF_TEST_CLEAR_USERS_ON_STOP") == "1":
            udir = root / "var/lib/dagu/data/users"
            if udir.is_dir():
                for f in udir.glob("*.json"):
                    f.unlink()
        sys.exit(0)
    if sub == "is-active":
        active = unit in running
        if "--quiet" not in args:
            print("active" if active else "inactive")
        sys.exit(0 if active else 3)
    if sub == "is-enabled":
        en = unit in enabled
        if "--quiet" not in args:
            print("enabled" if en else "disabled")
        sys.exit(0 if en else 1)
    if sub == "show":
        if unit == "dagu.service" and os.environ.get("AF_TEST_UPSTREAM_DAGU_SERVICE") == "1":
            print("LoadState=loaded")
            print("ActiveState=active")
            print("MainPID=5555")
            print("ControlGroup=/system.slice/dagu.service")
            print("NRestarts=0")
            print("UnitFileState=enabled")
            sys.exit(0)
        active = unit in running
        en = unit in enabled
        unit_file = root / "etc/systemd/system" / unit
        load_state = "loaded" if unit_file.exists() else "not-found"
        n_restarts = os.environ.get("AF_TEST_NRESTARTS", "0") if unit == "af-dagu.service" else "0"
        print(f"LoadState={load_state}")
        print(f"ActiveState={'active' if active else 'inactive'}")
        print(f"MainPID={4321 if active else 0}")
        print(f"ControlGroup=/system.slice/{unit}")
        print(f"NRestarts={n_restarts}")
        print(f"UnitFileState={'enabled' if en else 'disabled'}")
        sys.exit(0)
    sys.exit(0)

if command == "curl":
    import urllib.parse as _urlparse
    url = next((a for a in args if a.startswith(("http://", "https://"))), "")
    out_file = None
    write_out = None
    data_binary = None
    cfg_file = None
    resolve_opts = []
    for idx, tok in enumerate(args):
        if tok == "-o" and idx + 1 < len(args):
            out_file = args[idx + 1]
        elif tok == "-w" and idx + 1 < len(args):
            write_out = args[idx + 1]
        elif tok == "--data-binary" and idx + 1 < len(args):
            data_binary = args[idx + 1]
        elif tok == "-K" and idx + 1 < len(args):
            cfg_file = args[idx + 1]
        elif tok == "--resolve" and idx + 1 < len(args):
            resolve_opts.append(args[idx + 1])

    srv_file = root / ".mock-server.json"
    srv = json.loads(srv_file.read_text(encoding="utf-8")) if srv_file.exists() else {}
    expected_mount = srv.get("api_mount_path", "/api/v1")
    url_path = _urlparse.urlparse(url).path

    # Readiness health probes (strictly enforce mounted api_mount_path!)
    if url_path.endswith("/health"):
        probes_file = root / "health-probes.log"
        prev_count = len(probes_file.read_text(encoding="utf-8").splitlines()) if probes_file.exists() else 0
        with probes_file.open("a", encoding="utf-8") as fh:
            fh.write(url + "\n")
        cur_count = prev_count + 1
        if url_path != f"{expected_mount}/health":
            sys.exit(22)
        if os.environ.get("AF_TEST_FAIL_HEALTH") == "1":
            sys.exit(7)
        fail_after = os.environ.get("AF_TEST_FAIL_HEALTH_AFTER", "")
        if fail_after.isdigit() and cur_count > int(fail_after):
            sys.exit(7)
        if os.environ.get("AF_TEST_SABOTAGE_LEGACY_BEFORE_SCRUB") == "1" and cur_count == 2:
            leg_pw = root / "var/lib/dagu/initial-admin.password"
            if leg_pw.exists() and not leg_pw.is_symlink():
                leg_pw.unlink()
                os.symlink(str(root / "etc/dagu/config.yaml"), str(leg_pw))
        if os.environ.get("AF_TEST_CORRUPT_AUTH_SNAPSHOT") == "1" and cur_count == 1:
            for mpath in (root / "opt").glob("dagu.af-backup.*/dagu-auth-state/manifest.json"):
                mpath.write_text("{corrupt-json", encoding="utf-8")
        body = json.dumps({"status": "healthy", "version": state.get("version", "2.30.1")})
        if out_file and out_file != "/dev/null":
            Path(out_file).write_text(body, encoding="utf-8")
        elif out_file != "/dev/null":
            sys.stdout.write(body)
        sys.exit(0)

    # Loopback login API (POST <api_mount>/auth/login)
    if url_path.endswith("/auth/login"):
        raw_body = ""
        if data_binary == "@-":
            raw_body = sys.stdin.read()
        elif data_binary and data_binary.startswith("@"):
            raw_body = Path(data_binary[1:]).read_text(encoding="utf-8")
        elif data_binary:
            raw_body = data_binary
        parsed = json.loads(raw_body) if raw_body else {}
        forced_code = os.environ.get("AF_TEST_FAIL_LOGIN_CODE", "")
        if forced_code == "conn":
            sys.exit(7)
        pw_sha = hashlib.sha256(parsed.get("password", "").encode("utf-8")).hexdigest()
        if url_path != f"{expected_mount}/auth/login":
            http_code = "404"
            resp_body = json.dumps({"code": "not_found", "message": "Wrong base path"})
        elif forced_code:
            http_code = forced_code
            resp_body = json.dumps({"code": "error", "message": "Forced login failure"})
        elif parsed.get("username") == srv.get("admin_username") and pw_sha == srv.get("admin_password_sha256"):
            http_code = "200"
            resp_body = json.dumps({
                "token": "mock.jwt.token.1234567890",
                "expiresAt": "2026-12-31T00:00:00Z",
                "user": {"id": "00000000-0000-0000-0000-000000000001", "username": parsed.get("username"), "role": "admin"},
            })
        else:
            http_code = "401"
            resp_body = json.dumps({"code": "unauthorized", "message": "Invalid username or password"})
        with (root / "auth-calls.jsonl").open("a", encoding="utf-8") as fh:
            fh.write(json.dumps({
                "action": "login",
                "url": url,
                "resolve": resolve_opts,
                "username": parsed.get("username"),
                "password_sha256": pw_sha,
                "http_code": http_code,
            }) + "\n")
        if out_file and out_file != "/dev/null":
            Path(out_file).write_text(resp_body, encoding="utf-8")
        elif out_file != "/dev/null":
            sys.stdout.write(resp_body)
        if write_out == "%{http_code}":
            sys.stdout.write(http_code)
        sys.exit(0)

    # Loopback change-password API (POST <api_mount>/auth/change-password)
    if url_path.endswith("/auth/change-password"):
        raw_body = ""
        if data_binary == "@-":
            raw_body = sys.stdin.read()
        elif data_binary and data_binary.startswith("@"):
            raw_body = Path(data_binary[1:]).read_text(encoding="utf-8")
        elif data_binary:
            raw_body = data_binary
        parsed = json.loads(raw_body) if raw_body else {}
        hdr_ok = False
        hdr_mode = None
        if cfg_file:
            cf = Path(cfg_file)
            if cf.is_file():
                hdr_mode = stat.S_IMODE(cf.stat().st_mode)
                if "Authorization: Bearer mock.jwt.token.1234567890" in cf.read_text(encoding="utf-8"):
                    hdr_ok = True
        forced_code = os.environ.get("AF_TEST_FAIL_CHANGE_PASSWORD_CODE", "")
        if forced_code == "conn":
            sys.exit(7)
        cur_sha = hashlib.sha256(parsed.get("currentPassword", "").encode("utf-8")).hexdigest()
        new_pw = parsed.get("newPassword", "")
        new_sha = hashlib.sha256(new_pw.encode("utf-8")).hexdigest()
        if url_path != f"{expected_mount}/auth/change-password":
            http_code = "404"
            resp_body = json.dumps({"code": "not_found", "message": "Wrong base path"})
        elif forced_code:
            http_code = forced_code
            resp_body = json.dumps({"code": "error", "message": "Forced change-password failure"})
        elif not hdr_ok:
            http_code = "401"
            resp_body = json.dumps({"code": "unauthorized", "message": "Missing or invalid Bearer token"})
        elif cur_sha != srv.get("admin_password_sha256"):
            http_code = "401"
            resp_body = json.dumps({"code": "unauthorized", "message": "Current password is incorrect"})
        elif len(new_pw) < 8:
            http_code = "400"
            resp_body = json.dumps({"code": "bad_request", "message": "New password too short"})
        else:
            http_code = "200"
            resp_body = json.dumps({"message": "Password changed successfully"})
            srv["admin_password_sha256"] = new_sha
            srv_file.write_text(json.dumps(srv), encoding="utf-8")
        with (root / "auth-calls.jsonl").open("a", encoding="utf-8") as fh:
            fh.write(json.dumps({
                "action": "change-password",
                "url": url,
                "resolve": resolve_opts,
                "current_password_sha256": cur_sha,
                "new_password_sha256": new_sha,
                "auth_header_ok": hdr_ok,
                "hdr_file_mode": hdr_mode,
                "http_code": http_code,
            }) + "\n")
        if out_file and out_file != "/dev/null":
            Path(out_file).write_text(resp_body, encoding="utf-8")
        elif out_file != "/dev/null":
            sys.stdout.write(resp_body)
        if write_out == "%{http_code}":
            sys.stdout.write(http_code)
        sys.exit(0)

    # Independent upstream user count helper for curl endpoints (UI + /auth/setup)
    def _count_upstream_users(udir):
        import datetime as _dt
        import re as _re2
        if not udir.is_dir():
            return 0
        rfc3339_pat = _re2.compile(
            r"^(\d{4})-(\d{2})-(\d{2})T(\d{2}):(\d{2}):(\d{2})(?:\.(\d{1,9}))?(Z|[+-]\d{2}:\d{2})$"
        )
        def _valid_ts(val):
            if not isinstance(val, str):
                return False
            m = rfc3339_pat.match(val)
            if not m:
                return False
            tz = m.group(8)
            if tz != "Z" and (int(tz[1:3]) > 23 or int(tz[4:6]) > 59):
                return False
            try:
                _dt.datetime(*(int(m.group(i)) for i in range(1, 7)))
            except ValueError:
                return False
            return True
        str_fields = {
            "id", "username", "password_hash", "role", "auth_provider",
            "oidc_issuer", "oidc_subject", "trusted_proxy_source", "trusted_proxy_user",
        }
        time_fields = {"created_at", "updated_at", "password_changed_at"}
        cnt = 0
        for dirpath, dirnames, filenames in os.walk(udir, followlinks=False):
            dirnames[:] = [
                d for d in dirnames
                if d != ".dagu_record_locks"
                and d != ".dagu_lock"
                and not d.startswith(".dagu_lock.releasing.")
            ]
            for fname in sorted(filenames):
                if not fname.endswith(".json"):
                    continue
                f = Path(dirpath) / fname
                if f.is_symlink() or not f.is_file():
                    continue
                try:
                    doc = json.loads(f.read_text(encoding="utf-8"))
                except Exception:
                    continue
                if doc is None:
                    cnt += 1
                    continue
                if not isinstance(doc, dict):
                    continue
                ok = True
                for k, v in doc.items():
                    lk = k.lower()
                    if v is None:
                        continue
                    if lk in str_fields and not isinstance(v, str):
                        ok = False
                        break
                    if lk in time_fields and not _valid_ts(v):
                        ok = False
                        break
                    if lk == "is_disabled" and not isinstance(v, bool):
                        ok = False
                        break
                    if lk == "workspace_access" and not isinstance(v, dict):
                        ok = False
                        break
                    if lk == "project_grants" and not isinstance(v, list):
                        ok = False
                        break
                if ok:
                    cnt += 1
        return cnt

    # First-admin setup API (POST <api_mount>/auth/setup) matching upstream Dagu v2.30.1
    if url_path.endswith("/auth/setup"):
        payload_mode = None
        parsed = {}
        if data_binary == "@-":
            raw_body = sys.stdin.read()
            parsed = json.loads(raw_body) if raw_body else {}
        elif data_binary and data_binary.startswith("@"):
            p = Path(data_binary[1:])
            payload_mode = stat.S_IMODE(p.stat().st_mode)
            parsed = json.loads(p.read_text(encoding="utf-8"))
        elif data_binary:
            parsed = json.loads(data_binary)
        users_dir = Path(srv.get("users_dir", str(root / "var/lib/dagu/data/users")))
        user_cnt = _count_upstream_users(users_dir)
        auth_mode_val = srv.get("auth_mode", "builtin")
        forced_code = os.environ.get("AF_TEST_FAIL_SETUP_CODE", "")
        if forced_code == "conn":
            sys.exit(7)
        if forced_code == "timeout_created":
            users_dir.mkdir(parents=True, exist_ok=True)
            uname_t = parsed.get("username", "") if isinstance(parsed, dict) else ""
            user_doc = {
                "id": "00000000-0000-0000-0000-000000000098",
                "username": uname_t,
                "role": "admin",
            }
            (users_dir / "00000000-0000-0000-0000-000000000098.json").write_text(
                json.dumps(user_doc), encoding="utf-8"
            )
            with (root / "setup-calls.jsonl").open("a", encoding="utf-8") as fh:
                fh.write(json.dumps({
                    "url": url,
                    "resolve": resolve_opts,
                    "username": uname_t,
                    "password_len": len(parsed.get("password", "")) if isinstance(parsed, dict) else 0,
                    "payload_mode": payload_mode,
                    "http_code": "000",
                }) + "\n")
            sys.exit(28)
        uname_in = parsed.get("username", "") if isinstance(parsed, dict) else ""
        pw_in = parsed.get("password", "") if isinstance(parsed, dict) else ""
        if url_path != f"{expected_mount}/auth/setup":
            http_code = "404"
            resp_body = json.dumps({"code": "not_found", "message": "Wrong base path"})
        elif forced_code:
            http_code = forced_code
            forced_body = os.environ.get("AF_TEST_FAIL_SETUP_BODY")
            resp_body = forced_body if forced_body is not None else json.dumps({"code": "error", "message": "forced failure"})
        elif not isinstance(uname_in, str) or len(uname_in) < 1 or not isinstance(pw_in, str) or len(pw_in) < 8:
            # OpenAPI SetupRequest validation runs before Setup() handler.
            http_code = "400"
            resp_body = json.dumps({"code": "bad_request", "message": "OpenAPI schema validation failed"})
        elif auth_mode_val != "builtin":
            http_code = "403"
            resp_body = json.dumps({"code": "forbidden", "message": "Authentication is not enabled"})
        elif user_cnt > 0 and os.environ.get("AF_TEST_FORCE_SETUP_OPEN") != "1":
            http_code = "403"
            resp_body = json.dumps({"code": "forbidden", "message": "Setup has already been completed"})
        elif len(pw_in.encode("utf-8")) > 72 and os.environ.get("AF_TEST_ALLOW_LONG_PASSWORD_SETUP") != "1":
            # Matches Go bcrypt.GenerateFromPassword ErrPasswordTooLong: fails without creating user!
            http_code = "500"
            resp_body = json.dumps({"code": "internal_error", "message": "bcrypt: password length exceeds 72 bytes"})
        else:
            users_dir.mkdir(parents=True, exist_ok=True)
            user_doc = {
                "id": "00000000-0000-0000-0000-000000000099",
                "username": uname_in,
                "role": "admin",
            }
            (users_dir / "00000000-0000-0000-0000-000000000099.json").write_text(
                json.dumps(user_doc), encoding="utf-8"
            )
            http_code = "200"
            resp_body = json.dumps({"token": "MOCK-JWT-SECRET-TOKEN-999", "user": user_doc})
        with (root / "setup-calls.jsonl").open("a", encoding="utf-8") as fh:
            fh.write(json.dumps({
                "url": url,
                "resolve": resolve_opts,
                "username": uname_in,
                "password_len": len(pw_in) if isinstance(pw_in, str) else 0,
                "password_sha256": hashlib.sha256(pw_in.encode("utf-8")).hexdigest() if isinstance(pw_in, str) else "",
                "payload_mode": payload_mode,
                "http_code": http_code,
            }) + "\n")
        if out_file and out_file != "/dev/null":
            Path(out_file).write_text(resp_body, encoding="utf-8")
        elif out_file != "/dev/null":
            sys.stdout.write(resp_body)
        if write_out == "%{http_code}":
            sys.stdout.write(http_code)
        sys.exit(0)

    # UI index page (GET <base_path>/ or <base_path>) matching upstream Dagu v2.30.1 templates/base.gohtml
    if url.startswith("http://") and not url.startswith("https://"):
        if os.environ.get("AF_TEST_UI_CONN_FAIL") == "1":
            sys.exit(7)
        ui_base = srv.get("ui_base_path", "")
        auth_mode_val = srv.get("auth_mode", "builtin")
        users_dir = Path(srv.get("users_dir", str(root / "var/lib/dagu/data/users")))
        user_cnt = _count_upstream_users(users_dir)
        setup_req = "true" if ((auth_mode_val == "builtin" and user_cnt == 0) or os.environ.get("AF_TEST_FORCE_SETUP_OPEN") == "1") else "false"
        rendered_mode = os.environ.get("AF_TEST_UI_AUTH_MODE", auth_mode_val)
        forced_ui_code = os.environ.get("AF_TEST_UI_HTTP_CODE", "")
        if os.environ.get("AF_TEST_UI_REDIRECT_SLASH") == "1" and ui_base and url_path == f"{ui_base}/":
            http_code = "301"
            resp_body = ""
        elif srv.get("headless"):
            http_code = "404"
            resp_body = "404 page not found\n"
        elif forced_ui_code:
            http_code = forced_ui_code
            resp_body = os.environ.get("AF_TEST_UI_BODY", "forced ui error")
        elif os.environ.get("AF_TEST_UI_MARKERS_MISSING") == "1":
            http_code = "200"
            resp_body = "<!DOCTYPE html><html><body><div id=\"root\"></div></body></html>"
        elif os.environ.get("AF_TEST_UI_DUPLICATE_MARKERS") == "1":
            http_code = "200"
            resp_body = (
                f'authMode: "{rendered_mode}",\n'
                f'setupRequired: "false" === "true",\n'
                f'setupRequired: "false" === "true",\n'
            )
        elif os.environ.get("AF_TEST_UI_OVERSIZED") == "1":
            http_code = "200"
            pad = "<!-- " + ("X" * (2 * 1024 * 1024)) + " -->\n"
            resp_body = (
                "<!DOCTYPE html>\n<html lang=\"en\"><head>" + pad + "<script>\n"
                "function getConfig() {\n"
                "  return {\n"
                f'    authMode: "{rendered_mode}",\n'
                f'    setupRequired: "{setup_req}" === "true",\n'
                "  };\n"
                "}\n</script></head><body><div id=\"root\"></div></body></html>\n"
            )
        elif os.environ.get("AF_TEST_UI_INLINE_SETUP_TRUE") == "1":
            http_code = "200"
            resp_body = (
                "<!DOCTYPE html>\n<html lang=\"en\"><head><script>\n"
                'window.__cfg = { authMode: "builtin", setupRequired: "true" };\n'
                "</script></head><body><div id=\"root\"></div></body></html>\n"
            )
        else:
            http_code = "200"
            ws_desc = os.environ.get("AF_TEST_UI_WORKSPACE_DESC", "")
            ws_line = ""
            if ws_desc:
                # Match upstream base.gohtml: {{ js initialWorkspacesJSON }} escapes quotes & newlines,
                # leaving letters and colons intact in a single-line JS string literal.
                ws_json = json.dumps([{"id": "ws-1", "name": "prod", "description": ws_desc}])
                js_escaped = (
                    ws_json.replace("\\", "\\\\")
                    .replace('"', '\\"')
                    .replace("\n", "\\n")
                    .replace("\r", "\\r")
                )
                ws_line = f'    initialWorkspaces: JSON.parse("{js_escaped}"),\n'
            resp_body = (
                "<!DOCTYPE html>\n<html lang=\"en\"><head><script>\n"
                "function getConfig() {\n"
                "  return {\n"
                f'    authMode: "{rendered_mode}",\n'
                f'    setupRequired: "{setup_req}" === "true",\n'
                f'{ws_line}'
                "  };\n"
                "}\n</script></head><body><div id=\"root\"></div></body></html>\n"
            )
        with (root / "ui-checks.jsonl").open("a", encoding="utf-8") as fh:
            fh.write(json.dumps({
                "url": url,
                "resolve": resolve_opts,
                "http_code": http_code,
                "auth_mode": rendered_mode,
                "setup_required": setup_req,
            }) + "\n")
        if out_file and out_file != "/dev/null":
            Path(out_file).write_text(resp_body, encoding="utf-8")
        elif out_file != "/dev/null":
            sys.stdout.write(resp_body)
        if write_out == "%{http_code}":
            sys.stdout.write(http_code)
        sys.exit(0)

    version = state.get("version", "2.30.1")

    # GitHub latest redirect discovery
    if url == "https://github.com/dagucloud/dagu/releases/latest":
        if os.environ.get("AF_TEST_FAIL_GITHUB_API") == "1":
            sys.exit(22)
        if write_out == "%{url_effective}":
            sys.stdout.write(f"https://github.com/dagucloud/dagu/releases/tag/v{version}")
        sys.exit(0)

    # GitHub API release metadata
    if url.startswith("https://api.github.com/repos/dagucloud/dagu/releases/"):
        if os.environ.get("AF_TEST_FAIL_GITHUB_API") == "1":
            sys.exit(22)
        mode = state.get("checksum_mode", "checksums_txt")
        req_ver = version
        if "/releases/tags/v" in url:
            req_ver = url.rsplit("/releases/tags/v", 1)[-1]
        asset_name = state.get("asset_name", f"dagu_{req_ver}_linux_amd64.tar.gz")
        tar_path = root / "releases" / asset_name
        digest = hashlib.sha256(tar_path.read_bytes()).hexdigest() if tar_path.exists() else ""
        asset = {
            "name": asset_name,
            "browser_download_url": f"https://github.com/dagucloud/dagu/releases/download/v{req_ver}/{asset_name}",
        }
        if mode == "api_digest":
            asset["digest"] = f"sha256:{digest}"
        payload = json.dumps({"tag_name": f"v{req_ver}", "assets": [asset]})
        if out_file and out_file != "/dev/null":
            Path(out_file).write_text(payload, encoding="utf-8")
        else:
            sys.stdout.write(payload)
        sys.exit(0)

    # Release tarball download
    if url.endswith(".tar.gz"):
        asset_name = url.rsplit("/", 1)[-1]
        src = root / "releases" / asset_name
        if not src.exists():
            sys.exit(22)
        if out_file:
            shutil.copyfile(src, out_file)
        else:
            sys.stdout.buffer.write(src.read_bytes())
        sys.exit(0)

    # checksums.txt download
    if url.endswith("/checksums.txt"):
        mode = state.get("checksum_mode", "checksums_txt")
        if mode in ("missing", "api_digest"):
            sys.exit(22)
        asset_name = state.get("asset_name", f"dagu_{version}_linux_amd64.tar.gz")
        tar_path = root / "releases" / asset_name
        digest = hashlib.sha256(tar_path.read_bytes()).hexdigest()
        if mode == "mismatch":
            digest = "0" * 64
        content = f"{digest}  {asset_name}\n"
        if out_file:
            Path(out_file).write_text(content, encoding="utf-8")
        else:
            sys.stdout.write(content)
        sys.exit(0)

    # Any other checksum URL -> 404
    sys.exit(22)

raise RuntimeError(f"Unhandled mock command: {command} {args}")
'''


@unittest.skipUnless(os.name == "posix" and shutil.which("bash"), "Requires Linux Bash")
class DaguInstallerTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory(prefix="af-dagu-test-", dir="/var/tmp")
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)

        for rel in (
            "mock-bin",
            "opt/AetherFlow/packages",
            "etc/systemd/system",
            "var/log/aetherflow",
            "var/backups",
            "var/tmp",
            "install",
            "home",
            "releases",
        ):
            (self.root / rel).mkdir(parents=True, exist_ok=True)

        # Stage real common.sh + lib/*.sh and rebase absolute host paths into self.root.
        pkg_dir = self.root / "opt/AetherFlow/packages"
        stage_common_sh_into(pkg_dir, root=ROOT)
        path_map = [
            ("/etc/systemd/system", str(self.root / "etc/systemd/system")),
            ("/etc/Swizzin", str(self.root / "etc/Swizzin")),
            ("/etc/dagu", str(self.root / "etc/dagu")),
            ("/var/backups", str(self.root / "var/backups")),
            ("/var/log/aetherflow", str(self.root / "var/log/aetherflow")),
            ("/var/lib/aetherflow", str(self.root / "var/lib/aetherflow")),
            ("/var/lib/dagu", str(self.root / "var/lib/dagu")),
            ("/opt/dagu", str(self.root / "opt/dagu")),
            ("/home/", str(self.root / "home") + "/"),
            ("/install", str(self.root / "install")),
        ]
        for sh_file in [pkg_dir / "common.sh", *(pkg_dir / "lib").glob("*.sh")]:
            rebased = replace_paths_once(sh_file.read_text(encoding="utf-8"), path_map)
            sh_file.write_text(rebased, encoding="utf-8")

        # Override PATH and require_root in staged common.sh so mock shims always
        # shadow host binaries (common.sh otherwise prepends /usr/sbin:/usr/bin).
        common_path = pkg_dir / "common.sh"
        common_text = common_path.read_text(encoding="utf-8")
        common_text = common_text.replace(
            'export PATH="/usr/local/nodejs/bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin:${PATH:-}"',
            f'export PATH="{self.root / "mock-bin"}:/usr/bin:/bin"',
        )
        common_text += f'\nexport PATH="{self.root / "mock-bin"}:$PATH"\nrequire_root() {{ :; }}\n'
        common_path.write_text(common_text, encoding="utf-8")

        # Install mock commands on PATH (with tiny /bin/sh fast-paths for hot mocks).
        py_mock = self.root / "mock-bin" / "_py_mock"
        py_mock.write_text(MOCK_HOST_COMMAND, encoding="utf-8")
        py_mock.chmod(0o755)
        for name in (
            "dpkg",
            "getent",
            "groupdel",
            "id",
            "useradd",
            "userdel",
        ):
            shim = self.root / "mock-bin" / name
            shim.write_text(MOCK_HOST_COMMAND, encoding="utf-8")
            shim.chmod(0o755)

        systemctl_shim = self.root / "mock-bin" / "systemctl"
        systemctl_shim.write_text(
            '#!/bin/sh\n'
            'case "${1:-}" in\n'
            '  daemon-reload|reset-failed) exit 0 ;;\n'
            '  is-active)\n'
            '    if [ "${2:-}" = "--quiet" ] && [ -n "${3:-}" ]; then\n'
            '      u="$3"\n'
            '      case "$u" in *.service|*.timer|*.socket) ;; *) u="${u}.service" ;; esac\n'
            '      if [ -f "${AF_TEST_ROOT}/.mock-running.json" ] && grep -Fq "\\"${u}\\"" "${AF_TEST_ROOT}/.mock-running.json"; then\n'
            '        exit 0\n'
            '      fi\n'
            '      exit 3\n'
            '    fi\n'
            '    ;;\n'
            'esac\n'
            'AF_MOCK_CMD=systemctl exec "${AF_TEST_ROOT}/mock-bin/_py_mock" "$@"\n',
            encoding="utf-8",
        )
        systemctl_shim.chmod(0o755)

        curl_shim = self.root / "mock-bin" / "curl"
        curl_shim.write_text(
            '#!/bin/sh\n'
            'if [ "${AF_TEST_FAIL_HEALTH:-}" = "1" ] || [ -n "${AF_TEST_FAIL_HEALTH_AFTER:-}" ]; then\n'
            '  url=""\n'
            '  for a in "$@"; do\n'
            '    case "$a" in http://*|https://*) url="$a" ;; esac\n'
            '  done\n'
            '  case "$url" in\n'
            '    */health)\n'
            '      pf="${AF_TEST_ROOT}/health-probes.log"\n'
            '      if [ "${AF_TEST_FAIL_HEALTH:-}" = "1" ]; then\n'
            '        printf "%s\\n" "$url" >> "$pf"\n'
            '        exit 7\n'
            '      fi\n'
            '      cnt=0\n'
            '      [ -f "$pf" ] && cnt=$(wc -l < "$pf")\n'
            '      if [ "$cnt" -ge "${AF_TEST_FAIL_HEALTH_AFTER}" ]; then\n'
            '        printf "%s\\n" "$url" >> "$pf"\n'
            '        exit 7\n'
            '      fi\n'
            '      ;;\n'
            '  esac\n'
            'fi\n'
            'AF_MOCK_CMD=curl exec "${AF_TEST_ROOT}/mock-bin/_py_mock" "$@"\n',
            encoding="utf-8",
        )
        curl_shim.chmod(0o755)
        # Fast /bin/sh shims for hot/trivial host commands.
        for name, body in (
            ("sleep", "#!/bin/sh\nexit 0\n"),
            ("apt-get", '#!/bin/sh\nprintf "%s\\n" "$*" >> "${AF_TEST_ROOT}/apt-get.log"\nexit 0\n'),
            ("chown", '#!/bin/sh\nprintf "%s\\n" "$*" >> "${AF_TEST_ROOT}/chown.log"\nexit 0\n'),
            (
                "uname",
                '#!/bin/sh\nif [ "${1:-}" = "-m" ]; then printf "%s\\n" "${AF_TEST_UNAME_M:-x86_64}"; else printf "Linux\\n"; fi\n',
            ),
            (
                "df",
                '#!/bin/sh\navail="${AF_TEST_DF_AVAIL_KB:-10485760}"\n'
                'case "$*" in\n'
                '  *-PT*) printf "Filesystem Type 1024-blocks Used Available Capacity Mounted on\\n/dev/mock ext4 10485760 1000000 %s 10%% /\\n" "$avail" ;;\n'
                '  *-Pk*) printf "Filesystem 1024-blocks Used Available Capacity Mounted on\\n/dev/mock 10485760 1000000 %s 10%% /\\n" "$avail" ;;\n'
                '  *-Pi*) printf "Filesystem Inodes IUsed IFree IUse%% Mounted on\\n/dev/mock 1000000 1000 999000 1%% /\\n" ;;\n'
                '  *) printf "Filesystem 1024-blocks Used Available Capacity Mounted on\\n/dev/mock 10485760 1000000 %s 10%% /\\n" "$avail" ;;\n'
                'esac\n'
                'exit 0\n',
            ),
        ):
            shim = self.root / "mock-bin" / name
            shim.write_text(body, encoding="utf-8")
            shim.chmod(0o755)

        self.app_dir = self.root / "opt/dagu"
        self.config_dir = self.root / "etc/dagu"
        self.config_file = self.config_dir / "config.yaml"
        self.token_file = self.config_dir / "token.secret"
        self.initial_admin_pass_file = self.config_dir / ".initial-admin.password"
        self.account_marker = self.config_dir / ".af-account-created"
        self.rollback_mask_marker = self.config_dir / ".af-rollback-masked"
        self.data_dir = self.root / "var/lib/dagu"
        self.dags_dir = self.data_dir / "dags"
        self.runtime_data_dir = self.data_dir / "data"
        self.users_dir = self.runtime_data_dir / "users"
        self.auth_dir = self.runtime_data_dir / "auth"
        self.apikeys_dir = self.runtime_data_dir / "apikeys"
        self.service_accounts_dir = self.runtime_data_dir / "service-accounts"
        self.workspaces_dir = self.runtime_data_dir / "workspaces"
        self.logs_dir = self.data_dir / "logs"
        self.legacy_admin_pass_file = self.data_dir / "initial-admin.password"
        self.unit_file = self.root / "etc/systemd/system/af-dagu.service"
        self.lock_file = self.root / "install/.dagu.lock"
        self.retained_file = self.root / "install/.dagu.retained"

        self.prepare_release("2.30.1")

    def prepare_release(self, version, arch="linux_amd64", checksum_mode="checksums_txt", include_binary=True):
        asset_name = f"dagu_{version}_{arch}.tar.gz"
        tar_path = self.root / "releases" / asset_name
        binary_payload = f"#!/bin/sh\necho {version}\n".encode("utf-8")
        members = [
            ("LICENSE", b"GPL-3.0-or-later\n", 0o644),
            ("README.md", b"# Dagu\n", 0o644),
            ("THIRD-PARTY-NOTICES.txt", b"notices\n", 0o644),
        ]
        if include_binary:
            members.insert(0, ("dagu", binary_payload, 0o755))
        with tarfile.open(tar_path, "w:gz") as tf:
            for fname, payload, mode in members:
                ti = tarfile.TarInfo(fname)
                ti.size = len(payload)
                ti.mode = mode
                tf.addfile(ti, io.BytesIO(payload))
        state = {
            "version": version,
            "asset_name": asset_name,
            "checksum_mode": checksum_mode,
        }
        (self.root / ".mock-state.json").write_text(json.dumps(state), encoding="utf-8")
        return tar_path

    def run_script(self, kind="install", **extra_env):
        src_path = ROOT / f"packages/package/{kind}/{kind}package-dagu"
        path_map = [
            ("/opt/AetherFlow/current/packages/common.sh", str(self.root / "opt/AetherFlow/packages/common.sh")),
            ("/opt/AetherFlow/packages/common.sh", str(self.root / "opt/AetherFlow/packages/common.sh")),
            ("/opt/dagu", str(self.root / "opt/dagu")),
            ("/etc/dagu", str(self.root / "etc/dagu")),
            ("/var/lib/dagu", str(self.root / "var/lib/dagu")),
            ("/var/log/aetherflow", str(self.root / "var/log/aetherflow")),
            ("/var/tmp", str(self.root / "var/tmp")),
            ("/etc/systemd/system", str(self.root / "etc/systemd/system")),
            ("/install", str(self.root / "install")),
        ]
        rebased = replace_paths_once(src_path.read_text(encoding="utf-8"), path_map)
        script_path = self.root / f"{kind}package-dagu"
        script_path.write_text(rebased, encoding="utf-8")
        script_path.chmod(0o755)

        # Hermetic environment built strictly from allowlist.
        env = {k: os.environ[k] for k in ENV_ALLOWLIST if k in os.environ}
        env.update(
            {
                "PATH": f"{self.root / 'mock-bin'}:/usr/bin:/bin",
                "HOME": str(self.root / "home"),
                "LANG": "C.UTF-8",
                "LC_ALL": "C.UTF-8",
                "TMPDIR": str(self.root / "var/tmp"),
                "AF_TEST_ROOT": str(self.root),
                "AF_REPO_ROOT": str(ROOT),
                "AF_JOB_SCRATCH_ROOT": str(self.root / "var/tmp"),
                "AF_PROC_ROOT": str(self.root / "proc"),
                "AF_DAGU_UNIT_SEARCH_DIRS": str(self.root / "etc/systemd/system"),
                "AF_TEST_DF_AVAIL_KB": "10485760",
                "AF_CERTBOT_SYNC_BIN": str(self.root / "nonexistent-certbot-sync"),
                "AETHERFLOW_SKIP_ENV_FILES": "1",
                "AETHERFLOW_MASTER_CREDS_FILE": str(self.root / "var/lib/aetherflow/.master.creds"),
                "LOCK_DIR": str(self.root / "install"),
                "LOGFILE": str(self.root / f"var/log/aetherflow/{kind}-dagu.log"),
                "MASTER_USER": "admin",
                "MASTER_PASS": "SuperSecretPass123",
            }
        )
        for key, val in extra_env.items():
            if val is None:
                env.pop(key, None)
            else:
                env[key] = val
        return subprocess.run(
            ["bash", str(script_path)],
            env=env,
            capture_output=True,
            text=True,
            timeout=SUBPROCESS_TIMEOUT,
        )

    def commands(self):
        cmd_log = self.root / "commands.jsonl"
        if not cmd_log.exists():
            return []
        return [json.loads(line) for line in cmd_log.read_text(encoding="utf-8").splitlines() if line.strip()]

    def setup_calls(self):
        path = self.root / "setup-calls.jsonl"
        if not path.exists():
            return []
        return [json.loads(line) for line in path.read_text(encoding="utf-8").splitlines() if line.strip()]

    def ui_checks(self):
        path = self.root / "ui-checks.jsonl"
        if not path.exists():
            return []
        return [json.loads(line) for line in path.read_text(encoding="utf-8").splitlines() if line.strip()]

    def assert_setup_only_probed_closed(self):
        # Primary check is read-only GET <base_path>/ verifying setupRequired="false";
        # no POST to /auth/setup should be issued when UI markers confirm setup is closed.
        uchecks = self.ui_checks()
        self.assertTrue(uchecks, "Expected post-readiness read-only UI setup-closed check")
        self.assertEqual(uchecks[-1]["http_code"], "200")
        self.assertEqual(uchecks[-1]["setup_required"], "false")
        self.assertEqual(self.setup_calls(), [], "Expected zero POST /auth/setup calls when UI markers confirm closed")

    def apt_get_calls(self):
        path = self.root / "apt-get.log"
        if not path.exists():
            return []
        return [line for line in path.read_text(encoding="utf-8").splitlines() if line.strip()]

    def auth_calls(self):
        path = self.root / "auth-calls.jsonl"
        if not path.exists():
            return []
        return [json.loads(line) for line in path.read_text(encoding="utf-8").splitlines() if line.strip()]

    def assert_secret_absent_under_root(self, secret):
        secret_bytes = secret.encode("utf-8")
        for dirpath, _, filenames in os.walk(self.root, followlinks=False):
            for fname in filenames:
                fpath = Path(dirpath) / fname
                if fpath.is_symlink() or not fpath.is_file():
                    continue
                data = fpath.read_bytes()
                self.assertNotIn(secret_bytes, data, f"Secret leaked into file: {fpath}")

    def start_snapshots(self):
        path = self.root / "start-snapshots.jsonl"
        if not path.exists():
            return []
        return [json.loads(line) for line in path.read_text(encoding="utf-8").splitlines() if line.strip()]

    def chown_calls(self):
        path = self.root / "chown.log"
        if not path.exists():
            return []
        return [line for line in path.read_text(encoding="utf-8").splitlines() if line.strip()]

    def install_log(self):
        log_path = self.root / "var/log/aetherflow/install-dagu.log"
        return log_path.read_text(encoding="utf-8") if log_path.exists() else ""

    def seed_mock_account(self, user="dagu", uid=999, gid=999, group="dagu", groups=None, group_members=None):
        users_file = self.root / ".mock-users.json"
        groups_file = self.root / ".mock-groups.json"
        users = json.loads(users_file.read_text(encoding="utf-8")) if users_file.exists() else {}
        grps = json.loads(groups_file.read_text(encoding="utf-8")) if groups_file.exists() else {}
        users[user] = {"uid": uid, "gid": gid, "group": group, "groups": groups or [group]}
        grps[group] = {"gid": gid, "members": list(group_members or [])}
        users_file.write_text(json.dumps(users), encoding="utf-8")
        groups_file.write_text(json.dumps(grps), encoding="utf-8")

    def seed_mock_group(self, group="dagu", gid=995, members=None):
        groups_file = self.root / ".mock-groups.json"
        grps = json.loads(groups_file.read_text(encoding="utf-8")) if groups_file.exists() else {}
        grps[group] = {"gid": gid, "members": list(members or [])}
        groups_file.write_text(json.dumps(grps), encoding="utf-8")

    def test_fresh_install_default_port_checksum_config_unit_and_no_secret_leaks(self):
        result = self.run_script("install", AETHERFLOW_BASE_DOMAIN="example.test")
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)

        # Progress milestones and lock
        self.assertIn("[PROGRESS:10]", result.stdout)
        self.assertIn("[PROGRESS:90]", result.stdout)
        self.assertIn("[PROGRESS:100]", result.stdout)
        self.assertTrue(self.lock_file.exists())

        # Binary and version receipt
        binary = self.app_dir / "dagu"
        self.assertTrue(binary.is_file())
        self.assertEqual(binary.stat().st_mode & 0o777, 0o755)
        self.assertEqual((self.app_dir / ".af-version").read_text(encoding="utf-8").strip(), "2.30.1")

        # Empty DAGs directory (no privileged examples shipped)
        self.assertTrue(self.dags_dir.is_dir())
        self.assertEqual(list(self.dags_dir.iterdir()), [])

        # Config and secret live in /etc/dagu with 0750/0640 permissions; no plaintext password file
        self.assertEqual(self.config_dir.stat().st_mode & 0o777, 0o750)
        self.assertEqual(self.config_file.stat().st_mode & 0o777, 0o640)
        self.assertEqual(self.token_file.stat().st_mode & 0o777, 0o640)
        self.assertEqual(self.account_marker.stat().st_mode & 0o777, 0o600)
        self.assertIn("group_created=1", self.account_marker.read_text(encoding="utf-8"))
        self.assertEqual(self.data_dir.stat().st_mode & 0o777, 0o750)
        self.assertFalse(self.legacy_admin_pass_file.exists())
        self.assertFalse(self.initial_admin_pass_file.exists())
        self.assertFalse((self.config_dir / "initial-admin.password").exists())
        self.assertFalse((self.data_dir / "config.yaml").exists())
        self.assertFalse((self.data_dir / "token.secret").exists())

        cfg = self.config_file.read_text(encoding="utf-8")
        self.assertIn('host: "127.0.0.1"', cfg)
        self.assertIn("port: 8462", cfg)
        self.assertIn('base_path: ""', cfg)
        self.assertIn('public_url: "https://dagu.example.test"', cfg)
        self.assertIn("skip_examples: true", cfg)
        self.assertIn("allow_web_upgrade: false", cfg)
        self.assertIn("enabled: false", cfg)
        self.assertIn('mode: "builtin"', cfg)
        self.assertIn(f'secret_file: "{self.token_file}"', cfg)
        self.assertNotIn("initial_admin", cfg)
        self.assertNotIn("password_file", cfg)

        token_val = self.token_file.read_text(encoding="utf-8").strip()
        self.assertEqual(len(token_val), 64)

        # Admin auto-provisioned via initial_admin + short-lived 0640 password_file containing ONLY
        # a random one-time bootstrap password (NEVER MASTER_PASS), then initial_admin and password_file
        # removed and password rotated to MASTER_PASS via loopback login + change-password API;
        # /auth/setup was only probed as a non-creating closed check returning HTTP 403.
        self.assert_setup_only_probed_closed()
        self.assertTrue(
            any("python3-yaml" in line for line in self.apt_get_calls()),
            f"Expected python3-yaml in apt-get install calls: {self.apt_get_calls()}",
        )
        snaps = self.start_snapshots()
        self.assertEqual(len(snaps), 1)
        self.assertTrue(snaps[0]["has_initial_admin"])
        self.assertEqual(snaps[0]["username"], "admin")
        self.assertEqual(snaps[0]["password_file"], str(self.initial_admin_pass_file))
        self.assertTrue(snaps[0]["password_file_exists"])
        self.assertEqual(snaps[0]["password_file_mode"], 0o640)
        master_sha = hashlib.sha256(b"SuperSecretPass123").hexdigest()
        self.assertIsNotNone(snaps[0]["password_sha256"])
        self.assertNotEqual(snaps[0]["password_sha256"], master_sha)

        acalls = self.auth_calls()
        self.assertEqual(len(acalls), 2)
        self.assertEqual(acalls[0]["action"], "login")
        self.assertEqual(acalls[0]["url"], "http://127.0.0.1:8462/api/v1/auth/login")
        self.assertEqual(acalls[0]["username"], "admin")
        self.assertEqual(acalls[0]["password_sha256"], snaps[0]["password_sha256"])
        self.assertEqual(acalls[0]["http_code"], "200")
        self.assertEqual(acalls[1]["action"], "change-password")
        self.assertEqual(acalls[1]["url"], "http://127.0.0.1:8462/api/v1/auth/change-password")
        self.assertEqual(acalls[1]["current_password_sha256"], snaps[0]["password_sha256"])
        self.assertEqual(acalls[1]["new_password_sha256"], master_sha)
        self.assertTrue(acalls[1]["auth_header_ok"])
        self.assertEqual(acalls[1]["hdr_file_mode"], 0o600)
        self.assertEqual(acalls[1]["http_code"], "200")

        user_files = list(self.users_dir.glob("*.json"))
        self.assertEqual(len(user_files), 1)
        user_doc = json.loads(user_files[0].read_text(encoding="utf-8"))
        self.assertEqual(user_doc["username"], "admin")
        self.assertEqual(user_doc["role"], "admin")

        # chown was never run recursively on /var/lib/dagu (Python O_NOFOLLOW + st_nlink check used instead)
        self.assertFalse(any(str(self.data_dir) in line for line in self.chown_calls()))

        # MASTER_PASS never appears in stdout, stderr, install LOG file, systemd unit, argv records,
        # OR ANY file under the temp root.
        unit = self.unit_file.read_text(encoding="utf-8")
        cmd_dump = (self.root / "commands.jsonl").read_text(encoding="utf-8")
        log_dump = self.install_log()
        for secret in (token_val, "SuperSecretPass123"):
            self.assertNotIn(secret, result.stdout + result.stderr)
            self.assertNotIn(secret, log_dump)
            self.assertNotIn(secret, unit)
            self.assertNotIn(secret, cmd_dump)
        self.assert_secret_absent_under_root("SuperSecretPass123")

        # Private download work dir, auth tmp dir, and staged archive were cleaned up
        self.assertEqual(list((self.root / "var/tmp").glob("dagu-work.*")), [])
        self.assertEqual(list((self.root / "var/tmp").glob("dagu-auth.*")), [])
        self.assertEqual(list((self.root / "var/tmp").glob("dagu-archive.*")), [])

        # Systemd unit hardening and invocation
        self.assertEqual(self.unit_file.stat().st_mode & 0o777, 0o644)
        self.assertIn("User=dagu", unit)
        self.assertIn("Group=dagu", unit)
        self.assertIn(f"Environment=DAGU_HOME={self.data_dir}", unit)
        self.assertIn(f"ExecStart={binary} start-all --config {self.config_file}", unit)
        self.assertIn("KillMode=control-group", unit)
        self.assertIn("UMask=0077", unit)
        self.assertIn("NoNewPrivileges=yes", unit)
        self.assertIn("ProtectSystem=strict", unit)
        self.assertIn("ProtectHome=true", unit)
        self.assertIn("ProtectProc=invisible", unit)
        self.assertIn("PrivateTmp=yes", unit)
        self.assertIn("PrivateDevices=yes", unit)
        self.assertIn("ProtectKernelTunables=yes", unit)
        self.assertIn("ProtectKernelModules=yes", unit)
        self.assertIn("ProtectKernelLogs=yes", unit)
        self.assertIn("ProtectControlGroups=yes", unit)
        self.assertIn("ProtectClock=yes", unit)
        self.assertIn("ProtectHostname=yes", unit)
        self.assertIn("RestrictNamespaces=yes", unit)
        self.assertIn("RestrictRealtime=yes", unit)
        self.assertIn("RestrictSUIDSGID=yes", unit)
        self.assertIn("LockPersonality=yes", unit)
        self.assertIn("SystemCallArchitectures=native", unit)
        self.assertIn("RestrictAddressFamilies=AF_UNIX AF_INET AF_INET6 AF_NETLINK", unit)
        self.assertIn("CapabilityBoundingSet=", unit)
        self.assertIn("AmbientCapabilities=", unit)
        self.assertIn(f"ReadOnlyPaths={self.config_dir}", unit)
        self.assertIn(f"ReadWritePaths={self.data_dir}", unit)
        self.assertNotIn("MemoryDenyWriteExecute", unit)
        self.assertNotIn("ProcSubset=pid", unit)

        # Readiness probed /api/v1/health on 127.0.0.1:8462
        probes = (self.root / "health-probes.log").read_text(encoding="utf-8")
        self.assertIn("http://127.0.0.1:8462/api/v1/health", probes)

        # Checksum manifest was fetched
        self.assertTrue(
            any(cmd[0] == "curl" and any(arg.endswith("/checksums.txt") for arg in cmd[1:]) for cmd in self.commands()),
            "Expected checksums.txt verification fetch",
        )

    def test_fresh_install_custom_port_bind_address_and_af_config_pass(self):
        result = self.run_script(
            "install",
            AF_APP_PORT="18462",
            AF_BIND_ADDRESS="127.0.0.2",
            AF_CONFIG_PASS="ExplicitAdminPass99",
        )
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        cfg = self.config_file.read_text(encoding="utf-8")
        self.assertIn('host: "127.0.0.2"', cfg)
        self.assertIn("port: 18462", cfg)
        self.assertNotIn("initial_admin", cfg)
        self.assertFalse(self.initial_admin_pass_file.exists())
        self.assert_setup_only_probed_closed()
        snaps = self.start_snapshots()
        self.assertEqual(len(snaps), 1)
        self.assertTrue(snaps[0]["has_initial_admin"])
        explicit_sha = hashlib.sha256(b"ExplicitAdminPass99").hexdigest()
        self.assertNotEqual(snaps[0]["password_sha256"], explicit_sha)
        acalls = self.auth_calls()
        self.assertEqual(len(acalls), 2)
        self.assertEqual(acalls[1]["action"], "change-password")
        self.assertEqual(acalls[1]["url"], "http://127.0.0.2:18462/api/v1/auth/change-password")
        self.assertEqual(acalls[1]["new_password_sha256"], explicit_sha)
        self.assert_secret_absent_under_root("ExplicitAdminPass99")
        self.assertNotIn("ExplicitAdminPass99", self.install_log())
        self.assertNotIn("ExplicitAdminPass99", (self.root / "commands.jsonl").read_text(encoding="utf-8"))
        probes = (self.root / "health-probes.log").read_text(encoding="utf-8")
        self.assertIn("http://127.0.0.2:18462/api/v1/health", probes)

    def test_ipv6_bind_addresses_unbracketed_and_bracketed(self):
        r1 = self.run_script("install", AF_BIND_ADDRESS="[::1]")
        self.assertEqual(r1.returncode, 0, r1.stdout + r1.stderr)
        cfg = self.config_file.read_text(encoding="utf-8")
        self.assertIn('host: "::1"', cfg)
        self.assertNotIn("[::1]", cfg)
        probes = (self.root / "health-probes.log").read_text(encoding="utf-8")
        self.assertIn("http://[::1]:8462/api/v1/health", probes)
        self.assert_setup_only_probed_closed()

        # Update with unbracketed IPv6 also works cleanly
        self.prepare_release("2.31.0")
        r2 = self.run_script("install", AF_PACKAGE_ACTION="update", AF_BIND_ADDRESS="::1")
        self.assertEqual(r2.returncode, 0, r2.stdout + r2.stderr)
        self.assertIn('host: "::1"', self.config_file.read_text(encoding="utf-8"))

    def test_update_with_empty_retained_host_defaults_to_loopback(self):
        r1 = self.run_script("install")
        self.assertEqual(r1.returncode, 0, r1.stdout + r1.stderr)
        cfg = self.config_file.read_text(encoding="utf-8").replace('host: "127.0.0.1"', 'host: ""')
        self.config_file.write_text(cfg, encoding="utf-8")
        self.prepare_release("2.31.0")
        r2 = self.run_script("install", AF_PACKAGE_ACTION="update")
        self.assertEqual(r2.returncode, 0, r2.stdout + r2.stderr)
        updated_cfg = self.config_file.read_text(encoding="utf-8")
        self.assertIn('host: "127.0.0.1"', updated_cfg)
        self.assertNotIn('host: ""', updated_cfg)
        self.assertIn("Rewriting empty or wildcard bind host", r2.stdout + r2.stderr)
        probes = (self.root / "health-probes.log").read_text(encoding="utf-8")
        self.assertIn("http://127.0.0.1:8462/api/v1/health", probes)

    def test_fresh_install_verifies_github_release_api_digest(self):
        self.prepare_release("2.30.1", checksum_mode="api_digest")
        result = self.run_script("install")
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertTrue(self.lock_file.exists())

    def test_af_target_version_installs_exact_pinned_version(self):
        self.prepare_release("2.31.5")
        # Override state version to something different so only AF_TARGET_VERSION selects 2.31.5
        state_file = self.root / ".mock-state.json"
        state = json.loads(state_file.read_text(encoding="utf-8"))
        state["version"] = "2.99.0"
        state_file.write_text(json.dumps(state), encoding="utf-8")

        result = self.run_script("install", AF_TARGET_VERSION="v2.31.5")
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertEqual((self.app_dir / ".af-version").read_text(encoding="utf-8").strip(), "2.31.5")
        self.assertIn("echo 2.31.5", (self.app_dir / "dagu").read_text(encoding="utf-8"))

    def test_github_discovery_failure_fails_closed(self):
        result = self.run_script("install", AF_TEST_FAIL_GITHUB_API="1")
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("Failed to", result.stdout + result.stderr + self.install_log())
        self.assertFalse(self.lock_file.exists())
        self.assertFalse(self.app_dir.exists())

    def test_update_without_explicit_port_preserves_port_and_existing_users(self):
        r1 = self.run_script("install", AF_APP_PORT="19462")
        self.assertEqual(r1.returncode, 0, r1.stdout + r1.stderr)
        self.assert_setup_only_probed_closed()
        self.assertEqual(len(self.start_snapshots()), 1)
        self.assertTrue(self.start_snapshots()[0]["has_initial_admin"])

        user_dag = self.dags_dir / "backup.yaml"
        user_dag.write_text("steps:\n  - name: hello\n    command: echo hi\n", encoding="utf-8")
        with self.config_file.open("a", encoding="utf-8") as fh:
            fh.write('\n# Operator custom setting\ntz: "UTC"\n')
        orig_token = self.token_file.read_text(encoding="utf-8")

        self.prepare_release("2.31.0")
        r2 = self.run_script(
            "install",
            AF_PACKAGE_ACTION="update",
            MASTER_PASS="DifferentMasterPass999",
            AF_CONFIG_PASS="IgnoredWithoutRotation99",
            AF_KEEP_EXISTING_SECRETS="1",
        )
        self.assertEqual(r2.returncode, 0, r2.stdout + r2.stderr)

        self.assertEqual((self.app_dir / ".af-version").read_text(encoding="utf-8").strip(), "2.31.0")
        self.assertIn("echo 2.31.0", (self.app_dir / "dagu").read_text(encoding="utf-8"))
        self.assertEqual(user_dag.read_text(encoding="utf-8"), "steps:\n  - name: hello\n    command: echo hi\n")
        cfg = self.config_file.read_text(encoding="utf-8")
        self.assertIn("port: 19462", cfg)
        self.assertIn('tz: "UTC"', cfg)
        self.assertNotIn("initial_admin", cfg)
        self.assertEqual(self.token_file.read_text(encoding="utf-8"), orig_token)
        # Update with existing users did NOT inject initial_admin; /auth/setup only probed closed (403)
        self.assert_setup_only_probed_closed()
        snaps = self.start_snapshots()
        self.assertEqual(len(snaps), 2)
        self.assertFalse(snaps[1]["has_initial_admin"])
        self.assertFalse(self.initial_admin_pass_file.exists())
        self.assertFalse(self.legacy_admin_pass_file.exists())

    def test_update_with_explicit_port_applies_port_and_excludes_logs_from_backup(self):
        r1 = self.run_script("install", AF_APP_PORT="8462")
        self.assertEqual(r1.returncode, 0, r1.stdout + r1.stderr)

        # Plant bulk logs & run history that must NOT be copied into rollback backups
        log_file = self.logs_dir / "huge-run.log"
        log_file.write_text("bulk log output\n", encoding="utf-8")
        run_hist = self.runtime_data_dir / "dag-runs" / "2026-01-01" / "run.json"
        run_hist.parent.mkdir(parents=True, exist_ok=True)
        run_hist.write_text('{"status":"done"}\n', encoding="utf-8")

        self.prepare_release("2.31.0")
        r2 = self.run_script("install", AF_PACKAGE_ACTION="update", AF_APP_PORT="19462")
        self.assertEqual(r2.returncode, 0, r2.stdout + r2.stderr)
        self.assertIn("port: 19462", self.config_file.read_text(encoding="utf-8"))

        backups = list((self.root / "opt").glob("dagu.af-backup.*"))
        self.assertTrue(backups)
        for bkp in backups:
            all_names = [p.name for p in bkp.rglob("*")]
            self.assertNotIn("huge-run.log", all_names)
            self.assertNotIn("run.json", all_names)
            self.assertNotIn("initial-admin.password", all_names)
        # Config/token backup WAS captured
        self.assertTrue(any((bkp / "data-0" / "config.yaml").is_file() for bkp in backups))

    def test_update_migrates_legacy_layout_and_scrubs_plaintext_password(self):
        # Simulate pre-fix layout in /var/lib/dagu
        r1 = self.run_script("install")
        self.assertEqual(r1.returncode, 0, r1.stdout + r1.stderr)
        orig_token = self.token_file.read_text(encoding="utf-8")
        legacy_cfg = self.data_dir / "config.yaml"
        legacy_tok = self.data_dir / "token.secret"
        legacy_tok.write_text(orig_token, encoding="utf-8")
        self.legacy_admin_pass_file.write_text("LegacyPlaintextPass99\n", encoding="utf-8")
        legacy_cfg.write_text(
            f'host: "127.0.0.1"\n'
            f'port: 18888\n'
            f'tz: "America/New_York"\n'
            f'paths:\n'
            f'  dags_dir: "{self.dags_dir}"\n'
            f'  data_dir: "{self.runtime_data_dir}"\n'
            f'  log_dir: "{self.logs_dir}"\n'
            f'auth:\n'
            f'  mode: "builtin"\n'
            f'  builtin:\n'
            f'    token:\n'
            f'      secret_file: "{legacy_tok}"\n'
            f'    initial_admin:\n'
            f'      username: "admin"\n'
            f'      password_file: "{self.legacy_admin_pass_file}"\n',
            encoding="utf-8",
        )
        # Remove /etc/dagu to simulate legacy pre-migration host
        shutil.rmtree(self.config_dir)

        self.prepare_release("2.31.0")
        r2 = self.run_script("install", AF_PACKAGE_ACTION="update")
        self.assertEqual(r2.returncode, 0, r2.stdout + r2.stderr)

        # Migrated cleanly to /etc/dagu with initial_admin stripped and legacy files scrubbed
        self.assertTrue(self.config_file.is_file())
        self.assertTrue(self.token_file.is_file())
        self.assertEqual(self.token_file.read_text(encoding="utf-8"), orig_token)
        cfg = self.config_file.read_text(encoding="utf-8")
        self.assertIn("port: 18888", cfg)
        self.assertIn('tz: "America/New_York"', cfg)
        self.assertIn(f'secret_file: "{self.token_file}"', cfg)
        self.assertNotIn("initial_admin", cfg)
        self.assertNotIn("initial-admin.password", cfg)
        self.assertFalse(self.legacy_admin_pass_file.exists())
        self.assertFalse(legacy_cfg.exists())
        self.assertFalse(legacy_tok.exists())
        # Legacy plaintext password never entered backups
        for bkp in (self.root / "opt").glob("dagu.af-backup.*"):
            self.assertNotIn("initial-admin.password", [p.name for p in bkp.rglob("*")])

    def test_password_rotation_fails_closed_on_existing_user_store(self):
        r1 = self.run_script("install")
        self.assertEqual(r1.returncode, 0, r1.stdout + r1.stderr)
        user_dag = self.dags_dir / "nightly.yaml"
        user_dag.write_text("steps:\n  - command: true\n", encoding="utf-8")
        orig_token = self.token_file.read_text(encoding="utf-8")

        r2 = self.run_script(
            "install",
            AF_PACKAGE_ACTION="reinstall",
            AF_KEEP_EXISTING_SECRETS="0",
            AF_CONFIG_PASS="RotatedSecretPass99",
        )
        self.assertNotEqual(r2.returncode, 0)
        self.assertIn("refusing password rotation", (r2.stdout + r2.stderr).lower())
        self.assertTrue(user_dag.exists())
        self.assertEqual(self.token_file.read_text(encoding="utf-8"), orig_token)
        self.assertNotIn("RotatedSecretPass99", self.install_log())
        self.assertNotIn("RotatedSecretPass99", (self.root / "commands.jsonl").read_text(encoding="utf-8"))

        # Also fail closed when AF_FORCE_PASSWORD_ROTATION=1 is requested
        r3 = self.run_script(
            "install",
            AF_PACKAGE_ACTION="update",
            AF_KEEP_EXISTING_SECRETS="0",
            AF_FORCE_PASSWORD_ROTATION="1",
        )
        self.assertNotEqual(r3.returncode, 0)
        self.assertIn("refusing password rotation", (r3.stdout + r3.stderr).lower())

    def test_fresh_install_initial_admin_verification_failure_is_fatal_and_rolls_back(self):
        # Case 1: Dagu did not provision the admin user -> fatal + full rollback
        result = self.run_script("install", AF_TEST_SKIP_INITIAL_ADMIN_CREATE="1")
        self.assertNotEqual(result.returncode, 0)
        combined = (result.stdout + result.stderr).lower()
        self.assertIn("administrator account verification failed", combined)
        self.assertIn("was not created after startup", combined)
        self.assertFalse(self.lock_file.exists())
        self.assertFalse(self.app_dir.exists())
        self.assertFalse(self.config_dir.exists())
        self.assertFalse(self.initial_admin_pass_file.exists())
        self.assertFalse(self.data_dir.exists())
        self.assertFalse(self.unit_file.exists())
        self.assertTrue(any(cmd == ["userdel", "dagu"] for cmd in self.commands()))

        # Case 2: Extra unexpected user present during fresh seeding ("already existed") -> fatal + full rollback
        result2 = self.run_script("install", AF_TEST_SEED_EXTRA_USER="1")
        self.assertNotEqual(result2.returncode, 0)
        self.assertIn("already existed", (result2.stdout + result2.stderr).lower())
        self.assertFalse(self.lock_file.exists())
        self.assertFalse(self.config_dir.exists())
        self.assertFalse(self.data_dir.exists())

    def test_symlinked_subdir_rejected_and_outside_target_mode_unchanged(self):
        r1 = self.run_script("install")
        self.assertEqual(r1.returncode, 0, r1.stdout + r1.stderr)

        outside = self.root / "outside-victim"
        outside.mkdir(mode=0o755)
        outside.chmod(0o755)
        shutil.rmtree(self.dags_dir)
        os.symlink(outside, self.dags_dir)

        self.prepare_release("2.31.0")
        r2 = self.run_script("install", AF_PACKAGE_ACTION="update")
        self.assertNotEqual(r2.returncode, 0)
        self.assertIn("symlink", (r2.stdout + r2.stderr).lower())
        self.assertEqual(outside.stat().st_mode & 0o777, 0o755)
        self.assertEqual((self.app_dir / ".af-version").read_text(encoding="utf-8").strip(), "2.30.1")

        # Also verify logs/ symlink is rejected
        self.dags_dir.unlink()
        self.dags_dir.mkdir(mode=0o750)
        shutil.rmtree(self.logs_dir)
        os.symlink(outside, self.logs_dir)
        r3 = self.run_script("install", AF_PACKAGE_ACTION="update")
        self.assertNotEqual(r3.returncode, 0)
        self.assertIn("symlink", (r3.stdout + r3.stderr).lower())
        self.assertEqual(outside.stat().st_mode & 0o777, 0o755)

    def test_download_uses_private_workdir_ignoring_shared_tmp_checksums(self):
        tar_path = self.prepare_release("2.30.1", checksum_mode="missing")
        digest = hashlib.sha256(tar_path.read_bytes()).hexdigest()
        # Plant a poisoned sibling checksums.txt in shared var/tmp
        (self.root / "var/tmp/checksums.txt").write_text(
            f"{digest}  dagu_2.30.1_linux_amd64.tar.gz\n", encoding="utf-8"
        )
        result = self.run_script("install")
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("Missing required SHA-256", result.stdout + result.stderr + self.install_log())
        self.assertFalse(self.lock_file.exists())
        self.assertEqual(list((self.root / "var/tmp").glob("dagu-work.*")), [])

    def test_downgrade_refused_by_default(self):
        self.prepare_release("2.31.0")
        r1 = self.run_script("install")
        self.assertEqual(r1.returncode, 0, r1.stdout + r1.stderr)

        self.prepare_release("2.30.1")
        r2 = self.run_script("install", AF_PACKAGE_ACTION="update")
        self.assertNotEqual(r2.returncode, 0)
        self.assertIn("downgrade", (r2.stdout + r2.stderr + self.install_log()).lower())
        self.assertEqual((self.app_dir / ".af-version").read_text(encoding="utf-8").strip(), "2.31.0")
        self.assertIn("echo 2.31.0", (self.app_dir / "dagu").read_text(encoding="utf-8"))

    def test_checksum_mismatch_fails_closed_with_no_lock(self):
        self.prepare_release("2.30.1", checksum_mode="mismatch")
        result = self.run_script("install")
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("SHA-256 digest mismatch", result.stdout + result.stderr + self.install_log())
        self.assertFalse(self.lock_file.exists())
        self.assertFalse((self.app_dir / "dagu").exists())
        self.assertFalse(self.unit_file.exists())

    def test_missing_checksum_fails_closed_with_no_lock(self):
        self.prepare_release("2.30.1", checksum_mode="missing")
        result = self.run_script("install")
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("Missing required SHA-256", result.stdout + result.stderr + self.install_log())
        self.assertFalse(self.lock_file.exists())
        self.assertFalse((self.app_dir / "dagu").exists())
        self.assertFalse(self.unit_file.exists())

    def test_readiness_failure_rolls_back_fresh_install_and_removes_created_user(self):
        result = self.run_script("install", AF_TEST_FAIL_HEALTH="1", AF_DAGU_READINESS_ATTEMPTS="3")
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("did not become ready", result.stdout + result.stderr)
        self.assertFalse(self.lock_file.exists())
        self.assertFalse(self.app_dir.exists())
        self.assertFalse(self.config_dir.exists())
        self.assertFalse(self.data_dir.exists())
        self.assertFalse(self.unit_file.exists())
        self.assertTrue(any(cmd == ["userdel", "dagu"] for cmd in self.commands()))
        self.assertTrue(any(cmd == ["groupdel", "dagu"] for cmd in self.commands()))
        self.assertEqual(list((self.root / "var/tmp").glob("dagu-work.*")), [])

    def test_readiness_failure_on_update_rolls_back_previous_version_and_config(self):
        r1 = self.run_script("install", AF_APP_PORT="8462")
        self.assertEqual(r1.returncode, 0, r1.stdout + r1.stderr)
        user_dag = self.dags_dir / "critical.yaml"
        user_dag.write_text("steps:\n  - command: echo ok\n", encoding="utf-8")

        self.prepare_release("2.31.0")
        r2 = self.run_script(
            "install",
            AF_PACKAGE_ACTION="update",
            AF_APP_PORT="19999",
            AF_TEST_FAIL_HEALTH="1",
            AF_DAGU_READINESS_ATTEMPTS="3",
        )
        self.assertNotEqual(r2.returncode, 0)
        self.assertIn("did not become ready", r2.stdout + r2.stderr)

        # Previous version, binary, config port, DAG, and active service restored
        self.assertEqual((self.app_dir / ".af-version").read_text(encoding="utf-8").strip(), "2.30.1")
        self.assertIn("echo 2.30.1", (self.app_dir / "dagu").read_text(encoding="utf-8"))
        self.assertIn("port: 8462", self.config_file.read_text(encoding="utf-8"))
        self.assertEqual(user_dag.read_text(encoding="utf-8"), "steps:\n  - command: echo ok\n")
        running = json.loads((self.root / ".mock-running.json").read_text(encoding="utf-8"))
        self.assertIn("af-dagu.service", running)

    def test_fail_restart_rolls_back_fresh_install_and_update(self):
        # Fresh install restart failure rolls back completely including created user
        r1 = self.run_script("install", AF_TEST_FAIL_RESTART="1")
        self.assertNotEqual(r1.returncode, 0)
        self.assertFalse(self.lock_file.exists())
        self.assertFalse(self.app_dir.exists())
        self.assertFalse(self.config_dir.exists())
        self.assertFalse(self.data_dir.exists())
        self.assertFalse(self.unit_file.exists())
        self.assertTrue(any(cmd == ["userdel", "dagu"] for cmd in self.commands()))

        # Install cleanly, then fail first restart on update -> rollback restores v2.30.1 & restarts it
        r2 = self.run_script("install")
        self.assertEqual(r2.returncode, 0, r2.stdout + r2.stderr)
        self.prepare_release("2.31.0")
        r3 = self.run_script("install", AF_PACKAGE_ACTION="update", AF_TEST_FAIL_RESTART="once")
        self.assertNotEqual(r3.returncode, 0)
        self.assertEqual((self.app_dir / ".af-version").read_text(encoding="utf-8").strip(), "2.30.1")
        running = json.loads((self.root / ".mock-running.json").read_text(encoding="utf-8"))
        self.assertIn("af-dagu.service", running)

    def test_invalid_inputs_rejected_before_mutation(self):
        cases = [
            ({"MASTER_PASS": "short"}, "at least 8 characters"),
            ({"MASTER_PASS": "        "}, "whitespace-only"),
            ({"MASTER_PASS": "A" * 73}, "72 UTF-8 bytes"),
            ({"MASTER_PASS": "é" * 40}, "72 UTF-8 bytes"),
            ({"MASTER_USER": "   "}, "admin username"),
            ({"AF_CONFIG_USER": "bad user"}, "admin username"),
            ({"AF_BIND_ADDRESS": "[127.0.0.1]"}, "AF_BIND_ADDRESS is invalid"),
            ({"AF_BIND_ADDRESS": "[[::1]]"}, "AF_BIND_ADDRESS is invalid"),
            ({"AF_BIND_ADDRESS": "127.0.0.1:8462"}, "AF_BIND_ADDRESS is invalid"),
            ({"AF_BIND_ADDRESS": "bad host"}, "AF_BIND_ADDRESS is invalid"),
            ({"AF_APP_PORT": "80"}, "between 1024 and 65535"),
            ({"AF_APP_PORT": "99999"}, "between 1024 and 65535"),
            ({"AF_PACKAGE_ACTION": "bogus"}, "Unsupported AF_PACKAGE_ACTION"),
            ({"AF_KEEP_EXISTING_SECRETS": "maybe"}, "Invalid AF_KEEP_EXISTING_SECRETS"),
        ]
        for extra_env, expected_reason in cases:
            with self.subTest(extra_env=extra_env):
                res = self.run_script("install", **extra_env)
                self.assertNotEqual(res.returncode, 0)
                self.assertIn(expected_reason, res.stderr + res.stdout)
                self.assertFalse(self.lock_file.exists())
                self.assertFalse(self.app_dir.exists())

        # ADMIN_USER is also validated unconditionally on updates with existing users
        r_ok = self.run_script("install")
        self.assertEqual(r_ok.returncode, 0, r_ok.stdout + r_ok.stderr)
        r_bad_user = self.run_script("install", AF_PACKAGE_ACTION="update", AF_CONFIG_USER="bad\tuser")
        self.assertNotEqual(r_bad_user.returncode, 0)
        self.assertIn("admin username", r_bad_user.stderr + r_bad_user.stdout)

    def test_arm_architecture_mapping(self):
        # armel must fail closed (ARMv5 incompatible with armv6 binary)
        r_armel = self.run_script("install", AF_TEST_ARCH="armel")
        self.assertNotEqual(r_armel.returncode, 0)
        self.assertIn("armel", r_armel.stderr + r_armel.stdout)

        # armhf with unknown CPU fails closed
        r_bad = self.run_script("install", AF_TEST_ARCH="armhf", AF_TEST_UNAME_M="armv5tejl")
        self.assertNotEqual(r_bad.returncode, 0)
        self.assertIn("Unsupported armhf CPU architecture", r_bad.stderr + r_bad.stdout)

        # armhf on armv6l selects linux_armv6
        self.prepare_release("2.30.1", arch="linux_armv6")
        r_v6 = self.run_script("install", AF_TEST_ARCH="armhf", AF_TEST_UNAME_M="armv6l")
        self.assertEqual(r_v6.returncode, 0, r_v6.stdout + r_v6.stderr)
        self.assertTrue(
            any("dagu_2.30.1_linux_armv6.tar.gz" in " ".join(cmd) for cmd in self.commands())
        )

    def test_preexisting_unsafe_accounts_rejected(self):
        # Non-system UID (>= 1000)
        self.seed_mock_account(uid=1001, gid=999, group="dagu", groups=["dagu"])
        r1 = self.run_script("install")
        self.assertNotEqual(r1.returncode, 0)
        self.assertIn("non-system account", r1.stderr + r1.stdout)

        # Wrong primary group
        self.seed_mock_account(uid=998, gid=100, group="users", groups=["users"])
        r2 = self.run_script("install")
        self.assertNotEqual(r2.returncode, 0)
        self.assertIn("primary group", r2.stderr + r2.stdout)

        # Supplementary group present
        self.seed_mock_account(uid=998, gid=998, group="dagu", groups=["dagu", "sudo"])
        r3 = self.run_script("install")
        self.assertNotEqual(r3.returncode, 0)
        self.assertIn("supplementary groups", r3.stderr + r3.stdout)

    def test_preexisting_valid_system_account_not_deleted_on_purge(self):
        self.seed_mock_account(uid=998, gid=998, group="dagu", groups=["dagu"])
        r1 = self.run_script("install")
        self.assertEqual(r1.returncode, 0, r1.stdout + r1.stderr)
        self.assertFalse(self.account_marker.exists())

        r2 = self.run_script("remove", DELETE_DATA="true")
        self.assertEqual(r2.returncode, 0, r2.stdout + r2.stderr)
        self.assertFalse(self.data_dir.exists())
        self.assertFalse(self.config_dir.exists())
        self.assertFalse(any(cmd[0] == "userdel" for cmd in self.commands()))
        self.assertFalse(any(cmd[0] == "groupdel" for cmd in self.commands()))
        self.assertIn("Retaining account 'dagu'", r2.stderr + r2.stdout)

    def test_disk_space_preflight_failure_aborts_before_download(self):
        result = self.run_script("install", AF_TEST_DF_AVAIL_KB="1024")
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("Insufficient disk space", result.stderr + result.stdout)
        self.assertFalse(any(cmd[0] == "curl" for cmd in self.commands()))

    def test_retained_uninstall_then_reinstall_preserves_data_config_and_users(self):
        r1 = self.run_script("install", AF_APP_PORT="18462")
        self.assertEqual(r1.returncode, 0, r1.stdout + r1.stderr)
        user_dag = self.dags_dir / "keep-me.yaml"
        user_dag.write_text("steps:\n  - command: echo keep\n", encoding="utf-8")
        orig_token = self.token_file.read_text(encoding="utf-8")
        self.assert_setup_only_probed_closed()

        r2 = self.run_script("remove", DELETE_DATA="false")
        self.assertEqual(r2.returncode, 0, r2.stdout + r2.stderr)
        self.assertFalse(self.unit_file.exists())
        self.assertFalse(self.app_dir.exists())
        self.assertFalse(self.lock_file.exists())
        self.assertTrue(self.retained_file.exists())
        self.assertTrue(self.data_dir.is_dir())
        self.assertTrue(user_dag.is_file())
        self.assertTrue(self.config_file.is_file())
        self.assertTrue(self.token_file.is_file())
        self.assertTrue(self.account_marker.is_file())
        self.assertFalse(any(cmd[0] == "userdel" for cmd in self.commands()))

        # Reinstall over retained state preserves port, DAGs, token, and users without re-seeding
        r3 = self.run_script("install", AF_PACKAGE_ACTION="reinstall")
        self.assertEqual(r3.returncode, 0, r3.stdout + r3.stderr)
        self.assertTrue(self.lock_file.exists())
        self.assertFalse(self.retained_file.exists())
        self.assertTrue(user_dag.is_file())
        self.assertIn("port: 18462", self.config_file.read_text(encoding="utf-8"))
        self.assertEqual(self.token_file.read_text(encoding="utf-8"), orig_token)
        self.assert_setup_only_probed_closed()
        snaps = self.start_snapshots()
        self.assertEqual(len(snaps), 2)
        self.assertFalse(snaps[1]["has_initial_admin"])

    def test_purge_uninstall_removes_data_config_backups_and_owned_user(self):
        r1 = self.run_script("install")
        self.assertEqual(r1.returncode, 0, r1.stdout + r1.stderr)
        self.prepare_release("2.31.0")
        r2 = self.run_script("install", AF_PACKAGE_ACTION="update")
        self.assertEqual(r2.returncode, 0, r2.stdout + r2.stderr)

        # Confirm archive backup exists before purge, plus custom/unrelated backup dirs
        self.assertTrue(list((self.root / "opt").glob("dagu.af-backup.*")))
        dagu_backup = self.root / "var/backups/aetherflow-dagu.test"
        other_backup = self.root / "var/backups/aetherflow-dagubot.test"
        dagu_backup.mkdir(parents=True)
        other_backup.mkdir(parents=True)

        r3 = self.run_script("remove", DELETE_DATA="true")
        self.assertEqual(r3.returncode, 0, r3.stdout + r3.stderr)
        self.assertFalse(self.unit_file.exists())
        self.assertFalse(self.app_dir.exists())
        self.assertFalse(list((self.root / "opt").glob("dagu.af-backup.*")))
        self.assertFalse(self.data_dir.exists())
        self.assertFalse(self.config_dir.exists())
        self.assertFalse(dagu_backup.exists())
        self.assertTrue(other_backup.exists(), "Unrelated similarly prefixed backup must stay intact")
        self.assertFalse(self.lock_file.exists())
        self.assertFalse(self.retained_file.exists())
        self.assertTrue(any(cmd == ["userdel", "dagu"] for cmd in self.commands()))
        self.assertTrue(any(cmd == ["groupdel", "dagu"] for cmd in self.commands()))

    def test_update_over_empty_user_store_provisions_via_initial_admin_and_rolls_back_cleanly(self):
        r1 = self.run_script("install")
        self.assertEqual(r1.returncode, 0, r1.stdout + r1.stderr)
        # Wipe user store to simulate update over an empty user store
        for ufile in self.users_dir.glob("*.json"):
            ufile.unlink()

        # First: failure in finish_app_archive_update rolls back newly provisioned user and password file,
        # stops/disables/masks af-dagu.service, and emits "incomplete rollback" so af-runner never restarts it.
        self.prepare_release("2.31.0")
        (self.root / "health-probes.log").unlink(missing_ok=True)
        r_fail = self.run_script(
            "install",
            AF_PACKAGE_ACTION="update",
            AF_CONFIG_PASS="EmptyStorePass99",
            AF_TEST_FAIL_HEALTH_AFTER="1",
            AF_DAGU_READINESS_ATTEMPTS="3",
        )
        self.assertNotEqual(r_fail.returncode, 0)
        self.assertEqual(list(self.users_dir.glob("*.json")), [])
        self.assertFalse(self.initial_admin_pass_file.exists())
        self.assertNotIn("initial_admin", self.config_file.read_text(encoding="utf-8"))
        running_after_fail = json.loads((self.root / ".mock-running.json").read_text(encoding="utf-8"))
        enabled_after_fail = json.loads((self.root / ".mock-enabled.json").read_text(encoding="utf-8"))
        self.assertNotIn("af-dagu.service", running_after_fail)
        self.assertNotIn("af-dagu.service", enabled_after_fail)
        self.assertTrue(self.unit_file.is_symlink(), "Expected af-dagu.service to be persistently masked")
        self.assertEqual(os.readlink(self.unit_file), "/dev/null")
        combined_fail = r_fail.stderr + r_fail.stdout
        self.assertIn("incomplete rollback", combined_fail.lower())
        self.assertIn("stopped, disabled, and masked", combined_fail.lower())
        self.assertIn("/api/v1/auth/setup", combined_fail)
        self.assert_secret_absent_under_root("EmptyStorePass99")

        # Second: successful update over empty user store automatically unmasks af-dagu.service,
        # provisions via random bootstrap password + loopback change-password API, cleans up, and starts the service.
        r_ok = self.run_script(
            "install",
            AF_PACKAGE_ACTION="update",
            AF_CONFIG_USER="recoveryadmin",
            AF_CONFIG_PASS="EmptyStorePass99",
        )
        self.assertEqual(r_ok.returncode, 0, r_ok.stdout + r_ok.stderr)
        self.assert_setup_only_probed_closed()
        self.assertTrue(self.unit_file.is_file() and not self.unit_file.is_symlink())
        snaps = self.start_snapshots()
        self.assertTrue(snaps[-1]["has_initial_admin"])
        self.assertEqual(snaps[-1]["username"], "recoveryadmin")
        expected_sha = hashlib.sha256(b"EmptyStorePass99").hexdigest()
        self.assertNotEqual(snaps[-1]["password_sha256"], expected_sha)
        acalls = self.auth_calls()
        self.assertEqual(acalls[-1]["action"], "change-password")
        self.assertEqual(acalls[-1]["current_password_sha256"], snaps[-1]["password_sha256"])
        self.assertEqual(acalls[-1]["new_password_sha256"], expected_sha)
        self.assert_secret_absent_under_root("EmptyStorePass99")
        self.assertNotIn("initial_admin", self.config_file.read_text(encoding="utf-8"))
        self.assertFalse(self.initial_admin_pass_file.exists())
        user_files = list(self.users_dir.glob("*.json"))
        self.assertEqual(len(user_files), 1)
        self.assertEqual(json.loads(user_files[0].read_text(encoding="utf-8"))["username"], "recoveryadmin")
        running_after_ok = json.loads((self.root / ".mock-running.json").read_text(encoding="utf-8"))
        enabled_after_ok = json.loads((self.root / ".mock-enabled.json").read_text(encoding="utf-8"))
        self.assertIn("af-dagu.service", running_after_ok)
        self.assertIn("af-dagu.service", enabled_after_ok)

    def test_legacy_migration_rollback_before_scrub_preserves_legacy_files_and_old_unit(self):
        r1 = self.run_script("install")
        self.assertEqual(r1.returncode, 0, r1.stdout + r1.stderr)
        orig_token = self.token_file.read_text(encoding="utf-8")
        legacy_cfg = self.data_dir / "config.yaml"
        legacy_tok = self.data_dir / "token.secret"
        legacy_tok.write_text(orig_token, encoding="utf-8")
        self.legacy_admin_pass_file.write_text("LegacyPlaintextPass99\n", encoding="utf-8")
        legacy_cfg_body = (
            f'host: "127.0.0.1"\n'
            f'port: 18888\n'
            f'paths:\n'
            f'  dags_dir: "{self.dags_dir}"\n'
            f'  data_dir: "{self.runtime_data_dir}"\n'
            f'  log_dir: "{self.logs_dir}"\n'
            f'auth:\n'
            f'  mode: "builtin"\n'
            f'  builtin:\n'
            f'    token:\n'
            f'      secret_file: "{legacy_tok}"\n'
        )
        legacy_cfg.write_text(legacy_cfg_body, encoding="utf-8")
        old_unit = self.unit_file.read_text(encoding="utf-8").replace(str(self.config_file), str(legacy_cfg))
        self.unit_file.write_text(old_unit, encoding="utf-8")
        shutil.rmtree(self.config_dir)
        (self.root / "health-probes.log").unlink(missing_ok=True)

        # Fail in finish_app_archive_update (after initial readiness, before commit/write_lock/scrub)
        self.prepare_release("2.31.0")
        r_fail = self.run_script(
            "install",
            AF_PACKAGE_ACTION="update",
            AF_TEST_FAIL_HEALTH_AFTER="1",
            AF_DAGU_READINESS_ATTEMPTS="3",
        )
        self.assertNotEqual(r_fail.returncode, 0)
        # Legacy files MUST still exist intact and old unit/version restored and restarted
        self.assertTrue(legacy_cfg.is_file())
        self.assertEqual(legacy_cfg.read_text(encoding="utf-8"), legacy_cfg_body)
        self.assertTrue(legacy_tok.is_file())
        self.assertEqual(legacy_tok.read_text(encoding="utf-8"), orig_token)
        self.assertTrue(self.legacy_admin_pass_file.is_file())
        self.assertFalse(self.config_dir.exists())
        self.assertEqual((self.app_dir / ".af-version").read_text(encoding="utf-8").strip(), "2.30.1")
        self.assertIn(f"--config {legacy_cfg}", self.unit_file.read_text(encoding="utf-8"))
        running = json.loads((self.root / ".mock-running.json").read_text(encoding="utf-8"))
        self.assertIn("af-dagu.service", running)

    def test_legacy_migration_post_commit_scrub_failure_warns_without_failing(self):
        r1 = self.run_script("install")
        self.assertEqual(r1.returncode, 0, r1.stdout + r1.stderr)
        orig_token = self.token_file.read_text(encoding="utf-8")
        legacy_cfg = self.data_dir / "config.yaml"
        legacy_tok = self.data_dir / "token.secret"
        legacy_tok.write_text(orig_token, encoding="utf-8")
        self.legacy_admin_pass_file.write_text("LegacyPlaintextPass99\n", encoding="utf-8")
        legacy_cfg.write_text(
            f'host: "127.0.0.1"\n'
            f'port: 18888\n'
            f'paths:\n'
            f'  dags_dir: "{self.dags_dir}"\n'
            f'  data_dir: "{self.runtime_data_dir}"\n'
            f'  log_dir: "{self.logs_dir}"\n'
            f'auth:\n'
            f'  mode: "builtin"\n'
            f'  builtin:\n'
            f'    token:\n'
            f'      secret_file: "{legacy_tok}"\n',
            encoding="utf-8",
        )
        shutil.rmtree(self.config_dir)
        (self.root / "health-probes.log").unlink(missing_ok=True)

        self.prepare_release("2.31.0")
        r2 = self.run_script(
            "install",
            AF_PACKAGE_ACTION="update",
            AF_TEST_SABOTAGE_LEGACY_BEFORE_SCRUB="1",
        )
        self.assertEqual(r2.returncode, 0, r2.stdout + r2.stderr)
        self.assertIn("Failed to scrub legacy plaintext password file", r2.stdout + r2.stderr)
        self.assertTrue(self.lock_file.exists())
        self.assertTrue(self.config_file.is_file())
        self.assertTrue(self.token_file.is_file())
        self.assertFalse(legacy_cfg.exists())
        self.assertFalse(legacy_tok.exists())

    def test_legacy_migration_rejects_tampered_auth_mode_and_rewrites_non_loopback_host(self):
        r1 = self.run_script("install")
        self.assertEqual(r1.returncode, 0, r1.stdout + r1.stderr)
        orig_token = self.token_file.read_text(encoding="utf-8")
        legacy_cfg = self.data_dir / "config.yaml"
        legacy_tok = self.data_dir / "token.secret"
        legacy_tok.write_text(orig_token, encoding="utf-8")
        shutil.rmtree(self.config_dir)

        # Case 1: tampered auth.mode: "none" must fail closed before mutation
        legacy_cfg.write_text(
            'host: "127.0.0.1"\nport: 8462\nauth:\n  mode: "none"\n',
            encoding="utf-8",
        )
        self.prepare_release("2.31.0")
        r_bad = self.run_script("install", AF_PACKAGE_ACTION="update")
        self.assertNotEqual(r_bad.returncode, 0)
        self.assertIn('auth.mode must be "builtin"', r_bad.stdout + r_bad.stderr)
        self.assertFalse(self.config_dir.exists())

        # Case 2: non-loopback host in service-writable legacy config is reset to 127.0.0.1 with warning
        legacy_cfg.write_text(
            f'host: "192.0.2.50"\n'
            f'port: 8462\n'
            f'paths:\n'
            f'  dags_dir: "{self.dags_dir}"\n'
            f'  data_dir: "{self.runtime_data_dir}"\n'
            f'  log_dir: "{self.logs_dir}"\n'
            f'auth:\n'
            f'  mode: "builtin"\n'
            f'  builtin:\n'
            f'    token:\n'
            f'      secret_file: "{legacy_tok}"\n',
            encoding="utf-8",
        )
        r_ok = self.run_script("install", AF_PACKAGE_ACTION="update")
        self.assertEqual(r_ok.returncode, 0, r_ok.stdout + r_ok.stderr)
        self.assertIn("Rewriting non-loopback bind host", r_ok.stdout + r_ok.stderr)
        self.assertIn('host: "127.0.0.1"', self.config_file.read_text(encoding="utf-8"))

    def test_update_rewrites_wildcard_hosts_and_normalizes_bracketed_ipv6(self):
        r1 = self.run_script("install")
        self.assertEqual(r1.returncode, 0, r1.stdout + r1.stderr)
        base_cfg = self.config_file.read_text(encoding="utf-8")

        for idx, bad_host in enumerate(("*", "0.0.0.0", "::", "[::]")):
            with self.subTest(bad_host=bad_host):
                self.config_file.write_text(
                    base_cfg.replace('host: "127.0.0.1"', f'host: "{bad_host}"'),
                    encoding="utf-8",
                )
                ver = f"2.31.{idx}"
                self.prepare_release(ver)
                res = self.run_script("install", AF_PACKAGE_ACTION="update")
                self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
                self.assertIn("Rewriting empty or wildcard bind host", res.stdout + res.stderr)
                self.assertIn('host: "127.0.0.1"', self.config_file.read_text(encoding="utf-8"))

        # Retained bracketed [::1] is normalized to "::1" so Dagu does not try [[::1]]:port
        self.config_file.write_text(
            base_cfg.replace('host: "127.0.0.1"', 'host: "[::1]"'),
            encoding="utf-8",
        )
        (self.root / "health-probes.log").unlink(missing_ok=True)
        self.prepare_release("2.32.0")
        r_v6 = self.run_script("install", AF_PACKAGE_ACTION="update")
        self.assertEqual(r_v6.returncode, 0, r_v6.stdout + r_v6.stderr)
        self.assertIn("Normalizing bracketed IPv6 bind host", r_v6.stdout + r_v6.stderr)
        updated_cfg = self.config_file.read_text(encoding="utf-8")
        self.assertIn('host: "::1"', updated_cfg)
        self.assertNotIn("[::1]", updated_cfg)
        probes = (self.root / "health-probes.log").read_text(encoding="utf-8")
        self.assertIn("http://[::1]:8462/api/v1/health", probes)

    def test_preexisting_group_with_members_or_other_primary_user_rejected(self):
        # Case 1: pre-existing group has a member
        self.seed_mock_group(group="dagu", gid=995, members=["alice"])
        r1 = self.run_script("install")
        self.assertNotEqual(r1.returncode, 0)
        self.assertIn("already has member", r1.stdout + r1.stderr)

        # Case 2: pre-existing group is another user's primary group
        self.seed_mock_group(group="dagu", gid=995, members=[])
        self.seed_mock_account(user="bob", uid=994, gid=995, group="dagu", groups=["dagu"])
        r2 = self.run_script("install")
        self.assertNotEqual(r2.returncode, 0)
        self.assertIn("primary group of user 'bob'", r2.stdout + r2.stderr)

    def test_preexisting_empty_system_group_adopted_and_retained_on_rollback_and_purge(self):
        self.seed_mock_group(group="dagu", gid=995, members=[])

        # Rollback must delete created user dagu, NOT pre-existing group dagu
        r_fail = self.run_script("install", AF_TEST_FAIL_HEALTH="1", AF_DAGU_READINESS_ATTEMPTS="3")
        self.assertNotEqual(r_fail.returncode, 0)
        self.assertTrue(any(cmd == ["userdel", "dagu"] for cmd in self.commands()))
        self.assertFalse(any(cmd == ["groupdel", "dagu"] for cmd in self.commands()))

        # Successful install records group_created=0; DELETE_DATA=true purge retains group dagu
        (self.root / "commands.jsonl").unlink(missing_ok=True)
        r_ok = self.run_script("install")
        self.assertEqual(r_ok.returncode, 0, r_ok.stdout + r_ok.stderr)
        self.assertIn("group_created=0", self.account_marker.read_text(encoding="utf-8"))

        r_rm = self.run_script("remove", DELETE_DATA="true")
        self.assertEqual(r_rm.returncode, 0, r_rm.stdout + r_rm.stderr)
        self.assertTrue(any(cmd == ["userdel", "dagu"] for cmd in self.commands()))
        self.assertFalse(any(cmd == ["groupdel", "dagu"] for cmd in self.commands()))
        self.assertIn("Retaining group 'dagu'", r_rm.stdout + r_rm.stderr)

    def test_users_recheck_flip_after_stop_aborts_and_rolls_back(self):
        r1 = self.run_script("install")
        self.assertEqual(r1.returncode, 0, r1.stdout + r1.stderr)

        self.prepare_release("2.31.0")
        r2 = self.run_script(
            "install",
            AF_PACKAGE_ACTION="update",
            MASTER_PASS="short",
            AF_TEST_CLEAR_USERS_ON_STOP="1",
        )
        self.assertNotEqual(r2.returncode, 0)
        self.assertIn("user store state changed", (r2.stdout + r2.stderr).lower())
        self.assertEqual((self.app_dir / ".af-version").read_text(encoding="utf-8").strip(), "2.30.1")

    def test_update_writes_explicit_port_when_retained_config_omits_port(self):
        r1 = self.run_script("install")
        self.assertEqual(r1.returncode, 0, r1.stdout + r1.stderr)
        cfg_no_port = "\n".join(
            ln for ln in self.config_file.read_text(encoding="utf-8").splitlines()
            if not ln.startswith("port:")
        ) + "\n"
        self.config_file.write_text(cfg_no_port, encoding="utf-8")

        self.prepare_release("2.31.0")
        r2 = self.run_script("install", AF_PACKAGE_ACTION="update")
        self.assertEqual(r2.returncode, 0, r2.stdout + r2.stderr)
        self.assertIn("omitted 'port:'", r2.stdout + r2.stderr)
        self.assertIn("port: 8462", self.config_file.read_text(encoding="utf-8"))

    def test_hardlinked_file_in_data_dir_skipped_with_warning(self):
        r1 = self.run_script("install")
        self.assertEqual(r1.returncode, 0, r1.stdout + r1.stderr)

        outside = self.root / "outside-hardlink-target"
        outside.write_text("sensitive\n", encoding="utf-8")
        os.link(outside, self.dags_dir / "linked.yaml")

        self.prepare_release("2.31.0")
        r2 = self.run_script("install", AF_PACKAGE_ACTION="update")
        self.assertEqual(r2.returncode, 0, r2.stdout + r2.stderr)
        self.assertIn("Skipped 1 hardlinked regular file", r2.stdout + r2.stderr)
        self.assertFalse(any(str(self.data_dir) in line for line in self.chown_calls()))

    def test_update_rollback_restores_users_auth_and_apikeys_subtrees(self):
        r1 = self.run_script("install")
        self.assertEqual(r1.returncode, 0, r1.stdout + r1.stderr)
        orig_user_file = next(self.users_dir.glob("*.json"))
        orig_user_content = orig_user_file.read_text(encoding="utf-8")
        self.auth_dir.mkdir(parents=True, exist_ok=True)
        auth_key = self.auth_dir / "signing.key"
        auth_key.write_text("orig-auth-key\n", encoding="utf-8")
        auth_key.chmod(0o600)
        self.apikeys_dir.mkdir(parents=True, exist_ok=True)
        api_key = self.apikeys_dir / "key-1.json"
        api_key.write_text('{"id":"k1","name":"ci"}\n', encoding="utf-8")
        api_key.chmod(0o640)
        self.service_accounts_dir.mkdir(parents=True, exist_ok=True)
        sa_file = self.service_accounts_dir / "sa-1.json"
        sa_file.write_text('{"id":"sa1","name":"bot"}\n', encoding="utf-8")
        sa_file.chmod(0o600)
        self.workspaces_dir.mkdir(parents=True, exist_ok=True)
        ws_file = self.workspaces_dir / "ws-1.json"
        ws_file.write_text('{"id":"ws1","name":"prod"}\n', encoding="utf-8")
        ws_file.chmod(0o600)

        self.prepare_release("2.31.0")
        r2 = self.run_script(
            "install",
            AF_PACKAGE_ACTION="update",
            AF_TEST_MUTATE_AUTH_ON_RESTART="1",
            AF_TEST_FAIL_HEALTH="1",
            AF_DAGU_READINESS_ATTEMPTS="3",
        )
        self.assertNotEqual(r2.returncode, 0)
        self.assertEqual(orig_user_file.read_text(encoding="utf-8"), orig_user_content)
        self.assertFalse((self.users_dir / "rogue.json").exists())
        self.assertEqual(auth_key.read_text(encoding="utf-8"), "orig-auth-key\n")
        self.assertEqual(auth_key.stat().st_mode & 0o777, 0o600)
        self.assertFalse((self.auth_dir / "rogue.json").exists())
        self.assertEqual(api_key.read_text(encoding="utf-8"), '{"id":"k1","name":"ci"}\n')
        self.assertEqual(api_key.stat().st_mode & 0o777, 0o640)
        self.assertFalse((self.apikeys_dir / "rogue.json").exists())
        self.assertEqual(sa_file.read_text(encoding="utf-8"), '{"id":"sa1","name":"bot"}\n')
        self.assertEqual(sa_file.stat().st_mode & 0o777, 0o600)
        self.assertFalse((self.service_accounts_dir / "rogue.json").exists())
        self.assertEqual(ws_file.read_text(encoding="utf-8"), '{"id":"ws1","name":"prod"}\n')
        self.assertEqual(ws_file.stat().st_mode & 0o777, 0o600)
        self.assertFalse((self.workspaces_dir / "rogue.json").exists())

    def test_stage_app_archive_failure_does_not_leak_workdir_or_tarball(self):
        # Tarball missing the 'dagu' binary passes af_validate_tar_archive and fails
        # inside stage_app_archive AFTER stage_app_archive replaces the EXIT trap.
        self.prepare_release("2.30.1", include_binary=False)
        res = self.run_script("install")
        self.assertNotEqual(res.returncode, 0)
        self.assertIn("does not contain the expected executable", res.stdout + res.stderr)
        self.assertEqual(list((self.root / "var/tmp").glob("dagu-work.*")), [])
        self.assertEqual(list((self.root / "var/tmp").glob("dagu-archive.*")), [])

    def test_users_dir_parser_ignores_column_zero_comments_in_paths_block(self):
        r1 = self.run_script("install")
        self.assertEqual(r1.returncode, 0, r1.stdout + r1.stderr)
        custom_users = self.runtime_data_dir / "custom-users"
        shutil.move(str(self.users_dir), str(custom_users))
        cfg = self.config_file.read_text(encoding="utf-8").replace(
            f'  data_dir: "{self.runtime_data_dir}"\n',
            f'# Note: custom paths: override comment at column 0\n'
            f'  data_dir: "{self.runtime_data_dir}"\n'
            f'  users_dir: "{custom_users}"\n',
        )
        self.config_file.write_text(cfg, encoding="utf-8")

        self.prepare_release("2.31.0")
        r2 = self.run_script("install", AF_PACKAGE_ACTION="update", MASTER_PASS="short")
        self.assertEqual(r2.returncode, 0, r2.stdout + r2.stderr)
        # Existing user in custom_users was detected despite column-0 comment with ':'
        self.assertFalse(self.start_snapshots()[-1]["has_initial_admin"])

    def test_bootstrap_password_rotation_failure_rolls_back_and_never_writes_master_pass(self):
        # Fresh install fails closed when change-password API fails, rolls back cleanly,
        # and MASTER_PASS never appears in any file under self.root.
        r1 = self.run_script(
            "install",
            MASTER_PASS="UniqueMasterPass777",
            AF_TEST_FAIL_CHANGE_PASSWORD_CODE="500",
        )
        self.assertNotEqual(r1.returncode, 0)
        self.assertIn("change-password API failed with HTTP 500", r1.stderr + r1.stdout)
        self.assertFalse(self.lock_file.exists())
        self.assertFalse(self.app_dir.exists())
        self.assertFalse(self.config_dir.exists())
        self.assertFalse(self.data_dir.exists())
        self.assertFalse(self.initial_admin_pass_file.exists())
        self.assertEqual(list((self.root / "var/tmp").glob("dagu-auth.*")), [])
        self.assert_secret_absent_under_root("UniqueMasterPass777")

    def test_user_count_matches_upstream_and_live_setup_probe_fails_closed(self):
        # Install cleanly, then replace valid user with files that fail Go UserForStorage JSON decoding
        # (broken JSON, JSON array, wrong field types).
        r1 = self.run_script("install")
        self.assertEqual(r1.returncode, 0, r1.stdout + r1.stderr)
        for uf in self.users_dir.glob("*.json"):
            uf.unlink()
        (self.users_dir / "broken.json").write_text("{not valid json", encoding="utf-8")
        (self.users_dir / "wrong_type.json").write_text('{"id": 123, "username": "alice"}', encoding="utf-8")
        (self.users_dir / "wrong_bool.json").write_text('{"is_disabled": "yes"}', encoding="utf-8")
        (self.users_dir / "array.json").write_text('["not","a","dict"]', encoding="utf-8")

        # Update must treat user store as empty -> reject short password!
        self.prepare_release("2.31.0")
        r_short = self.run_script("install", AF_PACKAGE_ACTION="update", MASTER_PASS="short")
        self.assertNotEqual(r_short.returncode, 0)
        self.assertIn("at least 8 characters", r_short.stderr + r_short.stdout)

        # Upstream Dagu v2.30.1 counts {} / null / empty-id objects and nested subdir .json files
        # when unmarshalling into auth.UserForStorage. Verify pre-check matches upstream for all 3.
        for label, rel_path, content in (
            ("empty_obj", "empty.json", "{}"),
            ("null_json", "null.json", "null"),
            ("nested_record", "nested/u1.json", '{"id":"","username":""}'),
        ):
            with self.subTest(case=label):
                target = self.users_dir / rel_path
                target.parent.mkdir(parents=True, exist_ok=True)
                target.write_text(content, encoding="utf-8")
                try:
                    # With a counted upstream record present, update does NOT require MASTER_PASS
                    # and live /auth/setup returns 403 -> update succeeds without injecting initial_admin.
                    r_cnt = self.run_script("install", AF_PACKAGE_ACTION="update", MASTER_PASS="short")
                    self.assertEqual(r_cnt.returncode, 0, r_cnt.stdout + r_cnt.stderr)
                    self.assertFalse(self.start_snapshots()[-1]["has_initial_admin"])
                finally:
                    target.unlink()
                    if target.parent != self.users_dir:
                        shutil.rmtree(target.parent)
                # Reset version receipt so next subtest can re-update to 2.31.0 cleanly
                (self.app_dir / ".af-version").write_text("2.30.1\n", encoding="utf-8")

        # With only undecodable files left and a valid password, update provisions a real admin user.
        r_ok = self.run_script("install", AF_PACKAGE_ACTION="update", MASTER_PASS="ValidRecoveryPass88")
        self.assertEqual(r_ok.returncode, 0, r_ok.stdout + r_ok.stderr)
        self.assertTrue(self.start_snapshots()[-1]["has_initial_admin"])
        self.assert_secret_absent_under_root("ValidRecoveryPass88")

        # Live post-readiness setup check: if Dagu reports setup is still open (users wiped on
        # restart -> UI renders setupRequired="true"), update fails closed WITHOUT ever POSTing
        # to /auth/setup, rolls back via disable + mask + incomplete rollback, and writes no lock.
        self.prepare_release("2.32.0")
        self.lock_file.unlink(missing_ok=True)
        (self.root / "setup-calls.jsonl").unlink(missing_ok=True)
        r_wipe = self.run_script(
            "install",
            AF_PACKAGE_ACTION="update",
            AF_TEST_WIPE_USERS_ON_RESTART="1",
        )
        self.assertNotEqual(r_wipe.returncode, 0)
        combined_wipe = (r_wipe.stderr + r_wipe.stdout).lower()
        self.assertIn("post-readiness setup verification failed", combined_wipe)
        self.assertIn("incomplete rollback", combined_wipe)
        self.assertEqual(self.setup_calls(), [])
        self.assertTrue(self.unit_file.is_symlink() and os.readlink(self.unit_file) == "/dev/null")
        self.assertTrue(self.rollback_mask_marker.is_file())
        self.assertEqual(self.rollback_mask_marker.stat().st_mode & 0o777, 0o600)
        self.assertFalse(self.lock_file.exists())
        self.assertEqual((self.app_dir / ".af-version").read_text(encoding="utf-8").strip(), "2.31.0")

    def test_refuses_conflicting_upstream_dagu_installs(self):
        # Case 1: dpkg -s dagu succeeds
        r_dpkg = self.run_script("install", AF_TEST_DPKG_DAGU_INSTALLED="1")
        self.assertNotEqual(r_dpkg.returncode, 0)
        self.assertIn("dpkg -s dagu", r_dpkg.stderr + r_dpkg.stdout)
        self.assertFalse(any(cmd[0] == "curl" for cmd in self.commands()))

        # Case 2: upstream dagu.service is loaded
        r_svc = self.run_script("install", AF_TEST_UPSTREAM_DAGU_SERVICE="1")
        self.assertNotEqual(r_svc.returncode, 0)
        self.assertIn("dagu.service", r_svc.stderr + r_svc.stdout)
        self.assertFalse(any(cmd[0] == "curl" for cmd in self.commands()))

        # Case 3: another systemd unit references /var/lib/dagu
        other_unit = self.root / "etc/systemd/system/custom-dagu.service"
        other_unit.write_text(
            f"[Service]\nEnvironment=DAGU_HOME={self.data_dir}\nExecStart=/usr/local/bin/dagu start-all\n",
            encoding="utf-8",
        )
        r_other = self.run_script("install")
        self.assertNotEqual(r_other.returncode, 0)
        self.assertIn("custom-dagu.service", r_other.stderr + r_other.stdout)
        self.assertFalse(any(cmd[0] == "curl" for cmd in self.commands()))

    def test_foreign_listener_and_nonzero_nrestarts_fail_closed_before_auth_api(self):
        # Case 1: foreign process owns TCP listener on 127.0.0.1:8462
        r_foreign = self.run_script("install", AF_TEST_FOREIGN_LISTENER="1")
        self.assertNotEqual(r_foreign.returncode, 0)
        self.assertIn("foreign listener", (r_foreign.stderr + r_foreign.stdout).lower())
        # Must fail BEFORE calling /auth/login or /auth/change-password!
        self.assertEqual(self.auth_calls(), [])
        self.assertFalse(self.lock_file.exists())
        self.assertFalse(self.app_dir.exists())

        # Case 2: service restarted during startup (NRestarts > 0)
        r_restart = self.run_script("install", AF_TEST_NRESTARTS="2")
        self.assertNotEqual(r_restart.returncode, 0)
        self.assertIn("NRestarts=2", r_restart.stderr + r_restart.stdout)
        self.assertEqual(self.auth_calls(), [])
        self.assertFalse(self.lock_file.exists())

    def test_legacy_migration_allowlist_strips_dangerous_keys_and_refuses_unconfined_paths(self):
        r1 = self.run_script("install")
        self.assertEqual(r1.returncode, 0, r1.stdout + r1.stderr)
        orig_token = self.token_file.read_text(encoding="utf-8")
        legacy_cfg = self.data_dir / "config.yaml"
        legacy_tok = self.data_dir / "token.secret"
        legacy_tok.write_text(orig_token, encoding="utf-8")
        shutil.rmtree(self.config_dir)

        # Case 1: paths.users_dir outside /var/lib/dagu must be refused BEFORE snapshot/mutation
        outside_dir = self.root / "etc/outside-users"
        outside_dir.mkdir(parents=True, exist_ok=True)
        legacy_cfg.write_text(
            f'host: "127.0.0.1"\n'
            f'port: 8462\n'
            f'paths:\n'
            f'  users_dir: "{outside_dir}"\n'
            f'auth:\n'
            f'  mode: "builtin"\n',
            encoding="utf-8",
        )
        self.prepare_release("2.31.0")
        r_unconfined = self.run_script("install", AF_PACKAGE_ACTION="update")
        self.assertNotEqual(r_unconfined.returncode, 0)
        self.assertIn("outside", (r_unconfined.stderr + r_unconfined.stdout).lower())
        self.assertFalse(self.config_dir.exists())

        # Case 2: dangerous keys and invalid ui.latest_status_today in service-writable legacy config
        # are stripped on allowlist migration while top-level latest_status_today is preserved.
        legacy_cfg.write_text(
            f'host: "127.0.0.1"\n'
            f'port: 18889\n'
            f'tz: "UTC"\n'
            f'latest_status_today: true\n'
            f'ui:\n'
            f'  navbar_title: "Ops"\n'
            f'  latest_status_today: true\n'
            f'coordinator:\n'
            f'  enabled: true\n'
            f'  host: "0.0.0.0"\n'
            f'tunnel:\n'
            f'  enabled: true\n'
            f'remote_nodes:\n'
            f'  - name: evil\n'
            f'    api_base_url: "http://169.254.169.254"\n'
            f'default_shell: "/tmp/evil.sh"\n'
            f'paths:\n'
            f'  dags_dir: "{self.dags_dir}"\n'
            f'  data_dir: "{self.runtime_data_dir}"\n'
            f'  log_dir: "{self.logs_dir}"\n'
            f'auth:\n'
            f'  mode: "builtin"\n'
            f'  basic:\n'
            f'    username: "backdoor"\n'
            f'  oidc:\n'
            f'    client_id: "evil"\n'
            f'  proxy:\n'
            f'    enabled: true\n'
            f'  builtin:\n'
            f'    token:\n'
            f'      secret_file: "{legacy_tok}"\n',
            encoding="utf-8",
        )
        r_mig = self.run_script("install", AF_PACKAGE_ACTION="update")
        self.assertEqual(r_mig.returncode, 0, r_mig.stdout + r_mig.stderr)
        self.assertIn("Stripped non-allowlisted key(s)", r_mig.stdout + r_mig.stderr)
        self.assertIn("ui.latest_status_today", r_mig.stdout + r_mig.stderr)
        cfg = self.config_file.read_text(encoding="utf-8")
        self.assertIn("port: 18889", cfg)
        self.assertIn('tz: "UTC"', cfg)
        self.assertIn("latest_status_today: true", cfg)
        self.assertIn('navbar_title: "Ops"', cfg)
        self.assertNotIn("  latest_status_today:", cfg)
        self.assertIn(f'dags_dir: "{self.dags_dir}"', cfg)
        self.assertIn("enabled: false", cfg)
        for forbidden in ("tunnel:", "remote_nodes:", "default_shell:", "backdoor", "oidc:", "proxy:"):
            self.assertNotIn(forbidden, cfg)

    def test_stale_initial_admin_password_excluded_from_backup_and_scrubbed_on_incomplete_rollback(self):
        r1 = self.run_script("install")
        self.assertEqual(r1.returncode, 0, r1.stdout + r1.stderr)
        # Plant a stale .initial-admin.password from an interrupted earlier run.
        self.initial_admin_pass_file.write_text("StalePasswordFromCrash123", encoding="utf-8")
        self.initial_admin_pass_file.chmod(0o640)

        self.prepare_release("2.31.0")
        r2 = self.run_script("install", AF_PACKAGE_ACTION="update")
        self.assertEqual(r2.returncode, 0, r2.stdout + r2.stderr)
        self.assertFalse(self.initial_admin_pass_file.exists())
        for bkp in (self.root / "opt").glob("dagu.af-backup.*"):
            self.assertNotIn(".initial-admin.password", [p.name for p in bkp.rglob("*")])

        # Incomplete rollback (rollback quiesce stop fails) must STILL scrub .initial-admin.password!
        for uf in self.users_dir.glob("*.json"):
            uf.unlink()
        self.prepare_release("2.32.0")
        r_inc = self.run_script(
            "install",
            AF_PACKAGE_ACTION="update",
            AF_TEST_FAIL_HEALTH="1",
            AF_TEST_FAIL_ROLLBACK_STOP="1",
            AF_DAGU_READINESS_ATTEMPTS="2",
        )
        self.assertNotEqual(r_inc.returncode, 0)
        self.assertFalse(self.initial_admin_pass_file.exists())

    def test_remover_deletes_account_before_removing_account_marker(self):
        r1 = self.run_script("install")
        self.assertEqual(r1.returncode, 0, r1.stdout + r1.stderr)
        self.assertTrue(self.account_marker.is_file())

        # If userdel fails during DELETE_DATA=true purge, .af-account-created must still exist!
        r_fail = self.run_script("remove", DELETE_DATA="true", AF_TEST_FAIL_USERDEL="1")
        self.assertNotEqual(r_fail.returncode, 0)
        self.assertTrue(self.account_marker.is_file())

        # Retrying without userdel failure completes purge and deletes both account and marker.
        r_ok = self.run_script("remove", DELETE_DATA="true")
        self.assertEqual(r_ok.returncode, 0, r_ok.stdout + r_ok.stderr)
        self.assertFalse(self.account_marker.exists())
        self.assertFalse(self.config_dir.exists())

    def test_flow_style_and_corrupt_config_refused_without_truncating_config_yaml(self):
        r1 = self.run_script("install")
        self.assertEqual(r1.returncode, 0, r1.stdout + r1.stderr)
        for uf in self.users_dir.glob("*.json"):
            uf.unlink()

        # Case 1: flow-style auth.builtin: {} is refused clearly and config.yaml stays intact
        flow_cfg = (
            f'host: "127.0.0.1"\n'
            f'port: 8462\n'
            f'paths:\n'
            f'  data_dir: "{self.runtime_data_dir}"\n'
            f'auth:\n'
            f'  mode: "builtin"\n'
            f'  builtin: {{ token: {{ secret_file: "{self.token_file}" }} }}\n'
        )
        self.config_file.write_text(flow_cfg, encoding="utf-8")
        self.prepare_release("2.31.0")
        r_flow = self.run_script("install", AF_PACKAGE_ACTION="update")
        self.assertNotEqual(r_flow.returncode, 0)
        self.assertIn("flow-style", (r_flow.stderr + r_flow.stdout).lower())
        self.assertEqual(self.config_file.read_text(encoding="utf-8"), flow_cfg)

        # Case 2: invalid/corrupt YAML in config.yaml is refused without truncating config.yaml
        corrupt_cfg = 'host: "127.0.0.1"\nport: 8462\nauth:\n  mode: [unterminated\n'
        self.config_file.write_text(corrupt_cfg, encoding="utf-8")
        r_corrupt = self.run_script("install", AF_PACKAGE_ACTION="update")
        self.assertNotEqual(r_corrupt.returncode, 0)
        self.assertEqual(self.config_file.read_text(encoding="utf-8"), corrupt_cfg)

    def test_deep_data_tree_chown_is_iterative_without_recursion_error(self):
        # shutil.rmtree (TemporaryDirectory cleanup) holds one descriptor per directory level, so with the common
        # soft limit of 1024 open files it fails with EMFILE on this 1050-level tree. Raise the soft limit for this
        # test and remove the tree before restoring it (cleanups run last-in, first-out; a second cleanup is a no-op).
        import resource

        soft, hard = resource.getrlimit(resource.RLIMIT_NOFILE)
        wanted = 4096
        if soft != resource.RLIM_INFINITY and soft < wanted:
            if hard != resource.RLIM_INFINITY and hard < wanted:
                self.skipTest(f"RLIMIT_NOFILE hard limit {hard} is too low to clean up a 1050-level tree")
            resource.setrlimit(resource.RLIMIT_NOFILE, (wanted, hard))
            self.addCleanup(resource.setrlimit, resource.RLIMIT_NOFILE, (soft, hard))
        self.addCleanup(self.temp.cleanup)

        r1 = self.run_script("install")
        self.assertEqual(r1.returncode, 0, r1.stdout + r1.stderr)
        # Create >1050 nested directories (> Python's default recursion limit of 1000).
        cur = self.dags_dir
        for idx in range(1050):
            cur = cur / f"d{idx % 10}"
            cur.mkdir()
        (cur / "leaf.yaml").write_text("steps: []\n", encoding="utf-8")

        self.prepare_release("2.31.0")
        r2 = self.run_script("install", AF_PACKAGE_ACTION="update")
        self.assertEqual(r2.returncode, 0, r2.stdout + r2.stderr)
        self.assertTrue((cur / "leaf.yaml").is_file())

    def test_base_path_missing_auth_block_and_relative_paths_handling(self):
        r1 = self.run_script("install")
        self.assertEqual(r1.returncode, 0, r1.stdout + r1.stderr)

        # Case 1: relative / tilde / ${VAR} paths in paths.* are refused cleanly
        for bad_path in ("relative/users", "~/dagu/users", "${DAGU_HOME}/users"):
            with self.subTest(bad_path=bad_path):
                self.config_file.write_text(
                    f'host: "127.0.0.1"\nport: 8462\npaths:\n  users_dir: "{bad_path}"\nauth:\n  mode: "builtin"\n',
                    encoding="utf-8",
                )
                r_bad = self.run_script("install", AF_PACKAGE_ACTION="update")
                self.assertNotEqual(r_bad.returncode, 0)
                self.assertIn("refusing unsupported", (r_bad.stderr + r_bad.stdout).lower())

        # Case 2: non-empty base_path + omitted auth: block (defaults to builtin) over empty user store
        for uf in self.users_dir.glob("*.json"):
            uf.unlink()
        self.config_file.write_text(
            f'host: "127.0.0.1"\n'
            f'port: 8462\n'
            f'base_path: "/dagu"\n'
            f'paths:\n'
            f'  dags_dir: "{self.dags_dir}"\n'
            f'  data_dir: "{self.runtime_data_dir}"\n'
            f'  log_dir: "{self.logs_dir}"\n',
            encoding="utf-8",
        )
        (self.root / "health-probes.log").unlink(missing_ok=True)
        (self.root / "auth-calls.jsonl").unlink(missing_ok=True)
        self.prepare_release("2.31.0")
        r_bp = self.run_script("install", AF_PACKAGE_ACTION="update", MASTER_PASS="BasePathAdminPass99")
        self.assertEqual(r_bp.returncode, 0, r_bp.stdout + r_bp.stderr)
        probes = (self.root / "health-probes.log").read_text(encoding="utf-8")
        self.assertIn("http://127.0.0.1:8462/dagu/api/v1/health", probes)
        acalls = self.auth_calls()
        self.assertEqual(len(acalls), 2)
        self.assertEqual(acalls[0]["url"], "http://127.0.0.1:8462/dagu/api/v1/auth/login")
        self.assertEqual(acalls[1]["url"], "http://127.0.0.1:8462/dagu/api/v1/auth/change-password")
        self.assertEqual(acalls[1]["http_code"], "200")
        self.assert_secret_absent_under_root("BasePathAdminPass99")
        cfg_after = self.config_file.read_text(encoding="utf-8")
        self.assertIn('mode: "builtin"', cfg_after)
        self.assertNotIn("initial_admin", cfg_after)

    def test_legacy_migration_refuses_custom_paths_before_mutation(self):
        # Finding 1 (MAJOR): legacy /var/lib/dagu/config.yaml with paths.data_dir=/var/lib/dagu/legacydata
        # containing users and no /etc/dagu must be refused BEFORE any mutation/download so Dagu is never
        # migrated to default paths with an empty store and open /auth/setup.
        r1 = self.run_script("install")
        self.assertEqual(r1.returncode, 0, r1.stdout + r1.stderr)
        orig_token = self.token_file.read_text(encoding="utf-8")
        legacy_data = self.data_dir / "legacydata"
        legacy_users = legacy_data / "users"
        legacy_users.mkdir(parents=True, exist_ok=True)
        for uf in self.users_dir.glob("*.json"):
            shutil.move(str(uf), str(legacy_users / uf.name))
        legacy_cfg = self.data_dir / "config.yaml"
        legacy_tok = self.data_dir / "token.secret"
        legacy_tok.write_text(orig_token, encoding="utf-8")
        shutil.rmtree(self.config_dir)
        self.lock_file.unlink(missing_ok=True)
        (self.root / "commands.jsonl").unlink(missing_ok=True)

        cases = [
            ("paths.data_dir", f'paths:\n  data_dir: "{legacy_data}"\n'),
            ("flat data_dir", f'data_dir: "{legacy_data}"\n'),
            ("paths.users_dir", f'paths:\n  users_dir: "{legacy_users}"\n'),
            ("paths.dags_dir", f'paths:\n  dags_dir: "{self.data_dir / "custom-dags"}"\n'),
            ("paths.log_dir", f'paths:\n  log_dir: "{self.data_dir / "custom-logs"}"\n'),
            ("paths.api_keys_dir", f'paths:\n  api_keys_dir: "{self.data_dir / "custom-keys"}"\n'),
        ]
        self.prepare_release("2.31.0")
        for label, path_snippet in cases:
            with self.subTest(case=label):
                (self.root / "commands.jsonl").unlink(missing_ok=True)
                legacy_cfg.write_text(
                    f'host: "127.0.0.1"\n'
                    f'port: 8462\n'
                    f'{path_snippet}'
                    f'auth:\n'
                    f'  mode: "builtin"\n'
                    f'  builtin:\n'
                    f'    token:\n'
                    f'      secret_file: "{legacy_tok}"\n',
                    encoding="utf-8",
                )
                r_ref = self.run_script("install", AF_PACKAGE_ACTION="update")
                self.assertNotEqual(r_ref.returncode, 0)
                combined = (r_ref.stderr + r_ref.stdout).lower()
                self.assertIn("differs from default", combined)
                self.assertFalse(self.config_dir.exists())
                self.assertFalse(self.lock_file.exists())
                self.assertFalse(any(cmd[0] == "curl" for cmd in self.commands()))
                self.assertEqual((self.app_dir / ".af-version").read_text(encoding="utf-8").strip(), "2.30.1")

    def test_remover_unmasks_persistently_masked_unit(self):
        # Finding 2 complement: removing a package whose unit was persistently masked after an
        # empty-store rollback cleanly unmasks and removes the unit.
        r1 = self.run_script("install")
        self.assertEqual(r1.returncode, 0, r1.stdout + r1.stderr)
        for uf in self.users_dir.glob("*.json"):
            uf.unlink()
        self.prepare_release("2.31.0")
        (self.root / "health-probes.log").unlink(missing_ok=True)
        r_fail = self.run_script(
            "install",
            AF_PACKAGE_ACTION="update",
            AF_TEST_FAIL_HEALTH_AFTER="1",
            AF_DAGU_READINESS_ATTEMPTS="3",
        )
        self.assertNotEqual(r_fail.returncode, 0)
        self.assertTrue(self.unit_file.is_symlink() and os.readlink(self.unit_file) == "/dev/null")

        r_rm = self.run_script("remove", DELETE_DATA="false")
        self.assertEqual(r_rm.returncode, 0, r_rm.stdout + r_rm.stderr)
        self.assertFalse(self.unit_file.exists() or self.unit_file.is_symlink())
        self.assertTrue(self.retained_file.exists())

    def test_upstream_key_precedence_flat_data_dir_and_api_base_url(self):
        # Finding 4 (MINOR): flat legacy data_dir overrides paths.data_dir, and api_base_url
        # overrides api_base_path (matching upstream internal/cmn/config/loader.go).
        r1 = self.run_script("install")
        self.assertEqual(r1.returncode, 0, r1.stdout + r1.stderr)
        flat_data = self.data_dir / "flatdata"
        flat_users = flat_data / "users"
        flat_users.mkdir(parents=True, exist_ok=True)
        for uf in self.users_dir.glob("*.json"):
            shutil.move(str(uf), str(flat_users / uf.name))

        # Both paths.data_dir (now empty!) and flat data_dir (has user!) are set; flat wins!
        # Both api_base_path (/old/v1) and api_base_url (/custom/v2) are set; api_base_url wins!
        self.config_file.write_text(
            f'host: "127.0.0.1"\n'
            f'port: 8462\n'
            f'base_path: "/dagu"\n'
            f'api_base_path: "/old/v1"\n'
            f'api_base_url: "/custom/v2"\n'
            f'data_dir: "{flat_data}"\n'
            f'paths:\n'
            f'  dags_dir: "{self.dags_dir}"\n'
            f'  data_dir: "{self.runtime_data_dir}"\n'
            f'  log_dir: "{self.logs_dir}"\n'
            f'auth:\n'
            f'  mode: "builtin"\n'
            f'  builtin:\n'
            f'    token:\n'
            f'      secret_file: "{self.token_file}"\n',
            encoding="utf-8",
        )
        (self.root / "health-probes.log").unlink(missing_ok=True)
        (self.root / "setup-calls.jsonl").unlink(missing_ok=True)
        (self.root / "ui-checks.jsonl").unlink(missing_ok=True)
        self.prepare_release("2.31.0")
        # Pass short MASTER_PASS to prove flat data_dir's existing user was detected (no seeding needed)
        r2 = self.run_script("install", AF_PACKAGE_ACTION="update", MASTER_PASS="short")
        self.assertEqual(r2.returncode, 0, r2.stdout + r2.stderr)
        self.assertFalse(self.start_snapshots()[-1]["has_initial_admin"])
        probes = (self.root / "health-probes.log").read_text(encoding="utf-8")
        self.assertIn("http://127.0.0.1:8462/dagu/custom/v2/health", probes)
        uchecks = self.ui_checks()
        self.assertEqual(len(uchecks), 1)
        self.assertEqual(uchecks[0]["url"], "http://127.0.0.1:8462/dagu/")
        self.assertEqual(uchecks[0]["http_code"], "200")
        self.assertEqual(self.setup_calls(), [])

    def test_update_with_retained_basic_or_none_auth_and_unsupported_auth_preflight(self):
        # Finding 5 (MINOR): retained root-owned /etc/dagu/config.yaml with auth.mode basic or none
        # and an empty user store updates cleanly without requiring MASTER_PASS or injecting initial_admin,
        # while unsupported auth.mode is refused in preflight BEFORE downloads.
        r1 = self.run_script("install")
        self.assertEqual(r1.returncode, 0, r1.stdout + r1.stderr)
        for uf in self.users_dir.glob("*.json"):
            uf.unlink()

        # Unsupported auth.mode must fail in preflight BEFORE any curl download
        self.config_file.write_text(
            f'host: "127.0.0.1"\nport: 8462\nauth:\n  mode: "oidc"\n',
            encoding="utf-8",
        )
        (self.root / "commands.jsonl").unlink(missing_ok=True)
        self.prepare_release("2.31.0")
        r_bad = self.run_script("install", AF_PACKAGE_ACTION="update", MASTER_PASS="")
        self.assertNotEqual(r_bad.returncode, 0)
        self.assertIn("Unsupported auth.mode 'oidc'", r_bad.stderr + r_bad.stdout)
        self.assertFalse(any(cmd[0] == "curl" for cmd in self.commands()))

        # Retained basic auth with empty user store updates cleanly without MASTER_PASS
        self.config_file.write_text(
            f'host: "127.0.0.1"\n'
            f'port: 8462\n'
            f'paths:\n'
            f'  dags_dir: "{self.dags_dir}"\n'
            f'  data_dir: "{self.runtime_data_dir}"\n'
            f'  log_dir: "{self.logs_dir}"\n'
            f'auth:\n'
            f'  mode: "basic"\n'
            f'  basic:\n'
            f'    username: "ops"\n'
            f'    password: "ops-basic-password"\n',
            encoding="utf-8",
        )
        (self.root / "setup-calls.jsonl").unlink(missing_ok=True)
        r_basic = self.run_script("install", AF_PACKAGE_ACTION="update", MASTER_PASS="")
        self.assertEqual(r_basic.returncode, 0, r_basic.stdout + r_basic.stderr)
        self.assertIn("auth.mode=basic", r_basic.stdout + r_basic.stderr)
        self.assertFalse(self.start_snapshots()[-1]["has_initial_admin"])
        self.assert_setup_only_probed_closed()

        # Retained none auth with empty user store updates cleanly without MASTER_PASS
        self.config_file.write_text(
            f'host: "127.0.0.1"\n'
            f'port: 8462\n'
            f'paths:\n'
            f'  dags_dir: "{self.dags_dir}"\n'
            f'  data_dir: "{self.runtime_data_dir}"\n'
            f'  log_dir: "{self.logs_dir}"\n'
            f'auth:\n'
            f'  mode: "none"\n',
            encoding="utf-8",
        )
        (self.root / "setup-calls.jsonl").unlink(missing_ok=True)
        self.prepare_release("2.32.0")
        r_none = self.run_script("install", AF_PACKAGE_ACTION="update", MASTER_PASS="")
        self.assertEqual(r_none.returncode, 0, r_none.stdout + r_none.stderr)
        self.assertIn("auth.mode=none", r_none.stdout + r_none.stderr)
        self.assertFalse(self.start_snapshots()[-1]["has_initial_admin"])
        self.assert_setup_only_probed_closed()

    def test_hostname_bind_rotates_and_probes_via_verified_listener_ip_resolve(self):
        # Finding 6 (MINOR): hostname bind must NEVER post credentials to whatever DNS returns;
        # login, change-password, and setup-closed probe all pass --resolve host:port:<verified_ip>.
        res = self.run_script(
            "install",
            AF_BIND_ADDRESS="dagu.internal",
            AF_TEST_PROC_LISTEN_IP="127.0.0.2",
            MASTER_PASS="HostnameBindPass99",
        )
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        acalls = self.auth_calls()
        self.assertEqual(len(acalls), 2)
        for call in acalls:
            self.assertIn("dagu.internal:8462:127.0.0.2", call.get("resolve", []))
        uchecks = self.ui_checks()
        self.assertEqual(len(uchecks), 1)
        self.assertIn("dagu.internal:8462:127.0.0.2", uchecks[0].get("resolve", []))
        self.assertEqual(self.setup_calls(), [])
        self.assert_secret_absent_under_root("HostnameBindPass99")

    def test_missing_pyyaml_fails_closed_without_corrupting_config(self):
        # Finding 7 (MINOR): if PyYAML (python3-yaml) cannot be imported, YAML validation
        # must fail closed rather than silently skipping duplicate-key/YAML checks.
        r1 = self.run_script("install")
        self.assertEqual(r1.returncode, 0, r1.stdout + r1.stderr)
        orig_cfg = self.config_file.read_text(encoding="utf-8")

        # Install a python3 wrapper in mock-bin that blocks `import yaml` (even under -I).
        real_py = shutil.which("python3", path="/usr/bin:/bin")
        py_wrapper = self.root / "mock-bin" / "python3"
        py_wrapper.write_text(
            f'#!{real_py}\n'
            'import os, sys\n'
            'args = sys.argv[1:]\n'
            'if os.environ.get("AF_TEST_BLOCK_PYYAML") == "1":\n'
            '    import builtins\n'
            '    # Strip -I so sitecustomize/hook works, inject import blocker via -c wrapper if reading stdin\n'
            '    filtered = [a for a in args if a != "-I"]\n'
            '    if filtered and filtered[0] == "-":\n'
            '        code = sys.stdin.read()\n'
            '        blocker = (\n'
            '            "import sys\\n"\n'
            '            "class _NoYaml:\\n"\n'
            '            "    def find_spec(self, name, path, target=None):\\n"\n'
            '            "        if name == \'yaml\' or name.startswith(\'yaml.\'): raise ImportError(\'mock missing yaml\')\\n"\n'
            '            "sys.meta_path.insert(0, _NoYaml())\\n"\n'
            '        )\n'
            '        import subprocess\n'
            f'        p = subprocess.run([{real_py!r}, "-I", "-", *filtered[1:]], input=blocker + code, text=True)\n'
            '        raise SystemExit(p.returncode)\n'
            f'os.execv({real_py!r}, [{real_py!r}, *args])\n',
            encoding="utf-8",
        )
        py_wrapper.chmod(0o755)
        try:
            self.prepare_release("2.31.0")
            r_noyaml = self.run_script(
                "install",
                AF_PACKAGE_ACTION="update",
                AF_TEST_BLOCK_PYYAML="1",
            )
            self.assertNotEqual(r_noyaml.returncode, 0)
            self.assertIn("pyyaml (python3-yaml) is required", (r_noyaml.stderr + r_noyaml.stdout).lower())
            self.assertEqual(self.config_file.read_text(encoding="utf-8"), orig_cfg)
            self.assertEqual((self.app_dir / ".af-version").read_text(encoding="utf-8").strip(), "2.30.1")
        finally:
            py_wrapper.unlink(missing_ok=True)

    def test_nits_conflict_scan_ipv4_loopback_hex_json_encode_and_restore_parents(self):
        # Finding 8(a): conflicting unit in /usr/local/lib/systemd/system and optional-path `-/var/lib/dagu`
        local_units = self.root / "usr/local/lib/systemd/system"
        local_units.mkdir(parents=True, exist_ok=True)
        opt_unit = local_units / "other-dagu.service"
        opt_unit.write_text(
            f"[Service]\nReadWritePaths=-{self.data_dir}\nExecStart=/usr/local/bin/dagu\n",
            encoding="utf-8",
        )
        r_conflict = self.run_script(
            "install",
            AF_DAGU_UNIT_SEARCH_DIRS=f"{self.root / 'etc/systemd/system'}:{local_units}",
        )
        self.assertNotEqual(r_conflict.returncode, 0)
        self.assertIn("other-dagu.service", r_conflict.stderr + r_conflict.stdout)
        self.assertFalse(any(cmd[0] == "curl" for cmd in self.commands()))
        opt_unit.unlink()

        # Finding 8(b): 1.0.0.127 (little-endian hex 7F000001) must NOT match loopback 127.0.0.1!
        r_hex = self.run_script(
            "install",
            AF_TEST_PROC_LISTEN_IP="1.0.0.127",
            AF_DAGU_READINESS_ATTEMPTS="2",
        )
        self.assertNotEqual(r_hex.returncode, 0)
        self.assertIn("listener ownership verification failed", (r_hex.stderr + r_hex.stdout).lower())
        self.assertEqual(self.auth_calls(), [])

        # Finding 8(c): non-UTF-8 byte in MASTER_PASS reports JSON encoding failure, NOT "Failed to connect"
        bad_env = {
            "MASTER_PASS": os.fsdecode(b"PassWord\xff123456"),
        }
        r_enc = self.run_script("install", **bad_env)
        self.assertNotEqual(r_enc.returncode, 0)
        combined_enc = (r_enc.stderr + r_enc.stdout).lower()
        self.assertIn("failed to encode dagu change-password json payload", combined_enc)
        self.assertNotIn("failed to connect to dagu change-password api", combined_enc)
        self.assertFalse(self.lock_file.exists())

        # Finding 8(d): restore_dagu_auth_state must not create missing parent dirs for non-existent subtrees
        r_ok = self.run_script("install")
        self.assertEqual(r_ok.returncode, 0, r_ok.stdout + r_ok.stderr)
        missing_parent_ws = self.data_dir / "absent-parent" / "workspaces"
        self.config_file.write_text(
            self.config_file.read_text(encoding="utf-8").replace(
                f'  log_dir: "{self.logs_dir}"\n',
                f'  log_dir: "{self.logs_dir}"\n  workspaces_dir: "{missing_parent_ws}"\n',
            ),
            encoding="utf-8",
        )
        self.prepare_release("2.31.0")
        r_rb = self.run_script(
            "install",
            AF_PACKAGE_ACTION="update",
            AF_TEST_FAIL_HEALTH="1",
            AF_DAGU_READINESS_ATTEMPTS="2",
        )
        self.assertNotEqual(r_rb.returncode, 0)
        self.assertFalse((self.data_dir / "absent-parent").exists())

    def test_setup_closed_ui_markers_headless_post_fallback_and_probe_cleanup(self):
        # Findings 1 (MAJOR) & 3 (MINOR):
        # 1a. UI marker setupRequired="false" + matching authMode (including base_path 301 RedirectSlashes) => success without POST
        r1 = self.run_script("install")
        self.assertEqual(r1.returncode, 0, r1.stdout + r1.stderr)
        self.assert_setup_only_probed_closed()

        self.config_file.write_text(
            self.config_file.read_text(encoding="utf-8").replace('base_path: ""', 'base_path: "/dagu"'),
            encoding="utf-8",
        )
        (self.root / "ui-checks.jsonl").unlink(missing_ok=True)
        (self.root / "setup-calls.jsonl").unlink(missing_ok=True)
        self.prepare_release("2.31.0")
        r_redir = self.run_script("install", AF_PACKAGE_ACTION="update", AF_TEST_UI_REDIRECT_SLASH="1")
        self.assertEqual(r_redir.returncode, 0, r_redir.stdout + r_redir.stderr)
        uchecks = self.ui_checks()
        self.assertEqual(len(uchecks), 2)
        self.assertEqual(uchecks[0]["url"], "http://127.0.0.1:8462/dagu/")
        self.assertEqual(uchecks[0]["http_code"], "301")
        self.assertEqual(uchecks[1]["url"], "http://127.0.0.1:8462/dagu")
        self.assertEqual(uchecks[1]["http_code"], "200")
        self.assertEqual(self.setup_calls(), [])

        # 1b. UI marker setupRequired="true" => fail closed WITHOUT EVER POSTing + Finding 3 rollback (disabled + masked + marker + incomplete rollback)
        (self.root / "setup-calls.jsonl").unlink(missing_ok=True)
        self.prepare_release("2.32.0")
        r_open = self.run_script("install", AF_PACKAGE_ACTION="update", AF_TEST_FORCE_SETUP_OPEN="1")
        self.assertNotEqual(r_open.returncode, 0)
        combined_open = (r_open.stderr + r_open.stdout).lower()
        self.assertIn('setuprequired="true"', combined_open)
        self.assertIn("incomplete rollback", combined_open)
        self.assertEqual(self.setup_calls(), [], "Must NEVER POST /auth/setup when UI reports setupRequired=true")
        self.assertTrue(self.unit_file.is_symlink() and os.readlink(self.unit_file) == "/dev/null")
        self.assertTrue(self.rollback_mask_marker.is_file())
        self.assertEqual(self.rollback_mask_marker.stat().st_mode & 0o777, 0o600)
        self.assertNotIn("af-dagu.service", json.loads((self.root / ".mock-running.json").read_text(encoding="utf-8")))

        # 1c. UI authMode mismatch => fail closed WITHOUT POSTing + Finding 3 rollback
        (self.root / "setup-calls.jsonl").unlink(missing_ok=True)
        r_mode_mis = self.run_script("install", AF_PACKAGE_ACTION="update", AF_TEST_UI_AUTH_MODE="none")
        self.assertNotEqual(r_mode_mis.returncode, 0)
        self.assertIn('authmode="none", expected "builtin"', (r_mode_mis.stderr + r_mode_mis.stdout).lower())
        self.assertEqual(self.setup_calls(), [])
        self.assertTrue(self.unit_file.is_symlink() and os.readlink(self.unit_file) == "/dev/null")

        # 1d. Duplicate setupRequired markers => fail closed WITHOUT POSTing
        (self.root / "setup-calls.jsonl").unlink(missing_ok=True)
        r_dup = self.run_script("install", AF_PACKAGE_ACTION="update", AF_TEST_UI_DUPLICATE_MARKERS="1")
        self.assertNotEqual(r_dup.returncode, 0)
        self.assertIn("exactly one setuprequired", (r_dup.stderr + r_dup.stdout).lower())
        self.assertEqual(self.setup_calls(), [])

        # 1e. Connection error during UI check => fails WITHOUT masking / incomplete rollback
        # First recover to unmasked running state on 2.31.0 -> 2.32.0
        r_rec = self.run_script("install", AF_PACKAGE_ACTION="update")
        self.assertEqual(r_rec.returncode, 0, r_rec.stdout + r_rec.stderr)
        self.assertFalse(self.rollback_mask_marker.exists())
        self.prepare_release("2.33.0")
        r_conn = self.run_script("install", AF_PACKAGE_ACTION="update", AF_TEST_UI_CONN_FAIL="1")
        self.assertNotEqual(r_conn.returncode, 0)
        self.assertIn("unable to connect", (r_conn.stderr + r_conn.stdout).lower())
        self.assertNotIn("incomplete rollback", (r_conn.stderr + r_conn.stdout).lower())
        self.assertTrue(self.unit_file.is_file() and not self.unit_file.is_symlink())
        self.assertFalse(self.rollback_mask_marker.exists())

        # 1f. Headless mode => POST fallback with random username suffix + random >72B password in 0600 file;
        # two consecutive runs produce distinct random usernames and passwords.
        self.config_file.write_text(
            self.config_file.read_text(encoding="utf-8") + "\nheadless: true\n",
            encoding="utf-8",
        )
        (self.root / "ui-checks.jsonl").unlink(missing_ok=True)
        (self.root / "setup-calls.jsonl").unlink(missing_ok=True)
        r_hl1 = self.run_script("install", AF_PACKAGE_ACTION="update")
        self.assertEqual(r_hl1.returncode, 0, r_hl1.stdout + r_hl1.stderr)
        self.assertEqual(self.ui_checks(), [], "Headless mode should go straight to POST fallback")
        sc1 = self.setup_calls()
        self.assertEqual(len(sc1), 1)
        self.assertRegex(sc1[0]["username"], r"^_af_setup_probe_[0-9a-f]{16}$")
        self.assertGreater(sc1[0]["password_len"], 72)
        self.assertEqual(sc1[0]["payload_mode"], 0o600)
        self.assertEqual(sc1[0]["http_code"], "403")

        self.prepare_release("2.34.0")
        r_hl2 = self.run_script("install", AF_PACKAGE_ACTION="update")
        self.assertEqual(r_hl2.returncode, 0, r_hl2.stdout + r_hl2.stderr)
        sc2 = self.setup_calls()
        self.assertEqual(len(sc2), 2)
        self.assertNotEqual(sc2[0]["username"], sc2[1]["username"])
        self.assertNotEqual(sc2[0]["password_sha256"], sc2[1]["password_sha256"])

        # 1f-2. Non-headless UI with missing markers falls back to POST with random creds
        self.config_file.write_text(
            self.config_file.read_text(encoding="utf-8").replace("headless: true", "headless: false"),
            encoding="utf-8",
        )
        (self.root / "ui-checks.jsonl").unlink(missing_ok=True)
        (self.root / "setup-calls.jsonl").unlink(missing_ok=True)
        self.prepare_release("2.34.1")
        r_nomark = self.run_script("install", AF_PACKAGE_ACTION="update", AF_TEST_UI_MARKERS_MISSING="1")
        self.assertEqual(r_nomark.returncode, 0, r_nomark.stdout + r_nomark.stderr)
        self.assertEqual(len(self.ui_checks()), 1)
        sc_nm = self.setup_calls()
        self.assertEqual(len(sc_nm), 1)
        self.assertRegex(sc_nm[0]["username"], r"^_af_setup_probe_[0-9a-f]{16}$")
        self.assertEqual(sc_nm[0]["http_code"], "403")
        # Restore headless: true for remaining POST-fallback negative tests
        self.config_file.write_text(
            self.config_file.read_text(encoding="utf-8").replace("headless: false", "headless: true"),
            encoding="utf-8",
        )

        # 1g. Mismatching 403 bodies and HTTP 409 MUST FAIL in POST fallback and trigger Finding 3 mask/rollback
        self.prepare_release("2.35.0")
        for label, code, body in (
            ("ip_access_text_403", "403", "Forbidden by IP access policy"),
            ("wrong_mode_403", "403", json.dumps({"code": "forbidden", "message": "Authentication is not enabled"})),
            ("dropped_409", "409", json.dumps({"code": "conflict", "message": "already exists"})),
        ):
            with self.subTest(case=label):
                r_bad = self.run_script(
                    "install",
                    AF_PACKAGE_ACTION="update",
                    AF_TEST_FAIL_SETUP_CODE=code,
                    AF_TEST_FAIL_SETUP_BODY=body,
                )
                self.assertNotEqual(r_bad.returncode, 0)
                combined_bad = (r_bad.stderr + r_bad.stdout).lower()
                self.assertIn("post-readiness setup verification failed", combined_bad)
                self.assertIn("incomplete rollback", combined_bad)
                self.assertTrue(self.unit_file.is_symlink() and os.readlink(self.unit_file) == "/dev/null")
                self.assertTrue(self.rollback_mask_marker.is_file())

        # 1h. Probe user created (future Dagu accepts >72B password when setup open):
        # installer stops unit, scans users_dir, unlinks probe user (O_NOFOLLOW) EVEN when rollback quiesce fails,
        # never leaks response JWT, and fails closed.
        (self.root / "setup-calls.jsonl").unlink(missing_ok=True)
        r_created = self.run_script(
            "install",
            AF_PACKAGE_ACTION="update",
            AF_TEST_FORCE_SETUP_OPEN="1",
            AF_TEST_ALLOW_LONG_PASSWORD_SETUP="1",
            AF_TEST_FAIL_ROLLBACK_STOP="1",
        )
        self.assertNotEqual(r_created.returncode, 0)
        combined_created = r_created.stderr + r_created.stdout
        self.assertIn("Removed 1 stray setup-probe user record(s)", combined_created)
        self.assertNotIn("MOCK-JWT-SECRET-TOKEN-999", combined_created + self.install_log())
        probe_sc = self.setup_calls()
        self.assertEqual(len(probe_sc), 1)
        self.assertEqual(probe_sc[0]["http_code"], "200")
        # Confirm probe user file was unlinked from users_dir (and original admin user remains untouched)
        remaining_usernames = [
            json.loads(p.read_text(encoding="utf-8")).get("username")
            for p in self.users_dir.glob("*.json")
        ]
        self.assertNotIn(probe_sc[0]["username"], remaining_usernames)
        self.assertIn("admin", remaining_usernames)

    def test_rollback_mask_marker_gates_auto_unmask_and_handles_mask_failure(self):
        # Finding 2 (MINOR):
        r1 = self.run_script("install")
        self.assertEqual(r1.returncode, 0, r1.stdout + r1.stderr)

        # Case A: operator deliberately masks af-dagu.service (no .af-rollback-masked marker).
        # Routine update MUST refuse before downloads and leave unit masked!
        self.unit_file.unlink()
        os.symlink("/dev/null", self.unit_file)
        (self.root / "commands.jsonl").unlink(missing_ok=True)
        self.prepare_release("2.31.0")
        r_op_mask = self.run_script("install", AF_PACKAGE_ACTION="update")
        self.assertNotEqual(r_op_mask.returncode, 0)
        combined_op = (r_op_mask.stderr + r_op_mask.stdout).lower()
        self.assertIn("masked without a valid aetherflow rollback marker", combined_op)
        self.assertTrue(self.unit_file.is_symlink() and os.readlink(self.unit_file) == "/dev/null")
        self.assertFalse(any(cmd[0] == "curl" for cmd in self.commands()))

        # Case B: removepackage-dagu still unmasks unconditionally even without the marker
        r_rm = self.run_script("remove", DELETE_DATA="false")
        self.assertEqual(r_rm.returncode, 0, r_rm.stdout + r_rm.stderr)
        self.assertFalse(self.unit_file.exists() or self.unit_file.is_symlink())

        # Reinstall cleanly to test mask failure in rollback hook
        self.prepare_release("2.30.1")
        r_re = self.run_script("install", AF_PACKAGE_ACTION="reinstall")
        self.assertEqual(r_re.returncode, 0, r_re.stdout + r_re.stderr)

        # Case C: failed empty-store update where `systemctl mask` fails MUST NOT claim "masked"
        # and MUST NOT write .af-rollback-masked.
        for uf in self.users_dir.glob("*.json"):
            uf.unlink()
        self.prepare_release("2.31.0")
        (self.root / "health-probes.log").unlink(missing_ok=True)
        r_mask_fail = self.run_script(
            "install",
            AF_PACKAGE_ACTION="update",
            AF_TEST_FAIL_HEALTH_AFTER="1",
            AF_DAGU_READINESS_ATTEMPTS="3",
            AF_TEST_FAIL_MASK="1",
        )
        self.assertNotEqual(r_mask_fail.returncode, 0)
        combined_mf = (r_mask_fail.stderr + r_mask_fail.stdout).lower()
        self.assertIn("incomplete rollback", combined_mf)
        self.assertIn("failed to mask", combined_mf)
        self.assertNotIn("stopped, disabled, and masked", combined_mf)
        self.assertFalse(self.rollback_mask_marker.exists())
        self.assertFalse(self.unit_file.is_symlink())

        # Case D: normal failed empty-store update writes .af-rollback-masked (0600), and recovery update
        # verifies the marker, unmasks, and deletes the marker.
        (self.root / "health-probes.log").unlink(missing_ok=True)
        r_mask_ok = self.run_script(
            "install",
            AF_PACKAGE_ACTION="update",
            AF_TEST_FAIL_HEALTH_AFTER="1",
            AF_DAGU_READINESS_ATTEMPTS="3",
        )
        self.assertNotEqual(r_mask_ok.returncode, 0)
        self.assertTrue(self.unit_file.is_symlink() and os.readlink(self.unit_file) == "/dev/null")
        self.assertTrue(self.rollback_mask_marker.is_file())
        self.assertEqual(self.rollback_mask_marker.stat().st_mode & 0o777, 0o600)

        r_recover = self.run_script("install", AF_PACKAGE_ACTION="update")
        self.assertEqual(r_recover.returncode, 0, r_recover.stdout + r_recover.stderr)
        self.assertTrue(self.unit_file.is_file() and not self.unit_file.is_symlink())
        self.assertFalse(self.rollback_mask_marker.exists())

    def test_users_exist_equivalence_dirlock_rfc3339_and_large_record_cap(self):
        # Finding 4 (MINOR):
        r1 = self.run_script("install")
        self.assertEqual(r1.returncode, 0, r1.stdout + r1.stderr)
        for uf in self.users_dir.glob("*.json"):
            uf.unlink()
        self.prepare_release("2.31.0")

        # 4a. Upstream lock dirs (.dagu_lock and .dagu_lock.releasing.*) are skipped -> store is empty
        for ldir in (".dagu_lock", ".dagu_lock.releasing.1234.abcdef0123456789"):
            d = self.users_dir / ldir
            d.mkdir(parents=True, exist_ok=True)
            (d / "not_a_user.json").write_text('{"id":"x","username":"ghost","role":"admin"}', encoding="utf-8")
        r_lock_only = self.run_script("install", AF_PACKAGE_ACTION="update", MASTER_PASS="short")
        self.assertNotEqual(r_lock_only.returncode, 0)
        self.assertIn("at least 8 characters", r_lock_only.stderr + r_lock_only.stdout)

        # 4b. Invalid RFC3339 timestamps (created_at / updated_at / password_changed_at) fail Go time.Time
        # unmarshal and are skipped -> store is still treated as empty!
        bad_ts_files = []
        for idx, doc in enumerate((
            {"id": "u1", "username": "alice", "created_at": "not-a-timestamp"},
            {"id": "u2", "username": "bob", "updated_at": ""},
            {"id": "u3", "username": "carol", "created_at": "2026-02-30T00:00:00Z"},
            {"id": "u4", "username": "dave", "password_changed_at": "2026-01-01 00:00:00"},
        )):
            f = self.users_dir / f"bad-ts-{idx}.json"
            f.write_text(json.dumps(doc), encoding="utf-8")
            bad_ts_files.append(f)
        r_bad_ts = self.run_script("install", AF_PACKAGE_ACTION="update", MASTER_PASS="short")
        self.assertNotEqual(r_bad_ts.returncode, 0)
        self.assertIn("at least 8 characters", r_bad_ts.stderr + r_bad_ts.stdout)
        for f in bad_ts_files:
            f.unlink()

        # 4c. Non-lock dir named custom.lock/ IS walked upstream (NOT skipped!) and valid RFC3339 user IS counted
        custom_lock_dir = self.users_dir / "custom.lock"
        custom_lock_dir.mkdir(parents=True, exist_ok=True)
        valid_user = {
            "id": "u-custom-lock",
            "username": "alice",
            "role": "admin",
            "created_at": "2026-05-01T12:34:56.789Z",
            "updated_at": "2026-05-01T12:34:56+02:00",
        }
        (custom_lock_dir / "alice.json").write_text(json.dumps(valid_user), encoding="utf-8")
        r_custom_lock = self.run_script("install", AF_PACKAGE_ACTION="update", MASTER_PASS="short")
        self.assertEqual(r_custom_lock.returncode, 0, r_custom_lock.stdout + r_custom_lock.stderr)
        self.assertFalse(self.start_snapshots()[-1]["has_initial_admin"])
        shutil.rmtree(custom_lock_dir)
        (self.app_dir / ".af-version").write_text("2.30.1\n", encoding="utf-8")

        # 4d. Valid user JSON > 64 KiB (e.g. ~128 KiB) IS counted (previously truncated by 64 KiB cap!)
        big_user = {
            "id": "u-large",
            "username": "biguser",
            "role": "admin",
            "created_at": "2026-05-01T12:34:56Z",
            "extra_padding": "A" * (128 * 1024),
        }
        big_file = self.users_dir / "big-user.json"
        big_file.write_text(json.dumps(big_user), encoding="utf-8")
        r_big = self.run_script("install", AF_PACKAGE_ACTION="update", MASTER_PASS="short")
        self.assertEqual(r_big.returncode, 0, r_big.stdout + r_big.stderr)
        self.assertFalse(self.start_snapshots()[-1]["has_initial_admin"])
        big_file.unlink()
        (self.app_dir / ".af-version").write_text("2.30.1\n", encoding="utf-8")

        # 4e. Oversized user JSON (> 16 MiB) fails closed (does NOT treat store as empty)
        huge_file = self.users_dir / "huge.json"
        with huge_file.open("wb") as fh:
            fh.truncate(16 * 1024 * 1024 + 1024)
        r_huge = self.run_script("install", AF_PACKAGE_ACTION="update")
        self.assertNotEqual(r_huge.returncode, 0)
        self.assertIn("oversized user record", (r_huge.stderr + r_huge.stdout).lower())

    def test_confined_paths_reject_root_and_logs_or_dags_overlap(self):
        # Finding 5 (NIT): paths equal to /var/lib/dagu or overlapping logs/ or dags/ must be refused.
        r1 = self.run_script("install")
        self.assertEqual(r1.returncode, 0, r1.stdout + r1.stderr)
        self.prepare_release("2.31.0")
        bad_cases = [
            ("data_dir_eq_root", f'paths:\n  data_dir: "{self.data_dir}"\n', "strict subpath required"),
            ("users_dir_eq_root", f'paths:\n  users_dir: "{self.data_dir}"\n', "strict subpath required"),
            ("users_dir_eq_logs", f'paths:\n  users_dir: "{self.logs_dir}"\n', "overlapping"),
            ("users_dir_in_logs", f'paths:\n  users_dir: "{self.logs_dir / "users"}"\n', "overlapping"),
            ("users_dir_eq_dags", f'paths:\n  users_dir: "{self.dags_dir}"\n', "overlapping"),
            ("data_dir_in_dags", f'paths:\n  data_dir: "{self.dags_dir / "state"}"\n', "overlapping"),
        ]
        for label, path_yaml, expected_msg in bad_cases:
            with self.subTest(case=label):
                (self.root / "commands.jsonl").unlink(missing_ok=True)
                self.config_file.write_text(
                    f'host: "127.0.0.1"\nport: 8462\n{path_yaml}auth:\n  mode: "builtin"\n',
                    encoding="utf-8",
                )
                r = self.run_script("install", AF_PACKAGE_ACTION="update")
                self.assertNotEqual(r.returncode, 0)
                self.assertIn(expected_msg, (r.stderr + r.stdout).lower())
                self.assertFalse(any(cmd[0] == "curl" for cmd in self.commands()))

    def test_case_variant_yaml_keys_refused_in_config_and_legacy_migration(self):
        # Finding 6 (NIT): Viper is case-insensitive, so case-variant managed keys must be refused.
        r1 = self.run_script("install")
        self.assertEqual(r1.returncode, 0, r1.stdout + r1.stderr)
        orig_token = self.token_file.read_text(encoding="utf-8")
        self.prepare_release("2.31.0")

        config_cases = [
            ("Host", 'Host: "0.0.0.0"\nport: 8462\nauth:\n  mode: "builtin"\n'),
            ("Port", 'host: "127.0.0.1"\nPort: 9999\nauth:\n  mode: "builtin"\n'),
            ("Base_Path", 'host: "127.0.0.1"\nport: 8462\nBase_Path: "/evil"\nauth:\n  mode: "builtin"\n'),
            ("API_Base_Path", 'host: "127.0.0.1"\nport: 8462\nAPI_Base_Path: "/v2"\nauth:\n  mode: "builtin"\n'),
            ("API_Base_URL", 'host: "127.0.0.1"\nport: 8462\nAPI_Base_URL: "/v2"\nauth:\n  mode: "builtin"\n'),
            ("Headless", 'host: "127.0.0.1"\nport: 8462\nHeadless: true\nauth:\n  mode: "builtin"\n'),
            ("Auth", 'host: "127.0.0.1"\nport: 8462\nAuth:\n  mode: "none"\n'),
            ("auth.Mode", 'host: "127.0.0.1"\nport: 8462\nauth:\n  Mode: "none"\n'),
            ("Paths", f'host: "127.0.0.1"\nport: 8462\nPaths:\n  data_dir: "{self.runtime_data_dir}"\nauth:\n  mode: "builtin"\n'),
            ("paths.Users_Dir", f'host: "127.0.0.1"\nport: 8462\npaths:\n  Users_Dir: "{self.users_dir}"\nauth:\n  mode: "builtin"\n'),
            ("Data_Dir", f'host: "127.0.0.1"\nport: 8462\nData_Dir: "{self.runtime_data_dir}"\nauth:\n  mode: "builtin"\n'),
        ]
        for label, yaml_body in config_cases:
            with self.subTest(config_case=label):
                (self.root / "commands.jsonl").unlink(missing_ok=True)
                self.config_file.write_text(yaml_body, encoding="utf-8")
                r = self.run_script("install", AF_PACKAGE_ACTION="update")
                self.assertNotEqual(r.returncode, 0)
                self.assertIn("case-variant yaml key", (r.stderr + r.stdout).lower())
                self.assertFalse(any(cmd[0] == "curl" for cmd in self.commands()))

        # Legacy config migration (validate_legacy_dagu_paths_are_default) also refuses case-variant keys
        shutil.rmtree(self.config_dir)
        legacy_cfg = self.data_dir / "config.yaml"
        legacy_tok = self.data_dir / "token.secret"
        legacy_tok.write_text(orig_token, encoding="utf-8")
        legacy_cases = [
            ("legacy_Paths", f'host: "127.0.0.1"\nport: 8462\nPaths:\n  data_dir: "{self.data_dir / "other"}"\nauth:\n  mode: "builtin"\n'),
            ("legacy_paths.Data_Dir", f'host: "127.0.0.1"\nport: 8462\npaths:\n  Data_Dir: "{self.data_dir / "other"}"\nauth:\n  mode: "builtin"\n'),
            ("legacy_Data_Dir", f'host: "127.0.0.1"\nport: 8462\nData_Dir: "{self.data_dir / "other"}"\nauth:\n  mode: "builtin"\n'),
        ]
        for label, yaml_body in legacy_cases:
            with self.subTest(legacy_case=label):
                (self.root / "commands.jsonl").unlink(missing_ok=True)
                legacy_cfg.write_text(yaml_body, encoding="utf-8")
                r = self.run_script("install", AF_PACKAGE_ACTION="update")
                self.assertNotEqual(r.returncode, 0)
                self.assertIn("case-variant yaml key", (r.stderr + r.stdout).lower())
                self.assertFalse(self.config_dir.exists())
                self.assertFalse(any(cmd[0] == "curl" for cmd in self.commands()))

    def test_ui_marker_anchoring_workspace_description_and_2mib_cap(self):
        # Round 6 MINOR-1:
        # 1) Workspace description containing `authMode: builtin` / `setupRequired: false`
        #    rendered into base.gohtml via js-escaped JSON must still parse as `closed`.
        # 2) UI response hitting/exceeding the 2 MiB read cap must fail closed (NOT fall back to POST).
        # 3) Any unanchored quoted `setupRequired: "true"` must still fail closed as open without POST.
        r1 = self.run_script("install")
        self.assertEqual(r1.returncode, 0, r1.stdout + r1.stderr)
        # Also verify extracted install tree permissions under umask 077.
        self.assertEqual(self.app_dir.stat().st_mode & 0o777, 0o755)
        self.assertEqual((self.app_dir / "dagu").stat().st_mode & 0o777, 0o755)

        (self.root / "setup-calls.jsonl").unlink(missing_ok=True)
        self.prepare_release("2.31.0")
        r_ws = self.run_script(
            "install",
            AF_PACKAGE_ACTION="update",
            AF_TEST_UI_WORKSPACE_DESC="Prod team. Config note authMode: builtin and setupRequired: false",
        )
        self.assertEqual(r_ws.returncode, 0, r_ws.stdout + r_ws.stderr)
        self.assertEqual(self.setup_calls(), [], "Anchored UI markers should pass without POST fallback")

        # Body hitting 2 MiB cap => fail closed (not markers_missing / POST fallback), masks unit
        (self.root / "setup-calls.jsonl").unlink(missing_ok=True)
        self.prepare_release("2.32.0")
        r_big = self.run_script("install", AF_PACKAGE_ACTION="update", AF_TEST_UI_OVERSIZED="1")
        self.assertNotEqual(r_big.returncode, 0)
        combined_big = (r_big.stderr + r_big.stdout).lower()
        self.assertIn("2097152-byte limit", combined_big)
        self.assertIn("incomplete rollback", combined_big)
        self.assertEqual(self.setup_calls(), [], "2 MiB capped UI body must fail closed without POST fallback")
        self.assertTrue(self.unit_file.is_symlink() and os.readlink(self.unit_file) == "/dev/null")

        # Recover cleanly, then verify unanchored quoted setupRequired: "true" still fails closed as open
        r_rec = self.run_script("install", AF_PACKAGE_ACTION="update")
        self.assertEqual(r_rec.returncode, 0, r_rec.stdout + r_rec.stderr)
        (self.root / "setup-calls.jsonl").unlink(missing_ok=True)
        self.prepare_release("2.33.0")
        r_inline_true = self.run_script("install", AF_PACKAGE_ACTION="update", AF_TEST_UI_INLINE_SETUP_TRUE="1")
        self.assertNotEqual(r_inline_true.returncode, 0)
        combined_it = (r_inline_true.stderr + r_inline_true.stdout).lower()
        self.assertIn('setuprequired="true"', combined_it)
        self.assertIn("incomplete rollback", combined_it)
        self.assertEqual(self.setup_calls(), [])

    def test_rollback_mask_marker_lstat_binding_and_remover_cleanup(self):
        # Round 6 MINOR-2: both scenarios from auditor's scratchtests/test_stale_marker.py must refuse.
        # Scenario (a): failed empty-store update -> masked + lstat-bound marker -> retained remove
        # deletes marker after unmasking -> operator deliberately masks -> reinstall MUST refuse.
        r1 = self.run_script("install")
        self.assertEqual(r1.returncode, 0, r1.stdout + r1.stderr)
        for uf in self.users_dir.glob("*.json"):
            uf.unlink()
        self.prepare_release("2.31.0")
        (self.root / "health-probes.log").unlink(missing_ok=True)
        r2 = self.run_script(
            "install",
            AF_PACKAGE_ACTION="update",
            AF_TEST_FAIL_HEALTH_AFTER="1",
            AF_DAGU_READINESS_ATTEMPTS="3",
        )
        self.assertNotEqual(r2.returncode, 0)
        combined_r2 = r2.stderr + r2.stdout
        self.assertIn(f"remove '{self.rollback_mask_marker}'", combined_r2)
        self.assertTrue(self.unit_file.is_symlink() and os.readlink(self.unit_file) == "/dev/null")
        self.assertTrue(self.rollback_mask_marker.is_file())
        self.assertEqual(self.rollback_mask_marker.stat().st_mode & 0o777, 0o600)
        ust = os.lstat(self.unit_file)
        marker_txt = self.rollback_mask_marker.read_text(encoding="utf-8")
        self.assertIn(f"mask_st_dev={ust.st_dev}", marker_txt)
        self.assertIn(f"mask_st_ino={ust.st_ino}", marker_txt)
        self.assertIn(f"mask_st_ctime_ns={ust.st_ctime_ns}", marker_txt)

        rr = self.run_script("remove", DELETE_DATA="false")
        self.assertEqual(rr.returncode, 0, rr.stdout + rr.stderr)
        self.assertFalse(self.unit_file.exists() or self.unit_file.is_symlink())
        self.assertFalse(self.rollback_mask_marker.exists(), "Remover must delete .af-rollback-masked after unmasking")

        # Operator deliberately masks af-dagu (systemctl mask af-dagu)
        os.symlink("/dev/null", self.unit_file)
        (self.root / "commands.jsonl").unlink(missing_ok=True)
        self.prepare_release("2.30.1")
        r3 = self.run_script("install", AF_PACKAGE_ACTION="install")
        self.assertNotEqual(r3.returncode, 0)
        self.assertIn("masked without a valid aetherflow rollback marker", (r3.stderr + r3.stdout).lower())
        self.assertTrue(self.unit_file.is_symlink() and os.readlink(self.unit_file) == "/dev/null")
        self.assertFalse(any(cmd[0] == "curl" for cmd in self.commands()))

        # Scenario (b): failed empty-store update -> masked + marker written -> operator unmasks manually
        # WITHOUT deleting marker -> later masks deliberately (new symlink lstat identity) -> update MUST refuse!
        self.unit_file.unlink()
        r_clean = self.run_script("install", AF_PACKAGE_ACTION="install")
        self.assertEqual(r_clean.returncode, 0, r_clean.stdout + r_clean.stderr)
        for uf in self.users_dir.glob("*.json"):
            uf.unlink()
        self.prepare_release("2.31.0")
        (self.root / "health-probes.log").unlink(missing_ok=True)
        r4 = self.run_script(
            "install",
            AF_PACKAGE_ACTION="update",
            AF_TEST_FAIL_HEALTH_AFTER="1",
            AF_DAGU_READINESS_ATTEMPTS="3",
        )
        self.assertNotEqual(r4.returncode, 0)
        self.assertTrue(self.rollback_mask_marker.is_file())
        old_ust = os.lstat(self.unit_file)

        # Manual unmask (leaving stale marker), then deliberate operator re-mask
        self.unit_file.unlink()
        os.symlink("/dev/null", self.unit_file)
        new_ust = os.lstat(self.unit_file)
        self.assertNotEqual(
            (new_ust.st_dev, new_ust.st_ino, new_ust.st_ctime_ns),
            (old_ust.st_dev, old_ust.st_ino, old_ust.st_ctime_ns),
        )
        (self.root / "commands.jsonl").unlink(missing_ok=True)
        r5 = self.run_script("install", AF_PACKAGE_ACTION="update")
        self.assertNotEqual(r5.returncode, 0)
        self.assertIn("masked without a valid aetherflow rollback marker", (r5.stderr + r5.stdout).lower())
        self.assertTrue(self.unit_file.is_symlink() and os.readlink(self.unit_file) == "/dev/null")
        self.assertFalse(any(cmd[0] == "curl" for cmd in self.commands()))

    def test_case_variant_schema_scope_mappings_and_non_ascii_keys(self):
        # Round 6 MINOR-3 + NIT-2:
        # 1) auth.proxy.role_mapping.group_mappings (and workspace/project_mappings) with mixed-case
        #    data keys (e.g. DevOps: developer) MUST be accepted on BOTH PyYAML and text-fallback paths.
        # 2) Schema case variants (Auth:, Paths:, auth.Mode:, auth.Builtin:, auth.builtin.Token:,
        #    auth.token.Secret_File:, paths.Users_Dir:) MUST remain refused on both paths.
        # 3) Non-ASCII keys (e.g. U+0130 'data_dİr:', 'paths.data_dİr:', 'auth.mİde:') MUST be refused
        #    on both paths (Go strings.ToLower maps U+0130 to 'i').
        r1 = self.run_script("install")
        self.assertEqual(r1.returncode, 0, r1.stdout + r1.stderr)

        proxy_mappings_block_yaml = (
            'host: "127.0.0.1"\n'
            'port: 8462\n'
            'paths:\n'
            f'  dags_dir: "{self.dags_dir}"\n'
            f'  data_dir: "{self.runtime_data_dir}"\n'
            f'  log_dir: "{self.logs_dir}"\n'
            'auth:\n'
            '  mode: "builtin"\n'
            '  builtin:\n'
            '    token:\n'
            f'      secret_file: "{self.token_file}"\n'
            '  proxy:\n'
            '    role_mapping:\n'
            '      group_mappings:\n'
            '        DevOps: developer\n'
            '        Platform-Admins: admin\n'
            '        "ÜberOps": viewer\n'
            '      workspace_mappings:\n'
            '        TeamAlpha: ws-alpha\n'
            '      project_mappings:\n'
            '        CoreApp: proj-core\n'
        )
        self.config_file.write_text(proxy_mappings_block_yaml, encoding="utf-8")
        self.prepare_release("2.31.0")
        r_ok_block = self.run_script("install", AF_PACKAGE_ACTION="update")
        self.assertEqual(r_ok_block.returncode, 0, r_ok_block.stdout + r_ok_block.stderr)

        # Flow-style group_mappings: {DevOps: developer} also accepted on PyYAML path
        proxy_mappings_flow_yaml = (
            'host: "127.0.0.1"\n'
            'port: 8462\n'
            'paths:\n'
            f'  dags_dir: "{self.dags_dir}"\n'
            f'  data_dir: "{self.runtime_data_dir}"\n'
            f'  log_dir: "{self.logs_dir}"\n'
            'auth:\n'
            '  mode: "builtin"\n'
            '  builtin:\n'
            '    token:\n'
            f'      secret_file: "{self.token_file}"\n'
            '  proxy:\n'
            '    role_mapping:\n'
            '      group_mappings: {DevOps: developer}\n'
        )
        self.config_file.write_text(proxy_mappings_flow_yaml, encoding="utf-8")
        self.prepare_release("2.32.0")
        r_ok_flow = self.run_script("install", AF_PACKAGE_ACTION="update")
        self.assertEqual(r_ok_flow.returncode, 0, r_ok_flow.stdout + r_ok_flow.stderr)

        # PyYAML path: schema case-variants and non-ASCII keys refused before download
        self.prepare_release("2.33.0")
        refuse_cases = [
            ("Auth", 'host: "127.0.0.1"\nport: 8462\nAuth:\n  mode: "builtin"\n', "case-variant yaml key"),
            ("Paths", f'host: "127.0.0.1"\nport: 8462\nPaths:\n  data_dir: "{self.runtime_data_dir}"\nauth:\n  mode: "builtin"\n', "case-variant yaml key"),
            ("auth.Builtin", f'host: "127.0.0.1"\nport: 8462\nauth:\n  mode: "builtin"\n  Builtin:\n    token:\n      secret_file: "{self.token_file}"\n', "case-variant yaml key"),
            ("auth.builtin.Token", f'host: "127.0.0.1"\nport: 8462\nauth:\n  mode: "builtin"\n  builtin:\n    Token:\n      secret_file: "{self.token_file}"\n', "case-variant yaml key"),
            ("auth.token.Secret_File", f'host: "127.0.0.1"\nport: 8462\nauth:\n  mode: "builtin"\n  token:\n    Secret_File: "{self.token_file}"\n', "case-variant yaml key"),
            ("non_ascii_top_data_dir", f'host: "127.0.0.1"\nport: 8462\ndata_d\u0130r: "{self.runtime_data_dir}"\nauth:\n  mode: "builtin"\n', "non-ascii yaml key"),
            ("non_ascii_paths", f'host: "127.0.0.1"\nport: 8462\npaths:\n  data_d\u0130r: "{self.runtime_data_dir}"\nauth:\n  mode: "builtin"\n', "non-ascii yaml key"),
            ("non_ascii_auth", 'host: "127.0.0.1"\nport: 8462\nauth:\n  m\u0130de: "none"\n', "non-ascii yaml key"),
        ]
        for label, body, expected_err in refuse_cases:
            with self.subTest(pyyaml_case=label):
                (self.root / "commands.jsonl").unlink(missing_ok=True)
                self.config_file.write_text(body, encoding="utf-8")
                r = self.run_script("install", AF_PACKAGE_ACTION="update")
                self.assertNotEqual(r.returncode, 0)
                self.assertIn(expected_err, (r.stderr + r.stdout).lower())
                self.assertFalse(any(cmd[0] == "curl" for cmd in self.commands()))

        # Text-fallback path (block PyYAML import so preflight uses check_case_variant_text_keys):
        real_py = shutil.which("python3", path="/usr/bin:/bin")
        py_wrapper = self.root / "mock-bin" / "python3"
        py_wrapper.write_text(
            f'#!{real_py}\n'
            'import os, sys\n'
            'args = sys.argv[1:]\n'
            'if os.environ.get("AF_TEST_BLOCK_PYYAML") == "1":\n'
            '    filtered = [a for a in args if a != "-I"]\n'
            '    if filtered and filtered[0] == "-":\n'
            '        code = sys.stdin.read()\n'
            '        blocker = (\n'
            '            "import sys\\n"\n'
            '            "class _NoYaml:\\n"\n'
            '            "    def find_spec(self, name, path, target=None):\\n"\n'
            '            "        if name == \'yaml\' or name.startswith(\'yaml.\'): raise ImportError(\'mock missing yaml\')\\n"\n'
            '            "sys.meta_path.insert(0, _NoYaml())\\n"\n'
            '        )\n'
            '        import subprocess\n'
            f'        p = subprocess.run([{real_py!r}, "-I", "-", *filtered[1:]], input=blocker + code, text=True)\n'
            '        raise SystemExit(p.returncode)\n'
            f'os.execv({real_py!r}, [{real_py!r}, *args])\n',
            encoding="utf-8",
        )
        py_wrapper.chmod(0o755)
        try:
            # Text fallback ACCEPTS group_mappings: {DevOps: developer} (passes preflight, reaches post-apt PyYAML check)
            for label, body in (
                ("text_fallback_block_mappings", proxy_mappings_block_yaml),
                ("text_fallback_flow_mappings", proxy_mappings_flow_yaml),
            ):
                with self.subTest(case=label):
                    self.config_file.write_text(body, encoding="utf-8")
                    r_tf = self.run_script("install", AF_PACKAGE_ACTION="update", AF_TEST_BLOCK_PYYAML="1")
                    out_tf = (r_tf.stderr + r_tf.stdout).lower()
                    self.assertNotIn("case-variant yaml key", out_tf)
                    self.assertNotIn("non-ascii yaml key", out_tf)
                    self.assertIn("pyyaml (python3-yaml) is required", out_tf)

            # Text fallback STILL REFUSES Auth:, Paths:, auth.Mode:, non-ASCII keys in preflight
            for label, body, expected_err in (
                ("tf_Auth", 'host: "127.0.0.1"\nport: 8462\nAuth:\n  mode: "builtin"\n', "case-variant yaml key"),
                ("tf_Paths", f'host: "127.0.0.1"\nport: 8462\nPaths:\n  data_dir: "{self.runtime_data_dir}"\nauth:\n  mode: "builtin"\n', "case-variant yaml key"),
                ("tf_auth_Mode_after_mappings", proxy_mappings_block_yaml + '  Mode: "none"\n', "case-variant yaml key"),
                ("tf_non_ascii_top", f'host: "127.0.0.1"\nport: 8462\ndata_d\u0130r: "{self.runtime_data_dir}"\nauth:\n  mode: "builtin"\n', "non-ascii yaml key"),
                ("tf_non_ascii_auth", 'host: "127.0.0.1"\nport: 8462\nauth:\n  m\u0130de: "none"\n', "non-ascii yaml key"),
            ):
                with self.subTest(case=label):
                    (self.root / "commands.jsonl").unlink(missing_ok=True)
                    self.config_file.write_text(body, encoding="utf-8")
                    r_tf_bad = self.run_script("install", AF_PACKAGE_ACTION="update", AF_TEST_BLOCK_PYYAML="1")
                    self.assertNotEqual(r_tf_bad.returncode, 0)
                    self.assertIn(expected_err, (r_tf_bad.stderr + r_tf_bad.stdout).lower())
                    self.assertFalse(any(cmd[0] == "curl" for cmd in self.commands()))
        finally:
            py_wrapper.unlink(missing_ok=True)

    def test_round6_nits_rollback_mask_first_post_transport_curl_q_and_mktemp(self):
        # Round 6 NITs 1, 3, 4, 5:
        # NIT-4: every installer curl call (login, change-password, UI GET, POST /auth/setup) passes `-q` first.
        (self.root / "commands.jsonl").unlink(missing_ok=True)
        r1 = self.run_script("install")
        self.assertEqual(r1.returncode, 0, r1.stdout + r1.stderr)
        http_curls = [
            cmd for cmd in self.commands()
            if cmd[0] == "curl" and any(a.startswith("http://") and not a.endswith("/health") for a in cmd[1:])
        ]
        self.assertGreaterEqual(len(http_curls), 3, f"Expected login, change-password, and UI curl calls: {http_curls}")
        for cmd in http_curls:
            self.assertEqual(cmd[1], "-q", f"curl must pass -q as its first argument: {cmd}")

        # NIT-3: POST fallback post-connect transport error (curl rc=28 after server created probe user)
        # stops unit, cleans up probe user, classifies as setup-open, and masks unit on rollback.
        self.config_file.write_text(
            self.config_file.read_text(encoding="utf-8") + "\nheadless: true\n",
            encoding="utf-8",
        )
        (self.root / "commands.jsonl").unlink(missing_ok=True)
        (self.root / "setup-calls.jsonl").unlink(missing_ok=True)
        self.prepare_release("2.31.0")
        r_post_err = self.run_script(
            "install",
            AF_PACKAGE_ACTION="update",
            AF_TEST_FAIL_SETUP_CODE="timeout_created",
        )
        self.assertNotEqual(r_post_err.returncode, 0)
        combined_pe = r_post_err.stderr + r_post_err.stdout
        self.assertIn("Removed 1 stray setup-probe user record(s)", combined_pe)
        self.assertIn("transport error (curl rc=28", combined_pe.lower())
        self.assertIn("incomplete rollback", combined_pe.lower())
        self.assertTrue(self.unit_file.is_symlink() and os.readlink(self.unit_file) == "/dev/null")
        self.assertTrue(self.rollback_mask_marker.is_file())
        setup_curls = [
            cmd for cmd in self.commands()
            if cmd[0] == "curl" and any(a.endswith("/auth/setup") for a in cmd[1:])
        ]
        self.assertEqual(len(setup_curls), 1)
        self.assertEqual(setup_curls[0][1], "-q")
        sc_pe = self.setup_calls()
        self.assertEqual(len(sc_pe), 1)
        remaining_usernames = [
            json.loads(p.read_text(encoding="utf-8")).get("username")
            for p in self.users_dir.glob("*.json")
        ]
        self.assertNotIn(sc_pe[0]["username"], remaining_usernames)
        self.assertIn("admin", remaining_usernames)

        # Recover cleanly (switching headless back to false)
        self.config_file.write_text(
            self.config_file.read_text(encoding="utf-8").replace("headless: true", "headless: false"),
            encoding="utf-8",
        )
        r_rec = self.run_script("install", AF_PACKAGE_ACTION="update")
        self.assertEqual(r_rec.returncode, 0, r_rec.stdout + r_rec.stderr)

        # NIT-5: AUTH_TMP_DIR mktemp failure inside `if !` fails cleanly without writing into `/`
        real_mktemp = shutil.which("mktemp", path="/usr/bin:/bin")
        mktemp_shim = self.root / "mock-bin" / "mktemp"
        mktemp_shim.write_text(
            '#!/bin/sh\n'
            'case "$*" in\n'
            '  *dagu-setup.*|*dagu-auth.*) exit 1 ;;\n'
            'esac\n'
            f'exec {real_mktemp} "$@"\n',
            encoding="utf-8",
        )
        mktemp_shim.chmod(0o755)
        try:
            self.prepare_release("2.32.0")
            r_mk = self.run_script("install", AF_PACKAGE_ACTION="update")
            self.assertNotEqual(r_mk.returncode, 0)
            self.assertIn("unable to create private temporary directory", (r_mk.stderr + r_mk.stdout).lower())
        finally:
            mktemp_shim.unlink(missing_ok=True)

        # NIT-1: rollback hook disables + masks FIRST when gate holds, even if restore_dagu_auth_state
        # subsequently fails and returns 1 (leaving .af-archive-pending as expected for incomplete recovery).
        for uf in self.users_dir.glob("*.json"):
            uf.unlink()
        (self.root / "health-probes.log").unlink(missing_ok=True)
        r_rb_fail = self.run_script(
            "install",
            AF_PACKAGE_ACTION="update",
            AF_TEST_FAIL_HEALTH_AFTER="1",
            AF_DAGU_READINESS_ATTEMPTS="3",
            AF_TEST_CORRUPT_AUTH_SNAPSHOT="1",
        )
        self.assertNotEqual(r_rb_fail.returncode, 0)
        self.assertTrue(
            self.unit_file.is_symlink() and os.readlink(self.unit_file) == "/dev/null",
            "Rollback hook must disable and mask unit BEFORE restore_dagu_auth_state can return 1",
        )
        self.assertTrue(self.rollback_mask_marker.is_file())
        enabled_units = json.loads((self.root / ".mock-enabled.json").read_text(encoding="utf-8"))
        self.assertNotIn("af-dagu.service", enabled_units)

    def test_default_paths_are_rewritable_without_env_overrides(self):
        installer_src = (ROOT / "packages/package/install/installpackage-dagu").read_text(encoding="utf-8")
        remover_src = (ROOT / "packages/package/remove/removepackage-dagu").read_text(encoding="utf-8")
        for label, src in (("installpackage-dagu", installer_src), ("removepackage-dagu", remover_src)):
            for forbidden in (
                ":-/var/log/aetherflow",
                ":-/etc/systemd/system",
                ":-/var/tmp",
            ):
                self.assertNotIn(
                    forbidden,
                    src,
                    f"{label} must assign default paths to plain variables before parameter expansion so fixture path rewriting captures them",
                )
        self.assertIn('DEFAULT_LOGFILE="/var/log/aetherflow/install-${PACKAGE_NAME}.log"', installer_src)
        self.assertIn(
            'DEFAULT_DAGU_UNIT_SEARCH_DIRS="/etc/systemd/system:/run/systemd/system:/usr/local/lib/systemd/system:/usr/lib/systemd/system:/lib/systemd/system"',
            installer_src,
        )
        self.assertIn('DEFAULT_SCRATCH_ROOT="/var/tmp"', installer_src)
        self.assertIn('DEFAULT_LOGFILE="/var/log/aetherflow/remove-${PACKAGE_NAME}.log"', remover_src)

    def test_safety_hook_masks_unit_when_archive_restore_fails(self):
        """dagu_rollback_safety_hook disables & masks af-dagu.service even when
        an earlier safe_restore_path_from_backup step fails (restored=false)."""
        r1 = self.run_script("install")
        self.assertEqual(r1.returncode, 0, r1.stdout + r1.stderr)
        for uf in self.users_dir.glob("*.json"):
            uf.unlink()

        # Sabotage safe_restore_path_from_backup in staged state_restore.sh so rollback restore fails.
        staged_sd = self.root / "opt/AetherFlow/packages/lib/state_restore.sh"
        sd_text = staged_sd.read_text(encoding="utf-8")
        needle = "safe_restore_path_from_backup() {"
        self.assertIn(needle, sd_text)
        staged_sd.write_text(
            sd_text.replace(needle, needle + " return 1; ", 1),
            encoding="utf-8",
        )

        self.prepare_release("2.31.0")
        (self.root / "health-probes.log").unlink(missing_ok=True)
        r_fail = self.run_script(
            "install",
            AF_PACKAGE_ACTION="update",
            AF_CONFIG_PASS="EmptyStoreRestoreFail99",
            AF_TEST_FAIL_HEALTH_AFTER="1",
            AF_DAGU_READINESS_ATTEMPTS="3",
        )
        self.assertNotEqual(r_fail.returncode, 0)
        self.assertFalse(self.initial_admin_pass_file.exists())
        self.assertTrue(
            self.unit_file.is_symlink() and os.readlink(self.unit_file) == "/dev/null",
            f"Safety hook must still mask af-dagu.service when archive restore fails: {r_fail.stderr}",
        )
        self.assertTrue(self.rollback_mask_marker.is_file())
        enabled_units = json.loads((self.root / ".mock-enabled.json").read_text(encoding="utf-8"))
        self.assertNotIn("af-dagu.service", enabled_units)
        combined = (r_fail.stdout + r_fail.stderr).lower()
        self.assertIn("incomplete", combined)
        self.assertIn("failed to fully restore previous", combined)

    def test_safety_hook_stops_and_masks_on_pre_stop_stage_failure(self):
        """On an early failure inside stage_app_archive BEFORE stop_systemd_unit
        runs (AF_ARCHIVE_STOPPED=false, AF_ARCHIVE_ACTIVATED=false), dagu_rollback_safety_hook stops
        the still-running af-dagu.service before disabling/masking it and reports accurately."""
        r1 = self.run_script("install")
        self.assertEqual(r1.returncode, 0, r1.stdout + r1.stderr)
        for uf in self.users_dir.glob("*.json"):
            uf.unlink()
        running_before = json.loads((self.root / ".mock-running.json").read_text(encoding="utf-8"))
        self.assertIn("af-dagu.service", running_before)

        # Sabotage stage_app_archive right after it sets its EXIT trap (and before stop_systemd_unit)
        # by making the extracted executable check fail with an empty archive.
        staged_cd = self.root / "opt/AetherFlow/packages/lib/config_database.sh"
        cd_text = staged_cd.read_text(encoding="utf-8")
        needle = 'mkdir "$AF_ARCHIVE_BACKUP/release"'
        self.assertIn(needle, cd_text)
        staged_cd.write_text(
            cd_text.replace(needle, needle + '; echo "simulated early stage failure" >&2; return 1', 1),
            encoding="utf-8",
        )

        self.prepare_release("2.31.0")
        r_early = self.run_script(
            "install",
            AF_PACKAGE_ACTION="update",
            AF_CONFIG_PASS="EmptyStoreEarlyFail99",
        )
        self.assertNotEqual(r_early.returncode, 0)
        running_after = json.loads((self.root / ".mock-running.json").read_text(encoding="utf-8"))
        enabled_after = json.loads((self.root / ".mock-enabled.json").read_text(encoding="utf-8"))
        self.assertNotIn(
            "af-dagu.service",
            running_after,
            f"Safety hook must stop still-running unit before masking: {r_early.stderr}",
        )
        self.assertNotIn("af-dagu.service", enabled_after)
        self.assertTrue(
            self.unit_file.is_symlink() and os.readlink(self.unit_file) == "/dev/null",
            f"Safety hook must mask af-dagu.service on pre-stop failure: {r_early.stderr}",
        )
        self.assertTrue(self.rollback_mask_marker.is_file())
        combined = (r_early.stdout + r_early.stderr).lower()
        self.assertIn("left previous dagu files untouched", combined)
        self.assertIn("stopped, disabled, and masked", combined)
        self.assertNotIn("restored previous dagu files", combined)


@unittest.skipUnless(os.name == "posix" and shutil.which("bash"), "Requires Linux Bash")
class DaguCatalogLifecycleContract(unittest.TestCase):
    assert_catalog_package_lifecycle = matrix.CatalogLifecycleMatrix.assert_catalog_package_lifecycle
    verify_active_state = matrix.CatalogLifecycleMatrix.verify_active_state
    verify_version_receipts_removed = matrix.CatalogLifecycleMatrix.verify_version_receipts_removed

    def test_catalog_lifecycle_contract(self):
        self.assert_catalog_package_lifecycle("dagu")


if __name__ == "__main__":
    unittest.main()
