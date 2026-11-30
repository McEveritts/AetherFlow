# AetherFlow Plugin SDK

Community plugins live under `plugins/<plugin-id>/` and are discovered and validated by the AetherFlow Rust control plane (`backend-rs`). Directory discovery checks `AETHERFLOW_PLUGINS_DIR` first, then `AETHERFLOW_FS_ROOT` (isolated test/chroot root override probing `plugins/`, `opt/AetherFlow/current/plugins`, and `opt/AetherFlow/plugins` and returning immediately when non-empty/non-`/` without falling through), and otherwise checks `<exe-dir>/plugins`, `cwd/plugins`, `cwd/../plugins`, `cwd/../../plugins`, `/opt/AetherFlow/current/plugins`, and `/opt/AetherFlow/plugins`; set `AETHERFLOW_PLUGINS_DIR` outside versioned release directories (`/opt/AetherFlow/releases/<epoch>`) so custom plugins persist across upgrades.

## Scaffolding a Plugin

Rust (`plugins/sdk-template-rust/`) is the sole supported first-party plugin SDK. Generate a plugin scaffold (the optional 4th SDK argument defaults to `rust`):

```bash
bash scripts/create-plugin-sdk.sh my-plugin "My Plugin" plugins/my-plugin
# or explicitly:
bash scripts/create-plugin-sdk.sh my-plugin "My Plugin" plugins/my-plugin rust
```

## Security & Isolation Contract

1. **Manifest, Path & Ownership Validation**:
   - Each plugin directory must contain a non-symlink `plugin.manifest.json` whose `id` matches the directory name (`^[a-z0-9][a-z0-9-_]{1,62}$`).
   - All declared relative paths (`lifecycle_hooks.on_start`, `lifecycle_hooks.on_stop`, `backend.manifest_path`, `backend.entry`, `frontend.entry`, `frontend.bundle`) must resolve inside the canonical plugin directory without symlink escapes or traversal (`..`); `backend.binary_name` is validated as a bare filename (slashes `/` and `\` are forbidden) used to probe candidate paths within the plugin directory.
   - Outside isolated test environments, `af-api` and `af-runner` require root (`uid=0`) ownership and reject world-writable or non-root-group-writable permissions across the plugins root, `<plugin-id>/`, manifests, and executables. Because `DynamicUser=yes` runs under an ephemeral non-root/non-`aetherflow` UID, `af-runner` also requires `o+rx` (`0755`) on `<plugin-id>/`, traversed subdirectories, and `backend.binary_name`, plus `o+r` (`0644`/`0755`) on hooks — never store secrets inside `plugins/<plugin-id>/` (use `AETHERFLOW_PLUGIN_TOKEN_FILE` or `PLUGIN_STATE_DIR` `0700`).
2. **Short-Lived Scoped Plugin Tokens**:
   - Plugins use a dedicated credential class (`typ: "plugin"`, `iss: "aetherflow-plugin"`, `aud: "aetherflow-plugin-api"`) signed with an HMAC-derived plugin subkey and bound to the verified `plugin.manifest.json` and database `token_epoch` (default TTL `300s`, clamped to `30..=900s`).
   - **Never** pass an operator `aetherflow_session` JWT to a plugin.
   - **Managed runtime delivery**: `af-runner` delivers rotating tokens via a read-only file mount at `AETHERFLOW_PLUGIN_TOKEN_FILE=/run/aetherflow-plugin-token/runtime.token` (never in process environment variables, `argv`, or logs). The `AETHERFLOW_PLUGIN_TOKEN` environment variable is for standalone local development only.
   - **Permission-bound `api_scopes` & default-deny list**: Each entry accepts `"<METHOD> <route>"`, `"<route>"` (defaults to `GET`), or `{"method": "...", "route": "..."}` and must fall within declared `permissions` (`telemetry:read` / `system:read` -> `/api/v1/auth/system/{metrics,hardware}` + `/api/v1/auth/services`; `system:metrics:read` -> `/api/v1/auth/system/metrics`; `system:hardware:read` -> `/api/v1/auth/system/hardware`; `services:read` -> `/api/v1/auth/services`; `packages:read` -> `/api/v1/auth/packages`; `marketplace:read` -> `/api/v1/public/marketplace`; `notifications:{read,write}` -> `/api/v1/auth/notifications`).
     - `notifications:read` authorizes `GET`/`HEAD` only while `notifications:write` authorizes non-`GET`/`HEAD` mutations only (`POST`/`PUT`/`PATCH`/`DELETE`; `write` does not imply `read`). Any manifest permission ending in `:write`, `:control`, or `:admin` elevates `/api/v1/auth/plugins/:id/{ui,proxy}` and `/plugins/:id/{ui,proxy}` to administrator-only (`403 FORBIDDEN` for non-admins).
   - **Default-denied route prefixes (`DEFAULT_DENY_ROUTE_PREFIXES`, `/api/v1/*` and `/api/*`)**: Unconditionally block `/admin`, `/ingress`, `/auth/session`, `/auth/sessions`, `/auth/refresh`, `/auth/logout`, `/auth/ws`, `/auth/profile`, `/auth/user/2fa`, `/auth/oidc`, `/auth/plugins`, `/plugins`, plus non-`GET`/`HEAD` writes on `/auth/{packages,services,system/update,deploy}`.
   - Stopping or disabling a plugin immediately increments `token_epoch` and revokes all active plugin `jti`s.
3. **Independent OS & Filesystem Isolation (`af-runner` + Transient `systemd` Units)**:
   - Managed plugin backends and `lifecycle_hooks.on_stop` hooks are never spawned directly by `af-api` as the `aetherflow` OS user. `af-api` delegates lifecycle management to `aetherflow-runner.service` (`/v1/plugins/{start,stop,status,token}`), which independently verifies `plugin.manifest.json` and launches each managed plugin inside a transient `aetherflow-plugin-<plugin-id>.service` unit.
   - Each managed unit enforces `DynamicUser=yes` (unique unprivileged UID/GID distinct from `root`, `aetherflow`, and sibling plugins), empty `SupplementaryGroups=`, `NoNewPrivileges=yes`, empty `CapabilityBoundingSet=`, `ProtectSystem=strict`, `ProtectHome=yes`, `PrivateTmp=yes`, `PrivateDevices=yes`, `ProtectProc=invisible`, `KillMode=control-group`, and `InaccessiblePaths=` masking private control-plane state (`/var/lib/aetherflow`, `/etc/aetherflow`, `/etc/AetherFlow`, `/run/aetherflow`, `/var/log/aetherflow`).
   - Validated plugin assets are mounted read-only at `/run/aetherflow-plugin-app` (`WorkingDirectory=/run/aetherflow-plugin-app`), rotating tokens are mounted read-only at `AETHERFLOW_PLUGIN_TOKEN_FILE=/run/aetherflow-plugin-token/runtime.token`, and writable plugin-private state is provided at `PLUGIN_STATE_DIR=/var/lib/aetherflow-plugin-<plugin-id>` (`StateDirectoryMode=0700`).
   - **Port Allocation & Systemd Network Enforcement**: `af-api` allocates (or accepts an admin-selected) port in `21000..=21999` and persists it in SQLite `plugins_registry`. `af-runner` validates that the port is within `21000..=21999`, passes `PLUGIN_BIND_ADDR=127.0.0.1`, `PLUGIN_PORT=<allocated_port>`, and `PORT=<allocated_port>`, and enforces `SocketBindDeny=any`, `SocketBindAllow=ipv4:tcp:<allocated_port>`, `IPAddressDeny=any`, and `IPAddressAllow=localhost` on every managed unit so a plugin can bind only its allocated IPv4 TCP port and cannot initiate outbound internet or LAN connections.
   - **Fail-Closed Runner & Cgroup v2 Requirement**: Before starting a managed plugin, `af-runner` (`ensure_systemd_isolation_ready`) verifies a unified cgroup v2 hierarchy (`/sys/fs/cgroup/cgroup.controllers`) and `systemd >= 249` (required for `SocketBindDeny`/`IPAddressDeny` enforcement). If `aetherflow-runner.service`, systemd, cgroup v2, or `systemd >= 249` is unavailable, managed starts/stops fail closed with HTTP `503` (`PLUGIN_ISOLATION_UNAVAILABLE`) without falling back to the API user. External plugin backends (manifests without a managed binary/start hook or local stop hook) operate independently without `af-runner`.
   - **Residual Host-Loopback Port-Sharing Boundary**: Managed units enforce `RestrictAddressFamilies=AF_UNIX AF_INET AF_INET6` plus `SocketBindDeny`/`SocketBindAllow` and `IPAddressDeny=any` / `IPAddressAllow=localhost` without `PrivateNetwork=yes`. Outbound external/LAN egress and unauthorized port binds are blocked, `/metrics` requires authentication, and loopback `rutorrent` requires `/etc/aetherflow/rutorrent-proxy-token`, but because `IPAddressAllow=localhost` filters by IP address rather than destination TCP port, a managed plugin can still connect to other loopback-bound Marketplace apps on `127.0.0.1:<port>` — **install only reviewed/trusted plugins**.
   - **Isolation & Guest Validation**: See [Privileged Guest Drills](../docs/v4-privileged-testing.md#disposable-real-systemd-guest-validation-managed-plugin-isolation-manual-procedure) for step-by-step live `systemd` / `DynamicUser=yes` isolation verification inside a disposable Linux VM.
   - **`v4.0.3` UI & status boundary**: Fallback unit status probing (`af-runner`'s `/v1/plugins/status` when startup reconciliation queries omit `runtime_id` (per-launch UUID identifying an active plugin run)) inspects the systemd unit state directly without re-verifying the persisted `allocated_port` ownership. When a plugin omits a custom HTML bundle, the built-in sandboxed fallback UI displays that persisted `allocated_port` in its status badge while `/plugins/:id/ui` serves `Content-Security-Policy` with `script-src 'unsafe-inline'; style-src 'unsafe-inline'` inside `<iframe sandbox="allow-scripts">`.
4. **Sandboxed UI & Loopback Reverse Proxy**:
   - Plugin UIs are self-contained HTML/CSS/JS bundles (`frontend/dist/index.html`, no Node.js/React build required) mounted by the Leptos WASM dashboard inside `<iframe sandbox="allow-scripts">` (opaque unique origin without `allow-same-origin`) and served with `Content-Security-Policy: default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; img-src data:; connect-src 'none'; form-action 'none'; base-uri 'none'; frame-ancestors 'self'; sandbox allow-scripts`.
   - Communication with the host uses the `postMessage` capability bridge: the iframe emits `AF_PLUGIN_READY` and `AF_PLUGIN_SIZE`, receives `AF_PLUGIN_INIT` (theme, locale, capabilities, and granted scopes), and sends `AF_PLUGIN_PROXY_REQUEST` messages to receive `AF_PLUGIN_PROXY_RESPONSE` payloads.
   - The host reverse proxy (`/api/v1/auth/plugins/:id/proxy/*`, with top-level `/plugins/:id/proxy/*` alias) targets only `127.0.0.1:<allocated_port>`, rejects path traversal and plugin-token recursive calls, caps request and response bodies at 2 MiB, blocks upstream `3xx` redirects (`PLUGIN_REDIRECT_BLOCKED`), strips sensitive request/response headers (`Cookie`, `Authorization`, `Proxy-Authorization`, `X-CSRF-Token`, `Set-Cookie`, `Set-Cookie2`, `Location`, upstream `Content-Security-Policy`, `X-Frame-Options`, hop-by-hop headers), and enforces `Cache-Control: private, no-store` plus `Content-Security-Policy: sandbox; default-src 'none'; frame-ancestors 'none'; base-uri 'none'; form-action 'none'` on every proxied response.

## Manifest Schema (`plugin.manifest.json`)

Every valid `plugin.manifest.json` deserializes into `RawPluginManifest` (`backend-rs/crates/af-api/src/plugins/types.rs`):

| Field | Type | Default / Constraint | Purpose |
| :--- | :--- | :--- | :--- |
| `id` | string | Required (`^[a-z0-9][a-z0-9-_]{1,62}$`) | Plugin identifier; must match directory name |
| `name`, `version` | string | Required | Display title and plugin semver |
| `sdk`, `contract_version` | string | Optional (`""`) | SDK identifier (`"rust"`, `"managed-sample"`) and contract version |
| `runtime_status` | string | Defaults to `"managed"` when empty | `"managed"` (runner-launched) or `"external"` (operator-managed daemon) |
| `description`, `author` | string | Optional (`""`) | Marketplace UI description and author metadata |
| `permissions` | string[] | Optional (`[]`) | Capability gates validated against requested `api_scopes` |
| `api_scopes` | `(string \| { method, route })[]` | Optional (`[]`) | Allowed upstream API method/route pairs (`default-deny` outside list; string entries accept `"/api/..."` [GET] or `"POST /api/..."`) |
| `lifecycle_hooks` | `{ on_start, on_stop }` | Optional (`""`) | Relative hook scripts inside plugin root (`backend.binary_name` takes launch precedence; `on_start` runs via `/bin/bash` only when no `binary_name` executable exists on disk) |
| `backend` | object | `{ health_path: "/healthz", port_allocation: "dynamic" }` (`language`, `manifest_path`, `entry`, `binary_name` default `""`) | `language`, `manifest_path`, `entry`, bare `binary_name` (takes precedence over `on_start`), `health_path`, `port_allocation` (free-form string; registry allocates dynamically in `21000..=21999`) |
| `frontend` | object | `{ slot: "marketplace", capabilities: [] }` (`entry`, `bundle` default `""`; runtime view populates `["sandbox-iframe", "postmessage-bridge", "scoped-proxy"]` when `capabilities` is empty) | `entry`, `bundle`, `slot`, `capabilities` |

## `postMessage` Capability Bridge Contract

Sandboxed iframe bundles exchange structured JSON messages with the dashboard host (`plugins/sdk-template-rust/frontend/dist/index.html`):

| Message `type` | Direction | Payload Fields | Purpose |
| :--- | :--- | :--- | :--- |
| `AF_PLUGIN_READY` | Iframe -> Host | `{ type, pluginId }` | Signals iframe listeners are ready for initialization |
| `AF_PLUGIN_SIZE` | Iframe -> Host | `{ type, pluginId, height }` | Requests responsive iframe container height adjustment |
| `AF_PLUGIN_INIT` | Host -> Iframe | `{ type, pluginId, theme, locale, capabilities, scopes }` | Delivers active theme/locale, capabilities, and granted API scopes |
| `AF_PLUGIN_PROXY_REQUEST` | Iframe -> Host | `{ type, pluginId, requestId, path, method, body? }` | Proxies HTTP calls to `/api/v1/auth/plugins/:id/proxy/<path>` (bridge enforces `GET\|POST\|PUT\|DELETE`; optional `body` forwarded on `POST`/`PUT`) |
| `AF_PLUGIN_PROXY_RESPONSE` | Host -> Iframe | `{ type, pluginId, requestId, ok, status, payload, error }` | Returns proxy HTTP status/JSON payload or sanitized error |

## External Backend Mode & Token Rotation

- When `runtime_status` is set to `"external"` (or a manifest omits managed start hooks/binaries), the plugin daemon runs outside `aetherflow-runner.service`; admins register/enable the plugin and route UI/proxy requests through `/plugins/:id/{ui,proxy}`.
- Admins can mint short-lived scoped tokens explicitly via `POST /api/v1/admin/plugins/:id/token` (optional JSON `{ "ttl_seconds": <i64> }`; default `300s`, clamped `30..=900s`) and revoke active tokens via `POST /api/v1/admin/plugins/:id/control` (`{"action":"revoke_tokens"}`, `stop`, or `disable`).
- Managed backends read rotating tokens from `AETHERFLOW_PLUGIN_TOKEN_FILE` on each outbound control-plane request (`AetherFlowClient` in the [Rust template](./sdk-template-rust/README.md)) so token rotation succeeds without restarting the plugin process.

## Templates

- **`plugins/telemetry-inspector/`**: Self-contained managed sample plugin (`sdk: "managed-sample"`) with an unprivileged loopback HTTP runtime (`backend/runtime.py` launched via `backend/hooks/start.sh`) and sandboxed HTML/JS UI (`frontend/dist/index.html`) for end-to-end lifecycle, health, token, and proxy verification.
- **[`plugins/sdk-template-rust/`](./sdk-template-rust/README.md)**: The first-party developer SDK template (Rust backend + self-contained sandboxed HTML/JS bundle at `frontend/dist/index.html`) instantiated by `scripts/create-plugin-sdk.sh`; excluded from runtime discovery until instantiated into its own plugin directory.
