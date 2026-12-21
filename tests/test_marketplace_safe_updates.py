#!/usr/bin/env python3
import contextlib
import hashlib
import json
import os
import re
from pathlib import Path
import shutil
import sqlite3
import subprocess
import tempfile
import unittest
import zipfile
from unittest import mock

import sys
sys.path.insert(0, str(Path(__file__).resolve().parent))
from installer_test_helpers import common_functions

ROOT = Path(__file__).resolve().parents[1]


def rclone_readiness_functions(script):
    definitions = []
    for name in ("rclone_env_config", "resolve_standalone_api_port", "wait_for_service_ready"):
        start = script.index(f"{name}() {{")
        end = script.index("\n}\n", start) + 3
        definitions.append(script[start:end])
    return "\n".join(definitions)


MOCK_SCRIPT = r"""#!/bin/bash
set -e
root="${TEST_ROOT}"
cmd="$(basename "$0")"
printf '%s %s\n' "$cmd" "$*" >> "${root}/mock_commands.log"

case "$cmd" in
    dpkg)
        if [[ "$1" == "--compare-versions" ]]; then
            if [[ -x /usr/bin/dpkg ]]; then exec /usr/bin/dpkg "$@"; fi
            exec /usr/bin/python3 "__AF_INSTALLER_HELPERS__" "$@"
        fi
        echo "amd64"
        exit 0
        ;;
    dpkg-deb)
        echo "3.0.0"
        exit 0
        ;;
    dpkg-query)
        if [[ "$*" == *db:Status-Status* ]]; then printf 'installed '; fi
        echo "3.0.0"
        exit 0
        ;;
    uname)
        echo "x86_64"
        exit 0
        ;;
    flock)
        exit 0
        ;;
    jq)
        case "$*" in
            *token*)
                echo "mock-token"
                exit 0
                ;;
            *browser_download_url*)
                echo "https://github.com/kasmtech/KasmVNC/releases/download/v3.0.0/kasmvnc.deb"
                exit 0
                ;;
            *digest*)
                printf '#!/bin/sh\nexit 0\n' | /usr/bin/sha256sum | awk '{print "sha256:" $1}'
                exit 0
                ;;
            *tag_name*|*0*.name*)
                echo "v3.0.0"
                exit 0
                ;;
            *)
                echo "mock-jq"
                exit 0
                ;;
        esac
        ;;
    sha256sum)
        exec /usr/bin/sha256sum "$@"
        ;;
    node)
        if [ "$1" = "-v" ]; then
            echo "${TEST_NODE_VERSION:-v20.18.0}"
            exit 0
        fi
        exit 0
        ;;
    curl)
        if [[ "$*" == *http_code* ]]; then echo 200; exit 0; fi
        out=""
        prev=""
        for arg in "$@"; do
            if [ "$prev" = "-o" ]; then
                out="$arg"
                break
            fi
            prev="$arg"
        done
        if [[ "$*" == *github.com/*/releases/latest* ]]; then
            if [[ "$*" == *url_effective* ]]; then
                printf 'https://github.com/fixture/app/releases/tag/v3.0.0\n'
            elif [ -n "$out" ]; then
                mkdir -p "$(dirname "$out")"
                printf '{"tag_name":"v3.0.0"}\n' > "$out"
            else
                printf '{"tag_name":"v3.0.0"}\n'
            fi
            exit 0
        fi
        if [ "${FAIL_STAGE:-}" = "download" ]; then
            printf "injected failure %s\n" "$FAIL_STAGE" >> "${root}/mock_commands.log"
            exit 22
        fi
        if [ -n "$out" ]; then
            mkdir -p "$(dirname "$out")"
            if [[ "$* $out" == *speedtest* || "$* $out" == *librespeed* ]] && [[ "$out" == *.tar.gz || "$out" == *.tgz ]]; then
                /usr/bin/python3 - "$out" <<'PYEOF'
import io, sys, tarfile
with tarfile.open(sys.argv[1], "w:gz") as tf:
    data = b"#!/bin/sh\nexit 0\n"
    info = tarfile.TarInfo(name="speedtest-backend")
    info.size = len(data)
    info.mode = 0o755
    tf.addfile(info, io.BytesIO(data))
PYEOF
            elif [[ "$* $out" == *radarr* ]] && [[ "$out" == *.tar.gz || "$out" == *.tgz ]]; then
                /usr/bin/python3 - "$out" <<'PYEOF'
import io, os, sys, tarfile
ver = os.environ.get("MOCK_RADARR_BIN_VERSION", "5.16.3.9541")
with tarfile.open(sys.argv[1], "w:gz") as tf:
    script = f"#!/bin/sh\necho 'Radarr version {ver}'\n".encode()
    info = tarfile.TarInfo(name="Radarr/Radarr")
    info.size = len(script)
    info.mode = 0o755
    tf.addfile(info, io.BytesIO(script))
PYEOF
            elif [[ "$* $out" == *sonarr* ]] && [[ "$out" == *.tar.gz || "$out" == *.tgz ]]; then
                /usr/bin/python3 - "$out" <<'PYEOF'
import io, os, sys, tarfile
ver = os.environ.get("MOCK_SONARR_BIN_VERSION", "4.0.12.2823")
with tarfile.open(sys.argv[1], "w:gz") as tf:
    script = f"#!/bin/sh\necho 'Sonarr version {ver}'\n".encode()
    info = tarfile.TarInfo(name="Sonarr/Sonarr")
    info.size = len(script)
    info.mode = 0o755
    tf.addfile(info, io.BytesIO(script))
PYEOF
            elif [[ "$* $out" == *prowlarr* ]] && [[ "$out" == *.tar.gz || "$out" == *.tgz ]]; then
                /usr/bin/python3 - "$out" <<'PYEOF'
import io, os, sys, tarfile
ver = os.environ.get("MOCK_PROWLARR_BIN_VERSION", "1.28.2.4885")
with tarfile.open(sys.argv[1], "w:gz") as tf:
    script = f"#!/bin/sh\necho 'Prowlarr version {ver}'\n".encode()
    info = tarfile.TarInfo(name="Prowlarr/Prowlarr")
    info.size = len(script)
    info.mode = 0o755
    tf.addfile(info, io.BytesIO(script))
PYEOF
            elif [[ "$* $out" == *sabnzbd* ]] && [[ "$out" == *.tar.gz || "$out" == *.tgz ]]; then
                /usr/bin/python3 - "$out" <<'PYEOF'
import io, sys, tarfile
with tarfile.open(sys.argv[1], "w:gz") as tf:
    for rel_name, body in (("SABnzbd-4.3.3/SABnzbd.py", b"print('fixture')\n"), ("SABnzbd-4.3.3/requirements.txt", b"")):
        info = tarfile.TarInfo(name=rel_name)
        info.size = len(body)
        info.mode = 0o644
        tf.addfile(info, io.BytesIO(body))
PYEOF
            else
                printf '#!/bin/sh\nexit 0\n' > "$out"
            fi
            /usr/bin/sha256sum "$out" | awk '{print $1}' > "$out.sha256"
        else
            printf '%s\n' '{"token":"mock-token","layers":[{"digest":"sha256:fixture"}]}'
        fi
        exit 0
        ;;
    git)
        if [ "$1" = "clone" ]; then
            if [ "${FAIL_STAGE:-}" = "download" ] || [ "${FAIL_STAGE:-}" = "clone" ]; then
            printf "injected failure %s\n" "$FAIL_STAGE" >> "${root}/mock_commands.log"
                exit 1
            fi
            dest="${!#}"
            mkdir -p "$dest"
            if echo "$*" | grep -q "cloudplow"; then
                cat <<'EOF' > "${dest}/cloudplow.py"
print("mock cloudplow")
EOF
                touch "${dest}/requirements.txt"
            elif echo "$*" | grep -q "overseerr"; then
                mkdir -p "${dest}/dist"
                touch "${dest}/dist/index.js"
                touch "${dest}/package.json"
            elif echo "$*" | grep -q "Tautulli"; then
                cat <<'EOF' > "${dest}/Tautulli.py"
print("mock tautulli")
EOF
            elif echo "$*" | grep -q "calibre-web"; then
                cat <<'EOF' > "${dest}/cps.py"
print("mock cps")
EOF
                touch "${dest}/requirements.txt"
            elif echo "$*" | grep -q "paperless-ngx"; then
                mkdir -p "${dest}/src"
                cat <<'EOF' > "${dest}/src/manage.py"
print("mock manage")
EOF
            elif echo "$*" | grep -q "McVNC"; then
                mkdir -p "${dest}/target/release"
                touch "${dest}/target/release/mcvnc"
                chmod +x "${dest}/target/release/mcvnc"
            fi
            exit 0
        elif [ "$1" = "ls-remote" ]; then
            case "$*" in
                *' HEAD') printf 'abcdef1234567890abcdef1234567890abcdef12\tHEAD\n' ;;
                *) printf 'abcdef1234567890abcdef1234567890abcdef12\trefs/tags/v3.0.0\n' ;;
            esac
            exit 0
        elif [ "$1" = "-C" ]; then
            case "$*" in
                *rev-parse*|*rev-list*)
                    echo "abcdef1234567890abcdef1234567890abcdef12"
                    ;;
                *checkout*|*fetch*)
                    ;;
                *)
                    echo "v3.0.0"
                    ;;
            esac
            exit 0
        elif [ "$1" = "describe" ] || [ "$1" = "tag" ]; then
            echo "v3.0.0"
            exit 0
        fi
        exit 0
        ;;
    yarn)
        if [ "${FAIL_STAGE:-}" = "build" ]; then
            printf "injected failure %s\n" "$FAIL_STAGE" >> "${root}/mock_commands.log"
            exit 1
        fi
        if [ "$1" = "build" ]; then
            mkdir -p dist
            touch dist/index.js
        fi
        exit 0
        ;;
    npm)
        if [ "${FAIL_STAGE:-}" = "npm" ]; then
            printf "injected failure %s\n" "$FAIL_STAGE" >> "${root}/mock_commands.log"
            exit 1
        fi
        echo "$*" >> "${root}/npm_installed.log"
        if [[ "$*" == *--prefix* && "$*" == *n8n* ]]; then
            while [[ "$1" != --prefix ]]; do shift; done
            mkdir -p "$2/node_modules/.bin" "$2/node_modules/n8n"
            printf '{"name":"n8n","version":"2.1.0"}\n' > "$2/node_modules/n8n/package.json"
            printf '#!/bin/bash\necho 2.1.0\n' > "$2/node_modules/.bin/n8n"
            chmod +x "$2/node_modules/.bin/n8n"
        fi
        exit 0
        ;;
    pip|pip3)
        if [ "${FAIL_STAGE:-}" = "pip" ] || [ "${FAIL_STAGE:-}" = "build" ]; then
            printf "injected failure %s\n" "$FAIL_STAGE" >> "${root}/mock_commands.log"
            exit 1
        fi
        exit 0
        ;;
    tar)
        c_dir="."
        prev=""
        for arg in "$@"; do
            if [ "$prev" = "-C" ]; then
                c_dir="$arg"
                break
            fi
            prev="$arg"
        done
        mkdir -p "$c_dir"
        case "$*" in
            *speedtest*|*librespeed*)
                printf '#!/bin/sh\nexit 0\n' > "${c_dir}/speedtest-backend"
                chmod +x "${c_dir}/speedtest-backend"
                ;;
            *paperless*)
                mkdir -p "${c_dir}/src"
                printf 'print("mock manage")\n' > "${c_dir}/src/manage.py"
                ;;
            *flaresolverr*)
                printf '#!/bin/sh\nexit 0\n' > "${c_dir}/flaresolverr"
                chmod +x "${c_dir}/flaresolverr"
                ;;
            *sabnzbd*)
                printf 'print("fixture")\n' > "${c_dir}/SABnzbd.py"
                touch "${c_dir}/requirements.txt"
                ;;
        esac
        exit 0
        ;;
    python|python3)
        if [ "$1" = "-m" ] && [ "$2" = "venv" ]; then
            venv_dir="$3"
            mkdir -p "${venv_dir}/bin"
            cat <<'EOF' > "${venv_dir}/bin/python"
#!/bin/bash
if [[ "$1" == "-m" && "$2" == "pip" ]]; then
    shift 2
    exec "$TEST_ROOT/mock-bin/pip" "$@"
fi
if [[ "${1:-}" == *manage.py && "${2:-}" == "${FAIL_STAGE:-}" ]]; then
    printf 'injected failure %s\n' "$FAIL_STAGE" >> "$TEST_ROOT/mock_commands.log"
    exit 1
fi
exit 0
EOF
            chmod +x "${venv_dir}/bin/python"
            cp "${venv_dir}/bin/python" "${venv_dir}/bin/python3"
            cp "$0" "${venv_dir}/bin/pip"
            printf '#!%s/bin/python\n' "$venv_dir" > "${venv_dir}/bin/entrypoint"
            printf 'VIRTUAL_ENV=%s\n' "$venv_dir" > "${venv_dir}/bin/activate"
            cat <<'EOF' > "${venv_dir}/bin/hass"
#!/bin/sh
echo "2026.11.0"
exit 0
EOF
            chmod +x "${venv_dir}/bin/hass"
            exit 0
        else
            exec /usr/bin/python3 "$@"
        fi
        ;;
    systemctl)
        sub="$1"
        arguments="$*"
        shift
        unit=""
        prev_arg=""
        for arg in "$@"; do
            case "$arg" in
                --property=*|-p=*) ;;
                -*) ;;
                *)
                    if [ "$prev_arg" != "-p" ] && [ "$prev_arg" != "--property" ]; then
                        unit="${arg%.service}"
                    fi
                    ;;
            esac
            prev_arg="$arg"
        done
        if [ "$sub" = "is-active" ]; then
            quiet=false
            if [[ " $arguments " =~ [[:space:]](--quiet|-q)[[:space:]] ]]; then
                quiet=true
            fi
            all_active=true
            has_units=false
            for u in "$@"; do
                [[ "$u" == -* ]] && continue
                u="${u%.service}"
                has_units=true
                if [ ! -f "${root}/service_active_${u}" ]; then
                    all_active=false
                    break
                fi
            done
            if [ "$has_units" = true ] && [ "$all_active" = true ]; then
                [ "$quiet" = false ] && echo "active"
                exit 0
            else
                [ "$quiet" = false ] && echo "inactive"
                exit 3
            fi
        elif [ "$sub" = "show" ]; then
            unit=""
            prev_arg=""
            for arg in "$@"; do
                case "$arg" in
                    --property=*|-p=*) ;;
                    -*) ;;
                    *)
                        if [ "$prev_arg" != "-p" ] && [ "$prev_arg" != "--property" ]; then
                            unit="${arg%.service}"
                            break
                        fi
                        ;;
                esac
                prev_arg="$arg"
            done
            if [ -n "$unit" ] && [ -f "${root}/service_active_${unit}" ]; then
                echo "LoadState=loaded"
                echo "ActiveState=active"
                echo "MainPID=0"
                echo "UnitFileState=enabled"
            else
                echo "LoadState=loaded"
                echo "ActiveState=inactive"
                echo "MainPID=0"
                echo "UnitFileState=enabled"
            fi
            exit 0
        elif [ "$sub" = "is-enabled" ]; then
            unit=""
            for u in "$@"; do
                [[ "$u" == -* ]] && continue
                unit="${u%.service}"
                break
            done
            if [ -n "$unit" ] && [ -f "${root}/service_enabled_${unit}" ]; then
                exit 0
            else
                exit 1
            fi
        elif [ "$sub" = "start" ]; then
            for u in "$@"; do
                [[ "$u" == -* ]] && continue
                u="${u%.service}"
                touch "${root}/service_active_${u}"
                echo "started ${u}" >> "${root}/systemctl.log"
            done
            exit 0
        elif [ "$sub" = "stop" ]; then
            for u in "$@"; do
                [[ "$u" == -* ]] && continue
                u="${u%.service}"
                rm -f "${root}/service_active_${u}"
                echo "stopped ${u}" >> "${root}/systemctl.log"
            done
            exit 0
        elif [ "$sub" = "restart" ]; then
            for u in "$@"; do
                [[ "$u" == -* ]] && continue
                u="${u%.service}"
                touch "${root}/service_active_${u}"
                echo "restarted ${u}" >> "${root}/systemctl.log"
            done
            exit 0
        elif [ "$sub" = "enable" ]; then
            for enabled_unit in "$@"; do
                [[ "$enabled_unit" == -* ]] && continue
                enabled_unit="${enabled_unit%.service}"
                touch "${root}/service_enabled_${enabled_unit}"
                if [[ "$arguments" == *--now* ]]; then touch "${root}/service_active_${enabled_unit}"; fi
            done
            exit 0
        elif [ "$sub" = "daemon-reload" ]; then
            exit 0
        fi
        exit 0
        ;;
    openssl)
        if [[ "${1:-}" == req ]]; then
            previous=""
            for argument in "$@"; do
                if [[ "$previous" == -out || "$previous" == -keyout ]]; then
                    printf 'fixture TLS material\n' > "$argument"
                fi
                previous="$argument"
            done
            exit 0
        fi
        echo "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"
        exit 0
        ;;
    sha256sum)
        exit 0
        ;;
    chmod)
        exec /bin/chmod "$@"
        ;;
    install)
        if [ "$1" = "-d" ]; then
            while [ "$#" -gt 0 ]; do
                case "$1" in -o|-g|-m) shift 2 ;; -d) shift ;; *) mkdir -p "$1"; shift ;; esac
            done
        else
            exec /usr/bin/install "$@"
        fi
        exit 0
        ;;
    kasmvncpasswd)
        touch "${!#}"
        exit 0
        ;;
    apt-get|chown|useradd|usermod|userdel|groupdel|id|cargo)
        exit 0
        ;;
    sudo)
        while [ "$#" -gt 0 ]; do
            case "$1" in -u) shift 2 ;; -H|-n|--) shift ;; *) break ;; esac
        done
        exec "$@"
        ;;
    su|runuser)
        while [ "$#" -gt 0 ]; do
            case "$1" in
                -u) shift 2 ;;
                -c) shift ;;
                --) shift ;;
                *)
                    if [ "$#" -gt 1 ] && { [ "$2" = "-c" ] || [ "$2" = "--" ]; }; then
                        shift
                    else
                        break
                    fi
                    ;;
            esac
        done
        exec "$@"
        ;;
    *)
        exit 0
        ;;
esac
"""


class SafeMarketplaceUpdatesTests(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.root = Path(self.tmp.name)

        for directory in (
            "mock-bin",
            "opt/AetherFlow/packages",
            "opt/AetherFlow/logs",
            "var/log/aetherflow",
            "var/backups",
            "etc/systemd/system",
            "etc/mcvnc",
            "etc/kasmvnc",
            "run/lock",
            "install",
            "home",
            "srv",
            "mnt",
            "usr/local/bin",
            "usr/bin",
            "usr/sbin",
            "usr/lib",
            "usr/share",
        ):
            (self.root / directory).mkdir(parents=True, exist_ok=True)

        (self.root / "etc/os-release").write_text("ID=ubuntu\nVERSION_CODENAME=noble\n")

        for command in (
            "dpkg", "dpkg-deb", "dpkg-query", "uname", "flock", "jq", "sha256sum", "node", "curl", "git", "yarn", "npm", "pip", "pip3",
            "tar", "python", "python3", "systemctl", "openssl", "apt-get", "chown", "chmod",
            "useradd", "usermod", "userdel", "groupdel", "id", "install", "sudo", "runuser", "cargo", "kasmvncpasswd"
        ):
            p = self.root / "mock-bin" / command
            p.write_text(MOCK_SCRIPT.replace("__AF_INSTALLER_HELPERS__", str(ROOT / "tests/installer_test_helpers.py")))
            p.chmod(0o755)
            shutil.copy2(p, self.root / 'usr/bin' / command)

        common_content = r"""set -euo pipefail
MASTER_USER=admin
MASTER_PASS=testpass123
log_info() { printf '%s\n' "$*" >> "$LOGFILE"; }
log_warn() { printf '%s\n' "$*" >> "$LOGFILE"; }
log_error() { printf '%s\n' "$*" >&2; }
print_warn() { printf '%s\n' "$*" >&2; }
print_error() { printf '%s\n' "$*" >&2; }
report_progress() { :; }
require_root() { :; }
ensure_node() { :; }
sync_node_global_bins() { :; }
# The private runtime reuses the mock node, so TEST_NODE_VERSION still drives `node -v`.
install_private_node_runtime() { mkdir -p "$2/bin"; ln -sfn "$(command -v node)" "$2/bin/node"; printf '%s\n' "$1" > "$2/.af-node-major"; }
get_base_domain() { printf 'example.com\n'; }
write_lock() { touch "$TEST_ROOT/install/.$1.lock"; INSTALL_COMMITTED=true; [[ -z "${AF_ARCHIVE_BACKUP:-}" ]] || rm -f "$AF_ARCHIVE_BACKUP/.af-archive-pending"; }
lock_path() { printf '%s/install/.%s.lock\n' "$TEST_ROOT" "$1"; }
remove_lock() { rm -f "$TEST_ROOT/install/.$1.lock"; }
purge_systemd_unit() { :; }
command_exists() { command -v "$1" >/dev/null 2>&1; }
seed_servarr_master_user() { :; }
application_readiness_url() { printf 'http://127.0.0.1:%s/\n' "${2:-7878}"; }
"""
        common_content += common_functions(
            "systemd_unit_inactive",
            "stop_systemd_unit",
            "github_latest_tag",
            "node_build",
            "install_npm_app",
            "replace_app_tree",
            "write_app_version",
            "resolve_installed_binary_version",
            "queue_app_version",
            "commit_app_versions",
            "safe_restore_path_from_backup",
            "snapshot_state_dirs",
            "restore_state_snapshot",
            "begin_state_transaction",
            "cleanup_state_transaction",
            "verify_systemd_service_active",
            "wait_for_service_ready",
            "verify_download_sha256",
            "download_file",
            "download_servarr_archive",
            "git_checkout_version",
            "git_stage_exact_revision",
            "verify_deb_installed",
            "safe_rm_rf",
            "snapshot_app_state",
            "restore_app_state",
            "safe_config_python",
            "validate_config_paths",
            "write_config_file",
            "derive_app_password",
            "set_config_file_mode",
            "verify_sha256",
            "set_config_value",
            "af_archive_state_paths_nofollow_ok",
            "stage_app_archive",
            "rollback_app_archive_update",
            "finish_app_archive_update",
            "af_cleanup_job_scratch",
            "af_prepare_job_scratch",
            "_af_redact_awk",
            "_af_redact_sed",
            "_af_redact_without_python",
            "_af_redact_ascii_fallback",
            "_af_truncate_receipt_field",
            "af_write_failure_receipt",
            "af_prepare_logfile_path",
            "af_validate_tar_archive",
            "report_progress",
            "check_disk_space",
        )
        (self.root / "opt/AetherFlow/packages/common.sh").write_text(self.rebase(common_content))

    def rebase(self, source):
        prefixes = ('/usr/local', '/usr/bin', '/usr/sbin', '/usr/lib', '/usr/share', '/opt', '/var', '/etc', '/srv', '/mnt', '/run', '/install', '/tmp', '/home', '/root', '/data')
        pattern = re.compile(r'(?<![\w/.-])(' + '|'.join(re.escape(prefix) for prefix in prefixes) + r')(?=/|[^\w.-]|$)')
        return pattern.sub(lambda match: str(self.root) + match.group(0), source)

    def run_script(self, package, action="install", **environment):
        script_path = ROOT / f"packages/package/{action}/{action}package-{package}"
        source = script_path.read_text()
        root_posix = str(self.root).replace("\\", "/")

        (self.root / "tmp").mkdir(exist_ok=True)
        source = self.rebase(source)

        staged_script = self.root / "run_test_script.sh"
        staged_script.write_text(source)
        staged_script.chmod(0o755)

        env = {
            **os.environ,
            "PATH": f"{self.root}/mock-bin:{os.environ['PATH']}",
            "HOME": f"{root_posix}/home",
            "TEST_ROOT": root_posix,
            "TMPDIR": f"{root_posix}/tmp",
            "AETHERFLOW_INSTALL_ROOT": root_posix,
            "AETHERFLOW_SKIP_PROVENANCE_VERIFY": "1",
            "LOGFILE": f"{root_posix}/test.log",
            **environment,
        }

        bash_cmd = "bash"
        if os.name == "nt":
            for candidate in (
                os.environ.get("AF_GIT_BASH", ""),
                r"C:\Program Files\Git\bin\bash.exe",
                r"C:\Program Files\Git\usr\bin\bash.exe",
            ):
                if candidate and Path(candidate).exists():
                    bash_cmd = candidate
                    break

        result = subprocess.run(
            [bash_cmd, str(staged_script).replace("\\", "/")],
            env=env,
            capture_output=True,
            text=True,
            timeout=30,
        )
        if environment.get('FAIL_STAGE'):
            self.assertIn(f"injected failure {environment['FAIL_STAGE']}",
                          (self.root / 'mock_commands.log').read_text(),
                          f"Installer failed before reaching requested fault: {result.stderr}")
        return result


    def test_af_cleanup_job_scratch_preserves_dir_when_requested_or_error(self):
        """Regression test: calling af_cleanup_job_scratch after declare -F af_cleanup_job_scratch
        with AF_PRESERVE_SCRATCH=1 (or non-zero $rc) preserves $AF_JOB_SCRATCH_DIR.
        """
        # Case 1: AF_PRESERVE_SCRATCH=1 after declare -F (which sets $? to 0)
        scratch_dir_1 = self.root / "tmp/scratch-preserve-flag"
        scratch_dir_1.mkdir(parents=True, exist_ok=True)
        (scratch_dir_1 / "data.txt").write_text("recovery-data")
        script_1 = f"""
source "{self.root}/opt/AetherFlow/packages/common.sh"
AF_JOB_SCRATCH_DIR="{scratch_dir_1}"
export AF_JOB_SCRATCH_DIR
export AF_PRESERVE_SCRATCH=1
declare -F af_cleanup_job_scratch >/dev/null 2>&1 && af_cleanup_job_scratch
"""
        res_1 = subprocess.run(["bash", "-c", script_1], capture_output=True, text=True)
        self.assertEqual(res_1.returncode, 0)
        self.assertTrue(scratch_dir_1.exists(), "AF_JOB_SCRATCH_DIR must be preserved when AF_PRESERVE_SCRATCH=1")
        self.assertTrue((scratch_dir_1 / "data.txt").exists())

        # Case 2: Explicit non-zero rc passed to af_cleanup_job_scratch with backup directory
        scratch_dir_2 = self.root / "tmp/scratch-preserve-rc"
        scratch_dir_2.mkdir(parents=True, exist_ok=True)
        (scratch_dir_2 / "backup").mkdir(parents=True, exist_ok=True)
        (scratch_dir_2 / "backup/data.txt").write_text("backup-data")
        script_2 = f"""
source "{self.root}/opt/AetherFlow/packages/common.sh"
AF_JOB_SCRATCH_DIR="{scratch_dir_2}"
export AF_JOB_SCRATCH_DIR
rc=2
declare -F af_cleanup_job_scratch >/dev/null 2>&1 && af_cleanup_job_scratch "$rc" || true
"""
        res_2 = subprocess.run(["bash", "-c", script_2], capture_output=True, text=True)
        self.assertTrue(scratch_dir_2.exists(), "AF_JOB_SCRATCH_DIR must be preserved on non-zero exit with backup")
        self.assertTrue((scratch_dir_2 / "backup/data.txt").exists())

        # Case 3: When exit code is 0 and AF_PRESERVE_SCRATCH is not 1, scratch dir is cleaned up
        scratch_dir_3 = self.root / "tmp/scratch-normal-cleanup"
        scratch_dir_3.mkdir(parents=True, exist_ok=True)
        (scratch_dir_3 / "data.txt").write_text("temp-data")
        script_3 = f"""
source "{self.root}/opt/AetherFlow/packages/common.sh"
AF_JOB_SCRATCH_DIR="{scratch_dir_3}"
export AF_JOB_SCRATCH_DIR
declare -F af_cleanup_job_scratch >/dev/null 2>&1 && af_cleanup_job_scratch 0
"""
        res_3 = subprocess.run(["bash", "-c", script_3], capture_output=True, text=True)
        self.assertEqual(res_3.returncode, 0)
        self.assertFalse(scratch_dir_3.exists(), "AF_JOB_SCRATCH_DIR should be removed on successful completion")


    def test_check_disk_space_fails_closed(self):
        """Verify check_disk_space fails closed on df errors, empty/non-numeric output,
        insufficient disk space, insufficient free inodes, and tmpfs staging."""
        common_script = self.root / "opt/AetherFlow/packages/common.sh"
        test_cases = [
            # 1. df fails completely (fails closed on df -PT)
            ("df() { return 1; }; check_disk_space /opt 512", False, "is on tmpfs filesystem or filesystem type is unknown"),
            # 2. df returns empty output (fails closed on df -PT)
            ("df() { echo ''; }; check_disk_space /opt 512", False, "is on tmpfs filesystem or filesystem type is unknown"),
            # 2b. df -Pk fails when df -PT succeeds
            (
                "df() { if [[ \"$*\" == *-PT* ]]; then printf 'Filesystem Type 1024-blocks Used Available Capacity Mounted on\\n/dev/sda1 ext4 10000000 1000 9999000 1%% /\\n'; else return 1; fi; }; check_disk_space /opt 512",
                False,
                "Unable to determine free disk space",
            ),
            # 2c. df -Pk returns empty output when df -PT succeeds
            (
                "df() { if [[ \"$*\" == *-PT* ]]; then printf 'Filesystem Type 1024-blocks Used Available Capacity Mounted on\\n/dev/sda1 ext4 10000000 1000 9999000 1%% /\\n'; else echo ''; fi; }; check_disk_space /opt 512",
                False,
                "Unable to determine free disk space",
            ),
            # 3. df returns non-numeric output
            (
                "df() { if [[ \"$*\" == *-Pk* ]]; then printf 'Filesystem 1024-blocks Used Available Capacity Mounted on\\n/dev/sda1 1000 500 N/A 50%% /\\n'; else command df \"$@\"; fi; }; check_disk_space /opt 512",
                False,
                "Unable to determine free disk space",
            ),
            # 4. df returns insufficient free disk space
            (
                "df() { if [[ \"$*\" == *-Pk* ]]; then printf 'Filesystem 1024-blocks Used Available Capacity Mounted on\\n/dev/sda1 1000 900 100 90%% /\\n'; else command df \"$@\"; fi; }; check_disk_space /opt 512",
                False,
                "Insufficient free disk space",
            ),
            # 5. df returns insufficient free inodes
            (
                "df() { if [[ \"$*\" == *-Pk* ]]; then printf 'Filesystem 1024-blocks Used Available Capacity Mounted on\\n/dev/sda1 10000000 1000 9999000 1%% /\\n'; elif [[ \"$*\" == *-Pi* ]]; then printf 'Filesystem Inodes IUsed IFree IUse%% Mounted on\\n/dev/sda1 10000 9990 10 99%% /\\n'; else command df \"$@\"; fi; }; check_disk_space /opt 512",
                False,
                "Insufficient or unknown free inodes",
            ),
            # 6. df returns empty/unknown inodes
            (
                "df() { if [[ \"$*\" == *-Pk* ]]; then printf 'Filesystem 1024-blocks Used Available Capacity Mounted on\\n/dev/sda1 10000000 1000 9999000 1%% /\\n'; elif [[ \"$*\" == *-Pi* ]]; then printf 'Filesystem Inodes IUsed IFree IUse%% Mounted on\\n/dev/sda1 10000 9990 - - /\\n'; else command df \"$@\"; fi; }; check_disk_space /opt 512",
                False,
                "Insufficient or unknown free inodes",
            ),
            # 7. tmpfs staging rejection when AF_REJECT_TMPFS_STAGING=1
            (
                "export AF_REJECT_TMPFS_STAGING=1; df() { if [[ \"$*\" == *-PT* ]]; then printf 'Filesystem Type 1024-blocks Used Available Capacity Mounted on\\ntmpfs tmpfs 10000000 1000 9999000 1%% /staging\\n'; else command df \"$@\"; fi; }; check_disk_space /staging 512",
                False,
                "is on tmpfs filesystem",
            ),
            # 7b. df -PT fails (exits 1) when AF_REJECT_TMPFS_STAGING=1 -> fails closed
            (
                "export AF_REJECT_TMPFS_STAGING=1; df() { if [[ \"$*\" == *-PT* ]]; then return 1; elif [[ \"$*\" == *-Pk* ]]; then printf 'Filesystem 1024-blocks Used Available Capacity Mounted on\\n/dev/sda1 10000000 1000 9999000 1%% /staging\\n'; elif [[ \"$*\" == *-Pi* ]]; then printf 'Filesystem Inodes IUsed IFree IUse%% Mounted on\\n/dev/sda1 100000 1000 99000 1%% /staging\\n'; else command df \"$@\"; fi; }; check_disk_space /staging 512",
                False,
                "is on tmpfs filesystem or filesystem type is unknown",
            ),
            # 7c. df -PT outputs nothing when AF_REJECT_TMPFS_STAGING=1 -> fails closed
            (
                "export AF_REJECT_TMPFS_STAGING=1; df() { if [[ \"$*\" == *-PT* ]]; then echo ''; elif [[ \"$*\" == *-Pk* ]]; then printf 'Filesystem 1024-blocks Used Available Capacity Mounted on\\n/dev/sda1 10000000 1000 9999000 1%% /staging\\n'; elif [[ \"$*\" == *-Pi* ]]; then printf 'Filesystem Inodes IUsed IFree IUse%% Mounted on\\n/dev/sda1 100000 1000 99000 1%% /staging\\n'; else command df \"$@\"; fi; }; check_disk_space /staging 512",
                False,
                "is on tmpfs filesystem or filesystem type is unknown",
            ),
            # 7d. df -PT fails on rebased /var/tmp with AF_REJECT_TMPFS_STAGING unset -> fails closed
            (
                f"df() {{ if [[ \"$*\" == *-PT* ]]; then return 1; elif [[ \"$*\" == *-Pk* ]]; then printf 'Filesystem 1024-blocks Used Available Capacity Mounted on\\n/dev/sda1 10000000 1000 9999000 1%% {self.root}/var/tmp\\n'; elif [[ \"$*\" == *-Pi* ]]; then printf 'Filesystem Inodes IUsed IFree IUse%% Mounted on\\n/dev/sda1 100000 1000 99000 1%% {self.root}/var/tmp\\n'; else command df \"$@\"; fi; }}; check_disk_space '{self.root}/var/tmp' 512",
                False,
                "is on tmpfs filesystem or filesystem type is unknown",
            ),
            # 7e. df -PT outputs nothing on rebased /var/tmp with AF_REJECT_TMPFS_STAGING unset -> fails closed
            (
                f"df() {{ if [[ \"$*\" == *-PT* ]]; then echo ''; elif [[ \"$*\" == *-Pk* ]]; then printf 'Filesystem 1024-blocks Used Available Capacity Mounted on\\n/dev/sda1 10000000 1000 9999000 1%% {self.root}/var/tmp\\n'; elif [[ \"$*\" == *-Pi* ]]; then printf 'Filesystem Inodes IUsed IFree IUse%% Mounted on\\n/dev/sda1 100000 1000 99000 1%% {self.root}/var/tmp\\n'; else command df \"$@\"; fi; }}; check_disk_space '{self.root}/var/tmp' 512",
                False,
                "is on tmpfs filesystem or filesystem type is unknown",
            ),
            # 7f. df -PT missing fs_type on rebased /var/tmp with AF_REJECT_TMPFS_STAGING unset -> fails closed
            (
                f"df() {{ if [[ \"$*\" == *-PT* ]]; then printf 'Filesystem Type 1024-blocks Used Available Capacity Mounted on\\n/dev/sda1\\n'; elif [[ \"$*\" == *-Pk* ]]; then printf 'Filesystem 1024-blocks Used Available Capacity Mounted on\\n/dev/sda1 10000000 1000 9999000 1%% {self.root}/var/tmp\\n'; elif [[ \"$*\" == *-Pi* ]]; then printf 'Filesystem Inodes IUsed IFree IUse%% Mounted on\\n/dev/sda1 100000 1000 99000 1%% {self.root}/var/tmp\\n'; else command df \"$@\"; fi; }}; check_disk_space '{self.root}/var/tmp' 512",
                False,
                "is on tmpfs filesystem or filesystem type is unknown",
            ),
            # 7g. tmpfs staging rejection on rebased /var/tmp with AF_REJECT_TMPFS_STAGING unset
            (
                f"df() {{ if [[ \"$*\" == *-PT* ]]; then printf 'Filesystem Type 1024-blocks Used Available Capacity Mounted on\\ntmpfs tmpfs 10000000 1000 9999000 1%% {self.root}/var/tmp\\n'; else command df \"$@\"; fi; }}; check_disk_space '{self.root}/var/tmp' 512",
                False,
                "is on tmpfs filesystem",
            ),
            # 7h. ramfs staging rejection on rebased /var/tmp with AF_REJECT_TMPFS_STAGING unset
            (
                f"df() {{ if [[ \"$*\" == *-PT* ]]; then printf 'Filesystem Type 1024-blocks Used Available Capacity Mounted on\\nramfs ramfs 10000000 1000 9999000 1%% {self.root}/var/tmp\\n'; else command df \"$@\"; fi; }}; check_disk_space '{self.root}/var/tmp' 512",
                False,
                "is on tmpfs filesystem",
            ),
            # 8. Success when disk space and inodes are ample
            (
                "df() { if [[ \"$*\" == *-Pk* ]]; then printf 'Filesystem 1024-blocks Used Available Capacity Mounted on\\n/dev/sda1 10000000 1000 9999000 1%% /\\n'; elif [[ \"$*\" == *-Pi* ]]; then printf 'Filesystem Inodes IUsed IFree IUse%% Mounted on\\n/dev/sda1 100000 1000 99000 1%% /\\n'; elif [[ \"$*\" == *-PT* ]]; then printf 'Filesystem Type 1024-blocks Used Available Capacity Mounted on\\n/dev/sda1 ext4 10000000 1000 9999000 1%% /\\n'; else command df \"$@\"; fi; }; check_disk_space /opt 512",
                True,
                "",
            ),
        ]

        for snippet, expect_success, expected_err in test_cases:
            with self.subTest(snippet=snippet[:40]):
                cmd = f"""
source "{common_script}"
{snippet}
"""
                res = subprocess.run(["bash", "-c", cmd], capture_output=True, text=True)
                if expect_success:
                    self.assertEqual(res.returncode, 0, f"Expected success but got rc={res.returncode}: {res.stderr}")
                else:
                    self.assertNotEqual(res.returncode, 0, f"Expected failure but got rc=0 for: {snippet}")
                    if expected_err:
                        self.assertIn(expected_err, res.stderr)


    def prepare_rclone_fixture(self):
        # Exercise directory permissions with the real install command on rebased paths.
        (self.root / "mock-bin/install").unlink()
        with zipfile.ZipFile(self.root / "rclone.zip", "w") as archive:
            archive.writestr("rclone-linux/rclone", """#!/bin/sh
case "$1" in
    version) echo "rclone v1.75.2" ;;
    rcd)
        if [ "${RCLONE_FIXTURE_GUI_ONLY:-0}" = 1 ]; then
            echo "--rc-enable-metrics"
        else
            echo "--rc-web-gui --rc-enable-metrics --rc-web-gui-no-open-browser"
        fi
        ;;
    gui) echo "--addr --api-addr --rc-enable-metrics --no-open-browser" ;;
esac
""")
        common = self.root / "opt/AetherFlow/packages/common.sh"
        with common.open("a") as script:
            script.write(self.rebase(common_functions(
                "quiesce_services_for_rollback", "purge_systemd_unit", "purge_app_archive_backups",
                "af_extract_zip_archive",
            )))
            script.write(r"""
download_file() { cp "$TEST_ROOT/rclone.zip" "$2"; }
mountpoint() { return 1; }
purge_system_user() { :; }
curl() {
    if [[ "$*" == *"-K -"* ]]; then
        local auth
        read -r auth
        [[ -z "${EXPECTED_RCLONE_AUTH:-}" || "$auth" == "$EXPECTED_RCLONE_AUTH" ]] || return 1
        printf 200
    elif [[ "${RCLONE_FIXTURE_GUI_ONLY:-0}" == 1 && "$*" == *"http://127.0.0.1:${AF_APP_PORT}/"* ]]; then
        printf 200
    elif [[ "${RCLONE_READINESS_FAIL:-}" == 1 ]]; then
        printf 200
    else
        printf 401
    fi
}
""")
        distro = self.root / "usr/bin/rclone"
        distro.write_text("distro-rclone")
        operator = self.root / "usr/local/bin/rclone"
        operator.write_text("operator-rclone")
        return distro, operator


    def test_af_prepare_job_scratch_allow_tmpfs_still_rejects_unknown_fs_type(self):
        """Verify af_prepare_job_scratch with AF_ALLOW_TMPFS_SCRATCH=1 still rejects UNKNOWN (0xdeadbeef) while permitting tmpfs."""
        common_script = self.root / "opt/AetherFlow/packages/common.sh"
        test_dir = self.root / "tmp/scratch-allow-tmpfs-test"
        test_dir.mkdir(parents=True, exist_ok=True)

        # 1. AF_ALLOW_TMPFS_SCRATCH=1 still rejects UNKNOWN (0xdeadbeef)
        cmd_unknown = f"""
source "{common_script}"
export AF_JOB_SCRATCH_ROOT="{test_dir}"
export AF_ALLOW_TMPFS_SCRATCH=1
stat() {{
    if [[ "$*" == *"-f"* && "$*" == *"%T"* ]]; then
        printf 'UNKNOWN (0xdeadbeef)\\n'
        return 0
    fi
    command stat "$@"
}}
af_prepare_job_scratch "testapp" 512 1024
"""
        res_unknown = subprocess.run(["bash", "-c", cmd_unknown], capture_output=True, text=True)
        self.assertNotEqual(res_unknown.returncode, 0, f"Expected non-zero exit for unknown fs with AF_ALLOW_TMPFS_SCRATCH=1, stdout: {res_unknown.stdout}")
        self.assertTrue(
            "unknown" in res_unknown.stderr.lower() or "not allowed" in res_unknown.stderr.lower(),
            f"Expected error message indicating unknown/unsupported fs type, got: {res_unknown.stderr}"
        )

        # 2. AF_ALLOW_TMPFS_SCRATCH=1 permits tmpfs
        cmd_tmpfs = f"""
source "{common_script}"
export AF_JOB_SCRATCH_ROOT="{test_dir}"
export AF_ALLOW_TMPFS_SCRATCH=1
stat() {{
    if [[ "$*" == *"-f"* && "$*" == *"%T"* ]]; then
        printf 'tmpfs\\n'
        return 0
    fi
    command stat "$@"
}}
check_disk_space() {{ return 0; }}
df() {{
    if [[ "$*" == *"-Pm"* ]]; then
        printf 'Filesystem 1048576 1024 1047552 1%% /tmp\\nFilesystem 1048576 1024 1047552 1%% /tmp\\n'
        return 0
    elif [[ "$*" == *"-Pi"* ]]; then
        printf 'Filesystem 1000000 100 999900 1%% /tmp\\nFilesystem 1000000 100 999900 1%% /tmp\\n'
        return 0
    fi
    command df "$@"
}}
af_prepare_job_scratch "testapp" 512 1024
echo "SCRATCH_DIR=$AF_JOB_SCRATCH_DIR"
"""
        res_tmpfs = subprocess.run(["bash", "-c", cmd_tmpfs], capture_output=True, text=True)
        self.assertEqual(res_tmpfs.returncode, 0, f"Expected tmpfs to be permitted when AF_ALLOW_TMPFS_SCRATCH=1, got: {res_tmpfs.stderr}")
        self.assertIn("SCRATCH_DIR=", res_tmpfs.stdout)


    def test_quiesce_services_for_rollback_status_query_failures_and_transitional_states(self):
        """Verify quiesce_services_for_rollback in packages/common.sh fails closed:
        1. When systemctl is-active fails with exit status 1 (failed status query / broken bus).
        2. When systemctl is-active returns exit 3 but outputs 'deactivating'.
        3. When systemctl show returns ActiveState=deactivating (transitional state).
        4. When systemctl show returns ActiveState=active (unit still running).
        5. Successfully quiesces when unit is verified inactive (ActiveState=inactive, MainPID=0).
        """
        common_script = self.root / "opt/AetherFlow/packages/common.sh"
        test_dir = self.root / "tmp/quiesce-test"
        test_dir.mkdir(parents=True, exist_ok=True)
        logfile = test_dir / "quiesce.log"

        def run_quiesce(mock_systemctl_body):
            script = f"""
source "{common_script}"
set +e
export LOGFILE="{logfile}"
export AF_ROLLBACK_BACKUP="{test_dir}/backup"

print_error() {{
    printf 'ERROR:%s\\n' "$*" >&2
}}

systemctl() {{
{mock_systemctl_body}
}}

quiesce_services_for_rollback test-service
"""
            return subprocess.run(["bash", "-c", script], capture_output=True, text=True)

        # 1. systemctl is-active fails with exit status 1 (failed status query) -> fails closed
        res_query_fail = run_quiesce("""
    sub="$1"
    shift
    if [ "$sub" = "stop" ]; then
        return 0
    elif [ "$sub" = "is-active" ]; then
        if [[ "$*" == *"--quiet"* ]]; then
            return 1
        fi
        echo "Failed to connect to bus: Connection refused" >&2
        return 1
    elif [ "$sub" = "show" ]; then
        return 1
    fi
    return 0
""")
        self.assertNotEqual(res_query_fail.returncode, 0, "quiesce_services_for_rollback must fail when is-active exits 1")
        self.assertIn("failed to stop test-service", res_query_fail.stderr)

        # 2. systemctl is-active returns exit 3 but outputs 'deactivating' -> fails closed
        res_deact_output = run_quiesce("""
    sub="$1"
    shift
    if [ "$sub" = "stop" ]; then
        return 0
    elif [ "$sub" = "is-active" ]; then
        if [[ "$*" == *"--quiet"* ]]; then
            return 1
        fi
        echo "deactivating"
        return 3
    elif [ "$sub" = "show" ]; then
        echo "LoadState=loaded"
        echo "ActiveState=deactivating"
        echo "MainPID=123"
        echo "UnitFileState=enabled"
        return 0
    fi
    return 0
""")
        self.assertNotEqual(res_deact_output.returncode, 0, "quiesce_services_for_rollback must fail when unit is deactivating")
        self.assertIn("failed to stop test-service", res_deact_output.stderr)

        # 3. systemctl show returns ActiveState=deactivating -> fails closed
        res_show_deact = run_quiesce("""
    sub="$1"
    shift
    if [ "$sub" = "stop" ]; then
        return 0
    elif [ "$sub" = "is-active" ]; then
        if [[ "$*" == *"--quiet"* ]]; then
            return 1
        fi
        echo "inactive"
        return 3
    elif [ "$sub" = "show" ]; then
        echo "LoadState=loaded"
        echo "ActiveState=deactivating"
        echo "MainPID=0"
        echo "UnitFileState=enabled"
        return 0
    fi
    return 0
""")
        self.assertNotEqual(res_show_deact.returncode, 0, "quiesce_services_for_rollback must fail when show reports deactivating")
        self.assertIn("failed to stop test-service", res_show_deact.stderr)

        # 4. systemctl show returns ActiveState=active -> fails closed
        res_show_active = run_quiesce("""
    sub="$1"
    shift
    if [ "$sub" = "stop" ]; then
        return 0
    elif [ "$sub" = "is-active" ]; then
        if [[ "$*" == *"--quiet"* ]]; then
            return 1
        fi
        echo "inactive"
        return 3
    elif [ "$sub" = "show" ]; then
        echo "LoadState=loaded"
        echo "ActiveState=active"
        echo "MainPID=456"
        echo "UnitFileState=enabled"
        return 0
    fi
    return 0
""")
        self.assertNotEqual(res_show_active.returncode, 0, "quiesce_services_for_rollback must fail when show reports active")
        self.assertIn("failed to stop test-service", res_show_active.stderr)

        # 5. Verified inactive state -> succeeds (returns 0)
        res_succ = run_quiesce("""
    sub="$1"
    shift
    if [ "$sub" = "stop" ]; then
        return 0
    elif [ "$sub" = "is-active" ]; then
        if [[ "$*" == *"--quiet"* ]]; then
            return 1
        fi
        echo "inactive"
        return 3
    elif [ "$sub" = "show" ]; then
        echo "LoadState=loaded"
        echo "ActiveState=inactive"
        echo "MainPID=0"
        echo "UnitFileState=enabled"
        return 0
    fi
    return 0
""")
        self.assertEqual(res_succ.returncode, 0, f"Expected quiesce_services_for_rollback to succeed, got: {res_succ.stderr}")

        # 6. stop exit 0 + is-active exit 3 with empty output + failed show -> fails closed (Finding 2)
        res_empty_active = run_quiesce("""
    sub="$1"
    shift
    if [ "$sub" = "stop" ]; then
        return 0
    elif [ "$sub" = "is-active" ]; then
        if [[ "$*" == *"--quiet"* ]]; then
            return 1
        fi
        return 3
    elif [ "$sub" = "show" ]; then
        return 1
    fi
    return 0
""")
        self.assertNotEqual(res_empty_active.returncode, 0, "quiesce_services_for_rollback must fail when is-active has empty output and show fails")
        self.assertIn("failed to stop test-service", res_empty_active.stderr)


    def test_commit_app_versions_target_version_mismatch_fails_closed(self):
        """Verify commit_app_versions rejects staged version mismatch against AF_TARGET_VERSION
        and returns non-zero before writing version files."""
        common_script = self.root / "opt/AetherFlow/packages/common.sh"
        test_dir = self.root / "tmp/commit-ver-test"
        test_dir.mkdir(parents=True, exist_ok=True)
        ver_file = test_dir / ".af-version"

        script = f"""
source "{common_script}"
set -e
export AF_TARGET_VERSION="5.16.3.9541"
queue_app_version "{ver_file}" "9.99.9.9999"
commit_app_versions
"""
        res = subprocess.run(["bash", "-c", script], capture_output=True, text=True)
        self.assertNotEqual(res.returncode, 0, "commit_app_versions must fail when queued version does not match target")
        self.assertIn("does not match requested target version", res.stderr)
        self.assertFalse(ver_file.exists(), ".af-version must not be written on mismatch")


    def test_af_write_failure_receipt_escapes_quotes_backslashes_tabs_newlines_in_all_fields(self):
        """Verify af_write_failure_receipt escapes quotes, backslashes, tabs, and newlines
        in stage (AF_CURRENT_STAGE), category, and summary to produce valid JSON parsed by json.loads."""
        common_script = self.root / "opt/AetherFlow/packages/common.sh"
        test_dir = self.root / "tmp/receipt-escaping-test"
        test_dir.mkdir(parents=True, exist_ok=True)
        script = f"""
source "{common_script}"
export AF_CURRENT_STAGE=$'stage"name\\\\with\\\\backslashes\\\\tand\\\\nnewline'
af_write_failure_receipt 1 $'stage"name\\\\with\\\\backslashes\\\\tand\\\\nnewline' $'cat"egory\\\\with\\\\backslashes\\\\tand\\\\nnewline' $'sum"mary\\\\with\\\\backslashes\\\\tand\\\\nnewline'
"""
        res = subprocess.run(["bash", "-c", script], capture_output=True, text=True)
        self.assertIn("AF_DIAG_FAILURE=", res.stderr)
        diag_lines = [l for l in res.stderr.splitlines() if "AF_DIAG_FAILURE=" in l]
        self.assertTrue(len(diag_lines) > 0, "AF_DIAG_FAILURE line not found in stderr")
        json_str = diag_lines[0].split("AF_DIAG_FAILURE=", 1)[1]
        data = json.loads(json_str)
        self.assertEqual(data["exit_code"], 1)
        self.assertIn(r'\"', json_str)
        self.assertIn('"', data["stage"])
        self.assertIn('"', data["category"])
        self.assertIn('"', data["summary"])
        self.assertNotIn('\n', data["stage"])
        self.assertNotIn('\t', data["stage"])
        self.assertNotIn('\n', data["category"])
        self.assertNotIn('\t', data["category"])
        self.assertNotIn('\n', data["summary"])
        self.assertNotIn('\t', data["summary"])
        self.assertIn("with", data["stage"])
        self.assertIn("backslashes", data["stage"])

    def test_af_write_failure_receipt_multibyte_utf8_boundary_truncation_and_scalar_redaction(self):
        """Verify af_write_failure_receipt safely truncates multibyte UTF-8 characters at byte boundaries
        without emitting invalid UTF-8 bytes and redacts sensitive credentials."""
        common_script = self.root / "opt/AetherFlow/packages/common.sh"
        test_dir = self.root / "tmp/receipt-utf8-test"
        test_dir.mkdir(parents=True, exist_ok=True)

        # 1. Truncate at boundary: "a" * 299 + "é" drops incomplete "é" to keep 299 "a" bytes
        #    stage "s" * 119 + "é" drops "é" to 119 "s" bytes, cat "c" * 119 + "é" drops "é" to 119 "c" bytes
        s_119 = "s" * 119 + "é"
        c_119 = "c" * 119 + "é"
        a_299 = "a" * 299 + "é"
        script1 = f"""
source "{common_script}"
af_write_failure_receipt 1 "{s_119}" "{c_119}" "{a_299}"
"""
        res1 = subprocess.run(["bash", "-c", script1], capture_output=True, text=False)
        self.assertEqual(res1.returncode, 0)
        stderr1 = res1.stderr.decode("utf-8")
        diag_lines1 = [l for l in stderr1.splitlines() if "AF_DIAG_FAILURE=" in l]
        self.assertTrue(len(diag_lines1) > 0, "AF_DIAG_FAILURE line not found in stderr")
        data1 = json.loads(diag_lines1[0].split("AF_DIAG_FAILURE=", 1)[1])
        self.assertEqual(data1["stage"], "s" * 119)
        self.assertEqual(len(data1["stage"].encode("utf-8")), 119)
        self.assertEqual(data1["category"], "c" * 119)
        self.assertEqual(len(data1["category"].encode("utf-8")), 119)
        self.assertEqual(data1["summary"], "a" * 299)
        self.assertEqual(len(data1["summary"].encode("utf-8")), 299)

        # 2. Boundary where multibyte fits within byte budget:
        #    "a" * 298 + "é" + "z" keeps "é" and truncates "z" -> 300 bytes
        #    "s" * 118 + "é" + "z" keeps "é" and truncates "z" -> 120 bytes
        #    "c" * 118 + "é" + "z" keeps "é" and truncates "z" -> 120 bytes
        s_118 = "s" * 118 + "é" + "z"
        c_118 = "c" * 118 + "é" + "z"
        a_298 = "a" * 298 + "é" + "z"
        script2 = f"""
source "{common_script}"
af_write_failure_receipt 1 "{s_118}" "{c_118}" "{a_298}"
"""
        res2 = subprocess.run(["bash", "-c", script2], capture_output=True, text=False)
        self.assertEqual(res2.returncode, 0)
        stderr2 = res2.stderr.decode("utf-8")
        diag_lines2 = [l for l in stderr2.splitlines() if "AF_DIAG_FAILURE=" in l]
        self.assertTrue(len(diag_lines2) > 0, "AF_DIAG_FAILURE line not found in stderr")
        data2 = json.loads(diag_lines2[0].split("AF_DIAG_FAILURE=", 1)[1])
        self.assertEqual(data2["stage"], "s" * 118 + "é")
        self.assertEqual(len(data2["stage"].encode("utf-8")), 120)
        self.assertEqual(data2["category"], "c" * 118 + "é")
        self.assertEqual(len(data2["category"].encode("utf-8")), 120)
        self.assertEqual(data2["summary"], "a" * 298 + "é")
        self.assertEqual(len(data2["summary"].encode("utf-8")), 300)

        # 3. Scalar credential redactions
        for canary in (
            "Cookie: session=CANARY_COOKIE",
            "session=CANARY_SESSION",
            '{"webhook_url":"https://example.test/CANARY_HOOK"}',
            "pass=CANARY_PASSWORD",
        ):
            script_canary = f"""
source "{common_script}"
af_write_failure_receipt 1 "install_stage" "installer" 'Failure with {canary}'
"""
            res_c = subprocess.run(["bash", "-c", script_canary], capture_output=True, text=False)
            self.assertEqual(res_c.returncode, 0)
            stderr_c = res_c.stderr.decode("utf-8")
            self.assertNotIn("CANARY_", stderr_c, f"Canary leaked in stderr: {stderr_c}")
            diag_lines_c = [l for l in stderr_c.splitlines() if "AF_DIAG_FAILURE=" in l]
            self.assertTrue(len(diag_lines_c) > 0, "AF_DIAG_FAILURE line not found in stderr")
            data_c = json.loads(diag_lines_c[0].split("AF_DIAG_FAILURE=", 1)[1])
            self.assertNotIn("CANARY_", data_c["summary"])


    def test_wave24_failure_receipt_masks_secrets_in_python_and_fallback(self):
        """Mask secrets in both python3 and no-Python fallback receipt paths.

        Covers the structured diagnostic matrix (key=value, --flag forms, headers,
        nested JSON containers, escaped --user) in each mode, including the
        boundary tokens bypass/passed/monkey and JSON-parseable AF_DIAG_FAILURE lines.
        """
        import base64

        common_script = self.root / "opt/AetherFlow/packages/common.sh"
        boundary = "bypass=visible passed=true monkey=1"
        cases = []
        for key in ("password", "api_key", "client_secret", "session", "webhook", "rclone_rc_pass"):
            cases.append(f"{key}=CANARY")
            cases.append(f'{key}="CANARY words"')
            cases.append(f"{key}='CANARY words'")
            cases.append(key + r'=\"CANARY words\"')
        for flag in ("password", "token", "api-key", "cookie", "session", "webhook"):
            for separator in ("=", " "):
                cases.append(f"--{flag}{separator}CANARY")
                cases.append(f'--{flag}{separator}"CANARY words"')
                cases.append(f"--{flag}{separator}'CANARY words'")
                cases.append(f"--{flag}{separator}" + r'\"CANARY words\"')
        for header in ("Cookie", "Set-Cookie", "Authorization", "Proxy-Authorization", "X-Api-Key", "X-Auth-Token"):
            cases.append('curl -H "' + header + r': secret=\"CANARY\""')
        cases.append(
            r'curl -H "Cookie: a=\"CANARY\"" -H "Set-Cookie: b=\"CANARY\"" '
            r'-H "Authorization: Bearer CANARY" -H "Proxy-Authorization: Basic CANARY" '
            r'-H "X-Api-Key: CANARY" -H "X-Auth-Token: CANARY"'
        )
        cases.append(
            r'{"command":"curl -H \"Cookie: sid=\\\"CANARY\\\"\" -H \"Authorization: Bearer CANARY\" -H \"X-Api-Key: CANARY\""}'
        )
        cases.append('{"password":{"nested":"CANARY"}}')
        cases.append('{"credentials":["CANARY"]}')
        cases.append(r'--user=\"user:CANARY words\"')
        for key in ("credentials", "credential", "bearer", "jwt_secret", "jwt-secret", "master_pass", "masterpass", "rclone_pass"):
            cases.append(key + r'=\"CANARY words\"')

        self.assertGreaterEqual(len(cases), 71)
        for case in cases:
            payload = f"{boundary} {case}"
            self.assertLessEqual(len(payload.encode()), 250, payload)
            self.assertIn("CANARY", payload)

        script = r"""
source "$COMMON"
if [[ "${MODE}" == fallback ]]; then
  command() {
    if [[ "${1:-}" == -v && "${2:-}" == python3 ]]; then
      return 1
    fi
    builtin command "$@"
  }
  python3() {
    printf 'PYTHON_INVOKED\n' >&2
    return 99
  }
fi
while IFS= read -r encoded || [[ -n "${encoded:-}" ]]; do
  [[ -n "${encoded:-}" ]] || continue
  summary=$(printf '%s' "$encoded" | base64 -d)
  af_write_failure_receipt 1 "$summary" "$summary" "$summary"
done
"""
        encoded_cases = "\n".join(base64.b64encode(f"{boundary} {case}".encode()).decode() for case in cases) + "\n"
        executed = 0
        for mode in ("python", "fallback"):
            result = subprocess.run(
                ["bash", "-c", script],
                input=encoded_cases,
                capture_output=True,
                text=True,
                env={**os.environ, "COMMON": str(common_script), "MODE": mode, "LOGFILE": str(self.root / "receipt.log")},
            )
            self.assertEqual(result.returncode, 0, f"{mode} stderr:\n{result.stderr}")
            self.assertNotIn("PYTHON_INVOKED", result.stderr)
            diag_lines = [line for line in result.stderr.splitlines() if "AF_DIAG_FAILURE=" in line]
            self.assertEqual(len(diag_lines), len(cases), f"{mode} emitted {len(diag_lines)} receipts for {len(cases)} cases")
            for case, line in zip(cases, diag_lines):
                executed += 1
                data = json.loads(line.split("AF_DIAG_FAILURE=", 1)[1])
                blob = json.dumps(data)
                self.assertNotIn("CANARY", blob, f"{mode} leaked secret for {case!r}: {blob}")
                self.assertNotIn("CANARY", line)
                self.assertIn("[REDACTED]", data["summary"], f"{mode} did not redact {case!r}: {data['summary']}")
                for field in ("stage", "category", "summary"):
                    self.assertIn(boundary, data[field], f"{mode} dropped boundary in {field} for {case!r}: {data[field]!r}")
                    self.assertNotIn("bypass=[REDACTED]", data[field])
                    self.assertNotIn("passed=[REDACTED]", data[field])
                    self.assertNotIn("monkey=[REDACTED]", data[field])
                self.assertEqual(data["exit_code"], 1)
        self.assertEqual(executed, len(cases) * 2)
        self.assertGreaterEqual(executed, 142)


    def test_failure_receipt_without_python_or_awk_fails_closed(self):
        common_script = self.root / "opt/AetherFlow/packages/common.sh"
        script = r"""
source "$COMMON"
command() {
  if [[ "${1:-}" == -v && ( "${2:-}" == python3 || "${2:-}" == awk ) ]]; then
    return 1
  fi
  builtin command "$@"
}
python3() { return 99; }
awk() { return 99; }
while IFS= read -r summary || [[ -n "$summary" ]]; do
  af_write_failure_receipt 1 "$summary" "$summary" "$summary"
done
"""
        sentinel = "W24_REVIEW_SENTINEL"
        cases = [
            "",
            "ordinary diagnostic without credentials",
            "password=prefix\\ " + sentinel,
            'curl --password prefix"' + sentinel + '" --verbose',
            '{"pass\\u0077ord":"' + sentinel + '"}',
            '{"credentials":' + '[' * 12 + '"' + sentinel + '"' + ']' * 12 + '}',
            'curl -H \\"Cookie: sid=\\"' + sentinel + '\\"\\"',
            "password=[REDACTED]" + sentinel,
        ]
        result = subprocess.run(
            ["bash", "-c", script],
            input="\n".join(cases) + "\n",
            capture_output=True,
            text=True,
            env={**os.environ, "COMMON": str(common_script)},
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        receipts = [line for line in result.stderr.splitlines() if "AF_DIAG_FAILURE=" in line]
        self.assertEqual(len(receipts), len(cases))
        for receipt in receipts:
            self.assertEqual(json.loads(receipt.split("AF_DIAG_FAILURE=", 1)[1]), {
                "stage": "[REDACTED]",
                "exit_code": 1,
                "category": "[REDACTED]",
                "summary": "[REDACTED]",
            })


if __name__ == "__main__":
    unittest.main()
