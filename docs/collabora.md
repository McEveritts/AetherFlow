# Collabora Online Development Edition (CODE)

AetherFlow installs **Collabora Online Development Edition (CODE)** natively from Collabora's official signed DEB822 APT repository (`coolwsd` + `code-brand`), bound strictly to loopback (`127.0.0.1:8456` by default) behind the AetherFlow Apache2 Subdomain Gateway.

---

## Resource Requirements (RAM)

Collabora Online spawns LibreOfficeKit document worker processes (`coolforkit-ns`) inside per-document isolated namespace jails and requires at least **1800 MiB total RAM** and **1024 MiB available RAM** on fresh installs.

- **Minimum total RAM**: `1800 MiB` usable `MemTotal` in `/proc/meminfo` (accounting for kernel/BIOS reservations on 2 GB VPS hosts).
- **Minimum available RAM**: `1024 MiB` (`1 GiB` `MemAvailable` in `/proc/meminfo`). On fresh `install`, the installer aborts before making any system changes if `MemTotal < 1800 MiB` or `MemAvailable < 1024 MiB`, unless `AF_COLLABORA_IGNORE_RAM=1` is explicitly set. On `update` and `reinstall`, the check logs a warning instead of aborting because an already-running `coolwsd` instance may hold memory before it is stopped.
- **Low-memory warning**: If `MemAvailable` is between `1024 MiB` and `1536 MiB` (`1.5 GiB`), the installer logs a warning that memory headroom is tight for concurrent document editing.
- **Prespawn tuning**: On fresh installs where `MemTotal < 4 GiB`, `num_prespawn_children` is set to `1` in `/etc/coolwsd/coolwsd.xml` (instead of upstream's default `4`) to conserve RAM; operator edits to `num_prespawn_children` are preserved on updates.
- `home_mode.enable` is set to `true` on fresh installs in `/etc/coolwsd/coolwsd.xml` (disabling CODE's welcome/feedback popups and capping concurrent sessions at 20 connections / 10 open documents, preventing runaway memory exhaustion on single-server hosts).

---

## Upstream Repository & Signing Key

- **Target distributions**: Collabora publishes a single unified Debian/Ubuntu DEB822 repository (`CODE-deb`, `Suites: ./`) targeting Debian 12 (Bookworm), Debian 13 (Trixie), Ubuntu 22.04 (Jammy), and Ubuntu 24.04 (Noble) at:
  - `URIs: https://www.collaboraoffice.com/repos/CollaboraOnline/CODE-deb`
  - `Suites: ./`
  - The installer enforces `dpkg --print-architecture` (`amd64`, `arm64`, `ppc64el`) and logs `/etc/os-release` rather than restricting by distribution codename.
- **Supported architectures**: `amd64`, `arm64`, `ppc64el`.
- **Signing key & trust anchors**:
  - URL: `https://collaboraoffice.com/downloads/gpg/collaboraonline-release-keyring.gpg`
  - Installed to: `/etc/apt/keyrings/collaboraonline-release-keyring.gpg`
  - Before configuring APT, the downloaded keyring is verified against both a pinned SHA-256 digest (`AF_COLLABORA_KEY_SHA256`) and the expected OpenPGP primary fingerprint (`7EB1530818B7683284483B7BD8915E456E7C440E`, `AF_COLLABORA_KEY_FPR`); APT then verifies Collabora's repository `InRelease` signature against that installed keyring.
  - **Security warning**: Overriding `AF_COLLABORA_KEY_URL`, `AF_COLLABORA_KEY_SHA256`, `AF_COLLABORA_KEY_FPR`, or `AF_COLLABORA_REPO_URI` replaces AetherFlow's built-in trust anchors; only override these when using an explicitly trusted mirror or rotated Collabora release key.
- **Installed packages**: `coolwsd`, `code-brand` (and their required `collaboraoffice*` runtime dependencies; optional extra dictionary/language packs are omitted to keep disk and RAM usage lean). On updates/reinstalls, the installer upgrades installed `coolwsd-*` extras alongside `coolwsd`, filters its explicit owned/`coolwsd`-dependent `collaboraoffice*` upgrade list against the configured repository via `apt-cache madison` (warning and omitting dropped/renamed uncoupled packages from the explicit upgrade list), saves `apt-mark showauto` for `collaboraoffice*` and `coolwsd-*` beforehand and restores automatic marks afterward, and runs `apt-get install -s` (simulation) with the exact final argument list **before** modifying the host—refusing with an error if APT would remove (`Remv`) any pre-installed Collabora package (`collaboraoffice*`, `coolwsd-*`, `code-brand`), naming the packages and directing the operator to remove them (`apt-get remove <pkg>`) or choose another target rather than running an upgrade-then-rollback cycle. When `AF_TARGET_VERSION` is set, the installer requires every pre-installed `collaboraoffice*` package (including operator-installed dictionaries and language packs) and installed `coolwsd-*` extra to have a compatible candidate in the repository, pinning each to its matching build and refusing as a hard error before touching packages if any pre-installed package has no repository candidate at all, cannot be pinned, or would fall back to a series build older than the `collaboraofficebasis-core` pin; for `code-brand`, when no matching build exists for `AF_TARGET_VERSION`, it pins the newest available build `<= target` (or keeps the currently installed `code-brand` if newer or if no build `<= target` exists, removing `code-brand` from any pending APT reinstall set with a warning) and prints a warning, never upgrading `code-brand` past the target or downgrading without `AF_ALLOW_DOWNGRADE=1`. After `apt-get install`, a success-path check still verifies that every pre-installed Collabora-family package remains installed (failing closed and triggering APT rollback as a defense-in-depth guard). The installer masks `coolwsd.service` for the runtime of `apt-get install` (`systemctl mask --runtime coolwsd.service`, warning if masking fails; unmasking only after `cleanup_state_transaction` finishes on rollback) so the vendor `postinst` does not start `coolwsd` with the stock configuration before AetherFlow applies loopback hardening, and passes `--force-confdef` and `--force-confold` (adding `--force-confmiss` only when `/etc/coolwsd/coolwsd.xml` was missing before `apt-get` ran so a deleted conffile is restored before `postinst` runs `chown`; if `/etc/coolwsd/coolwsd.xml` is still missing afterward, the installer fails closed). Newly installed `collaboraoffice*` packages are recorded in `/var/lib/aetherflow/collabora/apt-installed-packages.json` (mode `0600`, outside snapshotted `/var/lib/collabora`) for removal ownership.

---

## Configuration & Security

| Setting | Value / Location |
| :--- | :--- |
| Service unit | `coolwsd.service` (vendor unit) + `/etc/systemd/system/coolwsd.service.d/20-aetherflow-port.conf` |
| Service user | `cool` |
| Listen address | `127.0.0.1:8456` (`net.proto=IPv4`, `net.listen=loopback`, `--port=8456`) |
| TLS | Terminated at AetherFlow Apache2 gateway when a base domain is configured (`ssl.enable=false`, `ssl.termination=true` with a base domain / `false` without) |
| Main config | `/etc/coolwsd/coolwsd.xml` (`cool:cool`, mode `0600` in `/etc/coolwsd` mode `0755`) |
| WOPI proof key | `/etc/coolwsd/proof_key` (generated by `coolwsd` postinst / `coolconfig generate-proof-key`) |
| Version receipt | `/var/lib/collabora/.af-version` |
| Port receipt | `/var/lib/collabora/port` |
| Managed state receipt | `/var/lib/collabora/wopi-managed.json` (tracks installer-managed WOPI host and `server_name` for clean updates; removing the base domain clears a still-managed `server_name`) |
| APT ownership receipt | `/var/lib/aetherflow/collabora/apt-installed-packages.json` (mode `0600`, stored outside snapshotted `/var/lib/collabora` so post-install runner rollbacks cannot lose package ownership; legacy receipts in `/var/lib/collabora/apt-installed-packages.json` are migrated automatically) |
| Nextcloud receipt | `/var/lib/aetherflow/collabora/nextcloud-integration.json` (mode `0600`, stored outside snapshotted `/var/lib/collabora` so post-install ingress rollbacks cannot lose it; legacy receipts in `/var/lib/collabora/nextcloud-integration.json` are migrated automatically) |
| WOPI allow-list | `storage.wopi.alias_groups` (`mode="groups"`) with one managed `<group>` using escaped full-match regexes: `https://nextcloud\.<base_domain>:443` with `<alias>http://nextcloud\.aether\.local:80</alias>` (no loopback `localhost`/`127.0.0.1` entries, never allow-all). Operator-added WOPI/LOK allow-all or near-allow-all regexes (for example `.*`, `.+`, `[a-z.]+`, `[[:alpha:].]+`, `[[:lower:].]+`, `\w+\.\w+`, `[a-z]+\.[a-z]+`, `https?://[a-z.]+(:[0-9]+)?`) and unparseable/unsupported regexes in `storage.wopi.host`, `storage.wopi.alias_groups`, or `net.lok_allow` are automatically stripped with a warning, while specific operator patterns (including `[.]`, `[:0-9]*`, `\[::1\]`, and `\Q...\E`) are preserved. |
| LOKit & REST restrictions | `net.lok_allow` present (denying all external hosts except configured WOPI hosts/aliases); `net.post_allow` restricted to loopback (`127.0.0.1/32`, `::1/128`), which works with Nextcloud server-side `convert-to`, thumbnails, and `extract-link-targets` because `richdocuments` uses internal `wopi_url=http://127.0.0.1:<port>` directly over loopback |
| Admin console | Disabled by default on fresh installs (`admin_console.enable=false`); opt in with `AF_COLLABORA_ENABLE_ADMIN_CONSOLE=1`, which generates an independent random password stored `0600` at `/var/lib/collabora/admin-console.password` (never reuses `MASTER_PASS`) and stores its PBKDF2-HMAC-SHA512 hash in `admin_console.secure_password`. An explicit password override via `AF_CONFIG_PASS` (or `AF_PASS`) is only available when invoking `installpackage-collabora` directly from the CLI, because the AetherFlow runner strips `AF_CONFIG_PASS` before executing package scripts (and strips `AF_PASS` when keeping existing secrets). Empty `AF_CONFIG_PASS`/`AF_PASS` values are treated as unset. Updates with `AF_COLLABORA_ENABLE_ADMIN_CONSOLE` unset preserve an enabled admin console. |
| Fresh-install defaults | `fetch_update_check=0`, `allow_update_popup=false`, `home_mode.enable=true`, `languagetool.enabled=false`, `deepl.enabled=false`, `remote_font_config.url=""` (applied only on fresh config while preserving existing XML comments; operator edits are preserved across updates and reinstalls) |

### Systemd Sandboxing Note

Current `coolwsd` packages (`26.04.x`) create per-document isolated jails using `/usr/bin/coolforkit-ns` (Linux user/mount namespaces, plus an upstream AppArmor `userns` profile at `/etc/apparmor.d/usr.bin.coolwsd` on ABI 4.0 hosts such as Ubuntu 24.04), and the upstream `coolwsd.service` unit declares `CapabilityBoundingSet=CAP_FOWNER CAP_CHOWN CAP_SYS_CHROOT CAP_SYS_ADMIN`. Do **not** apply `af-systemd-sandbox`'s strict `native` profile (which clears `CapabilityBoundingSet=` and enables `NoNewPrivileges=yes`); use `sandbox_profile: "privileged"` in `config/package_automation.json`.

---

## Nextcloud Integration

> [!IMPORTANT]
> Nextcloud Office (`richdocuments`) requires a configured **base domain** and **external access with valid TLS** enabled for **both** `collabora.<base_domain>` and `nextcloud.<base_domain>`. Without a base domain, the installer sets `ssl.termination=false`, skips automatic Nextcloud integration, and prints manual setup instructions.

### Automatic Integration (When Base Domain & Nextcloud Are Configured)

If a public base domain is configured and AetherFlow's Nextcloud package is installed (`/install/.nextcloud.lock` and `/var/www/nextcloud/occ` exist), the Collabora installer runs `occ` under `timeout 300` as `www-data` in a scrubbed environment (`env -i`) to:

1. Probe `occ status`, `occ app:list --output=json`, and `occ config:list richdocuments --output=json` before making changes (any `occ` failure aborts integration with a warning without modifying Nextcloud or recording a bogus empty prior value).
2. Preserve operator-managed Nextcloud settings: on install or reinstall without a prior receipt, `wopi_url` is only written when empty or already equal to the target, and `public_wopi_url`, `wopi_allowlist`, and `wopi_callback_url` are gated on `wopi_url` being installer-managed (so when `wopi_url` points at another Collabora server, none of the related keys are taken over); on update, an operator-disabled `richdocuments` app is never re-enabled.
3. Record prior values in `/var/lib/aetherflow/collabora/nextcloud-integration.json` (mode `0600`, `O_NOFOLLOW`, outside snapshotted `/var/lib/collabora`) **before** mutating Nextcloud so partial failures remain revertible; if the receipt write fails, integration aborts before any `occ` mutation. If an existing receipt is corrupt, the installer warns and preserves a `0600` backup copy at `/var/lib/aetherflow/collabora/nextcloud-integration.json.corrupt` instead of silently replacing it.
4. Enable/install the Nextcloud Office app (`richdocuments`) when needed.
5. Set internal `wopi_url` to `http://127.0.0.1:<port>` (so Nextcloud's server-side calls — `/hosting/discovery`, `/hosting/capabilities`, `convert-to`, thumbnails, `extract-link-targets` — hit `coolwsd` directly on loopback and satisfy loopback-only `net.post_allow`; `coolwsd` accepts plain HTTP with `ssl.enable=false` and `ssl.termination=true`), set browser-facing `public_wopi_url` to `https://collabora.<base_domain>`, and set `wopi_callback_url` to `https://nextcloud.<base_domain>` when currently empty (so `richdocuments` does not fall back to `overwrite.cli.url=http://localhost`, which `coolwsd` rejects).
6. Leave `wopi_allowlist` **empty by default** so Nextcloud authenticates Collabora cryptographically via the WOPI proof key (`/etc/coolwsd/proof_key` advertised in `/hosting/discovery`). To restrict WOPI requests by source IP/CIDR as well, pass a validated comma-separated CIDR list via `AF_COLLABORA_WOPI_ALLOWLIST` (for example `AF_COLLABORA_WOPI_ALLOWLIST="198.51.100.10/32,2001:db8::10/128"`; `0.0.0.0/0` and `::/0` are rejected).
7. Run `occ richdocuments:activate-config --callback-url=<url>` on initial wiring (using `https://nextcloud.<base_domain>` when `wopi_callback_url` was empty, or preserving an existing operator-configured `wopi_callback_url`), then re-read the actual `public_wopi_url`: if `public_wopi_url` is installer-managed, record the observed value in `/var/lib/aetherflow/collabora/nextcloud-integration.json`; if `public_wopi_url` was operator-customized before activation, restore the operator's value if `activate-config` overwrote it. If `https://nextcloud.<base_domain>` is not yet reachable with valid TLS from this host, `activate-config` warns without failing the install and prints the exact manual `occ richdocuments:activate-config --callback-url=...` command.
8. On subsequent Collabora **updates**, only re-apply Nextcloud settings whose current value is empty, equals the target, or matches the receipt's previously `set` value (preserving operator customizations) and skip `richdocuments:activate-config`.

If the optional Nextcloud step fails (for example, Nextcloud is in maintenance mode or `https://nextcloud.<base_domain>` is not yet reachable with valid TLS from this host), Collabora Online remains installed and running, and a warning is logged.

### Connecting Nextcloud Installed Later

Once external access and TLS are enabled for both `collabora.<your-base-domain>` and `nextcloud.<your-base-domain>`, either:

- Re-run Collabora's **Update** action in AetherMarketplace (which preserves your configuration and automatically wires Nextcloud), **or**
- Run the following commands as `root` (replace `8456` if you configured a different `AF_APP_PORT`):

```bash
sudo -u www-data -- env -i PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin HOME=/var/www LANG=C.UTF-8 php /var/www/nextcloud/occ app:install richdocuments
sudo -u www-data -- env -i PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin HOME=/var/www LANG=C.UTF-8 php /var/www/nextcloud/occ config:app:set richdocuments wopi_url --value="http://127.0.0.1:8456"
sudo -u www-data -- env -i PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin HOME=/var/www LANG=C.UTF-8 php /var/www/nextcloud/occ config:app:set richdocuments public_wopi_url --value="https://collabora.<your-base-domain>"
sudo -u www-data -- env -i PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin HOME=/var/www LANG=C.UTF-8 php /var/www/nextcloud/occ richdocuments:activate-config --callback-url="https://nextcloud.<your-base-domain>"
```

### Apache Gateway Proxy Requirements

Collabora Online embeds URL-encoded WOPI URLs inside WebSocket paths (`/cool/https%3A%2F%2F.../ws`). Its Apache virtual host must:

1. **Not** enforce AetherFlow gateway Basic/Session authentication (`requires_external_app_auth("collabora") == false`), because Nextcloud's server and client browsers connect directly to `https://collabora.<base_domain>` while WOPI host allow-listing and proof keys protect the backend.
2. Enable `AllowEncodedSlashes NoDecode` and `nocanon` on `ProxyPass` / WebSocket `ProxyPassMatch` (and exclude `^/cool/` from generic WebSocket rewrite rules), otherwise Apache returns `404` or double-encodes `%2F` in `/cool/.../ws` requests.
3. Unset client-supplied `X-Forwarded-For` and `Forwarded` headers before proxying so `coolwsd` cannot be spoofed into trusting arbitrary client IPs for `post_allow`.

---

## Removal & Data Retention

- **Default uninstall (`DELETE_DATA=false`)**: Selects the APT packages to remove before mutating systemd or Nextcloud (falling back to `apt-mark showauto` with a warning naming the receipt path if `/var/lib/aetherflow/collabora/apt-installed-packages.json` is corrupt), stops and disables `coolwsd.service` (and defensively runs `systemctl unmask --runtime coolwsd.service`), probes `occ status` and `occ config:list richdocuments --output=json` and reverts AetherFlow-managed Nextcloud `richdocuments` settings (`wopi_url`, `public_wopi_url`, `wopi_allowlist`, `wopi_callback_url`) recorded in `/var/lib/aetherflow/collabora/nextcloud-integration.json` (or a legacy `/var/lib/collabora/nextcloud-integration.json` receipt, keeping the receipt and printing safely quoted `env -i` manual revert commands if `occ` fails) **only when `wopi_url` still matches what AetherFlow recorded** (per-key compared against the receipt; if the operator changed `wopi_url` away from AetherFlow's instance, the related keys and app state are all left untouched), removes currently installed `coolwsd`, `code-brand`, and unprotected `collaboraoffice*` packages recorded as installed by this installer (or marked automatic via `apt-mark showauto`) via `apt-get remove` (keeping conffiles), removes `/etc/apt/sources.list.d/collaboraonline.sources` and `/etc/apt/keyrings/collaboraonline-release-keyring.gpg` so unused third-party repo metadata is not polled by future `apt-get update` runs, and retains `/etc/coolwsd/coolwsd.xml`, `/var/lib/collabora/port`, `/var/lib/aetherflow/collabora/apt-installed-packages.json`, `/opt/cool`, `/var/cache/coolwsd`, `/var/log/coolwsd`, and the `cool` system user.
- **Full purge (`DELETE_DATA=true`)**: Purges present `coolwsd`, `code-brand`, and only those `collaboraoffice*` packages recorded in `/var/lib/aetherflow/collabora/apt-installed-packages.json` (or legacy `/var/lib/collabora/apt-installed-packages.json` / `apt-mark showauto`) that are not required by any other installed package (never purging an operator-installed Collabora Office desktop package or its dependencies), removes `/var/lib/collabora`, `/etc/coolwsd`, `/opt/cool`, `/var/cache/coolwsd`, `/var/log/coolwsd`, `/etc/apt/apt.conf.d/25coolwsd`, `/var/lib/aetherflow/collabora/apt-installed-packages.json`, removes any validated `/var/lib/aetherflow/collabora/nextcloud-integration.json.corrupt` backup (after symlink/path validation), removes `/etc/apparmor.d/local/usr.bin.coolwsd` if and only if it is an untouched 0-byte regular file left behind by `coolwsd`'s vendor `dh_apparmor` `postinst` (preserving non-empty operator AppArmor overrides), and deletes the `cool` system user. If the Nextcloud revert failed, `/var/lib/aetherflow/collabora/nextcloud-integration.json` is retained with a warning even on `DELETE_DATA=true` purge so the operator can finish reverting Nextcloud later.

### Upgrade & Fresh-Install Rollback Note

- **Upgrade rollback & limits**: Before `apt-get install`, the installer records `coolwsd`, `code-brand`, and every pre-installed Collabora-family package (`coolwsd-*` and all installed `collaboraoffice*` packages, including operator-installed dictionaries and language packs that APT may upgrade as a side effect) in the APT rollback transaction. If an upgrade fails, `rollback_apt_packages` attempts to downgrade every changed package back to its recorded prior version together (with `--force-confdef` and `--force-confold` to protect modified conffiles), restores `apt-mark auto` flags, and verifies/logs the restored versions. **Limits**: APT downgrades only succeed while the prior `.deb` versions remain available in the configured APT repository (Collabora's `CODE-deb` repository retains a rolling window of recent releases, not every historical build) or in the local APT cache (`/var/cache/apt/archives`). If an old version has been retired from the repository and is no longer cached locally, or if an APT dependency conflict prevents downgrading a package, rollback fails closed: the recovery backup directory is preserved, a reinstall marker is written under `/var/lib/aetherflow/apt-reinstall-required/<pkg>`, a warning is emitted, and `coolwsd.service` is left stopped for manual operator recovery. Newly introduced `collaboraoffice*` dependencies pulled during an upgrade are intentionally not registered for pre-downgrade removal (because shared `rollback_apt_packages` executes removals before downgrades, which could cascade-remove coupled packages), so new dependencies may remain installed after an upgrade rollback.
- **Fresh-install rollback**: On a fresh install (`coolwsd` not previously installed), newly pulled `collaboraoffice*` packages are tracked before and after `apt-get install` so rollback removes them alongside `coolwsd` and `code-brand`, prunes cleanly removed packages from the APT ownership receipt, and purges residual `coolwsd` `config-files` state only when `/etc/coolwsd/coolwsd.xml` did not already exist before `apt-get` ran (preserving any pre-existing operator config).
