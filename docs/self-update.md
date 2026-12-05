# Self-Update Lifecycle

When triggered from the dashboard (`POST /api/v1/admin/system/update/run`) or via runner-mediated `af release deploy|rollback`, `aetherflow-runner.service` (`backend-rs/crates/af-runner/src/self_update.rs`) starts each update inside a unique per-launch transient systemd unit named `aetherflow-self-update-<command>-<channel>-<8hex>.service` via `systemd-run --collect`. A task running inside `aetherflow-runner` cannot survive restarting that runner, regardless of `KillMode=process`.

## Triggering an Update from the Dashboard

1. Open **Settings → Updates** (under **Server**), select the target **channel (1)** (`stable` or `nightly`) and choose **Save channel** in the **Release channel** panel footer if you changed it, click **Check for updates (2)**, and click **Install update (3)** to launch the isolated transient self-update unit.

   ![Step 1 — In Settings → Updates, select the release channel (1), check for updates (2), and click Install update (3)](assets/guides/self-update/01-system-updates.png)

2. Monitor the restart-surviving update progress and durable receipt (`operationId`, `state`, `status`, and verification outcome) until `aetherflow-api` reconnects on the new release.

   ![Step 2 — Follow self-update progress and verify the durable update receipt](assets/guides/self-update/02-progress.png)

## Launch, Binary Resolution & Execution Mechanics

- **Default Native Engine (`NativeRustRelease`)**: `resolve_af_cli_binary()` (`backend-rs/crates/af-runner/src/lib.rs`) checks `AETHERFLOW_CLI_BIN`, then `env::current_exe().parent()` (`bin/af`, `af`), then `/opt/AetherFlow/current/{bin/,}af` and `/usr/local/bin/af` (the same immutable-slot precedence applies to `package_script_roots()`, `resolve_release_manager_script()`, and `resolve_sandbox_script_path()`).
  - Each transient unit invokes `af [--root <root>] release <command> --channel <channel> --local --config <job_conf> --job-status-file <status_json> --job-unit <unit>` directly in-process without looping back over `runner.sock`; setting `AETHERFLOW_FORCE_BASH_RELEASE=1` or `AETHERFLOW_RELEASE_ENGINE=bash` runs `deploy/release-manager.sh` in the same transient unit.
- **Serialization & Mutual Exclusion**: Launch requests are validated, serialized against concurrent self-updates and in-flight Marketplace package lifecycle jobs (coordinated via `af-runner`'s in-memory `PACKAGE_LIFECYCLE_MUTEX`, SQLite `package_lifecycle_jobs`, per-unit `LaunchOwner` lockfiles, and the shared maintenance lock), and acknowledged only after `systemd-run` accepts the unit. Active jobs reject duplicate requests.
- **Configuration & Environment Passing**: Non-secret env vars pass via `systemd-run --setenv=KEY=VALUE`, while a `0600` job config (`/run/aetherflow/.self-update-jobs/<unit>.conf` on `tmpfs`, surviving service restarts and cleared on reboot) is passed via `--config` (removed only if `systemd-run` fails).
  - `af-runner` never writes GitHub tokens (`AF_GITHUB_TOKEN`, `GITHUB_TOKEN`, `GH_TOKEN`) or `AETHERFLOW_SKIP_PROVENANCE_VERIFY` into `--setenv` or `<unit>.conf`; instead, `af-release` and `deploy/release-manager.sh` read `HEALTH_ENDPOINT`, GitHub tokens (into zeroized memory), and root-only `AETHERFLOW_SKIP_PROVENANCE_VERIFY` directly from root-owned non-group/world-writable `/etc/aetherflow/aetherflow.env` (`process env > explicit --config > aetherflow.env > default-fallback --config > compiled default`, unless `AETHERFLOW_SKIP_ENV_FILES=1`).
- **Durable Status & Receipts**: Because `systemd-run --collect` unloads completed units immediately, restart-surviving observability reads `0600` JSON receipts in `/run/aetherflow/.self-update-jobs/<unit>.json` (using `af`'s `CliExitCode`: `2` usage/config, `4` preflight/probe/lock, `7` rollback/execution) and `/opt/AetherFlow/releases/.recovery_state.json` (`${RELEASES_DIR}/.recovery_state.json`) via `POST /v1/self-update/status` -> `GET /api/v1/{auth,admin}/system/update/status`.
- **Operation Identifiers**: An unqualified poll to `/api/v1/auth/system/update/status` (without `?job_unit=<unit>` or `?unit=<unit>`) reports `operationId` as the active non-completed receipt's `job_unit`, returning `state: "idle"` and `operationId: null` once all on-disk receipts have completed (or `null` when reporting `recovery_required`). Pass `?job_unit=<unit>` (or `?unit=<unit>`) to query a specific completed receipt's `job_unit`. Separately, `af-release`'s `.recovery_state.json` tracks an internal release-engine `RecoveryState::operation_id` UUID used to identify interrupted cutover journals. Status errors are never treated as successful updates.

## Running Binary Verification

`aetherflow-api` captures its version from its physical running executable on startup, not from the mutable `/opt/AetherFlow/current` symlink, and reports it on `/health/ready`. Before marking a deployment complete, `af-release` (`verify_running_release`) checks `/proc/<pid>/exe` for both `aetherflow-runner.service` and `aetherflow-api.service` against the candidate release directory so a healthy older process cannot satisfy the gate. The settings UI independently checks fresh runtime, selected-release, operation, and upstream-version data before reporting that the latest release is active.

## Standalone Recovery & Interrupted Deployments

- **Upgrading from Pre-Isolation Runners**: Legacy `v3.2.x` hosts lack the Rust `af` binary and must upgrade once from a standalone root invocation (`sudo /opt/AetherFlow/current/deploy/release-manager.sh deploy --channel stable` or an independent root `systemd-run` unit), never via the pre-isolation UI updater. Early `v4.0.x` hosts that already have `af` without transient unit isolation should run `sudo af release deploy --local --channel <stable|nightly>` (or `systemd-run`). On hosts with a custom `PORT`, `af release deploy|rollback --local` reads `HEALTH_ENDPOINT` (and GitHub tokens) directly from `/etc/aetherflow/aetherflow.env` when not explicitly overridden in process env or `--config`.
- **Interrupted Post-Swap Deployments**: If a previous deployment stopped after switching `/opt/AetherFlow/current`, take an online SQLite backup (`sudo af backup create`) and preserve `${RELEASES_DIR}/.recovery_state.json`. Run `sudo af release rollback --local [--channel <stable|nightly>]` before starting a new deployment. The recovery guard intentionally blocks overwriting `.previous_release` (`/opt/AetherFlow/releases/.previous_release`, the `0644` regular file storing the prior release slot path); do not delete or edit `.recovery_state.json` to bypass it.

## Validation & Companion Guides

Run the `backend-rs` and `frontend-rs` workspace tests, Clippy, WASM asset checks, and Playwright suites (see [Testing & Verification](./testing.md)). For upgrade workflows, environment variables, and day-2 recovery procedures, see [Upgrading Guide](./upgrading.md), [Configuration Reference](./configuration.md), and [Operational Runbook](./RUNBOOK.md).

The ignored Rust integration test `tests::updater_survives_caller_restart` in `af-runner` runs `python3 tests/self_update_systemd_smoke.py --test-binary <path>` against host `systemd` (`systemctl`, `systemd-run`, `runuser -u nobody`), testing `/v1/self-update` and `/v1/self-update/status` via `build_runner_router()`. Release CI (`.github/workflows/release.yml`) builds that test binary in `backend-rs` (`--no-run`) and runs it under `sudo` to verify caller-restart survival without mutating production units.
