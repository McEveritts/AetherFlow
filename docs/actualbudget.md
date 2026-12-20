# Actual Budget (`actualbudget`)

Native AetherMarketplace package for [Actual Budget](https://actualbudget.org/) (`@actual-app/sync-server`) running on a private, checksum-verified Node.js LTS runtime.

## Architecture & Layout

| Property | Value |
| :--- | :--- |
| Package ID | `actualbudget` |
| Systemd Unit | `af-actualbudget.service` |
| Service User / Group | `actualbudget:actualbudget` (`nologin`) |
| Default Listener | `127.0.0.1:8460` (behind Apache2 Subdomain Gateway, which always proxies to `127.0.0.1:<port>`. `AF_BIND_ADDRESS` accepts `127.0.0.1`/`localhost`, `0.0.0.0`, or `::` by default; `::1`, non-`127.0.0.1` loopback, and specific LAN IPs are refused unless `AF_ACTUALBUDGET_ALLOW_DIRECT_BIND=1` is set via direct CLI, with a warning that the gateway route will not reach them) |
| Application Tree | `/opt/actualbudget` (root-owned, read-only to service user; systemd `WorkingDirectory=/opt/actualbudget`) |
| Private Node.js Runtime | `/opt/actualbudget/.runtime` (non-EOL Node.js major `>= 22` selected from upstream `engines.node`, verified via nodejs.org `SHASUMS256.txt`; Node.js 22 LTS reaches EOL `2027-04-30`) |
| Version Receipt | `/opt/actualbudget/.af-version` |
| Persistent Data | `/var/lib/actualbudget` (`server-files/account.sqlite`, `user-files/`, and `.migrate` migration ledger) |
| Configuration | `/etc/actualbudget/actualbudget.env` (`0600 root:root`), `/etc/actualbudget/config.json` (`0640 root:actualbudget`, guarded by `ExecStartPre=/usr/bin/test -f /etc/actualbudget/config.json` and passed explicitly via `--config /etc/actualbudget/config.json` because upstream exits `0` when `--config` is missing) |
| Readiness & DB Health | `GET http://<probe-host>:<port>/health` (`{"status":"UP"}`) + `GET /account/needs-bootstrap` (`status: "ok"`) |

## Upstream Artifact & Supply-Chain Verification

1. Runs preflight validation (architecture, `AF_TARGET_VERSION` normalization including `v`-prefixed versions, no-downgrade check, foreign-listener check across all bind addresses, stale temp-dir cleanup, and disk-space headroom) before running `apt-get` or downloading artifacts.
2. Resolves `@actual-app/sync-server` metadata from `https://registry.npmjs.org/@actual-app/sync-server/latest` (or exact `AF_TARGET_VERSION`, with pinned fallback `26.12.0`) and fetches the package packument (`https://registry.npmjs.org/@actual-app/sync-server`) to read `time[<version>]` and compute `--before=<publish_time + 1 day>` for lockfile generation.
3. Downloads the package tarball into a private `0700` scratch directory, verifies its SHA-512 digest against the registry's `dist.integrity` (failing closed on missing or mismatched digest), and validates archive entries with `af_validate_tar_archive`. *(Note: `npm ci` subsequently fetches tarballs into its own private `_cacache` verified against the validated lockfile; the direct tarball download is retained intentionally so `dist.integrity` and archive safety are verified independently before `npm` runs, because npm's internal `_cacache` layout is not a stable injection interface.)*
4. Selects the private Node.js major version from upstream `engines.node` (excluding EOL majors `< 22`; defaulting to Node 22 LTS when compatible — note Node 22 LTS reaches EOL `2027-04-30`) via `install_private_node_runtime`, verified against `https://nodejs.org/dist/latest-v<major>.x/SHASUMS256.txt`, and fails closed if the installed runtime version does not satisfy `engines.node`.
5. Runs `npm` strictly as the unprivileged `actualbudget` user from the build directory with all inherited FDs above 2 closed (as are `apt-get`/`dpkg` calls), `npm_config_strict_ssl=true`, pinned `npm_config_registry=https://registry.npmjs.org/`, empty root-owned `0644` `userconfig`/`globalconfig` files, `npm_config_ignore_scripts=true`, and a pre-invocation guard refusing to run if `.npmrc` exists in the build directory or any ancestor directory.
   - Generates `package-lock.json` via `npm install --package-lock-only --omit=dev --ignore-scripts --prefer-online --before=<publish_time + 1 day>`.
   - Verifies every lockfile entry strictly: rejects `link: true`, bundled/`inBundle` entries, non-dict entries, keys outside `node_modules/` or containing `..`, extra dependencies in `packages[""]`, non-SHA-256/512 integrities, and any `resolved` URL that fails `urlsplit` validation (`https`, host `registry.npmjs.org`, `/-/` tarball path, no userinfo/query/fragment/traversal).
   - Installs via `npm ci --omit=dev --ignore-scripts --engine-strict`.
6. Probes native addons (`better-sqlite3`, `argon2`, `bcrypt`) resolved from `@actual-app/sync-server`'s package directory, including opening an in-memory SQLite database (`new Database(':memory:')`, `prepare('select 1').get()`, `close()`) because `better-sqlite3` loads its native binary lazily. `build-essential` and `pkg-config` are installed lazily (and recorded via `record_apt_package_for_rollback` so failed installs/updates roll them back) **only** if one or more prebuilds fail: `better-sqlite3` (whose 13.x `package.json` sets `gypfile: false` with no install script) is rebuilt directly with npm's bundled `node-gyp` (`rebuild --release --nodedir=<verified runtime>`) in its package directory as `actualbudget`, while any other failing addon (`argon2`/`bcrypt`) is rebuilt via `npm rebuild` with `npm_config_nodedir=<verified runtime>`, `npm_config_offline=true`, `npm_config_build_from_source=true`, and `npm_config_force_build=1`.
7. Sanitizes the staged tree (iteratively resolving symlink chains with a hop limit and rejecting symlinked ancestors, hardlinks, and special files) and hardens ownership to `root:root` before atomic activation.

## Rollback & Migration Safety

- Atomic activation (`stage_app_archive`) snapshots `/opt/actualbudget`, `/var/lib/actualbudget/server-files`, `/etc/actualbudget`, and explicitly validates/snapshots `/var/lib/actualbudget/.migrate` (regular file, non-symlink, `nlink == 1`; absent-before files are removed on rollback), updating and fsyncing `recovery.json` and the backup directory without copying the entire `user-files/` budget store.
- On rollback of a previous installation, after restarting `af-actualbudget.service`, the installer waits for `/health` readiness and exclusive listener ownership (`af_listener_owned_by_unit`), then compares `ActiveState`, `SubState`, `MainPID`, and `NRestarts` across a stability window exceeding `RestartSec=5` + startup (default `10` seconds, overridable via `AF_ROLLBACK_SETTLE_SECONDS`). If the rolled-back service fails readiness, loses listener ownership, crash-loops, or exits, the installer stops it, preserves `.af-archive-pending` and the recovery backup, and reports an incomplete rollback.

## Authentication & Credential Policy

- **Fresh install**: Checks credential availability **before** sourcing `common.sh` so a missing-credential failure never triggers `load_master_credentials` to synthesize a random `/var/lib/aetherflow/.master.creds` that a subsequent retry would adopt. Seeds Actual's server password over HTTP (`POST /account/bootstrap`) by streaming the JSON payload to `curl` on stdin (`--data-binary @-`, never writing password bytes to disk) after verifying strict listener ownership (`af_listener_owned_by_unit af-actualbudget.service "$APP_PORT" "$PROBE_IP"`), then confirms `GET /account/needs-bootstrap` reports `bootstrapped: true`. Fails closed before downloading if no usable password is supplied (`MASTER_PASS`, `AF_PASS`, `AF_CONFIG_PASS`, or pre-existing `/var/lib/aetherflow/.master.creds`), unless `AF_ACTUALBUDGET_ALLOW_OPEN_SETUP=1` is explicitly set to defer first-run setup to the web UI.
- **Update / reinstall / install over retained data**: Preserves the existing server password and budgets by default, and always queries `GET /account/needs-bootstrap` after start as an account DB health check. If a retained account database is still unbootstrapped (`bootstrapped: false`), the installer bootstraps it using available credentials or fails closed unless `AF_ACTUALBUDGET_ALLOW_OPEN_SETUP=1` is set.
- **Password rotation (direct root CLI only)**:
  - **Note on `af-runner`**: Automated marketplace jobs run via `af-runner` always strip `AF_CONFIG_*`, force `AF_KEEP_EXISTING_SECRETS=1`, strip `AF_PASS` on update/reinstall, and do not forward per-job `AF_ACTUALBUDGET_*` environment variables. Therefore, password rotation and `AF_ACTUALBUDGET_*` overrides (`AF_ACTUALBUDGET_CURRENT_PASS`, `AF_ACTUALBUDGET_ALLOW_OPEN_SETUP`, `AF_ACTUALBUDGET_ALLOW_DIRECT_BIND`) are **direct root CLI only**.
  - `AF_PASS` is deliberately **not** a password rotation trigger on an existing bootstrapped installation.
  - Rotation runs only when `AF_KEEP_EXISTING_SECRETS` is not truthy and either `AF_CONFIG_PASS` or `AF_FORCE_PASSWORD_ROTATION=1` is explicitly provided.
  - When `AF_ACTUALBUDGET_CURRENT_PASS` is also provided, rotation uses `POST /account/login` (`{"loginMethod":"password","password":...}`) followed by `POST /account/change-password`, streaming both JSON payloads to `curl` on stdin (`--data-binary @-`).
  - Otherwise, rotation updates `server-files/account.sqlite` offline (piping the new password on stdin, hashing with explicit `argon2.argon2id`, supporting both existing password-only rows and 0-row `auth` tables while refusing non-password-only auth methods such as OpenID) while the service is quiesced and snapshotted for rollback. **Migration prerequisite**: offline rotation targets the `auth`/`sessions`/`api_keys` schema introduced in 2024+ Actual Budget servers and requires an `account.sqlite` database already migrated by a 2024+ server (if upgrading from a pre-2024 database, upgrade/start once to let the server migrate the schema first, then rotate).

## Uninstall & Data Retention

- Default removal (`removepackage-actualbudget`) stops and purges `af-actualbudget.service`, `/opt/actualbudget`, and validated stale `af-actualbudget-*` / `.actualbudget-{build,stage}.*` scratch directories while retaining `/var/lib/actualbudget`, `/etc/actualbudget`, and the `actualbudget` system user.
- Setting `DELETE_DATA=true` purges `/var/lib/actualbudget`, `/etc/actualbudget`, archive rollback backups, and the `actualbudget` system user/group.
