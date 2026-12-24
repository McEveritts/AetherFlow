# Node-RED (AetherFlow Managed)

## Overview

AetherFlow installs [Node-RED](https://nodered.org/) natively as a systemd service (`af-nodered.service`) running under the dedicated system user `nodered`.

- **Private Node.js Runtime**: `/opt/nodered-runtime` (Node.js 24 LTS, downloaded from `https://nodejs.org/dist/latest-v24.x/` and verified against `SHASUMS256.txt`; no global `node` or `npm` is added to the host `PATH`). Node-RED 5.x declares `engines.node >= 22.9` and supports Node 24 LTS (EOL 2028-04-30).
  - **Native Palette Manager Addons across Node.js Major Upgrades (ABI Changes)**: The installer records the committed private Node.js major in the root-only receipt `/etc/nodered/node-runtime-receipt.txt` (`0600 root:root`, retained across default uninstalls and left untouched if a run is interrupted before commit). The installer **never** runs `npm rebuild` or third-party palette install scripts. Before an update or reinstall where the private Node.js major changes (or the previous committed major is unknown while `/var/lib/nodered/node_modules` exists), the installer performs a bounded, no-follow scan of `/var/lib/nodered/node_modules` for host-architecture Linux ELF `.node` binaries that are **not** N-API (`napi_register_module_v*` / `napi_module_register` are ABI-stable and ignored, including `@serialport/bindings-cpp`; ABI-specific `node_register_module_v<N>` / `node_module_register` or non-N-API ELF addons are flagged). The update proceeds normally and emits sanitized warnings before and after commit (and records affected package names in `/etc/nodered/node-runtime-receipt.txt`).
  - **Manual Sandboxed Rebuild Procedure**: If non-N-API native addons need rebuilding after a Node.js major change, run `npm rebuild` manually inside a transient systemd unit matching `af-nodered.service`'s sandbox (replace `[<package-name>...]` with the listed package names, or omit to rebuild all packages under `/var/lib/nodered`):
    ```bash
    systemd-run --wait --pipe --collect \
      -p User=nodered -p Group=nodered \
      -p WorkingDirectory=/var/lib/nodered \
      -p KillMode=control-group \
      -p ProtectSystem=strict -p ReadWritePaths=/var/lib/nodered \
      -p ProtectHome=yes -p PrivateTmp=yes -p PrivateDevices=yes \
      -p ProtectProc=invisible -p NoNewPrivileges=yes \
      -p RestrictSUIDSGID=yes -p RestrictNamespaces=yes \
      -p CapabilityBoundingSet= \
      -E HOME=/var/lib/nodered \
      -E NODE_ENV=production \
      -E NPM_CONFIG_CACHE=/var/lib/nodered/.npm \
      -E npm_config_nodedir=/opt/nodered-runtime \
      -E PATH=/opt/nodered-runtime/bin:/usr/bin:/bin \
      /opt/nodered-runtime/bin/npm --prefix /var/lib/nodered rebuild [<package-name>...]
    systemctl restart af-nodered.service
    ```
    **Security note**: `npm rebuild` executes third-party package lifecycle scripts (`preinstall`/`install`/`postinstall`) and many native addon packages (`prebuild-install`, `node-pre-gyp`) download unverified prebuilt binaries from third-party hosts (such as GitHub or S3) without independent AetherFlow integrity checks. Review the affected palette packages before running a rebuild.
- **Application Tree**: `/opt/nodered` (installed at an exact version resolved from npm registry `dist-tags.latest` — or pinned via `AF_TARGET_VERSION` — using two distinct empty user/global npmrc files, `https://registry.npmjs.org/`, `strict-ssl=true`, `npm_config_update_notifier=false`, and `--ignore-scripts`; every resolved entry in `package-lock.json` is verified against `https://registry.npmjs.org/*.tgz` and a `sha512-` integrity digest, failing closed on `git`/`file`/`link`/`http` sources or non-`sha512` hashes, and `.af-version` records the installed version using npm SemVer 2.0.0 ordering).
- **User Directory (`userDir`)**: `/var/lib/nodered` (flows, encrypted flow credentials `flows_cred.json` or `<flowFile>_cred<ext>` including subdirectories and extension-less `flowFile` names, context data, and Palette Manager modules).
- **Configuration**: `/etc/nodered/`
- **Default Port & Bind**: `127.0.0.1:8525` (loopback only; proxied by the AetherFlow Apache subdomain gateway; no non-HTTP firewall ports are opened).
- **Package Concurrency Lock**: Both the installer and remover serialize operations using a non-blocking lock in a private root-only subdirectory (`/run/aetherflow/pkg-locks/nodered.lock`, directory mode `0700 root:root`), never modifying `/run/aetherflow`'s existing `0750 root:aetherflow` permissions or ownership (which hold `runner.sock`). All extra file descriptors above 2 are closed before running `apt-get`, remote `curl` version checks, `install_private_node_runtime`, `npm`, `bcryptjs` hashing, and unprivileged `settings.js` evaluation, and the package lock FD is explicitly closed before `systemctl`, `write_lock`, and `remove_lock` so detached helpers (such as `af-certbot-sync`) cannot inherit it.

## Configuration & Preserving Operator Edits

Configuration is split into two files under `/etc/nodered/` (`0750 root:nodered`):

1. **`/etc/nodered/aetherflow-settings.json` (`0640 root:nodered`)** — AetherFlow-owned settings:
   - `uiHost` (default `127.0.0.1`, override via `AF_BIND_ADDRESS`; retained across subsequent updates unless `AF_BIND_ADDRESS` is explicitly provided)
   - `uiPort` (allocated `AF_APP_PORT`, default `8525`; kept when `AF_APP_PORT` is supplied by `af-runner` or retained on direct updates when `AF_APP_PORT` is unset)
   - `credentialSecret` (generated once with a CSPRNG on first install and **never regenerated** on update or reinstall, so encrypted flow credentials remain decryptable)
   - `adminAuth` (bcrypt-hashed credentials)
2. **`/etc/nodered/settings.js` (`0640 root:nodered`)** — Operator-editable Node-RED settings file that loads `aetherflow-settings.json` from the same directory. Created only on first install and **never overwritten** on updates or reinstalls.
   - Readiness verification evaluates the effective listener (`uiHost`/`uiPort`), `httpAdminRoot` (mirroring upstream `red.js` precedence where `httpRoot: false` disables the admin API even if `httpAdminRoot` is a string), and `https` from `settings.js` **unprivileged as the `nodered` user** with working directory `/var/lib/nodered` and `env -i` applied **before** `runuser` (passing only the non-secret `Environment=` values written into `af-nodered.service` so no `nodered`-UID process ever holds the installer's environment), bounded by outer and inner `timeout --kill-after`, hard and soft file-size limits (`ulimit -H -S -f 2048`), closed inherited file descriptors above 2, JSON written over a dedicated root-opened descriptor (`fd 3`) so `console.log` noise cannot corrupt parsing, and stderr piped through a 64 KiB bounded reader (`head -c 65536`). On failure, raw `settings.js` stderr (which may include offending source lines containing operator secrets) is **never** echoed, logged to the install log, or passed on any process command line; full stderr is written exclusively to the root-only `0600` file `/var/log/aetherflow/nodered-settings-eval.stderr`, and errors report only a single sanitized `^[A-Za-z]*Error:` line (printable ASCII, <= 200 characters, runner control phrases filtered) plus that file path. A hanging or invalid `settings.js` fails closed and triggers rollback.
   - When the admin API is enabled, readiness probes `<httpAdminRoot>auth/login` (which upstream Node-RED serves with HTTP 200 regardless of `disableEditor: true`) and never accepts HTTP 404. When `httpAdminRoot: false` or `httpRoot: false`, readiness verifies systemd active state without emitting an HTTP probe record.

### Protecting Encrypted Flow Credentials (`*_cred*`)

The installer derives the expected encrypted credentials path from `flowFile` in `/etc/nodered/settings.js` relative to `userDir` (`/var/lib/nodered`, preserving subdirectories and actual file extensions — e.g. `flows/main.json` → `/var/lib/nodered/flows/main_cred.json`, extension-less `myflows` → `/var/lib/nodered/myflows_cred`, default `flows_cred.json`) and also searches `/var/lib/nodered` (up to depth 4, excluding `node_modules` and `.npm`) for any `*_cred*` files (including `/var/lib/nodered/projects/*/*_cred*`). If any encrypted flow credentials file exists while `/etc/nodered/aetherflow-settings.json` is missing or corrupt, the installer **fails closed** rather than silently generating a new `credentialSecret` (which would render existing encrypted flow credentials undecryptable). Restore `/etc/nodered/aetherflow-settings.json` from backup, or set `AF_NODERED_RESET_CREDENTIAL_SECRET=1` on a direct root run if you intentionally want to generate a new secret and re-enter flow credentials.

## Security Defaults & Credentials

- **Editor Authentication (`adminAuth`)**: Enabled by default with bcrypt password hashing. Password hashing runs as `root` against only the root-owned, SHA-256 + lockfile-SHA-512 verified staged Node.js runtime and `bcryptjs` package with `--disallow-code-generation-from-strings --no-addons`, an empty environment (`env -i`), root-only `0700` working directory, closed extra file descriptors, bounded timeout, and the plaintext password delivered strictly on stdin (never on command lines or in logs). Running the hasher as `root` (rather than as `nodered`) prevents any live `nodered`-UID process (such as a third-party palette node on Debian hosts with default `yama.ptrace_scope=0`) from using `ptrace`/`process_vm_readv` to steal the plaintext password from memory during a direct-root rotation run, while `--disallow-code-generation-from-strings --no-addons` and an empty environment ensure zero `nodered`-writable paths, dynamic string code generation, or native addons are ever loaded.
  - **Marketplace UI installs (`af-runner`) and standard direct root runs**: `packages/common.sh` always loads and exports `MASTER_USER` and `MASTER_PASS` from `/var/lib/aetherflow/.master.creds` on every AetherFlow host (and `af-runner` strips `AF_CONFIG_USER`/`AF_CONFIG_PASS`). On a fresh install without an explicit password (`AF_CONFIG_PASS`/`AF_PASS`) or `AF_FORCE_PASSWORD_ROTATION=1`, Node-RED's initial admin account is therefore seeded with `MASTER_USER` and the bcrypt hash of `MASTER_PASS` in `/etc/nodered/aetherflow-settings.json`, and `/etc/nodered/admin-credentials.txt` (`0600 root:root`) records the username and that AetherFlow master credentials were used (**without** writing the plaintext master password).
  - **Unique per-app password (recommended when installing third-party palettes)**:
    - Pass an explicit password via `AF_CONFIG_PASS` or `AF_PASS` (with optional `AF_CONFIG_USER`) on a direct root run; `/etc/nodered/admin-credentials.txt` (`0600 root:root`) records the username and source without writing the plaintext password.
    - Or rotate to a freshly generated CSPRNG per-app password on a direct root run (ignoring `MASTER_PASS` even when exported by `common.sh`):
      ```bash
      AF_PACKAGE_ACTION=update AF_KEEP_EXISTING_SECRETS=0 AF_FORCE_PASSWORD_ROTATION=1 /opt/AetherFlow/packages/package/install/installpackage-nodered
      ```
      This generates a unique random CSPRNG password, updates the bcrypt hash in `/etc/nodered/aetherflow-settings.json`, and writes the new password to the root-only receipt `/etc/nodered/admin-credentials.txt` (`0600 root:root`, `Credential Source: generated (CSPRNG)`). Setting `AF_FORCE_PASSWORD_ROTATION=1` on a fresh direct root install likewise seeds a unique CSPRNG password instead of `MASTER_PASS`.
    - Whitespace-only passwords, control characters, and `adminadmin` are rejected.
  - **Where the hash lives (inherent Node-RED read model)**: The bcrypt hash and `credentialSecret` live in `/etc/nodered/aetherflow-settings.json` (`0640 root:nodered`). Because the `nodered` process must load `settings.js` and `aetherflow-settings.json` at startup, the `nodered` user — and therefore flows or third-party Palette Manager nodes running inside Node-RED — can read `/etc/nodered/aetherflow-settings.json`. This is inherent to Node-RED's architecture. If you install untrusted third-party palette packages, rotate Node-RED's admin password to a unique per-app password using the command above (or configure an external `adminAuth` strategy) so the panel's master password hash is not stored in `aetherflow-settings.json`.
  - **Credential retention & rotation**: `AF_KEEP_EXISTING_SECRETS` defaults to `1` (preserve existing credentials). If `AF_CONFIG_USER`, `AF_CONFIG_PASS`, `AF_PASS`, `AF_NODERED_ADD_ADMIN`, or `AF_FORCE_PASSWORD_ROTATION` is supplied while `AF_KEEP_EXISTING_SECRETS=1` and existing `adminAuth` is present, the installer emits a clear warning explaining that those options are ignored and how to apply them (`AF_KEEP_EXISTING_SECRETS=0`). Existing credentials rotate only when `AF_KEEP_EXISTING_SECRETS=0` (or `false`/`no`/`off`) and either `AF_CONFIG_PASS`/`AF_PASS` is non-empty or `AF_FORCE_PASSWORD_ROTATION=1`. Password rotation updates only the matching user's password hash without dropping extra operator keys on `adminAuth` (such as `sessionExpiryTime`, `default`, or `tokens`) or other users, and records the actual modified username in `/etc/nodered/admin-credentials.txt`. A plain update never grants a password hash or full permissions to an `adminAuth.users` entry that has no password: such entries are left untouched and trigger a warning, and password rotation without `AF_CONFIG_USER` targets only the first user that already has a password (failing closed if no user has a password). If `AF_CONFIG_USER` does not match any existing user in `adminAuth.users`, rotation **fails closed** before mutating the system (preventing a mistyped username from silently adding a second admin while leaving the old password active); pass the matching `AF_CONFIG_USER` to rotate an existing user, or set `AF_NODERED_ADD_ADMIN=1` to intentionally append a new admin user (existing accounts remain active and are listed in a warning). Non-`credentials` `adminAuth` strategies (e.g., SSO) are left untouched.
- **HTTP-In Flow Endpoints (`httpNodeAuth`)**: By default, Node-RED serves HTTP-In node endpoints without authentication (`httpNodeAuth` is not configured), and those paths are reachable through the AetherFlow subdomain gateway. If you expose sensitive HTTP-In endpoints, configure `httpNodeAuth` in `/etc/nodered/settings.js`.
- **Projects Feature**: Disabled by default in `/etc/nodered/settings.js` (`editorTheme.projects.enabled: false`). Operators who wish to enable Projects can edit `/etc/nodered/settings.js` directly; the unit file does not force `NODE_RED_ENABLE_PROJECTS=false`.
- **External Modules & Palette Manager**:
  - `functionExternalModules: false` and `externalModules.modules.allowInstall: false` prevent Function nodes from dynamically installing or loading arbitrary npm packages.
  - The **Palette Manager** remains enabled (`externalModules.palette.allowInstall: true`, `allowUpdate: true`, `allowUpload: false`) so authenticated administrators can install community nodes into `/var/lib/nodered` using the private Node.js/npm toolchain on the service `PATH` (with `NPM_CONFIG_CACHE=/var/lib/nodered/.npm`).
- **Diagnostics & Telemetry**: Disabled (`diagnostics.enabled: false`, `diagnostics.ui: false`, `telemetry.enabled: false`, `telemetry.updateNotification: false`, `--no-telemetry`, and `NODE_RED_DISABLE_TELEMETRY=1`).
- **Logging**: Console logging (`info`) directed to `journald` (`StandardOutput=journal`).
- **Systemd Sandboxing**: Hardened under the AetherFlow `node` profile (`ProtectSystem=strict`, `NoNewPrivileges=yes`, `PrivateTmp=yes`, `PrivateDevices=yes`, `ProtectHome=yes`, `ReadWritePaths=/var/lib/nodered` only; `MemoryDenyWriteExecute` is intentionally omitted for the V8 JIT). The `af-runner` sandbox drop-in (`10-aetherflow-sandbox.conf`) likewise applies `ProtectHome=yes` for `af-nodered*`.

### Enabling Serial / GPIO Devices (`PrivateDevices=yes`)

Because `af-nodered.service` sets `PrivateDevices=yes` by default, hardware device nodes such as `/dev/ttyUSB*`, `/dev/ttyACM*`, and `/dev/gpiochip*` are hidden from Node-RED (affecting palettes like `node-red-node-serialport` or GPIO nodes). To grant access to specific devices without editing the managed unit, create a systemd drop-in (`systemctl edit af-nodered.service`), which writes `/etc/systemd/system/af-nodered.service.d/override.conf`:

```ini
[Service]
PrivateDevices=no
DevicePolicy=closed
DeviceAllow=/dev/ttyUSB0 rw
SupplementaryGroups=dialout
```

Adjust `DeviceAllow=` and `SupplementaryGroups=` (e.g., `gpio` for `/dev/gpiochip0`) to the exact devices your flows require, then run `systemctl daemon-reload && systemctl restart af-nodered.service`. Operator overrides in `/etc/systemd/system/af-nodered.service.d/` are preserved across updates and default (retained) uninstalls, and removed only on purge (`DELETE_DATA=true`).

## Recovering From an Interrupted Rollback

If a failed update is rolled back and the rollback itself is killed (for example, by a power loss), the files it was moving stay in a hidden staging directory beside the original path:

| Original path | Staging directory |
| --- | --- |
| `/opt/nodered`, `/opt/nodered-runtime` | `/opt/.nodered.af-restore.*`, `/opt/.nodered-runtime.af-restore.*` |
| `/etc/nodered` | `/etc/.nodered.af-restore.*` |
| `/var/lib/nodered` | `/var/lib/.nodered.af-restore.*` |
| `af-nodered.service` and its `.d` directory | `/etc/systemd/system/.af-nodered.service.af-restore.*`, `/etc/systemd/system/.af-nodered.service.d.af-restore.*` |

The next install or update lists every staging directory that still holds data and stops before changing anything. For each one:

1. Stop Node-RED with `sudo systemctl stop af-nodered.service`.
2. Read the `RECOVERY` file, if there is one. `previous/` holds the live files from before the rollback, and `restored/` is a copy of the backup.
3. Compare them with the original path and copy back what you need.
4. Move the staging directory elsewhere or delete it, then run the update again.

Empty staging directories and unfinished `/opt/.nodered-stage.*` builds are removed automatically.

## Uninstall vs Purge

- **Default uninstall** (`DELETE_DATA=false`): Stops and removes `af-nodered.service` (and AetherFlow's `10-aetherflow-sandbox.conf` drop-in if present), `/opt/nodered`, and `/opt/nodered-runtime`, while retaining `/var/lib/nodered`, `/etc/nodered` (including `node-runtime-receipt.txt` so subsequent reinstalls still detect Node.js major changes), operator systemd overrides in `/etc/systemd/system/af-nodered.service.d/`, and the `nodered` system user.
- **Purge** (`DELETE_DATA=true`): Removes everything above plus `/etc/systemd/system/af-nodered.service.d/`, `/var/lib/nodered`, `/etc/nodered`, `/var/log/aetherflow/nodered-settings-eval.stderr`, any leftover `/opt/.nodered-stage.*` and `*.af-restore.*` directories, package recovery backups (`af-nodered-*` under the recovery root), and the `nodered` system user/group.
