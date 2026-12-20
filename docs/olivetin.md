# OliveTin (AetherFlow Managed)

## Overview

AetherFlow installs [OliveTin](https://docs.olivetin.app) natively as a systemd service (`af-olivetin.service`) running under the dedicated, unprivileged system account `olivetin:olivetin`.

- **Application Tree (`/opt/olivetin`, `0755 root:root`)**:
  - `/opt/olivetin/OliveTin` — upstream Go binary downloaded from `github.com/OliveTin/OliveTin` and verified via SHA-256 (`checksums.txt` or GitHub release asset digest).
  - `/opt/olivetin/webui/` — bundled web UI assets.
  - `/opt/olivetin/LICENSE` and `/opt/olivetin/.af-version` — license and version receipt (sample configs, Dockerfiles, and extra release files are pruned).
- **Configuration Directory (`/etc/olivetin`, `0750 root:olivetin`, read-only to OliveTin)**:
  - `/etc/olivetin/config.yaml` (`0640 root:olivetin`) — main OliveTin configuration passed via `-configdir /etc/olivetin`.
  - `/etc/olivetin/sessions.yaml` — root-owned symlink pointing to `/var/lib/olivetin/sessions.yaml` (see [Session Persistence & Custom WebUI](#session-persistence--custom-webui)).
  - `/etc/olivetin/custom-webui/themes/` (`0750 root:olivetin`) — pre-created read-only directory so OliveTin starts without theme-directory creation warnings.
  - `/etc/olivetin/.af-account-created` (`0600 root:root`) — root-only provenance marker recording `account=`, `created_by=aetherflow`, `group_created=`, `uid=`, and `gid=` when AetherFlow created the `olivetin` system account.
- **Runtime Data & Logs (`/var/lib/olivetin`, `0750 olivetin:olivetin`)**:
  - `/var/lib/olivetin/sessions.yaml` (`0600 olivetin:olivetin`) — persistent login session store.
  - `/var/lib/olivetin/logs/results/` — saved action execution metadata (`saveLogs.resultsDirectory`).
  - `/var/lib/olivetin/logs/output/` — saved action stdout/stderr output (`saveLogs.outputDirectory`).
- **Default Port & Bind**: `127.0.0.1:8463` (loopback only, proxied by the AetherFlow Apache2 Subdomain Gateway with `flushpackets=on` for streaming/SSE responses). Override on install or update with `AF_APP_PORT` and `AF_BIND_ADDRESS` (IPv4, IPv6 such as `::1` or `[::1]`, or hostname).

## Session Persistence & Custom WebUI

Because `af-olivetin.service` enforces `ProtectSystem=strict` and `ReadOnlyPaths=/etc/olivetin`, OliveTin cannot create or write new files directly inside `/etc/olivetin`.

- **`sessions.yaml` symlink**: Upstream OliveTin (verified at `3000.24.1`, `service/internal/auth/sessions.go`) reads and writes `<configdir>/sessions.yaml` using `os.ReadFile` and `os.WriteFile`, which follows an existing symlink. AetherFlow maintains a root-owned symlink `/etc/olivetin/sessions.yaml -> /var/lib/olivetin/sessions.yaml` with target permissions `0600 olivetin:olivetin`, so user sessions persist across restarts while `/etc/olivetin` remains read-only to the service user.
- **`custom-webui/themes` directory**: Upstream OliveTin (`service/internal/httpservers/webuiServer.go`) calls `os.MkdirAll(<configdir>/custom-webui/themes, 0750)` at startup and opens `<configdir>/custom-webui` via `os.OpenRoot` to serve `/theme.css` and `/custom-webui/`. AetherFlow pre-creates `/etc/olivetin/custom-webui` and `/etc/olivetin/custom-webui/themes` owned `root:olivetin` (`0750`) so OliveTin starts cleanly with zero warnings while preventing the `olivetin` service user from writing custom CSS/JS assets. To add custom themes, copy them into `/etc/olivetin/custom-webui/themes/` as `root`.

## Security & Trust Model

OliveTin executes predefined host commands from its web UI and API.

- **Unprivileged execution (no sudoers rules installed)**: All actions run as the unprivileged `olivetin:olivetin` system user with no supplementary groups by default, `CapabilityBoundingSet=`, `AmbientCapabilities=`, and `NoNewPrivileges=yes`. AetherFlow does **not** install any `sudoers` rules.
  - Pre-existing accounts with unexpected supplementary groups (or pre-existing `olivetin` groups that have other members or serve as another user's primary group) are refused on install. If an operator later adds supplementary groups to an AetherFlow-created account verified by `/etc/olivetin/.af-account-created` (matching `uid`/`gid`), subsequent updates and reinstalls log a warning and proceed.
  - To run a specific privileged command, the operator must deliberately create a narrow, command-specific `sudoers` entry (never `NOPASSWD: ALL`) **and** explicitly relax `NoNewPrivileges=no` (and any needed paths/capabilities) in a local systemd drop-in (`sudo systemctl edit af-olivetin.service`), because `NoNewPrivileges=yes` prevents setuid binaries such as `sudo` from elevating privileges.
- **Conservative default configuration**: Fresh installs enable `authRequireGuestsToLogin: true` and `authLocalUsers.enabled: true`, disable `checkForUpdates`, `showNewVersions`, `enableCustomJs`, and `prometheus`, deny all `defaultPermissions` and `defaultPolicy` flags for unauthenticated/unmatched users, and ship only two read-only `exec:` actions (`uptime` and `df -h`) with no `shell:` commands and no user-supplied arguments. Before restarting the service, the installer verifies via `python3-yaml` (a required dependency) that `/etc/olivetin/config.yaml` parses to exactly one YAML mapping document with `authRequireGuestsToLogin: true` and valid authentication configured.
- **`/webhooks` bypasses UI/API authentication by design**: OliveTin mounts `/webhooks` and `/webhooks/` directly on the HTTP mux outside the ConnectRPC `authRequireGuestsToLogin` interceptor (`service/internal/httpservers/frontend.go` and `service/internal/webhooks/handler.go`). No webhook triggers are configured by default. If you configure webhook-triggered actions in `/etc/olivetin/config.yaml`, always configure strong per-webhook authentication (for example HMAC signatures or bearer/secret verification) and restrict webhook exposure at your reverse proxy or firewall.
- **Unauthenticated `/api/PasswordHash` CPU/memory DoS surface**: Upstream OliveTin includes `OliveTinApiServicePasswordHashProcedure` in `loginNotRequiredProcedures` (`service/internal/api/api_login_gate.go`), meaning unauthenticated callers can invoke Argon2id password hashing (`64 MiB` RAM, `t=4` iterations, bounded by an upstream concurrency semaphore of `10` concurrent operations). Repeated unauthenticated requests to the PasswordHash endpoint can consume CPU/memory and saturate the Argon2 semaphore (returning `ErrArgon2Busy` and delaying legitimate logins). Because `service/internal/httpservers/frontend.go` routes `/api/<anything>/<last segment>` via `path.Base(r.URL.Path)`, blocking only `/api/olivetin.api.v1.OliveTinApiService/PasswordHash` is bypassable (for example via `/api/PasswordHash` or `/api/foo/PasswordHash/`). If OliveTin is reachable from untrusted networks, rate-limit or block the full pattern `^/api/(.*/)?PasswordHash/*$` (for example via Apache2 `<LocationMatch "^/api/(.*/)?PasswordHash/*$">` or an equivalent WAF rule).
- **Readable vs. writable boundaries**: Because OliveTin must read `/etc/olivetin/config.yaml`, actions running as `olivetin` can read `/etc/olivetin/config.yaml` (which contains Argon2id password hashes) and can read/write `/var/lib/olivetin` (including `sessions.yaml` and saved execution logs), but cannot modify `/etc/olivetin/config.yaml`, `/etc/olivetin/sessions.yaml`, `/etc/olivetin/custom-webui`, `/etc/olivetin/.af-account-created`, or `/opt/olivetin`.

## Systemd Unit Hardening

`config/package_automation.json` assigns `olivetin` the `privileged` sandbox profile so AetherFlow does not attach an incompatible generic drop-in; all sandboxing is declared directly in `/etc/systemd/system/af-olivetin.service`:

- **Filesystem & privilege isolation**: `UMask=0077`, `NoNewPrivileges=yes`, `ProtectSystem=strict`, `ProtectHome=true`, `PrivateTmp=yes`, `PrivateDevices=yes`, `ReadOnlyPaths=/etc/olivetin`, `ReadWritePaths=/var/lib/olivetin`, `CapabilityBoundingSet=`, `AmbientCapabilities=`, `RestrictSUIDSGID=yes`.
- **Kernel, process & network isolation**: `ProtectProc=invisible`, `ProtectKernelTunables=yes`, `ProtectKernelModules=yes`, `ProtectKernelLogs=yes`, `ProtectControlGroups=yes`, `ProtectClock=yes`, `ProtectHostname=yes`, `RestrictNamespaces=yes`, `RestrictRealtime=yes`, `LockPersonality=yes`, `SystemCallArchitectures=native`, `RestrictAddressFamilies=AF_UNIX AF_INET AF_INET6`.
- **Resource limits (`MemoryMax=1G`, `TasksMax=128`)**: Caps cgroup memory and task count to limit the host impact of unauthenticated `PasswordHash` Argon2id floods (up to `10 × 64 MiB = 640 MiB` peak) or runaway action subprocesses while leaving headroom for normal actions. If custom actions legitimately require more memory or concurrent processes, override `MemoryMax=` and/or `TasksMax=` in a local systemd drop-in (`sudo systemctl edit af-olivetin.service`).
- **`ProtectProc=invisible` without `ProcSubset=pid`**: `ProtectProc=invisible` hides other users' processes while keeping system-wide `/proc` metrics (such as `/proc/uptime`, `/proc/loadavg`, `/proc/mounts`) readable for default actions like `uptime` and `df -h`.

### Extending `ReadWritePaths` with a Systemd Drop-in

If custom actions need write access outside `/var/lib/olivetin`, add a persistent drop-in rather than editing `/etc/systemd/system/af-olivetin.service` (which AetherFlow rewrites on updates):

```bash
sudo systemctl edit af-olivetin.service
```

```ini
[Service]
ReadWritePaths=/srv/olivetin-work
```

```bash
sudo systemctl daemon-reload
sudo systemctl restart af-olivetin.service
```

## Authentication, Password Limits & Rotation

- Passwords are hashed locally with `argon2` (`-id -t 4 -m 16 -p 2 -l 32 -e`, producing unpadded PHC `$argon2id$v=19$m=65536,t=4,p=2$...` strings compatible with OliveTin's `github.com/alexedwards/argon2id` verifier).
- **Password length limit**: The `argon2` CLI utility enforces a 128-byte buffer (`MAX_PASS_LEN = 128`) and rejects passwords of 128 bytes or longer; AetherFlow validates that passwords are single-line and strictly fewer than 128 UTF-8 bytes before hashing.
- **Preserving secrets by default**: Updates, reinstalls, and `install` runs over a kept `/etc/olivetin/config.yaml` leave existing password hashes untouched unless rotation is explicitly requested. The AetherFlow runner strips `AF_CONFIG_USER` and `AF_CONFIG_PASS` on all actions and forces `AF_KEEP_EXISTING_SECRETS=1` (stripping `AF_PASS`) on `update`/`reinstall`; on `install` over a retained config, an inherited `AF_PASS` alone never triggers rotation. If `MASTER_USER` is not present in a kept config and no rotation was requested, updates and reinstalls proceed without blocking.
- **Rotating a local user's password (CLI/operator)**: Pass either:
  - `AF_FORCE_PASSWORD_ROTATION=1` (with `AF_CONFIG_USER` targeting the username in `authLocalUsers.users`, and `AF_CONFIG_PASS` / `AF_PASS` / `MASTER_PASS`), or
  - an explicit `AF_CONFIG_PASS` without `AF_KEEP_EXISTING_SECRETS=1` (for example `AF_KEEP_EXISTING_SECRETS=0 AF_CONFIG_USER=<user> AF_CONFIG_PASS=<new-password>`).
  AetherFlow performs a PyYAML-verified in-place replacement of only that user's `password` field, preserving comments, actions, and other users (falling back to a YAML serializer with a warning only if a non-standard/flow-style layout cannot be edited in place). Rotation fails closed if the target user does not exist in `authLocalUsers.users`.
- **Session revocation on password rotation**: Upstream OliveTin persists local login sessions in `sessions.yaml` for 1 year and validates the `olivetin-sid-local` cookie solely by session existence and configured username (`service/internal/auth/local.go`). When rotating a user's password (while `af-olivetin.service` is stopped), AetherFlow rewrites `/var/lib/olivetin/sessions.yaml` with `O_NOFOLLOW`, single-link, and ownership checks to drop all `providers.local.sessions` entries for the rotated username (keeping other users' sessions intact, or clearing the file with a warning if its YAML cannot be parsed reliably).

## Updates, Listener Changes & Log Retention

- **Retained vs. explicit listener**:
  - The AetherFlow runner **always** passes `AF_APP_PORT` on `install`, `update`, and `reinstall`, so runner-managed updates and reinstalls reconcile the port in `listenAddressSingleHTTPFrontend` to `AF_APP_PORT` while preserving all other settings and comments.
  - Running the installer directly from the CLI **without** `AF_APP_PORT` or `AF_BIND_ADDRESS` preserves an existing explicit non-wildcard `listenAddressSingleHTTPFrontend` (such as `127.0.0.1:18465`, `[::1]:18465`, or `localhost:18465`) untouched.
  - Passing an explicit `AF_APP_PORT` and/or `AF_BIND_ADDRESS` updates only `listenAddressSingleHTTPFrontend` in `/etc/olivetin/config.yaml`, preserving comments, leading `---`/directives, and all other settings.
  - If a retained `config.yaml` omits `listenAddressSingleHTTPFrontend` (upstream default `0.0.0.0:1337`), AetherFlow warns and writes an explicit loopback-safe `127.0.0.1:<port>` listener (`1337` unless `AF_APP_PORT` is specified).
  - If a retained `config.yaml` uses an empty or wildcard bind host (`:port`, `0.0.0.0:port`, `[::]:port`, `[::0]:port`, `[::ffff:0.0.0.0]:port`, or the unbindable `*:port`) and `AF_BIND_ADDRESS` is not explicitly set, AetherFlow warns and rewrites the host to `127.0.0.1` so OliveTin does not expose itself on all interfaces and bypass the gateway.
- **Major release guard**: Automatic updates only accept upstream `3000.*` release tags unless `AF_TARGET_VERSION` is explicitly set.
- **Execution log retention**: OliveTin saves action results and output under `/var/lib/olivetin/logs/results` and `/var/lib/olivetin/logs/output` and does not automatically prune old log files. On busy hosts, configure periodic pruning via `systemd-tmpfiles`, for example `/etc/tmpfiles.d/af-olivetin.conf`:

```text
# Prune OliveTin action execution logs older than 30 days
e /var/lib/olivetin/logs/results - - - 30d
e /var/lib/olivetin/logs/output  - - - 30d
```

Apply immediately with `sudo systemd-tmpfiles --clean /etc/tmpfiles.d/af-olivetin.conf` (regularly run by `systemd-tmpfiles-clean.timer`).

## Uninstall vs. Purge

- **Retained uninstall (`DELETE_DATA=false`, default)**: Stops and removes `af-olivetin.service` and `/opt/olivetin`, writes `/install/.olivetin.retained`, and keeps `/etc/olivetin`, `/var/lib/olivetin`, and the `olivetin` account intact for future reinstalls.
- **Purge (`DELETE_DATA=true`)**: Removes `af-olivetin.service`, `/opt/olivetin`, archive rollback backups, `/var/lib/olivetin`, and `/etc/olivetin`. The `olivetin` user is deleted **only** if `/etc/olivetin/.af-account-created` verifies AetherFlow provenance and matches the recorded `uid`; the `olivetin` group is deleted **only** when `group_created=1` is recorded and matches the recorded `gid`. Pre-existing operator-managed accounts or groups (and UID/GID mismatches) are retained with a warning. On Debian/Ubuntu (`USERGROUPS_ENAB yes`), `userdel` also removes a same-named empty group; the installer's rollback and the remover recreate a pre-existing `olivetin` group with its original GID when that happens.
