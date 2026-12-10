# Upgrading Guide

This guide covers the release channels, atomic upgrade pipeline (`af-release`, transient `aetherflow-self-update-<command>-<channel>-<8hex>.service` units, and `deploy/release-manager.sh`), and rollback procedures for **AetherFlow v4.0.7**.

## Upgrade Channels

AetherFlow supports two release channels managed from **Settings → Updates** or via the unified `af` CLI (`sudo af release deploy --channel <channel>`):

| Channel | Source | Stability | Use Case |
| :--- | :--- | :--- | :--- |
| **Stable (`stable`)** | `master` / GitHub Releases | High | Production servers; SHA-256 and Sigstore/SLSA v1 provenance-verified Rust release bundles (`v4.0.x`). |
| **Nightly (`nightly`)** | `nightly` / versioned GitHub pre-releases | Rolling | Rolling v4 Rust control plane updates, new Marketplace apps, and early validation (`v4.0.7-nightly.<run>.<attempt>`). |

The experimental release track is retired. Existing `experimental` channel settings and CLI arguments alias to `nightly`; historical tags and releases remain available.

Changing the update channel in **Settings → Updates** does not deploy an update automatically until you click **Install update** or run `af release deploy`.

Nightly pre-releases use unique immutable tags such as `v4.0.7-nightly.85.1`, with the workflow run and attempt identifying the exact build and commit.

### Updating from the Dashboard

1. Open **Settings → Updates** (under **Server**), choose the release **channel (1)** (`stable` or `nightly`) and select **Save channel** in the **Release channel** panel footer if you changed it, click **Check for updates (2)**, and click **Install update (3)**.

   ![Step 1 — In Settings → Updates, select the release channel (1), check for updates (2), and click Install update (3)](assets/guides/self-update/01-system-updates.png)

2. Monitor the restart-surviving update status and durable receipt (`operationId`, `state`, `status`) until `aetherflow-api` reconnects on the target version.

   ![Step 2 — Track self-update progress and inspect the durable update receipt](assets/guides/self-update/02-progress.png)

> [!WARNING]
> **`v4.0.7` Nightly Comparison Caveat**: Update checks strip `-nightly.<run>.<attempt>` when comparing base versions, so any different tag sharing `v4.0.7` (including older nightlies) can appear available. Verify `<run>.<attempt>` is newer than your installed version before clicking **Install update**.

---

## Self-Update Architecture (`aetherflow-self-update-<command>-<channel>-<8hex>.service`)

When triggered from the Web UI or via runner-mediated CLI (`sudo af release deploy --channel <channel>`), `aetherflow-runner.service` launches each update inside a unique per-launch transient systemd unit (`aetherflow-self-update-<command>-<channel>-<8hex>.service` via `systemd-run --collect`) rather than running in-process:

1. **Caller-Restart Survival**: Because the updater runs in its own systemd unit, restarting `aetherflow-runner.service` and `aetherflow-api.service` during the release cutover never terminates the updater.
2. **Physical Binary Verification**: At startup, `aetherflow-api` captures its version from its physical executable path, and the release engine verifies both systemd units' actual running executable paths (`/proc/<pid>/exe`) against the candidate release before marking the deployment complete.
3. **Restart-Surviving Status**: Durable job receipts (`/run/aetherflow/.self-update-jobs/<unit>.json` on `tmpfs`, surviving service restarts and cleared on host reboot) and recovery state are exposed on `GET /api/v1/auth/system/update/status` and `GET /api/v1/admin/system/update/status` (returning `state`, `action`, `operationId`, `job_unit`, `active_job_unit`, `status`, `completed`, `success`, `error`, and `exit_code`; interrupted post-swap journals surface as `state: "interrupted"`, `status: "recovery_required"`) as well as `sudo af release status`.

See [Self-Update Lifecycle](./self-update.md) and [Rust Release Engine (`af-release`)](./rust-release-engine.md) for full details.

### v4.0.7 Upgrade Notes (from v4.0.4+)

- **Additive Database Migration 31:** first start creates SQLite `google_oauth_config` for UI-managed Google sign-in (**Settings → Single sign-on**, AES-256-GCM `enc:v1:` `client_secret` keyed by `AES_MASTER_KEY`). There are no breaking API or CLI changes since `v4.0.4`.
- **Restart `aetherflow-runner` with `aetherflow-api`:** Outline VPN access-key management (`Network → Outline`) and private-directory version receipt probes require the matching runner (`af release deploy` restarts both automatically).
- **Automatic Transcode Env Migration (`#15`):** hosts with distributed Jellyfin transcoding enabled automatically migrate legacy `/etc/aetherflow/transcode.env` to `/etc/aetherflow-transcode/transcode.env` (`0755` dir, `0640 root:jellyfin`, keeping `/etc/aetherflow` at `0750 root:aetherflow`) and reconcile managed `20-aetherflow-transcode.{conf,env}` drop-ins. Run `sudo af cluster diagnose <link>` afterward to confirm shim readability and whether an idle Jellyfin restart is pending.

### v4.0.2+ Pre-Upgrade Security Checklist

Before upgrading an existing host from `v3.2.x`, `v4.0.0`, or `v4.0.1` to `v4.0.7`, verify these fail-closed `v4.0.2+` hardening requirements (see [v4.0.2 Release Notes](./releases/v4.0.2.md)):

- **`JWT_SECRET` Length & Characters**: Must be at least 32 trimmed bytes with zero ASCII control characters or newlines; `aetherflow-api` fails closed at startup otherwise.
- **`AES_MASTER_KEY`**: Must be present and valid (32 raw bytes, 64-char hex, or Base64-encoded 32 bytes) when `AETHERFLOW_ENV` is `production` or `release`.
- **Root-Owned Configuration & Plugins**: `/etc/aetherflow/aetherflow.env` (and any `AETHERFLOW_RELEASE_CONF` `--config` file or production plugin directory) must be root-owned and not group/world-writable.
- **Reverse-Proxy & Distributed Transcoding**: Configure `TRUSTED_PROXIES` in `/etc/aetherflow/aetherflow.env` if terminating TLS behind a non-loopback proxy, and review `AF_TRANSCODE_ALLOWED_PEER_UIDS` in `/etc/aetherflow-transcode/transcode.env` (migrated automatically from `/etc/aetherflow/transcode.env` on self-update) if running distributed Jellyfin workers.

---

## Upgrading from v3.2.x to v4.0.x (Historical Cutover)

v4.0.7 replaces the legacy Go control plane with the 12-crate **Rust (`Axum` + `Tokio`)** workspace (`backend-rs`: `aetherflow-api`, `bin/af`, `bin/speedtest-backend`, and `bin/af-transcode`) paired with the external `web/dist` **Leptos WASM (`frontend-rs`)** dashboard. The updater swaps the complete release atomically, refreshes `/usr/lib/aetherflow/transcode/ffmpeg`, reconciles `/etc/aetherflow-transcode/transcode.env` and managed transcode drop-ins, restarts `af-transcode-worker.service` if it is active or enabled, and preserves the HTTP/WS API, `/run/aetherflow/runner.sock`, and SQLite data.

### Migration 26: Removal of Legacy Master/Worker Clustering

> [!WARNING]
> **Breaking change (Migration 26):** Upgrading from `v3.2.x` runs SQLite Migration 26, which permanently drops the legacy single-master clustering tables (`cluster_commands`, `cluster_enrollment_tokens`, `cluster_nodes`) and removes `CLUSTER_MODE`, `CLUSTER_PSK`, `CLUSTER_ALLOW_INSECURE_LOOPBACK`, `/api/v1/admin/cluster/*`, `/cluster/v1/*`, and the HTTP/2 gRPC `cluster.ClusterService` (`:50051`).

- **Pre-upgrade backup**: Before upgrading a host that previously used legacy clustering, create a WAL-safe backup via **Settings → Backups & restore** or `sudo af backup create` (never copy a live WAL-mode `.sqlite` file while `aetherflow-api.service` is running).
- **Rolling back across Migration 26**: Because Migration 26 drops legacy tables irreversibly, rolling back to a pre-Migration-26 schema requires a stopped-service restore from your pre-upgrade backup via `af backup restore <filename> --target-root /` (see [Backup & Staged Restore](./RUNBOOK.md#backup--staged-restore-af-host)).
- **Post-upgrade cutover**: Remove obsolete `CLUSTER_*` variables from `/etc/aetherflow/aetherflow.env` and re-pair your servers over the new `afpeer0` WireGuard mesh through **Cluster** (`/?tab=cluster`). See [Peer Clustering](./peer-clustering.md#migrating-from-legacy-masterworker-clustering).

### Live SQLite Database Path Resolution

Ensure `python3` and `openssl` are installed on the host before upgrading (required for Sigstore/SLSA provenance checks and release scripts). Both `af-release` and `deploy/release-manager.sh` resolve the live SQLite database in 4 tiers:

1. Deploy process environment / conf (`AF_DB_PATH`, `DB_PATH`, `AETHERFLOW_DB_PATH` — conflicting non-empty values always fail closed)
2. `/etc/aetherflow/aetherflow.env` (parsed safely, never sourced as shell code; fails closed on cross-key conflicts in isolated-root `--root <dir>` tests, while production hosts select the first non-empty key in `AF_DB_PATH` > `DB_PATH` > `AETHERFLOW_DB_PATH` order)
3. `systemctl show -p Environment aetherflow-api` (no cross-key conflict check)
4. Default fallback: `/var/lib/aetherflow/aetherflow.sqlite`

Before the atomic `/opt/AetherFlow/current` symlink swap, the release engine verifies `SHA256SUMS` and Sigstore + SLSA v1 build provenance (`verify_release_provenance`), captures a read-only online SQLite backup (`rusqlite::backup::Backup` / `sqlite3 --readonly .backup`) into `${RELEASE_DIR}/data-snapshot` (`0700`/`0600`), and verifies `PRAGMA integrity_check == "ok"` without checkpointing the live WAL.

- **Unified `aetherflow.env` Loading & `--local` Overrides**: `af-release` and `deploy/release-manager.sh` read `HEALTH_ENDPOINT`, GitHub tokens, and root-only `AETHERFLOW_SKIP_PROVENANCE_VERIFY=1` directly from `/etc/aetherflow/aetherflow.env` rather than runner-forwarded unit env (see [Self-Update Lifecycle](./self-update.md#launch-binary-resolution--execution-mechanics) for the full env precedence order). Pass one-off `--local` overrides via `sudo env <VAR>=<VALUE> af release ... --local` because `sudo` strips exported variables.

- **Upgrade Compatibility Notes (Ingress & Host Validation)**:
  - **IP-Only Hosts**: Because `host_validation_middleware` now implicitly trusts only canonical loopback IPs (`127.0.0.0/8`, `::1`), ensure your host's LAN/public IP is listed in `ALLOWED_HOSTS` inside `/etc/aetherflow/aetherflow.env` before upgrading if you access the dashboard directly by IP.
  - **`.aether.local` & ruTorrent**: All 11 gateway-protected apps (including `rutorrent` and `mopidy`) now require administrator authentication on `*.aether.local` by default (TOTP admins launch them without re-authenticating from `aetherflow.aether.local` via `aetherflow_local_app`); single-owner LAN hosts wanting passwordless RFC 1918/ULA access can set `AF_ALLOW_UNAUTH_LOCAL_LAN=1`. Updating the `rutorrent` package (`sudo af package update rutorrent`) automatically migrates legacy loopback `rutorrent.conf` Basic Auth to the internal proxy secret (`/etc/aetherflow/rutorrent-proxy-token.conf`) so external gateway SSO works without a `401` loop.

### Running an Upgrade or Rollback via CLI

Legacy **v3.2.x** hosts lack `af`, and pre-isolation Web UI updaters risk terminating mid-restart: run the initial cutover from standalone root `deploy/release-manager.sh` below (or an independent `systemd-run` unit). On **v4.0.0+** hosts, omitting `--local` dispatches through `aetherflow-runner.service`'s isolated transient systemd unit (`/v1/self-update`), while `--local` (also required on early pre-isolation `v4.0.x` hosts) runs `af-release` directly in the invoking root shell:

```bash
# v3.2.x initial jump (or shell release-manager escape hatch on v4.0.x)
sudo /opt/AetherFlow/current/deploy/release-manager.sh deploy --channel stable

# v4.0.x: deploy latest release directly in the invoking root shell (or on early pre-isolation v4.0.x)
sudo af release deploy --local --channel stable

# v4.0.x+: dispatch through the isolated runner transient unit
sudo af release deploy --channel stable

# Roll back to the previous known-good release (--channel is optional on rollback)
sudo af release rollback --local
```

If the post-swap `/health/ready` probe fails, the release engine restores `current` to `.previous_release`.

### SQLite Rollback Behavior

Both release engines keep a live database that passes `PRAGMA integrity_check`. This preserves writes made after the pre-swap snapshot. If the database is missing or damaged, the release engine verifies the recovery snapshot and stops database writers before restoring it.

`/health/ready` verifies SQLite connectivity (`SELECT 1 FROM users LIMIT 1`) and the privileged runner socket (`/v1/health`) when `PRIVILEGED_RUNNER_ENABLED=true` (broader multi-table health checks run on `/health`). Before rolling back across schema changes, confirm that the destination release can read the live schema. If the rollback requires an older schema, follow the [Staged Restore Procedure](./RUNBOOK.md#backup--staged-restore-af-host) with a compatible backup.

---

## Building & Deploying from Source

From the repository root, compile and package `aetherflow-api`, `bin/af`, `bin/speedtest-backend`, `bin/af-transcode`, external `web/dist`, and `SHA256SUMS` locally into `dist/gold/<version>/` (see [Testing & Verification — Prerequisites](./testing.md#prerequisites) for required Rust/system toolchains; the build scripts locate tools installed by `install_wasm_build_tools.sh --ensure` automatically with no manual `PATH` change unless invoking `trunk` directly):

```bash
# Ensure pinned WASM build tools are installed
bash scripts/install_wasm_build_tools.sh --ensure
# Build WASM, run the Rust workspace tests, and package into dist/gold/<version>/
bash scripts/build_gold.sh
```

Or step-by-step:

```bash
# 1. Build and stage the external dashboard into web/dist/
bash scripts/build_wasm_frontend.sh --stage
# 2. Build and package the native binaries with that staged dashboard
BUILD_FRONTEND=0 bash scripts/build_gold.sh
```

To deploy a custom or source-built release onto a target host (`af release deploy --local` pulls from GitHub Releases and does not accept a local tarball path):

- **From remote Git on a host with Rust & WASM toolchains**: run `sudo /opt/AetherFlow/current/deploy/release-manager.sh deploy --from-source --channel <stable|nightly>` (runs `git fetch` and checks out the selected channel branch inside `REPO_DIR`, defaulting to `/opt/AetherFlow`, then compiles Rust + WASM locally; it does not deploy uncommitted local edits).
- **From a locally packaged `dist/gold/<version>/` tarball**: Local `build_gold.sh` tarballs omit `.sigstore.json`, so pass `AETHERFLOW_SKIP_PROVENANCE_VERIFY=1` (or `AETHERFLOW_PROVENANCE_BUNDLE_FILE`), `AETHERFLOW_RELEASE_TAG=<tag>` if `.version` differs, and `sudo af backup create` first. Pass `AETHERFLOW_REBOOT=no` and `--unattended` with `--repair build_modern boot`: `--repair` runs Setup's finalization routine (`_finished`, restarting `ssh`/`apache2`/`fail2ban`/`cron`/`php*-fpm` and running `systemctl reboot` if `reboot_after_install=yes` was saved in `/install/.aetherflow.conf`), neither refreshes `10-aetherflow-hardening.conf`, and `boot` checks `127.0.0.1:8080`:

  ```bash
  sudo af backup create
  sudo env AETHERFLOW_REBOOT=no \
    AETHERFLOW_PREBUILT_TARBALL=/path/to/aetherflow-linux-amd64.tar.gz \
    AETHERFLOW_PREBUILT_SHA256_FILE=/path/to/SHA256SUMS \
    AETHERFLOW_SKIP_PROVENANCE_VERIFY=1 \
    bash /opt/AetherFlow/setup/AetherFlow-Setup --unattended --repair build_modern boot
  curl -fsS http://127.0.0.1:8080/health/ready
  ```

---

## FAQ: Upgrading

**Q: Will my installed Marketplace apps be affected during an AetherFlow update?**  
**A:** Installed application daemons continue running during an AetherFlow update because updates only swap `/opt/AetherFlow/current`, refresh `10-aetherflow-hardening.conf` drop-ins, and restart `aetherflow-runner.service` and `aetherflow-api.service` (Marketplace apps keep running in their own `systemd` units or shared `apache2`, experiencing only a brief proxy blip during API restart).

Note that `10-aetherflow-hardening.conf` omits `ProtectSystem=strict`, `NoNewPrivileges=yes`, `RestrictSUIDSGID=yes`, `SystemCallFilter=@system-service`, `DevicePolicy=closed`, `EnvironmentFile=-/etc/aetherflow/aetherflow.env`, and `ReadWritePaths` — those remain in base `/etc/systemd/system/aetherflow-{api,runner}.service`. Diff `.service` files periodically against `/opt/AetherFlow/current/deploy/systemd/`, and see [Jellyseerr / Seerr Upgrades](./seerr-upgrades.md).

**Q: FlowAI says a subscription CLI was refused because of the systemd system call filter. What changed?**  
**A:** FlowAI confines Claude Code, Codex and ACP agents with Landlock and seccomp. Before systemd 257, `SystemCallFilter=@system-service` does not include those calls, and a filtered call kills the process. Upgrades keep your existing `/etc/systemd/system/aetherflow-api.service`, so add the packaged allow line after the existing `SystemCallFilter=@system-service` line, then reload and restart:

```bash
sudo systemctl edit --full aetherflow-api.service
# add, after SystemCallFilter=@system-service:
# SystemCallFilter=landlock_create_ruleset landlock_add_rule landlock_restrict_self seccomp
sudo systemctl daemon-reload && sudo systemctl restart aetherflow-api.service
```

The API itself keeps running without the line: it probes the sandbox in a separate child process and refuses CLI providers with an error that names the missing line. See [FlowAI: OS sandbox](./flowai.md#os-sandbox).

**Q: Do I need to re-enroll 2FA or re-enter AI API keys after upgrading to v4.0.7?**  
**A:** TOTP secrets, user accounts, and `AES-256-GCM` encrypted credentials in SQLite (including UI-configured Google OAuth secrets in `google_oauth_config`) persist across `v3.2.x` -> `v4.0.7` upgrades while `AES_MASTER_KEY` and `JWT_SECRET` (`>= 32` trimmed bytes, no ASCII control chars) stay unchanged. Legacy unsalted 64-hex SHA-256 recovery codes from early v3 builds are rejected fail-closed (`$2b$`/`$2*` bcrypt and `sha256:v1:<salt>:<hash>` remain accepted): sign in with your authenticator app and regenerate codes via **Settings → Security & 2FA → Regenerate recovery codes** (`POST /api/v1/auth/user/2fa/recovery/regenerate`).

**Q: What happens to existing LibreSpeed BoltDB databases (`speedtest.db`) and result share links on upgrade?**  
**A:** LibreSpeed upgrades are triggered when you update the `librespeed` Marketplace package (`sudo af package update librespeed`, which runs `packages/package/install/installpackage-librespeed`), not automatically during a platform update:

- **BoltDB-to-SQLite Auto-Migration**: When `speedtest-backend` (`af-librespeed`) starts against a pre-v4 BoltDB `/opt/librespeed/speedtest.db` (or an un-imported `.bolt.bak` / `speedtest.bolt` archive), it atomically renames the active BoltDB file aside (`0600`), initializes a WAL-mode SQLite telemetry database (`0600`), and transactionally imports legacy rows (`telemetry_bolt_migrations` tracks completed imports so interrupted startups recover on next boot).
- **Local Binary Preference & Provenance**: `installpackage-librespeed` checks a trusted root-owned local binary first (`AF_SPEEDTEST_BACKEND_BIN`, `/opt/AetherFlow/current/bin/speedtest-backend`, `/opt/AetherFlow/current/speedtest-backend`, or `/usr/local/lib/aetherflow/speedtest-backend`), falling back to GitHub Release downloads with Sigstore SLSA provenance verification when absent.
- **Obfuscated Share IDs**: The installer migrates `idObfuscation_salt.bin` and enables `enable_id_obfuscation=true` when omitted (preserving explicit `false`). Legacy `/results?id=<id>` URLs resolve via `telemetry_legacy_raw_ids`, while new results emit obfuscated tokens.
- **External Path Migration**: If `settings.toml` previously pointed to an external SQLite/BoltDB file under `/var/lib/librespeed/`, `/srv/librespeed/`, `/var/opt/librespeed/`, `/opt/librespeed-*`, `/opt/librespeed_*`, or `/opt/librespeed.*`, `installpackage-librespeed` validates and migrates it into `/opt/librespeed/speedtest.db` (archiving any stale local file to `speedtest.db.pre-migrate.<ts>.bak`).
