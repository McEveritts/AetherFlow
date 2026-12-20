# ntfy (`af-ntfy`)

AetherFlow installs [ntfy](https://ntfy.sh/) natively from official Linux release tarballs (`binwiederhier/ntfy`, SHA-256 verified against the GitHub release asset `digest` or upstream `checksums.txt`) using SQLite and a dedicated unprivileged system account (`ntfy:ntfy`).

## Runtime Layout

- **Application tree:** `/opt/ntfy` (`root:root`, `0755`)
  - Binary: `/opt/ntfy/ntfy` (`0755`)
  - Version receipt: `/opt/ntfy/.af-version` (`0644`, committed only after readiness and admin account verification)
  - Optional CLI symlink: `/usr/local/bin/ntfy -> /opt/ntfy/ntfy` (created only if absent; existing unmanaged binaries/symlinks are never overwritten or removed)
- **Service unit:** `/etc/systemd/system/af-ntfy.service`
  - Binds `127.0.0.1:8400` by default (`listen-http`); honors `AF_APP_PORT` (`1024..65535`) and `AF_BIND_ADDRESS` (validated via Python `ipaddress` — IPv4, IPv6 with optional single `[...]` brackets normalized to `[addr]:port`, or valid DNS hostname; rejects `host:port`, unbalanced brackets, and IPv6 zone IDs).
  - **Gateway reachability:** Because AetherFlow's Apache gateway proxies to `127.0.0.1:<port>`, binds the gateway cannot reach (`::1`-only, specific LAN IPs, non-`localhost` hostnames) are refused before mutation unless `AF_ALLOW_NON_GATEWAY_BIND=1` is set explicitly (logging a warning). After readiness succeeds, AetherFlow writes a root-owned `0600` override receipt at `/etc/ntfy/.af-allow-non-gateway-bind` recording the normalized accepted bind host so subsequent updates and retained-uninstall reinstalls succeed while the bind host is unchanged (verifying `/etc/ntfy` and the receipt are root-owned and not group/world-writable). Changing to a different non-gateway bind requires re-confirming with `AF_ALLOW_NON_GATEWAY_BIND=1`; returning to a gateway-reachable bind clears the stale receipt. Dual-stack `[::]` listeners probe both `[::1]:<port>/v1/health` and `127.0.0.1:<port>/v1/health` to confirm IPv4 loopback reachability.
  - Hardened with `User=ntfy`, `Group=ntfy`, `UMask=0077`, `NoNewPrivileges=yes`, `ProtectSystem=strict`, `ProtectHome=true`, `PrivateTmp=yes`, `PrivateDevices=yes`, `ReadOnlyPaths=/etc/ntfy /opt/ntfy`, and `ReadWritePaths=/var/lib/ntfy ...`.
  - Readiness probe hits `/v1/health` (normalizing wildcard listeners `0.0.0.0` -> `127.0.0.1` and `::`/`[::]` -> `[::1]` plus `127.0.0.1`). Set `AF_READINESS_ATTEMPTS` (`1..3600`) to customize probe retries.
- **Configuration:** `/etc/ntfy/server.yml` (`root:ntfy`, `0640`; `/etc/ntfy` `0750`)
  - Default settings: `behind-proxy: true`, `auth-default-access: "deny-all"`, `enable-signup: false`, `enable-login: true`, `cache-file: "/var/lib/ntfy/cache.db"`, `auth-file: "/var/lib/ntfy/user.db"`.
- **Canonical data root:** `/var/lib/ntfy` (`ntfy:ntfy`, `0750`)
  - SQLite databases: `/var/lib/ntfy/cache.db`, `/var/lib/ntfy/user.db` (`0600`, `ntfy:ntfy`, along with any `-wal`, `-shm`, and `-journal` sidecars)
  - Attachments directory: `/var/lib/ntfy/attachments` (`0750`, `ntfy:ntfy`)

## Managed Configuration Marker (`# af-managed-base-url:`)

AetherFlow preserves operator edits to `/etc/ntfy/server.yml` across updates and reinstalls:

- Top-level `listen-http` is reconciled to the effective bind address and `AF_APP_PORT`. If `AF_BIND_ADDRESS` is unset on update, an existing `listen-http` host is retained **only** when `/etc/ntfy/server.yml` carries the AetherFlow managed header (unmanaged adopted configs default to `127.0.0.1` with a warning unless `AF_BIND_ADDRESS` is set explicitly). Reconciling a multi-address comma-separated `listen-http` logs a warning when collapsing it to a single address.
- On a **fresh install with a resolved base domain**, AetherFlow writes:
  - `# af-managed-base-url: https://ntfy.<domain>`
  - `base-url: "https://ntfy.<domain>"`
  - `attachment-cache-dir: "/var/lib/ntfy/attachments"`
- On a **fresh install without a resolved base domain**, AetherFlow omits active `base-url` and `attachment-cache-dir` (upstream ntfy requires `base-url` whenever `attachment-cache-dir` is enabled) and writes `# af-managed-base-url: pending`.
- On **updates and reinstalls**, AetherFlow reconciles `base-url` and `attachment-cache-dir` together **only** when:
  1. Both keys are absent **and** the `# af-managed-base-url: pending` marker is still present, **or**
  2. Both keys are present, `base-url` still matches the recorded `# af-managed-base-url:` URL, and `attachment-cache-dir` still points to `/var/lib/ntfy/attachments`.
- If you customize `base-url` or `attachment-cache-dir`, remove both keys on purpose, or delete the `# af-managed-base-url:` marker line, AetherFlow leaves those settings untouched on subsequent updates.
- **Strict accepted YAML subset (fail-closed):** Both the installer inspection and the uninstaller's external-path planner enforce the same strict YAML subset on `/etc/ntfy/server.yml` and fail closed on anything outside it (the installer refuses before mutation; the uninstaller aborts its external purge plan with a warning and retains external data):
  - **Document structure:** No UTF-8 BOM, no `%` directives, no `...` document end markers, no second document, and `---` is permitted only as the very first significant line (with no trailing content other than a comment). The first significant line must not be indented.
  - **Keys:** Every column-0 non-blank, non-comment line must be either a plain unquoted key matching `^[A-Za-z][A-Za-z0-9_-]*:( |$)` (no space before `:`, no duplicates) or a `- ` item belonging to the immediately preceding list key (zero-indent sequence). Tagged (`!!str k:`), anchored (`&a k:`), alias (`*k:`), merge (`<<`, `!!merge <<`), quoted, explicit (`? `), and flow-map (`{...}`) keys are refused. Single-letter ntfy YAML aliases (`l`, `L`, `U`, `H`, `C`, `B`, `p`) and underscore or non-lowercase spellings of inspected keys (e.g., `enable_signup`, `auth_default_access`, `listen_http`) are refused.
  - **Indentation:** Indented non-comment lines are permitted **only** as `- item` entries under a list key (`auth-users`, `auth-tokens`, `auth-access`, `disallowed-topics`, `ban-weights`, `log-level-overrides`, `database-replica-urls`) or as continuation lines of a list key's `[...]` flow sequence. Nested maps, multi-line scalars, and block scalars (`|` / `>`) are refused on all keys.
  - **Values (all keys):** Values starting with `!`, `&`, `*`, `|`, `>`, `?`, `%`, or `{` are refused (`[` is allowed only for list keys as a single-line or multi-line flow sequence closed before the next column-0 key, with no nested collections). Quoted values must close on the same line, and any backslash (`\`) inside a double-quoted value is refused. On plain scalars, `#` starts a comment only when preceded by whitespace.
  - **`auth-access` entries:** After unquoting, every entry must match `^(?P<user>[A-Za-z0-9._@+-]+|\*|everyone):(?P<topic>[^:\s]+):(?P<perm>rw|read-write|ro|read-only|read|wo|write-only|write|deny|deny-all|none)$` (case-insensitive on permission and `everyone`). Any non-matching entry is treated as an `<unknown-access-entry>` blocker.

## Adopting an Unmanaged `/etc/ntfy/server.yml` (`AF_NTFY_ADOPT_CONFIG`)

If `/etc/ntfy/server.yml` already exists without `# AetherFlow managed ntfy server configuration` (for example from an upstream `.deb` installation):

1. **Upstream service guard:** If `ntfy.service` is active or enabled, installation refuses before any mutation. Stop and disable `ntfy.service` first.
2. **Default refusal:** Without an existing AetherFlow install lock or regular (non-symlink) retained receipt (`/install/.ntfy.retained`), the installer refuses to adopt an unmanaged config.
3. **Standard opt-in (`AF_NTFY_ADOPT_CONFIG=1`):** Permits adoption only when the unmanaged config satisfies all safety checks:
   - `auth-file` is explicitly configured (and `database-url` is unset, empty, `null`, or `~`).
   - `auth-default-access` is explicitly set to `"deny-all"` (or upstream alias `"deny"` / `"none"`).
   - `enable-signup` is unset or disabled using a YAML false boolean (`false`, `no`, `off`, `n`).
   - No additional listeners are configured (`listen-https`, `listen-unix`, `smtp-server-listen`, `metrics-listen-http`, `profile-listen-http`, `experimental-listen-admin-unix` other than `"-"`, or `experimental-cluster-listen`).
   - No declarative `auth-users` or `auth-tokens` are configured, and `auth-access` does not grant anonymous (`*` / `everyone`) access.
4. **Explicit override (`AF_NTFY_ADOPT_CONFIG=force`) & remembered receipt (`/etc/ntfy/.af-adopted-force`):** Allows adopting an unmanaged config that intentionally configures extra listeners (`listen-https`, `metrics-listen-http`, etc.) or declarative `auth-users` / `auth-tokens` / `auth-access`, while still enforcing `auth-file`, `auth-default-access`, `enable-signup`, SQLite-only `database-url`, strict YAML structure, and path safety checks. A warning is logged listing the overridden items. After readiness succeeds, AetherFlow writes a root-owned `0600` receipt at `/etc/ntfy/.af-adopted-force` recording the SHA-256 digest of each normalized blocker value (`<category>:sha256:<hex>`) so subsequent updates and retained-uninstall reinstalls succeed without re-setting `AF_NTFY_ADOPT_CONFIG=force` (including when `AF_NTFY_ADOPT_CONFIG=1` is set on an already-adopted install). Receipt verification requires both `/etc/ntfy` and `/etc/ntfy/.af-adopted-force` to be root-owned and not group/world-writable (`(mode & 0o022) == 0`). If any blocker value is added or changed, the run refuses before mutation until re-confirmed with `AF_NTFY_ADOPT_CONFIG=force`. After each successful run, `/etc/ntfy/.af-adopted-force` is rewritten with the current active blocker set (pruning removed blockers), and removing all blockers or switching to a managed config removes `/etc/ntfy/.af-adopted-force`.

## External Path Rules & Ownership

AetherFlow supports operator-configured paths for `cache-file`, `auth-file`, `attachment-cache-dir`, `web-push-file`, `ban-file`, and `log-file` subject to strict pre-mutation checks:

- **Path syntax:** Must be absolute, contain no duplicate slashes (`//`), no `.` or `..` segments, no trailing slash on file paths, and no whitespace, control characters, `%`, `"`, `'`, `\`, or `#`.
- **Refused prefixes & system roots:** Paths under `/opt`, `/etc`, `/usr`, `/root`, `/home` (inaccessible due to `ProtectHome=true`), `/bin`, `/sbin`, `/lib`, `/lib64`, `/boot`, `/proc`, `/sys`, `/dev`, `/tmp`, or `/var/tmp`, or files/directories directly at or under exact roots `/`, `/var`, `/var/lib`, `/var/log`, `/var/cache`, `/var/www`, `/srv`, `/mnt`, or `/data` are refused before mutation.
- **Logs and ban files:** Do not place `log-file` or `ban-file` directly under `/var/log`; place them under `/var/log/ntfy/<file>` inside a directory owned by `ntfy`.
- **Custom subdirectories under `/var/lib/ntfy/<subdir>`:** Missing directory levels under `/var/lib/ntfy/` are created individually with mode `0750` owned by `ntfy:ntfy` (avoiding `0700` root intermediates under `umask 077`) and removed deepest-first if a run rolls back.
- **Paths outside `/var/lib/ntfy`:** The parent directory (and `attachment-cache-dir` itself) must **already exist** as a real non-symlink directory owned by `ntfy`, and any pre-existing database/log/ban file outside `/var/lib/ntfy` must already be a single-link regular file owned by `ntfy`. AetherFlow never re-owns external paths and automatically adds valid external directories to systemd `ReadWritePaths=`.
- **S3 attachments:** `attachment-cache-dir` values beginning with `s3://` are skipped from local directory checks and `ReadWritePaths=`.
- **PostgreSQL (`database-url`):** Automated install/update refuses before mutation if `database-url` is configured (unquoted `null` or `~` is treated as unset), because AetherFlow only snapshots and rolls back SQLite stores.

## Admin Account & 72-Byte Password Limit

- **Bcrypt 72-byte UTF-8 limit:** Upstream ntfy hashes passwords with Go's `bcrypt`, which rejects passwords exceeding **72 UTF-8 bytes** (multi-byte characters count by encoded byte length, not character count). The installer validates this before any host mutation.
- **Credential handling:** Admin seeding and rotation invoke `/opt/ntfy/ntfy user` via `runuser -u ntfy` with an allowlisted environment (`PATH`, `LANG`, `LC_*`, `TZ`, `TERM`, `HOME=/var/lib/ntfy`) and pass the password exclusively through `NTFY_PASSWORD` (never in argv or logs, and never exported for `change-role` or `list`).
- **Existing empty auth DB:** If `auth-file` already exists and is non-empty (for example an adopted `.deb` SQLite database initialized by `ntfy serve`) with no admin users, the keep-secrets path checks `ntfy user list`, seeds the configured admin with `ntfy user add --role=admin --ignore-exists` (never rotating existing passwords), and verifies the admin exists before writing the install lock. If the configured admin username already exists as a non-admin user while no admin exists, the installer fails with a clear error rather than silently promoting or overwriting the user's password.
- **Rotation policy:** `AF_KEEP_EXISTING_SECRETS=1` (or `true`/`yes`/`on`) always preserves existing passwords. Password rotation runs only when `AF_KEEP_EXISTING_SECRETS=0` and either `AF_CONFIG_PASS`/`AF_PASS` is non-empty or `AF_FORCE_PASSWORD_ROTATION=1`.

## Snapshots, Rollback, Uninstall & Recovery

- **SQLite rollback journals:** Upstream ntfy SQLite stores use `journal_mode=DELETE` by default (`-journal` files). Every update/reinstall validates, tightens to `0600`, snapshots, and restores (or removes stale hot journals on rollback) `<db>`, `<db>-wal`, `<db>-shm`, and `<db>-journal` for `cache-file`, `auth-file`, and `web-push-file` (for both `.db` and non-`.db` filenames).
- **Backup retention & interrupted updates:** Private rollback snapshots are created under `/opt/ntfy.af-backup.*` (mode `0700`); the newest two completed backups are retained after successful updates. If an update is interrupted mid-flight and leaves `.af-archive-pending` inside a backup directory, subsequent runs refuse to overwrite it until the operator inspects and recovers or clears the pending backup.
- **Manual recovery from a backup directory `/opt/ntfy.af-backup.<id>`:**
  1. Stop the service: `systemctl stop af-ntfy.service`
  2. Restore `/opt/ntfy` from `app/`, `/etc/ntfy/server.yml` from `server.yml`, `/etc/systemd/system/af-ntfy.service` from `unit`, and database files + sidecars (`data-*`, `cache-journal`, `auth-journal`, `webpush-*`, non-`.db` `*-wal`/`*-shm`), removing any stale hot `-journal`/`-wal`/`-shm` not present in the backup.
  3. Verify ownership (`ntfy:ntfy`, `0600` on DBs; `root:ntfy`, `0640` on `server.yml`), reload systemd (`systemctl daemon-reload`), start `af-ntfy.service`, and verify `curl -fsS http://127.0.0.1:8400/v1/health`.
- **Retained uninstall (`DELETE_DATA=false`, default):** Stops/removes `af-ntfy.service`, `/opt/ntfy`, and the managed `/usr/local/bin/ntfy` symlink, keeping `/var/lib/ntfy`, `/etc/ntfy` (including any `/etc/ntfy/.af-adopted-force` and `/etc/ntfy/.af-allow-non-gateway-bind` receipts), and the `ntfy` user (and writing `/install/.ntfy.retained`).
- **Full purge (`DELETE_DATA=true`):** Before deleting `/etc/ntfy`, the uninstaller parses `/etc/ntfy/server.yml` with the same strict YAML/path validator (aborting the external purge plan and retaining external data on any non-conforming YAML) and removes external `auth-file`, `web-push-file`, `cache-file` (`+ -wal/-shm/-journal`), and local `attachment-cache-dir` **only** when valid, outside refused prefixes/roots, non-symlink, not a mountpoint and not crossing filesystem boundaries (`st_dev`), fully traversable, and owned by `ntfy` (with no foreign-owned entries inside `attachment-cache-dir`). External cleanup errors or mountpoints (including mountpoints inside `/var/lib/ntfy` or `/etc/ntfy`) are logged as warnings and never abort the uninstall; any retained external path (including external `log-file`/`ban-file` outside directories being purged) is logged before `/var/lib/ntfy`, `/etc/ntfy`, backups, the `ntfy` user, and the install lock are removed.
