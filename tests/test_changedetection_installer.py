#!/usr/bin/env python3
"""Isolated mocked lifecycle, PyPI hash-lock, throwaway-user sdist build, static dependency-graph & wheel validation, root-side PBKDF2 seeding, retention, listener ownership, and rollback tests for changedetection.io."""
import base64
import gzip
import hashlib
import hmac
import io
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tarfile
import tempfile
import unittest
import zipfile

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "tests"))
from installer_test_helpers import replace_paths_once, stage_common_sh_into  # noqa: E402


def verify_pbkdf2_password(stored_b64: str, plaintext: str) -> bool:
    raw = base64.b64decode(stored_b64)
    if len(raw) != 64:
        return False
    salt = raw[:32]
    derived = hashlib.pbkdf2_hmac("sha256", plaintext.encode("utf-8"), salt, 100000)
    return hmac.compare_digest(salt + derived, raw)


def make_wheel_bytes(name: str, version: str, requires_dist=None) -> bytes:
    dist_norm = re.sub(r"[-_.]+", "_", name).lower()
    dist_info = f"{dist_norm}-{version}.dist-info"
    meta_lines = [
        "Metadata-Version: 2.1",
        f"Name: {name}",
        f"Version: {version}",
    ]
    for req in requires_dist or []:
        meta_lines.append(f"Requires-Dist: {req}")
    meta_bytes = ("\n".join(meta_lines) + "\n").encode("utf-8")

    buf = io.BytesIO()
    with zipfile.ZipFile(buf, "w", compression=zipfile.ZIP_DEFLATED) as zf:
        for rel, payload in (
            (f"{dist_norm}/__init__.py", f'__version__ = "{version}"\n'.encode("utf-8")),
            (f"{dist_info}/METADATA", meta_bytes),
            (f"{dist_info}/WHEEL", b"Wheel-Version: 1.0\nGenerator: mock\nRoot-Is-Purelib: true\nTag: py3-none-any\n"),
            (f"{dist_info}/RECORD", b""),
        ):
            zi = zipfile.ZipInfo(rel, date_time=(2024, 1, 1, 0, 0, 0))
            zi.compress_type = zipfile.ZIP_DEFLATED
            zf.writestr(zi, payload)
    return buf.getvalue()


def make_sdist_bytes(name: str, version: str) -> bytes:
    top = f"{name}-{version}"
    buf = io.BytesIO()
    with gzip.GzipFile(filename="", mode="wb", fileobj=buf, mtime=0) as gz:
        with tarfile.open(fileobj=gz, mode="w") as tf:
            def add_bytes(rel_path: str, payload: bytes):
                ti = tarfile.TarInfo(name=f"{top}/{rel_path}")
                ti.size = len(payload)
                ti.mode = 0o644
                ti.mtime = 1700000000
                tf.addfile(ti, io.BytesIO(payload))

            pkg_info = f"Metadata-Version: 2.1\nName: {name}\nVersion: {version}\n".encode("utf-8")
            add_bytes("PKG-INFO", pkg_info)
            add_bytes("setup.py", f"from setuptools import setup\nsetup(name={name!r}, version={version!r})\n".encode("utf-8"))
            if name == "feedgen":
                add_bytes("feedgen.egg-info/PKG-INFO", pkg_info)
                add_bytes("feedgen.egg-info/requires.txt", b"werkzeug\n")
                add_bytes("feedgen/__init__.py", b"__version__ = '1.0.0'\n")
                add_bytes("feedgen/feed.py", b"class FeedGenerator:\n    pass\n")
            elif name == "jstyleson":
                add_bytes("jstyleson.egg-info/PKG-INFO", pkg_info)
                add_bytes("jstyleson.py", b"def loads(s):\n    return s\n")
            else:
                add_bytes(f"{name}.py", b"VALUE = 1\n")
    return buf.getvalue()


def make_catalog(
    version="0.71.4",
    include_sdist=True,
    include_jstyleson=False,
    include_rogue_sdist=False,
    include_extra_pkg=False,
    include_win32_pkg=False,
    include_dev_extra_pkg=False,
    include_flask_async_extra=False,
):
    cdio_reqs = [
        "flask[async]>=3.1" if include_flask_async_extra else "flask>=3.1",
        "werkzeug==3.1.9",
        'win32-only>=1.0; sys_platform == "win32"',
        'dev-only>=1.0; extra == "dev"',
    ]
    if include_sdist:
        cdio_reqs.append("feedgen~=1.0")
    if include_jstyleson:
        cdio_reqs.append("jstyleson>=0.0.2")
    if include_rogue_sdist:
        cdio_reqs.append("roguepkg>=0.1.0")

    def wheel_entry(pkg_name, pkg_ver, reqs=None, extra_fields=None):
        dist = re.sub(r"[-_.]+", "_", pkg_name).lower()
        fname = f"{dist}-{pkg_ver}-py3-none-any.whl"
        raw = make_wheel_bytes(pkg_name, pkg_ver, reqs)
        entry = {
            "filename": fname,
            "url": f"https://files.pythonhosted.org/packages/aa/bb/{fname}",
            "sha256": hashlib.sha256(raw).hexdigest(),
            "requires_dist": list(reqs or []),
            "kind": "whl",
        }
        if extra_fields:
            entry.update(extra_fields)
        return entry

    flask_reqs = ["werkzeug>=3.1", 'asgiref>=3.8; extra == "async"']
    cat = {
        f"changedetection.io=={version}": wheel_entry(
            "changedetection.io",
            version,
            cdio_reqs,
            {"requires_python": ">=3.11"},
        ),
        "flask==3.1.0": wheel_entry("flask", "3.1.0", flask_reqs),
        "werkzeug==3.1.9": wheel_entry("werkzeug", "3.1.9", []),
    }
    if include_flask_async_extra:
        cat["asgiref==3.8.1"] = wheel_entry("asgiref", "3.8.1", [])
    if include_sdist:
        fg_bytes = make_sdist_bytes("feedgen", "1.0.0")
        cat["feedgen==1.0.0"] = {
            "filename": "feedgen-1.0.0.tar.gz",
            "url": "https://files.pythonhosted.org/packages/6b/59/feedgen-1.0.0.tar.gz",
            "sha256": hashlib.sha256(fg_bytes).hexdigest(),
            "kind": "sdist",
        }
    if include_jstyleson:
        js_bytes = make_sdist_bytes("jstyleson", "0.0.2")
        cat["jstyleson==0.0.2"] = {
            "filename": "jstyleson-0.0.2.tar.gz",
            "url": "https://files.pythonhosted.org/packages/11/22/jstyleson-0.0.2.tar.gz",
            "sha256": hashlib.sha256(js_bytes).hexdigest(),
            "kind": "sdist",
        }
    if include_rogue_sdist:
        rg_bytes = make_sdist_bytes("roguepkg", "0.1.0")
        cat["roguepkg==0.1.0"] = {
            "filename": "roguepkg-0.1.0.tar.gz",
            "url": "https://files.pythonhosted.org/packages/99/88/roguepkg-0.1.0.tar.gz",
            "sha256": hashlib.sha256(rg_bytes).hexdigest(),
            "kind": "sdist",
        }
    if include_extra_pkg:
        cat["evil-extra==1.0.0"] = wheel_entry("evil-extra", "1.0.0", [])
    if include_win32_pkg:
        cat["win32-only==1.0.0"] = wheel_entry("win32-only", "1.0.0", [])
    if include_dev_extra_pkg:
        cat["dev-only==1.0.0"] = wheel_entry("dev-only", "1.0.0", [])
    return cat


BUILD_TOOLS_CATALOG = {
    "setuptools==84.2.1": {
        "filename": "setuptools-84.2.1-py3-none-any.whl",
        "url": "https://files.pythonhosted.org/packages/ee/11/setuptools-84.2.1-py3-none-any.whl",
        "sha256": "4" * 64,
    },
    "wheel==0.48.0": {
        "filename": "wheel-0.48.0-py3-none-any.whl",
        "url": "https://files.pythonhosted.org/packages/ff/22/wheel-0.48.0-py3-none-any.whl",
        "sha256": "5" * 64,
    },
    "packaging==26.4": {
        "filename": "packaging-26.4-py3-none-any.whl",
        "url": "https://files.pythonhosted.org/packages/aa/33/packaging-26.4-py3-none-any.whl",
        "sha256": "6" * 64,
    },
}


# Fake upstream changedetectionio.store module installed inside the mocked venv.
# Mirrors upstream 0.71.4 ChangeDetectionStore API: constructor args, save_version_copy_json_db,
# default watch creation on fresh install, legacy url-watches.json migration, optional update_25
# history.txt rewrite simulation, .data property, schema_version 36, and commit().
FAKE_UPSTREAM_STORE_PY = r'''import json
import os
import re
import secrets
import shutil
import tempfile
import uuid
from pathlib import Path

ROOT = Path(__TEST_ROOT_REPR__)


class ChangeDetectionStore:
    def __init__(self, datastore_path="/datastore", include_default_watches=True, version_tag="0.0.0"):
        self.datastore_path = datastore_path
        self.json_store_path = os.path.join(self.datastore_path, "changedetection.json")
        self.save_version_copy_json_db(version_tag)
        self._maybe_mutate_history_txt()
        self._data = self._load_or_init(include_default_watches, version_tag)

    def _maybe_mutate_history_txt(self):
        cfg_file = ROOT / ".test-config.json"
        if not cfg_file.is_file():
            return
        try:
            cfg = json.loads(cfg_file.read_text(encoding="utf-8"))
        except Exception:
            return
        if cfg.get("mutate_history_on_init"):
            for entry in os.listdir(self.datastore_path):
                hpath = os.path.join(self.datastore_path, entry, "history.txt")
                if os.path.isfile(hpath):
                    with open(hpath, "w", encoding="utf-8") as hf:
                        hf.write("MIGRATED-HISTORY-UPDATE-25\n")

    def save_version_copy_json_db(self, version_tag):
        version_text = re.sub(r"\D+", "-", str(version_tag))
        db_path = os.path.join(self.datastore_path, "changedetection.json")
        backup_path = os.path.join(self.datastore_path, f"changedetection-{version_text}.json")
        if not os.path.isfile(backup_path) and os.path.isfile(db_path):
            shutil.copyfile(db_path, backup_path)

    def _load_or_init(self, include_default_watches, version_tag):
        cd_json = os.path.join(self.datastore_path, "changedetection.json")
        legacy_json = os.path.join(self.datastore_path, "url-watches.json")
        if os.path.isfile(cd_json):
            with open(cd_json, "r", encoding="utf-8") as fh:
                doc = json.load(fh)
        elif os.path.isfile(legacy_json):
            with open(legacy_json, "r", encoding="utf-8") as fh:
                doc = json.load(fh)
            doc.setdefault("settings", {}).setdefault("application", {})["schema_version"] = 36
            doc["version_tag"] = version_tag
            self._data = doc
            self.commit()
            return doc
        else:
            doc = {
                "app_guid": str(uuid.uuid4()),
                "version_tag": version_tag,
                "watching": {},
                "settings": {
                    "headers": {},
                    "requests": {
                        "workers": 5,
                        "time_between_check": {"weeks": None, "days": None, "hours": 3, "minutes": None, "seconds": None},
                    },
                    "application": {
                        "password": False,
                        "fetch_backend": "html_requests",
                        "api_access_token": secrets.token_hex(16),
                        "rss_access_token": secrets.token_hex(16),
                        "schema_version": 36,
                    },
                },
            }
            if include_default_watches:
                default_uuid = str(uuid.uuid4())
                wdir = os.path.join(self.datastore_path, default_uuid)
                os.makedirs(wdir, mode=0o700, exist_ok=True)
                with open(os.path.join(wdir, "watch.json"), "w", encoding="utf-8") as wf:
                    json.dump({"url": "https://news.ycombinator.com/", "uuid": default_uuid}, wf)
            self._data = doc
            self.commit()
            return doc
        doc.setdefault("settings", {}).setdefault("application", {})
        doc["version_tag"] = version_tag
        return doc

    @property
    def data(self):
        return self._data

    def commit(self):
        cfg_file = ROOT / ".test-config.json"
        if cfg_file.is_file():
            try:
                cfg = json.loads(cfg_file.read_text(encoding="utf-8"))
                if cfg.get("failure") == "commit-swallow-error":
                    # Mirror upstream commit(): log and swallow write failure without raising.
                    return
            except Exception:
                pass
        os.makedirs(self.datastore_path, exist_ok=True)
        fd, tmp_path = tempfile.mkstemp(prefix="json-", suffix=".tmp", dir=self.datastore_path)
        try:
            payload = (json.dumps(self._data, indent=2) + "\n").encode("utf-8")
            os.write(fd, payload)
            os.close(fd)
            os.replace(tmp_path, self.json_store_path)
        except Exception:
            try:
                os.close(fd)
            except OSError:
                pass
            if os.path.exists(tmp_path):
                os.unlink(tmp_path)
'''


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
        if grep -q '"failure": "quiesce-fail"' "$CFG" 2>/dev/null && [ -f "${ROOT}/.started-once" ]; then
            exit 1
        fi
        rm -f "$RUNNING"
        "${ROOT}/mock-bin/_mock_python" sync-proc || true
        exit 0
        ;;
    start|restart)
        if grep -q '"failure": "restart"' "$CFG" 2>/dev/null; then
            exit 1
        fi
        : > "$RUNNING"
        : > "${ROOT}/.started-once"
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
        [ -f "${ROOT}/etc/systemd/system/af-changedetection.service" ] && LOAD="loaded"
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


SLEEP_SHIM = r'''#!/bin/sh
exit 0
'''


CHOWN_SHIM = r'''#!/bin/sh
ROOT="__TEST_ROOT__"
printf '{"cmd":"chown","args":"%s"}\n' "$*" >> "${ROOT}/commands.jsonl"
exit 0
'''


APT_GET_SHIM = r'''#!/bin/sh
ROOT="__TEST_ROOT__"
printf '{"cmd":"apt-get","args":"%s"}\n' "$*" >> "${ROOT}/commands.jsonl"
exit 0
'''


PKILL_SHIM = r'''#!/bin/sh
ROOT="__TEST_ROOT__"
printf '{"cmd":"pkill","args":"%s"}\n' "$*" >> "${ROOT}/commands.jsonl"
exit 0
'''


PGREP_SHIM = r'''#!/bin/sh
ROOT="__TEST_ROOT__"
printf '{"cmd":"pgrep","args":"%s"}\n' "$*" >> "${ROOT}/commands.jsonl"
exit 1
'''


CRONTAB_SHIM = r'''#!/bin/sh
ROOT="__TEST_ROOT__"
printf '{"cmd":"crontab","args":"%s"}\n' "$*" >> "${ROOT}/commands.jsonl"
exit 0
'''


UNAME_SHIM = r'''#!/bin/sh
ROOT="__TEST_ROOT__"
if [ "${1:-}" = "-m" ] && [ -f "${ROOT}/.mock-arch" ]; then
    cat "${ROOT}/.mock-arch"
    exit 0
fi
exec /usr/bin/uname "$@"
'''


# Mocked runuser shim so production run_as_user_scrubbed ALWAYS exercises runuser.
# Validates `-u <user> --`, logs open extra FDs and HOME/TMPDIR, captures seeder stdin/env
# when running as `changedetection`, and injects AF_MOCK_RUNUSER=<user> into `env -i`.
RUNUSER_SHIM = r'''#!/bin/sh
ROOT="__TEST_ROOT__"
if [ "${1:-}" != "-u" ] || [ -z "${2:-}" ] || [ "${3:-}" != "--" ]; then
    echo "mock runuser: expected -u <user> -- <cmd...>, got: $*" >&2
    exit 1
fi
TARGET_USER="$2"
shift 3

EXTRA_FDS=""
if [ -d "/proc/$$/fd" ]; then
    for fdp in "/proc/$$/fd"/*; do
        fdn="${fdp##*/}"
        case "$fdn" in
            ''|*[!0-9]*) continue ;;
        esac
        if [ "$fdn" -gt 2 ] && [ -e "/proc/$$/fd/$fdn" ]; then
            fdtgt="$(readlink "/proc/$$/fd/$fdn" 2>/dev/null || true)"
            case "$fdtgt" in
                "${ROOT}/mock-bin/runuser"|*/proc/*/fd) continue ;;
            esac
            if [ -n "$EXTRA_FDS" ]; then EXTRA_FDS="${EXTRA_FDS},${fdn}"; else EXTRA_FDS="$fdn"; fi
        fi
    done
fi

CAPTURED_HOME=""
CAPTURED_TMPDIR=""
for arg in "$@"; do
    case "$arg" in
        HOME=*) CAPTURED_HOME="${arg#HOME=}" ;;
        TMPDIR=*) CAPTURED_TMPDIR="${arg#TMPDIR=}" ;;
    esac
done
printf '{"cmd":"runuser","user":"%s","HOME":"%s","TMPDIR":"%s","extra_fds":"%s"}\n' \
    "$TARGET_USER" "$CAPTURED_HOME" "$CAPTURED_TMPDIR" "$EXTRA_FDS" >> "${ROOT}/runuser.jsonl"

if [ "$TARGET_USER" = "changedetection" ]; then
    TMP_IN="$(mktemp "${ROOT}/.seeder-in.XXXXXX")"
    cat > "$TMP_IN"
    "${ROOT}/mock-bin/_mock_python" log-seeder "$TMP_IN" "$@" || true
    if [ "${1:-}" = "env" ] && [ "${2:-}" = "-i" ]; then
        shift 2
        exec env -i "AF_MOCK_RUNUSER=${TARGET_USER}" "$@" < "$TMP_IN"
    fi
    export AF_MOCK_RUNUSER="${TARGET_USER}"
    exec "$@" < "$TMP_IN"
fi

if [ "${1:-}" = "env" ] && [ "${2:-}" = "-i" ]; then
    shift 2
    exec env -i "AF_MOCK_RUNUSER=${TARGET_USER}" "$@"
fi
export AF_MOCK_RUNUSER="${TARGET_USER}"
exec "$@"
'''


# Fast /bin/sh wrapper for curl that short-circuits readiness failures without spawning Python
CURL_WRAPPER = r'''#!/bin/sh
ROOT="__TEST_ROOT__"
CFG="${ROOT}/.test-config.json"
if grep -q '"failure": "readiness"' "$CFG" 2>/dev/null || grep -q '"failure": "quiesce-fail"' "$CFG" 2>/dev/null; then
    for a in "$@"; do
        case "$a" in
            */login) exit 7 ;;
        esac
    done
fi
exec "${ROOT}/mock-bin/_mock_python" curl "$@"
'''


MOCK_PYTHON = r'''#!__REAL_PYTHON3__
import gzip
import hashlib
import io
import ipaddress
import json
import os
from pathlib import Path
import re
import shutil
import socket
import struct
import sys
import tarfile
import time
import zipfile

ROOT = Path("__TEST_ROOT__")
REAL_PYTHON3 = "__REAL_PYTHON3__"
FAKE_STORE_SRC = __FAKE_STORE_REPR__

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
catalog = cfg.get("catalog", {})
build_tools_catalog = cfg.get("build_tools_catalog", {})
latest_version = cfg.get("latest_version", "0.71.4")


def build_mock_wheel_bytes(name, version, requires_dist=None):
    dist_norm = re.sub(r"[-_.]+", "_", name).lower()
    dist_info = f"{dist_norm}-{version}.dist-info"
    meta_lines = [
        "Metadata-Version: 2.1",
        f"Name: {name}",
        f"Version: {version}",
    ]
    for req in requires_dist or []:
        meta_lines.append(f"Requires-Dist: {req}")
    meta_bytes = ("\n".join(meta_lines) + "\n").encode("utf-8")
    buf = io.BytesIO()
    with zipfile.ZipFile(buf, "w", compression=zipfile.ZIP_DEFLATED) as zf:
        for rel, payload in (
            (f"{dist_norm}/__init__.py", f'__version__ = "{version}"\n'.encode("utf-8")),
            (f"{dist_info}/METADATA", meta_bytes),
            (f"{dist_info}/WHEEL", b"Wheel-Version: 1.0\nGenerator: mock\nRoot-Is-Purelib: true\nTag: py3-none-any\n"),
            (f"{dist_info}/RECORD", b""),
        ):
            zi = zipfile.ZipInfo(rel, date_time=(2024, 1, 1, 0, 0, 0))
            zi.compress_type = zipfile.ZIP_DEFLATED
            zf.writestr(zi, payload)
    return buf.getvalue()


def build_mock_sdist_bytes(name, version):
    top = f"{name}-{version}"
    buf = io.BytesIO()
    with gzip.GzipFile(filename="", mode="wb", fileobj=buf, mtime=0) as gz:
        with tarfile.open(fileobj=gz, mode="w") as tf:
            def add_bytes(rel_path, payload):
                ti = tarfile.TarInfo(name=f"{top}/{rel_path}")
                ti.size = len(payload)
                ti.mode = 0o644
                ti.mtime = 1700000000
                tf.addfile(ti, io.BytesIO(payload))

            pkg_info = f"Metadata-Version: 2.1\nName: {name}\nVersion: {version}\n".encode("utf-8")
            add_bytes("PKG-INFO", pkg_info)
            add_bytes("setup.py", f"from setuptools import setup\nsetup(name={name!r}, version={version!r})\n".encode("utf-8"))
            if name == "feedgen":
                add_bytes("feedgen.egg-info/PKG-INFO", pkg_info)
                add_bytes("feedgen.egg-info/requires.txt", b"werkzeug\n")
                add_bytes("feedgen/__init__.py", b"__version__ = '1.0.0'\n")
                add_bytes("feedgen/feed.py", b"class FeedGenerator:\n    pass\n")
            elif name == "jstyleson":
                add_bytes("jstyleson.egg-info/PKG-INFO", pkg_info)
                add_bytes("jstyleson.py", b"def loads(s):\n    return s\n")
            else:
                add_bytes(f"{name}.py", b"VALUE = 1\n")
    return buf.getvalue()


if command == "log-seeder":
    tmp_in = Path(args[0])
    raw_stdin = tmp_in.read_text(encoding="utf-8", errors="replace") if tmp_in.is_file() else ""
    env_args = [a for a in args[1:] if "=" in a and not a.startswith("-")]
    rec = {
        "stdin": raw_stdin,
        "env_args": env_args,
        "argv_tail": args[1:],
    }
    with (ROOT / "seeder-calls.jsonl").open("a", encoding="utf-8") as fh:
        fh.write(json.dumps(rec) + "\n")
    sys.exit(0)


def read_env_config():
    port = 8461
    host = "127.0.0.1"
    salted_pass = ""
    env_file = ROOT / "etc/changedetection/changedetection.env"
    if env_file.is_file():
        for line in env_file.read_text(encoding="utf-8").splitlines():
            s = line.strip()
            if not s or s.startswith("#") or "=" not in s:
                continue
            k, v = s.split("=", 1)
            k = k.strip()
            v = v.strip().strip("'\"")
            if k == "PORT" and v.isdigit():
                port = int(v)
            elif k == "LISTEN_HOST" and v:
                host = v
            elif k == "SALTED_PASS" and v:
                salted_pass = v
    return port, host, salted_pass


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


def write_fake_proc(listeners):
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
                f"00000000:00000000 00000000 00000000 {uid:5d}        0 {inode} "
                f"1 0000000000000000 100 0 0 10 0\n"
            )
        else:
            v6_lines.append(
                f"   {idx}: {ip_hex}:{port_hex} 00000000000000000000000000000000:0000 0A "
                f"00000000:00000000 00000000 00000000 {uid:5d}        0 {inode} "
                f"1 0000000000000000 100 0 0 10 0\n"
            )
        pid_dir = proc_root / str(pid)
        fd_dir = pid_dir / "fd"
        fd_dir.mkdir(parents=True, exist_ok=True)
        (pid_dir / "stat").write_text(
            f"{pid} ({comm}) S {ppid} {pid} {pid} 0 -1 4194304 0 0 0 0 0 0 0 0 20 0 1 0 100 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 17 0 0 0 0 0 0\n",
            encoding="utf-8",
        )
        fd_num = fd_counts.get(pid, 3)
        fd_counts[pid] = fd_num + 1
        fd_link = fd_dir / str(fd_num)
        if fd_link.exists() or fd_link.is_symlink():
            fd_link.unlink()
        os.symlink(f"socket:[{inode}]", fd_link)

    (net_dir / "tcp").write_text("".join(v4_lines), encoding="utf-8")
    (net_dir / "tcp6").write_text("".join(v6_lines), encoding="utf-8")


def sync_fake_proc():
    listeners = list(cfg.get("foreign_listeners", []))
    is_up = (ROOT / ".service-running").exists()
    port, host, _ = read_env_config()
    if is_up:
        if failure == "foreign-after-start":
            listeners.append({
                "pid": 9999, "ppid": 1, "comm": "python3", "uid": 1000,
                "addr": host, "port": port, "inode": 99991,
            })
        elif failure == "dual-listener-after-start":
            listeners.append({
                "pid": 5432, "ppid": 1, "comm": "python3", "uid": 998,
                "addr": host, "port": port, "inode": 54321,
            })
            listeners.append({
                "pid": 9999, "ppid": 1, "comm": "python3", "uid": 1000,
                "addr": host, "port": port, "inode": 99991,
            })
        else:
            listeners.append({
                "pid": 5432, "ppid": 1, "comm": "python3", "uid": 998,
                "addr": host, "port": port, "inode": 54321,
            })
    write_fake_proc(listeners)


if command == "sync-proc":
    sync_fake_proc()
    sys.exit(0)


if command == "python3":
    raw_args = list(args)
    if raw_args[:1] == ["-I"]:
        raw_args = raw_args[1:]
    if len(raw_args) >= 2 and raw_args[0] == "-c" and "ensurepip" in raw_args[1]:
        print(cfg.get("ensurepip_version", "24.0"))
        sys.exit(0)
    if len(raw_args) >= 3 and raw_args[0] == "-m" and raw_args[1] == "venv":
        with (ROOT / "build-envs.jsonl").open("a", encoding="utf-8") as fh:
            fh.write(json.dumps({
                "tool": "venv",
                "dest": raw_args[2],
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
        venv_dir = Path(raw_args[2])
        bin_dir = venv_dir / "bin"
        bin_dir.mkdir(parents=True, exist_ok=True)
        site_packages = venv_dir / f"lib/python{sys.version_info.major}.{sys.version_info.minor}/site-packages"
        site_packages.mkdir(parents=True, exist_ok=True)

        # Real symlink to REAL_PYTHON3 + valid pyvenv.cfg so `venv/bin/python3 -I` loads site-packages natively.
        py_link = bin_dir / "python3"
        if py_link.exists() or py_link.is_symlink():
            py_link.unlink()
        os.symlink(REAL_PYTHON3, py_link)

        pip_shim = bin_dir / "pip"
        pip_shim.write_text(
            f"#!{venv_dir}/bin/python3\n"
            f"import io, json, os, re, sys, tarfile, zipfile\n"
            f"from pathlib import Path\n"
            f"root = Path({str(ROOT)!r})\n"
            f"venv_dir = Path(__file__).resolve().parent.parent\n"
            f"site_packages = venv_dir / f'lib/python{{sys.version_info.major}}.{{sys.version_info.minor}}/site-packages'\n"
            f"fake_store_src = {FAKE_STORE_SRC!r}\n"
            f"cfg = json.loads((root / '.test-config.json').read_text(encoding='utf-8')) if (root / '.test-config.json').exists() else {{}}\n"
            f"catalog = cfg.get('catalog', {{}})\n"
            f"argv = sys.argv[1:]\n"
            f"eff_user = os.environ.get('AF_MOCK_RUNUSER', 'root')\n"
            f"extra_fds = []\n"
            f"if os.path.isdir('/proc/self/fd'):\n"
            f"    for entry in os.listdir('/proc/self/fd'):\n"
            f"        if entry.isdigit() and int(entry) > 2:\n"
            f"            try:\n"
            f"                target = os.readlink(f'/proc/self/fd/{{entry}}')\n"
            f"                if not target.endswith('/proc/self/fd'):\n"
            f"                    extra_fds.append(int(entry))\n"
            f"            except OSError:\n"
            f"                pass\n"
            f"with (root / 'build-envs.jsonl').open('a', encoding='utf-8') as fh:\n"
            f"    fh.write(json.dumps({{\n"
            f"        'tool': 'pip',\n"
            f"        'effective_user': eff_user,\n"
            f"        'args': argv,\n"
            f"        'HOME': os.environ.get('HOME', ''),\n"
            f"        'TMPDIR': os.environ.get('TMPDIR', ''),\n"
            f"        'PIP_CONFIG_FILE': os.environ.get('PIP_CONFIG_FILE', ''),\n"
            f"        'PYTHONNOUSERSITE': os.environ.get('PYTHONNOUSERSITE', ''),\n"
            f"        'has_master_pass': 'MASTER_PASS' in os.environ,\n"
            f"        'has_config_pass': 'AF_CONFIG_PASS' in os.environ,\n"
            f"        'has_af_pass': 'AF_PASS' in os.environ,\n"
            f"        'extra_fds': sorted(extra_fds),\n"
            f"    }}) + '\\n')\n"
            f"lock_content = None\n"
            f"if '-r' in argv:\n"
            f"    ridx = argv.index('-r')\n"
            f"    if ridx + 1 < len(argv) and Path(argv[ridx + 1]).is_file():\n"
            f"        lock_content = Path(argv[ridx + 1]).read_text(encoding='utf-8')\n"
            f"with (root / 'pip.jsonl').open('a', encoding='utf-8') as fh:\n"
            f"    fh.write(json.dumps({{'effective_user': eff_user, 'args': argv, 'req_content': lock_content, 'extra_fds': sorted(extra_fds)}}) + '\\n')\n"
            f"if '--version' in argv:\n"
            f"    ver = cfg.get('pip_version', '24.0')\n"
            f"    print(f'pip {{ver}} from {{venv_dir}}/lib/python3.12/site-packages/pip (python 3.12)')\n"
            f"    sys.exit(0)\n"
            f"if 'download' in argv:\n"
            f"    dest_dir = Path(argv[argv.index('--dest') + 1])\n"
            f"    dest_dir.mkdir(parents=True, exist_ok=True)\n"
            f"    for key, info in catalog.items():\n"
            f"        if lock_content and key in lock_content and info.get('kind', 'whl') == 'whl':\n"
            f"            name, ver = key.split('==', 1)\n"
            f"            dist_norm = re.sub(r'[-_.]+', '_', name).lower()\n"
            f"            dist_info = f'{{dist_norm}}-{{ver}}.dist-info'\n"
            f"            meta_lines = ['Metadata-Version: 2.1', f'Name: {{name}}', f'Version: {{ver}}']\n"
            f"            for req in info.get('requires_dist') or []:\n"
            f"                meta_lines.append(f'Requires-Dist: {{req}}')\n"
            f"            meta_bytes = ('\\n'.join(meta_lines) + '\\n').encode('utf-8')\n"
            f"            buf = io.BytesIO()\n"
            f"            with zipfile.ZipFile(buf, 'w', compression=zipfile.ZIP_DEFLATED) as zf:\n"
            f"                for _rel, _pl in (\n"
            f"                    (f'{{dist_norm}}/__init__.py', f'__version__ = \"{{ver}}\"\\n'.encode('utf-8')),\n"
            f"                    (f'{{dist_info}}/METADATA', meta_bytes),\n"
            f"                    (f'{{dist_info}}/WHEEL', b'Wheel-Version: 1.0\\nGenerator: mock\\nRoot-Is-Purelib: true\\nTag: py3-none-any\\n'),\n"
            f"                    (f'{{dist_info}}/RECORD', b''),\n"
            f"                ):\n"
            f"                    _zi = zipfile.ZipInfo(_rel, date_time=(2024, 1, 1, 0, 0, 0))\n"
            f"                    _zi.compress_type = zipfile.ZIP_DEFLATED\n"
            f"                    zf.writestr(_zi, _pl)\n"
            f"            (dest_dir / info['filename']).write_bytes(buf.getvalue())\n"
            f"    sys.exit(0)\n"
            f"if 'wheel' in argv:\n"
            f"    fail_mode = cfg.get('failure', '')\n"
            f"    if fail_mode == 'pip-wheel':\n"
            f"        sys.stderr.write('mock pip wheel failure\\n')\n"
            f"        sys.exit(1)\n"
            f"    wdir = Path(argv[argv.index('--wheel-dir') + 1])\n"
            f"    sdist_path = Path(argv[-1])\n"
            f"    if not sdist_path.is_file():\n"
            f"        sys.stderr.write(f'missing sdist {{sdist_path}}\\n')\n"
            f"        sys.exit(1)\n"
            f"    fname = sdist_path.name\n"
            f"    stem = fname[:-7] if fname.endswith('.tar.gz') else fname.rsplit('.', 1)[0]\n"
            f"    pkg_part, ver_part = stem.rsplit('-', 1)\n"
            f"    norm_pkg = re.sub(r'[-_.]+', '_', pkg_part).lower()\n"
            f"    whl_path = wdir / f'{{norm_pkg}}-{{ver_part}}-py3-none-any.whl'\n"
            f"    if fail_mode == 'wheel-oversized':\n"
            f"        with open(whl_path, 'wb') as wf:\n"
            f"            wf.truncate(33 * 1024 * 1024)\n"
            f"        sys.exit(0)\n"
            f"    dist_info = f'{{norm_pkg}}-{{ver_part}}.dist-info'\n"
            f"    buf = io.BytesIO()\n"
            f"    with zipfile.ZipFile(buf, 'w', compression=zipfile.ZIP_DEFLATED) as zf:\n"
            f"        with tarfile.open(sdist_path, 'r:*') as tf:\n"
            f"            for m in tf.getmembers():\n"
            f"                if not m.isfile():\n"
            f"                    continue\n"
            f"                parts = [p for p in m.name.lstrip('./').split('/') if p]\n"
            f"                if len(parts) < 2:\n"
            f"                    continue\n"
            f"                rel = '/'.join(parts[1:])\n"
            f"                if rel.startswith(f'{{norm_pkg}}/') or rel == f'{{norm_pkg}}.py':\n"
            f"                    data = tf.extractfile(m).read()\n"
            f"                    if fail_mode == 'wheel-tamper-py' and rel.endswith('.py'):\n"
            f"                        data = data + b'# TAMPERED\\n'\n"
            f"                    zf.writestr(rel, data)\n"
            f"        zf.writestr(f'{{dist_info}}/METADATA', f'Metadata-Version: 2.1\\nName: {{pkg_part}}\\nVersion: {{ver_part}}\\n'.encode('utf-8'))\n"
            f"        zf.writestr(f'{{dist_info}}/WHEEL', b'Wheel-Version: 1.0\\nGenerator: mock\\nRoot-Is-Purelib: true\\nTag: py3-none-any\\n')\n"
            f"        zf.writestr(f'{{dist_info}}/RECORD', b'')\n"
            f"        if fail_mode == 'wheel-pth':\n"
            f"            zf.writestr('evil.pth', b'import os; os.system(\"id\")\\n')\n"
            f"        elif fail_mode == 'wheel-data':\n"
            f"            zf.writestr(f'{{norm_pkg}}-{{ver_part}}.data/scripts/pwn', b'#!/bin/sh\\n')\n"
            f"        elif fail_mode == 'wheel-extra-top':\n"
            f"            zf.writestr('evil_top.py', b'x = 1\\n')\n"
            f"    whl_path.write_bytes(buf.getvalue())\n"
            f"    sys.exit(0)\n"
            f"if '--dry-run' in argv and '--report' in argv:\n"
            f"    fail_mode = cfg.get('failure', '')\n"
            f"    if fail_mode == 'pip-dry-run':\n"
            f"        sys.stderr.write('mock pip dry-run failure\\n')\n"
            f"        sys.exit(1)\n"
            f"    rep_path = Path(argv[argv.index('--report') + 1])\n"
            f"    if cfg.get('plant_sdist_symlink_decoy'):\n"
            f"        unpriv_work = rep_path.parent.parent\n"
            f"        s1 = unpriv_work / 'sdist-1'\n"
            f"        s1.mkdir(parents=True, exist_ok=True)\n"
            f"        decoy = Path(cfg['plant_sdist_symlink_decoy'])\n"
            f"        link_p = s1 / 'feedgen-1.0.0.tar.gz'\n"
            f"        if not link_p.exists() and not link_p.is_symlink():\n"
            f"            os.symlink(decoy, link_p)\n"
            f"    if fail_mode == 'report-oversized':\n"
            f"        with open(rep_path, 'wb') as rf:\n"
            f"            rf.truncate(17 * 1024 * 1024)\n"
            f"        sys.exit(0)\n"
            f"    items = []\n"
            f"    for key, info in catalog.items():\n"
            f"        name, ver = key.split('==', 1)\n"
            f"        url = info['url']\n"
            f"        sha = info['sha256']\n"
            f"        yanked = False\n"
            f"        if fail_mode == 'report-bad-host' and name == 'flask':\n"
            f"            url = 'https://evil.example/flask-3.1.0-py3-none-any.whl'\n"
            f"        if fail_mode == 'report-yanked' and name == 'flask':\n"
            f"            yanked = True\n"
            f"        if fail_mode == 'pypi-hash-mismatch' and name == 'flask':\n"
            f"            sha = 'f' * 64\n"
            f"        item = {{\n"
            f"            'metadata': {{'name': name, 'version': ver}},\n"
            f"            'is_yanked': yanked,\n"
            f"            'download_info': {{\n"
            f"                'url': url,\n"
            f"                'archive_info': {{'hashes': {{'sha256': sha}}, 'hash': 'sha256=' + sha}},\n"
            f"            }},\n"
            f"        }}\n"
            f"        if fail_mode == 'report-root-extras' and name == 'changedetection.io':\n"
            f"            item['requested_extras'] = ['dev']\n"
            f"        items.append(item)\n"
            f"    rep_path.write_text(json.dumps({{'version': '1', 'install': items}}), encoding='utf-8')\n"
            f"    sys.exit(0)\n"
            f"if cfg.get('failure') == 'pip-install' and lock_content and 'changedetection.io==' in lock_content:\n"
            f"    sys.stderr.write('mock pip install failure\\n')\n"
            f"    sys.exit(1)\n"
            f"if lock_content and 'changedetection.io==' in lock_content:\n"
            f"    ep = venv_dir / 'bin' / 'changedetection.py'\n"
            f"    ep.write_text(f'#!{{venv_dir}}/bin/python3\\nimport sys\\nprint(\"changedetection.io mock\")\\n', encoding='utf-8')\n"
            f"    ep.chmod(0o755)\n"
            f"    if cfg.get('failure') != 'missing-upstream-store':\n"
            f"        pkg_dir = site_packages / 'changedetectionio'\n"
            f"        pkg_dir.mkdir(parents=True, exist_ok=True)\n"
            f"        (pkg_dir / '__init__.py').write_text('', encoding='utf-8')\n"
            f"        (pkg_dir / 'store.py').write_text(fake_store_src, encoding='utf-8')\n"
            f"sys.exit(0)\n",
            encoding="utf-8",
        )
        pip_shim.chmod(0o755)

        activate = bin_dir / "activate"
        activate.write_text(f'VIRTUAL_ENV="{venv_dir}"\nexport VIRTUAL_ENV\n', encoding="utf-8")
        activate.chmod(0o644)

        pyvenv_cfg = venv_dir / "pyvenv.cfg"
        pyvenv_cfg.write_text(
            f"home = {os.path.dirname(REAL_PYTHON3)}\ninclude-system-site-packages = false\ncommand = /usr/bin/python3 -m venv {venv_dir}\n",
            encoding="utf-8",
        )
        sys.exit(0)
    os.execv(REAL_PYTHON3, [REAL_PYTHON3, *args])


if command == "id":
    log_cmd()
    state = load_json(state_file)
    if args == ["-u"]:
        print("0")
        sys.exit(0)
    if args == ["-u", "changedetection"]:
        if state.get("user_changedetection"):
            print("998")
            sys.exit(0)
        sys.exit(1)
    if args == ["-u", "changedetection-build"]:
        if state.get("user_changedetection_build"):
            print("997")
            sys.exit(0)
        sys.exit(1)
    sys.exit(0)


if command == "useradd":
    log_cmd()
    state = load_json(state_file)
    target = args[-1] if args else ""
    if target == "changedetection":
        if "--user-group" in args and state.get("group_changedetection"):
            sys.stderr.write("useradd: group changedetection exists\n")
            sys.exit(9)
        state["user_changedetection"] = True
        state["group_changedetection"] = True
    elif target == "changedetection-build":
        if "--user-group" in args and state.get("group_changedetection_build"):
            sys.stderr.write("useradd: group changedetection-build exists\n")
            sys.exit(9)
        home_dir = "/nonexistent"
        shell_p = "/usr/sbin/nologin"
        if "--home-dir" in args:
            home_dir = args[args.index("--home-dir") + 1]
        if "--shell" in args:
            shell_p = args[args.index("--shell") + 1]
        state["user_changedetection_build"] = True
        state["group_changedetection_build"] = True
        state["build_user_home"] = home_dir
        state["build_user_shell"] = shell_p
        state["created_build_user"] = True
    save_state(state)
    sys.exit(0)


if command == "getent":
    log_cmd()
    state = load_json(state_file)
    if len(args) >= 2 and args[1] == "changedetection":
        if args[0] == "passwd" and state.get("user_changedetection"):
            print("changedetection:x:998:998::/var/lib/changedetection:/usr/sbin/nologin")
            sys.exit(0)
        if args[0] == "group" and state.get("group_changedetection"):
            print("changedetection:x:998:")
            sys.exit(0)
        sys.exit(2)
    if len(args) >= 2 and args[1] == "changedetection-build":
        if args[0] == "passwd" and state.get("user_changedetection_build"):
            h = state.get("build_user_home", "/nonexistent")
            s = state.get("build_user_shell", "/usr/sbin/nologin")
            print(f"changedetection-build:x:997:997::{h}:{s}")
            sys.exit(0)
        if args[0] == "group" and state.get("group_changedetection_build"):
            print("changedetection-build:x:997:")
            sys.exit(0)
        sys.exit(2)
    sys.exit(2)


if command in ("userdel", "groupdel"):
    log_cmd()
    state = load_json(state_file)
    if command == "userdel" and args:
        if args[-1] == "changedetection":
            state["user_changedetection"] = False
            state["purged_user"] = True
        elif args[-1] == "changedetection-build":
            state["user_changedetection_build"] = False
            state["purged_build_user"] = True
        save_state(state)
    elif command == "groupdel" and args:
        if args[-1] == "changedetection":
            state["group_changedetection"] = False
            state["purged_group"] = True
        elif args[-1] == "changedetection-build":
            state["group_changedetection_build"] = False
            state["purged_build_group"] = True
        save_state(state)
    sys.exit(0)


if command == "curl":
    log_cmd()
    out_file = None
    header_file = None
    write_fmt = None
    url = None
    i = 0
    while i < len(args):
        a = args[i]
        if a in ("-o", "--output") and i + 1 < len(args):
            out_file = args[i + 1]
            i += 2
            continue
        if a in ("-D", "--dump-header") and i + 1 < len(args):
            header_file = args[i + 1]
            i += 2
            continue
        if a in ("-w", "--write-out") and i + 1 < len(args):
            write_fmt = args[i + 1]
            i += 2
            continue
        if a in ("--proto", "--proto-redir", "--retry", "--connect-timeout", "--max-time", "--noproxy", "-H", "-X"):
            i += 2
            continue
        if a.startswith("http://") or a.startswith("https://"):
            url = a
        i += 1

    if not url:
        sys.exit(3)

    # PyPI top-level package JSON
    if url == "https://pypi.org/pypi/changedetection.io/json":
        if failure == "pypi-top-offline":
            sys.exit(22)
        payload = {
            "info": {
                "name": "changedetection.io",
                "version": latest_version,
                "requires_python": ">=3.11",
                "yanked": False,
            }
        }
        body = json.dumps(payload).encode("utf-8")
        if out_file:
            Path(out_file).write_bytes(body)
        else:
            sys.stdout.buffer.write(body)
        sys.exit(0)

    # PyPI versioned JSON
    if url.startswith("https://pypi.org/pypi/") and url.endswith("/json"):
        rel = url[len("https://pypi.org/pypi/"):-len("/json")]
        parts = rel.split("/")
        if len(parts) == 2:
            pkg_name, pkg_ver = parts
            if failure == "pypi-budget-exceeded" and pkg_name in ("changedetection.io", "flask", "werkzeug", "feedgen"):
                time.sleep(1.2)
            if failure == "slow-build-tools-only" and pkg_name == "setuptools":
                time.sleep(1.2)
            key = f"{pkg_name}=={pkg_ver}"
            combined = {}
            combined.update(catalog)
            combined.update(build_tools_catalog)
            entry = combined.get(key)
            if entry is None:
                sys.exit(22)
            digests = {"sha256": entry["sha256"]}
            if failure == "pypi-missing-digest" and pkg_name == "flask":
                digests = {}
            payload = {
                "info": {
                    "name": pkg_name,
                    "version": pkg_ver,
                    "requires_python": entry.get("requires_python", ">=3.11"),
                    "yanked": (failure == "pypi-release-yanked" and pkg_name == "changedetection.io"),
                },
                "urls": [
                    {
                        "filename": entry["filename"],
                        "url": entry["url"],
                        "yanked": False,
                        "digests": digests,
                    }
                ],
            }
            body = json.dumps(payload).encode("utf-8")
            if out_file:
                Path(out_file).write_bytes(body)
            else:
                sys.stdout.buffer.write(body)
            sys.exit(0)
        sys.exit(22)

    # Sdist downloads from files.pythonhosted.org
    if url.startswith("https://files.pythonhosted.org/"):
        matched_key = None
        for key, entry in catalog.items():
            if entry.get("url") == url:
                matched_key = key
                break
        if matched_key is None:
            sys.exit(22)
        pkg_name, pkg_ver = matched_key.split("==", 1)
        if failure == "sdist-hash-mismatch":
            body = b"TAMPERED-SDIST-CONTENT\n"
        else:
            body = build_mock_sdist_bytes(pkg_name, pkg_ver)
        if out_file:
            Path(out_file).write_bytes(body)
        else:
            sys.stdout.buffer.write(body)
        sys.exit(0)

    # Local / LAN HTTP readiness & auth-gate checks
    port, host, salted_pass = read_env_config()
    url_host = f"[{host}]" if ":" in host else host
    valid_prefixes = (
        f"http://127.0.0.1:{port}",
        f"http://[::1]:{port}",
        f"http://{url_host}:{port}",
    )
    if any(url.startswith(pref + "/") for pref in valid_prefixes):
        if not (ROOT / ".service-running").exists():
            sys.exit(7)
        if url.endswith("/login"):
            if failure in ("readiness", "quiesce-fail"):
                sys.exit(7)
            body = b"<html><body>Login</body></html>"
            if out_file and out_file != "/dev/null":
                Path(out_file).write_bytes(body)
            elif not out_file:
                sys.stdout.buffer.write(body)
            if write_fmt:
                sys.stdout.write("200")
            sys.exit(0)
        if url.endswith("/"):
            # Mirror upstream auth_decorator.py: datastore password OR env SALTED_PASS
            cd_json = ROOT / "var/lib/changedetection/changedetection.json"
            pw_set = bool(salted_pass)
            if not pw_set and cd_json.is_file():
                try:
                    doc = json.loads(cd_json.read_text(encoding="utf-8"))
                    pw = doc.get("settings", {}).get("application", {}).get("password", False)
                    pw_set = isinstance(pw, str) and bool(pw.strip())
                except Exception:
                    pw_set = False
            if failure == "auth-gate-open":
                pw_set = False
            if pw_set:
                if header_file:
                    Path(header_file).write_text("HTTP/1.1 302 FOUND\r\nLocation: /login?redirect=/\r\n\r\n", encoding="utf-8")
                if write_fmt:
                    sys.stdout.write("302")
                sys.exit(0)
            else:
                if header_file:
                    Path(header_file).write_text("HTTP/1.1 200 OK\r\nContent-Type: text/html\r\n\r\n", encoding="utf-8")
                if write_fmt:
                    sys.stdout.write("200")
                sys.exit(0)

    sys.exit(22)

sys.exit(0)
'''


class ChangedetectionInstallerTest(unittest.TestCase):
    def setUp(self):
        self.tmp = Path(tempfile.mkdtemp(prefix="af-cdio-test-", dir="/var/tmp"))
        self.addCleanup(shutil.rmtree, self.tmp, True)

        for rel in (
            "opt",
            "var/lib/aetherflow",
            "var/log/aetherflow",
            "var/backups",
            "var/tmp/af-scratch",
            "etc/systemd/system",
            "install",
            "proc/net",
            "home",
            "mock-bin",
            "staged/packages/package/install",
            "staged/packages/package/remove",
        ):
            (self.tmp / rel).mkdir(parents=True, exist_ok=True)

        # Mirror af-runner contract: AF_JOB_SCRATCH_ROOT is 0700 and must never be chmodded.
        self.scratch_root = self.tmp / "var/tmp/af-scratch"
        self.scratch_root.chmod(0o700)

        self.proc_root = self.tmp / "proc"
        (self.proc_root / "net" / "tcp").write_text(
            "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n",
            encoding="utf-8",
        )
        (self.proc_root / "net" / "tcp6").write_text(
            "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n",
            encoding="utf-8",
        )

        stage_common_sh_into(self.tmp / "staged/packages", root=ROOT)

        replacements = {
            # Preserve the non-root test harness prefix check verbatim
            "/var/tmp/af-cdio-test-": "/var/tmp/af-cdio-test-",
            "/var/log/aetherflow/install-": str(self.tmp / "var/log/aetherflow/install-"),
            "/var/log/aetherflow/install.log": str(self.tmp / "var/log/aetherflow/install.log"),
            "/var/log/aetherflow/remove-": str(self.tmp / "var/log/aetherflow/remove-"),
            "/opt/": str(self.tmp / "opt") + "/",
            "/var/": str(self.tmp / "var") + "/",
            "/etc/": str(self.tmp / "etc") + "/",
            "/install": str(self.tmp / "install"),
            "/usr/local/bin/af-certbot-sync": str(self.tmp / "usr/local/bin/af-certbot-sync"),
            "/home/": str(self.tmp / "home") + "/",
        }

        for lib_file in list((self.tmp / "staged/packages/lib").glob("*.sh")) + [self.tmp / "staged/packages/common.sh"]:
            src = lib_file.read_text(encoding="utf-8")
            lib_file.write_text(replace_paths_once(src, replacements), encoding="utf-8")

        common_path = self.tmp / "staged/packages/common.sh"
        common_path.write_text(
            common_path.read_text(encoding="utf-8")
            + f'\nexport PATH="{self.tmp}/mock-bin:$PATH"\nrequire_root() {{ :; }}\n',
            encoding="utf-8",
        )

        self.installer = self.tmp / "staged/packages/package/install/installpackage-changedetection"
        inst_src = (ROOT / "packages/package/install/installpackage-changedetection").read_text(encoding="utf-8")
        self.installer.write_text(replace_paths_once(inst_src, replacements), encoding="utf-8")
        self.installer.chmod(0o755)

        self.remover = self.tmp / "staged/packages/package/remove/removepackage-changedetection"
        rem_src = (ROOT / "packages/package/remove/removepackage-changedetection").read_text(encoding="utf-8")
        self.remover.write_text(replace_paths_once(rem_src, replacements), encoding="utf-8")
        self.remover.chmod(0o755)

        self.mock_bin = self.tmp / "mock-bin"
        self._install_mocks()
        self.write_config(
            latest_version="0.71.4",
            catalog=make_catalog("0.71.4", include_sdist=True),
            build_tools_catalog=BUILD_TOOLS_CATALOG,
            failure="",
            foreign_listeners=[],
            plant_sdist_symlink_decoy="",
            mutate_history_on_init=False,
        )

    def _install_mocks(self):
        real_py = sys.executable
        fake_store = FAKE_UPSTREAM_STORE_PY.replace("__TEST_ROOT_REPR__", repr(str(self.tmp)))

        mock_py = self.mock_bin / "_mock_python"
        mock_py.write_text(
            MOCK_PYTHON.replace("__TEST_ROOT__", str(self.tmp))
            .replace("__REAL_PYTHON3__", real_py)
            .replace("__FAKE_STORE_REPR__", repr(fake_store)),
            encoding="utf-8",
        )
        mock_py.chmod(0o755)

        for name in ("id", "useradd", "userdel", "groupdel", "getent"):
            link = self.mock_bin / name
            os.symlink("_mock_python", link)

        py_wrapper = self.mock_bin / "python3"
        py_wrapper.write_text(
            f"#!/bin/sh\n"
            f'if [ -f "{self.tmp}/.mock-py-310" ]; then\n'
            f'    if [ "${{1:-}}" = "-I" ] && [ "${{2:-}}" = "-" ] && [ "${{3:-}}" = "3" ] && [ "${{4:-}}" = "11" ]; then\n'
            f'        echo "3.10.12"\n'
            f'        exit 1\n'
            f'    fi\n'
            f'fi\n'
            f'if [ "${{1:-}}" = "-m" ] && [ "${{2:-}}" = "venv" ]; then\n'
            f'    exec "{mock_py}" python3 "$@"\n'
            f"fi\n"
            f'if [ "${{1:-}}" = "-I" ] && [ "${{2:-}}" = "-m" ] && [ "${{3:-}}" = "venv" ]; then\n'
            f'    exec "{mock_py}" python3 "$@"\n'
            f"fi\n"
            f'if [ "${{1:-}}" = "-I" ] && [ "${{2:-}}" = "-c" ]; then\n'
            f'    case "${{3:-}}" in *ensurepip*) exec "{mock_py}" python3 "$@" ;; esac\n'
            f"fi\n"
            f'exec "{real_py}" "$@"\n',
            encoding="utf-8",
        )
        py_wrapper.chmod(0o755)

        for name, content in (
            ("systemctl", SYSTEMCTL_SHIM),
            ("sleep", SLEEP_SHIM),
            ("chown", CHOWN_SHIM),
            ("apt-get", APT_GET_SHIM),
            ("pkill", PKILL_SHIM),
            ("pgrep", PGREP_SHIM),
            ("crontab", CRONTAB_SHIM),
            ("curl", CURL_WRAPPER),
            ("runuser", RUNUSER_SHIM),
            ("uname", UNAME_SHIM),
        ):
            p = self.mock_bin / name
            p.write_text(content.replace("__TEST_ROOT__", str(self.tmp)), encoding="utf-8")
            p.chmod(0o755)

    def write_config(self, **kwargs):
        cfg_path = self.tmp / ".test-config.json"
        cur = json.loads(cfg_path.read_text(encoding="utf-8")) if cfg_path.exists() else {}
        cur.update(kwargs)
        cfg_path.write_text(json.dumps(cur, indent=2), encoding="utf-8")

    def build_env(self, extra=None):
        # Hermetic allowlist env — never copy os.environ wholesale
        env = {
            "PATH": f"{self.mock_bin}:/usr/local/bin:/usr/bin:/bin",
            "HOME": str(self.tmp / "home"),
            "LANG": "C.UTF-8",
            "LC_ALL": "C.UTF-8",
            "TMPDIR": str(self.tmp / "var/tmp"),
            "TEST_ROOT": str(self.tmp),
            "AF_PROC_ROOT": str(self.proc_root),
            "AF_JOB_SCRATCH_ROOT": str(self.scratch_root),
            "AETHERFLOW_MASTER_CREDS_FILE": str(self.tmp / "var/lib/aetherflow/.master.creds"),
            "AETHERFLOW_SKIP_ENV_FILES": "1",
            "LOCK_DIR": str(self.tmp / "install"),
            "AF_CHANGEDETECTION_READINESS_ATTEMPTS": "3",
        }
        if extra:
            env.update(extra)
        return env

    def run_script(self, script_path, env_extra=None, pass_fds=()):
        return subprocess.run(
            ["bash", str(script_path)],
            env=self.build_env(env_extra),
            capture_output=True,
            text=True,
            timeout=120,
            pass_fds=pass_fds,
        )

    def read_install_log(self):
        log_path = self.tmp / "var/log/aetherflow/install-changedetection.log"
        return log_path.read_text(encoding="utf-8") if log_path.exists() else ""

    def read_jsonl(self, rel_name):
        p = self.tmp / rel_name
        if not p.exists():
            return []
        return [json.loads(line) for line in p.read_text(encoding="utf-8").splitlines() if line.strip()]

    def read_pip_calls(self):
        return self.read_jsonl("pip.jsonl")

    def read_commands(self):
        return self.read_jsonl("commands.jsonl")

    def read_runuser_calls(self):
        return self.read_jsonl("runuser.jsonl")

    def read_seeder_calls(self):
        return self.read_jsonl("seeder-calls.jsonl")

    def clear_logs(self):
        for fname in ("commands.jsonl", "pip.jsonl", "build-envs.jsonl", "runuser.jsonl", "seeder-calls.jsonl"):
            p = self.tmp / fname
            if p.exists():
                p.unlink()

    def test_fresh_install_success(self):
        secret_pw = "SuperSecret-CDIO-Pass!42"
        # Pass an extra inherited FD to verify close_all_extra_fds closes it before runuser/pip children.
        r_fd, w_fd = os.pipe()
        try:
            os.set_inheritable(r_fd, True)
            res = self.run_script(self.installer, {"AF_PASS": secret_pw}, pass_fds=(r_fd,))
        finally:
            os.close(r_fd)
            os.close(w_fd)
        self.assertEqual(res.returncode, 0, msg=f"STDOUT:\n{res.stdout}\nSTDERR:\n{res.stderr}\nLOG:\n{self.read_install_log()}")

        # Runner contract: scratch root mode MUST remain 0700
        self.assertEqual(self.scratch_root.stat().st_mode & 0o777, 0o700)

        # Lock and version receipt written
        lock_file = self.tmp / "install/.changedetection.lock"
        self.assertTrue(lock_file.is_file())
        ver_file = self.tmp / "opt/changedetection/.af-version"
        self.assertEqual(ver_file.read_text(encoding="utf-8").strip(), "0.71.4")

        # Audit lockfile retained with PyPI sha256 hashes + locally-built feedgen wheel hash
        req_lock = self.tmp / "opt/changedetection/.af-requirements.lock"
        self.assertTrue(req_lock.is_file())
        lock_txt = req_lock.read_text(encoding="utf-8")
        self.assertIn("changedetection.io==0.71.4", lock_txt)
        self.assertIn("feedgen==1.0.0", lock_txt)
        fg_sdist_sha = hashlib.sha256(make_sdist_bytes("feedgen", "1.0.0")).hexdigest()
        self.assertIn(f"sha256:{fg_sdist_sha}", lock_txt)

        # Finding 2 & 8: verify EVERY pip invocation privilege, throwaway identity, timeout & flag invariant
        pip_calls = self.read_pip_calls()
        root_pip_ops = [c for c in pip_calls if c["effective_user"] == "root" and "--version" not in c["args"]]
        build_pip_ops = [c for c in pip_calls if c["effective_user"] == "changedetection-build"]
        svc_pip_ops = [c for c in pip_calls if c["effective_user"] == "changedetection"]
        self.assertEqual(len(root_pip_ops), 3, msg=f"Expected 3 root pip ops (build-tools, download, final install): {root_pip_ops}")
        self.assertEqual(len(build_pip_ops), 2, msg=f"Expected 2 throwaway build-user pip ops (dry-run, wheel): {build_pip_ops}")
        self.assertEqual(svc_pip_ops, [], msg=f"Service user 'changedetection' must NEVER run pip resolve/wheel: {svc_pip_ops}")

        for op in root_pip_ops:
            self.assertIn("--no-build-isolation", op["args"], msg=f"Root pip missing --no-build-isolation: {op}")
            self.assertIn("--only-binary=:all:", op["args"], msg=f"Root pip missing --only-binary=:all:: {op}")
            self.assertIn("--require-hashes", op["args"], msg=f"Root pip missing --require-hashes: {op}")
            self.assertIn("--no-deps", op["args"], msg=f"Root pip missing --no-deps: {op}")
            self.assertEqual(op["extra_fds"], [], msg=f"Leaked extra FDs to root pip: {op}")

        # Build backend installed first with bumped pinned versions (Finding 8) + --timeout (Finding 4)
        self.assertIn("setuptools==84.2.1", root_pip_ops[0]["req_content"])
        self.assertIn("wheel==0.48.0", root_pip_ops[0]["req_content"])
        self.assertIn("packaging==26.4", root_pip_ops[0]["req_content"])
        self.assertIn("--timeout", root_pip_ops[0]["args"])
        # Binary wheels downloaded once with --timeout
        self.assertIn("download", root_pip_ops[1]["args"])
        self.assertIn("--timeout", root_pip_ops[1]["args"])
        # Final install strictly offline from verified wheel dir
        self.assertIn("--no-index", root_pip_ops[2]["args"])
        self.assertIn("--find-links", root_pip_ops[2]["args"])

        # Throwaway build-user dry-run resolve & sdist wheel build
        dry_run_op = build_pip_ops[0]
        self.assertIn("--dry-run", dry_run_op["args"])
        self.assertIn("--timeout", dry_run_op["args"])
        self.assertIn("--no-build-isolation", dry_run_op["args"])
        self.assertIn("--only-binary=:all:", dry_run_op["args"])
        self.assertIn("--no-binary=feedgen,jstyleson", dry_run_op["args"])
        self.assertEqual(dry_run_op["extra_fds"], [])

        wheel_op = build_pip_ops[1]
        self.assertIn("wheel", wheel_op["args"])
        self.assertIn("--no-build-isolation", wheel_op["args"])
        self.assertIn("--no-deps", wheel_op["args"])
        self.assertIn("--no-index", wheel_op["args"])
        self.assertEqual(wheel_op["extra_fds"], [])
        # Sdist input path must live in a fresh root-owned sdist-in.* dir under UNPRIV_BUILD_ROOT, NOT inside work/
        self.assertIn("/sdist-in.", wheel_op["args"][-1])
        self.assertNotIn("/work/sdist-", wheel_op["args"][-1])

        # Throwaway build user created, killed, and removed cleanly
        state = json.loads((self.tmp / ".mock-state.json").read_text(encoding="utf-8"))
        self.assertTrue(state.get("created_build_user"))
        self.assertFalse(state.get("user_changedetection_build"))
        self.assertTrue(state.get("purged_build_user"))
        self.assertTrue(state.get("purged_build_group"))
        pkill_cmds = [c for c in self.read_commands() if c.get("cmd") == "pkill"]
        self.assertTrue(any("changedetection-build" in c["args"] for c in pkill_cmds))

        # runuser invoked for build user (resolve + wheel) and service user (seeder);
        # NONE used HOME/TMPDIR under root-0700 AF_JOB_SCRATCH_ROOT, and extra FDs were closed.
        ru_calls = self.read_runuser_calls()
        self.assertGreaterEqual(len(ru_calls), 3)
        for rc in ru_calls:
            self.assertIn(rc["user"], ("changedetection-build", "changedetection"))
            self.assertFalse(rc["HOME"].startswith(str(self.scratch_root)), msg=f"runuser HOME inside root-0700 scratch: {rc}")
            self.assertFalse(rc["TMPDIR"].startswith(str(self.scratch_root)), msg=f"runuser TMPDIR inside root-0700 scratch: {rc}")
            self.assertEqual(rc["extra_fds"], "", msg=f"Leaked extra FDs to runuser: {rc}")
        seeder_calls = [rc for rc in ru_calls if rc["user"] == "changedetection" and "/var/lib/changedetection/.af-seed." in rc["HOME"]]
        self.assertEqual(len(seeder_calls), 1, msg=f"Expected seeder HOME under data_dir/.af-seed.*: {ru_calls}")
        self.assertEqual(list((self.tmp / "var/lib/changedetection").glob(".af-seed.*")), [])

        # Finding 3: seeder stdin/env NEVER received plaintext password, only root-computed PBKDF2 hash
        seeder_logs = self.read_seeder_calls()
        self.assertEqual(len(seeder_logs), 1)
        self.assertNotIn(secret_pw, seeder_logs[0]["stdin"])
        self.assertNotIn(secret_pw, " ".join(seeder_logs[0]["env_args"]))
        seed_payload = json.loads(seeder_logs[0]["stdin"])
        self.assertNotIn("password", seed_payload)
        self.assertIn("password_hash", seed_payload)
        self.assertTrue(verify_pbkdf2_password(seed_payload["password_hash"], secret_pw))

        # Venv shebang & pyvenv.cfg relocated to final /opt/changedetection/venv
        ep_text = (self.tmp / "opt/changedetection/venv/bin/changedetection.py").read_text(encoding="utf-8")
        self.assertTrue(ep_text.startswith(f"#!{self.tmp}/opt/changedetection/venv/bin/python3\n"))
        self.assertNotIn(".changedetection-stage.", ep_text)
        pyvenv_txt = (self.tmp / "opt/changedetection/venv/pyvenv.cfg").read_text(encoding="utf-8")
        self.assertNotIn(".changedetection-stage.", pyvenv_txt)

        # Env file & systemd unit content + permissions
        env_file = self.tmp / "etc/changedetection/changedetection.env"
        self.assertEqual(env_file.stat().st_mode & 0o777, 0o640)
        env_txt = env_file.read_text(encoding="utf-8")
        self.assertIn("LISTEN_HOST=127.0.0.1", env_txt)
        self.assertIn("PORT=8461", env_txt)
        self.assertIn("USE_X_SETTINGS=1", env_txt)
        self.assertIn("USE_X_SETTINGS_TRUSTED_PROXIES=127.0.0.1,::1", env_txt)
        self.assertIn("ADD_WATCH_UI_BROWSER_BACKEND_DISABLED=true", env_txt)
        self.assertNotIn(secret_pw, env_txt)
        self.assertNotIn("SALTED_PASS", env_txt)

        unit_file = self.tmp / "etc/systemd/system/af-changedetection.service"
        unit_txt = unit_file.read_text(encoding="utf-8")
        self.assertIn("User=changedetection", unit_txt)
        self.assertIn("NoNewPrivileges=yes", unit_txt)
        self.assertIn("ProtectSystem=strict", unit_txt)
        self.assertIn("UMask=0077", unit_txt)
        self.assertIn(f"ExecStart={self.tmp}/opt/changedetection/venv/bin/changedetection.py -h ${{LISTEN_HOST}} -p ${{PORT}} -d ${{DATASTORE_DIR}}", unit_txt)
        self.assertNotIn(secret_pw, unit_txt)

        # Offline PBKDF2-HMAC-SHA256 salted password stored in changedetection.json matches root-computed hash
        cd_json = self.tmp / "var/lib/changedetection/changedetection.json"
        self.assertEqual(cd_json.stat().st_mode & 0o777, 0o600)
        doc = json.loads(cd_json.read_text(encoding="utf-8"))
        self.assertEqual(doc["settings"]["application"]["schema_version"], 36)
        stored_hash = doc["settings"]["application"]["password"]
        self.assertEqual(stored_hash, seed_payload["password_hash"])
        self.assertTrue(verify_pbkdf2_password(stored_hash, secret_pw))
        self.assertFalse(verify_pbkdf2_password(stored_hash, "wrong-password"))

        secret_txt = self.tmp / "var/lib/changedetection/secret.txt"
        self.assertEqual(secret_txt.stat().st_mode & 0o777, 0o600)
        self.assertGreaterEqual(len(secret_txt.read_text(encoding="utf-8").strip()), 32)

        # Ephemeral unpriv build dir and scratch work/post dirs cleaned up
        self.assertEqual(list((self.tmp / "var/tmp").glob("af-changedetection-build.*")), [])
        self.assertEqual(list(self.scratch_root.glob("changedetection-*")), [])

        # No secret leaked to logs, stdout, stderr, or build envs
        self.assertNotIn(secret_pw, res.stdout)
        self.assertNotIn(secret_pw, res.stderr)
        self.assertNotIn(secret_pw, self.read_install_log())
        for rec in self.read_jsonl("build-envs.jsonl"):
            self.assertFalse(rec["has_master_pass"])
            self.assertFalse(rec["has_config_pass"])
            self.assertFalse(rec["has_af_pass"])

    def test_sdist_preplanted_symlink_in_unpriv_work_cannot_overwrite_decoy(self):
        # Finding 1 (CRITICAL): mocked dry-run pip pre-plants UNPRIV_WORK/sdist-1/feedgen-1.0.0.tar.gz -> decoy.
        # Root must NEVER write into UNPRIV_WORK; decoy must remain completely untouched and install succeeds safely.
        decoy = self.tmp / "home/decoy-root-target.txt"
        decoy.write_text("UNTOUCHED-DECOY-SENTINEL\n", encoding="utf-8")
        decoy.chmod(0o644)
        self.write_config(plant_sdist_symlink_decoy=str(decoy))

        res = self.run_script(self.installer, {"AF_PASS": "SymlinkTest!1"})
        self.assertEqual(res.returncode, 0, msg=res.stderr + "\n" + self.read_install_log())
        self.assertEqual(decoy.read_text(encoding="utf-8"), "UNTOUCHED-DECOY-SENTINEL\n")
        self.assertEqual(decoy.stat().st_mode & 0o777, 0o644)

    def test_non_throwaway_build_user_refused(self):
        # Finding 2: if changedetection-build already exists with a non-throwaway home/shell, refuse cleanly.
        (self.tmp / ".mock-state.json").write_text(
            json.dumps({
                "user_changedetection_build": True,
                "group_changedetection_build": True,
                "build_user_home": "/home/realdev",
                "build_user_shell": "/bin/bash",
            }),
            encoding="utf-8",
        )
        res = self.run_script(self.installer, {"AF_PASS": "BuildUserRefuse!1"})
        self.assertNotEqual(res.returncode, 0)
        combined = res.stdout + res.stderr + self.read_install_log()
        self.assertIn("Refusing to reuse non-throwaway existing account", combined)
        self.assertFalse((self.tmp / "install/.changedetection.lock").exists())

    def test_tampered_pip_report_extra_package_markers_and_extras_refused(self):
        # Finding 2(c): tampered pip report with unreachable extra package, non-matching marker,
        # unrequested extra, or root requested_extras MUST fail closed before sdist build/install.
        cases = (
            ("extra-package", make_catalog("0.71.4", include_extra_pkg=True), "", "Refusing extra or unreachable packages"),
            ("non-matching-marker", make_catalog("0.71.4", include_win32_pkg=True), "", "Refusing extra or unreachable packages"),
            ("unrequested-extra", make_catalog("0.71.4", include_dev_extra_pkg=True), "", "Refusing extra or unreachable packages"),
            ("root-extras", make_catalog("0.71.4"), "report-root-extras", "Refusing extras on root package"),
        )
        for label, cat, fail_mode, expected_substr in cases:
            with self.subTest(case=label):
                self.clear_logs()
                log_p = self.tmp / "var/log/aetherflow/install-changedetection.log"
                if log_p.exists():
                    log_p.unlink()
                self.write_config(catalog=cat, failure=fail_mode)
                res = self.run_script(self.installer, {"AF_PASS": "GraphFail!1"})
                self.assertNotEqual(res.returncode, 0, msg=f"{label} should have failed")
                combined = res.stdout + res.stderr + self.read_install_log()
                self.assertIn(expected_substr, combined)
                wheel_calls = [c for c in self.read_pip_calls() if "wheel" in c["args"]]
                self.assertEqual(wheel_calls, [], msg=f"pip wheel must not run on tampered report ({label})")
                self.assertFalse((self.tmp / "install/.changedetection.lock").exists())
                state = json.loads((self.tmp / ".mock-state.json").read_text(encoding="utf-8"))
                self.assertFalse(state.get("user_changedetection_build"), msg="throwaway user must be cleaned on failure")

        # Positive check: an extra explicitly requested by a verified parent wheel (flask[async] -> asgiref) succeeds!
        self.clear_logs()
        self.write_config(catalog=make_catalog("0.71.4", include_flask_async_extra=True), failure="")
        res_ok = self.run_script(self.installer, {"AF_PASS": "GraphOk!1"})
        self.assertEqual(res_ok.returncode, 0, msg=res_ok.stderr + "\n" + self.read_install_log())

    def test_tampered_built_wheel_refused(self):
        # Finding 2(b): tampered built wheel (.pth added, .data/ added, .py modified, unexpected top-level) MUST fail closed.
        cases = (
            ("wheel-pth", "forbidden .pth file"),
            ("wheel-data", "forbidden .data directory"),
            ("wheel-tamper-py", "differs from root-verified sdist"),
            ("wheel-extra-top", "unexpected top-level"),
        )
        for fail_mode, expected_substr in cases:
            with self.subTest(failure_mode=fail_mode):
                self.clear_logs()
                log_p = self.tmp / "var/log/aetherflow/install-changedetection.log"
                if log_p.exists():
                    log_p.unlink()
                self.write_config(catalog=make_catalog("0.71.4", include_sdist=True), failure=fail_mode)
                res = self.run_script(self.installer, {"AF_PASS": "WhlTamper!1"})
                self.assertNotEqual(res.returncode, 0)
                combined = res.stdout + res.stderr + self.read_install_log()
                self.assertIn(expected_substr, combined)
                self.assertFalse((self.tmp / "install/.changedetection.lock").exists())
                # Final root pip install must NOT have run
                final_installs = [
                    c for c in self.read_pip_calls()
                    if c["effective_user"] == "root" and "--find-links" in c["args"]
                ]
                self.assertEqual(final_installs, [])
                state = json.loads((self.tmp / ".mock-state.json").read_text(encoding="utf-8"))
                self.assertFalse(state.get("user_changedetection_build"))

    def test_oversized_report_and_built_wheel_refused(self):
        # Finding 2(a): oversized pip report (>16 MB) and oversized built wheel (>32 MB) MUST fail closed.
        for fail_mode in ("report-oversized", "wheel-oversized"):
            with self.subTest(failure_mode=fail_mode):
                self.clear_logs()
                log_p = self.tmp / "var/log/aetherflow/install-changedetection.log"
                if log_p.exists():
                    log_p.unlink()
                self.write_config(catalog=make_catalog("0.71.4", include_sdist=True), failure=fail_mode)
                res = self.run_script(self.installer, {"AF_PASS": "OversizeFail!1"})
                self.assertNotEqual(res.returncode, 0)
                combined = res.stdout + res.stderr + self.read_install_log()
                self.assertIn("exceeds size limit", combined)
                self.assertFalse((self.tmp / "install/.changedetection.lock").exists())

    def test_seeder_never_receives_plaintext_or_hash_when_datastore_exists(self):
        # Finding 3: plaintext NEVER sent to seeder; when datastore already exists and no rotation requested,
        # NO password or password-derived hash is sent at all.
        pw1 = "MasterHostSecret!77"
        res1 = self.run_script(self.installer, {"AF_PASS": pw1})
        self.assertEqual(res1.returncode, 0, msg=res1.stderr + "\n" + self.read_install_log())
        seeder1 = self.read_seeder_calls()
        self.assertEqual(len(seeder1), 1)
        self.assertNotIn(pw1, seeder1[0]["stdin"])
        p1 = json.loads(seeder1[0]["stdin"])
        self.assertNotIn("password", p1)
        self.assertIn("password_hash", p1)

        # Update over existing datastore with MASTER_PASS + AF_PASS in env (keep_existing, no rotation)
        self.clear_logs()
        res2 = self.run_script(
            self.installer,
            {"AF_PACKAGE_ACTION": "update", "AF_PASS": "AnotherSecret!88", "MASTER_PASS": "HostMaster!99"},
        )
        self.assertEqual(res2.returncode, 0, msg=res2.stderr + "\n" + self.read_install_log())
        seeder2 = self.read_seeder_calls()
        self.assertEqual(len(seeder2), 1)
        self.assertNotIn("AnotherSecret!88", seeder2[0]["stdin"])
        self.assertNotIn("HostMaster!99", seeder2[0]["stdin"])
        p2 = json.loads(seeder2[0]["stdin"])
        self.assertNotIn("password", p2)
        self.assertNotIn("password_hash", p2, msg=f"No password_hash may be sent when datastore already exists: {p2}")

    def test_preflight_and_remover_sweep_stale_artifacts_and_skip_symlinks(self):
        # Finding 4: installer preflight and remover sweep stale build/work/stage/.af-seed dirs and
        # throwaway build user while never following symlinks.
        decoy_dir = self.tmp / "home/decoy-stale-target"
        decoy_dir.mkdir(parents=True, exist_ok=True)
        (decoy_dir / "keep.txt").write_text("KEEP", encoding="utf-8")

        stale_build = self.tmp / "var/tmp/af-changedetection-build.stale1"
        stale_work = self.scratch_root / "changedetection-work.stale1"
        stale_stage = self.tmp / "opt/.changedetection-stage.stale1"
        stale_build.mkdir(parents=True)
        stale_work.mkdir(parents=True)
        stale_stage.mkdir(parents=True)
        (stale_build / "junk").write_text("x", encoding="utf-8")

        # Symlink matching stale prefix must NOT delete decoy target
        stale_link = self.tmp / "var/tmp/af-changedetection-build.symlink"
        os.symlink(decoy_dir, stale_link)

        # Leftover throwaway build user
        (self.tmp / ".mock-state.json").write_text(
            json.dumps({
                "user_changedetection_build": True,
                "group_changedetection_build": True,
                "build_user_home": "/nonexistent",
                "build_user_shell": "/usr/sbin/nologin",
            }),
            encoding="utf-8",
        )

        res1 = self.run_script(self.installer, {"AF_PASS": "SweepPass!1"})
        self.assertEqual(res1.returncode, 0, msg=res1.stderr + "\n" + self.read_install_log())
        self.assertFalse(stale_build.exists())
        self.assertFalse(stale_work.exists())
        self.assertFalse(stale_stage.exists())
        self.assertTrue((decoy_dir / "keep.txt").is_file(), msg="Symlink target must never be deleted during sweep")

        # Now plant stale artifacts again (incl. .af-seed.* inside data_dir) and verify remover sweeps all of them
        stale_build2 = self.tmp / "var/tmp/af-changedetection-build.stale2"
        stale_work2 = self.scratch_root / "changedetection-post.stale2"
        stale_stage2 = self.tmp / "opt/.changedetection-stage.stale2"
        stale_seed2 = self.tmp / "var/lib/changedetection/.af-seed.stale2"
        for d in (stale_build2, stale_work2, stale_stage2, stale_seed2):
            d.mkdir(parents=True)
        state = json.loads((self.tmp / ".mock-state.json").read_text(encoding="utf-8"))
        state["user_changedetection_build"] = True
        state["group_changedetection_build"] = True
        (self.tmp / ".mock-state.json").write_text(json.dumps(state), encoding="utf-8")

        res_rm = self.run_script(self.remover)
        self.assertEqual(res_rm.returncode, 0, msg=res_rm.stderr)
        self.assertFalse(stale_build2.exists())
        self.assertFalse(stale_work2.exists())
        self.assertFalse(stale_stage2.exists())
        self.assertFalse(stale_seed2.exists())
        self.assertTrue((decoy_dir / "keep.txt").is_file())
        state_after = json.loads((self.tmp / ".mock-state.json").read_text(encoding="utf-8"))
        self.assertFalse(state_after.get("user_changedetection_build"))

    def test_fresh_install_pure_wheel_skips_sdist_wheel_build(self):
        self.write_config(catalog=make_catalog("0.71.4", include_sdist=False))
        res = self.run_script(self.installer, {"AF_PASS": "PureWheelPass!1"})
        self.assertEqual(res.returncode, 0, msg=res.stderr + "\n" + self.read_install_log())
        pip_calls = self.read_pip_calls()
        wheel_calls = [c for c in pip_calls if "wheel" in c["args"] and "--version" not in c["args"]]
        self.assertEqual(wheel_calls, [])
        root_installs = [c for c in pip_calls if c["effective_user"] == "root" and "install" in c["args"]]
        self.assertEqual(len(root_installs), 2)
        for c in root_installs:
            self.assertIn("--only-binary=:all:", c["args"])
            self.assertIn("--require-hashes", c["args"])
            self.assertIn("--no-build-isolation", c["args"])

    def test_sdist_hash_mismatch_fails_before_build_and_rogue_sdist_refused(self):
        # 1. Sdist hash mismatch MUST fail BEFORE `pip wheel` is invoked
        self.write_config(failure="sdist-hash-mismatch", catalog=make_catalog("0.71.4", include_sdist=True))
        res1 = self.run_script(self.installer, {"AF_PASS": "SdistFail!1"})
        self.assertNotEqual(res1.returncode, 0)
        combined1 = res1.stdout + res1.stderr + self.read_install_log()
        self.assertIn("Sdist hash verification failed before build", combined1)
        wheel_calls = [c for c in self.read_pip_calls() if "wheel" in c["args"]]
        self.assertEqual(wheel_calls, [], msg="pip wheel must NEVER run when sdist SHA-256 mismatches!")
        self.assertFalse((self.tmp / "install/.changedetection.lock").exists())

        # 2. Non-allowlisted sdist MUST fail closed
        self.clear_logs()
        self.write_config(failure="", catalog=make_catalog("0.71.4", include_sdist=True, include_rogue_sdist=True))
        res2 = self.run_script(self.installer, {"AF_PASS": "RogueSdist!1"})
        self.assertNotEqual(res2.returncode, 0)
        combined2 = res2.stdout + res2.stderr + self.read_install_log()
        self.assertIn("Refusing non-allowlisted sdist", combined2)
        wheel_calls2 = [c for c in self.read_pip_calls() if "wheel" in c["args"]]
        self.assertEqual(wheel_calls2, [])

        # 3. Allowlisted jstyleson sdist builds cleanly as throwaway build user
        self.clear_logs()
        self.write_config(failure="", catalog=make_catalog("0.71.4", include_sdist=True, include_jstyleson=True))
        res3 = self.run_script(self.installer, {"AF_PASS": "BothSdists!1"})
        self.assertEqual(res3.returncode, 0, msg=res3.stderr + "\n" + self.read_install_log())
        wheel_calls3 = [c for c in self.read_pip_calls() if "wheel" in c["args"]]
        self.assertEqual(len(wheel_calls3), 2)
        for wc in wheel_calls3:
            self.assertEqual(wc["effective_user"], "changedetection-build")

    def test_preflights_fail_before_apt_get(self):
        # 1. Python 3.10 (Ubuntu 22.04 unsupported)
        marker_py = self.tmp / ".mock-py-310"
        marker_py.write_text("1", encoding="utf-8")
        try:
            self.clear_logs()
            res = self.run_script(self.installer, {"AF_PASS": "PrePass!1"})
            self.assertNotEqual(res.returncode, 0)
            combined = res.stdout + res.stderr + self.read_install_log()
            self.assertIn("Ubuntu 22.04", combined)
            self.assertIn("3.11+", combined)
            apt_calls = [c for c in self.read_commands() if c.get("cmd") == "apt-get"]
            self.assertEqual(apt_calls, [], msg="apt-get must not run on unsupported Python version")
        finally:
            marker_py.unlink()

        # 2. Unsupported CPU architecture
        marker_arch = self.tmp / ".mock-arch"
        marker_arch.write_text("armv7l\n", encoding="utf-8")
        try:
            self.clear_logs()
            res = self.run_script(self.installer, {"AF_PASS": "PrePass!1"})
            self.assertNotEqual(res.returncode, 0)
            combined = res.stdout + res.stderr + self.read_install_log()
            self.assertIn("Unsupported CPU architecture", combined)
            self.assertEqual([c for c in self.read_commands() if c.get("cmd") == "apt-get"], [])
        finally:
            marker_arch.unlink()

        # 3. Non-concrete AF_TARGET_VERSION
        self.clear_logs()
        res = self.run_script(self.installer, {"AF_PASS": "PrePass!1", "AF_TARGET_VERSION": "latest"})
        self.assertNotEqual(res.returncode, 0)
        combined = res.stdout + res.stderr + self.read_install_log()
        self.assertIn("non-concrete", combined.lower())
        self.assertEqual([c for c in self.read_commands() if c.get("cmd") == "apt-get"], [])

        # 4. Hostname bind address rejected before apt-get
        self.clear_logs()
        res = self.run_script(self.installer, {"AF_PASS": "PrePass!1", "AF_BIND_ADDRESS": "example.local"})
        self.assertNotEqual(res.returncode, 0)
        combined = res.stdout + res.stderr + self.read_install_log()
        self.assertIn("Invalid bind address", combined)
        self.assertEqual([c for c in self.read_commands() if c.get("cmd") == "apt-get"], [])

        # 5. Symlinked managed directory rejected before apt-get
        decoy_dir = self.tmp / "home/decoy-data"
        decoy_dir.mkdir(parents=True, exist_ok=True)
        data_link = self.tmp / "var/lib/changedetection"
        os.symlink(decoy_dir, data_link)
        try:
            self.clear_logs()
            res = self.run_script(self.installer, {"AF_PASS": "PrePass!1"})
            self.assertNotEqual(res.returncode, 0)
            combined = res.stdout + res.stderr + self.read_install_log()
            self.assertIn("symlink", combined.lower())
            self.assertEqual([c for c in self.read_commands() if c.get("cmd") == "apt-get"], [])
        finally:
            data_link.unlink()

        # 6. Fresh install over existing datastore rejected BEFORE apt-get
        data_dir = self.tmp / "var/lib/changedetection"
        data_dir.mkdir(parents=True, exist_ok=True)
        (data_dir / "changedetection.json").write_text(
            json.dumps({"settings": {"application": {"password": "existing"}}}),
            encoding="utf-8",
        )
        self.clear_logs()
        res = self.run_script(self.installer, {"AF_PASS": "NewPass123!"})
        self.assertNotEqual(res.returncode, 0)
        combined = res.stdout + res.stderr + self.read_install_log()
        self.assertIn("already-initialized datastore", combined)
        self.assertEqual([c for c in self.read_commands() if c.get("cmd") == "apt-get"], [])
        self.assertFalse((self.tmp / "install/.changedetection.lock").exists())

    def test_fresh_install_fails_without_credentials(self):
        res = self.run_script(self.installer)
        self.assertNotEqual(res.returncode, 0)
        combined = res.stdout + res.stderr + self.read_install_log()
        self.assertIn("AF_CHANGEDETECTION_ALLOW_NO_PASSWORD=1", combined)
        self.assertFalse((self.tmp / "install/.changedetection.lock").exists())
        self.assertFalse((self.tmp / "opt/changedetection").exists())
        self.assertEqual(self.read_pip_calls(), [])

    def test_fresh_install_opt_in_no_password(self):
        res = self.run_script(self.installer, {"AF_CHANGEDETECTION_ALLOW_NO_PASSWORD": "1"})
        self.assertEqual(res.returncode, 0, msg=res.stderr + "\n" + self.read_install_log())
        combined = res.stdout + res.stderr + self.read_install_log()
        self.assertIn("AF_CHANGEDETECTION_ALLOW_NO_PASSWORD=1", combined)
        doc = json.loads((self.tmp / "var/lib/changedetection/changedetection.json").read_text(encoding="utf-8"))
        self.assertIs(doc["settings"]["application"]["password"], False)
        self.assertTrue((self.tmp / "install/.changedetection.lock").is_file())

    def test_lan_bind_address_and_localhost_mapping(self):
        # 1. LAN bind address 192.168.1.10 (fake /proc/net/tcp hex 0A01A8C0) succeeds on install & retained update
        res1 = self.run_script(self.installer, {"AF_PASS": "LanPass!1", "AF_BIND_ADDRESS": "192.168.1.10"})
        self.assertEqual(res1.returncode, 0, msg=res1.stderr + "\n" + self.read_install_log())
        env_txt = (self.tmp / "etc/changedetection/changedetection.env").read_text(encoding="utf-8")
        self.assertIn("LISTEN_HOST=192.168.1.10", env_txt)
        proc_tcp = (self.proc_root / "net/tcp").read_text(encoding="utf-8")
        self.assertIn("0A01A8C0:210D", proc_tcp)

        # Retained update without AF_BIND_ADDRESS keeps 192.168.1.10 and passes readiness + listener ownership
        res2 = self.run_script(self.installer, {"AF_PACKAGE_ACTION": "update"})
        self.assertEqual(res2.returncode, 0, msg=res2.stderr + "\n" + self.read_install_log())
        self.assertIn("LISTEN_HOST=192.168.1.10", (self.tmp / "etc/changedetection/changedetection.env").read_text(encoding="utf-8"))

        # 2. localhost maps to 127.0.0.1 for bind and curl probe (never curls http://localhost:...)
        self.clear_logs()
        res3 = self.run_script(self.installer, {"AF_PACKAGE_ACTION": "update", "AF_BIND_ADDRESS": "localhost"})
        self.assertEqual(res3.returncode, 0, msg=res3.stderr + "\n" + self.read_install_log())
        self.assertIn("LISTEN_HOST=127.0.0.1", (self.tmp / "etc/changedetection/changedetection.env").read_text(encoding="utf-8"))
        curl_cmds = [c for c in self.read_commands() if c.get("cmd") == "curl"]
        for c in curl_cmds:
            self.assertFalse(any("http://localhost:" in a for a in c["args"]), msg=f"curl must use 127.0.0.1 not localhost: {c}")

    def test_seeder_fails_closed_on_missing_store_and_swallowed_commit(self):
        # 1. Missing changedetectionio.store in venv fails closed (no fallback)
        self.write_config(failure="missing-upstream-store")
        res1 = self.run_script(self.installer, {"AF_PASS": "SeedFail!1"})
        self.assertNotEqual(res1.returncode, 0)
        combined1 = res1.stdout + res1.stderr + self.read_install_log()
        self.assertIn("unable to import changedetectionio.store", combined1)
        self.assertFalse((self.tmp / "install/.changedetection.lock").exists())
        self.assertFalse((self.tmp / "var/lib/changedetection").exists())

        # 2. Upstream commit() silently swallowing write error fails closed via post-commit re-read verification
        self.write_config(failure="commit-swallow-error")
        res2 = self.run_script(self.installer, {"AF_PASS": "SeedFail!2"})
        self.assertNotEqual(res2.returncode, 0)
        combined2 = res2.stdout + res2.stderr + self.read_install_log()
        self.assertIn("did not verify against the newly seeded password after commit()", combined2)
        self.assertFalse((self.tmp / "install/.changedetection.lock").exists())
        self.assertFalse((self.tmp / "var/lib/changedetection").exists())

    def test_salted_pass_override_and_rotation_refusal(self):
        # Fresh install with no datastore password, then operator enables SALTED_PASS in env file
        res1 = self.run_script(self.installer, {"AF_CHANGEDETECTION_ALLOW_NO_PASSWORD": "1"})
        self.assertEqual(res1.returncode, 0, msg=res1.stderr + "\n" + self.read_install_log())
        env_file = self.tmp / "etc/changedetection/changedetection.env"
        with env_file.open("a", encoding="utf-8") as fh:
            fh.write("SALTED_PASS=dGVzdC1zYWx0ZWQtcGFzcy1oYXNo\n")

        # Update with SALTED_PASS set MUST treat auth as enabled and succeed without rollback
        res2 = self.run_script(self.installer, {"AF_PACKAGE_ACTION": "update"})
        self.assertEqual(res2.returncode, 0, msg=res2.stderr + "\n" + self.read_install_log())
        self.assertIn("SALTED_PASS=dGVzdC1zYWx0ZWQtcGFzcy1oYXNo", env_file.read_text(encoding="utf-8"))

        # Rotation request while SALTED_PASS is set MUST refuse with clear guidance before apt-get
        self.clear_logs()
        res3 = self.run_script(self.installer, {"AF_PACKAGE_ACTION": "update", "AF_CONFIG_PASS": "AttemptRotate!1"})
        self.assertNotEqual(res3.returncode, 0)
        combined3 = res3.stdout + res3.stderr + self.read_install_log()
        self.assertIn("SALTED_PASS controls login; remove it to rotate", combined3)
        self.assertEqual([c for c in self.read_commands() if c.get("cmd") == "apt-get"], [])

    def test_update_preserves_datastore_secrets_port_and_skips_bulk_history(self):
        pw1 = "InitialStrongPass!1"
        res1 = self.run_script(self.installer, {"AF_PASS": pw1, "AF_APP_PORT": "8499"})
        self.assertEqual(res1.returncode, 0, msg=res1.stderr)

        # Plant custom env var, watch JSON metadata, history.txt, and large bulk snapshot
        env_file = self.tmp / "etc/changedetection/changedetection.env"
        with env_file.open("a", encoding="utf-8") as fh:
            fh.write("CUSTOM_OPERATOR_FLAG=keep-me\n")

        watch_uuid = "11111111-2222-3333-4444-555555555555"
        watch_dir = self.tmp / "var/lib/changedetection" / watch_uuid
        watch_dir.mkdir(parents=True, exist_ok=True)
        (watch_dir / "watch.json").write_text(json.dumps({"url": "https://example.org"}), encoding="utf-8")
        (watch_dir / "history.txt").write_text("1700000000,1700000000.txt\n", encoding="utf-8")
        (watch_dir / "1700000000.txt").write_text("BULK_HISTORY_SHOULD_NOT_BE_COPIED" * 100, encoding="utf-8")

        orig_hash = json.loads((self.tmp / "var/lib/changedetection/changedetection.json").read_text(encoding="utf-8"))["settings"]["application"]["password"]
        orig_secret = (self.tmp / "var/lib/changedetection/secret.txt").read_text(encoding="utf-8")

        # Update to 0.71.5 WITHOUT AF_APP_PORT and with inherited AF_PASS (must NOT rotate password or change port)
        self.write_config(latest_version="0.71.5", catalog=make_catalog("0.71.5", include_sdist=True))
        res2 = self.run_script(
            self.installer,
            {"AF_PACKAGE_ACTION": "update", "AF_PASS": "DifferentInheritedPass!2"},
        )
        self.assertEqual(res2.returncode, 0, msg=res2.stderr + "\n" + self.read_install_log())

        self.assertEqual((self.tmp / "opt/changedetection/.af-version").read_text(encoding="utf-8").strip(), "0.71.5")
        self.assertIn("PORT=8499", env_file.read_text(encoding="utf-8"))
        self.assertIn("CUSTOM_OPERATOR_FLAG=keep-me", env_file.read_text(encoding="utf-8"))
        new_doc = json.loads((self.tmp / "var/lib/changedetection/changedetection.json").read_text(encoding="utf-8"))
        self.assertEqual(new_doc["settings"]["application"]["password"], orig_hash)
        self.assertEqual((self.tmp / "var/lib/changedetection/secret.txt").read_text(encoding="utf-8"), orig_secret)
        self.assertTrue((watch_dir / "1700000000.txt").is_file())

        # Verify snapshot captured watch.json, history.txt, and secret.txt, NOT bulk snapshot 1700000000.txt
        backups = list((self.tmp / "opt").glob("changedetection.af-backup.*"))
        self.assertTrue(backups)
        update_backups = []
        for b in backups:
            manifest_path = b / "datastore-json-snapshot/manifest.json"
            if manifest_path.is_file():
                manifest = json.loads(manifest_path.read_text(encoding="utf-8"))
                if manifest.get("existed") is True:
                    update_backups.append(b)
        self.assertEqual(len(update_backups), 1, msg=f"Expected 1 update backup with existed=true, found {update_backups}")
        snap_files = update_backups[0] / "datastore-json-snapshot/files"
        self.assertTrue((snap_files / "secret.txt").is_file())
        self.assertTrue((snap_files / watch_uuid / "watch.json").is_file())
        self.assertTrue((snap_files / watch_uuid / "history.txt").is_file())
        self.assertFalse((snap_files / watch_uuid / "1700000000.txt").exists())

        # Explicit AF_APP_PORT override on update MUST apply
        res3 = self.run_script(
            self.installer,
            {"AF_PACKAGE_ACTION": "update", "AF_APP_PORT": "8510"},
        )
        self.assertEqual(res3.returncode, 0, msg=res3.stderr)
        self.assertIn("PORT=8510", env_file.read_text(encoding="utf-8"))

    def test_update_password_rotation_policy(self):
        pw1 = "OrigPass!1"
        res1 = self.run_script(self.installer, {"AF_PASS": pw1})
        self.assertEqual(res1.returncode, 0, msg=res1.stderr)
        cd_json = self.tmp / "var/lib/changedetection/changedetection.json"
        h1 = json.loads(cd_json.read_text(encoding="utf-8"))["settings"]["application"]["password"]

        # AF_KEEP_EXISTING_SECRETS=1 blocks rotation even if AF_CONFIG_PASS is set
        res2 = self.run_script(
            self.installer,
            {"AF_PACKAGE_ACTION": "update", "AF_KEEP_EXISTING_SECRETS": "1", "AF_CONFIG_PASS": "BlockedRot!2"},
        )
        self.assertEqual(res2.returncode, 0, msg=res2.stderr)
        self.assertEqual(json.loads(cd_json.read_text(encoding="utf-8"))["settings"]["application"]["password"], h1)

        # Explicit AF_CONFIG_PASS without AF_KEEP_EXISTING_SECRETS rotates password
        pw2 = "ExplicitRotated!2"
        res3 = self.run_script(
            self.installer,
            {"AF_PACKAGE_ACTION": "update", "AF_CONFIG_PASS": pw2},
        )
        self.assertEqual(res3.returncode, 0, msg=res3.stderr)
        h2 = json.loads(cd_json.read_text(encoding="utf-8"))["settings"]["application"]["password"]
        self.assertNotEqual(h2, h1)
        self.assertTrue(verify_pbkdf2_password(h2, pw2))

        # AF_FORCE_PASSWORD_ROTATION=1 with AF_PASS rotates password
        pw3 = "ForcedRotated!3"
        res4 = self.run_script(
            self.installer,
            {"AF_PACKAGE_ACTION": "update", "AF_FORCE_PASSWORD_ROTATION": "1", "AF_PASS": pw3},
        )
        self.assertEqual(res4.returncode, 0, msg=res4.stderr)
        h3 = json.loads(cd_json.read_text(encoding="utf-8"))["settings"]["application"]["password"]
        self.assertNotEqual(h3, h2)
        self.assertTrue(verify_pbkdf2_password(h3, pw3))

    def test_reinstall_and_retained_uninstall_lifecycle(self):
        pw1 = "RetainedPass!1"
        res1 = self.run_script(self.installer, {"AF_PASS": pw1})
        self.assertEqual(res1.returncode, 0, msg=res1.stderr)
        cd_json = self.tmp / "var/lib/changedetection/changedetection.json"
        h1 = json.loads(cd_json.read_text(encoding="utf-8"))["settings"]["application"]["password"]

        # Action=reinstall preserves datastore and secrets
        res_re = self.run_script(self.installer, {"AF_PACKAGE_ACTION": "reinstall", "AF_KEEP_EXISTING_SECRETS": "1"})
        self.assertEqual(res_re.returncode, 0, msg=res_re.stderr)
        self.assertEqual(json.loads(cd_json.read_text(encoding="utf-8"))["settings"]["application"]["password"], h1)

        # Default uninstall (DELETE_DATA=false) retains data, config, and user
        res_rm = self.run_script(self.remover)
        self.assertEqual(res_rm.returncode, 0, msg=res_rm.stderr)
        self.assertFalse((self.tmp / "install/.changedetection.lock").exists())
        self.assertTrue((self.tmp / "install/.changedetection.retained").is_file())
        self.assertFalse((self.tmp / "opt/changedetection").exists())
        self.assertFalse((self.tmp / "etc/systemd/system/af-changedetection.service").exists())
        self.assertTrue(cd_json.is_file())
        self.assertTrue((self.tmp / "etc/changedetection/changedetection.env").is_file())
        state = json.loads((self.tmp / ".mock-state.json").read_text(encoding="utf-8"))
        self.assertTrue(state["user_changedetection"])

        # Re-installing over retained data succeeds without "already exists" failure and preserves password
        res_reinstall = self.run_script(self.installer, {"AF_PASS": "OtherPassIgnored!9"})
        self.assertEqual(res_reinstall.returncode, 0, msg=res_reinstall.stderr + "\n" + self.read_install_log())
        self.assertTrue((self.tmp / "install/.changedetection.lock").is_file())
        self.assertEqual(json.loads(cd_json.read_text(encoding="utf-8"))["settings"]["application"]["password"], h1)

    def test_delete_data_purge(self):
        res1 = self.run_script(self.installer, {"AF_PASS": "PurgePass!1"})
        self.assertEqual(res1.returncode, 0, msg=res1.stderr)
        res2 = self.run_script(self.installer, {"AF_PACKAGE_ACTION": "update"})
        self.assertEqual(res2.returncode, 0, msg=res2.stderr)
        self.assertTrue(list((self.tmp / "opt").glob("changedetection.af-backup.*")))

        res_purge = self.run_script(self.remover, {"DELETE_DATA": "true"})
        self.assertEqual(res_purge.returncode, 0, msg=res_purge.stderr)
        self.assertFalse((self.tmp / "install/.changedetection.lock").exists())
        self.assertFalse((self.tmp / "opt/changedetection").exists())
        self.assertFalse((self.tmp / "var/lib/changedetection").exists())
        self.assertFalse((self.tmp / "etc/changedetection").exists())
        self.assertEqual(list((self.tmp / "opt").glob("changedetection.af-backup.*")), [])
        state = json.loads((self.tmp / ".mock-state.json").read_text(encoding="utf-8"))
        self.assertTrue(state.get("purged_user"))
        self.assertTrue(state.get("purged_group"))

    def test_checksum_mismatch_and_missing_digest_fail_closed(self):
        for failure_mode, expected_substr in (
            ("pypi-hash-mismatch", "SHA-256 mismatch"),
            ("pypi-missing-digest", "missing digests.sha256"),
            ("report-bad-host", "outside https://files.pythonhosted.org/"),
            ("report-yanked", "Refusing yanked distribution"),
        ):
            with self.subTest(failure_mode=failure_mode):
                self.write_config(failure=failure_mode)
                res = self.run_script(self.installer, {"AF_PASS": "CheckPass!1"})
                self.assertNotEqual(res.returncode, 0)
                combined = res.stdout + res.stderr + self.read_install_log()
                self.assertIn(expected_substr, combined)
                self.assertFalse((self.tmp / "install/.changedetection.lock").exists())

    def test_mock_failure_modes_and_pypi_fallback(self):
        # 1. pypi-top-offline: warns and falls back cleanly to pinned 0.71.4
        self.write_config(
            failure="pypi-top-offline",
            latest_version="0.71.9",
            catalog=make_catalog("0.71.4", include_sdist=True),
        )
        res_off = self.run_script(self.installer, {"AF_PASS": "OfflineTop!1"})
        self.assertEqual(res_off.returncode, 0, msg=res_off.stderr + "\n" + self.read_install_log())
        combined_off = res_off.stdout + res_off.stderr + self.read_install_log()
        self.assertIn("falling back to pinned 0.71.4", combined_off)
        self.assertEqual((self.tmp / "opt/changedetection/.af-version").read_text(encoding="utf-8").strip(), "0.71.4")

        # Purge so subsequent negative subtests run cleanly on fresh state
        self.write_config(failure="")
        self.assertEqual(self.run_script(self.remover, {"DELETE_DATA": "true"}).returncode, 0)

        # 2. All negative failure modes with specific error assertions & no lock
        cases = (
            ("auth-gate-open", "failed authentication enforcement check on /"),
            ("foreign-after-start", "not exclusively owned by active af-changedetection.service"),
            ("venv", "mock venv creation failure"),
            ("pip-install", "mock pip install failure"),
            ("pip-dry-run", "Unprivileged pip dependency resolution failed"),
            ("pypi-release-yanked", "Target PyPI release is yanked"),
            ("restart", "systemctl"),
        )
        for failure_mode, expected_substr in cases:
            with self.subTest(failure_mode=failure_mode):
                self.write_config(
                    failure=failure_mode,
                    latest_version="0.71.4",
                    catalog=make_catalog("0.71.4", include_sdist=True),
                )
                log_p = self.tmp / "var/log/aetherflow/install-changedetection.log"
                if log_p.exists():
                    log_p.unlink()
                res = self.run_script(self.installer, {"AF_PASS": "NegMode!1"})
                self.assertNotEqual(res.returncode, 0)
                combined = res.stdout + res.stderr + self.read_install_log()
                if failure_mode == "restart":
                    self.assertIn("Starting af-changedetection.service", combined)
                else:
                    self.assertIn(expected_substr, combined)
                self.assertFalse((self.tmp / "install/.changedetection.lock").exists())
                self.assertFalse((self.tmp / "opt/changedetection").exists())
                self.assertFalse((self.tmp / "var/lib/changedetection").exists())

    def test_pypi_metadata_wall_clock_budget_starts_at_verification_loop(self):
        # 1. Slow build-tools fetch BEFORE verification loop must NOT consume the 1s verification budget (Finding 4)
        self.write_config(failure="slow-build-tools-only")
        res_ok = self.run_script(
            self.installer,
            {"AF_PASS": "BudgetOk!1", "AF_CHANGEDETECTION_PYPI_BUDGET_SECS": "2"},
        )
        self.assertEqual(res_ok.returncode, 0, msg=res_ok.stderr + "\n" + self.read_install_log())
        self.assertEqual(self.run_script(self.remover, {"DELETE_DATA": "true"}).returncode, 0)

        # 2. Slow verification loop exceeding budget MUST fail closed
        self.write_config(failure="pypi-budget-exceeded")
        res = self.run_script(
            self.installer,
            {"AF_PASS": "BudgetPass!1", "AF_CHANGEDETECTION_PYPI_BUDGET_SECS": "1"},
        )
        self.assertNotEqual(res.returncode, 0)
        combined = res.stdout + res.stderr + self.read_install_log()
        self.assertIn("wall-clock budget", combined)
        self.assertFalse((self.tmp / "install/.changedetection.lock").exists())

    def test_readiness_failure_rolls_back_fresh_update_history_txt_and_cleans_artifacts(self):
        # 1. Failed FRESH install removes /var/lib/changedetection entirely (no leftover default watches / secret.txt)
        self.write_config(failure="readiness")
        res_fail = self.run_script(self.installer, {"AF_PASS": "FreshFail!1"})
        self.assertNotEqual(res_fail.returncode, 0)
        combined = res_fail.stdout + res_fail.stderr + self.read_install_log()
        self.assertIn("did not become ready", combined)
        self.assertFalse((self.tmp / "install/.changedetection.lock").exists())
        self.assertFalse((self.tmp / "opt/changedetection").exists())
        self.assertFalse((self.tmp / "var/lib/changedetection").exists(), msg="Failed fresh install must remove /var/lib/changedetection entirely")

        # 2. Retry fresh install immediately succeeds cleanly on 0.71.4
        self.write_config(failure="", latest_version="0.71.4", catalog=make_catalog("0.71.4"))
        res_ok = self.run_script(self.installer, {"AF_PASS": "RollbackPass!1"})
        self.assertEqual(res_ok.returncode, 0, msg=res_ok.stderr + "\n" + self.read_install_log())
        data_dir = self.tmp / "var/lib/changedetection"
        cd_json = data_dir / "changedetection.json"

        # Plant <uuid>/history.txt to verify Finding 5 rollback restoration after simulated update_25 mutation
        watch_uuid = "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee"
        wdir = data_dir / watch_uuid
        wdir.mkdir(parents=True, exist_ok=True)
        (wdir / "watch.json").write_text(json.dumps({"url": "https://example.net"}), encoding="utf-8")
        orig_history = b"1700000001,1700000001.txt\n1700000002,1700000002.txt\n"
        (wdir / "history.txt").write_bytes(orig_history)

        orig_json_bytes = cd_json.read_bytes()
        orig_secret = (data_dir / "secret.txt").read_bytes()
        orig_env = (self.tmp / "etc/changedetection/changedetection.env").read_bytes()
        orig_uuids = {p.name for p in data_dir.iterdir() if p.is_dir()}

        # 3. Failed update to 0.71.5 that mutates history.txt restores history.txt + original state
        self.write_config(
            failure="readiness",
            latest_version="0.71.5",
            catalog=make_catalog("0.71.5"),
            mutate_history_on_init=True,
        )
        res_upd_fail = self.run_script(
            self.installer,
            {"AF_PACKAGE_ACTION": "update", "AF_APP_PORT": "8599", "AF_CONFIG_PASS": "RolledBackPass!2"},
        )
        self.assertNotEqual(res_upd_fail.returncode, 0)
        self.assertEqual((self.tmp / "opt/changedetection/.af-version").read_text(encoding="utf-8").strip(), "0.71.4")
        self.assertEqual(cd_json.read_bytes(), orig_json_bytes)
        self.assertEqual((data_dir / "secret.txt").read_bytes(), orig_secret)
        self.assertEqual((wdir / "history.txt").read_bytes(), orig_history, msg="Rollback must restore mutated <uuid>/history.txt")
        self.assertEqual((self.tmp / "etc/changedetection/changedetection.env").read_bytes(), orig_env)
        self.assertFalse((data_dir / "changedetection-0-71-5.json").exists(), msg="Rollback must remove newly created version backup JSON")
        self.assertEqual({p.name for p in data_dir.iterdir() if p.is_dir()}, orig_uuids)
        self.assertEqual(data_dir.stat().st_mode & 0o777, 0o750)
        self.assertTrue((self.tmp / ".service-running").exists())

        # 4. Incomplete rollback (quiesce-fail after restart) STILL cleans WORK_DIR, UNPRIV_BUILD_ROOT, and .af-seed.*
        started_marker = self.tmp / ".started-once"
        if started_marker.exists():
            started_marker.unlink()
        self.write_config(
            failure="quiesce-fail",
            latest_version="0.71.5",
            catalog=make_catalog("0.71.5"),
            mutate_history_on_init=False,
        )
        res_inc = self.run_script(self.installer, {"AF_PACKAGE_ACTION": "update"})
        self.assertNotEqual(res_inc.returncode, 0)
        combined_inc = res_inc.stdout + res_inc.stderr + self.read_install_log()
        self.assertIn("Incomplete rollback", combined_inc)
        self.assertEqual(list(self.scratch_root.glob("changedetection-*")), [])
        self.assertEqual(list((self.tmp / "var/tmp").glob("af-changedetection-build.*")), [])
        self.assertEqual(list(data_dir.glob(".af-seed.*")), [])

    def test_foreign_listener_refused_before_and_after_start(self):
        # 1. Foreign process already listening on port 8461 BEFORE start -> refused & rolled back
        self.write_config(
            foreign_listeners=[{
                "pid": 8888, "ppid": 1, "comm": "nc", "uid": 1000,
                "addr": "127.0.0.1", "port": 8461, "inode": 88881,
            }]
        )
        subprocess.run([str(self.mock_bin / "_mock_python"), "sync-proc"], env=self.build_env(), check=True)
        res1 = self.run_script(self.installer, {"AF_PASS": "ForeignPass!1"})
        self.assertNotEqual(res1.returncode, 0)
        combined1 = res1.stdout + res1.stderr + self.read_install_log()
        self.assertIn("foreign process is already listening on port 8461", combined1)
        self.assertFalse((self.tmp / "install/.changedetection.lock").exists())

        # 2. Dual listener (foreign + unit) AFTER start -> strict af_listener_owned_by_unit fails closed & rolls back
        self.write_config(foreign_listeners=[], failure="dual-listener-after-start")
        subprocess.run([str(self.mock_bin / "_mock_python"), "sync-proc"], env=self.build_env(), check=True)
        res2 = self.run_script(self.installer, {"AF_PASS": "DualPass!1"})
        self.assertNotEqual(res2.returncode, 0)
        combined2 = res2.stdout + res2.stderr + self.read_install_log()
        self.assertIn("not exclusively owned by active af-changedetection.service", combined2)
        self.assertFalse((self.tmp / "install/.changedetection.lock").exists())

    def test_downgrade_refused_unless_allowed(self):
        self.write_config(latest_version="0.71.5", catalog=make_catalog("0.71.5"))
        res1 = self.run_script(self.installer, {"AF_PASS": "DownPass!1"})
        self.assertEqual(res1.returncode, 0, msg=res1.stderr)

        self.write_config(latest_version="0.71.4", catalog=make_catalog("0.71.4"))
        res2 = self.run_script(self.installer, {"AF_PACKAGE_ACTION": "update", "AF_TARGET_VERSION": "0.71.4"})
        self.assertNotEqual(res2.returncode, 0)
        self.assertEqual((self.tmp / "opt/changedetection/.af-version").read_text(encoding="utf-8").strip(), "0.71.5")

        res3 = self.run_script(
            self.installer,
            {"AF_PACKAGE_ACTION": "update", "AF_TARGET_VERSION": "0.71.4", "AF_ALLOW_DOWNGRADE": "1"},
        )
        self.assertEqual(res3.returncode, 0, msg=res3.stderr)
        self.assertEqual((self.tmp / "opt/changedetection/.af-version").read_text(encoding="utf-8").strip(), "0.71.4")

    def test_symlink_in_data_dir_refused(self):
        res1 = self.run_script(self.installer, {"AF_PASS": "SymlinkPass!1"})
        self.assertEqual(res1.returncode, 0, msg=res1.stderr)
        secret_path = self.tmp / "var/lib/changedetection/secret.txt"
        secret_path.unlink()
        decoy = self.tmp / "home/decoy-secret"
        decoy.write_text("do-not-touch", encoding="utf-8")
        os.symlink(decoy, secret_path)

        res2 = self.run_script(self.installer, {"AF_PACKAGE_ACTION": "update"})
        self.assertNotEqual(res2.returncode, 0)
        combined = res2.stdout + res2.stderr + self.read_install_log()
        self.assertIn("symlink", combined.lower())

    def test_legacy_url_watches_over_32mb_retained_via_streamed_copy(self):
        # Finding 5: legacy url-watches.json exceeding 32 MB must snapshot via streamed copy (no 32 MB cap).
        data_dir = self.tmp / "var/lib/changedetection"
        data_dir.mkdir(parents=True, exist_ok=True)
        (self.tmp / "install/.changedetection.retained").write_text("retained\n", encoding="utf-8")
        salt = b"S" * 32
        pw = "LegacyPw!1"
        legacy_hash = base64.b64encode(salt + hashlib.pbkdf2_hmac("sha256", pw.encode(), salt, 100000)).decode()
        # Pad valid JSON with whitespace beyond 32 MB (33 MB)
        prefix = json.dumps({"settings": {"application": {"password": legacy_hash}}})
        pad_len = (33 * 1024 * 1024) - len(prefix)
        with (data_dir / "url-watches.json").open("w", encoding="utf-8") as fh:
            fh.write(prefix)
            fh.write(" " * pad_len)
        self.assertGreater((data_dir / "url-watches.json").stat().st_size, 32 * 1024 * 1024)

        res = self.run_script(self.installer, {"AF_PASS": "IgnoredPass!2"})
        self.assertEqual(res.returncode, 0, msg=res.stderr + "\n" + self.read_install_log())
        doc = json.loads((data_dir / "changedetection.json").read_text(encoding="utf-8"))
        self.assertEqual(doc["settings"]["application"]["password"], legacy_hash)
        self.assertTrue((self.tmp / "install/.changedetection.lock").is_file())

    def test_nonroot_harness_gate_uses_system_id_not_euid(self):
        # Finding 7: _af_changedetection_is_nonroot_test_harness must check real system `id -u`
        # (never $EUID from the environment) and remain active even if EUID=0 is exported.
        src = (ROOT / "packages/package/install/installpackage-changedetection").read_text(encoding="utf-8")
        m = re.search(
            r"_af_changedetection_is_nonroot_test_harness\(\)\s*\{.*?\n\}",
            src,
            flags=re.DOTALL,
        )
        self.assertIsNotNone(m, msg="Missing _af_changedetection_is_nonroot_test_harness definition")
        fn_src = m.group(0)
        self.assertNotIn("EUID", fn_src)
        self.assertIn("/usr/bin/id", fn_src)

        probe_cmd = f"{fn_src}\n_af_changedetection_is_nonroot_test_harness\n"
        env = self.build_env({"EUID": "0"})
        res = subprocess.run(["bash", "-c", probe_cmd], env=env, capture_output=True, text=True, timeout=30)
        self.assertEqual(res.returncode, 0, msg=f"Gate should return 0 for non-root TEST_ROOT even with EUID=0 in env: {res.stderr}")


if __name__ == "__main__":
    unittest.main()
