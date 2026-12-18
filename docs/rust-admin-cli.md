# AetherFlow Unified Rust Administrative CLI (`af` / `af-cli`)

## Overview & Architectural Boundaries

`af-cli` (`backend-rs/crates/af-cli`, binary name `af`, library crate `af_cli`) provides a bounded, unified Rust administrative CLI and resumable provisioning foundation for AetherFlow's bare-metal `systemd` + `Apache2` control plane.

### Key Design Principles

1. **Runner-Mediated Privileged Operations (`AF_UNIX`)**:
   Package lifecycle (`install`, `reinstall`, `remove`, `update`, `cancel`), systemd service control (`start`, `stop`, `restart`, `reload`, `enable`, `disable`, `status`), disk quota enforcement (`setdisk` / `quota set`), systemd drop-in sandboxing (`sandbox apply`), local DNS reconciliation (`hosts`), read-only Peer Clustering live checks (`cluster diagnose` via `/v1/peer-network` and `/v1/peer-storage`), runner health probing (`health`), and background self-update triggers (`release deploy` / `rollback`) are dispatched over `/run/aetherflow/runner.sock` (`/v1/health`, `/v1/package`, `/v1/package/cancel`, `/v1/systemctl`, `/v1/quota`, `/v1/sandbox`, `/v1/hosts`, `/v1/peer-network`, `/v1/peer-storage`, `/v1/self-update`) using the canonical `af-models` wire structs.
2. **Shared Crate Logic**:
   - Quota block calculations reuse `af_runner::parse_quota_size_to_1k_blocks` and `af_runner::{SAFE_USERNAME, SAFE_QUOTA_SIZE}`.
   - Systemd drop-in rendering reuses `af_runner::render_systemd_sandbox_dropin` and `af_runner::get_runner_package_definition`.
   - Release status, deployment, rollback, slot cleanup, and systemd migration reuse `af_release::{ReleaseConfig, ReleaseEngine, ReleaseOptions, ReleaseChannel, ReleaseCommand, validate_self_update_request}`.
   - Host backup creation, inventory listing, SHA-256 sidecar verification, chunk splitting/assembly, preflight planning, and confirmed staged restore reuse `af_host`.
3. **Conservative Release & Restore Safety**:
   - Runtime production release/rollback execution defaults to the runner-mediated native Rust `af-release` transient systemd unit (`/v1/self-update` running `af [--root <root>] release deploy|rollback --channel <channel> --local --config <job_conf> --job-status-file <status_json> --job-unit <unit>`), with `AETHERFLOW_FORCE_BASH_RELEASE=1` (or `AETHERFLOW_RELEASE_ENGINE=bash`) available as an explicit escape hatch to `deploy/release-manager.sh`.
   - Unconfirmed live restore (`af backup restore` without `--confirm-destructive-restore` or `--dry-run`) fails closed with `ExitCode = 6`. See [Section 6 (`af backup`)](#6-host-backup--coordinated-staged-restore-af-backup) for full preflight, live restore, and overwrite flag rules.
4. **Resumable Provisioning Foundation (`STATE_VERSION=2`)**:
   - Implements persisted step completion (`/install/.aetherflow.state`), atomic key-value configuration (`/install/.aetherflow.conf`), crash-safe PID lockfile protection (`/run/aetherflow-setup.lock`), distro preflight checks, SHA-256 sidecar config overlays (`<target>.aetherflow-sha256` + `<target>.user-backup.<ts>`), and `--repair` / `--resume` / `--fresh` / `--dry-run`.
   - Enforces full ancestor symlink rejection (`ensure_no_symlink_ancestors`), exclusive unique sibling temporary files (`OpenOptions::create_new(true)` + `Uuid::new_v4()` + `sync_all()` before `fs::rename`), private `0600` permissions from inode creation time on state/secret/log files, and atomic hard-link/exclusive lockfile acquisition with stale-PID crash recovery.
   - `af provision` covers 14 foundation steps (with `bbr` network tuning delegating to `af_host::apply_network_tuning`), while `setup/AetherFlow-Setup` retains interactive `whiptail` prompts, APT repo setup, and Apache/TLS flows (see [Remaining Intentional Boundaries](#remaining-intentional-boundaries)).
   - **Never accepts arbitrary privileged commands or raw shell step strings.**

---

## Global Options & Exit Codes

### Global Flags

| Flag | Description |
| :--- | :--- |
| `--json` | Emit a structured JSON `CliResponseEnvelope` (`status`, `domain`, `action`, `exit_code`, `error_kind`, `message`, `data`) |
| `--socket <path>` | Override the privileged runner Unix socket path (default: `/run/aetherflow/runner.sock` or `AETHERFLOW_RUNNER_SOCK`) |
| `--root <dir>` | Override the filesystem root for isolated inspection, testing, backup preflight, or staging |
| `--dry-run`, `-n` | Validate arguments and compute execution plans without mutating live services or disk state |
| `-h`, `--help`, `af help [topic]` | Display general or topic-specific usage help; with `--json`, emit the structured capability catalog (`topic`, `binary`, `version`, `global_flags`, `commands`, `exit_codes`) |
| `-V`, `--version`, `af version` | Display binary version and target platform metadata |

### Deterministic Exit Codes (`CliExitCode`)

| Exit Code | Slug | Meaning |
| :--- | :--- | :--- |
| `0` | `ok` | Command succeeded |
| `2` | `usage_or_validation_error` | Invalid CLI syntax, unknown flag (except `af backup restore`, which skips unrecognized flags in `v4.0.3`), disallowed local override during runner dispatch, or rejected identifier/traversal/symlink input |
| `3` | `runner_ipc_failure` | Privileged runner socket unreachable, timed out, or returned an execution error |
| `4` | `preflight_or_integrity_failure` | Release/backup/provisioning preflight, lockfile contention, or SHA-256 integrity failure |
| `5` | `privilege_required` | Insufficient local privileges (`UID != 0`) when mutating system paths directly |
| `6` | `unsupported_operation` | Intentionally unsupported flow (e.g., unconfirmed live `af backup restore` without `--dry-run`, or no-arg interactive TUI) |
| `7` | `execution_failure` | Filesystem, SQLite, or runtime execution error |

---

## Command Reference

### 1. Legacy `packages/system/af` Shorthands & `af package`

Preserves supported non-interactive subcommands of `packages/system/af`. The legacy `autodl` (retired `autodl-irssi` package alias) lock-name mapping helper is retained, but package operations still require a current runner-catalog entry; absent packages are rejected rather than bypassing the allowlist. `af pkg` is accepted as an alias for `af package`, `af uninstall` for `af remove`, and `af package inspect` for `af package info` (short flags `-p` for `--port`, `-t` for `--target-version`, `-c` for `--channel`):

```bash
# Legacy top-level shorthands:
af install <pkg1> [pkg2...] [--port <port>] [--channel <stable|nightly>]
af reinstall <pkg1> [pkg2...] [--port <port>] [--channel <stable|nightly>]
af remove <pkg1> [pkg2...] [--purge]
af list [--installed]
af update [pkg] [--target-version <ver>] [--channel <stable|nightly>]
af upgrade [--channel <stable|nightly>]

# Structured subcommands:
af package install <pkg1> [pkg2...] [--port <port>] [--channel <stable|nightly>]
af package reinstall <pkg1> [pkg2...] [--port <port>] [--channel <stable|nightly>]
af package remove <pkg1> [pkg2...] [--purge]
af package update [pkg] [--target-version <ver>] [--channel <stable|nightly>]
af package upgrade [--channel <stable|nightly>]
af package list [--installed]
af package info <pkg>
af package cancel <pkg>
```

- **IPC Routes**: `POST /v1/package` (`PackageRunnerRequest`) and `POST /v1/package/cancel` (`SandboxRunnerRequest`). *(Note: `RunnerClientTransport::probe_package_version` targets `/v1/package/probe-version` on the client trait, though no `af package` CLI subcommand invokes it directly.)*
- **Verified Stream Protocol (`PackageStreamAccumulator`)**: Reads HTTP response frames incrementally via `http_body_util::BodyExt::frame` without buffering the full body in RAM using a 16 KiB carry buffer (`MAX_PACKAGE_STREAM_LINE_CARRY_BYTES`) and 512-line log ring (`MAX_RETAINED_PACKAGE_LOG_LINES`).
  - The accumulator prints `[PROGRESS:<pct>]` lines to `stdout` when `!global.json`, keeps `--json` output valid JSON, verifies matching `JOB_MARKER` (`__RUNNER_JOB__:<json>`) and `RECEIPT_MARKER` (`__RUNNER_LIFECYCLE__:<json>`, `status == "completed"`) frames in `finish_verified()`, and fails closed on `__RUNNER_EXIT_ERROR__:` or missing receipts.
- **Purge Ownership Safety & Version Discovery**: `af package remove --purge` invokes `af_runner::inspect_package_purge_state` and fails closed on `AmbiguousMarkerless` (a retained data directory lacking a verified ownership marker or user home ownership).
  - `af update <pkg>` resolves targets via `--target-version`, `AF_TARGET_VERSION` (forwarded as `expected_target_version`), SQLite `app_updates.latest_version`, or upstream probes (`github`, `github_release`, `git_tags`, `pypi`, `git`, `apt`, `pinned`), and forwards `RCLONE_API_PORT` for `rclone` (default `5572`).
  - Arbitrary other caller shell variables (`AF_APACHE_LISTEN_ALL`, `AF_TAILSCALE_AUTHKEY`, etc.) are **not** forwarded over `/run/aetherflow/runner.sock` and must live in `aetherflow-runner.service`'s environment.
- **Per-app update channels** (see [Update channels](marketplace.md#update-channels)): with a package name, `--channel` selects that app's Stable/Nightly track, not the AetherFlow release channel.
  - `install --channel <ch>` installs that track and, on success, saves it as the app's selected channel.
  - `reinstall` always reinstalls the channel the installed build came from; a `--channel` that differs from it is refused.
  - `update <pkg>` installs the app's selected channel; a `--channel` that differs from the selection is refused. When the selected channel differs from the installed build's channel, the update runs only if the latest update check (`app_updates`) offers it, and only to exactly that version, so the CLI never downgrades.
- **Rust Package Executor Gate**: In `af-runner`, native Rust package execution is **disabled by default** unless `AETHERFLOW_ENABLE_RUST_PACKAGES=1` is set in the runner environment; `af-cli` never sets or enables that gate automatically. On `af update` / `af upgrade`, omitting `--channel` unconditionally defaults to `stable` without reading `RELEASE_CHANNEL` (unlike `af release deploy`, which honors `RELEASE_CHANNEL`).

### 2. Systemd Service Control (`af service`)

Aliases: `af svc`, `af systemctl`.

```bash
af service <start|stop|restart|reload|enable|disable|status> <service_name>
```

- **IPC Route**: `POST /v1/systemctl` (`SystemctlRequest`).
- **Validation**: Enforces `af_runner::SAFE_SERVICE_NAME` and the 7 allowlisted `systemctl` actions.

### 3. User Disk Quota Management (`af quota` / `af setdisk`)

```bash
af quota set <username> <size>
af setdisk <username> <size>
af quota check-size <size>    # alias: af quota parse <size>
```

- **IPC Route**: `POST /v1/quota` (`QuotaRunnerRequest`).
- **Validation & Size Units**: Reuses `af_runner::SAFE_USERNAME`, `af_runner::SAFE_QUOTA_SIZE`, and `af_runner::parse_quota_size_to_1k_blocks` (`Option<(u64, u64)>`). Bare numeric `<size>` values are interpreted as bytes (rounded up to 1 KiB blocks), optional suffixes `K`/`M`/`G`/`T`/`P`/`E` (with optional `B`, e.g., `50G` or `50GB`) use binary powers of `1024`, and `0` clears/removes the limit (`0` 1 KiB blocks via `setquota`).

### 4. Systemd Drop-In Sandboxing (`af sandbox`)

```bash
af sandbox apply <package>
af sandbox render <package> [--user <username>]   # subcommand alias: preview; short flag: -u for --user
```

- **IPC Route**: `POST /v1/sandbox` (`SandboxRunnerRequest`) for `apply`; in-process `af_runner::render_systemd_sandbox_dropin` for `render`.

### 5. Release Lifecycle & Self-Update (`af release`)

Top-level alias: `af self-update` (short flag `-c` for `--channel`).

```bash
af release status [--config <path>]
af release deploy [--channel <stable|nightly>] [--via-runner | --local | --direct-engine] [--offline --dry-run] [--from-source] [--keep-releases <n>] [--config <path>] [--job-status-file <path>] [--job-unit <unit>]
af release rollback [--channel <stable|nightly>] [--via-runner | --local | --direct-engine] [--config <path>] [--job-status-file <path>] [--job-unit <unit>]
af release cleanup [--keep-releases <n>] [--config <path>]
af release migrate-systemd [--config <path>]
```

- By default (`ReleaseDispatchMode::RunnerSocket`, or explicitly `--via-runner`), `deploy` and `rollback` dispatch `SelfUpdateRequest` to `/v1/self-update` on `af-runner`, which launches a transient systemd unit (`aetherflow-self-update-<command>-<channel>-<8hex>.service`) executing `af release <command> --local` by default (or `deploy/release-manager.sh` when `AETHERFLOW_FORCE_BASH_RELEASE=1` or `AETHERFLOW_RELEASE_ENGINE=bash` is set); omitting `--channel` defaults to config `RELEASE_CHANNEL` (or `stable`). Passing local overrides (`--root`, `--config`, `--keep-releases`, `--job-status-file`, `--job-unit`, `AETHERFLOW_RELEASE_ROOT`, or `AETHERFLOW_RELEASE_CONF`) in runner-socket mode without `--local` is rejected with `CliError::Validation` (exit code `2`).
- Passing `--local` or `--direct-engine` switches to direct in-process `af_release::ReleaseEngine` execution, loading configuration via `ReleaseConfig::load_for_root_from_process_env` (and honoring `AETHERFLOW_SELF_UPDATE_STATUS_FILE` / `AETHERFLOW_SELF_UPDATE_JOB_UNIT`). Passing `--offline` requires `--dry-run` (fails closed otherwise), and `--from-source` is intentionally rejected by `af_release::ReleaseEngine` with `ExitCode::ConfigurationOrUsageError` (`4`, remapped to `CliExitCode` `2`; run `deploy/release-manager.sh --from-source` directly for source builds — see [Rust Release Engine](./rust-release-engine.md#intentional-boundary---from-source-fallback-mode)).

### 6. Host Backup & Coordinated Staged Restore (`af backup`)

Subcommand aliases: `ls` (`list`), `plan-restore` / `preflight` (`restore-preflight`), `recover` (`recover-interrupted`), `rm` (`delete`), `registry` (`ownership`). Mutating backup subcommands acquire `HostMaintenanceLockGuard` with a 30-second lock timeout.

```bash
af backup create [--archive | --sqlite-only | --db-only] [--backup-dir <dir>] [--db-path <file>] [--app-version <ver>] [--timestamp <slug>] [--chunk-size <size>] [--trusted-sqlite-uid <uid>] [--trusted-sqlite-gid <gid>] [--operator-privileged]
af backup list [--backup-dir <dir>]
af backup verify <filename> [--backup-dir <dir>] [--trusted-sqlite-uid <uid>]
af backup restore-preflight <filename> --target-root <staging_dir> [--backup-dir <dir>] [--host-version <ver>] [--max-sqlite-user-version <n>] [--trusted-sqlite-uid <uid>] [--allow-overwrite | --allow-staging-overwrite]
af backup restore <filename> --target-root <staging_dir> --confirm-destructive-restore [--backup-dir <dir>] [--allow-overwrite | --allow-staging-overwrite] [--trusted-sqlite-uid <uid>] [--trusted-sqlite-gid <gid>] [--operator-privileged]
af backup recover-interrupted [--target-root <dir>] [--backup-dir <dir>] [--trusted-sqlite-uid <uid>] [--trusted-sqlite-gid <gid>] [--operator-privileged]
af backup delete <filename> [--backup-dir <dir>] [--operator-privileged]
af backup prune [--backup-dir <dir>] [--max-retained <n>] [--retention-days <days>] [--operator-privileged]   # defaults: max-retained=10, retention-days=7
af backup chunk <filename> [(--size | --chunk-size) <size>] [--backup-dir <dir>] [--operator-privileged]   # default chunk size: 50 MiB
af backup assemble (--output | -o) <filename> --sha256 <hex> <chunk1> [chunk2...] [--backup-dir <dir>] [--operator-privileged]
af backup ownership
```

- **Defaults & Parser Behavior**: `af backup create` defaults to `--archive` (`--db-only` aliases `--sqlite-only`) and unchunked output (`--chunk-size` omitted); `--backup-dir` resolves via `AETHERFLOW_BACKUP_DIR`, `<active_db_dir>/backups` (`AF_DB_PATH`/`DATA_DIR`), or `/var/lib/aetherflow/backups` (`AF_BACKUP_DIR` is ignored).
  - Subcommands taking `<filename>` require a bare basename matching `^[a-zA-Z0-9][a-zA-Z0-9._-]{0,191}$` (no `/`, `..`, or path separators). `--trusted-sqlite-gid` on `create` is parsed and ignored; `v4.0.3` `af backup restore` skips unknown flags instead of exiting `2` and defaults omitted `<filename>` to `"unspecified"`.
- **System Backup Privilege Flag (`--operator-privileged`)**: Authorizes local non-root backup operations targeting system directories (`/var/lib/aetherflow`, `/etc`, `/opt`) without `--root` or `--dry-run` (non-root callers without `--operator-privileged`, `--root`, or `--dry-run` fail with `CliError::PrivilegeRequired`).
- **Non-Destructive Restore Preflight (`restore-preflight`)**: Validates `.sha256` sidecars, `.manifest.json` schema/semver compatibility (against the dynamically resolved runtime host version unless `--host-version` is passed), tar entry headers (rejecting `..`, rooted paths, and symlinks/hardlinks), and destination collisions under `--target-root` (alias `--staging-dir`; pass `--allow-overwrite` or `--allow-staging-overwrite` when preflighting against existing targets) without writing to disk or stopping services, returning a `RestorePlan`. By contrast, `af backup restore --dry-run` only confirms `<filename>` and `<filename>.manifest.json` exist as regular files without running preflight or manifest validation.
- **Confirmed Staged Restore (`restore --target-root <dir> --confirm-destructive-restore`)**: Invokes `af_host::execute_staged_restore` (aliases `--staging-dir`, `--confirm`; pass `--allow-overwrite` over an existing live root `/`). Calling live `af backup restore` without `--confirm-destructive-restore` or `--dry-run` fails closed with `HostBackupError::DestructiveRestoreUnsupported` (exit code `6`).
  - **Quiescence & Provenance**: `CommandQuiescenceController` stops/restarts services only when restoring or recovering live `/`, system-scoped paths, or the live `AF_DB_PATH`; isolated staging uses `NoopQuiescenceController`. A `.restore-provenance` crash-recovery journal protects the install, and live `/` restores allowlist `/var/lib/aetherflow/.master.creds` and `/var/lib/aetherflow/oidc_rsa.pem` (`0600` clamped; see [Rust Host Management](./rust-host-management.md)).
  - **Ownership Resolution**: For `SqliteSnapshot` entries and root-restored `.master.creds`/`oidc_rsa.pem`, ownership prefers explicit `--trusted-sqlite-uid`/`--trusted-sqlite-gid` (or `AETHERFLOW_TRUSTED_SQLITE_*` / `AETHERFLOW_SQLITE_*` — never auto-resolved from `aetherflow:aetherflow` by `af-cli`) before backup manifest -> tar header -> existing destination owner -> invoking process EUID/EGID (`root:root` when run as root). Regular files follow manifest -> tar header -> existing destination owner -> invoking EUID/EGID; pass `--trusted-sqlite-uid $(id -u aetherflow) --trusted-sqlite-gid $(id -g aetherflow)` when restoring onto a clean `/` or across hosts with differing UIDs, and verify target ownership post-restore.

### 7. Host Maintenance Utilities (`af maintenance` & Top-Level Aliases)

Additional aliases: `af af-tune`, `af af-sentinel`, `af clean-log`, `af maintenance clean-log`, `af maintenance registry`.

```bash
af maintenance tune [--root <path>] [--dry-run]
af tune [--root <path>] [--dry-run]

af maintenance sentinel [--log-path <path> | --file <path>] [--threshold <n>]
af sentinel [--log-path <path> | --file <path>] [--threshold <n>]

af maintenance clean-logs [--root <path>] [--max-size <bytes> | --size <bytes>] [--dry-run]
af clean-logs [--root <path>] [--max-size <bytes> | --size <bytes>] [--dry-run]

af maintenance showspace [--root <path>] [--user <user>]
af showspace [--root <path>] [--user <user>]

af maintenance ownership
```

- `tune`, `sentinel`, `clean-logs`, and `showspace` delegate directly to `af_host::maintenance`: `tune` (`apply_network_tuning`, applying BBR/`fq` and `64 MiB` socket sysctls), `sentinel` (`sentinel_scan_auth_log`, scanning `/var/log/auth.log` for SSH brute-force offenders), `clean-logs` (`clean_system_logs`, truncating oversized `.log` files under `/var/log` and the legacy pre-v4 installer lock directory `/srv/aetherflow/lock`), and `showspace` (`inspect_home_disk_space`, reporting per-user `/home` usage). `ownership` calls `af_host::maintenance_helper_ownership_registry()`, printing the 9-entry legacy `packages/system/*` crate-ownership table (shared with `af backup ownership`).

### 8. Runner Health & Local DNS Reconciliation (`af health` & `af hosts`)

Aliases: `af ping` / `af status` (for `af health`); `af dns` (for `af hosts`).

```bash
af health

af hosts update <ip> <domain1> [domain2...]
af hosts remove <domain1> [domain2...]
af hosts reconcile [ip] [domain1...]
```

- `af health` probes `/v1/health` over `/run/aetherflow/runner.sock`.
- `af hosts` dispatches `/v1/hosts` requests to manage `/etc/hosts`, `dnsmasq` (`/etc/dnsmasq.d`), Pi-hole, and AdGuard Home local DNS mappings: `update` adds or refreshes only the named `<domain...>` entries, whereas `reconcile` replaces all AetherFlow-managed entries with the supplied authoritative domain set (default IP `127.0.0.1`; omitting domains clears managed entries).

### 9. Resumable Bare-Metal Provisioning Foundation (`af provision`)

Aliases: `af setup` (for `af provision`), `af provision steps` (for `list-steps`), `af provision resume` (for `run --resume`), `--step` / `-s`, `--source` / `--target` (on `overlay-config`), and `--yes` (on `reset`).

```bash
af provision preflight [--os-release <path>] [--require-root]
af provision status
af provision list-steps
af provision run [<step1> ...] [--fresh | --resume] [--no-root-check]
af provision repair <step1> [step2...] [--no-root-check]
af provision overlay-config <source> <target> [--force]
af provision reset --confirm
```

- **14 Rust-Native Foundation Steps**: Running `af provision run` without explicit step names executes only the **6** default foundation steps (`checkroot`, `logcheck`, `checkkernel`, `makedirs`, `boot`, `harden_perms`); the other **8** Rust-native steps run only when explicitly named (`bashrc`, `hostname`, `locale`, `skel`, `apachesudo`, `build_modern`, `perms`, `bbr`).
  - `--resume` is the default state behavior (steps already recorded in `/install/.aetherflow.state` `# STATE_VERSION=2` are skipped); `--fresh` reinitializes state before execution.
  - Explicit step actions: `bashrc` (`/root/.bashrc` `0640` + `/usr/local/bin` `PATH`), `hostname` (sets system hostname and records `HOSTNAME_CONFIGURED='true'` in `/install/.aetherflow.conf`), `locale` (`/etc/default/locale` UTF-8), `skel` (`/etc/skel` directories), `apachesudo` (purges legacy sudoers), `build_modern` (seeds `/etc/aetherflow/aetherflow.env`), `perms` (`/etc/aetherflow/aetherflow.env` `0600` + `/var/lib/aetherflow` `0700`), `bbr` (sysctl tuning).
- **Safe Config Overlay**: `af provision overlay-config` tracks stock SHA-256 digests in `<target>.aetherflow-sha256` and backs up operator-modified files to `<target>.user-backup.<timestamp>` (`0600`) before applying updates.

> [!WARNING]
> **Production Env Defaults in `af provision`**: Fresh `af provision` generation of `/etc/aetherflow/aetherflow.env` (`build_modern`) writes `BIND_ADDR=0.0.0.0` and `COOKIE_SECURE=false` and tightens existing `0640` env files to `0600`. On production hosts behind Apache2 HTTPS, verify `BIND_ADDR=127.0.0.1` and `COOKIE_SECURE=true` before starting `aetherflow-api.service`.

### 10. Read-Only Peer Clustering Diagnostics (`af cluster`)

```bash
af cluster diagnose <link-id-or-name> [--db <path>] [--json] [--socket <path>] [--root <dir>] [--dry-run]
```

Inspects read-only Peer Clustering state for a peer link matched by exact `id`, exact `name`, or case-insensitive `name` (see [Peer Clustering Operator Guide](./peer-clustering.md#cli-diagnostics-af-cluster-diagnose)):

- **Flags**:
  - `--db <path>`: Override the SQLite database path (defaults via `af_models` DB path helpers: `AF_DB_PATH`, `DB_PATH`, `AETHERFLOW_DB_PATH`, `DATA_DIR`/`STATE_DIRECTORY`, env files, or `/var/lib/aetherflow/aetherflow.sqlite` under `--root`).
  - Global flags `--json`, `--socket <path>` (default `/run/aetherflow/runner.sock`), `--root <dir>`, and `--dry-run` (`-n`, prints resolved database and socket paths without opening SQLite or contacting the runner).
- **Read-Only SQLite & Isolated-Root Confinement**: Opens SQLite strictly read-only (`SQLITE_OPEN_READ_ONLY | SQLITE_OPEN_NO_MUTEX`, 3-second busy timeout) and validates `--db` and resolved DB paths against `--root` via `af_models` isolated-root helpers whenever an isolated root is active.
- **Report Sections (`ClusterDiagnoseReport`)**:
  - **Link health (`link`)**: Exposes canonical public `state` (`pending` / `active` / `down` / `revoked`) alongside durable `internal_state` and affirmative WireGuard ownership flag `wg_peer_owned`, plus tunnel IP, endpoint, `wg_port`, `peer_version`, `peer_protocol`, `capabilities`, `rtt_ms`, `last_ok_at`, `last_error`, and `consecutive_failures`.
  - **WireGuard status (`wireguard`)**: Queries live `afpeer0` interface/service state, peer handshake age, and RX/TX counters via `/v1/peer-network`.
  - **Canonical grant summaries (`grants`)**: Reports `inbound` (`peer_grants`, access **this server → peer**) and `outbound` (`peer_received_grants`, access **peer → this server**) with all token hashes, credential IDs, pairing strings, and keys redacted.
  - **Exports & mounts (`exports`, `mounts`)**: Lists configured NFS exports and mounts. Live `/v1/peer-storage` `MountStatus` and `ProbeSentinel` probes run **only** on rows where `purpose == "media"`; `transcode` and `transcode_bind` rows skip storage probes and report `probe: null` with an explicit `probe_skipped_reason`.
  - **Transcode worker (`transcode_worker`)**: Shows worker configuration, enabled state, weight, `max_jobs`, FFmpeg version, encoders, render node, `parity_ok`/`parity_error`, and up to 10 recent transcode jobs.
  - **Audit trail (`audit`)**: Includes up to 20 most recent redacted audit entries related to the peer link or its grants.

### 11. Read-Only Host Inspection (`af inspect`) & Capability Catalog (`af help --json`)

```bash
af inspect [--section <s1[,s2...]>] [--db <path>] [--json] [--socket <path>] [--root <dir>] [--dry-run]
af help [topic] --json
```

#### `af inspect`

Collects a bounded, machine-readable read-only snapshot (`HostInspectReport`, `schema_version: 1`) across 7 canonical sections (`host`, `services`, `packages`, `cluster`, `actions`, `flowai`, `backups`), designed for operators and automation wrappers:

- **Section Filtering**: Repeat `--section` / `-s` and/or pass comma-separated values (e.g., `af inspect --section host,actions` or `af inspect -s host -s flowai`). Omitting `--section` runs all 7 sections in canonical order. Unknown or empty section names fail validation with exit code `2`.
- **Per-Section Partial Degradation**: Each requested section is returned inside an `InspectSection<T>` envelope (`status`: `"ok" | "degraded" | "unavailable" | "skipped"`, optional redacted `reason`, optional typed `data`). Runner socket `EACCES`/offline errors or missing/unreadable SQLite databases degrade only the affected sections instead of failing the entire command (exit code remains `0`).
- **Concise `--json` Envelope Message**: When `--json` is set, `CliResponseEnvelope.message` is a single-line summary (e.g., `"Host inspection complete: 7/7 ok"` or `"Host inspection complete: 2/7 ok, 1 degraded, 4 unavailable"`), while human mode prints a structured multi-section summary.
- **Symlink-Safe `--root` Enforcement**: When `--root` (or an isolated root) is active, `--db` and resolved DB paths are validated with `af_models::validate_path_within_isolated_root`, `ensure_no_symlink_ancestors`, and an explicit leaf `fs::symlink_metadata` non-symlink check before opening SQLite; symlink escapes and out-of-root paths fail closed with exit code `2`.
- **WAL Sidecar Note & `--dry-run`**: Live read-only SQLite inspection (`SQLITE_OPEN_READ_ONLY`) of a WAL-mode database may create or update `-shm`/`-wal` sidecar files; every report includes an explicit `wal_sidecar_note`. Passing `--dry-run` validates and resolves `--db` and `--socket` paths without opening SQLite (zero `-shm`/`-wal` creation) and without contacting the runner socket.
- **Untrusted Free-Text, Log & Secret Omission**:
  - `services`: Probes active core units (`aetherflow-api`, `aetherflow-runner`, `apache2`) via `/v1/systemctl` `status`, extracting only a redacted, truncated single-line status (`Active:` summary) with **no raw journal dumps** (excluding the disabled legacy `aetherflow-frontend.service` so current v4 hosts do not report false `degraded` status). There is intentionally **no `af logs` command**.
  - `cluster`: Reports only `{ id, name, state, internal_state, wg_peer_owned, rtt_ms, consecutive_failures }` plus WireGuard `afpeer0` interface/peer count summary — strictly omitting `last_error`, audit `detail`, tokens, and keys.
  - `actions`: Reports pending approval-gate counts and up to 50 pending items containing only `{ id, classification, source, action, status, created_at }` — explicitly omitting untrusted free-text `reason` and `execution_log`.
  - `flowai`: Dynamically inspects `settings` (`id = 1`) via `PRAGMA table_info(settings)` so minimal/older schemas never fail, reporting provider/model/CLI flags and boolean `api_keys_configured` (`gemini`, `openai`, `anthropic`) inferred strictly from non-empty / `enc:v1:` payload presence without ever loading `AES_MASTER_KEY` or decrypting/returning key values.
  - `packages` & `backups`: Reuse `af-cli`'s package lockfile discovery (`catalog_count`, `installed_count`, sorted `installed_ids`, retained/legacy receipt counts) and `af_host::list_backup_inventory` (`backup_dir`, `count`, `latest`).
  - Shared redaction (`af_cli::redact`) scrubs emails (preserving systemd template unit names such as `wg-quick@afpeer0.service` and `user@1000.service`), provider API key prefixes (`sk-…`, `AIza…`, `gh[pousr]_…`), WireGuard keys, `afpair1:` strings, Bearer tokens, KV secrets, and 64+ char hex digests from diagnostic errors and summaries.

#### `af help [topic] --json` Capability Catalog

Passing `--json` to `af help` or `af help <topic>` populates `CliResponseEnvelope.data` with a deterministic capability catalog:

- `topic`, `binary` (`"af"`), and `version` (`env!("CARGO_PKG_VERSION")`)
- `global_flags`: Structured definitions for `--json`, `--socket`, `--root`, `--dry-run`/`-n`, `-h`/`--help`, and `-V`/`--version`
- `commands`: Structured domain list (all domains for `general`, or filtered to `<topic>` such as `af help inspect --json`), each with `domain`, `aliases`, `summary`, `read_only`, `mutates_host`, and `subcommands`
- `exit_codes`: Complete list of every `CliExitCode` variant (`code`, `slug`, `meaning`)

---

## Remaining Intentional Boundaries

1. **Interactive `whiptail` TUI (`af` with no arguments)**:
   Calling `af` without arguments returns `CliExitCode::UnsupportedOperation` (`6`). Interactive dialog menus remain in `packages/system/af` and `setup/AetherFlow-Setup`.
2. **Interactive Shell Bootstrap (`setup/AetherFlow-Setup`)**:
   Rust implements 14 of the 34 canonical steps in `af_cli::provision::CANONICAL_ALL_STEPS`; Bash retains the 20 interactive/repository/Apache/TLS/FFmpeg steps (including `repos`, `updates`, `depends`, `apacheconf`, `fix_cert`, `installftpd`, and `ffmpeg`) in `setup/modules/`.
3. **Unconfirmed Live Root Restore**:
   Live `af backup restore` refuses unconfirmed non-dry-run invocations (`DestructiveRestoreUnsupported`, exit code `6`); see [Section 6](#6-host-backup--coordinated-staged-restore-af-backup).
4. **No Raw Log Streaming (`af logs` Omitted)**:
   Raw journal/log dumping is intentionally excluded from `af` to prevent prompt-injection and credential-leakage exposure in automated workflows.

---

## Isolated Linux Validation

`cargo test --manifest-path backend-rs/Cargo.toml -p af-cli --locked` validates CLI parsing, runner IPC requests, incremental progress streaming, backup/staged-restore commands, maintenance commands (`tune`, `sentinel`, `clean-logs`, `showspace`), hosts reconciliation, read-only `af cluster diagnose` and `af inspect` reporting (including partial degradation, WAL dry-run safety, symlink confinement, and redaction), `af help --json` capability catalog output, and all 14 Rust-native provisioning steps in isolated roots. See also [Testing AetherFlow](./testing.md) and [Privileged Guest Drills](./v4-privileged-testing.md).
