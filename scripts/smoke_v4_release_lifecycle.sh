#!/bin/bash
###############################################################################
# AetherFlow v4 Release Lifecycle Smoke Harness (Non-Destructive & Isolated)
#
# Deterministically validates in an isolated temporary root (${TMPDIR:-/var/tmp}):
#   1. The installer's own OS check accepts Debian 13+ (including testing, which
#      has no VERSION_ID), Ubuntu 24.04+, and Kali rolling, and rejects older
#      releases and other distributions.
#   2. Fresh installer (`setup/modules/modern_stack.sh`) prebuilt v4 Rust release
#      pull with SHA-256 verification, external WASM assets, and native API, CLI,
#      and LibreSpeed companion binaries.
#   3. Fail-closed verification: corrupted SHA-256 or missing prebuilt release
#      is rejected with NO implicit source-build or legacy v3 downgrade when
#      `--from-source` / `AETHERFLOW_BUILD_FROM_SOURCE` is not set.
#   4. Atomic upgrade from v4.0.0 -> v4.0.1 via `deploy/release-manager.sh`,
#      verifying WAL-safe SQLite online backup (`data-snapshot/aetherflow.sqlite.bak`),
#      `MANIFEST.sha256`, and `/health/ready` verification.
#   5. Fault-injected broken upgrade (`v4.0.2-broken` that corrupts SQLite and
#      fails `/health/ready`), verifying Stage 4 automatic symlink rollback to
#      `v4.0.1` and automatic SQLite database restoration from the pre-swap
#      verified snapshot.
#   6. Manual `rollback` command verification (`v4.0.1` -> `v4.0.0`).
###############################################################################
set -euo pipefail

# Scrub inherited host AetherFlow overrides so smoke phases stay fully hermetic.
unset \
    AETHERFLOW_RELEASE_ROOT \
    AETHERFLOW_RELEASE_CONF \
    AF_DB_PATH \
    DB_PATH \
    AETHERFLOW_DB_PATH \
    AETHERFLOW_MAINTENANCE_LOCK_PATH \
    AETHERFLOW_SELF_UPDATE_STATUS_FILE \
    AETHERFLOW_SELF_UPDATE_JOB_UNIT \
    AETHERFLOW_BUILD_FROM_SOURCE \
    BUILD_FROM_SOURCE \
    build_from_source \
    AETHERFLOW_RELEASE_CHANNEL \
    RELEASE_CHANNEL \
    release_channel \
    TRANSCODE_SHIM_PATH \
    TRANSCODE_DISPATCHER_RUNTIME_DIR \
    TRANSCODE_WORKER_SOCK \
    AF_TRANSCODE_WORKER_SOCK \
    TRANSCODE_WORKER_SOCK_WAIT_SECS \
    SYS_BIN_DIR \
    LEGACY_BIN_ROOT

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
TMP_BASE="${TMPDIR:-/var/tmp}"
if [[ ! -d "${TMP_BASE}" || ! -w "${TMP_BASE}" ]]; then
    TMP_BASE="/tmp"
fi

WORK_DIR="$(mktemp -d "${TMP_BASE}/aetherflow-v4-lifecycle-smoke.XXXXXX")"
chmod 0755 "${WORK_DIR}"

cleanup() {
    local rc=$?
    if [[ "${rc}" -ne 0 || "${KEEP_SMOKE_ARTIFACTS:-0}" == "1" ]]; then
        echo "[SMOKE-INFO] Preserving smoke work directory and logs at: ${WORK_DIR}" >&2
    else
        chmod -R u+w "${WORK_DIR}" 2>/dev/null || true
        rm -rf "${WORK_DIR}"
    fi
    exit "${rc}"
}
trap cleanup EXIT INT TERM

fail() {
    echo "[SMOKE-FAIL] $*" >&2
    exit 1
}

pass() {
    echo "[SMOKE-PASS] $*"
}

check_speedtest_companion() {
    local current="$1" version="$2"
    [[ -x "${current}/bin/speedtest-backend" ]] || fail "Missing executable LibreSpeed companion for ${version}"
    [[ ! -e "${current}/speedtest-backend" ]] || fail "Unexpected duplicate root speedtest-backend for ${version}"
    grep -qF "speedtest-backend ${version}" "${current}/bin/speedtest-backend" || fail "Wrong LibreSpeed companion version in current (expected ${version})"
}

check_transcode_companion() {
    local current="$1" version="$2" require_exec="${3:-1}"
    [[ -f "${current}/bin/af-transcode" ]] || fail "Missing transcode companion for ${version}"
    if [[ "${require_exec}" == "1" ]]; then
        [[ -x "${current}/bin/af-transcode" ]] || fail "Missing executable transcode companion for ${version}"
    fi
    [[ ! -e "${current}/af-transcode" ]] || fail "Unexpected duplicate root af-transcode for ${version}"
    grep -qF "af-transcode ${version}" "${current}/bin/af-transcode" || fail "Wrong transcode companion version in current (expected ${version})"
}

check_managed_plugin_bundle() {
    local current="$1"
    [[ -s "${current}/plugins/telemetry-inspector/plugin.manifest.json" ]] || fail "Missing plugins/telemetry-inspector/plugin.manifest.json in ${current}"
    [[ -x "${current}/plugins/telemetry-inspector/backend/hooks/start.sh" ]] || fail "Missing executable plugins/telemetry-inspector/backend/hooks/start.sh in ${current}"
    [[ -s "${current}/plugins/telemetry-inspector/backend/runtime.py" ]] || fail "Missing plugins/telemetry-inspector/backend/runtime.py in ${current}"
    [[ -s "${current}/plugins/telemetry-inspector/frontend/dist/index.html" ]] || fail "Missing plugins/telemetry-inspector/frontend/dist/index.html in ${current}"
    [[ ! -e "${current}/plugins/sdk-template-rust" ]] || fail "Unexpected developer SDK template in ${current}/plugins"
}

build_release_tarball() {
    local out_dir="$1"
    local version_tag="$2"
    local health_status="${3:-ready}"
    local corrupt_db_on_start="${4:-0}"

    local stage="${WORK_DIR}/stage-${version_tag}"
    rm -rf "${stage}" "${out_dir}"
    mkdir -p "${stage}/deploy/systemd" "${stage}/packages" "${stage}/config" "${stage}/bin" "${stage}/web/dist" "${out_dir}"
    printf '<!doctype html><title>AetherFlow %s</title>\n' "${version_tag}" > "${stage}/web/dist/index.html"
    printf '\000asm\001\000\000\000' > "${stage}/web/dist/app-01234567.wasm"

    cp -f "${ROOT_DIR}/deploy/release-manager.sh" "${stage}/deploy/release-manager.sh"
    cp -f "${ROOT_DIR}/deploy/verify-provenance.py" "${stage}/deploy/verify-provenance.py"
    cp -f "${ROOT_DIR}/deploy/release-manager.conf" "${stage}/deploy/release-manager.conf"
    cp -f "${ROOT_DIR}/deploy/systemd/aetherflow-api.service" "${stage}/deploy/systemd/aetherflow-api.service"
    cp -f "${ROOT_DIR}/deploy/systemd/aetherflow-runner.service" "${stage}/deploy/systemd/aetherflow-runner.service"
    if [[ -d "${ROOT_DIR}/config" ]]; then
        cp -R "${ROOT_DIR}/config/." "${stage}/config/"
    fi
    if [[ -d "${ROOT_DIR}/plugins/telemetry-inspector" ]]; then
        mkdir -p "${stage}/plugins/telemetry-inspector"
        cp -R "${ROOT_DIR}/plugins/telemetry-inspector/." "${stage}/plugins/telemetry-inspector/"
    fi

    cat > "${stage}/aetherflow-api" <<EOF
#!/bin/bash
if [[ "\${1:-}" == "runner" || "\${1:-}" == "--runner" ]]; then
    echo "runner-${version_tag}"
    exit 0
fi
if [[ "\${1:-}" == "--version" ]]; then
    echo "aetherflow-api ${version_tag}"
    exit 0
fi
echo "${health_status}" > "\${SMOKE_STATE_DIR}/active_health_status"
echo "${version_tag}" > "\${SMOKE_STATE_DIR}/active_version"
if [[ "${corrupt_db_on_start}" == "1" && -n "\${SMOKE_DB_PATH:-}" && -f "\${SMOKE_DB_PATH}" ]]; then
    printf 'corrupted-sqlite-header' > "\${SMOKE_DB_PATH}"
fi
exit 0
EOF

    cat > "${stage}/bin/af" <<EOF
#!/bin/bash
echo "af-cli ${version_tag} args:\$*"
EOF
    cat > "${stage}/bin/speedtest-backend" <<EOF
#!/bin/bash
echo "speedtest-backend ${version_tag}"
EOF
    cat > "${stage}/bin/af-transcode" <<EOF
#!/bin/bash
echo "af-transcode ${version_tag}"
EOF
    printf '%s\n' "${version_tag}" > "${stage}/.version"

    chmod 0755 "${stage}/aetherflow-api" "${stage}/bin/af" "${stage}/bin/speedtest-backend" "${stage}/bin/af-transcode" "${stage}/deploy/release-manager.sh" "${stage}/deploy/verify-provenance.py" "${stage}/plugins/telemetry-inspector/backend/hooks/start.sh"
    find "${stage}" -type d -exec chmod 0755 {} +

    local archive="${out_dir}/aetherflow-linux-amd64.tar.gz"
    tar --owner=0 --group=0 --numeric-owner -C "${stage}" -czf "${archive}" .
    (cd "${out_dir}" && sha256sum aetherflow-linux-amd64.tar.gz > SHA256SUMS)
}

# ==============================================================================
# PHASE 1: Supported OS Matrix Preflight Verification
# ==============================================================================
echo "=== Phase 1: Supported OS Matrix Preflight ==="
OS_TEST_DIR="${WORK_DIR}/os-matrix"
mkdir -p "${OS_TEST_DIR}"

# Run the check from the installer itself so this matrix cannot drift from it.
OS_GATE="${OS_TEST_DIR}/os-gate.sh"
{
    sed -n '/^version_ge() {$/,/^}$/p; /^bootstrap_check_supported_os() {$/,/^}$/p' "${ROOT_DIR}/setup/AetherFlow-Setup"
    printf 'bootstrap_check_supported_os\n'
} > "${OS_GATE}"

check_os_profile() {
    local label="$1"
    local expect_ok="$2"
    local os_release_content="$3"
    local os_file="${OS_TEST_DIR}/os-release-${label}"
    printf '%s\n' "${os_release_content}" > "${os_file}"

    local rc=0 output=""
    output="$(env -i PATH="${PATH}" AF_OS_RELEASE_FILE="${os_file}" bash "${OS_GATE}" 2>&1)" || rc=$?

    if [[ "${expect_ok}" == "1" && "${rc}" -ne 0 ]]; then
        fail "OS profile ${label} was unexpectedly rejected (${output})"
    elif [[ "${expect_ok}" == "0" && ( "${rc}" -ne 1 || "${output}" != Unsupported* ) ]]; then
        fail "Unsupported OS profile ${label} was not rejected by the OS check (exit ${rc}: ${output})"
    fi
}

check_os_profile "debian-13"      1 $'ID=debian\nVERSION_ID="13"\nVERSION_CODENAME=trixie'
check_os_profile "debian-13-sid"  1 $'ID=debian\nVERSION_CODENAME=trixie\nPRETTY_NAME="Debian GNU/Linux trixie/sid"'
check_os_profile "debian-forky"   1 $'ID=debian\nVERSION_CODENAME=forky\nPRETTY_NAME="Debian GNU/Linux forky/sid"'
check_os_profile "debian-14"      1 $'ID=debian\nVERSION_ID="14"\nVERSION_CODENAME=forky'
check_os_profile "ubuntu-24.04"   1 $'ID=ubuntu\nVERSION_ID="24.04"\nVERSION_CODENAME=noble'
check_os_profile "ubuntu-25.04"   1 $'ID=ubuntu\nVERSION_ID="25.04"\nVERSION_CODENAME=plucky'
check_os_profile "ubuntu-26.04"   1 $'ID=ubuntu\nVERSION_ID="26.04"\nVERSION_CODENAME=resolute'
check_os_profile "kali-rolling"   1 $'ID=kali\nID_LIKE=debian\nVERSION_CODENAME=kali-rolling'
check_os_profile "debian-10"      0 $'ID=debian\nVERSION_ID="10"\nVERSION_CODENAME=buster'
check_os_profile "debian-11"      0 $'ID=debian\nVERSION_ID="11"\nVERSION_CODENAME=bullseye'
check_os_profile "debian-12"      0 $'ID=debian\nVERSION_ID="12"\nVERSION_CODENAME=bookworm'
check_os_profile "debian-unknown" 0 $'ID=debian\nVERSION_CODENAME=bookworm'
check_os_profile "ubuntu-18.04"   0 $'ID=ubuntu\nVERSION_ID="18.04"\nVERSION_CODENAME=bionic'
check_os_profile "ubuntu-20.04"   0 $'ID=ubuntu\nVERSION_ID="20.04"\nVERSION_CODENAME=focal'
check_os_profile "ubuntu-22.04"   0 $'ID=ubuntu\nVERSION_ID="22.04"\nVERSION_CODENAME=jammy'
check_os_profile "rocky-9"        0 $'ID=rocky\nVERSION_ID="9.3"'
pass "OS check accepts Debian 13/14, Ubuntu 24.04/25.04/26.04 and Kali, and rejects Debian 10-12, Ubuntu 18.04-22.04 and other distributions"

# ==============================================================================
# PHASE 2: Fresh Installer Prebuilt v4 Pull & Fail-Closed No-Downgrade Check
# ==============================================================================
echo "=== Phase 2: Fresh Installer Prebuilt v4 Pull & Fail-Closed Check ==="
build_release_tarball "${WORK_DIR}/artifacts/v4.0.0" "v4.0.0" "ready" "0"
build_release_tarball "${WORK_DIR}/artifacts/v4.0.1" "v4.0.1" "ready" "0"
build_release_tarball "${WORK_DIR}/artifacts/v4.0.2" "v4.0.2" "unhealthy" "1"

FRESH_ROOT="${WORK_DIR}/fresh-install"
mkdir -p \
    "${FRESH_ROOT}/opt/AetherFlow/setup/templates/sysd" \
    "${FRESH_ROOT}/opt/AetherFlow/deploy" \
    "${FRESH_ROOT}/etc/aetherflow" \
    "${FRESH_ROOT}/etc/systemd/system" \
    "${FRESH_ROOT}/var/lib/aetherflow" \
    "${FRESH_ROOT}/mock-bin"

cp -R "${ROOT_DIR}/setup/." "${FRESH_ROOT}/opt/AetherFlow/setup/"
cp -R "${ROOT_DIR}/deploy/." "${FRESH_ROOT}/opt/AetherFlow/deploy/"

# Create poison go/node/npm mocks that fail if invoked in default prebuilt mode
for forbidden_cmd in go node npm npx; do
    cat > "${FRESH_ROOT}/mock-bin/${forbidden_cmd}" <<EOF
#!/bin/bash
echo "[FORBIDDEN] ${forbidden_cmd} was invoked during default prebuilt v4 install!" >&2
exit 99
EOF
    chmod 0755 "${FRESH_ROOT}/mock-bin/${forbidden_cmd}"
done

# 2a. Verify fail-closed rejection when SHA-256 is invalid (no implicit source build!)
BAD_SHA_RC=0
PATH="${FRESH_ROOT}/mock-bin:${PATH}" \
AF_INSTALL_ROOT="${FRESH_ROOT}/opt/AetherFlow" \
AF_ENV_DIR="${FRESH_ROOT}/etc/aetherflow" \
AF_DATA_DIR="${FRESH_ROOT}/var/lib/aetherflow" \
AF_SYSTEMD_DIR="${FRESH_ROOT}/etc/systemd/system" \
AF_RUN_DIR="${FRESH_ROOT}/run/aetherflow" \
AF_LOG_DIR="${FRESH_ROOT}/var/log/aetherflow" \
AF_SKIP_SYSTEMCTL="1" \
AF_OFFLINE="1" \
AETHERFLOW_PREBUILT_TARBALL="${WORK_DIR}/artifacts/v4.0.0/aetherflow-linux-amd64.tar.gz" \
AETHERFLOW_PREBUILT_SHA256="0000000000000000000000000000000000000000000000000000000000000000" \
bash -c '
    source "$1/opt/AetherFlow/setup/modules/00-core.sh"
    source "$1/opt/AetherFlow/setup/modules/modern_stack.sh"
    _build_modern_stack
' _ "${FRESH_ROOT}" >/dev/null 2>&1 || BAD_SHA_RC=$?

[[ "${BAD_SHA_RC}" -ne 0 ]] || fail "Installer accepted a prebuilt archive with a mismatched SHA-256"
[[ ! -L "${FRESH_ROOT}/opt/AetherFlow/current" ]] || fail "Installer created /opt/AetherFlow/current after SHA-256 failure"
pass "Fail-closed check passed: bad SHA-256 rejected with zero implicit source-build fallback"

# 2a-prov. Verify AETHERFLOW_PREBUILT_TARBALL fails closed when unattested without AETHERFLOW_SKIP_PROVENANCE_VERIFY=1
echo '{"attestations":[]}' > "${WORK_DIR}/empty_bundle.json"
UNATTESTED_PREBUILT_RC=0
PATH="${FRESH_ROOT}/mock-bin:${PATH}" \
AF_INSTALL_ROOT="${FRESH_ROOT}/opt/AetherFlow" \
AF_ENV_DIR="${FRESH_ROOT}/etc/aetherflow" \
AF_DATA_DIR="${FRESH_ROOT}/var/lib/aetherflow" \
AF_SYSTEMD_DIR="${FRESH_ROOT}/etc/systemd/system" \
AF_RUN_DIR="${FRESH_ROOT}/run/aetherflow" \
AF_LOG_DIR="${FRESH_ROOT}/var/log/aetherflow" \
AF_SKIP_SYSTEMCTL="1" \
AF_OFFLINE="1" \
AETHERFLOW_PREBUILT_TARBALL="${WORK_DIR}/artifacts/v4.0.0/aetherflow-linux-amd64.tar.gz" \
AETHERFLOW_PREBUILT_SHA256_FILE="${WORK_DIR}/artifacts/v4.0.0/SHA256SUMS" \
AETHERFLOW_PROVENANCE_BUNDLE_FILE="${WORK_DIR}/empty_bundle.json" \
AETHERFLOW_RELEASE_TAG="v4.0.0" \
bash -c '
    source "$1/opt/AetherFlow/setup/modules/00-core.sh"
    source "$1/opt/AetherFlow/setup/modules/modern_stack.sh"
    _build_modern_stack
' _ "${FRESH_ROOT}" >/dev/null 2>&1 || UNATTESTED_PREBUILT_RC=$?

[[ "${UNATTESTED_PREBUILT_RC}" -ne 0 ]] || fail "Installer accepted an unattested AETHERFLOW_PREBUILT_TARBALL without AETHERFLOW_SKIP_PROVENANCE_VERIFY=1"
[[ ! -L "${FRESH_ROOT}/opt/AetherFlow/current" ]] || fail "Installer created /opt/AetherFlow/current after provenance failure"
pass "Fail-closed check passed: unattested AETHERFLOW_PREBUILT_TARBALL rejected without AETHERFLOW_SKIP_PROVENANCE_VERIFY=1"

# 2b. Verify clean prebuilt v4 install succeeds without invoking go/node/npm
PATH="${FRESH_ROOT}/mock-bin:${PATH}" \
AF_INSTALL_ROOT="${FRESH_ROOT}/opt/AetherFlow" \
AF_ENV_DIR="${FRESH_ROOT}/etc/aetherflow" \
AF_DATA_DIR="${FRESH_ROOT}/var/lib/aetherflow" \
AF_SYSTEMD_DIR="${FRESH_ROOT}/etc/systemd/system" \
AF_RUN_DIR="${FRESH_ROOT}/run/aetherflow" \
AF_LOG_DIR="${FRESH_ROOT}/var/log/aetherflow" \
AF_SKIP_SYSTEMCTL="1" \
AF_OFFLINE="1" \
AETHERFLOW_SKIP_PROVENANCE_VERIFY="1" \
AETHERFLOW_PREBUILT_TARBALL="${WORK_DIR}/artifacts/v4.0.0/aetherflow-linux-amd64.tar.gz" \
AETHERFLOW_PREBUILT_SHA256_FILE="${WORK_DIR}/artifacts/v4.0.0/SHA256SUMS" \
AETHERFLOW_RELEASE_TAG="v4.0.0" \
bash -c '
    source "$1/opt/AetherFlow/setup/modules/00-core.sh"
    source "$1/opt/AetherFlow/setup/modules/modern_stack.sh"
    _build_modern_stack
' _ "${FRESH_ROOT}" >/dev/null

[[ -L "${FRESH_ROOT}/opt/AetherFlow/current" ]] || fail "Fresh install did not create /opt/AetherFlow/current symlink"
[[ -x "${FRESH_ROOT}/opt/AetherFlow/current/aetherflow-api" ]] || fail "Fresh install missing executable aetherflow-api"
[[ -x "${FRESH_ROOT}/opt/AetherFlow/current/bin/af" ]] || fail "Fresh install missing executable bin/af CLI"
[[ ! -e "${FRESH_ROOT}/opt/AetherFlow/current/af" ]] || fail "Fresh install should not duplicate root af CLI"
[[ "$(tr -d '[:space:]' < "${FRESH_ROOT}/opt/AetherFlow/current/.version")" == "v4.0.0" ]] || fail "Unexpected .version in fresh install"
grep -q 'AetherFlow v4.0.0' "${FRESH_ROOT}/opt/AetherFlow/current/web/dist/index.html" || fail "Fresh install missing matching external UI"
[[ -s "${FRESH_ROOT}/opt/AetherFlow/current/web/dist/app-01234567.wasm" ]] || fail "Fresh install missing external WASM"
grep -q "DB_PATH=${FRESH_ROOT}/var/lib/aetherflow/aetherflow.sqlite" "${FRESH_ROOT}/etc/aetherflow/aetherflow.env" || fail "aetherflow.env missing FHS DB_PATH"
grep -q "ExecStart=/opt/AetherFlow/current/aetherflow-api" "${FRESH_ROOT}/etc/systemd/system/aetherflow-api.service" || fail "aetherflow-api.service not pointing to /opt/AetherFlow/current/aetherflow-api"
check_speedtest_companion "${FRESH_ROOT}/opt/AetherFlow/current" "v4.0.0"
check_transcode_companion "${FRESH_ROOT}/opt/AetherFlow/current" "v4.0.0" "1"
check_managed_plugin_bundle "${FRESH_ROOT}/opt/AetherFlow/current"
pass "Fresh installer staged verified v4.0.0 native binaries and external WASM"

# ==============================================================================
# PHASE 3: Release Manager Upgrade, Failed-Health Auto-Rollback & Manual Rollback
# ==============================================================================
echo "=== Phase 3: Release Manager Upgrade, Auto-Rollback & DB Recovery ==="
RM_ROOT="${WORK_DIR}/rm-lifecycle"
mkdir -p \
    "${RM_ROOT}/deploy" \
    "${RM_ROOT}/releases" \
    "${RM_ROOT}/data" \
    "${RM_ROOT}/etc/aetherflow" \
    "${RM_ROOT}/systemd" \
    "${RM_ROOT}/state" \
    "${RM_ROOT}/bin" \
    "${RM_ROOT}/usr/bin" \
    "${RM_ROOT}/usr/local/bin"

export SMOKE_STATE_DIR="${RM_ROOT}/state"
export SMOKE_DB_PATH="${RM_ROOT}/data/aetherflow.sqlite"

# Seed initial live SQLite database in WAL mode with sentinel row
sqlite3 "${SMOKE_DB_PATH}" "PRAGMA journal_mode=WAL; CREATE TABLE users (id INTEGER PRIMARY KEY, username TEXT); INSERT INTO users (username) VALUES ('admin_sentinel');"

cp -f "${ROOT_DIR}/deploy/release-manager.sh" "${RM_ROOT}/deploy/release-manager.sh"
cp -f "${ROOT_DIR}/deploy/verify-provenance.py" "${RM_ROOT}/deploy/verify-provenance.py"
chmod 0755 "${RM_ROOT}/deploy/release-manager.sh" "${RM_ROOT}/deploy/verify-provenance.py"

cat > "${RM_ROOT}/etc/aetherflow/aetherflow.env" <<EOF
DB_PATH=${SMOKE_DB_PATH}
AETHERFLOW_DB_PATH=${SMOKE_DB_PATH}
EOF

cat > "${RM_ROOT}/deploy/release-manager.conf" <<EOF
RELEASES_DIR="${RM_ROOT}/releases"
CURRENT_LINK="${RM_ROOT}/current"
REPO_DIR="${RM_ROOT}/repo"
LEGACY_OPT_ROOT="${RM_ROOT}/opt/AetherFlow"
DRY_RUN_ROOT="${RM_ROOT}/dry-run"
CLI_BIN_DIR="${RM_ROOT}/usr/local/bin"
TRANSCODE_SHIM_PATH="${RM_ROOT}/usr/lib/aetherflow/transcode/ffmpeg"
DATA_DIR="${RM_ROOT}/data"
SQLITE_DB="aetherflow.sqlite"
LOG_FILE="${RM_ROOT}/deploy.log"
MAX_RELEASES=5
GITHUB_REPO="McEveritts/AetherFlow"
RELEASE_CHANNEL="stable"
ARTIFACT_NAME="aetherflow-linux-amd64.tar.gz"
CHECKSUM_NAME="SHA256SUMS"
GIT_REMOTE="origin"
GIT_BRANCH="main"
NODE_HEAP_MB=1024
HEALTH_ENDPOINT="http://127.0.0.1:8080/health/ready"
HEALTH_RETRIES=2
HEALTH_INTERVAL=0
SNAPSHOT_TIMEOUT=10
ENV_DIR="${RM_ROOT}/etc/aetherflow"
ENV_FILE="${RM_ROOT}/etc/aetherflow/aetherflow.env"
SYSTEMD_UNITS_SRC="${RM_ROOT}/current/deploy/systemd"
SYSTEMD_UNITS_DST="${RM_ROOT}/systemd"
EOF

# Mock curl, systemctl, pm2, runuser, id, chown for deterministic non-root execution
cat > "${RM_ROOT}/bin/systemctl" <<EOF
#!/bin/bash
cmd="\${1:-}"
shift || true
case "\${cmd}" in
    show)
        unit="\${1:-}"
        if [[ "\$*" == *"-p User"* ]]; then
            echo "aetherflow"
        fi
        exit 0
        ;;
    is-active)
        if [[ " \$* " == *" af-transcode-worker.service "* ]]; then
            exit 3
        fi
        exit 0
        ;;
    is-enabled)
        if [[ " \$* " == *" af-transcode-worker.service "* ]]; then
            echo "disabled"
            exit 1
        fi
        exit 0
        ;;
    restart)
        if [[ " \$* " == *" aetherflow-api"* && -x "${RM_ROOT}/current/aetherflow-api" ]]; then
            "${RM_ROOT}/current/aetherflow-api"
        fi
        exit 0
        ;;
    stop|daemon-reload|enable|disable|start)
        exit 0
        ;;
esac
exit 0
EOF

cat > "${RM_ROOT}/bin/pm2" <<'EOF'
#!/bin/bash
exit 0
EOF

cat > "${RM_ROOT}/bin/curl" <<EOF
#!/bin/bash
url="\${@: -1}"
out=""
write_code=0
args=("\$@")
for ((i=0; i<\${#args[@]}; i++)); do
    if [[ "\${args[i]}" == "-o" ]]; then
        out="\${args[i+1]}"
    elif [[ "\${args[i]}" == "-w" ]]; then
        write_code=1
    fi
done

active_tag="\$(cat "${SMOKE_STATE_DIR}/release_tag" 2>/dev/null || echo "v4.0.0")"
if [[ "\${url}" == *"api.github.com/repos/"*"/releases" ]]; then
    printf '[{"tag_name":"%s","draft":false,"prerelease":false,"target_commitish":"main"}]\n' "\${active_tag}"
    exit 0
fi
if [[ "\${url}" == *"/releases/download/"*"/aetherflow-linux-amd64.tar.gz" ]]; then
    tag_part="\${url%/aetherflow-linux-amd64.tar.gz}"
    tag_part="\${tag_part##*/}"
    cp -f "${WORK_DIR}/artifacts/\${tag_part}/aetherflow-linux-amd64.tar.gz" "\${out}"
    exit 0
fi
if [[ "\${url}" == *"/releases/download/"*"/SHA256SUMS" ]]; then
    tag_part="\${url%/SHA256SUMS}"
    tag_part="\${tag_part##*/}"
    cp -f "${WORK_DIR}/artifacts/\${tag_part}/SHA256SUMS" "\${out}"
    exit 0
fi
if [[ "\${url}" == *"/health/ready" ]]; then
    status="\$(cat "${SMOKE_STATE_DIR}/active_health_status" 2>/dev/null || echo "ready")"
    code="200"
    [[ "\${status}" == "ready" ]] || code="503"
    body="{\"database\":\"ok\",\"redis\":\"disabled\",\"status\":\"\${status}\",\"uptime\":\"0.1s\"}"
    if [[ "\${write_code}" -eq 1 ]]; then
        printf '%s\n%s' "\${body}" "\${code}"
    else
        printf '%s' "\${body}"
    fi
    exit 0
fi
printf "Unexpected URL in smoke harness: %s\n" "\${url}" >&2
exit 1
EOF

cat > "${RM_ROOT}/bin/id" <<'EOF'
#!/bin/bash
if [[ "${1:-}" == "-gn" || "${1:-}" == "-u" ]]; then
    echo "aetherflow"
    exit 0
fi
exec /usr/bin/id "$@"
EOF

cat > "${RM_ROOT}/bin/runuser" <<'EOF'
#!/bin/bash
while [[ $# -gt 0 ]]; do
    if [[ "$1" == "--" ]]; then
        shift
        exec "$@"
    fi
    shift
done
EOF

cat > "${RM_ROOT}/bin/chown" <<'EOF'
#!/bin/bash
exit 0
EOF

chmod 0755 "${RM_ROOT}/bin/systemctl" "${RM_ROOT}/bin/pm2" "${RM_ROOT}/bin/curl" "${RM_ROOT}/bin/id" "${RM_ROOT}/bin/runuser" "${RM_ROOT}/bin/chown"

RM_PHASE3_ENV=(
    "SYS_BIN_DIR=${RM_ROOT}/usr/bin"
    "LEGACY_BIN_ROOT=${RM_ROOT}/usr/local/bin/AetherFlow"
    "TRANSCODE_DISPATCHER_RUNTIME_DIR=${RM_ROOT}/run/aetherflow-transcode"
    "PATH=${RM_ROOT}/bin:${PATH}"
)

# 3a-0. Fail-closed Sigstore provenance check when unattested
echo "v4.0.0" > "${SMOKE_STATE_DIR}/release_tag"
echo '{"attestations":[]}' > "${SMOKE_STATE_DIR}/empty_bundle.json"
UNATTESTED_RC=0
env "${RM_PHASE3_ENV[@]}" AETHERFLOW_PROVENANCE_BUNDLE_FILE="${SMOKE_STATE_DIR}/empty_bundle.json" \
    "${RM_ROOT}/deploy/release-manager.sh" deploy --channel stable >/dev/null 2>&1 || UNATTESTED_RC=$?
[[ "${UNATTESTED_RC}" -ne 0 ]] || fail "Deploy unexpectedly accepted an unattested v4.0.0 archive without AETHERFLOW_SKIP_PROVENANCE_VERIFY=1"
pass "Fail-closed Sigstore provenance check rejected unattested v4.0.0 archive"

# 3a. Initial deploy of v4.0.0
echo "v4.0.0" > "${SMOKE_STATE_DIR}/release_tag"
env "${RM_PHASE3_ENV[@]}" AETHERFLOW_SKIP_PROVENANCE_VERIFY="1" "${RM_ROOT}/deploy/release-manager.sh" deploy --channel stable >/dev/null
[[ "$(tr -d '[:space:]' < "${RM_ROOT}/current/.version")" == "v4.0.0" ]] || fail "Initial deploy did not activate v4.0.0"
grep -q 'AetherFlow v4.0.0' "${RM_ROOT}/current/web/dist/index.html" || fail "Initial deploy missing matching external UI"
check_speedtest_companion "${RM_ROOT}/current" "v4.0.0"
check_transcode_companion "${RM_ROOT}/current" "v4.0.0"
check_managed_plugin_bundle "${RM_ROOT}/current"
[[ -x "${RM_ROOT}/current/bin/af" ]] || fail "Initial deploy missing bin/af binary"
[[ ! -e "${RM_ROOT}/current/af" ]] || fail "Initial deploy should not duplicate root af binary"
pass "Stage 1-3 initial deploy of v4.0.0 succeeded"

# 3b. Atomic upgrade from v4.0.0 -> v4.0.1
sleep 1
echo "v4.0.1" > "${SMOKE_STATE_DIR}/release_tag"
env "${RM_PHASE3_ENV[@]}" AETHERFLOW_SKIP_PROVENANCE_VERIFY="1" "${RM_ROOT}/deploy/release-manager.sh" deploy --channel stable >/dev/null
[[ "$(tr -d '[:space:]' < "${RM_ROOT}/current/.version")" == "v4.0.1" ]] || fail "Upgrade did not activate v4.0.1"
grep -q 'AetherFlow v4.0.1' "${RM_ROOT}/current/web/dist/index.html" || fail "Upgrade did not activate matching external UI"
check_speedtest_companion "${RM_ROOT}/current" "v4.0.1"
check_transcode_companion "${RM_ROOT}/current" "v4.0.1"
[[ -f "${RM_ROOT}/current/data-snapshot/aetherflow.sqlite.bak" ]] || fail "Upgrade did not capture SQLite online backup"
[[ -f "${RM_ROOT}/current/data-snapshot/MANIFEST.sha256" ]] || fail "Upgrade did not write MANIFEST.sha256"
pass "Atomic upgrade v4.0.0 -> v4.0.1 succeeded with verified WAL-safe SQLite snapshot"

# 3c. Fault-injected broken upgrade (v4.0.2 corrupts SQLite and fails /health/ready)
sleep 1
echo "v4.0.2" > "${SMOKE_STATE_DIR}/release_tag"
BROKEN_RC=0
env "${RM_PHASE3_ENV[@]}" AETHERFLOW_SKIP_PROVENANCE_VERIFY="1" "${RM_ROOT}/deploy/release-manager.sh" deploy --channel stable >/dev/null 2>&1 || BROKEN_RC=$?
[[ "${BROKEN_RC}" -eq 2 ]] || fail "Expected exit code 2 on failed health probe rollback, got ${BROKEN_RC}"
[[ "$(tr -d '[:space:]' < "${RM_ROOT}/current/.version")" == "v4.0.1" ]] || fail "Auto-rollback did not revert symlink to v4.0.1"
grep -q 'AetherFlow v4.0.1' "${RM_ROOT}/current/web/dist/index.html" || fail "Auto-rollback did not restore matching external UI"
check_speedtest_companion "${RM_ROOT}/current" "v4.0.1"
check_transcode_companion "${RM_ROOT}/current" "v4.0.1"
RESTORED_USER="$(sqlite3 "${SMOKE_DB_PATH}" "SELECT username FROM users WHERE username='admin_sentinel';" 2>/dev/null || true)"
[[ "${RESTORED_USER}" == "admin_sentinel" ]] || fail "Stage 4 rollback did not restore corrupted SQLite database from pre-swap snapshot"
pass "Broken v4.0.2 release triggered automatic Stage 4 symlink rollback to v4.0.1 and restored corrupted SQLite DB"

# 3d. Manual rollback command (v4.0.1 -> v4.0.0)
# Point .previous_release to the v4.0.0 release directory and run rollback
V400_DIR="$(grep -l '^v4\.0\.0$' "${RM_ROOT}/releases/"*/.version | head -n1 | xargs dirname)"
echo "${V400_DIR}" > "${RM_ROOT}/releases/.previous_release"
env "${RM_PHASE3_ENV[@]}" AETHERFLOW_SKIP_PROVENANCE_VERIFY="1" "${RM_ROOT}/deploy/release-manager.sh" rollback >/dev/null
[[ "$(tr -d '[:space:]' < "${RM_ROOT}/current/.version")" == "v4.0.0" ]] || fail "Manual rollback did not revert to v4.0.0"
grep -q 'AetherFlow v4.0.0' "${RM_ROOT}/current/web/dist/index.html" || fail "Manual rollback did not restore matching external UI"
check_speedtest_companion "${RM_ROOT}/current" "v4.0.0"
check_transcode_companion "${RM_ROOT}/current" "v4.0.0"
pass "Manual rollback to v4.0.0 verified"

echo "[SMOKE-ALL-PASS] All v4 release, bootstrap, OS matrix, upgrade, auto-rollback, and DB recovery checks passed."
