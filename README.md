<div align="center">

<img src="./docs/assets/banner.svg?v=4.1.0" alt="AetherFlow — Self-hosted bare-metal control plane" width="100%">

<br>

[![Latest Release](https://img.shields.io/github/v/release/McEveritts/AetherFlow?style=flat-square&logo=github&label=Stable&color=6366f1)](https://github.com/McEveritts/AetherFlow/releases/latest)
[![Nightly](https://img.shields.io/github/v/release/McEveritts/AetherFlow?include_prereleases&style=flat-square&logo=github&label=Nightly&color=8b5cf6)](https://github.com/McEveritts/AetherFlow/releases)
[![CI](https://img.shields.io/github/actions/workflow/status/McEveritts/AetherFlow/ci.yml?branch=master&style=flat-square&logo=githubactions&logoColor=white&label=CI)](https://github.com/McEveritts/AetherFlow/actions/workflows/ci.yml)
[![Security Gate](https://img.shields.io/github/actions/workflow/status/McEveritts/AetherFlow/security.yml?branch=master&style=flat-square&logo=githubactions&logoColor=white&label=Security)](https://github.com/McEveritts/AetherFlow/actions/workflows/security.yml)
<br>
[![Rust](https://img.shields.io/badge/Control_Plane-Rust_·_Axum_+_Tokio-DEA584?style=flat-square&logo=rust&logoColor=white)](./backend-rs)
[![WebAssembly](https://img.shields.io/badge/Dashboard-Leptos_·_WebAssembly-654ff0?style=flat-square&logo=webassembly&logoColor=white)](./frontend-rs/README.md)
[![Catalog](https://img.shields.io/badge/Marketplace-82_native_apps-9333ea?style=flat-square)](./docs/marketplace.md)
[![OS](https://img.shields.io/badge/Debian_13%2B_·_Ubuntu_24.04%2B-A81D33?style=flat-square&logo=debian&logoColor=white)](./setup)
[![License: GPL v3](https://img.shields.io/badge/License-GPLv3-10b981?style=flat-square)](./LICENSE.md)

**[Install](#-quick-install)** · **[What's new](#-whats-new-in-v407)** · **[Features](#-features)** · **[Peer Clustering](#-peer-clustering)** · **[Architecture](#-architecture)** · **[Catalog](#-124-app-native-catalog)** · **[Docs](./docs/README.md)** · **[Changelog](./CHANGELOG.md)**

</div>

---

**AetherFlow** turns a bare-metal Linux server into a self-hosted media and infrastructure appliance, with no containers. A **Rust control plane** and a **Leptos WebAssembly dashboard** built on the **UI v2 "Softened A" flat design system** install, update, and supervise **124 native applications** directly through `systemd` (via locked Bash installers by default, or 9 opt-in Rust recipes). The same dashboard handles real-time hardware telemetry, a scoped file manager, streaming analytics, WireGuard, Tailscale, and Outline VPN networking, human-approved AI operations, and **peer clustering** across independent servers.

<div align="center">
  <picture><source media="(prefers-color-scheme: light)" srcset="./docs/assets/screenshots/light/overview.png?v=4.0.7"><img src="./docs/assets/screenshots/dark/overview.png?v=4.0.7" alt="AetherFlow Overview dashboard showing live CPU, GPU, memory, network, and storage telemetry" width="100%"></picture>
  <sub><i>Overview: live hardware telemetry, service health, and storage in the UI v2 "Softened A" Design System. Screenshots follow your GitHub theme (dark or light); 1440p, fixture data.</i></sub>
</div>

---

## ✨ What's new in v4.1.0

v4.1.0 brings **per-app Stable / Nightly update channels**, **distributed transcoding for Jellyfin and Silo** with worker fallback and health checks, **structured FlowAI service proposals** with untrusted-rationale labelling in the Approval Inbox, `af inspect --json`, **McHub** and **Gitea Pages** (82 Marketplace apps), and Apache timeout, WebSocket, and update-check reliability fixes to `master`. It rolls up the `v4.0.9` and `v4.1.0-nightly` milestones. Stable and nightly are back at parity ([`v4.0.7...v4.1.0`](https://github.com/McEveritts/AetherFlow/compare/v4.0.7...v4.1.0)), and there are no breaking API or CLI changes since `v4.0.7`.

| | Since v4.0.7 |
| :--- | :--- |
| 🔀 **Per-app update channels** | **Marketplace → Update channel** picks **Stable** or **Nightly** for 34 apps with verifiable upstream pre-release tracks (also `PUT /api/v1/admin/packages/:id/channel` and `af package … --channel`). Switching back to Stable never downgrades: the nightly build stays until a newer Stable release ships, and Grafana, Jellyfin, Tailscale, and Netdata return to their official stable APT sources. |
| 🎞️ **Jellyfin + Silo transcoding** | Silo joins Jellyfin for peer offload (**Migration 32** records each job's `source_app`). Workers are checked before the WebSocket upgrade, refuse with `WorkerUnavailable` before `ffmpeg` starts so the controller can fail over or run locally, report `worker_socket_ready`, and back off `60s → 600s`. Self-updates hand Stage 3 reconciliation to the new release. Upgraded workers take software-decode jobs, and two new knobs tune throughput: `AF_TRANSCODE_CPU_PRESET` and `AF_TRANSCODE_VAAPI_BFRAMES`. |
| 🤖 **FlowAI proposals & `af inspect`** | FlowAI proposes restarts and stops only through validated `af-proposal` JSON blocks. Core units can't be stopped, and FlowAI is capped at 10 of 50 inbox slots. The Approval Inbox leads with server-derived facts and labels AI rationale as untrusted in all 6 locales. `af inspect --json` and `af help --json` give scripts a redacted, per-section view of the host and the CLI. |
| 📦 **82 Marketplace apps** | Adds **McHub** (Jellyfin community hub) and **Gitea Pages**. Piped logs to journald (fixing `AH00091`), and Piped, Invidious, and Outline VPN installs fail fast with recent service output. **Check for updates** re-queries upstream after one minute within a learned GitHub API budget. |
| 🛡️ **Reliability** | Apache proxy timeouts drop to 1800 s, avoiding the libapr 1.7.5/1.7.6 bug that let stuck requests exhaust workers. Dashboard WebSockets survive session refreshes. **Settings → Updates** can clear a missing update receipt. `af-runner` rebuilds artifact URLs as HTTPS-only. A race in the Servarr socket-owner check is fixed, and the test suite is 59% leaner. |

Full notes: **[v4.1.0 release notes](./docs/releases/v4.1.0.md)** · **[CHANGELOG](./CHANGELOG.md)** · **[v4.0.7 release notes](./docs/releases/v4.0.7.md)** · **[Upgrading & Rollbacks](./docs/upgrading.md)**

<details>
<summary><b>Previously in v4.0.7 — UI v2 "Softened A", Google OIDC &amp; Network v2</b></summary>
<br>

| | Shipped in v4.0.7 (`v4.0.4...v4.0.7`) |
| :--- | :--- |
| 🎨 **UI v2 "Softened A"** | All 16 migrated dashboard views (including **Approval Inbox v2** with a KPI strip, filters, keyboard shortcuts, and inline tonal callouts) plus standalone overlays use fill-first flat `.af-v2-panel` surfaces, filled borderless secondary controls, one solid primary CTA per view, zero gradients, 63 Rust `design_contract` tests, `360px`–`2560px` responsive layouts (Touch Mode `44px` targets), and full 6-locale parity (2,457 keys). |
| 🔐 **Configurable Google OIDC** | **Settings → Single sign-on** configures and clears Google OAuth 2.0 directly (`PUT`/`DELETE /api/v1/admin/oidc/google`, local-admin-only, forbidden over peer grants, audited). Persists in SQLite `google_oauth_config` (additive **Migration 31**) with AES-256-GCM (`enc:v1:`) `client_secret` encryption, preserving saved secrets when omitted and falling back to env vars when cleared. |
| 🌐 **Network v2, Outline keys & firewall** | Unified summary strip over WireGuard, Tailscale, Outline, External access, and Diagnostics. **Network → Outline** creates (one-time URL + QR), renames, limits, reveals (`no-store`, audited), and revokes Outline access keys. Direct-client packages manage tagged UFW/`iptables` rules (`AetherFlow: <package>`) for Outline VPN (`28442/tcp+udp`; API `28441/tcp` opt-in), WireGuard (`51820/udp`), and Quassel Core (`4242/tcp`). |
| 📺 **Streaming v2 & scheduled tasks** | Live cards show full video/audio/subtitle/container pipelines, buffer-ahead meters, and paused states while omitting Video rows and cover art for audio-only streams. Sticky **Playback details** drawer keeps IPs/device IDs admin-only. Transcode KPIs and analytics charts classify video strictly by real evidence, and Live view adds Jellyfin/Emby library counts and one-click scheduled tasks (e.g. *Scan Media Library*, *Generate Trickplay Images*). |
| 📦 **80 Marketplace apps** | Adds **Silo Server (`silo`)**, a bare-metal media server (`libvips >= 8.13`, isolated PostgreSQL + Redis DB 2). AdGuard Home binds local/VPN/LAN only, forwards to `127.0.0.1:53`, picks fallback ports in `5354–5399`, and pins `schema_version: 29`. Outline (Node 22) and n8n (Node 24) use private Node runtimes. Recyclarr migrates to v9; `rclone-vfs` waits for a `[remote]`; Piped surfaces build failures; update checks probe private version receipts via `aetherflow-runner` and restore Duplicati discovery. |
| 🎞️ **Transcode migration & FlowAI** | Self-updates automatically migrate `/etc/aetherflow/transcode.env` to `/etc/aetherflow-transcode/transcode.env` (`0640 root:jellyfin`) and reconcile managed Jellyfin, worker, API, and runner drop-ins (`#15`); `af cluster diagnose` checks shim permissions, `transcode.env` readability, and running Jellyfin state. FlowAI refreshes December 2026 cloud model presets with a dedicated model picker and *"Custom model ID…"* option. |
| 🛡️ **WAL lock & RustSec hardening** | Prevents in-process FD closes from stripping kernel SQLite WAL POSIX `fcntl` locks, guards UTF-8 character boundaries in localized meridiem timestamps, hardens live E2E onboarding/telemetry checks (`#19`), and upgrades `serde_json` to `1.0.157` across backend, WASM, and Rust Plugin SDK lockfiles (`RUSTSEC-2026-0649`, `RUSTSEC-2026-0650`). |

</details>

<details>
<summary><b>Previously in v4.0.4 — Settings overhaul, FlowAI subscription CLIs &amp; distributed transcoding</b></summary>
<br>

| | Shipped in v4.0.4 (`v4.0.3...v4.0.4`) |
| :--- | :--- |
| ⚙️ **Settings overhaul** | Nine tabs (General, Appearance & device, FlowAI, Notifications, Updates, Backups & restore, Single sign-on, Security & 2FA, Metadata) replace settings scattered across the dashboard. Saves carry a `revision`, so two admins editing at once no longer overwrite each other. |
| 🤖 **FlowAI subscription CLIs** | Chat through Claude Code CLI, Codex CLI, or an ACP agent (Gemini CLI or Antigravity) signed in on the server. They run tool-less as the `aetherflow` user inside a Landlock and seccomp sandbox. Chat pickers come from a per-user provider catalog, and Ollama and LM Studio are found at their default addresses. |
| 💾 **Backups & single sign-on** | Backups get an overview, per-file delete bound to the listed checksum, and labeled imports. Single sign-on shows the provider endpoints with Copy buttons and lets you edit connected apps and rotate their secrets. |
| 📦 **79 Marketplace apps** | Adds **Outline VPN** (native Shadowsocks server with digest-verified images and a Manager config copy action in Services) and **Mopidy** (music server behind the Subdomain Gateway). Invidious installs apply the Obsidian theme. |
| 🎞️ **Distributed transcoding** | Jellyfin now actually runs the AetherFlow transcode shim, and enabling verifies it. The controller has separate GPU and CPU job caps, so Live TV no longer takes GPU slots. |
| 🛡️ **Security fixes** | Static SQL for user lookups, unverified loopback TLS limited to `127.0.0.1`/`::1`, OIDC client secrets rechecked inside the token transaction, and the remaining key buffers built with `try_from`. |

</details>

<details>
<summary><b>Previously in v4.0.3 — One-surface dashboard, FlowAI models &amp; Marketplace fixes</b></summary>
<br>

| | Shipped in v4.0.3 (`v4.0.2...v4.0.3`) |
| :--- | :--- |
| 🎨 **One-surface dashboard** | Every tab sits directly on the page with plain rows, underlined tabs, colored status dots, one primary action per row with the rest in a **⋯** menu, localized readable values, sentence-case labels across all 6 locales, and CSP-safe table column sizing ([Design System](./docs/design-system.md)). |
| 📱 **Phone & workflow polish** | On phones, McBrowser puts files above navigation, Streaming shows live sessions first, and MediaFlow prioritizes pending approvals and stalls.<br>The McBrowser editor protects drafts on conflicts; File Share delete and Services stop confirmations name the target path or service.<br>Catalog confirmations cover **Repair**, uninstall, and purge (**Install** runs immediately; **Marketplace → Installed plugins → Stop** toggles directly). Settings saves device preferences immediately and adds **Save** and **Discard** for server edits. |
| 🤖 **FlowAI models & layout** | Adds Claude Fable 5.2, Gemini 3.8 Flash, and ChatGPT Instant to the model picker with shared Chat/Settings presets, groups desktop provider controls and history in a side column, puts the phone composer first once a provider is selected, and scopes member provider visibility. |
| 📦 **Marketplace & installers** | Sonarr, Radarr, Lidarr, and Prowlarr update checks follow configured branches via local APIs; the runner verifies versions in private app directories (FlareSolverr, Invidious, LibreSpeed, Requestrr, Vaultwarden); jobs wait briefly for transient maintenance locks; Piped stages its Cargo-built proxy from a single-link file; Duplicati verifies vendor `.deb` feeds when GitHub is unavailable; and Nextcloud/Organizr set `ProxyFCGIBackendType FPM` and unset `PATH_TRANSLATED`. |
| 🛡️ **Auth & CodeQL fixes** | Shows Google sign-in only when configured on the server and resolves six CodeQL code-scanning alerts across `af-db`, `af-librespeed`, `af-runner` (4,096-domain cap and HTTPS-only downloads), and `scripts/finalize_wasm_assets.py`. |

</details>

<details>
<summary><b>Previously in v4.0.2 — Security hardening, load-aware transcoding &amp; service topology map</b></summary>
<br>

| | Shipped in v4.0.2 (`v4.0.1...v4.0.2`) |
| :--- | :--- |
| 🛡️ **Security hardening** | Secrets are scrubbed from logs more thoroughly and wiped from memory. Root-run commands have timeouts and output limits, and root no longer follows a service's symlinks into its files. `JWT_SECRET` must be at least 32 bytes, and release configs and plugins must be owned by root ([checklist](./docs/releases/v4.0.2.md#before-you-upgrade)). |
| 🎞️ **Transcoding** | Workers filter advertised encoders with `vainfo` when installed (non-NVIDIA DRM nodes; NVENC and missing-`vainfo` nodes fall back to `ffmpeg -encoders`) and are picked by load and latency. New dispatch policies and a local job cap. Vulkan HDR tone-mapping is on by default. |
| 🗺️ **Topology map** | Overview → Service health shows gateways, services and their dependencies as a map you can search, zoom and pan. |
| 🌐 **Marketplace** | Removing an app removes its Apache sites, sites waiting on TLS switch to HTTPS once a certificate is issued, and stale "update available" notices are gone. |
| 🧱 **Shared media** | One sandbox file per app, and group-writable files for media, download, and `*Arr` apps so shared libraries and hardlinks work. |
| 🛠️ **Debian 13** | Resolved Debian 13 installer regressions for Autobrr, Gitea, Jellyseerr, KasmVNC, Kavita, Nextcloud, and Scrutiny. |

</details>

<details>
<summary><b>Previously in v4.0.1 — Unified Flat Design System, installer, ingress & peer hardening</b></summary>
<br>

| | Shipped in v4.0.1 (`v4.0.0...v4.0.1`) |
| :--- | :--- |
| 🎨 **Unified Flat Design System** | Retired translucent glassmorphism (`backdrop-filter`, chromatic rims, aurora gradients, grain noise, card hover lift) across all 16 tabs and standalone routes in favor of deterministic flat surfaces (`--af-*` 1:1 dark/light tokens, atomic control transitions, WCAG 2.1 AA contrast checks, 6 locales) enforced by a Rust CI drift gate ([Design System](./docs/design-system.md), updated to One-Surface in `v4.0.3`). |
| 🪟 **Opaque overlays & popup launches** | Keeps Command Palette, Notifications drawer, McBrowser previews, header popovers, and toasts solid and stationary on hover, restores WebKit/Safari `Escape` dismissal, and eliminates cross-realm `dyn_into` casts in Services/Marketplace app launch popups. |
| 🌐 **Ingress & post-install TLS sync** | Rewrites unmodified `ServerName _` placeholders in `default-ssl.conf` to the configured base domain so `aetherflow-ext-*.conf` vhosts cannot hijack the control plane, and automatically synchronizes app vhosts and TLS certificates after Marketplace package installs. |
| 🛠️ **Debian 13 fresh-install hardening** | Aligns `vsftpd` with Debian 13/Ubuntu `3.0.5` TLS directives and UFW setup, restores interactive/unattended `OUTTO` setup logging, validates RFC-1123 hostnames and safe IPv4 discovery, drops Debian `dstat`/`pcp` bloat, guards optional Apache modules, and adds 1,014 lines of installer regression tests. |
| 🎬 **Jellyfin & Peer Clustering fixes** | Retries transient Kestrel HTTP 503/socket handoff errors during Jellyfin seeding and restores missing conffiles (`--force-confmiss`); deprioritizes VPN, overlay, container, and hypervisor interfaces (`wg*`, `tailscale*`, `docker*`, `br-*`, `veth*`, `virbr*`, etc.) during Peer Clustering WireGuard endpoint detection. |
| 📸 **Refreshed docs & 1440p showcase** | Updates README, docs index, GitHub Pages site, reproducible capture scripts (`scripts/docs/`), 42 dark/light 1440p screenshots (21 views), 33 regenerated annotated operator guides, and release workflow `cancel-in-progress` concurrency. |

</details>

<details>
<summary><b>Previously in v4.0.0 — Pure-Rust Zero-Go cutover, Leptos WASM & Peer Clustering (371 commits since v3.2.7)</b></summary>
<br>

<img src="./docs/assets/v4-by-the-numbers.svg?v=4.0.1" alt="AetherFlow v4.0.0 by the numbers" width="100%">

| | Shipped in v4.0.0 (`v3.2.7...v4.0.0`) |
| :--- | :--- |
| 🦀 **All-Rust control plane** | Replaced the Go backend and Redis with a **12-crate** Rust workspace (`backend-rs`: `aetherflow-api`, privileged runner, `af` CLI, native Rust LibreSpeed, and `af-transcode`). **Zero Go, zero Redis, zero Node.js** in the control plane. |
| 🕸️ **WebAssembly dashboard** | Replaced the Next.js UI with a **4-crate Leptos/WASM** application (`frontend-rs`) with dedicated Web Workers and 16 dashboard tabs served as external `web/dist` assets. |
| ⬡ **Peer Clustering** | Pair independent Debian 13+ or Ubuntu 24.04+ AetherFlow servers over `afpeer0` WireGuard with 8 scoped grant areas and remote dashboard management, plus NFSv4.2 media folder sharing and Jellyfin 12.4 transcode offload on **Debian 13 (`trixie`)**. |
| 📂 **Native McBrowser** | Capability-scoped (`openat2`) per-user file manager with resumable 64 GiB TUS uploads, conflict-aware UTF-8 editing, 9 archive formats, previews, and password-protected public shares. |
| 🔐 **Supply-chain & sandboxing** | Sigstore/SLSA v1 provenance verification, zero-sudo `/run/aetherflow/runner.sock`, hardened `systemd` sandboxes, OIDC/PKCE + device flow, and DNS-pinned SSRF guards. |
| ♻️ **Atomic self-update** | Isolated transient `systemd` update units with WAL-safe snapshots, readiness checks, durable receipts, and automatic rollback on `stable` and `nightly`. |

</details>

> [!IMPORTANT]
> **Upgrading a v3.2.x node?** Database Migration 26 permanently removes legacy clustering (`CLUSTER_*` settings and `/api/v1/admin/cluster/*` routes). Create a WAL-safe backup first (`sudo af backup create`), then re-pair servers from the **Cluster** tab after the upgrade.
>
> **Upgrading within v4.x:** `v4.0.7` → `v4.1.0` introduces no breaking API or CLI changes. **Migration 32** (`transcode_jobs.source_app`) and the `package_update_channels` table are additive. Existing Apache configs keep their old proxy timeouts; on libapr 1.7.5/1.7.6, lower `3600` to `1800` by hand ([before you upgrade](./docs/releases/v4.1.0.md#before-you-upgrade)). Hosts upgrading directly from `v4.0.4` or earlier should also follow the [v4.0.7 checklist](./docs/releases/v4.0.7.md#before-you-upgrade) (Migration 31, runner restart, `transcode.env` migration). On `systemd` older than 257, hosts coming from `<= v4.0.3` need one extra API unit line for the FlowAI CLI sandbox ([v4.0.4 checklist](./docs/releases/v4.0.4.md#before-you-upgrade)). Hosts on `v4.0.0` or `v4.0.1` should also review the [v4.0.2 pre-upgrade checklist](./docs/releases/v4.0.2.md#before-you-upgrade). See [Upgrading & Rollbacks](./docs/upgrading.md).

---

## 🧭 Features

<table>
<tr>
<td width="50%" valign="top">

<img src="./docs/assets/feature-icons/rust-core.svg" width="28" align="left">&nbsp;**Rust control plane**<br>
`aetherflow-api` runs unprivileged as the `aetherflow` user under `ProtectSystem=strict`. Bundled SQLite in WAL mode, AES-256-GCM secret encryption (`enc:v1:`), JWT + TOTP + OIDC auth, and zero-fork `/proc` and NVML GPU telemetry.

</td>
<td width="50%" valign="top">

<img src="./docs/assets/feature-icons/marketplace.svg" width="28" align="left">&nbsp;**124-app native Marketplace**<br>
One-click bare-metal installs, in-place updates with certified version receipts, live install progress, automatic `<app>.<baseDomain>` ingress, and `*Arr` API-key discovery, all serialized behind a single package lock.

</td>
</tr>
<tr>
<td valign="top">

<img src="./docs/assets/feature-icons/cluster.svg" width="28" align="left">&nbsp;**Peer Clustering**<br>
Six-digit verified pairing over the `afpeer0` WireGuard tunnel, zero access by default with eight scoped grant areas, remote management, NFSv4.2 storage federation, and distributed Jellyfin transcoding.

</td>
<td valign="top">

<img src="./docs/assets/feature-icons/mcbrowser.svg" width="28" align="left">&nbsp;**McBrowser &amp; File Share**<br>
McBrowser gives each user a `0700` root confined with `openat2`, storage quotas, resumable TUS uploads up to 64 GiB, a 45-mode code editor with Markdown/MathML preview, 9 archive formats, and password-protected public links; the separate **File Share** tab manages admin-staged uploaded files, folders, and expiring share transfers under `/var/lib/aetherflow/uploads`.

</td>
</tr>
<tr>
<td valign="top">

<img src="./docs/assets/feature-icons/streaming.svg" width="28" align="left">&nbsp;**Streaming intelligence**<br>
Live Jellyfin, Plex, and Emby (staged adapter) sessions, canonical playback history with server-identity verification, Plex/Tautulli import, distribution charts, and CSV/JSON portability.

</td>
<td valign="top">

<img src="./docs/assets/feature-icons/flowai.svg" width="28" align="left">&nbsp;**Human-gated FlowAI**<br>
Diagnostics with Gemini, Claude, OpenAI, Ollama, or LM Studio, grounded in live telemetry. Every proposed service action waits in the **Approval Inbox** until an administrator approves it.

</td>
</tr>
<tr>
<td valign="top">

<img src="./docs/assets/feature-icons/network-vpn.svg" width="28" align="left">&nbsp;**Networking & ingress**<br>
WireGuard peers with one-time QR handoff, Tailscale routes and exit nodes, Apache2 auto-subdomain ingress, Let's Encrypt SAN sync (`af-certbot-sync`), and `.aether.local` split-horizon DNS.

</td>
<td valign="top">

<img src="./docs/assets/feature-icons/security.svg" width="28" align="left">&nbsp;**Defense in depth**<br>
Privileged API operations go only through the allowlisted `/run/aetherflow/runner.sock` IPC. Route-scoped CSP, CSRF, DNS-rebinding-pinned outbound requests, an admin audit log, and Sigstore-verified releases.

</td>
</tr>
<tr>
<td valign="top">

<img src="./docs/assets/feature-icons/cli.svg" width="28" align="left">&nbsp;**`af` admin CLI**<br>
Packages, services, quotas, sandbox drop-ins, releases, verified backups and staged restores, host maintenance, DNS sync, `af cluster diagnose`, and the resumable `af provision` foundation.

</td>
<td valign="top">

<img src="./docs/assets/feature-icons/plugins.svg" width="28" align="left">&nbsp;**Plugins SDK**<br>
Manifest-discovered plugins run in isolated `DynamicUser=yes` transient units with scoped JWTs and proxied ports (`21000–21999`). Start from the [Rust plugin template](./plugins/sdk-template-rust/README.md).

</td>
</tr>
</table>

### Platform tour

| **Marketplace** | **Cluster** |
| :---: | :---: |
| <picture><source media="(prefers-color-scheme: light)" srcset="./docs/assets/screenshots/light/marketplace.png?v=4.0.7"><img src="./docs/assets/screenshots/dark/marketplace.png?v=4.0.7" alt="AetherMarketplace catalog of 82 native applications"></picture> | <picture><source media="(prefers-color-scheme: light)" srcset="./docs/assets/screenshots/light/cluster.png?v=4.0.7"><img src="./docs/assets/screenshots/dark/cluster.png?v=4.0.7" alt="Cluster tab showing paired peers, link health, and grants"></picture> |
| 124 native apps in 7 UI categories (9 internal catalog tags) with live install progress and certified updates. | Paired servers, link health, protocol compatibility, RTT, grants, and transcode workers. |
| **Streaming** | **McBrowser** |
| <picture><source media="(prefers-color-scheme: light)" srcset="./docs/assets/screenshots/light/streaming.png?v=4.0.7"><img src="./docs/assets/screenshots/dark/streaming.png?v=4.0.7" alt="Streaming analytics with live sessions and playback history"></picture> | <picture><source media="(prefers-color-scheme: light)" srcset="./docs/assets/screenshots/light/mcbrowser.png?v=4.0.7"><img src="./docs/assets/screenshots/dark/mcbrowser.png?v=4.0.7" alt="McBrowser scoped file manager"></picture> |
| Live sessions, playback history, filters, and distribution charts. | Scoped per-user files, previews, uploads, editing, and shares. |
| **FlowAI** | **Network** |
| <picture><source media="(prefers-color-scheme: light)" srcset="./docs/assets/screenshots/light/flowai.png?v=4.0.7"><img src="./docs/assets/screenshots/dark/flowai.png?v=4.0.7" alt="FlowAI assistant grounded in live telemetry"></picture> | <picture><source media="(prefers-color-scheme: light)" srcset="./docs/assets/screenshots/light/network.png?v=4.0.7"><img src="./docs/assets/screenshots/dark/network.png?v=4.0.7" alt="Network tab with WireGuard, Tailscale, and ingress"></picture> |
| Multi-provider diagnostics with the human-approval gate. | WireGuard, Tailscale, Outline VPN keys, external access, and diagnostics. |

<details>
<summary><b>All 21 1440p views: Approval Inbox, Services, File Share, MediaFlow, Users, Audit Trail, Settings, Security, Notifications, Quotas, Sign-In, Command Palette, Code Editor &amp; Transcoding</b></summary>
<br>

| **Approval Inbox** | **Services** |
| :---: | :---: |
| <picture><source media="(prefers-color-scheme: light)" srcset="./docs/assets/screenshots/light/inbox.png?v=4.0.7"><img src="./docs/assets/screenshots/dark/inbox.png?v=4.0.7" alt="Approval Inbox tab"></picture> | <picture><source media="(prefers-color-scheme: light)" srcset="./docs/assets/screenshots/light/services.png?v=4.0.7"><img src="./docs/assets/screenshots/dark/services.png?v=4.0.7" alt="Services tab"></picture> |
| Pending FlowAI and self-heal actions awaiting an administrator decision. | `systemd` status, logs, restart receipts, and update checks. |
| **File Share** | **MediaFlow** |
| <picture><source media="(prefers-color-scheme: light)" srcset="./docs/assets/screenshots/light/fileshare.png?v=4.0.7"><img src="./docs/assets/screenshots/dark/fileshare.png?v=4.0.7" alt="File Share tab"></picture> | <picture><source media="(prefers-color-scheme: light)" srcset="./docs/assets/screenshots/light/mediaflow.png?v=4.0.7"><img src="./docs/assets/screenshots/dark/mediaflow.png?v=4.0.7" alt="MediaFlow tab"></picture> |
| Managed share links, uploads, expiry, and download tracking. | Automated media scan and approval queue. |
| **Users** | **Audit Trail** |
| <picture><source media="(prefers-color-scheme: light)" srcset="./docs/assets/screenshots/light/users.png?v=4.0.7"><img src="./docs/assets/screenshots/dark/users.png?v=4.0.7" alt="Users tab"></picture> | <picture><source media="(prefers-color-scheme: light)" srcset="./docs/assets/screenshots/light/audit.png?v=4.0.7"><img src="./docs/assets/screenshots/dark/audit.png?v=4.0.7" alt="Audit Trail tab"></picture> |
| Accounts, roles, quotas, and streaming user links. | Immutable operator, FlowAI, cluster, and auth events with export. |
| **Settings** | **Security & 2FA** |
| <picture><source media="(prefers-color-scheme: light)" srcset="./docs/assets/screenshots/light/settings.png?v=4.0.7"><img src="./docs/assets/screenshots/dark/settings.png?v=4.0.7" alt="Settings tab"></picture> | <picture><source media="(prefers-color-scheme: light)" srcset="./docs/assets/screenshots/light/security.png?v=4.0.7"><img src="./docs/assets/screenshots/dark/security.png?v=4.0.7" alt="Security & 2FA tab"></picture> |
| Localization, base domain, interface preferences, SSO, and AI configuration. | TOTP, password, storage quota, and session-family revocation. |
| **Notifications** | **Quotas** |
| <picture><source media="(prefers-color-scheme: light)" srcset="./docs/assets/screenshots/light/notifications.png?v=4.0.7"><img src="./docs/assets/screenshots/dark/notifications.png?v=4.0.7" alt="Notifications tab"></picture> | <picture><source media="(prefers-color-scheme: light)" srcset="./docs/assets/screenshots/light/quotas.png?v=4.0.7"><img src="./docs/assets/screenshots/dark/quotas.png?v=4.0.7" alt="Quotas tab"></picture> |
| Inbox, rules, and delivery channels. | Per-user storage quotas backed by Linux `setquota`. |
| **Sign-In** | **Command Palette (`Ctrl+K`)** |
| <picture><source media="(prefers-color-scheme: light)" srcset="./docs/assets/screenshots/light/login.png?v=4.0.7"><img src="./docs/assets/screenshots/dark/login.png?v=4.0.7" alt="Flat Sign-In route"></picture> | <picture><source media="(prefers-color-scheme: light)" srcset="./docs/assets/screenshots/light/command-palette.png?v=4.0.7"><img src="./docs/assets/screenshots/dark/command-palette.png?v=4.0.7" alt="Floating Command Palette modal"></picture> |
| Flat authentication shell with unboxed brand mark and crisp contrast. | Floating modal keyboard command launcher steady on hover. |
| **McBrowser Code Editor** | **Distributed Transcoding** |
| <picture><source media="(prefers-color-scheme: light)" srcset="./docs/assets/screenshots/light/mcbrowser-editor.png?v=4.0.7"><img src="./docs/assets/screenshots/dark/mcbrowser-editor.png?v=4.0.7" alt="McBrowser native Rust syntax-highlighted editor"></picture> | <picture><source media="(prefers-color-scheme: light)" srcset="./docs/assets/screenshots/light/cluster-transcode.png?v=4.0.7"><img src="./docs/assets/screenshots/dark/cluster-transcode.png?v=4.0.7" alt="Cluster distributed Jellyfin transcoding workers and recent jobs"></picture> |
| Native Rust/Leptos 45-mode syntax-highlighted editor with cross-polarity contrast. | Paired Jellyfin 12.4 GPU transcode workers, hardware encoders, and job history. |

</details>

---

## ⬡ Peer Clustering

Peer clustering links **independent** AetherFlow servers. There is no master node: each server stays independent and grants its peers exactly the access it chooses.

<img src="./docs/assets/peer-clustering.svg?v=4.0.3" alt="Peer clustering topology: servers paired over the afpeer0 WireGuard mesh with grants, NFS storage federation, and Jellyfin transcode offload" width="100%">

- **Verified pairing.** A single-use pairing string plus matching six-digit codes on both dashboards establishes a dedicated `afpeer0` WireGuard tunnel. Pairing requests are DNS-pinned and SSRF-guarded.
- **Zero access by default.** Grant `None`, `Read-only`, or `Read and write` per area (`services`, `marketplace`, `settings`, `files`, `users`, `network`, `updates`, `transcoding`). Revoking a grant cancels active peer streams within a second.
- **Remote management.** Switch the whole dashboard to a linked peer and operate it within the granted scopes.
- **Storage federation.** Share media folders between peers over NFSv4.2, restricted to the tunnel, with health gating and media-app safeguards.
- **Distributed transcoding.** The `af-transcode` shim sends Jellyfin `ffmpeg` jobs to `af-transcode-worker.service` on a paired GPU host.
- **Diagnostics.** `sudo af cluster diagnose <link>` (where `<link>` is a link ID, exact display name, or case-insensitive display name shown in **Cluster**) inspects handshake, grants, exports, mounts, the transcode worker, and the audit trail.

Requirements: Debian 13+ or Ubuntu 24.04+ for pairing and remote dashboard switching (NFSv4.2 media sharing and distributed Jellyfin 12.4 transcoding require **Debian 13 `trixie`**), direct reachability between WireGuard endpoints, and Jellyfin 12.4 for transcode offload. Peer clustering does not provide HA or failover. → **[Peer clustering guide](./docs/peer-clustering.md)** · **[Design spec](./docs/designs/peer-clustering.md)**

---

## 🏗️ Architecture

<img src="./docs/assets/architecture.svg?v=4.0.3" alt="AetherFlow architecture: Leptos WASM SPA, Apache2 ingress, unprivileged aetherflow-api, runner socket, privileged aetherflow-runner, systemd and native apps, peer mesh" width="100%">

The unprivileged API never touches root directly. Every privileged action, including package installs, `systemctl` transitions, WireGuard and Tailscale changes, quotas, plugin units, and self-updates, goes through a strict allowlist on `/run/aetherflow/runner.sock` and is executed by `aetherflow-runner.service`.

<details>
<summary><b>12-crate Rust control plane (<code>backend-rs</code>)</b></summary>
<br>

| Crate | Role |
| :--- | :--- |
| **`af-api`** | Axum HTTP/WebSocket control plane: auth (JWT/TOTP/OIDC/CSRF), WASM asset serving, McBrowser routes, plugins, subdomain proxy, FlowAI, streaming history, and peer clustering endpoints. |
| **`af-runner`** | Root Unix-socket daemon (`aetherflow-api runner`) with allowlisted `systemctl`, locked Bash installers plus 9 opt-in declarative Rust recipes, WireGuard/Tailscale and `afpeer0` peer-storage (NFS) helpers, `DynamicUser` plugin units, and the self-update launcher. |
| **`af-services`** | Marketplace catalog and update watcher, config mutators, the `af-heal` watchdog, and the MediaFlow queue worker. |
| **`af-db`** | Bundled SQLite WAL with a single writer and pooled readers, migrations, session and JWT revocation, and AES-256-GCM secret encryption. |
| **`af-files`** | Capability-scoped `openat2` filesystem confinement for McBrowser. |
| **`af-release`** | Atomic release engine (deploy, rollback, cleanup) with SHA-256 + Sigstore/SLSA verification and crash recovery. |
| **`af-host`** | Versioned backup manifests, WAL-consistent snapshots, staged restore, and host maintenance (`tune`, `sentinel`, `clean-logs`, `showspace`). |
| **`af-cli`** | The `af` administrative CLI and the `af provision` foundation. |
| **`af-hardware`** | Zero-fork `sysinfo` / `/proc` telemetry and dynamic NVML FFI for NVIDIA GPUs. |
| **`af-librespeed`** | Native Rust `speedtest-backend` (replaces upstream Go `speedtest-go`). |
| **`af-transcode`** | Jellyfin `ffmpeg` shim and remote transcode worker for peer clustering. |
| **`af-models`** | Shared `serde` wire contracts, catalog schemas, and runner IPC payloads. |

</details>

<details>
<summary><b>4-crate Leptos WebAssembly dashboard (<code>frontend-rs</code>)</b></summary>
<br>

| Crate | Role |
| :--- | :--- |
| **`af-web-core`** | API and WebSocket client policies, locale catalogs, draft persistence, shared algorithms. |
| **`af-web-worker`** | Dedicated Web Worker modules for search, sorting, hashing, and chunked uploads. |
| **`af-web-ui`** | Accessible Leptos controls, tables, code editor, charts, and topology views implementing the [Design System](./docs/design-system.md). |
| **`af-web-app`** | Application shell, auth and public routes, and the 16 dashboard tabs: Overview, Approval Inbox, Services, Marketplace, McBrowser, File Share, Streaming, MediaFlow, FlowAI, Network, Cluster, Users, Audit Trail, Settings, Notifications, and Quotas. |

</details>

---

## 📦 124-App Native Catalog

Every app installs natively, with no Docker, and is supervised by `systemd`. Marketplace groups them into 7 UI categories (mapped from 9 internal catalog tags); the full lifecycle contract is in [AetherMarketplace](./docs/marketplace.md).

| Domain | Applications |
| :--- | :--- |
| **Media & IPTV (30)** | Plex, Jellyfin, Emby, Silo Server, Dispatcharr, Threadfin, Navidrome, Mopidy, Jellyseerr (Seerr), McHub, Overseerr, Requestrr, Audiobookshelf, Kavita, Komga, Stash, Calibre-Web, FileBot, Unmanic, Autoscan, Tautulli, Ombi, FlareSolverr, Jackett, Listenarr, MeTube, MediaMTX, Owncast, Piped *(exp.)*, Invidious *(exp.)* |
| **Arr Stack (12)** | Sonarr, Radarr, Lidarr, Readarr *(retired upstream)*, Prowlarr, Bazarr, Kapowarr, Mylar3, Recyclarr, Maintainerr, Unpackerr, Houndarr |
| **Download clients (13)** | qBittorrent, Qui, Autobrr, Flood, SeedCross, pyLoad, rTorrent, ruTorrent, SABnzbd, NZBGet, Deluge, Transmission, bitmagnet |
| **Cloud & storage (13)** | Nextcloud, Syncthing, File Browser, Duplicati, Rclone, MergerFS, Cloudplow, Paperless-ngx, PhotoPrism, copyparty, Gokapi, Collabora Online (CODE), Radicale |
| **Network & VPN (12)** | WireGuard, Tailscale, Outline VPN, Pi-hole, AdGuard Home, LibreSpeed, The Lounge, ZNC, Quassel, Mumble, Tuwunel, UpSnap |
| **Monitoring & security (9)** | Grafana, Prometheus, Netdata, Uptime Kuma, Scrutiny, GoAccess, changedetection.io, Vaultwarden, Fail2ban |
| **Productivity & desktop (35)** | Palate, n8n, Home Assistant, Node-RED, Dagu, OliveTin, Ollama, Open WebUI, Gitea, Gitea Pages, GitLab, Opengist, code-server, Organizr, Notifiarr, Glance, ntfy, Memos, Miniflux, Vikunja, Readeck, Trilium Notes, BookStack, Kiwix, Stirling-PDF, HomeBox, Actual Budget, PufferPanel, Sshwifty, McVNC, KasmVNC, TailRemote, XRDP, noVNC, X2Go |

---

## 🚀 Quick Install

On a clean **Debian 13+** or **Ubuntu 24.04+** server with root/`sudo` access, `python3` and `openssl` runtime dependencies, ports `80/tcp` and `443/tcp` open (plus `51821/udp` for Peer Clustering), and DNS records for `<domain>` and `*.<domain>` (see all prerequisites and walkthrough steps in the [Quickstart Guide](./docs/quickstart.md)):

```bash
sudo apt-get update && sudo apt-get -y upgrade
sudo apt-get -y install git curl
sudo git clone https://github.com/McEveritts/AetherFlow.git /opt/AetherFlow
cd /opt/AetherFlow/setup
sudo bash AetherFlow-Setup
```

Setup prints the onboarding URL (also recorded in `/root/information.info`) and writes the bootstrap token to `/var/lib/aetherflow/.setup-bootstrap-token`. Open the URL to create the first administrator, then install apps from **Marketplace**.

<details>
<summary><b>Unattended provisioning &amp; repair</b></summary>
<br>

```bash
# Unattended bootstrap: --username creates the Linux owner account. The onboarding URL and
# bootstrap token path are recorded in /root/information.info. The first web admin is created
# via web onboarding unless AETHERFLOW_WEB_ADMIN_PASSWORD is set.
sudo bash /opt/AetherFlow/setup/AetherFlow-Setup \
  --unattended \
  --username admin \
  --domain node.example.com

# Repair specific step(s) on a live host while preserving configuration and database
# (AETHERFLOW_REBOOT=no prevents _finished from running systemctl reboot; --list-steps lists step IDs)
sudo env AETHERFLOW_REBOOT=no bash /opt/AetherFlow/setup/AetherFlow-Setup --unattended --repair build_modern boot
```

Use `setup/AetherFlow-Setup` for first-time host provisioning (APT, Apache2, TLS, initial admin). On existing hosts, pass `AETHERFLOW_REBOOT=no` and `--unattended`: `--repair` still runs Setup's finalization routine (`_finished`), overwriting `/root/information.info`, restarting `ssh`/`apache2`/`fail2ban`/`cron`/`php*-fpm`, and triggering `systemctl reboot` if `reboot_after_install=yes` was stored in `/install/.aetherflow.conf`. Bare `af provision` prints usage; `af provision run` runs 6 of 14 Rust steps (omitting `build_modern`; see [`af provision`](./docs/rust-admin-cli.md#9-resumable-bare-metal-provisioning-foundation-af-provision)).

Explicit `af provision run build_modern` tightens an existing `/etc/aetherflow/aetherflow.env` to mode `0600` without modifying its keys (only generating a fresh file with `BIND_ADDR=0.0.0.0` by default and `COOKIE_SECURE=false` when `aetherflow.env` itself does not exist). Default `af provision run` leaves `/var/lib/aetherflow` at `0750` until `af provision run perms` or `aetherflow-api.service` runs.

</details>

**Already running AetherFlow?** Switch channels and update in place from **Settings → Updates**, or follow [Upgrading & Rollbacks](./docs/upgrading.md) and [Self-Update Lifecycle](./docs/self-update.md). The updater swaps the API binaries and the matching `web/dist` dashboard together and rolls back automatically if readiness checks fail.

---

## 📚 Documentation

The full index lives in **[docs/README.md](./docs/README.md)**. Start here:

| Getting started | Operating | Subsystems |
| :--- | :--- | :--- |
| [About AetherFlow](./docs/about.md) | [Operations Runbook](./docs/RUNBOOK.md) | [Peer Clustering](./docs/peer-clustering.md) |
| [Quickstart](./docs/quickstart.md) | [Configuration](./docs/configuration.md) | [AetherMarketplace](./docs/marketplace.md) |
| [Architecture](./docs/architecture.md) · [Design System](./docs/design-system.md) | [Upgrading & Rollbacks](./docs/upgrading.md) | [McBrowser](./docs/mcbrowser.md) |
| [Deployment Checklist](./docs/deployment_checklist.md) | [Self-Update](./docs/self-update.md) | [Streaming History](./docs/streaming-history-contract.md) |
| [Troubleshooting & FAQ](./docs/troubleshooting.md) | [`af` CLI](./docs/rust-admin-cli.md) | [FlowAI](./docs/flowai.md) |
| [Security & Hardening](./docs/security.md) | [Threat Model](./docs/threat_model.md) | [WireGuard & Tailscale](./docs/network-vpn.md) |
| [REST & WebSocket API](./docs/API.md) | [Testing & Verification](./docs/testing.md) | [Plugins SDK](./plugins/README.md) |

---

## 🛠️ Development

Prerequisites: Rust toolchain (including `wasm32-unknown-unknown`, `trunk`, and `wasm-opt` for the WASM dashboard), Python 3, `openssl`, and Node.js/`npm` for Playwright E2E — see [Testing & Verification](./docs/testing.md) for exact versions and CI environment variables. Run from the repository root:

```bash
# Rust control plane: unit and contract tests across all 12 crates
JWT_SECRET="$(openssl rand -hex 32)" \
AES_MASTER_KEY="$(openssl rand -base64 32)" \
ALLOWED_HOSTS="localhost,127.0.0.1" \
AETHERFLOW_DISABLE_BACKGROUND_WORKERS=1 \
cargo test --manifest-path backend-rs/Cargo.toml --workspace --locked -- --test-threads=1

# WASM dashboard and workers
cargo test --manifest-path frontend-rs/Cargo.toml --workspace --locked
bash scripts/install_wasm_build_tools.sh --ensure
bash scripts/build_wasm_frontend.sh --stage

# Release manager, marketplace, and build-tool regression suites
AETHERFLOW_SKIP_ENV_FILES=1 python3 tests/run_parallel_tests.py

# Shell hygiene across installer, setup, and lifecycle scripts
python3 tests/check_shell_hygiene.py

# Package the API, CLI, speedtest-backend, af-transcode, web/dist, and SHA256SUMS
bash scripts/build_gold.sh
```

Browser suites (Playwright against the real WASM bundle) are covered in [e2e/tests/e2e/README.md](./e2e/tests/e2e/README.md), and full workspace/VM test procedures live in [Testing & Verification](./docs/testing.md). To regenerate the README screenshots, see [scripts/docs/README.md](./scripts/docs/README.md).

### Release channels

| Channel | Branch | Cadence |
| :--- | :--- | :--- |
| **`stable`** | `master` | Promoted releases (`vX.Y.Z`), currently **v4.1.0** |
| **`nightly`** | `nightly` | Continuous prereleases (`v4.1.0-nightly.<run>.<attempt>`) with patch notes in [CHANGELOG.md](./CHANGELOG.md) |

Every release artifact ships with `SHA256SUMS` and Sigstore bundles, and the updater verifies both before it switches binaries.

> [!NOTE]
> In `v4.1.0`, **Check for updates** on `nightly` strips `-nightly.<run>.<attempt>` during version comparisons, so any different release tag sharing `v4.1.0` (including older nightlies) can appear available — confirm `<run>.<attempt>` is newer before applying an update.

---

## 📜 License & Security

- **License:** [GNU General Public License v3.0](./LICENSE.md)
- **Derived from QuickBox (GPLv3):** AetherFlow began as a fork of [QuickBox](https://github.com/QuickBox/QuickBox), and some of its setup and system scripts still contain QuickBox code. See [NOTICE](./NOTICE).
- **Security policy:** see [SECURITY.md](./SECURITY.md) for supported release tracks and private vulnerability disclosure.
- **History:** [CHANGELOG.md](./CHANGELOG.md) · [Releases](https://github.com/McEveritts/AetherFlow/releases)

<div align="center">
<sub>Built with 🦀 Rust and 🕸️ WebAssembly for people who own their hardware.</sub>
</div>
