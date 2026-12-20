# Radicale (CalDAV / CardDAV)

Native AetherMarketplace package for [Kozea/Radicale](https://radicale.org/), installed in a root-owned isolated Python virtualenv under `/opt/radicale/.venv` with hash-verified prebuilt PyPI wheels (`pip install --require-hashes --no-deps --only-binary=:all:`).

## Service & Network

- **Systemd unit**: `af-radicale.service` runs `/opt/radicale/.venv/bin/python -I -m radicale --config /etc/radicale/config` as unprivileged `radicale:radicale` with `ProtectSystem=strict`, `NoNewPrivileges=yes`, zero capabilities, `ProtectProc=invisible`, `ProcSubset=pid`, `ProtectHostname=yes`, `RemoveIPC=yes`, `RestrictAddressFamilies=AF_UNIX AF_INET AF_INET6`, `SystemCallFilter=@system-service`, and `ReadWritePaths=/var/lib/radicale`.
- **Default listener**: `127.0.0.1:8520` (loopback-only).
  - `AF_APP_PORT` overrides the port (validated `1024..65534` without leading zeros; Radicale rejects port `65535`). Direct CLI updates without `AF_APP_PORT` preserve an existing custom port from `[server] hosts`.
  - `AF_BIND_ADDRESS` accepts only `127.0.0.1` because the AetherFlow Apache subdomain gateway proxies exclusively to `127.0.0.1:<port>`. Non-`127.0.0.1` addresses (including `::1`, `127.0.0.2`, wildcards `0.0.0.0`/`::`, IPv4-mapped IPv6 forms, non-loopback IPs, and hostnames) are rejected.
  - The primary listener in `[server] hosts` is always `127.0.0.1:<port>`. Extra loopback listeners (such as `[::1]:<port>`) in `/etc/radicale/config` are preserved on update (and updated to the new port when `AF_APP_PORT` changes from the old primary port); non-loopback, wildcard, and IPv4-mapped extra listeners fail closed.
- **Built-in WSGI server**: Radicale intentionally uses its built-in WSGI server behind the AetherFlow Apache2 reverse proxy on `127.0.0.1` rather than widening the hash-pinned PyPI dependency closure with `cheroot` or `hypercorn`. On startup Radicale logs a benign upstream warning (`The built-in server is meant for local testing, not for production: set [server] type = cheroot or hypercorn`); this is expected and acceptable because Apache2 terminates external TLS, buffers slow clients, and fronts all public traffic before proxying over loopback.
- **Gateway & Auth**: Proxied through the AetherFlow Apache subdomain gateway without AetherFlow basic auth so CalDAV/CardDAV clients authenticate directly against Radicale's own HTTP Basic Auth (`htpasswd` with `bcrypt` and `cache_logins = True`). Because `remote_ip_source` defaults to `REMOTE_ADDR`, Radicale logs `127.0.0.1` for proxied requests; inspect the Apache vhost access logs for external client IPs.
- **Readiness endpoint**: Always probes `http://127.0.0.1:<port>/.web/` (matching the Apache gateway upstream target), even when extra loopback listeners are configured.
- **Distro conflict & foreign config adoption**: The installer refuses to run if the distro `radicale` APT package is installed or left in `config-files` state (run `apt-get purge radicale` first). Pre-existing `/etc/radicale/config` files without an AetherFlow ownership marker (`/etc/radicale/.af-managed` or the AetherFlow header) fail closed unless you explicitly opt in with `AF_ADOPT_EXISTING_CONFIG=1`. Adopted configs whose `[storage] filesystem_folder` points outside `/var/lib/radicale` are refused before mutation because `af-radicale.service` runs with `ProtectSystem=strict` and `ReadWritePaths=/var/lib/radicale`. Adopting transfers ownership to AetherFlow (writing `/etc/radicale/.af-managed`), so a later purge with `DELETE_DATA=true` will remove the adopted `/etc/radicale` configuration and `/var/lib/radicale` collections.

## Files & Data

- `/opt/radicale/.venv` (`root:root`, read-only to `radicale`) — isolated Python virtualenv + `/opt/radicale/.af-version` receipt.
- `/etc/radicale/config` (`0640 root:radicale`) — server, auth (`htpasswd`, `bcrypt`, `cache_logins = True`, auth rate limiting), rights (`owner_only`), storage (`multifilesystem`, `filesystem_fsync = True`), web (`internal`), and logging (`mask_passwords = True`). Updates rewrite only `[server] hosts` (supporting both `=` and `:` delimiters and multi-line values) and preserve all other operator edits.
- `/etc/radicale/users` (`0640 root:radicale`) — bcrypt-hashed htpasswd credentials (`htpasswd_encryption = bcrypt`, compatible with Python 3.9–3.14+ without the removed stdlib `crypt` module).
- `/etc/radicale/credentials.txt` (`0600 root:root`) — generated initial password receipt, readable **only from a root shell** (not exposed in the panel UI and unreadable by the `radicale` service user). Created only when neither `AF_PASS` nor `AF_CONFIG_PASS` is supplied during initial user provisioning (or during a direct CLI forced rotation).
- `/var/lib/radicale/collections` (`0750 radicale:radicale`) — persistent calendars, contacts, and tasks.

## Credentials, Password Rotation, Updates & Removal

- **Runner credential handling**: When invoked through `af-runner` (panel actions), the runner always strips `AF_CONFIG_PASS` and `AF_CONFIG_USER`. On `install`, an operator-supplied `AF_PASS` sets the initial admin password (suppressing `/etc/radicale/credentials.txt`); otherwise a 192-bit CSPRNG password is generated and written to `/etc/radicale/credentials.txt` (`0600 root:root`). On `update` and `reinstall`, `af-runner` forces `AF_KEEP_EXISTING_SECRETS=1` and strips `AF_PASS`, so existing users and passwords are always preserved.
- **Rotating a password or adding users**:
  1. **Direct `/etc/radicale/users` edit (recommended)**: From a root shell, hash the new password via stdin using the managed venv (never passing the password on the command line):
     ```bash
     read -rs -p "New Radicale password: " pw; echo
     printf '%s' "$pw" | /opt/radicale/.venv/bin/python -I -c 'import sys, bcrypt; p = sys.stdin.buffer.read()[:72]; print(bcrypt.hashpw(p, bcrypt.gensalt(rounds=12)).decode())'
     unset pw
     ```
     Update or append `<username>:<hash>` in `/etc/radicale/users` (keeping `0640 root:radicale`), remove `/etc/radicale/credentials.txt` (for example `rm -f /etc/radicale/credentials.txt`) or update it if you keep a root-only receipt so no stale initial password remains, and then run `systemctl restart af-radicale.service` (clears the 15-second in-memory login cache).
  2. **Direct CLI installer rotation (outside `af-runner`)**: From a root shell, invoke `installpackage-radicale` with `AF_PACKAGE_ACTION=reinstall AF_KEEP_EXISTING_SECRETS=0 AF_FORCE_PASSWORD_ROTATION=1` (generates a new password and updates `/etc/radicale/credentials.txt`) or with `AF_KEEP_EXISTING_SECRETS=0 AF_CONFIG_PASS=...` (sets an explicit password and removes any stale receipt). Other operator-added accounts in `/etc/radicale/users` are preserved.
- **Update & Reinstall**:
  - Preserves `/var/lib/radicale/collections`, `/etc/radicale/users`, and operator edits in `/etc/radicale/config`.
  - `reinstall` without `AF_TARGET_VERSION` reinstalls the currently installed `.af-version` rather than implicitly upgrading.
  - Consistent with sibling AetherFlow installers, a successful `install`, `update`, or `reinstall` enables and starts `af-radicale.service` to verify live readiness before committing.
  - **Distro Python upgrades**: Because `/opt/radicale/.venv` links against the host's Python minor version, reinstall `radicale` after a distro upgrade that changes the system Python version (for example Debian 12 → 13).
- **Uninstall (`DELETE_DATA=false`)**: Removes `af-radicale.service`, `/opt/radicale`, and stale `/opt` Radicale build/backup directories, retaining `/var/lib/radicale`, `/etc/radicale`, and the `radicale` system account.
- **Purge (`DELETE_DATA=true`)**: Removes `/opt/radicale`, `/var/lib/radicale`, `/etc/radicale`, backups, and the `radicale` system account — including any foreign `/etc/radicale` configuration and `/var/lib/radicale` collections previously adopted with `AF_ADOPT_EXISTING_CONFIG=1`. If the distro `radicale` APT package is present (or `/etc/radicale` lacks AetherFlow ownership markers), the remover leaves `/etc/radicale`, `/var/lib/radicale`, and the `radicale` account untouched and removes only AetherFlow-owned artifacts.
