# Kapowarr (AetherFlow Managed)

## Overview

AetherFlow installs [Kapowarr](https://github.com/Casvt/Kapowarr) natively as a systemd service (`af-kapowarr.service`) running under the dedicated system account `kapowarr:kapowarr`.

## Paths & Runtime Layout

- **Application Tree (read-only to service)**: `/opt/kapowarr` (`root:root`)
  - `/opt/kapowarr/Kapowarr.py` — main entrypoint from the SHA-256-verified GitHub release archive (`Casvt/Kapowarr`, `Kapowarr-release.zip`).
  - `/opt/kapowarr/venv` — isolated Python virtual environment built from hash-verified PyPI wheels.
  - `/opt/kapowarr/.af-version` — installed version receipt managed atomically by AetherFlow.
  - `/opt/kapowarr/db` — root-owned symlink pointing to `/var/lib/kapowarr/db_staging` so Kapowarr's UI database export, upload/import, and backup-restore flows (`folder_path('db')`) work while `/opt/kapowarr` remains read-only under `ProtectSystem=strict`.
- **Configuration**: `/etc/kapowarr/` (`0750 root:kapowarr`)
  - `/etc/kapowarr/kapowarr.env` (`0640 root:kapowarr`) — `EnvironmentFile` for `af-kapowarr.service`. AetherFlow always writes the managed keys `KAPOWARR_HOST`, `KAPOWARR_PORT`, `KAPOWARR_DB_FOLDER`, `KAPOWARR_TEMP_DOWNLOAD_FOLDER`, and `KAPOWARR_LOG_FOLDER` (emitting a warning if a previously customized folder key is overridden) while preserving unrelated operator-added variables (such as `TZ`).
- **Persistent Data**: `/var/lib/kapowarr/` (`0750 kapowarr:kapowarr`)
  - `/var/lib/kapowarr/Kapowarr.db` (`-wal`, `-shm`) — SQLite library and configuration database.
  - `/var/lib/kapowarr/temp_downloads/` — temporary direct-download staging directory (excluded from both AetherFlow archive backups and `af-runner` runtime snapshots).
  - `/var/lib/kapowarr/logs/` — application logs.
  - `/var/lib/kapowarr/db_staging/` — writable staging directory targeted by `/opt/kapowarr/db` for UI database export/import/backup-restore.
- **Systemd Unit**: `/etc/systemd/system/af-kapowarr.service`
  - Hardened with `ProtectSystem=strict`, `NoNewPrivileges=yes`, `PrivateTmp=yes`, `PrivateDevices=yes`, `RestrictNamespaces=yes`, `RestrictSUIDSGID=yes`, and scoped `ReadWritePaths=/var/lib/kapowarr -/mnt -/media -/srv -/downloads -/mnt/unionfs`.
  - Under `af-runner`, the shared-media `python` sandbox drop-in supplies `UMask=0002` so comic libraries stored in shared media paths remain group-writable. A direct run of the installer without the runner keeps the unit's own `UMask=0027`.
  - The `kapowarr` user is not added to any shared media group. To let Kapowarr write into an existing library, grant access explicitly (for example `chgrp -R media /srv/comics && chmod -R g+rwX /srv/comics && usermod -aG media kapowarr`, or a POSIX ACL such as `setfacl -R -m u:kapowarr:rwX /srv/comics`). Libraries under `/home` are read-only to the service (`ProtectHome=read-only`).
- **Database files**: `Kapowarr.db` and its `-wal`/`-shm` sidecars hold the API key and download-client credentials; the installer resets them to `0600 kapowarr:kapowarr` on every install/update.
- **Dependency evidence**: `/opt/kapowarr/.af-requirements.lock` records the exact hash-pinned wheel set installed into the venv.

## Ports & Bind Address

- **Default Port & Bind**: `127.0.0.1:8451` (loopback only, fronted by the AetherFlow Apache2 Subdomain Gateway).
- **Port Retention**:
  - Explicit `AF_APP_PORT` (or `AETHERFLOW_APP_PORT`, `1024..65535`) overrides the port.
  - Updates/reinstalls without an explicit `AF_APP_PORT` preserve the existing `KAPOWARR_PORT` from `/etc/kapowarr/kapowarr.env`.
  - Fresh installs default to `8451`.
- **Bind Address Validation (`AF_BIND_ADDRESS` / `KAPOWARR_HOST`)**:
  - Validated via Python `ipaddress.ip_address` (IPv4 or unbracketed IPv6) or literal `localhost`.
  - Quotes are stripped from retained `KAPOWARR_HOST` values; bracketed literals (`[::1]`) and leading `-` values are rejected because Waitress expects an unbracketed host.

## Python Dependency Verification & Distro Requirements

Because upstream Kapowarr ships an unhashed `requirements.txt` with loose version ranges, the installer never upgrades `pip`/`wheel`/`setuptools` unpinned and never compiles sdists (no `build-essential`, `python3-dev`, `libffi-dev`, `libssl-dev`, `pkg-config`, or `python3-pip` are installed):

1. An unprivileged resolver venv runs as `kapowarr` under a scrubbed `env -i` environment (`PIP_CONFIG_FILE=/dev/null`, `PYTHONNOUSERSITE=1`, private `HOME`/`TMPDIR`) with `pip --isolated install --dry-run --ignore-installed --only-binary=:all: --report <file> -r requirements.txt`.
2. For every resolved `(name, version, wheel filename)`, the installer fetches `https://pypi.org/pypi/<name>/<version>/json` into a private file, rejects yanked wheels or URLs outside `https://files.pythonhosted.org/`, extracts `digests.sha256` for the exact wheel filename, and cross-checks it against the pip report hash when present.
3. The final runtime venv is built in a root-owned `0700` staging directory using `pip --isolated install --no-cache-dir --require-hashes --no-deps --only-binary=:all: -r <generated-lock>`.

**Distribution note (`pip >= 22.2`)**: Debian 12 (pip 23.0.1), Debian 13 (pip 25.1), and Ubuntu 24.04+ (pip 24.0+) provide `pip --dry-run --report` via `python3-venv`. Ubuntu 22.04 ships `pip 22.0.2`, which lacks `--report`; the installer fails closed with a clear message on hosts whose `python3-venv` provides pip `< 22.2`.

## Release Checksum Verification

- The GitHub release asset (`Kapowarr-release.zip`) is verified against the `sha256:` digest in GitHub's release API metadata.
- If a release lacks an upstream asset digest, installation fails closed unless the operator explicitly supplies `AF_KAPOWARR_SHA256=<64-hex-sha256>`.

## Authentication Seeding & API Key Rotation

- **Offline Seeding Before First Start**: Kapowarr is never exposed unauthenticated during installation. While `af-kapowarr.service` is stopped, the installer runs Kapowarr's own database and settings layer (`set_db_location`, `setup_db`, `Settings().update(...)`, `Settings().generate_api_key()`) inside a Flask app context as `kapowarr` with `env -i`, credentials passed strictly over `stdin`, and stdout/stderr/logging suppressed so the API key is never written to logs.
- **Credential Precedence**: Captures caller-supplied credentials (`AF_CONFIG_PASS` → `AF_PASS` → `MASTER_PASS`, and `AF_CONFIG_USER` → `MASTER_USER` → `admin`) and checks whether a host `.master.creds` store pre-exists before sourcing `common.sh`, so fresh installs never adopt an on-the-fly synthesized password when no password was supplied. Exported password variables are unset before any build or download subprocess runs.
- **Fresh Installs**:
  - Fail closed if no admin password is available.
  - Fail closed if an existing database already has authentication configured (`authentication_method != 0`).
  - Hash the username/password with PBKDF2-HMAC-SHA256 via Kapowarr's `Settings.update` and rotate the permanent `api_key` via `Settings.generate_api_key()`.
- **Updates / Reinstalls**:
  - Existing authentication (`authentication_method` 1 or 2) and its `api_key` are preserved untouched.
  - If a retained database has authentication disabled (`authentication_method == 0`), the installer seeds username+password authentication and rotates the API key offline (even when `AF_KEEP_EXISTING_SECRETS` is enabled).
- **Password rotation / recovery**: the installer never rotates an existing Kapowarr login (it only seeds when authentication is disabled). To reset a lost password, open Kapowarr's own settings while logged in, or disable authentication offline and re-run the update so it is reseeded with the AetherFlow master credentials:
  ```bash
  systemctl stop af-kapowarr
  runuser -u kapowarr -- python3 -I -c "import sqlite3; c=sqlite3.connect('/var/lib/kapowarr/Kapowarr.db'); c.execute(\"UPDATE config SET value=0 WHERE key='authentication_method'\"); c.commit()"
  # then run the Kapowarr update from the AetherFlow panel (it reseeds and rotates the API key)
  ```
  Back up `Kapowarr.db` first. Seeding runs Kapowarr's own `Settings.update`, which also re-validates settings such as a configured proxy URL (it may contact that proxy during install).
- **Post-Start Verification**: Early before stopping/staging/offline DB seeding and again right before starting `af-kapowarr.service`, the installer refuses to proceed if a foreign process is already listening on a socket that would accept connections for the target bind address and port (or if `/proc/net/tcp{,6}` cannot be verified). `localhost` probes are mapped directly to `127.0.0.1` so `curl` never falls over to `[::1]`. After startup and readiness checks, it requires `af_listener_owned_by_unit af-kapowarr.service "$APP_PORT" "$PROBE_CONNECT_ADDR"` immediately before querying `/api/public`, before writing the private `0600` login payload and sending seeded credentials to `POST /api/auth` (never argv), and before publishing `.af-version` and `/install/.kapowarr.lock`. Any ownership or login failure fails closed and triggers automatic rollback.

## `url_base` Policy

AetherFlow's Apache2 gateway routes Kapowarr at root path `/` and `af-runner` does not extract a custom Kapowarr `url_base` from SQLite:

- Unless `AF_KAPOWARR_URL_BASE` is explicitly provided, the installer forces `url_base` to `""` offline in `Kapowarr.db` before starting the service and emits a warning if a different retained value was reset.
- To intentionally retain or configure a custom prefix (for example behind an external reverse proxy), pass `AF_KAPOWARR_URL_BASE=/comics` when running the installer by hand. The AetherFlow panel cannot pass per-job `AF_KAPOWARR_*` variables, so a panel-driven update or reinstall resets a custom `url_base` to `""` (with a warning); re-apply it afterwards.
- Importing a database from Kapowarr's UI with "copy hosting settings" unticked restarts Kapowarr with the imported host/port until Kapowarr's 60-second database-revert window ends; during that window the gateway may not reach it (and the imported host may be non-loopback). Prefer imports with hosting settings copied, or restart `af-kapowarr` afterwards.

## Bundled RAR Binary Provenance & Architecture Limitation

- Upstream Kapowarr bundles proprietary **RAR** command-line binaries by Alexander Roshal / RARLAB (40-day evaluation/trialware licence; separate from Kapowarr's GPL-3.0 Python codebase) under `backend/lib/`: `rar_linux_64`, `rar_bsd_64`, and `rar_windows_64.exe`.
- The installer unconditionally deletes `rar_bsd_64` and `rar_windows_64.exe`.
- **On `amd64` (`x86_64`)**: `libstdc++6` is installed from APT and `backend/lib/rar_linux_64` is marked executable (`0755`) so RAR/CBR archive handling and conversion work.
- **On non-`amd64` (such as `arm64`/`aarch64`)**: `backend/lib/rar_linux_64` is an x86-64 ELF binary and is **not** marked executable (`0644`); the installer emits a warning that RAR/CBR conversion is unsupported on that architecture. ZIP/CBZ comics continue to work normally.

## Backups, Updates & Rollback

- **Disk Space Preflights**: `check_disk_space` verifies free space and inodes on the scratch root, `/opt`, `/var/lib`, and `/etc` before downloading, building, and staging.
- **Scoped Rollback Backups**: In-place updates snapshot `/opt/kapowarr`, `/var/lib/kapowarr/Kapowarr.db` (plus `-wal` and `-shm`), `/etc/kapowarr`, and `af-kapowarr.service` under `/opt/kapowarr.af-backup.*` — excluding bulk `temp_downloads/`, `logs/`, and `db_staging/`. The newest 2 completed backups are retained automatically.
- **Automatic Rollback**: Any failure during offline seeding, service startup, readiness polling, or post-start authentication verification rolls back `/opt/kapowarr`, `Kapowarr.db`, `/etc/kapowarr`, and `af-kapowarr.service`.

## Removal (`removepackage-kapowarr`)

- **Retained Uninstall (`DELETE_DATA=false`, default)**:
  - Stops, disables, and removes `af-kapowarr.service`.
  - Removes `/opt/kapowarr` and any stale `/opt/.kapowarr-stage.*` directories unconditionally.
  - Writes `/install/.kapowarr.retained` and retains `/var/lib/kapowarr`, `/etc/kapowarr`, archive backups, and the `kapowarr` system account so a later reinstall preserves the library and credentials.
- **Full Purge (`DELETE_DATA=true`)**:
  - Removes everything above plus `/opt/kapowarr.af-backup.*`, `/var/backups/aetherflow-kapowarr*`, `/var/lib/kapowarr`, `/etc/kapowarr`, and the `kapowarr` system user/group.
