#!/usr/bin/env python3
"""Mocked lifecycle, security, integrity, and rollback tests for Node-RED."""
import fcntl
import hashlib
import io
import json
import os
from pathlib import Path
import re
import shutil
import stat
import struct
import subprocess
import sys
import tarfile
import tempfile
import time
import unittest

ROOT = Path(__file__).resolve().parents[1]
INSTALLER = ROOT / "packages/package/install/installpackage-nodered"
REMOVER = ROOT / "packages/package/remove/removepackage-nodered"
REAL_NODE = shutil.which("node")

sys.path.insert(0, str(ROOT / "tests"))
from installer_test_helpers import common_functions, read_common_sh_source


MOCK_HOST_CMD = r'''#!/usr/bin/python3
import hashlib
import json
import os
import pathlib
import re
import resource
import shutil
import signal
import subprocess
import sys
import time

root = pathlib.Path(os.environ.get("AF_TEST_ROOT") or "__AF_TEST_ROOT__")
cfg_path = root / ".af-test-config.json"
test_cfg = json.loads(cfg_path.read_text(encoding="utf-8")) if cfg_path.is_file() else {}

def cfg(key, default=""):
    if key in os.environ:
        return os.environ[key]
    return test_cfg.get(key, default)

def collect_open_fds():
    seen_fds = []
    proc_fd_dir = f"/proc/{os.getpid()}/fd"
    if os.path.isdir(proc_fd_dir):
        for fd_name in sorted(os.listdir(proc_fd_dir), key=lambda x: int(x) if x.isdigit() else 0):
            if not fd_name.isdigit():
                continue
            fd_num = int(fd_name)
            if fd_num <= 2:
                continue
            try:
                target = os.readlink(f"{proc_fd_dir}/{fd_name}")
            except OSError:
                continue
            if target == proc_fd_dir:
                continue
            seen_fds.append({"fd": fd_num, "target": target})
    return seen_fds

def read_parent_env_keys():
    env_path = f"/proc/{os.getppid()}/environ"
    try:
        raw = pathlib.Path(env_path).read_bytes()
    except OSError:
        return []
    keys = []
    for item in raw.split(b"\x00"):
        if not item:
            continue
        k = item.split(b"=", 1)[0].decode("utf-8", errors="replace")
        if k:
            keys.append(k)
    return sorted(set(keys))

cmd = pathlib.Path(sys.argv[0]).name
args = sys.argv[1:]
failure = cfg("AF_TEST_FAILURE", "")
target_version = cfg("AF_TEST_VERSION", "5.0.11")
arch = cfg("AF_TEST_ARCH", "x86_64")
node_arch = "arm64" if arch in ("aarch64", "arm64") else "x64"

with (root / "commands.jsonl").open("a", encoding="utf-8") as log_fh:
    log_fh.write(json.dumps([cmd, *args]) + "\n")

SECRET_ENV_KEYS = ("MASTER_PASS", "AF_PASS", "AF_CONFIG_PASS", "MASTER_HA1", "PASS")
leaked_keys = [k for k in SECRET_ENV_KEYS if os.environ.get(k)]
if leaked_keys:
    with (root / "secret-env-leaks.jsonl").open("a", encoding="utf-8") as leak_fh:
        leak_fh.write(json.dumps({"cmd": cmd, "args": args[:4], "leaked": leaked_keys}) + "\n")

def install_stub(dst):
    dst = pathlib.Path(dst)
    dst.parent.mkdir(parents=True, exist_ok=True)
    shutil.copyfile(root / "mock-host-cmd", dst)
    dst.chmod(0o755)

if cmd == "apt-get":
    with (root / "apt-invocations.jsonl").open("a", encoding="utf-8") as fh:
        fh.write(json.dumps({"args": args, "seen_fds": collect_open_fds()}) + "\n")
    if cfg("AF_TEST_PAUSE_FOR_SIGNAL", "") == "1":
        (root / "ready-for-signal").write_text(str(os.getpid()) + "\n", encoding="utf-8")
        time.sleep(30)
    sys.exit(0)
elif cmd == "chown":
    sys.exit(0)
elif cmd == "uname":
    print(arch)
elif cmd == "du":
    du_data_mb = cfg("AF_TEST_DU_DATA_MB", "")
    if du_data_mb and any(str(root / "var/lib/nodered") in a for a in args):
        print(f"{du_data_mb}\t{root / 'var/lib/nodered'}")
        sys.exit(0)
    os.execv("/usr/bin/du", ["/usr/bin/du", *args])
elif cmd == "df":
    df_avail_mb = cfg("AF_TEST_DF_AVAIL_MB", "")
    if cfg("AF_TEST_DF_FAIL", "") == "1" or df_avail_mb:
        avail_kb = int(df_avail_mb) * 1024 if df_avail_mb else 100
        if "-PT" in args:
            print("Filesystem Type 1024-blocks Used Available Capacity Mounted on")
            print(f"/dev/mock ext4 {avail_kb + 1024} 1024 {avail_kb} 50% /")
        elif "-Pi" in args:
            inodes_free = 100 if cfg("AF_TEST_DF_FAIL", "") == "1" else 50000
            print("Filesystem Inodes IUsed IFree IUse% Mounted on")
            print(f"/dev/mock 100000 50000 {inodes_free} 50% /")
        else:
            print("Filesystem 1024-blocks Used Available Capacity Mounted on")
            print(f"/dev/mock {avail_kb + 1024} 1024 {avail_kb} 50% /")
        sys.exit(0)
    os.execv("/bin/df", ["/bin/df", *args])
elif cmd == "id":
    user_marker = root / "user-nodered"
    if args == ["-u", "nodered"]:
        sys.exit(0 if user_marker.exists() else 1)
    print("0")
elif cmd == "useradd":
    if args and args[-1] == "nodered":
        if "--user-group" in args and (root / "group-nodered").exists():
            sys.stderr.write("useradd: group nodered exists - if you want to add this user to that group, use -g.\n")
            sys.exit(9)
        (root / "user-nodered").touch()
        (root / "group-nodered").touch()
elif cmd == "userdel":
    if args and args[-1] == "nodered":
        (root / "user-nodered").unlink(missing_ok=True)
elif cmd == "groupdel":
    if args and args[-1] == "nodered":
        (root / "group-nodered").unlink(missing_ok=True)
elif cmd == "getent":
    if len(args) >= 2 and args[1] == "nodered":
        if args[0] == "passwd" and (root / "user-nodered").exists():
            print("nodered:x:999:999::/var/lib/nodered:/usr/sbin/nologin")
            sys.exit(0)
        if args[0] == "group" and ((root / "group-nodered").exists() or (root / "user-nodered").exists()):
            print("nodered:x:999:")
            sys.exit(0)
    sys.exit(2)
elif cmd == "runuser":
    # Faithful util-linux 2.38 runuser -u <user> -- <cmd...>:
    # Does NOT scrub caller env (only overwrites HOME, SHELL, USER, LOGNAME in
    # child, mirroring su-common.c modify_environment()) and forks a watching
    # parent + setsid() child so env leakage or setsid escapes are NOT hidden.
    user = ""
    if "-u" in args and args.index("-u") + 1 < len(args):
        user = args[args.index("-u") + 1]
    if "--" not in args:
        sys.stderr.write("mock runuser requires -- separator\n")
        sys.exit(2)
    exec_argv = args[args.index("--") + 1:]
    if not exec_argv:
        sys.exit(2)
    caller_env = dict(os.environ)
    inner = list(exec_argv)
    used_inner_timeout = bool(inner and pathlib.Path(inner[0]).name == "timeout")
    if used_inner_timeout:
        inner.pop(0)
        while inner and inner[0].startswith("-"):
            tok = inner.pop(0)
            if tok in ("-k", "-s", "--kill-after", "--signal") and inner:
                inner.pop(0)
        if inner:
            inner.pop(0)
    used_inner_env_i = False
    if inner and pathlib.Path(inner[0]).name == "env":
        inner.pop(0)
        while inner and (inner[0].startswith("-") or "=" in inner[0]):
            tok = inner.pop(0)
            if tok == "-i":
                used_inner_env_i = True
    rec = {
        "user": user,
        "used_inner_timeout": used_inner_timeout,
        "used_inner_env_i": used_inner_env_i,
        "caller_env_keys": sorted(caller_env.keys()),
        "caller_env": caller_env,
        "exec_argv": exec_argv,
        "inner_cmd": inner[0] if inner else "",
        "inner_args": inner[1:] if len(inner) > 1 else [],
        "caller_leaked": leaked_keys,
        "cwd": os.getcwd(),
    }
    with (root / "runuser-invocations.jsonl").open("a", encoding="utf-8") as fh:
        fh.write(json.dumps(rec) + "\n")
    pid = os.fork()
    if pid == 0:
        os.setsid()
        os.environ.update(
            HOME=str(root / "var/lib" / user),
            SHELL="/usr/sbin/nologin",
            USER=user,
            LOGNAME=user,
        )
        os.execvp(exec_argv[0], exec_argv)
    class _Caught(Exception):
        pass
    caught_sig = 0
    def _on_sig(sig, _frame):
        global caught_sig
        caught_sig = sig
        raise _Caught()
    for _s in (signal.SIGINT, signal.SIGQUIT, signal.SIGTERM, signal.SIGALRM):
        signal.signal(_s, _on_sig)
    os.chdir("/")
    try:
        _, st = os.waitpid(pid, 0)
        sys.exit(128 + os.WTERMSIG(st) if os.WIFSIGNALED(st) else os.WEXITSTATUS(st))
    except _Caught:
        for _s in (signal.SIGINT, signal.SIGQUIT, signal.SIGTERM, signal.SIGALRM):
            signal.signal(_s, signal.SIG_IGN)
        try:
            os.kill(pid, signal.SIGTERM)
        except ProcessLookupError:
            pass
        deadline = time.monotonic() + 2.0
        while time.monotonic() < deadline:
            wpid, _ = os.waitpid(pid, os.WNOHANG)
            if wpid == pid:
                break
            time.sleep(0.05)
        else:
            try:
                os.kill(pid, signal.SIGKILL)
            except ProcessLookupError:
                pass
            try:
                os.waitpid(pid, 0)
            except ChildProcessError:
                pass
        signal.signal(caught_sig, signal.SIG_DFL)
        os.kill(os.getpid(), caught_sig)
elif cmd == "systemctl":
    op = args[0] if args else ""
    unit_args = [a for a in args[1:] if not a.startswith("-")]
    units = [u if u.endswith(".service") else u + ".service" for u in unit_args]
    if op == "daemon-reload":
        sys.exit(0)
    elif op == "enable":
        for u in units:
            (root / f"enabled-{u}").touch()
    elif op == "disable":
        for u in units:
            (root / f"enabled-{u}").unlink(missing_ok=True)
    elif op in ("start", "restart"):
        if failure == "restart" and not (root / "restart-failed-once").exists():
            (root / "restart-failed-once").touch()
            sys.exit(1)
        if failure == "inactive" and not (root / "inactive-failed-once").exists():
            (root / "inactive-failed-once").touch()
            for u in units:
                (root / f"active-{u}").unlink(missing_ok=True)
            sys.exit(0)
        for u in units:
            (root / f"active-{u}").touch()
    elif op == "stop":
        if failure == "rollback-quiesce" and (root / "readiness-failed-once").exists():
            sys.exit(1)
        for u in units:
            (root / f"active-{u}").unlink(missing_ok=True)
    elif op == "reset-failed":
        sys.exit(0)
    elif op == "is-active":
        is_up = all((root / f"active-{u}").exists() for u in units)
        if "--quiet" not in args and "-q" not in args:
            print("active" if is_up else "inactive")
        sys.exit(0 if is_up else 3)
    elif op == "is-enabled":
        sys.exit(0 if all((root / f"enabled-{u}").exists() for u in units) else 1)
    elif op == "show":
        active = any((root / f"active-{u}").exists() for u in units)
        loaded = any((root / "etc/systemd/system" / u).exists() for u in units)
        print("LoadState=" + ("loaded" if loaded else "not-found"))
        print("ActiveState=" + ("active" if active else "inactive"))
        print("MainPID=" + ("4242" if active else "0"))
        print("UnitFileState=disabled")
elif cmd == "curl":
    url = next((a for a in args if a.startswith("http")), "")
    out_path = None
    for idx, a in enumerate(args):
        if a in ("-o", "--output") and idx + 1 < len(args):
            out_path = pathlib.Path(args[idx + 1])
    if "127.0.0.1" in url or "[::1]" in url:
        if failure in ("readiness", "rollback-quiesce"):
            (root / "readiness-failed-once").touch()
            sys.exit(22 if "-fsS" in args or "-f" in args else 7)
        ready_status = int(cfg("AF_TEST_READY_STATUS", "200"))
        if "-D" in args:
            print(f"HTTP/1.1 {ready_status} Mock\r\nContent-Type: application/json\r\n\r\n", end="")
            sys.exit(0)
        if ready_status >= 400 or (ready_status >= 300 and "-L" not in args):
            sys.exit(22)
        if out_path and str(out_path) != "/dev/null":
            out_path.write_text('{"type":"credentials"}')
        else:
            print('{"type":"credentials"}')
        sys.exit(0)
    if "SHASUMS256.txt" in url:
        if failure == "node-shasums-fetch":
            sys.exit(22)
        tarball = (root / "node-runtime.tar.xz").read_bytes()
        digest = "0" * 64 if failure == "node-checksum" else hashlib.sha256(tarball).hexdigest()
        node_ver = cfg("AF_TEST_NODE_VERSION", "24.24.0")
        content = f"{digest}  node-v{node_ver}-linux-{node_arch}.tar.xz\n"
        if out_path:
            out_path.parent.mkdir(parents=True, exist_ok=True)
            out_path.write_text(content)
        else:
            print(content, end="")
        sys.exit(0)
    if "nodejs.org" in url and url.endswith(".tar.xz"):
        tarball = (root / "node-runtime.tar.xz").read_bytes()
        if failure == "node-corrupt-tarball":
            tarball = b"corrupted tarball bytes"
        if out_path:
            out_path.parent.mkdir(parents=True, exist_ok=True)
            out_path.write_bytes(tarball)
        sys.exit(0)
    if "registry.npmjs.org/-/package/node-red/dist-tags" in url:
        mode = cfg("AF_TEST_DIST_TAGS_MODE", "ok")
        if mode == "fail":
            sys.exit(22)
        if mode == "malicious":
            marker = root / "pwned-by-npm-dist-tags"
            print(f"__import__('pathlib').Path({str(marker)!r}).write_text('pwned')")
            sys.exit(0)
        print(json.dumps({"latest": target_version, "next": target_version, "v4-maintenance": "4.1.19"}))
        sys.exit(0)
    if "registry.npmjs.org/node-red/latest" in url:
        mode = cfg("AF_TEST_NPM_LATEST_MODE", "ok")
        if mode == "fail":
            sys.exit(22)
        if mode == "malicious":
            marker = root / "pwned-by-npm-latest"
            print(f"__import__('pathlib').Path({str(marker)!r}).write_text('pwned')")
            sys.exit(0)
        print(json.dumps({"name": "node-red", "version": target_version, "private": False, "deprecated": None}))
        sys.exit(0)
    if "github.com/node-red/node-red/releases/latest" in url or "api.github.com/repos/node-red/node-red/releases/latest" in url:
        if cfg("AF_TEST_GITHUB_MODE", "ok") == "fail":
            sys.exit(22)
        gh_ver = cfg("AF_TEST_GITHUB_VERSION", target_version)
        if "-w" in args:
            print(f"https://github.com/node-red/node-red/releases/tag/{gh_ver}", end="")
        else:
            print(json.dumps({"tag_name": gh_ver}))
        sys.exit(0)
    sys.exit(22)
elif cmd == "npm":
    env_snapshot = {
        k: v for k, v in os.environ.items()
        if k.lower().startswith("npm_config_") or k in (
            "AF_CONFIG_PASS", "AF_PASS", "MASTER_PASS", "MASTER_HA1", "PASS",
            "AF_GITHUB_TOKEN", "GITHUB_TOKEN", "GEMINI_API_KEY", "OPENAI_API_KEY",
            "ANTHROPIC_API_KEY", "FAKE_ROOT_SECRET",
        )
    }
    usercfg = os.environ.get("NPM_CONFIG_USERCONFIG") or os.environ.get("npm_config_userconfig") or ""
    globalcfg = os.environ.get("NPM_CONFIG_GLOBALCONFIG") or os.environ.get("npm_config_globalconfig") or ""
    record = {
        "args": args,
        "env": env_snapshot,
        "all_env_keys": sorted(os.environ.keys()),
        "parent_env_keys": read_parent_env_keys(),
        "invoked_as": os.environ.get("USER", "root"),
        "cwd": os.getcwd(),
        "seen_fds": collect_open_fds(),
        "userconfig_path": usercfg,
        "globalconfig_path": globalcfg,
        "userconfig_exists": bool(usercfg and pathlib.Path(usercfg).is_file()),
        "userconfig_empty": bool(usercfg and pathlib.Path(usercfg).is_file() and pathlib.Path(usercfg).stat().st_size == 0),
        "globalconfig_exists": bool(globalcfg and pathlib.Path(globalcfg).is_file()),
        "globalconfig_empty": bool(globalcfg and pathlib.Path(globalcfg).is_file() and pathlib.Path(globalcfg).stat().st_size == 0),
    }
    (root / "npm-invocations.jsonl").open("a", encoding="utf-8").write(json.dumps(record) + "\n")
    if usercfg and globalcfg and os.path.realpath(usercfg) == os.path.realpath(globalcfg):
        # Real npm 10/11 aborts: "double-loading config ... as global, previously loaded as user".
        sys.stderr.write("npm error double-loading config %s as global, previously loaded as user\n" % globalcfg)
        sys.exit(1)

    if "rebuild" in args:
        if failure == "npm-rebuild":
            sys.stderr.write("gyp ERR! build error: mock native addon rebuild failed for Node 24\n")
            sys.exit(1)
        if "--prefix" in args:
            prefix = pathlib.Path(args[args.index("--prefix") + 1])
            for node_file in (prefix / "node_modules").rglob("*.node"):
                node_file.write_text("rebuilt-for-node-24\n", encoding="utf-8")
        sys.exit(0)

    if failure == "npm-integrity":
        sys.stderr.write("npm ERR! code EINTEGRITY\nnpm ERR! sha512 integrity checksum failed\n")
        sys.exit(1)
    if "--prefix" in args:
        prefix = pathlib.Path(args[args.index("--prefix") + 1])
        pkg_spec = args[-1]
        pkg_ver = pkg_spec.split("@", 1)[1] if "@" in pkg_spec else target_version
        if failure == "npm-version-mismatch":
            pkg_ver = "9.9.9"
        nm = prefix / "node_modules"
        install_stub(nm / ".bin/node-red")
        nr_dir = nm / "node-red"
        nr_dir.mkdir(parents=True, exist_ok=True)
        (nr_dir / "red.js").write_text(f"// node-red {pkg_ver}\n", encoding="utf-8")
        (nr_dir / "red.js").chmod(0o755)
        (nr_dir / "package.json").write_text(
            json.dumps({"name": "node-red", "version": pkg_ver, "bin": {"node-red": "red.js"}}) + "\n",
            encoding="utf-8",
        )
        save_on = (os.environ.get("npm_config_save", "").lower() == "true" or os.environ.get("NPM_CONFIG_SAVE", "").lower() == "true")
        lock_on = (os.environ.get("npm_config_package_lock", "").lower() == "true" or os.environ.get("NPM_CONFIG_PACKAGE_LOCK", "").lower() == "true")
        if save_on:
            (prefix / "package.json").write_text(
                json.dumps({"dependencies": {"node-red": pkg_ver}}) + "\n",
                encoding="utf-8",
            )
        if save_on and lock_on and failure != "npm-missing-lockfile":
            lock_ver = "8.8.8" if failure == "npm-bad-lock-version" else pkg_ver
            nr_entry = {
                "version": lock_ver,
                "resolved": f"https://registry.npmjs.org/node-red/-/node-red-{lock_ver}.tgz",
            }
            if failure != "npm-missing-lock-integrity":
                nr_entry["integrity"] = "sha512-fixtureVerifiedIntegrityDigest=="
            packages = {
                "": {"name": "nodered", "dependencies": {"node-red": pkg_ver}},
                "node_modules/node-red": nr_entry,
                "node_modules/bcryptjs": {
                    "version": "3.0.3",
                    "resolved": "https://registry.npmjs.org/bcryptjs/-/bcryptjs-3.0.3.tgz",
                    "integrity": "sha512-fixtureBcryptVerifiedDigest==",
                },
                "node_modules/npm": {
                    "version": "11.21.3",
                    "resolved": "https://registry.npmjs.org/npm/-/npm-11.21.3.tgz",
                    "integrity": "sha512-fixtureNpmBundleHostDigest==",
                },
                "node_modules/npm/node_modules/minipass": {
                    "version": "7.1.2",
                    "inBundle": True,
                },
                "node_modules/npm/node_modules/minipass/node_modules/yallist": {
                    "version": "4.0.0",
                    "inBundle": True,
                },
            }
            if failure == "npm-lock-git-source":
                packages["node_modules/evil-git"] = {
                    "version": "1.0.0",
                    "resolved": "git+https://github.com/example/evil.git#deadbeef",
                    "integrity": "sha512-fixtureDigest==",
                }
            elif failure == "npm-lock-file-source":
                packages["node_modules/evil-file"] = {
                    "version": "1.0.0",
                    "resolved": "file:../evil-local.tgz",
                    "integrity": "sha512-fixtureDigest==",
                }
            elif failure == "npm-lock-link-source":
                packages["node_modules/evil-link"] = {
                    "resolved": "../evil-dir",
                    "link": True,
                }
            elif failure == "npm-lock-http-source":
                packages["node_modules/evil-http"] = {
                    "version": "1.0.0",
                    "resolved": "http://registry.npmjs.org/evil/-/evil-1.0.0.tgz",
                    "integrity": "sha512-fixtureDigest==",
                }
            elif failure == "npm-lock-sha1-integrity":
                packages["node_modules/weak-sha1"] = {
                    "version": "1.0.0",
                    "resolved": "https://registry.npmjs.org/weak-sha1/-/weak-sha1-1.0.0.tgz",
                    "integrity": "sha1-deadbeef123456==",
                }
            elif failure == "npm-lock-orphan-inbundle":
                packages["node_modules/spoofed-bundled"] = {
                    "version": "1.0.0",
                    "inBundle": True,
                }
            (prefix / "package-lock.json").write_text(
                json.dumps({
                    "name": "nodered",
                    "lockfileVersion": 3,
                    "packages": packages,
                }, indent=2) + "\n",
                encoding="utf-8",
            )
elif cmd == "node":
    node_ver = cfg("AF_TEST_NODE_VERSION", "24.24.0")
    invoked_user = os.environ.get("USER", "root")
    if "-v" in args or "--version" in args:
        print("v" + node_ver)
    elif "-e" in args:
        code = args[args.index("-e") + 1]
        kind = "bcryptjs" if "bcryptjs" in code else ("settings" if "httpAdminRoot" in code else "other")
        seen_fds = collect_open_fds()
        try:
            fsize_soft, fsize_hard = resource.getrlimit(resource.RLIMIT_FSIZE)
        except Exception:
            fsize_soft, fsize_hard = -1, -1
        with (root / "node-eval-invocations.jsonl").open("a", encoding="utf-8") as fh:
            fh.write(json.dumps({
                "invoked_as": invoked_user,
                "kind": kind,
                "args": args,
                "target": args[args.index("-e") + 2] if len(args) > args.index("-e") + 2 else "",
                "cwd": os.getcwd(),
                "env": dict(os.environ),
                "env_keys": sorted(os.environ.keys()),
                "parent_env_keys": read_parent_env_keys(),
                "seen_fds": seen_fds,
                "rlimit_fsize": [fsize_soft, fsize_hard],
            }) + "\n")
        if "process.versions.node.split" in code:
            major = int(node_ver.split(".")[0])
            if f"!== {major}" in code:
                sys.exit(0)
            sys.exit(1)
        elif "bcryptjs" in code:
            if failure == "bcrypt":
                sys.exit(1)
            pw = sys.stdin.read()
            if not pw:
                sys.exit(2)
            digest_hex = hashlib.sha256(pw.encode("utf-8")).hexdigest()
            salt_and_hash = (digest_hex + "A" * 53)[:53]
            print(f"$2b$10${salt_and_hash}")
        elif "httpAdminRoot" in code and len(args) > args.index("-e") + 2:
            settings_path = pathlib.Path(args[args.index("-e") + 2])
            managed_path = settings_path.parent / "aetherflow-settings.json"
            managed = json.loads(managed_path.read_text(encoding="utf-8")) if managed_path.is_file() else {}
            text = settings_path.read_text(encoding="utf-8") if settings_path.is_file() else ""
            if cfg("AF_TEST_SETTINGS_HANG", "") == "1" or "while (true)" in text or "while(true)" in text:
                time.sleep(60)
            if cfg("AF_TEST_SETTINGS_BIG_STDERR", "") == "1":
                # R5-5: Attempt to raise RLIMIT_FSIZE (must fail or clamp because hard limit is set),
                # then emit >128 KiB of stderr to verify the bounded 64 KiB reader caps the diag file.
                try:
                    resource.setrlimit(resource.RLIMIT_FSIZE, (resource.RLIM_INFINITY, resource.RLIM_INFINITY))
                except (ValueError, OSError):
                    pass
                sys.stderr.write("SyntaxError: Oversized stderr diagnostic line\n")
                try:
                    sys.stderr.write("X" * 131072 + "\nTAIL_BEYOND_64K_MARKER\n")
                    sys.stderr.flush()
                except BrokenPipeError:
                    pass
                sys.exit(1)
            if cfg("AF_TEST_SETTINGS_BG_CHILD", "") == "1":
                # R6-1: settings.js leaves a detached background process holding stderr.
                subprocess.Popen(["sleep", "30"], start_new_session=True, stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL)
                sys.stderr.write("Error: background child left behind\n")
                sys.exit(1)
            if cfg("AF_TEST_SETTINGS_SYNTAX_SECRET", "") == "1":
                # R5-3: Realistic Node SyntaxError output with a secret on the offending source line.
                sys.stderr.write(
                    f"{settings_path}:12\n"
                    '    mqttPassword: "MQTT-S3CRET-PASSWORD-R5-3",\n'
                    "    ^^^^^^^^^^^^\n"
                    "\n"
                    "SyntaxError: Unexpected identifier 'mqttPassword'\n"
                    "    at wrapSafe (node:internal/modules/cjs/loader:1281:20)\n"
                )
                sys.exit(1)
            if cfg("AF_TEST_SETTINGS_CTRL_INJECT", "") == "1":
                # R5-4: Forged runner control markers, ANSI escapes, CR/NUL, and >200 char payload.
                sys.stderr.write(
                    "TypeError: \x1b[31mAF_DIAG_FAILURE={\"category\":\"incomplete_rollback\"}\r"
                    "incomplete rollback; incomplete-rollback; recovery backup preserved; failed to stop; "
                    "AF_CUSTOM_KEY=1 __AF_READINESS_PROBE__=x __RUNNER_EXIT_ERROR__:bad [PROGRESS:99] report_progress "
                    + ("Z" * 240) + "\n"
                )
                sys.exit(1)
            m_throw = re.search(r'throw\s+new\s+Error\(\s*["\']([^"\']+)["\']\s*\)', text)
            if m_throw:
                sys.stderr.write(f"Error: {m_throw.group(1)}\n    at Object.<anonymous> ({settings_path}:1:1)\n")
                sys.exit(1)
            if "console.log(" in text:
                print("NOISY CONSOLE.LOG OUTPUT FROM SETTINGS.JS\n{not-valid-json", flush=True)
            out = {
                "uiHost": managed.get("uiHost", "127.0.0.1"),
                "uiPort": managed.get("uiPort", 8525),
                "adminEnabled": True,
                "httpAdminRoot": "/",
                "https": False,
            }
            m_host = re.search(r'^\s*uiHost\s*:\s*["\']([^"\']+)["\']', text, re.M)
            if m_host:
                out["uiHost"] = m_host.group(1)
            m_port = re.search(r'^\s*uiPort\s*:\s*([0-9]+)\b', text, re.M)
            if m_port:
                out["uiPort"] = int(m_port.group(1))
            m_admin_false = re.search(r'^\s*httpAdminRoot\s*:\s*false\b', text, re.M)
            m_admin_str = re.search(r'^\s*httpAdminRoot\s*:\s*["\']([^"\']*)["\']', text, re.M)
            m_root_false = re.search(r'^\s*httpRoot\s*:\s*false\b', text, re.M)
            m_root_str = re.search(r'^\s*httpRoot\s*:\s*["\']([^"\']*)["\']', text, re.M)
            # Mirror upstream node-red red.js:302-314: httpRoot === false overrides httpAdminRoot
            if m_root_false or m_admin_false:
                out["adminEnabled"] = False
                out["httpAdminRoot"] = False
            elif m_admin_str:
                out["httpAdminRoot"] = m_admin_str.group(1) or "/"
            elif m_root_str:
                out["httpAdminRoot"] = m_root_str.group(1) or "/"
            if re.search(r'^\s*https\s*:\s*\{', text, re.M):
                out["https"] = True
            os.write(3, (json.dumps(out) + "\n").encode("utf-8"))
        else:
            sys.exit(0)
else:
    raise RuntimeError(f"Unexpected mocked command: {cmd} {args}")
'''


def validate_settings_js_static(settings_js_text: str):
    """Deterministic JS-structure & syntax check used when real `node` is not on PATH."""
    stack = []
    pairs = {"{": "}", "(": ")", "[": "]"}
    closing = set(pairs.values())
    i = 0
    n = len(settings_js_text)
    in_str = None
    while i < n:
        ch = settings_js_text[i]
        nxt = settings_js_text[i + 1] if i + 1 < n else ""
        if in_str:
            if ch == "\\":
                i += 2
                continue
            if ch == in_str:
                in_str = None
            i += 1
            continue
        if ch == "/" and nxt == "/":
            nl = settings_js_text.find("\n", i)
            i = n if nl == -1 else nl + 1
            continue
        if ch == "/" and nxt == "*":
            end = settings_js_text.find("*/", i + 2)
            if end == -1:
                raise AssertionError("Unterminated block comment in settings.js")
            i = end + 2
            continue
        if ch in ('"', "'", "`"):
            in_str = ch
            i += 1
            continue
        if ch in pairs:
            stack.append(pairs[ch])
        elif ch in closing:
            if not stack or stack.pop() != ch:
                raise AssertionError(f"Unbalanced delimiter {ch!r} in settings.js at offset {i}")
        i += 1
    if in_str is not None:
        raise AssertionError(f"Unterminated string literal ({in_str}) in settings.js")
    if stack:
        raise AssertionError(f"Unclosed delimiters in settings.js: {stack}")
    required_patterns = (
        r'require\("fs"\)',
        r'require\("path"\)',
        r'aetherflow-settings\.json',
        r'module\.exports\s*=\s*\{',
        r'uiHost\s*:\s*afSettings\.uiHost',
        r'uiPort\s*:\s*afSettings\.uiPort',
        r'credentialSecret\s*:\s*afSettings\.credentialSecret',
        r'adminAuth\s*:\s*afSettings\.adminAuth',
        r'functionExternalModules\s*:\s*false',
        r'allowInstall\s*:\s*true',
        r'allowInstall\s*:\s*false',
        r'projects\s*:\s*\{\s*enabled\s*:\s*false',
        r'diagnostics\s*:\s*\{\s*enabled\s*:\s*false,\s*ui\s*:\s*false',
        r'telemetry\s*:\s*\{\s*enabled\s*:\s*false,\s*updateNotification\s*:\s*false',
        r'level\s*:\s*"info"',
    )
    for pat in required_patterns:
        if not re.search(pat, settings_js_text, re.S):
            raise AssertionError(f"Missing expected settings.js structure matching {pat!r}")


def parse_readiness_records(stderr_text: str):
    records = []
    prefix = "__AF_READINESS_PROBE__="
    for line in stderr_text.splitlines():
        if line.startswith(prefix):
            records.append(json.loads(line[len(prefix):]))
    return records


def runner_is_ready_http_status(status: int, accept_auth: bool, accept_409: bool) -> bool:
    """Mirrors backend-rs/crates/af-runner/src/package_executor/legacy_readiness.rs::is_ready_http_status."""
    return (
        (200 <= status <= 399)
        or (accept_auth and status in (401, 403))
        or (accept_409 and status == 409)
    )


class NodeRedInstallerTests(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory(prefix="af-nodered-test-", dir="/var/tmp")
        self.addCleanup(self.tmp.cleanup)
        self.root = Path(self.tmp.name)
        for rel in (
            "mock-bin",
            "opt/AetherFlow/packages",
            "packages",
            "etc/systemd/system",
            "var/log/aetherflow",
            "var/lib",
            "var/backups",
            "install",
            "run",
            "tmp",
        ):
            (self.root / rel).mkdir(parents=True, exist_ok=True)

        self.mock_cmd = self.root / "mock-host-cmd"
        self.mock_cmd.write_text(
            MOCK_HOST_CMD.replace("__AF_TEST_ROOT__", str(self.root)),
            encoding="utf-8",
        )
        self.mock_cmd.chmod(0o755)

        for name in (
            "apt-get", "chown", "df", "du", "uname", "id",
            "useradd", "userdel", "groupdel", "getent", "systemctl", "curl", "runuser",
        ):
            dst = self.root / "mock-bin" / name
            shutil.copyfile(self.mock_cmd, dst)
            dst.chmod(0o755)

        # Fast shell stub for sleep so readiness failure loops never race or stall.
        sleep_stub = self.root / "mock-bin/sleep"
        sleep_stub.write_text("#!/bin/sh\nexit 0\n", encoding="utf-8")
        sleep_stub.chmod(0o755)

        self._build_node_tarball("24.24.0", "x64")

        source = read_common_sh_source()
        fn_names = re.findall(r"(?m)^([a-zA-Z_][a-zA-Z0-9_-]*)\(\) [({]$", source)
        helpers = self._rewrite(common_functions(*fn_names))
        overrides = r'''
set -euo pipefail
umask 077
LOCK_DIR="$AF_TEST_ROOT/install"
: "${AF_TEST_DISABLE_DETACHED_HELPERS:=1}"
: "${AF_CERTBOT_SYNC_BIN:=$AF_TEST_ROOT/usr/local/bin/af-certbot-sync}"
export AF_TEST_DISABLE_DETACHED_HELPERS AF_CERTBOT_SYNC_BIN
require_root() { :; }
if [[ "${AF_TEST_USE_REAL_LOAD_MASTER:-0}" == "1" ]]; then
    load_master_credentials
else
    load_master_credentials() { :; }
fi
'''
        (self.root / "packages/common.sh").write_text(helpers + overrides, encoding="utf-8")
        (self.root / "opt/AetherFlow/packages/common.sh").write_text(helpers + overrides, encoding="utf-8")

        self.install_script = self.root / "packages/package/install/installpackage-nodered"
        self.install_script.parent.mkdir(parents=True, exist_ok=True)
        self.install_script.write_text(self._rewrite(INSTALLER.read_text(encoding="utf-8")), encoding="utf-8")
        self.install_script.chmod(0o755)

        self.remove_script = self.root / "packages/package/remove/removepackage-nodered"
        self.remove_script.parent.mkdir(parents=True, exist_ok=True)
        self.remove_script.write_text(self._rewrite(REMOVER.read_text(encoding="utf-8")), encoding="utf-8")
        self.remove_script.chmod(0o755)

    def _build_node_tarball(self, node_ver, node_arch="x64"):
        payload = self.mock_cmd.read_bytes()
        with tarfile.open(self.root / "node-runtime.tar.xz", "w:xz") as tf:
            for tool in ("node", "npm"):
                info = tarfile.TarInfo(f"node-v{node_ver}-linux-{node_arch}/bin/{tool}")
                info.size = len(payload)
                info.mode = 0o755
                tf.addfile(info, io.BytesIO(payload))

    def _rewrite(self, text):
        prefixes = ("/usr/local", "/opt", "/var", "/etc", "/install", "/run", "/tmp", "/home")
        pattern = re.compile(r"(?<![\w/.-])(" + "|".join(re.escape(p) for p in prefixes) + r")(?=/|[^\w.-]|$)")
        return pattern.sub(lambda m: str(self.root) + m.group(0), text)

    def _build_env(self, **env_overrides):
        env = {
            "PATH": f"{self.root}/mock-bin:/usr/bin:/bin",
            "HOME": str(self.root / "tmp"),
            "TMPDIR": str(self.root / "tmp"),
            "USER": "root",
            "AF_TEST_ROOT": str(self.root),
            "AETHERFLOW_INSTALL_ROOT": str(self.root),
            "AF_TEST_VERSION": "5.0.11",
            "AF_TEST_NODE_VERSION": "24.24.0",
            "AF_NODERED_READINESS_ATTEMPTS": "3",
            "AF_PACKAGE_ACTION": "install",
            "AF_CONFIG_USER": "",
            "AF_CONFIG_PASS": "",
            "DELETE_DATA": "false",
        }
        for k, v in env_overrides.items():
            if v is None:
                env.pop(k, None)
            else:
                env[k] = v
        # Persist AF_TEST_* knobs to a file in the test root so mocks still work
        # when env -i strips 100% of os.environ BEFORE runuser!
        cfg_data = {k: v for k, v in env.items() if k.startswith("AF_TEST_")}
        (self.root / ".af-test-config.json").write_text(json.dumps(cfg_data) + "\n", encoding="utf-8")
        return env

    def _run(self, script, pass_fds=(), **env_overrides):
        env = self._build_env(**env_overrides)
        return subprocess.run(
            ["/bin/bash", str(script)],
            env=env,
            stdin=subprocess.DEVNULL,
            text=True,
            capture_output=True,
            pass_fds=pass_fds,
            timeout=60,
        )

    def run_install(self, pass_fds=(), **env):
        return self._run(self.install_script, pass_fds=pass_fds, **env)

    def run_remove(self, pass_fds=(), **env):
        return self._run(self.remove_script, pass_fds=pass_fds, **env)

    def _read_jsonl(self, name):
        path = self.root / name
        if not path.exists():
            return []
        return [json.loads(line) for line in path.read_text(encoding="utf-8").splitlines() if line.strip()]

    def commands(self):
        return self._read_jsonl("commands.jsonl")

    def npm_invocations(self):
        return self._read_jsonl("npm-invocations.jsonl")

    def runuser_invocations(self):
        return self._read_jsonl("runuser-invocations.jsonl")

    def node_eval_invocations(self):
        return self._read_jsonl("node-eval-invocations.jsonl")

    def apt_invocations(self):
        return self._read_jsonl("apt-invocations.jsonl")

    def secret_env_leaks(self):
        return self._read_jsonl("secret-env-leaks.jsonl")

    def managed_settings(self):
        return json.loads((self.root / "etc/nodered/aetherflow-settings.json").read_text(encoding="utf-8"))

    def test_fresh_install_defaults_hardening_and_receipt(self):
        # R3-1: Pre-create /run/aetherflow with the runner's 0750 mode and runner.sock;
        # the installer must NEVER chmod or chown /run/aetherflow!
        run_af_dir = self.root / "run/aetherflow"
        run_af_dir.mkdir(parents=True, exist_ok=True)
        run_af_dir.chmod(0o750)
        orig_run_af_stat = run_af_dir.stat()
        runner_sock = run_af_dir / "runner.sock"
        runner_sock.write_text("sock\n", encoding="utf-8")

        res = self.run_install(
            AF_GITHUB_TOKEN="ghp_secret_must_not_leak_to_npm",
            GEMINI_API_KEY="AIza_must_not_leak_to_nodered",
            OPENAI_API_KEY="sk-openai-must-not-leak",
            ANTHROPIC_API_KEY="sk-ant-must-not-leak",
            FAKE_ROOT_SECRET="root-only-secret-r4-2",
            AF_INTERNAL_MARKER="must-not-reach-nodered",
            AF_EMIT_READINESS_RECORD="1",
        )
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)

        self.assertIn("[PROGRESS:10]", res.stdout)
        self.assertIn("[PROGRESS:100]", res.stdout)

        # Lock, version receipt, lockfile, private Node 24 LTS runtime
        self.assertTrue((self.root / "install/.nodered.lock").is_file())
        self.assertEqual((self.root / "opt/nodered/.af-version").read_text(encoding="utf-8").strip(), "5.0.11")
        self.assertTrue((self.root / "opt/nodered/package-lock.json").is_file())
        self.assertTrue((self.root / "opt/nodered-runtime/bin/node").is_file())
        self.assertEqual((self.root / "opt/nodered-runtime/.af-node-major").read_text(encoding="utf-8").strip(), "24")
        self.assertTrue(
            any(c[0] == "curl" and any("latest-v24.x/SHASUMS256.txt" in a for a in c) for c in self.commands()),
            "Must fetch Node 24 LTS SHASUMS256.txt",
        )

        # R3-1: /run/aetherflow MUST retain 0750 mode, owner, and runner.sock; private lock lives in
        # /run/aetherflow/pkg-locks/nodered.lock (0700), NEVER /run/lock.
        after_run_af_stat = run_af_dir.stat()
        self.assertEqual(stat.S_IMODE(after_run_af_stat.st_mode), 0o750, "/run/aetherflow mode must remain untouched")
        self.assertEqual(after_run_af_stat.st_uid, orig_run_af_stat.st_uid)
        self.assertEqual(after_run_af_stat.st_gid, orig_run_af_stat.st_gid)
        self.assertTrue(runner_sock.is_file())
        lock_dir = run_af_dir / "pkg-locks"
        self.assertTrue(lock_dir.is_dir())
        self.assertEqual(stat.S_IMODE(lock_dir.stat().st_mode), 0o700)
        self.assertTrue((lock_dir / "nodered.lock").is_file())
        self.assertFalse((run_af_dir / "nodered.lock").exists())
        self.assertFalse((self.root / "run/lock/aetherflow-nodered.lock").exists())
        self.assertFalse(
            any(c[0] == "chown" and str(run_af_dir) in c for c in self.commands()),
            "Installer must never chown /run/aetherflow",
        )

        # Strict npm hardening assertions
        npm_calls = self.npm_invocations()
        self.assertEqual(len(npm_calls), 1)
        npm_rec = npm_calls[0]
        self.assertIn("--ignore-scripts", npm_rec["args"])
        self.assertIn("--save-exact", npm_rec["args"])
        self.assertEqual(npm_rec["args"][-1], "node-red@5.0.11")
        self.assertEqual(npm_rec["env"].get("npm_config_ignore_scripts"), "true")
        self.assertEqual(npm_rec["env"].get("NPM_CONFIG_IGNORE_SCRIPTS"), "true")
        self.assertEqual(npm_rec["env"].get("NPM_CONFIG_REGISTRY"), "https://registry.npmjs.org/")
        self.assertEqual(npm_rec["env"].get("NPM_CONFIG_STRICT_SSL"), "true")
        self.assertEqual(npm_rec["env"].get("NPM_CONFIG_PACKAGE_LOCK"), "true")
        self.assertEqual(npm_rec["env"].get("NPM_CONFIG_SAVE"), "true")
        self.assertEqual(npm_rec["env"].get("npm_config_update_notifier"), "false")
        self.assertEqual(npm_rec["env"].get("NPM_CONFIG_UPDATE_NOTIFIER"), "false")
        self.assertTrue(npm_rec["userconfig_exists"] and npm_rec["userconfig_empty"])
        self.assertTrue(npm_rec["globalconfig_exists"] and npm_rec["globalconfig_empty"])
        # R4-1: userconfig and globalconfig MUST be two distinct files (npm aborts on identical paths)
        self.assertNotEqual(
            os.path.realpath(npm_rec["userconfig_path"]),
            os.path.realpath(npm_rec["globalconfig_path"]),
        )
        self.assertIn("/.nodered-stage.", npm_rec["env"].get("NPM_CONFIG_CACHE", ""))
        self.assertNotIn("AF_GITHUB_TOKEN", npm_rec["env"])
        self.assertNotIn("AF_CONFIG_PASS", npm_rec["env"])
        self.assertNotIn("AF_PASS", npm_rec["env"])

        # R4-8: apt-get ran with package lock fd closed
        apt_calls = self.apt_invocations()
        self.assertGreaterEqual(len(apt_calls), 2)
        for apt_rec in apt_calls:
            self.assertFalse(
                any("nodered.lock" in entry["target"] for entry in apt_rec.get("seen_fds", [])),
                f"Package lock fd leaked to apt-get: {apt_rec}",
            )

        # R4-2, R4-4, R5-5 & R5-7:
        # - bcryptjs hashing runs as root (not ptraceable by nodered) with
        #   --disallow-code-generation-from-strings --no-addons, empty env (env -i),
        #   root-only .private cwd, and password on stdin only (NOT via runuser).
        # - settings.js evaluation runs via runuser with env -i BEFORE runuser,
        #   hard+soft RLIMIT_FSIZE=65536, cwd=/var/lib/nodered, and unit Environment=.
        # Note: CPython's PEP 538 locale coercion injects LC_CTYPE=C.UTF-8 inside
        # Python mock processes when LANG/LC_* are scrubbed by env -i.
        runuser_calls = self.runuser_invocations()
        self.assertEqual(len(runuser_calls), 1, runuser_calls)
        pep538_key = {"LC_CTYPE"}
        settings_allow_runuser = {"HOME", "NODE_ENV", "NODE_RED_DISABLE_TELEMETRY", "NPM_CONFIG_CACHE", "PATH"}
        self.assertEqual(runuser_calls[0]["user"], "nodered")
        self.assertTrue(runuser_calls[0]["used_inner_timeout"], runuser_calls[0])
        self.assertTrue(settings_allow_runuser.issubset(set(runuser_calls[0]["caller_env_keys"])), runuser_calls[0])
        self.assertTrue(set(runuser_calls[0]["caller_env_keys"]).issubset(settings_allow_runuser | pep538_key), runuser_calls[0])
        self.assertEqual(runuser_calls[0]["caller_env"].get("HOME"), str(self.root / "var/lib/nodered"))
        self.assertEqual(runuser_calls[0]["caller_env"].get("NODE_RED_DISABLE_TELEMETRY"), "1")
        self.assertEqual(runuser_calls[0]["caller_env"].get("NPM_CONFIG_CACHE"), str(self.root / "var/lib/nodered/.npm"))

        nodered_extra_from_runuser = {"USER", "LOGNAME", "SHELL"} | pep538_key
        node_evals = self.node_eval_invocations()
        bcrypt_evals = [e for e in node_evals if e["kind"] == "bcryptjs"]
        settings_evals = [e for e in node_evals if e["kind"] == "settings"]
        self.assertEqual(len(bcrypt_evals), 1)
        self.assertEqual(bcrypt_evals[0]["invoked_as"], "root")
        self.assertIn("--disallow-code-generation-from-strings", bcrypt_evals[0]["args"])
        self.assertIn("--no-addons", bcrypt_evals[0]["args"])
        self.assertTrue(bcrypt_evals[0]["cwd"].endswith("/.private"), bcrypt_evals[0]["cwd"])
        self.assertTrue(
            set(bcrypt_evals[0]["env_keys"]).issubset(pep538_key),
            f"bcryptjs node process must run with empty env: {bcrypt_evals[0]['env_keys']}",
        )
        self.assertEqual(len(settings_evals), 1)
        self.assertEqual(settings_evals[0]["invoked_as"], "nodered")
        # R5-5: settings evaluator enforces BOTH soft and hard RLIMIT_FSIZE (2 MiB)
        self.assertEqual(settings_evals[0]["rlimit_fsize"], [2097152, 2097152], settings_evals[0])
        # R4-4: settings evaluator runs with cwd=/var/lib/nodered and the unit's non-secret Environment= values
        self.assertEqual(settings_evals[0]["cwd"], str(self.root / "var/lib/nodered"))
        self.assertEqual(settings_evals[0]["env"].get("HOME"), str(self.root / "var/lib/nodered"))
        self.assertEqual(settings_evals[0]["env"].get("NODE_ENV"), "production")
        self.assertEqual(settings_evals[0]["env"].get("NODE_RED_DISABLE_TELEMETRY"), "1")
        self.assertEqual(settings_evals[0]["env"].get("NPM_CONFIG_CACHE"), str(self.root / "var/lib/nodered/.npm"))
        self.assertTrue(
            settings_evals[0]["env"].get("PATH", "").startswith(str(self.root / "opt/nodered-runtime/bin:")),
            settings_evals[0]["env"],
        )
        self.assertTrue(
            set(settings_evals[0]["env_keys"]).issubset(settings_allow_runuser | nodered_extra_from_runuser),
            settings_evals[0],
        )
        self.assertTrue(
            set(settings_evals[0]["parent_env_keys"]).issubset(settings_allow_runuser | nodered_extra_from_runuser),
            f"Inner timeout for settings eval held forbidden env keys: {settings_evals[0]['parent_env_keys']}",
        )
        self.assertFalse(any(e["invoked_as"] == "root" and e["kind"] == "settings" for e in node_evals))
        self.assertFalse(any(e["invoked_as"] == "nodered" and e["kind"] == "bcryptjs" for e in node_evals))

        # R5-2: Root-only 0600 Node runtime receipt records committed major
        runtime_receipt = self.root / "etc/nodered/node-runtime-receipt.txt"
        self.assertTrue(runtime_receipt.is_file())
        self.assertEqual(stat.S_IMODE(runtime_receipt.stat().st_mode), 0o600)
        self.assertIn("node_major=24\n", runtime_receipt.read_text(encoding="utf-8"))

        # Managed settings JSON and strict file modes
        managed = self.managed_settings()
        self.assertEqual(managed["uiHost"], "127.0.0.1")
        self.assertEqual(managed["uiPort"], 8525)
        self.assertRegex(managed["credentialSecret"], r"^[0-9a-f]{64}$")
        self.assertEqual(managed["adminAuth"]["type"], "credentials")
        self.assertEqual(managed["adminAuth"]["users"][0]["username"], "admin")
        self.assertRegex(managed["adminAuth"]["users"][0]["password"], r"^\$2[aby]\$[0-9]{2}\$[./A-Za-z0-9]{53}$")
        self.assertEqual(stat.S_IMODE((self.root / "etc/nodered").stat().st_mode), 0o750)
        self.assertEqual(stat.S_IMODE((self.root / "etc/nodered/aetherflow-settings.json").stat().st_mode), 0o640)
        self.assertEqual(stat.S_IMODE((self.root / "etc/nodered/settings.js").stat().st_mode), 0o640)
        self.assertEqual(stat.S_IMODE((self.root / "var/lib/nodered").stat().st_mode), 0o750)

        # Ownership model assertions via chown log
        cmds = self.commands()
        chown_calls = [c for c in cmds if c[0] == "chown"]
        self.assertTrue(any(c[:3] == ["chown", "-hRP", "root:root"] for c in chown_calls), chown_calls)
        self.assertTrue(any(c[:2] == ["chown", "root:nodered"] and str(self.root / "etc/nodered/aetherflow-settings.json") in c for c in chown_calls), chown_calls)
        self.assertTrue(any(c[:2] == ["chown", "root:nodered"] and str(self.root / "etc/nodered/settings.js") in c for c in chown_calls), chown_calls)
        self.assertTrue(any(c[:3] == ["chown", "-hRP", "nodered:nodered"] and str(self.root / "var/lib/nodered") in c for c in chown_calls), chown_calls)
        self.assertTrue(any(c[:2] == ["chown", "root:root"] and str(self.root / "etc/nodered/admin-credentials.txt") in c for c in chown_calls), chown_calls)

        # N4: Private 0600 credentials receipt created for generated password stating source
        receipt_path = self.root / "etc/nodered/admin-credentials.txt"
        self.assertTrue(receipt_path.is_file())
        self.assertEqual(stat.S_IMODE(receipt_path.stat().st_mode), 0o600)
        receipt_text = receipt_path.read_text(encoding="utf-8")
        self.assertIn("generated (CSPRNG)", receipt_text)
        m_pw = re.search(r"Node-RED Admin Password:\s*(\S+)", receipt_text)
        self.assertIsNotNone(m_pw)
        generated_pw = m_pw.group(1)

        # Zero secret leakage
        cmd_log = (self.root / "commands.jsonl").read_text(encoding="utf-8")
        install_log = (self.root / "var/log/aetherflow/install-nodered.log").read_text(encoding="utf-8")
        for leak_surface in (cmd_log, install_log, res.stdout, res.stderr):
            self.assertNotIn(generated_pw, leak_surface)
            self.assertNotIn(managed["credentialSecret"], leak_surface)

        # settings.js validation: live Node evaluation if present, else static JS validator
        settings_js = (self.root / "etc/nodered/settings.js").read_text(encoding="utf-8")
        validate_settings_js_static(settings_js)
        if REAL_NODE:
            evaluated = json.loads(subprocess.check_output(
                [REAL_NODE, "-e", "console.log(JSON.stringify(require(process.argv[1])))",
                 str(self.root / "etc/nodered/settings.js")],
                text=True,
                timeout=10,
            ))
            self.assertEqual(evaluated["uiHost"], "127.0.0.1")
            self.assertEqual(evaluated["uiPort"], 8525)
            self.assertEqual(evaluated["credentialSecret"], managed["credentialSecret"])
            self.assertEqual(evaluated["adminAuth"], managed["adminAuth"])
            self.assertIs(evaluated["editorTheme"]["projects"]["enabled"], False)
            self.assertIs(evaluated["functionExternalModules"], False)
            self.assertIs(evaluated["externalModules"]["palette"]["allowInstall"], True)
            self.assertIs(evaluated["externalModules"]["modules"]["allowInstall"], False)
            self.assertIs(evaluated["diagnostics"]["enabled"], False)
            self.assertIs(evaluated["diagnostics"]["ui"], False)
            self.assertIs(evaluated["telemetry"]["enabled"], False)
            self.assertIs(evaluated["telemetry"]["updateNotification"], False)
            self.assertEqual(evaluated["logging"]["console"]["level"], "info")
        else:
            sys.stderr.write("[INFO] REAL_NODE not found on PATH; validated settings.js with static JS parser instead.\n")

        # Hardened systemd unit assertions
        unit_text = (self.root / "etc/systemd/system/af-nodered.service").read_text(encoding="utf-8")
        self.assertIn("User=nodered", unit_text)
        self.assertIn("Group=nodered", unit_text)
        self.assertIn("--no-telemetry", unit_text)
        self.assertIn("Environment=NODE_RED_DISABLE_TELEMETRY=1", unit_text)
        self.assertNotIn("NODE_RED_ENABLE_PROJECTS", unit_text)
        self.assertIn("ProtectSystem=strict", unit_text)
        self.assertIn("NoNewPrivileges=yes", unit_text)
        self.assertIn("PrivateTmp=yes", unit_text)
        self.assertIn("PrivateDevices=yes", unit_text)
        self.assertIn("ProtectHome=yes", unit_text)
        self.assertRegex(unit_text, r"(?m)^ReadWritePaths=\S+/var/lib/nodered$")
        self.assertNotIn("MemoryDenyWriteExecute", unit_text)

        # N1: Readiness probe uses /auth/login after restart and emits runner-compatible record
        restart_idx = next(i for i, c in enumerate(cmds) if c == ["systemctl", "restart", "af-nodered.service"])
        ready_idx = next(
            i for i, c in enumerate(cmds)
            if c[0] == "curl" and any("http://127.0.0.1:8525/auth/login" in a for a in c)
        )
        self.assertLess(restart_idx, ready_idx)
        records = parse_readiness_records(res.stderr)
        self.assertEqual(len(records), 1)
        self.assertEqual(records[0]["unit"], "af-nodered.service")
        self.assertEqual(records[0]["url"], "http://127.0.0.1:8525/auth/login")
        self.assertTrue(runner_is_ready_http_status(200, records[0]["accept_auth"], records[0]["accept_409"]))

    def test_runner_env_master_credentials_receipt_and_no_env_secret_leaks(self):
        # N4 + N11: Model the real Marketplace runner env (MASTER_USER/MASTER_PASS always set,
        # AF_EMIT_READINESS_RECORD=1) and confirm secret env vars never leak to child commands.
        master_pw = "Runner-Master-Secret!2026"
        res = self.run_install(
            MASTER_USER="panelop",
            MASTER_PASS=master_pw,
            MASTER_HA1="deadbeef1234567890",
            AF_EMIT_READINESS_RECORD="1",
        )
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)

        managed = self.managed_settings()
        self.assertEqual(managed["adminAuth"]["users"][0]["username"], "panelop")
        expected_hash = "$2b$10$" + (hashlib.sha256(master_pw.encode("utf-8")).hexdigest() + "A" * 53)[:53]
        self.assertEqual(managed["adminAuth"]["users"][0]["password"], expected_hash)

        # N4: Receipt exists (0600 root:root), states MASTER_USER/MASTER_PASS source, NO plaintext master password!
        receipt_path = self.root / "etc/nodered/admin-credentials.txt"
        self.assertTrue(receipt_path.is_file())
        self.assertEqual(stat.S_IMODE(receipt_path.stat().st_mode), 0o600)
        receipt_text = receipt_path.read_text(encoding="utf-8")
        self.assertIn("Node-RED Admin Username: panelop", receipt_text)
        self.assertIn("MASTER_USER/MASTER_PASS", receipt_text)
        self.assertNotIn(master_pw, receipt_text)

        # N11: ZERO secret env vars leaked to apt-get, curl, npm, node, or runuser
        self.assertEqual(self.secret_env_leaks(), [])
        for surface in (
            (self.root / "commands.jsonl").read_text(encoding="utf-8"),
            (self.root / "var/log/aetherflow/install-nodered.log").read_text(encoding="utf-8"),
            res.stdout,
            res.stderr,
        ):
            self.assertNotIn(master_pw, surface)

        # Readiness record emitted and runner-compatible
        records = parse_readiness_records(res.stderr)
        self.assertEqual(len(records), 1)
        self.assertEqual(records[0]["url"], "http://127.0.0.1:8525/auth/login")
        self.assertTrue(runner_is_ready_http_status(200, records[0]["accept_auth"], records[0]["accept_409"]))

    def test_version_resolution_npm_primary_fallback_and_malicious_payload_rejected(self):
        # 1. npm dist-tags.latest is preferred over GitHub (even if GitHub returns 4.1.19 or fails)
        res = self.run_install(
            AF_TEST_VERSION="5.0.11",
            AF_TEST_GITHUB_MODE="fail",
        )
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        self.assertEqual((self.root / "opt/nodered/.af-version").read_text(encoding="utf-8").strip(), "5.0.11")

        # 2. When dist-tags fails AND GitHub fails, npm /latest fallback resolves real JSON cleanly
        res2 = self.run_install(
            AF_PACKAGE_ACTION="update",
            AF_TEST_VERSION="5.0.12",
            AF_TEST_DIST_TAGS_MODE="fail",
            AF_TEST_NPM_LATEST_MODE="ok",
            AF_TEST_GITHUB_MODE="fail",
        )
        self.assertEqual(res2.returncode, 0, res2.stdout + res2.stderr)
        self.assertEqual((self.root / "opt/nodered/.af-version").read_text(encoding="utf-8").strip(), "5.0.12")

        # 3. Malicious Python payload from npm endpoints MUST NEVER execute and must fail cleanly when GitHub also fails
        res3 = self.run_install(
            AF_PACKAGE_ACTION="update",
            AF_TEST_VERSION="5.0.13",
            AF_TEST_DIST_TAGS_MODE="malicious",
            AF_TEST_NPM_LATEST_MODE="malicious",
            AF_TEST_GITHUB_MODE="fail",
        )
        self.assertNotEqual(res3.returncode, 0)
        self.assertFalse((self.root / "pwned-by-npm-dist-tags").exists(), "Remote dist-tags payload executed as Python!")
        self.assertFalse((self.root / "pwned-by-npm-latest").exists(), "Remote npm-latest payload executed as Python!")
        self.assertEqual((self.root / "opt/nodered/.af-version").read_text(encoding="utf-8").strip(), "5.0.12")

        # 4. Fallback to GitHub when both npm endpoints fail
        res4 = self.run_install(
            AF_PACKAGE_ACTION="update",
            AF_TEST_VERSION="5.0.13",
            AF_TEST_DIST_TAGS_MODE="fail",
            AF_TEST_NPM_LATEST_MODE="fail",
            AF_TEST_GITHUB_MODE="ok",
            AF_TEST_GITHUB_VERSION="5.0.13",
        )
        self.assertEqual(res4.returncode, 0, res4.stdout + res4.stderr)
        self.assertEqual((self.root / "opt/nodered/.af-version").read_text(encoding="utf-8").strip(), "5.0.13")

        # 5. Explicit exact AF_TARGET_VERSION does not need remote resolution
        res5 = self.run_install(
            AF_PACKAGE_ACTION="update",
            AF_TARGET_VERSION="5.0.14",
            AF_TEST_DIST_TAGS_MODE="fail",
            AF_TEST_NPM_LATEST_MODE="fail",
            AF_TEST_GITHUB_MODE="fail",
        )
        self.assertEqual(res5.returncode, 0, res5.stdout + res5.stderr)
        self.assertEqual((self.root / "opt/nodered/.af-version").read_text(encoding="utf-8").strip(), "5.0.14")

    def test_fresh_install_credentials_af_pass_master_pass_and_input_validation(self):
        # Reject invalid passwords, ports, users, keep-secrets flags before any mutation
        for label, bad_env in (
            ("whitespace-config-pass", {"AF_CONFIG_PASS": "   "}),
            ("whitespace-af-pass", {"AF_PASS": "\t  "}),
            ("newline-config-pass", {"AF_CONFIG_PASS": "bad\npass"}),
            ("ctrl-af-pass", {"AF_PASS": "bad\x07pass"}),
            ("weak-adminadmin", {"AF_CONFIG_PASS": "adminadmin"}),
            ("low-port", {"AF_APP_PORT": "80"}),
            ("bad-user", {"AF_CONFIG_USER": "bad user;rm"}),
            ("bad-keep-flag", {"AF_KEEP_EXISTING_SECRETS": "maybe"}),
        ):
            with self.subTest(case=label):
                bad = self.run_install(**bad_env)
                self.assertNotEqual(bad.returncode, 0, f"{label} should have failed")
                self.assertFalse((self.root / "install/.nodered.lock").exists())

        # Fresh install with AF_CONFIG_USER + AF_CONFIG_PASS + leading-zero port 08526
        secret_pw = "Supplied-$ecret 'with spaces'!"
        res = self.run_install(AF_APP_PORT="08526", AF_CONFIG_USER="operator", AF_CONFIG_PASS=secret_pw)
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        managed = self.managed_settings()
        self.assertEqual(managed["uiPort"], 8526)
        self.assertEqual(managed["adminAuth"]["users"][0]["username"], "operator")
        receipt = self.root / "etc/nodered/admin-credentials.txt"
        self.assertTrue(receipt.is_file())
        self.assertEqual(stat.S_IMODE(receipt.stat().st_mode), 0o600)
        receipt_txt = receipt.read_text(encoding="utf-8")
        self.assertIn("AF_CONFIG_PASS", receipt_txt)
        self.assertNotIn(secret_pw, receipt_txt)
        self.assertEqual(self.secret_env_leaks(), [])
        for surface in (
            (self.root / "commands.jsonl").read_text(encoding="utf-8"),
            (self.root / "var/log/aetherflow/install-nodered.log").read_text(encoding="utf-8"),
            res.stdout,
            res.stderr,
        ):
            self.assertNotIn(secret_pw, surface)
        self.assertTrue(any(c[0] == "curl" and any("http://127.0.0.1:8526/auth/login" in a for a in c) for c in self.commands()))

        # Fresh install (after purge) honoring AF_PASS and MASTER_USER/MASTER_PASS
        self.assertEqual(self.run_remove(DELETE_DATA="true").returncode, 0)
        res_af_pass = self.run_install(AF_PASS="Runner-Supplied-Pass!42")
        self.assertEqual(res_af_pass.returncode, 0, res_af_pass.stdout + res_af_pass.stderr)
        af_pass_receipt = receipt.read_text(encoding="utf-8")
        self.assertIn("AF_PASS", af_pass_receipt)
        self.assertNotIn("Runner-Supplied-Pass!42", af_pass_receipt)
        self.assertNotIn("Runner-Supplied-Pass!42", (self.root / "commands.jsonl").read_text(encoding="utf-8"))
        self.assertEqual(self.secret_env_leaks(), [])

        self.assertEqual(self.run_remove(DELETE_DATA="true").returncode, 0)
        res_master = self.run_install(MASTER_USER="masterop", MASTER_PASS="Master-Seed-Pass!99")
        self.assertEqual(res_master.returncode, 0, res_master.stdout + res_master.stderr)
        self.assertEqual(self.managed_settings()["adminAuth"]["users"][0]["username"], "masterop")
        master_receipt = receipt.read_text(encoding="utf-8")
        self.assertIn("MASTER_USER/MASTER_PASS", master_receipt)
        self.assertNotIn("Master-Seed-Pass!99", master_receipt)
        self.assertEqual(self.secret_env_leaks(), [])

    def test_update_preserves_secrets_operator_settings_flows_and_retained_listener(self):
        self.assertEqual(
            self.run_install(AF_TEST_VERSION="5.0.10", AF_BIND_ADDRESS="::1", AF_APP_PORT="18526").returncode,
            0,
        )
        managed_path = self.root / "etc/nodered/aetherflow-settings.json"
        managed = self.managed_settings()
        tricky_secret = "line1-secret\nline2-secret "
        managed["credentialSecret"] = tricky_secret
        managed_path.write_text(json.dumps(managed, indent=2) + "\n", encoding="utf-8")
        original_hash = managed["adminAuth"]["users"][0]["password"]

        settings_path = self.root / "etc/nodered/settings.js"
        custom_settings = settings_path.read_text(encoding="utf-8") + "\n// operator custom marker\n"
        settings_path.write_text(custom_settings, encoding="utf-8")
        flows_path = self.root / "var/lib/nodered/flows.json"
        creds_path = self.root / "var/lib/nodered/flows_cred.json"
        flows_path.write_text('[{"id":"flow1","type":"tab"}]\n', encoding="utf-8")
        creds_path.write_text('{"$":"encrypted-blob"}\n', encoding="utf-8")

        # 1. Direct update with NEITHER AF_BIND_ADDRESS nor AF_APP_PORT retains BOTH ::1 and 18526
        res = self.run_install(AF_PACKAGE_ACTION="update", AF_TEST_VERSION="5.0.11")
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        upd = self.managed_settings()
        self.assertEqual(upd["credentialSecret"], tricky_secret)
        self.assertEqual(upd["adminAuth"]["users"][0]["password"], original_hash)
        self.assertEqual(upd["uiHost"], "::1")
        self.assertEqual(upd["uiPort"], 18526)
        self.assertEqual(settings_path.read_text(encoding="utf-8"), custom_settings)
        self.assertEqual(flows_path.read_text(encoding="utf-8"), '[{"id":"flow1","type":"tab"}]\n')
        self.assertEqual(creds_path.read_text(encoding="utf-8"), '{"$":"encrypted-blob"}\n')
        self.assertTrue(any(c[0] == "curl" and any("http://[::1]:18526/auth/login" in a for a in c) for c in self.commands()))

        # 2. Runner-style update passing AF_APP_PORT=18527 (without AF_BIND_ADDRESS) updates port but retains uiHost ::1
        res2 = self.run_install(AF_PACKAGE_ACTION="update", AF_TEST_VERSION="5.0.12", AF_APP_PORT="18527")
        self.assertEqual(res2.returncode, 0, res2.stdout + res2.stderr)
        upd2 = self.managed_settings()
        self.assertEqual(upd2["uiHost"], "::1")
        self.assertEqual(upd2["uiPort"], 18527)
        self.assertEqual(upd2["credentialSecret"], tricky_secret)

    def test_password_rotation_semantics_and_operator_admin_auth_preservation(self):
        self.assertEqual(self.run_install().returncode, 0)
        managed_path = self.root / "etc/nodered/aetherflow-settings.json"
        initial = self.managed_settings()
        initial["adminAuth"]["sessionExpiryTime"] = 43200
        initial["adminAuth"]["default"] = {"permissions": "read"}
        initial["adminAuth"]["users"].append({
            "username": "viewer",
            "password": "$2b$10$viewerHashPlaceholder000000000000000000000000000000000",
            "permissions": "read",
        })
        managed_path.write_text(json.dumps(initial, indent=2) + "\n", encoding="utf-8")

        initial_secret = initial["credentialSecret"]
        initial_hash = initial["adminAuth"]["users"][0]["password"]
        receipt = self.root / "etc/nodered/admin-credentials.txt"
        self.assertTrue(receipt.is_file())
        initial_receipt_text = receipt.read_text(encoding="utf-8")

        # 1. R5-6: Default AF_KEEP_EXISTING_SECRETS (unset => 1) preserves existing credentials
        # even if AF_CONFIG_USER/AF_CONFIG_PASS/AF_NODERED_ADD_ADMIN are set, AND emits a clear
        # warning stating they are ignored and how to apply them (AF_KEEP_EXISTING_SECRETS=0).
        res_default = self.run_install(
            AF_PACKAGE_ACTION="update",
            AF_CONFIG_USER="carol",
            AF_CONFIG_PASS="should-not-rotate-default",
            AF_NODERED_ADD_ADMIN="1",
        )
        self.assertEqual(res_default.returncode, 0, res_default.stdout + res_default.stderr)
        self.assertEqual(self.managed_settings()["adminAuth"]["users"][0]["password"], initial_hash)
        self.assertEqual(receipt.read_text(encoding="utf-8"), initial_receipt_text)
        default_warn_out = res_default.stdout + res_default.stderr
        self.assertIn("AF_KEEP_EXISTING_SECRETS=1", default_warn_out)
        self.assertIn("AF_CONFIG_USER", default_warn_out)
        self.assertIn("AF_CONFIG_PASS", default_warn_out)
        self.assertIn("AF_NODERED_ADD_ADMIN", default_warn_out)
        self.assertIn("AF_KEEP_EXISTING_SECRETS=0", default_warn_out)

        # 2. Truthy AF_KEEP_EXISTING_SECRETS preserves credentials
        for truthy in ("1", "true", "YES", "on"):
            res = self.run_install(
                AF_PACKAGE_ACTION="update",
                AF_KEEP_EXISTING_SECRETS=truthy,
                AF_CONFIG_PASS="should-not-rotate-pw",
            )
            self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
            self.assertEqual(self.managed_settings()["adminAuth"]["users"][0]["password"], initial_hash)

        # 3. AF_KEEP_EXISTING_SECRETS=0 with NO password => NO rotation
        res = self.run_install(AF_PACKAGE_ACTION="update", AF_KEEP_EXISTING_SECRETS="0", AF_CONFIG_PASS="")
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        self.assertEqual(self.managed_settings()["adminAuth"]["users"][0]["password"], initial_hash)

        # 4. AF_KEEP_EXISTING_SECRETS=0 WITH AF_PASS => rotates only managed user hash, updates receipt (no plaintext)
        new_pw = "Rotated-Operator-Pass!99"
        res = self.run_install(
            AF_PACKAGE_ACTION="update",
            AF_KEEP_EXISTING_SECRETS="0",
            AF_PASS=new_pw,
        )
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        rotated = self.managed_settings()
        self.assertEqual(rotated["credentialSecret"], initial_secret)
        self.assertEqual(rotated["adminAuth"]["sessionExpiryTime"], 43200)
        self.assertEqual(rotated["adminAuth"]["default"], {"permissions": "read"})
        self.assertEqual(len(rotated["adminAuth"]["users"]), 2)
        self.assertEqual(rotated["adminAuth"]["users"][0]["username"], "admin")
        self.assertNotEqual(rotated["adminAuth"]["users"][0]["password"], initial_hash)
        self.assertEqual(rotated["adminAuth"]["users"][1]["username"], "viewer")
        rotated_receipt = receipt.read_text(encoding="utf-8")
        self.assertIn("AF_PASS", rotated_receipt)
        self.assertNotIn(new_pw, rotated_receipt)
        self.assertNotIn("Node-RED Admin Password:", rotated_receipt)
        self.assertNotIn(new_pw, (self.root / "commands.jsonl").read_text(encoding="utf-8"))

        # 5. R3-3: AF_FORCE_PASSWORD_ROTATION=1 with AF_KEEP_EXISTING_SECRETS=0 MUST generate
        # a unique CSPRNG password (NOT reuse MASTER_PASS!) and write it to the 0600 receipt.
        master_pw = "Host-Master-Pass-Must-Not-Reuse!2026"
        master_hash = "$2b$10$" + (hashlib.sha256(master_pw.encode("utf-8")).hexdigest() + "A" * 53)[:53]
        res = self.run_install(
            AF_PACKAGE_ACTION="update",
            AF_KEEP_EXISTING_SECRETS="0",
            AF_FORCE_PASSWORD_ROTATION="1",
            MASTER_USER="panelop",
            MASTER_PASS=master_pw,
        )
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        forced = self.managed_settings()
        self.assertEqual(forced["credentialSecret"], initial_secret)
        self.assertEqual(forced["adminAuth"]["sessionExpiryTime"], 43200)
        self.assertEqual(len(forced["adminAuth"]["users"]), 2)
        self.assertEqual(forced["adminAuth"]["users"][0]["username"], "admin")
        self.assertNotEqual(forced["adminAuth"]["users"][0]["password"], rotated["adminAuth"]["users"][0]["password"])
        self.assertNotEqual(
            forced["adminAuth"]["users"][0]["password"],
            master_hash,
            "AF_FORCE_PASSWORD_ROTATION=1 must generate a unique CSPRNG password, not reuse MASTER_PASS",
        )
        self.assertTrue(receipt.is_file())
        self.assertEqual(stat.S_IMODE(receipt.stat().st_mode), 0o600)
        forced_receipt = receipt.read_text(encoding="utf-8")
        self.assertIn("generated (CSPRNG)", forced_receipt)
        m_forced_pw = re.search(r"Node-RED Admin Password:\s*(\S+)", forced_receipt)
        self.assertIsNotNone(m_forced_pw)
        self.assertNotEqual(m_forced_pw.group(1), master_pw)

        # 5b. R4-5: Rotating with an unknown/typo'd AF_CONFIG_USER WITHOUT AF_NODERED_ADD_ADMIN=1
        # MUST fail closed BEFORE apt-get and NEVER silently add a second admin while leaving old password active!
        admin_hash_before_carol = forced["adminAuth"]["users"][0]["password"]
        (self.root / "commands.jsonl").write_text("", encoding="utf-8")
        res_typo = self.run_install(
            AF_PACKAGE_ACTION="update",
            AF_KEEP_EXISTING_SECRETS="0",
            AF_CONFIG_USER="AdminTypo",
            AF_PASS="Typo-Should-Fail!2026",
        )
        self.assertNotEqual(res_typo.returncode, 0)
        self.assertIn("AF_NODERED_ADD_ADMIN=1", res_typo.stdout + res_typo.stderr)
        self.assertIn("admin", res_typo.stdout + res_typo.stderr)
        self.assertFalse(any(c[0] == "apt-get" for c in self.commands()), self.commands())
        self.assertEqual(len(self.managed_settings()["adminAuth"]["users"]), 2)
        self.assertEqual(self.managed_settings()["adminAuth"]["users"][0]["password"], admin_hash_before_carol)

        # With explicit AF_NODERED_ADD_ADMIN=1, adding a new admin user succeeds and warns about remaining users
        res_carol = self.run_install(
            AF_PACKAGE_ACTION="update",
            AF_KEEP_EXISTING_SECRETS="0",
            AF_NODERED_ADD_ADMIN="1",
            AF_CONFIG_USER="carol",
            AF_PASS="Carol-New-Admin!2026",
        )
        self.assertEqual(res_carol.returncode, 0, res_carol.stdout + res_carol.stderr)
        self.assertIn("AF_NODERED_ADD_ADMIN=1", res_carol.stdout + res_carol.stderr)
        after_carol = self.managed_settings()
        users_by_name = {u["username"]: u for u in after_carol["adminAuth"]["users"]}
        self.assertEqual(len(after_carol["adminAuth"]["users"]), 3)
        self.assertIn("admin", users_by_name)
        self.assertIn("viewer", users_by_name)
        self.assertIn("carol", users_by_name)
        self.assertEqual(users_by_name["admin"]["password"], admin_hash_before_carol)
        self.assertEqual(users_by_name["carol"]["permissions"], "*")
        carol_hash_1 = users_by_name["carol"]["password"]

        # Rotating existing AF_CONFIG_USER="carol" updates carol in-place WITHOUT needing AF_NODERED_ADD_ADMIN
        res_carol2 = self.run_install(
            AF_PACKAGE_ACTION="update",
            AF_KEEP_EXISTING_SECRETS="0",
            AF_CONFIG_USER="carol",
            AF_PASS="Carol-Rotated-Admin!2026",
        )
        self.assertEqual(res_carol2.returncode, 0, res_carol2.stdout + res_carol2.stderr)
        after_carol2 = self.managed_settings()
        self.assertEqual(len(after_carol2["adminAuth"]["users"]), 3)
        users_by_name2 = {u["username"]: u for u in after_carol2["adminAuth"]["users"]}
        self.assertEqual(users_by_name2["admin"]["password"], admin_hash_before_carol)
        self.assertNotEqual(users_by_name2["carol"]["password"], carol_hash_1)

        # 5c. R4-6: When users[0].username does not match strict regex (e.g. contains a space),
        # rotating without AF_CONFIG_USER still updates users[0] AND records the ACTUAL modified
        # username in the 0600 receipt (NOT MASTER_USER or 'admin').
        spaced_cfg = self.managed_settings()
        spaced_cfg["adminAuth"]["users"][0]["username"] = "ops admin"
        managed_path.write_text(json.dumps(spaced_cfg, indent=2) + "\n", encoding="utf-8")
        res_spaced = self.run_install(
            AF_PACKAGE_ACTION="update",
            AF_KEEP_EXISTING_SECRETS="0",
            AF_FORCE_PASSWORD_ROTATION="1",
            MASTER_USER="panelop",
            MASTER_PASS="Panel-Master-Ignored!2026",
        )
        self.assertEqual(res_spaced.returncode, 0, res_spaced.stdout + res_spaced.stderr)
        after_spaced = self.managed_settings()
        self.assertEqual(after_spaced["adminAuth"]["users"][0]["username"], "ops admin")
        spaced_receipt = receipt.read_text(encoding="utf-8")
        self.assertIn("Node-RED Admin Username: ops admin", spaced_receipt)
        self.assertNotIn("Node-RED Admin Username: panelop", spaced_receipt)
        self.assertNotIn("Node-RED Admin Username: admin\n", spaced_receipt)

        # 5d. R5-6: Plain update must NEVER grant a password hash or full permissions onto a
        # passwordless/disabled adminAuth user entry (whether alongside a valid user or alone).
        nopass_cfg = self.managed_settings()
        active_hash = nopass_cfg["adminAuth"]["users"][0]["password"]
        nopass_cfg["adminAuth"]["users"] = [
            {"username": "disabled_admin"},
            {"username": "active_admin", "password": active_hash, "permissions": "*"},
        ]
        managed_path.write_text(json.dumps(nopass_cfg, indent=2) + "\n", encoding="utf-8")
        res_u0nopass = self.run_install(
            AF_PACKAGE_ACTION="update",
            MASTER_USER="panelop",
            MASTER_PASS="Master-Must-Not-Enable-Disabled!2026",
        )
        self.assertEqual(res_u0nopass.returncode, 0, res_u0nopass.stdout + res_u0nopass.stderr)
        self.assertIn("disabled_admin", res_u0nopass.stdout + res_u0nopass.stderr)
        self.assertIn("without a password", res_u0nopass.stdout + res_u0nopass.stderr)
        after_u0nopass = self.managed_settings()
        self.assertEqual(after_u0nopass["adminAuth"]["users"][0], {"username": "disabled_admin"})
        self.assertEqual(after_u0nopass["adminAuth"]["users"][1]["password"], active_hash)

        # Rotating without AF_CONFIG_USER on u0nopass targets active_admin (NOT disabled_admin)
        res_rot_u0nopass = self.run_install(
            AF_PACKAGE_ACTION="update",
            AF_KEEP_EXISTING_SECRETS="0",
            AF_FORCE_PASSWORD_ROTATION="1",
        )
        self.assertEqual(res_rot_u0nopass.returncode, 0, res_rot_u0nopass.stdout + res_rot_u0nopass.stderr)
        after_rot_u0nopass = self.managed_settings()
        self.assertEqual(after_rot_u0nopass["adminAuth"]["users"][0], {"username": "disabled_admin"})
        self.assertNotEqual(after_rot_u0nopass["adminAuth"]["users"][1]["password"], active_hash)
        self.assertIn("Node-RED Admin Username: active_admin", receipt.read_text(encoding="utf-8"))

        # Even if ONLY passwordless entries exist, plain update leaves them untouched & warns,
        # and rotation without AF_CONFIG_USER fails closed before apt-get.
        only_nopass_cfg = self.managed_settings()
        only_nopass_cfg["adminAuth"]["users"] = [{"username": "locked_user"}]
        managed_path.write_text(json.dumps(only_nopass_cfg, indent=2) + "\n", encoding="utf-8")
        res_only_nopass = self.run_install(
            AF_PACKAGE_ACTION="update",
            MASTER_USER="panelop",
            MASTER_PASS="Master-Must-Not-Enable-Locked!2026",
        )
        self.assertEqual(res_only_nopass.returncode, 0, res_only_nopass.stdout + res_only_nopass.stderr)
        self.assertEqual(self.managed_settings()["adminAuth"]["users"], [{"username": "locked_user"}])
        self.assertIn("locked_user", res_only_nopass.stdout + res_only_nopass.stderr)

        (self.root / "commands.jsonl").write_text("", encoding="utf-8")
        res_only_nopass_rot = self.run_install(
            AF_PACKAGE_ACTION="update",
            AF_KEEP_EXISTING_SECRETS="0",
            AF_FORCE_PASSWORD_ROTATION="1",
        )
        self.assertNotEqual(res_only_nopass_rot.returncode, 0)
        self.assertFalse(any(c[0] == "apt-get" for c in self.commands()), self.commands())
        self.assertEqual(self.managed_settings()["adminAuth"]["users"], [{"username": "locked_user"}])

        # 6. Non-credentials adminAuth (e.g. strategy/SSO) is never overwritten
        sso_cfg = self.managed_settings()
        sso_cfg["adminAuth"] = {"type": "strategy", "strategy": {"name": "openidconnect"}}
        managed_path.write_text(json.dumps(sso_cfg, indent=2) + "\n", encoding="utf-8")
        res_sso = self.run_install(
            AF_PACKAGE_ACTION="update",
            AF_KEEP_EXISTING_SECRETS="0",
            AF_CONFIG_PASS="Ignored-For-SSO!1",
        )
        self.assertEqual(res_sso.returncode, 0, res_sso.stdout + res_sso.stderr)
        self.assertEqual(self.managed_settings()["adminAuth"], {"type": "strategy", "strategy": {"name": "openidconnect"}})

    def test_real_load_master_credentials_and_force_rotation(self):
        # R3-3: Exercise the real (non-stubbed) load_master_credentials() from common.sh
        # so MASTER_USER/MASTER_PASS is loaded as on a real host; verify fresh install
        # uses MASTER_PASS and AF_FORCE_PASSWORD_ROTATION=1 rotates to a unique CSPRNG password.
        creds_file = self.root / "var/lib/aetherflow/.master.creds"
        creds_file.parent.mkdir(parents=True, exist_ok=True)
        real_master_pw = "Real-Host-Master-Creds!2026"
        creds_file.write_text(
            json.dumps({"username": "afowner", "password": real_master_pw}) + "\n",
            encoding="utf-8",
        )
        creds_file.chmod(0o600)

        res_fresh = self.run_install(
            AF_TEST_USE_REAL_LOAD_MASTER="1",
            AETHERFLOW_SKIP_ENV_FILES="1",
            AETHERFLOW_MASTER_CREDS_FILE=str(creds_file),
        )
        self.assertEqual(res_fresh.returncode, 0, res_fresh.stdout + res_fresh.stderr)
        managed_fresh = self.managed_settings()
        self.assertEqual(managed_fresh["adminAuth"]["users"][0]["username"], "afowner")
        master_hash = "$2b$10$" + (hashlib.sha256(real_master_pw.encode("utf-8")).hexdigest() + "A" * 53)[:53]
        self.assertEqual(managed_fresh["adminAuth"]["users"][0]["password"], master_hash)
        receipt = self.root / "etc/nodered/admin-credentials.txt"
        self.assertIn("MASTER_USER/MASTER_PASS", receipt.read_text(encoding="utf-8"))
        self.assertNotIn(real_master_pw, receipt.read_text(encoding="utf-8"))
        self.assertEqual(self.secret_env_leaks(), [])

        # Now rotate with AF_FORCE_PASSWORD_ROTATION=1 while real load_master_credentials still exports MASTER_PASS
        res_rot = self.run_install(
            AF_PACKAGE_ACTION="update",
            AF_KEEP_EXISTING_SECRETS="0",
            AF_FORCE_PASSWORD_ROTATION="1",
            AF_TEST_USE_REAL_LOAD_MASTER="1",
            AETHERFLOW_SKIP_ENV_FILES="1",
            AETHERFLOW_MASTER_CREDS_FILE=str(creds_file),
        )
        self.assertEqual(res_rot.returncode, 0, res_rot.stdout + res_rot.stderr)
        managed_rot = self.managed_settings()
        self.assertNotEqual(managed_rot["adminAuth"]["users"][0]["password"], master_hash)
        rot_receipt = receipt.read_text(encoding="utf-8")
        self.assertIn("generated (CSPRNG)", rot_receipt)
        self.assertIn("Node-RED Admin Password:", rot_receipt)
        self.assertNotIn(real_master_pw, rot_receipt)
        self.assertEqual(self.secret_env_leaks(), [])

    def test_flows_cred_orphan_protection_custom_flowfile_and_reset_override(self):
        # 1. Default flows_cred.json exists while aetherflow-settings.json is missing -> MUST fail closed
        (self.root / "var/lib/nodered").mkdir(parents=True, exist_ok=True)
        (self.root / "var/lib/nodered/flows_cred.json").write_text('{"$":"secret-blob"}\n', encoding="utf-8")
        res = self.run_install()
        self.assertNotEqual(res.returncode, 0)
        self.assertIn("flows_cred.json", res.stdout + res.stderr)
        self.assertIn("AF_NODERED_RESET_CREDENTIAL_SECRET=1", res.stdout + res.stderr)
        self.assertFalse((self.root / "etc/nodered/aetherflow-settings.json").exists())

        # 2. N9: Custom flowFile: "myflows.json" in settings.js -> derives myflows_cred.json and fails closed
        (self.root / "var/lib/nodered/flows_cred.json").unlink()
        (self.root / "etc/nodered").mkdir(parents=True, exist_ok=True)
        (self.root / "etc/nodered/settings.js").write_text(
            '// flowFile: "ignored_comment.json"\nmodule.exports = { flowFile: "myflows.json" };\n',
            encoding="utf-8",
        )
        (self.root / "var/lib/nodered/myflows_cred.json").write_text('{"$":"custom-secret-blob"}\n', encoding="utf-8")
        res_custom = self.run_install()
        self.assertNotEqual(res_custom.returncode, 0)
        self.assertIn("myflows_cred.json", res_custom.stdout + res_custom.stderr)
        self.assertFalse((self.root / "etc/nodered/aetherflow-settings.json").exists())

        # 2b. R3-5: Custom flowFile in a subdirectory (flows/main.json -> flows/main_cred.json)
        (self.root / "var/lib/nodered/myflows_cred.json").unlink()
        (self.root / "etc/nodered/settings.js").write_text(
            'module.exports = { flowFile: "flows/main.json" };\n',
            encoding="utf-8",
        )
        sub_cred = self.root / "var/lib/nodered/flows/main_cred.json"
        sub_cred.parent.mkdir(parents=True, exist_ok=True)
        sub_cred.write_text('{"$":"subdir-secret-blob"}\n', encoding="utf-8")
        res_subdir = self.run_install()
        self.assertNotEqual(res_subdir.returncode, 0)
        self.assertIn("flows/main_cred.json", res_subdir.stdout + res_subdir.stderr)
        self.assertFalse((self.root / "etc/nodered/aetherflow-settings.json").exists())
        sub_cred.unlink()

        # 2c. R4-7: Extension-less flowFile (myflows -> myflows_cred, and flows/custom -> flows/custom_cred)
        (self.root / "etc/nodered/settings.js").write_text(
            'module.exports = { flowFile: "myflows" };\n',
            encoding="utf-8",
        )
        extless_cred = self.root / "var/lib/nodered/myflows_cred"
        extless_cred.write_text('{"$":"extless-secret"}\n', encoding="utf-8")
        res_extless = self.run_install()
        self.assertNotEqual(res_extless.returncode, 0)
        self.assertIn("myflows_cred", res_extless.stdout + res_extless.stderr)
        self.assertFalse((self.root / "etc/nodered/aetherflow-settings.json").exists())
        extless_cred.unlink()

        # Also verify find fallback catches extension-less *_cred* even when settings.js names a different flowFile
        extra_extless = self.root / "var/lib/nodered/flows/custom_cred"
        extra_extless.write_text('{"$":"extra-extless-secret"}\n', encoding="utf-8")
        res_extless_find = self.run_install()
        self.assertNotEqual(res_extless_find.returncode, 0)
        self.assertIn("flows/custom_cred", res_extless_find.stdout + res_extless_find.stderr)
        self.assertFalse((self.root / "etc/nodered/aetherflow-settings.json").exists())
        extra_extless.unlink()

        # 3. N9: Project credentials file (projects/demo/flows_cred.json) also fails closed
        proj_cred = self.root / "var/lib/nodered/projects/demo/flows_cred.json"
        proj_cred.parent.mkdir(parents=True, exist_ok=True)
        proj_cred.write_text('{"$":"project-secret"}\n', encoding="utf-8")
        res_proj = self.run_install()
        self.assertNotEqual(res_proj.returncode, 0)
        self.assertIn("projects/demo/flows_cred.json", res_proj.stdout + res_proj.stderr)

        # 4. Explicit AF_NODERED_RESET_CREDENTIAL_SECRET=1 permits intentional regeneration
        res_reset = self.run_install(AF_NODERED_RESET_CREDENTIAL_SECRET="1")
        self.assertEqual(res_reset.returncode, 0, res_reset.stdout + res_reset.stderr)
        self.assertRegex(self.managed_settings()["credentialSecret"], r"^[0-9a-f]{64}$")

        # 5. Corrupt aetherflow-settings.json with cred file -> fails closed by default, succeeds with reset flag
        (self.root / "etc/nodered/aetherflow-settings.json").write_text("{not valid json", encoding="utf-8")
        res_corrupt = self.run_install(AF_PACKAGE_ACTION="update")
        self.assertNotEqual(res_corrupt.returncode, 0)
        self.assertIn("AF_NODERED_RESET_CREDENTIAL_SECRET=1", res_corrupt.stdout + res_corrupt.stderr)

        res_corrupt_reset = self.run_install(AF_PACKAGE_ACTION="update", AF_NODERED_RESET_CREDENTIAL_SECRET="1")
        self.assertEqual(res_corrupt_reset.returncode, 0, res_corrupt_reset.stdout + res_corrupt_reset.stderr)
        self.assertRegex(self.managed_settings()["credentialSecret"], r"^[0-9a-f]{64}$")

    def test_readiness_auth_login_http_root_disable_editor_and_runner_contract(self):
        self.assertEqual(self.run_install().returncode, 0)
        settings_path = self.root / "etc/nodered/settings.js"
        base_settings = settings_path.read_text(encoding="utf-8")

        # 1. Custom httpAdminRoot: "/admin" + 200/302/401 status codes accepted on /admin/auth/login
        settings_path.write_text(
            base_settings.replace('flowFile: "flows.json",', 'flowFile: "flows.json",\n    httpAdminRoot: "/admin",'),
            encoding="utf-8",
        )
        for status in ("200", "302", "401"):
            with self.subTest(status=status):
                (self.root / "commands.jsonl").write_text("", encoding="utf-8")
                res = self.run_install(
                    AF_PACKAGE_ACTION="update",
                    AF_TEST_READY_STATUS=status,
                    AF_EMIT_READINESS_RECORD="1",
                )
                self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
                self.assertTrue(
                    any(c[0] == "curl" and any("http://127.0.0.1:8525/admin/auth/login" in a for a in c) for c in self.commands())
                )
                recs = parse_readiness_records(res.stderr)
                self.assertEqual(len(recs), 1)
                self.assertEqual(recs[0]["url"], "http://127.0.0.1:8525/admin/auth/login")
                self.assertEqual(recs[0]["accept_auth"], status == "401")
                self.assertTrue(runner_is_ready_http_status(int(status), recs[0]["accept_auth"], recs[0]["accept_409"]))

        # 2. N10: Deprecated httpRoot: "/red" (without httpAdminRoot) probes /red/auth/login
        settings_path.write_text(
            base_settings.replace('flowFile: "flows.json",', 'flowFile: "flows.json",\n    httpRoot: "/red",'),
            encoding="utf-8",
        )
        (self.root / "commands.jsonl").write_text("", encoding="utf-8")
        res_http_root = self.run_install(
            AF_PACKAGE_ACTION="update",
            AF_TEST_READY_STATUS="200",
            AF_EMIT_READINESS_RECORD="1",
        )
        self.assertEqual(res_http_root.returncode, 0, res_http_root.stdout + res_http_root.stderr)
        self.assertTrue(
            any(c[0] == "curl" and any("http://127.0.0.1:8525/red/auth/login" in a for a in c) for c in self.commands())
        )
        recs_red = parse_readiness_records(res_http_root.stderr)
        self.assertEqual(len(recs_red), 1)
        self.assertEqual(recs_red[0]["url"], "http://127.0.0.1:8525/red/auth/login")

        # 3. N1: disableEditor: true probes /auth/login (200 -> succeeds and emits valid record), NEVER accepts 404!
        settings_path.write_text(
            base_settings.replace('flowFile: "flows.json",', 'flowFile: "flows.json",\n    disableEditor: true,'),
            encoding="utf-8",
        )
        (self.root / "commands.jsonl").write_text("", encoding="utf-8")
        res_headless_200 = self.run_install(
            AF_PACKAGE_ACTION="update",
            AF_TEST_READY_STATUS="200",
            AF_EMIT_READINESS_RECORD="1",
        )
        self.assertEqual(res_headless_200.returncode, 0, res_headless_200.stdout + res_headless_200.stderr)
        recs_headless = parse_readiness_records(res_headless_200.stderr)
        self.assertEqual(len(recs_headless), 1)
        self.assertEqual(recs_headless[0]["url"], "http://127.0.0.1:8525/auth/login")
        self.assertTrue(runner_is_ready_http_status(200, recs_headless[0]["accept_auth"], recs_headless[0]["accept_409"]))

        # HTTP 404 is NEVER accepted, even when disableEditor: true
        res_headless_404 = self.run_install(
            AF_PACKAGE_ACTION="update",
            AF_TEST_READY_STATUS="404",
            AF_EMIT_READINESS_RECORD="1",
        )
        self.assertNotEqual(res_headless_404.returncode, 0)
        self.assertEqual(parse_readiness_records(res_headless_404.stderr), [])

        # HTTP 500 still fails
        res_500 = self.run_install(AF_PACKAGE_ACTION="update", AF_TEST_READY_STATUS="500")
        self.assertNotEqual(res_500.returncode, 0)

        # 4. N1/N10/R3-4: httpAdminRoot: false, httpRoot: false, AND httpRoot: false + string
        # httpAdminRoot (upstream red.js:302-314 overrides httpAdminRoot to false whenever
        # httpRoot === false) all verify systemd active without emitting an HTTP probe.
        for opt_line in (
            'httpAdminRoot: false,',
            'httpRoot: false,',
            'httpRoot: false,\n    httpAdminRoot: "/admin",',
        ):
            with self.subTest(option=opt_line):
                settings_path.write_text(
                    base_settings.replace('flowFile: "flows.json",', f'flowFile: "flows.json",\n    {opt_line}'),
                    encoding="utf-8",
                )
                (self.root / "commands.jsonl").write_text("", encoding="utf-8")
                res_disabled = self.run_install(
                    AF_PACKAGE_ACTION="update",
                    AF_TEST_READY_STATUS="404",
                    AF_EMIT_READINESS_RECORD="1",
                )
                self.assertEqual(res_disabled.returncode, 0, res_disabled.stdout + res_disabled.stderr)
                self.assertEqual(parse_readiness_records(res_disabled.stderr), [])
                self.assertFalse(
                    any(c[0] == "curl" and any("127.0.0.1" in a for a in c) for c in self.commands())
                )

    def test_settings_eval_timeout_rollback_console_noise_and_fd_isolation(self):
        # R3-2: Verify dedicated fd 3 channel resists console.log noise, inherited fds > 2
        # (e.g. AF_MAINTENANCE_GUARD_FD) are closed before unprivileged eval & bcryptjs,
        # and a hanging settings.js is killed by timeout and rolls back cleanly.
        self.assertEqual(self.run_install(AF_TEST_VERSION="5.0.10").returncode, 0)
        settings_path = self.root / "etc/nodered/settings.js"
        base_settings = settings_path.read_text(encoding="utf-8")

        # 1. console.log noise in settings.js MUST NOT break parsing of custom httpAdminRoot
        settings_path.write_text(
            'console.log("noisy operator log before module.exports");\n'
            + base_settings.replace('flowFile: "flows.json",', 'flowFile: "flows.json",\n    httpAdminRoot: "/custom",'),
            encoding="utf-8",
        )
        (self.root / "commands.jsonl").write_text("", encoding="utf-8")
        (self.root / "node-eval-invocations.jsonl").write_text("", encoding="utf-8")

        # 2. Pass an extra inherited fd (>= 40, like af-runner's AF_MAINTENANCE_GUARD_FD with CLOEXEC cleared)
        maint_lock = self.root / "tmp/maintenance.lock"
        maint_fh = maint_lock.open("a+")
        maint_fd = fcntl.fcntl(maint_fh.fileno(), fcntl.F_DUPFD, 40)
        try:
            os.set_inheritable(maint_fd, True)
            res_noise_fd = self.run_install(
                pass_fds=(maint_fd,),
                AF_PACKAGE_ACTION="update",
                AF_TEST_VERSION="5.0.11",
                AF_KEEP_EXISTING_SECRETS="0",
                AF_FORCE_PASSWORD_ROTATION="1",
                AF_MAINTENANCE_GUARD_FD=str(maint_fd),
                AF_EMIT_READINESS_RECORD="1",
            )
        finally:
            os.close(maint_fd)
            maint_fh.close()

        self.assertEqual(res_noise_fd.returncode, 0, res_noise_fd.stdout + res_noise_fd.stderr)
        self.assertTrue(
            any(c[0] == "curl" and any("http://127.0.0.1:8525/custom/auth/login" in a for a in c) for c in self.commands()),
            "console.log noise must not prevent parsing httpAdminRoot: /custom",
        )
        evals = self.node_eval_invocations()
        bcrypt_evals = [e for e in evals if e["kind"] == "bcryptjs"]
        settings_evals = [e for e in evals if e["kind"] == "settings"]
        self.assertEqual(len(bcrypt_evals), 1)
        self.assertEqual(len(settings_evals), 1)
        for ev in (bcrypt_evals[0], settings_evals[0]):
            seen = ev.get("seen_fds", [])
            self.assertFalse(
                any(entry["fd"] == maint_fd or "maintenance.lock" in entry["target"] for entry in seen),
                f"Inherited maintenance fd leaked to {ev['kind']} eval: {seen}",
            )
            self.assertFalse(
                any("nodered.lock" in entry["target"] for entry in seen),
                f"Package lock fd leaked to {ev['kind']} eval: {seen}",
            )
        # Dedicated channel fd 3 should be open for settings eval (and NOT for bcryptjs),
        # and settings eval runs under inner timeout inside runuser.
        self.assertTrue(any(entry["fd"] == 3 for entry in settings_evals[0]["seen_fds"]))
        runuser_calls = self.runuser_invocations()
        self.assertTrue(any(r.get("used_inner_timeout") for r in runuser_calls), runuser_calls)

        # 3. Hanging settings.js MUST be killed by timeout and trigger clean rollback to 5.0.11
        settings_path.write_text(
            'while (true) {}\n' + base_settings,
            encoding="utf-8",
        )
        t0 = time.monotonic()
        res_hang = self.run_install(
            AF_PACKAGE_ACTION="update",
            AF_TEST_VERSION="5.0.12",
            AF_NODERED_SETTINGS_EVAL_TIMEOUT="2",
        )
        elapsed = time.monotonic() - t0
        self.assertNotEqual(res_hang.returncode, 0)
        self.assertLess(elapsed, 20.0, f"Hanging settings.js took too long ({elapsed:.1f}s)")
        self.assertIn("timed out", (res_hang.stdout + res_hang.stderr).lower())
        self.assertEqual((self.root / "opt/nodered/.af-version").read_text(encoding="utf-8").strip(), "5.0.11")
        self.assertTrue((self.root / "active-af-nodered.service").exists())

        # 4. R5-3, R5-4 & R5-5: Failing settings.js saves full bounded stderr ONLY to root-only
        # 0600 var/log/aetherflow/nodered-settings-eval.stderr (which survives rollback), never
        # echoes/logs raw source lines (secrets) or raw control markers, and enforces hard RLIMIT_FSIZE.
        diag_path = self.root / "var/log/aetherflow/nodered-settings-eval.stderr"
        install_log_path = self.root / "var/log/aetherflow/install-nodered.log"
        settings_path.write_text(
            'throw new Error("MISSING_CUSTOM_ENV_DIAGNOSTIC");\n' + base_settings,
            encoding="utf-8",
        )
        res_throw = self.run_install(
            AF_PACKAGE_ACTION="update",
            AF_TEST_VERSION="5.0.12",
        )
        self.assertNotEqual(res_throw.returncode, 0)
        throw_out = res_throw.stdout + res_throw.stderr
        # R6-2: only the error class is shown; the message stays in the root-only diag file.
        self.assertIn("Error", throw_out)
        self.assertNotIn("MISSING_CUSTOM_ENV_DIAGNOSTIC", throw_out)
        self.assertIn(str(diag_path), throw_out)
        self.assertTrue(diag_path.is_file(), "Root-only stderr diag file must survive rollback")
        self.assertEqual(stat.S_IMODE(diag_path.stat().st_mode), 0o600)
        self.assertIn("MISSING_CUSTOM_ENV_DIAGNOSTIC", diag_path.read_text(encoding="utf-8"))
        self.assertEqual((self.root / "opt/nodered/.af-version").read_text(encoding="utf-8").strip(), "5.0.11")
        self.assertTrue((self.root / "active-af-nodered.service").exists())

        # R5-3: Secret on offending SyntaxError source line MUST NEVER leak to stdout, stderr,
        # install-nodered.log, or commands.jsonl (only appears in root-only 0600 diag file).
        settings_path.write_text(base_settings, encoding="utf-8")
        install_log_path.write_text("", encoding="utf-8")
        (self.root / "commands.jsonl").write_text("", encoding="utf-8")
        res_secret = self.run_install(
            AF_PACKAGE_ACTION="update",
            AF_TEST_VERSION="5.0.12",
            AF_TEST_SETTINGS_SYNTAX_SECRET="1",
        )
        self.assertNotEqual(res_secret.returncode, 0)
        secret_out = res_secret.stdout + res_secret.stderr
        secret_log = install_log_path.read_text(encoding="utf-8")
        secret_cmds = (self.root / "commands.jsonl").read_text(encoding="utf-8")
        for surface in (secret_out, secret_log, secret_cmds):
            self.assertNotIn("MQTT-S3CRET-PASSWORD-R5-3", surface)
        self.assertIn("SyntaxError", secret_out)
        self.assertNotIn("mqttPassword", secret_out)
        self.assertIn(str(diag_path), secret_out)
        self.assertTrue(diag_path.is_file())
        self.assertEqual(stat.S_IMODE(diag_path.stat().st_mode), 0o600)
        self.assertIn("MQTT-S3CRET-PASSWORD-R5-3", diag_path.read_text(encoding="utf-8"))

        # R5-4: Runner control phrases, ANSI escapes, CR, and >200 char payload in settings.js
        # Error line MUST be stripped/neutralized and length-capped.
        install_log_path.write_text("", encoding="utf-8")
        res_ctrl = self.run_install(
            AF_PACKAGE_ACTION="update",
            AF_TEST_VERSION="5.0.12",
            AF_TEST_SETTINGS_CTRL_INJECT="1",
        )
        self.assertNotEqual(res_ctrl.returncode, 0)
        ctrl_out = res_ctrl.stdout + res_ctrl.stderr
        ctrl_log = install_log_path.read_text(encoding="utf-8")
        for surface in (ctrl_out, ctrl_log):
            low = surface.lower()
            self.assertNotIn("af_diag_failure", low)
            self.assertNotIn("incomplete rollback", low)
            self.assertNotIn("incomplete-rollback", low)
            self.assertNotIn("incomplete_rollback", low)
            self.assertNotIn("recovery backup preserved", low)
            self.assertNotIn("failed to stop", low)
            self.assertNotIn("af_custom_key=", low)
            self.assertNotIn("__af_readiness_probe__", low)
            self.assertNotIn("__runner_exit_error__", low)
            self.assertNotIn("[progress:99]", low)
            self.assertNotIn("report_progress", low)
            self.assertNotIn("\x1b", surface)
            self.assertNotIn("\r", surface)
        # Error summary is capped to <= 200 chars (not containing the full 240 Z's)
        self.assertNotIn("Z" * 180, ctrl_out)
        self.assertIn(str(diag_path), ctrl_out)

        # R5-5: Hard RLIMIT_FSIZE=2097152 AND 64 KiB bounded reader prevent stderr flooding
        (self.root / "node-eval-invocations.jsonl").write_text("", encoding="utf-8")
        res_big_err = self.run_install(
            AF_PACKAGE_ACTION="update",
            AF_TEST_VERSION="5.0.12",
            AF_TEST_SETTINGS_BIG_STDERR="1",
        )
        self.assertNotEqual(res_big_err.returncode, 0)
        big_evals = [e for e in self.node_eval_invocations() if e["kind"] == "settings"]
        self.assertEqual(len(big_evals), 1)
        self.assertEqual(big_evals[0]["rlimit_fsize"], [2097152, 2097152], big_evals[0])
        self.assertTrue(diag_path.is_file())
        self.assertEqual(stat.S_IMODE(diag_path.stat().st_mode), 0o600)
        diag_bytes = diag_path.read_bytes()
        self.assertLessEqual(len(diag_bytes), 65536)
        self.assertNotIn(b"TAIL_BEYOND_64K_MARKER", diag_bytes)
        self.assertIn("SyntaxError", res_big_err.stdout + res_big_err.stderr)
        self.assertNotIn("Oversized stderr diagnostic line", res_big_err.stdout + res_big_err.stderr)

        # R6-1: a background child holding stderr must not block the installer.
        started = time.monotonic()
        res_bg = self.run_install(
            AF_PACKAGE_ACTION="update",
            AF_TEST_VERSION="5.0.12",
            AF_TEST_SETTINGS_BG_CHILD="1",
        )
        self.assertNotEqual(res_bg.returncode, 0)
        self.assertLess(time.monotonic() - started, 25, "installer blocked on a background child holding stderr")
        self.assertEqual((self.root / "opt/nodered/.af-version").read_text(encoding="utf-8").strip(), "5.0.11")
        self.assertEqual((self.root / "opt/nodered/.af-version").read_text(encoding="utf-8").strip(), "5.0.11")

        # Subsequent healthy update removes the stale root-only stderr diagnostic file
        res_clean = self.run_install(AF_PACKAGE_ACTION="update", AF_TEST_VERSION="5.0.12")
        self.assertEqual(res_clean.returncode, 0, res_clean.stdout + res_clean.stderr)
        self.assertFalse(diag_path.exists())

    def test_integrity_and_staging_failures_fail_closed_before_mutation(self):
        self.assertEqual(self.run_install(AF_TEST_VERSION="5.0.10").returncode, 0)
        original_managed = (self.root / "etc/nodered/aetherflow-settings.json").read_text(encoding="utf-8")
        original_red_js = (self.root / "opt/nodered/node_modules/node-red/red.js").read_text(encoding="utf-8")
        (self.root / "var/lib/nodered/flows.json").write_text('[{"id":"keep"}]\n', encoding="utf-8")

        for failure_mode, extra in (
            ("node-checksum", {"AF_TEST_NODE_VERSION": "24.25.0"}),
            ("node-corrupt-tarball", {"AF_TEST_NODE_VERSION": "24.25.0"}),
            ("npm-integrity", {}),
            ("npm-version-mismatch", {}),
            ("npm-missing-lockfile", {}),
            ("npm-missing-lock-integrity", {}),
            ("npm-bad-lock-version", {}),
            # N5: Full lockfile tree checks (git/file/link/http/sha1/orphan inBundle)
            ("npm-lock-git-source", {}),
            ("npm-lock-file-source", {}),
            ("npm-lock-link-source", {}),
            ("npm-lock-http-source", {}),
            ("npm-lock-sha1-integrity", {}),
            ("npm-lock-orphan-inbundle", {}),
            ("bcrypt", {"AF_KEEP_EXISTING_SECRETS": "0", "AF_FORCE_PASSWORD_ROTATION": "1"}),
        ):
            with self.subTest(failure=failure_mode):
                (self.root / "commands.jsonl").write_text("", encoding="utf-8")
                res = self.run_install(
                    AF_PACKAGE_ACTION="update",
                    AF_TEST_VERSION="5.0.11",
                    AF_TEST_FAILURE=failure_mode,
                    **extra,
                )
                self.assertNotEqual(res.returncode, 0, res.stdout + res.stderr)
                cmds = self.commands()
                self.assertFalse(any(c[:2] == ["systemctl", "stop"] for c in cmds), cmds)
                self.assertEqual((self.root / "opt/nodered/.af-version").read_text(encoding="utf-8").strip(), "5.0.10")
                self.assertEqual((self.root / "opt/nodered/node_modules/node-red/red.js").read_text(encoding="utf-8"), original_red_js)
                self.assertEqual((self.root / "etc/nodered/aetherflow-settings.json").read_text(encoding="utf-8"), original_managed)
                self.assertEqual((self.root / "var/lib/nodered/flows.json").read_text(encoding="utf-8"), '[{"id":"keep"}]\n')

    def test_fresh_install_node_shasums_and_checksum_failures_leave_no_artifacts(self):
        for failure_mode in ("node-shasums-fetch", "node-checksum"):
            with self.subTest(failure=failure_mode):
                res = self.run_install(AF_TEST_FAILURE=failure_mode)
                self.assertNotEqual(res.returncode, 0)
                self.assertFalse((self.root / "install/.nodered.lock").exists())
                self.assertFalse((self.root / "opt/nodered").exists())
                self.assertFalse((self.root / "opt/nodered-runtime").exists())
                self.assertFalse((self.root / "etc/nodered").exists())
                self.assertFalse((self.root / "user-nodered").exists())

    def test_semver_ordering_early_and_auto_resolved_downgrade_rejection_and_reinstall(self):
        # Invalid non-exact target rejected
        res = self.run_install(AF_TARGET_VERSION="latest")
        self.assertNotEqual(res.returncode, 0)
        self.assertFalse((self.root / "install/.nodered.lock").exists())

        # N8: Install prerelease 5.1.0-beta.2 -> upgrade to 5.1.0-beta.10 -> upgrade to 5.1.0 (ALL ALLOWED without AF_ALLOW_DOWNGRADE!)
        res_beta2 = self.run_install(AF_TARGET_VERSION="5.1.0-beta.2")
        self.assertEqual(res_beta2.returncode, 0, res_beta2.stdout + res_beta2.stderr)
        self.assertEqual((self.root / "opt/nodered/.af-version").read_text(encoding="utf-8").strip(), "5.1.0-beta.2")

        # Prerelease downgrade 5.1.0-beta.2 -> 5.1.0-beta.1 refused BEFORE apt-get
        (self.root / "commands.jsonl").write_text("", encoding="utf-8")
        res_beta1 = self.run_install(AF_PACKAGE_ACTION="update", AF_TARGET_VERSION="5.1.0-beta.1")
        self.assertNotEqual(res_beta1.returncode, 0)
        self.assertFalse(any(c[0] == "apt-get" for c in self.commands()), self.commands())

        # Numeric prerelease comparison 5.1.0-beta.2 -> 5.1.0-beta.10 allowed
        res_beta10 = self.run_install(AF_PACKAGE_ACTION="update", AF_TARGET_VERSION="5.1.0-beta.10")
        self.assertEqual(res_beta10.returncode, 0, res_beta10.stdout + res_beta10.stderr)
        self.assertEqual((self.root / "opt/nodered/.af-version").read_text(encoding="utf-8").strip(), "5.1.0-beta.10")

        # N8: 5.1.0-beta.10 -> 5.1.0 allowed without AF_ALLOW_DOWNGRADE!
        res_rel = self.run_install(AF_PACKAGE_ACTION="update", AF_TARGET_VERSION="5.1.0")
        self.assertEqual(res_rel.returncode, 0, res_rel.stdout + res_rel.stderr)
        self.assertEqual((self.root / "opt/nodered/.af-version").read_text(encoding="utf-8").strip(), "5.1.0")

        # N8: 5.1.0 -> 5.1.0-beta.2 refused BEFORE apt-get runs!
        (self.root / "commands.jsonl").write_text("", encoding="utf-8")
        res_to_beta = self.run_install(AF_PACKAGE_ACTION="update", AF_TARGET_VERSION="5.1.0-beta.2")
        self.assertNotEqual(res_to_beta.returncode, 0)
        self.assertEqual((self.root / "opt/nodered/.af-version").read_text(encoding="utf-8").strip(), "5.1.0")
        self.assertFalse(any(c[0] == "apt-get" for c in self.commands()), self.commands())

        # N12: Auto-resolved downgrade (no AF_TARGET_VERSION, npm dist-tags returns 5.0.11) refused BEFORE apt-get runs!
        (self.root / "commands.jsonl").write_text("", encoding="utf-8")
        res_auto_down = self.run_install(AF_PACKAGE_ACTION="update", AF_TEST_VERSION="5.0.11")
        self.assertNotEqual(res_auto_down.returncode, 0)
        self.assertEqual((self.root / "opt/nodered/.af-version").read_text(encoding="utf-8").strip(), "5.1.0")
        self.assertFalse(any(c[0] == "apt-get" for c in self.commands()), self.commands())

        # AF_ALLOW_DOWNGRADE=1 allows intentional downgrade (including to prerelease)
        allowed = self.run_install(AF_PACKAGE_ACTION="update", AF_TARGET_VERSION="5.0.9", AF_ALLOW_DOWNGRADE="1")
        self.assertEqual(allowed.returncode, 0, allowed.stdout + allowed.stderr)
        self.assertEqual((self.root / "opt/nodered/.af-version").read_text(encoding="utf-8").strip(), "5.0.9")

        # Reinstall of same version preserves secrets and succeeds
        before = self.managed_settings()
        reinst = self.run_install(AF_PACKAGE_ACTION="reinstall", AF_TARGET_VERSION="5.0.9")
        self.assertEqual(reinst.returncode, 0, reinst.stdout + reinst.stderr)
        self.assertEqual(self.managed_settings(), before)

    def test_package_lock_concurrency_and_detached_helper_fd_isolation(self):
        # R3-1: /run/aetherflow stays 0750 untouched; private lock lives in /run/aetherflow/pkg-locks (0700).
        run_af_dir = self.root / "run/aetherflow"
        run_af_dir.mkdir(parents=True, exist_ok=True)
        run_af_dir.chmod(0o750)
        orig_run_af_stat = run_af_dir.stat()
        lock_dir = run_af_dir / "pkg-locks"
        lock_dir.mkdir(parents=True, exist_ok=True)
        lock_dir.chmod(0o700)
        lock_file = lock_dir / "nodered.lock"
        active_stage = self.root / "opt/.nodered-stage.active123"
        active_stage.mkdir(parents=True, exist_ok=True)
        (active_stage / "inuse").write_text("busy\n", encoding="utf-8")

        with lock_file.open("a+") as held_fh:
            fcntl.flock(held_fh.fileno(), fcntl.LOCK_EX | fcntl.LOCK_NB)
            try:
                res_inst = self.run_install()
                self.assertNotEqual(res_inst.returncode, 0)
                self.assertIn("already in progress", res_inst.stdout + res_inst.stderr)
                self.assertTrue(active_stage.is_dir(), "Busy install must not sweep another run's stage dir")
                self.assertEqual(stat.S_IMODE(run_af_dir.stat().st_mode), 0o750)

                res_rem = self.run_remove(DELETE_DATA="false")
                self.assertNotEqual(res_rem.returncode, 0)
                self.assertIn("already in progress", res_rem.stdout + res_rem.stderr)
                self.assertEqual(stat.S_IMODE(run_af_dir.stat().st_mode), 0o750)
            finally:
                fcntl.flock(held_fh.fileno(), fcntl.LOCK_UN)

        # R3-7: Detached helper (af-certbot-sync) MUST actually start and MUST NOT inherit the package lock FD!
        certbot_helper = self.root / "usr/local/bin/af-certbot-sync"
        certbot_helper.parent.mkdir(parents=True, exist_ok=True)
        certbot_pidfile = self.root / "tmp/certbot.pid"
        certbot_helper.write_text(
            f"#!/bin/sh\necho $$ > {certbot_pidfile}\n/bin/sleep 15\n",
            encoding="utf-8",
        )
        certbot_helper.chmod(0o755)

        res_ok = self.run_install(AF_TEST_DISABLE_DETACHED_HELPERS="0")
        self.assertEqual(res_ok.returncode, 0, res_ok.stdout + res_ok.stderr)
        self.assertEqual(stat.S_IMODE(run_af_dir.stat().st_mode), 0o750)
        # Wait up to 5s for the detached helper to start and write its PID, then PROVE it is alive
        pid_str = ""
        for _ in range(100):
            if certbot_pidfile.is_file():
                pid_str = certbot_pidfile.read_text(encoding="utf-8").strip()
                if pid_str.isdigit():
                    break
            time.sleep(0.05)
        self.assertTrue(pid_str.isdigit(), f"Detached helper af-certbot-sync never started (pidfile={pid_str!r})")
        helper_pid = int(pid_str)
        try:
            # Prove helper is actually alive right now
            os.kill(helper_pid, 0)
            # Verify flock on nodered.lock is FREE while helper is alive
            with lock_file.open("a+") as test_fh:
                fcntl.flock(test_fh.fileno(), fcntl.LOCK_EX | fcntl.LOCK_NB)
                fcntl.flock(test_fh.fileno(), fcntl.LOCK_UN)
            # Also confirm helper still alive after flock check and holds no fd to nodered.lock
            os.kill(helper_pid, 0)
            helper_fd_dir = Path(f"/proc/{helper_pid}/fd")
            if helper_fd_dir.is_dir():
                for fd_entry in helper_fd_dir.iterdir():
                    try:
                        self.assertNotIn("nodered.lock", os.readlink(fd_entry))
                    except OSError:
                        pass
        finally:
            try:
                os.kill(helper_pid, 15)
            except ProcessLookupError:
                pass

        # R3-1: Remover must also preserve /run/aetherflow's 0750 mode and owner and never chown it
        (self.root / "commands.jsonl").write_text("", encoding="utf-8")
        res_rem_ok = self.run_remove(DELETE_DATA="false")
        self.assertEqual(res_rem_ok.returncode, 0, res_rem_ok.stdout + res_rem_ok.stderr)
        rem_run_af_stat = run_af_dir.stat()
        self.assertEqual(stat.S_IMODE(rem_run_af_stat.st_mode), 0o750)
        self.assertEqual(rem_run_af_stat.st_uid, orig_run_af_stat.st_uid)
        self.assertEqual(rem_run_af_stat.st_gid, orig_run_af_stat.st_gid)
        self.assertFalse(any(c[0] == "chown" and str(run_af_dir) in c for c in self.commands()))

        # R3-1: Symlinked /run/aetherflow/pkg-locks AND symlinked /run/aetherflow both fail closed
        shutil.rmtree(lock_dir)
        lock_dir.symlink_to(self.root / "tmp")
        res_sym_priv = self.run_install(AF_PACKAGE_ACTION="update")
        self.assertNotEqual(res_sym_priv.returncode, 0)
        self.assertIn("lock directory", (res_sym_priv.stdout + res_sym_priv.stderr).lower())
        lock_dir.unlink()

        shutil.rmtree(run_af_dir)
        run_af_dir.symlink_to(self.root / "tmp")
        res_sym_lock = self.run_install(AF_PACKAGE_ACTION="update")
        self.assertNotEqual(res_sym_lock.returncode, 0)
        self.assertIn("lock directory", (res_sym_lock.stdout + res_sym_lock.stderr).lower())
        run_af_dir.unlink()

    def test_disk_space_preflight_stale_stage_cleanup_group_and_arch(self):
        # 1. N7: Disk space preflight sized for peak usage (staging + recovery on same FS):
        # 550 MB free (which would have passed old 512 MB check) MUST fail closed!
        res_df_peak = self.run_install(AF_TEST_DF_AVAIL_MB="550")
        self.assertNotEqual(res_df_peak.returncode, 0)
        self.assertFalse((self.root / "install/.nodered.lock").exists())
        self.assertFalse((self.root / "opt/nodered").exists())

        res_df_low = self.run_install(AF_TEST_DF_FAIL="1")
        self.assertNotEqual(res_df_low.returncode, 0)
        self.assertFalse((self.root / "install/.nodered.lock").exists())

        # 1b. R3-6: Rollback copy of DATA_DIR is budgeted (2*data + 640 MB on same FS), AND
        # requirements > 100000 MB are checked in KB rather than tripping shared check_disk_space's
        # >100000 KB bug.
        (self.root / "var/lib/nodered").mkdir(parents=True, exist_ok=True)
        # 400 MB data dir -> requires 2*400 + 640 = 1440 MB on same FS; 1200 MB free must fail
        res_df_data_rb = self.run_install(AF_TEST_DU_DATA_MB="400", AF_TEST_DF_AVAIL_MB="1200")
        self.assertNotEqual(res_df_data_rb.returncode, 0)
        self.assertFalse((self.root / "install/.nodered.lock").exists())
        # 60000 MB data dir -> requires 2*60000 + 640 = 120640 MB (>100000 MB); 105000 MB free MUST fail!
        res_df_over100k = self.run_install(AF_TEST_DU_DATA_MB="60000", AF_TEST_DF_AVAIL_MB="105000")
        self.assertNotEqual(res_df_over100k.returncode, 0)
        self.assertFalse((self.root / "install/.nodered.lock").exists())
        shutil.rmtree(self.root / "var/lib/nodered")

        # 2. Unsupported arch fails closed
        res_arch = self.run_install(AF_TEST_ARCH="riscv64")
        self.assertNotEqual(res_arch.returncode, 0)
        self.assertFalse((self.root / "install/.nodered.lock").exists())

        # 3. Under lock, stale stage & .af-restore.* dirs cleaned + pre-existing group nodered handled + arm64 supported
        stale_stage = self.root / "opt/.nodered-stage.stale999"
        stale_stage.mkdir(parents=True, exist_ok=True)
        (stale_stage / "leftover").write_text("stale\n", encoding="utf-8")
        stale_restore = self.root / "opt/.nodered.af-restore.stale888"
        stale_restore.mkdir(parents=True, exist_ok=True)
        (stale_restore / "leftover").write_text("stale\n", encoding="utf-8")
        (self.root / "group-nodered").touch()  # group exists, user-nodered does NOT
        self._build_node_tarball("24.24.0", "arm64")

        res_ok = self.run_install(AF_TEST_ARCH="aarch64")
        self.assertEqual(res_ok.returncode, 0, res_ok.stdout + res_ok.stderr)
        self.assertFalse(stale_stage.exists())
        self.assertFalse(stale_restore.exists())
        self.assertTrue((self.root / "user-nodered").exists())
        self.assertTrue(any(c[0] == "useradd" and "-g" in c for c in self.commands()))

        # 4. opus-6 / R4-3: Upgrading from a pre-existing Node 22 runtime to Node 24 LTS with NO
        # native *.node addons succeeds cleanly, never runs npm rebuild, and emits a notice.
        (self.root / "opt/nodered-runtime/.af-node-major").write_text("22\n", encoding="utf-8")
        (self.root / "npm-invocations.jsonl").write_text("", encoding="utf-8")
        res_major_up = self.run_install(AF_PACKAGE_ACTION="update", AF_TEST_ARCH="aarch64")
        self.assertEqual(res_major_up.returncode, 0, res_major_up.stdout + res_major_up.stderr)
        self.assertEqual((self.root / "opt/nodered-runtime/.af-node-major").read_text(encoding="utf-8").strip(), "24")
        self.assertIn("docs/nodered.md", res_major_up.stdout + res_major_up.stderr)
        self.assertFalse(any("rebuild" in inv["args"] for inv in self.npm_invocations()))

    @staticmethod
    def _make_synthetic_elf(e_machine: int, symbol_payload: bytes) -> bytes:
        # Minimal ELF64 little-endian header (e_ident[16] + e_type(ET_DYN=3) + e_machine) + payload
        return b"\x7fELF\x02\x01\x01" + (b"\x00" * 9) + struct.pack("<HH", 3, e_machine) + symbol_payload

    def test_node_major_upgrade_non_blocking_abi_scan_elf_classification_and_sanitization(self):
        # R5-1, R5-2 & R5-4: Never run npm rebuild (even if AF_NODERED_REBUILD_NATIVE=1 is set).
        # Non-blocking ELF symbol scan classifies N-API vs non-N-API addons across major upgrades,
        # retained-uninstall reinstalls, and interrupted runs (missing receipt), sanitizing package names.
        self.assertEqual(self.run_install(AF_TEST_VERSION="5.0.10").returncode, 0)
        nm_root = self.root / "var/lib/nodered/node_modules"
        receipt_path = self.root / "etc/nodered/node-runtime-receipt.txt"

        # 1. Seed ONLY N-API ELF addon (e.g. @serialport/bindings-cpp), non-ELF win32 prebuild,
        # wrong-arch ARM32 ELF (e_machine=40) with ABI symbol, and a symlink outside node_modules.
        napi_addon = nm_root / "@serialport/bindings-cpp/prebuilds/linux-x64/bindings.glibc.node"
        napi_addon.parent.mkdir(parents=True, exist_ok=True)
        napi_addon.write_bytes(self._make_synthetic_elf(62, b"\x00napi_register_module_v1\x00"))

        win_addon = nm_root / "@serialport/bindings-cpp/prebuilds/win32-x64/bindings.node"
        win_addon.parent.mkdir(parents=True, exist_ok=True)
        win_addon.write_bytes(b"MZ\x90\x00node_register_module_v127\x00")

        arm_addon = nm_root / "@serialport/bindings-cpp/prebuilds/linux-arm/bindings.node"
        arm_addon.parent.mkdir(parents=True, exist_ok=True)
        arm_addon.write_bytes(self._make_synthetic_elf(40, b"\x00node_register_module_v127\x00"))

        outside_dir = self.root / "tmp/outside-addon-dir"
        outside_dir.mkdir(parents=True, exist_ok=True)
        (outside_dir / "escape.node").write_bytes(self._make_synthetic_elf(62, b"\x00node_register_module_v127\x00"))
        (nm_root / "symlinked-outside").symlink_to(outside_dir)

        # Simulate Node 22 -> 24 upgrade: N-API / win32 / wrong-arch / symlink MUST NOT trigger ABI warning!
        receipt_path.write_text("node_major=22\n", encoding="utf-8")
        (self.root / "opt/nodered-runtime/.af-node-major").write_text("22\n", encoding="utf-8")
        (self.root / "npm-invocations.jsonl").write_text("", encoding="utf-8")
        res_napi = self.run_install(AF_PACKAGE_ACTION="update", AF_TEST_VERSION="5.0.11")
        self.assertEqual(res_napi.returncode, 0, res_napi.stdout + res_napi.stderr)
        napi_out = res_napi.stdout + res_napi.stderr
        self.assertNotIn("@serialport/bindings-cpp", napi_out)
        self.assertNotIn("symlinked-outside", napi_out)
        self.assertIn("no non-N-API native addons were detected", napi_out)
        self.assertFalse(any("rebuild" in inv["args"] for inv in self.npm_invocations()))
        self.assertEqual(stat.S_IMODE(receipt_path.stat().st_mode), 0o600)
        receipt_napi = receipt_path.read_text(encoding="utf-8")
        self.assertIn("node_major=24\n", receipt_napi)
        self.assertIn("abi_affected_packages=none\n", receipt_napi)

        # 2. Seed non-N-API ABI-specific ELF addons (node_register_module_v127 and node_module_register),
        # plus a maliciously named package dir with runner control phrases & non-printables (R5-4).
        abi_addon = nm_root / "better-sqlite3/build/Release/better_sqlite3.node"
        abi_addon.parent.mkdir(parents=True, exist_ok=True)
        abi_addon.write_bytes(self._make_synthetic_elf(62, b"\x00node_register_module_v127\x00"))

        scoped_abi = nm_root / "@legacy/native-mod/build/Release/legacy.node"
        scoped_abi.parent.mkdir(parents=True, exist_ok=True)
        scoped_abi.write_bytes(self._make_synthetic_elf(62, b"\x00node_module_register\x00"))

        evil_pkg_name = "evil_AF_DIAG_FAILURE=x incomplete rollback failed to stop [PROGRESS:99]\x1b[31m"
        evil_abi = nm_root / evil_pkg_name / "build/evil.node"
        evil_abi.parent.mkdir(parents=True, exist_ok=True)
        evil_abi.write_bytes(self._make_synthetic_elf(62, b"\x00node_register_module_v127\x00"))

        # Node 22 -> 24 update MUST PROCEED (non-blocking!), NEVER run npm rebuild even if
        # AF_NODERED_REBUILD_NATIVE=1 is set, emit sanitized warnings BEFORE & AFTER commit,
        # and record sanitized affected packages in root-only 0600 node-runtime-receipt.txt.
        receipt_path.write_text("node_major=22\n", encoding="utf-8")
        (self.root / "opt/nodered-runtime/.af-node-major").write_text("22\n", encoding="utf-8")
        (self.root / "npm-invocations.jsonl").write_text("", encoding="utf-8")
        res_abi = self.run_install(
            AF_PACKAGE_ACTION="update",
            AF_TEST_VERSION="5.0.12",
            AF_NODERED_REBUILD_NATIVE="1",
        )
        self.assertEqual(res_abi.returncode, 0, res_abi.stdout + res_abi.stderr)
        self.assertFalse(any("rebuild" in inv["args"] for inv in self.npm_invocations()), self.npm_invocations())
        self.assertEqual((self.root / "opt/nodered/.af-version").read_text(encoding="utf-8").strip(), "5.0.12")
        self.assertEqual((self.root / "opt/nodered-runtime/.af-node-major").read_text(encoding="utf-8").strip(), "24")

        abi_out = res_abi.stdout + res_abi.stderr
        # Warn both BEFORE commit (pre-flight) and AFTER commit
        self.assertIn("Proceeding with update without running third-party install scripts", abi_out)
        self.assertIn("The installer does not execute third-party palette install scripts", abi_out)
        self.assertIn("better-sqlite3", abi_out)
        self.assertIn("@legacy/native-mod", abi_out)
        self.assertNotIn("@serialport/bindings-cpp", abi_out)
        self.assertIn("systemd-run", abi_out)
        self.assertIn("docs/nodered.md", abi_out)

        receipt_abi = receipt_path.read_text(encoding="utf-8")
        self.assertIn("node_major=24\n", receipt_abi)
        self.assertIn("previous_node_major=22\n", receipt_abi)
        self.assertIn("better-sqlite3", receipt_abi)
        self.assertIn("@legacy/native-mod", receipt_abi)
        self.assertNotIn("@serialport/bindings-cpp", receipt_abi)

        # R5-4: Sanitized output & receipt must NEVER contain raw runner control phrases or escapes
        install_log_txt = (self.root / "var/log/aetherflow/install-nodered.log").read_text(encoding="utf-8")
        for surface in (abi_out, receipt_abi, install_log_txt):
            low = surface.lower()
            self.assertNotIn("af_diag_failure=", low)
            self.assertNotIn("incomplete rollback", low)
            self.assertNotIn("failed to stop", low)
            self.assertNotIn("[progress:99]", low)
            self.assertNotIn("\x1b", surface)

        # 3. Same-major update (receipt=24, runtime=24) skips ABI scan and emits no ABI warning
        res_same = self.run_install(AF_PACKAGE_ACTION="update", AF_TEST_VERSION="5.0.13")
        self.assertEqual(res_same.returncode, 0, res_same.stdout + res_same.stderr)
        self.assertNotIn("better-sqlite3", res_same.stdout + res_same.stderr)
        self.assertIn("abi_scan_performed=0\n", receipt_path.read_text(encoding="utf-8"))

        # 4. Retained uninstall followed by reinstall when previous receipt recorded Node 22:
        # /opt/nodered-runtime is gone, but receipt survives and triggers ABI scan & warnings!
        receipt_path.write_text("node_major=22\n", encoding="utf-8")
        self.assertEqual(self.run_remove(DELETE_DATA="false").returncode, 0)
        self.assertFalse((self.root / "opt/nodered-runtime").exists())
        self.assertTrue(receipt_path.is_file())
        res_reinst_ret = self.run_install(AF_TEST_VERSION="5.0.13")
        self.assertEqual(res_reinst_ret.returncode, 0, res_reinst_ret.stdout + res_reinst_ret.stderr)
        self.assertIn("better-sqlite3", res_reinst_ret.stdout + res_reinst_ret.stderr)
        self.assertIn("abi_scan_performed=1\n", receipt_path.read_text(encoding="utf-8"))

        # 5. Interrupted/unknown previous major (receipt missing while runtime is already 24):
        # MUST still scan node_modules and warn, then record node_major=24 in receipt!
        receipt_path.unlink()
        res_unknown = self.run_install(AF_PACKAGE_ACTION="update", AF_TEST_VERSION="5.0.14")
        self.assertEqual(res_unknown.returncode, 0, res_unknown.stdout + res_unknown.stderr)
        self.assertIn("better-sqlite3", res_unknown.stdout + res_unknown.stderr)
        self.assertIn("node_major=24\n", receipt_path.read_text(encoding="utf-8"))
        self.assertIn("abi_scan_performed=1\n", receipt_path.read_text(encoding="utf-8"))

    def test_missing_runuser_fails_with_clear_error(self):
        # Minor: Missing runuser must produce a clear [ERROR] mentioning runuser before apt-get.
        no_runuser_bin = self.root / "no-runuser-bin"
        no_runuser_bin.mkdir(parents=True, exist_ok=True)
        for src_dir in ("/usr/bin", "/bin"):
            if not os.path.isdir(src_dir):
                continue
            for entry in os.listdir(src_dir):
                if entry == "runuser":
                    continue
                dst = no_runuser_bin / entry
                if not dst.exists() and not dst.is_symlink():
                    dst.symlink_to(os.path.join(src_dir, entry))
        (self.root / "mock-bin/runuser").unlink()
        res = self.run_install(PATH=f"{self.root}/mock-bin:{no_runuser_bin}")
        self.assertNotEqual(res.returncode, 0)
        out = res.stdout + res.stderr
        self.assertIn("runuser", out)
        self.assertIn("not found", out.lower())
        self.assertFalse(any(c[0] == "apt-get" for c in self.commands()), self.commands())

    def test_sigterm_cleanup_releases_lock_and_stage_dir(self):
        # R4-9: SIGTERM mid-run invokes trap, releases package lock, and leaves no stray lock contention.
        import signal as _signal
        env = self._build_env(AF_TEST_PAUSE_FOR_SIGNAL="1")
        marker = self.root / "ready-for-signal"
        proc = subprocess.Popen(
            ["/bin/bash", str(self.install_script)],
            env=env,
            stdin=subprocess.DEVNULL,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
            start_new_session=True,
        )
        try:
            deadline = time.monotonic() + 15.0
            while time.monotonic() < deadline:
                if marker.is_file():
                    break
                if proc.poll() is not None:
                    break
                time.sleep(0.05)
            self.assertTrue(marker.is_file(), "Installer did not reach apt-get pause marker")
            os.killpg(proc.pid, _signal.SIGTERM)
            out, err = proc.communicate(timeout=15)
            self.assertEqual(proc.returncode, 143, out + err)
        finally:
            if proc.poll() is None:
                try:
                    os.killpg(proc.pid, _signal.SIGKILL)
                except ProcessLookupError:
                    pass
                proc.communicate(timeout=5)
            else:
                if proc.stdout:
                    proc.stdout.close()
                if proc.stderr:
                    proc.stderr.close()

        # Lock MUST be released immediately after SIGTERM trap completes
        lock_file = self.root / "run/aetherflow/pkg-locks/nodered.lock"
        self.assertTrue(lock_file.is_file())
        with lock_file.open("a+") as test_fh:
            fcntl.flock(test_fh.fileno(), fcntl.LOCK_EX | fcntl.LOCK_NB)
            fcntl.flock(test_fh.fileno(), fcntl.LOCK_UN)

        # Subsequent normal install succeeds cleanly
        marker.unlink(missing_ok=True)
        res_after = self.run_install()
        self.assertEqual(res_after.returncode, 0, res_after.stdout + res_after.stderr)

    def test_readiness_restart_inactive_and_incomplete_rollback_with_user_and_npm_cache(self):
        # 1. N12: Failed FRESH install (readiness AND bcrypt) removes newly created nodered user AND group
        for fresh_fail_mode in ("bcrypt", "readiness"):
            with self.subTest(fresh_failure=fresh_fail_mode):
                fresh_fail = self.run_install(AF_TEST_FAILURE=fresh_fail_mode)
                self.assertNotEqual(fresh_fail.returncode, 0)
                self.assertFalse((self.root / "install/.nodered.lock").exists())
                self.assertFalse((self.root / "opt/nodered").exists())
                self.assertFalse((self.root / "opt/nodered-runtime").exists())
                self.assertFalse((self.root / "etc/systemd/system/af-nodered.service").exists())
                self.assertFalse((self.root / "user-nodered").exists(), "Fresh rollback must delete created user")
                self.assertFalse((self.root / "group-nodered").exists(), "Fresh rollback must delete created group")

        # 2. N12: Failed FRESH install when nodered group ALREADY existed removes only user, keeps pre-existing group
        (self.root / "group-nodered").touch()
        fresh_fail_grp = self.run_install(AF_TEST_FAILURE="readiness")
        self.assertNotEqual(fresh_fail_grp.returncode, 0)
        self.assertFalse((self.root / "user-nodered").exists())
        self.assertTrue((self.root / "group-nodered").exists(), "Pre-existing group must not be removed on rollback")
        (self.root / "group-nodered").unlink()

        # 3. Healthy install on 5.0.10 + Node 24.24.0
        self.assertEqual(self.run_install(AF_TEST_VERSION="5.0.10", AF_TEST_NODE_VERSION="24.24.0").returncode, 0)
        (self.root / "var/lib/nodered/flows.json").write_text('[{"id":"prod-flow"}]\n', encoding="utf-8")
        (self.root / "var/lib/nodered/.config.runtime.json").write_text('{"_credentialSecret":"x"}\n', encoding="utf-8")
        (self.root / "var/lib/nodered/.npm").mkdir(parents=True, exist_ok=True)
        (self.root / "var/lib/nodered/.npm/cache.bin").write_text("big-cache\n", encoding="utf-8")
        old_managed = self.managed_settings()

        # 4. Failed updates (readiness, restart, inactive) all roll back cleanly and KEEP existing nodered user
        self._build_node_tarball("24.25.0")
        for failure_mode in ("readiness", "restart", "inactive"):
            with self.subTest(failure=failure_mode):
                (self.root / "restart-failed-once").unlink(missing_ok=True)
                (self.root / "inactive-failed-once").unlink(missing_ok=True)
                upd_fail = self.run_install(
                    AF_PACKAGE_ACTION="update",
                    AF_KEEP_EXISTING_SECRETS="1",
                    AF_TEST_VERSION="5.0.11",
                    AF_TEST_NODE_VERSION="24.25.0",
                    AF_APP_PORT="18599",
                    AF_TEST_FAILURE=failure_mode,
                )
                self.assertNotEqual(upd_fail.returncode, 0)
                self.assertEqual((self.root / "opt/nodered/.af-version").read_text(encoding="utf-8").strip(), "5.0.10")
                self.assertIn("5.0.10", (self.root / "opt/nodered/node_modules/node-red/red.js").read_text(encoding="utf-8"))
                self.assertEqual((self.root / "opt/nodered-runtime/.af-node-archive").read_text(encoding="utf-8").strip(), "node-v24.24.0-linux-x64")
                self.assertEqual(self.managed_settings(), old_managed)
                self.assertEqual((self.root / "var/lib/nodered/flows.json").read_text(encoding="utf-8"), '[{"id":"prod-flow"}]\n')
                self.assertEqual((self.root / "var/lib/nodered/.config.runtime.json").read_text(encoding="utf-8"), '{"_credentialSecret":"x"}\n')
                self.assertTrue((self.root / "active-af-nodered.service").exists())
                self.assertTrue((self.root / "user-nodered").exists())

        # 5. Incomplete rollback preserves backup, does NOT restart service, and backup excludes .npm cache
        (self.root / "readiness-failed-once").unlink(missing_ok=True)
        (self.root / "var/lib/nodered/.npm").mkdir(parents=True, exist_ok=True)
        (self.root / "var/lib/nodered/.npm/cache.bin").write_text("big-cache\n", encoding="utf-8")
        (self.root / "commands.jsonl").write_text("", encoding="utf-8")
        inc = self.run_install(
            AF_PACKAGE_ACTION="update",
            AF_KEEP_EXISTING_SECRETS="1",
            AF_TEST_VERSION="5.0.11",
            AF_TEST_NODE_VERSION="24.24.0",
            AF_TEST_FAILURE="rollback-quiesce",
        )
        self.assertNotEqual(inc.returncode, 0)
        backups = list((self.root / "var/backups/aetherflow-recovery").glob("af-nodered-*"))
        self.assertTrue(backups, "Recovery backup must be preserved on incomplete rollback")
        data_backup = backups[0] / "3"
        self.assertTrue((data_backup / "flows.json").is_file())
        self.assertTrue((data_backup / ".config.runtime.json").is_file())
        self.assertFalse((data_backup / ".npm").exists(), ".npm cache must be excluded from update snapshot")
        restart_calls = [c for c in self.commands() if c[:2] == ["systemctl", "restart"]]
        self.assertEqual(len(restart_calls), 1, restart_calls)

    def test_retained_uninstall_preserves_override_and_purge_cleans_all(self):
        self.assertEqual(self.run_install().returncode, 0)
        initial = self.managed_settings()
        (self.root / "var/lib/nodered/flows.json").write_text('[{"id":"keep-me"}]\n', encoding="utf-8")
        (self.root / "var/lib/unrelated.sentinel").write_text("do-not-touch\n", encoding="utf-8")

        # N12: Seed both operator systemctl edit override.conf and AetherFlow sandbox drop-in
        dropin_dir = self.root / "etc/systemd/system/af-nodered.service.d"
        dropin_dir.mkdir(parents=True, exist_ok=True)
        override_conf = dropin_dir / "override.conf"
        override_conf.write_text("[Service]\nPrivateDevices=no\nDeviceAllow=/dev/ttyUSB0 rw\n", encoding="utf-8")
        sandbox_conf = dropin_dir / "10-aetherflow-sandbox.conf"
        sandbox_conf.write_text("[Service]\nProtectHome=read-only\n", encoding="utf-8")

        # Retained uninstall (DELETE_DATA=false) keeps operator override.conf, removes sandbox drop-in
        rem = self.run_remove(DELETE_DATA="false")
        self.assertEqual(rem.returncode, 0, rem.stdout + rem.stderr)
        self.assertFalse((self.root / "install/.nodered.lock").exists())
        self.assertTrue((self.root / "install/.nodered.retained").exists())
        self.assertFalse((self.root / "etc/systemd/system/af-nodered.service").exists())
        self.assertTrue(override_conf.is_file(), "Retained uninstall must preserve operator override.conf")
        self.assertFalse(sandbox_conf.exists())
        self.assertFalse((self.root / "opt/nodered").exists())
        self.assertFalse((self.root / "opt/nodered-runtime").exists())
        self.assertTrue((self.root / "etc/nodered/node-runtime-receipt.txt").is_file())
        self.assertEqual((self.root / "var/lib/nodered/flows.json").read_text(encoding="utf-8"), '[{"id":"keep-me"}]\n')
        self.assertEqual(self.managed_settings(), initial)
        self.assertTrue((self.root / "user-nodered").exists())

        # Second remove (no unit present) is idempotent and still keeps override.conf
        rem2 = self.run_remove(DELETE_DATA="false")
        self.assertEqual(rem2.returncode, 0, rem2.stdout + rem2.stderr)
        self.assertTrue(override_conf.is_file())

        # Reinstall after retained uninstall preserves secrets, flows, and override.conf
        reinst = self.run_install()
        self.assertEqual(reinst.returncode, 0, reinst.stdout + reinst.stderr)
        self.assertTrue((self.root / "install/.nodered.lock").is_file())
        self.assertEqual(self.managed_settings(), initial)
        self.assertEqual((self.root / "var/lib/nodered/flows.json").read_text(encoding="utf-8"), '[{"id":"keep-me"}]\n')
        self.assertTrue(override_conf.is_file())

        # Seed leftover stage dir, .af-restore.* dir, nodered recovery dir, eval diag file, and unrelated recovery dir
        leftover_stage = self.root / "opt/.nodered-stage.killed123"
        leftover_stage.mkdir(parents=True, exist_ok=True)
        (leftover_stage / "aetherflow-settings.json").write_text("secret\n", encoding="utf-8")
        leftover_restore = self.root / "opt/.nodered-runtime.af-restore.killed456"
        leftover_restore.mkdir(parents=True, exist_ok=True)
        (leftover_restore / "old").write_text("old\n", encoding="utf-8")
        nr_recovery = self.root / "var/backups/aetherflow-recovery/af-nodered-old123"
        nr_recovery.mkdir(parents=True, exist_ok=True)
        (nr_recovery / "secret").write_text("secret\n", encoding="utf-8")
        other_recovery = self.root / "var/backups/aetherflow-recovery/af-other-keep456"
        other_recovery.mkdir(parents=True, exist_ok=True)
        (other_recovery / "keep").write_text("keep\n", encoding="utf-8")
        eval_diag = self.root / "var/log/aetherflow/nodered-settings-eval.stderr"
        eval_diag.write_text("stale stderr\n", encoding="utf-8")

        # Purge (DELETE_DATA=true) removes data, config, override.conf/dropin dir, user, stage/restore, diag & recovery dirs
        purge = self.run_remove(DELETE_DATA="true")
        self.assertEqual(purge.returncode, 0, purge.stdout + purge.stderr)
        self.assertFalse((self.root / "install/.nodered.lock").exists())
        self.assertFalse(dropin_dir.exists(), "Purge must remove af-nodered.service.d including override.conf")
        self.assertFalse((self.root / "opt/nodered").exists())
        self.assertFalse((self.root / "opt/nodered-runtime").exists())
        self.assertFalse((self.root / "var/lib/nodered").exists())
        self.assertFalse((self.root / "etc/nodered").exists())
        self.assertFalse((self.root / "user-nodered").exists())
        self.assertFalse(leftover_stage.exists())
        self.assertFalse(leftover_restore.exists())
        self.assertFalse(nr_recovery.exists())
        self.assertFalse(eval_diag.exists())
        self.assertTrue(other_recovery.is_dir())
        self.assertEqual((self.root / "var/lib/unrelated.sentinel").read_text(encoding="utf-8"), "do-not-touch\n")

    def test_corrupt_managed_settings_symlinks_and_hardlinks_fail_closed(self):
        self.assertEqual(self.run_install().returncode, 0)
        managed_path = self.root / "etc/nodered/aetherflow-settings.json"
        good_managed = managed_path.read_text(encoding="utf-8")

        # 1. Corrupt aetherflow-settings.json (missing credentialSecret) fails closed with clear error
        managed_path.write_text('{"uiPort": 8525}\n', encoding="utf-8")
        res_corrupt = self.run_install(AF_PACKAGE_ACTION="update")
        self.assertNotEqual(res_corrupt.returncode, 0)
        self.assertIn("aetherflow-settings.json", res_corrupt.stdout + res_corrupt.stderr)
        self.assertEqual(managed_path.read_text(encoding="utf-8"), '{"uiPort": 8525}\n')
        managed_path.write_text(good_managed, encoding="utf-8")

        # 2. Isolated hardlinked aetherflow-settings.json (st_nlink > 1) fails closed
        hardlink = self.root / "etc/nodered/hardlink.json"
        os.link(managed_path, hardlink)
        res_hl = self.run_install(AF_PACKAGE_ACTION="update")
        self.assertNotEqual(res_hl.returncode, 0)
        self.assertIn("single-link", res_hl.stdout + res_hl.stderr)
        hardlink.unlink()

        # 3. Isolated symlinked settings.js fails closed with symlink error
        settings_path = self.root / "etc/nodered/settings.js"
        good_settings = settings_path.read_text(encoding="utf-8")
        settings_path.unlink()
        settings_path.symlink_to(self.root / "tmp/outside.js")
        res_sym = self.run_install(AF_PACKAGE_ACTION="update")
        self.assertNotEqual(res_sym.returncode, 0)
        sym_out = (res_sym.stdout + res_sym.stderr).lower()
        self.assertTrue(
            "symlink" in sym_out or "symbolic link" in sym_out or "eloop" in sym_out,
            res_sym.stdout + res_sym.stderr,
        )
        settings_path.unlink()
        settings_path.write_text(good_settings, encoding="utf-8")

        # 4. Isolated symlinked unit drop-in directory fails closed
        dropin_dir = self.root / "etc/systemd/system/af-nodered.service.d"
        dropin_dir.symlink_to(self.root / "tmp")
        res_dropin = self.run_install(AF_PACKAGE_ACTION="update")
        self.assertNotEqual(res_dropin.returncode, 0)
        dropin_out = (res_dropin.stdout + res_dropin.stderr).lower()
        self.assertTrue(
            "symlink" in dropin_out or "symbolic link" in dropin_out or "eloop" in dropin_out,
            res_dropin.stdout + res_dropin.stderr,
        )
        dropin_dir.unlink()

class NodeRedCatalogLifecycleContract(unittest.TestCase):
    """Shared catalog lifecycle contract (install, update, reinstall, remove, retained reinstall, purge)."""

    def test_catalog_lifecycle_contract(self):
        import test_marketplace_catalog_lifecycle_matrix as matrix

        matrix.CatalogLifecycleMatrix.assert_catalog_package_lifecycle(self, "nodered")

    def verify_active_state(self, *args, **kwargs):
        import test_marketplace_catalog_lifecycle_matrix as matrix

        return matrix.CatalogLifecycleMatrix.verify_active_state(self, *args, **kwargs)

    def verify_version_receipts_removed(self, *args, **kwargs):
        import test_marketplace_catalog_lifecycle_matrix as matrix

        return matrix.CatalogLifecycleMatrix.verify_version_receipts_removed(self, *args, **kwargs)


if __name__ == "__main__":
    unittest.main()
