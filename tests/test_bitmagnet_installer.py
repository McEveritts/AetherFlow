#!/usr/bin/env python3
"""Hermetic mocked lifecycle, listener ownership, checksum, PostgreSQL migration rollback, firewall, and purge tests for bitmagnet."""

from __future__ import annotations

import base64
import hashlib
import hmac
import io
import json
import os
from pathlib import Path
import shutil
import signal
import stat
import subprocess
import sys
import tarfile
import tempfile
import time
import unittest
import urllib.parse

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "tests"))
from installer_test_helpers import replace_paths_once, stage_common_sh_into  # noqa: E402
import test_marketplace_catalog_lifecycle_matrix as matrix  # noqa: E402


REBASE_PREFIXES = (
    "/opt/bitmagnet",
    "/opt/AetherFlow",
    "/var/lib/bitmagnet",
    "/var/lib/aetherflow",
    "/var/lib/postgresql",
    "/var/log/aetherflow",
    "/var/backups",
    "/var/tmp",
    "/etc/bitmagnet",
    "/etc/systemd/system",
    "/usr/local/lib/systemd/system",
    "/etc/Swizzin",
    "/etc/aetherflow",
    "/run/aetherflow",
    "/run/lock",
    "/home/",
    "/install/",
    "LOCK_DIR:-/install",
    "mkdir -p /install",
)


def _write_executable(path: Path, body: str) -> None:
    path.write_text(body, encoding="utf-8")
    path.chmod(0o755)


def _compute_scram_sha256_verifier(password: str, salt: bytes, iterations: int = 4096) -> str:
    salted = hashlib.pbkdf2_hmac("sha256", password.encode("utf-8"), salt, iterations)
    client_key = hmac.new(salted, b"Client Key", hashlib.sha256).digest()
    stored_key = hashlib.sha256(client_key).digest()
    server_key = hmac.new(salted, b"Server Key", hashlib.sha256).digest()
    return (
        f"SCRAM-SHA-256${iterations}:{base64.b64encode(salt).decode('ascii')}"
        f"${base64.b64encode(stored_key).decode('ascii')}:{base64.b64encode(server_key).decode('ascii')}"
    )


class BitmagnetFixture:
    """Self-contained hermetic fixture under /var/tmp for installpackage-bitmagnet and removepackage-bitmagnet."""

    def __init__(self, *, tmp_prefix: str = "af-bitmagnet-test-") -> None:
        self._tmp = tempfile.TemporaryDirectory(prefix=tmp_prefix, dir="/var/tmp")
        self.root = Path(self._tmp.name)
        self.mock_bin = self.root / "mock-bin"
        self.release_dir = self.root / "releases"
        self.github_releases_file = self.root / "github-releases.json"
        self.proc_root = self.root / "proc"
        self.pg_state_file = self.root / "pg-state.json"
        self.pg_invocations_file = self.root / "pg-invocations.jsonl"
        self.ufw_state_file = self.root / "ufw-state.json"
        self.ufw_log_file = self.root / "ufw-log.jsonl"
        self.svc_state_file = self.root / "svc-state.json"
        self.systemd_run_state_file = self.root / "systemd-run-state.json"
        self.proc_state_file = self.root / "proc-state.json"
        self.users_file = self.root / "users.json"
        self.commands_log = self.root / "commands.jsonl"
        self.chown_log = self.root / "chown-log.txt"
        self.readiness_probes_log = self.root / "readiness-probes.jsonl"

        for rel in (
            "mock-bin",
            "releases",
            "proc/net",
            "install",
            "run/lock",
            "opt",
            "opt/AetherFlow/logs",
            "var/backups",
            "var/log/aetherflow",
            "var/lib/aetherflow",
            "var/lib/postgresql/16/main",
            "var/tmp",
            "var/tmp/aetherflow-scratch",
            "etc/systemd/system",
            "home",
        ):
            (self.root / rel).mkdir(parents=True, exist_ok=True)
        (self.root / "opt/AetherFlow/logs").chmod(0o700)
        (self.root / "var/tmp/aetherflow-scratch").chmod(0o700)

        self._init_state_files()
        self._stage_packages()
        self._install_mocks()
        self.sync_proc()
        self.publish_release("0.10.0")
        self.publish_release("0.10.1")

    def cleanup(self) -> None:
        self._tmp.cleanup()

    def _rebase(self, text: str) -> str:
        replacements = []
        for p in REBASE_PREFIXES:
            if p == "LOCK_DIR:-/install":
                replacements.append((p, f"LOCK_DIR:-{self.root}/install"))
            elif p == "mkdir -p /install":
                replacements.append((p, f"mkdir -p {self.root}/install"))
            else:
                replacements.append((p, str(self.root) + p))
        return replace_paths_once(text, replacements)

    def _init_state_files(self) -> None:
        self.pg_state_file.write_text(
            json.dumps(
                {
                    "databases": {
                        "unrelated_db": {
                            "owner": "unrelated_role",
                            "data": "unrelated-app-data-v1",
                        },
                    },
                    "roles": {
                        "unrelated_role": {"password": "unrelated-secret-password"},
                    },
                    "dropped_databases": [],
                    "dropped_roles": [],
                    "drop_sql_log": [],
                    "create_db_sql_log": [],
                    "create_role_sql_log": [],
                    "harden_sql_log": [],
                    "create_extension_sql_log": [],
                    "dumped_databases": [],
                    "restored_databases": [],
                    "pg_stops": 0,
                },
                indent=2,
            ),
            encoding="utf-8",
        )
        self.ufw_state_file.write_text(
            json.dumps(
                {
                    "active": True,
                    "ipv6": True,
                    "rules": [
                        {
                            "to": "22/tcp",
                            "v6": False,
                            "action": "ALLOW IN",
                            "from": "Anywhere",
                            "comment": "SSH",
                        }
                    ],
                },
                indent=2,
            ),
            encoding="utf-8",
        )
        self.svc_state_file.write_text(
            json.dumps(
                {
                    "active": {},
                    "enabled": {},
                    "units_started": [],
                    "units_stopped": [],
                    "nrestarts": {},
                    "active_enter_mono": {},
                    "mono_clock": 1000000,
                },
                indent=2,
            ),
            encoding="utf-8",
        )
        self.systemd_run_state_file.write_text(
            json.dumps({"timers": {}, "invocations": []}, indent=2),
            encoding="utf-8",
        )
        self.proc_state_file.write_text(
            json.dumps({"foreign_listeners": []}, indent=2),
            encoding="utf-8",
        )
        self.users_file.write_text(
            json.dumps({"users": ["root", "postgres"], "deleted_users": []}, indent=2),
            encoding="utf-8",
        )
        self.github_releases_file.write_text("[]\n", encoding="utf-8")

    def pg_state(self) -> dict:
        return json.loads(self.pg_state_file.read_text(encoding="utf-8"))

    def set_pg_state(self, state: dict) -> None:
        self.pg_state_file.write_text(json.dumps(state, indent=2), encoding="utf-8")

    def pg_invocations(self) -> list[dict]:
        if not self.pg_invocations_file.exists():
            return []
        return [
            json.loads(line)
            for line in self.pg_invocations_file.read_text(encoding="utf-8").splitlines()
            if line.strip()
        ]

    def ufw_state(self) -> dict:
        return json.loads(self.ufw_state_file.read_text(encoding="utf-8"))

    def svc_state(self) -> dict:
        return json.loads(self.svc_state_file.read_text(encoding="utf-8"))

    def set_svc_state(self, state: dict) -> None:
        self.svc_state_file.write_text(json.dumps(state, indent=2), encoding="utf-8")

    def systemd_run_state(self) -> dict:
        return json.loads(self.systemd_run_state_file.read_text(encoding="utf-8"))

    def users_state(self) -> dict:
        return json.loads(self.users_file.read_text(encoding="utf-8"))

    def commands(self) -> list[list[str]]:
        if not self.commands_log.exists():
            return []
        return [
            json.loads(line)
            for line in self.commands_log.read_text(encoding="utf-8").splitlines()
            if line.strip()
        ]

    def add_foreign_listener(
        self,
        port: int,
        *,
        addr: str = "127.0.0.1",
        pid: int = 9999,
        inode: int = 99991,
        comm: str = "python3",
    ) -> None:
        data = json.loads(self.proc_state_file.read_text(encoding="utf-8"))
        data["foreign_listeners"].append(
            {"pid": pid, "ppid": 1, "comm": comm, "addr": addr, "port": port, "inode": inode}
        )
        self.proc_state_file.write_text(json.dumps(data, indent=2), encoding="utf-8")
        self.sync_proc()

    def clear_foreign_listeners(self) -> None:
        self.proc_state_file.write_text(json.dumps({"foreign_listeners": []}, indent=2), encoding="utf-8")
        self.sync_proc()

    def sync_proc(self) -> None:
        subprocess.run(
            [sys.executable, str(self.mock_bin / "sync-fake-proc")],
            env=self._build_env(),
            check=True,
        )

    def _stage_packages(self) -> None:
        pkg_root = self.root / "opt/AetherFlow/packages"
        stage_common_sh_into(pkg_root, root=ROOT)

        common_path = pkg_root / "common.sh"
        common_src = self._rebase(common_path.read_text(encoding="utf-8"))
        common_src = common_src.replace(
            'export PATH="/usr/local/nodejs/bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin:${PATH:-}"',
            f'export PATH="{self.mock_bin}:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin:${{PATH:-}}"',
        )
        common_src = common_src.replace(
            "\nload_master_credentials\n",
            "\n# load_master_credentials skipped in hermetic test\n",
        )
        common_src += (
            "\n"
            f'LOCK_DIR="{self.root}/install"\n'
            f'AF_CERTBOT_SYNC_BIN="{self.root}/usr/local/bin/af-certbot-sync"\n'
            "AF_TEST_DISABLE_DETACHED_HELPERS=1\n"
            "export LOCK_DIR AF_CERTBOT_SYNC_BIN AF_TEST_DISABLE_DETACHED_HELPERS\n"
            "require_root() { :; }\n"
            "load_master_credentials() { :; }\n"
            "eval \"_af_real_write_lock() $(declare -f write_lock | tail -n +2)\"\n"
            "write_lock() {\n"
            f"    if [[ -e /proc/self/fd/9 || -e /dev/fd/9 ]]; then printf 'open\\n' > \"{self.root}/write-lock-fd9.txt\"; else printf 'closed\\n' > \"{self.root}/write-lock-fd9.txt\"; fi\n"
            "    _af_real_write_lock \"$@\"\n"
            "}\n"
        )
        common_path.write_text(common_src, encoding="utf-8")

        for lib_file in sorted((pkg_root / "lib").glob("*.sh")):
            rebased = self._rebase(lib_file.read_text(encoding="utf-8"))
            lib_file.write_text(rebased, encoding="utf-8")

        for action, subdir in (("install", "install"), ("remove", "remove")):
            src = ROOT / f"packages/package/{subdir}/{action}package-bitmagnet"
            dst = pkg_root / f"package/{subdir}/{action}package-bitmagnet"
            dst.parent.mkdir(parents=True, exist_ok=True)
            dst.write_text(self._rebase(src.read_text(encoding="utf-8")), encoding="utf-8")
            dst.chmod(0o755)

    def clear_releases(self) -> None:
        self.github_releases_file.write_text("[]\n", encoding="utf-8")

    def publish_release(
        self,
        version: str,
        *,
        arches: tuple[str, ...] = ("x86_64", "arm64", "arm"),
        corrupt_checksum_for: str | None = None,
        omit_checksum_file: bool = False,
        omit_checksum_for: str | None = None,
        html_checksum_file: bool = False,
        include_restrictive_subdir: bool = False,
        prerelease: bool | None = None,
        draft: bool = False,
        published_at: str = "2026-05-21T12:13:58Z",
        omit_release_digest: bool = False,
        corrupt_release_digest_for: str | None = None,
        corrupt_tar_for: str | None = None,
        omit_release_asset_for: str | None = None,
        override_download_url_for: dict[str, str] | None = None,
    ) -> dict[str, str]:
        tag = f"v{version}"
        ver_dir = self.release_dir / tag
        ver_dir.mkdir(parents=True, exist_ok=True)
        checksum_lines: list[str] = []
        digests: dict[str, str] = {}
        api_assets: list[dict] = []

        for arch in arches:
            asset_name = f"bitmagnet_{version}_linux_{arch}.tar.gz"
            binary_bytes = f"#!/bin/sh\necho bitmagnet-{version}-{arch}\n".encode("utf-8")
            license_bytes = b"MIT License\n"

            buf = io.BytesIO()
            with tarfile.open(fileobj=buf, mode="w:gz") as tf:
                bi = tarfile.TarInfo("bitmagnet")
                bi.size = len(binary_bytes)
                bi.mode = 0o755
                tf.addfile(bi, io.BytesIO(binary_bytes))

                li = tarfile.TarInfo("LICENSE")
                li.size = len(license_bytes)
                li.mode = 0o644
                tf.addfile(li, io.BytesIO(license_bytes))

                if include_restrictive_subdir:
                    di = tarfile.TarInfo("share")
                    di.type = tarfile.DIRTYPE
                    di.mode = 0o700
                    tf.addfile(di)

                    fi = tarfile.TarInfo("share/readme.txt")
                    readme_bytes = b"bitmagnet share doc\n"
                    fi.size = len(readme_bytes)
                    fi.mode = 0o600
                    tf.addfile(fi, io.BytesIO(readme_bytes))

            tar_bytes = buf.getvalue()
            sha = hashlib.sha256(tar_bytes).hexdigest()
            if corrupt_tar_for == arch:
                (ver_dir / asset_name).write_bytes(b"corrupted-tarball-payload")
            else:
                (ver_dir / asset_name).write_bytes(tar_bytes)
            digests[arch] = sha
            if omit_checksum_for != arch:
                recorded_sha = ("0" * 64) if corrupt_checksum_for == arch else sha
                checksum_lines.append(f"{recorded_sha}  {asset_name}")
            if omit_release_asset_for != arch:
                dl_url = (override_download_url_for or {}).get(
                    arch,
                    f"https://github.com/bitmagnet-io/bitmagnet/releases/download/{tag}/{asset_name}",
                )
                asset_obj: dict = {
                    "name": asset_name,
                    "browser_download_url": dl_url,
                }
                if not omit_release_digest:
                    api_sha = ("f" * 64) if corrupt_release_digest_for == arch else sha
                    asset_obj["digest"] = f"sha256:{api_sha}"
                api_assets.append(asset_obj)

        chk_name = f"bitmagnet_{version}_checksums.txt"
        chk_path = ver_dir / chk_name
        if omit_checksum_file:
            chk_path.unlink(missing_ok=True)
        elif html_checksum_file:
            chk_path.write_text("<!DOCTYPE html><html><body>Not Found</body></html>\n", encoding="utf-8")
        else:
            chk_content = "\n".join(checksum_lines) + "\n"
            chk_path.write_text(chk_content, encoding="utf-8")
            chk_asset: dict = {
                "name": chk_name,
                "browser_download_url": f"https://github.com/bitmagnet-io/bitmagnet/releases/download/{tag}/{chk_name}",
            }
            if not omit_release_digest:
                chk_asset["digest"] = f"sha256:{hashlib.sha256(chk_content.encode('utf-8')).hexdigest()}"
            api_assets.append(chk_asset)

        is_pre = ("-" in version) if prerelease is None else prerelease
        releases = json.loads(self.github_releases_file.read_text(encoding="utf-8"))
        releases = [r for r in releases if r.get("tag_name") != tag]
        releases.insert(
            0,
            {
                "tag_name": tag,
                "prerelease": is_pre,
                "draft": draft,
                "published_at": published_at,
                "assets": api_assets,
            },
        )
        self.github_releases_file.write_text(json.dumps(releases, indent=2) + "\n", encoding="utf-8")
        return digests

    def _install_mocks(self) -> None:
        py = sys.executable

        # Tiny /bin/sh shims for zero-overhead hot mocks
        _write_executable(
            self.mock_bin / "sleep",
            '#!/bin/sh\nif [ "${AF_TEST_REAL_SLEEP:-0}" = "1" ]; then exec /bin/sleep "$@"; fi\nexit 0\n',
        )
        _write_executable(
            self.mock_bin / "chown",
            """#!/bin/sh
printf '%s\\n' "$*" >> "${AF_FIXTURE_ROOT}/chown-log.txt"
if [ ! -f "${AF_FIXTURE_ROOT}/.chown-hook-ran" ]; then
    case "$*" in
        *"/opt/bitmagnet"*)
            if [ -n "${AF_TEST_CHOWN_ADVANCE_CLOCK_TO:-}" ] && [ -n "${AF_BITMAGNET_CLOCK_FILE:-}" ]; then
                printf '1\\n' > "${AF_FIXTURE_ROOT}/.chown-hook-ran"
                printf '%s\\n' "${AF_TEST_CHOWN_ADVANCE_CLOCK_TO}" > "${AF_BITMAGNET_CLOCK_FILE}"
            elif [ -n "${AF_TEST_CHOWN_SLEEP_ONCE:-}" ]; then
                printf '1\\n' > "${AF_FIXTURE_ROOT}/.chown-hook-ran"
                /bin/sleep "${AF_TEST_CHOWN_SLEEP_ONCE}"
            fi
            ;;
    esac
fi
exit 0
""",
        )
        _write_executable(self.mock_bin / "mountpoint", "#!/bin/sh\nexit 1\n")
        _write_executable(self.mock_bin / "groupdel", "#!/bin/sh\nexit 0\n")

        # Fast /bin/sh df shim with per-path space injection for backup disk-space tests
        _write_executable(
            self.mock_bin / "df",
            """#!/bin/sh
target=""
mode="k"
for a in "$@"; do
    case "$a" in
        -*T*) mode="T" ;;
        -*i*) mode="i" ;;
        -*) ;;
        *) target="$a" ;;
    esac
done
avail="${AF_TEST_DF_AVAIL_KB:-104857600}"
case "$target" in
    *"wal-mount"*|*"pg_wal"*)
        if [ -n "${AF_TEST_DF_WAL_AVAIL_KB:-}" ]; then
            avail="${AF_TEST_DF_WAL_AVAIL_KB}"
        elif [ -n "${AF_TEST_DF_PG_AVAIL_KB:-}" ]; then
            avail="${AF_TEST_DF_PG_AVAIL_KB}"
        fi
        ;;
    *"/var/lib/postgresql"*|*"pg-real-data"*|*"pg-link-data"*)
        if [ -n "${AF_TEST_DF_PG_AVAIL_KB:-}" ]; then
            avail="${AF_TEST_DF_PG_AVAIL_KB}"
        fi
        ;;
    *"/opt"*)
        if [ -n "${AF_TEST_DF_BACKUP_AVAIL_KB:-}" ]; then
            avail="${AF_TEST_DF_BACKUP_AVAIL_KB}"
        fi
        ;;
esac
if [ "$mode" = "T" ]; then
    printf 'Filesystem Type 1024-blocks Used Available Capacity Mounted on\\n'
    printf '/dev/mock0 ext4 209715200 10485760 %s 10%% /\\n' "$avail"
elif [ "$mode" = "i" ]; then
    printf 'Filesystem Inodes IUsed IFree IUse%% Mounted on\\n'
    printf '/dev/mock0 1000000 10000 990000 1%% /\\n'
else
    printf 'Filesystem 1024-blocks Used Available Capacity Mounted on\\n'
    printf '/dev/mock0 209715200 10485760 %s 10%% /\\n' "$avail"
fi
exit 0
""",
        )

        # Fast /bin/sh stat shim for controllable st_dev in shared-filesystem disk tests
        _write_executable(
            self.mock_bin / "stat",
            """#!/bin/sh
if [ "$1" = "-Lc" ] && [ "$2" = "%d" ] && [ -n "$3" ]; then
    target="$3"
    case "$target" in
        *"wal-mount"*|*"pg_wal"*)
            printf '%s\\n' "${AF_TEST_STAT_DEV_WAL:-${AF_TEST_STAT_DEV_PG:-200}}"
            exit 0
            ;;
        *"/var/lib/postgresql"*|*"pg-real-data"*|*"pg-link-data"*)
            printf '%s\\n' "${AF_TEST_STAT_DEV_PG:-200}"
            exit 0
            ;;
        *"/opt"*)
            printf '%s\\n' "${AF_TEST_STAT_DEV_OPT:-100}"
            exit 0
            ;;
    esac
fi
exec /usr/bin/stat "$@"
""",
        )

        # Optional python3 wrapper to simulate missing PyYAML (AF_TEST_HIDE_YAML=1) or stderr warnings
        _write_executable(
            self.mock_bin / "python3",
            f"""#!/bin/sh
if [ "${{AF_TEST_PYTHON_STDERR_WARNING:-0}}" = "1" ]; then
    case "$*" in
        *"is_prerelease"*)
            printf 'DeprecationWarning: simulated python stderr noise\\n' >&2
            ;;
    esac
fi
if [ "${{AF_TEST_PYTHON_BAD_META_STDOUT:-0}}" = "1" ]; then
    case "$*" in
        *"is_prerelease"*)
            printf 'extra-line\\n'
            ;;
    esac
fi
if [ "${{AF_TEST_HIDE_YAML:-0}}" = "1" ]; then
    exec {py} -c '
import runpy, sys

class _BlockYaml:
    def find_spec(self, fullname, path, target=None):
        if fullname == "yaml" or fullname.startswith("yaml."):
            raise ImportError("No module named yaml")
        return None

sys.meta_path.insert(0, _BlockYaml())
args = list(sys.argv[1:])
if args and args[0] == "-I":
    args.pop(0)
if args and args[0] == "-":
    sys.argv = args
    code = sys.stdin.read()
    exec(compile(code, "<stdin>", "exec"), {{"__name__": "__main__"}})
elif len(args) >= 2 and args[0] == "-c":
    code = args[1]
    sys.argv = ["-c"] + args[2:]
    exec(compile(code, "<string>", "exec"), {{"__name__": "__main__"}})
elif args:
    sys.argv = args
    runpy.run_path(args[0], run_name="__main__")
' "$@"
fi
exec {py} "$@"
""",
        )

        # Fake /proc synchronizer helper used by systemctl mock and test fixture
        _write_executable(
            self.mock_bin / "sync-fake-proc",
            f"""#!{py}
import ipaddress, json, os, pathlib, re, shutil, socket, struct

root = pathlib.Path(os.environ["AF_FIXTURE_ROOT"])
proc_root = pathlib.Path(os.environ.get("AF_PROC_ROOT") or str(root / "proc"))
net_dir = proc_root / "net"
net_dir.mkdir(parents=True, exist_ok=True)

for entry in list(proc_root.iterdir()):
    if entry.name.isdigit() and entry.is_dir():
        shutil.rmtree(entry, ignore_errors=True)

def encode_ip(addr_str):
    bare = addr_str.strip().strip("[]")
    if bare in ("", "*", "0.0.0.0"):
        return "tcp", "00000000"
    if bare == "::":
        return "tcp6", "00000000000000000000000000000000"
    ip_obj = ipaddress.ip_address(bare)
    if ip_obj.version == 4:
        val = struct.unpack("=I", socket.inet_pton(socket.AF_INET, str(ip_obj)))[0]
        return "tcp", f"{{val:08X}}"
    words = struct.unpack("=4I", socket.inet_pton(socket.AF_INET6, str(ip_obj)))
    return "tcp6", "".join(f"{{w:08X}}" for w in words)

def read_configured_listener():
    cfg = root / "etc/bitmagnet/bitmagnet.env"
    addr, port = "127.0.0.1", 8453
    if cfg.is_file():
        for line in cfg.read_text(encoding="utf-8", errors="ignore").splitlines():
            s = line.strip()
            if s.startswith("HTTP_SERVER_LOCAL_ADDRESS="):
                val = s.split("=", 1)[1].strip().strip("'\\\"")
                m6 = re.fullmatch(r"\\[([0-9a-fA-F:]+)\\]:([0-9]+)", val)
                m4 = re.fullmatch(r"([^:]*):([0-9]+)", val)
                if m6:
                    addr, port = m6.group(1), int(m6.group(2))
                elif m4:
                    addr = m4.group(1) or "0.0.0.0"
                    port = int(m4.group(2))
    return addr, port

svc = json.loads((root / "svc-state.json").read_text(encoding="utf-8"))
proc_st = json.loads((root / "proc-state.json").read_text(encoding="utf-8"))
listeners = list(proc_st.get("foreign_listeners", []))
bm_up = bool(svc.get("active", {{}}).get("af-bitmagnet.service", False))
failure = os.environ.get("AF_TEST_FAILURE", "")
bm_addr, bm_port = read_configured_listener()

if bm_up:
    if failure == "foreign-after-start":
        listeners.append({{"pid": 9999, "ppid": 1, "comm": "rogue", "addr": bm_addr, "port": bm_port, "inode": 99991}})
    elif failure == "dual-listener-after-start":
        listeners.append({{"pid": 1234, "ppid": 1, "comm": "bitmagnet", "addr": bm_addr, "port": bm_port, "inode": 12345}})
        listeners.append({{"pid": 9999, "ppid": 1, "comm": "rogue", "addr": bm_addr, "port": bm_port, "inode": 99992}})
    else:
        listeners.append({{"pid": 1234, "ppid": 1, "comm": "bitmagnet", "addr": bm_addr, "port": bm_port, "inode": 12345}})

tcp_hdr = "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\\n"
tcp_lines = [tcp_hdr]
tcp6_lines = [tcp_hdr]
fd_counters = {{}}
slot4 = 0
slot6 = 0

for item in listeners:
    table, ip_hex = encode_ip(item["addr"])
    port_hex = f"{{int(item['port']):04X}}"
    inode = int(item["inode"])
    pid = int(item["pid"])
    ppid = int(item.get("ppid", 1))
    comm = item.get("comm", "proc")
    if table == "tcp":
        rem = "00000000:0000"
        tcp_lines.append(
            f"  {{slot4:2d}}: {{ip_hex}}:{{port_hex}} {{rem}} 0A 00000000:00000000 00:00000000 00000000   999        0 {{inode}} 1 0000000000000000 100 0 0 10 0\\n"
        )
        slot4 += 1
    else:
        rem = "00000000000000000000000000000000:0000"
        tcp6_lines.append(
            f"  {{slot6:2d}}: {{ip_hex}}:{{port_hex}} {{rem}} 0A 00000000:00000000 00:00000000 00000000   999        0 {{inode}} 1 0000000000000000 100 0 0 10 0\\n"
        )
        slot6 += 1

    pid_dir = proc_root / str(pid)
    fd_dir = pid_dir / "fd"
    fd_dir.mkdir(parents=True, exist_ok=True)
    (pid_dir / "stat").write_text(
        f"{{pid}} ({{comm}}) S {{ppid}} {{pid}} {{pid}} 0 -1 4194304 0 0 0 0 0 0 0 0 20 0 1 0 100 0 0 18446744073709551615 0 0 0 0 0 0 0 0 0 0 0 0 17 0 0 0 0 0 0\\n",
        encoding="utf-8",
    )
    fd_num = fd_counters.get(pid, 3)
    fd_counters[pid] = fd_num + 1
    sock_link = fd_dir / str(fd_num)
    if sock_link.is_symlink() or sock_link.exists():
        sock_link.unlink()
    sock_link.symlink_to(f"socket:[{{inode}}]")

(net_dir / "tcp").write_text("".join(tcp_lines), encoding="utf-8")
(net_dir / "tcp6").write_text("".join(tcp6_lines), encoding="utf-8")
""",
        )

        # dpkg shim
        _write_executable(
            self.mock_bin / "dpkg",
            f"""#!{py}
import os, sys
args = sys.argv[1:]
if "--print-architecture" in args:
    print(os.environ.get("AF_TEST_ARCH", "amd64"))
    sys.exit(0)
if "--compare-versions" in args:
    sys.path.insert(0, {str(ROOT / 'tests')!r})
    from installer_test_helpers import dpkg_compare_versions_exit_code
    sys.exit(dpkg_compare_versions_exit_code(args))
sys.exit(0)
""",
        )

        # Fast /bin/sh dpkg-query shim
        _write_executable(
            self.mock_bin / "dpkg-query",
            """#!/bin/sh
pkg=""
fmt=""
for a in "$@"; do
    case "$a" in
        -f=*) fmt="${a#-f=}" ;;
        -f*) fmt="${a#-f}" ;;
        *) pkg="$a" ;;
    esac
done
if [ "$pkg" = "postgresql" ]; then
    if [ "${AF_TEST_PG_ALREADY_INSTALLED:-0}" = "1" ] || [ -f "${AF_FIXTURE_ROOT}/pg-installed" ]; then
        printf 'install ok installed\\n'
        exit 0
    fi
    exit 1
fi
if [ "$pkg" = "python3-yaml" ]; then
    if [ "${AF_TEST_PYYAML_PREINSTALLED:-1}" = "1" ] || [ -f "${AF_FIXTURE_ROOT}/pyyaml-installed" ]; then
        case "$fmt" in
            *db:Status-Status*) printf 'installed 6.0-1\\n' ;;
            *) printf 'install ok installed\\n' ;;
        esac
        exit 0
    fi
    exit 1
fi
exit 1
""",
        )

        # apt-get shim
        _write_executable(
            self.mock_bin / "apt-get",
            f"""#!{py}
import json, os, pathlib, sys
root = pathlib.Path(os.environ["AF_FIXTURE_ROOT"])
args = sys.argv[1:]
with (root / "commands.jsonl").open("a", encoding="utf-8") as f:
    f.write(json.dumps(["apt-get", *args]) + "\\n")
if "install" in args and "postgresql" in args:
    (root / "pg-installed").write_text("1\\n", encoding="utf-8")
if "install" in args and "python3-yaml" in args:
    (root / "pyyaml-installed").write_text("1\\n", encoding="utf-8")
    if os.environ.get("AF_TEST_APT_FAIL_AFTER_PYYAML") == "1":
        sys.stderr.write("simulated partial apt-get install failure after python3-yaml\\n")
        sys.exit(1)
if "remove" in args and "python3-yaml" in args:
    (root / "pyyaml-installed").unlink(missing_ok=True)
sys.exit(0)
""",
        )

        # id / useradd / userdel / getent shims
        _write_executable(
            self.mock_bin / "id",
            f"""#!{py}
import json, os, pathlib, sys
root = pathlib.Path(os.environ["AF_FIXTURE_ROOT"])
args = sys.argv[1:]
if "-u" in args:
    idx = args.index("-u")
    if idx + 1 < len(args):
        user = args[idx + 1]
        users = json.loads((root / "users.json").read_text(encoding="utf-8"))["users"]
        if user in users:
            print(0 if user == "root" else 999)
            sys.exit(0)
        sys.exit(1)
    print(0)
    sys.exit(0)
print("uid=0(root)")
sys.exit(0)
""",
        )

        _write_executable(
            self.mock_bin / "useradd",
            f"""#!{py}
import json, os, pathlib, sys
root = pathlib.Path(os.environ["AF_FIXTURE_ROOT"])
args = sys.argv[1:]
with (root / "commands.jsonl").open("a", encoding="utf-8") as f:
    f.write(json.dumps(["useradd", *args]) + "\\n")
user = args[-1]
uf = root / "users.json"
data = json.loads(uf.read_text(encoding="utf-8"))
if user not in data["users"]:
    data["users"].append(user)
uf.write_text(json.dumps(data, indent=2), encoding="utf-8")
if "--home-dir" in args:
    h = pathlib.Path(args[args.index("--home-dir") + 1])
    h.mkdir(parents=True, exist_ok=True)
sys.exit(0)
""",
        )

        _write_executable(
            self.mock_bin / "userdel",
            f"""#!{py}
import json, os, pathlib, sys
root = pathlib.Path(os.environ["AF_FIXTURE_ROOT"])
args = sys.argv[1:]
with (root / "commands.jsonl").open("a", encoding="utf-8") as f:
    f.write(json.dumps(["userdel", *args]) + "\\n")
user = args[-1]
uf = root / "users.json"
data = json.loads(uf.read_text(encoding="utf-8"))
if user in data["users"]:
    data["users"].remove(user)
data["deleted_users"].append(user)
uf.write_text(json.dumps(data, indent=2), encoding="utf-8")
sys.exit(0)
""",
        )

        _write_executable(
            self.mock_bin / "getent",
            f"""#!{py}
import json, os, pathlib, sys
root = pathlib.Path(os.environ["AF_FIXTURE_ROOT"])
args = sys.argv[1:]
if len(args) >= 2 and args[0] in ("passwd", "group"):
    name = args[1]
    users = json.loads((root / "users.json").read_text(encoding="utf-8"))["users"]
    if name in users:
        print(f"{{name}}:x:999:999::/nonexistent:/usr/sbin/nologin")
        sys.exit(0)
    sys.exit(2)
sys.exit(2)
""",
        )

        # systemd-run shim (records transient timers and their exact commands)
        _write_executable(
            self.mock_bin / "systemd-run",
            f"""#!{py}
import json, os, pathlib, sys
root = pathlib.Path(os.environ["AF_FIXTURE_ROOT"])
args = sys.argv[1:]
with (root / "commands.jsonl").open("a", encoding="utf-8") as f:
    f.write(json.dumps(["systemd-run", *args]) + "\\n")
if os.environ.get("AF_TEST_SYSTEMD_RUN_FAIL") == "1":
    sys.stderr.write("simulated systemd-run failure\\n")
    sys.exit(1)

unit = ""
on_active = ""
cmd = []
i = 0
while i < len(args):
    a = args[i]
    if a == "--":
        cmd = args[i + 1:]
        break
    if a.startswith("--unit="):
        unit = a.split("=", 1)[1]
    elif a == "--unit" and i + 1 < len(args):
        unit = args[i + 1]
        i += 1
    elif a.startswith("--on-active="):
        on_active = a.split("=", 1)[1]
    elif a == "--on-active" and i + 1 < len(args):
        on_active = args[i + 1]
        i += 1
    i += 1

sf = root / "systemd-run-state.json"
data = json.loads(sf.read_text(encoding="utf-8"))
entry = {{"unit": unit, "on_active": on_active, "cmd": cmd, "armed": True}}
if unit:
    data.setdefault("timers", {{}})[unit] = entry
data.setdefault("invocations", []).append(entry)
sf.write_text(json.dumps(data, indent=2), encoding="utf-8")
sys.exit(0)
""",
        )

        # systemctl shim (with fast /bin/sh wrapper for hot is-active polling during readiness)
        _write_executable(
            self.mock_bin / "systemctl-py",
            f"""#!{py}
import json, os, pathlib, subprocess, sys
root = pathlib.Path(os.environ["AF_FIXTURE_ROOT"])
args = sys.argv[1:]
with (root / "commands.jsonl").open("a", encoding="utf-8") as f:
    f.write(json.dumps(["systemctl", *args]) + "\\n")
if not args:
    sys.exit(0)
op = args[0]
rest = []
skip_next = False
for a in args[1:]:
    if skip_next:
        skip_next = False
        continue
    if a in ("-p", "--property"):
        skip_next = True
        continue
    if a.startswith("-"):
        continue
    rest.append(a)
unit = rest[0] if rest else ""
if unit and not unit.endswith((".service", ".timer", ".socket")):
    unit = unit + ".service"

sf = root / "svc-state.json"
st = json.loads(sf.read_text(encoding="utf-8"))

def sync_markers():
    bm_up = bool(st["active"].get("af-bitmagnet.service", False))
    marker = root / ".bm-active"
    if bm_up:
        marker.write_text("1\\n", encoding="utf-8")
    else:
        marker.unlink(missing_ok=True)
    subprocess.run([sys.executable, str(root / "mock-bin/sync-fake-proc")], check=True)

if op in ("daemon-reload", "list-unit-files"):
    sys.exit(0)

if op == "reset-failed":
    sr_file = root / "systemd-run-state.json"
    if sr_file.exists():
        sr = json.loads(sr_file.read_text(encoding="utf-8"))
        changed = False
        for raw_u in rest:
            base_u = raw_u[:-6] if raw_u.endswith(".timer") else (raw_u[:-8] if raw_u.endswith(".service") else raw_u)
            if base_u in sr.get("timers", {{}}):
                sr["timers"][base_u]["reset_failed"] = True
                changed = True
        if changed:
            sr_file.write_text(json.dumps(sr, indent=2), encoding="utf-8")
    sys.exit(0)

if op == "show-environment":
    custom_env = os.environ.get("AF_TEST_SYSTEMCTL_SHOW_ENV")
    if custom_env is not None:
        if custom_env:
            print(custom_env)
    else:
        print("LANG=C.UTF-8")
        print("PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin")
    sys.exit(0)

if unit == "postgresql.service":
    if op in ("stop", "restart"):
        pf = root / "pg-state.json"
        pg = json.loads(pf.read_text(encoding="utf-8"))
        pg["pg_stops"] = pg.get("pg_stops", 0) + 1
        pf.write_text(json.dumps(pg, indent=2), encoding="utf-8")
    if op == "is-active":
        if os.environ.get("AF_TEST_PG_DOWN") == "1":
            if "--quiet" not in args:
                print("inactive")
            sys.exit(3)
        if os.environ.get("AF_TEST_PG_INITIALLY_DOWN") == "1" and not st["active"].get(unit, False):
            if "--quiet" not in args:
                print("inactive")
            sys.exit(3)
        if "--quiet" not in args:
            print("active")
        sys.exit(0)
    if op == "is-enabled":
        if os.environ.get("AF_TEST_PG_ALREADY_INSTALLED") == "1" or (root / "pg-installed").exists():
            sys.exit(0)
        sys.exit(1)
    if op in ("start", "enable") and os.environ.get("AF_TEST_PG_DOWN") == "1":
        sys.exit(1)
    if op == "enable":
        st["enabled"][unit] = True
        if "--now" in args:
            st["active"][unit] = True
    elif op == "start":
        st["active"][unit] = True
    sf.write_text(json.dumps(st, indent=2), encoding="utf-8")
    sys.exit(0)

if op == "is-active":
    up = bool(st["active"].get(unit, False))
    if "--quiet" not in args:
        print("active" if up else "inactive")
    sys.exit(0 if up else 3)

if op == "is-enabled":
    en = bool(st["enabled"].get(unit, False))
    if "--quiet" not in args:
        print("enabled" if en else "disabled")
    sys.exit(0 if en else 1)

if op == "show":
    props = []
    for idx, a in enumerate(args):
        if a == "-p" and idx + 1 < len(args):
            props.extend(p.strip() for p in args[idx + 1].split(",") if p.strip())
        elif a.startswith("--property="):
            props.extend(p.strip() for p in a.split("=", 1)[1].split(",") if p.strip())
    if "DropInPaths" in props:
        print("DropInPaths=" + os.environ.get("AF_TEST_SYSTEMCTL_DROPIN_PATHS", ""))
        sys.exit(0)
    if props and set(props) <= {{"NRestarts", "ActiveEnterTimestampMonotonic", "ActiveState"}}:
        if "NRestarts" in props:
            print(f"NRestarts={{int(st.get('nrestarts', {{}}).get(unit, 0))}}")
        if "ActiveEnterTimestampMonotonic" in props:
            print(f"ActiveEnterTimestampMonotonic={{int(st.get('active_enter_mono', {{}}).get(unit, 0))}}")
        if "ActiveState" in props:
            up = bool(st["active"].get(unit, False))
            print(f"ActiveState={{'active' if up else 'inactive'}}")
        sys.exit(0)
    up = bool(st["active"].get(unit, False))
    en = bool(st["enabled"].get(unit, False))
    unit_file = root / "etc/systemd/system" / unit
    load = "loaded" if unit_file.exists() else "not-found"
    print(f"LoadState={{load}}")
    print(f"ActiveState={{'active' if up else 'inactive'}}")
    print(f"MainPID={{1234 if up else 0}}")
    print("ControlGroup=")
    print(f"UnitFileState={{'enabled' if en else 'disabled'}}")
    sys.exit(0)

if op == "enable":
    st["enabled"][unit] = True
    if "--now" in args:
        st["active"][unit] = True
    sf.write_text(json.dumps(st, indent=2), encoding="utf-8")
    sync_markers()
    sys.exit(0)

if op == "disable":
    st["enabled"][unit] = False
    sf.write_text(json.dumps(st, indent=2), encoding="utf-8")
    sys.exit(0)

if op == "stop":
    sr_file = root / "systemd-run-state.json"
    sr = json.loads(sr_file.read_text(encoding="utf-8")) if sr_file.exists() else None
    sr_changed = False
    units_to_stop = []
    for raw_u in rest:
        u = raw_u if raw_u.endswith((".service", ".timer", ".socket")) else raw_u + ".service"
        units_to_stop.append(u)
        if sr is not None:
            base_u = raw_u[:-6] if raw_u.endswith(".timer") else (raw_u[:-8] if raw_u.endswith(".service") else raw_u)
            if base_u in sr.get("timers", {{}}):
                sr["timers"][base_u]["armed"] = False
                sr_changed = True
    if sr_changed and sr is not None:
        sr_file.write_text(json.dumps(sr, indent=2), encoding="utf-8")
    for u in units_to_stop:
        st["active"][u] = False
        st.setdefault("units_stopped", []).append(u)
    sf.write_text(json.dumps(st, indent=2), encoding="utf-8")
    if "af-bitmagnet.service" in units_to_stop and os.environ.get("AF_TEST_FAILURE") == "foreign-between-stop-and-start":
        # Inject a foreign listener right after the old service is stopped (before restart).
        ps = json.loads((root / "proc-state.json").read_text(encoding="utf-8"))
        if not ps["foreign_listeners"]:
            port = int(os.environ.get("AF_APP_PORT") or "8453")
            ps["foreign_listeners"].append(
                {{"pid": 9998, "ppid": 1, "comm": "squatter", "addr": "127.0.0.1", "port": port, "inode": 99988}}
            )
            (root / "proc-state.json").write_text(json.dumps(ps, indent=2), encoding="utf-8")
    sync_markers()
    sys.exit(0)

if op in ("start", "restart"):
    st["active"][unit] = True
    st["units_started"].append(unit)
    st["mono_clock"] = int(st.get("mono_clock", 1000000)) + 1000000
    st.setdefault("active_enter_mono", {{}})[unit] = st["mono_clock"]
    st.setdefault("nrestarts", {{}}).setdefault(unit, 0)
    sf.write_text(json.dumps(st, indent=2), encoding="utf-8")
    if unit == "af-bitmagnet.service" and os.environ.get("AF_TEST_SIMULATE_MIGRATION_WRITE") == "1":
        bin_path = root / "opt/bitmagnet/bitmagnet"
        if bin_path.is_file() and "0.10.1" in bin_path.read_text(encoding="utf-8", errors="ignore"):
            pf = root / "pg-state.json"
            pg = json.loads(pf.read_text(encoding="utf-8"))
            target_db = os.environ.get("AF_TEST_MIGRATION_DB", "bitmagnet")
            if target_db in pg["databases"]:
                pg["databases"][target_db]["data"] = os.environ.get("AF_TEST_MIGRATION_MARKER", "migrated-v2")
                pf.write_text(json.dumps(pg, indent=2), encoding="utf-8")
    sync_markers()
    sys.exit(0)

sys.exit(0)
""",
        )

        # Hot-path /bin/sh wrapper for systemctl is-active --quiet af-bitmagnet(.service)
        _write_executable(
            self.mock_bin / "systemctl",
            """#!/bin/sh
if [ "$1" = "is-active" ] && [ "$2" = "--quiet" ]; then
    case "$3" in
        af-bitmagnet|af-bitmagnet.service)
            if [ -f "${AF_FIXTURE_ROOT}/.bm-active" ]; then
                exit 0
            fi
            exit 3
            ;;
    esac
fi
exec "${AF_FIXTURE_ROOT}/mock-bin/systemctl-py" "$@"
""",
        )

        # curl shim: fast /bin/sh hot path for readiness polling + python for downloads/GitHub
        _write_executable(
            self.mock_bin / "curl-py",
            f"""#!{py}
import json, os, pathlib, sys, urllib.parse
root = pathlib.Path(os.environ["AF_FIXTURE_ROOT"])
args = sys.argv[1:]
with (root / "commands.jsonl").open("a", encoding="utf-8") as f:
    f.write(json.dumps(["curl", *args]) + "\\n")

for idx, arg in enumerate(args):
    if arg in ("-K", "--config") and idx + 1 < len(args) and args[idx + 1] == "-":
        sys.stdin.read()

url = next((a for a in args if a.startswith(("http://", "https://"))), "")
target = None
for opt in ("-o", "--output"):
    if opt in args:
        target = args[args.index(opt) + 1]

latest_ver = os.environ.get("AF_TEST_LATEST_VERSION", "0.10.0")
failure = os.environ.get("AF_TEST_FAILURE", "")
rel_file = root / "github-releases.json"
releases = json.loads(rel_file.read_text(encoding="utf-8")) if rel_file.is_file() else []

if latest_ver == "auto":
    stable_rels = [
        r for r in releases
        if not r.get("draft") and not r.get("prerelease") and isinstance(r.get("tag_name"), str)
    ]
    stable_rels.sort(key=lambda r: str(r.get("published_at") or ""), reverse=True)
    if not stable_rels:
        sys.exit(22)
    latest_ver = stable_rels[0]["tag_name"].lstrip("vV")

def emit_text(text: str) -> None:
    if target and target != "/dev/null":
        pathlib.Path(target).parent.mkdir(parents=True, exist_ok=True)
        pathlib.Path(target).write_text(text, encoding="utf-8")
    else:
        sys.stdout.write(text)

# GitHub latest redirect (used by github_latest_tag)
if url == "https://github.com/bitmagnet-io/bitmagnet/releases/latest":
    if failure == "github":
        sys.exit(22)
    if "-w" in args and "%{{url_effective}}" in args:
        sys.stdout.write(f"https://github.com/bitmagnet-io/bitmagnet/releases/tag/v{{latest_ver}}")
    sys.exit(0)

if url.startswith("https://api.github.com/repos/bitmagnet-io/bitmagnet/releases"):
    if failure == "github":
        sys.exit(22)
    parsed = urllib.parse.urlsplit(url)
    path = parsed.path
    qs = urllib.parse.parse_qs(parsed.query)
    if path.endswith("/releases/latest"):
        rel = next((r for r in releases if r.get("tag_name") == f"v{{latest_ver}}"), None)
        emit_text(json.dumps(rel if rel is not None else {{"tag_name": f"v{{latest_ver}}"}}))
        sys.exit(0)
    if "/releases/tags/" in path:
        if failure == "github-tag":
            sys.exit(22)
        req_tag = urllib.parse.unquote(path.split("/releases/tags/", 1)[1])
        rel = next((r for r in releases if r.get("tag_name") == req_tag), None)
        if rel is None:
            sys.exit(22)
        override_tag = os.environ.get("AF_TEST_OVERRIDE_RELEASE_TAG", "")
        if override_tag:
            rel = dict(rel)
            rel["tag_name"] = override_tag
        emit_text(json.dumps(rel))
        sys.exit(0)
    page = int((qs.get("page") or ["1"])[0])
    payload = releases if page == 1 else []
    emit_text(json.dumps(payload))
    sys.exit(0)

dl_prefix = "https://github.com/bitmagnet-io/bitmagnet/releases/download/"
if url.startswith(dl_prefix):
    if failure == "download-tar" and url.endswith(".tar.gz"):
        sys.stderr.write("simulated tarball download failure\\n")
        sys.exit(22)
    rel = url[len(dl_prefix):]
    parts = rel.split("/", 1)
    if len(parts) != 2:
        sys.exit(22)
    tag, asset = parts
    src = root / "releases" / tag / asset
    if not src.is_file():
        sys.exit(22)
    payload = src.read_bytes()
    if target and target != "/dev/null":
        pathlib.Path(target).parent.mkdir(parents=True, exist_ok=True)
        pathlib.Path(target).write_bytes(payload)
    else:
        sys.stdout.buffer.write(payload)
    sys.exit(0)

sys.stderr.write(f"mock curl: unexpected URL {{url}}\\n")
sys.exit(22)
""",
        )

        _write_executable(
            self.mock_bin / "curl",
            """#!/bin/sh
url=""
for a in "$@"; do
    case "$a" in
        http://*|https://*) url="$a" ;;
    esac
done
case "$url" in
    http://127.0.0.*|http://"[::1]":*)
        lock_existed="false"
        [ -f "${AF_FIXTURE_ROOT}/install/.bitmagnet.lock" ] && lock_existed="true"
        printf '{"url":"%s","lock_existed":%s,"failure":"%s"}\\n' "$url" "$lock_existed" "${AF_TEST_FAILURE:-}" >> "${AF_FIXTURE_ROOT}/readiness-probes.jsonl"
        if [ -n "${AF_TEST_CURL_SLEEP_SECS:-}" ]; then
            /bin/sleep "${AF_TEST_CURL_SLEEP_SECS}"
        fi
        if [ "${AF_TEST_FAILURE:-}" = "readiness" ]; then
            exit 22
        fi
        if [ "${AF_TEST_FAILURE:-}" = "finish-readiness" ]; then
            cnt_file="${AF_FIXTURE_ROOT}/.probe-count"
            cnt=0
            [ -f "$cnt_file" ] && cnt="$(cat "$cnt_file")"
            cnt=$((cnt + 1))
            printf '%s' "$cnt" > "$cnt_file"
            # Let the first wait_for_service_ready pass on probe 1, then fail all 30 probes inside finish_app_archive_update.
            if [ "$cnt" -gt 1 ]; then
                exit 22
            fi
        fi
        case "$url" in
            */webui/)
                printf '<!doctype html><html><title>bitmagnet</title></html>'
                exit 0
                ;;
        esac
        exit 22
        ;;
esac
exec "${AF_FIXTURE_ROOT}/mock-bin/curl-py" "$@"
""",
        )

        # Stateful UFW shim (supports AF_TEST_FAILURE=firewall-sync-once)
        _write_executable(
            self.mock_bin / "ufw",
            f"""#!{py}
import json, os, pathlib, sys
root = pathlib.Path(os.environ["AF_FIXTURE_ROOT"])
state_file = root / "ufw-state.json"
log_file = root / "ufw-log.jsonl"
args = sys.argv[1:]
with log_file.open("a", encoding="utf-8") as lf:
    lf.write(json.dumps(args) + "\\n")
state = json.loads(state_file.read_text(encoding="utf-8"))

if args == ["status"]:
    print("Status: " + ("active" if state.get("active") else "inactive"))
    sys.exit(0)

if args == ["status", "numbered"]:
    if not state.get("active"):
        print("Status: inactive")
        sys.exit(0)
    print("Status: active\\n\\n     To                         Action      From\\n     --                         ------      ----")
    for idx, rule in enumerate(state.get("rules", []), start=1):
        to = rule["to"] + (" (v6)" if rule.get("v6") else "")
        action = rule.get("action", "ALLOW IN")
        frm = rule.get("from", "Anywhere (v6)" if rule.get("v6") else "Anywhere")
        comment = rule.get("comment", "")
        line = f"[{{idx:2d}}] {{to:<26s}} {{action:<11s}} {{frm}}"
        if comment:
            line += f"  # {{comment}}"
        print(line)
    sys.exit(0)

if os.environ.get("AF_TEST_FAILURE") == "firewall-sync-once":
    trip = root / ".ufw-fail-tripped"
    if not trip.exists():
        trip.write_text("1\\n", encoding="utf-8")
        sys.stderr.write("simulated ufw failure during firewall sync\\n")
        sys.exit(1)

if len(args) >= 2 and args[0] == "allow":
    spec = args[1]
    comment = ""
    if "comment" in args:
        cidx = args.index("comment")
        if cidx + 1 < len(args):
            comment = args[cidx + 1]
    rules = state.setdefault("rules", [])
    families = [False, True] if state.get("ipv6", True) else [False]
    for is_v6 in families:
        existing = next(
            (r for r in rules if r["to"] == spec and bool(r.get("v6")) == is_v6 and r.get("action", "ALLOW IN") == "ALLOW IN"),
            None,
        )
        if existing is not None:
            if comment:
                existing["comment"] = comment
        else:
            rules.append({{
                "to": spec,
                "v6": is_v6,
                "action": "ALLOW IN",
                "from": "Anywhere (v6)" if is_v6 else "Anywhere",
                "comment": comment,
            }})
    state_file.write_text(json.dumps(state, indent=2), encoding="utf-8")
    print("Rule added")
    sys.exit(0)

if len(args) == 3 and args[0] == "--force" and args[1] == "delete" and args[2].isdigit():
    num = int(args[2])
    rules = state.get("rules", [])
    if 1 <= num <= len(rules):
        del rules[num - 1]
        state_file.write_text(json.dumps(state, indent=2), encoding="utf-8")
        print("Rule deleted")
        sys.exit(0)
    sys.exit(1)

sys.stderr.write(f"unexpected ufw invocation: {{args!r}}\\n")
sys.exit(1)
""",
        )

        # pg_dump shim (records connection metadata + password sha256 + sslmode)
        _write_executable(
            self.mock_bin / "pg_dump",
            f"""#!{py}
import hashlib, json, os, pathlib, sys, time
root = pathlib.Path(os.environ["AF_FIXTURE_ROOT"])
args = sys.argv[1:]
with (root / "commands.jsonl").open("a", encoding="utf-8") as f:
    f.write(json.dumps(["pg_dump", *args]) + "\\n")

sleep_secs = float(os.environ.get("AF_TEST_PG_DUMP_SLEEP_SECS", "0") or "0")
if sleep_secs > 0:
    (root / "pg-dump-started").write_text("1\\n", encoding="utf-8")
    time.sleep(sleep_secs)
adv_clock = os.environ.get("AF_TEST_PG_DUMP_ADVANCE_CLOCK_TO", "")
clk_file = os.environ.get("AF_BITMAGNET_CLOCK_FILE", "")
if adv_clock and clk_file:
    pathlib.Path(clk_file).write_text(adv_clock + "\\n", encoding="utf-8")

host = port = username = ""
for a in args:
    if a.startswith("--host="):
        host = a.split("=", 1)[1]
    elif a.startswith("--port="):
        port = a.split("=", 1)[1]
    elif a.startswith("--username="):
        username = a.split("=", 1)[1]
pw = os.environ.get("PGPASSWORD", "")
sslmode = os.environ.get("PGSSLMODE", "")
with (root / "pg-invocations.jsonl").open("a", encoding="utf-8") as f:
    f.write(json.dumps({{
        "tool": "pg_dump",
        "host": host,
        "port": port,
        "username": username,
        "has_pgpassword": bool(pw),
        "pgpassword_sha256": hashlib.sha256(pw.encode("utf-8")).hexdigest() if pw else "",
        "pgsslmode": sslmode,
        "args": args,
    }}) + "\\n")

if os.environ.get("AF_TEST_FAILURE") == "db-backup":
    sys.stderr.write("simulated pg_dump failure\\n")
    sys.exit(1)
dbname = next((a for a in reversed(args) if not a.startswith("-")), "")
sf = root / "pg-state.json"
state = json.loads(sf.read_text(encoding="utf-8"))
if dbname not in state["databases"]:
    sys.stderr.write(f"pg_dump: database {{dbname}} does not exist\\n")
    sys.exit(1)
state["dumped_databases"].append(dbname)
sf.write_text(json.dumps(state, indent=2), encoding="utf-8")
snap = {{"database": dbname, "data": state["databases"][dbname]["data"]}}
print("-- AF_MOCK_PG_DUMP:" + json.dumps(snap))
""",
        )

        # psql shim (direct invocations by installer preflight, backup_configured_database, restore_configured_database)
        _write_executable(
            self.mock_bin / "psql",
            f"""#!{py}
import hashlib, json, os, pathlib, sys
root = pathlib.Path(os.environ["AF_FIXTURE_ROOT"])
args = sys.argv[1:]
with (root / "commands.jsonl").open("a", encoding="utf-8") as f:
    f.write(json.dumps(["psql", *args]) + "\\n")

host = port = username = dbname = ""
files = []
commands = []
for i, a in enumerate(args):
    if a.startswith("--host="):
        host = a.split("=", 1)[1]
    elif a.startswith("--port="):
        port = a.split("=", 1)[1]
    elif a.startswith("--username="):
        username = a.split("=", 1)[1]
    elif a.startswith("--dbname="):
        dbname = a.split("=", 1)[1]
    elif a == "-d" and i + 1 < len(args):
        dbname = args[i + 1]
    elif a == "-c" and i + 1 < len(args):
        commands.append(args[i + 1])
    elif a.startswith("--file="):
        files.append(a.split("=", 1)[1])
    elif a.startswith("--command="):
        commands.append(a.split("=", 1)[1])

pw = os.environ.get("PGPASSWORD", "")
sslmode = os.environ.get("PGSSLMODE", "")
with (root / "pg-invocations.jsonl").open("a", encoding="utf-8") as f:
    f.write(json.dumps({{
        "tool": "psql",
        "host": host,
        "port": port,
        "username": username,
        "dbname": dbname,
        "has_pgpassword": bool(pw),
        "pgpassword_sha256": hashlib.sha256(pw.encode("utf-8")).hexdigest() if pw else "",
        "pgsslmode": sslmode,
        "commands": commands,
    }}) + "\\n")

if any("SHOW server_version_num" in c for c in commands):
    print(os.environ.get("AF_TEST_PG_SERVER_VERSION_NUM", "160004"))
    sys.exit(0)

if any("pg_database_size" in c for c in commands):
    print(os.environ.get("AF_TEST_PG_DB_SIZE_BYTES", "10485760"))
    sys.exit(0)

if any("to_regclass('public.goose_db_version')" in c for c in commands):
    if any("FROM public.goose_db_version" in c for c in commands):
        if os.environ.get("AF_TEST_PG_NO_GOOSE_TABLE") == "1":
            sys.stderr.write('ERROR: relation "public.goose_db_version" does not exist\\n')
            sys.exit(1)
    if os.environ.get("AF_TEST_PG_NO_GOOSE_TABLE") == "1":
        print("")
        sys.exit(0)
    print("goose_db_version")
    sys.exit(0)

if any("FROM public.goose_db_version" in c for c in commands):
    if os.environ.get("AF_TEST_PG_NO_GOOSE_TABLE") == "1":
        sys.stderr.write('ERROR: relation "public.goose_db_version" does not exist\\n')
        sys.exit(1)
    sf = root / "pg-state.json"
    st = json.loads(sf.read_text(encoding="utf-8"))
    db_sv = st.get("databases", {{}}).get(dbname, {{}}).get("schema_version")
    print(db_sv if db_sv is not None else os.environ.get("AF_TEST_PG_SCHEMA_VERSION", "20250217000000"))
    sys.exit(0)

if "--file=-" in args:
    _ = sys.stdin.read()
    print("-- mock psql metadata for " + dbname)
    sys.exit(0)

if "--single-transaction" in args:
    if "ROLLBACK" in commands:
        if os.environ.get("AF_TEST_FAILURE") == "db-preflight":
            sys.stderr.write("simulated preflight replay failure\\n")
            sys.exit(1)
        sys.exit(0)
    sf = root / "pg-state.json"
    state = json.loads(sf.read_text(encoding="utf-8"))
    for fpath in files:
        if fpath == "-":
            continue
        text = pathlib.Path(fpath).read_text(encoding="utf-8")
        for line in text.splitlines():
            if line.startswith("-- AF_MOCK_PG_DUMP:"):
                snap = json.loads(line.split("-- AF_MOCK_PG_DUMP:", 1)[1])
                target_db = snap["database"]
                if target_db != dbname:
                    sys.stderr.write("database mismatch in restore\\n")
                    sys.exit(1)
                state["databases"][target_db]["data"] = snap["data"]
                state["restored_databases"].append(target_db)
    sf.write_text(json.dumps(state, indent=2), encoding="utf-8")
    sys.exit(0)

sys.exit(0)
""",
        )

        # runuser shim (handles runuser -u postgres -- env -i ... psql ...)
        _write_executable(
            self.mock_bin / "runuser",
            f"""#!{py}
import json, os, pathlib, re, sys
root = pathlib.Path(os.environ["AF_FIXTURE_ROOT"])
args = sys.argv[1:]
with (root / "commands.jsonl").open("a", encoding="utf-8") as f:
    f.write(json.dumps(["runuser", *args]) + "\\n")
user = args[args.index("-u") + 1] if "-u" in args else ""
inner = args[args.index("--") + 1:] if "--" in args else []
if inner and inner[0] == "env":
    inner = inner[1:]
    while inner and (inner[0].startswith("-") or "=" in inner[0]):
        inner = inner[1:]

if user == "postgres" and inner and inner[0] == "psql":
    joined = " ".join(inner)
    stdin_sql = "" if "-c" in inner else sys.stdin.read()
    sf = root / "pg-state.json"
    state = json.loads(sf.read_text(encoding="utf-8"))
    svc = json.loads((root / "svc-state.json").read_text(encoding="utf-8"))
    expected_port = os.environ.get("AF_TEST_PG_PORT", "5432")

    if "SELECT 1" in joined and "FROM " not in joined:
        if os.environ.get("AF_TEST_PG_DOWN") == "1":
            sys.stderr.write("psql: server not accepting connections\\n")
            sys.exit(2)
        if os.environ.get("AF_TEST_PG_INITIALLY_DOWN") == "1" and not svc["active"].get("postgresql.service", False):
            sys.stderr.write("psql: server not accepting connections yet\\n")
            sys.exit(2)
        print("1")
        sys.exit(0)

    if "SHOW port" in joined:
        print(expected_port)
        sys.exit(0)

    if "SHOW server_version_num" in joined:
        print(os.environ.get("AF_TEST_PG_SERVER_VERSION_NUM", "160004"))
        sys.exit(0)

    if "SHOW data_directory" in joined:
        print(os.environ.get("AF_TEST_PG_DATA_DIR", str(root / "var/lib/postgresql/16/main")))
        sys.exit(0)

    if "SHOW max_wal_size" in joined:
        print(os.environ.get("AF_TEST_PG_MAX_WAL_SIZE", "1GB"))
        sys.exit(0)

    if "FROM pg_roles" in joined and "rolname = 'bitmagnet'" in joined:
        if "bitmagnet" in state["roles"]:
            print("1")
        sys.exit(0)

    if "FROM pg_database" in joined and "datname = 'bitmagnet'" in joined:
        if "bitmagnet" in state["databases"]:
            print("1")
        sys.exit(0)

    if "SELECT COALESCE((SELECT r.rolname FROM pg_database d JOIN pg_roles r ON d.datdba = r.oid" in stdin_sql:
        m_own = re.search(r"d\\.datname = '([A-Za-z0-9_]+)'.*rolname = '([A-Za-z0-9_]+)'", stdin_sql, re.S)
        dname = m_own.group(1) if m_own else "bitmagnet"
        rname = m_own.group(2) if m_own else "bitmagnet"
        db_entry = state["databases"].get(dname)
        owner = db_entry["owner"] if db_entry else ""
        db_cnt = 1 if db_entry else 0
        role_cnt = 1 if rname in state["roles"] else 0
        other_dbs = sum(1 for k, v in state["databases"].items() if k != dname and v.get("owner") == rname)
        print(f"{{owner}}|{{db_cnt}}|{{role_cnt}}|{{other_dbs}}")
        sys.exit(0)

    if "SELECT (SELECT count(*) FROM pg_database" in stdin_sql:
        m_cnt = re.search(r"datname = '([A-Za-z0-9_]+)'.*rolname = '([A-Za-z0-9_]+)'", stdin_sql)
        dname = m_cnt.group(1) if m_cnt else "bitmagnet"
        rname = m_cnt.group(2) if m_cnt else "bitmagnet"
        cnt = (1 if dname in state["databases"] else 0) + (1 if rname in state["roles"] else 0)
        print(str(cnt))
        sys.exit(0)

    if "CREATE EXTENSION" in stdin_sql.upper() or "CREATE EXTENSION" in joined.upper():
        state.setdefault("create_extension_sql_log", []).append(stdin_sql or joined)

    m_role = re.search(r"CREATE ROLE ([A-Za-z0-9_]+) LOGIN PASSWORD '([^']+)'", stdin_sql)
    if m_role:
        rname, rpass = m_role.group(1), m_role.group(2)
        state.setdefault("create_role_sql_log", []).append(stdin_sql.strip())
        if os.environ.get("AF_TEST_FAILURE") == "create-role-fail":
            sys.stderr.write(f"ERROR: simulated create role failure near PASSWORD '{{rpass}}'\\n")
            sys.exit(1)
        if rname in state["roles"]:
            sys.stderr.write(f'ERROR: role "{{rname}}" already exists\\n')
            sys.exit(1)
        state["roles"][rname] = {{"password": rpass}}

    m_db = re.search(r"CREATE DATABASE ([A-Za-z0-9_]+) OWNER ([A-Za-z0-9_]+)", stdin_sql)
    if m_db:
        dname, owner = m_db.group(1), m_db.group(2)
        state["create_db_sql_log"].append(stdin_sql.strip())
        if dname in state["databases"]:
            sys.stderr.write(f'ERROR: database "{{dname}}" already exists\\n')
            sys.exit(1)
        state["databases"][dname] = {{"owner": owner, "data": "fresh-empty"}}

    if "REVOKE CONNECT ON DATABASE" in stdin_sql or "ALTER SCHEMA public OWNER TO" in stdin_sql:
        state.setdefault("harden_sql_log", []).append(stdin_sql.strip())

    m_drop_db = re.search(r"DROP DATABASE IF EXISTS ([A-Za-z0-9_]+)( WITH \\(FORCE\\))?;", stdin_sql)
    if m_drop_db:
        dname = m_drop_db.group(1)
        state["drop_sql_log"].append(stdin_sql.strip())
        if dname in state["databases"]:
            del state["databases"][dname]
            state["dropped_databases"].append(dname)

    m_drop_role = re.search(r"DROP ROLE IF EXISTS ([A-Za-z0-9_]+);", stdin_sql)
    if m_drop_role:
        rname = m_drop_role.group(1)
        if rname in state["roles"]:
            del state["roles"][rname]
            state["dropped_roles"].append(rname)

    sf.write_text(json.dumps(state, indent=2), encoding="utf-8")
    sys.exit(0)

sys.exit(0)
""",
        )

    def _build_env(self, extra: dict[str, str | None] | None = None) -> dict[str, str]:
        # Hermetic allowlist environment (never inherits host os.environ).
        env: dict[str, str] = {
            "PATH": f"{self.mock_bin}:/usr/local/bin:/usr/bin:/bin",
            "HOME": str(self.root / "home"),
            "LANG": "C.UTF-8",
            "LC_ALL": "C.UTF-8",
            "TMPDIR": str(self.root / "var/tmp"),
            "AF_FIXTURE_ROOT": str(self.root),
            "TEST_ROOT": str(self.root),
            "AF_PROC_ROOT": str(self.proc_root),
            "AF_JOB_SCRATCH_ROOT": str(self.root / "var/tmp/aetherflow-scratch"),
            "AETHERFLOW_MASTER_CREDS_FILE": str(self.root / "var/lib/aetherflow/.master.creds"),
            "AF_READINESS_ATTEMPTS": "2",
            "AF_PG_READY_ATTEMPTS": "2",
            "AF_PG_READY_SLEEP": "0",
        }
        if extra:
            for k, v in extra.items():
                if v is None:
                    env.pop(k, None)
                else:
                    env[k] = v
        return env

    def run_install(self, **extra: str | None) -> subprocess.CompletedProcess[str]:
        script = self.root / "opt/AetherFlow/packages/package/install/installpackage-bitmagnet"
        return subprocess.run(
            ["bash", str(script)],
            env=self._build_env(extra),
            capture_output=True,
            text=True,
            timeout=120,
        )

    def run_remove(self, **extra: str | None) -> subprocess.CompletedProcess[str]:
        script = self.root / "opt/AetherFlow/packages/package/remove/removepackage-bitmagnet"
        return subprocess.run(
            ["bash", str(script)],
            env=self._build_env(extra),
            capture_output=True,
            text=True,
            timeout=120,
        )

    def read_env_map(self) -> dict[str, str]:
        cfg = self.root / "etc/bitmagnet/bitmagnet.env"
        out: dict[str, str] = {}
        for line in cfg.read_text(encoding="utf-8").splitlines():
            s = line.strip()
            if s and not s.startswith("#") and "=" in s:
                k, v = s.split("=", 1)
                out[k.strip()] = v.strip()
        return out

    def read_db_password(self) -> str:
        cfg = self.read_env_map()
        if "POSTGRES_PASSWORD" in cfg:
            return cfg["POSTGRES_PASSWORD"]
        dsn = cfg.get("POSTGRES_DSN", "")
        parsed = urllib.parse.urlsplit(dsn)
        return urllib.parse.unquote(parsed.password or "")

    def install_log(self) -> str:
        p = self.root / "var/log/aetherflow/install-bitmagnet.log"
        return p.read_text(encoding="utf-8") if p.exists() else ""

    def remove_log(self) -> str:
        p = self.root / "var/log/aetherflow/remove-bitmagnet.log"
        return p.read_text(encoding="utf-8") if p.exists() else ""


@unittest.skipUnless(os.name == "posix" and shutil.which("bash"), "Requires Linux Bash")
class BitmagnetInstallerTests(unittest.TestCase):
    def setUp(self) -> None:
        self.fx = BitmagnetFixture()
        self.addCleanup(self.fx.cleanup)

    def test_scram_sha256_rfc7677_test_vector(self) -> None:
        # RFC 7677 Section 3 known test vector: password="pencil", salt="W22ZaJ0SNY7soEsUEjb6gQ==", iterations=4096
        salt = base64.b64decode("W22ZaJ0SNY7soEsUEjb6gQ==")
        verifier = _compute_scram_sha256_verifier("pencil", salt, 4096)
        prefix, iter_salt, keys = verifier.split("$")
        self.assertEqual(prefix, "SCRAM-SHA-256")
        self.assertEqual(iter_salt, "4096:W22ZaJ0SNY7soEsUEjb6gQ==")
        stored_b64, server_b64 = keys.split(":")
        stored_key = base64.b64decode(stored_b64)
        server_key = base64.b64decode(server_b64)

        # Verify against the exact RFC 7677 Section 3 ClientProof and ServerSignature
        auth_msg = (
            b"n=user,r=rOprNGfwEbeRWgbNEkqO,"
            b"r=rOprNGfwEbeRWgbNEkqO%hvYDpWUa2RaTCAfuxFIlj)hNlF$k0,s=W22ZaJ0SNY7soEsUEjb6gQ==,i=4096,"
            b"c=biws,r=rOprNGfwEbeRWgbNEkqO%hvYDpWUa2RaTCAfuxFIlj)hNlF$k0"
        )
        salted = hashlib.pbkdf2_hmac("sha256", b"pencil", salt, 4096)
        client_key = hmac.new(salted, b"Client Key", hashlib.sha256).digest()
        client_sig = hmac.new(stored_key, auth_msg, hashlib.sha256).digest()
        client_proof = bytes(a ^ b for a, b in zip(client_key, client_sig))
        server_sig = hmac.new(server_key, auth_msg, hashlib.sha256).digest()
        self.assertEqual(
            base64.b64encode(client_proof).decode("ascii"),
            "dHzbZapWIk4jUhN+Ute9ytag9zjfMHgsqmmiz7AndVQ=",
        )
        self.assertEqual(
            base64.b64encode(server_sig).decode("ascii"),
            "6rriTRBi23WpRR/wtup+mMhUZUn/dB5nLTJRsjl95G4=",
        )

    def test_fresh_install_defaults_unit_config_checksum_pg_and_firewall(self) -> None:
        res = self.fx.run_install()
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)

        self.assertIn("[PROGRESS:10]", res.stdout)
        self.assertIn("[PROGRESS:100]", res.stdout)

        # Binary, receipt, lock
        binary = self.fx.root / "opt/bitmagnet/bitmagnet"
        self.assertTrue(binary.is_file())
        self.assertIn("bitmagnet-0.10.0-x86_64", binary.read_text(encoding="utf-8"))
        version_file = self.fx.root / "opt/bitmagnet/.af-version"
        self.assertEqual(version_file.read_text(encoding="utf-8").strip(), "0.10.0")
        self.assertEqual(stat.S_IMODE(version_file.stat().st_mode), 0o644)
        self.assertTrue((self.fx.root / "install/.bitmagnet.lock").is_file())

        # Readiness probe occurred BEFORE lock was written
        probes = [
            json.loads(line)
            for line in self.fx.readiness_probes_log.read_text(encoding="utf-8").splitlines()
            if line.strip()
        ]
        self.assertTrue(probes)
        self.assertEqual(probes[0]["url"], "http://127.0.0.1:8453/webui/")
        self.assertFalse(probes[0]["lock_existed"])

        # Finding 6: /etc/bitmagnet/bitmagnet.env is root:root 0600; /etc/bitmagnet is root:root 0700
        env_dir = self.fx.root / "etc/bitmagnet"
        env_path = env_dir / "bitmagnet.env"
        self.assertEqual(stat.S_IMODE(env_dir.stat().st_mode), 0o700)
        self.assertEqual(stat.S_IMODE(env_path.stat().st_mode), 0o600)
        chown_log = self.fx.chown_log.read_text(encoding="utf-8")
        self.assertNotIn("root:bitmagnet", chown_log)
        self.assertIn(f"root:root {env_path}", chown_log)
        self.assertIn(f"root:root {env_dir}", chown_log)

        cfg = self.fx.read_env_map()
        self.assertEqual(cfg["HTTP_SERVER_LOCAL_ADDRESS"], "127.0.0.1:8453")
        self.assertEqual(cfg["DHT_SERVER_PORT"], "3334")
        self.assertEqual(cfg["BITMAGNET_DHT_CRAWLER_ENABLED"], "true")
        # Finding 5: Fresh installs write POSTGRES_DSN only (no redundant split POSTGRES_* fields)
        for split_key in (
            "POSTGRES_HOST",
            "POSTGRES_PORT",
            "POSTGRES_NAME",
            "POSTGRES_USER",
            "POSTGRES_PASSWORD",
            "POSTGRES_SSL_MODE",
        ):
            self.assertNotIn(split_key, cfg)
        db_pass = self.fx.read_db_password()
        self.assertEqual(len(db_pass), 64)
        self.assertEqual(
            cfg["POSTGRES_DSN"],
            f"postgres://bitmagnet:{db_pass}@127.0.0.1:5432/bitmagnet?sslmode=disable",
        )
        # write_lock must see lock fd 9 closed
        self.assertEqual((self.fx.root / "write-lock-fd9.txt").read_text(encoding="utf-8").strip(), "closed")
        schema_file = self.fx.root / "etc/bitmagnet/.af-schema-version"
        self.assertTrue(schema_file.is_file())
        self.assertEqual(stat.S_IMODE(schema_file.stat().st_mode), 0o600)
        self.assertEqual(schema_file.read_text(encoding="utf-8").strip(), "20250217000000")

        # Secret must never appear in stdout, stderr, logfile, or command argv
        install_log = self.fx.install_log()
        commands_raw = self.fx.commands_log.read_text(encoding="utf-8")
        for blob in (res.stdout, res.stderr, install_log, commands_raw):
            self.assertNotIn(db_pass, blob)

        # Finding 11: PostgreSQL role received SCRAM-SHA-256 verifier (not plaintext)
        pg = self.fx.pg_state()
        self.assertIn("bitmagnet", pg["databases"])
        self.assertEqual(pg["databases"]["bitmagnet"]["owner"], "bitmagnet")
        self.assertIn("bitmagnet", pg["roles"])
        stored_verifier = pg["roles"]["bitmagnet"]["password"]
        self.assertNotEqual(stored_verifier, db_pass)
        self.assertTrue(stored_verifier.startswith("SCRAM-SHA-256$4096:"), stored_verifier)
        # Recompute verifier from db_pass and verifier's salt
        prefix, iter_salt, keys = stored_verifier.split("$")
        self.assertEqual(prefix, "SCRAM-SHA-256")
        iters_str, salt_b64 = iter_salt.split(":")
        self.assertEqual(iters_str, "4096")
        salt = base64.b64decode(salt_b64)
        self.assertEqual(len(salt), 16)
        self.assertEqual(_compute_scram_sha256_verifier(db_pass, salt, 4096), stored_verifier)

        # Finding 5 & 16: No CREATE EXTENSION as postgres; DB & public schema hardened as owner
        self.assertEqual(pg["create_extension_sql_log"], [])
        harden_sql = "\n".join(pg["harden_sql_log"])
        self.assertIn("ALTER SCHEMA public OWNER TO bitmagnet;", harden_sql)
        self.assertIn("SET ROLE bitmagnet;", harden_sql)
        self.assertIn("REVOKE CONNECT ON DATABASE bitmagnet FROM PUBLIC;", harden_sql)
        self.assertIn("REVOKE CREATE ON SCHEMA public FROM PUBLIC;", harden_sql)

        # Ownership provenance record
        owner_file = self.fx.root / "opt/AetherFlow/logs/bitmagnet_database_owner.json"
        self.assertTrue(owner_file.is_file())
        self.assertEqual(stat.S_IMODE(owner_file.stat().st_mode), 0o600)
        owner = json.loads(owner_file.read_text(encoding="utf-8"))
        self.assertEqual(owner["application"], "bitmagnet")
        self.assertEqual(owner["database"], "bitmagnet")
        self.assertEqual(owner["username"], "bitmagnet")
        self.assertEqual(owner["password_sha256"], hashlib.sha256(db_pass.encode("utf-8")).hexdigest())

        # Systemd unit content, hardening, local PG ordering, and Finding 17 resource controls
        unit_text = (self.fx.root / "etc/systemd/system/af-bitmagnet.service").read_text(encoding="utf-8")
        self.assertIn("After=network-online.target postgresql.service", unit_text)
        self.assertIn("Wants=network-online.target postgresql.service", unit_text)
        self.assertIn("User=bitmagnet", unit_text)
        self.assertIn("Group=bitmagnet", unit_text)
        self.assertIn(f"EnvironmentFile={self.fx.root}/etc/bitmagnet/bitmagnet.env", unit_text)
        self.assertIn(
            f"ExecStart={self.fx.root}/opt/bitmagnet/bitmagnet worker run --keys=http_server --keys=queue_server --keys=dht_crawler",
            unit_text,
        )
        self.assertIn("Nice=10", unit_text)
        self.assertIn("CPUWeight=50", unit_text)
        self.assertIn("IOWeight=50", unit_text)
        self.assertIn("NoNewPrivileges=yes", unit_text)
        self.assertIn("ProtectSystem=strict", unit_text)
        self.assertIn("ProtectHome=yes", unit_text)
        self.assertIn("PrivateTmp=yes", unit_text)
        self.assertIn(f"ReadWritePaths={self.fx.root}/var/lib/bitmagnet", unit_text)

        # Firewall rules opened for 3334/tcp and 3334/udp (IPv4 + IPv6) with AetherFlow: bitmagnet tag
        ufw_rules = self.fx.ufw_state()["rules"]
        bm_specs = {(r["to"], r["v6"]) for r in ufw_rules if r.get("comment") == "AetherFlow: bitmagnet"}
        self.assertEqual(bm_specs, {("3334/tcp", False), ("3334/tcp", True), ("3334/udp", False), ("3334/udp", True)})
        self.assertTrue(any(r["to"] == "22/tcp" and r.get("comment") == "SSH" for r in ufw_rules))

        # Private download temp dir cleaned up
        self.assertEqual(list((self.fx.root / "var/tmp/aetherflow-scratch").glob("bitmagnet-dl-*")), [])

    def test_update_preserves_data_secrets_and_port_rules_and_skips_same_version_backup(self) -> None:
        res1 = self.fx.run_install(AF_APP_PORT="9453")
        self.assertEqual(res1.returncode, 0, res1.stdout + res1.stderr)
        orig_pass = self.fx.read_db_password()

        env_path = self.fx.root / "etc/bitmagnet/bitmagnet.env"
        with env_path.open("a", encoding="utf-8") as fh:
            fh.write("TMDB_API_KEY=operator-tmdb-key-123\n")
            fh.write("DHT_CRAWLER_SCALING_FACTOR=3\n")
        data_marker = self.fx.root / "var/lib/bitmagnet/operator-note.txt"
        data_marker.write_text("keep-me\n", encoding="utf-8")

        # Update to 0.10.1 WITHOUT AF_APP_PORT: must preserve port 9453 AND dump DB!
        res2 = self.fx.run_install(AF_PACKAGE_ACTION="update", AF_TEST_LATEST_VERSION="0.10.1")
        self.assertEqual(res2.returncode, 0, res2.stdout + res2.stderr)
        self.assertEqual((self.fx.root / "opt/bitmagnet/.af-version").read_text(encoding="utf-8").strip(), "0.10.1")
        self.assertEqual(stat.S_IMODE(env_path.stat().st_mode), 0o600)
        updated_cfg = self.fx.read_env_map()
        self.assertEqual(updated_cfg["HTTP_SERVER_LOCAL_ADDRESS"], "127.0.0.1:9453")
        self.assertEqual(self.fx.read_db_password(), orig_pass)
        self.assertEqual(updated_cfg["TMDB_API_KEY"], "operator-tmdb-key-123")
        self.assertEqual(updated_cfg["DHT_CRAWLER_SCALING_FACTOR"], "3")
        self.assertEqual(data_marker.read_text(encoding="utf-8"), "keep-me\n")

        pg = self.fx.pg_state()
        self.assertEqual(pg["dumped_databases"], ["bitmagnet"])
        self.assertEqual(pg["pg_stops"], 0)

        # Finding 2a: Same-version update (0.10.1 -> 0.10.1) WITH explicit AF_APP_PORT=9454 applies port & skips pg_dump!
        res3 = self.fx.run_install(AF_PACKAGE_ACTION="update", AF_TEST_LATEST_VERSION="0.10.1", AF_APP_PORT="9454")
        self.assertEqual(res3.returncode, 0, res3.stdout + res3.stderr)
        self.assertEqual(self.fx.read_env_map()["HTTP_SERVER_LOCAL_ADDRESS"], "127.0.0.1:9454")
        self.assertEqual(self.fx.pg_state()["dumped_databases"], ["bitmagnet"])

    def test_pre_update_backup_disk_space_check_refuses_before_stopping_service(self) -> None:
        res1 = self.fx.run_install()
        self.assertEqual(res1.returncode, 0, res1.stdout + res1.stderr)
        stops_before = len(self.fx.svc_state().get("units_stopped", []))

        # Case 1: Insufficient free space on /opt backup location (100 MiB DB -> needs >264 MiB; only 100 MiB free)
        res_low_opt = self.fx.run_install(
            AF_PACKAGE_ACTION="update",
            AF_TEST_LATEST_VERSION="0.10.1",
            AF_TEST_PG_DB_SIZE_BYTES=str(100 * 1024 * 1024),
            AF_TEST_DF_BACKUP_AVAIL_KB=str(100 * 1024),
        )
        self.assertNotEqual(res_low_opt.returncode, 0)
        self.assertIn("Insufficient free disk space", res_low_opt.stdout + res_low_opt.stderr)
        # Service was NEVER stopped and remains active on 0.10.0!
        self.assertEqual(len(self.fx.svc_state().get("units_stopped", [])), stops_before)
        self.assertTrue(self.fx.svc_state()["active"].get("af-bitmagnet.service"))
        self.assertEqual((self.fx.root / "opt/bitmagnet/.af-version").read_text(encoding="utf-8").strip(), "0.10.0")

        # Case 2: Sufficient /opt space, but insufficient free space on local PostgreSQL data_directory
        res_low_pg = self.fx.run_install(
            AF_PACKAGE_ACTION="update",
            AF_TEST_LATEST_VERSION="0.10.1",
            AF_TEST_PG_DB_SIZE_BYTES=str(100 * 1024 * 1024),
            AF_TEST_DF_BACKUP_AVAIL_KB=str(500 * 1024),
            AF_TEST_DF_PG_AVAIL_KB=str(100 * 1024),
        )
        self.assertNotEqual(res_low_pg.returncode, 0)
        self.assertIn("PostgreSQL data directory", res_low_pg.stdout + res_low_pg.stderr)
        self.assertEqual(len(self.fx.svc_state().get("units_stopped", [])), stops_before)
        self.assertTrue(self.fx.svc_state()["active"].get("af-bitmagnet.service"))

    def test_pre_update_retains_at_most_one_database_dump(self) -> None:
        self.fx.publish_release("0.10.2")
        self.assertEqual(self.fx.run_install().returncode, 0)
        self.assertEqual(
            self.fx.run_install(AF_PACKAGE_ACTION="update", AF_TEST_LATEST_VERSION="0.10.1").returncode, 0
        )
        self.assertEqual(
            self.fx.run_install(AF_PACKAGE_ACTION="update", AF_TEST_LATEST_VERSION="0.10.2").returncode, 0
        )
        db_dumps = [
            p for p in (self.fx.root / "opt").glob("bitmagnet.af-backup.*/database") if p.is_dir()
        ]
        self.assertEqual(len(db_dumps), 1)

    def test_listener_ownership_foreign_before_after_and_dual(self) -> None:
        # Case 1: Foreign process already listening on 8453 BEFORE start (fresh install)
        self.fx.add_foreign_listener(8453, addr="127.0.0.1", pid=9999, inode=99991)
        res_before = self.fx.run_install()
        self.assertNotEqual(res_before.returncode, 0)
        self.assertIn("foreign process is already listening on port 8453", res_before.stdout + res_before.stderr)
        self.assertFalse((self.fx.root / "install/.bitmagnet.lock").exists())
        self.assertFalse((self.fx.root / "opt/bitmagnet/.af-version").exists())
        self.assertEqual(
            [r for r in self.fx.ufw_state()["rules"] if r.get("comment") == "AetherFlow: bitmagnet"],
            [],
        )
        self.assertNotIn("bitmagnet", self.fx.pg_state()["databases"])
        self.fx.clear_foreign_listeners()

        # Case 2: Foreign process owns port AFTER start (fresh install -> rolls back DB, unit, no lock/firewall)
        res_after = self.fx.run_install(AF_TEST_FAILURE="foreign-after-start")
        self.assertNotEqual(res_after.returncode, 0)
        self.assertIn("not exclusively owned", res_after.stdout + res_after.stderr)
        self.assertFalse((self.fx.root / "install/.bitmagnet.lock").exists())
        self.assertFalse((self.fx.root / "opt/bitmagnet").exists())
        self.assertNotIn("bitmagnet", self.fx.pg_state()["databases"])
        self.assertEqual(
            [r for r in self.fx.ufw_state()["rules"] if r.get("comment") == "AetherFlow: bitmagnet"],
            [],
        )

        # Case 3: Dual listener (bitmagnet + rogue PID both listening on 8453) AFTER start -> fails closed + rollback
        res_dual = self.fx.run_install(AF_TEST_FAILURE="dual-listener-after-start")
        self.assertNotEqual(res_dual.returncode, 0)
        self.assertIn("not exclusively owned", res_dual.stdout + res_dual.stderr)
        self.assertFalse((self.fx.root / "install/.bitmagnet.lock").exists())
        self.assertEqual(
            [r for r in self.fx.ufw_state()["rules"] if r.get("comment") == "AetherFlow: bitmagnet"],
            [],
        )

        # Case 4: Clean install, then foreign process grabs port between stop and start on update -> rolls back to 0.10.0
        self.assertEqual(self.fx.run_install().returncode, 0)
        res_race = self.fx.run_install(
            AF_PACKAGE_ACTION="update",
            AF_TEST_LATEST_VERSION="0.10.1",
            AF_TEST_FAILURE="foreign-between-stop-and-start",
        )
        self.assertNotEqual(res_race.returncode, 0)
        self.assertIn("foreign process is already listening on port 8453", res_race.stdout + res_race.stderr)
        self.assertEqual((self.fx.root / "opt/bitmagnet/.af-version").read_text(encoding="utf-8").strip(), "0.10.0")

    def test_reinstall_and_dht_port_and_crawler_toggle(self) -> None:
        res1 = self.fx.run_install()
        self.assertEqual(res1.returncode, 0, res1.stdout + res1.stderr)
        orig_pass = self.fx.read_db_password()

        res2 = self.fx.run_install(AF_PACKAGE_ACTION="reinstall", AF_BITMAGNET_DHT_PORT="3340")
        self.assertEqual(res2.returncode, 0, res2.stdout + res2.stderr)
        self.assertEqual(self.fx.read_db_password(), orig_pass)
        self.assertEqual(self.fx.read_env_map()["DHT_SERVER_PORT"], "3340")
        # Same-version reinstall skips pg_dump
        self.assertEqual(self.fx.pg_state()["dumped_databases"], [])
        bm_specs = {
            (r["to"], r["v6"])
            for r in self.fx.ufw_state()["rules"]
            if r.get("comment") == "AetherFlow: bitmagnet"
        }
        self.assertEqual(bm_specs, {("3340/tcp", False), ("3340/tcp", True), ("3340/udp", False), ("3340/udp", True)})

        res3 = self.fx.run_install(AF_PACKAGE_ACTION="reinstall", AF_BITMAGNET_DHT_CRAWLER="false")
        self.assertEqual(res3.returncode, 0, res3.stdout + res3.stderr)
        unit_text = (self.fx.root / "etc/systemd/system/af-bitmagnet.service").read_text(encoding="utf-8")
        self.assertIn("--keys=http_server --keys=queue_server", unit_text)
        self.assertNotIn("--keys=dht_crawler", unit_text)
        bm_rules = [r for r in self.fx.ufw_state()["rules"] if r.get("comment") == "AetherFlow: bitmagnet"]
        self.assertEqual(bm_rules, [])

    def test_remover_dsn_fail_closed_and_parse_libpq_kv_tightening(self) -> None:
        self.assertEqual(self.fx.run_install().returncode, 0)
        db_pass = self.fx.read_db_password()
        env_path = self.fx.root / "etc/bitmagnet/bitmagnet.env"

        unsafe_dsns = [
            (
                f"POSTGRES_DSN=postgres://bitmagnet:{db_pass}@127.0.0.1:5432/bitmagnet?hostaddr=10.0.0.5\n",
                "hostaddr",
            ),
            (
                f"POSTGRES_DSN=postgres://bitmagnet:{db_pass}@127.0.0.1:5432/bitmagnet?host=db.remote&dbname=prod\n",
                "host override",
            ),
            (
                f"POSTGRES_DSN=postgres://bitmagnet:{db_pass}@127.0.0.1:5432/bitmagnet?host=&dbname=\n",
                "Empty POSTGRES_DSN query parameter",
            ),
            (
                f"POSTGRES_DSN=host=127.0.0.1 port=5432 dbname=bitmagnet user=bitmagnet password={db_pass} hostaddr=10.0.0.5\n",
                "hostaddr",
            ),
            (
                f"POSTGRES_DSN=host='127.0.0.1'extra port=5432 dbname=bitmagnet user=bitmagnet password={db_pass}\n",
                "trailing characters",
            ),
            (
                f"POSTGRES_DSN=host=127.0.0.1'extra port=5432 dbname=bitmagnet user=bitmagnet password={db_pass}\n",
                "Unescaped single quote",
            ),
            (
                f"POSTGRES_HOST=127.0.0.1\nPOSTGRES_PORT=5432\nPOSTGRES_NAME=bitmagnet\nPOSTGRES_USER=bitmagnet\nPOSTGRES_PASSWORD={db_pass}\nPOSTGRES_SSL_CERT_PATH=/etc/ssl/client.crt\n",
                "POSTGRES_SSL_CERT_PATH",
            ),
        ]

        for body, expected_reason in unsafe_dsns:
            env_path.write_text("# bitmagnet configuration (AetherFlow Managed)\n" + body, encoding="utf-8")
            env_path.chmod(0o600)
            rem = self.fx.run_remove(DELETE_DATA="true")
            self.assertNotEqual(rem.returncode, 0, f"Expected remover refusal for {body!r}")
            self.assertIn(expected_reason.lower(), (rem.stdout + rem.stderr).lower())
            # Local DB must NOT be dropped!
            self.assertIn("bitmagnet", self.fx.pg_state()["databases"])

        # Also verify installer rejects tightened parse_libpq_kv errors before mutating state
        for bad_kv, expected_reason in (
            (f"POSTGRES_DSN=host='127.0.0.1'junk port=5432 dbname=bitmagnet user=bitmagnet password={db_pass}\n", "trailing characters"),
            (f"POSTGRES_DSN=host=127.0.0.1'junk port=5432 dbname=bitmagnet user=bitmagnet password={db_pass}\n", "unescaped single quote"),
        ):
            env_path.write_text("# bitmagnet configuration (AetherFlow Managed)\n" + bad_kv, encoding="utf-8")
            res = self.fx.run_install(AF_PACKAGE_ACTION="update")
            self.assertNotEqual(res.returncode, 0)
            self.assertIn(expected_reason.lower(), (res.stdout + res.stderr).lower())

    def test_yaml_config_and_extra_config_files_fail_closed(self) -> None:
        self.assertEqual(self.fx.run_install().returncode, 0)
        env_path = self.fx.root / "etc/bitmagnet/bitmagnet.env"
        orig_env = env_path.read_text(encoding="utf-8")

        # 1. EXTRA_CONFIG_FILES in bitmagnet.env fails closed in installer AND remover
        env_path.write_text(orig_env + "EXTRA_CONFIG_FILES=/tmp/extra.yml\n", encoding="utf-8")
        res_ins = self.fx.run_install(AF_PACKAGE_ACTION="reinstall")
        self.assertNotEqual(res_ins.returncode, 0)
        self.assertIn("EXTRA_CONFIG_FILES", res_ins.stdout + res_ins.stderr)
        res_rem = self.fx.run_remove(DELETE_DATA="true")
        self.assertNotEqual(res_rem.returncode, 0)
        self.assertIn("EXTRA_CONFIG_FILES", res_rem.stdout + res_rem.stderr)
        self.assertIn("bitmagnet", self.fx.pg_state()["databases"])
        env_path.write_text(orig_env, encoding="utf-8")

        # 2. postgres: block in /var/lib/bitmagnet/config.yml fails closed in installer & remover
        yml1 = self.fx.root / "var/lib/bitmagnet/config.yml"
        yml1.write_text("postgres:\n  dsn: postgres://other:pw@10.0.0.9:5432/other\n", encoding="utf-8")
        res_yml1 = self.fx.run_install(AF_PACKAGE_ACTION="reinstall")
        self.assertNotEqual(res_yml1.returncode, 0)
        self.assertIn("postgres:", res_yml1.stdout + res_yml1.stderr)
        res_rem1 = self.fx.run_remove(DELETE_DATA="true")
        self.assertNotEqual(res_rem1.returncode, 0)
        self.assertIn("postgres:", res_rem1.stdout + res_rem1.stderr)
        self.assertIn("bitmagnet", self.fx.pg_state()["databases"])
        yml1.unlink()

        # 3. postgres: block in $HOME/.config/bitmagnet/config.yml fails closed in installer & remover
        yml2 = self.fx.root / "var/lib/bitmagnet/.config/bitmagnet/config.yml"
        yml2.parent.mkdir(parents=True, exist_ok=True)
        yml2.write_text("postgres:\n  host: 10.0.0.9\n", encoding="utf-8")
        res_yml2 = self.fx.run_install(AF_PACKAGE_ACTION="reinstall")
        self.assertNotEqual(res_yml2.returncode, 0)
        self.assertIn("postgres:", res_yml2.stdout + res_yml2.stderr)
        res_rem2 = self.fx.run_remove(DELETE_DATA="true")
        self.assertNotEqual(res_rem2.returncode, 0)
        self.assertIn("postgres:", res_rem2.stdout + res_rem2.stderr)
        yml2.unlink()

        # 4. http_server: and dht_server: overrides in config.yml fail closed in installer
        for block in ("http_server:\n  local_address: 0.0.0.0:9999\n", "dht_server:\n  port: 4444\n"):
            yml1.write_text(block, encoding="utf-8")
            res_blk = self.fx.run_install(AF_PACKAGE_ACTION="reinstall")
            self.assertNotEqual(res_blk.returncode, 0)
            self.assertIn("override", res_blk.stdout + res_blk.stderr)
        yml1.unlink()

        # 5. Benign non-conflicting config.yml (tmdb only) succeeds
        yml1.write_text("tmdb:\n  enabled: false\n", encoding="utf-8")
        res_ok = self.fx.run_install(AF_PACKAGE_ACTION="reinstall")
        self.assertEqual(res_ok.returncode, 0, res_ok.stdout + res_ok.stderr)

    def test_postgresql_below_13_refused_fresh_and_retained(self) -> None:
        # Fresh install against PG 12 (120018) refused BEFORE creating role/DB or staging
        res_fresh = self.fx.run_install(AF_TEST_PG_SERVER_VERSION_NUM="120018")
        self.assertNotEqual(res_fresh.returncode, 0)
        self.assertIn("PostgreSQL 13 or newer", res_fresh.stdout + res_fresh.stderr)
        self.assertNotIn("bitmagnet", self.fx.pg_state()["roles"])
        self.assertNotIn("bitmagnet", self.fx.pg_state()["databases"])
        self.assertFalse((self.fx.root / "opt/bitmagnet").exists())

        # Retained-config update against PG 12 refused BEFORE stopping service or staging
        self.assertEqual(self.fx.run_install().returncode, 0)
        stops_before = len(self.fx.svc_state().get("units_stopped", []))
        res_upd = self.fx.run_install(
            AF_PACKAGE_ACTION="update",
            AF_TEST_LATEST_VERSION="0.10.1",
            AF_TEST_PG_SERVER_VERSION_NUM="120018",
        )
        self.assertNotEqual(res_upd.returncode, 0)
        self.assertIn("PostgreSQL 13 or newer", res_upd.stdout + res_upd.stderr)
        self.assertEqual(len(self.fx.svc_state().get("units_stopped", [])), stops_before)
        self.assertEqual((self.fx.root / "opt/bitmagnet/.af-version").read_text(encoding="utf-8").strip(), "0.10.0")

    def test_invalid_operator_env_values_fail_closed(self) -> None:
        self.assertEqual(self.fx.run_install().returncode, 0)
        env_path = self.fx.root / "etc/bitmagnet/bitmagnet.env"
        orig_env = env_path.read_text(encoding="utf-8")

        cases = [
            ("BITMAGNET_DHT_CRAWLER_ENABLED=true", "BITMAGNET_DHT_CRAWLER_ENABLED=disabled", "BITMAGNET_DHT_CRAWLER_ENABLED"),
            ("BITMAGNET_DHT_CRAWLER_ENABLED=true", "BITMAGNET_DHT_CRAWLER_ENABLED=flase", "BITMAGNET_DHT_CRAWLER_ENABLED"),
            ("DHT_SERVER_PORT=3334", "DHT_SERVER_PORT=0", "DHT_SERVER_PORT"),
            ("DHT_SERVER_PORT=3334", "DHT_SERVER_PORT=70000", "DHT_SERVER_PORT"),
            ("HTTP_SERVER_LOCAL_ADDRESS=127.0.0.1:8453", "HTTP_SERVER_LOCAL_ADDRESS=garbage", "HTTP_SERVER_LOCAL_ADDRESS"),
            ("HTTP_SERVER_LOCAL_ADDRESS=127.0.0.1:8453", "HTTP_SERVER_LOCAL_ADDRESS=127.0.0.1:0", "HTTP_SERVER_LOCAL_ADDRESS"),
        ]
        for old_line, new_line, expected_key in cases:
            self.assertIn(old_line, orig_env)
            env_path.write_text(orig_env.replace(old_line, new_line), encoding="utf-8")
            self.fx.commands_log.unlink(missing_ok=True)
            res = self.fx.run_install(AF_PACKAGE_ACTION="reinstall")
            self.assertNotEqual(res.returncode, 0, f"Expected fail closed for {new_line}")
            self.assertIn(expected_key, res.stdout + res.stderr)
            # Failed before mutating host state (no apt-get, systemctl, ufw invoked)
            self.assertEqual(self.fx.commands(), [])

    def test_non_loopback_bind_refused_unless_opt_in_with_warning(self) -> None:
        # 1. AF_BIND_ADDRESS=0.0.0.0 refused without AF_BITMAGNET_ALLOW_PUBLIC_BIND=1
        res_pub = self.fx.run_install(AF_BIND_ADDRESS="0.0.0.0")
        self.assertNotEqual(res_pub.returncode, 0)
        self.assertIn("non-loopback", (res_pub.stdout + res_pub.stderr).lower())
        self.assertIn("/graphql", res_pub.stdout + res_pub.stderr)
        self.assertEqual(self.fx.commands(), [])

        # 2. Specific non-loopback IP (192.168.1.50) refused both WITHOUT and WITH AF_BITMAGNET_ALLOW_PUBLIC_BIND=1
        res_lan = self.fx.run_install(AF_BIND_ADDRESS="192.168.1.50")
        self.assertNotEqual(res_lan.returncode, 0)
        self.assertIn("specific non-loopback", (res_lan.stdout + res_lan.stderr).lower())
        self.assertIn("502", res_lan.stdout + res_lan.stderr)

        res_lan_opt = self.fx.run_install(AF_BIND_ADDRESS="192.168.1.50", AF_BITMAGNET_ALLOW_PUBLIC_BIND="1")
        self.assertNotEqual(res_lan_opt.returncode, 0)
        self.assertIn("specific non-loopback", (res_lan_opt.stdout + res_lan_opt.stderr).lower())

        # 3. Non-127.0.0.1 loopback addresses (::1, 127.0.0.2) refused (gateway always proxies to 127.0.0.1)
        for bad_loopback in ("::1", "[::1]", "127.0.0.2"):
            res_lb = self.fx.run_install(AF_BIND_ADDRESS=bad_loopback)
            self.assertNotEqual(res_lb.returncode, 0, f"Expected refusal for {bad_loopback}")
            self.assertIn("127.0.0.1", res_lb.stdout + res_lb.stderr)

        # 4. Wildcard 0.0.0.0 WITH AF_BITMAGNET_ALLOW_PUBLIC_BIND=1 succeeds + print_warn + persists 0600 marker
        res_allow = self.fx.run_install(AF_BIND_ADDRESS="0.0.0.0", AF_BITMAGNET_ALLOW_PUBLIC_BIND="1")
        self.assertEqual(res_allow.returncode, 0, res_allow.stdout + res_allow.stderr)
        combined = res_allow.stdout + res_allow.stderr
        self.assertIn("/graphql", combined)
        self.assertIn("/import", combined)
        self.assertIn("/debug/pprof", combined)
        self.assertEqual(self.fx.read_env_map()["HTTP_SERVER_LOCAL_ADDRESS"], "0.0.0.0:8453")
        marker = self.fx.root / "etc/bitmagnet/.af-allow-public-bind"
        self.assertTrue(marker.is_file())
        self.assertEqual(stat.S_IMODE(marker.stat().st_mode), 0o600)
        self.assertEqual(marker.read_text(encoding="utf-8").strip(), "1")

        # 5. Later runner reinstall/update WITHOUT AF_BITMAGNET_ALLOW_PUBLIC_BIND honours persisted marker
        res_persisted = self.fx.run_install(AF_PACKAGE_ACTION="reinstall")
        self.assertEqual(res_persisted.returncode, 0, res_persisted.stdout + res_persisted.stderr)
        self.assertIn(".af-allow-public-bind", res_persisted.stdout + res_persisted.stderr)
        self.assertEqual(self.fx.read_env_map()["HTTP_SERVER_LOCAL_ADDRESS"], "0.0.0.0:8453")
        self.assertTrue(marker.is_file())

        # 5b. Returning to 127.0.0.1 REMOVES the persisted marker
        res_back_lb = self.fx.run_install(AF_PACKAGE_ACTION="reinstall", AF_BIND_ADDRESS="127.0.0.1")
        self.assertEqual(res_back_lb.returncode, 0, res_back_lb.stdout + res_back_lb.stderr)
        self.assertEqual(self.fx.read_env_map()["HTTP_SERVER_LOCAL_ADDRESS"], "127.0.0.1:8453")
        self.assertFalse(marker.exists())

        # 6. Manually editing bitmagnet.env to wildcard 0.0.0.0 or :8453 WITHOUT marker is refused on reinstall
        env_path = self.fx.root / "etc/bitmagnet/bitmagnet.env"
        env_path.write_text(
            env_path.read_text(encoding="utf-8").replace("HTTP_SERVER_LOCAL_ADDRESS=127.0.0.1:8453", "HTTP_SERVER_LOCAL_ADDRESS=0.0.0.0:8453"),
            encoding="utf-8",
        )
        res_ret_refuse = self.fx.run_install(AF_PACKAGE_ACTION="reinstall")
        self.assertNotEqual(res_ret_refuse.returncode, 0)
        self.assertIn("non-loopback", (res_ret_refuse.stdout + res_ret_refuse.stderr).lower())

        env_path.write_text(
            env_path.read_text(encoding="utf-8").replace("HTTP_SERVER_LOCAL_ADDRESS=0.0.0.0:8453", "HTTP_SERVER_LOCAL_ADDRESS=:8453"),
            encoding="utf-8",
        )
        res_colon = self.fx.run_install(AF_PACKAGE_ACTION="reinstall")
        self.assertNotEqual(res_colon.returncode, 0)
        self.assertIn("non-loopback", (res_colon.stdout + res_colon.stderr).lower())

        # 7. Dual-stack wildcard :: refused without opt-in, allowed WITH AF_BITMAGNET_ALLOW_PUBLIC_BIND=1 (and probes 127.0.0.1)
        res_v6_wild_no = self.fx.run_install(AF_PACKAGE_ACTION="reinstall", AF_BIND_ADDRESS="::")
        self.assertNotEqual(res_v6_wild_no.returncode, 0)
        self.assertIn("non-loopback", (res_v6_wild_no.stdout + res_v6_wild_no.stderr).lower())

        self.fx.readiness_probes_log.unlink(missing_ok=True)
        res_v6_wild_ok = self.fx.run_install(
            AF_PACKAGE_ACTION="reinstall",
            AF_BIND_ADDRESS="::",
            AF_BITMAGNET_ALLOW_PUBLIC_BIND="1",
        )
        self.assertEqual(res_v6_wild_ok.returncode, 0, res_v6_wild_ok.stdout + res_v6_wild_ok.stderr)
        self.assertEqual(self.fx.read_env_map()["HTTP_SERVER_LOCAL_ADDRESS"], "[::]:8453")
        self.assertTrue(marker.is_file())
        probes = [
            json.loads(line)
            for line in self.fx.readiness_probes_log.read_text(encoding="utf-8").splitlines()
            if line.strip()
        ]
        self.assertTrue(probes)
        self.assertEqual(probes[0]["url"], "http://127.0.0.1:8453/webui/")

        # 8. Retained uninstall keeps marker; DELETE_DATA=true purge deletes it
        self.assertEqual(self.fx.run_remove(DELETE_DATA="false").returncode, 0)
        self.assertTrue(marker.is_file())
        self.assertEqual(self.fx.run_install(AF_PACKAGE_ACTION="install").returncode, 0)
        self.assertEqual(self.fx.run_remove(DELETE_DATA="true").returncode, 0)
        self.assertFalse(marker.exists())

    def test_postgresql_unit_not_enabled_when_already_accepting_connections(self) -> None:
        # Case 1: PostgreSQL already installed and accepting connections -> do NOT run systemctl enable --now postgresql.service
        res1 = self.fx.run_install(AF_TEST_PG_ALREADY_INSTALLED="1")
        self.assertEqual(res1.returncode, 0, res1.stdout + res1.stderr)
        pg_enable_calls = [
            c for c in self.fx.commands() if c[:3] == ["systemctl", "enable", "--now"] and "postgresql.service" in c
        ]
        self.assertEqual(pg_enable_calls, [])

        # Case 2: Retained update where PG is NOT accepting connections initially -> DO run systemctl enable --now postgresql.service
        self.fx.commands_log.unlink(missing_ok=True)
        res2 = self.fx.run_install(
            AF_PACKAGE_ACTION="reinstall",
            AF_TEST_PG_ALREADY_INSTALLED="1",
            AF_TEST_PG_INITIALLY_DOWN="1",
        )
        self.assertEqual(res2.returncode, 0, res2.stdout + res2.stderr)
        pg_enable_calls2 = [
            c for c in self.fx.commands() if c[:3] == ["systemctl", "enable", "--now"] and "postgresql.service" in c
        ]
        self.assertEqual(len(pg_enable_calls2), 1)

    def test_scratch_symlink_refused_and_tmp_dl_dir_cleaned(self) -> None:
        # Symlinked scratch root refused before mkdir
        real_dir = self.fx.root / "var/tmp/real-scratch"
        real_dir.mkdir(parents=True, exist_ok=True)
        sym_scratch = self.fx.root / "var/tmp/symlink-scratch"
        sym_scratch.symlink_to(real_dir)
        res = self.fx.run_install(AF_JOB_SCRATCH_ROOT=str(sym_scratch))
        self.assertNotEqual(res.returncode, 0)
        self.assertIn("symlink", (res.stdout + res.stderr).lower())
        self.assertEqual(list(real_dir.iterdir()), [])

    def test_real_finish_app_archive_update_and_readiness_record(self) -> None:
        # Run WITHOUT AF_READINESS_ATTEMPTS override to exercise the real finish_app_archive_update path!
        res1 = self.fx.run_install(AF_READINESS_ATTEMPTS=None, AF_EMIT_READINESS_RECORD="1")
        self.assertEqual(res1.returncode, 0, res1.stdout + res1.stderr)
        # __AF_READINESS_PROBE__ emitted exactly once (from finish_app_archive_update)
        probe_records = [
            line for line in res1.stderr.splitlines() if "__AF_READINESS_PROBE__=" in line
        ]
        self.assertEqual(len(probe_records), 1, res1.stderr)
        self.assertIn("http://127.0.0.1:8453/webui/", probe_records[0])

        # Now test readiness drop inside finish_app_archive_update (30 attempts via fast /bin/sh shims -> rollback to 0.10.0)
        res2 = self.fx.run_install(
            AF_PACKAGE_ACTION="update",
            AF_TEST_LATEST_VERSION="0.10.1",
            AF_READINESS_ATTEMPTS=None,
            AF_TEST_FAILURE="finish-readiness",
        )
        self.assertNotEqual(res2.returncode, 0)
        self.assertIn("did not remain ready", res2.stdout + res2.stderr)
        self.assertEqual((self.fx.root / "opt/bitmagnet/.af-version").read_text(encoding="utf-8").strip(), "0.10.0")
        self.assertTrue(self.fx.svc_state()["active"].get("af-bitmagnet.service"))

    def test_firewall_sync_failure_after_readiness_restores_previous_firewall_and_db(self) -> None:
        # Install 0.10.0 with crawler enabled on 3334
        self.assertEqual(self.fx.run_install().returncode, 0)
        pg = self.fx.pg_state()
        pg["databases"]["bitmagnet"]["data"] = "pre-fw-fail-v1"
        self.fx.set_pg_state(pg)

        # Finding 15: Operator edits bitmagnet.env to disable crawler BEFORE reinstall/update,
        # while the active unit still has --keys=dht_crawler; then firewall sync fails after readiness!
        env_path = self.fx.root / "etc/bitmagnet/bitmagnet.env"
        env_path.write_text(
            env_path.read_text(encoding="utf-8").replace(
                "BITMAGNET_DHT_CRAWLER_ENABLED=true", "BITMAGNET_DHT_CRAWLER_ENABLED=false"
            ),
            encoding="utf-8",
        )

        res_fail = self.fx.run_install(
            AF_PACKAGE_ACTION="update",
            AF_TEST_LATEST_VERSION="0.10.1",
            AF_TEST_FAILURE="firewall-sync-once",
            AF_TEST_SIMULATE_MIGRATION_WRITE="1",
            AF_TEST_MIGRATION_MARKER="post-migration-v2",
        )
        self.assertNotEqual(res_fail.returncode, 0)
        # Rollback restored previous binary, DB, AND 3334 DHT firewall rules (from previous unit, not edited env!)
        self.assertEqual((self.fx.root / "opt/bitmagnet/.af-version").read_text(encoding="utf-8").strip(), "0.10.0")
        self.assertEqual(self.fx.pg_state()["databases"]["bitmagnet"]["data"], "pre-fw-fail-v1")
        bm_specs = {
            (r["to"], r["v6"])
            for r in self.fx.ufw_state()["rules"]
            if r.get("comment") == "AetherFlow: bitmagnet"
        }
        self.assertEqual(bm_specs, {("3334/tcp", False), ("3334/tcp", True), ("3334/udp", False), ("3334/udp", True)})

    def test_retained_remote_dsn_and_backup_or_preflight_failure_restores_service(self) -> None:
        self.assertEqual(self.fx.run_install().returncode, 0)
        # Reconfigure retained bitmagnet.env to a remote PostgreSQL DSN on custom port 5439
        remote_pass = "remote-secret-pass-987654"
        pg = self.fx.pg_state()
        pg["databases"]["bm_prod"] = {"owner": "bm_user", "data": "remote-data-v1"}
        self.fx.set_pg_state(pg)

        env_path = self.fx.root / "etc/bitmagnet/bitmagnet.env"
        env_path.write_text(
            "# bitmagnet configuration (AetherFlow Managed)\n"
            "HTTP_SERVER_LOCAL_ADDRESS=127.0.0.1:8453\n"
            f"POSTGRES_DSN=postgres://bm_user:{remote_pass}@db.internal.example:5439/bm_prod\n"
            "DHT_SERVER_PORT=3334\n"
            "BITMAGNET_DHT_CRAWLER_ENABLED=true\n",
            encoding="utf-8",
        )
        env_path.chmod(0o600)
        self.fx.pg_invocations_file.unlink(missing_ok=True)

        # Case 1: Successful update verifies --host, --port, --username, PGPASSWORD, PGSSLMODE=require on pg_dump & psql
        res_ok = self.fx.run_install(AF_PACKAGE_ACTION="update", AF_TEST_LATEST_VERSION="0.10.1")
        self.assertEqual(res_ok.returncode, 0, res_ok.stdout + res_ok.stderr)
        # Finding 3: Remote DB warns that remote server disk/replay load cannot be checked
        self.assertIn("remote", (res_ok.stdout + res_ok.stderr).lower())
        self.assertIn("replay load", (res_ok.stdout + res_ok.stderr).lower())
        # Finding 8: Remote DB unit does NOT depend on local postgresql.service
        unit_text = (self.fx.root / "etc/systemd/system/af-bitmagnet.service").read_text(encoding="utf-8")
        self.assertNotIn("postgresql.service", unit_text)
        self.assertIn("After=network-online.target\n", unit_text)
        self.assertIn("Wants=network-online.target\n", unit_text)
        invs = self.fx.pg_invocations()
        expected_pw_hash = hashlib.sha256(remote_pass.encode("utf-8")).hexdigest()
        dump_invs = [i for i in invs if i["tool"] == "pg_dump"]
        psql_invs = [i for i in invs if i["tool"] == "psql"]
        self.assertTrue(dump_invs)
        self.assertTrue(psql_invs)
        for inv in dump_invs + psql_invs:
            self.assertEqual(inv["host"], "db.internal.example")
            self.assertEqual(inv["port"], "5439")
            self.assertEqual(inv["username"], "bm_user")
            self.assertTrue(inv["has_pgpassword"])
            self.assertEqual(inv["pgpassword_sha256"], expected_pw_hash)
            self.assertEqual(inv["pgsslmode"], "require")

        # Case 2: pg_dump failure during next update (0.10.1 -> 0.10.2) brings old 0.10.1 service back
        self.fx.publish_release("0.10.2")
        res_dump_fail = self.fx.run_install(
            AF_PACKAGE_ACTION="update",
            AF_TEST_LATEST_VERSION="0.10.2",
            AF_TEST_FAILURE="db-backup",
        )
        self.assertNotEqual(res_dump_fail.returncode, 0)
        self.assertIn("Cannot back up retained bitmagnet PostgreSQL database", res_dump_fail.stdout + res_dump_fail.stderr)
        self.assertEqual((self.fx.root / "opt/bitmagnet/.af-version").read_text(encoding="utf-8").strip(), "0.10.1")
        self.assertTrue(self.fx.svc_state()["active"].get("af-bitmagnet.service"))

        # Case 3: preflight replay failure brings old 0.10.1 service back
        res_pre_fail = self.fx.run_install(
            AF_PACKAGE_ACTION="update",
            AF_TEST_LATEST_VERSION="0.10.2",
            AF_TEST_FAILURE="db-preflight",
        )
        self.assertNotEqual(res_pre_fail.returncode, 0)
        self.assertIn("Cannot back up retained bitmagnet PostgreSQL database", res_pre_fail.stdout + res_pre_fail.stderr)
        self.assertEqual((self.fx.root / "opt/bitmagnet/.af-version").read_text(encoding="utf-8").strip(), "0.10.1")
        self.assertTrue(self.fx.svc_state()["active"].get("af-bitmagnet.service"))

    def test_checksum_mismatch_missing_file_missing_asset_and_sha256_pin(self) -> None:
        # Case 1: SHA-256 mismatch
        self.fx.publish_release("0.10.0", corrupt_checksum_for="x86_64")
        res = self.fx.run_install()
        self.assertNotEqual(res.returncode, 0)
        combined = res.stdout + res.stderr + self.fx.install_log()
        self.assertIn("SHA-256 digest mismatch", combined)
        self.assertFalse((self.fx.root / "install/.bitmagnet.lock").exists())

        # Case 2: Missing checksums manifest
        self.fx.publish_release("0.10.0", omit_checksum_file=True)
        res2 = self.fx.run_install()
        self.assertNotEqual(res2.returncode, 0)
        self.assertIn("Failed to download upstream SHA-256 checksums manifest", res2.stdout + res2.stderr)

        # Case 3: HTML error page masquerading as checksums manifest
        self.fx.publish_release("0.10.0", html_checksum_file=True)
        res3 = self.fx.run_install()
        self.assertNotEqual(res3.returncode, 0)
        self.assertIn("empty or invalid HTML", res3.stdout + res3.stderr)

        # Case 4: Checksum manifest missing the x86_64 asset line
        digests = self.fx.publish_release("0.10.0", omit_checksum_for="x86_64")
        res4 = self.fx.run_install()
        self.assertNotEqual(res4.returncode, 0)
        self.assertIn("No SHA-256 checksum", res4.stdout + res4.stderr + self.fx.install_log())

        # Case 5: AF_BITMAGNET_SHA256 pin mismatch fails closed; matching pin succeeds even without checksums.txt
        digests = self.fx.publish_release("0.10.0", omit_checksum_file=True)
        res_bad_pin = self.fx.run_install(AF_BITMAGNET_SHA256="f" * 64)
        self.assertNotEqual(res_bad_pin.returncode, 0)
        self.assertIn("SHA-256 digest mismatch", res_bad_pin.stdout + res_bad_pin.stderr + self.fx.install_log())

        res_good_pin = self.fx.run_install(AF_BITMAGNET_SHA256=digests["x86_64"])
        self.assertEqual(res_good_pin.returncode, 0, res_good_pin.stdout + res_good_pin.stderr)
        self.assertTrue((self.fx.root / "install/.bitmagnet.lock").is_file())

    def test_fresh_install_readiness_failure_rolls_back_cleanly(self) -> None:
        res = self.fx.run_install(AF_TEST_FAILURE="readiness")
        self.assertNotEqual(res.returncode, 0)
        self.assertIn("did not become ready", res.stdout + res.stderr)
        self.assertFalse((self.fx.root / "install/.bitmagnet.lock").exists())
        self.assertFalse((self.fx.root / "opt/bitmagnet").exists())
        self.assertFalse((self.fx.root / "etc/systemd/system/af-bitmagnet.service").exists())
        self.assertFalse((self.fx.root / "etc/bitmagnet/bitmagnet.env").exists())
        self.assertFalse((self.fx.root / "opt/AetherFlow/logs/bitmagnet_database_owner.json").exists())

        pg = self.fx.pg_state()
        self.assertNotIn("bitmagnet", pg["databases"])
        self.assertNotIn("bitmagnet", pg["roles"])
        self.assertEqual(pg["databases"]["unrelated_db"]["data"], "unrelated-app-data-v1")
        bm_rules = [r for r in self.fx.ufw_state()["rules"] if r.get("comment") == "AetherFlow: bitmagnet"]
        self.assertEqual(bm_rules, [])

    def test_update_readiness_failure_rolls_back_binary_config_and_database(self) -> None:
        res1 = self.fx.run_install(AF_APP_PORT="8453")
        self.assertEqual(res1.returncode, 0, res1.stdout + res1.stderr)
        pg = self.fx.pg_state()
        pg["databases"]["bitmagnet"]["data"] = "good-schema-0.10.0"
        self.fx.set_pg_state(pg)
        prev_unit = (self.fx.root / "etc/systemd/system/af-bitmagnet.service").read_text(encoding="utf-8")
        prev_env = (self.fx.root / "etc/bitmagnet/bitmagnet.env").read_text(encoding="utf-8")

        res2 = self.fx.run_install(
            AF_PACKAGE_ACTION="update",
            AF_TEST_LATEST_VERSION="0.10.1",
            AF_APP_PORT="8499",
            AF_TEST_FAILURE="readiness",
            AF_TEST_SIMULATE_MIGRATION_WRITE="1",
            AF_TEST_MIGRATION_MARKER="broken-migration-0.10.1",
        )
        self.assertNotEqual(res2.returncode, 0)
        self.assertIn("did not become ready", res2.stdout + res2.stderr)

        self.assertEqual((self.fx.root / "opt/bitmagnet/.af-version").read_text(encoding="utf-8").strip(), "0.10.0")
        self.assertIn("bitmagnet-0.10.0-x86_64", (self.fx.root / "opt/bitmagnet/bitmagnet").read_text(encoding="utf-8"))
        self.assertEqual((self.fx.root / "etc/systemd/system/af-bitmagnet.service").read_text(encoding="utf-8"), prev_unit)
        self.assertEqual((self.fx.root / "etc/bitmagnet/bitmagnet.env").read_text(encoding="utf-8"), prev_env)
        pg_after = self.fx.pg_state()
        self.assertEqual(pg_after["databases"]["bitmagnet"]["data"], "good-schema-0.10.0")
        self.assertIn("bitmagnet", pg_after["restored_databases"])
        self.assertEqual(pg_after["databases"]["unrelated_db"]["data"], "unrelated-app-data-v1")
        self.assertEqual(pg_after["pg_stops"], 0)
        self.assertTrue(self.fx.svc_state()["active"].get("af-bitmagnet.service"))

    def test_downgrade_is_rejected_before_download(self) -> None:
        self.fx.publish_release("0.10.1-beta.1")
        self.fx.publish_release("0.10.1")

        # SemVer prerelease -> final release (0.10.1-beta.1 -> 0.10.1) is an upgrade.
        res_pre = self.fx.run_install(
            AF_UPDATE_CHANNEL="nightly",
            AF_TARGET_VERSION="0.10.1-beta.1",
        )
        self.assertEqual(res_pre.returncode, 0, res_pre.stdout + res_pre.stderr)
        self.assertEqual((self.fx.root / "opt/bitmagnet/.af-version").read_text(encoding="utf-8").strip(), "0.10.1-beta.1")

        res_promo = self.fx.run_install(
            AF_PACKAGE_ACTION="update",
            AF_UPDATE_CHANNEL="stable",
            AF_TEST_LATEST_VERSION="0.10.1",
        )
        self.assertEqual(res_promo.returncode, 0, res_promo.stdout + res_promo.stderr)
        self.assertEqual((self.fx.root / "opt/bitmagnet/.af-version").read_text(encoding="utf-8").strip(), "0.10.1")

        # Stable 0.10.1 -> older stable 0.10.0 is refused before download.
        cmds_before = len(self.fx.commands())
        res2 = self.fx.run_install(AF_PACKAGE_ACTION="update", AF_TARGET_VERSION="0.10.0")
        self.assertNotEqual(res2.returncode, 0)
        self.assertIn("Refusing to downgrade", res2.stdout + res2.stderr)
        self.assertEqual((self.fx.root / "opt/bitmagnet/.af-version").read_text(encoding="utf-8").strip(), "0.10.1")
        self.assertFalse(
            any("/releases/download/" in " ".join(c) for c in self.fx.commands()[cmds_before:]),
            "Downgrade to 0.10.0 must be rejected before downloading any release asset",
        )

        # Stable 0.10.1 -> prerelease 0.10.1-beta.1 is also a downgrade under SemVer and refused before download.
        cmds_before = len(self.fx.commands())
        res3 = self.fx.run_install(
            AF_PACKAGE_ACTION="update",
            AF_UPDATE_CHANNEL="nightly",
            AF_TARGET_VERSION="0.10.1-beta.1",
        )
        self.assertNotEqual(res3.returncode, 0)
        self.assertIn("Refusing to downgrade", res3.stdout + res3.stderr)
        self.assertEqual((self.fx.root / "opt/bitmagnet/.af-version").read_text(encoding="utf-8").strip(), "0.10.1")
        self.assertFalse(
            any("/releases/download/" in " ".join(c) for c in self.fx.commands()[cmds_before:]),
            "Downgrade from 0.10.1 to 0.10.1-beta.1 must be rejected before downloading any release asset",
        )

    def test_versions_below_minimum_are_refused_before_any_change(self) -> None:
        # VM drill: bitmagnet 0.9.5 ignores POSTGRES_DSN and dies on postgres@localhost auth.
        for target in ("0.9.5", "v0.9.5", "0.10.0-rc1"):
            with self.subTest(target=target):
                self.fx.publish_release(target.lstrip("v"))
                res = self.fx.run_install(AF_TARGET_VERSION=target)
                self.assertNotEqual(res.returncode, 0)
                self.assertIn("below the minimum supported version 0.10.0", res.stdout + res.stderr)
                self.assertEqual(self.fx.commands(), [])
                self.assertFalse((self.fx.root / "run/lock/aetherflow-bitmagnet.lock").exists())
                self.assertFalse((self.fx.root / "run/aetherflow/locks/aetherflow-bitmagnet.lock").exists())
                self.assertFalse((self.fx.root / "opt/bitmagnet").exists())
                self.assertFalse((self.fx.root / "install/.bitmagnet.lock").exists())
        res_latest = self.fx.run_install(AF_TEST_LATEST_VERSION="0.9.5")
        self.assertNotEqual(res_latest.returncode, 0)
        self.assertIn("below the minimum supported version 0.10.0", res_latest.stdout + res_latest.stderr)
        readonly_systemctl_ops = {"show", "show-environment", "is-active", "is-enabled", "list-unit-files"}
        self.assertFalse(any(c[:1] == ["apt-get"] for c in self.fx.commands()))
        self.assertFalse(
            any(
                c[:1] == ["systemctl"] and (len(c) < 2 or c[1] not in readonly_systemctl_ops)
                for c in self.fx.commands()
            )
        )
        self.assertFalse((self.fx.root / "opt/bitmagnet").exists())
        self.assertFalse((self.fx.root / "install/.bitmagnet.lock").exists())

    def test_retained_uninstall_and_reinstall_over_retained_data(self) -> None:
        res1 = self.fx.run_install(AF_APP_PORT="8460")
        self.assertEqual(res1.returncode, 0, res1.stdout + res1.stderr)
        orig_pass = self.fx.read_db_password()
        data_file = self.fx.root / "var/lib/bitmagnet/state.dat"
        data_file.write_text("retained-state\n", encoding="utf-8")

        rem = self.fx.run_remove()
        self.assertEqual(rem.returncode, 0, rem.stdout + rem.stderr)
        self.assertFalse((self.fx.root / "opt/bitmagnet").exists())
        self.assertFalse((self.fx.root / "etc/systemd/system/af-bitmagnet.service").exists())
        self.assertFalse((self.fx.root / "install/.bitmagnet.lock").exists())
        self.assertTrue((self.fx.root / "install/.bitmagnet.retained").is_file())
        bm_rules = [r for r in self.fx.ufw_state()["rules"] if r.get("comment") == "AetherFlow: bitmagnet"]
        self.assertEqual(bm_rules, [])
        self.assertEqual(data_file.read_text(encoding="utf-8"), "retained-state\n")
        self.assertTrue((self.fx.root / "etc/bitmagnet/bitmagnet.env").is_file())
        self.assertIn("bitmagnet", self.fx.pg_state()["databases"])
        self.assertIn("bitmagnet", self.fx.users_state()["users"])

        res2 = self.fx.run_install(AF_PACKAGE_ACTION="install")
        self.assertEqual(res2.returncode, 0, res2.stdout + res2.stderr)
        self.assertTrue((self.fx.root / "install/.bitmagnet.lock").is_file())
        self.assertFalse((self.fx.root / "install/.bitmagnet.retained").exists())
        cfg2 = self.fx.read_env_map()
        self.assertEqual(cfg2["HTTP_SERVER_LOCAL_ADDRESS"], "127.0.0.1:8460")
        self.assertEqual(self.fx.read_db_password(), orig_pass)
        self.assertEqual(data_file.read_text(encoding="utf-8"), "retained-state\n")

    def test_explicit_purge_drops_owned_db_and_state_while_protecting_unrelated(self) -> None:
        res1 = self.fx.run_install()
        self.assertEqual(res1.returncode, 0, res1.stdout + res1.stderr)
        fake_backup = self.fx.root / "opt/bitmagnet.af-backup.abc123"
        fake_backup.mkdir(parents=True, exist_ok=True)
        (fake_backup / ".af-archive-owner").write_text("af-bitmagnet\n", encoding="utf-8")

        rem = self.fx.run_remove(DELETE_DATA="true")
        self.assertEqual(rem.returncode, 0, rem.stdout + rem.stderr)
        self.assertFalse((self.fx.root / "opt/bitmagnet").exists())
        self.assertFalse(fake_backup.exists())
        self.assertFalse((self.fx.root / "var/lib/bitmagnet").exists())
        self.assertFalse((self.fx.root / "etc/bitmagnet").exists())
        self.assertFalse((self.fx.root / "etc/systemd/system/af-bitmagnet.service").exists())
        self.assertFalse((self.fx.root / "opt/AetherFlow/logs/bitmagnet_database_owner.json").exists())
        self.assertFalse((self.fx.root / "install/.bitmagnet.lock").exists())

        pg = self.fx.pg_state()
        self.assertNotIn("bitmagnet", pg["databases"])
        self.assertNotIn("bitmagnet", pg["roles"])
        self.assertIn("bitmagnet", pg["dropped_databases"])
        self.assertIn("bitmagnet", pg["dropped_roles"])
        self.assertEqual(pg["databases"]["unrelated_db"]["data"], "unrelated-app-data-v1")
        self.assertIn("unrelated_role", pg["roles"])
        self.assertEqual(pg["pg_stops"], 0)
        self.assertIn("bitmagnet", self.fx.users_state()["deleted_users"])
        bm_rules = [r for r in self.fx.ufw_state()["rules"] if r.get("comment") == "AetherFlow: bitmagnet"]
        self.assertEqual(bm_rules, [])

    def test_purge_refuses_unproven_database_ownership_and_pg_down(self) -> None:
        res1 = self.fx.run_install()
        self.assertEqual(res1.returncode, 0, res1.stdout + res1.stderr)

        # Case 1: PostgreSQL down on DELETE_DATA=true -> refuses before removing unit/files
        rem_down = self.fx.run_remove(DELETE_DATA="true", AF_TEST_PG_DOWN="1")
        self.assertNotEqual(rem_down.returncode, 0)
        self.assertIn("postgresql", (rem_down.stdout + rem_down.stderr).lower())
        self.assertTrue((self.fx.root / "etc/systemd/system/af-bitmagnet.service").is_file())
        self.assertTrue((self.fx.root / "etc/bitmagnet/bitmagnet.env").is_file())
        self.assertIn("bitmagnet", self.fx.pg_state()["databases"])

        # Case 2: Unproven ownership (missing DB_OWNER_FILE)
        (self.fx.root / "opt/AetherFlow/logs/bitmagnet_database_owner.json").unlink()
        rem = self.fx.run_remove(DELETE_DATA="true")
        self.assertNotEqual(rem.returncode, 0)
        self.assertIn("ownership", (rem.stdout + rem.stderr).lower())
        self.assertIn("bitmagnet", self.fx.pg_state()["databases"])
        self.assertTrue((self.fx.root / "etc/bitmagnet/bitmagnet.env").is_file())

    def test_remover_record_only_purge_and_role_owns_other_db_refusal(self) -> None:
        self.assertEqual(self.fx.run_install().returncode, 0)
        # Remove bitmagnet.env to trigger the record-only provenance purge path
        (self.fx.root / "etc/bitmagnet/bitmagnet.env").unlink()

        # Case 1: Recorded role 'bitmagnet' also owns another DB -> MUST REFUSE!
        pg = self.fx.pg_state()
        pg["databases"]["shared_other_db"] = {"owner": "bitmagnet", "data": "keep-other"}
        self.fx.set_pg_state(pg)

        rem_refuse = self.fx.run_remove(DELETE_DATA="true")
        self.assertNotEqual(rem_refuse.returncode, 0)
        self.assertIn("owns 1 other database", rem_refuse.stdout + rem_refuse.stderr)
        self.assertIn("bitmagnet", self.fx.pg_state()["databases"])
        self.assertIn("shared_other_db", self.fx.pg_state()["databases"])
        self.assertTrue((self.fx.root / "opt/AetherFlow/logs/bitmagnet_database_owner.json").is_file())

        # Case 2: Remove the extra DB -> record-only purge succeeds and drops bitmagnet DB + role + provenance
        pg = self.fx.pg_state()
        del pg["databases"]["shared_other_db"]
        self.fx.set_pg_state(pg)

        rem_ok = self.fx.run_remove(DELETE_DATA="true")
        self.assertEqual(rem_ok.returncode, 0, rem_ok.stdout + rem_ok.stderr)
        self.assertNotIn("bitmagnet", self.fx.pg_state()["databases"])
        self.assertNotIn("bitmagnet", self.fx.pg_state()["roles"])
        self.assertFalse((self.fx.root / "opt/AetherFlow/logs/bitmagnet_database_owner.json").exists())

    def test_fresh_install_refuses_preexisting_unmanaged_pg_role_or_db(self) -> None:
        # Case 1: Pre-existing unmanaged DB
        pg = self.fx.pg_state()
        pg["databases"]["bitmagnet"] = {"owner": "someone_else", "data": "operator-owned"}
        self.fx.set_pg_state(pg)

        res_db = self.fx.run_install(AF_TEST_PG_ALREADY_INSTALLED="1")
        self.assertNotEqual(res_db.returncode, 0)
        self.assertIn("Pre-existing PostgreSQL role or database 'bitmagnet'", res_db.stdout + res_db.stderr)
        self.assertFalse((self.fx.root / "install/.bitmagnet.lock").exists())
        self.assertEqual(self.fx.pg_state()["databases"]["bitmagnet"]["data"], "operator-owned")

        # Case 2: Pre-existing unmanaged ROLE only (no DB)
        pg = self.fx.pg_state()
        del pg["databases"]["bitmagnet"]
        pg["roles"]["bitmagnet"] = {"password": "operator-role-password"}
        self.fx.set_pg_state(pg)

        res_role = self.fx.run_install(AF_TEST_PG_ALREADY_INSTALLED="1")
        self.assertNotEqual(res_role.returncode, 0)
        self.assertIn("Pre-existing PostgreSQL role or database 'bitmagnet'", res_role.stdout + res_role.stderr)
        self.assertFalse((self.fx.root / "install/.bitmagnet.lock").exists())
        self.assertEqual(self.fx.pg_state()["roles"]["bitmagnet"]["password"], "operator-role-password")

    def test_arm64_architecture_and_input_validation(self) -> None:
        res_bad_port = self.fx.run_install(AF_APP_PORT="80")
        self.assertNotEqual(res_bad_port.returncode, 0)
        self.assertIn("AF_APP_PORT must be between 1024 and 65535", res_bad_port.stdout + res_bad_port.stderr)
        self.assertEqual(self.fx.commands(), [])

        res_bad_action = self.fx.run_install(AF_PACKAGE_ACTION="explode")
        self.assertNotEqual(res_bad_action.returncode, 0)
        self.assertIn("Unsupported AF_PACKAGE_ACTION", res_bad_action.stdout + res_bad_action.stderr)

        res_arm64 = self.fx.run_install(AF_TEST_ARCH="arm64")
        self.assertEqual(res_arm64.returncode, 0, res_arm64.stdout + res_arm64.stderr)
        self.assertIn("bitmagnet-0.10.0-arm64", (self.fx.root / "opt/bitmagnet/bitmagnet").read_text(encoding="utf-8"))

    def test_oversize_db_refused_before_stop_and_skip_db_backup_opt_in(self) -> None:
        self.assertEqual(self.fx.run_install().returncode, 0)
        stops_before = len(self.fx.svc_state().get("units_stopped", []))

        # Default 4 GiB limit refuses a 5 GiB DB before stopping service or staging
        res_big = self.fx.run_install(
            AF_PACKAGE_ACTION="update",
            AF_TEST_LATEST_VERSION="0.10.1",
            AF_TEST_PG_DB_SIZE_BYTES=str(5 * 1024 * 1024 * 1024),
        )
        self.assertNotEqual(res_big.returncode, 0)
        combined = res_big.stdout + res_big.stderr
        self.assertIn("AF_BITMAGNET_MAX_AUTO_BACKUP_BYTES", combined)
        self.assertIn("AF_BITMAGNET_SKIP_DB_BACKUP=1", combined)
        self.assertEqual(len(self.fx.svc_state().get("units_stopped", [])), stops_before)
        self.assertTrue(self.fx.svc_state()["active"].get("af-bitmagnet.service"))
        self.assertEqual((self.fx.root / "opt/bitmagnet/.af-version").read_text(encoding="utf-8").strip(), "0.10.0")
        self.assertEqual(self.fx.pg_state()["dumped_databases"], [])

        # Custom AF_BITMAGNET_MAX_AUTO_BACKUP_BYTES also refuses before stop
        res_custom = self.fx.run_install(
            AF_PACKAGE_ACTION="update",
            AF_TEST_LATEST_VERSION="0.10.1",
            AF_TEST_PG_DB_SIZE_BYTES=str(20 * 1024 * 1024),
            AF_BITMAGNET_MAX_AUTO_BACKUP_BYTES=str(10 * 1024 * 1024),
        )
        self.assertNotEqual(res_custom.returncode, 0)
        self.assertIn("AF_BITMAGNET_MAX_AUTO_BACKUP_BYTES", res_custom.stdout + res_custom.stderr)
        self.assertEqual(len(self.fx.svc_state().get("units_stopped", [])), stops_before)

        # Direct-CLI AF_BITMAGNET_SKIP_DB_BACKUP=1 bypasses limit, skips pg_dump, and warns loudly
        res_skip = self.fx.run_install(
            AF_PACKAGE_ACTION="update",
            AF_TEST_LATEST_VERSION="0.10.1",
            AF_TEST_PG_DB_SIZE_BYTES=str(5 * 1024 * 1024 * 1024),
            AF_BITMAGNET_SKIP_DB_BACKUP="1",
        )
        self.assertEqual(res_skip.returncode, 0, res_skip.stdout + res_skip.stderr)
        self.assertIn("AF_BITMAGNET_SKIP_DB_BACKUP=1", res_skip.stdout + res_skip.stderr)
        self.assertIn("skipping automated pre-migration", (res_skip.stdout + res_skip.stderr).lower())
        self.assertEqual(self.fx.pg_state()["dumped_databases"], [])
        self.assertEqual((self.fx.root / "opt/bitmagnet/.af-version").read_text(encoding="utf-8").strip(), "0.10.1")

    def test_runner_time_budget_refuses_impossible_and_caps_readiness(self) -> None:
        self.assertEqual(self.fx.run_install().returncode, 0)
        stops_before = len(self.fx.svc_state().get("units_stopped", []))

        # Case 1: Remaining runner time too small for estimated dump+replay+rollback -> refused before stopping
        res_tight = self.fx.run_install(
            AF_PACKAGE_ACTION="update",
            AF_TEST_LATEST_VERSION="0.10.1",
            AF_TEST_PG_DB_SIZE_BYTES=str(200 * 1024 * 1024),
            AF_BITMAGNET_ELAPSED_SECS_OFFSET="3280",
        )
        self.assertNotEqual(res_tight.returncode, 0)
        self.assertIn("runner time budget", (res_tight.stdout + res_tight.stderr).lower())
        self.assertEqual(len(self.fx.svc_state().get("units_stopped", [])), stops_before)
        self.assertTrue(self.fx.svc_state()["active"].get("af-bitmagnet.service"))

        # Case 2: Remaining budget caps default 600 readiness attempts on version-changing update
        self.fx.readiness_probes_log.unlink(missing_ok=True)
        res_cap = self.fx.run_install(
            AF_PACKAGE_ACTION="update",
            AF_TEST_LATEST_VERSION="0.10.1",
            AF_READINESS_ATTEMPTS=None,
            AF_TEST_PG_DB_SIZE_BYTES=str(1 * 1024 * 1024),
            AF_BITMAGNET_RUNNER_BUDGET_SECS="3600",
            AF_BITMAGNET_SAFETY_MARGIN_SECS="300",
            AF_BITMAGNET_ELAPSED_SECS_OFFSET="3220",
            AF_TEST_FAILURE="readiness",
        )
        self.assertNotEqual(res_cap.returncode, 0)
        combined = res_cap.stdout + res_cap.stderr
        self.assertIn("Capping bitmagnet readiness deadline from 600s to", combined)
        probes = [
            json.loads(line)
            for line in self.fx.readiness_probes_log.read_text(encoding="utf-8").splitlines()
            if line.strip()
        ]
        self.assertGreater(len(probes), 0)
        self.assertLessEqual(len(probes), 80)
        self.assertEqual((self.fx.root / "opt/bitmagnet/.af-version").read_text(encoding="utf-8").strip(), "0.10.0")

        # Case 3: Same-version reinstall selects 30s readiness deadline (not 600s)
        self.fx.readiness_probes_log.unlink(missing_ok=True)
        res_steady = self.fx.run_install(
            AF_PACKAGE_ACTION="reinstall",
            AF_TEST_LATEST_VERSION="0.10.0",
            AF_READINESS_ATTEMPTS=None,
            AF_TEST_FAILURE="readiness",
        )
        self.assertNotEqual(res_steady.returncode, 0)
        self.assertIn("within 30s deadline", res_steady.stdout + res_steady.stderr)
        probes_steady = [
            json.loads(line)
            for line in self.fx.readiness_probes_log.read_text(encoding="utf-8").splitlines()
            if line.strip()
        ]
        self.assertEqual(len(probes_steady), 30)

    def test_three_failed_updates_leave_at_most_one_db_dump_and_prune_before_disk_check(self) -> None:
        self.fx.publish_release("0.10.2")
        self.assertEqual(self.fx.run_install().returncode, 0)
        # First successful version-changing update creates 1 completed DB dump
        self.assertEqual(
            self.fx.run_install(AF_PACKAGE_ACTION="update", AF_TEST_LATEST_VERSION="0.10.1").returncode, 0
        )
        initial_dumps = [p for p in (self.fx.root / "opt").glob("bitmagnet.af-backup.*/database") if p.is_dir()]
        self.assertEqual(len(initial_dumps), 1)

        # 3 consecutive failed updates (readiness, db-preflight, readiness) must NOT accumulate dumps
        for failure_mode in ("readiness", "db-preflight", "readiness"):
            res_fail = self.fx.run_install(
                AF_PACKAGE_ACTION="update",
                AF_TEST_LATEST_VERSION="0.10.2",
                AF_TEST_FAILURE=failure_mode,
            )
            self.assertNotEqual(res_fail.returncode, 0)
            self.assertEqual((self.fx.root / "opt/bitmagnet/.af-version").read_text(encoding="utf-8").strip(), "0.10.1")

        dumps_after = [p for p in (self.fx.root / "opt").glob("bitmagnet.af-backup.*/database") if p.is_dir()]
        self.assertLessEqual(len(dumps_after), 1)
        self.assertEqual(dumps_after, initial_dumps)

        # Seed extra stale completed and incomplete dumps, then trigger disk-space refusal:
        # prune_old_bitmagnet_db_dumps must run BEFORE the disk-space check!
        for suffix, complete in (("stale1", True), ("stale2", False)):
            bdir = self.fx.root / f"opt/bitmagnet.af-backup.{suffix}"
            (bdir / "database").mkdir(parents=True, exist_ok=True)
            (bdir / ".af-archive-owner").write_text("af-bitmagnet\n", encoding="utf-8")
            (bdir / "database/database.sql").write_text("-- old dump\n", encoding="utf-8")
            if complete:
                (bdir / "database/.af-database-ready").write_text("bitmagnet\n", encoding="utf-8")
            os.utime(bdir, (1000000, 1000000))

        res_low = self.fx.run_install(
            AF_PACKAGE_ACTION="update",
            AF_TEST_LATEST_VERSION="0.10.2",
            AF_TEST_PG_DB_SIZE_BYTES=str(100 * 1024 * 1024),
            AF_TEST_DF_BACKUP_AVAIL_KB=str(50 * 1024),
        )
        self.assertNotEqual(res_low.returncode, 0)
        self.assertIn("Insufficient free disk space", res_low.stdout + res_low.stderr)
        remaining_dumps = [p for p in (self.fx.root / "opt").glob("bitmagnet.af-backup.*/database") if p.is_dir()]
        self.assertEqual(len(remaining_dumps), 1)
        self.assertFalse((self.fx.root / "opt/bitmagnet.af-backup.stale1/database").exists())
        self.assertFalse((self.fx.root / "opt/bitmagnet.af-backup.stale2/database").exists())

    def test_shared_filesystem_disk_math_max_wal_and_symlinks(self) -> None:
        self.assertEqual(self.fx.run_install().returncode, 0)
        stops_before = len(self.fx.svc_state().get("units_stopped", []))

        # Case 1: Shared filesystem (st_dev=100 for /opt, pg_data, pg_wal) sums dump (200 MiB) + rewrite (200 MiB) + WAL (256 MiB) + headroom (64 MiB) = 720 MiB
        # 600 MiB free would pass each component individually (264 MiB / 520 MiB), but MUST fail combined!
        res_shared_fail = self.fx.run_install(
            AF_PACKAGE_ACTION="update",
            AF_TEST_LATEST_VERSION="0.10.1",
            AF_TEST_PG_DB_SIZE_BYTES=str(100 * 1024 * 1024),
            AF_TEST_PG_MAX_WAL_SIZE="256MB",
            AF_TEST_STAT_DEV_OPT="100",
            AF_TEST_STAT_DEV_PG="100",
            AF_TEST_STAT_DEV_WAL="100",
            AF_TEST_DF_AVAIL_KB=str(600 * 1024),
        )
        self.assertNotEqual(res_shared_fail.returncode, 0)
        self.assertIn("shared filesystem", (res_shared_fail.stdout + res_shared_fail.stderr).lower())
        self.assertEqual(len(self.fx.svc_state().get("units_stopped", [])), stops_before)

        # Case 2: Symlinked data_directory resolved via realpath AND symlinked pg_wal on separate filesystem with low space refused
        real_pg = self.fx.root / "var/lib/pg-real-data"
        real_pg.mkdir(parents=True, exist_ok=True)
        wal_mount = self.fx.root / "var/lib/wal-mount"
        wal_mount.mkdir(parents=True, exist_ok=True)
        (real_pg / "pg_wal").symlink_to(wal_mount)
        link_pg = self.fx.root / "var/lib/pg-link-data"
        link_pg.symlink_to(real_pg)

        res_wal_low = self.fx.run_install(
            AF_PACKAGE_ACTION="update",
            AF_TEST_LATEST_VERSION="0.10.1",
            AF_TEST_PG_DB_SIZE_BYTES=str(10 * 1024 * 1024),
            AF_TEST_PG_DATA_DIR=str(link_pg),
            AF_TEST_PG_MAX_WAL_SIZE="512MB",
            AF_TEST_STAT_DEV_OPT="100",
            AF_TEST_STAT_DEV_PG="200",
            AF_TEST_STAT_DEV_WAL="300",
            AF_TEST_DF_BACKUP_AVAIL_KB=str(1024 * 1024),
            AF_TEST_DF_PG_AVAIL_KB=str(1024 * 1024),
            AF_TEST_DF_WAL_AVAIL_KB=str(200 * 1024),
        )
        self.assertNotEqual(res_wal_low.returncode, 0)
        self.assertIn("pg_wal", res_wal_low.stdout + res_wal_low.stderr)
        self.assertEqual(len(self.fx.svc_state().get("units_stopped", [])), stops_before)

        # Case 3: With sufficient WAL space and symlinked data_directory + pg_wal, update SUCCEEDS
        res_sym_ok = self.fx.run_install(
            AF_PACKAGE_ACTION="update",
            AF_TEST_LATEST_VERSION="0.10.1",
            AF_TEST_PG_DB_SIZE_BYTES=str(10 * 1024 * 1024),
            AF_TEST_PG_DATA_DIR=str(link_pg),
            AF_TEST_PG_MAX_WAL_SIZE="512MB",
            AF_TEST_STAT_DEV_OPT="100",
            AF_TEST_STAT_DEV_PG="200",
            AF_TEST_STAT_DEV_WAL="300",
            AF_TEST_DF_BACKUP_AVAIL_KB=str(1024 * 1024),
            AF_TEST_DF_PG_AVAIL_KB=str(1024 * 1024),
            AF_TEST_DF_WAL_AVAIL_KB=str(1024 * 1024),
        )
        self.assertEqual(res_sym_ok.returncode, 0, res_sym_ok.stdout + res_sym_ok.stderr)
        self.assertEqual((self.fx.root / "opt/bitmagnet/.af-version").read_text(encoding="utf-8").strip(), "0.10.1")

    def test_foreign_listener_scan_10_0_0_127_and_unreadable_proc_table(self) -> None:
        # Case 1: Missing /proc/net/tcp refuses fail-closed before starting
        tcp_path = self.fx.proc_root / "net/tcp"
        tcp_path.unlink()
        res_missing = self.fx.run_install()
        self.assertNotEqual(res_missing.returncode, 0)
        self.assertIn("/proc/net", res_missing.stdout + res_missing.stderr)
        self.assertFalse((self.fx.root / "install/.bitmagnet.lock").exists())

        # Case 2: Unreadable /proc/net/tcp6 (directory in place of file) refuses fail-closed
        self.fx.sync_proc()
        tcp6_path = self.fx.proc_root / "net/tcp6"
        tcp6_path.unlink()
        tcp6_path.mkdir()
        try:
            res_unreadable = self.fx.run_install()
            self.assertNotEqual(res_unreadable.returncode, 0)
            self.assertIn("/proc/net", res_unreadable.stdout + res_unreadable.stderr)
            self.assertFalse((self.fx.root / "install/.bitmagnet.lock").exists())
        finally:
            tcp6_path.rmdir()
            self.fx.sync_proc()

        # Case 3: Distinct-family ::1 foreign listener does NOT trigger pre-start IPv4 127.0.0.1 conflict scan
        self.fx.add_foreign_listener(8453, addr="::1", pid=9996, inode=99961)
        res_v6_lb = self.fx.run_install()
        # Pre-start scan did not falsely refuse; post-start strict af_listener_owned_by_unit catches loopback/wildcard ownership
        self.assertNotIn("foreign process is already listening on port 8453", res_v6_lb.stdout + res_v6_lb.stderr)
        self.assertIn("not exclusively owned", res_v6_lb.stdout + res_v6_lb.stderr)
        self.fx.clear_foreign_listeners()

        # Case 4: Foreign listener on 10.0.0.127:8453 (little-endian 7F00000A) is NOT loopback and must NOT block 127.0.0.1
        self.fx.add_foreign_listener(8453, addr="10.0.0.127", pid=9997, inode=99971)
        res_ok = self.fx.run_install()
        self.assertEqual(res_ok.returncode, 0, res_ok.stdout + res_ok.stderr)
        self.fx.clear_foreign_listeners()

    def test_override_detection_no_pyyaml_env_keys_dropins_and_malformed_yaml(self) -> None:
        self.assertEqual(self.fx.run_install().returncode, 0)
        env_path = self.fx.root / "etc/bitmagnet/bitmagnet.env"
        orig_env = env_path.read_text(encoding="utf-8")
        yml_path = self.fx.root / "var/lib/bitmagnet/config.yml"

        # 1. No-PyYAML path (yaml hidden in child python): BOTH installer and remover fail closed when config.yml exists
        yml_path.write_text("tmdb:\n  enabled: false\n", encoding="utf-8")
        res_noyaml = self.fx.run_install(AF_PACKAGE_ACTION="reinstall", AF_TEST_HIDE_YAML="1")
        self.assertNotEqual(res_noyaml.returncode, 0)
        self.assertIn("PyYAML", res_noyaml.stdout + res_noyaml.stderr)

        rem_noyaml = self.fx.run_remove(DELETE_DATA="true", AF_TEST_HIDE_YAML="1")
        self.assertNotEqual(rem_noyaml.returncode, 0)
        self.assertIn("PyYAML", rem_noyaml.stdout + rem_noyaml.stderr)
        self.assertIn("bitmagnet", self.fx.pg_state()["databases"])

        # 2. python3-yaml installed before config.yml check and rolled back on failure when freshly installed
        self.fx.commands_log.unlink(missing_ok=True)
        (self.fx.root / "pyyaml-installed").unlink(missing_ok=True)
        yml_path.write_text("postgres:\n  host: 10.0.0.9\n", encoding="utf-8")
        res_apt_rb = self.fx.run_install(AF_PACKAGE_ACTION="reinstall", AF_TEST_PYYAML_PREINSTALLED="0")
        self.assertNotEqual(res_apt_rb.returncode, 0)
        self.assertIn("postgres:", res_apt_rb.stdout + res_apt_rb.stderr)
        apt_cmds = [c for c in self.fx.commands() if c and c[0] == "apt-get"]
        self.assertTrue(any("install" in c and "python3-yaml" in c for c in apt_cmds), apt_cmds)
        self.assertTrue(any("remove" in c and "python3-yaml" in c for c in apt_cmds), apt_cmds)

        # 3. Malformed YAML refuses WITHOUT echoing secret file contents in installer or remover
        secret_tok = "SUPER_SECRET_YAML_LEAK_TOKEN_987654"
        yml_path.write_text(f"tmdb:\n  api_key: [{secret_tok}\n", encoding="utf-8")
        res_bad_yml = self.fx.run_install(AF_PACKAGE_ACTION="reinstall")
        self.assertNotEqual(res_bad_yml.returncode, 0)
        self.assertIn("Malformed YAML", res_bad_yml.stdout + res_bad_yml.stderr)
        self.assertNotIn(secret_tok, res_bad_yml.stdout + res_bad_yml.stderr + self.fx.install_log())

        rem_bad_yml = self.fx.run_remove(DELETE_DATA="true")
        self.assertNotEqual(rem_bad_yml.returncode, 0)
        self.assertIn("Malformed YAML", rem_bad_yml.stdout + rem_bad_yml.stderr)
        self.assertNotIn(secret_tok, rem_bad_yml.stdout + rem_bad_yml.stderr + self.fx.remove_log())
        yml_path.unlink()

        # 4. XDG_CONFIG_HOME, PG* keys, and empty POSTGRES_HOST (without DSN) refused in installer & remover
        db_pass = self.fx.read_db_password()
        split_only_empty_host = (
            "# bitmagnet configuration (AetherFlow Managed)\n"
            "HTTP_SERVER_LOCAL_ADDRESS=127.0.0.1:8453\n"
            "POSTGRES_HOST=\n"
            "POSTGRES_PORT=5432\n"
            "POSTGRES_NAME=bitmagnet\n"
            "POSTGRES_USER=bitmagnet\n"
            f"POSTGRES_PASSWORD={db_pass}\n"
            "DHT_SERVER_PORT=3334\n"
            "BITMAGNET_DHT_CRAWLER_ENABLED=true\n"
        )
        bad_env_cases = [
            (orig_env + "XDG_CONFIG_HOME=/tmp/rogue-xdg\n", "XDG_CONFIG_HOME"),
            (orig_env + "PGHOST=10.0.0.9\n", "PGHOST"),
            (orig_env + "PGPASSFILE=/tmp/pgpass\n", "PGPASSFILE"),
            (split_only_empty_host, "Empty POSTGRES_HOST"),
        ]
        for bad_text, expected in bad_env_cases:
            env_path.write_text(bad_text, encoding="utf-8")
            env_path.chmod(0o600)
            r_ins = self.fx.run_install(AF_PACKAGE_ACTION="reinstall")
            self.assertNotEqual(r_ins.returncode, 0, f"Expected installer refusal for {expected}")
            self.assertIn(expected.lower(), (r_ins.stdout + r_ins.stderr).lower())
            r_rem = self.fx.run_remove(DELETE_DATA="true")
            self.assertNotEqual(r_rem.returncode, 0, f"Expected remover refusal for {expected}")
            self.assertIn(expected.lower(), (r_rem.stdout + r_rem.stderr).lower())
            self.assertIn("bitmagnet", self.fx.pg_state()["databases"])

        # 4b. Finding 5: Split POSTGRES_* vs POSTGRES_DSN mismatch warns (does not fail); host compared case-insensitively
        env_path.write_text(orig_env + "POSTGRES_HOST=10.0.0.9\n", encoding="utf-8")
        env_path.chmod(0o600)
        r_warn_ins = self.fx.run_install(AF_PACKAGE_ACTION="reinstall")
        self.assertEqual(r_warn_ins.returncode, 0, r_warn_ins.stdout + r_warn_ins.stderr)
        self.assertIn("conflicting split variable", (r_warn_ins.stdout + r_warn_ins.stderr).lower())
        self.assertNotIn(db_pass, r_warn_ins.stdout + r_warn_ins.stderr)

        # Case-insensitive host match (LOCALHOST vs localhost) produces NO mismatch warning
        ci_dsn_env = (
            "# bitmagnet configuration (AetherFlow Managed)\n"
            "HTTP_SERVER_LOCAL_ADDRESS=127.0.0.1:8453\n"
            f"POSTGRES_DSN=postgres://bitmagnet:{db_pass}@localhost:5432/bitmagnet?sslmode=disable\n"
            "POSTGRES_HOST=LOCALHOST\n"
            "DHT_SERVER_PORT=3334\n"
            "BITMAGNET_DHT_CRAWLER_ENABLED=true\n"
        )
        env_path.write_text(ci_dsn_env, encoding="utf-8")
        env_path.chmod(0o600)
        r_ci = self.fx.run_install(AF_PACKAGE_ACTION="reinstall")
        self.assertEqual(r_ci.returncode, 0, r_ci.stdout + r_ci.stderr)
        self.assertNotIn("conflicting split variable", (r_ci.stdout + r_ci.stderr).lower())

        env_path.write_text(orig_env, encoding="utf-8")

        # 5. Systemd drop-in setting Environment=/EnvironmentFile= refused in installer & remover; benign sandbox drop-in allowed
        dropin_dir = self.fx.root / "etc/systemd/system/af-bitmagnet.service.d"
        dropin_dir.mkdir(parents=True, exist_ok=True)
        sandbox_dropin = dropin_dir / "10-aetherflow-sandbox.conf"
        sandbox_dropin.write_text("[Service]\nProtectSystem=strict\n", encoding="utf-8")
        res_benign_dropin = self.fx.run_install(AF_PACKAGE_ACTION="reinstall")
        self.assertEqual(res_benign_dropin.returncode, 0, res_benign_dropin.stdout + res_benign_dropin.stderr)

        bad_dropin = dropin_dir / "99-override.conf"
        for directive in (
            "[Service]\nEnvironment=POSTGRES_HOST=10.0.0.9\n",
            "[Service]\nEnvironmentFile=/tmp/rogue.env\n",
            "[Service]\nEnvironment=\n",
        ):
            bad_dropin.write_text(directive, encoding="utf-8")
            r_ins = self.fx.run_install(AF_PACKAGE_ACTION="reinstall")
            self.assertNotEqual(r_ins.returncode, 0)
            self.assertIn("drop-in", (r_ins.stdout + r_ins.stderr).lower())
            r_rem = self.fx.run_remove(DELETE_DATA="true")
            self.assertNotEqual(r_rem.returncode, 0)
            self.assertIn("drop-in", (r_rem.stdout + r_rem.stderr).lower())
            self.assertIn("bitmagnet", self.fx.pg_state()["databases"])
        bad_dropin.unlink()

        # 6. Finding 5 (remover): split POSTGRES_* vs POSTGRES_DSN mismatch warns and still purges verified DB
        env_path.write_text(orig_env + "POSTGRES_HOST=10.0.0.9\n", encoding="utf-8")
        env_path.chmod(0o600)
        r_warn_rem = self.fx.run_remove(DELETE_DATA="true")
        self.assertEqual(r_warn_rem.returncode, 0, r_warn_rem.stdout + r_warn_rem.stderr)
        self.assertIn("conflicting split variable", (r_warn_rem.stdout + r_warn_rem.stderr).lower())
        self.assertNotIn(db_pass, r_warn_rem.stdout + r_warn_rem.stderr)
        self.assertNotIn("bitmagnet", self.fx.pg_state()["databases"])

    def test_schema_version_drift_create_role_stderr_and_tmp_dl_cleanup(self) -> None:
        # Case 1: TMP_DL_DIR cleaned up on download failure and checksum mismatch
        res_dl = self.fx.run_install(AF_TEST_FAILURE="download-tar")
        self.assertNotEqual(res_dl.returncode, 0)
        self.assertIn("Failed to download or verify", res_dl.stdout + res_dl.stderr)
        self.assertEqual(list((self.fx.root / "var/tmp/aetherflow-scratch").glob("bitmagnet-dl-*")), [])

        # Case 2: CREATE ROLE failure logs sanitized diagnostic without leaking SCRAM verifier or plaintext password
        res_role = self.fx.run_install(AF_TEST_FAILURE="create-role-fail")
        self.assertNotEqual(res_role.returncode, 0)
        self.assertIn("Failed to create PostgreSQL role", res_role.stdout + res_role.stderr)
        log_text = self.fx.install_log()
        self.assertIn("simulated create role failure", log_text)
        self.assertIn("[REDACTED]", log_text)
        self.assertNotIn("SCRAM-SHA-256$", log_text)

        # Case 3: Same-version reinstall triggers backup when DB goose_db_version drifted from recorded .af-schema-version
        self.assertEqual(self.fx.run_install().returncode, 0)
        self.assertEqual(self.fx.pg_state()["dumped_databases"], [])
        res_drift = self.fx.run_install(
            AF_PACKAGE_ACTION="reinstall",
            AF_TEST_LATEST_VERSION="0.10.0",
            AF_TEST_PG_SCHEMA_VERSION="20240101000000",
        )
        self.assertEqual(res_drift.returncode, 0, res_drift.stdout + res_drift.stderr)
        self.assertEqual(self.fx.pg_state()["dumped_databases"], ["bitmagnet"])
        self.assertEqual(
            (self.fx.root / "etc/bitmagnet/.af-schema-version").read_text(encoding="utf-8").strip(),
            "20240101000000",
        )

    def test_budget_abort_before_restart_skips_db_restore_and_deadline_enforced(self) -> None:
        self.assertEqual(self.fx.run_install().returncode, 0)
        pg = self.fx.pg_state()
        pg["databases"]["bitmagnet"]["data"] = "pre-budget-abort-v1"
        self.fx.set_pg_state(pg)
        clock_file = self.fx.root / "var/tmp/test-clock.txt"

        # Case 1 (Finding 1/6): Deterministic clock-injected post-stage, pre-restart budget abort deletes dump
        # (after verifying unit was never started and goose_db_version is unchanged), clears
        # AF_ARCHIVE_DATABASE_BACKUP, does NOT start new binary, and rolls back binary/unit WITHOUT DB restore.
        clock_file.write_text("3255\n", encoding="utf-8")
        (self.fx.root / ".chown-hook-ran").unlink(missing_ok=True)
        self.fx.commands_log.unlink(missing_ok=True)
        res_prerestart = self.fx.run_install(
            AF_PACKAGE_ACTION="update",
            AF_TEST_LATEST_VERSION="0.10.1",
            AF_READINESS_ATTEMPTS=None,
            AF_TEST_PG_DB_SIZE_BYTES=str(1 * 1024 * 1024),
            AF_BITMAGNET_RUNNER_BUDGET_SECS="3600",
            AF_BITMAGNET_SAFETY_MARGIN_SECS="300",
            AF_BITMAGNET_CLOCK_FILE=str(clock_file),
            AF_TEST_CHOWN_ADVANCE_CLOCK_TO="3275",
            AF_TEST_SIMULATE_MIGRATION_WRITE="1",
            AF_TEST_MIGRATION_MARKER="must-never-run-0.10.1",
        )
        self.assertNotEqual(res_prerestart.returncode, 0)
        combined = res_prerestart.stdout + res_prerestart.stderr
        self.assertIn("refusing to start new binary", combined.lower())
        self.assertIn("need at least 30s", combined.lower())
        # DB was untouched and restore_configured_database was NOT invoked!
        pg_after = self.fx.pg_state()
        self.assertEqual(pg_after["databases"]["bitmagnet"]["data"], "pre-budget-abort-v1")
        self.assertEqual(pg_after["restored_databases"], [])
        # Failed attempt's dump was deleted and binary rolled back to 0.10.0
        self.assertEqual((self.fx.root / "opt/bitmagnet/.af-version").read_text(encoding="utf-8").strip(), "0.10.0")
        self.assertIn("bitmagnet-0.10.0-x86_64", (self.fx.root / "opt/bitmagnet/bitmagnet").read_text(encoding="utf-8"))
        self.assertEqual(
            [p for p in (self.fx.root / "opt").glob("bitmagnet.af-backup.*/database") if p.is_dir()],
            [],
        )
        self.assertTrue(self.fx.svc_state()["active"].get("af-bitmagnet.service"))

        # Case 2 (Findings 6 & 9): Realistic 30s migration floor enforced for version-changing updates even when
        # AF_READINESS_ATTEMPTS is lowered below 30 (e.g. AF_READINESS_ATTEMPTS=5).
        # 2a: Pre-stop refusal with 32s usable budget (< 3s DB est + 30s min_readiness = 33s).
        clock_file.write_text("3268\n", encoding="utf-8")
        stops_before = len(self.fx.svc_state().get("units_stopped", []))
        res_prestop_floor = self.fx.run_install(
            AF_PACKAGE_ACTION="update",
            AF_TEST_LATEST_VERSION="0.10.1",
            AF_READINESS_ATTEMPTS="5",
            AF_TEST_PG_DB_SIZE_BYTES=str(1 * 1024 * 1024),
            AF_BITMAGNET_RUNNER_BUDGET_SECS="3600",
            AF_BITMAGNET_SAFETY_MARGIN_SECS="300",
            AF_BITMAGNET_CLOCK_FILE=str(clock_file),
        )
        self.assertNotEqual(res_prestop_floor.returncode, 0)
        out_2a = res_prestop_floor.stdout + res_prestop_floor.stderr
        self.assertIn("refusing before stopping af-bitmagnet.service", out_2a.lower())
        self.assertIn("30s minimum readiness", out_2a.lower())
        self.assertEqual(len(self.fx.svc_state().get("units_stopped", [])), stops_before)

        # 2b: Pre-restart refusal with 15s remaining (< 30s migration floor, even with AF_READINESS_ATTEMPTS=5).
        clock_file.write_text("3255\n", encoding="utf-8")
        (self.fx.root / ".chown-hook-ran").unlink(missing_ok=True)
        res_window = self.fx.run_install(
            AF_PACKAGE_ACTION="update",
            AF_TEST_LATEST_VERSION="0.10.1",
            AF_READINESS_ATTEMPTS="5",
            AF_TEST_PG_DB_SIZE_BYTES=str(1 * 1024 * 1024),
            AF_BITMAGNET_RUNNER_BUDGET_SECS="3600",
            AF_BITMAGNET_SAFETY_MARGIN_SECS="300",
            AF_BITMAGNET_CLOCK_FILE=str(clock_file),
            AF_TEST_CHOWN_ADVANCE_CLOCK_TO="3284",
        )
        self.assertNotEqual(res_window.returncode, 0)
        out_2b = res_window.stdout + res_window.stderr
        self.assertIn("refusing to start new binary", out_2b.lower())
        self.assertIn("need at least 30s", out_2b.lower())
        self.assertEqual(self.fx.pg_state()["restored_databases"], [])

        # Case 3 (Finding 1 MAJOR): Readiness uses a wall-clock DEADLINE, not attempt count.
        # With 1s sleep per curl probe and 3s deadline (on steady reinstall), loop must stop in ~3s with <= 2 probes (not 30!).
        self.fx.readiness_probes_log.unlink(missing_ok=True)
        t0 = time.monotonic()
        res_deadline = self.fx.run_install(
            AF_PACKAGE_ACTION="reinstall",
            AF_TEST_LATEST_VERSION="0.10.0",
            AF_READINESS_ATTEMPTS="3",
            AF_TEST_CURL_SLEEP_SECS="1",
            AF_TEST_REAL_SLEEP="1",
            AF_TEST_FAILURE="readiness",
        )
        elapsed = time.monotonic() - t0
        self.assertNotEqual(res_deadline.returncode, 0)
        self.assertIn("within 3s deadline", res_deadline.stdout + res_deadline.stderr)
        probes = [
            json.loads(line)
            for line in self.fx.readiness_probes_log.read_text(encoding="utf-8").splitlines()
            if line.strip()
        ]
        # Each attempt takes ~1s curl + 1s sleep = ~2s, so a 3s deadline runs at most 2 probes!
        self.assertGreaterEqual(len(probes), 1)
        self.assertLessEqual(len(probes), 2, f"Expected deadline to bound probes <=2, got {len(probes)} in {elapsed:.2f}s")
        self.assertLess(elapsed, 20.0)

        # Case 4 (Finding 6): Steady-state same-version reinstall enforces a 10s minimum window (not 30s).
        clock_file.write_text("3292\n", encoding="utf-8")  # 8s remaining (< 10s steady window)
        res_steady_low = self.fx.run_install(
            AF_PACKAGE_ACTION="reinstall",
            AF_TEST_LATEST_VERSION="0.10.0",
            AF_READINESS_ATTEMPTS=None,
            AF_BITMAGNET_RUNNER_BUDGET_SECS="3600",
            AF_BITMAGNET_SAFETY_MARGIN_SECS="300",
            AF_BITMAGNET_CLOCK_FILE=str(clock_file),
        )
        self.assertNotEqual(res_steady_low.returncode, 0)
        out_steady_low = res_steady_low.stdout + res_steady_low.stderr
        self.assertIn("refusing to start new binary", out_steady_low.lower())
        self.assertIn("need at least 10s", out_steady_low.lower())

        clock_file.write_text("3285\n", encoding="utf-8")  # 15s remaining (>= 10s, < 30s default -> caps to 15s & succeeds)
        res_steady_ok = self.fx.run_install(
            AF_PACKAGE_ACTION="reinstall",
            AF_TEST_LATEST_VERSION="0.10.0",
            AF_READINESS_ATTEMPTS=None,
            AF_BITMAGNET_RUNNER_BUDGET_SECS="3600",
            AF_BITMAGNET_SAFETY_MARGIN_SECS="300",
            AF_BITMAGNET_CLOCK_FILE=str(clock_file),
        )
        self.assertEqual(res_steady_ok.returncode, 0, res_steady_ok.stdout + res_steady_ok.stderr)
        self.assertIn("capping bitmagnet readiness deadline from 30s to 15s", (res_steady_ok.stdout + res_steady_ok.stderr).lower())

    def test_sigkill_during_prestage_backup_leaves_old_binary_and_no_pending_marker(self) -> None:
        self.assertEqual(self.fx.run_install().returncode, 0)
        script = self.fx.root / "opt/AetherFlow/packages/package/install/installpackage-bitmagnet"
        env = self.fx._build_env(
            {
                "AF_PACKAGE_ACTION": "update",
                "AF_TEST_LATEST_VERSION": "0.10.1",
                "AF_TEST_PG_DUMP_SLEEP_SECS": "30",
            }
        )
        marker = self.fx.root / "pg-dump-started"
        marker.unlink(missing_ok=True)

        with subprocess.Popen(
            ["bash", str(script)],
            env=env,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
            start_new_session=True,
        ) as proc:
            try:
                deadline = time.monotonic() + 30.0
                while not marker.exists():
                    if proc.poll() is not None:
                        out, err = proc.communicate(timeout=5)
                        self.fail(f"Installer exited before pg_dump started (rc={proc.returncode}): {out}\n{err}")
                    if time.monotonic() > deadline:
                        self.fail("Timed out waiting for slow pg_dump to start")
                    time.sleep(0.05)
                # Simulate runner hard-timeout SIGKILL during pg_dump
                os.killpg(proc.pid, signal.SIGKILL)
                proc.wait(timeout=10)
            finally:
                if proc.poll() is None:
                    os.killpg(proc.pid, signal.SIGKILL)
                    proc.wait(timeout=10)

        # Finding 2: Old 0.10.0 binary intact, NO .af-archive-pending marker!
        self.assertEqual((self.fx.root / "opt/bitmagnet/.af-version").read_text(encoding="utf-8").strip(), "0.10.0")
        self.assertIn("bitmagnet-0.10.0-x86_64", (self.fx.root / "opt/bitmagnet/bitmagnet").read_text(encoding="utf-8"))
        pending = list((self.fx.root / "opt").glob("bitmagnet.af-backup.*/.af-archive-pending"))
        self.assertEqual(pending, [])
        # Pre-stage backup dir exists on /opt and will be pruned on the next retry
        prebackups = list((self.fx.root / "opt").glob(".bitmagnet-prebackup.*"))
        self.assertTrue(prebackups)

        # Retry update succeeds cleanly and cleans up the orphaned prebackup dir!
        res_retry = self.fx.run_install(AF_PACKAGE_ACTION="update", AF_TEST_LATEST_VERSION="0.10.1")
        self.assertEqual(res_retry.returncode, 0, res_retry.stdout + res_retry.stderr)
        self.assertEqual((self.fx.root / "opt/bitmagnet/.af-version").read_text(encoding="utf-8").strip(), "0.10.1")
        self.assertEqual(list((self.fx.root / "opt").glob(".bitmagnet-prebackup.*")), [])

    def test_schema_version_query_two_step_without_goose_table(self) -> None:
        # Finding 4: When public.goose_db_version does not exist yet, to_regclass is checked in a separate query first.
        res1 = self.fx.run_install(AF_TEST_PG_NO_GOOSE_TABLE="1")
        self.assertEqual(res1.returncode, 0, res1.stdout + res1.stderr)
        self.assertFalse((self.fx.root / "etc/bitmagnet/.af-schema-version").exists())

        self.fx.pg_invocations_file.unlink(missing_ok=True)
        res2 = self.fx.run_install(
            AF_PACKAGE_ACTION="reinstall",
            AF_TEST_LATEST_VERSION="0.10.0",
            AF_TEST_PG_NO_GOOSE_TABLE="1",
        )
        self.assertEqual(res2.returncode, 0, res2.stdout + res2.stderr)
        psql_cmds = [
            c
            for inv in self.fx.pg_invocations()
            if inv.get("tool") == "psql"
            for c in inv.get("commands", [])
        ]
        self.assertTrue(any("to_regclass('public.goose_db_version')" in c for c in psql_cmds))
        self.assertFalse(any("FROM public.goose_db_version" in c for c in psql_cmds))

    def test_runner_budget_cap_and_safety_margin_floor_under_lifecycle_action(self) -> None:
        # Finding 6: Under AF_LIFECYCLE_ACTION, cap RUNNER_BUDGET_SECS at 3600 and floor SAFETY_MARGIN_SECS at 300 with print_warn
        self.assertEqual(self.fx.run_install().returncode, 0)
        res = self.fx.run_install(
            AF_LIFECYCLE_ACTION="update",
            AF_PACKAGE_ACTION="update",
            AF_TEST_LATEST_VERSION="0.10.1",
            AF_READINESS_ATTEMPTS=None,
            AF_TEST_PG_DB_SIZE_BYTES=str(1 * 1024 * 1024),
            AF_BITMAGNET_RUNNER_BUDGET_SECS="7200",
            AF_BITMAGNET_SAFETY_MARGIN_SECS="30",
            AF_BITMAGNET_ELAPSED_SECS_OFFSET="3290",
        )
        self.assertNotEqual(res.returncode, 0)
        combined = res.stdout + res.stderr
        self.assertIn("exceeds the af-runner hard limit (3600s)", combined)
        self.assertIn("below the minimum runner safety margin (300s)", combined)
        self.assertIn("runner time budget", combined.lower())

    def test_dropin_paths_usr_local_and_systemctl_show_environment_refusal(self) -> None:
        # Finding 7: /usr/local/lib/systemd/system drop-ins, systemctl show -p DropInPaths, and systemctl show-environment
        self.assertEqual(self.fx.run_install().returncode, 0)

        # 1. /usr/local/lib/systemd/system/af-bitmagnet.service.d drop-in refused by installer & remover
        usr_local_dir = self.fx.root / "usr/local/lib/systemd/system/af-bitmagnet.service.d"
        usr_local_dir.mkdir(parents=True, exist_ok=True)
        usr_local_conf = usr_local_dir / "99-override.conf"
        usr_local_conf.write_text("[Service]\nEnvironment=POSTGRES_HOST=10.0.0.9\n", encoding="utf-8")
        r_ins1 = self.fx.run_install(AF_PACKAGE_ACTION="reinstall")
        self.assertNotEqual(r_ins1.returncode, 0)
        self.assertIn("drop-in", (r_ins1.stdout + r_ins1.stderr).lower())
        r_rem1 = self.fx.run_remove(DELETE_DATA="true")
        self.assertNotEqual(r_rem1.returncode, 0)
        self.assertIn("drop-in", (r_rem1.stdout + r_rem1.stderr).lower())
        usr_local_conf.unlink()

        # 2. Hierarchical drop-in discovered via systemctl show -p DropInPaths refused by installer & remover
        hier_dir = self.fx.root / "etc/systemd/system/service.d"
        hier_dir.mkdir(parents=True, exist_ok=True)
        hier_conf = hier_dir / "99-global.conf"
        hier_conf.write_text("[Service]\nEnvironmentFile=/tmp/rogue-global.env\n", encoding="utf-8")
        r_ins2 = self.fx.run_install(
            AF_PACKAGE_ACTION="reinstall",
            AF_TEST_SYSTEMCTL_DROPIN_PATHS=str(hier_conf),
        )
        self.assertNotEqual(r_ins2.returncode, 0)
        self.assertIn("drop-in", (r_ins2.stdout + r_ins2.stderr).lower())
        r_rem2 = self.fx.run_remove(
            DELETE_DATA="true",
            AF_TEST_SYSTEMCTL_DROPIN_PATHS=str(hier_conf),
        )
        self.assertNotEqual(r_rem2.returncode, 0)
        self.assertIn("drop-in", (r_rem2.stdout + r_rem2.stderr).lower())
        hier_conf.unlink()

        # 3. systemctl show-environment setting POSTGRES_*/PG*/EXTRA_CONFIG_FILES/XDG_CONFIG_HOME refused without leaking secret values
        secret_pw = "SUPER_SECRET_PG_MANAGER_ENV_42"
        for env_line, expected_key in (
            (f"PGPASSWORD={secret_pw}", "PGPASSWORD"),
            ("POSTGRES_HOST=10.0.0.9", "POSTGRES_HOST"),
            ("EXTRA_CONFIG_FILES=/tmp/extra.yml", "EXTRA_CONFIG_FILES"),
            ("XDG_CONFIG_HOME=/tmp/xdg", "XDG_CONFIG_HOME"),
        ):
            r_ins3 = self.fx.run_install(
                AF_PACKAGE_ACTION="reinstall",
                AF_TEST_SYSTEMCTL_SHOW_ENV=env_line,
            )
            self.assertNotEqual(r_ins3.returncode, 0)
            self.assertIn(expected_key, r_ins3.stdout + r_ins3.stderr)
            self.assertNotIn(secret_pw, r_ins3.stdout + r_ins3.stderr + self.fx.install_log())
            r_rem3 = self.fx.run_remove(
                DELETE_DATA="true",
                AF_TEST_SYSTEMCTL_SHOW_ENV=env_line,
            )
            self.assertNotEqual(r_rem3.returncode, 0)
            self.assertIn(expected_key, r_rem3.stdout + r_rem3.stderr)
            self.assertNotIn(secret_pw, r_rem3.stdout + r_rem3.stderr + self.fx.remove_log())

    def test_prestage_pyyaml_rollback_on_partial_apt_and_stage_failure(self) -> None:
        # Finding 8: python3-yaml recorded for rollback in pre-stage cleanup path (partial apt failure & pre-stage refusal)
        # Case 1: Partial apt-get install fails after unpacking python3-yaml -> rolled back
        self.fx.commands_log.unlink(missing_ok=True)
        (self.fx.root / "pyyaml-installed").unlink(missing_ok=True)
        res_apt = self.fx.run_install(
            AF_TEST_PYYAML_PREINSTALLED="0",
            AF_TEST_APT_FAIL_AFTER_PYYAML="1",
        )
        self.assertNotEqual(res_apt.returncode, 0)
        self.assertIn("apt-get install failed", res_apt.stdout + res_apt.stderr)
        apt_cmds = [c for c in self.fx.commands() if c and c[0] == "apt-get"]
        self.assertTrue(any("remove" in c and "python3-yaml" in c for c in apt_cmds), apt_cmds)
        self.assertFalse((self.fx.root / "pyyaml-installed").exists())

        # Case 2: stage_app_archive fails mid-stage (after replacing EXIT trap) -> rollback hook still rolls back python3-yaml
        self.assertEqual(self.fx.run_install().returncode, 0)
        self.fx.commands_log.unlink(missing_ok=True)
        (self.fx.root / "pyyaml-installed").unlink(missing_ok=True)
        _write_executable(
            self.fx.mock_bin / "install",
            '#!/bin/sh\ncase "$*" in *pre_versions*) echo "install: simulated ENOSPC" >&2; exit 1;; esac\n'
            'exec /usr/bin/install "$@"\n',
        )
        try:
            res_stage = self.fx.run_install(
                AF_PACKAGE_ACTION="update",
                AF_TEST_LATEST_VERSION="0.10.1",
                AF_TEST_PYYAML_PREINSTALLED="0",
            )
            self.assertNotEqual(res_stage.returncode, 0)
            apt_cmds2 = [c for c in self.fx.commands() if c and c[0] == "apt-get"]
            self.assertTrue(any("install" in c and "python3-yaml" in c for c in apt_cmds2), apt_cmds2)
            self.assertTrue(any("remove" in c and "python3-yaml" in c for c in apt_cmds2), apt_cmds2)
            self.assertFalse((self.fx.root / "pyyaml-installed").exists())
        finally:
            (self.fx.mock_bin / "install").unlink(missing_ok=True)

    def test_write_lock_closes_fd9_and_extracted_tree_modes_normalized(self) -> None:
        # write_lock sees fd 9 closed; extracted archive tree modes normalized under umask 077;
        # v4.1.0 AF_UPDATE_CHANNEL=stable compatibility verified.
        self.fx.publish_release("0.10.3", include_restrictive_subdir=True)
        res = self.fx.run_install(AF_TEST_LATEST_VERSION="0.10.3", AF_UPDATE_CHANNEL="stable")
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        self.assertEqual((self.fx.root / "write-lock-fd9.txt").read_text(encoding="utf-8").strip(), "closed")
        self.assertEqual(stat.S_IMODE((self.fx.root / "opt/bitmagnet").stat().st_mode), 0o755)
        self.assertEqual(stat.S_IMODE((self.fx.root / "opt/bitmagnet/bitmagnet").stat().st_mode), 0o755)
        self.assertEqual(stat.S_IMODE((self.fx.root / "opt/bitmagnet/share").stat().st_mode), 0o755)
        self.assertEqual(stat.S_IMODE((self.fx.root / "opt/bitmagnet/share/readme.txt").stat().st_mode), 0o644)

    def test_f1_stage_failure_before_stage_stop_restarts_service_and_cleans_orphans(self) -> None:
        # F1 inverted + staging headroom pre-check:
        # Part 1: headroom pre-check refuses low /opt space for state-dir staging copy BEFORE stopping service.
        self.assertEqual(self.fx.run_install().returncode, 0)
        (self.fx.root / "var/lib/bitmagnet/state-blob.bin").write_bytes(b"x" * (2 * 1024 * 1024))
        stops_before = len(self.fx.svc_state().get("units_stopped", []))
        res_stage_space = self.fx.run_install(
            AF_PACKAGE_ACTION="reinstall",
            AF_TEST_DF_BACKUP_AVAIL_KB=str(4 * 1024),  # 4 MiB < 2 MiB state + 1 MiB meta + 16 MiB margin
        )
        self.assertNotEqual(res_stage_space.returncode, 0)
        self.assertIn("insufficient free disk space", (res_stage_space.stdout + res_stage_space.stderr).lower())
        self.assertEqual(len(self.fx.svc_state().get("units_stopped", [])), stops_before)
        self.assertTrue(self.fx.svc_state()["active"].get("af-bitmagnet.service"))
        (self.fx.root / "var/lib/bitmagnet/state-blob.bin").unlink()

        # Part 2: Failure inside stage_app_archive (after trap replacement, before stage's own stop) restarts
        # old service, cleans /opt/.bitmagnet-prebackup.* and bitmagnet-tx-*, rolls back python3-yaml, and
        # disarms the pre-stage dead-man guard + removes .af-prestage-was-active.
        (self.fx.root / "pyyaml-installed").unlink(missing_ok=True)
        _write_executable(
            self.fx.mock_bin / "install",
            '#!/bin/sh\ncase "$*" in *pre_versions*) echo "install: simulated ENOSPC" >&2; exit 1;; esac\n'
            'exec /usr/bin/install "$@"\n',
        )
        try:
            res = self.fx.run_install(
                AF_PACKAGE_ACTION="update",
                AF_TEST_LATEST_VERSION="0.10.1",
                AF_TEST_PG_DB_SIZE_BYTES=str(1024 * 1024),
                AF_TEST_PYYAML_PREINSTALLED="0",
            )
        finally:
            (self.fx.mock_bin / "install").unlink(missing_ok=True)
        out = res.stdout + res.stderr
        self.assertNotEqual(res.returncode, 0, out)
        self.assertTrue(self.fx.svc_state()["active"].get("af-bitmagnet.service"), "old service must be restarted")
        self.assertEqual(list((self.fx.root / "opt").glob(".bitmagnet-prebackup.*")), [])
        self.assertEqual(list((self.fx.root / "var/tmp/aetherflow-scratch").glob("bitmagnet-tx-*")), [])
        self.assertFalse((self.fx.root / "pyyaml-installed").exists())
        self.assertFalse((self.fx.root / "etc/bitmagnet/.af-prestage-was-active").exists())
        self.assertEqual((self.fx.root / "opt/bitmagnet/.af-version").read_text(encoding="utf-8").strip(), "0.10.0")
        timers = self.fx.systemd_run_state().get("timers", {})
        self.assertTrue(timers, "guard timer should have been armed before pre-stage stop")
        for tinfo in timers.values():
            self.assertFalse(tinfo.get("armed"), f"guard timer must be disarmed on rollback: {tinfo}")

    def test_f2_sigkill_prestage_guard_and_was_active_marker(self) -> None:
        # F2 inverted: dead-man systemd-run guard armed before pre-stage stop and cleaned on success/abort;
        # after SIGKILL the guard command restarts af-bitmagnet.service iff no .af-archive-pending exists;
        # and the persisted 0600 marker causes the next run to restore the service on abort or completion.
        self.assertEqual(self.fx.run_install().returncode, 0)

        # 1. Successful version-changing update arms guard BEFORE stop and disarms it + removes marker on success.
        self.fx.commands_log.unlink(missing_ok=True)
        res_ok = self.fx.run_install(AF_PACKAGE_ACTION="update", AF_TEST_LATEST_VERSION="0.10.1")
        self.assertEqual(res_ok.returncode, 0, res_ok.stdout + res_ok.stderr)
        cmds = self.fx.commands()
        idx_srun = next(i for i, c in enumerate(cmds) if c and c[0] == "systemd-run")
        idx_stop = next(
            i for i, c in enumerate(cmds)
            if len(c) >= 3 and c[0] == "systemctl" and c[1] == "stop" and any("af-bitmagnet" in a for a in c[2:])
        )
        self.assertLess(idx_srun, idx_stop, "dead-man guard must be armed BEFORE stopping af-bitmagnet.service")
        self.assertFalse((self.fx.root / "etc/bitmagnet/.af-prestage-was-active").exists())
        for tinfo in self.fx.systemd_run_state().get("timers", {}).values():
            self.assertFalse(tinfo.get("armed"))

        # 2. Pre-stage abort (pg_dump failure) disarms guard and removes marker while restarting old service.
        self.fx.publish_release("0.10.2")
        res_abort = self.fx.run_install(
            AF_PACKAGE_ACTION="update",
            AF_TEST_LATEST_VERSION="0.10.2",
            AF_TEST_FAILURE="db-backup",
        )
        self.assertNotEqual(res_abort.returncode, 0)
        self.assertTrue(self.fx.svc_state()["active"].get("af-bitmagnet.service"))
        self.assertFalse((self.fx.root / "etc/bitmagnet/.af-prestage-was-active").exists())
        for tinfo in self.fx.systemd_run_state().get("timers", {}).values():
            self.assertFalse(tinfo.get("armed"))

        # 3. SIGKILL during pre-stage pg_dump leaves guard armed + 0600 marker intact; guard command respects pending marker.
        script = self.fx.root / "opt/AetherFlow/packages/package/install/installpackage-bitmagnet"
        env = self.fx._build_env(
            {
                "AF_PACKAGE_ACTION": "update",
                "AF_TEST_LATEST_VERSION": "0.10.2",
                "AF_TEST_PG_DUMP_SLEEP_SECS": "30",
            }
        )
        pg_marker = self.fx.root / "pg-dump-started"
        pg_marker.unlink(missing_ok=True)
        with subprocess.Popen(
            ["bash", str(script)],
            env=env,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
            start_new_session=True,
        ) as proc:
            try:
                deadline = time.monotonic() + 30.0
                while not pg_marker.exists():
                    self.assertIsNone(proc.poll(), "installer exited before pg_dump started")
                    self.assertLess(time.monotonic(), deadline)
                    time.sleep(0.05)
                os.killpg(proc.pid, signal.SIGKILL)
                proc.wait(timeout=10)
            finally:
                if proc.poll() is None:
                    os.killpg(proc.pid, signal.SIGKILL)
                    proc.wait(timeout=10)

        self.assertFalse(self.fx.svc_state()["active"].get("af-bitmagnet.service"))
        was_active_marker = self.fx.root / "etc/bitmagnet/.af-prestage-was-active"
        self.assertTrue(was_active_marker.is_file())
        self.assertEqual(stat.S_IMODE(was_active_marker.stat().st_mode), 0o600)
        self.assertEqual(was_active_marker.read_text(encoding="utf-8").strip(), "1")
        armed_timers = [t for t in self.fx.systemd_run_state().get("timers", {}).values() if t.get("armed")]
        self.assertEqual(len(armed_timers), 1, armed_timers)
        guard_cmd = armed_timers[0]["cmd"]
        self.assertTrue(guard_cmd and guard_cmd[0] == "/bin/sh", guard_cmd)

        # 3a. When an .af-archive-pending backup exists, firing the guard command must NOT start af-bitmagnet.service!
        fake_pend = self.fx.root / "opt/bitmagnet.af-backup.pend99"
        fake_pend.mkdir(parents=True, exist_ok=True)
        (fake_pend / ".af-archive-pending").write_text("", encoding="utf-8")
        try:
            guard_skip = subprocess.run(guard_cmd, env=self.fx._build_env(), capture_output=True, text=True, timeout=30)
            self.assertEqual(guard_skip.returncode, 0, guard_skip.stdout + guard_skip.stderr)
            self.assertFalse(self.fx.svc_state()["active"].get("af-bitmagnet.service"))
        finally:
            shutil.rmtree(fake_pend, ignore_errors=True)

        # 3b. With no .af-archive-pending backup, firing the guard command restarts af-bitmagnet.service!
        guard_fire = subprocess.run(guard_cmd, env=self.fx._build_env(), capture_output=True, text=True, timeout=30)
        self.assertEqual(guard_fire.returncode, 0, guard_fire.stdout + guard_fire.stderr)
        self.assertTrue(self.fx.svc_state()["active"].get("af-bitmagnet.service"))

        # 4. Marker honoured on next run when service is still inactive (before guard fires):
        # even if the next run aborts early (download failure), it warns and restores af-bitmagnet.service!
        st = self.fx.svc_state()
        st["active"]["af-bitmagnet.service"] = False
        self.fx.set_svc_state(st)
        (self.fx.root / ".bm-active").unlink(missing_ok=True)
        self.fx.sync_proc()
        self.assertTrue(was_active_marker.is_file())

        res_next_abort = self.fx.run_install(
            AF_PACKAGE_ACTION="update",
            AF_TEST_LATEST_VERSION="0.10.2",
            AF_TEST_FAILURE="download-tar",
        )
        self.assertNotEqual(res_next_abort.returncode, 0)
        self.assertIn(".af-prestage-was-active", res_next_abort.stdout + res_next_abort.stderr)
        self.assertTrue(self.fx.svc_state()["active"].get("af-bitmagnet.service"))
        self.assertFalse(was_active_marker.exists())

        # 5. Tampered .af-prestage-was-active marker (mode 0644) fails closed without deleting marker.
        was_active_marker.write_text("1\n", encoding="utf-8")
        was_active_marker.chmod(0o644)
        res_bad_marker = self.fx.run_install(AF_PACKAGE_ACTION="reinstall", AF_TEST_LATEST_VERSION="0.10.1")
        self.assertNotEqual(res_bad_marker.returncode, 0)
        self.assertIn("pre-stage marker", (res_bad_marker.stdout + res_bad_marker.stderr).lower())
        self.assertTrue(was_active_marker.is_file())
        was_active_marker.unlink()

    def test_f3_pending_marker_refuses_early_and_preserves_prebackup(self) -> None:
        # F3 inverted: leftover .af-archive-pending refuses right after argument validation —
        # BEFORE apt-get, download, prune, systemctl stop, or pg_dump — and preserves prebackup dumps.
        self.assertEqual(self.fx.run_install().returncode, 0)
        pend = self.fx.root / "opt/bitmagnet.af-backup.pend01"
        pend.mkdir()
        (pend / ".af-archive-owner").write_text("af-bitmagnet\n", encoding="utf-8")
        (pend / ".af-archive-pending").write_text("", encoding="utf-8")
        pre = self.fx.root / "opt/.bitmagnet-prebackup.keep01/database"
        pre.mkdir(parents=True)
        (pre / "database.sql").write_text("-- only pre-migration dump\n", encoding="utf-8")
        (pre / ".af-database-ready").write_text("bitmagnet\n", encoding="utf-8")
        self.fx.commands_log.unlink(missing_ok=True)
        self.fx.pg_invocations_file.unlink(missing_ok=True)

        res = self.fx.run_install(
            AF_PACKAGE_ACTION="update",
            AF_TEST_LATEST_VERSION="0.10.1",
            AF_TEST_PG_DB_SIZE_BYTES=str(1024 * 1024),
        )
        out = res.stdout + res.stderr
        self.assertNotEqual(res.returncode, 0)
        self.assertIn("interrupted application update", out)
        self.assertTrue(pre.parent.exists(), "pre-stage backup must NOT be pruned while pending backup exists")
        self.assertEqual(self.fx.commands(), [], f"expected zero apt/curl/systemctl/pg_dump calls, got {self.fx.commands()}")
        self.assertEqual(self.fx.pg_invocations(), [])
        self.assertTrue(self.fx.svc_state()["active"].get("af-bitmagnet.service"))

    def test_f4_prerestart_abort_verifies_unit_state_and_schema_before_deleting_dump(self) -> None:
        # F4 inverted: if an out-of-band start mutates the DB (schema version and/or unit start state changes)
        # between pre-stage stop and the pre-restart abort, the installer MUST keep the dump so rollback restores DB!
        self.assertEqual(self.fx.run_install().returncode, 0)
        clock_file = self.fx.root / "var/tmp/test-clock-f4.txt"

        # Case 1: Out-of-band start advances goose_db_version before pre-restart budget abort -> DB restored!
        pg = self.fx.pg_state()
        pg["databases"]["bitmagnet"]["data"] = "pre-update-v1"
        pg["databases"]["bitmagnet"]["schema_version"] = "20250217000000"
        pg["restored_databases"] = []
        self.fx.set_pg_state(pg)
        clock_file.write_text("3255\n", encoding="utf-8")

        orig_chown = (self.fx.mock_bin / "chown").read_text(encoding="utf-8")
        try:
            _write_executable(
                self.fx.mock_bin / "chown",
                f"""#!{sys.executable}
import json, os, pathlib, sys
root = pathlib.Path(os.environ["AF_FIXTURE_ROOT"])
flag = root / ".f4-case1-done"
if "/opt/bitmagnet" in " ".join(sys.argv[1:]) and not flag.exists():
    flag.write_text("1")
    pf = root / "pg-state.json"
    st = json.loads(pf.read_text())
    st["databases"]["bitmagnet"]["data"] = "migrated-by-out-of-band-start"
    st["databases"]["bitmagnet"]["schema_version"] = "20260101000000"
    pf.write_text(json.dumps(st, indent=2))
    pathlib.Path(os.environ["AF_BITMAGNET_CLOCK_FILE"]).write_text("3275\\n")
""",
            )
            res1 = self.fx.run_install(
                AF_PACKAGE_ACTION="update",
                AF_TEST_LATEST_VERSION="0.10.1",
                AF_READINESS_ATTEMPTS=None,
                AF_TEST_PG_DB_SIZE_BYTES=str(1024 * 1024),
                AF_BITMAGNET_CLOCK_FILE=str(clock_file),
            )
            out1 = res1.stdout + res1.stderr
            self.assertNotEqual(res1.returncode, 0)
            self.assertIn("refusing to start new binary", out1.lower())
            self.assertIn("keeping database backup", out1.lower())
            pg_after1 = self.fx.pg_state()
            self.assertEqual(pg_after1["databases"]["bitmagnet"]["data"], "pre-update-v1")
            self.assertIn("bitmagnet", pg_after1["restored_databases"])
            self.assertEqual((self.fx.root / "opt/bitmagnet/.af-version").read_text(encoding="utf-8").strip(), "0.10.0")

            # Case 2: Out-of-band unit start bumps ActiveEnterTimestampMonotonic (even with unchanged schema version)
            # before pre-restart budget abort -> DB restored!
            pg = self.fx.pg_state()
            pg["databases"]["bitmagnet"]["data"] = "pre-update-v1"
            pg["databases"]["bitmagnet"]["schema_version"] = "20250217000000"
            pg["restored_databases"] = []
            self.fx.set_pg_state(pg)
            clock_file.write_text("3255\n", encoding="utf-8")
            _write_executable(
                self.fx.mock_bin / "chown",
                f"""#!{sys.executable}
import json, os, pathlib, sys
root = pathlib.Path(os.environ["AF_FIXTURE_ROOT"])
flag = root / ".f4-case2-done"
if "/opt/bitmagnet" in " ".join(sys.argv[1:]) and not flag.exists():
    flag.write_text("1")
    pf = root / "pg-state.json"
    st = json.loads(pf.read_text())
    st["databases"]["bitmagnet"]["data"] = "migrated-same-schema"
    pf.write_text(json.dumps(st, indent=2))
    sf = root / "svc-state.json"
    sv = json.loads(sf.read_text())
    sv.setdefault("active_enter_mono", {{}})["af-bitmagnet.service"] = int(sv.get("mono_clock", 1000000)) + 5000000
    sf.write_text(json.dumps(sv, indent=2))
    pathlib.Path(os.environ["AF_BITMAGNET_CLOCK_FILE"]).write_text("3275\\n")
""",
            )
            res2 = self.fx.run_install(
                AF_PACKAGE_ACTION="update",
                AF_TEST_LATEST_VERSION="0.10.1",
                AF_READINESS_ATTEMPTS=None,
                AF_TEST_PG_DB_SIZE_BYTES=str(1024 * 1024),
                AF_BITMAGNET_CLOCK_FILE=str(clock_file),
            )
            out2 = res2.stdout + res2.stderr
            self.assertNotEqual(res2.returncode, 0)
            self.assertIn("refusing to start new binary", out2.lower())
            self.assertIn("keeping database backup", out2.lower())
            pg_after2 = self.fx.pg_state()
            self.assertEqual(pg_after2["databases"]["bitmagnet"]["data"], "pre-update-v1")
            self.assertIn("bitmagnet", pg_after2["restored_databases"])

            # Case 3: Foreign listener appears before restart AND unit was started out-of-band ->
            # refuse_foreign_bitmagnet_listener abort path also keeps DB backup so rollback restores DB!
            pg = self.fx.pg_state()
            pg["databases"]["bitmagnet"]["data"] = "pre-update-v1"
            pg["databases"]["bitmagnet"]["schema_version"] = "20250217000000"
            pg["restored_databases"] = []
            self.fx.set_pg_state(pg)
            self.fx.clear_foreign_listeners()
            _write_executable(
                self.fx.mock_bin / "chown",
                f"""#!{sys.executable}
import json, os, pathlib, sys
root = pathlib.Path(os.environ["AF_FIXTURE_ROOT"])
flag = root / ".f4-case3-done"
if "/opt/bitmagnet" in " ".join(sys.argv[1:]) and not flag.exists():
    flag.write_text("1")
    pf = root / "pg-state.json"
    st = json.loads(pf.read_text())
    st["databases"]["bitmagnet"]["data"] = "migrated-before-foreign-abort"
    st["databases"]["bitmagnet"]["schema_version"] = "20260202000000"
    pf.write_text(json.dumps(st, indent=2))
""",
            )
            res3 = self.fx.run_install(
                AF_PACKAGE_ACTION="update",
                AF_TEST_LATEST_VERSION="0.10.1",
                AF_TEST_PG_DB_SIZE_BYTES=str(1024 * 1024),
                AF_TEST_FAILURE="foreign-between-stop-and-start",
            )
            out3 = res3.stdout + res3.stderr
            self.assertNotEqual(res3.returncode, 0)
            self.assertIn("foreign process is already listening", out3.lower())
            self.assertIn("keeping database backup", out3.lower())
            pg_after3 = self.fx.pg_state()
            self.assertEqual(pg_after3["databases"]["bitmagnet"]["data"], "pre-update-v1")
            self.assertIn("bitmagnet", pg_after3["restored_databases"])
            self.fx.clear_foreign_listeners()
        finally:
            _write_executable(self.fx.mock_bin / "chown", orig_chown)

    def test_v1_post_backup_budget_abort_restarts_old_service(self) -> None:
        # V1: Post-backup, pre-stage budget abort restarts old service, cleans prebackup dir, leaves no pending marker.
        self.assertEqual(self.fx.run_install().returncode, 0)
        clock_file = self.fx.root / "var/tmp/test-clock-v1.txt"
        clock_file.write_text("3255\n", encoding="utf-8")
        res = self.fx.run_install(
            AF_PACKAGE_ACTION="update",
            AF_TEST_LATEST_VERSION="0.10.1",
            AF_READINESS_ATTEMPTS=None,
            AF_TEST_PG_DB_SIZE_BYTES=str(1024 * 1024),
            AF_BITMAGNET_CLOCK_FILE=str(clock_file),
            AF_TEST_PG_DUMP_ADVANCE_CLOCK_TO="3275",
        )
        out = res.stdout + res.stderr
        self.assertNotEqual(res.returncode, 0)
        self.assertIn("aborting before staging", out)
        self.assertTrue(self.fx.svc_state()["active"].get("af-bitmagnet.service"))
        self.assertEqual(list((self.fx.root / "opt").glob(".bitmagnet-prebackup.*")), [])
        self.assertEqual(list((self.fx.root / "opt").glob("bitmagnet.af-backup.*/.af-archive-pending")), [])
        self.assertEqual((self.fx.root / "opt/bitmagnet/.af-version").read_text(encoding="utf-8").strip(), "0.10.0")
        self.assertFalse((self.fx.root / "etc/bitmagnet/.af-prestage-was-active").exists())
        for tinfo in self.fx.systemd_run_state().get("timers", {}).values():
            self.assertFalse(tinfo.get("armed"))

    def test_v2_public_bind_marker_negative_validation(self) -> None:
        # V2: public-bind marker validation fails closed on bad mode, bad content, hardlink, and explicit env=0.
        self.assertEqual(self.fx.run_install().returncode, 0)
        self.assertEqual(
            self.fx.run_install(
                AF_PACKAGE_ACTION="reinstall",
                AF_BIND_ADDRESS="0.0.0.0",
                AF_BITMAGNET_ALLOW_PUBLIC_BIND="1",
            ).returncode,
            0,
        )
        marker = self.fx.root / "etc/bitmagnet/.af-allow-public-bind"
        marker.chmod(0o644)
        r_mode = self.fx.run_install(AF_PACKAGE_ACTION="reinstall")
        self.assertNotEqual(r_mode.returncode, 0)
        self.assertIn("permissions or ownership", (r_mode.stdout + r_mode.stderr).lower())

        marker.chmod(0o600)
        marker.write_text("yes\n", encoding="utf-8")
        marker.chmod(0o600)
        r_content = self.fx.run_install(AF_PACKAGE_ACTION="reinstall")
        self.assertNotEqual(r_content.returncode, 0)
        self.assertIn("invalid public-bind marker content", (r_content.stdout + r_content.stderr).lower())

        marker.write_text("1\n", encoding="utf-8")
        marker.chmod(0o600)
        hl = self.fx.root / "etc/bitmagnet/hl"
        os.link(marker, hl)
        try:
            r_hl = self.fx.run_install(AF_PACKAGE_ACTION="reinstall")
            self.assertNotEqual(r_hl.returncode, 0)
            self.assertIn("single-link", (r_hl.stdout + r_hl.stderr).lower())
        finally:
            hl.unlink(missing_ok=True)

        r_env0 = self.fx.run_install(AF_PACKAGE_ACTION="reinstall", AF_BITMAGNET_ALLOW_PUBLIC_BIND="0")
        self.assertNotEqual(r_env0.returncode, 0)
        self.assertIn("non-loopback", (r_env0.stdout + r_env0.stderr).lower())

        r_ok = self.fx.run_install(AF_PACKAGE_ACTION="reinstall")
        self.assertEqual(r_ok.returncode, 0, r_ok.stdout + r_ok.stderr)

    def test_n1_global_proxy_dropin_allowed_while_sensitive_and_unit_dropins_refused(self) -> None:
        # N1 inverted: host-wide service.d drop-in setting unrelated Environment= (e.g. HTTPS_PROXY) is allowed
        # in both installer and remover; sensitive vars & EnvironmentFile= in service.d are refused;
        # strict rules remain in force for af-bitmagnet.service.d.
        self.assertEqual(self.fx.run_install().returncode, 0)
        global_dir = self.fx.root / "etc/systemd/system/service.d"
        global_dir.mkdir(parents=True, exist_ok=True)
        proxy_conf = global_dir / "50-proxy.conf"
        proxy_conf.write_text("[Service]\nEnvironment=HTTPS_PROXY=http://proxy.example:3128 NO_PROXY=localhost\n", encoding="utf-8")

        # 1. Unrelated host-wide proxy drop-in succeeds in installer
        res_ins_ok = self.fx.run_install(AF_PACKAGE_ACTION="reinstall", AF_TEST_SYSTEMCTL_DROPIN_PATHS=str(proxy_conf))
        self.assertEqual(res_ins_ok.returncode, 0, res_ins_ok.stdout + res_ins_ok.stderr)

        # 2. Sensitive assignments and EnvironmentFile= in host-wide service.d are refused in installer AND remover
        for directive, label in (
            ("[Service]\nEnvironment=HTTPS_PROXY=http://p:3128 POSTGRES_HOST=10.0.0.9\n", "POSTGRES_HOST"),
            ("[Service]\nEnvironment=PGHOST=10.0.0.9\n", "PGHOST"),
            ("[Service]\nEnvironment=EXTRA_CONFIG_FILES=/tmp/extra.yml\n", "EXTRA_CONFIG_FILES"),
            ("[Service]\nEnvironment=XDG_CONFIG_HOME=/tmp/xdg\n", "XDG_CONFIG_HOME"),
            ("[Service]\nEnvironment=HTTP_SERVER_LOCAL_ADDRESS=0.0.0.0:9999\n", "HTTP_SERVER_LOCAL_ADDRESS"),
            ("[Service]\nEnvironment=DHT_SERVER_PORT=4444\n", "DHT_SERVER_PORT"),
            ("[Service]\nEnvironmentFile=/tmp/global.env\n", "EnvironmentFile"),
        ):
            bad_global = global_dir / "60-bad.conf"
            bad_global.write_text(directive, encoding="utf-8")
            r_ins = self.fx.run_install(AF_PACKAGE_ACTION="reinstall", AF_TEST_SYSTEMCTL_DROPIN_PATHS=str(bad_global))
            self.assertNotEqual(r_ins.returncode, 0, f"Expected installer refusal for global {label}")
            self.assertIn("drop-in", (r_ins.stdout + r_ins.stderr).lower())
            r_rem = self.fx.run_remove(DELETE_DATA="true", AF_TEST_SYSTEMCTL_DROPIN_PATHS=str(bad_global))
            self.assertNotEqual(r_rem.returncode, 0, f"Expected remover refusal for global {label}")
            self.assertIn("drop-in", (r_rem.stdout + r_rem.stderr).lower())
            bad_global.unlink()

        # 3. Same HTTPS_PROXY in unit-specific af-bitmagnet.service.d is STILL refused (strict rules preserved)
        unit_dir = self.fx.root / "etc/systemd/system/af-bitmagnet.service.d"
        unit_dir.mkdir(parents=True, exist_ok=True)
        unit_proxy = unit_dir / "50-proxy.conf"
        unit_proxy.write_text("[Service]\nEnvironment=HTTPS_PROXY=http://proxy.example:3128\n", encoding="utf-8")
        r_unit_ins = self.fx.run_install(AF_PACKAGE_ACTION="reinstall")
        self.assertNotEqual(r_unit_ins.returncode, 0)
        self.assertIn("drop-in", (r_unit_ins.stdout + r_unit_ins.stderr).lower())
        r_unit_rem = self.fx.run_remove(DELETE_DATA="true")
        self.assertNotEqual(r_unit_rem.returncode, 0)
        self.assertIn("drop-in", (r_unit_rem.stdout + r_unit_rem.stderr).lower())
        unit_proxy.unlink()

        # 4. Unrelated host-wide proxy drop-in also succeeds in remover purge
        res_rem_ok = self.fx.run_remove(DELETE_DATA="true", AF_TEST_SYSTEMCTL_DROPIN_PATHS=str(proxy_conf))
        self.assertEqual(res_rem_ok.returncode, 0, res_rem_ok.stdout + res_rem_ok.stderr)
        self.assertNotIn("bitmagnet", self.fx.pg_state()["databases"])

    def test_default_paths_are_rewritable_without_env_overrides(self) -> None:
        installer_src = (ROOT / "packages/package/install/installpackage-bitmagnet").read_text(encoding="utf-8")
        remover_src = (ROOT / "packages/package/remove/removepackage-bitmagnet").read_text(encoding="utf-8")
        for label, src in (("installpackage-bitmagnet", installer_src), ("removepackage-bitmagnet", remover_src)):
            for forbidden in (":-/" + "var/log/aetherflow", ":-/" + "var/lib/aetherflow", ":-/" + "var/tmp", ":-/" + "tmp", ":-/" + "install"):
                self.assertNotIn(
                    forbidden,
                    src,
                    f"{label} must assign default paths to plain variables before parameter expansion so fixture path rewriting captures them",
                )
        self.assertIn('DEFAULT_LOGFILE="/var/log/aetherflow/install-${PACKAGE_NAME}.log"', installer_src)
        self.assertIn('DEFAULT_SCRATCH_ROOT="/var/tmp"', installer_src)
        self.assertIn('DEFAULT_LOGFILE="/var/log/aetherflow/remove-${PACKAGE_NAME}.log"', remover_src)


@unittest.skipUnless(os.name == "posix" and shutil.which("bash"), "Requires Linux Bash")
class BitmagnetCatalogLifecycleContract(unittest.TestCase):
    assert_catalog_package_lifecycle = matrix.CatalogLifecycleMatrix.assert_catalog_package_lifecycle
    verify_active_state = matrix.CatalogLifecycleMatrix.verify_active_state
    verify_version_receipts_removed = matrix.CatalogLifecycleMatrix.verify_version_receipts_removed

    def test_catalog_lifecycle_contract(self) -> None:
        self.assert_catalog_package_lifecycle("bitmagnet")


if __name__ == "__main__":
    unittest.main()
