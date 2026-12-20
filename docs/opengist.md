# Opengist (AetherMarketplace)

[Opengist](https://github.com/thomiceli/opengist) is a self-hosted pastebin powered by Git. Each gist is backed by a Git repository alongside a SQLite database under `/var/lib/opengist`.

## Installation Layout

- **Service unit**: `/etc/systemd/system/af-opengist.service`
- **Service user / group**: `opengist:opengist` (unprivileged system account, shell `/usr/sbin/nologin`, home `/var/lib/opengist`)
- **Application tree**: `/opt/opengist` (binary `/opt/opengist/opengist`, version receipt `/opt/opengist/.af-version`)
- **Configuration**: `/etc/opengist/config.yml` (`0640`, owned by `root:opengist`)
- **Persistent data**: `/var/lib/opengist` (`opengist.db`, `repos/`, `sessions/`, `index/`, `custom/`, `symlinks/`, `.gitconfig`)
- **Default HTTP listener**: `127.0.0.1:8458` (behind the AetherFlow Apache2 subdomain gateway, which always proxies to `127.0.0.1:<port>`; host override via `AF_BIND_ADDRESS`, port override via `AF_APP_PORT`). Only IPv4/IPv6 literals and `localhost` are accepted (other hostnames are rejected early). By default, only `127.0.0.1` (`localhost`) or a wildcard (`0.0.0.0` or `::`) is allowed; specific non-loopback IPs, `::1`, and non-`127.0.0.1` loopback addresses (`127.0.0.x`) are refused early unless `AF_OPENGIST_ALLOW_DIRECT_BIND=1` is set via direct root CLI (which warns that the Apache gateway route will not reach the direct bind address).
- **Minimum supported version**: Opengist `1.16.0` or newer (required for security fixes including `GHSA-9mjv-vm4v-484w`, `opengist admin create-user`, and string `ssh.git-enabled` modes). Earlier `AF_TARGET_VERSION` values are rejected up front.
- **Health endpoint & listener ownership**: `GET /healthcheck` (returns HTTP `200` when Opengist and its database are healthy; `AF_OPENGIST_READINESS_ATTEMPTS`, default `30`, bounds the initial readiness probe before `finish_app_archive_update` performs its final 30-attempt confirmation check). Before restarting `af-opengist.service`, the installer refuses any foreign TCP listener on the target port/address (failing closed on `/proc` errors), and after readiness it verifies exclusive unit ownership via `af_listener_owned_by_unit` for the exact probe IP literal (mapping `localhost` to `127.0.0.1`) before committing `.af-version` and `/install/.opengist.lock`. When `AF_OPENGIST_ALLOW_DIRECT_BIND=1` is used, the installer also refuses any foreign listener on `127.0.0.1:<port>` both before restart and after each ownership check so a local squatter cannot capture gateway traffic.

## Authentication & Initial Admin Account

When Opengist uses SQLite and the configured SQLite database file does not yet exist (whether on a fresh install or with a pre-existing `/etc/opengist/config.yml` whose SQLite database was removed or not yet created):

1. The installer seeds the initial administrator account from `MASTER_USER` and the AetherFlow master password (`MASTER_PASS`) using `opengist --config /etc/opengist/config.yml admin create-user --username <user> --password-stdin --admin` under a clean `env -i` environment. The password is passed exclusively via stdin and never on command-line arguments or in logs.
   - Note: `aetherflow-runner.service` strips `AF_CONFIG_PASS`, so runner-initiated installs always use `MASTER_PASS` (`AF_CONFIG_PASS` is only honored during direct root CLI runs).
2. **Username mapping**: Opengist accepts usernames of 1–24 ASCII alphanumeric and dash characters (`[A-Za-z0-9-]`, containing at least one letter or digit, and excluding exact lowercase reserved route names `api`, `assets`, `init`, `healthcheck`, `preview`, `metrics`, `mfa`, `webauthn`, `oauth`). AetherFlow usernames (which may include `_` or exceed 24 characters) are mapped deterministically:
   - Replace `_` with `-`
   - Truncate to 24 characters
   - Strip leading and trailing `-`
   - Whenever the effective Opengist username differs from `MASTER_USER`, the installer emits a warning and reports the effective admin username in its final progress message.
3. **Fail-closed default**: If the mapped username is empty, invalid, or reserved, or if no password is available when seeding a missing SQLite database, installation fails with an explicit error unless `AF_OPENGIST_ALLOW_SIGNUP=true` is set. When `AF_OPENGIST_ALLOW_SIGNUP=true` is set without seedable credentials, the installer skips seeding and warns that `/-/register` is open and the first registrant becomes admin.
4. Immediately after seeding, the installer sets `disable-signup = 1` in the `admin_settings` table of the configured SQLite database (unless `AF_OPENGIST_ALLOW_SIGNUP=true`) and verifies that the SQLite database exists, contains exactly one admin matching the seeded username, and has signup disabled.
   - After installation, administrators can toggle **Disable signup** (and **Require login** or invitations) at any time from Opengist's **Admin Panel → Configuration** web UI.
5. **Existing databases, password rotation & external PostgreSQL/MySQL**:
   - When the configured SQLite database already exists, automated seeding is skipped and existing users, passwords, repositories, `secret-key`, and signup policies are preserved untouched.
   - **Manual password rotation**: Setting `AF_CONFIG_PASS` or `AF_FORCE_PASSWORD_ROTATION=1` against an existing database emits a warning and does **not** rotate the password automatically, because upstream `opengist admin reset-password` only accepts the new password via command-line arguments (which would expose it in host process listings). To rotate an admin password safely:
     - Sign in to the Opengist web UI and change the password in **Settings → Security** (or **Admin Panel → Users**).
     - If locked out of the admin account, create a temporary admin safely via stdin (`printf '%s\n' '<new-temp-pass>' | runuser -u opengist -- /opt/opengist/opengist --config /etc/opengist/config.yml admin create-user --username temp-admin --password-stdin --admin`), sign in via the web UI to reset the original admin account's password, and delete the temporary admin account.
   - If an existing SQLite database is present while `/etc/opengist/config.yml` is missing or empty, installation **fails closed** because regenerating `secret-key` invalidates active sessions and permanently prevents decrypting stored TOTP/MFA secrets (locking out MFA users). Restore the original `/etc/opengist/config.yml` or set `AF_OPENGIST_REGENERATE_SECRET=1` to explicitly opt into regenerating `config.yml` with a new `secret-key`.
   - For pre-configured external PostgreSQL or MySQL `db-uri` installs where Opengist has not previously been installed (no `/install/.opengist.lock`, no `/install/.opengist.retained` receipt, and no `/opt/opengist/.af-version`), automated SQLite seeding does not run and installation **fails closed** unless `AF_OPENGIST_ALLOW_SIGNUP=true` is set (acknowledging that an uninitialized external database would leave `/-/register` open so the first registrant becomes admin). Reinstalling after a retained uninstall preserves `/install/.opengist.retained` and succeeds without requiring `AF_OPENGIST_ALLOW_SIGNUP=true`.

## Configuration Validation, Updates & Rollback Backups

- **Retained config hardening & port retention**:
  - Updates without an explicit `AF_APP_PORT` preserve the existing `http.port` configured in `/etc/opengist/config.yml` (falling back to `8458` if unset). Passing an explicit `AF_APP_PORT` updates `http.port` and probes the new port. Leading-zero `http.port` values (such as `010000`) are rejected to prevent YAML 1.1 octal vs. Go `yaml.v3` decimal mismatches.
  - When a retained or pre-provisioned `/etc/opengist/config.yml` omits `http.host` or `ssh.git-enabled` (or sets them to YAML `null`/`~`), the installer writes `http.host: "127.0.0.1"` (or the explicit `AF_BIND_ADDRESS`) and `ssh.git-enabled: disabled` so Opengist does not silently fall back to upstream defaults (`0.0.0.0` HTTP and built-in SSH on `0.0.0.0:2222`). Existing wildcard `http.host` values (`""`, `*`, `0.0.0.0`, `::`, `::0`, `0:0:0:0:0:0:0:0`, `[::0]`, `::ffff:0.0.0.0`, etc.) are rewritten to `127.0.0.1` with a warning unless `AF_BIND_ADDRESS` is set explicitly. Hostnames other than `localhost` in `http.host` or `AF_BIND_ADDRESS` are rejected early, specific non-loopback IPs / `::1` / `127.0.0.x` require `AF_OPENGIST_ALLOW_DIRECT_BIND=1`, and bracketed IPv6 `http.host` values (such as `"[::1]"`) are rewritten without brackets so Go's `net.JoinHostPort` does not produce double brackets.
  - Pre-provisioned or retained configs with `ssh.git-enabled` set to any upstream built-in truthy value (`true`, `t`, `1`, `yes`, `on`, `builtin`, case-insensitive; default `ssh.host: 0.0.0.0`, `ssh.port: 2222`) or `metrics.enabled` set to any Go `yaml.v3` truthy boolean (`y`/`Y`/`yes`/`Yes`/`YES`/`on`/`On`/`ON`/`true`/`True`/`TRUE`; default `metrics.host: 0.0.0.0`, `metrics.port: 6158`) bound to wildcard or non-loopback addresses are preserved untouched, and the installer emits a visible warning (`[WARN]`) noting that those auxiliary listeners are exposed without automatic firewall sync.
  - Existing configs must set `opengist-home` explicitly (upstream defaults an unset value to `$HOME/.opengist`) to `/var/lib/opengist`, a sibling `/var/lib/opengist-*` directory (not nested under `/var/lib/opengist/`), or a dedicated directory under `/srv/*` or `/data/*` at least two levels deep, restricted to `[A-Za-z0-9._@+/-]` with no `//` or `/.` segments (preventing systemd specifier or whitespace/control-character injection). The same allowlist applies to SQLite `file:///...` parent directories outside `opengist-home`. Every existing ancestor directory must be root-owned and not group/other-writable or sticky, and pre-existing leaf directories are refused before modification unless already owned by `opengist` or root-owned and empty. Adopted pre-existing directories have their original ownership, mode, and emptiness recorded; on a failed fresh-install rollback, previously empty adopted directories are safely emptied (with `O_NOFOLLOW`, single-filesystem checks, and without following symlinks) before restoring original ownership/mode, and newly created intermediate parent directories (`0755`) are removed.
  - Configuration parsing uses `python3-yaml` (installed as a package dependency), walks composed top-level keys to reject non-plain-string keys (such as `!!binary`, quoted keys, or `<<` merge keys) and duplicate top-level keys up front, catches all parser/constructor exceptions generically so explicit tags (`!!int`/`!!float`/`!!bool`) can never leak secret values, and only inspects the keys the installer reads (`http.port`, `http.host`, `ssh.*`, `metrics.*`, `external-url`, `opengist-home`, `db-uri`, `db-filename`), ignoring types of all other upstream keys (such as `custom.static-links` lists, date-like `custom.name`, or `unix-socket-permissions: 0666`). When PyYAML is not yet present before the first install, the fallback parser restricts its strictness to those read keys (plus nested `http:`/`ssh:`/`metrics:` sections and duplicate top-level keys) while rejecting unread values that open a quote or `[`/`{` without closing on the same line. After writing or updating `/etc/opengist/config.yml` (and before seeding or restarting `af-opengist.service`), the installer re-reads `config.yml` strictly with PyYAML and fails closed if `http.host`, `http.port`, `ssh.git-enabled`, `opengist-home`, or any database field diverges from the preflight read.
  - Schemeless absolute `db-uri` values (e.g. `/path/to/opengist.db`, which upstream joins under `opengist-home`) and deprecated `db-filename` without an explicit `db-uri: ""` are rejected with an explicit message; use a relative filename or a `file:///...` URI.
- **Scoped rollback snapshot (SQLite)**: During updates, the installer snapshots `/opt/opengist`, `/etc/opengist/config.yml`, and `af-opengist.service` via `stage_app_archive`, and unconditionally backs up the configured SQLite database together with its `-wal`, `-shm`, and `-journal` sidecars after `af-opengist.service` stops via `backup_configured_database` (covering both `*.db` and non-`.db` SQLite filenames as well as hot `-journal` files left in `DELETE` journal mode). Git repositories under `/var/lib/opengist/repos` are not modified by upgrades and are intentionally excluded from rollback snapshots to avoid duplicating repository storage.
- **External PostgreSQL/MySQL backups**: Because Opengist database migrations are forward-only, external PostgreSQL/MySQL databases are backed up via AetherFlow's shared `backup_configured_database` helper while `af-opengist.service` is stopped (and restored automatically on rollback via `restore_configured_database`).
  - Before stopping `af-opengist.service`, the installer installs `postgresql-client` (for PostgreSQL) or `default-mysql-client` (for MySQL/MariaDB) if needed, verifies that `pg_dump`/`psql` or `mysqldump`/`mysql` are present, and rejects unsupported database names, `?host=` query parameters (which Opengist's `parseDBURI` ignores in favor of `?socket=` and the URI host), MySQL Unix socket URIs (`?socket=...`), and PostgreSQL Unix socket URIs without a password (`?socket=/...` or hostless URIs).
  - **PostgreSQL authentication & requirements**: Automated `pg_dump`/`psql` backup and rollback run as `root`, so PostgreSQL Unix socket `peer` authentication (Debian's default `local all all peer` in `pg_hba.conf`) cannot authenticate as the `opengist` database role and is refused at preflight. Configure `scram-sha-256` or `md5` password authentication in `pg_hba.conf` for the Opengist role and include the password in `db-uri` (percent-encoding special characters such as `/`, `@`, `#`, `?`), or connect over TCP `host:port`. The configured PostgreSQL role must be the **database owner** (`datdba`) of the configured database (with any non-`plpgsql` extensions owned by that role without configuration tables), and the host's `postgresql-client` (`pg_dump`/`psql`) major version must be **equal to or newer than** the PostgreSQL server major version.
  - If backup or preflight verification fails, the update aborts before starting the new binary.

## Enabling Git Over SSH (Optional)

Git over HTTP (`http.git-enabled: true`) works out of the box through the AetherFlow HTTPS subdomain gateway. Git over SSH is **disabled by default** (`ssh.git-enabled: disabled`), and no SSH port is opened in the host firewall. Only Opengist's built-in SSH server (`ssh.git-enabled: builtin`) is compatible with the hardened `ProtectSystem=strict` / `ProtectHome=true` systemd sandbox (`ssh.git-enabled: host` is not supported).

To enable Opengist's built-in SSH server (for example on TCP port `2222`):

1. Edit `/etc/opengist/config.yml`:
   ```yaml
   ssh.git-enabled: builtin
   ssh.host: "0.0.0.0"
   ssh.port: 2222
   # Optional: set if the SSH hostname differs from external-url
   # ssh.external-domain: "opengist.example.com"
   ```
2. Open the chosen TCP port in the host firewall using AetherFlow's package firewall helper (as root):
   ```bash
   source /opt/AetherFlow/current/packages/common.sh
   af_firewall_sync_package_ports opengist 2222/tcp
   ```
3. Restart Opengist:
   ```bash
   systemctl restart af-opengist.service
   ```

To disable SSH git access again, set `ssh.git-enabled: disabled` in `/etc/opengist/config.yml`, restart `af-opengist.service`, and close the firewall rule with `af_firewall_close_package opengist`.

## Uninstall & Data Retention

- **Default uninstall**: stops and removes `af-opengist.service`, closes any `AetherFlow: opengist` host firewall rules (`af_firewall_close_package opengist`; firewall removal failures are propagated), and removes `/opt/opengist` while retaining `/var/lib/opengist`, `/etc/opengist/config.yml`, backups, and the `opengist` system account.
- **Full purge (`DELETE_DATA=true`)**: additionally removes the default `/var/lib/opengist` and `/etc/opengist` directories, archive/state backups, and the `opengist` user/group. Custom `opengist-home` directories, SQLite `file:` database paths outside `/var/lib/opengist`, and external PostgreSQL/MySQL databases are not automatically deleted and must be removed manually by the operator if desired.
