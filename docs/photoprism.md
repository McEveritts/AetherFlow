# PhotoPrism (`af-photoprism`)

AetherFlow installs PhotoPrism natively from official Linux release tarballs (`photoprism/photoprism`) using SQLite and a dedicated unprivileged system account (`photoprism:photoprism`).

## Runtime Layout

- **Application tree:** `/opt/photoprism` (`root:root`, `0755`)
  - Binary: `/opt/photoprism/bin/photoprism`
  - Bundled ML libraries & assets: `/opt/photoprism/lib/`, `/opt/photoprism/assets/`
  - Version receipt: `/opt/photoprism/.af-version`
  - Managed defaults placeholder: `/opt/photoprism/.af-defaults.yml` (`PHOTOPRISM_DEFAULTS_YAML`)
- **Service unit:** `/etc/systemd/system/af-photoprism.service` (binds `127.0.0.1:8406` by default; `ProtectSystem=strict`, `ProtectHome=true`)
- **Configuration:** `/etc/photoprism/photoprism.env` (`root:root`, `0600`)
- **Canonical data root:** `/var/lib/photoprism` (`photoprism:photoprism`, `0750`)
  - Storage (SQLite `index.db`, cache, config, sidecar, albums, backup, users): `/var/lib/photoprism/storage`
  - Originals: `/var/lib/photoprism/originals`
  - Import: `/var/lib/photoprism/import`

## Running PhotoPrism CLI Commands

AetherFlow intentionally does **not** install a `/usr/local/bin/photoprism` symlink. `/etc/photoprism/photoprism.env` is root-only (`0600`) because it stores `PHOTOPRISM_AUTH_SECRET`, and running `/opt/photoprism/bin/photoprism` directly from a shell without that environment causes PhotoPrism to open an empty default database and/or create root-owned SQLite WAL/SHM sidecar files.

Use `systemd-run` as root so systemd loads `/etc/photoprism/photoprism.env` and drops privileges to `photoprism:photoprism` cleanly (no setuid or privileged wrapper required):

### Non-interactive commands (`index`, `status`, `config`, `backup`, `optimize`)

```bash
sudo systemd-run --wait --pipe --collect \
  -p User=photoprism \
  -p Group=photoprism \
  -p WorkingDirectory=/opt/photoprism \
  -p EnvironmentFile=/etc/photoprism/photoprism.env \
  -p UMask=0077 \
  /opt/photoprism/bin/photoprism status
```

Example indexing originals:

```bash
sudo systemd-run --wait --pipe --collect \
  -p User=photoprism \
  -p Group=photoprism \
  -p WorkingDirectory=/opt/photoprism \
  -p EnvironmentFile=/etc/photoprism/photoprism.env \
  -p UMask=0077 \
  /opt/photoprism/bin/photoprism index
```

### Interactive commands (`passwd`, password reset)

Pass `--pty` instead of `--pipe` so PhotoPrism's TTY password prompt works, and specify the target account username (for example `admin`):

```bash
sudo systemd-run --wait --pty --collect \
  -p User=photoprism \
  -p Group=photoprism \
  -p WorkingDirectory=/opt/photoprism \
  -p EnvironmentFile=/etc/photoprism/photoprism.env \
  -p UMask=0077 \
  /opt/photoprism/bin/photoprism passwd <username>
```

## Path Constraints & Operator-Relocated Data

- All configurable paths (`PHOTOPRISM_STORAGE_PATH`, `PHOTOPRISM_ORIGINALS_PATH`, `PHOTOPRISM_IMPORT_PATH`, `PHOTOPRISM_CONFIG_PATH`, and SQLite `PHOTOPRISM_DATABASE_DSN`) must be absolute paths without `//`, `..`, quotes, `%`, `$`, backticks, backslashes, control characters, or leading/trailing whitespace, and may not live under `/tmp`, `/var/tmp`, `/run`, `/proc`, `/sys`, or `/dev` (the service runs with a private `/tmp` and `/var/tmp`). For SQLite URI DSNs, `file:/abs/path` and `file:///abs/path` are accepted; `file://host/...`, paths containing `//` or `#`, and leading/trailing whitespace in the DSN path are refused.
- Relative `PHOTOPRISM_DATABASE_DSN` values are refused because upstream PhotoPrism resolves them against `WorkingDirectory=/opt/photoprism`.
- Shared system roots (`/`, `/etc`, `/opt`, `/srv`, `/usr`, `/var`, `/var/lib`, `/var/www`, `/data`, `/root`), paths under `/home`, `/root`, `/run/user` (blocked by `ProtectHome=true`), `/opt/photoprism`, or `/etc/photoprism`, and shell `export KEY=...` lines in `/etc/photoprism/photoprism.env` (ignored by systemd `EnvironmentFile=`) are refused.
- Upstream PhotoPrism loads `options.{yml,yaml}` last from the resolved config directory (`PHOTOPRISM_CONFIG_PATH`, else `storage/settings` if present, else `storage/config`), and falls back to `defaults.{yml,yaml}` if `PHOTOPRISM_DEFAULTS_YAML` is empty. The installer sets `PHOTOPRISM_DEFAULTS_YAML=/opt/photoprism/.af-defaults.yml` (a non-empty root-owned placeholder) and refuses to proceed if `options.{yml,yaml}` or `defaults.{yml,yaml}` defines any AetherFlow-managed database, HTTP listener/URL, auth/TLS, admin, or directory path key (including `null` or empty values). PhotoPrism itself can write some of these keys (for example `SiteUrl` or TLS options) into `options.yml` via its config options API; if an update is refused for that reason, remove those keys from `options.yml` and set them through AetherFlow instead. Both files must also be owned by root or the `photoprism` user and must not be group- or world-writable. Installing `python3-yaml` is recommended. Without it, a conservative fallback parser reads these files: it accepts block mappings, block sequences and quoted or plain scalars, and refuses flow collections, anchors/aliases, tags, top-level block scalars, multiple documents, tabs, and any whitespace or control character other than an ASCII space. Values nested under other keys are checked only as far as needed to track top-level keys, so some invalid nested YAML is not caught here; PhotoPrism then fails to start and the update is rolled back. With PyYAML, top-level keys must be plain strings (tagged keys such as `!!binary`, which PhotoPrism would decode into option names, are refused). The fallback parser also refuses long plain values that PhotoPrism wrapped onto several lines when it saved `options.yml`; install `python3-yaml` if that happens.
- Only local SQLite databases are managed by the AetherFlow installer (`PHOTOPRISM_DATABASE_DRIVER=sqlite`).
- `/etc/photoprism/photoprism.env` is checked the way systemd reads it: a value ending in a backslash (line continuation), a quoted value that is not closed on the same line, a comment ending in a backslash, and NUL or unusual line-separator characters are refused, because systemd would merge the following lines (for example the forced `PHOTOPRISM_HTTP_HOST=127.0.0.1`) into that value.
- If a fresh install fails and PhotoPrism already wrote files into directories the installer created, rollback keeps those directories and the `photoprism` system user (a warning names this) so no orphaned files are left for a reused UID. Remove them manually or run the uninstaller with `DELETE_DATA=true`.
- **Uninstall with `DELETE_DATA=true`:** AetherFlow purges `/var/lib/photoprism`, `/etc/photoprism`, `/opt/photoprism`, rollback backups, and the `photoprism` system user. Any operator-relocated external paths outside `/var/lib/photoprism` (manually configured in `/etc/photoprism/photoprism.env`) are intentionally **not** auto-deleted during purge to avoid destructive loss of operator media, albums, or external databases; the uninstaller logs any detected external paths so you can remove them manually if desired.
