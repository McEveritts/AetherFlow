# AetherFlow Threat Model

## 1. Overview

This document maps CWEs and privilege boundaries across the **AetherFlow v4.0.7** architecture (companion documents: [Security Policy](../SECURITY.md), [Security Guide](./security.md)):

- **Control Plane (`af-api`)**: Unprivileged Rust (`Axum` + `Tokio`) HTTP/WebSocket server serving the external **Leptos Rust WebAssembly (`frontend-rs`)** SPA from `web/dist` (`STATIC_DIR`), running as `User=aetherflow` under `ProtectSystem=strict`, `ProtectHome=read-only`, and `NoNewPrivileges=yes`.
- **Privileged Runner (`af-runner`)**: Root daemon listening exclusively on `/run/aetherflow/runner.sock` (`0660 root:aetherflow`).
- **Scoped File Manager (`af-files` & `af-api::mcbrowser`)**: Native McBrowser tenant storage under `/var/lib/aetherflow/mcbrowser` (`0700`).
- **Persistence (`af-db` & `af-host`)**: Bundled SQLite (`rusqlite`) in single-writer `WAL` mode with AES-256-GCM (`enc:v1:`) secret encryption, volatile memory zeroization (`af-models::secret_zeroize`), and manifest-verified online backups.

---

## 2. CWE Mapping & Mitigations

### CWE-284 / CWE-285: Improper Access Control & Authorization

| Component | Threat | Mitigation |
| :--- | :--- | :--- |
| Route hierarchy (`af-api`) | Unauthenticated or cross-role access | Enforces `/api/v1/public`, `/api/v1/auth` (JWT + DB revocation), `/api/v1/admin` (live `role == "admin"`), `/plugins/:id/{ui,proxy}`, `/health*`, and `/metrics`.<br>• **FlowAI**: `ai/support` requires admin RBAC; `ai/chat` restricts cloud providers (`openai`, `gemini`, cloud `anthropic`) to admins unless `AF_AI_ALLOW_USER_CLOUD_PROVIDERS=1\|true` (local runtimes omit stored cloud keys; caveat: `mcbrowser/search?ai=true` with `>= 3` words calls `call_configured_ai` outside that gate/rate limiter).<br>• **Onboarding**: Empty-DB `auth/setup` requires `/var/lib/aetherflow/.setup-bootstrap-token` (`AETHERFLOW_SETUP_TOKEN`) on proxied/non-loopback calls (`403 SETUP_TOKEN_REQUIRED`); unproxied `127.0.0.1:8080` bypasses until first admin exists. |
| Plugin token RBAC & proxy (`af-api`) | Plugin token used outside authorized routes or for recursive proxy calls | `auth_middleware` (`plugin_claims_allow_request`) enforces segment-boundary `api_scopes` against manifest permissions and default-denied prefixes on plugin-to-API calls; the plugin reverse proxy (`backend-rs/crates/af-api/src/plugins/proxy.rs`) unconditionally rejects plugin tokens (`403 PLUGIN_PROXY_FORBIDDEN`) to block recursive proxying. |
| Host filesystem picker (`/api/v1/auth/fs`) | Non-admin user enumerating host directories | Restricted strictly to live-verified active `admin` accounts before path canonicalization or existence checks (caveat: default `cwd` fallback skips `/opt/AetherFlow` and `/var/lib/aetherflow` without filtering `/` or `/tmp` — keep `WorkingDirectory=/opt/AetherFlow/current` or set `AF_ALLOWED_FS_ROOTS`); non-admins stay confined to McBrowser. |
| Peer Clustering (`af-api::peers`, `af-runner`, `af-transcode`) | Unauthorized peer access, privilege escalation across peers, tunnel exposure, or transcode worker breakout | Migration 26 removed legacy single-master clustering (`CLUSTER_PSK`, `/cluster/v1/*`, `:50051`).<br>• **Pairing & tunnel**: Bootstrap enforces 4 KiB max, 5 req/min/IP, 300 s clock skew, 10-min single-use window, and 6-digit verify; peer traffic uses `afpeer0` (`SO_BINDTODEVICE`, `<tunnel_ip>:9443`) with `0640` tokens (`0600` key & `pending/`).<br>• **Grants & transcoding**: 8-area grants default to `None` (`PEER_SCOPE_DENIED`, including local-only `/api/v1/admin/oidc/google` and `/api/v1/admin/network/outline/*`), revocations stop streams/workers in `< 1 s`, NFSv4.2 binds `afpeer0`, and `af-transcode-worker.service` (`User=jellyfin` or fallback `User=af-transcode`, `Group=af-transcode`, `PrivateNetwork=yes`) enforces `SO_PEERCRED` (`AF_TRANSCODE_ALLOWED_PEER_UIDS`) + `/etc/aetherflow-transcode/transcode.env` (migrated automatically from `/etc/aetherflow/transcode.env` and `root:jellyfin` on self-update). See [Peer Clustering](./peer-clustering.md). |
| Subdomain Gateway Basic Auth, Apache `htpasswd` & `.aether.local` (`af-api` / `af-runner`) | Offboarded admin retaining Basic Auth access, or LAN/Tailscale/CGNAT peers reaching McVNC & protected apps unauthenticated | • **Gateway auth**: External `<app>.<baseDomain>` and HTTP `*.aether.local` require live admin sessions (`__Host-aetherflow_app` on HTTPS, `aetherflow_local_app` on HTTP `*.aether.local`) or Basic Auth across all 11 protected apps; `verify_proxy_basic_credentials` checks live SQLite `users` (`role == "admin"`, `totp_enabled == 0`, no `.master.creds`).<br>• **ruTorrent & LAN**: Local `127.0.0.1:8087` `rutorrent.conf` enforces `<RequireAll>` (`Require local` + `/etc/aetherflow/rutorrent-proxy-token.conf`), leaving `htpasswd` for custom blocks/`AF_APACHE_LISTEN_ALL=1`; `AF_ALLOW_UNAUTH_LOCAL_LAN=1` covers RFC 1918/link-local/ULA only, unconditionally excluding Tailscale (`100.64.0.0/10`) and loopback. |

### CWE-22 / CWE-59: Path Traversal & Improper Link Resolution (Symlink Following)

| Component | Threat | Mitigation |
| :--- | :--- | :--- |
| Native McBrowser (`af-files`) | Escaping `/var/lib/aetherflow/mcbrowser/user-<id>` via `..`, symlinks, mount boundaries, or wide-tree FD exhaustion | Descriptor-confined capabilities reject `..`, NULs, backslashes, and symlinked mutation parents under `0700` roots; opt-in symlink reads use `openat2` target verification, and BFS walks cap depth at `MAX_PATH_COMPONENTS (64)` without holding open FDs.<br>• Recursive deletion (`remove_tree_with_outcome`) enforces `openat2(..., RESOLVE_NO_XDEV)` and `st_dev` mount-boundary guards, skipping mount points safely without unlinking host mounts. |
| Declarative Package Executor (`af-runner`) | Arbitrary file overwrite or `chown -R` on system roots via symlink planting | Applies to the 9 opt-in declarative Rust recipes (`AETHERFLOW_ENABLE_RUST_PACKAGES=1`, default OFF): `validate_filesystem_path` checks ancestors via `lstat` (`SecurityViolation`), blocks `FORBIDDEN_EXACT_PATHS` / `SHARED_SYSTEM_CHOWN_PATHS`, and enforces `.https_only(true)` artifact fetches (`v4.0.3` note: `resolve_github_tag` uses default `reqwest` TLS without `.https_only(true)`); config reads use `confined_fs::read_confined_text` (`2 MiB` cap). |
| Release & Backup Engines (`af-release`, `af-host`, `deploy/release-manager.sh`) | Malicious archive entries, decompression bombs, untrusted `--config`, or symlinked staging/helper paths | • **Archive & staging**: Enforces `ensure_no_symlink_ancestors`, root `0700` same-FS staging (`fchown`/`fchmod` + `renameat` + `fsync`), `512 MiB` download and `2 GiB` decompression caps, and symlink/hardlink/device rejection.<br>• **Config, helpers & provenance**: Enforces `O_NOFOLLOW` 31-key `--config` rules, atomic `0755 root:root` sync of `/opt/AetherFlow/packages/` and helper binaries/scripts, and `SHA256SUMS` + Sigstore/SLSA v1 verification (overridable via `AETHERFLOW_SKIP_PROVENANCE_VERIFY=1` in direct `--local` env or root-owned non-group/world-writable `aetherflow.env` only). |

### CWE-78: OS Command Injection & Privilege Escalation

| Component | Threat | Mitigation |
| :--- | :--- | :--- |
| Privileged Runner (`af-runner`) | Unprivileged API or plugin process executing arbitrary root commands, or orphaned child process groups holding locks | • **Caller & arg gating**: Enforces `SO_PEERCRED` + `/proc/<pid>/exe` caller checks and strict allowlists (`SAFE_SERVICE_NAME`, `SAFE_PKG_ID`, `SAFE_USERNAME`, `SAFE_APT_PKG_NAME`).<br>• **Execution**: Subprocesses run under tracked process groups (`af-release::process_group`, `20 s` drain `< 30 s TimeoutStopSec`, Dispatcharr stdin secrets); declarative steps use shell-free `execve` with `RunCommand` removed (caveat: all 123 packages default to `/bin/bash`, and 113 remain Bash-only when Rust recipes are enabled). |
| Managed Plugin Backends (`af-api` -> `af-runner`) | Managed plugin backend or `on_stop` hook inheriting `aetherflow` API OS identity or reaching host-loopback services | `af-runner` verifies cgroup v2 and `systemd >= 249`, re-validates `plugin.manifest.json`, and launches transient `aetherflow-plugin-<id>.service` units (`DynamicUser=yes`, `ProtectSystem=strict`, `InaccessiblePaths` masking control-plane & transcode paths, `SocketBindDeny=any`, `IPAddressDeny=any` / `IPAddressAllow=localhost`; see [Security Guide](./security.md)), failing closed with `503`.<br>• **Residual loopback caveat**: Units block WAN/LAN egress and unauthorized binds, `/metrics` requires auth, and `rutorrent` requires `/etc/aetherflow/rutorrent-proxy-token`, but without `PrivateNetwork=yes` plugins can connect to sibling `127.0.0.1:<port>` apps. |
| Human-Gated FlowAI (`af-api`) | Prompt injection triggering destructive host commands | LLM output is untrusted; proposed service `restart`/`stop` actions are queued in `pending_actions` (Approval Inbox) and cannot execute without explicit administrator approval (`POST /api/v1/admin/actions/:id/approve`). |
| Self-Updater (`af-runner` `/v1/self-update`) | Command injection or caller crash during updater launch | Channel/command validated via `validate_self_update_request`; launched via `systemd-run --collect` (`aetherflow-self-update-<command>-<channel>-<8hex>.service`) with non-secret `--setenv`, `0600` job `.conf`/`.json` state in `/run/aetherflow/.self-update-jobs/`, direct worker reads of GitHub tokens into zeroized memory, and immutable `env::current_exe().parent()` binary/script resolution. |

### CWE-613 / CWE-384: Session Expiration & Revocation

| Component | Threat | Mitigation |
| :--- | :--- | :--- |
| JWT lifecycle (`af-api`, `af-db`) | Stolen, weak-secret, or logged-out tokens remaining usable in SQLite or heap RAM | • **Secrets & TTLs**: Rejects `JWT_SECRET < 32` trimmed bytes or control chars; 15-min HS256 access TTL; sessions end 7 d after last use, 30 d cap.<br>• **Revocation**: `verify_active_session_on_conn` checks SQLite `revoked_tokens`, unexpired `active_sessions`, client fingerprint, active user status, and `sessions_revoked_after` across HTTP/proxy/cookies/`/metrics`/WS/OIDC. `/refresh` rejects deleted rows while preserving a 10 s strict-fingerprint `ROTATED_TOKEN_GRACE` (in-memory concurrent-refresh cache, `SecretString`, `4096` cap, 60 s sweep) keyed on live `leaf_jti` (active session token ID). |
| Account deletion (`af-api`) | Deleted user retaining active session or stranding last admin | Immediate transactional deletion revokes JWT sessions (`active_sessions` + `revoked_tokens` + immediate grace eviction), Subdomain Gateway Basic Auth (which resolves live admin `users` rows only), and OIDC tokens; verifies live owner existence on OIDC introspection and WebSocket upgrades; enforces last-usable-admin protection; and schedules durable `account_storage_cleanup`. Only hosts using legacy static Apache `htpasswd` fallback (custom Apache blocks, non-loopback `BIND_ADDR`, or `AF_APACHE_LISTEN_ALL=1` ruTorrent) require manual `htpasswd` cleanup. |

### CWE-311 / CWE-89: Cryptographic Storage & SQL Injection

| Component | Threat | Mitigation |
| :--- | :--- | :--- |
| Stored & in-memory secrets (`af-db`, `af-models`, `af-librespeed`) | Plaintext credentials in SQLite backups, debug logs, or freed heap spare capacity | • **At-rest AEAD & hashes**: `af-db` encrypts AI keys, `google_oauth_config.client_secret`, `totp_secret`, streaming/notification keys, `.master.creds`, and `master_credentials` via **AES-256-GCM** (`enc:v1:`, `AeadCore::generate_nonce`, keyed by `AES_MASTER_KEY`); `oidc_clients` secrets are SHA-256 hashed, `oidc_rsa.pem` is `0600`, `GOOGLE_CLIENT_SECRET` serves as environment fallback only when SQLite is unconfigured, and `af-librespeed` validates salts via `try_from`.<br>• **Heap zeroization**: Sensitive buffers use `SecretString`/`SecretBytes` (full-capacity zeroize-on-drop + redacted `Debug`). |
| SQLite queries (`af-db`) | SQL injection | Parameterized `rusqlite::params![]` queries throughout; online backups use `VACUUM INTO` (default) or `rusqlite::backup::Backup` inside private `0700` staging directories. |

### CWE-918 / CWE-601: SSRF & Host Header Poisoning

| Component | Threat | Mitigation |
| :--- | :--- | :--- |
| Outbound Webhooks (`backend-rs/crates/af-api/src/notifications_ext/webhook.rs`) | SSRF against loopback, link-local, or private LAN targets | Outbound webhook validation blocks loopback, unspecified, link-local, metadata, multicast, and RFC1918/CGNAT/ULA private targets by default (`AETHERFLOW_ALLOW_PRIVATE_WEBHOOKS=1` opts into RFC1918/CGNAT/ULA LAN targets while continuing to block loopback, link-local, and metadata). |
| Peer Pairing Bootstrap (`backend-rs/crates/af-api/src/peers/pairing.rs`) | SSRF against internal services or metadata endpoints via pairing strings | Initiator HTTPS pairing requests enforce OS-trusted TLS with redirects and proxy env overrides disabled, resolve and pin DNS targets, unconditionally block loopback, link-local/cloud metadata, unspecified, multicast, broadcast/reserved, and `AF_PEER_TUNNEL_CIDR`, and block RFC 1918, CGNAT (`100.64.0.0/10`), and IPv6 ULA (`fc00::/7`) unless `AF_PEER_ALLOW_PRIVATE_PAIRING_URLS=true` is explicitly enabled. |
| Streaming Collectors & FlowAI Endpoints (`af-services` `streaming.rs::validate_server_url`) | SSRF against cloud metadata, self-targeting `aetherflow-api`, or unsafe redirects | • **Private/Tailscale collectors**: Permits loopback, RFC1918/ULA, and CGNAT (`100.64.0.0/10`; `AETHERFLOW_BLOCK_CGNAT=1` disables) while blocking unspecified, link-local, cloud metadata, multicast, proxies, and redirects.<br>• **FlowAI self-target guard**: `anthropic-local` defaults to `http://127.0.0.1:8081` (`DEFAULT_ANTHROPIC_LOCAL_ENDPOINT`) and strips cloud keys; endpoints targeting loopback, unspecified, or `BIND_ADDR` on `PORT` fail with `400 AI_SELF_TARGET_REJECTED` (`v4.0.3` note: hostname aliases resolve via DNS without resolved-IP loopback filtering). |
| Host Header Validation & HTML XSS/CSP Controls (`ALLOWED_HOSTS`) | Host header poisoning in OAuth/OIDC redirects, CSP `connect-src`, unauthenticated `/refresh` floods | • **Host & CSP enforcement**: Outer `host_validation_middleware` implicitly trusts canonical loopback IPs, `localhost`, `baseDomain`, enabled per-app domains, and authenticated `.aether.local`, rejecting unlisted IPv4/IPv6/host headers with `400 INVALID_HOST` before OIDC/CSP; `security_headers_middleware` sets `200 OK` CSP `connect-src` from `ValidatedRequestHost` (enforcing static policies on plugin, OpenAPI UI, API, and error routes) without rewriting HTML bodies.<br>• **Refresh rate limiting**: `/api/v1/public/auth/refresh` (public router) plus `/api/v1/auth/refresh` and `/api/auth/refresh` (refresh sub-router) enforce `auth_rate_limit_middleware` (`10 req/min/IP`), which answers requests without a session token itself (`401`, not counted); `AF_DISABLE_RATELIMIT` is ignored in `production\|release`. |

---

## 3. Trust Boundaries

```text
[Internet / LAN / Tailscale 100.64.0.0/10] ──HTTPS/TLS──> [Apache2 + Subdomain Gateway]
                                                                 │ (*.aether.local authenticated by default;
                                                                 │  opt-in AF_ALLOW_UNAUTH_LOCAL_LAN=1 for RFC1918/ULA/link-local only)
                                                   127.0.0.1:8080 (AetherFlow-Setup;
                                                   af-api bare default is 0.0.0.0:8080)
                                                                 ▼
             [aetherflow-api.service (Rust / af-api)]
             (User=aetherflow • ProtectSystem=strict • ProtectHome=read-only • NoNewPrivileges=yes)
                  ├──> [/var/lib/aetherflow/aetherflow.sqlite (0600/0640)]
                  ├──> [/var/lib/aetherflow/mcbrowser/user-<id> (0700)]
                  ├──> [Optional ReadWritePaths: -/srv -/mnt -/media -/data -/opt/AetherFlow/backend/data]
                  ├──> [afpeer0 Tunnel Listener (<tunnel_ip>:9443, SO_BINDTODEVICE, X-AF-{Link,Grant}-Token)]
                  ├──> [/run/aetherflow-transcode/transcode.sock & /run/aetherflow-transcode-worker/worker.sock (SO_PEERCRED)]
                  └──> [/run/aetherflow/runner.sock (0660 root:aetherflow)]
                                   │
                                   ▼
             [aetherflow-runner.service (Root Daemon / af-runner)]
                  ├──> [systemd Service Manager]
                  ├──> [9 Opt-In Declarative Rust Recipes / Locked Bash Package Scripts]
                  ├──> [Peer Clustering Helpers (/v1/peer-{network,storage,transcode}: afpeer0, NFSv4.2, af-transcode-worker.service)]
                  ├──> [aetherflow-self-update-<command>-<channel>-<8hex>.service (af-release)]
                  └──> [aetherflow-plugin-<id>.service (DynamicUser=yes • RO assets/token • 0700 StateDirectory • Inaccessible control-plane & transcode paths • SocketBindDeny=any / SocketBindAllow=<port> • IPAddressDeny=any / IPAddressAllow=localhost)]
```

---

## 4. Risk Matrix

| Risk | Likelihood | Impact | Severity | Status |
| :--- | :--- | :--- | :--- | :--- |
| Privilege escalation across `runner.sock` | Low | Critical | HIGH | Mitigated (`SO_PEERCRED` + `/proc/<pid>/exe` + strict allowlists + `lstat`/`confined_fs` guards + tracked `af-release::process_group` supervision; Bash installers remain audited privileged paths; `DeclarativeStep::RunCommand` removed) |
| Managed plugin reading/writing API control-plane files, transcode sockets, or `runner.sock` | Low | Critical | HIGH | Mitigated (`af-runner` transient `DynamicUser=yes` units + `InaccessiblePaths` including `/run/aetherflow-transcode*` + read-only `/run/aetherflow-plugin-{app,token}` mounts + fail-closed `503 PLUGIN_ISOLATION_UNAVAILABLE`) |
| Managed plugin reaching sibling host-loopback Marketplace apps (`127.0.0.1:<port>`) | Low | Medium | MEDIUM | Residual boundary (`SocketBindDeny`/`SocketBindAllow` and `IPAddressDeny=any` / `IPAddressAllow=localhost` block unauthorized binds and external/LAN egress, `/metrics` requires `METRICS_BEARER_TOKEN` or active admin session, and `rutorrent` requires `/etc/aetherflow/rutorrent-proxy-token.conf`, but `IPAddressAllow=localhost` still permits loopback TCP connects without `PrivateNetwork=yes`; install only reviewed/trusted plugins) |
| Lateral movement or unauthorized mutation across paired Peer Clustering servers | Low | High | HIGH | Mitigated: dedicated `afpeer0` WireGuard + `SO_BINDTODEVICE`, mode `0640` held tokens, zero-access 8-area grants, `PEER_SCOPE_DENIED` on local routes, `< 1 s` revocation teardown, tunnel-bound NFSv4.2, and isolated `af-transcode-worker.service`. Residual risk covers explicit write grants and `sec=sys` NFS — see [Peer Clustering](./peer-clustering.md#operational-limits-and-safeguards). |
| Offboarded admin retaining Subdomain Gateway Basic Auth | Low | High | HIGH | Mitigated (`verify_proxy_basic_credentials` checks live SQLite `users` rows with `role == "admin"` and `totp_enabled == 0` only; `.master.creds` fallback removed; external `rutorrent` routed through Subdomain Gateway; static `htpasswd` limited to custom blocks / `AF_APACHE_LISTEN_ALL=1`) |
| Unauthenticated LAN / Tailscale (`100.64.0.0/10`) access to gateway-protected apps via `Host: <app>.aether.local` | Low | Critical | HIGH | Mitigated (all 11 protected apps require authentication on `*.aether.local` by default, including TOTP `aetherflow_local_app` cookie launch; opt-in `AF_ALLOW_UNAUTH_LOCAL_LAN=1` strictly excludes `100.64.0.0/10` and loopback) |
| Tenant file escape in McBrowser | Low | High | HIGH | Mitigated (`af-files` capability scoping + `openat2` opt-in read confinement + `MAX_PATH_COMPONENTS` depth-capped FD-free BFS walks + `RESOLVE_NO_XDEV` / `st_dev` `remove_tree_with_outcome` mount-boundary skipping + strict mutation-parent symlink rejection + admin-only `/fs`; avoid bind mounts under `user-*`) |
| Broken update killing the updater mid-restart or drifting system helpers | Low | High | HIGH | Mitigated (dynamic transient `aetherflow-self-update-<command>-<channel>-<8hex>.service` + WAL-safe snapshot + same-FS `0755 root:root` atomic package/helper sync + binary path check + durable receipts) |
| AI prompt injection mutating host state | Medium | High | HIGH | Mitigated (Approval Inbox `pending_actions` gate + `admin_audit_log`) |
| API key, JWT, or TOTP secret plaintext exposure in DB or heap RAM | Low | High | HIGH | Mitigated (AES-256-GCM Secret Encryption `enc:v1:` keyed by `AES_MASTER_KEY` + full-capacity `SecretString`/`SecretBytes` volatile zeroization + bounded `ROTATED_TOKEN_GRACE` pruning) |

---

*Last updated: 2026-12-08 (AetherFlow v4.0.7)*
