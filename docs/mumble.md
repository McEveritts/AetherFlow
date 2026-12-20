# Mumble Server (`mumble`)

Native low-latency encrypted VoIP server installed from the distribution `mumble-server` APT package.

> [!IMPORTANT]
> **Open Voice Server by Default**: On fresh installations, `serverpassword=` is left empty so clients can connect to the configured TCP+UDP port (`64738` by default) without a shared server password and register certificates/accounts while `SuperUser` manages ACLs. If you want to restrict connections with a shared password immediately, set `AF_MUMBLE_SERVER_PASSWORD` during a direct install (written using Qt `QSettings` INI quoting/escaping) or set `serverpassword="<your-password>"` in the INI file after installation.

## Overview

- **Package ID**: `mumble`
- **APT Package**: `mumble-server`
- **Systemd Unit**: `mumble-server.service`
  - **Debian 13 / Ubuntu 24.04+ (Mumble 1.5.x)**: Uses the distribution vendor unit (`/usr/lib/systemd/system/mumble-server.service`).
  - **Debian 12 / Ubuntu 22.04 (Mumble 1.3.x)**: The distribution package ships only a SysV init script (`/etc/init.d/mumble-server`) whose `systemd-sysv-generator` wrapper (`RemainAfterExit=yes`, running as `root`) cannot operate under `af-runner`'s unprivileged systemd sandbox drop-in. When no vendor unit exists in `/usr/lib/systemd/system` or `/lib/systemd/system`, the installer creates a hardened native unit at `/etc/systemd/system/mumble-server.service` (`Type=simple`, `User=mumble-server`, `Group=mumble-server`, `ExecStart=/usr/sbin/murmurd -fg -ini /etc/mumble-server.ini`, `RuntimeDirectory=mumble-server`, `Restart=on-failure`) carrying the AetherFlow ownership marker. The installer refuses to overwrite a non-AetherFlow `/etc/systemd/system/mumble-server.service` unit. During a distro upgrade (e.g. Debian 12 -> 13 / Ubuntu 22.04 -> 24.04) where a vendor unit appears, the installer removes only its own marked `/etc` unit (and marked drop-ins) and reloads systemd before detecting the migrated config/binary. The remover disables the unit before removing only AetherFlow-marked unit/drop-in files (never deleting operator-managed units or drop-ins).
- **Service User / Group**: `mumble-server:mumble-server` (`/var/log/mumble-server` preserves `mumble-server:adm` when the `adm` group exists)
- **Protocol Port**: `64738` TCP + UDP by default, overridable via `AF_APP_PORT` / `AETHERFLOW_APP_PORT`
  - **Allowed Range**: Unprivileged ports **`1024..65535`** only. Privileged ports (`< 1024`) are rejected because the AetherFlow systemd sandbox drop-in clears `CAP_NET_BIND_SERVICE`.
  - **Update / Reinstall Port Behavior**: Unset or `AF_APP_PORT=0` preserves the existing configured port in the INI file. An explicit unprivileged `AF_APP_PORT` (`1024..65535`) applies on `install`, `update`, and `reinstall` (rewriting `port=`, verifying readiness on the new port, and resyncing firewall rules — including migrating off a previously configured privileged `< 1024` port).
- **Bind Address**: All interfaces (`0.0.0.0` / `::`, native Mumble protocol; not proxied behind Apache)
- **Firewall**: Automatically opens `<port>/tcp` and `<port>/udp` tagged `AetherFlow: mumble` (IPv4 + IPv6 on active UFW or iptables/ip6tables fallback) after readiness verification and version commit, rolls back firewall changes on post-sync failure (re-syncing `64738` if an active previous install omitted `port=`, and emitting an `incomplete_rollback` failure receipt if firewall rollback fails), and closes them on uninstall.
- **RPC Listeners**: All active `ice`, `grpc`, and `dbus` listeners at the top level (including under `[General]`, the Qt `QSettings` top-level section; `[%General]` is the separate `"General/"` group and is left untouched) are disabled in the configuration by default. This also happens on every update/reinstall (the vendor config ships Ice enabled without a write secret); the installer prints a warning for each setting it disables in an existing configuration, so re-enable Ice/gRPC afterwards if a bot or admin tool needs it (loopback only, with `icesecretwrite`).
- **SuperUser password sources**: the first NONEMPTY value of `AF_MUMBLE_SUPERUSER_PASSWORD`, `AF_CONFIG_PASS`, then `AF_PASS` (exported-but-empty variables are ignored). Without one, a random SuperUser password is generated when the database has none yet (never the AetherFlow master password); it is stored in the 0600 credentials receipt.

## Paths by Distribution

| Path | Debian 12 / Ubuntu 22.04 (`1.3.x`) | Debian 13 / Ubuntu 24.04+ (`1.5.x`) |
| :--- | :--- | :--- |
| Server binary | `/usr/sbin/murmurd` | `/usr/bin/mumble-server` |
| Systemd unit | `/etc/systemd/system/mumble-server.service` (AetherFlow native unit) | `/usr/lib/systemd/system/mumble-server.service` (vendor unit) |
| Configuration | `/etc/mumble-server.ini` (`0640 root:mumble-server`) | `/etc/mumble/mumble-server.ini` (`0640 root:mumble-server`) |
| SQLite database | `/var/lib/mumble-server/mumble-server.sqlite` | `/var/lib/mumble-server/mumble-server.sqlite` |
| Version receipt | `/var/lib/aetherflow/mumble/.af-version` (root-owned) | `/var/lib/aetherflow/mumble/.af-version` (root-owned) |
| SuperUser receipt | `/opt/AetherFlow/logs/mumble_credentials.txt` (`0600 root:root`) | `/opt/AetherFlow/logs/mumble_credentials.txt` (`0600 root:root`) |
| Logs | systemd journal (`journalctl -u mumble-server`; with `-fg`, `murmurd` 1.3.4 ignores `logfile=`) | systemd journal (`journalctl -u mumble-server`) |

## SuperUser & Server Password

### SuperUser Account

Because `af-runner` strips `AF_CONFIG_PASS` from package runner environments and Mumble listens on a publicly reachable port, the installer **never** falls back to the AetherFlow `MASTER_PASS` for Mumble's `SuperUser` account:

- When the Mumble SQLite database does not yet have a `SuperUser` password, the installer generates a cryptographically random printable-ASCII password (<= 64 characters), sets it via stdin (`-readsupw`, never passed on argv, executed under a clean `env -i` environment), and saves it privately in **`/opt/AetherFlow/logs/mumble_credentials.txt`** (`0600`, `root:root`). Only the receipt path is printed; the password itself is never logged or printed.
- For **direct root CLI runs**, you may supply an explicit password via `AF_MUMBLE_SUPERUSER_PASSWORD` or `AF_CONFIG_PASS` (printable ASCII `0x20..0x7E` only, maximum 254 bytes due to Mumble's `fgets(255)` + `QLatin1String` handling, no newlines).
- **Updates and reinstalls** inspect the SQLite database directly and preserve an existing `SuperUser` password — as well as an explicitly disabled `SuperUser` account (`-disablesu`, where the `user_id = 0` row exists with `pw = NULL`) — by default, unless `AF_KEEP_EXISTING_SECRETS` is not truthy and either an explicit password or `AF_FORCE_PASSWORD_ROTATION=1` is supplied.
- To retrieve the generated `SuperUser` password as `root`:

```bash
sudo cat /opt/AetherFlow/logs/mumble_credentials.txt
```

- To rotate the `SuperUser` password manually without recording it in shell history or process arguments, **stop the service first** so SQLite is quiescent, prompt silently with `read -r -s`, and restart:

```bash
# Stop mumble-server before modifying SQLite directly
sudo systemctl stop mumble-server

# Prompt silently (avoids shell history and command-line argv exposure)
IFS= read -r -s -p 'New Mumble SuperUser password: ' MUMBLE_SUPW; echo

# Debian 13 / Ubuntu 24.04+
printf '%s\n' "$MUMBLE_SUPW" | sudo runuser -u mumble-server -- env -i PATH=/usr/sbin:/usr/bin:/sbin:/bin LC_ALL=C /usr/bin/mumble-server -ini /etc/mumble/mumble-server.ini -readsupw

# Debian 12 / Ubuntu 22.04
# printf '%s\n' "$MUMBLE_SUPW" | sudo runuser -u mumble-server -- env -i PATH=/usr/sbin:/usr/bin:/sbin:/bin LC_ALL=C /usr/sbin/murmurd -ini /etc/mumble-server.ini -readsupw

unset MUMBLE_SUPW
sudo systemctl start mumble-server
```

Update or remove `/opt/AetherFlow/logs/mumble_credentials.txt` after rotating manually so the receipt does not hold a stale password.

### Optional Server Password (`serverpassword`)

By default, **`serverpassword=` is empty** (open public voice server). To require a shared password for all unregistered connections:

- **At install time (direct run)**: Set `AF_MUMBLE_SERVER_PASSWORD=<your-password>` in the environment before running `installpackage-mumble` (rejects control characters and writes `serverpassword="..."` using Qt `QSettings` INI quoting/escaping into the `0640 root:mumble-server` INI file so commas, semicolons, quotes, backslashes, leading/trailing spaces, and leading `@` round-trip intact).
- **After installation**:
  1. Edit `/etc/mumble/mumble-server.ini` (Debian 13 / Ubuntu 24.04+) or `/etc/mumble-server.ini` (Debian 12 / Ubuntu 22.04).
  2. Set `serverpassword="<your-password>"` at the top level (before `[Ice]`, escaping `\` and `"` per Qt `QSettings` INI syntax if present) while keeping file permissions `0640` owned by `root:mumble-server`.
  3. Restart the service: `sudo systemctl restart mumble-server`.

Operator edits to `serverpassword`, `welcometext` (including clearing it to empty), `users`, `bandwidth`, TLS certificates, and custom `host` bindings (including whitespace-separated multiple IPv4/IPv6 addresses and resolvable hostnames) are preserved across updates and reinstalls. During readiness verification, the installer splits `host=` on whitespace, resolves any hostnames with `getent ahosts` (`LC_ALL=C`), and requires `mumble-server.service` to own both TCP and UDP listeners covering every resolved address (or any unit-owned listener on the configured port when `host=` is empty or a wildcard).

## Uninstall & Data Retention

- **Standard uninstall** (`DELETE_DATA=false`): Stops and disables `mumble-server.service` before deleting any AetherFlow-marked `/etc/systemd/system/mumble-server.service` unit or marked drop-ins (leaving any operator-managed unit or drop-ins untouched), closes `AetherFlow: mumble` firewall rules, removes the `mumble-server` APT package (`apt-get remove`) and version receipt(s) (`/var/lib/aetherflow/mumble/.af-version` and any legacy `/var/lib/mumble-server/.af-version`), and retains `/var/lib/mumble-server`, configuration files, `/opt/AetherFlow/logs/mumble_credentials.txt`, and the `mumble-server` system user.
- **Full purge** (`DELETE_DATA=true`): Runs `apt-get purge mumble-server`, removes `/var/lib/mumble-server`, `/var/log/mumble-server`, `/etc/mumble`, `/etc/mumble-server.ini`, `/etc/default/mumble-server`, `/opt/AetherFlow/logs/mumble_credentials.txt`, `/var/lib/aetherflow/mumble/.af-version`, `/var/backups/aetherflow-mumble*`, and the `mumble-server` system user.
  - **Note**: Transaction recovery snapshots retained under `/var/backups/aetherflow-recovery` (only kept on disk if an earlier rollback could not complete cleanly) are **not** automatically removed by package purge and must be inspected and cleaned up manually by an administrator.
