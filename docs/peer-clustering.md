# Peer clustering

Use **Cluster** (`/?tab=cluster`) to link AetherFlow servers over an AetherFlow-managed WireGuard tunnel (`afpeer0`), grant scoped remote access, manage a peer from your local dashboard, share media folders over NFSv4.2, offload Jellyfin and Silo `ffmpeg` transcoding to paired workers, and diagnose links with `af cluster diagnose`.

At the top of **Cluster**, the **Cluster summary** strip reports at-a-glance health across six clickable navigation-shortcut tiles (**Peers**, **Round-trip**, **Pairing**, **Shared storage**, **Transcoding**, and **Active jobs**), followed by two sub-tabs: **Peers** (default; shows pairing callouts and linked peer cards) and **Transcoding** (hosts per-app Jellyfin and Silo transcoding cards, dispatch policy, worker cards, `jellyfin-ffmpeg` alignment, and recent jobs with `source_app` attribution). Clicking any of the first four tiles opens **Peers**; clicking **Transcoding** or **Active jobs** opens **Transcoding**, with `aria-current="true"` marking the primary tile (**Peers** or **Transcoding**) for the currently open sub-tab. To deep-link directly to a sub-tab, **Cluster** supports a Cluster-only one-shot `?subtab=` query parameter (for example `/?tab=cluster&subtab=tab:transcode`): it is read once on mount to select the initial sub-tab and immediately stripped from the URL so subsequent tab switches or returning to **Cluster** never re-apply it.

![AetherFlow Peer Clustering Topology](./assets/peer-clustering.svg)

> **Document role:** Operator guide for configuring and operating peer clustering. Architecture diagrams, [non-goals](designs/peer-clustering.md#non-goals), [alternatives considered](designs/peer-clustering.md#alternatives-considered), SQL migrations, and wire/IPC schemas live in the [peer clustering design specification](designs/peer-clustering.md).

> [!WARNING]
> **Upgrade notice (Migration 26):** Upgrading to this peer clustering release runs Migration 26, which permanently removes legacy single-master clustering (`CLUSTER_MODE`, `CLUSTER_PSK`, `cluster_nodes`, `cluster_enrollment_tokens`, and `cluster_commands`).
>
> Before upgrading, create a WAL-safe backup via **Settings → Backups & restore** or `sudo af backup create` (never copy a live WAL-mode `.sqlite` file while `aetherflow-api.service` is running). Rolling back requires a stopped-service `sudo af backup restore` ([migrating](#migrating-from-legacy-masterworker-clustering), [database/backup inspection](configuration.md#database--backup-inspection), [backup/restore](RUNBOOK.md#backup--staged-restore-af-host)), then re-pair servers through **Cluster**.

## Prerequisites

- **Scope, packages, and rollout validation:** Basic peer pairing and delegated remote management work across Debian 12/13 and Ubuntu 22.04/24.04; **Debian 13 (`trixie`)** is required on both servers for NFSv4.2 media sharing and distributed transcoding (`nfs-utils` `/etc/nfs.conf.d/` support), with direct reachability between their chosen WireGuard endpoints (no NAT traversal or relays). Peer clustering does not provide high availability or service failover (see [non-goals](designs/peer-clustering.md#non-goals)), and distributed transcoding supports **Jellyfin** and **Silo** (not Plex or Emby).
  - **Automatic package installation:** First-time pairing automatically installs `wireguard-tools` via `apt-get` (`aetherflow-runner` serialized under AetherFlow's Marketplace package lock), and first-time NFS export, mount, or transcode sync automatically installs `nfs-kernel-server` and `nfs-common`. Pre-install those packages only on air-gapped or apt-restricted hosts.
  - **Staging validation:** Validate live two-server pairing, NFS mounts and reboots, Jellyfin scan retention, and hardware transcoding on a staging pair before production cutover.
- **Administrator access, HTTPS origin, SSRF guard, and clocks:** Sign in as an administrator on both servers and synchronize both clocks within **5 minutes** (`300 s`, the `CLOCK_SKEW` limit). Initial pairing sends a server-to-server HTTPS request from the initiating server to the receiving server's public HTTPS origin using strict OS-trusted TLS with redirects and proxy env overrides disabled:
  - **SSRF and private-network guard:** Pairing validates both literal IP hosts and DNS-resolved pinned IPs, blocking loopback, link-local/cloud metadata, unspecified, multicast, broadcast/reserved, and the `afpeer0` tunnel CIDR unconditionally. RFC 1918 private, CGNAT (`100.64.0.0/10`), and IPv6 unique-local (`fc00::/7`) HTTPS origins are also blocked by default; set `AF_PEER_ALLOW_PRIVATE_PAIRING_URLS=true` in `/etc/aetherflow/aetherflow.env` and restart `aetherflow-api.service` on the initiating server when pairing over a private LAN/VLAN HTTPS origin.
  - **Explicit override:** Enter a bare `https://host[:port]` origin in the **Public HTTPS origin (optional)** field of Step 1's pairing dialog whenever `PUBLIC_URL` is unset and proxy/`Host` headers do not resolve to your public HTTPS origin.
  - **`PUBLIC_URL`:** When the dialog field is left blank, AetherFlow checks `PUBLIC_URL` in `/etc/aetherflow/aetherflow.env` first; an invalid or non-HTTPS `PUBLIC_URL` fails with `INVALID_REQUEST`.
  - **Reverse proxy and `Host` fallback:** If `PUBLIC_URL` is unset, AetherFlow checks `X-Forwarded-Host`/`X-Forwarded-Proto` from trusted proxies (`TRUSTED_PROXIES`, or loopback unless `TRUST_PROXY_HEADERS=false`/`0`; trusted `X-Forwarded-Proto: http` fails with `INVALID_REQUEST`). Otherwise `Host` checks loopback (`127.0.0.0/8`/`::1`), `localhost`, local-network-restricted registered `*.aether.local` (`aether.local`, `aetherflow.aether.local`, `<app>.aether.local`), `baseDomain`, enabled app domains, or `ALLOWED_HOSTS`/`PUBLIC_URL`/`OIDC_ISSUER`/`ALLOWED_CORS_ORIGIN`; `get_base_url_for_peer` falls back to `localhost:8080` when absent ([hardening](configuration.md#cookie-host-proxy-webhook--csrf-hardening)).
- **Privileged runner:** `aetherflow-runner.service` is AetherFlow's root-privileged helper daemon managing WireGuard, NFS, and systemd units on behalf of unprivileged `aetherflow-api.service` (see [system architecture](architecture.md)). Verify it is active and `/health/ready` on the local API reports `"runner": "ok"`:

  ```bash
  sudo systemctl is-active aetherflow-runner.service && curl -fsS http://127.0.0.1:8080/health/ready
  ```

  Packaged `aetherflow-api.service` sets `PRIVILEGED_RUNNER_ENABLED=true` by default; ensure `/etc/aetherflow/aetherflow.env` does not override it to `false`. Peer networking remains dormant until first pairing, when the runner provisions `afpeer0` on demand while the **Network** tab (`/?tab=network`; see [Network: WireGuard & Tailscale](./network-vpn.md)) continues managing `wg0` independently.
- **Tunnel identity settings (optional overrides; set before first pairing):** Defaults are compiled into `aetherflow-runner` and `aetherflow-api` (not pre-populated in `/etc/aetherflow/aetherflow.env`; see [peer clustering configuration](configuration.md#peer-clustering-and-api-logs)). To override the tunnel subnet or ports, add the variables below to `/etc/aetherflow/aetherflow.env` and restart **both** services (`sudo systemctl restart aetherflow-runner.service aetherflow-api.service`) **before** first pairing, because `aetherflow-runner.service` reads `AF_PEER_TUNNEL_CIDR` and `AF_PEER_WG_PORT` while `aetherflow-api.service` reads `AF_PEER_TUNNEL_CIDR` and `AF_PEER_LISTEN_PORT`:
  - `AF_PEER_TUNNEL_CIDR` (default `10.231.0.0/16`): tunnel subnet avoiding existing host and VPN routes. **Must match across paired servers.** Each host automatically picks an unused IP inside this subnet during first pairing.
  - `AF_PEER_LISTEN_PORT` (default `9443`): peer API TCP port on the local tunnel IP. **Must match across paired servers.** Invalid or zero values log a warning (`tracing::warn!`) and fall back to `9443`. Unlike CIDR and WireGuard port, `AF_PEER_LISTEN_PORT` is not locked in `peer_identity`; changing it later requires updating `/etc/aetherflow/aetherflow.env` and restarting `aetherflow-api.service` on paired hosts.
  - `AF_PEER_WG_PORT` (default `51821`): local WireGuard UDP port on `afpeer0`. May differ per server (update firewall rules to match each host's port).
  - **Validation:** Invalid syntax in `AF_PEER_TUNNEL_CIDR` or `AF_PEER_WG_PORT` fails with `INVALID_REQUEST` both before and after first pairing.
  - **Post-initialization lock-in:** Once first pairing writes `/etc/wireguard/afpeer0.conf` and `peer_identity`, changing `AF_PEER_WG_PORT` in `aetherflow.env` is ignored (`KEY_MISMATCH` if overridden in the modal), and moving `AF_PEER_TUNNEL_CIDR` outside existing tunnel IPs fails storage/mount sync (`INVALID_REQUEST`). Reset identity via [Resetting `afpeer0` identity](#common-recovery-runbooks).
- **Runtime API tuning settings (optional; restart `aetherflow-api.service` only):** Invalid or non-positive values for the numeric settings below log a warning (`tracing::warn!`) and fall back to their defaults:
  - `AF_PEER_RTT_WARN_MS` (default `25`): RTT threshold (ms) for NFS latency warnings in **Cluster**.
  - `AF_PEER_MAX_CONN` (default `64`) and `AF_PEER_MAX_WS` (default `16`): configurable per-link concurrent HTTP and WebSocket caps.
  - `AF_PEER_ALLOW_PRIVATE_PAIRING_URLS` (default `false`): set to `true` on the initiating server to allow RFC 1918, CGNAT, or IPv6 ULA HTTPS origins during initial pairing (loopback, link-local/metadata, and `afpeer0` CIDR remain blocked unconditionally).
  - `AF_SERVER_NAME` (optional): overrides the local server display name used in peer errors, pairing requests, and revoke notices (falls back to `HOSTNAME`, `/etc/hostname`, then `"aetherflow"`).
- **Transcode overrides (optional; dedicated `/etc/aetherflow-transcode/transcode.env`):** Enabling transcoding idempotently provisions a dedicated secret-free **`/etc/aetherflow-transcode/transcode.env`** (`0755` parent dir, `0640 root:af-transcode`, keeping `/etc/aetherflow` at `0750 root:aetherflow`; self-updates automatically migrate legacy `/etc/aetherflow/transcode.env` and `root:jellyfin` ownership) loaded by `af-transcode-worker`, enabled client apps (`jellyfin.service`, `af-silo.service`), `aetherflow-api`, and `aetherflow-runner` (never place secrets in it — `af-transcode` refuses `aetherflow.env`). See [transcoding env reference](configuration.md#distributed-transcoding-environment-file-etcaetherflow-transcodetranscodeenv) and [design spec](designs/peer-clustering.md#rust-native-transcode-dispatcher):
  - `AF_TRANSCODE_REAL_FFMPEG` (default `/usr/lib/jellyfin-ffmpeg/ffmpeg`): set in `/etc/aetherflow-transcode/transcode.env` and restart all affected units (`aetherflow-api`, `aetherflow-runner`, `jellyfin`, `af-silo`, `af-transcode-worker`).
  - `AF_TRANSCODE_WORKER_MAX_JOBS` (default `8`, clamped `1..=64`): set in `/etc/aetherflow-transcode/transcode.env` on a worker and restart `af-transcode-worker.service` and `aetherflow-api.service`. The worker advertises its effective `worker_max_jobs` over tunnel `GET /health` so controllers auto-clamp scheduling.
  - `AF_TRANSCODE_DISPATCH_POLICY` (`remote_first` | `local_first` | `balanced`, default `remote_first`), `AF_TRANSCODE_LOCAL_MAX_JOBS` (local GPU job cap, `1..=64`, default `2`), and `AF_TRANSCODE_LOCAL_MAX_CPU_JOBS` (local CPU job cap, `1..=64`, defaults to the GPU cap): seed controller defaults from `/etc/aetherflow-transcode/transcode.env` on startup until explicit SQLite settings saved on **Cluster → Transcoding** override them (and take precedence on restarts once saved).
  - `AF_TRANSCODE_ADAPT_BACKEND` (`off` | `gpu` | `prefer_qsv` | `all`, default `off`), `AF_TRANSCODE_FFMPEG_THREADS` (`1..=128`, unset/`0` disables cap), `AF_TRANSCODE_VULKAN_COMPUTE` (default `true`), `AF_TRANSCODE_OPTIMIZE_VULKAN_TONEMAP` (default `true`), and `AF_TRANSCODE_VULKAN_VIDEO` (default `false`): node-local optimization and Vulkan capability controls (restart `af-transcode-worker.service` and `aetherflow-api.service`—and enabled client apps `jellyfin.service` / `af-silo.service` on controllers—after changing).
  - Worker-local GPU driver/cache keys (`MESA_SHADER_CACHE_DIR`, `MESA_SHADER_CACHE_MAX_SIZE`, `MESA_SHADER_CACHE_DISABLE`, `RUSTICL_ENABLE`, `RADV_PERFTEST`, `ANV_VIDEO_DECODE`, `LIBVA_DRIVER_NAME`, `LIBVA_DRIVERS_PATH`, `VK_ICD_FILENAMES`, `VK_DRIVER_FILES`, `OCL_ICD_VENDORS`, `AMD_VULKAN_ICD`, `ONEVPL_PRIORITY_PATH`, `MFX_HOME`) are read strictly from the worker's own systemd environment and `/etc/aetherflow-transcode/transcode.env`—never accepted from remote callers.
  - `AF_TRANSCODE_DISPATCHER_SOCK` (default `/run/aetherflow-transcode/transcode.sock`) spans `aetherflow-api.service` and enabled client apps (`jellyfin.service`, `af-silo.service`); `AF_TRANSCODE_HANDSHAKE_TIMEOUT_MS` (default `2000` ms) is shim-only; `AETHERFLOW_TRANSCODE_BIN` (default `<release-dir>/bin/af-transcode`) is runner-only (`aetherflow-runner.service`).
  - `AF_TRANSCODE_WORKER_SOCKET_MODE` (default `0660`, fails closed on invalid/world-accessible modes — requires a systemd drop-in on `af-transcode-worker.service` rather than `transcode.env` because unit `Environment=` follows `EnvironmentFile=`), `AF_TRANSCODE_ALLOWED_PEER_UIDS` (`transcode.env`; unset/empty allows `[worker_euid (jellyfin or af-transcode), root (0), aetherflow]`, invalid values fail closed, and `*`/`any` falls back to socket permissions only), and `AF_TRANSCODE_ALLOWED_CWD_ROOTS` (optional colon-separated canonical absolute roots permitted for worker child `cwd`; defaults to `[safe_cwd, /var/cache/jellyfin, /var/cache/silo]`, and `30-aetherflow-transcode-paths.conf` populates mounted roots automatically).
- **Firewall rules:** Allow server-to-server **HTTPS** (for example TCP `443`) from the initiating server to the receiving server for initial pairing, and allow each host's **WireGuard UDP port** (`51821` or `AF_PEER_WG_PORT`) between the two chosen endpoints (prefer private VLAN addresses and restrict rules to intended peers). On **`afpeer0` only**, allow **TCP 9443** (or `AF_PEER_LISTEN_PORT`) for peer API traffic and **TCP 2049** for NFSv4.2 storage.

## Pair two servers

1. On the receiving server, open **Cluster** and click **Allow a server to manage this one**. Leave **Public HTTPS origin (optional)** blank to use `PUBLIC_URL` (or trusted proxy/host fallback) or enter a bare `https://host[:port]` override, and pick the reachable WireGuard endpoint. Leave **WireGuard UDP port** blank/default to use `AF_PEER_WG_PORT` (before first initialization, entering a port here overrides `AF_PEER_WG_PORT`; after initialization, a differing value fails with `KEY_MISMATCH`).

   ![Step 1 — Click Allow a server to manage this one on the receiving server and confirm the HTTPS origin and WireGuard endpoint](assets/guides/peer-pairing/01-allow-server.png)

2. Click **Open pairing window**, then **Copy pairing string**. Share it only with the intended administrator; the window and subsequent pending confirmation each expire after **10 minutes** (single-use).

   ![Step 2 — Click Open pairing window, then Copy pairing string](assets/guides/peer-pairing/02-open-window.png)

3. On the initiating server, open **Cluster**, click **Pair with a server**, paste the pairing string, set **Peer display name (optional)** if desired, pick the local WireGuard endpoint reachable by the receiver, and click **Start pairing** (on first initialization, the initiator uses `AF_PEER_WG_PORT`, default `51821`).

   ![Step 3 — Open Pair with a server on the initiating server, paste the pairing string, select the WireGuard endpoint, and click Start pairing](assets/guides/peer-pairing/03-pair-with-server.png)

4. Compare the six-digit verification codes shown in the pairing callouts at the top of the **Peers** tab on both dashboards. On the receiving server, set **Local peer name (optional)** if desired and click **Approve & link** only when both codes match; if they differ, click **Cancel request** (receiver) or **Cancel pairing** (initiator).

   ![Step 4 — Compare the six-digit verification codes on both dashboards and click Approve & link](assets/guides/peer-pairing/04-verify-codes.png)

5. On both **Cluster** pages (**Peers** tab), check the peer card's status chip and fact cells (**Management**, **Round-trip**, **Storage**, and **Access**). A healthy link whose round-trip exceeds the warning threshold reads **Linked, high latency**. Expand **Access and peer details** to inspect the software version, protocol compatibility, full grant summary, and detailed storage mount paths.

   ![Step 5 — Confirm the healthy peer link showing status, version, protocol compatibility, and RTT](assets/guides/peer-pairing/05-linked.png)

- **Closing an unused window:** Click **Close window** before a peer submits a pairing request. (Once a request consumes the window, cancel the pending attempt with **Cancel request** or **Cancel pairing** as in Step 4.)
- **Updating a moved peer's address:** Open the peer's **⋯** menu and choose **Edit endpoint** on the *other* server (whose stored remote endpoint for the moved host changed), update the address (and optional WireGuard UDP port), click **Update endpoint** (disabled until the address or port differs from the stored one), and confirm link health recovers.

## Grant access to a linked peer

Pairing establishes an encrypted link with **zero access by default** (`None` across all eight areas).

1. In **Cluster** on the server holding shareable resources, open the peer's **⋯** menu and choose **Grants** (`None`, `Read-only`, or `Read and write` per area, or use the **Read-only (everything)** / **Read and write (everything)** buttons to set every area at once), then click **Save grant** (**Save grant** stays disabled until edits are pending and **Discard changes** appears with them; **Close** is in the dialog footer).
   - Any non-`None` grant unlocks baseline overview reads (readiness, system/hardware telemetry, `/api/v1/auth/notifications`, and grant-filtered WebSockets; live logs require `services: read`).

   ![Step 1 — Select None, Read-only, or Read and write per area in the peer Grants editor and click Save grant](assets/guides/peer-grants/01-grants-editor.png)

| Area | Scope covered |
| :--- | :--- |
| `services` | Service list, status, live logs, plugins, Approval Inbox (queued host/self-heal approvals), and **Streaming** (`/?tab=streaming`—Plex/Jellyfin/Emby media-server integrations) observability and import status (`read`); `start`/`stop`/`restart`, Approval Inbox decisions, plugin control, log bookmarks, and Streaming sync/session/import/reconciliation/demo actions (`write`) |
| `marketplace` | Installed app catalog and blueprints (multi-app deployment templates) (`read`); install, reinstall, uninstall, package update checks, all Marketplace package updates (`POST /api/v1/admin/packages/{id}/update`), blueprint sync (also requires `network: write`), and app deployment (also requires `services: write` and `network: write`) (`write`) |
| `settings` | Server settings, audit log, backups metadata, OIDC client list (`GET /api/v1/admin/oidc/clients`), notification rules/channels, Streaming tracking policies, and FlowAI (built-in AI assistant) views (`read`); setting changes, backup runs/uploads/downloads, Streaming server config, Streaming tracking policies and portability export/preview/restore/upstream-probe, notification rules/channels and mark-read/dismiss, and FlowAI actions (`write`) |
| `files` | Built-in file browser (**McBrowser**), **File Share** (`/var/lib/aetherflow/uploads`), filesystem listing, and own McBrowser policy (`read`); uploads, edits, archives, shares, deletes, plus upload-session inspection (`GET`/`HEAD /api/v1/auth/mcbrowser/uploads*`) and archive ticket downloads (`write`). Per-user McBrowser policy (`GET`/`PUT /api/v1/auth/mcbrowser/policy/{user_id}`) requires both `files` and `users` at the matching read or write level |
| `users` | User accounts, quotas, and Streaming user links (`read`); user, role, quota, and Streaming user link mutations (`write`) |
| `network` | WireGuard (`wg0`), Tailscale, interface, and ingress status (`read`); WireGuard, Tailscale, ingress, and AI bandwidth QoS (automated traffic-shaping) mutations (`write`) |
| `updates` | AetherFlow system update check and status (`read`); AetherFlow system update runs and updating **`jellyfin` / `jellyfin-ffmpeg*`** via `POST /api/v1/admin/packages/{id}/update` (`write`; updating any other Marketplace package requires `marketplace: write`. Both Cluster **Update to match** when updating a peer and direct API calls for `jellyfin`/`jellyfin-ffmpeg*` accept `updates: write` **or** `marketplace: write`) |
| `transcoding` | MediaFlow (automated media scan/approval) queue (`read`); MediaFlow scan/approve/decline actions, remote Jellyfin transcode jobs, and worker path-parity mounts (`write`) |

The editor displays both grant directions: **inbound** (access this server grants the peer) and **outbound** (access the peer grants this server). To ask the other server's administrator for reciprocal access, click **Send access offer**; this delivers an informational notification in the remote server's **Notifications** panel directing that administrator to open **Cluster → Grants** on the peer link and save their inbound grant locally (it does not create or change any grant automatically). Saving grant changes and sending access offers require an active, reachable link.

### Revoke a grant

Saving all eight areas as **None** is blocked in the UI (and rejected with `INVALID_REQUEST` by the API). To revoke an inbound grant (which takes effect locally even when the link is down), click **Revoke inbound grant** → **Confirm revoke**:

- **Immediate enforcement:** Local token rejection is immediate, active management WebSockets **and** in-flight non-WebSocket HTTP proxy streams (both managing-side and target-side, including large file/backup transfers and SSE streams) are canceled within `< 1 s`, and active remote transcode jobs running under that grant are terminated (`SIGKILL`).
- **Automatic offline revocation reconciliation:** If you revoke an inbound grant while the link is down, the best-effort revoke notice cannot be delivered immediately; once connectivity recovers, the 15-second health loop inspects `"inbound_grant_generation": null` from link-authenticated tunnel `GET /health` and automatically clears the peer's stale outbound grant row, deletes its held grant token file, broadcasts revocation to close any lingering streams, and tears down any worker transcode mounts.
- **Remaining resources:** The WireGuard link, health checks, any reciprocal grant, and existing peer media NFS mounts remain active until individually removed or the link is revoked.
- **Automatic worker transcode mount teardown:** Revoking an inbound grant or downgrading `transcoding` below `write` on a worker server automatically tears down that link's local `transcode_bind` and `transcode` NFS mounts (`peer_mounts` rows and managed `.mount` units). On the controller side, transcode exports stay active until the worker is disabled, global transcoding is toggled off, or the link is revoked.

## Manage another server

Once the peer grants this server access and the link is healthy:

1. Select that server from the header **Active server switcher (1)** or click **Manage server (2)** on its row in **Cluster**.

   ![Step 1 — Switch to a paired server via the Active server switcher (1) or the Manage server button (2)](assets/guides/peer-grants/02-manage-server.png)

2. Confirm the colored **identity bar** displays the active remote server across every tab; click **Exit to This server** to return to your local dashboard.

   ![Step 2 — Verify the active remote server in the identity bar and click Exit to This server to return locally](assets/guides/peer-grants/03-identity-bar.png)

- **Permissions:** Read access lets you view an area; mutations require write access to every affected area (with `jellyfin` / `jellyfin-ffmpeg*` package updates accepting `updates: write` or `marketplace: write`, and all other Marketplace package updates requiring `marketplace: write`). Destructive confirmations always name the target server.
- **Local-only operations and app links:**
  - **Account, session, and peer admin:** Account authentication, session management, profile/password/2FA/avatar controls, own-quota queries, pairing, peer/grant/storage/transcode administration (`/api/v1/admin/peers/*`), and nested peer proxying (`/api/v1/peers/*`) stay local in the UI and fail closed with **`PEER_SCOPE_DENIED`** over the proxy or tunnel (never grantable).
  - **Cluster tab while managing a peer:** **Cluster** always shows This server's pairing, peers, grants, and storage links. While a peer is selected, a **Cluster always shows This server** warning callout names that peer, says its own cluster settings are not shown, and offers **Exit to This server**; the **Transcoding** and **Active jobs** summary tiles show **This server only**, and the **Transcoding** tab hides This server's dispatch policy, silicon, and **Run this server (*name*) as a transcode worker** toggle until you exit, so This server's worker state never appears under the peer's name. To see or change a peer's transcode worker mode, sign in to that peer's own dashboard.
  - **OIDC, plugins, and public shares:** OIDC client mutations (`POST`/`DELETE`—reading the OIDC client list is allowed under `settings: read`), OIDC consent/device/public routes, local-only **Plugin sandbox** (the plugin iframe, plugin proxies/tokens, and host Apache third-party app-launch cookie minting), anonymous **public McBrowser share redemption** (`/api/v1/public/mcbrowser/shares/{token}`), and CSRF/OpenAPI/Swagger routes also fail closed with **`PEER_SCOPE_DENIED`**.
  - **Unclassified paths and app UIs:** Non-`/api/v1/` and unmapped paths fail closed with **`PEER_ROUTE_UNCLASSIFIED`**. Third-party app links open directly on the selected server's own host URL (your browser must reach that server; app UIs are not tunneled over `afpeer0`).
- **Long-running jobs:** Operations started on a peer continue running on that peer if your browser disconnects. Reopen the peer's job status before retrying an interrupted action.
- **Revocation:** If the peer revokes your grant while you are managing it, further requests fail immediately and active management WebSockets and in-flight HTTP proxy streams terminate within 1 second.

## Share media folders over NFS

Peer media sharing uses **NFSv4.2 over `afpeer0`** backed by runner-managed systemd `.mount` units. It requires an active link only (no management grant is needed). On the first export or mount, `aetherflow-runner` automatically installs `nfs-kernel-server` and `nfs-common` via `apt-get` (serialized under AetherFlow's package lock) and creates `.af-peer-sentinel` (`0644`) inside each exported folder.

> [!IMPORTANT]
> Exporting a peer media folder (or enabling distributed transcoding) binds `nfs-server.service` exclusively to `afpeer0` via `/etc/nfs.conf.d/aetherflow-peers.conf` and adds `/etc/systemd/system/nfs-server.service.d/20-aetherflow-peers.conf` (`After=wg-quick@afpeer0.service`, `Wants=wg-quick@afpeer0.service`). Review [Host-wide NFS binding, reboot ordering, and restoring LAN NFS](#operational-limits-and-safeguards) before enabling exports on a host that serves LAN NFS clients.

1. On the server holding the media, open **Cluster**, open the peer's **⋯** menu and choose **Storage**, pick the parent folder containing the library subfolder, and click **Export folder**.
   - **Allowed roots and directory access:** Exported folders must be real non-symlink directories inside `AF_ALLOWED_FS_ROOTS` (default `/mnt,/media,/srv,/data,/home` plus the process working directory outside `/opt/AetherFlow` and `/var/lib/aetherflow`; keep `WorkingDirectory=/opt/AetherFlow/current` or set `AF_ALLOWED_FS_ROOTS` explicitly — see [storage configuration](configuration.md#storage--native-mcbrowser-af-files--af-apimcbrowser)) and traversable by `User=aetherflow`. Exporting under a `0700` home directory requires granting `aetherflow` directory traverse access (`chmod 0710`/`0750` or ACL) plus any `SupplementaryGroups` drop-in per [systemd service hardening](configuration.md#systemd-service-hardening--operator-drop-ins).
   - **Forbidden paths and limits:** Paths cannot lie under forbidden system/peer prefixes (such as `/mnt/af-peers`, `/etc`, `/var/lib/aetherflow`, `/opt/AetherFlow`, `/usr`, `/root`, `/var/run`; see the [design specification](designs/peer-clustering.md#media-sharing-nfsv42-inside-the-tunnel) for all 18 prefixes) and cannot be exact forbidden roots (`/`, `/tmp`, `/var/tmp`, `/var`, `/home`). Each link supports up to 64 exports.
   - **Permissions & NFS `sec=sys` risk:** Exports bind to the peer tunnel IP and default to `ro,root_squash,secure,no_subtree_check` (writable `rw,all_squash,anonuid=<uid>,anongid=<gid>` rejects root-owned dirs `uid/gid == 0`). Under `sec=sys`, root on a compromised peer can spoof non-root UIDs for read-only subtrees—export only trees the peer may read entirely.
   - **Cross-host GID alignment & hardlinks:** For writable shared downloads/`*arr`/Jellyfin exports, avoid dynamic system GIDs (`1–999`), which differ across hosts and cause `EACCES`/`EPERM` under `fs.protected_hardlinks=1`. Create an identical GID `>= 1000` group (`groupadd -g 2000 afmedia`) on both peers, set `chgrp -R afmedia` + `chmod 2775`, and place downloads + libraries inside one shared export for server-side hardlinks (`10-aetherflow-sandbox.conf` sets `UMask=0002`, and `af cluster diagnose <link>`/UI warn on `1–999` writable GIDs).
2. On the consuming server, open the same link's **⋯** menu, choose **Storage**, and click **Mount folder**. AetherFlow mounts the remote export at `/mnt/af-peers/<link>/<export>` (appending a unique suffix on duplicate basenames) and displays **App library folder (inside mount)** (`/mnt/af-peers/<link>/<export>/library`) with a **Copy library path** button—intentionally hiding the bare mount root. AetherFlow does **not** create `library/`; `/library` is a placeholder example for an existing subfolder inside the exported parent directory. Request a writable mount only when the export allows writes and the application needs them.

   ![Step 1 — Open the peer Storage dialog to export a media folder and mount remote peer exports](assets/guides/peer-storage/01-share-folder.png)

3. Click **Copy library path** and point your media application at that interior subfolder (replacing the trailing `/library` segment with your actual subfolder inside the exported parent directory); do not append a second `/library` or strip it back to the bare mount root. When a mount stops, the interior folder disappears so applications can distinguish an offline library from an empty folder.

Adding or removing a **Storage** export or mount automatically triggers a best-effort mount resync for active enabled transcode workers on that link.

### Unmount or unexport a folder

To remove an individual mount or export without revoking the link:

1. On the consuming server, open **Cluster → Storage** and click **Remove mount** → **Confirm remove**.
2. On the exporting server, open **Cluster → Storage** and click **Remove export** → **Confirm remove**.

If no peer media or transcode exports remain and you need to restore LAN NFS service, see [Host-wide NFS binding, reboot ordering, and restoring LAN NFS](#operational-limits-and-safeguards).

### Health gating

Every 15 seconds, AetherFlow checks WireGuard peer status and probes `<mount>/.af-peer-sentinel` (5 s timeout, single-flight per mount, global cap of 4 threads in `aetherflow-runner`) for peer **media mounts** (worker transcode/bind mounts are excluded).

A mount stops on the first failing tick when a WireGuard peer disappears or its handshake exceeds **180 s**, or after **2 consecutive sentinel failures**, and auto-remounts once WireGuard and tunnel `/health` recover. Because mounts do not start at boot and the loop skips `t = 0`, reboots leave `/mnt/af-peers/*` unmounted for **at least ~45 seconds** (three 15 s ticks); **Cluster** surfaces mount state, last error, and RTT warnings above `AF_PEER_RTT_WARN_MS`.

### Media-app safeguards

- **Boot-time scan race:** Because consuming hosts leave `/mnt/af-peers/*` unmounted for at least ~45 seconds after reboot, disable or delay startup library scans and automated missing-item cleanups on peer-backed libraries.
- **Plex:** AetherFlow makes a best-effort `PUT /:/prefs?autoEmptyTrash=0` call when peer mounts or Plex settings in **Streaming** (`/?tab=streaming`) are saved **only if Plex already has a library pointing under `/mnt/af-peers`**. After adding a peer-backed library in Plex, re-save Plex settings in **Streaming** (or verify **Empty trash automatically after every scan** is turned off in Plex settings).
- **Emby, Sonarr, Radarr, and Lidarr (`*arr` apps):** Manually disable automatic removal of missing items for libraries backed by peer mounts.
- **Jellyfin 12.4:** Jellyfin has no separate empty-trash toggle and relies on the missing interior library path when a mount stops. Back up Jellyfin's database and verify scan retention on a staging pair before relying on unattended cleanups.

<a id="distributed-jellyfin-transcoding"></a>
## Distributed transcoding (Jellyfin & Silo)

AetherFlow offloads `ffmpeg` transcode jobs for enabled registered apps (**Jellyfin** and/or **Silo**) from the **controller** to paired **worker** servers over `afpeer0`, falling back locally when a job cannot be dispatched before it is sent to a worker. For socket isolation, wire protocol, and systemd drop-in internals, see the [design specification](designs/peer-clustering.md#rust-native-transcode-dispatcher).

> [!IMPORTANT]
> Saving an enabled transcode worker exports each enabled app's cache and transcode directories (`/var/cache/jellyfin*` for Jellyfin, `/var/cache/silo*` for Silo) over NFSv4.2 and binds `nfs-server.service` exclusively to `afpeer0` via `/etc/nfs.conf.d/aetherflow-peers.conf`. Review [Host-wide NFS binding, reboot ordering, and restoring LAN NFS](#operational-limits-and-safeguards) before enabling distributed transcoding on a host with LAN NFS clients.

### Enable distributed transcoding

1. **Prepare packages, worker app state, and upgraded-host sandbox:** Install matching `jellyfin-ffmpeg` package versions (and matching **Jellyfin** / **Silo** installs where applicable, via AetherMarketplace so `10-aetherflow-sandbox.conf` and updates apply) on both servers so binaries and codecs match. Controller NFS exports for `/var/cache/jellyfin*` and `/var/cache/silo*` use per-entry `rw,all_squash` mapped to each app's controller service UID/GID (`jellyfin` or `silo`), so numeric UID/GID equality across peers is not required for transcode cache mounts (unlike optional shared media folders). Hardware jobs also need compatible `/dev/dri/renderD*` nodes on the worker.
   - On every dedicated worker, disable any local instance of an offloaded app so it never writes into mounted `/var/cache/jellyfin*` or `/var/cache/silo*` paths:

   ```bash
   sudo systemctl disable --now jellyfin.service   # if Jellyfin is installed on the worker
   sudo systemctl disable --now af-silo.service    # if Silo is installed on the worker
   ```

   - **Silo standalone mode:** AF-Transcoder offload is intended for standalone (`MODE=integrated`) Silo servers without native `SILO_TRANSCODE_NODES` configured (Silo's `playback.ffmpeg_path` is cluster-wide `EnvScopeStored`, so mixing external Silo `MODE=transcode` nodes with the AF-Transcoder shim is unsupported).
   - On the **controller** only, if Jellyfin was installed before this release (or had an older single-file `transcode.sock` sandbox drop-in), refresh its AetherFlow systemd sandbox drop-in (`10-aetherflow-sandbox.conf`, which mounts directory `-/run/aetherflow-transcode`) and restart Jellyfin once:

   ```bash
   sudo af sandbox apply jellyfin && sudo systemctl restart jellyfin.service
   ```

2. **Enable the worker server:** On the worker, grant the controller `transcoding: write` (plus `updates: write`—narrowed to `jellyfin`/`jellyfin-ffmpeg*`—or `marketplace: write` if using **Update to match**), then open **Cluster → Transcoding** and enable **Run this server as a transcode worker** (`af-transcode-worker.service`).
   - AetherFlow provisions `/etc/aetherflow-transcode/transcode.env` (`0755` dir, `0640 root:af-transcode`), the hardened `af-transcode-worker.service` (`User=jellyfin` when the `jellyfin` account exists on the worker, or dedicated fallback `User=af-transcode` on Jellyfin-less/Silo-only workers; `SupplementaryGroups=render video af-transcode`, `PrivateNetwork=yes`, `ProtectSystem=strict`, DRM/`/dev/kfd`/NVIDIA `DevicePolicy=closed`, host-local `CacheDirectory` Mesa cache, dynamic `30-aetherflow-transcode-paths.conf` setting both `ReadWritePaths=` and `AF_TRANSCODE_ALLOWED_CWD_ROOTS=`, `ExecStart=/opt/AetherFlow/current/bin/af-transcode`), and `20-aetherflow-transcode.conf` drop-ins on `aetherflow-{api,runner}.service`.
   - Worker-local GPU driver/compute env keys (`RUSTICL_ENABLE`, `LIBVA_*`, `MESA_SHADER_CACHE_*`, `VK_*`, etc.) are injected only from the worker's systemd env and `transcode.env`. On first enablement (adding group `af-transcode`), AetherFlow triggers a debounced 1-second `aetherflow-api.service` restart—verify recovery via `sudo af health` or the UI connection dot before continuing.
3. **Share media folders before saving workers:** Share your media libraries over **Storage** between the two servers (either exported by the controller and mounted on the worker, or exported by the worker and mounted on the controller; read-only suffices). When you save an enabled worker in Step 5, AetherFlow automatically:
   - Exports and mounts each enabled app's transcode, temp (`TMPDIR`), and cache paths at matching host paths on the worker, squashed per-entry to that app's controller service UID/GID:
     - **Jellyfin:** `<TranscodingTempPath>` from Jellyfin's `encoding.xml` (default `/var/cache/jellyfin/transcodes`), `/var/cache/jellyfin/af-tmp`, and `/var/cache/jellyfin` (squashed to `jellyfin:jellyfin`).
     - **Silo:** `SILO_TRANSCODE_DIR` from `/etc/silo/silo.env` (default `/var/cache/silo/transcode`), `/var/cache/silo/af-tmp`, and `/var/cache/silo` (squashed to `silo:silo`).
     - Same-filesystem child exports under each app's cache root are pruned by `st_dev` while preserving separate-filesystem custom transcode directories. On workers where an existing parent cache directory (such as a local `0750 silo:silo` `/var/cache/silo`) denies traverse to the worker user, AetherFlow adds only the `o+x` traverse bit, tracks it with a marker under `/var/lib/aetherflow/peer-transcode/`, and removes `o+x` automatically when the last mount for that root is torn down.
   - Auto-binds media shared via **Storage** on that link onto matching local paths on the worker so verbatim `ffmpeg` input paths resolve. Worker-holds-media binds are confined strictly to `/mnt/af-peers/<calling-link-segment>/` (the controller peer link ID or slug segment); controller-holds-media binds validate against allowed media roots (`AF_ALLOWED_FS_ROOTS` or default media roots), refuse non-empty local directories (`PEER_CONFLICT`) rather than shadowing local data, and bind their lifecycle (`BindsTo=`/`After=`) to the backing `/mnt/af-peers/*` NFS `.mount` unit. **Do not create manual systemd `.mount` units** at those paths (unmanaged units fail AetherFlow's safety check).
   - Adding or removing **Storage** exports/mounts on that link automatically triggers a best-effort mount resync on active enabled workers. Playing a local library never shared via **Storage** still causes remote `ffmpeg` to fail mid-job without local fallback.
4. **Enable offloading per app on the controller:** Open **Cluster → Transcoding** on the controller and toggle on **Use paired servers for Jellyfin transcoding** and/or **Use paired servers for Silo transcoding** in the per-app cards (attempting to enable an app that is not installed on the host returns `409 Conflict` with `code: "TRANSCODE_APP_NOT_INSTALLED"`).
   - Enabling any app idempotently provisions `/etc/aetherflow-transcode/transcode.env`, installs `/usr/lib/aetherflow/transcode/ffmpeg` (and `ffprobe` symlink), adds `SupplementaryGroups=af-transcode` to the app unit, and starts the controller dispatcher (which attributes every shim connection via `SO_PEERCRED` UID to an enabled registered app and records `source_app` on recent jobs; unknown or disabled UIDs fall back locally). A debounced 1-second API restart also runs if `aetherflow-api` group membership changes—verify via `sudo af health` before Step 5.
   - **Jellyfin:** Writes `/etc/systemd/system/jellyfin.service.d/20-aetherflow-transcode.{conf,env}` (`JELLYFIN_FFMPEG` / `JELLYFIN_FFMPEG_OPT`) and `/etc/tmpfiles.d/aetherflow-transcode.conf`, then restarts `jellyfin.service` (deferred when active FFmpeg children are running and applied automatically when idle via `RestartAppIfIdle`).
     - **Shim verification:** If Jellyfin is configured in **Streaming** (`/?tab=streaming`) and responds within ~5 seconds after restart, AetherFlow verifies Jellyfin reports `/usr/lib/aetherflow/transcode/ffmpeg` and rolls back (`PEER_CONFLICT`) on a mismatch or missing path (for example, if a competing drop-in or explicit `--ffmpeg`/env setting overrides `20-aetherflow-transcode.conf`). If Jellyfin is unconfigured or takes longer than ~5 seconds to start, automatic rollback is skipped; verify `JELLYFIN_FFMPEG=/usr/lib/aetherflow/transcode/ffmpeg` via `systemctl show -p Environment jellyfin.service`, logs, or the Jellyfin dashboard.
   - **Silo:** Writes `/etc/systemd/system/af-silo.service.d/20-aetherflow-transcode.{conf,env}` (`SILO_FFMPEG_PATH=/usr/lib/aetherflow/transcode/ffmpeg`, `TMPDIR=/var/cache/silo/af-tmp`, `ReadWritePaths=-/run/aetherflow-transcode`) and `/etc/tmpfiles.d/aetherflow-transcode-silo.conf`, verifies the shim is runnable as user `silo`, and restarts `af-silo.service` (or defers restart until idle if Silo has active FFmpeg processes). Silo's `ffprobe` resolves automatically to `/usr/lib/aetherflow/transcode/ffprobe`.
   - **After `aetherflow-api.service` restarts or AetherFlow self-updates:** Because app sandboxes mount the directory `-/run/aetherflow-transcode` (rather than the single socket file `transcode.sock`), `aetherflow-api.service` restarts no longer strand `jellyfin.service` or `af-silo.service` on an unlinked socket inode (upgraded Jellyfin hosts pick this up once via `sudo af sandbox apply jellyfin && sudo systemctl restart jellyfin.service` in Step 1). During AetherFlow self-updates (`af-release` and `deploy/release-manager.sh`), the release engine automatically migrates legacy `/etc/aetherflow/transcode.env` to `/etc/aetherflow-transcode/transcode.env` (`0755` dir, `0640 root:af-transcode`), enforces `/run/aetherflow-transcode` (`0750 aetherflow:af-transcode`) and `/etc/tmpfiles.d/` rules, reconciles managed Jellyfin/Silo/worker/API/runner `20-aetherflow-transcode.{conf,env}` drop-ins (a file counts as managed only when its first line is exactly `# Managed by AetherFlow Peer Clustering. Do not edit manually.`; files without that line are left alone), rewrites release-epoch worker `ExecStart` paths to `/opt/AetherFlow/current/bin/af-transcode`, ensures `0711` shim parent directories, refreshes an existing `/usr/lib/aetherflow/transcode/ffmpeg` shim atomically (dormant if absent; refuses symlinks), and restarts `af-transcode-worker.service` when it is active, or resets and restarts it when it is enabled but stopped or crash-looping (a failed recovery restart logs a warning and does not roll the update back) (enabled app restarts are deferred/executed only when idle via `RestartAppIfIdle`).
5. **Configure dispatch policy and verify each worker:** On **Cluster → Transcoding** on the controller, choose a **Dispatch policy**, **GPU jobs** (local GPU cap `1–64`, default `2`), and **CPU jobs** (local CPU cap `1–64`, defaults to the GPU value) (**Save policy** appears when edited; otherwise the row shows **Up to date**), then for each worker under **Peer transcode workers** toggle **Enable worker**, set **Weight (1–100)** (default `1`) and **Max jobs (1–64)** (default `2`), and click **Save worker** (shown when that worker has unsaved edits):
   - **Dispatch policies and local job tracking:**
     - `remote_first` (default): prefers eligible remote workers first and falls back locally only when no eligible worker can take the job.
     - `local_first`: runs transcodes on the controller first up to the local cap for the job's resource, overflowing additional concurrent jobs to eligible remote workers.
     - `balanced`: compares the controller's live headroom (up to the local cap for the job's resource) against eligible workers so jobs distribute across both local and remote capacity.
     - **Separate local GPU and CPU caps:** The controller counts its own jobs per resource across all enabled apps (one shared pool). Jobs that use hardware acceleration (VA-API, QSV, NVENC, Vulkan, hardware filters, or a render node) count against `local_max_jobs` (**Local GPU jobs**); software jobs count against `local_max_cpu_jobs` (**Local CPU jobs**). A CPU job never takes a GPU slot, and the reverse. Until a CPU cap is saved, it follows the GPU cap, so a controller upgraded from the single shared cap keeps its previous sizing. Saving the dispatch policy form in **Cluster** saves both values as shown, after which the CPU cap no longer follows the GPU cap.
     - **Live TV, non-exported outputs, and local-only pipes:** Jobs with an `http://`-style input (Live TV tuners), a non-local protocol whitelist, an output path outside the calling app's exported roots (such as Silo prepared downloads under `/var/lib/silo/downloads`), or a long-lived stream-copy/non-video pipe (such as Silo progressive HTTP remuxes) always run on the controller and are never refused. They count against the cap for the resource they use: a tuner without hardware acceleration uses a CPU slot, so three Live TV channels no longer reduce how many GPU jobs the controller accepts. Because they are not refused, they can push the CPU count above `local_max_cpu_jobs`; size the CPU cap with your usual local workload in mind.
     - **Last-resort fallback:** When no worker accepts a job (for example, every worker is offline or full), it still runs on the controller rather than failing playback, even if that resource is already at its local cap. It counts against its resource like any other local job, so new jobs are not routed locally again until the count drops below the cap.
     - Active local `ffmpeg` jobs are tracked via Unix socket `SO_PEERCRED` PID tracking (kernel Unix-socket credentials identifying local enabled-app `ffmpeg` child processes). **Cluster** shows the live GPU and CPU counts against their caps when `local_first` or `balanced` is selected.
   - **Load-, slot-, and RTT-aware weighted worker scoring:** Rather than blind static selection, the dispatcher scores eligible workers by combining operator `weight`, free job slot ratio (`active_jobs` vs `effective_max_jobs`), live CPU and GPU utilization reported over link-authenticated tunnel `GET /health`, and WireGuard `afpeer0` RTT (`rtt_ms`).
   - **Worker concurrency cap and auto-clamping:** `af-transcode-worker.service` defaults to `8` concurrent jobs (`AF_TRANSCODE_WORKER_MAX_JOBS`, clamped `1..=64`, read from `/etc/aetherflow-transcode/transcode.env`) and advertises `worker_max_jobs` over link-authenticated tunnel `GET /health`. The controller automatically clamps dispatch concurrency to `effective_max_jobs = min(worker.max_jobs, worker_max_jobs)`, preventing post-`Start` busy rejections when controller **Max jobs** exceeds the worker's configured limit. To raise a worker above `8` concurrent jobs, set `AF_TRANSCODE_WORKER_MAX_JOBS=<N>` in `/etc/aetherflow-transcode/transcode.env` and restart `af-transcode-worker.service` and `aetherflow-api.service` on the worker.
   - **Worker and Vulkan transcode tuning (`/etc/aetherflow-transcode/transcode.env`):**
     - **Cross-backend adaptation (`AF_TRANSCODE_ADAPT_BACKEND`):** Defaults to `off`. Set to `gpu` (alias `cross_gpu`) to adapt Intel QSV commands onto VA-API workers when no Intel QSV render node is present, `prefer_qsv` to promote incoming VA-API jobs to Intel QSV on Intel workers (while still adapting QSV → VA-API on non-Intel workers), or `all` (alias `gpu_and_cpu`) to additionally allow hardware-to-CPU software overflow when no compatible GPU render node is available. Workers advertise active adaptation modes over tunnel `GET /health`, and **Cluster** displays an adaptation badge on each worker card.
     - **Per-job FFmpeg thread capping (`AF_TRANSCODE_FFMPEG_THREADS`):** Clamped `1..=128` (`0`/unset disables capping). Limits `-threads`, `-filter_threads`, and `-filter_complex_threads` per worker `ffmpeg` job to prevent thread oversubscription on high-core or multi-NUMA hosts running concurrent transcodes.
     - **Vulkan Compute for HDR tone-mapping (`AF_TRANSCODE_VULKAN_COMPUTE` & `AF_TRANSCODE_OPTIMIZE_VULKAN_TONEMAP`):** Enabled by default (`true`) on real integrated or discrete Vulkan GPUs (software `llvmpipe` rejected), surfacing a **Vulkan Compute (HDR)** label for `libplacebo` and `*_vulkan` compute filters independently of video codec support.
       - `AF_TRANSCODE_OPTIMIZE_VULKAN_TONEMAP` rewrites verified linear VA-API → Vulkan `libplacebo` graphs to downscale via `scale_vaapi` (preserving 10-bit `p010`) before Vulkan upload on workers and the local shim; set either flag to `false` (`0`/`no`/`off`) in `/etc/aetherflow-transcode/transcode.env` to opt out.
     - **Vulkan Video hardware decode/encode (`AF_TRANSCODE_VULKAN_VIDEO`):** Disabled by default (`false`) and decoupled from Vulkan Compute so VA-API, QSV, and NVENC remain the hardware video decode/encode backends while unverified `*_vulkan` video encoders are stripped from advertised capabilities and cannot disrupt worker routing. Set `AF_TRANSCODE_VULKAN_VIDEO=true` (`1`/`yes`/`on`) only on GPUs exposing verified `VK_KHR_video_decode_*` / `VK_KHR_video_encode_*` extensions; enabled nodes display a separate **Vulkan Video** badge in **Cluster**.
   - **Link WebSocket cap:** If concurrent worker transcode jobs (1 WebSocket per job) plus management WebSockets on that link will exceed `16`, also raise `AF_PEER_MAX_WS` in `/etc/aetherflow/aetherflow.env` and restart `aetherflow-api.service` on both the worker and controller (hitting `AF_PEER_MAX_WS` fails pre-start and falls back locally).
   - **Parity test:** Saving an enabled worker syncs transcode exports/mounts (`180 s` timeout) and runs **Run parity test** once (`1 s` software `libx264` clip with `5 s` timeout verified on the controller; skips GPU/media binds).
   - **Atomic mount rollback:** If mount or bind setup fails partway through, the worker rolls back newly applied transcode/bind mounts atomically (`peer_mounts` updated inside one SQLite transaction) and persists `parity_ok = false` with `parity_error` in **Cluster**.

   ![Step 2 — Enable distributed Jellyfin transcoding, configure worker settings, and verify worker status](assets/guides/peer-storage/02-transcode.png)

### Eligibility, version alignment, and failure behavior

- **Eligibility:** A worker accepts jobs only when all of the following hold:
  - **Enable worker** is checked and the last parity test passed.
  - The link is active and advertises the `transcode` capability (upgrade the peer if missing).
  - The held grant includes `transcoding: write`.
  - The worker is outside the 60-second unhealthy cooldown and its running jobs are below `effective_max_jobs` (`min(worker.max_jobs, worker_max_jobs)`).
  - Both servers have known, matching `jellyfin-ffmpeg` package and `ffmpeg -version` outputs (cold/unknown caches fall back locally).
  - **Silicon-accurate capability probing (`vainfo`) and caveats:**
    - For non-NVIDIA `/dev/dri/renderD*` nodes, bounded `vainfo --display drm --device <node>` verifies real decode/encode profiles (`hw_encoders_verified: true`, **Silicon verified** badge) and pins `tonemap_vaapi` jobs strictly to Intel (`0x8086`) nodes; headless `/dev/nvidia*`-only hosts and NVENC use compile-time probes (`hw_encoders_verified: false`).
    - When `vainfo` is absent, probing falls back to `ffmpeg -encoders` (where unsupported encoders like `av1_vaapi`/`av1_qsv` can pass admission and fail mid-job — install `vainfo`). On controller API restarts, SQLite-cached render nodes wildcard-match GPU vendors until the **15-second** health loop refreshes remote capabilities (on the first `15 s` tick when a worker is warm, or within two ticks if the worker's own `60 s` `LOCAL_CAPS_CACHE_TTL` cache is cold).
- **Keeping `jellyfin-ffmpeg` aligned:**
  - **Automatic refresh and Update to match:** Tunnel `GET /health` and the controller's `15 s` health loop keep `jellyfin-ffmpeg` versions and worker capabilities synced (with a `60 s` cache TTL on each worker's `/health`). Diverging versions mark the worker ineligible, trigger a notification, and let **Update to match** update `jellyfin` on the older host (preferring peers on Debian version ties; requires `updates: write` or `marketplace: write`).
  - **Point-release alignment:** Because Debian's `jellyfin` package uses a `>=` dependency on `jellyfin-ffmpeg*`, if a point-release mismatch persists after clicking **Update to match**, align `jellyfin-ffmpeg*` directly with `sudo apt-get update && sudo apt-get install --only-upgrade 'jellyfin-ffmpeg*'`. After updating a dedicated worker, verify `jellyfin.service` stays stopped and disabled (`sudo systemctl disable --now jellyfin.service`).
- **Fallback, network-input bypass, and hard-kill cleanup:**
  - Probes (`-version`, `-encoders`, etc.) and non-UTF-8 args run locally; network-protocol inputs (`http://`, `rtsp://`, etc.) or non-local whitelists return `RunLocal` so `PrivateNetwork=yes` workers stay local-only.
  - Pre-start failures (within the `1,500 ms` dispatcher / `2,000 ms` shim budget, including `AF_PEER_MAX_WS`) apply a `60 s` worker cooldown and try another worker or local `ffmpeg`. Post-start failures exit non-zero with a `60 s` cooldown without duplicate local retry, and controller `SIGKILL` or grant/link revocation kills the worker `ffmpeg` process group.
- **Job history:** Transcode job records are pruned automatically after 7 days in `aetherflow-api`'s 15-minute maintenance loop.

### Disable distributed transcoding

- **Controller:**
  - To disable a single worker while keeping offloading active for other workers, toggle off **Enable worker** and click **Save worker** on that worker under **Cluster → Transcoding** (removing its transcode exports and sending remote teardown).
  - To disable offloading for a specific app, toggle off **Use paired servers for Jellyfin transcoding** or **Use paired servers for Silo transcoding** in its per-app card on **Cluster → Transcoding**:
    - **Jellyfin:** Deletes `/etc/systemd/system/jellyfin.service.d/20-aetherflow-transcode.{conf,env}`, reloads systemd, and restarts `jellyfin.service` back onto `/usr/lib/jellyfin-ffmpeg/ffmpeg` (or defers the restart until idle if FFmpeg is active).
    - **Silo:** Deletes `/etc/systemd/system/af-silo.service.d/20-aetherflow-transcode.{conf,env}`, ensures `/etc/silo/silo.env` defines `SILO_FFMPEG_PATH=/usr/lib/jellyfin-ffmpeg/ffmpeg` (so Silo's `EnvScopeStored` DB setting reverts cleanly off the shim), reloads systemd, and restarts `af-silo.service` (or defers the restart until idle if FFmpeg is active).
    - **Remaining app vs last-app teardown:** If another registered app remains enabled, the dispatcher stays active and enabled worker exports/mounts resync to the remaining apps. When the **last** enabled app is toggled off, AetherFlow stops the dispatcher, tears down controller transcode NFS exports for all configured workers, sends best-effort remote teardown to enabled workers, and marks those workers disabled. If a remote worker was unreachable during global teardown, verify `systemctl list-units '*.mount'` on that worker once back online (or toggle off worker mode on that server).
- **Worker server:** Toggle off **Run this server as a transcode worker** on **Cluster → Transcoding**. AetherFlow automatically tears down all local `transcode_bind` and `transcode` NFS mounts (`peer_mounts` rows, managed `.mount` units, and any recorded `o+x` parent traverse markers under `/var/lib/aetherflow/peer-transcode/`) **before** stopping and removing `af-transcode-worker.service` (systemd removes `/run/aetherflow-transcode-worker` when the unit stops).

**Post-disable notes and optional cleanup:** After disabling both sides, `/etc/aetherflow-transcode/transcode.env`, `/etc/nfs.conf.d/aetherflow-peers.conf`, `/etc/systemd/system/nfs-server.service.d/20-aetherflow-peers.conf`, `/etc/systemd/system/aetherflow-api.service.d/20-aetherflow-transcode.conf`, `/etc/systemd/system/aetherflow-runner.service.d/20-aetherflow-transcode.conf`, `/usr/lib/aetherflow/transcode/{ffmpeg,ffprobe}`, `/etc/tmpfiles.d/aetherflow-transcode.conf`, `/etc/tmpfiles.d/aetherflow-transcode-silo.conf`, `/run/aetherflow-transcode`, `/var/cache/jellyfin/af-tmp`, `/var/cache/silo/af-tmp`, and any custom operator drop-ins under `/etc/systemd/system/af-transcode-worker.service.d/` remain on disk (managed `30-aetherflow-transcode-paths.conf` is removed automatically once no worker transcode mounts remain).

- To restore LAN NFS once no peer exports remain, see [Host-wide NFS binding, reboot ordering, and restoring LAN NFS](#operational-limits-and-safeguards).
- To drop `SupplementaryGroups=af-transcode` from `aetherflow-api.service`, delete `/etc/systemd/system/aetherflow-api.service.d/20-aetherflow-transcode.conf`, run `sudo systemctl daemon-reload`, and restart `aetherflow-api.service`.

## Operational limits and safeguards

- **Write-grant blast radius:** Read-write grants allow host-impacting actions (`updates: write` is narrowed on `POST /api/v1/admin/packages/{id}/update` strictly to `jellyfin` and `jellyfin-ffmpeg*`, while other packages require `marketplace: write`).
- **Transcode worker isolation & bidirectional trust:** `af-transcode-worker.service` (`User=jellyfin` or fallback `User=af-transcode`, `Group=af-transcode`, `PrivateNetwork=yes`, `ProtectSystem=strict`, GPU device allowances, host Mesa cache, local-only `ffmpeg` protocols) isolates transcode processes and restricts controller cache/media binds (`MountTranscodeDirs`, `BindMedia` to `/mnt/af-peers/<segment>/` refusing non-empty dirs), yet `transcoding: write` grants GPU and cache read-write access (and exports enabled controller app caches such as `/var/cache/jellyfin*` and `/var/cache/silo*` read-write to the worker) — enable only between trusted hosts.
- **Host-wide NFS binding, reboot ordering, and restoring LAN NFS:**
  - **Exclusive `afpeer0` binding:** Exporting a peer media folder or enabling distributed transcoding writes `/etc/nfs.conf.d/aetherflow-peers.conf` with `[nfsd] host=<tunnel_ip>`, restricting `nfs-server.service` to `afpeer0` only (and logging a warning in `aetherflow-runner` if pre-existing active unmanaged lines exist in `/etc/exports`). Do not enable peer exports or distributed transcoding on a server serving unrelated LAN NFS clients.
  - **Managed reboot ordering:** The runner's `ConfigureNfsd` action automatically installs `/etc/systemd/system/nfs-server.service.d/20-aetherflow-peers.conf` (`After=wg-quick@afpeer0.service`, `Wants=wg-quick@afpeer0.service`) and runs `systemctl daemon-reload` so `nfs-server.service` waits for `afpeer0` at boot. Neither media nor transcode/bind `.mount` units are enabled at boot (consuming hosts auto-recover media mounts after at least ~45 s via the health loop).
  - **Restoring LAN NFS:** After removing all peer exports and links, delete `/etc/nfs.conf.d/aetherflow-peers.conf` and `/etc/systemd/system/nfs-server.service.d/20-aetherflow-peers.conf`, then run `sudo systemctl daemon-reload && sudo systemctl restart nfs-server.service`.
- **Dedicated transcode workers and reboot/link-flap recovery:** A transcode worker mounts the controller's enabled app cache directories (`/var/cache/jellyfin*` and/or `/var/cache/silo*`) globally (and bind-mounts shared controller media onto matching local paths) and serves **one controller at a time**; do not run an active local `jellyfin.service` or `af-silo.service` on a worker for an offloaded app. Worker transcode and bind `.mount` units are excluded from the 15-second media health loop:
  - **After `wg-quick@afpeer0.service` restarts:** `aetherflow-api` automatically detects `afpeer0` `ifindex` changes, clears pooled outbound tunnel HTTP clients, and rebinds the tunnel listener without requiring an `aetherflow-api.service` restart.
  - **After a worker reboot or media-mount stop/recovery:** `transcode_bind` units declare `BindsTo=`/`After=` on `/mnt/af-peers/*` NFS mounts so systemd drops stale binds cleanly. After reboot or outages, wait ~45 s for `/mnt/af-peers/*` auto-recovery and re-save the worker in **Cluster** (or inspect units via `sudo af cluster diagnose <link>` and manually start `var-cache-jellyfin.mount`, child transcode mounts, then `transcode_bind`).
- **Scale limits & health-loop latency:** Hard limits cap peers at **256**, exports per link at **64**, and transcode/bind paths per sync at **32**. Because the `15 s` loop probes links and mounts sequentially (`5 s` tunnel `/health` + `5 s` sentinel per mount), keep at most **1 active media mount per link** if sub-30 s outage detection is required.
- **Proxy audit load & transcode bandwidth:** Every proxied request writes a synchronous row to `admin_audit_log` with no automatic pruning—avoid high-rate automated polling through `/api/v1/peers/*` and monitor database growth. Distributed transcoding sends media reads and HLS segment writes over the tunnel and is suited to links within `AF_PEER_RTT_WARN_MS` (default `25 ms`, e.g., LAN/VLAN), not high-latency WAN links.
- **Public `/health` metadata isolation:** Unauthenticated public `GET /health` unconditionally returns `"transcode": null` so local FFmpeg and GPU hardware inventory is never disclosed publicly; cached `transcode` capabilities (including `worker_max_jobs`, silicon-verified `vainfo` codecs, adaptation mode, and live CPU/GPU load telemetry) are served exclusively over link-authenticated tunnel `GET /health` on `afpeer0`.
- **Backup and restore caveats:** Dashboard backups (**Settings → Backups & restore**) capture only `aetherflow.sqlite`, while `sudo af backup create` captures `/etc/aetherflow` + SQLite — both omit `/etc/wireguard/afpeer0.conf`, `/etc/exports.d/`, `/etc/nfs.conf.d/aetherflow-peers.conf`, and `.mount` units, so restoring an old backup can resurrect revoked grants/links or desync `peer_identity`. Follow [Post-backup-restore reconciliation](#common-recovery-runbooks) immediately after restoring.

## Revoke a link

Open the peer's **⋯** (More actions) menu in **Cluster**, choose **Revoke link**, and confirm **Revoke link** in the dialog. AetherFlow tracks whether it confirmed creating each link's WireGuard peer (**AetherFlow-owned**) versus encountering a pre-existing peer or an interrupted/uncertain `wg` apply (**`*_unowned`**, shown in `af cluster diagnose` via `internal_state` such as `active_unowned` and `wg_peer_owned: false`), skipping automated WireGuard peer deletion on `*_unowned` links so it never deletes an operator-managed peer. On the initiating server, revocation runs in order:

1. Disables local link and grant authorization in SQLite, cancels active management WebSockets **and** in-flight non-WebSocket HTTP proxy streams (`< 1 s`), terminates active remote transcode jobs (`SIGKILL`), and records the `peer_link_revoked` audit entry.
2. Sends a best-effort authenticated revoke notice to the peer while the held link token and WireGuard peer still exist.
3. Tears down transcode exports, mounts, and bind mounts **first** (so `transcode_bind` units sitting atop `/mnt/af-peers/*` unmount cleanly), then tears down peer media NFS mounts/exports, deletes link, grant, and pending-issuer credentials, and removes the WireGuard peer from `afpeer0` for **AetherFlow-owned links**. (For `*_unowned` links, remove the peer manually from both `/etc/wireguard/afpeer0.conf` and live `afpeer0` per [Common recovery runbooks](#common-recovery-runbooks).)
4. Deletes the local link record once transcode, storage, and WireGuard cleanup succeed; transient transcode, storage, or WireGuard runner errors propagate after credentials and owned WireGuard access are severed, retaining retryable `revoking`/`revoking_unowned` state for automatic retry on the 15-second health loop.

### Remote-peer behavior

- **Peer reachable:** Upon receiving the revoke notice, the remote peer immediately disables authorization, revokes inbound/outbound grants, cancels active WebSockets, in-flight HTTP proxy streams, and transcode jobs, and tears down its local transcode exports/mounts/bind mounts, media mounts/exports, credentials, and owned WireGuard peer. Only the revoked link row stays visible in **Cluster** until an administrator clicks **Remove link**.
- **Peer unreachable:** Because the initiating server deletes its local link row once local cleanup succeeds, the offline peer retains its local media exports, controller/worker transcode exports and mounts, grant rows, and WireGuard peer entry, and stays `down` even after connectivity returns until an administrator on that server clicks **Revoke link**.

## CLI diagnostics (`af cluster diagnose`)

Run `sudo af cluster diagnose <link>` (where `<link>` is a link ID, exact display name, or case-insensitive display name shown in **Cluster**; `sudo` is required on hosts where `af provision` set `/etc/aetherflow/aetherflow.env` to `0600 root:root` so `AF_DB_PATH` overrides remain readable alongside `/var/lib/aetherflow/aetherflow.sqlite` and `/run/aetherflow/runner.sock`):

```bash
sudo af cluster diagnose media-2
sudo af cluster diagnose media-2 --json
```

Run `af help cluster` for full `af cluster diagnose` usage (see [Admin CLI global flags](rust-admin-cli.md#global-flags) for shared `af` global options). Key options:

- `--json` for structured output; `--dry-run` (`-n`) to print the resolved `db_path` and `socket_path` without opening SQLite or querying the runner.
- `--db <path>` or `--socket <path>` to override database or runner socket paths.
- Global `--root <path>` confines database path resolution via shared `af_models` helpers (`try_resolve_active_db_path_from_env` and `validate_path_within_isolated_root`), enforcing that `--db` stays within `--root` when active and defaulting through `AF_DB_PATH`, `DB_PATH`, `AETHERFLOW_DB_PATH`, `DATA_DIR`/`STATE_DIRECTORY`, env files, or `/var/lib/aetherflow/aetherflow.sqlite` under `--root`. `--socket` / `AETHERFLOW_RUNNER_SOCK` are not rebased under `--root`.
- Because `sudo` strips `AF_DB_PATH`, `DB_PATH`, `AETHERFLOW_DB_PATH`, and `AETHERFLOW_RUNNER_SOCK`, pass `-E`, `--db`, or `--socket` when overriding defaults under `sudo`.

The command opens SQLite read-only, prints SQLite-backed sections with live WireGuard/mount fields marked unavailable if `aetherflow-runner.service` is offline, and redacts all tokens and keys. Output includes:

- The link record with canonical public `state` (`pending`, `active`, `down`, `revoked`), `internal_state` (such as `active` or `active_unowned`), `wg_peer_owned`, live `afpeer0` WireGuard handshake age, and byte counters.
- Grant summaries using canonical `inbound` (this server → peer) and `outbound` (peer → this server) JSON keys and human labels.
- NFS exports and mounts with systemd unit names, live status, and `.af-peer-sentinel` probe results for `purpose == "media"` mounts; `transcode` and `transcode_bind` rows skip `/v1/peer-storage` probes cleanly (`probe: null` with `probe_skipped_reason`).
- Transcode worker settings, up to 10 recent transcode jobs, and the last 20 redacted audit entries. Check **Cluster** or `GET /api/v1/admin/peers` for the protocol compatibility verdict.

## Troubleshooting

### Diagnostic commands

Peer API errors (including request-body size, media-type, and JSON extractor rejections across all peer endpoints) return a structured `{code, server, step, message, action, request_id?}` payload surfaced in **Cluster** error banners (`PeerErrorAlert`, displaying `request_id` when present) and API JSON. `X-Request-ID` is echoed on HTTP responses and propagated across `aetherflow-api` logs, `/run/aetherflow/runner.sock` IPC into `aetherflow-runner` logs (`request_id=...`), transcode job rows, and audit entries (set `AF_LOG_FORMAT=json` for structured JSON logs—see [peer clustering configuration](configuration.md#peer-clustering-and-api-logs)):

```bash
sudo af cluster diagnose <link>
sudo journalctl -u aetherflow-api -n 100 --no-pager
sudo journalctl -u aetherflow-runner -n 100 --no-pager
sudo wg show afpeer0
sudo systemctl status af-transcode-worker.service
```

### Error codes

| Code | Recovery |
| :--- | :--- |
| `CODE_EXPIRED`, `CODE_USED`, `WINDOW_CLOSED` | Open a new pairing window on the receiving server and use its new pairing string. |
| `CLOCK_SKEW` | Synchronize both server clocks within 5 minutes (`300 s`), then retry. |
| `KEY_MISMATCH` | Compare peer identity and both six-digit codes, verify no conflicting or duplicate peer key exists in `/etc/wireguard/afpeer0.conf` or `sudo wg show afpeer0`, and check that the pairing modal's WireGuard UDP port matches the host's initialized `afpeer0` port. Cancel the pending attempt and restart pairing once resolved. |
| `TUNNEL_IP_CONFLICT` | Paired servers must share one `AF_PEER_TUNNEL_CIDR` while holding distinct auto-assigned host IPs inside it. If two already-initialized hosts picked the same IP or the subnet overlaps an existing route, reset `afpeer0` identity on one unlinked host (or realign `AF_PEER_TUNNEL_CIDR`) per [Common recovery runbooks](#common-recovery-runbooks). |
| `ENDPOINT_UNREACHABLE`, `HANDSHAKE_TIMEOUT` | Verify the receiving server's public HTTPS URL and OS CA TLS trust (during initial pairing), each selected WireGuard endpoint, each host's `AF_PEER_WG_PORT` (default UDP 51821), VLAN routing, and `AF_PEER_LISTEN_PORT` (TCP 9443 on `afpeer0`). |
| `VERSION_INCOMPATIBLE` | Verify both servers share a supported peer protocol version and upgrade the older server. |
| `RATE_LIMITED` | Wait for the `Retry-After` interval before retrying (pairing requests allow 5 requests/minute per source IP; `Retry-After: 60` s). |
| `PEER_BUSY` | Wait for the in-progress peer operation to finish, then retry. |
| `PEER_SCOPE_DENIED` | Check the grant on the granting server (mutations require write access to every affected area; `transcoding: write` for remote transcoding; `updates: write` for `jellyfin`/`jellyfin-ffmpeg*` or `marketplace: write` for any Marketplace package update). If an inbound grant was revoked while the link was down, wait one 15-second health tick after connectivity returns for automatic reconciliation. Permanently local-only routes (see [Manage another server](#manage-another-server)) always return `PEER_SCOPE_DENIED`. |
| `PEER_ROUTE_UNCLASSIFIED` | Use a supported `/api/v1/` peer management endpoint or perform the action directly on the target server. |
| `PEER_UNAUTHORIZED` | Link or grant credentials were rejected; check link health, wait one health tick for offline grant reconciliation, and re-save or re-issue the grant (or re-pair if the link token is out of sync). |
| `PEER_NOT_FOUND` | Verify the link, grant, export, or mount ID still exists on the server and refresh **Cluster**. |
| `INVALID_REQUEST` | Check path/allowlist rules, port/CIDR format (including post-init `AF_PEER_TUNNEL_CIDR` drift), `PUBLIC_URL` HTTPS format (or a trusted proxy sending `X-Forwarded-Proto: http`), pairing SSRF rules (set `AF_PEER_ALLOW_PRIVATE_PAIRING_URLS=true` for private LAN/VLAN HTTPS pairing), or JSON parameters reported in `message` and retry. |
| `PAYLOAD_TOO_LARGE` | Reduce request payload size (public pairing requests cap at 4 KiB; admin grants/storage and tunnel endpoints cap at 8 KiB; admin transcode settings cap at 32 KiB; admin `pair`/`endpoint` routes cap at 2 MiB). All peer endpoints return structured `PeerError` JSON (`code: "PAYLOAD_TOO_LARGE"`, with `request_id`). |
| `UNSUPPORTED_MEDIA_TYPE` | Send `Content-Type: application/json` on JSON requests (optional-body `pairing-window`, `confirm`, and `grant-offer` routes accept an empty/whitespace body with defaults, and require `application/json` for non-empty payloads). All peer endpoints return structured `PeerError` JSON (`code: "UNSUPPORTED_MEDIA_TYPE"`, with `request_id`). |
| `PEER_CONFLICT` | A duplicate link name, export path, or mount target exists; a worker controller-holds-media bind target directory is non-empty; grant-epoch rewind after backup restore rejected a save; or enabling transcoding rolled back because Jellyfin reported a mismatched/missing `ffmpeg` path (for example, a competing systemd override or `--ffmpeg`/env setting). Inspect existing rows in **Cluster**, target directories on the worker, Jellyfin's `JELLYFIN_FFMPEG` environment, or grant state before retrying. |
| `TRANSCODE_APP_NOT_INSTALLED` | HTTP `409 Conflict` returned when enabling distributed transcoding for a registered app (`jellyfin` or `silo`) that is not installed on this host. Install the app first before toggling offloading on for it. |
| `LINK_DOWN`, `LINK_REVOKED` | Check the selected endpoint and the other server's **Cluster** page. Open the peer's **⋯** menu and choose **Remove link** (for revoked links) or **Revoke link** (for stale links) before pairing again. |
| `PEER_INTERNAL_ERROR` | Grep the reported `request_id` (shown in the **Cluster** banner, JSON body, and `X-Request-ID` response header) across both `sudo journalctl -u aetherflow-api` and `sudo journalctl -u aetherflow-runner`. |

### Common recovery runbooks

- **Expired confirmation with an active/down link on the initiator:** Revoke or remove the stale link on the initiating server before opening a new pairing window.
- **Removing an orphaned or `*_unowned` WireGuard peer:** Because `/etc/wireguard/afpeer0.conf` uses `SaveConfig = false`, running `wg set ... remove` leaves the `[Peer]` stanza on disk (causing `KEY_MISMATCH` and reboot resurrection). Inspect `aetherflow-api`/`aetherflow-runner` logs via `request_id`, revoke/remove the stale link in **Cluster**, remove the `[Peer]` block from `/etc/wireguard/afpeer0.conf` (keeping `0600 root:root` and `SaveConfig = false`), run `sudo bash -c 'wg syncconf afpeer0 <(wg-quick strip afpeer0)'`, and verify removal in `sudo wg show afpeer0` before re-pairing.
- **Resetting `afpeer0` identity (to change `AF_PEER_TUNNEL_CIDR`, `AF_PEER_WG_PORT`, or clear `TUNNEL_IP_CONFLICT`):** There is no built-in UI/CLI identity reset command. On the unlinked host:
  1. Close any open pairing windows (**Close window**), cancel pending pairing attempts, and revoke and remove all peer links in **Cluster**.
  2. Stop the API and tear down `afpeer0`: `sudo systemctl stop aetherflow-api.service && sudo systemctl disable --now wg-quick@afpeer0.service`.
  3. Remove `/etc/wireguard/afpeer0.conf` and `/etc/aetherflow/peers/afpeer0.key`. If this host previously exported peer media or transcode directories, delete `/etc/nfs.conf.d/aetherflow-peers.conf` and `/etc/systemd/system/nfs-server.service.d/20-aetherflow-peers.conf`, run `sudo systemctl daemon-reload`, and stop or restart `nfs-server.service`. Then clear stored identity and pairing state as `aetherflow` (never run `sqlite3` as `root`, which can leave root-owned `-wal`/`-shm` sidecars; install the `sqlite3` CLI package if absent, substitute `AF_DB_PATH` if overridden, and confirm `.sqlite*` files remain `aetherflow:aetherflow` before restarting):

     ```bash
     sudo -u aetherflow sqlite3 /var/lib/aetherflow/aetherflow.sqlite \
       'DELETE FROM peer_identity; DELETE FROM peer_pairing_windows; DELETE FROM peer_pairing_attempts;'
     ```

  4. Update `/etc/aetherflow/aetherflow.env` if changing CIDR/port, then restart both services: `sudo systemctl restart aetherflow-runner.service aetherflow-api.service`.
- **Manual cleanup of leftover transcode mounts and exports:** If an offline peer prevented remote teardown or a host crashed mid-cleanup:
  - **Worker:** Find managed units with `sudo af cluster diagnose <link>` and `sudo grep -lE 'AetherFlow-Peer-Purpose: (transcode|transcode-bind)' /etc/systemd/system/*.mount`. Stop each leftover unit (`sudo systemctl stop '<unit>'`, single-quoting names containing `\x2d`), delete those managed `.mount` files under `/etc/systemd/system/`, remove `/etc/systemd/system/af-transcode-worker.service.d/30-aetherflow-transcode-paths.conf` if no worker transcode mounts remain, and run `sudo systemctl daemon-reload`.
  - **Controller:** Delete `/etc/exports.d/aetherflow-peer-<link_id>-transcode.exports` and run `sudo exportfs -ra`.
- **Post-backup-restore reconciliation:** Immediately after restoring a SQLite backup on a clustered host, audit **Cluster** links and grants, re-revoke any link or grant that was revoked after the snapshot, verify `/etc/wireguard/afpeer0.conf` and `/etc/aetherflow/peers/` match restored links (re-pair or reset `afpeer0` identity on `KEY_MISMATCH`), re-save any grant that fails with `409 PEER_CONFLICT` after epoch rewind, and reconcile `/etc/exports.d/` and systemd `.mount` units.
- **Parity test failures or unexpected local transcode fallback:**
  - Run `sudo af cluster diagnose <link>` and confirm `af-transcode-worker.service` is active on `/run/aetherflow-transcode-worker/worker.sock`.
  - Confirm `aetherflow-api.service` restarted with `20-aetherflow-transcode.conf` and that `jellyfin.service`'s `10-aetherflow-sandbox.conf` includes directory `-/run/aetherflow-transcode` (on upgraded hosts, run `sudo af sandbox apply jellyfin && sudo systemctl restart jellyfin.service` once). Note that network-protocol inputs (such as IPTV/HTTP/RTSP streams) intentionally fall back locally (`RunLocal`) rather than running on network-isolated workers.
  - Check `jellyfin-ffmpeg` alignment and worker GPU/codec support per [Eligibility, version alignment, and failure behavior](#eligibility-version-alignment-and-failure-behavior).
  - Verify `AF_TRANSCODE_WORKER_MAX_JOBS` in `/etc/aetherflow-transcode/transcode.env` (controller auto-clamps to `effective_max_jobs`) and recover worker mounts after reboots or media-mount outages per [Dedicated transcode workers and reboot/link-flap recovery](#operational-limits-and-safeguards).

For general API, runner, Apache ingress, or host troubleshooting beyond Peer Clustering, see [Troubleshooting & FAQ](./troubleshooting.md).

## Security model

Peer clustering enforces layered transport, authentication, scope, and OS-isolation boundaries (see [Security Guide](security.md#peer-clustering--distributed-transcoding) and [Threat Model](threat_model.md) for implementation details):

- **Public pairing bootstrap (`POST /api/v1/peer-pairing/request`)**: Enforces 10-minute single-use windows, 6-digit code confirmation, 4 KiB / 5 req/min/IP limits, 300 s clock-skew checks, OS CA TLS, and DNS-pinned SSRF filtering (`AF_PEER_ALLOW_PRIVATE_PAIRING_URLS=true` opts into private LAN/VLAN HTTPS origins).
- **Dedicated tunnel & credential separation**: Peer control traffic stays pinned to `afpeer0` (`SO_BINDTODEVICE`, `<tunnel_ip>:9443`) using mode `0640` link/grant tokens under `/etc/aetherflow/peers/tokens/` (`afpeer0.key` and `pending/` remain `0600`).
- **Fail-closed authorization & sub-second revocation**: Grants start at `None` across 8 areas, local-only/unmapped routes fail closed (`PEER_SCOPE_DENIED` / `PEER_ROUTE_UNCLASSIFIED`), and revoking a grant or link cancels active WebSockets, HTTP proxy streams (`< 1 s`), and remote transcodes (`SIGKILL`).
- **Storage & worker isolation**: NFSv4.2 binds exclusively to `afpeer0` (`/etc/nfs.conf.d/aetherflow-peers.conf`), while `af-transcode-worker.service` (`User=jellyfin` or fallback `User=af-transcode`, `Group=af-transcode`, `PrivateNetwork=yes`, `SO_PEERCRED`) reads only secret-free `/etc/aetherflow-transcode/transcode.env`.

## Migrating from legacy master/worker clustering

Migration 26 permanently retires the legacy single-master cluster implementation (`CLUSTER_MODE`, `CLUSTER_PSK`, `CLUSTER_ALLOW_INSECURE_LOOPBACK`, `/api/v1/admin/cluster/*`, `/cluster/v1/*`, HTTP/2 gRPC `cluster.ClusterService` on `:50051`, and SQLite tables `cluster_nodes`, `cluster_enrollment_tokens`, and `cluster_commands`). See [Upgrading Guide — Migration 26](upgrading.md#migration-26-removal-of-legacy-masterworker-clustering).

1. **Before upgrading**: Create a WAL-safe backup via **Settings → Backups & restore** or `sudo af backup create` on every node in the legacy cluster.
2. **Upgrade each host**: Deploy v4.0.7 (`sudo af release deploy --channel stable` or **Settings → Updates**); Migration 26 runs automatically on first `aetherflow-api` startup.
3. **Clean up obsolete environment variables**: Remove legacy `CLUSTER_MODE`, `CLUSTER_PSK`, and `CLUSTER_ALLOW_INSECURE_LOOPBACK` entries from `/etc/aetherflow/aetherflow.env` (and any firewall rules previously opened only for TCP `50051`) and restart `aetherflow-api.service`.
4. **Re-pair servers as peers**: Follow [Pair two servers](#pair-two-servers) in **Cluster** (`/?tab=cluster`), then open each peer row's **⋯** menu and choose **Grants** to save explicit per-area permissions.

## Reference

- [Peer API reference](API.md#8-peer-clustering)
- [Peer clustering configuration](configuration.md#peer-clustering-and-api-logs)
- [Security guide](security.md#peer-clustering--distributed-transcoding)
- [Threat model](threat_model.md)
- [Upgrading guide (Migration 26)](upgrading.md#migration-26-removal-of-legacy-masterworker-clustering)
- [Admin CLI reference](rust-admin-cli.md#10-read-only-peer-clustering-diagnostics-af-cluster)
- [System architecture](architecture.md)
- [Peer clustering design specification](designs/peer-clustering.md)
