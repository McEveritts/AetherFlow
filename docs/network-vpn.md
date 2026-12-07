# Network: WireGuard, Tailscale, and Outline

The **Network** page (`?tab=network`) manages the host's native **client-access** WireGuard server (`wg0`), Tailscale node, local Outline VPN server (`af-outlinevpn.service`), external subdomain ingress settings, and network diagnostics/hardware inventory (by contrast, server-to-server clustering uses a separate WireGuard tunnel `afpeer0` managed under **Cluster** — see [Peer Clustering](./peer-clustering.md)). Install `wireguard`, `tailscale`, or `outlinevpn` from Marketplace first. AetherFlow keeps the web API (`af-api`) unprivileged; privileged VPN and ingress operations execute through `aetherflow-runner.service` over `/run/aetherflow/runner.sock`. Installers preserve existing node identities and start services without restarting an already active tunnel.

At the top of the page, the **Network summary** strip reports at-a-glance status across six clickable navigation-shortcut tiles (**WireGuard**, **WireGuard peers**, **Tailscale**, **Tailnet**, **Outline**, and **External access**; **Outline** is omitted when viewing a remote peer) — clicking any tile switches straight to its matching sub-tab, and `aria-current="true"` marks the primary tile for the currently open sub-tab. Below the strip are five sub-tabs locally with live counts when available: **WireGuard**, **Tailscale**, **Outline**, **External access**, and **Diagnostics** (four when viewing a remote peer). The page opens on **WireGuard** by default (or on **Tailscale** when WireGuard is not installed and Tailscale is available).

## WireGuard (`wg0`)

The **WireGuard** tab manages the client-access interface `wg0`, backed by `/etc/wireguard/wg0.conf` (distinct from the server-to-server `afpeer0` Peer Clustering interface). The section header pairs the interface status chip with contextual daemon lifecycle controls (**Restart daemon** / **Stop daemon** when active, or **Start daemon** when stopped) and the primary **Create peer** action. Below it, a facts panel shows the interface name, listen port, configured addresses, next client address, server public key (with a **Copy** action), daemon state, and cumulative **Traffic (all peers)** when peer transfer counters are reported.

Interface status reflects the kernel `UP` flag. In the **WireGuard peers** table (with text search and an **All / Connected / Idle / Never** status filter in the toolbar), each peer's **Status** is computed from its latest handshake: **Connected** (within 180 seconds), **Idle** (older handshake), or **Never connected** (no handshake yet). Peers without a configured name are shown as **Unnamed peer**. The API and UI report cumulative `transfer_rx` and `transfer_tx` byte counters only (shown as **Received** and **Sent**; per-interval transfer rates are not computed). Clicking a peer row opens the edit dialog, and each row's **⋯** menu offers **Edit peer**, **Copy public key**, and **Revoke peer**.

This panel manages incoming WireGuard client peers. Importing a commercial VPN provider configuration, routing individual applications through an outbound tunnel, and operating a kill switch are separate features outside this panel's scope.

### Enrolling and Managing Peers

> [!IMPORTANT]
> Disable `SaveConfig=true` in `/etc/wireguard/wg0.conf` before managing peers through AetherFlow; otherwise `wg-quick` can overwrite AetherFlow's edits when the interface stops.

1. Select **Create peer** on the **WireGuard** tab to generate a one-time client keypair or paste a public key generated on the client. Leave **Assigned client address** blank to allocate an unused IPv4 host address within `wg0`'s configured subnet (the Edit modal labels this field **Client addresses** and the table column is **Client IPs**). Peer names, tunnel addresses, endpoints, and keepalive intervals are editable; public keys are immutable.

   ![Step 1 — Click Create peer on the WireGuard tab to configure and enroll a new peer](assets/guides/network/01-wireguard-add-peer.png)

2. For generated keys, download the client configuration or scan its QR code immediately after enrollment. Specify a server endpoint reachable by the client, including the WireGuard UDP port. The form defaults to an IPv4 full tunnel (`0.0.0.0/0`); split-tunnel mode uses the configured networks. The generated client private key is returned once, held in browser memory for the handoff modal, and never persisted by the Network API. Closing the handoff discards it, and editing an existing peer cannot recover its private key.

   ![Step 2 — Scan the one-time WireGuard QR code or download the client configuration during handoff](assets/guides/network/02-wireguard-qr.png)

- Peer changes sync to the running interface (`wg syncconf`) first (rolling back runtime state while leaving `/etc/wireguard/wg0.conf` untouched if sync fails), then atomically write `/etc/wireguard/wg0.conf` with mode `0600` (rolling back both disk and runtime if writing fails).
- **Stopped-interface behavior**: The `af-runner` API allows editing `/etc/wireguard/wg0.conf` while `wg0` is stopped (changes take effect when the interface starts), whereas the dashboard UI disables **Create peer** until `wg0` reports status `"running"`.
- Existing interface hooks, pre-shared keys, administrator comments, and runtime-only peers are preserved. The API tags runtime-only peers with `"persistent": false`, and the **WireGuard peers** table displays an inline **Live only** badge next to the peer name so operators can identify runtime-only peers and persist them via an edit/save call.

### Installer Defaults

The WireGuard installer defaults to UDP port `51820` (overridable via `sudo af package install wireguard --port <port>` or direct root `sudo env AF_APP_PORT=<port> /opt/AetherFlow/current/packages/package/install/installpackage-wireguard`, since `af-runner` ignores caller shell `AF_APP_PORT`), configures subnet `10.66.66.0/24`, opens the configured UDP `ListenPort` on an active host firewall with tag `AetherFlow: wireguard` (updating it on port change and removing only tagged rules on uninstall), and creates a bootstrap client at `10.66.66.2` whose root-only client/key files remain on the host for compatibility. New dashboard-enrolled clients allocate unused addresses with the one-time handoff flow. Re-running the installer preserves existing keys and administrator settings.

## Tailscale

Open the **Tailscale** tab to manage the host's Tailscale node. Install `tailscale` from Marketplace (`AF_TAILSCALE_AUTHKEY` / `TAILSCALE_AUTHKEY` is honored only when invoking `/opt/AetherFlow/current/packages/package/install/installpackage-tailscale` directly as root via `sudo env` or when configured in `aetherflow-runner.service`'s environment; Marketplace UI and `af package install tailscale` do not forward caller shell authkeys across `runner.sock`).

Attention items (subnet routes awaiting approval, key expiry, logged-out state, or pending login/machine approval) appear as prominent warning callouts at the top of the **Tailscale** pane. Below them, the **This device** section header pairs contextual daemon lifecycle controls (**Restart daemon** / **Stop daemon** / **Start daemon**) with the node connection actions, and the facts panel displays the MagicDNS node name, tailnet name, all Tailscale IPs, MagicDNS status and suffix, Tailscale version, node key expiry (reported in consistent whole days remaining with a warning tone under 14 days and an expired state past expiry), and daemon state. Health warnings and operational errors appear as inline callouts.

1. **Connecting and node lifecycle**: The section header exposes a single state-appropriate connection action — **Connect** when stopped or awaiting login, **Disconnect** when running (stops Tailscale networking while retaining the local node login), or **Reauthenticate** when awaiting machine approval. Secondary actions (**Reauthenticate** when not the primary action, and **Log out** to remove the local node login) live in the **More Tailscale actions** menu. When interactive login is required, follow the validated `https://login.tailscale.com/a/…` link shown in the info notice; if device approval is enabled on your tailnet, approve the node in the Tailscale Admin Console.
2. **Routing — Subnet routes**: Current advertised routes are read back from `tailscaled`. When the runner reports `approved_routes`, each advertised CIDR is tagged **Approved** or **Awaiting approval in the admin console**. Enter a comma- or newline-separated CIDR list and click **Save advertised routes** (which appears alongside **Discard changes** when edited; otherwise the panel shows **Up to date**) to replace the advertised route set; submit an empty input (or `{"routes": []}` to `POST /api/v1/admin/network/tailscale/routes`) to clear all advertised routes. Advertising a route does not approve it—approve subnet routes and exit-node advertisements in the Tailscale Admin Console or tailnet ACL policy.
3. **Routing — Exit node and route acceptance**: Toggle **Accept routes from other nodes**, **Advertise this host as an exit node**, and **Allow LAN access when using an exit node** (disabled until an exit node is selected). Choose an exit node from the **Use exit node** selector, which lists **None (direct routing)**, every peer advertising `exit_node_option`, a **Custom: `<saved>`** entry preserved from the saved baseline if an IP outside the current peer list is configured, and **Other…**, which reveals a free-text **Exit node IP** input with client-side IP validation. **Save changes** and **Discard changes** appear when settings are modified (otherwise the panel shows **Up to date**). The runner validates the exit-node value strictly as an IP address (`IpAddr`) and rejects hostnames. Updating one preference preserves the others, and clearing subnet routes preserves exit-node advertisements.
4. **Tailnet devices** (**Tailscale mesh peers**): Lists peers sorted online-first with columns for **Node**, **Status** (`Online`, `Offline · <age>`, or `Key expired`), **IP**, **Connection** (`Direct` or `Relay (<region>)`), **OS**, **Exit node** (`In use` / `Available`), **RX**, and **TX**.

   ![Step 3 — Configure Tailscale advertised subnet routes, exit node, and routing preferences](assets/guides/network/03-tailscale.png)

## Outline

The **Outline** tab provides local-only access key management for the `outlinevpn` Marketplace package (`af-outlinevpn.service`, native Shadowbox). Because Outline credentials grant VPN access directly to the local host, the **Outline** summary tile and sub-tab are available only to local administrators and are never delegated to remote peers (peer requests to `/api/v1/admin/network/outline/*` return `403 PEER_ROUTE_FORBIDDEN`). On install, Outline automatically opens its configured Shadowsocks access-key port (`28442/tcp+udp` by default) in an active host firewall (`AetherFlow: outlinevpn`) while keeping the management API port (`28441/tcp`) closed unless opted in via `AF_OUTLINEVPN_EXPOSE_API=1`. See [AetherMarketplace — Outline VPN](./marketplace.md#outline-vpn) for package installation, ports, and `outlinectl` CLI details.

- **Server states**: When Outline VPN is not installed, the tab shows an empty state with an **Install from Marketplace** shortcut. When installed but stopped or missing its Manager configuration, a warning notice points to **Open in Services** (service start/stop/restart controls remain on the **Outline VPN** card in **Services**).
- **Server facts & Manager access**: When running, the facts grid shows **Server name**, **Version**, **Access key host** (`hostname:port`), **Default data limit**, **Metrics sharing**, **Created**, and **Daemon** state. All Outline transfer totals and data limits are displayed and edited in decimal units (`1 GB = 1,000,000,000 bytes`, matching Outline Manager) across the summary tile, server facts, key table, and edit form. Select **Outline Manager access** to copy or view the root-only Manager JSON for the official Outline Manager desktop app (closing the modal unmounts the secret, and each reveal is recorded in the audit log).
- **Access key management**: The **Access keys** (**Outline access keys**) panel includes a **Filter keys** search toolbar and lists every key's **Name** (unnamed keys display as `Key <id>`), **ID**, **Data used (30 days)** (with a usage bar when a limit is configured), **Data limit** (`No limit` or decimal GB/MB), and **Port**, without ever exposing key passwords or `ss://` URLs in list responses.
  - **Create access key**: Generates a new Shadowsocks key (with an optional name) and displays its one-time `ss://` access URL and QR code. Closing the modal clears the URL from memory and the DOM; later reveals require an explicit audited action.
  - **Edit, reveal, and revoke**: Select any key row to rename the key, set or clear a 30-day **Data limit (GB)** (decimal GB, accepting `.` or `,`; blank removes the limit; **Save changes** stays disabled until a field changes, and saving sends only changed fields), trigger an audited **Show access URL** reveal with QR code and copy action, or **Revoke key** through a confirmation dialog that immediately removes VPN access.

## External Access

The **External access** tab manages per-app subdomain routing and TLS via `GET /api/v1/admin/ingress/configs` and `PUT /api/v1/admin/ingress/apps/:appName`, updating SQLite `app_ingress_configs`, updating Apache2 Subdomain Gateway reverse-proxy vhosts, and running Certbot Subject Alternative Name (SAN) certificate synchronization (`af-certbot-sync`).

- The header facts row shows the configured **Base domain** (with a **Change in Settings** shortcut), the public/LAN routing pattern (`<app>.<domain>` / `<app>.aether.local`), live statuses for **Apache2 gateway** and **af-certbot-sync**, and the **Sync Let's Encrypt SANs** action.
- Detailed synchronization notes live in the **How external access works** disclosure.
- The **Applications** (**Application external access**) panel renders compact per-app rows with **Public** / **LAN only** and **TLS** chips, public domain inputs, External access and Automatic TLS switches, and clean **Up to date** status indicators (**Save external access** and **Discard changes** appear when a row has unsaved edits). Clicking **External access** on an app in **Services** or **Marketplace** deep-links straight to the **External access** tab filtered to that focused application (with a **Show all applications** action to clear the filter); Network sub-tab deep links use the `tab:<id>` prefix so app IDs such as `outline` or `wireguard` still resolve to their **External access** row.

## Diagnostics

The **Diagnostics** tab loads lazily when selected (fetching host hardware inventory and VPN diagnostics on demand):

- Select **WireGuard** or **Tailscale** in the **VPN diagnostic provider** segmented control and click **Run diagnostics** to inspect kernel/daemon checks (rendered in a panel as **Passed**, **Failed**, warning, or **Info** status rows).
- **Host network adapters** displays host NIC/link inventory fetched from `GET /api/v1/auth/system/hardware`.
- Sanitized daemon logs appear in the collapsible **Daemon log** disclosure panel whenever log output is returned.

## Recovery and API

Provider status distinguishes missing packages, stopped services, missing configuration, pending login/approval, and operational errors. When `aetherflow-runner.service` is unavailable, a single warning callout appears above the summary strip, VPN summary tiles (including **Outline**) and tab facts display `—`, VPN section headers report **Unavailable** instead of guessing installation state, daemon lifecycle actions are disabled, and peer tables report that data is unavailable while the runner is down. Diagnostics return bounded, sanitized service logs, IP forwarding status, and Tailscale connectivity checks. Service lifecycle actions (`start`, `stop`, `restart`) operate strictly on `wg-quick@wg0.service` and `tailscaled.service`.

All VPN endpoints live under `/api/v1/admin/network`, require an active administrator session, enforce CSRF validation on mutations, return structured `{ code, message }` errors, and set `Cache-Control: no-store` (see [API Reference](./API.md#6-network--mesh-vpn-apiv1adminnetwork)). The unified status response is cached for 3 seconds to avoid repeated runner/CLI calls across compatibility endpoints.

| Endpoint | Methods | Purpose |
| :--- | :--- | :--- |
| `/api/v1/admin/network/status` | `GET` | Both VPN providers and their peers |
| `/api/v1/admin/network/wireguard/peers` | `GET`, `POST` | List or enroll a persistent WireGuard peer |
| `/api/v1/admin/network/wireguard/peers/:key` | `PUT`, `DELETE` | Edit or remove a persistent WireGuard peer |
| `/api/v1/admin/network/wireguard/keygen` | `POST` | Generate a one-time client keypair |
| `/api/v1/admin/network/tailscale/status`, `/api/v1/admin/network/tailscale/peers` | `GET` | Compatibility inventory endpoints |
| `/api/v1/admin/network/tailscale/connect` | `POST` | Connect or reauthenticate the Tailscale node |
| `/api/v1/admin/network/tailscale/disconnect`, `/api/v1/admin/network/tailscale/logout` | `POST` | Disconnect or log out the Tailscale node |
| `/api/v1/admin/network/tailscale/routes` | `GET`, `POST` | Read preferences or replace advertised subnet routes (`{"routes": []}` clears) |
| `/api/v1/admin/network/tailscale/settings` | `POST` | Configure route acceptance, exit-node IP, and LAN access |
| `/api/v1/admin/network/:provider/service` | `POST` | Start, stop, or restart `wg-quick@wg0.service` or `tailscaled.service` |
| `/api/v1/admin/network/diagnostics?provider=wireguard\|tailscale` | `GET` | Bounded operational diagnostics |
| `/api/v1/admin/network/outline/status` | `GET` | Local Outline VPN installation, service, server metadata, and 30-day transfer summary (local admin only) |
| `/api/v1/admin/network/outline/keys` | `GET`, `POST` | List sanitized Outline access keys or create a key (returns one-time `access_url` on `201`) |
| `/api/v1/admin/network/outline/keys/:id` | `PUT`, `DELETE` | Rename/update 30-day data limit (`null` removes limit) or revoke an Outline access key |
| `/api/v1/admin/network/outline/keys/:id/access-url` | `POST` | Audited reveal of an existing Outline access key's `ss://` URL |
