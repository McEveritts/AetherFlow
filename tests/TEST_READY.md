# AetherFlow v4.0.3 — Static Contract Verification Report

> [!NOTE]
> **This is a historical report, not the current test status.** The 387-check static suite was deleted in December 2026, and `tests/run_e2e.py` no longer accepts `--mode contract`. Nothing re-runs the checks listed as passed below. For the current suites, see [Testing AetherFlow](../docs/testing.md) and [Test Infrastructure](./TEST_INFRA.md).

**Test Mode**: `CONTRACT` (static source & interface inspection via `tests/run_e2e.py --mode contract`)  
**Contract Baseline**: `v4.0.3` static contract harness (`2026-11-23` snapshot + ongoing contract verification)  
**Contract Suite Size**: **387 Static Contract Checks** (0 placeholder `assert_true(True)` stubs)  
**Scope Notice**: This report covers the offline static contract harness only—not live full-stack runtime execution, browser E2E, or privileged KVM guest certification. Every check across Tiers 1–4 enforces real AST, symbol, syntax, or live HTTP assertions (verified by `T1_F37_04`); live verification and pending VM certification are tracked separately below.

## 1. Test Execution Commands (as of v4.0.3)

```bash
# Run the 387-check static contract inspection harness across all 4 tiers
python3 tests/run_e2e.py --mode contract

# Run with bash wrapper on Linux / WSL
./tests/run_e2e.sh

# Run Python unittest regression suites in parallel
AETHERFLOW_SKIP_ENV_FILES=1 python3 tests/run_parallel_tests.py
```

## 2. Static Contract Breakdown by Tier

| Tier | Verification Scope (Contract Mode) | Total Checks | Passed | Gaps | Pass Rate |
| :--- | :--- | :---: | :---: | :---: | :---: |
| Tier 1 | Feature Contract Inspection (`F01`–`F37`) | 185 | 185 | 0 | 100.0% |
| Tier 2 | Boundary & Hardening Contract Inspection (`F01`–`F37`) | 185 | 185 | 0 | 100.0% |
| Tier 3 | Cross-Feature Pairwise Contract Checks | 12 | 12 | 0 | 100.0% |
| Tier 4 | Operator Scenario Contract Checklists (static / read-only in live mode) | 5 | 5 | 0 | 100.0% |
| **Total** | **Static Contract Inspection (`--mode contract`)** | **387** | **387** | **0** | **100.0%** |

## 3. Feature Contract Checklist (`F01`–`F37`)

| Feature ID | Description | Domain | Contract Status |
| :--- | :--- | :--- | :---: |
| F01 | Rust Directory Browser Handler | Backend API | PASSED |
| F02 | Auth Session Refresh | Backend API | PASSED |
| F03 | Profile Password Mutation | Backend API | PASSED |
| F04 | Profile Avatar Mutation | Backend API | PASSED |
| F05 | Ingress Configuration CRUD | Backend API | PASSED |
| F06 | System Topology Endpoint | Backend API | PASSED |
| F07 | Privileged Runner Extensions | Backend Core | PASSED |
| F08 | Privileged Caller Migration | Backend Core | PASSED |
| F09 | SQLite Migration 17 | Backend Core | PASSED |
| F10 | Peer Runtime Startup & Lifecycle | Peer Runtime | PASSED |
| F11 | Retire Legacy Next.js Frontend | Backend Core | PASSED |
| F12 | Backend Unit & Integration Tests | Backend Core | PASSED |
| F13 | One-Surface Canvas Foundation | One-Surface UI | PASSED |
| F14 | Semantic One-Surface & Control Tokens | One-Surface UI | PASSED |
| F15 | Responsive Navigation Shell | One-Surface UI | PASSED |
| F16 | Scroller Containment Invariant | One-Surface UI | PASSED |
| F17 | Display & Input Controls | One-Surface UI | PASSED |
| F18 | One-Surface UI Primitives | One-Surface UI | PASSED |
| F19 | Mount Bandwidth & Predictions Cards | Dashboard Panels | PASSED |
| F20 | Mount Metadata & DirectoryPicker | Dashboard Panels | PASSED |
| F21 | Mount ExternalAccess & DeploymentStatus | Dashboard Panels | PASSED |
| F22 | Wire Profile Controls | Dashboard Panels | PASSED |
| F23 | Real App Topology Map | Dashboard Panels | PASSED |
| F24 | Network & VPN Operator Panel | Dashboard Panels | PASSED |
| F25 | Notifications & Alerting Panel | Dashboard Panels | PASSED |
| F26 | Storage Quotas Panel | Dashboard Panels | PASSED |
| F27 | Cluster Peer Links Panel | Dashboard Panels | PASSED |
| F28 | Modernize Debian APT Template | Packaging & Pipeline | PASSED |
| F29 | Debian 13 Core OS Detection | Packaging & Pipeline | PASSED |
| F30 | Modernize Package Dependencies | Packaging & Pipeline | PASSED |
| F31 | Keyring Migration Across `packages/` | Packaging & Pipeline | PASSED |
| F32 | Rust API & External WASM Build Pipeline | Packaging & Pipeline | PASSED |
| F33 | Systemd Privilege Boundary Units | Packaging & Pipeline | PASSED |
| F34 | Sudoers & PM2 Purge | Packaging & Pipeline | PASSED |
| F35 | Shell Script Line Endings & Syntax | Packaging & Pipeline | PASSED |
| F36 | Automated Contract Test Suite | Test Harness | PASSED |
| F37 | Full Verification & Hardening | Verification | PASSED |

## 4. Runtime, Browser & Host Verification Suites

- **Backend, CLI & Plugin SDK (`backend-rs/`, `plugins/sdk-template-rust/backend/`)**: Verified via `cargo test --workspace --locked`, `cargo clippy -- -D warnings`, `cargo audit`/`cargo deny`, and `tests/test_zero_go_cutover.py`.
- **WASM Frontend & Browser E2E (`frontend-rs/`, `e2e/`)**: Configured via `cargo test --manifest-path frontend-rs/Cargo.toml --workspace --locked`, `scripts/build_wasm_frontend.sh --stage`, and the Playwright specs in [Playwright E2E Suite](../e2e/tests/e2e/README.md) (`scripts/run_embedded_e2e.sh --playwright`).
- **Streaming History Gate**: Automated unit/script checks run via `bash scripts/validate-streaming.sh --scoped` and `--integrated` (note live Plex/Jellyfin/Emby streaming integration runs remain pending in [docs/streaming-validation.md](../docs/streaming-validation.md)).
- **Packaging, Shell Hygiene & Release Lifecycle (`setup/`, `packages/`, `deploy/`)**: Verified via `tests/run_parallel_tests.py`, `tests/check_shell_hygiene.py`, and `bash scripts/smoke_v4_release_lifecycle.sh`.
- **Privileged, Lifecycle, Native-Package & 4-OS KVM Drills**: Historical November 3, 2026 Debian 13 guest runs passed for lifecycle (`29/29` native rollback + `12/12` shell fallback) and pre-coordination bounded 3-package native-package (`47/47`) drills, plus clean-OS boot checks across all 4 KVM images.
  - Full 4-OS `certify-matrix` certification, a fresh privileged guest run, and an aligned `scripts/v4_native_package_guest_drills.py` re-run on `v4.0.3` (including clean-guest SQLite DB initialization and Phase 5 `__RUNNER_LIFECYCLE__`/reservation alignment) remain pending per [v4-clean-host-testing.md](../docs/v4-clean-host-testing.md), [v4-privileged-testing.md](../docs/v4-privileged-testing.md), [v4-lifecycle-testing.md](../docs/v4-lifecycle-testing.md), and [v4-native-package-testing.md](../docs/v4-native-package-testing.md).
