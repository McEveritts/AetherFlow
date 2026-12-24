# AetherFlow v4.0.7 Security & Deployment Checklist

This checklist documents the runtime architecture, configuration contracts, privilege boundaries, and operational procedures for the **AetherFlow v4.0.7 Rust Control Plane** (`aetherflow-api` and `af` CLI). Companion references: [Documentation Index](./README.md) and [Configuration Reference](./configuration.md).

> [!IMPORTANT]
> **Verification & Evidence Policy**
> Code changes, unit tests, or mocked filesystem drills do not by themselves certify production readiness across all target distributions. Refer to [docs/v4-clean-host-testing.md](./v4-clean-host-testing.md), [docs/v4-lifecycle-testing.md](./v4-lifecycle-testing.md), and [docs/v4-privileged-testing.md](./v4-privileged-testing.md) for the current clean-OS KVM test status and privileged/lifecycle verification ledgers.

---

## 1. Architecture & Filesystem Layout (FHS)

AetherFlow v4.0.7 replaces the legacy Go (`Gin`) + separate Next.js/PM2 stack with a Rust API (`aetherflow-api`), an external WASM dashboard (`web/dist`), a native administrative CLI (`af`), the Rust LibreSpeed companion (`speedtest-backend`), and the Jellyfin transcode binary (`af-transcode`). The API runs behind **Apache2** reverse-proxy ingress (`127.0.0.1:8080`) with **SQLite WAL** persistence.

| Path | Owner / Mode | Purpose |
| :--- | :--- | :--- |
| `/opt/AetherFlow/releases/<epoch>` | `root:root` (`0755`; `root:aetherflow` from initial Setup/Bash fallback) | Immutable versioned release directories containing `aetherflow-api`, `bin/af`, `bin/speedtest-backend`, `bin/af-transcode`, `web/dist/`, `config/`, `packages/`, `deploy/`, `plugins/telemetry-inspector/`, `.version`, and `data-snapshot/`. |
| `/opt/AetherFlow/current` | Symlink | Atomic symlink pointing to the active `/opt/AetherFlow/releases/<epoch>` directory. |
| `/opt/AetherFlow/releases/.previous_release` | Regular file (`0644`) | Atomic `0644` text file storing the prior rollback-target `/opt/AetherFlow/releases/<epoch>` slot (`af-release` fails closed if it is a symlink; guarded by `.recovery_state.json`). |
| `/usr/local/bin/af` | `root:root` (`0755` wrapper script, or symlink when legacy wrapper is absent) | Installed CLI entrypoint delegating to `/opt/AetherFlow/current/bin/af` (with legacy `/opt/AetherFlow/current/af` and `af-*` fallback compatibility). |
| `/etc/aetherflow/aetherflow.env` | `root:aetherflow` (`0640` via Setup/`af-release`) or `root:root` (`0600` via `af provision`) | Protected environment file read by `systemd` PID 1 (`EnvironmentFile=`) containing `JWT_SECRET`, `AES_MASTER_KEY`, `AF_DB_PATH` / `DB_PATH` / `AETHERFLOW_DB_PATH`, and `ALLOWED_HOSTS`. Never overwritten by upgrades. |
| `/etc/aetherflow-transcode/transcode.env` | `root:af-transcode` (`0640` in `0755` dir) | Secret-free distributed transcode overrides loaded by `aetherflow-api`, `aetherflow-runner`, enabled apps (`jellyfin`, `af-silo`), and `af-transcode-worker` (automatically migrated from legacy `/etc/aetherflow/transcode.env` and `root:jellyfin` on self-update). |
| `/etc/aetherflow/log-retention.env` | `root:root` (`0644`) | Optional log-retention size/generation overrides (`AF_LOG_RETENTION_MAX_BYTES`, `AF_LOG_RETENTION_KEEP`) for `aetherflow-log-retention.service`. |
| `/install/` | `root:root` | Per-package state root holding `.af-version` markers, `.<app>.lock` install locks, `/install/.af-package-executor.flock` serialization lock, and app runtime files. |
| `/var/lib/aetherflow/aetherflow.sqlite` | `aetherflow:aetherflow` (`0640`) | Primary SQLite database in `WAL` mode under `StateDirectoryMode=0700` and `UMask=0027` (including `users`, `settings`, `revoked_tokens`, `admin_audit_log`, and metrics history). |
| `/run/aetherflow/runner.sock` | `root:aetherflow` (`0660`) | Unix domain socket for the privileged `aetherflow-runner.service` (`aetherflow-api runner`) daemon. |

---

## 2. Environment Variables

Configure core runtime variables in `/etc/aetherflow/aetherflow.env` (`0640 root:aetherflow` via `AetherFlow-Setup`/`af-release`, or `0600 root:root` via `af provision`); place transcode worker overrides in `/etc/aetherflow-transcode/transcode.env` (`0640 root:af-transcode`, migrated from `/etc/aetherflow/transcode.env` and `root:jellyfin` on self-update) and log retention bounds in `/etc/aetherflow/log-retention.env`.

### Core Required & Defaulted Variables

| Variable | Description | Validation & Fail-Closed Behavior |
| :--- | :--- | :--- |
| `JWT_SECRET` | **Required.** Session JWT signing secret | Must be at least 32 trimmed bytes with zero ASCII control characters. `aetherflow-api` (`validate_startup_jwt_secret`) fails closed at startup if invalid or unset. |
| `AES_MASTER_KEY` | **Required (`production`).** AES-256-GCM key for encrypted database secrets | Exactly 32 raw bytes, 64 hex characters (32 decoded bytes), or base64 decoding to 32 bytes. `af-db::init_aes_key` fails closed under `AETHERFLOW_ENV=production` / `release` when unset, and always stops initialization on invalid non-empty keys. |
| `ALLOWED_HOSTS` | **Required for non-loopback domains or IP literals.** Comma-separated allowlist of HTTP `Host` values | Validated by outer `host_validation_middleware` (`localhost,localhost:8080,127.0.0.1,127.0.0.1:8080,<your-domain-or-ip>`). Implicitly trusts canonical loopback (`127.0.0.0/8`, `::1`), `localhost`, `baseDomain`, enabled per-app domains, and authenticated `*.aether.local`; unlisted hostnames and non-loopback IP literals fail closed with HTTP `400 INVALID_HOST` before OIDC or SPA CSP runs. |
| `AF_DB_PATH` / `DB_PATH` / `AETHERFLOW_DB_PATH` | **Defaulted by units (`/var/lib/aetherflow/aetherflow.sqlite`).** Absolute SQLite DB path override | Conflicting non-empty overrides fail closed in process env/`--config`/isolated `--root` checks; `/etc/aetherflow/aetherflow.env` resolves `AF_DB_PATH` > `DB_PATH` > `AETHERFLOW_DB_PATH`. |

### Optional Runtime Variables

| Variable | Description | Default |
| :--- | :--- | :--- |
| `AF_MCBROWSER_ROOT` | Dedicated private directory for Native McBrowser storage | `/var/lib/aetherflow/mcbrowser` (`0700`) |
| `PORT` | TCP port for `aetherflow-api` | `8080` |
| `BIND_ADDR` | Bind address for the HTTP listener | Set `127.0.0.1` behind Apache2. The normal runtime fallback is `0.0.0.0`; isolated E2E mode uses loopback. |
| `ALLOWED_CORS_ORIGIN` | Comma-separated allowed CORS origins | Localhost origins (`http://localhost:3000/8080/$PORT`, `http://127.0.0.1:3000/8080/$PORT`) |
| `COOKIE_SECURE` | Set `Secure` attribute on auth cookies | `true` in production HTTPS deployments (fresh `af provision` and IP-only/`localhost`/`*.local` `AetherFlow-Setup` runs write `false` — verify `true` behind HTTPS) |
| `AETHERFLOW_RUNNER_SOCK` | Path to the privileged runner Unix socket | `/run/aetherflow/runner.sock` |
| `PRIVILEGED_RUNNER_ENABLED` | Enables privileged runner readiness probing alongside SQLite (`1`, `true`, `yes`, `on`, trimmed and case-insensitive) | `false` (`aetherflow-api.service` sets `true`) |
| `AF_GITHUB_TOKEN` | Optional token for API update checks and self-updates (falls back to `GITHUB_TOKEN`, `GH_TOKEN`). `af-runner` never writes tokens into `systemd-run --setenv` or `<unit>.conf`; instead, `af-release` and `deploy/release-manager.sh` read them directly from `/etc/aetherflow/aetherflow.env` into zeroizing, debug-redacted memory (unless `AETHERFLOW_SKIP_ENV_FILES=1`). | Unauthenticated public API requests |
| `TRUSTED_PROXIES` | Comma-separated proxy IPs or CIDRs whose forwarded IP/protocol headers (`X-Forwarded-For`, `X-Real-IP`, `X-Forwarded-Proto`) are trusted behind non-loopback reverse proxies | Loopback (`127.0.0.1`, `::1`) |
| `AF_TRANSCODE_ALLOWED_PEER_UIDS` | UID/username allowlist (`/etc/aetherflow-transcode/transcode.env`) gating `SO_PEERCRED` callers to `af-transcode-worker.service` (set `*` or `any` to rely on socket permissions alone; invalid entries fail closed) | Worker UID (`jellyfin`), `root` (`0`), `aetherflow` |

### Generating Cryptographic Secrets

```bash
# Generate JWT_SECRET (32 random bytes, hex-encoded = 64 characters)
openssl rand -hex 32

# Generate AES_MASTER_KEY (32 random bytes, base64-encoded)
openssl rand -base64 32
```

---

## 3. Systemd Units & Privilege Separation

AetherFlow v4.0.7 splits execution across hardened systemd units installed from `/opt/AetherFlow/current/deploy/systemd/`, paired with vendor hardening drop-ins (`/etc/systemd/system/aetherflow-{api,runner}.service.d/10-aetherflow-hardening.conf`):

1. **`aetherflow-api.service` (Unprivileged Control Plane)**
   - Runs as `User=aetherflow`, `Group=aetherflow`, `SupplementaryGroups=systemd-journal adm`.
   - `WorkingDirectory=/opt/AetherFlow/current`
   - `ExecStart=/opt/AetherFlow/current/aetherflow-api`
   - The packaged unit enables `NoNewPrivileges=yes`, `ProtectSystem=strict`, `ProtectHome=read-only`, `PrivateTmp=yes`, `ProtectControlGroups=yes`, `ProtectKernelTunables=yes`, `ProtectClock=yes`, `ProtectKernelLogs=yes`, `ProtectKernelModules=yes`, `LockPersonality=yes`, `RestrictNamespaces=yes`, `RestrictRealtime=yes`, `RestrictSUIDSGID=yes`, `SystemCallArchitectures=native`, `SystemCallFilter=@system-service` plus a second `SystemCallFilter=landlock_create_ruleset landlock_add_rule landlock_restrict_self seccomp` line for the FlowAI CLI sandbox (needed before systemd 257; add it by hand to units installed by older releases), `RestrictAddressFamilies=AF_UNIX AF_INET AF_INET6 AF_NETLINK`, `DevicePolicy=closed` (with `/dev/dri`, `char-drm`, `/dev/nvidiactl`, `/dev/nvidia0`, `/dev/nvidia-modeset`, `/dev/nvidia-uvm`), and `UMask=0027`.
   - `ReadWritePaths=/var/lib/aetherflow /var/log/aetherflow /run/aetherflow` plus optional `ReadWritePaths=-/srv -/mnt -/media -/data` and `ReadWritePaths=-/opt/AetherFlow/backend/data`.
2. **`aetherflow-runner.service` (Privileged Host Daemon)**
   - Runs `ExecStart=/opt/AetherFlow/current/aetherflow-api runner`.
   - Enforces `UMask=0077`, `PrivateTmp=yes`, `ProtectClock=yes`, `ProtectKernelLogs=yes`, `ProtectKernelModules=yes`, `ProtectControlGroups=yes`, `LockPersonality=yes`, `RestrictRealtime=yes`, `SystemCallArchitectures=native`, and `SystemCallFilter=~@clock @cpu-emulation @debug @module @obsolete @raw-io @reboot @swap`. `NoNewPrivileges=yes` and `RestrictSUIDSGID=yes` remain intentionally omitted because Marketplace installers drop privileges via Debian `sudo` 1.9+, which aborts when `PR_GET_NO_NEW_PRIVS` is set.
   - The daemon creates `/run/aetherflow/runner.sock` with mode `0660` (`root:aetherflow`) and authenticates peers via `SO_PEERCRED` + `/proc/<pid>/exe`; verify socket permissions (`ls -l /run/aetherflow/runner.sock`), unit hardening (`systemctl cat aetherflow-runner.service`), and live runner health (`sudo af health`) in [Section 5](#5-post-deployment-verification).
   - Executes strictly allowlisted package lifecycle, service control, quota, sandbox, backup/restore, isolated plugin, and self-update requests without exposing `sudo` or arbitrary shell execution to the `aetherflow` web user.
3. **`aetherflow-log-retention.{service,timer}` (Log Rotation)**
   - Per-minute timer (`OnBootSec=1min`, `OnUnitInactiveSec=1min`) and oneshot unit running `deploy/log-retention.py` (`UMask=0027`) with `AF_LOG_RETENTION_MAX_BYTES=10485760` (`10 MiB`) and `AF_LOG_RETENTION_KEEP=3` under `/var/log/aetherflow`.

> [!NOTE]
> `af-release` and `deploy/release-manager.sh` refresh `10-aetherflow-hardening.conf` during upgrades without overwriting `/etc/systemd/system/aetherflow-{api,runner}.service` (preserving custom `ReadWritePaths`). Because `10-aetherflow-hardening.conf` omits `ProtectSystem=strict`, `NoNewPrivileges=yes`, `RestrictSUIDSGID=yes`, `SystemCallFilter=@system-service`, `DevicePolicy=closed`, `EnvironmentFile=-/etc/aetherflow/aetherflow.env`, and `ReadWritePaths`, diff `.service` files against `/opt/AetherFlow/current/deploy/systemd/` across releases.

Verify unit configuration and sandbox paths before starting:

```bash
systemctl cat aetherflow-api.service | grep -E "WorkingDirectory|ExecStart|ProtectSystem|ReadWritePaths"
systemctl cat aetherflow-runner.service | grep -E "WorkingDirectory|ExecStart|SystemCallFilter"
```

> [!CAUTION]
> **Do Not Bind-Mount Shared Storage Beneath `mcbrowser/user-*`**: Never bind-mount shared host directories under `/var/lib/aetherflow/mcbrowser/user-*`. Even though `af-files` enforces `RESOLVE_NO_XDEV` / `st_dev` mount-boundary guards during recursive cleanup (skipping mountpoints and recording preserved paths in `admin_audit_log`), shared host media belongs under explicit `ReadWritePaths` / `AF_ALLOWED_FS_ROOTS`, never inside per-user McBrowser roots.

---

## 4. Deployment & Release Procedure

### Release & Self-Update Safety (`af-release` & `aetherflow-self-update-<command>-<channel>-<8hex>.service`)

- **Permission Normalization (`prepare_release_permissions`)**: CI release archives and `af-release` normalize directories to `0755`, clear group/other write bits on regular files (`(mode | 0o444) & !0o022`), and enforce `0755` on non-symlink files under `packages/system` and `packages/package/{install,remove}`.
- **Binary & Script Executables**: Normalization also covers `aetherflow-api`, `af`, `bin/af`, `speedtest-backend`, `bin/speedtest-backend`, `af-transcode`, `bin/af-transcode`, `deploy/{release-manager.sh,verify-provenance.py,log-retention.py}`, and `plugins/telemetry-inspector/backend/hooks/start.sh`, verifying service-user read/execute access before switching `/opt/AetherFlow/current`.
- **Transient Self-Updates**: Self-updates launch in a unique transient `aetherflow-self-update-<command>-<channel>-<8hex>.service` unit (`systemd-run --collect`) with `0600` job configuration and durable JSON receipts in `/run/aetherflow/.self-update-jobs/<unit>.json` (`tmpfs`, surviving service restarts and cleared on host reboot) so restarting `aetherflow-runner` and `aetherflow-api` never terminates the updater.
- Stable deployments resolve GitHub's public `/releases/latest` redirect when the REST API is rate-limited.
- API update checks share a 5-minute cache, cache transient failures for 1 minute, and honor `X-RateLimit-Reset` and `Retry-After` headers (`error: github_rate_limited`, `retryAt`).

### Binary Baseline & Reproducibility

- Prebuilt full control-plane release archives (`aetherflow-linux-amd64.tar.gz` and `aetherflow-linux-arm64.tar.gz`) must be built against the **Ubuntu 22.04 (`GLIBC 2.35`)** baseline (`.github/workflows/release.yml` and `.github/workflows/ci.yml`) so dynamically linked binaries run on every supported host (Debian 13+ and Ubuntu 24.04+). Ubuntu 22.04 is the build environment only, not a supported host. (`armv7` publishes standalone `speedtest-backend` binaries only; in `v4.0.3`, 32-bit ARM hosts lack prebuilt control-plane tarballs.)
- All release and source builds require a committed workspace `backend-rs/Cargo.lock` and compile with `--locked` (`cargo test --workspace --locked`, `cargo build --release --locked --bin aetherflow-api --bin af --bin speedtest-backend --bin af-transcode`).
- Release archives package `aetherflow-api`, `bin/af`, `bin/speedtest-backend`, and `bin/af-transcode`, external `web/dist/`, canonical `config/`, `packages/`, `deploy/`, `plugins/telemetry-inspector/`, and `.version`, accompanied by `SHA256SUMS` and GitHub Sigstore/SLSA build provenance attestations.

### Fresh Installation (`setup/AetherFlow-Setup`)

- By default, `setup/AetherFlow-Setup` pulls and verifies the prebuilt v4 release archive and `SHA256SUMS` manifest for the selected channel (`--channel stable|nightly`) without compiling from source on the target host.
- If archive download, SHA-256 verification, or tar preflight validation (which rejects symlinks, hardlinks, device nodes, absolute paths, and `..` traversal) fails, the installer **fails closed** and never falls back to an unverified download, a legacy `v3.x` tag, or an implicit source build.
- Building from source on a host requires explicit opt-in (`bash AetherFlow-Setup --from-source` or `AETHERFLOW_BUILD_FROM_SOURCE=1`) and a locked `backend-rs/Cargo.lock`.

### Step-by-Step Deployment

1. **Bootstrap & Configure Host**: On a fresh host, run `setup/AetherFlow-Setup` (or pass local `AETHERFLOW_PREBUILT_TARBALL` / `AETHERFLOW_PREBUILT_SHA256_FILE`), then verify all required variables (`JWT_SECRET >= 32` bytes, `AES_MASTER_KEY`, `ALLOWED_HOSTS`, `TRUSTED_PROXIES`, root-owned release `--config` (`AETHERFLOW_RELEASE_CONF`) and plugin dirs, and `/etc/aetherflow/transcode.env` `AF_TRANSCODE_ALLOWED_PEER_UIDS` when using peer transcode) with `/etc/aetherflow/aetherflow.env` at `0640 root:aetherflow` (or `0600 root:root`).
2. **Build or Pull a Verified Release**:

   Option A — build and deploy a local `dist/gold/<version>/` tarball (omits `.sigstore.json`, so pass `AETHERFLOW_SKIP_PROVENANCE_VERIFY=1` or `AETHERFLOW_PROVENANCE_BUNDLE_FILE`, plus `AETHERFLOW_RELEASE_TAG=<tag>` if `.version` differs; run `sudo af backup create` first). Pass `--unattended` and `AETHERFLOW_REBOOT=no` with `--repair build_modern boot`: `--repair` runs Setup's finalization routine (`_finished`, restarting `ssh`/`apache2`/`fail2ban`/`cron`/`php*-fpm` and running `systemctl reboot` if `reboot_after_install=yes` was saved in `/install/.aetherflow.conf`), neither refreshes `10-aetherflow-hardening.conf`, and `boot` probes `127.0.0.1:8080`.

   ```bash
   # Ensure pinned WASM build tools are installed, then package dist/gold/<version>/
   bash scripts/install_wasm_build_tools.sh --ensure
   bash scripts/build_gold.sh

   # Take a restore point, deploy onto an existing host (omit --repair on a fresh host),
   # and keep AETHERFLOW_REBOOT=no so _finished does not trigger systemctl reboot
   sudo af backup create
   sudo env AETHERFLOW_REBOOT=no \
     AETHERFLOW_PREBUILT_TARBALL=/path/to/aetherflow-linux-amd64.tar.gz \
     AETHERFLOW_PREBUILT_SHA256_FILE=/path/to/SHA256SUMS \
     AETHERFLOW_SKIP_PROVENANCE_VERIFY=1 \
     bash /opt/AetherFlow/setup/AetherFlow-Setup --unattended --repair build_modern boot
   curl -fsS http://127.0.0.1:8080/health/ready
   ```

   **OR** Option B — pull the published release directly from GitHub Releases (running this after Option A overwrites the local build):

   ```bash
   sudo af release deploy --local --channel stable
   ```

3. **Atomic Upgrades (`af release` / `deploy/release-manager.sh`)**:

   ```bash
   # Dry-run upgrade check against live database (read-only online backup into isolated sandbox)
   sudo af release deploy --local --channel nightly --dry-run

   # Live atomic upgrade
   sudo af release deploy --local --channel nightly
   ```

During every deployment:

1. **Lock Serialization**: Acquires `/opt/AetherFlow/releases/.release.lock` and the shared `/run/aetherflow/.snapshot.lock` (or an explicitly configured, protected maintenance-lock path). The runtime lock anchor is root-owned; the service-owned data directory is not repurposed as a root lock anchor.
2. **Stage 0 & 1**: Verifies `SHA256SUMS` and Sigstore/SLSA v1 build provenance, validates tar entries against symlink/traversal attacks, extracts into `/opt/AetherFlow/releases/<epoch>`, validates `web/dist` assets, and verifies `aetherflow` service-user read/execute access.
3. **Stage 1.5**: Captures a WAL-safe online SQLite backup (`sqlite3 --readonly .backup` / `rusqlite::backup::Backup`), verifies `PRAGMA integrity_check == ok`, and writes `data-snapshot/MANIFEST.sha256`.
4. **Stage 2 & 3 (Swap, Restart, Log Retention & Readiness)**:
   - Atomically swaps `/opt/AetherFlow/current` and updates `/usr/local/bin/af`.
   - Refreshes any existing `/usr/lib/aetherflow/transcode/ffmpeg` shim atomically, restarts `aetherflow-runner.service` and `aetherflow-api.service` first (required, plus `af-transcode-worker.service` if active; an enabled worker that is stopped or crash-looping is reset and restarted best-effort), then runs `/var/log/aetherflow` ownership setup, `aetherflow-log-retention.timer` enablement, and `aetherflow-log-retention.service` start best-effort (emitting structured `WARN` entries to `deploy.log` on failure without blocking Stage 3 cutover or Stage 4 rollback), and polls `http://127.0.0.1:8080/health/ready` (the default in `deploy/release-manager.conf`, `af-release`, and the standalone `deploy/release-manager.sh` fallback).
   - **Unified `aetherflow.env` Loading**: Both `af-release` and `deploy/release-manager.sh` load `HEALTH_ENDPOINT`, GitHub tokens (`AF_GITHUB_TOKEN` / `GITHUB_TOKEN` / `GH_TOKEN`), and root-only `AETHERFLOW_SKIP_PROVENANCE_VERIFY` from `/etc/aetherflow/aetherflow.env` (unless `AETHERFLOW_SKIP_ENV_FILES=1`) with precedence `process env > explicit --config > aetherflow.env > default-fallback --config > compiled default`.
   - **Readiness Gate Contract**: Any custom `HEALTH_ENDPOINT` override used for deployment must report full application readiness, while rollback preserves acceptance of older supported v4 readiness replies containing `{"status":"ready"}` or `{"status":"ok"}`.

---

## 5. Post-Deployment Verification

### Systemd Sandbox & Socket Permissions

Verify that `aetherflow-api.service` runs under `ProtectSystem=strict` and `aetherflow-runner.service` owns `/run/aetherflow/runner.sock`:

```bash
systemctl cat aetherflow-api.service | grep -E "ProtectSystem|StateDirectory|NoNewPrivileges"
ls -l /run/aetherflow/runner.sock
# Expected: srw-rw---- 1 root aetherflow ... /run/aetherflow/runner.sock
```

### Readiness and Dashboard Serving

*(Commands below use `jq` and `sqlite3`; install optional CLI tools with `sudo apt-get install -y jq sqlite3` if absent.)*

```bash
# 1. Deep readiness probe (verifies SQLite pool health and enabled privileged runner health)
curl -fsS http://127.0.0.1:8080/health/ready | jq
# Expected JSON: {"database":"ok","runner":"ok","redis":"disabled","status":"ready","uptime":"...","version":"v4.0.7"}

# 2. Verify the WASM dashboard entry point is served.
curl -fsSI http://127.0.0.1:8080/

# 3. Verify native CLI version, health (requires root/aetherflow for runner.sock SO_PEERCRED), and active release status.
af --version
sudo af health
sudo af release status
```

- `runner` reports `"ok"`, `"unreachable"`, or `"disabled"`. With `PRIVILEGED_RUNNER_ENABLED` set to a trimmed, case-insensitive `1`, `true`, `yes`, or `on` (set to `true` in `aetherflow-api.service`), SQLite and the runner socket (`/v1/health`) are checked concurrently under two-second budgets; with it unset or false, `runner` is `"disabled"` and SQLite alone determines readiness.
- If a required check fails, both `/health/ready` and `/api/v1/auth/ready` (`Cache-Control: no-store` on `200` and `503`) return HTTP `503` with `"status": "not_ready"`, while keeping `"database": "ok"` when only the runner is unreachable.

### Authentication & SQLite Token Revocation (`revoked_tokens`)

AetherFlow v4.0.7 persists revoked JWT `jti` identifiers in the SQLite `revoked_tokens` table (Redis is not required for session revocation).

```bash
# 1. Verify af-api rejects a spoofed Host header directly on loopback
#    (Sending a mismatched Host to HTTPS Apache2 triggers TLS SNI mismatch 421 or the default vhost)
curl -s -o /dev/null -w "%{http_code}\n" \
  -H "Host: evil.example.com" \
  http://127.0.0.1:8080/api/v1/public/marketplace
# Expected: 400

# 2. Verify unauthenticated access to protected routes is blocked
curl -s -o /dev/null -w "%{http_code}\n" \
  http://127.0.0.1:8080/api/v1/auth/settings
# Expected: 401

# 3. Verify logout records JWT revocation in SQLite revoked_tokens
sudo -u aetherflow sqlite3 /var/lib/aetherflow/aetherflow.sqlite \
  "SELECT COUNT(*) FROM revoked_tokens;"
```

### First-Admin Onboarding & JWT Session Revocation Lifecycle

On a fresh host where `users` is empty (and `AETHERFLOW_WEB_ADMIN_PASSWORD` was not passed to `AetherFlow-Setup`), `POST /api/v1/public/auth/setup` over Apache2 or any non-loopback address fails closed with HTTP `403 SETUP_TOKEN_REQUIRED` unless you pass the one-time `0600` bootstrap token from `/var/lib/aetherflow/.setup-bootstrap-token` (or `AETHERFLOW_SETUP_TOKEN`) via `setup_token` or `X-AetherFlow-Setup-Token`. Direct unproxied loopback (`127.0.0.1:8080`) requests bypass this token until the first admin exists.

```bash
# Create a private 0600 temporary cookie jar (never write session cookies to a predictable /tmp path)
COOKIE_JAR="$(umask 077 && mktemp)"
trap 'rm -f "$COOKIE_JAR"' EXIT

# 1. Login and capture the HttpOnly aetherflow_session cookie (for accounts without 2FA;
#    TOTP-enrolled accounts return requires_mfa + mfa_token for /api/v1/public/auth/mfa/verify)
curl -fsS -c "$COOKIE_JAR" -X POST \
  https://your-server/api/v1/public/auth/login \
  -H "Content-Type: application/json" \
  -d '{"username":"admin","password":"..."}' >/dev/null

# 2. Fetch a CSRF token and logout (records JTI in SQLite revoked_tokens)
CSRF=$(curl -fsS -b "$COOKIE_JAR" -c "$COOKIE_JAR" \
  https://your-server/api/v1/public/csrf-token | jq -r '.csrf_token')
curl -fsS -b "$COOKIE_JAR" -X POST \
  -H "X-CSRF-Token: $CSRF" \
  https://your-server/api/v1/auth/logout

# 3. Verify the revoked session cookie is immediately rejected
curl -s -o /dev/null -w "%{http_code}\n" \
  -b "$COOKIE_JAR" \
  https://your-server/api/v1/auth/settings
# Expected: 401
```

### Encryption at Rest (`enc:v1:`)

```bash
# Verify API keys are stored encrypted in SQLite (after configuring a Gemini API key in Settings)
sudo -u aetherflow sqlite3 /var/lib/aetherflow/aetherflow.sqlite \
  "SELECT gemini_api_key FROM settings WHERE id = 1;"
# Expected: enc:v1:<base64(nonce || ciphertext)> (never plaintext)
```

---

## 6. Rollback Plan

> [!CAUTION]
> Do **not** remove `AES_MASTER_KEY`, `JWT_SECRET`, or `ALLOWED_HOSTS`, and do **not** downgrade encryption or authentication to plaintext/fail-open modes. Preserve the original encryption key during rollback. In v4.0.7, `af-db::init_aes_key` fails closed whenever `AES_MASTER_KEY` is missing or malformed under `AETHERFLOW_ENV=production` / `AETHERFLOW_ENV=release`, and `af-api` (`validate_startup_jwt_secret`) fails closed at startup whenever `JWT_SECRET` is unset, contains control characters, or is shorter than `32` trimmed bytes. Always explicitly validate `/etc/aetherflow/aetherflow.env` before and after rollback.

If a deployment fails or breaks readiness, run an atomic Stage 4 rollback using `.previous_release` (`/opt/AetherFlow/releases/.previous_release`, the `0644` regular file storing the prior release slot path) with WAL-safe database integrity verification (`af release rollback --local` automatically reads custom `HEALTH_ENDPOINT` from `/etc/aetherflow/aetherflow.env`, and post-restart `aetherflow-log-retention.service` runs best-effort with structured `WARN` logging so log anomalies never block Stage 4 rollback recovery):

```bash
sudo af release rollback --local
sudo af release status
```

---

*Baseline checklist anchored 2026-11-03 (updated 2026-12-08 for AetherFlow v4.0.7)*
