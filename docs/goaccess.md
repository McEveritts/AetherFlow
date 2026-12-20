# GoAccess (AetherFlow Marketplace)

GoAccess provides real-time web analytics for AetherFlow's Apache subdomain gateway access logs (`/var/log/apache2/other_vhosts_access.log`, `vhost_combined` -> GoAccess `VCOMBINED`).

## Architecture & Ports

- **HTTP report backend vhost**: `127.0.0.1:8510` (configurable via `AF_APP_PORT`), served by the shared Apache2 instance via `/etc/apache2/conf-available/aetherflow-goaccess-listen.conf` and `/etc/apache2/sites-available/aetherflow-goaccess-backend.conf`. Serves only `/`, `/index.html`, `/af-ws.js` (in automatic WebSocket mode), and proxies `/ws` to GoAccess's loopback WebSocket server. Directory listings and all other paths are denied, and backend vhost access logging is sent to `/dev/null` so gateway requests are not double-counted.
- **WebSocket listener**: `127.0.0.1:8511` (configurable via `AF_GOACCESS_WS_PORT`), bound strictly to loopback by `af-goaccess.service` and proxied through `/ws`.
- **Gateway access**: Exposed behind AetherFlow's Apache gateway at `goaccess.aether.local` (internal LAN access; platform-level internal vhost policy applies) and optionally externally at `goaccess.<base-domain>` or a custom `public_domain` when external access is enabled, with AetherFlow authentication enforced (`requires_external_app_auth`). No public firewall ports are opened.

## Security, Privacy & Read-Only Log Access

- Runs as dedicated unprivileged system user `af-goaccess` with `SupplementaryGroups=adm` (for read-only DAC access to `root:adm 0640` Apache logs).
- Hardened systemd sandbox (`ProtectSystem=strict`, `ProtectHome=true`, `NoNewPrivileges=yes`, empty `CapabilityBoundingSet=`/`AmbientCapabilities=`, `PrivateTmp=yes`, `PrivateDevices=yes`, `StandardInput=null`).
- **Scoped log visibility**: `TemporaryFileSystem=/var/log:ro`, `BindReadOnlyPaths=/var/log/apache2`, and `InaccessiblePaths=-/run/log/journal -/var/log/journal` hide unrelated host logs (`/var/log/auth.log`, `/var/log/syslog`, journal) while allowing read-only access to `/var/log/apache2`. `af-goaccess` cannot modify or truncate Apache logs.
- **Directory ownership & report readability**:
  - `/var/lib/goaccess` is owned `root:root` (`0755`), preventing `af-goaccess` from swapping `db/`, `html/`, `af-ws.js`, or `.af-version`.
  - `/var/lib/goaccess/db` is private `0700` to `af-goaccess:af-goaccess`.
  - `/var/lib/goaccess/html` is `2750 af-goaccess:www-data` with a POSIX default ACL (when supported by `setfacl`/filesystem) and a `20-aetherflow-goaccess.conf` systemd drop-in (`UMask=0027`, `ProtectHome=true`, `ReadWritePaths=/var/lib/goaccess/db /var/lib/goaccess/html`) so Apache (`www-data`) can always read newly written `index.html` files even when `af-runner`'s `10-aetherflow-sandbox.conf` sets `UMask=0077`.
- **Privacy & retention defaults**:
  - `--no-query-string` is **enabled by default** (`AF_GOACCESS_NO_QUERY_STRING=1`) so query-string parameters on request paths (`%r`, e.g. `?api_key=`, `?token=`, OAuth parameters) are stripped before parsing and persistence.
  - `--ignore-panel=REFERRERS --ignore-panel=KEYPHRASES` are **enabled by default** (`AF_GOACCESS_REFERRERS=0`) because GoAccess's `--no-query-string` does not strip query strings from `Referer` headers (`%R`). Opting in via `AF_GOACCESS_REFERRERS=1` will store and publish full Referer URLs (including any query-string tokens) in `/var/lib/goaccess/db` and the dashboard.
  - `--anonymize-ip` is **enabled by default** (`AF_GOACCESS_ANONYMIZE_IP=1`). **Note on GoAccess upstream behavior**: `--anonymize-ip` anonymizes visitor IPs when rendering HTML reports and WebSocket output; GoAccess's internal on-disk persistence database (`/var/lib/goaccess/db`, private `0700` to `af-goaccess`) still stores raw IP keys internally.
  - `--keep-last=90` is **enabled by default** (`AF_GOACCESS_KEEP_LAST=90`) to bound on-disk database retention and memory usage.
  - `--exclude-ip=127.0.0.1 --exclude-ip=::1` (`AF_GOACCESS_EXCLUDE_LOOPBACK=1`) and `CustomLog /dev/null combined` on the backend vhost avoid double-counting loopback proxy traffic. **Local tunnel / proxy note**: Apache's `vhost_combined` format logs `%h` (the TCP peer address, which `mod_remoteip` does not alter); if Apache is fronted by a local reverse proxy or tunnel such as `tailscale serve`/Funnel or `cloudflared`, external traffic is logged as `127.0.0.1`/`::1` and will be excluded until you set `AF_GOACCESS_EXCLUDE_LOOPBACK=0`.

## WebSocket Live View & Origin Enforcement

- **Automatic mode (default)**: Works across internal (`http://goaccess.aether.local`), external HTTPS (`https://goaccess.<base-domain>`), custom `public_domain`, and TLS-off deployments without reinstalling.
  - `/af-ws.js` (loaded via `--html-custom-js=/af-ws.js`) sets `window.connection.url` from the browser's active `window.location` (`ws://` or `wss://` + host + explicit port + `/ws`).
  - Apache `<Location /ws>` enforces `Require expr` so `Origin` must be present and match the exact `scheme://host` forwarded by the AetherFlow gateway (`X-Forwarded-Proto` + `X-Forwarded-Host`, or `Host` / `REQUEST_SCHEME`), then normalizes `Origin` to `http://127.0.0.1:<AF_APP_PORT>` for GoAccess's `--origin=http://127.0.0.1:<AF_APP_PORT>` check.
  - **Trusted-proxy dependency**: Automatic external HTTPS Origin enforcement relies on the AetherFlow gateway trusting loopback Apache and forwarding canonical `X-Forwarded-Proto` / `X-Forwarded-Host` headers. If an operator sets `TRUST_PROXY_HEADERS=0` or removes loopback from `TRUSTED_PROXIES`, the gateway forwards `X-Forwarded-Proto: http` for HTTPS requests and the external WebSocket live view fails closed with `403 Forbidden`.
- **Explicit override mode**: `AF_GOACCESS_WS_URL` and `AF_GOACCESS_ORIGIN` can be configured independently (set either to `auto` to return it to automatic mode):
  - Setting `AF_GOACCESS_WS_URL` (must include an explicit port `1-65535` without leading zeros, e.g. `wss://goaccess.example.com:443/ws`) disables `/af-ws.js` and passes that URL to GoAccess `--ws-url`. If `AF_GOACCESS_ORIGIN` is unset, Apache retains the automatic forwarded-host Origin check.
  - Setting `AF_GOACCESS_ORIGIN` (e.g. `https://goaccess.example.com`) enforces that exact configured Origin at both Apache `<Location /ws>` and GoAccess `--origin`.
- **Ubuntu 22.04 (`goaccess 1.5.5`) limitation**: On GoAccess `>= 1.7` (Debian 12/13, Ubuntu 24.04), `--ping-interval=60` is passed automatically to keep WebSocket connections alive across proxy idle timeouts and reconnect automatically. GoAccess `1.5.5` (Ubuntu 22.04) does not support `--ping-interval` or client auto-reconnect; idle live views will disconnect after Apache's timeout until the page is refreshed.

## Environment Overrides

Persisted in `/etc/goaccess/aetherflow.env` (root-owned `0640`; distro-owned files under `/etc/goaccess` are untouched) and preserved across updates and reinstalls:

- `AF_APP_PORT` (default `8510`, persisted as `AF_GOACCESS_HTTP_PORT`): Apache loopback HTTP port (`1024-65535`, no leading zeros).
- `AF_GOACCESS_WS_PORT` (default `8511`): GoAccess loopback WebSocket port (`1024-65535`, no leading zeros, distinct from `AF_APP_PORT`).
- `AF_GOACCESS_LOG_FILE` (default `/var/log/apache2/other_vhosts_access.log`): Must be an existing, non-symlink regular file strictly inside `/var/log/apache2` without `%`, whitespace, control characters, or shell metacharacters.
- `AF_GOACCESS_ANONYMIZE_IP` (default `1`): `1` to pass `--anonymize-ip`, `0` to disable.
- `AF_GOACCESS_NO_QUERY_STRING` (default `1`): `1` to pass `--no-query-string`, `0` to include request query strings.
- `AF_GOACCESS_REFERRERS` (default `0`): `0` to suppress the `REFERRERS` and `KEYPHRASES` panels (`--ignore-panel=REFERRERS --ignore-panel=KEYPHRASES`), `1` to enable them.
- `AF_GOACCESS_EXCLUDE_LOOPBACK` (default `1`): `1` to pass `--exclude-ip=127.0.0.1 --exclude-ip=::1`, `0` to include loopback peer hits (needed when Apache is fronted by a local tunnel/proxy such as `tailscale serve` or `cloudflared`).
- `AF_GOACCESS_KEEP_LAST` (default `90`): Number of days to retain via `--keep-last=<N>` (`1-3650`, or `0` to disable pruning).
- `AF_GOACCESS_WS_URL` (default automatic): Explicit WebSocket URL override with port (e.g. `wss://goaccess.example.com:443/ws`), or `auto`.
- `AF_GOACCESS_ORIGIN` (default automatic): Explicit allowed WebSocket Origin override (e.g. `https://goaccess.example.com`), or `auto`.

Install-time only (not persisted):
- `AF_READINESS_ATTEMPTS` (default `180`, max `600`): Maximum seconds to wait for GoAccess to finish DB restore + initial log parse and bind its WebSocket listener (installer still fails fast if `af-goaccess.service` enters `failed`/`inactive` or restarts).

## Log Rotation & Persistence

- GoAccess persists state to `/var/lib/goaccess/db` via `--persist --restore --db-path=/var/lib/goaccess/db` **only** on graceful `SIGTERM` shutdown (`TimeoutStopSec=120`); there is no periodic in-process flush upstream.
- Global Apache logging and `/etc/logrotate.d/apache2` are never modified. GoAccess natively detects rotated/truncated logs by path, inode, and leading-byte snippet in `perform_tail_follow()`, and `Restart=on-failure` (`RestartSec=5`) recovers if `logrotate` briefly unlinks the log during rename/create.
- **Daily persistence checkpoint**: `af-goaccess-checkpoint.timer` (`OnCalendar=*-*-* 02:30:00`, `RandomizedDelaySec=10m`, `Persistent=true`) runs `af-goaccess-checkpoint.service` (`After=af-goaccess.service logrotate.service`, `systemctl try-restart af-goaccess.service`) after the distro `logrotate.timer` window (`00:00` + up to 1h randomized delay) to flush in-memory analytics cleanly to disk once a day.
- **Durability trade-off**: Because GoAccess only writes its database on clean stop, analytics accumulated since the last clean stop or daily checkpoint for already-rotated log files can be lost after an unclean exit (crash, OOM kill, power loss, or `SIGKILL`).

## Uninstall, Rollback & Data Retention

- Default uninstall (`DELETE_DATA=false`): Stops and removes `af-goaccess.service`, `af-goaccess-checkpoint.{timer,service}` (and any legacy `af-goaccess-rotate` units), removes `/etc/apache2/sites-available/aetherflow-goaccess-backend.conf` and the listener conf, reloads Apache (continuing safely if an unrelated vhost causes `configtest` to fail), runs `apt-get remove goaccess` only if AetherFlow installed the `goaccess` APT package (and clears `.af-apt-owned` once `goaccess` is removed/absent so a later operator-installed package is never removed), removes `/var/lib/goaccess/.af-version` and `/install/.goaccess.lock`, and retains `/var/lib/goaccess` and `/etc/goaccess/aetherflow.env`.
- Full purge (`DELETE_DATA=true`): Removes `/etc/goaccess/aetherflow.env`, runs `apt-get purge goaccess` (only if AetherFlow installed it), removes `/var/lib/goaccess` and the `af-goaccess` system user.
- **Shared Apache rollback behavior**: Apache2 is a shared host service. On a failed fresh install, GoAccess restores/removes its own Apache vhost/listen configs and restarts Apache if it was previously active and died during reload, but if Apache2 was newly installed, enabled, or had shared modules (`proxy*`, `headers`, `alias`) enabled during the attempt, Apache2 remains installed and enabled.
- Apache logs under `/var/log/apache2` and unrelated Apache vhosts (including any operator-authored `/etc/apache2/sites-available/goaccess.conf`) are never modified or deleted.
