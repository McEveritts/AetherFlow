## Nightly Patch Notes — December 26, 2026 — v4.1.0

**If you use GitLab, Organizr, Scrutiny or Rclone's mount, choose Repair for that app in the Marketplace once after you upgrade.** Upgrading AetherFlow alone doesn't bring these four fixes to an existing install. Your repositories, dashboard, disk history, cloud storage and settings stay as they are.

- **Scrutiny's hourly disk check is protected now:** Scrutiny checks your disks every hour with full rights on the server, but the app's own account, which has few rights, could change the program that does it. Those program files now belong to the system. An existing Scrutiny gets this with its next update or **Repair** from the Marketplace.
- **Safer updates for Home Assistant, Uptime Kuma, FlareSolverr and four more apps:** while one of these apps was being updated or reinstalled, a program running under the app's account could use the installer's full rights on the server. Upgrading AetherFlow fixes this for Home Assistant, Uptime Kuma, FlareSolverr on ARM servers, Dispatcharr, Syncthing, Grafana and Jellyseerr. Your data and settings stay as they are. A step that all apps share when they are updated is safer too.
- **The same for eleven more apps:** Bazarr, FileBot, NZBGet, Organizr, Palate, Paperless-ngx, Prometheus, pyLoad, qBittorrent, Requestrr and Seedcross had the same problem while they were being updated, reinstalled or, for Seedcross, removed. Upgrading AetherFlow fixes it, and your data and settings stay as they are.
- **Uptime Kuma keeps every check during an update:** its data was copied while it was still running, so checks recorded in the last moments before the switch could be missing afterwards. It now stops before its data is copied.
- **Organizr is version 2 again, and keeps your settings:** since AetherFlow 4.0.0, installing Organizr tried to set up the very old version 1, which doesn't run on current systems. It installs version 2 again and finds its updates. Updating or repairing version 2, or removing it with its data kept, also lost its settings and often its database. All of that is kept now. An existing Organizr 1 is never replaced: the installer stops with a message instead. **If Organizr shows its setup page instead of your dashboard,** don't fill it in yet: your accounts and tabs are usually still on the server. See [the Organizr notes](./docs/marketplace.md#organizr) for how to get them back.
- **Organizr's private files stay private:** Organizr's settings, database, logs and backups are no longer reachable through the web server. An existing Organizr gets this with its next update or **Repair** from the Marketplace, so please do that once after you upgrade. Your tabs, pictures, themes and plugins keep working. **If other people could open your Organizr before, for example over the internet,** change the passwords and API keys that are saved in it afterwards, and the passwords of its users. See [the Organizr notes](./docs/marketplace.md#organizr) for the steps.
- **Safer settings files for 22 more apps:** when AetherFlow installed, updated or repaired one of these apps, it wrote settings or changed file permissions in the app's own folder in a way the app's account could misuse. Upgrading AetherFlow fixes this for Autobrr, Autoscan, copyparty, Emby, File Browser, Gitea, Gokapi, Kavita, Listenarr, Mylar3, Navidrome, Nextcloud, Ombi, Quassel, qui, Recyclarr, rTorrent, ruTorrent, Stash, Unmanic, UpSnap and ZNC, and in the optional built-in installers for Quassel, Threadfin and ZNC. Nothing changes in the settings themselves.
- **Removing an app now ends everything it started:** some apps can start other programs, such as a script after a download. Those could keep running after you removed the app. Removing Sonarr, Radarr, qBittorrent, Deluge, SABnzbd, Syncthing, Home Assistant or one of 23 other apps now ends them as well. If you remove such an app together with its data, the removal no longer stops with an error because one of these programs is still running.
- **Nextcloud, Organizr and ruTorrent can be removed while Apache is stopped:** the removal stopped with an error when the Apache web server wasn't running. It now finishes, and Apache stays stopped until you start it. Upgrading AetherFlow is enough for this fix.
- **Removing ruTorrent works again:** if AetherFlow had set up web access for ruTorrent, removing it stopped with an error while the Apache web server was running. After its next restart, Apache could stay off, and your dashboard and other websites with it. The removal now finishes, and Apache keeps running. If removing ruTorrent failed for you before, upgrade AetherFlow and remove it again. If Apache is already off, do that on the server with `sudo af package remove rutorrent`, then start Apache with `sudo systemctl start apache2`.
- **Updates leave your own HTTPS settings alone:** if you had added an HTTPS section for Nextcloud, ruTorrent or Organizr to the app's Apache site file, an update or **Repair** could move it to the app's own address and port. The app then no longer answered at its HTTPS address, or the update failed. Updates now change only the section that AetherFlow made, and this goes for BookStack too. The dashboard now also stays reachable while such an app updates. Upgrading AetherFlow is enough for this fix. If an earlier update already moved your section, open the app's site file, for example `/etc/apache2/sites-available/nextcloud.conf`, and change the section's first line back to what it was, for example `<VirtualHost *:443>`. Then reload Apache with `sudo systemctl reload apache2`. After that, updates leave it alone.
- **Failed installs say what went wrong:** when an app's install, update or removal failed, the Marketplace often showed only "exit status 1". It now shows the reason too. For example, TailRemote tells you that Tailscale is not signed in yet: sign in under **Network > Tailscale**, then install TailRemote again.
- **Quassel can be installed on Debian 13:** the first install stopped with an error about a missing group. It now works.
- **Repairing Nextcloud works again:** **Repair**, or an update to the version you already have, stopped with an error and put the previous files back. It now finishes. Nextcloud's own upgrade step still runs whenever Nextcloud or one of its apps needs it.
- **Rclone's mount no longer has full rights on the server:** the mount at `/mnt/remote` ran as the system administrator. It now runs under Rclone's own account. Other apps see the same files with the same owner and permissions as before, and files that still wait for their upload are carried over. An existing Rclone gets this with its next update or **Repair**. If your remote points at a folder on this server or uses a key file, that account usually needs access first: the update then stops before it changes anything, and tells you the command to run. The mount also comes back by itself now if it crashes.
- **New servers work behind Cloudflare and link up right away:** on a new server behind Cloudflare, the dashboard kept showing "Connection lost". On a new server linked to another one, the other one could show the link as down, because the firewall that setup turns on blocked its checks. Setup now takes care of both. Upgrading doesn't change servers you already have. If yours has one of these problems, see [Troubleshooting](./docs/troubleshooting.md) for the first and [Peer Clustering](./docs/peer-clustering.md#common-recovery-runbooks) for the second.
- **A stuck GitLab request no longer blocks Apache for good:** Apache should give up on a GitLab request that gets no answer for an hour. On Debian 13 it waited forever instead, because a library that Apache uses can't handle such a long limit. Each stuck request took away one of Apache's connections until its next restart. The limit is now 30 minutes. An existing GitLab gets this with its next update or **Repair** from the Marketplace, so please do that once after you upgrade. To check, run `grep ProxyTimeout /etc/apache2/sites-enabled/*`: files whose name contains `gitlab` should say `1800`. To clear requests that are already stuck, restart Apache once with `sudo systemctl restart apache2`.

---

## Nightly Patch Notes — December 24, 2026 — v4.1.0

**Before you upgrade:** if TVs, phones or other apps connect straight to Jellyfin at `http://<server>:8096`, act before you next update or repair Jellyfin from the Marketplace. From then on, Jellyfin only accepts direct connections from the server itself, so those devices lose access unless you have already set a bind address in Jellyfin. Upgrading AetherFlow doesn't trigger this. You have two options: point the devices at Jellyfin's Apache address, `https://jellyfin.<your domain>` (turn on **External access** for Jellyfin in the Marketplace first, because it is off by default), or set **Bind to local network address** under Jellyfin's **Networking** settings to `127.0.0.1` plus the server's LAN address. See [the Jellyfin notes](./docs/marketplace.md#jellyfin-and-emby).

- **You stay signed in between visits, and everyone signs in again after a backup is restored:** you are now signed out after 7 days without using AetherFlow, and always 30 days after signing in. Coming back sooner no longer asks you to sign in again.
- **TailRemote is in the Marketplace (124 apps in total):** a lightweight remote desktop you open in a browser from any device on your tailnet. AetherFlow runs a Sway desktop for it as an unprivileged account and publishes it to your tailnet with `tailscale serve`, not through Apache. It needs the Tailscale app with MagicDNS and HTTPS certificates turned on, and Debian 13+ or Ubuntu 24.04+. TailRemote has no password, and its terminal can reach every app on the server that listens only on `127.0.0.1`, so limit who can open it with Tailscale grants. See [the operating notes](./docs/marketplace.md#tailremote) before you install it.
- **Safer McVNC and KasmVNC updates, and removal that ends everything:** while McVNC or KasmVNC was being updated, someone using that desktop could make the installer change files or folders outside the app's own folder. Upgrading AetherFlow fixes this, and your desktop passwords, certificates and settings stay as they are. Removing either app now also ends programs that are still running under its account.
- **noVNC has its own password now. If you already use noVNC, change its password:** until now, noVNC used the AetherFlow master password, which many other apps share. Everyone who can use the noVNC desktop can read its first 8 characters there (VNC ignores the rest). New installs get a random password of their own, in `/etc/novnc/aetherflow-password`. Updates keep the password you have, so change it yourself: run `sudo runuser -u novnc -- vncpasswd /var/lib/novnc/.vnc/passwd` on the server. If people you don't fully trust could use that desktop, change the password in the other apps that still use it too. See [the noVNC notes](./docs/marketplace.md#remote-desktop-access).
- **Safer noVNC and code-server updates, and removal that ends everything:** while noVNC or code-server was being updated, someone using it could make the installer change files or folders outside the app's own folder. Upgrading AetherFlow fixes this, and your data and settings stay as they are. Removing noVNC, code-server, Node-RED, Dagu or OliveTin now also ends programs that are still running under the app's account.
- **Faster dashboard loading, service status checks, and update discovery:** AetherFlow now queries systemd service states and Debian package versions in batches, enables systemd IP accounting across apps in parallel, caches the Marketplace catalog in memory until files on disk change, checks app updates concurrently, and computes multi-day network transfer and throughput graphs in a single pass with indexed SQLite lookups. Pre-update snapshots also copy files faster and skip excluded directories directly during traversal.
- **More Marketplace apps stay safely under the 2 GiB pre-update snapshot limit:** expanded pre-update snapshot exclusions across heavy runtime environments, caches, and regenerable data directories (such as media caches, Python/Node runtimes, models, and search indexes) while keeping app configuration and user data intact on rollback. Also fixed Mopidy scan-timer status handling and GoAccess checkpoint rollback targets.
- **Clearer Marketplace errors, safer GitLab updates, and fixed Overview traffic errors:** Marketplace cards now display the real failure reason when an install, update, or removal stops instead of a generic error, leave healthy apps intact when a busy or temporary refusal happens, and clear stale retry banners once a job finishes. Updating GitLab from the Marketplace now asks for confirmation first because GitLab updates are forward-only. On the Overview tab, switching the per-app traffic time window now shows an error state cleanly instead of displaying stale numbers from the previous window, and clearly notes when live measurement is turned off. Kapowarr, Mylar3, and Houndarr are now grouped under Arr Stack.
- **Interrupted Node-RED and Tuwunel rollbacks keep recovery folders safe:** if a previous restore was interrupted, Node-RED and Tuwunel now stop before changing anything and preserve the recovery directory so data is never overwritten.
- **Jellyfin now listens only on `127.0.0.1` by default, including on existing installs:** installing, updating or repairing Jellyfin from the Marketplace now puts it behind Apache instead of on every network interface. Any bind address you have set yourself is kept, including `0.0.0.0`. If devices connect straight to port `8096`, read the note above first.
- **Updated supported OS checks and license notices:** setup preflight, CLI checks, and documentation now consistently require Debian 13+ or Ubuntu 24.04+, and restored GPLv3 attribution headers and a top-level `NOTICE` file for inherited upstream shell scripts.
- **Security and reliability fixes:** hardened command-line argument handling, file-descriptor path confinement, and lifecycle receipt parsing across self-update, peer transcoding, and quota paths, and ensured custom transcode shim paths are preserved through release lifecycle transitions.
- **Leaner frontend stylesheet and faster builds:** consolidated redundant CSS rules across the dashboard with zero visual changes, cut unused dependencies from the backend and frontend builds, parallelized asset compression, and enabled build and browser caching in CI.
- **The dashboard copes better with server problems and starts more smoothly:** the app stays open when the server has a hiccup, shows a loading screen while it starts, shows a reload page if it crashes, and opens the sign-in page faster.
- **Alerts for failed backups, and a server that keeps running after a crash:** administrators are now notified when scheduled backups fail and when they work again, and a crash in one request or background job no longer stops the whole server.
- **Busy streams and hanging drives no longer stop AetherFlow:** opening the Streaming page with many active streams no longer freezes AetherFlow for several seconds or leaves posters missing. When a cloud or network drive hangs, AetherFlow keeps responding: system numbers stay at their last values until the drive answers again, and disk, CPU and memory alerts pause meanwhile.
- **One alert per problem:** alert rules now send one alert when a problem starts, one when it is over, and a daily reminder in between, instead of repeating every 15 minutes.
- **Notifications appear right away, and old ones are deleted automatically:** new notifications now show up in the dashboard as soon as they are sent. They are deleted 30 days after they were created once read, and after 90 days otherwise. Database cleanups that fail are now logged instead of being ignored.
- **Background tabs rest, and an open dashboard uses about two thirds less data:** an AetherFlow tab in the background stops refreshing and catches up as soon as you return to it. Running installs, uploads and notifications carry on as before. The list of services is now sent only when something in it changes.
- **Live updates for approvals and installs:** waiting approvals update at once in every open dashboard, and installing an app no longer reloads the whole Marketplace for every line of output.
- **Unclear approval requests can no longer be approved:** the Approval Inbox now shows requests it can't fully read and requests with an unknown risk level, and doesn't let you approve them. Before, unreadable requests were hidden and unknown risks were shown as medium.
- **Safer bandwidth advice:** AI bandwidth suggestions are used only when they are complete and within your measured speeds. Advice with a missing limit can't be applied any more, because AetherFlow could read an invalid limit as "unlimited".
- **Errors instead of blanks and zeros:** Overview, Services, Marketplace, Network, Quotas, Streaming, MediaFlow, Cluster, Settings, Users and Audit now say when they can't read the server's answer. The sign-in, consent and session pages show clearer errors too. WireGuard without a configuration now says "Not configured", and the service list no longer goes empty for a moment after AetherFlow starts.
- **One damaged entry no longer affects the rest:** if a file, share link or audit entry in McBrowser or File Share can't be read, the rest of the list still appears, with a note saying how many are missing. A damaged Marketplace entry no longer affects the other apps, and the page names the entry it could not read. Shared folders that contain a file with an unknown modification date open again.
- **Saving settings no longer touches settings you didn't change:** saving your McBrowser preferences on a server that runs a newer release no longer resets that release's own settings either. The Users page now shows when accounts were created.
- **Progress for running transcodes, and Streaming fixes:** MediaFlow now shows the progress of a running transcode. The details of a live stream no longer say that its server is unrecorded. The reconnect window in the tracking policy stops at 300 seconds, the most the server accepts, and a policy that failed to load can no longer be saved over with zeros.

---

## Nightly Patch Notes — December 23, 2026 — v4.1.0

**Before you upgrade:** nothing to do first. Daily transfer totals will be lower from now on, because they were too high before.

- **GitLab is in the Marketplace (123 apps in total):** installs GitLab Community Edition from GitLab's own package repository, with sign-ins limited to accounts you create. You sign in as `root` with your AetherFlow password. It needs at least 4 GB of memory including swap, and 8 GB of RAM is recommended. Updates back up GitLab's database first and go through the in-between versions GitLab requires. GitLab can't return to an older version, so a failed update stays on the version it reached and continues when you run it again. See [the operating notes](./docs/marketplace.md#gitlab) before you install it.
- **Apps installed with `apt` still show as installed when you hold their package:** AetherFlow could treat a package held with `apt-mark hold` as missing.
- **Server transfer totals no longer count tunnelled and bridged traffic twice:** AetherFlow added up every interface except loopback, so a packet sent through WireGuard, Tailscale, a bridge or a container link was counted there and again on the network card. On one server with a WireGuard peer, that made uploads read 37% too high. Totals now use the physical network cards, or the default-route interface on servers that have none. The other interfaces are still listed, marked *not in total*. Days recorded before this update can't be corrected, so the Data usage panel says which part of the range is too high.
- **See which apps use your bandwidth:** Data usage on the Overview tab now lists apps by traffic, with uploads and downloads, for the selected range. The numbers come from systemd's IP accounting, which AetherFlow turns on for the apps it manages without restarting them. They include traffic between apps on the same server, such as Apache passing requests to an app, so they can add up to more than the server total. NFS and WireGuard run in the kernel and are not listed. The API is `GET /api/v1/auth/system/network/apps`. Set `AF_APP_NETWORK_ACCOUNTING=false` to turn it off.
- **Torrent speed advice uses real measurements:** the advisor now works from the server's link speed, its busiest traffic in the last 30 days and what other apps are using. It keeps room for active streams on the upload side only, where they need it. AI suggestions are accepted only inside those limits and can no longer remove a limit altogether.
- **The network trend is no longer almost always "increasing":** it compared running totals, which only go up. It now compares transfer rates.

---

## Nightly Patch Notes — December 22, 2026 — v4.1.0

- **40 new Marketplace apps (122 in total):** native, systemd-sandboxed installs for ntfy, Gokapi, Memos, Miniflux, Vikunja, Ollama, Open WebUI, PhotoPrism, code-server, MeTube, Komga, copyparty, Readeck, OliveTin, Kapowarr, HomeBox, Collabora Online (CODE), Actual Budget, Houndarr, Glance, Opengist, Mumble, Tuwunel, PufferPanel, bitmagnet, changedetection.io, Stirling-PDF, Dagu, Node-RED, MediaMTX, Kiwix, Sshwifty, GoAccess, Radicale, Owncast, BookStack, Stash, Trilium Notes, UpSnap and Mylar3. Each one was installed, updated, reinstalled, removed with its data kept, reinstalled onto that data and purged on a disposable Debian 13 VM. Memos, UpSnap, Mylar3, Actual Budget, bitmagnet and HomeBox add a **Nightly** channel, so 40 apps now offer one.
- **Nightly release lookups stop cleanly when no temporary directory can be created:** some installers check the GitHub release helper inside an `if`, which turned off the shell's stop-on-error inside it. A failed `mktemp` then left the helper writing release pages to `/page-N.json` before it failed. It now checks `mktemp` itself and fails with a clear error before fetching anything.
- **Installs no longer fail when an app's GitHub release notes are large:** installers passed the release metadata used for SHA-256 verification through an environment variable. Linux limits one variable to 128 KiB, so once a release's JSON grew past that, every command in the download step failed with *"Argument list too long"*. Emby on the Nightly channel hit this, because its release JSON is now about 180 KB. `download_file` now reads the metadata from a private temporary file, and every installer passes it that way.
- **A follow-up operation no longer reports "Another … operation is running" right after an install:** the background certificate-sync helper started at the end of an install inherited the installer's lock file descriptor. An update, reinstall or removal started within a few seconds was refused. The helper now closes every inherited descriptor before it detaches.
- **Other users on the server can no longer block app installs, updates or removals:** each app's lock file used to live in `/run/lock`, which any local user can write to. Pre-creating that file stopped the app's install, update and removal from running. The locks now live in `/run/aetherflow/locks`, which only root can write. AetherFlow refuses lock files and folders that are symlinks, owned by another user, or writable by others. If systemd has changed their group, which it can do when it starts the AetherFlow runner, AetherFlow resets it to root.
- **Fresh Emby installs no longer fail at initial user setup, and Jellyfin updates no longer fail right after a restart:** setup used to rely on the `StartupWizardCompleted` flag. Emby never reports that flag, and for a few seconds after a restart Jellyfin answers from a placeholder that always reports it as false. Setup now asks each server directly whether its first-run wizard is still open, waits out the restart placeholder, and confirms a fresh install by signing in as the new admin (on Jellyfin with the standard `Authorization` header, because Jellyfin 12.4 ignores the older `X-Emby-*` headers). A fresh install that finds setup already completed by someone else is refused. The whole step is capped at 15 minutes (`AF_SEED_TOTAL_TIMEOUT`). The admin user is `AF_CONFIG_USER` when set, otherwise the master user. If password rotation fails because the existing admin password differs, the error now says so.
- **Installing an app that is already installed can no longer switch its channel and downgrade it:** if an app's Nightly/Stable selection had changed, an install request sent straight to the API could reinstall it from the other channel, silently replacing a Nightly build with an older Stable one. The API now refuses this with HTTP 409 before stopping anything, and the runner rejects it too. Channels change only through Update, to the version the update check found, or through Repair after the Nightly channel was withdrawn. The install scripts also refuse such downgrades themselves.
- **Dispatcharr updates and Repair no longer hit the 2 GiB pre-update snapshot limit:** Dispatcharr's Python environment (`/opt/dispatcharr/env`, including PyTorch), leftover build-time `frontend/node_modules`, and regenerable/heavy data folders under `/var/lib/dispatcharr` (`media/cached_epg`, `media/cached_m3u`, `cache`, `logo_cache`, `logs`, `backups`, `recordings`) easily exceeded the runner's 2 GiB snapshot ceiling and aborted both Update and Repair during preparation. Those paths are now excluded from pre-update snapshots (and retained in place on rollback while keeping the ownership marker, plugins, logos, and uploads), the installer's own state backup uses the same filter, and `installpackage-dispatcharr` now removes build-time `frontend/node_modules` and `frontend/.cache` after building `frontend/dist`.
- **Rollbacks no longer follow symlinks inside app data directories, and a failed Dagu update can no longer leave its setup page reachable:** when an update fails, restoring backed-up files and keeping excluded app data (such as photo originals or game-server worlds) now refuses to follow symlinks planted in directories the app's own service account can write to. If a Dagu update fails before the old service was stopped while Dagu has no admin account yet, the rollback now stops, disables and masks the service. Restores now stop with an error if an app's data directory is on a filesystem that ignores `chmod`/`chown` (for example vfat, exFAT or some CIFS mounts). Updates and rollbacks now stop with a clear error, instead of crashing the runner, if an app's data directory is nested more than 4096 levels deep; nothing is changed when this happens. If a job is cancelled or times out in the middle of a restore, the data from before it is kept, and the next update or rollback of that app says where to find it. If the runner finds such data next to or inside the app's folders right after the job, the job's error names the place, nothing is restored over it, and the app stays stopped. When a network filesystem reports an error for a move, restores now check whether it happened anyway, and delete nothing if that is unclear.

---

## Nightly Patch Notes — December 19, 2026 — v4.1.0

**Before you upgrade:** nothing to do first.

- **Servarr update checks no longer fail spuriously under load:** the socket-owner check that runs before AetherFlow sends an app's API key could read `/proc/net/tcp` before the server side of a loopback connection had finished its handshake. Under load this rejected a legitimate Sonarr/Radarr/Lidarr instance with *"App socket owner could not be confirmed"*. The check now briefly re-scans while the connection settles and still rejects a socket owned by another user. The same race broke the nightly release gate for #41.
- **`af --root` now applies to package channel checks:** `af --root <dir> package install|reinstall|update --channel …` validated the channel against the host's installed catalog instead of the catalog under `--root`. Commands without `--root` are unchanged.
- **Cancelled package jobs release the maintenance lock promptly:** when a cancelled job's process was reaped, `aetherflow-runner` reported it reaped before dropping its own maintenance-lock handle. A caller that retried immediately could briefly see the lock as busy. The handle is now released first.
- **Tests stay inside their sandbox on developer hosts:** release-manager rollback and lifecycle smoke tests, the Jellyfin remover test, and several Rust suites (update channels, proxy middleware, maintenance locks, worker sockets) could read or modify a live AetherFlow install on the machine running them, such as `/usr/lib/aetherflow/transcode`, `/var/cache/jellyfin`, or a stale `/opt/AetherFlow` catalog. They now use only their own temporary roots. No change on production hosts.
- **Release v4.1.0:** promotes `nightly` to `master` as the `v4.1.0` stable release ([release notes](./docs/releases/v4.1.0.md)).

---

## Release v4.1.0 — December 19, 2026

Promotes `v4.1.0` to `stable` (`master`), bringing `stable` and `nightly` back to parity and rolling up the `v4.0.9` and `v4.1.0-nightly.*` milestones. It ships:

- per-app **Stable / Nightly update channels** for 34 Marketplace apps (#41);
- multi-app distributed transcoding for **Jellyfin + Silo**, with pre-upgrade worker checks, `WorkerUnavailable` fallback, worker health and backoff, Stage 3 reconciler handoff, software-decode offload, and `AF_TRANSCODE_CPU_PRESET` / `AF_TRANSCODE_VAAPI_BFRAMES` (#29, #30, #33, #36, #38);
- structured FlowAI `af-proposal` validation with untrusted-rationale labelling in the Approval Inbox, plus `af inspect --json` and `af help --json` (#40);
- **McHub** and **Gitea Pages** (82 native packages) (#28);
- 1800-second Apache proxy timeouts for libapr 1.7.5/1.7.6 (#37);
- Piped / Invidious / Outline VPN install hardening (#39);
- dashboard WebSockets that survive session refresh (#34);
- fresh **Check for updates** results within a GitHub API budget (#32);
- HTTPS artifact URL validation;
- the test-suite purge (#25).

There are no breaking API or CLI changes since `v4.0.7`. **Migration 32** (`transcode_jobs.source_app`) and the `package_update_channels` table are additive.

- **Full release notes:** [docs/releases/v4.1.0.md](./docs/releases/v4.1.0.md)
- **Full compare:** [v4.0.7...v4.1.0](https://github.com/McEveritts/AetherFlow/compare/v4.0.7...v4.1.0)

---

## Nightly Patch Notes — December 18, 2026 — v4.1.0

**Before you upgrade:** nothing to do first.

- **Per-app Stable / Nightly update channels in AetherMarketplace ([#41](https://github.com/McEveritts/AetherFlow/pull/41)):** adds a per-app **Update channel** selector (**Stable** / **Nightly**) in the Marketplace UI, control-plane API (`PUT /api/v1/admin/packages/:id/channel`), `package_update_channels` SQLite tracking, `af package install|reinstall|update --channel <stable|nightly>` CLI support, `af-runner` channel overlay exports, and installer/update-checker support across 34 apps with maintained, verifiable upstream pre-release tracks (documented in [docs/marketplace.md](./docs/marketplace.md#update-channels)).
  - **No-downgrade switching & APT leaving-nightly discovery:** moving Nightly → Stable keeps the running nightly build until a newer Stable release ships (or exceeds the recorded `stable_floor` for non-comparable schemes), showing a *"Switches on next update"* hint in the UI; Grafana, Jellyfin, Tailscale, and Netdata query official stable APT sources while leaving Nightly, and Netdata cleans up its edge source/pin/keyring on return to Stable.
  - **Shared installer channel helpers & scheme-aware receipts:** adds `af_update_channel`, `af_is_nightly`, `af_version_order_python` (natural SemVer, PEP 440, numeric 4-part, synthetic-commit, and commit-SHA ordering), `git_branch_head_commit`, `af_github_latest_release_json`, and nightly-aware `github_latest_tag`; `write_app_version` supports `AF_VERSION_SCHEME` and gated `AF_CHANNEL_SWITCH=1` transitions while blocking unrequested downgrades, and managed APT transitions scope `--allow-downgrades` to the app's own packages. Stable behaviour is unchanged when channel variables are absent.
- **Structured FlowAI service proposals, Approval Inbox sub-caps, and compact service grounding ([#40](https://github.com/McEveritts/AetherFlow/pull/40)):** replaces regex prose scraping in FlowAI with a strict backtick-fenced `af-proposal` JSON block (`{"action":"restart"|"stop","service":"<id>","reason":"..."}`) validated against AetherFlow's shared service-control target rules (live 82-app catalog + active core units, rejecting unmanaged daemons, shared-vhost apps, and the legacy embedded `aetherflow-frontend` unit). Active core units (`aetherflow-api`, `aetherflow-runner`, `apache2`) refuse `stop` proposals and classify `restart` proposals as `critical` with server-owned title and impact text; FlowAI proposals are deduplicated and capped at 10 of 50 pending Approval Inbox slots so they cannot starve `af-heal`. Support mode excludes `ai_action_proposed` rows from audit-log context and client log snippets, neutralizes markdown fences/section markers in untrusted diagnostic logs, and attaches a compact admin-only installed-services grounding summary when **Live telemetry** is enabled (leaving subscription CLI Landlock/seccomp sandboxes unchanged and tool-less).
- **Approval Inbox untrusted AI rationale labeling ([#40](https://github.com/McEveritts/AetherFlow/pull/40)):** reorders Approval Inbox rows and detail views to lead with server-derived action, status, risk, target, and source metadata before displaying rationale, labels `FlowAI` (and future `WebMCP`) rationale explicitly as untrusted plain text across all 6 locales, and verifies canonical `restart_service:<id>:systemd` / `stop_service:<id>:systemd` presentation.
- **Unified `af inspect --json`, `af help --json` capability catalog, and shared CLI redactor ([#40](https://github.com/McEveritts/AetherFlow/pull/40)):** adds `af inspect [--section host|services|packages|cluster|actions|flowai|backups] [--db <path>] --json` with per-section graceful degradation (`ok`/`degraded`/`unavailable`/`skipped`), symlink-safe `--root` confinement, WAL-safe `--dry-run`, non-decrypting `enc:v1:` API key detection (without loading `AES_MASTER_KEY`), concise single-line JSON `message`, and omission of untrusted free-text fields (`reason`, `execution_log`, `last_error`, audit `detail`) by default. Enriches `af help --json` with structured `commands`, `global_flags`, and `exit_codes`, and consolidates extended secret redaction (adding emails and provider API key prefixes) across `af cluster diagnose` and `af inspect`.

---

## Nightly Patch Notes — December 14, 2026 — v4.1.0

**Before you upgrade:** nothing to do first. If you plan to turn off hardware decoding in Jellyfin so offloaded jobs can use the item below, upgrade every transcode worker and the controller first: controllers only send those jobs to workers that report they can take them.

**Existing installs:** updating does not change the timeouts in your current Apache config. If `/etc/apache2/sites-enabled/default-ssl.conf` still has `ProxyTimeout 3600` or `timeout=3600` and the host runs libapr 1.7.5 or 1.7.6 (Debian 13 ships 1.7.5; check with `dpkg -l 'libapr1*'`), change those values to `1800`, then run `sudo apache2ctl configtest && sudo systemctl reload apache2`.

- **Offload Jellyfin jobs that decode in software:** with hardware decoding turned off, Jellyfin decodes on the CPU and ends its filter chain in `hwupload_vaapi` before encoding with VA-API. AetherFlow could not adapt that chain to CPU, so those jobs never left the controller. Workers with `AF_TRANSCODE_ADAPT_BACKEND=all` now drop the upload like any other upload filter and report `hwupload_vaapi` in `cpu_adapt_features` over tunnel `GET /health`. Controllers only offload such jobs to workers that report it, so a worker that has not been upgraded never receives a job it would reject after it had started.
- **Choose the x264/x265 preset for jobs adapted to CPU (`AF_TRANSCODE_CPU_PRESET`):** workers converted hardware jobs to x264/x265 with the `veryfast` preset unless the job already named a valid one. Set `AF_TRANSCODE_CPU_PRESET` (for example `superfast`) in `/etc/aetherflow-transcode/transcode.env` on a CPU worker to trade some compression efficiency for more concurrent streams, then restart `af-transcode-worker.service`. Leaving it unset keeps the current behaviour.
- **Cap B-frames for VA-API encodes (`AF_TRANSCODE_VAAPI_BFRAMES`):** set it to `0` to turn B-frames off for VA-API H.264, HEVC, and AV1 encodes on a node, both for jobs the shim runs locally and for jobs a worker runs (`0..=16`). On an AMD integrated GPU with a single VCN 3 encode engine, B-frames cost about a third of encode throughput. Leaving it unset keeps the encoder default, and jobs that already set `-bf` are left alone.
- Both settings appear, commented out, in newly created `transcode.env` files, and are documented in [docs/configuration.md](./docs/configuration.md) and [docs/peer-clustering.md](./docs/peer-clustering.md).
- **Apache no longer waits forever on a stuck backend:** `AetherFlow-Setup` now writes the control-plane vhost (`default-ssl.conf`) with 1800-second proxy timeouts instead of 3600. libapr 1.7.5 and 1.7.6 mishandle socket timeouts of 2148 seconds or more: 3600 turns negative, so a request to a backend that stopped answering never timed out. Each one held an Apache worker until the next restart, and once enough piled up, the host's sites stopped loading. A stuck request is now dropped after 30 minutes without data; downloads, uploads and dashboard WebSockets that keep moving data are unaffected. A setup test now fails if any template in `setup/templates` sets an Apache timeout above 2147 seconds. The libapr fix is upstream ([ASF Bugzilla 69542](https://bz.apache.org/bugzilla/show_bug.cgi?id=69542)) but not yet in an APR release.
- **Fix Piped installation failing at `activate` on systemd hosts:** `installpackage-piped` previously generated `ErrorLog /proc/self/fd/2` in `/etc/piped/httpd.conf`, which fails with `ENXIO` (`AH00091: could not open error log file /proc/self/fd/2`) when `af-piped.service` runs under systemd with its stderr connected to the journal socket. Switching to Apache 2.4's direct-exec piped logger (`ErrorLog "||/bin/cat"`) streams Apache error logs cleanly to `journald` without spawning a shell or needing disk log rotation.
- **Faster, clearer Piped & Invidious startup failure diagnostics and cleaner rollback:** `youtube_ready` now fails fast if a managed unit stops (`failed` or `inactive`) or hits three automatic systemd restarts (instead of polling blindly for 60 seconds), appends recent redacted `journalctl` output to the install log, verifies every companion unit individually after startup, and preserves the specific unit failure in the Marketplace failure receipt. Piped and Invidious units also drop bidirectional `Requires=`/`PartOf=` restart coupling in favor of `Wants=` + `After=` (so an Apache restart no longer kills the healthy Piped API JVM or triggers cascading restarts during post-install sandbox verification), and failed fresh-install rollbacks now disable newly created units before removing them and run `systemctl reset-failed`.

---

## Nightly Patch Notes — December 13, 2026 — v4.1.0

- **Peer transcode pre-upgrade fallback, worker health & lifecycle guards:** hardens distributed peer transcoding so an unavailable remote worker transparently falls back to another healthy peer or local `ffmpeg` (`Frame::RunLocal`) instead of failing closed with exit code `1`:
  - **Pre-upgrade worker socket connect:** the inbound `/peer/v1/transcode/jobs` receiver now connects to `/run/aetherflow-transcode-worker/worker.sock` before upgrading to WebSocket (`101`), returning HTTP `503` (`TRANSCODE_WORKER_UNAVAILABLE`) when the worker is down and passing the already-connected stream directly into the relay session.
  - **Guaranteed pre-spawn refusal & strict post-Start invariant:** adds wire-compatible `ErrorKind::WorkerUnavailable` (discriminant `7`) emitted strictly before spawning `ffmpeg` (e.g. worker shutting down), allowing the dispatcher to fail over or send `Frame::RunLocal` while keeping genuinely ambiguous post-`Start` failures fail-closed to prevent duplicate encodes.
  - **Worker-socket health & exponential backoff:** exposes `worker_socket_ready` on peer `/health` and `TranscodeWorkerView`, excludes unhealthy workers from `collect_eligible_workers`, replaces the fixed 60-second cooldown with bounded exponential backoff (`60s → 120s → 240s → 480s → 600s`) that resets on verified healthy probes or live `Started` frames, and emits deduplicated unavailable/recovered notifications on both controller and worker hosts. Preserves mixed-version compatibility with older peers.
  - **Release pruning, start-limit, and post-deploy socket checks:** both `af-release` and `deploy/release-manager.sh` now refuse to prune any release directory still referenced by an enabled systemd unit's `ExecStart` (or drop-in), enforce `StartLimitIntervalSec=120` / `StartLimitBurst=5` and `SyslogIdentifier=af-transcode-worker` on managed `af-transcode-worker.service` units, and verify `worker.sock` readiness after release activation when the worker unit is enabled.
- **Incident postmortem:** adds [docs/incidents/2026-12-13-peer-transcode-fallback-cascade.md](./docs/incidents/2026-12-13-peer-transcode-fallback-cascade.md) documenting the AetherFlow root cause, its interaction with Jellyfin 12.4 and Apache/`libapr` 1.7.5, and the mitigations in this release.

---

## Nightly Patch Notes — December 12, 2026 — v4.1.0

- **Peer transcode Stage 3 reconciler handoff & runner migrations ([#33](https://github.com/McEveritts/AetherFlow/issues/33)):** self-updates now hand off post-swap Stage 3 peer-transcode reconciliation to the newly activated release's `af release reconcile-transcode` binary under `/opt/AetherFlow/current` (in both `af-release` and `deploy/release-manager.sh`) instead of running the outgoing binary's reconciler in-process, eliminating the one-release migration lag for future `af-release` fixes while falling back cleanly to in-process reconciliation when rolling back to older release slots that predate the subcommand. Legacy `/etc/aetherflow/transcode.env` is intentionally retained after copying to `/etc/aetherflow-transcode/transcode.env` for active-unit and pre-v4.0.7 rollback safety. In `af-runner`, `ensure_dispatcher_dir()` now writes/repairs the companion `jellyfin.service.d/20-aetherflow-transcode.env` when migrating legacy or missing-env managed Jellyfin drop-ins (refusing unmanaged files and restoring/removing `.env` on write or `daemon-reload` rollback), and `install_worker_unit()` refreshes an existing managed `/etc/tmpfiles.d/aetherflow-transcode.conf` (`aetherflow jellyfin` → `aetherflow af-transcode`) without creating dispatcher artifacts on worker-only hosts. *(Note: upgrading from an earlier build into this release still executes Stage 3 from the outgoing binary once; run `sudo af release reconcile-transcode && sudo systemctl daemon-reload` if immediate healing is needed before the next self-update.)*
- **Dashboard stays connected across session refreshes ([#34](https://github.com/McEveritts/AetherFlow/pull/34)):** open telemetry and log WebSockets now follow session-refresh token rotations (`resolve_current_session_jti`) instead of closing ~10 seconds after every 10-minute refresh (while still closing immediately on logout, family revocation, credential-version bumps, or cross-account mismatches). Eliminates the recurring "Connection lost — reconnecting..." banner, chart redraw, and Streaming History pagination reset; stops double-fetching telemetry history on initial page load (still refetches after any real reconnect, fallback, offline, or failed first-connect gap); and keeps loaded empty states in Approval Inbox and Mediaflow steady across background polls.
- **Fresh results on "Check for updates" ([#32](https://github.com/McEveritts/AetherFlow/pull/32)):** clicking **Check for updates** in the Marketplace now re-queries upstream whenever the last cached release check is more than a minute old (using conditional requests when nothing has changed), so a release published minutes ago shows up right away instead of staying hidden for up to 15 minutes. Admin checks stay within a GitHub API request budget learned from GitHub's rate-limit headers, while background checks and package installs always keep a quota reserve; when an admin refresh is throttled, it returns the cached results with their original check time rather than an error. Background update checks and post-install refreshes keep their 15-minute cache.
- **Declarative artifact download HTTPS validation:** `af-runner` now parses and reconstructs remote artifact URLs with `validate_https_artifact_url` before passing them to `reqwest` (`https_only(true)`), rejecting malformed or non-HTTPS download URLs fail-closed.

---

## Nightly Patch Notes — December 10, 2026 — v4.1.0

**Before you upgrade:** nothing to do first. On hosts with distributed transcoding turned on, this update rewrites the transcoding units it skipped before, then restarts Jellyfin (and Silo, if offloading is on for it) only when nothing is transcoding. If a stream is running at update time, that restart is skipped: restart Jellyfin or Silo yourself later so it picks up the AetherFlow ffmpeg shim.

- **Distributed transcoding survives self-update again ([#30](https://github.com/McEveritts/AetherFlow/issues/30)):** since v4.0.7 the self-updater looked for a different "managed by AetherFlow" first line than the one **Cluster → Transcoding** writes, so it treated every transcoding unit as hand-edited and left it alone. Workers kept starting `af-transcode` from an old release folder and crash-looped (`203/EXEC`) once that folder was cleaned up, and Jellyfin kept running its stock ffmpeg. The updater now recognises those files. It moves `af-transcode-worker.service` to `/opt/AetherFlow/current/bin/af-transcode`, adds Jellyfin's `20-aetherflow-transcode.env`, and points the AetherFlow API and runner at `/etc/aetherflow-transcode/transcode.env` with the `af-transcode` group. The workaround of switching each Cluster → Transcoding toggle off and on is no longer needed.
- **Crash-looping workers recover during the update:** a transcode worker that is enabled but not running, for example stuck restarting after the error above, is now reset and restarted once its unit has been rewritten. If that restart still fails, the update logs a warning and finishes instead of rolling back.
- **Recover from a missing update record:** if this browser remembered an update whose record is gone, **Settings → Updates** kept showing "Tracked update receipt was not found" and the only way out was clearing the site's data. Administrators now get **Clear missing receipt and recheck**, which forgets that update and checks again. It only appears for that exact error, and it leaves alone an update another tab has started since.
- **Faster, clearer Outline VPN install failures:** if Outline's server keeps exiting at startup, the install now stops after three automatic restarts instead of waiting a full minute. Whenever the server does not come up, `/var/log/aetherflow/install-outlinevpn.log` ends with the service's recent output.
- **McHub joins the Marketplace (82 native apps):** [McHub](https://github.com/McEveritts/McHub) is a community hub for the people who use your Jellyfin server. Members sign in with their Jellyfin accounts, pick up Continue Watching, request titles through Seerr, chat, and report playback problems. Install it from **Marketplace → Media** or with `sudo af package install mchub`. It runs as `af-mchub.service` on `127.0.0.1:8099` (McHub's own default, 8080, is taken by the AetherFlow API). The installer finds a local Jellyfin and Jellyseerr/Seerr and points McHub at them; without a local Jellyfin, set `JELLYFIN_URL` in `/etc/mchub/mchub.env` and run `sudo systemctl restart af-mchub`. Settings you add there, such as `JELLYFIN_API_KEY` for playback diagnostics, are kept across updates. A failed update puts the previous version, settings and database back. Uninstalling keeps the community database and settings unless you purge with `DELETE_DATA=true`.

---

## Nightly Patch Notes — December 9, 2026 — v4.1.0

- **Multi-app AF-Transcoder offloading (Jellyfin + Silo) ([#29](https://github.com/McEveritts/AetherFlow/pull/29)):** extends distributed peer transcoding to support both **Jellyfin** (`jellyfin.service`) and **Silo** (`af-silo.service`) via a multi-app transcode registry (`af-models::transcode_apps`), per-app runner/shim/dispatcher wiring, **Cluster → Transcoding** per-app cards with `source_app` job attribution (`SO_PEERCRED`), `af cluster` CLI and OpenAPI updates, and automatic self-update migration of `/etc/aetherflow-transcode/transcode.env` to shared `root:af-transcode` (`0640`) ownership. Hardens offloaded `ffmpeg` execution with normalized option-value classification, fail-closed source-app deny zones (permitting `/home` media paths while denying hidden home entries), read-only clamped worker working directory, extended output/network detection, and controller + worker rejection of relative parent (`..`) traversal.
- **Gitea Pages in AetherMarketplace (81 native packages) ([#28](https://github.com/McEveritts/AetherFlow/pull/28)):** Adds native bare-metal deployment for [**Gitea Pages**](https://github.com/deadnews/gitea-pages) (`gitea-pages`, DevOps category) under hardened `af-gitea-pages.service` (`User=gitea-pages`, `MemoryDenyWriteExecute=yes`, `ProtectSystem=strict`, `CapabilityBoundingSet=`). Downloads Linux `amd64`/`arm64` archives with fail-closed SHA-256 verification, stages `/opt/gitea-pages/gitea-pages` and `/opt/gitea-pages/.af-version`, binds loopback `127.0.0.1:3003` with `/health` readiness and blueprint port mutation, auto-detects local Gitea's `[server] HTTP_PORT` from `/etc/gitea/app.ini` into `/etc/gitea-pages/gitea-pages.env` (`0640`), preserves operator credentials and custom bind hosts across updates with rollback protection, and ships placeholder `GITEA_PAGES_TOKEN` guidance so operators explicitly scope a dedicated `read:repository` token.
- **Nightly version track (`v4.1.0`):** moves repository version files and lockfiles to `4.1.0` so nightly builds publish as `v4.1.0-nightly.<run>.<attempt>` with incrementing nightly build numbers.

---

## Nightly Patch Notes — December 8, 2026 — v4.0.9

- **Test suite purge & signal cleanup ([#25](https://github.com/McEveritts/AetherFlow/pull/25)):** removes 3,421 low-signal static tests (`-59.2%`, `5,774 → 2,353`) plus 89 dynamic Python catalog/ownership tests and 6 macro-generated Rust lifecycle tests (~174.7k net lines across 40 deleted test files) spanning CSS/source regex scrapers, pixel-style audits, mock-heavy UI tautologies, trivial DTO tests, historical `wave`/`round` permutation bloat, flaky sleep checks, and synthetic mock-bash/VM shims—with zero production runtime changes. Retains all core security, auth/CSRF/OIDC/RBAC, SSRF, SQLite WAL/migration, `af-files` and `af-runner` confinement, `AF_STREAMING_*_FIXTURE`, updater, plugin SDK, and live full-stack E2E (`*.live.spec.ts`) suites.
- **CI matrix & reliability improvements ([#25](https://github.com/McEveritts/AetherFlow/pull/25)):** removes the docs/OpenAPI markdown scrapers from `tests/test_zero_go_cutover.py` (keeping all 6 compiled-`af` confinement/security checks), drops 3 redundant standalone installer jobs, halves Python unittest shards (`4 → 2`, cutting Python CI from 43.5 to 2.9 runner-minutes), runs stateless route-mocked Playwright contract specs on Chromium (`--workers=2`) while keeping full-stack live E2E across Chromium, Firefox, and WebKit, fixes 3 stale contract-mode assertions in `tests/e2e/tier2_boundaries/`, and disambiguates the `Reconnecting telemetry` strict-mode locator in `e2e/tests/e2e/websocket.spec.ts`.
- **Dashboard width consistency:** standardizes centered page width across dashboard tabs (`800103a4`).
- Version files move to `4.0.9` for the nightly channel.

---

## Nightly Patch Notes — December 8, 2026 — v4.0.7

**Before you upgrade:** database Migration 31 (`google_oauth_config`) runs automatically on first start and is additive. Self-updates automatically migrate `/etc/aetherflow/transcode.env` to `/etc/aetherflow-transcode/transcode.env` (`0640 root:jellyfin`) and reconcile managed distributed-transcoding drop-ins; verify with `sudo af cluster diagnose <link>` afterward.

- **Configurable Google sign-in (OIDC, Migration 31):** **Settings → Single sign-on** can now configure and clear Google OAuth 2.0 sign-in directly via `PUT /api/v1/admin/oidc/google` and `DELETE /api/v1/admin/oidc/google` (local-admin-only, blocked over peer grants in both `scopes.rs` and route handlers, returning `Cache-Control: no-store`, audited via `google_oauth_update` and `google_oauth_delete` under `oidc_google`). Configuration lives in SQLite `google_oauth_config` (additive Migration 31) with `client_secret` encrypted at rest using AES-256-GCM (`enc:v1:`, keyed by `AES_MASTER_KEY`). Omitting `clientSecret` on update preserves an existing saved secret; clearing reverts to `GOOGLE_CLIENT_ID` / `GOOGLE_CLIENT_SECRET` environment-variable fallbacks if set. Redirect URIs require HTTPS (or HTTP strictly on loopback).
- **Approval Inbox v2:** completes the **UI v2 "Softened A"** migration for **Approval Inbox** (`af-inbox`) with a 4-tile KPI summary strip, risk and actor filters, live search, keyboard shortcuts, segmented tab count badges, inline tonal action/payload callouts, flat panel rows, and audited approve/reject decision controls in the action detail modal.
- **UI v2 polish & contract hardening ([#16](https://github.com/McEveritts/AetherFlow/pull/16), [#18](https://github.com/McEveritts/AetherFlow/pull/18), [#20](https://github.com/McEveritts/AetherFlow/pull/20), [#21](https://github.com/McEveritts/AetherFlow/pull/21), [#22](https://github.com/McEveritts/AetherFlow/pull/22), [#23](https://github.com/McEveritts/AetherFlow/pull/23), [#24](https://github.com/McEveritts/AetherFlow/pull/24)):** finishes multi-round layout, accessibility, CSS scope, contrast, Touch Mode, and shared-primitive follow-ups across FlowAI, Overview, Streaming, Network & Cluster, Settings, Services & Marketplace, Users/Quotas/Audit Trail, and McBrowser/File Share (verified by 63 Rust `design_contract` tests and 2,457 keys across all 6 locales).
- **Peer transcode self-update migration ([#15](https://github.com/McEveritts/AetherFlow/issues/15)):** `af-release` and `deploy/release-manager.sh` now automatically migrate `/etc/aetherflow/transcode.env` to `/etc/aetherflow-transcode/transcode.env` (`0755` dir, `0640 root:jellyfin`, keeping `/etc/aetherflow` at `0750 root:aetherflow`), reconcile managed Jellyfin, worker, API, and runner `20-aetherflow-transcode.{conf,env}` drop-ins, rewrite release-epoch worker `ExecStart` paths to `/opt/AetherFlow/current/bin/af-transcode`, enforce `0711` shim parent permissions, and support idle-only Jellyfin restarts (`RestartJellyfinIfIdle`). `af cluster diagnose` distinguishes permission-denied SQLite reads from missing files, separates local worker status from outbound offload, and checks `transcode.env` readability, shim permissions, and running Jellyfin environment/cmdline.
- **SQLite WAL POSIX lock safety:** prevents in-process file-descriptor closes from stripping kernel SQLite WAL POSIX `fcntl` locks across backup, snapshot, dirfd verification, release security, and package-job helpers (`af-host`, `af-release`, `af-runner`, `af-services`, `af-api`).
- **Host firewall port automation & regression tests:** adds stateful UFW (IPv4 + IPv6) and `iptables`/`ip6tables` regression tests backing tagged host firewall rules (`AetherFlow: <package>`) for Outline VPN (`28442/tcp+udp`, API `28441/tcp` opt-in via `AF_OUTLINEVPN_EXPOSE_API=1`), WireGuard (`51820/udp`), and Quassel Core (`4242/tcp`, Bash + opt-in Rust executor), keeping UFW policies untouched and cleaning up only that package's tagged rules.
- **AdGuard Home config parsing:** pins `schema_version: 29` in generated `AdGuardHome.yaml` (and repairs retained configs missing `schema_version` with list-form `bootstrap_dns` on reinstall) so AdGuard Home no longer double-wraps `bootstrap_dns`, and runs `AdGuardHome --check-config` before starting the service.
- **UTF-8 meridiem formatting & live E2E hardening ([#19](https://github.com/McEveritts/AetherFlow/pull/19)):** guards UTF-8 character boundaries in localized meridiem matching (`af-web-core`), resolves the `signInLive` onboarding race, hardens live browser telemetry/worker checks, and resolves post-merge clippy, rustfmt, CSS scope, and E2E parity checks.
- **Security update (`serde_json` 1.0.157):** upgrades `serde_json` from `1.0.154` to `1.0.157` across `backend-rs/Cargo.lock`, `frontend-rs/Cargo.lock`, and `plugins/sdk-template-rust/backend/Cargo.lock` (`RUSTSEC-2026-0649`, `RUSTSEC-2026-0650`).
- Version files move to `4.0.7` for nightly release and stable promotion.

---

## Release v4.0.7 — December 8, 2026

Promotes `v4.0.7` to `stable` (`master`) so both `stable` and `nightly` are back at parity (rolling up the `v4.0.5` and `v4.0.6` nightly milestones). Ships the **UI v2 "Softened A"** fill-first flat redesign across all 16 migrated views and standalone overlays (including Approval Inbox v2, 63 `design_contract` tests, and 6-locale parity across 2,457 keys), configurable Google sign-in (OIDC) in **Settings → Single sign-on** with AES-256-GCM SQLite storage (**Migration 31**), the redesigned Network control plane with Outline VPN access keys and tagged host firewall port automation, upgraded Streaming intelligence (media pipeline cards, real video classification, playback details drawer, library counts, and scheduled tasks), **Silo Server** (80 native Marketplace apps) plus AdGuard Home, Outline/n8n private Node, Recyclarr 9, Rclone, Piped, and update-checker fixes, automatic peer transcode self-update migration to `/etc/aetherflow-transcode/transcode.env`, refreshed December 2026 FlowAI cloud models, SQLite WAL POSIX lock protection, UTF-8 meridiem safety, and `serde_json 1.0.157` (`RUSTSEC-2026-0649`, `RUSTSEC-2026-0650`). No breaking API or CLI changes since `v4.0.4`; database Migration 31 is additive.

- **Full release notes:** [docs/releases/v4.0.7.md](./docs/releases/v4.0.7.md)
- **Full compare:** [v4.0.4...v4.0.7](https://github.com/McEveritts/AetherFlow/compare/v4.0.4...v4.0.7)

---

## Nightly Patch Notes — December 7, 2026 — v4.0.6

**Before you upgrade:** restart `aetherflow-runner` together with `aetherflow-api`. Outline access-key management and reading version receipts from private app folders both need the new runner; an older runner leaves Outline keys unavailable and the update checker without a version for those apps. If you use AdGuard Home with Tailscale, set the Tailscale IP that the installer logs as a nameserver in the Tailscale admin console.

- **A new look for most of the app:** FlowAI, the Dashboard, Services, Marketplace, Streaming, Network, Cluster, Settings, Users, Quotas, Audit Trail, McBrowser and File Share move to a flatter, calmer layout with one main button per view, clearer status colours and layouts that hold up on phones. Every new label is translated into all six languages. Links, IDs and API calls are unchanged, so scripts and bookmarks keep working.
- **Outline VPN access keys:** **Network → Outline** lets local administrators create access keys (with a one-time access URL and QR code), rename them, set data limits, reveal a key's URL and revoke it. Every change is recorded in the audit log, and linked servers can't use these routes.
- **Marketplace firewall ports:** packages serving public non-web ports now open and clean up tagged host firewall rules (`AetherFlow: <package>`) on active UFW (IPv4 + IPv6) or the iptables/ip6tables fallback without resetting or enabling UFW or changing default policies. Outline VPN opens its configured access-key port (`28442/tcp+udp` by default) while keeping the management API (`28441/tcp`) closed unless opted in with `AF_OUTLINEVPN_EXPOSE_API=1`; WireGuard opens its configured `ListenPort` (`51820/udp` by default); Quassel Core opens its configured TCP port (`4242/tcp` by default, in both Bash and the opt-in Rust executor). Port changes replace stale tagged rules and uninstall removes only that package's tagged rules.
- **Network page:** a summary strip sits over WireGuard, Tailscale, Outline, External access and Diagnostics tabs. Tailscale offers one connection action at a time and an exit-node picker that also accepts an IP address. When the runner is down, the page shows a single notice instead of a wall of errors.
- **Streaming:** the Live view shows Jellyfin and Emby library counts and scheduled tasks with live progress, and you can start tasks such as Scan Media Library or Generate Trickplay Images from the page.
- **Silo Server in the Marketplace:** the catalog grows to 80 apps with Silo Server, a pre-release media server. It needs `libvips` 8.13 or newer (Debian 12/13, Ubuntu 24.04 and later), uses its own PostgreSQL database and Redis DB 2, and runs on ports that stay clear of Jellyfin, Emby and Audiobookshelf. Keep a separate backup of `/etc/silo/silo.env`; stored credentials can't be decrypted without it.
- **AdGuard Home:** it now listens only on local, VPN and LAN addresses, never on a public IP. If another resolver already answers on `127.0.0.1:53`, AdGuard forwards to it, and WireGuard clients get `10.66.66.1` as their DNS server. Fresh installs on a host that already uses port 53 pick a free port in 5354–5399 instead of failing.
- **Outline VPN and n8n:** each runs on its own private Node.js (Outline on Node 22, n8n on Node 24), so installing n8n no longer breaks Outline and neither one changes the system Node.
- **Recyclarr:** syncs work with Recyclarr 9. Existing configs are converted, and the original is kept as `recyclarr.yml.af-pre-migration`.
- **Rclone:** the `rclone-vfs` mount is enabled only once `rclone.conf` has a `[remote]` section, which ends the restart loop on hosts without a remote.
- **Update checks:** Duplicati stable releases are found again, GitHub release checks use far fewer API calls, pyLoad and *arr version probes are more reliable, and failed or rolled-back installs are no longer probed. The API stops logging "Permission denied" every six hours for apps whose version files sit in private folders.
- **Piped:** a failed proxy build now says why instead of ending the install with no message.
- **FlowAI:** the cloud model lists are current for December 2026, and each provider has a model picker with a "Custom model ID…" option.
- **API reference:** `config/openapi-v1.yaml` now lists the Outline access-key routes and the streaming scheduled-task command.
- Version files move to `4.0.6` for the nightly channel.

---

## Nightly Patch Notes — December 2, 2026 — v4.0.5

- **Streaming intelligence, live sessions:** each live session card now shows its full media pipeline: video (resolution, SDR/HDR range, codec and frame rate, source → target), audio (codec, channel layout, language), subtitles, container and transcode details. A buffer-ahead meter shows how far each stream is buffered past the playhead, with a separate, calmer paused state. Audio-only sessions omit the Video row and label their container in the Audio row.
- **Playback drawer:** **Playback details ›** opens a drawer that groups everything Jellyfin, Emby and Plex report into Video, Audio, Subtitles and Transcode, including transcode reasons, observed start time and the server identity. A sticky header and footer stay in place while the details scroll. IP address and device ID stay admin-only, including in the full playback metadata.
- **Transcode engine tile:** hardware, software and audio-only transcodes now add up to the transcode count. The tile names the hardware engines in use (for example NVENC) and no longer reports a software CPU transcode when none is running.
- **Music and music videos:** album artwork embedded as an image stream (MJPEG, PNG and similar) no longer makes a song look like a video or invents a transcode engine. Music videos with real video keep their Video row and hardware engine, and real Motion-JPEG videos keep their MJPEG codec. Plex songs and podcasts are reported as audio and no longer get a default `SDR` range. Live sessions, imported watch history and the session monitor all apply the same rules.
- **Analytics:** codec, resolution and acceleration breakdowns no longer count audio codecs or cover art as video. Truncated values show their full text on hover. Distribution bars stay visible in dark mode.
- **Accessibility:** the drawer's message input has a clearly visible border and a readable placeholder in both themes, and meter colours keep at least 3:1 contrast against their track.
- Version files move to `4.0.5` for the nightly channel.

---

## Nightly Patch Notes — December 1, 2026 — v4.0.4

- **Distributed Jellyfin transcoding works again ([#14](https://github.com/McEveritts/AetherFlow/issues/14)):** enabling it now writes a managed `20-aetherflow-transcode.env` that points `JELLYFIN_FFMPEG_OPT` at the shim (Debian's `/etc/default/jellyfin` `--ffmpeg` option used to win), makes `/usr/lib/aetherflow` searchable for the `jellyfin` user, runs the shim as `jellyfin`, and checks that the running Jellyfin process uses it before reporting success. Either check failing restores the previous files. **Cluster → Jellyfin transcoding** and `af cluster diagnose <link>` show which ffmpeg Jellyfin runs and whether it can run the shim.
- **Separate GPU and CPU transcode caps ([#13](https://github.com/McEveritts/AetherFlow/issues/13)):** Live TV and other software jobs no longer use the controller's GPU slots. `local_max_jobs` is the GPU cap and the new `local_max_cpu_jobs` (Cluster form, API, or `AF_TRANSCODE_LOCAL_MAX_CPU_JOBS`) caps CPU jobs, following the GPU cap until saved. The Cluster page shows both caps and live GPU/CPU job counts.
- **Cluster under a selected peer ([#12](https://github.com/McEveritts/AetherFlow/issues/12)):** the Cluster tab no longer shows this server's transcode worker, dispatch policy, or silicon under "Managing <peer>". A warning names the peer and offers **Exit to This server**.
- **CodeQL workflow:** code scanning runs from `.github/workflows/codeql.yml` on pushes and pull requests to `master` and `nightly` and weekly, covering Actions, JavaScript/TypeScript, Python, and Rust (tests and E2E specs excluded).
- Version files move to `4.0.4` for the stable promotion.

**Upgrade note:** hosts that already enabled distributed transcoding should check **Cluster → Jellyfin transcoding** after upgrading and turn it off and on again if Jellyfin is not running the shim.

---

## Release v4.0.4 — December 1, 2026

Promotes `v4.0.4` to `stable` (`master`) so both `stable` and `nightly` are back at parity. Ships the nine-tab Settings overhaul with conflict-safe saves, FlowAI subscription CLI providers (Claude Code, Codex, ACP agents) in a Landlock and seccomp sandbox, rebuilt Backups & restore and Single sign-on pages, the Outline VPN and Mopidy Marketplace apps (79 packages), working distributed Jellyfin transcoding with separate GPU/CPU caps, and security fixes for SQL construction, loopback TLS, and OIDC secret rotation. No breaking API or CLI changes since `v4.0.3`; database migrations 29 and 30 are additive.

- **Full release notes:** [docs/releases/v4.0.4.md](./docs/releases/v4.0.4.md)
- **Full compare:** [v4.0.3...v4.0.4](https://github.com/McEveritts/AetherFlow/compare/v4.0.3...v4.0.4)

---

## Nightly Patch Notes — November 30, 2026 — Settings Overhaul, Outline VPN & Mopidy

- **Settings overhaul & consolidation:** Settings now has nine tabs: General, Appearance & device, FlowAI, Notifications, Updates, Backups & restore, Single sign-on, Security & 2FA, and Metadata. Settings that lived on other tabs moved here, duplicate toggles were removed, and every tab uses the one-surface layout. Server settings saves detect concurrent changes with a settings revision counter and retry once on the fresh values instead of overwriting them.
- **FlowAI & subscription CLIs:** FlowAI saves its fields reliably, the Test button checks the selected provider, and Save ensures the model matches the default provider. Members see a summary of the providers they may use, and Ollama and LM Studio are detected at their default addresses (`localhost:11434`, `localhost:1234`) without a saved endpoint. FlowAI can now chat through Claude Code CLI, Codex CLI, and an ACP agent (Gemini CLI or Antigravity) signed in on the server; they run tool-less as the `aetherflow` service user inside a Landlock and seccomp sandbox (`AF_AI_CLI_SANDBOX=auto|required|off`), with each row showing install state, sign-in method, and OS sandbox state.
- **Updates, Backups & Single sign-on:** **Updates** gets its own tab showing current/latest versions, channel, and last check. **Backups & restore** summarizes the last backup, retention count, total size, and next run, shows import timestamps, and serializes deletion against active uploads. **Single sign-on** adds issuer/discovery Copy buttons, an app setup/edit/secret-rotation flow, rejects redirect URIs containing whitespace, and explains why the issuer is unavailable when it is.
- **Outline VPN (`outlinevpn`, Network — 78th package):** Adds Jigsaw's Outline Shadowsocks server natively as `af-outlinevpn.service` (no Docker), verifying `quay.io/outline/shadowbox` OCI manifest/config/layer SHA-256 digests. Generates `/etc/outlinevpn/manager-config.json` (`0600 root`), moves bundled Prometheus to `127.0.0.1:28450+`, and adds **Services → More actions → Outline Manager access** (`POST /api/v1/admin/services/outlinevpn/manager-config`, local-admin-only, peer-forbidden, `no-store`, audited) to copy or reveal the Manager config. Updates track `Jigsaw-Code/outline-server` with rollback.
- **Mopidy (`mopidy`, Media — 79th package):** Adds Mopidy, an extensible music server, installed from the SHA-256-pinned `apt.mopidy.com` repository on Debian 12/13 (distribution archive elsewhere). HTTP/JSON-RPC listens on loopback port 6680 and MPD on loopback port 6600, routed through the Rust Subdomain Gateway with an administrator session required (11th gateway-protected app). Includes a daily `af-mopidy-scan.timer` library scan for `/srv/music`, preserves config and library data on uninstall unless purged, and never touches the media directory.
- **Invidious, Peers & Security hardening:** Invidious installs now apply the Obsidian theme by default. Peer transcode media binds accept controller-chosen worker segments. Security fixes move user subject and account-type queries to static SQL, restrict unverified proxy TLS clients to strict loopback URLs (`127.0.0.1` / `::1`), and construct fixed-size key buffers with `try_from`.

**Upgrade note:** the packaged API unit adds `SystemCallFilter=landlock_create_ruleset landlock_add_rule landlock_restrict_self seccomp`. Hosts that keep an older `/etc/systemd/system/aetherflow-api.service` must add this line before the subscription CLIs will start; the API runs either way. See [docs/upgrading.md](./docs/upgrading.md).

---

## Nightly Patch Notes — November 29, 2026 — v4.0.3

- FlowAI adds Claude Fable 5.2, Gemini 3.8 Flash and ChatGPT Instant to the model picker. Chat and Settings share the same presets. Desktop chat groups provider controls and history in a side column, and phones put the composer first once a provider is selected.
- The dashboard uses plain rows and underlined tabs. On phones, McBrowser puts files above the navigation bar, Streaming shows live sessions first, and MediaFlow brings pending approvals and reported stalls to the top.
- In File Share, delete confirmations name the file or folder and its server. In McBrowser, the editor keeps the filename, save status, Save and Find in view, and preserves drafts when the keyboard opens or the server reports a conflict.
- Services distinguishes a failed inventory request, an empty server and a search with no matches. Services puts the next available action on each row and names the service before stopping it; Marketplace puts the next action on each tile and confirms reinstall (Repair), uninstall and purge (clicking **Install** starts installation immediately).
- Google sign-in appears when the server has it configured. FlowAI shows members their allowed providers and keeps server credentials private. Settings saves device preferences immediately and gives server edits explicit Save and Discard actions.
- Marketplace update checks follow the configured Sonarr, Radarr, Lidarr and Prowlarr branches. Installation jobs wait briefly for `/run/aetherflow/.snapshot.lock` release maintenance locks to clear. Piped installs its compiled media proxy, Duplicati can verify its vendor package when GitHub release discovery is unavailable, and Nextcloud/Organizr PHP-FPM configs set `ProxyFCGIBackendType FPM` and unset `PATH_TRANSLATED`.
- This release resolves six CodeQL code-scanning alerts across `af-db` (SQLite layer), `af-librespeed` (speedtest server), `af-runner` (root runner: 4,096-domain hosts cap and HTTPS-only artifact downloads), and `scripts/finalize_wasm_assets.py`.

---

## Release v4.0.3 — November 29, 2026

Promotes `v4.0.3` to `stable` (`master`) so both `stable` and `nightly` are back at parity. Ships the one-surface dashboard redesign and phone audit, refreshed FlowAI cloud models and chat layout, Marketplace branch/private update checks and installer fixes (Piped, Duplicati, Nextcloud, Organizr), conditional Google sign-in, and six CodeQL security fixes. No breaking API or CLI changes since `v4.0.2`.

- **Full release notes:** [docs/releases/v4.0.3.md](./docs/releases/v4.0.3.md)
- **Full compare:** [v4.0.2...v4.0.3](https://github.com/McEveritts/AetherFlow/compare/v4.0.2...v4.0.3)

---

## Nightly Patch Notes — November 29, 2026 — Marketplace update checks

Marketplace checks Sonarr, Radarr, Lidarr and Prowlarr through each running app's local API. It follows the configured branch and verifies that an official Linux archive exists for the host before offering an update. Updates still run through the managed installer.

The runner can now verify installed versions in private application directories. This restores update checks for FlareSolverr, Invidious, LibreSpeed, Requestrr and Vaultwarden. KasmVNC and Notifiarr keep their full installed revision on screen and show an update when the upstream release advances.

---

## Nightly Patch Notes — November 29, 2026 — Piped installs

Piped now installs the media proxy that Cargo builds. Previously, the installer could roll back after compilation succeeded because Cargo gave the executable two filenames. If copying or verifying a built file fails, the Marketplace reports which file failed.

---

## Nightly Patch Notes — November 28, 2026 — One-surface dashboard

The dashboard has been redrawn without cards or pills. Backend workflows for existing tabs remain unchanged, while the layout removes cards and pills and applies the controls and workflow updates below.

- **One flat surface:** every tab now sits directly on the page. A section is a heading over a thin line, lists are plain rows, and Services, Streaming and Marketplace keep their tiles in a borderless grid. The sidebar and header share the page background. Only dialogs, drawers, menus, code/log blocks, inputs, media placeholders, and the topology diagram retain an outer edge or tint.
- **No pills:** tabs and filters are underlined text. Status is a small colored dot with a label: green is working, amber needs you, rose is broken. A plain fact such as "Stopped" is grey text with no dot.
- **One button per row:** each row or tile shows its main action, and the rest are in a **⋯** menu beside it. For a service that menu holds Open, Logs, Update, Start, Restart, Service credentials, External access, Check update and Stop (as applicable); for a paired server it holds Details, Grants, Storage, Edit endpoint and Revoke link. In Approval Inbox, inspecting an action keeps approve and reject choices side by side inside the modal (MediaFlow rows show Approve transcode on the row and Decline in **⋯**).
- **One solid button per screen:** only the main action on a page is filled. Everything else is a text action.
- **Readable values:** times are shown in your language and time zone ("Nov 28, 6:26 PM") instead of raw timestamps, sizes as "1.8 GiB" instead of byte counts, durations as "1h 12m", and states as words ("Pending approval", not `PENDING_APPROVAL`). In tables an empty cell is a dash and true/false reads Yes/No; hover a cell for the exact value. An error that hits several accounts at once is reported once, naming everyone affected.
- **Sentence-case labels:** buttons, headings and menu items read "Save settings" and "Send test notification". The names of the app's own areas, such as Approval Inbox, File Share and Audit Trail, keep their capitals.
- **Everything lines up:** every tab opens the same way, with its title, one line of context and its actions at the far right. Buttons and fields are one size everywhere, text actions start and end on the same edge as the text around them, and wrapped rows of actions stay on that edge on a phone.
- **Tables:** columns are sized to what they hold, so messages and paths get the room and IDs don't sit half empty. On a phone a table scrolls sideways at full column width, so sizes, addresses and dates are no longer cut short. The sort arrow shows on the sorted column, and the filter box is hidden when there is nothing to filter.
- **Dialogs:** the title and close button stay in view while a long dialog scrolls, and Cancel and the main action sit together at the bottom right, on a phone as well. Confirming something permanent, such as deleting a user, a file or an OIDC client, revoking a share or turning off two-factor sign-in, is a red button. Field labels are the same size in every dialog.
- **Sign-in and consent pages:** both consent pages now say what each requested scope allows, and the language switcher looks the same as the one in the dashboard.
- **Phones:** with a paired server, the server switcher now sits beside the page title, so the theme, notifications and account buttons no longer fall off the edge of the header.
- **Keyboard:** closing a dialog opened from a **⋯** menu puts focus back on that menu's button.
- **Docs:** the design reference in `docs/design-system.md` describes the new layout rules, and the screenshots and step-by-step guides show the new look.

---

## Nightly Patch Notes — November 28, 2026 — v4.0.2

Mostly security hardening, plus smarter Jellyfin transcoding and a new service topology map.

- **Before you upgrade:** `JWT_SECRET` must be at least 32 bytes or the API won't start. Files passed to `af release --config` must be root-owned, not group- or world-writable, and use only allowlisted keys. Production plugins must be owned by root. The transcode worker only accepts its own user, root and `aetherflow` unless `AF_TRANSCODE_ALLOWED_PEER_UIDS` says otherwise. Forwarded client-IP headers are only trusted from `TRUSTED_PROXIES`.
- **Transcoding:** workers advertise only the encoders their GPU really supports ("Silicon verified"), and are picked by load and latency as well as weight. New dispatch policies (`remote_first`, `local_first`, `balanced`) and a local job cap. Vulkan Compute HDR tone-mapping is on by default; Vulkan Video stays opt-in.
- **Topology map:** Overview → Service health shows gateways, services and their dependencies as a searchable, zoomable map.
- **Security:** secrets are scrubbed from logs more thoroughly and wiped from memory; root-run commands have timeouts and output limits; root no longer follows a service's symlinks when it reads or backs up that service's files.
- **Marketplace:** removing an app removes its Apache sites, sites waiting on TLS switch to HTTPS once a certificate is issued, and stale "update available" notices are gone.
- **Shared media:** sandbox settings live in one `10-aetherflow-sandbox.conf`; media, download and *arr apps use `UMask=0002` so shared libraries and hardlinks work.
- **Debian 13:** Debian 13 installer regressions resolved for Autobrr, Gitea, Jellyseerr, KasmVNC, Kavita, Nextcloud and Scrutiny (verified against installer regression fixtures).

---

## Release v4.0.2 — November 28, 2026

Security hardening, load-aware transcoding and a service topology map, with stable and nightly back on the same code. No breaking API or CLI changes, but check the [upgrade list](./docs/releases/v4.0.2.md#before-you-upgrade) first: `JWT_SECRET` length, release-config and plugin ownership, transcode-worker callers and trusted proxies.

- **Full release notes:** [docs/releases/v4.0.2.md](./docs/releases/v4.0.2.md)
- **Full compare:** https://github.com/McEveritts/AetherFlow/compare/v4.0.1...v4.0.2

---

## Nightly Patch Notes — November 25, 2026 — v4.0.1 Flat Design System, Installer, Ingress & Peer Hardening

- **Unified Flat Surface & Control System (`frontend-rs`):** Migrates the entire Leptos WebAssembly dashboard (all 16 tabs, shell chrome, editor, login, onboarding, OIDC consent, and public shares) from translucent glassmorphism to a deterministic 3-tier flat surface hierarchy backed by 1:1 dark/light `--af-*` semantic tokens, layered `@layer components` CSS, atomic control color/background transitions, WCAG 2.1 AA light/dark contrast parity, passive legacy `localStorage` tolerance for retired `atmosphere`/`card_lift` preferences across all 6 locales, and a permanent Rust CI drift gate (`af-web-ui/tests/design_contract.rs`) documented in `docs/design-system.md`.
- **Overlays, WebKit Escape & App Launch Popups:** Keeps Command Palette, Notifications drawer, McBrowser previews, header popovers, and toasts opaque and steady on hover (`.af-modal`/`.af-drawer`/`.af-popover`/`.af-toast*`), restores `Escape` popover dismissal on WebKit/Safari, and fixes cross-realm `dyn_into` popup navigation casts in Services/Marketplace app launches.
- **Apache2 Ingress & Post-Install TLS Sync:** Rewrites unmodified `ServerName _` placeholders in `default-ssl.conf` to the configured base domain and wildcard aliases so `aetherflow-ext-*.conf` vhosts cannot hijack the control plane, and automatically synchronizes app vhosts and TLS certificates after Marketplace package installs.
- **Debian 13 Fresh-Install Smoothness & Hardening:** Aligns `vsftpd` with Debian 13/Ubuntu `vsftpd 3.0.5` TLS directives and UFW firewall setup, fixes interactive/unattended `OUTTO` setup logging, validates RFC-1123 hostnames and safe IPv4 discovery, drops Debian `dstat`/`pcp` bloat, guards optional Apache modules, and adds `tests/test_installer_smoothness_regressions.py`.
- **Jellyfin & Peer Endpoint Reliability:** Retries transient Kestrel HTTP 503/socket startup handoff errors while seeding Jellyfin and restores missing conffiles via `--force-confmiss`; deprioritizes VPN, overlay, container, and hypervisor interfaces (`wg*`, `tailscale*`, `docker*`, `br-*`, `veth*`, `virbr*`, etc.) during Peer Clustering WireGuard endpoint detection.
- **Docs, Release Pipeline & 1440p Showcase:** Refreshes README, docs index, GitHub Pages site (`apps/website/`), reproducible capture scripts (`scripts/docs/`), 42 dark/light 1440p screenshots, 33 annotated guide PNGs, and adds `cancel-in-progress` concurrency to `.github/workflows/release.yml`.

---

## Release v4.0.1 — November 25, 2026

Promotes all post-`v4.0.0` UI, installer, ingress, Jellyfin, Peer Clustering, and documentation improvements to both `stable` (`master`) and `nightly` with zero breaking changes and seamless in-place upgrades.

- **Full release notes:** [docs/releases/v4.0.1.md](./docs/releases/v4.0.1.md)
- **Full compare:** https://github.com/McEveritts/AetherFlow/compare/v4.0.0...v4.0.1

---

## Nightly Patch Notes — November 25, 2026 — Peer Clustering
_(Historical pre-`v4.0.0` nightly entry retained in chronological order; Peer Clustering shipped in `v4.0.0` below.)_

- The Cluster tab pairs independent Debian 12/13 or Ubuntu 22.04/24.04 AetherFlow servers over a dedicated peer WireGuard mesh (`afpeer0`), showing link health, protocol compatibility, latency, delegated grants, and remote management controls.
- Adds cross-peer NFSv4.2 media folder sharing over `afpeer0` (`/v1/peer-storage`) and remote Jellyfin 12.4 transcode offloading (both requiring **Debian 13 `trixie`**) via the `af-transcode` worker/shim (`af-transcode-worker.service` with dedicated secret-free `/etc/aetherflow/transcode.env`), plus read-only CLI cluster diagnostics (`af cluster diagnose <link>`, where `<link>` is a link ID, exact display name, or case-insensitive display name shown in **Cluster**).
- Hardens peer pairing and control-plane reliability with DNS-pinned pairing SSRF protection (`AF_PEER_ALLOW_PRIVATE_PAIRING_URLS` opt-in for private LAN/VLAN pairing), sub-second cancellation of active peer streams on grant/link revocation, automatic WireGuard tool installation on first pairing, narrow package-update grant scopes, and live stream metrics.
- Breaking change. Migration 26 removes the legacy master/worker enrollment, node, and command tables. The `CLUSTER_*` settings and `/api/v1/admin/cluster/*` routes are retired. Pair previously enrolled servers again from the Cluster tab.

---

## Nightly Patch Notes — November 19, 2026 — Dashboard and operator workflows

- Overview charts align live and historical samples on a UTC time axis, show gaps in collection, and support six telemetry windows. Daily transfer totals and capacity charts use server-side history aggregation.
- Services and Marketplace restore update checks, release notes, launch eligibility, and shortcuts to application ingress settings. Operators can inspect component logs, restart receipts, approval details, and audit history.
- Streaming adds playback filters, distribution charts, and structured administration. Account, accessibility, and display settings restore personal dashboard controls.
- McBrowser restores file previews, gallery navigation, workspace preferences, and editor themes. Text editing supports files up to 10 MiB with conflict-aware saves.
- Restore the browser consent flow for OIDC device authorization and require confidential clients to authenticate at the device authorization endpoint.

---

## Nightly Patch Notes — November 18, 2026 — Rust WASM Dashboard

- Ship the Leptos dashboard and workers as separate `web/dist` files beside the Rust API, `af` CLI, and LibreSpeed `speedtest-backend`. The release uses the Zero-Go layout and canonical `config/` directory.
- Cancel superseded Network diagnostic reads and public-share directory reads. Leaving Network or switching public-share tokens also releases pending requests.
- Keep failed FlowAI turns out of retry history and preserve dashboard sessions and drafts when a plugin returns HTTP 401. Public-share previews respect download permissions, cancel stale reads, and enforce size limits while streaming.
- Improve selected editor text contrast and Network table accessibility. Add browser coverage for the recovery flows, share behavior, and live Users and Notifications persistence.

---

## Nightly Patch Notes — November 15, 2026 — Zero-Go Cutover, Native Rust LibreSpeed & Neutral Staging

This release completes the **Zero-Go cutover** across AetherFlow's repository layout, CI/release/security pipelines, test suites, and documentation (superseding all legacy Go toolchain/SAST gates referenced in pre-cutover release notes below):
- **Zero-Go Repository Hygiene**: Decommissioned `backend/`, `plugins/sdk-template/`, and `packages/package/assets/librespeed/backend-patches/`, removed all legacy Go CI/security/release steps, and enforced `git ls-files '*.go' '*go.mod' '*go.sum'` checks plus locked Cargo gates across both `backend-rs/` and `plugins/sdk-template-rust/backend/` (`cargo fmt`, `cargo clippy -D warnings`, `cargo test --locked`, `cargo-deny`, `cargo-audit`, and scaffold compilation checks).
- **Native Rust LibreSpeed (`af-librespeed` -> `speedtest-backend`)**: Replaced upstream `speedtest-go` + Go overlay patches with memory-safe `af-librespeed`, enforcing `X-AetherFlow-Proxy-Token` HMAC-SHA256 loopback proxy auth, Apache `SSLProxyCACertificateFile` pinning, PID-1 systemd socket activation (`librespeed.socket`), universal `GuardedBody` HTTP/1.1 & HTTP/2 zero-window stream deadlines, `openat` + `O_NOFOLLOW` asset/TLS/DB confinement, `0600` SQLite WAL telemetry with positional-`pread` BoltDB v2 (`speedtest.bolt`) migration, legacy Go 22-char `base64url` share-link resolution, recursive JSON/location/IPv6 CIDR redaction, and SLSA v1 Sigstore provenance verification across `amd64`, `arm64`, and `armv7`.
- **Zero-CDN OpenAPI 3.1 UI & Canonical Root Config**: Embedded a zero-`innerHTML`, zero-CDN OpenAPI 3.1 explorer in `af-api`, migrated CI/release staging and runtime config loading to neutral `web/dist` and canonical root `config/` with `O_NOFOLLOW` symlink rejection, and added end-to-end invariant coverage in `tests/test_zero_go_cutover.py`.

---

## Nightly Patch Notes — November 15, 2026 — Control-Plane Hardening, OIDC/PKCE Parity & Sigstore Provenance

### Highlights
- **Control-Plane Sandboxing & Unit Hardening**:
  - Hardened systemd sandboxing across `aetherflow-api` and `aetherflow-runner` (`PrivateTmp=yes`, kernel/clock/cgroup/personality/realtime protections, and native syscall filtering while preserving Debian `sudo` 1.9+ privilege drops).
  - Installed vendor-managed baseline and security drop-ins (`05-aetherflow-unit-defaults.conf` and `10-aetherflow-hardening.conf`) during release upgrades without mutating operator units, and pruned `backend/data`, `dashboard/db`, `logs`, and `releases/*/data-snapshot` from setup `_harden_permissions` (confining `/opt/AetherFlow/logs` bootstrap receipts to `0700`/`0600` `root:root` and scoping Nextcloud's Apache `Alias` inside its loopback `<VirtualHost>`).
- **Log Retention & Handler Confinement**:
  - Enforced `root:aetherflow` (`0750`) ownership on `/var/log/aetherflow` and `/run/aetherflow` with race-free `O_NOFOLLOW` + `LOCK_SH` `/proc/<pid>/fd` descriptor logging (`af_logged`), `O_NOFOLLOW` + `LOCK_EX` `clean_log` truncation, and `O_NOFOLLOW` live log tailing in `af-api`.
  - Added `os.Root` (`openat2`) symlink confinement, `af-host.backup-manifest.v1` sidecar parity, and magic-byte/SQLite upload validation across Go File Share and backup handlers.
- **OIDC, PKCE, Auth & SQLite Parity**:
  - Added 64-hex (`openssl rand -hex 32`) `AES_MASTER_KEY` support across Rust, Go, `setup/modules/05-finalize.sh`, and `packages/common.sh`, plus immediate write-locked SQLite transactions (`db.BeginWriteTx` / `get_write_tx`) across Go and Rust auth/MFA/OIDC transitions.
  - Enforced unexpired `used=1` OIDC authorization-code replay tombstone retention, authoritative `Authorization: Bearer` without cookie fallback, expired-within-grace session family revocation on logout, startup `>= 32`-byte `JWT_SECRET` strength, compact 8-char recovery codes, and WebSocket 3-strike REST fallback polling.
- **Outbound SSRF Pinning, CSP & UI Redaction**:
  - Added strict raster/HTTPS avatar and protocol-relative link protections, route-scoped CSP (`default-src 'none'` on `/api/*` + host-scoped `connect-src`), and connect-time DNS-rebinding-pinned SSRF protection across AI providers (`x-goog-api-key`, `Policy::none()`, 2 MiB response cap), webhooks, and streaming probes (blocking IPv4-mapped IPv6, NAT64 `64:ff9b::/96` & `64:ff9b:1::/48`, 6to4 `2002::/16`, and cloud metadata).
  - Added non-admin WebSocket `SanitizeServicesForViewer` map redaction and panic-safe single-flight `StreamHub` deploy SSE on read-pooled SQLite connections.
- **Sigstore Provenance, Release Engine & CI Supply-Chain**:
  - Upgraded zero-PyPI cryptographic Sigstore verification (`deploy/verify-provenance.py`) to support Rekor v1 (`dsse` v0.0.1 + SET) and Rekor v2 (`rekor-tiles` `dsseV002` + C2SP `tlog-checkpoint` Ed25519 key hints + RFC 3161 TSA) with candidate-signature-bound timestamp/certificate/PAE validation.
  - Added fail-closed `MANIFEST.sha256` backup snapshotting, explicit warnings for `AETHERFLOW_SKIP_PROVENANCE_VERIFY=1`, persisted `.recovery_state.json` post-swap guards, outgoing `current/data-snapshot` standalone rollback restoration, newline-escaped runner env serialization, HTTPS-only `--proto '=https' --proto-redir '=https'` curl redirects, and full `govulncheck`, `staticcheck`, `gosec`, `go test -race`, `cargo deny`, `cargo-audit`, `gitleaks` `8.30.1`, and `npm audit --workspaces` gates.

---

## Nightly Patch Notes — November 13, 2026 — Toolchain Hygiene, Probe Hardening & Installer Reliability

### Toolchain, Dependencies & CI Actions

* Bump `backend/go.mod` from Go `1.26.10` to `1.26.11` and remove unused workspace dependencies (`thiserror` in `af-db`, `anyhow` and `tracing` in `af-host`) from `backend-rs`.
* Upgrade GitHub Actions across `ci.yml`, `release.yml`, `security.yml`, and `deploy-pages.yml` onto Node-24 compatible majors (`actions/checkout@v7`, `actions/setup-node@v7`, `actions/upload-artifact@v7`, `actions/download-artifact@v8`, `actions/setup-go@v7`, `actions/configure-pages@v6`, `actions/upload-pages-artifact@v5`, `actions/deploy-pages@v5`, `actions/attest-build-provenance@v4`) and bump `GITLEAKS_VERSION` to `8.30.1`.
* Update `frontend/` dependencies (`next` `16.4.6`, `tailwindcss` `4.3.5`, `@types/react*` `19.3.0`, pinned `@playwright/test` `1.59.1`, and compatible runtime packages) with zero `npm audit` findings, and document changes in the [version audit for that revision](https://github.com/McEveritts/AetherFlow/blob/e8d7c49bebe4e94c5a9e7ef21b8230d5592157a1/docs/codebase-version-audit-2026-11-13.md).

### Service Version Probes, Installers & Frontend Polish

* Restrict generic live git version probing in `af-services` to `git`-sourced packages with `-c safe.directory=*`, add `apt_receipt_matches_live_debian_revision` receipt reconciliation, and refresh `version_command` entries in `backend/config/package_automation.json` across 13 packages while keeping `piped` and `invidious` probes unchanged.
* Require `MainPID == 0` for `failed` units in `systemd_unit_inactive`, guard `$LOGFILE` redirections with `${LOGFILE:-/dev/null}`, split `installpackage-listenarr` `jq` filters onto single lines, and harden `installpackage-kasmvnc` TLS credential copying, state-dir symlink checks, and rollback scratch cleanup ordering.
* Clarify `FileshareTab` chunk-streaming messaging (`5 MiB Chunk Streaming · 50 MiB Max`) and clamp all four Recharts chart tooltips in `StreamingTab` inside viewbox and viewport bounds; resolve unclosed `sqlite3.connect` handles and align mock `systemctl` fixtures across the Python installer test suite.

---

## Nightly Patch Notes — November 13, 2026 — Streaming Proxy Timeouts

* Replace the subdomain proxy's 60-second total HTTP deadline with a 10-second connection timeout. Long-lived Jellyfin, media, and download response bodies can continue streaming beyond 60 seconds while connection setup remains bounded.
* Set the Apache setup template's proxy I/O timeouts to 3600 seconds, including local HTTP ingress and all HTTPS proxy mappings, so future setups retain streaming-friendly timeouts.
* Existing hosts need their Apache timeout settings updated separately. API binaries retain their original client behavior until upgraded; routing the Jellyfin hostname directly to its loopback listener can provide an immediate workaround.

---

## Nightly Patch Notes — November 11, 2026 — Release Test Isolation & Multi-Ecosystem Vulnerability Cleanup

* Make the runner's rclone version-extraction regression use an isolated package catalog and mock executable while preserving the production version regex and receipt-certification assertions. The release tests no longer depend on rclone or AetherFlow being installed on the CI host.
* Restore the test's catalog environment before checking its result so an assertion failure does not leak fixture configuration to later tests. Keep production probes and all release security gates unchanged.
* Update the YouTube installer fixtures for Piped's clean build environment, trusted Rust toolchain lookup, and running-proxy provenance checks. Exercise the real source-copy and artifact-certification paths, including rejection of a proxy running from a stale path, while retaining the loopback listener guard.

### Rust Control Plane Advisories & Policy

* Upgrade `jsonwebtoken` from `9.3.1` to `10.4.0` with the `aws_lc_rs` cryptographic backend to remediate `GHSA-h395-gr6q-cpjc` (`CVE-2026-25537`), a type-confusion authorization bypass advisory, without re-introducing `rsa` 0.9 transitive dependencies.
* Upgrade `rsa` from `0.9.10` to `0.10.0` in `af-api` OIDC RS256 key management (`PrivateKey`/`PublicKey` and minimal RFC 7518 `Base64urlUInt` component encoding) to remediate `RUSTSEC-2023-0071` (`CVE-2023-49092`), and remove the `RUSTSEC-2023-0071` advisory exception from `backend-rs/deny.toml`, `.github/workflows/security.yml`, and `.github/workflows/release.yml`.
* Add `bzip2-1.0.6` to the explicit SPDX license allowlist in `backend-rs/deny.toml` for `libbz2-rs-sys`.

### Frontend & NPM Workspace Advisories

* Add semver-scoped workspace `overrides` in `package.json` and regenerate `package-lock.json` to upgrade vulnerable transitive ranges to `glob` `14.0.4` (`GHSA-3g3m-2fjr-6pw4` / `CVE-2026-118773`), `minimatch` `11.0.6` (`GHSA-g3hv-75wg-m249` / `CVE-2026-118764`), and `deepmerge` `4.1.2` (`GHSA-gcqx-w48m-w2h4` / `CVE-2026-93753`) while preserving `minimatch` `3.x` compatibility for ESLint 9.

### Legacy Go Backend Advisories, SAST & Security Gate

* Upgrade `golang.org/x/net` to `v0.62.0` (`GO-2026-6860` / `CVE-2026-78661`, `GO-2026-6866` / `CVE-2026-97045`) and `golang.org/x/crypto` to `v0.58.1-0.20261109165751-4e10f38b063d` (`GO-2026-5932`).
* Remove the unauthenticated `net/http/pprof` import and `127.0.0.1:6060` listener from `backend/main.go` (`G108` / `CWE-200`), migrate `AppSubdomainProxyMiddleware` from deprecated `ReverseProxy.Director` to `ReverseProxy.Rewrite` (`SA1019`), clean operator-configured filesystem paths (`G703`), and align Go 1.26 security gate tooling (`gosec` `v2.30.0`, `staticcheck` `v0.8.2`, `govulncheck` `v1.9.0`) in `.github/workflows/security.yml`.

---

## Nightly Patch Notes — November 10, 2026 — SQLite Security, Open Canvas UI & Marketplace Lifecycle

Marketplace lifecycle, installer reliability, update certification, and diagnostic-safety improvements since `2d3715e4` (`v4.0.0-nightly.101.2`). These notes describe source changes; they do not claim successful live installation of every catalog application.

### SQLite Security Follow-up

* Upgrade the bundled SQLite dependency family through `rusqlite` 0.41.1, `r2d2_sqlite` 0.36.0, and `libsqlite3-sys` 0.39.1 to address RUSTSEC-2026-0459 (CVE-2026-119375), a local crafted database/WAL information-disclosure advisory.
* Require bundled SQLite 3.54.0 or newer in a runtime regression test. Preserve checked unsigned-integer SQL conversions through the driver's `fallible_uint` compatibility feature, with coverage for maximum signed values, ordinary offsets, and rejected negative values.
* Keep existing database migrations, WAL reader isolation, and all advisory-policy exceptions unchanged. This follow-up does not add new advisory exemptions, deploy to running hosts, or restart services.

### Release-Core Compatibility

* Replace positional lifecycle completion diagnostics with named fields across the shared release core, privileged runner, and job coordinator. Preserve completion identity, outcome details, timestamp handling, and persisted secret redaction.
* Resolve strict release-core Clippy failures without relaxing lint or security gates, and remove an ineffective runner lint attribute.

### Open Canvas UI Included

* Include the existing open-canvas UI nightly: continuous obsidian surfaces, the unboxed luminous logo, a docked collapsible sidebar, improved keyboard focus, and clearer mobile navigation state.
* Reflow constrained McBrowser and Audit tables into labeled ledgers, improve overlay/dropdown positioning and settings navigation, preserve background uploads, and dismiss transient file dialogs when leaving their tab.
* Restore native Settings submission, preserve draft edits, clarify semantic action colors, simplify duplicate controls, and align Services controls and stopped-service counts.
* Known UI follow-ups remain: a narrow Streaming tooltip can clip by 17 CSS pixels, and File Share copy still confuses its per-file limit with transport chunk size. Visual review used synthetic fixtures rather than live-backend or physical-touch certification.

### Marketplace Updates & Inventory

* Keep authenticated installed-app inventory distinct from the public, redacted catalog. Session expiry and unavailable inventory no longer silently turn installed apps into provisioning candidates.
* Preserve a previously known update while reporting release-check freshness and discovery errors separately. Coalesce noisy package-progress inventory refreshes while refreshing terminal outcomes immediately.
* Track accepted jobs by lifecycle identity, retain terminal outcomes, and reconcile polling, event updates, interrupted requests, and authentication changes without accepting stale completion signals.
* Require an admitted target and matching achieved version before certifying an update. Use explicit candidate receipts, strict commit identities, and complete component manifests rather than treating any successful process exit as proof of the requested update.

### Installer & Recovery Reliability

* Harden Rclone GUI/service compatibility, credential handling, target selection, staged replacement, and rollback of both the primary and VFS services.
* Improve Piped component provenance and transactional recovery, Invidious build diagnostics and scratch preflight, KasmVNC TLS/runtime setup, and FileBot lifecycle handling.
* Align release/version tracking for Calibre-Web, Listenarr, Maintainerr, McVNC, Organizr, pyLoad, Readarr, Seedcross, Tautulli, Uptime Kuma, and the supported Servarr applications.
* Make release discovery more resilient to unavailable upstream metadata and GitHub rate limits; distinguish ordering from exact installed-version identity.
* Route privileged host changes through the runner, strengthen lifecycle admission/finalization and cancellation handling, and retain recovery evidence when restoration cannot complete.
* Clean up partially captured runtime snapshots after capture failure without deleting backups needed for an incomplete rollback. Check scratch capacity before destructive work.

### Diagnostic Safety

* Restrict Marketplace lifecycle diagnostics to human administrators. Dedicated and legacy plugin read scopes retain authorized inventory access without gaining operator-only failure details.
* Apply shared sensitive-key rules to scalar fragments, containers, and persisted diagnostics, including long Unicode-escaped keys and repeatedly wrapped receipts. Preserve genuinely closed quoted command context while masking credential tails.
* Sanitize durable failure receipts and authenticated API/WebSocket diagnostics, including multiline and whitespace-leading quoted values, attached curl credentials, partially masked values, encoded sensitive keys, and malformed or truncated sensitive containers. Remove intermediate diagnostic debug output.
* Keep detailed Python and awk receipt masking consistent. When neither interpreter is available, redact complete diagnostic fields rather than risk leaking sensitive suffixes; the receipt remains valid JSON with its numeric exit code.
* Bound receipt fields without SIGPIPE-induced exits or operating-system argument-size failures, including long installer diagnostics.
* Expand Rust, Python, and frontend regression coverage for target certification, recovery cleanup, diagnostic masking, inventory boundaries, and lifecycle reconciliation.

### Rollout Notes

* Keep the API, runner, shared installer helpers, package scripts, catalog metadata, and frontend on the same release revision.
* A branch push triggers the existing nightly build/publication workflow; it does not itself verify or authorize a live host update or service restart.
* Automated source/fixture checks are recorded, while independent external manual verification and live rollout certification remain uncompleted for this entry.

---

## Nightly Patch Notes — November 10, 2026 — Open Canvas UI

This UI-focused nightly refresh improves the dashboard's open-canvas presentation, responsive layouts, and operator controls. It does not include the separate Marketplace lifecycle, backend, or package-installer changes under development.

### Interface & Navigation

* Extend the continuous obsidian canvas across operational tabs and sign-in, consent, and shared-file screens, using aligned content and subtle separators instead of floating page-card islands.
* Preserve the unboxed luminous AetherFlow logo, docked collapsible sidebar, and cyan, indigo, fuchsia, emerald, and amber status accents.
* Improve sidebar pinning, keyboard-focus expansion, and active-section feedback in the mobile navigation menu.
* Keep the McBrowser workspace mounted when navigating between tabs so returning to it preserves workspace state.
* Dismiss transient McBrowser dialogs when navigating away, releasing their focus trap without interrupting background uploads.

### Responsive Controls & Readability

* Reflow McBrowser workspace selections and Audit Trail records into labeled ledgers when available content width is constrained; wrap long identities and paths while keeping actions within reach.
* Improve viewport-aware dropdown and account-menu positioning, scrollable settings navigation, visible scroll controls, and keyboard access.
* Restore native Enter-key submission through the single Settings save action, keep focused settings tabs visible, and preserve manual rail scrolling during resize.
* Clarify approval/rejection button accents, use dark-glass checkboxes, improve modal focus handling, and reduce redundant quota and settings controls.
* Retain the latest Services Connection-control alignment fix and make stopped-service filter counts consistent with the displayed list.

### Scope & Rollout

* This release changes the frontend and release-note/validation plumbing only. Existing backend code, installer scripts, catalog metadata, and Marketplace lifecycle behavior are not upgraded by this change set.
* Nightly artifacts retain the existing `v4.0.0-nightly.<run>.<attempt>` naming and prerelease status. Publishing an artifact does not update running hosts or authorize a service restart.
* Automated publication now includes these patch notes and checks frontend test-file TypeScript in addition to lint, unit tests, and static-export compilation.

### Known Follow-ups

* A pointer-triggered transferred-data tooltip can clip at the right edge of the 390px Streaming view. The recorded narrow-viewport case clips by 17 CSS pixels.
* File Share still labels its 50MiB per-file limit as “50MB Chunk Streaming” while separately describing 5MiB transport chunks; copy clarification remains pending.
* The independent visual review used synthetic fixtures. It does not certify live backend integrations, real uploads, physical-touch behavior, or every production service.

---

## CHANGELOG v4.0.0 - Pure-Rust Control Plane, Leptos WASM Dashboard, Peer Clustering & 77-App Bare-Metal Catalog
_Released November 25, 2026 (tag `v4.0.0`, commit `ed38a843`) — promotes the `nightly` Rust + WebAssembly platform to `master` (`stable`) (`v3.2.7...v4.0.0`)._

AetherFlow v4.0.0 completes the full rewrite and Zero-Go cutover from the legacy Go + Redis + embedded Next.js stack to a pure-Rust 12-crate control plane (`backend-rs`) paired with a 4-crate Leptos Rust WebAssembly dashboard (`frontend-rs`) served as external `web/dist` assets. Since `v3.2.7`, this release introduces Peer Clustering with NFSv4.2 media sharing and remote Jellyfin 12.4 transcode offloading, Native McBrowser (`af-files`), native Rust LibreSpeed (`af-librespeed`), canonical streaming history and portability, WireGuard/Tailscale management, isolated Sigstore/SLSA-verified self-updates, a hardened plugin sandbox, and an expanded 77-application bare-metal catalog.

**By the numbers (`v3.2.7...v4.0.0`):** 371 commits (`git rev-list --count v3.2.7..v4.0.0`) · 2,233 files changed (+655,777 / −257,910 lines) · 16 Rust crates (12 in `backend-rs/` compiling 4 binaries + 4 in `frontend-rs/`) · 77 bare-metal Marketplace apps across 7 UI categories (9 internal catalog tags; +5 new apps) · 9 opt-in declarative Rust package recipes · SQLite schema migrations 20–27 · 0 Go files.

### Highlights
* **Pure-Rust Control Plane & Zero-Go Cutover**: Replaced the Go backend, Redis runtime, Go plugin SDK, and embedded Next.js SPA with a 12-crate Rust workspace (`backend-rs`) compiling `aetherflow-api`, `af`, `speedtest-backend`, and `af-transcode`, paired with the 4-crate Leptos 0.8 WASM dashboard (`frontend-rs`) shipped in `web/dist`.
* **Peer Clustering & Remote Jellyfin Transcoding**: Pairs independent Debian 12/13 or Ubuntu 22.04/24.04 servers over a dedicated `afpeer0` WireGuard mesh with 8-area delegated grants and remote dashboard switching, plus NFSv4.2 media folder sharing (`/v1/peer-storage`) and remote Jellyfin 12.4 `ffmpeg` offloading via `af-transcode` (**Debian 13 `trixie`**).
* **Native McBrowser (`af-files`)**: Capability-scoped tenant file manager with `openat2` confinement, 64 GiB resumable TUS uploads, ETag-guarded 10 MiB UTF-8 editing in a native Rust/Leptos code editor, 9-format archives, previews, password-protected public shares, and FlowAI smart search.
* **77-App Bare-Metal Catalog & Native LibreSpeed**: Expanded to 77 apps across 7 UI categories (9 internal catalog tags; +5: **Palate**, **Maintainerr**, **Tailscale**, **Piped** *(Experimental)*, **Invidious** *(Experimental)*), replaced Go `speedtest-go` with `af-librespeed`, and hardened installer pinning, receipts, and rollbacks.
* **Isolated Self-Updater & SLSA v1 Provenance**: Pull-based atomic `af-release` updates run inside per-launch transient systemd units with WAL-safe pre-swap SQLite snapshots, `/proc/<pid>/exe` verification, and zero-PyPI Sigstore Rekor v1/v2 + SLSA v1 provenance verification.

### Architecture
* **12-Crate Rust Control Plane (`backend-rs`)**: `af-models`, `af-files`, `af-db`, `af-hardware`, `af-runner`, `af-release`, `af-host`, `af-cli`, `af-services`, `af-api`, `af-librespeed`, and `af-transcode` built on Rust `1.99.1`, Axum `0.7`, and Tokio `1.43` with zero-sudo privilege separation over `/run/aetherflow/runner.sock` (`aetherflow-runner.service`).
* **Zero-Go & External Leptos WASM Dashboard (`frontend-rs`)**: Decommissioned `backend/`, `frontend/`, `plugins/sdk-template/`, and Go LibreSpeed patches; Trunk compiles `af-web-core`, `af-web-worker`, `af-web-ui`, and `af-web-app` into external `web/dist` assets served directly by `aetherflow-api` (or `STATIC_DIR`) with no Node.js daemon.
* **Bundled SQLite WAL & Native Telemetry**: Eliminated Redis via split `rusqlite` WAL writer (`max_size(1)`) and read-only (`max_size(8)`) pools, added native NVML FFI (`libnvidia-ml.so.1`) GPU telemetry in `af-hardware`, moved runtime catalogs to canonical root `config/`, and embedded a zero-CDN OpenAPI 3.1 viewer at `/api/v1/public/swagger/`.

### Peer Clustering
* **Dedicated WireGuard Peer Mesh (`afpeer0`)**: The **Cluster** tab pairs independent Debian 12/13 or Ubuntu 22.04/24.04 servers via single-use 10-minute pairing strings and 6-digit verification codes, tracking link health, RTT, and protocol compatibility with DNS-pinned pairing SSRF protection (`AF_PEER_ALLOW_PRIVATE_PAIRING_URLS` opt-in for private LAN/VLAN origins) and auto-installed `wireguard-tools`.
* **Scoped Grants & Remote Server Switching**: Zero access by default across 8 areas (`services`, `marketplace`, `settings`, `files`, `users`, `network`, `updates`, `transcoding`); header server switcher proxies remote management with `< 1 s` cancellation of active HTTP/WS proxy streams and remote transcodes on grant/link revocation plus offline revocation reconciliation.
* **NFSv4.2 Media Sharing (`/v1/peer-storage`, Debian 13 `trixie`)**: Exports and mounts media folders exclusively over `afpeer0` via runner-managed systemd `.mount` units with auto-installed `nfs-kernel-server`/`nfs-common`, 15-second `.af-peer-sentinel` health gating, read-only default (`ro,root_squash`), and Plex `autoEmptyTrash=0` protection.
* **Distributed Jellyfin 12.4 Transcoding (`af-transcode`, Debian 13 `trixie`)**: Offloads Jellyfin 12.4 `ffmpeg` jobs to paired workers via `/usr/lib/aetherflow/transcode/ffmpeg` shim and hardened `af-transcode-worker.service` (`User=jellyfin`, `PrivateNetwork=yes`, secret-free `/etc/aetherflow/transcode.env`), with weighted dispatch, auto-clamped concurrency, 1-second parity tests, and `jellyfin-ffmpeg` version alignment.
* **Read-Only CLI Diagnostics**: Added `af cluster diagnose <link>` (`AfCommand::Cluster`, where `<link>` is a link ID, exact display name, or case-insensitive display name shown in **Cluster**) to inspect peer links, WireGuard handshakes, grants, exports/mounts, transcode state, and audit trails.

### Marketplace & Packages
* **77-App Catalog (+5 Packages)**: Grew from 72 to 77 bare-metal packages across 7 UI categories (mapped from 9 internal catalog tags: `Media`, `Downloaders`, `Cloud`, `Network`, `Utilities`, `Monitoring`, `Security`, `Automation`, `DevOps`), adding **Palate**, **Maintainerr**, **Tailscale**, **Piped** *(Experimental)*, and **Invidious** *(Experimental)*.
* **9 Opt-In Declarative Rust Recipes**: `af-runner` includes 9 verified shell-free recipes (`fail2ban`, `quassel`, `threadfin`, `znc`, `xrdp`, `x2go`, `netdata`, `mergerfs`, `rclone`) opt-in via `AETHERFLOW_ENABLE_RUST_PACKAGES=1`, while locked Bash installers remain the default engine.
* **Native Rust LibreSpeed (`af-librespeed`)**: Replaced `speedtest-go` with `bin/speedtest-backend`, enforcing `X-AetherFlow-Proxy-Token` HMAC auth, `librespeed.socket` activation, universal HTTP/1.1 & HTTP/2 `GuardedBody` deadlines, `O_NOFOLLOW` confinement, `0600` SQLite WAL telemetry with positional-`pread` BoltDB v2 migration, and legacy 22-char `base64url` share-link resolution.
* **Lifecycle Certification & Recovery**: Enforced exact APT/npm/git version pinning, pre-extraction archive validation, HTTP readiness probes, transactional rollback snapshots, explicit retained-data purge, and redacted JSON failure receipts across installers (including Dispatcharr, Rclone, Pi-hole, Listenarr, The Lounge, Unmanic, Flood, and ruTorrent).

### McBrowser
* **Capability-Scoped Tenant Storage (`af-files`)**: Linux `openat2` directory-descriptor confinement under `/var/lib/aetherflow/mcbrowser/user-<id>` (`0700`) with `RESOLVE_NO_XDEV` mount-boundary guards on recursive deletion, atomic byte-quota reservations, and durable `account_storage_cleanup` recovery on user deletion.
* **Uploads, Native Code Editor & Archives**: Direct uploads (`<= 64 MiB`), resumable TUS chunked uploads up to 64 GiB (4 MiB chunks), ETag-guarded UTF-8 editing up to 10 MiB in a native Rust/Leptos editor (45 syntax modes, 17 themes, Markdown/MathML preview), 9-format archive creation/extraction, media/document previews, password-protected public shares, and FlowAI smart search.

### Streaming
* **Canonical History, Patterns & Drilldowns**: Migrations 20 and 24 add verified streaming history across Jellyfin, Plex, and Emby with server-identity verification, 15-second observation intervals, rolling/calendar/custom windows, snapshot-isolated cursors, activity/concurrency patterns, drilldowns, and async Jellyfin/Emby library/genre enrichment.
* **Imports, Reconciliation, Portability & MediaFlow**: Added 500-event batch imports (JSON, Plex, Tautulli), preview-and-backup-gated reconciliation, 8 MiB JSON portability archives (with `omittedSamples` disclosure) and 128 MiB streaming CSV exports, plus MediaFlow queue inode/ctime source identity binding and retry recovery.

### Networking & Ingress
* **WireGuard & Tailscale Network Tab (`/api/v1/admin/network/*`)**: Persistent `wg0` peer enrollment with one-time in-memory keypair/QR handoff and atomic `wg syncconf` + `0600` config persistence, alongside Tailscale login/logout, advertised subnet routes, and exit-node IP management.
* **Streaming Subdomain Gateway & Ingress**: Replaced the subdomain proxy's 60s total deadline with a 10s connect timeout (and raised Apache setup template proxy I/O timeouts to 3600s), standardized 10 gateway-protected apps (including ruTorrent via `/etc/aetherflow/rutorrent-proxy-token`), and hardened `.aether.local` split-horizon DNS, Certbot SAN sync, and base-domain retries.

### FlowAI
* **Multi-Provider Routing & Guardrails**: Provider-agnostic Rust routing for Gemini, OpenAI, Anthropic, and local runtimes (LM Studio, Ollama, Anthropic-Local) with AES-256-GCM credentials, updated model allowlists, admin-only cloud provider access by default (`AF_AI_ALLOW_USER_CLOUD_PROVIDERS=1` opt-in), local key isolation, endpoint-rebinding protection, and `AI_SELF_TARGET_REJECTED` / DNS-pinned SSRF checks.
* **Human-Gated Approval Inbox**: AI-proposed service restarts/stops queue into `pending_actions` with transactional persistence, deferred transient restart receipts for core control-plane units, and audit logging.

### Security & Supply Chain
* **Auth, OIDC & Crypto Hardening**: Unified `verify_active_session_on_conn` revocation/session checks across HTTP, WebSocket, gateway, `/metrics`, and OIDC `/authorize`; enforced `>= 32`-byte `JWT_SECRET`, 64-hex `AES_MASTER_KEY` parity, bcrypt 2FA recovery codes (rejecting legacy unsalted SHA-256 hashes), first-admin onboarding bootstrap tokens, and OIDC PKCE + device-authorization consent.
* **Dependency & Advisory Remediation**: Upgraded `jsonwebtoken` to `10.4` (`aws_lc_rs`, `CVE-2026-25537`), `rsa` to `0.10` (`RUSTSEC-2023-0071`), and bundled `rusqlite` `0.41.1` / SQLite `>= 3.54.0` (`RUSTSEC-2026-0459`), plus resolved `RUSTSEC-2026-0592`.
* **Host Confinement & Sigstore Provenance**: Hardened `aetherflow-api`/`aetherflow-runner` systemd units and vendor drop-ins, `O_NOFOLLOW` + `flock` log/backup confinement, and zero-PyPI Sigstore verification (`deploy/verify-provenance.py`) supporting Rekor v1 (`dsse`) and Rekor v2 (`rekor-tiles` `dsseV002` + RFC 3161 TSA) with SLSA v1 attestations.

### Self-Update & Release Engine
* **Isolated Transient Self-Updater**: `af-release` (default) and `deploy/release-manager.sh` execute inside per-launch `aetherflow-self-update-<command>-<channel>-<8hex>.service` units via `systemd-run --collect` so restarting `aetherflow-runner` and `aetherflow-api` never interrupts upgrades, writing private `0600` durable receipts.
* **WAL-Safe Snapshots, Verification & Multi-Arch Assets**: 4-tier SQLite DB path resolution, read-only online `.backup` with `PRAGMA integrity_check`, `/proc/<pid>/exe` running-binary checks, `.recovery_state.json` post-swap rollback guards, `stable`/`nightly` channel consolidation, and signed `amd64`/`arm64` bundles, `armv7` standalone LibreSpeed, and bootstrap archives.

### CLI & Provisioning
* **Unified `af` Administrative CLI (`af-cli`)**: Single Rust binary (`bin/af`) covering `package`, `service`, `quota`, `sandbox`, `release`, `backup` (`af-host` snapshots, `.manifest.json`/`.sha256`, chunking, confirmed staged restore), `maintenance` (`tune`, `sentinel`, `clean-logs`, `showspace`), `hosts`, and read-only `cluster diagnose <link>` (`<link>` accepts link ID, exact display name, or case-insensitive display name shown in **Cluster**).
* **Resumable `af provision` (`STATE_VERSION=2`)**: Tracks all 34 canonical setup steps with 14 Rust-native foundation steps (6 run by default), PID locking, preflight checks, and `.aetherflow-sha256` sidecar config overlays.

### Plugins
* **Transient `DynamicUser=yes` Sandbox**: `af-runner` launches managed plugins in isolated `aetherflow-plugin-<id>.service` units requiring cgroup v2 and `systemd >= 249` with `SocketBindDeny=any`, `IPAddressAllow=localhost`, allocated ports `21000..=21999`, and read-only rotating `AETHERFLOW_PLUGIN_TOKEN_FILE` tokens with permission-bound `api_scopes`.
* **Sandboxed UI & Rust SDK**: Plugin UIs render inside `<iframe sandbox="allow-scripts">` via a `postMessage` bridge and 2 MiB bounded reverse proxy; ships `plugins/telemetry-inspector/` and the Rust-only `plugins/sdk-template-rust/` scaffold.

### UI/UX & Accessibility
* **Open-Canvas Obsidian WASM Dashboard**: Continuous obsidian surfaces, unboxed luminous logo, docked collapsible sidebar, UTC-aligned Overview charts across 6 telemetry windows with server-side history aggregation, and live WebSocket telemetry.
* **Operator Polish & Accessibility**: Labeled responsive ledgers for McBrowser and Audit Trail, keyboard-focusable scrollable Cluster transcode and Network tables, editor contrast/themes, steady connection beacons, and safe cancellation of superseded Network/public-share reads and plugin HTTP 401 handling.

### Testing & CI
* **Zero-Go & Supply-Chain Gates**: `ci.yml`, `security.yml`, `release.yml`, and `tests/test_zero_go_cutover.py` enforce zero tracked Go files alongside locked `cargo fmt`, `cargo clippy -D warnings`, `cargo audit`, `cargo deny`, and `gitleaks` `8.30.1` across all Rust workspaces.
* **Parallelized Multi-Arch & Multi-Browser Suites**: Parallel CI with `cargo-nextest`, 4-shard work-stealing Python test runner across 68 test files, 387-check static E2E contract harness, 39 Playwright specs across Chromium/Firefox/WebKit, native `ubuntu-24.04-arm` ARM64 release runtime checks, and ignored systemd self-update survival tests.

### Breaking Changes & Upgrade Notes
* **Migration 26 (Legacy Clustering Retired)**: Permanently drops `cluster_nodes`, `cluster_enrollment_tokens`, and `cluster_commands`, retiring `CLUSTER_*` environment variables (`CLUSTER_MODE`, `CLUSTER_MASTER_ADDR`, `CLUSTER_PSK`, `CLUSTER_CA_CERT`, `CLUSTER_SERVER_CERT/KEY`, `CLUSTER_CLIENT_CERT/KEY`) and `/api/v1/admin/cluster/*` routes. Create a WAL-safe backup (`sudo af backup create`) before upgrading and re-pair servers from the **Cluster** tab.
* **Go, Redis & Next.js Removed**: `backend/`, `frontend/`, `plugins/sdk-template/`, and Redis runtime requirements are gone; production hosts require `python3` and `openssl` (no Go, Node.js, or Redis daemons).
* **Canonical Config & Asset Paths**: Runtime catalogs moved from `backend/config/` to root `config/`, the dashboard moved from embedded `backend/web/dist` to external `web/dist` (or `STATIC_DIR`), and packaged systemd units load `/etc/aetherflow/aetherflow.env` directly (legacy `/opt/AetherFlow/current/backend/.env` unit fallbacks retired; release-manager migrates legacy slots during upgrade).
* **Host Validation, `.aether.local` & `/metrics`**: `host_validation_middleware` implicitly trusts canonical loopback IPs only (list LAN/public IPs in `ALLOWED_HOSTS`); all 10 gateway-protected apps (including `rutorrent`) require admin auth on `*.aether.local` by default (`AF_ALLOW_UNAUTH_LOCAL_LAN=1` opt-in for RFC 1918/link-local/ULA); `/metrics` requires bearer/admin auth unless `METRICS_PUBLIC=1`.
* **Auth Secrets & `rutorrent` Migration**: Production startup fails closed on weak `JWT_SECRET` (`< 32` bytes) or missing `AES_MASTER_KEY`; legacy unsalted 64-hex SHA-256 2FA recovery codes are rejected fail-closed (regenerate bcrypt codes in Security settings); `rutorrent` updates migrate loopback Basic Auth to `/etc/aetherflow/rutorrent-proxy-token.conf`.
* **Upgrading from v3.2.x**: Never start the initial `v3.2.x` -> `v4.x` jump from the pre-isolation Web UI updater; run standalone root `sudo /opt/AetherFlow/current/deploy/release-manager.sh deploy --channel stable` (or an independent `systemd-run` unit) so restarting `aetherflow` cannot interrupt Migration 26 (see `docs/upgrading.md` and `docs/self-update.md`).
* **Channel Consolidation & Apache Timeouts**: Existing hosts should raise Apache proxy I/O timeouts to `3600s` for long-lived media streams; the `experimental` channel is retired and aliases to `nightly`.

### Known Limitations
* **Peer Clustering Scope**: Basic pairing and remote dashboard management support Debian 12/13 and Ubuntu 22.04/24.04 with direct WireGuard reachability (no NAT traversal/relays) and no HA/failover; NFSv4.2 media sharing (`nfs-server.service` bound exclusively to `afpeer0` when exports or transcoding are active) and distributed Jellyfin 12.4 transcoding (not Plex or Emby) require **Debian 13 (`trixie`)**.
* **McBrowser & Streaming Scope**: McBrowser's WASM UI currently hardcodes `"conflict": "error"` on workspace copy/move/rename and lacks Shift-click range selection, explorer-wide keyboard shortcuts/clipboard, and recursive folder drag-and-drop; Streaming UI session controls are enabled for Jellyfin only (Emby item-summary sync returns HTTP `501`); **Piped** and **Invidious** remain experimental and subject to upstream YouTube anti-bot changes.
* **Verification Boundary**: Release notes summarize source changes and automated/fixture CI suites and do not claim live production installation of every catalog application.

---

## CHANGELOG v4.0.0-experimental - Rust Control Plane & Release Manager Fixes
_Direct comparison against `v3.2.7` (`v3.2.7...v4.0.0-experimental`). Superseded pre-release entry: workspace crate counts (`9-crate`), declarative recipe counts (`15`), embedded Next.js bundling, `X-Cluster-PSK`, and `af tune` were updated before `v4.0.0` (12 backend crates, 9 declarative recipes, external `web/dist`, `af maintenance tune`)._

---

### Release Highlights (since `v3.2.7`)
* **Nine-Crate Rust Control Plane, Runner & Admin CLI (`backend-rs`)**: Replaced the Go backend with a nine-crate Rust workspace (`af-models`, `af-db`, `af-hardware`, `af-runner`, `af-services`, `af-release`, `af-host`, `af-cli`, `af-api`) built on Axum and Tokio. Preserves the `aetherflow-api` binary name, `aetherflow-api runner` socket daemon (`/run/aetherflow/runner.sock`), unified `af` administrative CLI binary, embedded Next.js frontend, existing SQLite tables, and password/JWT/AES-256-GCM credential formats.
* **Forward-Ported `v3.2.7` Capabilities**: Forward-ported the 73rd bare-metal Marketplace package (**Tailscale** mesh VPN + `af-systemd-sandbox` exemption), Experimental update channel UI (`SettingsTab.tsx`, `GlassSelect.tsx`), GitHub API 5-minute response cache + `X-RateLimit-Reset` / `Retry-After` rate-limit backoff + branch-head commit SHA fallback + `/releases/latest` redirect fallback (`storage.rs`), and archive permission normalization (`prepare_release_permissions` in `deploy/release-manager.sh` and `af-release`).
* **Declarative Rust Package Executor (`af-runner`)**: Expanded native declarative Rust package recipes to 15 applications (`fail2ban`, `quassel`, `threadfin`, `znc`, `xrdp`, `novnc`, `x2go`, `scrutiny`, `prometheus`, `netdata`, `mergerfs`, `rclone`, `clamav`, `mosquitto`, `syncthing`) with `GenerateSelfSignedTlsCert`, `CaptureDpkgVersion`, pre-start systemd sandboxing, and transactional rollback journaling.
* **Host Maintenance, Smart Backup Consolidation & Staged Restore (`af-host` & `af-cli`)**: Wired `af-services` smart SQLite backups to `af-host` (`OnlineBackupApi` + `.manifest.json` + `.sha256`), added verified staged restore extraction (`af backup restore --staging-root`), ported native host maintenance utilities (`af tune`, `af sentinel`, `af clean-logs`, `af showspace`), and expanded Rust-native bare-metal provisioning steps in `af provision` from 6 to 14 steps.
* **Native Rust Plugin Runtime (`af-services::plugins` & `af-api`)**: Implemented `plugin.manifest.json` discovery and validation, deterministic/dynamic loopback port allocation (`21000..=21999`), plugin-scoped JWT minting (`POST /api/v1/admin/plugins/:id/token`), segment-boundary `api_scopes` RBAC middleware, and streaming reverse-proxy endpoints (`/api/v1/auth/plugins/:id/proxy/*path` and `/plugins/:id/*path`).
* **Release Manager Database Resolution & Safe Backups**: Added `resolve_db_path` in `deploy/release-manager.sh` and `af-release` to resolve the live SQLite path from `AF_DB_PATH`, `/etc/aetherflow/aetherflow.env`, or `aetherflow-api.service` before falling back to `/var/lib/aetherflow/aetherflow.sqlite`. Pre-swap snapshots use `sqlite3 --readonly .backup` / `rusqlite::backup::Backup` with `PRAGMA integrity_check` verification, preserve existing installed systemd units, and download and verify real release artifacts during `--dry-run`.
* **Subdomain Gateway Streaming & Session Validation**: Updated the Subdomain Gateway proxy to stream upstream response bodies instead of buffering them in memory, verify JWT revocation and client session bindings on SSO pass-through requests, and bound refresh token lifetimes.
* **SQLite Connection Sharing & Non-Blocking I/O**: Refactored auth, OIDC, audit log, and settings handlers to share active connections or drop pool guards before nested queries, and moved synchronous filesystem, `systemctl`, SQLite backup, and SHA-256 hashing operations onto blocking worker threads.
* **Cluster, Upload, File Share & Webhook Checks**: Required `X-Cluster-PSK` authentication on `GET /cluster/v1/metrics`, validated cluster heartbeat `node_id` and status fields, enforced cumulative size limits on chunked uploads, added canonical path checks on File Share deletions, and restricted outbound webhooks against private/loopback addresses and redirects.

---

## CHANGELOG v3.2.6 - Stable Nightly Promotion, Remote Desktops & Streaming Reliability
_Promotes the nightly changes since `v3.2.5` to the stable channel._

### Release Highlights (since `v3.2.5`)
* **Remote Desktop Applications**: Added bare-metal KasmVNC, McVNC, and XRDP packages with install/remove lifecycles, service wiring, icons, and regression coverage.
* **Safe Jellyseerr-to-Seerr Upgrades**: Added staged builds and rollback support for in-place migration to Seerr, with installer regression tests.
* **Streaming Reliability**: Improved Jellyfin remote-control capability enforcement, active encoding termination on stop, WebSocket tunnels, and paginated watch-history synchronization with periodic automatic sync.
* **Service Visibility & MediaFlow Controls**: Added application ports and API keys to service cards and a decline action for pending transcode approvals.
* **Security & Project Metadata**: Parameterized sandbox paths, removed environment-specific literals, and refreshed security policy, project metadata, and license attribution.

---

## CHANGELOG v3.2.5 - App Update Engine, Nightly Release Pipeline, Open-Canvas Telemetry & Ingress Consolidation
_Direct comparison against `v3.2.1` (`v3.2.1...v3.2.5`), consolidating in-place Marketplace/Service updates, Nightly release channel orchestration, Open-Canvas UI & LibreSpeed V2, and runtime hardening._

---

### Release Highlights (since `v3.2.1`)
* **Marketplace & Services App Update Engine**: Added end-to-end in-place package updating (`POST /api/v1/admin/packages/:id/update`, `/packages/:id/check-update`, `/packages/updates/check`), live update badges, confirmation modals, and amber `ProgressRing` status across `ServicesTab.tsx` and `MarketplaceTab.tsx`, plus automatic systemd unit stop/restart orchestration in `installer.go` and hardened `Kavita`, `Navidrome`, and `Qui` installers.
* **Nightly Release Channel & Markdown Release Notes**: Wired the `nightly` branch and pre-release channel into `updater.go`, `deploy/release-manager.sh`, and `.github/workflows/release.yml`, replaced the legacy channel selector with `GlassSelect` (`stable` / `nightly`), and added rich Markdown rendering (`FlowAiMarkdown`) with BOM/encoding sanitization for upstream release notes.
* **Open-Canvas Dashboard, Sparkline Hover-Pause & LibreSpeed Obsidian V2**: Redesigned the Overview dashboard and LibreSpeed speedtest stage to a permanent open-canvas layout with an Obsidian V2 completion card and high-BDP tuning, added hover-pause inspection and `0.XX` decimal capping to `Sparkline.tsx`, and removed legacy REST polling in favor of full-duplex WebSocket telemetry.
* **FlowAI Model & Telemetry Context Upgrade**: Updated AI provider catalogs to support OpenAI **GPT-6 / GPT-6.1** and Anthropic **Claude 5.1 / Claude 5.5**, and injected live system telemetry and markdown formatting into FlowAI responses.
* **Apache2 Subdomain Gateway Consolidation & Concurrency Fixes**: Removed the legacy Caddy compatibility layer to standardize on the Apache2 Subdomain Gateway, resolved Apache worker starvation, SQLite ingress contention, auth refresh races, and AI prediction stalls.
* **Systemd, Storage & PWA Cache Hardening**: Configured `ProtectProc=default` in `aetherflow-api.service` with kernel-thread filtering in Top Processes, deduplicated bind-mounts and ramdisks in storage telemetry, fixed `PathSelector` symlink browsing, and upgraded `sw.js` (`aetherflow-cache-v2`) + `embed.go` with network-first HTML revalidation and Next.js RSC flight payload (`index.txt`) resolution.

---

## CHANGELOG v3.2.1 - 69-App Bare-Metal Catalog, Jellyfin Streaming Telemetry, FlowAI Open Canvas & 57-Point Surgical Audit
_Direct comparison against `v3.2.01` (`v3.2.01...v3.2.1`), consolidating catalog expansion, streaming intelligence, ingress hardening, and McSurgeon audit resolutions._

---

### Release Highlights (since `v3.2.01`)
* **69-Application Bare-Metal Catalog (+14 New Native Packages)**: Expanded AetherMarketplace from 55 to **69 bare-metal applications** with idempotent install/remove lifecycles, systemd service units, automation templates, and brand iconography: **Qui**, **Threadfin**, **Dispatcharr**, **Listenarr**, **SeedCross**, **pyLoad**, **Flood**, **Calibre-Web**, **FileBot**, **Unmanic**, **Quassel**, **X2Go**, **Notifiarr**, and **Organizr**.
* **Jellyfin Streaming Dashboard & Bandwidth Telemetry**: Introduced `StreamingMonitor` (`backend/services/streaming_monitor.go`), REST endpoints (`/api/v1/streaming/*`), SQLite playback history persistence, and the dedicated **Streaming** dashboard tab (`StreamingTab.tsx`) featuring live Direct Play vs. Transcode session cards, play statistics, library analytics, and real-time bandwidth telemetry.
* **LibreSpeed Obsidian V2 Theme & Backend Telemetry Patches**: Bundled the custom Obsidian V2 glassmorphic speedtest frontend (`index-modern.html`, `styling/obsidian.css`, `speedtest_worker.js`, custom SVG assets) and Go backend patches (`stats.go`, `telemetry.go`) directly into the `installpackage-librespeed` provisioning pipeline.
* **FlowAI Open-Canvas Overhaul & Docked Sidebar**: Redesigned `AiChatTab.tsx` into a full-viewport open canvas, stabilized primary navigation into a docked left `<aside>` sidebar, unified default Gemini routing on `gemini-4-argon` with automatic model fallback chains, and resolved FileShare & MediaFlow path handling.
* **Master Credential Synchronization & Bootstrap Modularization**: Synchronized operator credentials across the Web UI Onboarding Wizard, password updates, `/root/.master.info`, and automated blueprint/package provisioning (including PBKDF2 WebUI credentials for `qbittorrent-nox`). Decoupled mandatory torrent client installation from `AetherFlow-Setup` so base nodes bootstrap cleanly.
* **57-Point McSurgeon Surgical Audit Resolution**: Resolved 57 security, concurrency, ingress, DNS, hardware telemetry, and UI findings across backend and frontend components.

### Ingress, Auth & Systemd Hardening
* **Apache2 Subdomain Gateway & Certbot SAN Sync**: Consolidated ingress routing onto Apache2 VirtualHosts and the built-in Go `AppSubdomainProxyMiddleware`, automated Certbot SAN certificate synchronization via `af-certbot-sync`, and hardened `.aether.local` and SSO identity header routing (`ingress_handlers.go`, `blueprint_lifecycle.go`, `deploy_orchestrator.go`).
* **Systemd `AF_NETLINK` Sandboxing**: Added `AF_NETLINK` to `RestrictAddressFamilies` in `aetherflow-api.service` so `net.Interfaces()` LAN origin discovery operates cleanly inside strict systemd sandboxing.
* **Session Hijacking & Silent JWT Refresh Fixes**: Prevented false-positive session hijacking invalidations during browser socket rotation and stabilized background silent JWT refresh.

### Telemetry & UI Polish
* **Live GPU & CPU Telemetry**: Enhanced live GPU discovery and utilization polling (`nvidia-smi` and DRM `sysfs`) alongside real-time CPU frequency and thermal sensors in `hardware.go` and `GpuWidget.tsx`.
* **Dashboard & Settings Refinements**: Polished `SettingsTab.tsx`, `ProfileTab.tsx`, and `DataUsageHistoryWidget.tsx` state synchronization, accessibility semantics, and responsive layout density.

---

## CHANGELOG v3.2.01 - Single-Binary Control Plane, Auto-Subdomain Ingress & Real-Time Telemetry
_Direct comparison against `v3.1.5` (`v3.1.5...v3.2.01`), consolidating all architectural, security, packaging, and UI advancements._

---

### Release Highlights (since `v3.1.5`)
* **Whatbox-Style Server Base Domain & Automatic Subdomain Provisioning**: Added `baseDomain` support across Settings, Onboarding Wizard, and environment seeding (`AETHERFLOW_BASE_DOMAIN`). Installing any web-capable Marketplace app automatically provisions `<app>.<baseDomain>` (e.g., `jellyfin.domain.com`) with external access and TLS enabled via the Apache2 Subdomain Gateway, and updating `baseDomain` retroactively syncs existing installed apps.
* **Frame-0 Real-Time Telemetry & Hardware Metric Smoothing**: WebSocket clients now receive an immediate `METRICS_UPDATE` snapshot on connection (`frame 0`) with pre-seeded system/service state, loopback IP-binding tolerance (`127.0.0.1` / `::1` / `localhost`), non-blocking `cpu.Times` delta calculation in `hardware.go`, cached GPU hardware discovery, and two-point sparkline initialization so charts render immediately without waiting or stuttering.
* **Single-Binary Embedded SPA & Privileged Runner Daemon**: Compiled the Next.js static export (`backend/web/dist`) directly into the `aetherflow-api` Go binary (`CGO_ENABLED=0`) and split privileged root operations into a dedicated UNIX domain socket daemon (`aetherflow-runner.service` on `/run/aetherflow/runner.sock`) with strict regex/enum allowlists.
* **Debian 13 (Trixie) & Ubuntu 24.04 Modernization**: Migrated APT repositories to DEB822 `.sources` format with `0644` `/etc/apt/keyrings` permissions for `sqv`, enforced `umask 0022`, preserved execute bits on hoisted workspace `node_modules/.bin` binaries during permission hardening, migrated `sysctl` BBR tuning to `/etc/sysctl.d/99-aetherflow-bbr.conf`, and hardened `vsftpd` TLS and `qbittorrent-nox` PBKDF2 WebUI provisioning.
* **Obsidian V2 Design System & Operator Suite**: Delivered the Obsidian V2 glassmorphic interface with tri-mode navigation, Command Palette (`Cmd+K`), Smart App Switcher, External Access Card with live domain suggestions, Multi-Node Fleet Orchestration, Audit Log & Inbox approval gates, AI Forecasting, and 4-tier E2E verification (387 automated tests).
* **FlowAI Multi-Provider Architecture & MediaFlow Engine**: Finalized provider-agnostic AI routing (Gemini, Anthropic, OpenAI, Ollama, LM Studio) with encrypted credential storage, plus hardware-agnostic MediaFlow transcoding (AMD VAAPI / Intel QSV) and non-destructive `.mediaflow_trash` retention.

### Ingress, Networking & Reverse Proxy
* **Automatic App Subdomain Lifecycle**: `BlueprintLifecycleManager` now resolves `baseDomain` from SQLite settings or environment variables and writes `<app>.<baseDomain>` into `app_ingress_configs` on installation, immediately syncing Apache2 Subdomain Gateway reverse-proxy routes and Certbot SANs.
* **Retroactive Base Domain Sync**: Updating `baseDomain` via `PUT /api/v1/auth/settings` automatically provisions subdomains for all existing installed/running apps and triggers a live Subdomain Gateway and Certbot SAN sync.
* **Apache SSL WebSocket Rewrite Fix**: Updated `setup/templates/default-ssl.conf.template` to proxy WebSocket upgrade requests across all `/api/(.*)` endpoints (`ws://127.0.0.1:8080/api/$1`), fixing `/api/v1/ws` upgrades behind Apache SSL.
* **CORS & Host Validation Auto-Discovery**: Added automatic LAN interface IP and configured `saved_domain` (`http://` and `https://`) registration in `/etc/aetherflow/aetherflow.env` and `HostValidationMiddleware`.

### Telemetry, WebSockets & Dashboard UI
* **Instant WebSocket Snapshot & Transport Ownership**: `maintainSystemState()` pre-populates cached metrics and services prior to accepting connections, and `HandleWebSocket` pushes an immediate initial frame upon registration. Fixed `WebSocketContext` transport ownership so switching between WebSocket (`Hyperspeed`) and REST polling (`Nexus Poll`) cleanly tears down stale timers.
* **Zero-Blocking CPU & Process Telemetry**: Replaced blocking 200ms `cpu.Percent` intervals with non-blocking `cpu.Times` delta math in `GetSystemMetricsCore()`, added monotonic counter guards for Disk I/O and Network throughput, tracked per-PID CPU time deltas across scan windows, and cached `ghw.GPU()` scans after initial boot discovery.
* **Overview & Services Tab Enhancements**: Added full-card click-to-open navigation and public subdomain badges on active services, dynamic partition selection in the Storage widget, and smooth zero-animation Recharts sparklines for high-frequency metric updates.

---

## CHANGELOG v3.1.7 - FlowAI Architecture & Dashboard Optimization
_Generated April 22, 2026 encompassing all commits from v3.1.6 to v3.1.7._

---

### Release Highlights
* **FlowAI Multi-Provider Architecture**: Finalized provider-agnostic routing, per-provider connection testing, and expanded the settings UI to support dynamic model and credential handling for Anthropic, Gemini, and OpenAI.
* **Hybrid File System Browser**: Integrated a secure, controlled "hybrid" file system browser into the AetherMarketplace UI with server-side path-traversal protection.
* **Dashboard Telemetry Refinements**: Upgraded the `WebSocketContext` to bypass polling intervals for genuine real-time `METRICS_UPDATE` broadcasting. Fixed SQLite date parsing to accurately bucket historical Data Usage metrics.
* **Storage Insights**: Introduced a dynamic partition-filtering dropdown to the Storage widget, allowing targeted drive inspection instead of only aggregate views.
* **Immersive UI Polish**: Refactored the Ghost Spacer Sidebar to align icon dimensions, optimized the `GpuWidget` layout to prevent text clipping, and integrated SVGL for fetching dynamic AetherMarketplace logos.
* **Frontend Build Integrity**: Resolved pre-existing TypeScript/build errors in `StorageWidget`, `AppTopologyMap`, and `MediaFlowTab`. Removed the orphaned `LoginOverlay` component.
  * *Hotfix:* Patched a strict type validation mismatch (`e.target.value as AIProviderID`) in `AiChatTab` that blocked Next.js production builds during deployment.

---

## CHANGELOG v3.1.6 - MediaFlow Engine & AetherMarketplace Stabilization
_Generated April 18, 2026 encompassing all commits from v3.1.5 to v3.1.6._

---

### Release Highlights
* **MediaFlow Hardware-Agnostic Engine**: Implemented dynamic AMD (VAAPI) and Intel (QSV) GPU detection with zero-container transcoding mapping directly to optimal `.mkv` targets.
* **Non-Destructive Retention**: Upgraded MediaFlow to utilize a safe `.mediaflow_trash` lifecycle hook, abolishing legacy destructive file deletions.
* **Atomic Deploy Engine & SSO**: Introduced Native SSO, Atomic Deploy Engine functionality, and optimizations to Next.js UI.
* **Update Channels**: Separated stable releases from beta tags natively within the updater.
* **Marketplace Hardening**: Resolves numerous marketplace and script installation errors, adding proper permission escalations and error bubbling.

### AetherMarketplace & Services
* **Error Bubbling & Execution**: Stripped sandbox blockers, automatically set execute (`+x`) permissions, and surfaced `stderr` so failed installations become visible.
* **Sudo Automation**: Automated sudo permissions for the `aetherflow` service user.
* **Prowlarr & Core App Fixes**: Resolved Prowlarr installation extraction error by pointing directly to the update API.
* **UI State Sync**: Jobs now immediately reflect as "installed" or "uninstalled" on the frontend upon script completion.
* **Visual Polish**: Restored missing icons, fixed progress overlay, corrected status labels, and aligned the Services tab aesthetics with the main AetherMarketplace.
* **Systemd Refinements**: Hardened systemd path logic, enforce strict mounts, and deployed fixes to python remote deployment (`deploy_server.py`) scripts.

### Dashboard & Immersive UI
* **Global Glassmorphism**: Synchronized sidebar aesthetics and resolved visual glitches matching the high-glow indigo variants of the login flow.
* **Density-Aware Widgets**: Completed full scaling logic for Storage, Process, and Network widgets to utilize full-screen real estate in Immersive Mode without overlaps.
* **Mission Control Scale**: Optimized the App Topology Map and Data Usage History for ultra-wide and immersive dashboard views, fixing duplicate node renders.
* **Deployment Previews**: Expanded platform preview documentation to a 2x8 grid with 11 distinct aesthetic screenshots.

---

## CHANGELOG v3.1.5 - Immersive Security & Dashboard Evolution
_Generated April 15, 2026 from recent implementation turns._

---

### Release Highlights
* **Enterprise Security**: Implemented full TOTP 2FA support with recovery codes for all local accounts.
* **Dashboard Evolution**: Upgraded the standard layout into an immersive, hardware-aware mission control center with "Hyperspeed" WebSocket performance.
* **UI Consolidation**: Migrated the Profile page into the Settings suite and aligned sidebar styling for brand consistency.
* **Hardware Intelligence**: Shifted from generic static metric reporting to real-time, detected component stats (e.g., live CPU freq).

### Security & Identity
* **Two-Factor Authentication**: Native support for TOTP (Google Authenticator/Authy) in the Go backend (`totp.go`) and Next.js frontend.
* **Update Channel Separation**: Decoupled Stable and Beta update channels. The Stable channel is now strictly restricted to official `mceveritt` authored releases and ignores pre-releases to secure deployment integrity, whereas the Beta channel uses Git Tags.
* **Recovery Logic**: Integrated a secure recovery code system with hashed storage for account restoration.
* **Hardened Login**: Updated the `LocalLogin` workflow to require multi-stage verification when 2FA is enabled.
* **Security Dashboard**: Added a consolidated Security tab for managing authentication factors and sessions.

### New Features & Improvements
* **WebSocket "Hyperspeed"**: Optimized the metrics broadcast/render pipeline to eliminate stuttering in high-frequency monitoring mode.
* **Real-time CPU Polling**: Upgraded CPU frequency tracking to use kernel-level frequency scaling files (`sysfs`) for true "Live" updates.
* **Profile Migration**: Removed the redundant Profile sidebar link and integrated profile management as a sub-tab within Settings.
* **Network Label Clarity**: Renamed "RX" and "TX" to "Downloaded" and "Uploaded" respectively across the dashboard for better human readability.
* **Topology Map Stabilization**: Resolved node jitter in the App Topology Map by refactoring the D3 force-directed graph with persistent coordinate logic.
* **Immersive Mode**: Introduced a new high-fidelity dashboard density mode that utilizes full screen real-estate.
* **GPU Intelligence**: Implemented detectable GPU metric monitoring for both headless and desktop server environments.
* **Sidebar Alignment**: Synchronized sidebar visual styling with the login page for unified glassmorphism aesthetics.

### UI/UX & Control Plane
* **Quick-Access Settings**: Integrated a settings cog wheel directly in the dashboard header.
* **Adaptive Grid**: Refactored the dashboard grid to re-render based on user density preferences (Compact vs. Immersive).
* **Hardware Detection**: Enhanced `ghw`-based hardware discovery for specialized compute devices.
* **Data History**: Introduced the Data Usage History widget for long-term traffic trend analysis.

---

## CHANGELOG v3.1.0 - Gold Release Candidate
_Generated March 15, 2026 from commits since `v3.0.1`._

---

### Release Summary
* **Version**: Promoted the repository to `v3.1.0` for the Gold release candidate.
* **Scope**: Consolidated the post-`v3.0.1` modernization work across the Go control plane, Linux installer/runtime scripts, and the Next.js dashboard.
* **Focus**: Elevated bare-metal readiness, tightened security defaults, and completed the UI transition away from the legacy PHP surface.

### Features
* **Go Platform Expansion**:
  * Expanded the Go backend with auth, services, marketplace, updater, WebSocket, backup, AI, and clustering capabilities.
  * Added local username/password onboarding, dynamic OAuth redirect handling, safer SQLite backup/export flows, and richer package/service verification.
* **Operational Depth**:
  * Grew the marketplace catalog to 37 managed applications with improved install/remove coverage and Web UI routing.
  * Added installer recovery/resume behavior, smarter updater flows that preserve local changes, and broader Debian/Ubuntu hardening across setup templates and service scripts.
* **Observability & Intelligence**:
  * Introduced hardware identifier discovery, real package/service status checks, and AI model selection improvements for Gemini-powered workflows.

### Security Hardening
* **Legacy PHP Removal**:
  * Removed the remaining legacy PHP codepaths, deleted the PHP dashboard, and completed the transition to the Next.js frontend as the sole supported UI surface.
* **JWT & Session Controls**:
  * Hardened JWT handling by refusing to start without `JWT_SECRET`, tightening session-cookie defaults, and reinforcing auth-sensitive/admin-only routes.
* **Defense in Depth**:
  * Closed critical audit findings across service action allowlists, WebSocket origin validation, upload/path traversal protection, dangerous file-extension blocking, backup path validation, and runtime secret hygiene.

### UI/UX Enhancements
* **Dashboard Maturity**:
  * Added missing security, backup, fileshare, profile, and users tabs, along with stronger marketplace and services workflows.
  * Introduced onboarding, skeleton loaders, toast notifications, and more polished authentication flows across the Next.js application.
* **Polish & Responsiveness**:
  * Delivered a Netdata-style dashboard with sparklines, heatmaps, process visibility, disk I/O, swap telemetry, and dynamic hardware identity widgets.
  * Added circular install progress states, cleaner login copy, and broader frontend lint/build cleanup to stabilize the release candidate.

---

## CHANGELOG v3.0.1 - Initial Stable Release
_Changelog updated February 18, 2026_

---

### Version 3.0.1
* **Version**: Set to `v3.0.1`.
* **System**: Initial Stable Release.

### Security & Core Fixes (v3.0.1 Audit)
* **Frontend/Backend Synchronization**:
  * Transitioned all legacy toggle links from insecure `GET` to secure `POST` requests.
  * Implemented `csrf-interceptor.js` to automatically attach CSRF tokens to forms.
  * Secured Gemini API proxy endpoint with CSRF middleware validation.
* **UI/UX Refinements (Glassmorphism)**:
  * Overhauled `slate_stone.css` with advanced backdrop blur, custom scrollbars, glowing borders, and improved accessibility (contrast).
  * Removed deprecated third-party and donation assets from the login experience.
* **Modernization Scaffolding**:
  * Scaffolded Native Go API (`backend/main.go`) structured to read `/proc` directly.
  * Scaffolded Native Next.js App (`frontend/src/app`) mirroring the Glassmorphism aesthetic for the complete dashboard rewrite.
* **Installer Enhancements**:
  * Corrected bash path detection resulting in execution failures during setup.
  * Standardized binary casing (`AetherFlow`) across package uninstall hooks.

---

## CHANGELOG v3.0.0 - AetherFlow Foundation
_Changelog updated February 18, 2026_

---

### Platform Foundation
* **AetherFlow Bootstrap**: Established the `McEveritts/AetherFlow` monorepo, branding assets, `/usr/local/bin/aetherflow` runtime paths, and `AetherFlow-Setup` bootstrap installer.

### Core System Updates
* **CLI Tooling**: Standardized on the `af` CLI (`af install <package>`, `af remove <package>`, `af upgrade`).
* **Authentication**:
  * **Google Sign-In**: Native Google OAuth 2.0 integration for dashboard login.
  * **Remember Me**: Added 30-day persistent session support.
  * **Middleware**: Added authentication middleware across dashboard routes.
* **Gemini AI Integration**:
  * Integrated OAuth 2.0 Service Account authentication and Gemini AI system assistance.
* **Security**:
  * Added CSRF protection middleware and interceptors.
  * Removed deprecated legacy widgets and third-party tracking assets.
