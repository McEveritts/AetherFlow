#!/usr/bin/env python3
"""Isolated mocked lifecycle, verification, federation, rollback, and uninstall tests for Tuwunel."""

import hashlib
import json
import os
from pathlib import Path
import shutil
import sqlite3
import subprocess
import sys
import tempfile
import tomllib
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
from installer_test_helpers import replace_paths_once, stage_common_sh_into


ROOT = Path(__file__).resolve().parents[1]
TEST_GPG_FPR = "676A7C65B0461DC24DB792A356FF52E2711A8833"
TEST_GPG_SUB_FPR = "CC8ECDB8045D04DD0EB6D319BF933A67DCA0EDFF"

# Fast POSIX /bin/sh shim for frequent/hot host commands (avoids Python startup overhead).
MOCK_SH_COMMAND = r'''#!/bin/sh
set -eu
ROOT="$AF_TEST_ROOT"
CMD="${0##*/}"

{
    printf '%s' "$CMD"
    for _arg in "$@"; do
        printf '\t%s' "$_arg"
    done
    printf '\n'
} >> "$ROOT/commands.tsv"

case "$CMD" in
    apt-get|chown|gpgconf)
        exit 0
        ;;
    hostname)
        printf '%s\n' "${AF_TEST_HOSTNAME:-localhost}"
        exit 0
        ;;
    du)
        target="."
        excluded_media=0
        for _arg in "$@"; do
            case "$_arg" in
                --exclude=*/media) excluded_media=1 ;;
                *) target="$_arg" ;;
            esac
        done
        if [ "$excluded_media" -eq 1 ] && [ -n "${AF_TEST_DU_NO_MEDIA_MB:-}" ]; then
            printf '%s\t%s\n' "$AF_TEST_DU_NO_MEDIA_MB" "$target"
        else
            printf '%s\t%s\n' "${AF_TEST_DU_MB:-10}" "$target"
        fi
        exit 0
        ;;
    df)
        target="/"
        flags=""
        for _arg in "$@"; do
            case "$_arg" in
                -*) flags="${flags}${_arg#-}" ;;
                *) target="$_arg" ;;
            esac
        done
        data_prefix="${ROOT}/var/lib"
        is_data=0
        case "$target" in
            "$data_prefix"|"$data_prefix"/*) is_data=1 ;;
        esac
        opt_fs="${AF_TEST_DF_OPT_FS:-/dev/mock-root}"
        opt_mnt="${AF_TEST_DF_OPT_MNT:-/}"
        opt_mb="${AF_TEST_DF_OPT_MB:-10240}"
        data_fs="${AF_TEST_DF_DATA_FS:-$opt_fs}"
        data_mnt="${AF_TEST_DF_DATA_MNT:-$opt_mnt}"
        data_mb="${AF_TEST_DF_DATA_MB:-$opt_mb}"
        inodes="${AF_TEST_DF_INODES:-500000}"
        if [ "$is_data" -eq 1 ]; then
            fs="$data_fs"; mnt="$data_mnt"; avail_mb="$data_mb"
        else
            fs="$opt_fs"; mnt="$opt_mnt"; avail_mb="$opt_mb"
        fi
        avail_kb=$((avail_mb * 1024))
        total_mb=$((avail_mb + 1024))
        if [ "$total_mb" -lt 20480 ]; then total_mb=20480; fi
        total_kb=$((total_mb * 1024))
        case "$flags" in
            *T*)
                printf 'Filesystem Type 1024-blocks Used Available Capacity Mounted on\n'
                printf '%s ext4 %s 1048576 %s 10%% %s\n' "$fs" "$total_kb" "$avail_kb" "$mnt"
                ;;
            *i*)
                printf 'Filesystem Inodes IUsed IFree IUse%% Mounted on\n'
                printf '%s 1000000 1000 %s 1%% %s\n' "$fs" "$inodes" "$mnt"
                ;;
            *m*)
                printf 'Filesystem 1048576-blocks Used Available Capacity Mounted on\n'
                printf '%s %s 1024 %s 10%% %s\n' "$fs" "$total_mb" "$avail_mb" "$mnt"
                ;;
            *)
                printf 'Filesystem 1024-blocks Used Available Capacity Mounted on\n'
                printf '%s %s 1048576 %s 10%% %s\n' "$fs" "$total_kb" "$avail_kb" "$mnt"
                ;;
        esac
        exit 0
        ;;
    dpkg-query)
        pkg=""
        for _arg in "$@"; do pkg="$_arg"; done
        if [ "$pkg" = "tuwunel" ] && [ -n "${AF_TEST_DPKG_TUWUNEL:-}" ]; then
            printf '%s 2.1.1\n' "$AF_TEST_DPKG_TUWUNEL"
            exit 0
        fi
        exit 1
        ;;
    id)
        target=""
        for _arg in "$@"; do target="$_arg"; done
        if [ -f "$ROOT/.mock-users" ] && grep -Fxq -- "$target" "$ROOT/.mock-users"; then
            printf '999\n'
            exit 0
        fi
        exit 1
        ;;
    useradd)
        user=""
        for _arg in "$@"; do user="$_arg"; done
        touch "$ROOT/.mock-users" "$ROOT/.mock-groups"
        grep -Fxq -- "$user" "$ROOT/.mock-users" || printf '%s\n' "$user" >> "$ROOT/.mock-users"
        grep -Fxq -- "$user" "$ROOT/.mock-groups" || printf '%s\n' "$user" >> "$ROOT/.mock-groups"
        exit 0
        ;;
    getent)
        db="${1:-}"; name="${2:-}"
        if [ "$db" = "passwd" ]; then
            [ -f "$ROOT/.mock-users" ] && grep -Fxq -- "$name" "$ROOT/.mock-users" && exit 0
            exit 2
        elif [ "$db" = "group" ]; then
            [ -f "$ROOT/.mock-groups" ] && grep -Fxq -- "$name" "$ROOT/.mock-groups" && exit 0
            exit 2
        fi
        exit 2
        ;;
    userdel)
        user=""
        for _arg in "$@"; do user="$_arg"; done
        if [ -f "$ROOT/.mock-users" ]; then
            grep -Fxv -- "$user" "$ROOT/.mock-users" > "$ROOT/.mock-users.tmp" || true
            mv "$ROOT/.mock-users.tmp" "$ROOT/.mock-users"
        fi
        exit 0
        ;;
    groupdel)
        grp=""
        for _arg in "$@"; do grp="$_arg"; done
        if [ -f "$ROOT/.mock-groups" ]; then
            grep -Fxv -- "$grp" "$ROOT/.mock-groups" > "$ROOT/.mock-groups.tmp" || true
            mv "$ROOT/.mock-groups.tmp" "$ROOT/.mock-groups"
        fi
        exit 0
        ;;
    systemctl)
        sub="${1:-}"
        shift || true
        unit_arg=""
        has_now=0
        has_quiet=0
        for _arg in "$@"; do
            case "$_arg" in
                --now) has_now=1 ;;
                --quiet|-q) has_quiet=1 ;;
                -*) ;;
                *) unit_arg="$_arg" ;;
            esac
        done
        unit="$unit_arg"
        case "$unit" in
            ""|*.service|*.timer|*.socket) ;;
            *) unit="${unit}.service" ;;
        esac
        run_f="$ROOT/.mock-running"
        en_f="$ROOT/.mock-enabled"
        touch "$run_f" "$en_f"
        case "$sub" in
            daemon-reload|reset-failed)
                exit 0
                ;;
            enable)
                grep -Fxq -- "$unit" "$en_f" || printf '%s\n' "$unit" >> "$en_f"
                if [ "$has_now" -eq 1 ]; then
                    grep -Fxq -- "$unit" "$run_f" || printf '%s\n' "$unit" >> "$run_f"
                fi
                exit 0
                ;;
            disable)
                grep -Fxv -- "$unit" "$en_f" > "$en_f.tmp" || true
                mv "$en_f.tmp" "$en_f"
                exit 0
                ;;
            start)
                grep -Fxq -- "$unit" "$run_f" || printf '%s\n' "$unit" >> "$run_f"
                exit 0
                ;;
            restart)
                grep -Fxq -- "$unit" "$run_f" || printf '%s\n' "$unit" >> "$run_f"
                if [ "${AF_TEST_MUTATE_DB_ON_RESTART:-0}" = "1" ] && [ "$unit" = "af-tuwunel.service" ]; then
                    if [ ! -e "$ROOT/.mock-db-mutated" ]; then
                        printf '1\n' > "$ROOT/.mock-db-mutated"
                        if [ -d "$ROOT/var/lib/tuwunel" ]; then
                            printf 'MANIFEST-MUTATED-DURING-UPGRADE\n' > "$ROOT/var/lib/tuwunel/CURRENT"
                            printf 'mutated-schema\n' > "$ROOT/var/lib/tuwunel/UPGRADE-SCHEMA-MARKER"
                        fi
                    fi
                fi
                exit 0
                ;;
            stop)
                grep -Fxv -- "$unit" "$run_f" > "$run_f.tmp" || true
                mv "$run_f.tmp" "$run_f"
                exit 0
                ;;
            is-active)
                if grep -Fxq -- "$unit" "$run_f"; then
                    [ "$has_quiet" -eq 1 ] || printf 'active\n'
                    exit 0
                fi
                [ "$has_quiet" -eq 1 ] || printf 'inactive\n'
                exit 3
                ;;
            is-enabled)
                if grep -Fxq -- "$unit" "$en_f"; then
                    [ "$has_quiet" -eq 1 ] || printf 'enabled\n'
                    exit 0
                fi
                [ "$has_quiet" -eq 1 ] || printf 'disabled\n'
                exit 1
                ;;
            show)
                active_state="inactive"; pid="0"
                if grep -Fxq -- "$unit" "$run_f"; then active_state="active"; pid="4321"; fi
                en_state="disabled"
                if grep -Fxq -- "$unit" "$en_f"; then en_state="enabled"; fi
                load_state="not-found"
                if [ -e "$ROOT/etc/systemd/system/$unit" ]; then load_state="loaded"; fi
                printf 'LoadState=%s\nActiveState=%s\nMainPID=%s\nUnitFileState=%s\n' \
                    "$load_state" "$active_state" "$pid" "$en_state"
                exit 0
                ;;
        esac
        exit 0
        ;;
    curl)
        url=""
        out_file=""
        write_out=""
        expect=""
        for _arg in "$@"; do
            if [ "$expect" = "o" ]; then
                out_file="$_arg"; expect=""; continue
            elif [ "$expect" = "w" ]; then
                write_out="$_arg"; expect=""; continue
            fi
            case "$_arg" in
                -o) expect="o" ;;
                -w) expect="w" ;;
                http://*|https://*) url="$_arg" ;;
            esac
        done
        case "$url" in
            */_matrix/client/versions*)
                printf '%s\n' "$url" >> "$ROOT/health-probes.log"
                if [ "${AF_TEST_FAIL_HEALTH:-0}" = "1" ]; then
                    exit 7
                fi
                body='{"versions":["r0.6.1","v1.1","v1.11"]}'
                if [ -n "$out_file" ] && [ "$out_file" != "/dev/null" ]; then
                    printf '%s' "$body" > "$out_file"
                else
                    printf '%s' "$body"
                fi
                exit 0
                ;;
        esac
        version="$(cat "$ROOT/.mock-version" 2>/dev/null || printf '2.1.1')"
        latest_version="$(cat "$ROOT/.mock-latest-version" 2>/dev/null || printf '%s' "$version")"
        if [ "$url" = "https://apt.tuwunel.chat/tuwunel-release-key.asc" ]; then
            src="$ROOT/releases/tuwunel-release-key.asc"
            [ -f "$src" ] || exit 22
            if [ -n "$out_file" ]; then cp "$src" "$out_file"; else cat "$src"; fi
            exit 0
        fi
        if [ "$url" = "https://github.com/matrix-construct/tuwunel/releases/latest" ]; then
            if [ "$write_out" = "%{url_effective}" ]; then
                printf 'https://github.com/matrix-construct/tuwunel/releases/tag/v%s' "$latest_version"
            fi
            exit 0
        fi
        if [ "$url" = "https://api.github.com/repos/matrix-construct/tuwunel/releases/tags/v${version}" ]; then
            src="$ROOT/releases/release.json"
            [ -f "$src" ] || exit 22
            if [ -n "$out_file" ] && [ "$out_file" != "/dev/null" ]; then cp "$src" "$out_file"; else cat "$src"; fi
            exit 0
        fi
        dl_prefix="https://github.com/matrix-construct/tuwunel/releases/download/v${version}/"
        case "$url" in
            "${dl_prefix}"*)
                fname="${url#"$dl_prefix"}"
                src="$ROOT/releases/$fname"
                [ -f "$src" ] || exit 22
                if [ -n "$out_file" ]; then cp "$src" "$out_file"; else cat "$src"; fi
                exit 0
                ;;
        esac
        exit 22
        ;;
esac
printf 'Unhandled mock sh command: %s\n' "$CMD" >&2
exit 1
'''

# Python mock only for gpg, zstd, and dpkg (version comparison).
MOCK_PY_COMMAND = r'''#!/usr/bin/python3
import hashlib
import json
import os
from pathlib import Path
import sys

root = Path(os.environ["AF_TEST_ROOT"])
command = Path(sys.argv[0]).name
args = sys.argv[1:]

with (root / "commands.tsv").open("a", encoding="utf-8") as fh:
    fh.write("\t".join([command, *args]) + "\n")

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

if command == "zstd":
    # Mock zstd -d -f -q -o <out> <in>: fixture stores "MOCKZST:" + raw binary bytes.
    out_path = None
    in_path = None
    i = 0
    while i < len(args):
        if args[i] == "-o" and i + 1 < len(args):
            out_path = Path(args[i + 1])
            i += 2
            continue
        if not args[i].startswith("-"):
            in_path = Path(args[i])
        i += 1
    if not in_path or not out_path or not in_path.exists():
        sys.exit(1)
    raw = in_path.read_bytes()
    if not raw.startswith(b"MOCKZST:"):
        sys.stderr.write("zstd: invalid fixture header\n")
        sys.exit(1)
    out_path.write_bytes(raw[len(b"MOCKZST:"):])
    sys.exit(0)

if command == "gpg":
    gnupghome = Path(os.environ.get("GNUPGHOME", ""))
    if not gnupghome or not gnupghome.is_dir():
        sys.stderr.write("gpg: missing temporary GNUPGHOME\n")
        sys.exit(2)
    ring_file = gnupghome / "mock-keyring.json"
    ring = json.loads(ring_file.read_text(encoding="utf-8")) if ring_file.exists() else {}

    if "--import" in args:
        idx = args.index("--import")
        key_path = Path(args[idx + 1])
        key_data = json.loads(key_path.read_text(encoding="utf-8"))
        ring["primary_fpr"] = key_data["primary_fpr"]
        ring["sub_fpr"] = key_data["sub_fpr"]
        ring["key_secret"] = key_data["key_secret"]
        ring_file.write_text(json.dumps(ring), encoding="utf-8")
        sys.exit(0)

    if "--fingerprint" in args:
        if "primary_fpr" not in ring:
            sys.exit(1)
        print(f"pub:-:255:22:{ring['primary_fpr'][-16:]}:1794954201:::-:::cSC:::::ed25519:::0:")
        print(f"fpr:::::::::{ring['primary_fpr']}:")
        print(f"sub:-:255:22:{ring['sub_fpr'][-16:]}:1794954201::::::s:::::ed25519::")
        print(f"fpr:::::::::{ring['sub_fpr']}:")
        sys.exit(0)

    if "--verify" in args:
        idx = args.index("--verify")
        sig_path = Path(args[idx + 1])
        data_path = Path(args[idx + 2])
        if "primary_fpr" not in ring:
            sys.stderr.write("gpg: Can't check signature: No public key\n")
            sys.exit(2)
        expected_sig = hashlib.sha256(
            (ring["key_secret"] + ":").encode("utf-8") + data_path.read_bytes()
        ).hexdigest()
        actual_sig = sig_path.read_text(encoding="utf-8").strip()
        if actual_sig != f"MOCKSIG:{ring['primary_fpr']}:{expected_sig}":
            print("[GNUPG:] BADSIG 56FF52E2711A8833 Tuwunel Release Signing Key")
            sys.stderr.write("gpg: BAD signature\n")
            sys.exit(1)
        print(f"[GNUPG:] GOODSIG {ring['sub_fpr'][-16:]} Tuwunel Release Signing Key")
        print(
            f"[GNUPG:] VALIDSIG {ring['sub_fpr']} 2026-12-15 1797346019 0 4 0 22 8 00 {ring['primary_fpr']}"
        )
        sys.exit(0)

    sys.exit(0)

raise RuntimeError(f"Unhandled mock py command: {command} {args}")
'''

PYTHON3_NO_TOMLLIB_SHIM = r'''#!/usr/bin/python3
import os
import subprocess
import sys

real_py = os.environ["AF_REAL_PYTHON"]
args = sys.argv[1:]
if os.environ.get("AF_TEST_NO_TOMLLIB") == "1" and "-" in args:
    src = sys.stdin.read()
    if "import tomllib" in src:
        hit_path = os.path.join(os.environ["AF_TEST_ROOT"], ".no-tomllib-hits")
        with open(hit_path, "a", encoding="utf-8") as fh:
            fh.write("blocked_tomllib\n")
    injected = "import sys as _af_sys; _af_sys.modules['tomllib'] = None\n" + src
    res = subprocess.run([real_py, *args], input=injected, text=True)
    sys.exit(res.returncode)
os.execv(real_py, [real_py, *args])
'''


@unittest.skipUnless(os.name == "posix" and shutil.which("bash"), "Requires Linux Bash")
class TuwunelInstallerTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory(prefix="af-tuwunel-test-", dir="/var/tmp")
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)

        for rel in (
            "mock-bin",
            "opt/AetherFlow/packages",
            "etc/systemd/system",
            "lib/systemd/system",
            "usr/lib/systemd/system",
            "etc/Swizzin",
            "var/log/aetherflow",
            "var/backups",
            "var/tmp",
            "install",
            "releases",
        ):
            (self.root / rel).mkdir(parents=True, exist_ok=True)

        # Stage real common.sh + lib/*.sh and rebase host paths into self.root.
        pkg_dir = self.root / "opt/AetherFlow/packages"
        stage_common_sh_into(pkg_dir, root=ROOT)
        path_map = [
            ("/etc/systemd/system", str(self.root / "etc/systemd/system")),
            ("/usr/lib/systemd/system", str(self.root / "usr/lib/systemd/system")),
            ("/lib/systemd/system", str(self.root / "lib/systemd/system")),
            ("/etc/Swizzin", str(self.root / "etc/Swizzin")),
            ("/etc/tuwunel", str(self.root / "etc/tuwunel")),
            ("/var/backups", str(self.root / "var/backups")),
            ("/var/log/aetherflow", str(self.root / "var/log/aetherflow")),
            ("/var/lib/aetherflow", str(self.root / "var/lib/aetherflow")),
            ("/var/lib/tuwunel", str(self.root / "var/lib/tuwunel")),
            ("/opt/tuwunel", str(self.root / "opt/tuwunel")),
            ("/install", str(self.root / "install")),
        ]
        for sh_file in [pkg_dir / "common.sh", *(pkg_dir / "lib").glob("*.sh")]:
            rebased = replace_paths_once(sh_file.read_text(encoding="utf-8"), path_map)
            sh_file.write_text(rebased, encoding="utf-8")

        # Keep mock-bin ahead of system tools and stub require_root for unprivileged tests.
        common_path = pkg_dir / "common.sh"
        common_text = common_path.read_text(encoding="utf-8")
        common_text = common_text.replace(
            'export PATH="/usr/local/nodejs/bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin:${PATH:-}"',
            f'export PATH="{self.root / "mock-bin"}:/usr/bin:/bin"',
        )
        common_text += f'\nexport PATH="{self.root / "mock-bin"}:$PATH"\nrequire_root() {{ :; }}\n'
        common_path.write_text(common_text, encoding="utf-8")

        for name in (
            "apt-get",
            "chown",
            "curl",
            "df",
            "dpkg-query",
            "du",
            "getent",
            "gpgconf",
            "groupdel",
            "hostname",
            "id",
            "systemctl",
            "useradd",
            "userdel",
        ):
            shim = self.root / "mock-bin" / name
            shim.write_text(MOCK_SH_COMMAND, encoding="utf-8")
            shim.chmod(0o755)
        for name in ("dpkg", "gpg", "zstd"):
            shim = self.root / "mock-bin" / name
            shim.write_text(MOCK_PY_COMMAND, encoding="utf-8")
            shim.chmod(0o755)
        sleep_shim = self.root / "mock-bin" / "sleep"
        sleep_shim.write_text("#!/bin/sh\nexit 0\n", encoding="utf-8")
        sleep_shim.chmod(0o755)

        self.app_dir = self.root / "opt/tuwunel"
        self.binary = self.app_dir / "tuwunel"
        self.data_dir = self.root / "var/lib/tuwunel"
        self.config_dir = self.root / "etc/tuwunel"
        self.config_file = self.config_dir / "tuwunel.toml"
        self.reg_token_file = self.config_dir / ".registration_token"
        self.unit_file = self.root / "etc/systemd/system/af-tuwunel.service"
        self.lock_file = self.root / "install/.tuwunel.lock"
        self.retained_file = self.root / "install/.tuwunel.retained"

        self.asset_sha256 = ""
        self.gpg_key_sha256 = self.prepare_release("2.1.1")

    def prepare_release(
        self,
        version,
        target="x86_64-v1-linux-gnu",
        *,
        sums_mode="valid",
        api_digest_mode="valid",
        sig_mode="valid",
        key_fpr=TEST_GPG_FPR,
        latest_version=None,
        pad_release_json_bytes=0,
    ):
        rel_dir = self.root / "releases"
        for child in rel_dir.iterdir():
            child.unlink()

        asset_name = f"v{version}-release-default-{target}-tuwunel.zst"
        raw_binary = f"#!/bin/sh\necho tuwunel-{version}-{target}\n".encode("utf-8")
        zst_bytes = b"MOCKZST:" + raw_binary
        (rel_dir / asset_name).write_bytes(zst_bytes)
        actual_zst_sha = hashlib.sha256(zst_bytes).hexdigest()
        self.asset_sha256 = actual_zst_sha

        # Mock GPG release key
        key_secret = "tuwunel-mock-signing-key-v1"
        key_payload = json.dumps(
            {
                "primary_fpr": key_fpr,
                "sub_fpr": TEST_GPG_SUB_FPR,
                "key_secret": key_secret,
            }
        ).encode("utf-8")
        (rel_dir / "tuwunel-release-key.asc").write_bytes(key_payload)
        key_sha = hashlib.sha256(key_payload).hexdigest()

        # SHA256SUMS
        if sums_mode == "valid":
            sums_bytes = f"{actual_zst_sha}  {asset_name}\n".encode("utf-8")
        elif sums_mode == "mismatch":
            sums_bytes = f"{'0' * 64}  {asset_name}\n".encode("utf-8")
        elif sums_mode == "missing_entry":
            sums_bytes = f"{'a' * 64}  unrelated-file.zst\n".encode("utf-8")
        else:
            raise ValueError(sums_mode)
        (rel_dir / "SHA256SUMS").write_bytes(sums_bytes)
        sums_sha = hashlib.sha256(sums_bytes).hexdigest()

        # SHA256SUMS.asc
        sig_digest = hashlib.sha256((key_secret + ":").encode("utf-8") + sums_bytes).hexdigest()
        if sig_mode == "valid":
            asc_bytes = f"MOCKSIG:{key_fpr}:{sig_digest}\n".encode("utf-8")
        elif sig_mode == "bad":
            asc_bytes = f"MOCKSIG:{key_fpr}:{'f' * 64}\n".encode("utf-8")
        else:
            raise ValueError(sig_mode)
        (rel_dir / "SHA256SUMS.asc").write_bytes(asc_bytes)
        asc_sha = hashlib.sha256(asc_bytes).hexdigest()

        # GitHub release API JSON
        base_dl = f"https://github.com/matrix-construct/tuwunel/releases/download/v{version}"
        bin_asset = {
            "name": asset_name,
            "browser_download_url": f"{base_dl}/{asset_name}",
        }
        if api_digest_mode == "valid":
            bin_asset["digest"] = f"sha256:{actual_zst_sha}"
        elif api_digest_mode == "mismatch":
            bin_asset["digest"] = f"sha256:{'1' * 64}"
        elif api_digest_mode == "missing":
            pass
        else:
            raise ValueError(api_digest_mode)

        release_json = {
            "tag_name": f"v{version}",
            "body": "X" * pad_release_json_bytes if pad_release_json_bytes > 0 else "Release notes",
            "assets": [
                {
                    "name": "SHA256SUMS",
                    "browser_download_url": f"{base_dl}/SHA256SUMS",
                    "digest": f"sha256:{sums_sha}",
                },
                {
                    "name": "SHA256SUMS.asc",
                    "browser_download_url": f"{base_dl}/SHA256SUMS.asc",
                    "digest": f"sha256:{asc_sha}",
                },
                bin_asset,
            ],
        }
        (rel_dir / "release.json").write_text(json.dumps(release_json), encoding="utf-8")
        (self.root / ".mock-version").write_text(version, encoding="utf-8")
        (self.root / ".mock-latest-version").write_text(latest_version or version, encoding="utf-8")
        self.gpg_key_sha256 = key_sha
        return key_sha

    def run_script(self, kind="install", **extra_env):
        src_path = ROOT / f"packages/package/{kind}/{kind}package-tuwunel"
        path_map = [
            ("/opt/AetherFlow/current/packages/common.sh", str(self.root / "opt/AetherFlow/packages/common.sh")),
            ("/opt/AetherFlow/packages/common.sh", str(self.root / "opt/AetherFlow/packages/common.sh")),
            ("/opt/AetherFlow/current/data", str(self.root / "opt/AetherFlow/current/data")),
            ("/opt/AetherFlow/backend/data", str(self.root / "opt/AetherFlow/backend/data")),
            ("/opt/AetherFlow/data", str(self.root / "opt/AetherFlow/data")),
            ("/usr/lib/systemd/system", str(self.root / "usr/lib/systemd/system")),
            ("/lib/systemd/system", str(self.root / "lib/systemd/system")),
            ("/etc/systemd/system", str(self.root / "etc/systemd/system")),
            ("/etc/aetherflow", str(self.root / "etc/aetherflow")),
            ("/opt/tuwunel", str(self.root / "opt/tuwunel")),
            ("/var/lib/aetherflow", str(self.root / "var/lib/aetherflow")),
            ("/var/lib/tuwunel", str(self.root / "var/lib/tuwunel")),
            ("/etc/tuwunel", str(self.root / "etc/tuwunel")),
            ("/var/log/aetherflow", str(self.root / "var/log/aetherflow")),
            ("/var/tmp", str(self.root / "var/tmp")),
            ("/install", str(self.root / "install")),
        ]
        rebased = replace_paths_once(src_path.read_text(encoding="utf-8"), path_map)
        script_path = self.root / f"{kind}package-tuwunel"
        script_path.write_text(rebased, encoding="utf-8")
        script_path.chmod(0o755)

        # Hermetic environment built strictly from an allowlist (never inherit full os.environ).
        env = {}
        for key in ("HOME", "LANG", "LC_ALL", "TMPDIR"):
            if key in os.environ:
                env[key] = os.environ[key]
        env.setdefault("HOME", str(self.root))
        env.setdefault("LANG", "C.UTF-8")
        env.setdefault("LC_ALL", "C.UTF-8")
        env["TMPDIR"] = str(self.root / "var/tmp")

        path_parts = [str(self.root / "mock-bin")]
        py_dir = str(Path(sys.executable).resolve().parent)
        if py_dir not in ("/usr/bin", "/bin"):
            path_parts.append(py_dir)
        path_parts.extend(["/usr/bin", "/bin"])

        env.update(
            {
                "PATH": ":".join(path_parts),
                "AF_TEST_ROOT": str(self.root),
                "AF_REPO_ROOT": str(ROOT),
                "AF_JOB_SCRATCH_ROOT": str(self.root / "var/tmp"),
                "AF_CERTBOT_SYNC_BIN": str(self.root / "nonexistent-certbot-sync"),
                "AETHERFLOW_SKIP_ENV_FILES": "1",
                "AETHERFLOW_MASTER_CREDS_FILE": str(self.root / "var/lib/aetherflow/.master.creds"),
                "AF_TUWUNEL_GPG_KEY_SHA256": self.gpg_key_sha256,
                "AF_READINESS_ATTEMPTS": "2",
                "LOCK_DIR": str(self.root / "install"),
                "LOGFILE": str(self.root / f"var/log/aetherflow/{kind}-tuwunel.log"),
            }
        )
        env.update(extra_env)
        return subprocess.run(
            ["bash", str(script_path)],
            env=env,
            capture_output=True,
            text=True,
            timeout=180,
        )

    def commands(self):
        cmd_log = self.root / "commands.tsv"
        if not cmd_log.exists():
            return []
        return [line.split("\t") for line in cmd_log.read_text(encoding="utf-8").splitlines() if line]

    def running_units(self):
        run_f = self.root / ".mock-running"
        if not run_f.exists():
            return set()
        return {line.strip() for line in run_f.read_text(encoding="utf-8").splitlines() if line.strip()}

    def install_log(self):
        log_path = self.root / "var/log/aetherflow/install-tuwunel.log"
        return log_path.read_text(encoding="utf-8") if log_path.exists() else ""

    def combined_output(self, result):
        return result.stdout + "\n" + result.stderr + "\n" + self.install_log()

    def test_fresh_install_with_base_domain_keeps_federation_off_and_sets_well_known(self):
        result = self.run_script("install", AETHERFLOW_BASE_DOMAIN="example.com")
        self.assertEqual(result.returncode, 0, self.combined_output(result))

        # Progress milestones and lock
        self.assertIn("[PROGRESS:10]", result.stdout)
        self.assertIn("[PROGRESS:40]", result.stdout)
        self.assertIn("[PROGRESS:90]", result.stdout)
        self.assertIn("[PROGRESS:100]", result.stdout)
        self.assertTrue(self.lock_file.exists())

        # Binary and version receipt
        self.assertTrue(self.binary.is_file())
        self.assertEqual(self.binary.stat().st_mode & 0o777, 0o755)
        self.assertIn("tuwunel-2.1.1-x86_64-v1-linux-gnu", self.binary.read_text(encoding="utf-8"))
        self.assertEqual((self.app_dir / ".af-version").read_text(encoding="utf-8").strip(), "2.1.1")

        # Permissions (registration token is root:tuwunel 0640)
        self.assertEqual(self.config_dir.stat().st_mode & 0o777, 0o750)
        self.assertEqual(self.data_dir.stat().st_mode & 0o777, 0o750)
        self.assertEqual(self.config_file.stat().st_mode & 0o777, 0o640)
        self.assertEqual(self.reg_token_file.stat().st_mode & 0o777, 0o640)
        self.assertEqual(self.unit_file.stat().st_mode & 0o777, 0o644)

        # Valid TOML config: federation OFF by default even with base domain; well-known populated
        cfg = tomllib.loads(self.config_file.read_text(encoding="utf-8"))
        g = cfg["global"]
        self.assertEqual(g["server_name"], "tuwunel.example.com")
        self.assertEqual(g["database_path"], str(self.data_dir))
        self.assertEqual(g["http"]["max_request_size"], 52428800)
        self.assertEqual(g["http"]["ip_source"], "x_real_ip")
        self.assertEqual(g["http"]["listen"]["address"], ["127.0.0.1"])
        self.assertEqual(g["http"]["listen"]["port"], 8465)
        self.assertFalse(g["federation"]["enable"])
        self.assertEqual(g["well_known"]["client"], "https://tuwunel.example.com")
        self.assertEqual(g["well_known"]["server"], "tuwunel.example.com:443")
        self.assertFalse(g["registration"]["enable"])
        self.assertEqual(g["registration"]["token_file"], str(self.reg_token_file))
        self.assertTrue(g["registration"]["grant_admin_to_first_user"])
        self.assertTrue(g["presence"]["allow_local"])
        self.assertFalse(g["presence"]["allow_incoming"])
        self.assertFalse(g["presence"]["allow_outgoing"])

        # Token secret is 64-hex and never leaked to logs, unit, or argv
        token_val = self.reg_token_file.read_text(encoding="utf-8").strip()
        self.assertEqual(len(token_val), 64)
        unit = self.unit_file.read_text(encoding="utf-8")
        cmd_dump = (self.root / "commands.tsv").read_text(encoding="utf-8")
        self.assertNotIn(token_val, self.combined_output(result))
        self.assertNotIn(token_val, unit)
        self.assertNotIn(token_val, cmd_dump)

        # Systemd unit hardening (carries own hardening since sandbox_profile is privileged)
        unit_section, service_section = unit.split("[Service]", 1)
        self.assertIn("Documentation=https://tuwunel.chat\n", unit_section)
        self.assertIn("StartLimitIntervalSec=1m\n", unit_section)
        self.assertIn("StartLimitBurst=5\n", unit_section)
        self.assertIn("Type=notify", service_section)
        self.assertIn("User=tuwunel", service_section)
        self.assertIn("Group=tuwunel", service_section)
        self.assertIn(f"Environment=TUWUNEL_CONFIG={self.config_file}", service_section)
        self.assertIn(f"ExecStart={self.binary}", service_section)
        self.assertIn("UMask=0077\n", service_section)
        self.assertIn("NoNewPrivileges=yes", service_section)
        self.assertIn("ProtectSystem=strict", service_section)
        self.assertIn("ProtectProc=invisible", service_section)
        self.assertIn("PrivateUsers=yes\n", service_section)
        self.assertIn("SystemCallArchitectures=native", service_section)
        self.assertIn("SystemCallFilter=@system-service @resources\n", service_section)
        deny_line = (
            "SystemCallFilter=~@clock @debug @module @mount @reboot @swap "
            "@cpu-emulation @obsolete @timer @chown @setuid @privileged @keyring @ipc\n"
        )
        pipe_line = "SystemCallFilter=pipe pipe2\n"
        self.assertIn(deny_line, service_section)
        self.assertIn(pipe_line, service_section)
        self.assertLess(service_section.index(deny_line), service_section.index(pipe_line))
        self.assertIn("SystemCallErrorNumber=EPERM\n", service_section)
        self.assertIn("MemoryDenyWriteExecute=yes", service_section)
        self.assertNotIn("ProcSubset=pid", service_section)
        self.assertIn("CapabilityBoundingSet=", service_section)
        self.assertIn(f"ReadWritePaths={self.data_dir}", service_section)

        # Readiness probe checked /_matrix/client/versions on 127.0.0.1:8465
        probes = (self.root / "health-probes.log").read_text(encoding="utf-8")
        self.assertIn("http://127.0.0.1:8465/_matrix/client/versions", probes)

        # Verified GPG, gpgconf cleanup, zstd, procps dependency, reset-failed before restart, and chown -h invocations
        cmds = self.commands()
        self.assertTrue(any(c[0] == "gpg" and "--verify" in c for c in cmds))
        self.assertTrue(any(c == ["gpgconf", "--kill", "all"] for c in cmds))
        self.assertTrue(any(c[0] == "zstd" and "-d" in c for c in cmds))
        self.assertTrue(any(c[0] == "apt-get" and "procps" in c for c in cmds))
        reset_idx = cmds.index(["systemctl", "reset-failed", "af-tuwunel.service"])
        restart_idx = cmds.index(["systemctl", "restart", "af-tuwunel"])
        self.assertLess(reset_idx, restart_idx)
        self.assertTrue(
            any(
                c[0] == "chown"
                and "-h" in c
                and "root:tuwunel" in c
                and str(self.reg_token_file) in c
                for c in cmds
            )
        )

    def test_fresh_install_with_explicit_federation_opt_in(self):
        result = self.run_script(
            "install",
            AETHERFLOW_BASE_DOMAIN="example.com",
            AF_TUWUNEL_ENABLE_FEDERATION="1",
        )
        self.assertEqual(result.returncode, 0, self.combined_output(result))
        cfg = tomllib.loads(self.config_file.read_text(encoding="utf-8"))
        self.assertEqual(cfg["global"]["server_name"], "tuwunel.example.com")
        self.assertTrue(cfg["global"]["federation"]["enable"])

    def test_fresh_install_without_base_domain_uses_fixed_default_not_hostname_and_warns(self):
        result = self.run_script(
            "install",
            AETHERFLOW_BASE_DOMAIN="",
            AF_TEST_HOSTNAME="homeserver.lan.internal",
        )
        self.assertEqual(result.returncode, 0, self.combined_output(result))
        self.assertTrue(self.lock_file.exists())

        cfg = tomllib.loads(self.config_file.read_text(encoding="utf-8"))
        g = cfg["global"]
        self.assertEqual(g["server_name"], "tuwunel.aether.local")
        self.assertFalse(g["federation"]["enable"])
        self.assertNotIn("well_known", g)
        self.assertFalse(any(c[0] == "hostname" for c in self.commands()), "hostname -f must not be used")
        self.assertIn("[WARN]", result.stderr)
        self.assertIn("tuwunel.aether.local", result.stderr)

    def test_federation_opt_in_without_public_server_name_fails_closed(self):
        result = self.run_script(
            "install",
            AETHERFLOW_BASE_DOMAIN="",
            AF_TUWUNEL_ENABLE_FEDERATION="1",
        )
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("routable public server_name", self.combined_output(result))
        self.assertFalse(self.lock_file.exists())
        self.assertFalse(self.binary.exists())

    def test_fresh_install_server_name_override_arm64_custom_port_and_localhost_bind(self):
        self.prepare_release("2.1.1", target="aarch64-v8-linux-gnu")
        result = self.run_script(
            "install",
            AF_TEST_ARCH="arm64",
            AETHERFLOW_BASE_DOMAIN="example.com",
            AF_TUWUNEL_SERVER_NAME="example.com",
            AF_TUWUNEL_ENABLE_FEDERATION="1",
            AF_APP_PORT="18465",
            AF_BIND_ADDRESS="localhost",
        )
        self.assertEqual(result.returncode, 0, self.combined_output(result))

        self.assertIn("aarch64-v8-linux-gnu", self.binary.read_text(encoding="utf-8"))
        cfg = tomllib.loads(self.config_file.read_text(encoding="utf-8"))
        self.assertEqual(cfg["global"]["server_name"], "example.com")
        self.assertTrue(cfg["global"]["federation"]["enable"])
        self.assertEqual(cfg["global"]["well_known"]["client"], "https://tuwunel.example.com")
        self.assertEqual(cfg["global"]["well_known"]["server"], "tuwunel.example.com:443")
        self.assertEqual(cfg["global"]["http"]["listen"]["address"], ["127.0.0.1"])
        self.assertEqual(cfg["global"]["http"]["listen"]["port"], 18465)

        probes = (self.root / "health-probes.log").read_text(encoding="utf-8")
        self.assertIn("http://127.0.0.1:18465/_matrix/client/versions", probes)

    def test_invalid_bind_address_fails_closed(self):
        result = self.run_script("install", AF_BIND_ADDRESS="not-an-ip.example")
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("literal IPv4/IPv6", self.combined_output(result))
        self.assertFalse(self.lock_file.exists())
        self.assertFalse(self.binary.exists())

    def test_af_target_version_installs_requested_version(self):
        self.prepare_release("2.1.2", latest_version="2.9.9")
        result = self.run_script(
            "install",
            AETHERFLOW_BASE_DOMAIN="example.com",
            AF_TARGET_VERSION="v2.1.2",
        )
        self.assertEqual(result.returncode, 0, self.combined_output(result))
        self.assertEqual((self.app_dir / ".af-version").read_text(encoding="utf-8").strip(), "2.1.2")
        self.assertIn("tuwunel-2.1.2", self.binary.read_text(encoding="utf-8"))

    def test_oversize_release_json_over_200kb_succeeds(self):
        self.prepare_release("2.1.1", pad_release_json_bytes=230_000)
        self.assertGreater((self.root / "releases/release.json").stat().st_size, 220_000)
        result = self.run_script("install", AETHERFLOW_BASE_DOMAIN="example.com")
        self.assertEqual(result.returncode, 0, self.combined_output(result))
        self.assertTrue(self.lock_file.exists())

    def test_af_tuwunel_sha256_pin_does_not_break_key_or_sums_downloads(self):
        result = self.run_script(
            "install",
            AETHERFLOW_BASE_DOMAIN="example.com",
            AF_TUWUNEL_SHA256=self.asset_sha256,
        )
        self.assertEqual(result.returncode, 0, self.combined_output(result))
        self.assertTrue(self.lock_file.exists())

    def test_update_retains_configured_port_when_af_app_port_omitted_and_prunes_data_snapshots(self):
        r1 = self.run_script("install", AETHERFLOW_BASE_DOMAIN="example.com", AF_APP_PORT="18465")
        self.assertEqual(r1.returncode, 0, self.combined_output(r1))
        (self.data_dir / "CURRENT").write_text("MANIFEST-000001\n", encoding="utf-8")

        self.prepare_release("2.2.0")
        r2 = self.run_script("install", AF_PACKAGE_ACTION="update")
        self.assertEqual(r2.returncode, 0, self.combined_output(r2))

        cfg = tomllib.loads(self.config_file.read_text(encoding="utf-8"))
        self.assertEqual(cfg["global"]["http"]["listen"]["port"], 18465)
        self.assertEqual((self.app_dir / ".af-version").read_text(encoding="utf-8").strip(), "2.2.0")

        probes = (self.root / "health-probes.log").read_text(encoding="utf-8").splitlines()
        self.assertIn("http://127.0.0.1:18465/_matrix/client/versions", probes[-1])

        # Temporary data-* snapshot copies must be removed from retained backup after commit
        backups = list((self.root / "opt").glob("tuwunel.af-backup.*"))
        self.assertTrue(backups)
        for backup in backups:
            self.assertEqual(list(backup.glob("data-*")), [], f"Stale data snapshot left in {backup}")

    def test_update_explicit_port_and_multiline_toml_array_edit_valid(self):
        r1 = self.run_script("install", AETHERFLOW_BASE_DOMAIN="example.com", AF_APP_PORT="18465")
        self.assertEqual(r1.returncode, 0, self.combined_output(r1))

        # Populate RocksDB fixture files and multi-line TOML arrays + unrelated section
        (self.data_dir / "CURRENT").write_text("MANIFEST-000001\n", encoding="utf-8")
        (self.data_dir / "media").mkdir(exist_ok=True)
        (self.data_dir / "media/blob1").write_bytes(b"matrix-media-bytes")
        orig_token = self.reg_token_file.read_text(encoding="utf-8")

        self.config_file.write_text(
            f"""# Custom operator config
[global]
server_name = "tuwunel.example.com"
database_path = "{self.data_dir}"

[global.http]
max_request_size = 52428800
ip_source = "x_real_ip"

[global.http.listen]
address = [
    "127.0.0.1", # loopback v4
    "::1",
] # trailing comment
port = [
    18465,
]

[global.logging]
filter = "warn"

[other_section]
port = 9999
address = ["10.0.0.1"]
""",
            encoding="utf-8",
        )

        self.prepare_release("2.2.0")
        r2 = self.run_script(
            "install",
            AF_PACKAGE_ACTION="update",
            AF_APP_PORT="19465",
            AF_BIND_ADDRESS="127.0.0.2",
            AETHERFLOW_BASE_DOMAIN="different.com",
            AF_TUWUNEL_SERVER_NAME="attempted-change.com",
        )
        self.assertEqual(r2.returncode, 0, self.combined_output(r2))
        self.assertIn("[WARN]", r2.stderr)
        self.assertIn("Ignoring AF_TUWUNEL_SERVER_NAME", r2.stderr)

        self.assertEqual((self.app_dir / ".af-version").read_text(encoding="utf-8").strip(), "2.2.0")
        self.assertIn("tuwunel-2.2.0", self.binary.read_text(encoding="utf-8"))
        self.assertEqual((self.data_dir / "CURRENT").read_text(encoding="utf-8"), "MANIFEST-000001\n")
        self.assertEqual((self.data_dir / "media/blob1").read_bytes(), b"matrix-media-bytes")
        self.assertEqual(self.reg_token_file.read_text(encoding="utf-8"), orig_token)

        cfg = tomllib.loads(self.config_file.read_text(encoding="utf-8"))
        self.assertEqual(cfg["global"]["server_name"], "tuwunel.example.com")
        self.assertEqual(cfg["global"]["http"]["listen"]["port"], [19465])
        self.assertEqual(cfg["global"]["http"]["listen"]["address"], ["127.0.0.2"])
        self.assertEqual(cfg["global"]["logging"]["filter"], "warn")
        self.assertEqual(cfg["other_section"]["port"], 9999)
        self.assertEqual(cfg["other_section"]["address"], ["10.0.0.1"])

        probes = (self.root / "health-probes.log").read_text(encoding="utf-8").splitlines()
        self.assertIn("http://127.0.0.2:19465/_matrix/client/versions", probes[-1])

    def test_tomllib_import_guard_fallback_path(self):
        # Install a mock python3 wrapper that blocks tomllib (simulating Python < 3.11)
        py_shim = self.root / "mock-bin" / "python3"
        py_shim.write_text(PYTHON3_NO_TOMLLIB_SHIM, encoding="utf-8")
        py_shim.chmod(0o755)
        real_py = str(Path(sys.executable).resolve())

        r1 = self.run_script(
            "install",
            AETHERFLOW_BASE_DOMAIN="example.com",
            AF_TEST_NO_TOMLLIB="1",
            AF_REAL_PYTHON=real_py,
        )
        self.assertEqual(r1.returncode, 0, self.combined_output(r1))

        # Rewrite config using single-quoted strings, multi-line arrays, and decoy section
        self.config_file.write_text(
            f"""[other_section]
server_name = 'decoy.invalid'
port = 7777
address = ['10.0.0.1']

[global]
server_name = 'tuwunel.example.com'
database_path = '{self.data_dir}'

[global.http.listen]
address = [
    '127.0.0.1',
    '::1',
]
port = [
    18465,
]
""",
            encoding="utf-8",
        )

        # Update without explicit port: fallback must retain 18465 from [global.http.listen]
        hit_file = self.root / ".no-tomllib-hits"
        if hit_file.exists():
            hit_file.unlink()
        self.prepare_release("2.2.0")
        r2 = self.run_script(
            "install",
            AF_PACKAGE_ACTION="update",
            AF_TEST_NO_TOMLLIB="1",
            AF_REAL_PYTHON=real_py,
        )
        self.assertEqual(r2.returncode, 0, self.combined_output(r2))
        self.assertTrue(hit_file.exists(), "no-tomllib shim must intercept TOML reads")
        self.assertGreaterEqual(len(hit_file.read_text(encoding="utf-8").splitlines()), 2)
        probes = (self.root / "health-probes.log").read_text(encoding="utf-8").splitlines()
        self.assertIn("http://127.0.0.1:18465/_matrix/client/versions", probes[-1])

        # Update with explicit port + bind address: fallback must edit section-scoped multi-line TOML cleanly
        hit_file.unlink()
        self.prepare_release("2.2.1")
        r3 = self.run_script(
            "install",
            AF_PACKAGE_ACTION="update",
            AF_APP_PORT="19465",
            AF_BIND_ADDRESS="127.0.0.3",
            AF_TEST_NO_TOMLLIB="1",
            AF_REAL_PYTHON=real_py,
        )
        self.assertEqual(r3.returncode, 0, self.combined_output(r3))
        self.assertTrue(hit_file.exists(), "no-tomllib shim must intercept TOML reads and edits")
        self.assertGreaterEqual(len(hit_file.read_text(encoding="utf-8").splitlines()), 3)

        cfg = tomllib.loads(self.config_file.read_text(encoding="utf-8"))
        self.assertEqual(cfg["global"]["server_name"], "tuwunel.example.com")
        self.assertEqual(cfg["global"]["http"]["listen"]["port"], [19465])
        self.assertEqual(cfg["global"]["http"]["listen"]["address"], ["127.0.0.3"])
        self.assertEqual(cfg["other_section"]["server_name"], "decoy.invalid")
        self.assertEqual(cfg["other_section"]["port"], 7777)
        self.assertEqual(cfg["other_section"]["address"], ["10.0.0.1"])

    def test_reinstall_preserves_db_config_port_and_server_name(self):
        r1 = self.run_script("install", AETHERFLOW_BASE_DOMAIN="example.com", AF_APP_PORT="18465")
        self.assertEqual(r1.returncode, 0, self.combined_output(r1))
        (self.data_dir / "CURRENT").write_text("MANIFEST-000002\n", encoding="utf-8")
        orig_token = self.reg_token_file.read_text(encoding="utf-8")

        r2 = self.run_script("install", AF_PACKAGE_ACTION="reinstall", AETHERFLOW_BASE_DOMAIN="example.com")
        self.assertEqual(r2.returncode, 0, self.combined_output(r2))
        self.assertEqual((self.data_dir / "CURRENT").read_text(encoding="utf-8"), "MANIFEST-000002\n")
        self.assertEqual(self.reg_token_file.read_text(encoding="utf-8"), orig_token)
        cfg = tomllib.loads(self.config_file.read_text(encoding="utf-8"))
        self.assertEqual(cfg["global"]["server_name"], "tuwunel.example.com")
        self.assertEqual(cfg["global"]["http"]["listen"]["port"], 18465)

    def test_downgrade_refused_by_default(self):
        self.prepare_release("2.2.0")
        r1 = self.run_script("install", AETHERFLOW_BASE_DOMAIN="example.com")
        self.assertEqual(r1.returncode, 0, self.combined_output(r1))

        self.prepare_release("2.1.1")
        r2 = self.run_script("install", AF_PACKAGE_ACTION="update")
        self.assertNotEqual(r2.returncode, 0)
        self.assertIn("downgrade", self.combined_output(r2).lower())
        self.assertEqual((self.app_dir / ".af-version").read_text(encoding="utf-8").strip(), "2.2.0")
        self.assertIn("tuwunel-2.2.0", self.binary.read_text(encoding="utf-8"))

    def test_max_db_backup_exceeded_fails_closed_unless_explicit_skip_opt_in(self):
        r1 = self.run_script("install", AETHERFLOW_BASE_DOMAIN="example.com")
        self.assertEqual(r1.returncode, 0, self.combined_output(r1))
        (self.data_dir / "CURRENT").write_text("MANIFEST-BIG-DB\n", encoding="utf-8")

        self.prepare_release("2.2.0")
        r2 = self.run_script("install", AF_PACKAGE_ACTION="update", AF_TEST_DU_MB="2500")
        self.assertNotEqual(r2.returncode, 0)
        out2 = self.combined_output(r2)
        self.assertIn("exceeds the automatic rollback snapshot limit", out2)
        self.assertIn("AF_TUWUNEL_SKIP_DB_BACKUP=1", out2)
        self.assertEqual((self.app_dir / ".af-version").read_text(encoding="utf-8").strip(), "2.1.1")

        # Explicit opt-in succeeds with visible warning
        r3 = self.run_script(
            "install",
            AF_PACKAGE_ACTION="update",
            AF_TEST_DU_MB="2500",
            AF_TUWUNEL_SKIP_DB_BACKUP="1",
        )
        self.assertEqual(r3.returncode, 0, self.combined_output(r3))
        self.assertIn("[WARN]", r3.stderr)
        self.assertIn("AF_TUWUNEL_SKIP_DB_BACKUP", r3.stderr)
        self.assertEqual((self.app_dir / ".af-version").read_text(encoding="utf-8").strip(), "2.2.0")

    def test_disk_headroom_checks_same_fs_2x_and_separate_fs(self):
        r1 = self.run_script("install", AETHERFLOW_BASE_DOMAIN="example.com")
        self.assertEqual(r1.returncode, 0, self.combined_output(r1))
        (self.data_dir / "CURRENT").write_text("MANIFEST-SPACE\n", encoding="utf-8")

        self.prepare_release("2.2.0")

        # Same filesystem: DB=1000 MiB needs 2*1000+256=2256 MiB; 1500 MiB must fail closed.
        r_same_low = self.run_script(
            "install",
            AF_PACKAGE_ACTION="update",
            AF_TEST_DU_MB="1000",
            AF_TEST_DF_OPT_FS="/dev/shared",
            AF_TEST_DF_OPT_MNT="/",
            AF_TEST_DF_OPT_MB="1500",
        )
        self.assertNotEqual(r_same_low.returncode, 0)
        self.assertIn("shared filesystem", self.combined_output(r_same_low))
        self.assertEqual((self.app_dir / ".af-version").read_text(encoding="utf-8").strip(), "2.1.1")

        # Separate filesystems: /opt has 1500 MiB (ok), /var/lib has 500 MiB (insufficient for restore staging)
        r_sep_low = self.run_script(
            "install",
            AF_PACKAGE_ACTION="update",
            AF_TEST_DU_MB="1000",
            AF_TEST_DF_OPT_FS="/dev/opt",
            AF_TEST_DF_OPT_MNT="/opt",
            AF_TEST_DF_OPT_MB="1500",
            AF_TEST_DF_DATA_FS="/dev/varlib",
            AF_TEST_DF_DATA_MNT="/var/lib",
            AF_TEST_DF_DATA_MB="500",
        )
        self.assertNotEqual(r_sep_low.returncode, 0)
        self.assertIn("rollback restore staging", self.combined_output(r_sep_low))
        self.assertEqual((self.app_dir / ".af-version").read_text(encoding="utf-8").strip(), "2.1.1")

        # Separate filesystems with sufficient headroom on both succeeds
        r_sep_ok = self.run_script(
            "install",
            AF_PACKAGE_ACTION="update",
            AF_TEST_DU_MB="1000",
            AF_TEST_DF_OPT_FS="/dev/opt",
            AF_TEST_DF_OPT_MNT="/opt",
            AF_TEST_DF_OPT_MB="1500",
            AF_TEST_DF_DATA_FS="/dev/varlib",
            AF_TEST_DF_DATA_MNT="/var/lib",
            AF_TEST_DF_DATA_MB="1500",
        )
        self.assertEqual(r_sep_ok.returncode, 0, self.combined_output(r_sep_ok))
        self.assertEqual((self.app_dir / ".af-version").read_text(encoding="utf-8").strip(), "2.2.0")

    def test_checksum_mismatch_in_sha256sums_fails_closed_with_no_lock(self):
        self.prepare_release("2.1.1", sums_mode="mismatch")
        result = self.run_script("install", AETHERFLOW_BASE_DOMAIN="example.com")
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("mismatch", self.combined_output(result).lower())
        self.assertFalse(self.lock_file.exists())
        self.assertFalse(self.binary.exists())
        self.assertFalse(self.unit_file.exists())

    def test_missing_entry_in_sha256sums_fails_closed_with_no_lock(self):
        self.prepare_release("2.1.1", sums_mode="missing_entry")
        result = self.run_script("install", AETHERFLOW_BASE_DOMAIN="example.com")
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("not found in verified SHA256SUMS", self.combined_output(result))
        self.assertFalse(self.lock_file.exists())
        self.assertFalse(self.binary.exists())
        self.assertFalse(self.unit_file.exists())

    def test_github_api_digest_mismatch_fails_closed_with_no_lock(self):
        self.prepare_release("2.1.1", api_digest_mode="mismatch")
        result = self.run_script("install", AETHERFLOW_BASE_DOMAIN="example.com")
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("SHA-256 digest mismatch between SHA256SUMS and GitHub release API", self.combined_output(result))
        self.assertFalse(self.lock_file.exists())
        self.assertFalse(self.binary.exists())
        self.assertFalse(self.unit_file.exists())

    def test_missing_github_api_digest_fails_closed_with_no_lock(self):
        self.prepare_release("2.1.1", api_digest_mode="missing")
        result = self.run_script("install", AETHERFLOW_BASE_DOMAIN="example.com")
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("Failed to resolve verified release assets", self.combined_output(result))
        self.assertFalse(self.lock_file.exists())
        self.assertFalse(self.binary.exists())
        self.assertFalse(self.unit_file.exists())

    def test_bad_gpg_signature_fails_closed_with_no_lock(self):
        self.prepare_release("2.1.1", sig_mode="bad")
        result = self.run_script("install", AETHERFLOW_BASE_DOMAIN="example.com")
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("GPG signature verification failed", self.combined_output(result))
        self.assertFalse(self.lock_file.exists())
        self.assertFalse(self.binary.exists())
        self.assertFalse(self.unit_file.exists())

    def test_gpg_fingerprint_mismatch_fails_closed_and_cannot_be_overridden(self):
        bad_fpr = "A" * 40
        self.prepare_release("2.1.1", key_fpr=bad_fpr)
        result = self.run_script(
            "install",
            AETHERFLOW_BASE_DOMAIN="example.com",
            AF_TUWUNEL_GPG_FINGERPRINT=bad_fpr,
        )
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("does not match expected primary fingerprint", self.combined_output(result))
        self.assertFalse(self.lock_file.exists())
        self.assertFalse(self.binary.exists())
        self.assertFalse(self.unit_file.exists())

    def test_gpg_key_sha256_mismatch_fails_closed(self):
        result = self.run_script(
            "install",
            AETHERFLOW_BASE_DOMAIN="example.com",
            AF_TUWUNEL_GPG_KEY_SHA256="0" * 64,
        )
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("Tuwunel release signing key", self.combined_output(result))
        self.assertFalse(self.lock_file.exists())
        self.assertFalse(self.binary.exists())
        self.assertFalse(self.unit_file.exists())

    def test_upstream_deb_package_conflict_fails_closed(self):
        result = self.run_script("install", AF_TEST_DPKG_TUWUNEL="installed")
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("Conflicting upstream Debian/systemd installation", self.combined_output(result))
        self.assertFalse(self.lock_file.exists())
        self.assertFalse(self.binary.exists())

    def test_upstream_systemd_unit_conflict_fails_closed(self):
        (self.root / "lib/systemd/system/tuwunel.service").write_text("[Unit]\nDescription=Upstream\n", encoding="utf-8")
        result = self.run_script("install")
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("Conflicting upstream Debian/systemd installation", self.combined_output(result))
        self.assertFalse(self.lock_file.exists())
        self.assertFalse(self.binary.exists())

    def test_fresh_config_over_existing_db_refused(self):
        self.data_dir.mkdir(parents=True, exist_ok=True)
        (self.data_dir / "CURRENT").write_text("MANIFEST-ORPHAN-DB\n", encoding="utf-8")
        result = self.run_script("install", AETHERFLOW_BASE_DOMAIN="example.com")
        self.assertNotEqual(result.returncode, 0)
        out = self.combined_output(result)
        self.assertIn("Refusing to generate a fresh", out)
        self.assertIn("CURRENT exists", out)
        self.assertFalse(self.config_file.exists())
        self.assertEqual((self.data_dir / "CURRENT").read_text(encoding="utf-8"), "MANIFEST-ORPHAN-DB\n")
        self.assertFalse(self.lock_file.exists())

    def test_readiness_failure_rolls_back_fresh_install_with_no_lock(self):
        result = self.run_script("install", AETHERFLOW_BASE_DOMAIN="example.com", AF_TEST_FAIL_HEALTH="1")
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("did not become ready", self.combined_output(result))
        self.assertFalse(self.lock_file.exists())
        self.assertFalse(self.app_dir.exists())
        self.assertFalse(self.config_dir.exists())
        self.assertFalse(self.data_dir.exists())
        self.assertFalse(self.unit_file.exists())

    def test_readiness_failure_on_update_rolls_back_mutated_db_binary_and_config(self):
        r1 = self.run_script("install", AETHERFLOW_BASE_DOMAIN="example.com", AF_APP_PORT="8465")
        self.assertEqual(r1.returncode, 0, self.combined_output(r1))
        (self.data_dir / "CURRENT").write_text("MANIFEST-PRE-UPGRADE\n", encoding="utf-8")

        self.prepare_release("2.2.0")
        r2 = self.run_script(
            "install",
            AF_PACKAGE_ACTION="update",
            AF_APP_PORT="19999",
            AF_TEST_MUTATE_DB_ON_RESTART="1",
            AF_TEST_FAIL_HEALTH="1",
        )
        self.assertNotEqual(r2.returncode, 0)
        self.assertIn("did not become ready", self.combined_output(r2))
        self.assertTrue((self.root / ".mock-db-mutated").exists(), "Test must actually mutate DB during failed update")

        # Previous version, binary, config port, DB (undoing mutation), and running service are restored
        self.assertEqual((self.app_dir / ".af-version").read_text(encoding="utf-8").strip(), "2.1.1")
        self.assertIn("tuwunel-2.1.1", self.binary.read_text(encoding="utf-8"))
        cfg = tomllib.loads(self.config_file.read_text(encoding="utf-8"))
        self.assertEqual(cfg["global"]["http"]["listen"]["port"], 8465)
        self.assertEqual(cfg["global"]["server_name"], "tuwunel.example.com")
        self.assertEqual((self.data_dir / "CURRENT").read_text(encoding="utf-8"), "MANIFEST-PRE-UPGRADE\n")
        self.assertFalse((self.data_dir / "UPGRADE-SCHEMA-MARKER").exists())
        self.assertIn("af-tuwunel.service", self.running_units())

        # Rollback hook must call systemctl reset-failed af-tuwunel.service before the rollback restart
        cmds = self.commands()
        reset_positions = [i for i, c in enumerate(cmds) if c == ["systemctl", "reset-failed", "af-tuwunel.service"]]
        restart_positions = [i for i, c in enumerate(cmds) if c == ["systemctl", "restart", "af-tuwunel"]]
        self.assertGreaterEqual(len(reset_positions), 3, f"Expected reset-failed in rollback hook: {cmds}")
        self.assertGreaterEqual(len(restart_positions), 3, f"Expected rollback restart: {cmds}")
        self.assertGreater(reset_positions[-1], restart_positions[-2], "Rollback hook reset-failed must follow failed update restart")
        self.assertLess(reset_positions[-1], restart_positions[-1], "Rollback hook reset-failed must precede rollback restart")

    def test_retained_uninstall_keeps_db_config_and_user(self):
        r1 = self.run_script("install", AETHERFLOW_BASE_DOMAIN="example.com")
        self.assertEqual(r1.returncode, 0, self.combined_output(r1))
        (self.data_dir / "CURRENT").write_text("MANIFEST-KEEP\n", encoding="utf-8")

        r2 = self.run_script("remove", DELETE_DATA="false")
        self.assertEqual(r2.returncode, 0, r2.stdout + r2.stderr)
        self.assertFalse(self.unit_file.exists())
        self.assertFalse(self.app_dir.exists())
        self.assertFalse(self.lock_file.exists())
        self.assertTrue(self.retained_file.exists())
        self.assertTrue(self.data_dir.is_dir())
        self.assertEqual((self.data_dir / "CURRENT").read_text(encoding="utf-8"), "MANIFEST-KEEP\n")
        self.assertTrue(self.config_file.is_file())
        self.assertTrue(self.reg_token_file.is_file())
        self.assertFalse(any(cmd[0] == "userdel" for cmd in self.commands()))

    def test_purge_uninstall_removes_db_config_backups_and_user(self):
        r1 = self.run_script("install", AETHERFLOW_BASE_DOMAIN="example.com")
        self.assertEqual(r1.returncode, 0, self.combined_output(r1))
        self.prepare_release("2.2.0")
        r2 = self.run_script("install", AF_PACKAGE_ACTION="update")
        self.assertEqual(r2.returncode, 0, self.combined_output(r2))

        self.assertTrue(list((self.root / "opt").glob("tuwunel.af-backup.*")))
        tuwunel_backup = self.root / "var/backups/aetherflow-tuwunel.test"
        other_backup = self.root / "var/backups/aetherflow-tuwunelbot.test"
        tuwunel_backup.mkdir(parents=True)
        other_backup.mkdir(parents=True)

        r3 = self.run_script("remove", DELETE_DATA="true")
        self.assertEqual(r3.returncode, 0, r3.stdout + r3.stderr)
        self.assertFalse(self.unit_file.exists())
        self.assertFalse(self.app_dir.exists())
        self.assertFalse(list((self.root / "opt").glob("tuwunel.af-backup.*")))
        self.assertFalse(self.data_dir.exists())
        self.assertFalse(self.config_dir.exists())
        self.assertFalse(tuwunel_backup.exists())
        self.assertTrue(other_backup.exists(), "Unrelated similarly prefixed backup must stay intact")
        self.assertFalse(self.lock_file.exists())
        self.assertFalse(self.retained_file.exists())
        self.assertTrue(any(cmd == ["userdel", "tuwunel"] for cmd in self.commands()))
        self.assertTrue(any(cmd == ["groupdel", "tuwunel"] for cmd in self.commands()))

    def test_federation_guard_rejects_non_routable_server_names(self):
        rejected = [
            "localhost",
            "sub.localhost",
            "test",
            "example",
            "invalid",
            "onion",
            "alt",
            "tuwunel.example.test",
            "chat.test",
            "chat.example",
            "srv.invalid",
            "matrix.onion",
            "node.alt",
            "127.0.0.1",
            "192.168.1.10",
            "10.0.0.1:8448",
            "chat.lan",
            "matrix.internal",
            "tuwunel.home.arpa",
            "home.arpa",
            "box.local",
            "box.localdomain",
            "singlelabel",
        ]
        for candidate in rejected:
            with self.subTest(server_name=candidate):
                result = self.run_script(
                    "install",
                    AETHERFLOW_BASE_DOMAIN="",
                    AF_TUWUNEL_SERVER_NAME=candidate,
                    AF_TUWUNEL_ENABLE_FEDERATION="1",
                )
                self.assertNotEqual(result.returncode, 0, f"{candidate} should be rejected")
                self.assertIn("routable public server_name", self.combined_output(result))
                self.assertFalse(self.lock_file.exists())
                self.assertFalse(self.binary.exists())

    def test_update_preserves_port_list_and_replaces_only_first_element_and_warns_fed(self):
        r1 = self.run_script("install", AETHERFLOW_BASE_DOMAIN="example.com", AF_APP_PORT="8465")
        self.assertEqual(r1.returncode, 0, self.combined_output(r1))
        (self.data_dir / "CURRENT").write_text("MANIFEST-PORTLIST\n", encoding="utf-8")

        port_list_cfg = f"""# Operator multi-port config
[global]
server_name = "tuwunel.example.com"
database_path = "{self.data_dir}"

[global.http.listen]
address = ["127.0.0.1"]
port = [8465, 8448] # client + federation
"""
        self.config_file.write_text(port_list_cfg, encoding="utf-8")

        # Runner always exports AF_APP_PORT=8465; list contains 8465 -> skip edit completely
        self.prepare_release("2.2.0")
        r2 = self.run_script(
            "install",
            AF_PACKAGE_ACTION="update",
            AF_APP_PORT="8465",
            AF_TUWUNEL_ENABLE_FEDERATION="1",
        )
        self.assertEqual(r2.returncode, 0, self.combined_output(r2))
        self.assertEqual(self.config_file.read_text(encoding="utf-8"), port_list_cfg)
        self.assertIn("[WARN]", r2.stderr)
        self.assertIn("Ignoring AF_TUWUNEL_ENABLE_FEDERATION", r2.stderr)
        probes = (self.root / "health-probes.log").read_text(encoding="utf-8").splitlines()
        self.assertIn("http://127.0.0.1:8465/_matrix/client/versions", probes[-1])

        # Matching second element (8448) also keeps list untouched and probes 8448
        self.prepare_release("2.2.1")
        r3 = self.run_script("install", AF_PACKAGE_ACTION="update", AF_APP_PORT="8448")
        self.assertEqual(r3.returncode, 0, self.combined_output(r3))
        self.assertEqual(self.config_file.read_text(encoding="utf-8"), port_list_cfg)
        probes = (self.root / "health-probes.log").read_text(encoding="utf-8").splitlines()
        self.assertIn("http://127.0.0.1:8448/_matrix/client/versions", probes[-1])

        # Different explicit port replaces ONLY the first element of the list
        self.prepare_release("2.2.2")
        r4 = self.run_script("install", AF_PACKAGE_ACTION="update", AF_APP_PORT="19465")
        self.assertEqual(r4.returncode, 0, self.combined_output(r4))
        cfg = tomllib.loads(self.config_file.read_text(encoding="utf-8"))
        self.assertEqual(cfg["global"]["http"]["listen"]["port"], [19465, 8448])
        probes = (self.root / "health-probes.log").read_text(encoding="utf-8").splitlines()
        self.assertIn("http://127.0.0.1:19465/_matrix/client/versions", probes[-1])

    def test_inline_table_and_dotted_key_configs_read_edit_and_refuse_safely(self):
        r1 = self.run_script("install", AETHERFLOW_BASE_DOMAIN="example.com")
        self.assertEqual(r1.returncode, 0, self.combined_output(r1))
        (self.data_dir / "CURRENT").write_text("MANIFEST-INLINE\n", encoding="utf-8")

        # 1. Inline table listen read by fallback parser (no tomllib) + skip edit on matching port
        py_shim = self.root / "mock-bin" / "python3"
        py_shim.write_text(PYTHON3_NO_TOMLLIB_SHIM, encoding="utf-8")
        py_shim.chmod(0o755)
        real_py = str(Path(sys.executable).resolve())

        inline_cfg = f"""[global]
server_name = "tuwunel.example.com"
database_path = "{self.data_dir}"

[global.http]
listen = {{ address = ["127.0.0.1"], port = [8465, 8448] }}
"""
        self.config_file.write_text(inline_cfg, encoding="utf-8")
        hit_file = self.root / ".no-tomllib-hits"
        if hit_file.exists():
            hit_file.unlink()
        self.prepare_release("2.2.0")
        r2 = self.run_script(
            "install",
            AF_PACKAGE_ACTION="update",
            AF_APP_PORT="8465",
            AF_TEST_NO_TOMLLIB="1",
            AF_REAL_PYTHON=real_py,
        )
        self.assertEqual(r2.returncode, 0, self.combined_output(r2))
        self.assertTrue(hit_file.exists(), "no-tomllib shim must intercept inline-table read")
        self.assertGreaterEqual(len(hit_file.read_text(encoding="utf-8").splitlines()), 2)
        self.assertEqual(self.config_file.read_text(encoding="utf-8"), inline_cfg)
        py_shim.unlink()

        # 2. Inline table listen edited in-place when AF_APP_PORT differs (no duplicate table)
        self.prepare_release("2.2.1")
        r3 = self.run_script(
            "install",
            AF_PACKAGE_ACTION="update",
            AF_APP_PORT="19465",
        )
        self.assertEqual(r3.returncode, 0, self.combined_output(r3))
        cfg3 = tomllib.loads(self.config_file.read_text(encoding="utf-8"))
        self.assertEqual(cfg3["global"]["http"]["listen"]["port"], [19465, 8448])
        self.assertNotIn("[global.http.listen]", self.config_file.read_text(encoding="utf-8"))

        # 3. Dotted key listen.address without port inserts listen.port (not duplicate [global.http.listen])
        dotted_cfg = f"""[global]
server_name = "tuwunel.example.com"
database_path = "{self.data_dir}"

[global.http]
listen.address = ["127.0.0.1"]
"""
        self.config_file.write_text(dotted_cfg, encoding="utf-8")
        self.prepare_release("2.2.2")
        r4 = self.run_script(
            "install",
            AF_PACKAGE_ACTION="update",
            AF_APP_PORT="19565",
        )
        self.assertEqual(r4.returncode, 0, self.combined_output(r4))
        cfg4 = tomllib.loads(self.config_file.read_text(encoding="utf-8"))
        self.assertEqual(cfg4["global"]["http"]["listen"]["port"], 19565)
        self.assertEqual(cfg4["global"]["http"]["listen"]["address"], ["127.0.0.1"])
        self.assertNotIn("[global.http.listen]", self.config_file.read_text(encoding="utf-8"))

        # 4. Ancestor inline table (http = { listen = ... }) refuses clearly with print_error on conflicting edit
        nested_inline_cfg = f"""[global]
server_name = "tuwunel.example.com"
database_path = "{self.data_dir}"
http = {{ listen = {{ address = ["127.0.0.1"], port = 8465 }} }}
"""
        self.config_file.write_text(nested_inline_cfg, encoding="utf-8")
        self.prepare_release("2.2.3")
        r5 = self.run_script(
            "install",
            AF_PACKAGE_ACTION="update",
            AF_APP_PORT="19665",
        )
        self.assertNotEqual(r5.returncode, 0)
        out5 = self.combined_output(r5)
        self.assertIn("[ERROR]", out5)
        self.assertIn("inline table", out5)
        self.assertEqual(self.config_file.read_text(encoding="utf-8"), nested_inline_cfg)

        # 5. Non-ConfigEditError exception (e.g. TOMLDecodeError) prints clean last error line, not a Python traceback
        broken_http_cfg = f"""[global]
server_name = "tuwunel.example.com"
database_path = "{self.data_dir}"
http = "scalar-not-a-table"
"""
        self.config_file.write_text(broken_http_cfg, encoding="utf-8")
        self.prepare_release("2.2.4")
        r6 = self.run_script(
            "install",
            AF_PACKAGE_ACTION="update",
            AF_APP_PORT="19765",
        )
        self.assertNotEqual(r6.returncode, 0)
        self.assertIn("[ERROR]", r6.stderr)
        self.assertIn("TOMLDecodeError", r6.stderr)
        self.assertNotIn("Traceback (most recent call last)", r6.stderr)
        self.assertEqual(self.config_file.read_text(encoding="utf-8"), broken_http_cfg)

    def test_well_known_derived_from_subdomain_server_name_and_public_host(self):
        # Subdomain AF_TUWUNEL_SERVER_NAME derives well_known host from server_name
        r1 = self.run_script(
            "install",
            AETHERFLOW_BASE_DOMAIN="example.com",
            AF_TUWUNEL_SERVER_NAME="matrix.example.com",
        )
        self.assertEqual(r1.returncode, 0, self.combined_output(r1))
        cfg1 = tomllib.loads(self.config_file.read_text(encoding="utf-8"))
        self.assertEqual(cfg1["global"]["server_name"], "matrix.example.com")
        self.assertEqual(cfg1["global"]["well_known"]["client"], "https://matrix.example.com")
        self.assertEqual(cfg1["global"]["well_known"]["server"], "matrix.example.com:443")

        # Update ignores AF_TUWUNEL_PUBLIC_HOST with visible warning
        self.prepare_release("2.2.0")
        r_upd = self.run_script(
            "install",
            AF_PACKAGE_ACTION="update",
            AF_TUWUNEL_PUBLIC_HOST="ignored.example.com",
        )
        self.assertEqual(r_upd.returncode, 0, self.combined_output(r_upd))
        self.assertIn("[WARN]", r_upd.stderr)
        self.assertIn("Ignoring AF_TUWUNEL_PUBLIC_HOST", r_upd.stderr)

        # Fresh install with explicit AF_TUWUNEL_PUBLIC_HOST overrides well_known host
        self.config_file.unlink()
        self.prepare_release("2.2.0")
        r2 = self.run_script(
            "install",
            AETHERFLOW_BASE_DOMAIN="",
            AF_TUWUNEL_SERVER_NAME="example.com",
            AF_TUWUNEL_PUBLIC_HOST="chat.example.com",
        )
        self.assertEqual(r2.returncode, 0, self.combined_output(r2))
        cfg2 = tomllib.loads(self.config_file.read_text(encoding="utf-8"))
        self.assertEqual(cfg2["global"]["server_name"], "example.com")
        self.assertEqual(cfg2["global"]["well_known"]["client"], "https://chat.example.com")
        self.assertEqual(cfg2["global"]["well_known"]["server"], "chat.example.com:443")

    def test_safe_chown_tree_skips_symlinks_and_hardlinks_and_preserves_existing_opt_mode(self):
        opt_dir = self.root / "opt"
        opt_dir.chmod(0o751)
        r1 = self.run_script("install", AETHERFLOW_BASE_DOMAIN="example.com")
        self.assertEqual(r1.returncode, 0, self.combined_output(r1))
        # Pre-existing /opt parent was not chmodded by installer
        self.assertEqual(opt_dir.stat().st_mode & 0o777, 0o751)

        # Plant symlink and hardlink (nlink=2) inside /var/lib/tuwunel before update
        outside_dir = self.root / "outside"
        outside_dir.mkdir(exist_ok=True)
        sym_target = outside_dir / "secret-target"
        sym_target.write_text("untouched\n", encoding="utf-8")
        (self.data_dir / "escape_link").symlink_to(sym_target)

        hl_target = outside_dir / "hardlink-target"
        hl_target.write_text("hardlinked\n", encoding="utf-8")
        os.link(hl_target, self.data_dir / "hardlinked_file")
        (self.data_dir / "CURRENT").write_text("MANIFEST-OWN\n", encoding="utf-8")

        self.prepare_release("2.2.0")
        r2 = self.run_script("install", AF_PACKAGE_ACTION="update")
        self.assertEqual(r2.returncode, 0, self.combined_output(r2))

        # No recursive chown -hRP / -R calls
        cmds = self.commands()
        self.assertFalse(
            any(c[0] == "chown" and any("R" in arg for arg in c[1:] if arg.startswith("-")) for c in cmds),
            f"Unexpected recursive chown call: {[c for c in cmds if c[0] == 'chown']}",
        )
        self.assertIn("[WARN]", r2.stderr)
        self.assertIn("Skipping symlink during ownership walk", r2.stderr)
        self.assertIn("Skipping hardlinked file", r2.stderr)
        self.assertTrue((self.data_dir / "escape_link").is_symlink())
        self.assertEqual(sym_target.read_text(encoding="utf-8"), "untouched\n")
        self.assertEqual(hl_target.stat().st_nlink, 2)

    def test_two_failed_updates_prune_data_copies_and_start_of_run_cleans_stale_non_pending(self):
        r1 = self.run_script("install", AETHERFLOW_BASE_DOMAIN="example.com", AF_APP_PORT="8465")
        self.assertEqual(r1.returncode, 0, self.combined_output(r1))
        (self.data_dir / "CURRENT").write_text("MANIFEST-V1\n", encoding="utf-8")
        (self.data_dir / "media").mkdir(exist_ok=True)
        media_file = self.data_dir / "media/blob1"
        media_file.write_bytes(b"matrix-media-payload")
        media_ino = media_file.stat().st_ino

        # Plant an older completed af-tuwunel backup with leftover data-* copies (no .af-archive-pending)
        # AND a foreign-owned backup that must never be touched.
        stale_backup = self.root / "opt/tuwunel.af-backup.old001"
        stale_backup.mkdir(parents=True)
        (stale_backup / ".af-archive-owner").write_text("af-tuwunel\n", encoding="utf-8")
        (stale_backup / "data-0").mkdir()
        (stale_backup / "data-0/.registration_token").write_text("stale-token\n", encoding="utf-8")
        (stale_backup / "data-db").mkdir()
        (stale_backup / "data-db/CURRENT").write_text("STALE\n", encoding="utf-8")

        foreign_backup = self.root / "opt/tuwunel.af-backup.for001"
        foreign_backup.mkdir(parents=True)
        (foreign_backup / ".af-archive-owner").write_text("af-other\n", encoding="utf-8")
        (foreign_backup / "data-0").mkdir()
        (foreign_backup / "data-0/keep").write_text("keep\n", encoding="utf-8")

        # Failed update #1
        self.prepare_release("2.2.0")
        r_fail1 = self.run_script(
            "install",
            AF_PACKAGE_ACTION="update",
            AF_TEST_MUTATE_DB_ON_RESTART="1",
            AF_TEST_FAIL_HEALTH="1",
        )
        self.assertNotEqual(r_fail1.returncode, 0)
        self.assertIn("did not become ready", self.combined_output(r_fail1))
        self.assertEqual((self.data_dir / "CURRENT").read_text(encoding="utf-8"), "MANIFEST-V1\n")
        self.assertFalse((self.data_dir / "UPGRADE-SCHEMA-MARKER").exists())
        self.assertEqual(media_file.read_bytes(), b"matrix-media-payload")
        self.assertEqual(media_file.stat().st_ino, media_ino)

        # Failed update #2
        (self.root / ".mock-db-mutated").unlink()
        self.prepare_release("2.2.1")
        r_fail2 = self.run_script(
            "install",
            AF_PACKAGE_ACTION="update",
            AF_TEST_MUTATE_DB_ON_RESTART="1",
            AF_TEST_FAIL_HEALTH="1",
        )
        self.assertNotEqual(r_fail2.returncode, 0)
        self.assertIn("did not become ready", self.combined_output(r_fail2))
        self.assertEqual((self.app_dir / ".af-version").read_text(encoding="utf-8").strip(), "2.1.1")
        self.assertEqual((self.data_dir / "CURRENT").read_text(encoding="utf-8"), "MANIFEST-V1\n")
        self.assertEqual(media_file.read_bytes(), b"matrix-media-payload")
        self.assertEqual(media_file.stat().st_ino, media_ino)

        # Zero data-* copies may remain in any af-tuwunel-owned backup dir after two failed updates
        af_backups = [
            p
            for p in (self.root / "opt").glob("tuwunel.af-backup.*")
            if (p / ".af-archive-owner").is_file()
            and (p / ".af-archive-owner").read_text(encoding="utf-8").strip() == "af-tuwunel"
        ]
        self.assertGreaterEqual(len(af_backups), 3)
        for backup in af_backups:
            self.assertEqual(list(backup.glob("data-*")), [], f"Leaked data-* copy in {backup}")
        self.assertTrue((foreign_backup / "data-0/keep").is_file(), "Foreign backup must remain untouched")

    def test_db_backup_and_size_limit_exclude_media_directory(self):
        r1 = self.run_script("install", AETHERFLOW_BASE_DOMAIN="example.com")
        self.assertEqual(r1.returncode, 0, self.combined_output(r1))
        (self.data_dir / "CURRENT").write_text("MANIFEST-SMALL-DB\n", encoding="utf-8")
        (self.data_dir / "media").mkdir(exist_ok=True)
        media_blob = self.data_dir / "media/huge-upload.bin"
        media_blob.write_bytes(b"simulated-multi-gb-media")
        media_ino = media_blob.stat().st_ino

        # Total dir (incl. media) is 5000 MiB (> 2048 MiB), but RocksDB without media/ is 50 MiB -> update succeeds!
        self.prepare_release("2.2.0")
        r_ok = self.run_script(
            "install",
            AF_PACKAGE_ACTION="update",
            AF_TEST_DU_MB="5000",
            AF_TEST_DU_NO_MEDIA_MB="50",
        )
        self.assertEqual(r_ok.returncode, 0, self.combined_output(r_ok))
        self.assertEqual((self.app_dir / ".af-version").read_text(encoding="utf-8").strip(), "2.2.0")
        self.assertEqual(media_blob.read_bytes(), b"simulated-multi-gb-media")
        self.assertEqual(media_blob.stat().st_ino, media_ino)

        cmds = self.commands()
        expected_excl = f"--exclude={self.data_dir}/media"
        self.assertTrue(
            any(c[0] == "du" and expected_excl in c for c in cmds),
            f"Expected du to exclude media/: {[c for c in cmds if c[0] == 'du']}",
        )

        # Failed update restores RocksDB without touching media/ in place
        self.prepare_release("2.2.1")
        r_rb = self.run_script(
            "install",
            AF_PACKAGE_ACTION="update",
            AF_TEST_DU_MB="5000",
            AF_TEST_DU_NO_MEDIA_MB="50",
            AF_TEST_MUTATE_DB_ON_RESTART="1",
            AF_TEST_FAIL_HEALTH="1",
        )
        self.assertNotEqual(r_rb.returncode, 0)
        self.assertIn("did not become ready", self.combined_output(r_rb))
        self.assertEqual((self.app_dir / ".af-version").read_text(encoding="utf-8").strip(), "2.2.0")
        self.assertEqual((self.data_dir / "CURRENT").read_text(encoding="utf-8"), "MANIFEST-SMALL-DB\n")
        self.assertFalse((self.data_dir / "UPGRADE-SCHEMA-MARKER").exists())
        self.assertEqual(media_blob.read_bytes(), b"simulated-multi-gb-media")
        self.assertEqual(media_blob.stat().st_ino, media_ino)

        # RocksDB itself (excluding media/) > 2048 MiB still fails closed
        self.prepare_release("2.2.2")
        r_big = self.run_script(
            "install",
            AF_PACKAGE_ACTION="update",
            AF_TEST_DU_MB="5000",
            AF_TEST_DU_NO_MEDIA_MB="2500",
        )
        self.assertNotEqual(r_big.returncode, 0)
        self.assertIn("excluding media/", self.combined_output(r_big))
        self.assertIn("exceeds the automatic rollback snapshot limit", self.combined_output(r_big))

    def test_fresh_install_base_domain_db_empty_vs_locked_and_unreadable(self):
        db_dir = self.root / "var/lib/aetherflow"
        db_dir.mkdir(parents=True, exist_ok=True)
        db_path = db_dir / "aetherflow.sqlite"

        def init_settings_db(base_domain_val):
            if db_path.exists():
                db_path.unlink()
            conn = sqlite3.connect(str(db_path))
            try:
                conn.execute("CREATE TABLE settings (id INTEGER PRIMARY KEY, base_domain TEXT)")
                conn.execute("INSERT INTO settings (id, base_domain) VALUES (1, ?)", (base_domain_val,))
                conn.commit()
            finally:
                conn.close()

        # 1. Existing DB is locked (BEGIN EXCLUSIVE) -> fresh install MUST FAIL CLOSED (not fall back to aether.local)
        init_settings_db("example.com")
        lock_conn = sqlite3.connect(str(db_path), isolation_level=None)
        try:
            lock_conn.execute("BEGIN EXCLUSIVE")
            r_locked = self.run_script("install", AF_DB_PATH=str(db_path))
        finally:
            lock_conn.execute("ROLLBACK")
            lock_conn.close()
        self.assertNotEqual(r_locked.returncode, 0)
        out_locked = self.combined_output(r_locked)
        self.assertIn("Unable to read AetherFlow base domain", out_locked)
        self.assertIn("database is locked", out_locked)
        self.assertIn("Refusing to fall back to tuwunel.aether.local", out_locked)
        self.assertFalse(self.config_file.exists())
        self.assertFalse(self.lock_file.exists())
        self.assertFalse(self.binary.exists())

        # 2. Corrupt / unreadable existing DB file -> fresh install MUST FAIL CLOSED
        db_path.write_bytes(b"NOT A SQLITE DATABASE HEADER")
        r_corrupt = self.run_script("install", AF_DB_PATH=str(db_path))
        self.assertNotEqual(r_corrupt.returncode, 0)
        out_corrupt = self.combined_output(r_corrupt)
        self.assertIn("Unable to read AetherFlow base domain", out_corrupt)
        self.assertIn("not a valid SQLite 3 database", out_corrupt)
        self.assertFalse(self.config_file.exists())
        self.assertFalse(self.lock_file.exists())

        # 3. Valid DB with explicitly empty base_domain -> genuinely unconfigured, falls back to tuwunel.aether.local
        init_settings_db("")
        r_empty = self.run_script("install", AF_DB_PATH=str(db_path))
        self.assertEqual(r_empty.returncode, 0, self.combined_output(r_empty))
        cfg_empty = tomllib.loads(self.config_file.read_text(encoding="utf-8"))
        self.assertEqual(cfg_empty["global"]["server_name"], "tuwunel.aether.local")
        self.assertIn("[WARN]", r_empty.stderr)

        # Clean up for next fresh install check
        shutil.rmtree(self.config_dir)
        shutil.rmtree(self.data_dir)
        shutil.rmtree(self.app_dir)
        self.lock_file.unlink()

        # 4. Valid DB with configured base_domain -> uses tuwunel.<base_domain>
        init_settings_db("example.com")
        r_dom = self.run_script("install", AF_DB_PATH=str(db_path))
        self.assertEqual(r_dom.returncode, 0, self.combined_output(r_dom))
        cfg_dom = tomllib.loads(self.config_file.read_text(encoding="utf-8"))
        self.assertEqual(cfg_dom["global"]["server_name"], "tuwunel.example.com")
        self.assertEqual(cfg_dom["global"]["well_known"]["client"], "https://tuwunel.example.com")

    def test_stage_app_archive_failure_cleans_stage_dir_and_preserves_pending_backup(self):
        r1 = self.run_script("install", AETHERFLOW_BASE_DOMAIN="example.com")
        self.assertEqual(r1.returncode, 0, self.combined_output(r1))

        # Plant a pending backup dir so stage_app_archive fails before moving STAGE_DIR
        pending_backup = self.root / "opt/tuwunel.af-backup.pend01"
        pending_backup.mkdir(parents=True)
        (pending_backup / ".af-archive-owner").write_text("af-tuwunel\n", encoding="utf-8")
        (pending_backup / ".af-archive-pending").write_text("", encoding="utf-8")
        (pending_backup / "data-0").mkdir()
        (pending_backup / "data-0/keep").write_text("pending-recovery\n", encoding="utf-8")

        self.prepare_release("2.2.0")
        r_fail = self.run_script("install", AF_PACKAGE_ACTION="update")
        self.assertNotEqual(r_fail.returncode, 0)
        self.assertIn("interrupted application update needs recovery", self.combined_output(r_fail))

        # No leaked stage or download temp directories
        tmp_dir = self.root / "var/tmp"
        self.assertEqual(list(tmp_dir.glob("tuwunel-stage.*")), [])
        self.assertEqual(list(tmp_dir.glob("tuwunel-dl.*")), [])
        # Pending backup's data-0 must not have been pruned
        self.assertTrue((pending_backup / "data-0/keep").is_file())


if __name__ == "__main__":
    unittest.main()
