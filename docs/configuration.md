# Configuration Reference

AetherFlow v4.0.7 stores runtime secrets and host configuration in `/etc/aetherflow/aetherflow.env`, keeping mutable state separated from immutable release slots (`/opt/AetherFlow/releases/<epoch>`). Both `aetherflow-api.service` and `aetherflow-runner.service` load this file via systemd `EnvironmentFile=`, which PID 1 reads as `root` before dropping privileges to `User=aetherflow`.

`AetherFlow-Setup` and `af-release` enforce `0750` (`root:aetherflow`) on `/etc/aetherflow` and write `0640` (`root:aetherflow`), while `af provision` tightens files to `0600` (`root:root`). Keep `/etc/aetherflow/aetherflow.env` at `0640` (`root:aetherflow`) or `0600` (`root:root`). See [Security Guide](./security.md), [Operations Runbook](./RUNBOOK.md), and [Deployment Checklist](./deployment_checklist.md) for companion hardening and deploy verification steps.

## Environment File (`/etc/aetherflow/aetherflow.env`)

In production deployments provisioned by `AetherFlow-Setup`, environment variables live in `/etc/aetherflow/aetherflow.env` (for local development, a `.env` file in the repository root is also supported). After modifying `/etc/aetherflow/aetherflow.env`, restart the control plane services:

```bash
sudo systemctl restart aetherflow-runner aetherflow-api
```

---

## Core Variables

| Variable | Description | Default |
| :--- | :--- | :--- |
| `JWT_SECRET` | **Required.** Cryptographically random secret (`>= 32` bytes) used to sign HS256 session tokens. | `(Required)` |
| `AES_MASTER_KEY` | **Required in production.** 32-byte key (32 raw bytes, 64 hex chars, or Base64 decoding to 32 bytes) for AES-256-GCM DB secret encryption (`enc:v1:`). | `(Required in production)` |
| `AETHERFLOW_ENV` | Runtime environment (`production` or `release` enforces fail-closed `AES_MASTER_KEY` initialization and ignores `CSRF_DISABLED=true` and `AF_DISABLE_RATELIMIT=1\|true`). | `production` (packaged unit) |
| `AETHERFLOW_ENV_FILE` | Explicit path to the environment file inspected for `AES_MASTER_KEY` and release resolution. | `/etc/aetherflow/aetherflow.env` |
| `DATA_DIR` | Primary mutable state directory used by `aetherflow-api.service` and `aetherflow-runner.service`. | `/var/lib/aetherflow` |
| `PORT` | TCP listen port for `aetherflow-api`. If changed, update Apache2's reverse-proxy target from `127.0.0.1:8080` and reload `apache2`, set `HEALTH_ENDPOINT` (`http://127.0.0.1:<port>/health/ready`) in `/etc/aetherflow/aetherflow.env`, and restart `aetherflow-runner` and `aetherflow-api` (both UI/runner updates and `--local` deploys/rollbacks read `HEALTH_ENDPOINT` from `aetherflow.env` unless overridden via process env or `--config`). | `8080` |
| `BIND_ADDR` | Bind address for `aetherflow-api` (`AetherFlow-Setup` writes `BIND_ADDR=127.0.0.1` behind Apache2; bare execution and fresh `af provision` default to `0.0.0.0` unless isolated E2E mode is active — keep `127.0.0.1` behind Apache2). | `127.0.0.1` (Setup) / `0.0.0.0` (bare / `af provision`) |
| `STATIC_DIR` | Optional explicit path to the built Rust WASM dashboard bundle (overrides `<exe-dir>/web/dist`). | `<exe-dir>/web/dist` |
| `AF_DB_PATH` / `DB_PATH` / `AETHERFLOW_DB_PATH` | Optional SQLite WAL DB path override (installed units default to `/var/lib/aetherflow/aetherflow.sqlite`; `aetherflow.env` resolves `AF_DB_PATH` > `DB_PATH` > `AETHERFLOW_DB_PATH`; process env/`--config`/isolated `--root` fail closed on conflicts; bare execution without `DATA_DIR` uses `<exe-dir>/data/aetherflow.sqlite`). | `/var/lib/aetherflow/aetherflow.sqlite` |
| `AETHERFLOW_RUNNER_SOCK` | Unix domain socket path for the privileged `aetherflow-runner.service` daemon. | `/run/aetherflow/runner.sock` |
| `PRIVILEGED_RUNNER_ENABLED` | Enables privileged runner readiness probing (`/v1/health`) alongside SQLite on `/health/ready` and `/api/v1/auth/ready` (`1`, `true`, `yes`, `on`, case-insensitive). | `false` (`true` in packaged unit) |
| `AETHERFLOW_BASE_DOMAIN` | Optional bootstrap/default `baseDomain` for automatic `<app>.<baseDomain>` subdomain ingress provisioning; a non-empty `baseDomain` saved in SQLite Settings takes runtime precedence after onboarding. | `(Configured in UI)` |
| `AETHERFLOW_SETUP_TOKEN` | Explicit one-time bootstrap token authorizing remote or Apache-proxied first-admin creation (`POST /api/v1/public/auth/setup`) when the `users` table is empty (otherwise auto-generated at `/var/lib/aetherflow/.setup-bootstrap-token`, mode `0600`). | `(Auto-generated file)` |
| `AETHERFLOW_SKIP_ENV_FILES` | When set to `1`, skips loading `/etc/aetherflow/aetherflow.env` (and fallback env files in tests/isolated tooling). | `0` |

---

## Storage & Native McBrowser (`af-files` + `af-api::mcbrowser`)

| Variable | Description | Default |
| :--- | :--- | :--- |
| `AF_MCBROWSER_ROOT` | Dedicated absolute directory owned by `aetherflow` (`0700`) for per-user McBrowser storage (`user-<id>`). | `/var/lib/aetherflow/mcbrowser` |
| `AF_MCBROWSER_MAX_UPLOAD_BYTES` | Maximum file size for resumable chunked uploads in Native McBrowser. | `68719476736` (`64 GiB`) |
| `AF_ALLOWED_FS_ROOTS` | Comma-separated roots accessible to administrator-only host path pickers (`GET /api/v1/auth/fs`). When unset, `af-api` allows `/mnt,/media,/srv,/data,/home` plus `env::current_dir()` whenever canonical `cwd` lies outside `/opt/AetherFlow` and `/var/lib/aetherflow` (note `/` and `/tmp` are admitted if `cwd` resolves there). | `/mnt,/media,/srv,/data,/home` + CWD (outside control-plane/data roots) |
| `AETHERFLOW_UPLOAD_DIR` | Directory used by the built-in authenticated **File Share** store (`/api/v1/auth/fileshare/*`, separate from [Native McBrowser](./mcbrowser.md) public share links). | `/var/lib/aetherflow/uploads` |

> [!WARNING]
> Setting `AETHERFLOW_BACKUP_DIR` (the backup destination directory configured below in [Release Engine & Package Executor](#release-engine--package-executor)), `AETHERFLOW_UPLOAD_DIR`, `AF_DB_PATH`, or `AF_MCBROWSER_ROOT` outside `/var/lib/aetherflow`, `/srv`, `/mnt`, `/media`, `/data`, or `/opt/AetherFlow/backend/data` fails under `aetherflow-api.service`'s `ProtectSystem=strict` unless added to `ReadWritePaths` in `/etc/systemd/system/aetherflow-api.service.d/local.conf`.

---

## Security, SSO & Ingress

### Google OAuth2 & OIDC Provider

Optional external OAuth2 login and built-in OIDC provider settings for downstream application SSO:

| Variable | Description | Default |
| :--- | :--- | :--- |
| `AETHERFLOW_GOOGLE_ALLOWED_EMAILS` | Fallback comma-separated email allowlist permitted to auto-provision a standard `role = 'user'` account on first Google OAuth login when Google sign-in is not configured in Settings (unknown emails are denied by default; Google OAuth never auto-bootstraps an `admin`). | `(Deny unknown)` |
| `AETHERFLOW_GOOGLE_ALLOWED_DOMAINS` | Fallback comma-separated email domain allowlist permitted to auto-provision a standard `role = 'user'` account on first Google OAuth login when Google sign-in is not configured in Settings. | `(Deny unknown)` |
| `GOOGLE_CLIENT_ID` | Fallback Google OAuth 2.0 Client ID when not configured in **Settings → Single sign-on** (SQLite `google_oauth_config`). | `(Optional)` |
| `GOOGLE_CLIENT_SECRET` | Fallback Google OAuth 2.0 Client Secret when not configured in **Settings → Single sign-on** (UI-saved secrets are stored encrypted in SQLite via `AES_MASTER_KEY`). | `(Optional)` |
| `GOOGLE_REDIRECT_URI` | Fallback callback URL, typically `https://<your-domain>/api/v1/public/auth/google/callback`, when not configured in **Settings → Single sign-on**. | `(Optional)` |
| `OIDC_ISSUER` | Issuer URL for the built-in AetherFlow OIDC provider. | `(Auto-detected)` |
| `OIDC_KEY_PATH` | Path to the persisted RSA 2048-bit PEM key (`0600`) used for OIDC JWKS signing. | `/var/lib/aetherflow/oidc_rsa.pem` |

### Cookie, Host, Proxy, Webhook & CSRF Hardening

| Variable | Description | Default |
| :--- | :--- | :--- |
| `ALLOWED_HOSTS` | **Required for non-loopback domains or IP literals.** Comma-separated permitted `Host` values (`hostnames`, IP literals, or `host:port`); implicitly trusts canonical loopback (`127.0.0.0/8`, `::1`), `localhost`, `baseDomain`, `<app>.aether.local`, and enabled app domains. | `(Auto-populated by Setup / \`af provision\`)` |
| `PUBLIC_URL` | Optional public HTTPS base URL (for example `https://node.example.com`) used for peer pairing strings, OIDC issuer/redirect URLs, and automatic acceptance by `host_validation_middleware` / `ALLOWED_HOSTS`. | `(Auto-detected / Optional)` |
| `ALLOWED_CORS_ORIGIN` | Comma-separated list of explicit frontend origin URLs for CORS and WebSocket `Origin` checks. | Localhost origins (`http://localhost:3000/8080/$PORT`, `http://127.0.0.1:3000/8080/$PORT`) |
| `TRUSTED_PROXIES` | Comma-separated list of trusted reverse-proxy IPs or CIDRs whose forwarded client IP and protocol headers (`X-Forwarded-For`, `X-Real-IP`, `X-Forwarded-Proto`) are honored for rate limiting (including `/api/v1/peer-pairing/request`) and subdomain proxying. Takes precedence over `TRUST_PROXY_HEADERS` when non-empty. | Loopback (`127.0.0.1`, `::1`) |
| `TRUST_PROXY_HEADERS` | Controls whether forwarded headers from loopback proxies are trusted when `TRUSTED_PROXIES` is unset (set `false` or `0` to ignore loopback forwarded headers; affects `OIDC_ISSUER` / `PUBLIC_URL` scheme and host detection behind a reverse proxy). | Loopback trusted (`false` only when peer IP is unavailable) |
| `AETHERFLOW_TLS_UPSTREAM_APPS` | Comma-separated app names (or `app:port` entries) whose loopback upstream speaks HTTPS instead of plain HTTP (`kasmvnc` / `af-kasmvnc` always use upstream TLS). | `(Unset — plain HTTP upstream)` |
| `AETHERFLOW_LIBRESPEED_SETTINGS_PATH` | Explicit override path to LibreSpeed `settings.toml` inspected for upstream TLS proxy requests. | `/etc/aetherflow/librespeed/{upstream-tls,settings}.toml` or `/opt/librespeed/settings.toml` |
| `AF_APACHE_LISTEN_ALL` | Opt-in (`1`) enabling legacy `rutorrent.htpasswd` / Apache listen-all templates on legacy setups. | `0` |
| `COOKIE_SECURE` | Emits `Secure` unconditionally on `aetherflow_session` cookies whenever set to anything other than `false` (regardless of HTTP vs HTTPS scheme, so `COOKIE_SECURE=true` blocks login cookies on plain HTTP `*.aether.local` — set `false` only for trusted plain-HTTP LAN testing). Fresh `af provision` and IP/`localhost`/`*.local` Setup runs write `false` (`--repair` preserves `false`); restore `true` behind HTTPS. | `true` (`false` in fresh `af provision` and IP/`*.local` Setup) |
| `CSRF_DISABLED` | Disables double-submit CSRF validation when `true` in non-production environments. **Ignored** whenever `AETHERFLOW_ENV` is `production` or `release`. | `false` |
| `AF_DISABLE_RATELIMIT` | Disables auth/OIDC/AI rate limiting when `1` or `true` in non-production/test environments. **Ignored** whenever `AETHERFLOW_ENV` is `production` or `release`. | `false` |
| `AF_ALLOW_UNAUTH_LOCAL_LAN` | Opt-in (`1` or case-insensitive `true`) allowing unauthenticated access to gateway-protected `*.aether.local` apps from RFC 1918 (`10.0.0.0/8`, `172.16.0.0/12`, `192.168.0.0/16`), link-local (`169.254.0.0/16`, `fe80::/10`), and IPv6 ULA (`fc00::/7`) LAN clients only — unconditionally excludes Tailscale/CGNAT (`100.64.0.0/10`) and loopback (`127.0.0.0/8`, `::1`). Note that `172.16.0.0/12` includes local Docker bridge subnets. | `false` |
| `AETHERFLOW_ALLOW_PRIVATE_WEBHOOKS` | Opt-in (`1`, `true`, `yes`) permitting outbound notification webhooks to target RFC1918/CGNAT/ULA private LAN addresses (loopback, link-local, metadata, unspecified, and multicast targets remain blocked). | `false` |
| `AETHERFLOW_ALERT_REMINDER_HOURS` | Hours between reminders while an alert rule's problem lasts. `0` turns reminders off. | `24` |
| `METRICS_BEARER_TOKEN` | Optional static bearer token authorizing `GET /metrics` (`Authorization: Bearer <token>`) for Prometheus scrapers without requiring an interactive admin session cookie. | `(Admin session required)` |
| `METRICS_PUBLIC` | Opt-in flag (`1` or case-insensitive `true`) allowing unauthenticated access to `GET /metrics` (by default `/metrics` requires `METRICS_BEARER_TOKEN` or an active admin session even on loopback). | `false` |

### Systemd Service Hardening & Operator Drop-ins

The packaged control plane unit (`aetherflow-api.service`) enables `ProtectSystem=strict`, `ProtectHome=read-only`, `PrivateTmp=yes`, `NoNewPrivileges=yes`, `RestrictSUIDSGID=yes`, `DevicePolicy=closed` (with `/dev/dri`, `char-drm`, `/dev/nvidiactl`, `/dev/nvidia0`, `/dev/nvidia-modeset`, `/dev/nvidia-uvm`), `SupplementaryGroups=systemd-journal adm`, `ReadWritePaths=/var/lib/aetherflow /var/log/aetherflow /run/aetherflow` plus optional `-/srv -/mnt -/media -/data` and `-/opt/AetherFlow/backend/data`, and `UMask=0027`.

Host-specific overrides (custom supplementary groups, extra GPU devices, or additional `ReadWritePaths`) must not be edited directly in the packaged unit file. Configure them in an operator-owned systemd drop-in at `/etc/systemd/system/aetherflow-api.service.d/local.conf` (or via `systemctl edit aetherflow-api`):

```ini
[Service]
# Add host-specific supplementary groups (e.g. for shared media file access)
SupplementaryGroups=media

# Grant read/write access to host storage directories outside standard FHS paths
ReadWritePaths=/mnt/storage

# Optional: allow additional NVIDIA GPUs on multi-GPU hosts
DeviceAllow=/dev/nvidia1 rw
```

> [!WARNING]
> Do **not** bind-mount shared host directories beneath `/var/lib/aetherflow/mcbrowser/user-<id>/` via `BindPaths=`. Although `af-files` enforces `RESOLVE_NO_XDEV` / `st_dev` mount-boundary guards during recursive account cleanup (preserving mounted paths and auditing any skipped mountpoints), shared media should be exposed via explicit `ReadWritePaths` / `AF_ALLOWED_FS_ROOTS` instead of per-user McBrowser roots.

After creating or modifying a drop-in, reload systemd and restart the service:

```bash
sudo systemctl daemon-reload
sudo systemctl restart aetherflow-api
```

---

## FlowAI Multi-Provider Engine

Settings here act as fallback defaults; API keys configured in **Settings → FlowAI** are encrypted at rest in SQLite (`AES-256-GCM`) and take precedence:

| Variable | Description | Default |
| :--- | :--- | :--- |
| `GEMINI_API_KEY` | Google AI Studio API key (default model: `gemini-4-neon`; allowlist includes `gemini-4-carbon`, `gemini-4-hydrogen`, `gemini-3.8-flash`, and `gemini-3.5-flash-lite`). | `(Optional)` |
| `ANTHROPIC_API_KEY` | Anthropic API key for allowlisted Claude models (including `claude-sonnet-5-5` and `claude-fable-5-2`). | `(Optional)` |
| `OPENAI_API_KEY` | OpenAI API key for allowlisted OpenAI models (including `gpt-6.2-sol`, `gpt-6.2-astra`, and `chat-latest`). | `(Optional)` |
| `OLLAMA_ENDPOINT` | Local Ollama endpoint URL. | `http://localhost:11434` |
| `LM_STUDIO_ENDPOINT` | Local LM Studio endpoint URL. | `http://localhost:1234` |
| `AF_AI_ALLOW_USER_CLOUD_PROVIDERS` | Allow non-admin users to dispatch paid cloud AI providers (`openai`, `gemini`, cloud `anthropic`) via `/api/v1/auth/ai/chat` (`1` or case-insensitive `true`). By default only administrators may dispatch paid cloud providers (`403 AI_PROVIDER_ADMIN_ONLY`; local runtimes remain available to all authenticated users). | `false` |
| `AETHERFLOW_BLOCK_CGNAT` | Set to `1` to block RFC 6598 CGNAT (`100.64.0.0/10`) hosts in FlowAI and streaming server URL validation. | `false` (CGNAT permitted for Tailscale) |

### Subscription CLI providers

These control the [CLI providers](./flowai.md#subscription-cli-providers) (`claude-cli`, `codex-cli`, `gemini-acp`). They are read only from the process environment; the web UI cannot set a binary path.

| Variable | Description | Default |
| :--- | :--- | :--- |
| `AF_AI_CLI_HOME` | `HOME` for every CLI process and its sign-in. Must be an absolute path the API user can write; created with mode `0700`. A relative value is ignored. | `/var/lib/aetherflow/ai-cli` |
| `AF_CLAUDE_CLI` | Absolute path of the Claude Code executable. | searched |
| `AF_CODEX_CLI` | Absolute path of the Codex executable. | searched |
| `AF_GEMINI_CLI` | Absolute path of the Gemini CLI executable. | searched |
| `AF_ANTIGRAVITY_CLI` | Absolute path of the Antigravity executable. | searched |
| `AF_AI_CLI_TIMEOUT_SECS` | Time limit for one CLI turn, in seconds (1 to 3600). | `180` |
| `AF_AI_CLI_MAX_CONCURRENCY` | CLI turns and status probes that may run at once (1 to 16). A request that waits more than 10 s gets `429 AI_CLI_BUSY`. | `2` |
| `AF_AI_CLI_SANDBOX` | [Landlock and seccomp sandbox](./flowai.md#os-sandbox) around CLI processes: `auto` enforces what the host supports, `required` refuses to run without full enforcement (Landlock ABI 6 and the seccomp filter, x86_64 or aarch64), `off` disables both. Any other value counts as `required`. A `SystemCallFilter=` around the API must [allow the sandbox calls](./flowai.md#systemd-unit); upgrades do not add this to an installed unit. | `auto` |
| `AF_AI_CLI_ALLOWED_PORTS` | Comma-separated TCP ports a sandboxed CLI may connect to in addition to 443 (Landlock ABI 4 and newer). | none |

Without an override, a CLI is looked up on the service `PATH`, then in `/usr/local/bin`, `/usr/bin`, `/opt/*/bin`, and the `.local/bin` and `.npm-global/bin` directories of the CLI home and the service user's home. An override that does not point to an executable makes the provider unavailable; it does not fall back to the search. While the sandbox is on, a program [inside the CLI home](./flowai.md#programs-inside-the-cli-home), or a link into it, is not used: the search skips it, and a provider with no other installation is reported as not installed.

Settings API payloads (`GET /api/v1/auth/settings` and admin-only `GET`/`PUT /api/v1/admin/settings`) serialize local AI preferences in camelCase (`localProvider`: `lm-studio`, `ollama`, or `anthropic-local`; `localModel`, e.g., `qwen2.5:14b`; `aiModel`), backed by snake_case SQLite `settings` columns (`local_provider`, `local_model`, `ai_model`).

`anthropic-local` defaults to `http://127.0.0.1:8081` and strips stored cloud API keys; endpoints targeting `aetherflow-api`'s listener (`PORT`, `BIND_ADDR`, loopback, unspecified) fail with `400 AI_SELF_TARGET_REJECTED`. Provider/runtime aliases (`lm-studio`, `ollama`, `anthropic-local`, `localai`, `local-test`, `local`, `gemini`, `openai`, `anthropic`) are rejected as model IDs (legacy `<runtime>:<model>` remains readable; remembered local runtimes never override a selected cloud model). See [FlowAI Assistant](./flowai.md).

---

## Storage Quotas & Suspension

AetherFlow coordinates SQLite storage accounting with host Linux disk quotas:

- **Control-Plane Quotas & Scan (`af-runner` / `setdisk`)**: Managed per SQLite user ID via **Storage quotas** (`GET/PUT /api/v1/admin/quotas*`, persisting SQLite `user_quotas` and invoking `setdisk`/`setquota` via `af-runner`). **Scan disk** (`POST /api/v1/admin/quotas/{id}/refresh`) scans `/home/<username>` and `<AF_MCBROWSER_ROOT>/user-<id>` while preserving any non-`active` status.
- **Suspension Enforcement**: Any non-empty quota status other than `active` blocks uploads and file writes (including zero-byte uploads and replacements) across **Native McBrowser** (`/var/lib/aetherflow/mcbrowser/user-<id>`) and **File Share** (`/var/lib/aetherflow/uploads` / `AETHERFLOW_UPLOAD_DIR`, `/api/v1/{auth,admin}/fileshare/*`) regardless of free disk space.
- **Direct CLI POSIX Disk Quotas (`af quota` / `setdisk`)**: Running `sudo af quota set <user> <size>` directly applies Linux POSIX filesystem quotas via `aetherflow-runner` per POSIX username without modifying SQLite `user_quotas`.

---

## Release Engine & Package Executor

All runtime service variables below are read by `aetherflow-api.service` and `aetherflow-runner.service` from `/etc/aetherflow/aetherflow.env` (or a `systemd` drop-in via `sudo systemctl edit aetherflow-runner`). For peer-to-peer clustering, media storage, and distributed Jellyfin transcoding, see [Peer clustering and API logs](#peer-clustering-and-api-logs), [API Reference — Peer Clustering](./API.md#8-peer-clustering), and the [Peer clustering operator guide](./peer-clustering.md).

| Variable | Description | Default |
| :--- | :--- | :--- |
| `AF_GITHUB_TOKEN` | Optional GitHub token for higher rate limits during API update checks, transient self-updates, and `--local` / `deploy/release-manager.sh` runs (falls back to `GITHUB_TOKEN` / `GH_TOKEN`). `af-runner` never forwards tokens into `systemd-run --setenv` or `<unit>.conf`; instead, `af-release` and `deploy/release-manager.sh` read them directly from `/etc/aetherflow/aetherflow.env` into redacted memory (unless `AETHERFLOW_SKIP_ENV_FILES=1`). | `(Unauthenticated)` |
| `HEALTH_ENDPOINT` | Readiness URL polled by `af-release` / `deploy/release-manager.sh` after symlink swap. Loaded with unified precedence `process env > explicit --config > /etc/aetherflow/aetherflow.env > default-fallback --config > compiled default` (unless `AETHERFLOW_SKIP_ENV_FILES=1`). | `http://127.0.0.1:8080/health/ready` |
| `AETHERFLOW_RELEASE_CONF` | Optional path to an external `KEY=VALUE` release config file (matching `deploy/release-manager.conf`, e.g., `/etc/aetherflow/release-manager.conf`) read by `af-release` and `deploy/release-manager.sh`. Set inside `/etc/aetherflow/aetherflow.env` (+ restart `aetherflow-runner`) for runner-mediated updates, or pass via `sudo env AETHERFLOW_RELEASE_CONF=...` / `--config` for `--local` runs (runner-socket `af release deploy` rejects shell-exported `AETHERFLOW_RELEASE_CONF` without `--local`). | `/opt/AetherFlow/current/deploy/release-manager.conf` |
| `AETHERFLOW_BACKUP_DIR` | Directory where `af backup` and scheduled SQLite snapshots store archives, manifests, and `.sha256` sidecars. | `/var/lib/aetherflow/backups` |
| `AETHERFLOW_SKIP_PROVENANCE_VERIFY` | Break-glass override (`1`) bypassing Sigstore/SLSA v1 build provenance verification. Never forwarded by `af-runner` into `systemd-run --setenv` or `<unit>.conf`; honored only from the direct process environment (`sudo env AETHERFLOW_SKIP_PROVENANCE_VERIFY=1 af release ... --local`) or a trusted root-owned, non-group/world-writable `/etc/aetherflow/aetherflow.env`. | `0` |
| `AETHERFLOW_ENABLE_RUST_PACKAGES` | Opt-in flag (`1` / `true`) enabling `af-runner`'s 9 built-in declarative Rust package recipes before Bash fallback. | `false` |
| `AETHERFLOW_FORCE_BASH_PACKAGES` | Override flag (`1` / `true`) forcing `LegacyBashFallback` (invoking `packages/package/{install,remove}/*` Bash scripts via `af-runner`) even if `AETHERFLOW_ENABLE_RUST_PACKAGES` is set. | `false` |
| `AETHERFLOW_FORCE_BASH_RELEASE` | Escape-hatch flag (`1` / `true`, or `AETHERFLOW_RELEASE_ENGINE=bash`) routing `runner.sock` IPC `/v1/self-update` through legacy `deploy/release-manager.sh` instead of the default native Rust `af-release` engine (`AETHERFLOW_ENABLE_RUST_RELEASE` / `AETHERFLOW_USE_RUST_RELEASE` remain accepted no-op compatibility flags). | `false` |
| `AF_APP_NETWORK_ACCOUNTING` | Set `false` or `0` to stop measuring network traffic per app. While on, `aetherflow-runner` sets `IPAccounting=yes` on managed systemd units at runtime, without a restart and without changing files in `/etc`. After turning it off, reboot to clear the property from units that already have it. | `true` |
| `AF_HEAL_AUTO_APPROVE` | When `1` or `true`, `af-heal` (10-second poll loop) restarts failed managed systemd units automatically via `aetherflow-runner` with exponential backoff (`10s * 2^(attempt - 1)` = `10s`, `20s`, `40s`, up to 3 retries) instead of queueing an Approval Inbox action. | `false` |
| `AF_POST_SANDBOX_READINESS_TIMEOUT_SECS` | Per-package post-sandbox HTTP readiness probe timeout in seconds (strictly clamped to `10..=300`) for `aetherflow-runner.service`. | `120` (.NET/Java/Mono), `60` (heavy Python/Node), `30` (native/Go) |
| `AETHERFLOW_ALLOWED_RUNNER_UIDS` | Comma-separated additional Linux UIDs permitted by `aetherflow-runner.service` over `/run/aetherflow/runner.sock`. | `(Unset)` |
| `AETHERFLOW_CLI_BIN` / `AF_SPEEDTEST_BACKEND_BIN` | Explicit path overrides for `af` (`packages/system/af`, wrapper, or `af-runner`) and `speedtest-backend` (`installpackage-librespeed`). | `(/opt/AetherFlow/current/bin/*)` |
| `AETHERFLOW_SYSTEMD_RUN_BIN` / `AETHERFLOW_SYSTEMCTL_BIN` | Test path overrides in `af-runner`; skip UID-0, systemd, cgroup v2, and mount checks even in `production\|release` — never set them in `/etc/aetherflow/aetherflow.env` or production units. | `(Unset / PATH system binaries)` |
| `AF_LOG_RETENTION_MAX_BYTES` / `AF_LOG_RETENTION_KEEP` | Optional `/etc/aetherflow/log-retention.env` size cap (`1..=67108864` bytes) and rotated generation count (`1..=20`) read by `aetherflow-log-retention.service` (see [Marketplace Lifecycle Log Retention](./marketplace-log-retention.md)). | `10485760` (`10 MiB`) / `3` |

### Setup-Time Bootstrap Flags (`setup/AetherFlow-Setup`)

These environment variables apply when invoking `setup/AetherFlow-Setup` rather than runtime services:

| Variable | Description | Default |
| :--- | :--- | :--- |
| `AETHERFLOW_WEB_ADMIN_PASSWORD` | Optional initial web administrator password for unattended bootstrap (when unset, the first web admin is created via web onboarding using `/var/lib/aetherflow/.setup-bootstrap-token`). | `(Web onboarding)` |
| `AETHERFLOW_PREBUILT_TARBALL` / `AETHERFLOW_PREBUILT_SHA256_FILE` | Local candidate tarball and `SHA256SUMS` file passed to `AetherFlow-Setup` (`build_gold.sh` tarballs omit `.sigstore.json`, so pass `AETHERFLOW_SKIP_PROVENANCE_VERIFY=1` or `AETHERFLOW_PROVENANCE_BUNDLE_FILE`, plus `AETHERFLOW_RELEASE_TAG` if `.version` differs from Setup's default tag; pass `AETHERFLOW_REBOOT=no` with `--unattended --repair build_modern boot`). | `(Download from GitHub)` |
| `AETHERFLOW_BUILD_FROM_SOURCE` | When `1` (or `--from-source`), compiles `backend-rs` and `frontend-rs` locally from source during `setup/AetherFlow-Setup` instead of pulling prebuilt release tarballs. | `0` |
| `AF_ENABLE_LEGACY_SEEDBOX_ALIASES` | Opt-in flag (`1`) enabling legacy MD5 Digest `/etc/htpasswd` and Apache `aliases-seedbox.conf` on fresh installations (existing upgraded hosts are preserved automatically). | `0` |
| `AF_ALLOW_DIRECT_8080` | Opt-in flag (`1`) binding `aetherflow-api` directly to `0.0.0.0:8080` during setup instead of loopback `127.0.0.1:8080` behind Apache2. | `0` |
| `AF_TLS_ENABLED` / `SSL_ENABLED` | Optional setup-time flags (`1`) signaling TLS is enabled on IP-only, `localhost`, or `*.local` installs so `AetherFlow-Setup` writes `COOKIE_SECURE=true` instead of `false`. | `(Unset)` |

---

## Peer Clustering and API Logs

| Variable | Description | Default |
| :--- | :--- | :--- |
| `AF_SERVER_NAME` | Optional operator peer display-name override for this server. Resolution falls back through `AF_SERVER_NAME` → `HOSTNAME` → `/etc/hostname` → `"aetherflow"`. | `(Hostname / "aetherflow")` |
| `PUBLIC_URL` | Optional public `https://` origin embedded in single-use pairing strings (also used by OIDC and `ALLOWED_HOSTS`). | `(Auto-detected)` |
| `AF_PEER_TUNNEL_CIDR` | Subnet for peer tunnel addresses on `afpeer0`. Configure a subnet that avoids existing routes. | `10.231.0.0/16` |
| `AF_PEER_WG_PORT` | UDP listen port for the dedicated WireGuard interface. | `51821` |
| `AF_PEER_LISTEN_PORT` | TCP port for the API peer listener on the local tunnel address. | `9443` |
| `AF_PEER_MAX_CONN` | Concurrent requests admitted per peer link at the listener and outbound management proxy. | `64` |
| `AF_PEER_MAX_WS` | Concurrent proxied WebSockets per peer link. | `16` |
| `AF_PEER_RTT_WARN_MS` | Link RTT threshold in milliseconds for the Cluster warning. | `25` |
| `AF_PEER_ALLOW_PRIVATE_PAIRING_URLS` | Opt-in flag (`1` / `true` / `yes` / `on`) permitting RFC 1918 private, CGNAT (`100.64.0.0/10`), and IPv6 unique-local (`fc00::/7`) targets in public pairing HTTPS URLs on private LANs. Loopback, link-local/cloud metadata, unspecified, multicast, broadcast/reserved, and the peer tunnel CIDR remain unconditionally blocked. | `false` |
| `AF_LOG_FORMAT` | Set to `json` for structured API logs. The API continues to honor `RUST_LOG`. | Text |

Malformed or out-of-range values for `AF_PEER_LISTEN_PORT`, `AF_PEER_MAX_CONN`, `AF_PEER_MAX_WS`, and `AF_PEER_RTT_WARN_MS` emit a `tracing::warn!` log entry and fall back to their defaults.

### Distributed Transcoding Environment File (`/etc/aetherflow-transcode/transcode.env`)

Distributed transcoding overrides live in a dedicated, secret-free environment file at `/etc/aetherflow-transcode/transcode.env` (`0755` parent directory, file mode `0640`, owned by `root:af-transcode`, keeping `/etc/aetherflow` strictly `0750 root:aetherflow`). Self-updates (`af-release` and `deploy/release-manager.sh`) automatically migrate legacy `/etc/aetherflow/transcode.env` files and `root:jellyfin` ownership, and reconcile managed `20-aetherflow-transcode.{conf,env}` drop-ins and `/etc/tmpfiles.d/` rules. It is loaded via `EnvironmentFile=-/etc/aetherflow-transcode/transcode.env` by `aetherflow-api.service`, `aetherflow-runner.service`, enabled client app units (`jellyfin.service`, `af-silo.service`), and `af-transcode-worker.service`, though the generated `af-transcode-worker.service` unit places hardcoded `Environment=AF_TRANSCODE_WORKER_SOCK=...` and `Environment=AF_TRANSCODE_WORKER_SOCKET_MODE=0660` lines *after* `EnvironmentFile=` (overriding those two keys in `transcode.env` unless overridden via a systemd drop-in: `sudo systemctl edit af-transcode-worker.service`).

> [!CAUTION]
> Never place API keys, tokens, or secrets in `/etc/aetherflow-transcode/transcode.env`, and never load `/etc/aetherflow/aetherflow.env` in `af-transcode-worker.service` or `jellyfin.service`. `af-transcode` explicitly refuses to read any file named `aetherflow.env`.

| Variable | Description | Default |
| :--- | :--- | :--- |
| `AF_TRANSCODE_REAL_FFMPEG` | Absolute path to the real FFmpeg binary executed by the transcode shim and worker. | `/usr/lib/jellyfin-ffmpeg/ffmpeg` |
| `AF_TRANSCODE_WORKER_MAX_JOBS` | Maximum concurrent transcode jobs permitted on a worker (`1..=64`, clamped automatically). Advertised over link-authenticated tunnel `GET /health` as `worker_max_jobs` so controllers auto-clamp per-worker concurrency (`effective_max_jobs = min(max_jobs, worker_max_jobs)`). | `8` |
| `AF_TRANSCODE_DISPATCH_POLICY` | Controller default dispatch policy (`remote_first`, `local_first`, or `balanced`) when not overridden in **Cluster → Transcoding** (SQLite `transcode_dispatch_settings`). | `remote_first` |
| `AF_TRANSCODE_LOCAL_MAX_JOBS` | Maximum concurrent local **GPU** jobs on the controller across enabled apps (jobs using VA-API, QSV, NVENC, Vulkan, hardware filters, or a render node; `1..=64`, clamped automatically), tracked via `SO_PEERCRED` under `local_first` and `balanced` dispatch policies. Dispatch never routes a GPU job locally past this cap; only the last-resort fallback (no worker accepted the job) can exceed it, so playback does not fail. Overridden by **Local GPU jobs** in **Cluster → Transcoding** once saved. | `2` |
| `AF_TRANSCODE_LOCAL_MAX_CPU_JOBS` | Maximum concurrent local **CPU** jobs on the controller across enabled apps (software transcodes, including Live TV tuners without hardware acceleration; `1..=64`, clamped automatically). CPU jobs never use GPU slots. Live TV always runs locally and is never refused, so it can exceed this cap. Overridden by **Local CPU jobs** in **Cluster → Transcoding** once saved. | Same as the GPU cap until a CPU cap is saved |
| `AF_TRANSCODE_FFMPEG_THREADS` | Optional per-job worker FFmpeg thread cap (`1..=128`, clamped automatically; unset or `0` disables capping) applied to `-threads`, `-filter_threads`, and `-filter_complex_threads`. | `(Unset / uncapped)` |
| `AF_TRANSCODE_ADAPT_BACKEND` | Opt-in worker cross-backend adaptation mode: `off` (strict), `gpu` (or `cross_gpu`, QSV → VA-API when no Intel node is available), `prefer_qsv` (promote VA-API → QSV on Intel workers + QSV → VA-API fallback), or `all` (or `gpu_and_cpu`, adds hardware → CPU software overflow). | `off` |
| `AF_TRANSCODE_CPU_PRESET` | x264/x265 preset (`ultrafast` … `placebo`) a worker uses when it adapts a hardware job to CPU (`AF_TRANSCODE_ADAPT_BACKEND=all`). When set, it replaces any preset the job carried; when unset (or not a valid preset name), the job's own valid preset is kept and anything else becomes `veryfast`. Faster presets such as `superfast` trade some compression efficiency for more concurrent streams on CPU-only workers. | `(Unset — veryfast)` |
| `AF_TRANSCODE_VAAPI_BFRAMES` | Maximum B-frames for VA-API H.264, HEVC, and AV1 encodes run on this node, whether the shim runs the job locally or a worker runs it (`0..=16`, clamped automatically). AetherFlow adds `-bf` after the encoder unless the job already sets `-bf`. `0` turns B-frames off: on integrated GPUs with a single encode engine they can cost a large share of encode throughput (about a third on an AMD integrated GPU with one VCN 3 encode engine), so turning them off fits more concurrent streams at a small cost in compression efficiency. | `(Unset — encoder default)` |
| `AF_TRANSCODE_VULKAN_COMPUTE` | Enables hardware Vulkan Compute probing and routing for `libplacebo` HDR tone-mapping and `*_vulkan` compute filters when a real integrated or discrete Vulkan GPU is present (software `llvmpipe` is rejected). Set to `false` (`0` / `no` / `off`) to disable Vulkan Compute on a node. | `true` |
| `AF_TRANSCODE_OPTIMIZE_VULKAN_TONEMAP` | Rewrites verified linear VA-API → Vulkan `libplacebo` HDR tone-mapping filtergraphs to pre-scale via `scale_vaapi` (preserving 10-bit `p010`) before Vulkan upload and tone-mapping on both remote workers and local shim execution. Set to `false` (`0` / `no` / `off`) to disable. | `true` |
| `AF_TRANSCODE_VULKAN_VIDEO` | Keeps experimental Vulkan Video hardware decode/encode (`-hwaccel vulkan`, `*_vulkan` video encoders) disabled by default and strips `*_vulkan` encoders from advertised capabilities so Vulkan Compute HDR tone-mapping stays enabled independently. Set to `true` (`1` / `yes` / `on`) to opt in on GPUs exposing verified `VK_KHR_video_decode_*` / `VK_KHR_video_encode_*` extensions. | `false` |
| `AF_TRANSCODE_DISPATCHER_SOCK` | Override for the controller dispatcher Unix socket shared between `aetherflow-api.service` and enabled client apps (`jellyfin.service`, `af-silo.service`) via the `af-transcode` group. | `/run/aetherflow-transcode/transcode.sock` |
| `AF_TRANSCODE_WORKER_SOCK` | Override for the `af-transcode-worker.service` Unix socket path. Because `af-runner` renders hardcoded `Environment=AF_TRANSCODE_WORKER_SOCK=...` after `EnvironmentFile=-/etc/aetherflow-transcode/transcode.env`, changing this for `af-transcode-worker.service` requires a systemd drop-in (`sudo systemctl edit af-transcode-worker.service`). | `/run/aetherflow-transcode-worker/worker.sock` |
| `AF_TRANSCODE_WORKER_SOCKET_MODE` | Octal permission mode for the worker Unix socket (fails closed on invalid or world-accessible modes; read from worker process env — because `af-runner` renders hardcoded `Environment=AF_TRANSCODE_WORKER_SOCKET_MODE=0660` after `EnvironmentFile=`, set this via a systemd drop-in on `af-transcode-worker.service` rather than `transcode.env`). | `0660` |
| `AF_TRANSCODE_ALLOWED_PEER_UIDS` | Comma-separated numeric UIDs or Linux usernames permitted via `SO_PEERCRED` to submit jobs to `af-transcode-worker.service` (read from `/etc/aetherflow-transcode/transcode.env`; when unset or empty, restricts callers to `[worker_euid (jellyfin or af-transcode), root (0), aetherflow]` and fails closed on invalid values; set `*` or `any` to rely on socket permissions alone). | `(Unset — worker UID [jellyfin or af-transcode], root [0], aetherflow)` |
| `AF_TRANSCODE_ALLOWED_CWD_ROOTS` | Optional colon-separated canonical absolute directory roots permitted for worker child `ffmpeg` working directories (read from worker process environment, such as `30-aetherflow-transcode-paths.conf`, or `/etc/aetherflow-transcode/transcode.env`; absent or out-of-root working directories clamp to the worker safe `cwd`, and jobs with `cwd`-relative outputs are refused when clamped). | `(Unset — [safe_cwd, /var/cache/jellyfin, /var/cache/silo])` |
| `AF_TRANSCODE_HANDSHAKE_TIMEOUT_MS` | End-to-end handshake timeout (ms) for the FFmpeg shim before falling back to local `ffmpeg`. | `2000` |
| `AETHERFLOW_TRANSCODE_BIN` | Runner-only (`aetherflow-runner.service`) explicit override path to `af-transcode`; configure in `/etc/aetherflow/aetherflow.env` or via `sudo systemctl edit aetherflow-runner.service` (defaults to release bundle `bin/af-transcode`). | `<release-dir>/bin/af-transcode` |
| `MESA_SHADER_CACHE_DIR` / `MESA_SHADER_CACHE_MAX_SIZE` / `MESA_SHADER_CACHE_DISABLE` | Worker-local host Mesa shader cache overrides (never accepted from remote callers). `af-transcode-worker.service` sets `CacheDirectory=aetherflow-transcode-worker` and defaults cache path/size automatically. | `/var/cache/aetherflow-transcode-worker/mesa-cache` / `512M` |
| `RUSTICL_ENABLE` / `RADV_PERFTEST` / `ANV_VIDEO_DECODE` / `LIBVA_*` / `VK_*` / `OCL_ICD_VENDORS` / `AMD_VULKAN_ICD` / `ONEVPL_PRIORITY_PATH` / `MFX_HOME` | Optional worker-local GPU driver, Vulkan/OpenCL/Rusticl, VA-API, and oneVPL environment keys preserved strictly from the worker's own systemd environment and `/etc/aetherflow-transcode/transcode.env` (never accepted from remote callers). | `(Unset)` |

*(Internal guard variable `AF_TRANSCODE_SHIM_ACTIVE` is set automatically by the shim to prevent recursive invocation and must not be configured manually.)*

The **Cluster** tab guides pairing, endpoint selection, media storage, and distributed transcoding (Jellyfin and Silo); see [Peer clustering operator guide](./peer-clustering.md).

---

## Database & Backup Inspection

AetherFlow uses bundled **SQLite (`rusqlite`)** in `WAL` mode as its sole persistence engine (Redis is not required in v4.0.7).

### Backup Download Re-Authentication & Chunked Uploads

- **Browser Download Flow**: Prompted for the current administrator password, the dashboard sends `{"password": ...}` to `POST /api/v1/admin/backup/download/{filename}` (attaching `X-Reauth-Password` when ASCII) with session and CSRF verification, receives a 60-second `HttpOnly` single-use proof cookie bound to that filename and session, and starts a streaming `GET`. Request a new download after expiry or a server restart.
- **Server Precedence & OAuth**: Password-backed admins check JSON body `password`, then `X-Reauth-Password-Encoded` (UTF-8 percent-encoded), then `X-Reauth-Password`. For passwordless OAuth administrators, `X-Reauth-TOTP` is **mandatory** whenever `totp_enabled != 0` (`X-Reauth-Confirm` is ignored/rejected); when `totp_enabled == 0`, `X-Reauth-Confirm` (`oauth` or `download-backup`, case-insensitive) requires a fresh session (`session_auth_time <= 300s` old) backed by an unexpired row in SQLite `active_sessions`.
- **CLI / API Clients**: Send the reauth header directly on the authenticated `GET` request; never place passwords in a URL.
- **Chunked Backup Uploads (`POST /api/v1/admin/backup/upload/{filename}`)**: Upload sessions accept between `1` and `4,096` chunks per upload. Invalid chunk counts are rejected before staging files, progress inspection enumerates staged parts rather than probing every claimed index, and background `maintain_backup_upload_staging` cleans expired staging directories.

> [!CAUTION]
> Never copy a live SQLite database with plain `cp` or `tar` while `aetherflow-api` is running. Always use **Settings → Backups & restore** or `sudo af backup create` (`af-host` WAL-safe snapshot + `PRAGMA quick_check` + `PRAGMA integrity_check` + `.manifest.json` + `.sha256`). Changing `AES_MASTER_KEY` without re-entering stored credentials renders existing encrypted secrets (AI keys, TOTP secrets, streaming API keys, notification credentials, `/var/lib/aetherflow/.master.creds`, and SQLite `system_config.master_credentials`) unreadable.

```bash
# Inspect live database status and verify backups via the unified Rust CLI
sudo af release status
sudo af backup list
```
