# bitmagnet

**bitmagnet** is a self-hosted BitTorrent DHT crawler, content classifier, and torrent search engine (with Torznab and GraphQL APIs) backed by native PostgreSQL (**PostgreSQL 13 or newer** required).

> [!WARNING]
> **Bandwidth, Upstream Status, and Security Notice**
> - The BitTorrent DHT crawler generates substantial continuous bandwidth, disk I/O, and high UDP/TCP connection counts on port `3334` (by default).
> - Upstream's last stable release is **`v0.10.0`** (2025-03-02; a `v0.10.1-beta.1` prerelease also exists).
> - **Minimum supported version is `0.10.0`.** Older releases ignore `POSTGRES_DSN`, the only database setting the installer writes, and fall back to `postgres@localhost`. The installer refuses an older `AF_TARGET_VERSION` (and prereleases of 0.10.0) before it changes anything.
> - **bitmagnet has no built-in authentication** on `/webui/`, `/graphql`, `/import`, or `/debug/pprof`. AetherFlow binds its web UI to **loopback (`127.0.0.1:8453`) by default** behind the Apache subdomain gateway with HTTP Basic authentication (`requires_external_app_auth`). Wildcard binds (`0.0.0.0` or dual-stack `[::]`) are refused unless `AF_BITMAGNET_ALLOW_PUBLIC_BIND=1` is explicitly set; other loopback addresses (`::1`, `127.0.0.2`, etc.) and specific non-loopback interface IPs are always refused because the Apache gateway proxies to `127.0.0.1:<port>`.

---

## Architecture & Layout

| Component | Path / Value |
| :--- | :--- |
| Service Unit | `af-bitmagnet.service` (`/etc/systemd/system/af-bitmagnet.service`) |
| System User / Group | `bitmagnet:bitmagnet` (unprivileged, `/usr/sbin/nologin`) |
| Application Tree | `/opt/bitmagnet` (binary: `/opt/bitmagnet/bitmagnet`) |
| Version Receipt | `/opt/bitmagnet/.af-version` |
| Persistent Data / Working Dir | `/var/lib/bitmagnet` (`bitmagnet:bitmagnet`, mode `0750`) |
| Configuration Directory | `/etc/bitmagnet` (`root:root`, mode `0700`) |
| Environment Configuration | `/etc/bitmagnet/bitmagnet.env` (`root:root`, mode `0600`, read by PID 1 via `EnvironmentFile`) |
| Schema Version Receipt | `/etc/bitmagnet/.af-schema-version` (`root:root`, mode `0600`, last committed `goose_db_version`) |
| Public-Bind Opt-In Marker | `/etc/bitmagnet/.af-allow-public-bind` (`root:root`, mode `0600`, persisted when `AF_BITMAGNET_ALLOW_PUBLIC_BIND=1` is used; removed on return to `127.0.0.1` or purge) |
| Pre-Stage Active Marker | `/etc/bitmagnet/.af-prestage-was-active` (`root:root`, mode `0600`, transient marker written before pre-stage stop and removed on every handled exit) |
| Database Ownership Provenance | `/opt/AetherFlow/logs/bitmagnet_database_owner.json` (`root:root`, mode `0600`) |
| Rollback & DB Backup Snapshots | `/opt/bitmagnet.af-backup.<id>/` (`root:root`, mode `0700`; SQL dump in `database/`) |
| Web UI / API Listener | `127.0.0.1:8453` (loopback `127.0.0.1` by default; `AF_APP_PORT` overrides port; `AF_BIND_ADDRESS` allows only `127.0.0.1`, or wildcard `0.0.0.0` / `[::]` with `AF_BITMAGNET_ALLOW_PUBLIC_BIND=1`) |
| DHT Protocol Port | `3334/tcp` and `3334/udp` (overridable via `DHT_SERVER_PORT` / `AF_BITMAGNET_DHT_PORT`) |
| PostgreSQL Requirement | Native PostgreSQL **13 or newer** — database `bitmagnet`, role `bitmagnet` |
| Service Resource Controls | `Nice=10`, `CPUWeight=50`, `IOWeight=50` (keeps the crawler polite on shared PostgreSQL hosts) |
| Install Lock | `/install/.bitmagnet.lock` |

bitmagnet runs as a statically linked Go binary with zero Docker/OCI dependencies. Startup migrations create PostgreSQL trusted extensions (`pg_trgm` and `btree_gin`) as the unprivileged `bitmagnet` database owner, which requires **PostgreSQL 13 or newer**; older PostgreSQL clusters (such as PostgreSQL 12) are refused before modifying state.

---

## Configuration & Tuning

Runtime settings are loaded from `/etc/bitmagnet/bitmagnet.env` via systemd `EnvironmentFile` (read by PID 1; the `bitmagnet` service user never reads the file directly).

### Precedence & YAML Restrictions

bitmagnet's environment variables (`/etc/bitmagnet/bitmagnet.env`) take precedence over optional YAML files (`/var/lib/bitmagnet/config.yml` or `/var/lib/bitmagnet/.config/bitmagnet/config.yml`). Fresh installs write `POSTGRES_DSN` only (without redundant split `POSTGRES_*` fields) so environment `POSTGRES_DSN` always outranks YAML `postgres.dsn` and split fields. If an existing `bitmagnet.env` contains both `POSTGRES_DSN` and mismatched split `POSTGRES_*` variables, the installer and remover warn (via `print_warn`) and use `POSTGRES_DSN` (matching bitmagnet's own precedence, with case-insensitive hostname comparison).

- **Database (`postgres:`), HTTP (`http_server:`), and DHT (`dht_server:`) settings belong exclusively in `/etc/bitmagnet/bitmagnet.env`.**
- The installer installs `python3-yaml` (PyYAML), and the remover requires `python3-yaml` (without installing packages), to inspect any existing `config.yml` and fail closed if PyYAML cannot be imported, if YAML syntax is invalid, if `bitmagnet.env` sets `EXTRA_CONFIG_FILES`, `XDG_CONFIG_HOME`, any libpq `PG*` variable, or an empty `POSTGRES_HOST=` (without `POSTGRES_DSN`), if any unit-specific drop-in in `af-bitmagnet.service.d` (including `/usr/local/lib/systemd/system/af-bitmagnet.service.d`) overrides `Environment=`, `EnvironmentFile=`, `PassEnvironment=`, `UnsetEnvironment=`, or `WorkingDirectory=`, if a host-wide drop-in outside `af-bitmagnet.service.d` (e.g. `/etc/systemd/system/service.d/*.conf`) sets `EnvironmentFile=` or overrides `POSTGRES_*`, `PG*`, `EXTRA_CONFIG_FILES`, `XDG_CONFIG_HOME`, `HTTP_SERVER_*`, or `DHT_*` (unrelated host-wide settings such as `HTTPS_PROXY` are permitted), or if `systemctl show-environment` sets `POSTGRES_*`, `PG*`, `EXTRA_CONFIG_FILES`, or `XDG_CONFIG_HOME`.
- Non-conflicting YAML sections (such as classifier/TMDB settings) and operator-added keys in `/etc/bitmagnet/bitmagnet.env` are preserved across updates and reinstalls.
- `af-bitmagnet.service` declares `After=postgresql.service` / `Wants=postgresql.service` only when configured against a local PostgreSQL host (`127.0.0.1`, `localhost`, or `::1`), not for remote PostgreSQL DSNs.

### Recommended Workflow (`af-runner`-Safe)

To change persistent settings such as the DHT crawler toggle, DHT port, or bind address while keeping `af-runner` locks, ingress persistence, and systemd sandbox sync intact:

1. Edit `/etc/bitmagnet/bitmagnet.env` (for example, set `BITMAGNET_DHT_CRAWLER_ENABLED=false` or `DHT_SERVER_PORT=3340`).
2. Reconcile the systemd unit and firewall rules through `af-runner`:

```bash
sudo af package reinstall bitmagnet
```

### Direct Script Overrides (Advanced)

If you need to pass one-off environment overrides directly to the installer script:

```bash
sudo env AF_PACKAGE_ACTION=reinstall AF_BITMAGNET_DHT_CRAWLER=false \
  bash /opt/AetherFlow/current/packages/package/install/installpackage-bitmagnet
```

> [!NOTE]
> Running `installpackage-bitmagnet` directly via `bash` **bypasses `af-runner` locks, pre-stop quiescence, SQLite ingress persistence, and systemd sandbox drop-in synchronization**. Prefer editing `/etc/bitmagnet/bitmagnet.env` and running `sudo af package reinstall bitmagnet` whenever possible.

### Reducing DHT Crawler Bandwidth

To reduce crawler CPU, database growth, and network usage, edit `/etc/bitmagnet/bitmagnet.env` and lower the scaling factor (default `10`):

```dotenv
DHT_CRAWLER_SCALING_FACTOR=2
```

Then restart the service:

```bash
sudo systemctl restart af-bitmagnet.service
```

### Disabling the DHT Crawler or Changing the DHT Port

The DHT crawler is enabled by default (`--keys=http_server --keys=queue_server --keys=dht_crawler`) and its protocol port (`3334/tcp` + `3334/udp`) is opened via AetherFlow's tagged firewall helper (`AetherFlow: bitmagnet`).

- **Disable the crawler (search/import/classifier only):** set `BITMAGNET_DHT_CRAWLER_ENABLED=false` in `/etc/bitmagnet/bitmagnet.env` and run `sudo af package reinstall bitmagnet`. This removes `--keys=dht_crawler` from `af-bitmagnet.service` and closes the `AetherFlow: bitmagnet` firewall rules.
- **Change the DHT port:** set `DHT_SERVER_PORT=3340` in `/etc/bitmagnet/bitmagnet.env` and run `sudo af package reinstall bitmagnet`. AetherFlow reconciles `AetherFlow: bitmagnet` rules and removes the stale port automatically.
- **Stopping from the panel does not close DHT ports:** merely stopping `af-bitmagnet.service` from the AetherFlow Services panel leaves the `AetherFlow: bitmagnet` DHT firewall rules open so the service can be started again immediately. Disable the crawler and reinstall (or uninstall bitmagnet) to close those firewall ports.

### Non-Loopback HTTP Bind (Not Recommended)

Because the AetherFlow Apache gateway always proxies to `127.0.0.1:<port>`, AetherFlow enforces **`127.0.0.1`** by default and rejects other loopback addresses (`::1`, `127.0.0.2`, etc.) as well as specific non-loopback interface IPs (which would cause gateway `502` errors and leave `127.0.0.1:<port>` unowned). If you explicitly need to expose bitmagnet beyond loopback, set `AF_BITMAGNET_ALLOW_PUBLIC_BIND=1` with wildcard **`0.0.0.0`** or dual-stack **`[::]`** (via `AF_BIND_ADDRESS` or retained `HTTP_SERVER_LOCAL_ADDRESS`) and restrict network access externally, because bitmagnet exposes `/graphql`, `/import`, and `/debug/pprof` without authentication. When `AF_BITMAGNET_ALLOW_PUBLIC_BIND=1` is used, the installer persists a root-owned `0600` opt-in marker at `/etc/bitmagnet/.af-allow-public-bind` so subsequent `af-runner` updates and reinstalls continue to succeed without the environment variable; returning the bind address to `127.0.0.1` removes the marker, and `DELETE_DATA=true` purge deletes it along with `/etc/bitmagnet`.

### Torznab Integration (Prowlarr / Sonarr / Radarr)

- **On the same host (recommended):** point Prowlarr or *arr apps directly at the loopback endpoint:
  ```text
  http://127.0.0.1:8453/torznab
  ```
- **Through the AetherFlow Apache gateway:** use `https://bitmagnet.<your-domain>/torznab` and supply the gateway's HTTP Basic-auth credentials, since AetherFlow protects bitmagnet's external vhost with `requires_external_app_auth`.

### TMDB API Key (Recommended for Heavy Classification)

bitmagnet ships with a shared default TMDB API key limited to 1 request/second. For heavy classification workloads, add your personal TMDB API key to `/etc/bitmagnet/bitmagnet.env` (or disable TMDB with `TMDB_ENABLED=false`):

```dotenv
TMDB_API_KEY=your-personal-tmdb-api-key
```

Restart `af-bitmagnet.service` after editing.

---

## Update channels

bitmagnet supports both **Stable** (default) and **Nightly (`Nightly (beta)`)** update channels in Marketplace:

- **Stable**: tracks official non-prerelease GitHub releases on `bitmagnet-io/bitmagnet` (`vX.Y.Z`, minimum supported version `0.10.0`).
- **Nightly (`Nightly (beta)`)**: tracks official GitHub pre-releases on `bitmagnet-io/bitmagnet` matching `^v[0-9]+\.[0-9]+\.[0-9]+(-(alpha|beta|rc)\.[0-9]+)?$` (for example, `v0.10.1-beta.1`) as well as newer stable releases, ordered with SemVer 2.0 precedence (`comparable_with_stable: true`, minimum `0.10.0`).
- Nightly enforces the same fail-closed verification as Stable (HTTPS-only downloads, `bitmagnet_<ver>_checksums.txt`, and the published GitHub release asset SHA-256 digest on pre-releases) and SemVer downgrade protection (`0.10.1-beta.1` → `0.10.1` is an upgrade; `0.10.1` → `0.10.1-beta.1` is refused). An explicit operator checksum pin (`AF_BITMAGNET_SHA256`, `AETHERFLOW_BITMAGNET_SHA256`, `AF_DOWNLOAD_SHA256`, or `AF_DOWNLOAD_CHECKSUM_FILE`) replaces both the upstream `checksums.txt` fetch and the GitHub asset-digest requirement (for example, for a pre-release published without a GitHub digest).
- Moving from Nightly back to Stable waits for a strictly newer Stable release; the installer enforces this SemVer no-downgrade policy even when `AF_CHANNEL_SWITCH=1` is set on `install` or `update` (refusing downgrades before apt-get, downloads, service changes, or any change to the installed app, with only the documented catalog-withdrawal `reinstall` to Stable exempted). To return to an older Stable build immediately, uninstall and install on Stable (see `docs/marketplace.md`, "Returning to Stable immediately"). Because bitmagnet applies forward-only PostgreSQL migrations on start, reverting from Nightly to an older Stable release requires restoring a pre-Nightly database backup.

---

## Updates, Backups & Rollback Caveats

- **Large-database auto-backup limit (`AF_BITMAGNET_MAX_AUTO_BACKUP_BYTES`):** `af-runner` enforces a hard **3600-second** script execution limit (when `AF_LIFECYCLE_ACTION` is set, the installer caps `AF_BITMAGNET_RUNNER_BUDGET_SECS` at `3600` and enforces the `300`-second safety margin as a minimum, printing a warning if either is overridden). Before stopping `af-bitmagnet.service`, version-changing updates query `pg_database_size()` and refuse automated backup + preflight replay if the database exceeds **`AF_BITMAGNET_MAX_AUTO_BACKUP_BYTES`** (default **4 GiB** / `4294967296` bytes) or if the estimated dump + preflight replay + rollback reserve cannot fit in the remaining runner time budget. For databases larger than 4 GiB:
  1. Take and verify a manual `pg_dump` backup first.
  2. Stop `af-bitmagnet.service` (`sudo systemctl stop af-bitmagnet.service`).
  3. Run the update directly via CLI with `AF_BITMAGNET_SKIP_DB_BACKUP=1` (prints a loud warning and disables automated DB restore on rollback):
     ```bash
     sudo env AF_PACKAGE_ACTION=update AF_BITMAGNET_SKIP_DB_BACKUP=1 \
       bash /opt/AetherFlow/current/packages/package/install/installpackage-bitmagnet
     ```
     Alternatively, raising `AF_BITMAGNET_MAX_AUTO_BACKUP_BYTES` **only works from the direct CLI** (not through `af-runner`) and still requires `pg_dump` + preflight replay + migrations + potential rollback replay to fit within the configured time budget (capped at 3600 seconds under `af-runner`).
- **Pre-migration database backup, SIGKILL guard & disk sizing:** Before installing packages, downloading, pruning dumps, or stopping `af-bitmagnet.service`, the installer checks for any leftover `/opt/bitmagnet.af-backup.*/.af-archive-pending` marker and refuses immediately so recovery dumps are preserved. When updating to a **different** bitmagnet version (or when the database's `goose_db_version` drifted from `/etc/bitmagnet/.af-schema-version`, or when `/opt/bitmagnet/.af-version` is absent), the installer prunes obsolete/incomplete DB dumps (and any orphaned pre-stage backup directories, only when no pending archive backup exists) first, then checks free disk space **before** stopping `af-bitmagnet.service` (including staging headroom for current `/opt/bitmagnet`, state directories, and `recovery.json`). Right before stopping `af-bitmagnet.service`, the installer persists a root-owned `0600` marker at `/etc/bitmagnet/.af-prestage-was-active` and arms a transient `systemd-run` dead-man timer (`af-bitmagnet-prestage-guard-<nonce>`, scheduled for the remaining runner budget plus `120s`) that starts `af-bitmagnet.service` only if no `/opt/bitmagnet.af-backup.*/.af-archive-pending` marker exists; both are cleaned up on every handled exit (success, rollback, or pre-stage abort). It then stops the service and runs `backup_configured_database` into a private `0700` directory on `/opt` (`/opt/.bitmagnet-prebackup.*`) **before** staging the new binary. If the installer receives `SIGKILL` (for example, on `af-runner` cancellation or hard timeout) during the pre-stage backup, the old binary remains intact with no `.af-archive-pending` marker, and `af-bitmagnet.service` is restarted automatically when the dead-man guard timer fires or on the next installer run (via `/etc/bitmagnet/.af-prestage-was-active`):
  - Plain SQL dump on `/opt` (`2× DB size`), transactional preflight/rollback DB rewrite on PostgreSQL's resolved `data_directory` (`2× DB size`), and WAL growth on PostgreSQL's resolved `pg_wal` directory (`SHOW max_wal_size`), plus `64 MiB` headroom per filesystem.
  - Symlinked `data_directory` and `pg_wal` paths are resolved with `realpath` for `df`/`stat` checks. When `/opt`, `data_directory`, and/or `pg_wal` share the same filesystem (`st_dev`), their requirements are **summed** against that filesystem's available space. Note that `st_dev` grouping does not detect separate btrfs subvolumes or ZFS datasets (each has a distinct `st_dev`) that draw from the same underlying storage pool; on btrfs/ZFS hosts, verify pool-wide free space manually before large updates.
  - For remote PostgreSQL DSNs, only local `/opt` space for the SQL dump is checked; the installer prints a warning that remote server disk space, WAL capacity, and preflight replay load are not checked automatically.
- **Same-version reinstalls & toggles:** When both `/opt/bitmagnet/.af-version` and the database's applied `public.goose_db_version` match the last committed install (for example, changing ports or toggling the DHT crawler), the installer skips `backup_configured_database` and its preflight replay. If `goose_db_version` changed relative to `/etc/bitmagnet/.af-schema-version`, the installer treats the run as migration-capable and takes a backup.
- **Backup retention & failed-update cleanup:**
  - During rollback of a failed update, once `restore_configured_database` succeeds (or if the backup never completed), the rollback hook removes that failed attempt's `database/` dump safely (`O_NOFOLLOW`) so repeated failed updates do not accumulate full DB dumps on `/opt`. If database restore itself fails, the dump and `.af-archive-pending` marker are preserved for manual operator recovery.
  - After a successful update commits, AetherFlow retains at most **one** completed database dump across `/opt/bitmagnet.af-backup.*` snapshots. Note that `write_lock` / `finish_app_archive_update` prune `/opt/bitmagnet.af-backup.*` directories to the newest 2 by modification time, so multiple subsequent same-version reinstalls can age out an older version-change backup directory containing the prior DB dump.
- **Startup migration readiness deadline:** Before starting the new binary, the installer verifies that the remaining runner time budget minus the safety margin and measured/estimated rollback reserve still leaves a realistic migration/readiness window (`30` seconds minimum for version/schema changes — never lowered below `30s` by `AF_READINESS_ATTEMPTS` — or `10` seconds for steady-state reinstalls). If not (or if a foreign listener appears before restart), it aborts before `systemctl restart`; it deletes the unused DB dump and skips PostgreSQL restore **only** if it can prove both that `af-bitmagnet.service` was never started since the pre-stage stop (`NRestarts` and `ActiveEnterTimestampMonotonic` unchanged and unit inactive) and that `goose_db_version` still matches the pre-stop schema version — otherwise it keeps the dump so rollback restores PostgreSQL. Otherwise, version-changing (or schema-drifted) updates allow up to a **600-second wall-clock deadline** (capped automatically to the remaining budget minus rollback reserve) for `http://127.0.0.1:<port>/webui/` readiness so PostgreSQL schema migrations and index builds can finish before rolling back. After the primary readiness wait succeeds, `finish_app_archive_update` performs its own up-to-30-attempt verification wait, which comes out of the `300`-second runner safety margin (`AF_BITMAGNET_SAFETY_MARGIN_SECS`). Note that `/webui/` readiness implies startup migrations completed **only while `HTTP_SERVER_OPTIONS` keeps its default `*`**. If readiness or listener-ownership verification fails, AetherFlow automatically rolls back the binary, systemd unit, configuration, firewall state, and PostgreSQL database.

---

## Uninstall & Data Retention

- **Default uninstall (`DELETE_DATA=false`):** Stops and removes `af-bitmagnet.service`, closes `AetherFlow: bitmagnet` firewall rules, and removes `/opt/bitmagnet`. Retains `/var/lib/bitmagnet`, `/etc/bitmagnet`, the `bitmagnet` system user, the PostgreSQL database/role, any retained rollback snapshots/database dumps under `/opt/bitmagnet.af-backup.*`, and any orphaned pre-stage backup directories under `/opt/.bitmagnet-prebackup.*` (up to ~2× DB size if a prior update was killed by `SIGKILL` during `pg_dump`).
  - To remove retained rollback dumps and any orphaned pre-stage backup directories manually after a default uninstall:
    ```bash
    sudo rm -rf /opt/bitmagnet.af-backup.* /opt/.bitmagnet-prebackup.*
    ```
- **Full purge (`DELETE_DATA=true`):** Verifies installer ownership provenance (`/opt/AetherFlow/logs/bitmagnet_database_owner.json`) and refuses unsafe DSN/YAML overrides, drops the installer-owned PostgreSQL database and role (never touching unrelated databases or stopping PostgreSQL), removes `/var/lib/bitmagnet`, `/etc/bitmagnet`, `/opt/bitmagnet.af-backup.*` rollback snapshots/dumps, `/opt/.bitmagnet-prebackup.*` pre-stage backups, and the `bitmagnet` system user.
