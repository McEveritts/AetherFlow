#!/bin/bash
set -euo pipefail

SELF_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
if [[ -f "${SELF_DIR}/../../common.sh" ]]; then
    source "${SELF_DIR}/../../common.sh"
elif [[ -f /opt/AetherFlow/current/packages/common.sh ]]; then
    source /opt/AetherFlow/current/packages/common.sh
else
    source /opt/AetherFlow/packages/common.sh
fi

PACKAGE_NAME="appname"
SERVICE_NAME="af-${PACKAGE_NAME}"
APP_LABEL="AppName"
APP_PORT="${AF_APP_PORT:-8080}"
APP_DATA_DIR="/var/lib/${PACKAGE_NAME}"
APP_INSTALL_DIR="/opt/${APP_LABEL}"
APP_BINARY="${APP_INSTALL_DIR}/${APP_LABEL}"
UNIT_PATH="/etc/systemd/system/${SERVICE_NAME}.service"
GITHUB_REPOSITORY="owner/repo"

export LOGFILE="/var/log/aetherflow/install-${PACKAGE_NAME}.log"
if declare -F af_prepare_logfile_path >/dev/null 2>&1; then
    af_prepare_logfile_path "$LOGFILE"
elif [[ -L "${LOGFILE%/*}" || -L "$LOGFILE" || ( -e "$LOGFILE" && ! -f "$LOGFILE" ) ]]; then
    echo "ERROR: Unsafe logfile path: $LOGFILE" >&2
    exit 1
else
    mkdir -p -m 0750 "${LOGFILE%/*}"
fi
if ! declare -F af_logged >/dev/null 2>&1; then
    af_logged() { local target="${LOGFILE:-/dev/null}"; if [[ "$target" == "/dev/null" ]]; then "$@" >/dev/null 2>&1; else "$@" >>"$target" 2>&1; fi; }
fi
require_root
if [[ ! "$APP_PORT" =~ ^[0-9]{1,5}$ ]] || (( 10#$APP_PORT < 1024 || 10#$APP_PORT > 65535 )); then
    print_error "AF_APP_PORT must be between 1024 and 65535."
    exit 1
fi
if has_lock "$PACKAGE_NAME"; then
    log_info "Updating or reinstalling ${APP_LABEL}; existing configuration and data are retained."
fi

report_progress 10 "Installing ${APP_LABEL} dependencies..."
DEBIAN_FRONTEND=noninteractive af_logged apt-get -o DPkg::Lock::Timeout=120 update -qq
DEBIAN_FRONTEND=noninteractive af_logged apt-get -o DPkg::Lock::Timeout=120 install -y -qq curl python3 ca-certificates

case "$(dpkg --print-architecture)" in
    amd64) APP_ARCH="x64" ;;
    arm64) APP_ARCH="arm64" ;;
    armhf) APP_ARCH="arm" ;;
    *) print_error "Unsupported application architecture"; exit 1 ;;
esac
ASSET_SUFFIX="linux-${APP_ARCH}.tar.gz"

report_progress 25 "Resolving the current ${APP_LABEL} release..."
if [[ -n "${AF_TARGET_VERSION:-}" ]]; then
    _target_clean="${AF_TARGET_VERSION#[vV]}"
    APP_RELEASE_JSON="$(af_github_curl -fsSL --connect-timeout 10 --max-time 60 "https://api.github.com/repos/${GITHUB_REPOSITORY}/releases/tags/v${_target_clean}" 2>/dev/null || af_github_curl -fsSL --connect-timeout 10 --max-time 60 "https://api.github.com/repos/${GITHUB_REPOSITORY}/releases/tags/${_target_clean}")"
else
    APP_RELEASE_JSON="$(af_github_curl -fsSL --connect-timeout 10 --max-time 60 "https://api.github.com/repos/${GITHUB_REPOSITORY}/releases/latest")"
fi
RELEASE_INFO="$(python3 -I -c '
import json, sys
release = json.load(sys.stdin)
version = release.get("tag_name")
assets = [asset for asset in release.get("assets", []) if asset.get("name", "").endswith(sys.argv[1])]
if not version or len(assets) != 1:
    raise RuntimeError("Release must have a version and exactly one matching architecture asset")
url = assets[0].get("browser_download_url", "")
if not url.startswith("https://") or any(character in url + version for character in "\r\n"):
    raise RuntimeError("Invalid release metadata")
print(version)
print(url)
' "$ASSET_SUFFIX" <<< "$APP_RELEASE_JSON")"
APP_VERSION="${RELEASE_INFO%%$'\n'*}"
DOWNLOAD_URL="${RELEASE_INFO#*$'\n'}"

if ! id -u "$PACKAGE_NAME" >/dev/null 2>&1; then
    useradd --system --user-group --create-home --home-dir "$APP_DATA_DIR" --shell /usr/sbin/nologin "$PACKAGE_NAME"
fi
validate_config_paths "$APP_DATA_DIR" "$APP_INSTALL_DIR" "$UNIT_PATH"
mkdir -p "$APP_DATA_DIR" "$(dirname "$APP_INSTALL_DIR")" "${AF_JOB_SCRATCH_ROOT:-/var/tmp}"
TMP_TAR="$(mktemp "${AF_JOB_SCRATCH_ROOT:-/var/tmp}/${PACKAGE_NAME}-XXXXXX.tar.gz")"
trap 'rm -f -- "$TMP_TAR"' EXIT
report_progress 40 "Downloading and staging ${APP_LABEL}..."
af_logged download_file_with_release_json "$APP_RELEASE_JSON" "$DOWNLOAD_URL" "$TMP_TAR"
stage_app_archive "$TMP_TAR" "$APP_INSTALL_DIR" "$APP_LABEL" "$APP_DATA_DIR" "$SERVICE_NAME" "$APP_LABEL"
chmod 0755 "$APP_BINARY"
queue_app_version "$APP_INSTALL_DIR/.af-version" "${APP_VERSION#v}"
chown -hRP "$PACKAGE_NAME:$PACKAGE_NAME" "$APP_INSTALL_DIR" "$APP_DATA_DIR"

report_progress 70 "Configuring ${APP_LABEL} on 127.0.0.1:${APP_PORT}..."
write_config_file "$UNIT_PATH" 0644 <<EOF
[Unit]
Description=${APP_LABEL} (AetherFlow Managed)
After=network-online.target
Wants=network-online.target

[Service]
Type=simple
User=${PACKAGE_NAME}
Group=${PACKAGE_NAME}
WorkingDirectory=${APP_INSTALL_DIR}
ExecStart=${APP_BINARY} --host=127.0.0.1 --port=${APP_PORT} --data-dir=${APP_DATA_DIR}
Restart=on-failure
RestartSec=5
TimeoutStopSec=30
KillMode=control-group
NoNewPrivileges=yes
ProtectSystem=strict
ProtectHome=true
PrivateTmp=yes
PrivateDevices=yes
ProtectKernelTunables=yes
ProtectControlGroups=yes
RestrictSUIDSGID=yes
ReadWritePaths=${APP_DATA_DIR}

[Install]
WantedBy=multi-user.target
EOF
af_logged systemctl daemon-reload
af_logged systemctl enable "$SERVICE_NAME"
af_logged systemctl restart "$SERVICE_NAME"
report_progress 90 "Waiting for ${APP_LABEL} readiness..."
finish_app_archive_update "$SERVICE_NAME" "$APP_PORT" "/ping"

commit_app_versions
write_lock "$PACKAGE_NAME"
report_progress 100 "${APP_LABEL} installed on 127.0.0.1:${APP_PORT}."
log_info "${APP_LABEL} installation complete."
