# Playwright E2E Suite

Browser verification for the 4-crate Leptos Rust WebAssembly dashboard (`frontend-rs/`) served by the pure-Rust `aetherflow-api` control plane (`web/dist/`).

See [Testing AetherFlow](../../../docs/testing.md) for the broader Rust, Python, and release-bundle test suite.

## Test Suites (22 Specs Total · 68 Tests)

`e2e/tests/e2e/` contains **22** Playwright spec files (**68** tests) split into live/mixed-stream API integration specs and deterministic fixture-backed contract & security specs:

- **Live & Mixed-Stream E2E (`7` `*.live.spec.ts` specs · `23` tests)**:
  - `embedded.live.spec.ts`: Core end-to-end verification against a live `aetherflow-api` and disposable SQLite database (cold WASM startup, bundled OpenAPI viewer CSP, selected WASM bundle/worker/CSP/caching/encoding invariants, HttpOnly session login, telemetry history & WebSocket reconnect, cross-tab account-switch upload cancellation on injected `403 CSRF_INVALID`, public WAV share audio preview under production CSP, persisted backups/avatar/OIDC app management, live service-worker cache boundaries, and unmarked plugin-proxy 401 behavior).
  - `wasm.body.live.spec.ts`, `wasm.cache.live.spec.ts`, `wasm.persistence.live.spec.ts`, `wasm.share-body.live.spec.ts`, `wasm.upload.live.spec.ts`, `wasm.worker.live.spec.ts`: Focused suites covering real streamed portability archive abort/completion (`wasm.body`), service-worker cache & UA boundaries (`wasm.cache`), SQLite Users/Notifications persistence (`wasm.persistence`), public share streamed preview caps & URL revocation (`wasm.share-body`), resumable TUS overwrite/error policy uploads (`wasm.upload`), and dedicated WASM worker native-error fallback (`wasm.worker`). Note that `wasm.body.live.spec.ts` and `wasm.share-body.live.spec.ts` combine mocked JSON metadata (`support/mockAetherFlow.ts`) with real streamed HTTP responses from an ephemeral same-origin loopback proxy.
- **Deterministic API-Fixture Security, Functional & Parity Specs (`15` specs · `45` tests)**:
  - **Core & Auth**: `login.spec.ts`, `oauth.spec.ts`, `wasm.oidc-device-inbox.spec.ts`, `wasm.recovery.spec.ts`, `wasm.session.spec.ts`.
  - **Peer Clustering & Server Switching**: `wasm.cluster.spec.ts` (endpoint updates, confirmed link revocation, grant editor security contracts, local-storage confinement) and `wasm.peer-switching.spec.ts` (active-server switcher, `SERVER_EPOCH` active-server epoch token / `AreaFence` per-tab stale-response discard guard, WebSocket close code 4403 revocation, TUS Location SSRF validation, remote public-origin share enforcement, and upload abort across Write→Read→Write transitions).
  - **Dashboard Contracts, Security & Parity**: `wasm.history.spec.ts`, `wasm.mcbrowser-parity.spec.ts`, `wasm.network.spec.ts`, `wasm.operator-parity.spec.ts`, `wasm.parity.spec.ts`, `wasm.settings.spec.ts`, `wasm.share.spec.ts`, `wasm.workflows.spec.ts`.

## Browser Matrix

`e2e/playwright.config.ts` defines three projects (`chromium`, `firefox`, `webkit`). In `.github/workflows/ci.yml`:

- **`embedded-e2e`** runs `[.]live[.]spec[.]ts$` across `chromium`, `firefox`, and `webkit` against the live isolated Rust API and external WASM bundle.
- **`embedded-contracts`** runs non-live contract specs on `chromium` (`1/1`, `--workers=2`).

## Running the Suite

`e2e/playwright.config.ts` requires `PLAYWRIGHT_BASE_URL` pointing to a running `aetherflow-api` serving a staged `web/dist` bundle (there is no Node.js dev server).

### Recommended: Automated Isolated Rust API + Playwright Runner

From the repository root:

```bash
npm ci
(cd e2e && npx playwright install --with-deps chromium firefox webkit)

# Default: runs the 7 *.live.spec.ts specs (E2E_PLAYWRIGHT_SPECS defaults via :- to [.]live[.]spec[.]ts$)
bash scripts/run_embedded_e2e.sh \
  --binary /path/to/release/aetherflow-api \
  --static-dir /path/to/release/web/dist \
  --port 18080 --playwright

# Run all 22 specs (pass a non-empty filter/path relative to e2e/; empty "" falls back to [.]live[.]spec[.]ts$)
E2E_PLAYWRIGHT_SPECS="tests/e2e" bash scripts/run_embedded_e2e.sh \
  --binary /path/to/release/aetherflow-api \
  --static-dir /path/to/release/web/dist \
  --port 18080 --playwright

# Run targeted fixture specs (for example Peer Clustering and server switching)
E2E_PLAYWRIGHT_SPECS="tests/e2e/wasm.cluster.spec.ts tests/e2e/wasm.peer-switching.spec.ts" \
bash scripts/run_embedded_e2e.sh \
  --binary /path/to/release/aetherflow-api \
  --static-dir /path/to/release/web/dist \
  --port 18080 --playwright
```

### Direct Playwright & npm Scripts Inside `e2e/`

With an isolated Rust API already serving `web/dist` (note: `npm run test:e2e` includes `*.live.spec.ts`, which require harness-injected environment variables from `scripts/run_embedded_e2e.sh --playwright`; against a standalone server, invoke fixture-backed specs explicitly):

```bash
cd e2e
PLAYWRIGHT_BASE_URL=http://127.0.0.1:18080 npx playwright test \
  tests/e2e/login.spec.ts tests/e2e/oauth.spec.ts tests/e2e/wasm.cluster.spec.ts tests/e2e/wasm.peer-switching.spec.ts
npm run typecheck
```

## Notes

- Fixture-backed specs intercept API routes via `e2e/tests/e2e/support/mockAetherFlow.ts` (assisted by `support/menus.ts` for `[popover]` overflow menus and `support/settings.ts` for Settings/locale helpers) and block service workers (`serviceWorkers: 'block'` in `e2e/playwright.config.ts`) so rendering stays deterministic. The `*.live.spec.ts` suites test against the live Rust API without general API mocking—except `wasm.body.live.spec.ts` and `wasm.share-body.live.spec.ts` (mocked metadata + real loopback stream), targeted `page.route` fault injection (such as cross-tab `403 CSRF_INVALID` upload cancellation), and service-worker enabling in `wasm.cache.live.spec.ts`.
