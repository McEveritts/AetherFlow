#!/usr/bin/env python3
"""Lifecycle, provenance, root-runuser, standalone-Python, and rollback tests for MeTube."""
import base64
import hashlib
import io
import json
import os
from pathlib import Path
import re
import shutil
import signal
import socket
import stat
import subprocess
import sys
import tarfile
import tempfile
import time
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
from installer_test_helpers import common_functions, read_common_sh_source

ROOT = Path(__file__).resolve().parents[1]
REAL_GIT = shutil.which("git") or "/usr/bin/git"
REAL_PYTHON3 = sys.executable

REBASE_PREFIXES = (
    "/usr/local",
    "/usr/bin",
    "/usr/sbin",
    "/usr/lib",
    "/usr/share",
    "/opt",
    "/var",
    "/etc",
    "/srv",
    "/mnt",
    "/media",
    "/downloads",
    "/run",
    "/install",
    "/tmp",
    "/home",
    "/root",
    "/data",
    "/custom",
)
REBASE_PATTERN = re.compile(
    r"(?<![\w/.}-])("
    + "|".join(re.escape(prefix) for prefix in REBASE_PREFIXES)
    + r")(?=/|[^\w.-]|$)"
)


def rebase_paths(source: str, root: Path) -> str:
    return REBASE_PATTERN.sub(lambda match: str(root) + match.group(0), source)


def sha512_sri(data: bytes) -> str:
    return "sha512-" + base64.b64encode(hashlib.sha512(data).digest()).decode("ascii")


def run_git(cwd: Path, *args: str) -> str:
    env = {
        **os.environ,
        "GIT_AUTHOR_NAME": "AetherFlow Test",
        "GIT_AUTHOR_EMAIL": "test@aetherflow.invalid",
        "GIT_COMMITTER_NAME": "AetherFlow Test",
        "GIT_COMMITTER_EMAIL": "test@aetherflow.invalid",
    }
    result = subprocess.run(
        [REAL_GIT, *args],
        cwd=str(cwd),
        env=env,
        text=True,
        capture_output=True,
        timeout=30,
    )
    if result.returncode != 0:
        raise AssertionError(f"git {' '.join(args)} failed: {result.stdout}{result.stderr}")
    return result.stdout.strip()


def make_uv_lock(version: str = "2026.12.14", include_hashes: bool = True) -> str:
    h_aio = 'hash = "sha256:' + ("a" * 64) + '", ' if include_hashes else ""
    h_ytdlp = 'hash = "sha256:' + ("b" * 64) + '", ' if include_hashes else ""
    h_deno = 'hash = "sha256:' + ("c" * 64) + '", ' if include_hashes else ""
    h_dev = 'hash = "sha256:' + ("d" * 64) + '", ' if include_hashes else ""
    return f"""version = 1
requires-python = ">=3.13"

[[package]]
name = "metube"
version = "0.1.0"
source = {{ virtual = "." }}
dependencies = [
    {{ name = "aiohttp" }},
    {{ name = "yt-dlp", extra = ["deno"] }},
]

[package.dev-dependencies]
dev = [
    {{ name = "pytest" }},
]

[[package]]
name = "aiohttp"
version = "3.14.5"
source = {{ registry = "https://pypi.org/simple" }}
wheels = [
    {{ url = "https://files.pythonhosted.org/aiohttp-3.14.5-cp313-cp313-manylinux_2_17_x86_64.whl", {h_aio}size = 1000 }},
]

[[package]]
name = "yt-dlp"
version = "{version}"
source = {{ registry = "https://pypi.org/simple" }}
wheels = [
    {{ url = "https://files.pythonhosted.org/yt_dlp-{version}-py3-none-any.whl", {h_ytdlp}size = 2000 }},
]

[package.optional-dependencies]
deno = [
    {{ name = "deno" }},
]

[[package]]
name = "deno"
version = "2.9.8"
source = {{ registry = "https://pypi.org/simple" }}
wheels = [
    {{ url = "https://files.pythonhosted.org/deno-2.9.8-py3-none-manylinux_2_27_x86_64.whl", {h_deno}size = 3000 }},
]

[[package]]
name = "pytest"
version = "8.3.0"
source = {{ registry = "https://pypi.org/simple" }}
sdist = {{ url = "https://files.pythonhosted.org/pytest-8.3.0.tar.gz", {h_dev}size = 4000 }}
"""


def make_pnpm_lock(
    pnpm_ver: str,
    node_arch: str,
    pnpm_sri: str | None = None,
    exe_sri: str | None = None,
) -> str:
    lines = ["lockfileVersion: '9.0'", "", "packages:"]
    if exe_sri is not None:
        lines.extend(
            [
                f"  '@pnpm/exe.linux-{node_arch}@{pnpm_ver}':",
                f"    resolution: {{integrity: {exe_sri}}}",
                f"    cpu: [{node_arch}]",
                "    os: [linux]",
                "    libc: [glibc]",
            ]
        )
    if pnpm_sri is not None:
        lines.extend(
            [
                f"  pnpm@{pnpm_ver}:",
                f"    resolution: {{integrity: {pnpm_sri}}}",
                "    hasBin: true",
            ]
        )
    return "\n".join(lines) + "\n"


MOCK_HOST_BIN = r"""#!/usr/bin/python3
import json
import os
import pathlib
import shutil
import signal
import socket
import stat
import subprocess
import sys

root = pathlib.Path(os.environ.get("AF_TEST_ROOT", "__AF_TEST_ROOT__"))
cmd = pathlib.Path(sys.argv[0]).name
args = sys.argv[1:]
failure = os.environ.get("AF_FAIL_STAGE", "")

with (root / "commands.jsonl").open("a", encoding="utf-8") as log:
    log.write(json.dumps([cmd, *args]) + "\n")

if cmd == "git":
    real_git = os.environ.get("AF_REAL_GIT", "__AF_REAL_GIT__")
    res = subprocess.run([real_git, *args])
    sys.exit(res.returncode)

if cmd in ("runuser", "systemd-run"):
    def validate_isolated_env_and_paths(label, passed_env, inner_cmd):
        scratch_root = os.environ.get("AF_JOB_SCRATCH_ROOT", str(root / "var/tmp/aetherflow-scratch"))
        scratch_root_p = pathlib.Path(scratch_root)
        if scratch_root_p.exists():
            sr_mode = stat.S_IMODE(scratch_root_p.stat().st_mode)
            if sr_mode != 0o700:
                sys.stderr.write(f"{label}: AF_JOB_SCRATCH_ROOT mode changed from 0700 to {oct(sr_mode)}\n")
                sys.exit(93)
            for child in scratch_root_p.iterdir():
                c_mode = stat.S_IMODE(child.stat().st_mode)
                if c_mode & 0o077:
                    sys.stderr.write(f"{label}: AF_JOB_SCRATCH_DIR {child} was loosened to {oct(c_mode)}\n")
                    sys.exit(94)

        def assert_not_under_scratch(tag, val):
            if val and (val == scratch_root or val.startswith(scratch_root + "/")):
                sys.stderr.write(f"{label} {tag} is under 0700 AF_JOB_SCRATCH_ROOT: {val}\n")
                sys.exit(95)

        def assert_traversable_by_others(path_str, tag):
            p = pathlib.Path(path_str)
            if not p.exists():
                return
            cur = p
            while True:
                if cur == root or not str(cur).startswith(str(root) + "/"):
                    break
                mode = stat.S_IMODE(cur.stat().st_mode)
                need = 0o005 if cur.is_dir() else 0o004
                if (mode & need) != need:
                    sys.stderr.write(
                        f"{label} {tag} path {cur} is not accessible to others (mode {oct(mode)})\n"
                    )
                    sys.exit(96)
                cur = cur.parent

        for env_key in ("HOME", "TMPDIR", "NPM_CONFIG_CACHE", "PIP_CACHE_DIR"):
            if env_key in passed_env:
                assert_not_under_scratch(env_key, passed_env[env_key])

        for path_entry in passed_env.get("PATH", "").split(":"):
            if not path_entry:
                continue
            assert_not_under_scratch("PATH", path_entry)
            if path_entry.startswith(str(root) + "/"):
                assert_traversable_by_others(path_entry, "PATH")
                p_entry = pathlib.Path(path_entry)
                if p_entry.is_dir():
                    for child in p_entry.iterdir():
                        if child.name in ("pnpm", "node", "npm", "python3"):
                            c_mode = stat.S_IMODE(child.stat().st_mode)
                            if (c_mode & 0o005) != 0o005:
                                sys.stderr.write(
                                    f"{label} executable {child} not o+rx (mode {oct(c_mode)})\n"
                                )
                                sys.exit(97)

        for arg in inner_cmd:
            assert_not_under_scratch("arg", arg)
        if "-r" in inner_cmd:
            req_arg = inner_cmd[inner_cmd.index("-r") + 1]
            assert_traversable_by_others(req_arg, "requirements.lock")

    if cmd == "runuser":
        # Verify fd 9 (flock) and all other fds >= 3 are closed, and stdout/stderr are pipes (not root LOGFILE).
        leaked_fds = []
        for fd_num in range(3, 128):
            try:
                os.fstat(fd_num)
                leaked_fds.append(fd_num)
            except OSError:
                pass
        if leaked_fds:
            sys.stderr.write(f"runuser inherited unexpected open fds >= 3: {leaked_fds!r}\n")
            sys.exit(88)
        for std_fd in (1, 2):
            try:
                target_link = os.readlink(f"/proc/self/fd/{std_fd}")
            except OSError:
                target_link = ""
            if "var/log/aetherflow" in target_link:
                sys.stderr.write(f"runuser fd {std_fd} leaked root logfile: {target_link}\n")
                sys.exit(89)

        if len(args) < 5 or args[0] != "-u" or args[1] != "metube" or args[2] != "--" or args[3] != "env":
            sys.stderr.write(f"Unexpected runuser invocation: {args!r}\n")
            sys.exit(90)
        idx = 4
        if idx < len(args) and args[idx] == "-i":
            idx += 1
        else:
            sys.stderr.write("runuser must use env -i for clean builder environment\n")
            sys.exit(91)
        passed_env = {}
        while idx < len(args) and "=" in args[idx] and not args[idx].startswith("/"):
            k, v = args[idx].split("=", 1)
            passed_env[k] = v
            idx += 1
        inner_cmd = args[idx:]
        if not inner_cmd:
            sys.stderr.write("runuser missing inner command\n")
            sys.exit(92)
        validate_isolated_env_and_paths("runuser", passed_env, inner_cmd)
        with (root / "runuser-invocations.jsonl").open("a", encoding="utf-8") as rlog:
            rlog.write(json.dumps({"env": passed_env, "cmd": inner_cmd}) + "\n")
    else:
        try:
            os.fstat(9)
            sys.stderr.write("systemd-run inherited fd 9 (flock)\n")
            sys.exit(88)
        except OSError:
            pass
        for std_fd in (1, 2):
            try:
                target_link = os.readlink(f"/proc/self/fd/{std_fd}")
            except OSError:
                target_link = ""
            if "var/log/aetherflow" in target_link:
                sys.stderr.write(f"systemd-run fd {std_fd} leaked root logfile: {target_link}\n")
                sys.exit(89)
        if "--" not in args:
            sys.stderr.write(f"Unexpected systemd-run invocation without --: {args!r}\n")
            sys.exit(90)
        sep = args.index("--")
        sr_opts = args[:sep]
        after = args[sep + 1:]
        for req_opt in (
            "--wait", "--pipe", "--collect", "--quiet",
            "--property=User=metube", "--property=Group=metube",
            "--property=KillMode=control-group", "--property=RuntimeMaxSec=3000",
            "--property=RestrictNamespaces=yes",
        ):
            if req_opt not in sr_opts:
                sys.stderr.write(f"systemd-run missing required option {req_opt}: {sr_opts!r}\n")
                sys.exit(91)
        unit_opt = next((o for o in sr_opts if o.startswith("--unit=")), "")
        if not unit_opt or not unit_opt.startswith("--unit=af-metube-build-"):
            sys.stderr.write(f"systemd-run missing deterministic --unit=af-metube-build-*: {sr_opts!r}\n")
            sys.exit(91)
        if len(after) < 2 or not after[0].endswith("env") or after[1] != "-i":
            sys.stderr.write(f"systemd-run must invoke env -i: {after!r}\n")
            sys.exit(92)
        idx = 2
        passed_env = {}
        while idx < len(after) and "=" in after[idx] and not after[idx].startswith("/"):
            k, v = after[idx].split("=", 1)
            passed_env[k] = v
            idx += 1
        inner_cmd = after[idx:]
        validate_isolated_env_and_paths("systemd-run", passed_env, inner_cmd)
        with (root / "systemd-run-invocations.jsonl").open("a", encoding="utf-8") as slog:
            slog.write(json.dumps({"opts": sr_opts, "unit": unit_opt.split("=", 1)[1], "env": passed_env, "cmd": inner_cmd}) + "\n")
        if failure == "systemd-run-start":
            sys.stderr.write("Failed to start transient service unit: mock D-Bus failure\n")
            sys.exit(1)
        if failure == "systemd-run-signal-exit":
            sys.stderr.write("mock transient unit terminated by signal before start\n")
            sys.exit(143)
        if failure == "systemd-run-setup-203":
            sys.stderr.write("mock transient unit exec setup failure (203/EXEC)\n")
            sys.exit(203)
        if failure == "systemd-run-wait-sigterm":
            unit_name = unit_opt.split("=", 1)[1]
            (root / "sr-ready-for-sigterm").write_text(unit_name + "\n", encoding="utf-8")
            import time as _time
            _time.sleep(30)
            sys.exit(0)

    exec_env = dict(passed_env)
    for keep in (
        "AF_TEST_ROOT", "AF_REAL_GIT", "AF_REAL_PYTHON3", "AF_TESTS_DIR",
        "AF_NODE_ARCH", "AF_PBS_ARCH", "AF_FAIL_STAGE", "AF_JOB_SCRATCH_ROOT",
        "AF_MOCK_HOST_PY_VER", "AF_MOCK_DPKG_ARCH", "AF_MOCK_SYSTEM_RUNNING",
        "AF_MOCK_MOUNTPOINTS", "AF_MOCK_METUBE_UID", "AF_MOCK_METUBE_GID",
        "AF_PLANT_SYMLINK_SRC", "AF_PLANT_SYMLINK_DST",
    ):
        if keep in os.environ:
            exec_env[keep] = os.environ[keep]
    exec_env["PATH"] = passed_env.get("PATH", "") + f":{root}/mock-bin:/usr/bin:/bin"
    res = subprocess.run(inner_cmd, env=exec_env)
    sys.exit(res.returncode)

if cmd in ("python3", "python3.14", "python3.13", "python3.12", "python3.11"):
    real_python = os.environ.get("AF_REAL_PYTHON3", "__AF_REAL_PYTHON3__")
    mock_host_ver = os.environ.get("AF_MOCK_HOST_PY_VER", "")
    is_standalone = str(pathlib.Path(sys.argv[0]).resolve()).endswith("/python/bin/python3")

    # Simulate older distro Python (e.g. Debian 12 Python 3.11 or Ubuntu 22.04 Python 3.10) on host binaries.
    if mock_host_ver and not is_standalone:
        if cmd in ("python3.14", "python3.13"):
            sys.exit(127)
        if len(args) >= 2 and args[0] == "-c" and "sys.version_info" in args[1]:
            print(mock_host_ver)
            sys.exit(0)

    if is_standalone and len(args) >= 2 and args[0] == "-c" and "sys.version_info" in args[1]:
        print("3.13")
        sys.exit(0)

    if len(args) >= 3 and args[0] == "-m" and args[1] == "venv":
        if failure == "venv":
            sys.stderr.write("injected venv failure\n")
            sys.exit(1)
        venv_dir = pathlib.Path(args[2])
        bin_dir = venv_dir / "bin"
        bin_dir.mkdir(parents=True, exist_ok=True)
        py_origin = pathlib.Path(sys.argv[0])
        if is_standalone:
            # Mirror real CPython venv layout pointing into staged standalone python dir.
            (venv_dir / "pyvenv.cfg").write_text(
                f"home = {py_origin.parent}\n"
                f"executable = {py_origin}\n"
                f"command = {py_origin} -m venv {venv_dir}\n",
                encoding="utf-8",
            )
            for name in ("python", "python3", "python3.13"):
                link = bin_dir / name
                if link.exists() or link.is_symlink():
                    link.unlink()
                link.symlink_to(str(py_origin))
        else:
            (venv_dir / "pyvenv.cfg").write_text(
                f"home = /usr/bin\ncommand = {py_origin} -m venv {venv_dir}\n",
                encoding="utf-8",
            )
            for name in ("python", "python3"):
                p = bin_dir / name
                p.write_text("#!/bin/sh\nexit 0\n", encoding="utf-8")
                p.chmod(0o755)
        ytdlp_bin = bin_dir / "yt-dlp"
        ytdlp_bin.write_text(f"#!{venv_dir}/bin/python3\nprint('yt-dlp')\n", encoding="utf-8")
        ytdlp_bin.chmod(0o755)
        deno_bin = bin_dir / "deno"
        deno_bin.write_bytes(b"\x7fELF\x02\x01\x01\x00" + f"embedded:{venv_dir}".encode("utf-8"))
        deno_bin.chmod(0o755)
        pip_bin = bin_dir / "pip"
        pip_bin.write_text(
            "#!/bin/sh\n"
            f'exec "{root}/mock-bin/pip" "$@"\n',
            encoding="utf-8",
        )
        pip_bin.chmod(0o755)
        (bin_dir / "activate").write_text(f'VIRTUAL_ENV="{venv_dir}"\n', encoding="utf-8")
        sys.exit(0)
    os.execv(real_python, [real_python, *args])

if cmd in ("pip", "pip3"):
    if failure == "pip":
        sys.stderr.write("injected pip failure\n")
        sys.exit(1)
    if "-r" in args:
        req_file = pathlib.Path(args[args.index("-r") + 1])
        (root / "last-requirements.lock").write_text(req_file.read_text(encoding="utf-8"), encoding="utf-8")
    sys.exit(0)

if cmd == "curl":
    target = None
    for opt in ("-o", "--output"):
        if opt in args:
            target = args[args.index(opt) + 1]
    url = next((a for a in args if a.startswith("http")), "")
    if "api.github.com/repos/astral-sh/python-build-standalone/releases" in url:
        if failure == "pbs-api-fail":
            sys.exit(22)
        pbs_json = (root / "pbs-release.json").read_text(encoding="utf-8")
        if failure == "pbs-missing-digest":
            data = json.loads(pbs_json)
            for a in data["assets"]:
                a.pop("digest", None)
            pbs_json = json.dumps(data)
        if target:
            pathlib.Path(target).write_text(pbs_json, encoding="utf-8")
        else:
            sys.stdout.write(pbs_json)
        sys.exit(0)
    if "python-build-standalone/releases/download/" in url:
        data = (root / "pbs.tar.gz").read_bytes()
        if failure == "pbs-corrupt-archive":
            data = b"corrupt-pbs-tarball-bytes"
        if target:
            pathlib.Path(target).write_bytes(data)
        else:
            sys.stdout.buffer.write(data)
        sys.exit(0)
    if "registry.npmjs.org/pnpm/-/" in url:
        data = (root / "pnpm.tgz").read_bytes()
        if failure == "pnpm-corrupt-tarball":
            data = b"corrupt-pnpm-tarball"
        if target:
            pathlib.Path(target).write_bytes(data)
        else:
            sys.stdout.buffer.write(data)
        sys.exit(0)
    if "registry.npmjs.org/@pnpm/exe.linux-" in url:
        data = (root / "pnpm-exe.tgz").read_bytes()
        if failure == "pnpm-exe-corrupt-tarball":
            data = b"corrupt-pnpm-exe-tarball"
        if target:
            pathlib.Path(target).write_bytes(data)
        else:
            sys.stdout.buffer.write(data)
        sys.exit(0)
    if "SHASUMS256.txt" in url:
        if failure == "node-shasums-fail":
            sys.exit(22)
        src = root / "node-shasums.txt"
        content = src.read_text(encoding="utf-8")
        if failure == "node-missing-digest":
            content = "# no digest entries\n"
        elif failure == "node-corrupt-digest":
            content = "0" * 64 + "  node-v22.23.4-linux-" + os.environ.get("AF_NODE_ARCH", "__AF_NODE_ARCH__") + ".tar.xz\n"
        if target:
            pathlib.Path(target).write_text(content, encoding="utf-8")
        else:
            sys.stdout.write(content)
        sys.exit(0)
    if "nodejs.org" in url and url.endswith(".tar.xz"):
        data = (root / "node.tar.xz").read_bytes()
        if failure == "node-corrupt-archive":
            data = b"corrupt-node-bytes"
        if target:
            pathlib.Path(target).write_bytes(data)
        else:
            sys.stdout.buffer.write(data)
        sys.exit(0)
    if "127.0.0.1" in url or "[::1]" in url:
        if failure == "readiness":
            sys.exit(22)
        # Readiness must happen BEFORE lock is written on fresh install.
        (root / "readiness-lock-existed").write_text(
            "1" if (root / "install/.metube.lock").exists() else "0",
            encoding="utf-8",
        )
        if target and target != "/dev/null":
            pathlib.Path(target).write_text("<html>MeTube</html>\n", encoding="utf-8")
        else:
            sys.stdout.write("<html>MeTube</html>\n")
        sys.exit(0)
    sys.exit(0)

if cmd == "node":
    if "-e" in args:
        sys.exit(0)
    if "-v" in args or "--version" in args:
        print("v22.23.4")
    sys.exit(0)

if cmd == "npm":
    if failure == "npm":
        sys.stderr.write("injected npm failure\n")
        sys.exit(1)
    # Record npm env and current umask so tests verify umask 022, private cache, and offline mode.
    cur_umask = os.umask(0o022)
    os.umask(cur_umask)
    with (root / "npm-invocations.jsonl").open("a", encoding="utf-8") as nlog:
        nlog.write(json.dumps({
            "args": args,
            "umask": oct(cur_umask),
            "NPM_CONFIG_USERCONFIG": os.environ.get("NPM_CONFIG_USERCONFIG", ""),
            "NPM_CONFIG_CACHE": os.environ.get("NPM_CONFIG_CACHE", ""),
            "TMPDIR": os.environ.get("TMPDIR", ""),
            "COREPACK_ENABLE_NETWORK": os.environ.get("COREPACK_ENABLE_NETWORK", ""),
        }) + "\n")
    if "--prefix" in args:
        prefix = pathlib.Path(args[args.index("--prefix") + 1])
        bin_dir = prefix / "node_modules/.bin"
        bin_dir.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(root / "mock-bin/pnpm", bin_dir / "pnpm")
        # Respect process umask just like real npm install does.
        (bin_dir / "pnpm").chmod(0o777 & ~cur_umask)
    sys.exit(0)

if cmd == "pnpm":
    if failure == "pnpm":
        sys.stderr.write("injected pnpm failure\n")
        sys.exit(1)
    if failure == "pnpm-wipe-tmpdir-and-fail":
        tmp_dir = pathlib.Path(os.environ.get("TMPDIR", ""))
        if tmp_dir.is_dir():
            for child in list(tmp_dir.iterdir()):
                if child.is_dir() and not child.is_symlink():
                    shutil.rmtree(child)
                else:
                    child.unlink(missing_ok=True)
        sys.stderr.write("injected pnpm tmpdir wipe + failure\n")
        sys.exit(1)
    if failure == "pnpm-hang":
        import time as _time
        _time.sleep(120)
        sys.exit(0)
    plant_src = os.environ.get("AF_PLANT_SYMLINK_SRC", "")
    plant_dst = os.environ.get("AF_PLANT_SYMLINK_DST", "")
    if plant_src and plant_dst:
        src_p = pathlib.Path(plant_src)
        src_p.parent.mkdir(parents=True, exist_ok=True)
        if src_p.is_symlink() or src_p.is_file():
            src_p.unlink()
        elif src_p.is_dir():
            shutil.rmtree(src_p)
        src_p.symlink_to(plant_dst)
    cwd = pathlib.Path.cwd()
    if args and args[0] == "install":
        if failure == "pnpm-bg-writer":
            # Spawn a detached background child that keeps stdout open for 120s and writes periodically.
            bg = subprocess.Popen(
                ["/bin/sh", "-c", "i=0; while [ $i -lt 600 ]; do echo bg-still-open; sleep 0.2; i=$((i+1)); done"],
                stdin=subprocess.DEVNULL,
                start_new_session=True,
            )
            (root / "bg-writer.pid").write_text(str(bg.pid) + "\n", encoding="utf-8")
        (cwd / "node_modules/.pnpm").mkdir(parents=True, exist_ok=True)
        (cwd / "node_modules/angular.marker").write_text("dev-dep\n", encoding="utf-8")
    elif args[:2] == ["run", "build"]:
        if failure == "ui-missing-output":
            sys.exit(0)
        out = cwd / "dist/metube/browser"
        out.mkdir(parents=True, exist_ok=True)
        (out / "index.html").write_text("<!doctype html><title>MeTube</title>\n", encoding="utf-8")
        if failure == "build-hardlink":
            decoy = root / "hardlink-target.txt"
            decoy.write_text("external-root-owned-target\n", encoding="utf-8")
            os.link(decoy, out / "evil-hardlink")
        if failure == "build-spawn-stray":
            stray_pid = root / "fake-proc/9998"
            stray_pid.mkdir(parents=True, exist_ok=True)
            uid_val = os.environ.get("AF_MOCK_METUBE_UID", "999")
            (stray_pid / "status").write_text(
                f"Name:\tesbuild-bg\nState:\tS (sleeping)\nUid:\t{uid_val}\t{uid_val}\t{uid_val}\t{uid_val}\n",
                encoding="utf-8",
            )
            (stray_pid / "cgroup").write_text("0::/user.slice/session-1.scope\n", encoding="utf-8")
    sys.exit(0)

if cmd == "mountpoint":
    target = next((a for a in reversed(args) if not a.startswith("-")), "")
    mock_mps = [m for m in os.environ.get("AF_MOCK_MOUNTPOINTS", "").split(":") if m]
    if target and any(os.path.normpath(target) == os.path.normpath(m) for m in mock_mps):
        sys.exit(0)
    real_mp = "/usr/bin/mountpoint" if os.path.exists("/usr/bin/mountpoint") else "/bin/mountpoint"
    os.execv(real_mp, [real_mp, *args])

if cmd == "systemctl":
    sub = args[0] if args else ""
    units = [a.removesuffix(".service") for a in args[1:] if not a.startswith("-")]
    if sub == "is-system-running":
        state = os.environ.get("AF_MOCK_SYSTEM_RUNNING", "running" if (root / "run/systemd/system").is_dir() else "offline")
        print(state)
        sys.exit(0 if state == "running" else 1)
    if sub == "list-units":
        for stale_f in sorted(root.glob("stale_build_unit_*")):
            unit_name = stale_f.name[len("stale_build_unit_"):]
            print(f"{unit_name} loaded active running Stale MeTube build")
        sys.exit(0)
    if sub == "reset-failed":
        for raw_u in [a for a in args[1:] if not a.startswith("-")]:
            (root / f"stale_build_unit_{raw_u}").unlink(missing_ok=True)
            if not raw_u.endswith(".service"):
                (root / f"stale_build_unit_{raw_u}.service").unlink(missing_ok=True)
        sys.exit(0)
    if sub == "is-active":
        active = all((root / f"service_active_{u}").exists() for u in units)
        if "--quiet" not in args and "-q" not in args:
            print("active" if active else "inactive")
        sys.exit(0 if active else 3)
    if sub == "is-enabled":
        enabled = all((root / f"service_enabled_{u}").exists() for u in units)
        if "--quiet" not in args and "-q" not in args:
            print("enabled" if enabled else "disabled")
        sys.exit(0 if enabled else 1)
    if sub == "show":
        unit = units[-1] if units else ""
        state_file = root / f"service_state_{unit}"
        is_active = (root / f"service_active_{unit}").exists()
        if state_file.exists():
            active_state = state_file.read_text(encoding="utf-8").strip()
        else:
            active_state = "active" if is_active else "inactive"
        is_live = active_state in ("active", "activating", "deactivating", "reloading")
        is_enabled = (root / f"service_enabled_{unit}").exists()
        unit_file = root / f"etc/systemd/system/{unit}.service"
        load_state = "loaded" if (unit_file.exists() or is_live or is_enabled) else "not-found"
        if "-p" in args:
            prop_arg = args[args.index("-p") + 1] if args.index("-p") + 1 < len(args) else ""
            if "--value" in args and prop_arg == "ControlGroup":
                if is_live:
                    print(f"/system.slice/{unit}.service")
                sys.exit(0)
            props = [p.strip() for p in prop_arg.split(",") if p.strip()]
            for prop in props:
                if prop == "ActiveState":
                    print(f"ActiveState={active_state}")
                elif prop == "ControlGroup":
                    print(f"ControlGroup={'/system.slice/' + unit + '.service' if is_live else ''}")
                elif prop == "LoadState":
                    print(f"LoadState={load_state}")
            sys.exit(0)
        print(f"LoadState={load_state}")
        print(f"UnitFileState={'enabled' if is_enabled else 'disabled'}")
        print(f"ActiveState={active_state}")
        print(f"SubState={'running' if is_live else 'dead'}")
        print(f"MainPID={12345 if is_live else 0}")
        sys.exit(0)
    if sub == "stop":
        for raw_u in [a for a in args[1:] if not a.startswith("-")]:
            (root / f"stale_build_unit_{raw_u}").unlink(missing_ok=True)
            if not raw_u.endswith(".service"):
                (root / f"stale_build_unit_{raw_u}.service").unlink(missing_ok=True)
        for u in units:
            (root / f"service_active_{u}").unlink(missing_ok=True)
            (root / f"service_state_{u}").unlink(missing_ok=True)
        sys.exit(0)
    if sub == "daemon-reload":
        if os.environ.get("AF_FAIL_ROLLBACK_DAEMON_RELOAD") == "1" and (root / "rollback-triggered").exists():
            sys.stderr.write("injected daemon-reload rollback failure\n")
            sys.exit(1)
        sys.exit(0)
    if sub in ("start", "restart", "reload"):
        if sub == "restart":
            mutate_state = os.environ.get("AF_MUTATE_STATE_PATH", "")
            if mutate_state:
                pathlib.Path(mutate_state).write_text('{"corrupted": true}\n', encoding="utf-8")
            if failure in ("restart", "readiness"):
                (root / "rollback-triggered").touch()
            if failure == "restart":
                sys.stderr.write("injected systemctl restart failure\n")
                sys.exit(1)
        for u in units:
            (root / f"service_active_{u}").touch()
        sys.exit(0)
    if sub == "enable":
        for u in units:
            (root / f"service_enabled_{u}").touch()
            if "--now" in args:
                (root / f"service_active_{u}").touch()
        sys.exit(0)
    if sub == "disable":
        for u in units:
            (root / f"service_enabled_{u}").unlink(missing_ok=True)
            if "--now" in args:
                (root / f"service_active_{u}").unlink(missing_ok=True)
        sys.exit(0)
    sys.exit(0)

if cmd == "install":
    selected = []
    idx = 0
    while idx < len(args):
        if args[idx] in ("-o", "-g"):
            idx += 2
        else:
            selected.append(args[idx])
            idx += 1
    os.execv("/usr/bin/install", ["/usr/bin/install", *selected])

if cmd == "dpkg":
    if "--compare-versions" in args:
        if os.path.exists("/usr/bin/dpkg"):
            sys.exit(subprocess.run(["/usr/bin/dpkg", *args]).returncode)
        sys.path.insert(0, os.environ.get("AF_TESTS_DIR", "__AF_TESTS_DIR__"))
        from installer_test_helpers import dpkg_compare_versions_exit_code
        sys.exit(dpkg_compare_versions_exit_code(args))
    print(os.environ.get("AF_MOCK_DPKG_ARCH", "amd64"))
    sys.exit(0)

if cmd == "getent":
    if len(args) >= 2 and args[1] == "metube" and (root / "user_metube_exists").exists():
        print("metube:x:999:999::/var/lib/metube:/usr/sbin/nologin")
        sys.exit(0)
    sys.exit(2)

if cmd == "id":
    if args and args[-1] == "metube":
        if (root / "user_metube_exists").exists():
            if "-g" in args:
                print(os.environ.get("AF_MOCK_METUBE_GID", os.environ.get("AF_MOCK_METUBE_UID", "999")))
            else:
                print(os.environ.get("AF_MOCK_METUBE_UID", "999"))
            sys.exit(0)
        sys.exit(1)
    print("0")
    sys.exit(0)

if cmd == "useradd":
    if args and args[-1] == "metube":
        (root / "user_metube_exists").touch()
    sys.exit(0)

if cmd in ("userdel", "groupdel"):
    if args and args[-1] == "metube":
        (root / "user_metube_exists").unlink(missing_ok=True)
    sys.exit(0)

if cmd == "chown":
    if failure == "chown-default-dir" and "metube" in args and any("var/lib/metube" in a for a in args):
        sys.stderr.write("injected chown failure on default metube dir\n")
        sys.exit(1)
    # Record ownership reclamation timing relative to PYVENV relocation.
    if "root:root" in args:
        for arg in args:
            if ".metube-build." in arg:
                bd = pathlib.Path(arg)
                ytdlp = bd / "venv/bin/yt-dlp"
                cfg = bd / "venv/pyvenv.cfg"
                with (root / "chown-order.jsonl").open("a", encoding="utf-8") as clog:
                    clog.write(json.dumps({
                        "args": args,
                        "build_dir": arg,
                        "ytdlp_has_build_dir": ytdlp.is_file() and (".metube-build." in ytdlp.read_text(encoding="utf-8", errors="replace")),
                        "pyvenv_has_build_dir": cfg.is_file() and (".metube-build." in cfg.read_text(encoding="utf-8", errors="replace")),
                    }) + "\n")
    sys.exit(0)

if cmd in ("apt-get", "flock", "sleep"):
    sys.exit(0)

sys.exit(0)
"""


@unittest.skipUnless(os.name == "posix" and shutil.which("bash"), "Requires Linux Bash")
class MeTubeInstallerTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory(prefix="af-metube-test-", dir="/var/tmp")
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)
        self.root.chmod(0o755)
        for rel in (
            "mock-bin",
            "opt/AetherFlow/packages",
            "var/log/aetherflow",
            "var/backups/aetherflow-recovery",
            "var/lib",
            "var/tmp/aetherflow-scratch",
            "etc/systemd/system",
            "run/lock",
            "install",
            "tmp",
            "home",
            "usr/bin",
            "usr/local/bin",
            "fake-proc",
        ):
            p = self.root / rel
            p.mkdir(parents=True, exist_ok=True)
            p.chmod(0o755)
        # Mirror real host backend requirement: /var/tmp/aetherflow-scratch is strictly 0700.
        (self.root / "var/tmp/aetherflow-scratch").chmod(0o700)

        self.node_arch = "arm64" if os.uname().machine in ("aarch64", "arm64") else "x64"
        self.pbs_arch = "aarch64-unknown-linux-gnu" if self.node_arch == "arm64" else "x86_64-unknown-linux-gnu"

        rendered_mock_bin = (
            MOCK_HOST_BIN
            .replace("__AF_TEST_ROOT__", str(self.root))
            .replace("__AF_REAL_GIT__", REAL_GIT)
            .replace("__AF_REAL_PYTHON3__", REAL_PYTHON3)
            .replace("__AF_TESTS_DIR__", str(ROOT / "tests"))
            .replace("__AF_NODE_ARCH__", self.node_arch)
        )

        for name in (
            "git", "runuser", "systemd-run", "chown", "python3", "python3.14", "python3.13", "python3.12", "python3.11",
            "pip", "pip3", "curl", "node", "npm", "pnpm", "systemctl", "install", "mountpoint",
            "dpkg", "getent", "id", "useradd", "userdel", "groupdel", "apt-get",
        ):
            p = self.root / "mock-bin" / name
            p.write_text(rendered_mock_bin, encoding="utf-8")
            p.chmod(0o755)
        for noop_name in ("sleep", "flock"):
            noop_mock = self.root / "mock-bin" / noop_name
            noop_mock.write_text("#!/bin/sh\nexit 0\n", encoding="utf-8")
            noop_mock.chmod(0o755)

        # Build a valid private Node.js 22 archive + SHASUMS256.txt for install_private_node_runtime.
        archive_name = f"node-v22.23.4-linux-{self.node_arch}.tar.xz"
        archive_path = self.root / "node.tar.xz"
        mock_bytes = rendered_mock_bin.encode("utf-8")
        with tarfile.open(archive_path, "w:xz") as tar:
            for tool in ("node", "npm"):
                info = tarfile.TarInfo(f"node-v22.23.4-linux-{self.node_arch}/bin/{tool}")
                info.size = len(mock_bytes)
                info.mode = 0o755
                tar.addfile(info, io.BytesIO(mock_bytes))
        digest = hashlib.sha256(archive_path.read_bytes()).hexdigest()
        (self.root / "node-shasums.txt").write_text(f"{digest}  {archive_name}\n", encoding="utf-8")

        # Build real shebang-less pnpm + @pnpm/exe tarballs (matching real pnpm 12.6.0)
        # and record their SHA-512 SRIs and hex digest.
        pnpm_js_stub = b"/* shebang-less pnpm 12.6.0 wrapper */\nmodule.exports = { version: '12.6.0' };\n"
        pnpm_elf_stub = b"\x7fELF\x02\x01\x01\x00pnpm-12.6.0-linux-native-exe\n"
        self.pnpm_tgz = self.root / "pnpm.tgz"
        with tarfile.open(self.pnpm_tgz, "w:gz") as tar:
            pkg_json = json.dumps({"name": "pnpm", "version": "12.6.0", "bin": {"pnpm": "bin/pnpm.cjs"}}).encode()
            info = tarfile.TarInfo("package/package.json")
            info.size = len(pkg_json)
            info.mode = 0o644
            tar.addfile(info, io.BytesIO(pkg_json))
            info = tarfile.TarInfo("package/bin/pnpm.cjs")
            info.size = len(pnpm_js_stub)
            info.mode = 0o755
            tar.addfile(info, io.BytesIO(pnpm_js_stub))
        pnpm_bytes = self.pnpm_tgz.read_bytes()
        self.pnpm_sri = sha512_sri(pnpm_bytes)
        self.pnpm_sha512_hex = hashlib.sha512(pnpm_bytes).hexdigest()

        self.pnpm_exe_tgz = self.root / "pnpm-exe.tgz"
        with tarfile.open(self.pnpm_exe_tgz, "w:gz") as tar:
            pkg_json = json.dumps({"name": f"@pnpm/exe.linux-{self.node_arch}", "version": "12.6.0"}).encode()
            info = tarfile.TarInfo("package/package.json")
            info.size = len(pkg_json)
            info.mode = 0o644
            tar.addfile(info, io.BytesIO(pkg_json))
            info = tarfile.TarInfo("package/pnpm")
            info.size = len(pnpm_elf_stub)
            info.mode = 0o755
            tar.addfile(info, io.BytesIO(pnpm_elf_stub))
        self.pnpm_exe_sri = sha512_sri(self.pnpm_exe_tgz.read_bytes())

        # Build a valid standalone CPython 3.13 archive + large (>200 KiB) PBS release JSON
        # to prove large GitHub API JSON is read from a file, never passed in env/argv (Linux MAX_ARG_STRLEN 128 KiB).
        self.pbs_tar = self.root / "pbs.tar.gz"
        with tarfile.open(self.pbs_tar, "w:gz") as tar:
            info = tarfile.TarInfo("python/bin/python3")
            info.size = len(mock_bytes)
            info.mode = 0o755
            tar.addfile(info, io.BytesIO(mock_bytes))
        self.pbs_sha256 = hashlib.sha256(self.pbs_tar.read_bytes()).hexdigest()
        pbs_asset_name = f"cpython-3.13.18+20261215-{self.pbs_arch}-install_only_stripped.tar.gz"
        pbs_assets = [
            {
                "name": pbs_asset_name,
                "browser_download_url": f"https://github.com/astral-sh/python-build-standalone/releases/download/20261215/{pbs_asset_name}",
                "digest": f"sha256:{self.pbs_sha256}",
            }
        ]
        # Pad with 700 unrelated dummy assets (> 220 KiB total JSON).
        for idx in range(700):
            pbs_assets.append(
                {
                    "name": f"cpython-3.12.{idx}+20261215-i686-unknown-linux-gnu-debug.tar.zst",
                    "browser_download_url": f"https://github.com/astral-sh/python-build-standalone/releases/download/20261215/dummy-{idx:04d}.tar.zst",
                    "digest": "sha256:" + ("f" * 64),
                    "label": "x" * 120,
                }
            )
        pbs_json_str = json.dumps({"tag_name": "20261215", "assets": pbs_assets})
        self.assertGreater(len(pbs_json_str), 200_000)
        (self.root / "pbs-release.json").write_text(pbs_json_str, encoding="utf-8")

        # Assemble isolated common.sh with real production helpers rebased to self.root.
        source = read_common_sh_source()
        names = re.findall(r"(?m)^([a-zA-Z_][a-zA-Z0-9_-]*)\(\) [({]$", source)
        helpers = rebase_paths(
            common_functions(*(n for n in names if n != "seed_jellyfin_master_user")),
            self.root,
        )
        overrides = r"""
set -euo pipefail
umask 077
LOCK_DIR="$AF_TEST_ROOT/install"
: "${AF_TEST_DISABLE_DETACHED_HELPERS:=1}"
export AF_TEST_DISABLE_DETACHED_HELPERS
require_root() { :; }
get_base_domain() { printf 'example.test\n'; }
seed_jellyfin_master_user() { :; }
"""
        (self.root / "opt/AetherFlow/packages/common.sh").write_text(
            helpers + "\n" + overrides, encoding="utf-8"
        )

        # Build a real local bare Git repository mimicking alexta69/metube calendar tags.
        self.repo_bare, self.shas = self._make_metube_repo()

    def _make_metube_repo(self) -> tuple[Path, dict[str, str]]:
        bare = self.root / "repos/metube.git"
        work = self.root / "repos/metube-work"
        bare.mkdir(parents=True, exist_ok=True)
        work.mkdir(parents=True, exist_ok=True)
        run_git(bare, "init", "--bare", "-b", "master")
        run_git(work, "init", "-b", "master")

        valid_pnpm_lock = make_pnpm_lock("12.6.0", self.node_arch, self.pnpm_sri, self.pnpm_exe_sri)
        pnpm10_lock = make_pnpm_lock("10.5.0", self.node_arch, self.pnpm_sri, None)
        missing_pnpm_lock = make_pnpm_lock("12.6.0", self.node_arch, None, self.pnpm_exe_sri)
        missing_exe_lock = make_pnpm_lock("12.6.0", self.node_arch, self.pnpm_sri, None)
        wrong_sha512_hex = "0" * 128

        commits = [
            {
                "id": "v2026_12_11",
                "tag": "2026.12.11",
                "annotated": True,
                "uv_lock": make_uv_lock("2026.12.10", include_hashes=True),
                "pm": "pnpm@12.6.0",
                "pnpm_lock": valid_pnpm_lock,
                "main": "# MeTube 2026.12.11\n",
            },
            {
                "id": "v2026_12_14",
                "tag": "2026.12.14",
                "annotated": False,
                "uv_lock": make_uv_lock("2026.12.12", include_hashes=True),
                "pm": "pnpm@12.6.0",
                "pnpm_lock": valid_pnpm_lock,
                "main": "# MeTube 2026.12.14\n",
            },
            {
                "id": "v2026_12_15_rc1",
                "tag": "2026.12.15-rc1",
                "annotated": False,
                "uv_lock": make_uv_lock("2026.12.15", include_hashes=True),
                "pm": "pnpm@12.6.0",
                "pnpm_lock": valid_pnpm_lock,
                "main": "# MeTube 2026.12.15-rc1\n",
            },
            {
                "id": "v2026_12_16_nohash",
                "tag": "2026.12.16-nohash",
                "annotated": False,
                "uv_lock": make_uv_lock("2026.12.16", include_hashes=False),
                "pm": "pnpm@12.6.0",
                "pnpm_lock": valid_pnpm_lock,
                "main": "# MeTube missing uv hashes\n",
            },
            {
                "id": "v2026_12_17_pmsha_ok",
                "tag": "2026.12.17-pmsha-ok",
                "annotated": False,
                "uv_lock": make_uv_lock("2026.12.12", include_hashes=True),
                "pm": f"pnpm@12.6.0+sha512.{self.pnpm_sha512_hex}",
                "pnpm_lock": valid_pnpm_lock,
                "main": "# MeTube valid +sha512 pin\n",
            },
            {
                "id": "v2026_12_18_pmsha_bad",
                "tag": "2026.12.18-pmsha-bad",
                "annotated": False,
                "uv_lock": make_uv_lock("2026.12.12", include_hashes=True),
                "pm": f"pnpm@12.6.0+sha512.{wrong_sha512_hex}",
                "pnpm_lock": valid_pnpm_lock,
                "main": "# MeTube disagreeing +sha512 pin\n",
            },
            {
                "id": "v2026_12_19_nopnpmsri",
                "tag": "2026.12.19-nopnpmsri",
                "annotated": False,
                "uv_lock": make_uv_lock("2026.12.12", include_hashes=True),
                "pm": "pnpm@12.6.0",
                "pnpm_lock": missing_pnpm_lock,
                "main": "# MeTube missing pnpm SRI\n",
            },
            {
                "id": "v2026_12_20_noexesri",
                "tag": "2026.12.20-noexesri",
                "annotated": False,
                "uv_lock": make_uv_lock("2026.12.12", include_hashes=True),
                "pm": "pnpm@12.6.0",
                "pnpm_lock": missing_exe_lock,
                "main": "# MeTube missing @pnpm/exe SRI\n",
            },
            {
                "id": "v2026_12_22_pnpm10",
                "tag": "2026.12.22-pnpm10",
                "annotated": False,
                "uv_lock": make_uv_lock("2026.12.12", include_hashes=True),
                "pm": "pnpm@10.5.0",
                "pnpm_lock": pnpm10_lock,
                "main": "# MeTube pnpm 10.5.0 (no @pnpm/exe)\n",
            },
            {
                "id": "master_untagged",
                "tag": None,
                "annotated": False,
                "uv_lock": make_uv_lock("2026.12.21", include_hashes=True),
                "pm": "pnpm@12.6.0",
                "pnpm_lock": valid_pnpm_lock,
                "main": "# MeTube untagged master\n",
            },
        ]
        shas: dict[str, str] = {}
        for entry in commits:
            (work / "app").mkdir(exist_ok=True)
            (work / "ui").mkdir(exist_ok=True)
            (work / "app/main.py").write_text(entry["main"], encoding="utf-8")
            (work / "uv.lock").write_text(entry["uv_lock"], encoding="utf-8")
            (work / "ui/package.json").write_text(
                json.dumps({"name": "metube", "version": "0.0.0", "packageManager": entry["pm"]}) + "\n",
                encoding="utf-8",
            )
            (work / "ui/pnpm-lock.yaml").write_text(entry["pnpm_lock"], encoding="utf-8")
            run_git(work, "add", "-A")
            run_git(work, "commit", "-m", entry["id"])
            sha = run_git(work, "rev-parse", "HEAD")
            shas[entry["id"]] = sha
            if entry["tag"]:
                if entry["annotated"]:
                    run_git(work, "tag", "-a", entry["tag"], "-m", f"Release {entry['tag']}")
                else:
                    run_git(work, "tag", entry["tag"])
        run_git(work, "remote", "add", "origin", f"file://{bare}")
        run_git(work, "push", "origin", "refs/heads/master:refs/heads/master", "--tags")
        return bare, shas

    def run_script(self, action: str = "install", extra_env: dict[str, str] | None = None) -> subprocess.CompletedProcess:
        prefix = "remove" if action in ("remove", "uninstall") else "install"
        src = (ROOT / f"packages/package/{prefix}/{prefix}package-metube").read_text(encoding="utf-8")
        rebased = rebase_paths(src, self.root)
        rebased = rebased.replace('proc_root="/proc"', f'proc_root="{self.root}/fake-proc"')
        staged = self.root / f"run-{prefix}-metube.sh"
        staged.write_text(rebased, encoding="utf-8")
        staged.chmod(0o755)

        env = {
            **os.environ,
            "PATH": f"{self.root}/mock-bin:/usr/bin:/bin",
            "HOME": str(self.root / "home"),
            "TMPDIR": str(self.root / "tmp"),
            "AF_TEST_ROOT": str(self.root),
            "AF_REAL_GIT": REAL_GIT,
            "AF_REAL_PYTHON3": REAL_PYTHON3,
            "AF_TESTS_DIR": str(ROOT / "tests"),
            "AF_NODE_ARCH": self.node_arch,
            "AF_PBS_ARCH": self.pbs_arch,
            "AF_JOB_SCRATCH_ROOT": str(self.root / "var/tmp/aetherflow-scratch"),
            "AF_PACKAGE_ACTION": action,
            "AF_LIFECYCLE_ACTION": action,
            "AF_METUBE_READY_ATTEMPTS": "2",
            "DELETE_DATA": "false",
            "GIT_CONFIG_COUNT": "1",
            "GIT_CONFIG_KEY_0": f"url.file://{self.repo_bare}.insteadOf",
            "GIT_CONFIG_VALUE_0": "https://github.com/alexta69/metube.git",
        }
        for key in (
            "AF_TARGET_VERSION", "AF_ALLOW_DOWNGRADE", "AF_APP_PORT", "AETHERFLOW_APP_PORT",
            "AF_BIND_ADDRESS", "AF_FAIL_STAGE", "AF_MOCK_HOST_PY_VER", "AF_MOCK_DPKG_ARCH",
            "AF_MUTATE_STATE_PATH", "AF_FAIL_ROLLBACK_DAEMON_RELOAD", "AF_FIXTURE_ROOT",
            "TEST_ROOT", "AF_METUBE_FORCE_STANDALONE_PYTHON", "AF_METUBE_NO_STANDALONE_PYTHON",
            "AF_PYTHON_STANDALONE_TAG", "LOGFILE", "AF_MOCK_SYSTEM_RUNNING",
            "AF_MOCK_MOUNTPOINTS", "AF_MOCK_METUBE_UID", "AF_MOCK_METUBE_GID", "AF_METUBE_BUILD_TIMEOUT_SECS",
            "AF_PLANT_SYMLINK_SRC", "AF_PLANT_SYMLINK_DST",
        ):
            env.pop(key, None)
        if extra_env:
            for k, v in extra_env.items():
                if v is None:
                    env.pop(k, None)
                else:
                    env[k] = v

        (self.root / "rollback-triggered").unlink(missing_ok=True)
        res = subprocess.run(
            ["/bin/bash", str(staged)],
            env=env,
            stdin=subprocess.DEVNULL,
            text=True,
            capture_output=True,
            timeout=120,
        )
        if res.returncode:
            logfiles = sorted((self.root / "var/log/aetherflow").glob("*.log"))
            logs = "\n".join(p.read_text(encoding="utf-8", errors="replace")[-3000:] for p in logfiles)
            res = subprocess.CompletedProcess(res.args, res.returncode, res.stdout, res.stderr + "\n" + logs)
        return res

    def _read_jsonl(self, name: str) -> list:
        log = self.root / name
        if not log.exists():
            return []
        return [json.loads(line) for line in log.read_text(encoding="utf-8").splitlines() if line.strip()]

    def commands(self) -> list[list[str]]:
        return self._read_jsonl("commands.jsonl")

    def runuser_invocations(self) -> list[dict]:
        return self._read_jsonl("runuser-invocations.jsonl")

    def npm_invocations(self) -> list[dict]:
        return self._read_jsonl("npm-invocations.jsonl")

    def reset_logs(self):
        for name in (
            "commands.jsonl", "runuser-invocations.jsonl", "systemd-run-invocations.jsonl",
            "npm-invocations.jsonl", "chown-order.jsonl",
        ):
            (self.root / name).unlink(missing_ok=True)

    def test_fresh_install_runs_ui_and_venv_as_metube_with_verified_pnpm_and_hardened_unit(self):
        res = self.run_script("install", {"AF_APP_PORT": "18408"})
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)

        app_dir = self.root / "opt/metube"
        env_file = self.root / "etc/metube/metube.env"
        unit_file = self.root / "etc/systemd/system/af-metube.service"
        lock_file = self.root / "install/.metube.lock"

        # 0% and 100% progress milestones present; stale "stays online" text removed.
        self.assertIn("[PROGRESS:0]", res.stdout)
        self.assertIn("[PROGRESS:100]", res.stdout)
        self.assertNotIn("stays online", res.stdout)

        # Exact highest stable tag selected (ignoring prerelease and untagged master).
        self.assertEqual(run_git(app_dir, "rev-parse", "HEAD"), self.shas["v2026_12_14"])
        self.assertEqual((app_dir / ".af-version").read_text(encoding="utf-8").strip(), "2026.12.14")

        # Root-side npm installed verified local tarballs offline under umask 022 with private cache/TMPDIR.
        npm_calls = self.npm_invocations()
        self.assertEqual(len(npm_calls), 1)
        npm_call = npm_calls[0]
        self.assertEqual(npm_call["umask"], "0o22")
        self.assertEqual(npm_call["NPM_CONFIG_USERCONFIG"], "/dev/null")
        self.assertEqual(npm_call["COREPACK_ENABLE_NETWORK"], "0")
        self.assertIn("npm-root-cache", npm_call["NPM_CONFIG_CACHE"])
        self.assertNotEqual(npm_call["TMPDIR"], str(self.root / "tmp"))
        self.assertIn("--offline", npm_call["args"])
        self.assertIn("--omit=optional", npm_call["args"])
        self.assertIn("--ignore-scripts", npm_call["args"])
        self.assertTrue(any(a.endswith("/pnpm-12.6.0.tgz") for a in npm_call["args"]))
        self.assertTrue(any(a.endswith(f"/exe.linux-{self.node_arch}-12.6.0.tgz") for a in npm_call["args"]))
        self.assertFalse(any(a.startswith("pnpm@") for a in npm_call["args"]))

        # Root branch exercised via runuser for BOTH pnpm UI build AND python venv/pip!
        ru_calls = self.runuser_invocations()
        self.assertEqual(len(ru_calls), 4, f"Expected 2 pnpm + 2 python runuser calls, got: {ru_calls}")
        pnpm_ru = [c for c in ru_calls if any("pnpm" in tok for tok in c["cmd"])]
        py_ru = [c for c in ru_calls if c not in pnpm_ru]
        self.assertEqual(len(pnpm_ru), 2)
        self.assertEqual(len(py_ru), 2)
        for call in pnpm_ru:
            self.assertEqual(call["env"].get("COREPACK_ENABLE_NETWORK"), "0")
            self.assertEqual(call["env"].get("NPM_CONFIG_USERCONFIG"), "/dev/null")
            self.assertEqual(call["env"].get("npm_config_manage_package_manager_versions"), "false")
            self.assertEqual(call["env"].get("npm_config_package_manager_strict"), "false")
            self.assertEqual(call["env"].get("npm_config_pm_on_fail"), "ignore")
            self.assertEqual(call["env"].get("pnpm_config_manage_package_manager_versions"), "false")
            self.assertEqual(call["env"].get("pnpm_config_package_manager_strict"), "false")
            self.assertEqual(call["env"].get("pnpm_config_pm_on_fail"), "ignore")
            self.assertNotIn("NODE_ENV", call["env"])
            self.assertNotIn("--prod=false", call["cmd"])
            self.assertIn(".af-build-home", call["env"].get("HOME", ""))
            self.assertIn(".af-build-tmp", call["env"].get("TMPDIR", ""))
            self.assertIn(".af-npm-cache", call["env"].get("NPM_CONFIG_CACHE", ""))
            self.assertIn(".af-pnpm-tools/node_modules/.bin", call["env"].get("PATH", ""))
        self.assertEqual(stat.S_IMODE((self.root / "opt").stat().st_mode), 0o755)
        for call in py_ru:
            self.assertEqual(call["env"].get("PIP_CONFIG_FILE"), "/dev/null")
            self.assertIn(".af-build-home", call["env"].get("HOME", ""))
            self.assertIn(".af-build-tmp", call["env"].get("TMPDIR", ""))
            self.assertIn(".af-pip-cache", call["env"].get("PIP_CACHE_DIR", ""))

        # AF_JOB_SCRATCH_ROOT remained 0700.
        self.assertEqual(stat.S_IMODE((self.root / "var/tmp/aetherflow-scratch").stat().st_mode), 0o700)

        # Build-only directories & lockfile deleted before activation.
        self.assertTrue((app_dir / "ui/dist/metube/browser/index.html").is_file())
        for leftover in (
            "ui/node_modules", ".af-pnpm-tools", ".af-build-home",
            ".af-build-tmp", ".af-npm-cache", ".af-pip-cache", ".af-requirements.lock",
        ):
            self.assertFalse((app_dir / leftover).exists(), f"Build leftover present in {app_dir}: {leftover}")

        # Pip used --only-binary=:all: --require-hashes --no-deps from uv.lock runtime graph (excluding pytest).
        cmds = self.commands()
        pip_cmds = [c for c in cmds if c[0] == "pip"]
        self.assertEqual(len(pip_cmds), 1)
        self.assertIn("--only-binary=:all:", pip_cmds[0])
        self.assertIn("--require-hashes", pip_cmds[0])
        self.assertIn("--no-deps", pip_cmds[0])
        req_lock = (self.root / "last-requirements.lock").read_text(encoding="utf-8")
        self.assertIn("aiohttp==3.14.5", req_lock)
        self.assertIn("yt-dlp==2026.12.12", req_lock)
        self.assertIn("deno==2.9.8", req_lock)
        self.assertNotIn("pytest", req_lock)

        # Venv shebang, pyvenv.cfg, and activate relocated to /opt/metube/venv; ELF binary deno untouched.
        activate_txt = (app_dir / "venv/bin/activate").read_text(encoding="utf-8")
        self.assertIn(str(app_dir / "venv"), activate_txt)
        self.assertNotIn(".metube-build.", activate_txt)
        ytdlp_shebang = (app_dir / "venv/bin/yt-dlp").read_text(encoding="utf-8").splitlines()[0]
        self.assertEqual(ytdlp_shebang, f"#!{app_dir}/venv/bin/python3")
        deno_bytes = (app_dir / "venv/bin/deno").read_bytes()
        self.assertTrue(deno_bytes.startswith(b"\x7fELF\x02\x01\x01\x00"))
        self.assertIn(b".metube-build.", deno_bytes)

        # Item 1a/13: chown -hRP root:root $BUILD_DIR ran BEFORE PYVENV relocation!
        chown_orders = self._read_jsonl("chown-order.jsonl")
        self.assertEqual(len(chown_orders), 1, f"Expected 1 root:root build-dir chown, got: {chown_orders}")
        self.assertTrue(chown_orders[0]["ytdlp_has_build_dir"], "yt-dlp was already relocated before chown root:root!")
        self.assertTrue(chown_orders[0]["pyvenv_has_build_dir"], "pyvenv.cfg was already relocated before chown root:root!")
        chown_idx = next(
            i for i, c in enumerate(cmds)
            if c[0] == "chown" and "root:root" in c and any(".metube-build." in a for a in c)
        )
        reloc_idx = next(
            i for i, c in enumerate(cmds)
            if c[0].startswith("python3") and any(".metube-build." in a for a in c) and str(app_dir) in c
        )
        self.assertLess(chown_idx, reloc_idx, "chown root:root must precede PYVENV relocation")

        # Item 10 / R4-15: ui_dir, BUILD_HOME, and BUILD_TMPDIR chown metube:metube each ran ONCE (not repeated on py stage).
        ui_chowns = [
            c for c in cmds
            if c[0] == "chown" and "metube:metube" in c and any(a.endswith("/ui") for a in c)
        ]
        self.assertEqual(len(ui_chowns), 1, f"Expected single ui chown, got: {ui_chowns}")
        home_chowns = [
            c for c in cmds
            if c[0] == "chown" and "metube:metube" in c and any(a.endswith("/.af-build-home") for a in c)
        ]
        self.assertEqual(len(home_chowns), 1, f"Expected single BUILD_HOME chown, got: {home_chowns}")
        tmp_chowns = [
            c for c in cmds
            if c[0] == "chown" and "metube:metube" in c and any(a.endswith("/.af-build-tmp") for a in c)
        ]
        self.assertEqual(len(tmp_chowns), 1, f"Expected single BUILD_TMPDIR chown, got: {tmp_chowns}")

        # Item 7: pnpm and @pnpm/exe curl downloads use --max-time 900.
        pnpm_curls = [c for c in cmds if c[0] == "curl" and any("registry.npmjs.org/" in a for a in c)]
        self.assertEqual(len(pnpm_curls), 2)
        for cc in pnpm_curls:
            self.assertIn("--max-time", cc)
            self.assertEqual(cc[cc.index("--max-time") + 1], "900")

        # Item 8: default /var/lib/metube/* paths emit no unsafe ReadWritePaths warning.
        self.assertNotIn("Ignoring unsafe custom", res.stdout + res.stderr)

        # Config file is 0600 with loopback bind, allocated port, and YTDL_NIGHTLY_UPDATE_TIME disabled.
        self.assertEqual(env_file.stat().st_mode & 0o777, 0o600)
        env_txt = env_file.read_text(encoding="utf-8")
        self.assertIn("HOST=127.0.0.1\n", env_txt)
        self.assertIn("PORT=18408\n", env_txt)
        self.assertIn("YTDL_NIGHTLY_UPDATE_TIME=\n", env_txt)

        # Item 3: Systemd unit is hardened, uses UnsetEnvironment=YTDL_NIGHTLY_UPDATE_TIME, and includes venv/bin on PATH.
        unit_txt = unit_file.read_text(encoding="utf-8")
        self.assertIn("User=metube\n", unit_txt)
        self.assertIn("UnsetEnvironment=YTDL_NIGHTLY_UPDATE_TIME\n", unit_txt)
        self.assertNotIn("Environment=YTDL_NIGHTLY_UPDATE_TIME=", unit_txt)
        self.assertIn("NoNewPrivileges=yes\n", unit_txt)
        self.assertIn("ProtectSystem=strict\n", unit_txt)
        self.assertIn("ProtectHome=true\n", unit_txt)
        self.assertIn("PrivateTmp=yes\n", unit_txt)
        self.assertIn(f"ReadWritePaths={self.root}/var/lib/metube\n", unit_txt)

        # Readiness checked BEFORE lock written; no leftover build or backup dirs.
        self.assertEqual((self.root / "readiness-lock-existed").read_text(encoding="utf-8"), "0")
        self.assertTrue(lock_file.is_file())
        self.assertTrue((self.root / "service_active_af-metube").exists())
        self.assertFalse(list((self.root / "opt").glob(".metube-build.*")))
        self.assertFalse(list((self.root / "opt").glob("metube.af-backup.*")))

    def test_pnpm_packagemanager_sha512_pin_and_integrity_failures_fail_before_mutation(self):
        # 1. Install baseline 2026.12.11.
        r1 = self.run_script("install", {"AF_TARGET_VERSION": "2026.12.11", "AF_APP_PORT": "18408"})
        self.assertEqual(r1.returncode, 0, r1.stdout + r1.stderr)
        app_dir = self.root / "opt/metube"
        env_file = self.root / "etc/metube/metube.env"
        orig_env = env_file.read_text(encoding="utf-8")

        # 2. All pnpm/node/uv checksum failures fail BEFORE stopping service or mutating /opt/metube.
        for label, extra in (
            ("pnpm-corrupt-tarball", {"AF_FAIL_STAGE": "pnpm-corrupt-tarball", "AF_TARGET_VERSION": "2026.12.14"}),
            ("pnpm-exe-corrupt-tarball", {"AF_FAIL_STAGE": "pnpm-exe-corrupt-tarball", "AF_TARGET_VERSION": "2026.12.14"}),
            ("pnpm-pmsha-disagree", {"AF_TARGET_VERSION": "2026.12.18-pmsha-bad"}),
            ("pnpm-missing-sri", {"AF_TARGET_VERSION": "2026.12.19-nopnpmsri"}),
            ("pnpm-exe-missing-sri", {"AF_TARGET_VERSION": "2026.12.20-noexesri"}),
            ("node-corrupt-digest", {"AF_FAIL_STAGE": "node-corrupt-digest", "AF_TARGET_VERSION": "2026.12.14"}),
            ("node-missing-digest", {"AF_FAIL_STAGE": "node-missing-digest", "AF_TARGET_VERSION": "2026.12.14"}),
            ("node-corrupt-archive", {"AF_FAIL_STAGE": "node-corrupt-archive", "AF_TARGET_VERSION": "2026.12.14"}),
            ("uv-lock-missing-hashes", {"AF_TARGET_VERSION": "2026.12.16-nohash"}),
            ("invalid-target-latest", {"AF_TARGET_VERSION": "latest"}),
        ):
            with self.subTest(case=label):
                if label.startswith("node-") and (self.root / "opt/metube-runtime").exists():
                    shutil.rmtree(self.root / "opt/metube-runtime")
                self.reset_logs()
                res = self.run_script("update", extra)
                self.assertNotEqual(res.returncode, 0, f"Expected failure for {label}")
                cmds = self.commands()
                self.assertFalse(any(c[0] == "systemctl" and len(c) > 1 and c[1] == "stop" for c in cmds))
                self.assertEqual((app_dir / ".af-version").read_text(encoding="utf-8").strip(), "2026.12.11")
                self.assertEqual(env_file.read_text(encoding="utf-8"), orig_env)
                self.assertTrue((self.root / "service_active_af-metube").exists())

        # 3. packageManager with valid pnpm@12.6.0+sha512.<hex> succeeds.
        r_sha = self.run_script("update", {"AF_TARGET_VERSION": "2026.12.17-pmsha-ok", "AF_APP_PORT": "18408"})
        self.assertEqual(r_sha.returncode, 0, r_sha.stdout + r_sha.stderr)
        self.assertEqual((app_dir / ".af-version").read_text(encoding="utf-8").strip(), "2026.12.17-pmsha-ok")

    def test_python_below_313_uses_verified_standalone_cpython_or_fails_closed(self):
        # 1. Unsupported arch on Python <3.13 fails closed BEFORE apt-get runs.
        self.reset_logs()
        r_arch = self.run_script(
            "install",
            {"AF_APP_PORT": "18408", "AF_MOCK_HOST_PY_VER": "3.11", "AF_MOCK_DPKG_ARCH": "i386"},
        )
        self.assertNotEqual(r_arch.returncode, 0)
        self.assertFalse(any(c[0] == "apt-get" for c in self.commands()))

        # 2. Standalone CPython digest missing / archive corrupt fails closed before mutation.
        for stage in ("pbs-missing-digest", "pbs-corrupt-archive"):
            with self.subTest(stage=stage):
                self.reset_logs()
                r_bad = self.run_script(
                    "install",
                    {"AF_APP_PORT": "18408", "AF_MOCK_HOST_PY_VER": "3.11", "AF_FAIL_STAGE": stage},
                )
                self.assertNotEqual(r_bad.returncode, 0)
                self.assertFalse((self.root / "opt/metube").exists())
                self.assertFalse((self.root / "install/.metube.lock").exists())

        # 3. Host with Python 3.11 succeeds by fetching >200 KiB PBS JSON to a file, verifying SHA-256,
        #    installing standalone CPython 3.13 under /opt/metube/python, and relocating venv symlinks/pyvenv.cfg.
        self.reset_logs()
        r_ok = self.run_script("install", {"AF_APP_PORT": "18408", "AF_MOCK_HOST_PY_VER": "3.11"})
        self.assertEqual(r_ok.returncode, 0, r_ok.stdout + r_ok.stderr)

        app_dir = self.root / "opt/metube"
        standalone_py = app_dir / "python/bin/python3"
        self.assertTrue(standalone_py.is_file())
        self.assertEqual(os.readlink(app_dir / "venv/bin/python3"), str(standalone_py))
        pyvenv_cfg = (app_dir / "venv/pyvenv.cfg").read_text(encoding="utf-8")
        self.assertIn(f"home = {app_dir}/python/bin\n", pyvenv_cfg)
        self.assertNotIn(".metube-build.", pyvenv_cfg)

        # R4-13: PBS release JSON was fetched with curl -o <file> (not stdout redirect).
        pbs_api_curls = [
            c for c in self.commands()
            if c[0] == "curl" and any("api.github.com/repos/astral-sh/python-build-standalone/releases" in a for a in c)
        ]
        self.assertEqual(len(pbs_api_curls), 1, f"Expected 1 PBS API curl call, got: {pbs_api_curls}")
        self.assertIn("-o", pbs_api_curls[0], f"PBS API curl must use -o file output: {pbs_api_curls[0]}")

        # Pip still used --only-binary=:all: and ran via runuser as metube.
        pip_cmds = [c for c in self.commands() if c[0] == "pip"]
        self.assertEqual(len(pip_cmds), 1)
        self.assertIn("--only-binary=:all:", pip_cmds[0])
        py_ru = [c for c in self.runuser_invocations() if any("venv" in tok for tok in c["cmd"])]
        self.assertEqual(len(py_ru), 2)

    def test_update_custom_state_rollback_extra_rw_validation_and_downgrade_guard(self):
        # 1. Fresh install pinned to 2026.12.11.
        r1 = self.run_script("install", {"AF_TARGET_VERSION": "2026.12.11", "AF_APP_PORT": "18408"})
        self.assertEqual(r1.returncode, 0, r1.stdout + r1.stderr)
        app_dir = self.root / "opt/metube"
        env_file = self.root / "etc/metube/metube.env"
        unit_file = self.root / "etc/systemd/system/af-metube.service"

        # Seed custom STATE_DIR, custom DOWNLOAD_DIR, covered media AUDIO_DOWNLOAD_DIR, and nightly update override.
        custom_state = self.root / "custom/metube-state"
        custom_state.mkdir(parents=True, exist_ok=True)
        state_file = custom_state / "queue.json"
        state_file.write_text('{"queue": ["keep-custom-state"]}\n', encoding="utf-8")

        custom_dl = str(self.root / "custom/media/videos")
        covered_audio_dl = str(self.root / "mnt/media/audio")
        env_txt = env_file.read_text(encoding="utf-8")
        env_txt = re.sub(r"(?m)^DOWNLOAD_DIR=.*$", f"DOWNLOAD_DIR={custom_dl}", env_txt)
        env_txt = re.sub(r"(?m)^AUDIO_DOWNLOAD_DIR=.*$", f"AUDIO_DOWNLOAD_DIR={covered_audio_dl}", env_txt)
        env_txt = re.sub(r"(?m)^STATE_DIR=.*$", f"STATE_DIR={custom_state}", env_txt)
        env_txt = re.sub(r"(?m)^YTDL_NIGHTLY_UPDATE_TIME=.*$", "YTDL_NIGHTLY_UPDATE_TIME=03:30", env_txt)
        env_txt += 'YTDL_OPTIONS={"writesubtitles":true}\n'
        env_file.write_text(env_txt, encoding="utf-8")

        # 2. Failed update mutates custom STATE_DIR on restart; rollback must restore effective STATE_DIR!
        r_fail = self.run_script(
            "update",
            {
                "AF_TARGET_VERSION": "2026.12.14",
                "AF_APP_PORT": "18409",
                "AF_FAIL_STAGE": "readiness",
                "AF_MUTATE_STATE_PATH": str(state_file),
            },
        )
        self.assertNotEqual(r_fail.returncode, 0)
        self.assertEqual(state_file.read_text(encoding="utf-8"), '{"queue": ["keep-custom-state"]}\n')
        self.assertEqual((app_dir / ".af-version").read_text(encoding="utf-8").strip(), "2026.12.11")
        self.assertTrue((self.root / "service_active_af-metube").exists())
        self.assertFalse(list((self.root / "opt").glob("metube.af-backup.*")))

        # 3. Clean update to 2026.12.14 validates EXTRA_RW_PATHS and resets YTDL_NIGHTLY_UPDATE_TIME=.
        r2 = self.run_script("update", {"AF_TARGET_VERSION": "2026.12.14", "AF_APP_PORT": "18409"})
        self.assertEqual(r2.returncode, 0, r2.stdout + r2.stderr)
        self.assertEqual((app_dir / ".af-version").read_text(encoding="utf-8").strip(), "2026.12.14")
        env_after = env_file.read_text(encoding="utf-8")
        self.assertIn("PORT=18409\n", env_after)
        self.assertIn("YTDL_NIGHTLY_UPDATE_TIME=\n", env_after)
        self.assertNotIn("03:30", env_after)
        self.assertIn('YTDL_OPTIONS={"writesubtitles":true}\n', env_after)

        unit_txt = unit_file.read_text(encoding="utf-8")
        self.assertIn(f"-{custom_dl}", unit_txt)
        self.assertIn(f"-{custom_state}", unit_txt)
        # /mnt/media/audio is covered by static -/mnt ReadWritePaths (no duplicate entry or warning).
        self.assertNotIn(covered_audio_dl, unit_txt)

        # R4-8: unsafe DOWNLOAD_DIR, AUDIO_DOWNLOAD_DIR, TEMP_DIR MUST be REFUSED before any mutation!
        saved_good_env = env_file.read_text(encoding="utf-8")
        for key_name, bad_val in (
            ("DOWNLOAD_DIR", str(self.root / "home/alice/downloads")),
            ("AUDIO_DOWNLOAD_DIR", str(self.root / "var/backups")),
            ("TEMP_DIR", str(self.root / "custom/%i/dl")),
            ("DOWNLOAD_DIR", str(self.root / "mnt")),
        ):
            with self.subTest(unsafe_key=key_name, unsafe_val=bad_val):
                bad_env = re.sub(rf"(?m)^{key_name}=.*$", f"{key_name}={bad_val}", saved_good_env)
                env_file.write_text(bad_env, encoding="utf-8")
                self.reset_logs()
                r_bad_path = self.run_script("reinstall", {"AF_TARGET_VERSION": "2026.12.14"})
                self.assertNotEqual(r_bad_path.returncode, 0, f"Expected refusal for {key_name}={bad_val}")
                self.assertIn(f"Refusing unsafe MeTube {key_name}", r_bad_path.stdout + r_bad_path.stderr)
                self.assertFalse(any(c[0] in ("apt-get", "git", "systemctl") for c in self.commands()))
        env_file.write_text(saved_good_env, encoding="utf-8")

        # Exhaustively test validate_metube_operator_path extracted directly from installpackage-metube.
        installer_src = (ROOT / "packages/package/install/installpackage-metube").read_text(encoding="utf-8")
        m_fn = re.search(r"(?ms)^validate_metube_operator_path\(\) \{.*?^PYPATH\n\}", installer_src)
        self.assertIsNotNone(m_fn)
        fn_src = m_fn.group(0)
        bad_paths = (
            "/custom/%i/dl", '/custom/"bad"', "/custom/'bad'", r"/custom/\bad",
            "/var", "/var/lib", "/var/log", "/var/backups", "/var/www", "/data",
            "/tmp", "/tmp/foo", "/var/tmp", "/var/tmp/foo", "/var/cache", "/var/cache/foo",
            "/run", "/etc", "/opt", "/usr",
            "/bin", "/sbin", "/lib", "/lib64", "/boot", "/proc", "/sys", "/dev", "/",
            "/home", "/home/user/dl", "/root/dl", "/var/lib/aetherflow/secrets",
            "relative/path", "/custom/../etc/shadow",
        )
        check_script = (
            "set -u\n"
            "DATA_DIR=/var/lib/metube\n"
            + fn_src
            + "\n"
            + "for p in \"$@\"; do\n"
            + "  if out=\"$(validate_metube_operator_path extra_rw \"$p\" 2>/dev/null)\"; then\n"
            + "    printf 'ALLOWED:%s -> %s\\n' \"$p\" \"$out\"\n"
            + "    exit 1\n"
            + "  fi\n"
            + "done\n"
            + "out=\"$(validate_metube_operator_path extra_rw /custom/media/videos)\" || exit 2\n"
            + "[[ \"$out\" == /custom/media/videos ]] || exit 3\n"
        )
        val_res = subprocess.run(
            ["/bin/bash", "-c", check_script, "--", *bad_paths],
            text=True,
            capture_output=True,
            timeout=30,
        )
        self.assertEqual(val_res.returncode, 0, val_res.stdout + val_res.stderr)

        # 4. Disallowed downgrade fails BEFORE pnpm/pip/stop; AF_ALLOW_DOWNGRADE=1 succeeds.
        self.reset_logs()
        r_down = self.run_script("update", {"AF_TARGET_VERSION": "2026.12.11", "AF_ALLOW_DOWNGRADE": "0"})
        self.assertNotEqual(r_down.returncode, 0)
        cmds = self.commands()
        self.assertFalse(any(c[0] == "pnpm" for c in cmds))
        self.assertFalse(any(c[0] == "pip" for c in cmds))
        self.assertFalse(any(c[0] == "systemctl" and len(c) > 1 and c[1] == "stop" for c in cmds))

        r_allow = self.run_script("reinstall", {"AF_TARGET_VERSION": "2026.12.11", "AF_ALLOW_DOWNGRADE": "1"})
        self.assertEqual(r_allow.returncode, 0, r_allow.stdout + r_allow.stderr)
        self.assertEqual((app_dir / ".af-version").read_text(encoding="utf-8").strip(), "2026.12.11")

    def test_incomplete_rollback_keeps_service_stopped_preserves_backup_and_emits_receipt(self):
        r1 = self.run_script("install", {"AF_TARGET_VERSION": "2026.12.11", "AF_APP_PORT": "18408"})
        self.assertEqual(r1.returncode, 0, r1.stdout + r1.stderr)
        self.assertTrue((self.root / "service_active_af-metube").exists())

        # Trigger readiness failure, then fail systemctl daemon-reload during rollback.
        r_inc = self.run_script(
            "update",
            {
                "AF_TARGET_VERSION": "2026.12.14",
                "AF_APP_PORT": "18409",
                "AF_FAIL_STAGE": "readiness",
                "AF_FAIL_ROLLBACK_DAEMON_RELOAD": "1",
            },
        )
        self.assertNotEqual(r_inc.returncode, 0)
        # Service MUST remain stopped when rollback is incomplete.
        self.assertFalse((self.root / "service_active_af-metube").exists())
        # Same-filesystem ${APP_DIR}.af-backup.* backup MUST be preserved with owner receipt.
        backups = list((self.root / "opt").glob("metube.af-backup.*"))
        self.assertEqual(len(backups), 1, f"Expected 1 preserved backup in /opt, found: {backups}")
        self.assertEqual((backups[0] / ".af-archive-owner").read_text(encoding="utf-8").strip(), "metube")
        # Failure receipt must be emitted with stage=rollback and category=incomplete_rollback.
        self.assertIn("AF_DIAG_FAILURE=", r_inc.stderr)
        self.assertIn('"stage":"rollback"', r_inc.stderr)
        self.assertIn('"category":"incomplete_rollback"', r_inc.stderr)

        # Item 5: retrying install/update while .af-archive-pending backup exists MUST fail early before apt-get!
        self.reset_logs()
        r_retry = self.run_script("update", {"AF_TARGET_VERSION": "2026.12.14", "AF_APP_PORT": "18409"})
        self.assertNotEqual(r_retry.returncode, 0)
        self.assertIn("interrupted MeTube update", r_retry.stdout + r_retry.stderr)
        self.assertFalse(any(c[0] in ("apt-get", "git", "systemctl") for c in self.commands()))

        # R4-4: retained uninstall (DELETE_DATA=false) reports the pending backup clearly while keeping it.
        r_ret = self.run_script("remove", {"DELETE_DATA": "false"})
        self.assertEqual(r_ret.returncode, 0, r_ret.stdout + r_ret.stderr)
        self.assertIn("Pending interrupted-update recovery backup", r_ret.stdout + r_ret.stderr)
        self.assertIn(str(backups[0]), r_ret.stdout + r_ret.stderr)
        self.assertTrue(backups[0].is_dir())

        # DELETE_DATA=true remover purges the preserved same-filesystem backup via purge_app_archive_backups.
        r_purge = self.run_script("remove", {"DELETE_DATA": "true"})
        self.assertEqual(r_purge.returncode, 0, r_purge.stdout + r_purge.stderr)
        self.assertFalse(list((self.root / "opt").glob("metube.af-backup.*")))

    def test_retained_uninstall_then_reinstall_and_delete_data_purge(self):
        r1 = self.run_script("install", {"AF_APP_PORT": "18408"})
        self.assertEqual(r1.returncode, 0, r1.stdout + r1.stderr)

        dl_file = self.root / "var/lib/metube/downloads/saved.mp4"
        state_file = self.root / "var/lib/metube/.metube/history.json"
        dl_file.write_text("keep-me", encoding="utf-8")
        state_file.write_text('{"items": [1]}\n', encoding="utf-8")
        env_file = self.root / "etc/metube/metube.env"
        env_file.write_text(env_file.read_text(encoding="utf-8") + 'YTDL_OPTIONS={"format":"best"}\n', encoding="utf-8")
        orig_env = env_file.read_text(encoding="utf-8")

        # 1. Retained uninstall (DELETE_DATA=false).
        r_rem = self.run_script("remove", {"DELETE_DATA": "false"})
        self.assertEqual(r_rem.returncode, 0, r_rem.stdout + r_rem.stderr)
        self.assertIn("[PROGRESS:0]", r_rem.stdout)
        self.assertIn("[PROGRESS:100]", r_rem.stdout)
        self.assertFalse((self.root / "opt/metube").exists())
        self.assertFalse((self.root / "opt/metube-runtime").exists())
        self.assertFalse((self.root / "etc/systemd/system/af-metube.service").exists())
        self.assertFalse((self.root / "install/.metube.lock").exists())
        self.assertTrue(dl_file.is_file())
        self.assertTrue(state_file.is_file())
        self.assertEqual(env_file.read_text(encoding="utf-8"), orig_env)
        self.assertTrue((self.root / "user_metube_exists").exists())

        # 2. Reinstall after retained uninstall (without AF_APP_PORT) preserves port, custom env, and data.
        r_re = self.run_script("install")
        self.assertEqual(r_re.returncode, 0, r_re.stdout + r_re.stderr)
        self.assertEqual(dl_file.read_text(encoding="utf-8"), "keep-me")
        self.assertEqual(state_file.read_text(encoding="utf-8"), '{"items": [1]}\n')
        env_after = env_file.read_text(encoding="utf-8")
        self.assertIn("PORT=18408\n", env_after)
        self.assertIn('YTDL_OPTIONS={"format":"best"}\n', env_after)
        self.assertTrue((self.root / "install/.metube.lock").is_file())
        self.assertTrue((self.root / "service_active_af-metube").exists())

        # 3. Full purge uninstall (DELETE_DATA=true).
        archive_backup = self.root / "opt/metube.af-backup.abc123"
        archive_backup.mkdir()
        (archive_backup / ".af-archive-owner").write_text("metube\n", encoding="utf-8")
        tx_backup = self.root / "var/backups/aetherflow-metube.xyz789"
        tx_backup.mkdir(parents=True)

        r_purge = self.run_script("remove", {"DELETE_DATA": "true"})
        self.assertEqual(r_purge.returncode, 0, r_purge.stdout + r_purge.stderr)
        self.assertFalse((self.root / "var/lib/metube").exists())
        self.assertFalse((self.root / "etc/metube").exists())
        self.assertFalse(archive_backup.exists())
        self.assertFalse(tx_backup.exists())
        self.assertFalse((self.root / "user_metube_exists").exists())
        self.assertFalse((self.root / "install/.metube.lock").exists())

    def test_symlinked_managed_paths_rejected_before_mutation(self):
        decoy = self.root / "decoy-target"
        decoy.mkdir()
        decoy_file = self.root / "decoy-file"
        decoy_file.write_text("decoy\n", encoding="utf-8")

        cases = [
            ("opt/metube", decoy),
            ("opt/metube-runtime", decoy),
            ("var/lib/metube", decoy),
            ("etc/metube", decoy),
            ("etc/metube/metube.env", decoy_file),
            ("etc/systemd/system/af-metube.service", decoy_file),
        ]
        for rel, target in cases:
            with self.subTest(symlink_path=rel):
                # Reset managed paths cleanly for each subTest.
                for cleanup_rel in ("opt/metube", "opt/metube-runtime", "var/lib/metube", "etc/metube", "etc/systemd/system/af-metube.service"):
                    p = self.root / cleanup_rel
                    if p.is_symlink() or p.is_file():
                        p.unlink()
                    elif p.is_dir():
                        shutil.rmtree(p)
                link_path = self.root / rel
                link_path.parent.mkdir(parents=True, exist_ok=True)
                link_path.symlink_to(target)
                self.reset_logs()
                res = self.run_script("install", {"AF_APP_PORT": "18408"})
                self.assertNotEqual(res.returncode, 0, f"Expected symlink rejection for {rel}")
                self.assertFalse(any(c[0] in ("apt-get", "git", "systemctl") for c in self.commands()))

        # Also test symlinked custom STATE_DIR inside metube.env.
        for cleanup_rel in ("opt/metube", "opt/metube-runtime", "var/lib/metube", "etc/metube", "etc/systemd/system/af-metube.service"):
            p = self.root / cleanup_rel
            if p.is_symlink() or p.is_file():
                p.unlink()
            elif p.is_dir():
                shutil.rmtree(p)
        bad_state = self.root / "custom/symlink-state"
        bad_state.parent.mkdir(parents=True, exist_ok=True)
        bad_state.symlink_to(decoy)
        (self.root / "etc/metube").mkdir(parents=True, exist_ok=True)
        (self.root / "etc/metube/metube.env").write_text(f"STATE_DIR={bad_state}\n", encoding="utf-8")
        self.reset_logs()
        res_state = self.run_script("install", {"AF_APP_PORT": "18408"})
        self.assertNotEqual(res_state.returncode, 0)
        self.assertFalse(any(c[0] in ("apt-get", "git", "systemctl") for c in self.commands()))

    def test_invalid_port_and_bind_address_rejected_before_mutation(self):
        for bad_env in (
            {"AF_APP_PORT": "80"},
            {"AF_APP_PORT": "65536"},
            {"AF_APP_PORT": "8408;touch bad"},
            {"AF_APP_PORT": "abc"},
            {"AF_BIND_ADDRESS": "*"},
            {"AF_BIND_ADDRESS": "127.0.0.1;id"},
            {"AF_BIND_ADDRESS": "not-an-ip"},
            {"AF_BIND_ADDRESS": "fe80::1"},
            {"AF_BIND_ADDRESS": "[fe80::1]"},
            {"AF_BIND_ADDRESS": "fe80::1%eth0"},
            {"AF_BIND_ADDRESS": "[fe80::1%eth0]"},
            {"AF_BIND_ADDRESS": "::1%lo"},
            {"AF_BIND_ADDRESS": "169.254.1.1"},
            {"AF_BIND_ADDRESS": "224.0.0.1"},
            {"AF_BIND_ADDRESS": "ff02::1"},
            {"AF_BIND_ADDRESS": "[ff02::1]"},
        ):
            with self.subTest(env=bad_env):
                self.reset_logs()
                res = self.run_script("install", bad_env)
                self.assertNotEqual(res.returncode, 0)
                cmds = self.commands()
                self.assertFalse(any(c[0] in ("apt-get", "git", "systemctl") for c in cmds))

        # Valid explicit IPv6 loopback override succeeds.
        res_v6 = self.run_script("install", {"AF_APP_PORT": "18412", "AF_BIND_ADDRESS": "::1"})
        self.assertEqual(res_v6.returncode, 0, res_v6.stdout + res_v6.stderr)
        env_txt = (self.root / "etc/metube/metube.env").read_text(encoding="utf-8")
        self.assertIn("HOST=::1\n", env_txt)
        self.assertIn("PORT=18412\n", env_txt)

    def test_pnpm_below_11_eof_path_installs_without_exe_package(self):
        # Item 13 (EOF path): pnpm < 11 has only version + SRI (no @pnpm/exe.linux-* lines).
        self.reset_logs()
        res = self.run_script("install", {"AF_TARGET_VERSION": "2026.12.22-pnpm10", "AF_APP_PORT": "18410"})
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)

        npm_calls = self.npm_invocations()
        self.assertEqual(len(npm_calls), 1)
        self.assertTrue(any(a.endswith("/pnpm-10.5.0.tgz") for a in npm_calls[0]["args"]))
        self.assertFalse(any("exe.linux-" in a for a in npm_calls[0]["args"]))

        curls = [c for c in self.commands() if c[0] == "curl"]
        self.assertTrue(any("registry.npmjs.org/pnpm/-/pnpm-10.5.0.tgz" in " ".join(c) for c in curls))
        self.assertFalse(any("@pnpm/exe.linux-" in " ".join(c) for c in curls))
        self.assertEqual((self.root / "opt/metube/.af-version").read_text(encoding="utf-8").strip(), "2026.12.22-pnpm10")

    def test_stray_metube_process_blocked_and_systemd_run_isolation(self):
        # 1. Active af-metube.service with a metube process inside its own cgroup is ALLOWED.
        r1 = self.run_script("install", {"AF_TARGET_VERSION": "2026.12.11", "AF_APP_PORT": "18408"})
        self.assertEqual(r1.returncode, 0, r1.stdout + r1.stderr)

        svc_pid = self.root / "fake-proc/4242"
        svc_pid.mkdir(parents=True, exist_ok=True)
        (svc_pid / "status").write_text("Name:\tpython3\nUid:\t999\t999\t999\t999\n", encoding="utf-8")
        (svc_pid / "cgroup").write_text("0::/system.slice/af-metube.service\n", encoding="utf-8")

        r_ok = self.run_script("update", {"AF_TARGET_VERSION": "2026.12.14", "AF_APP_PORT": "18408"})
        self.assertEqual(r_ok.returncode, 0, r_ok.stdout + r_ok.stderr)

        # 1b. Deactivating/activating/reloading af-metube.service with a process in its cgroup is ALLOWED (R4-8/12).
        for live_state in ("deactivating", "activating", "reloading"):
            with self.subTest(live_state=live_state):
                (self.root / "service_state_af-metube").write_text(live_state + "\n", encoding="utf-8")
                r_live = self.run_script("reinstall", {"AF_TARGET_VERSION": "2026.12.14", "AF_APP_PORT": "18408"})
                self.assertEqual(r_live.returncode, 0, r_live.stdout + r_live.stderr)
        (self.root / "service_state_af-metube").unlink(missing_ok=True)

        # 1c. Zombie metube process (State: Z) outside af-metube.service cgroup is IGNORED (R4-8/12).
        zombie_pid = self.root / "fake-proc/8888"
        zombie_pid.mkdir(parents=True, exist_ok=True)
        (zombie_pid / "status").write_text("Name:\tnode\nState:\tZ (zombie)\nUid:\t999\t999\t999\t999\n", encoding="utf-8")
        (zombie_pid / "cgroup").write_text("0::/user.slice/session-1.scope\n", encoding="utf-8")
        r_z = self.run_script("reinstall", {"AF_TARGET_VERSION": "2026.12.14", "AF_APP_PORT": "18408"})
        self.assertEqual(r_z.returncode, 0, r_z.stdout + r_z.stderr)
        shutil.rmtree(zombie_pid)

        # 1d. Inactive service with a leftover process carrying the old cgroup MUST be rejected (R4-12, R6-8/9).
        (self.root / "service_active_af-metube").unlink(missing_ok=True)
        (self.root / "service_state_af-metube").write_text("inactive\n", encoding="utf-8")
        r_inact = self.run_script("reinstall", {"AF_TARGET_VERSION": "2026.12.14", "AF_APP_PORT": "18408"})
        self.assertNotEqual(r_inact.returncode, 0)
        inact_out = r_inact.stdout + r_inact.stderr
        self.assertIn("before build", inact_out)
        self.assertIn("pid=4242", inact_out)
        self.assertIn("cgroup=/system.slice/af-metube.service", inact_out)
        (self.root / "service_state_af-metube").unlink(missing_ok=True)
        (self.root / "service_active_af-metube").touch()

        # 1e. R6-8: Processes in a DIFFERENT PID namespace (containers reusing the numeric UID) are skipped;
        #     same-PID-namespace stray processes are caught and reported with pid + cgroup.
        host_ns_target = self.root / "ns-host-pid"
        host_ns_target.write_text("host-ns\n", encoding="utf-8")
        container_ns_target = self.root / "ns-container-pid"
        container_ns_target.write_text("container-ns\n", encoding="utf-8")
        self_ns_dir = self.root / "fake-proc/self/ns"
        self_ns_dir.mkdir(parents=True, exist_ok=True)
        (self_ns_dir / "pid").symlink_to(host_ns_target)
        (svc_pid / "ns").mkdir(parents=True, exist_ok=True)
        (svc_pid / "ns/pid").symlink_to(host_ns_target)

        ctr_pid = self.root / "fake-proc/7777"
        (ctr_pid / "ns").mkdir(parents=True, exist_ok=True)
        (ctr_pid / "ns/pid").symlink_to(container_ns_target)
        (ctr_pid / "status").write_text("Name:\tctr-proc\nState:\tS (sleeping)\nUid:\t999\t999\t999\t999\n", encoding="utf-8")
        (ctr_pid / "cgroup").write_text("0::/system.slice/containerd.service\n", encoding="utf-8")

        r_ctr = self.run_script("reinstall", {"AF_TARGET_VERSION": "2026.12.14", "AF_APP_PORT": "18408"})
        self.assertEqual(r_ctr.returncode, 0, r_ctr.stdout + r_ctr.stderr)

        # Same-PID-namespace stray process MUST still be caught even while container process is skipped.
        host_stray_pid = self.root / "fake-proc/7778"
        (host_stray_pid / "ns").mkdir(parents=True, exist_ok=True)
        (host_stray_pid / "ns/pid").symlink_to(host_ns_target)
        (host_stray_pid / "status").write_text("Name:\thost-stray\nState:\tS (sleeping)\nUid:\t999\t999\t999\t999\n", encoding="utf-8")
        (host_stray_pid / "cgroup").write_text("0::/user.slice/host-session.scope\n", encoding="utf-8")
        r_host_stray = self.run_script("reinstall", {"AF_TARGET_VERSION": "2026.12.14", "AF_APP_PORT": "18408"})
        self.assertNotEqual(r_host_stray.returncode, 0)
        host_stray_out = r_host_stray.stdout + r_host_stray.stderr
        self.assertIn("before build", host_stray_out)
        self.assertIn("pid=7778", host_stray_out)
        self.assertIn("cgroup=/user.slice/host-session.scope", host_stray_out)
        self.assertNotIn("pid=7777", host_stray_out)
        shutil.rmtree(ctr_pid)
        shutil.rmtree(host_stray_pid)
        shutil.rmtree(self.root / "fake-proc/self")

        # 2. Stray metube process OUTSIDE af-metube.service cgroup MUST fail closed BEFORE building/chown/stop!
        stray_pid = self.root / "fake-proc/9999"
        stray_pid.mkdir(parents=True, exist_ok=True)
        (stray_pid / "status").write_text("Name:\tesbuild\nState:\tS (sleeping)\nUid:\t999\t999\t999\t999\n", encoding="utf-8")
        (stray_pid / "cgroup").write_text("0::/user.slice/session-1.scope\n", encoding="utf-8")

        self.reset_logs()
        r_stray = self.run_script("reinstall", {"AF_TARGET_VERSION": "2026.12.14", "AF_APP_PORT": "18408"})
        self.assertNotEqual(r_stray.returncode, 0)
        stray_out = r_stray.stdout + r_stray.stderr
        self.assertIn("before build", stray_out)
        self.assertIn("pid=9999", stray_out)
        self.assertIn("cgroup=/user.slice/session-1.scope", stray_out)
        cmds = self.commands()
        self.assertFalse(any(c[0] in ("pnpm", "pip") for c in cmds), "Pre-build stray check must block before building")
        self.assertFalse(any(c[0] == "chown" and "root:root" in c and any(".metube-build." in a for a in c) for c in cmds))
        self.assertFalse(any(c[0] == "systemctl" and len(c) > 1 and c[1] == "stop" for c in cmds))
        shutil.rmtree(stray_pid)

        # 2b. Stray metube process spawned DURING the build is caught post-build BEFORE chown root:root and stop!
        self.reset_logs()
        r_post_stray = self.run_script(
            "reinstall",
            {"AF_TARGET_VERSION": "2026.12.14", "AF_APP_PORT": "18408", "AF_FAIL_STAGE": "build-spawn-stray"},
        )
        self.assertNotEqual(r_post_stray.returncode, 0)
        post_stray_out = r_post_stray.stdout + r_post_stray.stderr
        self.assertIn("Stray metube-owned build process", post_stray_out)
        self.assertIn("pid=9998", post_stray_out)
        self.assertIn("cgroup=/user.slice/session-1.scope", post_stray_out)
        cmds_post = self.commands()
        self.assertTrue(any(c[0] == "pnpm" for c in cmds_post))
        self.assertFalse(any(c[0] == "chown" and "root:root" in c and any(".metube-build." in a for a in c) for c in cmds_post))
        self.assertFalse(any(c[0] == "systemctl" and len(c) > 1 and c[1] == "stop" for c in cmds_post))
        shutil.rmtree(self.root / "fake-proc/9998", ignore_errors=True)

        # 3a. R4-9/15: /run/systemd/system WITHOUT /run/dbus/system_bus_socket MUST take the runuser path!
        (self.root / "run/systemd/system").mkdir(parents=True, exist_ok=True)
        self.reset_logs()
        r_nodbus = self.run_script("reinstall", {"AF_TARGET_VERSION": "2026.12.14", "AF_APP_PORT": "18408"})
        self.assertEqual(r_nodbus.returncode, 0, r_nodbus.stdout + r_nodbus.stderr)
        self.assertEqual(len(self._read_jsonl("systemd-run-invocations.jsonl")), 0)
        self.assertEqual(len(self.runuser_invocations()), 4)

        # 3b. With /run/dbus/system_bus_socket present, unusable system state ("stopping") also uses runuser.
        dbus_sock_path = self.root / "run/dbus/system_bus_socket"
        dbus_sock_path.parent.mkdir(parents=True, exist_ok=True)
        dbus_sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        dbus_sock.bind(str(dbus_sock_path))
        dbus_sock.close()

        self.reset_logs()
        r_stopping = self.run_script(
            "reinstall",
            {"AF_TARGET_VERSION": "2026.12.14", "AF_APP_PORT": "18408", "AF_MOCK_SYSTEM_RUNNING": "stopping"},
        )
        self.assertEqual(r_stopping.returncode, 0, r_stopping.stdout + r_stopping.stderr)
        self.assertEqual(len(self._read_jsonl("systemd-run-invocations.jsonl")), 0)
        self.assertEqual(len(self.runuser_invocations()), 4)

        # 3c. With usable systemd + D-Bus ("degraded" or "running"), builds run via systemd-run with
        # deterministic --unit=af-metube-build-<pid>-<n>.service and RuntimeMaxSec=3000.
        self.reset_logs()
        r_sr = self.run_script(
            "reinstall",
            {"AF_TARGET_VERSION": "2026.12.14", "AF_APP_PORT": "18408", "AF_MOCK_SYSTEM_RUNNING": "degraded"},
        )
        self.assertEqual(r_sr.returncode, 0, r_sr.stdout + r_sr.stderr)
        sr_calls = self._read_jsonl("systemd-run-invocations.jsonl")
        self.assertEqual(len(sr_calls), 4, f"Expected 4 systemd-run calls (2 pnpm + 2 python), got: {sr_calls}")
        self.assertEqual(len(self.runuser_invocations()), 0)
        units_used = [c["unit"] for c in sr_calls]
        self.assertEqual(len(set(units_used)), 4, f"Expected 4 distinct sequential build units, got: {units_used}")
        for seq_idx, uname in enumerate(units_used, 1):
            self.assertRegex(uname, rf"^af-metube-build-\d+-{seq_idx}\.service$")

        # 3d. R4-9 + R5-10: If systemd-run fails to START (sr_rc < 128), persist sticky unavailable flag
        #     so remaining build steps use runuser without retrying systemd-run or warning repeatedly!
        self.reset_logs()
        (self.root / "var/log/aetherflow/install-metube.log").unlink(missing_ok=True)
        r_fb = self.run_script(
            "reinstall",
            {"AF_TARGET_VERSION": "2026.12.14", "AF_APP_PORT": "18408", "AF_FAIL_STAGE": "systemd-run-start"},
        )
        self.assertEqual(r_fb.returncode, 0, r_fb.stdout + r_fb.stderr)
        sr_fb_calls = self._read_jsonl("systemd-run-invocations.jsonl")
        self.assertEqual(len(sr_fb_calls), 1)
        self.assertEqual(len(self.runuser_invocations()), 4)
        install_log = (self.root / "var/log/aetherflow/install-metube.log").read_text(encoding="utf-8", errors="replace")
        warn_units = re.findall(
            r"\[[0-9-]+ [0-9:]+\] \[WARN\] systemd-run failed to start transient build unit (af-metube-build-\S+)",
            install_log,
        )
        self.assertEqual(warn_units, [sr_fb_calls[0]["unit"]], install_log)

        # 3e. R4-9: If systemd-run STARTS the unit and the inner build fails (pnpm), do NOT fall back to runuser!
        self.reset_logs()
        (self.root / "var/log/aetherflow/install-metube.log").unlink(missing_ok=True)
        r_inner_fail = self.run_script(
            "reinstall",
            {"AF_TARGET_VERSION": "2026.12.14", "AF_APP_PORT": "18408", "AF_FAIL_STAGE": "pnpm"},
        )
        self.assertNotEqual(r_inner_fail.returncode, 0)
        self.assertEqual(len(self._read_jsonl("systemd-run-invocations.jsonl")), 1)
        self.assertEqual(len(self.runuser_invocations()), 0)
        # Lead r7 audit: the root-side reader must forward the unit's build output to the install log.
        inner_log = (self.root / "var/log/aetherflow/install-metube.log").read_text(encoding="utf-8", errors="replace")
        inner_out = r_inner_fail.stdout + r_inner_fail.stderr + inner_log
        self.assertIn("injected pnpm failure", inner_log)
        self.assertIn("MeTube build step in transient unit", inner_out)
        self.assertIn("failed (exit 1)", inner_out)

        # 3f. R5-1: Signal-terminated systemd-run (sr_rc >= 128) before start marker MUST stop unit, abort, and NOT fall back to runuser!
        self.reset_logs()
        r_sig = self.run_script(
            "reinstall",
            {"AF_TARGET_VERSION": "2026.12.14", "AF_APP_PORT": "18408", "AF_FAIL_STAGE": "systemd-run-signal-exit"},
        )
        self.assertNotEqual(r_sig.returncode, 0)
        sr_sig_calls = self._read_jsonl("systemd-run-invocations.jsonl")
        self.assertEqual(len(sr_sig_calls), 1)
        self.assertEqual(len(self.runuser_invocations()), 0)
        self.assertIn(["systemctl", "stop", sr_sig_calls[0]["unit"]], self.commands())
        self.assertIn(["systemctl", "reset-failed", sr_sig_calls[0]["unit"]], self.commands())
        self.assertNotIn("falling back to runuser", r_sig.stdout + r_sig.stderr)

        # 3g. R6-4: A build inside systemd-run that wipes $TMPDIR and exits 1 MUST NOT trigger runuser fallback!
        self.reset_logs()
        (self.root / "var/log/aetherflow/install-metube.log").unlink(missing_ok=True)
        r_wipe = self.run_script(
            "reinstall",
            {"AF_TARGET_VERSION": "2026.12.14", "AF_APP_PORT": "18408", "AF_FAIL_STAGE": "pnpm-wipe-tmpdir-and-fail"},
        )
        self.assertNotEqual(r_wipe.returncode, 0)
        self.assertEqual(len(self._read_jsonl("systemd-run-invocations.jsonl")), 1)
        self.assertEqual(len(self.runuser_invocations()), 0)
        self.assertNotIn("falling back to runuser", r_wipe.stdout + r_wipe.stderr)
        wipe_log = (self.root / "var/log/aetherflow/install-metube.log").read_text(encoding="utf-8", errors="replace")
        self.assertNotIn("AF_METUBE_UNIT_STARTED_", wipe_log, "Root-side reader must strip the nonce line from output")
        self.assertIn("injected pnpm tmpdir wipe + failure", wipe_log)
        self.assertIn("MeTube build step in transient unit", r_wipe.stdout + r_wipe.stderr + wipe_log)

        # 3h. R6-9: systemd-run exit codes 200-246 report 'systemd unit setup failure (code N)' (not signal), abort, no fallback.
        self.reset_logs()
        r_203 = self.run_script(
            "reinstall",
            {"AF_TARGET_VERSION": "2026.12.14", "AF_APP_PORT": "18408", "AF_FAIL_STAGE": "systemd-run-setup-203"},
        )
        self.assertNotEqual(r_203.returncode, 0)
        sr_203_calls = self._read_jsonl("systemd-run-invocations.jsonl")
        self.assertEqual(len(sr_203_calls), 1)
        self.assertEqual(len(self.runuser_invocations()), 0)
        out_203 = r_203.stdout + r_203.stderr
        self.assertIn("systemd unit setup failure (code 203)", out_203)
        self.assertNotIn("terminated by signal", out_203)
        self.assertNotIn("falling back to runuser", out_203)
        self.assertIn(["systemctl", "stop", sr_203_calls[0]["unit"]], self.commands())
        self.assertIn(["systemctl", "reset-failed", sr_203_calls[0]["unit"]], self.commands())

    def test_pyvenv_relocation_hardening_rejects_symlinks_hardlinks_and_skips_binaries(self):
        # Extract the real PYVENV relocation Python block from installpackage-metube and test item 1b directly.
        installer_src = (ROOT / "packages/package/install/installpackage-metube").read_text(encoding="utf-8")
        m_py = re.search(r"<<'PYVENV'\n(.*?)\nPYVENV\n", installer_src, re.DOTALL)
        self.assertIsNotNone(m_py)
        pyvenv_code = m_py.group(1)

        def run_pyvenv(old_base: Path, new_base: str) -> subprocess.CompletedProcess:
            return subprocess.run(
                [REAL_PYTHON3, "-I", "-", str(old_base), new_base],
                input=pyvenv_code,
                text=True,
                capture_output=True,
                timeout=30,
            )

        decoy = self.root / "pyvenv-decoy"
        decoy.mkdir()
        decoy_file = decoy / "secret.txt"
        decoy_file.write_text("#!/old/base/venv/bin/python3\nsecret\n", encoding="utf-8")

        # Case A: symlinked venv rejected.
        b1 = self.root / "pyvenv-case-sym-venv"
        b1.mkdir()
        (b1 / "venv").symlink_to(decoy)
        self.assertNotEqual(run_pyvenv(b1, "/opt/metube").returncode, 0)

        # Case B: symlinked venv/bin rejected.
        b2 = self.root / "pyvenv-case-sym-bin"
        (b2 / "venv").mkdir(parents=True)
        (b2 / "venv/bin").symlink_to(decoy)
        self.assertNotEqual(run_pyvenv(b2, "/opt/metube").returncode, 0)

        # Case C: symlinked pyvenv.cfg rejected.
        b3 = self.root / "pyvenv-case-sym-cfg"
        (b3 / "venv/bin").mkdir(parents=True)
        (b3 / "venv/pyvenv.cfg").symlink_to(decoy_file)
        self.assertNotEqual(run_pyvenv(b3, "/opt/metube").returncode, 0)

        # Case D: hardlinked entry in venv/bin (st_nlink == 2) rejected and decoy untouched.
        b4 = self.root / "pyvenv-case-hardlink"
        (b4 / "venv/bin").mkdir(parents=True)
        os.link(decoy_file, b4 / "venv/bin/hl-script")
        self.assertNotEqual(run_pyvenv(b4, "/opt/metube").returncode, 0)
        self.assertEqual(decoy_file.read_text(encoding="utf-8"), "#!/old/base/venv/bin/python3\nsecret\n")

        # Case E: valid venv — atomic rewrite (new inode), mode preserved (no go+w), ELF binary untouched, symlink relinked.
        b5 = self.root / "pyvenv-case-valid"
        (b5 / "venv/bin").mkdir(parents=True)
        cfg = b5 / "venv/pyvenv.cfg"
        cfg.write_text(f"home = {b5}/python/bin\n", encoding="utf-8")
        cfg.chmod(0o644)
        cfg_ino_before = cfg.stat().st_ino

        script = b5 / "venv/bin/yt-dlp"
        script.write_text(f"#!{b5}/venv/bin/python3\nbody = '{b5}'\n", encoding="utf-8")
        script.chmod(0o755)
        script_ino_before = script.stat().st_ino

        activate = b5 / "venv/bin/activate"
        activate.write_text(f'VIRTUAL_ENV="{b5}/venv"\n', encoding="utf-8")
        activate.chmod(0o644)
        act_ino_before = activate.stat().st_ino

        deno = b5 / "venv/bin/deno"
        deno_payload = b"\x7fELF\x02\x01\x01\x00" + f"keep-binary:{b5}".encode("utf-8")
        deno.write_bytes(deno_payload)
        deno.chmod(0o755)
        deno_ino_before = deno.stat().st_ino

        py_link = b5 / "venv/bin/python3"
        py_link.symlink_to(f"{b5}/python/bin/python3")

        res_ok = run_pyvenv(b5, "/opt/metube")
        self.assertEqual(res_ok.returncode, 0, res_ok.stdout + res_ok.stderr)
        self.assertEqual(cfg.read_text(encoding="utf-8"), "home = /opt/metube/python/bin\n")
        self.assertNotEqual(cfg.stat().st_ino, cfg_ino_before)
        self.assertEqual(stat.S_IMODE(cfg.stat().st_mode), 0o644)
        self.assertEqual(script.read_text(encoding="utf-8"), f"#!/opt/metube/venv/bin/python3\nbody = '{b5}'\n")
        self.assertNotEqual(script.stat().st_ino, script_ino_before)
        self.assertEqual(stat.S_IMODE(script.stat().st_mode), 0o755)
        self.assertEqual(activate.read_text(encoding="utf-8"), 'VIRTUAL_ENV="/opt/metube/venv"\n')
        self.assertNotEqual(activate.stat().st_ino, act_ino_before)
        # ELF binary skipped after first 2 bytes: identical bytes AND identical inode!
        self.assertEqual(deno.read_bytes(), deno_payload)
        self.assertEqual(deno.stat().st_ino, deno_ino_before)
        self.assertEqual(os.readlink(py_link), "/opt/metube/python/bin/python3")
        self.assertFalse(list((b5 / "venv").rglob(".af-reloc-*")))

    def test_python_standalone_tag_and_asset_name_validation(self):
        # 1. Invalid AF_PYTHON_STANDALONE_TAG values fail BEFORE apt-get runs.
        for bad_tag in ("../evil", "2026/12/15", "2026..15", "2026 12", "2026?foo=bar", "tag#frag"):
            with self.subTest(bad_tag=bad_tag):
                self.reset_logs()
                res = self.run_script("install", {"AF_APP_PORT": "18408", "AF_PYTHON_STANDALONE_TAG": bad_tag})
                self.assertNotEqual(res.returncode, 0)
                self.assertFalse(any(c[0] in ("apt-get", "git", "curl") for c in self.commands()))

        # 2. Malicious PBS asset names containing '/' or '..' are rejected before download.
        orig_pbs_json = (self.root / "pbs-release.json").read_text(encoding="utf-8")
        bad_assets = [
            {
                "name": f"cpython-3.13.18+../../escape-{self.pbs_arch}-install_only_stripped.tar.gz",
                "browser_download_url": "https://github.com/astral-sh/python-build-standalone/releases/download/20261215/evil.tar.gz",
                "digest": f"sha256:{self.pbs_sha256}",
            },
            {
                "name": f"cpython-3.13.18+2026/evil-{self.pbs_arch}-install_only.tar.gz",
                "browser_download_url": "https://github.com/astral-sh/python-build-standalone/releases/download/20261215/evil2.tar.gz",
                "digest": f"sha256:{self.pbs_sha256}",
            },
        ]
        (self.root / "pbs-release.json").write_text(json.dumps({"tag_name": "20261215", "assets": bad_assets}), encoding="utf-8")
        self.reset_logs()
        r_bad_asset = self.run_script("install", {"AF_APP_PORT": "18408", "AF_MOCK_HOST_PY_VER": "3.11"})
        self.assertNotEqual(r_bad_asset.returncode, 0)
        self.assertFalse(any(c[0] == "curl" and any("releases/download/" in a for a in c) for c in self.commands()))
        (self.root / "pbs-release.json").write_text(orig_pbs_json, encoding="utf-8")

        # 3. Valid AF_PYTHON_STANDALONE_TAG hits /releases/tags/<tag> and succeeds.
        self.reset_logs()
        r_tag = self.run_script(
            "install",
            {"AF_APP_PORT": "18408", "AF_MOCK_HOST_PY_VER": "3.11", "AF_PYTHON_STANDALONE_TAG": "20261215"},
        )
        self.assertEqual(r_tag.returncode, 0, r_tag.stdout + r_tag.stderr)
        self.assertTrue(
            any(c[0] == "curl" and any(a.endswith("/releases/tags/20261215") for a in c) for c in self.commands())
        )

    def test_state_dir_overlap_and_forbidden_paths_rejected_before_mutation(self):
        env_dir = self.root / "etc/metube"
        env_dir.mkdir(parents=True, exist_ok=True)
        env_file = env_dir / "metube.env"
        dl = str(self.root / "custom/media/downloads")
        audio = str(self.root / "custom/media/audio")
        tmpd = str(self.root / "custom/media/temp")

        cases = [
            ("equal-download", dl, dl, audio, tmpd),
            ("parent-of-download", str(self.root / "custom/media"), dl, audio, tmpd),
            ("inside-download", f"{dl}/.metube", dl, audio, tmpd),
            ("equal-audio", audio, dl, audio, tmpd),
            ("parent-of-temp", str(self.root / "custom/media"), dl, audio, tmpd),
            ("inside-temp", f"{tmpd}/state", dl, audio, tmpd),
            ("broad-data", str(self.root / "data"), dl, audio, tmpd),
            ("broad-var-www", str(self.root / "var/www"), dl, audio, tmpd),
            ("ephemeral-tmp", str(self.root / "tmp/metube-state"), dl, audio, tmpd),
            ("ephemeral-var-tmp", str(self.root / "var/tmp/metube-state"), dl, audio, tmpd),
            ("cache-var-cache", str(self.root / "var/cache/metube-state"), dl, audio, tmpd),
            ("media-root-mnt", str(self.root / "mnt"), dl, audio, tmpd),
            ("media-root-media", str(self.root / "media"), dl, audio, tmpd),
            ("media-root-srv", str(self.root / "srv"), dl, audio, tmpd),
            ("media-root-downloads", str(self.root / "downloads"), dl, audio, tmpd),
            ("media-unionfs", str(self.root / "mnt/unionfs"), dl, audio, tmpd),
            ("media-direct-child-mnt", str(self.root / "mnt/disk1"), dl, audio, tmpd),
            ("media-direct-child-media", str(self.root / "media/usb0"), dl, audio, tmpd),
            ("media-direct-child-srv", str(self.root / "srv/pool0"), dl, audio, tmpd),
            ("media-direct-child-downloads", str(self.root / "downloads/sub"), dl, audio, tmpd),
            # normpath keeps a leading "//", which must not skip the single-slash refusals.
            ("double-slash-etc", "/" + str(self.root / "etc/metube-state"), dl, audio, tmpd),
        ]
        for label, sdir, ddir, adir, tdir in cases:
            with self.subTest(case=label):
                env_file.write_text(
                    f"STATE_DIR={sdir}\nDOWNLOAD_DIR={ddir}\nAUDIO_DOWNLOAD_DIR={adir}\nTEMP_DIR={tdir}\n",
                    encoding="utf-8",
                )
                self.reset_logs()
                res = self.run_script("install", {"AF_APP_PORT": "18408"})
                self.assertNotEqual(res.returncode, 0, f"Expected STATE_DIR rejection for {label}")
                # R4-14: Error message must print the requested STATE_DIR (never empty parentheses "()").
                out = res.stdout + res.stderr
                self.assertIn(sdir, out, f"Expected requested STATE_DIR {sdir} in error output: {out}")
                self.assertNotIn("STATE_DIR ()", out)
                self.assertFalse(any(c[0] in ("apt-get", "git", "systemctl") for c in self.commands()))

        # R4-3: A path that is itself a mount point MUST be rejected before mutation.
        mounted_state = self.root / "custom/mounted-state"
        mounted_state.mkdir(parents=True, exist_ok=True)
        env_file.write_text(
            f"STATE_DIR={mounted_state}\nDOWNLOAD_DIR={dl}\nAUDIO_DOWNLOAD_DIR={audio}\nTEMP_DIR={tmpd}\n",
            encoding="utf-8",
        )
        self.reset_logs()
        r_mp = self.run_script("install", {"AF_APP_PORT": "18408", "AF_MOCK_MOUNTPOINTS": str(mounted_state)})
        self.assertNotEqual(r_mp.returncode, 0)
        self.assertIn(str(mounted_state), r_mp.stdout + r_mp.stderr)
        self.assertFalse(any(c[0] in ("apt-get", "git", "systemctl") for c in self.commands()))

    def test_ready_attempts_early_validation_and_wildcard_bind_readiness_urls(self):
        # 1. Invalid AF_METUBE_READY_ATTEMPTS fails BEFORE apt-get.
        for bad_attempts in ("0", "-3", "abc", "1;id"):
            with self.subTest(bad_attempts=bad_attempts):
                self.reset_logs()
                res = self.run_script("install", {"AF_APP_PORT": "18408", "AF_METUBE_READY_ATTEMPTS": bad_attempts})
                self.assertNotEqual(res.returncode, 0)
                self.assertFalse(any(c[0] in ("apt-get", "git", "systemctl") for c in self.commands()))

        # 2. Wildcard IPv4 bind 0.0.0.0 probes http://127.0.0.1:<port>/ (never 0.0.0.0) and emits non-loopback warning.
        self.reset_logs()
        r_v4 = self.run_script("install", {"AF_APP_PORT": "18414", "AF_BIND_ADDRESS": "0.0.0.0"})
        self.assertEqual(r_v4.returncode, 0, r_v4.stdout + r_v4.stderr)
        self.assertIn("HOST=0.0.0.0\n", (self.root / "etc/metube/metube.env").read_text(encoding="utf-8"))
        self.assertIn("non-loopback HOST=0.0.0.0", r_v4.stdout + r_v4.stderr)
        ready_curls_v4 = [c for c in self.commands() if c[0] == "curl" and any(":18414/" in a for a in c)]
        self.assertTrue(any("http://127.0.0.1:18414/" in c for c in ready_curls_v4), f"Unexpected readiness curls: {ready_curls_v4}")
        self.assertFalse(any("0.0.0.0" in " ".join(c) for c in ready_curls_v4))

        # 2b. R5-10: Update keeping non-loopback HOST=0.0.0.0 from metube.env warns that it bypasses the gateway.
        self.reset_logs()
        r_kept_v4 = self.run_script("reinstall", {"AF_APP_PORT": "18414"})
        self.assertEqual(r_kept_v4.returncode, 0, r_kept_v4.stdout + r_kept_v4.stderr)
        self.assertIn("Keeping non-loopback HOST=0.0.0.0", r_kept_v4.stdout + r_kept_v4.stderr)
        self.assertIn("bypasses the AetherFlow gateway", r_kept_v4.stdout + r_kept_v4.stderr.replace("bypass ", "bypasses "))

        # 3. Wildcard IPv6 bind :: probes http://[::1]:<port>/ (never [::]).
        self.reset_logs()
        r_v6 = self.run_script("reinstall", {"AF_APP_PORT": "18415", "AF_BIND_ADDRESS": "::"})
        self.assertEqual(r_v6.returncode, 0, r_v6.stdout + r_v6.stderr)
        self.assertIn("HOST=::\n", (self.root / "etc/metube/metube.env").read_text(encoding="utf-8"))
        ready_curls_v6 = [c for c in self.commands() if c[0] == "curl" and any(":18415/" in a for a in c)]
        self.assertTrue(any("http://[::1]:18415/" in c for c in ready_curls_v6), f"Unexpected readiness curls: {ready_curls_v6}")
        self.assertFalse(any("[::]:" in " ".join(c) for c in ready_curls_v6))

    def test_remover_purges_stale_builds_and_safely_handles_custom_state_dir_and_logfile(self):
        # Item 10: custom LOGFILE honored by both installer and remover.
        custom_install_log = self.root / "var/log/aetherflow/custom-install-metube.log"
        custom_remove_log = self.root / "var/log/aetherflow/custom-remove-metube.log"
        r_inst = self.run_script("install", {"AF_APP_PORT": "18408", "LOGFILE": str(custom_install_log)})
        self.assertEqual(r_inst.returncode, 0, r_inst.stdout + r_inst.stderr)
        self.assertTrue(custom_install_log.is_file())

        # Item 12: stale /opt/.metube-build.* dir purged on uninstall; symlinked build entry NOT followed.
        stale_dir = self.root / "opt/.metube-build.stale1"
        stale_dir.mkdir(parents=True)
        (stale_dir / "leftover").write_text("stale\n", encoding="utf-8")
        decoy_target = self.root / "custom/keep-decoy-target"
        decoy_target.mkdir(parents=True)
        (decoy_target / "precious").write_text("keep\n", encoding="utf-8")
        sym_build = self.root / "opt/.metube-build.sym1"
        sym_build.symlink_to(decoy_target)

        r_ret = self.run_script("remove", {"DELETE_DATA": "false", "LOGFILE": str(custom_remove_log)})
        self.assertEqual(r_ret.returncode, 0, r_ret.stdout + r_ret.stderr)
        self.assertTrue(custom_remove_log.is_file())
        self.assertFalse(stale_dir.exists())
        self.assertTrue((decoy_target / "precious").is_file())
        sym_build.unlink(missing_ok=True)

        # Case 1 (DELETE_DATA=true): unmanaged operator custom STATE_DIR in metube.env is NOT deleted.
        unmanaged_state = self.root / "custom/operator-state"
        unmanaged_state.mkdir(parents=True, exist_ok=True)
        (unmanaged_state / "queue.json").write_text("{}\n", encoding="utf-8")
        env_file = self.root / "etc/metube/metube.env"
        env_txt = env_file.read_text(encoding="utf-8")
        env_file.write_text(
            re.sub(r"(?m)^STATE_DIR=.*$", f"STATE_DIR={unmanaged_state}", env_txt),
            encoding="utf-8",
        )
        r_unm = self.run_script("remove", {"DELETE_DATA": "true"})
        self.assertEqual(r_unm.returncode, 0, r_unm.stdout + r_unm.stderr)
        self.assertTrue((unmanaged_state / "queue.json").is_file())
        self.assertIn("not AetherFlow-managed", r_unm.stdout + r_unm.stderr)

        # Case 2 (DELETE_DATA=true): AetherFlow-recorded managed custom STATE_DIR matching metube.env IS purged.
        managed_state = self.root / "custom/af-managed-state"
        managed_state.mkdir(parents=True, exist_ok=True)
        (managed_state / "queue.json").write_text("{}\n", encoding="utf-8")
        (self.root / "etc/metube").mkdir(parents=True, exist_ok=True)
        (self.root / "etc/metube/metube.env").write_text(f"STATE_DIR={managed_state}\n", encoding="utf-8")
        (self.root / "etc/metube/.af-managed-state-dir").write_text(f"{managed_state}\n", encoding="utf-8")
        r_mng = self.run_script("remove", {"DELETE_DATA": "true"})
        self.assertEqual(r_mng.returncode, 0, r_mng.stdout + r_mng.stderr)
        self.assertFalse(managed_state.exists())

        # Case 2b (R5-7): Remover MUST refuse to purge receipt path that differs from metube.env's STATE_DIR (or when metube.env is missing).
        stale_managed = self.root / "custom/af-stale-managed-state"
        other_state = self.root / "custom/other-state"
        for mismatch_label, env_content in (
            ("different-custom-state", f"STATE_DIR={other_state}\n"),
            ("default-state-unset", "PORT=18408\n"),
            ("missing-metube-env", None),
        ):
            with self.subTest(receipt_mismatch=mismatch_label):
                stale_managed.mkdir(parents=True, exist_ok=True)
                (stale_managed / "queue.json").write_text('{"keep":1}\n', encoding="utf-8")
                (self.root / "etc/metube").mkdir(parents=True, exist_ok=True)
                env_p = self.root / "etc/metube/metube.env"
                if env_content is None:
                    env_p.unlink(missing_ok=True)
                else:
                    env_p.write_text(env_content, encoding="utf-8")
                (self.root / "etc/metube/.af-managed-state-dir").write_text(f"{stale_managed}\n", encoding="utf-8")
                r_mis = self.run_script("remove", {"DELETE_DATA": "true"})
                self.assertEqual(r_mis.returncode, 0, r_mis.stdout + r_mis.stderr)
                self.assertTrue((stale_managed / "queue.json").is_file(), f"Remover purged mismatched receipt ({mismatch_label})!")
                self.assertIn("does not match STATE_DIR", r_mis.stdout + r_mis.stderr)

        # Case 2c (R5-8): Remover fails closed on "//" in overlap_dirs (DOWNLOAD_DIR) and in receipt path ("//etc/...").
        double_slash_dl = "/" + str(stale_managed)
        (self.root / "etc/metube").mkdir(parents=True, exist_ok=True)
        (self.root / "etc/metube/metube.env").write_text(
            f"STATE_DIR={stale_managed}\nDOWNLOAD_DIR={double_slash_dl}\n",
            encoding="utf-8",
        )
        (self.root / "etc/metube/.af-managed-state-dir").write_text(f"{stale_managed}\n", encoding="utf-8")
        r_ds_dl = self.run_script("remove", {"DELETE_DATA": "true"})
        self.assertEqual(r_ds_dl.returncode, 0, r_ds_dl.stdout + r_ds_dl.stderr)
        self.assertTrue((stale_managed / "queue.json").is_file(), "Remover bypassed overlap check via leading '//' DOWNLOAD_DIR!")
        self.assertIn("Refusing to purge unsafe or symlinked", r_ds_dl.stdout + r_ds_dl.stderr)

        for ds_receipt in ("//etc/metube-state", "/" + str(self.root / "etc/metube-state")):
            with self.subTest(ds_receipt=ds_receipt):
                (self.root / "etc/metube").mkdir(parents=True, exist_ok=True)
                (self.root / "etc/metube/metube.env").write_text(f"STATE_DIR={ds_receipt}\n", encoding="utf-8")
                (self.root / "etc/metube/.af-managed-state-dir").write_text(f"{ds_receipt}\n", encoding="utf-8")
                r_ds_rec = self.run_script("remove", {"DELETE_DATA": "true"})
                self.assertEqual(r_ds_rec.returncode, 0, r_ds_rec.stdout + r_ds_rec.stderr)
                self.assertIn("Refusing to purge unsafe or symlinked", r_ds_rec.stdout + r_ds_rec.stderr)

        # Case 3 (DELETE_DATA=true): unsafe, symlinked, media-root, or mount-point path in .af-managed-state-dir is REFUSED.
        sym_state = self.root / "custom/sym-managed-state"
        sym_state.symlink_to(decoy_target)
        (self.root / "etc/metube").mkdir(parents=True, exist_ok=True)
        (self.root / "etc/metube/.af-managed-state-dir").write_text(f"{sym_state}\n", encoding="utf-8")
        r_uns = self.run_script("remove", {"DELETE_DATA": "true"})
        self.assertEqual(r_uns.returncode, 0, r_uns.stdout + r_uns.stderr)
        self.assertTrue((decoy_target / "precious").is_file())
        self.assertIn("Refusing to purge unsafe or symlinked", r_uns.stdout + r_uns.stderr)

        for label, bad_dir in (
            ("mnt-unionfs", self.root / "mnt/unionfs"),
            ("mnt-direct-child", self.root / "mnt/disk1"),
            ("media-direct-child", self.root / "media/usb0"),
            ("srv-direct-child", self.root / "srv/pool0"),
            ("downloads-direct-child", self.root / "downloads/sub"),
        ):
            with self.subTest(remover_reject=label):
                bad_dir.mkdir(parents=True, exist_ok=True)
                marker = bad_dir / "keep-media.txt"
                marker.write_text("keep\n", encoding="utf-8")
                (self.root / "etc/metube").mkdir(parents=True, exist_ok=True)
                (self.root / "etc/metube/.af-managed-state-dir").write_text(f"{bad_dir}\n", encoding="utf-8")
                r_bad = self.run_script("remove", {"DELETE_DATA": "true"})
                self.assertEqual(r_bad.returncode, 0, r_bad.stdout + r_bad.stderr)
                self.assertTrue(marker.is_file(), f"Remover deleted protected path {bad_dir}!")
                self.assertIn("Refusing to purge unsafe or symlinked", r_bad.stdout + r_bad.stderr)

        mounted_managed = self.root / "custom/mounted-managed-state"
        mounted_managed.mkdir(parents=True, exist_ok=True)
        (mounted_managed / "keep.txt").write_text("keep\n", encoding="utf-8")
        (self.root / "etc/metube").mkdir(parents=True, exist_ok=True)
        (self.root / "etc/metube/metube.env").write_text(f"STATE_DIR={mounted_managed}\n", encoding="utf-8")
        (self.root / "etc/metube/.af-managed-state-dir").write_text(f"{mounted_managed}\n", encoding="utf-8")
        r_mp_rem = self.run_script("remove", {"DELETE_DATA": "true", "AF_MOCK_MOUNTPOINTS": str(mounted_managed)})
        self.assertEqual(r_mp_rem.returncode, 0, r_mp_rem.stdout + r_mp_rem.stderr)
        self.assertTrue((mounted_managed / "keep.txt").is_file())
        self.assertIn("Refusing to purge mount-point", r_mp_rem.stdout + r_mp_rem.stderr)

    def test_stale_build_units_and_dirs_cleaned_on_start_and_signal_cleanup(self):
        # R4-1/10 + R5-6: Startup sweep AND remover sweep work with /run/systemd/system WITHOUT D-Bus socket!
        (self.root / "run/systemd/system").mkdir(parents=True, exist_ok=True)

        stale_unit = "af-metube-build-99999-1.service"
        (self.root / f"stale_build_unit_{stale_unit}").touch()
        stale_dir = self.root / "opt/.metube-build.stale99"
        stale_dir.mkdir(parents=True, exist_ok=True)
        (stale_dir / "junk").write_text("stale\n", encoding="utf-8")
        decoy_target = self.root / "custom/keep-stale-decoy"
        decoy_target.mkdir(parents=True, exist_ok=True)
        (decoy_target / "precious").write_text("keep\n", encoding="utf-8")
        sym_build = self.root / "opt/.metube-build.sym99"
        sym_build.symlink_to(decoy_target)

        self.reset_logs()
        r_ok = self.run_script("install", {"AF_APP_PORT": "18408"})
        self.assertEqual(r_ok.returncode, 0, r_ok.stdout + r_ok.stderr)
        cmds = self.commands()
        self.assertIn(["systemctl", "stop", stale_unit], cmds)
        self.assertIn(["systemctl", "reset-failed", stale_unit], cmds)
        self.assertFalse(stale_dir.exists())
        self.assertTrue((decoy_target / "precious").is_file())
        sym_build.unlink(missing_ok=True)

        # Remover also sweeps stale af-metube-build-* units without D-Bus socket.
        stale_rem_unit = "af-metube-build-88888-2.service"
        (self.root / f"stale_build_unit_{stale_rem_unit}").touch()
        self.reset_logs()
        r_rem_stale = self.run_script("remove", {"DELETE_DATA": "false"})
        self.assertEqual(r_rem_stale.returncode, 0, r_rem_stale.stdout + r_rem_stale.stderr)
        cmds_rem = self.commands()
        self.assertIn(["systemctl", "stop", stale_rem_unit], cmds_rem)
        self.assertIn(["systemctl", "reset-failed", stale_rem_unit], cmds_rem)

        # Re-add D-Bus socket for real systemd-run SIGTERM test.
        dbus_sock_path = self.root / "run/dbus/system_bus_socket"
        dbus_sock_path.parent.mkdir(parents=True, exist_ok=True)
        dbus_sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        dbus_sock.bind(str(dbus_sock_path))
        dbus_sock.close()

        # R5-1: SIGTERM to the installer process group while systemd-run is active and active-build-unit
        # exists kills the node_build subshell before inline cleanup can run, so top-level cleanup()
        # itself reads active-build-unit, stops + resets-failed the exact transient unit, purges the
        # staging build dir, and invokes ZERO runuser calls.
        self.reset_logs()
        ready_marker = self.root / "sr-ready-for-sigterm"
        ready_marker.unlink(missing_ok=True)
        src = (ROOT / "packages/package/install/installpackage-metube").read_text(encoding="utf-8")
        rebased = rebase_paths(src, self.root).replace('proc_root="/proc"', f'proc_root="{self.root}/fake-proc"')
        staged = self.root / "run-install-metube-sigterm.sh"
        staged.write_text(rebased, encoding="utf-8")
        staged.chmod(0o755)
        sig_env = {
            **os.environ,
            "PATH": f"{self.root}/mock-bin:/usr/bin:/bin",
            "HOME": str(self.root / "home"),
            "TMPDIR": str(self.root / "tmp"),
            "AF_TEST_ROOT": str(self.root),
            "AF_REAL_GIT": REAL_GIT,
            "AF_REAL_PYTHON3": REAL_PYTHON3,
            "AF_TESTS_DIR": str(ROOT / "tests"),
            "AF_NODE_ARCH": self.node_arch,
            "AF_PBS_ARCH": self.pbs_arch,
            "AF_JOB_SCRATCH_ROOT": str(self.root / "var/tmp/aetherflow-scratch"),
            "AF_PACKAGE_ACTION": "install",
            "AF_LIFECYCLE_ACTION": "install",
            "AF_APP_PORT": "18408",
            "AF_METUBE_READY_ATTEMPTS": "2",
            "AF_FAIL_STAGE": "systemd-run-wait-sigterm",
            "GIT_CONFIG_COUNT": "1",
            "GIT_CONFIG_KEY_0": f"url.file://{self.repo_bare}.insteadOf",
            "GIT_CONFIG_VALUE_0": "https://github.com/alexta69/metube.git",
        }
        for drop_k in ("AF_FIXTURE_ROOT", "TEST_ROOT", "AF_TARGET_VERSION", "AF_BIND_ADDRESS", "LOGFILE"):
            sig_env.pop(drop_k, None)

        proc = subprocess.Popen(
            ["/bin/bash", str(staged)],
            env=sig_env,
            stdin=subprocess.DEVNULL,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
            start_new_session=True,
        )
        try:
            deadline = time.monotonic() + 30.0
            while not ready_marker.exists():
                if proc.poll() is not None:
                    out, err = proc.communicate(timeout=5)
                    self.fail(f"Installer exited before systemd-run started: rc={proc.returncode}\n{out}\n{err}")
                if time.monotonic() > deadline:
                    os.killpg(proc.pid, signal.SIGKILL)
                    self.fail("Timed out waiting for mock systemd-run to start")
                time.sleep(0.05)

            term_unit = ready_marker.read_text(encoding="utf-8").strip()
            active_unit_files = list((self.root / "var/tmp/aetherflow-scratch").glob("metube.*/active-build-unit"))
            self.assertEqual(len(active_unit_files), 1, f"Expected active-build-unit on disk before SIGTERM: {active_unit_files}")
            self.assertEqual(active_unit_files[0].read_text(encoding="utf-8").strip(), term_unit)

            os.killpg(proc.pid, signal.SIGTERM)
            out, err = proc.communicate(timeout=30)
        finally:
            if proc.poll() is None:
                os.killpg(proc.pid, signal.SIGKILL)
                proc.wait(timeout=5)

        self.assertEqual(proc.returncode, 143, f"Expected exit 143 on SIGTERM, got {proc.returncode}:\n{out}\n{err}")
        self.assertEqual(len(self.runuser_invocations()), 0, "SIGTERM during systemd-run must never fall back to runuser")
        cmds_term = self.commands()
        self.assertIn(["systemctl", "stop", term_unit], cmds_term)
        self.assertIn(["systemctl", "reset-failed", term_unit], cmds_term)
        self.assertFalse(list((self.root / "opt").glob(".metube-build.*")))

    def test_update_preserves_existing_media_dir_modes_and_host_and_ipv6_brackets(self):
        # R4-2 + R4-5 + R4-15:
        # 1. Bracketed IPv6 [::1] is accepted, stripped in metube.env, and probed via http://[::1]:<port>/.
        r1 = self.run_script("install", {"AF_TARGET_VERSION": "2026.12.11", "AF_APP_PORT": "18416", "AF_BIND_ADDRESS": "[::1]"})
        self.assertEqual(r1.returncode, 0, r1.stdout + r1.stderr)
        env_file = self.root / "etc/metube/metube.env"
        self.assertIn("HOST=::1\n", env_file.read_text(encoding="utf-8"))
        ready_curls_1 = [c for c in self.commands() if c[0] == "curl" and any(":18416/" in a for a in c)]
        self.assertTrue(any("http://[::1]:18416/" in c for c in ready_curls_1))

        # Verify initial default directory modes (0750 for downloads/temp, 0700 for .metube).
        dl_dir = self.root / "var/lib/metube/downloads"
        tmp_dir = self.root / "var/lib/metube/temp"
        st_dir = self.root / "var/lib/metube/.metube"
        self.assertEqual(stat.S_IMODE(dl_dir.stat().st_mode), 0o750)
        self.assertEqual(stat.S_IMODE(tmp_dir.stat().st_mode), 0o750)
        self.assertEqual(stat.S_IMODE(st_dir.stat().st_mode), 0o700)

        # Operator customizes downloads and temp modes for shared media (e.g. 0775).
        dl_dir.chmod(0o775)
        tmp_dir.chmod(0o775)

        # 2. Update WITHOUT AF_BIND_ADDRESS preserves BOTH existing HOST=::1 AND existing 0775 modes on downloads/temp!
        self.reset_logs()
        r2 = self.run_script("update", {"AF_TARGET_VERSION": "2026.12.14"})
        self.assertEqual(r2.returncode, 0, r2.stdout + r2.stderr)
        self.assertIn("HOST=::1\n", env_file.read_text(encoding="utf-8"))
        self.assertEqual(stat.S_IMODE(dl_dir.stat().st_mode), 0o775)
        self.assertEqual(stat.S_IMODE(tmp_dir.stat().st_mode), 0o775)
        install_cmds = [c for c in self.commands() if c[0] == "install"]
        self.assertFalse(any(str(dl_dir) in c or str(tmp_dir) in c for c in install_cmds))

        # 3. [::] and 0::0 map to readiness host ::1; bracketed IPv4 [127.0.0.1] and malformed [::1 are rejected.
        for bind_in, expected_host in (("[::]", "::"), ("0::0", "0::0")):
            with self.subTest(bind_in=bind_in):
                self.reset_logs()
                r_v6 = self.run_script("reinstall", {"AF_TARGET_VERSION": "2026.12.14", "AF_APP_PORT": "18417", "AF_BIND_ADDRESS": bind_in})
                self.assertEqual(r_v6.returncode, 0, r_v6.stdout + r_v6.stderr)
                self.assertIn(f"HOST={expected_host}\n", env_file.read_text(encoding="utf-8"))
                ready_curls = [c for c in self.commands() if c[0] == "curl" and any(":18417/" in a for a in c)]
                self.assertTrue(any("http://[::1]:18417/" in c for c in ready_curls), f"Unexpected curls: {ready_curls}")

        for bad_bind in ("[127.0.0.1]", "[::1", "::1]", "[localhost]"):
            with self.subTest(bad_bind=bad_bind):
                self.reset_logs()
                r_bad = self.run_script("reinstall", {"AF_BIND_ADDRESS": bad_bind})
                self.assertNotEqual(r_bad.returncode, 0)
                self.assertFalse(any(c[0] in ("apt-get", "git", "systemctl") for c in self.commands()))

    def test_hardlink_in_build_tree_rejected_before_chown_and_activation(self):
        # R4-6: Hardlinked file in metube-written build tree fails closed BEFORE chown root:root and stop!
        r_base = self.run_script("install", {"AF_TARGET_VERSION": "2026.12.11", "AF_APP_PORT": "18408"})
        self.assertEqual(r_base.returncode, 0, r_base.stdout + r_base.stderr)

        self.reset_logs()
        r_hl = self.run_script("update", {"AF_TARGET_VERSION": "2026.12.14", "AF_FAIL_STAGE": "build-hardlink"})
        self.assertNotEqual(r_hl.returncode, 0)
        self.assertIn("hardlinked file", r_hl.stdout + r_hl.stderr)
        cmds = self.commands()
        self.assertFalse(any(c[0] == "chown" and "root:root" in c and any(".metube-build." in a for a in c) for c in cmds))
        self.assertFalse(any(c[0] == "systemctl" and len(c) > 1 and c[1] == "stop" for c in cmds))
        self.assertEqual((self.root / "opt/metube/.af-version").read_text(encoding="utf-8").strip(), "2026.12.11")

    def test_managed_custom_state_dir_receipt_written_only_when_installer_creates_it(self):
        # R4-7: Case A — installer creates a non-existent custom STATE_DIR and writes 0600 receipt; DELETE_DATA=true purges it.
        created_state = self.root / "custom/af-created-state"
        self.assertFalse(created_state.exists())
        (self.root / "etc/metube").mkdir(parents=True, exist_ok=True)
        (self.root / "etc/metube/metube.env").write_text(f"STATE_DIR={created_state}\n", encoding="utf-8")

        r_create = self.run_script("install", {"AF_APP_PORT": "18408"})
        self.assertEqual(r_create.returncode, 0, r_create.stdout + r_create.stderr)
        self.assertTrue(created_state.is_dir())
        self.assertEqual(stat.S_IMODE(created_state.stat().st_mode), 0o700)
        receipt = self.root / "etc/metube/.af-managed-state-dir"
        self.assertTrue(receipt.is_file())
        self.assertEqual(stat.S_IMODE(receipt.stat().st_mode), 0o600)
        self.assertEqual(receipt.read_text(encoding="utf-8").strip(), str(created_state))

        r_purge_a = self.run_script("remove", {"DELETE_DATA": "true"})
        self.assertEqual(r_purge_a.returncode, 0, r_purge_a.stdout + r_purge_a.stderr)
        self.assertFalse(created_state.exists())
        self.assertFalse(receipt.exists())

        # R4-7: Case B — pre-existing operator custom STATE_DIR is NOT recorded in receipt and NOT purged on DELETE_DATA=true.
        preexisting_state = self.root / "custom/operator-preexisting-state"
        preexisting_state.mkdir(parents=True, exist_ok=True)
        (preexisting_state / "queue.json").write_text('{"keep":true}\n', encoding="utf-8")
        (self.root / "etc/metube").mkdir(parents=True, exist_ok=True)
        (self.root / "etc/metube/metube.env").write_text(f"STATE_DIR={preexisting_state}\n", encoding="utf-8")

        r_exist = self.run_script("install", {"AF_APP_PORT": "18408"})
        self.assertEqual(r_exist.returncode, 0, r_exist.stdout + r_exist.stderr)
        self.assertFalse((self.root / "etc/metube/.af-managed-state-dir").exists())

        r_purge_b = self.run_script("remove", {"DELETE_DATA": "true"})
        self.assertEqual(r_purge_b.returncode, 0, r_purge_b.stdout + r_purge_b.stderr)
        self.assertTrue((preexisting_state / "queue.json").is_file())
        self.assertIn("not AetherFlow-managed", r_purge_b.stdout + r_purge_b.stderr)

    def test_archive_pending_unlinked_before_backup_removal_on_success(self):
        # R4-4/15: Installer unlinks .af-archive-pending BEFORE rm -rf "$BACKUP_DIR" right after write_lock.
        installer_src = (ROOT / "packages/package/install/installpackage-metube").read_text(encoding="utf-8")
        m = re.search(
            r'write_lock "\$PACKAGE_NAME" 9>&-\nSUCCESS=1\nrm -f -- "\$\{BACKUP_DIR\}/\.af-archive-pending"\nrm -rf -- "\$BACKUP_DIR"',
            installer_src,
        )
        self.assertIsNotNone(m, "Expected .af-archive-pending unlink immediately before rm -rf $BACKUP_DIR after write_lock")

    def test_remover_mountpoint_var_lib_metube_cleans_own_subdirs_and_continues(self):
        # R5-3: When canonical /var/lib/metube is a mount point, DELETE_DATA=true warns, removes only
        # MeTube's own subdirs (.metube, downloads, temp) with --one-file-system, and continues cleanup
        # through /etc/metube, user removal, and package lock removal.
        r1 = self.run_script("install", {"AF_APP_PORT": "18408"})
        self.assertEqual(r1.returncode, 0, r1.stdout + r1.stderr)

        data_dir = self.root / "var/lib/metube"
        (data_dir / ".metube/history.json").write_text('{"a":1}\n', encoding="utf-8")
        (data_dir / "downloads/video.mp4").write_text("vid\n", encoding="utf-8")
        (data_dir / "temp/part.tmp").write_text("tmp\n", encoding="utf-8")
        # Unrelated operator / filesystem entries on the mount point must NOT be removed.
        lost_found = data_dir / "lost+found"
        lost_found.mkdir(exist_ok=True)
        (lost_found / "keep.txt").write_text("keep\n", encoding="utf-8")
        (data_dir / "operator-keep.txt").write_text("keep\n", encoding="utf-8")

        self.reset_logs()
        r_mp = self.run_script("remove", {"DELETE_DATA": "true", "AF_MOCK_MOUNTPOINTS": str(data_dir)})
        self.assertEqual(r_mp.returncode, 0, r_mp.stdout + r_mp.stderr)
        mp_out = r_mp.stdout + r_mp.stderr
        self.assertIn("is a mount point", mp_out)
        self.assertIn("Leftover entries remain under mount point", mp_out)
        self.assertIn(["chown", "-h", "root:root", "--", str(data_dir)], self.commands())
        self.assertTrue(data_dir.is_dir())
        self.assertFalse((data_dir / ".metube").exists())
        self.assertFalse((data_dir / "downloads").exists())
        self.assertFalse((data_dir / "temp").exists())
        self.assertTrue((lost_found / "keep.txt").is_file())
        self.assertTrue((data_dir / "operator-keep.txt").is_file())
        # Remaining cleanup completed!
        self.assertFalse((self.root / "etc/metube").exists())
        self.assertFalse((self.root / "user_metube_exists").exists())
        self.assertFalse((self.root / "install/.metube.lock").exists())

        # Also verify nested mount point inside /var/lib/metube/downloads is skipped with warning while rest cleans up.
        r2 = self.run_script("install", {"AF_APP_PORT": "18408"})
        self.assertEqual(r2.returncode, 0, r2.stdout + r2.stderr)
        (data_dir / "downloads/mounted-video.mp4").write_text("keep-nested-mount\n", encoding="utf-8")
        (data_dir / ".metube/queue.json").write_text("{}\n", encoding="utf-8")
        r_nested = self.run_script(
            "remove",
            {
                "DELETE_DATA": "true",
                "AF_MOCK_MOUNTPOINTS": f"{data_dir}:{data_dir / 'downloads'}",
            },
        )
        self.assertEqual(r_nested.returncode, 0, r_nested.stdout + r_nested.stderr)
        self.assertIn("Refusing to remove mount-point subdirectory", r_nested.stdout + r_nested.stderr)
        self.assertFalse((data_dir / ".metube").exists())
        self.assertTrue((data_dir / "downloads/mounted-video.mp4").is_file())
        self.assertFalse((self.root / "etc/metube").exists())
        self.assertFalse((self.root / "user_metube_exists").exists())
        self.assertFalse((self.root / "install/.metube.lock").exists())

        # R6-5: /var/lib/metube itself is NOT a mountpoint, while a child (.metube / downloads / temp) IS a mountpoint.
        for child_name in ("downloads", "temp", ".metube"):
            with self.subTest(mounted_child=child_name):
                shutil.rmtree(data_dir, ignore_errors=True)
                r_ins = self.run_script("install", {"AF_APP_PORT": "18408"})
                self.assertEqual(r_ins.returncode, 0, r_ins.stdout + r_ins.stderr)
                (data_dir / ".metube/state.json").write_text('{"s":1}\n', encoding="utf-8")
                (data_dir / "downloads/vid.mp4").write_text("v\n", encoding="utf-8")
                (data_dir / "temp/part.tmp").write_text("t\n", encoding="utf-8")
                mounted_child = data_dir / child_name
                keep_marker = mounted_child / "mounted-keep.txt"
                keep_marker.write_text("preserve-mount\n", encoding="utf-8")

                self.reset_logs()
                r_ch = self.run_script(
                    "remove",
                    {"DELETE_DATA": "true", "AF_MOCK_MOUNTPOINTS": str(mounted_child)},
                )
                self.assertEqual(r_ch.returncode, 0, r_ch.stdout + r_ch.stderr)
                ch_out = r_ch.stdout + r_ch.stderr
                self.assertIn("Refusing to remove mount-point subdirectory", ch_out)
                self.assertTrue(keep_marker.is_file(), f"Mounted child {child_name} was deleted!")
                for other_child in ("downloads", "temp", ".metube"):
                    if other_child != child_name:
                        self.assertFalse((data_dir / other_child).exists(), f"Non-mounted child {other_child} should be removed")
                self.assertIn(["chown", "-h", "root:root", "--", str(data_dir)], self.commands())
                self.assertFalse((self.root / "etc/metube").exists())
                self.assertFalse((self.root / "user_metube_exists").exists())
                self.assertFalse((self.root / "install/.metube.lock").exists())

        # Lead r7: an entry nested deeper (e.g. a mount at downloads/tv, which rm --one-file-system
        # skips and reports as a failure) must not abort the DELETE_DATA teardown. Simulated with an
        # unremovable directory, since tests cannot mount.
        if os.geteuid() == 0:
            self.skipTest("chmod 0500 does not stop removal as root (CAP_DAC_OVERRIDE)")
        shutil.rmtree(data_dir, ignore_errors=True)
        r_ins = self.run_script("install", {"AF_APP_PORT": "18408"})
        self.assertEqual(r_ins.returncode, 0, r_ins.stdout + r_ins.stderr)
        nested = data_dir / "downloads/tv"
        nested.mkdir(parents=True)
        (nested / "episode.mkv").write_text("e\n", encoding="utf-8")
        nested.chmod(0o500)
        self.addCleanup(lambda: nested.exists() and nested.chmod(0o755))
        self.reset_logs()
        r_nested = self.run_script("remove", {"DELETE_DATA": "true"})
        nested.chmod(0o755)
        out_nested = r_nested.stdout + r_nested.stderr
        self.assertEqual(r_nested.returncode, 0, out_nested)
        self.assertIn("could not be removed", out_nested)
        self.assertIn("preserved for operator review", out_nested)
        self.assertIn(["chown", "-h", "root:root", "--", str(data_dir)], self.commands())
        self.assertTrue((nested / "episode.mkv").is_file())
        self.assertFalse((self.root / "etc/metube").exists())
        self.assertFalse((self.root / "user_metube_exists").exists())
        self.assertFalse((self.root / "install/.metube.lock").exists())

    def test_preexisting_default_dirs_ownership_repaired_non_recursively_preserving_modes(self):
        # R5-4: Pre-existing /var/lib/metube + default dirs when metube user is created in THIS run,
        # or when a default dir is not owned by metube, get top-level non-recursive chown -h metube
        # without altering their modes.
        data_dir = self.root / "var/lib/metube"
        dl_dir = data_dir / "downloads"
        tmp_dir = data_dir / "temp"
        st_dir = data_dir / ".metube"
        for d, mode in ((data_dir, 0o755), (dl_dir, 0o775), (tmp_dir, 0o775), (st_dir, 0o700)):
            d.mkdir(parents=True, exist_ok=True)
            d.chmod(mode)
        (self.root / "user_metube_exists").unlink(missing_ok=True)

        my_uid = str(os.getuid())
        other_uid = str(os.getuid() + 1)

        # Case A: metube user created in THIS run while /var/lib/metube/* already exists.
        self.reset_logs()
        r_new_user = self.run_script("install", {"AF_APP_PORT": "18408", "AF_MOCK_METUBE_UID": my_uid})
        self.assertEqual(r_new_user.returncode, 0, r_new_user.stdout + r_new_user.stderr)
        chown_cmds_a = [c for c in self.commands() if c[0] == "chown" and "metube" in c]
        for target_dir, expected_mode in ((data_dir, 0o755), (dl_dir, 0o775), (tmp_dir, 0o775), (st_dir, 0o700)):
            self.assertIn(["chown", "-h", "metube", "--", str(target_dir)], chown_cmds_a)
            self.assertEqual(stat.S_IMODE(target_dir.stat().st_mode), expected_mode)

        # Case B: normal update when metube user already exists and already owns all default dirs -> NO chown on /var/lib/metube*.
        self.reset_logs()
        r_same = self.run_script("reinstall", {"AF_APP_PORT": "18408", "AF_MOCK_METUBE_UID": my_uid})
        self.assertEqual(r_same.returncode, 0, r_same.stdout + r_same.stderr)
        chown_varlib_b = [
            c for c in self.commands()
            if c[0] == "chown" and any("var/lib/metube" in a for a in c)
        ]
        self.assertEqual(chown_varlib_b, [], f"Expected no chown when metube already owns default dirs: {chown_varlib_b}")

        # Case C: existing metube user whose UID differs from dir owner -> non-recursive chown -h metube, modes preserved.
        self.reset_logs()
        r_diff = self.run_script("reinstall", {"AF_APP_PORT": "18408", "AF_MOCK_METUBE_UID": other_uid})
        self.assertEqual(r_diff.returncode, 0, r_diff.stdout + r_diff.stderr)
        chown_cmds_c = [c for c in self.commands() if c[0] == "chown" and "metube" in c]
        for target_dir, expected_mode in ((data_dir, 0o755), (dl_dir, 0o775), (tmp_dir, 0o775), (st_dir, 0o700)):
            self.assertIn(["chown", "-h", "metube", "--", str(target_dir)], chown_cmds_c)
            self.assertEqual(stat.S_IMODE(target_dir.stat().st_mode), expected_mode)

        # Case D: chown failure on pre-existing default dir fails with a clear error message.
        self.reset_logs()
        r_fail = self.run_script(
            "reinstall",
            {"AF_APP_PORT": "18408", "AF_MOCK_METUBE_UID": other_uid, "AF_FAIL_STAGE": "chown-default-dir"},
        )
        self.assertNotEqual(r_fail.returncode, 0)
        self.assertIn("Failed to set ownership of", r_fail.stdout + r_fail.stderr)

    def test_runuser_build_path_bounded_against_background_writer_and_timeout(self):
        # R5-5: A background child keeping stdout open MUST NOT hang run_as_metube_runuser forever,
        # and a hung build step MUST be bounded by AF_METUBE_BUILD_TIMEOUT_SECS.
        bg_pid_file = self.root / "bg-writer.pid"
        bg_pid_file.unlink(missing_ok=True)

        def cleanup_bg_writer():
            if bg_pid_file.exists():
                try:
                    pid = int(bg_pid_file.read_text(encoding="utf-8").strip())
                    os.killpg(pid, signal.SIGKILL)
                except (ValueError, ProcessLookupError, PermissionError, OSError):
                    pass

        self.addCleanup(cleanup_bg_writer)

        t0 = time.monotonic()
        r_bg = self.run_script("install", {"AF_APP_PORT": "18408", "AF_FAIL_STAGE": "pnpm-bg-writer"})
        elapsed_bg = time.monotonic() - t0
        self.assertEqual(r_bg.returncode, 0, r_bg.stdout + r_bg.stderr)
        self.assertTrue(bg_pid_file.exists(), "Expected mock pnpm to spawn background writer")
        self.assertLess(elapsed_bg, 60.0, f"runuser build hung waiting on 120s background writer ({elapsed_bg:.1f}s)")

        # Timeout enforcement on hung build step (mock sleeps 120s, bounded by AF_METUBE_BUILD_TIMEOUT_SECS=2).
        t1 = time.monotonic()
        r_to = self.run_script(
            "reinstall",
            {"AF_APP_PORT": "18408", "AF_FAIL_STAGE": "pnpm-hang", "AF_METUBE_BUILD_TIMEOUT_SECS": "2"},
        )
        elapsed_to = time.monotonic() - t1
        self.assertNotEqual(r_to.returncode, 0)
        self.assertLess(elapsed_to, 60.0, f"Hung 120s build was not terminated by timeout ({elapsed_to:.1f}s)")
        install_log = (self.root / "var/log/aetherflow/install-metube.log").read_text(encoding="utf-8", errors="replace")
        self.assertIn("timed out", r_to.stdout + r_to.stderr + install_log)

    def test_stale_managed_state_dir_receipt_dropped_replaced_with_rollback_and_parent_cleanup(self):
        # R5-7 + R5-10: Multi-level custom STATE_DIR creates missing parents as 0755 (traversable under umask 077),
        # records them for rollback/DELETE_DATA empty-dir rmdir, and drops/replaces stale receipts when STATE_DIR changes.
        nested_parent = self.root / "custom/af-nested-parent"
        nested_sub = nested_parent / "sub"
        state_a = nested_sub / "state-a"
        env_dir = self.root / "etc/metube"
        env_dir.mkdir(parents=True, exist_ok=True)
        env_file = env_dir / "metube.env"
        receipt = env_dir / ".af-managed-state-dir"
        parents_receipt = env_dir / ".af-managed-state-parents"

        # Case 1: Failed install creating multi-level custom STATE_DIR rolls back BOTH state_a and empty created parents!
        env_file.write_text(f"STATE_DIR={state_a}\n", encoding="utf-8")
        r_rb = self.run_script("install", {"AF_APP_PORT": "18408", "AF_FAIL_STAGE": "readiness"})
        self.assertNotEqual(r_rb.returncode, 0)
        self.assertFalse(state_a.exists())
        self.assertFalse(nested_sub.exists())
        self.assertFalse(nested_parent.exists())
        self.assertFalse(receipt.exists())
        self.assertFalse(parents_receipt.exists())

        # Case 2: Succeeding install creates parents as 0755 and writes both receipts (0600).
        env_file.write_text(f"STATE_DIR={state_a}\n", encoding="utf-8")
        r_ok = self.run_script("install", {"AF_APP_PORT": "18408"})
        self.assertEqual(r_ok.returncode, 0, r_ok.stdout + r_ok.stderr)
        self.assertEqual(stat.S_IMODE(nested_parent.stat().st_mode), 0o755)
        self.assertEqual(stat.S_IMODE(nested_sub.stat().st_mode), 0o755)
        self.assertEqual(stat.S_IMODE(state_a.stat().st_mode), 0o700)
        self.assertEqual(receipt.read_text(encoding="utf-8").strip(), str(state_a))
        self.assertTrue(parents_receipt.is_file())
        self.assertEqual(stat.S_IMODE(parents_receipt.stat().st_mode), 0o600)
        self.assertIn(str(nested_sub), parents_receipt.read_text(encoding="utf-8"))
        self.assertIn(str(nested_parent), parents_receipt.read_text(encoding="utf-8"))

        # Case 3: Switching metube.env STATE_DIR to default on a FAILING update restores the old receipt on rollback!
        env_txt = env_file.read_text(encoding="utf-8")
        env_file.write_text(
            re.sub(r"(?m)^STATE_DIR=.*$", f"STATE_DIR={self.root}/var/lib/metube/.metube", env_txt),
            encoding="utf-8",
        )
        r_drop_rb = self.run_script("reinstall", {"AF_APP_PORT": "18408", "AF_FAIL_STAGE": "readiness"})
        self.assertNotEqual(r_drop_rb.returncode, 0)
        self.assertTrue(receipt.is_file(), "Rollback must restore old .af-managed-state-dir receipt")
        self.assertEqual(receipt.read_text(encoding="utf-8").strip(), str(state_a))
        self.assertTrue(parents_receipt.is_file(), "Rollback must restore old .af-managed-state-parents receipt")

        # Case 4: Succeeding update with default STATE_DIR drops the stale receipt!
        r_drop_ok = self.run_script("reinstall", {"AF_APP_PORT": "18408"})
        self.assertEqual(r_drop_ok.returncode, 0, r_drop_ok.stdout + r_drop_ok.stderr)
        self.assertFalse(receipt.exists())
        self.assertFalse(parents_receipt.exists())

        # Case 5: Switch to non-existent custom STATE_DIR B -> creates B and writes receipt B;
        # then switch to pre-existing custom STATE_DIR C -> drops stale receipt B!
        state_b = self.root / "custom/af-nested-b/deep/state-b"
        env_file.write_text(
            re.sub(r"(?m)^STATE_DIR=.*$", f"STATE_DIR={state_b}", env_file.read_text(encoding="utf-8")),
            encoding="utf-8",
        )
        r_b = self.run_script("reinstall", {"AF_APP_PORT": "18408"})
        self.assertEqual(r_b.returncode, 0, r_b.stdout + r_b.stderr)
        self.assertEqual(receipt.read_text(encoding="utf-8").strip(), str(state_b))

        # DELETE_DATA=true purges state_b AND empty created parents (af-nested-b/deep and af-nested-b),
        # while leaving non-empty parent self.root/custom intact (state_a is still inside custom).
        r_purge_b = self.run_script("remove", {"DELETE_DATA": "true"})
        self.assertEqual(r_purge_b.returncode, 0, r_purge_b.stdout + r_purge_b.stderr)
        self.assertFalse(state_b.exists())
        self.assertFalse((self.root / "custom/af-nested-b/deep").exists())
        self.assertFalse((self.root / "custom/af-nested-b").exists())
        self.assertTrue(state_a.exists(), "Unrelated state_a must remain untouched")

        # Reinstall with new custom STATE_DIR B2, then switch to pre-existing custom STATE_DIR C -> drops stale receipt B2.
        state_b2 = self.root / "custom/af-state-b2"
        state_c = self.root / "custom/preexisting-state-c"
        state_c.mkdir(parents=True, exist_ok=True)
        env_dir.mkdir(parents=True, exist_ok=True)
        env_file.write_text(f"STATE_DIR={state_b2}\n", encoding="utf-8")
        r_b2 = self.run_script("install", {"AF_APP_PORT": "18408"})
        self.assertEqual(r_b2.returncode, 0, r_b2.stdout + r_b2.stderr)
        self.assertEqual(receipt.read_text(encoding="utf-8").strip(), str(state_b2))

        env_file.write_text(
            re.sub(r"(?m)^STATE_DIR=.*$", f"STATE_DIR={state_c}", env_file.read_text(encoding="utf-8")),
            encoding="utf-8",
        )
        r_c = self.run_script("reinstall", {"AF_APP_PORT": "18408"})
        self.assertEqual(r_c.returncode, 0, r_c.stdout + r_c.stderr)
        self.assertFalse(receipt.exists(), "Switching to pre-existing custom STATE_DIR must drop stale receipt")

        # R6-9: Orphaned .af-managed-state-parents (without .af-managed-state-dir) is also cleaned
        # when EFFECTIVE_STATE_DIR is a pre-existing custom path (and restored on rollback).
        parents_receipt.write_text(str(self.root / "custom/stale-orphan-parent") + "\n", encoding="utf-8")
        r_orph_rb = self.run_script("reinstall", {"AF_APP_PORT": "18408", "AF_FAIL_STAGE": "readiness"})
        self.assertNotEqual(r_orph_rb.returncode, 0)
        self.assertTrue(parents_receipt.is_file(), "Rollback must restore orphaned parents receipt on failed update")

        r_orph_ok = self.run_script("reinstall", {"AF_APP_PORT": "18408"})
        self.assertEqual(r_orph_ok.returncode, 0, r_orph_ok.stdout + r_orph_ok.stderr)
        self.assertFalse(parents_receipt.exists(), "Orphaned .af-managed-state-parents must be cleaned for pre-existing custom STATE_DIR")

    def test_symlinked_default_subdirs_and_custom_state_parents_refused_without_touching_outside(self):
        # R6-1 + R6-2: downloads, temp, .metube and custom STATE_DIR missing parents pre-planted as
        # symlinks to an outside dir MUST be refused (both pre-install and mid-build before activation)
        # with the outside dir completely untouched.
        outside = self.root / "outside-victim"
        outside.mkdir(parents=True)
        outside.chmod(0o711)
        outside_sentinel = outside / "untouched.txt"
        outside_sentinel.write_text("do-not-touch\n", encoding="utf-8")

        # 1. Pre-planted AND mid-build symlinked default subdirs under /var/lib/metube.
        for sub_name in ("downloads", "temp", ".metube"):
            for timing in ("pre-install", "mid-build"):
                with self.subTest(subdir=sub_name, timing=timing):
                    data_dir = self.root / "var/lib/metube"
                    shutil.rmtree(data_dir, ignore_errors=True)
                    data_dir.mkdir(parents=True, exist_ok=True)
                    sub_path = data_dir / sub_name
                    extra = {"AF_APP_PORT": "18408"}
                    if timing == "pre-install":
                        sub_path.symlink_to(outside)
                    else:
                        extra["AF_PLANT_SYMLINK_SRC"] = str(sub_path)
                        extra["AF_PLANT_SYMLINK_DST"] = str(outside)
                    r = self.run_script("install", extra)
                    self.assertNotEqual(r.returncode, 0, f"Expected refusal for symlinked {sub_name} ({timing})")
                    self.assertEqual(stat.S_IMODE(outside.stat().st_mode), 0o711)
                    self.assertEqual(sorted(p.name for p in outside.iterdir()), ["untouched.txt"])
                    self.assertEqual(outside_sentinel.read_text(encoding="utf-8"), "do-not-touch\n")

        # Clean up data_dir before custom STATE_DIR parent tests.
        shutil.rmtree(self.root / "var/lib/metube", ignore_errors=True)

        # 2. Missing parent of custom STATE_DIR pre-planted (and mid-build planted) as symlink to outside dir.
        env_dir = self.root / "etc/metube"
        env_dir.mkdir(parents=True, exist_ok=True)
        env_file = env_dir / "metube.env"
        sym_parent = self.root / "custom/r6-sym-parent"
        nested_state = sym_parent / "sub/state"
        for timing in ("pre-install", "mid-build"):
            with self.subTest(custom_state_parent_timing=timing):
                if sym_parent.is_symlink() or sym_parent.is_file():
                    sym_parent.unlink()
                elif sym_parent.is_dir():
                    shutil.rmtree(sym_parent)
                env_file.write_text(f"STATE_DIR={nested_state}\n", encoding="utf-8")
                extra = {"AF_APP_PORT": "18408"}
                if timing == "pre-install":
                    sym_parent.parent.mkdir(parents=True, exist_ok=True)
                    sym_parent.symlink_to(outside)
                else:
                    extra["AF_PLANT_SYMLINK_SRC"] = str(sym_parent)
                    extra["AF_PLANT_SYMLINK_DST"] = str(outside)
                r = self.run_script("install", extra)
                self.assertNotEqual(r.returncode, 0, f"Expected refusal for symlinked STATE_DIR parent ({timing})")
                self.assertEqual(stat.S_IMODE(outside.stat().st_mode), 0o711)
                self.assertEqual(sorted(p.name for p in outside.iterdir()), ["untouched.txt"])
                self.assertEqual(outside_sentinel.read_text(encoding="utf-8"), "do-not-touch\n")

        # 3. Direct unit tests of ensure_dir_nofollow, rmdir_parents_nofollow, and ensure_existing_default_dir_owner.
        installer_src = (ROOT / "packages/package/install/installpackage-metube").read_text(encoding="utf-8")
        m_mkdir = re.search(r"(?ms)^ensure_dir_nofollow\(\) \{.*?^PYMKDIR\n\}", installer_src)
        m_rmdir = re.search(r"(?ms)^rmdir_parents_nofollow\(\) \{.*?^PYRMDIR\n    \)\n\}", installer_src)
        m_owner = re.search(r"(?ms)^ensure_existing_default_dir_owner\(\) \{.*?^\}", installer_src)
        self.assertIsNotNone(m_mkdir)
        self.assertIsNotNone(m_rmdir)
        self.assertIsNotNone(m_owner)

        # Direct test: ensure_dir_nofollow custom_state refuses symlinked parent and leaves outside untouched.
        if sym_parent.is_symlink() or sym_parent.is_file():
            sym_parent.unlink()
        sym_parent.parent.mkdir(parents=True, exist_ok=True)
        sym_parent.symlink_to(outside)
        r_direct_mkdir = subprocess.run(
            ["/bin/bash", "-c", "set -euo pipefail\n" + m_mkdir.group(0) + '\nensure_dir_nofollow custom_state "$1"\n', "--", str(nested_state)],
            text=True,
            capture_output=True,
            timeout=30,
        )
        self.assertNotEqual(r_direct_mkdir.returncode, 0)
        self.assertEqual(stat.S_IMODE(outside.stat().st_mode), 0o711)
        self.assertEqual(sorted(p.name for p in outside.iterdir()), ["untouched.txt"])

        # Direct test: rmdir_parents_nofollow skips & warns on symlinked parent without touching outside target.
        outside_empty = self.root / "outside-empty-victim"
        outside_empty.mkdir(parents=True)
        sym_rollback_parent = self.root / "custom/r6-rb-sym-parent"
        sym_rollback_parent.symlink_to(outside_empty)
        r_direct_rmdir = subprocess.run(
            [
                "/bin/bash", "-c",
                "set -euo pipefail\nprint_warning() { printf 'WARN:%s\\n' \"$*\"; }\n"
                + m_rmdir.group(0)
                + '\nrmdir_parents_nofollow "$1"\n',
                "--", str(sym_rollback_parent),
            ],
            text=True,
            capture_output=True,
            timeout=30,
        )
        self.assertEqual(r_direct_rmdir.returncode, 0, r_direct_rmdir.stdout + r_direct_rmdir.stderr)
        self.assertIn("became a symlink", r_direct_rmdir.stdout)
        self.assertTrue(outside_empty.is_dir(), "Outside target of symlinked rollback parent must NOT be rmdir'd")
        self.assertTrue(sym_rollback_parent.is_symlink(), "Symlinked rollback parent must be skipped, not removed")

        # Direct test: ensure_existing_default_dir_owner fails closed on symlink AND on regular file (no silent return 0).
        reg_file = self.root / "custom/not-a-dir"
        reg_file.write_text("file\n", encoding="utf-8")
        for bad_target in (sym_rollback_parent, reg_file):
            r_owner = subprocess.run(
                [
                    "/bin/bash", "-c",
                    "set -euo pipefail\nprint_error() { printf 'ERR:%s\\n' \"$*\" >&2; }\n"
                    "METUBE_USER_CREATED=0\nMETUBE_UID=999\n"
                    + m_owner.group(0)
                    + '\nensure_existing_default_dir_owner "$1"\n',
                    "--", str(bad_target),
                ],
                text=True,
                capture_output=True,
                timeout=30,
            )
            self.assertNotEqual(r_owner.returncode, 0, f"ensure_existing_default_dir_owner must fail closed for {bad_target}")
            self.assertIn("Refusing symlinked or non-directory", r_owner.stderr)

    def test_pyrunuser_signal_kills_sigterm_ignoring_child_and_reaps_same_pgrp_grandchild(self):
        # R6-3: Extract the real PYRUNUSER Python block from installpackage-metube and test:
        # (a) SIGTERM-ignoring child + SIGTERM to PYRUNUSER finishes well under timeout (bounded kill_after + SIGKILL).
        # (b) A same-pgrp background grandchild (`sleep 30 &`) is dead after PYRUNUSER returns.
        installer_src = (ROOT / "packages/package/install/installpackage-metube").read_text(encoding="utf-8")
        m_py = re.search(r"<<'PYRUNUSER'\n(.*?)\nPYRUNUSER\n", installer_src, re.DOTALL)
        self.assertIsNotNone(m_py)
        pyrunuser_code = m_py.group(1)

        # (a) SIGTERM-ignoring child + SIGTERM finishes in ~kill_after (5s), well under 60s timeout.
        child_pid_file = self.root / "sigignore-child.pid"
        ready_file = self.root / "sigignore-ready"
        child_script = (
            f"trap '' TERM; echo $$ > {child_pid_file}; touch {ready_file}; "
            "i=0; while [ $i -lt 120 ]; do sleep 0.5; i=$((i+1)); done"
        )
        t0 = time.monotonic()
        proc = subprocess.Popen(
            [REAL_PYTHON3, "-I", "-", "60", "/bin/sh", "-c", child_script],
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
        )
        proc.stdin.write(pyrunuser_code)
        proc.stdin.close()
        try:
            deadline = time.monotonic() + 10.0
            while not ready_file.exists():
                if proc.poll() is not None:
                    self.fail(f"PYRUNUSER exited prematurely: rc={proc.returncode}")
                if time.monotonic() > deadline:
                    proc.kill()
                    self.fail("Timed out waiting for SIGTERM-ignoring child to start")
                time.sleep(0.05)
            child_pid = int(child_pid_file.read_text(encoding="utf-8").strip())
            proc.send_signal(signal.SIGTERM)
            out, err = proc.communicate(timeout=20)
        finally:
            if proc.poll() is None:
                proc.kill()
                proc.wait(timeout=5)
        elapsed = time.monotonic() - t0
        self.assertEqual(proc.returncode, 143, f"Expected 143 on SIGTERM, got {proc.returncode}: {out}{err}")
        self.assertLess(elapsed, 20.0, f"SIGTERM-ignoring child took too long ({elapsed:.1f}s)")
        # Confirm child is actually dead.
        time.sleep(0.1)
        with self.assertRaises(ProcessLookupError):
            os.kill(child_pid, 0)

        # (b) Same-pgrp `sleep 30 &` grandchild is dead immediately after PYRUNUSER returns 0.
        gc_pid_file = self.root / "grandchild.pid"
        gc_script = f"sleep 30 >/dev/null 2>&1 & echo $! > {gc_pid_file}; exit 0"
        res_gc = subprocess.run(
            [REAL_PYTHON3, "-I", "-", "30", "/bin/sh", "-c", gc_script],
            input=pyrunuser_code,
            text=True,
            capture_output=True,
            timeout=20,
        )
        self.assertEqual(res_gc.returncode, 0, res_gc.stdout + res_gc.stderr)
        gc_pid = int(gc_pid_file.read_text(encoding="utf-8").strip())
        # Poll briefly for kernel teardown after SIGKILL.
        alive = True
        for _ in range(20):
            try:
                os.kill(gc_pid, 0)
            except ProcessLookupError:
                alive = False
                break
            time.sleep(0.05)
        if alive:
            try:
                os.kill(gc_pid, signal.SIGKILL)
            except ProcessLookupError:
                pass
        self.assertFalse(alive, f"Same-pgrp grandchild sleep 30 (pid={gc_pid}) survived PYRUNUSER exit!")

    def test_useradd_no_create_home_and_retry_mode_normalization(self):
        # R6-6: Fresh install invokes useradd --no-create-home (never --create-home) and creates
        # /var/lib/metube with mode 0750 itself.
        self.reset_logs()
        r1 = self.run_script("install", {"AF_APP_PORT": "18408"})
        self.assertEqual(r1.returncode, 0, r1.stdout + r1.stderr)
        useradd_cmds = [c for c in self.commands() if c[0] == "useradd"]
        self.assertEqual(len(useradd_cmds), 1)
        self.assertIn("--no-create-home", useradd_cmds[0])
        self.assertNotIn("--create-home", useradd_cmds[0])
        self.assertEqual(stat.S_IMODE((self.root / "var/lib/metube").stat().st_mode), 0o750)

        # Retry after a failed first install where /var/lib/metube already existed from a prior
        # useradd (metube-owned, unlocked, mode 0700 or 0755, empty or skel-only) normalizes mode to 0750.
        for prior_mode in (0o700, 0o755):
            with self.subTest(prior_mode=oct(prior_mode)):
                data_dir = self.root / "var/lib/metube"
                shutil.rmtree(data_dir, ignore_errors=True)
                (self.root / "install/.metube.lock").unlink(missing_ok=True)
                shutil.rmtree(self.root / "opt/metube", ignore_errors=True)
                shutil.rmtree(self.root / "etc/metube", ignore_errors=True)
                data_dir.mkdir(parents=True)
                (data_dir / ".bashrc").write_text("# skel\n", encoding="utf-8")
                data_dir.chmod(prior_mode)
                # User already exists from failed first attempt, and UID matches dir owner.
                (self.root / "user_metube_exists").touch()

                r_retry = self.run_script("install", {
                    "AF_APP_PORT": "18408", "AF_MOCK_METUBE_UID": str(os.getuid()),
                    "AF_MOCK_METUBE_GID": str(os.getgid()),
                })
                self.assertEqual(r_retry.returncode, 0, r_retry.stdout + r_retry.stderr)
                self.assertEqual(stat.S_IMODE(data_dir.stat().st_mode), 0o750)

        # Lead r7: a skel-only directory whose group is not metube's (operator-created, e.g.
        # root:media 2775 that the ownership repair hands to metube) is never normalized.
        data_dir = self.root / "var/lib/metube"
        shutil.rmtree(data_dir, ignore_errors=True)
        (self.root / "install/.metube.lock").unlink(missing_ok=True)
        shutil.rmtree(self.root / "opt/metube", ignore_errors=True)
        shutil.rmtree(self.root / "etc/metube", ignore_errors=True)
        data_dir.mkdir(parents=True)
        data_dir.chmod(0o755)
        (self.root / "user_metube_exists").touch()
        r_grp = self.run_script("install", {
            "AF_APP_PORT": "18408", "AF_MOCK_METUBE_UID": str(os.getuid()),
            "AF_MOCK_METUBE_GID": str(os.getgid() + 4242),
        })
        self.assertEqual(r_grp.returncode, 0, r_grp.stdout + r_grp.stderr)
        self.assertEqual(stat.S_IMODE(data_dir.stat().st_mode), 0o755)

        # If /var/lib/metube contains operator files (not skel-only), mode is NOT normalized.
        data_dir = self.root / "var/lib/metube"
        shutil.rmtree(data_dir, ignore_errors=True)
        (self.root / "install/.metube.lock").unlink(missing_ok=True)
        shutil.rmtree(self.root / "opt/metube", ignore_errors=True)
        shutil.rmtree(self.root / "etc/metube", ignore_errors=True)
        data_dir.mkdir(parents=True)
        (data_dir / "operator-keep.txt").write_text("custom\n", encoding="utf-8")
        data_dir.chmod(0o755)
        (self.root / "user_metube_exists").touch()
        r_keep = self.run_script("install", {"AF_APP_PORT": "18408", "AF_MOCK_METUBE_UID": str(os.getuid())})
        self.assertEqual(r_keep.returncode, 0, r_keep.stdout + r_keep.stderr)
        self.assertEqual(stat.S_IMODE(data_dir.stat().st_mode), 0o755)

    def test_foreign_uid_state_inside_dot_metube_repaired_with_hardlink_guard(self):
        # R6-7: Foreign-UID files inside /var/lib/metube/.metube trigger hardlink check + chown -hRP metube:metube
        # on .metube ONLY (downloads/temp untouched); hardlinks inside .metube are refused before chown/activation.
        r1 = self.run_script("install", {"AF_APP_PORT": "18408"})
        self.assertEqual(r1.returncode, 0, r1.stdout + r1.stderr)

        data_dir = self.root / "var/lib/metube"
        st_dir = data_dir / ".metube"
        dl_dir = data_dir / "downloads"
        (st_dir / "queue.json").write_text('{"items": ["restored"]}\n', encoding="utf-8")
        (dl_dir / "video.mp4").write_text("media\n", encoding="utf-8")

        my_uid = str(os.getuid())
        other_uid = str(os.getuid() + 1)

        # Case 1: Files inside .metube match metube UID -> NO recursive chown -hRP on .metube.
        self.reset_logs()
        r_same = self.run_script("reinstall", {"AF_APP_PORT": "18408", "AF_MOCK_METUBE_UID": my_uid})
        self.assertEqual(r_same.returncode, 0, r_same.stdout + r_same.stderr)
        self.assertFalse(
            any(c[0] == "chown" and "-hRP" in c and str(st_dir) in c for c in self.commands()),
            f"Unexpected recursive chown on .metube when UID matches: {self.commands()}",
        )

        # Case 2: Foreign-UID file inside .metube without hardlinks -> chown -hRP metube:metube on .metube ONLY.
        self.reset_logs()
        r_fix = self.run_script("reinstall", {"AF_APP_PORT": "18408", "AF_MOCK_METUBE_UID": other_uid})
        self.assertEqual(r_fix.returncode, 0, r_fix.stdout + r_fix.stderr)
        cmds_fix = self.commands()
        self.assertIn(["chown", "-hRP", "metube:metube", "--", str(st_dir)], cmds_fix)
        self.assertFalse(any(c[0] == "chown" and "-hRP" in c and str(dl_dir) in c for c in cmds_fix))
        self.assertFalse(any(c[0] == "chown" and "-hRP" in c and str(data_dir / "temp") in c for c in cmds_fix))

        # Case 3: Hardlinked file inside .metube with foreign UID -> refused BEFORE chown -hRP and systemctl restart!
        hl_target = self.root / "state-hl-decoy.txt"
        hl_target.write_text("root-file\n", encoding="utf-8")
        os.link(hl_target, st_dir / "evil-hl.json")
        self.reset_logs()
        r_hl = self.run_script("reinstall", {"AF_APP_PORT": "18408", "AF_MOCK_METUBE_UID": other_uid})
        self.assertNotEqual(r_hl.returncode, 0)
        self.assertIn("Refusing hardlinked file", r_hl.stdout + r_hl.stderr)
        cmds_hl = self.commands()
        self.assertFalse(any(c[0] == "chown" and "-hRP" in c and str(st_dir) in c for c in cmds_hl))
        self.assertFalse(any(c[0] == "systemctl" and len(c) > 1 and c[1] == "restart" for c in cmds_hl))


class MeTubeSystemdRunReaderTests(unittest.TestCase):
    """Lead r7 audit (Opus L2): the root-side systemd-run reader must find the start nonce even when
    bytes without a newline precede it, forward that prefix, strip the nonce and keep forwarding."""

    def _reader_src(self):
        text = (ROOT / "packages/package/install/installpackage-metube").read_text(encoding="utf-8")
        match = re.search(r"^METUBE_SR_READER_SRC='\n(.*?)^'$", text, re.S | re.M)
        self.assertIsNotNone(match, "METUBE_SR_READER_SRC not found")
        return match.group(1)

    def _run(self, payload):
        with tempfile.TemporaryDirectory() as tmp:
            flag = Path(tmp) / "flag"
            result = subprocess.run(
                ["python3", "-I", "-c", self._reader_src(), "AF_NONCE_X", str(flag)],
                input=payload, capture_output=True, timeout=30,
            )
            return result, flag.exists()

    def test_nonce_detected_after_partial_line_prefix(self):
        result, flagged = self._run(b"a\npartial-no-newlineAF_NONCE_X\nb\n")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertTrue(flagged)
        self.assertEqual(result.stdout, b"a\npartial-no-newline\nb\n")

    def test_plain_nonce_line_stripped_and_missing_nonce_leaves_no_flag(self):
        result, flagged = self._run(b"x\nAF_NONCE_X\ny")
        self.assertTrue(flagged)
        self.assertEqual(result.stdout, b"x\ny")
        result, flagged = self._run(b"no nonce here\n")
        self.assertFalse(flagged)
        self.assertEqual(result.stdout, b"no nonce here\n")


class MeTubeCatalogLifecycleContract(unittest.TestCase):
    """Shared catalog lifecycle contract (install, update, reinstall, remove, retained reinstall, purge)."""

    def test_catalog_lifecycle_contract(self):
        import test_marketplace_catalog_lifecycle_matrix as matrix

        matrix.CatalogLifecycleMatrix.assert_catalog_package_lifecycle(self, "metube")

    def verify_active_state(self, *args, **kwargs):
        import test_marketplace_catalog_lifecycle_matrix as matrix

        return matrix.CatalogLifecycleMatrix.verify_active_state(self, *args, **kwargs)

    def verify_version_receipts_removed(self, *args, **kwargs):
        import test_marketplace_catalog_lifecycle_matrix as matrix

        return matrix.CatalogLifecycleMatrix.verify_version_receipts_removed(self, *args, **kwargs)


if __name__ == "__main__":
    unittest.main()
