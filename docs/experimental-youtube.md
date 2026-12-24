# Experimental YouTube Frontends

Piped and Invidious are experimental entries included in [AetherMarketplace](./marketplace.md)'s 124-package bare-metal catalog (they install on both `stable` and `nightly` release channels). Both run as native bare-metal systemd installations rather than containers.

| App | Marketplace Port | Managed Services | Persistent Configuration |
| :--- | :--- | :--- | :--- |
| Piped | `8280` | `af-piped`, `af-piped-api`, `af-piped-proxy` | `/etc/piped` |
| Invidious | `8281` | `af-invidious`, `af-invidious-companion` | `/etc/invidious` |

Both apps bind to loopback behind **Network → Automatic subdomain ingress & TLS** (`<app>.<baseDomain>`). Configure AetherFlow's `baseDomain` **before** UI/CLI installation (installs fail closed when `baseDomain` is unset) so `https://${APP_DOMAIN}` (`<app>.<baseDomain>`, or `AF_APP_DOMAIN` on direct script installs) is written into frontend/backend configs, and enable **External access** afterward (`external_access_enabled=0` by default). For CLI port overrides use `sudo af package install <app> --port <port>`; `AF_APP_PORT` and `AF_APP_DOMAIN` apply only via `aetherflow-runner.service` environment or direct `sudo env ... bash /opt/AetherFlow/current/packages/package/install/installpackage-{piped,invidious}` (which bypasses `af-runner` locks, quiescence, and `app_ingress_configs`).

## Requirements

- A Debian/Ubuntu server with `systemd` (`youtube_init` APT-installs `postgresql` if absent, and retains it on purge), root access, internet access, scratch disk/inodes (`af_prepare_job_scratch` requires `>= 2048 MiB` and `>= 16384` inodes across scratch, `/opt`, `/var/lib`, and `/var/backups`), and `>= 2 GiB` RAM or swap for upstream compilation.
- **Piped**: `installpackage-piped` APT-installs `openjdk-21-jdk-headless`, `cargo`, and `rustc`, provisions system-wide Node.js 24+ via NodeSource APT (`ensure_node 24`) plus a private `pnpm@10.11.0` toolchain under `/var/lib/piped/tools`, and serves static routes, `/api/`, and `/proxy/` through a dedicated unprivileged Apache instance (`af-piped.service`).
  - On distributions whose default APT repositories lack `openjdk-21-jdk-headless` or ship `rustc < 1.89`, configure a Java 21 APT repository and install a root-owned Rust `>= 1.89` toolchain (under `PATH` or `/root/.rustup/toolchains/*`, `/usr/local/rustup/toolchains/*`, `/opt/rust/toolchains/*`, `/root/.cargo/bin`, `/usr/local/cargo/bin`) before clicking Install, or installation fails closed.
- **Invidious**: Supports Linux `x86_64` and `aarch64`. Its local Crystal `1.22.2` toolchain and companion executable (`v4.0.3` caveat: `installpackage-invidious` downloads `iv-org/invidious-companion` from the mutable `release-master` tag rather than honoring `AF_TARGET_VERSION`) are downloaded from upstream releases with mandatory SHA-256 verification; Invidious itself is compiled from source.

The first installation can take several minutes. Builds run as dedicated service users. PostgreSQL roles, databases, and random credentials are created idempotently; credentials survive reinstall and are omitted from installer logs.

The Invidious companion uses a dedicated 16-character alphanumeric secret, separate from the database password and HMAC key. An incompatible saved `/etc/invidious/companion-key` halts installation rather than silently rotating; back up and remove that invalid key before retrying installation.

## Operations and Limitations

Registration is disabled by default. Use AetherFlow's authenticated ingress and do not expose internal API, proxy, or companion ports directly to the internet. These installers do not create or synchronize upstream application accounts.

Configuration and data live under `/etc/<app>` and `/var/lib/<app>` respectively; sources and binaries live under `/opt/<app>`. Logs are written to `/var/log/aetherflow/install-<app>.log` and the corresponding systemd journals. The install lock is written only after HTTP readiness, companion unit checks, and (for Piped) `certify_piped` verification of all three git HEADs, published JAR/binary SHA-256 digests, and `/proc/<pid>/exe` identity for `piped-proxy`.

- **Ordinary Uninstall (`DELETE_DATA=false`)**: Stops and disables the complete app stack and deletes its systemd unit/drop-in files plus `.af-version` markers while retaining `/opt/<app>`, `/etc/<app>`, `/var/lib/<app>`, service users, and PostgreSQL databases.
- **Explicit Purge (`DELETE_DATA=true` / `--purge` / `?purge=true`)**: Ensures `postgresql.service` is active, drops the app's PostgreSQL database and role (verifying removal), deletes `/opt/<app>`, `/etc/<app>`, and `/var/lib/<app>`, and purges the `<app>` system user via `purge_system_user`. Shared PostgreSQL, Apache, and language runtimes are never purged.
- **Update Tracking**:
  - **Invidious** tracks `iv-org/invidious` Git HEAD (`release-master` for the companion binary in `v4.0.3`).
  - **Piped** tracks all three repositories (`TeamPiped/Piped`, `TeamPiped/Piped-Backend`, `TeamPiped/Piped-Proxy`) using a composite manifest `frontend:<sha>,backend:<sha>,proxy:<sha>` persisted in `/opt/piped/.af-version` and `/opt/piped/.af-components.json`. Any commit change triggers an update, and exact-target installs (`PIPED_TARGET_VERSION` or `AF_TARGET_VERSION="frontend:<sha>,backend:<sha>,proxy:<sha>"`) require all three pins (`af package install` lacks `--target-version`, so run `sudo env AF_TARGET_VERSION="frontend:<sha>,backend:<sha>,proxy:<sha>" af package install piped` via `af-runner`; `PIPED_TARGET_VERSION` applies only via `aetherflow-runner.service` environment or direct root script invocation, bypassing `af-runner` locks/quiescence/`app_ingress_configs`).

YouTube anti-bot checks, IP reputation, and upstream changes can break playback even when local services pass HTTP readiness checks. Local readiness does not establish working video playback. Review upstream Piped and Invidious documentation for additional proxy, token, or network settings, and treat both packages as experimental until validated on your host.

Upstream references:

- [Piped](https://github.com/TeamPiped/Piped)
- [Piped Backend](https://github.com/TeamPiped/Piped-Backend)
- [Piped Proxy](https://github.com/TeamPiped/Piped-Proxy)
- [Invidious](https://invidious.io/)
- [Native Invidious Installation](https://docs.invidious.io/installation/)
- [Invidious Companion](https://github.com/iv-org/invidious-companion)
