#!/usr/bin/env python3
"""Isolated mocked lifecycle, security, checksum, auth, rollback, and uninstall tests for OliveTin."""

import base64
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

import yaml

sys.path.insert(0, str(Path(__file__).resolve().parent))
import test_marketplace_catalog_lifecycle_matrix as matrix  # noqa: E402
from installer_test_helpers import replace_paths_once, stage_common_sh_into


ROOT = Path(__file__).resolve().parents[1]
SUBPROCESS_TIMEOUT = 120
ENV_ALLOWLIST = ("PATH", "HOME", "LANG", "LC_ALL", "TMPDIR")

MOCK_HOST_COMMAND = r'''#!/usr/bin/python3
import base64
import hashlib
import json
import os
from pathlib import Path
import secrets
import shutil
import sys

root = Path(os.environ["AF_TEST_ROOT"])
state_file = root / ".mock-state.json"
state = json.loads(state_file.read_text(encoding="utf-8")) if state_file.exists() else {}

command = Path(sys.argv[0]).name
args = sys.argv[1:]

with (root / "commands.jsonl").open("a", encoding="utf-8") as fh:
    fh.write(json.dumps([command, *args]) + "\n")

if command in ("apt-get", "chown"):
    sys.exit(0)

if command == "openssl":
    if len(args) >= 3 and args[0] == "rand" and args[1] == "-hex":
        nbytes = int(args[2])
        print(secrets.token_hex(nbytes))
        sys.exit(0)
    sys.stderr.write(f"Unsupported mock openssl args: {args}\n")
    sys.exit(1)

if command == "md5sum":
    data = sys.stdin.buffer.read() if not args or args == ["-"] else Path(args[0]).read_bytes()
    print(f"{hashlib.md5(data).hexdigest()}  -")
    sys.exit(0)

if command == "install":
    mode = None
    positional = []
    idx = 0
    while idx < len(args):
        tok = args[idx]
        if tok == "--":
            positional.extend(args[idx + 1 :])
            break
        if tok == "-m" and idx + 1 < len(args):
            mode = int(args[idx + 1], 8)
            idx += 2
            continue
        if tok.startswith("-"):
            idx += 1
            continue
        positional.append(tok)
        idx += 1
    if len(positional) != 2:
        sys.stderr.write(f"Unsupported mock install args: {args}\n")
        sys.exit(1)
    src, dst = Path(positional[0]), Path(positional[1])
    dst.parent.mkdir(parents=True, exist_ok=True)
    shutil.copyfile(src, dst)
    if mode is not None:
        os.chmod(dst, mode)
    sys.exit(0)

if command == "argon2":
    # Mock reference phc-winner-argon2 CLI: reads password from stdin, salt is args[0].
    if not args or "-id" not in args or "-e" not in args:
        sys.stderr.write("argon2 mock requires salt, -id, and -e\n")
        sys.exit(1)
    salt = args[0]
    if len(salt.encode("utf-8")) < 8:
        sys.stderr.write("Error: Salt is too short\n")
        sys.exit(1)
    pw_bytes = sys.stdin.buffer.read()
    if len(pw_bytes) < 1:
        sys.stderr.write("Error: no password read\n")
        sys.exit(1)
    if len(pw_bytes) >= 128:
        sys.stderr.write("Error: Provided password longer than supported in command line utility\n")
        sys.exit(1)

    def get_int_flag(flag, default):
        if flag in args:
            pos = args.index(flag)
            if pos + 1 < len(args):
                return int(args[pos + 1])
        return default

    t_cost = get_int_flag("-t", 3)
    m_exp = get_int_flag("-m", 12)
    p_cost = get_int_flag("-p", 1)
    out_len = get_int_flag("-l", 32)
    m_kib = 1 << m_exp

    with (root / "argon2-calls.jsonl").open("a", encoding="utf-8") as fh:
        fh.write(
            json.dumps(
                {
                    "salt_len": len(salt),
                    "stdin_len": len(pw_bytes),
                    "t": t_cost,
                    "m": m_kib,
                    "p": p_cost,
                    "l": out_len,
                    "argv": args,
                }
            )
            + "\n"
        )
    salt_b64 = base64.b64encode(salt.encode("utf-8")).decode("ascii").rstrip("=")
    digest_bytes = hashlib.sha256(
        f"{m_kib}:{t_cost}:{p_cost}:{out_len}:{salt}:".encode("utf-8") + pw_bytes
    ).digest()[:out_len]
    hash_b64 = base64.b64encode(digest_bytes).decode("ascii")
    if os.environ.get("AF_TEST_ARGON2_PAD_HASH") != "1":
        hash_b64 = hash_b64.rstrip("=")
    else:
        hash_b64 = hash_b64.rstrip("=") + "="
    print(f"$argon2id$v=19$m={m_kib},t={t_cost},p={p_cost}${salt_b64}${hash_b64}")
    sys.exit(0)

if command == "dpkg":
    if "--print-architecture" in args:
        print(os.environ.get("AF_TEST_ARCH", "amd64"))
        sys.exit(0)
    if "--compare-versions" in args:
        idx = args.index("--compare-versions")
        sys.path.insert(0, str(Path(os.environ["AF_REPO_ROOT"]) / "tests"))
        from installer_test_helpers import dpkg_compare_versions_exit_code
        sys.exit(dpkg_compare_versions_exit_code(args[idx:]))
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
    if db == "passwd":
        if len(args) == 1:
            for uname, rec in sorted(users.items()):
                print(f"{uname}:x:{rec['uid']}:{rec['gid']}::/var/lib/{uname}:/usr/sbin/nologin")
            sys.exit(0)
        name = args[1]
        if name in users:
            rec = users[name]
            print(f"{name}:x:{rec['uid']}:{rec['gid']}::/var/lib/{name}:/usr/sbin/nologin")
            sys.exit(0)
        sys.exit(2)
    if db == "group":
        if len(args) == 1:
            for gname, rec in sorted(groups.items()):
                members = ",".join(rec.get("members", []))
                print(f"{gname}:x:{rec['gid']}:{members}")
            sys.exit(0)
        name = args[1]
        if name in groups:
            rec = groups[name]
            members = ",".join(rec.get("members", []))
            print(f"{name}:x:{rec['gid']}:{members}")
            sys.exit(0)
        sys.exit(2)
    sys.exit(2)

if command == "userdel":
    user = args[-1]
    removed = users.pop(user, None)
    # Model Debian/Ubuntu USERGROUPS_ENAB yes: userdel also deletes a same-named primary group
    # when it has no members and no other user uses it as primary group.
    if removed is not None and user in groups and groups[user].get("gid") == removed.get("gid"):
        if not groups[user].get("members") and not any(u.get("gid") == removed.get("gid") for u in users.values()):
            groups.pop(user, None)
    save_accounts()
    sys.exit(0)

if command == "groupadd":
    grp = args[-1]
    gid = int(args[args.index("-g") + 1]) if "-g" in args else 999
    groups[grp] = {"gid": gid, "members": []}
    save_accounts()
    sys.exit(0)

if command == "groupdel":
    groups.pop(args[-1], None)
    save_accounts()
    sys.exit(0)

if command == "systemctl":
    running_file = root / ".mock-running.json"
    enabled_file = root / ".mock-enabled.json"
    running = set(json.loads(running_file.read_text(encoding="utf-8"))) if running_file.exists() else set()
    enabled = set(json.loads(enabled_file.read_text(encoding="utf-8"))) if enabled_file.exists() else set()

    def norm_unit(raw):
        return raw if raw.endswith((".service", ".timer", ".socket")) else raw + ".service"

    def save_units():
        running_file.write_text(json.dumps(sorted(running)), encoding="utf-8")
        enabled_file.write_text(json.dumps(sorted(enabled)), encoding="utf-8")

    sub = args[0] if args else ""
    unit_arg = next((a for a in reversed(args[1:]) if not a.startswith("-")), "")
    unit = norm_unit(unit_arg) if unit_arg else ""

    if sub in ("daemon-reload", "reset-failed"):
        sys.exit(0)
    if sub == "enable":
        enabled.add(unit)
        if "--now" in args:
            running.add(unit)
        save_units()
        sys.exit(0)
    if sub == "disable":
        enabled.discard(unit)
        save_units()
        sys.exit(0)
    if sub == "start":
        running.add(unit)
        save_units()
        sys.exit(0)
    if sub == "restart":
        if os.environ.get("AF_TEST_FAIL_RESTART") == "1":
            sys.exit(1)
        running.add(unit)
        save_units()
        sys.exit(0)
    if sub == "stop":
        running.discard(unit)
        save_units()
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
        active = unit in running
        en = unit in enabled
        unit_file = root / "etc/systemd/system" / unit
        load_state = "loaded" if unit_file.exists() else "not-found"
        print(f"LoadState={load_state}")
        print(f"ActiveState={'active' if active else 'inactive'}")
        print(f"MainPID={4321 if active else 0}")
        print(f"UnitFileState={'enabled' if en else 'disabled'}")
        sys.exit(0)
    sys.exit(0)

if command == "curl":
    url = next((a for a in args if a.startswith(("http://", "https://"))), "")
    out_file = None
    write_out = None
    for idx, tok in enumerate(args):
        if tok == "-o" and idx + 1 < len(args):
            out_file = args[idx + 1]
        elif tok == "-w" and idx + 1 < len(args):
            write_out = args[idx + 1]

    # Readiness health probes
    if url.endswith("/readyz"):
        with (root / "health-probes.log").open("a", encoding="utf-8") as fh:
            fh.write(url + "\n")
        if os.environ.get("AF_TEST_FAIL_HEALTH") == "1":
            sys.exit(7)
        body = "OK. Single HTTP Frontend is ready.\n"
        if out_file and out_file != "/dev/null":
            Path(out_file).write_text(body, encoding="utf-8")
        elif out_file != "/dev/null":
            sys.stdout.write(body)
        sys.exit(0)

    version = state.get("version", "3000.24.1")

    # GitHub latest redirect discovery (OliveTin tags have no "v" prefix)
    if url == "https://github.com/OliveTin/OliveTin/releases/latest":
        if write_out == "%{url_effective}":
            sys.stdout.write(f"https://github.com/OliveTin/OliveTin/releases/tag/{version}")
        sys.exit(0)

    # GitHub API release metadata
    if url.startswith("https://api.github.com/repos/OliveTin/OliveTin/releases/"):
        mode = state.get("checksum_mode", "checksums_txt")
        req_ver = version
        if "/releases/tags/" in url:
            req_ver = url.rsplit("/releases/tags/", 1)[-1]
        asset_name = state.get("asset_name", "OliveTin-linux-amd64.tar.gz")
        tar_path = root / "releases" / req_ver / asset_name
        digest = hashlib.sha256(tar_path.read_bytes()).hexdigest() if tar_path.exists() else ""
        asset = {
            "name": asset_name,
            "browser_download_url": f"https://github.com/OliveTin/OliveTin/releases/download/{req_ver}/{asset_name}",
        }
        if mode == "api_digest":
            asset["digest"] = f"sha256:{digest}"
        elif mode == "api_digest_mismatch":
            asset["digest"] = "sha256:" + ("f" * 64)
        payload = json.dumps({"tag_name": req_ver, "assets": [asset]})
        if out_file and out_file != "/dev/null":
            Path(out_file).write_text(payload, encoding="utf-8")
        else:
            sys.stdout.write(payload)
        sys.exit(0)

    # Release tarball download
    if url.endswith(".tar.gz"):
        parts = url.split("/")
        rel_ver = parts[-2]
        asset_name = parts[-1]
        src = root / "releases" / rel_ver / asset_name
        if not src.exists():
            sys.exit(22)
        if out_file:
            out_path = Path(out_file)
            with (root / "download-targets.jsonl").open("a", encoding="utf-8") as fh:
                fh.write(
                    json.dumps(
                        {
                            "path": str(out_path),
                            "parent": str(out_path.parent),
                            "parent_mode": oct(out_path.parent.stat().st_mode & 0o777),
                        }
                    )
                    + "\n"
                )
            shutil.copyfile(src, out_file)
        else:
            sys.stdout.buffer.write(src.read_bytes())
        sys.exit(0)

    # checksums.txt download
    if url.endswith("/checksums.txt"):
        mode = state.get("checksum_mode", "checksums_txt")
        if mode in ("missing", "api_digest", "api_digest_mismatch"):
            sys.exit(22)
        parts = url.split("/")
        rel_ver = parts[-2]
        asset_name = state.get("asset_name", "OliveTin-linux-amd64.tar.gz")
        tar_path = root / "releases" / rel_ver / asset_name
        if not tar_path.exists():
            sys.exit(22)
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
class OliveTinInstallerTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory(prefix="af-olivetin-test-", dir="/var/tmp")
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

        pkg_dir = self.root / "opt/AetherFlow/packages"
        stage_common_sh_into(pkg_dir, root=ROOT)
        path_map = [
            ("/etc/systemd/system", str(self.root / "etc/systemd/system")),
            ("/etc/Swizzin", str(self.root / "etc/Swizzin")),
            ("/etc/olivetin", str(self.root / "etc/olivetin")),
            ("/var/backups", str(self.root / "var/backups")),
            ("/var/log/aetherflow", str(self.root / "var/log/aetherflow")),
            ("/var/lib/aetherflow", str(self.root / "var/lib/aetherflow")),
            ("/var/lib/olivetin", str(self.root / "var/lib/olivetin")),
            ("/opt/olivetin", str(self.root / "opt/olivetin")),
            ("/home/", str(self.root / "home") + "/"),
            ("/install", str(self.root / "install")),
        ]
        for sh_file in [pkg_dir / "common.sh", *(pkg_dir / "lib").glob("*.sh")]:
            rebased = replace_paths_once(sh_file.read_text(encoding="utf-8"), path_map)
            sh_file.write_text(rebased, encoding="utf-8")

        common_path = pkg_dir / "common.sh"
        common_text = common_path.read_text(encoding="utf-8")
        common_text = common_text.replace(
            'export PATH="/usr/local/nodejs/bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin:${PATH:-}"',
            f'export PATH="{self.root / "mock-bin"}:/usr/bin:/bin"',
        )
        common_text += f'\nexport PATH="{self.root / "mock-bin"}:$PATH"\nrequire_root() {{ :; }}\n'
        common_path.write_text(common_text, encoding="utf-8")

        for name in (
            "argon2",
            "chown",
            "curl",
            "dpkg",
            "getent",
            "groupadd",
            "groupdel",
            "id",
            "install",
            "md5sum",
            "openssl",
            "systemctl",
            "useradd",
            "userdel",
        ):
            shim = self.root / "mock-bin" / name
            shim.write_text(MOCK_HOST_COMMAND, encoding="utf-8")
            shim.chmod(0o755)

        # Hot /bin/sh shims (fast, zero python startup overhead)
        for name, body in (
            ("apt-get", "#!/bin/sh\nprintf '%s\\n' \"$*\" >> \"$AF_TEST_ROOT/apt-get.log\"\nexit 0\n"),
            ("sleep", "#!/bin/sh\nexit 0\n"),
            ("mountpoint", "#!/bin/sh\nexit 1\n"),
        ):
            shim = self.root / "mock-bin" / name
            shim.write_text(body, encoding="utf-8")
            shim.chmod(0o755)

        self.app_dir = self.root / "opt/olivetin"
        self.webui_dir = self.app_dir / "webui"
        self.data_dir = self.root / "var/lib/olivetin"
        self.sessions_target = self.data_dir / "sessions.yaml"
        self.config_dir = self.root / "etc/olivetin"
        self.config_file = self.config_dir / "config.yaml"
        self.sessions_link = self.config_dir / "sessions.yaml"
        self.custom_webui_dir = self.config_dir / "custom-webui"
        self.custom_themes_dir = self.custom_webui_dir / "themes"
        self.account_marker = self.config_dir / ".af-account-created"
        self.unit_file = self.root / "etc/systemd/system/af-olivetin.service"
        self.lock_file = self.root / "install/.olivetin.lock"
        self.retained_file = self.root / "install/.olivetin.retained"

        self.prepare_release("3000.24.1")

    def prepare_release(self, version, arch="linux-amd64", checksum_mode="checksums_txt", include_webui=True, include_binary=True):
        archive_root = f"OliveTin-{arch}"
        asset_name = f"{archive_root}.tar.gz"
        rel_dir = self.root / "releases" / version
        rel_dir.mkdir(parents=True, exist_ok=True)
        tar_path = rel_dir / asset_name
        binary_payload = f"#!/bin/sh\necho OliveTin {version}\n".encode("utf-8")
        entries = [
            (f"{archive_root}/LICENSE", b"AGPL-3.0\n", 0o644),
            (f"{archive_root}/README.md", b"# OliveTin\n", 0o644),
            (f"{archive_root}/Dockerfile", b"FROM scratch\n", 0o644),
            (f"{archive_root}/config.yaml", b"# upstream sample\n", 0o644),
            (f"{archive_root}/examples/backupScript.sh", b"#!/bin/sh\necho sample\n", 0o755),
            (f"{archive_root}/var/sample.txt", b"extra\n", 0o644),
        ]
        if include_binary:
            entries.insert(0, (f"{archive_root}/OliveTin", binary_payload, 0o755))
        if include_webui:
            entries.extend(
                [
                    (f"{archive_root}/webui/index.html", f"<!doctype html><title>OliveTin {version}</title>\n".encode("utf-8"), 0o644),
                    (f"{archive_root}/webui/assets/app.js", f"// webui {version}\n".encode("utf-8"), 0o644),
                ]
            )
        with tarfile.open(tar_path, "w:gz") as tf:
            for fname, payload, mode in entries:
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
        src_path = ROOT / f"packages/package/{kind}/{kind}package-olivetin"
        path_map = [
            ("/opt/AetherFlow/current/packages/common.sh", str(self.root / "opt/AetherFlow/packages/common.sh")),
            ("/opt/AetherFlow/packages/common.sh", str(self.root / "opt/AetherFlow/packages/common.sh")),
            ("/opt/olivetin", str(self.root / "opt/olivetin")),
            ("/var/lib/olivetin", str(self.root / "var/lib/olivetin")),
            ("/etc/olivetin", str(self.root / "etc/olivetin")),
            ("/var/log/aetherflow", str(self.root / "var/log/aetherflow")),
            ("/var/tmp", str(self.root / "var/tmp")),
            ("/etc/systemd/system", str(self.root / "etc/systemd/system")),
            ("/install", str(self.root / "install")),
        ]
        rebased = replace_paths_once(src_path.read_text(encoding="utf-8"), path_map)
        script_path = self.root / f"{kind}package-olivetin"
        script_path.write_text(rebased, encoding="utf-8")
        script_path.chmod(0o755)

        # Hermetic allowlisted base environment (never **os.environ).
        env = {k: os.environ[k] for k in ENV_ALLOWLIST if k in os.environ}
        base_path = env.get("PATH", "/usr/bin:/bin")
        env.update(
            {
                "PATH": f"{self.root / 'mock-bin'}:{base_path}",
                "AF_TEST_ROOT": str(self.root),
                "AF_REPO_ROOT": str(ROOT),
                "AF_JOB_SCRATCH_ROOT": str(self.root / "var/tmp"),
                "AF_CERTBOT_SYNC_BIN": str(self.root / "nonexistent-certbot-sync"),
                "AF_OLIVETIN_READINESS_ATTEMPTS": "2",
                "AETHERFLOW_SKIP_ENV_FILES": "1",
                "AETHERFLOW_MASTER_CREDS_FILE": str(self.root / "var/lib/aetherflow/.master.creds"),
                "LOCK_DIR": str(self.root / "install"),
                "LOGFILE": str(self.root / f"var/log/aetherflow/{kind}-olivetin.log"),
                "MASTER_USER": "admin",
                "MASTER_PASS": "SuperSecretOlive123",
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

    def argon2_calls(self):
        log_path = self.root / "argon2-calls.jsonl"
        if not log_path.exists():
            return []
        return [json.loads(line) for line in log_path.read_text(encoding="utf-8").splitlines() if line.strip()]

    def install_log(self):
        log_path = self.root / "var/log/aetherflow/install-olivetin.log"
        return log_path.read_text(encoding="utf-8") if log_path.exists() else ""

    def seed_accounts(self, users=None, groups=None):
        if users is not None:
            (self.root / ".mock-users.json").write_text(json.dumps(users, sort_keys=True), encoding="utf-8")
        if groups is not None:
            (self.root / ".mock-groups.json").write_text(json.dumps(groups, sort_keys=True), encoding="utf-8")

    def read_accounts(self):
        uf = self.root / ".mock-users.json"
        gf = self.root / ".mock-groups.json"
        return (
            json.loads(uf.read_text(encoding="utf-8")) if uf.exists() else {},
            json.loads(gf.read_text(encoding="utf-8")) if gf.exists() else {},
        )

    def assert_no_command_not_found(self, result):
        for label, text in (("stderr", result.stderr), ("stdout", result.stdout), ("log", self.install_log())):
            self.assertNotIn("command not found", text.lower(), f"Unexpected command not found in {label}: {text}")

    def test_fresh_install_default_port_checksum_config_auth_and_unit(self):
        result = self.run_script("install")
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assert_no_command_not_found(result)

        # Progress milestones and lock
        self.assertIn("[PROGRESS:10]", result.stdout)
        self.assertIn("[PROGRESS:55]", result.stdout)
        self.assertIn("[PROGRESS:90]", result.stdout)
        self.assertIn("[PROGRESS:100]", result.stdout)
        self.assertTrue(self.lock_file.exists())

        # Binary, webui, LICENSE, and version receipt; extra tarball files pruned
        binary = self.app_dir / "OliveTin"
        self.assertTrue(binary.is_file())
        self.assertEqual(binary.stat().st_mode & 0o777, 0o755)
        self.assertTrue((self.webui_dir / "index.html").is_file())
        self.assertIn("3000.24.1", (self.webui_dir / "index.html").read_text(encoding="utf-8"))
        self.assertTrue((self.app_dir / "LICENSE").is_file())
        self.assertEqual((self.app_dir / ".af-version").read_text(encoding="utf-8").strip(), "3000.24.1")
        for pruned in ("README.md", "Dockerfile", "config.yaml", "examples", "var"):
            self.assertFalse((self.app_dir / pruned).exists(), f"Expected {pruned} to be pruned from install tree")

        # Directory, config, custom-webui/themes, sessions symlink, and account provenance permissions
        self.assertEqual(self.config_dir.stat().st_mode & 0o777, 0o750)
        self.assertEqual(self.config_file.stat().st_mode & 0o777, 0o640)
        self.assertEqual(self.data_dir.stat().st_mode & 0o777, 0o750)
        self.assertTrue((self.data_dir / "logs/results").is_dir())
        self.assertTrue((self.data_dir / "logs/output").is_dir())
        self.assertTrue(self.custom_webui_dir.is_dir() and not self.custom_webui_dir.is_symlink())
        self.assertTrue(self.custom_themes_dir.is_dir() and not self.custom_themes_dir.is_symlink())
        self.assertEqual(self.custom_themes_dir.stat().st_mode & 0o777, 0o750)

        # sessions.yaml symlink -> /var/lib/olivetin/sessions.yaml (0600 regular file)
        self.assertTrue(self.sessions_link.is_symlink())
        self.assertEqual(os.readlink(self.sessions_link), str(self.sessions_target))
        self.assertTrue(self.sessions_target.is_file() and not self.sessions_target.is_symlink())
        self.assertEqual(self.sessions_target.stat().st_mode & 0o777, 0o600)

        # Account provenance marker records group_created, uid, and gid
        self.assertTrue(self.account_marker.is_file() and not self.account_marker.is_symlink())
        self.assertEqual(self.account_marker.stat().st_mode & 0o777, 0o600)
        marker_text = self.account_marker.read_text(encoding="utf-8")
        self.assertIn("account=olivetin", marker_text)
        self.assertIn("created_by=aetherflow", marker_text)
        self.assertIn("group_created=1", marker_text)
        self.assertIn("uid=999", marker_text)
        self.assertIn("gid=999", marker_text)

        # python3-yaml is installed as a hard dependency
        apt_log = (self.root / "apt-get.log").read_text(encoding="utf-8")
        self.assertIn("python3-yaml", apt_log)

        # Every non-recursive chown uses -h, and no recursive chown runs inside service-writable /var/lib/olivetin
        cmds = self.commands()
        chown_cmds = [c for c in cmds if c[0] == "chown"]
        self.assertTrue(chown_cmds)
        for cmd in chown_cmds:
            self.assertTrue(any(arg.startswith("-h") for arg in cmd[1:]), f"Expected -h flag on chown: {cmd}")
            self.assertNotIn(str(self.data_dir), cmd, f"Must not run chown on service-writable data dir: {cmd}")
        self.assertIn(
            [
                "chown",
                "-h",
                "root:olivetin",
                str(self.config_dir),
                str(self.custom_webui_dir),
                str(self.custom_themes_dir),
                str(self.config_file),
            ],
            cmds,
        )

        # Unprivileged user creation with no supplementary groups
        useradd_cmds = [c for c in cmds if c[0] == "useradd"]
        self.assertEqual(len(useradd_cmds), 1)
        self.assertIn("--system", useradd_cmds[0])
        self.assertIn("--user-group", useradd_cmds[0])
        self.assertNotIn("-G", useradd_cmds[0])
        self.assertNotIn("--groups", useradd_cmds[0])
        self.assertEqual(useradd_cmds[0][-1], "olivetin")

        # Conservative config.yaml content: comments intact (not shell-expanded!) and valid YAML
        cfg = self.config_file.read_text(encoding="utf-8")
        self.assertIn('`exec: ["command", "arg1"]` over `shell:`', cfg)
        self.assertIn("`choices:`", cfg)
        self.assertIn("`olivetin`", cfg)

        parsed = yaml.safe_load(cfg)
        self.assertEqual(parsed["listenAddressSingleHTTPFrontend"], "127.0.0.1:8463")
        self.assertEqual(parsed["webUIDir"], str(self.webui_dir))
        self.assertFalse(parsed["checkForUpdates"])
        self.assertFalse(parsed["showNewVersions"])
        self.assertFalse(parsed["enableCustomJs"])
        self.assertFalse(parsed["prometheus"]["enabled"])
        self.assertTrue(parsed["authRequireGuestsToLogin"])
        self.assertTrue(parsed["authLocalUsers"]["enabled"])
        self.assertEqual(parsed["authLocalUsers"]["users"][0]["username"], "admin")
        self.assertEqual(parsed["authLocalUsers"]["users"][0]["usergroup"], "admins")
        pw_hash = parsed["authLocalUsers"]["users"][0]["password"]
        self.assertTrue(pw_hash.startswith("$argon2id$v=19$m=65536,t=4,p=2$"))
        phc_parts = pw_hash.split("$")
        self.assertEqual(len(phc_parts), 6)
        self.assertNotIn("=", phc_parts[4])
        self.assertNotIn("=", phc_parts[5])
        self.assertEqual(len(parsed["actions"]), 2)
        for action in parsed["actions"]:
            self.assertIn("exec", action)
            self.assertNotIn("shell", action)
            self.assertNotIn("arguments", action)

        # Plaintext password never appears in config, logs, stdout/stderr, unit, or process argv
        cmd_dump = (self.root / "commands.jsonl").read_text(encoding="utf-8")
        unit = self.unit_file.read_text(encoding="utf-8")
        for surface in (cfg, result.stdout + result.stderr, self.install_log(), unit, cmd_dump):
            self.assertNotIn("SuperSecretOlive123", surface)

        # Verify argon2 received the password on stdin (not argv) with realistic params
        a_calls = self.argon2_calls()
        self.assertEqual(len(a_calls), 1)
        self.assertEqual(a_calls[0]["stdin_len"], len("SuperSecretOlive123"))
        self.assertEqual(a_calls[0]["m"], 65536)
        self.assertEqual(a_calls[0]["t"], 4)
        self.assertEqual(a_calls[0]["p"], 2)
        self.assertEqual(a_calls[0]["l"], 32)
        self.assertNotIn("SuperSecretOlive123", " ".join(a_calls[0]["argv"]))

        # Complete systemd unit hardening assertions
        self.assertEqual(self.unit_file.stat().st_mode & 0o777, 0o644)
        for expected_line in (
            "User=olivetin",
            "Group=olivetin",
            f"WorkingDirectory={self.data_dir}",
            f"ExecStart={binary} -configdir {self.config_dir}",
            "UMask=0077",
            "NoNewPrivileges=yes",
            "ProtectSystem=strict",
            "ProtectHome=true",
            "ProtectProc=invisible",
            "PrivateTmp=yes",
            "PrivateDevices=yes",
            "ProtectKernelTunables=yes",
            "ProtectKernelModules=yes",
            "ProtectKernelLogs=yes",
            "ProtectControlGroups=yes",
            "ProtectClock=yes",
            "ProtectHostname=yes",
            "RestrictNamespaces=yes",
            "RestrictRealtime=yes",
            "RestrictSUIDSGID=yes",
            "LockPersonality=yes",
            "SystemCallArchitectures=native",
            "RestrictAddressFamilies=AF_UNIX AF_INET AF_INET6",
            "CapabilityBoundingSet=",
            "AmbientCapabilities=",
            "MemoryMax=1G",
            "TasksMax=128",
            f"ReadOnlyPaths={self.config_dir}",
            f"ReadWritePaths={self.data_dir}",
        ):
            self.assertIn(expected_line, unit)
        self.assertNotIn("ProcSubset=pid", unit)
        self.assertNotIn(f"ReadWritePaths={self.config_dir}", unit)

        # Readiness probed /readyz on 127.0.0.1:8463
        probes = (self.root / "health-probes.log").read_text(encoding="utf-8")
        self.assertIn("http://127.0.0.1:8463/readyz", probes)

    def test_fresh_install_custom_port_bind_address_and_af_config_pass(self):
        result = self.run_script(
            "install",
            AF_APP_PORT="18463",
            AF_BIND_ADDRESS="127.0.0.2",
            AF_CONFIG_USER="opsadmin",
            AF_CONFIG_PASS="ExplicitOlivePass99",
        )
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assert_no_command_not_found(result)
        parsed = yaml.safe_load(self.config_file.read_text(encoding="utf-8"))
        self.assertEqual(parsed["listenAddressSingleHTTPFrontend"], "127.0.0.2:18463")
        self.assertEqual(parsed["authLocalUsers"]["users"][0]["username"], "opsadmin")
        self.assertNotIn("ExplicitOlivePass99", self.config_file.read_text(encoding="utf-8"))
        self.assertEqual(self.argon2_calls()[0]["stdin_len"], len("ExplicitOlivePass99"))
        probes = (self.root / "health-probes.log").read_text(encoding="utf-8")
        self.assertIn("http://127.0.0.2:18463/readyz", probes)

    def test_fresh_install_ipv6_bind_unbracketed_and_bracketed(self):
        r1 = self.run_script("install", AF_BIND_ADDRESS="::1", AF_APP_PORT="18470")
        self.assertEqual(r1.returncode, 0, r1.stdout + r1.stderr)
        parsed = yaml.safe_load(self.config_file.read_text(encoding="utf-8"))
        self.assertEqual(parsed["listenAddressSingleHTTPFrontend"], "[::1]:18470")
        probes = (self.root / "health-probes.log").read_text(encoding="utf-8")
        self.assertIn("http://[::1]:18470/readyz", probes)

        # Update with bracketed IPv6 + different port
        r2 = self.run_script("install", AF_PACKAGE_ACTION="update", AF_BIND_ADDRESS="[::1]", AF_APP_PORT="18471")
        self.assertEqual(r2.returncode, 0, r2.stdout + r2.stderr)
        parsed2 = yaml.safe_load(self.config_file.read_text(encoding="utf-8"))
        self.assertEqual(parsed2["listenAddressSingleHTTPFrontend"], "[::1]:18471")
        probes2 = (self.root / "health-probes.log").read_text(encoding="utf-8")
        self.assertIn("http://[::1]:18471/readyz", probes2)

    def test_fresh_install_username_with_quotes_and_backslash(self):
        tricky_user = 'ops"admin\\1'
        result = self.run_script("install", AF_CONFIG_USER=tricky_user)
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assert_no_command_not_found(result)
        parsed = yaml.safe_load(self.config_file.read_text(encoding="utf-8"))
        self.assertEqual(parsed["authLocalUsers"]["users"][0]["username"], tricky_user)

    def test_fresh_install_aetherflow_app_port_and_github_api_digest(self):
        self.prepare_release("3000.24.1", checksum_mode="api_digest")
        result = self.run_script("install", AETHERFLOW_APP_PORT="18464")
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertTrue(self.lock_file.exists())
        parsed = yaml.safe_load(self.config_file.read_text(encoding="utf-8"))
        self.assertEqual(parsed["listenAddressSingleHTTPFrontend"], "127.0.0.1:18464")
        probes = (self.root / "health-probes.log").read_text(encoding="utf-8")
        self.assertIn("http://127.0.0.1:18464/readyz", probes)

    def test_fresh_install_arm64_archive_mapping(self):
        self.prepare_release("3000.24.1", arch="linux-arm64")
        result = self.run_script("install", AF_TEST_ARCH="arm64")
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertTrue(self.lock_file.exists())
        self.assertTrue((self.app_dir / "OliveTin").is_file())
        self.assertTrue((self.webui_dir / "index.html").is_file())

    def test_private_download_work_dir_ignores_shared_var_tmp_checksums(self):
        # Plant a poisoned sibling checksums.txt in shared var/tmp.
        poisoned = self.root / "var/tmp/checksums.txt"
        poisoned.write_text(("0" * 64) + "  OliveTin-linux-amd64.tar.gz\n", encoding="utf-8")
        result = self.run_script("install")
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        targets = [
            json.loads(line)
            for line in (self.root / "download-targets.jsonl").read_text(encoding="utf-8").splitlines()
            if line.strip()
        ]
        self.assertEqual(len(targets), 1)
        self.assertNotEqual(targets[0]["parent"], str(self.root / "var/tmp"))
        self.assertEqual(targets[0]["parent_mode"], "0o700")
        self.assertFalse(Path(targets[0]["parent"]).exists(), "Private work directory must be cleaned up")

    def test_update_without_explicit_port_preserves_operator_config_untouched(self):
        r1 = self.run_script("install")
        self.assertEqual(r1.returncode, 0, r1.stdout + r1.stderr)

        # Operator customizes config.yaml (custom port + custom comment) and creates state
        custom_cfg = (
            self.config_file.read_text(encoding="utf-8")
            .replace("127.0.0.1:8463", "127.0.0.1:18465")
            + "\n# Operator custom comment\n"
        )
        self.config_file.write_text(custom_cfg, encoding="utf-8")
        state_log = self.data_dir / "logs/results/run-1.yaml"
        state_log.write_text("executionTrackingId: run-1\n", encoding="utf-8")

        self.prepare_release("3000.25.0")
        r2 = self.run_script(
            "install",
            AF_PACKAGE_ACTION="update",
            MASTER_PASS="DifferentPassShouldNotRewrite99",
        )
        self.assertEqual(r2.returncode, 0, r2.stdout + r2.stderr)
        self.assert_no_command_not_found(r2)

        # Binary, webui, and version updated; config.yaml untouched byte-for-byte; state preserved
        self.assertEqual((self.app_dir / ".af-version").read_text(encoding="utf-8").strip(), "3000.25.0")
        self.assertIn("3000.25.0", (self.app_dir / "OliveTin").read_text(encoding="utf-8"))
        self.assertIn("3000.25.0", (self.webui_dir / "index.html").read_text(encoding="utf-8"))
        self.assertEqual(self.config_file.read_text(encoding="utf-8"), custom_cfg)
        self.assertEqual(self.config_file.stat().st_mode & 0o777, 0o640)
        self.assertEqual(state_log.read_text(encoding="utf-8"), "executionTrackingId: run-1\n")

        # argon2 only ran on initial fresh install, not on update
        self.assertEqual(len(self.argon2_calls()), 1)

        # Readiness probed the operator's retained port 18465
        probes = (self.root / "health-probes.log").read_text(encoding="utf-8")
        self.assertIn("http://127.0.0.1:18465/readyz", probes)

    def test_update_with_explicit_port_and_bind_updates_listener_only(self):
        r1 = self.run_script("install")
        self.assertEqual(r1.returncode, 0, r1.stdout + r1.stderr)
        orig_parsed = yaml.safe_load(self.config_file.read_text(encoding="utf-8"))
        orig_hash = orig_parsed["authLocalUsers"]["users"][0]["password"]
        custom_cfg = self.config_file.read_text(encoding="utf-8") + "\n# Keep my custom comment\n"
        self.config_file.write_text(custom_cfg, encoding="utf-8")

        self.prepare_release("3000.25.0")
        r2 = self.run_script(
            "install",
            AF_PACKAGE_ACTION="update",
            AF_APP_PORT="19999",
            AF_BIND_ADDRESS="127.0.0.2",
        )
        self.assertEqual(r2.returncode, 0, r2.stdout + r2.stderr)

        new_raw = self.config_file.read_text(encoding="utf-8")
        self.assertIn("# Keep my custom comment", new_raw)
        new_parsed = yaml.safe_load(new_raw)
        self.assertEqual(new_parsed["listenAddressSingleHTTPFrontend"], "127.0.0.2:19999")
        self.assertEqual(new_parsed["authLocalUsers"]["users"][0]["password"], orig_hash)
        self.assertEqual(len(self.argon2_calls()), 1)
        probes = (self.root / "health-probes.log").read_text(encoding="utf-8")
        self.assertIn("http://127.0.0.2:19999/readyz", probes)

    def test_retained_listener_omitted_key_warns_and_rewrites_loopback(self):
        r1 = self.run_script("install")
        self.assertEqual(r1.returncode, 0, r1.stdout + r1.stderr)

        # Strip listenAddressSingleHTTPFrontend from retained config
        stripped = "\n".join(
            line
            for line in self.config_file.read_text(encoding="utf-8").splitlines()
            if not line.startswith("listenAddressSingleHTTPFrontend:")
        ) + "\n"
        self.config_file.write_text(stripped, encoding="utf-8")

        r2 = self.run_script("install", AF_PACKAGE_ACTION="reinstall")
        self.assertEqual(r2.returncode, 0, r2.stdout + r2.stderr)
        combined = r2.stdout + r2.stderr + self.install_log()
        self.assertIn("0.0.0.0:1337", combined)
        parsed = yaml.safe_load(self.config_file.read_text(encoding="utf-8"))
        self.assertEqual(parsed["listenAddressSingleHTTPFrontend"], "127.0.0.1:1337")
        probes = (self.root / "health-probes.log").read_text(encoding="utf-8")
        self.assertIn("http://127.0.0.1:1337/readyz", probes)

    def test_retained_listener_colon_port_and_localhost(self):
        r1 = self.run_script("install")
        self.assertEqual(r1.returncode, 0, r1.stdout + r1.stderr)

        # Case 1: ":18466" retained without explicit AF_BIND_ADDRESS -> warns and rewrites to 127.0.0.1:18466
        cfg1 = self.config_file.read_text(encoding="utf-8").replace('"127.0.0.1:8463"', '":18466"')
        self.config_file.write_text(cfg1, encoding="utf-8")
        r2 = self.run_script("install", AF_PACKAGE_ACTION="reinstall")
        self.assertEqual(r2.returncode, 0, r2.stdout + r2.stderr)
        self.assertIn("Rewriting empty or wildcard listener", r2.stdout + r2.stderr + self.install_log())
        self.assertEqual(yaml.safe_load(self.config_file.read_text(encoding="utf-8"))["listenAddressSingleHTTPFrontend"], "127.0.0.1:18466")
        self.assertIn("http://127.0.0.1:18466/readyz", (self.root / "health-probes.log").read_text(encoding="utf-8"))

        # Case 2: "0.0.0.0:18466" with AF_APP_PORT="18469" (runner behavior) -> warns and rewrites to 127.0.0.1:18469
        cfg_any4 = self.config_file.read_text(encoding="utf-8").replace('"127.0.0.1:18466"', '"0.0.0.0:18466"')
        self.config_file.write_text(cfg_any4, encoding="utf-8")
        r_any4 = self.run_script("install", AF_PACKAGE_ACTION="update", AF_APP_PORT="18469")
        self.assertEqual(r_any4.returncode, 0, r_any4.stdout + r_any4.stderr)
        self.assertIn("Rewriting empty or wildcard listener", r_any4.stdout + r_any4.stderr + self.install_log())
        self.assertEqual(yaml.safe_load(self.config_file.read_text(encoding="utf-8"))["listenAddressSingleHTTPFrontend"], "127.0.0.1:18469")

        # Case 3: "[::]:18469" without explicit AF_BIND_ADDRESS -> warns and rewrites to 127.0.0.1:18469
        cfg_any6 = self.config_file.read_text(encoding="utf-8").replace('"127.0.0.1:18469"', '"[::]:18469"')
        self.config_file.write_text(cfg_any6, encoding="utf-8")
        r_any6 = self.run_script("install", AF_PACKAGE_ACTION="update")
        self.assertEqual(r_any6.returncode, 0, r_any6.stdout + r_any6.stderr)
        self.assertEqual(yaml.safe_load(self.config_file.read_text(encoding="utf-8"))["listenAddressSingleHTTPFrontend"], "127.0.0.1:18469")

        # Case 4: Explicit AF_BIND_ADDRESS="0.0.0.0" is honored when requested
        r_explicit_any = self.run_script("install", AF_PACKAGE_ACTION="update", AF_BIND_ADDRESS="0.0.0.0", AF_APP_PORT="18469")
        self.assertEqual(r_explicit_any.returncode, 0, r_explicit_any.stdout + r_explicit_any.stderr)
        self.assertEqual(yaml.safe_load(self.config_file.read_text(encoding="utf-8"))["listenAddressSingleHTTPFrontend"], "0.0.0.0:18469")

        # Case 5: "*:18469" (broken: Go cannot listen on '*') is treated as a wildcard and repaired
        cfg_star = self.config_file.read_text(encoding="utf-8").replace('"0.0.0.0:18469"', '"*:18469"')
        self.config_file.write_text(cfg_star, encoding="utf-8")
        r_star = self.run_script("install", AF_PACKAGE_ACTION="update")
        self.assertEqual(r_star.returncode, 0, r_star.stdout + r_star.stderr)
        self.assertEqual(yaml.safe_load(self.config_file.read_text(encoding="utf-8"))["listenAddressSingleHTTPFrontend"], "127.0.0.1:18469")

        # Case 5b: other unspecified spellings (IPv4-mapped, ::0) are wildcards too
        for spelling in ("[::ffff:0.0.0.0]:18469", "[::0]:18469", "[0:0:0:0:0:0:0:0]:18469"):
            cfg_mapped = self.config_file.read_text(encoding="utf-8").replace('"127.0.0.1:18469"', f'"{spelling}"')
            self.config_file.write_text(cfg_mapped, encoding="utf-8")
            r_mapped = self.run_script("install", AF_PACKAGE_ACTION="update")
            self.assertEqual(r_mapped.returncode, 0, r_mapped.stdout + r_mapped.stderr)
            self.assertEqual(
                yaml.safe_load(self.config_file.read_text(encoding="utf-8"))["listenAddressSingleHTTPFrontend"],
                "127.0.0.1:18469",
                spelling,
            )

        # Case 6: "localhost:18467" with explicit AF_APP_PORT="18468" -> updates port while keeping localhost
        cfg2 = cfg_star.replace('"*:18469"', '"localhost:18467"')
        self.config_file.write_text(cfg2, encoding="utf-8")
        r3 = self.run_script("install", AF_PACKAGE_ACTION="reinstall", AF_APP_PORT="18468")
        self.assertEqual(r3.returncode, 0, r3.stdout + r3.stderr)
        self.assertEqual(yaml.safe_load(self.config_file.read_text(encoding="utf-8"))["listenAddressSingleHTTPFrontend"], "localhost:18468")
        self.assertIn("http://127.0.0.1:18468/readyz", (self.root / "health-probes.log").read_text(encoding="utf-8"))

    def test_password_rotation_force_flag_keep_existing_secrets_false_and_missing_user(self):
        quoted_user = 'ops"admin'
        r1 = self.run_script("install", AF_CONFIG_USER=quoted_user)
        self.assertEqual(r1.returncode, 0, r1.stdout + r1.stderr)

        # Add a second local user + custom comment to verify YAML-aware rotation only edits target user
        raw = self.config_file.read_text(encoding="utf-8")
        second_user_block = (
            '    - username: "viewer"\n'
            '      usergroup: "viewers"\n'
            "      password: '$argon2id$v=19$m=65536,t=4,p=2$c2Vjb25kc2FsdDEyMzQ$YWJjZGVmZ2hpamtsbW5vcHFyc3R1dnd4eXowMTIzNDU'\n"
        )
        raw = raw.replace("\ndefaultPolicy:", "\n" + second_user_block + "\ndefaultPolicy:")
        raw += "\n# Custom operator comment preserved across rotation\n"
        self.config_file.write_text(raw, encoding="utf-8")
        orig_parsed = yaml.safe_load(raw)
        orig_hash = orig_parsed["authLocalUsers"]["users"][0]["password"]
        viewer_hash = orig_parsed["authLocalUsers"]["users"][1]["password"]

        # 1. Rotation via AF_FORCE_PASSWORD_ROTATION=1
        r2 = self.run_script(
            "install",
            AF_PACKAGE_ACTION="update",
            AF_FORCE_PASSWORD_ROTATION="1",
            AF_CONFIG_USER=quoted_user,
            AF_CONFIG_PASS="RotatedPassOne123",
        )
        self.assertEqual(r2.returncode, 0, r2.stdout + r2.stderr)
        raw2 = self.config_file.read_text(encoding="utf-8")
        self.assertIn("# Custom operator comment preserved across rotation", raw2)
        self.assertNotIn("RotatedPassOne123", raw2)
        parsed2 = yaml.safe_load(raw2)
        rot_hash1 = parsed2["authLocalUsers"]["users"][0]["password"]
        self.assertNotEqual(rot_hash1, orig_hash)
        self.assertEqual(parsed2["authLocalUsers"]["users"][1]["password"], viewer_hash)

        # 2. Inherited AF_PASS on install over kept config (runner sets AF_KEEP_EXISTING_SECRETS=0
        # and strips AF_CONFIG_USER/AF_CONFIG_PASS) must NOT rotate AND must NOT block even though
        # MASTER_USER ("admin") is not in authLocalUsers.users!
        r_ambient = self.run_script(
            "install",
            AF_PACKAGE_ACTION="install",
            AF_KEEP_EXISTING_SECRETS="0",
            MASTER_USER="admin",
            AF_PASS="AmbientRunnerPassShouldNotRotate",
        )
        self.assertEqual(r_ambient.returncode, 0, r_ambient.stdout + r_ambient.stderr)
        parsed_ambient = yaml.safe_load(self.config_file.read_text(encoding="utf-8"))
        self.assertEqual(parsed_ambient["authLocalUsers"]["users"][0]["password"], rot_hash1)
        self.assertEqual(parsed_ambient["authLocalUsers"]["users"][1]["password"], viewer_hash)

        # 3. AF_KEEP_EXISTING_SECRETS=1 with AF_CONFIG_PASS (without force flag) must NOT rotate
        r_keep = self.run_script(
            "install",
            AF_PACKAGE_ACTION="update",
            AF_KEEP_EXISTING_SECRETS="1",
            AF_CONFIG_USER=quoted_user,
            AF_CONFIG_PASS="BlockedByKeepSecrets1",
        )
        self.assertEqual(r_keep.returncode, 0, r_keep.stdout + r_keep.stderr)
        parsed_keep = yaml.safe_load(self.config_file.read_text(encoding="utf-8"))
        self.assertEqual(parsed_keep["authLocalUsers"]["users"][0]["password"], rot_hash1)

        # 4. Rotation via AF_KEEP_EXISTING_SECRETS=0 + explicit AF_CONFIG_PASS
        r3 = self.run_script(
            "install",
            AF_PACKAGE_ACTION="update",
            AF_KEEP_EXISTING_SECRETS="0",
            AF_CONFIG_USER=quoted_user,
            AF_CONFIG_PASS="RotatedPassTwo456",
        )
        self.assertEqual(r3.returncode, 0, r3.stdout + r3.stderr)
        parsed3 = yaml.safe_load(self.config_file.read_text(encoding="utf-8"))
        rot_hash2 = parsed3["authLocalUsers"]["users"][0]["password"]
        self.assertNotEqual(rot_hash2, rot_hash1)
        self.assertEqual(parsed3["authLocalUsers"]["users"][1]["password"], viewer_hash)

        # 5. Missing user fails closed with clear reason
        r4 = self.run_script(
            "install",
            AF_PACKAGE_ACTION="update",
            AF_KEEP_EXISTING_SECRETS="0",
            AF_CONFIG_USER="doesnotexist",
            AF_CONFIG_PASS="RotatedPassThree789",
        )
        self.assertNotEqual(r4.returncode, 0)
        self.assertIn("not found in authLocalUsers.users", r4.stdout + r4.stderr + self.install_log())

    def test_argon2_password_length_limit_and_padded_hash_rejection(self):
        # 128-byte password fails preflight before downloading
        r_long = self.run_script("install", AF_CONFIG_PASS="A" * 128)
        self.assertNotEqual(r_long.returncode, 0)
        self.assertIn("fewer than 128 bytes", r_long.stdout + r_long.stderr + self.install_log())
        self.assertFalse(self.lock_file.exists())
        self.assertEqual(len(self.argon2_calls()), 0)

        # Padded '=' PHC hash rejected by strict regex
        r_pad = self.run_script("install", AF_CONFIG_PASS="ValidPass123", AF_TEST_ARGON2_PAD_HASH="1")
        self.assertNotEqual(r_pad.returncode, 0)
        self.assertIn("unpadded Argon2id PHC", r_pad.stdout + r_pad.stderr + self.install_log())
        self.assertFalse(self.lock_file.exists())

        # 127-byte password succeeds
        r_ok = self.run_script("install", AF_CONFIG_PASS="B" * 127)
        self.assertEqual(r_ok.returncode, 0, r_ok.stdout + r_ok.stderr)
        self.assertTrue(self.lock_file.exists())

    def test_sessions_migration_and_symlink_safety(self):
        # Legacy regular /etc/olivetin/sessions.yaml migrates into /var/lib/olivetin/sessions.yaml
        self.config_dir.mkdir(parents=True, exist_ok=True)
        self.sessions_link.write_text("providers:\n  local:\n    sessions: {}\n", encoding="utf-8")
        r1 = self.run_script("install")
        self.assertEqual(r1.returncode, 0, r1.stdout + r1.stderr)
        self.assertTrue(self.sessions_link.is_symlink())
        self.assertEqual(os.readlink(self.sessions_link), str(self.sessions_target))
        self.assertIn("providers:", self.sessions_target.read_text(encoding="utf-8"))
        self.assertEqual(self.sessions_target.stat().st_mode & 0o777, 0o600)

        # Unexpected symlink target at /etc/olivetin/sessions.yaml fails closed
        self.sessions_link.unlink()
        self.sessions_link.symlink_to("/etc/passwd")
        r2 = self.run_script("install", AF_PACKAGE_ACTION="reinstall")
        self.assertNotEqual(r2.returncode, 0)
        self.assertIn("unexpected symlink", r2.stdout + r2.stderr + self.install_log())

        # Fix sessions link, plant symlink at /var/lib/olivetin/logs -> fails closed
        self.sessions_link.unlink()
        self.sessions_link.symlink_to(self.sessions_target)
        shutil.rmtree(self.data_dir / "logs")
        (self.data_dir / "logs").symlink_to("/tmp")
        r3 = self.run_script("install", AF_PACKAGE_ACTION="reinstall")
        self.assertNotEqual(r3.returncode, 0)
        self.assertIn("Refusing symlink", r3.stdout + r3.stderr + self.install_log())

    def test_preexisting_account_validation_and_provenance(self):
        # 1. Pre-existing account with supplementary group (e.g. docker) -> refused
        self.seed_accounts(
            users={"olivetin": {"uid": 990, "gid": 990, "group": "olivetin", "groups": ["olivetin", "docker"]}},
            groups={"olivetin": {"gid": 990}, "docker": {"gid": 991}},
        )
        r_sup = self.run_script("install")
        self.assertNotEqual(r_sup.returncode, 0)
        self.assertIn("supplementary groups", r_sup.stdout + r_sup.stderr + self.install_log())

        # 2. Pre-existing non-system uid (1000) -> refused
        self.seed_accounts(
            users={"olivetin": {"uid": 1000, "gid": 990, "group": "olivetin", "groups": ["olivetin"]}},
            groups={"olivetin": {"gid": 990}},
        )
        r_uid = self.run_script("install")
        self.assertNotEqual(r_uid.returncode, 0)
        self.assertIn("non-system account", r_uid.stdout + r_uid.stderr + self.install_log())

        # 3. Pre-existing wrong primary group -> refused
        self.seed_accounts(
            users={"olivetin": {"uid": 990, "gid": 991, "group": "users", "groups": ["users"]}},
            groups={"olivetin": {"gid": 990}, "users": {"gid": 991}},
        )
        r_pg = self.run_script("install")
        self.assertNotEqual(r_pg.returncode, 0)
        self.assertIn("primary group", r_pg.stdout + r_pg.stderr + self.install_log())

        # 4. Pre-existing clean system olivetin:olivetin -> adopted without marker; purge retains it
        self.seed_accounts(
            users={"olivetin": {"uid": 990, "gid": 990, "group": "olivetin", "groups": ["olivetin"]}},
            groups={"olivetin": {"gid": 990}},
        )
        r_ok = self.run_script("install")
        self.assertEqual(r_ok.returncode, 0, r_ok.stdout + r_ok.stderr)
        self.assertFalse(self.account_marker.exists(), "Adopted pre-existing account must not write marker")

        r_rm = self.run_script("remove", DELETE_DATA="true")
        self.assertEqual(r_rm.returncode, 0, r_rm.stdout + r_rm.stderr)
        self.assertIn("Retaining account 'olivetin'", r_rm.stdout + r_rm.stderr)
        users_after, groups_after = self.read_accounts()
        self.assertIn("olivetin", users_after)
        self.assertIn("olivetin", groups_after)

    def test_useradd_reuses_existing_system_group(self):
        self.seed_accounts(users={}, groups={"olivetin": {"gid": 988}})
        result = self.run_script("install")
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        useradd_cmds = [c for c in self.commands() if c[0] == "useradd"]
        self.assertEqual(len(useradd_cmds), 1)
        self.assertIn("--gid", useradd_cmds[0])
        self.assertIn("olivetin", useradd_cmds[0])
        self.assertNotIn("--user-group", useradd_cmds[0])
        self.assertTrue(self.account_marker.exists())

    def test_major_version_guard_and_target_version_override(self):
        self.prepare_release("4000.1.0")
        r_blocked = self.run_script("install")
        self.assertNotEqual(r_blocked.returncode, 0)
        self.assertIn("unexpected OliveTin major release tag", r_blocked.stdout + r_blocked.stderr + self.install_log())
        self.assertFalse(self.lock_file.exists())

        r_override = self.run_script("install", AF_TARGET_VERSION="4000.1.0")
        self.assertEqual(r_override.returncode, 0, r_override.stdout + r_override.stderr)
        self.assertEqual((self.app_dir / ".af-version").read_text(encoding="utf-8").strip(), "4000.1.0")

    def test_retained_uninstall_then_reinstall_preserves_config_sessions_and_state(self):
        r1 = self.run_script("install")
        self.assertEqual(r1.returncode, 0, r1.stdout + r1.stderr)
        orig_cfg = self.config_file.read_text(encoding="utf-8")
        self.sessions_target.write_text("providers:\n  local:\n    sessions:\n      sid1:\n        username: admin\n", encoding="utf-8")
        state_log = self.data_dir / "logs/results/retained.yaml"
        state_log.write_text("retained: true\n", encoding="utf-8")

        r_rm = self.run_script("remove", DELETE_DATA="false")
        self.assertEqual(r_rm.returncode, 0, r_rm.stdout + r_rm.stderr)
        self.assertFalse(self.unit_file.exists())
        self.assertFalse(self.app_dir.exists())
        self.assertFalse(self.lock_file.exists())
        self.assertTrue(self.retained_file.exists())
        self.assertTrue(self.data_dir.is_dir())
        self.assertTrue(state_log.is_file())
        self.assertTrue(self.config_file.is_file())
        self.assertFalse(any(cmd[0] == "userdel" for cmd in self.commands()))

        # Reinstall after retained uninstall preserves config, sessions, logs, and account
        r_re = self.run_script("install", AF_PACKAGE_ACTION="reinstall")
        self.assertEqual(r_re.returncode, 0, r_re.stdout + r_re.stderr)
        self.assertTrue(self.lock_file.exists())
        self.assertEqual(self.config_file.read_text(encoding="utf-8"), orig_cfg)
        self.assertIn("sid1:", self.sessions_target.read_text(encoding="utf-8"))
        self.assertTrue(self.sessions_link.is_symlink())
        self.assertEqual(state_log.read_text(encoding="utf-8"), "retained: true\n")

    def test_downgrade_refused_by_default(self):
        self.prepare_release("3000.25.0")
        r1 = self.run_script("install")
        self.assertEqual(r1.returncode, 0, r1.stdout + r1.stderr)

        self.prepare_release("3000.24.1")
        r2 = self.run_script("install", AF_PACKAGE_ACTION="update")
        self.assertNotEqual(r2.returncode, 0)
        self.assertIn("downgrade", (r2.stdout + r2.stderr + self.install_log()).lower())
        self.assertEqual((self.app_dir / ".af-version").read_text(encoding="utf-8").strip(), "3000.25.0")
        self.assertIn("3000.25.0", (self.app_dir / "OliveTin").read_text(encoding="utf-8"))

    def test_checksum_mismatch_fails_closed_with_no_lock(self):
        self.prepare_release("3000.24.1", checksum_mode="mismatch")
        result = self.run_script("install")
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("SHA-256 digest mismatch", result.stdout + result.stderr + self.install_log())
        self.assertFalse(self.lock_file.exists())
        self.assertFalse((self.app_dir / "OliveTin").exists())
        self.assertFalse(self.config_file.exists())
        self.assertFalse(self.unit_file.exists())

    def test_api_digest_mismatch_fails_closed_with_no_lock(self):
        self.prepare_release("3000.24.1", checksum_mode="api_digest_mismatch")
        result = self.run_script("install")
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("SHA-256 digest mismatch", result.stdout + result.stderr + self.install_log())
        self.assertFalse(self.lock_file.exists())
        self.assertFalse((self.app_dir / "OliveTin").exists())
        self.assertFalse(self.config_file.exists())
        self.assertFalse(self.unit_file.exists())

    def test_missing_checksum_fails_closed_with_no_lock(self):
        self.prepare_release("3000.24.1", checksum_mode="missing")
        result = self.run_script("install")
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("Missing required SHA-256", result.stdout + result.stderr + self.install_log())
        self.assertFalse(self.lock_file.exists())
        self.assertFalse((self.app_dir / "OliveTin").exists())
        self.assertFalse(self.config_file.exists())
        self.assertFalse(self.unit_file.exists())

    def test_readiness_failure_rolls_back_fresh_install_and_removes_created_account(self):
        result = self.run_script("install", AF_TEST_FAIL_HEALTH="1")
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("did not become ready", result.stdout + result.stderr)
        self.assertFalse(self.lock_file.exists())
        self.assertFalse(self.app_dir.exists())
        self.assertFalse(self.data_dir.exists())
        self.assertFalse(self.config_dir.exists())
        self.assertFalse(self.unit_file.exists())
        users_after, groups_after = self.read_accounts()
        self.assertNotIn("olivetin", users_after)
        self.assertNotIn("olivetin", groups_after)

    def test_readiness_failure_on_update_rolls_back_binary_webui_version_and_state(self):
        r1 = self.run_script("install", AF_APP_PORT="8463")
        self.assertEqual(r1.returncode, 0, r1.stdout + r1.stderr)
        orig_cfg = self.config_file.read_text(encoding="utf-8")
        state_log = self.data_dir / "logs/results/important.yaml"
        state_log.write_text("keep: true\n", encoding="utf-8")

        self.prepare_release("3000.25.0")
        r2 = self.run_script("install", AF_PACKAGE_ACTION="update", AF_TEST_FAIL_HEALTH="1")
        self.assertNotEqual(r2.returncode, 0)
        self.assertIn("did not become ready", r2.stdout + r2.stderr)

        self.assertEqual((self.app_dir / ".af-version").read_text(encoding="utf-8").strip(), "3000.24.1")
        self.assertIn("3000.24.1", (self.app_dir / "OliveTin").read_text(encoding="utf-8"))
        self.assertIn("3000.24.1", (self.webui_dir / "index.html").read_text(encoding="utf-8"))
        self.assertEqual(self.config_file.read_text(encoding="utf-8"), orig_cfg)
        self.assertEqual(state_log.read_text(encoding="utf-8"), "keep: true\n")
        running = json.loads((self.root / ".mock-running.json").read_text(encoding="utf-8"))
        self.assertIn("af-olivetin.service", running)

    def test_archive_missing_webui_rolls_back_update(self):
        r1 = self.run_script("install")
        self.assertEqual(r1.returncode, 0, r1.stdout + r1.stderr)

        self.prepare_release("3000.25.0", include_webui=False)
        r2 = self.run_script("install", AF_PACKAGE_ACTION="update")
        self.assertNotEqual(r2.returncode, 0)
        self.assertIn("missing webui assets", r2.stdout + r2.stderr + self.install_log())
        self.assertEqual((self.app_dir / ".af-version").read_text(encoding="utf-8").strip(), "3000.24.1")
        self.assertTrue((self.webui_dir / "index.html").is_file())
        running = json.loads((self.root / ".mock-running.json").read_text(encoding="utf-8"))
        self.assertIn("af-olivetin.service", running)

    def test_purge_uninstall_removes_config_data_backups_user_and_single_daemon_reload(self):
        r1 = self.run_script("install")
        self.assertEqual(r1.returncode, 0, r1.stdout + r1.stderr)
        self.prepare_release("3000.25.0")
        r2 = self.run_script("install", AF_PACKAGE_ACTION="update")
        self.assertEqual(r2.returncode, 0, r2.stdout + r2.stderr)

        self.assertTrue(list((self.root / "opt").glob("olivetin.af-backup.*")))
        ot_backup = self.root / "var/backups/aetherflow-olivetin.test"
        other_backup = self.root / "var/backups/aetherflow-olivetinextra.test"
        ot_backup.mkdir(parents=True)
        other_backup.mkdir(parents=True)

        # Clear command log before remove so we verify exact daemon-reload count in remover
        (self.root / "commands.jsonl").unlink(missing_ok=True)
        r3 = self.run_script("remove", DELETE_DATA="true")
        self.assertEqual(r3.returncode, 0, r3.stdout + r3.stderr)
        self.assert_no_command_not_found(r3)
        self.assertFalse(self.unit_file.exists())
        self.assertFalse(self.app_dir.exists())
        self.assertFalse(list((self.root / "opt").glob("olivetin.af-backup.*")))
        self.assertFalse(self.data_dir.exists())
        self.assertFalse(self.config_dir.exists())
        self.assertFalse(ot_backup.exists())
        self.assertTrue(other_backup.exists(), "Unrelated similarly prefixed backup must stay intact")
        self.assertFalse(self.lock_file.exists())
        self.assertFalse(self.retained_file.exists())
        rm_cmds = self.commands()
        self.assertTrue(any(cmd == ["userdel", "olivetin"] for cmd in rm_cmds))
        # The AetherFlow-created group is gone (removed by userdel under USERGROUPS_ENAB, or by groupdel).
        _users_after, groups_after = self.read_accounts()
        self.assertNotIn("olivetin", groups_after)
        self.assertFalse(any(cmd[0] == "groupadd" for cmd in rm_cmds))
        daemon_reloads = [cmd for cmd in rm_cmds if cmd == ["systemctl", "daemon-reload"]]
        self.assertEqual(len(daemon_reloads), 1, f"Expected single daemon-reload in remover, got {daemon_reloads}")

    def test_password_rotation_revokes_rotated_user_sessions_and_clears_corrupt_store(self):
        r1 = self.run_script("install")
        self.assertEqual(r1.returncode, 0, r1.stdout + r1.stderr)

        # Seed persisted sessions for admin (2) and viewer (1) plus another provider
        self.sessions_target.write_text(
            "providers:\n"
            "  local:\n"
            "    sessions:\n"
            "      sid-admin-secret-1:\n"
            "        username: admin\n"
            "        expiry: 1999999999\n"
            "      sid-admin-secret-2:\n"
            "        username: admin\n"
            "        expiry: 1999999999\n"
            "      sid-viewer-keep-1:\n"
            "        username: viewer\n"
            "        expiry: 1999999999\n"
            "  custom:\n"
            "    sessions:\n"
            "      sid-other-1:\n"
            "        username: admin\n"
            "        expiry: 1999999999\n",
            encoding="utf-8",
        )
        self.sessions_target.chmod(0o600)

        r2 = self.run_script(
            "install",
            AF_PACKAGE_ACTION="update",
            AF_FORCE_PASSWORD_ROTATION="1",
            AF_CONFIG_USER="admin",
            AF_CONFIG_PASS="RotatedSessionPass1",
        )
        self.assertEqual(r2.returncode, 0, r2.stdout + r2.stderr)
        combined = r2.stdout + r2.stderr + self.install_log()
        self.assertIn("Revoked 2 persisted local session(s)", combined)
        self.assertNotIn("sid-admin-secret-1", combined)
        self.assertNotIn("sid-admin-secret-2", combined)
        self.assertTrue(self.sessions_target.is_file() and not self.sessions_target.is_symlink())
        self.assertEqual(self.sessions_target.stat().st_mode & 0o777, 0o600)

        parsed_sessions = yaml.safe_load(self.sessions_target.read_text(encoding="utf-8"))
        local_sessions = parsed_sessions["providers"]["local"]["sessions"]
        self.assertNotIn("sid-admin-secret-1", local_sessions)
        self.assertNotIn("sid-admin-secret-2", local_sessions)
        self.assertIn("sid-viewer-keep-1", local_sessions)
        self.assertIn("sid-other-1", parsed_sessions["providers"]["custom"]["sessions"])

        # Corrupt sessions.yaml -> cleared with warning and no leaked session tokens
        self.sessions_target.write_text("providers: [unclosed\n  sid-corrupt-secret: admin\n", encoding="utf-8")
        r3 = self.run_script(
            "install",
            AF_PACKAGE_ACTION="update",
            AF_FORCE_PASSWORD_ROTATION="1",
            AF_CONFIG_USER="admin",
            AF_CONFIG_PASS="RotatedSessionPass2",
        )
        self.assertEqual(r3.returncode, 0, r3.stdout + r3.stderr)
        combined3 = r3.stdout + r3.stderr + self.install_log()
        self.assertIn("Cleared", combined3)
        self.assertNotIn("sid-corrupt-secret", combined3)
        self.assertEqual(yaml.safe_load(self.sessions_target.read_text(encoding="utf-8")), {"providers": {}})
        self.assertEqual(self.sessions_target.stat().st_mode & 0o777, 0o600)

    def test_preexisting_group_exclusivity_rollback_purge_and_uid_gid_guard(self):
        # 1. Pre-existing group with member -> refused
        self.seed_accounts(
            users={"alice": {"uid": 1001, "gid": 1001, "group": "alice", "groups": ["alice", "olivetin"]}},
            groups={"alice": {"gid": 1001}, "olivetin": {"gid": 988, "members": ["alice"]}},
        )
        r_mem = self.run_script("install")
        self.assertNotEqual(r_mem.returncode, 0)
        self.assertIn("already has member 'alice'", r_mem.stdout + r_mem.stderr + self.install_log())

        # 2. Pre-existing group that is another user's primary group -> refused
        self.seed_accounts(
            users={"bob": {"uid": 1002, "gid": 988, "group": "olivetin", "groups": ["olivetin"]}},
            groups={"olivetin": {"gid": 988, "members": []}},
        )
        r_prim = self.run_script("install")
        self.assertNotEqual(r_prim.returncode, 0)
        self.assertIn("primary group of user 'bob'", r_prim.stdout + r_prim.stderr + self.install_log())

        # 3. Clean pre-existing system group: rollback on readiness failure must NOT groupdel it
        self.seed_accounts(users={}, groups={"olivetin": {"gid": 988, "members": []}})
        (self.root / "commands.jsonl").unlink(missing_ok=True)
        r_rb = self.run_script("install", AF_TEST_FAIL_HEALTH="1")
        self.assertNotEqual(r_rb.returncode, 0)
        self.assertIn("did not become ready", r_rb.stdout + r_rb.stderr)
        users_rb, groups_rb = self.read_accounts()
        self.assertNotIn("olivetin", users_rb)
        self.assertIn("olivetin", groups_rb, "Rollback must not delete pre-existing group")
        self.assertEqual(groups_rb["olivetin"]["gid"], 988, "Restored group must keep its original gid")
        self.assertFalse(any(cmd[0] == "groupdel" for cmd in self.commands()))

        # 4. Clean pre-existing system group: install writes group_created=0; purge deletes user only
        r_ok = self.run_script("install")
        self.assertEqual(r_ok.returncode, 0, r_ok.stdout + r_ok.stderr)
        marker_text = self.account_marker.read_text(encoding="utf-8")
        self.assertIn("group_created=0", marker_text)
        self.assertIn("uid=999", marker_text)
        self.assertIn("gid=988", marker_text)

        (self.root / "commands.jsonl").unlink(missing_ok=True)
        r_rm = self.run_script("remove", DELETE_DATA="true")
        self.assertEqual(r_rm.returncode, 0, r_rm.stdout + r_rm.stderr)
        self.assertIn("Retaining group 'olivetin'", r_rm.stdout + r_rm.stderr)
        users_rm, groups_rm = self.read_accounts()
        self.assertNotIn("olivetin", users_rm)
        self.assertIn("olivetin", groups_rm, "Purge must retain pre-existing group")
        self.assertEqual(groups_rm["olivetin"]["gid"], 988, "Restored group must keep its original gid")
        self.assertFalse(any(cmd[0] == "groupdel" for cmd in self.commands()))

        # 5. Remover checks recorded uid/gid before deleting account/group
        self.seed_accounts(users={}, groups={})
        r_fresh = self.run_script("install")
        self.assertEqual(r_fresh.returncode, 0, r_fresh.stdout + r_fresh.stderr)
        # Mutate UID to simulate account replacement -> purge must retain both user and group
        self.seed_accounts(
            users={"olivetin": {"uid": 991, "gid": 999, "group": "olivetin", "groups": ["olivetin"]}},
            groups={"olivetin": {"gid": 999, "members": []}},
        )
        r_uid_mm = self.run_script("remove", DELETE_DATA="true")
        self.assertEqual(r_uid_mm.returncode, 0, r_uid_mm.stdout + r_uid_mm.stderr)
        self.assertIn("does not match recorded uid", r_uid_mm.stdout + r_uid_mm.stderr)
        u_mm, g_mm = self.read_accounts()
        self.assertIn("olivetin", u_mm)
        self.assertIn("olivetin", g_mm)

        # Fresh install again, then mutate GID -> purge deletes user, retains group
        self.seed_accounts(users={}, groups={})
        r_fresh2 = self.run_script("install")
        self.assertEqual(r_fresh2.returncode, 0, r_fresh2.stdout + r_fresh2.stderr)
        self.seed_accounts(
            users={"olivetin": {"uid": 999, "gid": 980, "group": "olivetin", "groups": ["olivetin"]}},
            groups={"olivetin": {"gid": 980, "members": []}},
        )
        r_gid_mm = self.run_script("remove", DELETE_DATA="true")
        self.assertEqual(r_gid_mm.returncode, 0, r_gid_mm.stdout + r_gid_mm.stderr)
        self.assertIn("does not match recorded gid", r_gid_mm.stdout + r_gid_mm.stderr)
        u_gmm, g_gmm = self.read_accounts()
        self.assertNotIn("olivetin", u_gmm)
        self.assertIn("olivetin", g_gmm)

    def test_yaml_leading_doc_marker_directives_validation_and_sanitized_errors(self):
        r1 = self.run_script("install")
        self.assertEqual(r1.returncode, 0, r1.stdout + r1.stderr)

        # 1. Retained config with leading comments, %YAML 1.2 directive, and --- (and omitted listen key)
        body_no_listen = "\n".join(
            line
            for line in self.config_file.read_text(encoding="utf-8").splitlines()
            if not line.startswith("listenAddressSingleHTTPFrontend:")
        )
        prolog_cfg = "# Operator header comment\n%YAML 1.2\n# Comment before doc start\n---\n# Inside doc comment\n" + body_no_listen + "\n"
        self.config_file.write_text(prolog_cfg, encoding="utf-8")

        r2 = self.run_script("install", AF_PACKAGE_ACTION="reinstall", AF_APP_PORT="18480")
        self.assertEqual(r2.returncode, 0, r2.stdout + r2.stderr)
        updated_raw = self.config_file.read_text(encoding="utf-8")
        # Must parse to EXACTLY ONE YAML document, with listen line AFTER ---
        docs = list(yaml.safe_load_all(updated_raw))
        self.assertEqual(len(docs), 1, f"Expected 1 YAML document, got {len(docs)}:\n{updated_raw}")
        self.assertEqual(docs[0]["listenAddressSingleHTTPFrontend"], "127.0.0.1:18480")
        self.assertTrue(docs[0]["authRequireGuestsToLogin"])
        self.assertTrue(docs[0]["authLocalUsers"]["enabled"])
        self.assertEqual(len(docs[0]["actions"]), 2)
        self.assertIn("# Operator header comment", updated_raw)
        self.assertIn("# Inside doc comment", updated_raw)
        self.assertLess(updated_raw.index("---\n"), updated_raw.index("listenAddressSingleHTTPFrontend:"))

        # 2. Multi-document YAML fails closed before restart
        self.config_file.write_text(updated_raw + "\n---\nfoo: bar\n", encoding="utf-8")
        r_multi = self.run_script("install", AF_PACKAGE_ACTION="reinstall")
        self.assertNotEqual(r_multi.returncode, 0)
        self.assertIn("multi-document YAML", r_multi.stdout + r_multi.stderr + self.install_log())

        # 3. authRequireGuestsToLogin: false fails closed before restart
        bad_auth_cfg = updated_raw.replace("authRequireGuestsToLogin: true", "authRequireGuestsToLogin: false")
        self.config_file.write_text(bad_auth_cfg, encoding="utf-8")
        (self.root / "commands.jsonl").unlink(missing_ok=True)
        r_auth = self.run_script("install", AF_PACKAGE_ACTION="reinstall")
        self.assertNotEqual(r_auth.returncode, 0)
        self.assertIn("authRequireGuestsToLogin must be true", r_auth.stdout + r_auth.stderr + self.install_log())
        self.assertNotIn("[PROGRESS:80]", r_auth.stdout)
        # Verify failure happened BEFORE systemctl restart/enable
        restarts = [c for c in self.commands() if c[:2] == ["systemctl", "restart"]]
        self.assertEqual(restarts, [], f"Must fail before restarting service, got: {restarts}")

        # 4. Flow-style authLocalUsers.users falls back to YAML serializer with warning and stays valid single-doc
        orig_doc = yaml.safe_load(updated_raw)
        old_hash = orig_doc["authLocalUsers"]["users"][0]["password"]
        flow_cfg = (
            'listenAddressSingleHTTPFrontend: "127.0.0.1:18480"\n'
            f'webUIDir: "{self.webui_dir}"\n'
            'authRequireGuestsToLogin: true\n'
            'authLocalUsers:\n'
            '  enabled: true\n'
            f'  users: [{{username: "admin", usergroup: "admins", password: \'{old_hash}\'}}]\n'
            'actions: []\n'
        )
        self.config_file.write_text(flow_cfg, encoding="utf-8")
        r_flow = self.run_script(
            "install",
            AF_PACKAGE_ACTION="update",
            AF_FORCE_PASSWORD_ROTATION="1",
            AF_CONFIG_USER="admin",
            AF_CONFIG_PASS="FlowStyleRotatePass99",
        )
        self.assertEqual(r_flow.returncode, 0, r_flow.stdout + r_flow.stderr)
        self.assertIn("YAML serializer", r_flow.stdout + r_flow.stderr + self.install_log())
        flow_docs = list(yaml.safe_load_all(self.config_file.read_text(encoding="utf-8")))
        self.assertEqual(len(flow_docs), 1)
        self.assertNotEqual(flow_docs[0]["authLocalUsers"]["users"][0]["password"], old_hash)

        # 5. Corrupt YAML next to a password hash prints sanitized error (no traceback, no hash leak)
        secret_marker = "$argon2id$v=19$m=65536,t=4,p=2$LEAKTESTMARKER99$HASHVALUE99"
        self.config_file.write_text(
            "listenAddressSingleHTTPFrontend: \"127.0.0.1:18480\"\n"
            f"broken: [unclosed {secret_marker}\n",
            encoding="utf-8",
        )
        r_bad_yaml = self.run_script("install", AF_PACKAGE_ACTION="reinstall")
        self.assertNotEqual(r_bad_yaml.returncode, 0)
        combined_bad = r_bad_yaml.stdout + r_bad_yaml.stderr + self.install_log()
        self.assertIn("Invalid YAML", combined_bad)
        self.assertNotIn("Traceback", combined_bad)
        self.assertNotIn("LEAKTESTMARKER99", combined_bad)
        self.assertNotIn("HASHVALUE99", combined_bad)

    def test_missing_python3_yaml_fails_clearly(self):
        real_python3 = shutil.which("python3")
        self.assertIsNotNone(real_python3)
        wrapper = self.root / "mock-bin" / "python3"
        wrapper.write_text(
            f"#!/bin/sh\n"
            f"case \"$*\" in\n"
            f"    *\"import yaml\"*)\n"
            f"        echo \"ModuleNotFoundError: No module named 'yaml'\" >&2\n"
            f"        exit 1\n"
            f"        ;;\n"
            f"esac\n"
            f"exec {real_python3} \"$@\"\n",
            encoding="utf-8",
        )
        wrapper.chmod(0o755)

        r = self.run_script("install")
        self.assertNotEqual(r.returncode, 0)
        combined = r.stdout + r.stderr + self.install_log()
        self.assertIn("python3-yaml", combined)
        self.assertFalse(self.lock_file.exists())

    def test_marker_verified_supplementary_groups_allowed_on_update_and_stage_failure_no_workdir_leak(self):
        # 1. Fresh install creates account + marker; operator later adds supplementary group 'adm'
        r1 = self.run_script("install")
        self.assertEqual(r1.returncode, 0, r1.stdout + r1.stderr)
        self.seed_accounts(
            users={"olivetin": {"uid": 999, "gid": 999, "group": "olivetin", "groups": ["olivetin", "adm"]}},
            groups={"olivetin": {"gid": 999, "members": []}, "adm": {"gid": 4, "members": ["olivetin"]}},
        )
        self.prepare_release("3000.25.0")
        r2 = self.run_script("install", AF_PACKAGE_ACTION="update")
        self.assertEqual(r2.returncode, 0, r2.stdout + r2.stderr)
        self.assertIn("operator-added supplementary groups", r2.stdout + r2.stderr + self.install_log())

        # 2. Archive missing executable causes stage_app_archive to fail AFTER installing its EXIT trap -> no workdir/archive leak
        self.prepare_release("3000.26.0", include_binary=False)
        r3 = self.run_script("install", AF_PACKAGE_ACTION="update")
        self.assertNotEqual(r3.returncode, 0)
        self.assertIn("does not contain the expected executable", r3.stdout + r3.stderr + self.install_log())
        leaked = list((self.root / "var/tmp").glob("olivetin-*"))
        self.assertEqual(leaked, [], f"Expected no leaked scratch workdir/archive, found: {leaked}")

    def test_default_logfile_and_scratch_paths_are_rewritable_without_env_overrides(self):
        # Default paths must be assigned to plain variables before parameter expansion so
        # path-rewriting fixtures (like InstallerFixture.rewrite) isolate them instead of
        # falling through :-/abs/path to host /var/log/aetherflow or /var/tmp.
        install_src = (ROOT / "packages/package/install/installpackage-olivetin").read_text(encoding="utf-8")
        remove_src = (ROOT / "packages/package/remove/removepackage-olivetin").read_text(encoding="utf-8")
        for forbidden in (
            ":-/var/log/aetherflow",
            ":- /var/log/aetherflow",
            ":-/var/tmp",
            ":- /var/tmp",
        ):
            self.assertNotIn(forbidden, install_src)
            self.assertNotIn(forbidden, remove_src)


class OliveTinCatalogLifecycleContract(unittest.TestCase):
    assert_catalog_package_lifecycle = matrix.CatalogLifecycleMatrix.assert_catalog_package_lifecycle
    verify_active_state = matrix.CatalogLifecycleMatrix.verify_active_state
    verify_version_receipts_removed = matrix.CatalogLifecycleMatrix.verify_version_receipts_removed

    def test_catalog_lifecycle_contract(self):
        self.assert_catalog_package_lifecycle("olivetin")


if __name__ == "__main__":
    unittest.main()
