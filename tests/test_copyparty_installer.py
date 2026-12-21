#!/usr/bin/env python3
"""Isolated mocked lifecycle tests for the copyparty AetherMarketplace package."""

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
import zipfile

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "tests"))
from installer_test_helpers import (  # noqa: E402
    replace_paths_once,
    stage_common_sh_into,
)
import test_marketplace_catalog_lifecycle_matrix as matrix  # noqa: E402

# Realistic >300 KB description padding so env/argv JSON passing triggers E2BIG.
PYPI_DESCRIPTION_PAD = "copyparty-release-notes-padding-" * 11000  # ~352 KB


def build_fake_wheel(dest: Path, version: str) -> tuple[bytes, str]:
    """Create a valid minimal PEP 427 wheel ZIP for copyparty and return (bytes, sha256)."""
    dist_info = f"copyparty-{version}.dist-info"
    with zipfile.ZipFile(dest, "w", compression=zipfile.ZIP_DEFLATED) as zf:
        zf.writestr("copyparty/__init__.py", f'__version__ = "{version}"\n')
        zf.writestr(
            "copyparty/__main__.py",
            f'import sys\ndef main():\n    print("copyparty {version}")\n',
        )
        zf.writestr(
            f"{dist_info}/METADATA",
            f"Metadata-Version: 2.1\nName: copyparty\nVersion: {version}\n",
        )
        zf.writestr(
            f"{dist_info}/WHEEL",
            "Wheel-Version: 1.0\nGenerator: test\nRoot-Is-Purelib: true\nTag: py3-none-any\n",
        )
        zf.writestr(
            f"{dist_info}/entry_points.txt",
            "[console_scripts]\ncopyparty = copyparty.__main__:main\n",
        )
        zf.writestr(f"{dist_info}/RECORD", "")
    raw = dest.read_bytes()
    return raw, hashlib.sha256(raw).hexdigest()


FAKE_COPYPARTY_ENTRY = r'''#!__VENV_PYTHON__
import base64
import hashlib
import os
import pathlib
import secrets
import sys

root = pathlib.Path("__TEST_ROOT__")
args = sys.argv[1:]
with (root / "commands").open("a", encoding="utf-8") as fh:
    fh.write("copyparty " + " ".join(args) + "\n")

for leaked in ("PRTY_CONFIG", "PRTY_NO_ARGON2"):
    if leaked in os.environ:
        sys.stderr.write(f"ERROR: root env leaked into copyparty: {leaked}\n")
        sys.exit(3)

xdg = os.environ.get("XDG_CONFIG_HOME", "")
if not xdg or not str(pathlib.Path(xdg).resolve()).startswith(str(root.resolve())):
    sys.stderr.write(f"ERROR: XDG_CONFIG_HOME must be inside test root, got {xdg!r}\n")
    sys.exit(2)

cfg_dir = pathlib.Path(xdg) / "copyparty"
cfg_dir.mkdir(mode=0o700, parents=True, exist_ok=True)

# Match real copyparty 1.20.29: iphash is a 64-byte FILE opened with "wb" (follows symlinks!)
iphash_fp = cfg_dir / "iphash"
if not iphash_fp.exists() or iphash_fp.stat().st_size < 64:
    with open(iphash_fp, "wb") as ipf:
        ipf.write(secrets.token_bytes(64))
    os.chmod(iphash_fp, 0o644)

# Match real copyparty 1.20.29: salts are written 0644 via open(..., "wb") (follows symlinks!)
def ensure_salt(name, nbytes):
    fp = cfg_dir / f"{name}-salt.txt"
    if fp.exists() and fp.stat().st_size > 0:
        return fp.read_text(encoding="utf-8").strip()
    val = base64.b64encode(secrets.token_bytes(nbytes)).decode("ascii")
    with open(fp, "wb") as sf:
        sf.write((val + "\n").encode("utf-8"))
    os.chmod(fp, 0o644)
    return val

ensure_salt("fk", 18)
ensure_salt("dk", 30)
ah_salt = ensure_salt("ah", 18)
ensure_salt("wopi", 18)

alg = ""
conf_path = None
ah_gen = None
i = 0
while i < len(args):
    a = args[i]
    if a == "--ah-alg" and i + 1 < len(args):
        alg = args[i + 1]
        i += 2
    elif a == "--ah-gen" and i + 1 < len(args):
        ah_gen = args[i + 1]
        i += 2
    elif a == "-c" and i + 1 < len(args):
        conf_path = args[i + 1]
        i += 2
    else:
        i += 1

if conf_path:
    for line in pathlib.Path(conf_path).read_text(encoding="utf-8").splitlines():
        s = line.strip()
        if s.startswith("ah-alg:"):
            alg = s.split(":", 1)[1].strip()
        elif s.startswith("ah-salt:"):
            ah_salt = s.split(":", 1)[1].strip()

if ah_gen == "-":
    if not alg or alg == "none":
        sys.stderr.write("BAD CONFIG: cannot --ah-gen without --ah-alg\n")
        sys.exit(1)
    print('copyparty v1.20.29 "test" (2026-12-04)')
    print('  CPython test')
    print('   sqlite | jinja')
    print()
    salt_b = ah_salt.encode("utf-8")
    base_alg = alg.split(",", 1)[0].strip()
    while True:
        ln = sys.stdin.readline().strip()
        if not ln:
            break
        if base_alg == "scrypt":
            digest = hashlib.scrypt(ln.encode("utf-8"), salt=salt_b, n=16384, r=8, p=4, dklen=24)
        elif base_alg == "argon2":
            digest = hashlib.sha256(b"argon2:" + salt_b + ln.encode("utf-8")).digest()[:24]
        else:
            digest = hashlib.sha512(salt_b + ln.encode("utf-8")).digest()[:24]
        print("+" + base64.urlsafe_b64encode(digest).decode("ascii"))
    sys.exit(0)

print("copyparty")
'''


MOCK_VENV_CREATOR = r'''#!__REAL_PYTHON3__
import json
import os
from pathlib import Path
import sys

root = Path("__TEST_ROOT__")
real_py = "__REAL_PYTHON3__"
args = sys.argv[1:]
venv_path = Path(args[-1])
bin_dir = venv_path / "bin"
bin_dir.mkdir(parents=True, exist_ok=True)
(venv_path / "site-packages").mkdir(parents=True, exist_ok=True)

py_wrapper = bin_dir / "python"
py_wrapper.write_text(
    f"#!{real_py}\n"
    "import json, os, pathlib, sys\n"
    f'root = pathlib.Path("{root}")\n'
    'env_file = root / ".af-test-env.json"\n'
    'snap = json.loads(env_file.read_text()) if env_file.exists() else {}\n'
    'def tenv(k, d=""):\n'
    "    return os.environ.get(k, snap.get(k, d))\n"
    "venv_dir = pathlib.Path(__file__).resolve().parent.parent\n"
    'sp = str(venv_dir / "site-packages")\n'
    "if sp not in sys.path:\n"
    "    sys.path.insert(0, sp)\n"
    'args = [a for a in sys.argv[1:] if a != "-I"]\n'
    'if len(args) >= 2 and args[0] == "-c":\n'
    "    code = args[1]\n"
    '    if "importlib.metadata.version" in code:\n'
    '        ver_file = venv_dir / "site-packages" / ".copyparty_version"\n'
    "        if not ver_file.exists():\n"
    "            sys.exit(1)\n"
    "        print(ver_file.read_text().strip())\n"
    "        sys.exit(0)\n"
    '    if "import jinja2" in code:\n'
    '        if tenv("TEST_FAIL_JINJA2") == "1":\n'
    "            sys.exit(1)\n"
    "        sys.exit(0)\n"
    '    if "import argon2" in code:\n'
    '        if tenv("TEST_FAIL_ARGON2") == "1":\n'
    "            sys.exit(1)\n"
    '        apt_file = root / "apt-installed"\n'
    '        installed = apt_file.read_text(encoding="utf-8").split() if apt_file.exists() else []\n'
    '        if "python3-argon2" in installed or tenv("TEST_HOST_HAS_ARGON2") == "1":\n'
    "            sys.exit(0)\n"
    "        sys.exit(1)\n"
    f'os.execv("{real_py}", ["{real_py}", *sys.argv[1:]])\n',
    encoding="utf-8",
)
py_wrapper.chmod(0o755)
py3_link = bin_dir / "python3"
if not py3_link.exists():
    py3_link.symlink_to("python")
(bin_dir / "activate").write_text(
    f'VIRTUAL_ENV="{venv_path}"\nexport VIRTUAL_ENV\n',
    encoding="utf-8",
)

pip_script = bin_dir / "pip"
pip_script.write_text(
    f"#!{real_py}\n"
    "import json, os, pathlib, sys, zipfile\n"
    f'root = pathlib.Path("{root}")\n'
    'env_file = root / ".af-test-env.json"\n'
    'snap = json.loads(env_file.read_text()) if env_file.exists() else {}\n'
    'def tenv(k, d=""):\n'
    "    return os.environ.get(k, snap.get(k, d))\n"
    "args = sys.argv[1:]\n"
    'with (root / "commands").open("a") as fh:\n'
    '    fh.write("pip " + " ".join(args) + "\\n")\n'
    'if tenv("TEST_FAILURE") == "pip":\n'
    '    sys.stderr.write("pip mock failure\\n")\n'
    "    sys.exit(1)\n"
    "wheel_path = pathlib.Path(args[-1])\n"
    'if not wheel_path.is_file() or wheel_path.suffix != ".whl":\n'
    '    sys.stderr.write(f"Expected local .whl file, got {wheel_path}\\n")\n'
    "    sys.exit(1)\n"
    "venv_dir = pathlib.Path(__file__).resolve().parent.parent\n"
    'sp = venv_dir / "site-packages"\n'
    'version = ""\n'
    "with zipfile.ZipFile(wheel_path) as zf:\n"
    "    for name in zf.namelist():\n"
    '        if name.endswith("/METADATA"):\n'
    '            for line in zf.read(name).decode("utf-8").splitlines():\n'
    '                if line.startswith("Version:"):\n'
    '                    version = line.split(":", 1)[1].strip()\n'
    "    zf.extractall(sp)\n"
    '(sp / ".copyparty_version").write_text(version + "\\n", encoding="utf-8")\n'
    'entry = venv_dir / "bin" / "copyparty"\n'
    'tmpl = (root / ".fake-copyparty-entry.tmpl").read_text(encoding="utf-8")\n'
    'entry.write_text(tmpl.replace("__VENV_PYTHON__", f"{venv_dir}/bin/python"), encoding="utf-8")\n'
    "entry.chmod(0o755)\n",
    encoding="utf-8",
)
pip_script.chmod(0o755)
with (root / "commands").open("a", encoding="utf-8") as log:
    log.write("python3 " + " ".join(args) + "\n")
'''


MOCK_CURL_PY = r'''#!__REAL_PYTHON3__
import json
import os
from pathlib import Path
import sys

root = Path("__TEST_ROOT__")
env_file = root / ".af-test-env.json"
snapshot = json.loads(env_file.read_text()) if env_file.exists() else {}

def tenv(key, default=""):
    return os.environ.get(key, snapshot.get(key, default))

args = sys.argv[1:]
url = ""
for a in args:
    if a.startswith("http://") or a.startswith("https://"):
        url = a
out_path = None
if "-o" in args:
    out_path = Path(args[args.index("-o") + 1])

# PyPI JSON API (realistic >300 KB payload)
if url.startswith("https://pypi.org/pypi/copyparty/"):
    if tenv("TEST_PYPI_UNREACHABLE") == "1":
        sys.exit(22)
    if tenv("TEST_PYPI_LATEST_UNREACHABLE") == "1" and url.rstrip("/") == "https://pypi.org/pypi/copyparty/json":
        sys.exit(22)
    ver = tenv("TEST_PYPI_VERSION", "1.20.29")
    parts = url.rstrip("/").split("/")
    if len(parts) == 7 and parts[5] != "json":
        ver = parts[5]
    wheels_index = json.loads((root / "pypi-wheels.json").read_text())
    if ver not in wheels_index:
        sys.exit(22)
    entry = wheels_index[ver]
    sha = entry["sha256"]
    if tenv("TEST_MISSING_SHA256") == "1":
        sha = ""
    host = "evil.example.com" if tenv("TEST_PYPI_BAD_HOST") == "1" else "files.pythonhosted.org"
    fname = entry["filename"]
    if tenv("TEST_PYPI_NON_PY3_WHEEL") == "1":
        fname = f"copyparty-{ver}-cp312-cp312-manylinux_2_17_x86_64.whl"
    good_entry = {
        "packagetype": "bdist_wheel",
        "filename": fname,
        "url": f"https://{host}/packages/test/{fname}",
        "digests": {"sha256": sha} if sha else {},
        "yanked": tenv("TEST_PYPI_ONLY_YANKED") == "1",
    }
    urls_list = []
    if tenv("TEST_PYPI_YANKED_FIRST") == "1":
        urls_list.append({
            "packagetype": "bdist_wheel",
            "filename": entry["filename"],
            "url": f"https://files.pythonhosted.org/packages/yanked/{entry['filename']}",
            "digests": {"sha256": "0" * 64},
            "yanked": True,
        })
    urls_list.append(good_entry)
    pad_text = (root / ".pypi-desc-pad.txt").read_text(encoding="utf-8")
    payload = {
        "info": {"version": ver, "description": pad_text},
        "urls": urls_list,
    }
    body = json.dumps(payload).encode("utf-8")
    if out_path is not None:
        out_path.write_bytes(body)
    else:
        sys.stdout.buffer.write(body)
    sys.exit(0)

# Wheel download
if url.startswith("https://files.pythonhosted.org/"):
    fname = url.rsplit("/", 1)[-1]
    src = root / "wheels" / fname
    if not src.exists():
        sys.exit(22)
    data = src.read_bytes()
    if tenv("TEST_TAMPER_WHEEL") == "1":
        data = data + b"TAMPERED"
    if out_path is not None:
        out_path.write_bytes(data)
    else:
        sys.stdout.buffer.write(data)
    sys.exit(0)

sys.exit(22)
'''


def install_fast_shims(root: Path, real_python: str) -> None:
    """Install tiny /bin/sh shims for hot mocks (python3, systemctl, curl, sleep, etc.)."""
    mock_bin = root / "mock-bin"

    # Helper scripts for complex mocks (only invoked on venv creation & PyPI/wheel fetch)
    venv_helper = root / ".mock-venv-creator.py"
    venv_helper.write_text(
        MOCK_VENV_CREATOR.replace("__TEST_ROOT__", str(root)).replace("__REAL_PYTHON3__", real_python),
        encoding="utf-8",
    )
    venv_helper.chmod(0o755)

    curl_helper = root / ".mock-curl.py"
    curl_helper.write_text(
        MOCK_CURL_PY.replace("__TEST_ROOT__", str(root)).replace("__REAL_PYTHON3__", real_python),
        encoding="utf-8",
    )
    curl_helper.chmod(0o755)

    def write_shim(name: str, body: str) -> None:
        p = mock_bin / name
        p.write_text(body, encoding="utf-8")
        p.chmod(0o755)

    write_shim("sleep", "#!/bin/sh\nexit 0\n")

    write_shim(
        "python3",
        f"""#!/bin/sh
if [ "$1" = "-m" ] && [ "$2" = "venv" ]; then
    exec "{venv_helper}" "$@"
fi
exec "{real_python}" "$@"
""",
    )

    write_shim(
        "curl",
        f"""#!/bin/sh
ROOT="{root}"
printf 'curl %s\\n' "$*" >> "$ROOT/commands"
url=""
has_w=0
for a in "$@"; do
    case "$a" in
        http://*|https://*) url="$a" ;;
        -w) has_w=1 ;;
    esac
done
case "$url" in
    http://127.*|http://\\[::1\\]*)
        if [ -f "$ROOT/.af-test-env.sh" ]; then . "$ROOT/.af-test-env.sh"; fi
        if [ "$TEST_FAILURE" = "readiness" ]; then
            exit 7
        fi
        if [ "$has_w" = "1" ]; then
            printf '200'
        else
            printf '<html>copyparty</html>'
        fi
        exit 0
        ;;
esac
exec "{curl_helper}" "$@"
""",
    )

    write_shim(
        "systemctl",
        f"""#!/bin/sh
ROOT="{root}"
printf 'systemctl %s\\n' "$*" >> "$ROOT/commands"
if [ -f "$ROOT/.af-test-env.sh" ]; then . "$ROOT/.af-test-env.sh"; fi
STATE="$ROOT/systemd-state"
mkdir -p "$STATE"
action=""
unit=""
quiet=0
now=0
for a in "$@"; do
    case "$a" in
        --) continue ;;
        --quiet) quiet=1; continue ;;
        --now) now=1; continue ;;
        -*) continue ;;
    esac
    if [ -z "$action" ]; then
        action="$a"
    else
        case "$a" in
            *.service) unit="$a" ;;
            af-copyparty) unit="af-copyparty.service" ;;
        esac
    fi
done
active_flag="$STATE/$unit.active"
enabled_flag="$STATE/$unit.enabled"
case "$action" in
    daemon-reload|reset-failed) exit 0 ;;
    is-active)
        if [ -f "$active_flag" ]; then
            [ "$quiet" = "1" ] || echo active
            exit 0
        fi
        [ "$quiet" = "1" ] || echo inactive
        exit 3
        ;;
    is-enabled)
        if [ -f "$enabled_flag" ]; then
            [ "$quiet" = "1" ] || echo enabled
            exit 0
        fi
        [ "$quiet" = "1" ] || echo disabled
        exit 1
        ;;
    show)
        load_state=not-found
        [ -f "$ROOT/etc/systemd/system/$unit" ] && load_state=loaded
        if [ -f "$active_flag" ]; then astate=active; sstate=running; pid=4242; else astate=inactive; sstate=dead; pid=0; fi
        if [ -f "$enabled_flag" ]; then ustate=enabled; else ustate=disabled; fi
        printf 'LoadState=%s\\nActiveState=%s\\nSubState=%s\\nMainPID=%s\\nUnitFileState=%s\\n' "$load_state" "$astate" "$sstate" "$pid" "$ustate"
        exit 0
        ;;
    enable)
        : > "$enabled_flag"
        [ "$now" = "1" ] && : > "$active_flag"
        exit 0
        ;;
    disable)
        rm -f "$enabled_flag"
        exit 0
        ;;
    stop)
        rm -f "$active_flag"
        exit 0
        ;;
    start|restart)
        if [ "$action" = "restart" ] && [ "$TEST_FAILURE" = "restart" ]; then
            if [ "$TEST_FAILURE_ONCE" = "1" ]; then
                if [ ! -f "$STATE/.restart-failed-once" ]; then
                    : > "$STATE/.restart-failed-once"
                    exit 1
                fi
            else
                exit 1
            fi
        fi
        : > "$active_flag"
        exit 0
        ;;
esac
exit 0
""",
    )

    write_shim(
        "apt-get",
        f"""#!/bin/sh
printf 'apt-get %s\\n' "$*" >> "{root}/commands"
if [ "$1" = "install" ]; then
    for a in "$@"; do
        case "$a" in
            install|-*) ;;
            *) printf '%s\\n' "$a" >> "{root}/apt-installed" ;;
        esac
    done
fi
exit 0
""",
    )

    for simple_cmd in ("chown", "pkill"):
        write_shim(
            simple_cmd,
            f"""#!/bin/sh
printf '{simple_cmd} %s\\n' "$*" >> "{root}/commands"
exit 0
""",
        )

    write_shim(
        "runuser",
        f"""#!/bin/sh
ROOT="{root}"
printf 'runuser %s\\n' "$*" >> "$ROOT/commands"
if [ "$1" != "-u" ] || [ -z "$2" ] || [ "$3" != "--" ]; then
    echo "Mock runuser: unexpected arguments: $*" >&2
    exit 2
fi
user="$2"
shift 3
if [ ! -f "$ROOT/users/$user" ]; then
    echo "Mock runuser: unknown user $user" >&2
    exit 1
fi
scratch_root="$ROOT/var/tmp/af-scratch"
for arg in "$@"; do
    case "$arg" in
        "$scratch_root"*|*"=$scratch_root"*)
            echo "Mock runuser: path inside root-only scratch dir: $arg" >&2
            exit 13
            ;;
    esac
done
exec "$@"
""",
    )

    write_shim(
        "useradd",
        f"""#!/bin/sh
printf 'useradd %s\\n' "$*" >> "{root}/commands"
last=""
for a in "$@"; do last="$a"; done
mkdir -p "{root}/users"
echo present > "{root}/users/$last"
exit 0
""",
    )

    write_shim(
        "userdel",
        f"""#!/bin/sh
printf 'userdel %s\\n' "$*" >> "{root}/commands"
last=""
for a in "$@"; do last="$a"; done
rm -f "{root}/users/$last"
exit 0
""",
    )

    write_shim(
        "groupdel",
        f"""#!/bin/sh
printf 'groupdel %s\\n' "$*" >> "{root}/commands"
last=""
for a in "$@"; do last="$a"; done
rm -f "{root}/groups/$last"
exit 0
""",
    )

    write_shim(
        "id",
        f"""#!/bin/sh
printf 'id %s\\n' "$*" >> "{root}/commands"
if [ "$1" = "-u" ] && [ "$#" -eq 1 ]; then
    echo 0
    exit 0
fi
if [ "$1" = "-u" ] && [ "$#" -ge 2 ]; then
    last=""
    for a in "$@"; do last="$a"; done
    if [ -f "{root}/users/$last" ]; then
        echo 999
        exit 0
    fi
    exit 1
fi
echo 'uid=0(root) gid=0(root)'
exit 0
""",
    )

    write_shim(
        "getent",
        f"""#!/bin/sh
printf 'getent %s\\n' "$*" >> "{root}/commands"
db="$1"
name="$2"
if [ "$db" = "passwd" ] && [ -f "{root}/users/$name" ]; then
    echo "$name:x:999:999::/var/lib/$name:/usr/sbin/nologin"
    exit 0
fi
if [ "$db" = "group" ] && [ -f "{root}/users/$name" ]; then
    echo "$name:x:999:"
    exit 0
fi
exit 2
""",
    )


@unittest.skipUnless(os.name == "posix" and shutil.which("bash"), "Requires Linux Bash")
class CopypartyInstallerTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory(prefix="af-copyparty-test-", dir="/var/tmp")
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)

        for rel in (
            "mock-bin",
            "opt/AetherFlow/packages",
            "etc/systemd/system",
            "var/backups",
            "var/log/aetherflow",
            "var/tmp",
            "install",
            "wheels",
            "users",
            "groups",
            "root-home",
        ):
            (self.root / rel).mkdir(parents=True, exist_ok=True)

        # Stage real common.sh + lib/*.sh and rebase absolute paths into disposable root.
        stage_common_sh_into(self.root / "opt/AetherFlow/packages")
        replacements = [
            ("/var/log/aetherflow/install-", f"{self.root}/var/log/aetherflow/install-"),
            ("/var/log/aetherflow/install.log", f"{self.root}/var/log/aetherflow/install.log"),
            ("/var/log/aetherflow/remove-", f"{self.root}/var/log/aetherflow/remove-"),
            *[
                (prefix, str(self.root) + prefix)
                for prefix in ("/opt/", "/var/", "/etc/", "/run/", "/install", "/home/")
            ],
        ]
        for sh_file in (self.root / "opt/AetherFlow/packages").rglob("*.sh"):
            rebased = replace_paths_once(sh_file.read_text(encoding="utf-8"), replacements)
            rebased = rebased.replace(
                'export PATH="/usr/local/nodejs/bin:',
                f'export PATH="{self.root}/mock-bin:/usr/local/nodejs/bin:',
            )
            rebased = rebased.replace('if [[ $EUID -ne 0 ]]; then', 'if false; then')
            rebased = rebased.replace('if [[ "$EUID" -ne 0 ]]; then', 'if false; then')
            rebased = rebased.replace('if [[ "${EUID:-$(id -u)}" -ne 0 ]]; then', 'if false; then')
            sh_file.write_text(rebased, encoding="utf-8")

        # Write >350 KB PyPI description padding file + fake copyparty CLI template
        (self.root / ".pypi-desc-pad.txt").write_text(PYPI_DESCRIPTION_PAD, encoding="utf-8")
        (self.root / ".fake-copyparty-entry.tmpl").write_text(
            FAKE_COPYPARTY_ENTRY.replace("__TEST_ROOT__", str(self.root)),
            encoding="utf-8",
        )

        # Pre-generate valid fake wheels for 1.20.29 and 1.20.30
        self.wheels_index = {}
        for ver in ("1.20.29", "1.20.30"):
            fname = f"copyparty-{ver}-py3-none-any.whl"
            _, digest = build_fake_wheel(self.root / "wheels" / fname, ver)
            self.wheels_index[ver] = {"filename": fname, "sha256": digest}
        (self.root / "pypi-wheels.json").write_text(json.dumps(self.wheels_index), encoding="utf-8")

        install_fast_shims(self.root, sys.executable)

        # Hermetic allowlisted child environment (never inherit full os.environ).
        base_path = os.environ.get("PATH", "/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin")
        self.env = {
            "PATH": f"{self.root}/mock-bin:{base_path}",
            "HOME": str(self.root / "root-home"),
            "LANG": "C.UTF-8",
            "LC_ALL": "C",
            "TMPDIR": str(self.root / "var/tmp"),
            "TEST_ROOT": str(self.root),
            "LOCK_DIR": str(self.root / "install"),
            "AF_JOB_SCRATCH_ROOT": str(self.root / "var/tmp/af-scratch"),
            "AF_RECOVERY_ROOT": str(self.root / "var/backups/aetherflow-recovery"),
            "AF_CERTBOT_SYNC_BIN": str(self.root / "nonexistent-certbot-sync"),
            "AETHERFLOW_SKIP_ENV_FILES": "1",
            "AETHERFLOW_MASTER_CREDS_FILE": str(self.root / "var/lib/aetherflow/.master.creds"),
            "AF_READINESS_ATTEMPTS": "2",
            "MASTER_USER": "aetheradmin",
            "MASTER_PASS": "InitMasterPass!99",
        }
        self.app_dir = self.root / "opt/copyparty"
        self.venv_dir = self.app_dir / "venv"
        self.data_dir = self.root / "var/lib/copyparty"
        self.files_dir = self.data_dir / "files"
        self.hist_dir = self.data_dir / "hist"
        self.xdg_dir = self.data_dir / ".config"
        self.config_dir = self.root / "etc/copyparty"
        self.config_file = self.config_dir / "copyparty.conf"
        self.unit_file = self.root / "etc/systemd/system/af-copyparty.service"
        self.lock_file = self.root / "install/.copyparty.lock"
        self.retained_file = self.root / "install/.copyparty.retained"
        self.install_log = self.root / "var/log/aetherflow/install-copyparty.log"

    def run_script(self, action="install", **extra_env):
        replacements = [
            ("/var/log/aetherflow/install-", f"{self.root}/var/log/aetherflow/install-"),
            ("/var/log/aetherflow/install.log", f"{self.root}/var/log/aetherflow/install.log"),
            ("/var/log/aetherflow/remove-", f"{self.root}/var/log/aetherflow/remove-"),
            *[
                (prefix, str(self.root) + prefix)
                for prefix in ("/opt/", "/var/", "/etc/", "/run/", "/install", "/home/")
            ],
        ]
        src_path = ROOT / f"packages/package/{action}/{action}package-copyparty"
        rebased = replace_paths_once(src_path.read_text(encoding="utf-8"), replacements)
        if action == "install":
            rebased = rebased.replace(
                'COPYPARTY_FALLBACK_WHEEL_SHA256="688bbb0e0452409a3e4f165f7e8aba126ea3cb57bf82866366ee9d0f6c5f4d71"',
                f'COPYPARTY_FALLBACK_WHEEL_SHA256="{self.wheels_index["1.20.29"]["sha256"]}"',
            )
        script_dir = self.root / f"opt/AetherFlow/packages/package/{action}"
        script_dir.mkdir(parents=True, exist_ok=True)
        script = script_dir / f"{action}package-copyparty"
        script.write_text(rebased, encoding="utf-8")
        script.chmod(0o755)

        run_env = {**self.env, **extra_env}
        test_vars = {k: v for k, v in run_env.items() if k.startswith("TEST_")}
        (self.root / ".af-test-env.json").write_text(json.dumps(test_vars), encoding="utf-8")
        sh_lines = [
            f"{k}='{str(v).replace(chr(39), '')}'"
            for k, v in test_vars.items()
            if re.fullmatch(r"TEST_[A-Z0-9_]+", k)
        ]
        (self.root / ".af-test-env.sh").write_text("\n".join(sh_lines) + "\n", encoding="utf-8")
        (self.root / "systemd-state/.restart-failed-once").unlink(missing_ok=True)
        return subprocess.run(
            ["bash", str(script)],
            env=run_env,
            cwd=str(self.root),
            capture_output=True,
            text=True,
            timeout=120,
        )

    def install(self, **extra_env):
        res = self.run_script("install", **extra_env)
        self.assertEqual(res.returncode, 0, f"STDOUT:\n{res.stdout}\nSTDERR:\n{res.stderr}\nLOG:\n{self.log_text()}")
        return res

    def remove(self, **extra_env):
        res = self.run_script("remove", **extra_env)
        self.assertEqual(res.returncode, 0, f"STDOUT:\n{res.stdout}\nSTDERR:\n{res.stderr}")
        return res

    def commands(self) -> str:
        log = self.root / "commands"
        return log.read_text(encoding="utf-8") if log.exists() else ""

    def log_text(self) -> str:
        return self.install_log.read_text(encoding="utf-8") if self.install_log.exists() else ""

    def combined_output(self, res) -> str:
        return res.stdout + "\n" + res.stderr + "\n" + self.log_text()

    def test_fresh_install_port_bind_config_unit_hashing_and_checksum(self):
        res = self.install(AF_APP_PORT="18454")
        cmds = self.commands()

        # Progress milestones emitted
        self.assertIn("[PROGRESS:5]", res.stdout)
        self.assertIn("[PROGRESS:45]", res.stdout)
        self.assertIn("[PROGRESS:100]", res.stdout)

        # APT uses --no-install-recommends and drops unused python3-pip
        self.assertIn("--no-install-recommends", cmds)
        self.assertIn("python3-jinja2", cmds)
        self.assertIn("python3-pil", cmds)
        self.assertNotIn("python3-pip", cmds)

        # Venv created and wheel installed offline --no-deps --no-index
        self.assertIn("python3 -m venv --system-site-packages", cmds)
        self.assertIn("pip install --no-cache-dir --no-deps --no-index", cmds)
        # Readiness probed on configured loopback port
        self.assertIn("http://127.0.0.1:18454/", cmds)

        # Version receipt and venv shebang rewrite
        self.assertEqual((self.app_dir / ".af-version").read_text(encoding="utf-8"), "1.20.29\n")
        entry = (self.venv_dir / "bin/copyparty").read_text(encoding="utf-8")
        self.assertTrue(entry.startswith(f"#!{self.venv_dir}/bin/python\n"), entry)
        self.assertFalse(list((self.root / "opt").glob(".af-copyparty-build.*")))
        self.assertFalse(list((self.root / "var/tmp").glob("copyparty-work.*")))
        self.assertFalse(list((self.root / "var/tmp/af-scratch").glob("copyparty-work.*")))

        # Directory & file modes (0700 .config, 0600 ah-salt.txt, 0640 root:copyparty config)
        self.assertEqual(stat.S_IMODE(self.config_file.stat().st_mode), 0o640)
        self.assertIn(f"chown -h root:copyparty {self.config_file}", cmds)
        self.assertNotIn(f"chown -h copyparty:copyparty {self.config_file}", cmds)
        self.assertEqual(stat.S_IMODE(self.xdg_dir.stat().st_mode), 0o700)
        salt_file = self.xdg_dir / "copyparty/ah-salt.txt"
        self.assertTrue(salt_file.is_file())
        self.assertEqual(stat.S_IMODE(salt_file.stat().st_mode), 0o600)
        # Hasher runs unprivileged via runuser with scrubbed env and private temp dir
        self.assertIn("runuser -u copyparty -- env -i ", cmds)
        self.assertFalse(list((self.root / "var/tmp").glob("af-copyparty-hash.*")))
        # Root installer must not create iphash/fk/dk/wopi salts in .config/copyparty
        self.assertFalse((self.xdg_dir / "copyparty/iphash").exists())
        self.assertFalse((self.xdg_dir / "copyparty/fk-salt.txt").exists())

        # Config file content: name: copyparty, hashed password (default scrypt), no xff-src, no e2ts, no anonymous access
        cfg = self.config_file.read_text(encoding="utf-8")
        self.assertIn("  name: copyparty\n", cfg)
        self.assertIn("  i: 127.0.0.1\n", cfg)
        self.assertIn("  p: 18454\n", cfg)
        self.assertIn("  http-only\n", cfg)
        self.assertIn("  no-crt\n", cfg)
        self.assertIn("  rproxy: -1\n", cfg)
        self.assertNotIn("xff-src", cfg)
        self.assertNotIn("e2ts", cfg)
        self.assertIn("  e2dsa\n", cfg)
        self.assertIn(f"  hist: {self.hist_dir}\n", cfg)
        self.assertIn("  usernames\n", cfg)
        self.assertIn("  ah-alg: scrypt\n", cfg)
        self.assertNotIn("python3-argon2", cmds)
        self.assertIn("  no-robots\n", cfg)
        self.assertNotIn("r: *", cfg)
        self.assertNotIn("w: *", cfg)
        self.assertRegex(cfg, r"\[accounts\]\n  aetheradmin: \+[A-Za-z0-9_-]{32}\n")
        self.assertIn(f"[/]\n  {self.files_dir}\n  accs:\n    rwmda: aetheradmin\n", cfg)

        # Plaintext master password must NEVER appear in config, stdout, stderr, install log, or argv
        self.assertTrue(self.install_log.is_file() and self.install_log.stat().st_size > 0)
        self.assertNotIn("InitMasterPass!99", cfg)
        self.assertNotIn("InitMasterPass!99", res.stdout + res.stderr + self.log_text() + cmds)

        # chown must always use -h (never follow symlinks)
        for line in cmds.splitlines():
            if line.startswith("chown "):
                self.assertTrue(
                    line.startswith("chown -h ") or line.startswith("chown -hRP "),
                    f"Unsafe chown without -h: {line}",
                )

        # Systemd unit hardening and ExecStart
        unit = self.unit_file.read_text(encoding="utf-8")
        self.assertIn("User=copyparty\n", unit)
        self.assertIn("Group=copyparty\n", unit)
        self.assertIn(f"Environment=XDG_CONFIG_HOME={self.xdg_dir}\n", unit)
        self.assertIn(f"ExecStart={self.venv_dir}/bin/copyparty -c {self.config_file}\n", unit)
        self.assertIn("NoNewPrivileges=yes\n", unit)
        self.assertIn("ProtectSystem=strict\n", unit)
        self.assertIn("ProtectHome=true\n", unit)
        self.assertIn("PrivateTmp=yes\n", unit)
        self.assertIn(f"ReadWritePaths={self.data_dir}\n", unit)

        # Lock written only after readiness
        self.assertTrue(self.lock_file.exists())

    def test_default_port_fallback_ipv6_bind_and_invalid_bind_rejected(self):
        # IPv4 override
        self.install(AF_BIND_ADDRESS="127.0.0.2")
        cfg = self.config_file.read_text(encoding="utf-8")
        self.assertIn("  i: 127.0.0.2\n", cfg)
        self.assertIn("  p: 8454\n", cfg)
        self.assertIn("http://127.0.0.2:8454/", self.commands())

        # Bracketed IPv6 loopback -> canonical unbracketed ::1 in config, bracketed in probe URL
        (self.root / "commands").write_text("", encoding="utf-8")
        self.install(AF_PACKAGE_ACTION="update", AF_BIND_ADDRESS="[::1]")
        cfg = self.config_file.read_text(encoding="utf-8")
        self.assertIn("  i: ::1\n", cfg)
        self.assertIn("http://[::1]:8454/", self.commands())

        # IPv6 wildcard :: -> probes http://[::1]:8454/ (NOT 127.0.0.1)
        (self.root / "commands").write_text("", encoding="utf-8")
        self.install(AF_PACKAGE_ACTION="update", AF_BIND_ADDRESS="::")
        cfg = self.config_file.read_text(encoding="utf-8")
        self.assertIn("  i: ::\n", cfg)
        self.assertIn("http://[::1]:8454/", self.commands())
        self.assertNotIn("http://127.0.0.1:8454/", self.commands())

        # Invalid bind addresses rejected with clear reason
        for bad_bind in ("not-an-ip", "[127.0.0.1]", "999.1.2.3"):
            res = self.run_script("install", AF_BIND_ADDRESS=bad_bind)
            self.assertNotEqual(res.returncode, 0, bad_bind)
            self.assertIn("AF_BIND_ADDRESS", self.combined_output(res))

    def test_exact_target_version_install(self):
        self.install(AF_TARGET_VERSION="1.20.30")
        self.assertEqual((self.app_dir / ".af-version").read_text(encoding="utf-8"), "1.20.30\n")
        self.assertTrue(self.lock_file.exists())

    def test_update_preserves_data_bind_port_config_and_opt_in_hashed_rotation(self):
        self.install(AF_BIND_ADDRESS="127.0.0.2", AF_APP_PORT="18454")
        orig_cfg = self.config_file.read_text(encoding="utf-8")
        orig_hash_m = re.search(r"  aetheradmin: (\+[A-Za-z0-9_-]{32})\n", orig_cfg)
        self.assertIsNotNone(orig_hash_m, orig_cfg)
        orig_hash = orig_hash_m.group(1)
        orig_salt = (self.xdg_dir / "copyparty/ah-salt.txt").read_text(encoding="utf-8")

        (self.files_dir / "movie.mkv").write_text("precious-media", encoding="utf-8")
        (self.hist_dir / "up2k.db").write_text("sqlite-index-v1", encoding="utf-8")
        with self.config_file.open("a", encoding="utf-8") as fh:
            fh.write("\n[/extra]\n  /srv/extra\n  accs:\n    r: aetheradmin\n")
        cfg_with_extra_acct = self.config_file.read_text(encoding="utf-8").replace(
            f"  aetheradmin: {orig_hash}\n",
            f"  aetheradmin: {orig_hash}\n  bob: +BBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBB\n",
        )
        self.config_file.write_text(cfg_with_extra_acct, encoding="utf-8")

        # Update to 1.20.30 WITHOUT AF_APP_PORT / AF_BIND_ADDRESS: preserves 127.0.0.2:18454, hash, salt, custom sections
        (self.root / "commands").write_text("", encoding="utf-8")
        self.install(
            AF_PACKAGE_ACTION="update",
            TEST_PYPI_VERSION="1.20.30",
            MASTER_PASS="IgnoredDifferentPass",
        )
        self.assertEqual((self.app_dir / ".af-version").read_text(encoding="utf-8"), "1.20.30\n")
        self.assertEqual((self.files_dir / "movie.mkv").read_text(encoding="utf-8"), "precious-media")
        self.assertEqual((self.hist_dir / "up2k.db").read_text(encoding="utf-8"), "sqlite-index-v1")
        self.assertEqual((self.xdg_dir / "copyparty/ah-salt.txt").read_text(encoding="utf-8"), orig_salt)
        self.assertIn("http://127.0.0.2:18454/", self.commands())
        cfg = self.config_file.read_text(encoding="utf-8")
        self.assertIn("  i: 127.0.0.2\n", cfg)
        self.assertIn("  p: 18454\n", cfg)
        self.assertIn(f"  aetheradmin: {orig_hash}\n", cfg)
        self.assertIn("  bob: +BBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBB\n", cfg)
        self.assertIn("[/extra]\n", cfg)

        # AF_KEEP_EXISTING_SECRETS=1 blocks rotation even when AF_CONFIG_PASS is set
        self.install(
            AF_PACKAGE_ACTION="update",
            TEST_PYPI_VERSION="1.20.30",
            AF_KEEP_EXISTING_SECRETS="1",
            AF_CONFIG_PASS="BlockedRotationPass",
        )
        cfg = self.config_file.read_text(encoding="utf-8")
        self.assertIn(f"  aetheradmin: {orig_hash}\n", cfg)
        self.assertNotIn("BlockedRotationPass", cfg)

        # Explicit rotation + explicit AF_APP_PORT & AF_BIND_ADDRESS hashes new password & updates bind/port
        (self.root / "commands").write_text("", encoding="utf-8")
        res = self.install(
            AF_PACKAGE_ACTION="update",
            TEST_PYPI_VERSION="1.20.30",
            AF_BIND_ADDRESS="127.0.0.3",
            AF_APP_PORT="18455",
            AF_KEEP_EXISTING_SECRETS="0",
            AF_CONFIG_PASS="Rotated#Secret!77",
        )
        cfg = self.config_file.read_text(encoding="utf-8")
        self.assertIn("  i: 127.0.0.3\n", cfg)
        self.assertIn("  p: 18455\n", cfg)
        self.assertIn("http://127.0.0.3:18455/", self.commands())
        new_hash_m = re.search(r"  aetheradmin: (\+[A-Za-z0-9_-]{32})\n", cfg)
        self.assertIsNotNone(new_hash_m, cfg)
        self.assertNotEqual(new_hash_m.group(1), orig_hash)
        self.assertIn("  bob: +BBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBB\n", cfg)
        self.assertIn("[/extra]\n", cfg)
        self.assertEqual(stat.S_IMODE(self.config_file.stat().st_mode), 0o640)
        self.assertNotIn("Rotated#Secret!77", cfg)
        self.assertNotIn("Rotated#Secret!77", res.stdout + res.stderr + self.log_text() + self.commands())

    def test_update_existing_config_edge_shapes(self):
        self.install()
        # Shape 1: trailing colons, inline section comments, inline key comments, NO trailing newline at EOF
        tricky_cfg = (
            "[global]:  # main settings\n"
            "  name: copyparty\n"
            "  i: 127.0.0.9  # custom loopback\n"
            "  p: 19001  # custom port\n"
            "  usernames\n"
            "  ah-alg: scrypt\n"
            "[accounts]:  # operator accounts\n"
            "  aetheradmin: +AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA"
        )  # intentionally missing trailing newline
        self.config_file.write_text(tricky_cfg, encoding="utf-8")

        # Update without explicit port/bind: preserves 127.0.0.9:19001, no duplicate sections
        (self.root / "commands").write_text("", encoding="utf-8")
        self.install(AF_PACKAGE_ACTION="update", TEST_PYPI_VERSION="1.20.30")
        out_cfg = self.config_file.read_text(encoding="utf-8")
        self.assertEqual(out_cfg.count("[global]"), 1, out_cfg)
        self.assertEqual(out_cfg.count("[accounts]"), 1, out_cfg)
        self.assertIn("  i: 127.0.0.9  # custom loopback\n", out_cfg)
        self.assertIn("  p: 19001  # custom port\n", out_cfg)
        self.assertTrue(out_cfg.endswith("\n"))
        self.assertIn("http://127.0.0.9:19001/", self.commands())

        # Shape 2: explicit port + password rotation on trailing-colon commented sections without trailing newline
        self.config_file.write_text(tricky_cfg, encoding="utf-8")
        self.install(
            AF_PACKAGE_ACTION="update",
            TEST_PYPI_VERSION="1.20.30",
            AF_APP_PORT="19002",
            AF_KEEP_EXISTING_SECRETS="0",
            AF_CONFIG_PASS="EdgeRotated!42",
        )
        out_cfg2 = self.config_file.read_text(encoding="utf-8")
        self.assertEqual(out_cfg2.count("[global]"), 1, out_cfg2)
        self.assertEqual(out_cfg2.count("[accounts]"), 1, out_cfg2)
        self.assertIn("  p: 19002  # custom port\n", out_cfg2)
        self.assertRegex(out_cfg2, r"  aetheradmin: \+[A-Za-z0-9_-]{32}\n")
        self.assertNotIn("+AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA", out_cfg2)
        self.assertNotIn("EdgeRotated!42", out_cfg2)

        # Shape 3: [global] at EOF missing p: and missing trailing newline
        minimal_eof_cfg = "[global]:  # eof\n  i: 127.0.0.4\n  usernames"
        self.config_file.write_text(minimal_eof_cfg, encoding="utf-8")
        self.install(AF_PACKAGE_ACTION="update", TEST_PYPI_VERSION="1.20.30", AF_APP_PORT="19003")
        out_cfg3 = self.config_file.read_text(encoding="utf-8")
        self.assertIn("  usernames\n  p: 19003\n", out_cfg3)

    def test_pypi_unreachable_install_warns_fallback_and_update_fails_closed(self):
        # 1. Fresh install with unreachable PyPI falls back to pinned 1.20.29 with visible print_warn
        res = self.install(TEST_PYPI_UNREACHABLE="1")
        self.assertEqual((self.app_dir / ".af-version").read_text(encoding="utf-8"), "1.20.29\n")
        self.assertIn("[WARN]", res.stdout + res.stderr)
        self.assertIn("falling back to pinned copyparty 1.20.29", self.combined_output(res))

        # 2. Update with unreachable PyPI fails closed BEFORE stopping service unless AF_ALLOW_RELEASE_FALLBACK=1
        (self.root / "commands").write_text("", encoding="utf-8")
        res_upd = self.run_script("install", AF_PACKAGE_ACTION="update", TEST_PYPI_UNREACHABLE="1")
        self.assertNotEqual(res_upd.returncode, 0)
        self.assertIn("AF_ALLOW_RELEASE_FALLBACK=1", self.combined_output(res_upd))
        self.assertNotIn("systemctl stop", self.commands())
        self.assertTrue((self.root / "systemd-state/af-copyparty.service.active").exists())

        # 3. Update with AF_ALLOW_RELEASE_FALLBACK=1 proceeds with warning
        res_fb = self.install(
            AF_PACKAGE_ACTION="update",
            TEST_PYPI_UNREACHABLE="1",
            AF_ALLOW_RELEASE_FALLBACK="1",
        )
        self.assertIn("[WARN]", res_fb.stdout + res_fb.stderr)

        # 4. Update where only the latest-release endpoint fails (pinned metadata reachable) is gated too
        (self.root / "commands").write_text("", encoding="utf-8")
        res_half = self.run_script("install", AF_PACKAGE_ACTION="update", TEST_PYPI_LATEST_UNREACHABLE="1")
        self.assertNotEqual(res_half.returncode, 0)
        self.assertIn("AF_ALLOW_RELEASE_FALLBACK=1", self.combined_output(res_half))
        self.assertNotIn("systemctl stop", self.commands())

    def test_wheel_selection_skips_yanked_and_rejects_bad_tag_or_host(self):
        # 1. Skips yanked wheel and picks valid non-yanked py3-none-any wheel
        self.install(TEST_PYPI_YANKED_FIRST="1")
        self.assertEqual((self.app_dir / ".af-version").read_text(encoding="utf-8"), "1.20.29\n")

        # 2. Only yanked wheel -> fails with reason
        res_yank = self.run_script("install", AF_PACKAGE_ACTION="update", TEST_PYPI_ONLY_YANKED="1")
        self.assertNotEqual(res_yank.returncode, 0)
        self.assertIn("non-yanked", self.combined_output(res_yank))

        # 3. Non py3-none-any wheel -> fails with reason
        res_tag = self.run_script("install", AF_PACKAGE_ACTION="update", TEST_PYPI_NON_PY3_WHEEL="1")
        self.assertNotEqual(res_tag.returncode, 0)
        self.assertIn("py3-none-any", self.combined_output(res_tag))

        # 4. Wheel hosted outside files.pythonhosted.org -> fails with reason
        res_host = self.run_script("install", AF_PACKAGE_ACTION="update", TEST_PYPI_BAD_HOST="1")
        self.assertNotEqual(res_host.returncode, 0)
        self.assertIn("files.pythonhosted.org", self.combined_output(res_host))

    def test_jinja2_missing_and_pip_failure_fail_before_stopping_service(self):
        self.install(TEST_PYPI_VERSION="1.20.29")

        # 1. Jinja2 missing in staged venv
        (self.root / "commands").write_text("", encoding="utf-8")
        res_j = self.run_script(
            "install",
            AF_PACKAGE_ACTION="update",
            TEST_PYPI_VERSION="1.20.30",
            TEST_FAIL_JINJA2="1",
        )
        self.assertNotEqual(res_j.returncode, 0)
        self.assertIn("Jinja2", self.combined_output(res_j))
        self.assertNotIn("systemctl stop", self.commands())
        self.assertEqual((self.app_dir / ".af-version").read_text(encoding="utf-8"), "1.20.29\n")
        self.assertTrue((self.root / "systemd-state/af-copyparty.service.active").exists())

        # 2. pip wheel install failure
        (self.root / "commands").write_text("", encoding="utf-8")
        res_p = self.run_script(
            "install",
            AF_PACKAGE_ACTION="update",
            TEST_PYPI_VERSION="1.20.30",
            TEST_FAILURE="pip",
        )
        self.assertNotEqual(res_p.returncode, 0)
        self.assertIn("virtualenv", self.combined_output(res_p))
        self.assertNotIn("systemctl stop", self.commands())
        self.assertEqual((self.app_dir / ".af-version").read_text(encoding="utf-8"), "1.20.29\n")
        self.assertTrue((self.root / "systemd-state/af-copyparty.service.active").exists())

    def test_downgrade_blocked_before_stopping_service(self):
        self.install(TEST_PYPI_VERSION="1.20.30")
        (self.root / "commands").write_text("", encoding="utf-8")
        res = self.run_script("install", AF_PACKAGE_ACTION="update", AF_TARGET_VERSION="1.20.29")
        self.assertNotEqual(res.returncode, 0)
        self.assertIn("downgrade", self.combined_output(res).lower())
        self.assertNotIn("systemctl stop", self.commands())
        self.assertEqual((self.app_dir / ".af-version").read_text(encoding="utf-8"), "1.20.30\n")
        self.assertTrue((self.root / "systemd-state/af-copyparty.service.active").exists())

    def test_symlink_inside_data_dir_refused_without_touching_target(self):
        self.install(TEST_PYPI_VERSION="1.20.29")
        outside = self.root / "outside-target-etc"
        outside.mkdir(mode=0o755)
        os.chmod(outside, 0o755)
        (outside / "sentinel").write_text("untouched", encoding="utf-8")

        for subdir_name in ("files", "hist", ".config"):
            subpath = self.data_dir / subdir_name
            backup_real = self.root / f"saved-{subdir_name}"
            if backup_real.exists():
                shutil.rmtree(backup_real)
            shutil.move(str(subpath), str(backup_real))
            subpath.symlink_to(outside)

            (self.root / "commands").write_text("", encoding="utf-8")
            res = self.run_script("install", AF_PACKAGE_ACTION="update", TEST_PYPI_VERSION="1.20.30")
            self.assertNotEqual(res.returncode, 0, f"Expected symlink failure for {subdir_name}")
            self.assertIn("symlink", self.combined_output(res).lower())
            # Outside target must retain exact original mode and never be passed to chown
            self.assertEqual(stat.S_IMODE(outside.stat().st_mode), 0o755)
            self.assertEqual((outside / "sentinel").read_text(encoding="utf-8"), "untouched")
            for line in self.commands().splitlines():
                if line.startswith("chown "):
                    self.assertNotIn(str(subpath), line)
                    self.assertNotIn(str(outside), line)
            # Service restored active because failure occurred before mutation
            self.assertTrue((self.root / "systemd-state/af-copyparty.service.active").exists())

            # Restore real subdir for next loop iteration
            subpath.unlink()
            shutil.move(str(backup_real), str(subpath))

    def test_bad_username_and_bad_password_rejected(self):
        for bad_user in ("*", "@admins", "admin,guest", "admin:pass", "bad user", "user#1", "a" * 65):
            res = self.run_script("install", AF_CONFIG_USER=bad_user)
            self.assertNotEqual(res.returncode, 0, f"Should reject username {bad_user!r}")
            self.assertIn("username", self.combined_output(res).lower())
            self.assertFalse(self.config_file.exists())
            self.assertFalse(self.lock_file.exists())

        for bad_pass in (" leading", "trailing ", "line1\nline2", "p" * 260):
            res = self.run_script("install", AF_CONFIG_PASS=bad_pass)
            self.assertNotEqual(res.returncode, 0, f"Should reject password {bad_pass!r}")
            self.assertIn("password", self.combined_output(res).lower())
            self.assertFalse(self.config_file.exists())
            self.assertFalse(self.lock_file.exists())

        # Password containing '#' is safe on fresh hashed install (hashed to +...)
        self.install(AF_CONFIG_PASS="Valid#Hash!Pass99")
        cfg = self.config_file.read_text(encoding="utf-8")
        self.assertNotIn("Valid#Hash!Pass99", cfg)
        self.assertRegex(cfg, r"  aetheradmin: \+[A-Za-z0-9_-]{32}\n")

        # Legacy unhashed config (no ah-alg): rotating to a valid password works via fd (not AF_COPYPARTY_CRED env)
        legacy_cfg = (
            "[global]\n"
            "  i: 127.0.0.1\n"
            "  p: 8454\n"
            "  usernames\n"
            "\n"
            "[accounts]\n"
            "  aetheradmin: OldLegacyPass\n"
        )
        self.config_file.write_text(legacy_cfg, encoding="utf-8")
        res_ok_legacy = self.install(
            AF_PACKAGE_ACTION="update",
            AF_KEEP_EXISTING_SECRETS="0",
            AF_CONFIG_PASS="SafeLegacyPass99",
        )
        self.assertIn("  aetheradmin: SafeLegacyPass99\n", self.config_file.read_text(encoding="utf-8"))
        self.assertNotIn("SafeLegacyPass99", res_ok_legacy.stdout + res_ok_legacy.stderr + self.log_text() + self.commands())

        # Legacy unhashed config (no ah-alg): rotating to a password containing '#' fails closed
        self.config_file.write_text(legacy_cfg, encoding="utf-8")
        res_hash_legacy = self.run_script(
            "install",
            AF_PACKAGE_ACTION="update",
            AF_KEEP_EXISTING_SECRETS="0",
            AF_CONFIG_PASS="Bad#LegacyPass",
        )
        self.assertNotEqual(res_hash_legacy.returncode, 0)
        self.assertIn("#", self.combined_output(res_hash_legacy))

        # Legacy unhashed config: forced rotation from the shared master password is refused
        # (the config is readable by the service user, so the master password must not land there).
        self.config_file.write_text(legacy_cfg, encoding="utf-8")
        res_master_legacy = self.run_script(
            "install",
            AF_PACKAGE_ACTION="update",
            AF_KEEP_EXISTING_SECRETS="0",
            AF_FORCE_PASSWORD_ROTATION="1",
        )
        self.assertNotEqual(res_master_legacy.returncode, 0)
        self.assertIn("Refusing to write the AetherFlow master password in plaintext", self.combined_output(res_master_legacy))
        self.assertIn("  aetheradmin: OldLegacyPass\n", self.config_file.read_text(encoding="utf-8"))

    def test_checksum_mismatch_and_missing_digest_fail_closed_without_lock(self):
        # 1. Tampered wheel bytes on fresh install
        res = self.run_script("install", TEST_TAMPER_WHEEL="1")
        self.assertNotEqual(res.returncode, 0)
        self.assertIn("sha-256", self.combined_output(res).lower())
        self.assertFalse(self.lock_file.exists())
        self.assertFalse(self.app_dir.exists())
        self.assertFalse(self.config_dir.exists())
        self.assertFalse(self.data_dir.exists())
        self.assertFalse(self.unit_file.exists())

        # 2. Missing SHA-256 digest in PyPI JSON
        res2 = self.run_script("install", TEST_MISSING_SHA256="1")
        self.assertNotEqual(res2.returncode, 0)
        self.assertIn("sha-256", self.combined_output(res2).lower())
        self.assertFalse(self.lock_file.exists())
        self.assertFalse(self.app_dir.exists())

        # 3. Tampered wheel on update must fail before stopping the running service
        self.install(TEST_PYPI_VERSION="1.20.29")
        (self.root / "commands").write_text("", encoding="utf-8")
        res3 = self.run_script(
            "install",
            AF_PACKAGE_ACTION="update",
            TEST_PYPI_VERSION="1.20.30",
            TEST_TAMPER_WHEEL="1",
        )
        self.assertNotEqual(res3.returncode, 0)
        self.assertIn("sha-256", self.combined_output(res3).lower())
        self.assertNotIn("systemctl stop", self.commands())
        self.assertEqual((self.app_dir / ".af-version").read_text(encoding="utf-8"), "1.20.29\n")
        self.assertTrue((self.root / "systemd-state/af-copyparty.service.active").exists())

    def test_readiness_and_restart_failures_rollback_fresh_and_update_with_selective_hist_snapshot(self):
        # 1. Fresh install fails readiness -> clean rollback including newly created /etc/copyparty and /var/lib/copyparty
        res = self.run_script("install", TEST_FAILURE="readiness")
        self.assertNotEqual(res.returncode, 0)
        self.assertIn("readiness", self.combined_output(res).lower())
        self.assertFalse(self.lock_file.exists())
        self.assertFalse(self.app_dir.exists())
        self.assertFalse(self.config_dir.exists())
        self.assertFalse(self.data_dir.exists())
        self.assertFalse(self.unit_file.exists())
        self.assertFalse((self.root / "systemd-state/af-copyparty.service.active").exists())

        # 2. Fresh install fails systemctl restart -> clean rollback of all created dirs
        res_r = self.run_script("install", TEST_FAILURE="restart")
        self.assertNotEqual(res_r.returncode, 0)
        self.assertIn("restart", self.combined_output(res_r).lower())
        self.assertFalse(self.lock_file.exists())
        self.assertFalse(self.app_dir.exists())
        self.assertFalse(self.config_dir.exists())
        self.assertFalse(self.data_dir.exists())
        self.assertFalse(self.unit_file.exists())

        # 3. Update from 1.20.29 -> 1.20.30 fails readiness -> restores 1.20.29, config, hist DB/snap, .config sessions/salt
        #    while never copying th/ thumbnails or ac/ transcodes into recovery backup
        self.install(TEST_PYPI_VERSION="1.20.29", AF_APP_PORT="18454")
        vol_hist = self.hist_dir / "vol0"
        vol_hist.mkdir(parents=True, exist_ok=True)
        (vol_hist / "up2k.db").write_text("db-v1", encoding="utf-8")
        (vol_hist / "up2k.snap").write_text("snap-v1", encoding="utf-8")
        (vol_hist / "th").mkdir(parents=True, exist_ok=True)
        (vol_hist / "th/thumb.jpg").write_text("thumb-bytes", encoding="utf-8")
        (self.hist_dir / "ac").mkdir(parents=True, exist_ok=True)
        (self.hist_dir / "ac/audio.opus").write_text("transcode-bytes", encoding="utf-8")
        (self.xdg_dir / "copyparty/sessions.db").write_text("sessions-v1", encoding="utf-8")
        prev_salt = (self.xdg_dir / "copyparty/ah-salt.txt").read_text(encoding="utf-8")
        prev_cfg = self.config_file.read_text(encoding="utf-8")
        prev_unit = self.unit_file.read_text(encoding="utf-8")

        res2 = self.run_script(
            "install",
            AF_PACKAGE_ACTION="update",
            TEST_PYPI_VERSION="1.20.30",
            AF_APP_PORT="18459",
            TEST_FAILURE="readiness",
        )
        self.assertNotEqual(res2.returncode, 0)
        self.assertIn("readiness", self.combined_output(res2).lower())
        self.assertEqual((self.app_dir / ".af-version").read_text(encoding="utf-8"), "1.20.29\n")
        self.assertEqual(self.config_file.read_text(encoding="utf-8"), prev_cfg)
        self.assertEqual(self.unit_file.read_text(encoding="utf-8"), prev_unit)
        self.assertEqual((vol_hist / "up2k.db").read_text(encoding="utf-8"), "db-v1")
        self.assertEqual((vol_hist / "up2k.snap").read_text(encoding="utf-8"), "snap-v1")
        self.assertEqual((vol_hist / "th/thumb.jpg").read_text(encoding="utf-8"), "thumb-bytes")
        self.assertEqual((self.hist_dir / "ac/audio.opus").read_text(encoding="utf-8"), "transcode-bytes")
        self.assertEqual((self.xdg_dir / "copyparty/sessions.db").read_text(encoding="utf-8"), "sessions-v1")
        self.assertEqual((self.xdg_dir / "copyparty/ah-salt.txt").read_text(encoding="utf-8"), prev_salt)
        self.assertTrue((self.root / "systemd-state/af-copyparty.service.active").exists())

        # 4. Update fails restart completely (incomplete rollback preserves recovery backup):
        #    verify preserved recovery backup contains up2k.db & up2k.snap + .config, NOT th/, ac/, or files/
        res_inc = self.run_script(
            "install",
            AF_PACKAGE_ACTION="update",
            TEST_PYPI_VERSION="1.20.30",
            AF_APP_PORT="18460",
            TEST_FAILURE="restart",
        )
        self.assertNotEqual(res_inc.returncode, 0)
        self.assertIn("restart", self.combined_output(res_inc).lower())
        recovery_dirs = list((self.root / "var/backups/aetherflow-recovery").glob("af-copyparty-*"))
        self.assertEqual(len(recovery_dirs), 1, recovery_dirs)
        rec = recovery_dirs[0]
        self.assertTrue((rec / "hist-db/vol0/up2k.db").is_file())
        self.assertTrue((rec / "hist-db/vol0/up2k.snap").is_file())
        self.assertFalse(list(rec.rglob("thumb.jpg")))
        self.assertFalse(list(rec.rglob("audio.opus")))
        self.assertFalse((rec / "hist-db/vol0/th").exists())
        self.assertFalse((rec / "hist-db/ac").exists())
        self.assertTrue(list(rec.rglob("sessions.db")))
        shutil.rmtree(rec)

        # Restore active state for clean restart-once rollback check
        (self.root / "systemd-state/af-copyparty.service.active").touch()
        res3 = self.run_script(
            "install",
            AF_PACKAGE_ACTION="update",
            TEST_PYPI_VERSION="1.20.30",
            AF_APP_PORT="18461",
            TEST_FAILURE="restart",
            TEST_FAILURE_ONCE="1",
        )
        self.assertNotEqual(res3.returncode, 0)
        self.assertIn("restart", self.combined_output(res3).lower())
        self.assertEqual((self.app_dir / ".af-version").read_text(encoding="utf-8"), "1.20.29\n")
        self.assertEqual(self.config_file.read_text(encoding="utf-8"), prev_cfg)
        self.assertEqual((self.xdg_dir / "copyparty/sessions.db").read_text(encoding="utf-8"), "sessions-v1")
        self.assertTrue((self.root / "systemd-state/af-copyparty.service.active").exists())

    def test_reinstall_retained_uninstall_and_explicit_delete_data_purge(self):
        self.install()
        orig_cfg = self.config_file.read_text(encoding="utf-8")
        (self.files_dir / "archive.zip").write_text("user-upload", encoding="utf-8")
        (self.hist_dir / "up2k.db").write_text("index-data", encoding="utf-8")
        (self.xdg_dir / "copyparty/sessions.db").write_text("sessions-keep", encoding="utf-8")
        backup_dir = self.root / "var/backups/aetherflow-copyparty.old"
        backup_dir.mkdir(parents=True)
        (backup_dir / "snap").write_text("old-snap", encoding="utf-8")
        recovery_dir = self.root / "var/backups/aetherflow-recovery/af-copyparty-stale123"
        recovery_dir.mkdir(parents=True)
        (recovery_dir / "marker").write_text("old-recovery", encoding="utf-8")

        # Customize files/ mode before update/reinstall to verify NIT 9: installer preserves existing files/ mode & owner
        os.chmod(self.files_dir, 0o770)
        (self.root / "commands").write_text("", encoding="utf-8")

        # Reinstall (runner contract: AF_KEEP_EXISTING_SECRETS=1 + AF_APP_PORT) preserves data, config, and files/ mode
        self.install(
            AF_PACKAGE_ACTION="reinstall",
            AF_KEEP_EXISTING_SECRETS="1",
            AF_APP_PORT="8454",
            MASTER_PASS="ShouldNotOverwrite",
        )
        self.assertEqual(self.config_file.read_text(encoding="utf-8"), orig_cfg)
        self.assertEqual((self.files_dir / "archive.zip").read_text(encoding="utf-8"), "user-upload")
        self.assertEqual(stat.S_IMODE(self.files_dir.stat().st_mode), 0o770)
        for line in self.commands().splitlines():
            if line.startswith("chown "):
                self.assertNotIn(str(self.files_dir), line)

        # Retained uninstall (default DELETE_DATA=false)
        res = self.remove(DELETE_DATA="false")
        self.assertIn("[PROGRESS:100]", res.stdout)
        self.assertFalse(self.unit_file.exists())
        self.assertFalse(self.app_dir.exists())
        self.assertFalse(self.lock_file.exists())
        self.assertTrue(self.retained_file.exists())
        self.assertTrue((self.files_dir / "archive.zip").exists())
        self.assertTrue((self.hist_dir / "up2k.db").exists())
        self.assertTrue((self.xdg_dir / "copyparty/sessions.db").exists())
        self.assertTrue(self.config_file.exists())
        self.assertTrue(backup_dir.exists())
        self.assertTrue(recovery_dir.exists())
        self.assertTrue((self.root / "users/copyparty").exists())

        # Failed reinstall after retained uninstall must NOT delete retained config or user data
        res_fail = self.run_script("install", TEST_FAILURE="readiness")
        self.assertNotEqual(res_fail.returncode, 0)
        self.assertTrue(self.config_file.exists())
        self.assertEqual((self.files_dir / "archive.zip").read_text(encoding="utf-8"), "user-upload")
        self.assertEqual((self.hist_dir / "up2k.db").read_text(encoding="utf-8"), "index-data")
        self.assertEqual((self.xdg_dir / "copyparty/sessions.db").read_text(encoding="utf-8"), "sessions-keep")

        # Runner-style install over retained config with AF_PASS set (AF_KEEP_EXISTING_SECRETS=0, AF_PASS=...)
        # must preserve the existing admin hash and NOT silently rotate to AF_PASS.
        self.install(
            AF_PACKAGE_ACTION="install",
            AF_KEEP_EXISTING_SECRETS="0",
            AF_PASS="AmbientRunnerPanelPass!99",
            AF_APP_PORT="8454",
        )
        self.assertTrue(self.lock_file.exists())
        self.assertFalse(self.retained_file.exists())
        self.assertEqual(self.config_file.read_text(encoding="utf-8"), orig_cfg)
        self.assertEqual((self.files_dir / "archive.zip").read_text(encoding="utf-8"), "user-upload")
        self.assertEqual(stat.S_IMODE(self.files_dir.stat().st_mode), 0o770)

        # Explicit AF_FORCE_PASSWORD_ROTATION=1 with AF_PASS rotates the admin hash
        self.install(
            AF_PACKAGE_ACTION="update",
            AF_KEEP_EXISTING_SECRETS="0",
            AF_FORCE_PASSWORD_ROTATION="1",
            AF_PASS="ForcedRotatedPass!88",
            AF_APP_PORT="8454",
        )
        self.assertNotEqual(self.config_file.read_text(encoding="utf-8"), orig_cfg)
        self.assertNotIn("ForcedRotatedPass!88", self.config_file.read_text(encoding="utf-8"))

        # Explicit DELETE_DATA=true purge removes everything including data, config, backups, recovery backups, and user
        res2 = self.remove(DELETE_DATA="true")
        self.assertIn("[PROGRESS:100]", res2.stdout)
        self.assertFalse(self.unit_file.exists())
        self.assertFalse(self.app_dir.exists())
        self.assertFalse(self.data_dir.exists())
        self.assertFalse(self.config_dir.exists())
        self.assertFalse(backup_dir.exists())
        self.assertFalse(recovery_dir.exists())
        self.assertFalse(self.lock_file.exists())
        self.assertFalse(self.retained_file.exists())
        self.assertFalse((self.root / "users/copyparty").exists())

    def test_hasher_runs_unprivileged_with_env_i_and_resists_dot_config_symlinks(self):
        self.install()
        cfg_before = self.config_file.read_text(encoding="utf-8")
        orig_hash = re.search(r"  aetheradmin: (\+[A-Za-z0-9_-]{32})\n", cfg_before).group(1)

        victim_iphash = self.root / "victim-iphash.txt"
        victim_iphash.write_text("VICTIM-IPHASH", encoding="utf-8")
        os.chmod(victim_iphash, 0o640)

        victim_fk = self.root / "victim-fk.txt"
        victim_fk.write_text("", encoding="utf-8")
        os.chmod(victim_fk, 0o640)

        state_dir = self.xdg_dir / "copyparty"
        # Simulate real copyparty having written ah-salt.txt as 0644; verify installer preserves salt and tightens to 0600
        orig_salt = (state_dir / "ah-salt.txt").read_text(encoding="utf-8")
        os.chmod(state_dir / "ah-salt.txt", 0o644)
        (state_dir / "iphash").symlink_to(victim_iphash)
        (state_dir / "fk-salt.txt").symlink_to(victim_fk)

        # Even with planted iphash & fk-salt.txt symlinks and root PRTY_* env vars set,
        # rotation runs unprivileged in a private temp dir with env -i and leaves victims untouched.
        (self.root / "commands").write_text("", encoding="utf-8")
        self.install(
            AF_PACKAGE_ACTION="update",
            AF_KEEP_EXISTING_SECRETS="0",
            AF_CONFIG_PASS="Rotated#SymlinkSafe!2",
            PRTY_CONFIG="/etc/evil-prty.conf",
            PRTY_NO_ARGON2="1",
        )
        self.assertEqual((state_dir / "ah-salt.txt").read_text(encoding="utf-8"), orig_salt)
        self.assertEqual(stat.S_IMODE((state_dir / "ah-salt.txt").stat().st_mode), 0o600)
        self.assertEqual(victim_iphash.read_text(encoding="utf-8"), "VICTIM-IPHASH")
        self.assertEqual(stat.S_IMODE(victim_iphash.stat().st_mode), 0o640)
        self.assertEqual(victim_fk.read_text(encoding="utf-8"), "")
        self.assertEqual(stat.S_IMODE(victim_fk.stat().st_mode), 0o640)
        new_hash = re.search(
            r"  aetheradmin: (\+[A-Za-z0-9_-]{32})\n",
            self.config_file.read_text(encoding="utf-8"),
        ).group(1)
        self.assertNotEqual(new_hash, orig_hash)
        self.assertIn("runuser -u copyparty -- env -i ", self.commands())
        self.assertFalse(list((self.root / "var/tmp").glob("af-copyparty-hash.*")))

        # Planting a symlink at ah-salt.txt itself must fail closed without touching the victim file.
        victim_ah = self.root / "victim-ah.txt"
        victim_ah.write_text("VICTIM-AH-SALT", encoding="utf-8")
        os.chmod(victim_ah, 0o640)
        (state_dir / "ah-salt.txt").unlink()
        (state_dir / "ah-salt.txt").symlink_to(victim_ah)

        res = self.run_script(
            "install",
            AF_PACKAGE_ACTION="update",
            AF_KEEP_EXISTING_SECRETS="0",
            AF_CONFIG_PASS="BlockedBySymlink!3",
        )
        self.assertNotEqual(res.returncode, 0)
        self.assertIn("symlink", self.combined_output(res).lower())
        self.assertEqual(victim_ah.read_text(encoding="utf-8"), "VICTIM-AH-SALT")
        self.assertEqual(stat.S_IMODE(victim_ah.stat().st_mode), 0o640)

        # A hardlink at ah-salt.txt (O_NOFOLLOW does not catch it) must fail closed before
        # any fchown/fchmod or salt use touches the victim inode.
        victim_hl = self.root / "victim-hardlink.txt"
        victim_hl.write_text("VICTIMLINE", encoding="utf-8")
        os.chmod(victim_hl, 0o644)
        (state_dir / "ah-salt.txt").unlink()
        os.link(victim_hl, state_dir / "ah-salt.txt")
        res_hl = self.run_script(
            "install",
            AF_PACKAGE_ACTION="update",
            AF_KEEP_EXISTING_SECRETS="0",
            AF_CONFIG_PASS="BlockedByHardlink!4",
        )
        self.assertNotEqual(res_hl.returncode, 0)
        self.assertIn("hardlinked", self.combined_output(res_hl).lower())
        self.assertEqual(victim_hl.read_text(encoding="utf-8"), "VICTIMLINE")
        self.assertEqual(stat.S_IMODE(victim_hl.stat().st_mode), 0o644)

    def test_default_scrypt_for_new_configs_and_existing_argon2_installs_python3_argon2(self):
        # 1. Fresh install even when host has argon2 still defaults to stdlib scrypt
        self.install(TEST_HOST_HAS_ARGON2="1")
        self.assertIn("  ah-alg: scrypt\n", self.config_file.read_text(encoding="utf-8"))
        self.assertNotIn("python3-argon2", self.commands())

        # 2. Existing config with ah-alg: argon2,65536,3,4 keeps it and installs python3-argon2 explicitly
        cfg_argon2 = self.config_file.read_text(encoding="utf-8").replace(
            "  ah-alg: scrypt\n",
            "  ah-alg: argon2,65536,3,4\n",
        )
        self.config_file.write_text(cfg_argon2, encoding="utf-8")
        (self.root / "commands").write_text("", encoding="utf-8")
        self.install(
            AF_PACKAGE_ACTION="update",
            TEST_PYPI_VERSION="1.20.30",
            AF_KEEP_EXISTING_SECRETS="0",
            AF_CONFIG_PASS="Argon2Rotated!55",
        )
        self.assertIn("python3-argon2", self.commands())
        updated_cfg = self.config_file.read_text(encoding="utf-8")
        self.assertIn("  ah-alg: argon2,65536,3,4\n", updated_cfg)
        self.assertRegex(updated_cfg, r"  aetheradmin: \+[A-Za-z0-9_-]{32}\n")

        # 3. Existing argon2 config fails closed before stopping service if python3-argon2 is unavailable
        (self.root / "commands").write_text("", encoding="utf-8")
        res_fail = self.run_script(
            "install",
            AF_PACKAGE_ACTION="update",
            TEST_PYPI_VERSION="1.20.30",
            TEST_FAIL_ARGON2="1",
        )
        self.assertNotEqual(res_fail.returncode, 0)
        self.assertIn("argon2", self.combined_output(res_fail).lower())
        self.assertNotIn("systemctl stop", self.commands())
        self.assertTrue((self.root / "systemd-state/af-copyparty.service.active").exists())

    def test_rollback_restores_hist_db_ownership_modes_and_cleans_stale_sidecars_safely(self):
        from unittest import mock

        self.install(TEST_PYPI_VERSION="1.20.29")
        vol_hist = self.hist_dir / "vol0"
        vol_hist.mkdir(mode=0o750, parents=True, exist_ok=True)
        os.chmod(vol_hist, 0o750)
        db_file = vol_hist / "up2k.db"
        db_file.write_text("db-v1", encoding="utf-8")
        os.chmod(db_file, 0o640)
        snap_file = vol_hist / "up2k.snap"
        snap_file.write_text("snap-v1", encoding="utf-8")
        os.chmod(snap_file, 0o640)

        # Trigger incomplete rollback (restart failure) to inspect the manifest recorded by snapshot_hist_db
        res = self.run_script(
            "install",
            AF_PACKAGE_ACTION="update",
            TEST_PYPI_VERSION="1.20.30",
            TEST_FAILURE="restart",
        )
        self.assertNotEqual(res.returncode, 0)
        recovery_dirs = list((self.root / "var/backups/aetherflow-recovery").glob("af-copyparty-*"))
        self.assertEqual(len(recovery_dirs), 1, recovery_dirs)
        rec = recovery_dirs[0]

        manifest_path = rec / "hist-db-manifest.json"
        manifest = json.loads(manifest_path.read_text(encoding="utf-8"))
        self.assertTrue(manifest["existed"])
        self.assertIn("uid", manifest["root_meta"])
        self.assertIn("gid", manifest["root_meta"])
        self.assertEqual(manifest["dir_meta"]["vol0"]["mode"], 0o750)
        self.assertEqual(manifest["file_meta"]["vol0/up2k.db"]["mode"], 0o640)
        self.assertEqual(manifest["file_meta"]["vol0/up2k.snap"]["mode"], 0o640)
        self.assertEqual(manifest["file_meta"]["vol0/up2k.db"]["uid"], os.getuid())
        self.assertEqual(manifest["file_meta"]["vol0/up2k.db"]["gid"], os.getgid())

        # Extract the exact Python body of restore_hist_db_snapshot from installpackage-copyparty
        # and verify it calls os.fchown(fd, 999, 999) + os.fchmod before os.replace, chowns created dirs,
        # removes stale regular -wal via dir_fd, and does not follow symlinked sidecars.
        installer_src = (ROOT / "packages/package/install/installpackage-copyparty").read_text(encoding="utf-8")
        m = re.search(
            r"restore_hist_db_snapshot\(\) \{.*?<<'PYEOF'\n(.*?)\nPYEOF\n\}",
            installer_src,
            re.DOTALL,
        )
        self.assertIsNotNone(m, "Could not locate restore_hist_db_snapshot python block")
        restore_py = m.group(1)

        # Craft manifest with distinct service uid/gid (999:999) and recreate missing vol0 + stale sidecar
        custom_manifest = dict(manifest)
        custom_manifest["root_meta"] = {"uid": 999, "gid": 999, "mode": 0o750}
        custom_manifest["dir_meta"] = {"vol0": {"uid": 999, "gid": 999, "mode": 0o750}}
        custom_manifest["file_meta"] = {
            "vol0/up2k.db": {"uid": 999, "gid": 999, "mode": 0o640},
            "vol0/up2k.snap": {"uid": 999, "gid": 999, "mode": 0o640},
        }
        custom_manifest_path = rec / "custom-manifest.json"
        custom_manifest_path.write_text(json.dumps(custom_manifest), encoding="utf-8")

        target_hist = self.root / "restore-ownership-hist"
        target_hist.mkdir(mode=0o750)
        # Pre-populate a stale regular sidecar and a symlinked sidecar in vol0 to test dir_fd cleanup
        target_vol = target_hist / "vol0"
        target_vol.mkdir(mode=0o750)
        stale_wal = target_vol / "up2k.db-wal"
        stale_wal.write_text("stale-wal", encoding="utf-8")
        victim_sidecar = self.root / "victim-sidecar.txt"
        victim_sidecar.write_text("DO-NOT-UNLINK", encoding="utf-8")
        (target_vol / "up2k.db-shm").symlink_to(victim_sidecar)

        events = []
        real_fchown = os.fchown
        real_fchmod = os.fchmod
        real_replace = os.replace

        def spy_fchown(fd, uid, gid):
            events.append(("fchown", uid, gid))
            # Avoid EPERM under unprivileged test user while verifying exact args
            if os.geteuid() == 0:
                real_fchown(fd, uid, gid)

        def spy_fchmod(fd, mode):
            events.append(("fchmod", mode))
            real_fchmod(fd, mode)

        def spy_replace(src, dst, **kwargs):
            events.append(("replace", src, dst))
            real_replace(src, dst, **kwargs)

        with mock.patch("os.fchown", side_effect=spy_fchown), \
             mock.patch("os.fchmod", side_effect=spy_fchmod), \
             mock.patch("os.replace", side_effect=spy_replace), \
             mock.patch.object(sys, "argv", ["-", str(custom_manifest_path), str(rec / "hist-db"), str(target_hist), "copyparty"]):
            exec(compile(restore_py, "restore_hist_db_snapshot", "exec"), {})

        # Stale regular -wal removed; symlinked sidecar target untouched
        self.assertFalse(stale_wal.exists())
        self.assertTrue(victim_sidecar.exists())
        self.assertEqual(victim_sidecar.read_text(encoding="utf-8"), "DO-NOT-UNLINK")
        self.assertEqual((target_vol / "up2k.db").read_text(encoding="utf-8"), "db-v1")
        self.assertEqual(stat.S_IMODE((target_vol / "up2k.db").stat().st_mode), 0o640)

        # Verify fchown(999, 999) + fchmod(0o640) happened BEFORE replace for both restored files
        replace_indices = [i for i, e in enumerate(events) if e[0] == "replace"]
        self.assertEqual(len(replace_indices), 2, events)
        for idx in replace_indices:
            self.assertEqual(events[idx - 2], ("fchown", 999, 999), events)
            self.assertEqual(events[idx - 1], ("fchmod", 0o640), events)

        # Also test recreating missing hist_dir and vol0 from scratch -> created dirs are fchowned 999:999
        fresh_hist = self.root / "restore-missing-hist"
        events.clear()
        with mock.patch("os.fchown", side_effect=spy_fchown), \
             mock.patch("os.fchmod", side_effect=spy_fchmod), \
             mock.patch("os.replace", side_effect=spy_replace), \
             mock.patch.object(sys, "argv", ["-", str(custom_manifest_path), str(rec / "hist-db"), str(fresh_hist), "copyparty"]):
            exec(compile(restore_py, "restore_hist_db_snapshot", "exec"), {})

        self.assertTrue((fresh_hist / "vol0/up2k.db").is_file())
        self.assertEqual(stat.S_IMODE(fresh_hist.stat().st_mode), 0o750)
        self.assertEqual(stat.S_IMODE((fresh_hist / "vol0").stat().st_mode), 0o750)
        # First two fchown+fchmod pairs are for created fresh_hist and created vol0
        self.assertEqual(events[0], ("fchown", 999, 999), events)
        self.assertEqual(events[1], ("fchmod", 0o750), events)
        self.assertEqual(events[2], ("fchown", 999, 999), events)
        self.assertEqual(events[3], ("fchmod", 0o750), events)

        shutil.rmtree(rec)

    def test_default_logfile_and_scratch_paths_are_rewritable_without_env_overrides(self):
        # Default paths must be assigned to plain variables before parameter expansion so
        # path-rewriting fixtures (like InstallerFixture.rewrite) isolate them instead of
        # falling through :-/abs/path to host /var/log/aetherflow or /var/tmp.
        install_src = (ROOT / "packages/package/install/installpackage-copyparty").read_text(encoding="utf-8")
        remove_src = (ROOT / "packages/package/remove/removepackage-copyparty").read_text(encoding="utf-8")
        for forbidden in (
            ":-/var/log/aetherflow",
            ":-/var/tmp",
        ):
            self.assertNotIn(forbidden, install_src)
            self.assertNotIn(forbidden, remove_src)


class CopypartyCatalogLifecycleContract(unittest.TestCase):
    assert_catalog_package_lifecycle = matrix.CatalogLifecycleMatrix.assert_catalog_package_lifecycle
    verify_active_state = matrix.CatalogLifecycleMatrix.verify_active_state
    verify_version_receipts_removed = matrix.CatalogLifecycleMatrix.verify_version_receipts_removed

    def test_catalog_lifecycle_contract(self):
        self.assert_catalog_package_lifecycle("copyparty")


if __name__ == "__main__":
    unittest.main()
