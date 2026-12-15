//! Stage 3 & Stage 6: Bare-metal systemd unit installation (`install_packaged_unit`),
//! daemon reload & service restart (`aetherflow-runner.service`, `aetherflow-api.service`),
//! and deep readiness health probing (`/health/ready`).
//!
//! All systemd and HTTP readiness operations are abstracted behind [`LifecycleController`]
//! and [`HealthProber`] so tests can verify exact call sequences without touching host services.

use crate::config::ReleaseConfig;
use crate::error::{ReleaseError, ReleaseResult};
use af_models::peer_managed::{is_peer_transcode_managed_bytes, PEER_MANAGED_HEADER};
use af_models::transcode_apps::{
    descriptors as transcode_app_descriptors, ShimWiring, TranscodeAppDescriptor, TranscodeAppId,
    TRANSCODE_ACCESS_GROUP, TRANSCODE_WORKER_FALLBACK_USER,
};
use serde::{Deserialize, Serialize};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

/// Parses the top-level `"status"` string from a `/health/ready` JSON body,
/// matching `parse_health_status` in `deploy/release-manager.sh`.
/// Key order and whitespace do not matter.
/// v4 Rust returns `{"database":"ok","redis":"disabled","status":"ready","uptime":"0.0s"}`.
pub fn parse_health_status(response_body: &str) -> Option<String> {
    let trimmed = response_body.trim();
    if trimmed.is_empty() {
        return None;
    }
    let val: serde_json::Value = serde_json::from_str(trimmed).ok()?;
    let obj = val.as_object()?;
    let status = obj.get("status")?.as_str()?.trim();
    if status.is_empty() {
        None
    } else {
        Some(status.to_string())
    }
}

/// Returns `true` if `status` is considered healthy by `release-manager.sh` (`"ready"` or `"ok"`).
pub fn is_healthy_status(status: &str) -> bool {
    matches!(status, "ready" | "ok")
}

const TRANSCODE_SHIM_RELATIVE_PATH: &str = "usr/lib/aetherflow/transcode/ffmpeg";
const TRANSCODE_ENV_DIR_RELATIVE: &str = "etc/aetherflow-transcode";
const TRANSCODE_ENV_FILE_RELATIVE: &str = "etc/aetherflow-transcode/transcode.env";
const LEGACY_TRANSCODE_ENV_FILE_RELATIVE: &str = "etc/aetherflow/transcode.env";
const DISPATCHER_RUNTIME_DIR_RELATIVE: &str = "run/aetherflow-transcode";
const TMPFILES_DIR_RELATIVE: &str = "etc/tmpfiles.d";
const TRANSCODE_TMPFILES_CONF_NAME: &str = "aetherflow-transcode.conf";
const SILO_TRANSCODE_TMPFILES_CONF_NAME: &str = "aetherflow-transcode-silo.conf";
const DEFAULT_TRANSCODE_ENV_LOGICAL: &str = "/etc/aetherflow-transcode/transcode.env";
const DEFAULT_TRANSCODE_SHIM_LOGICAL: &str = "/usr/lib/aetherflow/transcode/ffmpeg";
const DEFAULT_DISPATCHER_RUNTIME_DIR: &str = "/run/aetherflow-transcode";
const DEFAULT_WORKER_RUNTIME_DIR: &str = "/run/aetherflow-transcode-worker";
const DEFAULT_MESA_SHADER_CACHE_DIR: &str = "/var/cache/aetherflow-transcode-worker/mesa-cache";
const DEFAULT_MESA_SHADER_CACHE_MAX_SIZE: &str = "512M";
const DEFAULT_WORKER_SOCKET_PATH: &str = "/run/aetherflow-transcode-worker/worker.sock";
const DEFAULT_WORKER_SOCKET_MODE_STR: &str = "0660";
const API_SERVICE_UNIT: &str = "aetherflow-api.service";
const RUNNER_SERVICE_UNIT: &str = "aetherflow-runner.service";
const APP_TRANSCODE_DROPIN_NAME: &str = "20-aetherflow-transcode.conf";
const APP_FFMPEG_ENV_NAME: &str = "20-aetherflow-transcode.env";
const API_TRANSCODE_DROPIN_NAME: &str = "20-aetherflow-transcode.conf";
const RUNNER_TRANSCODE_DROPIN_NAME: &str = "20-aetherflow-transcode.conf";
const MAX_TRANSCODE_MANAGED_FILE_BYTES: usize = 256 * 1024;
const STAGE3_RECONCILE_HANDOFF_ENV: &str = "AETHERFLOW_STAGE3_RECONCILE_HANDOFF";
const TARGET_RECONCILE_TIMEOUT: Duration = Duration::from_secs(30);
const TARGET_RECONCILE_MAX_OUTPUT_BYTES: usize = 256 * 1024;
pub const TRANSCODE_WORKER_UNIT: &str = "af-transcode-worker.service";

fn active_release_directory(config: &ReleaseConfig) -> ReleaseResult<Option<PathBuf>> {
    crate::config::validate_no_parent_traversal(&config.current_link, "current release link")?;
    crate::config::validate_no_parent_traversal(&config.releases_dir, "releases directory")?;
    // Normalize away any trailing slashes so POSIX `readlink(2)` and `lstat(2)` operate on the
    // link itself rather than dereferencing a trailing `/`.
    let norm_current_link: PathBuf = config.current_link.components().collect();
    let norm_releases_dir: PathBuf = config.releases_dir.components().collect();
    let parent = norm_current_link
        .parent()
        .ok_or_else(|| ReleaseError::PathValidation {
            path: norm_current_link.clone(),
            reason: "current release link has no parent".to_string(),
        })?;
    crate::fs_security::ensure_no_symlink_ancestors(parent)?;
    let target = match fs::read_link(&norm_current_link) {
        Ok(target) => target,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(ReleaseError::io("reading current release link", error)),
    };
    crate::config::validate_no_parent_traversal(&target, "current release symlink target")?;
    let release_dir = if target.is_absolute() {
        target
    } else {
        parent.join(target)
    };
    let norm_release_dir: PathBuf = release_dir.components().collect();
    if norm_release_dir.parent() != Some(norm_releases_dir.as_path()) {
        return Err(ReleaseError::PathValidation {
            path: norm_release_dir,
            reason: "current release must be a direct child of the releases directory".to_string(),
        });
    }
    crate::fs_security::ensure_no_symlink_ancestors(&norm_release_dir)?;
    Ok(Some(norm_release_dir))
}

pub(crate) fn packaged_systemd_directory(config: &ReleaseConfig) -> ReleaseResult<PathBuf> {
    match active_release_directory(config)? {
        Some(release_dir) => Ok(release_dir.join("deploy/systemd")),
        None => Ok(config.current_link.join("deploy/systemd")),
    }
}

/// Resolves the installed transcode shim path (`/usr/lib/aetherflow/transcode/ffmpeg`),
/// rebased under `config.isolated_root` when isolated so tests never touch host `/usr/lib`.
pub fn resolve_transcode_shim_path(config: &ReleaseConfig) -> PathBuf {
    resolve_root_relative(config, TRANSCODE_SHIM_RELATIVE_PATH)
}

fn resolve_root_relative(config: &ReleaseConfig, rel: &str) -> PathBuf {
    match config.isolated_root {
        Some(ref root) => root.join(rel),
        None => PathBuf::from("/").join(rel),
    }
}

fn logical_path_for(config: &ReleaseConfig, disk_path: &Path) -> String {
    if let Some(ref root) = config.isolated_root {
        if let Ok(rel) = disk_path.strip_prefix(root) {
            return format!("/{}", rel.to_string_lossy());
        }
    }
    disk_path.to_string_lossy().into_owned()
}

fn escape_systemd_specifiers(value: &str) -> String {
    value.replace('%', "%%")
}

fn render_default_transcode_env_file() -> &'static str {
    "# AetherFlow distributed transcoding configuration (secret-free).\n\
     # Loaded by af-transcode-worker.service, enabled client apps (jellyfin.service, af-silo.service),\n\
     # aetherflow-api.service, and aetherflow-runner.service. Never place API keys, tokens, or secrets in this file.\n\
     #\n\
     # Override the real ffmpeg binary executed by the shim and worker:\n\
     # AF_TRANSCODE_REAL_FFMPEG=/usr/lib/jellyfin-ffmpeg/ffmpeg\n\
     #\n\
     # Override the maximum concurrent transcode jobs allowed on this worker (1..=64):\n\
     # AF_TRANSCODE_WORKER_MAX_JOBS=8\n\
     #\n\
     # Optional per-job software/filter thread cap (e.g. 4-8 on multi-NUMA hosts):\n\
     # AF_TRANSCODE_FFMPEG_THREADS=\n\
     #\n\
     # Cross-vendor backend adaptation mode (off, gpu, prefer_qsv, or all for QSV<->VA-API or CPU overflow):\n\
     # AF_TRANSCODE_ADAPT_BACKEND=off\n\
     #\n\
     # x264/x265 preset for hardware jobs this worker adapts to CPU (ultrafast..placebo; default veryfast):\n\
     # AF_TRANSCODE_CPU_PRESET=veryfast\n\
     #\n\
     # Cap B-frames on VA-API H.264/HEVC/AV1 encodes run here (0..=16; unset keeps the encoder default):\n\
     # AF_TRANSCODE_VAAPI_BFRAMES=\n\
     #\n\
     # Enable hardware Vulkan Compute for libplacebo HDR tone-mapping and *_vulkan filters (true/false):\n\
     # AF_TRANSCODE_VULKAN_COMPUTE=true\n\
     #\n\
     # Scale via scale_vaapi before Vulkan libplacebo HDR tone-mapping (default true; set false to disable):\n\
     # AF_TRANSCODE_OPTIMIZE_VULKAN_TONEMAP=true\n\
     #\n\
     # Enable experimental Vulkan Video hardware decode/encode (-hwaccel vulkan, *_vulkan codecs; off by default):\n\
     # AF_TRANSCODE_VULKAN_VIDEO=false\n\
     #\n\
     # Enable Mesa Rusticl OpenCL for AMD HDR tone-mapping on workers:\n\
     # RUSTICL_ENABLE=radeonsi\n\
     #\n\
     # Override host-local Mesa shader cache path or max size on workers:\n\
     # MESA_SHADER_CACHE_DIR=/var/cache/aetherflow-transcode-worker/mesa-cache\n\
     # MESA_SHADER_CACHE_MAX_SIZE=512M\n\
     #\n\
     # Worker handshake timeout in milliseconds (raise e.g. to 3000 on high-RTT WAN links):\n\
     # AF_TRANSCODE_HANDSHAKE_TIMEOUT_MS=2000\n\
     #\n\
     # Controller dispatch policy (remote_first, local_first, or balanced):\n\
     # AF_TRANSCODE_DISPATCH_POLICY=remote_first\n\
     #\n\
     # Local GPU (hardware) job cap for local_first / balanced dispatch:\n\
     # AF_TRANSCODE_LOCAL_MAX_JOBS=2\n\
     #\n\
     # Local CPU (software and Live TV) job cap; defaults to AF_TRANSCODE_LOCAL_MAX_JOBS:\n\
     # AF_TRANSCODE_LOCAL_MAX_CPU_JOBS=2\n"
}

fn render_dispatcher_tmpfiles_conf() -> String {
    format!(
        "{PEER_MANAGED_HEADER}\nd {DEFAULT_DISPATCHER_RUNTIME_DIR} 0750 aetherflow {TRANSCODE_ACCESS_GROUP} -\n"
    )
}

fn render_silo_tmpfiles_conf() -> String {
    let desc = TranscodeAppId::Silo.descriptor();
    format!(
        "{PEER_MANAGED_HEADER}\nd {} 0750 {} {} -\n",
        desc.default_tmp_dir, desc.service_user, desc.service_group
    )
}

fn render_api_transcode_dropin(transcode_env_path: &str) -> String {
    let escaped_env = escape_systemd_specifiers(transcode_env_path);
    format!(
        "{PEER_MANAGED_HEADER}\n\
         [Service]\n\
         EnvironmentFile=-{escaped_env}\n\
         SupplementaryGroups={TRANSCODE_ACCESS_GROUP}\n\
         ReadWritePaths=-{DEFAULT_DISPATCHER_RUNTIME_DIR} -{DEFAULT_WORKER_RUNTIME_DIR}\n"
    )
}

fn render_runner_transcode_dropin(transcode_env_path: &str) -> String {
    let escaped_env = escape_systemd_specifiers(transcode_env_path);
    format!(
        "{PEER_MANAGED_HEADER}\n\
         [Service]\n\
         EnvironmentFile=-{escaped_env}\n"
    )
}

fn render_app_transcode_dropin(
    desc: &TranscodeAppDescriptor,
    transcode_env_path: &str,
    ffmpeg_env_path: &str,
) -> String {
    let escaped_env = escape_systemd_specifiers(transcode_env_path);
    let escaped_ffmpeg_env = escape_systemd_specifiers(ffmpeg_env_path);
    match desc.shim_wiring {
        ShimWiring::JellyfinFfmpegOpt => format!(
            "{PEER_MANAGED_HEADER}\n\
             [Service]\n\
             SupplementaryGroups={TRANSCODE_ACCESS_GROUP}\n\
             EnvironmentFile=-{escaped_env}\n\
             EnvironmentFile=-{escaped_ffmpeg_env}\n\
             Environment={}={DEFAULT_TRANSCODE_SHIM_LOGICAL}\n\
             Environment=TMPDIR={}\n",
            desc.ffmpeg_env_var, desc.default_tmp_dir
        ),
        ShimWiring::SiloFfmpegPathEnv => format!(
            "{PEER_MANAGED_HEADER}\n\
             [Service]\n\
             SupplementaryGroups={TRANSCODE_ACCESS_GROUP}\n\
             ReadWritePaths=-{DEFAULT_DISPATCHER_RUNTIME_DIR} -{}\n\
             EnvironmentFile=-{escaped_env}\n\
             EnvironmentFile=-{escaped_ffmpeg_env}\n",
            desc.default_tmp_dir
        ),
    }
}

fn render_app_ffmpeg_env_file(desc: &TranscodeAppDescriptor, shim_path: &str) -> String {
    match desc.shim_wiring {
        ShimWiring::JellyfinFfmpegOpt => format!(
            "{PEER_MANAGED_HEADER}\n\
             # Replaces the stock --ffmpeg option from /etc/default/jellyfin with the AetherFlow shim.\n\
             JELLYFIN_FFMPEG_OPT=--ffmpeg={shim_path}\n"
        ),
        ShimWiring::SiloFfmpegPathEnv => format!(
            "{PEER_MANAGED_HEADER}\n\
             # Overrides {} from {} and routes Silo temp files to shared storage.\n\
             {}={shim_path}\n\
             TMPDIR={}\n",
            desc.ffmpeg_env_var,
            desc.app_env_file.unwrap_or("/etc/silo/silo.env"),
            desc.ffmpeg_env_var,
            desc.default_tmp_dir
        ),
    }
}

fn parse_worker_user(unit_bytes: &[u8]) -> Option<String> {
    let text = std::str::from_utf8(unit_bytes).ok()?;
    for raw_line in text.lines() {
        let trimmed = raw_line.trim();
        if let Some(u) = trimmed.strip_prefix("User=").map(str::trim) {
            if matches!(u, "jellyfin" | TRANSCODE_WORKER_FALLBACK_USER) {
                return Some(u.to_string());
            }
        }
    }
    None
}

fn resolve_worker_user(config: &ReleaseConfig, prev_unit: &[u8]) -> String {
    if let Some(user) = parse_worker_user(prev_unit) {
        return user;
    }
    #[cfg(unix)]
    if config.isolated_root.is_none() {
        if crate::fs_security::lookup_user_ugid("jellyfin").is_some() {
            return "jellyfin".to_string();
        }
        return TRANSCODE_WORKER_FALLBACK_USER.to_string();
    }
    #[cfg(not(unix))]
    let _ = config;
    "jellyfin".to_string()
}

fn render_worker_service_unit(
    bin_str: &str,
    transcode_env_path: &str,
    worker_user: &str,
) -> String {
    let escaped_bin = escape_systemd_specifiers(bin_str);
    let escaped_env = escape_systemd_specifiers(transcode_env_path);
    let supplementary_groups = if worker_user == "jellyfin" {
        format!("render video {TRANSCODE_ACCESS_GROUP} jellyfin")
    } else {
        format!("render video {TRANSCODE_ACCESS_GROUP}")
    };
    let mut rw_paths = vec![format!("-{DEFAULT_WORKER_RUNTIME_DIR}")];
    for desc in transcode_app_descriptors() {
        rw_paths.push(format!("-{}", desc.cache_root));
    }
    let rw_paths_line = rw_paths.join(" ");
    format!(
        "{PEER_MANAGED_HEADER}\n\
         [Unit]\n\
         Description=AetherFlow Peer Transcode Worker\n\
         After=network-online.target\n\
         Wants=network-online.target\n\
         StartLimitIntervalSec=120\n\
         StartLimitBurst=5\n\
         \n\
         [Service]\n\
         Type=simple\n\
         User={worker_user}\n\
         Group={TRANSCODE_ACCESS_GROUP}\n\
         SupplementaryGroups={supplementary_groups}\n\
         RuntimeDirectory=aetherflow-transcode-worker\n\
         RuntimeDirectoryMode=0750\n\
         CacheDirectory=aetherflow-transcode-worker\n\
         CacheDirectoryMode=0750\n\
         WorkingDirectory={DEFAULT_WORKER_RUNTIME_DIR}\n\
         Environment=MESA_SHADER_CACHE_DIR={DEFAULT_MESA_SHADER_CACHE_DIR}\n\
         Environment=MESA_SHADER_CACHE_MAX_SIZE={DEFAULT_MESA_SHADER_CACHE_MAX_SIZE}\n\
         EnvironmentFile=-{escaped_env}\n\
         Environment=AF_TRANSCODE_WORKER_SOCK={DEFAULT_WORKER_SOCKET_PATH}\n\
         Environment=AF_TRANSCODE_WORKER_SOCKET_MODE={DEFAULT_WORKER_SOCKET_MODE_STR}\n\
         ExecStart={escaped_bin} worker\n\
         Restart=on-failure\n\
         RestartSec=2\n\
         SyslogIdentifier=af-transcode-worker\n\
         NoNewPrivileges=yes\n\
         PrivateNetwork=yes\n\
         RestrictAddressFamilies=AF_UNIX\n\
         ProtectSystem=strict\n\
         ProtectHome=read-only\n\
         DevicePolicy=closed\n\
         DeviceAllow=char-drm rw\n\
         DeviceAllow=/dev/dri rw\n\
         DeviceAllow=/dev/kfd rw\n\
         DeviceAllow=char-nvidia-frontend rw\n\
         DeviceAllow=char-nvidia-uvm rw\n\
         DeviceAllow=char-nvidia-caps rw\n\
         DeviceAllow=/dev/nvidiactl rw\n\
         DeviceAllow=/dev/nvidia-modeset rw\n\
         DeviceAllow=/dev/nvidia-uvm rw\n\
         DeviceAllow=/dev/nvidia-uvm-tools rw\n\
         ReadWritePaths={rw_paths_line}\n\
         \n\
         [Install]\n\
         WantedBy=multi-user.target\n"
    )
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum ManagedFileState {
    Absent,
    Managed(Vec<u8>),
    Unmanaged,
}

fn read_regular_file_if_present_nofollow(path: &Path) -> ReleaseResult<Option<Vec<u8>>> {
    crate::fs_security::ensure_no_symlink_ancestors(path)?;
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                return Err(ReleaseError::PathValidation {
                    path: path.to_path_buf(),
                    reason: "refusing symlinked managed transcode file".to_string(),
                });
            }
            if !meta.file_type().is_file() {
                return Err(ReleaseError::PathValidation {
                    path: path.to_path_buf(),
                    reason: "refusing non-regular managed transcode file".to_string(),
                });
            }
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(err) => {
            return Err(ReleaseError::io(
                format!("inspecting transcode file {}", path.display()),
                err,
            ));
        }
    }

    let mut opts = fs::OpenOptions::new();
    opts.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK);
    }
    let mut file = match opts.open(path) {
        Ok(file) => file,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(err) => {
            return Err(ReleaseError::io(
                format!("opening transcode file {}", path.display()),
                err,
            ));
        }
    };
    let meta = file
        .metadata()
        .map_err(|err| ReleaseError::io(format!("stat transcode file {}", path.display()), err))?;
    if !meta.is_file() {
        return Err(ReleaseError::PathValidation {
            path: path.to_path_buf(),
            reason: "refusing non-regular transcode file".to_string(),
        });
    }
    let mut bytes = Vec::new();
    file.by_ref()
        .take((MAX_TRANSCODE_MANAGED_FILE_BYTES as u64).saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|err| {
            ReleaseError::io(format!("reading transcode file {}", path.display()), err)
        })?;
    if bytes.len() > MAX_TRANSCODE_MANAGED_FILE_BYTES {
        return Err(ReleaseError::PathValidation {
            path: path.to_path_buf(),
            reason: format!(
                "managed transcode file exceeds {MAX_TRANSCODE_MANAGED_FILE_BYTES} byte limit"
            ),
        });
    }
    Ok(Some(bytes))
}

fn read_managed_regular_file(path: &Path) -> ReleaseResult<ManagedFileState> {
    let Some(bytes) = read_regular_file_if_present_nofollow(path)? else {
        return Ok(ManagedFileState::Absent);
    };
    if is_peer_transcode_managed_bytes(&bytes) {
        Ok(ManagedFileState::Managed(bytes))
    } else {
        Ok(ManagedFileState::Unmanaged)
    }
}

fn parse_worker_exec_binary(unit_bytes: &[u8]) -> Option<String> {
    let text = std::str::from_utf8(unit_bytes).ok()?;
    for raw_line in text.lines() {
        let trimmed = raw_line.trim();
        let Some(rest) = trimmed.strip_prefix("ExecStart=") else {
            continue;
        };
        let bin_escaped = rest.trim().strip_suffix(" worker")?.trim();
        let bin = bin_escaped.replace("%%", "%");
        if !bin.is_empty() && !bin.chars().any(|c| c.is_control() || c.is_whitespace()) {
            return Some(bin);
        }
    }
    None
}

fn resolve_worker_binary_logical(
    config: &ReleaseConfig,
    prev_unit: &[u8],
) -> ReleaseResult<Option<String>> {
    if let Some(release_dir) = active_release_directory(config)? {
        if release_dir.join("bin/af-transcode").is_file() {
            return Ok(Some(logical_path_for(
                config,
                &config.current_link.join("bin/af-transcode"),
            )));
        }
        if release_dir.join("af-transcode").is_file() {
            return Ok(Some(logical_path_for(
                config,
                &config.current_link.join("af-transcode"),
            )));
        }
    }
    Ok(parse_worker_exec_binary(prev_unit))
}

/// Ensures the two AetherFlow-owned transcode shim directories (`.../usr/lib/aetherflow` and
/// `.../usr/lib/aetherflow/transcode`) are searchable by `jellyfin` when an installed regular
/// shim binary exists. Never modifies `/usr/lib` or higher ancestors.
pub fn ensure_transcode_shim_dirs_traversable(config: &ReleaseConfig) -> ReleaseResult<bool> {
    let shim_path = resolve_transcode_shim_path(config);
    crate::fs_security::ensure_no_symlink_ancestors(&shim_path)?;

    match fs::symlink_metadata(&shim_path) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                return Err(ReleaseError::PathValidation {
                    path: shim_path,
                    reason: "refusing symlinked transcode shim path".to_string(),
                });
            }
            if !meta.file_type().is_file() {
                return Err(ReleaseError::PathValidation {
                    path: shim_path,
                    reason: "refusing non-regular transcode shim path".to_string(),
                });
            }
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(err) => {
            return Err(ReleaseError::io(
                format!("inspecting transcode shim {}", shim_path.display()),
                err,
            ));
        }
    }

    let shim_dir = shim_path
        .parent()
        .ok_or_else(|| ReleaseError::PathValidation {
            path: shim_path.clone(),
            reason: "transcode shim path has no parent directory".to_string(),
        })?;
    let aetherflow_lib_dir = shim_dir
        .parent()
        .ok_or_else(|| ReleaseError::PathValidation {
            path: shim_dir.to_path_buf(),
            reason: "transcode shim parent directory has no parent".to_string(),
        })?;

    let changed_parent = crate::fs_security::ensure_dir_searchable_nofollow(aetherflow_lib_dir)?;
    let changed_dir = crate::fs_security::ensure_dir_searchable_nofollow(shim_dir)?;
    Ok(changed_parent || changed_dir)
}

#[cfg(unix)]
fn ensure_transcode_access_group_exists(config: &ReleaseConfig) -> ReleaseResult<()> {
    if config.isolated_root.is_some() || unsafe { libc::geteuid() } != 0 {
        return Ok(());
    }
    if crate::fs_security::lookup_group_gid(TRANSCODE_ACCESS_GROUP).is_some() {
        return Ok(());
    }
    match Command::new("groupadd")
        .args(["--system", TRANSCODE_ACCESS_GROUP])
        .output()
    {
        Ok(out) if out.status.success() => Ok(()),
        Ok(out) => {
            // Re-check in case of concurrent creation.
            if crate::fs_security::lookup_group_gid(TRANSCODE_ACCESS_GROUP).is_some() {
                return Ok(());
            }
            let detail = String::from_utf8_lossy(&out.stderr).trim().to_string();
            Err(ReleaseError::Systemd {
                action: format!("groupadd --system {TRANSCODE_ACCESS_GROUP}"),
                reason: format!("exit {}: {}", out.status, detail),
            })
        }
        Err(err) => Err(ReleaseError::io(
            format!("creating system group {TRANSCODE_ACCESS_GROUP}"),
            err,
        )),
    }
}

#[cfg(not(unix))]
fn ensure_transcode_access_group_exists(_config: &ReleaseConfig) -> ReleaseResult<()> {
    Ok(())
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct TranscodeReconcileReport {
    pub shim_dirs_changed: bool,
    pub transcode_env_migrated: bool,
    pub transcode_env_mode_fixed: bool,
    pub dispatcher_runtime_dir_fixed: bool,
    pub tmpfiles_changed: bool,
    pub jellyfin_dropin_present: bool,
    pub jellyfin_dropin_changed: bool,
    pub enabled_apps: Vec<TranscodeAppId>,
    pub changed_apps: Vec<TranscodeAppId>,
    pub worker_unit_changed: bool,
    pub api_dropin_changed: bool,
    pub runner_dropin_changed: bool,
    /// Optional explicit list emitted by a target release reconciler so future releases
    /// can trigger idle restarts for new reconciliation reasons without waiting for the
    /// outgoing binary to learn new boolean flags.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        rename = "apps_needing_idle_restart"
    )]
    pub explicit_apps_needing_idle_restart: Option<Vec<TranscodeAppId>>,
}

impl TranscodeReconcileReport {
    pub fn any_changes(&self) -> bool {
        self.shim_dirs_changed
            || self.transcode_env_migrated
            || self.transcode_env_mode_fixed
            || self.dispatcher_runtime_dir_fixed
            || self.tmpfiles_changed
            || self.jellyfin_dropin_changed
            || !self.changed_apps.is_empty()
            || self.worker_unit_changed
            || self.api_dropin_changed
            || self.runner_dropin_changed
    }

    /// Returns the enabled transcode apps that require an idle-only restart to pick up
    /// reconciled drop-in, environment-file, or runtime-directory updates.
    pub fn apps_needing_idle_restart(&self) -> Vec<TranscodeAppId> {
        if let Some(ref explicit) = self.explicit_apps_needing_idle_restart {
            return explicit.clone();
        }
        if self.transcode_env_migrated
            || self.transcode_env_mode_fixed
            || self.dispatcher_runtime_dir_fixed
        {
            self.enabled_apps.clone()
        } else {
            self.changed_apps.clone()
        }
    }
}

/// Reconciles already-installed peer transcode units, per-app drop-ins (Jellyfin, Silo, ...),
/// shim directory permissions, `/run/aetherflow-transcode`, and `/etc/aetherflow-transcode/transcode.env`
/// during self-update/rollback without enabling distributed transcoding on standalone hosts where none
/// of those artifacts exist.
pub fn reconcile_peer_transcode_state(
    config: &ReleaseConfig,
) -> ReleaseResult<TranscodeReconcileReport> {
    let mut report = TranscodeReconcileReport::default();

    let shim_path = resolve_transcode_shim_path(config);
    crate::fs_security::ensure_no_symlink_ancestors(&shim_path)?;
    let shim_present = match fs::symlink_metadata(&shim_path) {
        Ok(meta) => {
            if meta.file_type().is_symlink() || !meta.file_type().is_file() {
                return Err(ReleaseError::PathValidation {
                    path: shim_path,
                    reason: "refusing symlinked or non-regular transcode shim path".to_string(),
                });
            }
            true
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => false,
        Err(err) => {
            return Err(ReleaseError::io(
                format!("inspecting transcode shim {}", shim_path.display()),
                err,
            ));
        }
    };

    let mut app_conf_states: Vec<(
        &'static TranscodeAppDescriptor,
        PathBuf,
        PathBuf,
        ManagedFileState,
    )> = Vec::new();
    for desc in transcode_app_descriptors() {
        let dropin_dir = config
            .systemd_units_dst
            .join(format!("{}.d", desc.service_unit));
        let dropin_path = dropin_dir.join(APP_TRANSCODE_DROPIN_NAME);
        let ffmpeg_env_path = dropin_dir.join(APP_FFMPEG_ENV_NAME);
        let conf_state = read_managed_regular_file(&dropin_path)?;
        app_conf_states.push((desc, dropin_path, ffmpeg_env_path, conf_state));
    }

    let worker_unit_path = config.systemd_units_dst.join(TRANSCODE_WORKER_UNIT);
    let api_dropin_path = config
        .systemd_units_dst
        .join(format!("{API_SERVICE_UNIT}.d"))
        .join(API_TRANSCODE_DROPIN_NAME);
    let runner_dropin_path = config
        .systemd_units_dst
        .join(format!("{RUNNER_SERVICE_UNIT}.d"))
        .join(RUNNER_TRANSCODE_DROPIN_NAME);

    let worker_unit_state = read_managed_regular_file(&worker_unit_path)?;
    let api_dropin_state = read_managed_regular_file(&api_dropin_path)?;
    let runner_dropin_state = read_managed_regular_file(&runner_dropin_path)?;

    let any_app_managed = app_conf_states
        .iter()
        .any(|(_, _, _, state)| matches!(state, ManagedFileState::Managed(_)));
    let any_managed = any_app_managed
        || matches!(worker_unit_state, ManagedFileState::Managed(_))
        || matches!(api_dropin_state, ManagedFileState::Managed(_))
        || matches!(runner_dropin_state, ManagedFileState::Managed(_));
    if !shim_present && !any_managed {
        return Ok(report);
    }

    ensure_transcode_access_group_exists(config)?;

    if shim_present {
        report.shim_dirs_changed = ensure_transcode_shim_dirs_traversable(config)?;
    }

    let new_env_dir = resolve_root_relative(config, TRANSCODE_ENV_DIR_RELATIVE);
    let new_env_path = resolve_root_relative(config, TRANSCODE_ENV_FILE_RELATIVE);
    let legacy_env_path = resolve_root_relative(config, LEGACY_TRANSCODE_ENV_FILE_RELATIVE);

    crate::fs_security::create_dir_all_no_symlinks(&new_env_dir, 0o755)?;
    let _ = crate::fs_security::ensure_dir_searchable_nofollow(&new_env_dir)?;

    crate::fs_security::ensure_no_symlink_ancestors(&new_env_path)?;
    match fs::symlink_metadata(&new_env_path) {
        Ok(meta) => {
            if meta.file_type().is_symlink() || !meta.file_type().is_file() {
                return Err(ReleaseError::PathValidation {
                    path: new_env_path,
                    reason: "refusing symlinked or non-regular transcode env file".to_string(),
                });
            }
            report.transcode_env_mode_fixed =
                crate::fs_security::ensure_file_root_transcode_group_readable_nofollow(
                    &new_env_path,
                )?;
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            // Intentionally copy rather than remove `/etc/aetherflow/transcode.env`:
            // reconciliation runs before the Stage 3 health probe passes, so retaining the
            // secret-free legacy file preserves safe automatic or manual rollback to pre-v4.0.7
            // release slots and avoids breaking unmanaged operator drop-ins that still reference it.
            let legacy_bytes = read_regular_file_if_present_nofollow(&legacy_env_path)?;
            let contents = legacy_bytes
                .as_deref()
                .unwrap_or_else(|| render_default_transcode_env_file().as_bytes());
            crate::fs_security::atomic_write_bytes_root_transcode_group(
                &new_env_path,
                contents,
                0o640,
            )?;
            report.transcode_env_migrated = true;
        }
        Err(err) => {
            return Err(ReleaseError::io(
                format!("inspecting transcode env file {}", new_env_path.display()),
                err,
            ));
        }
    }

    let dispatcher_runtime_dir = resolve_root_relative(config, DISPATCHER_RUNTIME_DIR_RELATIVE);
    report.dispatcher_runtime_dir_fixed =
        crate::fs_security::ensure_dispatcher_runtime_dir_ownership_nofollow(
            &dispatcher_runtime_dir,
        )?;

    let tmpfiles_dir = resolve_root_relative(config, TMPFILES_DIR_RELATIVE);
    let dispatcher_tmpfiles_path = tmpfiles_dir.join(TRANSCODE_TMPFILES_CONF_NAME);
    if let ManagedFileState::Managed(prev_tmpfiles) =
        read_managed_regular_file(&dispatcher_tmpfiles_path)?
    {
        let rendered_tmpfiles = render_dispatcher_tmpfiles_conf();
        if prev_tmpfiles.as_slice() != rendered_tmpfiles.as_bytes() {
            crate::fs_security::atomic_write_bytes_root_owned(
                &dispatcher_tmpfiles_path,
                rendered_tmpfiles.as_bytes(),
                0o644,
            )?;
            report.tmpfiles_changed = true;
        }
    }

    for (desc, dropin_path, ffmpeg_env_path, conf_state) in app_conf_states {
        if let ManagedFileState::Managed(prev_conf) = conf_state {
            match read_managed_regular_file(&ffmpeg_env_path)? {
                ManagedFileState::Unmanaged => {
                    crate::engine::append_jsonl_log(
                        &config.log_file,
                        "WARN",
                        &format!(
                            "Skipping {} transcode drop-in reconciliation because {} is unmanaged",
                            desc.display_name,
                            ffmpeg_env_path.display()
                        ),
                    );
                }
                prev_env_state @ (ManagedFileState::Absent | ManagedFileState::Managed(_)) => {
                    let prev_env = match prev_env_state {
                        ManagedFileState::Managed(bytes) => Some(bytes),
                        ManagedFileState::Absent => None,
                        ManagedFileState::Unmanaged => unreachable!(),
                    };
                    report.enabled_apps.push(desc.id);
                    if desc.id == TranscodeAppId::Jellyfin {
                        report.jellyfin_dropin_present = true;
                    }

                    let shim_logical = logical_path_for(config, &shim_path);
                    let ffmpeg_env_logical = logical_path_for(config, &ffmpeg_env_path);
                    let rendered_env = render_app_ffmpeg_env_file(desc, &shim_logical);
                    let rendered_conf = render_app_transcode_dropin(
                        desc,
                        DEFAULT_TRANSCODE_ENV_LOGICAL,
                        &ffmpeg_env_logical,
                    );

                    let env_changed = prev_env.as_deref() != Some(rendered_env.as_bytes());
                    if env_changed {
                        crate::fs_security::atomic_write_bytes_root_owned(
                            &ffmpeg_env_path,
                            rendered_env.as_bytes(),
                            0o644,
                        )?;
                    }
                    let conf_changed = prev_conf.as_slice() != rendered_conf.as_bytes();
                    if conf_changed {
                        crate::fs_security::atomic_write_bytes_root_owned(
                            &dropin_path,
                            rendered_conf.as_bytes(),
                            0o644,
                        )?;
                    }
                    if env_changed || conf_changed {
                        report.changed_apps.push(desc.id);
                        if desc.id == TranscodeAppId::Jellyfin {
                            report.jellyfin_dropin_changed = true;
                        }
                    }
                    if desc.id == TranscodeAppId::Silo {
                        let silo_tmpfiles_path =
                            tmpfiles_dir.join(SILO_TRANSCODE_TMPFILES_CONF_NAME);
                        match read_managed_regular_file(&silo_tmpfiles_path)? {
                            ManagedFileState::Unmanaged => {
                                crate::engine::append_jsonl_log(
                                    &config.log_file,
                                    "WARN",
                                    &format!(
                                        "Skipping Silo tmpfiles reconciliation because {} is unmanaged",
                                        silo_tmpfiles_path.display()
                                    ),
                                );
                            }
                            prev_silo_tf @ (ManagedFileState::Absent
                            | ManagedFileState::Managed(_)) => {
                                let prev_bytes = match prev_silo_tf {
                                    ManagedFileState::Managed(bytes) => Some(bytes),
                                    ManagedFileState::Absent => None,
                                    ManagedFileState::Unmanaged => unreachable!(),
                                };
                                let rendered_silo_tf = render_silo_tmpfiles_conf();
                                if prev_bytes.as_deref() != Some(rendered_silo_tf.as_bytes()) {
                                    crate::fs_security::create_dir_all_no_symlinks(
                                        &tmpfiles_dir,
                                        0o755,
                                    )?;
                                    crate::fs_security::atomic_write_bytes_root_owned(
                                        &silo_tmpfiles_path,
                                        rendered_silo_tf.as_bytes(),
                                        0o644,
                                    )?;
                                    report.tmpfiles_changed = true;
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    if let ManagedFileState::Managed(prev_unit) = worker_unit_state {
        if let Some(worker_bin_logical) = resolve_worker_binary_logical(config, &prev_unit)? {
            let worker_user = resolve_worker_user(config, &prev_unit);
            let rendered_unit = render_worker_service_unit(
                &worker_bin_logical,
                DEFAULT_TRANSCODE_ENV_LOGICAL,
                &worker_user,
            );
            if prev_unit.as_slice() != rendered_unit.as_bytes() {
                crate::fs_security::atomic_write_bytes_root_owned(
                    &worker_unit_path,
                    rendered_unit.as_bytes(),
                    0o644,
                )?;
                report.worker_unit_changed = true;
            }
        }
    }

    if let ManagedFileState::Managed(prev_api) = api_dropin_state {
        let rendered_api = render_api_transcode_dropin(DEFAULT_TRANSCODE_ENV_LOGICAL);
        if prev_api.as_slice() != rendered_api.as_bytes() {
            crate::fs_security::atomic_write_bytes_root_owned(
                &api_dropin_path,
                rendered_api.as_bytes(),
                0o644,
            )?;
            report.api_dropin_changed = true;
        }
    }

    if let ManagedFileState::Managed(prev_runner) = runner_dropin_state {
        let rendered_runner = render_runner_transcode_dropin(DEFAULT_TRANSCODE_ENV_LOGICAL);
        if prev_runner.as_slice() != rendered_runner.as_bytes() {
            crate::fs_security::atomic_write_bytes_root_owned(
                &runner_dropin_path,
                rendered_runner.as_bytes(),
                0o644,
            )?;
            report.runner_dropin_changed = true;
        }
    }

    if report.any_changes() {
        let mut parts: Vec<String> = Vec::new();
        if report.shim_dirs_changed {
            parts.push("shim directory search modes".to_string());
        }
        if report.transcode_env_migrated {
            parts.push("migrated /etc/aetherflow-transcode/transcode.env".to_string());
        } else if report.transcode_env_mode_fixed {
            parts.push("fixed transcode.env permissions".to_string());
        }
        if report.dispatcher_runtime_dir_fixed {
            parts.push("fixed /run/aetherflow-transcode ownership/mode".to_string());
        }
        if report.tmpfiles_changed {
            parts.push("updated /etc/tmpfiles.d transcode rules".to_string());
        }
        for app in &report.changed_apps {
            let desc = app.descriptor();
            parts.push(format!(
                "re-rendered {} transcode drop-in (will restart {} if idle or flag restart required)",
                desc.display_name, desc.service_unit
            ));
        }
        if report.worker_unit_changed {
            parts.push("updated af-transcode-worker.service".to_string());
        }
        if report.api_dropin_changed {
            parts.push("updated aetherflow-api transcode drop-in".to_string());
        }
        if report.runner_dropin_changed {
            parts.push("updated aetherflow-runner transcode drop-in".to_string());
        }
        crate::engine::append_jsonl_log(
            &config.log_file,
            "INFO",
            &format!("Reconciled peer transcode state: {}", parts.join(", ")),
        );
    }

    Ok(report)
}

#[cfg(unix)]
fn ensure_trusted_root_dir_chain_for_config(
    config: &ReleaseConfig,
    dir: &Path,
    label: &str,
) -> ReleaseResult<()> {
    use std::os::unix::fs::MetadataExt;
    use std::path::Component;

    if let Some(ref raw_root) = config.isolated_root {
        // Strip trailing slashes lexically so POSIX `lstat` never follows a leaf symlink.
        let root: PathBuf = raw_root.components().collect();
        let norm_dir: PathBuf = dir.components().collect();
        if let Some(root_parent) = root.parent() {
            if !crate::fs_security::is_trusted_root_path_dir(root_parent, true) {
                return Err(ReleaseError::PathValidation {
                    path: root_parent.to_path_buf(),
                    reason: format!(
                        "refusing untrusted ancestor directory above isolated root for {label} while running as root"
                    ),
                });
            }
        }
        let rel = norm_dir
            .strip_prefix(&root)
            .map_err(|_| ReleaseError::PathValidation {
                path: norm_dir.clone(),
                reason: format!("{label} escapes isolated release root '{}'", root.display()),
            })?;
        let mut accum = root;
        for comp in std::iter::once(None).chain(rel.components().map(Some)) {
            if let Some(c) = comp {
                if matches!(c, Component::ParentDir) {
                    return Err(ReleaseError::PathValidation {
                        path: norm_dir,
                        reason: format!("refusing parent traversal in {label}"),
                    });
                }
                accum.push(c);
            }
            let meta = fs::symlink_metadata(&accum).map_err(|err| {
                ReleaseError::io(
                    format!("inspecting {label} directory {}", accum.display()),
                    err,
                )
            })?;
            if meta.file_type().is_symlink()
                || !meta.file_type().is_dir()
                || meta.uid() != 0
                || (meta.mode() & 0o022) != 0
            {
                return Err(ReleaseError::PathValidation {
                    path: accum,
                    reason: format!(
                        "refusing untrusted {label} directory ownership/mode (uid={}, mode={:04o}) while running as root",
                        meta.uid(),
                        meta.mode() & 0o7777
                    ),
                });
            }
        }
        Ok(())
    } else if crate::fs_security::is_trusted_root_path_dir(dir, false) {
        Ok(())
    } else {
        Err(ReleaseError::PathValidation {
            path: dir.to_path_buf(),
            reason: format!(
                "refusing untrusted ancestor directory chain for {label} while running as root"
            ),
        })
    }
}

/// Locates and validates the target release's `af` CLI binary under `config.current_link`
/// (`<active_release>/bin/af` preferred, falling back to `<active_release>/af`).
///
/// Enforces symlink-free ancestor traversal, direct-child release directory containment,
/// isolated-root confinement, regular-file checks, and (when running as root) root ownership
/// with no group/world write permissions. Fails closed on symlink or permission tampering.
pub fn resolve_active_release_af_binary(config: &ReleaseConfig) -> ReleaseResult<Option<PathBuf>> {
    let Some(release_dir) = active_release_directory(config)? else {
        return Ok(None);
    };
    if let Some(ref root) = config.isolated_root {
        if !crate::config::path_is_within_root(&release_dir, root) {
            return Err(ReleaseError::PathValidation {
                path: release_dir,
                reason: format!(
                    "active release directory escapes isolated release root '{}'",
                    root.display()
                ),
            });
        }
    }
    let release_meta = match fs::symlink_metadata(&release_dir) {
        Ok(meta) => {
            if meta.file_type().is_symlink() || !meta.file_type().is_dir() {
                return Err(ReleaseError::PathValidation {
                    path: release_dir,
                    reason: "active release target must be a real non-symlink directory"
                        .to_string(),
                });
            }
            meta
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(err) => {
            return Err(ReleaseError::io(
                format!(
                    "inspecting active release directory {}",
                    release_dir.display()
                ),
                err,
            ));
        }
    };

    #[cfg(unix)]
    let running_as_root = unsafe { libc::geteuid() } == 0;
    #[cfg(unix)]
    if running_as_root {
        use std::os::unix::fs::MetadataExt;
        if let Some(link_parent) = config.current_link.parent() {
            ensure_trusted_root_dir_chain_for_config(
                config,
                link_parent,
                "current release link parent",
            )?;
        }
        let norm_current_link: PathBuf = config.current_link.components().collect();
        let link_meta = fs::symlink_metadata(&norm_current_link).map_err(|err| {
            ReleaseError::io(
                format!(
                    "inspecting current release link {}",
                    norm_current_link.display()
                ),
                err,
            )
        })?;
        if !link_meta.file_type().is_symlink() || link_meta.uid() != 0 {
            return Err(ReleaseError::PathValidation {
                path: norm_current_link,
                reason: format!(
                    "refusing untrusted current release symlink ownership (uid={}) while running as root",
                    link_meta.uid()
                ),
            });
        }
        let norm_releases_dir: PathBuf = config.releases_dir.components().collect();
        let releases_meta = fs::symlink_metadata(&norm_releases_dir).map_err(|err| {
            ReleaseError::io(
                format!(
                    "inspecting releases directory {}",
                    norm_releases_dir.display()
                ),
                err,
            )
        })?;
        if releases_meta.file_type().is_symlink()
            || !releases_meta.file_type().is_dir()
            || releases_meta.uid() != 0
            || (releases_meta.mode() & 0o022) != 0
        {
            return Err(ReleaseError::PathValidation {
                path: norm_releases_dir,
                reason: format!(
                    "refusing untrusted releases directory ownership/mode (uid={}, mode={:04o}) while running as root",
                    releases_meta.uid(),
                    releases_meta.mode() & 0o7777
                ),
            });
        }
        if release_meta.uid() != 0 || (release_meta.mode() & 0o022) != 0 {
            return Err(ReleaseError::PathValidation {
                path: release_dir,
                reason: format!(
                    "refusing untrusted active release directory ownership/mode (uid={}, mode={:04o}) while running as root",
                    release_meta.uid(),
                    release_meta.mode() & 0o7777
                ),
            });
        }
    }
    #[cfg(not(unix))]
    let _ = release_meta;

    for rel in ["bin/af", "af"] {
        let candidate = release_dir.join(rel);
        crate::fs_security::ensure_no_symlink_ancestors(&candidate)?;
        let meta = match fs::symlink_metadata(&candidate) {
            Ok(meta) => meta,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => continue,
            Err(err) => {
                return Err(ReleaseError::io(
                    format!(
                        "inspecting target release CLI binary {}",
                        candidate.display()
                    ),
                    err,
                ));
            }
        };
        if meta.file_type().is_symlink() || !meta.file_type().is_file() {
            return Err(ReleaseError::PathValidation {
                path: candidate,
                reason: "refusing symlinked or non-regular target release CLI binary".to_string(),
            });
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            if running_as_root {
                if let Some(parent_dir) = candidate.parent() {
                    ensure_trusted_root_dir_chain_for_config(
                        config,
                        parent_dir,
                        "target release CLI binary parent",
                    )?;
                }
                if meta.uid() != 0 || (meta.mode() & 0o022) != 0 {
                    return Err(ReleaseError::PathValidation {
                        path: candidate,
                        reason: format!(
                            "refusing untrusted target release CLI binary (uid={}, mode={:04o}) while running as root",
                            meta.uid(),
                            meta.mode() & 0o7777
                        ),
                    });
                }
            }
            if (meta.mode() & 0o111) == 0 {
                crate::engine::append_jsonl_log(
                    &config.log_file,
                    "WARN",
                    &format!(
                        "Target release CLI binary {} is not executable (mode={:04o}); skipping handoff candidate.",
                        candidate.display(),
                        meta.mode() & 0o7777
                    ),
                );
                continue;
            }
        }
        return Ok(Some(candidate));
    }

    Ok(None)
}

fn build_target_reconcile_command(
    config: &ReleaseConfig,
    af_bin: &Path,
) -> tokio::process::Command {
    let mut cmd = tokio::process::Command::new(af_bin);
    cmd.arg("--json");
    if let Some(ref root) = config.isolated_root {
        cmd.arg("--root").arg(root);
    }
    cmd.args(["release", "reconcile-transcode"]);
    // Intentionally omit `--config`: all validated path configuration is forwarded explicitly
    // below via the allowlisted environment, and `AETHERFLOW_STAGE3_RECONCILE_HANDOFF=1` skips
    // on-disk conf auto-discovery so older rollback slots cannot fail parsing newer conf keys.

    // Use a minimal, secret-free allowlisted environment carrying only the validated
    // ReleaseConfig paths and non-secret runtime controls.
    cmd.env_clear();
    let path_val = std::env::var_os("PATH")
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| {
            std::ffi::OsString::from("/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin")
        });
    cmd.env("PATH", path_val);
    for key in [
        "LANG",
        "LC_ALL",
        "TZ",
        "AETHERFLOW_ALLOW_ISOLATED_SYSTEMD_LIFECYCLE",
    ] {
        if let Some(val) = std::env::var_os(key) {
            if !val.is_empty() {
                cmd.env(key, val);
            }
        }
    }
    // Keep `/etc/aetherflow/aetherflow.env` secrets out of the reconciler child;
    // all validated path configuration is forwarded explicitly via env below.
    cmd.env("AETHERFLOW_SKIP_ENV_FILES", "1");

    cmd.env("RELEASES_DIR", &config.releases_dir);
    cmd.env("CURRENT_LINK", &config.current_link);
    cmd.env("REPO_DIR", &config.repo_dir);
    cmd.env("LEGACY_OPT_ROOT", &config.legacy_opt_root);
    cmd.env("DRY_RUN_ROOT", &config.dry_run_root);
    cmd.env("LOG_FILE", &config.log_file);
    cmd.env("DATA_DIR", &config.data_dir);
    cmd.env("ENV_DIR", &config.env_dir);
    cmd.env("ENV_FILE", &config.env_file);
    cmd.env("SQLITE_DB", &config.sqlite_db);
    cmd.env("SYSTEMD_UNITS_SRC", &config.systemd_units_src);
    cmd.env("SYSTEMD_UNITS_DST", &config.systemd_units_dst);
    cmd.env("CLI_BIN_DIR", &config.cli_bin_dir);
    if let Some(ref root) = config.isolated_root {
        cmd.env("AETHERFLOW_RELEASE_ROOT", root);
    }
    if let Some(ref db_override) = config.af_db_path_override {
        cmd.env("AF_DB_PATH", db_override);
    }
    cmd.env(STAGE3_RECONCILE_HANDOFF_ENV, "1");
    cmd
}

fn parse_transcode_app_ids_forward_compat(
    field_name: &str,
    value: Option<&serde_json::Value>,
    log_file: &Path,
) -> Result<Option<Vec<TranscodeAppId>>, String> {
    let Some(val) = value else {
        return Ok(None);
    };
    if val.is_null() {
        return Ok(None);
    }
    let items = val.as_array().ok_or_else(|| {
        format!(
            "target release reconciler field '{}' must be a JSON array",
            field_name
        )
    })?;
    let mut apps = Vec::new();
    for item in items {
        let Some(raw) = item.as_str() else {
            return Err(format!(
                "target release reconciler field '{}' entries must be strings",
                field_name
            ));
        };
        match serde_json::from_value::<TranscodeAppId>(serde_json::Value::String(raw.to_string())) {
            Ok(app) => {
                if !apps.contains(&app) {
                    apps.push(app);
                }
            }
            Err(_) => {
                crate::engine::append_jsonl_log(
                    log_file,
                    "INFO",
                    &format!(
                        "Ignoring unrecognized future transcode app identifier {:?} from target release reconciler.",
                        raw
                    ),
                );
            }
        }
    }
    Ok(Some(apps))
}

fn parse_target_reconcile_report(
    stdout: &[u8],
    log_file: &Path,
) -> Result<TranscodeReconcileReport, String> {
    let text = std::str::from_utf8(stdout)
        .map_err(|err| format!("target release reconciler emitted non-UTF-8 stdout: {err}"))?;
    let val: serde_json::Value = serde_json::from_str(text.trim())
        .map_err(|err| format!("target release reconciler emitted invalid JSON envelope: {err}"))?;
    let obj = val
        .as_object()
        .ok_or_else(|| "target release reconciler JSON envelope must be an object".to_string())?;
    let status = obj.get("status").and_then(serde_json::Value::as_str);
    if status != Some("ok") {
        return Err(format!(
            "target release reconciler reported non-ok status {:?}",
            status
        ));
    }
    let domain = obj.get("domain").and_then(serde_json::Value::as_str);
    let action = obj.get("action").and_then(serde_json::Value::as_str);
    if domain != Some("release") || action != Some("reconcile-transcode") {
        return Err(format!(
            "unexpected target release reconciler envelope identity ({:?}/{:?})",
            domain, action
        ));
    }
    let data = obj
        .get("data")
        .and_then(serde_json::Value::as_object)
        .ok_or_else(|| {
            "target release reconciler JSON envelope missing 'data' object".to_string()
        })?;
    if data.get("dry_run").and_then(serde_json::Value::as_bool) == Some(true) {
        return Err("target release reconciler unexpectedly ran in dry-run mode".to_string());
    }

    let get_bool = |key: &str| {
        data.get(key)
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false)
    };
    let enabled_apps =
        parse_transcode_app_ids_forward_compat("enabled_apps", data.get("enabled_apps"), log_file)?
            .unwrap_or_default();
    let changed_apps =
        parse_transcode_app_ids_forward_compat("changed_apps", data.get("changed_apps"), log_file)?
            .unwrap_or_default();
    let explicit_apps_needing_idle_restart = parse_transcode_app_ids_forward_compat(
        "apps_needing_idle_restart",
        data.get("apps_needing_idle_restart"),
        log_file,
    )?;
    let report = TranscodeReconcileReport {
        shim_dirs_changed: get_bool("shim_dirs_changed"),
        transcode_env_migrated: get_bool("transcode_env_migrated"),
        transcode_env_mode_fixed: get_bool("transcode_env_mode_fixed"),
        dispatcher_runtime_dir_fixed: get_bool("dispatcher_runtime_dir_fixed"),
        tmpfiles_changed: get_bool("tmpfiles_changed"),
        jellyfin_dropin_present: get_bool("jellyfin_dropin_present"),
        jellyfin_dropin_changed: get_bool("jellyfin_dropin_changed"),
        enabled_apps,
        changed_apps,
        worker_unit_changed: get_bool("worker_unit_changed"),
        api_dropin_changed: get_bool("api_dropin_changed"),
        runner_dropin_changed: get_bool("runner_dropin_changed"),
        explicit_apps_needing_idle_restart,
    };
    Ok(report)
}

fn matches_legacy_unsupported_subcommand_text(msg_lower: &str) -> bool {
    msg_lower.contains("unknown release subcommand \"reconcile-transcode\"")
        || msg_lower.contains("unknown release subcommand 'reconcile-transcode'")
        || msg_lower.contains("unknown command \"release\"")
        || msg_lower.contains("unknown command 'release'")
        || msg_lower.contains("unrecognized subcommand 'reconcile-transcode'")
        || msg_lower.contains("unrecognized subcommand \"reconcile-transcode\"")
        || msg_lower.contains("unknown subcommand 'reconcile-transcode'")
        || msg_lower.contains("unknown subcommand \"reconcile-transcode\"")
}

fn is_unsupported_reconcile_subcommand(status: std::process::ExitStatus, stderr: &[u8]) -> bool {
    if !matches!(status.code(), Some(2 | 6)) {
        return false;
    }
    let stderr_text = String::from_utf8_lossy(stderr);
    let trimmed = stderr_text.trim();
    if let Ok(val) = serde_json::from_str::<serde_json::Value>(trimmed) {
        if let Some(obj) = val.as_object() {
            let domain = obj.get("domain").and_then(serde_json::Value::as_str);
            let action = obj.get("action").and_then(serde_json::Value::as_str);
            if domain == Some("cli") && action == Some("parse") {
                let msg = obj
                    .get("message")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("")
                    .to_ascii_lowercase();
                return matches_legacy_unsupported_subcommand_text(&msg);
            }
            return false;
        }
    }
    let lower = trimmed.to_ascii_lowercase();
    matches_legacy_unsupported_subcommand_text(&lower)
}

fn is_structured_release_reconcile_error(stderr: &[u8]) -> bool {
    let stderr_text = String::from_utf8_lossy(stderr);
    let Ok(val) = serde_json::from_str::<serde_json::Value>(stderr_text.trim()) else {
        return false;
    };
    let Some(obj) = val.as_object() else {
        return false;
    };
    obj.get("status").and_then(serde_json::Value::as_str) == Some("error")
        && obj.get("domain").and_then(serde_json::Value::as_str) == Some("release")
        && obj.get("action").and_then(serde_json::Value::as_str) == Some("reconcile-transcode")
        && obj.get("error_kind").and_then(serde_json::Value::as_str) != Some("handoff_config_error")
}

fn extract_child_error_detail(stdout: &[u8], stderr: &[u8]) -> String {
    let stderr_str = String::from_utf8_lossy(stderr).trim().to_string();
    if !stderr_str.is_empty() {
        if let Ok(val) = serde_json::from_str::<serde_json::Value>(&stderr_str) {
            if let Some(msg) = val.get("message").and_then(serde_json::Value::as_str) {
                if !msg.trim().is_empty() {
                    return msg.trim().to_string();
                }
            }
        }
        return stderr_str;
    }
    let stdout_str = String::from_utf8_lossy(stdout).trim().to_string();
    if !stdout_str.is_empty() {
        stdout_str
    } else {
        "no diagnostic output".to_string()
    }
}

/// Hands off post-swap peer transcode reconciliation to the newly activated release's `af`
/// binary under `config.current_link` (`af release reconcile-transcode`), so reconciler fixes
/// shipped in the target release take effect immediately on the first self-update instead of
/// lagging by one release.
///
/// Falls back cleanly to in-process [`reconcile_peer_transcode_state`] when:
/// - no executable target release `af` binary is present under `config.current_link`,
/// - an older target release binary (e.g., during rollback) does not recognize the
///   `release reconcile-transcode` subcommand, or
/// - executing a synthetic placeholder binary returns `ENOEXEC`.
///
/// Fails closed on symlink/permission/ownership tampering, timeouts, malformed responses, or
/// actual reconciliation errors returned by the target release binary.
pub fn reconcile_peer_transcode_state_for_active_release(
    config: &ReleaseConfig,
) -> ReleaseResult<TranscodeReconcileReport> {
    reconcile_peer_transcode_state_for_active_release_inner(config, TARGET_RECONCILE_TIMEOUT, false)
}

/// Stage 4 rollback variant of [`reconcile_peer_transcode_state_for_active_release`].
///
/// Never executes an untrusted binary and still propagates real reconciliation errors reported
/// by the target (`domain == "release"`), while logging an `ERROR` and falling back to in-process
/// reconciliation on target-binary validation, transport, timeout, or malformed-output failures so
/// rollback can finish restarting services onto the reverted release.
pub fn reconcile_peer_transcode_state_for_rollback(
    config: &ReleaseConfig,
) -> ReleaseResult<TranscodeReconcileReport> {
    reconcile_peer_transcode_state_for_active_release_inner(config, TARGET_RECONCILE_TIMEOUT, true)
}

#[cfg(test)]
pub(crate) fn reconcile_peer_transcode_state_for_active_release_with_timeout(
    config: &ReleaseConfig,
    timeout: Duration,
) -> ReleaseResult<TranscodeReconcileReport> {
    reconcile_peer_transcode_state_for_active_release_inner(config, timeout, false)
}

#[cfg(test)]
pub(crate) fn reconcile_peer_transcode_state_for_rollback_with_timeout(
    config: &ReleaseConfig,
    timeout: Duration,
) -> ReleaseResult<TranscodeReconcileReport> {
    reconcile_peer_transcode_state_for_active_release_inner(config, timeout, true)
}

fn reconcile_peer_transcode_state_for_active_release_inner(
    config: &ReleaseConfig,
    timeout: Duration,
    fallback_on_transport_error: bool,
) -> ReleaseResult<TranscodeReconcileReport> {
    if std::env::var(STAGE3_RECONCILE_HANDOFF_ENV).ok().as_deref() == Some("1") {
        crate::engine::append_jsonl_log(
            &config.log_file,
            "WARN",
            "Nested Stage 3 peer transcode handoff detected; running peer transcode reconciliation in-process.",
        );
        return reconcile_peer_transcode_state(config);
    }

    let af_bin = match resolve_active_release_af_binary(config) {
        Ok(Some(bin)) => bin,
        Ok(None) => {
            crate::engine::append_jsonl_log(
                &config.log_file,
                "INFO",
                &format!(
                    "Target release CLI binary not found under {}; running peer transcode reconciliation in-process.",
                    config.current_link.display()
                ),
            );
            return reconcile_peer_transcode_state(config);
        }
        Err(err) if fallback_on_transport_error => {
            crate::engine::append_jsonl_log(
                &config.log_file,
                "ERROR",
                &format!(
                    "Rollback target release CLI validation failed ({}); skipping untrusted binary and falling back to in-process peer transcode reconciliation.",
                    err
                ),
            );
            return reconcile_peer_transcode_state(config);
        }
        Err(err) => return Err(err),
    };

    let cmd = build_target_reconcile_command(config, &af_bin);
    let action_desc = format!("{} release reconcile-transcode", af_bin.display());
    match crate::process_group::output_blocking(
        cmd,
        None,
        timeout,
        TARGET_RECONCILE_MAX_OUTPUT_BYTES,
    ) {
        Ok(out) if out.status.success() => {
            match parse_target_reconcile_report(&out.stdout, &config.log_file) {
                Ok(report) => {
                    crate::engine::append_jsonl_log(
                        &config.log_file,
                        "INFO",
                        &format!(
                            "Delegated post-swap peer transcode reconciliation to target release binary {}.",
                            af_bin.display()
                        ),
                    );
                    Ok(report)
                }
                Err(reason) if fallback_on_transport_error => {
                    crate::engine::append_jsonl_log(
                        &config.log_file,
                        "ERROR",
                        &format!(
                            "Rollback target release reconciler {} returned malformed output ({}); falling back to in-process peer transcode reconciliation.",
                            af_bin.display(),
                            reason
                        ),
                    );
                    reconcile_peer_transcode_state(config)
                }
                Err(reason) => Err(ReleaseError::Systemd {
                    action: action_desc,
                    reason,
                }),
            }
        }
        Ok(out) => {
            if is_unsupported_reconcile_subcommand(out.status, &out.stderr) {
                crate::engine::append_jsonl_log(
                    &config.log_file,
                    "WARN",
                    &format!(
                        "Target release binary {} does not support 'release reconcile-transcode' (likely rollback to older release); falling back to in-process peer transcode reconciliation.",
                        af_bin.display()
                    ),
                );
                return reconcile_peer_transcode_state(config);
            }
            let detail = extract_child_error_detail(&out.stdout, &out.stderr);
            if fallback_on_transport_error && !is_structured_release_reconcile_error(&out.stderr) {
                crate::engine::append_jsonl_log(
                    &config.log_file,
                    "ERROR",
                    &format!(
                        "Rollback target release reconciler {} exited abnormally ({}: {}); falling back to in-process peer transcode reconciliation.",
                        af_bin.display(),
                        out.status,
                        detail
                    ),
                );
                return reconcile_peer_transcode_state(config);
            }
            Err(ReleaseError::Systemd {
                action: action_desc,
                reason: format!("exit {}: {}", out.status, detail),
            })
        }
        #[cfg(unix)]
        Err(err) if err.raw_os_error() == Some(libc::ENOEXEC) => {
            crate::engine::append_jsonl_log(
                &config.log_file,
                "WARN",
                &format!(
                    "Target release binary {} is not directly executable (ENOEXEC); falling back to in-process peer transcode reconciliation.",
                    af_bin.display()
                ),
            );
            reconcile_peer_transcode_state(config)
        }
        Err(err) if fallback_on_transport_error => {
            crate::engine::append_jsonl_log(
                &config.log_file,
                "ERROR",
                &format!(
                    "Rollback target release reconciler {} failed to run ({}); falling back to in-process peer transcode reconciliation.",
                    af_bin.display(),
                    err
                ),
            );
            reconcile_peer_transcode_state(config)
        }
        Err(err) => Err(ReleaseError::Systemd {
            action: action_desc,
            reason: err.to_string(),
        }),
    }
}

/// Atomically refreshes an already-installed transcode shim (`.../usr/lib/aetherflow/transcode/ffmpeg`)
/// from the active release's `bin/af-transcode` binary.
///
/// - Stays dormant (`Ok(false)`) when the shim file does not exist or when the active release
///   does not include `bin/af-transcode` (legacy bundle compatibility).
/// - Fails closed (`Err(ReleaseError::PathValidation)`) if the shim path, any existing ancestor,
///   or the source `bin/af-transcode` path is a symlink or non-regular file.
/// - Copies via an exclusive sibling temp file (`0755`, `O_NOFOLLOW`), fsyncs, closes the write
///   descriptor, and atomically `rename`s over `ffmpeg` to prevent `ETXTBSY` and partial binaries.
pub fn refresh_installed_transcode_shim(config: &ReleaseConfig) -> ReleaseResult<bool> {
    let shim_path = resolve_transcode_shim_path(config);
    crate::fs_security::ensure_no_symlink_ancestors(&shim_path)?;

    match fs::symlink_metadata(&shim_path) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                return Err(ReleaseError::PathValidation {
                    path: shim_path,
                    reason: "refusing symlinked transcode shim path".to_string(),
                });
            }
            if !meta.file_type().is_file() {
                return Err(ReleaseError::PathValidation {
                    path: shim_path,
                    reason: "refusing non-regular transcode shim path".to_string(),
                });
            }
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(err) => {
            return Err(ReleaseError::io(
                format!("inspecting transcode shim {}", shim_path.display()),
                err,
            ));
        }
    }

    let _ = ensure_transcode_shim_dirs_traversable(config)?;

    let Some(release_dir) = active_release_directory(config)? else {
        return Ok(false);
    };
    let src_bin = release_dir.join("bin/af-transcode");
    crate::fs_security::ensure_no_symlink_ancestors(&src_bin)?;

    let mut src_opts = fs::OpenOptions::new();
    src_opts.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        src_opts.custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC);
    }
    let mut src_file = match src_opts.open(&src_bin) {
        Ok(file) => file,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(err) => {
            return Err(ReleaseError::io(
                format!("opening release transcode binary {}", src_bin.display()),
                err,
            ));
        }
    };
    let src_meta = src_file.metadata().map_err(|err| {
        ReleaseError::io(
            format!("inspecting release transcode binary {}", src_bin.display()),
            err,
        )
    })?;
    if !src_meta.is_file() {
        return Err(ReleaseError::PathValidation {
            path: src_bin,
            reason: "release bin/af-transcode must be a regular non-symlink file".to_string(),
        });
    }

    let shim_dir = shim_path
        .parent()
        .ok_or_else(|| ReleaseError::PathValidation {
            path: shim_path.clone(),
            reason: "transcode shim path has no parent directory".to_string(),
        })?;
    let tmp_path = shim_dir.join(format!(
        ".ffmpeg.tmp.{}.{}",
        std::process::id(),
        uuid::Uuid::new_v4()
    ));

    let mut tmp_opts = fs::OpenOptions::new();
    tmp_opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        tmp_opts
            .mode(0o755)
            .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC);
    }
    let mut tmp_file = tmp_opts.open(&tmp_path).map_err(|err| {
        ReleaseError::io(
            format!(
                "creating temporary transcode shim file {}",
                tmp_path.display()
            ),
            err,
        )
    })?;

    let write_res: ReleaseResult<()> = (|| {
        std::io::copy(&mut src_file, &mut tmp_file).map_err(|err| {
            ReleaseError::io(
                format!(
                    "copying transcode binary {} -> {}",
                    src_bin.display(),
                    tmp_path.display()
                ),
                err,
            )
        })?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            use std::os::unix::io::AsRawFd;
            tmp_file
                .set_permissions(fs::Permissions::from_mode(0o755))
                .map_err(|err| {
                    ReleaseError::io(
                        format!(
                            "setting mode 0755 on temporary transcode shim {}",
                            tmp_path.display()
                        ),
                        err,
                    )
                })?;
            if unsafe { libc::geteuid() } == 0 {
                let rc = unsafe { libc::fchown(tmp_file.as_raw_fd(), 0, 0) };
                if rc != 0 {
                    return Err(ReleaseError::io(
                        format!(
                            "setting root:root ownership on temporary transcode shim {}",
                            tmp_path.display()
                        ),
                        std::io::Error::last_os_error(),
                    ));
                }
            }
        }
        tmp_file.sync_all().map_err(|err| {
            ReleaseError::io(
                format!("fsync temporary transcode shim {}", tmp_path.display()),
                err,
            )
        })?;
        Ok(())
    })();

    // Close write descriptor before rename so concurrent execve never observes ETXTBSY.
    drop(tmp_file);
    if let Err(err) = write_res {
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }

    if let Err(err) = crate::fs_security::ensure_no_symlink_ancestors(&shim_path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }
    match fs::symlink_metadata(&shim_path) {
        Ok(meta) if !meta.file_type().is_symlink() && meta.file_type().is_file() => {}
        Ok(_) => {
            let _ = fs::remove_file(&tmp_path);
            return Err(ReleaseError::PathValidation {
                path: shim_path,
                reason: "transcode shim changed to symlink or non-regular file before rename"
                    .to_string(),
            });
        }
        Err(err) => {
            let _ = fs::remove_file(&tmp_path);
            return Err(ReleaseError::io(
                format!("re-verifying transcode shim {}", shim_path.display()),
                err,
            ));
        }
    }

    fs::rename(&tmp_path, &shim_path).map_err(|err| {
        let _ = fs::remove_file(&tmp_path);
        ReleaseError::io(
            format!(
                "atomically renaming {} -> {}",
                tmp_path.display(),
                shim_path.display()
            ),
            err,
        )
    })?;
    crate::fs_security::sync_parent_dir_best_effort(shim_dir);
    Ok(true)
}

/// Installs a packaged systemd unit file (`aetherflow-runner.service` or `aetherflow-api.service`)
/// into `systemd_units_dst` ONLY if the destination unit does not already exist.
///
/// Preserves the critical invariant from `install_packaged_unit` in `deploy/release-manager.sh`:
/// replacing an already-installed unit would drop host `ReadWritePaths` customizations when
/// the live SQLite database resides outside `/var/lib/aetherflow`.
///
/// Returns `Ok(true)` if the unit was newly installed, or `Ok(false)` if skipped/kept.
pub fn install_packaged_unit_if_missing(
    src_unit: &Path,
    systemd_units_dst: &Path,
) -> ReleaseResult<bool> {
    if !src_unit.is_file() {
        return Ok(false);
    }
    let Some(file_name) = src_unit.file_name() else {
        return Ok(false);
    };
    crate::fs_security::create_dir_all_no_symlinks(systemd_units_dst, 0o755)?;
    let dest = systemd_units_dst.join(file_name);
    if fs::symlink_metadata(&dest).is_ok() {
        // Keep installed unit untouched so custom ReadWritePaths are preserved
        return Ok(false);
    }
    crate::fs_security::atomic_copy_file_root_owned(src_unit, &dest, 0o644)?;
    Ok(true)
}

const RUNNER_HARDENING_DROPIN: &[u8] = b"[Service]\nUMask=0077\nRuntimeDirectory=aetherflow\nRuntimeDirectoryMode=0750\nRuntimeDirectoryPreserve=yes\nLogsDirectory=aetherflow\nLogsDirectoryMode=0750\nPrivateTmp=yes\nProtectClock=yes\nProtectKernelLogs=yes\nProtectKernelModules=yes\nProtectControlGroups=yes\nLockPersonality=yes\nRestrictRealtime=yes\nSystemCallArchitectures=native\nSystemCallFilter=~@clock @cpu-emulation @debug @module @obsolete @raw-io @reboot @swap\n";
const API_HARDENING_DROPIN: &[u8] = b"[Service]\nUMask=0027\nLogsDirectory=\nProtectClock=yes\nProtectKernelLogs=yes\nProtectKernelModules=yes\nLockPersonality=yes\nRestrictNamespaces=yes\nRestrictRealtime=yes\nSystemCallArchitectures=native\nRestrictAddressFamilies=AF_UNIX AF_INET AF_INET6 AF_NETLINK\n";

/// Atomically installs vendor-managed systemd hardening drop-ins matching `deploy/release-manager.sh`
/// without modifying existing base `.service` files (preserving custom operator `ReadWritePaths`/`BindPaths`
/// and allowing higher-numbered operator drop-ins such as `override.conf` to win).
///
/// Removes stale `05-aetherflow-unit-defaults.conf` (canonical units own `RestartSec`/`TimeoutStopSec`)
/// and removes stale `aetherflow-log-retention.service.d/10-aetherflow-hardening.conf` (canonical unit
/// sets `UMask=0027`).
pub fn install_systemd_hardening_dropins(
    systemd_units_dst: &Path,
    include_log_retention: bool,
) -> ReleaseResult<()> {
    crate::fs_security::create_dir_all_no_symlinks(systemd_units_dst, 0o755)?;
    let mut entries: Vec<(&str, Option<&[u8]>)> = vec![
        ("aetherflow-runner.service.d", Some(RUNNER_HARDENING_DROPIN)),
        ("aetherflow-api.service.d", Some(API_HARDENING_DROPIN)),
    ];
    if include_log_retention {
        entries.push(("aetherflow-log-retention.service.d", None));
    }
    for (dropin_dir_name, content_opt) in entries {
        let dropin_dir = systemd_units_dst.join(dropin_dir_name);
        let defaults_path = dropin_dir.join("05-aetherflow-unit-defaults.conf");
        let conf_path = dropin_dir.join("10-aetherflow-hardening.conf");
        crate::fs_security::ensure_no_symlink_ancestors(&defaults_path)?;
        crate::fs_security::ensure_no_symlink_ancestors(&conf_path)?;

        if fs::symlink_metadata(&defaults_path).is_ok() {
            fs::remove_file(&defaults_path).map_err(|e| {
                ReleaseError::io(
                    format!(
                        "removing stale unit defaults drop-in {}",
                        defaults_path.display()
                    ),
                    e,
                )
            })?;
        }

        let Some(content) = content_opt else {
            if fs::symlink_metadata(&conf_path).is_ok() {
                fs::remove_file(&conf_path).map_err(|e| {
                    ReleaseError::io(
                        format!(
                            "removing stale log-retention hardening drop-in {}",
                            conf_path.display()
                        ),
                        e,
                    )
                })?;
            }
            let _ = fs::remove_dir(&dropin_dir);
            continue;
        };

        crate::fs_security::create_dir_all_no_symlinks(&dropin_dir, 0o755)?;
        crate::fs_security::atomic_write_bytes_with_mode(&conf_path, content, 0o644)?;
    }
    Ok(())
}

/// Verifies that live systemd or PM2 lifecycle mutations are explicitly authorized
/// when running under an isolated release root (`--root` / `AETHERFLOW_RELEASE_ROOT`).
pub fn verify_isolated_systemd_lifecycle_authorized(config: &ReleaseConfig) -> ReleaseResult<()> {
    let Some(ref isolated_root) = config.isolated_root else {
        return Ok(());
    };
    let normalized_root = af_models::normalize_lexical_path(isolated_root, "isolated_root")
        .map_err(|reason| ReleaseError::PathValidation {
            path: isolated_root.clone(),
            reason,
        })?;
    if normalized_root == Path::new("/") {
        return Ok(());
    }

    let allow_flag = std::env::var("AETHERFLOW_ALLOW_ISOLATED_SYSTEMD_LIFECYCLE")
        .ok()
        .map(|val| val.trim().to_string())
        .unwrap_or_default();
    if allow_flag != "1" {
        return Err(ReleaseError::Systemd {
            action: "isolated_systemd_guard".to_string(),
            reason: format!(
                "refusing live host systemd/PM2 lifecycle mutation under isolated root '{}' without AETHERFLOW_ALLOW_ISOLATED_SYSTEMD_LIFECYCLE=1 and /etc/aetherflow-disposable-guest; pass --dry-run on non-disposable hosts",
                normalized_root.display()
            ),
        });
    }

    let marker_path = Path::new("/etc/aetherflow-disposable-guest");
    let marker_meta = fs::symlink_metadata(marker_path).map_err(|_| ReleaseError::Systemd {
        action: "isolated_systemd_guard".to_string(),
        reason: format!(
            "refusing live systemd/PM2 lifecycle mutation under isolated root '{}': missing disposable-guest marker file {}",
            normalized_root.display(),
            marker_path.display()
        ),
    })?;
    if !marker_meta.file_type().is_file() {
        return Err(ReleaseError::Systemd {
            action: "isolated_systemd_guard".to_string(),
            reason: format!(
                "refusing live systemd/PM2 lifecycle mutation under isolated root '{}': {} must be a regular non-symlink file",
                normalized_root.display(),
                marker_path.display()
            ),
        });
    }

    Ok(())
}

fn validate_cli_bin_dir(config: &ReleaseConfig) -> ReleaseResult<()> {
    if let Some(ref isolated_root) = config.isolated_root {
        af_models::validate_path_within_isolated_root(
            &config.cli_bin_dir,
            isolated_root,
            "CLI_BIN_DIR",
        )
        .map_err(|reason| ReleaseError::PathValidation {
            path: config.cli_bin_dir.clone(),
            reason,
        })?;
    }
    Ok(())
}

/// Preflights `config.cli_bin_dir` parent directory and write permissions BEFORE swapping `current`
/// when `release_dir` contains a CLI binary (`af` or `bin/af`), so permission/containment errors
/// fail cleanly pre-swap rather than stranding `current` on an unvalidated candidate.
pub fn preflight_cli_entrypoints(config: &ReleaseConfig, release_dir: &Path) -> ReleaseResult<()> {
    let has_af = release_dir.join("af").is_file() || release_dir.join("bin/af").is_file();
    if !has_af {
        return Ok(());
    }
    validate_cli_bin_dir(config)?;
    crate::fs_security::create_dir_all_no_symlinks(&config.cli_bin_dir, 0o755)?;

    let dest_af = config.cli_bin_dir.join("af");
    match fs::symlink_metadata(&dest_af) {
        Ok(meta) if !meta.file_type().is_symlink() => {
            // Existing regular wrapper (e.g. packages/system/af) is left untouched by sync_cli_entrypoints
            return Ok(());
        }
        Ok(_) => {}
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(err) => {
            return Err(ReleaseError::io(
                format!("inspecting CLI entrypoint {}", dest_af.display()),
                err,
            ));
        }
    }

    let probe_path = config.cli_bin_dir.join(format!(
        ".af-cli-preflight-{}-{}",
        std::process::id(),
        uuid::Uuid::new_v4()
    ));
    let mut opts = fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600).custom_flags(libc::O_NOFOLLOW);
    }
    let probe_file = opts.open(&probe_path).map_err(|err| {
        ReleaseError::io(
            format!(
                "preflighting writable CLI_BIN_DIR {}",
                config.cli_bin_dir.display()
            ),
            err,
        )
    })?;
    drop(probe_file);
    let _ = fs::remove_file(&probe_path);
    Ok(())
}

/// Synchronizes `<cli_bin_dir>/af` symlink when the release contains `af` or `bin/af`,
/// matching `sync_cli_entrypoints` in `deploy/release-manager.sh` while staying strictly
/// contained within `config.cli_bin_dir`.
pub fn sync_cli_entrypoints(config: &ReleaseConfig, epoch_id: &str) -> ReleaseResult<()> {
    validate_cli_bin_dir(config)?;

    let candidate_af = if config.current_link.join("bin/af").is_file() {
        Some(config.current_link.join("bin/af"))
    } else if config.current_link.join("af").is_file() {
        Some(config.current_link.join("af"))
    } else {
        None
    };

    let Some(target_af) = candidate_af else {
        return Ok(());
    };

    crate::fs_security::create_dir_all_no_symlinks(&config.cli_bin_dir, 0o755)?;

    let dest_af = config.cli_bin_dir.join("af");
    let replace_allowed = match fs::symlink_metadata(&dest_af) {
        Ok(meta) => meta.file_type().is_symlink(),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => true,
        Err(err) => {
            return Err(ReleaseError::io(
                format!("inspecting CLI entrypoint {}", dest_af.display()),
                err,
            ));
        }
    };
    if replace_allowed {
        crate::symlink::atomic_replace_file_symlink(
            &dest_af,
            &target_af,
            &format!("af.{}", epoch_id),
        )?;
    }
    Ok(())
}

/// Trait abstracting host service lifecycle operations (`systemctl` and legacy `pm2` cleanup).
/// Tests MUST use a mock implementation so real host services are never touched.
pub trait LifecycleController: Send + Sync {
    /// Returns `true` if this controller mutates real host systemd/PM2 state and therefore
    /// requires explicit disposable-guest authorization when `config.isolated_root` is active.
    fn requires_isolated_systemd_authorization(&self) -> bool {
        false
    }

    /// Queries `systemctl show -p Environment aetherflow-api` for Stage 0 database path resolution.
    fn query_unit_environment(&self, unit: &str) -> Option<String>;

    /// Installs packaged units if missing, reloads systemd, stops legacy `aetherflow-frontend.service` / PM2,
    /// and enables + restarts `aetherflow-runner.service` and `aetherflow-api.service`.
    fn restart_systemd_units(&self, config: &ReleaseConfig) -> ReleaseResult<()>;

    /// Stage 4 rollback variant of [`Self::restart_systemd_units`].
    fn restart_systemd_units_for_rollback(&self, config: &ReleaseConfig) -> ReleaseResult<()> {
        self.restart_systemd_units(config)
    }

    fn verify_running_release(&self, _config: &ReleaseConfig) -> ReleaseResult<()> {
        Ok(())
    }

    /// Stops `aetherflow-api.service` and `aetherflow-runner.service` prior to restoring a corrupted SQLite DB.
    fn stop_database_services(&self, db_path: &Path) -> ReleaseResult<()>;

    /// One-shot PM2 teardown (`pm2 kill`, `pm2 unstartup`) used by `migrate-systemd`.
    fn terminate_legacy_pm2(&self) -> ReleaseResult<()>;
}

/// Result of a single HTTP readiness check attempt.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HealthCheckAttempt {
    pub http_status: u16,
    pub body: String,
}

/// Trait abstracting the HTTP readiness probe (`GET /health/ready`).
pub trait HealthProber: Send + Sync {
    /// Performs a single HTTP GET against `endpoint`.
    fn check_once(&self, endpoint: &str) -> ReleaseResult<HealthCheckAttempt>;
}

/// Polls `prober` up to `retries` times with `interval` delay between attempts until HTTP 200
/// with JSON `"status": "ready"` or `"status": "ok"` is observed.
pub fn poll_readiness_probe(
    prober: &dyn HealthProber,
    endpoint: &str,
    retries: u32,
    interval: Duration,
) -> ReleaseResult<String> {
    let max_attempts = retries.max(1);
    let mut last_error = String::from("no attempts executed");

    for attempt in 1..=max_attempts {
        match prober.check_once(endpoint) {
            Ok(res) => {
                if res.http_status == 200 {
                    if let Some(status) = parse_health_status(&res.body) {
                        if is_healthy_status(&status) {
                            return Ok(status);
                        }
                        last_error = format!("HTTP 200 but status={}", status);
                    } else {
                        last_error = "HTTP 200 but missing/invalid JSON status field".to_string();
                    }
                } else {
                    last_error = format!("HTTP {}", res.http_status);
                }
            }
            Err(err) => {
                last_error = err.to_string();
            }
        }

        if attempt < max_attempts && !interval.is_zero() {
            std::thread::sleep(interval);
        }
    }

    Err(ReleaseError::HealthProbeFailed {
        endpoint: endpoint.to_string(),
        attempts: max_attempts,
        last_error,
    })
}

/// Bounded check that waits until no local listener accepts TCP connections on `addr`
/// (used during PM2 -> systemd migration so the old listener releases the port before
/// `aetherflow-api.service` binds it).
pub fn wait_for_listener_stopped(
    addr: std::net::SocketAddr,
    timeout: Duration,
) -> ReleaseResult<()> {
    let start = std::time::Instant::now();
    loop {
        match std::net::TcpStream::connect_timeout(&addr, Duration::from_millis(100)) {
            Err(_) => return Ok(()),
            Ok(stream) => {
                drop(stream);
                if start.elapsed() >= timeout {
                    return Err(ReleaseError::Systemd {
                        action: "terminate_legacy_pm2".to_string(),
                        reason: format!(
                            "legacy listener on {} is still accepting connections after {:?}",
                            addr, timeout
                        ),
                    });
                }
                std::thread::sleep(Duration::from_millis(50));
            }
        }
    }
}

/// Extracts a local `SocketAddr` from an HTTP endpoint URL (e.g., `http://127.0.0.1:8080/health/ready`).
pub fn parse_endpoint_socket_addr(endpoint: &str) -> Option<std::net::SocketAddr> {
    let parsed = url::Url::parse(endpoint).ok()?;
    let host = parsed.host_str()?;
    let port = parsed.port_or_known_default()?;
    format!("{}:{}", host, port).parse().ok()
}

/// Validates deployed frontend assets (`web/dist/index.html` and at least one non-empty `.wasm`)
/// when `web/dist` (or `web`) is present in `release_dir`.
///
/// Synthetic binary-only test fixtures that omit `web/dist` altogether pass cleanly.
pub fn verify_deployed_frontend_assets(release_dir: &Path) -> ReleaseResult<()> {
    let web_dir = release_dir.join("web");
    match fs::symlink_metadata(&web_dir) {
        Ok(meta) => {
            if meta.file_type().is_symlink() || !meta.is_dir() {
                return Err(ReleaseError::ArtifactVerification(format!(
                    "Deployed release web directory {} is a symlink or non-directory.",
                    web_dir.display()
                )));
            }
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(err) => {
            return Err(ReleaseError::io(
                format!("inspecting deployed web directory {}", web_dir.display()),
                err,
            ));
        }
    }

    let dist_dir = web_dir.join("dist");
    match fs::symlink_metadata(&dist_dir) {
        Ok(meta) => {
            if meta.file_type().is_symlink() || !meta.is_dir() {
                return Err(ReleaseError::ArtifactVerification(format!(
                    "Deployed release web/dist path {} is a symlink or non-directory.",
                    dist_dir.display()
                )));
            }
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(err) => {
            return Err(ReleaseError::io(
                format!(
                    "inspecting deployed web/dist directory {}",
                    dist_dir.display()
                ),
                err,
            ));
        }
    }

    let index_path = dist_dir.join("index.html");
    let has_index = fs::symlink_metadata(&index_path)
        .map(|m| !m.file_type().is_symlink() && m.is_file() && m.len() > 0)
        .unwrap_or(false);
    if !has_index {
        return Err(ReleaseError::ArtifactVerification(format!(
            "Deployed release is missing a non-empty regular {}.",
            index_path.display()
        )));
    }

    let entries = fs::read_dir(&dist_dir).map_err(|err| {
        ReleaseError::ArtifactVerification(format!(
            "Failed to inspect deployed frontend directory {}: {}",
            dist_dir.display(),
            err
        ))
    })?;
    for entry in entries {
        let entry = entry.map_err(|err| {
            ReleaseError::ArtifactVerification(format!(
                "Failed to read deployed frontend entry in {}: {}",
                dist_dir.display(),
                err
            ))
        })?;
        if !entry.file_name().to_string_lossy().ends_with(".wasm") {
            continue;
        }
        let path = entry.path();
        let meta = fs::symlink_metadata(&path).map_err(|err| {
            ReleaseError::ArtifactVerification(format!(
                "Failed to inspect deployed frontend asset {}: {}",
                path.display(),
                err
            ))
        })?;
        if !meta.file_type().is_symlink() && meta.is_file() && meta.len() > 0 {
            return Ok(());
        }
    }

    Err(ReleaseError::ArtifactVerification(format!(
        "Deployed release is missing a non-empty regular {}/*.wasm module.",
        dist_dir.display()
    )))
}

/// Production bare-metal Linux `LifecycleController` invoking `systemctl`.
#[derive(Debug, Clone, Default)]
pub struct SystemdLifecycleController;

impl LifecycleController for SystemdLifecycleController {
    fn verify_running_release(&self, config: &ReleaseConfig) -> ReleaseResult<()> {
        let expected = fs::canonicalize(config.current_link.join("aetherflow-api"))
            .map_err(|error| ReleaseError::io("resolving candidate executable", error))?;
        if let Some(release_dir) = expected.parent() {
            verify_deployed_frontend_assets(release_dir)?;
        }
        for unit in ["aetherflow-api.service", "aetherflow-runner.service"] {
            let output = Command::new("systemctl")
                .args(["show", "--property=MainPID", "--value", unit])
                .output()
                .map_err(|error| ReleaseError::io("querying service runtime identity", error))?;
            let pid = String::from_utf8_lossy(&output.stdout)
                .trim()
                .parse::<u32>()
                .ok();
            let actual = if output.status.success() {
                pid.filter(|pid| *pid > 0)
                    .and_then(|pid| fs::read_link(format!("/proc/{pid}/exe")).ok())
            } else {
                None
            };
            verify_executable_identity(unit, &expected, actual.as_deref())?;
        }
        let worker_sock = resolve_worker_socket_path(config);
        let _ = verify_transcode_worker_socket_ready_with_bin(
            Path::new("systemctl"),
            &worker_sock,
            true,
            Duration::from_secs(5),
            Duration::from_millis(250),
            Some(&config.log_file),
        )?;
        Ok(())
    }

    fn requires_isolated_systemd_authorization(&self) -> bool {
        true
    }

    fn query_unit_environment(&self, unit: &str) -> Option<String> {
        let out = Command::new("systemctl")
            .args(["show", "-p", "Environment", unit])
            .output()
            .ok()?;
        if !out.status.success() {
            return None;
        }
        let s = String::from_utf8_lossy(&out.stdout).into_owned();
        if s.trim().is_empty() {
            None
        } else {
            Some(s)
        }
    }

    fn restart_systemd_units(&self, config: &ReleaseConfig) -> ReleaseResult<()> {
        self.restart_systemd_units_inner(config, false)
    }

    fn restart_systemd_units_for_rollback(&self, config: &ReleaseConfig) -> ReleaseResult<()> {
        self.restart_systemd_units_inner(config, true)
    }

    fn stop_database_services(&self, _db_path: &Path) -> ReleaseResult<()> {
        // When `systemctl` is absent on a stripped container/test host (`ErrorKind::NotFound`),
        // match `release-manager.sh` (`if ! command -v systemctl ... return 0`).
        // When `systemctl` IS present, propagate any non-zero exit status so `restore_state_if_corrupted`
        // refuses to overwrite a database while live services are still running.
        run_systemctl_if_present(&[
            "stop",
            "aetherflow-api.service",
            "aetherflow-runner.service",
        ])
    }

    fn terminate_legacy_pm2(&self) -> ReleaseResult<()> {
        match Command::new("pm2").arg("kill").output() {
            Ok(out) => {
                if !out.status.success() {
                    let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
                    let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
                    let detail = if !stderr.is_empty() { stderr } else { stdout };
                    return Err(ReleaseError::Systemd {
                        action: "pm2 kill".to_string(),
                        reason: format!("exit {}: {}", out.status, detail),
                    });
                }
                let _ = Command::new("pm2").arg("unstartup").output();
                // Bounded check that the legacy listener on 127.0.0.1:8080 has terminated
                let default_addr: std::net::SocketAddr = "127.0.0.1:8080".parse().unwrap();
                wait_for_listener_stopped(default_addr, Duration::from_secs(5))?;
                Ok(())
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(ReleaseError::Systemd {
                action: "pm2 kill".to_string(),
                reason: e.to_string(),
            }),
        }
    }
}

impl SystemdLifecycleController {
    fn restart_systemd_units_inner(
        &self,
        config: &ReleaseConfig,
        is_rollback: bool,
    ) -> ReleaseResult<()> {
        verify_isolated_systemd_lifecycle_authorized(config)?;
        let packaged_systemd_dir = packaged_systemd_directory(config)?;
        let has_log_retention = packaged_systemd_dir
            .parent()
            .map(|deploy_dir| deploy_dir.join("log-retention.py").is_file())
            .unwrap_or(false);
        if packaged_systemd_dir.is_dir() {
            let _ = install_packaged_unit_if_missing(
                &packaged_systemd_dir.join("aetherflow-runner.service"),
                &config.systemd_units_dst,
            )?;
            let _ = install_packaged_unit_if_missing(
                &packaged_systemd_dir.join("aetherflow-api.service"),
                &config.systemd_units_dst,
            )?;
            if has_log_retention {
                let _ = install_packaged_unit_if_missing(
                    &packaged_systemd_dir.join("aetherflow-log-retention.service"),
                    &config.systemd_units_dst,
                )?;
                let _ = install_packaged_unit_if_missing(
                    &packaged_systemd_dir.join("aetherflow-log-retention.timer"),
                    &config.systemd_units_dst,
                )?;
            }
            install_systemd_hardening_dropins(&config.systemd_units_dst, has_log_retention)?;
        }

        if config.isolated_root.is_none() {
            crate::fs_security::apply_root_aetherflow_dir_ownership_and_mode(Path::new(
                "/run/aetherflow",
            ))?;
        }

        let _ = refresh_installed_transcode_shim(config)?;
        let reconcile_report = if is_rollback {
            reconcile_peer_transcode_state_for_rollback(config)?
        } else {
            reconcile_peer_transcode_state_for_active_release(config)?
        };

        run_systemctl(&config.log_file, &["daemon-reload"], true)?;

        let _ = run_systemctl(
            &config.log_file,
            &["stop", "aetherflow-frontend.service"],
            false,
        );
        let _ = run_systemctl(
            &config.log_file,
            &["disable", "aetherflow-frontend.service"],
            false,
        );
        let _ = Command::new("pm2")
            .args(["delete", "aetherflow-frontend", "aetherflow-api"])
            .output();

        run_systemctl(
            &config.log_file,
            &[
                "enable",
                "aetherflow-runner.service",
                "aetherflow-api.service",
            ],
            true,
        )?;
        run_systemctl(
            &config.log_file,
            &["restart", "aetherflow-runner.service"],
            true,
        )?;
        run_systemctl(
            &config.log_file,
            &["restart", "aetherflow-api.service"],
            true,
        )?;
        let _ = restart_transcode_worker_if_active_or_enabled_with_bin(
            Path::new("systemctl"),
            Some(&config.log_file),
        )?;

        let apps_to_restart = reconcile_report.apps_needing_idle_restart();
        if !apps_to_restart.is_empty() {
            let _ = restart_enabled_transcode_apps_if_idle_with_bin(
                Path::new("systemctl"),
                Path::new("/proc"),
                Path::new("/sys/fs/cgroup"),
                &apps_to_restart,
                &config.log_file,
            );
        }

        run_post_restart_log_retention_with_bin(Path::new("systemctl"), config, has_log_retention);
        Ok(())
    }
}

fn run_systemctl_if_present(args: &[&str]) -> ReleaseResult<()> {
    let action_desc = format!("systemctl {}", args.join(" "));
    match Command::new("systemctl").args(args).output() {
        Ok(out) => {
            if out.status.success() {
                Ok(())
            } else {
                let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
                let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
                let detail = if !stderr.is_empty() { stderr } else { stdout };
                Err(ReleaseError::Systemd {
                    action: action_desc,
                    reason: format!("exit {}: {}", out.status, detail),
                })
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(ReleaseError::Systemd {
            action: action_desc,
            reason: e.to_string(),
        }),
    }
}

pub fn run_post_restart_log_retention_with_bin(
    systemctl_bin: &Path,
    config: &ReleaseConfig,
    has_log_retention: bool,
) {
    if config.isolated_root.is_none() {
        if let Err(err) = crate::fs_security::apply_root_aetherflow_dir_ownership_and_mode(
            Path::new("/var/log/aetherflow"),
        ) {
            crate::engine::append_jsonl_log(
                &config.log_file,
                "WARN",
                &format!(
                    "Best-effort /var/log/aetherflow ownership setup failed (continuing): {err}"
                ),
            );
        }
    }
    if has_log_retention {
        let _ = run_systemctl_with_bin(
            systemctl_bin,
            Some(&config.log_file),
            &["enable", "--now", "aetherflow-log-retention.timer"],
            false,
        );
        let _ = run_systemctl_with_bin(
            systemctl_bin,
            Some(&config.log_file),
            &["start", "aetherflow-log-retention.service"],
            false,
        );
    }
}

fn run_systemctl(log_file: &Path, args: &[&str], required: bool) -> ReleaseResult<()> {
    run_systemctl_with_bin(Path::new("systemctl"), Some(log_file), args, required)
}

fn run_systemctl_with_bin(
    systemctl_bin: &Path,
    log_file: Option<&Path>,
    args: &[&str],
    required: bool,
) -> ReleaseResult<()> {
    let action_desc = format!("systemctl {}", args.join(" "));
    match Command::new(systemctl_bin).args(args).output() {
        Ok(out) => {
            if out.status.success() {
                Ok(())
            } else {
                let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
                let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
                let detail = if !stderr.is_empty() { stderr } else { stdout };
                if !required {
                    if let Some(log_file) = log_file {
                        crate::engine::append_jsonl_log(
                            log_file,
                            "WARN",
                            &format!(
                                "Best-effort {action_desc} failed (exit {}): {detail}",
                                out.status
                            ),
                        );
                    }
                    Ok(())
                } else {
                    Err(ReleaseError::Systemd {
                        action: action_desc,
                        reason: format!("exit {}: {}", out.status, detail),
                    })
                }
            }
        }
        Err(e) => {
            if !required {
                if let Some(log_file) = log_file {
                    crate::engine::append_jsonl_log(
                        log_file,
                        "WARN",
                        &format!("Best-effort {action_desc} failed to execute: {e}"),
                    );
                }
                Ok(())
            } else {
                Err(ReleaseError::Systemd {
                    action: action_desc,
                    reason: e.to_string(),
                })
            }
        }
    }
}

fn systemctl_unit_is_active(systemctl_bin: &Path, unit: &str) -> ReleaseResult<bool> {
    let action_desc = format!("systemctl is-active --quiet {unit}");
    match Command::new(systemctl_bin)
        .args(["is-active", "--quiet", unit])
        .output()
    {
        Ok(out) => Ok(out.status.success()),
        Err(e) => Err(ReleaseError::Systemd {
            action: action_desc,
            reason: e.to_string(),
        }),
    }
}

/// Returns `true` only when `systemctl is-enabled` reports `enabled` or `enabled-runtime`. The exit
/// status alone is not enough: it is also 0 for `static`, `alias`, `indirect`, `generated` and
/// `transient` units, which nobody enabled and which must not be started by a self-update.
fn systemctl_unit_is_enabled(systemctl_bin: &Path, unit: &str) -> ReleaseResult<bool> {
    let action_desc = format!("systemctl is-enabled {unit}");
    match Command::new(systemctl_bin)
        .args(["is-enabled", unit])
        .output()
    {
        Ok(out) => {
            let stdout = String::from_utf8_lossy(&out.stdout);
            let state = stdout.lines().next().unwrap_or("").trim();
            Ok(matches!(state, "enabled" | "enabled-runtime"))
        }
        Err(e) => Err(ReleaseError::Systemd {
            action: action_desc,
            reason: e.to_string(),
        }),
    }
}

/// Result of post-deploy `af-transcode-worker.service` socket verification.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkerSocketCheckOutcome {
    /// Worker unit is neither active nor enabled; socket check skipped.
    Skipped,
    /// Worker unit is active or enabled and its Unix socket exists.
    Present,
    /// Worker unit is enabled (not active, or non-strict check) and its Unix socket is missing;
    /// a prominent warning was logged without failing the deploy.
    MissingWarned,
}

/// Resolves the expected transcode worker Unix socket path for post-deploy verification.
pub fn resolve_worker_socket_path(config: &ReleaseConfig) -> PathBuf {
    let raw = std::env::var("AF_TRANSCODE_WORKER_SOCK")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .or_else(|| {
            let env_path = resolve_root_relative(config, TRANSCODE_ENV_FILE_RELATIVE);
            crate::config::read_env_file_value(&env_path, "AF_TRANSCODE_WORKER_SOCK")
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
        })
        .unwrap_or_else(|| DEFAULT_WORKER_SOCKET_PATH.to_string());
    if let Some(ref root) = config.isolated_root {
        let candidate = PathBuf::from(&raw);
        if candidate.starts_with(root) {
            candidate
        } else {
            root.join(raw.trim_start_matches('/'))
        }
    } else {
        PathBuf::from(raw)
    }
}

fn path_is_unix_socket(path: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::FileTypeExt;
        fs::symlink_metadata(path)
            .map(|meta| meta.file_type().is_socket())
            .unwrap_or(false)
    }
    #[cfg(not(unix))]
    {
        path.exists()
    }
}

/// Verifies that the transcode worker Unix socket exists after deployment whenever
/// `af-transcode-worker.service` is active or enabled.
///
/// - When the unit is neither active nor enabled: returns [`WorkerSocketCheckOutcome::Skipped`].
/// - Polls up to `timeout` at `poll_interval` for `socket_path` to appear as a Unix socket.
/// - If still missing and the unit is active with `require_socket_if_active = true`: returns
///   [`ReleaseError::HealthProbe`] so a broken deploy fails fast and rolls back.
/// - If still missing and the unit is enabled but inactive (e.g. held down by an operator
///   dependency drop-in such as `Requires=mergerfs.service`): logs a prominent `WARN` and returns
///   [`WorkerSocketCheckOutcome::MissingWarned`].
pub fn verify_transcode_worker_socket_ready_with_bin(
    systemctl_bin: &Path,
    socket_path: &Path,
    require_socket_if_active: bool,
    timeout: Duration,
    poll_interval: Duration,
    log_file: Option<&Path>,
) -> ReleaseResult<WorkerSocketCheckOutcome> {
    let is_active = systemctl_unit_is_active(systemctl_bin, TRANSCODE_WORKER_UNIT)?;
    let is_enabled = if is_active {
        true
    } else {
        systemctl_unit_is_enabled(systemctl_bin, TRANSCODE_WORKER_UNIT)?
    };
    if !is_active && !is_enabled {
        return Ok(WorkerSocketCheckOutcome::Skipped);
    }

    let deadline = Instant::now() + timeout;
    loop {
        if path_is_unix_socket(socket_path) {
            if let Some(log_file) = log_file {
                crate::engine::append_jsonl_log(
                    log_file,
                    "INFO",
                    &format!(
                        "Post-deploy check PASSED: transcode worker socket {} is present.",
                        socket_path.display()
                    ),
                );
            }
            return Ok(WorkerSocketCheckOutcome::Present);
        }
        let now = Instant::now();
        if now >= deadline {
            break;
        }
        let sleep_for = poll_interval.min(deadline.saturating_duration_since(now));
        if sleep_for.is_zero() {
            break;
        }
        std::thread::sleep(sleep_for);
    }

    if is_active && require_socket_if_active {
        let msg = format!(
            "Post-deploy check FAILED: {TRANSCODE_WORKER_UNIT} is active but worker socket {} is missing after {} ms",
            socket_path.display(),
            timeout.as_millis()
        );
        if let Some(log_file) = log_file {
            crate::engine::append_jsonl_log(log_file, "ERROR", &msg);
        }
        return Err(ReleaseError::HealthProbeFailed {
            endpoint: socket_path.display().to_string(),
            attempts: 1,
            last_error: msg,
        });
    }

    if let Some(log_file) = log_file {
        crate::engine::append_jsonl_log(
            log_file,
            "WARN",
            &format!(
                "Post-deploy check WARNING: {TRANSCODE_WORKER_UNIT} is enabled but worker socket {} is missing; remote transcoding on this host will remain unavailable until the worker starts.",
                socket_path.display()
            ),
        );
    }
    Ok(WorkerSocketCheckOutcome::MissingWarned)
}

/// Result of post-update `af-transcode-worker.service` restart/recovery.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkerRestartOutcome {
    /// Unit was neither active nor enabled; no restart was attempted.
    Skipped,
    /// Unit was active and required `systemctl restart` succeeded.
    RestartedActive,
    /// Unit was inactive/failed but enabled; best-effort `reset-failed` + `restart` succeeded.
    RecoveredEnabled,
    /// Unit was inactive/failed and enabled; best-effort recovery `restart` failed (logged WARN).
    RecoveryFailed,
}

/// Restarts `af-transcode-worker.service` when active (required; errors propagate) or recovers it
/// via best-effort `reset-failed` + `restart` when inactive/failed but enabled (e.g., stuck in
/// `activating (auto-restart)` or `failed` after `203/EXEC` on a pruned release path). Failures on
/// the already-broken recovery path are logged as `WARN` and do not fail the deploy.
pub(crate) fn restart_transcode_worker_if_active_or_enabled_with_bin(
    systemctl_bin: &Path,
    log_file: Option<&Path>,
) -> ReleaseResult<WorkerRestartOutcome> {
    if systemctl_unit_is_active(systemctl_bin, TRANSCODE_WORKER_UNIT)? {
        run_systemctl_with_bin(
            systemctl_bin,
            None,
            &["restart", TRANSCODE_WORKER_UNIT],
            true,
        )?;
        Ok(WorkerRestartOutcome::RestartedActive)
    } else if systemctl_unit_is_enabled(systemctl_bin, TRANSCODE_WORKER_UNIT)? {
        let _ = run_systemctl_with_bin(
            systemctl_bin,
            log_file,
            &["reset-failed", TRANSCODE_WORKER_UNIT],
            false,
        );
        match run_systemctl_with_bin(
            systemctl_bin,
            None,
            &["restart", TRANSCODE_WORKER_UNIT],
            true,
        ) {
            Ok(()) => Ok(WorkerRestartOutcome::RecoveredEnabled),
            Err(err) => {
                if let Some(log_file) = log_file {
                    crate::engine::append_jsonl_log(
                        log_file,
                        "WARN",
                        &format!(
                            "Best-effort recovery restart of enabled {TRANSCODE_WORKER_UNIT} failed (continuing deploy): {err}"
                        ),
                    );
                }
                Ok(WorkerRestartOutcome::RecoveryFailed)
            }
        }
    } else {
        Ok(WorkerRestartOutcome::Skipped)
    }
}

fn systemctl_show_property(systemctl_bin: &Path, unit: &str, property: &str) -> Option<String> {
    let out = Command::new(systemctl_bin)
        .args(["show", &format!("--property={property}"), "--value", unit])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let val = String::from_utf8_lossy(&out.stdout).trim().to_string();
    (!val.is_empty()).then_some(val)
}

fn proc_pid_is_transcode_child(proc_dir: &Path, pid: u32) -> bool {
    let pid_dir = proc_dir.join(pid.to_string());
    if let Ok(comm) = fs::read_to_string(pid_dir.join("comm")) {
        let lower = comm.trim().to_ascii_lowercase();
        if lower.contains("ffmpeg") || lower == "af-transcode" {
            return true;
        }
    }
    if let Ok(cmdline) = fs::read(pid_dir.join("cmdline")) {
        if let Some(first) = cmdline.split(|&b| b == 0).next() {
            let argv0 = String::from_utf8_lossy(first);
            let base = argv0
                .rsplit('/')
                .next()
                .unwrap_or(&argv0)
                .to_ascii_lowercase();
            if base.contains("ffmpeg") || base == "af-transcode" {
                return true;
            }
        }
    }
    false
}

fn parse_proc_stat_ppid(stat_text: &str) -> Option<u32> {
    let close_paren = stat_text.rfind(')')?;
    let rest = stat_text.get(close_paren + 2..)?;
    // Fields after ") ": state (0), ppid (1), ...
    rest.split_whitespace().nth(1)?.parse::<u32>().ok()
}

fn unit_has_active_ffmpeg_processes(
    systemctl_bin: &Path,
    proc_dir: &Path,
    cgroup_root: &Path,
    unit: &str,
    main_pid: u32,
) -> bool {
    // Primary (Linux cgroup v2): catches both direct children and reparented grandchildren
    // (important for Silo's `Setpgid: true` process groups).
    if let Some(cg_rel) = systemctl_show_property(systemctl_bin, unit, "ControlGroup") {
        let trimmed = cg_rel.trim().trim_start_matches('/');
        if !trimmed.is_empty() && !trimmed.contains("..") {
            let procs_path = cgroup_root.join(trimmed).join("cgroup.procs");
            if let Ok(procs_text) = fs::read_to_string(&procs_path) {
                for line in procs_text.lines() {
                    if let Ok(pid) = line.trim().parse::<u32>() {
                        if pid > 0 && pid != main_pid && proc_pid_is_transcode_child(proc_dir, pid)
                        {
                            return true;
                        }
                    }
                }
                return false;
            }
        }
    }

    // Fallback: scan `/proc/<pid>/stat` for direct children (`ppid == main_pid`).
    let Ok(entries) = fs::read_dir(proc_dir) else {
        return false;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Ok(pid) = name.to_string_lossy().parse::<u32>() else {
            continue;
        };
        if pid == 0 || pid == main_pid {
            continue;
        }
        let Ok(stat_text) = fs::read_to_string(entry.path().join("stat")) else {
            continue;
        };
        if parse_proc_stat_ppid(&stat_text) == Some(main_pid)
            && proc_pid_is_transcode_child(proc_dir, pid)
        {
            return true;
        }
    }
    false
}

/// Best-effort restarts each active, idle enabled transcode app (no active `ffmpeg`/`af-transcode`
/// child processes) after self-update reconciliation so updated drop-ins / `af-transcode` group
/// memberships take effect immediately without interrupting active playback.
///
/// Returns the list of apps that were successfully restarted. Never fails the caller's self-update.
pub fn restart_enabled_transcode_apps_if_idle(
    apps: &[TranscodeAppId],
    log_file: &Path,
) -> Vec<TranscodeAppId> {
    restart_enabled_transcode_apps_if_idle_with_bin(
        Path::new("systemctl"),
        Path::new("/proc"),
        Path::new("/sys/fs/cgroup"),
        apps,
        log_file,
    )
}

pub(crate) fn restart_enabled_transcode_apps_if_idle_with_bin(
    systemctl_bin: &Path,
    proc_dir: &Path,
    cgroup_root: &Path,
    apps: &[TranscodeAppId],
    log_file: &Path,
) -> Vec<TranscodeAppId> {
    let mut restarted = Vec::new();
    for &app in apps {
        let desc = app.descriptor();
        let unit = desc.service_unit;
        if !systemctl_unit_is_active(systemctl_bin, unit).unwrap_or(false) {
            continue;
        }
        let Some(main_pid) = systemctl_show_property(systemctl_bin, unit, "MainPID")
            .and_then(|v| v.parse::<u32>().ok())
            .filter(|&pid| pid > 0)
        else {
            continue;
        };
        if unit_has_active_ffmpeg_processes(systemctl_bin, proc_dir, cgroup_root, unit, main_pid) {
            crate::engine::append_jsonl_log(
                log_file,
                "INFO",
                &format!(
                    "Deferring {unit} restart after self-update because active ffmpeg transcode processes are running"
                ),
            );
            continue;
        }
        match run_systemctl_with_bin(systemctl_bin, Some(log_file), &["restart", unit], true) {
            Ok(()) => {
                crate::engine::append_jsonl_log(
                    log_file,
                    "INFO",
                    &format!("Restarted idle {unit} to apply updated transcode drop-in"),
                );
                restarted.push(app);
            }
            Err(err) => {
                crate::engine::append_jsonl_log(
                    log_file,
                    "WARN",
                    &format!("Best-effort restart of idle {unit} failed (continuing): {err}"),
                );
            }
        }
    }
    restarted
}

fn verify_executable_identity(
    unit: &str,
    expected: &Path,
    actual: Option<&Path>,
) -> ReleaseResult<()> {
    if actual == Some(expected) {
        return Ok(());
    }
    Err(ReleaseError::Systemd {
        action: format!("verify runtime identity of {unit}"),
        reason: format!("expected {}, running {:?}", expected.display(), actual),
    })
}

#[cfg(test)]
mod runtime_identity_tests {
    use super::*;

    #[test]
    fn healthy_old_service_is_not_a_successful_deployment() {
        let expected = Path::new("/opt/AetherFlow/releases/new/aetherflow-api");
        let old = Path::new("/opt/AetherFlow/releases/old/aetherflow-api");
        assert!(verify_executable_identity("api", expected, Some(old)).is_err());
        assert!(verify_executable_identity("runner", expected, None).is_err());
        assert!(verify_executable_identity("api", expected, Some(expected)).is_ok());
    }

    #[test]
    fn hardening_dropins_remove_stale_defaults_and_log_retention_hardening() {
        let tmp = std::env::temp_dir().join(format!(
            "af-dropin-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let _ = std::fs::remove_dir_all(&tmp);
        for unit in [
            "aetherflow-runner.service.d",
            "aetherflow-api.service.d",
            "aetherflow-log-retention.service.d",
        ] {
            let dir = tmp.join(unit);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(
                dir.join("05-aetherflow-unit-defaults.conf"),
                b"[Service]\nTimeoutStopSec=30s\n",
            )
            .unwrap();
        }
        std::fs::write(
            tmp.join("aetherflow-log-retention.service.d/10-aetherflow-hardening.conf"),
            b"[Service]\nUMask=0077\n",
        )
        .unwrap();

        std::fs::write(
            tmp.join("aetherflow-runner.service.d/10-aetherflow-hardening.conf"),
            b"[Service]\nLogsDirectoryPreserve=yes\n",
        )
        .unwrap();

        install_systemd_hardening_dropins(&tmp, true).expect("install dropins");

        for unit in [
            "aetherflow-runner.service.d",
            "aetherflow-api.service.d",
            "aetherflow-log-retention.service.d",
        ] {
            assert!(
                !tmp.join(unit)
                    .join("05-aetherflow-unit-defaults.conf")
                    .exists(),
                "stale 05-aetherflow-unit-defaults.conf must be removed in {unit}"
            );
        }
        assert!(
            !tmp.join("aetherflow-log-retention.service.d/10-aetherflow-hardening.conf")
                .exists(),
            "stale log-retention 10-aetherflow-hardening.conf must be removed"
        );
        assert!(
            !tmp.join("aetherflow-log-retention.service.d").exists(),
            "empty log-retention drop-in dir should be pruned"
        );
        let runner_hardening = std::fs::read_to_string(
            tmp.join("aetherflow-runner.service.d/10-aetherflow-hardening.conf"),
        )
        .expect("runner hardening");
        assert!(runner_hardening.contains("UMask=0077"));
        assert!(runner_hardening.contains("LogsDirectory=aetherflow\n"));
        assert!(!runner_hardening.contains("LogsDirectoryPreserve="));
        let api_hardening = std::fs::read_to_string(
            tmp.join("aetherflow-api.service.d/10-aetherflow-hardening.conf"),
        )
        .expect("api hardening");
        assert!(api_hardening.contains("UMask=0027"));
        assert!(api_hardening.contains("LogsDirectory="));

        let _ = std::fs::remove_dir_all(&tmp);
    }
}

/// Production HTTP `HealthProber` using `reqwest` with a 5-second per-attempt timeout.
#[derive(Debug, Clone, Default)]
pub struct ReqwestHealthProber;

impl HealthProber for ReqwestHealthProber {
    fn check_once(&self, endpoint: &str) -> ReleaseResult<HealthCheckAttempt> {
        let endpoint_owned = endpoint.to_string();
        std::thread::spawn(move || -> ReleaseResult<HealthCheckAttempt> {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(|e| ReleaseError::Systemd {
                    action: "health_probe_runtime".to_string(),
                    reason: e.to_string(),
                })?;
            rt.block_on(async move {
                let client = reqwest::Client::builder()
                    .timeout(Duration::from_secs(5))
                    .no_proxy()
                    .build()
                    .map_err(|e| ReleaseError::Systemd {
                        action: "health_probe_client".to_string(),
                        reason: e.to_string(),
                    })?;
                let resp = client.get(&endpoint_owned).send().await.map_err(|e| {
                    ReleaseError::Systemd {
                        action: "health_probe_request".to_string(),
                        reason: e.to_string(),
                    }
                })?;
                let status = resp.status().as_u16();
                let body = resp.text().await.unwrap_or_default();
                Ok(HealthCheckAttempt {
                    http_status: status,
                    body,
                })
            })
        })
        .join()
        .map_err(|_| ReleaseError::Systemd {
            action: "health_probe_join".to_string(),
            reason: "health probe worker thread panicked".to_string(),
        })?
    }
}

/// Helper for tests that records all lifecycle calls in memory and never invokes `systemctl` or `pm2`.
#[derive(Debug, Default)]
pub struct NoopLifecycleController {
    pub unit_env: Option<String>,
}

impl LifecycleController for NoopLifecycleController {
    fn query_unit_environment(&self, _unit: &str) -> Option<String> {
        self.unit_env.clone()
    }

    fn restart_systemd_units(&self, config: &ReleaseConfig) -> ReleaseResult<()> {
        self.restart_systemd_units_inner(config, false)
    }

    fn restart_systemd_units_for_rollback(&self, config: &ReleaseConfig) -> ReleaseResult<()> {
        self.restart_systemd_units_inner(config, true)
    }

    fn stop_database_services(&self, _db_path: &Path) -> ReleaseResult<()> {
        Ok(())
    }

    fn terminate_legacy_pm2(&self) -> ReleaseResult<()> {
        Ok(())
    }
}

impl NoopLifecycleController {
    fn restart_systemd_units_inner(
        &self,
        config: &ReleaseConfig,
        is_rollback: bool,
    ) -> ReleaseResult<()> {
        let packaged_systemd_dir = packaged_systemd_directory(config)?;
        let has_log_retention = packaged_systemd_dir
            .parent()
            .map(|deploy_dir| deploy_dir.join("log-retention.py").is_file())
            .unwrap_or(false);
        if packaged_systemd_dir.is_dir() {
            let _ = install_packaged_unit_if_missing(
                &packaged_systemd_dir.join("aetherflow-runner.service"),
                &config.systemd_units_dst,
            )?;
            let _ = install_packaged_unit_if_missing(
                &packaged_systemd_dir.join("aetherflow-api.service"),
                &config.systemd_units_dst,
            )?;
            if has_log_retention {
                let _ = install_packaged_unit_if_missing(
                    &packaged_systemd_dir.join("aetherflow-log-retention.service"),
                    &config.systemd_units_dst,
                )?;
                let _ = install_packaged_unit_if_missing(
                    &packaged_systemd_dir.join("aetherflow-log-retention.timer"),
                    &config.systemd_units_dst,
                )?;
            }
            install_systemd_hardening_dropins(&config.systemd_units_dst, has_log_retention)?;
        }
        let _ = refresh_installed_transcode_shim(config)?;
        let _ = if is_rollback {
            reconcile_peer_transcode_state_for_rollback(config)?
        } else {
            reconcile_peer_transcode_state_for_active_release(config)?
        };
        Ok(())
    }
}
