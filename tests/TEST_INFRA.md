# AetherFlow v4.0.3 — End-to-End Test Infrastructure Specification

**Document Version**: 4.0.3  
**Status**: ACTIVE (Pure-Rust Control Plane & Leptos WASM Frontend)  

See [Testing AetherFlow](../docs/testing.md) for the broader Rust, Python, Playwright, and KVM verification suite.

---

## 1. What the Suite Does

The `tests/e2e/` Python harness (`tests/run_e2e.py`) sends HTTP requests to a running AetherFlow API and checks the responses. It confirms that a built API and WASM bundle work together before the [Playwright E2E Suite](../e2e/tests/e2e/README.md) runs.

- **Live only.** `--mode live` is the default and the only mode. The runner stops with an error if the API does not answer or it cannot sign in. The static `--mode contract` and `--mode mock` were removed in December 2026, along with most of the checks they ran.
- **Creates an administrator on an empty server.** If the server has no accounts yet, the runner creates the first administrator with the credentials you pass, or `admin` / `password` if you pass none. After that, the checks only sign in, refresh the session, and read. Privileged runner socket drills run separately; see [Privileged Guest Drills](../docs/v4-privileged-testing.md).
- **Failure output.** A failing check reports its ID, feature, and what it expected.

These checks do not replace Rust workspace tests (`cargo test`), Playwright browser runs (`e2e/`), or KVM guest drills.

---

## 2. Tiers

| Tier | Location | What it checks |
| :--- | :--- | :--- |
| 1 — Features | `tests/e2e/tier1_features/` | Directory browser (`F01`), session refresh (`F02`), and system topology (`F06`). |
| 2 — Boundaries | `tests/e2e/tier2_boundaries/` | Path traversal, NUL bytes, and disallowed, empty, or missing paths (`F01`); refresh without a valid session (`F02`); and SPA deep links and missing assets (`F32`). |
| 4 — Scenarios | `tests/e2e/tier4_realworld/` | Ingress, quota, network, prediction history, and notification rule endpoints answer an administrator. |

There is no Tier 3. Each suite file ends with a function that lists its checks. To see them run one by one, use `--verbose`.

---

## 3. Test Runner Architecture & Directory Layout

### Directory Structure

```text
tests/
├── e2e/
│   ├── runner.py                                # Discovery, CLI options, and execution engine
│   ├── framework.py                             # Assertions and live HTTP client
│   ├── tier1_features/                          # Tier 1 suites
│   ├── tier2_boundaries/                        # Tier 2 suites
│   └── tier4_realworld/                         # Tier 4 scenarios
├── fixtures/                                    # Shared regression test fixtures
├── check_shell_hygiene.py                       # Shell hygiene and syntax gate
├── run_e2e.py                                   # Root entrypoint (`python3 tests/run_e2e.py`)
├── run_e2e.sh                                   # Linux / WSL bash wrapper
├── run_parallel_tests.py                        # Parallel unittest runner for `tests/test_*.py`
├── TEST_INFRA.md                                # This specification
├── TEST_READY.md                                # Historical v4.0.3 static contract report
└── test_*.py                                    # Python unittest regression suites
```

### CLI Flags & Invocation

`tests/e2e/runner.py` supports `--tier {1,2,4}`, `--feature`, `--mode live`, `--url` (default `http://localhost:8080`), `--verbose` (`-v`), `--fail-fast`, `--json-out`, and `--report-out`. It signs in with `AETHERFLOW_E2E_USER` and `AETHERFLOW_E2E_PASS`.

`scripts/run_embedded_e2e.sh` is the simplest way to run it. The script starts an isolated API, creates the administrator, and sets `AETHERFLOW_E2E_FS_FIXTURE`, a fixture directory that `T1_F01_03` needs. Against any other server, that check fails unless you set the variable yourself.

```bash
# Run every tier against a running AetherFlow daemon (./tests/run_e2e.sh takes the same options)
export AETHERFLOW_E2E_USER=admin AETHERFLOW_E2E_PASS=<password>
python3 tests/run_e2e.py --url http://127.0.0.1:8080

# Filter by tier or feature ID with verbose/fail-fast output
python3 tests/run_e2e.py --tier 1 --verbose --fail-fast
python3 tests/run_e2e.py --feature F02 --json-out /tmp/f02.json --report-out /tmp/f02.md

# Run all Python unittest regression suites in parallel
AETHERFLOW_SKIP_ENV_FILES=1 python3 tests/run_parallel_tests.py

# Build the release binary & stage WASM assets, then run this suite and the live Playwright specs
# against an isolated API (leave out --playwright to run only this suite; to choose other specs, set
# E2E_PLAYWRIGHT_SPECS="tests/e2e" for every spec, or list spec paths relative to e2e/)
cargo build --release --manifest-path backend-rs/Cargo.toml --locked --bin aetherflow-api
bash scripts/build_wasm_frontend.sh --fast --stage   # without --fast if WebKit specs run into time limits
bash scripts/run_embedded_e2e.sh \
  --binary backend-rs/target/release/aetherflow-api \
  --static-dir web/dist --playwright
```

### Exit Codes

- `0`: All executed tests passed.
- `1`: One or more tests failed, or the runner could not reach the API or sign in (`RuntimeError`).
- `2`: Invalid CLI arguments (`argparse`).

---

## 4. Feature Expected Output Reference

This table records the expected behavior of each platform feature. It is a reference, not a list of tests: this suite checks parts of `F01`, `F02`, `F06`, and `F32`, and that the Tier 4 endpoints answer. Rust, Python, and Playwright tests cover some of the rest. Nothing automated checks the design rows `F13`–`F18`; see [Design System: Enforcement](../docs/design-system.md#enforcement).

| Feature | Primary Contract / Interface | Authoritative Expected Output |
| :--- | :--- | :--- |
| **F01** | `GET /api/v1/auth/fs?path=...` (`af-api` `routes/fs_browser.rs`) | Admin-only `200 OK` with `{"current_path", "parent_path", "entries": [...]}`. Non-admins, traversal (`../../etc`), or paths outside allowed roots -> `400`/`403`. |
| **F02** | `POST /api/v1/public/auth/refresh` (and `/api/v1/auth/refresh`) | `200 OK` with refreshed session cookie/token metadata (accepts expired tokens within 2-hour grace window); exempt from double-submit CSRF in `csrf_middleware`, while cookie requests require `X-Requested-With: XMLHttpRequest` (`403` if omitted). Expired beyond 2-hour grace, revoked, or invalid -> `401`. |
| **F03** | `PUT /api/v1/auth/profile/password` | Verifies `current_password`, enforces min 8 chars for `new_password`. Success -> `200 OK`; wrong current password -> `403 Forbidden` (`INVALID_CURRENT_PASSWORD`); short password -> `400`. |
| **F04** | `PUT/DELETE /api/v1/auth/profile/avatar` | `PUT` accepts valid image URL or base64 data URI (max 2 MiB) -> `200 OK`; `DELETE` clears avatar -> `200 OK`; invalid/oversized -> `400`/`413`. |
| **F05** | `GET /api/v1/admin/ingress/configs` & `PUT .../apps/:appName` | `GET` returns `{"configs": [...]}`. `PUT` upserts SQLite `app_ingress_configs` and triggers Apache2 Certbot SAN sync and Subdomain Gateway routing (`1..=65535`). |
| **F06** | `GET /api/v1/auth/system/topology` | `200 OK` with live `nodes` and `links` representing real daemons (API, Runner, SQLite WAL, Apache2, and active managed services—no Redis or hardcoded dummy nodes). |
| **F07** | `/run/aetherflow/runner.sock` (`/v1/sandbox`, `/v1/hosts`, `/v1/network`, `/v1/quota`, etc.) | HTTP/1.1 over Unix domain socket (`0660 root:aetherflow`), Axum default 2 MiB max body, `SO_PEERCRED` + `/proc/<pid>/exe` caller check, strict allowlist execution. |
| **F08** | Caller Refactoring (`af-services`, `af-runner`) | No direct `sudo` or mutating `systemctl` calls in `af-api`; privileged mutations route through `af-runner` socket (`/v1/*`). |
| **F09** | SQLite Migration 17 (`app_ingress_configs`) | Idempotent table schema `app_ingress_configs(app_name TEXT PRIMARY KEY, public_domain TEXT DEFAULT '', external_access_enabled BOOLEAN DEFAULT 0, listen_port INTEGER DEFAULT 0, tls_enabled BOOLEAN DEFAULT 0, created_at DATETIME DEFAULT CURRENT_TIMESTAMP, updated_at DATETIME DEFAULT CURRENT_TIMESTAMP)`. |
| **F10** | Peer Runtime | The API manages peer runtime startup and shutdown (`peers::start().await` / `peers::shutdown().await`). The listener waits for a configured identity, the versioned admin router serves the peer list and pairing controls, and legacy `/cluster/` routes and `cluster_daemon.rs` are retired. |
| **F11** | Retire Legacy Next.js Frontend | Legacy `frontend/` directory and `frontend/src/app/api/fs/route.ts` removed; UI lives in `frontend-rs/` and Playwright harness lives in `e2e/`. |
| **F12** | Backend Unit Tests | `cargo test --workspace --locked` in `backend-rs/` passes across all 12 crates (including fs, auth, profile, ingress, runner socket, and peer lifecycle tests). |
| **F13** | One-Surface Canvas Foundation | `frontend-rs/styles/input.css` defines polarity-scoped dark (`#07090e`) and light (`#f4f6fa`) `--af-bg-canvas` tokens (keeping historic `--obs-bg-base` alias), solid `html`/`body` canvas fill, and zero `backdrop-filter`, `body::before` aurora, or `body::after` tactile grain layers. |
| **F14** | Semantic One-Surface & Control Tokens | Polarity-scoped `--af-*` surface, hairline, control, and tone tokens across `:root` and `html[data-theme="light"]`, Tailwind v4 `@theme inline` + `@layer components`, boxless canvas classes (`.af-section`, `.af-tile`, `.af-row`; retired `.af-card`, `.af-surface-inset`, `.af-tab-pill`, `.af-badge`, `.af-status-pill`, and `--obs-card-lift` removed), flat `.af-btn` / `.af-btn-primary`, and 120Hz cadence timing (`--obs-ease-spring-120`). |
| **F15** | Responsive Navigation Shell | Single `.af-sidebar` rail across `>=768px` (`84px` collapsed by default, toggleable to `238px` via `.af-sidebar-expanded`), plus `.af-mobile-dock` bottom dock and `.af-hamburger` slide-over `<Drawer>` at `<768px` in `frontend-rs/crates/af-web-app/src/shell.rs` with safe-area padding and `>=44px` touch targets. |
| **F16** | Scroller Containment Invariant | No blanket `html, body { overflow-x: hidden }`; horizontal overflow scoped via `min-w-0`, `max-w-full`, and `overflow-x-auto`. |
| **F17** | Display & Input Controls | `frontend-rs/crates/af-web-app/src/tabs/settings/mod.rs` exposes high-refresh cadence (`settings-high-refresh-mode`), touch mode (`settings-touch-mode`), reduced motion, haptic feedback, and `immersive_overview` (`dashboardDensity`: `compact`/`immersive`) with `localStorage` persistence and passive legacy key tolerance (retiring aurora, tactile grain, and card hover lift). |
| **F18** | One-Surface UI Primitives | `frontend-rs/crates/af-web-ui/src/{primitives.rs,grid.rs}` and `frontend-rs/crates/af-web-app/src/routes/{login.rs,consent.rs}` implement boxless `Section` (`.af-section` / `.af-section-title`), `.af-btn` / `.af-btn-primary`, `.af-input`, and opaque `.af-modal` without retired `ObsCard`, `.af-card`, or `.glass-*` classes. |
| **F19** | Mount Bandwidth & Predictions | Mounted in `tabs/overview/mod.rs`; `CapacityPredictions` reads real history from `/api/v1/admin/ai/predictions/history` (zero synthetic `Math.sin()` waves). |
| **F20** | Mount Metadata & DirectoryPicker | `DirectoryPicker` is defined in `tabs/fileshare/local_storage.rs` and mounted in `tabs/settings/metadata.rs` (and `tabs/fileshare/local_storage.rs`), querying `/api/v1/auth/fs` with cookie auth (`tabs/mediaflow.rs` uses a plain text input for its scan directory). |
| **F21** | Mount ExternalAccess & Deploy | `ExternalAccessSettings` is defined in `tabs/network/tailscale_ingress.rs` and mounted in `tabs/network/mod.rs` (with **External access** shortcut buttons in `tabs/services/` and `tabs/marketplace/`); `/api/v1/auth/deploy/stream` (`EventSource`) is consumed in `tabs/mediaflow.rs`, while `DeploymentStatus` in `tabs/marketplace/catalog.rs` polls `/api/v1/auth/packages/{id}/progress`. |
| **F22** | Wire Profile Controls | `tabs/settings/security.rs` wires `PUT /api/v1/auth/profile/password` and `PUT/DELETE /api/v1/auth/profile/avatar`. |
| **F23** | Real App Topology Map | `af-web-ui/src/topology.rs` & `af-web-core/src/topology.rs` render live nodes from `/api/v1/auth/system/topology`. |
| **F24** | Network & VPN Panel | `tabs/network/` manages WireGuard peers/keygen, Tailscale status/peers/routes, external access ingress, and network hardware inventory. |
| **F25** | Notifications & Alerting Panel | `tabs/notifications.rs` manages notification rules, channels, and test alert triggers. |
| **F26** | Storage Quotas Panel | `tabs/quotas.rs` manages user storage quotas, usage thresholds, and manual disk usage refresh. |
| **F27** | Cluster Peer Links | `tabs/cluster/` displays peer links and supports pairing windows, comparison-code confirmation, endpoint changes, and link revocation. |
| **F28** | Modernize Debian APT Template | `setup/templates/apt.sources/debian.template` uses `https://deb.debian.org/debian` with `non-free-firmware`. |
| **F29** | Core OS Detection | `setup/AetherFlow-Setup` and `setup/modules/00-core.sh` accept Debian 13+ (including testing without `VERSION_ID`), Ubuntu 24.04+, and Kali, reject older releases, and select each release's PHP version. |
| **F30** | Modernize Package Dependencies | `setup/modules/02-packages.sh` gates `software-properties-common` to Ubuntu (removing it from Debian), updates `pcregrep` -> `pcre2-utils` and `libncurses-dev`, and drops dead packages. |
| **F31** | Keyring Migration Across `packages/` | Zero `apt-key` occurrences; package scripts use `/usr/share/keyrings/*.gpg` or `/etc/apt/keyrings/` (such as Tailscale) with `[signed-by=...]`. |
| **F32** | Rust API & External WASM Build Pipeline | `scripts/build_wasm_frontend.sh --stage` + `modern_stack.sh` stage `web/dist/` alongside `aetherflow-api`, `bin/af`, `bin/speedtest-backend`, and `bin/af-transcode` (`af-api/src/embed.rs` resolves `STATIC_DIR` or executable-adjacent `web/dist`). |
| **F33** | Systemd Privilege Units | `deploy/systemd/` contains `aetherflow-api.service` (`ProtectSystem=strict`, `ProtectHome=read-only`, `NoNewPrivileges=yes`, `User=aetherflow`) and `aetherflow-runner.service` (`User=root`). |
| **F34** | Sudoers & PM2 Purge | No `/etc/sudoers.d/aetherflow` with `NOPASSWD: ALL`; no root PM2 commands. |
| **F35** | Shell Script Line Endings & Syntax | Shell scripts in `setup/`, `deploy/`, and `packages/` use LF line endings and pass `bash -n`. |
| **F36** | Automated Live API Suite | `tests/run_e2e.py` passes against a running API. |
| **F37** | Full Verification & Hardening | Combined verification across `tests/run_e2e.py`, `tests/run_parallel_tests.py`, Rust workspace tests (`backend-rs`, `frontend-rs`, `plugins/sdk-template-rust/backend`), Playwright (`e2e/`), and VM guest drills. |
