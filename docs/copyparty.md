# copyparty (`copyparty`)

Native bare-metal AetherMarketplace package for [copyparty](https://github.com/9001/copyparty), installed into a Python virtualenv from a SHA-256-verified PyPI wheel (`py3-none-any`) and managed by `af-copyparty.service`.

## Runtime & Data Layout

- **Service unit**: `/etc/systemd/system/af-copyparty.service` (runs as system user `copyparty:copyparty`, hardened with `ProtectSystem=strict`, `ProtectHome=true`, `NoNewPrivileges=yes`, `PrivateTmp=yes`, and `ReadWritePaths=/var/lib/copyparty`). Note: the AetherFlow runner also applies its `python` sandbox drop-in, which sets `ProtectHome=read-only` and adds optional write access to `/mnt`, `/media`, `/srv`, `/downloads` and `/tmp` so volumes can point at media storage.
- **Application tree**: `/opt/copyparty` (`venv/` virtualenv with system `python3-jinja2` and `python3-pil`, plus version receipt `/opt/copyparty/.af-version`)
- **Configuration**: `/etc/copyparty/copyparty.conf` (`0640 root:copyparty` inside `0750 root:copyparty` `/etc/copyparty`)
- **Persistent data root**: `/var/lib/copyparty` (`0750 copyparty:copyparty`)
  - `/var/lib/copyparty/files/` — default root volume (`/`) for user-uploaded files
  - `/var/lib/copyparty/hist/` — up2k SQLite indexes (`up2k.db*`, `up2k.snap`) and generated caches (`th/` thumbnails, `ac/` audio transcodes)
  - `/var/lib/copyparty/.config/copyparty/` (`0700 copyparty:copyparty`, pointed to via `XDG_CONFIG_HOME=/var/lib/copyparty/.config`) — persistent runtime state including `sessions.db`, installer-managed `ah-salt.txt` (`0600`), and daemon-generated runtime files (`iphash`, `dk-salt.txt`, `fk-salt.txt`, `wopi-salt.txt`)
- **Listener**: `127.0.0.1:8454` by default (loopback-only behind the AetherFlow Apache2 subdomain gateway with `rproxy: -1` and copyparty's default loopback `xff-src`). Override at install or update time with explicit `AF_APP_PORT` and/or `AF_BIND_ADDRESS` (validated IPv4/IPv6). Note that the AetherFlow runner always exports `AF_APP_PORT` (resolved from the requested port, saved ingress config, package receipt, or default `8454`), so runner-managed updates apply that resolved port to `p:`; direct CLI updates invoked without `AF_APP_PORT`/`AETHERFLOW_APP_PORT` or `AF_BIND_ADDRESS` preserve the existing `p:` and `i:` values in `copyparty.conf`.

## Admin Credentials & Password Hashing

- **Credential resolution**:
  - Username: `AF_CONFIG_USER` → `MASTER_USER` → `admin`. Must match `^[A-Za-z0-9_.-]{1,64}$` (special copyparty permission tokens such as `*`, `@group`, `,`, `:`, `#`, and whitespace are rejected).
  - Password: `AF_CONFIG_PASS` → `AF_PASS` → `MASTER_PASS` → a randomly generated 48-hex-character secret (`openssl rand -hex 24`) if none is provided. Newlines, leading/trailing whitespace, and combined `username:password` lengths over 255 characters are rejected.
- **Hashed storage (`ah-alg`)**:
  - Fresh installs enable `usernames` and default to stdlib `ah-alg: scrypt` (falling back to `ah-alg: sha2` only if `hashlib.scrypt` is unavailable) so accounts do not depend on an optional third-party package. Existing configurations preserve their configured `ah-alg` (if an existing config uses `argon2`, the installer explicitly installs `python3-argon2`).
  - Passwords are hashed unprivileged as the `copyparty` service user (`runuser -u copyparty -- env -i ... copyparty --ah-gen -`) inside a private temporary directory with `username:password` supplied on standard input (never command-line arguments) and the salt from `/var/lib/copyparty/.config/copyparty/ah-salt.txt` (`0600`, opened/created with `O_NOFOLLOW`), so plaintext master passwords are never written to `/etc/copyparty/copyparty.conf`.
  - Updates, reinstalls, and installs over a retained `/etc/copyparty/copyparty.conf` preserve existing accounts, hashes, salts, and custom volumes by default (including when `AF_PASS` is present in the environment). An existing admin password is only rotated when `AF_KEEP_EXISTING_SECRETS` is not truthy and either `AF_FORCE_PASSWORD_ROTATION=1` or `AF_CONFIG_PASS` is explicitly supplied.

## Anonymous Access & Privacy Policy

- **No anonymous access by default**: The default configuration enables `usernames` and grants `rwmda` on `/` solely to the seeded admin account. No anonymous read (`r: *`) or write (`w: *`) permissions are configured.
- **Hostname privacy**: `name: copyparty` and `no-robots` are set in `[global]` so the host's machine name is not leaked to unauthenticated visitors or search crawlers.
- **Opt-in public shares**: Operators who want public read/drop volumes can add dedicated volume sections in `/etc/copyparty/copyparty.conf` and reload with `systemctl reload af-copyparty.service` (`SIGUSR1`).

## Indexing, Thumbnails & Audio Tags (`e2ts`)

- **Enabled by default**: `e2dsa` (file indexing, deduplication, and search) and Pillow (`python3-pil`) image thumbnails.
- **Disabled by default (`e2ts`)**: Media tag scanning (`e2ts`) is omitted from the default configuration because neither `mutagen` nor `ffprobe` is installed by default, avoiding startup backend warnings. Operators who want audio/video metadata tag indexing can install `python3-mutagen` or `ffmpeg` and add `e2ts` under `[global]` in `/etc/copyparty/copyparty.conf`.

## Upload Size Behaviour

- copyparty's web UI and `u2c` client use the **up2k** chunked, resumable upload protocol, splitting large files into small independent HTTP requests with SHA-512 chunk verification.
- Multi-gigabyte uploads therefore work reliably behind the AetherFlow Apache2 reverse proxy without requiring huge single-request memory buffers, and interrupted transfers resume from the last committed chunk.
- The AetherFlow Apache2 subdomain gateway explicitly sets `LimitRequestBody 0` for `copyparty`, lifting Apache's 1 GiB default request body limit for WebDAV and single-request `PUT`/`POST` uploads (they remain subject to proxy request timeout limits).

## Credential Rotation

- **Note on AetherFlow panel actions**: The AetherFlow runner forces `AF_KEEP_EXISTING_SECRETS=1` and strips `AF_CONFIG_PASS` (and `AF_PASS`) during `update` and `reinstall`, so panel-triggered updates and reinstalls never rotate existing passwords.
- **Via direct CLI invocation on the host (as root)**:
  - Run the installer directly with `AF_PACKAGE_ACTION=update AF_KEEP_EXISTING_SECRETS=0 AF_CONFIG_PASS='<new-password>'` (or `AF_FORCE_PASSWORD_ROTATION=1` together with `AF_PASS`/`MASTER_PASS`; for a legacy config without `ah-alg` an explicit `AF_CONFIG_PASS` is required, because the master password is never written there in plaintext). The installer hashes the new password using the existing `ah-alg` and salt in `/var/lib/copyparty/.config/copyparty/ah-salt.txt` without disturbing other accounts in `[accounts]`.
  - Setting `AF_KEEP_EXISTING_SECRETS=1` (truthy) always prevents credential changes.
- **Manually on the host**:
  - Check the configured `ah-alg` in `/etc/copyparty/copyparty.conf` (default `scrypt` on fresh installs, or e.g. `argon2`/`sha2` if customized) and pass that exact algorithm to `--ah-alg` while preserving the service salt directory (pass `username:password` on stdin because `usernames` is enabled):
    ```bash
    runuser -u copyparty -- env -i PATH=/usr/bin:/bin LC_ALL=C \
      HOME=/var/lib/copyparty XDG_CONFIG_HOME=/var/lib/copyparty/.config \
      /opt/copyparty/venv/bin/copyparty -c /etc/copyparty/copyparty.conf --ah-alg <ah-alg> --ah-gen -
    ```
  - Replace the account's `+...` hash in `/etc/copyparty/copyparty.conf` and reload `af-copyparty.service`.

## Updates, Backups & Removal

- **Salt file**: password hashes in `/etc/copyparty/copyparty.conf` only verify against the salt in `/var/lib/copyparty/.config/copyparty/ah-salt.txt`. If `/var/lib/copyparty` is wiped while the config is kept, copyparty generates a new salt and every hashed account stops working (anonymous pages still load). Restore the salt file, or re-run the installer with an explicit `AF_CONFIG_PASS` and `AF_KEEP_EXISTING_SECRETS=0` to re-hash the admin account.
- **Update rollback scope**: Before activating a new wheel, the installer checks downgrade rules and PyPI availability before stopping the service, validates all managed paths without following symlinks, checks available recovery disk space, and snapshots only `/opt/copyparty`, `/etc/copyparty/copyparty.conf`, `af-copyparty.service`, `/var/lib/copyparty/.config/`, and `up2k.db*` / `up2k.snap` under `/var/lib/copyparty/hist/`. Bulk user files (`files/`) and regenerable caches (`hist/**/th/`, `hist/**/ac/`) are never copied into recovery backups.
- **Offline fallback**: If PyPI is unreachable on a fresh install, the installer warns and falls back to the pinned SHA-256-verified wheel (`1.20.29`). On `update`, unreachable PyPI fails closed unless `AF_ALLOW_RELEASE_FALLBACK=1` is explicitly set.
- **Removal**: Default uninstall (`DELETE_DATA=false`) stops and removes `af-copyparty.service` and `/opt/copyparty` while retaining `/etc/copyparty`, `/var/lib/copyparty`, and the `copyparty` user. Pass `DELETE_DATA=true` to purge all data, configuration, backups, and the system account.
