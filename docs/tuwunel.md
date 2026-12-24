# Tuwunel (Matrix Homeserver)

Tuwunel is a native Rust [Matrix](https://matrix.org/) homeserver with an embedded RocksDB database, packaged for AetherMarketplace as a single static binary managed by `af-tuwunel.service`.

## Runtime Layout

| Component | Path / Value | Permissions |
| :--- | :--- | :--- |
| Service unit | `/etc/systemd/system/af-tuwunel.service` | `0644` `root:root` |
| Service account | `tuwunel:tuwunel` (`/usr/sbin/nologin`) | Unprivileged system user |
| Binary & version receipt | `/opt/tuwunel/tuwunel`, `/opt/tuwunel/.af-version` | `0755` `root:root` |
| Configuration | `/etc/tuwunel/tuwunel.toml` | `0640` `root:tuwunel` |
| Registration token file | `/etc/tuwunel/.registration_token` | `0640` `root:tuwunel` (intentional: service reads `token_file`, cannot rewrite it) |
| RocksDB database & media | `/var/lib/tuwunel` | `0750` `tuwunel:tuwunel` |
| Default listener | `127.0.0.1:8465` (`AF_APP_PORT` / `AF_BIND_ADDRESS`) | Loopback behind Apache gateway |
| Readiness probe | `GET http://127.0.0.1:<port>/_matrix/client/versions` | Checked before lock & version commit |

`AF_BIND_ADDRESS` must be a literal IPv4 or IPv6 address (`localhost` is normalized to `127.0.0.1`). **Do not set `AF_BIND_ADDRESS` to anything other than `127.0.0.1` (or `localhost`) when using AetherFlow's Apache gateway**, because the managed reverse proxy forwards traffic to `http://127.0.0.1:<port>/` and any other bind address breaks gateway routing.

On updates and reinstalls, `aetherflow-runner` always exports the allocated `AF_APP_PORT`. When `/etc/tuwunel/tuwunel.toml` already uses that port—or defines a port list containing it, such as `port = [8465, 8448]`—the installer skips editing `tuwunel.toml` completely so operator customizations and multi-port lists are not collapsed. If an explicit `AF_APP_PORT` / `AETHERFLOW_APP_PORT` differs from the configured port, a scalar `port` is updated in place and a list-valued `port` has only its first element replaced so additional ports remain intact. `AF_BIND_ADDRESS` is only applied on update/reinstall when explicitly provided.

## Passing `AF_TUWUNEL_*` Environment Variables

> [!IMPORTANT]
> **Panel jobs cannot pass per-job `AF_TUWUNEL_*` variables.** Per job, `aetherflow-runner.service` sets lifecycle variables (`AF_PACKAGE_ACTION`, `AF_APP_PORT`, `AF_TARGET_VERSION`, `DELETE_DATA`, `AF_KEEP_EXISTING_SECRETS`, `AF_REQUIRE_DOWNLOAD_SHA256`, and standard runner defaults) and the script inherits the `aetherflow-runner.service` daemon environment (with runner secrets stripped); the AetherFlow web UI does not accept custom per-job `AF_TUWUNEL_*` overrides.

To configure any `AF_TUWUNEL_*` variable (`AF_TUWUNEL_SERVER_NAME`, `AF_TUWUNEL_PUBLIC_HOST`, `AF_TUWUNEL_ENABLE_FEDERATION`, `AF_TUWUNEL_MAX_DB_BACKUP_MB`, `AF_TUWUNEL_SKIP_DB_BACKUP`, `AF_TUWUNEL_SHA256`, `AF_TUWUNEL_GPG_KEY_SHA256`, `AF_TUWUNEL_GPG_KEY_URL`), use one of two methods:

1. **Runner daemon environment (recommended for panel-driven jobs)**: Add a systemd drop-in for `aetherflow-runner.service` (e.g., `/etc/systemd/system/aetherflow-runner.service.d/tuwunel.conf` with `[Service]` and `Environment="AF_TUWUNEL_..."`), run `sudo systemctl daemon-reload && sudo systemctl restart aetherflow-runner`, run the panel install/update, and remove one-shot overrides afterward if desired.
2. **Manual root invocation**: Run the installer directly as `root` with the desired variables exported (e.g., `sudo AF_TUWUNEL_SERVER_NAME=matrix.example.com bash /opt/AetherFlow/current/packages/package/install/installpackage-tuwunel`). Note that running the script directly bypasses `af-runner` lifecycle locks, pre-run snapshots, and SQLite ingress persistence.

## `server_name` Permanence & Resolution

In Matrix, `server_name` is baked into every user ID (`@alice:<server_name>`), room alias, and database record. **Once `/var/lib/tuwunel` is initialized on first boot, `server_name` can never be changed without wiping `/var/lib/tuwunel` and starting over.** Likewise, AetherFlow's managed ingress domain must remain `tuwunel.<base_domain>` unless `AF_TUWUNEL_SERVER_NAME` (and, if needed, `AF_TUWUNEL_PUBLIC_HOST`) was configured **before the first install** (via the runner daemon environment or a manual first install).

On a fresh install (when `/etc/tuwunel/tuwunel.toml` does not yet exist), `server_name` is selected in this order (with no `hostname -f` fallback):

1. **`AF_TUWUNEL_SERVER_NAME`**: Explicit fresh-install override (for example, `example.com` for apex-domain usernames or `matrix.example.com` for a custom subdomain). On updates and reinstalls where `/etc/tuwunel/tuwunel.toml` already exists, `AF_TUWUNEL_SERVER_NAME` and `AF_TUWUNEL_PUBLIC_HOST` are ignored with a visible warning and the persisted config is retained.
2. **AetherFlow base domain**: When an AetherFlow SQLite database exists, the installer always performs a strict read of `settings.base_domain` (via a bounded private scratch copy as root or on WAL-mode databases so no `-wal`/`-shm` sidecars are created next to the DB) and derives `tuwunel.<base_domain>`. If the DB is readable with an empty `settings.base_domain` and `AETHERFLOW_BASE_DOMAIN` is set, the installer accepts the environment domain with a visible warning (matching backend initialization); environment-only fallbacks are otherwise used only when no DB candidate exists.
3. **Fixed safe local default**: When neither `AF_TUWUNEL_SERVER_NAME` nor a base domain is configured (confirmed either because no AetherFlow database exists or because `settings.base_domain` is empty), `server_name` defaults to `tuwunel.aether.local` with a visible warning. Enabling federation later requires wiping `/var/lib/tuwunel` and reinstalling with a routable public `server_name`. If an AetherFlow database exists but cannot be read during a fresh install (for example, `database is locked`, permissions error, or corrupt/unsafe file), the installer **fails closed** with a retry message rather than silently falling back to `tuwunel.aether.local` or an unverified `AETHERFLOW_BASE_DOMAIN` (unless `AF_TUWUNEL_SERVER_NAME` is explicitly supplied).

> [!NOTE]
> The fresh-install strict base-domain check stops at the **first existing** database candidate (`AF_DB_PATH`, `DB_PATH`, `AETHERFLOW_DB_PATH`, `DATA_DIR/aetherflow.sqlite`, or standard `/var/lib/aetherflow/aetherflow.sqlite` paths) and **fails closed** rather than silently guessing `server_name`. In addition to locked, unreadable, corrupt, or schema-less databases, the strict reader fails closed with a distinct error for three specific conditions:
> - **Size cap exceeded**: the database plus any `-wal`/`-journal` sidecars exceeds the `2 GiB` (`2048 MiB`) scratch copy limit.
> - **Insufficient scratch space**: the private scratch copy requires `2 × (DB + WAL/journal) + 16 MiB` free on `/var/tmp`, `/tmp`, or `/run` (reported as `no scratch space (needed N MiB, free M MiB on X)`).
> - **Symlinked path**: any symlink on the database file, its parent directories, or its `-wal`/`-shm`/`-journal` sidecars is refused (`symlinked path refused`).
>
> If you hit any of these errors, resolve the underlying cause (free scratch space, replace symlinks with real paths, or unset/remove a stray `AF_DB_PATH`/`DB_PATH`) and retry, **or** bypass the automatic database lookup on fresh install by passing `AF_TUWUNEL_SERVER_NAME=<your-server-name>` explicitly via a runner daemon drop-in or manual root CLI invocation (e.g., `sudo AF_TUWUNEL_SERVER_NAME=tuwunel.example.com bash /opt/AetherFlow/current/packages/package/install/installpackage-tuwunel`).

On a fresh install, the `[global.well_known]` host (`client = "https://<host>"`, `server = "<host>:443"`) is resolved in this order:

1. **`AF_TUWUNEL_PUBLIC_HOST`**: Explicit public gateway hostname (or `host:port`) override.
2. **Subdomain `AF_TUWUNEL_SERVER_NAME`**: When `AF_TUWUNEL_SERVER_NAME` is a routable subdomain (3+ labels such as `matrix.example.com`, and not equal to the apex base domain), `[global.well_known]` is derived directly from `AF_TUWUNEL_SERVER_NAME`. **Because AetherFlow's default managed ingress vhost is `tuwunel.<base_domain>`, you must set the app's AetherFlow ingress public domain (or external reverse proxy) to that exact host** so `/.well-known/matrix/*` and client/federation traffic reach Tuwunel.
3. **AetherFlow base domain**: `tuwunel.<base_domain>` (including when `AF_TUWUNEL_SERVER_NAME` is set to the apex `<base_domain>`).

Note that if the resolved `well_known` host (from `AF_TUWUNEL_PUBLIC_HOST` or a subdomain `AF_TUWUNEL_SERVER_NAME`) includes an explicit port (`host:port`), `[global.well_known]` sets `client = "https://host:port"` and `server = "host:port"` rather than appending `:443`.

If `/var/lib/tuwunel/CURRENT` already exists while `/etc/tuwunel/tuwunel.toml` is missing, the installer **refuses to generate a fresh configuration** so an initialized RocksDB database cannot be corrupted with a mismatched `server_name`. Restore the original `tuwunel.toml` or explicitly purge `/var/lib/tuwunel` before reinstalling.

## Federation & `.well-known` Delegation Through the Gateway

**Federation is disabled by default** (`[global.federation] enable = false`), even when an AetherFlow base domain is configured.

Before enabling federation:

1. Ensure `server_name` is a routable public domain (either `tuwunel.<base_domain>` or an explicit `AF_TUWUNEL_SERVER_NAME`; `localhost`, IP literals, single-label names including bare `test`/`example`/`invalid`, `*.local`, `*.localdomain`, `*.lan`, `*.internal`, `*.home.arpa`, `*.test`, `*.example`, `*.invalid`, `*.onion`, and `*.alt` are rejected when `AF_TUWUNEL_ENABLE_FEDERATION=1`).
2. Enable **external access**, valid **TLS** certificates, and **`.well-known` delegation** through the AetherFlow Apache gateway and verify `https://tuwunel.<base_domain>/.well-known/matrix/server` and `https://tuwunel.<base_domain>/.well-known/matrix/client` are reachable over HTTPS.
3. Either pass `AF_TUWUNEL_ENABLE_FEDERATION=1` on a fresh install with a public `server_name`, or set `enable = true` under `[global.federation]` in `/etc/tuwunel/tuwunel.toml` and **restart** `af-tuwunel` (`sudo systemctl restart af-tuwunel`; a `SIGUSR1` reload does not toggle federation).

When a base domain is configured, AetherFlow's Apache TLS vhost for `tuwunel.<base_domain>` terminates HTTPS on port `443` and proxies directly to `http://127.0.0.1:<port>/` without AetherFlow gateway authentication (`tuwunel` is not in `requires_external_app_auth`):

1. Remote Matrix homeservers query `https://tuwunel.<base_domain>/.well-known/matrix/server`.
2. Tuwunel responds with `{"m.server": "tuwunel.<base_domain>:443"}`.
3. Remote homeservers send federation traffic (`/_matrix/federation/*`, `/_matrix/key/*`) over HTTPS port `443` through the Apache gateway — **no separate port `8448` listener or firewall rule is needed**.
4. Matrix clients query `https://tuwunel.<base_domain>/.well-known/matrix/client` and receive `{"m.homeserver": {"base_url": "https://tuwunel.<base_domain>"}}`.

> [!IMPORTANT]
> **Apache Reverse Proxy Behavior for Matrix**: AetherFlow's managed Apache vhost for `tuwunel` configures `AllowEncodedSlashes NoDecode` and `ProxyPass / http://127.0.0.1:<port>/ nocanon` so Apache does not canonicalize paths containing `%2F` (required for Matrix v3+ event IDs and federation signature verification). The gateway does not set a custom `LimitRequestBody` directive for `tuwunel`; Apache 2.4.54+ defaults to `1 GiB`, which comfortably covers Tuwunel's `max_request_size = 52428800` (50 MiB). If you raise `max_request_size` above Apache's default body limit, adjust Apache's `LimitRequestBody` accordingly.

If you set `AF_TUWUNEL_SERVER_NAME=<base_domain>` (apex-domain usernames like `@alice:example.com` instead of `@alice:tuwunel.example.com`), your apex domain `https://<base_domain>/.well-known/matrix/client` and `https://<base_domain>/.well-known/matrix/server` must also serve or proxy the same JSON pointing to `tuwunel.<base_domain>` / `tuwunel.<base_domain>:443`.

## Registration Policy & First-Admin Bootstrap

Public registration is **closed by default** (`[global.registration] enable = false`). On fresh install, the installer pre-generates a 256-bit random token in `/etc/tuwunel/.registration_token` (`0640 root:tuwunel` — intentional so the `tuwunel` service account can read `token_file` at runtime while preventing the service from rewriting it) and sets `grant_admin_to_first_user = true`.

> [!NOTE]
> Per upstream Tuwunel v2.1.x (`src/core/config/check.rs::check_registration`), enabling `[global.registration] enable = true` (legacy `allow_registration = true`) **without** a non-empty `token` or `token_file` (or a required SMTP email stage, or the explicit open-registration override) is rejected at startup and configuration reload.

### Option 1: Register the First Admin via Matrix Client (Recommended)

1. Read the generated bootstrap token as root:
   ```bash
   sudo cat /etc/tuwunel/.registration_token
   ```
2. Temporarily set `enable = true` under `[global.registration]` in `/etc/tuwunel/tuwunel.toml` and reload Tuwunel without restarting:
   ```bash
   sudo systemctl reload af-tuwunel
   ```
3. Register your admin account from any Matrix client (Element, FluffyChat, Cinny, etc.) through the Apache gateway (`https://tuwunel.<base_domain>`) and supply the registration token when prompted. The first registered account is automatically promoted to server admin and joined to `#admins:<server_name>`.
4. **Disable registration and rotate the bootstrap token**:
   - Set `enable = false` back under `[global.registration]` in `/etc/tuwunel/tuwunel.toml` and reload (`sudo systemctl reload af-tuwunel`).
   - Rotate `/etc/tuwunel/.registration_token` so the bootstrap secret cannot be reused if registration is re-enabled later:
     ```bash
     openssl rand -hex 32 | sudo tee /etc/tuwunel/.registration_token >/dev/null
     sudo chown root:tuwunel /etc/tuwunel/.registration_token
     sudo chmod 0640 /etc/tuwunel/.registration_token
     ```
5. **Creating additional accounts**:
   - Keep `registration.enable = false` and create users directly from `#admins` with `!admin users create-user <username>` (recommended).
   - Or, if you want self-service one-time invite tokens via `!admin token issue --once`, keep `registration.enable = true` alongside an unshared high-entropy static `token_file` (required by v2.1.x `check_registration` — do not remove `token_file` while `enable = true`), and rotate `token_file` if it was ever shared.

### Option 2: Offline CLI Bootstrap

Alternatively, stop the service briefly and create the first admin locally:

```bash
sudo systemctl stop af-tuwunel
sudo runuser -u tuwunel -- /opt/tuwunel/tuwunel -c /etc/tuwunel/tuwunel.toml \
    --execute "users create-user <username>" --execute "server shutdown"
sudo systemctl start af-tuwunel
```

> [!WARNING]
> `users create-user <username>` prints the generated password directly to **stdout**; run it in a private terminal session and avoid capturing its output in shared logs. Because `grant_admin_to_first_user = true` is configured by default, the first user created or registered on a fresh server is automatically promoted to server admin and joined to `#admins:<server_name>`.

## Presence, Telemetry, Uploads & Client IP Handling

- **Telemetry**: Upstream Sentry and Jaeger/OTLP telemetry remain disabled by default.
- **Presence**: Local presence is enabled (`allow_local = true`), while federated presence (`allow_incoming = false`, `allow_outgoing = false`) is disabled by default to avoid high EDU overhead in large federated rooms.
- **Uploads**: `[global.http] max_request_size = 52428800` (50 MiB).
- **Client IP & Proxy Headers**: AetherFlow's Apache gateway strips client-supplied `X-Real-IP`, `X-Forwarded-For`, `Forwarded`, `True-Client-IP`, `CF-Connecting-IP`, and `X-Client-IP`, sets `X-Real-IP "%{REMOTE_ADDR}s"`, and lets `mod_proxy` append only the real client IP to `X-Forwarded-For`. Tuwunel is configured with `[global.http] ip_source = "x_real_ip"`, so it uses only the Apache-injected `X-Real-IP` header for client IP tracking and login rate limiting.
- **Loopback Password Login Note**: Per upstream Tuwunel (`src/core/config/http.rs`), when `http.ip_source` is configured to a header source such as `"x_real_ip"`, password authentication (`/_matrix/client/v3/login`) and UIAA require a valid `X-Real-IP` header **even for direct loopback (`127.0.0.1`) requests** and refuse authentication if the header is missing or invalid. Connect Matrix clients through the Apache gateway (or supply `X-Real-IP` during direct loopback debugging; changing `ip_source` requires `systemctl restart af-tuwunel` rather than reload).

## Upgrades, Verification, Rollback & Uninstall

- **Supported versions**: Only Tuwunel **v2.1.0 and newer** are supported; earlier releases did not publish GPG-signed `SHA256SUMS` / `SHA256SUMS.asc` artifacts (see upstream `docs/deploying/verifying.md`). Pass `AF_TARGET_VERSION` (e.g. `2.1.1`) to install a specific v2.1.0+ release, and optionally `AF_TUWUNEL_SHA256` to pin the `.zst` binary archive's SHA-256 digest.
- **Cryptographic verification**: Every install and update downloads the armored signing key, `SHA256SUMS`, and `SHA256SUMS.asc`, verifies the key file's SHA-256 (pinned by default; override only via `AF_TUWUNEL_GPG_KEY_SHA256` if upstream re-exports the same key with an extended expiry), verifies the detached GPG signature in an isolated temporary `GNUPGHOME` against the strictly pinned primary fingerprint `676A 7C65 B046 1DC2 4DB7 92A3 56FF 52E2 711A 8833` (no fingerprint override env var), cross-checks the `.zst` asset's SHA-256 against both `SHA256SUMS` and the GitHub release API `digest`, and fails closed on any mismatch.
- **Upstream Debian package conflict**: The installer fails closed if the upstream Debian `tuwunel` package is installed (`dpkg`) or `/lib/systemd/system/tuwunel.service` is present. Remove the upstream package before installing AetherFlow-managed Tuwunel.
- **No-downgrade**: RocksDB schema migrations are generally one-way; downgrades are refused unless `AF_ALLOW_DOWNGRADE=1` is explicitly set.
- **Pre-update snapshots (`AETHERFLOW_MAX_SNAPSHOT_BYTES`) & installer DB rollback copy**: Panel-driven installs and updates involve **two** separate rollback snapshot layers:
  1. **Runner snapshot (`aetherflow-runner`)**: Before invoking the installer, `af-runner` snapshots `/opt/tuwunel`, `/etc/tuwunel`, and `/var/lib/tuwunel` **excluding** `/var/lib/tuwunel/media` into a private recovery directory under `/var/backups/aetherflow-recovery/` (configurable via `AETHERFLOW_RECOVERY_ROOT`; unprivileged API fallbacks use `<DATA_DIR>/recovery`, e.g., `/var/lib/aetherflow/recovery`), enforced against `AETHERFLOW_MAX_SNAPSHOT_BYTES` (default `2 GiB` / `2147483648` bytes, configured in `aetherflow-runner.service`'s environment). If the RocksDB database alone (without `media/`) exceeds `AETHERFLOW_MAX_SNAPSHOT_BYTES`, the runner aborts before running the installer until you raise `AETHERFLOW_MAX_SNAPSHOT_BYTES` in a systemd drop-in for `aetherflow-runner.service` (or update manually after taking an offline backup).
  2. **Installer DB copy (`AF_TUWUNEL_MAX_DB_BACKUP_MB`)**: Separately, before staging an update over an existing `/var/lib/tuwunel`, `installpackage-tuwunel` sizes `/var/lib/tuwunel` **excluding `/var/lib/tuwunel/media` and any `/var/lib/tuwunel/.af-quarantine.*`** against `AF_TUWUNEL_MAX_DB_BACKUP_MB` (default `2048` MiB) and verifies disk headroom directly on `/opt` and `/var/lib/tuwunel` (`2 * DB_SIZE + 256 MiB` when `/opt` and `/var/lib/tuwunel` share a filesystem so both the pre-update copy and rollback restore staging fit, or `DB_SIZE + 256 MiB` on each filesystem when separate), then copies the RocksDB database files (excluding `media/` and `.af-quarantine.*`) into `data-db/` while `af-tuwunel` is stopped and writes `data-db/.af-snapshot-complete` upon completion. If `/var/lib/tuwunel` is a separate filesystem mount or bind mount from `/var/lib`, rollback restore stages inside a root-owned `0700` hidden directory directly under `/var/lib/tuwunel` (carrying a root-written `.af-db-restore-stage` marker) so all swap renames stay same-mount atomic without touching `media/` or `.af-quarantine.*`. Media uploads under `/var/lib/tuwunel/media` are content-addressed and never rewritten by RocksDB schema migrations, so they are **not** included in the installer's rollback copy (include `/var/lib/tuwunel/media` in your own off-host backups). If the RocksDB database (excluding `media/`) exceeds `AF_TUWUNEL_MAX_DB_BACKUP_MB` or free disk space is insufficient, the installer **fails closed** rather than silently skipping the DB snapshot; take an offline backup first and re-run with `AF_TUWUNEL_SKIP_DB_BACKUP=1` (or raise `AF_TUWUNEL_MAX_DB_BACKUP_MB` in the runner daemon env / manual run if disk space permits). Note that during a panel update both the runner snapshot and the installer's DB copy coexist temporarily, so budget disk headroom accordingly. Temporary `data-*` snapshot copies are pruned from `/opt/tuwunel.af-backup.*` once readiness, version commit, and lock creation succeed, and at the start of subsequent runs for any older non-pending `af-tuwunel`-owned backup directories (rollback preserves `data-*` until rollback restart finishes and clears `.af-archive-pending`). Orphaned root-owned restore staging directories (`.tuwunel.af-db-restore.*`, `.tuwunel.af-restore.*`, and `.af-tuwunel.service.af-restore.*`) are logged and swept at installer preflight only when no `.af-archive-pending` backup exists and they hold nothing to recover; a database staging directory must also carry the installer's `.af-db-restore-stage` marker. If any of them holds a `RECOVERY` note, a non-empty `previous/` or `restored/`, or any other file, the installer removes nothing and refuses to continue until you resolve it. Stale `.af-tuwunel-dom.*` scratch directories are swept at the same point. A `DELETE_DATA=true` purge removes all of these directories without that check. Both normal post-stage restarts and rollback restarts run `systemctl reset-failed af-tuwunel.service` first so `StartLimitIntervalSec`/`StartLimitBurst` counters from a crash loop cannot block service startup or rollback recovery.
- **Uninstall**: `removepackage-tuwunel` stops/removes `af-tuwunel.service` (including its `.d` drop-in directory) and `/opt/tuwunel` while preserving `/var/lib/tuwunel`, `/etc/tuwunel`, and the `tuwunel` system user. Pass `DELETE_DATA=true` to purge database, config, backups, leftover restore staging/scratch directories, and the service account; if `/var/lib/tuwunel` is a mount point, `DELETE_DATA=true` empties its contents without following symlinks or crossing into nested mounts and keeps the mount point directory itself (if `/proc/self/mountinfo` cannot be read, it warns and keeps the mount point's contents rather than walking blind, and still completes config, user, and lock removal).

### Manual Recovery After an Interrupted Update

If an update or rollback is interrupted (for example, power loss, `kill -9`, a failed config/unit restore, a failed RocksDB rollback swap, or an incomplete rollback restart), subsequent installer runs refuse to proceed with `"interrupted application update needs recovery"` (or refuse if any `.tuwunel.af-db-restore.*`, `.tuwunel.af-restore.*`, or `.af-tuwunel.service.af-restore.*` staging directory still holds preserved data) until the pending backup and staging state are resolved. Whenever an update fails after taking a pre-update RocksDB snapshot, the installer writes a root-owned `0644` systemd drop-in at `/etc/systemd/system/af-tuwunel.service.d/10-af-recovery-required.conf` (and reloads systemd) **before** handing control to rollback and removes it only after a clean RocksDB restore completes — so even if an earlier rollback step (config/unit restore, `daemon-reload`) fails and skips the DB restore hook, neither a reboot nor `af-heal` can auto-start `af-tuwunel` against a mixed or migrated RocksDB database. Likewise, if an update run with `AF_TUWUNEL_SKIP_DB_BACKUP=1` fails after starting the new binary, the installer writes the drop-in and refuses to restart the old binary (use Case B). Subsequent installs refuse at preflight while `10-af-recovery-required.conf` exists until you complete recovery and remove that drop-in.

1. **Stop the service and confirm it is inactive** before inspecting or touching RocksDB files:
   ```bash
   sudo systemctl stop af-tuwunel
   sudo systemctl is-active af-tuwunel || true
   ```
2. **Inspect the pending backup directory** under `/opt/tuwunel.af-backup.*` (containing `.af-archive-pending` and `.af-archive-owner` = `af-tuwunel`):
   ```bash
   ls -la /opt/tuwunel.af-backup.*/.af-archive-pending
   ls -la /opt/tuwunel.af-backup.XXXXXX/ /opt/tuwunel.af-backup.XXXXXX/data-db/ 2>/dev/null || true
   ```
   Inside that backup directory (`BACKUP_DIR`):
   - `app/`: previous `/opt/tuwunel` binary and `.af-version` receipt (only present when `/opt/tuwunel` existed before the run and activation was reached; absent on an install over retained data after an earlier uninstall).
   - `unit`: previous `/etc/systemd/system/af-tuwunel.service`.
   - `data-0/`: pre-update copy of `/etc/tuwunel` (`tuwunel.toml` and `.registration_token`).
   - `data-db/`: pre-update RocksDB snapshot excluding `media/`. Only complete if `data-db/.af-snapshot-complete` is present.
   - Panel-driven updates also create a separate runner snapshot under `/var/backups/aetherflow-recovery/` (or `AETHERFLOW_RECOVERY_ROOT` if configured; `<DATA_DIR>/recovery` on unprivileged API installs).
   - Also check `/etc/systemd/system/af-tuwunel.service.d/10-af-recovery-required.conf`, `/var/lib/.tuwunel.af-db-restore.*`, `/var/lib/tuwunel/.tuwunel.af-db-restore.*`, `/etc/.tuwunel.af-restore.*`, `/opt/.tuwunel.af-restore.*`, and `/etc/systemd/system/.af-tuwunel.service.af-restore.*` for any recovery drop-in or staging directories retained by a failed swap.
   - The guarded scripts below handle the database staging directories only. For each `.tuwunel.af-restore.*` or `.af-tuwunel.service.af-restore.*` directory, read its `RECOVERY` note, compare `previous/` (the live files from before the rollback) with the current `/etc/tuwunel`, `/opt/tuwunel`, or unit file, copy back what you need, then move the directory elsewhere or delete it. The installer keeps refusing until you do.

Choose **one** of the three cases below based on what exists inside `BACKUP_DIR` and on disk:

#### Case A: No `app/`, no `10-af-recovery-required.conf`, no `.tuwunel.af-db-restore.*`, and no `data-db/.af-snapshot-complete`

Use Case A **only** when **all four** preconditions hold: `${BACKUP_DIR}/app` is absent, `/etc/systemd/system/af-tuwunel.service.d/10-af-recovery-required.conf` is absent, no `.tuwunel.af-db-restore.*` staging directory exists under `/var/lib` or `/var/lib/tuwunel`, and `${BACKUP_DIR}/data-db/.af-snapshot-complete` is absent. That confirms the run was interrupted before activation or DB snapshotting and left no recovery guard or partial DB swap behind. (Note: an install over retained data after an earlier uninstall also has no `app/`, so **never** choose Case A solely because `app/` is missing — if a DB snapshot, recovery drop-in, or `.tuwunel.af-db-restore.*` staging directory exists, use Case C, or Case B if `data-db/.af-snapshot-complete` is missing.)

Do **not** overwrite live files; run this guarded script to verify all preconditions, clear the pending marker, reload systemd, and start the service (if installed):

```bash
sudo BACKUP_DIR=/opt/tuwunel.af-backup.XXXXXX bash -euo pipefail <<'EOF'
DATA_DIR="/var/lib/tuwunel"
DATA_PARENT="$(dirname "${DATA_DIR}")"

if [ ! -d "${BACKUP_DIR}" ]; then
    echo "ERROR: Backup directory not found: ${BACKUP_DIR}" >&2
    exit 1
fi
if [ -d "${BACKUP_DIR}/app" ]; then
    echo "ERROR: ${BACKUP_DIR}/app exists — use Case B or Case C instead." >&2
    exit 1
fi
if [ -e /etc/systemd/system/af-tuwunel.service.d/10-af-recovery-required.conf ] || [ -L /etc/systemd/system/af-tuwunel.service.d/10-af-recovery-required.conf ]; then
    echo "ERROR: /etc/systemd/system/af-tuwunel.service.d/10-af-recovery-required.conf exists — use Case C (or Case B if data-db/.af-snapshot-complete is missing) instead." >&2
    exit 1
fi
if [ -e "${BACKUP_DIR}/data-db/.af-snapshot-complete" ] || [ -L "${BACKUP_DIR}/data-db/.af-snapshot-complete" ]; then
    echo "ERROR: ${BACKUP_DIR}/data-db/.af-snapshot-complete exists — use Case C instead." >&2
    exit 1
fi
for stage in "${DATA_PARENT}/.tuwunel.af-db-restore."* "${DATA_DIR}/.tuwunel.af-db-restore."*; do
    if [ -e "$stage" ] || [ -L "$stage" ]; then
        echo "ERROR: RocksDB restore staging directory exists (${stage}) — use Case C instead." >&2
        exit 1
    fi
done

rm -f -- "${BACKUP_DIR}/.af-archive-pending"
systemctl daemon-reload
if [ -f /etc/systemd/system/af-tuwunel.service ] && [ -x /opt/tuwunel/tuwunel ]; then
    systemctl reset-failed af-tuwunel.service || true
    systemctl start af-tuwunel
    TUWUNEL_PORT="$(python3 -I -c '
import re, sys
port = 8465
try:
    raw = open(sys.argv[1], "r", encoding="utf-8").read()
    try:
        import tomllib
        data = tomllib.loads(raw)
        g = data.get("global") if isinstance(data.get("global"), dict) else data
        listen = (g.get("http") or {}).get("listen") or {} if isinstance(g, dict) else {}
        pv = listen.get("port", g.get("port") if isinstance(g, dict) else None)
        if isinstance(pv, list) and pv and isinstance(pv[0], int) and not isinstance(pv[0], bool):
            port = pv[0]
        elif isinstance(pv, int) and not isinstance(pv, bool):
            port = pv
    except Exception:
        m = re.search(r"^\s*port\s*=\s*(?:\[\s*)?([0-9]{1,5})", raw, re.MULTILINE)
        if m:
            port = int(m.group(1), 10)
except Exception:
    pass
print(port)
' /etc/tuwunel/tuwunel.toml)"
    HEALTHY=0
    for _ in $(seq 1 30); do
        if curl -fsS "http://127.0.0.1:${TUWUNEL_PORT}/_matrix/client/versions"; then
            HEALTHY=1
            break
        fi
        sleep 2
    done
    if [ "${HEALTHY}" -ne 1 ]; then
        echo "ERROR: af-tuwunel did not become healthy on 127.0.0.1:${TUWUNEL_PORT} within 60 s." >&2
        exit 1
    fi
else
    echo "Pending marker cleared; /opt/tuwunel or af-tuwunel.service is absent — re-run the Tuwunel install when ready."
fi
EOF
```

#### Case B: `data-db/.af-snapshot-complete` is missing (with `app/` or `10-af-recovery-required.conf` present)

The update activated without a complete RocksDB snapshot (for example, killed mid-snapshot or run with `AF_TUWUNEL_SKIP_DB_BACKUP=1`). **Do NOT restore the old binary from `app/`**: the newer binary may already have migrated the live RocksDB schema, and running the older binary on a migrated database can corrupt it. Choose one of:

- **Roll forward (recommended)**: Clear the pending marker and recovery drop-in, reload systemd, and re-run the update to the target version:
  ```bash
  sudo rm -f -- "/opt/tuwunel.af-backup.XXXXXX/.af-archive-pending"
  sudo rm -f -- /etc/systemd/system/af-tuwunel.service.d/10-af-recovery-required.conf
  sudo rmdir -- /etc/systemd/system/af-tuwunel.service.d 2>/dev/null || true
  sudo systemctl daemon-reload
  ```
  Then re-run the Tuwunel update from the AetherFlow panel or CLI.
- **Full restore from off-host or runner backup**: With `af-tuwunel` stopped, quarantine live `/opt/tuwunel`, `/etc/tuwunel`, and `/var/lib/tuwunel` (preserving `/var/lib/tuwunel/media`), restore a matching binary, config, and RocksDB set together from your off-host backup or from the runner snapshot under `/var/backups/aetherflow-recovery/` (or `AETHERFLOW_RECOVERY_ROOT`), then remove the pending marker and `/etc/systemd/system/af-tuwunel.service.d/10-af-recovery-required.conf` and run `sudo systemctl daemon-reload && sudo systemctl start af-tuwunel`.

#### Case C: Complete RocksDB snapshot (`data-db/.af-snapshot-complete` exists, with or without `app/`)

Run this **single guarded recovery script** (replace `BACKUP_DIR=/opt/tuwunel.af-backup.XXXXXX` with the exact pending directory). It verifies that `af-tuwunel` is `inactive` after stopping, checks free disk space before copying `data-db`, never deletes live data—it moves existing live files and any leftover `.tuwunel.af-db-restore.*` staging directories into dated quarantine directories on the same filesystem so nothing can be lost if a step fails—restores `app/` (when present, or leaves `/opt/tuwunel` absent when recovering an interrupted install over retained data), `unit`, and `data-0/` only when each exists, touches `/var/lib/tuwunel` only when `data-db/.af-snapshot-complete` is present, removes the recovery drop-in, reloads systemd, and either restarts `af-tuwunel` (waiting up to 60 s on the configured port from `/etc/tuwunel/tuwunel.toml`) or instructs you to reinstall when `app/` was absent:

```bash
sudo BACKUP_DIR=/opt/tuwunel.af-backup.XXXXXX bash -euo pipefail <<'EOF'
STAMP="$(date +%Y%m%d-%H%M%S)"
DATA_DIR="/var/lib/tuwunel"
DATA_PARENT="$(dirname "${DATA_DIR}")"

if [ ! -d "${BACKUP_DIR}" ]; then
    echo "ERROR: Backup directory not found: ${BACKUP_DIR}" >&2
    exit 1
fi
if [ ! -f "${BACKUP_DIR}/data-db/.af-snapshot-complete" ]; then
    echo "ERROR: ${BACKUP_DIR}/data-db/.af-snapshot-complete is missing — do NOT restore old binary; use Case B (or Case A if no app/drop-in/staging exists) instead." >&2
    exit 1
fi

systemctl stop af-tuwunel || true
ACTIVE_STATE="$(systemctl is-active af-tuwunel 2>/dev/null || true)"
if [ "${ACTIVE_STATE}" != "inactive" ]; then
    echo "ERROR: af-tuwunel is not inactive after stop (state: ${ACTIVE_STATE:-unknown}); refusing to touch RocksDB files." >&2
    exit 1
fi

# Verify free space on DATA_DIR before quarantining or copying data-db.
SNAP_MB="$(LC_ALL=C du -sm -- "${BACKUP_DIR}/data-db" | awk 'NR==1 {print $1}')"
AVAIL_MB="$(LC_ALL=C df -Pm -- "${DATA_DIR}" | awk 'NR==2 {print $4}')"
REQ_MB=$(( SNAP_MB + 64 ))
if [ -z "${SNAP_MB}" ] || [ -z "${AVAIL_MB}" ] || [ "${AVAIL_MB}" -lt "${REQ_MB}" ]; then
    echo "ERROR: Insufficient free space on ${DATA_DIR} to restore ${BACKUP_DIR}/data-db (need ${REQ_MB} MiB, available ${AVAIL_MB:-0} MiB)." >&2
    exit 1
fi

# Restore /opt/tuwunel if backed up; otherwise quarantine any partial /opt/tuwunel and leave it absent.
HAS_APP=0
if [ -d "${BACKUP_DIR}/app" ]; then
    HAS_APP=1
    if [ -e /opt/tuwunel ] || [ -L /opt/tuwunel ]; then
        mv -T -- /opt/tuwunel "/opt/tuwunel.af-quarantine.${STAMP}"
    fi
    cp -a -- "${BACKUP_DIR}/app" /opt/tuwunel
elif [ -e /opt/tuwunel ] || [ -L /opt/tuwunel ]; then
    mv -T -- /opt/tuwunel "/opt/tuwunel.af-quarantine.${STAMP}"
fi

# Restore systemd unit if backed up.
if [ -f "${BACKUP_DIR}/unit" ]; then
    cp -a -- "${BACKUP_DIR}/unit" /etc/systemd/system/af-tuwunel.service
fi

# Restore /etc/tuwunel if backed up, quarantining the live config directory first.
if [ -d "${BACKUP_DIR}/data-0" ]; then
    if [ -e /etc/tuwunel ] || [ -L /etc/tuwunel ]; then
        mv -T -- /etc/tuwunel "/etc/tuwunel.af-quarantine.${STAMP}"
    fi
    cp -a -- "${BACKUP_DIR}/data-0" /etc/tuwunel
    chown -R root:tuwunel /etc/tuwunel
    chmod 0750 /etc/tuwunel
    [ ! -f /etc/tuwunel/tuwunel.toml ] || chmod 0640 /etc/tuwunel/tuwunel.toml
    [ ! -f /etc/tuwunel/.registration_token ] || chmod 0640 /etc/tuwunel/.registration_token
fi

# Restore RocksDB without touching /var/lib/tuwunel/media, guarded by .af-snapshot-complete.
if [ -f "${BACKUP_DIR}/data-db/.af-snapshot-complete" ]; then
    IS_SEPARATE_MOUNT=0
    if command -v mountpoint >/dev/null 2>&1 && mountpoint -q -- "${DATA_DIR}" 2>/dev/null; then
        IS_SEPARATE_MOUNT=1
    else
        DATA_MNT="$(LC_ALL=C stat -c '%m' "${DATA_DIR}" 2>/dev/null || true)"
        PARENT_MNT="$(LC_ALL=C stat -c '%m' "${DATA_PARENT}" 2>/dev/null || true)"
        if [ -n "${DATA_MNT}" ] && [ -n "${PARENT_MNT}" ] && [ "${DATA_MNT}" != "${PARENT_MNT}" ]; then
            IS_SEPARATE_MOUNT=1
        elif command -v findmnt >/dev/null 2>&1; then
            DATA_FM="$(LC_ALL=C findmnt -no TARGET -T "${DATA_DIR}" 2>/dev/null || true)"
            PARENT_FM="$(LC_ALL=C findmnt -no TARGET -T "${DATA_PARENT}" 2>/dev/null || true)"
            if [ -n "${DATA_FM}" ] && [ -n "${PARENT_FM}" ] && [ "${DATA_FM}" != "${PARENT_FM}" ]; then
                IS_SEPARATE_MOUNT=1
            fi
        fi
        if [ "${IS_SEPARATE_MOUNT}" -eq 0 ]; then
            DATA_DEV="$(LC_ALL=C stat -c '%d' "${DATA_DIR}" 2>/dev/null || true)"
            PARENT_DEV="$(LC_ALL=C stat -c '%d' "${DATA_PARENT}" 2>/dev/null || true)"
            if [ -n "${DATA_DEV}" ] && [ -n "${PARENT_DEV}" ] && [ "${DATA_DEV}" != "${PARENT_DEV}" ]; then
                IS_SEPARATE_MOUNT=1
            fi
        fi
    fi
    if [ "${IS_SEPARATE_MOUNT}" -eq 1 ]; then
        DB_QUARANTINE="${DATA_DIR}/.af-quarantine.${STAMP}"
    else
        DB_QUARANTINE="${DATA_PARENT}/tuwunel.af-quarantine.${STAMP}"
    fi
    mkdir -m 0700 -- "${DB_QUARANTINE}"
    for entry in "${DATA_DIR}"/* "${DATA_DIR}"/.[!.]* "${DATA_DIR}"/..?*; do
        [ -e "$entry" ] || [ -L "$entry" ] || continue
        base="${entry##*/}"
        case "$base" in
            media|.af-quarantine.*) continue ;;
        esac
        mv -T -- "$entry" "${DB_QUARANTINE}/${base}"
    done
    # Also move any leftover DB restore staging directories under /var/lib or /var/lib/tuwunel into the quarantine.
    for stage in "${DATA_PARENT}/.tuwunel.af-db-restore."* "${DATA_DIR}/.tuwunel.af-db-restore."*; do
        [ -e "$stage" ] || [ -L "$stage" ] || continue
        base="${stage##*/}"
        dst="${DB_QUARANTINE}/${base}"
        if [ -e "$dst" ] || [ -L "$dst" ]; then
            dst="${DB_QUARANTINE}/stage-${base}"
        fi
        mv -T -- "$stage" "$dst"
    done
    for entry in "${BACKUP_DIR}/data-db"/* "${BACKUP_DIR}/data-db"/.[!.]* "${BACKUP_DIR}/data-db"/..?*; do
        [ -e "$entry" ] || [ -L "$entry" ] || continue
        base="${entry##*/}"
        [ "$base" = ".af-snapshot-complete" ] && continue
        cp -a -- "$entry" "${DATA_DIR}/${base}"
        chown -R tuwunel:tuwunel "${DATA_DIR}/${base}"
    done
    chown tuwunel:tuwunel "${DATA_DIR}"
    chmod 0750 "${DATA_DIR}"
    echo "Live RocksDB entries and any DB restore staging dirs quarantined at ${DB_QUARANTINE}"
fi

# Clear pending state, remove the recovery-required drop-in, and reload systemd.
rm -f -- "${BACKUP_DIR}/.af-archive-pending"
rm -f -- /etc/systemd/system/af-tuwunel.service.d/10-af-recovery-required.conf
rmdir -- /etc/systemd/system/af-tuwunel.service.d 2>/dev/null || true
systemctl daemon-reload

if [ "${HAS_APP}" -eq 1 ]; then
    systemctl reset-failed af-tuwunel.service || true
    systemctl start af-tuwunel
    TUWUNEL_PORT="$(python3 -I -c '
import re, sys
port = 8465
try:
    raw = open(sys.argv[1], "r", encoding="utf-8").read()
    try:
        import tomllib
        data = tomllib.loads(raw)
        g = data.get("global") if isinstance(data.get("global"), dict) else data
        listen = (g.get("http") or {}).get("listen") or {} if isinstance(g, dict) else {}
        pv = listen.get("port", g.get("port") if isinstance(g, dict) else None)
        if isinstance(pv, list) and pv and isinstance(pv[0], int) and not isinstance(pv[0], bool):
            port = pv[0]
        elif isinstance(pv, int) and not isinstance(pv, bool):
            port = pv
    except Exception:
        m = re.search(r"^\s*port\s*=\s*(?:\[\s*)?([0-9]{1,5})", raw, re.MULTILINE)
        if m:
            port = int(m.group(1), 10)
except Exception:
    pass
print(port)
' /etc/tuwunel/tuwunel.toml)"
    HEALTHY=0
    for _ in $(seq 1 30); do
        if curl -fsS "http://127.0.0.1:${TUWUNEL_PORT}/_matrix/client/versions"; then
            HEALTHY=1
            break
        fi
        sleep 2
    done
    if [ "${HEALTHY}" -ne 1 ]; then
        echo "ERROR: af-tuwunel did not become healthy on 127.0.0.1:${TUWUNEL_PORT} within 60 s." >&2
        exit 1
    fi
else
    echo "RocksDB and configuration restored and /opt/tuwunel left absent; reinstall Tuwunel now to restore the binary and service."
fi
EOF
```

Once `af-tuwunel` is confirmed healthy (or after reinstalling), **delete any dated `*.af-quarantine.YYYYMMDD-HHMMSS` directories—especially any in-tree `/var/lib/tuwunel/.af-quarantine.*` directory—before the next update** to reclaim disk space (the installer excludes `/var/lib/tuwunel/.af-quarantine.*` from `du` sizing, DB snapshots, restore swaps, and ownership walks as a safety net, and never sweeps staging directories that lack its `.af-db-restore-stage` marker).
