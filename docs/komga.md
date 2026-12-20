# Komga

[Komga](https://komga.org/) is a native self-hosted media server for comics, manga, BDs, magazines, and eBooks with OPDS v1/v2, reading lists, and Kobo/KOReader sync.

## Architecture & Paths

| Item | Path / Value |
| :--- | :--- |
| Package ID | `komga` |
| Systemd unit | `af-komga.service` |
| Service account | `komga:komga` (unprivileged system user, `/usr/sbin/nologin`) |
| Default listener | `127.0.0.1:8450` (behind the AetherFlow Apache2 subdomain gateway) |
| Application directory | `/opt/komga` (`komga.jar`, `komga` launcher, `.af-version`) |
| Data directory (`KOMGA_CONFIGDIR`) | `/var/lib/komga` (`0750`, `komga:komga`; `database.sqlite`, `tasks.sqlite`, `sessions.sqlite`, `lucene/`, `fonts/`, `logs/`, `application.yml`) |
| Initial Spring config | `/var/lib/komga/application.yml` (`0600`, `komga:komga`) |
| Configuration directory | `/etc/komga` (`0700`, `root:root`) |
| Environment configuration | `/etc/komga/komga.env` (`0600`, `root:root`; read by systemd as `root`) |
| Readiness endpoint | `http://127.0.0.1:<port>/actuator/health` (default readiness budget: `AF_READINESS_ATTEMPTS=180`, ~180s for JVM startup and Flyway SQLite migrations) |

## Java Runtime

Komga requires **Java 17 or newer**. The installer first looks for a suitable `komga`-accessible Java 17+ runtime in `/usr/bin/java`, `/usr/lib/jvm/java-*-openjdk-*/bin/java` (highest major version first), `/usr/lib/jvm/default-java/bin/java`, and then `PATH` (skipping binaries under `/root` or not executable by `komga`).

If no suitable runtime is installed, the installer selects an available headless JRE package from APT in order of preference:

1. `openjdk-21-jre-headless` (Debian 13 trixie, Ubuntu 24.04+)
2. `openjdk-17-jre-headless` (Debian 12 bookworm, Ubuntu 22.04/24.04)
3. `default-jre-headless` (only when `apt-cache depends` confirms it provides OpenJDK 17+)

If no Java 17+ runtime is available on the host or in APT, the installer fails clearly before modifying application state.

## Configuration & Memory Tuning

Runtime environment settings live in `/etc/komga/komga.env` (`0600`, `root:root`):

- `KOMGA_CONFIGDIR=/var/lib/komga` — managed key always pinned to `/var/lib/komga` so systemd sandboxing, rollback snapshots, and data purge match the live data directory.
- `KOMGA_JAVA_BIN` — selected Java 17+ executable path.
- `SERVER_PORT=8450` — allocated via `AF_APP_PORT`; on updates without an explicit `AF_APP_PORT`/`AETHERFLOW_APP_PORT`, an existing valid `SERVER_PORT` in `/etc/komga/komga.env` is preserved.
- `SERVER_ADDRESS=127.0.0.1` — overridable via `AF_BIND_ADDRESS` and preserved across updates.
- `SERVER_FORWARD_HEADERS_STRATEGY=framework` — trusts `X-Forwarded-*` headers from the AetherFlow reverse proxy.
- `KOMGA_JAVA_OPTS=-Djava.awt.headless=true -Xmx1g` — passed as JVM launcher arguments by `/opt/komga/komga` (avoiding `Picked up JAVA_TOOL_OPTIONS` stderr noise) and preserved across updates.

To increase the JVM heap limit for large libraries, edit `KOMGA_JAVA_OPTS` in `/etc/komga/komga.env` (for example `-Djava.awt.headless=true -Xmx2g`), or set `JAVA_TOOL_OPTIONS` in `/etc/komga/komga.env` if you prefer an operator-level JVM env override, then restart `af-komga.service`. Note that `AF_KOMGA_JAVA_OPTS` / `AF_KOMGA_JAVA_TOOL_OPTIONS` only apply to direct Bash runs and are not forwarded by `aetherflow-runner.service`.

Additional Spring/Komga properties may be added to `/var/lib/komga/application.yml` (`0600`, `komga:komga`), which Komga imports automatically and the installer preserves across updates without widening its permissions.

> **Important:** Settings configured inside Komga's Web UI (**Server Settings → Server Port** and **Base URL**) are persisted in Komga's database and override `SERVER_PORT` from `/etc/komga/komga.env`. Keep them aligned with AetherFlow's allocated port and reverse proxy configuration.

## Optional Native Codecs & Kepubify

This package installs the upstream Komga JAR and headless Java runtime only. Optional third-party native image libraries (such as `libjxl`, `libwebp`, `libheif`, or `libvips`) and `kepubify` (for Kobo KEPUB conversion) are **not** installed automatically; operators who want those features can install them separately and configure their paths in Komga.

## Initial Admin Account

On fresh installations (when no existing `/var/lib/komga/database.sqlite` is present), after `af-komga.service` passes readiness and before activation backups are finalized, the installer claims the server via `POST /api/v1/claim` and then verifies ownership with an authenticated `GET /api/v2/users/me` request:

- **Login email**: `MASTER_USER` if it already contains `@`, otherwise `<MASTER_USER>@aetherflow.local`. The exact email address is logged to `/var/log/aetherflow/install-komga.log`.
- **Password**: `AF_CONFIG_PASS` (falling back to `MASTER_PASS`), sent via stdin to `curl -K -` (never passed on process arguments or logged). Because Komga's claim API accepts the password in an HTTP header, passwords must consist of printable ASCII characters with no leading or trailing whitespace.
- **Fail-closed claim guard**: If a fresh installation without an existing database reports `isClaimed: true` or fails claim/ownership verification, the installer fails closed and rolls back the installation rather than adopting an unknown account.
- **Listener ownership guard**: Early before stopping/staging and again right before starting `af-komga.service`, the installer refuses to proceed if a foreign process is already listening on a socket that would accept connections for the target bind address and port (or if `/proc/net/tcp{,6}` cannot be verified). `localhost` probes are mapped directly to `127.0.0.1` so `curl` never falls over to `[::1]`. Immediately before every credential-bearing request (`POST /api/v1/claim`, `GET /api/v2/users/me`) and before publishing `.af-version` and `/install/.komga.lock`, it verifies via `af_listener_owned_by_unit af-komga.service "$APP_PORT" "$PROBE_CONNECT_ADDR"` that active `af-komga.service` exclusively owns every relevant listener (supporting both loopback and specific LAN binds), failing closed with rollback if not.

On updates and reinstalls with an existing `/var/lib/komga/database.sqlite`, admin seeding is skipped and existing users are preserved.

## Adding Library Folders & Sandbox Permissions

Library folders are configured by the operator in the Komga Web UI.

- **Base unit (`af-komga.service`)**: Runs under `ProtectSystem=strict`, `ProtectHome=read-only`, `UMask=0027`, and `ReadWritePaths=/var/lib/komga`.
- **AetherFlow runner sandbox drop-in (`config/package_automation.json`)**: When managed by `aetherflow-runner.service`, Komga uses the `java` sandbox profile (`MemoryDenyWriteExecute` omitted for JVM JIT) with `UMask=0077` and `ReadWritePaths=/var/lib/komga /tmp -/mnt -/media -/srv -/downloads -/mnt/unionfs`. Under the runner, libraries under `/mnt`, `/media`, `/srv`, `/downloads`, and `/mnt/unionfs` **are writable** by Komga (subject to standard Linux permissions for `komga:komga`).

Ensure the `komga` user (or group) has filesystem read + execute (traverse) permissions on your comic/manga directories (e.g., `chmod a+rX` or ACLs/group membership), and write permissions only where you intend to use Komga's in-library modification features (such as book deletion, import, or CBZ conversion). If you store writable libraries outside the runner's default `ReadWritePaths` roots (or run without the runner drop-in), add a systemd drop-in with `ReadWritePaths=<your-library-path>`.

## Updates, Rollback Snapshots & Uninstall

- **Scoped rollback snapshots**: During updates, the installer checks free disk space before downloading and staging, then snapshots `/opt/komga`, `/etc/komga`, `af-komga.service`, `/var/lib/komga/application.yml`, and SQLite database files (`*.sqlite`, `*.sqlite-wal`, `*.sqlite-shm`) under `/opt/komga.af-backup.*`. `logs/` and `lucene/` are excluded from snapshots to avoid copying large indexes (Komga rebuilds its Lucene index automatically).
- **Default uninstall** (`DELETE_DATA=false`): stops and removes `af-komga.service` and `/opt/komga`, while retaining `/var/lib/komga`, `/etc/komga`, backups, and the `komga` user.
- **Full purge** (`DELETE_DATA=true`): additionally purges `/var/lib/komga`, `/etc/komga`, transaction backups, and the `komga` system user/group.
