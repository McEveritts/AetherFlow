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
import test_marketplace_catalog_lifecycle_matrix as matrix  # noqa: E402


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
                add_bytes("license.bsd", b"FreeBSD License\n")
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
        self._maybe_simulate_seeder_side_effects()
        self._data = self._load_or_init(include_default_watches, version_tag)

    def _maybe_simulate_seeder_side_effects(self):
        cfg_file = ROOT / ".test-config.json"
        if not cfg_file.is_file():
            return
        try:
            cfg = json.loads(cfg_file.read_text(encoding="utf-8"))
        except Exception:
            return
        hang_secs = cfg.get("hang_seeder_secs", 0)
        if hang_secs and float(hang_secs) > 0:
            import time
            time.sleep(float(hang_secs))
        if cfg.get("create_before_update_archive"):
            arch = os.path.join(self.datastore_path, str(cfg["create_before_update_archive"]))
            with open(arch, "wb") as af:
                af.write(b"fake-tar-gz-bytes")
        if cfg.get("consume_removepassword_lock"):
            rpl = os.path.join(self.datastore_path, "removepassword.lock")
            if os.path.isfile(rpl):
                os.unlink(rpl)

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
printf '{"cmd":"pkill","path":"%s","args":"%s"}\n' "$0" "$*" >> "${ROOT}/commands.jsonl"
exit 0
'''


PGREP_SHIM = r'''#!/bin/sh
ROOT="__TEST_ROOT__"
printf '{"cmd":"pgrep","path":"%s","args":"%s"}\n' "$0" "$*" >> "${ROOT}/commands.jsonl"
if [ -f "${ROOT}/.pgrep-always-survive" ]; then
    echo "42424"
    exit 0
fi
if [ -f "${ROOT}/.pgrep-survive-remaining" ]; then
    REM="$(cat "${ROOT}/.pgrep-survive-remaining" 2>/dev/null || echo 0)"
    case "$REM" in
        ''|*[!0-9]*) REM=0 ;;
    esac
    if [ "$REM" -gt 0 ]; then
        echo "$((REM - 1))" > "${ROOT}/.pgrep-survive-remaining"
        echo "42424"
        exit 0
    fi
fi
exit 1
'''


FIND_SHIM = r'''#!/bin/sh
ROOT="__TEST_ROOT__"
exec "${ROOT}/mock-bin/_mock_python" find "$@"
'''


CRONTAB_SHIM = r'''#!/bin/sh
ROOT="__TEST_ROOT__"
printf '{"cmd":"crontab","args":"%s"}\n' "$*" >> "${ROOT}/commands.jsonl"
exit 0
'''


ATQ_SHIM = r'''#!/bin/sh
ROOT="__TEST_ROOT__"
printf '{"cmd":"atq","args":"%s"}\n' "$*" >> "${ROOT}/commands.jsonl"
if [ -f "${ROOT}/.mock-atq" ]; then
    cat "${ROOT}/.mock-atq"
fi
exit 0
'''


ATRM_SHIM = r'''#!/bin/sh
ROOT="__TEST_ROOT__"
printf '{"cmd":"atrm","args":"%s"}\n' "$*" >> "${ROOT}/commands.jsonl"
exit 0
'''


IPCS_SHIM = r'''#!/bin/sh
ROOT="__TEST_ROOT__"
printf '{"cmd":"ipcs","args":"%s"}\n' "$*" >> "${ROOT}/commands.jsonl"
FLAG="${1:-}"
if [ -n "$FLAG" ] && [ -f "${ROOT}/.mock-ipcs${FLAG}" ]; then
    cat "${ROOT}/.mock-ipcs${FLAG}"
fi
exit 0
'''


IPCRM_SHIM = r'''#!/bin/sh
ROOT="__TEST_ROOT__"
printf '{"cmd":"ipcrm","args":"%s"}\n' "$*" >> "${ROOT}/commands.jsonl"
exit 0
'''


TIMEOUT_SHIM = r'''#!/bin/sh
ROOT="__TEST_ROOT__"
SAFE_ARGS=""
NL='
'
for _a in "$@"; do
    case "$_a" in
        *'"'*|*'\'*|*"$NL"*) SAFE_ARGS="${SAFE_ARGS} <omitted>" ;;
        *) SAFE_ARGS="${SAFE_ARGS} ${_a}" ;;
    esac
done
printf '{"cmd":"timeout","args":"%s"}\n' "${SAFE_ARGS# }" >> "${ROOT}/commands.jsonl"
exec /usr/bin/timeout "$@"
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
# Validates `-u <user> --`, logs open extra FDs and HOME/TMPDIR, safely intercepts
# `kill -KILL -1` (NEVER signaling host processes), captures seeder stdin/env
# when running as `changedetection`, and injects AF_MOCK_RUNUSER=<user> into `env -i`.
RUNUSER_SHIM = r'''#!/bin/sh
ROOT="__TEST_ROOT__"
if [ "${1:-}" != "-u" ] || [ -z "${2:-}" ] || [ "${3:-}" != "--" ]; then
    echo "mock runuser: expected -u <user> -- <cmd...>, got: $*" >&2
    exit 1
fi
TARGET_USER="$2"
shift 3

# NEVER execute real `kill` (especially `kill -KILL -1`) as the developer's non-root UID!
case "${1:-}" in
    kill|/bin/kill|/usr/bin/kill)
        printf '{"cmd":"runuser-kill","user":"%s","args":"%s"}\n' "$TARGET_USER" "$*" >> "${ROOT}/commands.jsonl"
        exit 0
        ;;
esac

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
                add_bytes("license.bsd", b"FreeBSD License\n")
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
            f"import base64, hashlib, io, json, os, re, sys, tarfile, zipfile\n"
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
            f"    if cfg.get('emit_malicious_build_output'):\n"
            f"        sys.stdout.buffer.write(b'\\x1b[31mWHEEL-ANSI\\x1b[0m\\x07\\n[PROGRESS: 100] spoof-wheel\\n[PROG\\x1b[0mRESS: 99] split-wheel\\n')\n"
            f"        sys.stdout.buffer.flush()\n"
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
            f"    if fail_mode == 'wheel-symlink-out' and cfg.get('plant_wheel_symlink_decoy'):\n"
            f"        os.symlink(cfg['plant_wheel_symlink_decoy'], whl_path)\n"
            f"        sys.exit(0)\n"
            f"    if fail_mode == 'wheel-fifo-out':\n"
            f"        os.mkfifo(whl_path)\n"
            f"        sys.exit(0)\n"
            f"    dist_info = f'{{norm_pkg}}-{{ver_part}}.dist-info'\n"
            f"    wheel_members = []\n"
            f"    with tarfile.open(sdist_path, 'r:*') as tf:\n"
            f"        for m in tf.getmembers():\n"
            f"            if not m.isfile():\n"
            f"                continue\n"
            f"            parts = [p for p in m.name.lstrip('./').split('/') if p]\n"
            f"            if len(parts) < 2:\n"
            f"                continue\n"
            f"            rel = '/'.join(parts[1:])\n"
            f"            if rel.startswith(f'{{norm_pkg}}/') or rel == f'{{norm_pkg}}.py':\n"
            f"                data = tf.extractfile(m).read()\n"
            f"                if fail_mode == 'wheel-tamper-py' and rel.endswith('.py'):\n"
            f"                    data = data + b'# TAMPERED\\n'\n"
            f"                wheel_members.append((rel, data))\n"
            f"            elif rel.lower().startswith('license'):\n"
            f"                wheel_members.append((f'{{dist_info}}/licenses/{{rel}}', tf.extractfile(m).read()))\n"
            f"    wheel_members.append((f'{{dist_info}}/METADATA', f'Metadata-Version: 2.1\\nName: {{pkg_part}}\\nVersion: {{ver_part}}\\n'.encode('utf-8')))\n"
            f"    wheel_members.append((f'{{dist_info}}/top_level.txt', f'{{norm_pkg}}\\n'.encode('utf-8')))\n"
            f"    w_ver = '2.0' if fail_mode == 'wheel-bad-wheel-version' else '1.0'\n"
            f"    w_pure = 'false' if fail_mode == 'wheel-not-purelib' else 'true'\n"
            f"    w_tag = 'cp312-cp312-manylinux_2_17_x86_64' if fail_mode == 'wheel-bad-tag' else 'py3-none-any'\n"
            f"    wheel_members.append((f'{{dist_info}}/WHEEL', f'Wheel-Version: {{w_ver}}\\nGenerator: setuptools (84.2.1)\\nRoot-Is-Purelib: {{w_pure}}\\nTag: {{w_tag}}\\n'.encode('utf-8')))\n"
            f"    if fail_mode == 'wheel-pth':\n"
            f"        wheel_members.append(('evil.pth', b'import os; os.system(\"id\")\\n'))\n"
            f"    elif fail_mode == 'wheel-data':\n"
            f"        wheel_members.append((f'{{norm_pkg}}-{{ver_part}}.data/scripts/pwn', b'#!/bin/sh\\n'))\n"
            f"    elif fail_mode == 'wheel-extra-top':\n"
            f"        wheel_members.append(('evil_top.py', b'x = 1\\n'))\n"
            f"    elif fail_mode == 'wheel-extra-top-dir':\n"
            f"        wheel_members.append(('evil_pkg/__init__.py', b'x = 1\\n'))\n"
            f"    elif fail_mode == 'wheel-case-variant-dist-info':\n"
            f"        wheel_members.append((f'FeedGen-{{ver_part}}.dist-info/METADATA', f'Metadata-Version: 2.1\\nName: {{pkg_part}}\\nVersion: {{ver_part}}\\n'.encode('utf-8')))\n"
            f"    elif fail_mode == 'wheel-dist-info-installer':\n"
            f"        wheel_members.append((f'{{dist_info}}/INSTALLER', b'pip\\n'))\n"
            f"    elif fail_mode == 'wheel-added-py':\n"
            f"        wheel_members.append((f'{{norm_pkg}}/injected.py', b'PWN = 1\\n'))\n"
            f"    elif fail_mode == 'wheel-entry-points-traversal':\n"
            f"        wheel_members.append((f'{{dist_info}}/entry_points.txt', b'[console_scripts]\\n../../../../../../etc/cron.hourly/af-pwn = feedgen.feed:FeedGenerator\\n'))\n"
            f"    elif fail_mode == 'wheel-entry-points-python3':\n"
            f"        wheel_members.append((f'{{dist_info}}/entry_points.txt', b'[console_scripts]\\npython3 = feedgen.feed:FeedGenerator\\n'))\n"
            f"    rec_lines = []\n"
            f"    for _mpath, _mbytes in wheel_members:\n"
            f"        if fail_mode == 'wheel-record-missing' and _mpath.endswith('/feed.py'):\n"
            f"            continue\n"
            f"        _b64 = base64.urlsafe_b64encode(hashlib.sha256(_mbytes).digest()).rstrip(b'=').decode('ascii')\n"
            f"        if fail_mode == 'wheel-record-hash-mismatch' and _mpath.endswith('/__init__.py'):\n"
            f"            _b64 = 'A' * 43\n"
            f"        rec_lines.append(f'{{_mpath}},sha256={{_b64}},{{len(_mbytes)}}')\n"
            f"    rec_lines.append(f'{{dist_info}}/RECORD,,')\n"
            f"    if fail_mode == 'wheel-record-extra':\n"
            f"        rec_lines.append('extra/ghost.py,sha256=47DEQpj8HBSa-_TImW-5JCeuQeRkm5NMpJWZG3hSuFU,0')\n"
            f"    elif fail_mode == 'wheel-record-traversal':\n"
            f"        rec_lines.append('../../etc/cron.hourly/pwn,sha256=47DEQpj8HBSa-_TImW-5JCeuQeRkm5NMpJWZG3hSuFU,0')\n"
            f"    buf = io.BytesIO()\n"
            f"    with zipfile.ZipFile(buf, 'w', compression=zipfile.ZIP_DEFLATED) as zf:\n"
            f"        for _mpath, _mbytes in wheel_members:\n"
            f"            zf.writestr(_mpath, _mbytes)\n"
            f"        zf.writestr(f'{{dist_info}}/RECORD', ('\\n'.join(rec_lines) + '\\n').encode('utf-8'))\n"
            f"    whl_path.write_bytes(buf.getvalue())\n"
            f"    sys.exit(0)\n"
            f"if '--dry-run' in argv and '--report' in argv:\n"
            f"    fail_mode = cfg.get('failure', '')\n"
            f"    if cfg.get('emit_malicious_build_output'):\n"
            f"        sys.stdout.buffer.write(b'\\x1b[32mRESOLVE-ANSI\\x1b[0m\\x00\\x07\\r[PROGRESS: 100] spoof-resolve\\n[ERROR] spoofed-error\\n')\n"
            f"        sys.stdout.buffer.flush()\n"
            f"    if fail_mode == 'pip-dry-run':\n"
            f"        sys.stderr.write('mock pip dry-run failure\\n')\n"
            f"        sys.exit(1)\n"
            f"    rep_path = Path(argv[argv.index('--report') + 1])\n"
            f"    if fail_mode == 'report-symlink' and cfg.get('plant_report_symlink_decoy'):\n"
            f"        if rep_path.exists() or rep_path.is_symlink():\n"
            f"            rep_path.unlink()\n"
            f"        os.symlink(cfg['plant_report_symlink_decoy'], rep_path)\n"
            f"        sys.exit(0)\n"
            f"    if fail_mode == 'report-fifo':\n"
            f"        if rep_path.exists() or rep_path.is_symlink():\n"
            f"            rep_path.unlink()\n"
            f"        os.mkfifo(rep_path)\n"
            f"        sys.exit(0)\n"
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


if command == "find":
    log_cmd()
    hang_secs = cfg.get("hang_find_secs", 0)
    if hang_secs and float(hang_secs) > 0:
        time.sleep(float(hang_secs))
    uid_map = cfg.get("find_uid_map") or {}
    rewritten = []
    i = 0
    while i < len(args):
        if args[i] == "-uid" and i + 1 < len(args):
            mapped = uid_map.get(str(args[i + 1]))
            rewritten.append("-uid")
            rewritten.append(str(mapped) if mapped is not None else args[i + 1])
            i += 2
            continue
        rewritten.append(args[i])
        i += 1
    if "-delete" in rewritten:
        # Host-safety guard: never allow mocked find -delete outside TEST_ROOT.
        scan_paths = [a for a in rewritten if a.startswith("/")]
        if not scan_paths or any(not p.startswith(str(ROOT) + "/") and p != str(ROOT) for p in scan_paths):
            sys.stderr.write(f"Refusing find -delete outside TEST_ROOT: {rewritten}\n")
            sys.exit(1)
    os.execv("/usr/bin/find", ["/usr/bin/find", *rewritten])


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
            print(str(state.get("build_user_uid", cfg.get("build_user_uid", 997))))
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
        explicit_uid = None
        if "--home-dir" in args:
            home_dir = args[args.index("--home-dir") + 1]
        if "--shell" in args:
            shell_p = args[args.index("--shell") + 1]
        if "--uid" in args:
            explicit_uid = int(args[args.index("--uid") + 1])
        state["user_changedetection_build"] = True
        state["group_changedetection_build"] = True
        state["build_user_home"] = home_dir
        state["build_user_shell"] = shell_p
        state["build_user_uid"] = explicit_uid if explicit_uid is not None else int(cfg.get("build_user_uid", 997))
        state["created_build_user"] = True
    save_state(state)
    sys.exit(0)


if command == "getent":
    log_cmd()
    state = load_json(state_file)
    buid = int(state.get("build_user_uid", cfg.get("build_user_uid", 997)))
    if args == ["passwd"]:
        print("root:x:0:0:root:/root:/bin/bash")
        if state.get("user_changedetection"):
            print("changedetection:x:998:998::/var/lib/changedetection:/usr/sbin/nologin")
        if state.get("user_changedetection_build"):
            h = state.get("build_user_home", "/nonexistent")
            s = state.get("build_user_shell", "/usr/sbin/nologin")
            print(f"changedetection-build:x:{buid}:{buid}::{h}:{s}")
        sys.exit(0)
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
            print(f"changedetection-build:x:{buid}:{buid}::{h}:{s}")
            sys.exit(0)
        if args[0] == "group" and state.get("group_changedetection_build"):
            print(f"changedetection-build:x:{buid}:")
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
            state.pop("build_user_uid", None)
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
        if a in ("--proto", "--proto-redir", "--retry", "--retry-max-time", "--connect-timeout", "--max-time", "--noproxy", "-H", "-X"):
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

    # PyPI versioned or package-level JSON
    if url.startswith("https://pypi.org/pypi/") and url.endswith("/json"):
        rel = url[len("https://pypi.org/pypi/"):-len("/json")]
        parts = rel.split("/")
        if len(parts) == 1:
            pkg_name = parts[0]
            pkg_rels = (cfg.get("pypi_pkg_releases") or {}).get(pkg_name)
            if pkg_rels is not None:
                payload = {"info": {"name": pkg_name}, "releases": pkg_rels}
                body = json.dumps(payload).encode("utf-8")
                if out_file:
                    Path(out_file).write_bytes(body)
                else:
                    sys.stdout.buffer.write(body)
                sys.exit(0)
            sys.exit(22)
        if len(parts) == 2:
            pkg_name, pkg_ver = parts
            if failure == "pypi-budget-exceeded" and pkg_name in ("changedetection.io", "flask", "werkzeug", "feedgen"):
                time.sleep(1.2)
            if failure == "slow-build-tools-only" and pkg_name == "setuptools":
                time.sleep(6.0)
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
            if "releases" in entry:
                payload["releases"] = entry["releases"]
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
            ("find", FIND_SHIM),
            ("crontab", CRONTAB_SHIM),
            ("atq", ATQ_SHIM),
            ("atrm", ATRM_SHIM),
            ("ipcs", IPCS_SHIM),
            ("ipcrm", IPCRM_SHIM),
            ("timeout", TIMEOUT_SHIM),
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

        # Throwaway build user created, killed (runuser kill -KILL -1 + numeric UID pkill -U/-u + pgrep -U/-u), and removed cleanly
        state = json.loads((self.tmp / ".mock-state.json").read_text(encoding="utf-8"))
        self.assertTrue(state.get("created_build_user"))
        self.assertFalse(state.get("user_changedetection_build"))
        self.assertTrue(state.get("purged_build_user"))
        self.assertTrue(state.get("purged_build_group"))
        cmds = self.read_commands()
        pkill_cmds = [c for c in cmds if c.get("cmd") == "pkill"]
        pgrep_cmds = [c for c in cmds if c.get("cmd") == "pgrep"]
        ru_kill_cmds = [c for c in cmds if c.get("cmd") == "runuser-kill"]
        self.assertTrue(any("-U 997" in c["args"] for c in pkill_cmds), msg=f"Missing pkill -U 997: {pkill_cmds}")
        self.assertTrue(any("-u 997" in c["args"] for c in pkill_cmds), msg=f"Missing pkill -u 997: {pkill_cmds}")
        self.assertTrue(any("-U 997" in c["args"] for c in pgrep_cmds), msg=f"Missing pgrep -U 997: {pgrep_cmds}")
        self.assertTrue(any("-u 997" in c["args"] for c in pgrep_cmds), msg=f"Missing pgrep -u 997: {pgrep_cmds}")
        for pc in pkill_cmds:
            self.assertEqual(pc.get("path"), str(self.mock_bin / "pkill"), msg=f"Unexpected pkill path: {pc}")
        for pgc in pgrep_cmds:
            self.assertEqual(pgc.get("path"), str(self.mock_bin / "pgrep"), msg=f"Unexpected pgrep path: {pgc}")
        apt_cmds = [c for c in cmds if c.get("cmd") == "apt-get"]
        self.assertGreaterEqual(len(apt_cmds), 2)
        for ac in apt_cmds:
            self.assertRegex(ac["args"], r"-o DPkg::Lock::Timeout=[1-9][0-9]*", msg=f"apt-get missing DPkg::Lock::Timeout: {ac}")
        self.assertTrue(
            any(c.get("user") == "changedetection-build" and "kill -KILL -1" in c["args"] for c in ru_kill_cmds),
            msg=f"Missing runuser -u changedetection-build -- kill -KILL -1: {ru_kill_cmds}",
        )
        timeout_cmds = [c for c in cmds if c.get("cmd") == "timeout"]
        self.assertGreaterEqual(len(timeout_cmds), 5, msg=f"Expected timeout calls for timed build/seeder steps: {timeout_cmds}")
        for tc in timeout_cmds:
            self.assertIn("--foreground", tc["args"], msg=f"timeout must use --foreground: {tc}")
        curl_pypi_cmds = [c for c in cmds if c.get("cmd") == "curl" and any("https://pypi.org/" in a or "https://files.pythonhosted.org/" in a for a in c["args"])]
        self.assertTrue(curl_pypi_cmds)
        for cc in curl_pypi_cmds:
            self.assertIn("--retry-max-time", cc["args"], msg=f"PyPI curl missing --retry-max-time: {cc}")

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

    def test_handoff_symlinks_and_fifos_at_real_paths_refused(self):
        # Finding 7 (retargeted to real handoff paths: report/, wheel-out.*, sdist-in.*):
        # Symlinks and FIFOs planted by the build user at report/pip-report.json and
        # wheel-out.*/*.whl must fail closed without blocking or touching decoy targets,
        # and copy_sdist_to_readonly_input_dir must refuse pre-planted symlinks in sdist-in.*.
        decoy = self.tmp / "home/decoy-root-target.txt"
        decoy.write_text("UNTOUCHED-DECOY-SENTINEL\n", encoding="utf-8")
        decoy.chmod(0o644)

        for label, fail_mode, extra_cfg in (
            ("report-symlink", "report-symlink", {"plant_report_symlink_decoy": str(decoy)}),
            ("report-fifo", "report-fifo", {}),
            ("wheel-out-symlink", "wheel-symlink-out", {"plant_wheel_symlink_decoy": str(decoy)}),
            ("wheel-out-fifo", "wheel-fifo-out", {}),
        ):
            with self.subTest(case=label):
                self.clear_logs()
                log_p = self.tmp / "var/log/aetherflow/install-changedetection.log"
                if log_p.exists():
                    log_p.unlink()
                cfg_update = {"failure": fail_mode, "catalog": make_catalog("0.71.4", include_sdist=True)}
                cfg_update.update(extra_cfg)
                self.write_config(**cfg_update)
                res = self.run_script(self.installer, {"AF_PASS": "HandoffSafe!1"})
                self.assertNotEqual(res.returncode, 0, msg=f"{label} should have failed closed")
                self.assertEqual(decoy.read_text(encoding="utf-8"), "UNTOUCHED-DECOY-SENTINEL\n")
                self.assertEqual(decoy.stat().st_mode & 0o777, 0o644)
                self.assertFalse((self.tmp / "install/.changedetection.lock").exists())

        # Direct test of copy_sdist_to_readonly_input_dir against a pre-planted symlink in sdist-in.*
        src_text = self.installer.read_text(encoding="utf-8")
        m = re.search(r"copy_sdist_to_readonly_input_dir\(\)\s*\{.*?\n\}", src_text, flags=re.DOTALL)
        self.assertIsNotNone(m)
        sdist_src = self.tmp / "var/tmp/verified-feedgen.tar.gz"
        sdist_src.write_bytes(make_sdist_bytes("feedgen", "1.0.0"))
        sdist_in = self.tmp / "var/tmp/sdist-in.planted"
        sdist_in.mkdir(mode=0o750)
        os.symlink(decoy, sdist_in / "feedgen-1.0.0.tar.gz")
        probe = f"{m.group(0)}\ncopy_sdist_to_readonly_input_dir {str(sdist_src)!r} {str(sdist_in)!r} 'feedgen-1.0.0.tar.gz' 'changedetection-build'\n"
        res_cp = subprocess.run(["bash", "-c", probe], env=self.build_env(), capture_output=True, text=True, timeout=30)
        self.assertNotEqual(res_cp.returncode, 0, msg="copy_sdist_to_readonly_input_dir must fail on pre-existing symlink")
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
        # 1. Slow build-tools fetch (6.0s) BEFORE verification loop must NOT consume the 5s verification budget
        self.write_config(failure="slow-build-tools-only")
        res_ok = self.run_script(
            self.installer,
            {"AF_PASS": "BudgetOk!1", "AF_CHANGEDETECTION_PYPI_BUDGET_SECS": "5"},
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

    def test_built_wheel_strict_dist_info_wheel_and_record_validation(self):
        # Finding 1 (CRITICAL): strict dist-info allowlist (reject entry_points.txt traversal & plain python3),
        # WHEEL headers (Wheel-Version 1.x, Root-Is-Purelib: true, pure-Python Tag), and RECORD exact membership.
        cases = (
            ("wheel-entry-points-traversal", "non-allowlisted dist-info member"),
            ("wheel-entry-points-python3", "non-allowlisted dist-info member"),
            ("wheel-not-purelib", "Root-Is-Purelib: true"),
            ("wheel-bad-tag", "WHEEL Tag"),
            ("wheel-bad-wheel-version", "Wheel-Version"),
            ("wheel-record-extra", "RECORD lists extra paths"),
            ("wheel-record-traversal", "RECORD contains traversal path"),
        )
        for fail_mode, expected_substr in cases:
            with self.subTest(failure_mode=fail_mode):
                self.clear_logs()
                log_p = self.tmp / "var/log/aetherflow/install-changedetection.log"
                if log_p.exists():
                    log_p.unlink()
                self.write_config(catalog=make_catalog("0.71.4", include_sdist=True), failure=fail_mode)
                res = self.run_script(self.installer, {"AF_PASS": "WheelHard!1"})
                self.assertNotEqual(res.returncode, 0, msg=f"{fail_mode} must fail closed")
                combined = res.stdout + res.stderr + self.read_install_log()
                self.assertIn(expected_substr, combined)
                final_installs = [
                    c for c in self.read_pip_calls()
                    if c["effective_user"] == "root" and "--find-links" in c["args"]
                ]
                self.assertEqual(final_installs, [], msg=f"Final root pip install must not run on {fail_mode}")
                self.assertFalse((self.tmp / "install/.changedetection.lock").exists())

    def test_dependency_graph_enforces_specifiers_completeness_and_prereleases(self):
        # Finding 2 (MAJOR): downgraded dep, missing required dep, and unrequested pre-release MUST fail closed;
        # explicitly requested pre-release is accepted.
        def build_custom_catalog(cdio_reqs, flask_reqs, werkzeug_ver="3.1.9", include_flask=True):
            def we(name, ver, reqs):
                dist = re.sub(r"[-_.]+", "_", name).lower()
                fname = f"{dist}-{ver}-py3-none-any.whl"
                raw = make_wheel_bytes(name, ver, reqs)
                return {
                    "filename": fname,
                    "url": f"https://files.pythonhosted.org/packages/aa/bb/{fname}",
                    "sha256": hashlib.sha256(raw).hexdigest(),
                    "requires_dist": list(reqs),
                    "kind": "whl",
                }
            cat = {
                "changedetection.io==0.71.4": we("changedetection.io", "0.71.4", cdio_reqs),
                f"werkzeug=={werkzeug_ver}": we("werkzeug", werkzeug_ver, []),
            }
            cat["changedetection.io==0.71.4"]["requires_python"] = ">=3.11"
            if include_flask:
                cat["flask==3.1.0"] = we("flask", "3.1.0", flask_reqs)
            return cat

        # 1. Downgrade: werkzeug==2.0.0 vs required werkzeug>=3.1.4
        cat_downgrade = build_custom_catalog(["flask>=3.1", "werkzeug>=3.1.4"], ["werkzeug>=3.1"], werkzeug_ver="2.0.0")
        # 2. Missing required dep: changedetection.io requires flask>=3.1, but flask is dropped from report
        cat_missing = build_custom_catalog(["flask>=3.1", "werkzeug>=3.1"], [], werkzeug_ver="3.1.9", include_flask=False)
        # 3. Pre-release rejected when specifier does not mention pre-release
        cat_prerelease_deny = build_custom_catalog(["flask>=3.1", "werkzeug>=3.1"], ["werkzeug>=3.1"], werkzeug_ver="3.2.0a1")

        for label, cat, expected_substr in (
            ("downgrade", cat_downgrade, "does not satisfy specifier"),
            ("missing-dep", cat_missing, "Missing required dependency"),
            ("prerelease-denied", cat_prerelease_deny, "does not satisfy specifier"),
        ):
            with self.subTest(case=label):
                self.clear_logs()
                log_p = self.tmp / "var/log/aetherflow/install-changedetection.log"
                if log_p.exists():
                    log_p.unlink()
                self.write_config(catalog=cat, failure="")
                res = self.run_script(self.installer, {"AF_PASS": "GraphStrict!1"})
                self.assertNotEqual(res.returncode, 0, msg=f"{label} must fail closed")
                combined = res.stdout + res.stderr + self.read_install_log()
                self.assertIn(expected_substr, combined)
                self.assertFalse((self.tmp / "install/.changedetection.lock").exists())

        # 4. Pre-release explicitly allowed when specifier mentions a pre-release
        cat_prerelease_ok = build_custom_catalog(["flask>=3.1", "werkzeug>=3.2.0a1"], ["werkzeug>=3.2.0a1"], werkzeug_ver="3.2.0a1")
        self.clear_logs()
        self.write_config(catalog=cat_prerelease_ok, failure="")
        res_ok = self.run_script(self.installer, {"AF_PASS": "GraphPreOk!1"})
        self.assertEqual(res_ok.returncode, 0, msg=res_ok.stderr + "\n" + self.read_install_log())

    def test_global_time_budget_foreground_timeout_and_seeder_timeout(self):
        # Finding 3 (MAJOR):
        # 1. Budget exhausted before stage -> fails closed with nothing mutated
        self.clear_logs()
        res_exhausted = self.run_script(
            self.installer,
            {"AF_PASS": "BudgetFail!1", "AF_CHANGEDETECTION_TIME_BUDGET_SECS": "500"},
        )
        self.assertNotEqual(res_exhausted.returncode, 0)
        combined = res_exhausted.stdout + res_exhausted.stderr + self.read_install_log()
        self.assertIn("Global time budget exhausted", combined)
        self.assertEqual([c for c in self.read_commands() if c.get("cmd") == "apt-get"], [])
        self.assertFalse((self.tmp / "opt/changedetection").exists())
        self.assertFalse((self.tmp / "var/lib/changedetection").exists())
        self.assertFalse((self.tmp / "install/.changedetection.lock").exists())

        # 2. Steps capped by remaining pre-stage deadline & timeout invoked with --foreground
        self.clear_logs()
        res_capped = self.run_script(
            self.installer,
            {"AF_PASS": "BudgetCap!1", "AF_CHANGEDETECTION_TIME_BUDGET_SECS": "645"},
        )
        self.assertEqual(res_capped.returncode, 0, msg=res_capped.stderr + "\n" + self.read_install_log())
        timeout_cmds = [c for c in self.read_commands() if c.get("cmd") == "timeout"]
        self.assertTrue(timeout_cmds)
        prestage_timeouts = []
        for tc in timeout_cmds:
            self.assertIn("--foreground", tc["args"])
            m = re.search(r"--kill-after=\d+\s+(\d+)\s+", tc["args"])
            self.assertIsNotNone(m, msg=f"Unexpected timeout args: {tc}")
            if "pip" in tc["args"] or "-m venv" in tc["args"]:
                prestage_timeouts.append(int(m.group(1)))
        self.assertTrue(prestage_timeouts)
        self.assertTrue(all(t <= 45 for t in prestage_timeouts), msg=f"Pre-stage step timeouts not capped to <=45s: {prestage_timeouts}")
        apt_cmds = [c for c in self.read_commands() if c.get("cmd") == "apt-get"]
        self.assertGreaterEqual(len(apt_cmds), 2)
        for ac in apt_cmds:
            m_lock = re.search(r"DPkg::Lock::Timeout=(\d+)", ac["args"])
            self.assertIsNotNone(m_lock, msg=f"apt-get missing DPkg::Lock::Timeout: {ac}")
            self.assertLessEqual(int(m_lock.group(1)), 45, msg=f"apt-get lock timeout not bounded by pre-stage budget: {ac}")

        # 3. Seeder timeout honored, kills remaining changedetection-UID processes + confirms with pgrep, and rolls back cleanly
        self.assertEqual(self.run_script(self.remover, {"DELETE_DATA": "true"}).returncode, 0)
        self.clear_logs()
        self.write_config(hang_seeder_secs=15, failure="")
        res_seed_to = self.run_script(
            self.installer,
            {"AF_PASS": "SeedTimeout!1", "AF_CHANGEDETECTION_SEED_TIMEOUT_SECS": "2"},
        )
        self.assertNotEqual(res_seed_to.returncode, 0)
        combined_to = res_seed_to.stdout + res_seed_to.stderr + self.read_install_log()
        self.assertIn("seeder timed out after 2s", combined_to)
        cmds_to = self.read_commands()
        svc_pkills = [c for c in cmds_to if c.get("cmd") == "pkill" and ("-u 998" in c["args"] or "-U 998" in c["args"])]
        svc_pgreps = [c for c in cmds_to if c.get("cmd") == "pgrep" and ("-u 998" in c["args"] or "-U 998" in c["args"])]
        self.assertTrue(any("-u 998" in c["args"] for c in svc_pkills), msg=f"Seeder timeout missing pkill -u 998: {svc_pkills}")
        self.assertTrue(any("-U 998" in c["args"] for c in svc_pkills), msg=f"Seeder timeout missing pkill -U 998: {svc_pkills}")
        self.assertTrue(any("-u 998" in c["args"] for c in svc_pgreps), msg=f"Seeder timeout missing pgrep -u 998: {svc_pgreps}")
        self.assertTrue(any("-U 998" in c["args"] for c in svc_pgreps), msg=f"Seeder timeout missing pgrep -U 998: {svc_pgreps}")
        for pc in svc_pkills:
            self.assertEqual(pc.get("path"), str(self.mock_bin / "pkill"))
        self.assertFalse((self.tmp / "install/.changedetection.lock").exists())
        self.assertFalse((self.tmp / "opt/changedetection").exists())
        self.assertFalse((self.tmp / "var/lib/changedetection").exists())

    def test_kill_build_user_processes_confirms_and_fails_closed_on_survivors(self):
        # Finding 4 (MINOR):
        # 1. Surviving process after dry-run -> fails closed without reading report or calling userdel
        always_marker = self.tmp / ".pgrep-always-survive"
        always_marker.write_text("1", encoding="utf-8")
        try:
            self.clear_logs()
            res_surv = self.run_script(self.installer, {"AF_PASS": "SurviveFail!1"})
            self.assertNotEqual(res_surv.returncode, 0)
            combined = res_surv.stdout + res_surv.stderr + self.read_install_log()
            self.assertIn("survived SIGKILL", combined)
            # Must NOT have downloaded binary wheels or called userdel on the live account
            dl_calls = [c for c in self.read_pip_calls() if "download" in c["args"]]
            self.assertEqual(dl_calls, [], msg="Must not read report or download wheels when build-user processes survive")
            userdel_calls = [c for c in self.read_commands() if c.get("cmd") == "userdel" and "changedetection-build" in c["args"]]
            self.assertEqual(userdel_calls, [], msg="Must not userdel build user while processes survive")
            self.assertFalse((self.tmp / "install/.changedetection.lock").exists())
        finally:
            always_marker.unlink()

        # 2. Eventual success path: pgrep reports survivors for 2 checks, then returns empty -> succeeds cleanly
        rem_marker = self.tmp / ".pgrep-survive-remaining"
        rem_marker.write_text("2\n", encoding="utf-8")
        try:
            self.clear_logs()
            res_ok = self.run_script(self.installer, {"AF_PASS": "EventualKill!1"})
            self.assertEqual(res_ok.returncode, 0, msg=res_ok.stderr + "\n" + self.read_install_log())
            self.assertTrue((self.tmp / "install/.changedetection.lock").is_file())
            self.assertEqual(rem_marker.read_text(encoding="utf-8").strip(), "0")
        finally:
            if rem_marker.exists():
                rem_marker.unlink()

    def test_build_user_persistence_cleanup_deep_sweep_and_orphan_uid_refusal(self):
        # Finding 1 & Finding 2 (host safety): NEVER set build_user_uid to real_uid!
        # Keep build_user_uid=997 and map -uid 997 -> real_uid in mock-bin/find only,
        # asserting mock-bin/pkill ran and never signalled real_uid.
        real_uid = os.getuid()
        self.assertNotEqual(real_uid, 0)
        self.assertNotEqual(real_uid, 997)
        sweep_root = self.tmp / "var/tmp/custom-sweep-root"
        deep_dir = sweep_root / "a/b/c/d/e/f/g/h/i/j"
        deep_dir.mkdir(parents=True)
        deep_file = deep_dir / "deep-planted.bin"
        deep_file.write_text("deep-artifact", encoding="utf-8")
        decoy_dir = self.tmp / "home/sweep-decoy-dir"
        decoy_dir.mkdir(parents=True)
        decoy_file = decoy_dir / "keep.txt"
        decoy_file.write_text("KEEP-ME", encoding="utf-8")
        os.symlink(decoy_dir, sweep_root / "link-to-decoy")

        (self.tmp / ".mock-atq").write_text(
            "42\tSun Dec 20 17:00:00 2026 a changedetection-build\n"
            "43\tSun Dec 20 17:00:00 2026 a otheruser\n",
            encoding="utf-8",
        )
        (self.tmp / ".mock-ipcs-m").write_text(
            "key        shmid      owner      perms      bytes      nattch     status\n"
            "0x00001234 55501      changedetection-build 600 4096 0\n",
            encoding="utf-8",
        )
        (self.tmp / ".mock-ipcs-q").write_text(
            "key        msqid      owner      perms      used-bytes messages\n"
            "0x00001235 55502      997 600 0 0\n",
            encoding="utf-8",
        )
        (self.tmp / ".mock-ipcs-s").write_text(
            "key        semid      owner      perms      nsems\n"
            "0x00001236 55503      changedetection-build 600 1\n",
            encoding="utf-8",
        )

        # World-writable scan root with: (a) a non-world-writable 0750 dir (ignored),
        # and (b) container storage /var/lib/docker/ww (0777, pruned & ignored).
        ww_scan_root = self.tmp / "var/tmp/orphan-ww-root"
        non_ww_dir = ww_scan_root / "oldpkg-private"
        non_ww_dir.mkdir(parents=True)
        non_ww_dir.chmod(0o750)
        (non_ww_dir / "ignored-orphan.dat").write_text("oldpkg", encoding="utf-8")
        docker_ww = ww_scan_root / "var/lib/docker/overlay-ww"
        docker_ww.mkdir(parents=True)
        docker_ww.chmod(0o777)
        (docker_ww / "container-file.dat").write_text("docker", encoding="utf-8")

        orphan_clean_root = self.tmp / "var/tmp/orphan-clean-root"
        orphan_clean_root.mkdir(parents=True)
        (self.tmp / ".mock-state.json").write_text(
            json.dumps({
                "user_changedetection_build": True,
                "group_changedetection_build": True,
                "build_user_home": "/nonexistent",
                "build_user_shell": "/usr/sbin/nologin",
                "build_user_uid": 997,
            }),
            encoding="utf-8",
        )
        self.write_config(
            build_user_uid=997,
            find_uid_map={"997": real_uid},
            hang_find_secs=0,
            catalog=make_catalog("0.71.4", include_sdist=True),
            failure="",
        )
        res1 = self.run_script(
            self.installer,
            {
                "AF_PASS": "SweepDeep!1",
                "AF_CHANGEDETECTION_SWEEP_ROOTS": str(sweep_root),
                "AF_CHANGEDETECTION_ORPHAN_SCAN_ROOTS": str(orphan_clean_root),
                "AF_CHANGEDETECTION_ORPHAN_WW_ROOTS": str(ww_scan_root),
            },
        )
        self.assertEqual(res1.returncode, 0, msg=res1.stderr + "\n" + self.read_install_log())
        self.assertFalse(deep_file.exists(), msg="Deep (>8 levels) file owned by build UID must be swept")
        self.assertTrue(decoy_file.is_file(), msg="Symlink decoy target must never be deleted by sweep")
        cmds = self.read_commands()
        pkill_cmds = [c for c in cmds if c.get("cmd") == "pkill"]
        self.assertTrue(pkill_cmds)
        for pc in pkill_cmds:
            self.assertEqual(pc.get("path"), str(self.mock_bin / "pkill"))
            self.assertNotIn(str(real_uid), pc["args"], msg=f"pkill must NEVER be called with real_uid: {pc}")
        self.assertTrue(any(c.get("cmd") == "atrm" and c["args"].strip() == "42" for c in cmds), msg=f"Missing atrm 42: {cmds}")
        self.assertFalse(any(c.get("cmd") == "atrm" and c["args"].strip() == "43" for c in cmds), msg="Must not atrm other user's at job")
        ipcrm_args = [c["args"].strip() for c in cmds if c.get("cmd") == "ipcrm"]
        self.assertIn("-m 55501", ipcrm_args)
        self.assertIn("-q 55502", ipcrm_args)
        self.assertIn("-s 55503", ipcrm_args)

        # 2. First UID hit (997 in a world-writable dir) -> userdel + retry ONCE with next free system UID (996) SUCCEEDS!
        self.assertEqual(self.run_script(self.remover, {"DELETE_DATA": "true"}).returncode, 0)
        ww_dirty_dir = ww_scan_root / "shared-ww"
        ww_dirty_dir.mkdir(parents=True)
        ww_dirty_dir.chmod(0o777)
        (ww_dirty_dir / "stale-orphan-997.dat").write_text("orphan", encoding="utf-8")
        self.clear_logs()
        self.write_config(build_user_uid=997, find_uid_map={"997": real_uid}, hang_find_secs=0)
        res_retry_ok = self.run_script(
            self.installer,
            {
                "AF_PASS": "OrphanRetryOk!1",
                "AF_CHANGEDETECTION_ORPHAN_SCAN_ROOTS": str(orphan_clean_root),
                "AF_CHANGEDETECTION_ORPHAN_WW_ROOTS": str(ww_scan_root),
            },
        )
        self.assertEqual(res_retry_ok.returncode, 0, msg=res_retry_ok.stderr + "\n" + self.read_install_log())
        combined_retry = res_retry_ok.stdout + res_retry_ok.stderr + self.read_install_log()
        self.assertIn("switched to clean system UID 996", combined_retry)
        useradd_cmds = [c for c in self.read_commands() if c.get("cmd") == "useradd" and "changedetection-build" in c["args"]]
        self.assertTrue(any("--uid" in c["args"] and "996" in c["args"] for c in useradd_cmds), msg=f"Missing retry useradd --uid 996: {useradd_cmds}")
        self.assertTrue((self.tmp / "install/.changedetection.lock").is_file())

        # 3. Second hit (both UID 997 and retry UID 996 hit) -> fails closed with clear error naming UIDs, paths & resolution
        self.assertEqual(self.run_script(self.remover, {"DELETE_DATA": "true"}).returncode, 0)
        self.clear_logs()
        self.write_config(build_user_uid=997, find_uid_map={"997": real_uid, "996": real_uid}, hang_find_secs=0)
        res_second_hit = self.run_script(
            self.installer,
            {
                "AF_PASS": "OrphanSecondHit!1",
                "AF_CHANGEDETECTION_ORPHAN_SCAN_ROOTS": str(orphan_clean_root),
                "AF_CHANGEDETECTION_ORPHAN_WW_ROOTS": str(ww_scan_root),
            },
        )
        self.assertNotEqual(res_second_hit.returncode, 0)
        combined_2 = res_second_hit.stdout + res_second_hit.stderr + self.read_install_log()
        self.assertIn("UID 997", combined_2)
        self.assertIn("retry UID 996", combined_2)
        self.assertIn("stale-orphan-997.dat", combined_2)
        self.assertIn("Remove or chown", combined_2)
        state = json.loads((self.tmp / ".mock-state.json").read_text(encoding="utf-8"))
        self.assertFalse(state.get("user_changedetection_build"), msg="Fresh build user must be userdel'd after second orphan hit")
        self.assertFalse((self.tmp / "install/.changedetection.lock").exists())

        # 4. Orphan scan timeout honoured via timeout --foreground -> fails closed and removes account
        self.clear_logs()
        self.write_config(build_user_uid=997, find_uid_map={}, hang_find_secs=8)
        res_to = self.run_script(
            self.installer,
            {
                "AF_PASS": "OrphanTimeout!1",
                "AF_CHANGEDETECTION_ORPHAN_SCAN_ROOTS": str(orphan_clean_root),
                "AF_CHANGEDETECTION_ORPHAN_SCAN_TIMEOUT_SECS": "2",
            },
        )
        self.assertNotEqual(res_to.returncode, 0)
        combined_to = res_to.stdout + res_to.stderr + self.read_install_log()
        self.assertIn("timed out after 2s", combined_to)
        state_to = json.loads((self.tmp / ".mock-state.json").read_text(encoding="utf-8"))
        self.assertFalse(state_to.get("user_changedetection_build"), msg="Fresh build user must be userdel'd on scan timeout")
        self.assertFalse((self.tmp / "install/.changedetection.lock").exists())

    def test_large_history_txt_over_16mb_and_prestage_headroom_check(self):
        # Finding 6 (MINOR): >16 MB history.txt succeeds via uncapped streamed copy;
        # insufficient disk headroom is caught BEFORE stage_app_archive (no stop/swap).
        res1 = self.run_script(self.installer, {"AF_PASS": "HistPass!1"})
        self.assertEqual(res1.returncode, 0, msg=res1.stderr + "\n" + self.read_install_log())

        watch_uuid = "22222222-3333-4444-5555-666666666666"
        wdir = self.tmp / "var/lib/changedetection" / watch_uuid
        wdir.mkdir(parents=True, exist_ok=True)
        (wdir / "watch.json").write_text(json.dumps({"url": "https://example.com"}), encoding="utf-8")
        hist_path = wdir / "history.txt"
        line = b"1700000000,1700000000.txt\n"
        with hist_path.open("wb") as hf:
            # Write ~17 MB (> old 16 MB cap)
            chunk = line * 4096
            for _ in range(170):
                hf.write(chunk)
        self.assertGreater(hist_path.stat().st_size, 16 * 1024 * 1024)

        # 1. Pre-stage headroom failure aborts BEFORE systemctl stop or /opt swap
        self.clear_logs()
        res_low = self.run_script(
            self.installer,
            {"AF_PACKAGE_ACTION": "update", "AF_CHANGEDETECTION_TEST_AVAIL_BYTES": "1024"},
        )
        self.assertNotEqual(res_low.returncode, 0)
        combined_low = res_low.stdout + res_low.stderr + self.read_install_log()
        self.assertIn("Insufficient disk space before staging", combined_low)
        stop_cmds = [c for c in self.read_commands() if c.get("cmd") == "systemctl" and c.get("sub") == "stop"]
        self.assertEqual(stop_cmds, [], msg="Service must not be stopped when pre-stage snapshot headroom check fails")

        # 2. Normal update succeeds with >16 MB history.txt and snapshots it
        self.clear_logs()
        self.write_config(latest_version="0.71.5", catalog=make_catalog("0.71.5", include_sdist=True))
        res_ok = self.run_script(self.installer, {"AF_PACKAGE_ACTION": "update"})
        self.assertEqual(res_ok.returncode, 0, msg=res_ok.stderr + "\n" + self.read_install_log())
        self.assertEqual((self.tmp / "opt/changedetection/.af-version").read_text(encoding="utf-8").strip(), "0.71.5")

    def test_owner_uid_checks_exercised_via_nonroot_seam(self):
        # Finding 7 (MINOR): exercise owner-UID checks on pip report (~1504),
        # wheel-out dir (~2493), and built wheel file (~2513) without requiring root.
        # 1. Report owner mismatch
        res_rep = self.run_script(
            self.installer,
            {"AF_PASS": "OwnerRep!1", "AF_CHANGEDETECTION_TEST_EXPECTED_BUILD_UID": "99999"},
        )
        self.assertNotEqual(res_rep.returncode, 0)
        combined_rep = res_rep.stdout + res_rep.stderr + self.read_install_log()
        self.assertIn("pip resolution report has unexpected owner uid", combined_rep)

        # 2. Built wheel file owner mismatch (report passes, wheel-out dir passes, wheel file UID fails)
        self.clear_logs()
        log_p = self.tmp / "var/log/aetherflow/install-changedetection.log"
        if log_p.exists():
            log_p.unlink()
        res_whl_file = self.run_script(
            self.installer,
            {"AF_PASS": "OwnerWhlFile!1", "AF_CHANGEDETECTION_TEST_EXPECTED_WHEEL_FILE_UID": "99999"},
        )
        self.assertNotEqual(res_whl_file.returncode, 0)
        combined_wf = res_whl_file.stdout + res_whl_file.stderr + self.read_install_log()
        self.assertIn("has unexpected owner uid", combined_wf)

        # 3. Direct check of wheel-out directory owner mismatch inside import_and_validate_built_wheel
        src_text = self.installer.read_text(encoding="utf-8")
        m_gate = re.search(r"_af_changedetection_is_nonroot_test_harness\(\)\s*\{.*?\n\}", src_text, flags=re.DOTALL)
        m_fn = re.search(
            r"import_and_validate_built_wheel\(\)\s*\{.*?\n    printf '%s\\n' \"\$py_out\"\n\}",
            src_text,
            flags=re.DOTALL,
        )
        self.assertIsNotNone(m_gate)
        self.assertIsNotNone(m_fn)
        wout = self.tmp / "var/tmp/wout-owner"
        wdst = self.tmp / "var/tmp/wdst-owner"
        wout.mkdir()
        wdst.mkdir()
        sdist_p = self.tmp / "var/tmp/fg-owner.tar.gz"
        sdist_p.write_bytes(make_sdist_bytes("feedgen", "1.0.0"))
        probe = (
            "print_error() { echo \"$*\" >&2; }\n"
            f"{m_gate.group(0)}\n{m_fn.group(0)}\n"
            f"import_and_validate_built_wheel {str(wout)!r} {str(wdst)!r} {str(sdist_p)!r} feedgen 1.0.0 changedetection-build\n"
        )
        res_dir = subprocess.run(
            ["bash", "-c", probe],
            env=self.build_env({"AF_CHANGEDETECTION_TEST_EXPECTED_BUILD_UID": "99999"}),
            capture_output=True,
            text=True,
            timeout=30,
        )
        self.assertNotEqual(res_dir.returncode, 0)
        self.assertIn("Built wheel output directory owner mismatch", res_dir.stderr)

    def test_rollback_restores_removepassword_lock_and_cleans_before_update_archives(self):
        # Finding 9 (NIT): rollback restores consumed removepassword.lock and removes newly created
        # before-update-*.tar.gz archives while retaining pre-existing before-update-*.tar.gz files.
        res1 = self.run_script(self.installer, {"AF_PASS": "Nit9Pass!1"})
        self.assertEqual(res1.returncode, 0, msg=res1.stderr + "\n" + self.read_install_log())
        data_dir = self.tmp / "var/lib/changedetection"
        rpl = data_dir / "removepassword.lock"
        rpl.write_text("", encoding="utf-8")
        rpl.chmod(0o600)
        pre_arch = data_dir / "before-update-35-1699999999.tar.gz"
        pre_arch.write_bytes(b"pre-existing-archive")

        self.write_config(
            failure="readiness",
            latest_version="0.71.5",
            catalog=make_catalog("0.71.5"),
            create_before_update_archive="before-update-36-1700000000.tar.gz",
            consume_removepassword_lock=True,
        )
        res_fail = self.run_script(self.installer, {"AF_PACKAGE_ACTION": "update"})
        self.assertNotEqual(res_fail.returncode, 0)
        self.assertTrue(rpl.is_file(), msg="Rollback must restore consumed removepassword.lock")
        self.assertTrue(pre_arch.is_file(), msg="Rollback must retain pre-existing before-update archive")
        self.assertFalse(
            (data_dir / "before-update-36-1700000000.tar.gz").exists(),
            msg="Rollback must remove newly created before-update-*.tar.gz from failed run",
        )

    def test_platform_release_and_version_markers_compare_as_versions_when_parseable(self):
        # Finding 10 (NIT): platform_release / platform_version compare as PEP 440 versions
        # when both sides parse (e.g. 6.10.0 >= 6.8.0 is True, unlike string compare), else string.
        src_text = self.installer.read_text(encoding="utf-8")
        m = re.search(
            r"validate_resolved_dependency_graph\(\)\s*\{.*?<<'PYEOF'\n(.*?)\nPYEOF",
            src_text,
            flags=re.DOTALL,
        )
        self.assertIsNotNone(m)
        py_src = m.group(1)
        # Extract pure helper defs (from def norm_name up to verify_and_read_file_hash)
        start = py_src.index("def norm_name(")
        cutoff = py_src.index("def verify_and_read_file_hash(")
        helper_src = "import os, platform, re, sys\n" + py_src[start:cutoff]
        ns = {}
        exec(compile(helper_src, "marker_helpers", "exec"), ns)
        ns["ENV_MARKERS"]["platform_release"] = "6.10.0"
        self.assertTrue(ns["evaluate_marker"]('platform_release >= "6.8.0"', None))
        self.assertFalse(ns["evaluate_marker"]('platform_release < "6.8.0"', None))
        ns["ENV_MARKERS"]["platform_release"] = "6.10.0-45-generic"
        self.assertTrue(ns["evaluate_marker"]('platform_release == "6.10.0-45-generic"', None))
        self.assertFalse(ns["evaluate_marker"]('platform_release >= "6.8.0"', None))

    def test_pkill_pgrep_host_safety_refuses_invoking_uid_zero_and_non_mocked_binaries(self):
        # Finding 2 (MINOR, host safety):
        # 1. Both installer & remover refuse (fail closed, zero signals) when target UID == real invoking UID or 0.
        real_uid = os.getuid()
        self.assertNotEqual(real_uid, 0)

        for label, script_path, is_remover in (
            ("installer", self.installer, False),
            ("remover", self.remover, True),
        ):
            with self.subTest(script=label, case="invoking-uid"):
                self.clear_logs()
                (self.tmp / ".mock-state.json").write_text(
                    json.dumps({
                        "user_changedetection_build": True,
                        "group_changedetection_build": True,
                        "build_user_home": "/nonexistent",
                        "build_user_shell": "/usr/sbin/nologin",
                        "build_user_uid": real_uid,
                    }),
                    encoding="utf-8",
                )
                self.write_config(build_user_uid=real_uid)
                res = self.run_script(script_path, {"AF_PASS": "HostSafe!1"} if not is_remover else None)
                combined = res.stdout + res.stderr + self.read_install_log()
                self.assertIn(f"Refusing to signal invoking UID {real_uid}", combined)
                cmds = self.read_commands()
                self.assertEqual([c for c in cmds if c.get("cmd") == "pkill"], [], msg=f"{label} must never run pkill on invoking UID")
                self.assertEqual([c for c in cmds if c.get("cmd") == "runuser-kill"], [], msg=f"{label} must never runuser-kill invoking UID")
                if not is_remover:
                    self.assertNotEqual(res.returncode, 0)
                else:
                    # Remover must not userdel when kill refused
                    self.assertEqual([c for c in cmds if c.get("cmd") == "userdel" and "changedetection-build" in c["args"]], [])

            # Direct unit check of UID 0 refusal and non-mocked pkill/pgrep refusal in harness mode
            src = script_path.read_text(encoding="utf-8")
            fn_names = [
                "_af_changedetection_is_nonroot_test_harness",
                "close_all_extra_fds",
                "resolve_verified_build_user_uid",
                "kill_build_user_processes",
            ]
            if not is_remover:
                fn_names.insert(3, "_kill_uid_processes_safe")
            defs = []
            for fn in fn_names:
                m = re.search(rf"{fn}\(\)\s*\{{.*?\n\}}", src, flags=re.DOTALL)
                self.assertIsNotNone(m, msg=f"Missing {fn} in {label}")
                defs.append(m.group(0))
            preamble = (
                "APP_USER=changedetection\n"
                "print_error() { echo \"ERR: $*\" >&2; }\n"
                "print_warn() { echo \"WARN: $*\" >&2; }\n"
                + "\n".join(defs)
                + "\n"
            )

            with self.subTest(script=label, case="uid-zero"):
                self.clear_logs()
                (self.tmp / ".mock-state.json").write_text(
                    json.dumps({
                        "user_changedetection_build": True,
                        "group_changedetection_build": True,
                        "build_user_home": "/nonexistent",
                        "build_user_shell": "/usr/sbin/nologin",
                        "build_user_uid": 0,
                    }),
                    encoding="utf-8",
                )
                probe_zero = preamble + "kill_build_user_processes changedetection-build\n"
                r0 = subprocess.run(["bash", "-c", probe_zero], env=self.build_env(), capture_output=True, text=True, timeout=30)
                self.assertNotEqual(r0.returncode, 0)
                self.assertEqual([c for c in self.read_commands() if c.get("cmd") == "pkill"], [])

            for rogue_kind in ("pkill", "pgrep"):
                with self.subTest(script=label, case=f"non-mocked-{rogue_kind}"):
                    self.clear_logs()
                    (self.tmp / ".mock-state.json").write_text(
                        json.dumps({
                            "user_changedetection_build": True,
                            "group_changedetection_build": True,
                            "build_user_home": "/nonexistent",
                            "build_user_shell": "/usr/sbin/nologin",
                            "build_user_uid": 997,
                        }),
                        encoding="utf-8",
                    )
                    # Place ONLY the rogue pkill or pgrep in a dir OUTSIDE TEST_ROOT/mock-bin/ ahead of mock-bin
                    alt_bin = self.tmp / f"alt-bin-{rogue_kind}"
                    alt_bin.mkdir(exist_ok=True)
                    rogue_bin = alt_bin / rogue_kind
                    rogue_bin.write_text(f"#!/bin/sh\necho ROGUE_{rogue_kind.upper()}_RAN >&2\nexit 0\n", encoding="utf-8")
                    rogue_bin.chmod(0o755)

                    probe_nm = preamble + "kill_build_user_processes changedetection-build\n"
                    env_nm = self.build_env({"PATH": f"{alt_bin}:{self.mock_bin}:/usr/local/bin:/usr/bin:/bin"})
                    r_nm = subprocess.run(["bash", "-c", probe_nm], env=env_nm, capture_output=True, text=True, timeout=30)
                    self.assertNotEqual(r_nm.returncode, 0, msg=f"{label} must fail closed when {rogue_kind} is outside mock-bin")
                    self.assertIn("is not under", r_nm.stderr)
                    self.assertIn(rogue_kind, r_nm.stderr)
                    self.assertNotIn(f"ROGUE_{rogue_kind.upper()}_RAN", r_nm.stderr)
                    self.assertEqual([c for c in self.read_commands() if c.get("cmd") in ("pkill", "pgrep", "runuser-kill")], [])

    def test_kill_root_step_leftovers_selection_and_pidfd_signalling(self):
        # Finding 3 (MINOR): test pure select_leftover_pids on a fake proc tree + race-free pidfd signalling & fallback.
        import errno as _errno
        import signal as _signal

        src_text = self.installer.read_text(encoding="utf-8")
        m = re.search(
            r"_kill_root_step_leftovers\(\)\s*\{.*?<<'PYEOF'[^\n]*\n(.*?)\nPYEOF",
            src_text,
            flags=re.DOTALL,
        )
        self.assertIsNotNone(m)
        ns = {"__name__": "kill_leftovers"}
        exec(compile(m.group(1), "kill_leftovers", "exec"), ns)
        select_leftover_pids = ns["select_leftover_pids"]
        signal_leftover_pid = ns["signal_leftover_pid"]

        fake_proc = self.tmp / "fake-proc-leftovers"
        fake_proc.mkdir()
        my_uid = os.geteuid()
        my_pid = 500
        tok = b"AF_CD_STEP_ID=step-42"

        # 1. Exact token, matching uid -> SELECTED
        (fake_proc / "101").mkdir()
        (fake_proc / "101" / "environ").write_bytes(b"PATH=/usr/bin\x00AF_CD_STEP_ID=step-42\x00HOME=/tmp\x00")
        # 2. Substring/prefix mismatch -> NOT selected
        (fake_proc / "102").mkdir()
        (fake_proc / "102" / "environ").write_bytes(b"AF_CD_STEP_ID=step-420\x00XAF_CD_STEP_ID=step-42\x00")
        # 3. Missing token -> NOT selected
        (fake_proc / "103").mkdir()
        (fake_proc / "103" / "environ").write_bytes(b"PATH=/usr/bin\x00")
        # 4. Different euid (simulated via stat_fn) even with exact token -> NOT selected
        (fake_proc / "104").mkdir()
        (fake_proc / "104" / "environ").write_bytes(b"AF_CD_STEP_ID=step-42\x00")
        # 5. PID whose environ disappeared (no environ file) -> skipped cleanly
        (fake_proc / "105").mkdir()
        # 6. Own PID & PID 1 -> NOT selected even with exact token
        (fake_proc / str(my_pid)).mkdir()
        (fake_proc / str(my_pid) / "environ").write_bytes(b"AF_CD_STEP_ID=step-42\x00")
        (fake_proc / "1").mkdir()
        (fake_proc / "1" / "environ").write_bytes(b"AF_CD_STEP_ID=step-42\x00")

        class _FakeStat:
            def __init__(self, st_uid):
                self.st_uid = st_uid

        def fake_stat(path):
            if str(path).endswith("/104"):
                return _FakeStat(my_uid + 1)
            return os.stat(path)

        selected = select_leftover_pids(str(fake_proc), tok, my_pid, my_uid, stat_fn=fake_stat)
        self.assertEqual(selected, [101])

        # Also test environ disappearing dynamically between stat and open
        def disappearing_open(path, mode="rb"):
            if str(path).endswith("/101/environ"):
                raise FileNotFoundError(path)
            return open(path, mode)

        self.assertEqual(select_leftover_pids(str(fake_proc), tok, my_pid, my_uid, stat_fn=fake_stat, open_fn=disappearing_open), [])

        # Test pidfd signalling: opens pidfd -> re-verifies environ -> calls pidfd_send_signal -> closes pidfd
        events = []
        killed_fallback = []

        def mock_pidfd_open(pid, flags):
            events.append(("pidfd_open", pid, flags))
            return 77

        def mock_pidfd_send(fd, sig):
            events.append(("pidfd_send", fd, sig))

        def mock_close(fd):
            events.append(("close", fd))

        ok = signal_leftover_pid(
            str(fake_proc), 101, tok, my_uid,
            pidfd_open_fn=mock_pidfd_open,
            pidfd_send_fn=mock_pidfd_send,
            kill_fn=lambda p, s: killed_fallback.append((p, s)),
            close_fn=mock_close,
        )
        self.assertTrue(ok)
        self.assertEqual(events, [("pidfd_open", 101, 0), ("pidfd_send", 77, _signal.SIGKILL), ("close", 77)])
        self.assertEqual(killed_fallback, [])

        # PID reuse race: if environ no longer matches when re-verified after pidfd_open -> do NOT signal!
        events.clear()
        ok_reuse = signal_leftover_pid(
            str(fake_proc), 103, tok, my_uid,
            pidfd_open_fn=mock_pidfd_open,
            pidfd_send_fn=mock_pidfd_send,
            kill_fn=lambda p, s: killed_fallback.append((p, s)),
            close_fn=mock_close,
        )
        self.assertFalse(ok_reuse)
        self.assertEqual(events, [("pidfd_open", 103, 0), ("close", 77)])
        self.assertEqual(killed_fallback, [])

        # Fallback to os.kill ONLY when pidfd_open raises ENOSYS
        def mock_pidfd_enosys(pid, flags):
            raise OSError(_errno.ENOSYS, "not implemented")

        ok_fb = signal_leftover_pid(
            str(fake_proc), 101, tok, my_uid,
            pidfd_open_fn=mock_pidfd_enosys,
            pidfd_send_fn=mock_pidfd_send,
            kill_fn=lambda p, s: killed_fallback.append((p, s)),
            close_fn=mock_close,
        )
        self.assertTrue(ok_fb)
        self.assertEqual(killed_fallback, [(101, _signal.SIGKILL)])

    def test_pep440_specifier_edges_and_prerelease_rules(self):
        # Finding 6 (NIT):
        # 1. Pure PEP 440 edge tests matching PyPA packaging 26.4 rules
        src_text = self.installer.read_text(encoding="utf-8")
        m = re.search(
            r"validate_resolved_dependency_graph\(\)\s*\{.*?<<'PYEOF'\n(.*?)\nPYEOF",
            src_text,
            flags=re.DOTALL,
        )
        self.assertIsNotNone(m)
        py_src = m.group(1)
        start = py_src.index("def norm_name(")
        cutoff = py_src.index("def verify_and_read_file_hash(")
        helper_src = "import os, platform, re, sys\n" + py_src[start:cutoff]
        ns = {}
        exec(compile(helper_src, "pep440_helpers", "exec"), ns)
        cmp_v = ns["compare_versions"]
        parse_req = ns["parse_requirement"]

        # Reject local segment in <=, >=, <, >, ~= specifiers
        for bad_spec in ("pkg<=1.0+local", "pkg>=1.0+local", "pkg<1.0+local", "pkg>1.0+local", "pkg~=1.0+local"):
            with self.subTest(bad_spec=bad_spec):
                with self.assertRaises(ValueError):
                    parse_req(bad_spec)
        # Allow local segment on ==, !=, ===
        self.assertEqual(parse_req("pkg==1.0+local")[2], [("==", "1.0+local")])
        self.assertEqual(parse_req("pkg!=1.0+local")[2], [("!=", "1.0+local")])
        self.assertTrue(cmp_v("1.0+local", "==", "1.0+local"))
        self.assertFalse(cmp_v("1.0", "==", "1.0+local"))

        # Exclusive >V per PyPA packaging 26.4 (src/packaging/_ranges.py:691-707, tests/test_specifiers.py:475-486, 555-566)
        self.assertFalse(cmp_v("2.0.post1", ">", "2"))
        self.assertFalse(cmp_v("2.0.post1.dev1", ">", "2"))
        self.assertFalse(cmp_v("2.0+local", ">", "2"))
        self.assertFalse(cmp_v("2.0.post1+local", ">", "2"))
        self.assertFalse(cmp_v("1.0rc1.post1", ">", "1.0rc1"))
        self.assertFalse(cmp_v("1.0rc1.post1.dev1", ">", "1.0rc1"))
        self.assertFalse(cmp_v("1.0rc1+local", ">", "1.0rc1"))
        self.assertFalse(cmp_v("1.0.dev1+local", ">", "1.0.dev1"))
        self.assertFalse(cmp_v("1.0.post1+local", ">", "1.0.post1"))
        self.assertTrue(cmp_v("1.0.post1", ">", "1.0rc1"))
        self.assertTrue(cmp_v("1.0+local", ">", "1.0rc1"))
        self.assertTrue(cmp_v("1.0+local", ">", "1.0.dev1"))
        self.assertTrue(cmp_v("1.0rc2+local", ">", "1.0rc1"))
        self.assertTrue(cmp_v("1.0.post2+local", ">", "1.0.post1"))

        # Exclusive <V per PyPA packaging 26.4 (src/packaging/_ranges.py:709-716, tests/test_specifiers.py:567-579)
        self.assertFalse(cmp_v("2.0.dev1", "<", "2"))
        self.assertFalse(cmp_v("2.0a1", "<", "2"))
        self.assertFalse(cmp_v("2.0a1.post1", "<", "2"))
        self.assertFalse(cmp_v("2.0c1.post1.dev1", "<", "2"))
        self.assertFalse(cmp_v("2.0.post1.dev1", "<", "2.0.post1"))
        self.assertTrue(cmp_v("1.9.post1", "<", "2"))
        self.assertTrue(cmp_v("2.0.post0", "<", "2.0.post1"))

        # 2. End-to-end pre-release opt-in rules:
        def build_pre_cat(cdio_reqs, flask_reqs, werkzeug_ver="3.2.0a1", werkzeug_releases=None):
            def we(name, ver, reqs, extra=None):
                dist = re.sub(r"[-_.]+", "_", name).lower()
                fname = f"{dist}-{ver}-py3-none-any.whl"
                raw = make_wheel_bytes(name, ver, reqs)
                d = {
                    "filename": fname,
                    "url": f"https://files.pythonhosted.org/packages/aa/bb/{fname}",
                    "sha256": hashlib.sha256(raw).hexdigest(),
                    "requires_dist": list(reqs),
                    "kind": "whl",
                }
                if extra:
                    d.update(extra)
                return d
            w_extra = {"releases": werkzeug_releases} if werkzeug_releases is not None else None
            return {
                "changedetection.io==0.71.4": we("changedetection.io", "0.71.4", cdio_reqs, {"requires_python": ">=3.11"}),
                "flask==3.1.0": we("flask", "3.1.0", flask_reqs),
                f"werkzeug=={werkzeug_ver}": we("werkzeug", werkzeug_ver, [], w_extra),
            }

        # (a) ANY parent opts in: changedetection.io requests >=3.2.0a1 while flask only requests >=3.1 -> ACCEPTED
        self.clear_logs()
        self.write_config(
            catalog=build_pre_cat(["flask>=3.1", "werkzeug>=3.2.0a1"], ["werkzeug>=3.1"]),
            pypi_pkg_releases={},
            failure="",
        )
        res_any_parent = self.run_script(self.installer, {"AF_PASS": "PreAnyParent!1"})
        self.assertEqual(res_any_parent.returncode, 0, msg=res_any_parent.stderr + "\n" + self.read_install_log())
        self.assertEqual(self.run_script(self.remover, {"DELETE_DATA": "true"}).returncode, 0)

        # (b) Only-matching release on PyPI (pip's rule): neither parent opts in, but no final satisfies >3.1.9 -> ACCEPTED
        only_pre_rels = {
            "3.1.9": [{"filename": "werkzeug-3.1.9-py3-none-any.whl", "yanked": False}],
            "3.2.0a1": [{"filename": "werkzeug-3.2.0a1-py3-none-any.whl", "yanked": False}],
        }
        self.clear_logs()
        self.write_config(
            catalog=build_pre_cat(["flask>=3.1", "werkzeug>3.1.9"], ["werkzeug>=3.1"], werkzeug_releases=only_pre_rels),
            pypi_pkg_releases={},
            failure="",
        )
        res_only_pre = self.run_script(self.installer, {"AF_PASS": "PreOnlyMatch!1"})
        self.assertEqual(res_only_pre.returncode, 0, msg=res_only_pre.stderr + "\n" + self.read_install_log())
        self.assertEqual(self.run_script(self.remover, {"DELETE_DATA": "true"}).returncode, 0)

        # (c) Final release DOES satisfy >=3.1 on PyPI and no parent opts in -> REFUSED
        self.clear_logs()
        log_p = self.tmp / "var/log/aetherflow/install-changedetection.log"
        if log_p.exists():
            log_p.unlink()
        self.write_config(
            catalog=build_pre_cat(["flask>=3.1", "werkzeug>=3.1"], ["werkzeug>=3.1"], werkzeug_releases=only_pre_rels),
            pypi_pkg_releases={},
            failure="",
        )
        res_refuse_pre = self.run_script(self.installer, {"AF_PASS": "PreRefuse!1"})
        self.assertNotEqual(res_refuse_pre.returncode, 0)
        combined_ref = res_refuse_pre.stdout + res_refuse_pre.stderr + self.read_install_log()
        self.assertIn("unrequested pre-release", combined_ref)

    def test_raisable_seeder_timeout_warns_and_caps_at_global_deadline(self):
        # Finding 7 (NIT): AF_CHANGEDETECTION_SEED_TIMEOUT_SECS > 300 is accepted with warning and capped by global deadline.
        self.clear_logs()
        res1 = self.run_script(
            self.installer,
            {"AF_PASS": "SeedRaise!1", "AF_CHANGEDETECTION_SEED_TIMEOUT_SECS": "600"},
        )
        self.assertEqual(res1.returncode, 0, msg=res1.stderr + "\n" + self.read_install_log())
        combined1 = res1.stdout + res1.stderr + self.read_install_log()
        self.assertIn("Using raised offline datastore seeder timeout AF_CHANGEDETECTION_SEED_TIMEOUT_SECS=600s", combined1)
        seed_to_cmds = [c for c in self.read_commands() if c.get("cmd") == "timeout" and "changedetection" in c["args"] and "changedetection-build" not in c["args"]]
        self.assertTrue(seed_to_cmds, msg=f"Missing seeder timeout command: {self.read_commands()}")
        self.assertTrue(any(" 600 " in c["args"] for c in seed_to_cmds), msg=f"Expected 600s seeder timeout: {seed_to_cmds}")

        # Raised above remaining global deadline -> capped by global deadline
        self.assertEqual(self.run_script(self.remover, {"DELETE_DATA": "true"}).returncode, 0)
        self.clear_logs()
        res2 = self.run_script(
            self.installer,
            {
                "AF_PASS": "SeedRaiseCap!1",
                "AF_CHANGEDETECTION_TIME_BUDGET_SECS": "650",
                "AF_CHANGEDETECTION_SEED_TIMEOUT_SECS": "900",
            },
        )
        self.assertEqual(res2.returncode, 0, msg=res2.stderr + "\n" + self.read_install_log())
        seed_to_cmds2 = [c for c in self.read_commands() if c.get("cmd") == "timeout" and "changedetection" in c["args"] and "changedetection-build" not in c["args"]]
        self.assertTrue(seed_to_cmds2)
        m_cap = re.search(r"--kill-after=\d+\s+(\d+)\s+", seed_to_cmds2[-1]["args"])
        self.assertIsNotNone(m_cap)
        self.assertLessEqual(int(m_cap.group(1)), 650)

    def test_build_user_pip_output_sanitized_in_install_log(self):
        # Finding 8 (NIT): build-user pip stdout/stderr is prefixed with "[build] ",
        # ANSI escapes & control chars stripped, and [PROGRESS: neutralized.
        self.clear_logs()
        log_p = self.tmp / "var/log/aetherflow/install-changedetection.log"
        if log_p.exists():
            log_p.unlink()
        self.write_config(emit_malicious_build_output=True, catalog=make_catalog("0.71.4", include_sdist=True), failure="")
        res = self.run_script(self.installer, {"AF_PASS": "LogSanitize!1"})
        self.assertEqual(res.returncode, 0, msg=res.stderr + "\n" + self.read_install_log())
        log_text = self.read_install_log()
        build_lines = [ln for ln in log_text.splitlines() if "[build] " in ln]
        self.assertGreaterEqual(len(build_lines), 4, msg=f"Expected sanitized [build] lines in install log:\n{log_text}")
        for ln in build_lines:
            self.assertTrue(ln.startswith("[build] "), msg=f"Build output line not prefixed with [build] : {ln!r}")
            self.assertNotIn("\x1b", ln)
            self.assertNotIn("\x07", ln)
            self.assertNotIn("\x00", ln)
            self.assertNotIn("\r", ln)
            self.assertNotIn("[PROGRESS:", ln)
        joined = "\n".join(build_lines)
        self.assertIn("RESOLVE-ANSI", joined)
        self.assertIn("WHEEL-ANSI", joined)
        self.assertIn("[progress-redacted: 100] spoof-resolve", joined)
        self.assertIn("[progress-redacted: 100] spoof-wheel", joined)
        self.assertIn("[progress-redacted: 99] split-wheel", joined)
        self.assertIn("[build] [ERROR] spoofed-error", joined)

    def test_built_wheel_strict_variants_rejected(self):
        # Finding 9 (NIT): repo coverage for all strict-wheel variants:
        # .data/, .pth, extra top-level file/dir, case-variant second dist-info,
        # dist-info INSTALLER, tampered .py, added .py, and RECORD hash mismatch / missing entry.
        cases = (
            ("wheel-data", "forbidden .data directory"),
            ("wheel-pth", "forbidden .pth file"),
            ("wheel-extra-top", "unexpected top-level file"),
            ("wheel-extra-top-dir", "unexpected top-level directory"),
            ("wheel-case-variant-dist-info", "multiple dist-info directories"),
            ("wheel-dist-info-installer", "non-allowlisted dist-info member"),
            ("wheel-tamper-py", "differs from root-verified sdist"),
            ("wheel-added-py", "missing from root-verified sdist"),
            ("wheel-record-hash-mismatch", "RECORD digest/size mismatch"),
            ("wheel-record-missing", "RECORD is missing archive members"),
        )
        for fail_mode, expected_substr in cases:
            with self.subTest(failure_mode=fail_mode):
                self.clear_logs()
                log_p = self.tmp / "var/log/aetherflow/install-changedetection.log"
                if log_p.exists():
                    log_p.unlink()
                self.write_config(catalog=make_catalog("0.71.4", include_sdist=True), failure=fail_mode)
                res = self.run_script(self.installer, {"AF_PASS": "StrictWhl!1"})
                self.assertNotEqual(res.returncode, 0, msg=f"{fail_mode} must fail closed")
                combined = res.stdout + res.stderr + self.read_install_log()
                self.assertIn(expected_substr, combined)
                final_installs = [
                    c for c in self.read_pip_calls()
                    if c["effective_user"] == "root" and "--find-links" in c["args"]
                ]
                self.assertEqual(final_installs, [], msg=f"Final root pip install must not run on {fail_mode}")
                self.assertFalse((self.tmp / "install/.changedetection.lock").exists())

    def test_default_paths_are_rewritable_without_env_overrides(self):
        installer_src = (ROOT / "packages/package/install/installpackage-changedetection").read_text(encoding="utf-8")
        remover_src = (ROOT / "packages/package/remove/removepackage-changedetection").read_text(encoding="utf-8")
        for label, src in (("installpackage-changedetection", installer_src), ("removepackage-changedetection", remover_src)):
            for forbidden in (
                ":-/var/lib/aetherflow",
                ":-/var/log/aetherflow",
                ":-/var/tmp",
            ):
                self.assertNotIn(
                    forbidden,
                    src,
                    f"{label} must assign default paths to plain variables before parameter expansion so fixture path rewriting captures them",
                )
        self.assertIn('_AF_DEFAULT_PRIMARY_CREDS_FILE="/var/lib/aetherflow/.master.creds"', installer_src)
        self.assertIn('DEFAULT_LOGFILE="/var/log/aetherflow/install-${PACKAGE_NAME}.log"', installer_src)
        self.assertIn('DEFAULT_SCRATCH_ROOT="/var/tmp"', installer_src)
        self.assertIn('DEFAULT_SCRATCH_ROOT="/var/tmp"', remover_src)
        self.assertIn('DEFAULT_LOGFILE="/var/log/aetherflow/remove-${PACKAGE_NAME}.log"', remover_src)


@unittest.skipUnless(os.name == "posix" and shutil.which("bash"), "Requires Linux Bash")
class ChangedetectionCatalogLifecycleContract(unittest.TestCase):
    assert_catalog_package_lifecycle = matrix.CatalogLifecycleMatrix.assert_catalog_package_lifecycle
    verify_active_state = matrix.CatalogLifecycleMatrix.verify_active_state
    verify_version_receipts_removed = matrix.CatalogLifecycleMatrix.verify_version_receipts_removed

    def test_catalog_lifecycle_contract(self):
        self.assert_catalog_package_lifecycle("changedetection")


if __name__ == "__main__":
    unittest.main()
