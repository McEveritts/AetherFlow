# PufferPanel on AetherFlow

[PufferPanel](https://pufferpanel.com/) is an open-source game server management panel packaged for AetherMarketplace as a **native bare-metal** application using upstream Debian packages from `pufferpanel/pufferpanel`.

## Native-Only Execution (No Docker)

AetherFlow runs PufferPanel natively on the host without Docker, Podman, or OCI containers:

- The installer never installs or enables Docker.
- Only **native-binary game server templates** (e.g., `standard` / `host` / `tty` environments such as Minecraft Java with host Java, Terraria, Factorio, Valheim, etc.) are supported.
- Templates configured to use PufferPanel's **Docker** environment are unsupported and will fail to launch.

## Security Model, Sandboxing, and User Namespaces

- **Shared `pufferpanel` identity, kernel link protections, and account/process containment**: Native game servers spawned by PufferPanel run under the **same `pufferpanel` Linux user** as the panel daemon and can read and write everything owned by `pufferpanel`, including `/var/lib/pufferpanel/database.db` (with stored bcrypt hashes) and `/etc/pufferpanel/config.json`. **Run only trusted game server software and templates.** Because upstream Debian maintainer scripts (`postinst`/`postupgrade`) run `chown -R pufferpanel:pufferpanel` as root across PufferPanel's directories, the installer verifies and requires both `/proc/sys/fs/protected_hardlinks=1` and `/proc/sys/fs/protected_symlinks=1` (configured by systemd's default sysctl policy, not a Linux kernel default) before running any `apt-get` step, failing closed if either is disabled. On every run, the installer also locks the `pufferpanel` account's login shell to `/usr/sbin/nologin`, removes any `pufferpanel` crontab or `at` jobs (with a warning), refuses to proceed if `/var/lib/pufferpanel/.ssh` (or `~pufferpanel/.ssh`) exists, sweeps `/proc/*/status` with pidfd-verified `SIGKILL` (failing closed if any `pufferpanel` uid/gid process survives) after stopping the service and before every `apt-get` call, and validates every vendor-touched path via `O_NOFOLLOW` walks (refusing symlinks, hardlinks, and unexpected owners, and unlinking `database-RESTORE.db`).
- **Systemd hardening (`20-aetherflow.conf`)**: PufferPanel uses the `privileged` AetherFlow runner profile (the runner does not install its generic sandbox drop-in), so `/etc/systemd/system/pufferpanel.service.d/20-aetherflow.conf` is the sole hardening layer. It pins `KillMode=control-group` (verified via `systemctl show -p KillMode` before startup) and applies `NoNewPrivileges=yes`, `ProtectSystem=strict` with `ReadWritePaths` strictly limited to `/etc/pufferpanel`, `/var/lib/pufferpanel`, `/var/log/pufferpanel`, and `/var/www/pufferpanel`, `ProtectHome=true`, `PrivateTmp=yes`, `PrivateDevices=yes` (preserving `/dev/ptmx` and `/dev/pts` so PTY game consoles work), `ProtectKernelTunables=yes`, `ProtectKernelModules=yes`, `ProtectKernelLogs=yes`, `ProtectControlGroups=yes`, `RestrictSUIDSGID=yes`, `RestrictRealtime=yes`, `LockPersonality=yes`, and `RestrictAddressFamilies=AF_UNIX AF_INET AF_INET6 AF_NETLINK`. Directives that break unprivileged `unshare`/pivot_root, JVM JIT, 32-bit x86 game binaries (e.g., SteamCMD), or `/proc` metrics (`RestrictNamespaces`, `MemoryDenyWriteExecute`, `SystemCallArchitectures=native`, `ProcSubset=pid`, `CapabilityBoundingSet=`, `ProtectClock`, `@mount` filters) are intentionally omitted.
- **Custom game-data paths (`daemon.data.*`)**: Because `ProtectSystem=strict` mounts everything outside `/var/lib/pufferpanel` read-only and the installer never expands `ReadWritePaths` from `pufferpanel`-writable `config.json`, configuring `daemon.data.root`, `daemon.data.servers`, `daemon.data.backups` (`daemon.data.backups.folder`), `daemon.data.binaries`, `daemon.data.cache`, or `daemon.sftp.key` outside `/var/lib/pufferpanel` is refused before installation/update. To store game servers on a separate disk or volume, mount or bind-mount that storage beneath `/var/lib/pufferpanel/servers` (or `/var/lib/pufferpanel/backups`).
- **TLS, cookies, and `masterUrl`**: AetherFlow's Apache TLS vhost adds `; Secure` to `puffer_auth` cookies on port 443 via `Header edit* Set-Cookie`. PufferPanel's own `panel.web.cookies.secure` setting covers **only** the Gin session cookie (used by 2FA/passkey flows) and causes panics if forced `true` on a plain-HTTP vhost. The installer re-evaluates TLS state on every install and update (via AetherFlow's `app_ingress_configs` table, an existing Apache vhost with `SSLEngine on`, or explicit `AF_TLS_ENABLED=1`), updating `panel.web.cookies.secure` and switching `panel.settings.masterurl` between `http://` and `https://` when `masterurl` is installer-managed while preserving operator-customized `masterurl` values.
- **Unprivileged user namespaces & Ubuntu 24.04 AppArmor**: PufferPanel's native `tty` / `standard` environments use unprivileged Linux user namespaces (`unshare`) by default to isolate each server's working filesystem. On Ubuntu 24.04 (`kernel.apparmor_restrict_unprivileged_userns=1`), unprivileged `unshare` is restricted unless allowed by an AppArmor profile; the upstream `.deb` ships and loads `/etc/apparmor.d/pufferpanel` for `/usr/sbin/pufferpanel`. If a host kernel or AppArmor configuration still blocks unprivileged user namespaces, you can set `"security": { "disableUnshare": true }` in `/etc/pufferpanel/config.json` as a fallback — note that this disables per-server mount/user namespace isolation so game servers execute directly with the `pufferpanel` process's filesystem view.
- **`config.json` permissions & canonical lowercase keys**: `/etc/pufferpanel/config.json` stays owned by `pufferpanel:pufferpanel` (`0600`) because upstream PufferPanel v3's Settings API (`POST /api/settings`, `PUT /api/settings/:key`) writes UI setting updates back to `config.json` via `viper.WriteConfig()` (which lowercases all keys). The installer caps `config.json` reads at 1 MiB, folds all keys to lowercase recursively on parse (failing closed on any duplicate or case-colliding keys), and writes canonical lowercase keys back so updates preserve settings after Viper rewrites.

## Ports, Binding, and SFTP

| Endpoint | Default | Environment Override | Notes |
| :--- | :--- | :--- | :--- |
| Web UI / API | `127.0.0.1:8466` | `AF_APP_PORT`, `AF_BIND_ADDRESS` | Served behind the AetherFlow Apache2 subdomain gateway (`pufferpanel.<base-domain>`). Pre-seeded before package install so `0.0.0.0:8080` is never bound. |
| SFTP Daemon | `127.0.0.1:5657` | `AF_PUFFERPANEL_SFTP_PORT`, `AF_PUFFERPANEL_EXPOSE_SFTP` | Loopback-only by default so port `5657/tcp` is not exposed publicly. |

### Exposing SFTP for Remote Game File Uploads

By default, PufferPanel's built-in SFTP server binds to `127.0.0.1:5657` (reachable via SSH port-forwarding).

> **Security warning**: Exposing SFTP (`AF_PUFFERPANEL_EXPOSE_SFTP=1`) opens a direct **password-authenticated** SFTP login surface on the host outside the AetherFlow Apache2 gateway. Ensure all PufferPanel user accounts use strong, unique passwords before enabling external SFTP access.

To expose SFTP on all interfaces and sync the host firewall rule through AetherFlow's firewall helper (`af_firewall_sync_package_ports`):

```bash
sudo env AF_PACKAGE_ACTION=update AF_PUFFERPANEL_EXPOSE_SFTP=1 \
  bash /opt/AetherFlow/current/packages/package/install/installpackage-pufferpanel
```

To close SFTP exposure and return to loopback-only binding:

```bash
sudo env AF_PACKAGE_ACTION=update AF_PUFFERPANEL_EXPOSE_SFTP=0 \
  bash /opt/AetherFlow/current/packages/package/install/installpackage-pufferpanel
```

> **Note**: Running `installpackage-pufferpanel` with `AF_PACKAGE_ACTION=update` without `AF_TARGET_VERSION` will **also upgrade PufferPanel to the latest upstream release**. To toggle SFTP without changing the installed version, pin the current version from `dpkg-query`: `AF_TARGET_VERSION="$(dpkg-query -W -f='${Version}' pufferpanel)"`.

When `AF_PUFFERPANEL_EXPOSE_SFTP=1` (or an existing non-loopback SFTP bind) is active, the installer verifies that `pufferpanel.service` exclusively owns the SFTP listening socket before opening the firewall port, failing closed with rollback if SFTP failed to bind or another process owns the port.

Individual game server ports (for example Minecraft `25565/tcp`) must still be opened explicitly on the host firewall by the operator as needed for each game server.

## Authentication & Initial Admin Account

- Self-registration is **disabled** (`panel.registrationEnabled: false`) by default. Set `AF_PUFFERPANEL_ALLOW_REGISTRATION=1` only if you intentionally want open user registration.
- **Independent random admin password (default)**: Because native game servers share the `pufferpanel` user and can read `database.db`, fresh installs do **not** seed the PufferPanel administrator account with AetherFlow's `MASTER_PASS` by default. Instead, AetherFlow generates a random password (`>= 24` characters via `openssl rand`), hashes it over an in-memory pipe (never argv, env, or temp files on disk), seeds the admin user directly into SQLite, and saves the initial credentials privately (`root:root`, mode `0600`) at:
  - `/etc/aetherflow-pufferpanel/initial-admin-credentials` (outside every directory readable by `pufferpanel`).
  - **Username**: derived from `AF_CONFIG_USER` / `MASTER_USER` (minimum 5 printable URL-safe ASCII characters per PufferPanel validation rules; defaults to `admin`).
  - **Login Email**: `AF_PUFFERPANEL_ADMIN_EMAIL` if set, otherwise `<normalized-username>@<base-domain>` (or `<normalized-username>@pufferpanel.local`). PufferPanel's web login form authenticates using **email + password**.
  - Rotate/change this password after first login and delete `/etc/aetherflow-pufferpanel/initial-admin-credentials` once stored in your password manager.
- **Opt-in master password reuse (direct CLI only)**: Passing `AF_PUFFERPANEL_USE_MASTER_PASSWORD=1` on a direct CLI fresh install reuses `MASTER_PASS` (emitting a warning about shared-uid database access) and fails closed if `MASTER_PASS` is missing or invalid (must be 8..72 UTF-8 bytes).
- **Open setup (direct CLI opt-in)**: Setting `AF_PUFFERPANEL_ALLOW_OPEN_SETUP=1` on a fresh install skips initial admin seeding. Create an administrator interactively afterward as the `pufferpanel` user (never as `root`, which would create root-owned SQLite `-wal`/`-shm` files, and never passing `--password` on command-line arguments):
  ```bash
  sudo -u pufferpanel /usr/sbin/pufferpanel --config /etc/pufferpanel/config.json user add
  ```
- **Updates & password rotation**: Updates, reinstalls, retained reinstalls, and open-setup installs preserve all existing users and credentials by default (never seeding over an existing/retained state or when `AF_KEEP_EXISTING_SECRETS=1` or `AF_PACKAGE_ACTION!=install`). Password rotation is **direct-CLI only** (`af-runner` strips `AF_CONFIG_PASS`): run with `AF_KEEP_EXISTING_SECRETS=0` and either `AF_CONFIG_PASS=...` or `AF_FORCE_PASSWORD_ROTATION=1`:
  ```bash
  sudo env AF_PACKAGE_ACTION=update AF_KEEP_EXISTING_SECRETS=0 AF_FORCE_PASSWORD_ROTATION=1 \
    bash /opt/AetherFlow/current/packages/package/install/installpackage-pufferpanel
  ```
  Rotation matches **only** an account holding the global `admin` permission scope and automatically revokes that admin's active rows in the `sessions` table.

## Database Support

- By default, AetherFlow configures SQLite at `/var/lib/pufferpanel/database.db`.
- If an existing `/etc/pufferpanel/config.json` points `panel.database.url` at a custom SQLite file path, it **must** reside strictly beneath `/var/lib/pufferpanel` (verified via realpath and `O_NOFOLLOW` with no symlinks, `nlink == 1`, and `pufferpanel` ownership, or absent). SQLite URLs pointing outside `/var/lib/pufferpanel` (or containing `..` traversal) are refused before any package manager or maintainer script runs.
- **No root database upgrades**: On every `apt-get install` (fresh install, update, reinstall, and rollback downgrade), AetherFlow passes `PUFFER_PANEL_ENABLE=false` and `PUFFER_DAEMON_DATA_ROOT=/var/lib/pufferpanel` so the upstream `.deb` maintainer script exits `pufferpanel db upgrade` immediately before opening any database or rewriting `config.json` as root. After package installation, AetherFlow always executes `pufferpanel db upgrade` (and SQLite preflight probes and admin seeding/rotation, with `PRAGMA trusted_schema = OFF` and trigger refusal on `users`/`permissions`/`sessions`) unprivileged via `runuser -u pufferpanel -- env -i`, with child output piped through a bounded sanitizer rather than inheriting root's log FD, and tightens file ownership/permissions via `os.fchown`/`os.fchmod` on validated `O_NOFOLLOW` descriptors.
- **External databases (opt-in only)**: Because `pufferpanel` can edit `/etc/pufferpanel/config.json`, non-SQLite dialects (`mysql`, `postgresql`, `sqlserver`) are **refused by default** to prevent an unprivileged account from steering database connections. Operators using an external database must explicitly opt in via direct CLI with `AF_PUFFERPANEL_ALLOW_EXTERNAL_DB=1` (vendor root `db upgrade` still remains disabled and migrations run unprivileged as `pufferpanel`; local SQLite snapshotting/rollback and admin DB seeding/rotation are skipped, and automatic password rotation fails closed).

## Filesystem Layout

- Binary: `/usr/sbin/pufferpanel` (installed from SHA-256 verified GitHub release `.deb`)
- Configuration: `/etc/pufferpanel/config.json` (mode `0600`, owned by `pufferpanel:pufferpanel`; any stale stock `config.json.dpkg-dist` is removed)
- Initial admin credentials (when generated): `/etc/aetherflow-pufferpanel/initial-admin-credentials` (mode `0600`, owned by `root:root` in `0700` dir)
- Data & SQLite DB: `/var/lib/pufferpanel` (`database.db`, `-wal`/`-shm`/`-journal`, `servers/`, `binaries/`, `cache/`, `backups/`, `sftp.key`)
- Version receipt: `/etc/aetherflow-pufferpanel/.af-version` (root-owned outside `pufferpanel`-writable trees; downgrade checks consult `dpkg-query -W -f='${Version}' pufferpanel`)
- Logs: `/var/log/pufferpanel` and `/var/log/aetherflow/{install,remove}-pufferpanel.log`
- Systemd unit & drop-in: `/lib/systemd/system/pufferpanel.service` and `/etc/systemd/system/pufferpanel.service.d/20-aetherflow.conf`
- AppArmor profile (upstream `.deb`): `/etc/apparmor.d/pufferpanel`
- Rollback `.deb` cache: `/var/backups/aetherflow-pufferpanel/installed.deb` (mode `0600` in `0700` dir; updated only after `/install/.pufferpanel.lock` succeeds and purged on `DELETE_DATA=true`)

## Updates, Rollback, and Removal

- Before upgrading, the installer verifies the GitHub release asset's independently published SHA-256 digest, checks that no foreign process occupies `AF_APP_PORT`, ensures a digest-verified rollback `.deb` for the **currently installed** version is cached at `/var/backups/aetherflow-pufferpanel/installed.deb` (automatically fetching the installed version's release asset from GitHub on the first managed update of a pre-existing vendor install, or refusing the update unless direct CLI `AF_PUFFERPANEL_ALLOW_NO_ROLLBACK=1` is set), stops `pufferpanel.service`, validates and sanitizes all vendor maintainer-script paths (unlinking any `database-RESTORE.db`), snapshots `/etc/pufferpanel`, the configured SQLite DB (plus `-wal`/`-shm`/`-journal`), the systemd drop-in, and the install lock (without duplicating multi-GB game server worlds under `/var/lib/pufferpanel/servers`), verifies `GET /api/config` readiness and strict unit listener ownership (both web and, when exposed, SFTP), syncs SFTP firewall rules, commits `.af-version` and `/install/.pufferpanel.lock`, updates the rollback `.deb` cache, and tightens/prunes vendor DB backup copies (`database.db.<N>.backup`, keeping the newest 2 validated copies at mode `0600`).
- If an upgrade fails activation, readiness, or listener verification, the installer restores `config.json` and the SQLite DB snapshot while `pufferpanel.service` is runtime-masked **before** downgrading to the verified cached previous `.deb`, re-verifies the restored state afterward, rolls back any firewall changes, and restores the prior service enabled/active state.
- Ordinary removal (`DELETE_DATA=false`) stops/disables the service, closes any AetherFlow SFTP firewall rules, and runs `apt-get remove pufferpanel` while retaining `/etc/pufferpanel`, `/var/lib/pufferpanel` (database + game servers), `/etc/aetherflow-pufferpanel`, and the `pufferpanel` user.
- **Explicit purge (`DELETE_DATA=true`)**: Validates that none of the purge paths (`/etc/pufferpanel`, `/var/lib/pufferpanel`, `/var/log/pufferpanel`, `/var/www/pufferpanel`, `/var/backups/aetherflow-pufferpanel`, `/etc/aetherflow-pufferpanel`) are symlinks, have symlinked ancestors, are mountpoints, or contain mountpoints beneath them before invoking `apt-get purge pufferpanel`, then removes all PufferPanel data, config, initial credentials, rollback `.deb` cache, and the `pufferpanel` system account.
  > **Data loss warning**: `DELETE_DATA=true` **permanently deletes all game server worlds (`servers/`) and in-app backups (`backups/`) with no undo**. AetherFlow's package snapshot policy intentionally excludes `servers/`, `backups/`, `cache/`, and `binaries/` as bulk payloads — export or back up your game worlds externally before purging.
