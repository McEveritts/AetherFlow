# Owncast (AetherFlow Marketplace Package)

Native systemd installation of [Owncast](https://owncast.online/) managed by AetherFlow (`af-owncast.service`).

## Paths & Service Layout

- **Binary & version receipt**: `/opt/owncast/owncast`, `/opt/owncast/.af-version` (`root:root`)
- **State & SQLite database**: `/var/lib/owncast` (`WorkingDirectory`, `owncast:owncast`, `0750`; DB at `/var/lib/owncast/data/owncast.db`)
- **Configuration**: `/etc/owncast/owncast.env` (`root:owncast`, `0640`)
- **Admin & stream credentials receipt**: `/etc/owncast/credentials` (`root:root`, `0600`)
- **Account provenance receipt**: `/etc/owncast/.af-account-created` (`root:root`, `0600`)
- **Durable start-refusal sentinel** (present only after a credential refusal): `/var/lib/aetherflow-guards/owncast.start-refused` (`root:root`, `0600`, outside all runner-snapshotted package directories so snapshot rollbacks cannot erase the veto)
- **Bootstrap netns holder metadata** (transient, cleaned on exit/removal): `/run/af-owncast-bootstrap/holder-*.meta` (`root:root`, `0600`)
- **Systemd unit**: `/etc/systemd/system/af-owncast.service`

## Ports & Network Exposure

| Purpose | Default Port | Env Var | Bind Address | Firewall |
| :--- | :--- | :--- | :--- | :--- |
| Web UI / Admin API | `8505/tcp` | `AF_APP_PORT` | `127.0.0.1` (proxied via AetherFlow Apache gateway) | Loopback only (never opened) |
| RTMP Ingest | `1935/tcp` | `AF_OWNCAST_RTMP_PORT` | `0.0.0.0` (or preserved operator custom non-loopback IP) when `AF_OWNCAST_EXPOSE_RTMP=1` (default); `127.0.0.1` when `AF_OWNCAST_EXPOSE_RTMP=0` | Managed via `af_firewall_sync_package_ports` / `af_firewall_close_package` |

- Ports must be unprivileged (`1024`–`65535`) with no leading zeros, and `AF_OWNCAST_RTMP_PORT` must differ from `AF_APP_PORT`.
- Setting `AF_OWNCAST_EXPOSE_RTMP=0` configures Owncast's persisted `rtmp_bind_address` to `127.0.0.1` via the Admin API **and** closes the host firewall rule, so RTMP is not exposed even on hosts without an active firewall.
- With `AF_OWNCAST_EXPOSE_RTMP=1`, an operator-configured custom non-loopback RTMP bind address (such as a VPN or LAN interface IP literal set in the Owncast Admin UI) is **preserved** across updates and reinstalls. Only bare literal IPv4/IPv6 addresses without leading/trailing/embedded whitespace, brackets, or `%` zone IDs are supported (e.g., `0.0.0.0`, `127.0.0.1`, `10.8.0.1`, `fd00::1`); hostnames, whitespace-padded values, zone-scoped link-local addresses (e.g., `fe80::1%wg0`), and unparseable/corrupt database bind entries are refused at preflight before stopping or mutating the service. The installer only sets `0.0.0.0` when the current bind address is empty, default (`0.0.0.0`), or a loopback address (such as `127.0.0.1` from a previous `AF_OWNCAST_EXPOSE_RTMP=0` run).
- **Owncast 0.2.x**: the RTMP bind-address setting (`/api/admin/config/rtmpserverbindaddress`, `rtmpServerAddress`) first appears in Owncast 0.3.0. 0.2.x always listens for RTMP on every interface, so on a 0.2.x target the installer skips that setting and its check, leaves exposure to the firewall helper, and refuses `AF_OWNCAST_EXPOSE_RTMP=0` before changing anything (use 0.3.0 or later for a loopback-only RTMP listener).
- Firewall rules are synchronized only after listener ownership verification, readiness, and version commit succeed, and are reverted automatically on rollback (even if state restore fails).

## Credentials, Isolated Bootstrap & Host Netns Requirement

- **Host requirement (`CLONE_NEWNET` / `unshare --net` / `NetworkNamespacePath=`)**: Owncast initialization and credential verification require real kernel network namespace isolation. Because `aetherflow-runner.service` executes installers inside a private mount namespace (where `/run/netns` bind mounts are invisible to PID 1), the installer launches a bounded namespace-holder process (`unshare --net -- /bin/sh -c '...'`, closing all extra inherited file descriptors including `AF_MAINTENANCE_GUARD_FD` before exec and ending in a bounded `exec sleep` strictly larger than the bootstrap unit's `RuntimeMaxSec`) that brings up `lo` and writes `1` directly to `/proc/sys/net/ipv4/ip_nonlocal_bind` (and `/proc/sys/net/ipv6/ip_nonlocal_bind` when present, without requiring `procps`/`sysctl`) strictly inside that private namespace so operator-configured custom RTMP IP literals can bind without failing or exposing a host listener. The installer records provisional tracking metadata immediately after fork and completes it with verified `(PID, starttime, netns)` after readiness, verifies that `/proc/<holder-pid>/ns/net` is a verified `nsfs` handle whose inode differs from literal `/proc/1/ns/net`, and launches the transient bootstrap unit with `systemd-run --collect --property=RuntimeMaxSec=<derived> --property=NetworkNamespacePath=/proc/<holder-pid>/ns/net` (where `RuntimeMaxSec` is strictly larger than the maximum bootstrap readiness wait, default `300` s with holder bound `900` s). A missing or non-`nsfs` path fails the unit (`EXIT_NETWORK`), and any `EPERM` fallback to the host namespace is detected and rejected by the installer's netns identity check before any credential operation. Immediately after launch, the installer verifies that the bootstrap `MainPID` is `/opt/owncast/owncast` running as user `owncast` inside the transient unit's cgroup and inside the holder's exact network namespace, and pins the namespace fd (`nsenter --net=/proc/self/fd/<fd>`) so PID reuse cannot redirect requests. Both the transient unit and the holder process (verified by start time and netns inode to prevent PID-reuse kills) are terminated on every exit path and cleaned up before staging or on removal.
- Each run uses a unique transient unit (`af-owncast-bootstrap-<pid>.service`, launched with `--collect` and bounded `RuntimeMaxSec`) hardened identically to `af-owncast.service` and AetherFlow's `node` sandbox drop-in (`ProtectHome=yes`, `ProcSubset=all`, `ProtectProc=invisible`, `RestrictNamespaces=yes`, `UMask=0077`, etc.). If the bootstrap unit exits early, the installer logs systemd's exit status for it (systemd's own messages only, never Owncast's output). Credentials and JSON bodies travel strictly over `curl --disable -K -` stdin (never argv, unit files, or logs).
- **Safe rollback & durable start veto (`ConditionFileNotEmpty` / `ConditionPathExists`)**:
  - `af-owncast.service` includes `ConditionFileNotEmpty=/var/lib/owncast/data/owncast.db` and `ConditionPathExists=!/var/lib/aetherflow-guards/owncast.start-refused`. Because `/var/lib/aetherflow-guards/owncast.start-refused` lives outside every runner-snapshotted package target (`/opt/owncast`, `/etc/owncast`, `/var/lib/owncast`), the veto survives `af-runner` snapshot restoration as well as `af-heal`, the UI Start button, and boot after a failed data-volume mount (`ConditionResult=no` prevents Owncast from starting with default/unproven credentials).
  - If an update fails on a healthy active existing install before credential verification completes without hitting any refusal path or observing default `abc123` credentials (e.g., transient bootstrap timeout or staging error), rollback restores the previous files, restarts `af-owncast.service`, and keeps/reverts the previous RTMP firewall policy.
  - If a credential refusal path is hit — or if bootstrap ever observed default `abc123` admin/stream credentials in the pre-run database and a later step fails before commit (including under `AF_OWNCAST_RESET_CREDENTIALS=1`) — the installer creates `/var/lib/aetherflow-guards` once as `0700 root:root` (refusing symlinks, non-root ownership, or group/other write without modifying an existing directory's mode), writes the root-owned sentinel `/var/lib/aetherflow-guards/owncast.start-refused` (`0600 root:root`, which the `owncast` service user cannot delete), disables/stops `af-owncast.service`, and closes the RTMP firewall.
  - **Clearing `/var/lib/aetherflow-guards/owncast.start-refused`**:
    1. **Recommended**: Fix the underlying credential mismatch (restore `/etc/owncast/credentials` with the current admin password, or re-run the installer with `AF_OWNCAST_RESET_CREDENTIALS=1` if the database still uses `abc123` defaults, or uninstall with `DELETE_DATA=true` and reinstall). A successful installer run proves non-default credentials inside the isolated bootstrap namespace and removes `/var/lib/aetherflow-guards/owncast.start-refused` automatically.
    2. **Manual override** (only after confirming out-of-band that `/var/lib/owncast/data/owncast.db` no longer accepts `abc123` for admin login or stream keys): run `rm -f /var/lib/aetherflow-guards/owncast.start-refused && systemctl enable --now af-owncast`.
- **Listener ownership**: After `af-owncast.service` starts, the installer verifies via `ss -ltnp` (with `/proc` socket-inode fallback) that the `127.0.0.1:<port>` listener belongs to `af-owncast.service`'s `MainPID`/cgroup before accepting readiness.
- **Password precedence** on fresh install or explicit rotation (`AF_KEEP_EXISTING_SECRETS=0` with `AF_CONFIG_PASS`, `AF_PASS`, or `AF_FORCE_PASSWORD_ROTATION=1`):
  `AF_CONFIG_PASS` > `AF_PASS` > `MASTER_PASS` > 192-bit CSPRNG hex password. Stream keys are always 192-bit CSPRNG hex values.
- **Credential recovery & stream key management**:
  - If you change the admin password in the Owncast Web UI, update `OWNCAST_ADMIN_PASSWORD` in `/etc/owncast/credentials` (`0600 root:root`) to match before running updates/reinstalls.
  - If `OWNCAST_STREAM_KEY` in `/etc/owncast/credentials` is `abc123`, it is treated as unproven and rotated safely inside isolated bootstrap while preserving operator-added stream keys.
  - If `OWNCAST_STREAM_KEY` in `/etc/owncast/credentials` becomes stale (no longer present in the Owncast database), the installer detects the mismatch via the Admin API inside bootstrap and repairs the receipt from the active non-default stream keys in the database.
  - `AF_OWNCAST_RESET_CREDENTIALS=1` replaces only `abc123`/default stream keys and the AetherFlow-managed stream key, keeping operator-added stream keys intact.
  - If `/var/lib/owncast/data/owncast.db` exists without a valid admin password in `/etc/owncast/credentials`, the installer fails closed. Restore the receipt, re-run with `AF_OWNCAST_RESET_CREDENTIALS=1` (if the DB still has upstream `abc123` defaults), or uninstall with `DELETE_DATA=true` and reinstall.

## Customizing `/etc/owncast/owncast.env`

Only `AF_OWNCAST_WEB_HOST`, `AF_OWNCAST_WEB_PORT`, `AF_OWNCAST_RTMP_PORT`, and `AF_OWNCAST_EXPOSE_RTMP` are managed by AetherFlow. Operator-added comments and environment variables (e.g., `TZ`, `GOMEMLIMIT`, `GOGC`, `HTTP_PROXY`) are preserved across updates and reinstalls.

## Version Pinning & Downgrades

- Pin a concrete release with `AF_TARGET_VERSION=0.3.0` (floating tags like `latest` or `main` are rejected).
- Downgrades are refused by default before stopping the service; set `AF_ALLOW_DOWNGRADE=1` to permit an explicit downgrade.

## Security & Runtime Notes

- **Multi-tenant hosts**: Upstream Owncast listens on an ephemeral loopback port (`127.0.0.1:<ephemeral>`) for internal `ffmpeg` HLS segment uploads without authentication. Do not run untrusted local user accounts on the same host if stream integrity is critical.
- **Software transcoding**: `af-owncast.service` sets `PrivateDevices=yes`, so `ffmpeg` uses software encoding (`libx264`).
- **Ownership & custom mounts**: Ownership updates use an fd-based `O_NOFOLLOW` walk that never follows symlinks and safely skips cross-device mounts (such as a `tmpfs` mounted at `/var/lib/owncast/data/hls`), special files, and hardlinked entries with a warning instead of aborting updates.
- **Sandbox (no `MemoryDenyWriteExecute`)**: Owncast 0.2.5 crashes with `SIGSEGV` under `MemoryDenyWriteExecute=yes`, so `af-owncast.service`, the bootstrap unit and the catalog sandbox profile (`node`, which is the `go` hardening without that setting) all leave it off. The drop-in still grants `ProcSubset=all` (required by Owncast's hardware metrics collector) and sets `ProtectHome=yes`.

## Uninstall vs. Purge

- Standard removal (`DELETE_DATA=false`) stops/removes `af-owncast.service`, stops/cleans any leftover `af-owncast-bootstrap*` units and `/run/af-owncast-bootstrap` netns holders (failing closed and retaining the lock if any bootstrap unit or verified holder process cannot be stopped/terminated), removes `/opt/owncast`, and closes RTMP firewall rules while retaining `/var/lib/owncast`, `/etc/owncast`, any active start-refusal sentinel, and the `owncast` user.
- Purge (`DELETE_DATA=true`) refuses to delete data if any bootstrap unit or verified netns holder remains active, removes `/var/lib/owncast`, `/etc/owncast`, `/var/lib/aetherflow-guards/owncast.start-refused`, and archive backups, and only removes the `owncast` system user/group if `/etc/owncast/.af-account-created` records that this installer created them (pre-existing accounts/groups are preserved).
