#!/usr/bin/env python3
"""Isolated lifecycle tests for the native Open WebUI marketplace installer and remover."""
import hashlib
import io
import json
import os
from pathlib import Path
import re
import shutil
import sqlite3
import subprocess
import sys
import tarfile
import tempfile
import time
import unittest
import zipfile

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "tests"))
from installer_test_helpers import common_functions, read_common_sh_source


MOCK_COMMAND = r'''#!/usr/bin/python3
import hashlib
import io
import json
import os
from pathlib import Path
import re
import shutil
import sqlite3
import subprocess
import sys
import tarfile
import zipfile

ROOT = Path(os.environ.get("TEST_ROOT") or "__TEST_ROOT__")
REAL_PYTHON3 = os.environ.get("TEST_REAL_PYTHON3") or "__TEST_REAL_PYTHON3__"
REPO_ROOT = os.environ.get("TEST_REPO_ROOT") or "__TEST_REPO_ROOT__"
ENV_FILE = ROOT / ".test-env.json"
SNAPSHOT = json.loads(ENV_FILE.read_text()) if ENV_FILE.exists() else {}

def cfg(key, default=""):
    return os.environ.get(key, SNAPSHOT.get(key, default))

cmd = Path(sys.argv[0]).name
args = sys.argv[1:]
failure = cfg("TEST_FAILURE", "")
version = cfg("TEST_PYPI_VERSION", "0.14.0")
requires_python = cfg("TEST_REQUIRES_PYTHON", "<3.13.0a1,>=3.11")
sys_py_ver = cfg("TEST_SYSTEM_PYTHON_VER", "3.12.3")
pbs_py_ver = cfg("TEST_PBS_PYTHON_VER", "3.12.16")

def log_cmd(name, argv):
    with (ROOT / "commands.jsonl").open("a") as fh:
        fh.write(json.dumps([name, *argv]) + "\n")

def make_stub(target, shebang=None):
    target = Path(target)
    target.parent.mkdir(parents=True, exist_ok=True)
    text = (ROOT / "mock-command").read_text()
    if shebang:
        lines = text.splitlines(True)
        lines[0] = f"#!{shebang}\n"
        text = "".join(lines)
    target.write_text(text)
    target.chmod(0o755)

def parse_bootstrap_env(path: Path):
    data = {}
    for line in path.read_text().splitlines():
        s = line.strip()
        if not s or s.startswith("#") or "=" not in s:
            continue
        k, v = s.split("=", 1)
        v = v.strip()
        if len(v) >= 2 and v[0] == v[-1] == '"':
            v = v[1:-1].replace('\\"', '"').replace('\\$', '$').replace('\\\\', '\\')
        data[k.strip()] = v
    return data

def check_nonroot_reachable(path_str: str):
    """Verify a path passed to runuser is not inside root-only 0700 scratch root
    and has traversal permissions on every ancestor within TEST_ROOT."""
    if not path_str or not path_str.startswith("/"):
        return
    p = Path(path_str)
    scratch_root = cfg("AF_JOB_SCRATCH_ROOT", "")
    if scratch_root:
        try:
            if p.resolve().is_relative_to(Path(scratch_root).resolve()):
                sys.stderr.write(f"MOCK RUNUSER ERROR: service user cannot access path under 0700 scratch root: {p}\n")
                sys.exit(126)
        except OSError:
            pass
    # Walk existing ancestors inside ROOT and ensure world/group traverse or builder staging readability
    root_res = ROOT.resolve()
    cur = p
    while True:
        if cur.exists():
            try:
                cur_res = cur.resolve()
                if cur_res == root_res or not cur_res.is_relative_to(root_res):
                    break
            except OSError:
                break
            mode = cur.stat().st_mode & 0o777
            # Ancestor dir must have at least 0o111 or be owned by builder staging (not 0o700 scratch)
            if cur.is_dir() and (mode & 0o055) == 0 and str(cur).startswith(str(ROOT / "var/tmp")):
                sys.stderr.write(f"MOCK RUNUSER ERROR: non-traversable directory {cur} (mode {oct(mode)})\n")
                sys.exit(126)
        if cur.parent == cur:
            break
        cur = cur.parent

log_cmd(cmd, args)

if cmd == "df":
    fake_mb = cfg("TEST_FAKE_DF_MB", "")
    if fake_mb:
        target = args[-1] if args else "/"
        # Check optional path-scoped override e.g. "/var/backups=100,/opt=8000"
        avail_mb = None
        if "=" in fake_mb:
            for item in fake_mb.split(","):
                k, v = item.split("=", 1)
                if target.endswith(k) or k in target:
                    avail_mb = int(v)
                    break
            if avail_mb is None:
                avail_mb = 20000
        else:
            avail_mb = int(fake_mb)
        avail_kb = avail_mb * 1024
        if "-PT" in args:
            print("Filesystem     Type 1024-blocks Used Available Capacity Mounted on")
            print(f"/dev/mock      ext4 {avail_kb * 2} 1024 {avail_kb} 1% {target}")
        else:
            print("Filesystem     1024-blocks Used Available Capacity Mounted on")
            print(f"/dev/mock      {avail_kb * 2} 1024 {avail_kb} 1% {target}")
        sys.exit(0)
    os.execv("/bin/df", ["/bin/df", *args])

if cmd == "runuser":
    # Expect: runuser -u open-webui -- env -i KEY=VAL ... <cmd> <args...>
    if "--" not in args:
        sys.stderr.write(f"MOCK RUNUSER ERROR: expected '--' in {args}\n")
        sys.exit(2)
    sep = args.index("--")
    inner = args[sep + 1:]
    child_env = dict(os.environ)
    if inner and inner[0] == "env":
        idx = 1
        if idx < len(inner) and inner[idx] in ("-i", "--ignore-environment"):
            child_env = {}
            idx += 1
        while idx < len(inner) and "=" in inner[idx] and not inner[idx].startswith("-"):
            k, v = inner[idx].split("=", 1)
            child_env[k] = v
            idx += 1
        inner = inner[idx:]
    if not inner:
        sys.stderr.write("MOCK RUNUSER ERROR: missing inner command\n")
        sys.exit(2)
    # Record sanitized child environment for audit assertions
    with (ROOT / "runuser-envs.jsonl").open("a") as fh:
        fh.write(json.dumps({"cmd": inner, "env": child_env}) + "\n")
    # Check non-root reachability for env paths and path arguments
    for env_key in ("HOME", "PIP_CACHE_DIR", "TMPDIR"):
        if env_key in child_env:
            check_nonroot_reachable(child_env[env_key])
    for arg in inner:
        if arg.startswith("/"):
            check_nonroot_reachable(arg)
    # Execute inner command with the exact sanitized child_env
    res = subprocess.run(inner, env=child_env)
    sys.exit(res.returncode)

if cmd == "timeout":
    # Parse GNU timeout options (e.g. --kill-after=30 <duration> <cmd> [args...])
    idx = 0
    while idx < len(args) and args[idx].startswith("-"):
        if args[idx] in ("-k", "-s", "--kill-after", "--signal"):
            idx += 2
        else:
            idx += 1
    # Skip duration positional argument
    if idx < len(args):
        idx += 1
    inner = args[idx:]
    if not inner:
        sys.exit(125)
    target_bin = shutil.which(inner[0]) or inner[0]
    os.execv(target_bin, [target_bin, *inner[1:]])

if cmd in ("apt-get", "chown", "useradd", "usermod", "userdel", "groupdel", "flock", "sleep"):
    if cmd == "apt-get" and "install" in args and "--download-only" not in args:
        adv_apt = cfg("TEST_APT_ADVANCE_ELAPSED_SECS", "")
        elapsed_file = cfg("AF_OPEN_WEBUI_TEST_ELAPSED_FILE", "")
        if adv_apt and elapsed_file:
            prev = 0
            ef = Path(elapsed_file)
            if ef.exists():
                try:
                    prev = int(ef.read_text().strip() or "0")
                except ValueError:
                    prev = 0
            ef.write_text(str(prev + int(adv_apt)) + "\n")
    elif cmd == "useradd":
        (ROOT / "user-created").write_text(args[-1] + "\n")
    elif cmd == "userdel":
        (ROOT / "user-deleted").write_text(args[-1] + "\n")
    sys.exit(0)

if cmd == "id":
    if args and args[-1] == "open-webui" and not (ROOT / "user-created").exists():
        sys.exit(1)
    if args == ["-u"]:
        print(str(os.geteuid()))
        sys.exit(0)
    print("1000")
    sys.exit(0)

if cmd == "getent":
    if len(args) >= 2 and args[0] in ("passwd", "group") and args[1] == "open-webui":
        sys.exit(0 if (ROOT / "user-created").exists() else 2)
    sys.exit(2)

if cmd == "dpkg":
    if "--print-architecture" in args:
        print(cfg("TEST_ARCH", "amd64"))
        sys.exit(0)
    if "--compare-versions" in args:
        if os.path.exists("/usr/bin/dpkg"):
            sys.exit(subprocess.run(["/usr/bin/dpkg", *args]).returncode)
        sys.path.insert(0, str(Path(REPO_ROOT) / "tests"))
        from installer_test_helpers import dpkg_compare_versions_exit_code
        sys.exit(dpkg_compare_versions_exit_code(args))
    sys.exit(0)

if cmd == "openssl":
    if "rand" in args and "-hex" in args:
        nbytes = int(args[-1])
        counter_path = ROOT / "rand-counter"
        idx = int(counter_path.read_text()) if counter_path.exists() else 0
        counter_path.write_text(str(idx + 1))
        seed = f"secret-{idx}".encode()
        out = hashlib.sha256(seed).hexdigest()
        while len(out) < nbytes * 2:
            out += hashlib.sha256(out.encode()).hexdigest()
        print(out[: nbytes * 2])
        sys.exit(0)
    sys.exit(0)

if cmd == "install":
    cleaned = []
    i = 0
    while i < len(args):
        if args[i] in ("-o", "-g"):
            i += 2
        else:
            cleaned.append(args[i])
            i += 1
    os.execv("/usr/bin/install", ["/usr/bin/install", *cleaned])

if cmd in ("python3", "python", "python3.12", "python3.11"):
    invoked_path = str(Path(sys.argv[0]))
    is_standalone = "/python/bin/" in invoked_path

    # Simulated missing python3.12 / python3.11 on Debian 13 host
    if cmd in ("python3.12", "python3.11") and cfg("TEST_NO_ALT_PYTHONS", "") == "1":
        sys.exit(127)

    # Support both `-c <code>` and `-I -c <code>`
    c_code = None
    if "-c" in args:
        c_idx = args.index("-c")
        if c_idx + 1 < len(args):
            c_code = args[c_idx + 1]

    if c_code and "sys.version_info.major" in c_code:
        if is_standalone:
            print(pbs_py_ver)
        elif cmd == "python3.12" and cfg("TEST_PY312_VER", ""):
            print(cfg("TEST_PY312_VER", ""))
        else:
            print(sys_py_ver)
        sys.exit(0)

    if c_code and c_code.strip() in ("import venv", "import venv, ensurepip"):
        if not is_standalone and "ensurepip" in c_code and cfg("TEST_MISSING_ENSUREPIP", "") == "1":
            sys.stderr.write("ModuleNotFoundError: No module named 'ensurepip'\n")
            sys.exit(1)
        sys.exit(0)

    if c_code and "importlib.metadata.version('open-webui')" in c_code:
        meta_file = Path(invoked_path).parent.parent / ".installed-open-webui-ver"
        if meta_file.exists():
            print(meta_file.read_text().strip())
            sys.exit(0)
        print(version)
        sys.exit(0)

    if len(args) >= 3 and args[0] == "-m" and args[1] == "venv":
        if failure == "venv":
            sys.exit(74)
        dest = Path(args[2])
        bin_dir = dest / "bin"
        bin_dir.mkdir(parents=True, exist_ok=True)
        (dest / "pyvenv.cfg").write_text(
            f"home = {Path(invoked_path).parent}\n"
            f"executable = {invoked_path}\n"
            f"include-system-site-packages = false\n"
        )
        (bin_dir / "activate").write_text(f'VIRTUAL_ENV="{dest}"\nexport VIRTUAL_ENV\n')
        if is_standalone:
            (bin_dir / "python3").symlink_to(invoked_path)
            (bin_dir / "python").symlink_to("python3")
        else:
            make_stub(bin_dir / "python3")
            make_stub(bin_dir / "python")
        make_stub(bin_dir / "pip", shebang=str(bin_dir / "python3"))
        make_stub(bin_dir / "pip3", shebang=str(bin_dir / "python3"))
        sys.exit(0)

    os.execv(REAL_PYTHON3, [REAL_PYTHON3, *args])

if cmd in ("pip", "pip3"):
    if failure == "pip":
        sys.exit(74)
    venv_dir = Path(sys.argv[0]).parent.parent
    sp_dir = venv_dir / "lib/python3.12/site-packages"
    sp_dir.mkdir(parents=True, exist_ok=True)

    if "-r" in args:
        req_path = Path(args[args.index("-r") + 1])
        if not req_path.is_file():
            sys.stderr.write(f"Requirements file not found: {req_path}\n")
            sys.exit(2)
        req_text = req_path.read_text()
        with (ROOT / "pip-locks.jsonl").open("a") as fh:
            fh.write(json.dumps({"args": args, "req_file": str(req_path), "content": req_text}) + "\n")
        m_torch = re.search(r"(?m)^torch==([^\s\\]+)", req_text)
        if m_torch:
            torch_ver = cfg("TEST_TORCH_INSTALLED_VER", "") or m_torch.group(1)
            di = sp_dir / f"torch-{torch_ver}.dist-info"
            di.mkdir(parents=True, exist_ok=True)
            (di / "METADATA").write_text(f"Metadata-Version: 2.1\nName: torch\nVersion: {torch_ver}\n")

    wheel_args = [a for a in args if a.endswith(".whl")]
    if wheel_args:
        whl_path = Path(wheel_args[-1])
        if not whl_path.is_file():
            sys.stderr.write(f"Wheel not found: {whl_path}\n")
            sys.exit(2)
        m = re.match(r"^open_webui-([^-]+)-", whl_path.name)
        installed_ver = m.group(1) if m else version
        (venv_dir / ".installed-open-webui-ver").write_text(installed_ver + "\n")
        di = sp_dir / f"open_webui-{installed_ver}.dist-info"
        di.mkdir(parents=True, exist_ok=True)
        (di / "METADATA").write_text(f"Metadata-Version: 2.1\nName: open-webui\nVersion: {installed_ver}\n")
        # Create open-webui console script with staged shebang to test relocation
        bin_dir = venv_dir / "bin"
        (bin_dir / "open-webui").write_text(
            f"#!{bin_dir}/python3\n# mock open-webui {installed_ver}\n"
        )
        (bin_dir / "open-webui").chmod(0o755)
        # Seed BOTH backend open_webui/static (with swagger-ui/*) and frontend/static overlay
        backend_static = sp_dir / "open_webui/static"
        (backend_static / "swagger-ui").mkdir(parents=True, exist_ok=True)
        (backend_static / "swagger-ui/swagger-ui-bundle.js").write_text("// swagger-ui bundle\n")
        (backend_static / "swagger-ui/swagger-ui.css").write_text("/* swagger-ui css */\n")
        (backend_static / "favicon.png").write_bytes(b"BACKEND-DEFAULT-FAVICON-" + installed_ver.encode())
        (backend_static / "backend-only.txt").write_text("from-backend-static\n")

        frontend_static = sp_dir / "open_webui/frontend/static"
        frontend_static.mkdir(parents=True, exist_ok=True)
        (frontend_static / "favicon.png").write_bytes(b"PNG-STATIC-ASSET-" + installed_ver.encode())
        (frontend_static / "loader.js").write_text("console.log('open-webui');\n")
        adv_elapsed = cfg("TEST_PIP_ADVANCE_ELAPSED_SECS", "")
        elapsed_file = cfg("AF_OPEN_WEBUI_TEST_ELAPSED_FILE", "")
        if adv_elapsed and elapsed_file:
            Path(elapsed_file).write_text(adv_elapsed + "\n")
    sys.exit(0)

if cmd == "curl":
    stdin_payload = ""
    if ("--data-binary" in args and "@-" in args) or ("-K" in args and "-" in args):
        stdin_payload = sys.stdin.read()

    out_target = None
    for opt in ("-o", "--output"):
        if opt in args:
            out_target = args[args.index(opt) + 1]
    url = next((a for a in args if a.startswith("http://") or a.startswith("https://")), "")

    def write_response(text_or_bytes):
        data = text_or_bytes.encode("utf-8") if isinstance(text_or_bytes, str) else text_or_bytes
        if out_target:
            Path(out_target).parent.mkdir(parents=True, exist_ok=True)
            Path(out_target).write_bytes(data)
        else:
            sys.stdout.buffer.write(data)

    # 1. PyPI JSON metadata (wheel + sdist with backend/requirements.lock)
    if url.startswith("https://pypi.org/pypi/open-webui/"):
        if failure == "pypi-fetch":
            sys.exit(22)
        req_ver = version
        m = re.match(r"^https://pypi\.org/pypi/open-webui/([^/]+)/json$", url)
        if m:
            req_ver = m.group(1)
        whl_name = f"open_webui-{req_ver}-py3-none-any.whl"
        whl_file = ROOT / "artifacts" / whl_name
        if not whl_file.exists():
            whl_file.parent.mkdir(parents=True, exist_ok=True)
            with zipfile.ZipFile(whl_file, "w") as zf:
                zf.writestr(f"open_webui-{req_ver}.dist-info/METADATA", f"Name: open-webui\nVersion: {req_ver}\n")
                zf.writestr("open_webui/__init__.py", f"VERSION = '{req_ver}'\n")
        whl_bytes = whl_file.read_bytes()
        sha = hashlib.sha256(whl_bytes).hexdigest()
        digests = {} if failure == "missing-pypi-digest" else {"sha256": ("0" * 64 if failure == "bad-pypi-digest" else sha)}
        url_entries = [
            {
                "filename": whl_name,
                "packagetype": "bdist_wheel",
                "python_version": "py3",
                "url": f"https://files.pythonhosted.org/packages/test/{whl_name}",
                "digests": digests,
            }
        ]

        if cfg("TEST_NO_SDIST", "") != "1":
            sdist_name = f"open_webui-{req_ver}.tar.gz"
            sdist_file = ROOT / "artifacts" / sdist_name
            if not sdist_file.exists():
                sdist_file.parent.mkdir(parents=True, exist_ok=True)
                with tarfile.open(sdist_file, "w:gz") as tf:
                    readme = b"# open-webui\n"
                    ti_r = tarfile.TarInfo(f"open_webui-{req_ver}/README.md")
                    ti_r.size = len(readme)
                    tf.addfile(ti_r, io.BytesIO(readme))
                    if failure == "sdist-symlink-lock":
                        ti_l = tarfile.TarInfo(f"open_webui-{req_ver}/backend/requirements.lock")
                        ti_l.type = tarfile.SYMTYPE
                        ti_l.linkname = "/etc/passwd"
                        tf.addfile(ti_l)
                    elif failure == "sdist-traversal-lock":
                        lock_bytes = b"uvicorn==0.54.0 \\\n    --hash=sha256:" + (b"a" * 64) + b"\n"
                        ti_l = tarfile.TarInfo(f"open_webui-{req_ver}/../backend/requirements.lock")
                        ti_l.size = len(lock_bytes)
                        tf.addfile(ti_l, io.BytesIO(lock_bytes))
                    elif failure == "sdist-unsafe-directive":
                        lock_bytes = b"--extra-index-url https://evil.example/simple\nuvicorn==0.54.0 --hash=sha256:" + (b"a" * 64) + b"\n"
                        ti_l = tarfile.TarInfo(f"open_webui-{req_ver}/backend/requirements.lock")
                        ti_l.size = len(lock_bytes)
                        tf.addfile(ti_l, io.BytesIO(lock_bytes))
                    elif cfg("TEST_CUSTOM_LOCK_CONTENT", ""):
                        lock_bytes = cfg("TEST_CUSTOM_LOCK_CONTENT", "").encode("utf-8")
                        ti_l = tarfile.TarInfo(f"open_webui-{req_ver}/backend/requirements.lock")
                        ti_l.size = len(lock_bytes)
                        tf.addfile(ti_l, io.BytesIO(lock_bytes))
                    elif cfg("TEST_SDIST_NO_LOCK", "") != "1":
                        lock_bytes = (
                            b"fastapi==0.120.0 \\\n"
                            b"    --hash=sha256:" + (b"1" * 64) + b"\n"
                            b"uvicorn==0.54.0 \\\n"
                            b"    --hash=sha256:" + (b"2" * 64) + b"\n"
                        )
                        ti_l = tarfile.TarInfo(f"open_webui-{req_ver}/backend/requirements.lock")
                        ti_l.size = len(lock_bytes)
                        tf.addfile(ti_l, io.BytesIO(lock_bytes))
            sdist_sha = hashlib.sha256(sdist_file.read_bytes()).hexdigest()
            sdist_digests = {} if failure == "missing-sdist-digest" else {
                "sha256": ("0" * 64 if failure == "bad-sdist-digest" else sdist_sha)
            }
            url_entries.append(
                {
                    "filename": sdist_name,
                    "packagetype": "sdist",
                    "python_version": "source",
                    "url": f"https://files.pythonhosted.org/packages/source/{sdist_name}",
                    "digests": sdist_digests,
                }
            )

        payload = {
            "info": {
                "name": "open-webui",
                "version": req_ver,
                "requires_python": requires_python,
            },
            "urls": url_entries,
        }
        pad_kb = int(cfg("TEST_PAD_PYPI_KB", "0") or "0")
        if pad_kb > 0:
            payload["releases"] = {
                f"0.1.{i}": [{"filename": f"open_webui-0.1.{i}.tar.gz", "comment": "x" * 900}]
                for i in range(pad_kb)
            }
        write_response(json.dumps(payload))
        sys.exit(0)

    # 1b. PyPI JSON metadata for pinned torch pure-Python runtime deps (sympy, mpmath, networkx, jinja2)
    m_dep = re.match(r"^https://pypi\.org/pypi/(sympy|mpmath|networkx|jinja2)/([^/]+)/json$", url)
    if m_dep:
        if failure == "pypi-fetch":
            sys.exit(22)
        dep_pkg, dep_ver = m_dep.group(1), m_dep.group(2)
        dep_whl = f"{dep_pkg}-{dep_ver}-py3-none-any.whl"
        dep_sha = hashlib.sha256(dep_whl.encode()).hexdigest()
        if failure == "missing-torch-dep-digest" and dep_pkg == "jinja2":
            dep_digests = {}
        elif failure == "bad-torch-dep-digest" and dep_pkg == "sympy":
            dep_digests = {"sha256": "not-a-valid-sha256"}
        else:
            dep_digests = {"sha256": dep_sha}
        dep_payload = {
            "info": {"name": dep_pkg, "version": dep_ver},
            "urls": [
                {
                    "filename": dep_whl,
                    "packagetype": "bdist_wheel",
                    "python_version": "py3",
                    "url": f"https://files.pythonhosted.org/packages/test/{dep_whl}",
                    "digests": dep_digests,
                }
            ],
        }
        write_response(json.dumps(dep_payload))
        sys.exit(0)

    # 2. Wheel and sdist downloads
    if url.startswith("https://files.pythonhosted.org/"):
        if failure == "wheel-download":
            sys.exit(22)
        fname = url.rsplit("/", 1)[-1]
        art_file = ROOT / "artifacts" / fname
        if fname.endswith(".whl") and failure == "corrupt-wheel":
            data = b"corrupted wheel bytes"
        elif fname.endswith(".tar.gz") and failure == "corrupt-sdist":
            data = b"corrupted sdist bytes"
        else:
            data = art_file.read_bytes()
        write_response(data)
        sys.exit(0)

    # 2b. PyTorch CPU wheel PEP 503 simple index
    if url.startswith("https://download.pytorch.org/whl/cpu/torch"):
        if failure == "pytorch-index-fetch":
            sys.exit(22)
        tver = cfg("TEST_PYTORCH_INDEX_VER", "2.9.1")
        if failure == "missing-torch-hash":
            html_doc = (
                "<!DOCTYPE html><html><body>"
                f'<a href="https://download-r2.pytorch.org/whl/cpu/torch-{tver}%2Bcpu-cp312-cp312-manylinux_2_28_x86_64.whl">torch</a>'
                "</body></html>\n"
            )
        else:
            links = []
            multi_ml = cfg("TEST_PYTORCH_MULTI_MANYLINUX", "") == "1"
            for cp in ("cp311", "cp312"):
                for arch_name, hchar, hchar_newer in (("x86_64", "a", "c"), ("aarch64", "b", "d")):
                    h = (hchar * 62) + cp[-2:]
                    links.append(
                        f'<a href="https://download-r2.pytorch.org/whl/cpu/torch-{tver}%2Bcpu-{cp}-{cp}-manylinux_2_28_{arch_name}.whl#sha256={h}">'
                        f"torch-{tver}+cpu-{cp}-{cp}-manylinux_2_28_{arch_name}.whl</a>"
                    )
                    if multi_ml:
                        h_newer = (hchar_newer * 62) + cp[-2:]
                        links.append(
                            f'<a href="https://download-r2.pytorch.org/whl/cpu/torch-{tver}%2Bcpu-{cp}-{cp}-manylinux_2_39_{arch_name}.whl#sha256={h_newer}">'
                            f"torch-{tver}+cpu-{cp}-{cp}-manylinux_2_39_{arch_name}.whl</a>"
                        )
            html_doc = "<!DOCTYPE html><html><body>\n" + "\n".join(links) + "\n</body></html>\n"
        write_response(html_doc)
        sys.exit(0)

    # 3. astral-sh/python-build-standalone GitHub release API
    if url.startswith("https://api.github.com/repos/astral-sh/python-build-standalone/releases/"):
        arch = "aarch64-unknown-linux-gnu" if cfg("TEST_ARCH", "amd64") == "arm64" else "x86_64-unknown-linux-gnu"
        asset_name = f"cpython-{pbs_py_ver}+20261215-{arch}-install_only_stripped.tar.gz"
        pbs_tar = ROOT / "artifacts" / asset_name
        if not pbs_tar.exists():
            pbs_tar.parent.mkdir(parents=True, exist_ok=True)
            stub_bytes = (ROOT / "mock-command").read_bytes()
            with tarfile.open(pbs_tar, "w:gz") as tf:
                ti_bin = tarfile.TarInfo("python/bin/python3.12")
                ti_bin.size = len(stub_bytes)
                ti_bin.mode = 0o755
                tf.addfile(ti_bin, io.BytesIO(stub_bytes))
                ti_sym = tarfile.TarInfo("python/bin/python3")
                ti_sym.type = tarfile.SYMTYPE
                ti_sym.linkname = "python3.12"
                tf.addfile(ti_sym)
        sha = hashlib.sha256(pbs_tar.read_bytes()).hexdigest()
        asset = {
            "name": asset_name,
            "browser_download_url": f"https://github.com/astral-sh/python-build-standalone/releases/download/20261215/{asset_name}",
        }
        if failure == "missing-pbs-digest":
            pass
        elif failure == "bad-pbs-digest":
            asset["digest"] = "sha256:" + ("f" * 64)
        else:
            asset["digest"] = "sha256:" + sha
        assets = [asset]
        pad_kb = int(cfg("TEST_PAD_PBS_KB", "0") or "0")
        if pad_kb > 0:
            for i in range(pad_kb):
                assets.append({
                    "name": f"cpython-3.10.{i}+20261215-i686-pc-windows-msvc-pgo-full.tar.zst",
                    "browser_download_url": f"https://github.com/astral-sh/python-build-standalone/releases/download/20261215/pad-{i}.tar.zst",
                    "digest": "sha256:" + ("a" * 64),
                    "label": "p" * 800,
                })
        write_response(json.dumps({"tag_name": "20261215", "assets": assets}))
        sys.exit(0)

    # 4. python-build-standalone tarball download
    if url.startswith("https://github.com/astral-sh/python-build-standalone/releases/download/"):
        asset_name = url.rsplit("/", 1)[-1]
        pbs_tar = ROOT / "artifacts" / asset_name
        data = b"corrupted standalone python" if failure == "corrupt-pbs" else pbs_tar.read_bytes()
        write_response(data)
        sys.exit(0)

    # 5. Readiness /health check (IPv4, IPv6, localhost)
    if "/health" in url and (url.startswith("http://") or url.startswith("https://")):
        with (ROOT / "readiness-urls.jsonl").open("a") as fh:
            fh.write(json.dumps({
                "url": url,
                "lock_existed": (ROOT / "install/.open-webui.lock").exists(),
                "bootstrap_existed": (ROOT / "etc/open-webui/.bootstrap-admin.env").exists(),
            }) + "\n")
        (ROOT / "readiness-lock-existed").write_text(
            "true\n" if (ROOT / "install/.open-webui.lock").exists() else "false\n"
        )
        if failure in ("health", "rollback-start", "rollback-stop"):
            sys.exit(22)
        if failure == "second-health" and not (ROOT / "etc/open-webui/.bootstrap-admin.env").exists():
            sys.exit(22)
        write_response('{"status": true}\n')
        sys.exit(0)

    sys.exit(22)

if cmd == "systemctl":
    op = args[0] if args else ""
    unit_args = [a for a in args[1:] if not a.startswith("-")]
    units = [u if u.endswith((".service", ".timer", ".socket")) else u + ".service" for u in unit_args]

    if op == "daemon-reload":
        sys.exit(0)
    if op == "reset-failed":
        sys.exit(0)
    if op == "enable":
        for u in units:
            (ROOT / f"enabled-{u}").touch()
        sys.exit(0)
    if op == "disable":
        for u in units:
            (ROOT / f"enabled-{u}").unlink(missing_ok=True)
        sys.exit(0)
    if op == "stop":
        # Track stop count so rollback-stop can fail ONLY during rollback quiesce
        stop_cnt_file = ROOT / "stop-count"
        cnt = int(stop_cnt_file.read_text()) if stop_cnt_file.exists() else 0
        stop_cnt_file.write_text(str(cnt + 1))
        if failure == "rollback-stop" and cnt >= 1:
            # First stop is pre-snapshot stop; second stop is during rollback
            if cnt == 1:
                sys.exit(1)
        for u in units:
            (ROOT / f"active-{u}").unlink(missing_ok=True)
        sys.exit(0)
    if op in ("start", "restart"):
        # Observe backup dirs during active update
        opt_backups = [p.name for p in (ROOT / "opt").glob("open-webui.af-backup.*")]
        var_backups = [p.name for p in (ROOT / "var/backups").glob("aetherflow-open-webui.*")]
        if opt_backups or var_backups:
            snap_info = {"opt_backups": opt_backups, "var_backups": var_backups}
            for vb in var_backups:
                cache_copied = (ROOT / "var/backups" / vb / "data-state/entries/cache").exists()
                uploads_copied = (ROOT / "var/backups" / vb / "data-state/entries/uploads").exists()
                shm_copied = (ROOT / "var/backups" / vb / "data-state/entries/webui.db-shm").exists()
                snap_info["cache_copied"] = cache_copied
                snap_info["uploads_copied"] = uploads_copied
                snap_info["shm_copied"] = shm_copied
                snap_info["var_in_progress"] = (ROOT / "var/backups" / vb / ".af-in-progress").is_file()
            for ob in opt_backups:
                snap_info["opt_in_progress"] = (ROOT / "opt" / ob / ".af-in-progress").is_file()
            (ROOT / "backup-observation.json").write_text(json.dumps(snap_info))
            if cfg("TEST_CHMOD_BACKUP_RO_ON_START", "") == "1" and op == "restart":
                for vb in var_backups:
                    (ROOT / "var/backups" / vb).chmod(0o500)
            if cfg("TEST_REMOVE_APP_BACKUP_ON_START", "") == "1" and op == "restart":
                for ob in opt_backups:
                    app_sub = ROOT / "opt" / ob / "app"
                    if app_sub.exists():
                        shutil.rmtree(app_sub)

        # Record restart/start events including whether .bootstrap-admin.env existed
        bootstrap_env = ROOT / "etc/open-webui/.bootstrap-admin.env"
        with (ROOT / "service-starts.jsonl").open("a") as fh:
            fh.write(json.dumps({
                "op": op,
                "units": units,
                "bootstrap_exists": bootstrap_env.exists(),
            }) + "\n")

        if bootstrap_env.exists():
            (ROOT / "bootstrap-env-seen-on-start").write_text(bootstrap_env.read_text())
            (ROOT / "bootstrap-env-mode-on-start").write_text(oct(bootstrap_env.stat().st_mode & 0o777))

        # Simulate SQLite mutation during startup/migration on update
        if cfg("TEST_MUTATE_DB_ON_START", "") == "1" and op == "restart":
            data_dir = ROOT / "var/lib/open-webui"
            (data_dir / "webui.db").write_bytes(b"MIGRATED-CORRUPTED-DB-V2")
            (data_dir / "webui.db-wal").write_bytes(b"MIGRATED-WAL-V2")
            (data_dir / "webui.db-shm").write_bytes(b"MIGRATED-SHM-V2")

        # Simulate accidental user-table wipe during update startup (e.g. STATIC_DIR/DB reset bug)
        if cfg("TEST_WIPE_DB_ON_START", "") == "1" and op == "restart":
            db_path = ROOT / "var/lib/open-webui/webui.db"
            if db_path.exists():
                conn = sqlite3.connect(str(db_path))
                conn.execute('DELETE FROM "user"')
                conn.commit()
                conn.close()

        # Optional test hook to advance simulated elapsed time right before readiness wait
        adv_start = cfg("TEST_ADVANCE_ELAPSED_ON_START", "")
        elapsed_file = cfg("AF_OPEN_WEBUI_TEST_ELAPSED_FILE", "")
        if adv_start and elapsed_file and op == "restart":
            start_cnt = len((ROOT / "service-starts.jsonl").read_text().splitlines())
            if ":" in adv_start:
                target_n, secs_val = adv_start.split(":", 1)
                if start_cnt == int(target_n):
                    Path(elapsed_file).write_text(secs_val + "\n")
            else:
                Path(elapsed_file).write_text(adv_start + "\n")

        if op == "restart" and failure == "restart":
            sys.exit(1)
        if op == "start" and failure == "rollback-start":
            sys.exit(1)

        # Simulate upstream Open WebUI v0.7+ headless admin seeding on startup
        if op in ("start", "restart") and bootstrap_env.exists() and failure != "no-admin-created":
            env_vals = parse_bootstrap_env(bootstrap_env)
            email = env_vals.get("WEBUI_ADMIN_EMAIL", "")
            password = env_vals.get("WEBUI_ADMIN_PASSWORD", "")
            name = env_vals.get("WEBUI_ADMIN_NAME", "Admin")
            # Mirror upstream bcrypt 72-byte silent exception catch in create_admin_user()
            if email and password and len(password.encode("utf-8")) <= 72:
                data_dir = ROOT / "var/lib/open-webui"
                data_dir.mkdir(parents=True, exist_ok=True)
                db_path = data_dir / "webui.db"
                conn = sqlite3.connect(str(db_path))
                conn.execute('CREATE TABLE IF NOT EXISTS "user" (id TEXT PRIMARY KEY, email TEXT, name TEXT, role TEXT)')
                cnt = conn.execute('SELECT count(*) FROM "user"').fetchone()[0]
                if cnt == 0:
                    conn.execute(
                        'INSERT INTO "user" (id, email, name, role) VALUES (?, ?, ?, ?)',
                        ("admin-1", email.lower(), name, "admin"),
                    )
                    conn.commit()
                conn.close()

        for u in units:
            (ROOT / f"active-{u}").touch()
        sys.exit(0)
    if op == "is-active":
        is_up = all((ROOT / f"active-{u}").exists() for u in units)
        if "--quiet" not in args and "-q" not in args:
            print("active" if is_up else "inactive")
        sys.exit(0 if is_up else 3)
    if op == "is-enabled":
        is_en = all((ROOT / f"enabled-{u}").exists() for u in units)
        sys.exit(0 if is_en else 1)
    if op == "show":
        active = any((ROOT / f"active-{u}").exists() for u in units)
        enabled = any((ROOT / f"enabled-{u}").exists() for u in units)
        print(
            f"LoadState=loaded\n"
            f"ActiveState={'active' if active else 'inactive'}\n"
            f"MainPID={'1234' if active else '0'}\n"
            f"UnitFileState={'enabled' if enabled else 'disabled'}"
        )
        sys.exit(0)
    sys.exit(0)

raise RuntimeError(f"Unhandled mock command: {cmd} {args}")
'''


class OpenWebUIFixture:
    """Disposable fake root under /var/tmp running real common.sh helpers with mocked host commands."""

    def __init__(self):
        self.temp = tempfile.TemporaryDirectory(prefix="af-open-webui-test-", dir="/var/tmp")
        self.root = Path(self.temp.name)
        self.mock_bin = self.root / "mock-bin"
        self.mock_bin.mkdir(parents=True)
        for rel in (
            "opt/AetherFlow/packages",
            "etc/systemd/system",
            "var/log/aetherflow",
            "var/backups",
            "var/lib",
            "var/tmp",
            "run/lock",
            "install",
            "tmp",
            "home",
            "usr/local/bin",
        ):
            (self.root / rel).mkdir(parents=True, exist_ok=True)

        # Stage real common.sh helpers rebased into self.root
        source = read_common_sh_source()
        fn_names = re.findall(r"(?m)^([a-zA-Z_][a-zA-Z0-9_-]*)\(\) [({]$", source)
        helpers = self.rewrite(common_functions(*(n for n in fn_names if n != "seed_jellyfin_master_user")))
        overrides = r'''
set -euo pipefail
umask 077
MASTER_USER="${MASTER_USER:-admin}"
MASTER_PASS="${MASTER_PASS:-SuperSecretMasterPass!99}"
MASTER_HA1="fixture-ha1"
LOCK_DIR="$TEST_ROOT/install"
: "${AF_TEST_DISABLE_DETACHED_HELPERS:=1}"
: "${AF_CERTBOT_SYNC_BIN:=$TEST_ROOT/usr/local/bin/af-certbot-sync}"
export AF_TEST_DISABLE_DETACHED_HELPERS AF_CERTBOT_SYNC_BIN
require_root() { :; }
load_master_credentials() { :; }
get_base_domain() { printf 'example.test\n'; }
'''
        (self.root / "opt/AetherFlow/packages/common.sh").write_text(helpers + overrides)

        # Install mock command binary with baked-in paths so `env -i` works with zero leaked vars
        rendered_mock = (
            MOCK_COMMAND
            .replace("__TEST_ROOT__", str(self.root))
            .replace("__TEST_REAL_PYTHON3__", sys.executable)
            .replace("__TEST_REPO_ROOT__", str(ROOT))
        )
        mock_cmd_path = self.root / "mock-command"
        mock_cmd_path.write_text(rendered_mock)
        mock_cmd_path.chmod(0o755)
        for name in (
            "apt-get", "timeout", "chown", "id", "getent", "useradd", "userdel", "df",
            "dpkg", "openssl", "install", "curl", "systemctl", "runuser",
            "python3", "python3.12", "python3.11", "python", "pip", "pip3",
        ):
            dest = self.mock_bin / name
            shutil.copyfile(mock_cmd_path, dest)
            dest.chmod(0o755)
        # Fast POSIX shims for trivial no-op commands (reduces Python spawn overhead under heavy host load)
        fast_shim = (
            "#!/bin/sh\n"
            f'cmd="$(basename "$0")"\n'
            f'printf \'["%s"]\\n\' "$cmd" >> "{self.root}/commands.jsonl"\n'
            "exit 0\n"
        )
        for name in ("usermod", "groupdel", "flock", "sleep"):
            dest = self.mock_bin / name
            dest.write_text(fast_shim)
            dest.chmod(0o755)

    def close(self):
        self.temp.cleanup()

    def __enter__(self):
        return self

    def __exit__(self, *exc):
        self.close()

    def rewrite(self, text):
        prefixes = (
            "/usr/local", "/opt", "/var", "/etc", "/srv", "/mnt",
            "/install", "/tmp", "/run", "/home", "/root", "/data",
        )
        pattern = re.compile(
            r"(?<![\w/.-])(" + "|".join(re.escape(p) for p in prefixes) + r")(?=/|[^\w.-]|$)"
        )
        return pattern.sub(lambda m: str(self.root) + m.group(0), text)

    def run(self, action="install", **env_overrides):
        script_rel = (
            "packages/package/remove/removepackage-open-webui"
            if action == "remove"
            else "packages/package/install/installpackage-open-webui"
        )
        rebased = self.rewrite((ROOT / script_rel).read_text())
        script_path = self.root / f"run-{action}.sh"
        script_path.write_text(rebased)
        script_path.chmod(0o755)

        env = {
            **os.environ,
            "PATH": f"{self.mock_bin}:/usr/bin:/bin",
            "TEST_ROOT": str(self.root),
            "TEST_REAL_PYTHON3": sys.executable,
            "TEST_REPO_ROOT": str(ROOT),
            "AF_PACKAGE_ACTION": action,
            "AF_JOB_SCRATCH_ROOT": str(self.root / "var/tmp/af-scratch"),
            "AF_OPEN_WEBUI_READY_ATTEMPTS": "3",
            "AF_OPEN_WEBUI_MIN_OPT_MB": "10",
            "TMPDIR": str(self.root / "tmp"),
            "HOME": str(self.root / "home"),
            "MASTER_USER": "admin",
            "MASTER_PASS": "SuperSecretMasterPass!99",
            "AF_CONFIG_PASS": "",
            "AF_GITHUB_TOKEN": "ghp_SecretTokenShouldNeverLeakToPip",
            "DELETE_DATA": "false",
            **env_overrides,
        }
        snapshot = {
            k: v for k, v in env.items()
            if k.startswith("TEST_") or k in ("AF_JOB_SCRATCH_ROOT", "AF_OPEN_WEBUI_TEST_ELAPSED_FILE")
        }
        (self.root / ".test-env.json").write_text(json.dumps(snapshot))
        res = subprocess.run(
            ["/bin/bash", str(script_path)],
            env=env,
            stdin=subprocess.DEVNULL,
            capture_output=True,
            text=True,
            timeout=180,
        )
        return res

    @property
    def env_file(self):
        return self.root / "etc/open-webui/open-webui.env"

    @property
    def bootstrap_env(self):
        return self.root / "etc/open-webui/.bootstrap-admin.env"

    @property
    def unit_file(self):
        return self.root / "etc/systemd/system/af-open-webui.service"

    @property
    def app_dir(self):
        return self.root / "opt/open-webui"

    @property
    def data_dir(self):
        return self.root / "var/lib/open-webui"

    @property
    def lock_file(self):
        return self.root / "install/.open-webui.lock"

    @property
    def retained_file(self):
        return self.root / "install/.open-webui.retained"

    def parse_env(self):
        result = {}
        for line in self.env_file.read_text().splitlines():
            line = line.strip()
            if not line or line.startswith("#") or "=" not in line:
                continue
            k, v = line.split("=", 1)
            result[k] = v
        return result

    def commands(self):
        p = self.root / "commands.jsonl"
        if not p.exists():
            return []
        return [json.loads(line) for line in p.read_text().splitlines() if line.strip()]

    def jsonl(self, name):
        p = self.root / name
        if not p.exists():
            return []
        return [json.loads(line) for line in p.read_text().splitlines() if line.strip()]

    def seed_user_db(self, email="admin@aether.local", empty=False, role="admin"):
        self.data_dir.mkdir(parents=True, exist_ok=True)
        db = self.data_dir / "webui.db"
        conn = sqlite3.connect(str(db))
        conn.execute('CREATE TABLE IF NOT EXISTS "user" (id TEXT PRIMARY KEY, email TEXT, name TEXT, role TEXT)')
        if not empty:
            conn.execute('INSERT INTO "user" (id, email, name, role) VALUES (?, ?, ?, ?)', ("u1", email, "admin", role))
        conn.commit()
        conn.close()


@unittest.skipUnless(os.name == "posix" and shutil.which("bash"), "Requires Linux Bash")
class OpenWebUIInstallerTests(unittest.TestCase):
    def test_fresh_install_env_unit_cpu_torch_sanitized_env_and_bootstrap_restart(self):
        with OpenWebUIFixture() as fx:
            res = fx.run("install", AF_APP_PORT="18405", AF_CONFIG_PASS="UniqueAdminPass#42")
            self.assertEqual(res.returncode, 0, res.stdout + res.stderr)

            # Progress milestones + admin login email reported (never password)
            self.assertIn("[PROGRESS:10]", res.stdout)
            self.assertIn("[PROGRESS:100]", res.stdout)
            self.assertIn("admin@aether.local", res.stdout)

            # Env file checks (mode 0600, loopback bind, port, STATIC_DIR, telemetry off, caches)
            self.assertTrue(fx.env_file.is_file())
            self.assertEqual(fx.env_file.stat().st_mode & 0o777, 0o600)
            env_map = fx.parse_env()
            self.assertEqual(env_map["HOST"], "127.0.0.1")
            self.assertEqual(env_map["PORT"], "18405")
            self.assertEqual(env_map["DATA_DIR"], str(fx.data_dir))
            self.assertEqual(env_map["STATIC_DIR"], str(fx.data_dir / "static"))
            self.assertEqual(env_map["OLLAMA_BASE_URL"], "http://127.0.0.1:11434")
            self.assertEqual(env_map["ENABLE_SIGNUP"], "false")
            self.assertEqual(env_map["ENABLE_PIP_INSTALL_FRONTMATTER_REQUIREMENTS"], "false")
            self.assertEqual(env_map["SCARF_NO_ANALYTICS"], "true")
            self.assertEqual(env_map["DO_NOT_TRACK"], "true")
            self.assertEqual(env_map["ANONYMIZED_TELEMETRY"], "false")
            self.assertEqual(len(env_map["WEBUI_SECRET_KEY"]), 64)

            # STATIC_DIR seeded two-pass: open_webui/static first (swagger-ui/*) then frontend/static overlay
            self.assertTrue((fx.data_dir / "static/swagger-ui/swagger-ui-bundle.js").is_file())
            self.assertEqual(
                (fx.data_dir / "static/swagger-ui").stat().st_mode & 0o777,
                0o750,
                "Newly created STATIC_DIR subdirs must be fchmod'd to 0o750 (not 0o700 under umask 077)",
            )
            self.assertTrue((fx.data_dir / "static/swagger-ui/swagger-ui.css").is_file())
            self.assertEqual((fx.data_dir / "static/backend-only.txt").read_text(), "from-backend-static\n")
            self.assertTrue((fx.data_dir / "static/favicon.png").is_file())
            self.assertEqual((fx.data_dir / "static/favicon.png").read_bytes(), b"PNG-STATIC-ASSET-0.14.0")
            self.assertTrue((fx.data_dir / "static/loader.js").is_file())

            # Systemd unit hardening and ExecStart
            unit = fx.unit_file.read_text()
            self.assertIn("User=open-webui", unit)
            self.assertIn("Group=open-webui", unit)
            self.assertIn("NoNewPrivileges=yes", unit)
            self.assertIn("ProtectSystem=strict", unit)
            self.assertIn("ReadWritePaths=" + str(fx.data_dir), unit)
            self.assertIn("After=network-online.target af-ollama.service", unit)
            self.assertNotIn("Requires=af-ollama.service", unit)
            self.assertIn("ExecStart=" + str(fx.app_dir) + "/.venv/bin/open-webui serve --host ${HOST} --port ${PORT}", unit)

            # Supply-chain checks:
            # 1) NO unpinned --upgrade pip wheel setuptools
            # 2) Exact CPU torch==2.9.1+cpu installed with --require-hashes --no-deps --only-binary=:all:
            # 3) Verified backend/requirements.lock installed with --require-hashes --no-deps --only-binary=:all:
            # 4) Verified open-webui wheel installed with --no-deps
            pip_cmds = [c for c in fx.commands() if c[0] == "pip" and "install" in c]
            self.assertFalse(
                any("--upgrade" in c and "pip" in c for c in pip_cmds),
                f"Unpinned --upgrade pip wheel setuptools must not be run: {pip_cmds}",
            )
            torch_idx = next(
                (i for i, c in enumerate(pip_cmds)
                 if "https://download.pytorch.org/whl/cpu" in c
                 and "--require-hashes" in c
                 and "--no-deps" in c
                 and "--only-binary=:all:" in c
                 and any(a.endswith("/torch.lock") for a in c)),
                None,
            )
            torch_deps_idx = next(
                (i for i, c in enumerate(pip_cmds)
                 if "--require-hashes" in c
                 and "--no-deps" in c
                 and "--only-binary=:all:" in c
                 and any(a.endswith("/torch-deps.lock") for a in c)),
                None,
            )
            lock_idx = next(
                (i for i, c in enumerate(pip_cmds)
                 if "--require-hashes" in c
                 and "--no-deps" in c
                 and "--only-binary=:all:" in c
                 and any(a.endswith("/requirements.lock") for a in c)),
                None,
            )
            wheel_idx = next(
                (i for i, c in enumerate(pip_cmds)
                 if "--no-deps" in c
                 and "--no-index" in c
                 and any(arg.endswith("open_webui-0.14.0-py3-none-any.whl") for arg in c)),
                None,
            )
            self.assertIsNotNone(torch_idx, f"Missing hash-pinned CPU torch install in {pip_cmds}")
            self.assertIsNotNone(torch_deps_idx, f"Missing hash-pinned torch-deps.lock install in {pip_cmds}")
            self.assertIsNotNone(lock_idx, f"Missing hash-pinned requirements.lock install in {pip_cmds}")
            self.assertIsNotNone(wheel_idx, f"Missing --no-index --no-deps local wheel install in {pip_cmds}")
            self.assertLess(torch_idx, torch_deps_idx)
            self.assertLess(torch_deps_idx, lock_idx)
            self.assertLess(lock_idx, wheel_idx)
            for pcmd in pip_cmds:
                self.assertIn("--timeout", pcmd, f"pip install missing --timeout: {pcmd}")
                self.assertEqual(pcmd[pcmd.index("--timeout") + 1], "60")
                self.assertIn("--retries", pcmd, f"pip install missing --retries: {pcmd}")
                self.assertEqual(pcmd[pcmd.index("--retries") + 1], "3")

            # Verify torch.lock and torch-deps.lock (sympy, mpmath, networkx, jinja2) hashes
            pip_locks = fx.jsonl("pip-locks.jsonl")
            torch_lock_rec = next((r for r in pip_locks if r["req_file"].endswith("/torch.lock")), None)
            self.assertIsNotNone(torch_lock_rec)
            self.assertIn("torch==2.9.1+cpu \\", torch_lock_rec["content"])
            self.assertIn("--hash=sha256:" + ("a" * 62) + "12", torch_lock_rec["content"])
            torch_deps_rec = next((r for r in pip_locks if r["req_file"].endswith("/torch-deps.lock")), None)
            self.assertIsNotNone(torch_deps_rec)
            for dep_spec in ("sympy==1.14.0", "mpmath==1.3.0", "networkx==3.6.1", "jinja2==3.1.6"):
                self.assertRegex(
                    torch_deps_rec["content"],
                    re.escape(dep_spec) + r" --hash=sha256:[0-9a-f]{64}",
                    f"Missing hash-pinned {dep_spec} in {torch_deps_rec['content']}",
                )

            # Download max-time dynamically bounded within 3600s budget (>= 300s floor, <= planned 600s)
            wheel_curls = [c for c in fx.commands() if c[0] == "curl" and any("files.pythonhosted.org" in a for a in c)]
            self.assertTrue(wheel_curls)
            mt_idx = wheel_curls[0].index("--max-time")
            wheel_mt = int(wheel_curls[0][mt_idx + 1])
            self.assertGreaterEqual(wheel_mt, 300)
            self.assertLessEqual(wheel_mt, 600)
            rmt_idx = wheel_curls[0].index("--retry-max-time")
            self.assertEqual(int(wheel_curls[0][rmt_idx + 1]), wheel_mt)

            # runuser + env -i sanitized child env (no secrets; pip config isolated from /etc/pip.conf)
            runuser_envs = fx.jsonl("runuser-envs.jsonl")
            self.assertGreaterEqual(len(runuser_envs), 4)
            builder_envs = []
            for rec in runuser_envs:
                child_env = rec["env"]
                self.assertNotIn("MASTER_PASS", child_env)
                self.assertNotIn("AF_CONFIG_PASS", child_env)
                self.assertNotIn("AF_GITHUB_TOKEN", child_env)
                self.assertIn("LANG", child_env)
                if rec["cmd"] and (rec["cmd"][0].endswith("/pip") or "-m" in rec["cmd"]):
                    builder_envs.append(child_env)
            self.assertGreaterEqual(len(builder_envs), 4)
            for b_env in builder_envs:
                self.assertEqual(b_env.get("PIP_CONFIG_FILE"), "/dev/null")
                self.assertEqual(b_env.get("PIP_NO_INPUT"), "1")
                self.assertEqual(b_env.get("PIP_DISABLE_PIP_VERSION_CHECK"), "1")

            # Staged venv Python must NEVER be executed as root (no importlib.metadata probe via venv python)
            cmds = fx.commands()
            staged_py_execs = [
                c for c in cmds
                if c[0] == "python" and any("importlib.metadata" in a for a in c)
            ]
            self.assertEqual(staged_py_execs, [], f"Staged venv Python must not run as root: {staged_py_execs}")

            # All root-side python3 probes pass -I
            py_probes = [c for c in cmds if c[0] in ("python3", "python3.12", "python3.11") and "-c" in c]
            self.assertTrue(py_probes)
            for probe in py_probes:
                self.assertIn("-I", probe, f"Root-side Python probe missing -I: {probe}")

            # Headless admin bootstrap: first restart had .bootstrap-admin.env (0600),
            # then it was deleted and a SECOND restart cleared WEBUI_ADMIN_PASSWORD from process env!
            seen_bootstrap = (fx.root / "bootstrap-env-seen-on-start").read_text()
            self.assertIn('WEBUI_ADMIN_EMAIL="admin@aether.local"', seen_bootstrap)
            self.assertIn('WEBUI_ADMIN_PASSWORD="UniqueAdminPass#42"', seen_bootstrap)
            self.assertEqual((fx.root / "bootstrap-env-mode-on-start").read_text(), "0o600")
            self.assertFalse(fx.bootstrap_env.exists())

            starts = fx.jsonl("service-starts.jsonl")
            self.assertEqual(len(starts), 2, f"Expected bootstrap start + clean restart, got {starts}")
            self.assertTrue(starts[0]["bootstrap_exists"])
            self.assertFalse(starts[1]["bootstrap_exists"])

            # Readiness probed twice (both BEFORE lock was written), second time without bootstrap file
            probes = fx.jsonl("readiness-urls.jsonl")
            self.assertGreaterEqual(len(probes), 2)
            self.assertTrue(all(not p["lock_existed"] for p in probes))
            self.assertFalse(probes[-1]["bootstrap_existed"])

            # Secrets never leaked in stdout, stderr, or command argv
            all_argv = "\n".join(" ".join(c) for c in cmds)
            combined = res.stdout + res.stderr + all_argv
            self.assertNotIn("UniqueAdminPass#42", combined)
            self.assertNotIn("SuperSecretMasterPass!99", combined)
            self.assertNotIn("ghp_SecretTokenShouldNeverLeakToPip", combined)
            self.assertNotIn(env_map["WEBUI_SECRET_KEY"], combined)

            # Version receipt, lock, and venv relocation
            self.assertEqual((fx.app_dir / ".af-version").read_text().strip(), "0.14.0")
            self.assertTrue(fx.lock_file.exists())
            cli_text = (fx.app_dir / ".venv/bin/open-webui").read_text()
            self.assertTrue(cli_text.startswith(f"#!{fx.app_dir}/.venv/bin/python3\n"), cli_text)
            self.assertFalse(list((fx.root / "opt").glob(".af-open-webui-build.*")))
            self.assertFalse(list((fx.root / "opt").glob("open-webui.af-backup.*")))
            self.assertFalse(list((fx.root / "var/backups").glob("aetherflow-open-webui.*")))

    def test_large_metadata_payloads_avoid_e2big_and_isolate_pbs_app_id(self):
        with OpenWebUIFixture() as fx:
            # Pre-build synthetic wheel so we can also pass AF_OPEN_WEBUI_SHA256 to confirm
            # standalone CPython download uses distinct app id "python-standalone" and doesn't collide.
            whl_name = "open_webui-0.14.0-py3-none-any.whl"
            whl_file = fx.root / "artifacts" / whl_name
            whl_file.parent.mkdir(parents=True, exist_ok=True)
            with zipfile.ZipFile(whl_file, "w") as zf:
                zf.writestr("open_webui-0.14.0.dist-info/METADATA", "Name: open-webui\nVersion: 0.14.0\n")
                zf.writestr("open_webui/__init__.py", "VERSION = '0.14.0'\n")
            whl_sha = hashlib.sha256(whl_file.read_bytes()).hexdigest()

            # >250 KiB PyPI JSON + >250 KiB PBS release JSON (both exceed Linux 128 KiB MAX_ARG_STRLEN)
            # Also set AF_DOWNLOAD_CHECKSUM_FILE to confirm PBS and sdist downloads unset it cleanly.
            bogus_csum = fx.root / "tmp/bogus-checksums.txt"
            bogus_csum.write_text("0" * 64 + "  wrong.tar.gz\n")
            res = fx.run(
                "install",
                TEST_SYSTEM_PYTHON_VER="3.13.2",
                TEST_NO_ALT_PYTHONS="1",
                TEST_PBS_PYTHON_VER="3.12.16",
                TEST_PAD_PYPI_KB="260",
                TEST_PAD_PBS_KB="280",
                AF_OPEN_WEBUI_SHA256=whl_sha,
                AF_DOWNLOAD_CHECKSUM_FILE=str(bogus_csum),
            )
            self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
            self.assertTrue((fx.app_dir / "python/bin/python3").exists())
            self.assertTrue(fx.lock_file.exists())

    def test_rejects_versions_below_0_14_0_before_mutation(self):
        for bad_ver in ("0.6.43", "0.7.0", "0.13.5", "0.14.0a1"):
            with self.subTest(target=bad_ver), OpenWebUIFixture() as fx:
                res = fx.run("install", AF_TARGET_VERSION=bad_ver)
                self.assertNotEqual(res.returncode, 0)
                self.assertIn("0.14.0", res.stdout + res.stderr)
                mutating = [c for c in fx.commands() if c[0] not in ("python3", "python")]
                self.assertEqual(mutating, [])
                self.assertFalse(fx.lock_file.exists())

        # Also reject if unpinned PyPI resolves to < 0.14.0
        with OpenWebUIFixture() as fx:
            res = fx.run("install", TEST_PYPI_VERSION="0.13.5")
            self.assertNotEqual(res.returncode, 0)
            self.assertIn("0.14.0", res.stdout + res.stderr)
            self.assertFalse(fx.app_dir.exists())
            self.assertFalse(fx.lock_file.exists())

        # 0.14.0 is accepted (minimum supported/tested baseline)
        with OpenWebUIFixture() as fx:
            res = fx.run("install", AF_TARGET_VERSION="0.14.0", TEST_PYPI_VERSION="0.14.0")
            self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
            self.assertEqual((fx.app_dir / ".af-version").read_text().strip(), "0.14.0")

    def test_admin_seed_verification_failure_rolls_back_without_lock(self):
        with OpenWebUIFixture() as fx:
            res = fx.run("install", TEST_FAILURE="no-admin-created")
            self.assertNotEqual(res.returncode, 0)
            self.assertIn("no admin account was created", res.stdout + res.stderr)
            self.assertFalse(fx.lock_file.exists())
            self.assertFalse(fx.app_dir.exists())
            self.assertFalse(fx.unit_file.exists())
            self.assertFalse(fx.bootstrap_env.exists())
            # Loopback signup fallback must NOT exist
            signup_curls = [c for c in fx.commands() if c[0] == "curl" and any("/api/v1/auths/signup" in a for a in c)]
            self.assertEqual(signup_curls, [])

    def test_bcrypt_72_byte_password_limit_enforced_before_mutation(self):
        for label, pw in (
            ("73-ascii", "A" * 73),
            ("multibyte-utf8", "é" * 40),  # 40 chars = 80 UTF-8 bytes
        ):
            with self.subTest(case=label), OpenWebUIFixture() as fx:
                res = fx.run("install", AF_CONFIG_PASS=pw)
                self.assertNotEqual(res.returncode, 0)
                self.assertIn("72-byte", res.stdout + res.stderr)
                self.assertNotIn(pw, res.stdout + res.stderr)
                apt_cmds = [c for c in fx.commands() if c[0] == "apt-get"]
                self.assertEqual(apt_cmds, [])
                self.assertFalse(fx.lock_file.exists())

        # Exact 72-byte password is accepted
        with OpenWebUIFixture() as fx:
            res = fx.run("install", AF_CONFIG_PASS="B" * 72)
            self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
            self.assertTrue(fx.lock_file.exists())

    def test_python_probe_requires_ensurepip_and_pep440_compatible_release(self):
        # Missing ensurepip on host Python 3.12 triggers standalone CPython fallback
        # AND drops python3-venv from apt-get install (standalone CPython bundles venv+ensurepip).
        with OpenWebUIFixture() as fx:
            res = fx.run(
                "install",
                TEST_SYSTEM_PYTHON_VER="3.12.3",
                TEST_MISSING_ENSUREPIP="1",
                TEST_PBS_PYTHON_VER="3.12.16",
            )
            self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
            self.assertTrue((fx.app_dir / "python/bin/python3").exists())
            apt_installs = [c for c in fx.commands() if c[0] == "apt-get" and "install" in c]
            self.assertTrue(apt_installs)
            for ac in apt_installs:
                self.assertNotIn("python3-venv", ac, f"python3-venv should be omitted when standalone CPython is staged: {ac}")

        # PEP 440 ~=3.11 means >=3.11, ==3.* -> MUST accept host Python 3.12.3 without standalone download
        # and keep python3-venv in apt-get install.
        with OpenWebUIFixture() as fx:
            res = fx.run(
                "install",
                TEST_REQUIRES_PYTHON="~=3.11",
                TEST_SYSTEM_PYTHON_VER="3.12.3",
            )
            self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
            self.assertFalse((fx.app_dir / "python").exists(), "~=3.11 should accept 3.12.3 directly")
            apt_installs = [c for c in fx.commands() if c[0] == "apt-get" and "install" in c]
            self.assertTrue(apt_installs)
            for ac in apt_installs:
                self.assertIn("python3-venv", ac, f"python3-venv should be kept when using system Python: {ac}")

        # PEP 440 ~=3.12.5 means >=3.12.5, ==3.12.* -> rejects 3.12.3 and picks standalone 3.12.16
        with OpenWebUIFixture() as fx:
            res = fx.run(
                "install",
                TEST_REQUIRES_PYTHON="~=3.12.5",
                TEST_SYSTEM_PYTHON_VER="3.12.3",
                TEST_NO_ALT_PYTHONS="1",
                TEST_PBS_PYTHON_VER="3.12.16",
            )
            self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
            self.assertTrue((fx.app_dir / "python/bin/python3").exists())

    def test_bind_address_normalization_retained_host_and_readiness_url(self):
        cases = (
            ("[::1]", "::1", "http://[::1]:18410/health"),
            ("::", "::", "http://[::1]:18410/health"),
            ("0.0.0.0", "0.0.0.0", "http://127.0.0.1:18410/health"),
            ("127.0.0.2", "127.0.0.2", "http://127.0.0.2:18410/health"),
        )
        for raw_bind, expected_host, expected_url in cases:
            with self.subTest(bind=raw_bind), OpenWebUIFixture() as fx:
                res = fx.run(
                    "install",
                    AF_APP_PORT="18410",
                    AF_BIND_ADDRESS=raw_bind,
                    AF_ADMIN_EMAIL="ops@example.org",
                )
                self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
                self.assertEqual(fx.parse_env()["HOST"], expected_host)
                probes = fx.jsonl("readiness-urls.jsonl")
                self.assertTrue(any(p["url"] == expected_url for p in probes), probes)
                self.assertIn("ops@example.org", res.stdout)

        # Retained env missing HOST, DATA_DIR, and STATIC_DIR gets all three backfilled on update/reinstall
        with OpenWebUIFixture() as fx:
            fx.env_file.parent.mkdir(parents=True, exist_ok=True)
            fx.env_file.write_text("PORT=8405\nWEBUI_SECRET_KEY=retained-key-1234\n")
            fx.env_file.chmod(0o600)
            fx.seed_user_db()
            res = fx.run("reinstall", AF_APP_PORT="18411")
            self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
            env_map = fx.parse_env()
            self.assertEqual(env_map["HOST"], "127.0.0.1")
            self.assertEqual(env_map["DATA_DIR"], str(fx.data_dir))
            self.assertEqual(env_map["STATIC_DIR"], str(fx.data_dir / "static"))
            self.assertEqual(env_map["WEBUI_SECRET_KEY"], "retained-key-1234")

        # Invalid AF_BIND_ADDRESS rejected before any host commands
        for bad_bind in ("not a host", "[127.0.0.1]", "127.0.0.1:8080", "evil;cmd"):
            with self.subTest(bad_bind=bad_bind), OpenWebUIFixture() as fx:
                res = fx.run("install", AF_BIND_ADDRESS=bad_bind)
                self.assertNotEqual(res.returncode, 0)
                mutating = [c for c in fx.commands() if c[0] not in ("python3", "python")]
                self.assertEqual(mutating, [])

    def test_retained_external_database_url_refused_before_mutation(self):
        for db_line in (
            "DATABASE_URL=postgresql://owui:SuperDbSecret99@db.internal:5432/openwebui\n",
            "DATABASE_URL=mysql+pymysql://owui:SuperDbSecret99@db.internal:3306/openwebui\n",
            "DATABASE_TYPE=postgresql\n",
        ):
            with self.subTest(db_line=db_line.strip()), OpenWebUIFixture() as fx:
                first = fx.run("install", TEST_PYPI_VERSION="0.14.0")
                self.assertEqual(first.returncode, 0, first.stdout + first.stderr)
                with fx.env_file.open("a") as fh:
                    fh.write(db_line)
                (fx.root / "commands.jsonl").unlink()

                upd = fx.run("update", TEST_PYPI_VERSION="0.14.3")
                self.assertNotEqual(upd.returncode, 0)
                self.assertNotIn("SuperDbSecret99", upd.stdout + upd.stderr)
                self.assertEqual((fx.app_dir / ".af-version").read_text().strip(), "0.14.0")
                stop_cmds = [c for c in fx.commands() if c[:2] == ["systemctl", "stop"]]
                self.assertEqual(stop_cmds, [])
                self.assertTrue((fx.root / "active-af-open-webui.service").exists())

    def test_standalone_cpython_fallback_digest_failures_and_tag_validation(self):
        with OpenWebUIFixture() as fx:
            res = fx.run(
                "install",
                TEST_SYSTEM_PYTHON_VER="3.13.2",
                TEST_NO_ALT_PYTHONS="1",
                TEST_PBS_PYTHON_VER="3.12.16",
            )
            self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
            self.assertTrue((fx.app_dir / "python/bin/python3").exists())
            venv_py3 = fx.app_dir / ".venv/bin/python3"
            self.assertTrue(venv_py3.is_symlink())
            self.assertEqual(os.readlink(venv_py3), str(fx.app_dir / "python/bin/python3"))
            pyvenv_cfg = (fx.app_dir / ".venv/pyvenv.cfg").read_text()
            self.assertIn(str(fx.app_dir / "python/bin/python3"), pyvenv_cfg)
            self.assertNotIn(".af-open-webui-build.", pyvenv_cfg)

        for failure in ("missing-pbs-digest", "bad-pbs-digest", "corrupt-pbs"):
            with self.subTest(failure=failure), OpenWebUIFixture() as fx:
                res = fx.run(
                    "install",
                    TEST_SYSTEM_PYTHON_VER="3.13.2",
                    TEST_NO_ALT_PYTHONS="1",
                    TEST_FAILURE=failure,
                )
                self.assertNotEqual(res.returncode, 0)
                self.assertFalse(fx.app_dir.exists())
                self.assertFalse(fx.lock_file.exists())

        # Invalid AF_PYTHON_STANDALONE_TAG rejected early
        for bad_tag in ("../evil", "20261215/extra", "bad tag"):
            with self.subTest(bad_tag=bad_tag), OpenWebUIFixture() as fx:
                res = fx.run("install", AF_PYTHON_STANDALONE_TAG=bad_tag)
                self.assertNotEqual(res.returncode, 0)
                mutating = [c for c in fx.commands() if c[0] not in ("python3", "python")]
                self.assertEqual(mutating, [])

    def test_missing_or_mismatched_pypi_checksum_fails_closed_before_mutation(self):
        for failure in ("missing-pypi-digest", "bad-pypi-digest", "corrupt-wheel"):
            with self.subTest(failure=failure), OpenWebUIFixture() as fx:
                first = fx.run("install", TEST_PYPI_VERSION="0.14.0")
                self.assertEqual(first.returncode, 0, first.stdout + first.stderr)
                (fx.root / "commands.jsonl").unlink()
                prior_env = fx.env_file.read_text()

                bad = fx.run("update", TEST_PYPI_VERSION="0.14.3", TEST_FAILURE=failure)
                self.assertNotEqual(bad.returncode, 0)
                self.assertEqual((fx.app_dir / ".af-version").read_text().strip(), "0.14.0")
                self.assertEqual(fx.env_file.read_text(), prior_env)
                stop_cmds = [c for c in fx.commands() if c[:2] == ["systemctl", "stop"]]
                self.assertEqual(stop_cmds, [])
                self.assertTrue((fx.root / "active-af-open-webui.service").exists())

    def test_update_target_pin_preserves_secrets_and_blocks_downgrade(self):
        with OpenWebUIFixture() as fx:
            first = fx.run("install", TEST_PYPI_VERSION="0.14.0", AF_APP_PORT="8405")
            self.assertEqual(first.returncode, 0, first.stdout + first.stderr)
            original_secret = fx.parse_env()["WEBUI_SECRET_KEY"]
            with fx.env_file.open("a") as fh:
                fh.write("OPENAI_API_KEY=custom-operator-key\n")
            (fx.root / "bootstrap-env-seen-on-start").unlink(missing_ok=True)
            (fx.root / "service-starts.jsonl").unlink(missing_ok=True)

            # Update with explicit AF_TARGET_VERSION pin (existing user in webui.db -> single restart, no bootstrap env)
            upd = fx.run("update", AF_TARGET_VERSION="0.14.3", TEST_PYPI_VERSION="0.14.3", AF_APP_PORT="18406")
            self.assertEqual(upd.returncode, 0, upd.stdout + upd.stderr)
            self.assertEqual((fx.app_dir / ".af-version").read_text().strip(), "0.14.3")
            env_map = fx.parse_env()
            self.assertEqual(env_map["WEBUI_SECRET_KEY"], original_secret)
            self.assertEqual(env_map["OPENAI_API_KEY"], "custom-operator-key")
            self.assertEqual(env_map["PORT"], "18406")
            self.assertEqual(fx.env_file.stat().st_mode & 0o777, 0o600)
            self.assertFalse((fx.root / "bootstrap-env-seen-on-start").exists())
            self.assertEqual(len(fx.jsonl("service-starts.jsonl")), 1)

            # Downgrade attempt without AF_ALLOW_DOWNGRADE=1 fails before touching service
            (fx.root / "commands.jsonl").unlink()
            down = fx.run("update", AF_TARGET_VERSION="0.14.0", TEST_PYPI_VERSION="0.14.0")
            self.assertNotEqual(down.returncode, 0)
            self.assertEqual((fx.app_dir / ".af-version").read_text().strip(), "0.14.3")
            stop_cmds = [c for c in fx.commands() if c[:2] == ["systemctl", "stop"]]
            self.assertEqual(stop_cmds, [])

    def test_failed_activation_rolls_back_sqlite_wal_shm_app_on_opt_and_excludes_cache(self):
        for failure in ("restart", "health"):
            with self.subTest(failure=failure), OpenWebUIFixture() as fx:
                first = fx.run("install", TEST_PYPI_VERSION="0.14.0", AF_APP_PORT="8405")
                self.assertEqual(first.returncode, 0, first.stdout + first.stderr)

                # Build a real WAL-mode SQLite DB with an uncheckpointed WAL row so we verify
                # the true rollback contract: .db + -wal are restored byte-for-byte, volatile
                # -shm is excluded from snapshot and any migrated -shm is removed on rollback.
                db_path = fx.data_dir / "webui.db"
                db_path.unlink(missing_ok=True)
                (fx.data_dir / "webui.db-wal").unlink(missing_ok=True)
                (fx.data_dir / "webui.db-shm").unlink(missing_ok=True)
                setup = sqlite3.connect(str(db_path))
                setup.execute("PRAGMA journal_mode=WAL")
                setup.execute('CREATE TABLE "user" (id TEXT PRIMARY KEY, email TEXT, name TEXT, role TEXT)')
                setup.execute(
                    'INSERT INTO "user" (id, email, name, role) VALUES (?, ?, ?, ?)',
                    ("u1", "admin@aether.local", "admin", "admin"),
                )
                setup.commit()
                setup.execute("PRAGMA wal_checkpoint(TRUNCATE)")
                setup.close()

                # Hold a reader open briefly so a second row stays uncheckpointed in webui.db-wal,
                # then keep the WAL file intact by disabling autocheckpoint and closing cleanly.
                reader = sqlite3.connect(str(db_path))
                reader.execute("BEGIN")
                reader.execute('SELECT count(*) FROM "user"').fetchall()
                writer = sqlite3.connect(str(db_path))
                writer.execute("PRAGMA wal_autocheckpoint=0")
                writer.execute(
                    'INSERT INTO "user" (id, email, name, role) VALUES (?, ?, ?, ?)',
                    ("u2", "wal-user@aether.local", "waluser", "user"),
                )
                writer.commit()
                writer.close()
                orig_db_bytes = db_path.read_bytes()
                orig_wal_bytes = (fx.data_dir / "webui.db-wal").read_bytes()
                self.assertGreater(len(orig_wal_bytes), 0)
                reader.close()
                # Re-write exact uncheckpointed db+wal and a live -shm sentinel (reader.close checkpoints on last conn)
                db_path.write_bytes(orig_db_bytes)
                (fx.data_dir / "webui.db-wal").write_bytes(orig_wal_bytes)
                (fx.data_dir / "webui.db-shm").write_bytes(b"LIVE-VOLATILE-SHM-V1")

                cache_model = fx.data_dir / "cache/huggingface/huge-model.bin"
                cache_model.parent.mkdir(parents=True, exist_ok=True)
                cache_model.write_bytes(b"MULTI-GB-CACHE-SENTINEL")
                upload_file = fx.data_dir / "uploads/operator-upload.pdf"
                upload_file.parent.mkdir(parents=True, exist_ok=True)
                upload_file.write_bytes(b"OPERATOR-UPLOAD-SENTINEL")
                prior_env = fx.env_file.read_text()
                prior_unit = fx.unit_file.read_text()

                bad = fx.run(
                    "update",
                    TEST_PYPI_VERSION="0.14.3",
                    AF_APP_PORT="18499",
                    TEST_FAILURE=failure,
                    TEST_MUTATE_DB_ON_START="1",
                )
                self.assertNotEqual(bad.returncode, 0)
                # Confirm old app backup was kept on /opt and cache/, uploads/, and volatile -shm were excluded
                obs = json.loads((fx.root / "backup-observation.json").read_text())
                self.assertTrue(obs["opt_backups"], f"Expected /opt/open-webui.af-backup.* in {obs}")
                self.assertFalse(obs.get("cache_copied", True), f"cache/ should be excluded from snapshot: {obs}")
                self.assertFalse(obs.get("uploads_copied", True), f"uploads/ should be excluded from snapshot: {obs}")
                self.assertFalse(obs.get("shm_copied", True), f"volatile -shm should be excluded from snapshot: {obs}")

                # Everything rolled back cleanly: .db + -wal restored byte-for-byte, migrated -shm deleted,
                # and SQLite reads both checkpointed and uncheckpointed WAL rows cleanly after rollback.
                self.assertEqual((fx.app_dir / ".af-version").read_text().strip(), "0.14.0")
                self.assertEqual(db_path.read_bytes(), orig_db_bytes)
                self.assertEqual((fx.data_dir / "webui.db-wal").read_bytes(), orig_wal_bytes)
                self.assertFalse(
                    (fx.data_dir / "webui.db-shm").exists(),
                    "Migrated/stale webui.db-shm must be removed on rollback so SQLite rebuilds it from -wal",
                )
                verify_conn = sqlite3.connect(str(db_path))
                try:
                    rows = sorted(verify_conn.execute('SELECT id, email, role FROM "user"').fetchall())
                finally:
                    verify_conn.close()
                self.assertEqual(
                    rows,
                    [("u1", "admin@aether.local", "admin"), ("u2", "wal-user@aether.local", "user")],
                )
                self.assertEqual(cache_model.read_bytes(), b"MULTI-GB-CACHE-SENTINEL")
                self.assertEqual(upload_file.read_bytes(), b"OPERATOR-UPLOAD-SENTINEL")
                self.assertEqual(fx.env_file.read_text(), prior_env)
                self.assertEqual(fx.unit_file.read_text(), prior_unit)
                self.assertFalse(fx.bootstrap_env.exists())
                self.assertTrue((fx.root / "active-af-open-webui.service").exists())

    def test_incomplete_rollback_emits_receipt_leaves_service_stopped_and_retains_backups(self):
        with OpenWebUIFixture() as fx:
            first = fx.run("install", TEST_PYPI_VERSION="0.14.0", AF_APP_PORT="8405")
            self.assertEqual(first.returncode, 0, first.stdout + first.stderr)

            bad = fx.run("update", TEST_PYPI_VERSION="0.14.3", TEST_FAILURE="rollback-start")
            self.assertNotEqual(bad.returncode, 0)
            combined = bad.stdout + bad.stderr
            self.assertIn("incomplete_rollback", combined)
            self.assertIn("rollback", combined)
            # Service left stopped and recovery backups preserved
            self.assertFalse((fx.root / "active-af-open-webui.service").exists())
            preserved_var = list((fx.root / "var/backups").glob("aetherflow-open-webui.*"))
            self.assertTrue(preserved_var, "Expected recovery backup preserved in /var/backups")

    def test_failed_fresh_install_leaves_no_lock_app_or_bootstrap_secret(self):
        with OpenWebUIFixture() as fx:
            res = fx.run("install", TEST_FAILURE="health")
            self.assertNotEqual(res.returncode, 0)
            self.assertFalse(fx.lock_file.exists())
            self.assertFalse(fx.app_dir.exists())
            self.assertFalse(fx.unit_file.exists())
            self.assertFalse(fx.bootstrap_env.exists())

    def test_stale_staging_cleanup_and_logfile_override(self):
        with OpenWebUIFixture() as fx:
            stale_dir = fx.root / "opt/.af-open-webui-build.stale99"
            stale_dir.mkdir(parents=True)
            (stale_dir / "leftover").write_text("stale\n")

            outside = fx.root / "tmp/outside-keep"
            outside.mkdir(parents=True)
            (outside / "important").write_text("keep\n")
            stale_sym = fx.root / "opt/.af-open-webui-build.sym999"
            stale_sym.symlink_to(outside)

            custom_log = fx.root / "var/log/aetherflow/custom-open-webui.log"
            res = fx.run("install", LOGFILE=str(custom_log))
            self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
            self.assertFalse(stale_dir.exists(), "Stale staging dir owned by installer must be cleaned")
            self.assertEqual((outside / "important").read_text(), "keep\n")
            self.assertTrue(custom_log.is_file())

    def test_invalid_port_rejected_before_any_host_commands(self):
        for bad_port in ("80", "65536", "8405;touch bad", "notaport"):
            with self.subTest(port=bad_port), OpenWebUIFixture() as fx:
                res = fx.run("install", AF_APP_PORT=bad_port)
                self.assertNotEqual(res.returncode, 0)
                mutating = [c for c in fx.commands() if c[0] not in ("python3", "python")]
                self.assertEqual(mutating, [])
                self.assertFalse(fx.lock_file.exists())

    def test_retained_uninstall_reinstall_delete_data_purge_and_symlink_safety(self):
        with OpenWebUIFixture() as fx:
            first = fx.run("install", AF_APP_PORT="8405")
            self.assertEqual(first.returncode, 0, first.stdout + first.stderr)
            (fx.data_dir / "operator-data.sentinel").write_text("keep-me\n")
            prior_secret = fx.parse_env()["WEBUI_SECRET_KEY"]

            # Default retained uninstall (DELETE_DATA=false) also purges stale /opt/.af-open-webui-build.* dirs
            fx.bootstrap_env.write_text("STALE=1\n")
            stale_rem_build = fx.root / "opt/.af-open-webui-build.leftover1"
            stale_rem_build.mkdir(parents=True)
            (stale_rem_build / "junk").write_text("x\n")
            outside_rem = fx.root / "tmp/outside-rem-keep"
            outside_rem.mkdir(parents=True)
            (outside_rem / "keep").write_text("safe\n")
            stale_rem_sym = fx.root / "opt/.af-open-webui-build.sym123"
            stale_rem_sym.symlink_to(outside_rem)

            custom_rem_log = fx.root / "var/log/aetherflow/custom-remove.log"
            rem = fx.run("remove", DELETE_DATA="false", LOGFILE=str(custom_rem_log))
            self.assertEqual(rem.returncode, 0, rem.stdout + rem.stderr)
            self.assertTrue(custom_rem_log.is_file())
            self.assertFalse(fx.app_dir.exists())
            self.assertFalse(stale_rem_build.exists(), "Remover must purge stale /opt/.af-open-webui-build.* dirs")
            self.assertEqual((outside_rem / "keep").read_text(), "safe\n")
            self.assertFalse(fx.unit_file.exists())
            self.assertFalse(fx.lock_file.exists())
            self.assertFalse(fx.bootstrap_env.exists())
            self.assertTrue(fx.retained_file.exists())
            self.assertTrue((fx.data_dir / "operator-data.sentinel").exists())
            self.assertTrue(fx.env_file.exists())
            self.assertFalse((fx.root / "user-deleted").exists())

            # Reinstall restores service and preserves retained data + WEBUI_SECRET_KEY
            reinst = fx.run("reinstall", AF_APP_PORT="18408")
            self.assertEqual(reinst.returncode, 0, reinst.stdout + reinst.stderr)
            self.assertEqual(fx.parse_env()["WEBUI_SECRET_KEY"], prior_secret)
            self.assertEqual(fx.parse_env()["PORT"], "18408")
            self.assertEqual((fx.data_dir / "operator-data.sentinel").read_text(), "keep-me\n")
            self.assertTrue(fx.lock_file.exists())
            self.assertFalse(fx.retained_file.exists())

            # Explicit DELETE_DATA=true purge removes everything including /opt & /var backups and user
            stray_var_backup = fx.root / "var/backups/aetherflow-open-webui.stale1"
            stray_var_backup.mkdir(parents=True)
            stray_opt_backup = fx.root / "opt/open-webui.af-backup.stale1"
            stray_opt_backup.mkdir(parents=True)
            (stray_opt_backup / ".af-archive-owner").write_text("open-webui\n")

            purge = fx.run("remove", DELETE_DATA="true")
            self.assertEqual(purge.returncode, 0, purge.stdout + purge.stderr)
            self.assertFalse(fx.app_dir.exists())
            self.assertFalse(fx.data_dir.exists())
            self.assertFalse((fx.root / "etc/open-webui").exists())
            self.assertFalse(fx.unit_file.exists())
            self.assertFalse(fx.lock_file.exists())
            self.assertFalse(fx.retained_file.exists())
            self.assertFalse(stray_var_backup.exists())
            self.assertFalse(stray_opt_backup.exists())
            self.assertEqual((fx.root / "user-deleted").read_text().strip(), "open-webui")

        # Remover refuses symlinked /etc/open-webui BEFORE removing app tree, unit, or lock
        with OpenWebUIFixture() as fx:
            first = fx.run("install", TEST_PYPI_VERSION="0.14.0")
            self.assertEqual(first.returncode, 0, first.stdout + first.stderr)
            outside = fx.root / "tmp/outside-etc"
            outside.mkdir(parents=True)
            (outside / ".bootstrap-admin.env").write_text("KEEP=1\n")
            shutil.rmtree(fx.root / "etc/open-webui")
            (fx.root / "etc/open-webui").symlink_to(outside)
            (fx.root / "commands.jsonl").unlink()

            rem = fx.run("remove", DELETE_DATA="false")
            self.assertNotEqual(rem.returncode, 0)
            self.assertIn("Refusing symlinked configuration directory", rem.stdout + rem.stderr)
            self.assertTrue((outside / ".bootstrap-admin.env").exists())
            self.assertTrue(fx.app_dir.exists(), "Remover must refuse symlinked /etc/open-webui BEFORE removing /opt/open-webui")
            self.assertTrue(fx.unit_file.exists(), "Remover must refuse symlinked /etc/open-webui BEFORE removing systemd unit")
            self.assertTrue(fx.lock_file.exists(), "Remover must keep lock intact when refusing pre-mutation")
            self.assertEqual([c for c in fx.commands() if c[:2] == ["systemctl", "stop"]], [])
            self.assertEqual([c for c in fx.commands() if c[:2] == ["systemctl", "disable"]], [])

    def test_supply_chain_sdist_lock_fallback_torch_cpu_and_tamper_guards(self):
        # 1. Tampered/missing sdist digest, symlinked/traversal/unsafe lockfile, missing torch #sha256= all fail closed
        for failure in (
            "missing-sdist-digest",
            "bad-sdist-digest",
            "corrupt-sdist",
            "sdist-symlink-lock",
            "sdist-traversal-lock",
            "sdist-unsafe-directive",
            "missing-torch-hash",
        ):
            with self.subTest(failure=failure), OpenWebUIFixture() as fx:
                res = fx.run("install", TEST_FAILURE=failure)
                self.assertNotEqual(res.returncode, 0, f"Expected failure for {failure}")
                self.assertFalse(fx.app_dir.exists())
                self.assertFalse(fx.lock_file.exists())

        # 2. Installed torch lacking '+cpu' in dist-info METADATA fails closed
        with OpenWebUIFixture() as fx:
            res = fx.run("install", TEST_TORCH_INSTALLED_VER="2.9.1")
            self.assertNotEqual(res.returncode, 0)
            self.assertIn("+cpu", res.stdout + res.stderr)
            self.assertFalse(fx.app_dir.exists())
            self.assertFalse(fx.lock_file.exists())

        # 3. Missing sdist or sdist without backend/requirements.lock fails closed (no lockless fallback)
        for label, extra in (
            ("sdist-without-lock", {"TEST_SDIST_NO_LOCK": "1"}),
            ("missing-sdist", {"TEST_NO_SDIST": "1"}),
        ):
            with self.subTest(case=label), OpenWebUIFixture() as fx:
                res = fx.run("install", TEST_PYPI_VERSION="0.14.0", **extra)
                self.assertNotEqual(res.returncode, 0, f"Must fail closed on {label}")
                self.assertIn("requirements.lock", res.stdout + res.stderr)
                self.assertFalse(fx.app_dir.exists())
                self.assertFalse(fx.lock_file.exists())
                pip_cmds = [c for c in fx.commands() if c[0] == "pip"]
                self.assertEqual(pip_cmds, [])

    def test_wal_only_admin_probe_with_and_without_service_user(self):
        def create_wal_only_admin_db(db_path: Path):
            db_path.parent.mkdir(parents=True, exist_ok=True)
            setup = sqlite3.connect(str(db_path))
            setup.execute("PRAGMA journal_mode=WAL")
            setup.execute('CREATE TABLE "user" (id TEXT PRIMARY KEY, email TEXT, name TEXT, role TEXT)')
            setup.commit()
            setup.execute("PRAGMA wal_checkpoint(TRUNCATE)")
            setup.close()

            # Keep a reader snapshot open so the writer's admin insert stays ONLY in webui.db-wal!
            reader = sqlite3.connect(str(db_path))
            reader.execute("BEGIN")
            reader.execute('SELECT count(*) FROM "user"').fetchall()

            writer = sqlite3.connect(str(db_path))
            writer.execute("PRAGMA wal_autocheckpoint=0")
            writer.execute(
                'INSERT INTO "user" (id, email, name, role) VALUES (?, ?, ?, ?)',
                ("wal-admin", "wal@aether.local", "waladmin", "admin"),
            )
            writer.commit()
            writer.close()

            # Prove immutable=1 misses the uncheckpointed WAL-only admin row
            imm = sqlite3.connect(f"file:{db_path}?mode=ro&immutable=1", uri=True)
            imm_count = imm.execute('SELECT count(*) FROM "user"').fetchone()[0]
            imm.close()
            self.assertEqual(imm_count, 0, "Setup must keep admin row strictly in -wal")
            self.assertTrue((db_path.parent / (db_path.name + "-wal")).stat().st_size > 0)
            return reader

        # Case A: open-webui user ALREADY exists -> queries file:<db>?mode=ro via runuser -u open-webui
        with OpenWebUIFixture() as fx:
            (fx.root / "user-created").write_text("open-webui\n")
            reader = create_wal_only_admin_db(fx.data_dir / "webui.db")
            try:
                res = fx.run("reinstall", AF_CONFIG_PASS="")  # empty pass would fail if DB looked empty!
                self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
                # Confirm runuser -u open-webui was used for the read-only SQLite probe
                runuser_envs = fx.jsonl("runuser-envs.jsonl")
                sqlite_probes = [
                    r for r in runuser_envs
                    if r["cmd"] and r["cmd"][0] == "python3" and any("mode=ro" in a for a in r["cmd"])
                ]
                self.assertTrue(sqlite_probes, f"Expected runuser SQLite mode=ro probe in {runuser_envs}")
                self.assertFalse((fx.root / "bootstrap-env-seen-on-start").exists())
                self.assertIn("existing users retained", res.stdout)
                self.assertNotIn("admin@aether.local", res.stdout)
            finally:
                reader.close()

        # Case B: open-webui user does NOT exist yet -> O_NOFOLLOW copies only webui.db + -wal (NEVER -shm)
        with OpenWebUIFixture() as fx:
            reader = create_wal_only_admin_db(fx.data_dir / "webui.db")
            try:
                # Replace -shm with a dangling symlink before the pre-useradd check (copy must ignore -shm)
                shm_path = fx.data_dir / "webui.db-shm"
                shm_path.unlink(missing_ok=True)
                shm_path.symlink_to(fx.root / "tmp/nonexistent-shm-target")
                # Pre-create empty env file so validate_config_paths doesn't see a dangling -shm? Wait:
                # validate_config_paths checks webui.db-shm for symlinks, so test with an unreadable/corrupt
                # regular -shm sentinel instead (proving copy doesn't touch -shm).
                shm_path.unlink()
                shm_path.write_bytes(b"CORRUPT-LIVE-SHM-NEVER-COPY-THIS")
                res = fx.run("reinstall", AF_CONFIG_PASS="")
                self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
                self.assertFalse((fx.root / "bootstrap-env-seen-on-start").exists())
            finally:
                reader.close()

    def test_static_dir_two_pass_seeding_symlink_replacement_and_path_guards(self):
        # 1. Symlink at destination file inside STATIC_DIR is atomically replaced without modifying external target
        with OpenWebUIFixture() as fx:
            outside = fx.root / "tmp/outside-favicon.png"
            outside.write_bytes(b"EXTERNAL-UNTOUCHED")
            (fx.data_dir / "static").mkdir(parents=True, exist_ok=True)
            (fx.data_dir / "static/favicon.png").symlink_to(outside)

            res = fx.run("install")
            self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
            self.assertEqual(outside.read_bytes(), b"EXTERNAL-UNTOUCHED")
            self.assertFalse((fx.data_dir / "static/favicon.png").is_symlink())
            self.assertEqual((fx.data_dir / "static/favicon.png").read_bytes(), b"PNG-STATIC-ASSET-0.14.0")
            self.assertTrue((fx.data_dir / "static/swagger-ui/swagger-ui-bundle.js").is_file())

        # 2. Unsafe retained STATIC_DIR ('..' traversal, out-of-tree, or data root itself) rejected pre-mutation
        for kind in ("dotdot", "external", "root"):
            with self.subTest(bad_static=kind), OpenWebUIFixture() as fx:
                bad_static = {
                    "dotdot": f"{fx.data_dir}/../outside",
                    "external": "/tmp/external-static",
                    "root": str(fx.data_dir),
                }[kind]
                fx.env_file.parent.mkdir(parents=True, exist_ok=True)
                fx.env_file.write_text(f"STATIC_DIR={bad_static}\nPORT=8405\n")
                fx.env_file.chmod(0o600)
                res = fx.run("reinstall")
                self.assertNotEqual(res.returncode, 0)
                stop_cmds = [c for c in fx.commands() if c[:2] == ["systemctl", "stop"]]
                self.assertEqual(stop_cmds, [])

    def test_database_url_and_data_dir_forms_and_out_of_tree_refusal(self):
        # 1. Valid 3-slash relative SQLite URL (relative to WorkingDirectory=/var/lib/open-webui)
        with OpenWebUIFixture() as fx:
            fx.env_file.parent.mkdir(parents=True, exist_ok=True)
            fx.env_file.write_text("PORT=8405\nDATABASE_URL=sqlite:///sub/custom.db\n")
            fx.env_file.chmod(0o600)
            sub_db = fx.data_dir / "sub/custom.db"
            sub_db.parent.mkdir(parents=True, exist_ok=True)
            conn = sqlite3.connect(str(sub_db))
            conn.execute('CREATE TABLE "user" (id TEXT PRIMARY KEY, email TEXT, name TEXT, role TEXT)')
            conn.execute('INSERT INTO "user" VALUES ("1", "a@b.c", "a", "admin")')
            conn.commit()
            conn.close()

            res = fx.run("reinstall", AF_CONFIG_PASS="")
            self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
            self.assertFalse((fx.root / "bootstrap-env-seen-on-start").exists())

        # 2. Valid 4-slash absolute SQLite URL inside /var/lib/open-webui
        with OpenWebUIFixture() as fx:
            abs_db = fx.data_dir / "abs-custom.db"
            fx.env_file.parent.mkdir(parents=True, exist_ok=True)
            fx.env_file.write_text(f"PORT=8405\nDATABASE_URL=sqlite:////{str(abs_db).lstrip('/')}\n")
            fx.env_file.chmod(0o600)
            abs_db.parent.mkdir(parents=True, exist_ok=True)
            conn = sqlite3.connect(str(abs_db))
            conn.execute('CREATE TABLE "user" (id TEXT PRIMARY KEY, email TEXT, name TEXT, role TEXT)')
            conn.execute('INSERT INTO "user" VALUES ("1", "a@b.c", "a", "admin")')
            conn.commit()
            conn.close()

            res = fx.run("reinstall", AF_CONFIG_PASS="")
            self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
            self.assertFalse((fx.root / "bootstrap-env-seen-on-start").exists())

        # 3. Rejected DATABASE_URL and DATA_DIR forms (non-empty netloc, :memory:, '..', out-of-tree, cache/uploads)
        bad_lines = (
            "DATABASE_URL=sqlite://host/webui.db\n",
            "DATABASE_URL=sqlite:///:memory:\n",
            "DATABASE_URL=sqlite:///../escape.db\n",
            "DATABASE_URL=sqlite:////tmp/outside-webui.db\n",
            "DATABASE_URL=sqlite:///cache/webui.db\n",
            "DATABASE_URL=sqlite:///uploads/webui.db\n",
            "DATA_DIR=/srv/external-open-webui\n",
            "DATA_DIR=__DATA_DIR__/../other\n",
            "DATA_DIR=__DATA_DIR__/cache\n",
        )
        for line in bad_lines:
            with self.subTest(env_line=line.strip()), OpenWebUIFixture() as fx:
                rendered_line = line.replace("__DATA_DIR__", str(fx.data_dir))
                fx.env_file.parent.mkdir(parents=True, exist_ok=True)
                fx.env_file.write_text("PORT=8405\n" + rendered_line)
                fx.env_file.chmod(0o600)
                res = fx.run("reinstall")
                self.assertNotEqual(res.returncode, 0)
                apt_cmds = [c for c in fx.commands() if c[0] == "apt-get"]
                self.assertEqual(apt_cmds, [], f"Should refuse pre-mutation for {line.strip()}")

    def test_stale_bootstrap_env_removed_after_lock_and_after_rollback(self):
        with OpenWebUIFixture() as fx:
            first = fx.run("install", TEST_PYPI_VERSION="0.14.0")
            self.assertEqual(first.returncode, 0, first.stdout + first.stderr)

            # Simulate a SIGKILLed prior run leaving behind a stale bootstrap password file
            fx.bootstrap_env.write_text('WEBUI_ADMIN_PASSWORD="StaleSigkilledPassword"\n')
            fx.bootstrap_env.chmod(0o600)
            (fx.root / "bootstrap-env-seen-on-start").unlink(missing_ok=True)

            # Failed update rolls back; stale bootstrap file must be removed before snapshot AND never resurrected
            bad = fx.run("update", TEST_PYPI_VERSION="0.14.3", TEST_FAILURE="health")
            self.assertNotEqual(bad.returncode, 0)
            self.assertFalse(fx.bootstrap_env.exists(), "Stale .bootstrap-admin.env must not survive rollback")
            self.assertFalse((fx.root / "bootstrap-env-seen-on-start").exists(), "Stale .bootstrap-admin.env must be purged before service start")

    def test_disk_preflights_opt_6144mb_and_var_backups_excluding_uploads(self):
        # 1. Default /opt preflight requires 6144 MB when AF_OPEN_WEBUI_MIN_OPT_MB is unset
        with OpenWebUIFixture() as fx:
            res = fx.run("install", AF_OPEN_WEBUI_MIN_OPT_MB="", TEST_FAKE_DF_MB="/opt=4000,/var/backups=20000")
            self.assertEqual(res.returncode, 28)
            self.assertIn("6144MB", res.stdout + res.stderr)

        # 2. Preflights /var/backups directly even if AF_BACKUP_ROOT points elsewhere
        with OpenWebUIFixture() as fx:
            other_backup = fx.root / "tmp/huge-other-backup-root"
            other_backup.mkdir(parents=True)
            res = fx.run(
                "install",
                AF_BACKUP_ROOT=str(other_backup),
                TEST_FAKE_DF_MB="/var/backups=100,/opt=20000",
            )
            self.assertEqual(res.returncode, 28)
            self.assertIn("/var/backups", res.stdout + res.stderr)

        # 3. Large files in uploads/ and cache/ do NOT inflate /var/backups preflight requirement
        with OpenWebUIFixture() as fx:
            (fx.data_dir / "uploads").mkdir(parents=True, exist_ok=True)
            (fx.data_dir / "cache").mkdir(parents=True, exist_ok=True)
            # Sparse-like 4 MiB files -> excluded so 512 MB floor suffices even with 600 MB free on /var/backups
            (fx.data_dir / "uploads/big.bin").write_bytes(b"0" * (4 * 1024 * 1024))
            (fx.data_dir / "cache/model.bin").write_bytes(b"0" * (4 * 1024 * 1024))
            res = fx.run("install", TEST_FAKE_DF_MB="/var/backups=600,/opt=20000")
            self.assertEqual(res.returncode, 0, res.stdout + res.stderr)

    def test_retained_port_preserved_on_direct_run_and_export_ignored(self):
        with OpenWebUIFixture() as fx:
            first = fx.run("install", AF_APP_PORT="18422")
            self.assertEqual(first.returncode, 0, first.stdout + first.stderr)
            self.assertEqual(fx.parse_env()["PORT"], "18422")

            # Direct run WITHOUT AF_APP_PORT / AETHERFLOW_APP_PORT must keep retained 18422 (not reset to 8405)
            upd = fx.run("update", AF_APP_PORT="", AETHERFLOW_APP_PORT="")
            self.assertEqual(upd.returncode, 0, upd.stdout + upd.stderr)
            self.assertEqual(fx.parse_env()["PORT"], "18422")
            # Retained-users final message omits possibly-stale admin email
            self.assertIn("existing users retained", upd.stdout)
            self.assertNotIn("admin@aether.local", upd.stdout)

        # 'export KEY=' is NOT valid systemd EnvironmentFile syntax and must be ignored
        with OpenWebUIFixture() as fx:
            fx.env_file.parent.mkdir(parents=True, exist_ok=True)
            fx.env_file.write_text(
                "export PORT=19999\n"
                "export HOST=0.0.0.0\n"
                "export WEBUI_SECRET_KEY=ignored-export-secret\n"
            )
            fx.env_file.chmod(0o600)
            fx.seed_user_db()
            res = fx.run("reinstall", AF_APP_PORT="", AETHERFLOW_APP_PORT="")
            self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
            env_map = fx.parse_env()
            self.assertEqual(env_map["PORT"], "8405")
            self.assertEqual(env_map["HOST"], "127.0.0.1")
            self.assertEqual(env_map["ENABLE_PIP_INSTALL_FRONTMATTER_REQUIREMENTS"], "false")
            self.assertNotEqual(env_map["WEBUI_SECRET_KEY"], "ignored-export-secret")
            self.assertEqual(len(env_map["WEBUI_SECRET_KEY"]), 64)

    def test_pep440_epoch_local_versions_and_accurate_min_version_errors(self):
        # PEP 440 local version accepted consistently with af_normalize_exact_registry_version
        with OpenWebUIFixture() as fx:
            res = fx.run("install", AF_TARGET_VERSION="0.14.0+custom.1", TEST_PYPI_VERSION="0.14.0+custom.1")
            self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
            self.assertEqual((fx.app_dir / ".af-version").read_text().strip(), "0.14.0+custom.1")

        # PEP 440 epoch version (1!0.1.0 > 0!0.14.0) accepted
        with OpenWebUIFixture() as fx:
            res = fx.run("install", AF_TARGET_VERSION="1!0.1.0", TEST_PYPI_VERSION="1!0.1.0")
            self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
            self.assertEqual((fx.app_dir / ".af-version").read_text().strip(), "1!0.1.0")

        # Unparseable resolved PyPI version gets accurate format error (NOT '< 0.14.0' baseline message)
        with OpenWebUIFixture() as fx:
            res = fx.run("install", TEST_PYPI_VERSION="not-a-pep440-ver")
            self.assertNotEqual(res.returncode, 0)
            combined = res.stdout + res.stderr
            self.assertIn("unsupported version format", combined)
            self.assertNotIn("minimum supported baseline", combined)

    def test_rollback_stop_and_second_health_failure_modes(self):
        # 1. rollback-stop: quiescing service during rollback fails -> incomplete_rollback receipt, backups preserved
        with OpenWebUIFixture() as fx:
            first = fx.run("install", TEST_PYPI_VERSION="0.14.0")
            self.assertEqual(first.returncode, 0, first.stdout + first.stderr)

            bad = fx.run("update", TEST_PYPI_VERSION="0.14.3", TEST_FAILURE="rollback-stop")
            self.assertNotEqual(bad.returncode, 0)
            combined = bad.stdout + bad.stderr
            self.assertIn("incomplete_rollback", combined)
            self.assertFalse((fx.root / "active-af-open-webui.service").exists())
            self.assertTrue(list((fx.root / "var/backups").glob("aetherflow-open-webui.*")))

        # 2. second-health: first readiness passes and creates admin, .bootstrap-admin.env is deleted,
        #    then the second readiness probe after clean restart fails -> full rollback, no lock, no app, no bootstrap file
        with OpenWebUIFixture() as fx:
            bad = fx.run("install", TEST_FAILURE="second-health")
            self.assertNotEqual(bad.returncode, 0)
            self.assertFalse(fx.lock_file.exists())
            self.assertFalse(fx.app_dir.exists())
            self.assertFalse(fx.unit_file.exists())
            self.assertFalse(fx.bootstrap_env.exists())
            starts = fx.jsonl("service-starts.jsonl")
            self.assertEqual(len(starts), 2, f"Expected bootstrap start + clean restart before second-health failure: {starts}")

    def test_debian12_python311_falls_back_to_standalone_312_when_lock_used(self):
        # 1. Debian 12 (system python3 = 3.11.2, no python3.12): PyPI requires_python allows >=3.11,
        #    but backend/requirements.lock pins cp312+ wheels (numpy/scipy), so installer MUST fall back
        #    to private python-build-standalone CPython 3.12.
        with OpenWebUIFixture() as fx:
            res = fx.run(
                "install",
                TEST_SYSTEM_PYTHON_VER="3.11.2",
                TEST_NO_ALT_PYTHONS="1",
                TEST_PBS_PYTHON_VER="3.12.16",
            )
            self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
            self.assertTrue((fx.app_dir / "python/bin/python3").exists(), "Debian 12 (3.11.2) must stage standalone CPython 3.12")
            pip_locks = fx.jsonl("pip-locks.jsonl")
            torch_lock_rec = next((r for r in pip_locks if r["req_file"].endswith("/torch.lock")), None)
            self.assertIsNotNone(torch_lock_rec)
            self.assertIn("torch==2.9.1+cpu \\", torch_lock_rec["content"])
            self.assertIn("--hash=sha256:" + ("a" * 62) + "12", torch_lock_rec["content"])

        # 2. System Python 3.12.x uses host interpreter directly (no standalone download).
        with OpenWebUIFixture() as fx:
            res = fx.run("install", TEST_SYSTEM_PYTHON_VER="3.12.7")
            self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
            self.assertFalse((fx.app_dir / "python").exists(), "System Python 3.12.7 should be used directly")

        # 3. Host with default python3=3.11.2 AND side-by-side python3.12=3.12.9 prefers system python3.12.
        with OpenWebUIFixture() as fx:
            res = fx.run(
                "install",
                TEST_SYSTEM_PYTHON_VER="3.11.2",
                TEST_PY312_VER="3.12.9",
            )
            self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
            self.assertFalse((fx.app_dir / "python").exists(), "Side-by-side system python3.12 should be preferred")

    def test_time_budget_sizes_downloads_guards_pip_and_aborts_before_activation(self):
        # 1. Moderate elapsed time dynamically shrinks wheel download max-time so all downloads + reserves fit in 3600s.
        #    With usable system python3.12 (REMAINING_DL_COUNT=2), activation_reserve=1020, pip_reserve=450:
        #    (3600 - 200 - 1020 - 450) / (2 * 2) = 1930 / 4 = 482 s.
        with OpenWebUIFixture() as fx:
            res = fx.run(
                "install",
                AF_OPEN_WEBUI_READY_ATTEMPTS="180",
                AF_OPEN_WEBUI_TEST_ELAPSED_OVERRIDE_SECONDS="1",
                AF_OPEN_WEBUI_TEST_ELAPSED_SECS="200",
            )
            self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
            wheel_curls = [c for c in fx.commands() if c[0] == "curl" and any("files.pythonhosted.org" in a for a in c)]
            self.assertTrue(wheel_curls)
            wheel_mt = int(wheel_curls[0][wheel_curls[0].index("--max-time") + 1])
            self.assertEqual(wheel_mt, 482)

        # 2. High elapsed time fails cleanly at budget preflight before mutating /opt or stopping service.
        with OpenWebUIFixture() as fx:
            res = fx.run(
                "install",
                AF_OPEN_WEBUI_READY_ATTEMPTS="180",
                AF_OPEN_WEBUI_TEST_ELAPSED_SECS="1800",
            )
            self.assertNotEqual(res.returncode, 0)
            self.assertIn("Insufficient remaining wall-clock budget", res.stdout + res.stderr)
            self.assertFalse(fx.app_dir.exists())
            self.assertFalse(fx.lock_file.exists())

        # 3. Update where pip finishes past the activation reserve aborts cleanly BEFORE systemctl stop/move.
        with OpenWebUIFixture() as fx:
            first = fx.run("install", TEST_PYPI_VERSION="0.14.0")
            self.assertEqual(first.returncode, 0, first.stdout + first.stderr)
            (fx.root / "commands.jsonl").unlink()
            elapsed_file = fx.root / "tmp/sim-elapsed"
            elapsed_file.write_text("0\n")

            upd = fx.run(
                "update",
                TEST_PYPI_VERSION="0.14.3",
                AF_OPEN_WEBUI_READY_ATTEMPTS="180",
                AF_OPEN_WEBUI_TEST_ELAPSED_FILE=str(elapsed_file),
                TEST_PIP_ADVANCE_ELAPSED_SECS="2700",
            )
            self.assertNotEqual(upd.returncode, 0)
            self.assertIn("before service stop/activation", upd.stdout + upd.stderr)
            self.assertEqual((fx.app_dir / ".af-version").read_text().strip(), "0.14.0")
            stop_cmds = [c for c in fx.commands() if c[:2] == ["systemctl", "stop"]]
            self.assertEqual(stop_cmds, [], f"Must not stop live service when activation budget is insufficient: {stop_cmds}")
            self.assertTrue((fx.root / "active-af-open-webui.service").exists())

        # 4. Simulated elapsed-time hook is ignored outside TEST_ROOT / AF_FIXTURE_ROOT.
        script_text = (ROOT / "packages/package/install/installpackage-open-webui").read_text()
        m_fn = re.search(r"af_open_webui_elapsed_secs\(\) \{.*?\n\}", script_text, re.DOTALL)
        self.assertIsNotNone(m_fn)
        probe = subprocess.run(
            ["/bin/bash", "-euo", "pipefail", "-c", f"SECONDS=0\n{m_fn.group(0)}\naf_open_webui_elapsed_secs\n"],
            env={
                "PATH": "/usr/bin:/bin",
                "AF_OPEN_WEBUI_TEST_ELAPSED_OVERRIDE_SECONDS": "1",
                "AF_OPEN_WEBUI_TEST_ELAPSED_SECS": "3500",
                "TEST_ROOT": "",
                "AF_FIXTURE_ROOT": "",
            },
            capture_output=True,
            text=True,
            timeout=15,
        )
        self.assertEqual(probe.returncode, 0, probe.stderr)
        self.assertLess(int(probe.stdout.strip()), 10)

    def test_torch_dep_missing_or_invalid_digest_fails_closed(self):
        for failure in ("missing-torch-dep-digest", "bad-torch-dep-digest"):
            with self.subTest(failure=failure), OpenWebUIFixture() as fx:
                res = fx.run("install", TEST_FAILURE=failure)
                self.assertNotEqual(res.returncode, 0)
                self.assertIn("torch dependency", res.stdout + res.stderr)
                self.assertFalse(fx.app_dir.exists())
                self.assertFalse(fx.lock_file.exists())
                pip_cmds = [c for c in fx.commands() if c[0] == "pip"]
                self.assertEqual(pip_cmds, [])

    def test_static_dir_overlap_with_data_dir_or_sqlite_db_dir_refused(self):
        overlap_cases = (
            ("equals-data-dir", "DATA_DIR=__DATA_DIR__/app\nSTATIC_DIR=__DATA_DIR__/app\n"),
            ("contains-data-dir", "DATA_DIR=__DATA_DIR__/app/data\nSTATIC_DIR=__DATA_DIR__/app\n"),
            ("equals-db-dir", "STATIC_DIR=__DATA_DIR__/static\nDATABASE_URL=sqlite:///static/webui.db\n"),
            ("contains-db-dir", "STATIC_DIR=__DATA_DIR__/static\nDATABASE_URL=sqlite:///static/sub/webui.db\n"),
            ("equals-data-root", "STATIC_DIR=__DATA_DIR__\n"),
        )
        for label, env_body in overlap_cases:
            with self.subTest(case=label), OpenWebUIFixture() as fx:
                fx.env_file.parent.mkdir(parents=True, exist_ok=True)
                fx.env_file.write_text("PORT=8405\n" + env_body.replace("__DATA_DIR__", str(fx.data_dir)))
                fx.env_file.chmod(0o600)
                res = fx.run("reinstall")
                self.assertNotEqual(res.returncode, 0, f"Expected STATIC_DIR refusal for {label}")
                apt_cmds = [c for c in fx.commands() if c[0] == "apt-get"]
                self.assertEqual(apt_cmds, [])

        # Positive case: STATIC_DIR as a subdirectory inside custom DATA_DIR is safe and allowed.
        with OpenWebUIFixture() as fx:
            custom_data = fx.data_dir / "custom"
            custom_data.mkdir(parents=True, exist_ok=True)
            conn = sqlite3.connect(str(custom_data / "webui.db"))
            conn.execute('CREATE TABLE "user" (id TEXT PRIMARY KEY, email TEXT, name TEXT, role TEXT)')
            conn.execute('INSERT INTO "user" VALUES ("1", "a@b.c", "a", "admin")')
            conn.commit()
            conn.close()
            fx.env_file.parent.mkdir(parents=True, exist_ok=True)
            fx.env_file.write_text(
                f"PORT=8405\nDATA_DIR={custom_data}\nSTATIC_DIR={custom_data}/static\n"
            )
            fx.env_file.chmod(0o600)
            res = fx.run("reinstall")
            self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
            self.assertTrue((custom_data / "static/favicon.png").is_file())
            self.assertEqual((custom_data / "static").stat().st_mode & 0o777, 0o750)
            self.assertEqual((custom_data / "static/swagger-ui").stat().st_mode & 0o777, 0o750)

    def test_double_slash_paths_and_sqlcipher_refused_pre_mutation(self):
        double_slash_templates = (
            "DATA_DIR=//var/lib/open-webui/x\n",
            "DATA_DIR=/__DATA_DIR__/x\n",
            "DATA_DIR=//etc/open-webui\n",
            "DATA_DIR=//etc/passwd\n",
            "STATIC_DIR=//var/lib/open-webui/x\n",
            "STATIC_DIR=/__DATA_DIR__/static\n",
            "STATIC_DIR=//etc/static\n",
            "DATABASE_URL=sqlite://///etc/passwd\n",
            "DATABASE_URL=sqlite://///var/lib/open-webui/x.db\n",
            "DATABASE_URL=sqlite://///__DATA_DIR_REL__/x.db\n",
            "DATABASE_URL=sqlite:///sub//webui.db\n",
        )
        for tmpl in double_slash_templates:
            with self.subTest(line=tmpl.strip()), OpenWebUIFixture() as fx:
                line = (
                    tmpl
                    .replace("__DATA_DIR__", str(fx.data_dir))
                    .replace("__DATA_DIR_REL__", str(fx.data_dir).lstrip("/"))
                )
                fx.env_file.parent.mkdir(parents=True, exist_ok=True)
                fx.env_file.write_text("PORT=8405\n" + line)
                fx.env_file.chmod(0o600)
                res = fx.run("reinstall")
                self.assertNotEqual(res.returncode, 0, f"Must refuse leading/embedded '//' in {line.strip()}")
                apt_cmds = [c for c in fx.commands() if c[0] == "apt-get"]
                self.assertEqual(apt_cmds, [])

        for label, line in (
            ("url", "DATABASE_URL=sqlite+sqlcipher:////var/lib/open-webui/webui.db\n"),
            ("type", "DATABASE_TYPE=sqlite+sqlcipher\n"),
        ):
            with self.subTest(sqlcipher=label), OpenWebUIFixture() as fx:
                fx.env_file.parent.mkdir(parents=True, exist_ok=True)
                fx.env_file.write_text("PORT=8405\n" + line)
                fx.env_file.chmod(0o600)
                res = fx.run("reinstall")
                self.assertNotEqual(res.returncode, 0)
                combined = res.stdout + res.stderr
                self.assertIn("encrypted SQLite", combined)
                self.assertIn("sqlcipher", combined.lower())
                self.assertNotIn("external DATABASE_URL", combined)
                apt_cmds = [c for c in fx.commands() if c[0] == "apt-get"]
                self.assertEqual(apt_cmds, [])

    def test_leftover_backups_reported_and_old_cleaned_safely(self):
        with OpenWebUIFixture() as fx:
            old_ts = time.time() - 10800  # 3 hours ago (> 2 h threshold)
            old_opt = fx.root / "opt/open-webui.af-backup.old123"
            old_var = fx.root / "var/backups/aetherflow-open-webui.old123"
            new_opt = fx.root / "opt/open-webui.af-backup.new123"
            new_var = fx.root / "var/backups/aetherflow-open-webui.new123"
            for d in (old_opt, old_var, new_opt, new_var):
                d.mkdir(parents=True)
                (d / "marker").write_text("leftover\n")
            os.utime(old_opt, (old_ts, old_ts))
            os.utime(old_var, (old_ts, old_ts))

            outside_opt = fx.root / "tmp/outside-opt-backup"
            outside_var = fx.root / "tmp/outside-var-backup"
            for d in (outside_opt, outside_var):
                d.mkdir(parents=True)
                (d / "keep").write_text("untouched\n")
            sym_opt = fx.root / "opt/open-webui.af-backup.sym123"
            sym_var = fx.root / "var/backups/aetherflow-open-webui.sym123"
            sym_opt.symlink_to(outside_opt)
            sym_var.symlink_to(outside_var)

            res = fx.run("install")
            self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
            combined = res.stdout + res.stderr

            # Old (> 2h) root/owner non-symlink backups cleaned and reported
            self.assertFalse(old_opt.exists(), "Leftover /opt backup > 2h must be cleaned")
            self.assertFalse(old_var.exists(), "Leftover /var/backups backup > 2h must be cleaned")
            self.assertIn("Cleaning leftover Open WebUI backup", combined)

            # Recent (<= 2h) backups reported and retained for recovery
            self.assertTrue(new_opt.exists(), "Recent /opt backup <= 2h must be retained")
            self.assertTrue(new_var.exists(), "Recent /var/backups backup <= 2h must be retained")
            self.assertIn("Found recent leftover Open WebUI backup", combined)

            # Symlinks never followed; outside targets untouched
            self.assertEqual((outside_opt / "keep").read_text(), "untouched\n")
            self.assertEqual((outside_var / "keep").read_text(), "untouched\n")

    def test_pytorch_cpu_index_emits_all_matching_manylinux_hashes(self):
        with OpenWebUIFixture() as fx:
            res = fx.run("install", TEST_PYTORCH_MULTI_MANYLINUX="1")
            self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
            pip_locks = fx.jsonl("pip-locks.jsonl")
            torch_lock_rec = next((r for r in pip_locks if r["req_file"].endswith("/torch.lock")), None)
            self.assertIsNotNone(torch_lock_rec)
            content = torch_lock_rec["content"]
            hash_2_28 = ("a" * 62) + "12"
            hash_2_39 = ("c" * 62) + "12"
            nonmatch_cp311 = ("a" * 62) + "11"
            nonmatch_arm64 = ("b" * 62) + "12"
            self.assertTrue(content.startswith("torch==2.9.1+cpu \\\n"), content)
            self.assertIn(f"--hash=sha256:{hash_2_28}", content)
            self.assertIn(f"--hash=sha256:{hash_2_39}", content)
            self.assertNotIn(nonmatch_cp311, content)
            self.assertNotIn(nonmatch_arm64, content)
            hash_lines = [ln.strip() for ln in content.splitlines() if "--hash=sha256:" in ln]
            self.assertEqual(len(hash_lines), 2, content)

    def test_requirements_lock_strict_allowlist_accepts_markers_and_rejects_directives(self):
        good_sha = "1" * 64
        good_sha2 = "2" * 64
        good_lock = (
            "# Generated lockfile\n"
            "\n"
            "uvloop==0.23.0 ; platform_python_implementation != 'PyPy' and sys_platform != 'win32' \\\n"
            f"    --hash=sha256:{good_sha} \\\n"
            f"    --hash=sha256:{good_sha2}\n"
            "    # via -r requirements.txt\n"
            f"uvicorn==0.54.0 --hash=sha256:{good_sha}\n"
        )
        with OpenWebUIFixture() as fx:
            res = fx.run("install", TEST_CUSTOM_LOCK_CONTENT=good_lock)
            self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
            self.assertTrue(fx.lock_file.exists())

        bad_locks = (
            ("index-url", f"--index-url https://evil.example/simple\nuvicorn==0.54.0 --hash=sha256:{good_sha}\n"),
            ("extra-index-url", f"--extra-index-url https://evil.example/simple\nuvicorn==0.54.0 --hash=sha256:{good_sha}\n"),
            ("editable", f"-e ./local-pkg\nuvicorn==0.54.0 --hash=sha256:{good_sha}\n"),
            ("file-url", f"file:///tmp/evil-1.0-py3-none-any.whl\nuvicorn==0.54.0 --hash=sha256:{good_sha}\n"),
            ("direct-url", f"evil @ https://evil.example/evil-1.0.whl --hash=sha256:{good_sha}\n"),
            ("config-settings-line", f"--config-settings=--build-option=--evil\nuvicorn==0.54.0 --hash=sha256:{good_sha}\n"),
            ("config-settings-inline", f"uvicorn==0.54.0 --config-settings=a=b --hash=sha256:{good_sha}\n"),
            ("req-include", f"-r other.txt\nuvicorn==0.54.0 --hash=sha256:{good_sha}\n"),
            ("constraint-include", f"-c constraints.txt\nuvicorn==0.54.0 --hash=sha256:{good_sha}\n"),
            ("unhashed-req", "uvicorn==0.54.0\n"),
            ("marker-smuggled-opt", f"uvicorn==0.54.0 ; sys_platform == 'linux' --extra-index-url https://evil.example\n"),
            ("short-hash", "uvicorn==0.54.0 --hash=sha256:1234\n"),
            ("continuation-smuggled-opt", "uvicorn==0.54.0 \\\n    --extra-index-url https://evil.example\n"),
            ("dangling-continuation", "uvicorn==0.54.0 \\\n"),
            ("comment-continuation", f"# comment \\\nuvicorn==0.54.0 --hash=sha256:{good_sha}\n"),
            ("unicode-digit-version", f"uvicorn==0.\u06654.0 --hash=sha256:{good_sha}\n"),
            ("unicode-nel-smuggle", f"uvicorn==0.54.0 --hash=sha256:{good_sha}\u0085--extra-index-url https://evil.example\n"),
            ("unicode-ls-smuggle", f"uvicorn==0.54.0 --hash=sha256:{good_sha}\u2028--extra-index-url https://evil.example\n"),
            ("unicode-ps-smuggle", f"uvicorn==0.54.0 --hash=sha256:{good_sha}\u2029--extra-index-url https://evil.example\n"),
            ("vtab-smuggle", f"uvicorn==0.54.0 --hash=sha256:{good_sha}\x0b--extra-index-url https://evil.example\n"),
            ("formfeed-smuggle", f"uvicorn==0.54.0 --hash=sha256:{good_sha}\x0c--extra-index-url https://evil.example\n"),
            ("bare-cr-smuggle", f"uvicorn==0.54.0 --hash=sha256:{good_sha}\r--extra-index-url https://evil.example\n"),
        )
        for label, payload in bad_locks:
            with self.subTest(case=label), OpenWebUIFixture() as fx:
                res = fx.run("install", TEST_CUSTOM_LOCK_CONTENT=payload)
                self.assertNotEqual(res.returncode, 0, f"Allowlist must reject {label}")
                self.assertFalse(fx.app_dir.exists())
                self.assertFalse(fx.lock_file.exists())
                pip_cmds = [c for c in fx.commands() if c[0] == "pip"]
                self.assertEqual(pip_cmds, [], f"pip must not run when lockfile rejected ({label})")

    def test_write_lock_closes_flock_fd_9(self):
        script_text = (ROOT / "packages/package/install/installpackage-open-webui").read_text()
        self.assertIn('write_lock "${PACKAGE_NAME}" 9>&-', script_text)
        write_lock_lines = [
            ln.strip()
            for ln in script_text.splitlines()
            if re.match(r"^\s*write_lock\b", ln)
        ]
        self.assertTrue(write_lock_lines)
        for ln in write_lock_lines:
            self.assertIn("9>&-", ln, f"write_lock call must close package flock fd 9: {ln}")

    def test_data_subdirs_refuse_service_user_symlinks_without_touching_outside_dir(self):
        # 1. Pre-plant /var/lib/open-webui/cache -> outside dir (0o755)
        with OpenWebUIFixture() as fx:
            outside = fx.root / "tmp/outside-cache-target"
            outside.mkdir(parents=True)
            (outside / "keep.txt").write_text("outside-untouched\n")
            outside.chmod(0o755)

            fx.data_dir.mkdir(parents=True, exist_ok=True)
            (fx.data_dir / "cache").symlink_to(outside)

            res = fx.run("install")
            self.assertNotEqual(res.returncode, 0, "Must refuse symlinked /var/lib/open-webui/cache")
            self.assertEqual(outside.stat().st_mode & 0o777, 0o755, "Outside dir mode must not be changed to 0o750")
            self.assertEqual((outside / "keep.txt").read_text(), "outside-untouched\n")
            self.assertFalse((outside / "huggingface").exists(), "Must not create subdirs inside symlink target")
            self.assertFalse(fx.lock_file.exists())

        # 2. Pre-plant /var/lib/open-webui/cache/huggingface -> outside dir (0o700)
        with OpenWebUIFixture() as fx:
            outside = fx.root / "tmp/outside-hf-target"
            outside.mkdir(parents=True)
            (outside / "keep.txt").write_text("hf-untouched\n")
            outside.chmod(0o700)

            (fx.data_dir / "cache").mkdir(parents=True, exist_ok=True)
            (fx.data_dir / "cache/huggingface").symlink_to(outside)

            res = fx.run("install")
            self.assertNotEqual(res.returncode, 0, "Must refuse symlinked /var/lib/open-webui/cache/huggingface")
            self.assertEqual(outside.stat().st_mode & 0o777, 0o700, "Outside dir mode must remain 0o700")
            self.assertEqual((outside / "keep.txt").read_text(), "hf-untouched\n")
            self.assertFalse((outside / "hub").exists(), "Must not create hub/ inside symlink target")
            self.assertFalse(fx.lock_file.exists())

        # 3. Normal install must NEVER invoke `install -d` on paths inside /var/lib/open-webui
        with OpenWebUIFixture() as fx:
            res = fx.run("install")
            self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
            install_d_cmds = [c for c in fx.commands() if c[0] == "install" and "-d" in c]
            data_prefix = str(fx.data_dir) + "/"
            for cmd in install_d_cmds:
                for arg in cmd[1:]:
                    self.assertFalse(
                        arg.startswith(data_prefix),
                        f"install -d must not be called on service-writable subpaths: {cmd}",
                    )
            for rel in (
                "static",
                "cache",
                "cache/huggingface",
                "cache/huggingface/hub",
                "cache/sentence_transformers",
                "cache/tiktoken",
                "cache/whisper",
                "cache/whisper/models",
                "cache/torch",
            ):
                p = fx.data_dir / rel
                self.assertTrue(p.is_dir() and not p.is_symlink(), f"Missing {rel}")
                self.assertEqual(p.stat().st_mode & 0o777, 0o750, f"Unexpected mode on {rel}")

    def test_incomplete_rollback_marker_blocks_sweep_and_subsequent_runs(self):
        with OpenWebUIFixture() as fx:
            first = fx.run("install", TEST_PYPI_VERSION="0.14.0", AF_APP_PORT="8405")
            self.assertEqual(first.returncode, 0, first.stdout + first.stderr)

            bad = fx.run("update", TEST_PYPI_VERSION="0.14.3", TEST_FAILURE="rollback-start")
            self.assertNotEqual(bad.returncode, 0)
            self.assertIn("incomplete_rollback", bad.stdout + bad.stderr)

            preserved_var = list((fx.root / "var/backups").glob("aetherflow-open-webui.*"))
            self.assertEqual(len(preserved_var), 1)
            marker = preserved_var[0] / ".af-incomplete-rollback"
            self.assertTrue(marker.is_file(), "Incomplete rollback must write .af-incomplete-rollback marker")
            self.assertEqual(marker.stat().st_mode & 0o777, 0o600)

            # Age the marked backup beyond the 2-hour sweep threshold (3 hours old)
            old_ts = time.time() - 10800
            os.utime(preserved_var[0], (old_ts, old_ts))
            preserved_opt = list((fx.root / "opt").glob("open-webui.af-backup.*"))
            for opt_bk in preserved_opt:
                self.assertTrue((opt_bk / ".af-incomplete-rollback").is_file())
                os.utime(opt_bk, (old_ts, old_ts))

            # Subsequent update MUST refuse to proceed and MUST NOT delete the aged marked backup(s)
            (fx.root / "commands.jsonl").unlink()
            blocked = fx.run("update", TEST_PYPI_VERSION="0.14.3")
            self.assertNotEqual(blocked.returncode, 0)
            combined = blocked.stdout + blocked.stderr
            self.assertIn("incomplete-rollback", combined)
            self.assertIn(".af-incomplete-rollback", combined)
            self.assertTrue(preserved_var[0].is_dir(), "Aged marked backup must NEVER be auto-deleted")
            for opt_bk in preserved_opt:
                self.assertTrue(opt_bk.is_dir(), "Aged marked /opt backup must NEVER be auto-deleted")
            apt_cmds = [c for c in fx.commands() if c[0] == "apt-get"]
            self.assertEqual(apt_cmds, [], "Blocked run must not invoke apt-get")

            # After operator clears the marked backup(s), a subsequent update succeeds
            shutil.rmtree(preserved_var[0])
            for opt_bk in preserved_opt:
                shutil.rmtree(opt_bk)
            recovered = fx.run("update", TEST_PYPI_VERSION="0.14.3")
            self.assertEqual(recovered.returncode, 0, recovered.stdout + recovered.stderr)
            self.assertEqual((fx.app_dir / ".af-version").read_text().strip(), "0.14.3")

    def test_readiness_budget_6s_per_attempt_post_bootstrap_cap_and_dynamic_bound(self):
        # 1. Verify exact 6 s/attempt arithmetic and post-bootstrap cap (60) directly from installer code
        script_text = (ROOT / "packages/package/install/installpackage-open-webui").read_text()
        m_bound = re.search(r"af_open_webui_bound_ready_attempts\(\) \{.*?\n\}", script_text, re.DOTALL)
        self.assertIsNotNone(m_bound)
        probe_script = f"""
set -euo pipefail
OPEN_WEBUI_TOTAL_BUDGET_SECS=3600
OPEN_WEBUI_READY_SECS_PER_ATTEMPT=6
OPEN_WEBUI_POST_BOOTSTRAP_READY_CAP=60
OPEN_WEBUI_MIN_WAIT1_ATTEMPTS_CAP=90
OPEN_WEBUI_MIN_WAIT2_ATTEMPTS_CAP=30
OPEN_WEBUI_SNAPSHOT_OVERHEAD_SECS=120
OPEN_WEBUI_ROLLBACK_RESERVE_SECS=180
print_error() {{ echo "ERR: $*" >&2; }}
print_warn() {{ echo "WARN: $*" >&2; }}
af_open_webui_elapsed_secs() {{ echo "${{SIM_ELAPSED:-0}}"; }}
{m_bound.group(0)}
OPEN_WEBUI_READY_ATTEMPTS=180
POST=$(( OPEN_WEBUI_READY_ATTEMPTS < OPEN_WEBUI_POST_BOOTSTRAP_READY_CAP ? OPEN_WEBUI_READY_ATTEMPTS : OPEN_WEBUI_POST_BOOTSTRAP_READY_CAP ))
MIN1=$(( OPEN_WEBUI_READY_ATTEMPTS < OPEN_WEBUI_MIN_WAIT1_ATTEMPTS_CAP ? OPEN_WEBUI_READY_ATTEMPTS : OPEN_WEBUI_MIN_WAIT1_ATTEMPTS_CAP ))
MIN2=$(( POST < OPEN_WEBUI_MIN_WAIT2_ATTEMPTS_CAP ? POST : OPEN_WEBUI_MIN_WAIT2_ATTEMPTS_CAP ))
RESERVE=$(( (MIN1 + MIN2) * OPEN_WEBUI_READY_SECS_PER_ATTEMPT + OPEN_WEBUI_SNAPSHOT_OVERHEAD_SECS + OPEN_WEBUI_ROLLBACK_RESERVE_SECS ))
echo "POST=$POST RESERVE=$RESERVE"
echo "B1=$(SIM_ELAPSED=2500 af_open_webui_bound_ready_attempts 180 360 wait1)"
echo "B2=$(SIM_ELAPSED=3300 af_open_webui_bound_ready_attempts 60 180 wait2)"
if SIM_ELAPSED=3420 af_open_webui_bound_ready_attempts 60 180 wait2 >/dev/null 2>&1; then
    echo "B3=UNEXPECTED_PASS"
else
    echo "B3=REFUSED"
fi
"""
        probe = subprocess.run(["/bin/bash", "-c", probe_script], capture_output=True, text=True, timeout=15)
        self.assertEqual(probe.returncode, 0, probe.stderr)
        # At elapsed=2500, remaining before 360s reserve = 740s -> 740 // 6 = 123 attempts
        # At elapsed=3300, remaining before 180s rollback reserve = 120s -> 120 // 6 = 20 attempts
        # At elapsed=3420, remaining before 180s rollback reserve = 0s -> refused cleanly
        self.assertIn("POST=60 RESERVE=1020", probe.stdout)
        self.assertIn("B1=123", probe.stdout)
        self.assertIn("B2=20", probe.stdout)
        self.assertIn("B3=REFUSED", probe.stdout)

        # 2. Absurd AF_OPEN_WEBUI_READY_ATTEMPTS (600 * 6 + 180 >= 3600) rejected pre-mutation
        with OpenWebUIFixture() as fx:
            res = fx.run("install", AF_OPEN_WEBUI_READY_ATTEMPTS="600")
            self.assertNotEqual(res.returncode, 0)
            self.assertIn("6s/attempt", res.stdout + res.stderr)
            self.assertEqual([c for c in fx.commands() if c[0] == "apt-get"], [])

        # 3. End-to-end: elapsed advances to 3300s on the 2nd systemctl restart (AFTER Wait 1 succeeds
        #    and right BEFORE post-bootstrap Wait 2 limit is computed per Opus N2) -> capped from 60 to 20.
        with OpenWebUIFixture() as fx:
            elapsed_file = fx.root / "tmp/sim-elapsed-wait2"
            elapsed_file.write_text("0\n")
            res = fx.run(
                "install",
                AF_OPEN_WEBUI_READY_ATTEMPTS="180",
                AF_OPEN_WEBUI_TEST_ELAPSED_OVERRIDE_SECONDS="1",
                AF_OPEN_WEBUI_TEST_ELAPSED_FILE=str(elapsed_file),
                TEST_ADVANCE_ELAPSED_ON_START="2:3300",
            )
            self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
            self.assertRegex(
                res.stdout + res.stderr,
                r"Capping post-bootstrap restart readiness wait from 60 to (?:1[89]|20) attempts",
            )

        # 4. End-to-end: elapsed advances to 3420s on the 2nd systemctl restart (AFTER Wait 1 succeeds)
        #    -> post-bootstrap Wait 2 aborts cleanly to preserve rollback window and rolls back.
        with OpenWebUIFixture() as fx:
            elapsed_file = fx.root / "tmp/sim-elapsed-wait2-fail"
            elapsed_file.write_text("0\n")
            res = fx.run(
                "install",
                AF_OPEN_WEBUI_READY_ATTEMPTS="180",
                AF_OPEN_WEBUI_TEST_ELAPSED_OVERRIDE_SECONDS="1",
                AF_OPEN_WEBUI_TEST_ELAPSED_FILE=str(elapsed_file),
                TEST_ADVANCE_ELAPSED_ON_START="2:3420",
            )
            self.assertNotEqual(res.returncode, 0)
            self.assertIn("preserve rollback window", res.stdout + res.stderr)
            self.assertEqual(len(fx.jsonl("service-starts.jsonl")), 2, "Wait 1 must succeed before Wait 2 aborts")
            self.assertFalse(fx.lock_file.exists())
            self.assertFalse(fx.app_dir.exists())

    def test_apt_get_explicit_timeouts_and_no_sigkill_on_dpkg_install(self):
        with OpenWebUIFixture() as fx:
            res = fx.run("install", DPKG_LOCK_TIMEOUT="240")
            self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
            cmds = fx.commands()
            apt_cmds = [c for c in cmds if c[0] == "apt-get"]
            timeout_apt_cmds = [c for c in cmds if c[0] == "timeout" and "apt-get" in c]

            # Expect 3 apt-get calls: update, install --download-only, and local dpkg install
            self.assertEqual(len(apt_cmds), 3, f"Expected update + download-only + local install, got {apt_cmds}")
            self.assertEqual(apt_cmds[0][1], "update")
            self.assertEqual(apt_cmds[1][1], "install")
            self.assertIn("--download-only", apt_cmds[1])
            self.assertEqual(apt_cmds[2][1], "install")
            self.assertNotIn("--download-only", apt_cmds[2])

            # Every apt-get call passes explicit lock & HTTP/HTTPS timeouts + retries
            for ac in apt_cmds:
                joined = " ".join(ac)
                self.assertIn("DPkg::Lock::Timeout=240", joined, f"Missing DPkg::Lock::Timeout: {ac}")
                self.assertIn("Acquire::http::Timeout=60", joined, f"Missing Acquire::http::Timeout: {ac}")
                self.assertIn("Acquire::https::Timeout=60", joined, f"Missing Acquire::https::Timeout: {ac}")
                self.assertIn("Acquire::Retries=3", joined, f"Missing Acquire::Retries: {ac}")

            # Compiler toolchains and system python3-pip are dropped because pip uses --only-binary=:all:
            for unneeded in ("build-essential", "python3-dev", "libffi-dev", "libssl-dev", "python3-pip"):
                self.assertNotIn(unneeded, apt_cmds[1], f"Unneeded toolchain pkg should be dropped: {unneeded}")
                self.assertNotIn(unneeded, apt_cmds[2], f"Unneeded toolchain pkg should be dropped: {unneeded}")

            # Only update and --download-only are wrapped with timeout --kill-after; local dpkg install is NOT
            self.assertEqual(len(timeout_apt_cmds), 2, f"Local dpkg install must not be SIGKILL-wrapped: {timeout_apt_cmds}")
            self.assertIn("update", timeout_apt_cmds[0])
            self.assertIn("--download-only", timeout_apt_cmds[1])

            # Every metadata curl call (PyPI open-webui, PyTorch CPU index, PyPI torch deps) includes --retry-max-time
            meta_curls = [
                c for c in cmds
                if c[0] == "curl" and any(
                    u.startswith(("https://pypi.org/pypi/", "https://download.pytorch.org/whl/cpu/torch"))
                    for u in c
                )
            ]
            self.assertGreaterEqual(len(meta_curls), 6)
            for mc in meta_curls:
                self.assertIn("--retry-max-time", mc, f"Metadata curl missing --retry-max-time: {mc}")

    def test_download_budget_probes_python312_first_and_reserves_floor_in_apt(self):
        # 1. With usable system Python 3.12, REMAINING_DL_COUNT=2 so 510s elapsed still succeeds
        #    (3600 - 510 - 1020 - 450) / (2 * 2) = 1620 / 4 = 405 s >= 300 s floor (load-insensitive).
        with OpenWebUIFixture() as fx:
            res = fx.run(
                "install",
                AF_OPEN_WEBUI_READY_ATTEMPTS="180",
                AF_OPEN_WEBUI_TEST_ELAPSED_OVERRIDE_SECONDS="1",
                AF_OPEN_WEBUI_TEST_ELAPSED_SECS="510",
                TEST_SYSTEM_PYTHON_VER="3.12.3",
            )
            self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
            wheel_curls = [c for c in fx.commands() if c[0] == "curl" and any("files.pythonhosted.org" in a for a in c)]
            self.assertTrue(wheel_curls)
            wheel_mt = int(wheel_curls[0][wheel_curls[0].index("--max-time") + 1])
            self.assertEqual(wheel_mt, 405)

        # 2. Fresh Debian 12/13 (3-download host: wheel + sdist + standalone CPython) with a SLOW
        #    fake apt-get advancing elapsed by 360 s MUST succeed because all 3 downloads are fetched
        #    and verified BEFORE apt-get runs.
        with OpenWebUIFixture() as fx:
            elapsed_file = fx.root / "tmp/sim-elapsed-slow-apt"
            elapsed_file.write_text("0\n")
            res = fx.run(
                "install",
                AF_OPEN_WEBUI_READY_ATTEMPTS="180",
                AF_OPEN_WEBUI_TEST_ELAPSED_OVERRIDE_SECONDS="1",
                AF_OPEN_WEBUI_TEST_ELAPSED_FILE=str(elapsed_file),
                TEST_APT_ADVANCE_ELAPSED_SECS="360",
                TEST_SYSTEM_PYTHON_VER="3.11.2",
                TEST_NO_ALT_PYTHONS="1",
                TEST_PBS_PYTHON_VER="3.12.16",
            )
            self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
            cmds = fx.commands()
            first_apt_idx = next(i for i, c in enumerate(cmds) if c[0] == "apt-get")
            dl_indices = [
                i for i, c in enumerate(cmds)
                if c[0] == "curl" and any(
                    u.startswith((
                        "https://files.pythonhosted.org/",
                        "https://github.com/astral-sh/python-build-standalone/releases/download/",
                    ))
                    for u in c
                )
            ]
            self.assertEqual(len(dl_indices), 3, f"Expected wheel + sdist + standalone CPython downloads: {dl_indices}")
            self.assertTrue(
                all(i < first_apt_idx for i in dl_indices),
                f"All 3 downloads must run BEFORE apt-get (dl={dl_indices}, first_apt={first_apt_idx})",
            )
            pbs_meta_curls = [
                c for c in cmds
                if c[0] == "curl" and any("api.github.com/repos/astral-sh/python-build-standalone" in a for a in c)
            ]
            self.assertTrue(pbs_meta_curls)
            self.assertIn("--retry-max-time", pbs_meta_curls[0])

        # 3. Post-download apt-get update still enforces remaining budget (pip + activation reserves):
        #    at elapsed=2100s, remaining before reserves is 3600-2100-1020-450 = 30s < 60s -> refused.
        with OpenWebUIFixture() as fx:
            res = fx.run(
                "install",
                AF_OPEN_WEBUI_READY_ATTEMPTS="180",
                AF_OPEN_WEBUI_TEST_ELAPSED_OVERRIDE_SECONDS="1",
                AF_OPEN_WEBUI_TEST_ELAPSED_SECS="2100",
                TEST_SYSTEM_PYTHON_VER="3.12.3",
            )
            self.assertNotEqual(res.returncode, 0)
            self.assertIn("Insufficient remaining wall-clock budget", res.stdout + res.stderr)
            self.assertEqual([c for c in fx.commands() if c[0] == "apt-get"], [])

    def test_env_systemd_escapes_quoted_empty_backfill_and_update_empty_user_rollback(self):
        # (a) Refuse trailing unescaped backslash and \, $, ` in protected keys pre-mutation
        bad_env_cases = (
            ("trailing-backslash", "PORT=8405\nHOST=127.0.0.1\\\n", "deliberate strict EnvironmentFile subset"),
            ("comment-trailing-backslash", "# comment \\\nPORT=8405\n", "deliberate strict EnvironmentFile subset"),
            ("unquoted-apostrophe", "PORT=8405\nCUSTOM_NOTE=it's fine\n", "deliberate strict EnvironmentFile subset"),
            ("backslash-in-static", "PORT=8405\nSTATIC_DIR=__DATA_DIR__/\\x\n", "disallowed escape"),
            ("dollar-in-data", "PORT=8405\nDATA_DIR=__DATA_DIR__/$HOME\n", "disallowed escape"),
            ("backtick-in-host", "PORT=8405\nHOST=`id`\n", "disallowed escape"),
            ("backslash-in-db-url", "PORT=8405\nDATABASE_URL=sqlite:///web\\ui.db\n", "disallowed escape"),
            ("dollar-in-mig-url", "PORT=8405\nDATABASE_MIGRATION_URL=sqlite:///$DB\n", "disallowed escape"),
            ("unclosed-quote", 'PORT=8405\nSTATIC_DIR="__DATA_DIR__/static\n', "unclosed quote"),
            # Round 8 Item 4 (Opus L1): explicitly empty STATIC_DIR and HOST (bare/""/'') must be refused pre-mutation
            ("empty-static-bare", "PORT=8405\nSTATIC_DIR=\n", "explicitly empty"),
            ("empty-static-dq", 'PORT=8405\nSTATIC_DIR=""\n', "explicitly empty"),
            ("empty-static-sq", "PORT=8405\nSTATIC_DIR=''\n", "explicitly empty"),
            ("empty-host-bare", "PORT=8405\nHOST=\n", "explicitly empty"),
            ("empty-host-dq", 'PORT=8405\nHOST=""\n', "explicitly empty"),
            ("empty-host-sq", "PORT=8405\nHOST=''\n", "explicitly empty"),
        )
        for label, body, expected_msg in bad_env_cases:
            with self.subTest(bad_env=label), OpenWebUIFixture() as fx:
                rendered = body.replace("__DATA_DIR__", str(fx.data_dir))
                fx.env_file.parent.mkdir(parents=True, exist_ok=True)
                fx.env_file.write_text(rendered)
                fx.env_file.chmod(0o600)
                res = fx.run("reinstall")
                self.assertNotEqual(res.returncode, 0, f"Must refuse {label}")
                combined = res.stdout + res.stderr
                self.assertIn("EnvironmentFile validation", combined, f"Expected EnvironmentFile validation failure for {label}: {combined}")
                self.assertIn(expected_msg, combined, f"Expected {expected_msg!r} for {label}: {combined}")
                self.assertEqual([c for c in fx.commands() if c[0] == "apt-get"], [])
                self.assertEqual([c for c in fx.commands() if c[:2] == ["systemctl", "stop"]], [])

        # (b) Missing HOST/STATIC_DIR (absent from file) and quoted-empty DATA_DIR/frontmatter/secret are backfilled
        with OpenWebUIFixture() as fx:
            fx.env_file.parent.mkdir(parents=True, exist_ok=True)
            fx.env_file.write_text(
                'PORT=8405\n'
                'DATA_DIR=""\n'
                "ENABLE_PIP_INSTALL_FRONTMATTER_REQUIREMENTS=''\n"
                'WEBUI_SECRET_KEY=""\n'
            )
            fx.env_file.chmod(0o600)
            fx.seed_user_db()
            res = fx.run("reinstall")
            self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
            env_map = fx.parse_env()
            self.assertEqual(env_map["HOST"], "127.0.0.1")
            self.assertEqual(env_map["DATA_DIR"], str(fx.data_dir))
            self.assertEqual(env_map["STATIC_DIR"], str(fx.data_dir / "static"))
            self.assertEqual(env_map["ENABLE_PIP_INSTALL_FRONTMATTER_REQUIREMENTS"], "false")
            self.assertEqual(len(env_map["WEBUI_SECRET_KEY"]), 64)
            self.assertNotIn('""', env_map["STATIC_DIR"])
            self.assertNotIn('""', env_map["WEBUI_SECRET_KEY"])

        # (c) Defence in depth (Opus L2 + Round 8 Opus L5 / Gemini L4): on update, if user table becomes empty
        #     after readiness, restore state, STOP AND DISABLE service (so reboot cannot start old version with
        #     same env), preserve & mark recovery backups with ONLY .af-incomplete-rollback (clearing .af-in-progress),
        #     and keep AF_DIAG_FAILURE summary short enough that the marker note is not truncated by the 300-byte cap.
        with OpenWebUIFixture() as fx:
            first = fx.run("install", TEST_PYPI_VERSION="0.14.0")
            self.assertEqual(first.returncode, 0, first.stdout + first.stderr)
            self.assertTrue((fx.root / "enabled-af-open-webui.service").exists(), "Service should be enabled prior to update")
            (fx.root / "service-starts.jsonl").unlink(missing_ok=True)

            bad = fx.run("update", TEST_PYPI_VERSION="0.14.3", TEST_WIPE_DB_ON_START="1")
            self.assertNotEqual(bad.returncode, 0)
            combined = bad.stdout + bad.stderr
            self.assertIn("user table", combined)
            self.assertIn("NOT auto-restarted", combined)
            self.assertIn("marked with .af-incomplete-rollback", combined)
            self.assertEqual((fx.app_dir / ".af-version").read_text().strip(), "0.14.0")
            conn = sqlite3.connect(str(fx.data_dir / "webui.db"))
            try:
                cnt = conn.execute('SELECT count(*) FROM "user"').fetchone()[0]
            finally:
                conn.close()
            self.assertEqual(cnt, 1, "Rollback must restore the user table intact")
            # Service must stay stopped AND disabled (NOT auto-restarted, and reboot won't start old version)
            self.assertFalse(
                (fx.root / "active-af-open-webui.service").exists(),
                "Service must remain stopped after empty-user-table rollback",
            )
            self.assertFalse(
                (fx.root / "enabled-af-open-webui.service").exists(),
                "Service must be disabled after empty-user-table rollback so reboot does not start old version",
            )
            starts = fx.jsonl("service-starts.jsonl")
            self.assertFalse(
                any(s["op"] == "start" for s in starts),
                f"Rollback must not auto-start service on empty-user-table failure: {starts}",
            )
            preserved_var = list((fx.root / "var/backups").glob("aetherflow-open-webui.*"))
            preserved_opt = list((fx.root / "opt").glob("open-webui.af-backup.*"))
            self.assertEqual(len(preserved_var), 1, "Recovery backup must be preserved on empty-user-table failure")
            self.assertEqual(len(preserved_opt), 1, "App recovery backup must be preserved on empty-user-table failure")
            for bdir in (preserved_var[0], preserved_opt[0]):
                marker = bdir / ".af-incomplete-rollback"
                self.assertTrue(marker.is_file(), f"Missing .af-incomplete-rollback in {bdir}")
                marker_text = marker.read_text()
                self.assertIn("empty_user_table_after_update", marker_text)
                self.assertIn("unit_disabled=disabled", marker_text)
                self.assertFalse(
                    (bdir / ".af-in-progress").exists(),
                    f".af-in-progress must be cleared once .af-incomplete-rollback is verified in {bdir}",
                )
            # Parse AF_DIAG_FAILURE receipt and verify marker note + disabled status were NOT truncated at 300 bytes
            diag_lines = [ln for ln in bad.stderr.splitlines() if ln.startswith("AF_DIAG_FAILURE=")]
            self.assertTrue(diag_lines, f"Expected AF_DIAG_FAILURE receipt in stderr: {bad.stderr}")
            diag = json.loads(diag_lines[-1].split("=", 1)[1])
            self.assertEqual(diag["category"], "empty_user_table_rollback")
            self.assertIn("stopped & disabled", diag["summary"])
            self.assertIn("marked with .af-incomplete-rollback; incomplete-rollback", diag["summary"])
            # Subsequent update must be blocked while the marked recovery backup exists
            blocked = fx.run("update", TEST_PYPI_VERSION="0.14.3")
            self.assertNotEqual(blocked.returncode, 0)
            self.assertIn(".af-incomplete-rollback", blocked.stdout + blocked.stderr)

    def test_database_migration_url_and_sqlite_uri_file_forms_refused(self):
        bad_lines = (
            ("mig-external", "DATABASE_MIGRATION_URL=postgresql://u:MigSecretPass99@db.local:5432/owui\n"),
            ("mig-sqlcipher", "DATABASE_MIGRATION_URL=sqlite+sqlcipher:////var/lib/open-webui/webui.db\n"),
            ("mig-out-of-tree", "DATABASE_MIGRATION_URL=sqlite:////tmp/outside-mig.db\n"),
            ("mig-mismatched", "DATABASE_MIGRATION_URL=sqlite:///other.db\n"),
            ("mig-uri-param", "DATABASE_MIGRATION_URL=sqlite:///webui.db?uri=true\n"),
            ("mig-file-uri", "DATABASE_MIGRATION_URL=sqlite:///file:/etc/passwd\n"),
            ("db-uri-param", "DATABASE_URL=sqlite:///webui.db?uri=true\n"),
            ("db-uri-upper", "DATABASE_URL=sqlite:///webui.db?URI=1\n"),
            ("db-file-rel", "DATABASE_URL=sqlite:///file:/etc/passwd\n"),
            ("db-file-abs", "DATABASE_URL=sqlite:////file:/var/lib/open-webui/webui.db\n"),
            ("db-fragment", "DATABASE_URL=sqlite:///webui.db#frag\n"),
        )
        for label, line in bad_lines:
            with self.subTest(case=label), OpenWebUIFixture() as fx:
                fx.env_file.parent.mkdir(parents=True, exist_ok=True)
                fx.env_file.write_text("PORT=8405\n" + line)
                fx.env_file.chmod(0o600)
                res = fx.run("reinstall")
                self.assertNotEqual(res.returncode, 0, f"Must refuse {label}")
                self.assertNotIn("MigSecretPass99", res.stdout + res.stderr)
                self.assertEqual([c for c in fx.commands() if c[0] == "apt-get"], [])

        # Matching in-tree SQLite DATABASE_MIGRATION_URL is accepted
        with OpenWebUIFixture() as fx:
            fx.env_file.parent.mkdir(parents=True, exist_ok=True)
            fx.env_file.write_text("PORT=8405\nDATABASE_MIGRATION_URL=sqlite:///webui.db\n")
            fx.env_file.chmod(0o600)
            fx.seed_user_db()
            res = fx.run("reinstall", AF_CONFIG_PASS="")
            self.assertEqual(res.returncode, 0, res.stdout + res.stderr)

    def test_root_sqlite_fallback_sets_trusted_schema_off_and_readonly(self):
        script_text = (ROOT / "packages/package/install/installpackage-open-webui").read_text()
        self.assertGreaterEqual(script_text.count('PRAGMA trusted_schema = OFF;'), 2)
        self.assertGreaterEqual(script_text.count('PRAGMA query_only = ON;'), 2)
        self.assertIn("mode=ro&immutable=1", script_text)

        # Functional test: root SQLite fallback (before open-webui user exists) reads non-WAL DB via mode=ro&immutable=1
        with OpenWebUIFixture() as fx:
            fx.seed_user_db()
            self.assertFalse((fx.root / "user-created").exists())
            self.assertFalse((fx.data_dir / "webui.db-wal").exists())
            res = fx.run("reinstall", AF_CONFIG_PASS="")
            self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
            self.assertFalse((fx.root / "bootstrap-env-seen-on-start").exists())

    def test_env_file_systemd_parity_quotes_multiline_cr_whitespace_duplicates_and_empty_db(self):
        # Round 7 Items 1, 2, 8 + Round 8 Item 8: all rejected pre-mutation by the single shared EnvironmentFile helper
        # using rebased fx.data_dir paths and asserting the specific EnvironmentFile validation refusal message.
        bad_env_cases = (
            # Item 1: adjacent/concatenated quotes, quote chars inside managed values, multi-line quotes, bare CR
            ("concat-dq-static-bs", 'PORT=8405\nSTATIC_DIR="__DATA_DIR__/static/."".\\/"\n', "disallowed escape"),
            ("concat-dq-static", 'PORT=8405\nSTATIC_DIR="__DATA_DIR__/static/.""."\n', "multiple/concatenated"),
            ("concat-sq-static", "PORT=8405\nSTATIC_DIR='__DATA_DIR__/static/.''./'\n", "multiple/concatenated"),
            ("concat-dq-data", 'PORT=8405\nDATA_DIR="__DATA_DIR__/""../etc"\n', "multiple/concatenated"),
            ("escaped-quotes-data", 'PORT=8405\nDATA_DIR="__DATA_DIR__/\\"\\"../etc"\n', "disallowed escape"),
            ("concat-dq-db-url", 'PORT=8405\nDATABASE_URL="sqlite:///f""ile:/etc/passwd?u""ri=true"\n', "multiple/concatenated"),
            ("concat-dq-secret", 'PORT=8405\nWEBUI_SECRET_KEY=""""\n', "multiple/concatenated"),
            ("trailing-after-quote", 'PORT=8405\nSTATIC_DIR="__DATA_DIR__/static"extra\n', "deliberate strict EnvironmentFile subset"),
            ("quote-inside-managed-dq", 'PORT=8405\nSTATIC_DIR="__DATA_DIR__/\'static"\n', "quote character inside a quoted value"),
            ("multiline-dq-nonmanaged", 'PORT=8405\nCUSTOM_NOTE="start\nSTATIC_DIR=__DATA_DIR__\n"\n', "deliberate strict EnvironmentFile subset"),
            ("multiline-sq-nonmanaged", "PORT=8405\nCUSTOM_NOTE='start\nSTATIC_DIR=__DATA_DIR__\n'\n", "deliberate strict EnvironmentFile subset"),
            ("unquoted-then-unclosed-quote", 'PORT=8405\nCUSTOM_NOTE=prefix "start\nSTATIC_DIR=__DATA_DIR__\n', "deliberate strict EnvironmentFile subset"),
            ("bare-cr-smuggle", "PORT=8405\nWEBUI_NAME=x\rDATABASE_URL=postgresql://u:p@h/db\n", "bare carriage return"),
            ("bare-cr-eof", "PORT=8405\nWEBUI_NAME=x\r", "bare carriage return"),
            ("quoted-ws-static", 'PORT=8405\nSTATIC_DIR=" __DATA_DIR__/static "\n', "disallowed leading or trailing whitespace"),
            ("quoted-ws-only-db", 'PORT=8405\nDATABASE_URL="   "\n', "disallowed leading or trailing whitespace"),
            # Item 2: leading whitespace, whitespace around '=', duplicate managed/protected keys
            ("indented-static", 'PORT=8405\n  STATIC_DIR="__DATA_DIR__/static"\n', "disallowed leading whitespace"),
            ("tab-indented-static", 'PORT=8405\n\tSTATIC_DIR="__DATA_DIR__/static"\n', "disallowed leading whitespace"),
            ("indented-host", "PORT=8405\n  HOST=0.0.0.0\n", "disallowed leading whitespace"),
            ("indented-port", "  PORT=9999\n", "disallowed leading whitespace"),
            ("indented-secret", 'PORT=8405\n  WEBUI_SECRET_KEY=""\n', "disallowed leading whitespace"),
            ("space-before-eq-static", 'PORT=8405\nSTATIC_DIR ="__DATA_DIR__/static"\n', "disallowed whitespace before '='"),
            ("space-before-eq-host", "PORT=8405\nHOST =0.0.0.0\n", "disallowed whitespace before '='"),
            ("space-before-eq-port", "PORT =9999\n", "disallowed whitespace before '='"),
            ("space-after-eq-managed", "PORT=8405\nHOST= 0.0.0.0\n", "disallowed whitespace after '='"),
            ("dup-static", 'PORT=8405\nSTATIC_DIR=__DATA_DIR__/static\nSTATIC_DIR=__DATA_DIR__/static\n', "duplicate occurrence"),
            ("dup-host", "PORT=8405\nHOST=127.0.0.1\nHOST=0.0.0.0\n", "duplicate occurrence"),
            ("dup-port", "PORT=8405\nPORT=9999\n", "duplicate occurrence"),
            ("dup-secret", 'PORT=8405\nWEBUI_SECRET_KEY=retained-key-1234\nWEBUI_SECRET_KEY=""\n', "duplicate occurrence"),
            # Item 8: explicitly empty DATABASE_URL, DATABASE_MIGRATION_URL, DATABASE_TYPE
            ("empty-db-url-bare", "PORT=8405\nDATABASE_URL=\n", "explicitly empty"),
            ("empty-db-url-dq", 'PORT=8405\nDATABASE_URL=""\n', "explicitly empty"),
            ("empty-db-url-sq", "PORT=8405\nDATABASE_URL=''\n", "explicitly empty"),
            ("empty-mig-url-bare", "PORT=8405\nDATABASE_MIGRATION_URL=\n", "explicitly empty"),
            ("empty-mig-url-dq", 'PORT=8405\nDATABASE_MIGRATION_URL=""\n', "explicitly empty"),
            ("empty-mig-url-sq", "PORT=8405\nDATABASE_MIGRATION_URL=''\n", "explicitly empty"),
            ("empty-db-type-bare", "PORT=8405\nDATABASE_TYPE=\n", "explicitly empty"),
            ("empty-db-type-dq", 'PORT=8405\nDATABASE_TYPE=""\n', "explicitly empty"),
            ("empty-db-type-sq", "PORT=8405\nDATABASE_TYPE=''\n", "explicitly empty"),
        )
        for label, body, expected_msg in bad_env_cases:
            with self.subTest(bad_env=label), OpenWebUIFixture() as fx:
                rendered = body.replace("__DATA_DIR__", str(fx.data_dir))
                fx.env_file.parent.mkdir(parents=True, exist_ok=True)
                fx.env_file.write_bytes(rendered.encode("utf-8"))
                fx.env_file.chmod(0o600)
                res = fx.run("reinstall", AF_APP_PORT="", AETHERFLOW_APP_PORT="")
                self.assertNotEqual(res.returncode, 0, f"Must refuse {label}")
                combined = res.stdout + res.stderr
                self.assertIn("EnvironmentFile validation", combined, f"Expected EnvironmentFile validation for {label}: {combined}")
                self.assertIn(expected_msg, combined, f"Expected {expected_msg!r} for {label}: {combined}")
                self.assertEqual([c for c in fx.commands() if c[0] == "apt-get"], [])
                self.assertEqual([c for c in fx.commands() if c[:2] == ["systemctl", "stop"]], [])

        # Positive case: CRLF line endings + single-segment quoted normal key accepted consistently
        with OpenWebUIFixture() as fx:
            fx.env_file.parent.mkdir(parents=True, exist_ok=True)
            fx.env_file.write_bytes(
                b'PORT=18425\r\n'
                b'HOST=127.0.0.1\r\n'
                b'WEBUI_NAME="Open WebUI"\r\n'
                b'WEBUI_SECRET_KEY=retained-crlf-secret-1234\r\n'
            )
            fx.env_file.chmod(0o600)
            fx.seed_user_db()
            res = fx.run("reinstall", AF_APP_PORT="", AETHERFLOW_APP_PORT="")
            self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
            env_map = fx.parse_env()
            self.assertEqual(env_map["PORT"], "18425")
            self.assertEqual(env_map["WEBUI_SECRET_KEY"], "retained-crlf-secret-1234")

        # Verify single shared helper is used for both validation and reading
        script_text = (ROOT / "packages/package/install/installpackage-open-webui").read_text()
        self.assertIn("open_webui_env_file_helper()", script_text)
        self.assertNotIn("validate_env_file_syntax()", script_text)
        self.assertNotIn("read_env_file_key()", script_text)

    def test_remover_delete_data_refuses_symlinked_var_backups_before_unit_purge(self):
        # Round 8 lead fix (Gemini L3): DELETE_DATA must not follow a symlinked /var/backups,
        # and the refusal must happen before the unit is stopped or purged.
        with OpenWebUIFixture() as fx:
            res = fx.run("install")
            self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
            backups = fx.root / "var/backups"
            if backups.is_symlink():
                backups.unlink()
            elif backups.exists():
                shutil.rmtree(backups)
            elsewhere = fx.root / "elsewhere-backups"
            elsewhere.mkdir()
            backups.symlink_to(elsewhere)
            (fx.root / "commands.jsonl").unlink(missing_ok=True)
            rem = fx.run("remove", DELETE_DATA="true")
            combined = rem.stdout + rem.stderr
            self.assertNotEqual(rem.returncode, 0, combined)
            self.assertIn("Refusing symlinked backup directory", combined)
            self.assertEqual([c for c in fx.commands() if c[:2] == ["systemctl", "stop"]], [])
            self.assertTrue(fx.unit_file.exists())
            self.assertTrue(fx.data_dir.exists())

    def test_static_dir_strict_allowlist_and_sqlite_triple_slash(self):
        # Round 7 Item 7 (Opus L3): allow ONLY /var/lib/open-webui/static or <DATA_DIR>/static.
        disallowed_static = (
            ("uploads", "STATIC_DIR=__DATA_DIR__/uploads\n"),
            ("vector_db", "STATIC_DIR=__DATA_DIR__/vector_db\n"),
            ("cache", "STATIC_DIR=__DATA_DIR__/cache\n"),
            ("arbitrary-sub", "STATIC_DIR=__DATA_DIR__/custom-assets\n"),
            ("custom-data-nonstatic", "DATA_DIR=__DATA_DIR__/tenant\nSTATIC_DIR=__DATA_DIR__/tenant/uploads\n"),
        )
        for label, tmpl in disallowed_static:
            with self.subTest(static=label), OpenWebUIFixture() as fx:
                fx.env_file.parent.mkdir(parents=True, exist_ok=True)
                fx.env_file.write_text("PORT=8405\n" + tmpl.replace("__DATA_DIR__", str(fx.data_dir)))
                fx.env_file.chmod(0o600)
                res = fx.run("reinstall")
                self.assertNotEqual(res.returncode, 0, f"Must refuse STATIC_DIR {label}")
                self.assertEqual([c for c in fx.commands() if c[0] == "apt-get"], [])

        # Round 7 Gemini N2: validate_sqlite_db_url requires <scheme>:/// (case-insensitive)
        bad_sqlite = (
            ("single-slash-abs", "DATABASE_URL=sqlite:/var/lib/open-webui/webui.db\n"),
            ("no-slash-rel", "DATABASE_URL=sqlite:webui.db\n"),
            ("double-slash-empty", "DATABASE_URL=sqlite://\n"),
            ("mig-single-slash", "DATABASE_MIGRATION_URL=sqlite:/var/lib/open-webui/webui.db\n"),
        )
        for label, line in bad_sqlite:
            with self.subTest(sqlite=label), OpenWebUIFixture() as fx:
                fx.env_file.parent.mkdir(parents=True, exist_ok=True)
                fx.env_file.write_text("PORT=8405\n" + line)
                fx.env_file.chmod(0o600)
                res = fx.run("reinstall")
                self.assertNotEqual(res.returncode, 0, f"Must refuse {label}")
                self.assertEqual([c for c in fx.commands() if c[0] == "apt-get"], [])

        # Round 8 lead fix (Gemini L1 / Opus N1): only the lowercase sqlite:/// prefix is accepted,
        # and a URL fragment ('#') is refused (Gemini M1).
        refused_sqlite = (
            ("uppercase-scheme", "DATABASE_URL=SQLITE:///webui.db\n", "sqlite-scheme-not-lowercase"),
            ("mixed-case-scheme", "DATABASE_MIGRATION_URL=Sqlite:///webui.db\n", "sqlite-scheme-not-lowercase"),
            ("trailing-fragment", "DATABASE_URL=sqlite:///webui.db#\n", "sqlite-fragment"),
            ("fragment-suffix", "DATABASE_URL=sqlite:///webui.db#x\n", "sqlite-fragment"),
        )
        for label, line, code in refused_sqlite:
            with self.subTest(sqlite=label), OpenWebUIFixture() as fx:
                fx.env_file.parent.mkdir(parents=True, exist_ok=True)
                fx.env_file.write_text("PORT=8405\n" + line)
                fx.env_file.chmod(0o600)
                fx.seed_user_db()
                res = fx.run("reinstall", AF_CONFIG_PASS="")
                combined = res.stdout + res.stderr
                self.assertNotEqual(res.returncode, 0, f"Must refuse {label}")
                self.assertIn(code, combined, f"Expected {code!r} for {label}: {combined}")
                self.assertEqual([c for c in fx.commands() if c[0] == "apt-get"], [])
                self.assertEqual([c for c in fx.commands() if c[:2] == ["systemctl", "stop"]], [])

        # Round 8 lead fix (Gemini L2): a retained PORT must be non-empty and a valid port.
        for label, port_line in (("empty", "PORT=\n"), ("too-high", "PORT=99999\n"),
                                 ("privileged", "PORT=80\n"), ("non-numeric", "PORT=abc\n")):
            with self.subTest(port=label), OpenWebUIFixture() as fx:
                fx.env_file.parent.mkdir(parents=True, exist_ok=True)
                fx.env_file.write_text(port_line)
                fx.env_file.chmod(0o600)
                fx.seed_user_db()
                res = fx.run("reinstall", AF_CONFIG_PASS="")
                self.assertNotEqual(res.returncode, 0, f"Must refuse PORT {label}: {res.stdout + res.stderr}")
                self.assertEqual([c for c in fx.commands() if c[0] == "apt-get"], [])
                self.assertEqual([c for c in fx.commands() if c[:2] == ["systemctl", "stop"]], [])

    def test_rollback_durability_in_progress_marker_aside_rename_scaled_reserve_and_scan_errors(self):
        # 1. Item 3a + 3c (Round 8 Item 8): active update writes .af-in-progress immediately after mktemp
        #    in BOTH BACKUP_DIR and APP_BACKUP_DIR, clears/removes them on commit, and on failed rollback
        #    renames /opt/open-webui aside to <APP_BACKUP_DIR>/failed-app instead of deleting it before restore
        #    (preserving failed-app if restoring APP_BACKUP_DIR/app fails).
        with OpenWebUIFixture() as fx:
            first = fx.run("install", TEST_PYPI_VERSION="0.14.0")
            self.assertEqual(first.returncode, 0, first.stdout + first.stderr)
            upd = fx.run("update", TEST_PYPI_VERSION="0.14.3")
            self.assertEqual(upd.returncode, 0, upd.stdout + upd.stderr)
            obs = json.loads((fx.root / "backup-observation.json").read_text())
            self.assertTrue(obs.get("var_in_progress"), f"Expected .af-in-progress in BACKUP_DIR: {obs}")
            self.assertTrue(obs.get("opt_in_progress"), f"Expected .af-in-progress in APP_BACKUP_DIR: {obs}")
            self.assertFalse(list((fx.root / "var/backups").glob("aetherflow-open-webui.*")))
            self.assertFalse(list((fx.root / "opt").glob("open-webui.af-backup.*")))

        # End-to-end rename-aside proof: if restoring APP_BACKUP_DIR/app fails during rollback, the
        # newly activated 0.14.3 app tree was renamed aside to <APP_BACKUP_DIR>/failed-app (NOT rm -rf'd)
        # and remains preserved inside the marked backup dir.
        with OpenWebUIFixture() as fx:
            first = fx.run("install", TEST_PYPI_VERSION="0.14.0")
            self.assertEqual(first.returncode, 0, first.stdout + first.stderr)
            bad = fx.run(
                "update",
                TEST_PYPI_VERSION="0.14.3",
                TEST_FAILURE="health",
                TEST_REMOVE_APP_BACKUP_ON_START="1",
            )
            self.assertNotEqual(bad.returncode, 0)
            self.assertIn("incomplete_rollback", bad.stdout + bad.stderr)
            opt_backups = list((fx.root / "opt").glob("open-webui.af-backup.*"))
            self.assertEqual(len(opt_backups), 1)
            failed_app = opt_backups[0] / "failed-app"
            self.assertTrue(failed_app.is_dir(), "Rollback must rename /opt/open-webui aside to failed-app before restoring")
            self.assertIn("0.14.3", (failed_app / ".venv/bin/open-webui").read_text())
            self.assertTrue((opt_backups[0] / ".af-incomplete-rollback").is_file())
            self.assertFalse((opt_backups[0] / ".af-in-progress").exists())

        # 2. Item 3a: SIGKILL after mktemp leaves .af-in-progress in backup dirs; even when > 2h old,
        #    cleanup_stale_backups keeps them and refuses to proceed with recovery instructions.
        with OpenWebUIFixture() as fx:
            old_ts = time.time() - 10800
            killed_var = fx.root / "var/backups/aetherflow-open-webui.kill01"
            killed_opt = fx.root / "opt/open-webui.af-backup.kill01"
            for d in (killed_var, killed_opt):
                d.mkdir(parents=True)
                (d / ".af-in-progress").write_text("in_progress=1\n")
                os.utime(d, (old_ts, old_ts))
            res = fx.run("install")
            self.assertNotEqual(res.returncode, 0)
            combined = res.stdout + res.stderr
            self.assertIn(".af-in-progress", combined)
            self.assertTrue(killed_var.is_dir(), "Aged .af-in-progress /var/backups dir must NEVER be deleted")
            self.assertTrue(killed_opt.is_dir(), "Aged .af-in-progress /opt backup dir must NEVER be deleted")
            self.assertEqual([c for c in fx.commands() if c[0] == "apt-get"], [])

        # 3. Item 3b: rollback/activation reserve scales from measured data size AND measured snapshot time.
        with OpenWebUIFixture() as fx:
            # 4000 MB data -> est copy = 200 s -> snapshot overhead = 320 s, rollback reserve = 580 s,
            # activation reserve = 720 + 320 + 580 = 1620 s (vs 1020 s flat).
            # At elapsed=1500s with system python 3.12 (2 downloads):
            # remaining = 3600 - 1500 - 1620 - 450 = 30s -> 30 / 4 = 7s < 300s -> fails pre-mutation!
            res_big = fx.run(
                "install",
                AF_OPEN_WEBUI_READY_ATTEMPTS="180",
                AF_OPEN_WEBUI_TEST_DATA_MB="4000",
                AF_OPEN_WEBUI_TEST_ELAPSED_OVERRIDE_SECONDS="1",
                AF_OPEN_WEBUI_TEST_ELAPSED_SECS="1500",
            )
            self.assertNotEqual(res_big.returncode, 0)
            self.assertIn("activation_reserve=1620s", res_big.stdout + res_big.stderr)
            self.assertEqual([c for c in fx.commands() if c[0] == "apt-get"], [])

        with OpenWebUIFixture() as fx:
            # Measured snapshot time = 100 s -> rollback reserve raised to 180 + 2*100 = 380 s.
            # At 2nd restart elapsed=3100 s, remaining before 380 s reserve = 120 s -> 120 // 6 = 20 attempts!
            elapsed_file = fx.root / "tmp/sim-elapsed-snap"
            elapsed_file.write_text("0\n")
            res_snap = fx.run(
                "install",
                AF_OPEN_WEBUI_READY_ATTEMPTS="180",
                AF_OPEN_WEBUI_TEST_SNAPSHOT_SECS="100",
                AF_OPEN_WEBUI_TEST_ELAPSED_OVERRIDE_SECONDS="1",
                AF_OPEN_WEBUI_TEST_ELAPSED_FILE=str(elapsed_file),
                TEST_ADVANCE_ELAPSED_ON_START="2:3100",
            )
            self.assertEqual(res_snap.returncode, 0, res_snap.stdout + res_snap.stderr)
            combined = res_snap.stdout + res_snap.stderr
            self.assertIn("Capping post-bootstrap restart readiness wait from 60 to 20 attempts", combined)
            self.assertIn("380s reserve", combined)

        # 4. Item 3d (Opus N4): marker write failure is NOT swallowed and receipt must NOT say "marked".
        with OpenWebUIFixture() as fx:
            first = fx.run("install", TEST_PYPI_VERSION="0.14.0")
            self.assertEqual(first.returncode, 0, first.stdout + first.stderr)
            try:
                bad = fx.run(
                    "update",
                    TEST_PYPI_VERSION="0.14.3",
                    TEST_FAILURE="rollback-start",
                    TEST_CHMOD_BACKUP_RO_ON_START="1",
                )
                self.assertNotEqual(bad.returncode, 0)
                combined = bad.stdout + bad.stderr
                self.assertIn("failed to write .af-incomplete-rollback marker", combined)
                self.assertNotIn("marked with .af-incomplete-rollback", combined)
            finally:
                for p in (fx.root / "var/backups").glob("aetherflow-open-webui.*"):
                    p.chmod(0o700)

        # 5. Item 3e (Gemini L2): sweep scan error fails closed; unreadable/unsearchable backup dir counts as INCOMPLETE.
        for mode_label, bad_mode, expected_marker_tag in (
            ("unreadable-000", 0o000, "unreadable-backup-dir"),
            ("unsearchable-400", 0o400, "lstat-error"),
        ):
            with self.subTest(backup_dir_mode=mode_label), OpenWebUIFixture() as fx:
                old_ts = time.time() - 10800
                unreadable_bk = fx.root / "var/backups/aetherflow-open-webui.noacc1"
                unreadable_bk.mkdir(parents=True)
                os.utime(unreadable_bk, (old_ts, old_ts))
                unreadable_bk.chmod(bad_mode)
                try:
                    res = fx.run("install")
                    self.assertNotEqual(res.returncode, 0)
                    self.assertIn(expected_marker_tag, res.stdout + res.stderr)
                    self.assertTrue(unreadable_bk.exists(), "Unreadable/unsearchable backup dir must be treated as INCOMPLETE and kept")
                    self.assertEqual([c for c in fx.commands() if c[0] == "apt-get"], [])
                finally:
                    unreadable_bk.chmod(0o700)

        with OpenWebUIFixture() as fx:
            var_backups = fx.root / "var/backups"
            var_backups.chmod(0o000)
            try:
                res = fx.run("install")
                self.assertNotEqual(res.returncode, 0)
                self.assertIn("Failed to scan Open WebUI backup directories", res.stdout + res.stderr)
                self.assertEqual([c for c in fx.commands() if c[0] == "apt-get"], [])
            finally:
                var_backups.chmod(0o755)

    def test_pre_stop_symlink_check_and_fifo_nonblock_sqlite_copy(self):
        # 1. Opus N6: planted symlink inside /var/lib/open-webui is refused BEFORE stopping running service
        with OpenWebUIFixture() as fx:
            first = fx.run("install", TEST_PYPI_VERSION="0.14.0")
            self.assertEqual(first.returncode, 0, first.stdout + first.stderr)
            outside = fx.root / "tmp/outside-prestop"
            outside.mkdir(parents=True)
            (outside / "keep.txt").write_text("untouched\n")
            outside.chmod(0o755)
            shutil.rmtree(fx.data_dir / "cache")
            (fx.data_dir / "cache").symlink_to(outside)
            (fx.root / "commands.jsonl").unlink()

            upd = fx.run("update", TEST_PYPI_VERSION="0.14.3")
            self.assertNotEqual(upd.returncode, 0)
            self.assertEqual([c for c in fx.commands() if c[:2] == ["systemctl", "stop"]], [])
            self.assertTrue((fx.root / "active-af-open-webui.service").exists())
            self.assertEqual(outside.stat().st_mode & 0o777, 0o755)
            self.assertEqual((outside / "keep.txt").read_text(), "untouched\n")

        # 2. Item 9 (Gemini L3): copy_regular_nofollow uses os.O_NONBLOCK so a FIFO at webui.db-wal
        #    does not block forever before fstat rejects it.
        script_text = (ROOT / "packages/package/install/installpackage-open-webui").read_text()
        self.assertIn("os.O_RDONLY | O_NOFOLLOW | O_NONBLOCK | O_CLOEXEC", script_text)
        m_qfn = re.search(r"open_webui_db_query_nonzero\(\) \{.*?\n\}", script_text, re.DOTALL)
        self.assertIsNotNone(m_qfn)
        with OpenWebUIFixture() as fx:
            fx.seed_user_db()
            self.assertFalse((fx.root / "user-created").exists())
            wal_fifo = fx.data_dir / "webui.db-wal"
            os.mkfifo(wal_fifo)
            # Directly exercise the root fallback copy_regular_nofollow path on the FIFO (timeout=10s proves no hang)
            probe = subprocess.run(
                [
                    "/bin/bash", "-euo", "pipefail", "-c",
                    f"APP_USER=nonexistent-owui-test-user\n{m_qfn.group(0)}\n"
                    f"open_webui_db_query_nonzero {str(fx.data_dir / 'webui.db')!r} 'SELECT count(*) FROM \"user\"'\n",
                ],
                env={"PATH": "/usr/local/bin:/usr/bin:/bin"},
                capture_output=True,
                text=True,
                timeout=10,
            )
            self.assertNotEqual(probe.returncode, 0, "copy_regular_nofollow must reject FIFO non-regular wal without hanging")
            # End-to-end reinstall also rejects FIFO pre-mutation without hanging
            res = fx.run("reinstall", AF_CONFIG_PASS="")
            self.assertNotEqual(res.returncode, 0)
            self.assertEqual([c for c in fx.commands() if c[0] == "apt-get"], [])

    def test_pep440_version_ordering_rc_upgrade_downgrade_and_epoch(self):
        # Round 8 Item 1 (Gemini M1): AF_VERSION_SCHEME=pep440 ensures PEP 440 ordering in
        # write_app_version / queue_app_version:
        #   0.14.1rc1 -> 0.14.1 allowed (upgrade)
        #   0.14.1 -> 0.14.1rc1 refused (downgrade)
        #   0.14.1 -> 1!0.1.0 allowed (epoch upgrade); 1!0.1.0 -> 0.14.2 refused (epoch downgrade)
        with OpenWebUIFixture() as fx:
            first = fx.run("install", AF_TARGET_VERSION="0.14.1rc1", TEST_PYPI_VERSION="0.14.1rc1")
            self.assertEqual(first.returncode, 0, first.stdout + first.stderr)
            self.assertEqual((fx.app_dir / ".af-version").read_text().strip(), "0.14.1rc1")

            upg = fx.run("update", AF_TARGET_VERSION="0.14.1", TEST_PYPI_VERSION="0.14.1")
            self.assertEqual(upg.returncode, 0, upg.stdout + upg.stderr)
            self.assertEqual((fx.app_dir / ".af-version").read_text().strip(), "0.14.1")

            (fx.root / "commands.jsonl").unlink()
            down = fx.run("update", AF_TARGET_VERSION="0.14.1rc1", TEST_PYPI_VERSION="0.14.1rc1")
            self.assertNotEqual(down.returncode, 0, "0.14.1 -> 0.14.1rc1 must be refused as PEP 440 downgrade")
            self.assertIn("Refusing to downgrade", down.stdout + down.stderr)
            self.assertEqual((fx.app_dir / ".af-version").read_text().strip(), "0.14.1")
            self.assertEqual([c for c in fx.commands() if c[0] == "apt-get"], [])
            self.assertEqual([c for c in fx.commands() if c[:2] == ["systemctl", "stop"]], [])

            epoch_upg = fx.run("update", AF_TARGET_VERSION="1!0.1.0", TEST_PYPI_VERSION="1!0.1.0")
            self.assertEqual(epoch_upg.returncode, 0, epoch_upg.stdout + epoch_upg.stderr)
            self.assertEqual((fx.app_dir / ".af-version").read_text().strip(), "1!0.1.0")

            (fx.root / "commands.jsonl").unlink()
            epoch_down = fx.run("update", AF_TARGET_VERSION="0.14.2", TEST_PYPI_VERSION="0.14.2")
            self.assertNotEqual(epoch_down.returncode, 0, "1!0.1.0 -> 0.14.2 must be refused as PEP 440 downgrade")
            self.assertIn("Refusing to downgrade", epoch_down.stdout + epoch_down.stderr)
            self.assertEqual((fx.app_dir / ".af-version").read_text().strip(), "1!0.1.0")
            self.assertEqual([c for c in fx.commands() if c[0] == "apt-get"], [])

    def test_env_helper_refuses_unicode_whitespace_nonprintable_and_invalid_utf8(self):
        # Round 8 Item 2 (Opus M1): \v, \f, NBSP (U+00A0), U+0085, U+2028 leading & trailing on
        # DATA_DIR and DATABASE_URL (plus interior non-printable) refused pre-mutation, NOT stripped.
        ws_chars = (
            ("vt", "\x0b"),
            ("ff", "\x0c"),
            ("nbsp", "\u00a0"),
            ("nel", "\u0085"),
            ("ls", "\u2028"),
        )
        for ch_name, ch in ws_chars:
            for pos in ("leading", "trailing"):
                for key, raw_val_tmpl in (
                    ("DATA_DIR", "__DATA_DIR__"),
                    ("DATABASE_URL", "sqlite:///webui.db"),
                ):
                    with self.subTest(char=ch_name, pos=pos, key=key), OpenWebUIFixture() as fx:
                        val = raw_val_tmpl.replace("__DATA_DIR__", str(fx.data_dir))
                        bad_val = (ch + val) if pos == "leading" else (val + ch)
                        fx.env_file.parent.mkdir(parents=True, exist_ok=True)
                        fx.env_file.write_bytes(f"PORT=8405\n{key}={bad_val}\n".encode("utf-8"))
                        fx.env_file.chmod(0o600)
                        res = fx.run("reinstall")
                        self.assertNotEqual(res.returncode, 0, f"Must refuse {pos} {ch_name} on {key}")
                        combined = res.stdout + res.stderr
                        self.assertIn("EnvironmentFile validation", combined)
                        self.assertIn("disallowed leading or trailing whitespace", combined)
                        self.assertEqual([c for c in fx.commands() if c[0] == "apt-get"], [])
                        self.assertEqual([c for c in fx.commands() if c[:2] == ["systemctl", "stop"]], [])

        # Interior non-printable character on managed key refused pre-mutation
        with OpenWebUIFixture() as fx:
            fx.env_file.parent.mkdir(parents=True, exist_ok=True)
            fx.env_file.write_bytes(f"PORT=8405\nDATA_DIR={fx.data_dir}/sub\x07dir\n".encode("utf-8"))
            fx.env_file.chmod(0o600)
            res = fx.run("reinstall")
            self.assertNotEqual(res.returncode, 0)
            combined = res.stdout + res.stderr
            self.assertIn("EnvironmentFile validation", combined)
            self.assertIn("disallowed non-printable character", combined)
            self.assertEqual([c for c in fx.commands() if c[0] == "apt-get"], [])

        # normalize_bind_address refuses leading/trailing whitespace instead of stripping
        for bad_bind in (" 127.0.0.1", "127.0.0.1 ", "\x0b127.0.0.1", "127.0.0.1\u00a0"):
            with self.subTest(bad_bind=repr(bad_bind)), OpenWebUIFixture() as fx:
                res = fx.run("install", AF_BIND_ADDRESS=bad_bind)
                self.assertNotEqual(res.returncode, 0)
                self.assertIn("AF_BIND_ADDRESS is not a valid IP address", res.stdout + res.stderr)
                self.assertEqual([c for c in fx.commands() if c[0] == "apt-get"], [])

        # Round 8 Item 5 (Opus L2 + Gemini L1): invalid UTF-8 bytes in open-webui.env refused strictly pre-mutation
        for label, raw_bytes in (
            ("invalid-utf8-nonmanaged", b"PORT=8405\nCUSTOM_NOTE=\xff\xfe\n"),
            ("invalid-utf8-managed", b"PORT=8405\nHOST=127.0.0.1\x80\n"),
        ):
            with self.subTest(case=label), OpenWebUIFixture() as fx:
                fx.env_file.parent.mkdir(parents=True, exist_ok=True)
                fx.env_file.write_bytes(raw_bytes)
                fx.env_file.chmod(0o600)
                res = fx.run("reinstall")
                self.assertNotEqual(res.returncode, 0, f"Must refuse {label}")
                combined = res.stdout + res.stderr
                self.assertIn("invalid UTF-8", combined)
                self.assertIn("EnvironmentFile validation", combined)
                self.assertEqual([c for c in fx.commands() if c[0] == "apt-get"], [])
                self.assertEqual([c for c in fx.commands() if c[:2] == ["systemctl", "stop"]], [])

    def test_sqlite_url_refuses_percent_encoding_driver_subschemes_and_unsets_release_json_file(self):
        # Round 8 Item 3 (Opus L3 + nit): refuse '%' in SQLite path (no unquote) and refuse
        # sqlite+pysqlite / sqlite+aiosqlite / sqlite+sqlite3 sub-schemes.
        bad_urls = (
            ("pct-rel-db", "DATABASE_URL=sqlite:///web%75i.db\n", "sqlite-percent-encoding"),
            ("pct-abs-db", "DATABASE_URL=sqlite:////__DATA_DIR_STRIP__/%2e%2e/outside.db\n", "sqlite-percent-encoding"),
            ("pct-mig-db", "DATABASE_MIGRATION_URL=sqlite:///web%75i.db\n", "sqlite-percent-encoding"),
            ("subscheme-pysqlite", "DATABASE_URL=sqlite+pysqlite:///webui.db\n", "sqlite-driver-scheme"),
            ("subscheme-aiosqlite", "DATABASE_URL=sqlite+aiosqlite:///webui.db\n", "sqlite-driver-scheme"),
            ("subscheme-sqlite3", "DATABASE_URL=sqlite+sqlite3:///webui.db\n", "sqlite-driver-scheme"),
            ("mig-subscheme-pysqlite", "DATABASE_MIGRATION_URL=sqlite+pysqlite:///webui.db\n", "sqlite-driver-scheme"),
        )
        for label, tmpl, expected_code in bad_urls:
            with self.subTest(case=label), OpenWebUIFixture() as fx:
                line = tmpl.replace("__DATA_DIR_STRIP__", str(fx.data_dir).lstrip("/"))
                fx.env_file.parent.mkdir(parents=True, exist_ok=True)
                fx.env_file.write_text("PORT=8405\n" + line)
                fx.env_file.chmod(0o600)
                res = fx.run("reinstall")
                self.assertNotEqual(res.returncode, 0, f"Must refuse {label}")
                combined = res.stdout + res.stderr
                self.assertIn(expected_code, combined, f"Expected {expected_code!r} for {label}: {combined}")
                self.assertEqual([c for c in fx.commands() if c[0] == "apt-get"], [])
                self.assertEqual([c for c in fx.commands() if c[:2] == ["systemctl", "stop"]], [])

        # Round 8 Item 9 nit: stale RELEASE_JSON_FILE in caller env must not break wheel/sdist/standalone downloads
        with OpenWebUIFixture() as fx:
            res = fx.run(
                "install",
                RELEASE_JSON_FILE="/nonexistent/stale-release.json",
                TEST_SYSTEM_PYTHON_VER="3.11.2",
                TEST_NO_ALT_PYTHONS="1",
                TEST_PBS_PYTHON_VER="3.12.16",
            )
            self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
            self.assertTrue((fx.app_dir / "python/bin/python3").exists())


class OpenWebUICatalogLifecycleContract(unittest.TestCase):
    """Shared catalog lifecycle contract (install, update, reinstall, remove, retained reinstall, purge)."""

    def test_catalog_lifecycle_contract(self):
        import test_marketplace_catalog_lifecycle_matrix as matrix

        matrix.CatalogLifecycleMatrix.assert_catalog_package_lifecycle(self, "open-webui")

    def verify_active_state(self, *args, **kwargs):
        import test_marketplace_catalog_lifecycle_matrix as matrix

        return matrix.CatalogLifecycleMatrix.verify_active_state(self, *args, **kwargs)

    def verify_version_receipts_removed(self, *args, **kwargs):
        import test_marketplace_catalog_lifecycle_matrix as matrix

        return matrix.CatalogLifecycleMatrix.verify_version_receipts_removed(self, *args, **kwargs)


if __name__ == "__main__":
    unittest.main()
