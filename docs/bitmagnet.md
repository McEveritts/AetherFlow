# bitmagnet

**bitmagnet** is a self-hosted BitTorrent DHT crawler, content classifier, and torrent search engine (with Torznab and GraphQL APIs) backed by native PostgreSQL (**PostgreSQL 13 or newer** required).

> [!WARNING]
> **Bandwidth, Upstream Status, and Security Notice**
> - The BitTorrent DHT crawler generates substantial continuous bandwidth, disk I/O, and high UDP/TCP connection counts on port `3334` (by default).
> - Upstream's last stable release is **`v0.10.0`** (2025-03-02; a `v0.10.1-beta.1` prerelease also exists).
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

bitmagnet's environment variables (`/etc/bitmagnet/bitmagnet.env`) take precedence over optional YAML files (`/var/lib/bitmagnet/config.yml` or `/var/lib/bitmagnet/.config/bitmagnet/config.yml`). Fresh installs write `POSTGRES_DSN` alongside the split `POSTGRES_*` variables so environment `POSTGRES_DSN` always outranks YAML `postgres.dsn` and split fields.

- **Database (`postgres:`), HTTP (`http_server:`), and DHT (`dht_server:`) settings belong exclusively in `/etc/bitmagnet/bitmagnet.env`.**
- Both the installer and remover install/require `python3-yaml` (PyYAML) to inspect any existing `config.yml` and fail closed if PyYAML cannot be imported, if YAML syntax is invalid, if `bitmagnet.env` sets `EXTRA_CONFIG_FILES`, `XDG_CONFIG_HOME`, any libpq `PG*` variable, an empty `POSTGRES_HOST=`, or conflicting `POSTGRES_DSN` vs `POSTGRES_*` values, or if any systemd drop-in for `af-bitmagnet.service` overrides `Environment=`, `EnvironmentFile=`, `PassEnvironment=`, `UnsetEnvironment=`, or `WorkingDirectory=`.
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

Because the AetherFlow Apache gateway always proxies to `127.0.0.1:<port>`, AetherFlow enforces **`127.0.0.1`** by default and rejects other loopback addresses (`::1`, `127.0.0.2`, etc.) as well as specific non-loopback interface IPs (which would cause gateway `502` errors and leave `127.0.0.1:<port>` unowned). If you explicitly need to expose bitmagnet beyond loopback, set `AF_BITMAGNET_ALLOW_PUBLIC_BIND=1` with wildcard **`0.0.0.0`** or dual-stack **`[::]`** (via `AF_BIND_ADDRESS` or retained `HTTP_SERVER_LOCAL_ADDRESS`) and restrict network access externally, because bitmagnet exposes `/graphql`, `/import`, and `/debug/pprof` without authentication.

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

## Updates, Backups & Rollback Caveats

- **Large-database auto-backup limit (`AF_BITMAGNET_MAX_AUTO_BACKUP_BYTES`):** `af-runner` enforces a hard **3600-second** script execution limit. Before stopping `af-bitmagnet.service`, version-changing updates query `pg_database_size()` and refuse automated backup + preflight replay if the database exceeds **`AF_BITMAGNET_MAX_AUTO_BACKUP_BYTES`** (default **4 GiB** / `4294967296` bytes) or if the estimated dump + preflight replay + rollback reserve cannot fit in the remaining runner time budget. For databases larger than 4 GiB:
  1. Take and verify a manual `pg_dump` backup first.
  2. Stop `af-bitmagnet.service` (`sudo systemctl stop af-bitmagnet.service`).
  3. Run the update directly via CLI with `AF_BITMAGNET_SKIP_DB_BACKUP=1` (prints a loud warning and disables automated DB restore on rollback):
     ```bash
     sudo env AF_PACKAGE_ACTION=update AF_BITMAGNET_SKIP_DB_BACKUP=1 \
       bash /opt/AetherFlow/current/packages/package/install/installpackage-bitmagnet
     ```
     Alternatively, raise `AF_BITMAGNET_MAX_AUTO_BACKUP_BYTES` only if your host I/O can complete `pg_dump` + preflight replay + migrations + potential rollback replay well within 3600 seconds.
- **Pre-migration database backup & disk sizing:** When updating to a **different** bitmagnet version (or when the database's `goose_db_version` drifted from `/etc/bitmagnet/.af-schema-version`, or when `/opt/bitmagnet/.af-version` is absent), the installer prunes obsolete/incomplete DB dumps first, then checks free disk space **before** stopping `af-bitmagnet.service`:
  - Plain SQL dump on `/opt` (`2× DB size`), transactional preflight/rollback DB rewrite on PostgreSQL's resolved `data_directory` (`2× DB size`), and WAL growth on PostgreSQL's resolved `pg_wal` directory (`SHOW max_wal_size`), plus `64 MiB` headroom per filesystem.
  - Symlinked `data_directory` and `pg_wal` paths are resolved with `realpath` for `df`/`stat` checks. When `/opt`, `data_directory`, and/or `pg_wal` share the same filesystem (`st_dev`), their requirements are **summed** against that filesystem's available space.
  - For remote PostgreSQL DSNs, only local `/opt` space for the SQL dump is checked; the installer prints a warning that remote server disk space, WAL capacity, and preflight replay load are not checked automatically.
- **Same-version reinstalls & toggles:** When both `/opt/bitmagnet/.af-version` and the database's applied `public.goose_db_version` match the last committed install (for example, changing ports or toggling the DHT crawler), the installer skips `backup_configured_database` and its preflight replay. If `goose_db_version` changed relative to `/etc/bitmagnet/.af-schema-version`, the installer treats the run as migration-capable and takes a backup.
- **Backup retention & failed-update cleanup:**
  - During rollback of a failed update, once `restore_configured_database` succeeds (or if the backup never completed), the rollback hook removes that failed attempt's `database/` dump safely (`O_NOFOLLOW`) so repeated failed updates do not accumulate full DB dumps on `/opt`. If database restore itself fails, the dump and `.af-archive-pending` marker are preserved for manual operator recovery.
  - After a successful update commits, AetherFlow retains at most **one** completed database dump across `/opt/bitmagnet.af-backup.*` snapshots. Note that `write_lock` / `finish_app_archive_update` prune `/opt/bitmagnet.af-backup.*` directories to the newest 2 by modification time, so multiple subsequent same-version reinstalls can age out an older version-change backup directory containing the prior DB dump.
- **Startup migration readiness budget:** Version-changing (or schema-drifted) updates allow up to **600 seconds** (capped automatically to the remaining runner budget minus a safety margin and measured/estimated rollback reserve so rollback still fits within 3600 seconds) for `http://127.0.0.1:<port>/webui/` readiness so PostgreSQL schema migrations and index builds can finish before rolling back. Note that `/webui/` readiness implies startup migrations completed **only while `HTTP_SERVER_OPTIONS` keeps its default `*`**. If readiness or listener-ownership verification fails, AetherFlow automatically rolls back the binary, systemd unit, configuration, firewall state, and PostgreSQL database.

---

## Uninstall & Data Retention

- **Default uninstall (`DELETE_DATA=false`):** Stops and removes `af-bitmagnet.service`, closes `AetherFlow: bitmagnet` firewall rules, and removes `/opt/bitmagnet`. Retains `/var/lib/bitmagnet`, `/etc/bitmagnet`, the `bitmagnet` system user, the PostgreSQL database/role, and any retained rollback snapshots/database dumps under `/opt/bitmagnet.af-backup.*`.
  - To remove retained rollback dumps manually after a default uninstall:
    ```bash
    sudo rm -rf /opt/bitmagnet.af-backup.*
    ```
- **Full purge (`DELETE_DATA=true`):** Verifies installer ownership provenance (`/opt/AetherFlow/logs/bitmagnet_database_owner.json`) and refuses unsafe DSN/YAML overrides, drops the installer-owned PostgreSQL database and role (never touching unrelated databases or stopping PostgreSQL), removes `/var/lib/bitmagnet`, `/etc/bitmagnet`, `/opt/bitmagnet.af-backup.*` rollback snapshots/dumps, and the `bitmagnet` system user.
