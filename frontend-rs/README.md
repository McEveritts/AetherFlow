# AetherFlow WASM Frontend

The production dashboard uses Rust and Leptos. Trunk builds the application and its dedicated WASM workers; Tailwind produces the stylesheet. The Playwright browser test harness lives in `e2e/` ([E2E README](../e2e/tests/e2e/README.md)), and styling/architecture contracts live in [Design System](../docs/design-system.md) and [System Architecture](../docs/architecture.md). CI and release builds use `frontend-rs/` (`cargo test --manifest-path frontend-rs/Cargo.toml --workspace --locked` and `bash scripts/build_wasm_frontend.sh --stage`) for the dashboard. The separate marketing site remains in `apps/website/`.

## Workspace Crates

| Crate | Responsibility |
| :--- | :--- |
| `af-web-app` | Application shell, authentication, public routes, and all dashboard tabs except Streaming and Cluster. |
| `af-web-tab-streaming`, `af-web-tab-cluster` | The Streaming tab and the Cluster tab. |
| `af-web-shared` | Session and server state, API resources, form controls, and localized components that several tabs use. |
| `af-web-core` | API and WebSocket policies, locale catalogs, drafts, and shared algorithms. |
| `af-web-ui` | Accessible controls, tables, editor, charts, and topology views. |
| `af-web-worker` | Background search, sorting, hashing, and upload work. |

## Build and Verification

Prerequisites (Linux `x86_64`/`arm64`): pinned Rust toolchain + `wasm32-unknown-unknown` target + `trunk`, `wasm-bindgen`, `wasm-opt`, and standalone `tailwindcss` (installed via `scripts/install_wasm_build_tools.sh --ensure` into `/usr/local/lib/aetherflow-wasm-tools/bin` or `~/.cache/aetherflow-wasm-tools/bin`; prepend that `bin/` directory to `PATH` when invoking `trunk` directly) and `python3` (for asset finalization; also run root `npm ci` + Playwright install before `--playwright`). Run from the repository root:

```bash
bash scripts/install_wasm_build_tools.sh --ensure
cargo fmt --manifest-path frontend-rs/Cargo.toml --all -- --check
cargo test --manifest-path frontend-rs/Cargo.toml --workspace --locked
cargo clippy --manifest-path frontend-rs/Cargo.toml --workspace --all-targets --locked -- -D warnings
cargo clippy --manifest-path frontend-rs/Cargo.toml --workspace --target wasm32-unknown-unknown --locked -- -D warnings
bash scripts/build_wasm_frontend.sh --stage
```

### Quick Builds While You Work

```bash
bash scripts/build_wasm_frontend.sh --fast           # bundle in frontend-rs/dist
bash scripts/build_wasm_frontend.sh --fast --stage   # and a copy in web/dist
```

`--fast` compiles incrementally with little optimization, passes `--cfg erase_components` (Leptos then gives all views one type, which is far less work for the compiler), and skips `wasm-opt` and the `.gz` and `.br` files. The bundle is larger and starts more slowly: the sign-in form took about 1.3 times as long in Chromium and Firefox and 1.7 times in WebKit. Judge speed on the normal bundle. A quick bundle contains `fast-bundle.txt`; `scripts/build_gold.sh` and `scripts/check_wasm_size.py` refuse a bundle with that file. The first run compiles all dependencies again, because Cargo keeps them apart from those of the normal build. Clippy and tests have [a faster form](../docs/testing.md#faster-checks-while-you-work) with the same switch.

`scripts/install_wasm_build_tools.sh` verifies pinned tool downloads (`trunk`, `wasm-bindgen`, `wasm-opt`, and `tailwindcss` on Linux `x86_64`/`arm64`) and installs the `wasm32-unknown-unknown` target. Trunk's `post_build` hook (`frontend-rs/Trunk.toml`) runs `scripts/finalize_wasm_assets.py` automatically on `trunk build` (`--locales-only` is a mode flag on `scripts/build_wasm_frontend.sh` and `scripts/finalize_wasm_assets.py`, not on `trunk build`) to externalize bootstrap JS, verify integrity references, strip development metadata, and publish lazy locale catalogs.

Separately, `scripts/build_wasm_frontend.sh` runs the `compress-assets` example of `af-web-core` after Trunk finishes to generate Brotli (`.br`) sidecars in `frontend-rs/dist/` for `.wasm`, `.js`, `.css`, `.json`, and `.svg` assets (raw `trunk build` skips `.br` sidecars); `--stage` then publishes the complete `frontend-rs/dist/` bundle (including `.br` sidecars) to `web/dist/`.

## Release Artifact Layout

The packaged release layout keeps the UI assets separate from the API and companion binaries (`scripts/build_gold.sh`, `.github/workflows/release.yml`):

```text
release/
  aetherflow-api
  .version
  bin/
    af
    speedtest-backend
    af-transcode
  config/
  deploy/
  packages/
  plugins/
    telemetry-inspector/
  web/dist/
    index.html
    af-web-app-<hash>.js
    af-web-app_bg-<hash>.wasm
    ... workers, styles, locales, icons, and .br sidecars
```

`aetherflow-api` reads `web/dist` beside its executable by default. Set `STATIC_DIR` to an explicit asset directory for development or a separately managed bundle; an invalid override returns an unavailable-frontend response rather than falling back to another directory. Backend compilation and API unit tests do not require a built frontend.

## Embedded Local E2E Harness

For a local API executable, set `STATIC_DIR="$PWD/frontend-rs/dist"` alongside required API environment variables (`JWT_SECRET`, `AES_MASTER_KEY`, `ALLOWED_HOSTS`; see [Configuration Reference](../docs/configuration.md)). To test a packaged release layout in isolated temporary state:

```bash
bash scripts/run_embedded_e2e.sh \
  --binary /path/to/release/aetherflow-api \
  --static-dir /path/to/release/web/dist \
  --port 18080 --playwright
```

`scripts/run_embedded_e2e.sh` retains its historical filename and unconditionally keeps the privileged runner disabled (`--with-runner` exits with code `2`). Prerequisite: run `npm ci` at the repo root and install all three Playwright engines (`(cd e2e && npx playwright install --with-deps chromium firefox webkit)`, matching `e2e/playwright.config.ts`; or pass `--project=chromium` when invoking `playwright test` directly for Chromium only).

By default, `--playwright` sets `E2E_PLAYWRIGHT_SPECS` to `[.]live[.]spec[.]ts$`, running the live specs (`embedded.live.spec.ts` and `wasm.*.live.spec.ts`) against a disposable SQLite database. Pass a non-empty override (for example `E2E_PLAYWRIGHT_SPECS="tests/e2e"` or `E2E_PLAYWRIGHT_SPECS="[.]spec[.]ts$"`, since Bash `${VAR:-default}` treats `""` as unset) to run every spec, including the fixture-backed ones such as `wasm.cluster.spec.ts` and `wasm.peer-switching.spec.ts`. List them with `git ls-files 'e2e/tests/e2e/*.spec.ts'`. See [`docs/testing.md`](../docs/testing.md) and [`e2e/tests/e2e/README.md`](../e2e/tests/e2e/README.md).

## Reproducibility

To compare two clean builds, run the verifier with the pinned Rust compiler and WASM tools using a **nonexistent** canonical build path outside the checkout (the script rejects any pre-existing directory, including an empty one, and any pre-existing `<canonical>.cargo-home`):

```bash
python3 scripts/verify_wasm_reproducibility.py \
  --canonical-path "$HOME/.cache/af-repro/workspace" \
  --output "$HOME/.cache/af-repro/run-001"
```

The verifier retains both complete outputs and logs, isolates Cargo's dependency cache, and compares every asset and compression sidecar by building fresh source and target trees sequentially at the same absolute path. Equality holds for the recorded host, toolchain, libraries, and canonical path; separate checkout paths can produce different WASM bytes despite path remapping. Reuse the same `--canonical-path` across runs and supply a fresh `--output` directory each time.
