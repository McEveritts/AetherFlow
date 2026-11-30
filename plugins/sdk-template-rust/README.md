# {{PLUGIN_NAME}} (Rust Plugin SDK Template)

Standard AetherFlow Rust plugin scaffold (`plugins/sdk-template-rust`), the sole supported first-party AetherFlow plugin SDK.

## Security & Runtime Architecture (`backend-rs` v4.0.3)

Template plugins follow the canonical [AetherFlow Plugin Security & Isolation Contract](../README.md#security--isolation-contract) (root-owned `plugin.manifest.json`, domain-separated scoped `plugin` tokens mounted via `AETHERFLOW_PLUGIN_TOKEN_FILE=/run/aetherflow-plugin-token/runtime.token`, `af-runner` transient `DynamicUser=yes` units with `SocketBindDeny`/`IPAddressDeny`, sandboxed `<iframe sandbox="allow-scripts">` UI + `postMessage` bridge, and 2 MiB loopback reverse proxy). Template-specific operational details:

- **Standalone Local Development**: Outside `af-runner`, `cd` into `backend/`, export `../.env.example` into your shell (`set -a; source ../.env.example; set +a`; `main.rs` reads process env directly, using `PLUGIN_PORT=21000` in `.env.example` or `9123` when unset), and run `cargo run`. Mint `AETHERFLOW_PLUGIN_TOKEN` via `POST /api/v1/admin/plugins/<id>/token` against a running API before calling `/snapshot` (`/healthz` and `/status` need no token).
- **Self-Contained Frontend & Proxy**: Customize `frontend/dist/index.html` using `AF_PLUGIN_READY` / `AF_PLUGIN_SIZE` / `AF_PLUGIN_INIT` and `AF_PLUGIN_PROXY_REQUEST` (`GET|POST|PUT|DELETE`; optional JSON `body` on `POST`/`PUT`) without any Node.js build step; see [AetherFlow Plugin SDK](../README.md) for the full `plugin.manifest.json`, `postMessage`, and `runtime_status: "external"` specs.

## Layout

- `plugin.manifest.json`: Declarative plugin metadata, contract version, permissions, method-bound `api_scopes`, `frontend.entry` / `frontend.bundle` (`frontend/dist/index.html`), and lifecycle hook paths.
- `backend/`: Rust HTTP companion service (`axum` + `reqwest` + `tokio`) exposing three endpoints:
  - `/healthz` and `/status`: Return identical `HealthResponse` JSON (`status`, `plugin_id`, `plugin_name`, `sdk`, `runtime_mode`, `auth_token_configured`) for liveness/readiness probes and the host bridge check.
  - `/snapshot`: Returns `SnapshotResponse` JSON by querying `GET /api/v1/auth/system/metrics` and `GET /api/v1/public/marketplace` via `AetherFlowClient`.
  - `Cargo.toml`: Standalone Cargo manifest (`[workspace]` isolated so it does not mutate `backend-rs/Cargo.toml`).
  - `src/lib.rs`: Typed `AetherFlowClient`, endpoint path constants, configuration parser, HTTP router, and unit tests.
  - `src/main.rs`: Binary entrypoint reading `AETHERFLOW_API_BASE_URL` (default `http://127.0.0.1:8080`), `AETHERFLOW_PLUGIN_TOKEN_FILE` (preferred; re-read on every request by `AetherFlowClient::from_config`), `AETHERFLOW_PLUGIN_TOKEN` (standalone dev fallback), `AETHERFLOW_ALLOW_INSECURE_API_URL=1` (**isolated standalone local development only** — never enable on runner-managed production units because it permits non-loopback `http://` URLs), `PLUGIN_BIND_ADDR` (default `127.0.0.1`), and `PLUGIN_PORT` (default `9123`; `.env.example` sets `21000`).
  - `hooks/start.sh` & `hooks/stop.sh`: Lifecycle scripts executed inside the runner-managed transient systemd unit.
- `frontend/dist/index.html`: Self-contained sandboxed HTML/CSS/JS companion UI speaking `AF_PLUGIN_READY`, `AF_PLUGIN_SIZE`, `AF_PLUGIN_INIT`, `AF_PLUGIN_PROXY_REQUEST`, and `AF_PLUGIN_PROXY_RESPONSE` over `window.parent.postMessage` (no Node.js build step required).
- `.env.example`: Environment variable template for standalone local development.

## AetherFlow HTTP Contracts Used

| Route | Auth Contract | Purpose |
| :--- | :--- | :--- |
| `GET /api/v1/public/marketplace` | Optional `Authorization: Bearer <scoped_plugin_token>` (`marketplace:read`) | Unauthenticated requests return redacted public catalog metadata only (`status: "not_installed"`, `inventory_known: false`); live installation state requires `marketplace:read` auth (add `?require_auth=1` to fail closed with `401`) |
| `GET /api/v1/auth/system/metrics` | `Authorization: Bearer <scoped_plugin_token>` | Reads live CPU, memory, disk, swap, and uptime telemetry |

## Development & Verification Flow

1. Generate a Rust plugin scaffold (defaults to `rust`):
   ```bash
   bash scripts/create-plugin-sdk.sh my-plugin "My Plugin" plugins/my-plugin
   ```
2. Run unit and contract tests in `backend/`:
   ```bash
   cd plugins/my-plugin/backend
   cargo test
   ```
3. Build the release binary (`af-runner` automatically probes `backend/target/{release,debug}/<binary_name>` and falls back to `bin/<binary_name>` if absent; `plugin.manifest.json` has no `../bin/` path field because `backend.binary_name` must be a bare filename):
   ```bash
   cd plugins/my-plugin/backend
   cargo build --release
   # Optional: place the built binary in ../bin/ to use the runner's built-in bin/<binary_name> fallback
   mkdir -p ../bin
   cp target/release/aetherflow-plugin-my-plugin ../bin/
   ```
4. Deploy the plugin directory under `AETHERFLOW_PLUGINS_DIR` (or the API's `plugins/` directory) with `root:root` ownership and `o+rx` (`0755`) traversal on a Linux host with cgroup v2 and `systemd >= 249` (see [Security & Isolation Contract](../README.md#security--isolation-contract)), then enable and start it from **Marketplace → Installed Plugins** (or `POST /api/v1/admin/plugins/my-plugin/control` with `{"action":"start"}`).
