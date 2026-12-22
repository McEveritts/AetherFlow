#!/usr/bin/env python3
"""Hermetic mocked lifecycle tests for the Houndarr AetherMarketplace installer and remover."""

import base64
import fcntl
import hashlib
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import io
import json
import marshal
import os
from pathlib import Path
import re
import shutil
import sqlite3
import stat
import subprocess
import sys
import tarfile
import tempfile
import threading
import unittest

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "tests"))
from installer_test_helpers import (  # noqa: E402
    replace_paths_once,
    stage_common_sh_into,
)
import test_marketplace_catalog_lifecycle_matrix as matrix  # noqa: E402

REAL_GIT = shutil.which("git") or "/usr/bin/git"
REAL_PYTHON3 = sys.executable
REAL_FLOCK = shutil.which("flock") or "/usr/bin/flock"
REAL_DF = shutil.which("df") or "/usr/bin/df"
REAL_FIND = shutil.which("find") or "/usr/bin/find"

SAMPLE_SHA_A = "a" * 64
SAMPLE_SHA_B = "b" * 64
SAMPLE_SHA_C = "c" * 64
SAMPLE_SRI_1 = "sha512-" + base64.b64encode(b"1" * 64).decode("ascii")
SAMPLE_SRI_2 = "sha512-" + base64.b64encode(b"2" * 64).decode("ascii")

DEFAULT_PNPM_LOCK = f"""lockfileVersion: '9.0'

importers:
  .:
    devDependencies:
      '@tailwindcss/cli':
        specifier: ^4.0.0
        version: 4.2.4
      tailwindcss:
        specifier: ^4.0.0
        version: 4.2.4

packages:

  '@tailwindcss/cli@4.2.4':
    resolution: {{integrity: {SAMPLE_SRI_1}}}

  tailwindcss@4.2.4:
    resolution: {{integrity: {SAMPLE_SRI_2}}}
"""

# Lightweight hermetic Houndarr Python package implementing the exact upstream
# offline-seeding interfaces verified in av1155/houndarr v1.14.0:
#   - houndarr.bootstrap.bootstrap_non_web(data_dir=...)
#   - houndarr.database.close_all_pools()
#   - houndarr.repositories.settings.{get_setting,set_setting}
#   - houndarr.auth.setup.{is_setup_complete,set_username,set_password,validate_username,check_credentials}
MOCK_HOUNDARR_BOOTSTRAP_PY = '''"""Hermetic test stub for houndarr.bootstrap."""
import json
import os
from pathlib import Path
import sqlite3

from houndarr.database import set_db_path

def bootstrap_non_web(data_dir: str, **overrides):
    os.environ["HOUNDARR_DATA_DIR"] = data_dir
    base = Path(data_dir)
    base.mkdir(parents=True, exist_ok=True)
    env_ret = os.environ.get("HOUNDARR_LOG_RETENTION_DAYS")
    override_ret = overrides.get("log_retention_days")
    if override_ret is not None:
        effective_ret = int(override_ret)
    elif env_ret is not None and env_ret.strip() != "":
        effective_ret = int(env_ret.strip())
    else:
        effective_ret = 30
    with (base.parent / "bootstrap-retention.jsonl").open("a", encoding="utf-8") as fh:
        fh.write(json.dumps({
            "env": env_ret,
            "override": override_ret,
            "effective": effective_ret,
        }) + "\\n")
    key_path = base / "houndarr.masterkey"
    if not key_path.exists():
        fd = os.open(str(key_path), os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
        try:
            os.write(fd, b"mock-fernet-master-key-32-bytes-seed==")
        finally:
            os.close(fd)
    db_path = base / "houndarr.db"
    set_db_path(str(db_path))
    conn = sqlite3.connect(str(db_path))
    try:
        conn.execute(
            "CREATE TABLE IF NOT EXISTS settings (key TEXT PRIMARY KEY, value TEXT NOT NULL)"
        )
        conn.commit()
    finally:
        conn.close()
    return {"data_dir": data_dir, "log_retention_days": effective_ret}, db_path, key_path.read_bytes()
'''

MOCK_HOUNDARR_DATABASE_PY = '''"""Hermetic test stub for houndarr.database."""
import os
from pathlib import Path

_DB_PATH = None

def set_db_path(path: str) -> None:
    global _DB_PATH
    _DB_PATH = path

def get_db_path() -> str:
    if _DB_PATH:
        return _DB_PATH
    return str(Path(os.environ.get("HOUNDARR_DATA_DIR", "/var/lib/houndarr")) / "houndarr.db")

async def close_all_pools() -> None:
    return None
'''

MOCK_HOUNDARR_SETTINGS_REPO_PY = '''"""Hermetic test stub for houndarr.repositories.settings."""
import sqlite3
from houndarr.database import get_db_path

async def get_setting(key: str):
    conn = sqlite3.connect(get_db_path())
    try:
        cur = conn.execute("SELECT value FROM settings WHERE key = ?", (key,))
        row = cur.fetchone()
        return str(row[0]) if row else None
    finally:
        conn.close()

async def set_setting(key: str, value: str) -> None:
    conn = sqlite3.connect(get_db_path())
    try:
        conn.execute(
            "INSERT INTO settings (key, value) VALUES (?, ?)"
            " ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            (key, value),
        )
        conn.commit()
    finally:
        conn.close()
'''

MOCK_HOUNDARR_SETUP_PY = '''"""Hermetic test stub for houndarr.auth.setup."""
import hashlib
from hmac import compare_digest
import os
import re

from houndarr.repositories.settings import get_setting, set_setting

USERNAME_MIN_LENGTH = 3
USERNAME_MAX_LENGTH = 32
_USERNAME_PATTERN = re.compile(r"^[a-z0-9_.-]+$")

def normalize_username(username: str) -> str:
    return username.strip().lower()

def validate_username(username: str):
    normalized = normalize_username(username)
    if not normalized:
        return "Username is required."
    if len(normalized) < USERNAME_MIN_LENGTH or len(normalized) > USERNAME_MAX_LENGTH:
        return "Username must be 3-32 characters."
    if _USERNAME_PATTERN.fullmatch(normalized) is None:
        return "Username may only contain lowercase letters, numbers, dots, dashes, or underscores."
    return None

def _hash_pw(password: str) -> str:
    return "mock-bcrypt$" + hashlib.sha256(password.encode("utf-8")).hexdigest()

async def is_setup_complete() -> bool:
    if os.environ.get("TEST_SIMULATE_ALREADY_INITIALIZED") == "1":
        return True
    return (await get_setting("password_hash")) is not None

async def set_username(username: str) -> None:
    await set_setting("username", normalize_username(username))

async def set_password(password: str) -> None:
    await set_setting("password_hash", _hash_pw(password))

async def check_password(password: str) -> bool:
    stored_hash = await get_setting("password_hash")
    if not stored_hash:
        return False
    return compare_digest(_hash_pw(password), stored_hash)

async def rotate_session_secret() -> None:
    await set_setting("session_secret", os.urandom(32).hex())

async def check_credentials(username: str, password: str) -> bool:
    stored_hash = await get_setting("password_hash")
    stored_user = await get_setting("username")
    if not stored_hash or not stored_user:
        return False
    return compare_digest(normalize_username(username), normalize_username(stored_user)) and compare_digest(
        _hash_pw(password), stored_hash
    )
'''


def run_real_git(cwd: Path, home_dir: Path, *args: str) -> str:
    env = {
        "PATH": "/usr/bin:/bin",
        "HOME": str(home_dir),
        "LANG": "C.UTF-8",
        "LC_ALL": "C.UTF-8",
        "TMPDIR": "/var/tmp",
        "GIT_AUTHOR_NAME": "AetherFlow Test",
        "GIT_AUTHOR_EMAIL": "test@aetherflow.invalid",
        "GIT_COMMITTER_NAME": "AetherFlow Test",
        "GIT_COMMITTER_EMAIL": "test@aetherflow.invalid",
    }
    res = subprocess.run(
        [REAL_GIT, *args],
        cwd=str(cwd),
        env=env,
        capture_output=True,
        text=True,
        timeout=120,
    )
    if res.returncode != 0:
        raise AssertionError(f"git {' '.join(args)} failed: {res.stdout}{res.stderr}")
    return res.stdout.strip()


def make_uv_lock(
    *,
    include_hash: bool = True,
    registry_url: str = "https://pypi.org/simple",
    uvicorn_ver: str = "0.47.0",
    cyclic_markers: bool = False,
) -> str:
    hash_a = f', hash = "sha256:{SAMPLE_SHA_A}"' if include_hash else ""
    hash_b = f', hash = "sha256:{SAMPLE_SHA_B}"' if include_hash else ""
    hash_c = f', hash = "sha256:{SAMPLE_SHA_C}"' if include_hash else ""
    extra_root = '\n    { name = "cycle-a", marker = "sys_platform == \'linux\'" },' if cyclic_markers else ""
    cyclic_block = ""
    if cyclic_markers:
        cyclic_block = f"""
[[package]]
name = "cycle-a"
version = "1.0.0"
source = {{ registry = "{registry_url}" }}
dependencies = [
    {{ name = "cycle-b", marker = "python_version >= '3.13'" }},
]
wheels = [
    {{ url = "https://files.pythonhosted.org/cycle_a-1.0.0-py3-none-any.whl"{hash_a} }},
]

[[package]]
name = "cycle-b"
version = "1.0.0"
source = {{ registry = "{registry_url}" }}
dependencies = [
    {{ name = "cycle-a", marker = "sys_platform != 'win32'" }},
]
wheels = [
    {{ url = "https://files.pythonhosted.org/cycle_b-1.0.0-py3-none-any.whl"{hash_b} }},
]
"""
    return f"""version = 1
revision = 5
requires-python = ">=3.13"

[[package]]
name = "houndarr"
source = {{ editable = "." }}
dependencies = [
    {{ name = "fastapi" }},
    {{ name = "uvicorn", extra = ["standard"] }},{extra_root}
]
dev-dependencies = {{ dev = [{{ name = "pytest" }}] }}

[[package]]
name = "fastapi"
version = "0.165.0"
source = {{ registry = "{registry_url}" }}
sdist = {{ url = "https://files.pythonhosted.org/fastapi-0.165.0.tar.gz"{hash_a} }}
wheels = [
    {{ url = "https://files.pythonhosted.org/fastapi-0.165.0-py3-none-any.whl"{hash_b} }},
]

[[package]]
name = "uvicorn"
version = "{uvicorn_ver}"
source = {{ registry = "{registry_url}" }}
wheels = [
    {{ url = "https://files.pythonhosted.org/uvicorn-{uvicorn_ver}-py3-none-any.whl"{hash_c} }},
]

[package.optional-dependencies]
standard = [
    {{ name = "uvloop", marker = "sys_platform != 'win32'" }},
    {{ name = "colorama", marker = "sys_platform == 'win32'" }},
]

[[package]]
name = "uvloop"
version = "0.22.1"
source = {{ registry = "{registry_url}" }}
wheels = [
    {{ url = "https://files.pythonhosted.org/uvloop-0.22.1-cp313-cp313-manylinux_2_17_x86_64.whl"{hash_a} }},
]

[[package]]
name = "colorama"
version = "0.4.6"
source = {{ registry = "{registry_url}" }}
wheels = [
    {{ url = "https://files.pythonhosted.org/colorama-0.4.6-py3-none-any.whl"{hash_b} }},
]

[[package]]
name = "pytest"
version = "9.0.3"
source = {{ registry = "{registry_url}" }}
wheels = [
    {{ url = "https://files.pythonhosted.org/pytest-9.0.3-py3-none-any.whl"{hash_c} }},
]
{cyclic_block}"""


def make_fake_node_tarball(dest: Path, top_dir: str, node_version: str) -> str:
    """Create a minimal .tar.xz Node 24 archive (verified by SHASUMS256.txt)."""
    major = node_version.split(".")[0]
    node_script = (
        "#!/bin/sh\n"
        f'if [ "${{1:-}}" = "-v" ] || [ "${{1:-}}" = "--version" ]; then printf "v{node_version}\\n"; exit 0; fi\n'
        'if [ "${1:-}" = "-e" ]; then\n'
        f'  case "${{2:-}}" in *"!== {major}"*) exit 0 ;; esac\n'
        '  exit 0\n'
        'fi\n'
        'exit 0\n'
    ).encode("utf-8")

    with tarfile.open(dest, "w:xz") as tar:
        info = tarfile.TarInfo(f"{top_dir}/bin/node")
        info.size = len(node_script)
        info.mode = 0o755
        tar.addfile(info, io.BytesIO(node_script))
    return hashlib.sha256(dest.read_bytes()).hexdigest()


def make_fake_pnpm_tarball(dest: Path, root: Path, *, restrictive_modes: bool = False) -> str:
    """Create a minimal pnpm-linux-x64.tar.gz matching pnpm v11 standalone release archives."""
    pnpm_script = (
        f"#!{REAL_PYTHON3}\n"
        "import json, os, pathlib, shutil, stat, sys\n"
        f"root = pathlib.Path({str(root)!r})\n"
        "state_file = root / '.af-test-state.json'\n"
        "st = json.loads(state_file.read_text(encoding='utf-8')) if state_file.exists() else {}\n"
        "args = sys.argv[1:]\n"
        "tools_dir = pathlib.Path(__file__).resolve().parent\n"
        "modes = {'.': stat.S_IMODE(tools_dir.lstat().st_mode)}\n"
        "for dirpath, dirnames, filenames in os.walk(tools_dir, followlinks=False):\n"
        "    for name in (*dirnames, *filenames):\n"
        "        p = pathlib.Path(dirpath) / name\n"
        "        rel = p.relative_to(tools_dir).as_posix()\n"
        "        modes[rel] = stat.S_IMODE(p.lstat().st_mode)\n"
        "(root / 'pnpm-tools-modes.json').write_text(json.dumps(modes), encoding='utf-8')\n"
        "extra_fds = sorted(int(x) for x in os.listdir('/proc/self/fd') if x.isdigit() and int(x) > 2 and os.path.exists(f'/proc/self/fd/{x}'))\n"
        "with (root / 'commands.jsonl').open('a', encoding='utf-8') as fh:\n"
        "    fh.write(json.dumps(['pnpm', *args, {'user': os.environ.get('USER', ''), 'cwd': str(pathlib.Path.cwd()), 'extra_fds': extra_fds, 'maint_fd_env': 'AF_MAINTENANCE_GUARD_FD' in os.environ}]) + '\\n')\n"
        "if args == ['run', 'build-css']:\n"
        "    css_dir = pathlib.Path.cwd() / 'src/houndarr/static/css'\n"
        "    if st.get('TEST_SYMLINK_CSS_DIR') == '1':\n"
        "        secret_dir = root / 'secret-css-target'\n"
        "        secret_dir.mkdir(parents=True, exist_ok=True)\n"
        "        (secret_dir / 'app.built.css').write_text('/* exfiltrated-secret */\\n', encoding='utf-8')\n"
        "        shutil.rmtree(css_dir, ignore_errors=True)\n"
        "        css_dir.symlink_to(secret_dir)\n"
        "        sys.exit(0)\n"
        "    css_dir.mkdir(parents=True, exist_ok=True)\n"
        "    (css_dir / 'app.built.css').write_text('/* built-tailwind-css */ body{color:#fff;}\\n', encoding='utf-8')\n"
        "sys.exit(0)\n"
    ).encode("utf-8")

    with tarfile.open(dest, "w:gz") as tar:
        info = tarfile.TarInfo("pnpm")
        info.size = len(pnpm_script)
        info.mode = 0o700 if restrictive_modes else 0o755
        tar.addfile(info, io.BytesIO(pnpm_script))
        if restrictive_modes:
            d_info = tarfile.TarInfo("dist")
            d_info.type = tarfile.DIRTYPE
            d_info.mode = 0o700
            tar.addfile(d_info)
            helper_bytes = b"/* pnpm helper */\n"
            h_info = tarfile.TarInfo("dist/helper.js")
            h_info.size = len(helper_bytes)
            h_info.mode = 0o600
            tar.addfile(h_info, io.BytesIO(helper_bytes))
    return hashlib.sha256(dest.read_bytes()).hexdigest()


def make_fake_pbs_tarball(dest: Path, root: Path, *, restrictive_modes: bool = False) -> str:
    """Create a minimal astral-sh/python-build-standalone CPython 3.13 tarball."""
    py_script = (
        f"#!{REAL_PYTHON3}\n"
        "import json, os, pathlib, sys\n"
        f"root = pathlib.Path({str(root)!r})\n"
        f"REAL_PYTHON3 = {REAL_PYTHON3!r}\n"
        "args = sys.argv[1:]\n"
        "if '-c' in args:\n"
        "    code = args[args.index('-c') + 1]\n"
        "    if 'sys.version_info' in code:\n"
        "        if 'micro' in code:\n"
        "            print('3.13.7')\n"
        "        else:\n"
        "            print('3.13')\n"
        "        sys.exit(0)\n"
        "if len(args) >= 3 and args[0] == '-m' and args[1] == 'venv':\n"
        "    with (root / 'commands.jsonl').open('a', encoding='utf-8') as fh:\n"
        "        fh.write(json.dumps(['standalone-python3', *args]) + '\\n')\n"
        "    venv_dir = pathlib.Path(args[-1])\n"
        "    bin_dir = venv_dir / 'bin'\n"
        "    bin_dir.mkdir(parents=True, exist_ok=True)\n"
        "    self_bin = pathlib.Path(__file__).resolve()\n"
        "    (venv_dir / 'pyvenv.cfg').write_text(f'home = {self_bin.parent}\\nversion = 3.13.7\\n', encoding='utf-8')\n"
        "    py_link = bin_dir / 'python'\n"
        "    if py_link.exists() or py_link.is_symlink():\n"
        "        py_link.unlink()\n"
        "    py_link.symlink_to(str(self_bin))\n"
        "    (bin_dir / 'activate').write_text(f'VIRTUAL_ENV=\"{venv_dir}\"\\nexport VIRTUAL_ENV\\n', encoding='utf-8')\n"
        "    pip_bin = bin_dir / 'pip'\n"
        "    pip_bin.write_text(\n"
        "        f'#!{REAL_PYTHON3}\\n'\n"
        "        'import json, pathlib, sys\\n'\n"
        "        f'root = pathlib.Path({str(root)!r})\\n'\n"
        "        'args = sys.argv[1:]\\n'\n"
        "        'with (root / \"commands.jsonl\").open(\"a\", encoding=\"utf-8\") as fh:\\n'\n"
        "        '    fh.write(json.dumps([\"pip\", *args]) + \"\\\\n\")\\n'\n"
        "        'if \"-r\" in args:\\n'\n"
        "        '    req_path = pathlib.Path(args[args.index(\"-r\") + 1])\\n'\n"
        "        '    (root / \"last-requirements.lock.txt\").write_text(req_path.read_text(encoding=\"utf-8\"), encoding=\"utf-8\")\\n'\n"
        "        'uvicorn_script = pathlib.Path(__file__).resolve().parent / \"uvicorn\"\\n'\n"
        "        'uvicorn_script.write_text(f\"#!{pathlib.Path(__file__).resolve().parent}/python\\\\nprint(\\\\\"uvicorn\\\\\")\\\\n\", encoding=\"utf-8\")\\n'\n"
        "        'uvicorn_script.chmod(0o755)\\n'\n"
        "        'sp = pathlib.Path(__file__).resolve().parent.parent / \"lib/python3.13/site-packages\"\\n'\n"
        "        'sp.mkdir(parents=True, exist_ok=True)\\n'\n"
        "        '(sp / \"fake_dep.py\").write_text(\"VALUE = 1\\\\n\", encoding=\"utf-8\")\\n'\n"
        "        'sys.exit(0)\\n',\n"
        "        encoding='utf-8',\n"
        "    )\n"
        "    pip_bin.chmod(0o755)\n"
        "    sys.exit(0)\n"
        "os.execv(REAL_PYTHON3, [REAL_PYTHON3, *args])\n"
    ).encode("utf-8")

    with tarfile.open(dest, "w:gz") as tar:
        if restrictive_modes:
            for d_name in ("python", "python/bin", "python/lib"):
                d_info = tarfile.TarInfo(d_name)
                d_info.type = tarfile.DIRTYPE
                d_info.mode = 0o700
                tar.addfile(d_info)
        info = tarfile.TarInfo("python/bin/python3")
        info.size = len(py_script)
        info.mode = 0o700 if restrictive_modes else 0o755
        tar.addfile(info, io.BytesIO(py_script))
        if restrictive_modes:
            lib_bytes = b"stdlib-marker\n"
            l_info = tarfile.TarInfo("python/lib/README.txt")
            l_info.size = len(lib_bytes)
            l_info.mode = 0o600
            tar.addfile(l_info, io.BytesIO(lib_bytes))
    return hashlib.sha256(dest.read_bytes()).hexdigest()


class LocalHoundarrHttpServer:
    """In-process loopback HTTP server simulating Houndarr's /api/health and /setup endpoints."""

    def __init__(self, data_dir: Path):
        self.data_dir = data_dir
        self.events: list[dict] = []
        self.health_ok = True
        self.setup_get_status_override: int | None = None
        self.setup_redirect_location_override: str | None = None
        self.url_base: str = ""
        server_ref = self

        def is_db_seeded() -> bool:
            db = server_ref.data_dir / "houndarr.db"
            if not db.is_file():
                return False
            try:
                conn = sqlite3.connect(str(db))
                try:
                    cur = conn.execute("SELECT value FROM settings WHERE key = 'password_hash'")
                    row = cur.fetchone()
                    return row is not None and bool(row[0])
                finally:
                    conn.close()
            except Exception:
                return False

        class Handler(BaseHTTPRequestHandler):
            def log_message(self, format, *args):  # noqa: A002
                return

            def do_GET(self):
                if self.path == "/api/health" or (server_ref.url_base and self.path == f"{server_ref.url_base}/api/health"):
                    server_ref.events.append({"method": "GET", "path": self.path})
                    if server_ref.health_ok:
                        body = b'{"status":"ok"}'
                        self.send_response(200)
                        self.send_header("Content-Type", "application/json")
                        self.send_header("Content-Length", str(len(body)))
                        self.end_headers()
                        self.wfile.write(body)
                    else:
                        self.send_response(503)
                        self.end_headers()
                    return
                expected_setup_path = f"{server_ref.url_base}/setup"
                if self.path == expected_setup_path:
                    server_ref.events.append({"method": "GET", "path": self.path})
                    if server_ref.setup_get_status_override is not None:
                        status = server_ref.setup_get_status_override
                    else:
                        status = 302 if is_db_seeded() else 200
                    self.send_response(status)
                    if server_ref.setup_redirect_location_override is not None:
                        if server_ref.setup_redirect_location_override:
                            self.send_header("Location", server_ref.setup_redirect_location_override)
                    elif status in (301, 302, 303):
                        self.send_header("Location", f"{server_ref.url_base}/login")
                    self.end_headers()
                    if status == 200:
                        self.wfile.write(b"<form action='/setup' method='post'></form>")
                    return
                self.send_response(404)
                self.end_headers()

        self._httpd = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self.port = self._httpd.server_address[1]
        self._thread = threading.Thread(target=self._httpd.serve_forever, daemon=True)
        self._thread.start()

    def close(self):
        self._httpd.shutdown()
        self._httpd.server_close()


# Lightweight /bin/sh shims for hot mocks (avoids spawning Python per call).
SH_MOCK_APT_GET = """#!/bin/sh
echo '["apt-get"]' >> "__TEST_ROOT__/commands.jsonl"
exit 0
"""

SH_MOCK_APT_CACHE = """#!/bin/sh
echo '["apt-cache"]' >> "__TEST_ROOT__/commands.jsonl"
if [ "${1:-}" = "policy" ]; then
    printf '%s:\n  Installed: (none)\n  Candidate: (none)\n' "${2:-pkg}"
fi
exit 0
"""

SH_MOCK_SLEEP = """#!/bin/sh
exit 0
"""

SH_MOCK_MOUNTPOINT = """#!/bin/sh
exit 1
"""

SH_MOCK_UNAME = """#!/bin/sh
if [ "${1:-}" = "-m" ]; then
    if [ -f "__TEST_ROOT__/mock-uname-m" ]; then
        cat "__TEST_ROOT__/mock-uname-m"
    else
        printf 'x86_64\n'
    fi
    exit 0
fi
exec /usr/bin/uname "$@"
"""

SH_MOCK_FLOCK = """#!/bin/sh
printf '["flock","%s","%s"]\n' "${1:-}" "${2:-}" >> "__TEST_ROOT__/commands.jsonl"
exec "__REAL_FLOCK__" "$@"
"""

SH_MOCK_PKILL = """#!/bin/sh
printf '["pkill","%s","%s","%s"]\n' "${1:-}" "${2:-}" "${3:-}" >> "__TEST_ROOT__/commands.jsonl"
exit 0
"""

SH_MOCK_PGREP = """#!/bin/sh
printf '["pgrep","%s","%s"]\n' "${1:-}" "${2:-}" >> "__TEST_ROOT__/commands.jsonl"
if [ -f "__TEST_ROOT__/mock-pgrep-remaining" ]; then
    rem="$(cat "__TEST_ROOT__/mock-pgrep-remaining" 2>/dev/null || echo 0)"
    if [ "$rem" -gt 0 ] 2>/dev/null; then
        printf '%s\n' $((rem - 1)) > "__TEST_ROOT__/mock-pgrep-remaining"
        printf '54321\n'
        exit 0
    fi
fi
exit 1
"""

SH_MOCK_PYTHON3 = """#!/bin/sh
if [ -n "${HOUNDARR_SETUP_CHECK_URL:-}" ]; then
    exec "__TEST_ROOT__/mock-bin/.python3-slow" "$@"
fi
if [ "${1:-}" = "-m" ] && [ "${2:-}" = "venv" ]; then
    exec "__TEST_ROOT__/mock-bin/.python3-slow" "$@"
fi
for _arg in "$@"; do
    case "$_arg" in
        *sys.version_info*|src/houndarr/static/css/app.built.css)
            exec "__TEST_ROOT__/mock-bin/.python3-slow" "$@"
            ;;
    esac
done
exec "__REAL_PYTHON3__" "$@"
"""

SH_MOCK_CRONTAB = """#!/bin/sh
printf '["crontab","%s","%s","%s"]\n' "${1:-}" "${2:-}" "${3:-}" >> "__TEST_ROOT__/commands.jsonl"
exit 0
"""

PY_MOCK_FIND = r"""#!__REAL_PYTHON3__
import json
import os
from pathlib import Path
import sys

ROOT = Path("__TEST_ROOT__")
REAL_ROOT = os.path.realpath(str(ROOT))
REAL_FIND = "__REAL_FIND__"
REFUSALS_FILE = ROOT / "find-refusals.log"
COMMANDS_FILE = ROOT / "commands.jsonl"

FIXED_HOST_ROOTS = {
    "/tmp": ROOT / "tmp",
    "/var/tmp": ROOT / "var/tmp",
    "/dev/shm": ROOT / "dev/shm",
    "/run/lock": ROOT / "run/lock",
    "/dev/mqueue": ROOT / "dev/mqueue",
    "/var/crash": ROOT / "var/crash",
}

args = sys.argv[1:]

def refuse(reason: str) -> None:
    record = {"reason": reason, "args": args}
    with REFUSALS_FILE.open("a", encoding="utf-8") as fh:
        fh.write(json.dumps(record) + "\n")
    sys.stderr.write(f"REFUSING unsafe find invocation ({reason}): {args}\n")
    sys.exit(99)

# 1. Validate leading options before starting-point paths.
# Only -P, -L, -H are permitted; reject -D, -O, and any other leading option.
leading_opts = []
idx = 0
while idx < len(args):
    a = args[idx]
    if a in ("-P", "-L", "-H"):
        leading_opts.append(a)
        idx += 1
        continue
    if a == "-D" or a.startswith("-D") or a == "-O" or a.startswith("-O"):
        refuse(f"disallowed leading find option {a!r}")
    break

# 2. Collect starting-point paths until the first expression token.
raw_paths = []
while idx < len(args):
    a = args[idx]
    if a.startswith("-") or a in ("(", ")", "!", ","):
        break
    raw_paths.append(a)
    idx += 1

expr_args = args[idx:]

# Also guard against -D or -O appearing anywhere.
for a in expr_args:
    if a == "-D" or a.startswith("-D") or a == "-O" or a.startswith("-O"):
        refuse(f"disallowed find option {a!r}")

if not raw_paths:
    refuse("missing starting-point path (implicit relative '.')")

translated_paths = []
for raw_p in raw_paths:
    if not raw_p or "\x00" in raw_p or "\n" in raw_p or "\r" in raw_p:
        refuse(f"invalid starting-point path {raw_p!r}")
    if not raw_p.startswith("/"):
        refuse(f"relative starting-point path {raw_p!r}")
    if ".." in raw_p.split("/"):
        refuse(f"parent traversal ('..') in path {raw_p!r}")

    norm_raw = raw_p.rstrip("/") or "/"
    if norm_raw in FIXED_HOST_ROOTS:
        candidate = FIXED_HOST_ROOTS[norm_raw]
    else:
        candidate = Path(raw_p)

    real_cand = os.path.realpath(str(candidate))
    if not real_cand.startswith(REAL_ROOT + os.sep):
        refuse(f"path {raw_p!r} resolves outside test root ({real_cand!r})")
    translated_paths.append(real_cand)

exec_args = [*leading_opts, *translated_paths, *expr_args]

is_sweep = any(a in ("-uid", "-delete") for a in expr_args)
if is_sweep:
    with COMMANDS_FILE.open("a", encoding="utf-8") as fh:
        fh.write(json.dumps(["find", *exec_args]) + "\n")

os.execv(REAL_FIND, [REAL_FIND, *exec_args])
"""

SH_MOCK_CHOWN = """#!/bin/sh
owner=""
for arg in "$@"; do
    case "$arg" in
        -*) continue ;;
        *)
            if [ -z "$owner" ]; then
                owner="$arg"
            else
                printf '%s %s\n' "$owner" "$arg" >> "__TEST_ROOT__/chown.log"
            fi
            ;;
    esac
done
exit 0
"""

SH_MOCK_DF = """#!/bin/sh
if [ -f "__TEST_ROOT__/mock-low-disk" ]; then
    case "${1:-}" in
        -PT)
            printf 'Filesystem Type 1024-blocks Used Available Capacity Mounted on\n/dev/mock ext4 1048576 1047552 1024 99%% /\n'
            exit 0
            ;;
        -Pk)
            printf 'Filesystem 1024-blocks Used Available Capacity Mounted on\n/dev/mock 1048576 1047552 1024 99%% /\n'
            exit 0
            ;;
        -Pi)
            printf 'Filesystem Inodes IUsed IFree IUse%% Mounted on\n/dev/mock 100000 1000 99000 1%% /\n'
            exit 0
            ;;
    esac
fi
exec "__REAL_DF__" "$@"
"""

SH_MOCK_ID = """#!/bin/sh
if [ "$#" -eq 1 ] && [ "$1" = "-u" ]; then
    printf '0\n'
    exit 0
fi
target=""
for a in "$@"; do target="$a"; done
if [ -f "__TEST_ROOT__/mock-users.txt" ] && grep -qxF "$target" "__TEST_ROOT__/mock-users.txt"; then
    if [ -f "__TEST_ROOT__/mock-passwd.txt" ]; then
        pw_uid="$(awk -F: -v u="$target" '$1 == u { print $3; exit }' "__TEST_ROOT__/mock-passwd.txt")"
        if [ -n "$pw_uid" ]; then
            printf '%s\n' "$pw_uid"
            exit 0
        fi
    fi
    case "$target" in
        houndarr) printf '998\n' ;;
        houndarr-build) printf '999\n' ;;
        *) printf '997\n' ;;
    esac
    exit 0
fi
exit 1
"""

SH_MOCK_USERADD = """#!/bin/sh
target=""
home_dir="/var/lib/unknown"
shell_path="/usr/sbin/nologin"
prev=""
for a in "$@"; do
    if [ "$prev" = "--home-dir" ]; then home_dir="$a"; prev=""; continue; fi
    if [ "$prev" = "--shell" ]; then shell_path="$a"; prev=""; continue; fi
    case "$a" in
        --home-dir|--shell) prev="$a" ;;
        *) target="$a" ;;
    esac
done
printf '["useradd","%s"]\n' "$target" >> "__TEST_ROOT__/commands.jsonl"
touch "__TEST_ROOT__/mock-users.txt" "__TEST_ROOT__/mock-passwd.txt" "__TEST_ROOT__/mock-groups.txt"
uid="997"
case "$target" in
    houndarr) uid="998" ;;
    houndarr-build) uid="999" ;;
esac
if ! grep -qxF "$target" "__TEST_ROOT__/mock-users.txt"; then
    printf '%s\n' "$target" >> "__TEST_ROOT__/mock-users.txt"
    printf '%s:x:%s:%s::%s:%s\n' "$target" "$uid" "$uid" "$home_dir" "$shell_path" >> "__TEST_ROOT__/mock-passwd.txt"
fi
if ! grep -qxF "$target" "__TEST_ROOT__/mock-groups.txt"; then
    printf '%s\n' "$target" >> "__TEST_ROOT__/mock-groups.txt"
fi
exit 0
"""

SH_MOCK_GETENT = """#!/bin/sh
db="${1:-passwd}"
key="${2:-}"
if [ "$db" = "group" ]; then
    if [ -z "$key" ]; then
        [ -f "__TEST_ROOT__/mock-groups.txt" ] && awk '{ print $0 ":x:999:" }' "__TEST_ROOT__/mock-groups.txt"
        exit 0
    fi
    if [ -f "__TEST_ROOT__/mock-groups.txt" ] && grep -qxF "$key" "__TEST_ROOT__/mock-groups.txt"; then
        printf '%s:x:999:\n' "$key"
        exit 0
    fi
    if [ -f "__TEST_ROOT__/mock-passwd.txt" ] && grep -q "^${key}:" "__TEST_ROOT__/mock-passwd.txt"; then
        printf '%s:x:999:\n' "$key"
        exit 0
    fi
    exit 2
fi
if [ "$db" = "passwd" ]; then
    if [ ! -f "__TEST_ROOT__/mock-passwd.txt" ]; then
        exit 2
    fi
    if [ -z "$key" ]; then
        cat "__TEST_ROOT__/mock-passwd.txt"
        exit 0
    fi
    case "$key" in
        *[!0-9]*)
            line="$(awk -F: -v u="$key" '$1 == u { print; exit }' "__TEST_ROOT__/mock-passwd.txt")"
            ;;
        *)
            line="$(awk -F: -v id="$key" '$3 == id { print; exit }' "__TEST_ROOT__/mock-passwd.txt")"
            ;;
    esac
    if [ -n "$line" ]; then
        printf '%s\n' "$line"
        exit 0
    fi
fi
exit 2
"""

SH_MOCK_USERDEL = """#!/bin/sh
target=""
for a in "$@"; do target="$a"; done
printf '["userdel","%s"]\n' "$target" >> "__TEST_ROOT__/commands.jsonl"
if [ -f "__TEST_ROOT__/mock-userdel-fail" ]; then
    exit 1
fi
printf 'userdel %s\n' "$target" >> "__TEST_ROOT__/purged-accounts.log"
if [ -f "__TEST_ROOT__/mock-users.txt" ]; then
    grep -vxF "$target" "__TEST_ROOT__/mock-users.txt" > "__TEST_ROOT__/mock-users.tmp" || true
    mv -f "__TEST_ROOT__/mock-users.tmp" "__TEST_ROOT__/mock-users.txt"
fi
if [ -f "__TEST_ROOT__/mock-passwd.txt" ]; then
    grep -v "^${target}:" "__TEST_ROOT__/mock-passwd.txt" > "__TEST_ROOT__/mock-passwd.tmp" || true
    mv -f "__TEST_ROOT__/mock-passwd.tmp" "__TEST_ROOT__/mock-passwd.txt"
fi
exit 0
"""

SH_MOCK_GROUPDEL = """#!/bin/sh
target=""
for a in "$@"; do target="$a"; done
printf 'groupdel %s\n' "$target" >> "__TEST_ROOT__/purged-accounts.log"
printf '["groupdel","%s"]\n' "$target" >> "__TEST_ROOT__/commands.jsonl"
if [ -f "__TEST_ROOT__/mock-groups.txt" ]; then
    grep -vxF "$target" "__TEST_ROOT__/mock-groups.txt" > "__TEST_ROOT__/mock-groups.tmp" || true
    mv -f "__TEST_ROOT__/mock-groups.tmp" "__TEST_ROOT__/mock-groups.txt"
fi
exit 0
"""

# Stateful Python mock for complex commands: python3, runuser (with traversal checks), curl, systemctl, dpkg, git.
PY_MOCK_COMMAND = r'''#!/usr/bin/python3
import hashlib
import ipaddress
import json
import os
from pathlib import Path
import re
import shutil
import socket
import stat
import struct
import subprocess
import sys
import urllib.request

DEFAULT_ROOT = '__TEST_ROOT__'
REAL_PYTHON3 = '__REAL_PYTHON3__'
REAL_GIT = '__REAL_GIT__'
HELPERS_DIR = '__HELPERS_DIR__'

root = Path(DEFAULT_ROOT)
state_file = root / '.af-test-state.json'
state = json.loads(state_file.read_text(encoding='utf-8')) if state_file.exists() else {}

def tenv(key, default=''):
    return state.get(key, default)

TCP_HEADER = '  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode'

def ip_to_proc_hex(addr: str) -> tuple[str, str]:
    clean = addr.strip().strip('[]')
    if clean in ('', 'localhost'):
        clean = '127.0.0.1'
    try:
        ip_obj = ipaddress.ip_address(clean)
    except ValueError:
        ip_obj = ipaddress.ip_address('127.0.0.1')
    if ip_obj.version == 4:
        val = struct.unpack('=I', socket.inet_pton(socket.AF_INET, str(ip_obj)))[0]
        return 'tcp', f'{val:08X}'
    words = struct.unpack('=4I', socket.inet_pton(socket.AF_INET6, str(ip_obj)))
    return 'tcp6', ''.join(f'{w:08X}' for w in words)

def read_houndarr_listener() -> tuple[str, int]:
    host = '127.0.0.1'
    port = 8452
    env_file = root / 'etc/houndarr/houndarr.env'
    if env_file.is_file():
        for line in env_file.read_text(encoding='utf-8', errors='ignore').splitlines():
            s = line.strip()
            if s.startswith('HOUNDARR_HOST='):
                host = s.split('=', 1)[1].strip() or host
            elif s.startswith('HOUNDARR_PORT='):
                val = s.split('=', 1)[1].strip()
                if val.isdigit():
                    port = int(val)
    return host, port

def sync_fake_proc() -> None:
    proc_root = Path(os.environ.get('AF_PROC_ROOT') or str(root / 'proc'))
    net_dir = proc_root / 'net'
    net_dir.mkdir(parents=True, exist_ok=True)
    for entry in list(proc_root.iterdir()):
        if entry.name.isdigit() and entry.is_dir():
            shutil.rmtree(entry, ignore_errors=True)

    listeners = list(state.get('TEST_FOREIGN_LISTENERS', []))
    is_up = (root / 'svc-af-houndarr.running').exists()
    host, port = read_houndarr_listener()
    fault = tenv('TEST_LISTENER_FAULT', '')

    if is_up:
        if fault == 'foreign_after_start':
            listeners.append({
                'pid': 9999,
                'ppid': 1,
                'comm': 'rogue',
                'uid': 1000,
                'addr': host,
                'port': port,
                'inode': 99991,
            })
        elif fault == 'dual_listener_after_start':
            listeners.append({
                'pid': 4321,
                'ppid': 1,
                'comm': 'python3',
                'uid': 998,
                'addr': host,
                'port': port,
                'inode': 54321,
            })
            listeners.append({
                'pid': 9999,
                'ppid': 1,
                'comm': 'rogue',
                'uid': 1000,
                'addr': '::1',
                'port': port,
                'inode': 99991,
            })
        elif fault != 'unbound_after_start':
            listeners.append({
                'pid': 4321,
                'ppid': 1,
                'comm': 'python3',
                'uid': 998,
                'addr': host,
                'port': port,
                'inode': 54321,
            })

    tcp_lines = [TCP_HEADER]
    tcp6_lines = [TCP_HEADER]
    fd_counters = {}
    for idx, item in enumerate(listeners):
        table, ip_hex = ip_to_proc_hex(str(item.get('addr', '127.0.0.1')))
        lport = int(item['port'])
        uid = int(item.get('uid', 1000))
        inode = int(item['inode'])
        pid = int(item['pid'])
        ppid = int(item.get('ppid', 1))
        comm = str(item.get('comm', 'proc'))
        rem_hex = '00000000:0000' if table == 'tcp' else '00000000000000000000000000000000:0000'
        line = f'{idx:4d}: {ip_hex}:{lport:04X} {rem_hex} 0A 00000000:00000000 00:00000000 00000000 {uid:5d} 0 {inode} 1 0 100 0 0 10 0'
        if table == 'tcp':
            tcp_lines.append(line)
        else:
            tcp6_lines.append(line)
        pid_dir = proc_root / str(pid)
        fd_dir = pid_dir / 'fd'
        fd_dir.mkdir(parents=True, exist_ok=True)
        (pid_dir / 'stat').write_text(f'{pid} ({comm}) S {ppid} {pid} {pid} 0 -1 0 0 0 0 0 0 0 0 20 0 1 0 100 0 0\n', encoding='utf-8')
        fd_num = fd_counters.get(pid, 3)
        fd_counters[pid] = fd_num + 1
        fd_link = fd_dir / str(fd_num)
        if fd_link.exists() or fd_link.is_symlink():
            fd_link.unlink()
        fd_link.symlink_to(f'socket:[{inode}]')

    (net_dir / 'tcp').write_text('\n'.join(tcp_lines) + '\n', encoding='utf-8')
    (net_dir / 'tcp6').write_text('\n'.join(tcp6_lines) + '\n', encoding='utf-8')

cmd = Path(sys.argv[0]).name
args = sys.argv[1:]

if cmd in ('python3', 'python3.13', 'python3.14', '.python3-slow'):
    cmd_label = 'python3' if cmd == '.python3-slow' else cmd
    fake_py_ver = tenv('TEST_PYTHON_VERSION', '3.13')
    if fake_py_ver:
        parts = fake_py_ver.split('.')
        major = int(parts[0])
        minor = int(parts[1]) if len(parts) > 1 else 0
        if cmd == 'python3.14' and (major, minor) < (3, 14):
            sys.exit(127)
        if cmd == 'python3.13' and (major, minor) < (3, 13):
            sys.exit(127)
        if '-c' in args:
            code = args[args.index('-c') + 1]
            if 'sys.version_info' in code:
                if 'venv' in code and tenv('TEST_MISSING_VENV') == '1':
                    sys.exit(1)
                if 'micro' in code:
                    print(f'{fake_py_ver}.0' if fake_py_ver.count('.') == 1 else fake_py_ver)
                else:
                    print(fake_py_ver)
                sys.exit(0)

    # Intercept python3 -m venv <path>
    if len(args) >= 3 and args[0] == '-m' and args[1] == 'venv':
        with (root / 'commands.jsonl').open('a', encoding='utf-8') as fh:
            fh.write(json.dumps([cmd_label, *args]) + '\n')
        venv_dir = Path(args[-1])
        bin_dir = venv_dir / 'bin'
        bin_dir.mkdir(parents=True, exist_ok=True)
        (venv_dir / 'site-packages').mkdir(parents=True, exist_ok=True)
        (venv_dir / 'pyvenv.cfg').write_text('home = /usr/bin\nversion = 3.13.0\n', encoding='utf-8')
        py_bin = bin_dir / 'python'
        py_bin.write_text(f'#!{REAL_PYTHON3}\nimport os, sys\nos.execv({REAL_PYTHON3!r}, [{REAL_PYTHON3!r}, *sys.argv[1:]])\n', encoding='utf-8')
        py_bin.chmod(0o755)
        (bin_dir / 'activate').write_text(f'VIRTUAL_ENV="{venv_dir}"\nexport VIRTUAL_ENV\n', encoding='utf-8')
        pip_bin = bin_dir / 'pip'
        pip_bin.write_text(
            f'#!{REAL_PYTHON3}\n'
            'import json, pathlib, sys\n'
            f'root = pathlib.Path({str(root)!r})\n'
            'args = sys.argv[1:]\n'
            'with (root / "commands.jsonl").open("a", encoding="utf-8") as fh:\n'
            '    fh.write(json.dumps(["pip", *args]) + "\\n")\n'
            'state_file = root / ".af-test-state.json"\n'
            'st = json.loads(state_file.read_text(encoding="utf-8")) if state_file.exists() else {}\n'
            'if "check" in args:\n'
            '    if st.get("TEST_FAIL_PIP_CHECK") == "1":\n'
            '        sys.stderr.write("fastapi 0.165.0 requires starlette, which is not installed.\\n")\n'
            '        sys.exit(1)\n'
            '    sys.exit(0)\n'
            'if st.get("TEST_FAIL_PIP") == "1":\n'
            '    sys.stderr.write("ERROR: THESE PACKAGES DO NOT MATCH THE HASHES FROM THE REQUIREMENTS FILE.\\n")\n'
            '    sys.exit(1)\n'
            'if "-r" in args:\n'
            '    req_path = pathlib.Path(args[args.index("-r") + 1])\n'
            '    (root / "last-requirements.lock.txt").write_text(req_path.read_text(encoding="utf-8"), encoding="utf-8")\n'
            'uvicorn_script = pathlib.Path(__file__).resolve().parent / "uvicorn"\n'
            'uvicorn_script.write_text(f"#!{pathlib.Path(__file__).resolve().parent}/python\\nprint(\'uvicorn\')\\n", encoding="utf-8")\n'
            'uvicorn_script.chmod(0o755)\n'
            'sp = pathlib.Path(__file__).resolve().parent.parent / "lib/python3.13/site-packages"\n'
            'sp.mkdir(parents=True, exist_ok=True)\n'
            '(sp / "fake_dep.py").write_text("VALUE = 1\\n", encoding="utf-8")\n'
            'sys.exit(0)\n',
            encoding='utf-8',
        )
        pip_bin.chmod(0o755)
        sys.exit(0)

    # Record CSS copy-back event so tests can assert pkill-before-copy-back ordering.
    if 'src/houndarr/static/css/app.built.css' in args:
        with (root / 'commands.jsonl').open('a', encoding='utf-8') as fh:
            fh.write(json.dumps(['css-copy-back', *args]) + '\n')

    # Redirect loopback /setup check URL to our ephemeral in-process HTTP server.
    env = dict(os.environ)
    setup_url = env.get('HOUNDARR_SETUP_CHECK_URL', '')
    srv_port = tenv('TEST_HTTP_PORT', '')
    if setup_url and srv_port:
        with (root / 'setup-check-urls.log').open('a', encoding='utf-8') as fh:
            fh.write(setup_url + '\n')
        rewritten = re.sub(r'^http://[^/]+', f'http://127.0.0.1:{srv_port}', setup_url)
        env['HOUNDARR_SETUP_CHECK_URL'] = rewritten
        os.execve(REAL_PYTHON3, [REAL_PYTHON3, *args], env)

    os.execv(REAL_PYTHON3, [REAL_PYTHON3, *args])

if cmd == 'runuser':
    # Parse runuser -u <user> -- env -i KEY=VAL ... <cmd...>
    if '-u' not in args or '--' not in args:
        sys.stderr.write(f'Malformed runuser args: {args}\n')
        sys.exit(2)
    target_user = args[args.index('-u') + 1]
    sep = args.index('--')
    sub_cmd = args[sep + 1:]

    # Load simulated directory ownership from chown.log (latest entry wins).
    owners = {}
    chown_log = root / 'chown.log'
    if chown_log.exists():
        for line in chown_log.read_text(encoding='utf-8').splitlines():
            parts = line.strip().split(' ', 1)
            if len(parts) == 2:
                own_user = parts[0].split(':', 1)[0]
                owners[os.path.abspath(parts[1])] = own_user

    def simulated_owner(path_str: str) -> str:
        cur = Path(os.path.abspath(path_str))
        while True:
            s = str(cur)
            if s in owners:
                return owners[s]
            if cur == root or cur.parent == cur:
                return 'root'
            cur = cur.parent

    def check_traversable(target_path: str) -> None:
        if not target_path or not target_path.startswith(str(root)):
            return
        p = Path(os.path.abspath(target_path))
        # Walk every ancestor inside root down to p (or p.parent for files)
        chain = []
        cur = p if p.is_dir() else p.parent
        while True:
            chain.append(cur)
            if cur == root or cur.parent == cur:
                break
            cur = cur.parent
        for anc in reversed(chain):
            if not anc.exists():
                continue
            st = anc.lstat()
            if not stat.S_ISDIR(st.st_mode):
                continue
            own = simulated_owner(str(anc))
            if own != target_user and (st.st_mode & 0o001) == 0:
                sys.stderr.write(
                    f'runuser: Permission denied: user {target_user!r} cannot traverse {anc} '
                    f'(owner={own}, mode={oct(stat.S_IMODE(st.st_mode))})\n'
                )
                sys.exit(126)

    # Extract paths from env -i assignments and bash -c cwd / executable args.
    env_vars = {}
    cmd_start = 0
    if len(sub_cmd) >= 2 and sub_cmd[0] == 'env' and sub_cmd[1] == '-i':
        i = 2
        while i < len(sub_cmd) and '=' in sub_cmd[i] and not sub_cmd[i].startswith('/'):
            k, v = sub_cmd[i].split('=', 1)
            env_vars[k] = v
            i += 1
        cmd_start = i

    for var in ('HOME', 'TMPDIR', 'PNPM_HOME', 'XDG_CACHE_HOME', 'HOUNDARR_DATA_DIR'):
        if var in env_vars:
            check_traversable(env_vars[var])
    for list_var in ('PATH', 'PYTHONPATH'):
        if list_var in env_vars:
            for item in env_vars[list_var].split(':'):
                if item:
                    check_traversable(item)

    exec_part = sub_cmd[cmd_start:]
    if exec_part:
        check_traversable(exec_part[0])
        if len(exec_part) >= 5 and exec_part[0] == '/bin/bash' and exec_part[1] == '-c' and exec_part[3] == '--':
            check_traversable(exec_part[4])

    extra_fds = sorted(
        int(x) for x in os.listdir('/proc/self/fd')
        if x.isdigit() and int(x) > 2 and os.path.exists(f'/proc/self/fd/{x}')
    )
    with (root / 'runuser.jsonl').open('a', encoding='utf-8') as fh:
        fh.write(json.dumps({
            'user': target_user,
            'exec': exec_part[:3],
            'home': env_vars.get('HOME', ''),
            'fd9_open': os.path.exists('/proc/self/fd/9'),
            'extra_fds': extra_fds,
            'maint_fd_env': 'AF_MAINTENANCE_GUARD_FD' in os.environ,
        }) + '\n')

    # Allow tests to simulate a runuser/runner failure exit code (e.g. rc=1) in preflight.
    fail_rc = tenv('TEST_RUNUSER_FAIL_RC', '')
    if fail_rc and fail_rc.isdigit():
        sys.stderr.write(f'Simulated runuser failure (rc={fail_rc})\n')
        sys.exit(int(fail_rc))

    # Propagate simulated already-initialized fault for Pitfall (b) test without leaking other env.
    if tenv('TEST_SIMULATE_ALREADY_INITIALIZED') == '1' and sub_cmd[:2] == ['env', '-i']:
        sub_cmd = ['env', '-i', 'TEST_SIMULATE_ALREADY_INITIALIZED=1', *sub_cmd[2:]]

    os.execvp(sub_cmd[0], sub_cmd)

with (root / 'commands.jsonl').open('a', encoding='utf-8') as fh:
    fh.write(json.dumps([cmd, *args]) + '\n')

if cmd == 'git':
    fault = tenv('TEST_GIT_FAULT', '')
    if fault == 'head_mismatch' and 'rev-parse' in args and any('HEAD' in a for a in args):
        print('0000000000000000000000000000000000000000')
        sys.exit(0)
    res = subprocess.run([REAL_GIT, *args])
    sys.exit(res.returncode)

if cmd == 'dpkg':
    if '--compare-versions' in args:
        sys.path.insert(0, HELPERS_DIR)
        from installer_test_helpers import dpkg_compare_versions_exit_code
        sys.exit(dpkg_compare_versions_exit_code(args))
    print(tenv('TEST_ARCH', 'amd64'))
    sys.exit(0)

if cmd == 'curl':
    url = next((a for a in reversed(args) if a.startswith('http://') or a.startswith('https://')), '')
    out_path = None
    for idx, arg in enumerate(args):
        if arg in ('-o', '--output') and idx + 1 < len(args):
            out_path = args[idx + 1]

    def emit(payload: bytes) -> None:
        if out_path:
            Path(out_path).write_bytes(payload)
        else:
            sys.stdout.buffer.write(payload)

    # Readiness probe against loopback /api/health
    if '/api/health' in url:
        with (root / 'readiness.log').open('a', encoding='utf-8') as fh:
            fh.write(url + '\n')
        srv_port = tenv('TEST_HTTP_PORT', '')
        if not srv_port:
            sys.exit(7)
        probe_url = f'http://127.0.0.1:{srv_port}/api/health'
        try:
            opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))
            with opener.open(probe_url, timeout=5) as resp:
                body = resp.read()
                if out_path and out_path != '/dev/null':
                    Path(out_path).write_bytes(body)
                sys.exit(0 if resp.status == 200 else 22)
        except Exception:
            sys.exit(7)

    # Private Node.js 24 SHASUMS256.txt & archive
    if 'nodejs.org/dist/latest-v24.x/' in url:
        assert '--proto' in args and '=https' in args, f'Missing HTTPS-only flags in curl: {args}'
        node_tar = root / 'fixtures' / 'node-v24.22.3-linux-x64.tar.xz'
        if url.endswith('SHASUMS256.txt'):
            bad_sha = tenv('TEST_BAD_NODE_SHA256', '')
            digest = bad_sha or hashlib.sha256(node_tar.read_bytes()).hexdigest()
            emit(f'{digest}  node-v24.22.3-linux-x64.tar.xz\n'.encode('utf-8'))
            sys.exit(0)
        if url.endswith('.tar.xz'):
            emit(node_tar.read_bytes())
            sys.exit(0)

    # Verified standalone pnpm GitHub release metadata & archive
    if 'api.github.com/repos/pnpm/pnpm/releases/tags/v' in url:
        pnpm_tar = root / 'fixtures' / 'pnpm-linux-x64.tar.gz'
        actual_sha = hashlib.sha256(pnpm_tar.read_bytes()).hexdigest()
        bad_sha = tenv('TEST_BAD_PNPM_SHA256', '')
        asset = {
            'name': 'pnpm-linux-x64.tar.gz',
            'browser_download_url': 'https://github.com/pnpm/pnpm/releases/download/v11.14.0/pnpm-linux-x64.tar.gz',
        }
        if tenv('TEST_MISSING_PNPM_DIGEST') != '1':
            asset['digest'] = f'sha256:{bad_sha or actual_sha}'
        emit(json.dumps({'tag_name': 'v11.14.0', 'assets': [asset]}).encode('utf-8'))
        sys.exit(0)
    if 'github.com/pnpm/pnpm/releases/download/' in url:
        pnpm_tar = root / 'fixtures' / 'pnpm-linux-x64.tar.gz'
        emit(pnpm_tar.read_bytes())
        sys.exit(0)

    # Verified standalone CPython (astral-sh/python-build-standalone) metadata & archive
    if 'api.github.com/repos/astral-sh/python-build-standalone/releases/' in url:
        pbs_tar = root / 'fixtures' / 'cpython-3.13.7+20260101-x86_64-unknown-linux-gnu-install_only_stripped.tar.gz'
        actual_sha = hashlib.sha256(pbs_tar.read_bytes()).hexdigest()
        bad_sha = tenv('TEST_BAD_PBS_SHA256', '')
        asset = {
            'name': pbs_tar.name,
            'browser_download_url': f'https://github.com/astral-sh/python-build-standalone/releases/download/20260101/{pbs_tar.name}',
            'digest': f'sha256:{bad_sha or actual_sha}',
        }
        emit(json.dumps({'tag_name': '20260101', 'assets': [asset]}).encode('utf-8'))
        sys.exit(0)
    if 'github.com/astral-sh/python-build-standalone/releases/download/' in url:
        pbs_tar = root / 'fixtures' / 'cpython-3.13.7+20260101-x86_64-unknown-linux-gnu-install_only_stripped.tar.gz'
        emit(pbs_tar.read_bytes())
        sys.exit(0)

    sys.exit(22)

if cmd == 'systemctl':
    clean = [a for a in args if a != '--']
    action = clean[0] if clean else ''
    unit = clean[-1] if len(clean) > 1 else ''
    unit_base = unit[:-8] if unit.endswith('.service') else unit
    running_flag = root / f'svc-{unit_base}.running'
    enabled_flag = root / f'svc-{unit_base}.enabled'
    unit_file = root / 'etc/systemd/system' / f'{unit_base}.service'

    if action in ('daemon-reload', 'reset-failed'):
        sys.exit(0)
    if action == 'enable':
        enabled_flag.touch()
        if '--now' in clean:
            running_flag.touch()
        sys.exit(0)
    if action == 'disable':
        enabled_flag.unlink(missing_ok=True)
        sys.exit(0)
    if action in ('start', 'restart'):
        if tenv('TEST_RESTART_FAIL') == '1' and unit_base == 'af-houndarr':
            sys.exit(1)
        # Record whether DB was already seeded BEFORE service start!
        db_file = root / 'var/lib/houndarr/houndarr.db'
        with (root / 'start-db-state.log').open('a', encoding='utf-8') as fh:
            fh.write(f'db_exists={db_file.is_file()}\n')
        running_flag.touch()
        if unit_base == 'af-houndarr':
            sync_fake_proc()
        sys.exit(0)
    if action == 'stop':
        running_flag.unlink(missing_ok=True)
        if unit_base == 'af-houndarr':
            sync_fake_proc()
        sys.exit(0)
    if action == 'is-active':
        up = running_flag.exists()
        if '--quiet' not in clean and '-q' not in clean:
            print('active' if up else 'inactive')
        sys.exit(0 if up else 3)
    if action == 'is-enabled':
        en = enabled_flag.exists()
        if '--quiet' not in clean and '-q' not in clean:
            print('enabled' if en else 'disabled')
        sys.exit(0 if en else 1)
    if action == 'show':
        up = running_flag.exists()
        en = enabled_flag.exists()
        load = 'loaded' if unit_file.exists() else 'not-found'
        print(f'LoadState={load}')
        print(f'ActiveState={"active" if up else "inactive"}')
        print(f'SubState={"running" if up else "dead"}')
        print(f'MainPID={4321 if up else 0}')
        print('ControlGroup=')
        print(f'UnitFileState={"enabled" if en else ("disabled" if unit_file.exists() else "not-found")}')
        sys.exit(0)
    sys.exit(0)

raise RuntimeError(f'Unhandled mock command: {cmd} {args}')
'''


@unittest.skipUnless(os.name == "posix" and shutil.which("bash"), "Requires Linux Bash")
class HoundarrInstallerTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        super().setUpClass()
        cls._class_temp = tempfile.TemporaryDirectory(dir="/var/tmp", prefix="af-houndarr-fixtures-")
        cls.addClassCleanup(cls._class_temp.cleanup)
        cls._class_root = Path(cls._class_temp.name)
        cls._class_root.chmod(0o755)
        (cls._class_root / "home").mkdir(parents=True, exist_ok=True)
        (cls._class_root / "fixtures").mkdir(parents=True, exist_ok=True)
        cls._shared_node_tar = cls._class_root / "fixtures/node-v24.22.3-linux-x64.tar.xz"
        make_fake_node_tarball(cls._shared_node_tar, "node-v24.22.3-linux-x64", "24.22.3")
        cls._shared_bare_repo, cls._shared_shas = cls._build_houndarr_repo(
            cls._class_root,
            [
                {"id": "v1_13_0", "version": "1.13.0", "tag": "v1.13.0", "annotated": True},
                {"id": "v1_14_0", "version": "1.14.0", "tag": "v1.14.0", "annotated": True},
            ],
            repo_name="houndarr",
        )
        cls._shared_prebuilt_repo, _ = cls._build_houndarr_repo(
            cls._class_root,
            [
                {"id": "v1_13_0", "version": "1.13.0", "tag": "v1.13.0", "annotated": True, "prebuilt_css": True},
                {"id": "v1_14_0", "version": "1.14.0", "tag": "v1.14.0", "annotated": True, "prebuilt_css": True},
            ],
            repo_name="houndarr-prebuilt-fast",
        )

    def setUp(self):
        self.temp = tempfile.TemporaryDirectory(dir="/var/tmp", prefix="af-houndarr-test-")
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)
        # Ensure test root itself is traversable (0755) while AF_JOB_SCRATCH_ROOT is 0700!
        self.root.chmod(0o755)

        for rel in (
            "mock-bin",
            "fixtures",
            "opt/AetherFlow/packages",
            "etc/systemd/system",
            "var/log/aetherflow",
            "var/backups",
            "var/tmp",
            "var/lib",
            "tmp",
            "dev/shm",
            "dev/mqueue",
            "var/crash",
            "run/lock",
            "install",
            "home",
        ):
            p = self.root / rel
            p.mkdir(parents=True, exist_ok=True)
            p.chmod(0o755)

        # Simulate production root-only 0700 AF_JOB_SCRATCH_ROOT!
        self.scratch_root = self.root / "var/tmp/af-scratch"
        self.scratch_root.mkdir(mode=0o700, parents=True, exist_ok=True)
        self.scratch_root.chmod(0o700)

        self.app_dir = self.root / "opt/houndarr"
        self.venv_dir = self.app_dir / "venv"
        self.launcher_bin = self.app_dir / "bin/houndarr-serve"
        self.version_file = self.app_dir / ".af-version"
        self.data_dir = self.root / "var/lib/houndarr"
        self.config_dir = self.root / "etc/houndarr"
        self.env_file = self.config_dir / "houndarr.env"
        self.unit_file = self.root / "etc/systemd/system/af-houndarr.service"
        self.lock_file = self.root / "install/.houndarr.lock"
        self.retained_file = self.root / "install/.houndarr.retained"

        self.http_server = LocalHoundarrHttpServer(self.data_dir)
        self.addCleanup(self.http_server.close)

        self.path_replacements = [
            ("/etc/systemd/system/", f"{self.root}/etc/systemd/system/"),
            ("/var/log/aetherflow/", f"{self.root}/var/log/aetherflow/"),
            ("/var/backups/", f"{self.root}/var/backups/"),
            ("/var/lib/", f"{self.root}/var/lib/"),
            ("/var/tmp", f"{self.root}/var/tmp"),
            ("/var/crash", f"{self.root}/var/crash"),
            ("/dev/shm", f"{self.root}/dev/shm"),
            ("/dev/mqueue", f"{self.root}/dev/mqueue"),
            ("/run/", f"{self.root}/run/"),
            ("/opt/", f"{self.root}/opt/"),
            ("/etc/", f"{self.root}/etc/"),
            ("/home/", f"{self.root}/home/"),
            ("/install", f"{self.root}/install"),
        ]

        # Stage real production common.sh + lib/*.sh into disposable root.
        stage_common_sh_into(self.root / "opt/AetherFlow/packages")
        for sh_file in (self.root / "opt/AetherFlow/packages").rglob("*.sh"):
            rebased = replace_paths_once(sh_file.read_text(encoding="utf-8"), self.path_replacements)
            rebased = rebased.replace(
                'export PATH="/usr/local/nodejs/bin:',
                f'export PATH="{self.root}/mock-bin:/usr/local/nodejs/bin:',
            )
            rebased = rebased.replace("if [[ $EUID -ne 0 ]]; then", "if false; then")
            rebased = rebased.replace('if [[ "$EUID" -ne 0 ]]; then', "if false; then")
            rebased = rebased.replace('if [[ "${EUID:-$(id -u)}" -ne 0 ]]; then', "if false; then")
            sh_file.write_text(rebased, encoding="utf-8")

        # Build verified runtime tarball fixtures (reuse immutable class-level Node tarball).
        shutil.copy2(self._shared_node_tar, self.root / "fixtures/node-v24.22.3-linux-x64.tar.xz")
        make_fake_pnpm_tarball(self.root / "fixtures/pnpm-linux-x64.tar.gz", self.root)
        make_fake_pbs_tarball(
            self.root / "fixtures/cpython-3.13.7+20260101-x86_64-unknown-linux-gnu-install_only_stripped.tar.gz",
            self.root,
        )

        # Install fast /bin/sh shims for hot mocks.
        sh_shims = {
            "apt-get": SH_MOCK_APT_GET,
            "apt-cache": SH_MOCK_APT_CACHE,
            "sleep": SH_MOCK_SLEEP,
            "mountpoint": SH_MOCK_MOUNTPOINT,
            "uname": SH_MOCK_UNAME,
            "flock": SH_MOCK_FLOCK,
            "pkill": SH_MOCK_PKILL,
            "pgrep": SH_MOCK_PGREP,
            "crontab": SH_MOCK_CRONTAB,
            "chown": SH_MOCK_CHOWN,
            "df": SH_MOCK_DF,
            "id": SH_MOCK_ID,
            "useradd": SH_MOCK_USERADD,
            "getent": SH_MOCK_GETENT,
            "userdel": SH_MOCK_USERDEL,
            "groupdel": SH_MOCK_GROUPDEL,
        }
        for name, tmpl in sh_shims.items():
            rendered = (
                tmpl.replace("__TEST_ROOT__", str(self.root))
                .replace("__REAL_FLOCK__", REAL_FLOCK)
                .replace("__REAL_DF__", REAL_DF)
            )
            target = self.root / "mock-bin" / name
            target.write_text(rendered, encoding="utf-8")
            target.chmod(0o755)

        # Install hardened Python mock for `find` (canonicalizes paths, translates fixed host roots,
        # rejects relative paths / -D / -O / .. escapes, logs refusals to find-refusals.log).
        find_shim = self.root / "mock-bin/find"
        find_shim.write_text(
            PY_MOCK_FIND.replace("__TEST_ROOT__", str(self.root))
            .replace("__REAL_PYTHON3__", REAL_PYTHON3)
            .replace("__REAL_FIND__", REAL_FIND),
            encoding="utf-8",
        )
        find_shim.chmod(0o755)

        # Install stateful Python mocks for complex commands.
        rendered_py_mock = (
            PY_MOCK_COMMAND.replace("__TEST_ROOT__", str(self.root))
            .replace("__REAL_PYTHON3__", REAL_PYTHON3)
            .replace("__REAL_GIT__", REAL_GIT)
            .replace("__HELPERS_DIR__", str(ROOT / "tests"))
        )
        for cmd in ("curl", "dpkg", "git", ".python3-slow", "python3.13", "python3.14", "runuser", "systemctl"):
            target = self.root / "mock-bin" / cmd
            target.write_text(rendered_py_mock, encoding="utf-8")
            target.chmod(0o755)

        py3_shim = self.root / "mock-bin/python3"
        py3_shim.write_text(
            SH_MOCK_PYTHON3.replace("__TEST_ROOT__", str(self.root)).replace("__REAL_PYTHON3__", REAL_PYTHON3),
            encoding="utf-8",
        )
        py3_shim.chmod(0o755)

        # Reuse read-only local bare Git repos simulating github.com/av1155/houndarr.git
        self.bare_repo, self.shas = self._shared_bare_repo, dict(self._shared_shas)
        self.prebuilt_repo = self._shared_prebuilt_repo

        # Initialize hermetic fake /proc tree for af_listener_owned_by_unit
        self.proc_root = self.root / "proc"
        (self.proc_root / "net").mkdir(parents=True, exist_ok=True)
        tcp_header = "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n"
        (self.proc_root / "net/tcp").write_text(tcp_header, encoding="utf-8")
        (self.proc_root / "net/tcp6").write_text(tcp_header, encoding="utf-8")

        # Hermetic allowlisted child environment (NO **os.environ, NO LOGFILE leak!).
        self.base_env = {
            "PATH": f"{self.root}/mock-bin:/usr/bin:/bin",
            "HOME": str(self.root / "home"),
            "LANG": "C.UTF-8",
            "LC_ALL": "C.UTF-8",
            "TMPDIR": str(self.root / "var/tmp"),
            "AF_PROC_ROOT": str(self.proc_root),
            "LOCK_DIR": str(self.root / "install"),
            "AF_JOB_SCRATCH_ROOT": str(self.scratch_root),
            "AF_CERTBOT_SYNC_BIN": str(self.root / "nonexistent-certbot-sync"),
            "AETHERFLOW_SKIP_ENV_FILES": "1",
            "AETHERFLOW_MASTER_CREDS_FILE": str(self.root / "var/lib/aetherflow/.master.creds"),
            "AF_READINESS_ATTEMPTS": "2",
            "MASTER_USER": "afadmin",
            "MASTER_PASS": "HoundarrMasterPass!2026",
            "GIT_CONFIG_COUNT": "1",
            "GIT_CONFIG_KEY_0": f"url.file://{self.bare_repo}.insteadOf",
            "GIT_CONFIG_VALUE_0": "https://github.com/av1155/houndarr.git",
        }

    def tearDown(self):
        refusals_file = self.root / "find-refusals.log"
        if refusals_file.exists():
            content = refusals_file.read_text(encoding="utf-8").strip()
            self.assertEqual(content, "", f"Mock find recorded unsafe refusal(s):\n{content}")
        super().tearDown()

    @staticmethod
    def _build_houndarr_repo(
        base_root: Path, releases: list[dict], repo_name: str = "houndarr"
    ) -> tuple[Path, dict[str, str]]:
        origin = base_root / f"repos/{repo_name}.git"
        work = base_root / f"repos/{repo_name}-work"
        origin.mkdir(parents=True, exist_ok=True)
        work.mkdir(parents=True, exist_ok=True)
        home = base_root / "home"
        run_real_git(origin, home, "init", "--bare", "-b", "main")
        run_real_git(work, home, "init", "-b", "main")

        recorded: dict[str, str] = {}
        for rel in releases:
            ver = rel["version"]
            files = {
                "VERSION": rel.get("version_file", f"{ver}\n"),
                "CHANGELOG.md": f"# Changelog\n\n## [{ver}] - 2026-12-08\n",
                "pyproject.toml": rel.get(
                    "pyproject_toml",
                    '[project]\nname = "houndarr"\nrequires-python = ">=3.13"\n',
                ),
                "uv.lock": rel.get("uv_lock", make_uv_lock()),
                "package.json": json.dumps(
                    {
                        "name": "houndarr-css-build",
                        "private": True,
                        "packageManager": "pnpm@11.14.0",
                        "scripts": {
                            "build-css": "tailwindcss -i src/houndarr/static/css/input.css -o src/houndarr/static/css/app.built.css --minify"
                        },
                    }
                )
                + "\n",
                "pnpm-lock.yaml": rel.get("pnpm_lock", DEFAULT_PNPM_LOCK),
                "pnpm-workspace.yaml": "trustLockfile: true\n",
                "src/houndarr/__init__.py": f'__version__ = "{ver}"\n',
                "src/houndarr/__main__.py": f'print("houndarr {ver}")\n',
                "src/houndarr/bootstrap.py": MOCK_HOUNDARR_BOOTSTRAP_PY,
                "src/houndarr/database.py": MOCK_HOUNDARR_DATABASE_PY,
                "src/houndarr/repositories/__init__.py": "",
                "src/houndarr/repositories/settings.py": MOCK_HOUNDARR_SETTINGS_REPO_PY,
                "src/houndarr/auth/__init__.py": "",
                "src/houndarr/auth/setup.py": MOCK_HOUNDARR_SETUP_PY,
                "src/houndarr/static/css/input.css": "@import 'tailwindcss';\n",
                "src/houndarr/templates/base.html": "<html><body>Houndarr</body></html>\n",
            }
            if rel.get("prebuilt_css"):
                files["src/houndarr/static/css/app.built.css"] = "/* prebuilt-upstream-css */\n"
            for rel_path, content in files.items():
                fp = work / rel_path
                fp.parent.mkdir(parents=True, exist_ok=True)
                fp.write_text(content, encoding="utf-8")
            run_real_git(work, home, "add", "-A")
            run_real_git(work, home, "commit", "-m", f"Release {ver}")
            sha = run_real_git(work, home, "rev-parse", "HEAD")
            recorded[rel["id"]] = sha
            tag = rel.get("tag")
            if tag:
                if rel.get("annotated", False):
                    run_real_git(work, home, "tag", "-a", tag, "-m", f"Release {tag}")
                else:
                    run_real_git(work, home, "tag", tag)

        run_real_git(work, home, "remote", "add", "origin", f"file://{origin}")
        run_real_git(work, home, "push", "origin", "refs/heads/main:refs/heads/main", "--tags")
        return origin, recorded

    def _make_houndarr_repo(self, releases: list[dict], repo_name: str = "houndarr") -> tuple[Path, dict[str, str]]:
        return self._build_houndarr_repo(self.root, releases, repo_name=repo_name)

    def _sync_fake_proc_from_state(self, state: dict) -> None:
        import ipaddress
        import socket
        import struct

        tcp_header = "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode"
        net_dir = self.proc_root / "net"
        net_dir.mkdir(parents=True, exist_ok=True)
        for entry in list(self.proc_root.iterdir()):
            if entry.name.isdigit() and entry.is_dir():
                shutil.rmtree(entry, ignore_errors=True)

        listeners = list(state.get("TEST_FOREIGN_LISTENERS", []))
        if (self.root / "svc-af-houndarr.running").exists():
            host = "127.0.0.1"
            port = 8452
            if self.env_file.is_file():
                for line in self.env_file.read_text(encoding="utf-8", errors="ignore").splitlines():
                    s = line.strip()
                    if s.startswith("HOUNDARR_HOST="):
                        host = s.split("=", 1)[1].strip() or host
                    elif s.startswith("HOUNDARR_PORT="):
                        val = s.split("=", 1)[1].strip()
                        if val.isdigit():
                            port = int(val)
            listeners.append({
                "pid": 4321,
                "ppid": 1,
                "comm": "python3",
                "uid": 998,
                "addr": host,
                "port": port,
                "inode": 54321,
            })

        tcp_lines = [tcp_header]
        tcp6_lines = [tcp_header]
        fd_counters: dict[int, int] = {}
        for idx, item in enumerate(listeners):
            clean = str(item.get("addr", "127.0.0.1")).strip().strip("[]")
            if clean in ("", "localhost"):
                clean = "127.0.0.1"
            try:
                ip_obj = ipaddress.ip_address(clean)
            except ValueError:
                ip_obj = ipaddress.ip_address("127.0.0.1")
            if ip_obj.version == 4:
                val = struct.unpack("=I", socket.inet_pton(socket.AF_INET, str(ip_obj)))[0]
                table, ip_hex = "tcp", f"{val:08X}"
            else:
                words = struct.unpack("=4I", socket.inet_pton(socket.AF_INET6, str(ip_obj)))
                table, ip_hex = "tcp6", "".join(f"{w:08X}" for w in words)
            lport = int(item["port"])
            uid = int(item.get("uid", 1000))
            inode = int(item["inode"])
            pid = int(item["pid"])
            ppid = int(item.get("ppid", 1))
            comm = str(item.get("comm", "proc"))
            rem_hex = "00000000:0000" if table == "tcp" else "00000000000000000000000000000000:0000"
            line = f"{idx:4d}: {ip_hex}:{lport:04X} {rem_hex} 0A 00000000:00000000 00:00000000 00000000 {uid:5d} 0 {inode} 1 0 100 0 0 10 0"
            if table == "tcp":
                tcp_lines.append(line)
            else:
                tcp6_lines.append(line)
            pid_dir = self.proc_root / str(pid)
            fd_dir = pid_dir / "fd"
            fd_dir.mkdir(parents=True, exist_ok=True)
            (pid_dir / "stat").write_text(
                f"{pid} ({comm}) S {ppid} {pid} {pid} 0 -1 0 0 0 0 0 0 0 0 20 0 1 0 100 0 0\n",
                encoding="utf-8",
            )
            fd_num = fd_counters.get(pid, 3)
            fd_counters[pid] = fd_num + 1
            fd_link = fd_dir / str(fd_num)
            if fd_link.exists() or fd_link.is_symlink():
                fd_link.unlink()
            fd_link.symlink_to(f"socket:[{inode}]")

        (net_dir / "tcp").write_text("\n".join(tcp_lines) + "\n", encoding="utf-8")
        (net_dir / "tcp6").write_text("\n".join(tcp6_lines) + "\n", encoding="utf-8")

    def run_script(
        self,
        kind: str = "install",
        test_state: dict | None = None,
        repo_override: Path | None = None,
        pass_fds: tuple[int, ...] = (),
        raw_env_bytes: dict[bytes, bytes] | None = None,
        **env_overrides,
    ):
        src_path = ROOT / f"packages/package/{kind}/{kind}package-houndarr"
        rebased = replace_paths_once(src_path.read_text(encoding="utf-8"), self.path_replacements)
        script_dir = self.root / f"opt/AetherFlow/packages/package/{kind}"
        script_dir.mkdir(parents=True, exist_ok=True)
        script_path = script_dir / f"{kind}package-houndarr"
        script_path.write_text(rebased, encoding="utf-8")
        script_path.chmod(0o755)

        # Default TEST_PYTHON_VERSION=3.13 so tests pass on Ubuntu 24.04 (Python 3.12) CI runners.
        state = {
            "TEST_HTTP_PORT": str(self.http_server.port),
            "TEST_PYTHON_VERSION": "3.13",
            **(test_state or {}),
        }
        (self.root / ".af-test-state.json").write_text(json.dumps(state), encoding="utf-8")
        self._sync_fake_proc_from_state(state)

        run_env: dict = dict(self.base_env)
        if repo_override is not None:
            run_env["GIT_CONFIG_KEY_0"] = f"url.file://{repo_override}.insteadOf"
        for key, value in env_overrides.items():
            if value is None:
                run_env.pop(key, None)
            else:
                run_env[key] = str(value)
        if raw_env_bytes:
            run_env = {k.encode("utf-8"): v.encode("utf-8") for k, v in run_env.items()}
            run_env.update(raw_env_bytes)

        res = subprocess.run(
            ["bash", str(script_path)],
            env=run_env,
            capture_output=True,
            text=True,
            pass_fds=pass_fds,
            timeout=180,
        )
        self._assert_all_recorded_find_paths_inside_root()
        return res

    def _assert_all_recorded_find_paths_inside_root(self) -> None:
        root_prefix = str(self.root) + "/"
        for cmd in self.read_commands():
            if not cmd or cmd[0] != "find":
                continue
            paths = []
            for arg in cmd[1:]:
                if arg in ("-P", "-L", "-H"):
                    continue
                if isinstance(arg, str) and arg.startswith("-"):
                    break
                if isinstance(arg, str):
                    paths.append(arg)
            self.assertTrue(paths, f"Expected search path in find command: {cmd}")
            for p in paths:
                self.assertTrue(
                    p.startswith(root_prefix),
                    f"Unsafe find path outside test root ({root_prefix}): {p!r} in {cmd}",
                )

    def read_commands(self) -> list[list]:
        log = self.root / "commands.jsonl"
        if not log.exists():
            return []
        return [json.loads(line) for line in log.read_text(encoding="utf-8").splitlines() if line.strip()]

    def read_runuser_log(self) -> list[dict]:
        log = self.root / "runuser.jsonl"
        if not log.exists():
            return []
        return [json.loads(line) for line in log.read_text(encoding="utf-8").splitlines() if line.strip()]

    def read_seeded_settings(self) -> dict[str, str]:
        db = self.data_dir / "houndarr.db"
        if not db.is_file():
            return {}
        conn = sqlite3.connect(str(db))
        try:
            return {k: v for k, v in conn.execute("SELECT key, value FROM settings").fetchall()}
        finally:
            conn.close()

    def reset_logs(self):
        for name in (
            "commands.jsonl",
            "runuser.jsonl",
            "readiness.log",
            "setup-check-urls.log",
            "start-db-state.log",
            "purged-accounts.log",
            "pnpm-tools-modes.json",
            "var/lib/bootstrap-retention.jsonl",
        ):
            p = self.root / name
            if p.exists():
                p.unlink()
        self.http_server.events.clear()

    def test_fresh_install_default_port_integrity_css_venv_unit_and_offline_seeding(self):
        res = self.run_script("install")
        self.assertEqual(res.returncode, 0, f"STDOUT:\n{res.stdout}\nSTDERR:\n{res.stderr}")

        # Progress milestones 0..100
        self.assertIn("[PROGRESS:5]", res.stdout)
        self.assertIn("[PROGRESS:20]", res.stdout)
        self.assertIn("[PROGRESS:50]", res.stdout)
        self.assertIn("[PROGRESS:60]", res.stdout)
        self.assertIn("[PROGRESS:83]", res.stdout)
        self.assertIn("[PROGRESS:100]", res.stdout)

        # Exact version receipt & layout
        self.assertEqual(self.version_file.read_text(encoding="utf-8"), "1.14.0\n")
        self.assertTrue(self.launcher_bin.is_file() and (self.launcher_bin.stat().st_mode & 0o111))
        self.assertTrue((self.app_dir / "VERSION").is_file())
        self.assertTrue((self.app_dir / "CHANGELOG.md").is_file())
        self.assertTrue((self.app_dir / "src/houndarr/__main__.py").is_file())

        # Compiled CSS present, build artifacts & throwaway user cleaned up
        built_css = self.app_dir / "src/houndarr/static/css/app.built.css"
        self.assertTrue(built_css.is_file() and not built_css.is_symlink())
        self.assertIn("built-tailwind-css", built_css.read_text(encoding="utf-8"))
        self.assertFalse((self.app_dir / "node_modules").exists())
        self.assertFalse(list((self.root / "opt").glob(".houndarr-build.*")))
        self.assertFalse(list((self.root / "opt").glob(".houndarr-stage.*")))

        # Venv shebangs and activate scripts relocated to final /opt/houndarr/venv path
        uvicorn_entry = (self.venv_dir / "bin/uvicorn").read_text(encoding="utf-8")
        self.assertTrue(uvicorn_entry.startswith(f"#!{self.venv_dir}/bin/python\n"), uvicorn_entry)
        activate_txt = (self.venv_dir / "bin/activate").read_text(encoding="utf-8")
        self.assertIn(f'VIRTUAL_ENV="{self.venv_dir}"', activate_txt)

        # Verify pip --isolated install --no-compile --require-hashes --no-deps --only-binary=:all: AND pip --isolated check
        cmds = self.read_commands()
        pip_cmds = [c for c in cmds if c[0] == "pip"]
        self.assertEqual(len(pip_cmds), 2, pip_cmds)
        self.assertIn("--isolated", pip_cmds[0])
        self.assertIn("install", pip_cmds[0])
        self.assertIn("--no-compile", pip_cmds[0])
        self.assertIn("--require-hashes", pip_cmds[0])
        self.assertIn("--no-deps", pip_cmds[0])
        self.assertIn("--only-binary=:all:", pip_cmds[0])
        self.assertEqual(pip_cmds[1][:3], ["pip", "--isolated", "check"])

        # NIT 8: Bytecode compiled after relocation records final /opt/houndarr paths (never .houndarr-stage.*)
        pyc_files = list((self.venv_dir / "lib/python3.13/site-packages/__pycache__").glob("fake_dep.*.pyc"))
        self.assertTrue(pyc_files, "Expected compiled .pyc for venv package")
        src_pyc_files = list((self.app_dir / "src/houndarr/__pycache__").glob("__init__.*.pyc"))
        self.assertTrue(src_pyc_files, "Expected compiled .pyc for houndarr src package")
        for pyc in (*pyc_files, *src_pyc_files):
            raw_pyc = pyc.read_bytes()
            code_obj = marshal.loads(raw_pyc[16:])
            self.assertTrue(
                code_obj.co_filename.startswith(str(self.app_dir)),
                f"Expected relocated co_filename under {self.app_dir}, got {code_obj.co_filename!r}",
            )
            self.assertNotIn(".houndarr-stage.", code_obj.co_filename)

        req_txt = (self.root / "last-requirements.lock.txt").read_text(encoding="utf-8")
        self.assertIn("fastapi==0.165.0", req_txt)
        self.assertIn("uvicorn==0.47.0", req_txt)
        self.assertIn("uvloop==0.22.1 ; sys_platform != 'win32'", req_txt)
        self.assertIn("colorama==0.4.6 ; sys_platform == 'win32'", req_txt)
        self.assertIn(f"--hash=sha256:{SAMPLE_SHA_A}", req_txt)
        self.assertNotIn("pytest", req_txt)

        # Finding 1, 3, 7: NO npm install pnpm; verified standalone pnpm ran as throwaway
        # houndarr-build user (NOT houndarr!) inside /opt/.houndarr-build.* with --frozen-lockfile --ignore-scripts
        self.assertFalse(any(c[0] == "npm" for c in cmds))
        pnpm_cmds = [c for c in cmds if c[0] == "pnpm"]
        self.assertEqual(len(pnpm_cmds), 2, pnpm_cmds)
        self.assertEqual(pnpm_cmds[0][:4], ["pnpm", "install", "--frozen-lockfile", "--ignore-scripts"])
        self.assertEqual(pnpm_cmds[1][:3], ["pnpm", "run", "build-css"])
        for pc in pnpm_cmds:
            meta = pc[-1]
            self.assertEqual(meta["user"], "houndarr-build")
            self.assertIn("/.houndarr-build.", meta["cwd"])
            self.assertNotIn("af-scratch", meta["cwd"])

        # Leftover build processes killed by verified numeric UID (-U and -u) BEFORE CSS copy-back,
        # crontab/temp swept, & throwaway build user deleted
        pnpm_indices = [idx for idx, c in enumerate(cmds) if c[0] == "pnpm"]
        pkill_indices = [idx for idx, c in enumerate(cmds) if c[0] == "pkill" and "999" in c]
        pkill_u_real = [c for c in cmds if c[0] == "pkill" and c[1:4] == ["-KILL", "-U", "999"]]
        pkill_u_eff = [c for c in cmds if c[0] == "pkill" and c[1:4] == ["-KILL", "-u", "999"]]
        self.assertTrue(pkill_u_real and pkill_u_eff, f"Expected pkill -KILL -U 999 and -u 999 in {cmds}")
        self.assertFalse(any(c[0] == "pkill" and "houndarr-build" in c for c in cmds))
        copy_indices = [idx for idx, c in enumerate(cmds) if c[0] == "css-copy-back"]
        self.assertTrue(pnpm_indices and pkill_indices and copy_indices, (pnpm_indices, pkill_indices, copy_indices))
        self.assertTrue(
            any(pnpm_indices[-1] < p_idx < copy_indices[0] for p_idx in pkill_indices),
            f"Expected pkill for uid 999 between last pnpm ({pnpm_indices[-1]}) and css-copy-back ({copy_indices[0]}), got {pkill_indices}",
        )
        crontab_indices = [idx for idx, c in enumerate(cmds) if c[0] == "crontab" and "houndarr-build" in c]
        find_indices = [idx for idx, c in enumerate(cmds) if c[0] == "find" and "-xdev" in c and "-uid" in c and "999" in c and "-delete" in c]
        userdel_indices = [idx for idx, c in enumerate(cmds) if c[0] == "userdel" and "houndarr-build" in c]
        self.assertTrue(crontab_indices, f"Expected crontab -r -u houndarr-build in {cmds}")
        self.assertEqual(len(find_indices), 6, f"Expected 6 bounded temp-dir sweeps for uid 999, got {find_indices}")
        swept_paths = {cmds[idx][2] for idx in find_indices}
        expected_swept = {
            str(self.root / rel)
            for rel in ("tmp", "var/tmp", "dev/shm", "run/lock", "dev/mqueue", "var/crash")
        }
        self.assertEqual(swept_paths, expected_swept)
        self.assertTrue(userdel_indices)
        self.assertLess(crontab_indices[0], userdel_indices[0])
        self.assertLess(find_indices[-1], userdel_indices[0])
        purged = (self.root / "purged-accounts.log").read_text(encoding="utf-8")
        self.assertIn("userdel houndarr-build", purged)
        self.assertIn("groupdel houndarr-build", purged)

        # Data dir 0700, env file 0600, secure cookies false without HTTPS gateway domain
        self.assertEqual(stat.S_IMODE(self.data_dir.stat().st_mode), 0o700)
        self.assertEqual(stat.S_IMODE(self.env_file.stat().st_mode), 0o600)
        env_txt = self.env_file.read_text(encoding="utf-8")
        self.assertIn("HOUNDARR_HOST=127.0.0.1\n", env_txt)
        self.assertIn("HOUNDARR_PORT=8452\n", env_txt)
        self.assertIn(f"HOUNDARR_DATA_DIR={self.data_dir}\n", env_txt)
        self.assertIn("HOUNDARR_TRUSTED_PROXIES=127.0.0.1,::1\n", env_txt)
        self.assertIn("HOUNDARR_AUTH_MODE=builtin\n", env_txt)
        self.assertIn("HOUNDARR_SECURE_COOKIES=false\n", env_txt)

        # Systemd unit hardening: UMask=0077 & ExecStart
        unit_txt = self.unit_file.read_text(encoding="utf-8")
        self.assertEqual(stat.S_IMODE(self.unit_file.stat().st_mode), 0o644)
        self.assertIn("User=houndarr\n", unit_txt)
        self.assertIn("Group=houndarr\n", unit_txt)
        self.assertIn("UMask=0077\n", unit_txt)
        self.assertIn(
            f"ExecStart={self.launcher_bin} --host 127.0.0.1 --port 8452 --data-dir {self.data_dir}\n",
            unit_txt,
        )
        self.assertIn("NoNewPrivileges=yes\n", unit_txt)
        self.assertIn("ProtectSystem=strict\n", unit_txt)
        self.assertIn("ProtectHome=true\n", unit_txt)
        self.assertIn("PrivateTmp=yes\n", unit_txt)
        self.assertIn(f"ReadWritePaths={self.data_dir}\n", unit_txt)

        # Finding 2: Offline seeding happened BEFORE systemctl restart, as houndarr, with no secret leaks!
        start_state = (self.root / "start-db-state.log").read_text(encoding="utf-8")
        self.assertIn("db_exists=True", start_state)
        seeded = self.read_seeded_settings()
        self.assertEqual(seeded.get("username"), "afadmin")
        self.assertTrue(seeded.get("password_hash", "").startswith("mock-bcrypt$"))
        self.assertEqual(seeded.get("changelog_last_seen_version"), "1.14.0")
        self.assertTrue((self.data_dir / "houndarr.masterkey").is_file())

        runuser_log = self.read_runuser_log()
        self.assertTrue(any(r["user"] == "houndarr" for r in runuser_log))
        self.assertTrue(any(r["user"] == "houndarr-build" for r in runuser_log))
        # MIN 6: lock FD 9 must never leak into runuser child processes
        for entry in runuser_log:
            self.assertFalse(entry.get("fd9_open"), f"FD 9 leaked into runuser call: {entry}")

        # Post-readiness GET /setup verified closed (returned 302)
        setup_checks = [e for e in self.http_server.events if e["method"] == "GET" and e["path"] == "/setup"]
        self.assertEqual(len(setup_checks), 1)
        self.assertIn("http://127.0.0.1:8452/api/health", (self.root / "readiness.log").read_text(encoding="utf-8"))

        # Allowlisted env wrote logfile inside test root (not leaked host path)
        install_log_path = self.root / "var/log/aetherflow/install-houndarr.log"
        self.assertTrue(install_log_path.is_file())
        # TESTS: Secret never leaked to stdout, stderr, command logs, runuser log, or install-houndarr.log
        combined = (
            res.stdout
            + res.stderr
            + (self.root / "commands.jsonl").read_text(encoding="utf-8")
            + (self.root / "runuser.jsonl").read_text(encoding="utf-8")
            + install_log_path.read_text(encoding="utf-8")
        )
        self.assertNotIn("HoundarrMasterPass!2026", combined)
        self.assertTrue(self.lock_file.is_file())

    def test_traversal_checking_runuser_mock_blocks_0700_scratch_root(self):
        # Verify our runuser mock catches the old Finding 1 bug (0700 AF_JOB_SCRATCH_ROOT).
        sub = self.scratch_root / "css-build"
        sub.mkdir(mode=0o755)
        res = subprocess.run(
            [
                str(self.root / "mock-bin/runuser"),
                "-u",
                "houndarr-build",
                "--",
                "env",
                "-i",
                f"HOME={sub}",
                "/bin/bash",
                "-c",
                "cd \"$1\"; pwd",
                "--",
                str(sub),
            ],
            capture_output=True,
            text=True,
            timeout=120,
        )
        self.assertEqual(res.returncode, 126)
        self.assertIn("cannot traverse", res.stderr)
        self.assertIn("af-scratch", res.stderr)

    def test_css_build_intermediate_symlink_exfiltration_rejected(self):
        # Finding 4: fake pnpm replaces src/houndarr/static/css with a symlink -> must fail closed via O_NOFOLLOW!
        res = self.run_script("install", test_state={"TEST_SYMLINK_CSS_DIR": "1"})
        self.assertNotEqual(res.returncode, 0)
        combined = res.stdout + res.stderr
        self.assertIn("Refusing symlink or non-directory component", combined)
        self.assertFalse(self.lock_file.exists())
        self.assertFalse(self.app_dir.exists())
        self.assertFalse(list((self.root / "opt").glob(".houndarr-build.*")))
        # Throwaway user still cleaned up on failure
        purged = (self.root / "purged-accounts.log").read_text(encoding="utf-8")
        self.assertIn("userdel houndarr-build", purged)

    def test_open_setup_fail_closed_and_explicit_opt_in_and_proxy_mode(self):
        # 1. Missing password on fresh install (even though common.sh synthesizes one!) -> FAIL CLOSED before apt!
        self.reset_logs()
        res_missing = self.run_script("install", MASTER_USER=None, MASTER_PASS=None)
        self.assertNotEqual(res_missing.returncode, 0)
        self.assertIn("without valid admin credentials", res_missing.stdout + res_missing.stderr)
        self.assertEqual(self.read_commands(), [])
        self.assertFalse(self.lock_file.exists())

        # 2. Short password (<8 chars) -> FAIL CLOSED before apt!
        self.reset_logs()
        res_short = self.run_script("install", MASTER_PASS="short7")
        self.assertNotEqual(res_short.returncode, 0)
        self.assertIn("8+ chars", res_short.stdout + res_short.stderr)
        self.assertEqual(self.read_commands(), [])

        # 3. Overlong password (>72 UTF-8 bytes) -> FAIL CLOSED before apt!
        self.reset_logs()
        res_long = self.run_script("install", MASTER_PASS="P" * 73)
        self.assertNotEqual(res_long.returncode, 0)
        self.assertIn("72 UTF-8 bytes", res_long.stdout + res_long.stderr)
        self.assertEqual(self.read_commands(), [])

        # 4. Explicit AF_HOUNDARR_ALLOW_OPEN_SETUP=1 -> succeeds with user-visible warning, skips seeding!
        self.reset_logs()
        (self.root / "var/lib/aetherflow/.master.creds").unlink(missing_ok=True)
        res_opt_in = self.run_script(
            "install",
            repo_override=self.prebuilt_repo,
            MASTER_USER=None,
            MASTER_PASS=None,
            AF_HOUNDARR_ALLOW_OPEN_SETUP="1",
        )
        self.assertEqual(res_opt_in.returncode, 0, res_opt_in.stdout + res_opt_in.stderr)
        self.assertIn("AF_HOUNDARR_ALLOW_OPEN_SETUP=1", res_opt_in.stdout + res_opt_in.stderr)
        self.assertEqual(self.read_seeded_settings(), {})
        self.assertTrue(self.lock_file.is_file())

        # Clean up for proxy mode test
        self.assertEqual(self.run_script("remove", DELETE_DATA="true").returncode, 0)
        self.reset_logs()
        (self.root / "var/lib/aetherflow/.master.creds").unlink(missing_ok=True)

        # 5. HOUNDARR_AUTH_MODE=proxy with explicit AF_HOUNDARR_ALLOW_PROXY_AUTH=1 and allowed header -> skips seeding and checks /setup -> /
        self.http_server.setup_get_status_override = 302
        self.http_server.setup_redirect_location_override = "/"
        res_proxy = self.run_script(
            "install",
            repo_override=self.prebuilt_repo,
            MASTER_USER=None,
            MASTER_PASS=None,
            HOUNDARR_AUTH_MODE="proxy",
            AF_HOUNDARR_ALLOW_PROXY_AUTH="1",
            HOUNDARR_AUTH_PROXY_HEADER="Remote-User",
        )
        self.http_server.setup_get_status_override = None
        self.http_server.setup_redirect_location_override = None
        self.assertEqual(res_proxy.returncode, 0, res_proxy.stdout + res_proxy.stderr)
        self.assertIn("EVERY local process", res_proxy.stdout + res_proxy.stderr)
        env_txt = self.env_file.read_text(encoding="utf-8")
        self.assertIn("HOUNDARR_AUTH_MODE=proxy\n", env_txt)
        self.assertIn("HOUNDARR_AUTH_PROXY_HEADER=Remote-User\n", env_txt)
        self.assertEqual(self.read_seeded_settings(), {})

    def test_username_mapping_from_master_user(self):
        cases = [
            ("Alice.Ops+1@Example.COM", "alice.ops_1"),
            ("AfAdmin", "afadmin"),
            ("ab", "admin"),
            ("!!!", "admin"),
            ("a" * 40, "a" * 32),
        ]
        for raw_user, expected in cases:
            with self.subTest(raw_user=raw_user):
                self.run_script("remove", DELETE_DATA="true")
                self.reset_logs()
                res = self.run_script("install", repo_override=self.prebuilt_repo, MASTER_USER=raw_user)
                self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
                self.assertIn(f"Mapped Houndarr admin username to '{expected}'", res.stdout + res.stderr)
                self.assertEqual(self.read_seeded_settings().get("username"), expected)

    def test_setup_200_after_seed_rolls_back(self):
        # Finding 2 & 11: if GET /setup still returns 200 after readiness, roll back cleanly!
        self.http_server.setup_get_status_override = 200
        res = self.run_script("install", repo_override=self.prebuilt_repo)
        self.http_server.setup_get_status_override = None
        self.assertNotEqual(res.returncode, 0)
        self.assertIn("HTTP 200", res.stdout + res.stderr)
        self.assertFalse(self.lock_file.exists())
        self.assertFalse(self.app_dir.exists())
        self.assertFalse(self.unit_file.exists())
        self.assertFalse(self.env_file.exists())

    def test_fresh_install_offline_seed_already_initialized_is_fatal(self):
        # Pitfall (b): fresh install discovering already-initialized admin must fail fatally and roll back!
        res = self.run_script(
            "install",
            repo_override=self.prebuilt_repo,
            test_state={"TEST_SIMULATE_ALREADY_INITIALIZED": "1"},
        )
        self.assertNotEqual(res.returncode, 0)
        self.assertIn("already has an admin account initialized", res.stdout + res.stderr)
        self.assertFalse(self.lock_file.exists())
        self.assertFalse(self.app_dir.exists())
        self.assertFalse(self.unit_file.exists())
        self.assertFalse(self.env_file.exists())

    def test_pnpm_digest_mismatch_and_lockfile_integrity_fail_closed(self):
        # 1. pnpm GitHub asset digest mismatch
        res_bad_sha = self.run_script("install", test_state={"TEST_BAD_PNPM_SHA256": "0" * 64})
        self.assertNotEqual(res_bad_sha.returncode, 0)
        self.assertIn("digest mismatch", res_bad_sha.stdout + res_bad_sha.stderr)
        self.assertFalse(self.lock_file.exists())
        self.assertFalse(self.app_dir.exists())

        # 2. pnpm GitHub asset missing digest
        res_no_dig = self.run_script("install", test_state={"TEST_MISSING_PNPM_DIGEST": "1"})
        self.assertNotEqual(res_no_dig.returncode, 0)
        self.assertIn("Missing required GitHub sha256 digest", res_no_dig.stdout + res_no_dig.stderr)
        self.assertFalse(self.lock_file.exists())

        # 3. pnpm-lock.yaml entry missing integrity hash
        bad_lock_missing = """lockfileVersion: '9.0'
packages:
  tailwindcss@4.2.4:
    resolution: {tarball: https://registry.npmjs.org/tailwindcss/-/tailwindcss-4.2.4.tgz}
"""
        repo_missing, _ = self._make_houndarr_repo(
            [{"id": "m", "version": "1.14.0", "tag": "v1.14.0", "annotated": True, "pnpm_lock": bad_lock_missing}],
            repo_name="houndarr-pnpm-missing-sri",
        )
        res_miss_sri = self.run_script("install", repo_override=repo_missing)
        self.assertNotEqual(res_miss_sri.returncode, 0)
        self.assertIn("missing required sha512 integrity", res_miss_sri.stdout + res_miss_sri.stderr)
        self.assertFalse(self.lock_file.exists())

        # 4. pnpm-lock.yaml entry with non-sha512 integrity (sha1)
        bad_lock_sha1 = """lockfileVersion: '9.0'
packages:
  tailwindcss@4.2.4:
    resolution: {integrity: sha1-AAAAAAAAAAAAAAAAAAAAAAAAAAA=}
"""
        repo_sha1, _ = self._make_houndarr_repo(
            [{"id": "s", "version": "1.14.0", "tag": "v1.14.0", "annotated": True, "pnpm_lock": bad_lock_sha1}],
            repo_name="houndarr-pnpm-sha1",
        )
        res_sha1 = self.run_script("install", repo_override=repo_sha1)
        self.assertNotEqual(res_sha1.returncode, 0)
        self.assertIn("non-sha512", res_sha1.stdout + res_sha1.stderr)
        self.assertFalse(self.lock_file.exists())

    def test_python_below_313_refusal_and_verified_standalone_cpython_fallback(self):
        # 1. Spoof host Python 3.11 / 3.12 with standalone fallback disabled -> clean refusal BEFORE apt!
        for old_py in ("3.11", "3.12"):
            with self.subTest(refuse_python=old_py):
                self.reset_logs()
                res = self.run_script(
                    "install",
                    test_state={"TEST_PYTHON_VERSION": old_py},
                    AF_HOUNDARR_NO_STANDALONE_PYTHON="1",
                )
                self.assertNotEqual(res.returncode, 0)
                combined = res.stdout + res.stderr
                self.assertIn("requires Python >= 3.13", combined)
                self.assertIn(old_py, combined)
                # Preflight refused BEFORE any apt-get call!
                self.assertFalse(any(c[0] == "apt-get" for c in self.read_commands()))
                self.assertFalse(self.lock_file.exists())

        # 2. Standalone CPython digest mismatch fails closed
        self.reset_logs()
        res_bad_pbs = self.run_script(
            "install",
            test_state={"TEST_PYTHON_VERSION": "3.12", "TEST_BAD_PBS_SHA256": "0" * 64},
        )
        self.assertNotEqual(res_bad_pbs.returncode, 0)
        self.assertIn("digest mismatch", res_bad_pbs.stdout + res_bad_pbs.stderr)
        self.assertFalse(self.lock_file.exists())
        self.assertFalse(self.app_dir.exists())

        # 3. Spoof host Python 3.12 (Debian 12 / Ubuntu 24.04) -> standalone CPython 3.13 fallback succeeds!
        self.reset_logs()
        res_ok = self.run_script("install", test_state={"TEST_PYTHON_VERSION": "3.12"})
        self.assertEqual(res_ok.returncode, 0, res_ok.stdout + res_ok.stderr)
        self.assertTrue((self.app_dir / "python/bin/python3").is_file())
        # Verify pyvenv.cfg and venv/bin/python symlink were relocated to final /opt/houndarr/python!
        pyvenv_cfg = (self.venv_dir / "pyvenv.cfg").read_text(encoding="utf-8")
        self.assertIn(f"home = {self.app_dir}/python/bin", pyvenv_cfg)
        self.assertEqual(os.readlink(self.venv_dir / "bin/python"), f"{self.app_dir}/python/bin/python3")
        # Verify offline seeding succeeded using the relocated standalone CPython venv!
        self.assertEqual(self.read_seeded_settings().get("username"), "afadmin")
        self.assertTrue(self.lock_file.is_file())

    def test_cyclic_uv_lock_markers_terminate_cleanly(self):
        # Finding 8: cyclic markers in uv.lock must terminate quickly and produce valid requirements.lock.txt!
        cyclic_repo, _ = self._make_houndarr_repo(
            [
                {
                    "id": "cyc",
                    "version": "1.14.0",
                    "tag": "v1.14.0",
                    "annotated": True,
                    "prebuilt_css": True,
                    "uv_lock": make_uv_lock(cyclic_markers=True),
                }
            ],
            repo_name="houndarr-cyclic-lock",
        )
        res = self.run_script("install", repo_override=cyclic_repo)
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        req_txt = (self.root / "last-requirements.lock.txt").read_text(encoding="utf-8")
        self.assertIn("cycle-a==1.0.0", req_txt)
        self.assertIn("cycle-b==1.0.0", req_txt)

    def test_prebuilt_css_skips_node_pnpm_and_build_user(self):
        prebuilt_repo, _ = self._make_houndarr_repo(
            [{"id": "v1_14_0", "version": "1.14.0", "tag": "v1.14.0", "annotated": True, "prebuilt_css": True}],
            repo_name="houndarr-prebuilt",
        )
        res = self.run_script("install", repo_override=prebuilt_repo)
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        cmds = self.read_commands()
        self.assertFalse(any(c[0] in ("npm", "pnpm") for c in cmds))
        self.assertFalse(any(c[0] == "curl" and any("nodejs.org" in str(a) for a in c) for c in cmds))
        self.assertFalse(any(c[0] == "useradd" and "houndarr-build" in c for c in cmds))
        css = (self.app_dir / "src/houndarr/static/css/app.built.css").read_text(encoding="utf-8")
        self.assertIn("prebuilt-upstream-css", css)

    def test_update_preserves_port_and_explicit_different_port_is_applied(self):
        # 1. Fresh install on custom port 9452 at v1.13.0
        res1 = self.run_script(
            "install",
            repo_override=self.prebuilt_repo,
            AF_APP_PORT="9452",
            AF_BIND_ADDRESS="127.0.0.2",
            AF_TARGET_VERSION="1.13.0",
        )
        self.assertEqual(res1.returncode, 0, res1.stdout + res1.stderr)
        self.assertEqual(self.version_file.read_text(encoding="utf-8"), "1.13.0\n")

        # Simulate operator env override & existing DB/masterkey
        orig_db = (self.data_dir / "houndarr.db").read_bytes()
        orig_key = (self.data_dir / "houndarr.masterkey").read_bytes()
        with self.env_file.open("a", encoding="utf-8") as fh:
            fh.write("HOUNDARR_LOG_RETENTION_DAYS=90\nTZ=America/New_York\n")

        self.reset_logs()

        # 2. Update to latest (1.14.0) WITHOUT AF_APP_PORT -> must keep 127.0.0.2:9452!
        res2 = self.run_script("install", repo_override=self.prebuilt_repo, AF_PACKAGE_ACTION="update")
        self.assertEqual(res2.returncode, 0, res2.stdout + res2.stderr)
        self.assertEqual(self.version_file.read_text(encoding="utf-8"), "1.14.0\n")
        env_txt = self.env_file.read_text(encoding="utf-8")
        self.assertIn("HOUNDARR_HOST=127.0.0.2\n", env_txt)
        self.assertIn("HOUNDARR_PORT=9452\n", env_txt)
        self.assertIn("HOUNDARR_LOG_RETENTION_DAYS=90\n", env_txt)
        self.assertIn("TZ=America/New_York\n", env_txt)
        self.assertIn("--host 127.0.0.2 --port 9452", self.unit_file.read_text(encoding="utf-8"))
        self.assertIn("http://127.0.0.2:9452/api/health", (self.root / "readiness.log").read_text(encoding="utf-8"))
        self.assertEqual((self.data_dir / "houndarr.db").read_bytes(), orig_db)
        self.assertEqual((self.data_dir / "houndarr.masterkey").read_bytes(), orig_key)

        # 3. Update WITH explicit different AF_APP_PORT=9652 -> must apply 9652!
        self.reset_logs()
        res3 = self.run_script("install", repo_override=self.prebuilt_repo, AF_PACKAGE_ACTION="update", AF_APP_PORT="9652")
        self.assertEqual(res3.returncode, 0, res3.stdout + res3.stderr)
        self.assertIn("HOUNDARR_PORT=9652\n", self.env_file.read_text(encoding="utf-8"))
        self.assertIn("--host 127.0.0.2 --port 9652", self.unit_file.read_text(encoding="utf-8"))
        self.assertIn("http://127.0.0.2:9652/api/health", (self.root / "readiness.log").read_text(encoding="utf-8"))

    def test_https_gateway_enables_secure_cookies_and_preserves_override(self):
        # When AETHERFLOW_ENV_FILE provides AETHERFLOW_BASE_DOMAIN, HOUNDARR_SECURE_COOKIES defaults to true!
        af_env = self.root / "etc/aetherflow/aetherflow.env"
        af_env.parent.mkdir(parents=True, exist_ok=True)
        af_env.write_text("AETHERFLOW_BASE_DOMAIN=media.example.com\n", encoding="utf-8")

        res1 = self.run_script("install", repo_override=self.prebuilt_repo, AETHERFLOW_ENV_FILE=str(af_env))
        self.assertEqual(res1.returncode, 0, res1.stdout + res1.stderr)
        self.assertIn("HOUNDARR_SECURE_COOKIES=true\n", self.env_file.read_text(encoding="utf-8"))

        # Operator override to false is preserved across updates
        updated = self.env_file.read_text(encoding="utf-8").replace(
            "HOUNDARR_SECURE_COOKIES=true", "HOUNDARR_SECURE_COOKIES=false"
        )
        self.env_file.write_text(updated, encoding="utf-8")
        res2 = self.run_script("install", repo_override=self.prebuilt_repo, AF_PACKAGE_ACTION="update", AETHERFLOW_ENV_FILE=str(af_env))
        self.assertEqual(res2.returncode, 0, res2.stdout + res2.stderr)
        self.assertIn("HOUNDARR_SECURE_COOKIES=false\n", self.env_file.read_text(encoding="utf-8"))

    def test_downgrade_blocked_before_build_unless_explicitly_allowed(self):
        res1 = self.run_script("install", repo_override=self.prebuilt_repo, AF_TARGET_VERSION="1.14.0")
        self.assertEqual(res1.returncode, 0, res1.stdout + res1.stderr)
        self.reset_logs()

        res_blocked = self.run_script(
            "install",
            repo_override=self.prebuilt_repo,
            AF_PACKAGE_ACTION="update",
            AF_TARGET_VERSION="1.13.0",
        )
        self.assertNotEqual(res_blocked.returncode, 0)
        cmds = self.read_commands()
        self.assertFalse(any(c[0] == "systemctl" and len(c) > 1 and c[1] == "stop" for c in cmds))
        self.assertFalse(any(c[0] == "pip" for c in cmds))
        self.assertEqual(self.version_file.read_text(encoding="utf-8"), "1.14.0\n")

        res_allowed = self.run_script(
            "install",
            repo_override=self.prebuilt_repo,
            AF_PACKAGE_ACTION="reinstall",
            AF_TARGET_VERSION="1.13.0",
            AF_ALLOW_DOWNGRADE="1",
        )
        self.assertEqual(res_allowed.returncode, 0, res_allowed.stdout + res_allowed.stderr)
        self.assertEqual(self.version_file.read_text(encoding="utf-8"), "1.13.0\n")

    def test_integrity_and_pip_check_failures_fail_closed(self):
        # 1. Git HEAD mismatch
        res_git = self.run_script("install", test_state={"TEST_GIT_FAULT": "head_mismatch"})
        self.assertNotEqual(res_git.returncode, 0)
        self.assertFalse(self.lock_file.exists())

        # 2. VERSION file mismatch vs release tag
        bad_ver_repo, _ = self._make_houndarr_repo(
            [{"id": "bad", "version": "1.14.0", "tag": "v1.14.0", "version_file": "9.9.9\n"}],
            repo_name="houndarr-bad-ver",
        )
        res_ver = self.run_script("install", repo_override=bad_ver_repo)
        self.assertNotEqual(res_ver.returncode, 0)
        self.assertIn("does not match release tag", res_ver.stdout + res_ver.stderr)

        # 3. Missing SHA-256 hashes in uv.lock
        nohash_repo, _ = self._make_houndarr_repo(
            [{"id": "nohash", "version": "1.14.0", "tag": "v1.14.0", "uv_lock": make_uv_lock(include_hash=False)}],
            repo_name="houndarr-nohash",
        )
        res_nohash = self.run_script("install", repo_override=nohash_repo)
        self.assertNotEqual(res_nohash.returncode, 0)
        self.assertIn("no valid sha256", res_nohash.stdout + res_nohash.stderr)

        # 4. Private Node.js 24 SHASUMS256 mismatch
        res_node = self.run_script("install", test_state={"TEST_BAD_NODE_SHA256": "0" * 64})
        self.assertNotEqual(res_node.returncode, 0)
        self.assertIn("digest mismatch", res_node.stdout + res_node.stderr)

        # 5. pip --require-hashes mismatch
        res_pip = self.run_script("install", test_state={"TEST_FAIL_PIP": "1"})
        self.assertNotEqual(res_pip.returncode, 0)
        self.assertFalse(self.lock_file.exists())

        # 6. pip --isolated check failure
        res_check = self.run_script("install", test_state={"TEST_FAIL_PIP_CHECK": "1"})
        self.assertNotEqual(res_check.returncode, 0)
        self.assertIn("pip --isolated check", res_check.stdout + res_check.stderr)
        self.assertFalse(self.lock_file.exists())

    def test_disk_space_preflight_blocks_insufficient_space(self):
        flag = self.root / "mock-low-disk"
        flag.write_text("1", encoding="utf-8")
        try:
            res = self.run_script("install")
            self.assertNotEqual(res.returncode, 0)
            self.assertIn("Insufficient disk space", res.stdout + res.stderr)
            self.assertFalse(any(c[0] == "apt-get" for c in self.read_commands()))
            self.assertFalse(self.lock_file.exists())
        finally:
            flag.unlink(missing_ok=True)

    def test_readiness_failure_rolls_back_fresh_install_and_update(self):
        # 1. Fresh install failing readiness -> clean rollback, no lock, no residuals
        self.http_server.health_ok = False
        res_fresh = self.run_script("install")
        self.assertNotEqual(res_fresh.returncode, 0)
        self.assertFalse(self.lock_file.exists())
        self.assertFalse(self.app_dir.exists())
        self.assertFalse(self.unit_file.exists())
        self.assertFalse(self.env_file.exists())
        self.assertFalse(list((self.root / "opt").glob("houndarr.af-backup.*")))

        # 2. Update from 1.13.0 -> 1.14.0 failing readiness -> restores 1.13.0, env, DB, unit, and restarts service
        self.http_server.health_ok = True
        res_ok = self.run_script("install", AF_TARGET_VERSION="1.13.0", AF_APP_PORT="8452")
        self.assertEqual(res_ok.returncode, 0, res_ok.stdout + res_ok.stderr)
        prev_db = (self.data_dir / "houndarr.db").read_bytes()
        prev_key = (self.data_dir / "houndarr.masterkey").read_bytes()
        prev_env = self.env_file.read_text(encoding="utf-8")
        prev_unit = self.unit_file.read_text(encoding="utf-8")

        self.http_server.health_ok = False
        res_upd = self.run_script("install", AF_PACKAGE_ACTION="update", AF_APP_PORT="9999")
        self.assertNotEqual(res_upd.returncode, 0)
        self.assertEqual(self.version_file.read_text(encoding="utf-8"), "1.13.0\n")
        self.assertEqual(self.env_file.read_text(encoding="utf-8"), prev_env)
        self.assertEqual(self.unit_file.read_text(encoding="utf-8"), prev_unit)
        self.assertEqual((self.data_dir / "houndarr.db").read_bytes(), prev_db)
        self.assertEqual((self.data_dir / "houndarr.masterkey").read_bytes(), prev_key)
        self.assertTrue((self.root / "svc-af-houndarr.running").exists())

    def test_remover_flock_and_installer_closes_fd9_before_write_lock(self):
        # 1. Verify installer keeps the package flock HELD during write_lock (using `write_lock ... 9>&-`
        #    so bash retains a CLOEXEC copy through write_lock + backup pruning) while the detached
        #    af-certbot-sync helper inherits NEITHER fd 9 NOR any fd pointing to the lock file!
        probe_out = self.root / "fd9-probe.txt"
        write_lock_probe = self.root / "write-lock-held.txt"
        lock_file = self.root / "run/aetherflow/locks/aetherflow-houndarr.lock"

        # Instrument the disposable staged copy of write_lock to check whether the lock is still held
        # synchronously while write_lock executes (before installer exits).
        locks_sh = self.root / "opt/AetherFlow/packages/lib/apache_dns_locks.sh"
        orig_locks_sh = locks_sh.read_text(encoding="utf-8")
        probe_snippet = (
            'write_lock() {\n'
            f'    "{REAL_PYTHON3}" -c \'import fcntl, sys; '
            'f = open(sys.argv[1], "a+"); '
            'held = False\n'
            'try:\n'
            '    fcntl.flock(f.fileno(), fcntl.LOCK_EX | fcntl.LOCK_NB)\n'
            'except BlockingIOError:\n'
            '    held = True\n'
            'finally:\n'
            '    f.close()\n'
            'open(sys.argv[2], "w").write("HELD" if held else "RELEASED")\' '
            f'"{lock_file}" "{write_lock_probe}"\n'
        )
        self.assertIn("write_lock() {\n", orig_locks_sh)
        locks_sh.write_text(orig_locks_sh.replace("write_lock() {\n", probe_snippet, 1), encoding="utf-8")

        helper = self.root / "mock-certbot-sync"
        helper.write_text(
            f"#!{REAL_PYTHON3}\n"
            "import os, pathlib, time\n"
            f"out = pathlib.Path({str(probe_out)!r})\n"
            "fd9 = os.path.exists('/proc/self/fd/9')\n"
            "lock_fds = []\n"
            "for name in os.listdir('/proc/self/fd'):\n"
            "    if not name.isdigit():\n"
            "        continue\n"
            "    try:\n"
            "        target = os.readlink(f'/proc/self/fd/{name}')\n"
            "    except OSError:\n"
            "        continue\n"
            "    if 'aetherflow-houndarr.lock' in target:\n"
            "        lock_fds.append(int(name))\n"
            "out.write_text(f'fd9={fd9};lock_fds={lock_fds}\\n', encoding='utf-8')\n"
            "time.sleep(0.3)\n",
            encoding="utf-8",
        )
        helper.chmod(0o755)

        try:
            res = self.run_script("install", repo_override=self.prebuilt_repo, AF_CERTBOT_SYNC_BIN=str(helper))
            self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        finally:
            locks_sh.write_text(orig_locks_sh, encoding="utf-8")

        # Installer kept the flock HELD while write_lock executed!
        self.assertEqual(write_lock_probe.read_text(encoding="utf-8").strip(), "HELD")

        # Wait briefly for detached helper to finish writing its FD probe
        for _ in range(50):
            if probe_out.exists() and probe_out.read_text(encoding="utf-8").strip():
                break
            import time
            time.sleep(0.05)
        self.assertTrue(probe_out.exists(), "Detached certbot helper did not run")
        self.assertEqual(probe_out.read_text(encoding="utf-8").strip(), "fd9=False;lock_fds=[]")

        # Even while detached helper is still sleeping briefly, flock is immediately acquirable!
        with lock_file.open("a+") as lfh:
            fcntl.flock(lfh.fileno(), fcntl.LOCK_EX | fcntl.LOCK_NB)
            try:
                # 2. Hold /run/aetherflow/locks/aetherflow-houndarr.lock and verify removepackage-houndarr refuses to run!
                res_busy = self.run_script("remove", DELETE_DATA="false")
                self.assertNotEqual(res_busy.returncode, 0)
                self.assertIn("Another Houndarr operation is running", res_busy.stdout + res_busy.stderr)
                self.assertTrue(self.app_dir.exists())
            finally:
                fcntl.flock(lfh.fileno(), fcntl.LOCK_UN)

    def test_retained_uninstall_reinstall_and_explicit_delete_data_purge(self):
        res1 = self.run_script("install", repo_override=self.prebuilt_repo, AF_TARGET_VERSION="1.13.0")
        self.assertEqual(res1.returncode, 0, res1.stdout + res1.stderr)
        saved_db = (self.data_dir / "houndarr.db").read_bytes()
        saved_key = (self.data_dir / "houndarr.masterkey").read_bytes()

        res2 = self.run_script("install", repo_override=self.prebuilt_repo, AF_PACKAGE_ACTION="update")
        self.assertEqual(res2.returncode, 0, res2.stdout + res2.stderr)
        self.assertTrue(list((self.root / "opt").glob("houndarr.af-backup.*")))
        (self.root / "var/backups/aetherflow-houndarr.manual").mkdir()
        saved_env = self.env_file.read_text(encoding="utf-8")

        # 1. Retained uninstall (DELETE_DATA=false)
        self.reset_logs()
        res_rm = self.run_script("remove", DELETE_DATA="false")
        self.assertEqual(res_rm.returncode, 0, res_rm.stdout + res_rm.stderr)
        self.assertIn("[PROGRESS:100]", res_rm.stdout)
        self.assertFalse(self.app_dir.exists())
        self.assertFalse(self.unit_file.exists())
        self.assertFalse(self.lock_file.exists())
        self.assertTrue(self.retained_file.is_file())
        self.assertEqual((self.data_dir / "houndarr.db").read_bytes(), saved_db)
        self.assertEqual((self.data_dir / "houndarr.masterkey").read_bytes(), saved_key)
        self.assertEqual(self.env_file.read_text(encoding="utf-8"), saved_env)
        self.assertTrue(list((self.root / "opt").glob("houndarr.af-backup.*")))
        self.assertFalse((self.root / "purged-accounts.log").exists())

        # 2. Reinstall after retained uninstall preserves data & clears .retained
        res_re = self.run_script("install", repo_override=self.prebuilt_repo)
        self.assertEqual(res_re.returncode, 0, res_re.stdout + res_re.stderr)
        self.assertTrue(self.lock_file.is_file())
        self.assertFalse(self.retained_file.exists())
        self.assertEqual((self.data_dir / "houndarr.db").read_bytes(), saved_db)

        # 3. Explicit DELETE_DATA=true purges data, config, backups, and system account
        self.reset_logs()
        res_purge = self.run_script("remove", DELETE_DATA="true")
        self.assertEqual(res_purge.returncode, 0, res_purge.stdout + res_purge.stderr)
        self.assertIn("[PROGRESS:100]", res_purge.stdout)
        self.assertFalse(self.app_dir.exists())
        self.assertFalse(self.unit_file.exists())
        self.assertFalse(self.data_dir.exists())
        self.assertFalse(self.config_dir.exists())
        self.assertFalse(self.lock_file.exists())
        self.assertFalse(self.retained_file.exists())
        self.assertFalse(list((self.root / "opt").glob("houndarr.af-backup.*")))
        self.assertFalse(list((self.root / "var/backups").glob("aetherflow-houndarr*")))
        purged = (self.root / "purged-accounts.log").read_text(encoding="utf-8")
        self.assertIn("userdel houndarr", purged)
        self.assertIn("groupdel houndarr", purged)

    def test_invalid_inputs_rejected_before_mutation(self):
        for bad_port in ("80", "65536", "8452;id", "abc"):
            with self.subTest(port=bad_port):
                self.reset_logs()
                res = self.run_script("install", AF_APP_PORT=bad_port)
                self.assertNotEqual(res.returncode, 0)
                self.assertIn("AF_APP_PORT", res.stdout + res.stderr)
                self.assertEqual(self.read_commands(), [])

        for bad_bind in ("127.0.0.1;rm -rf /", "-foo", "--port=1234", "-127.0.0.1"):
            with self.subTest(bind=bad_bind):
                self.reset_logs()
                res_bind = self.run_script("install", AF_BIND_ADDRESS=bad_bind)
                self.assertNotEqual(res_bind.returncode, 0)
                self.assertIn("AF_BIND_ADDRESS", res_bind.stdout + res_bind.stderr)
                self.assertEqual(self.read_commands(), [])

        self.reset_logs()
        res_act = self.run_script("install", AF_PACKAGE_ACTION="explode")
        self.assertNotEqual(res_act.returncode, 0)
        self.assertIn("Unsupported AF_PACKAGE_ACTION", res_act.stdout + res_act.stderr)
        self.assertEqual(self.read_commands(), [])

        self.reset_logs()
        res_att = self.run_script("install", AF_READINESS_ATTEMPTS="0")
        self.assertNotEqual(res_att.returncode, 0)
        self.assertIn("AF_READINESS_ATTEMPTS", res_att.stdout + res_att.stderr)
        self.assertEqual(self.read_commands(), [])

    def test_update_unseeded_db_from_open_setup_or_factory_reset(self):
        # MAJ 1: Open-setup install -> unseeded DB (e.g. after first boot or factory reset)
        (self.root / "var/lib/aetherflow/.master.creds").unlink(missing_ok=True)
        res_open = self.run_script(
            "install",
            repo_override=self.prebuilt_repo,
            AF_TARGET_VERSION="1.13.0",
            MASTER_USER=None,
            MASTER_PASS=None,
            AF_HOUNDARR_ALLOW_OPEN_SETUP="1",
        )
        self.assertEqual(res_open.returncode, 0, res_open.stdout + res_open.stderr)

        # Simulate Houndarr creating DB + masterkey with NO password_hash (open-setup or factory reset).
        (self.data_dir / "houndarr.masterkey").write_bytes(b"mock-fernet-master-key-32-bytes-seed==")
        conn = sqlite3.connect(str(self.data_dir / "houndarr.db"))
        try:
            conn.execute("CREATE TABLE IF NOT EXISTS settings (key TEXT PRIMARY KEY, value TEXT NOT NULL)")
            conn.execute("INSERT OR REPLACE INTO settings (key, value) VALUES ('schema_version', '14')")
            conn.commit()
        finally:
            conn.close()

        # 1. Update WITHOUT credentials AND WITHOUT opt-in -> MUST fail cleanly in PREFLIGHT (before stopping service)!
        self.reset_logs()
        (self.root / "var/lib/aetherflow/.master.creds").unlink(missing_ok=True)
        res_refused = self.run_script(
            "install",
            repo_override=self.prebuilt_repo,
            AF_PACKAGE_ACTION="update",
            MASTER_USER=None,
            MASTER_PASS=None,
        )
        self.assertNotEqual(res_refused.returncode, 0)
        self.assertIn("uninitialized admin account", res_refused.stdout + res_refused.stderr)
        self.assertEqual(self.read_commands(), [])
        self.assertTrue((self.root / "svc-af-houndarr.running").exists())
        self.assertEqual(self.version_file.read_text(encoding="utf-8"), "1.13.0\n")

        # 2. Update WITHOUT credentials WITH AF_HOUNDARR_ALLOW_OPEN_SETUP=1 -> passes regardless of FRESH_DATA=false!
        self.reset_logs()
        (self.root / "var/lib/aetherflow/.master.creds").unlink(missing_ok=True)
        res_opt_in = self.run_script(
            "install",
            repo_override=self.prebuilt_repo,
            AF_PACKAGE_ACTION="update",
            MASTER_USER=None,
            MASTER_PASS=None,
            AF_HOUNDARR_ALLOW_OPEN_SETUP="1",
        )
        self.assertEqual(res_opt_in.returncode, 0, res_opt_in.stdout + res_opt_in.stderr)
        self.assertIn("AF_HOUNDARR_ALLOW_OPEN_SETUP=1", res_opt_in.stdout + res_opt_in.stderr)
        self.assertEqual(self.version_file.read_text(encoding="utf-8"), "1.14.0\n")
        self.assertNotIn("password_hash", self.read_seeded_settings())

        # 3. Update WITH valid credentials (even with AF_KEEP_EXISTING_SECRETS=1 since first-time seeding != rotation)
        #    -> seeds admin offline as houndarr user and passes /setup -> /login verification!
        self.reset_logs()
        secret_pw = "FirstSeedOnUpdate!2026"
        res_seed = self.run_script(
            "install",
            repo_override=self.prebuilt_repo,
            AF_PACKAGE_ACTION="update",
            AF_KEEP_EXISTING_SECRETS="1",
            MASTER_USER="admin",
            MASTER_PASS=secret_pw,
        )
        self.assertEqual(res_seed.returncode, 0, res_seed.stdout + res_seed.stderr)
        seeded = self.read_seeded_settings()
        self.assertEqual(seeded.get("username"), "admin")
        self.assertTrue(seeded.get("password_hash", "").startswith("mock-bcrypt$"))
        install_log = (self.root / "var/log/aetherflow/install-houndarr.log").read_text(encoding="utf-8")
        self.assertNotIn(secret_pw, res_seed.stdout + res_seed.stderr + install_log)

    def test_proxy_auth_hardening_and_caller_override_persistence(self):
        # MAJ 2: Refuse proxy mode without AF_HOUNDARR_ALLOW_PROXY_AUTH=1
        self.reset_logs()
        res_no_opt = self.run_script(
            "install",
            repo_override=self.prebuilt_repo,
            HOUNDARR_AUTH_MODE="proxy",
            HOUNDARR_AUTH_PROXY_HEADER="Remote-User",
        )
        self.assertNotEqual(res_no_opt.returncode, 0)
        self.assertIn("AF_HOUNDARR_ALLOW_PROXY_AUTH=1", res_no_opt.stdout + res_no_opt.stderr)
        self.assertEqual(self.read_commands(), [])

        # MAJ 2: Require HOUNDARR_AUTH_PROXY_HEADER up front
        self.reset_logs()
        res_no_hdr = self.run_script(
            "install",
            repo_override=self.prebuilt_repo,
            HOUNDARR_AUTH_MODE="proxy",
            AF_HOUNDARR_ALLOW_PROXY_AUTH="1",
        )
        self.assertNotEqual(res_no_hdr.returncode, 0)
        self.assertIn("HOUNDARR_AUTH_PROXY_HEADER is required", res_no_hdr.stdout + res_no_hdr.stderr)
        self.assertEqual(self.read_commands(), [])

        # MAJ 2: Reject newline injection / invalid header syntax
        for bad_hdr in ("Remote-User\nHOUNDARR_DEV=true", "Remote User", "A" * 65, "X_Under_Score"):
            with self.subTest(bad_header=bad_hdr):
                self.reset_logs()
                res_bad = self.run_script(
                    "install",
                    repo_override=self.prebuilt_repo,
                    HOUNDARR_AUTH_MODE="proxy",
                    AF_HOUNDARR_ALLOW_PROXY_AUTH="1",
                    HOUNDARR_AUTH_PROXY_HEADER=bad_hdr,
                )
                self.assertNotEqual(res_bad.returncode, 0)
                self.assertIn("Invalid HOUNDARR_AUTH_PROXY_HEADER", res_bad.stdout + res_bad.stderr)
                self.assertEqual(self.read_commands(), [])

        # MAJ 2: Reject headers not stripped by the AetherFlow gateway
        for unstripped in ("X-Custom-User", "X-Webauth-User", "X-Auth-Request-User"):
            with self.subTest(unstripped_header=unstripped):
                self.reset_logs()
                res_unstripped = self.run_script(
                    "install",
                    repo_override=self.prebuilt_repo,
                    HOUNDARR_AUTH_MODE="proxy",
                    AF_HOUNDARR_ALLOW_PROXY_AUTH="1",
                    HOUNDARR_AUTH_PROXY_HEADER=unstripped,
                )
                self.assertNotEqual(res_unstripped.returncode, 0)
                self.assertIn("Unsupported HOUNDARR_AUTH_PROXY_HEADER", res_unstripped.stdout + res_unstripped.stderr)
                self.assertEqual(self.read_commands(), [])

        # MAJ 2: Allowed header + opt-in succeeds with prominent local-trust warning
        self.http_server.setup_get_status_override = 302
        self.http_server.setup_redirect_location_override = "/"
        self.reset_logs()
        res_ok = self.run_script(
            "install",
            repo_override=self.prebuilt_repo,
            MASTER_USER=None,
            MASTER_PASS=None,
            HOUNDARR_AUTH_MODE="proxy",
            AF_HOUNDARR_ALLOW_PROXY_AUTH="1",
            HOUNDARR_AUTH_PROXY_HEADER="X-Forwarded-User",
        )
        self.assertEqual(res_ok.returncode, 0, res_ok.stdout + res_ok.stderr)
        self.assertIn("EVERY local process", res_ok.stdout + res_ok.stderr)
        self.assertIn("HOUNDARR_AUTH_MODE=proxy\n", self.env_file.read_text(encoding="utf-8"))
        self.assertIn("HOUNDARR_AUTH_PROXY_HEADER=X-Forwarded-User\n", self.env_file.read_text(encoding="utf-8"))

        # MAJ 2: Existing proxy env file WITHOUT AF_HOUNDARR_ALLOW_PROXY_AUTH=1 -> refused in preflight!
        self.reset_logs()
        res_upd_refused = self.run_script(
            "install",
            repo_override=self.prebuilt_repo,
            AF_PACKAGE_ACTION="update",
        )
        self.assertNotEqual(res_upd_refused.returncode, 0)
        self.assertIn("AF_HOUNDARR_ALLOW_PROXY_AUTH=1", res_upd_refused.stdout + res_upd_refused.stderr)
        self.assertEqual(self.read_commands(), [])

        # MIN 3: Explicit HOUNDARR_AUTH_PROXY_HEADER on update overwrites stored value in houndarr.env
        self.reset_logs()
        res_hdr_upd = self.run_script(
            "install",
            repo_override=self.prebuilt_repo,
            AF_PACKAGE_ACTION="update",
            AF_HOUNDARR_ALLOW_PROXY_AUTH="1",
            HOUNDARR_AUTH_PROXY_HEADER="X-Aetherflow-User",
        )
        self.assertEqual(res_hdr_upd.returncode, 0, res_hdr_upd.stdout + res_hdr_upd.stderr)
        env_after_hdr = self.env_file.read_text(encoding="utf-8")
        self.assertIn("HOUNDARR_AUTH_PROXY_HEADER=X-Aetherflow-User\n", env_after_hdr)
        self.assertNotIn("HOUNDARR_AUTH_PROXY_HEADER=X-Forwarded-User", env_after_hdr)

        # MIN 3: Switching HOUNDARR_AUTH_MODE from proxy -> builtin overwrites stored mode and seeds admin
        self.http_server.setup_get_status_override = None
        self.http_server.setup_redirect_location_override = None
        self.reset_logs()
        res_to_builtin = self.run_script(
            "install",
            repo_override=self.prebuilt_repo,
            AF_PACKAGE_ACTION="update",
            HOUNDARR_AUTH_MODE="builtin",
        )
        self.assertEqual(res_to_builtin.returncode, 0, res_to_builtin.stdout + res_to_builtin.stderr)
        env_builtin = self.env_file.read_text(encoding="utf-8")
        self.assertIn("HOUNDARR_AUTH_MODE=builtin\n", env_builtin)
        self.assertNotIn("HOUNDARR_AUTH_MODE=proxy", env_builtin)
        self.assertEqual(self.read_seeded_settings().get("username"), "afadmin")

        # MIN 3: Switching HOUNDARR_AUTH_MODE from builtin -> proxy overwrites stored mode and header
        self.http_server.setup_get_status_override = 302
        self.http_server.setup_redirect_location_override = "/"
        self.reset_logs()
        res_to_proxy = self.run_script(
            "install",
            repo_override=self.prebuilt_repo,
            AF_PACKAGE_ACTION="update",
            HOUNDARR_AUTH_MODE="proxy",
            AF_HOUNDARR_ALLOW_PROXY_AUTH="1",
            HOUNDARR_AUTH_PROXY_HEADER="Remote-User",
        )
        self.http_server.setup_get_status_override = None
        self.http_server.setup_redirect_location_override = None
        self.assertEqual(res_to_proxy.returncode, 0, res_to_proxy.stdout + res_to_proxy.stderr)
        env_proxy = self.env_file.read_text(encoding="utf-8")
        self.assertIn("HOUNDARR_AUTH_MODE=proxy\n", env_proxy)
        self.assertIn("HOUNDARR_AUTH_PROXY_HEADER=Remote-User\n", env_proxy)
        self.assertNotIn("HOUNDARR_AUTH_MODE=builtin", env_proxy)

    def test_password_rotation_gating_and_offline_session_invalidation(self):
        # MIN 4: Initial install
        res1 = self.run_script("install", repo_override=self.prebuilt_repo, MASTER_PASS="InitialPass!2026")
        self.assertEqual(res1.returncode, 0, res1.stdout + res1.stderr)
        orig_settings = self.read_seeded_settings()
        orig_hash = orig_settings["password_hash"]
        conn = sqlite3.connect(str(self.data_dir / "houndarr.db"))
        try:
            conn.execute("INSERT OR REPLACE INTO settings (key, value) VALUES ('session_secret', 'old-session-secret')")
            conn.commit()
        finally:
            conn.close()

        # 1. Normal update with different MASTER_PASS (no rotation flag, no AF_CONFIG_PASS) -> preserves hash & session_secret
        res2 = self.run_script(
            "install",
            repo_override=self.prebuilt_repo,
            AF_PACKAGE_ACTION="update",
            MASTER_PASS="IgnoredMasterPass!2026",
        )
        self.assertEqual(res2.returncode, 0, res2.stdout + res2.stderr)
        after_normal = self.read_seeded_settings()
        self.assertEqual(after_normal["password_hash"], orig_hash)
        self.assertEqual(after_normal["session_secret"], "old-session-secret")

        # 2. AF_KEEP_EXISTING_SECRETS=1 blocks rotation even if AF_FORCE_PASSWORD_ROTATION=1 and AF_CONFIG_PASS set
        res3 = self.run_script(
            "install",
            repo_override=self.prebuilt_repo,
            AF_PACKAGE_ACTION="update",
            AF_KEEP_EXISTING_SECRETS="1",
            AF_FORCE_PASSWORD_ROTATION="1",
            AF_CONFIG_PASS="BlockedRotatePass!2026",
        )
        self.assertEqual(res3.returncode, 0, res3.stdout + res3.stderr)
        after_kept = self.read_seeded_settings()
        self.assertEqual(after_kept["password_hash"], orig_hash)
        self.assertEqual(after_kept["session_secret"], "old-session-secret")

        # 3. Invalid rotation password fails in preflight before stopping service
        self.reset_logs()
        res_bad_rot = self.run_script(
            "install",
            repo_override=self.prebuilt_repo,
            AF_PACKAGE_ACTION="update",
            AF_FORCE_PASSWORD_ROTATION="1",
            MASTER_PASS="short",
        )
        self.assertNotEqual(res_bad_rot.returncode, 0)
        self.assertIn("password rotation", res_bad_rot.stdout + res_bad_rot.stderr)
        self.assertEqual(self.read_commands(), [])

        # 4. Explicit AF_CONFIG_PASS with AF_KEEP_EXISTING_SECRETS unset -> rotates password_hash & session_secret offline!
        self.reset_logs()
        rotated_pw = "RotatedConfigPass!2026"
        res_rot1 = self.run_script(
            "install",
            repo_override=self.prebuilt_repo,
            AF_PACKAGE_ACTION="update",
            AF_CONFIG_PASS=rotated_pw,
        )
        self.assertEqual(res_rot1.returncode, 0, res_rot1.stdout + res_rot1.stderr)
        after_rot1 = self.read_seeded_settings()
        expected_hash1 = "mock-bcrypt$" + hashlib.sha256(rotated_pw.encode("utf-8")).hexdigest()
        self.assertEqual(after_rot1["password_hash"], expected_hash1)
        self.assertEqual(after_rot1["username"], "afadmin")
        self.assertNotEqual(after_rot1["session_secret"], "old-session-secret")
        self.assertRegex(after_rot1["session_secret"], r"^[0-9a-f]{64}$")
        # Secret never leaked to stdout, stderr, command/runuser logs, or install-houndarr.log
        leak_surface = (
            res_rot1.stdout
            + res_rot1.stderr
            + (self.root / "commands.jsonl").read_text(encoding="utf-8")
            + (self.root / "runuser.jsonl").read_text(encoding="utf-8")
            + (self.root / "var/log/aetherflow/install-houndarr.log").read_text(encoding="utf-8")
        )
        self.assertNotIn(rotated_pw, leak_surface)

        # 5. AF_FORCE_PASSWORD_ROTATION=1 with MASTER_PASS -> rotates password_hash & session_secret again!
        prev_secret = after_rot1["session_secret"]
        forced_pw = "ForcedMasterRotate!2026"
        res_rot2 = self.run_script(
            "install",
            repo_override=self.prebuilt_repo,
            AF_PACKAGE_ACTION="update",
            AF_FORCE_PASSWORD_ROTATION="1",
            MASTER_PASS=forced_pw,
        )
        self.assertEqual(res_rot2.returncode, 0, res_rot2.stdout + res_rot2.stderr)
        after_rot2 = self.read_seeded_settings()
        expected_hash2 = "mock-bcrypt$" + hashlib.sha256(forced_pw.encode("utf-8")).hexdigest()
        self.assertEqual(after_rot2["password_hash"], expected_hash2)
        self.assertNotEqual(after_rot2["session_secret"], prev_secret)
        self.assertNotIn(
            forced_pw,
            res_rot2.stdout
            + res_rot2.stderr
            + (self.root / "var/log/aetherflow/install-houndarr.log").read_text(encoding="utf-8"),
        )

    def test_setup_guard_rejects_404_wrong_redirect_and_honours_url_base(self):
        # MIN 5: 404 on /setup must FAIL and roll back
        self.http_server.setup_get_status_override = 404
        res_404 = self.run_script("install", repo_override=self.prebuilt_repo)
        self.http_server.setup_get_status_override = None
        self.assertNotEqual(res_404.returncode, 0)
        self.assertIn("HTTP 404", res_404.stdout + res_404.stderr)
        self.assertFalse(self.lock_file.exists())

        # MIN 5: 302 to wrong location (/) in builtin mode must FAIL and roll back
        self.http_server.setup_get_status_override = 302
        self.http_server.setup_redirect_location_override = "/"
        res_bad_loc = self.run_script("install", repo_override=self.prebuilt_repo)
        self.http_server.setup_get_status_override = None
        self.http_server.setup_redirect_location_override = None
        self.assertNotEqual(res_bad_loc.returncode, 0)
        self.assertIn("/login", res_bad_loc.stdout + res_bad_loc.stderr)
        self.assertFalse(self.lock_file.exists())

        # MIN 5: 302 to external origin must FAIL and roll back
        self.http_server.setup_get_status_override = 302
        self.http_server.setup_redirect_location_override = "https://evil.example/login"
        res_ext = self.run_script("install", repo_override=self.prebuilt_repo)
        self.http_server.setup_get_status_override = None
        self.http_server.setup_redirect_location_override = None
        self.assertNotEqual(res_ext.returncode, 0)
        self.assertIn("external location", res_ext.stdout + res_ext.stderr)
        self.assertFalse(self.lock_file.exists())

        # MIN 5: HOUNDARR_URL_BASE=/houndarr honoured on update: requires /houndarr/login and probes /houndarr/setup
        res_init = self.run_script("install", repo_override=self.prebuilt_repo)
        self.assertEqual(res_init.returncode, 0, res_init.stdout + res_init.stderr)
        with self.env_file.open("a", encoding="utf-8") as fh:
            fh.write("HOUNDARR_URL_BASE=/houndarr\n")

        # Wrong redirect (/login without /houndarr prefix) fails and rolls back
        self.http_server.url_base = "/houndarr"
        self.http_server.setup_get_status_override = 302
        self.http_server.setup_redirect_location_override = "/login"
        res_wrong_base = self.run_script("install", repo_override=self.prebuilt_repo, AF_PACKAGE_ACTION="update")
        self.assertNotEqual(res_wrong_base.returncode, 0)
        self.assertIn("/houndarr/login", res_wrong_base.stdout + res_wrong_base.stderr)

        # Correct redirect (/houndarr/login) passes!
        self.http_server.setup_get_status_override = None
        self.http_server.setup_redirect_location_override = None
        self.reset_logs()
        res_ok_base = self.run_script("install", repo_override=self.prebuilt_repo, AF_PACKAGE_ACTION="update")
        self.http_server.url_base = ""
        self.assertEqual(res_ok_base.returncode, 0, res_ok_base.stdout + res_ok_base.stderr)
        self.assertTrue(
            any(e["path"] == "/houndarr/setup" for e in self.http_server.events),
            self.http_server.events,
        )

        # MIN 5: Proxy mode rejects 404 and rejects redirect to /login, accepts redirect to /
        self.http_server.setup_get_status_override = 404
        res_proxy_404 = self.run_script(
            "install",
            repo_override=self.prebuilt_repo,
            AF_PACKAGE_ACTION="update",
            HOUNDARR_AUTH_MODE="proxy",
            AF_HOUNDARR_ALLOW_PROXY_AUTH="1",
            HOUNDARR_AUTH_PROXY_HEADER="Remote-User",
        )
        self.http_server.setup_get_status_override = None
        self.assertNotEqual(res_proxy_404.returncode, 0)
        self.assertIn("HTTP 404", res_proxy_404.stdout + res_proxy_404.stderr)

    def test_stale_dirs_swept_after_flock_and_remover_always_cleans_build_user(self):
        # NIT 7 & Finding 9: Stale root-owned .houndarr-build.* and .houndarr-stage.* MUST be swept
        # strictly AFTER acquiring flock, and symlinks must NOT be followed!
        stale_build = self.root / "opt/.houndarr-build.stale1"
        stale_stage = self.root / "opt/.houndarr-stage.stale2"
        stale_build.mkdir(parents=True)
        (stale_build / "leftover.txt").write_text("stale\n", encoding="utf-8")
        stale_stage.mkdir(parents=True)
        (stale_stage / "leftover.txt").write_text("stale\n", encoding="utf-8")
        symlink_target = self.root / "opt/do-not-delete"
        symlink_target.mkdir(parents=True)
        (symlink_target / "precious.txt").write_text("keep\n", encoding="utf-8")
        stale_symlink = self.root / "opt/.houndarr-build.symlink"
        stale_symlink.symlink_to(symlink_target)

        # Hold the package lock first: installer must exit on flock BEFORE sweeping stale dirs!
        run_af_dir = self.root / "run/aetherflow"
        run_af_dir.mkdir(mode=0o750, parents=True, exist_ok=True)
        run_af_dir.chmod(0o750)
        lock_dir = run_af_dir / "locks"
        lock_dir.mkdir(mode=0o700, exist_ok=True)
        lock_dir.chmod(0o700)
        lock_file = lock_dir / "aetherflow-houndarr.lock"
        lock_file.touch(mode=0o600)
        lock_file.chmod(0o600)
        with lock_file.open("a+") as lfh:
            fcntl.flock(lfh.fileno(), fcntl.LOCK_EX | fcntl.LOCK_NB)
            try:
                res_locked = self.run_script("install", repo_override=self.prebuilt_repo)
                self.assertNotEqual(res_locked.returncode, 0)
                self.assertIn("Another Houndarr operation is running", res_locked.stdout + res_locked.stderr)
                self.assertTrue(stale_build.exists(), "Stale build dir was swept BEFORE acquiring flock!")
                self.assertTrue(stale_stage.exists(), "Stale stage dir was swept BEFORE acquiring flock!")
            finally:
                fcntl.flock(lfh.fileno(), fcntl.LOCK_UN)

        res_inst = self.run_script("install", repo_override=self.prebuilt_repo)
        self.assertEqual(res_inst.returncode, 0, res_inst.stdout + res_inst.stderr)
        self.assertFalse(stale_build.exists())
        self.assertFalse(stale_stage.exists())
        self.assertTrue(stale_symlink.is_symlink())
        self.assertTrue((symlink_target / "precious.txt").is_file())

        # MIN 6 & Finding 7/9: Simulate leftover throwaway houndarr-build user and verify remover cleans it
        # even when DELETE_DATA=false, sweeping all 6 roots strictly inside self.root!
        with (self.root / "mock-users.txt").open("a", encoding="utf-8") as fh:
            fh.write("houndarr-build\n")
        with (self.root / "mock-passwd.txt").open("a", encoding="utf-8") as fh:
            fh.write("houndarr-build:x:999:999::/nonexistent:/usr/sbin/nologin\n")

        self.reset_logs()
        res_rm = self.run_script("remove", DELETE_DATA="false")
        self.assertEqual(res_rm.returncode, 0, res_rm.stdout + res_rm.stderr)
        cmds = self.read_commands()
        self.assertTrue(any(c[0] == "pkill" and c[1:4] == ["-KILL", "-U", "999"] for c in cmds))
        self.assertTrue(any(c[0] == "pkill" and c[1:4] == ["-KILL", "-u", "999"] for c in cmds))
        self.assertFalse(any(c[0] == "pkill" and "houndarr-build" in c for c in cmds))
        self.assertTrue(any(c[0] == "crontab" and "houndarr-build" in c for c in cmds))
        find_sweeps = [c for c in cmds if c[0] == "find" and "-xdev" in c and "-uid" in c and "999" in c and "-delete" in c]
        self.assertEqual(len(find_sweeps), 6, find_sweeps)
        swept_paths = {c[2] for c in find_sweeps}
        self.assertEqual(
            swept_paths,
            {str(self.root / rel) for rel in ("tmp", "var/tmp", "dev/shm", "run/lock", "dev/mqueue", "var/crash")},
        )
        purged = (self.root / "purged-accounts.log").read_text(encoding="utf-8")
        self.assertIn("userdel houndarr-build", purged)
        self.assertIn("groupdel houndarr-build", purged)
        # Runtime houndarr user and data must still be retained when DELETE_DATA=false!
        self.assertNotIn("userdel houndarr\n", purged)
        self.assertTrue(self.data_dir.is_dir())

    def test_offline_bootstrap_disables_log_retention_purge(self):
        # Finding 1 (MAJOR): offline seed, check, and rotate scripts must pass HOUNDARR_LOG_RETENTION_DAYS=0
        # (and log_retention_days=0) so bootstrap_non_web() never purges operator search history with default 30!
        retention_log = self.root / "var/lib/bootstrap-retention.jsonl"

        # 1. Fresh install (seed_houndarr_admin_offline)
        self.reset_logs()
        res1 = self.run_script("install", repo_override=self.prebuilt_repo)
        self.assertEqual(res1.returncode, 0, res1.stdout + res1.stderr)
        records1 = [json.loads(line) for line in retention_log.read_text(encoding="utf-8").splitlines() if line.strip()]
        self.assertEqual(len(records1), 1, records1)
        self.assertEqual(records1[0]["env"], "0")
        self.assertEqual(records1[0]["override"], 0)
        self.assertEqual(records1[0]["effective"], 0)

        # 2. Update with operator HOUNDARR_LOG_RETENTION_DAYS=365 (check_houndarr_setup_complete_offline)
        with self.env_file.open("a", encoding="utf-8") as fh:
            fh.write("HOUNDARR_LOG_RETENTION_DAYS=365\n")
        self.reset_logs()
        res2 = self.run_script("install", repo_override=self.prebuilt_repo, AF_PACKAGE_ACTION="update")
        self.assertEqual(res2.returncode, 0, res2.stdout + res2.stderr)
        records2 = [json.loads(line) for line in retention_log.read_text(encoding="utf-8").splitlines() if line.strip()]
        self.assertEqual(len(records2), 1, records2)
        self.assertEqual(records2[0]["env"], "0")
        self.assertEqual(records2[0]["override"], 0)
        self.assertEqual(records2[0]["effective"], 0)
        self.assertIn("HOUNDARR_LOG_RETENTION_DAYS=365\n", self.env_file.read_text(encoding="utf-8"))

        # 3. Password rotation update (check_houndarr_setup_complete_offline + rotate_houndarr_password_offline)
        self.reset_logs()
        res3 = self.run_script(
            "install",
            repo_override=self.prebuilt_repo,
            AF_PACKAGE_ACTION="update",
            AF_FORCE_PASSWORD_ROTATION="1",
            MASTER_PASS="NewRetentionSafe!2026",
        )
        self.assertEqual(res3.returncode, 0, res3.stdout + res3.stderr)
        records3 = [json.loads(line) for line in retention_log.read_text(encoding="utf-8").splitlines() if line.strip()]
        self.assertEqual(len(records3), 2, records3)
        for rec in records3:
            self.assertEqual(rec["env"], "0")
            self.assertEqual(rec["override"], 0)
            self.assertEqual(rec["effective"], 0)

    def test_listener_ownership_foreign_refusal_and_lan_and_localhost_binds(self):
        # Finding 2 + LEAD UPDATE:
        # 1. Foreign listener already listening on 127.0.0.1:8452 BEFORE start -> refused before systemctl restart, rolls back!
        self.reset_logs()
        res_pre = self.run_script(
            "install",
            repo_override=self.prebuilt_repo,
            test_state={
                "TEST_FOREIGN_LISTENERS": [
                    {"pid": 9999, "ppid": 1, "comm": "squatter", "uid": 1000, "addr": "127.0.0.1", "port": 8452, "inode": 99991}
                ],
            },
        )
        self.assertNotEqual(res_pre.returncode, 0)
        self.assertIn("foreign process is already listening", res_pre.stdout + res_pre.stderr)
        cmds_pre = self.read_commands()
        self.assertFalse(
            any(c[0] == "systemctl" and len(c) > 1 and c[1] == "restart" for c in cmds_pre),
            f"Must not restart service when foreign listener holds port: {cmds_pre}",
        )
        self.assertFalse(self.lock_file.exists())
        self.assertFalse(self.app_dir.exists())

        # 2. Foreign listener squatting port AFTER start -> af_listener_owned_by_unit fails & rolls back!
        self.reset_logs()
        res_foreign = self.run_script(
            "install",
            repo_override=self.prebuilt_repo,
            test_state={"TEST_LISTENER_FAULT": "foreign_after_start"},
        )
        self.assertNotEqual(res_foreign.returncode, 0)
        self.assertIn("not exclusively owned by active af-houndarr.service", res_foreign.stdout + res_foreign.stderr)
        self.assertFalse(self.lock_file.exists())
        self.assertFalse(self.app_dir.exists())

        # 3. Dual listener (af-houndarr on 127.0.0.1 + foreign on [::1]) -> strict ownership fails & rolls back!
        self.reset_logs()
        res_dual = self.run_script(
            "install",
            repo_override=self.prebuilt_repo,
            test_state={"TEST_LISTENER_FAULT": "dual_listener_after_start"},
        )
        self.assertNotEqual(res_dual.returncode, 0)
        self.assertIn("not exclusively owned by active af-houndarr.service", res_dual.stdout + res_dual.stderr)
        self.assertFalse(self.lock_file.exists())

        # 4. LAN bind (192.168.1.10 -> fake /proc hex 0A01A8C0) passes with 3rd arg to af_listener_owned_by_unit!
        self.reset_logs()
        res_lan = self.run_script(
            "install",
            repo_override=self.prebuilt_repo,
            AF_BIND_ADDRESS="192.168.1.10",
        )
        self.assertEqual(res_lan.returncode, 0, res_lan.stdout + res_lan.stderr)
        self.assertIn("0A01A8C0:2104", (self.proc_root / "net/tcp").read_text(encoding="utf-8"))
        self.assertIn("http://192.168.1.10:8452/api/health", (self.root / "readiness.log").read_text(encoding="utf-8"))
        self.assertTrue(self.lock_file.is_file())

        # 5. AF_BIND_ADDRESS=localhost maps probe host to 127.0.0.1 for curl and /setup (never 'localhost'!)
        self.reset_logs()
        res_localhost = self.run_script(
            "install",
            repo_override=self.prebuilt_repo,
            AF_PACKAGE_ACTION="update",
            AF_BIND_ADDRESS="localhost",
        )
        self.assertEqual(res_localhost.returncode, 0, res_localhost.stdout + res_localhost.stderr)
        readiness_txt = (self.root / "readiness.log").read_text(encoding="utf-8")
        setup_urls_txt = (self.root / "setup-check-urls.log").read_text(encoding="utf-8")
        self.assertIn("http://127.0.0.1:8452/api/health", readiness_txt)
        self.assertNotIn("http://localhost:", readiness_txt)
        self.assertIn("http://127.0.0.1:8452/setup", setup_urls_txt)
        self.assertNotIn("http://localhost:", setup_urls_txt)

    def test_maintenance_guard_fd_not_inherited_by_css_build_or_runuser(self):
        # Finding 3: untrusted CSS build (pnpm) and all runuser calls must close every FD > 2
        # (including AF_MAINTENANCE_GUARD_FD with CLOEXEC cleared) and unset AF_MAINTENANCE_GUARD_FD!
        r_fd, w_fd = os.pipe()
        os.set_inheritable(r_fd, True)
        try:
            # 1. Fresh install with full CSS build + offline seed
            self.reset_logs()
            res1 = self.run_script(
                "install",
                pass_fds=(r_fd,),
                AF_MAINTENANCE_GUARD_FD=str(r_fd),
            )
            self.assertEqual(res1.returncode, 0, res1.stdout + res1.stderr)
            runuser_entries = self.read_runuser_log()
            self.assertTrue(len(runuser_entries) >= 3, runuser_entries)
            for entry in runuser_entries:
                self.assertEqual(entry.get("extra_fds"), [], f"Extra FDs leaked to runuser: {entry}")
                self.assertFalse(entry.get("maint_fd_env"), f"AF_MAINTENANCE_GUARD_FD leaked to runuser: {entry}")
            pnpm_cmds = [c for c in self.read_commands() if c[0] == "pnpm"]
            self.assertEqual(len(pnpm_cmds), 2, pnpm_cmds)
            for pc in pnpm_cmds:
                meta = pc[-1]
                self.assertEqual(meta.get("extra_fds"), [], f"Extra FDs leaked to pnpm: {meta}")
                self.assertFalse(meta.get("maint_fd_env"), f"AF_MAINTENANCE_GUARD_FD leaked to pnpm: {meta}")

            # 2. Update with preflight probe + offline check + offline password rotation
            self.reset_logs()
            res2 = self.run_script(
                "install",
                repo_override=self.prebuilt_repo,
                AF_PACKAGE_ACTION="update",
                AF_FORCE_PASSWORD_ROTATION="1",
                MASTER_PASS="GuardFdClosed!2026",
                pass_fds=(r_fd,),
                AF_MAINTENANCE_GUARD_FD=str(r_fd),
            )
            self.assertEqual(res2.returncode, 0, res2.stdout + res2.stderr)
            runuser_entries2 = self.read_runuser_log()
            # preflight probe + check_houndarr_setup_complete_offline + rotate_houndarr_password_offline
            self.assertEqual(len(runuser_entries2), 3, runuser_entries2)
            for entry in runuser_entries2:
                self.assertEqual(entry.get("extra_fds"), [], f"Extra FDs leaked to runuser on update: {entry}")
                self.assertFalse(entry.get("maint_fd_env"), f"AF_MAINTENANCE_GUARD_FD leaked on update: {entry}")
        finally:
            os.close(r_fd)
            os.close(w_fd)

    def test_preflight_probe_missing_account_locked_db_and_data_dir_reown(self):
        # Finding 4:
        # 1. Seed a normal install first, then simulate retained DATA_DIR when houndarr account is missing.
        res1 = self.run_script("install", repo_override=self.prebuilt_repo)
        self.assertEqual(res1.returncode, 0, res1.stdout + res1.stderr)

        # Remove houndarr from mock-users.txt (account missing) and run update WITHOUT credentials:
        # Preflight MUST skip the probe (no root fallback!) and require credentials before apt.
        (self.root / "mock-users.txt").write_text("", encoding="utf-8")
        (self.root / "var/lib/aetherflow/.master.creds").unlink(missing_ok=True)
        self.reset_logs()
        res_missing_acct = self.run_script(
            "install",
            repo_override=self.prebuilt_repo,
            AF_PACKAGE_ACTION="update",
            MASTER_USER=None,
            MASTER_PASS=None,
        )
        self.assertNotEqual(res_missing_acct.returncode, 0)
        missing_combined = res_missing_acct.stdout + res_missing_acct.stderr
        self.assertIn("without valid admin credentials", missing_combined)
        self.assertIn("ownership", missing_combined)
        self.assertEqual(self.read_runuser_log(), [])
        self.assertEqual(self.read_commands(), [])

        # Restore houndarr account and hold an EXCLUSIVE SQLite lock on houndarr.db:
        # Preflight MUST fail with database-locked error (NOT treat it as "not set up"!).
        (self.root / "mock-users.txt").write_text("houndarr\n", encoding="utf-8")
        self.reset_logs()
        lock_conn = sqlite3.connect(str(self.data_dir / "houndarr.db"), isolation_level=None)
        try:
            lock_conn.execute("BEGIN EXCLUSIVE")
            res_locked = self.run_script(
                "install",
                repo_override=self.prebuilt_repo,
                AF_PACKAGE_ACTION="update",
            )
        finally:
            lock_conn.execute("ROLLBACK")
            lock_conn.close()
        self.assertNotEqual(res_locked.returncode, 0)
        combined_locked = res_locked.stdout + res_locked.stderr
        self.assertIn("database locked or corrupt", combined_locked)
        self.assertNotIn("uninitialized admin account", combined_locked)
        self.assertFalse(any(c[0] == "apt-get" for c in self.read_commands()))

        # 2. Normal update with retained WAL/SHM/nested files -> re-owns all DATA_DIR contents to houndarr:houndarr!
        (self.data_dir / "houndarr.db-wal").write_bytes(b"mock-wal")
        (self.data_dir / "houndarr.db-shm").write_bytes(b"mock-shm")
        (self.data_dir / "nested").mkdir(exist_ok=True)
        (self.data_dir / "nested/state.txt").write_text("ok\n", encoding="utf-8")
        self.reset_logs()
        res_reown = self.run_script(
            "install",
            repo_override=self.prebuilt_repo,
            AF_PACKAGE_ACTION="update",
        )
        self.assertEqual(res_reown.returncode, 0, res_reown.stdout + res_reown.stderr)
        chown_lines = (self.root / "chown.log").read_text(encoding="utf-8").splitlines()
        for rel in ("houndarr.db", "houndarr.db-wal", "houndarr.db-shm", "houndarr.masterkey", "nested", "nested/state.txt"):
            expected = f"houndarr:houndarr {self.data_dir / rel}"
            self.assertIn(expected, chown_lines, f"Missing re-own of {rel}: {chown_lines}")

        # 3. Hardlinked file inside DATA_DIR MUST be refused and rolled back!
        outside = self.root / "var/lib/outside-target.txt"
        outside.write_text("precious\n", encoding="utf-8")
        hardlink_path = self.data_dir / "evil-hardlink"
        os.link(outside, hardlink_path)
        try:
            res_hl = self.run_script("install", repo_override=self.prebuilt_repo, AF_PACKAGE_ACTION="update")
            self.assertNotEqual(res_hl.returncode, 0)
            self.assertIn("Refusing hardlinked file", res_hl.stdout + res_hl.stderr)
        finally:
            hardlink_path.unlink(missing_ok=True)
            outside.unlink(missing_ok=True)

        # 4. Symlink inside DATA_DIR MUST be refused and rolled back!
        sym_path = self.data_dir / "evil-symlink"
        sym_path.symlink_to("/etc/passwd")
        try:
            res_sym = self.run_script("install", repo_override=self.prebuilt_repo, AF_PACKAGE_ACTION="update")
            self.assertNotEqual(res_sym.returncode, 0)
            self.assertIn("Refusing symlinked entry", res_sym.stdout + res_sym.stderr)
        finally:
            sym_path.unlink(missing_ok=True)

    def test_proxy_auth_warning_and_docs_accuracy(self):
        # Finding 5: installer proxy warning + docs/houndarr.md must clearly document Apache gateway 401
        # behavior, direct-proxy requirement, and accurate AF_HOUNDARR_ALLOW_OPEN_SETUP semantics.
        self.http_server.setup_get_status_override = 302
        self.http_server.setup_redirect_location_override = "/"
        res_proxy = self.run_script(
            "install",
            repo_override=self.prebuilt_repo,
            MASTER_USER=None,
            MASTER_PASS=None,
            HOUNDARR_AUTH_MODE="proxy",
            AF_HOUNDARR_ALLOW_PROXY_AUTH="1",
            HOUNDARR_AUTH_PROXY_HEADER="Remote-User",
        )
        self.http_server.setup_get_status_override = None
        self.http_server.setup_redirect_location_override = None
        self.assertEqual(res_proxy.returncode, 0, res_proxy.stdout + res_proxy.stderr)
        combined = res_proxy.stdout + res_proxy.stderr
        self.assertIn("HTTP 401", combined)
        self.assertIn("in front of Apache", combined)
        self.assertIn("connecting directly to 127.0.0.1:8452", combined)

        doc_txt = (ROOT / "docs/houndarr.md").read_text(encoding="utf-8")
        self.assertIn("HTTP `401`", doc_txt)
        self.assertIn("in front of Apache does **not** work", doc_txt)
        self.assertIn("configured bind address", doc_txt)
        self.assertNotIn("connecting **directly** to `127.0.0.1:<port>`", doc_txt)
        self.assertNotIn("regardless of data state", doc_txt)
        self.assertIn("only when the database is actually unseeded", doc_txt)
        self.assertIn("all inherited FDs closed", doc_txt)
        self.assertIn("foreign listener", doc_txt)
        self.assertIn("symlink, hardlink, FIFO", doc_txt)
        self.assertIn("cross-device mount", doc_txt)

    def test_preflight_password_validation_locale_independent_and_utf8(self):
        # Finding 6: preflight password validation uses python3 -I via stdin with locale-independent
        # char length (8+ Unicode chars, <=72 UTF-8 bytes) and strict UTF-8 validation.
        # 1. 4 multi-byte emoji chars = 16 UTF-8 bytes under LC_ALL=C -> must FAIL in preflight BEFORE apt!
        self.reset_logs()
        res_emoji = self.run_script("install", repo_override=self.prebuilt_repo, LC_ALL="C", LANG="C", MASTER_PASS="🔒🔑🛡️🚀")
        self.assertNotEqual(res_emoji.returncode, 0)
        self.assertIn("8+ chars", res_emoji.stdout + res_emoji.stderr)
        self.assertEqual(self.read_commands(), [])

        # 2. 37 multi-byte chars = 74 UTF-8 bytes -> must FAIL in preflight BEFORE apt!
        self.reset_logs()
        res_74 = self.run_script("install", repo_override=self.prebuilt_repo, LC_ALL="C", MASTER_PASS="é" * 37)
        self.assertNotEqual(res_74.returncode, 0)
        self.assertIn("72 UTF-8 bytes", res_74.stdout + res_74.stderr)
        self.assertEqual(self.read_commands(), [])

        # 3. Invalid UTF-8 bytes -> must FAIL in preflight BEFORE apt!
        self.reset_logs()
        res_bad_utf8 = self.run_script(
            "install",
            repo_override=self.prebuilt_repo,
            raw_env_bytes={b"MASTER_PASS": b"validpass\xff\xfe"},
        )
        self.assertNotEqual(res_bad_utf8.returncode, 0)
        self.assertIn("not valid UTF-8", res_bad_utf8.stdout + res_bad_utf8.stderr)
        self.assertEqual(self.read_commands(), [])

        # 4. Valid 8-char multi-byte UTF-8 password (16 UTF-8 bytes) succeeds under LC_ALL=C!
        self.reset_logs()
        res_ok = self.run_script("install", repo_override=self.prebuilt_repo, LC_ALL="C", MASTER_PASS="é" * 8)
        self.assertEqual(res_ok.returncode, 0, res_ok.stdout + res_ok.stderr)
        self.assertEqual(self.read_seeded_settings().get("username"), "afadmin")

    def test_build_user_teardown_pkill_loop_userdel_warn_and_prebuilt_stale_cleanup(self):
        # Finding 7:
        # 1. Bounded pkill loop until pgrep -u is empty + print_warn when userdel fails (during CSS build).
        (self.root / "mock-pgrep-remaining").write_text("2\n", encoding="utf-8")
        (self.root / "mock-userdel-fail").write_text("1\n", encoding="utf-8")
        try:
            self.reset_logs()
            res_build = self.run_script("install")
            self.assertEqual(res_build.returncode, 0, res_build.stdout + res_build.stderr)
            cmds = self.read_commands()
            pkill_calls = [c for c in cmds if c[0] == "pkill" and "999" in c]
            pgrep_calls = [c for c in cmds if c[0] == "pgrep" and "999" in c]
            # At least 3 iterations x 2 flags (-U and -u) in the first teardown loop plus later calls
            self.assertGreaterEqual(len(pkill_calls), 6, pkill_calls)
            self.assertGreaterEqual(len(pgrep_calls), 3, pgrep_calls)
            self.assertFalse(any(c[0] == "pkill" and "houndarr-build" in c for c in cmds))
            self.assertIn("Failed to remove throwaway build user 'houndarr-build'", res_build.stdout + res_build.stderr)
        finally:
            (self.root / "mock-pgrep-remaining").unlink(missing_ok=True)
            (self.root / "mock-userdel-fail").unlink(missing_ok=True)

        # 2. Stale throwaway houndarr-build account IS cleaned up even when CSS is prebuilt!
        self.reset_logs()
        res_prebuilt = self.run_script("install", repo_override=self.prebuilt_repo, AF_PACKAGE_ACTION="update")
        self.assertEqual(res_prebuilt.returncode, 0, res_prebuilt.stdout + res_prebuilt.stderr)
        cmds_pre = self.read_commands()
        self.assertTrue(any(c[0] == "pkill" and c[1:4] == ["-KILL", "-U", "999"] for c in cmds_pre))
        self.assertTrue(any(c[0] == "pkill" and c[1:4] == ["-KILL", "-u", "999"] for c in cmds_pre))
        self.assertTrue(any(c[0] == "crontab" and "houndarr-build" in c for c in cmds_pre))
        find_pre = [c for c in cmds_pre if c[0] == "find" and "-xdev" in c and "-uid" in c and "999" in c and "-delete" in c]
        self.assertEqual(len(find_pre), 6, find_pre)
        self.assertIn("userdel houndarr-build", (self.root / "purged-accounts.log").read_text(encoding="utf-8"))

        # 3. Remover also loops pkill until pgrep is empty and warns on userdel failure!
        with (self.root / "mock-users.txt").open("a", encoding="utf-8") as fh:
            fh.write("houndarr-build\n")
        with (self.root / "mock-passwd.txt").open("a", encoding="utf-8") as fh:
            fh.write("houndarr-build:x:999:999::/nonexistent:/usr/sbin/nologin\n")
        (self.root / "mock-pgrep-remaining").write_text("2\n", encoding="utf-8")
        (self.root / "mock-userdel-fail").write_text("1\n", encoding="utf-8")
        try:
            self.reset_logs()
            res_rm = self.run_script("remove", DELETE_DATA="false")
            self.assertEqual(res_rm.returncode, 0, res_rm.stdout + res_rm.stderr)
            cmds_rm = self.read_commands()
            pkill_rm = [c for c in cmds_rm if c[0] == "pkill" and "999" in c]
            self.assertGreaterEqual(len(pkill_rm), 6, pkill_rm)
            self.assertFalse(any(c[0] == "pkill" and "houndarr-build" in c for c in cmds_rm))
            self.assertIn("Failed to remove throwaway build user 'houndarr-build'", res_rm.stdout + res_rm.stderr)
        finally:
            (self.root / "mock-pgrep-remaining").unlink(missing_ok=True)
            (self.root / "mock-userdel-fail").unlink(missing_ok=True)

    def test_hostname_bind_rejected_early_fresh_and_update(self):
        # Audit #4 Finding 1: hostnames other than 'localhost' must be rejected in preflight
        # before any mutation (they cannot pass af_listener_owned_by_unit after start).
        for bad_host in ("myhost.local", "houndarr.example.com", "LOCALHOST"):
            with self.subTest(fresh_hostname=bad_host):
                self.reset_logs()
                res = self.run_script("install", repo_override=self.prebuilt_repo, AF_BIND_ADDRESS=bad_host)
                self.assertNotEqual(res.returncode, 0)
                combined = res.stdout + res.stderr
                self.assertIn("AF_BIND_ADDRESS", combined)
                self.assertIn("hostnames are unsupported", combined)
                self.assertEqual(self.read_commands(), [])
                self.assertFalse(self.lock_file.exists())

        # Existing install with retained hostname in houndarr.env -> update fails early before stop/apt!
        res_ok = self.run_script("install", repo_override=self.prebuilt_repo, AF_TARGET_VERSION="1.13.0")
        self.assertEqual(res_ok.returncode, 0, res_ok.stdout + res_ok.stderr)
        env_txt = self.env_file.read_text(encoding="utf-8").replace(
            "HOUNDARR_HOST=127.0.0.1", "HOUNDARR_HOST=myhost.local"
        )
        self.env_file.write_text(env_txt, encoding="utf-8")

        self.reset_logs()
        res_upd = self.run_script("install", repo_override=self.prebuilt_repo, AF_PACKAGE_ACTION="update")
        self.assertNotEqual(res_upd.returncode, 0)
        combined_upd = res_upd.stdout + res_upd.stderr
        self.assertIn("AF_BIND_ADDRESS", combined_upd)
        self.assertIn("hostnames are unsupported", combined_upd)
        self.assertEqual(self.read_commands(), [])
        self.assertTrue((self.root / "svc-af-houndarr.running").exists())
        self.assertEqual(self.version_file.read_text(encoding="utf-8"), "1.13.0\n")

    def test_sweep_root_env_hook_removed_and_euid_spoof_ignored(self):
        # Audit #4 Finding 2: EUID=1000 + AF_HOUNDARR_SWEEP_ROOTS must be completely ignored
        # in both installer and remover (fixed roots only; mock find translates them inside self.root).
        evil_dir = self.root / "evil-sweep-target"
        evil_dir.mkdir(parents=True, exist_ok=True)
        precious = evil_dir / "keep.txt"
        precious.write_text("do-not-touch\n", encoding="utf-8")

        self.reset_logs()
        res_inst = self.run_script(
            "install",
            EUID="1000",
            AF_HOUNDARR_SWEEP_ROOTS=str(evil_dir),
        )
        self.assertEqual(res_inst.returncode, 0, res_inst.stdout + res_inst.stderr)
        find_inst = [c for c in self.read_commands() if c[0] == "find" and "-delete" in c]
        self.assertEqual(len(find_inst), 6, find_inst)
        self.assertFalse(any(str(evil_dir) in " ".join(c) for c in find_inst))
        self.assertTrue(precious.is_file())

        # Now test remover with leftover houndarr-build and EUID=1000 + AF_HOUNDARR_SWEEP_ROOTS.
        with (self.root / "mock-users.txt").open("a", encoding="utf-8") as fh:
            fh.write("houndarr-build\n")
        with (self.root / "mock-passwd.txt").open("a", encoding="utf-8") as fh:
            fh.write("houndarr-build:x:999:999::/nonexistent:/usr/sbin/nologin\n")

        self.reset_logs()
        res_rm = self.run_script(
            "remove",
            DELETE_DATA="false",
            EUID="1000",
            AF_HOUNDARR_SWEEP_ROOTS=str(evil_dir),
        )
        self.assertEqual(res_rm.returncode, 0, res_rm.stdout + res_rm.stderr)
        find_rm = [c for c in self.read_commands() if c[0] == "find" and "-delete" in c]
        self.assertEqual(len(find_rm), 6, find_rm)
        self.assertFalse(any(str(evil_dir) in " ".join(c) for c in find_rm))
        self.assertTrue(precious.is_file())

    def test_build_user_pkill_uid_safety_checks_and_numeric_flags(self):
        # Audit #4 Finding 3: before pkill of build user, require non-zero, != 65534, != app uid,
        # within SYS_UID_MIN..SYS_UID_MAX, and unique in getent passwd; else print_warn and skip.
        res_init = self.run_script("install", repo_override=self.prebuilt_repo)
        self.assertEqual(res_init.returncode, 0, res_init.stdout + res_init.stderr)

        unsafe_cases = [
            ("root_uid_0", "houndarr-build:x:0:0::/nonexistent:/usr/sbin/nologin\n", None, "UID 0"),
            ("nobody_uid_65534", "houndarr-build:x:65534:65534::/nonexistent:/usr/sbin/nologin\n", None, "65534"),
            ("same_as_app_uid", "houndarr-build:x:998:998::/nonexistent:/usr/sbin/nologin\n", None, "sharing UID 998"),
            ("above_sys_uid_max", "houndarr-build:x:1500:1500::/nonexistent:/usr/sbin/nologin\n", None, "outside SYS_UID_MIN..SYS_UID_MAX"),
            (
                "custom_login_defs_range",
                "houndarr-build:x:999:999::/nonexistent:/usr/sbin/nologin\n",
                "SYS_UID_MIN 200\nSYS_UID_MAX 500\n",
                "200..500",
            ),
            (
                "duplicate_uid_in_passwd",
                "other-svc:x:999:999::/nonexistent:/usr/sbin/nologin\nhoundarr-build:x:999:999::/nonexistent:/usr/sbin/nologin\n",
                None,
                "not unique in getent passwd",
            ),
        ]

        login_defs = self.root / "etc/login.defs"
        installer_checked_cases = {"custom_login_defs_range", "duplicate_uid_in_passwd"}
        for label, extra_passwd, login_defs_txt, expected_msg in unsafe_cases:
            with self.subTest(case=label):
                (self.root / "mock-users.txt").write_text("houndarr\nhoundarr-build\n", encoding="utf-8")
                (self.root / "mock-passwd.txt").write_text(
                    "houndarr:x:998:998::/var/lib/houndarr:/usr/sbin/nologin\n" + extra_passwd,
                    encoding="utf-8",
                )
                if login_defs_txt is not None:
                    login_defs.write_text(login_defs_txt, encoding="utf-8")
                else:
                    login_defs.unlink(missing_ok=True)

                try:
                    # 1. Installer prebuilt stale cleanup warns and skips pkill/find/userdel.
                    if label in installer_checked_cases:
                        self.reset_logs()
                        res_inst = self.run_script("install", repo_override=self.prebuilt_repo, AF_PACKAGE_ACTION="update")
                        self.assertEqual(res_inst.returncode, 0, res_inst.stdout + res_inst.stderr)
                        combined_inst = res_inst.stdout + res_inst.stderr
                        self.assertIn("Skipping build-user process kill/sweep", combined_inst)
                        self.assertIn(expected_msg, combined_inst)
                        cmds_inst = self.read_commands()
                        self.assertFalse(any(c[0] == "pkill" for c in cmds_inst), cmds_inst)
                        self.assertFalse(any(c[0] == "find" and "-delete" in c for c in cmds_inst), cmds_inst)
                        self.assertFalse(any(c[0] == "userdel" and "houndarr-build" in c for c in cmds_inst), cmds_inst)

                    # 2. Remover warns and skips pkill/find/userdel across all 6 unsafe UID cases.
                    self.reset_logs()
                    res_rm = self.run_script("remove", DELETE_DATA="false")
                    self.assertEqual(res_rm.returncode, 0, res_rm.stdout + res_rm.stderr)
                    combined_rm = res_rm.stdout + res_rm.stderr
                    self.assertIn("Skipping build-user process kill/sweep", combined_rm)
                    self.assertIn(expected_msg, combined_rm)
                    cmds_rm = self.read_commands()
                    self.assertFalse(any(c[0] == "pkill" for c in cmds_rm), cmds_rm)
                    self.assertFalse(any(c[0] == "find" and "-delete" in c for c in cmds_rm), cmds_rm)
                    self.assertFalse(any(c[0] == "userdel" and "houndarr-build" in c for c in cmds_rm), cmds_rm)
                finally:
                    login_defs.unlink(missing_ok=True)
                    (self.root / "mock-users.txt").write_text("houndarr\n", encoding="utf-8")
                    (self.root / "mock-passwd.txt").write_text(
                        "houndarr:x:998:998::/var/lib/houndarr:/usr/sbin/nologin\n", encoding="utf-8"
                    )

    def test_preflight_eacces_readonly_corrupt_and_runner_failure_codes(self):
        # Audit #4 Finding 4:
        # - EACCES/EPERM/"unable to open"/readonly -> state unknown, credentials required, mentions ownership.
        # - locked/corrupt -> fatal preflight error (even with valid credentials).
        # - distinct rc for runner/python failures vs "not set up" (rc=1 must NOT look like "not set up"!).
        res_init = self.run_script("install", repo_override=self.prebuilt_repo)
        self.assertEqual(res_init.returncode, 0, res_init.stdout + res_init.stderr)

        db_path = self.data_dir / "houndarr.db"
        orig_db_bytes = db_path.read_bytes()

        # 1. EACCES on houndarr.db (0000) without credentials -> treated as state unknown, mentions ownership!
        (self.root / "var/lib/aetherflow/.master.creds").unlink(missing_ok=True)
        db_path.chmod(0o000)
        try:
            self.reset_logs()
            res_eacces = self.run_script(
                "install",
                repo_override=self.prebuilt_repo,
                AF_PACKAGE_ACTION="update",
                MASTER_USER=None,
                MASTER_PASS=None,
            )
            self.assertNotEqual(res_eacces.returncode, 0)
            combined_eacces = res_eacces.stdout + res_eacces.stderr
            self.assertIn("without valid admin credentials", combined_eacces)
            self.assertIn("is unknown", combined_eacces)
            self.assertIn("ownership", combined_eacces)
            self.assertNotIn("database locked or corrupt", combined_eacces)
            self.assertEqual(self.read_commands(), [])
        finally:
            db_path.chmod(0o600)

        # 2. WAL-mode DB with active -wal and missing -shm inside 0500 DATA_DIR -> sqlite3
        #    OperationalError("unable to open database file") -> treated as state unknown (rc=11), mentions ownership!
        wal_file = self.data_dir / "houndarr.db-wal"
        shm_file = self.data_dir / "houndarr.db-shm"
        wal_conn = sqlite3.connect(str(db_path))
        try:
            wal_conn.execute("PRAGMA journal_mode=WAL")
            wal_conn.execute("INSERT OR REPLACE INTO settings (key, value) VALUES ('wal_probe', '1')")
            wal_conn.commit()
            wal_db_bytes = db_path.read_bytes()
            wal_bytes = wal_file.read_bytes()
        finally:
            wal_conn.close()
        db_path.write_bytes(wal_db_bytes)
        wal_file.write_bytes(wal_bytes)
        shm_file.unlink(missing_ok=True)
        self.data_dir.chmod(0o500)
        try:
            # 2a. Without credentials (unlink .master.creds that prior subtest's common.sh wrote) -> fails in preflight!
            (self.root / "var/lib/aetherflow/.master.creds").unlink(missing_ok=True)
            self.reset_logs()
            res_ro = self.run_script(
                "install",
                repo_override=self.prebuilt_repo,
                AF_PACKAGE_ACTION="update",
                MASTER_USER=None,
                MASTER_PASS=None,
            )
            self.assertNotEqual(res_ro.returncode, 0)
            combined_ro = res_ro.stdout + res_ro.stderr
            self.assertIn("without valid admin credentials", combined_ro)
            self.assertIn("is unknown", combined_ro)
            self.assertIn("ownership", combined_ro)
            self.assertNotIn("database locked or corrupt", combined_ro)
            self.assertEqual(self.read_commands(), [])

            # 2b. With valid credentials on the same rc=11 state-unknown DB -> proceeds, fixes 0700 perms, preserves DB!
            self.reset_logs()
            res_ro_recover = self.run_script(
                "install",
                repo_override=self.prebuilt_repo,
                AF_PACKAGE_ACTION="update",
            )
            self.assertEqual(res_ro_recover.returncode, 0, res_ro_recover.stdout + res_ro_recover.stderr)
            self.assertEqual(stat.S_IMODE(self.data_dir.stat().st_mode), 0o700)
        finally:
            self.data_dir.chmod(0o700)
            wal_file.unlink(missing_ok=True)
            shm_file.unlink(missing_ok=True)
            db_path.write_bytes(orig_db_bytes)

        # 3. Corrupt DB -> fatal preflight error even WITH valid credentials!
        db_path.write_bytes(b"corrupt-not-a-sqlite-database-header")
        try:
            self.reset_logs()
            res_corrupt = self.run_script(
                "install",
                repo_override=self.prebuilt_repo,
                AF_PACKAGE_ACTION="update",
            )
            self.assertNotEqual(res_corrupt.returncode, 0)
            combined_corrupt = res_corrupt.stdout + res_corrupt.stderr
            self.assertIn("database locked or corrupt", combined_corrupt)
            self.assertIn("ownership", combined_corrupt)
            self.assertEqual(self.read_commands(), [])
        finally:
            db_path.write_bytes(orig_db_bytes)

        # 4. Distinct runner/python failure (rc=1) -> fatal even with AF_HOUNDARR_ALLOW_OPEN_SETUP=1 and valid creds!
        self.reset_logs()
        res_runner = self.run_script(
            "install",
            repo_override=self.prebuilt_repo,
            AF_PACKAGE_ACTION="update",
            AF_HOUNDARR_ALLOW_OPEN_SETUP="1",
            test_state={"TEST_RUNUSER_FAIL_RC": "1"},
        )
        self.assertNotEqual(res_runner.returncode, 0)
        combined_runner = res_runner.stdout + res_runner.stderr
        self.assertIn("runner/python failure", combined_runner)
        self.assertIn("rc=1", combined_runner)
        self.assertEqual(self.read_commands(), [])

    def test_reown_data_tree_iterative_deep_directory_tree_and_fifo_refusal(self):
        # Audit #4 Finding 5: iterative walk handles trees deeper than Python's recursion limit (1000)
        # and default RLIMIT_NOFILE without RecursionError or EMFILE, while refusing FIFOs.
        def rmtree_iterative(base: Path) -> None:
            if not base.exists() and not base.is_symlink():
                return
            if base.is_symlink() or not base.is_dir():
                base.unlink(missing_ok=True)
                return
            stack = [base]
            dirs = []
            while stack:
                cur = stack.pop()
                dirs.append(cur)
                for entry in os.scandir(cur):
                    if entry.is_dir(follow_symlinks=False):
                        stack.append(Path(entry.path))
                    else:
                        os.unlink(entry.path)
            for d in reversed(dirs):
                os.rmdir(d)

        res_init = self.run_script("install", repo_override=self.prebuilt_repo)
        self.assertEqual(res_init.returncode, 0, res_init.stdout + res_init.stderr)

        # 1. FIFO inside DATA_DIR is refused and rolled back.
        fifo_path = self.data_dir / "evil-fifo"
        os.mkfifo(fifo_path)
        try:
            res_fifo = self.run_script("install", repo_override=self.prebuilt_repo, AF_PACKAGE_ACTION="update")
            self.assertNotEqual(res_fifo.returncode, 0)
            self.assertIn("Refusing non-regular entry", res_fifo.stdout + res_fifo.stderr)
        finally:
            fifo_path.unlink(missing_ok=True)

        # 2. 1050-level deep tree (> Python recursion limit 1000 & RLIMIT_NOFILE 1024) succeeds cleanly!
        deep_root = self.data_dir / "d"
        cur = deep_root
        depth = 1050
        try:
            for _ in range(depth):
                cur.mkdir(exist_ok=True)
                cur = cur / "d"
            leaf = cur.parent / "leaf.txt"
            leaf.write_text("deep-ok\n", encoding="utf-8")

            self.reset_logs()
            res_deep = self.run_script("install", repo_override=self.prebuilt_repo, AF_PACKAGE_ACTION="update")
            self.assertEqual(res_deep.returncode, 0, res_deep.stdout + res_deep.stderr)
            chown_lines = (self.root / "chown.log").read_text(encoding="utf-8").splitlines()
            self.assertIn(f"houndarr:houndarr {leaf}", chown_lines)
        finally:
            rmtree_iterative(deep_root)
            for backup in (self.root / "opt").glob("houndarr.af-backup.*"):
                rmtree_iterative(backup)

    def test_mock_find_hardening_rejects_escapes_relative_and_debug_flags(self):
        # Audit #4 Finding 6: mock find canonicalizes paths, translates fixed host roots,
        # rejects relative paths / -D / -O / .. escapes / symlinks outside test root,
        # and logs every refusal to find-refusals.log (asserted empty in tearDown).
        mock_find = str(self.root / "mock-bin/find")
        refusals_file = self.root / "find-refusals.log"
        escape_link = self.root / "tmp/escape-link"
        escape_link.symlink_to("/etc")

        bad_invocations = [
            (["tmp", "-mindepth", "1"], "relative"),
            (["-P", "-D", "stat", "/tmp"], "disallowed leading find option"),
            (["-P", "-O3", "/tmp"], "disallowed leading find option"),
            (["-P", "/tmp/../etc", "-mindepth", "1"], "parent traversal"),
            (["-P", f"{self.root}/tmp/../../etc"], "parent traversal"),
            (["-P", "/etc", "-maxdepth", "1"], "resolves outside test root"),
            (["-P", str(escape_link), "-maxdepth", "1"], "resolves outside test root"),
            (["-P", "-name", "foo"], "missing starting-point path"),
        ]

        try:
            for args, expected_reason in bad_invocations:
                with self.subTest(args=args):
                    res = subprocess.run([mock_find, *args], capture_output=True, text=True, timeout=30)
                    self.assertEqual(res.returncode, 99, f"Expected refusal for {args}, got rc={res.returncode}")
                    self.assertIn(expected_reason, res.stderr)

            records = [
                json.loads(line)
                for line in refusals_file.read_text(encoding="utf-8").splitlines()
                if line.strip()
            ]
            self.assertEqual(len(records), len(bad_invocations), records)

            # Valid fixed host roots translate strictly into self.root and succeed without logging refusals!
            refusals_file.unlink()
            for host_root in ("/tmp", "/var/tmp", "/dev/shm", "/run/lock", "/dev/mqueue", "/var/crash"):
                res_ok = subprocess.run(
                    [mock_find, "-P", host_root, "-mindepth", "1", "-maxdepth", "1", "-xdev"],
                    capture_output=True,
                    text=True,
                    timeout=30,
                )
                self.assertEqual(res_ok.returncode, 0, f"Fixed root {host_root} failed: {res_ok.stderr}")
            self.assertFalse(refusals_file.exists())
        finally:
            escape_link.unlink(missing_ok=True)
            refusals_file.unlink(missing_ok=True)

    def test_extracted_tarball_permissions_normalized_under_umask_077(self):
        # common.sh sets umask 077 and
        # tar --no-same-permissions applies it. Both the standalone CPython tree
        # (/opt/houndarr/python) and the standalone pnpm tools tree ($PNPM_TOOLS_DIR)
        # must be normalized (0755 dirs/executables, 0644 regular files, no go-w)
        # even when archive entries carry restrictive 0700/0600 modes.
        make_fake_pnpm_tarball(
            self.root / "fixtures/pnpm-linux-x64.tar.gz",
            self.root,
            restrictive_modes=True,
        )
        make_fake_pbs_tarball(
            self.root / "fixtures/cpython-3.13.7+20260101-x86_64-unknown-linux-gnu-install_only_stripped.tar.gz",
            self.root,
            restrictive_modes=True,
        )

        self.reset_logs()
        res = self.run_script(
            "install",
            test_state={"TEST_PYTHON_VERSION": "3.12"},
            AF_UPDATE_CHANNEL="stable",
        )
        self.assertEqual(res.returncode, 0, f"STDOUT:\n{res.stdout}\nSTDERR:\n{res.stderr}")

        # 1. Verify standalone CPython tree modes under /opt/houndarr/python.
        py_tree = self.app_dir / "python"
        self.assertEqual(stat.S_IMODE(py_tree.lstat().st_mode), 0o755)
        self.assertEqual(stat.S_IMODE((py_tree / "bin").lstat().st_mode), 0o755)
        self.assertEqual(stat.S_IMODE((py_tree / "bin/python3").lstat().st_mode), 0o755)
        self.assertEqual(stat.S_IMODE((py_tree / "lib").lstat().st_mode), 0o755)
        self.assertEqual(stat.S_IMODE((py_tree / "lib/README.txt").lstat().st_mode), 0o644)
        for dirpath, dirnames, filenames in os.walk(py_tree, followlinks=False):
            for d in dirnames:
                m = stat.S_IMODE((Path(dirpath) / d).lstat().st_mode)
                self.assertEqual(m, 0o755, f"Unexpected dir mode {oct(m)} on {dirpath}/{d}")
            for f in filenames:
                p = Path(dirpath) / f
                st = p.lstat()
                if stat.S_ISLNK(st.st_mode):
                    continue
                m = stat.S_IMODE(st.st_mode)
                self.assertEqual(m & 0o022, 0, f"Group/other writable bit set ({oct(m)}) on {p}")
                self.assertTrue((m & 0o444) == 0o444, f"Missing world-read ({oct(m)}) on {p}")

        # 2. Verify pnpm-tools tree modes observed when houndarr-build executed pnpm.
        modes_file = self.root / "pnpm-tools-modes.json"
        self.assertTrue(modes_file.is_file(), "Expected pnpm mock to record pnpm-tools-modes.json")
        pnpm_modes = json.loads(modes_file.read_text(encoding="utf-8"))
        self.assertEqual(pnpm_modes.get("."), 0o755, pnpm_modes)
        self.assertEqual(pnpm_modes.get("pnpm"), 0o755, pnpm_modes)
        self.assertEqual(pnpm_modes.get("dist"), 0o755, pnpm_modes)
        self.assertEqual(pnpm_modes.get("dist/helper.js"), 0o644, pnpm_modes)
        for rel_name, mode_val in pnpm_modes.items():
            self.assertEqual(mode_val & 0o022, 0, f"Group/other writable bit set ({oct(mode_val)}) on {rel_name}")
            self.assertTrue((mode_val & 0o444) == 0o444, f"Missing world-read ({oct(mode_val)}) on {rel_name}")

        # 3. Verify final staged app tree & version receipt are world-readable/traversable for service user.
        self.assertEqual(stat.S_IMODE(self.app_dir.lstat().st_mode), 0o755)
        self.assertEqual(stat.S_IMODE((self.app_dir / "bin").lstat().st_mode), 0o755)
        self.assertEqual(stat.S_IMODE(self.launcher_bin.lstat().st_mode), 0o755)
        self.assertEqual(stat.S_IMODE(self.version_file.lstat().st_mode), 0o644)

    def test_default_paths_are_rewritable_without_env_overrides(self):
        installer_src = (ROOT / "packages/package/install/installpackage-houndarr").read_text(encoding="utf-8")
        remover_src = (ROOT / "packages/package/remove/removepackage-houndarr").read_text(encoding="utf-8")
        for label, src in (("installpackage-houndarr", installer_src), ("removepackage-houndarr", remover_src)):
            for forbidden in (":-/" + "var/log/aetherflow", ":-/" + "var/lib/aetherflow", ":-/" + "var/tmp"):
                self.assertNotIn(
                    forbidden,
                    src,
                    f"{label} must assign default paths to plain variables before parameter expansion so fixture path rewriting captures them",
                )
        self.assertIn('_AF_DEFAULT_PRIMARY_CREDS_FILE="/var/lib/aetherflow/.master.creds"', installer_src)
        self.assertIn('DEFAULT_LOGFILE="/var/log/aetherflow/install-${PACKAGE_NAME}.log"', installer_src)
        self.assertIn('DEFAULT_SCRATCH_ROOT="/var/tmp"', installer_src)
        self.assertIn('DEFAULT_LOGFILE="/var/log/aetherflow/remove-${PACKAGE_NAME}.log"', remover_src)


@unittest.skipUnless(os.name == "posix" and shutil.which("bash"), "Requires Linux Bash")
class HoundarrCatalogLifecycleContract(unittest.TestCase):
    assert_catalog_package_lifecycle = matrix.CatalogLifecycleMatrix.assert_catalog_package_lifecycle
    verify_active_state = matrix.CatalogLifecycleMatrix.verify_active_state
    verify_version_receipts_removed = matrix.CatalogLifecycleMatrix.verify_version_receipts_removed

    def test_catalog_lifecycle_contract(self):
        self.assert_catalog_package_lifecycle("houndarr")


if __name__ == "__main__":
    unittest.main()
