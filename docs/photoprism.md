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
- Upstream PhotoPrism loads `options.{yml,yaml}` last from the resolved config directory (`PHOTOPRISM_CONFIG_PATH`, else `storage/settings` if present, else `storage/config`), and falls back to `defaults.{yml,yaml}` if `PHOTOPRISM_DEFAULTS_YAML` is empty. The installer sets `PHOTOPRISM_DEFAULTS_YAML=/opt/photoprism/.af-defaults.yml` (a non-empty root-owned placeholder), passes `--http-host`, `--http-port`, and `--defaults-yaml` on `ExecStart`, and refuses to proceed if `options.{yml,yaml}` or `defaults.{yml,yaml}` defines any AetherFlow-managed database, HTTP listener/URL, auth/TLS, admin, or directory path key (including `null` or empty values). PhotoPrism itself can write some of these keys (for example `SiteUrl` or TLS options) into `options.yml` via its config options API; if an update is refused for that reason, remove those keys from `options.yml` and set them through AetherFlow instead. Both files must also be owned by root or the `photoprism` user and must not be group- or world-writable. Before parsing on either the PyYAML or fallback path, a shared fail-closed pre-scan strips at most one leading UTF-8 BOM (`U+FEFF`) and refuses any additional BOM (including a double leading BOM), NUL, control characters (C0 except `\t`/`\n`/`\r`, DEL, C1, `U+0085`, `U+2028`, `U+2029`), zero-width/word-joiner characters, or non-ASCII whitespace. Empty or comment-only files are accepted, whereas multiple YAML documents and null root documents (`---`, `--- # comment`, `~`, `null`, `Null`, `NULL`, `!!null`, `--- ~`, `---\n...`) are refused because `gopkg.in/yaml.v2` zeroes the populated `Options` struct (resetting listener host/port and auth settings). YAML merge keys (`<<` / `tag:yaml.org,2002:merge`) are refused anywhere in the document, every mapping key at any nesting level must be a plain string scalar (tagged keys such as `!!binary` are refused; the fallback parser enforces the string-key rule for top-level keys only), and parse errors report only the exception type and line/column (never raw YAML tokens or values). Installing `python3-yaml` is recommended. Without it, a conservative fallback parser accepts only plain block mappings, block sequences, and single-line quoted or plain scalars, and refuses flow collections, anchors/aliases, tags, block scalars, tabs, lone CR, and multi-line wrapped plain values. Values nested under benign top-level keys are checked only as far as needed to track keys and refuse merge/unsupported constructs; if an invalid nested YAML value slips past the fallback parser, upstream PhotoPrism logs a `SystemError`, keeps the well-typed keys `gopkg.in/yaml.v2` could decode, and continues running (it does not fail to start or trigger a rollback), so install `python3-yaml` whenever `options.yml` contains nested structures.
- Only local SQLite databases are managed by the AetherFlow installer (`PHOTOPRISM_DATABASE_DRIVER=sqlite`).
- `/etc/photoprism/photoprism.env` must conform to a strict, fail-closed subset enforced identically by preflight, env rewrite, and migration: each line (LF or CRLF; bare CR, NUL, UTF-8 BOM, control characters, zero-width/word-joiner characters such as `U+200B`/`U+2060`, and non-ASCII whitespace are refused) must be blank (ASCII spaces/tabs only), a comment whose first non-space/tab character is `#` or `;` (and not ending in `\`), or an assignment matching `^[A-Za-z_][A-Za-z0-9_]*=VALUE$` with no leading whitespace and no whitespace around `=`. `VALUE` must be either unquoted (no leading/trailing whitespace and none of `"`, `'`, `\`, `$`, `` ` ``), a single double-quoted segment `"..."` containing none of `"`, `\`, `$`, `` ` ``, or a single single-quoted segment `'...'` containing no `'` — with nothing after the closing quote. Chained or unclosed quotes, escape sequences (`\"`, `\\`), trailing backslashes, shell `export KEY=...` lines, and duplicate assignments of any AetherFlow-read or -managed key are refused before host mutation (error messages report only the line number, never the value). After readiness, the installer also checks the sockets on the configured port and on default port `2342` via `ss` (when available) and rolls back if the PhotoPrism service (its `MainPID` or a process in the `af-photoprism.service` cgroup; other processes are ignored) is bound outside `AF_BIND_ADDRESS` (a hostname is compared with the addresses it resolves to) or on `2342` when another port is configured. The remover's external-path scan is advisory: when `photoprism.env` contains unsupported syntax it warns that the list may be incomplete.
- If a fresh install fails and PhotoPrism already wrote files into directories the installer created or into pre-existing writable directories, rollback keeps those directories and the `photoprism` system user (a warning names this) so no orphaned files are left for a reused UID. Remove them manually or run the uninstaller with `DELETE_DATA=true`.
- **Uninstall with `DELETE_DATA=true`:** AetherFlow purges `/var/lib/photoprism`, `/etc/photoprism`, `/opt/photoprism`, rollback backups, and the `photoprism` system user. Any operator-relocated external paths outside `/var/lib/photoprism` (manually configured in `/etc/photoprism/photoprism.env`) are intentionally **not** auto-deleted during purge to avoid destructive loss of operator media, albums, or external databases; the uninstaller logs any detected external paths so you can remove them manually if desired.
