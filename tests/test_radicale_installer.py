"""Isolated mocked lifecycle and security tests for the Radicale package installer/remover."""
from __future__ import annotations

import ast
import configparser
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import stat
import subprocess
import sys
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "tests"))
from installer_test_helpers import replace_paths_once, stage_common_sh_into  # noqa: E402


MOCK_HOST_BIN = r'''#!/usr/bin/python3
import base64
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import sys

ROOT = Path("__AF_TEST_ROOT__")
TESTS_DIR = "__AF_TESTS_DIR__"
REAL_PYTHON = "__AF_REAL_PYTHON__"
REAL_ENV = "__AF_REAL_ENV__"
CMD = Path(sys.argv[0]).name
ARGS = sys.argv[1:]
INVOKED = sys.argv[0]

flags_path = ROOT / "fixture-flags.json"
FLAGS = json.loads(flags_path.read_text(encoding="utf-8")) if flags_path.exists() else {}

def _flag(name: str, default: str = "") -> str:
    val = os.environ.get(name)
    if val is not None:
        return val
    return str(FLAGS.get(name, default))

def _fd_is_open(fd: int) -> bool:
    try:
        os.fstat(fd)
        return True
    except OSError:
        return False

SECRET_ENV_KEYS = ("MASTER_PASS", "MASTER_HA1", "AF_PASS", "AF_CONFIG_PASS")
PROXY_ENV_KEYS = ("http_proxy", "https_proxy", "no_proxy", "HTTP_PROXY", "HTTPS_PROXY", "NO_PROXY")
leaked_secrets = [k for k in SECRET_ENV_KEYS if os.environ.get(k)]
proxy_env = {k: os.environ[k] for k in PROXY_ENV_KEYS if k in os.environ}

with (ROOT / "commands.jsonl").open("a", encoding="utf-8") as fh:
    fh.write(json.dumps({
        "cmd": CMD,
        "invoked": INVOKED,
        "args": ARGS,
        "leaked_secrets": leaked_secrets,
        "proxy_env": proxy_env,
        "fd9_open": _fd_is_open(9),
    }) + "\n")

if CMD == "env":
    os.execv(REAL_ENV, [REAL_ENV, *ARGS])

if CMD == "apt-get":
    # Optional hook used by symlink-swap TOCTOU regression test.
    hook = ROOT / "apt-hook.py"
    if hook.is_file():
        exec(compile(hook.read_text(encoding="utf-8"), str(hook), "exec"), {"ROOT": ROOT, "ARGS": ARGS})
    sys.exit(0)

if CMD == "dpkg":
    if "--compare-versions" in ARGS:
        sys.path.insert(0, TESTS_DIR)
        from installer_test_helpers import dpkg_compare_versions_exit_code
        sys.exit(dpkg_compare_versions_exit_code(ARGS))
    if "--print-architecture" in ARGS:
        print("amd64")
    sys.exit(0)

if CMD == "dpkg-query":
    pkg = ARGS[-1] if ARGS else ""
    mock_status = _flag("AF_MOCK_DISTRO_RADICALE_STATUS", "")
    if pkg == "radicale" and mock_status:
        print(mock_status)
        sys.exit(0)
    sys.exit(1)

if CMD == "id":
    if ARGS and ARGS[-1] == "radicale":
        if (ROOT / "user-present").exists():
            print("999")
            sys.exit(0)
        sys.exit(1)
    print("0")
    sys.exit(0)

if CMD == "getent":
    if len(ARGS) >= 2 and ARGS[0] in ("passwd", "group") and ARGS[1] == "radicale":
        if (ROOT / "user-present").exists():
            print("radicale:x:999:999::/var/lib/radicale:/usr/sbin/nologin")
            sys.exit(0)
        sys.exit(2)
    sys.exit(2)

if CMD == "useradd":
    if ARGS and ARGS[-1] == "radicale":
        (ROOT / "user-present").write_text("radicale\n", encoding="utf-8")
    sys.exit(0)

if CMD == "userdel":
    if ARGS and ARGS[-1] == "radicale":
        (ROOT / "user-present").unlink(missing_ok=True)
        (ROOT / "user-deleted").write_text("radicale\n", encoding="utf-8")
    sys.exit(0)

if CMD == "groupdel":
    if ARGS and ARGS[-1] == "radicale":
        (ROOT / "group-deleted").write_text("radicale\n", encoding="utf-8")
    sys.exit(0)

if CMD == "chown":
    paths = [a for a in ARGS if a.startswith("/")]
    with (ROOT / "chown.jsonl").open("a", encoding="utf-8") as fh:
        fh.write(json.dumps({
            "args": ARGS,
            "realpaths": [os.path.realpath(p) for p in paths],
        }) + "\n")
    sys.exit(0)

if CMD == "runuser":
    # Radicale installer must not invoke runuser; record and fail if called.
    sys.stderr.write("Unexpected runuser invocation in radicale test\n")
    sys.exit(99)

if CMD in ("flock", "sleep"):
    sys.exit(0)

if CMD == "openssl":
    if "rand" in ARGS:
        nbytes = int(ARGS[-1])
        counter_file = ROOT / "openssl-counter"
        idx = int(counter_file.read_text()) + 1 if counter_file.exists() else 1
        counter_file.write_text(str(idx))
        raw = hashlib.sha256(f"radicale-fixture-secret-{idx}".encode()).digest()[:nbytes]
        if "-base64" in ARGS:
            print(base64.b64encode(raw).decode("ascii"))
        else:
            print(raw.hex())
        sys.exit(0)
    sys.exit(0)

if CMD == "systemctl":
    op = ARGS[0] if ARGS else ""
    units = [a for a in ARGS[1:] if not a.startswith("-") and a != "--"]
    norm_units = [u if u.endswith((".service", ".timer", ".socket")) else u + ".service" for u in units]
    if op == "daemon-reload":
        sys.exit(0)
    if op == "enable":
        for u in norm_units:
            (ROOT / f"enabled-{u}").touch()
            if "--now" in ARGS:
                (ROOT / f"active-{u}").touch()
        sys.exit(0)
    if op == "disable":
        for u in norm_units:
            (ROOT / f"enabled-{u}").unlink(missing_ok=True)
            if "--now" in ARGS:
                (ROOT / f"active-{u}").unlink(missing_ok=True)
        sys.exit(0)
    if op in ("start", "restart"):
        if _flag("AF_FAIL_SERVICE_START") == "1" and not (ROOT / "start-failed-once").exists():
            (ROOT / "start-failed-once").touch()
            sys.exit(1)
        for u in norm_units:
            (ROOT / f"active-{u}").touch()
        sys.exit(0)
    if op == "stop":
        if _flag("AF_FAIL_ROLLBACK_STOP") == "1" and (ROOT / "rollback-stop-arm").exists():
            sys.exit(1)
        for u in norm_units:
            (ROOT / f"active-{u}").unlink(missing_ok=True)
        sys.exit(0)
    if op == "reset-failed":
        sys.exit(0)
    if op == "is-active":
        active = all((ROOT / f"active-{u}").exists() for u in norm_units)
        if "--quiet" not in ARGS and "-q" not in ARGS:
            print("active" if active else "inactive")
        sys.exit(0 if active else 3)
    if op == "is-enabled":
        enabled = all((ROOT / f"enabled-{u}").exists() for u in norm_units)
        sys.exit(0 if enabled else 1)
    if op == "show":
        active = all((ROOT / f"active-{u}").exists() for u in norm_units)
        enabled = all((ROOT / f"enabled-{u}").exists() for u in norm_units)
        print(
            f"LoadState=loaded\n"
            f"ActiveState={'active' if active else 'inactive'}\n"
            f"MainPID={'4242' if active else '0'}\n"
            f"UnitFileState={'enabled' if enabled else 'disabled'}"
        )
        sys.exit(0)
    sys.exit(0)

if CMD == "curl":
    url = next((a for a in ARGS if a.startswith(("http://", "https://"))), "")
    if url.startswith("https://pypi.org/pypi/"):
        catalog_path = ROOT / "pypi-catalog.json"
        catalog = json.loads(catalog_path.read_text(encoding="utf-8"))
        m = re.match(r"^https://pypi\.org/pypi/([^/]+)(?:/([^/]+))?/json$", url)
        if not m:
            sys.stderr.write(f"Malformed PyPI URL: {url}\n")
            sys.exit(22)
        pkg_raw, ver_raw = m.group(1), m.group(2)
        pkg_key = re.sub(r"[-_.]+", "-", pkg_raw).lower()
        pkg_entry = catalog.get(pkg_key)
        if not pkg_entry:
            sys.stderr.write(f"Package not found in mock PyPI: {pkg_raw}\n")
            sys.exit(22)
        if ver_raw:
            payload = pkg_entry.get("versions", {}).get(ver_raw)
        else:
            latest = pkg_entry.get("latest")
            payload = pkg_entry.get("versions", {}).get(latest)
        if not payload:
            sys.stderr.write(f"Version not found in mock PyPI: {pkg_raw}=={ver_raw}\n")
            sys.exit(22)
        sys.stdout.write(json.dumps(payload))
        sys.exit(0)
    if "127.0.0.1" in url or "[::1]" in url:
        with (ROOT / "readiness-urls.log").open("a", encoding="utf-8") as fh:
            fh.write(url + "\n")
        if _flag("AF_FAIL_READINESS") == "1":
            if _flag("AF_FAIL_ROLLBACK_STOP") == "1":
                (ROOT / "rollback-stop-arm").touch()
            sys.exit(22)
        sys.stdout.write("<!doctype html><title>Radicale</title>")
        sys.exit(0)
    sys.stderr.write(f"Unexpected curl URL in test: {url}\n")
    sys.exit(22)

def _handle_pip(pip_args: list[str], invoked_path: str):
    req_path = None
    if "-r" in pip_args:
        idx = pip_args.index("-r")
        if idx + 1 < len(pip_args):
            req_path = Path(pip_args[idx + 1])
    if req_path and req_path.is_file():
        req_text = req_path.read_text(encoding="utf-8")
        (ROOT / "last-requirements.txt").write_text(req_text, encoding="utf-8")
        # Validate line-continuation --hash=sha256:... requirements syntax strictly.
        logical_lines = []
        buf = ""
        for raw_line in req_text.splitlines():
            stripped = raw_line.strip()
            if not stripped or stripped.startswith("#"):
                continue
            if stripped.endswith("\\"):
                buf += " " + stripped[:-1].strip()
            else:
                buf += " " + stripped
                logical_lines.append(buf.strip())
                buf = ""
        if buf:
            sys.stderr.write("Unterminated line continuation in requirements.txt\n")
            sys.exit(2)
        if not logical_lines:
            sys.stderr.write("Empty requirements.txt\n")
            sys.exit(2)
        for entry in logical_lines:
            if not re.match(r"^[A-Za-z0-9._-]+==[^\s]+(?:\s+--hash=sha256:[0-9a-f]{64})+$", entry):
                sys.stderr.write(f"Malformed hashed requirement entry: {entry}\n")
                sys.exit(2)
        m = re.search(r"(?m)^radicale==([^\s\\]+)", req_text)
        if m:
            venv_root = Path(invoked_path).parent.parent
            (venv_root / ".mock-radicale-version").write_text(m.group(1) + "\n", encoding="utf-8")
    if _flag("AF_FAIL_PIP_HASH") == "1":
        sys.stderr.write(
            "ERROR: THESE PACKAGES DO NOT MATCH THE HASHES FROM THE REQUIREMENTS FILE.\n"
        )
        sys.exit(1)
    sys.exit(0)

if CMD in ("pip", "pip3"):
    _handle_pip(ARGS, INVOKED)

if CMD in ("python3", "python"):
    # Strip leading -I when matching mock subcommands (while still recording exact ARGS above).
    norm_args = ARGS[1:] if ARGS and ARGS[0] == "-I" else ARGS

    # 1. Mock `python3 [-I] -m venv <dest>`
    if len(norm_args) >= 3 and norm_args[0] == "-m" and norm_args[1] == "venv":
        venv_dir = Path(norm_args[-1])
        bin_dir = venv_dir / "bin"
        bin_dir.mkdir(parents=True, exist_ok=True)
        (venv_dir / "pyvenv.cfg").write_text(
            f"home = /usr/bin\ninclude-system-site-packages = false\ncommand = python3 -I -m venv {venv_dir}\n",
            encoding="utf-8",
        )
        for name in ("python", "python3", "pip", "pip3"):
            shutil.copyfile(ROOT / "mock-host-bin", bin_dir / name)
            (bin_dir / name).chmod(0o755)
        (bin_dir / "radicale").write_text(
            f"#!{bin_dir}/python\n# mock radicale entry point\n",
            encoding="utf-8",
        )
        (bin_dir / "radicale").chmod(0o755)
        (bin_dir / "activate").write_text(
            f'VIRTUAL_ENV="{venv_dir}"\nexport VIRTUAL_ENV\n',
            encoding="utf-8",
        )
        sys.exit(0)

    # 2. Mock `venv/bin/python [-I] -m pip install ...`
    if len(norm_args) >= 3 and norm_args[0] == "-m" and norm_args[1] == "pip":
        _handle_pip(norm_args[2:], INVOKED)

    # 3. Mock host Python version probe if overridden
    if (
        len(norm_args) >= 2
        and norm_args[0] == "-c"
        and "sys.version_info.major" in norm_args[1]
        and _flag("AF_MOCK_PYTHON_VERSION")
    ):
        print(_flag("AF_MOCK_PYTHON_VERSION"))
        sys.exit(0)

    # 4. Mock importlib.metadata.version('radicale') inside venv
    if (
        len(norm_args) >= 2
        and norm_args[0] == "-c"
        and "importlib.metadata.version('radicale')" in norm_args[1]
    ):
        venv_root = Path(INVOKED).parent.parent
        ver_file = venv_root / ".mock-radicale-version"
        if ver_file.is_file():
            print(ver_file.read_text(encoding="utf-8").strip())
            sys.exit(0)
        sys.exit(1)

    # 5. Mock bcrypt hashing inside venv python reading stdin (no real bcrypt needed on host)
    if (
        len(norm_args) >= 2
        and norm_args[0] == "-c"
        and "import sys, bcrypt" in norm_args[1]
    ):
        raw = sys.stdin.buffer.read()
        if not raw or any(b in raw for b in (b"\n", b"\r", b"\x00")):
            sys.stderr.write("Invalid password input\n")
            sys.exit(1)
        # Record only the SHA-256 of stdin (never plaintext) to prove stdin was used.
        (ROOT / "hash-stdin-sha256.log").write_text(
            hashlib.sha256(raw).hexdigest() + "\n", encoding="utf-8"
        )
        alphabet = "./ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789"
        digest = hashlib.sha512(b"radicale-bcrypt-mock:" + raw[:72]).digest()
        chars = "".join(alphabet[b % len(alphabet)] for b in digest[:53])
        print(f"$2b$12${chars}")
        sys.exit(0)

    # 6. Optional simulated-root execution for testing root-only fchown/uid branches
    #    purely inside the test fixture (zero test hooks in the installer/remover scripts).
    if _flag("AF_TEST_SIMULATE_ROOT") == "1" and norm_args and norm_args[0] == "-":
        sim_bootstrap = (
            "import grp, json, os, pathlib, pwd, sys\n"
            "sim_root = pathlib.Path(os.environ.pop('AF_TEST_SIM_ROOT_DIR'))\n"
            "owners_file = sim_root / 'sim-owners.json'\n"
            "fchown_log = sim_root / 'fchown.jsonl'\n"
            "real_uid = os.geteuid()\n"
            "orig_stat = os.stat\n"
            "orig_fstat = os.fstat\n"
            "orig_getpwnam = pwd.getpwnam\n"
            "orig_getgrnam = grp.getgrnam\n"
            "def _load_owners():\n"
            "    try:\n"
            "        return json.loads(owners_file.read_text(encoding='utf-8'))\n"
            "    except Exception:\n"
            "        return {}\n"
            "def _save_owners(data):\n"
            "    tmp = sim_root / f'.sim-owners.{os.getpid()}.tmp'\n"
            "    tmp.write_text(json.dumps(data), encoding='utf-8')\n"
            "    os.replace(tmp, owners_file)\n"
            "def _fd_path(fd):\n"
            "    try:\n"
            "        return os.readlink(f'/proc/self/fd/{fd}')\n"
            "    except OSError:\n"
            "        return ''\n"
            "def _wrap_stat(st, path_str):\n"
            "    owners = _load_owners()\n"
            "    if path_str in owners:\n"
            "        uid, gid = owners[path_str]\n"
            "    elif st.st_uid == real_uid:\n"
            "        uid, gid = 0, 0\n"
            "    else:\n"
            "        uid, gid = st.st_uid, st.st_gid\n"
            "    return os.stat_result((st.st_mode, st.st_ino, st.st_dev, st.st_nlink, uid, gid, st.st_size, st.st_atime, st.st_mtime, st.st_ctime))\n"
            "def _sim_fstat(fd):\n"
            "    return _wrap_stat(orig_fstat(fd), _fd_path(fd))\n"
            "def _sim_stat(path, *, dir_fd=None, follow_symlinks=True):\n"
            "    st = orig_stat(path, dir_fd=dir_fd, follow_symlinks=follow_symlinks)\n"
            "    if isinstance(path, int):\n"
            "        pstr = _fd_path(path)\n"
            "    else:\n"
            "        pstr = os.fspath(path)\n"
            "        if isinstance(pstr, bytes):\n"
            "            pstr = os.fsdecode(pstr)\n"
            "        if dir_fd is not None and not os.path.isabs(pstr):\n"
            "            base = _fd_path(dir_fd)\n"
            "            pstr = os.path.normpath(os.path.join(base, pstr)) if base else pstr\n"
            "        else:\n"
            "            pstr = os.path.normpath(pstr)\n"
            "    return _wrap_stat(st, pstr)\n"
            "def _sim_fchown(fd, uid, gid):\n"
            "    pstr = _fd_path(fd)\n"
            "    with fchown_log.open('a', encoding='utf-8') as fh:\n"
            "        fh.write(json.dumps({'path': pstr, 'uid': uid, 'gid': gid}) + '\\n')\n"
            "    owners = _load_owners()\n"
            "    if pstr:\n"
            "        owners[pstr] = [uid, gid]\n"
            "        _save_owners(owners)\n"
            "def _sim_chown(path, uid, gid, *, dir_fd=None, follow_symlinks=True):\n"
            "    if isinstance(path, int):\n"
            "        return _sim_fchown(path, uid, gid)\n"
            "    pstr = os.fsdecode(os.fspath(path))\n"
            "    if dir_fd is not None and not os.path.isabs(pstr):\n"
            "        base = _fd_path(dir_fd)\n"
            "        pstr = os.path.normpath(os.path.join(base, pstr)) if base else pstr\n"
            "    else:\n"
            "        pstr = os.path.normpath(pstr)\n"
            "    owners = _load_owners()\n"
            "    owners[pstr] = [uid, gid]\n"
            "    _save_owners(owners)\n"
            "def _sim_getpwnam(name):\n"
            "    if name == 'radicale':\n"
            "        return pwd.struct_passwd(('radicale', 'x', 999, 999, '', '/var/lib/radicale', '/usr/sbin/nologin'))\n"
            "    if name == 'root':\n"
            "        return pwd.struct_passwd(('root', 'x', 0, 0, 'root', '/root', '/bin/bash'))\n"
            "    return orig_getpwnam(name)\n"
            "def _sim_getgrnam(name):\n"
            "    if name == 'radicale':\n"
            "        return grp.struct_group(('radicale', 'x', 999, []))\n"
            "    if name == 'root':\n"
            "        return grp.struct_group(('root', 'x', 0, []))\n"
            "    return orig_getgrnam(name)\n"
            "os.geteuid = lambda: 0\n"
            "os.fstat = _sim_fstat\n"
            "os.stat = _sim_stat\n"
            "os.fchown = _sim_fchown\n"
            "os.chown = _sim_chown\n"
            "os.lchown = lambda p, u, g: _sim_chown(p, u, g, follow_symlinks=False)\n"
            "pwd.getpwnam = _sim_getpwnam\n"
            "grp.getgrnam = _sim_getgrnam\n"
            "sys.argv = ['-'] + sys.argv[1:]\n"
            "src = sys.stdin.read()\n"
            "exec(compile(src, '<stdin>', 'exec'), {'__name__': '__main__'})\n"
        )
        os.environ["AF_TEST_SIM_ROOT_DIR"] = str(ROOT)
        prefix = ["-I"] if (ARGS and ARGS[0] == "-I") else []
        os.execv(REAL_PYTHON, [REAL_PYTHON, *prefix, "-c", sim_bootstrap, *norm_args[1:]])

    # 7. Otherwise execute real host Python (with PATH preserved so subprocess curl hits mock!)
    os.execv(REAL_PYTHON, [REAL_PYTHON, *ARGS])

sys.exit(0)
'''


def _sha(tag: str) -> str:
    return hashlib.sha256(tag.encode("utf-8")).hexdigest()


# Options Radicale 3.9.2 accepts in the sections the managed config writes, copied
# from DEFAULT_CONFIG_SCHEMA in Kozea/Radicale v3.9.2 radicale/config.py. Radicale
# exits on any other option ("Invalid option ... in section"), as in VM drill
# 20261220-175330-radicale-2312.
RADICALE_392_CONFIG_SCHEMA = {
    "server": {
        "type", "hosts", "max_connections", "max_content_length", "delay_on_error",
        "max_resource_size", "max_vevent_rrule_occurrence", "timeout", "ssl", "protocol",
        "ciphersuite", "certificate", "key", "certificate_authority", "script_name",
        "validate_user_value", "validate_path_value", "_internal_server",
    },
    "encoding": {"request", "stock"},
    "auth": {
        "type", "cache_logins", "cache_successful_logins_expiry", "cache_failed_logins_expiry",
        "htpasswd_filename", "htpasswd_encryption", "htpasswd_cache", "dovecot_connection_type",
        "dovecot_socket", "dovecot_host", "dovecot_port", "remote_ip_source", "realm", "delay",
        "ldap_uri", "ldap_base", "ldap_reader_dn", "ldap_secret", "ldap_secret_file",
        "ldap_filter", "ldap_user_attribute", "ldap_security", "ldap_ssl_verify_mode",
        "ldap_ssl_ca_file", "ldap_groups_attribute", "ldap_group_members_attribute",
        "ldap_group_base", "ldap_group_filter", "ldap_ignore_attribute_create_modify_timestamp",
        "imap_host", "imap_security", "imap_append_domain", "oauth2_token_endpoint",
        "oauth2_client_id", "oauth2_client_secret", "pam_group_membership", "pam_service",
        "strip_domain", "uc_username", "lc_username", "urldecode_username",
    },
    "rights": {"type", "permit_delete_collection", "permit_overwrite_collection", "file"},
    "storage": {
        "type", "filesystem_folder", "filesystem_cache_folder", "use_cache_subfolder_for_item",
        "use_cache_subfolder_for_history", "use_cache_subfolder_for_synctoken",
        "use_mtime_and_size_for_item_cache", "folder_umask", "max_sync_token_age",
        "skip_broken_item", "hook", "strict_preconditions", "_filesystem_fsync",
        "predefined_collections",
    },
    "web": {"type", "prefer_browser_login"},
    "logging": {
        "level", "limit_content", "trace_filter", "bad_put_request_content", "backtrace_on_debug",
        "request_header_on_debug", "request_content_on_debug", "response_header_on_debug",
        "response_content_on_debug", "request_header_on_notice_condition",
        "request_content_on_notice_condition", "response_header_on_notice_condition",
        "response_content_on_notice_condition", "rights_rule_doesnt_match_on_debug",
        "storage_cache_actions_on_debug", "profiling", "profiling_per_request_min_duration",
        "profiling_per_request_header", "profiling_per_request_xml",
        "profiling_per_request_method_interval", "profiling_top_x_functions", "mask_passwords",
    },
}
# Hardening options that first appear in Radicale 3.9.3.
RADICALE_393_HARDENING_OPTIONS = {
    ("auth", "failed_auth_delay_min"): "0.5",
    ("auth", "failed_auth_delay_max"): "3.0",
    ("auth", "concurrency_limit_enabled"): "True",
    ("storage", "filesystem_fsync"): "True",
}


def parse_radicale_config(text: str) -> configparser.RawConfigParser:
    parser = configparser.RawConfigParser(interpolation=None)
    parser.optionxform = str
    parser.read_string(text)
    return parser


# Exact 37-entry requires_dist from real PyPI Radicale 3.9.3 metadata.
# Real PyPI requires_dist of Radicale 3.9.2 (3.9.0-3.9.2 depend on libpass, 3.9.3 on passlib).
REAL_RADICALE_392_REQUIRES_DIST = [
    "defusedxml",
    "libpass>=1.9.3",
    "vobject>=0.9.6",
    "pytest>=7; extra == \"test\"",
    "waitress; extra == \"test\"",
    "bcrypt; extra == \"test\"",
    "argon2-cffi; extra == \"test\"",
    "pam; extra == \"test\"",
    "ldap3; extra == \"test\"",
    "hypercorn>=0.17; extra == \"test\"",
    "cheroot>=8.5.0; extra == \"test\"",
    "pika>=1.1.0; extra == \"test\"",
    "requests; extra == \"test\"",
    "hypercorn>=0.17; extra == \"h2\"",
    "cheroot>=8.5.0; extra == \"cheroot\"",
    "bcrypt; extra == \"bcrypt\"",
    "argon2-cffi; extra == \"argon2\"",
    "ldap3; extra == \"ldap\"",
    "python_ldap; extra == \"python-ldap\"",
    "pam; extra == \"pam\"",
    "pika>=1.1.0; extra == \"rabbitmq\"",
    "requests; extra == \"oauth2\"",
    "flake8; extra == \"dev\"",
    "isort; extra == \"dev\"",
    "mypy; extra == \"dev\"",
    "pytest; extra == \"dev\"",
    "pytest-playwright; extra == \"dev\"",
    "html5validator; extra == \"dev\"",
    "requests; extra == \"dev\"",
    "pytest>=7; extra == \"caldav-test\"",
    "caldav==3.5.0; python_version >= \"3.10\" and extra == \"caldav-test\"",
    "caldav-server-tester==1.4.0; python_version >= \"3.10\" and extra == \"caldav-test\"",
    "icalendar==7.3.0; python_version >= \"3.10\" and extra == \"caldav-test\"",
    "icalendar-searcher==1.2.0; python_version >= \"3.10\" and extra == \"caldav-test\"",
    "recurring-ical-events==3.8.2; python_version >= \"3.10\" and extra == \"caldav-test\"",
]

REAL_RADICALE_393_REQUIRES_DIST = [
    "defusedxml",
    "passlib>=1.9.6",
    "vobject>=0.9.6",
    'pytest>=7; extra == "test"',
    'waitress; extra == "test"',
    'bcrypt>=5.1.0; python_version >= "3.11" and extra == "test"',
    'bcrypt<5.1.0; python_version < "3.11" and extra == "test"',
    'argon2-cffi; extra == "test"',
    'pam; extra == "test"',
    'ldap3; extra == "test"',
    'hypercorn>=0.17; extra == "test"',
    'cheroot>=8.5.0; extra == "test"',
    'pika>=1.1.0; extra == "test"',
    'requests; extra == "test"',
    'hypercorn>=0.17; extra == "h2"',
    'cheroot>=8.5.0; extra == "cheroot"',
    'bcrypt>=5.1.0; python_version >= "3.11" and extra == "bcrypt"',
    'bcrypt<5.1.0; python_version < "3.11" and extra == "bcrypt"',
    'argon2-cffi; extra == "argon2"',
    'ldap3; extra == "ldap"',
    'python_ldap; extra == "python-ldap"',
    'pam; extra == "pam"',
    'pika>=1.1.0; extra == "rabbitmq"',
    'requests; extra == "oauth2"',
    'flake8; extra == "dev"',
    'isort; extra == "dev"',
    'mypy; extra == "dev"',
    'pytest; extra == "dev"',
    'pytest-playwright; extra == "dev"',
    'html5validator; extra == "dev"',
    'requests; extra == "dev"',
    'pytest>=7; extra == "caldav-test"',
    'caldav==3.5.0; python_version >= "3.10" and extra == "caldav-test"',
    'caldav-server-tester==1.4.0; python_version >= "3.10" and extra == "caldav-test"',
    'icalendar==7.3.0; python_version >= "3.10" and extra == "caldav-test"',
    'icalendar-searcher==1.2.0; python_version >= "3.10" and extra == "caldav-test"',
    'recurring-ical-events==3.8.2; python_version >= "3.10" and extra == "caldav-test"',
]


def make_pypi_release(
    pkg: str,
    ver: str,
    requires_dist: list[str] | None,
    wheels: list[str],
    req_py: str | None = ">=3.9",
    yanked_wheels: set[str] | None = None,
) -> dict:
    yanked_wheels = yanked_wheels or set()
    return {
        "info": {
            "name": pkg,
            "version": ver,
            "requires_python": req_py,
            "requires_dist": list(requires_dist) if requires_dist is not None else None,
        },
        "urls": [
            {
                "packagetype": "bdist_wheel",
                "filename": fn,
                "url": f"https://files.pythonhosted.org/packages/mock/{fn}",
                "digests": {"sha256": _sha(f"{pkg}=={ver}:{fn}")},
                "yanked": fn in yanked_wheels,
            }
            for fn in wheels
        ] + [
            {
                "packagetype": "sdist",
                "filename": f"{pkg.lower().replace('-', '_')}-{ver}.tar.gz",
                "url": f"https://files.pythonhosted.org/packages/mock/{pkg.lower()}-{ver}.tar.gz",
                "digests": {"sha256": _sha(f"{pkg}=={ver}:sdist")},
                "yanked": False,
            }
        ],
    }


def build_default_pypi_catalog(
    radicale_versions: dict[str, dict] | None = None,
    latest_radicale: str = "3.9.3",
    extra_pkg_overrides: dict[str, dict] | None = None,
) -> dict:
    """Build deterministic mocked PyPI JSON matching real Radicale 3.9.3 & full closure metadata."""
    rad_vers = {
        "3.9.2": make_pypi_release("Radicale", "3.9.2", REAL_RADICALE_392_REQUIRES_DIST, ["radicale-3.9.2-py3-none-any.whl"], ">=3.9.0"),
        "3.9.3": make_pypi_release("Radicale", "3.9.3", REAL_RADICALE_393_REQUIRES_DIST, ["radicale-3.9.3-py3-none-any.whl"], ">=3.9.0"),
        "3.9.4": make_pypi_release("Radicale", "3.9.4", REAL_RADICALE_393_REQUIRES_DIST, ["radicale-3.9.4-py3-none-any.whl"], ">=3.9.0"),
        "3.10.0rc1": make_pypi_release("Radicale", "3.10.0rc1", REAL_RADICALE_393_REQUIRES_DIST, ["radicale-3.10.0rc1-py3-none-any.whl"], ">=3.9.0"),
        "3.10.0": make_pypi_release("Radicale", "3.10.0", REAL_RADICALE_393_REQUIRES_DIST, ["radicale-3.10.0-py3-none-any.whl"], ">=3.9.0"),
    }
    if radicale_versions:
        rad_vers.update(radicale_versions)

    catalog = {
        "radicale": {"latest": latest_radicale, "versions": rad_vers},
        "defusedxml": {
            "latest": "0.7.1",
            "versions": {
                "0.7.1": make_pypi_release(
                    "defusedxml", "0.7.1", None,
                    ["defusedxml-0.7.1-py2.py3-none-any.whl"],
                    ">=2.7, !=3.0.*, !=3.1.*, !=3.2.*, !=3.3.*, !=3.4.*",
                )
            },
        },
        "passlib": {
            "latest": "1.9.6",
            "versions": {
                "1.9.6": make_pypi_release(
                    "passlib", "1.9.6",
                    [
                        'argon2-cffi>=18.2.0; extra == "argon2"',
                        'bcrypt>=3.1.0; extra == "bcrypt"',
                        'cryptography>=43.0.1; extra == "totp"',
                    ],
                    ["passlib-1.9.6-py3-none-any.whl"],
                    ">=3.9",
                )
            },
        },
        "libpass": {
            "latest": "1.9.6",
            "versions": {
                "1.9.6": make_pypi_release(
                    "libpass", "1.9.6",
                    ["passlib==1.9.6"],
                    ["libpass-1.9.6-py3-none-any.whl"],
                    ">=3.9",
                )
            },
        },
        "vobject": {
            "latest": "0.9.12",
            "versions": {
                "0.9.12": make_pypi_release(
                    "vobject", "0.9.12",
                    [
                        'python-dateutil>=2.5.0; python_version < "3.10"',
                        'python-dateutil>=2.7.0; python_version >= "3.10"',
                        "pytz",
                        "six",
                        'tzdata; python_version >= "3.9"',
                    ],
                    ["vobject-0.9.12-py2.py3-none-any.whl"],
                    None,
                )
            },
        },
        "python-dateutil": {
            "latest": "2.9.0.post0",
            "versions": {
                "2.9.0.post0": make_pypi_release(
                    "python-dateutil", "2.9.0.post0",
                    ["six >=1.5"],
                    ["python_dateutil-2.9.0.post0-py2.py3-none-any.whl"],
                    "!=3.0.*,!=3.1.*,!=3.2.*,>=2.7",
                )
            },
        },
        "six": {
            "latest": "1.17.0",
            "versions": {
                "1.17.0": make_pypi_release(
                    "six", "1.17.0", None,
                    ["six-1.17.0-py2.py3-none-any.whl"],
                    "!=3.0.*,!=3.1.*,!=3.2.*,>=2.7",
                )
            },
        },
        "pytz": {
            "latest": "2026.6",
            "versions": {"2026.6": make_pypi_release("pytz", "2026.6", None, ["pytz-2026.6-py2.py3-none-any.whl"], None)},
        },
        "tzdata": {
            "latest": "2026.6",
            "versions": {"2026.6": make_pypi_release("tzdata", "2026.6", None, ["tzdata-2026.6-py2.py3-none-any.whl"], ">=2")},
        },
        "bcrypt": {
            "latest": "5.1.0",
            "versions": {
                "5.1.0": make_pypi_release(
                    "bcrypt", "5.1.0",
                    ['pytest!=3.3.0,>=3.2.1; extra == "tests"', 'mypy; extra == "typecheck"'],
                    [
                        "bcrypt-5.1.0-cp39-abi3-manylinux_2_28_x86_64.whl",
                        "bcrypt-5.1.0-cp39-abi3-manylinux_2_28_aarch64.whl",
                    ],
                    ">=3.9",
                ),
                "5.0.0": make_pypi_release(
                    "bcrypt", "5.0.0",
                    ['pytest!=3.3.0,>=3.2.1; extra == "tests"', 'mypy; extra == "typecheck"'],
                    [
                        "bcrypt-5.0.0-cp38-abi3-manylinux_2_28_x86_64.whl",
                        "bcrypt-5.0.0-cp38-abi3-manylinux_2_28_aarch64.whl",
                    ],
                    ">=3.8",
                ),
            },
        },
    }
    if extra_pkg_overrides:
        catalog.update(extra_pkg_overrides)
    return catalog


class RadicaleFixture:
    def __init__(self, catalog: dict | None = None):
        self.temp = tempfile.TemporaryDirectory(prefix="af-radicale-test-", dir="/var/tmp")
        self.root = Path(self.temp.name)
        self.mock_bin = self.root / "mock-bin"
        self.mock_bin.mkdir(parents=True)
        for rel in (
            "opt/AetherFlow/packages",
            "etc/systemd/system",
            "var/log/aetherflow",
            "var/lib",
            "var/backups",
            "var/tmp",
            "run/lock",
            "install",
            "home",
        ):
            (self.root / rel).mkdir(parents=True, exist_ok=True)

        # Stage common.sh + lib/*.sh and rebase host paths inside them.
        stage_common_sh_into(self.root / "packages")
        self._rebase_dir(self.root / "packages")
        common_sh = self.root / "packages/common.sh"
        common_sh.write_text(
            common_sh.read_text(encoding="utf-8")
            + f'\nexport PATH="{self.mock_bin}:${{PATH}}"\n'
            + f'LOCK_DIR="{self.root}/install"\n'
            + 'require_root() { :; }\n'
            + 'load_master_credentials() { export MASTER_USER="${MASTER_USER:-admin}"; export MASTER_PASS="${MASTER_PASS:-master-super-secret}"; export MASTER_HA1="${MASTER_HA1:-deadbeef-master-ha1}"; }\n'
            + 'AF_TEST_DISABLE_DETACHED_HELPERS=1\nexport AF_TEST_DISABLE_DETACHED_HELPERS\n',
            encoding="utf-8",
        )

        # Install mock host binary & shims (embedding fixture paths so env -i still works cleanly).
        host_bin = self.root / "mock-host-bin"
        real_env = shutil.which("env") or "/usr/bin/env"
        rendered_mock = (
            MOCK_HOST_BIN
            .replace("__AF_TEST_ROOT__", str(self.root))
            .replace("__AF_TESTS_DIR__", str(ROOT / "tests"))
            .replace("__AF_REAL_PYTHON__", sys.executable)
            .replace("__AF_REAL_ENV__", real_env)
        )
        host_bin.write_text(rendered_mock, encoding="utf-8")
        host_bin.chmod(0o755)
        for name in (
            "env", "apt-get", "dpkg", "dpkg-query", "id", "getent", "useradd", "userdel", "groupdel",
            "chown", "flock", "sleep", "runuser", "openssl", "systemctl",
            "curl", "pip", "pip3", "python3", "python",
        ):
            dst = self.mock_bin / name
            dst.write_bytes(host_bin.read_bytes())
            dst.chmod(0o755)

        self.set_pypi_catalog(catalog or build_default_pypi_catalog())

    def __enter__(self):
        return self

    def __exit__(self, *exc):
        self.temp.cleanup()

    def set_pypi_catalog(self, catalog: dict):
        (self.root / "pypi-catalog.json").write_text(json.dumps(catalog), encoding="utf-8")

    def _replacements(self) -> dict[str, str]:
        return {
            "/opt/radicale": f"{self.root}/opt/radicale",
            "/opt/.af-radicale-build": f"{self.root}/opt/.af-radicale-build",
            "/opt/AetherFlow": f"{self.root}/opt/AetherFlow",
            "/etc/radicale": f"{self.root}/etc/radicale",
            "/etc/systemd/system": f"{self.root}/etc/systemd/system",
            "/var/lib/radicale": f"{self.root}/var/lib/radicale",
            "/var/log/aetherflow": f"{self.root}/var/log/aetherflow",
            "/var/backups": f"{self.root}/var/backups",
            "/var/tmp": f"{self.root}/var/tmp",
            "/run/aetherflow": f"{self.root}/run/aetherflow",
            "/run/lock": f"{self.root}/run/lock",
            "/install": f"{self.root}/install",
            "/home/": f"{self.root}/home/",
            "mkdir -p /opt": f"mkdir -p {self.root}/opt",
            "check_disk_space /opt": f"check_disk_space {self.root}/opt",
            'PATH="/usr/sbin:/usr/bin:/sbin:/bin"': f'PATH="{self.mock_bin}:/usr/sbin:/usr/bin:/sbin:/bin"',
            "if [[ ! -e /run && ! -L /run ]]": f"if [[ ! -e {self.root}/run && ! -L {self.root}/run ]]",
            "mkdir -p -m 0755 /run": f"mkdir -p -m 0755 {self.root}/run",
        }

    def _rebase(self, text: str) -> str:
        return replace_paths_once(text, self._replacements())

    def _rebase_dir(self, directory: Path):
        for path in directory.rglob("*"):
            if path.is_file():
                path.write_text(self._rebase(path.read_text(encoding="utf-8")), encoding="utf-8")

    def run_script(self, kind: str, extra_env: dict[str, str] | None = None) -> subprocess.CompletedProcess:
        rel = (
            "packages/package/remove/removepackage-radicale"
            if kind == "remove"
            else "packages/package/install/installpackage-radicale"
        )
        dst = self.root / rel
        dst.parent.mkdir(parents=True, exist_ok=True)
        dst.write_text(self._rebase((ROOT / rel).read_text(encoding="utf-8")), encoding="utf-8")
        dst.chmod(0o755)

        extra_env = dict(extra_env or {})
        # Persist mock control flags in fixture-flags.json so env -i subprocesses honor them
        # without requiring any test special-casing inside the installer script.
        flag_keys = (
            "AF_FAIL_READINESS", "AF_FAIL_PIP_HASH", "AF_FAIL_SERVICE_START",
            "AF_FAIL_ROLLBACK_STOP", "AF_MOCK_PYTHON_VERSION", "AF_MOCK_DISTRO_RADICALE_STATUS",
            "AF_TEST_SIMULATE_ROOT",
        )
        flags = {k: extra_env[k] for k in flag_keys if k in extra_env}
        (self.root / "fixture-flags.json").write_text(json.dumps(flags), encoding="utf-8")
        (self.root / "rollback-stop-arm").unlink(missing_ok=True)
        (self.root / "start-failed-once").unlink(missing_ok=True)

        env = {
            **os.environ,
            "PATH": f"{self.mock_bin}:/usr/bin:/bin",
            "AF_JOB_SCRATCH_ROOT": str(self.root / "var/tmp"),
            "AF_RADICALE_READY_ATTEMPTS": "2",
            "LOCK_DIR": str(self.root / "install"),
            "LOGFILE": str(self.root / f"var/log/aetherflow/{kind}-radicale.log"),
            "AF_FAILURE_RECEIPT_PATH": str(self.root / "failure-receipt.json"),
        }
        for key in (
            "AF_APP_PORT", "AETHERFLOW_APP_PORT", "AF_BIND_ADDRESS",
            "AF_TARGET_VERSION", "AF_PACKAGE_ACTION", "AF_ALLOW_DOWNGRADE",
            "AF_CONFIG_USER", "AF_CONFIG_PASS", "AF_PASS",
            "AF_KEEP_EXISTING_SECRETS", "AF_FORCE_PASSWORD_ROTATION",
            "AF_ADOPT_EXISTING_CONFIG",
            "DELETE_DATA", "MASTER_USER", "MASTER_PASS", "MASTER_HA1",
            "http_proxy", "https_proxy", "no_proxy",
            "HTTP_PROXY", "HTTPS_PROXY", "NO_PROXY",
            *flag_keys,
        ):
            env.pop(key, None)
        env.update(extra_env)

        return subprocess.run(
            ["bash", str(dst)],
            env=env,
            capture_output=True,
            text=True,
            timeout=120,
        )

    @property
    def config_file(self) -> Path:
        return self.root / "etc/radicale/config"

    @property
    def users_file(self) -> Path:
        return self.root / "etc/radicale/users"

    @property
    def creds_receipt(self) -> Path:
        return self.root / "etc/radicale/credentials.txt"

    @property
    def unit_file(self) -> Path:
        return self.root / "etc/systemd/system/af-radicale.service"

    @property
    def install_dir(self) -> Path:
        return self.root / "opt/radicale"

    @property
    def data_dir(self) -> Path:
        return self.root / "var/lib/radicale"

    @property
    def collections_dir(self) -> Path:
        return self.root / "var/lib/radicale/collections"

    @property
    def lock_file(self) -> Path:
        return self.root / "install/.radicale.lock"

    @property
    def retained_file(self) -> Path:
        return self.root / "install/.radicale.retained"

    @property
    def pkg_lock_dir(self) -> Path:
        return self.root / "run/aetherflow/pkg-locks"

    @property
    def pkg_lock_file(self) -> Path:
        return self.pkg_lock_dir / "radicale.lock"

    def commands(self) -> list[dict]:
        log = self.root / "commands.jsonl"
        if not log.exists():
            return []
        return [json.loads(line) for line in log.read_text(encoding="utf-8").splitlines() if line.strip()]

    def chowns(self) -> list[dict]:
        log = self.root / "chown.jsonl"
        if not log.exists():
            return []
        return [json.loads(line) for line in log.read_text(encoding="utf-8").splitlines() if line.strip()]

    def fchowns(self) -> list[dict]:
        log = self.root / "fchown.jsonl"
        if not log.exists():
            return []
        return [json.loads(line) for line in log.read_text(encoding="utf-8").splitlines() if line.strip()]

    def set_sim_owners(self, mapping: dict[Path | str, tuple[int, int]]):
        data = {str(k): [v[0], v[1]] for k, v in mapping.items()}
        (self.root / "sim-owners.json").write_text(json.dumps(data), encoding="utf-8")

    @property
    def managed_marker(self) -> Path:
        return self.root / "etc/radicale/.af-managed"


class RadicaleInstallerTests(unittest.TestCase):
    def test_fresh_install_security_boundary_hardening_and_real_393_metadata(self):
        with RadicaleFixture() as fx:
            res = fx.run_script("install", {"AF_PASS": "Install-Time-Secret-DoNotLeak"})
            self.assertEqual(res.returncode, 0, res.stdout + res.stderr)

            # 1. Verify realistic 37-entry Radicale 3.9.3 metadata resolves exact 9 packages with hashes.
            req_text = (fx.root / "last-requirements.txt").read_text(encoding="utf-8")
            expected_pkgs = {
                "radicale": ("3.9.3", ["radicale-3.9.3-py3-none-any.whl"]),
                "defusedxml": ("0.7.1", ["defusedxml-0.7.1-py2.py3-none-any.whl"]),
                "passlib": ("1.9.6", ["passlib-1.9.6-py3-none-any.whl"]),
                "vobject": ("0.9.12", ["vobject-0.9.12-py2.py3-none-any.whl"]),
                "python-dateutil": ("2.9.0.post0", ["python_dateutil-2.9.0.post0-py2.py3-none-any.whl"]),
                "six": ("1.17.0", ["six-1.17.0-py2.py3-none-any.whl"]),
                "pytz": ("2026.6", ["pytz-2026.6-py2.py3-none-any.whl"]),
                "tzdata": ("2026.6", ["tzdata-2026.6-py2.py3-none-any.whl"]),
                "bcrypt": (
                    "5.1.0",
                    [
                        "bcrypt-5.1.0-cp39-abi3-manylinux_2_28_x86_64.whl",
                        "bcrypt-5.1.0-cp39-abi3-manylinux_2_28_aarch64.whl",
                    ],
                ),
            }
            for pkg, (ver, wheels) in expected_pkgs.items():
                self.assertIn(f"{pkg}=={ver}", req_text)
                pypi_name = "Radicale" if pkg == "radicale" else pkg
                for whl in wheels:
                    self.assertIn(f"--hash=sha256:{_sha(f'{pypi_name}=={ver}:{whl}')}", req_text)
                self.assertNotIn(_sha(f"{pypi_name}=={ver}:sdist"), req_text)
            # Optional extras (caldav, python-ldap, pika, requests, pytest, etc.) must NOT appear.
            for omitted in ("caldav==", "python-ldap==", "pika==", "requests==", "pytest==", "argon2-cffi=="):
                self.assertNotIn(omitted, req_text)

            cmds = fx.commands()

            # 2. Privilege boundary (Findings 1-3):
            # - Zero runuser invocations (root builds in 0700 stage).
            self.assertEqual([c for c in cmds if c["cmd"] == "runuser"], [])
            # - Zero secrets in environment of ANY python/pip/curl/apt/systemctl child process.
            for c in cmds:
                if c["cmd"] in ("python3", "python", "pip", "pip3", "curl", "apt-get", "systemctl"):
                    self.assertEqual(
                        c["leaked_secrets"], [],
                        f"Secret env vars leaked into {c['cmd']} {c['args']}: {c['leaked_secrets']}",
                    )
            # - All root-run python invocations use -I.
            py_calls = [c for c in cmds if c["cmd"] in ("python3", "python")]
            self.assertTrue(len(py_calls) >= 6, py_calls)
            for c in py_calls:
                self.assertTrue(c["args"] and c["args"][0] == "-I", f"Python invoked without -I: {c}")
            # - pip runs via `venv/bin/python -I -m pip install --require-hashes --no-deps --only-binary=:all:`.
            pip_calls = [c for c in py_calls if "-m" in c["args"] and "pip" in c["args"]]
            self.assertEqual(len(pip_calls), 1, pip_calls)
            pip_args = pip_calls[0]["args"]
            self.assertIn("--require-hashes", pip_args)
            self.assertIn("--no-deps", pip_args)
            self.assertIn("--only-binary=:all:", pip_args)
            self.assertNotIn("--upgrade", pip_args)
            self.assertEqual(pip_calls[0]["fd9_open"], False, "Lock FD 9 leaked into pip build")
            # - Lock FD 9 never leaked into venv, bcrypt, PYRESOLVE, apt-get, or systemctl.
            for c in cmds:
                if c["cmd"] in ("apt-get", "systemctl"):
                    self.assertFalse(c["fd9_open"], f"Lock FD 9 leaked into {c['cmd']} {c['args']}")
            for c in py_calls:
                if any(tok in " ".join(c["args"]) for tok in ("venv", "pip", "importlib.metadata", "bcrypt")):
                    self.assertFalse(c["fd9_open"], f"Lock FD 9 leaked into {c}")

            # 3. Venv owned by root:root; NO path-based chown on /var/lib/radicale or /etc/radicale.
            chowns = fx.chowns()
            self.assertTrue(any("root:root" in c["args"] and "-hRP" in c["args"] for c in chowns), chowns)
            for c in chowns:
                self.assertNotIn("radicale:radicale", c["args"], f"Unexpected service-user chown: {c}")
                for rp in c["realpaths"]:
                    self.assertNotIn("/var/lib/radicale", rp, f"Path-based chown touched data dir: {c}")
                    self.assertNotIn("/etc/radicale", rp, f"Path-based chown touched config dir: {c}")

            # 4. System dependencies: python3-pip removed!
            apt_installs = [c for c in cmds if c["cmd"] == "apt-get" and "install" in c["args"]]
            self.assertEqual(len(apt_installs), 1)
            self.assertNotIn("python3-pip", apt_installs[0]["args"])
            self.assertIn("python3-venv", apt_installs[0]["args"])

            # 5. Lock file placed in root-only /run/aetherflow/pkg-locks (0700), NOT /run/lock.
            self.assertTrue(fx.pkg_lock_file.is_file())
            self.assertEqual(stat.S_IMODE(fx.pkg_lock_dir.stat().st_mode), 0o700)
            self.assertFalse((fx.root / "run/lock/aetherflow-radicale.lock").exists())

            # 6. Verify /etc/radicale/config (0640, cache_logins = True, loopback bind, bcrypt).
            self.assertEqual(stat.S_IMODE(fx.config_file.stat().st_mode), 0o640)
            cfg = fx.config_file.read_text(encoding="utf-8")
            self.assertRegex(cfg, r"(?ms)^\[server\]\n(?:(?!^\[).)*^hosts = 127\.0\.0\.1:8520$")
            self.assertIn("htpasswd_encryption = bcrypt", cfg)
            self.assertIn("cache_logins = True", cfg)
            self.assertIn("concurrency_limit_enabled = True", cfg)
            self.assertRegex(cfg, r"(?ms)^\[rights\]\n(?:(?!^\[).)*^type = owner_only$")
            self.assertRegex(cfg, r"(?ms)^\[logging\]\n(?:(?!^\[).)*^mask_passwords = True$")

            # 7. Verify hardened systemd unit including -I, SystemCallFilter, ProtectProc, etc.
            unit = fx.unit_file.read_text(encoding="utf-8")
            self.assertIn(f"ExecStart={fx.install_dir}/.venv/bin/python -I -m radicale --config {fx.config_file}", unit)
            for directive in (
                "User=radicale",
                "Group=radicale",
                "ProtectSystem=strict",
                "NoNewPrivileges=yes",
                "ProtectProc=invisible",
                "ProcSubset=pid",
                "ProtectHostname=yes",
                "RemoveIPC=yes",
                "RestrictAddressFamilies=AF_UNIX AF_INET AF_INET6",
                "SystemCallFilter=@system-service",
                "SystemCallErrorNumber=EPERM",
                f"ReadWritePaths={fx.data_dir}",
            ):
                self.assertIn(directive, unit)
            self.assertNotIn("MemoryDenyWriteExecute", unit)

            # 8. Verify readiness, version receipt, lock, venv relocation, clean backups.
            self.assertIn("http://127.0.0.1:8520/.web/", (fx.root / "readiness-urls.log").read_text(encoding="utf-8"))
            self.assertEqual((fx.install_dir / ".af-version").read_text(encoding="utf-8").strip(), "3.9.3")
            self.assertTrue(fx.lock_file.is_file())
            self.assertEqual(
                (fx.install_dir / ".venv/bin/radicale").read_text(encoding="utf-8").splitlines()[0],
                f"#!{fx.install_dir}/.venv/bin/python",
            )
            self.assertFalse(list((fx.root / "opt").glob(".af-radicale-build.*")))
            self.assertFalse(list((fx.root / "opt").glob("radicale.af-backup.*")))
            self.assertFalse(list((fx.root / "var/backups").glob("aetherflow-radicale.*")))
            self.assertIn("[PROGRESS:100]", res.stdout)

    def test_generated_credentials_receipt_and_stdin_hashing(self):
        with RadicaleFixture() as fx:
            res = fx.run_script("install")
            self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
            self.assertEqual(stat.S_IMODE(fx.users_file.stat().st_mode), 0o640)
            users_text = fx.users_file.read_text(encoding="utf-8")
            self.assertRegex(users_text, r"(?m)^admin:\$2b\$12\$[./A-Za-z0-9]{53}$")
            self.assertTrue(fx.creds_receipt.is_file())
            self.assertEqual(stat.S_IMODE(fx.creds_receipt.stat().st_mode), 0o600)
            m_pw = re.search(r"(?m)^Radicale Password: (.+)$", fx.creds_receipt.read_text(encoding="utf-8"))
            self.assertIsNotNone(m_pw)
            generated_pw = m_pw.group(1)
            self.assertNotIn(generated_pw, users_text)
            self.assertNotIn(generated_pw, res.stdout + res.stderr)
            self.assertNotIn(generated_pw, (fx.root / "var/log/aetherflow/install-radicale.log").read_text(encoding="utf-8"))
            self.assertNotIn(generated_pw, (fx.root / "commands.jsonl").read_text(encoding="utf-8"))
            self.assertEqual(
                (fx.root / "hash-stdin-sha256.log").read_text(encoding="utf-8").strip(),
                hashlib.sha256(generated_pw.encode("utf-8")).hexdigest(),
            )

    def test_managed_config_only_sets_options_the_target_release_accepts(self):
        # 3.9.0-3.9.2 refuse the 3.9.3-only hardening options at startup, so a fresh
        # config for 3.9.2 must leave them out and use only options 3.9.2 knows.
        with RadicaleFixture() as fx:
            res = fx.run_script("install", {"AF_TARGET_VERSION": "3.9.2"})
            self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
            self.assertEqual((fx.install_dir / ".af-version").read_text(encoding="utf-8").strip(), "3.9.2")
            cfg = parse_radicale_config(fx.config_file.read_text(encoding="utf-8"))
            for section in cfg.sections():
                self.assertIn(section, RADICALE_392_CONFIG_SCHEMA)
                for option in cfg.options(section):
                    with self.subTest(section=section, option=option):
                        self.assertIn(option, RADICALE_392_CONFIG_SCHEMA[section],
                                      f"Radicale 3.9.2 rejects [{section}] {option}")
            for section, option in RADICALE_393_HARDENING_OPTIONS:
                self.assertFalse(cfg.has_option(section, option), f"[{section}] {option} set for 3.9.2")
            # The rest of the managed hardening is still written.
            self.assertEqual(cfg.get("auth", "cache_logins"), "True")
            self.assertEqual(cfg.get("auth", "delay"), "1")
            self.assertEqual(cfg.get("rights", "type"), "owner_only")

        # 3.9.3 and later get the hardening options (3.9.4 covers "newer than 3.9.3").
        for version in ("3.9.3", "3.9.4"):
            with self.subTest(version=version), RadicaleFixture() as fx:
                res = fx.run_script("install", {"AF_TARGET_VERSION": version})
                self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
                cfg = parse_radicale_config(fx.config_file.read_text(encoding="utf-8"))
                for (section, option), value in RADICALE_393_HARDENING_OPTIONS.items():
                    self.assertEqual(cfg.get(section, option, fallback=None), value, f"[{section}] {option}")

    def test_symlinked_collections_mid_run_swap_refused_without_following(self):
        with RadicaleFixture() as fx:
            res1 = fx.run_script("install", {"AF_TARGET_VERSION": "3.9.2"})
            self.assertEqual(res1.returncode, 0, res1.stdout + res1.stderr)
            # Real 3.9.2 metadata requires libpass>=1.9.3: the reviewed libpass shim pin resolves
            # to passlib 1.9.6 (VM drill 20261220-155055-radicale-31207 failed before the pin).
            req_392 = (fx.root / "last-requirements.txt").read_text(encoding="utf-8")
            self.assertIn("libpass==1.9.6", req_392)
            self.assertIn("passlib==1.9.6", req_392)

            # Create a root-only 0700 sentinel dir outside /var/lib/radicale.
            sentinel = fx.root / "secret-root-only"
            sentinel.mkdir()
            (sentinel / "shadow").write_text("root-only\n", encoding="utf-8")
            sentinel.chmod(0o700)

            # Simulate a compromised radicale daemon swapping collections -> symlink during apt-get
            # (after early checks, before stop_systemd_unit).
            (fx.root / "apt-hook.py").write_text(
                f"import os\n"
                f"c = {str(fx.collections_dir)!r}\n"
                f"if os.path.isdir(c) and not os.path.islink(c):\n"
                f"    os.rename(c, c + '.moved')\n"
                f"    os.symlink({str(sentinel)!r}, c)\n",
                encoding="utf-8",
            )
            (fx.root / "chown.jsonl").unlink(missing_ok=True)

            res2 = fx.run_script("install", {"AF_PACKAGE_ACTION": "update", "AF_TARGET_VERSION": "3.9.4"})
            self.assertNotEqual(res2.returncode, 0, "Update MUST fail closed when collections is swapped to a symlink")
            self.assertEqual(stat.S_IMODE(sentinel.stat().st_mode), 0o700, "Symlink target mode was modified!")
            for c in fx.chowns():
                for rp in c["realpaths"]:
                    self.assertNotIn("secret-root-only", rp, f"chown dereferenced symlink target: {c}")
            # Previous 3.9.2 install must remain intact and active.
            self.assertEqual((fx.install_dir / ".af-version").read_text(encoding="utf-8").strip(), "3.9.2")
            self.assertTrue((fx.root / "active-af-radicale.service").exists())

    def test_bind_port_ipv6_and_username_validation(self):
        with RadicaleFixture() as fx:
            # 1. Invalid ports (including 65535 and leading zero) rejected early.
            for bad_port in ("65535", "08520", "1023", "0", "abc"):
                with self.subTest(bad_port=bad_port):
                    r = fx.run_script("install", {"AF_APP_PORT": bad_port})
                    self.assertNotEqual(r.returncode, 0, f"Port {bad_port} should be rejected")
                    self.assertFalse(fx.install_dir.exists())

            # 2. Invalid bind addresses: ONLY 127.0.0.1 is accepted for AF_BIND_ADDRESS
            #    (whitespace, newline, brackets, hostnames, wildcards, IPv6 ::1, 127.0.0.2,
            #    IPv4-mapped IPv6, and non-loopback must all fail closed).
            for bad_bind in (
                "127.0.0.1\n",
                " 127.0.0.1 ",
                "[127.0.0.1]",
                "localhost",
                "example.com",
                "0.0.0.0",
                "::",
                "[::]",
                "::1",
                "[::1]",
                "127.0.0.2",
                "::ffff:127.0.0.1",
                "[::ffff:127.0.0.1]",
                "192.168.1.10",
            ):
                with self.subTest(bad_bind=bad_bind):
                    r = fx.run_script("install", {"AF_BIND_ADDRESS": bad_bind})
                    self.assertNotEqual(r.returncode, 0, f"Bind address {bad_bind!r} should be rejected")
                    self.assertFalse(fx.install_dir.exists())

            # 3. Invalid ADMIN_USER values (#comment, path traversal, leading dot, trailing ~, colon).
            for bad_user in ("#admin", "a/b", "..", ".admin", "admin~", "a..b", "bad:user"):
                with self.subTest(bad_user=bad_user):
                    r = fx.run_script("install", {"AF_CONFIG_USER": bad_user})
                    self.assertNotEqual(r.returncode, 0, f"Username {bad_user!r} should be rejected")
                    self.assertFalse(fx.install_dir.exists())

            # 4. Explicit 127.0.0.1 + leading-underscore master username (_ops, N4) succeeds
            #    and probes http://127.0.0.1:8524/.web/. (Pass MASTER_PASS alongside MASTER_USER
            #    matching af-runner's env contract so common.sh's load_master_credentials preserves it.)
            r_ok = fx.run_script(
                "install",
                {
                    "AF_BIND_ADDRESS": "127.0.0.1",
                    "AF_APP_PORT": "8524",
                    "MASTER_USER": "_ops",
                    "MASTER_PASS": "Master-Secret-Should-Be-Scrubbed",
                },
            )
            self.assertEqual(r_ok.returncode, 0, r_ok.stdout + r_ok.stderr)
            self.assertIn("hosts = 127.0.0.1:8524", fx.config_file.read_text(encoding="utf-8"))
            self.assertIn("http://127.0.0.1:8524/.web/", (fx.root / "readiness-urls.log").read_text(encoding="utf-8"))
            self.assertRegex(fx.users_file.read_text(encoding="utf-8"), r"(?m)^_ops:\$2b\$12\$[./A-Za-z0-9]{53}$")

            # 5. Existing config with non-127.0.0.1 loopback primary ([::1]:8524) is normalized so
            #    127.0.0.1:8524 is the primary listener, [::1]:8524 is preserved as extra, and
            #    readiness probes 127.0.0.1:8524 (matching the Apache gateway contract, N1).
            fx.config_file.write_text(
                "# AetherFlow managed Radicale configuration\n[server]\nhosts = [::1]:8524\n",
                encoding="utf-8",
            )
            (fx.root / "readiness-urls.log").unlink(missing_ok=True)
            r_norm = fx.run_script("install", {"AF_PACKAGE_ACTION": "update", "AF_TARGET_VERSION": "3.9.3"})
            self.assertEqual(r_norm.returncode, 0, r_norm.stdout + r_norm.stderr)
            self.assertIn("hosts = 127.0.0.1:8524, [::1]:8524", fx.config_file.read_text(encoding="utf-8"))
            readiness = (fx.root / "readiness-urls.log").read_text(encoding="utf-8")
            self.assertIn("http://127.0.0.1:8524/.web/", readiness)
            self.assertNotIn("[::1]", readiness)

            # 6. IPv4-mapped IPv6 listener in existing config [server] hosts fails closed pre-stop (N1).
            fx.config_file.write_text(
                "# AetherFlow managed Radicale configuration\n[server]\nhosts = 127.0.0.1:8524, [::ffff:127.0.0.1]:8524\n",
                encoding="utf-8",
            )
            (fx.root / "commands.jsonl").unlink(missing_ok=True)
            r_mapped = fx.run_script("install", {"AF_PACKAGE_ACTION": "update", "AF_TARGET_VERSION": "3.9.3"})
            self.assertNotEqual(r_mapped.returncode, 0)
            self.assertIn("ipv4-mapped", (r_mapped.stdout + r_mapped.stderr).lower())
            self.assertEqual([c for c in fx.commands() if c["cmd"] == "systemctl" and c["args"][:1] == ["stop"]], [])

    def test_hosts_config_preservation_colon_multiline_eof_custom_port_and_extra_listeners(self):
        with RadicaleFixture() as fx:
            r1 = fx.run_script("install", {"AF_TARGET_VERSION": "3.9.2", "AF_APP_PORT": "8599"})
            self.assertEqual(r1.returncode, 0, r1.stdout + r1.stderr)

            # 1. Colon delimiter + multi-line continuation + extra IPv6 loopback listener + custom operator section.
            custom_cfg = (
                "# Operator custom comment\n"
                "[server]\n"
                "hosts: 127.0.0.1:8599,\n"
                "    [::1]:8599\n"
                "max_connections = 42\n"
                "\n"
                "[auth]\n"
                "type = htpasswd\n"
                f"htpasswd_filename = {fx.users_file}\n"
                "htpasswd_encryption = bcrypt\n"
                "\n"
                "[headers]\n"
                "X-Custom-DAV = enabled\n"
            )
            fx.config_file.write_text(custom_cfg, encoding="utf-8")
            (fx.root / "readiness-urls.log").unlink(missing_ok=True)

            # Direct update WITHOUT AF_APP_PORT must preserve custom port 8599 and extra [::1]:8599!
            r2 = fx.run_script("install", {"AF_PACKAGE_ACTION": "update", "AF_TARGET_VERSION": "3.9.3"})
            self.assertEqual(r2.returncode, 0, r2.stdout + r2.stderr)
            cfg2 = fx.config_file.read_text(encoding="utf-8")
            self.assertIn("hosts = 127.0.0.1:8599, [::1]:8599", cfg2)
            self.assertNotIn("hosts:", cfg2)
            self.assertNotIn("    [::1]:8599", cfg2)
            self.assertIn("max_connections = 42", cfg2)
            self.assertIn("X-Custom-DAV = enabled", cfg2)
            self.assertIn("http://127.0.0.1:8599/.web/", (fx.root / "readiness-urls.log").read_text(encoding="utf-8"))
            # Must parse cleanly with Radicale's RawConfigParser (no DuplicateOptionError).
            p = configparser.RawConfigParser()
            p.read_string(cfg2)
            self.assertEqual(p.get("server", "hosts"), "127.0.0.1:8599, [::1]:8599")

            # 2. Update WITH explicit AF_APP_PORT=8620 updates primary port AND extra loopback
            #    listeners that used the old primary port (N6), while keeping extras on distinct ports.
            fx.config_file.write_text(
                cfg2.replace("127.0.0.1:8599, [::1]:8599", "127.0.0.1:8599, [::1]:8599, [::1]:8650"),
                encoding="utf-8",
            )
            r3 = fx.run_script("install", {"AF_PACKAGE_ACTION": "update", "AF_TARGET_VERSION": "3.9.4", "AF_APP_PORT": "8620"})
            self.assertEqual(r3.returncode, 0, r3.stdout + r3.stderr)
            cfg3 = fx.config_file.read_text(encoding="utf-8")
            self.assertIn("hosts = 127.0.0.1:8620, [::1]:8620, [::1]:8650", cfg3)

            # 2b. N2 edge cases: comments inside continued hosts values AND `[server] # comment` header
            #     pass preflight AND rewrite cleanly using the unified configparser-mirrored logic.
            edge_cfg_1 = (
                "[server] # main server section\n"
                "hosts = 127.0.0.1:8620,\n"
                "# note about ipv6 loopback\n"
                "    [::1]:8620\n"
                "; semicolon comment before next option\n"
                "max_connections = 33\n"
                "\n"
                "[auth]\n"
                "type = htpasswd\n"
                f"htpasswd_filename = {fx.users_file}\n"
                "htpasswd_encryption = bcrypt\n"
            )
            fx.config_file.write_text(edge_cfg_1, encoding="utf-8")
            r_edge = fx.run_script("install", {"AF_PACKAGE_ACTION": "update", "AF_TARGET_VERSION": "3.9.4", "AF_APP_PORT": "8622"})
            self.assertEqual(r_edge.returncode, 0, r_edge.stdout + r_edge.stderr)
            cfg_edge = fx.config_file.read_text(encoding="utf-8")
            self.assertIn("[server] # main server section", cfg_edge)
            self.assertIn("hosts = 127.0.0.1:8622, [::1]:8622", cfg_edge)
            self.assertIn("# note about ipv6 loopback", cfg_edge)
            self.assertIn("max_connections = 33", cfg_edge)
            p_edge = configparser.RawConfigParser()
            p_edge.read_string(cfg_edge)
            self.assertEqual(p_edge.get("server", "hosts"), "127.0.0.1:8622, [::1]:8622")
            self.assertEqual(p_edge.get("server", "max_connections"), "33")

            # 3. Missing trailing newline at EOF in [server] without hosts option must insert newline cleanly.
            fx.config_file.write_text("[server]\nmax_connections = 25", encoding="utf-8")
            r4 = fx.run_script("install", {"AF_PACKAGE_ACTION": "reinstall", "AF_TARGET_VERSION": "3.9.4", "AF_APP_PORT": "8621"})
            self.assertEqual(r4.returncode, 0, r4.stdout + r4.stderr)
            cfg4 = fx.config_file.read_text(encoding="utf-8")
            self.assertIn("max_connections = 25\nhosts = 127.0.0.1:8621\n", cfg4)
            p4 = configparser.RawConfigParser()
            p4.read_string(cfg4)
            self.assertEqual(p4.get("server", "max_connections"), "25")
            self.assertEqual(p4.get("server", "hosts"), "127.0.0.1:8621")

            # 4. Non-loopback extra listener MUST fail closed before stopping service or mutating.
            fx.config_file.write_text("[server]\nhosts = 127.0.0.1:8621, 192.168.1.50:8621\n", encoding="utf-8")
            (fx.root / "commands.jsonl").unlink(missing_ok=True)
            r5 = fx.run_script("install", {"AF_PACKAGE_ACTION": "update", "AF_TARGET_VERSION": "3.9.4"})
            self.assertNotEqual(r5.returncode, 0)
            self.assertIn("loopback", (r5.stdout + r5.stderr).lower())
            self.assertEqual([c for c in fx.commands() if c["cmd"] == "systemctl" and c["args"][:1] == ["stop"]], [])

    def test_resolver_fail_closed_extras_markers_yanked_req_python_and_mismatch(self):
        # Case A: extras requested on active transitive dependency fails closed without traceback.
        cat_extra = build_default_pypi_catalog()
        cat_extra["vobject"]["versions"]["0.9.12"]["info"]["requires_dist"] = [
            "python-dateutil[zoneinfo]>=2.7.0",
            "pytz",
            "six",
            "tzdata",
        ]
        with RadicaleFixture(cat_extra) as fx:
            r = fx.run_script("install")
            self.assertNotEqual(r.returncode, 0)
            self.assertIn("extras", (r.stdout + r.stderr).lower())
            self.assertNotIn("Traceback (most recent call last)", r.stderr)
            self.assertFalse(fx.install_dir.exists())

        # Case B: unsupported marker variable in ACTIVE requirement fails closed cleanly with NO traceback.
        cat_marker = build_default_pypi_catalog()
        cat_marker["radicale"]["versions"]["3.9.3"]["info"]["requires_dist"].append(
            'defusedxml; unsupported_marker_var == "1"'
        )
        with RadicaleFixture(cat_marker) as fx:
            r = fx.run_script("install")
            self.assertNotEqual(r.returncode, 0)
            self.assertIn("unsupported_marker_var", r.stdout + r.stderr)
            self.assertNotIn("Traceback (most recent call last)", r.stderr)
            self.assertFalse(fx.install_dir.exists())

        # Case B2 (opus-16): unknown marker variable in ACTIVE extra (`bcrypt`) ALSO fails closed,
        # while inactive extras (`dev`) with `platform_machine` or unknown variables DO NOT abort!
        cat_active_extra_unk = build_default_pypi_catalog()
        cat_active_extra_unk["radicale"]["versions"]["3.9.3"]["info"]["requires_dist"].append(
            'defusedxml; extra == "bcrypt" and unsupported_active_var == "1"'
        )
        with RadicaleFixture(cat_active_extra_unk) as fx:
            r = fx.run_script("install")
            self.assertNotEqual(r.returncode, 0)
            self.assertIn("unsupported_active_var", r.stdout + r.stderr)
            self.assertNotIn("Traceback (most recent call last)", r.stderr)
            self.assertFalse(fx.install_dir.exists())

        cat_inactive_markers = build_default_pypi_catalog()
        cat_inactive_markers["radicale"]["versions"]["3.9.3"]["info"]["requires_dist"].extend([
            'unpinned-dev-tool; extra == "dev" and platform_machine == "x86_64"',
            'unpinned-dev-tool2; extra == "dev" and future_unknown_var == "1"',
            'unpinned-dev-tool3; future_unknown_var == "1" and extra == "dev"',
            'unpinned-win-tool; sys_platform == "win32" and future_unknown_var == "1"',
            'defusedxml; sys_platform == "linux" and implementation_version >= "3.9.0"',
        ])
        with RadicaleFixture(cat_inactive_markers) as fx:
            r = fx.run_script("install")
            self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
            req_text = (fx.root / "last-requirements.txt").read_text(encoding="utf-8")
            self.assertNotIn("unpinned-dev-tool", req_text)
            self.assertNotIn("unpinned-win-tool", req_text)

        # Case C: all-yanked release fails closed.
        cat_yanked = build_default_pypi_catalog(
            radicale_versions={
                "3.9.3": make_pypi_release(
                    "Radicale", "3.9.3", REAL_RADICALE_393_REQUIRES_DIST,
                    ["radicale-3.9.3-py3-none-any.whl"], ">=3.9.0",
                    yanked_wheels={"radicale-3.9.3-py3-none-any.whl"},
                )
            }
        )
        with RadicaleFixture(cat_yanked) as fx:
            r = fx.run_script("install")
            self.assertNotEqual(r.returncode, 0)
            self.assertFalse(fx.lock_file.exists())

        # Case D: requires_python mismatch fails closed.
        with RadicaleFixture() as fx:
            r = fx.run_script("install", {"AF_MOCK_PYTHON_VERSION": "3.8.18"})
            self.assertNotEqual(r.returncode, 0)
            self.assertIn("requires_python", r.stdout + r.stderr)
            self.assertFalse(fx.lock_file.exists())

        # Case E: PyPI returned version mismatch against AF_TARGET_VERSION fails closed.
        cat_mismatch = build_default_pypi_catalog()
        cat_mismatch["radicale"]["versions"]["3.9.3"]["info"]["version"] = "3.9.9"
        with RadicaleFixture(cat_mismatch) as fx:
            r = fx.run_script("install", {"AF_TARGET_VERSION": "3.9.3"})
            self.assertNotEqual(r.returncode, 0)
            self.assertIn("does not match", r.stdout + r.stderr)
            self.assertFalse(fx.lock_file.exists())

    def test_pep440_downgrade_reinstall_pinning_and_password_rotation(self):
        with RadicaleFixture() as fx:
            # 1. Install pre-release 3.10.0rc1.
            r1 = fx.run_script("install", {"AF_TARGET_VERSION": "3.10.0rc1"})
            self.assertEqual(r1.returncode, 0, r1.stdout + r1.stderr)
            self.assertEqual((fx.install_dir / ".af-version").read_text(encoding="utf-8").strip(), "3.10.0rc1")

            # 2. Upgrade 3.10.0rc1 -> 3.10.0 WITHOUT AF_ALLOW_DOWNGRADE must SUCCEED under PEP 440!
            #    (dpkg --compare-versions would wrongly reject this as a downgrade.)
            r2 = fx.run_script("install", {"AF_PACKAGE_ACTION": "update", "AF_TARGET_VERSION": "3.10.0"})
            self.assertEqual(r2.returncode, 0, r2.stdout + r2.stderr)
            self.assertEqual((fx.install_dir / ".af-version").read_text(encoding="utf-8").strip(), "3.10.0")

            # 3. Actual PEP 440 downgrade 3.10.0 -> 3.10.0rc1 WITHOUT AF_ALLOW_DOWNGRADE is REJECTED.
            r3 = fx.run_script("install", {"AF_PACKAGE_ACTION": "update", "AF_TARGET_VERSION": "3.10.0rc1"})
            self.assertNotEqual(r3.returncode, 0)
            self.assertEqual((fx.install_dir / ".af-version").read_text(encoding="utf-8").strip(), "3.10.0")

            # 4. Explicit downgrade with AF_ALLOW_DOWNGRADE=1 to 3.9.2 succeeds.
            r4 = fx.run_script(
                "install",
                {"AF_PACKAGE_ACTION": "update", "AF_TARGET_VERSION": "3.9.2", "AF_ALLOW_DOWNGRADE": "1"},
            )
            self.assertEqual(r4.returncode, 0, r4.stdout + r4.stderr)
            self.assertEqual((fx.install_dir / ".af-version").read_text(encoding="utf-8").strip(), "3.9.2")

            # 5. Reinstall WITHOUT AF_TARGET_VERSION reinstalls currently installed 3.9.2 (does NOT upgrade to 3.9.3).
            orig_users = fx.users_file.read_text(encoding="utf-8")
            alice_line = "alice:$2b$12$aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\n"
            fx.users_file.write_text(orig_users + alice_line, encoding="utf-8")
            orig_admin = next(l for l in orig_users.splitlines() if l.startswith("admin:"))

            r5 = fx.run_script(
                "install",
                {"AF_PACKAGE_ACTION": "reinstall", "AF_KEEP_EXISTING_SECRETS": "0", "AF_FORCE_PASSWORD_ROTATION": "1"},
            )
            self.assertEqual(r5.returncode, 0, r5.stdout + r5.stderr)
            self.assertEqual((fx.install_dir / ".af-version").read_text(encoding="utf-8").strip(), "3.9.2")
            # AF_FORCE_PASSWORD_ROTATION=1 rotated admin, kept alice, and wrote 0600 receipt.
            rotated_users = fx.users_file.read_text(encoding="utf-8")
            new_admin = next(l for l in rotated_users.splitlines() if l.startswith("admin:"))
            self.assertNotEqual(new_admin, orig_admin)
            self.assertIn(alice_line.strip(), rotated_users)
            self.assertTrue(fx.creds_receipt.is_file())
            self.assertEqual(stat.S_IMODE(fx.creds_receipt.stat().st_mode), 0o600)

    def test_distro_radicale_package_conflict_fails_closed(self):
        with RadicaleFixture() as fx:
            r = fx.run_script("install", {"AF_MOCK_DISTRO_RADICALE_STATUS": "install ok installed"})
            self.assertNotEqual(r.returncode, 0)
            self.assertIn("distro", (r.stdout + r.stderr).lower())
            self.assertEqual([c for c in fx.commands() if c["cmd"] == "apt-get"], [])
            self.assertFalse(fx.install_dir.exists())
            self.assertFalse(fx.lock_file.exists())

    def test_python_310_selects_bcrypt_500_compat_pin(self):
        with RadicaleFixture() as fx:
            res = fx.run_script("install", {"AF_MOCK_PYTHON_VERSION": "3.10.12"})
            self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
            req_text = (fx.root / "last-requirements.txt").read_text(encoding="utf-8")
            self.assertIn("bcrypt==5.0.0", req_text)
            self.assertNotIn("bcrypt==5.1.0", req_text)

    def test_unknown_dep_missing_hash_and_pip_hash_mismatch_fail_closed(self):
        # Case A: unknown direct dependency on update never stops or mutates existing install.
        catalog = build_default_pypi_catalog()
        with RadicaleFixture(catalog) as fx:
            r1 = fx.run_script("install", {"AF_TARGET_VERSION": "3.9.2"})
            self.assertEqual(r1.returncode, 0, r1.stdout + r1.stderr)
            (fx.root / "commands.jsonl").unlink()

            catalog["radicale"]["versions"]["3.9.4"]["info"]["requires_dist"].append("rogue-unpinned-dep>=1.0")
            fx.set_pypi_catalog(catalog)
            r2 = fx.run_script("install", {"AF_PACKAGE_ACTION": "update", "AF_TARGET_VERSION": "3.9.4"})
            self.assertNotEqual(r2.returncode, 0)
            self.assertIn("rogue-unpinned-dep", r2.stdout + r2.stderr)
            self.assertEqual((fx.install_dir / ".af-version").read_text(encoding="utf-8").strip(), "3.9.2")
            self.assertEqual([c for c in fx.commands() if c["cmd"] == "systemctl" and c["args"][:1] == ["stop"]], [])

            # Case B: pip hash mismatch on update never stops or mutates existing install.
            r3 = fx.run_script(
                "install",
                {"AF_PACKAGE_ACTION": "update", "AF_TARGET_VERSION": "3.9.3", "AF_FAIL_PIP_HASH": "1"},
            )
            self.assertNotEqual(r3.returncode, 0)
            self.assertEqual((fx.install_dir / ".af-version").read_text(encoding="utf-8").strip(), "3.9.2")
            self.assertEqual([c for c in fx.commands() if c["cmd"] == "systemctl" and c["args"][:1] == ["stop"]], [])
            self.assertFalse(list((fx.root / "opt").glob(".af-radicale-build.*")))

        # Case C: missing wheel SHA-256 digest in PyPI JSON fails closed.
        cat_no_sha = build_default_pypi_catalog()
        cat_no_sha["defusedxml"]["versions"]["0.7.1"]["urls"][0]["digests"]["sha256"] = ""
        with RadicaleFixture(cat_no_sha) as fx:
            r = fx.run_script("install")
            self.assertNotEqual(r.returncode, 0)
            self.assertIn("SHA-256", r.stdout + r.stderr)
            self.assertFalse(fx.lock_file.exists())

    def test_start_failure_readiness_rollback_and_incomplete_rollback_receipt(self):
        # Case A: fresh install readiness failure rolls back cleanly without writing lock
        # AND removes dirs/files/user created by THIS failed fresh install (opus-15 leftover).
        with RadicaleFixture() as fx:
            r = fx.run_script("install", {"AF_FAIL_READINESS": "1"})
            self.assertNotEqual(r.returncode, 0)
            self.assertFalse(fx.lock_file.exists())
            self.assertFalse(fx.install_dir.exists())
            self.assertFalse(fx.config_file.exists())
            self.assertFalse((fx.root / "etc/radicale").exists())
            self.assertFalse(fx.data_dir.exists())
            self.assertFalse(fx.collections_dir.exists())
            self.assertFalse(fx.unit_file.exists())
            self.assertFalse((fx.root / "enabled-af-radicale.service").exists())
            self.assertFalse((fx.root / "user-present").exists(), "Failed fresh install left radicale user behind")
            self.assertTrue((fx.root / "user-deleted").exists())

        # Case A2: install-after-retained-uninstall readiness failure preserves pre-existing
        # retained data/config/user (never deletes pre-existing operator data!).
        with RadicaleFixture() as fx:
            r_init = fx.run_script("install", {"AF_TARGET_VERSION": "3.9.2"})
            self.assertEqual(r_init.returncode, 0, r_init.stdout + r_init.stderr)
            cal_file = fx.collections_dir / "collection-root/admin/keep.ics"
            cal_file.parent.mkdir(parents=True, exist_ok=True)
            cal_file.write_text("BEGIN:VCALENDAR\nSUMMARY:Retained\nEND:VCALENDAR\n", encoding="utf-8")
            r_rm = fx.run_script("remove", {"DELETE_DATA": "false"})
            self.assertEqual(r_rm.returncode, 0, r_rm.stdout + r_rm.stderr)
            r_fail = fx.run_script("install", {"AF_FAIL_READINESS": "1"})
            self.assertNotEqual(r_fail.returncode, 0)
            self.assertTrue(cal_file.is_file(), "Retained data was deleted on failed reinstall!")
            self.assertTrue(fx.config_file.is_file(), "Retained config was deleted on failed reinstall!")
            self.assertTrue((fx.root / "user-present").exists(), "Retained user was deleted on failed reinstall!")

        # Case B: update fails on systemctl restart (AF_FAIL_SERVICE_START=1) ->
        # rolls back old venv contents (marker file!), config, users, unit; cleans backups.
        with RadicaleFixture() as fx:
            r1 = fx.run_script("install", {"AF_TARGET_VERSION": "3.9.2", "AF_APP_PORT": "8520"})
            self.assertEqual(r1.returncode, 0, r1.stdout + r1.stderr)
            venv_marker = fx.install_dir / ".venv/old-392-marker"
            venv_marker.write_text("previous-venv\n", encoding="utf-8")
            orig_cfg = fx.config_file.read_text(encoding="utf-8")
            orig_users = fx.users_file.read_text(encoding="utf-8")
            cal_file = fx.collections_dir / "collection-root/admin/personal.ics"
            cal_file.parent.mkdir(parents=True, exist_ok=True)
            cal_file.write_text("BEGIN:VCALENDAR\nSUMMARY:Untouched\nEND:VCALENDAR\n", encoding="utf-8")

            r2 = fx.run_script(
                "install",
                {
                    "AF_PACKAGE_ACTION": "update",
                    "AF_TARGET_VERSION": "3.9.4",
                    "AF_APP_PORT": "8699",
                    "AF_FAIL_SERVICE_START": "1",
                },
            )
            self.assertNotEqual(r2.returncode, 0)
            self.assertEqual((fx.install_dir / ".af-version").read_text(encoding="utf-8").strip(), "3.9.2")
            self.assertTrue(venv_marker.is_file(), "Old venv contents were not restored by rollback!")
            self.assertEqual(fx.config_file.read_text(encoding="utf-8"), orig_cfg)
            self.assertEqual(fx.users_file.read_text(encoding="utf-8"), orig_users)
            self.assertTrue((fx.root / "active-af-radicale.service").exists())
            self.assertEqual(cal_file.read_text(encoding="utf-8"), "BEGIN:VCALENDAR\nSUMMARY:Untouched\nEND:VCALENDAR\n")
            self.assertFalse(list((fx.root / "opt").glob("radicale.af-backup.*")))
            self.assertFalse(list((fx.root / "var/backups").glob("aetherflow-radicale.*")))

            # Case C: incomplete rollback (quiesce_services_for_rollback fails during readiness rollback) ->
            # emits af_write_failure_receipt (AF_DIAG_FAILURE on stderr), preserves backups, and does NOT restart.
            (fx.root / "commands.jsonl").unlink(missing_ok=True)
            r3 = fx.run_script(
                "install",
                {
                    "AF_PACKAGE_ACTION": "update",
                    "AF_TARGET_VERSION": "3.9.4",
                    "AF_FAIL_READINESS": "1",
                    "AF_FAIL_ROLLBACK_STOP": "1",
                },
            )
            self.assertNotEqual(r3.returncode, 0)
            combined = r3.stdout + r3.stderr
            self.assertIn("Rollback incomplete; recovery backup preserved", combined)
            # Both config backup (/var/backups) and same-fs app backup (/opt) must be preserved.
            self.assertTrue(list((fx.root / "var/backups").glob("aetherflow-radicale.*")))
            self.assertTrue(list((fx.root / "opt").glob("radicale.af-backup.*")))
            # Structured AF_DIAG_FAILURE receipt emitted on stderr with stage=rollback, category=incomplete_rollback.
            diag_lines = [line for line in r3.stderr.splitlines() if line.startswith("AF_DIAG_FAILURE=")]
            self.assertTrue(diag_lines, f"Missing AF_DIAG_FAILURE receipt on stderr:\n{r3.stderr}")
            diag = json.loads(diag_lines[-1].split("=", 1)[1])
            self.assertEqual(diag["stage"], "rollback")
            self.assertEqual(diag["category"], "incomplete_rollback")
            self.assertIn("recovery backup preserved", diag["summary"])
            # Service must NOT have been started during incomplete rollback.
            start_calls = [c for c in fx.commands() if c["cmd"] == "systemctl" and c["args"][:1] == ["start"]]
            self.assertEqual(start_calls, [], f"Incomplete rollback must not start service: {start_calls}")

    def test_retained_uninstall_reinstall_and_delete_data_purge(self):
        with RadicaleFixture() as fx:
            r1 = fx.run_script("install", {"AF_TARGET_VERSION": "3.9.3"})
            self.assertEqual(r1.returncode, 0, r1.stdout + r1.stderr)
            cal_file = fx.collections_dir / "collection-root/admin/contacts.vcf"
            cal_file.parent.mkdir(parents=True, exist_ok=True)
            cal_file.write_text("BEGIN:VCARD\nFN:Ada Lovelace\nEND:VCARD\n", encoding="utf-8")
            orig_users = fx.users_file.read_text(encoding="utf-8")

            # Retained uninstall (DELETE_DATA=false).
            r_rm = fx.run_script("remove", {"DELETE_DATA": "false"})
            self.assertEqual(r_rm.returncode, 0, r_rm.stdout + r_rm.stderr)
            self.assertFalse(fx.install_dir.exists())
            self.assertFalse(fx.unit_file.exists())
            self.assertFalse(fx.lock_file.exists())
            self.assertTrue(fx.retained_file.is_file())
            self.assertTrue(cal_file.is_file())
            self.assertTrue(fx.config_file.is_file())
            self.assertEqual(fx.users_file.read_text(encoding="utf-8"), orig_users)
            self.assertTrue((fx.root / "user-present").exists())

            # Reinstall after retained uninstall keeps calendars and users.
            r_re = fx.run_script("install", {"AF_TARGET_VERSION": "3.9.3"})
            self.assertEqual(r_re.returncode, 0, r_re.stdout + r_re.stderr)
            self.assertTrue(fx.lock_file.is_file())
            self.assertEqual(cal_file.read_text(encoding="utf-8"), "BEGIN:VCARD\nFN:Ada Lovelace\nEND:VCARD\n")
            self.assertEqual(fx.users_file.read_text(encoding="utf-8"), orig_users)

            # Explicit purge (DELETE_DATA=true) removes both /var/backups and /opt archive backups.
            stray_backup = fx.root / "var/backups/aetherflow-radicale.stale1"
            stray_backup.mkdir(parents=True, exist_ok=True)
            stray_app_backup = fx.root / "opt/radicale.af-backup.stale1"
            stray_app_backup.mkdir(parents=True, exist_ok=True)
            (stray_app_backup / ".af-archive-owner").write_text("radicale\n", encoding="utf-8")

            r_purge = fx.run_script("remove", {"DELETE_DATA": "true"})
            self.assertEqual(r_purge.returncode, 0, r_purge.stdout + r_purge.stderr)
            self.assertFalse(fx.install_dir.exists())
            self.assertFalse(fx.data_dir.exists())
            self.assertFalse((fx.root / "etc/radicale").exists())
            self.assertFalse(fx.lock_file.exists())
            self.assertFalse(fx.retained_file.exists())
            self.assertFalse(stray_backup.exists())
            self.assertFalse(stray_app_backup.exists())
            self.assertFalse((fx.root / "user-present").exists())
            self.assertEqual((fx.root / "user-deleted").read_text(encoding="utf-8").strip(), "radicale")

    def test_embedded_python_snippets_compile_and_py39_compat(self):
        """N3: compile all embedded Python snippets and verify Python 3.9 compatibility."""
        scripts = [
            ROOT / "packages/package/install/installpackage-radicale",
            ROOT / "packages/package/remove/removepackage-radicale",
        ]
        heredoc_re = re.compile(
            r"<<'((?:PY[A-Z0-9_]*|VENV_PYEOF))'[^\n]*\n(.*?)\n\1(?:\n|$)",
            re.DOTALL,
        )
        type_names = {
            "None", "int", "str", "bytes", "bool", "float", "list", "dict",
            "tuple", "set", "object", "Path", "PurePath", "Optional", "Union",
        }

        def _is_type_expr(node: ast.AST) -> bool:
            if isinstance(node, ast.Constant) and node.value is None:
                return True
            if isinstance(node, ast.Name) and node.id in type_names:
                return True
            if isinstance(node, ast.Attribute) and node.attr in type_names:
                return True
            if isinstance(node, ast.Subscript):
                return True
            if isinstance(node, ast.BinOp) and isinstance(node.op, ast.BitOr):
                return _is_type_expr(node.left) or _is_type_expr(node.right)
            return False

        def _has_future_annotations(tree: ast.Module) -> bool:
            for stmt in tree.body:
                if isinstance(stmt, ast.ImportFrom) and stmt.module == "__future__":
                    if any(alias.name == "annotations" for alias in stmt.names):
                        return True
            return False

        def _collect_annotation_nodes(tree: ast.AST) -> set[int]:
            ann_ids: set[int] = set()
            for node in ast.walk(tree):
                if isinstance(node, (ast.FunctionDef, ast.AsyncFunctionDef)):
                    if node.returns is not None:
                        for sub in ast.walk(node.returns):
                            ann_ids.add(id(sub))
                    for arg in (*node.args.posonlyargs, *node.args.args, *node.args.kwonlyargs):
                        if arg.annotation is not None:
                            for sub in ast.walk(arg.annotation):
                                ann_ids.add(id(sub))
                    for arg in (node.args.vararg, node.args.kwarg):
                        if arg is not None and arg.annotation is not None:
                            for sub in ast.walk(arg.annotation):
                                ann_ids.add(id(sub))
                elif isinstance(node, ast.AnnAssign) and node.annotation is not None:
                    for sub in ast.walk(node.annotation):
                        ann_ids.add(id(sub))
            return ann_ids

        total_snippets = 0
        for script_path in scripts:
            text = script_path.read_text(encoding="utf-8")
            snippets: list[tuple[str, str]] = [
                (m.group(1), m.group(2)) for m in heredoc_re.finditer(text)
            ]
            # Also extract BCRYPT_HASH_PY single-quoted inline Python if present.
            m_bcrypt = re.search(r"BCRYPT_HASH_PY='(.*?)'", text, re.DOTALL)
            if m_bcrypt:
                snippets.append(("BCRYPT_HASH_PY", m_bcrypt.group(1)))
            # Also extract inline `python3 -I -c '...'` and `... -I -c "..."` one-liners.
            for idx, m_one in enumerate(re.finditer(r"-I -c '([^']+)'", text)):
                snippets.append((f"inline_c_sq_{idx}", m_one.group(1)))
            for idx, m_one in enumerate(re.finditer(r'-I -c "([^"$]+)"', text)):
                snippets.append((f"inline_c_dq_{idx}", m_one.group(1)))

            # Also validate combined PYHOSTSLIB + PYHOSTPOLICY / PYCFG snippets as executed at runtime.
            heredoc_map = dict(snippets)
            if "PYHOSTSLIB" in heredoc_map and "PYHOSTPOLICY" in heredoc_map:
                snippets.append(("PYHOSTSLIB+PYHOSTPOLICY", heredoc_map["PYHOSTSLIB"] + "\n" + heredoc_map["PYHOSTPOLICY"]))
            if "PYHOSTSLIB" in heredoc_map and "PYCFG" in heredoc_map:
                snippets.append(("PYHOSTSLIB+PYCFG", heredoc_map["PYHOSTSLIB"] + "\n" + heredoc_map["PYCFG"]))

            self.assertGreater(len(snippets), 0, f"No Python snippets found in {script_path}")
            total_snippets += len(snippets)

            for label, code in snippets:
                fname = f"{script_path.name}:{label}"
                # feature_version=(3, 9) enforces Python 3.9 grammar (rejects match, except*, PEP 701 f-strings, etc.).
                tree = ast.parse(code, filename=fname, feature_version=(3, 9))
                compile(tree, fname, "exec")
                has_future = _has_future_annotations(tree)
                ann_ids = _collect_annotation_nodes(tree)
                for node in ast.walk(tree):
                    # Reject PEP 604 unions in isinstance/issubclass/except handlers regardless of type name.
                    if (
                        isinstance(node, ast.Call)
                        and isinstance(node.func, ast.Name)
                        and node.func.id in ("isinstance", "issubclass")
                        and len(node.args) >= 2
                        and isinstance(node.args[1], ast.BinOp)
                        and isinstance(node.args[1].op, ast.BitOr)
                    ):
                        self.fail(f"PEP 604 union in {node.func.id}() in {fname} (incompatible with Python 3.9)")
                    if (
                        isinstance(node, ast.ExceptHandler)
                        and isinstance(node.type, ast.BinOp)
                        and isinstance(node.type.op, ast.BitOr)
                    ):
                        self.fail(f"PEP 604 union in except handler in {fname} (incompatible with Python 3.9)")
                    # Reject PEP 604 unions outside annotations everywhere, AND inside annotations
                    # when `from __future__ import annotations` is absent.
                    if isinstance(node, ast.BinOp) and isinstance(node.op, ast.BitOr):
                        in_ann = id(node) in ann_ids
                        if in_ann and not has_future:
                            self.fail(
                                f"PEP 604 union in annotation without `from __future__ import annotations` in {fname}"
                            )
                        if not in_ann and (_is_type_expr(node.left) or _is_type_expr(node.right)):
                            self.fail(
                                f"PEP 604 union outside annotation in {fname} (incompatible with Python 3.9)"
                            )
        self.assertGreaterEqual(total_snippets, 20, f"Expected >= 20 Python snippets, saw {total_snippets}")

    def test_simulated_root_ownership_checks_and_etc_file_symlink_hardlink_rejection(self):
        """N5: exercise root-only fchown/uid checks via simulated root and test symlink/hardlink rejection."""
        # 1. Happy-path install under simulated root: verify all fchown calls match expected uid/gid.
        with RadicaleFixture() as fx:
            r = fx.run_script("install", {"AF_TEST_SIMULATE_ROOT": "1"})
            self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
            fchown_map: dict[str, tuple[int, int]] = {}
            for entry in fx.fchowns():
                fchown_map[entry["path"]] = (entry["uid"], entry["gid"])
            self.assertEqual(fchown_map.get(str(fx.pkg_lock_dir)), (0, 0), fchown_map)
            self.assertEqual(fchown_map.get(str(fx.pkg_lock_file)), (0, 0), fchown_map)
            self.assertEqual(fchown_map.get(str(fx.root / "etc/radicale")), (0, 999), fchown_map)
            self.assertEqual(fchown_map.get(str(fx.data_dir)), (999, 999), fchown_map)
            self.assertEqual(fchown_map.get(str(fx.collections_dir)), (999, 999), fchown_map)
            self.assertEqual(fchown_map.get(str(fx.config_file)), (0, 999), fchown_map)
            self.assertEqual(fchown_map.get(str(fx.managed_marker)), (0, 0), fchown_map)
            self.assertEqual(fchown_map.get(str(fx.users_file)), (0, 999), fchown_map)
            self.assertEqual(fchown_map.get(str(fx.creds_receipt)), (0, 0), fchown_map)

            # 2. Simulated-root lock directory non-root owner refusal.
            fx.set_sim_owners({fx.pkg_lock_dir: (1000, 1000)})
            r_bad_ld = fx.run_script("install", {"AF_TEST_SIMULATE_ROOT": "1", "AF_PACKAGE_ACTION": "update"})
            self.assertNotEqual(r_bad_ld.returncode, 0)
            self.assertIn("non-root owned lock directory", r_bad_ld.stdout + r_bad_ld.stderr)

            # 3. Simulated-root existing lock file non-root owner refusal.
            fx.set_sim_owners({fx.pkg_lock_file: (1000, 1000)})
            r_bad_lf = fx.run_script("install", {"AF_TEST_SIMULATE_ROOT": "1", "AF_PACKAGE_ACTION": "update"})
            self.assertNotEqual(r_bad_lf.returncode, 0)
            self.assertIn("non-root owned lock file", r_bad_lf.stdout + r_bad_lf.stderr)

            # 4. Simulated-root PYDIRS unexpected owner uid refusal on /etc/radicale and collections.
            fx.set_sim_owners({fx.root / "etc/radicale": (999, 999)})
            r_bad_etc = fx.run_script("install", {"AF_TEST_SIMULATE_ROOT": "1", "AF_PACKAGE_ACTION": "update"})
            self.assertNotEqual(r_bad_etc.returncode, 0)
            self.assertIn("unexpected owner uid=999", r_bad_etc.stdout + r_bad_etc.stderr)

            fx.set_sim_owners({fx.collections_dir: (1000, 1000)})
            r_bad_col = fx.run_script("install", {"AF_TEST_SIMULATE_ROOT": "1", "AF_PACKAGE_ACTION": "update"})
            self.assertNotEqual(r_bad_col.returncode, 0)
            self.assertIn("unexpected owner uid=1000", r_bad_col.stdout + r_bad_col.stderr)

            # 5. Simulated-root PYDIRS accepts radicale-owned (uid=999) /var/lib/radicale/collections.
            fx.set_sim_owners({fx.data_dir: (999, 999), fx.collections_dir: (999, 999)})
            r_ok_col = fx.run_script("install", {"AF_TEST_SIMULATE_ROOT": "1", "AF_PACKAGE_ACTION": "update"})
            self.assertEqual(r_ok_col.returncode, 0, r_ok_col.stdout + r_ok_col.stderr)

            # 5b. Simulated-root rejects non-root-owned .af-managed ownership marker (R3-5).
            fx.set_sim_owners({fx.managed_marker: (999, 999)})
            r_bad_marker = fx.run_script("install", {"AF_TEST_SIMULATE_ROOT": "1", "AF_PACKAGE_ACTION": "update"})
            self.assertNotEqual(r_bad_marker.returncode, 0)
            self.assertIn("non-root owned ownership marker", r_bad_marker.stdout + r_bad_marker.stderr)

            # 5c. Simulated-root PYSTALECLEAN skips non-root-owned stale build dir (uid != 0).
            nonroot_build = fx.root / "opt/.af-radicale-build.nonroot1"
            nonroot_build.mkdir(mode=0o700)
            nonroot_build.chmod(0o700)
            fx.set_sim_owners({nonroot_build: (999, 999)})
            r_skip_nr = fx.run_script("install", {"AF_TEST_SIMULATE_ROOT": "1", "AF_PACKAGE_ACTION": "update"})
            self.assertEqual(r_skip_nr.returncode, 0, r_skip_nr.stdout + r_skip_nr.stderr)
            self.assertTrue(nonroot_build.is_dir(), "Non-root-owned stale build dir must not be deleted as root")

        # 5d. Simulated-root remover ignores non-root-owned .af-managed when no other AetherFlow receipt exists.
        with RadicaleFixture() as fx:
            fx.config_file.parent.mkdir(parents=True, exist_ok=True)
            fx.config_file.write_text("[server]\nhosts = 127.0.0.1:8520\n", encoding="utf-8")
            fx.managed_marker.write_text("radicale\n", encoding="utf-8")
            fx.collections_dir.mkdir(parents=True, exist_ok=True)
            foreign_cal = fx.collections_dir / "foreign.ics"
            foreign_cal.write_text("BEGIN:VCALENDAR\nEND:VCALENDAR\n", encoding="utf-8")
            fx.set_sim_owners({fx.managed_marker: (999, 999)})
            r_rm_nr = fx.run_script("remove", {"AF_TEST_SIMULATE_ROOT": "1", "DELETE_DATA": "true"})
            self.assertEqual(r_rm_nr.returncode, 0, r_rm_nr.stdout + r_rm_nr.stderr)
            self.assertTrue(fx.config_file.is_file(), "Remover purged config based on non-root .af-managed")
            self.assertTrue(foreign_cal.is_file(), "Remover purged collections based on non-root .af-managed")

        # 6. Hardlink and symlink rejection for every managed file under /etc/radicale, unit, and .af-version.
        with RadicaleFixture() as fx:
            r1 = fx.run_script("install", {"AF_TARGET_VERSION": "3.9.2"})
            self.assertEqual(r1.returncode, 0, r1.stdout + r1.stderr)
            decoy = fx.root / "decoy-target"
            decoy.write_text("decoy\n", encoding="utf-8")
            target_map = {
                "config": fx.config_file,
                "users": fx.users_file,
                "credentials.txt": fx.creds_receipt,
                ".af-managed": fx.managed_marker,
                "unit": fx.unit_file,
                "af-version": fx.install_dir / ".af-version",
            }
            for target_name, target in target_map.items():
                orig_bytes = target.read_bytes()
                orig_mode = stat.S_IMODE(target.stat().st_mode)
                for attack_kind in ("symlink", "hardlink"):
                    extra_link = fx.root / "extra-hardlink"
                    with self.subTest(target=target_name, attack=attack_kind):
                        try:
                            if attack_kind == "symlink":
                                target.unlink()
                                target.symlink_to(decoy)
                            else:
                                extra_link.unlink(missing_ok=True)
                                os.link(target, extra_link)
                            (fx.root / "commands.jsonl").unlink(missing_ok=True)
                            r2 = fx.run_script(
                                "install", {"AF_PACKAGE_ACTION": "update", "AF_TARGET_VERSION": "3.9.3"}
                            )
                            self.assertNotEqual(
                                r2.returncode, 0,
                                f"{attack_kind} on {target_name} MUST be refused!",
                            )
                            # Must fail before stopping the service.
                            self.assertEqual(
                                [c for c in fx.commands() if c["cmd"] == "systemctl" and c["args"][:1] == ["stop"]],
                                [],
                            )
                        finally:
                            extra_link.unlink(missing_ok=True)
                            if target.is_symlink():
                                target.unlink()
                            target.write_bytes(orig_bytes)
                            target.chmod(orig_mode)

    def test_proxy_env_passthrough_to_pip_without_secret_leaks(self):
        """N7 + R3-1: proxy vars reach pip ONLY via scrubbed pipe (never on any process argv, including env)."""
        proxy_secret = "Pr0xy-S3cret$1;keep"
        proxy_url = f"http://svc-user:{proxy_secret}@proxy.internal:3128"
        proxy_vars = {
            "http_proxy": proxy_url,
            "https_proxy": proxy_url,
            "no_proxy": "127.0.0.1,localhost",
            "HTTP_PROXY": proxy_url,
            "HTTPS_PROXY": proxy_url,
            "NO_PROXY": "127.0.0.1,localhost",
        }
        with RadicaleFixture() as fx:
            r = fx.run_script(
                "install",
                {**proxy_vars, "AF_PASS": "Proxy-Test-Secret-DoNotLeak", "MASTER_PASS": "Master-Secret"},
            )
            self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
            cmds = fx.commands()

            # Ensure our env shim actually recorded env invocations.
            env_calls = [c for c in cmds if c["cmd"] == "env"]
            self.assertTrue(len(env_calls) >= 3, env_calls)

            # R3-1: NO proxy credential, proxy URL, or *_proxy= assignment may appear in ANY recorded argv.
            for c in cmds:
                joined_args = " ".join(c["args"])
                self.assertNotIn(proxy_secret, joined_args, f"Proxy credential leaked into argv of {c}")
                self.assertNotIn("svc-user", joined_args, f"Proxy username leaked into argv of {c}")
                self.assertNotIn("proxy.internal", joined_args, f"Proxy host leaked into argv of {c}")
                for arg in c["args"]:
                    self.assertFalse(
                        re.match(r"^(?:http|https|no)_proxy=", arg, re.IGNORECASE),
                        f"Proxy assignment passed on argv of {c['cmd']}: {arg!r}",
                    )
                self.assertEqual(c["leaked_secrets"], [], f"Secret env leaked into {c}")

            # Proxies must be passed ONLY to the pip download/install step (never to venv, metadata probe, or bcrypt).
            py_calls = [c for c in cmds if c["cmd"] in ("python3", "python")]
            pip_calls = [c for c in py_calls if "-m" in c["args"] and "pip" in c["args"]]
            self.assertEqual(len(pip_calls), 1, pip_calls)
            self.assertEqual(pip_calls[0]["proxy_env"], proxy_vars)
            self.assertEqual(pip_calls[0]["leaked_secrets"], [])
            self.assertFalse(pip_calls[0]["fd9_open"])

            venv_calls = [c for c in py_calls if "-m" in c["args"] and "venv" in c["args"]]
            self.assertEqual(len(venv_calls), 1, venv_calls)
            self.assertEqual(venv_calls[0]["proxy_env"], {}, f"Proxies must not be passed to venv: {venv_calls[0]}")

            meta_calls = [c for c in py_calls if any("importlib.metadata" in a for a in c["args"])]
            self.assertEqual(len(meta_calls), 1, meta_calls)
            self.assertEqual(meta_calls[0]["proxy_env"], {}, f"Proxies must not be passed to version probe: {meta_calls[0]}")

            bcrypt_calls = [c for c in py_calls if any("import sys, bcrypt" in a for a in c["args"])]
            self.assertEqual(len(bcrypt_calls), 1, bcrypt_calls)
            self.assertEqual(bcrypt_calls[0]["proxy_env"], {}, f"Proxies must not be passed to bcrypt: {bcrypt_calls[0]}")

            # Also verify no proxy credentials leaked into installer stdout/stderr/logfile.
            log_text = (fx.root / "var/log/aetherflow/install-radicale.log").read_text(encoding="utf-8")
            self.assertNotIn(proxy_secret, r.stdout + r.stderr + log_text)

    def test_cr_only_crlf_bom_and_nel_config_consistency(self):
        """R3-2: preflight and post-stop parse CR-only, CRLF+BOM, NEL, and empty configs identically."""
        with RadicaleFixture() as fx:
            r1 = fx.run_script("install", {"AF_TARGET_VERSION": "3.9.2", "AF_APP_PORT": "8520"})
            self.assertEqual(r1.returncode, 0, r1.stdout + r1.stderr)

            # 1. Classic-Mac CR-only (\r) line endings: preflight and post-stop both accept & rewrite cleanly.
            cr_cfg = (
                f"[server]\r"
                f"hosts = 127.0.0.1:8520\r"
                f"max_connections = 17\r"
                f"[auth]\r"
                f"type = htpasswd\r"
                f"htpasswd_filename = {fx.users_file}\r"
                f"htpasswd_encryption = bcrypt\r"
            )
            fx.config_file.write_bytes(cr_cfg.encode("utf-8"))
            r_cr = fx.run_script("install", {"AF_PACKAGE_ACTION": "update", "AF_TARGET_VERSION": "3.9.3", "AF_APP_PORT": "8525"})
            self.assertEqual(r_cr.returncode, 0, r_cr.stdout + r_cr.stderr)
            self.assertEqual((fx.install_dir / ".af-version").read_text(encoding="utf-8").strip(), "3.9.3")
            p_cr = configparser.RawConfigParser()
            with fx.config_file.open("r", encoding="utf-8-sig") as fh:
                p_cr.read_file(fh)
            self.assertEqual(p_cr.get("server", "hosts"), "127.0.0.1:8525")
            self.assertEqual(p_cr.get("server", "max_connections"), "17")

            # 2. UTF-8 BOM + CRLF (\r\n) with extra loopback listener.
            bom_crlf = (
                "\ufeff[server]\r\n"
                "hosts = 127.0.0.1:8525, [::1]:8525\r\n"
                "max_connections = 19\r\n"
                "[auth]\r\n"
                "type = htpasswd\r\n"
                f"htpasswd_filename = {fx.users_file}\r\n"
                "htpasswd_encryption = bcrypt\r\n"
            )
            fx.config_file.write_bytes(bom_crlf.encode("utf-8"))
            r_crlf = fx.run_script("install", {"AF_PACKAGE_ACTION": "update", "AF_TARGET_VERSION": "3.9.3", "AF_APP_PORT": "8526"})
            self.assertEqual(r_crlf.returncode, 0, r_crlf.stdout + r_crlf.stderr)
            p_crlf = configparser.RawConfigParser()
            with fx.config_file.open("r", encoding="utf-8-sig") as fh:
                p_crlf.read_file(fh)
            self.assertEqual(p_crlf.get("server", "hosts"), "127.0.0.1:8526, [::1]:8526")
            self.assertEqual(p_crlf.get("server", "max_connections"), "19")

            # 3. NEL (U+0085) inside a comment line: neither preflight nor post-stop splits on NEL,
            #    matching Radicale's open(..., encoding="utf-8-sig") + RawConfigParser behavior.
            nel_comment_cfg = (
                "[server]\n"
                "# note\u0085hosts = 0.0.0.0:1\n"
                "hosts = 127.0.0.1:8526\n"
                "[auth]\n"
                "type = htpasswd\n"
                f"htpasswd_filename = {fx.users_file}\n"
                "htpasswd_encryption = bcrypt\n"
            )
            fx.config_file.write_bytes(nel_comment_cfg.encode("utf-8"))
            r_nel_ok = fx.run_script("install", {"AF_PACKAGE_ACTION": "update", "AF_TARGET_VERSION": "3.9.4", "AF_APP_PORT": "8527"})
            self.assertEqual(r_nel_ok.returncode, 0, r_nel_ok.stdout + r_nel_ok.stderr)
            self.assertIn("# note\u0085hosts = 0.0.0.0:1\n", fx.config_file.read_text(encoding="utf-8"))
            p_nel = configparser.RawConfigParser()
            with fx.config_file.open("r", encoding="utf-8-sig") as fh:
                p_nel.read_file(fh)
            self.assertEqual(p_nel.get("server", "hosts"), "127.0.0.1:8527")

            # 4. NEL (U+0085) used as a line separator inside [server] hosts: not a real newline for
            #    Radicale's parser, so preflight MUST refuse it consistently BEFORE stopping the service.
            nel_bad_cfg = (
                "[server]\n"
                "hosts = 127.0.0.1:8527\u0085max_connections = 9\n"
            )
            fx.config_file.write_bytes(nel_bad_cfg.encode("utf-8"))
            (fx.root / "commands.jsonl").unlink(missing_ok=True)
            r_nel_bad = fx.run_script("install", {"AF_PACKAGE_ACTION": "update", "AF_TARGET_VERSION": "3.9.4"})
            self.assertNotEqual(r_nel_bad.returncode, 0, "NEL-delimited hosts line must be refused")
            self.assertEqual(
                [c for c in fx.commands() if c["cmd"] == "systemctl" and c["args"][:1] == ["stop"]],
                [],
                "NEL refusal must happen before stopping the service",
            )

        # 5. BOM-only / whitespace-only foreign config treated consistently as config_existed=False (R3-5).
        with RadicaleFixture() as fx:
            fx.config_file.parent.mkdir(parents=True, exist_ok=True)
            fx.config_file.write_bytes(b"\xef\xbb\xbf   \r\n")
            r_empty = fx.run_script("install")
            self.assertEqual(r_empty.returncode, 0, r_empty.stdout + r_empty.stderr)
            self.assertIn("hosts = 127.0.0.1:8520", fx.config_file.read_text(encoding="utf-8"))

    def test_stale_opt_cleanup_failure_best_effort_in_installer_and_remover(self):
        """R3-3: stale /opt cleanup failure warns and never aborts committed install or leaves remover lock."""
        with RadicaleFixture() as fx:
            opt = fx.root / "opt"
            opt.mkdir(parents=True, exist_ok=True)

            # 1. Post-commit cleanup failure in installer -> exit 0 with warning, committed state intact,
            #    and other removable stale directories are still cleaned.
            stuck_backup = opt / "radicale.af-backup.stuck1"
            stuck_ro = stuck_backup / "ro"
            stuck_ro.mkdir(parents=True)
            (stuck_backup / ".af-archive-owner").write_text("radicale\n", encoding="utf-8")
            (stuck_ro / "locked").write_text("cannot-unlink\n", encoding="utf-8")
            stuck_ro.chmod(0o500)

            ok_backup = opt / "radicale.af-backup.ok1"
            ok_backup.mkdir(mode=0o700)
            (ok_backup / ".af-archive-owner").write_text("radicale\n", encoding="utf-8")

            try:
                r_inst = fx.run_script("install")
                self.assertEqual(r_inst.returncode, 0, r_inst.stdout + r_inst.stderr)
                combined_inst = (
                    r_inst.stdout
                    + r_inst.stderr
                    + (fx.root / "var/log/aetherflow/install-radicale.log").read_text(encoding="utf-8")
                )
                self.assertIn("Could not remove one or more stale Radicale", combined_inst)
                self.assertEqual((fx.install_dir / ".af-version").read_text(encoding="utf-8").strip(), "3.9.3")
                self.assertTrue(fx.lock_file.is_file())
                self.assertTrue((fx.root / "active-af-radicale.service").exists())
                self.assertFalse(ok_backup.exists(), "Removable stale backup dir should still be cleaned")
            finally:
                if stuck_ro.exists():
                    stuck_ro.chmod(0o700)

            # 2. Stale cleanup failure in remover -> exit 0 with warning, unit + /opt/radicale removed,
            #    /install/.radicale.lock REMOVED, .radicale.retained written, and other stale dir cleaned.
            stuck_backup2 = opt / "radicale.af-backup.stuck2"
            stuck_ro2 = stuck_backup2 / "ro"
            stuck_ro2.mkdir(parents=True)
            (stuck_backup2 / ".af-archive-owner").write_text("radicale\n", encoding="utf-8")
            (stuck_ro2 / "locked").write_text("cannot-unlink\n", encoding="utf-8")
            stuck_ro2.chmod(0o500)

            ok_build2 = opt / ".af-radicale-build.ok2"
            ok_build2.mkdir(mode=0o700)
            ok_build2.chmod(0o700)

            try:
                r_rm = fx.run_script("remove", {"DELETE_DATA": "false"})
                self.assertEqual(r_rm.returncode, 0, r_rm.stdout + r_rm.stderr)
                combined_rm = (
                    r_rm.stdout
                    + r_rm.stderr
                    + (fx.root / "var/log/aetherflow/remove-radicale.log").read_text(encoding="utf-8")
                )
                self.assertIn("Could not remove one or more stale Radicale", combined_rm)
                self.assertFalse(fx.unit_file.exists())
                self.assertFalse(fx.install_dir.exists())
                self.assertFalse(fx.lock_file.exists(), "Remover left /install/.radicale.lock behind!")
                self.assertTrue(fx.retained_file.is_file(), "Remover failed to write .radicale.retained")
                self.assertFalse(ok_build2.exists(), "Removable stale build dir should still be cleaned")
            finally:
                if stuck_ro2.exists():
                    stuck_ro2.chmod(0o700)

    def test_foreign_config_adoption_storage_folder_validation(self):
        """R3-4: AF_ADOPT_EXISTING_CONFIG=1 refuses [storage] filesystem_folder outside /var/lib/radicale."""
        with RadicaleFixture() as fx:
            fx.config_file.parent.mkdir(parents=True, exist_ok=True)
            outside_target = fx.root / "srv/radicale/collections"
            outside_target.mkdir(parents=True, exist_ok=True)
            fx.data_dir.mkdir(parents=True, exist_ok=True)
            symlink_escape = fx.data_dir / "linked-collections"
            symlink_escape.symlink_to(outside_target)

            bad_folders = (
                "/srv/radicale/collections",
                f"{fx.root}/var/lib/radicale2/collections",
                "../outside-collections",
                "~/../outside-collections",
                "~otheruser/collections",
                str(symlink_escape),
            )
            for folder in bad_folders:
                with self.subTest(filesystem_folder=folder):
                    fx.config_file.write_text(
                        f"[server]\nhosts = 127.0.0.1:8520\n\n[storage]\nfilesystem_folder = {folder}\n",
                        encoding="utf-8",
                    )
                    (fx.root / "commands.jsonl").unlink(missing_ok=True)
                    r_bad = fx.run_script("install", {"AF_ADOPT_EXISTING_CONFIG": "1"})
                    self.assertNotEqual(r_bad.returncode, 0, f"Should refuse adopted filesystem_folder={folder!r}")
                    self.assertIn("filesystem_folder", r_bad.stdout + r_bad.stderr)
                    self.assertEqual([c for c in fx.commands() if c["cmd"] == "apt-get"], [])
                    self.assertFalse(fx.managed_marker.exists())

            symlink_escape.unlink()

            # Valid [storage] filesystem_folder inside /var/lib/radicale is accepted on adoption,
            # and a later DELETE_DATA=true purge removes both adopted config and collections.
            fx.collections_dir.mkdir(parents=True, exist_ok=True)
            adopted_cal = fx.collections_dir / "collection-root/admin/adopted.ics"
            adopted_cal.parent.mkdir(parents=True, exist_ok=True)
            adopted_cal.write_text("BEGIN:VCALENDAR\nSUMMARY:Adopted\nEND:VCALENDAR\n", encoding="utf-8")
            fx.config_file.write_text(
                f"[server]\nhosts = 127.0.0.1:8520\n\n[storage]\nfilesystem_folder = {fx.collections_dir}\n",
                encoding="utf-8",
            )
            r_ok = fx.run_script("install", {"AF_ADOPT_EXISTING_CONFIG": "1"})
            self.assertEqual(r_ok.returncode, 0, r_ok.stdout + r_ok.stderr)
            self.assertTrue(fx.managed_marker.is_file())
            self.assertTrue(adopted_cal.is_file())

            r_purge = fx.run_script("remove", {"DELETE_DATA": "true"})
            self.assertEqual(r_purge.returncode, 0, r_purge.stdout + r_purge.stderr)
            self.assertFalse(fx.config_file.exists())
            self.assertFalse(adopted_cal.exists())
            self.assertFalse(fx.lock_file.exists())

    def test_distro_config_files_foreign_adoption_stale_cleanup_and_remover_distro_safety(self):
        """N10 + opus-8 leftover: distro config-files conflict, foreign config fail-closed + adoption, stale cleanup, remover distro safety."""
        # 1. Distro `deinstall ok config-files` state fails closed before apt-get.
        with RadicaleFixture() as fx:
            r = fx.run_script("install", {"AF_MOCK_DISTRO_RADICALE_STATUS": "deinstall ok config-files"})
            self.assertNotEqual(r.returncode, 0)
            self.assertIn("config-files", r.stdout + r.stderr)
            self.assertEqual([c for c in fx.commands() if c["cmd"] == "apt-get"], [])

        # 2. Foreign /etc/radicale/config (no AetherFlow marker) fails closed unless AF_ADOPT_EXISTING_CONFIG=1.
        with RadicaleFixture() as fx:
            fx.config_file.parent.mkdir(parents=True, exist_ok=True)
            fx.config_file.write_text(
                "[server]\nhosts = 127.0.0.1:8520\n\n[auth]\ntype = denyall\n",
                encoding="utf-8",
            )
            r_deny = fx.run_script("install")
            self.assertNotEqual(r_deny.returncode, 0)
            self.assertIn("AF_ADOPT_EXISTING_CONFIG=1", r_deny.stdout + r_deny.stderr)
            self.assertEqual([c for c in fx.commands() if c["cmd"] == "apt-get"], [])

            # Explicit opt-in adopts the config, writes .af-managed, and skips misleading credentials.txt for denyall.
            r_adopt = fx.run_script("install", {"AF_ADOPT_EXISTING_CONFIG": "1"})
            self.assertEqual(r_adopt.returncode, 0, r_adopt.stdout + r_adopt.stderr)
            self.assertTrue(fx.managed_marker.is_file())
            self.assertEqual(fx.managed_marker.read_text(encoding="utf-8").strip(), "radicale")
            self.assertIn("type = denyall", fx.config_file.read_text(encoding="utf-8"))
            self.assertFalse(fx.creds_receipt.exists(), "Should not write misleading credentials.txt for non-htpasswd auth")

        # 3. Stale build/backup cleanup under lock (only ours by pattern & ownership) + foreign/symlink untouched.
        with RadicaleFixture() as fx:
            opt = fx.root / "opt"
            opt.mkdir(parents=True, exist_ok=True)
            stale_build = opt / ".af-radicale-build.killed1"
            stale_build.mkdir(mode=0o700)
            stale_build.chmod(0o700)
            stale_backup_ours = opt / "radicale.af-backup.old1"
            stale_backup_ours.mkdir(mode=0o700)
            (stale_backup_ours / ".af-archive-owner").write_text("radicale\n", encoding="utf-8")
            foreign_backup = opt / "radicale.af-backup.foreign1"
            foreign_backup.mkdir(mode=0o700)
            (foreign_backup / ".af-archive-owner").write_text("other-pkg\n", encoding="utf-8")
            unmarked_backup = opt / "radicale.af-backup.nomarker"
            unmarked_backup.mkdir(mode=0o700)
            symlink_target = fx.root / "do-not-delete"
            symlink_target.mkdir()
            (symlink_target / "precious").write_text("keep\n", encoding="utf-8")
            symlink_build = opt / ".af-radicale-build.sym1"
            symlink_build.symlink_to(symlink_target)

            r_inst = fx.run_script("install")
            self.assertEqual(r_inst.returncode, 0, r_inst.stdout + r_inst.stderr)
            # Stale build dir + owned backup dir cleaned; foreign, unmarked backup, and symlink untouched!
            self.assertFalse(stale_build.exists())
            self.assertFalse(stale_backup_ours.exists())
            self.assertTrue(foreign_backup.is_dir())
            self.assertTrue(unmarked_backup.is_dir())
            self.assertTrue(symlink_build.is_symlink())
            self.assertTrue((symlink_target / "precious").is_file())

            # Recreate stale build + owned backup dir and verify RETAINED uninstall cleans both too!
            stale_build2 = opt / ".af-radicale-build.killed2"
            stale_build2.mkdir(mode=0o700)
            stale_build2.chmod(0o700)
            stale_backup2 = opt / "radicale.af-backup.old2"
            stale_backup2.mkdir(mode=0o700)
            (stale_backup2 / ".af-archive-owner").write_text("radicale\n", encoding="utf-8")
            r_ret = fx.run_script("remove", {"DELETE_DATA": "false"})
            self.assertEqual(r_ret.returncode, 0, r_ret.stdout + r_ret.stderr)
            self.assertFalse(stale_build2.exists())
            self.assertFalse(stale_backup2.exists())
            self.assertTrue(foreign_backup.is_dir())

        # 4. Remover with DELETE_DATA=true MUST NOT purge /etc/radicale, /var/lib/radicale, or radicale user
        #    when distro `radicale` APT package is installed (or config-files).
        for distro_state in ("install ok installed", "deinstall ok config-files"):
            with self.subTest(distro_state=distro_state):
                with RadicaleFixture() as fx:
                    r_inst = fx.run_script("install")
                    self.assertEqual(r_inst.returncode, 0, r_inst.stdout + r_inst.stderr)
                    cal_file = fx.collections_dir / "collection-root/admin/distro.ics"
                    cal_file.parent.mkdir(parents=True, exist_ok=True)
                    cal_file.write_text("BEGIN:VCALENDAR\nEND:VCALENDAR\n", encoding="utf-8")

                    r_rm = fx.run_script(
                        "remove",
                        {"DELETE_DATA": "true", "AF_MOCK_DISTRO_RADICALE_STATUS": distro_state},
                    )
                    self.assertEqual(r_rm.returncode, 0, r_rm.stdout + r_rm.stderr)
                    # AetherFlow-owned unit, /opt/radicale, and lock ARE removed:
                    self.assertFalse(fx.install_dir.exists())
                    self.assertFalse(fx.unit_file.exists())
                    self.assertFalse(fx.lock_file.exists())
                    # Distro-shared /etc/radicale, /var/lib/radicale, and radicale user are PRESERVED:
                    self.assertTrue(fx.config_file.is_file())
                    self.assertTrue(cal_file.is_file())
                    self.assertTrue((fx.root / "user-present").exists())
                    self.assertFalse((fx.root / "user-deleted").exists())

class RadicaleCatalogLifecycleContract(unittest.TestCase):
    """Shared catalog lifecycle contract (install, update, reinstall, remove, retained reinstall, purge)."""

    def test_catalog_lifecycle_contract(self):
        import test_marketplace_catalog_lifecycle_matrix as matrix

        matrix.CatalogLifecycleMatrix.assert_catalog_package_lifecycle(self, "radicale")

    def verify_active_state(self, *args, **kwargs):
        import test_marketplace_catalog_lifecycle_matrix as matrix

        return matrix.CatalogLifecycleMatrix.verify_active_state(self, *args, **kwargs)

    def verify_version_receipts_removed(self, *args, **kwargs):
        import test_marketplace_catalog_lifecycle_matrix as matrix

        return matrix.CatalogLifecycleMatrix.verify_version_receipts_removed(self, *args, **kwargs)


if __name__ == "__main__":
    unittest.main(verbosity=2)
