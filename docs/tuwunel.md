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
2. **AetherFlow base domain**: When `get_base_domain` returns a configured base domain (e.g. `example.com`), `server_name` defaults to `tuwunel.<base_domain>`.
3. **Fixed safe local default**: When neither `AF_TUWUNEL_SERVER_NAME` nor a base domain is configured (confirmed either because no AetherFlow database exists or because `settings.base_domain` is empty), `server_name` defaults to `tuwunel.aether.local` with a visible warning. Enabling federation later requires wiping `/var/lib/tuwunel` and reinstalling with a routable public `server_name`. If an AetherFlow database exists but cannot be read during a fresh install (for example, `database is locked`, permissions error, or corrupt/unsafe file), the installer **fails closed** with a retry message rather than silently falling back to `tuwunel.aether.local` (unless `AF_TUWUNEL_SERVER_NAME` is explicitly supplied).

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
  1. **Runner snapshot (`aetherflow-runner`)**: Before invoking the installer, `af-runner` snapshots `/opt/tuwunel`, `/etc/tuwunel`, and `/var/lib/tuwunel` **excluding** `/var/lib/tuwunel/media`, enforced against `AETHERFLOW_MAX_SNAPSHOT_BYTES` (default `2 GiB` / `2147483648` bytes, configured in `aetherflow-runner.service`'s environment). If the RocksDB database alone (without `media/`) exceeds `AETHERFLOW_MAX_SNAPSHOT_BYTES`, the runner aborts before running the installer until you raise `AETHERFLOW_MAX_SNAPSHOT_BYTES` in a systemd drop-in for `aetherflow-runner.service` (or update manually after taking an offline backup).
  2. **Installer DB copy (`AF_TUWUNEL_MAX_DB_BACKUP_MB`)**: Separately, before staging an update over an existing `/var/lib/tuwunel`, `installpackage-tuwunel` sizes `/var/lib/tuwunel` **excluding `/var/lib/tuwunel/media`** against `AF_TUWUNEL_MAX_DB_BACKUP_MB` (default `2048` MiB) and verifies disk headroom for the copied database (`2 * DB_SIZE + 256 MiB` when `/opt` and `/var/lib` share a filesystem so both the pre-update copy and rollback restore staging fit, or `DB_SIZE + 256 MiB` on each filesystem when separate), then copies the RocksDB database files (excluding `media/`) while `af-tuwunel` is stopped so a readiness failure automatically restores the previous binary, configuration, and RocksDB database without touching `media/`. Media uploads under `/var/lib/tuwunel/media` are content-addressed and never rewritten by RocksDB schema migrations, so they are **not** included in the installer's rollback copy (include `/var/lib/tuwunel/media` in your own off-host backups). If the RocksDB database (excluding `media/`) exceeds `AF_TUWUNEL_MAX_DB_BACKUP_MB` or free disk space is insufficient, the installer **fails closed** rather than silently skipping the DB snapshot; take an offline backup first and re-run with `AF_TUWUNEL_SKIP_DB_BACKUP=1` (or raise `AF_TUWUNEL_MAX_DB_BACKUP_MB` in the runner daemon env / manual run if disk space permits). Note that during a panel update both the runner snapshot and the installer's DB copy coexist temporarily, so budget disk headroom accordingly. Temporary `data-*` snapshot copies are pruned from `/opt/tuwunel.af-backup.*` once readiness, version commit, and lock creation succeed, after a successful rollback restore, and at the start of subsequent runs for any older non-pending `af-tuwunel`-owned backup directories so stale multi-GB RocksDB copies (and token copies) are not retained. Both normal post-stage restarts and rollback restarts run `systemctl reset-failed af-tuwunel.service` first so `StartLimitIntervalSec`/`StartLimitBurst` counters from a crash loop cannot block service startup or rollback recovery.
- **Uninstall**: `removepackage-tuwunel` stops/removes `af-tuwunel.service` and `/opt/tuwunel` while preserving `/var/lib/tuwunel`, `/etc/tuwunel`, and the `tuwunel` system user. Pass `DELETE_DATA=true` to purge database, config, backups, and user.
