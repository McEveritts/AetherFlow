# Gokapi (`af-gokapi`)

AetherFlow installs [Gokapi](https://github.com/Forceu/Gokapi) natively from official Linux ZIP releases (`Forceu/Gokapi`) using SQLite by default and a dedicated unprivileged system account (`gokapi:gokapi`). Release downloads are verified against the GitHub release asset `sha256:` digest (never synthesized from downloaded bytes).

## Runtime Layout & Hardening

- **Binary & version receipt:** `/opt/gokapi/gokapi` (`root:root`, `0755`), `/opt/gokapi/.af-version` (`0644`, committed only after readiness checks pass)
- **Service user:** unprivileged system account `gokapi:gokapi` (`/usr/sbin/nologin`, home `/var/lib/gokapi` with `--no-create-home`)
- **Systemd unit:** `/etc/systemd/system/af-gokapi.service`
  - `WorkingDirectory=/var/lib/gokapi`, `EnvironmentFile=/etc/gokapi/gokapi.env`
  - `ExecStartPre=/usr/bin/test -s /var/lib/gokapi/config/config.json`
  - Hardened with `UMask=0077`, `NoNewPrivileges=yes`, `ProtectSystem=strict`, `ProtectHome=true`, `PrivateTmp=yes`, `PrivateDevices=yes`, `ProtectClock=yes`, `ProtectKernelTunables=yes`, `ProtectKernelModules=yes`, `ProtectKernelLogs=yes`, `ProtectControlGroups=yes`, `ProtectHostname=yes`, `RestrictRealtime=yes`, `RestrictSUIDSGID=yes`, `LockPersonality=yes`, `ReadWritePaths=/var/lib/gokapi`, `ReadOnlyPaths=/opt/gokapi`
- **Default listener:** `127.0.0.1:8401` (`AF_APP_PORT` / `AETHERFLOW_APP_PORT` overrides the port in `1024..65535`; `AF_BIND_ADDRESS` overrides the bind host, including IPv6 and wildcard addresses normalized to loopback for readiness probing)
- **Environment & managed URL marker:**
  - `/etc/gokapi` (`root:gokapi`, `0750`)
  - `/etc/gokapi/gokapi.env` (`root:root`, `0600`): reconciles canonical `GOKAPI_CONFIG_DIR`, `GOKAPI_DATA_DIR`, `GOKAPI_PORT`, and `GOKAPI_TRUSTED_PROXIES` (`127.0.0.1,::1` unless customized), strips `GOKAPI_CONFIG_FILE` so Gokapi cannot be redirected into the unauthenticated setup wizard, and preserves operator overrides (for example `GOKAPI_AWS_*` or `GOKAPI_USE_CLOUDFLARE`).
  - `/etc/gokapi/.af-managed-server-url` (`root:root`, `0600`): records the installer-managed `ServerUrl` so updates reconcile loopback and plain `http://<host>:<port>/` managed URLs on bind/port changes, upgrade them when a base domain becomes configured, protect a recorded `https://gokapi.<domain>/` from downgrade if `get_base_domain` is temporarily empty, and never clobber operator-customized URLs.
- **Persistent state:** `/var/lib/gokapi` (`gokapi:gokapi`, `0750`)
  - Configuration: `/var/lib/gokapi/config/config.json` (`gokapi:gokapi`, `0600`)
  - Default SQLite database: `/var/lib/gokapi/data/gokapi.sqlite` (`gokapi:gokapi`, `0600`, WAL mode)
- **Readiness & setup-wizard guard:** After starting `af-gokapi.service`, the installer probes `GET /login` (requiring HTML and refusing `"maintenance mode"`) and `GET /setup/start` (requiring HTTP `404` so an unauthenticated setup wizard can never be left open) before pruning backups, committing `/opt/gokapi/.af-version`, and writing the install lock.

## Admin Username Normalization

Upstream Gokapi (`Authentication.go`) requires internal login usernames to be at least 3 characters long (stored lowercase). AetherFlow normalizes `MASTER_USER` / `AF_CONFIG_USER` deterministically as follows:

- Allowed characters: `^[A-Za-z0-9._@+-]+$`, not starting with `-` (invalid names fail pre-mutation).
- Uppercase letters are lowercased (e.g. `AdminUser` -> `adminuser`).
- Valid 1–2 character usernames deterministically receive a `-admin` suffix (e.g. `jo` -> `jo-admin`, `a` -> `a-admin`).
- The same normalization applies identically to fresh-install seeding and credential rotation. When an existing `config.json` is paired with a missing/empty SQLite database, seeding a new SuperAdmin row also syncs `config.json` `Authentication.Username` to that normalized name.

## Supported `2.2.x` Schema Range, Fresh Seeding & Password Rotation

- **Fresh-install seeding (`2.2.x >= 2.2.3`):** The installer pre-seeds `config.json` (`ConfigVersion: 22`) and the SQLite database (schema `user_version = 14`, `SHA1(password + SaltAdmin)`, `Permissions = 511`) so Gokapi starts directly in authenticated mode without exposing the web setup wizard.
  - This schema is verified for Gokapi `2.2.x >= 2.2.3` (`2.2.0`–`2.2.2` used schema v13).
  - If `AF_TARGET_VERSION` is unset and GitHub's latest release exceeds `2.2.x` (e.g. `2.3.0`), a fresh install automatically searches GitHub's releases list API (skipping drafts, prereleases, releases lacking the target architecture ZIP, and assets lacking a `sha256:` digest) for the newest compatible `2.2.x >= 2.2.3` release, applying the same versioned-then-legacy digested-asset preference order as the asset resolver, and emits a warning. Explicit `AF_TARGET_VERSION` values outside `2.2.x >= 2.2.3` fail closed pre-mutation.
  - Once installed, existing instances can upgrade normally to newer versions (e.g. `2.3.x`) without re-seeding; Gokapi runs its own upstream migrations on startup while the installer snapshots and rolls back binary, `config.json`, SQLite (`-wal`/`-shm`/`-journal`), `gokapi.env`, and the URL marker if activation fails.
- **Password rotation rules (direct CLI invocation only):**
  - By default on updates/reinstalls (`AF_KEEP_EXISTING_SECRETS=1` or when neither `AF_CONFIG_PASS`/`AF_PASS` nor `AF_FORCE_PASSWORD_ROTATION=1` is set), existing credentials and salts are preserved untouched.
  - The AetherFlow marketplace runner (`af-runner`) strips `AF_CONFIG_PASS` and `AF_CONFIG_USER` for every action, and for `update` and `reinstall` it also strips `AF_PASS` and forces `AF_KEEP_EXISTING_SECRETS=1`. Password rotation and SuperAdmin renaming via environment variables are therefore only available when invoking `installpackage-gokapi` directly as root (or manage accounts directly in the Gokapi web UI), not via marketplace reinstall.
  - When invoked directly, rotation runs only when `AF_KEEP_EXISTING_SECRETS` is not truthy (`0`/`false`/unset) AND either `AF_CONFIG_PASS` (or `AF_PASS`) is non-empty or `AF_FORCE_PASSWORD_ROTATION=1`, on an internal-auth (`Authentication.Method == 0`) SQLite install.
  - Rotation is gated on the installed `/opt/gokapi/.af-version`, the target version (`2.2.x >= 2.2.3`), and the SQLite database schema (`PRAGMA user_version == 14`). If `/opt/gokapi/.af-version` is missing (for example, immediately after a retained uninstall), rotation is refused pre-mutation; reinstall first with `AF_KEEP_EXISTING_SECRETS=1`, then rotate credentials by running `installpackage-gokapi` directly or in the Gokapi web UI.
  - Rotation preserves `SaltAdmin`, clears active `Sessions`, and updates the existing SuperAdmin password without renaming unless `AF_CONFIG_USER` is explicitly provided.
  - Minimum admin password length is 8 characters (validated pre-mutation).

## Recovery: Zero-User SQLite Database

If `gokapi.sqlite` is deleted while `config.json` remains, Gokapi 2.2.x recreates an empty v14 schema on startup and then exits with `"No user found"`, creating a restart loop with a non-empty SQLite file containing zero rows in `Users`.

- On internal-auth (`Authentication.Method == 0`) SQLite installs, `installpackage-gokapi` inspects the existing SQLite database read-only pre-stop (with no-follow, regular-file, and single-link checks, without mutating `/var/lib/gokapi/data`).
- If the database has `PRAGMA user_version == 14`, the expected `Users` table schema, and **zero** user rows (re-verified post-stop with `Authentication.Method == 0`), the installer preserves `config.json` (and its salts), seeds a SuperAdmin account into the existing schema (syncing `Authentication.Username`), and starts Gokapi cleanly. This recovery path is version-gated on `2.2.x >= 2.2.3` (pin a `2.2.x >= 2.2.3` release via `AF_TARGET_VERSION` if latest has moved to `2.3.x+`).
- Databases with one or more existing users (`COUNT(*) >= 1`) are never re-seeded.
- Zero-user databases with an unsupported `PRAGMA user_version` (not `14`) or missing/mismatched `Users` table are refused pre-mutation.
- The seeded SuperAdmin gets a user Id above every Id referenced anywhere in the database (and above the `Users` AUTOINCREMENT sequence), so it can never inherit an earlier user's API keys, end-to-end encryption config or file requests. Only stale login `Sessions` are cleared by the installer; on its first start after recovery, upstream Gokapi's startup cleanup deletes orphaned `ApiKeys` and orphaned `UploadRequests` including any files uploaded through those orphaned upload requests (`FileServing.go` `cleanInvalidFileRequests`), while orphaned `E2EConfig` rows stay unused and regular uploaded files are kept.
- Note: recovery seeds the AetherFlow admin password (as Gokapi's salted SHA1 hash) into the database, exactly like a fresh install. Code running as the `gokapi` user can read that hash; if you consider the Gokapi process untrusted, change the Gokapi admin password in the web UI after recovery.
- Both the pre-stop inspection copy and any post-stop SQLite connection open the database with `PRAGMA trusted_schema=OFF` and check the schema with SQLite's own `PRAGMA table_list` (so an SQL comment cannot hide a virtual table). Upstream Gokapi v2.2.4 defines only 8 plain tables and no triggers, views, or virtual tables. If one is found before the stop, the installer does not read the database further: a plain update continues with a warning, while zero-user recovery is skipped and password rotation is refused (before any change). If one is found by the post-stop seeding or rotation step, that step refuses before the database is modified and the update is rolled back.
- If the read-only inspection keeps failing (for example the database, `-wal` or `-journal` keeps changing mid-copy on a busy instance, together they exceed the inspection copy limit of 64 MiB or a quarter of the free space in the inspection directory, or the database is unreadable; the check always reads a private copy, never the live file), the installer retries twice, then continues with a warning: zero-user recovery is skipped and password rotation is refused for that run. Symlinked, non-regular or hard-linked database files are still refused fatally.

## Path Confinement & Existing State Safety

- `DataDir` in `config.json` is confined to `/var/lib/gokapi/data` (accepting upstream's relative default `"data"`).
- `DatabaseUrl` must be non-empty and accepts only exact lowercase `sqlite://` pointing to a regular file inside `/var/lib/gokapi/data` (accepting upstream's relative default `"sqlite://data/gokapi.sqlite"`), or exact lowercase `redis://` for external Redis backends. Empty/missing `DatabaseUrl`, mixed-case schemes (e.g. `SQLite://`), `..`, `//`, symlinks, and hard links are refused pre-mutation and re-validated post-stop.
- A missing, empty, or whitespace-only `config.json` is refused pre-mutation whenever the default SQLite database is non-empty OR Gokapi is already installed (install lock, `/opt/gokapi/.af-version`, or retained-uninstall receipt `/install/.gokapi.retained` exists), preventing silent re-seeding or salt regeneration.

## Uninstall & `DELETE_DATA` Scope

- **Default uninstall (`DELETE_DATA=false`):** `removepackage-gokapi` stops, disables, and removes `af-gokapi.service`, deletes `/opt/gokapi` (binary and `.af-version`) and `/var/lib/af-gokapi-inspect` (always deleted regardless of `DELETE_DATA`), and removes the install lock while retaining `/var/lib/gokapi` (config, SQLite DB, uploaded files), `/etc/gokapi` (`gokapi.env` and URL marker), and the `gokapi` system user.
- **Full purge (`DELETE_DATA=true`):** Additionally purges archive rollback backups (`af-gokapi` / `gokapi`), `/var/lib/gokapi`, `/etc/gokapi`, and the `gokapi` system user/group.

## Environment Knobs

| Variable | Default | Description |
| --- | --- | --- |
| `AF_APP_PORT` / `AETHERFLOW_APP_PORT` | `8401` | Listening TCP port (`1024`–`65535`). Written to `config.json` (`Port`) and `gokapi.env` (`GOKAPI_PORT`). |
| `AF_BIND_ADDRESS` | `127.0.0.1` | Bind host (`127.0.0.1`, `::1`, LAN IP, or wildcard). Wildcards probe loopback during readiness checks. |
| `AF_TARGET_VERSION` | *(latest)* | Pin an exact Gokapi release version (e.g. `2.2.4`). Fresh seeding requires `2.2.x >= 2.2.3`. |
| `AF_ALLOW_DOWNGRADE` | `0` | Set to `1` to allow downgrading below `/opt/gokapi/.af-version`. |
| `MASTER_USER` / `AF_CONFIG_USER` | *(required on seed)* | Admin username for fresh/zero-user seeding; `AF_CONFIG_USER` also intentionally renames SuperAdmin during direct-CLI rotation (stripped by the marketplace runner). |
| `MASTER_PASS` / `AF_CONFIG_PASS` / `AF_PASS` | *(required on seed/rotate)* | Admin password (`>= 8` chars). Passed only via private environment to the in-process Python seeder, never in argv or logs. `AF_CONFIG_PASS` (and `AF_PASS` on update/reinstall) are stripped by the marketplace runner; rotate credentials via direct CLI invocation or the Gokapi web UI. |
| `AF_KEEP_EXISTING_SECRETS` | `1` on update/reinstall | When truthy (`1`/`true`/`yes`/`on`), suppresses password rotation even if `AF_CONFIG_PASS` or `AF_FORCE_PASSWORD_ROTATION=1` is set. Forced to `1` by the marketplace runner on `update`/`reinstall`; set `0` only when invoking `installpackage-gokapi` directly. |
| `AF_FORCE_PASSWORD_ROTATION` | `0` | Direct CLI invocation only (not marketplace reinstall): set to `1` with `AF_KEEP_EXISTING_SECRETS=0` to rotate SuperAdmin password to `MASTER_PASS` without renaming. |
| `DELETE_DATA` | `false` | For `removepackage-gokapi`: when `true`, purges `/var/lib/gokapi`, `/etc/gokapi`, backups, and the `gokapi` user. |
| `AF_GITHUB_TOKEN` / `GITHUB_TOKEN` | *(unset)* | Optional GitHub API bearer token to avoid anonymous rate limits during release resolution. |
| `AF_DOWNLOAD_SHA256` | *(unset)* | Optional additional SHA-256 pin verified alongside GitHub release asset `digest` (not an override when release metadata already supplies a digest). |
| `AF_JOB_SCRATCH_ROOT` | *(private `/var/tmp/gokapi-work-*`)* | Scratch directory used during download and archive extraction. |

## Scratch Directory

`AF_JOB_SCRATCH_ROOT` (set by the marketplace runner) holds the download and staging files. Trailing slashes are stripped; relative paths, `/`, `//`, `.`/`..` components, line breaks, symlinked components not owned by root or the installing user (or pointing to unsafe targets, or with a `..` in their target), ancestors not owned by root or the installing user (or group/world-writable without the sticky bit), and a scratch directory that is a symlink, not owned by the installing user, or group/world-writable are refused before creating any directories. Missing components are created one at a time via `dir_fd` with `O_DIRECTORY|O_NOFOLLOW`. Without it, a private `mktemp -d` directory under `/var/tmp` is used. The pre-update database inspection copies `gokapi.sqlite` (plus `-wal`/`-journal`) into the root-only, on-disk `/var/lib/af-gokapi-inspect` (mode 0700); copies left by a killed run are removed by the next run that inspects the database, and by `removepackage-gokapi`.
