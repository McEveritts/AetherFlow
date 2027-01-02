# Playwright E2E Suite

Browser verification for the 4-crate Leptos Rust WebAssembly dashboard (`frontend-rs/`) served by the pure-Rust `aetherflow-api` control plane (`web/dist/`).

See [Testing AetherFlow](../../../docs/testing.md) for the broader Rust, Python, and release-bundle test suite.

## Test Suites

List the current specs with `git ls-files 'e2e/tests/e2e/*.spec.ts'` from the repository root, or every test with `npx playwright test --list` from `e2e/` (no API and no bundle needed). When you add or remove a spec, update this list.

- **Live & Mixed-Stream E2E (`*.live.spec.ts`)**:
  - `embedded.live.spec.ts`: Core end-to-end verification against a live `aetherflow-api` and disposable SQLite database (cold WASM startup, bundled OpenAPI viewer CSP, selected WASM bundle/worker/CSP/caching/encoding invariants, HttpOnly session login, telemetry history & WebSocket reconnect, cross-tab account-switch upload cancellation on injected `403 CSRF_INVALID`, public WAV share audio preview under production CSP, persisted backups/avatar/OIDC app management, live service-worker cache boundaries, and unmarked plugin-proxy 401 behavior).
  - `wasm.marketplace.live.spec.ts`: The real Marketplace catalog on the real API (every package and icon, search and filters, Nightly channels, and per-app traffic on Overview). It never sends a package install, update, repair, or removal.
  - `wasm.body.live.spec.ts`, `wasm.cache.live.spec.ts`, `wasm.persistence.live.spec.ts`, `wasm.share-body.live.spec.ts`, `wasm.upload.live.spec.ts`, `wasm.worker.live.spec.ts`: Focused suites covering real streamed portability archive abort/completion (`wasm.body`), service-worker cache & UA boundaries (`wasm.cache`), SQLite Users/Notifications persistence (`wasm.persistence`), public share streamed preview caps & URL revocation (`wasm.share-body`), resumable TUS overwrite/error policy uploads (`wasm.upload`), dedicated WASM worker native-error fallback (`wasm.worker`), and recovery when a file the app needs does not load (`wasm.startup.live.spec.ts`). Note that `wasm.body.live.spec.ts` and `wasm.share-body.live.spec.ts` combine mocked JSON metadata (`support/mockAetherFlow.ts`) with real streamed HTTP responses from an ephemeral same-origin loopback proxy.
- **Deterministic API-Fixture Security, Functional & Parity Specs (every other `*.spec.ts`)**:
  - **Core & Auth**: `login.spec.ts`, `oauth.spec.ts`, `wasm.oidc-device-inbox.spec.ts`, `wasm.recovery.spec.ts`, `wasm.session.spec.ts`, `wasm.startup.spec.ts` (loading screen, WASM download, crash page, and session checks the server does not answer).
  - **Peer Clustering & Server Switching**: `wasm.cluster.spec.ts` (endpoint updates, confirmed link revocation, grant editor security contracts, local-storage confinement) and `wasm.peer-switching.spec.ts` (active-server switcher, `SERVER_EPOCH` active-server epoch token / `AreaFence` per-tab stale-response discard guard, WebSocket close code 4403 revocation, TUS Location SSRF validation, remote public-origin share enforcement, and upload abort across Write→Read→Write transitions).
  - **Marketplace**: `wasm.marketplace.spec.ts` (catalog states, install, update, repair, and removal, live progress and lost connections, busy hosts and failed jobs, Stable/Nightly switching, and Overview traffic).
  - **Dashboard Contracts, Security & Parity**: `wasm.assistant.spec.ts` (chat, notification and AI provider answers the dashboard cannot read), `wasm.background.spec.ts` (a hidden tab stops polling, catches up when it is shown, and still follows a running job), `wasm.files-unreadable.spec.ts` (McBrowser and File Share keep the readable files of a folder and count the others), `wasm.history.spec.ts` (a held CSV download is dropped when the session changes), `wasm.inbox.spec.ts` (approval requests that cannot be fully read offer no Approve; the number of waiting requests follows live events), `wasm.mcbrowser-parity.spec.ts`, `wasm.network.spec.ts`, `wasm.operator-parity.spec.ts` (restart receipts, app launch links, and live telemetry, transcode progress and blueprint sync answers the dashboard cannot read), `wasm.parity.spec.ts`, `wasm.settings.spec.ts` (settings saves that lose a race, 2FA enrollment, session revocation, an update launch with an unreadable answer, and account, backup, scan, user and audit answers the dashboard cannot read), `wasm.share.spec.ts`, `wasm.workflows.spec.ts`.

There are no screenshot, accessibility, or design-rule specs. They were deleted in December 2026; see [Design System: Enforcement](../../../docs/design-system.md#enforcement).

## Browser Matrix

`e2e/playwright.config.ts` defines three projects (`chromium`, `firefox`, `webkit`). `.gitea/workflows/ci.yml` and `.github/workflows/ci.yml` both run these two jobs:

- **`embedded-e2e`** runs `[.]live[.]spec[.]ts$` across `chromium`, `firefox`, and `webkit` against the live isolated Rust API and external WASM bundle.
- **`embedded-contracts`** runs non-live contract specs on `chromium` (`1/1`, `--workers=2`).

## Running the Suite

Install the npm packages and the browsers once, from the repository root:

```bash
npm ci
(cd e2e && npx playwright install --with-deps chromium firefox webkit)
```

### Fixture-Backed Specs

They need a built bundle and no API. `e2e/static-server.mjs` serves `web/dist`, or the folder in `AETHERFLOW_WEB_DIST`, with the same status codes and headers as the API:

```bash
bash scripts/build_wasm_frontend.sh --fast --stage   # only when web/dist has no bundle

cd e2e
npx playwright test tests/e2e/login.spec.ts tests/e2e/wasm.cluster.spec.ts --project=chromium
npm run test:e2e -- --project=chromium --workers=4   # all fixture-backed specs
npm run typecheck
```

### Live Specs

They need `scripts/run_embedded_e2e.sh`, which starts an isolated API with a disposable database and sets the variables that the specs read:

```bash
# Default: runs the *.live.spec.ts specs (E2E_PLAYWRIGHT_SPECS defaults via :- to [.]live[.]spec[.]ts$)
bash scripts/run_embedded_e2e.sh \
  --binary /path/to/release/aetherflow-api \
  --static-dir /path/to/release/web/dist \
  --port 18080 --playwright

# Run every spec (pass a non-empty filter/path relative to e2e/; empty "" falls back to [.]live[.]spec[.]ts$)
E2E_PLAYWRIGHT_SPECS="tests/e2e" bash scripts/run_embedded_e2e.sh \
  --binary /path/to/release/aetherflow-api \
  --static-dir /path/to/release/web/dist \
  --port 18080 --playwright
```

With `PLAYWRIGHT_BASE_URL` set, Playwright uses that server and does not start its own. Every live spec must import `support/live.ts` first. It stops the run when no API is given.

## Notes

- A fixture-backed spec must answer every API request that matters to it. The static server answers the others with `401`, as the API does for a signed-out browser.
- Fixture-backed specs intercept API routes via `e2e/tests/e2e/support/mockAetherFlow.ts` (assisted by `support/menus.ts` for `[popover]` overflow menus and `support/settings.ts` for Settings/locale helpers) and block service workers (`serviceWorkers: 'block'` in `e2e/playwright.config.ts`) so rendering stays deterministic. The `*.live.spec.ts` suites test against the live Rust API without general API mocking—except `wasm.body.live.spec.ts` and `wasm.share-body.live.spec.ts` (mocked metadata + real loopback stream), targeted `page.route` fault injection (such as cross-tab `403 CSRF_INVALID` upload cancellation), and service-worker enabling in `wasm.cache.live.spec.ts`.
