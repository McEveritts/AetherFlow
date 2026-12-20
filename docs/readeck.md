# Readeck (AetherMarketplace)

[Readeck](https://codeberg.org/readeck/readeck) is a self-hosted read-it-later and bookmark manager distributed as a standalone Go binary from Codeberg releases.

## Installation Layout

- **Service unit**: `/etc/systemd/system/af-readeck.service` (hardened systemd unit compatible with `af-runner`'s `go` sandbox drop-in; `ReadWritePaths` includes `/var/lib/readeck` plus optional `-`-prefixed, systemd-escaped paths for any operator-configured external `main.data_directory` or SQLite directory)
- **Custom data / SQLite locations**: `main.data_directory` defaults (upstream) to `data` relative to the working directory, i.e. `/var/lib/readeck/data`, when the key is absent; the AetherFlow-generated config sets it to `/var/lib/readeck` explicitly. Relative `sqlite3:` sources resolve against `/var/lib/readeck`. A custom directory outside `/var/lib/readeck` must be a dedicated directory owned by (or writable for) the `readeck` user — the installer does not chown it — and may not live under `/home`, `/root` or `/run/user` (hidden by `ProtectHome`) or be a system/shared directory such as `/etc`, `/usr`, `/var`, `/var/lib`, `/opt`, `/srv` or `/mnt` itself; `..` segments are refused.
- **Missing database**: if the SQLite database file is gone, install, update and reinstall all seed the admin from the AetherFlow master credentials into the new empty database instead of leaving `/onboarding` open.
- **Service user / group**: `readeck:readeck` (unprivileged system account, shell `/usr/sbin/nologin`, home `/var/lib/readeck`)
- **Application tree**: `/opt/readeck` (binary `/opt/readeck/readeck`, version receipt `/opt/readeck/.af-version`)
- **Configuration**: `/etc/readeck/readeck.toml` (`0640`, owned by `root:readeck`; service has read-only access)
- **Persistent data**: `/var/lib/readeck` (default SQLite database `db.sqlite3` plus archived bookmark assets; relative `sqlite3:` paths in `[database].source` resolve against `/var/lib/readeck`, the service working directory)
- **Default HTTP listener**: `127.0.0.1:8457` (behind the AetherFlow Apache2 subdomain gateway; host override via `AF_BIND_ADDRESS`, port override via `AF_APP_PORT`)
- **Health endpoint**: `GET <prefix>/api/info` over `http://` or `https://` matching `[server]` (`host`, `port`, `prefix`/`base_url`, and TLS `cert_file`+`key_file`)
- **TOML parser dependency**: uses Python's stdlib `tomllib` (Python 3.11+) and automatically installs `python3-tomli` on Ubuntu 22.04 / Python 3.10 hosts where `tomllib` is absent.

## Release Resolution & Verification

- Releases are resolved from the official Codeberg API (`https://codeberg.org/api/v1/repos/readeck/readeck`), first querying `/releases/latest` and falling back to `/releases?limit=10` (skipping drafts and prereleases).
- Asset URLs are strictly pinned to `https://codeberg.org/readeck/readeck/releases/download/<tag>/<asset>` and `<asset>.sha256`. Every download is verified against its upstream SHA-256 checksum before staging.
- Fallback to the pinned release version is **disabled by default**. Set `AF_ALLOW_RELEASE_FALLBACK=1` only when you explicitly want to allow falling back to the pinned release during a Codeberg API outage (never applied when `AF_TARGET_VERSION` is explicitly specified).
- Supported Linux Debian architectures: `amd64` (`linux-amd64`), `arm64` (`linux-arm64`), `armhf` (`linux-arm-5`), and `i386` (`linux-386`).

## Initial Admin Account, Onboarding Protection & Credential Rotation

- **Username rules (validated early before staging or stopping the service)**: 3–128 characters, no whitespace or control characters; if `@` is included, it must be a valid email address. Usernames shorter than 3 characters fail early with a clear error.
- **Password rules (validated early)**: passed strictly via stdin into a private `env:AF_READECK_ADMIN_PASS` variable (never command-line arguments or logs). Passwords with leading/trailing whitespace, control characters, or Readeck's hash-prefix syntax (`^\$\w+\$`) are rejected with a visible error.
- **Fresh install (fail-closed onboarding)**: requires usable credentials (`MASTER_USER` and a password from `AF_CONFIG_PASS` → `AF_PASS` → `MASTER_PASS` / pre-existing host `.master.creds`). Without usable credentials, fresh installation fails closed so Readeck's unauthenticated `<prefix>/onboarding` endpoint is never left open. To explicitly opt in to web UI onboarding, set `AF_READECK_ALLOW_ONBOARDING=1` (emits a visible warning). If the admin account unexpectedly already exists during a fresh install, the installer fails closed and rolls back.
- **Post-readiness onboarding check**: after `GET <prefix>/api/info` succeeds, the installer probes `GET <prefix>/onboarding` without following redirects. If it returns HTTP `200` (zero users in the database) without `AF_READECK_ALLOW_ONBOARDING=1`, the installer fails and rolls back (this also guards updates over an empty database).
- **Updates, reinstalls & `af-runner` behavior**:
  - `af-runner` always strips `AF_CONFIG_USER` and `AF_CONFIG_PASS`, always supplies `AF_APP_PORT`, and on `update`/`reinstall` forces `AF_KEEP_EXISTING_SECRETS=1` and strips `AF_PASS`.
  - Consequently, on `update` and `reinstall` (and on `install` over retained config/data without rotation flags), existing credentials are retained and the `readeck user -dry-run` probe is skipped completely (avoiding running migrations outside the sandbox).
  - Password rotation is only possible via explicit CLI/manual flags (or `install` with explicit `AF_PASS`) when `AF_KEEP_EXISTING_SECRETS` is **not** truthy (`1`, `true`, `yes`, `on`) **and** either `AF_CONFIG_PASS`/`AF_PASS` is non-empty or `AF_FORCE_PASSWORD_ROTATION=1`.
  - When rotating an **existing** user's password, the installer passes only `-password env:AF_READECK_ADMIN_PASS` (omitting `-group admin` and `-email`) so a demoted user's role or custom email is never overwritten.

## Backups, Updates & Database Support

- On updates, the installer preserves the configured `[server].port` unless `AF_APP_PORT` is explicitly provided, edits `[server]` in place without duplicating sections, and validates the resulting TOML before restarting `af-readeck.service`.
- **Bookmark archive exclusion**: both the package installer's rollback snapshots (scoped to `/etc/readeck/readeck.toml` and the configured SQLite database plus `-wal`/`-shm` sidecars) and the AetherFlow backend runtime snapshot policy exclude `/var/lib/readeck/bookmarks` (archived article zips) as bulk payload.
- **Database support level**:
  - **SQLite (default, primary supported backend)**: `/var/lib/readeck/db.sqlite3` (or operator-configured `sqlite3:` path) is snapshotted and restored automatically on update rollback.
  - **PostgreSQL (operator-configured)**: if `/etc/readeck/readeck.toml` configures a TCP PostgreSQL `[database].source` (`postgres://...` only — Readeck 0.23 registers just the `postgres` and `sqlite3` drivers, so `postgresql://` and `sqlite:` sources are refused up front because Readeck itself would exit — with explicit host, database name matching `[A-Za-z0-9_]+`, username, and password, and supported query parameters such as `sslmode`), the installer ensures `postgresql-client` (`pg_dump`/`psql`) is available and takes a transactional pre-migration backup via the shared `backup_configured_database` helper while `af-readeck.service` is stopped and **before** running any new-binary command. If backup fails or the DSN uses unsupported options (such as Unix sockets or peer/trust auth without a password), the update is refused cleanly before migrating; if activation or verification fails after backup, the PostgreSQL database is restored transactionally on rollback.

## Uninstall & Data Retention

- **Default uninstall**: stops and removes `af-readeck.service` and `/opt/readeck` while retaining `/var/lib/readeck`, `/etc/readeck/readeck.toml`, backups, and the `readeck` system account. Re-installing afterward preserves `secret_key` and existing users without failing as a fresh-install conflict.
- **Full purge (`DELETE_DATA=true`)**: additionally removes `/var/lib/readeck`, `/etc/readeck`, archive backups, and the `readeck` user/group. **Custom external SQLite paths, custom `main.data_directory` paths outside `/var/lib/readeck`, and external/PostgreSQL databases are left intact** and must be removed manually by the operator if no longer needed.
