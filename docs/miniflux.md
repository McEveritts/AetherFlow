# Miniflux (`af-miniflux`)

AetherFlow installs Miniflux natively from official Linux single-binary GitHub releases (`miniflux/v2`, requiring `>= 2.2.9` for `/readiness`) backed by PostgreSQL under a dedicated unprivileged system account (`miniflux:miniflux`).

## Runtime Layout

- **Application tree:** `/opt/miniflux` (`root:root`, `0755`)
  - Binary: `/opt/miniflux/miniflux` (`0755`, selected from `miniflux-linux-{amd64,arm64,armv7}`)
  - Version receipt: `/opt/miniflux/.af-version` (`0644`, committed only after `/readiness` succeeds)
- **Service unit:** `/etc/systemd/system/af-miniflux.service`
  - Default bind: `127.0.0.1:8403` (`LISTEN_ADDR=127.0.0.1:8403`).
  - Launches `ExecStart=/opt/miniflux/miniflux -c /etc/miniflux/miniflux.conf` directly (no `EnvironmentFile=`) so Miniflux's own config parser is the single source of truth.
  - Hardened with `NoNewPrivileges=yes`, `ProtectSystem=strict`, `ProtectHome=yes`, `PrivateTmp=yes`, `PrivateDevices=yes`, `CapabilityBoundingSet=`, `MemoryDenyWriteExecute=yes`, `SystemCallFilter=@system-service`, `UMask=0077`, and `ReadWritePaths=/var/lib/miniflux`.
- **Configuration:** `/etc/miniflux/miniflux.conf` (`root:miniflux`, `0640`; `/etc/miniflux` `0750`)
  - Carries `# Miniflux configuration (AetherFlow Managed)`.
  - Synchronizes `LISTEN_ADDR`, strips conflicting `PORT=` lines (which override `LISTEN_ADDR` upstream), and backfills missing or empty `RUN_MIGRATIONS`, `TRUSTED_REVERSE_PROXY_NETWORKS`, `MEDIA_PROXY_PRIVATE_KEY`, and `BASE_URL` (when `get_base_domain` resolves) while preserving `DATABASE_URL` and operator settings.
- **PostgreSQL & Admin Seeding:** On fresh installs — and on unlocked retained-config recovery runs where an app-role zero-user check (running as the configured Miniflux role with `--no-password` and `PGCONNECT_TIMEOUT=5`, never as `postgres` superuser) resolves unqualified `users` via `pg_catalog.to_regclass('users')` under the role's default `search_path` before pinning `search_path = pg_catalog`, fails closed if `users` resolves outside `public` or exists in `current_schemas(false)` outside `public` while `public.users` is absent (there is no override; move the table to `public` before an unlocked reinstall), and otherwise checks `SELECT 1 FROM public.users LIMIT 1` (with credentials pre-validated before staging/migration) — the initial administrator is seeded via a short-lived `0640` `root:miniflux` config inside a private tmpfs directory (`/run/miniflux-seed.XXXXXX`, `0750`), protected by `HUP`/`INT`/`TERM` traps (restoring the prior `HUP` trap afterwards) and swept post-flock alongside any stale `/etc/miniflux/.af-admin-seed.*` or `.af-config.*` regular files before staging/backup (warning on stderr if any matching seed artifact survives unlink/rmdir). The remover also sweeps stale `/run/miniflux-seed.*` directories after acquiring its flock and before `purge_system_user`.
- **Canonical data root:** `/var/lib/miniflux` (`miniflux:miniflux`, `0750`)
- **Database provenance record:** `/opt/AetherFlow/logs/miniflux_database_owner.json` (`root:root`, `0600`; `/opt/AetherFlow/logs` tightened to `0700`)

## PostgreSQL Provisioning & Provenance Model

- **Fresh installs:** Queries the local PostgreSQL server port (`SHOW port`), refuses if role or database `miniflux` already exists without a retained config, writes `/opt/AetherFlow/logs/miniflux_database_owner.json` (JSON containing `database`, `host`, `port`, `username`, and `password_sha256`) **before** `CREATE ROLE` so a hard crash mid-provisioning leaves a role that `DELETE_DATA` can clean up rather than an unowned one blocking retries (if `CREATE ROLE` or `CREATE DATABASE` is committed by the server but psql still fails, for example on a dropped connection, rollback drops the object only when it provably is ours: the role must carry the freshly generated verifier and the database must be owned by that fresh role), creates role `miniflux` using a pre-computed RFC 7677 `SCRAM-SHA-256` verifier derived from a 64-hex random password via stdin with `SET log_statement = 'none'` and stderr suppressed (so the plaintext password never reaches PostgreSQL server logs or installer logs), creates database `miniflux` with `TEMPLATE template0 ENCODING 'UTF8' LC_COLLATE 'C.UTF-8' LC_CTYPE 'C.UTF-8'` (compatible with non-UTF8 cluster defaults), and assigns `public` schema ownership.
- **Stale provenance protection:** On a fresh install (no `/etc/miniflux/miniflux.conf`), if `/opt/AetherFlow/logs/miniflux_database_owner.json` already exists, the installer refuses **before any mutation** with recovery instructions (`DELETE_DATA=true removepackage-miniflux` or manual DB/role cleanup before deleting the record).
- **Retained-config ownership:** An existing `/etc/miniflux/miniflux.conf` is treated as AetherFlow-retained only when it contains `# ... AetherFlow Managed`, or when `/install/.miniflux.lock`, `/install/.miniflux.retained`, or `/opt/AetherFlow/logs/miniflux_database_owner.json` exists. Unmanaged (e.g. distro-packaged) configurations are refused before mutation.
- **Missing local PostgreSQL on retained install:** If a retained config points to a local PostgreSQL host (`127.0.0.1`, `localhost`, `::1`) on a host with no PostgreSQL server installed, the installer refuses **before** running `apt-get` rather than installing a blank cluster.
- **Migration backup & `sslmode` parity:** Before running `miniflux -c /etc/miniflux/miniflux.conf -migrate` on updates/reinstalls, the configured database is backed up via `backup_configured_database` and restored in a single transaction on migration or readiness failure without stopping PostgreSQL or affecting unrelated databases. Because Go `lib/pq` defaults to `sslmode=require` on TCP connections while libpq (`pg_dump`/`psql`) defaults to `prefer`, `PGSSLMODE=require` is exported automatically for backup/restore whenever a retained non-local TCP DSN omits `sslmode`.
- **Fresh-install rollback:** On fresh-install failure, newly created `miniflux` DB/role are dropped; if the PostgreSQL drop fails, `/opt/AetherFlow/logs/miniflux_database_owner.json` is intentionally preserved so the operator (or `DELETE_DATA=true removepackage-miniflux`) can retry cleanup.

## `DATABASE_URL` Forms Accepted and Refused

Both the installer and remover use the same strict parser for retained `miniflux.conf` files:

- **Accepted:**
  - PostgreSQL URIs with exact lowercase `postgres://` or `postgresql://` schemes, explicit TCP host (`hostname`, IPv4, or bracketed IPv6 with an explicit `:port`, matching `lib/pq` `v1.12.3` `SplitHostPort`), optional ASCII port (`1..65535`, canonicalized with leading zeros stripped, default `5432`), explicit username, explicit password, single-leading-slash database path (`[A-Za-z_][A-Za-z0-9_]*`), and optional query parameters from `{sslmode, host, port, dbname, user, password}` (empty `host`, `dbname`, `user`, and `password` query parameters are ignored because `lib/pq` skips empty values; only empty `port` and `sslmode` are refused; `sslmode` must be in `{disable, allow, prefer, require, verify-ca, verify-full}`).
  - libpq `key=value` DSNs with keys from `{user, password, dbname, host, port, sslmode}`, supporting unquoted tokens and single-quoted values with backslash escapes (for example `user=miniflux host=127.0.0.1 dbname=miniflux password='my secret'`), bare IPv6 hosts (`host=::1`), canonicalized ASCII ports (`port=05432` -> `5432`), and case-insensitive `localhost` detection.
- **Refused (fail-closed pre-mutation / pre-purge):**
  - `DATABASE_URL_FILE` entries.
  - Non-comment configuration lines containing control characters (other than ASCII tab; a single trailing `\r` before `\n` for CRLF line endings is accepted, while interior or duplicate `\r` characters are refused) or non-ASCII Unicode whitespace (such as `\v`, `\f`, `U+0085`, `U+00A0`, `U+2028`, `U+2029`), or any configuration line of `65536` bytes or more (Go `bufio.Scanner` token limit).
  - Outer-quoted whole `DATABASE_URL` values (`DATABASE_URL="..."` or `DATABASE_URL='...'`), which `miniflux -c` does not strip.
  - Double quotes (`"`) inside `key=value` DSN values (lib/pq treats `"` literally rather than stripping it; use single quotes or URI percent-encoding).
  - Uppercase or mixed-case URI schemes (`POSTGRES://`, `Postgresql://`), double-slash URI paths (`//miniflux`), leading-hyphen hosts (`-host.example`), leading-hyphen/leading-dot usernames (`-user`, `.user`), IPv4-mapped or dotted IPv6 hosts (`[::ffff:192.0.2.1]:5432`, `[::ffff:c000:0201]:5432`, `host=::ffff:192.0.2.1`), bracketed hosts containing `.`, bracketed hosts (`[...]`) in `key=value` `host=` or URI query `?host=`, bracketed IPv6 URI hosts without an explicit port (`[::1]` without `:port`), unescaped `;` in URI query strings (use `&` and `%3B`), C0/C1 control characters or non-ASCII whitespace anywhere in the DSN, non-ASCII port digits, and explicitly empty `port=` / `sslmode=` values (`port=''`, `sslmode=''`, `?port=`, `?sslmode=`; empty `host`, `dbname`, `user`, and `password` query parameters are ignored).
  - Unix-socket hosts (`/run/postgresql`, `%2F...`) or omitted TCP host.
  - Missing explicit username or password (peer/trust auth), unsupported query/keyword parameters, duplicate or conflicting parameters, or non-PostgreSQL schemes (`mysql://`, `sqlite://`, etc.).

## Uninstall & `DELETE_DATA` Scope

- **Default uninstall (`DELETE_DATA=false`):** Stops and removes `af-miniflux.service` and `/opt/miniflux`, writes `/install/.miniflux.retained`, and preserves `/var/lib/miniflux`, `/etc/miniflux`, the PostgreSQL database/role, and `/opt/AetherFlow/logs/miniflux_database_owner.json` for reinstall.
- **Full purge (`DELETE_DATA=true`):**
  - When `/etc/miniflux/miniflux.conf` exists: parses `DATABASE_URL` and verifies exact match (host, port, database, username, and `password_sha256`) against `/opt/AetherFlow/logs/miniflux_database_owner.json` before stopping/dropping anything. Fails closed if provenance is missing, untrusted, or mismatched.
  - When `/etc/miniflux/miniflux.conf` is missing but `/opt/AetherFlow/logs/miniflux_database_owner.json` exists: validates the root-owned `0600` provenance record and queries live PostgreSQL to confirm `pg_database.datdba` matches the recorded role and that the role owns no other databases before dropping only the recorded database and role.
  - When neither config nor provenance exists: warns and skips PostgreSQL drop (any unmanaged DB/role is left untouched) while removing files, user, and lock.
  - Drops the database (`WITH (FORCE)` on PostgreSQL >= 13; `pg_terminate_backend` + `DROP DATABASE` on older servers) and role without stopping PostgreSQL or removing `postgresql` packages.
  - Deletes `/opt/AetherFlow/logs/miniflux_database_owner.json` **only after** `safe_rm_rf /var/lib/miniflux` and `safe_rm_rf /etc/miniflux` succeed, so retries after a mountpoint/filesystem refusal still have verified provenance.

## Environment Knobs

| Variable | Default | Description |
| :--- | :--- | :--- |
| `AF_APP_PORT` / `AETHERFLOW_APP_PORT` | `8403` | Listening TCP port (`1024..65535`). |
| `AF_BIND_ADDRESS` | `127.0.0.1` | Bind host/IP written to `LISTEN_ADDR` (`*` is rejected; IPv6 auto-bracketed; readiness probe normalizes `0.0.0.0` to `127.0.0.1` and `::`/`[::]` to `[::1]`). |
| `AF_TARGET_VERSION` | *(latest)* | Pin a specific `miniflux/v2` release tag (`>= 2.2.9` required; validated pre-mutation; `browser_download_url` and `.sha256` sidecars pinned to `https://github.com/miniflux/v2/releases/download/<tag>/`). |
| `AF_ALLOW_DOWNGRADE` | `0` | Set to `1` to permit installing an older version than `/opt/miniflux/.af-version`. |
| `AF_CONFIG_USER` / `MASTER_USER` | *(loaded from master creds)* | Initial Miniflux admin username on fresh installs (letters and digits, including Unicode letters/digits via Python `isalpha()`/`isdigit()`, plus `_`, `-`, `@`, and `.`; no leading/trailing whitespace or control characters). |
| `AF_CONFIG_PASS` / `AF_PASS` / `MASTER_PASS` | *(loaded from master creds)* | Initial Miniflux admin password on fresh installs or zero-user recovery runs (precedence: `AF_CONFIG_PASS` > `AF_PASS` > `MASTER_PASS`; 6..72 UTF-8 bytes for bcrypt; seeded via ephemeral `0640` tmpfs config under `/run/miniflux-seed.XXXXXX` and never persisted in `miniflux.conf`). |
| `AF_READINESS_ATTEMPTS` | *(helper default: 30)* | Override `/readiness` probe retry count (single bounded wait, no duplicate probe). |
| `AF_PG_READY_ATTEMPTS` / `AF_PG_READY_SLEEP` | `15` (install) / `10` (remove), `1`s | Local PostgreSQL readiness polling attempts and delay. |
| `DELETE_DATA` | `false` | Set to `true` in `removepackage-miniflux` to purge `/var/lib/miniflux`, `/etc/miniflux`, owned PostgreSQL DB/role, provenance record, and `miniflux` user. |
| `LOGFILE` | `/var/log/aetherflow/{install,remove}-miniflux.log` | Override installer/remover log file path (`psql` stderr routed via `af_logged_stderr`). |
