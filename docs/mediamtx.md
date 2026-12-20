# MediaMTX (AetherFlow Managed)

MediaMTX is installed natively under `/opt/mediamtx` as the `af-mediamtx.service` systemd unit running as the unprivileged `mediamtx` system user.

## Ports & Network Exposure

By default, **every listener binds to `127.0.0.1`** and no host firewall ports are opened. External HLS playback is proxied through the AetherFlow Apache subdomain gateway (`https://mediamtx.<domain>`) for authenticated AetherFlow admin users, and `hlsAllowOrigins` is locked to `https://mediamtx.<domain>` (or empty `[]` if no base domain is configured) instead of `"*"`. AetherFlow also renders an internal vhost (`http://mediamtx.aether.local`) governed by AetherFlow's internal network policy (loopback, RFC1918 LAN, Tailscale/CGNAT `100.64.0.0/10`, and IPv6 ULA/link-local) without an AetherFlow login gate — see the `AF_MEDIAMTX_ANON_READ` scope note below.

| Protocol | Default Port | Default Bind | Override Env Var | Exposed Firewall Spec |
| :--- | :--- | :--- | :--- | :--- |
| HLS (gateway target) | `8501/tcp` | `127.0.0.1:8501` | `AF_APP_PORT` | Always loopback |
| Control API | `8502/tcp` | `127.0.0.1:8502` | `AF_MEDIAMTX_API_PORT` | Always loopback |
| RTSP (TCP transport only) | `8554/tcp` | `127.0.0.1:8554` | `AF_MEDIAMTX_RTSP_PORT` | `<port>/tcp` when `rtsp` in `AF_MEDIAMTX_EXPOSE` |
| RTMP | `1936/tcp` | `127.0.0.1:1936` | `AF_MEDIAMTX_RTMP_PORT` | `<port>/tcp` when `rtmp` in `AF_MEDIAMTX_EXPOSE` |
| SRT | `8890/udp` | `127.0.0.1:8890` | `AF_MEDIAMTX_SRT_PORT` | `<port>/udp` when `srt` in `AF_MEDIAMTX_EXPOSE` |
| WebRTC HTTP signaling | `8503/tcp` | `127.0.0.1:8503` (disabled by default) | `AF_MEDIAMTX_WEBRTC_HTTP_PORT` | Always loopback (see limitation below) |
| WebRTC ICE UDP | `8189/udp` | `127.0.0.1:8189` (disabled by default) | `AF_MEDIAMTX_WEBRTC_UDP_PORT` | `<port>/udp` when `webrtc` in `AF_MEDIAMTX_EXPOSE` |

Disabled by default (no listeners): `metrics`, `pprof`, `playback`, `moq`, RTSPS/RTMPS, and UDP RTP/RTCP (`rtspTransports: [tcp]`).

> **Expected HLS root `404`:** MediaMTX's HLS server serves streams at `https://mediamtx.<domain>/<stream>/` and `https://mediamtx.<domain>/<stream>/index.m3u8`. The root path `/` intentionally returns HTTP `404` when no stream is published at the empty path, so landing on `404` from the Marketplace "Open" link is expected behavior.

### Opting In to Network Exposure

All listener port settings (including `AF_APP_PORT`), `AF_MEDIAMTX_EXPOSE`, and `AF_MEDIAMTX_ANON_READ` persist in `/etc/mediamtx/mediamtx.env` (`0600`, `root:root`).

**Recommended (Marketplace runner-supported) workflow:**
1. Edit `/etc/mediamtx/mediamtx.env` and set `AF_MEDIAMTX_EXPOSE` to a comma-separated subset of `rtsp,rtmp,srt,webrtc` (or `AF_MEDIAMTX_EXPOSE=` to close all exposed ports).
2. Run **Update** (or **Reinstall**) for MediaMTX from the AetherFlow Marketplace UI.

**Direct CLI invocation (advanced / bypasses `af-runner`):**
```bash
sudo env AF_MEDIAMTX_EXPOSE=rtsp,rtmp,srt bash /opt/AetherFlow/current/packages/package/install/installpackage-mediamtx
```
Running the installer directly bypasses `af-runner` locks, ingress sync, and sandbox drop-in orchestration; prefer editing `/etc/mediamtx/mediamtx.env` and triggering Update from the UI. Direct runs automatically preserve the effective `AF_APP_PORT` and protocol ports persisted in `/etc/mediamtx/mediamtx.env`.

- Passing an explicit `AF_MEDIAMTX_EXPOSE` (including `AF_MEDIAMTX_EXPOSE=""`) replaces the persisted setting and reconciles host firewall rules via `af_firewall_sync_package_ports` (closing any ports no longer exposed).
- **Retained uninstalls:** Uninstalling with `DELETE_DATA=false` closes all MediaMTX firewall rules while retaining `/etc/mediamtx/mediamtx.env`. A subsequent fresh install without an explicit `AF_MEDIAMTX_EXPOSE` override will emit a progress warning naming any ports from the retained `mediamtx.env` before reopening them; pass `AF_MEDIAMTX_EXPOSE=""` to install loopback-only.
- **Cleartext protocol warning:** Exposing plain `rtsp`, `rtmp`, or `srt` directly to untrusted networks sends credentials in cleartext. Prefer a WireGuard VPN or SSH tunnel when publishing over the internet. If you need RTSPS/RTMPS with your own TLS certificates, note that AetherFlow reconciles managed listener and `*Encryption` keys (`rtspEncryption`, `rtmpEncryption`, `rtspsAddress`, `rtmpsAddress`) on every update, so either terminate TLS in front of loopback listeners with a TLS proxy (e.g. `stunnel`/HAProxy) or re-apply manual TLS overrides after updates.
- **WebRTC signaling limitation:** Even when `webrtc` is included in `AF_MEDIAMTX_EXPOSE`, only the ICE UDP media port (`8189/udp`) is bound on all interfaces and opened in the firewall. The WebRTC WHIP/WHEP HTTP signaling listener (`127.0.0.1:8503`) intentionally remains loopback-only because the AetherFlow gateway vhost routes to HLS (`127.0.0.1:8501`). Operators who need remote WebRTC signaling should front `127.0.0.1:8503` via an authenticated TLS reverse proxy or SSH/WireGuard tunnel.

## Authentication & Credentials

MediaMTX uses `authMethod: internal` with SHA-256 hashed passwords stored in `/etc/mediamtx/mediamtx.yml` (`0640`, `root:mediamtx`). Generated plaintext credentials are stored privately in `/etc/mediamtx/credentials` (`0600`, `root:root`) and preserved across updates/reinstalls:

- `publisher` (`MEDIAMTX_PUBLISHER_USER` / `MEDIAMTX_PUBLISHER_PASS`): **publish-only** on all paths from any IP (password required). Separated from read credentials so a leaked camera/OBS publish credential cannot read other streams.
- `viewer` (`MEDIAMTX_VIEWER_USER` / `MEDIAMTX_VIEWER_PASS`): **read and playback only** on all paths from any IP (password required). Use this account for remote viewers on exposed protocols or when `AF_MEDIAMTX_ANON_READ=0`.
- `any` (anonymous, enabled by default via `AF_MEDIAMTX_ANON_READ=1`): `read` and `playback` **only** from `127.0.0.1` and `::1`. No anonymous publishing is permitted anywhere.
- `admin` (`MEDIAMTX_ADMIN_USER` / `MEDIAMTX_ADMIN_PASS`): `api`, `metrics`, and `pprof` **only** from `127.0.0.1` and `::1` (password required).

> **Important access scope for `AF_MEDIAMTX_ANON_READ=1` (default):** Because the loopback `any` rule accepts unauthenticated reads from `127.0.0.1` and `::1` (and Apache proxies from `127.0.0.1` to MediaMTX), **every AetherFlow admin authenticated to the external gateway, every local process on the host, AND any client allowed by the internal `mediamtx.aether.local` vhost policy** (RFC1918 LAN, Tailscale/CGNAT `100.64.0.0/10`, and private/link-local ranges per AetherFlow's internal network policy) can read every stream without per-stream login.
>
> **Trade-off when setting `AF_MEDIAMTX_ANON_READ=0`:** Setting `AF_MEDIAMTX_ANON_READ=0` in `/etc/mediamtx/mediamtx.env` and running Update removes the loopback `any` rule so every reader must authenticate with `viewer` or a custom `authInternalUsers` account. **This disables browser/gateway HLS playback through the external AetherFlow gateway (`https://mediamtx.<domain>`)**, because the external gateway strips the `Authorization` header before proxying to MediaMTX (browsers will receive a 401 loop). Direct/loopback clients (RTSP, RTMP, SRT, direct loopback HTTP) and internal `mediamtx.aether.local` clients authenticating with credentials still work. The installer prints this warning whenever `AF_MEDIAMTX_ANON_READ=0` is active.

### Publish & Playback URL Examples

Read the generated passwords from `/etc/mediamtx/credentials` (as root):

- **RTSP publish (TCP):** `rtsp://publisher:<PUBLISHER_PASS>@<host>:8554/<stream>`
- **RTSP read (TCP):** `rtsp://viewer:<VIEWER_PASS>@<host>:8554/<stream>`
- **RTMP publish:** `rtmp://<host>:1936/<stream>?user=publisher&pass=<PUBLISHER_PASS>`
- **RTMP read:** `rtmp://<host>:1936/<stream>?user=viewer&pass=<VIEWER_PASS>`
- **SRT publish:** `srt://<host>:8890?streamid=publish:<stream>:publisher:<PUBLISHER_PASS>&pkt_size=1316`
- **SRT read:** `srt://<host>:8890?streamid=read:<stream>:viewer:<VIEWER_PASS>`
- **HLS playback (via AetherFlow gateway, requires `AF_MEDIAMTX_ANON_READ=1`):** `https://mediamtx.<domain>/<stream>/index.m3u8` (or `https://mediamtx.<domain>/<stream>/` for the built-in web player)

## Recordings & Backups

- **Managed default `recordPath`:** When `pathDefaults.recordPath` is not set by the operator, AetherFlow configures `pathDefaults.recordPath: /var/lib/mediamtx/recordings/%path/%Y-%m-%d_%H-%M-%S-%f_%z` (matching upstream's default relative to `WorkingDirectory=/var/lib/mediamtx`). Any operator-configured `pathDefaults.recordPath` or `paths.<name>.recordPath` is preserved across updates.
- **Keep `recordPath` under `/var/lib/mediamtx/recordings`:**
  - **Snapshot exclusion:** MediaMTX update backups under `/opt` back up only the binary, systemd unit, and `/etc/mediamtx` configuration (keeping at most 1 backup) and never copy `/var/lib/mediamtx`. The Marketplace runner's snapshot policy excludes **only** `/var/lib/mediamtx/recordings` as bulk payload; setting `recordPath` elsewhere under `/var/lib/mediamtx` (for example `./rec/%path/...`) causes recordings to be snapshotted and can trigger the 2 GiB update snapshot limit. The installer warns whenever a configured `recordPath` resolves under `/var/lib/mediamtx` outside `/var/lib/mediamtx/recordings`.
  - **Sandbox write path:** `af-mediamtx.service` runs with `ProtectSystem=strict` and `ReadWritePaths=/var/lib/mediamtx`. Pointing `recordPath` at another mount or directory (such as `/srv/...`, `/mnt/...`, or `/home/...`) will pass `--validate-conf` but fail to write segments at runtime (the installer emits a warning). If you need recordings on a separate disk, add a systemd drop-in extending `ReadWritePaths=` (for example `/etc/systemd/system/af-mediamtx.service.d/recordings.conf` with `[Service]` and `ReadWritePaths=/mnt/recordings`), then run `systemctl daemon-reload` and restart `af-mediamtx`.

## Operator Configuration Preservation & Hardening Notes

- Edit `paths:`, `pathDefaults:`, or other non-listener settings in `/etc/mediamtx/mediamtx.yml`. Updates use PyYAML (`python3-yaml`) to reconcile only AetherFlow-owned listener, exposure, CORS, and managed authentication keys while preserving your paths, path defaults, custom named users, and other settings.
- **Managed account names (`publisher`, `viewer`, `admin`):** AetherFlow owns these three `authInternalUsers` account names (and the loopback `any` entry). Use distinct custom usernames for operator-specific rules; if an operator-modified or duplicate entry under `publisher`, `viewer`, or `admin` is encountered during an update, it is replaced with the AetherFlow-managed definition and a warning naming the replaced account is logged.
- **Legacy per-path credentials refused (fail-closed) & access-model limits:** MediaMTX v1.22+ cannot combine legacy per-path auth keys (`publishUser`, `publishPass`, `publishIPs`, `readUser`, `readPass`, `readIPs`) with `authInternalUsers`. Per-path exclusive restrictions (blocking `publisher` or `viewer` from a specific path, or replacing the managed accounts via `authInternalUsers`) are **not supported** under AetherFlow-managed authentication because MediaMTX evaluates `authInternalUsers` with OR semantics and AetherFlow always reconciles global `publisher` (publish all paths) and `viewer` (read/playback all paths) entries. If any non-empty legacy per-path auth or IP restriction key is present in `pathDefaults` or `paths.*`, the update fails closed **before stopping the running service**. What **is** supported: (1) setting `AF_MEDIAMTX_ANON_READ=0` in `/etc/mediamtx/mediamtx.env` to require authentication for all readers (noting the external gateway HLS trade-off above), and (2) adding custom distinct-username `authInternalUsers` entries to issue least-privilege per-client credentials (for example a camera-specific publish password) without sharing the global passwords. For strict per-path isolation, run an unmanaged MediaMTX instance or enforce path-level access at an external proxy/network boundary.
- **YAML round-trip behavior:** PyYAML strips YAML comments on update. Deprecated top-level upstream alias keys that conflict with AetherFlow-managed listener/CORS/auth keys (such as `webrtcDisable`, `webrtcICETCPMuxAddress`, `externalAuthenticationURL`, `*Disable`, `protocols`, `encryption`, `authMethods`) as well as custom `user: any` entries are automatically stripped with a warning.
- **Post-start socket audit:** After startup readiness, the installer audits listening TCP sockets across the service cgroup strictly against configured ports and exposure rules. For MediaMTX's `MainPID` UDP sockets, the audit enforces loopback-unless-exposed on managed UDP ports (`SRT` and `WebRTC ICE`), derives an explicit allow-list from the effective `/etc/mediamtx/mediamtx.yml` (`rtspUDPSourcePortRange`, UDP/RTP `source` URLs, `rtpSDP`, `multicastIPRange`/`multicast*Port`, `rtspTransport: multicast`, and other non-managed explicit `*Address`/`*Port` keys), rejects known upstream default UDP listener ports even when `/proc/sys/net/ipv4/ip_local_port_range` has been widened, and rejects any other non-loopback UDP socket outside the kernel's ephemeral port range (`/proc/sys/net/ipv4/ip_local_port_range`). **Residual limitation:** outbound/client UDP sockets allocated inside the kernel's ephemeral port range (such as gortsplib RTSP camera-pull RTP/RTCP pairs, DNS, or WebRTC ICE candidates) cannot be distinguished from UDP listeners on Linux `ss -lunp`, so an unexpected UDP listener on an unlisted port inside the ephemeral range will not be flagged (and child `runOn*` UDP sockets are not audited). Ports covered by your own configuration (for example `rtspUDPSourcePortRange` or other explicit `*Port`/`*Address` keys) are exempt from the UDP audit by design, so a very broad operator range (such as `[1024, 65535]`) effectively disables the UDP audit for the ports it covers; keep such ranges narrow.
- **Sandbox effects on `runOn*` hooks and capture devices:** The systemd unit enforces `ProtectSystem=strict`, `ReadWritePaths=/var/lib/mediamtx`, `PrivateDevices=yes`, `ProtectProc=invisible`, `ProcSubset=pid`, `RestrictNamespaces=yes`, `SystemCallArchitectures=native`, `RestrictAddressFamilies=AF_UNIX AF_INET AF_INET6 AF_NETLINK`, and `MemoryDenyWriteExecute=yes`.
  - **`runOn*` hooks (`runOnInit`, `runOnDemand`, `runOnReady`, `runOnConnect`, etc.):** Hook commands inherit the full unit sandbox. In particular, `MemoryDenyWriteExecute=yes` prevents writable+executable memory mappings, so **JIT runtimes (Node.js, Java, V8/Wasm, PyPy, etc.) will fail** inside `runOn*` hooks; prefer native/non-JIT executables (`ffmpeg`, POSIX shell, Python) or relax the relevant directives via a systemd drop-in if a JIT helper is required.
  - **Hardware capture devices:** `PrivateDevices=yes` hides `/dev/video*` (V4L2 / Raspberry Pi cameras); if you need direct host capture devices, add a systemd drop-in override for `af-mediamtx.service`.
