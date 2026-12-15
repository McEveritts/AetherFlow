//! Runtime configuration, environment allowlist, and safety validation for `af-transcode`.

use crate::protocol::{
    StartRequest, MAX_FRAME_BYTES, MAX_START_ARGS, MAX_START_ARG_BYTES, MAX_START_CWD_BYTES,
    MAX_START_ENV_ENTRIES, MAX_START_ENV_VALUE_BYTES,
};
use std::collections::{BTreeMap, HashSet};
use std::env;
use std::ffi::{OsStr, OsString};
use std::fs;
use std::io::{self, Read};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Component, Path, PathBuf};
use std::time::Duration;
use thiserror::Error;

/// Default real `jellyfin-ffmpeg` binary path on Debian 13.
pub const DEFAULT_REAL_FFMPEG_PATH: &str = "/usr/lib/jellyfin-ffmpeg/ffmpeg";

/// Dedicated secret-free transcode environment file read as fallback by `af-transcode`.
///
/// Transcode workers run as `User=jellyfin` and must NEVER read `/etc/aetherflow/aetherflow.env`.
pub const DEFAULT_TRANSCODE_ENV_FILE: &str = "/etc/aetherflow-transcode/transcode.env";

/// Legacy path where pre-issue-#15 installs placed `transcode.env` inside `/etc/aetherflow`
/// (which `jellyfin` cannot traverse). Kept only as a read fallback before migration completes.
pub const LEGACY_TRANSCODE_ENV_FILE: &str = "/etc/aetherflow/transcode.env";

/// Default Jellyfin cache root permitted as a worker child working-directory subtree.
///
/// Kept for compatibility; workers default their `allowed_cwd_roots` from
/// [`af_models::transcode_apps::descriptors()`] via [`default_allowed_cwd_roots`].
pub const DEFAULT_JELLYFIN_CACHE_DIR: &str = "/var/cache/jellyfin";

/// Environment variable overriding the colon-separated allowlist of directory roots permitted for
/// worker child `cwd` (`AF_TRANSCODE_ALLOWED_CWD_ROOTS`). When unset/empty, workers default to
/// `[safe_cwd]` plus every registered app's `cache_root` from `af_models::transcode_apps::descriptors()`.
pub const ENV_WORKER_ALLOWED_CWD_ROOTS: &str = "AF_TRANSCODE_ALLOWED_CWD_ROOTS";

/// Maximum size in bytes accepted when reading `DEFAULT_TRANSCODE_ENV_FILE`.
pub const MAX_TRANSCODE_ENV_FILE_BYTES: usize = 16 * 1024;

/// Default Unix socket where the Jellyfin-side `af-api` dispatcher listens (P9).
pub const DEFAULT_DISPATCHER_SOCKET_PATH: &str = "/run/aetherflow-transcode/transcode.sock";

/// Default Unix socket where `af-transcode worker` listens.
pub const DEFAULT_WORKER_SOCKET_PATH: &str = "/run/aetherflow-transcode-worker/worker.sock";

/// Environment variable overriding the real `ffmpeg` executable path.
pub const ENV_REAL_FFMPEG: &str = "AF_TRANSCODE_REAL_FFMPEG";

/// Environment variable overriding the dispatcher Unix socket path (for fixtures/testing).
pub const ENV_DISPATCHER_SOCKET: &str = "AF_TRANSCODE_DISPATCHER_SOCK";

/// Environment variable overriding the worker Unix socket path (for fixtures/testing).
pub const ENV_WORKER_SOCKET: &str = "AF_TRANSCODE_WORKER_SOCK";

/// Environment variable overriding maximum concurrent worker jobs (`1..=64`).
pub const ENV_WORKER_MAX_JOBS: &str = "AF_TRANSCODE_WORKER_MAX_JOBS";

/// Environment variable capping per-job worker `ffmpeg` threads (`1..=128`; `0`/unset disables cap).
pub const ENV_WORKER_FFMPEG_THREADS: &str = "AF_TRANSCODE_FFMPEG_THREADS";

/// Minimum explicit positive thread count for `ENV_WORKER_FFMPEG_THREADS`.
pub const MIN_FFMPEG_THREADS: usize = 1;

/// Hard upper bound for `ENV_WORKER_FFMPEG_THREADS`.
pub const MAX_FFMPEG_THREADS: usize = 128;

/// Environment variable configuring worker backend adaptation (`off`, `gpu`, `prefer_qsv`, `all`).
pub const ENV_WORKER_ADAPT_BACKEND: &str = "AF_TRANSCODE_ADAPT_BACKEND";

/// Environment variable choosing the x264/x265 preset for jobs a worker adapts from hardware to
/// CPU (`ultrafast` … `placebo`). Unset or invalid keeps AF's default
/// ([`crate::argv::DEFAULT_CPU_PRESET`]); when set it replaces any preset the job carried.
pub const ENV_WORKER_CPU_PRESET: &str = "AF_TRANSCODE_CPU_PRESET";

/// Environment variable capping B-frames for VA-API H.264/HEVC/AV1 encodes, applied by the shim to
/// jobs it runs locally and by workers to the jobs they run (`0..=16`; unset leaves the encoder
/// default).
pub const ENV_VAAPI_MAX_BFRAMES: &str = "AF_TRANSCODE_VAAPI_BFRAMES";

/// Hard upper bound for `ENV_VAAPI_MAX_BFRAMES`.
pub const MAX_VAAPI_BFRAMES: u32 = 16;

/// Environment variable enabling worker-side Vulkan `libplacebo` scale-before-tonemap optimization
/// (defaults to `true`; opt-out via `0`, `false`, `no`, or `off`).
pub const ENV_WORKER_OPTIMIZE_VULKAN_TONEMAP: &str = "AF_TRANSCODE_OPTIMIZE_VULKAN_TONEMAP";

/// Environment variable enabling Vulkan Compute filters (`libplacebo`, `*_vulkan` filters)
/// (defaults to `true`; opt-out via `0`, `false`, `no`, or `off`).
pub const ENV_WORKER_VULKAN_COMPUTE: &str = "AF_TRANSCODE_VULKAN_COMPUTE";

/// Environment variable enabling Vulkan Video hardware decode/encode (`-hwaccel vulkan`, `*_vulkan` codecs)
/// (defaults to `false`; opt-in via `1`, `true`, `yes`, or `on`).
pub const ENV_WORKER_VULKAN_VIDEO: &str = "AF_TRANSCODE_VULKAN_VIDEO";

/// Environment variable configuring cluster transcode dispatch policy (consumed by dispatcher).
pub const ENV_DISPATCH_POLICY: &str = "AF_TRANSCODE_DISPATCH_POLICY";

/// Environment variable capping concurrent local hardware (GPU) transcode jobs on the controller
/// (`1..=64`, consumed by dispatcher).
pub const ENV_LOCAL_MAX_JOBS: &str = "AF_TRANSCODE_LOCAL_MAX_JOBS";

/// Environment variable capping concurrent local software (CPU) transcode jobs on the controller,
/// including network-input (Live TV) jobs (`1..=64`, consumed by dispatcher). Falls back to the
/// `AF_TRANSCODE_LOCAL_MAX_JOBS` value when unset.
pub const ENV_LOCAL_MAX_CPU_JOBS: &str = "AF_TRANSCODE_LOCAL_MAX_CPU_JOBS";

/// Environment variable overriding the worker Unix socket permissions in octal (e.g. `0660`).
pub const ENV_WORKER_SOCKET_MODE: &str = "AF_TRANSCODE_WORKER_SOCKET_MODE";

/// Environment variable overriding the shim handshake timeout in milliseconds.
pub const ENV_HANDSHAKE_TIMEOUT_MS: &str = "AF_TRANSCODE_HANDSHAKE_TIMEOUT_MS";

/// Internal recursion-guard environment variable set when the shim `exec`s the real `ffmpeg`.
pub const ENV_SHIM_RECURSION_GUARD: &str = "AF_TRANSCODE_SHIM_ACTIVE";

/// End-to-end handshake budget enforced by the shim from connect start until `RunLocal` or `Started`.
pub const DEFAULT_HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(2);

/// Recommended remote-start budget for the P9 dispatcher so it always replies within the shim's 2 s window.
pub const RECOMMENDED_DISPATCHER_REMOTE_START_TIMEOUT: Duration = Duration::from_millis(1_500);

/// Maximum time the worker waits for the initial `Frame::Start` after accepting a socket connection.
pub const DEFAULT_WORKER_START_FRAME_TIMEOUT: Duration = Duration::from_secs(5);

/// Maximum time a single frame write to the peer Unix socket may stall before aborting the connection.
pub const DEFAULT_FRAME_WRITE_TIMEOUT: Duration = Duration::from_secs(10);

/// Maximum time capability probe subprocesses (`ffmpeg`, `dpkg-query`) are permitted to run.
pub const DEFAULT_PROBE_TIMEOUT: Duration = Duration::from_secs(5);

/// Default maximum concurrent jobs handled by a single worker instance.
pub const DEFAULT_WORKER_MAX_JOBS: usize = 8;

/// Hard upper bound for `max_concurrent_jobs`.
pub const MAX_WORKER_MAX_JOBS: usize = 64;

/// Default restricted Unix socket mode (`rw-rw----`, no world access).
pub const DEFAULT_WORKER_SOCKET_MODE: u32 = 0o660;

/// Maximum safe Unix domain socket path length (`sun_path` minus NUL terminator on Linux).
pub const MAX_UNIX_SOCKET_PATH_BYTES: usize = 107;

/// Narrow environment variable allowlist permitted to cross from the Jellyfin shim to a remote worker.
///
/// Loader variables (`LD_*`), execution overrides (`PATH`, `BASH_ENV`, `SHELL`, ...), GPU driver
/// overrides (`LIBVA_*`, `VK_*`, `OCL_*`, ...), and `FFREPORT` are deliberately excluded.
pub const ALLOWED_ENV_KEYS: &[&str] = &[
    "TMPDIR",
    "TZ",
    "LANG",
    "LC_ALL",
    "LC_CTYPE",
    "FONTCONFIG_FILE",
    "FONTCONFIG_PATH",
];

/// Baseline environment keys preserved from the worker's own process environment (never from remote `Start`).
pub const WORKER_BASELINE_ENV_KEYS: &[&str] = &[
    "PATH",
    "HOME",
    "USER",
    "LOGNAME",
    "XDG_RUNTIME_DIR",
    "LIBVA_DRIVER_NAME",
    "LIBVA_DRIVERS_PATH",
    "MESA_SHADER_CACHE_DIR",
    "MESA_SHADER_CACHE_MAX_SIZE",
    "MESA_SHADER_CACHE_DISABLE",
    "RUSTICL_ENABLE",
    "RADV_PERFTEST",
    "ANV_VIDEO_DECODE",
    "VK_ICD_FILENAMES",
    "VK_DRIVER_FILES",
    "OCL_ICD_VENDORS",
    "AMD_VULKAN_ICD",
    "ONEVPL_PRIORITY_PATH",
    "MFX_HOME",
];

/// Worker-local hardware/software backend adaptation policy.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, Default, serde::Serialize, serde::Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum BackendAdaptMode {
    #[default]
    Off,
    Gpu,
    PreferQsv,
    All,
}

impl BackendAdaptMode {
    /// Returns the canonical snake_case identifier for this adaptation mode.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Gpu => "gpu",
            Self::PreferQsv => "prefer_qsv",
            Self::All => "all",
        }
    }

    /// Parses a trimmed ASCII case-insensitive mode name (accepting `"cross_gpu"` for [`Self::Gpu`]
    /// and `"gpu_and_cpu"` for [`Self::All`]).
    pub fn parse_str(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "off" => Some(Self::Off),
            "gpu" | "cross_gpu" => Some(Self::Gpu),
            "prefer_qsv" => Some(Self::PreferQsv),
            "all" | "gpu_and_cpu" => Some(Self::All),
            _ => None,
        }
    }
}

impl std::fmt::Display for BackendAdaptMode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Configuration and validation errors.
#[derive(Debug, Error)]
pub enum ConfigError {
    #[error("invalid path '{path}': {reason}")]
    InvalidPath { path: String, reason: String },

    #[error("refusing to invoke real ffmpeg at '{0}': path resolves to the active af-transcode binary (recursion guard)")]
    RecursiveFfmpegPath(PathBuf),

    #[error("shim recursion guard triggered ({ENV_SHIM_RECURSION_GUARD} is already set)")]
    ShimRecursionDetected,

    #[error("invalid worker socket mode {mode:#o}: {reason}")]
    InvalidSocketMode { mode: u32, reason: String },

    #[error("invalid Start request: {0}")]
    InvalidStartRequest(String),

    #[error("I/O error for '{path}': {source}")]
    Io {
        path: String,
        #[source]
        source: std::io::Error,
    },
}

/// Validates a `KEY` identifier in a `transcode.env` file (`[A-Za-z_][A-Za-z0-9_]*`).
fn is_valid_env_file_key(key: &str) -> bool {
    let mut bytes = key.bytes();
    let Some(first) = bytes.next() else {
        return false;
    };
    if !(first.is_ascii_alphabetic() || first == b'_') {
        return false;
    }
    bytes.all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

/// Parses one `VALUE` from a `KEY=VALUE` line, stripping comments and matching quotes.
fn parse_env_file_value(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    let parsed = if trimmed.len() >= 2 && trimmed.starts_with('\'') && trimmed.ends_with('\'') {
        trimmed[1..trimmed.len() - 1].to_string()
    } else if trimmed.len() >= 2 && trimmed.starts_with('"') && trimmed.ends_with('"') {
        let inner = &trimmed[1..trimmed.len() - 1];
        let mut out = String::with_capacity(inner.len());
        let mut chars = inner.chars();
        while let Some(ch) = chars.next() {
            if ch == '\\' {
                match chars.next() {
                    Some('"') => out.push('"'),
                    Some('\\') => out.push('\\'),
                    Some(other) => {
                        out.push('\\');
                        out.push(other);
                    }
                    None => out.push('\\'),
                }
            } else {
                out.push(ch);
            }
        }
        out
    } else {
        // Strip inline comments preceded by ASCII whitespace (so unquoted `#` inside paths is kept).
        let bytes = trimmed.as_bytes();
        let mut end = bytes.len();
        for idx in 1..bytes.len() {
            if bytes[idx] == b'#' && bytes[idx - 1].is_ascii_whitespace() {
                end = idx;
                break;
            }
        }
        if trimmed.starts_with('#') {
            String::new()
        } else {
            trimmed[..end].trim_end().to_string()
        }
    };

    if parsed.bytes().any(|b| b < 0x20 || b == 0x7f) {
        return None;
    }
    Some(parsed)
}

fn parse_transcode_env_contents(contents: &str) -> BTreeMap<String, String> {
    let mut entries = BTreeMap::new();
    for raw_line in contents.lines() {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with(';') {
            continue;
        }
        let body = trimmed
            .strip_prefix("export")
            .filter(|rest| rest.starts_with(char::is_whitespace))
            .map(str::trim_start)
            .unwrap_or(trimmed);
        let Some((raw_key, raw_val)) = body.split_once('=') else {
            continue;
        };
        let key = raw_key.trim();
        if !is_valid_env_file_key(key) {
            continue;
        }
        if let Some(val) = parse_env_file_value(raw_val) {
            entries.insert(key.to_string(), val);
        }
    }
    entries
}

/// Safely reads a dedicated transcode `KEY=VALUE` environment file (e.g. `/etc/aetherflow-transcode/transcode.env`).
///
/// Security invariants:
/// - Explicitly refuses any file named `aetherflow.env` (workers must NEVER read main API secrets).
/// - Opens with `O_NOFOLLOW | O_CLOEXEC | O_NONBLOCK` to prevent symlink races and FIFO blocking.
/// - Verifies on the open descriptor (`fstat`) that the target is a regular file, not world-writable,
///   and bounded to `MAX_TRANSCODE_ENV_FILE_BYTES`.
pub fn read_transcode_env_file(path: &Path) -> Result<BTreeMap<String, String>, ConfigError> {
    validate_absolute_clean_path(path)?;
    if path
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|name| name.eq_ignore_ascii_case("aetherflow.env"))
    {
        return Err(ConfigError::InvalidPath {
            path: path.display().to_string(),
            reason: "refusing to read main aetherflow.env from transcode config".to_string(),
        });
    }

    let file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK)
        .open(path)
        .map_err(|source| ConfigError::Io {
            path: path.display().to_string(),
            source,
        })?;

    let meta = file.metadata().map_err(|source| ConfigError::Io {
        path: path.display().to_string(),
        source,
    })?;
    if !meta.is_file() {
        return Err(ConfigError::InvalidPath {
            path: path.display().to_string(),
            reason: "transcode env path must be a regular file".to_string(),
        });
    }
    if meta.permissions().mode() & 0o002 != 0 {
        return Err(ConfigError::InvalidPath {
            path: path.display().to_string(),
            reason: "transcode env file must not be world-writable".to_string(),
        });
    }
    if meta.len() > MAX_TRANSCODE_ENV_FILE_BYTES as u64 {
        return Err(ConfigError::InvalidPath {
            path: path.display().to_string(),
            reason: format!("transcode env file exceeds {MAX_TRANSCODE_ENV_FILE_BYTES} byte limit"),
        });
    }

    let mut raw = Vec::new();
    file.take((MAX_TRANSCODE_ENV_FILE_BYTES + 1) as u64)
        .read_to_end(&mut raw)
        .map_err(|source| ConfigError::Io {
            path: path.display().to_string(),
            source,
        })?;
    if raw.len() > MAX_TRANSCODE_ENV_FILE_BYTES {
        return Err(ConfigError::InvalidPath {
            path: path.display().to_string(),
            reason: format!("transcode env file exceeds {MAX_TRANSCODE_ENV_FILE_BYTES} byte limit"),
        });
    }

    let contents = String::from_utf8(raw).map_err(|_| ConfigError::InvalidPath {
        path: path.display().to_string(),
        reason: "transcode env file must be valid UTF-8".to_string(),
    })?;
    Ok(parse_transcode_env_contents(&contents))
}

fn read_transcode_env_var_from_path(path: &Path, key: &str) -> Option<String> {
    match read_transcode_env_file(path) {
        Ok(entries) => entries.get(key).cloned(),
        Err(ConfigError::Io { source, .. }) if source.kind() == io::ErrorKind::NotFound => {
            if path == Path::new(DEFAULT_TRANSCODE_ENV_FILE) {
                let legacy = Path::new(LEGACY_TRANSCODE_ENV_FILE);
                match read_transcode_env_file(legacy) {
                    Ok(entries) => entries.get(key).cloned(),
                    Err(ConfigError::Io { source, .. })
                        if source.kind() == io::ErrorKind::NotFound =>
                    {
                        None
                    }
                    // `/etc/aetherflow` is not searchable by `jellyfin`; systemd's
                    // `EnvironmentFile=` already delivered legacy values before migration.
                    Err(ConfigError::Io { source, .. })
                        if source.kind() == io::ErrorKind::PermissionDenied =>
                    {
                        tracing::debug!(
                            path = %legacy.display(),
                            "legacy transcode env file is not readable by this user; relying on the process environment"
                        );
                        None
                    }
                    Err(err) => {
                        tracing::warn!(
                            path = %legacy.display(),
                            error = %err,
                            "ignoring unreadable or unsafe transcode env file"
                        );
                        None
                    }
                }
            } else {
                None
            }
        }
        Err(err) => {
            tracing::warn!(
                path = %path.display(),
                error = %err,
                "ignoring unreadable or unsafe transcode env file"
            );
            None
        }
    }
}

fn resolve_real_ffmpeg_path(env_override: Option<&OsStr>, env_file: &Path) -> PathBuf {
    if let Some(val) = env_override.filter(|v| !v.is_empty()) {
        return PathBuf::from(val);
    }
    if let Some(val) =
        read_transcode_env_var_from_path(env_file, ENV_REAL_FFMPEG).filter(|v| !v.is_empty())
    {
        return PathBuf::from(val);
    }
    PathBuf::from(DEFAULT_REAL_FFMPEG_PATH)
}

/// Resolves the configured real `ffmpeg` path from `AF_TRANSCODE_REAL_FFMPEG`, falling back
/// to the given dedicated transcode env file and finally `DEFAULT_REAL_FFMPEG_PATH`.
pub fn configured_real_ffmpeg_path_with_env_file(env_file: &Path) -> PathBuf {
    let env_val: Option<OsString> = env::var_os(ENV_REAL_FFMPEG);
    resolve_real_ffmpeg_path(env_val.as_deref(), env_file)
}

/// Resolves the configured real `ffmpeg` path from `AF_TRANSCODE_REAL_FFMPEG`, falling back
/// to `/etc/aetherflow-transcode/transcode.env` and finally `DEFAULT_REAL_FFMPEG_PATH`.
pub fn configured_real_ffmpeg_path() -> PathBuf {
    configured_real_ffmpeg_path_with_env_file(Path::new(DEFAULT_TRANSCODE_ENV_FILE))
}

/// Resolves the configured dispatcher Unix socket path from `AF_TRANSCODE_DISPATCHER_SOCK` or the default.
pub fn configured_dispatcher_socket_path() -> PathBuf {
    env::var_os(ENV_DISPATCHER_SOCKET)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(DEFAULT_DISPATCHER_SOCKET_PATH))
}

/// Resolves the configured worker Unix socket path from `AF_TRANSCODE_WORKER_SOCK` or the default.
pub fn configured_worker_socket_path() -> PathBuf {
    env::var_os(ENV_WORKER_SOCKET)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(DEFAULT_WORKER_SOCKET_PATH))
}

/// Resolves the configured shim handshake timeout (default 2 s).
pub fn configured_handshake_timeout() -> Duration {
    env::var(ENV_HANDSHAKE_TIMEOUT_MS)
        .ok()
        .and_then(|raw| raw.trim().parse::<u64>().ok())
        .filter(|&ms| (50..=30_000).contains(&ms))
        .map(Duration::from_millis)
        .unwrap_or(DEFAULT_HANDSHAKE_TIMEOUT)
}

fn resolve_env_or_file(env_override: Option<&str>, env_file: &Path, key: &str) -> Option<String> {
    env_override
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .or_else(|| {
            read_transcode_env_var_from_path(env_file, key)
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
        })
}

fn resolve_worker_max_jobs(env_override: Option<&str>, env_file: &Path) -> usize {
    let raw = resolve_env_or_file(env_override, env_file, ENV_WORKER_MAX_JOBS);
    raw.and_then(|value| value.parse::<usize>().ok())
        .map(|n| n.clamp(1, MAX_WORKER_MAX_JOBS))
        .unwrap_or(DEFAULT_WORKER_MAX_JOBS)
}

/// Resolves the configured worker max concurrent jobs from `AF_TRANSCODE_WORKER_MAX_JOBS`,
/// falling back to the given dedicated transcode env file and finally `DEFAULT_WORKER_MAX_JOBS`
/// (clamped `1..=64`).
pub fn configured_worker_max_jobs_with_env_file(env_file: &Path) -> usize {
    let env_val = env::var(ENV_WORKER_MAX_JOBS).ok();
    resolve_worker_max_jobs(env_val.as_deref(), env_file)
}

/// Resolves the configured worker max concurrent jobs from `AF_TRANSCODE_WORKER_MAX_JOBS`,
/// falling back to `/etc/aetherflow-transcode/transcode.env` and finally `DEFAULT_WORKER_MAX_JOBS`
/// (clamped `1..=64`).
pub fn configured_worker_max_jobs() -> usize {
    configured_worker_max_jobs_with_env_file(Path::new(DEFAULT_TRANSCODE_ENV_FILE))
}

fn resolve_worker_ffmpeg_threads(env_override: Option<&str>, env_file: &Path) -> Option<usize> {
    resolve_env_or_file(env_override, env_file, ENV_WORKER_FFMPEG_THREADS)
        .and_then(|value| value.parse::<usize>().ok())
        .filter(|&n| n >= MIN_FFMPEG_THREADS)
        .map(|n| n.clamp(MIN_FFMPEG_THREADS, MAX_FFMPEG_THREADS))
}

/// Resolves the configured per-job worker `ffmpeg` thread cap from `AF_TRANSCODE_FFMPEG_THREADS`,
/// falling back to the given dedicated transcode env file (clamped `1..=128`; `None` when unset/empty/0/invalid).
pub fn configured_worker_ffmpeg_threads_with_env_file(env_file: &Path) -> Option<usize> {
    let env_val = env::var(ENV_WORKER_FFMPEG_THREADS).ok();
    resolve_worker_ffmpeg_threads(env_val.as_deref(), env_file)
}

/// Resolves the configured per-job worker `ffmpeg` thread cap from `AF_TRANSCODE_FFMPEG_THREADS`,
/// falling back to `/etc/aetherflow-transcode/transcode.env` (clamped `1..=128`; `None` when unset/empty/0/invalid).
pub fn configured_worker_ffmpeg_threads() -> Option<usize> {
    configured_worker_ffmpeg_threads_with_env_file(Path::new(DEFAULT_TRANSCODE_ENV_FILE))
}

fn resolve_worker_adapt_backend(env_override: Option<&str>, env_file: &Path) -> BackendAdaptMode {
    resolve_env_or_file(env_override, env_file, ENV_WORKER_ADAPT_BACKEND)
        .as_deref()
        .and_then(BackendAdaptMode::parse_str)
        .unwrap_or(BackendAdaptMode::Off)
}

/// Resolves the configured worker backend adaptation policy from `AF_TRANSCODE_ADAPT_BACKEND`,
/// falling back to the given dedicated transcode env file and finally [`BackendAdaptMode::Off`].
pub fn configured_worker_adapt_backend_with_env_file(env_file: &Path) -> BackendAdaptMode {
    let env_val = env::var(ENV_WORKER_ADAPT_BACKEND).ok();
    resolve_worker_adapt_backend(env_val.as_deref(), env_file)
}

/// Resolves the configured worker backend adaptation policy from `AF_TRANSCODE_ADAPT_BACKEND`,
/// falling back to `/etc/aetherflow-transcode/transcode.env` and finally [`BackendAdaptMode::Off`].
pub fn configured_worker_adapt_backend() -> BackendAdaptMode {
    configured_worker_adapt_backend_with_env_file(Path::new(DEFAULT_TRANSCODE_ENV_FILE))
}

fn resolve_worker_cpu_preset(env_override: Option<&str>, env_file: &Path) -> Option<String> {
    resolve_env_or_file(env_override, env_file, ENV_WORKER_CPU_PRESET)
        .map(|value| value.to_ascii_lowercase())
        .filter(|value| crate::argv::is_valid_x264_preset(value))
}

/// Resolves the x264/x265 preset for hardware-to-CPU adapted jobs from `AF_TRANSCODE_CPU_PRESET`,
/// falling back to the given dedicated transcode env file (`None` when unset, empty, or not a valid
/// x264 preset name).
pub fn configured_worker_cpu_preset_with_env_file(env_file: &Path) -> Option<String> {
    let env_val = env::var(ENV_WORKER_CPU_PRESET).ok();
    resolve_worker_cpu_preset(env_val.as_deref(), env_file)
}

/// Resolves the x264/x265 preset for hardware-to-CPU adapted jobs from `AF_TRANSCODE_CPU_PRESET`,
/// falling back to `/etc/aetherflow-transcode/transcode.env` (`None` when unset, empty, or not a
/// valid x264 preset name).
pub fn configured_worker_cpu_preset() -> Option<String> {
    configured_worker_cpu_preset_with_env_file(Path::new(DEFAULT_TRANSCODE_ENV_FILE))
}

fn resolve_vaapi_max_bframes(env_override: Option<&str>, env_file: &Path) -> Option<u32> {
    resolve_env_or_file(env_override, env_file, ENV_VAAPI_MAX_BFRAMES)
        .and_then(|value| value.parse::<u32>().ok())
        .map(|n| n.min(MAX_VAAPI_BFRAMES))
}

/// Resolves the VA-API B-frame cap from `AF_TRANSCODE_VAAPI_BFRAMES`, falling back to the given
/// dedicated transcode env file (clamped to `0..=16`; `None` when unset, empty, or not a number).
pub fn configured_vaapi_max_bframes_with_env_file(env_file: &Path) -> Option<u32> {
    let env_val = env::var(ENV_VAAPI_MAX_BFRAMES).ok();
    resolve_vaapi_max_bframes(env_val.as_deref(), env_file)
}

/// Resolves the VA-API B-frame cap from `AF_TRANSCODE_VAAPI_BFRAMES`, falling back to
/// `/etc/aetherflow-transcode/transcode.env` (clamped to `0..=16`; `None` when unset, empty, or
/// not a number).
pub fn configured_vaapi_max_bframes() -> Option<u32> {
    configured_vaapi_max_bframes_with_env_file(Path::new(DEFAULT_TRANSCODE_ENV_FILE))
}

fn parse_bool_default_true(raw: Option<&str>) -> bool {
    !raw.is_some_and(|v| {
        matches!(
            v.trim().to_ascii_lowercase().as_str(),
            "0" | "false" | "no" | "off"
        )
    })
}

fn parse_bool_default_false(raw: Option<&str>) -> bool {
    raw.is_some_and(|v| {
        matches!(
            v.trim().to_ascii_lowercase().as_str(),
            "1" | "true" | "yes" | "on"
        )
    })
}

fn resolve_worker_optimize_vulkan_tonemap(env_override: Option<&str>, env_file: &Path) -> bool {
    let raw = resolve_env_or_file(env_override, env_file, ENV_WORKER_OPTIMIZE_VULKAN_TONEMAP);
    parse_bool_default_true(raw.as_deref())
}

/// Resolves whether Vulkan `libplacebo` scale-before-tonemap optimization is enabled from
/// `AF_TRANSCODE_OPTIMIZE_VULKAN_TONEMAP`, falling back to the given dedicated transcode env file
/// (defaults to `true`; opt-out via `0`, `false`, `no`, or `off`).
pub fn configured_worker_optimize_vulkan_tonemap_with_env_file(env_file: &Path) -> bool {
    let env_val = env::var(ENV_WORKER_OPTIMIZE_VULKAN_TONEMAP).ok();
    resolve_worker_optimize_vulkan_tonemap(env_val.as_deref(), env_file)
}

/// Resolves whether Vulkan `libplacebo` scale-before-tonemap optimization is enabled from
/// `AF_TRANSCODE_OPTIMIZE_VULKAN_TONEMAP`, falling back to `/etc/aetherflow-transcode/transcode.env`
/// (defaults to `true`; opt-out via `0`, `false`, `no`, or `off`).
pub fn configured_worker_optimize_vulkan_tonemap() -> bool {
    configured_worker_optimize_vulkan_tonemap_with_env_file(Path::new(DEFAULT_TRANSCODE_ENV_FILE))
}

fn resolve_worker_vulkan_compute(env_override: Option<&str>, env_file: &Path) -> bool {
    let raw = resolve_env_or_file(env_override, env_file, ENV_WORKER_VULKAN_COMPUTE);
    parse_bool_default_true(raw.as_deref())
}

/// Resolves whether Vulkan Compute (`libplacebo`, `*_vulkan` filters) is enabled from
/// `AF_TRANSCODE_VULKAN_COMPUTE`, falling back to the given dedicated transcode env file
/// (defaults to `true`; opt-out via `0`, `false`, `no`, or `off`).
pub fn configured_worker_vulkan_compute_with_env_file(env_file: &Path) -> bool {
    let env_val = env::var(ENV_WORKER_VULKAN_COMPUTE).ok();
    resolve_worker_vulkan_compute(env_val.as_deref(), env_file)
}

/// Resolves whether Vulkan Compute (`libplacebo`, `*_vulkan` filters) is enabled from
/// `AF_TRANSCODE_VULKAN_COMPUTE`, falling back to `/etc/aetherflow-transcode/transcode.env`
/// (defaults to `true`; opt-out via `0`, `false`, `no`, or `off`).
pub fn configured_worker_vulkan_compute() -> bool {
    configured_worker_vulkan_compute_with_env_file(Path::new(DEFAULT_TRANSCODE_ENV_FILE))
}

fn resolve_worker_vulkan_video(env_override: Option<&str>, env_file: &Path) -> bool {
    let raw = resolve_env_or_file(env_override, env_file, ENV_WORKER_VULKAN_VIDEO);
    parse_bool_default_false(raw.as_deref())
}

/// Resolves whether Vulkan Video hardware decode/encode (`-hwaccel vulkan`, `*_vulkan` codecs) is
/// enabled from `AF_TRANSCODE_VULKAN_VIDEO`, falling back to the given dedicated transcode env file
/// (defaults to `false`; opt-in via `1`, `true`, `yes`, or `on`).
pub fn configured_worker_vulkan_video_with_env_file(env_file: &Path) -> bool {
    let env_val = env::var(ENV_WORKER_VULKAN_VIDEO).ok();
    resolve_worker_vulkan_video(env_val.as_deref(), env_file)
}

/// Resolves whether Vulkan Video hardware decode/encode (`-hwaccel vulkan`, `*_vulkan` codecs) is
/// enabled from `AF_TRANSCODE_VULKAN_VIDEO`, falling back to `/etc/aetherflow-transcode/transcode.env`
/// (defaults to `false`; opt-in via `1`, `true`, `yes`, or `on`).
pub fn configured_worker_vulkan_video() -> bool {
    configured_worker_vulkan_video_with_env_file(Path::new(DEFAULT_TRANSCODE_ENV_FILE))
}

fn resolve_dispatch_policy_raw(env_override: Option<&str>, env_file: &Path) -> Option<String> {
    resolve_env_or_file(env_override, env_file, ENV_DISPATCH_POLICY)
        .map(|v| v.trim().to_ascii_lowercase())
        .filter(|v| !v.is_empty())
}

/// Resolves the raw trimmed lowercase dispatch policy from `AF_TRANSCODE_DISPATCH_POLICY`,
/// falling back to the given dedicated transcode env file.
pub fn configured_dispatch_policy_raw_with_env_file(env_file: &Path) -> Option<String> {
    let env_val = env::var(ENV_DISPATCH_POLICY).ok();
    resolve_dispatch_policy_raw(env_val.as_deref(), env_file)
}

/// Resolves the raw trimmed lowercase dispatch policy from `AF_TRANSCODE_DISPATCH_POLICY`,
/// falling back to `/etc/aetherflow-transcode/transcode.env`.
pub fn configured_dispatch_policy_raw() -> Option<String> {
    configured_dispatch_policy_raw_with_env_file(Path::new(DEFAULT_TRANSCODE_ENV_FILE))
}

fn resolve_local_max_jobs(env_override: Option<&str>, env_file: &Path) -> Option<usize> {
    resolve_env_or_file(env_override, env_file, ENV_LOCAL_MAX_JOBS)
        .and_then(|value| value.parse::<usize>().ok())
        .map(|n| n.clamp(1, MAX_WORKER_MAX_JOBS))
}

/// Resolves the configured local concurrent transcode job cap from `AF_TRANSCODE_LOCAL_MAX_JOBS`,
/// falling back to the given dedicated transcode env file (clamped `1..=64`).
pub fn configured_local_max_jobs_with_env_file(env_file: &Path) -> Option<usize> {
    let env_val = env::var(ENV_LOCAL_MAX_JOBS).ok();
    resolve_local_max_jobs(env_val.as_deref(), env_file)
}

/// Resolves the configured local concurrent transcode job cap from `AF_TRANSCODE_LOCAL_MAX_JOBS`,
/// falling back to `/etc/aetherflow-transcode/transcode.env` (clamped `1..=64`).
pub fn configured_local_max_jobs() -> Option<usize> {
    configured_local_max_jobs_with_env_file(Path::new(DEFAULT_TRANSCODE_ENV_FILE))
}

fn resolve_local_max_cpu_jobs(env_override: Option<&str>, env_file: &Path) -> Option<usize> {
    resolve_env_or_file(env_override, env_file, ENV_LOCAL_MAX_CPU_JOBS)
        .and_then(|value| value.parse::<usize>().ok())
        .map(|n| n.clamp(1, MAX_WORKER_MAX_JOBS))
}

/// Resolves the configured local software (CPU) concurrent transcode job cap from
/// `AF_TRANSCODE_LOCAL_MAX_CPU_JOBS`, falling back to the given dedicated transcode env file
/// (clamped `1..=64`).
pub fn configured_local_max_cpu_jobs_with_env_file(env_file: &Path) -> Option<usize> {
    let env_val = env::var(ENV_LOCAL_MAX_CPU_JOBS).ok();
    resolve_local_max_cpu_jobs(env_val.as_deref(), env_file)
}

/// Resolves the configured local software (CPU) concurrent transcode job cap from
/// `AF_TRANSCODE_LOCAL_MAX_CPU_JOBS`, falling back to `/etc/aetherflow-transcode/transcode.env`
/// (clamped `1..=64`).
pub fn configured_local_max_cpu_jobs() -> Option<usize> {
    configured_local_max_cpu_jobs_with_env_file(Path::new(DEFAULT_TRANSCODE_ENV_FILE))
}

/// Resolves the configured worker socket mode (octal, default `0o660`).
pub fn configured_worker_socket_mode() -> Result<u32, ConfigError> {
    let Some(raw) = env::var(ENV_WORKER_SOCKET_MODE).ok() else {
        return Ok(DEFAULT_WORKER_SOCKET_MODE);
    };
    let trimmed = raw.trim().trim_start_matches("0o").trim_start_matches("0O");
    let mode = u32::from_str_radix(trimmed, 8).map_err(|_| ConfigError::InvalidSocketMode {
        mode: 0,
        reason: format!("expected octal mode, got '{raw}'"),
    })?;
    validate_socket_mode(mode)?;
    Ok(mode)
}

/// Validates that a Unix socket mode forbids world access and retains owner read/write.
pub fn validate_socket_mode(mode: u32) -> Result<(), ConfigError> {
    if mode > 0o777 {
        return Err(ConfigError::InvalidSocketMode {
            mode,
            reason: "mode bits above 0o777 are not permitted".to_string(),
        });
    }
    if mode & 0o007 != 0 {
        return Err(ConfigError::InvalidSocketMode {
            mode,
            reason: "world permissions must be 0".to_string(),
        });
    }
    if mode & 0o600 != 0o600 {
        return Err(ConfigError::InvalidSocketMode {
            mode,
            reason: "owner read/write bits (0o600) are required".to_string(),
        });
    }
    Ok(())
}

/// Validates that `path` is a safe absolute path with no `..` traversal or NUL bytes.
pub fn validate_absolute_clean_path(path: &Path) -> Result<(), ConfigError> {
    let raw = path.to_string_lossy();
    if raw.is_empty() {
        return Err(ConfigError::InvalidPath {
            path: raw.into_owned(),
            reason: "path must not be empty".to_string(),
        });
    }
    if raw.contains('\0') || raw.contains('\n') || raw.contains('\r') {
        return Err(ConfigError::InvalidPath {
            path: raw.into_owned(),
            reason: "path contains forbidden control characters".to_string(),
        });
    }
    if !path.is_absolute() {
        return Err(ConfigError::InvalidPath {
            path: raw.into_owned(),
            reason: "path must be absolute".to_string(),
        });
    }
    if path.components().any(|c| matches!(c, Component::ParentDir)) {
        return Err(ConfigError::InvalidPath {
            path: raw.into_owned(),
            reason: "path must not contain '..' components".to_string(),
        });
    }
    Ok(())
}

/// Validates the configured real `ffmpeg` executable and guards against executing `af-transcode` itself.
pub fn validate_real_ffmpeg_path(path: &Path) -> Result<PathBuf, ConfigError> {
    validate_absolute_clean_path(path)?;

    let target_meta = fs::metadata(path).map_err(|source| ConfigError::Io {
        path: path.display().to_string(),
        source,
    })?;
    if !target_meta.is_file() {
        return Err(ConfigError::InvalidPath {
            path: path.display().to_string(),
            reason: "real ffmpeg path must resolve to a regular file".to_string(),
        });
    }
    if target_meta.permissions().mode() & 0o111 == 0 {
        return Err(ConfigError::InvalidPath {
            path: path.display().to_string(),
            reason: "real ffmpeg path is not executable".to_string(),
        });
    }

    let canonical_target = fs::canonicalize(path).map_err(|source| ConfigError::Io {
        path: path.display().to_string(),
        source,
    })?;

    if let Ok(current_exe) = env::current_exe() {
        if let Ok(current_meta) = fs::metadata(&current_exe) {
            if current_meta.dev() == target_meta.dev() && current_meta.ino() == target_meta.ino() {
                return Err(ConfigError::RecursiveFfmpegPath(path.to_path_buf()));
            }
        }
        if let Ok(canonical_self) = fs::canonicalize(&current_exe) {
            if canonical_self == canonical_target {
                return Err(ConfigError::RecursiveFfmpegPath(path.to_path_buf()));
            }
        }
    }

    Ok(canonical_target)
}

/// Returns `true` if `key` is on the narrow cross-node environment allowlist.
pub fn is_allowed_env_key(key: &str) -> bool {
    ALLOWED_ENV_KEYS.contains(&key)
}

/// Validates one `(key, value)` environment entry against the narrow allowlist and value rules.
pub fn validate_env_entry(key: &str, value: &str) -> Result<(), ConfigError> {
    if !is_allowed_env_key(key) {
        return Err(ConfigError::InvalidStartRequest(format!(
            "environment variable '{key}' is not on the transcode allowlist"
        )));
    }
    if value.is_empty() {
        return Err(ConfigError::InvalidStartRequest(format!(
            "environment variable '{key}' must not be empty"
        )));
    }
    if value.len() > MAX_START_ENV_VALUE_BYTES {
        return Err(ConfigError::InvalidStartRequest(format!(
            "environment variable '{key}' exceeds {MAX_START_ENV_VALUE_BYTES} bytes"
        )));
    }
    if value.bytes().any(|b| b < 0x20 || b == 0x7f) {
        return Err(ConfigError::InvalidStartRequest(format!(
            "environment variable '{key}' contains control characters"
        )));
    }

    match key {
        "TMPDIR" | "FONTCONFIG_FILE" => {
            validate_absolute_clean_path(Path::new(value))
                .map_err(|err| ConfigError::InvalidStartRequest(format!("invalid {key}: {err}")))?;
        }
        "FONTCONFIG_PATH" => {
            for segment in value.split(':') {
                validate_absolute_clean_path(Path::new(segment)).map_err(|err| {
                    ConfigError::InvalidStartRequest(format!(
                        "invalid FONTCONFIG_PATH entry: {err}"
                    ))
                })?;
            }
        }
        "LANG" | "LC_ALL" | "LC_CTYPE" => {
            if value.len() > 128
                || !value
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'@' | b'-'))
            {
                return Err(ConfigError::InvalidStartRequest(format!(
                    "invalid locale syntax for {key}"
                )));
            }
        }
        "TZ" => {
            if value.len() > 128
                || value.contains("..")
                || !value.bytes().all(|b| {
                    b.is_ascii_alphanumeric()
                        || matches!(b, b'/' | b'_' | b'+' | b'-' | b':' | b'.')
                })
            {
                return Err(ConfigError::InvalidStartRequest(
                    "invalid TZ value".to_string(),
                ));
            }
        }
        _ => unreachable!("key verified against ALLOWED_ENV_KEYS"),
    }

    Ok(())
}

/// Validates a complete `env_subset` list received in `Frame::Start`.
pub fn validate_env_subset(entries: &[(String, String)]) -> Result<(), ConfigError> {
    if entries.len() > MAX_START_ENV_ENTRIES {
        return Err(ConfigError::InvalidStartRequest(format!(
            "env_subset has {} entries, exceeding limit {MAX_START_ENV_ENTRIES}",
            entries.len()
        )));
    }
    let mut seen = HashSet::with_capacity(entries.len());
    for (key, value) in entries {
        if !seen.insert(key.as_str()) {
            return Err(ConfigError::InvalidStartRequest(format!(
                "duplicate environment variable '{key}'"
            )));
        }
        validate_env_entry(key, value)?;
    }
    Ok(())
}

/// Collects only validated allowlisted environment variables from the current process.
pub fn collect_allowed_env_subset() -> Vec<(String, String)> {
    let mut out = Vec::new();
    for &key in ALLOWED_ENV_KEYS {
        if let Ok(value) = env::var(key) {
            if validate_env_entry(key, &value).is_ok() {
                out.push((key.to_string(), value));
            }
        }
    }
    out
}

/// Returns the default `allowed_cwd_roots` for a transcode worker: every registered app's
/// canonical `cache_root` from [`af_models::transcode_apps::descriptors`].
///
/// The worker's clamped read-only fallback directory (`empty-cwd`), the worker runtime
/// directory itself, and `/` are deliberately excluded from allowed roots.
pub fn default_allowed_cwd_roots(_fallback_safe_cwd: &Path) -> Vec<PathBuf> {
    let mut roots = Vec::new();
    for desc in af_models::transcode_apps::descriptors() {
        let candidate = PathBuf::from(desc.cache_root);
        if !roots.contains(&candidate) {
            roots.push(candidate);
        }
    }
    roots
}

fn parse_allowed_cwd_roots_raw(raw: &str) -> Option<Vec<PathBuf>> {
    let mut roots = Vec::new();
    for entry in raw.split(':').map(str::trim).filter(|s| !s.is_empty()) {
        let path = PathBuf::from(entry);
        if validate_absolute_clean_path(&path).is_ok() && !roots.contains(&path) {
            roots.push(path);
        }
    }
    (!roots.is_empty()).then_some(roots)
}

fn resolve_worker_allowed_cwd_roots(
    env_override: Option<&str>,
    env_file: &Path,
) -> Option<Vec<PathBuf>> {
    if let Some(raw) = env_override.map(str::trim).filter(|s| !s.is_empty()) {
        return parse_allowed_cwd_roots_raw(raw);
    }
    read_transcode_env_var_from_path(env_file, ENV_WORKER_ALLOWED_CWD_ROOTS)
        .as_deref()
        .and_then(parse_allowed_cwd_roots_raw)
}

/// Resolves an optional explicit `allowed_cwd_roots` override from `AF_TRANSCODE_ALLOWED_CWD_ROOTS`,
/// falling back to `env_file`. Returns `None` when unset so workers use [`default_allowed_cwd_roots`].
pub fn configured_worker_allowed_cwd_roots_with_env_file(env_file: &Path) -> Option<Vec<PathBuf>> {
    let env_val = env::var(ENV_WORKER_ALLOWED_CWD_ROOTS).ok();
    resolve_worker_allowed_cwd_roots(env_val.as_deref(), env_file)
}

/// Resolves an optional explicit `allowed_cwd_roots` override from `AF_TRANSCODE_ALLOWED_CWD_ROOTS`,
/// falling back to `DEFAULT_TRANSCODE_ENV_FILE`.
pub fn configured_worker_allowed_cwd_roots() -> Option<Vec<PathBuf>> {
    configured_worker_allowed_cwd_roots_with_env_file(Path::new(DEFAULT_TRANSCODE_ENV_FILE))
}

/// Validates `cwd` syntax from a `StartRequest` (non-empty, bounded length, absolute clean path).
///
/// Existence and root containment are intentionally NOT hard-failed here: apps such as Silo
/// inherit a controller-local working directory (e.g. `/var/lib/silo`) that may be absent on a
/// worker host. [`resolve_worker_child_cwd`] safely clamps non-existent or out-of-root working
/// directories to `fallback_safe_cwd` while preserving in-root session directories such as
/// `/var/cache/silo/transcode/<session>`.
pub fn validate_cwd(cwd: &str) -> Result<PathBuf, ConfigError> {
    if cwd.is_empty() {
        return Err(ConfigError::InvalidStartRequest(
            "cwd must not be empty".to_string(),
        ));
    }
    if cwd.len() > MAX_START_CWD_BYTES {
        return Err(ConfigError::InvalidStartRequest(format!(
            "cwd exceeds {MAX_START_CWD_BYTES} bytes"
        )));
    }
    let path = Path::new(cwd);
    validate_absolute_clean_path(path)
        .map_err(|err| ConfigError::InvalidStartRequest(format!("invalid cwd: {err}")))?;
    Ok(path.to_path_buf())
}

/// Validates that `path` is an absolute, clean, non-symlink existing directory and returns its
/// canonical path.
pub fn validate_safe_dir(path: &Path) -> Result<PathBuf, ConfigError> {
    validate_absolute_clean_path(path)?;
    let _dir = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(path)
        .map_err(|source| ConfigError::Io {
            path: path.display().to_string(),
            source,
        })?;
    fs::canonicalize(path).map_err(|source| ConfigError::Io {
        path: path.display().to_string(),
        source,
    })
}

/// Resolves and clamps the worker child `ffmpeg` working directory to a safe restricted root.
///
/// - Validates `fallback_safe_cwd` as a clean non-symlink existing directory (typically the
///   worker's mode-`0555` `<runtime_dir>/empty-cwd`).
/// - Canonicalizes `requested_cwd` (resolving any intermediate symlinks so symlink escapes
///   such as `<allowed>/escape -> /etc` are detected).
/// - Keeps `canonical_requested` only when it is inside one of the canonicalized `allowed_roots`
///   (ignoring `/` and `fallback_safe_cwd` itself); otherwise clamps to `fallback_safe_cwd`.
pub fn resolve_worker_child_cwd(
    requested_cwd: &Path,
    fallback_safe_cwd: &Path,
    allowed_roots: &[PathBuf],
) -> Result<PathBuf, ConfigError> {
    let canonical_fallback = validate_safe_dir(fallback_safe_cwd)?;

    let canonical_requested = match fs::canonicalize(requested_cwd) {
        Ok(dir) if dir.is_dir() => dir,
        _ => return Ok(canonical_fallback),
    };

    if canonical_requested.starts_with(&canonical_fallback) {
        return Ok(canonical_fallback);
    }

    for root in allowed_roots {
        if validate_absolute_clean_path(root).is_err() || root == Path::new("/") {
            continue;
        }
        if let Ok(canonical_root) = fs::canonicalize(root) {
            if canonical_root.is_dir()
                && canonical_root != Path::new("/")
                && canonical_root != canonical_fallback
                && canonical_requested.starts_with(&canonical_root)
            {
                return Ok(canonical_requested);
            }
        }
    }

    Ok(canonical_fallback)
}

/// Validates an incoming `StartRequest` (`args`, `cwd`, and narrow `env_subset` allowlist).
pub fn validate_start_request(req: &StartRequest) -> Result<PathBuf, ConfigError> {
    if req.args.is_empty() {
        return Err(ConfigError::InvalidStartRequest(
            "args must not be empty".to_string(),
        ));
    }
    if req.args.len() > MAX_START_ARGS {
        return Err(ConfigError::InvalidStartRequest(format!(
            "args count {} exceeds limit {MAX_START_ARGS}",
            req.args.len()
        )));
    }

    let mut total_arg_bytes: usize = 0;
    for (idx, arg) in req.args.iter().enumerate() {
        if arg.len() > MAX_START_ARG_BYTES {
            return Err(ConfigError::InvalidStartRequest(format!(
                "arg[{idx}] length {} exceeds limit {MAX_START_ARG_BYTES}",
                arg.len()
            )));
        }
        if arg.contains('\0') {
            return Err(ConfigError::InvalidStartRequest(format!(
                "arg[{idx}] contains NUL byte"
            )));
        }
        total_arg_bytes = total_arg_bytes.saturating_add(arg.len());
        if total_arg_bytes > MAX_FRAME_BYTES {
            return Err(ConfigError::InvalidStartRequest(format!(
                "total argument bytes exceed {MAX_FRAME_BYTES}"
            )));
        }
    }

    let validated_cwd = validate_cwd(&req.cwd)?;
    validate_env_subset(&req.env_subset)?;
    Ok(validated_cwd)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn env_allowlist_rejects_loader_and_arbitrary_vars() {
        for forbidden in [
            "LD_PRELOAD",
            "LD_LIBRARY_PATH",
            "LD_AUDIT",
            "PATH",
            "BASH_ENV",
            "LIBVA_DRIVERS_PATH",
            "LIBVA_DRIVER_NAME",
            "VK_ICD_FILENAMES",
            "FFREPORT",
            "AF_TRANSCODE_REAL_FFMPEG",
            "JELLYFIN_FFMPEG",
            "RANDOM_VAR",
        ] {
            assert!(
                validate_env_entry(forbidden, "/tmp/safe").is_err(),
                "{forbidden} must be rejected"
            );
        }

        assert!(validate_env_entry("TMPDIR", "/var/cache/jellyfin/af-tmp").is_ok());
        assert!(validate_env_entry("TMPDIR", "relative/tmp").is_err());
        assert!(validate_env_entry("TMPDIR", "/var/cache/../etc").is_err());
        assert!(validate_env_entry("TMPDIR", "/var/cache\0/tmp").is_err());
        assert!(validate_env_entry("TZ", "UTC").is_ok());
        assert!(validate_env_entry("TZ", "America/New_York").is_ok());
        assert!(validate_env_entry("TZ", "../etc/passwd").is_err());
        assert!(validate_env_entry("LANG", "C.UTF-8").is_ok());
        assert!(validate_env_entry("LANG", "en_US.UTF-8;id").is_err());
        assert!(
            validate_env_entry("FONTCONFIG_PATH", "/etc/fonts:/var/cache/jellyfin/fonts").is_ok()
        );
        assert!(validate_env_entry("FONTCONFIG_PATH", "/etc/fonts:relative").is_err());
    }

    #[test]
    fn duplicate_env_keys_are_rejected() {
        let dup = vec![
            ("TZ".to_string(), "UTC".to_string()),
            ("TZ".to_string(), "Europe/Berlin".to_string()),
        ];
        assert!(validate_env_subset(&dup).is_err());
    }

    #[test]
    fn socket_mode_forbids_world_bits() {
        assert!(validate_socket_mode(0o600).is_ok());
        assert!(validate_socket_mode(0o660).is_ok());
        assert!(validate_socket_mode(0o666).is_err());
        assert!(validate_socket_mode(0o664).is_err());
        assert!(validate_socket_mode(0o641).is_err());
        assert!(validate_socket_mode(0o400).is_err());
        assert!(validate_socket_mode(0o1660).is_err());
    }

    #[test]
    fn validate_real_ffmpeg_blocks_self_recursion() {
        let exe = env::current_exe().expect("current_exe");
        let err = validate_real_ffmpeg_path(&exe).expect_err("must reject self");
        assert!(matches!(err, ConfigError::RecursiveFfmpegPath(_)));
    }

    fn unique_temp_dir(tag: &str) -> PathBuf {
        use std::sync::atomic::{AtomicU64, Ordering};
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let id = SEQ.fetch_add(1, Ordering::Relaxed);
        let path = PathBuf::from(format!("/tmp/af-cfg-{tag}-{}-{id}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("create temp dir");
        path
    }

    #[test]
    fn transcode_env_file_parses_quotes_comments_and_precedence() {
        let dir = unique_temp_dir("envparse");
        let env_path = dir.join("transcode.env");
        fs::write(
            &env_path,
            r#"
# Full-line comment
; Systemd semicolon comment
AF_TRANSCODE_REAL_FFMPEG="/opt/custom/bin/ffmpeg"
export AF_TRANSCODE_WORKER_MAX_JOBS=12 # inline comment
SINGLE_QUOTED='hello # not a comment'
UNQUOTED_HASH=/opt/dir#1/ffmpeg
"#,
        )
        .expect("write env file");
        fs::set_permissions(&env_path, fs::Permissions::from_mode(0o640)).unwrap();

        let parsed = read_transcode_env_file(&env_path).expect("parse transcode.env");
        assert_eq!(
            parsed.get(ENV_REAL_FFMPEG).map(String::as_str),
            Some("/opt/custom/bin/ffmpeg")
        );
        assert_eq!(
            parsed.get(ENV_WORKER_MAX_JOBS).map(String::as_str),
            Some("12")
        );
        assert_eq!(
            parsed.get("SINGLE_QUOTED").map(String::as_str),
            Some("hello # not a comment")
        );
        assert_eq!(
            parsed.get("UNQUOTED_HASH").map(String::as_str),
            Some("/opt/dir#1/ffmpeg")
        );

        // Fallback reads transcode.env when process env is unset; process env wins when set.
        assert_eq!(
            resolve_real_ffmpeg_path(None, &env_path),
            PathBuf::from("/opt/custom/bin/ffmpeg")
        );
        assert_eq!(
            resolve_real_ffmpeg_path(Some(OsStr::new("/usr/bin/override-ffmpeg")), &env_path),
            PathBuf::from("/usr/bin/override-ffmpeg")
        );
        assert_eq!(resolve_worker_max_jobs(None, &env_path), 12);
        assert_eq!(resolve_worker_max_jobs(Some("24"), &env_path), 24);
        assert_eq!(
            resolve_worker_max_jobs(Some("999"), &env_path),
            MAX_WORKER_MAX_JOBS
        );
        assert_eq!(resolve_worker_max_jobs(Some("0"), &env_path), 1);

        // Missing env file falls back cleanly to built-in defaults.
        let missing = dir.join("absent.env");
        assert_eq!(
            resolve_real_ffmpeg_path(None, &missing),
            PathBuf::from(DEFAULT_REAL_FFMPEG_PATH)
        );
        assert_eq!(
            resolve_worker_max_jobs(None, &missing),
            DEFAULT_WORKER_MAX_JOBS
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn transcode_env_file_rejects_symlinks_aetherflow_env_world_writable_and_oversized() {
        use std::os::unix::fs::symlink;

        let dir = unique_temp_dir("envsec");

        // 1. Refuse main aetherflow.env by filename guard.
        let main_env = dir.join("aetherflow.env");
        fs::write(&main_env, "AF_TRANSCODE_WORKER_MAX_JOBS=32\n").unwrap();
        assert!(read_transcode_env_file(&main_env).is_err());

        // 2. Refuse symlink (O_NOFOLLOW).
        let real_file = dir.join("real.env");
        fs::write(&real_file, "AF_TRANSCODE_WORKER_MAX_JOBS=16\n").unwrap();
        let sym_file = dir.join("transcode.env");
        symlink(&real_file, &sym_file).unwrap();
        assert!(read_transcode_env_file(&sym_file).is_err());
        // Fallback helper safely ignores unsafe symlink and uses default.
        assert_eq!(
            resolve_worker_max_jobs(None, &sym_file),
            DEFAULT_WORKER_MAX_JOBS
        );

        // 3. Refuse directory (non-regular file).
        assert!(read_transcode_env_file(&dir).is_err());

        // 4. Refuse world-writable file.
        let ww_file = dir.join("ww.env");
        fs::write(&ww_file, "AF_TRANSCODE_WORKER_MAX_JOBS=16\n").unwrap();
        fs::set_permissions(&ww_file, fs::Permissions::from_mode(0o666)).unwrap();
        assert!(read_transcode_env_file(&ww_file).is_err());

        // 5. Refuse oversized file (> MAX_TRANSCODE_ENV_FILE_BYTES).
        let big_file = dir.join("big.env");
        fs::write(&big_file, "A".repeat(MAX_TRANSCODE_ENV_FILE_BYTES + 1)).unwrap();
        assert!(read_transcode_env_file(&big_file).is_err());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn resolve_worker_child_cwd_clamps_out_of_root_and_symlink_escapes() {
        use std::os::unix::fs::symlink;

        let dir = unique_temp_dir("safecwd");
        let empty_fallback = dir.join("empty-cwd");
        let app_root = dir.join("app-root");
        let allowed_sub = app_root.join("sub");
        let extra_root = dir.join("extra");
        let outside = dir.join("outside");
        fs::create_dir_all(&empty_fallback).unwrap();
        fs::create_dir_all(&allowed_sub).unwrap();
        fs::create_dir_all(&extra_root).unwrap();
        fs::create_dir_all(&outside).unwrap();

        let escape_link = app_root.join("escape");
        symlink(&outside, &escape_link).unwrap();

        let canonical_fallback = fs::canonicalize(&empty_fallback).unwrap();
        let canonical_sub = fs::canonicalize(&allowed_sub).unwrap();
        let canonical_extra = fs::canonicalize(&extra_root).unwrap();

        // Inside explicit allowed_roots -> preserved.
        assert_eq!(
            resolve_worker_child_cwd(
                &allowed_sub,
                &empty_fallback,
                std::slice::from_ref(&app_root)
            )
            .unwrap(),
            canonical_sub
        );
        assert_eq!(
            resolve_worker_child_cwd(
                &extra_root,
                &empty_fallback,
                std::slice::from_ref(&extra_root)
            )
            .unwrap(),
            canonical_extra
        );

        // Outside allowed_roots (e.g. sibling dir, `/`, or even with `/` passed in allowed_roots)
        // -> clamped to empty_fallback.
        assert_eq!(
            resolve_worker_child_cwd(&outside, &empty_fallback, &[]).unwrap(),
            canonical_fallback
        );
        assert_eq!(
            resolve_worker_child_cwd(Path::new("/"), &empty_fallback, &[PathBuf::from("/")])
                .unwrap(),
            canonical_fallback
        );
        assert_eq!(
            resolve_worker_child_cwd(&outside, &empty_fallback, &[PathBuf::from("/")]).unwrap(),
            canonical_fallback
        );

        // Symlink inside allowed root pointing outside -> canonicalized and clamped to fallback!
        assert_eq!(
            resolve_worker_child_cwd(
                &escape_link,
                &empty_fallback,
                std::slice::from_ref(&app_root)
            )
            .unwrap(),
            canonical_fallback
        );

        // Symlinked fallback safe_cwd itself is rejected.
        assert!(resolve_worker_child_cwd(
            &allowed_sub,
            &escape_link,
            std::slice::from_ref(&app_root)
        )
        .is_err());

        // Absent controller-local cwd (e.g. /var/lib/silo on a worker without Silo) validates
        // cleanly and clamps to fallback_safe_cwd instead of hard-failing the job.
        let absent_silo_cwd = dir.join("nonexistent-var-lib-silo");
        assert!(validate_cwd(absent_silo_cwd.to_str().unwrap()).is_ok());
        assert_eq!(
            resolve_worker_child_cwd(&absent_silo_cwd, &empty_fallback, &[]).unwrap(),
            canonical_fallback
        );
        // Invalid cwd syntax is still rejected.
        assert!(validate_cwd("").is_err());
        assert!(validate_cwd("relative/path").is_err());
        assert!(validate_cwd("/var/lib/../etc").is_err());
        assert!(validate_cwd("/var/lib/silo\0bad").is_err());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn default_and_configured_allowed_cwd_roots_cover_all_registered_apps() {
        let fallback = Path::new("/run/aetherflow-transcode-worker/empty-cwd");
        let defaults = default_allowed_cwd_roots(fallback);
        assert!(!defaults.contains(&PathBuf::from(fallback)));
        assert!(!defaults.contains(&PathBuf::from("/run/aetherflow-transcode-worker")));
        assert!(!defaults.contains(&PathBuf::from("/")));
        assert!(defaults.contains(&PathBuf::from("/var/cache/jellyfin")));
        assert!(defaults.contains(&PathBuf::from("/var/cache/silo")));
        for desc in af_models::transcode_apps::descriptors() {
            assert!(
                defaults.contains(&PathBuf::from(desc.cache_root)),
                "default_allowed_cwd_roots missing {}",
                desc.cache_root
            );
        }

        let dir = unique_temp_dir("cwdroots");
        let env_path = dir.join("transcode.env");
        fs::write(
            &env_path,
            "AF_TRANSCODE_ALLOWED_CWD_ROOTS=/var/cache/silo:/srv/custom-cache:relative/ignored:/bad/../escape\n",
        )
        .unwrap();
        fs::set_permissions(&env_path, fs::Permissions::from_mode(0o640)).unwrap();

        let from_file = resolve_worker_allowed_cwd_roots(None, &env_path).unwrap();
        assert_eq!(
            from_file,
            vec![
                PathBuf::from("/var/cache/silo"),
                PathBuf::from("/srv/custom-cache"),
            ]
        );
        let from_env =
            resolve_worker_allowed_cwd_roots(Some("/mnt/fast:/var/cache/jellyfin"), &env_path)
                .unwrap();
        assert_eq!(
            from_env,
            vec![
                PathBuf::from("/mnt/fast"),
                PathBuf::from("/var/cache/jellyfin"),
            ]
        );
        assert_eq!(
            resolve_worker_allowed_cwd_roots(None, &dir.join("absent.env")),
            None
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn worker_baseline_gpu_env_keys_are_rejected_in_caller_allowlist() {
        assert_eq!(
            ALLOWED_ENV_KEYS,
            &[
                "TMPDIR",
                "TZ",
                "LANG",
                "LC_ALL",
                "LC_CTYPE",
                "FONTCONFIG_FILE",
                "FONTCONFIG_PATH",
            ]
        );

        let gpu_and_cache_keys = [
            "MESA_SHADER_CACHE_DIR",
            "MESA_SHADER_CACHE_MAX_SIZE",
            "MESA_SHADER_CACHE_DISABLE",
            "RUSTICL_ENABLE",
            "RADV_PERFTEST",
            "ANV_VIDEO_DECODE",
            "VK_ICD_FILENAMES",
            "VK_DRIVER_FILES",
            "OCL_ICD_VENDORS",
            "AMD_VULKAN_ICD",
            "ONEVPL_PRIORITY_PATH",
            "MFX_HOME",
        ];

        for key in gpu_and_cache_keys {
            assert!(
                WORKER_BASELINE_ENV_KEYS.contains(&key),
                "{key} must be present in WORKER_BASELINE_ENV_KEYS"
            );
            assert!(
                !is_allowed_env_key(key),
                "{key} must NOT be in caller ALLOWED_ENV_KEYS"
            );
            assert!(
                validate_env_entry(key, "/tmp/safe").is_err(),
                "{key} must be rejected by validate_env_entry"
            );
        }
    }

    #[test]
    fn cpu_preset_and_vaapi_bframes_knobs_parse_validate_and_fallback() {
        let dir = unique_temp_dir("encoderknobs");
        let env_path = dir.join("transcode.env");
        fs::write(
            &env_path,
            "AF_TRANSCODE_CPU_PRESET=\"  SuperFast  \"\nAF_TRANSCODE_VAAPI_BFRAMES=0\n",
        )
        .expect("write env file");
        fs::set_permissions(&env_path, fs::Permissions::from_mode(0o640)).unwrap();

        // The env file is read when the process env is unset; values are trimmed and lowercased.
        assert_eq!(
            resolve_worker_cpu_preset(None, &env_path).as_deref(),
            Some("superfast")
        );
        assert_eq!(resolve_vaapi_max_bframes(None, &env_path), Some(0));

        // The process env wins; invalid presets and non-numeric caps resolve to `None` (AF's
        // defaults) instead of falling back to the file.
        assert_eq!(
            resolve_worker_cpu_preset(Some("faster"), &env_path).as_deref(),
            Some("faster")
        );
        assert_eq!(resolve_worker_cpu_preset(Some("p4"), &env_path), None);
        assert_eq!(resolve_worker_cpu_preset(Some("turbo"), &env_path), None);
        assert_eq!(resolve_vaapi_max_bframes(Some("2"), &env_path), Some(2));
        assert_eq!(
            resolve_vaapi_max_bframes(Some("99"), &env_path),
            Some(MAX_VAAPI_BFRAMES)
        );
        assert_eq!(resolve_vaapi_max_bframes(Some("-1"), &env_path), None);
        assert_eq!(resolve_vaapi_max_bframes(Some("off"), &env_path), None);

        // Blank process env falls back to the file; a missing file leaves both knobs unset.
        assert_eq!(
            resolve_worker_cpu_preset(Some("  "), &env_path).as_deref(),
            Some("superfast")
        );
        let missing = dir.join("absent.env");
        assert_eq!(resolve_worker_cpu_preset(None, &missing), None);
        assert_eq!(resolve_vaapi_max_bframes(None, &missing), None);

        // Node-local tuning only: remote callers can never set either knob.
        for key in [ENV_WORKER_CPU_PRESET, ENV_VAAPI_MAX_BFRAMES] {
            assert!(
                !is_allowed_env_key(key),
                "{key} must not be caller-settable"
            );
            assert!(validate_env_entry(key, "0").is_err());
        }

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn new_transcode_config_knobs_parse_clamp_and_fallback() {
        let dir = unique_temp_dir("newknobs");
        let env_path = dir.join("transcode.env");
        fs::write(
            &env_path,
            r#"
AF_TRANSCODE_FFMPEG_THREADS=6
AF_TRANSCODE_ADAPT_BACKEND=cross_gpu
AF_TRANSCODE_OPTIMIZE_VULKAN_TONEMAP=yes
AF_TRANSCODE_DISPATCH_POLICY="  Prefer_Remote  "
AF_TRANSCODE_LOCAL_MAX_JOBS=3
AF_TRANSCODE_LOCAL_MAX_CPU_JOBS=5
"#,
        )
        .expect("write env file");
        fs::set_permissions(&env_path, fs::Permissions::from_mode(0o640)).unwrap();

        // File fallbacks
        assert_eq!(resolve_worker_ffmpeg_threads(None, &env_path), Some(6));
        assert_eq!(
            resolve_worker_adapt_backend(None, &env_path),
            BackendAdaptMode::Gpu
        );
        assert!(resolve_worker_optimize_vulkan_tonemap(None, &env_path));
        assert_eq!(
            resolve_dispatch_policy_raw(None, &env_path).as_deref(),
            Some("prefer_remote")
        );
        assert_eq!(resolve_local_max_jobs(None, &env_path), Some(3));
        assert_eq!(resolve_local_max_cpu_jobs(None, &env_path), Some(5));

        // Process env overrides & clamping
        assert_eq!(resolve_worker_ffmpeg_threads(Some("0"), &env_path), None);
        assert_eq!(resolve_worker_ffmpeg_threads(Some("abc"), &env_path), None);
        assert_eq!(
            resolve_worker_ffmpeg_threads(Some("512"), &env_path),
            Some(MAX_FFMPEG_THREADS)
        );
        assert_eq!(resolve_worker_ffmpeg_threads(Some("1"), &env_path), Some(1));

        assert_eq!(
            resolve_worker_adapt_backend(Some("prefer_qsv"), &env_path),
            BackendAdaptMode::PreferQsv
        );
        assert_eq!(
            resolve_worker_adapt_backend(Some("gpu_and_cpu"), &env_path),
            BackendAdaptMode::All
        );
        assert_eq!(
            resolve_worker_adapt_backend(Some("bogus"), &env_path),
            BackendAdaptMode::Off
        );

        assert!(resolve_worker_optimize_vulkan_tonemap(Some("1"), &env_path));
        assert!(resolve_worker_optimize_vulkan_tonemap(
            Some("TRUE"),
            &env_path
        ));
        assert!(resolve_worker_optimize_vulkan_tonemap(
            Some("on"),
            &env_path
        ));
        assert!(!resolve_worker_optimize_vulkan_tonemap(
            Some("false"),
            &env_path
        ));
        assert!(!resolve_worker_optimize_vulkan_tonemap(
            Some("0"),
            &env_path
        ));

        assert_eq!(
            resolve_dispatch_policy_raw(Some("LOCAL_ONLY"), &env_path).as_deref(),
            Some("local_only")
        );

        assert_eq!(resolve_local_max_jobs(Some("0"), &env_path), Some(1));
        assert_eq!(
            resolve_local_max_jobs(Some("200"), &env_path),
            Some(MAX_WORKER_MAX_JOBS)
        );
        assert_eq!(resolve_local_max_jobs(Some("nope"), &env_path), None);
        assert_eq!(resolve_local_max_cpu_jobs(Some("0"), &env_path), Some(1));
        assert_eq!(
            resolve_local_max_cpu_jobs(Some("200"), &env_path),
            Some(MAX_WORKER_MAX_JOBS)
        );
        assert_eq!(resolve_local_max_cpu_jobs(Some("nope"), &env_path), None);

        // Missing file -> safe defaults
        let missing = dir.join("missing.env");
        assert_eq!(resolve_worker_ffmpeg_threads(None, &missing), None);
        assert_eq!(
            resolve_worker_adapt_backend(None, &missing),
            BackendAdaptMode::Off
        );
        assert!(resolve_worker_optimize_vulkan_tonemap(None, &missing));
        assert!(resolve_worker_vulkan_compute(None, &missing));
        assert!(!resolve_worker_vulkan_video(None, &missing));
        assert_eq!(resolve_dispatch_policy_raw(None, &missing), None);
        assert_eq!(resolve_local_max_jobs(None, &missing), None);
        assert_eq!(resolve_local_max_cpu_jobs(None, &missing), None);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn default_and_legacy_transcode_env_paths_and_permission_warning() {
        use std::sync::{Arc, Mutex};
        use tracing_subscriber::fmt::MakeWriter;

        assert_eq!(
            DEFAULT_TRANSCODE_ENV_FILE,
            "/etc/aetherflow-transcode/transcode.env"
        );
        assert_eq!(LEGACY_TRANSCODE_ENV_FILE, "/etc/aetherflow/transcode.env");

        #[derive(Clone, Default)]
        struct BufWriter(Arc<Mutex<Vec<u8>>>);
        struct Guard(Arc<Mutex<Vec<u8>>>);
        impl std::io::Write for Guard {
            fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
                self.0.lock().unwrap().extend_from_slice(buf);
                Ok(buf.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        impl<'a> MakeWriter<'a> for BufWriter {
            type Writer = Guard;
            fn make_writer(&'a self) -> Self::Writer {
                Guard(self.0.clone())
            }
        }

        if unsafe { libc::geteuid() } != 0 {
            let dir = unique_temp_dir("envpermwarn");
            let unreadable = dir.join("transcode.env");
            fs::write(&unreadable, "AF_TRANSCODE_WORKER_MAX_JOBS=12\n").unwrap();
            fs::set_permissions(&unreadable, fs::Permissions::from_mode(0o000)).unwrap();

            let writer = BufWriter::default();
            let subscriber = tracing_subscriber::fmt()
                .with_max_level(tracing::Level::WARN)
                .with_writer(writer.clone())
                .with_ansi(false)
                .finish();
            tracing::subscriber::with_default(subscriber, || {
                tracing::callsite::rebuild_interest_cache();
                assert_eq!(
                    read_transcode_env_var_from_path(&unreadable, ENV_WORKER_MAX_JOBS),
                    None
                );
            });
            let logs = String::from_utf8_lossy(&writer.0.lock().unwrap()).into_owned();
            assert!(
                logs.contains("WARN")
                    && logs.contains("ignoring unreadable or unsafe transcode env file"),
                "expected WARN log on unreadable explicit/new transcode env file, got: {logs}"
            );

            fs::set_permissions(&unreadable, fs::Permissions::from_mode(0o640)).unwrap();
            let _ = fs::remove_dir_all(&dir);
        }
    }
}
