# AetherMarketplace

AetherMarketplace manages a catalog of **124 native Linux applications** for media streaming, `*Arr` automation, downloaders, mesh VPNs, observability, remote desktops, and culinary AI.

## Key Features

- **Install & Update**: `af-runner` (AetherFlow's privileged runner daemon, `aetherflow-runner.service`) executes each package's Bash installer by default. Nine packages also support the [opt-in Rust package engine](./v4-native-packages.md) when `AETHERFLOW_ENABLE_RUST_PACKAGES=1` is set in `/etc/aetherflow/aetherflow.env` or an `aetherflow-runner.service` drop-in (`systemctl edit aetherflow-runner`) and `aetherflow-runner.service` is restarted.
- **Live Progress Feedback**: `[PROGRESS:<pct>]` installation telemetry rendered in horizontal `<progress max="100">` bars and the **Deployment Status** drawer from WebSocket `package:progress` events. The catalog is read again when a job starts and when it ends. Without a live connection the page polls `/api/v1/auth/packages/{id}/progress` every 2 seconds instead; with one, only after a job has been silent for 10 seconds.
- **Native Orchestration**: Packages use their upstream systemd units, AetherFlow-managed units, or shared services such as Apache2. HTTP-capable applications can route through the AetherFlow Subdomain Gateway.
- **Data-Preserving Uninstall & Rollback Support**: Removal scripts retain application data by default unless explicit purge (`?purge=true` / `--purge`, setting `DELETE_DATA=true`) is requested. The 9 opt-in declarative Rust recipes use `RollbackJournal`, and supported Bash installers stage pre-cutover backups (note that APT maintainer scripts are not automatically reversible).

---

## Managed Application Library (124 Packages)

AetherFlow manages the following packages. The [catalog](../config/packages.json) supplies package IDs, service names, default ports, and web paths. The [automation metadata](../config/package_automation.json) supplies update sources, sandbox profiles, and managed units.

| Marketplace category | Applications |
| :--- | :--- |
| Media | Plex Media Server, Jellyfin, Emby, Silo Server, Sonarr, Radarr, Lidarr, Readarr (retired upstream), Prowlarr, Bazarr, Overseerr, Ombi, Maintainerr, Tautulli, Jackett, FlareSolverr, Navidrome, Mopidy, Threadfin, Jellyseerr (Seerr), McHub, Unpackerr, Autoscan, Recyclarr, Audiobookshelf, Kavita, Calibre-Web, Dispatcharr, FileBot, Listenarr, Requestrr, Unmanic, Piped, Invidious, MediaMTX, Owncast, Komga, Kapowarr, Houndarr, Stash, Mylar3, MeTube |
| Downloaders | qBittorrent, Deluge, Transmission, SABnzbd, NZBGet, Flood, Autobrr, Qui, rTorrent, ruTorrent, pyLoad, SeedCross, bitmagnet |
| Cloud | Nextcloud, Syncthing, File Browser, Rclone, MergerFS, Cloudplow, Paperless-ngx, Duplicati, Radicale, copyparty, Collabora Online (CODE), Gokapi, PhotoPrism |
| Network | WireGuard, Tailscale, Outline VPN, Pi-hole, AdGuard Home, LibreSpeed, The Lounge, ZNC, Quassel, Mumble, Tuwunel, UpSnap |
| Security | Fail2ban, Vaultwarden |
| Monitoring | Grafana, Prometheus, Netdata, Uptime Kuma, Scrutiny, GoAccess, changedetection.io |
| Automation | Home Assistant, n8n, Node-RED, Dagu, OliveTin, Ollama, Open WebUI |
| Utilities | Palate, Organizr, Notifiarr, noVNC, KasmVNC, McVNC, TailRemote, XRDP, X2Go, Kiwix, BookStack, Sshwifty, Stirling-PDF, Readeck, HomeBox, Actual Budget, Glance, PufferPanel, Trilium Notes, ntfy, Memos, Miniflux, Vikunja |
| DevOps | Gitea, Gitea Pages, GitLab, Opengist, code-server |

Piped and Invidious are experimental and have [additional installation requirements](./experimental-youtube.md).

> [!NOTE]
> Package availability depends on host OS and CPU architecture (for example, Listenarr requires Linux `amd64`). AetherFlow checks host compatibility and port availability before starting an installation.

---

## Operating Marketplace Apps

### ruTorrent and rTorrent

- ruTorrent requires a working rTorrent SCGI backend. For a fresh installation, start Marketplace rTorrent with its default `127.0.0.1:15000` endpoint; if using a non-default SCGI backend, pre-create `/var/www/rutorrent/conf/config.php` (or a `www-data`-readable per-user config under `/var/www/rutorrent/conf/users/<user>/`) before installing.
- Install, update, and reinstall check Apache and issue a read-only rTorrent version probe as `www-data` using the configured ruTorrent profile (`MASTER_USER`, the seed admin username from `AETHERFLOW_MASTER_USER`/`MASTER_USER`/`.master.creds`, defaulting to `admin`).
  - Default loopback mode (`AF_APACHE_LISTEN_ALL=0`) binds `<VirtualHost 127.0.0.1:${APP_PORT}>` with `<RequireAll>` (`Require local` + `/etc/aetherflow/rutorrent-proxy-token.conf`) and maps `X-Aetherflow-User` to `REMOTE_USER`.
  - Basic Auth (`/etc/apache2/AetherFlow/rutorrent.htpasswd`) activates only with `AF_APACHE_LISTEN_ALL=1` configured in `aetherflow-runner.service` (`/etc/aetherflow/aetherflow.env` or a systemd drop-in, followed by `systemctl restart aetherflow-runner`).
  - Update the SCGI endpoint in `/var/www/rutorrent/conf` so CLI and web processes match; on probe failure, check `www-data` connectivity and inspect `/var/log/aetherflow/install-rutorrent.log` directly on the host.
- Removing Marketplace rTorrent stops `rtorrent.service` and retains its configuration and session data unless explicit purge is requested. Any ruTorrent instance configured to use this service needs another working SCGI endpoint to remain usable.

### Organizr

- AetherFlow installs **Organizr 2** in `/var/www/organizr`. Updates, Repair, and an ordinary uninstall keep `data/` with the settings and the database, and the files that you added.
- An existing Organizr 1 is never replaced, because version 2 can't use its data. To switch, move `/var/www/organizr` to another place, then install or repair Organizr.
- **Organizr's settings, database, logs, and backups are private.** The web server doesn't hand them out. If you keep them in another folder inside `/var/www/organizr`, leave them their usual endings, such as `.db`, `.log`, and `.zip`, because the web server recognizes them by those. The rules are in a file of their own, `/etc/apache2/conf-available/aetherflow-organizr-private.conf`, and your changes in Organizr's site file stay. An Organizr that you installed with an AetherFlow version from before December 30, 2026 needs one step from you: update AetherFlow, then update or **Repair** Organizr once.
- **If other people could open Organizr's address before that step**, such as over the internet with **External access**, renew the secrets in it afterwards:
  1. Create new API keys and passwords in the apps that you connected to Organizr, and enter them in Organizr.
  2. Create a new API key for Organizr itself with **Generate New API Key** in its settings.
  3. Give every Organizr user a new password, and end the old sign-ins. Changing a password doesn't end them: each user does that under **Active Tokens** in their account window.
- **If Organizr shows its setup page instead of your dashboard**, an older AetherFlow version removed its settings file. That file and the database with your accounts, tabs, and groups are often still there, perhaps only in a backup. AetherFlow keeps the two newest backups, and every update, repair, or new install of Organizr can delete an older one. So start with step 1, before any of those and before you fill in the setup page:
  1. Copy everything to a safe place: `sudo mkdir -p /root/organizr-copy`, then `sudo cp -a /var/www/organizr /var/www/organizr.af-backup.* /root/organizr-copy/`. If there is no backup, `cp` says so and still copies the app folder.
  2. Update AetherFlow, then install Organizr if it isn't installed. If you already filled in the setup page and have an empty Organizr now, move its new settings away: `sudo mv /var/www/organizr/data/config/config.php /root/organizr-copy/new-config.php`.
  3. Find your database: `sudo find /root/organizr-copy -name '*.db' -ls`. It is the newest one, not counting one that you made on the setup page. If it is in a backup, put it back, with its real path in place of `XXXXXX` and `data/org.db`: `sudo tar -C /root/organizr-copy/organizr.af-backup.XXXXXX/app -c data/org.db | sudo -u www-data tar -C /var/www/organizr -x`.
  4. Find your settings: `sudo find /root/organizr-copy -path '*.af-backup.*/config/config.php' -ls`. If a backup has them, copy everything that is missing from that backup: `sudo tar -C /root/organizr-copy/organizr.af-backup.XXXXXX/app -c data api/config | sudo -u www-data tar -C /var/www/organizr -x --skip-old-files`. A backup from an older Organizr has no `data` folder. Then `tar` says so and still copies the rest. Reload the page and sign in as before.
  5. If no backup has your settings, fill in the setup page. Enter the folder of your database as the database location, such as `/var/www/organizr/data/`, and its file name without `.db` as the database name. Don't use the suggested folder. Organizr says that it can't create the database. Reload the page and sign in with your old account, not with the one you just typed. Accounts, tabs, and groups are back, but you need to enter other settings again, such as the connections for the homepage.

### Palate

- **Palate** ([McEveritts/Palate](https://github.com/McEveritts/Palate)) builds the latest stable release tag with a private, checksum-verified Node.js 22 runtime and runs as `af-palate.service`. It listens on `127.0.0.1:28014` (or AetherFlow's allocated fallback port — inspect active ports in **Services** or via `PORT=` in `/etc/palate/palate.env`; `sudo af package info palate` shows static catalog metadata only) behind the AetherFlow Subdomain Gateway.
- **Login requires Jellyfin.** Install and configure Jellyfin first, or point `JELLYFIN_INTERNAL_URL` in `/etc/palate/palate.env` at an existing server (`http://jellyfin.aether.local` by default), setting `NEXT_PUBLIC_JELLYFIN_PUBLIC_URL` to the user-facing Jellyfin URL and `NEXTAUTH_URL` to Palate's exact URL (use HTTPS for camera/PWA features).
  - When SQLite `app_ingress_configs` enables external access (`external_access_enabled=1`, toggled under **Network → Automatic subdomain ingress & TLS** or an app's **⋯ → External access** menu; off by default), `NEXTAUTH_URL` defaults to `https://palate.<baseDomain>` (or `http://` when TLS is off, or a custom domain); otherwise it uses `http://palate.aether.local` or `http://127.0.0.1:<app_port>`.
- The installer creates the native PostgreSQL database and role `af_palate`, preserves recipes and nutrition caches in `/var/lib/palate/vault`, and generates separate session, encryption, rate-limit, and curation secrets in `/etc/palate/palate.env`. Back up this file: its encryption secret is required to decrypt stored API keys. Set a Gemini API key in Palate's Settings to enable Palate's built-in Sage culinary AI assistant; `GEMINI_API_KEY` and `USDA_API_KEY` in `/etc/palate/palate.env` are optional system integrations.
- After changing environment settings, reinstall Palate to rebuild client-side settings and restart the service. Upgrades temporarily back up the database, vault, and environment to `/var/backups/aetherflow-palate.*` before applying Prisma schema migrations without accepting data loss, retaining `/var/backups/aetherflow-palate.*` on any post-backup failure (even when rollback succeeds) and deleting the temporary backup directory only after successful activation. If a Prisma migration is rejected due to potential data loss, inspect `/var/log/aetherflow/install-palate.log`, back up `af_palate`, and resolve the schema change manually before retrying.
- Ordinary uninstall preserves the database, vault, secrets, and service account. Explicit purge (`DELETE_DATA=true`) removes Palate's database/role, `/var/lib/palate`, `/etc/palate`, the `af-palate` service account, and `/var/backups/aetherflow-palate*` backups while leaving the shared PostgreSQL service installed.

### Maintainerr

- **Maintainerr** ([maintainerr.info](https://maintainerr.info/), [source](https://github.com/Maintainerr/Maintainerr)) manages rule-based media cleanup collections for Plex, Jellyfin, and Emby. Configure your media server and optional Sonarr, Radarr, Jellyseerr (Seerr), and Tautulli integrations inside Maintainerr after installation; AetherFlow does not automatically configure integrations or enable cleanup rules.
- Maintainerr builds the latest stable release natively with a private, checksum-verified Node.js 26 runtime and bundled Yarn 4 under an unprivileged build user (`af-maintainerr-build`) in an isolated workspace. It runs as `maintainerr` under `af-maintainerr.service` on `127.0.0.1:6246` (or AetherFlow's allocated fallback port) behind the AetherFlow Subdomain Gateway.
- SQLite data, credentials, rules, logs, and uploads persist in `/var/lib/maintainerr`. Updates build first, stop `af-maintainerr` inside `installpackage-maintainerr`, back up the bundle, `data.tar.gz`, `state/`, and unit to `/var/backups/aetherflow-maintainerr.*`, verify `/api/health/ready`, attempt rollback on failure, and retain two successful backups (budget free disk for two `/var/lib/maintainerr` + `/opt/maintainerr` copies).
  - **`v4.0.3` non-quiesced rollback boundary**: Runner-level rollback (`PackageRuntimeSnapshot::restore`) exempts `af-maintainerr` alongside `shared-vhost` apps (`nextcloud`, `rutorrent`, `organizr`, apps sharing Apache2 virtual hosts) from pre-stop/rollback quiescence (`should_pre_stop_on_update`), swapping directories while `af-maintainerr` or shared `apache2`/PHP workers remain live, and (for Maintainerr only) snapshots `/usr/local/bin/af-systemd-sandbox` (AetherFlow's unit sandbox helper) via `runtime_targets.rs`. Restart `af-maintainerr` (or `apache2`) if a rollback swaps live files.
- Ordinary uninstall removes the service and application bundle while retaining the service account, `/var/lib/maintainerr`, and upgrade backups. Explicit purge (`DELETE_DATA=true`) removes the service account, `/var/lib/maintainerr`, and `/var/backups/aetherflow-maintainerr*` backups.
- **Review cleanup rules carefully:** Maintainerr can delete media through connected services.

### Listenarr

- **Listenarr** ([Listenarrs/Listenarr](https://github.com/Listenarrs/Listenarr)) tracks official GitHub prereleases (`update_channel: "prerelease"`, scoped strictly to Listenarr) because upstream currently publishes prereleases only and has zero stable releases. If upstream publishes a stable release in the future, standard SemVer precedence prefers it over a same-version prerelease.
- **Linux x64 (`amd64`) only:** upstream currently provides `linux-x64.zip` archives only and zero Linux ARM64 assets. On ARM64 or other non-x64 hosts, install, update discovery, and dispatch fail early with an actionable architecture error before making host changes.
- Standard or pinned updates verify the official `Listenarrs/Listenarr` asset URL and SHA-256 digest before extracting `Listenarr.Api`, and inspect `/opt/Listenarr/.af-version` without running the server binary (`sudo af package update listenarr --target-version <ver>` passes `expected_target_version` in the runner request).
  - For a pinned fresh install via `af-runner`, run `sudo env AF_TARGET_VERSION=<ver> af package install listenarr` (`af package install` reads `AF_TARGET_VERSION` despite having no `--target-version` flag). Direct root `bash /opt/AetherFlow/current/packages/package/install/installpackage-listenarr` bypasses `af-runner` locks, quiescence, and `app_ingress_configs` (`AF_PACKAGE_ACTION` defaults to `install`; optional `AF_APP_PORT`) — avoid it during active UI/CLI jobs and reconcile **Services** / **External access** if overriding ports or ingress.
- Listenarr stores its runtime database, `appsettings.json`, and keys under `/var/lib/listenarr/config`, mounted onto the real directory `/opt/Listenarr/config` via systemd `BindPaths=/var/lib/listenarr/config:/opt/Listenarr/config` (not a symlink, because Listenarr >= v1.10.6 rejects symlinks outside its content root). Updates and reinstalls preserve configured port, bind address, and custom service `Environment=` lines and safely migrate legacy `/opt/Listenarr/config` directories with rollback protection. Ordinary uninstall retains `/var/lib/listenarr`; explicit `DELETE_DATA=true` purges it.

### Silo Server

- **Silo Server** ([siloserver.org](https://siloserver.org/), [Silo-Server/silo-server](https://github.com/Silo-Server/silo-server)) is a pre-release Go + React 19 media server deployed natively under `af-silo.service` on Linux `amd64` and `arm64`. **Requires `libvips >= 8.13`** (available on Debian 13+ and Ubuntu 24.04+). The installer extracts only `/usr/local/bin/silo` from the official multi-platform GHCR OCI image (`ghcr.io/silo-server/silo-server`) after verifying the OCI manifest, config, architecture, and layer SHA-256 digests, checks runtime linkage with `ldd -r`, and records the exact 40-character commit revision in `/opt/silo/.af-version`. Update discovery queries GHCR `latest` so updates are only advertised when a matching platform image is published.
- **PostgreSQL + `pgvector` (>= 0.7.0) & Redis**: Silo stores its catalog in a dedicated `af_silo` PostgreSQL database (with `POSTGRES_TUNE=off` so shared AetherFlow PostgreSQL settings are untouched) and uses local Redis DB `2` (`redis://127.0.0.1:6379/2`). If the host distribution lacks `pgvector >= 0.7.0` (required for Silo's `halfvec` indexes), the installer automatically configures the official PGDG APT repository (after verifying its pinned signing-key SHA-256) with strict APT pinning (`/etc/apt/preferences.d/aetherflow-silo-pgdg.pref`, priority 100 default, 500 only for `postgresql-<major>-pgvector` and `postgresql-client-<major>`) so the shared PostgreSQL cluster is never upgraded to a new major version.
- **Zero-conflict Jellyfin & Audiobookshelf coexistence**: Silo's web UI listens on port **8090** (or AetherFlow's allocated fallback port), while its Jellyfin-compatible and Audiobookshelf-compatible endpoints default to non-conflicting ports **8091** (`JF_PORT`) and **13379** (`ABS_PORT`) — reserving `8096` for Jellyfin, `8097` for Emby, and `13378` for Audiobookshelf across both the installer and AetherFlow's port allocator. FFmpeg reuses `/usr/lib/jellyfin-ffmpeg/ffmpeg` when Jellyfin is already installed, shares `/etc/apt/sources.list.d/jellyfin.sources` cleanly, marks `jellyfin-ffmpeg*` manual, and `removepackage-jellyfin` keeps `jellyfin-ffmpeg*` and the shared repo intact while Silo is installed. Silo's optional runtime Jellyfin Web UI builder (`compat-web install`) requires `git`, Node.js >= 24, and `npm` if enabled by the operator.
- **Storage, secrets & backup**: Persistent transcode, download-artifact, and artwork paths are pinned to `/var/cache/silo/transcode`, `/var/lib/silo/downloads`, and `/var/lib/silo/artwork` (keeping them out of `PrivateTmp=yes` tmpfs). `SECRET_KEY` and `SILO_DB_PASSWORD` are generated once in `/etc/silo/silo.env` (`0640`, `root:silo`) and preserved across updates and ordinary uninstalls. Back up `/etc/silo/silo.env` separately from database dumps (`SECRET_KEY` is required to decrypt stored credentials). Explicit purge (`DELETE_DATA=true`) terminates active sessions (`DROP DATABASE ... WITH (FORCE)`), flushes Redis DB 2, and removes `/var/lib/silo`, `/var/cache/silo`, `/etc/silo`, `/var/backups/aetherflow-silo.*`, and the `silo` service account.

### Jellyfin and Emby

- **Jellyfin** listens on `127.0.0.1:8096` (or AetherFlow's allocated port) and is reached through Apache. Installs, updates and repairs set this in `/etc/jellyfin/network.xml` only when `<LocalNetworkAddresses>` is missing or empty, which Jellyfin treats as "every interface". If apps on your LAN connected straight to port `8096`, point them at the Apache address (`https://jellyfin.<baseDomain>`, once you turn on **External access** for Jellyfin; it is off by default), or choose the bind addresses yourself.
- To choose your own addresses, set **Bind to local network address** under Jellyfin's **Networking** settings (or `<LocalNetworkAddresses>` in `network.xml`) and restart Jellyfin. Updates never change an address you set, including `0.0.0.0`. Keep `127.0.0.1` in the list next to a LAN address, because Apache and AetherFlow's health checks connect through it.
- **Emby** always listens on every interface (`http://+:8097/`) and has no setting to change that. Keep port `8097` closed in the host firewall and use Emby through Apache.

### McHub

- **McHub** ([McEveritts/McHub](https://github.com/McEveritts/McHub)) is a self-hosted community hub for the people who use your Jellyfin server: members sign in with their Jellyfin accounts, pick up Continue Watching, request titles through Seerr, chat, and report playback problems. The installer downloads the upstream Linux `x86_64`/`aarch64` release after fail-closed SHA-256 verification and stages the server binary and its prebuilt web app in `/opt/mchub` (version receipt `/opt/mchub/.af-version`) under hardened `af-mchub.service` (`User=mchub`, `NoNewPrivileges=yes`, `ProtectSystem=strict`, `MemoryDenyWriteExecute=yes`, `CapabilityBoundingSet=`).
- Listens on loopback `127.0.0.1:8099` by default (`AF_APP_PORT`, or AetherFlow's allocated fallback port; McHub's upstream default `8080` would collide with the AetherFlow API). **Open app** and readiness checks target `/api/hub/ready`.
- Configuration lives in `/etc/mchub/mchub.env` (`0640 root:mchub`). The installer finds a local Jellyfin (port and base URL from `/etc/jellyfin/network.xml`) and Jellyseerr/Seerr and fills in `JELLYFIN_URL` and `JELLYSEERR_URL`; with no local Jellyfin, set `JELLYFIN_URL` yourself and run `sudo systemctl restart af-mchub`. When a base domain is configured, `MCHUB_PUBLIC_URL` and `JELLYFIN_PUBLIC_URL` default to `https://mchub.<baseDomain>` and `https://jellyfin.<baseDomain>`. McHub trusts forwarded headers only from the local Apache proxy (`MCHUB_TRUSTED_PROXIES=127.0.0.0/8,::1/128`).
- Optional settings you add yourself are kept across updates: `JELLYFIN_API_KEY` (playback diagnostics and the live Admin Pulse) and `SONARR_URL`/`SONARR_API_KEY`/`RADARR_URL`/`RADARR_API_KEY` (the Coming Soon strip). To set URLs at install time instead, pass `AF_MCHUB_PUBLIC_URL`, `AF_MCHUB_JELLYFIN_URL`, `AF_MCHUB_JELLYFIN_PUBLIC_URL`, or `AF_MCHUB_JELLYSEERR_URL`. External HTTPS access (`mchub.<baseDomain>`) remains opt-in (`external_access_enabled=0` by default).
- Updates keep your settings, custom bind hosts (including IPv6 `[::1]`), the community database and uploads in `/var/lib/mchub`, and roll back the binary, settings and database if the new release fails its readiness check. Ordinary uninstall keeps `/etc/mchub`, `/var/lib/mchub`, and the `mchub` user; explicit purge (`DELETE_DATA=true`) removes them and rollback backups without touching Jellyfin or Seerr.

### Gitea Pages

- **Gitea Pages** ([deadnews/gitea-pages](https://github.com/deadnews/gitea-pages)) deploys the upstream static Go binary for Linux `amd64` and `arm64` after fail-closed SHA-256 verification, staging `/opt/gitea-pages/gitea-pages` with version receipt `/opt/gitea-pages/.af-version` under hardened `af-gitea-pages.service` (`User=gitea-pages`, `NoNewPrivileges=yes`, `ProtectSystem=strict`, `MemoryDenyWriteExecute=yes`, `CapabilityBoundingSet=`).
- Listens on loopback `127.0.0.1:3003` by default (`AF_APP_PORT`, or AetherFlow's allocated fallback port); **Open app** and readiness checks target `/health`.
- Configuration lives in `/etc/gitea-pages/gitea-pages.env` (`0640 root:gitea-pages`): `GITEA_PAGES_SERVER` (auto-detects local Gitea's `[server] HTTP_PORT` from `/etc/gitea/app.ini`, defaulting to `http://127.0.0.1:3002`), `GITEA_PAGES_TOKEN`, `GITEA_PAGES_BRANCH` (default `gh-pages`), and `GITEA_PAGES_ADDR`.
- **Token security:** Fresh installs write a non-functional placeholder (`replace-with-gitea-read-repository-token`) and never auto-mint a Gitea admin token. Provision a dedicated least-privilege Gitea/Forgejo user token with `read:repository` scope covering only the repositories you intend to publish, set `GITEA_PAGES_TOKEN` in `/etc/gitea-pages/gitea-pages.env`, and run `sudo systemctl restart af-gitea-pages` — because the pages branch of every repository readable by that token is served unauthenticated. External HTTPS access (`<app>.<baseDomain>`) remains opt-in (`external_access_enabled=0` by default).
- Updates and reinstalls preserve `GITEA_PAGES_SERVER`, `GITEA_PAGES_TOKEN`, `GITEA_PAGES_BRANCH`, and custom bind hosts (including IPv6 `[::1]`). Ordinary uninstall retains `/etc/gitea-pages`, `/var/lib/gitea-pages`, and the `gitea-pages` user; explicit purge (`DELETE_DATA=true`) removes them and rollback backups without touching `/etc/gitea` or `/var/lib/gitea`.

### Dispatcharr

- Dispatcharr stores application state in dedicated, ownership-marked storage at `/var/lib/dispatcharr` (identified by `/var/lib/dispatcharr/.aetherflow-data-owner`, `root:root` mode `0600`, containing `aetherflow-dispatcharr-data-v1:/var/lib/dispatcharr`) and wires `/data` exclusively to that store. If the host already has a real or shared `/data` directory or unmarked legacy storage, AetherFlow refuses automatic adoption during install or update — back up and move the existing directory aside, let the installer initialize `/var/lib/dispatcharr` and its ownership marker, and then copy your data into `/var/lib/dispatcharr`.
- Ordinary uninstall retains `/var/lib/dispatcharr` and its `/data` compatibility path; explicit purge refuses ambiguous unmarked ownership and retains the data and credentials.

### Rclone

- `rclone-vfs.service` mounts the remote named `remote` at `/mnt/remote` and runs as the account `rclone`. Files in the mount still show as `root:root` with modes `755` and `644`, so other apps use it as before.
- Installs made before this change mounted it as `root`. The first update or **Repair** switches the account and carries over files that still wait for their upload.
- If the remote uses a folder or key file on this server that `rclone` can't use, that update stops before it changes anything, even if the mount isn't running at the time. A running mount keeps working as before. The message names each path and gives the command to run as root:
  - For a folder, `setfacl` adds access for `rclone` only. Owners stay as they are. The command covers the named folders and everything in them. If one of them also holds files that must stay private for another program, such as SSH keys or a PostgreSQL database, point the remote at a narrower folder instead, because those programs may refuse files with an extra entry.
  - For a key file, `rclone` gets its own copy in `/etc/rclone`. Your key stays as it is. Removing Rclone and its data deletes the copy.
- New files in a local folder belong to `rclone` on the disk. Before, they belonged to `root`.
- The mount needs `user_allow_other` in `/etc/fuse.conf`. The installer adds it if it's missing and takes back only its own line on removal. The setting applies to the whole server: any account may then share its own FUSE mounts with other accounts.
- Removing Rclone with its data keeps files that were never uploaded in `/var/cache/rclone-vfs`.

### Autoscan

- Autoscan's **Open app** link opens its health endpoint. Configure media targets and webhook senders (such as Sonarr or Radarr Connect) after installation.
- Optional mount-anchor files (regular files checked by Autoscan to verify storage mounts before scanning) must be regular files. If a retained host configuration specifies a custom port, either reuse that port during reinstall or update the configuration before assigning a different port.

### Mopidy

- Installs `mopidy`, `mopidy-mpd`, and `mopidy-local` from the official [apt.mopidy.com](https://apt.mopidy.com) repository on Debian 13 (Mopidy 4). The signing key `/etc/apt/keyrings/mopidy-archive-keyring.gpg` is SHA-256 pinned. Ubuntu and other Debian releases use the distribution archive (Ubuntu needs `universe`). The receipt in `/etc/mopidy/.af-version` records the installed `mopidy` version.
- Runs as the vendor `mopidy.service` (user `mopidy`, group `audio`). AetherFlow adds a `Restart=on-failure` drop-in. The HTTP/JSON-RPC API listens on `127.0.0.1:6680` (or the allocated port) and **Open app** lands on `/mopidy/`. Mopidy has no login, so it is routed through the Rust Subdomain Gateway and needs an administrator session.
- Mopidy-MPD listens on `127.0.0.1:6600` (or the first free port in `6600`–`6699`). Point an MPD client (ncmpcpp, M.A.L.P., Cantata) at it over SSH or a VPN. To expose MPD on the LAN, set `[mpd] hostname` and a `password` in `/etc/mopidy/mopidy.conf` and restart `mopidy.service`.
- Music is read from `/srv/music` by default (`[local] media_dir`, also the `[file] media_dirs` browse root). The directory must be readable by the `mopidy` user. `af-mopidy-scan.timer` rescans the library daily, and the installer starts one scan after install. Run `sudo systemctl start af-mopidy-scan.service` after adding music.
- No web client is bundled, because the popular Iris client does not support Mopidy 4 yet. Control playback from an MPD client, or install a Mopidy 4 compatible web extension yourself. Mopidy starts without an audio device; local playback needs ALSA or PulseAudio access (the sandbox keeps `/dev/snd` reachable). Set `[audio] output` for streaming outputs such as Icecast or Snapcast.
- AetherFlow keeps your edits to `/etc/mopidy/mopidy.conf` across updates and reinstalls, and rewrites only the HTTP port and bind address. Other managed keys are set only when missing. Ordinary uninstall keeps the configuration, library database, and playlists in `/var/lib/mopidy`. Explicit purge removes `/etc/mopidy`, `/var/lib/mopidy`, `/var/cache/mopidy`, and the `mopidy` account. Music in the media directory is never deleted.

### UpSnap

- Installs the static Linux `upsnap` binary with embedded SvelteKit UI (`amd64` or `arm64`) from `seriousm4x/UpSnap` GitHub Releases, verified fail-closed via GitHub release asset SHA-256 digest / `checksums.txt`. Supports both **Stable** and **Nightly (beta)** (`-beta.N` SemVer pre-releases) update channels. The version receipt lives at `/opt/upsnap/.af-version`.
- Runs as `af-upsnap.service` under dedicated unprivileged user `upsnap` with `WorkingDirectory=/var/lib/upsnap`, `HOME=/var/lib/upsnap`, and a per-unit `af-systemd-sandbox` exception granting `CapabilityBoundingSet=CAP_NET_RAW`, `AmbientCapabilities=CAP_NET_RAW`, and `AF_PACKET` for privileged ICMP ping and `nmap` LAN discovery while keeping `NoNewPrivileges=yes` and `ProtectSystem=strict`.
- Binds `127.0.0.1:8100` (or `AF_APP_PORT`) via `UPSNAP_HTTP_LISTEN` in `/etc/upsnap/upsnap.env` (`0640 root:upsnap`). **Open app** lands on `/` and readiness probes `/api/health`. PocketBase realtime updates use Server-Sent Events (`GET /api/realtime`).
- Fresh installs run `upsnap migrate up --dir=/var/lib/upsnap/pb_data` and seed an initial PocketBase `_superusers` account (`<master_user>@<base_domain>` or `<master_user>@aetherflow.local`, overrideable via `AF_UPSNAP_ADMIN_EMAIL`) directly in SQLite using a bcrypt hash generated over stdin (keeping credentials off `/proc/<pid>/cmdline`; falls back to `derive_app_password upsnap` if password byte length is outside 10–72 bytes).
- Configuration lives in `/etc/upsnap/upsnap.env` (extra variables are preserved across updates; leave `UPSNAP_INTERVAL`, `UPSNAP_SCAN_RANGE`, and `UPSNAP_WEBSITE_TITLE` unset unless you want them to overwrite UI settings on restart). PocketBase SQLite data lives in `/var/lib/upsnap/pb_data` and is snapshotted before updates for automatic rollback on migration or readiness failure.
- Ordinary uninstall stops and removes `af-upsnap.service` and `/opt/upsnap` while retaining `/var/lib/upsnap` and `/etc/upsnap`. Explicit purge (`DELETE_DATA=true`) removes `/var/lib/upsnap`, `/etc/upsnap`, archive backups, and the `upsnap` user.

### Stash

- Installs the official static Linux binary (`stash-linux` on `amd64`, `stash-linux-arm64v8` on `arm64`) from [stashapp/stash](https://github.com/stashapp/stash/releases) into `/opt/stash/stash`, verified fail-closed against the GitHub Releases API SHA-256 asset digest (never relying on upstream's SHA-1-only `CHECKSUMS_SHA1`), alongside distribution `ffmpeg`/`ffprobe`. The receipt in `/opt/stash/.af-version` records the installed version.
- Runs as `af-stash.service` under the dedicated `stash` system user with `ProtectSystem=strict` and `ReadWritePaths=/var/lib/stash` (plus optional media mounts via the production `go` sandbox). Listens on `127.0.0.1:9999` (or the allocated port), configured via `/etc/stash/stash.env` (`STASH_HOST`, `STASH_PORT`, `STASH_CONFIG_FILE`) and `/var/lib/stash/config.yml`; **Open app** lands on `/` with health checks on `/healthz`.
- First-run admin login is pre-seeded non-interactively in `/var/lib/stash/config.yml` using the AetherFlow master username and a bcrypt hash of the master password (falling back to a derived password via `derive_app_password stash` only if the master password exceeds bcrypt's 72-byte limit), together with generated `jwt_secret_key` and `session_store_key` secrets. This skips the `/setup` wizard and prevents Stash's public-IP HTTP 403 block behind Apache. Leave `ffmpeg_path` and `ffprobe_path` unset so Stash resolves `/usr/bin/ffmpeg` and `/usr/bin/ffprobe` from `PATH`.
- Mutable state and UI-managed settings live under `/var/lib/stash` (`config.yml`, `stash-go.sqlite`, `blobs`, `generated`, `cache`, `metadata`, `plugins`, `scrapers`, `backups`). Media library directories you add in Stash must be readable by the `stash` user.
- Updates merge `/var/lib/stash/config.yml` without overwriting operator settings or credentials, stop `af-stash.service` to back up `stash-go.sqlite` (`-wal`/`-shm`), and automatically log in over loopback to run Stash's GraphQL `migrate` mutation whenever a release bumps the database schema (`NEEDS_MIGRATION` → `OK`), rolling back both binary and database if migration or readiness fails. If you change your Stash password in the UI, configure an `api_key` in `/var/lib/stash/config.yml` (or pass `AF_STASH_ADMIN_PASSWORD`) so future schema-bumping updates can authenticate automatically.
- Tracks stable releases only (`latest_develop` is an overwritten rolling tag). Ordinary uninstall removes `/opt/stash` and `af-stash.service` while keeping `/var/lib/stash` and `/etc/stash`; explicit purge (`DELETE_DATA=true`) removes `/var/lib/stash`, `/etc/stash`, rollback backups, and the `stash` system user.

### Mylar3

- **Mylar3** ([MylarComics/mylar3](https://github.com/MylarComics/mylar3)) clones the verified Git release tag (`stable`) or `nightly` branch commit (`git_stage_exact_revision`), strips `.git` while preserving `.LAST_RELEASE`, `requirements.txt`, and `ascii_logo.nfo`, and installs hash-pinned Python dependencies into `/opt/mylar3/.venv` (keeping `pip` in the virtualenv as required by `Mylar.py`; version receipt `/opt/mylar3/.af-version`). Runs under hardened `af-mylar3.service` (`User=mylar3`, `ProtectSystem=strict`, `NoNewPrivileges=yes`, `CapabilityBoundingSet=`, `sandbox_profile: python`) with the built-in self-updater disabled.
- Listens on loopback `127.0.0.1:8092` by default (`AF_APP_PORT`, or AetherFlow's allocated fallback port; upstream `8090` collides with Silo Server). **Open app** targets `/`; readiness checks target `/auth/login`.
- **Authentication & configuration:** Configuration lives in `/etc/mylar3/config.ini` (`0600 mylar3:mylar3`) and SQLite state/logs/ComicTagger settings (`HOME=/var/lib/mylar3`) live in `/var/lib/mylar3`. Fresh installs enable forms authentication (`[Interface] authentication = 2`) seeded with AetherFlow's master credentials and pre-generate a 32-character `[API] api_key` for Prowlarr/download client integration (Mylar3 encrypts both in `config.ini` on first start). Configure your ComicVine API key in the web UI after installation.
- **RAR/CBR archives:** Installs `unrar-free` and `unar` from Debian/Ubuntu main repositories and attempts non-free `unrar` when available. On minimal Debian hosts without the `non-free` archive enabled, RAR5 `.cbr` archives require enabling Debian `non-free` and installing `unrar`.
- **Channels & lifecycle:** Supports **Stable** (tagged releases) and **Nightly** (`nightly` branch commits). Updates snapshot `/var/lib/mylar3`, `/etc/mylar3`, and `/opt/mylar3` before activation, preserve credentials, API key, database, and custom bind hosts, and roll back on readiness failure. Ordinary uninstall removes `/opt/mylar3` and the unit while keeping `/etc/mylar3`, `/var/lib/mylar3`, and the `mylar3` account; explicit purge (`DELETE_DATA=true`) removes them and rollback backups without touching external comic libraries.

### Trilium Notes

- Installs the official Linux server release tarball (`TriliumNotes-Server-v<ver>-linux-{x64,arm64}.tar.xz`, which bundles its own Node.js 24 runtime and portable `better-sqlite3` addon) from [TriliumNext/Trilium](https://github.com/TriliumNext/Trilium) after fail-closed SHA-256 verification against the GitHub release asset digest. Stable discovery filters out non-server `web-clipper-v*` tags and records the installed version in `/opt/trilium/.af-version`.
- Runs as hardened `af-trilium.service` (`User=trilium`, `ProtectSystem=strict`, `ReadWritePaths=/var/lib/trilium`, sandbox profile `node` without `MemoryDenyWriteExecute` for V8 JIT).
- Listens on loopback `127.0.0.1:8093` by default (avoiding the AetherFlow API port `8080`, configurable via `AF_APP_PORT`) with `trustedReverseProxy=loopback` in `/etc/trilium/config.ini`. **Open app** lands on `/` and readiness probes `/api/health-check`.
- On first install, AetherFlow initializes the knowledge base and sets the instance password non-interactively over loopback using your AetherFlow master password (falling back to a deterministic `derive_app_password trilium` secret only if the master password is shorter than 4 characters or contains leading/trailing whitespace) so the subdomain is never exposed unauthenticated. Gateway forward-auth is not required so desktop and mobile sync clients can connect directly.
- Configuration lives in `/etc/trilium/config.ini` and `/etc/trilium/trilium.env` (`0640 root:trilium`), and the SQLite knowledge base, session secret, and automatic backups live in `/var/lib/trilium`. Updates snapshot `/var/lib/trilium` alongside `/opt/trilium` so a failed migration rolls back cleanly, preserve operator edits in `/etc/trilium/config.ini` (synchronizing `[Network]` `host` and `port`), and retain an existing database and password.
- Stable channel only (upstream's rolling `nightly` tag overwrites unversioned daily builds and database schema migrations are one-way). Ordinary uninstall removes `/opt/trilium` and `af-trilium.service` while retaining `/var/lib/trilium`, `/etc/trilium`, and the `trilium` user; explicit purge (`DELETE_DATA=true`) removes them and rollback backups.

### GitLab

- Installs **GitLab Community Edition** from GitLab's own signed APT repository. The package brings its own PostgreSQL, Redis and NGINX, supervised by `gitlab-runsvdir.service`; none of it touches the databases other apps use. It supports Debian 13 and Ubuntu 24.04/26.04 on `amd64` and `arm64`.
- **Size it first.** GitLab needs at least 4 GB of memory including swap (8 GB of RAM is recommended) and about 8 GB of free disk. The first install downloads about 1 GB and takes several minutes. The installer stops before changing anything if the server is too small.
- **Signing in:** the username is `root` and the password is your AetherFlow password. GitLab rejects passwords that are short, common or contain words such as `gitlab` or `root`. In that case it keeps its generated one, which the installer saves in `/opt/AetherFlow/logs/gitlab_credentials.txt` (readable by root only). New sign-ups are turned off. Turn them on under **Admin > Settings > General**.
- **Address:** GitLab builds its links and clone URLs from `https://gitlab.<base domain>` and only accepts sign-ins there. If you add or change the base domain later, run **Repair** so GitLab picks it up. Without a base domain it answers on `http://127.0.0.1:<port>` only (default port `8470`).
- **Git over SSH** goes through the server's own SSH service as the `git` user. If `sshd_config` limits logins with `AllowUsers` or `AllowGroups`, add `git`.
- **Settings:** `/etc/gitlab/gitlab.rb` starts with a block AetherFlow rewrites. Everything below it is yours, and a setting placed there overrides the block. Run `sudo gitlab-ctl reconfigure` after a change. SMTP is not set up, so GitLab can't send email until you add it. Bundled Prometheus monitoring, the Kubernetes agent server, Pages and the container registry are off to save memory.
- **Updating:** GitLab can't skip certain versions (every x.2, x.5, x.8 and x.11), so an update from an old version installs those in between, one at a time. GitLab has to be running, because it backs up its database before each step. It also has to finish background work from the previous upgrade before the next one starts. If that takes too long, the update stops with a message and leaves GitLab running on the version it reached. Start the update again to continue.
- **There is no way back to an older version.** GitLab's database only migrates forward, so AetherFlow never downgrades it, even when an update fails. The backups GitLab makes before upgrades are in `/var/opt/gitlab/backups`. They contain the database only and are not deleted automatically. Set `gitlab_rails['backup_keep_time']` to limit them, and use `sudo gitlab-backup create` for a full backup that includes repositories.
- AetherFlow holds the `gitlab-ce` package, so `apt upgrade` leaves it alone. Update GitLab from the Marketplace.
- The page can show error 502 for a minute or two after a restart while GitLab loads.
- Uninstalling keeps repositories (`/var/opt/gitlab`), settings and encryption keys (`/etc/gitlab`) and logs. Installing again returns to the same version with everything in place. A purge (`DELETE_DATA=true`) deletes all of it, including the backups.
- AetherFlow won't take over a GitLab it didn't install.

### TailRemote

- **TailRemote** ([LewisOrton/tailremote](https://github.com/LewisOrton/tailremote), AGPL-3.0) streams a desktop on the server to a web browser. Video and input go peer-to-peer over WebRTC inside your tailnet. AetherFlow runs it with a headless [Sway](https://swaywm.org/) desktop and the `foot` terminal under `af-tailremote.service`, as the unprivileged `tailremote` account (home `/var/lib/tailremote`, no `sudo`).
- **Before you install:** install the **Tailscale** app and sign this server in. In the Tailscale admin console, turn on **MagicDNS** and **HTTPS Certificates** (DNS page). TailRemote supports Debian 13+ and Ubuntu 24.04+ on `amd64` and `arm64`, because its packages need glibc 2.38. It also needs a software H.264 encoder from APT (`libx264` or OpenH264); on Ubuntu that comes from the `universe` component. The installer checks all of this and stops before changing anything if something is missing.
- **Opening it:** go to `https://<this server>.<your tailnet>.ts.net:7443` from a device on your tailnet. The installer prints the exact address when it finishes. There is no **Open app** button and no `tailremote.<base domain>` site. TailRemote only accepts connections that `tailscale serve` relays from a tailnet address, so Apache can't publish it. AetherFlow doesn't publish it on the internet, and TailRemote refuses Tailscale Funnel traffic. The first time this tailnet uses Serve, the admin console may ask you to allow it. The installer waits up to a minute for that.
- **Who can get in:** TailRemote has no password. Anyone who can reach port `7443` on this server through the tailnet gets the desktop, including a terminal running as `tailremote`. Limit that with Tailscale grants or ACLs: a viewer needs `tcp:7443` and UDP (for WebRTC) to this server. The terminal runs on the server itself, so whoever opens the desktop can also reach every app that listens only on `127.0.0.1`, including apps that rely on Apache for their sign-in.
- **Direct Network is blocked:** this switch in TailRemote's own panel would open a second address outside Tailscale. AetherFlow lets TailRemote listen only on its own local port, so the switch shows an error and opens nothing. This needs Linux 6.7 or newer, which Debian 13 and Ubuntu 24.04 have.
- **The desktop:** a 1920×1080 Sway session without X11 apps. **Super+Enter** or **Ctrl+Alt+T** opens a terminal (browsers often keep the Super key for themselves), **Super+Shift+Q** closes a window, **Super+1** to **Super+4** switch workspaces and **Super+F** toggles full screen. AetherFlow replaces `/etc/tailremote/sway.conf` on every update. Put your own Sway settings in `/var/lib/tailremote/.config/sway/config.d/*.conf`. To add programs, install them as root with `apt`. There is no audio. Video is encoded in software. TailRemote can use VA-API on Intel and AMD GPUs if you install the driver yourself (`intel-media-va-driver` or `mesa-va-drivers`); the account is already in the `video` and `render` groups. AetherFlow hasn't tested hardware encoding.
- **Ports:** TailRemote listens on `127.0.0.1:7442`, and `tailscale serve` publishes it on tailnet port `7443`. To use other ports, set `AF_TAILREMOTE_PORT` and `AF_TAILREMOTE_HTTPS_PORT` for the install. The installer refuses a tailnet port that `tailscale serve` already uses for something else, and moves its own handler when you change ports. AetherFlow's port allocation doesn't know about port `7442`.
- **Updating:** update TailRemote from the Marketplace. It installs upstream's `.deb` from GitHub and checks its published SHA-256 digest. It never downgrades unless you set `AF_ALLOW_DOWNGRADE=1`. TailRemote's own **Update** button can't install anything, because the desktop account has no `sudo`. TailRemote still asks `updates.tailremote.com` whether there is a new version, and the viewer page loads its translations from `dl.tailremote.com`. There is no Nightly channel. A failed install or update rolls back and removes any `tailscale serve` handler it added. If AetherFlow undoes an install that had already finished, the handler stays behind with nothing listening. The next install takes it over, or you can remove it with `sudo tailscale serve --https=7443 off`.
- **Removing:** uninstalling stops the service and everything else that still runs as `tailremote`. It also removes the `tailscale serve` handler, but only while that handler still points at TailRemote. If Tailscale isn't running, the job log shows the command that removes it later. It keeps `/var/lib/tailremote`, `/etc/tailremote` and the `tailremote` account. Sway, `foot` and the encoder stay installed, because other software may use them. A purge (`DELETE_DATA=true`) also deletes the home, the settings and the account.
- Logs: `journalctl -u af-tailremote`.

### Mesh VPN & Subnet Routing

- **Tailscale** installs the upstream `tailscale` package and `tailscaled.service` from `pkgs.tailscale.com` (verified via `/etc/apt/keyrings/tailscale-archive-keyring.gpg`) and enables IPv4/IPv6 forwarding (`/etc/sysctl.d/99-tailscale.conf`). Authenticate after install via **Network → Tailscale Mesh VPN → Up / interactive login** or `sudo tailscale login --auth-key=file:<0600-key-file>`.
  - `AF_TAILSCALE_AUTHKEY` / `TAILSCALE_AUTHKEY` applies only when configured on `aetherflow-runner.service` (remove one-time auth keys from the unit environment afterward) or passed directly as root (`sudo env AF_TAILSCALE_AUTHKEY=<key> bash /opt/AetherFlow/current/packages/package/install/installpackage-tailscale`, which bypasses `af-runner` locks/quiescence/`app_ingress_configs`; `af package install` omits `AF_TAILSCALE_AUTHKEY` and arbitrary caller env vars — only `AF_TARGET_VERSION` and, for `rclone`, `RCLONE_API_PORT` are forwarded). See [Network: WireGuard & Tailscale](./network-vpn.md).

### Outline VPN

AetherFlow runs the Outline server as `af-outlinevpn.service`. Marketplace updates track the upstream server releases. The installer downloads the matching Shadowbox image from Quay, checks the platform and release label, verifies the configuration and layer digests, and installs the server and its bundled binaries without Docker. Outline 1.12.3 provides a Linux amd64 image. If the server keeps exiting at startup, the install stops after three automatic restarts and `/var/log/aetherflow/install-outlinevpn.log` ends with the service's recent output. [Outline server releases](https://github.com/OutlineFoundation/outline-server/releases)

**Management options.** Local administrators can create, rename, set 30-day data limits (in decimal GB, matching Outline Manager) on, reveal, and revoke access keys directly on **Network → Outline** in AetherFlow’s web dashboard (with one-time `ss://` QR and copy handoff, audited reveals, and local-only access that is never delegated to peers). Service start/stop/restart controls remain on the **Outline VPN** card in **Services**. You can also manage the server with the official Outline Manager desktop app for Linux, macOS and Windows: open **Outline Manager access** on **Network → Outline** (or **More actions → Outline Manager access** on the **Outline VPN** card in **Services**) and select **Copy Manager config**. Then choose **Set up Outline anywhere** in the desktop app and paste it. **Show config** displays the same JSON if your browser blocks clipboard access, for example over plain HTTP. Only local administrators see these controls. AetherFlow records each reveal in the audit log, and peer servers can’t retrieve the config. From a shell, `sudo cat /etc/outlinevpn/manager-config.json` prints the same JSON. It grants administrative access, so give clients only their individual access URLs. [Outline Manager](https://getoutline.org/get-started/)

**From the server CLI**, use the helper installed with the package. It connects over loopback and verifies the certificate fingerprint before sending the management credential.

```bash
sudo /opt/outlinevpn/bin/outlinectl server
sudo /opt/outlinevpn/bin/outlinectl list            # IDs and names
sudo /opt/outlinevpn/bin/outlinectl create          # prints the new private access URL
sudo /opt/outlinevpn/bin/outlinectl rename 0 laptop
sudo /opt/outlinevpn/bin/outlinectl show 0          # prints an existing private access URL
```

Use an ID from `list` in place of `0`. To revoke one key, run `sudo /opt/outlinevpn/bin/outlinectl revoke ID` with its ID.

A fresh install creates the first key. Running **Update** or **Reinstall** in Marketplace configures the service again, restores the CLI and regenerates the root-only Manager JSON from the retained identity. Existing keys, names, limits and the TLS identity survive. The CLI equivalents are `sudo af package update outlinevpn` and `sudo af package reinstall outlinevpn`. An ordinary uninstall retains `/etc/outlinevpn` and `/var/lib/outlinevpn`. An explicit purge removes both and the package’s rollback backups.

By default, the installer opens the configured access-key port (**28442/TCP and UDP** by default, or the overridden/retained port) on an active host firewall (UFW or the iptables/ip6tables fallback) tagged `AetherFlow: outlinevpn`, updates/closes old tagged rules when the port changes, and removes only `AetherFlow: outlinevpn` rules on uninstall. Management API port **28441/TCP** stays **closed by default** because local administration uses `outlinectl` over `127.0.0.1` and **Network → Outline**. To allow remote access for the Outline Manager desktop app, explicitly opt in with `AF_OUTLINEVPN_EXPOSE_API=1` (persisted in `/etc/outlinevpn/outlinevpn.env` across updates; pass `AF_OUTLINEVPN_EXPOSE_API=0` on reinstall to close it again) or add a source-restricted firewall rule for the Manager's address. Metrics start at loopback port 28450. For a direct installer invocation, `AF_OUTLINEVPN_API_PORT`, `AF_OUTLINEVPN_KEYS_PORT`, `AF_OUTLINEVPN_EXPOSE_API`, and `AF_OUTLINEVPN_HOSTNAME` override the defaults. Changing the API port requires importing the refreshed Manager JSON.

### Host Firewall Ports for Direct-Client Packages

AetherFlow's bootstrap firewall defaults to deny incoming (allowing SSH, `80/tcp`, and `443/tcp`). Marketplace packages that serve a public non-HTTP port directly to external clients use the shared firewall helper (`packages/lib/firewall.sh`, and `DeclarativeStep::SyncFirewallPorts` in the opt-in Rust executor) to manage tagged rules (`AetherFlow: <package>`) on active UFW (IPv4 + IPv6) or the iptables/ip6tables fallback (before any catch-all rule, persisted to `/etc/iptables/rules.v4` and `rules.v6`). When no firewall is active, the helper logs that and does nothing; it never resets or enables UFW and never changes default policies. Removal deletes only rules carrying that package's tag.

| Package | Firewall ports opened on install | Notes |
| :--- | :--- | :--- |
| **Outline VPN** (`outlinevpn`) | `28442/tcp`, `28442/udp` (or configured `AF_OUTLINEVPN_KEYS_PORT` / retained `portForNewAccessKeys`) | `28441/tcp` (management API) stays closed by default; opt in with `AF_OUTLINEVPN_EXPOSE_API=1`. |
| **WireGuard** (`wireguard`) | `51820/udp` (or configured `AF_APP_PORT` / retained `ListenPort` in `/etc/wireguard/wg0.conf`) | Synced on port change; tagged rule removed by `removepackage-wireguard`. |
| **Quassel Core** (`quassel`) | `4242/tcp` (or configured `AF_APP_PORT` / `AF_QUASSEL_PORT`) | Managed in both the Bash installer/remover and the opt-in Rust declarative recipe. |

Packages reached through Apache (`znc`, VNC gateways, media servers, `*arr` apps), operate over SSH (`x2go`), use outbound NAT traversal (`tailscale`), restrict DNS to local/VPN/LAN addresses (`adguardhome`, `pihole`), or explicitly require operator-restricted access (`xrdp` on `3389/tcp`) do not open public firewall ports automatically.

### AdGuard Home

- **Safe DNS binding (never an open resolver):** AdGuard Home listens on port 53 on explicit local, VPN, and RFC1918 LAN addresses only — never `0.0.0.0` or a public IP:
  - `127.0.0.2` (always bound; avoids colliding with a host resolver on `127.0.0.1:53`), plus `127.0.0.1` only when nothing else listens on `127.0.0.1:53`.
  - The WireGuard server address from `/etc/wireguard/wg0.conf` (default `10.66.66.1`) when WireGuard is configured.
  - The host's Tailscale IPv4 (`tailscale ip -4`) when Tailscale is installed and up.
  - Optional RFC1918 LAN IPv4 addresses on non-VPN, non-container interfaces (so home servers keep LAN ad-blocking without exposing public addresses).
  - Updates and reinstalls preserve custom `dns.port` and `dns.bind_hosts`, but automatically migrate an insecure retained `0.0.0.0` / `::` default to the safe address list and log the migration.
- **Config schema validation:** Fresh installs write `schema_version: 29` in `AdGuardHome.yaml` (newer AdGuard Home releases migrate forward safely without double-wrapping list-form `bootstrap_dns`), reinstalls stamp retained configs missing `schema_version` with list-form `bootstrap_dns`, and `AdGuardHome --check-config` validates the file before starting the service.
- **Boot reliability:** The installer manages `/etc/sysctl.d/99-aetherflow-adguardhome.conf` (`net.ipv4.ip_nonlocal_bind=1`, removed on uninstall) and orders `adguardhome.service` `After=wg-quick@wg0.service tailscaled.service` so cold boots and restarts succeed even if a VPN interface comes up late.
- **Local Unbound coexistence & upstream forwarding:** Port-53 conflict checks are per address. When a local resolver such as Unbound listens on `127.0.0.1:53`, AdGuard Home stays on port `53` using `127.0.0.2` plus VPN/LAN addresses, leaves host `/etc/resolv.conf` and `systemd-resolved` untouched, sets `upstream_dns` to `127.0.0.1:53`, and sets public `bootstrap_dns` and `fallback_dns` (`1.1.1.1`, `9.9.9.9`) so AdGuard continues resolving if the local resolver stops. Host `systemd-resolved` handoff runs only on hosts where nothing occupies `127.0.0.1:53`.
- **VPN client integration:**
  - **WireGuard (`wg0`):** When AdGuard Home is active on port 53, `/etc/wireguard/client.conf` uses `DNS = 10.66.66.1` (synced in either install order; installing WireGuard after AdGuard also appends `10.66.66.1` to `dns.bind_hosts`). Removing AdGuard Home restores `DNS = 1.1.1.1, 9.9.9.9`. Devices that already imported an older profile must re-import `/etc/wireguard/client.conf` or edit their DNS line.
  - **Outline VPN:** AdGuard Home installs `/usr/local/bin/af-adguard-vpn-dns` and `af-adguard-vpn-dns.service` (`RemainAfterExit=yes`, `PartOf=adguardhome.service`), which idempotently DNATs outbound UDP/TCP port 53 traffic from uid `outlinevpn` (`iptables -t nat OUTPUT`) to `127.0.0.2:53`. It skips cleanly when the `outlinevpn` user does not exist; installing or removing Outline VPN runs `systemctl try-restart af-adguard-vpn-dns.service`, and removing AdGuard Home removes both the unit and rules.
  - **Tailscale:** Tailscale DNS must be configured in the Tailscale admin console (**Admin console → DNS → Add nameserver → Custom → `<tailscale-ip>`**, enable **Override local DNS**). With Override enabled, the server itself (when using MagicDNS) will also resolve through AdGuard Home; that is loop-free when AdGuard upstreams straight to `127.0.0.1:53`, though host lookups will depend on AdGuard Home unless you optionally run `tailscale set --accept-dns=false` on the server.

### Remote Desktop Access

- **KasmVNC** installs an XFCE desktop under the dedicated `af-kasmvnc` service account. Log in using KasmVNC's own internal credentials (username `admin`; retrieve its generated password with `sudo cat /etc/kasmvnc/aetherflow-password` — KasmVNC is not gated by the 10-app AetherFlow SSO Gateway). The backend serves HTTPS on `127.0.0.1:6081` (or the allocated fallback port), `/usr/local/bin/af-kasmvnc-start` claims `:20`..`:59`, and existing credentials survive reinstall/updates (use an SSH tunnel trusting the KasmVNC cert directly).
- KasmVNC uses upstream Debian/Ubuntu `.deb` releases on `amd64` and `arm64`, verifies SHA-256 digests, and fails when no matching OS release asset exists. APT is not permitted to remove conflicting packages automatically; resolve conflicts explicitly before installing.
- **noVNC** runs an XFCE desktop under the dedicated `novnc` service account and listens on `127.0.0.1:6080` (or the allocated fallback port). It asks for a password and no username. A new install gets its own random password: read it with `sudo cat /etc/novnc/aetherflow-password`. Updates keep the password you have.
  - **Older installs** still use the AetherFlow master password, which many other apps share. Everyone who can use the noVNC desktop can read its first 8 characters there, so change it: run `sudo runuser -u novnc -- vncpasswd /var/lib/novnc/.vnc/passwd` and type a new one. It applies from the next connection.
  - VNC uses only the first 8 characters of a password and ignores the rest, so use 8 random characters.
- **McVNC** (`McEveritts/McVNC`) compiles and runs the Rust headless GPU remote desktop under `af-mcvnc` (`video` and `render` groups) with EGL/GLES2 GBM `dma-buf` compositing, an embedded Wayland compositor (`WAYLAND_DISPLAY=wayland-mcvnc-0`), VA-API on Intel/AMD, and NVENC on NVIDIA. The dashboard listens on `127.0.0.1:6900` (or the allocated fallback port) and stores paired-client metadata in `/var/lib/mcvnc/.local/share/mcvnc/fleet.json`.
- **TailRemote** streams a Sway desktop to a browser over Tailscale only; see [TailRemote](#tailremote).
- **XRDP** uses the distribution's `xrdp` and `xrdp-sesman` services with `xorgxrdp` and XFCE. Connect with an RDP client on TCP **3389** (or your custom port) using an existing non-root Linux account and its Linux password, not the AetherFlow web login. XRDP has no browser interface, HTTP gateway route, or automatic HTTP port allocation. Restrict RDP access to a trusted network or VPN.
- **Removal & Purge**: Removing KasmVNC, McVNC or noVNC ends everything that still runs as the app's service account, whether or not you delete its data. Removing code-server, Node-RED, Dagu or OliveTin does the same, unless the account isn't the one AetherFlow set up for that app. Ordinary Bash removal (`DELETE_DATA=false`) preserves desktop configuration and data, and Bash `xrdp` runs `apt-get remove` while restoring its original `/etc/xrdp/startwm.sh` via `rollback_file`. Explicit purge (`DELETE_DATA=true`) never removes shared XFCE packages or interactive Linux user accounts/home directories:
  - **XRDP**: purges `xrdp`/`xorgxrdp` and deletes `/etc/xrdp` and `/var/lib/xrdp`.
  - **KasmVNC**: purges `kasmvncserver`, deletes `/var/lib/kasmvnc` and `/etc/kasmvnc`, and removes its dedicated `af-kasmvnc` service account.
  - **noVNC**: purges `novnc` and `python3-websockify`, deletes `/var/lib/novnc` and `/etc/novnc`, and removes its dedicated `novnc` service account.
  - **McVNC**: deletes `/var/lib/mcvnc` and `/etc/mcvnc` and removes its dedicated `af-mcvnc` service account.

  > *(**`v4.0.3` opt-in Rust recipes caveat (`AETHERFLOW_ENABLE_RUST_PACKAGES=1`):** During `delete_data: true` purge (`--purge` / `?purge=true`; runner-env `DELETE_DATA` is ignored), `znc`, `xrdp`, `x2go`, `netdata`, and `mergerfs` run a separate `apt-get autoremove` invocation after `apt-get purge` (default Bash removers never run `autoremove`), and declarative `xrdp` omits `/etc/xrdp/startwm.sh` restoration while deleting `/var/log/xrdp.log` and `/var/log/xrdp-sesman.log` on `delete_data: true`.)*

---

## Installing, Updating & Removing Apps

### Installing, Updating & Exposing an App

1. **Find an application**: Sign in as an administrator, open **Marketplace**, and use the search box and the Category filter to locate a package in the 124-app catalog (or run `sudo af package list`).

   ![Step 1 — Filter the Marketplace catalog using the search bar and the Category filter](assets/guides/marketplace/01-find-app.png)

2. **Install the application**: Click **Install** on the selected application (or run `sudo af package install <pkg>`). The UI immediately dispatches `POST /api/v1/admin/packages/{id}/install` using the canonical `{id}` (without any `package-` prefix) and automatic server-side port allocation (no port/configuration form modal is shown; if the default port is already taken, AetherFlow automatically assigns an available fallback port and records it in `app_ingress_configs` and the **Services** view; custom port overrides can be supplied via `sudo af package install <pkg> --port <port>`).

   AdGuard Home checks DNS port 53 per target bind address on fresh installs. A host resolver bound only to `127.0.0.1:53` (such as Unbound) does **not** force a fallback port: AdGuard Home binds port 53 on `127.0.0.2` plus VPN/LAN addresses, forwards upstream to `127.0.0.1:53`, and leaves `/etc/resolv.conf` unchanged. If port 53 is actually occupied on AdGuard Home's target addresses (for example by a `0.0.0.0:53` or `127.0.0.2:53` listener), the installer picks a free TCP and UDP port in `5354–5399`, reports it in the install log, and keeps the host resolver in place. Updates and reinstalls reuse `dns.port` and custom `dns.bind_hosts` from `/opt/AdGuardHome/AdGuardHome.yaml` while migrating any retained `0.0.0.0` default to safe addresses. Clients using AdGuard Home on a fallback port must support specifying a DNS port or connect through a forwarder.

   ![Step 2 — Click Install on the application to start installation](assets/guides/marketplace/02-install.png)

3. **Monitor live install progress**: Follow live `[PROGRESS:<pct>]` bars and logs in the **Deployment Status** drawer, which polls `/api/v1/auth/packages/{id}/progress` every 2 seconds until terminal receipt completion. If an operation fails, inspect the **Deployment Status** drawer or host log (`/var/log/aetherflow/install-<app>.log` or `remove-<app>.log`) before retrying.

   ![Step 3 — Track live installation progress bars and logs in the Deployment Status drawer](assets/guides/marketplace/03-progress.png)

4. **Update an installed application**: Open **View release notes** (**Release notes for {version}**) to read about the available version, then choose **Update {App}** (for example **Update Audiobookshelf**) to start the staged update. The CLI equivalent is `sudo af package update <pkg>` (canonical ID without `package-`). Both preserve configuration, the allocated port, and user data.

   ![Step 4 — Read the release notes and start the Audiobookshelf update](assets/guides/marketplace/04-update.png)

5. **Configure external HTTPS access (optional)**: After completing initial app setup over loopback or `http://<app>.aether.local`, open the application's **⋯** (More actions) menu in Marketplace and choose **External access** (or toggle **Enable external access** in **Network → Automatic subdomain ingress & TLS**) to publish `<app>.<baseDomain>` through the Apache2 Subdomain Gateway.

   ![Step 5 — Click External access to open the subdomain ingress dialog and enable HTTPS routing](assets/guides/marketplace/05-external-access.png)

### Reinstalling and Removing an App

- **Reinstall** (**Repair** in the UI): Reapplies the installer in place while retaining application data, configuration, secrets, and the allocated port (restarting the service during cutover).
- **Ordinary Uninstall (Data-Preserving Default)**: Opens a confirmation dialog and keeps application data and configuration by default. Reinstall settings are archived separately from active ingress routes so a later reinstall can reuse the port and domain without leaving a stale route active.
- **Destructive Purge**: In the UI, check **Permanently purge application data** and type the exact package ID to confirm (`POST /api/v1/admin/packages/{id}/uninstall?purge=true`), or run `sudo af package remove <pkg> --purge`. Only confirmed purges pass `DELETE_DATA=true` to the remover. If a service fails to stop and cannot be confirmed inactive, destructive teardown aborts fail-closed so running processes are not deleted underneath active files.

### Concurrency Locks, Busy Responses, and Recovery

AetherFlow serializes package installations, service mutations, and platform self-updates using coordinated locks in `aetherflow-runner.service` (see [Rust Package Executor](./rust-package-executor.md) and [Self-Update Lifecycle](./self-update.md)):

- **Job Receipts & Failure Semantics**: Every package request creates a server job ID and durable receipt. A lost UI or CLI connection does not cancel an admitted runner job, and an update failure does not automatically guarantee that rollback or database recovery succeeded — verify application state and `/var/log/aetherflow/install-<app>.log` before retrying.
- **Exclusive Reservations & HTTP `409` Contention Codes**: Active package operations reserve the package's catalog units (including shared services such as `apache2`) and hold the global maintenance lock alongside `af-release` self-updates (`v4.0.3` caveat: `maintainerr` and `shared-vhost` apps `nextcloud`, `rutorrent`, and `organizr` skip pre-stop and rollback quiescence, and so does `gitlab`, which has to be running to back up its own database before an upgrade).
  - Concurrent conflicting requests return HTTP `409` (`CONFLICT` for duplicate package mutations, `LIFECYCLE_ADMISSION_UNAVAILABLE` on admission lock contention, `PACKAGE_LIFECYCLE_IN_PROGRESS` for service control targeting an active package, `SYSTEM_UPDATE_IN_PROGRESS` during an active/pending-recovery `af-release` update, and `LIFECYCLE_BUSY` when `aetherflow-runner` rejects service control); retry after the active job completes.
- **Crash & Interrupted-Job Recovery**: An `aetherflow-api` restart does not kill a running installer in `aetherflow-runner`; the maintenance lock remains held until the subprocess exits. After an unexpected crash, check active jobs and release state with `sudo af release status` and `sudo systemctl status aetherflow-runner aetherflow-api`. If a self-update stopped after swapping `/opt/AetherFlow/current`, recover with `sudo af release rollback --local` (`--channel` is optional on rollback). Never manually delete lock directories, lease files, or `/opt/AetherFlow/releases/.recovery_state.json` to clear a busy error.
- **Deferred Core Restarts**: Restarting `aetherflow-api` or `aetherflow-runner` through the UI queues a deferred restart worker with its own durable receipt confirming the unit restart; verify `/health/ready` before assuming full API readiness.

---

## Update channels

Every Marketplace package installs from its **Stable** channel by default. For **40 packages** whose upstream publishes an official, verifiable pre-release track, administrators see an **Update channel** selector on the package card to choose between **Stable** and **Nightly**. Packages without a maintained, verifiable native pre-release track do not show the selector.

### Stable vs. Nightly

- **Stable**: the upstream's official stable release track — the exact releases AetherFlow has always discovered and installed.
- **Nightly**: the upstream's official pre-release track (beta, release candidate, canary, develop/nightly branch, unstable/edge APT repository, or verified preview feed). Nightly downloads enforce the same fail-closed integrity rules as Stable (HTTPS only, exact pinned version or commit SHA, and SHA-256 verification or signed APT repositories).
- Builds installed from Nightly display a **Nightly** badge next to their version in Marketplace. Where an application has its own built-in updater or branch setting, AetherFlow disables it or keeps it synchronized with the selected AetherFlow channel so AetherFlow remains the single update controller.

### Switching channels and no automatic downgrades

Changing an app's update channel requires administrator privileges, CSRF validation, and an audit log entry, and is rejected while a lifecycle job is active for that package.

- **Before installation**: the selected channel decides which track **Install** installs.
- **While installed**: changing the channel does **not** install, restart, or downgrade the running application. AetherFlow immediately re-checks upstream against the newly selected channel and shows *"Switches on next update"* while the selected channel differs from the installed build's channel.
- **AetherFlow never auto-downgrades**:
  - **Stable → Nightly**: offered when the latest Nightly build is newer than the installed Stable build (for comparable version schemes), or immediately when the two channels do not share comparable versions (such as commit SHAs or date stamps).
  - **Nightly → Stable**: keeps the installed Nightly build running until a newer Stable release exists. Where versions compare directly across channels (for example `1.1.0-b.2 → 1.1.0` or `35.0.4rc3 → 35.0.4`), AetherFlow waits for a Stable release strictly newer than the installed Nightly build. Where versions do not compare directly across channels (for example git branch commits or Jellyfin unstable date builds), AetherFlow records the Stable release that was current when you switched as a floor and offers the switch once a newer Stable release ships after that floor.
- **Finding Stable releases while a Nightly build is installed (APT apps)**: a Nightly install of Grafana, Jellyfin, Tailscale, or Netdata replaces the host's APT source for that app, so the host's own `apt-cache` cannot see Stable releases until the switch happens.
  - **Grafana, Jellyfin, and Tailscale**: AetherFlow reads the official Stable repository index directly (`apt.grafana.com stable`, `repo.jellyfin.org/<distro> <codename> main`, `pkgs.tailscale.com/stable/<distro>`).
  - **Netdata**: Stable comes from the host's distribution APT sources, so AetherFlow ignores entries served by `repository.netdata.cloud`. If the distribution ships no Netdata package, the update check reports that; uninstall and install to return to Stable.
- **Reinstall (Repair) never switches channels**: it reinstalls the channel the installed build came from. The only exception is a Nightly build of an app whose Nightly channel was removed from the catalog; Reinstall moves that app to Stable.
- **An Install request for an installed app never switches channels**: a normal `POST /api/v1/admin/packages/{id}/install` on an installed app is handled as Repair (`reinstall`) on its installed channel and returns HTTP `200`. If an `install` reaches dispatch for an already-installed app whose selected channel differs from the installed channel, it is refused with HTTP `409 Conflict` (and `aetherflow-runner` rejects `install`-scoped or untargeted channel switches) rather than auto-downgrading; use **Update** once a compatible release is offered (or **Repair** if Nightly was withdrawn from the catalog), or **Uninstall** + **Install** to switch immediately.
- **Command line**:
  - `af package update <pkg>` switches channels only when the latest update check allows the switch, and it installs exactly the version that check found. `--channel` must match the app's selected channel; change the selector in Marketplace first.
  - `af package install <pkg> --channel <stable|nightly>` also selects that channel for the app.
  - `af package reinstall <pkg>` keeps the installed channel.

### Returning to Stable immediately

If you want to leave Nightly immediately instead of waiting for a newer Stable release:

1. Change the app's **Update channel** selector back to **Stable**.
2. **Uninstall** the application (ordinary uninstall preserves application data by default; use **Permanently purge application data** / `--purge` only if you want a clean slate).
3. **Install** the application again from Marketplace (it will now install the Stable track).

> [!WARNING]
> **Data compatibility on immediate revert:** Data, configuration files, or database schemas written by a Nightly or pre-release build may not open in an older Stable release (for example, major-version schema migrations such as Uptime Kuma's 3.0 beta cannot be rolled back to 2.x). Back up application data before moving to Nightly or reverting immediately to Stable; if Stable refuses Nightly state, restore a pre-Nightly backup or purge and start fresh.

### Apps with a Nightly channel (40 Packages)

The table below lists each package's Nightly selector label and upstream track from the `channels.nightly` blocks in [config/package_automation.json](../config/package_automation.json).

| App | Nightly label | Track |
| :--- | :--- | :--- |
| **Actual Budget** (`actualbudget`) | Nightly | npm (`@actual-app/sync-server`, dist-tag `nightly`) — Actual Budget's daily nightly builds of the sync server. |
| **AdGuard Home** (`adguardhome`) | Nightly (beta) | GitHub pre-releases (`AdguardTeam/AdGuardHome`, `-b.N` tags) — AdGuard Home beta releases. |
| **Bazarr** (`bazarr`) | Nightly (beta) | GitHub pre-releases (`morpheus65535/bazarr`, `-beta.N` tags) — Bazarr beta releases from the development branch. |
| **bitmagnet** (`bitmagnet`) | Nightly (beta) | GitHub pre-releases (`bitmagnet-io/bitmagnet`, `-alpha.N`/`-beta.N`/`-rc.N` tags) — bitmagnet beta and release-candidate pre-releases. |
| **Calibre-Web** (`calibreweb`) | Nightly (master branch) | Git branch (`janeczku/calibre-web`, `master`) — Every commit on Calibre-Web's master branch. |
| **Dispatcharr** (`dispatcharr`) | Nightly (dev branch) | Git branch (`Dispatcharr/Dispatcharr`, `dev`) — Every commit on Dispatcharr's dev branch. |
| **Duplicati** (`duplicati`) | Nightly (canary) | GitHub pre-releases (`duplicati/duplicati`, `_canary_` tags) — Duplicati's weekly canary builds. |
| **Emby** (`emby`) | Nightly (beta) | GitHub pre-releases (`MediaBrowser/Emby.Releases`) — Emby Server beta releases. |
| **Flood** (`flood`) | Nightly (master branch) | npm (`@jesec/flood`, dist-tag `master`) — Flood builds published from the master branch. |
| **Gitea** (`gitea`) | Nightly (main branch) | Official nightly feed (`dl.gitea.com/gitea/main-nightly`, Sigstore-verified commit) — Gitea's twice-daily builds of the main branch. |
| **Grafana** (`grafana`) | Nightly | Grafana versions API (`channels.nightly`) — Grafana's nightly builds. |
| **Home Assistant** (`homeassistant`) | Nightly (beta) | GitHub pre-releases (`home-assistant/core`, `bN` tags) — Home Assistant's monthly beta releases. |
| **HomeBox** (`homebox`) | Nightly (release candidates) | GitHub pre-releases (`sysadminsmedia/homebox`, `-rc.N` tags) — HomeBox release candidates. |
| **Jellyfin** (`jellyfin`) | Nightly (unstable) | Official APT repository (`repo.jellyfin.org`, `{codename}/unstable`) — Jellyfin's unstable builds from its APT repository. |
| **Jellyseerr** (`jellyseerr`) | Nightly (develop branch) | Git branch (`seerr-team/seerr`, `develop`) — Every commit on Seerr's develop branch. |
| **KasmVNC** (`kasmvnc`) | Nightly (master preview) | Official preview builds (`kasmweb-build-artifacts.s3.amazonaws.com/kasmvnc/preview-builds`) — KasmVNC preview builds of every master commit. |
| **Lidarr** (`lidarr`) | Nightly (develop branch) | GitHub pre-releases (`Lidarr/Lidarr`) — Lidarr develop builds. |
| **Maintainerr** (`maintainerr`) | Nightly (development branch) | Git branch (`Maintainerr/Maintainerr`, `development`) — Every commit on Maintainerr's development branch. |
| **McHub** (`mchub`) | Nightly | GitHub pre-releases (`McEveritts/McHub`) — McHub nightly pre-releases. |
| **Memos** (`memos`) | Nightly (release candidates) | GitHub pre-releases (`usememos/memos`, `-rc.N` tags) — Memos release candidates. |
| **Mylar3** (`mylar3`) | Nightly (nightly branch) | Git branch (`MylarComics/mylar3`, `nightly`) — Every commit on Mylar3's nightly branch. |
| **Netdata** (`netdata`) | Nightly (edge) | Official APT edge repository (`repository.netdata.cloud/repos/edge`) — Netdata's nightly edge packages. |
| **Nextcloud** (`nextcloud`) | Nightly (beta / RC) | GitHub pre-releases (`nextcloud-releases/server`, `alpha`/`beta`/`rc` tags) — Nextcloud beta and release-candidate builds. |
| **Notifiarr** (`notifiarr`) | Nightly (unstable) | Go Lift unstable APT feed (`packagecloud.io/golift/unstable/ubuntu`, `focal/main`) — Notifiarr unstable builds from Go Lift's package feed. |
| **NZBGet** (`nzbget`) | Nightly (testing) | GitHub `testing` pre-release (`nzbgetcom/nzbget`) — NZBGet testing builds. |
| **Ombi** (`ombi`) | Nightly (develop branch) | GitHub pre-releases (`Ombi-app/Ombi`) — Ombi develop builds. |
| **Paperless-ngx** (`paperless-ngx`) | Nightly (beta) | GitHub pre-releases (`paperless-ngx/paperless-ngx`, `-beta.rcN` tags) — Paperless-ngx beta releases. |
| **Prometheus** (`prometheus`) | Nightly (release candidates) | GitHub pre-releases (`prometheus/prometheus`, `-rc.N` tags) — Prometheus release candidates. |
| **Prowlarr** (`prowlarr`) | Nightly (develop branch) | GitHub pre-releases (`Prowlarr/Prowlarr`) — Prowlarr develop builds. |
| **pyLoad** (`pyload`) | Nightly (develop branch) | Git branch (`pyload/pyload`, `develop`) — Every commit on pyLoad's develop branch. |
| **Qui** (`qui`) | Nightly | GitHub pre-releases (`autobrr/qui`, `-nightly.N` tags) — qui nightly pre-releases. |
| **Radarr** (`radarr`) | Nightly (develop branch) | GitHub pre-releases (`Radarr/Radarr`) — Radarr develop builds. |
| **SABnzbd** (`sabnzbd`) | Nightly (beta / RC) | GitHub pre-releases (`sabnzbd/sabnzbd`, `Alpha`/`Beta`/`RC` tags) — SABnzbd beta and release-candidate builds. |
| **Sonarr** (`sonarr`) | Nightly (develop branch) | GitHub pre-releases (`Sonarr/Sonarr`) — Sonarr develop builds. |
| **Tailscale** (`tailscale`) | Nightly (unstable) | Official APT unstable repository (`pkgs.tailscale.com/unstable`) — Tailscale's unstable track. |
| **Tautulli** (`tautulli`) | Nightly (nightly branch) | Git branch (`Tautulli/Tautulli`, `nightly`) — Every commit on Tautulli's nightly branch. |
| **The Lounge** (`thelounge`) | Nightly (pre-release) | GitHub pre-releases (`thelounge/thelounge`, `-pre.N`/`-rc.N` tags) — The Lounge pre-releases. |
| **UpSnap** (`upsnap`) | Nightly (beta) | GitHub pre-releases (`seriousm4x/UpSnap`, `-beta.N` tags) — UpSnap beta pre-releases published ahead of minor releases. |
| **Uptime Kuma** (`uptimekuma`) | Nightly (beta) | Git tags (`louislam/uptime-kuma`) — Uptime Kuma beta releases (currently the 3.0 line; v3 migration is irreversible). |
| **Vaultwarden** (`vaultwarden`) | Nightly (testing) | GHCR OCI image (`ghcr.io/dani-garcia/vaultwarden:testing`) — Vaultwarden testing images built from main. |

### Apps without a Nightly channel (84 Packages)

The remaining 84 Marketplace packages do not display an **Update channel** selector for the reasons below:

| App | Reason |
| :--- | :--- |
| `overseerr` | archived upstream |
| `plex` | no public beta channel; downloads have SHA-1 checksums only |
| `flaresolverr` | no pre-release builds |
| `jackett` | no separate pre-release track |
| `navidrome` | develop builds are Docker/OCI only |
| `filebrowser` | archived upstream |
| `qbittorrent` | no native pre-release builds for our install method |
| `autobrr` | dormant pre-release track; OCI only |
| `autoscan` | archived upstream |
| `outlinevpn` | no maintained release-candidate builds |
| `recyclarr` | dev builds are OCI only |
| `pihole` | beta uses the vendor installer with SHA-1 only |
| `rclone` | beta builds publish no checksums |
| `rtorrent` | no pre-release builds |
| `cloudplow` | develop branch inactive since 2023 |
| `threadfin` | pinned and inactive upstream |
| `mopidy` | pre-releases stale since April 2026 |
| `wireguard` | no pre-release track |
| `deluge` | development PPA stale and Ubuntu-only |
| `mergerfs` | no pre-releases since 2020 |
| `rutorrent` | develop branch retired |
| `kavita` | nightly builds are OCI only |
| `znc` | nightly builds are source-only without checksums |
| `scrutiny` | develop builds are OCI only |
| `gitea-pages` | alpha builds are drafts or OCI only |
| `audiobookshelf` | edge builds are OCI only |
| `palate` | no nightly track |
| `transmission` | nightly PPAs/Jenkins retired |
| `n8n` | v3 pre-releases are Docker-only; npm beta/next frozen |
| `novnc` | no APT pre-release track |
| `mcvnc` | no nightly track |
| `seedcross` | no pre-release track |
| `requestrr` | no pre-release track |
| `quassel` | no pre-release track |
| `listenarr` | upstream ships pre-releases only; AetherFlow already tracks them |
| `unpackerr` | unstable feed trails stable and has MD5 checksums only |
| `syncthing` | AetherFlow stable still tracks the frozen v1 line; v2 nightly can't switch back (one-way DB migration) |
| `organizr` | stable already tracks every v2-master commit (version 2 has no release tags) |
| `readarr` | retired upstream |
| `librespeed` | built into AetherFlow |
| `piped` | stable already builds every upstream commit (no releases exist) |
| `invidious` | stable already tracks the master branch |
| `silo` | stable already tracks every main-branch build; nightly tag abandoned |
| `xrdp` | no pre-release packages for Debian/Ubuntu |
| `x2go` | nightly repositories inactive since 2024 |
| `fail2ban` | no pre-release track |
| `filebot` | beta builds are unversioned rolling overwrites; web UI dev builds need Docker |
| `unmanic` | staging builds are OCI only |
| `ntfy` | no pre-release builds |
| `gokapi` | beta track stale since May 2025 (v2.0.0-beta2) |
| `miniflux` | no pre-release builds; nightly builds are OCI only |
| `vikunja` | GitHub pre-releases stale since January 2026 (v1.0.0-rc4) |
| `ollama` | release-candidate tags have no published release assets |
| `open-webui` | no pre-releases on GitHub; PyPI dev builds are sporadic |
| `photoprism` | no pre-release builds; preview builds are OCI only |
| `code-server` | no pre-release builds |
| `metube` | no pre-release builds |
| `komga` | no pre-release builds |
| `kapowarr` | pre-releases stale since January 2024 (`V1.0.0-beta-4`) |
| `houndarr` | no pre-release builds |
| `copyparty` | no pre-releases on PyPI or GitHub |
| `stirling-pdf` | no pre-release builds |
| `collabora` | CODE APT repository only; no public nightly repository |
| `readeck` | no pre-releases on Codeberg |
| `opengist` | no pre-release builds |
| `changedetection` | no pre-releases on PyPI or GitHub |
| `dagu` | no server pre-release track (`desktop-stable` is the desktop app) |
| `olivetin` | pre-releases stale since January 2026 (3000.9.0-beta.3; Stable is at 3000.24) |
| `glance` | pre-releases stale since August 2024 (`v0.6.0-beta.2`) |
| `mumble` | distribution APT package; no pre-release track |
| `tuwunel` | no pre-release builds |
| `pufferpanel` | v3 release-candidate track ended December 2025; Stable v3.0.x is ahead |
| `kiwix` | nightly builds are dated tarballs without published checksums |
| `mediamtx` | no pre-release builds |
| `owncast` | no pre-release builds |
| `goaccess` | distribution APT package; no pre-release track |
| `bookstack` | no pre-release builds |
| `radicale` | no pre-releases on PyPI or GitHub |
| `nodered` | pre-releases stale since April 2026 (5.0.0-beta.6; npm `next` = `latest`) |
| `sshwifty` | upstream ships only `-beta-release-prebuild` tags, which are already its Stable track |
| `stash` | upstream's only pre-release is the rolling `latest_develop` tag overwritten in place with unversioned assets |
| `trilium` | the nightly build is an unversioned rolling tag overwritten daily, and database migrations are one-way |
| `gitlab` | nightly packages are unsupported for real use, and database migrations are one-way |
| `tailremote` | upstream publishes no pre-releases |

---

## System Integration

- **API & Port Allocation**: Marketplace install, reinstall, update, and uninstall call the [package API](./API.md) with the canonical package ID. The API allocates or reuses the application port, dispatches the job to `aetherflow-runner.service`, surfaces live progress in **Deployment Status**, and writes install/remove logs to `/var/log/aetherflow/{install,remove}-<app>.log`. See also [Marketplace Developer Guide](./marketplace-developer-guide.md), [Marketplace Lifecycle Hardening & Repair](./marketplace-repair.md), [Marketplace Lifecycle Log Retention](./marketplace-log-retention.md), and [Jellyseerr / Seerr Upgrades](./seerr-upgrades.md).
- **Single-Sign-On Launch Tickets & Gateway Modes**: Clicking **Open app** opens the app's configured URL. For the **11** gateway-protected apps (**Autoscan**, **FlareSolverr**, **Jackett**, **McVNC**, **Mopidy**, **Netdata**, **Prometheus**, **ruTorrent**, **Scrutiny**, **Threadfin**, and **Unmanic**), Apache2 terminates public TLS and routes to the Rust Subdomain Gateway (or sets the `aetherflow_local_app` cookie over HTTP `*.aether.local`; see [Security & Hardening](./security.md)).
  - An administrator's session mints a one-time launch ticket exchanged for a host-scoped cookie (non-admin users never receive gateway launch tickets); on external `rutorrent` traffic, the Rust gateway injects `X-Aetherflow-Rutorrent-Token` and `X-Aetherflow-User`.
  - **`v4.0.3` ingress caveat**: When inherited custom Apache vhost blocks exist on disk or AetherFlow API's `BIND_ADDR` is non-loopback (as opposed to per-app `AF_BIND_ADDRESS`), vhost rendering falls back to legacy Apache `htpasswd` — **rejecting** TOTP-enrolled admins rather than bypassing 2FA — and updates to an existing gateway-managed vhost preserve its proxy header-auth rules until you toggle **External access** off and back on to regenerate it.
- **First-Launch Setup Caution**: Per-app external HTTPS access is **off by default** (`external_access_enabled=0`) even after `baseDomain` is configured. If an application prompts you to create an admin account on first launch, reach its loopback listener first via an SSH tunnel (`ssh -L <port>:127.0.0.1:<port> <host>`) or `http://<app>.aether.local` (when host-local/LAN DNS is synced via `af hosts`; see [Unified Rust Admin CLI](./rust-admin-cli.md)) to complete initial setup, then enable external HTTPS for that app in **Network → Automatic subdomain ingress & TLS** (checkbox **Enable external access**, or via Marketplace's **External access** button).
- **CLI Service Control**: Use the catalog's exact service name with `af service` (for example `sudo af service status plexmediaserver` or `sudo af service status jellyfin`; see [Unified Rust Admin CLI](./rust-admin-cli.md)). Packages that share `apache2` (such as Nextcloud and ruTorrent) share the impact of reloading or restarting `apache2`.
