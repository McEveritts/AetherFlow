# Troubleshooting & FAQ

This guide covers diagnosing and resolving common operational issues in **AetherFlow v4.0.7**. See also [Operational Runbook](./RUNBOOK.md), [Configuration Reference](./configuration.md), [Security Guide](./security.md), [Self-Update Lifecycle](./self-update.md), and [Native McBrowser](./mcbrowser.md).

---

## Where to Look First

### 1. Systemd Service Journals

AetherFlow runs two core `systemd` units (`aetherflow-api.service` and `aetherflow-runner.service`), plus dynamic transient units named `aetherflow-self-update-<command>-<channel>-<8hex>.service` during self-updates and `af-transcode-worker.service` on hosts enabled as distributed Jellyfin transcode workers:

```bash
sudo systemctl status aetherflow-runner aetherflow-api
sudo journalctl -u aetherflow-api -u aetherflow-runner -n 100 --no-pager
sudo journalctl -u 'aetherflow-self-update-*' -n 100 --no-pager
# Optional (Peer Clustering transcode workers only):
sudo systemctl status af-transcode-worker.service
```

> [!TIP]
> Pass `-f` to `journalctl` to stream logs in real time while reproducing an issue. In `v4.0.3`, the startup line `AetherFlow Rust backend starting` logs a hardcoded `version="4.0.0"`; check `sudo af release status` and `/health/ready` (`"version"`) to confirm the active release.

### 2. Application, Package & Deployment Logs

Marketplace installation/removal logs, self-healing logs, and release deployment logs live under `/var/log/aetherflow/`:

```bash
ls -la /var/log/aetherflow/
# Inspect package installation, removal, or deployment logs:
sudo tail -n 100 /var/log/aetherflow/install-<package>.log
sudo tail -n 100 /var/log/aetherflow/remove-<package>.log
sudo tail -n 100 /var/log/aetherflow/deploy.log
```

### 3. Release & Recovery State (`af release status`)

Inspect the active `/opt/AetherFlow/current` symlink, live SQLite database path, and `.recovery_state.json` journal:

```bash
sudo af release status
curl -s http://127.0.0.1:8080/health/ready | jq
```

---

## Common Issues

### 1. Dashboard Displays "System Offline" or WebSocket Reconnect Loops

**Symptom**: The web UI loads, but telemetry widgets pause or display offline indicators.

**Cause**: `aetherflow-api.service` is stopped, Apache2 WebSocket proxy modules (`proxy_wstunnel`) are disabled, `BIND_ADDR` does not match the Apache reverse proxy target, the `Host` header is rejected by `ALLOWED_HOSTS`, the browser WebSocket `Origin` is omitted from `ALLOWED_CORS_ORIGIN`, or the server is behind Cloudflare and Apache does not know the visitor's real address.

**Resolution**:

1. Verify `aetherflow-api` is listening (bare `aetherflow-api` defaults to `0.0.0.0:8080`; `AetherFlow-Setup` configures `BIND_ADDR=127.0.0.1` and `PORT=8080` behind Apache2) and confirm Apache2 WebSocket proxying (`proxy_wstunnel`) is enabled:
   ```bash
   sudo ss -tulpn | grep 8080
   sudo apache2ctl -M | grep proxy_wstunnel || sudo a2enmod proxy_wstunnel && sudo systemctl reload apache2
   ```
2. Check `/etc/aetherflow/aetherflow.env` and verify `ALLOWED_HOSTS` includes the domain or non-loopback LAN/public IP you are visiting (`host_validation_middleware` rejects unlisted hostnames and non-loopback IP literals with `400 INVALID_HOST`), and add custom frontend origins to `ALLOWED_CORS_ORIGIN` if proxying behind a non-default origin, then restart:
   ```bash
   sudo systemctl restart aetherflow-api
   ```
3. If the server is behind Cloudflare and `/api/v1/auth/ws` answers `403 WS_IP_MISMATCH`, Apache passes on changing Cloudflare addresses instead of the visitor's. New installs set this up. On a server installed before that, copy [`setup/templates/cloudflare-remoteip.conf.template`](../setup/templates/cloudflare-remoteip.conf.template) to `/etc/apache2/conf-available/cloudflare-remoteip.conf`, then run:
   ```bash
   sudo a2enmod remoteip && sudo a2enconf cloudflare-remoteip
   sudo apache2ctl configtest && sudo systemctl reload apache2
   ```

### 2. Service Control or Package Installation Fails with Runner IPC Error

**Symptom**: Starting/restarting a service or installing an app from Marketplace returns a runner socket error (`ExitCode = 3` in `af`).

**Cause**: `aetherflow-runner.service` is stopped or `/run/aetherflow/runner.sock` permissions do not match `0660 root:aetherflow`.

**Resolution**:

```bash
sudo systemctl restart aetherflow-runner
ls -l /run/aetherflow/runner.sock
# Expected: srw-rw---- 1 root aetherflow ... /run/aetherflow/runner.sock
```

### 3. Self-Update Blocked by Unfinished Recovery Journal

**Symptom**: Starting a system update reports that a previous post-swap deployment was interrupted and requires rollback.

**Cause**: The native `af-release` guard intentionally refuses to overwrite `.previous_release` (`/opt/AetherFlow/releases/.previous_release`, the `0644` regular file storing the prior release slot path; `af-release` fails closed if it is a symlink) if an earlier update stopped after swapping `/opt/AetherFlow/current`. See [Self-Update Lifecycle](./self-update.md).

**Resolution**:

Run a rollback to restore the previous known-good release and verify database integrity before deploying again:

```bash
sudo af release rollback --local
sudo af release status
```

### 4. `AES_MASTER_KEY` Validation Error on Startup

**Symptom**: `aetherflow-api.service` fails to start with an invalid `AES_MASTER_KEY` length error.

**Cause**: `AES_MASTER_KEY` in `/etc/aetherflow/aetherflow.env` must represent 32 bytes (256 bits) of key material encoded as a 64-character hexadecimal string, a Base64-encoded 32-byte key, or a raw 32-byte ASCII string.

**Resolution**:

```bash
openssl rand -hex 32
```

Set `AES_MASTER_KEY=<64-hex-value>` (or a 32-byte `openssl rand -base64 32` value) in `/etc/aetherflow/aetherflow.env` and restart `aetherflow-api`.

> [!CAUTION]
> Rotating `AES_MASTER_KEY` invalidates **all** `enc:v1:` secrets, including AI provider keys (**Settings → FlowAI**), enrolled 2FA secrets (`users.totp_secret` — which can lock out TOTP-enrolled accounts until reset), streaming server API keys (`streaming_servers.api_key`), notification channel configurations (`notification_channels.config`), `/var/lib/aetherflow/.master.creds`, and SQLite `system_config.master_credentials`. Back up the previous key before rotating and re-enter affected credentials afterward.

### 5. `readonly database` or McBrowser Storage Permission Errors

**Symptom**: Authenticated writes or McBrowser uploads fail with permission or read-only filesystem errors ([Native McBrowser](./mcbrowser.md) · [Configuration Reference](./configuration.md)).

**Cause**: `aetherflow-api.service` runs under `ProtectSystem=strict`. The unit pre-configures `ReadWritePaths` for `/var/lib/aetherflow`, `/var/log/aetherflow`, `/run/aetherflow`, and optional mounts `-/srv`, `-/mnt`, `-/media`, `-/data`, and `-/opt/AetherFlow/backend/data`. Any custom `AF_DB_PATH`, `AF_MCBROWSER_ROOT`, `AETHERFLOW_BACKUP_DIR`, or `AETHERFLOW_UPLOAD_DIR` outside those paths must be owned by `aetherflow:aetherflow` and added to `ReadWritePaths`.

**Resolution**:

1. Keep data in `/var/lib/aetherflow` (`StateDirectory=aetherflow`) or under one of the pre-configured paths, or add custom paths via `sudo systemctl edit aetherflow-api.service`:
   ```ini
   [Service]
   ReadWritePaths=/var/lib/aetherflow /your/custom/path
   ```
2. Reload and restart:
   ```bash
   sudo systemctl daemon-reload
   sudo systemctl restart aetherflow-api
   ```

### 6. APT / `dpkg` Lock Contention During Package Installation

**Symptom**: A Marketplace installation waits or fails because another package manager process holds `/var/lib/dpkg/lock-frontend`.

**Cause**: Unattended OS upgrades or a concurrent manual `apt` command is running.

**Resolution**:

AetherFlow serializes Marketplace operations behind `/install/.af-package-executor.flock` across both executors. Runner-dispatched packages (the 9 declarative Rust recipes under `AETHERFLOW_ENABLE_RUST_PACKAGES=1` and `af-runner`-invoked Bash scripts) inject fixed `-o DPkg::Lock::Timeout=120`; standalone `packages/lib/versions_apt.sh` runs validate `DPKG_LOCK_TIMEOUT` (default `120` seconds). If external upgrades exceed that wait or hang, inspect with `ps aux | grep apt` and run `sudo dpkg --configure -a` afterward.

### 7. Auth, Startup & `*.aether.local` Failures (`JWT_SECRET`, `SETUP_TOKEN_REQUIRED`, `401`)

- **`JWT_SECRET` startup failure**: Generate a compliant `>= 32`-byte trimmed secret without ASCII control characters (`openssl rand -hex 32`) in `/etc/aetherflow/aetherflow.env` (see [Configuration Reference](./configuration.md) and [Security Guide](./security.md)), then restart `aetherflow-api`.
- **`403 SETUP_TOKEN_REQUIRED` during initial admin setup**: Proxied or non-loopback calls to `POST /api/v1/public/auth/setup` require the `0600` bootstrap token in `/var/lib/aetherflow/.setup-bootstrap-token` (or `AETHERFLOW_SETUP_TOKEN`) supplied via `setup_token` or `X-AetherFlow-Setup-Token`.
- **`401` on `*.aether.local` apps**: Gateway-protected internal subdomains require admin authentication on plain HTTP (`http://<app>.aether.local`) by default. Non-TOTP admins can use browser Basic Auth; TOTP admins must sign in at `http://aetherflow.aether.local` and launch the app from **Services** (`aetherflow_local_app` omits `Secure` on HTTP, whereas `COOKIE_SECURE=true` sets `Secure` on prerequisite `aetherflow_session` login — use an SSH tunnel or `COOKIE_SECURE=false` on trusted LANs). Single-owner RFC 1918/ULA LANs can set `AF_ALLOW_UNAUTH_LOCAL_LAN=1`.

### 8. Peer Clustering, `afpeer0` WireGuard & Distributed Transcoding Issues

**Symptom**: Pairing fails with `INVALID_REQUEST` / `ENDPOINT_UNREACHABLE` / `KEY_MISMATCH`, peer NFS mounts stall, or Jellyfin transcode jobs fall back locally instead of running on a paired worker.

**Resolution**:

1. Inspect the full redacted link, WireGuard handshake, grant, mount, transcode worker, and audit snapshot with the read-only CLI diagnostic command (where `<link>` is a link ID, exact display name, or case-insensitive display name shown in **Cluster**):
   ```bash
   sudo af cluster diagnose <link>
   sudo wg show afpeer0
   sudo systemctl status af-transcode-worker.service
   ```
2. **Private LAN/VLAN Pairing (`INVALID_REQUEST`)**: Pairing blocks RFC 1918, CGNAT (`100.64.0.0/10`), and IPv6 ULA (`fc00::/7`) HTTPS origins by default. Set `AF_PEER_ALLOW_PRIVATE_PAIRING_URLS=true` in `/etc/aetherflow/aetherflow.env` on the initiating server and restart `aetherflow-api.service`.
3. **Request Correlation**: Every peer error banner in **Cluster** includes `request_id` (`X-Request-ID`); grep that ID across both `sudo journalctl -u aetherflow-api` and `sudo journalctl -u aetherflow-runner`.
4. **Upgraded Jellyfin Controller Sandbox**: If Jellyfin was installed before v4.0.x Peer Clustering, refresh its systemd sandbox drop-in once (`sudo af sandbox apply jellyfin && sudo systemctl restart jellyfin.service`) so `/run/aetherflow-transcode` is added to `ReadWritePaths`.

For the full error-code reference and recovery runbooks (including `afpeer0` identity reset, orphaned peer cleanup, and post-backup-restore reconciliation), see [Peer Clustering — Troubleshooting](./peer-clustering.md#troubleshooting).

---

## Frequently Asked Questions

**Q: Why is there no `aetherflow-frontend.service` or `redis-server` required in v4.0.7?**  
**A:** AetherFlow v4.0.7 serves the compiled **Leptos Rust WebAssembly (`frontend-rs`)** UI directly from external `web/dist` (`STATIC_DIR`) via `aetherflow-api`, and persists JWT revocation and session state directly in bundled SQLite WAL (`af-db`). Separate Node.js and Redis daemons are no longer needed for the core control plane.

**Q: How do I recover if I lose my 2FA authenticator device?**  
**A:** Sign in using one of the one-time recovery codes generated during 2FA enrollment, or reset TOTP on the host with root access to `/var/lib/aetherflow/aetherflow.sqlite` (stop `aetherflow-api.service` or run `sqlite3` via `sudo -u aetherflow` so WAL/SHM files stay owned by `aetherflow`, then run `UPDATE users SET totp_enabled = 0, totp_secret = NULL WHERE username = '<username>';` and restart `aetherflow-api`).

**Q: Does uninstalling a Marketplace app delete my media or databases?**  
**A:** No. By default, Marketplace removal stops and removes the `systemd` unit and application binaries while preserving configuration and databases. Data is purged only when you explicitly request purge: check **"Permanently purge application data"** and type the package ID in the Marketplace UI, pass `?purge=true` on the uninstall HTTP endpoint (ambient `DELETE_DATA` environment variables are ignored by the HTTP API), or run `sudo af package remove <package> --purge`.
