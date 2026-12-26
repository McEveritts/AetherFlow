# Testing AetherFlow

AetherFlow verification spans the **Rust control plane (`backend-rs`, 12 crates)**, the **Rust WASM dashboard (`frontend-rs`, 7 crates)**, the **Rust Plugin SDK (`plugins/sdk-template-rust/backend`)**, the **Python release, marketplace, and hygiene regression suites (`tests/`)**, and **Playwright browser tests (`e2e/`)**.

---

## Prerequisites

Ensure your development environment provides:

- **Rust `1.99.1`**: Selected automatically via `rust-toolchain.toml`, with `cargo`, `rustc`, `clippy`, `rustfmt`, and the `wasm32-unknown-unknown` target. On Linux, `backend-rs/.cargo/config.toml` configures `-fuse-ld=mold` for `x86_64-unknown-linux-gnu` and `aarch64-unknown-linux-gnu` (install `mold` for direct `cargo test` / `cargo build` inside `backend-rs/`, override with `RUSTFLAGS=""`, or rely on `build_gold.sh`'s automatic `bfd` fallback), alongside `pkg-config` and `libssl-dev`.
- **Node.js `24.22.2` (`.nvmrc`; minimum `>= 22.19.0`) & `npm`**: Required for the Playwright E2E harness (`e2e/`). The dashboard itself compiles via Rust and Trunk.
- **Python 3.10+**: Required for release-manager, installer, shell hygiene, and VM guest drill test suites.

---

## Sharing One Machine

Several people or agents that build on the same computer can run it out of memory. Start heavy commands through `scripts/build_slot.py`, from the folder where you would run the command itself:

```bash
cd backend-rs
../scripts/build_slot.py cargo clippy -p af-api --all-targets --locked -- -D warnings
cd ..
scripts/build_slot.py bash scripts/build_wasm_frontend.sh --fast --stage
```

Use it for `cargo check`, `clippy`, `test`, `nextest`, `build` and `run`, for the WASM build, and for scripts that contain them. `cargo fmt` and the Python suites do not need it.

The command starts when its memory and four CPU threads fit next to the builds that already run. Otherwise it waits in order of arrival and prints what it waits for, at once and then every minute. The reserved memory is also a hard limit: a build that grows too large is stopped before it harms another program, and the script says which `--mem` to try next. Output and exit code are those of the command.

| Reserved | For |
| :--- | :--- |
| 4.5 GB | `cargo check` and `cargo clippy`, and other `cargo` commands with `-p` or `--bin` |
| 8 GB | whole-workspace tests, `cargo build` for `af-web-app`, release and WASM builds, and scripts |

- Reserve another amount with `--mem`, such as `--mem 2G` for a script you know is small. Set `CARGO_BUILD_JOBS` for more or fewer CPU threads.
- Debug information is off to save memory and disk. Set `CARGO_PROFILE_DEV_DEBUG=1` or `CARGO_PROFILE_TEST_DEBUG=1` when you need it, and reserve more memory.
- Incremental compilation keeps Cargo's default, which is on for these builds. After a small edit, `cargo check -p af-web-app` takes 4 seconds instead of 66. It costs disk space: about 4 GB per checkout for `af-api` alone. Set `CARGO_INCREMENTAL=0` where disk space is short.
- `TMPDIR` is a private folder that is removed at the end, so write results elsewhere.
- Do not put it inside another lock such as `flock`. Two builds in one checkout still wait for each other, because Cargo locks its build folder.
- It needs Linux with a systemd user session. Anywhere else it says so and runs the command without limits.

### The Shared Folder

Build scripts of other projects can use the same budget. The folder is `$BUILD_SLOTS_DIR`, or `build-slots` in `$XDG_RUNTIME_DIR`.

- Hold `flock` on `admit.lock` to look at or change anything, for milliseconds only.
- Each build, waiting or running, has a file `job-<10-digit number>-<pid>`. The number is one more than the highest in use and sets the order. Its owner holds `flock` on the file until the build has ended, so a file that nobody holds belongs to a dead build and can be deleted. The build must not inherit that file descriptor.
- The file has `key=value` lines: `state` (`waiting` or `running`), `mem_mb`, `cpus`, `pid`, `since` (epoch seconds), `label`, and optionally `cgroup`. Ignore unknown keys.
- A build may start when no build with a lower number is waiting, its CPU threads fit, and `MemAvailable`, minus a margin, minus what running builds reserved but do not use yet, covers its reservation.
- The command runs with `BUILD_SLOTS_HELD=1`. A script that sees it takes no place of its own.

`~/.config/build-slots.conf` is optional and belongs to the machine: `margin_mb=` (memory that builds leave free, default 2048), `cpus=` (default all), and `extra_lock=<MB> <threads> <lock file>...`, which counts that much as taken while another tool holds one of the lock files.

---

## 1. Rust Control Plane & Plugin SDK Tests (`backend-rs`, `plugins/`)

The 12-crate workspace (`af-models`, `af-files`, `af-db`, `af-hardware`, `af-runner`, `af-release`, `af-host`, `af-cli`, `af-services`, `af-api`, `af-librespeed`, `af-transcode`) contains unit, security, and HTTP/IPC contract tests. CI (`.gitlab-ci.yml` and the workflows in `.github/workflows/`) runs parallel `cargo nextest` across workspace crates (with process-per-test isolation); local `cargo test` runs use `--test-threads=1` to avoid process-global SQLite/env collisions.

FlowAI CLI drivers are tested against fake executables, including the Landlock sandbox (those cases print `SKIPPED` on kernels without Landlock). No automated test uses a real signed-in Claude or Codex CLI, so check a driver change by hand against one.

```bash
cd backend-rs

# Lint the entire workspace (`.gitlab-ci.yml` and `release.yml` run `--workspace --all-targets`)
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

### Faster Checks While You Work

The compiler spends most of its time on the nested types of Leptos views. With `--cfg erase_components`, all views have one type, and Clippy for `af-web-app` needs about a third of the CPU time after an edit. Tests gain in a new checkout and after larger edits:

```bash
RUSTFLAGS="--cfg erase_components" cargo clippy --manifest-path frontend-rs/Cargo.toml -p af-web-app --target wasm32-unknown-unknown --locked -- -D warnings
RUSTFLAGS="--cfg erase_components" cargo test --manifest-path frontend-rs/Cargo.toml -p af-web-app --locked NAME
bash scripts/build_wasm_frontend.sh --fast --stage   # sets the switch itself; for browser tests and pictures
```

Name the crate you changed: `af-web-tab-streaming` or `af-web-tab-cluster` for those two tabs, `af-web-shared` for code that several tabs use, and `af-web-app` for every other tab.

WebKit runs such a bundle much more slowly than the normal form. On a busy machine, live specs can then run into their time limits, so leave out `--fast` for those.

The jobs `frontend-rs-lint` and `frontend-rs-tests` use the switch too. Releases and `frontend-rs-build` compile the normal form, and the two forms accept slightly different code:

| Code | With the switch | Normal form |
| :--- | :--- | :--- |
| `if` and `else` return the same element with other children or attributes | Compiles | Error E0308. Add `.into_any()` to both views. |
| A returned view borrows a local value, as in `view! { <b>{&name[..]}</b> }` | Compiles | Error E0597. Pass an owned value. |
| A return type names an element with its children, as in `View<HtmlElement<Div, (), (&'static str,)>>` | Error E0308. Return `impl IntoView`. | Compiles |

Use the switch only for `frontend-rs/`, because `RUSTFLAGS` replaces the linker settings in `backend-rs/.cargo/config.toml`. Cargo keeps the compiled packages of both forms side by side: changing the form compiles no package again, but takes more disk space.

`.gitlab-ci.yml` also runs `cargo audit` and `cargo deny check` for `frontend-rs/`, `backend-rs/` and `plugins/sdk-template-rust/backend/`, as the GitHub workflows do.

Native Rust tests exercise shared algorithms and state policies; they do not verify browser DOM rendering, and no Rust test reads the stylesheet (see [Design System: Enforcement](./design-system.md#enforcement)). Run Playwright against the built WASM assets staged in `web/dist/`.

---

## 3. Release, Marketplace & Shell Hygiene Suites (`tests/`)

```bash
# Verify bash -n syntax, zero active apt-key invocations, and zero NOPASSWD: ALL sudoers rules
# across setup/, deploy/, packages/, scripts/, and bin/ (.gitattributes sets LF line endings)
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
python3 -m unittest discover -s tests -p 'test_gitlab_installer.py' -v
python3 -m unittest discover -s tests -p 'test_youtube_packages.py' -v

# Local release-lifecycle smoke script (non-privileged temporary staging)
bash scripts/smoke_v4_release_lifecycle.sh
```

To list the suites that exist, run `git ls-files 'tests/test_*.py'`. A pattern that matches no file runs zero tests, so check the count in the output.

`tests/run_e2e.py` is not an offline check. It sends live HTTP requests to a running API and needs an administrator login. `scripts/run_embedded_e2e.sh` starts an isolated API and runs it for you; see [Test Infrastructure](../tests/TEST_INFRA.md).

---

## 4. Production Release Bundle (`scripts/build_gold.sh`)

`scripts/build_gold.sh` builds the WASM frontend, runs locked Rust tests for `backend-rs` and `frontend-rs`, and writes unpacked target directories (`dist/gold/<version>/linux-<arch>/` containing `aetherflow-api`, `bin/af`, `bin/speedtest-backend`, `bin/af-transcode`, external `web/dist/`, `config/`, `deploy/`, `packages/`, `plugins/telemetry-inspector/`, `.version`) plus release tarballs and `SHA256SUMS` under `dist/gold/<version>/` (overridable via `OUTPUT_DIR`). Note that `.gitlab-ci.yml` and `.github/workflows/ci.yml` build only `--bin aetherflow-api --bin af --bin speedtest-backend` (omitting `--bin af-transcode`).

```bash
bash scripts/build_gold.sh
```

---

## 5. Browser Verification Against Runtime Assets (`e2e/`)

Install the npm packages at the repository root and the three browsers once:

```bash
npm ci
(cd e2e && npx playwright install --with-deps chromium firefox webkit)
```

### Fixture-Backed Specs: A Web Bundle Is Enough

Every spec that is not a `*.live.spec.ts` runs the real compiled dashboard against mocked API answers. No Rust API and no database is needed:

```bash
bash scripts/install_wasm_build_tools.sh --ensure
bash scripts/build_wasm_frontend.sh --fast --stage   # fills web/dist; or set AETHERFLOW_WEB_DIST to another built bundle

cd e2e
npx playwright test tests/e2e/wasm.settings.spec.ts --project=chromium   # one spec
npm run test:e2e -- --project=chromium                                   # all fixture-backed specs
```

Without `PLAYWRIGHT_BASE_URL`, `e2e/playwright.config.ts` starts `e2e/static-server.mjs` on a free port and stops it when the run ends. That server sends the same status codes, security headers, cache rules, and compressed files as the API. It answers an API request that no fixture handled with `401`, as the API does for a signed-out browser. `tests/test_e2e_static_server.py` compares it with the Rust source.

Playwright starts one worker for every two CPU cores. Pass `--workers=4` on a shared machine. Outside CI, Playwright waits up to 15 seconds for an expected change instead of 5, because a busy machine starts the dashboard slowly. A run prints its results as a list, writes the HTML report to `e2e/playwright-report/`, and ends. `npx playwright show-report` opens the report.

### Live Specs: The Real API

`scripts/run_embedded_e2e.sh` runs against disposable temporary state and unconditionally keeps the privileged runner disabled (`--with-runner` exits `2`). It runs the live API checks in `tests/run_e2e.py` first, and then Playwright when you pass `--playwright`:

```bash
# Build the debug API binary, unless you use the one from a release archive
cargo build --manifest-path backend-rs/Cargo.toml --locked --bin aetherflow-api

bash scripts/run_embedded_e2e.sh \
  --binary backend-rs/target/debug/aetherflow-api \
  --static-dir web/dist \
  --port 18080 --playwright
```

**Choosing specs (`E2E_PLAYWRIGHT_SPECS`)**: `scripts/run_embedded_e2e.sh --playwright` runs only the live specs when `E2E_PLAYWRIGHT_SPECS` is unset or empty (it defaults to `[.]live[.]spec[.]ts$`). Set it to a list of spec paths relative to `e2e/`, or to `tests/e2e` for every spec. You can put Playwright options in the same variable, for example `--project=chromium tests/e2e/login.spec.ts`. The script sets `PLAYWRIGHT_BASE_URL`, so fixture-backed specs then get the bundle from the API.

A live spec started without `PLAYWRIGHT_BASE_URL` stops with a message that names this script.

### Playwright Specs

The specs live in `e2e/tests/e2e/`, and [Playwright E2E Suite](../e2e/tests/e2e/README.md) describes each one. List the current ones instead of relying on a number in the docs:

```bash
git ls-files 'e2e/tests/e2e/*.spec.ts'        # every spec
git ls-files 'e2e/tests/e2e/*.live.spec.ts'   # only the live specs
(cd e2e && npx playwright test --list)        # every test in each browser; needs npm ci, but no API and no bundle
```

- **Live specs (`*.live.spec.ts`)**: Run against the real Rust API. They cover sign-in, SQLite persistence, McBrowser operations, uploads and WASM worker hashing, service-worker cache boundaries, and the real Marketplace catalog. `wasm.body.live.spec.ts` and `wasm.share-body.live.spec.ts` pair mocked JSON metadata (`mockAetherFlow.ts`) with real streamed HTTP responses from an ephemeral same-origin loopback proxy.
- **Fixture-backed specs (every other `*.spec.ts`)**: Run the real compiled WASM dashboard against mocked API responses with service workers blocked.

`npm run typecheck` in `e2e/` checks the TypeScript.

### Pictures and Measurements of Many Views

`scripts/docs/capture_screenshots.mjs` opens the dashboard views with synthetic data, several at a time. It takes pictures in any browser size, theme, and browser, or runs a small function of yours on every view to measure something. Use it instead of a new script. See [its README](../scripts/docs/README.md).

**Not covered**: There are no screenshot comparisons, no automated accessibility scans, and no browser checks of the design rules. Those suites were deleted in December 2026. See [Design System: Enforcement](./design-system.md#enforcement) for what to check by hand.

> [!NOTE]
> Report native Rust unit tests, live API checks (`tests/run_e2e.py`), fixture-mocked Playwright specs, live `*.live.spec.ts` runs, and privileged QEMU/KVM VM drills separately—never merge mocked results into live browser or host pass totals.

---

## 6. What CI Runs

GitLab CI (`.gitlab-ci.yml`) checks merge requests, pushes to `master`, `main` and `nightly`, and pipelines started by hand:

| Job | What it runs |
| :--- | :--- |
| `release-routing` | Release, provenance, and `modern_stack.sh` Python suites. |
| `node-installers` | `bash -n` on `packages/common.sh` and `packages/lib/`, shell hygiene, and every `tests/test_*.py` suite. |
| `release-lifecycle-smoke` | `scripts/smoke_v4_release_lifecycle.sh`, build-tool and bootstrap suites, and shell hygiene. |
| `website` | Lint and build of `apps/website/`. |
| `frontend-rs-lint` | Format, Clippy (native and WASM), `cargo deny`, and `cargo audit` for `frontend-rs/`, with [one type for all views](#faster-checks-while-you-work). |
| `frontend-rs-tests` | `cargo test` for `frontend-rs/`, with one type for all views. |
| `backend-rs-checks` | `cargo deny`, `cargo audit`, format, Clippy, `cargo nextest`, and doc tests for `backend-rs/`, plus the Plugin SDK template. |
| `frontend-rs-build`, `backend-rs-build` | The WASM bundle and API binaries that the browser jobs use, plus `test_zero_go_cutover.py`. |
| `embedded-e2e` | E2E typecheck, the live API checks, and the live specs, in Chromium, Firefox, and WebKit. |
| `embedded-contracts` | The fixture-backed specs, in Chromium only. |

A push to `nightly`, which includes a merge, runs only `release-routing`, `release-lifecycle-smoke`, and `website`. The other jobs already ran on the merge request if its changes could affect them, and `release.yml` runs their checks again on the merged result. The workflows in `.github/workflows/` run the same browser jobs, and add the security and release pipelines.

### Which Jobs a Merge Request Runs

A merge request runs only the jobs its changed files can affect. Pushes to `master` and `main` and pipelines started by hand run every job.

| Jobs | Changes that do not start them |
| :--- | :--- |
| `release-routing`, `node-installers`, `release-lifecycle-smoke` | None: they always run. |
| `frontend-rs-lint`, `frontend-rs-tests` | `apps/`, backend crates other than `af-models`, `config/`, `deploy/`, `docs/`, `e2e/`, `packages/`, `plugins/`, `setup/`, `tests/` |
| `backend-rs-checks` | `apps/`, `docs/`, `e2e/`, `frontend-rs/`, `packages/`, `setup/`, most of `tests/` |
| `website` | `backend-rs/`, `config/` except `packages.json`, `deploy/`, `docs/` except `assets/`, `e2e/`, `frontend-rs/`, `packages/`, `plugins/`, `setup/`, `tests/` |
| Both builds and the browser jobs | `apps/website/`, `docs/`, `packages/` except `packages/system/`, `setup/`, most of `tests/` |

A `README.md`, `CHANGELOG.md`, or `SECURITY.md` starts only the jobs that always run, wherever it is.

The patterns are the `*_PATHS` variables at the top of `.gitlab-ci.yml`. They list the paths a job is known not to read, so a new top-level file or folder runs every job. So does a change to CI, `scripts/`, the toolchain, or a lockfile.

`tests/test_ci_job_paths.py` works out what each job reads and fails when a pattern leaves such a file out. This happens, for example, when a crate starts to embed a file from `docs/`. Take the path out of the ignored ones in the pattern that the test names.

The test follows scripts, `include_str!`, and paths that start with `../`. It cannot follow a path that a test puts together while it runs. Write such a path as one string, so that the test sees it.

When the frontend is unchanged, `frontend-rs-build` takes the bundle from an earlier job that built exactly the same files (`scripts/ci_wasm_bundle.py`) instead of building it again.

### GitLab's Hosted Machines

All GitLab jobs run on our own runner. For merge requests, the project CI/CD variable `HOSTED_MACHINES` with the value `on` moves `frontend-rs-lint`, `frontend-rs-tests`, and `frontend-rs-build` to machines that GitLab hosts. Leave "Protect variable" off when you create it. Our merge request branches are not protected, so GitLab would hide a protected variable from their pipelines and nothing would change. To go back to our own runner, delete the variable. Pipelines that already exist keep their machines.

`.gitlab/hosted-machines.yml` holds everything that differs there: the machine sizes, the container image, and the settings an empty machine needs. The scripts and rules stay in `.gitlab-ci.yml`, so a job runs the same checks on both kinds of machine.

Hosted machines use up the group's monthly compute minutes, about 45 for a change to the frontend. When the minutes are gone, these three jobs fail at once with "No more compute minutes available". Delete the variable and start a new pipeline. Our own runner needs no minutes.

---

## 7. Specialized Validation & Guest Drill Runbooks

Shared VM/guest helper modules live under `scripts/lib/` (`vm_guest_common.py`, `vm_lifecycle_evaluators.py`, `vm_matrix_helpers.py`, `vm_remote_engine.py`).

- **[Test Infrastructure (`tests/TEST_INFRA.md`)](../tests/TEST_INFRA.md)**: Live API checks (`tests/run_e2e.py`) and the expected behavior of each platform feature. [`tests/TEST_READY.md`](../tests/TEST_READY.md) is the `v4.0.3` report from the static contract suite, which no longer exists.
- **[Playwright E2E Suite (`e2e/tests/e2e/README.md`)](../e2e/tests/e2e/README.md)**: Live and fixture-mocked browser verification specs.
- **[Documentation Screenshot Tooling (`scripts/docs/README.md`)](../scripts/docs/README.md)**: Synthetic 1440p dashboard screenshots and annotated workflow guides.
- **[Streaming Validation Gate](./streaming-validation.md)**: Scoped and integrated streaming verification via `scripts/validate-streaming.sh`.
- **[Clean-Host KVM Matrix Testing](./v4-clean-host-testing.md)**: Four-OS QEMU/KVM clean-host bootstrap, upgrade, and rollback drills (`scripts/v4_vm_matrix.py`).
- **[Lifecycle & Self-Update Guest Drills](./v4-lifecycle-testing.md)**: Disposable guest drills for transient-unit self-updates and rollback recovery (`scripts/v4_lifecycle_guest_drills.py`).
- **[Privileged Guest Drills](./v4-privileged-testing.md)**: Disposable guest drills for `af-runner` socket authorization, live WAL backups, and quiesced restores (`scripts/v4_privileged_guest_drills.py`).
- **[Native Package Guest Drills](./v4-native-package-testing.md)**: Clean-guest lifecycle verification for native Rust package recipes (`scripts/v4_native_package_guest_drills.py`).
