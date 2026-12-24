# Testing AetherFlow

AetherFlow verification spans the **Rust control plane (`backend-rs`, 12 crates)**, the **Rust WASM dashboard (`frontend-rs`, 4 crates)**, the **Rust Plugin SDK (`plugins/sdk-template-rust/backend`)**, the **Python release, marketplace, and hygiene regression suites (`tests/`)**, and **Playwright browser tests (`e2e/`)**.

---

## Prerequisites

Ensure your development environment provides:

- **Rust `1.99.1`**: Selected automatically via `rust-toolchain.toml`, with `cargo`, `rustc`, `clippy`, `rustfmt`, and the `wasm32-unknown-unknown` target. On Linux, `backend-rs/.cargo/config.toml` configures `-fuse-ld=mold` for `x86_64-unknown-linux-gnu` and `aarch64-unknown-linux-gnu` (install `mold` for direct `cargo test` / `cargo build` inside `backend-rs/`, override with `RUSTFLAGS=""`, or rely on `build_gold.sh`'s automatic `bfd` fallback), alongside `pkg-config` and `libssl-dev`.
- **Node.js `24.22.2` (`.nvmrc`; minimum `>= 22.19.0`) & `npm`**: Required for the Playwright E2E harness (`e2e/`). The dashboard itself compiles via Rust and Trunk.
- **Python 3.10+**: Required for release-manager, installer, shell hygiene, and VM guest drill test suites.

---

## 1. Rust Control Plane & Plugin SDK Tests (`backend-rs`, `plugins/`)

The 12-crate workspace (`af-models`, `af-files`, `af-db`, `af-hardware`, `af-runner`, `af-release`, `af-host`, `af-cli`, `af-services`, `af-api`, `af-librespeed`, `af-transcode`) contains unit, security, and HTTP/IPC contract tests. CI (`.github/workflows/ci.yml`, `.github/workflows/release.yml`) runs parallel `cargo nextest` across workspace crates (with process-per-test isolation); local `cargo test` runs use `--test-threads=1` to avoid process-global SQLite/env collisions.

FlowAI CLI drivers are tested against fake executables, including the Landlock sandbox (those cases print `SKIPPED` on kernels without Landlock). The live smoke tests are ignored by default: they use the current user's signed-in CLI, spend subscription quota, require full sandbox enforcement and fail if a file in the CLI home keeps the conversation. Run them one at a time with `cargo test -p af-api live_claude_smoke -- --ignored --nocapture` (or `live_codex_smoke`).

```bash
cd backend-rs

# Lint the entire workspace (`ci.yml` and `release.yml` run `--workspace --all-targets`)
cargo clippy --workspace --all-targets --locked -- -D warnings

# Security workflow (`.github/workflows/security.yml`) also runs a targeted `--no-deps` pass (5 restore/release core crates: `af-models`, `af-host`, `af-release`, `af-cli`, `af-librespeed`; omitting the other 7 crates)
cargo clippy --no-deps -p af-models -p af-host -p af-release -p af-cli -p af-librespeed --all-targets --locked -- -D warnings

# Run all backend workspace tests serially with cargo test
# (or run `cargo nextest run --workspace --locked` if cargo-nextest is installed;
#  AETHERFLOW_DISABLE_BACKGROUND_WORKERS=1 keeps periodic background loops off during tests)
JWT_SECRET="ci-test-secret-exactly-32bytes!!" \
AES_MASTER_KEY="ci-test-aes-key-exactly-32bytes!" \
ALLOWED_HOSTS="localhost:8080,127.0.0.1:8080" \
AETHERFLOW_DISABLE_BACKGROUND_WORKERS=1 \
cargo test --workspace --locked -- --test-threads=1
```

### Targeting Specific Subsystems & Plugin SDK

Run from `backend-rs/` (from Section 1 above):

```bash
# HTTP/WS API, auth, McBrowser, Subdomain Gateway, and streaming contracts
# (Supply the same JWT_SECRET, AES_MASTER_KEY, ALLOWED_HOSTS, and
#  AETHERFLOW_DISABLE_BACKGROUND_WORKERS=1 env vars shown above)
JWT_SECRET="ci-test-secret-exactly-32bytes!!" \
AES_MASTER_KEY="ci-test-aes-key-exactly-32bytes!" \
ALLOWED_HOSTS="localhost:8080,127.0.0.1:8080" \
AETHERFLOW_DISABLE_BACKGROUND_WORKERS=1 \
cargo test -p af-api -- --test-threads=1

# Privileged Unix socket runner and 9 opt-in declarative package recipes
cargo test -p af-runner

# Capability-scoped McBrowser (built-in web file manager, docs/mcbrowser.md) filesystem confinement
cargo test -p af-files

# Atomic release engine, WAL-safe snapshots, and rollback recovery
cargo test -p af-release

# WAL-safe backups, manifests, and staged restores
cargo test -p af-host

# Unified 'af' administrative CLI, af cluster diagnose, and 34-step provisioner (14 Rust-native + 20 retained shell)
cargo test -p af-cli

# Distributed Jellyfin transcode shim, worker daemon, protocol, and capability probe
cargo test -p af-transcode

# Rust Plugin SDK template (standalone workspace)
cd ../plugins/sdk-template-rust/backend
cargo clippy --all-targets -- -D warnings
cargo test
cd ../../..
```

---

## 2. WASM Frontend Checks (`frontend-rs`)

Two checks keep the frontend from slipping back:

- **Untyped JSON** (`crates/af-web-core/tests/json_ratchet.rs`, part of `cargo test`): fails when `frontend-rs` gains raw JSON field access or decoding that hides a mismatch. API bodies belong in `af-models`, where the backend and the frontend share one type.
- **WASM size** (`scripts/check_wasm_size.py`): the release workflow fails when the app module grows more than 5% past the size recorded in that script. The failure message says how to raise the limit. Merge request builds are compiled and compressed differently, so they only print their size.

Run from the repository root:

```bash
bash scripts/install_wasm_build_tools.sh --ensure
cargo fmt --manifest-path frontend-rs/Cargo.toml --all -- --check
cargo test --manifest-path frontend-rs/Cargo.toml --workspace --locked
cargo clippy --manifest-path frontend-rs/Cargo.toml --workspace --all-targets --locked -- -D warnings
cargo clippy --manifest-path frontend-rs/Cargo.toml --workspace --target wasm32-unknown-unknown --locked -- -D warnings
python3 scripts/finalize_wasm_assets.py --self-test
bash scripts/build_wasm_frontend.sh --stage
```

CI supply-chain gates also run `cargo audit` and `cargo deny check` across all three Rust workspaces: `backend-rs/`, `frontend-rs/`, and `plugins/sdk-template-rust/backend/`.

Native Rust tests exercise shared algorithms and state policies; they do not verify browser DOM rendering. Run Playwright against the built WASM assets staged in `web/dist/`.

---

## 3. Release, Marketplace & Shell Hygiene Suites (`tests/`)

```bash
# Verify bash -n syntax, zero active apt-key invocations, and zero NOPASSWD: ALL sudoers rules
# across setup/, deploy/, packages/, scripts/, and bin/ (LF line endings are checked by tests/run_e2e.py --mode contract)
python3 tests/check_shell_hygiene.py

# Run all Python unittest suites in parallel (CI default; AETHERFLOW_SKIP_ENV_FILES=1
# prevents test subprocesses from reading host /etc/aetherflow/aetherflow.env or credentials)
AETHERFLOW_SKIP_ENV_FILES=1 python3 tests/run_parallel_tests.py

# Or run targeted suites individually (export AETHERFLOW_SKIP_ENV_FILES=1 on installed hosts):
export AETHERFLOW_SKIP_ENV_FILES=1
python3 -m unittest discover -s tests -p 'test_zero_go_cutover.py' -v
python3 -m unittest discover -s tests -p 'test_release*.py' -v
python3 -m unittest discover -s tests -p 'test_rust_build_tools.py' -v
python3 -m unittest discover -s tests -p 'test_marketplace*.py' -v
python3 -m unittest discover -s tests -p 'test_palate_installer.py' -v
python3 -m unittest discover -s tests -p 'test_maintainerr_installer.py' -v
python3 -m unittest discover -s tests -p 'test_jellyseerr_installer.py' -v
python3 -m unittest discover -s tests -p 'test_youtube_packages.py' -v

# Run the 4-tier static E2E contract inspection harness (387 checks, zero assert_true(True) stubs; see tests/TEST_INFRA.md)
python3 tests/run_e2e.py --mode contract

# Local release-lifecycle smoke script (non-privileged temporary staging)
bash scripts/smoke_v4_release_lifecycle.sh
```

---

## 4. Production Release Bundle (`scripts/build_gold.sh`)

`scripts/build_gold.sh` builds the WASM frontend, runs locked Rust tests for `backend-rs` and `frontend-rs`, and writes unpacked target directories (`dist/gold/<version>/linux-<arch>/` containing `aetherflow-api`, `bin/af`, `bin/speedtest-backend`, `bin/af-transcode`, external `web/dist/`, `config/`, `deploy/`, `packages/`, `plugins/telemetry-inspector/`, `.version`) plus release tarballs and `SHA256SUMS` under `dist/gold/<version>/` (overridable via `OUTPUT_DIR`). Note that `.github/workflows/ci.yml` builds only `--bin aetherflow-api --bin af --bin speedtest-backend` (omitting `--bin af-transcode`).

```bash
bash scripts/build_gold.sh
```

---

## 5. Browser Verification Against Runtime Assets (`e2e/`)

Install workspace npm dependencies at the repository root and install the Chromium, Firefox, and WebKit browser engines inside `e2e/` (matching `.github/workflows/ci.yml`), and then launch the isolated Rust API and Playwright runner:

```bash
npm ci
(cd e2e && npx playwright install --with-deps chromium firefox webkit)

# Build and stage web/dist plus the debug API binary if not already built or packaged
bash scripts/install_wasm_build_tools.sh --ensure
bash scripts/build_wasm_frontend.sh --stage
cargo build --manifest-path backend-rs/Cargo.toml --locked --bin aetherflow-api

# Run the default live Playwright specs (*.live.spec.ts) against a built binary and staged web/dist
# (e.g., dist/gold/<version>/linux-amd64/aetherflow-api + .../web/dist, or backend-rs/target/debug/aetherflow-api + web/dist)
bash scripts/run_embedded_e2e.sh \
  --binary backend-rs/target/debug/aetherflow-api \
  --static-dir web/dist \
  --port 18080 --playwright

# Pass a non-empty E2E_PLAYWRIGHT_SPECS override (paths relative to e2e/; note "" falls back to [.]live[.]spec[.]ts$)
# to run fixture-backed/visual/cluster/a11y specs (or E2E_PLAYWRIGHT_SPECS="tests/e2e" for all 41 specs)
E2E_PLAYWRIGHT_SPECS="tests/e2e/wasm.cluster.spec.ts tests/e2e/wasm.peer-switching.spec.ts tests/e2e/wasm.a11y.spec.ts tests/e2e/visual.spec.ts" \
bash scripts/run_embedded_e2e.sh \
  --binary backend-rs/target/debug/aetherflow-api \
  --static-dir web/dist \
  --port 18080 --playwright
```

`scripts/run_embedded_e2e.sh` runs against disposable temporary state and unconditionally keeps the privileged runner disabled (`--with-runner` exits `2`).

### Playwright Spec Breakdown

`e2e/tests/e2e/` contains **41** Playwright spec files (canonical file-by-file breakdown in [Playwright E2E Suite](../e2e/tests/e2e/README.md); in `.github/workflows/ci.yml`, `embedded-e2e` runs unsharded per `[chromium, firefox, webkit]` browser project, `embedded-contracts` shards `chromium` `1/1`, `firefox` `1/2`–`2/2`, and `webkit` `1/4`–`4/4` while excluding `visual.spec.ts`, and zero CI jobs execute `visual.spec.ts`):

- **Live & Mixed-Stream E2E (`8` `*.live.spec.ts` specs)**: These specs exercise real authentication, SQLite persistence, McBrowser operations, standalone WASM worker SHA-256 hashing (`Sha256ChunkTransfer`), cross-tab `403 CSRF_INVALID` upload cancellation (`retryCount === 0`), and service-worker cache boundaries (`embedded.live.spec.ts`, `wasm.{body,cache,custom-resources-body,persistence,share-body,upload,worker}.live.spec.ts`).
  - `wasm.body.live.spec.ts`, `wasm.custom-resources-body.live.spec.ts`, and `wasm.share-body.live.spec.ts` pair mocked JSON metadata (`mockAetherFlow.ts`) with real streamed HTTP responses from an ephemeral same-origin loopback proxy.
- **Deterministic API-Fixture, Accessibility & Cluster Specs (`32` specs)**: Run the real compiled WASM dashboard against mocked API responses with service workers blocked (listed in [Playwright E2E Suite](../e2e/tests/e2e/README.md)).
- **Visual Regression Suite (`1` spec)**: `visual.spec.ts`, excluded from `.github/workflows/ci.yml` and run manually on Chromium (`npm run test:e2e:visual` inside `e2e/`, or via `E2E_PLAYWRIGHT_SPECS`).
- **Spec selection (`E2E_PLAYWRIGHT_SPECS`)**: `scripts/run_embedded_e2e.sh` defaults `E2E_PLAYWRIGHT_SPECS` via `${E2E_PLAYWRIGHT_SPECS:-[.]live[.]spec[.]ts$}`, so `--playwright` runs the **8** `*.live.spec.ts` specs when unset or empty (`""`). Pass a non-empty list of spec paths relative to `e2e/` (or `E2E_PLAYWRIGHT_SPECS="tests/e2e"` / `"[.]spec[.]ts$"` for all 41 specs) to include fixture-contract, accessibility, and visual suites.

`e2e/playwright.config.ts` requires `PLAYWRIGHT_BASE_URL` pointing to a running Rust API serving `web/dist` (supplied automatically by `run_embedded_e2e.sh`). Chromium, Firefox, and WebKit all run functional specs; `visual.spec.ts` runs on Chromium only.

> [!NOTE]
> Report native Rust unit tests, static Python contract checks (`tests/run_e2e.py --mode contract`), fixture-mocked Playwright specs, live `*.live.spec.ts` runs, and privileged QEMU/KVM VM drills separately—never merge static inspection counts into live browser or host pass totals.

---

## 6. Specialized Validation & Guest Drill Runbooks

Shared VM/guest helper modules live under `scripts/lib/` (`vm_guest_common.py`, `vm_lifecycle_evaluators.py`, `vm_matrix_helpers.py`, `vm_remote_engine.py`).

- **[Static Contract Infrastructure (`tests/TEST_INFRA.md`)](../tests/TEST_INFRA.md)** & **[Static Contract Report (`tests/TEST_READY.md`)](../tests/TEST_READY.md)**: 4-tier offline contract inspection harness (`tests/run_e2e.py --mode contract`) and baseline summary.
- **[Playwright E2E Suite (`e2e/tests/e2e/README.md`)](../e2e/tests/e2e/README.md)**: Live and fixture-mocked browser verification specs.
- **[Documentation Screenshot Tooling (`scripts/docs/README.md`)](../scripts/docs/README.md)**: Synthetic 1440p dashboard screenshots and annotated workflow guides.
- **[Streaming Validation Gate](./streaming-validation.md)**: Scoped and integrated streaming verification via `scripts/validate-streaming.sh`.
- **[Clean-Host KVM Matrix Testing](./v4-clean-host-testing.md)**: Four-OS QEMU/KVM clean-host bootstrap, upgrade, and rollback drills (`scripts/v4_vm_matrix.py`).
- **[Lifecycle & Self-Update Guest Drills](./v4-lifecycle-testing.md)**: Disposable guest drills for transient-unit self-updates and rollback recovery (`scripts/v4_lifecycle_guest_drills.py`).
- **[Privileged Guest Drills](./v4-privileged-testing.md)**: Disposable guest drills for `af-runner` socket authorization, live WAL backups, and quiesced restores (`scripts/v4_privileged_guest_drills.py`).
- **[Native Package Guest Drills](./v4-native-package-testing.md)**: Clean-guest lifecycle verification for native Rust package recipes (`scripts/v4_native_package_guest_drills.py`).
