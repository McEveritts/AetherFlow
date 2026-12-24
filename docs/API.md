# API Reference

The AetherFlow API (`aetherflow-api`) is a **Rust (`Axum` + `Tokio`)** control plane (`backend-rs/crates/af-api`). It serves the external **Leptos Rust WebAssembly (`frontend-rs`)** static frontend from `web/dist` (`STATIC_DIR` or `<exe-dir>/web/dist`), REST endpoints for state inspection and mutation, Server-Sent Events (SSE), and full-duplex WebSocket streams for real-time telemetry.

Core paths and typed schemas (`config/openapi-v1.yaml`) are maintained in the bundled OpenAPI 3.1 contract (`GET /api/v1/public/openapi.yaml` and zero-CDN Swagger UI at `GET /api/v1/public/swagger/`), though `PeerTranscodeConfig` / `UpdatePeerTranscodeConfig` (`§8`) omit `dispatch_policy`, the local job caps and counts (`local_max_jobs`, `local_max_cpu_jobs`, `local_active_jobs`, `local_active_gpu_jobs`, `local_active_cpu_jobs`), and several §9 response envelopes resolve to `GenericObject` in `v4.0.3`. See also [Configuration Reference](./configuration.md).

> [!NOTE]
> This HTTP/WebSocket API powers the AetherFlow WASM dashboard and can be consumed programmatically by authenticated users (`/api/v1/auth/*`) and administrators (`/api/v1/admin/*`) with valid session cookies or Bearer JWTs. By contrast, the local `af` CLI communicates with `aetherflow-runner.service` over `/run/aetherflow/runner.sock`, executes `af-release`, `af-host`, and `af-cli::provision` directly, and opens SQLite read-only for `af cluster diagnose`.

---

## Authentication & Security Headers

All API endpoints under `/api/v1/auth/*` and `/api/v1/admin/*` require an active session, except the session refresh route (`POST /api/v1/auth/refresh`), which accepts an expired session cookie until 7 days after AetherFlow was last used when paired with `X-Requested-With: XMLHttpRequest`. AetherFlow enforces `HttpOnly` cookies (or `Authorization: Bearer`), SQLite-backed token revocation, `ALLOWED_HOSTS` checks, and double-submit CSRF protection.

### Session Cookie & Bearer Token

Authentication uses the `aetherflow_session` cookie (containing a signed 15-minute HS256 JWT) or an `Authorization: Bearer <token>` header.

### CSRF Protection

For state-mutating cookie-authenticated requests (`POST`, `PUT`, `PATCH`, `DELETE`), include the double-submit CSRF token obtained from `GET /api/v1/public/csrf-token`. Requests authenticated with `Authorization: Bearer` and session refresh routes (`X-Requested-With: XMLHttpRequest`) are exempt from `X-CSRF-Token`.

| Header | Description |
| :--- | :--- |
| `X-CSRF-Token` | Double-submit token matching the `csrf_token` cookie issued by `GET /api/v1/public/csrf-token`. |

---

## Core API Namespaces (`/api/v1`)

### 1. Public, Authentication, Sessions & 2FA (`/api/v1/public`, `/api/v1/auth`)

Handles initial admin bootstrap, CSRF token issuance, login, TOTP 2FA verification, session management, OAuth2/OIDC handshakes, and Subdomain Gateway SSO verification.

| Method | Endpoint | Description |
| :--- | :--- | :--- |
| `GET` | `/api/v1/public/csrf-token` | Issues the `csrf_token` cookie and JSON `{ "csrf_token": "..." }` for double-submit CSRF validation. |
| `GET` | `/api/v1/public/auth/setup/check` | Reports whether initial administrator setup is required. |
| `POST` | `/api/v1/public/auth/setup` | Creates the first administrator account (remote/proxied requests require the one-time token from `AETHERFLOW_SETUP_TOKEN` or `/var/lib/aetherflow/.setup-bootstrap-token`, passed via JSON `setup_token` or `X-AetherFlow-Setup-Token`). |
| `POST` | `/api/v1/public/auth/login` | Authenticates credentials and sets the `HttpOnly` `aetherflow_session` cookie (or returns `{ "requires_mfa": true, "mfa_token": "..." }` for TOTP-enrolled accounts). Does not issue a CSRF token. |
| `POST` | `/api/v1/public/auth/mfa/verify` | Validates a 6-digit TOTP code or recovery code during login. |
| `GET` | `/api/v1/public/auth/verify` | Forward-auth perimeter SSO check subrequest returning `X-Aetherflow-User` and `Remote-User` response headers (the reverse proxy must strip untrusted client identity headers before forwarding; distinct from the Rust Subdomain Gateway, which strips spoofable headers and injects `X-Aetherflow-User` only). Enforces active, unrevoked administrator sessions against `revoked_tokens` and `active_sessions`. |
| `GET` | `/api/v1/public/openapi.yaml` | Serves the bundled OpenAPI 3.1 specification (`config/openapi-v1.yaml`). |
| `GET` | `/api/v1/public/swagger/` | Serves the zero-CDN interactive OpenAPI viewer. |
| `GET` | `/api/v1/auth/ready` | Authenticated readiness probe returning control-plane status, SQLite `database` health, and privileged `runner` health (`ok`, `unreachable`, or `disabled`) with `Cache-Control: no-store` on both `200` (`status: "ready"`) and `503` (`status: "not_ready"`). Unauthenticated probe: `/health/ready`. |
| `GET` | `/api/v1/auth/session` | Returns the authenticated user's session profile, role, and 2FA status. |
| `POST` | `/api/v1/auth/refresh` | Rotates the current session (rate-limited at 10 req/min/IP alongside legacy `/api/auth/refresh` and `/api/v1/public/auth/refresh`; requests without a session token get `401` and do not count; fails closed with `401` if `active_sessions` row was deleted). Cookie clients send `X-Requested-With: XMLHttpRequest`. |
| `GET` | `/api/v1/auth/sessions` | Lists active sessions for the authenticated user (`DELETE /api/v1/auth/sessions/{jti}` revokes a specific session). |
| `POST` | `/api/v1/auth/sessions/activity` | Records that the person is using AetherFlow, which keeps the session signed in for another 7 days, up to 30 days after sign-in. Returns `204`. Refreshing a session does not count as use. |
| `PUT` | `/api/v1/auth/profile` | Updates the authenticated user's profile details (`PUT /api/v1/auth/profile/password`, `PUT`/`DELETE /api/v1/auth/profile/avatar`). |
| `POST` | `/api/v1/auth/user/2fa/setup` | Initiates TOTP 2FA enrollment (`POST /api/v1/auth/user/2fa/verify`, `POST /api/v1/auth/user/2fa/disable`, `POST /api/v1/auth/user/2fa/recovery/regenerate`). |
| `GET` | `/api/v1/auth/user/quota` | Returns the authenticated user's storage quota status and usage. |
| `GET` | `/api/v1/auth/fs` | Administrator-only host filesystem path picker bounded by `AF_ALLOWED_FS_ROOTS`. |
| `POST` | `/api/v1/auth/logout` | Revokes the active JWT (`revoked_tokens`) and clears `aetherflow_session`. |

> [!NOTE]
> **Readiness & Gateway Contracts**:
> - **Payload & Status**: `GET /health/ready` returns `{ status, version, uptime, database, redis, runner }`, whereas `GET /api/v1/auth/ready` returns `{ service: "aetherflow-api", status, database, runner }` (`runner` is `"ok"`, `"unreachable"`, or `"disabled"`). Failing any required check returns HTTP `503` (`"status": "not_ready"`) while keeping `"database": "ok"` if only the runner is unreachable.
> - **Runner Probing**: When `PRIVILEGED_RUNNER_ENABLED` is a trimmed, case-insensitive `1`, `true`, `yes`, or `on`, SQLite and `/v1/health` on the runner socket are probed concurrently with 2-second budgets; otherwise `"runner"` reports `"disabled"` and SQLite alone determines readiness.
> - **Headers & Release Gate**: `GET /api/v1/auth/ready` sets `Cache-Control: no-store` on both `200` and `503`, and neither route leaks diagnostic addresses or runner error bodies. Release managers default `HEALTH_ENDPOINT` to `http://127.0.0.1:8080/health/ready`; explicit overrides must report full application readiness.
> - **Subdomain Gateway Authentication**: All 11 gateway-protected applications (**Autoscan**, **FlareSolverr**, **Jackett**, **McVNC**, **Mopidy**, **Netdata**, **Prometheus**, **ruTorrent**, **Scrutiny**, **Threadfin**, and **Unmanic**; including `rutorrent`) require an active admin session (`aetherflow_session`, `__Host-aetherflow_app` on HTTPS, or `aetherflow_local_app` on HTTP `*.aether.local`) or rate-limited live-DB Basic authentication (`role == "admin"`, `totp_enabled == 0`, never falling back to `/var/lib/aetherflow/.master.creds`) on `<app>.<baseDomain>` and `<app>.aether.local`.
> - **LAN Access Opt-In**: Unauthenticated `*.aether.local` routing applies only when `AF_ALLOW_UNAUTH_LOCAL_LAN=1` is set for RFC 1918/ULA/link-local LAN clients (see [Security & Hardening](./security.md)). Legacy custom Apache vhosts and apps with native logins retain their respective policies.

### 2. System, Services & Self-Update (`/api/v1/auth`, `/api/v1/admin`)

Provides hardware telemetry, `systemd` service lifecycle control (via `aetherflow-runner`), and atomic release management.

| Method | Endpoint | Description |
| :--- | :--- | :--- |
| `GET` | `/api/v1/auth/system/metrics` | Returns live CPU, RAM, swap, disk I/O, network, and NVML/DRM GPU metrics (`GET /api/v1/auth/system/hardware` returns hardware inventory). |
| `GET` | `/api/v1/auth/system/network/apps?days=30` | Returns measured network traffic per app for the last 1–90 calendar days (UTC), busiest first, with the rates of the last minute. `status` is `starting`, `active`, `unsupported`, `unavailable`, or `disabled`. |
| `GET` | `/api/v1/auth/services` | Lists managed `systemd` services, ports, subdomains, and runtime states. |
| `POST` | `/api/v1/admin/services/{name}/control` | Dispatches allowlisted `systemctl` actions (`start`, `stop`, `restart` only; `enable`/`disable` are rejected with HTTP `400` and restricted to the `af service` CLI) over `/run/aetherflow/runner.sock`. |
| `GET` | `/api/v1/admin/services/restart/status` | Polls deferred core service restart status (`?job_unit=...`) and reconciles `pending_actions` receipts for local admins or `services: write` peer grants (see §7 and §8 below; read-only `services: read` peer grants do not mutate receipts). |
| `POST` | `/api/v1/admin/services/outlinevpn/manager-config` | Returns `{"manager_config": "…"}`, the validated Outline Manager JSON read from root-only `/etc/outlinevpn/manager-config.json` through the runner. It's for local administrators only, returns `Cache-Control: no-store`, writes an `outline_manager_config_reveal` audit entry and is never delegated to peers. Returns `404 OUTLINE_NOT_CONFIGURED` when Outline VPN hasn't written the file. |
| `GET` | `/api/v1/admin/system/update/check` | Checks GitHub Releases for `stable` or `nightly` updates (retired `experimental` aliases to `nightly`; 5-minute cache and rate-limit backoff). Read-only authenticated alias: `GET /api/v1/auth/system/update/check`. |
| `POST` | `/api/v1/admin/system/update/run` | Launches a per-job transient systemd unit (`aetherflow-self-update-<command>-<channel>-<8hex>.service`) to execute a `deploy` operation (rollbacks run via `af release rollback`). |
| `GET` | `/api/v1/admin/system/update/status` | Returns restart-surviving self-update status, `operationId` (`job_unit`), and recovery state (`state`, `status`, `exit_code`, `error`). Read-only authenticated alias: `GET /api/v1/auth/system/update/status`. |
| `GET` | `/api/v1/auth/settings` | Server settings for the caller's role, with their `revision`. Members receive no API keys or provider endpoints. |
| `PUT` | `/api/v1/admin/settings` | Admin-only. Saves server settings and returns the new `revision`. See [Saving settings](#saving-settings). |

#### Saving settings

`PUT /api/v1/admin/settings` changes only the settings the request names. An omitted or `null` setting keeps its stored value, and so does an API key sent back masked (`****`); send `""` to clear a text setting or a key. A request that names no known setting is rejected with `400 NO_SETTINGS`. Servers up to v4.1.0 replace the settings instead, so a client that also manages older servers should send back everything it read. `revision` is an integer that increases whenever a value served by this API changes, whichever path changed it (backup scheduling is not part of it). Send the `revision` from the read the request is based on: if the settings changed since, the save is rejected with `409 SETTINGS_CHANGED` and nothing is written. Read the settings again, reapply the change, and resend. A request without `revision` is not checked, so it overwrites newer values. A successful response carries the new number as `revision` and `data.revision`.

### 3. AetherMarketplace (`/api/v1/public/marketplace`, `/api/v1/admin/packages`)

Controls the lifecycle of the **124 bare-metal applications** (see [AetherMarketplace](./marketplace.md)).

| Method | Endpoint | Description |
| :--- | :--- | :--- |
| `GET` | `/api/v1/public/marketplace` | Lists all 124 catalog packages and categories, including `update_channels` catalog metadata for apps that declare a `nightly` track. Authenticated callers also receive installation status, `selected_channel`, `installed_channel`, update availability, and the resolved app launch target; unauthenticated responses omit `selected_channel` and `installed_channel`. Passing `?require_auth=1` fails closed with HTTP `401` unless authenticated so live inventory and update checks are guaranteed. |
| `GET` | `/api/v1/auth/packages/{id}/progress` | Returns progress or the terminal lifecycle receipt. Pass `?job_id=<id>` to follow a specific operation across later jobs on the same package. |
| `POST` | `/api/v1/admin/packages/{id}/install` | Starts asynchronous package installation via `af-runner` (locked Bash by default, or opt-in declarative Rust recipes when `AETHERFLOW_ENABLE_RUST_PACKAGES=1`; nightly and channel-switch jobs always execute via the Bash installer). |
| `POST` | `/api/v1/admin/packages/{id}/update` | Performs an in-place package update with service stop/restart and staged backup/rollback support where implemented by the installer or recipe. Over the peer proxy, `updates: write` authorizes `jellyfin` and `jellyfin-ffmpeg*` updates only (`marketplace: write` is required for other packages). |
| `POST` | `/api/v1/admin/packages/{id}/reinstall` | Repairs or reinstalls an installed package while preserving its service configuration. Reinstall keeps the channel the installed build came from (it never switches update channels), except that a Nightly build of a package whose Nightly channel was removed from the catalog is reinstalled on Stable. |
| `POST` | `/api/v1/admin/packages/{id}/uninstall` | Uninstalls a package (preserving application data unless `?purge=true`). |
| `PUT` | `/api/v1/admin/packages/{id}/channel` | Selects a package's update channel (`{"channel":"stable"\|"nightly"}`). Requires admin session + CSRF (`marketplace: write` over the peer proxy), records a `package_channel_update` audit entry, invalidates the package's `app_updates` row, and triggers an on-demand update re-check. |
| `POST` | `/api/v1/admin/packages/updates/check` | Checks upstream versions across installed Marketplace packages. |
| `POST` | `/api/v1/admin/apps/launch` | Starts the dashboard session exchange for all 11 gateway-protected Marketplace apps (including `rutorrent`) on managed public HTTPS routes (`__Host-aetherflow_app`) and internal HTTP `*.aether.local` routes (`aetherflow_local_app`). |

#### Package update channels

- **Inventory fields (`GET /api/v1/public/marketplace`):**
  - `update_channels`: array of `{ "id": "stable" | "nightly", "label": "...", "description": "..." }` (Stable first). Included in both public and authenticated responses whenever the package declares a `nightly` channel; omitted for stable-only packages.
  - `selected_channel`: admin's selected channel (`"stable"` or `"nightly"`). Authenticated inventory only (omitted in public/redacted responses).
  - `installed_channel`: channel the installed build came from (`"stable"` or `"nightly"`, omitted when uninstalled). Authenticated inventory only (omitted in public/redacted responses).
- **Selecting a channel (`PUT /api/v1/admin/packages/{id}/channel`):**
  - Body: `{"channel": "stable" | "nightly"}`.
  - Errors: `404 NOT_FOUND` for an unknown package, `400 BAD_REQUEST` / `CHANNEL_UNSUPPORTED` for malformed JSON, an unknown channel, or `"nightly"` on a package that does not declare a nightly channel, and `409 CONFLICT` while a lifecycle job is active for that package.
  - Changing the channel does not install or downgrade the app immediately; it persists the selection, empties the package's `app_updates.source_key` and `latest_version`, and triggers an on-demand re-check against the new channel.
  - Success (`200 OK`): `{"package": "<id>", "selected_channel": "stable"|"nightly", "installed_channel": "stable"|"nightly"|"", "update_channels": [...]}`.

### 4. Native McBrowser (`af-files` + `af-api::mcbrowser` — `/api/v1/auth/mcbrowser`)

Capability-scoped tenant file manager backed by `af-files` primitives and `af-api::mcbrowser` handlers. See [Native McBrowser](./mcbrowser.md).

| Method | Endpoint | Description |
| :--- | :--- | :--- |
| `GET` | `/api/v1/auth/mcbrowser/entries` | Lists directory entries for `?path=...`, returning `{ path, entries, max_upload_bytes }` (quota usage is served by `GET /api/v1/auth/user/quota` and `GET /api/v1/auth/mcbrowser/usage`). |
| `GET/POST` | `/api/v1/auth/mcbrowser/uploads` | Lists or creates resumable chunked TUS upload sessions (up to 64 GiB per file; `PATCH`/`HEAD`/`DELETE` on `/api/v1/auth/mcbrowser/uploads/{id}`; files `<= 64 MiB` also use `PUT /api/v1/auth/mcbrowser/upload`). |
| `GET/PUT` | `/api/v1/auth/mcbrowser/content` | Reads or saves UTF-8 text files (up to 10 MiB) with ETag conflict detection. |
| `POST` | `/api/v1/auth/mcbrowser/actions` | Executes built-in actions (checksums, 9-format archive creation/extraction, media metadata). |
| `GET/POST` | `/api/v1/auth/mcbrowser/shares` | Lists or creates password-protected, expiring public share links (`DELETE /api/v1/auth/mcbrowser/shares/{id}`; public endpoints under `/api/v1/public/mcbrowser/shares/{token}`). |

### 5. Canonical Streaming Analytics (`/api/v1/auth/streaming`, `/api/v1/admin/streaming`)

Live Plex, Jellyfin, and Emby (staged; UI session controls are Jellyfin-only and Emby item-summary sync returns HTTP `501`) telemetry and snapshot-consistent playback history. See [Streaming History Contract](./streaming-history-contract.md).

| Method | Endpoint | Description |
| :--- | :--- | :--- |
| `GET` | `/api/v1/auth/streaming/dashboard` | Returns provider connection status, active Direct Play vs. Transcode sessions, and live bandwidth summary. |
| `GET` | `/api/v1/auth/streaming/history` | Queries canonical playback history with rolling/calendar windows and snapshot cursors (pattern and drilldown analytics live under `/api/v1/auth/streaming/patterns` and `/api/v1/auth/streaming/drilldown`). |
| `GET` | `/api/v1/auth/streaming/history/export` | Streams full-query CSV export bound to `?snapshot=<scope.snapshotToken>` (unknown query fields such as `?snapshotToken=...` are rejected with HTTP `400`). |
| `POST` | `/api/v1/admin/streaming/imports/events` | Imports idempotent, checkpointed playback events (up to 500 per batch, including native Plex/Tautulli JSON and CSV exports). |
| `POST` | `/api/v1/admin/streaming/reconciliation/preview` | Previews proposed history reconciliation changes without mutating stored records. |
| `POST` | `/api/v1/admin/streaming/reconciliation/apply` | Executes backup-verified, human-approved history reconciliation. |
| `GET` | `/api/v1/admin/streaming/portability/export` | Exports a native JSON streaming history archive (up to 8 MiB / 100,000 records). |
| `POST` | `/api/v1/admin/streaming/portability/preview` | Previews a native JSON archive restore (10 MiB JSON request envelope limit) and issues an approval token. |
| `POST` | `/api/v1/admin/streaming/portability/restore` | Applies an approved merge or replacement archive restore with verified on-disk backup. |

### 6. Network & Mesh VPN (`/api/v1/admin/network`)

Manages native **WireGuard** (`wg0`), **Tailscale**, and **Outline VPN** (`af-outlinevpn.service`) via `aetherflow-runner`. See [Network: WireGuard & Tailscale](./network-vpn.md) and [AetherMarketplace — Outline VPN](./marketplace.md#outline-vpn).

| Method | Endpoint | Description |
| :--- | :--- | :--- |
| `GET` | `/api/v1/admin/network/status` | Unified status and peer inventory for both WireGuard and Tailscale. |
| `GET/POST` | `/api/v1/admin/network/wireguard/peers` | Lists or enrolls persistent WireGuard peers (`0600` atomic `/etc/wireguard/wg0.conf`; `PUT`/`DELETE /api/v1/admin/network/wireguard/peers/{key}`). |
| `POST` | `/api/v1/admin/network/wireguard/keygen` | Generates a one-time WireGuard client keypair held only in browser memory for QR/config handoff. |
| `POST` | `/api/v1/admin/network/tailscale/connect` | Initiates Tailscale login/reauthentication and returns the authorization URL (`disconnect`, `logout`, `settings` also available). |
| `GET/POST` | `/api/v1/admin/network/tailscale/routes` | Reads or updates advertised Tailscale subnet routes. |
| `GET` | `/api/v1/admin/network/outline/status` | Local-admin-only, peer-forbidden (`Cache-Control: no-store`). Returns Outline install, systemd service, configuration, server metadata, key count, and 30-day transfer totals through the runner with TLS certificate-fingerprint pinning (3 s API-side cache covering clean and error responses, invalidated on Outline mutations). Returns `404 OUTLINE_NOT_SUPPORTED` when an older runner lacks the `/v1/outline/*` routes. |
| `GET` | `/api/v1/admin/network/outline/keys` | Local-admin-only, peer-forbidden (`Cache-Control: no-store`). Lists sanitized Outline access keys (`id`, `name`, `port`, `method`, `data_limit_bytes`, `transfer_30d_bytes`), skipping entries with missing or invalid IDs; never returns `password` or `accessUrl`. |
| `POST` | `/api/v1/admin/network/outline/keys` | Local-admin-only, peer-forbidden (`Cache-Control: no-store`). Creates an Outline access key (optional trimmed `name` up to 100 chars), returns `201` with `{ key, access_url, warning? }` once (`warning: "OUTLINE_RENAME_FAILED"` if the follow-up rename fails), and audits `outline_access_key_create` (including failed attempts). |
| `PUT` | `/api/v1/admin/network/outline/keys/{id}` | Local-admin-only, peer-forbidden (`Cache-Control: no-store`). Updates an Outline key's `name` and/or `data_limit_bytes` (`null` removes the limit; absent leaves unchanged), returns `200` with `{ key }` on full read-back or `{ key: { id, ...changedFields }, partial: true, warning: "OUTLINE_READBACK_FAILED" }` if best-effort post-update read-back fails or times out (never fabricating untouched fields), and audits `outline_access_key_rename` and/or `outline_access_key_limit` precisely (including partial success when rename succeeded and limit failed). |
| `DELETE` | `/api/v1/admin/network/outline/keys/{id}` | Local-admin-only, peer-forbidden (`Cache-Control: no-store`). Revokes an Outline access key and audits `outline_access_key_revoke` (including failed attempts). |
| `POST` | `/api/v1/admin/network/outline/keys/{id}/access-url` | Local-admin-only, peer-forbidden (`Cache-Control: no-store`). Returns `{ access_url }` (`ss://...`) on explicit operator request and audits `outline_access_key_reveal` (including failed attempts). |

### 7. FlowAI, Action Approval Gate & Audit Log (`/api/v1/auth/ai`, `/api/v1/admin/actions`)

Interfaces with the multi-provider FlowAI engine (`af-api::intelligence`). See [FlowAI Assistant](./flowai.md).

| Method | Endpoint | Description |
| :--- | :--- | :--- |
| `GET` | `/api/v1/auth/ai/catalog` | Providers and models the caller may use, with the effective default. Members see only permitted providers; keys and endpoints are never included. Peer scope `settings: read`. |
| `GET` | `/api/v1/admin/ai/providers/status` | Admin-only provider configuration, local runtime reachability and CLI install, version, sign-in state and login command (`?refresh=1` skips the 30 s cache). Peer scope `settings: read`. |
| `POST` | `/api/v1/auth/ai/chat` | Multi-provider chat (Gemini, OpenAI, Anthropic, Ollama, LM Studio, `anthropic-local`, and the `claude-cli`, `codex-cli`, `gemini-acp` [subscription CLIs](./flowai.md#subscription-cli-providers)) with service action detection for admin callers. |
| `POST` | `/api/v1/auth/ai/support` | Admin-only (`403` for non-admins) diagnostic session accepting optional `metrics_snapshot` and `system_logs` (falling back to recent `admin_audit_log` rows). |
| `POST` | `/api/v1/admin/settings/test-ai` | Tests provider connectivity using saved or unsaved API keys and model/endpoint selections. |
| `GET` | `/api/v1/admin/actions/pending` | Lists Approval Inbox actions filtered by `status` (`pending`, `approved`, `queued`, `approved_history`, `rejected`, `executed`, `failed`, `unavailable`, `all`), reconciling queued deferred core-restart receipts before returning results. |
| `GET` | `/api/v1/admin/actions/{id}` | Returns a single Approval Inbox action record, reconciling any queued deferred core-restart `job_unit` receipt against `af-runner`'s durable status. |
| `POST` | `/api/v1/admin/actions/{id}/approve` | Authorizes and executes a pending action, recording an entry in `admin_audit_log`. Deferred `aetherflow-api`/`aetherflow-runner` restarts return `202 Accepted` (`status: "queued"`) with the persisted `job_unit` receipt instead of claiming immediate execution, and retries return `409 Conflict` without replaying. |
| `POST` | `/api/v1/admin/actions/{id}/reject` | Rejects a pending Approval Inbox action and records the decision in `admin_audit_log`. |
| `GET` | `/api/v1/admin/audit-log` | Lists administrator audit log records (`admin_audit_log`). |

### 8. Peer Clustering

The Cluster tab administers local peer links, grants, media storage, and distributed Jellyfin transcoding (`/api/v1/admin/peers/transcode` for local dispatcher/worker control, paired with authenticated tunnel endpoints `POST /peer/v1/transcode/mounts` and WebSocket `GET /peer/v1/transcode/jobs` on `:9443`). Admin routes require an administrator session, and cookie-authenticated writes also require an `X-CSRF-Token` header (`Authorization: Bearer` requests are exempt). These routes are versioned under `/api/v1`.

| Method | Endpoint | Description |
| :--- | :--- | :--- |
| `GET` | `/api/v1/admin/peers` | Lists links, health, pending pairings, open windows, and detected local endpoints. An unlinked server can report `identity: null` and `peers: []`. |
| `POST` | `/api/v1/admin/peers/pairing-window` | Opens a ten-minute, single-use window and returns its secret `pairing_string`. Treat pairing strings as credentials and use them only for the intended pairing. Optionally supply `https_url`, `endpoint`, or `wg_port`. |
| `DELETE` | `/api/v1/admin/peers/pairing-window` | Closes the open pairing windows. Returns the number closed. |
| `DELETE` | `/api/v1/admin/peers/pairing-window/{id}` | Closes the selected pairing window. |
| `POST` | `/api/v1/admin/peers/pair` | Starts a pairing with a secret `pairing_string` and optional local endpoint and display names. Returns the pending link, attempt ID, comparison code, and expiry. |
| `POST` | `/api/v1/admin/peers/pairing/{attempt}/confirm` | Confirms the receiving server's pending attempt after the operators compare codes. Accepts an optional local peer name. |
| `DELETE` | `/api/v1/admin/peers/pairing/{attempt}` | Cancels a pending attempt and schedules cleanup of its resources. |
| `PUT` | `/api/v1/admin/peers/{id}/endpoint` | Changes the peer's WireGuard endpoint using `endpoint` and optional `wg_port`. |
| `GET` | `/api/v1/admin/peers/{id}/grant` | Returns the peer's two grant directions. |
| `PUT` | `/api/v1/admin/peers/{id}/grant` | Sets the access this server grants to the peer. Returns both directions. |
| `DELETE` | `/api/v1/admin/peers/{id}/grant` | Revokes the access this server granted to the peer. Returns both directions. |
| `POST` | `/api/v1/admin/peers/{id}/grant-offer` | Prompts the peer administrator to review their local grant. Returns `{"sent":true}` when the prompt is delivered. |
| `GET` | `/api/v1/admin/peers/{id}/exports` | Lists local folders exported to this peer in `exports`. |
| `POST` | `/api/v1/admin/peers/{id}/exports` | Exports the supplied `path` to this peer. Optional `writable` defaults to `false`. Returns `201` and the created `export`. |
| `DELETE` | `/api/v1/admin/peers/{id}/exports` | Removes the local export named by `export_id` in the JSON body. Returns `204`. |
| `GET` | `/api/v1/admin/peers/{id}/mounts` | Lists local `mounts` and the peer's `available_exports`. A failed catalog lookup can include `exports_error`. |
| `POST` | `/api/v1/admin/peers/{id}/mounts` | Mounts the peer's `export_id` on this server. Optional `writable` defaults to `false` and requires a writable export. Returns `201` and the created `mount`. |
| `DELETE` | `/api/v1/admin/peers/{id}/mounts` | Removes the local mount named by `mount_id` in the JSON body. Returns `204`. |
| `GET` | `/api/v1/admin/peers/transcode` | Returns distributed Jellyfin transcoding status, local and worker `jellyfin-ffmpeg` capabilities, mismatch alignment targets, worker eligibility (`worker_max_jobs` and `effective_max_jobs`), and recent job history. |
| `PUT` | `/api/v1/admin/peers/transcode` | Updates top-level `dispatch_policy` (`remote_first`/`local_first`/`balanced`), `local_max_jobs` (local GPU job cap, `1..=64`), and `local_max_cpu_jobs` (local CPU job cap, `1..=64`), enables or disables the local Jellyfin dispatcher/shim (`enabled: false` tears down exports and sends remote teardown) or `af-transcode-worker.service` (`worker_service_enabled: false` removes local transcode mounts and unit), updates per-worker `workers: [{ link_id, enabled, weight, max_jobs }]`, or runs the path-parity test (`run_parity_test_link_id`, 1 s software `libx264` clip, 5 s timeout). |
| `DELETE` | `/api/v1/admin/peers/{id}` | Revokes a link and attempts to notify the other server. The response reports whether it delivered the notice. |
| `POST` | `/api/v1/peer-pairing/request` | Receives a server-to-server HTTPS bootstrap using the one-use code. Requests are limited to 4 KiB and five per minute per trusted source IP. |
| `GET, HEAD, POST, PUT, PATCH, DELETE` | `/api/v1/peers/{id}/{rest}` | Forwards a management request to the selected peer's versioned API over its WireGuard link. The remote grant authorizes the route. |

Grant responses contain nullable `inbound` and `outbound` fields. Inbound is the access this server gives the peer. Outbound is the access the peer gives this server. The PUT body supplies an `access` object with `none`, `read`, or `write` for each of `services`, `marketplace`, `settings`, `files`, `users`, `network`, `updates`, and `transcoding`. Omitted areas default to `none`. A grant requires read or write access in at least one area. Use DELETE to revoke an existing grant.

Public unauthenticated `GET /health` advertises `peer_protocol: 1` and supported `capabilities` (`links`, `grants`, `storage`, `transcode`), always returning `"transcode": null` so host GPU and `jellyfin-ffmpeg` inventory stay private. Link-authenticated tunnel `GET /health` on `:9443` returns cached non-blocking `"transcode"` metadata (including `"worker_max_jobs"`, or `null` when unavailable) plus `"inbound_grant_generation"` (`integer | null`, used to reconcile offline `grant-revoke` state).

The `afpeer0` listener authenticates link lifecycle calls, grants/offers, transcode mount sync (`POST /peer/v1/transcode/mounts`), and the `/peer/v1/transcode/jobs` WebSocket relay (transcode endpoints require `transcoding: write`, and management requests require a matching area grant; revoking a grant terminates active WebSockets cleanly while keeping link health alive).

Distributed transcoding exposes local administrator configuration at `/api/v1/admin/peers/transcode` alongside the `af-transcode-worker.service` (`/run/aetherflow-transcode-worker/worker.sock`) and controller dispatcher (`/run/aetherflow-transcode/transcode.sock`) sockets. Top-level `TranscodeConfigResponse` / `UpdateTranscodeConfigReq` carry controller-wide `dispatch_policy` (`remote_first` / `local_first` / `balanced`), `local_max_jobs` (cap on local GPU jobs, `1..=64`), `local_max_cpu_jobs` (cap on local CPU jobs including Live TV, `1..=64`; follows `local_max_jobs` until saved), and the live counts `local_active_jobs` (total), `local_active_gpu_jobs`, and `local_active_cpu_jobs` (note `config/openapi-v1.yaml` `PeerTranscodeConfig` / `UpdatePeerTranscodeConfig` currently omit these fields), while each per-worker `TranscodeWorkerView` reports worker-configured `worker_max_jobs` (`AF_TRANSCODE_WORKER_MAX_JOBS`), controller-clamped `effective_max_jobs` (`min(max_jobs, worker_max_jobs)`), weights (`1..=100`), and job caps (`1..=64`). Aligning mismatched `jellyfin-ffmpeg` packages invokes `POST /api/v1/admin/packages/{id}/update` through the peer proxy (`updates: write` suffices for `jellyfin` / `jellyfin-ffmpeg*`; `marketplace: write` for other apps).

Storage control uses the local administrator routes. Peers that advertise the `storage` capability use the separate authenticated `GET /peer/v1/exports` tunnel route to discover exports assigned to their link. The mount endpoint resolves the selected export through that catalog.

The versioned peer proxy requires a local administrator session, enforces local CSRF validation on cookie writes, streams HTTP request/response bodies, and scopes redirects and backup download cookies to the selected peer.

Its `rest` parameter is the remote API path after `/api/v1/` (e.g., `admin/settings`). Remote authorization maps per endpoint and HTTP method: upload discovery/resume (`GET .../mcbrowser/uploads`, `HEAD .../uploads/{id}`) reconciles staging files under `files: write`; multi-area calls require every affected area grant; `services: read` exposes stored Approval Inbox receipt states (polling `GET /api/v1/admin/services/restart/status` under read-only `services: read` skips receipt mutation, whereas local admin and `services: write` callers reconcile `pending_actions`). Revoking a grant closes streams within 1 s.

Peer errors include `code`, `server`, `step`, `message`, `action`, and an optional `request_id` string (propagated from or generated for `X-Request-ID`, surfaced in Cluster UI error banners and `aetherflow-runner` logs). See [Peer clustering operator guide](./peer-clustering.md).

### 9. Additional Control-Plane Namespaces

Contract paths and core typed models (`4.0.x`) for these namespaces are defined in [config/openapi-v1.yaml](../config/openapi-v1.yaml) (note that several response schemas currently resolve to `GenericObject` envelopes):

| Domain | Representative Endpoints |
| :--- | :--- |
| **Backups** ([details](#backups)) | `GET /api/v1/admin/backup/list`, `GET /api/v1/admin/backup/overview`, `POST /api/v1/admin/backup/run`, `POST`/`GET /api/v1/admin/backup/download/{filename}`, `POST /api/v1/admin/backup/upload/{filename}`, `DELETE /api/v1/admin/backup/{filename}` |
| **Plugins** ([Plugin SDK](../plugins/README.md); plugins declaring `*:write`, `*:control`, or `*:admin` require an admin session on `/ui` and `/proxy`) | `GET /api/v1/auth/plugins`, `GET /api/v1/auth/plugins/{id}/ui`, `GET /api/v1/auth/plugins/{id}/proxy` (`GET`/`POST`/`PUT`/`PATCH`/`DELETE`), `GET /api/v1/auth/plugins/{id}/proxy/{rest}` (Axum wildcard `*rest`; sandboxed iframe bridge forwards `GET\|POST\|PUT\|DELETE` only), `GET /api/v1/admin/plugins`, `POST /api/v1/admin/plugins/{id}/control`, `POST /api/v1/admin/plugins/{id}/token` |
| **Users & Quotas** | `GET /api/v1/admin/quotas`, `PUT /api/v1/admin/quotas/{id}`, `POST /api/v1/admin/quotas/{id}/refresh` |
| **Notifications** | `GET /api/v1/auth/notifications`, `PUT /api/v1/auth/notifications/{id}/read`, `POST /api/v1/auth/notifications/dismiss-all`, `GET`/`POST /api/v1/admin/notifications/channels`, `GET`/`POST /api/v1/admin/notifications/rules` |
| **OIDC Provider** | `GET /api/v1/public/oidc/authorize`, `POST /api/v1/public/oidc/token`, `GET /api/v1/public/oidc/userinfo`, `GET /api/v1/public/oidc/jwks`, `POST /api/v1/public/oidc/revoke`, `POST /api/v1/public/oidc/introspect`, `POST /api/v1/public/oidc/device/authorize`, `POST /api/v1/auth/oidc/consent`, `POST /api/v1/auth/oidc/device/verify`, `POST /api/v1/auth/oidc/device/consent`, `GET`/`POST /api/v1/admin/oidc/clients` ([identity provider administration](#identity-provider-administration)) |
| **System Logs & Bookmarks** | `GET /api/v1/admin/logs`, `GET /api/v1/admin/logs/sources`, `GET`/`POST /api/v1/admin/logs/bookmarks`, `GET /api/v1/auth/ws/logs` |
| **MediaFlow** *(automated media scan and transcode approval queue)* | `GET /api/v1/admin/mediaflow/queue`, `POST /api/v1/admin/mediaflow/scan`, `POST /api/v1/admin/mediaflow/approve/{id}`, `POST /api/v1/admin/mediaflow/decline/{id}` |
| **Ingress & Blueprints** *(subdomain vhosts and multi-app config templates)* | `GET /api/v1/admin/ingress/configs`, `PUT /api/v1/admin/ingress/apps/{appName}`, `POST /api/v1/admin/blueprints/{appName}/sync` |
| **File Share** *(admin-staged transfers under `/var/lib/aetherflow/uploads`)* | `POST /api/v1/admin/fileshare/upload`, `GET /api/v1/admin/fileshare/download/{filename}`, `DELETE /api/v1/admin/fileshare/{filename}` |

#### Backups

All backup routes require an administrator session. Through a peer grant, reads need `settings: read`; running, uploading, downloading, and deleting need `settings: write`.

| Method | Endpoint | Description |
| :--- | :--- | :--- |
| `GET` | `/api/v1/admin/backup/list` | Bare array of verified snapshots: `filename`, `size`, `timestamp`, `checksum`, `app_version` (string or `null`), `kind` (`sqlite-snapshot`), `verified` (`true`), `created_at`, and `imported_at` (both string or `null`). Files that fail verification or the [eligibility rules](#backup-files) are left out. |
| `GET` | `/api/v1/admin/backup/overview` | `directory`, `retention` (`maxBackups`, `maxAgeDays`), `schedule` (`mode`, `optimalWindow`, `nextRunAt`, `lastRunAt`, `running`), `totals` (`count`, `bytes`), `latest` (`filename`, `timestamp`, `size`, or `null`; the newest snapshot this server made, ignoring imports), `skipped` (files that failed verification), and `restore` (`steps`, each with `id`, `description`, and `command`, plus the primary restore `command`). |
| `DELETE` | `/api/v1/admin/backup/{filename}` | Deletes one listed backup with its sidecars and writes a `backup_delete` audit entry. Optional `?checksum=<sha256>` names the content the caller confirmed. `404` when the file is missing; `409 LAST_BACKUP` for the only listed backup; `409 INTEGRITY_ERROR` when the file is not a listed backup; `409 BACKUP_CHANGED` (nothing deleted) when it differs from the confirmed or verified generation; `503 BUSY` while other backup maintenance holds the lock. |

##### Backup files

List, overview, and delete share one definition of a backup: a regular `.sqlite` file with a trusted owner, a matching `.sha256` sidecar, and a verified `.manifest.json`, whose name starts with a letter or digit and contains no `..`, `.tmp`, or `.staging`. Upload rejects any other name with `400`. A checksum-only file from an older tool is neither listed nor deletable here; manage it on the host with `af backup`.

An uploaded file records the import time in `imported_at` (also returned as `timestamp`). Its source version and creation time are unknown, so `app_version` and `created_at` are `null`. Uploading a byte-identical copy of an already verified backup under the same name keeps that backup's metadata. Publishing an upload and deleting a backup take the same maintenance lock as backup runs and `af backup`; an upload that cannot take it answers `503 BUSY`, and resending the last chunk retries.

Retention keeps the 10 newest backups; older ones beyond that are pruned once they are more than 7 days old. Restores run on the host through `af backup restore` (see [Backup & Staged Restore](./RUNBOOK.md#backup--staged-restore-af-host)); no API route overwrites the live database.

#### Identity provider administration

AetherFlow is the OpenID Connect provider for other apps. Reads are available through a `settings: read` peer grant; every client mutation is administrator-local and never reachable through a grant.

| Method | Endpoint | Description |
| :--- | :--- | :--- |
| `GET` | `/api/v1/admin/oidc/provider` | `issuer`, `discoveryUrl`, `authorizationEndpoint`, `tokenEndpoint`, `userinfoEndpoint`, `jwksUri`, `revocationEndpoint`, `introspectionEndpoint`, `deviceAuthorizationEndpoint`, `scopes`, `grantTypes`, `pkce`, `signingAlg`, and `googleLogin` (`configured`, `source`, `redirectUri`, `clientId`, `hasClientSecret`, `allowedEmails`, `allowedDomains`, `envConfigured`). Values match `/.well-known/openid-configuration` for the same request. Over a peer tunnel with neither `OIDC_ISSUER` nor `PUBLIC_URL` set, the request cannot name this server: `issuer`, `discoveryUrl`, and every endpoint are `null` and `issuerUnavailableReason` is `PEER_REQUEST_WITHOUT_PUBLIC_URL` (otherwise `null`). Google client secrets are never returned, and environment-sourced credentials are never exposed. |
| `PUT` | `/api/v1/admin/oidc/google` | Local-admin only (forbidden over peer grants). Saves `clientId`, optional `clientSecret` (encrypted at rest in SQLite via AES-256-GCM; omitting or sending `""` preserves a valid saved secret, otherwise returns `400 GOOGLE_SECRET_REQUIRED`), `redirectUri` (HTTPS, or HTTP only on loopback), `allowedEmails`, and `allowedDomains`. Returns `200` with `{ googleLogin }`. |
| `DELETE` | `/api/v1/admin/oidc/google` | Local-admin only (forbidden over peer grants). Clears the database-saved Google sign-in configuration so sign-in reverts to environment-variable fallback or becomes unconfigured. Returns `200` with `{ googleLogin }`. |
| `GET` | `/api/v1/admin/oidc/clients` | `clients`, each with `id`, `name`, `redirect_uris`, `created_at`, `public`, and `token_endpoint_auth_method` (`none` for public clients; `client_secret_basic` for confidential ones, which may also use `client_secret_post`). |
| `POST` | `/api/v1/admin/oidc/clients` | Takes `name`, `redirect_uris`, and optional `public` or `token_endpoint_auth_method`. Redirect URIs must use HTTPS (HTTP only for `localhost`, `127.0.0.1`, or `[::1]`) without credentials or fragments, surrounding whitespace, or control characters; authorization matches them exactly. Returns `201` with `client_id` and the one-time `client_secret` (empty for public clients). |
| `PATCH` | `/api/v1/admin/oidc/clients/{id}` | Takes `name` and/or `redirect_uris` with the same validation as create, and returns the updated client. |
| `POST` | `/api/v1/admin/oidc/clients/{id}/rotate-secret` | Returns `client_id` and a new one-time `client_secret`. Issued tokens stay valid. A token request still using the old secret gets `invalid_client` once the rotation commits, without consuming its grant. `409 PUBLIC_CLIENT` for public clients. |
| `DELETE` | `/api/v1/admin/oidc/clients/{id}` | Deletes the client and revokes its tokens, authorization codes, device codes, and consents. |

---

## Real-Time Telemetry (WebSockets)

AetherFlow pushes initial hardware state, live service status, log streams, and package installation progress over full-duplex WebSocket connections.

- **Ticket Handshake**: `GET /api/v1/auth/ws/ticket` (issues a single-use, 30-second TTL ticket).
- **Telemetry WebSocket**: `wss://<host>/api/v1/auth/ws?ticket=<ticket>` — mounted behind `auth_middleware`, requiring an active `aetherflow_session` cookie or `Authorization: Bearer` header and a valid single-use 30-second `?ticket=<ticket>` from `GET /api/v1/auth/ws/ticket`. When present, `Origin` must match the host or `ALLOWED_CORS_ORIGIN` (`403 FORBIDDEN` otherwise); in `v4.0.3`, `handle_websocket` hardcodes `cookie_authenticated = false`, so upgrades omitting `Origin` (including cookie requests without `Origin`, unlike `/api/v1/auth/ws/logs`) succeed.
- **Log Stream WebSocket (Admin Only)**: `wss://<host>/api/v1/auth/ws/logs` — accepts an optional `?ticket=<ticket>` (requested by the WASM dashboard via `/api/v1/auth/ws/ticket` and validated when non-empty) and requires an administrator `aetherflow_session` cookie or `Authorization: Bearer` header (`403 FORBIDDEN` for non-admins); cookie sessions require a matching/`ALLOWED_CORS_ORIGIN` `Origin`, while non-browser `Bearer` clients may omit `Origin`.

Upon connection, the server immediately sends an initial `METRICS_UPDATE` snapshot containing cached CPU, memory, storage, GPU, network, and service states so dashboard charts and status badges populate without waiting for the next polling interval.

Every message is a JSON object with a `type`. `af-models/src/live_events.rs` defines all of them for the server and the dashboard. Clients should ignore a `type` they do not know.

| `type` | Content | Sent | Who receives it |
| :--- | :--- | :--- | :--- |
| `METRICS_UPDATE` | `data.system`, and `data.services` when it is new to this client | About once a second | Every account; administrators get the full service details. Peers get `services: null` without `services: read`. |
| `NOTIFICATION` | `data`: the new notification | When an alert rule raises a notification | Every account and peer |
| `package:progress` | `package_id`, `job_id`, `action`, `status`, `progress`, `line`, `started_at`; `finished_at` only on the last message of a job | For every step of a package job | Every account, with a general `line` unless it is an administrator. Peers need `marketplace: read`. |
| `PENDING_ACTIONS` | `data.total`: the `total` of `GET /api/v1/admin/actions/pending` | When an action is queued, approved, or rejected | Administrators, and peers with `services: read` |
| `LOG_ENTRY` | `data`: one log line | Log stream only | Administrators, and peers with `services: read` |

Messages can be lost when a client is too slow, so treat them as a hint and keep reading the API now and then.

Each `METRICS_UPDATE` has `data.system`; `data.services` is only there when it is new to this client:

| `data.services` | Meaning |
| :--- | :--- |
| An object | The complete services list. It replaces the one before. It is sent once after connecting, and again when a service or the client's access changes. A change in `uptime` alone is sent at most once a minute. |
| Missing | Nothing new. Keep the last list. Before the first list it means that the services have not been read yet. |
| `null` | This connection has no access to services (a peer grant without `services: read`). Servers up to `v4.1.0` send the list in every frame, and `null` also while the services have not been read yet. |

Before a message of any `type`, the server checks the account, session, and peer grant again if anything was written to its database since the last check, if the session has expired, or if the last check is 5 seconds old. A revoked session is closed without another message.
