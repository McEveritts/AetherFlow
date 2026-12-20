# Ollama (`af-ollama`)

AetherFlow installs Ollama natively from official Linux release archives (`ollama/ollama`) under a dedicated unprivileged system account (`ollama:ollama`), serving its unauthenticated local LLM API strictly on loopback (`127.0.0.1:11434`).

## Runtime Layout

- **Service unit:** `/etc/systemd/system/af-ollama.service` (`0644`, `User=ollama`, `Group=ollama`, `WorkingDirectory=/var/lib/ollama`, `ExecStart=/opt/ollama/bin/ollama serve`).
- **System user & group:** `ollama:ollama` (`--system --user-group --no-create-home --home-dir /var/lib/ollama --shell /usr/sbin/nologin`), added to host `video` and `render` groups when present.
- **Application tree:** `/opt/ollama` (`root:root`, `0755`, read-only to the service user)
  - Binary: `/opt/ollama/bin/ollama` (`0755`)
  - Shared compute runners: `/opt/ollama/lib/ollama/...`
  - Version receipt: `/opt/ollama/.af-version` (committed only after readiness, port-ownership, and `/api/version` verification)
  - Optional CLI symlink: `/usr/local/bin/ollama -> /opt/ollama/bin/ollama` (created only if absent or already pointing there; existing unmanaged binaries are never overwritten)
- **Configuration:** `/etc/ollama/ollama.env` (`0640 root:ollama`; `/etc/ollama` `0750 root:ollama`, loaded via `EnvironmentFile=`, retained across updates and non-purge uninstalls).
- **Canonical state directory:** `/var/lib/ollama` (`0750 ollama:ollama`), with default model weights stored in `/var/lib/ollama/models` (`0750 ollama:ollama`).
- **Install lock:** `/install/.ollama.lock` (written only after service readiness, listener ownership, and `/api/version` match succeed).

## Loopback-Only API (Port 11434, No Web Path)

- **No web ingress (`default_port: 0`):** Ollama has no Apache reverse-proxy vhost or public web path. Sibling packages such as Open WebUI (`af-open-webui`) talk to Ollama over `http://127.0.0.1:11434`.
- **Mandatory `127.0.0.1:11434` bind:** Because Ollama's HTTP API is unauthenticated, the installer enforces loopback-only binding:
  - `AF_APP_PORT` / `AETHERFLOW_APP_PORT` values other than `0` or `11434` are ignored with a warning.
  - `AF_BIND_ADDRESS` refuses any value other than `127.0.0.1` or `127.0.0.1:11434` before any host mutation.
  - Retained `OLLAMA_HOST` entries in `/etc/ollama/ollama.env` are canonically rewritten to `OLLAMA_HOST=127.0.0.1:11434` (with a warning when changed).
  - `af-ollama.service` declares `UnsetEnvironment=OLLAMA_HOST` **after** `EnvironmentFile=/etc/ollama/ollama.env` so manual edits to `ollama.env` cannot re-bind Ollama onto a public interface (upstream Ollama defaults to `127.0.0.1:11434` when `OLLAMA_HOST` is unset).
- **Conflict preflight & post-readiness listener verification:** Before mutating the host, the installer refuses to proceed if an upstream `ollama.service` unit is `active`, `activating`, `reloading`, or `enabled`, or if a foreign process already holds TCP port `11434`. After startup, it verifies `af-ollama.service` owns every listening socket on port `11434` (using `ss`, with a `/proc/net/tcp{,6}` + `cgroup.procs`/process-tree fallback) and confirms `GET http://127.0.0.1:11434/api/version` reports the newly installed version.

## Optional GPU Acceleration (CUDA, Vulkan, ROCm, JetPack 6)

Ollama runs on CPU out of the box and never installs GPU kernel drivers through `apt-get`. When host GPU drivers are already configured, optional acceleration works as follows:

- **NVIDIA CUDA & Vulkan (`amd64` / `arm64`):** Bundled inside the main `ollama-linux-<arch>.tar.zst` archive. On headless NVIDIA hosts where `/dev/nvidiactl` exists and `/usr/bin/nvidia-modprobe` passes strict validation (absolute path, regular non-symlink file, root-owned, not group/other-writable, executable), `af-ollama.service` emits `ExecStartPre=-+/usr/bin/nvidia-modprobe -u -c=0` to initialize `/dev/nvidia-uvm` despite `NoNewPrivileges=yes`.
- **AMD ROCm (`amd64` only):** Provided by the separate `ollama-linux-amd64-rocm.tar.zst` add-on archive.
  - Auto-detected when `/dev/kfd` is present on `amd64` (falls back to base-only with a warning if free disk space or remaining wall-clock time budget is insufficient for ROCm).
  - If ROCm is already installed under `/opt/ollama/lib/ollama`, updates preserve ROCm (refusing low-disk updates with an `AF_OLLAMA_ROCM=0` opt-out hint rather than silently dropping it, while warning and falling back to the base archive if an upstream release no longer ships a separate `-rocm` asset) unless `AF_OLLAMA_ROCM=0` is set.
  - Explicitly controlled via `AF_OLLAMA_ROCM=1` (required; refused on non-`amd64` and fails if space/archive is unavailable) or `AF_OLLAMA_ROCM=0` (disabled even when `/dev/kfd` or an existing ROCm installation is present).
- **NVIDIA Jetson (`arm64`):** When `/etc/nv_tegra_release` contains `R36`, the installer automatically fetches and extracts the `ollama-linux-arm64-jetpack6.tar.zst` add-on. Earlier JetPack releases log a notice and install the main `arm64` archive.
- **Experimental MLX add-on:** Upstream `ollama-linux-amd64-mlx.tar.zst` is intentionally not installed.
- **Systemd hardening:** `af-ollama.service` sets `NoNewPrivileges=yes`, `ProtectSystem=strict`, `ProtectHome=true`, `PrivateTmp=yes`, `ProtectClock=yes`, `ProtectKernelLogs=yes`, `ProtectKernelModules=yes`, `ProtectKernelTunables=yes`, `ProtectControlGroups=yes`, `RestrictSUIDSGID=yes`, `RestrictRealtime=yes`, `LockPersonality=yes`, `RestrictNamespaces=yes`, `SystemCallArchitectures=native`, `CapabilityBoundingSet=`, `AmbientCapabilities=`, and `UMask=0027`. Only `PrivateDevices=no` (GPU device access under `/dev/nvidia*`, `/dev/dri/*`, `/dev/kfd`) and `MemoryDenyWriteExecute=no` (CUDA/ROCm/Vulkan compute JIT) are relaxed, with `RestrictAddressFamilies=AF_UNIX AF_INET AF_INET6 AF_NETLINK`.

## Custom Model Storage (`OLLAMA_MODELS`)

To store model weights on another disk or partition, configure `OLLAMA_MODELS=<path>` in `/etc/ollama/ollama.env` (never symlink `/var/lib/ollama` or `/var/lib/ollama/models`) and re-run install/reinstall so `af-ollama.service` updates `ReadWritePaths=`:

- **Path restrictions (enforced pre-mutation):**
  - Must be an absolute path with no `..`, `//`, whitespace, control characters, `%` systemd specifiers, quotes, or shell metacharacters, and no symlink components anywhere along its path.
  - Refuses `/` and first-level directories (`/data`, `/srv`, `/mnt`, etc.), bare mount roots (`/mnt/<single>`, `/media/<single>` — use a dedicated subdirectory such as `/mnt/ssd1/ollama-models`), protected/ephemeral trees (`/etc`, `/opt`, `/usr`, `/root`, `/home`, `/tmp`, `/var/tmp`, `/var/log`, `/var/cache`, `/var/backups`, `/var/www`, `/var/lib/aetherflow`, `/install`), and other `/var/lib/<app>` trees.
  - Under `/var/lib/ollama`, only `/var/lib/ollama/models` (or subdirectories beneath it) is allowed, because AetherFlow runner snapshots only exclude `/var/lib/ollama/models`.
- **Pre-existing custom directory or mounted models directory:** Must already be a real directory (no symlinked ancestors, verified via `O_PATH | O_DIRECTORY | O_NOFOLLOW` + `os.fstat` without walking its contents) owned by `ollama`. The installer **never** runs `chmod` or `chown` on a pre-existing custom `OLLAMA_MODELS` directory or a mounted `/var/lib/ollama/models` filesystem; if owned by another user, it aborts before mutation with instructions to run `chown -R ollama:ollama <path>` (or choose an absent subdirectory for custom `OLLAMA_MODELS`).
- **Fresh install onto a pre-mounted disk:** If a separate disk is already mounted at `/var/lib/ollama/models` before the first install (when the `ollama` user does not exist yet and the mount root is owned by `root:root`), either:
  1. Pre-create the `ollama` system account with the same flags the installer uses and transfer ownership before installing:
     ```bash
     useradd --system --user-group --no-create-home --home-dir /var/lib/ollama --shell /usr/sbin/nologin ollama
     chown -R ollama:ollama /var/lib/ollama/models
     ```
  2. Or (recommended) mount the disk elsewhere (for example `/mnt/models`) and set `OLLAMA_MODELS=/mnt/models/ollama-models` (an absent subdirectory beneath the mount) in `/etc/ollama/ollama.env` so the installer creates and owns that subdirectory automatically without modifying the mount root.
- **Absent custom leaf:** The parent directory must already exist as a real non-symlink directory (not a shared OS root such as `/var` or `/mnt`). After stopping `af-ollama.service`, the installer creates only the leaf directory atomically (`create_only`, `0750`, owned by `ollama:ollama` via `fchown` on the verified fd) and adds `-<path>` to `ReadWritePaths=` in `af-ollama.service`.

## Symlink Refusal & Ownership Hygiene

- **Symlink refusal:** Symlinks at `/opt/ollama`, `/var/lib/ollama`, `/var/lib/ollama/models`, `/etc/ollama`, `/etc/ollama/ollama.env`, or any ancestor/component of a custom `OLLAMA_MODELS` path are refused with an error naming the offending path (and directing operators to set `OLLAMA_MODELS=<path>` in `/etc/ollama/ollama.env` when `/var/lib/ollama` or `/var/lib/ollama/models` is symlinked).
- **Post-stop `O_NOFOLLOW` directory handling:** `af-ollama.service` is stopped before root touches any subdirectory inside `/var/lib/ollama` or a custom `OLLAMA_MODELS` leaf. Subdirectories are traversed from `/` using `dir_fd` + `O_NOFOLLOW | O_DIRECTORY`, checking `/proc/self/mountinfo` before opening components so mounted filesystems are skipped without `O_RDONLY` opens, and `fchown`/`fchmod` are applied directly on the verified directory descriptor only when owner or mode differs. If `/var/lib/ollama/models` (or custom `OLLAMA_MODELS`) is itself a mount point, it must already be owned by `ollama` (verified via `O_PATH` + `fstat` without walking it); otherwise install refuses before any mutation with `chown -R ollama:ollama <path>`.
- **Same-filesystem recursive ownership check:** After stopping the service, `/var/lib/ollama` ownership is verified with a `dir_fd` + `O_NOFOLLOW` walker that:
  - checks `/proc/self/mountinfo` **before** `lstat`/`open` (and enforces `st_dev` boundaries), warning and skipping sub-mounts without traversing them so `0750` `root_squash` NFS, FUSE (without `allow_root`), read-only, or shared bind sub-mounts never abort updates or get re-owned (a mount directly at `/var/lib/ollama/models` must still be owned by `ollama`, as noted above);
  - updates only entries not already owned by `ollama:ollama`, preserving `ctime` on unchanged model blobs so backup tools do not re-read hundreds of GB each update;
  - skips hardlinked non-directories (`st_nlink > 1`) that are not already owned by `ollama:ollama` and logs a warning with the skipped count.
  - refuses (before changing anything further) when directories under `/var/lib/ollama` nest deeper than 256 levels; flatten or move that tree and rerun.
- **Uninspectable mounts:** If root cannot `stat` or open a path on the way to the data directory (for example `root_squash` NFS, FUSE without `allow_root`, or a stale mount), the installer stops with `Cannot inspect <path>`. Fix the mount (or remount with root access) and rerun; nothing is re-owned in that case.

## Release Resolution & Checksum Source

- **Source:** Official GitHub Releases for `ollama/ollama` queried via `af_github_curl`. Honors `AF_TARGET_VERSION` for exact pins, refuses draft releases, refuses prereleases unless explicitly pinned via `AF_TARGET_VERSION`, and refuses downgrades unless `AF_ALLOW_DOWNGRADE=1` (checked fail-fast before downloading multi-GB archives).
- **Archive selection:** Prefers `.tar.zst` (`ollama-linux-<arch>.tar.zst` plus optional `-rocm` / `-jetpack6` `.tar.zst`) with `.tgz` fallback for legacy releases.
- **Fail-closed SHA-256 verification:** Every downloaded archive (main and any GPU add-on) is verified by `download_file` -> `verify_download_sha256` against the GitHub Release API asset `digest` (`sha256:...`) from the plain shell `RELEASE_JSON` variable (never exported or passed in env/argv to avoid `E2BIG` on large release payloads), with fallback to the upstream release `sha256sum.txt` manifest. Checksums are never synthesized from downloaded bytes; missing or mismatched digests abort after dependency installation (`apt-get`) and before any application tree, config, or service mutation.
- **Archive safety:** Archives are validated with `af_validate_tar_archive --allow-intra-symlinks` (rejecting path traversal, absolute paths, escaping symlinks, and hardlinks) and extracted with `--no-same-owner --no-same-permissions` before normalizing permissions (`u=rwX,go=rX`, `0755` on `/opt/ollama/bin/ollama`).

## Disk Space & Wall-Clock Requirements

Measured upstream archive sizes (`amd64` measured on v0.40.23; `arm64` compressed size from v0.40.25, uncompressed `arm64` size unmeasured):
- `ollama-linux-amd64.tar.zst`: `1.64 GiB` compressed / `2.58 GiB` uncompressed tar
- `ollama-linux-amd64-rocm.tar.zst`: `1.01 GiB` compressed / `2.90 GiB` uncompressed tar (`5.48 GiB` combined)
- `ollama-linux-arm64.tar.zst`: `1.70 GiB` compressed (v0.40.25; uncompressed size unmeasured)
- `ollama-linux-arm64-jetpack6.tar.zst`: `0.27 GiB` compressed (v0.40.25; uncompressed size unmeasured)

Fresh installs need space on `/opt` only for the newly staged tree (`TREE`) plus `1024 MiB` (`1.0 GiB`) margin (no rollback copy). On updates and reinstalls, because update rollback (`safe_restore_path_from_backup`) copies the previous `/opt/ollama` tree back into `/opt/.ollama.af-restore.*` via `cp -a` while the failed new tree is still on `/opt`, the installer adds the current `/opt/ollama` size (`EXISTING`) measured via bounded `du -sxk`. Because the scratch directory is deleted before `stage_app_archive` and rollback copies happen only after activation, the same-filesystem peak is `max(SCRATCH + TREE, TREE + EXISTING) + 1024 MiB`:

| Profile | Scratch (`MIN_SCRATCH_MB`) | Fresh `/opt` (`MIN_OPT_MB`) | Update `/opt` (`MIN_OPT_MB`) | Same-filesystem peak (`max(SCRATCH + TREE, TREE + du(/opt/ollama)) + 1024 MiB`) |
| --- | --- | --- | --- | --- |
| Base (`amd64` / `arm64`, `TREE=3072 MiB`) | `7168 MiB` (`7.0 GiB`) | `4096 MiB` (`4.0 GiB`) | `4096 MiB + du(/opt/ollama)` | `max(11264 MiB, 4096 MiB + du(/opt/ollama))` |
| JetPack 6 (`arm64` + R36, `TREE=4096 MiB`) | `7168 MiB` (`7.0 GiB`) | `5120 MiB` (`5.0 GiB`) | `5120 MiB + du(/opt/ollama)` | `max(12288 MiB, 5120 MiB + du(/opt/ollama))` |
| ROCm (`amd64` + ROCm, `TREE=6144 MiB`) | `7168 MiB` (`7.0 GiB`) | `7168 MiB` (`7.0 GiB`) | `7168 MiB + du(/opt/ollama)` | `max(14336 MiB, 7168 MiB + du(/opt/ollama))` |

- When the scratch root (`AF_JOB_SCRATCH_ROOT` or `/var/tmp`) and `/opt` reside on the same filesystem (`stat -c %d`), the preflight requires the same-filesystem peak above (`max(SCRATCH + TREE, TREE + du(/opt/ollama)) + 1024 MiB`, so updates need no more free space than a fresh install unless `du(/opt/ollama)` exceeds `SCRATCH`).
- Before checking disk space, the installer sweeps stale root-owned, non-symlink `/opt/.ollama-stage.*` and `ollama-work.*` directories older than 2 hours from interrupted runs.
- Compressed `.tar.zst` archives are unlinked immediately after `zstd -d`, and the scratch directory is removed before opening the rollback archive transaction.
- **Wall-clock budget:** Per-download curl timeouts (`--max-time` / `--retry-max-time`) are dynamically bounded inside AetherFlow's `3600 s` runner cap (`900 s` post-download reserve, `300 s` per-attempt floor, `1350 s` base or `900 s` + `450 s` with explicit add-ons); caller-supplied global `AF_DOWNLOAD_MAX_TIME` is ignored.

## Update & Rollback Behaviour

1. **Pre-stop staging:** Downloads, SHA-256 verification, tar validation, and extraction into `/opt/.ollama-stage.XXXXXX` all finish **before** `af-ollama.service` is stopped. Failures during preflight, download, checksum verification, or archive validation leave the running service untouched.
2. **Atomic swap & backup:** `stage_app_archive` stops `af-ollama.service`, backs up `/etc/ollama/ollama.env` (never copying multi-GB model weights under `/var/lib/ollama/models`), moves the previous `/opt/ollama` to `/opt/ollama.af-backup.*`, and moves the staged tree into `/opt/ollama`. An `ERR` trap ensures `STAGED_DIR` is cleaned up if `stage_app_archive` fails before the move.
3. **Readiness & verification gate:** After restarting `af-ollama.service`, `finish_app_archive_update` probes `http://127.0.0.1:11434/api/version`, followed by port-ownership and exact version-match verification. Only after all checks pass are `/opt/ollama/.af-version` committed and `/install/.ollama.lock` written.
4. **Automatic rollback:** If directory verification, unit startup, readiness, port ownership, or `/api/version` verification fails, `rollback_app_archive_update` restores `/opt/ollama`, `/etc/ollama/ollama.env`, and `af-ollama.service` from `/opt/ollama.af-backup.*`, removes any newly created `/usr/local/bin/ollama` symlink and staged directories, and restarts the prior `af-ollama.service` (leaving model weights intact).
5. **Backup pruning:** Because each `/opt/ollama` runtime tree is multi-GB, successful updates prune older backups to retain only **1** `/opt/ollama.af-backup.*` directory. A failed update rolls back and keeps its backup, so repeated failed updates can leave several multi-GB `/opt/ollama.af-backup.*` directories; the next successful update prunes them, or remove them by hand once the service is healthy.

## Uninstall & `DELETE_DATA` Behaviour

- **Retained uninstall (`DELETE_DATA=false`, default):**
  - Stops, disables, and removes `af-ollama.service`.
  - Removes `/opt/ollama` (unlinking only the symlink if `/opt/ollama` is a symlink) and `/usr/local/bin/ollama` (only if it is a symlink pointing to `/opt/ollama/bin/ollama`).
  - Removes `/install/.ollama.lock`.
  - **Retains** `/var/lib/ollama` (model weights), `/etc/ollama` (`ollama.env`), any custom `OLLAMA_MODELS` directory, retained `/opt/ollama.af-backup.*` backups (logged explicitly), and the `ollama` system user.
- **Full purge (`DELETE_DATA=true`):**
  - **Mount-point pre-check (pre-mutation):** Reads `/proc/self/mountinfo` in a single pass (unescaping `\040` etc., without traversing service-writable directories; falls back to `mountpoint -q` only if `/proc/self/mountinfo` is unreadable). If any mounted filesystem exists at or under `/var/lib/ollama` or `/etc/ollama`, removal aborts **before** stopping the service or deleting anything, instructing the operator to unmount first or re-run with `DELETE_DATA=false`.
  - Purges `af-ollama.service`, `/opt/ollama`, `/opt/ollama.af-backup.*`, `/var/lib/ollama`, `/etc/ollama`, and removes the `ollama` user/group with `purge_system_user ollama --keep-home` (preserving any unrelated `/home/ollama`).
  - **Custom `OLLAMA_MODELS` is never deleted:** If `/etc/ollama/ollama.env` configured an `OLLAMA_MODELS` directory outside `/var/lib/ollama`, the remover logs its path explicitly and leaves it untouched for manual cleanup.

## Environment Knobs

| Variable | Default | Purpose |
| --- | --- | --- |
| `AF_TARGET_VERSION` | Latest stable release | Pin an exact `ollama/ollama` release tag (required for prereleases). |
| `AF_ALLOW_DOWNGRADE` | `0` | Set to `1` to permit downgrading below `/opt/ollama/.af-version`. |
| `AF_OLLAMA_ROCM` | Auto (`/dev/kfd` or existing ROCm install under `/opt/ollama/lib/ollama` on `amd64`) | `1`/`true` to require the `amd64` ROCm add-on; `0`/`false` to disable it (including opting out of an existing ROCm install). |
| `AF_BIND_ADDRESS` | `127.0.0.1` | Only `127.0.0.1` or `127.0.0.1:11434` is accepted; any other value is refused. |
| `AF_OLLAMA_MIN_SCRATCH_MB` | `7168` | Override scratch free-space preflight threshold in MiB (a positive integer without leading zeros, capped at `65536`; other values are refused). |
| `AF_OLLAMA_MIN_OPT_MB` | `4096` / `5120` / `7168` (+ `du(/opt/ollama)` on update) | Override `/opt` free-space preflight threshold in MiB for base / JetPack 6 / ROCm (a positive integer without leading zeros, capped at `65536`; other values are refused). |
| `AF_JOB_SCRATCH_ROOT` | `/var/tmp` | Root-owned, non-group/other-writable scratch root for downloads and extraction. |
| `DELETE_DATA` | `false` | Set to `true` on `removepackage-ollama` to purge `/var/lib/ollama`, `/etc/ollama`, backups, and the `ollama` account. |
