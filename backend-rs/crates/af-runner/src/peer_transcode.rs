//! Privileged multi-app transcode shim, per-app drop-in (Jellyfin + Silo driven by
//! `af_models::transcode_apps`), worker service, per-entry NFS transcode directory export/mount,
//! traversal marker lifecycle, and media bind-mount management for Peer Clustering (Phase P9+).
//!
//! Security and isolation invariants:
//! - Dormant at daemon startup: performs zero host probing, file creation, or unit mutations until
//!   an explicit `/v1/peer-transcode` request arrives.
//! - Uses FD-anchored directory traversal (`ReceiptDirectory` with `O_NOFOLLOW`) and atomic
//!   `renameat` writes, refusing symlinks, `..` traversal, hard links (`nlink != 1`), and
//!   overwrites/deletions of unmanaged host files.
//! - Never adds `jellyfin` or `silo` to the privileged `aetherflow` group or to each other's
//!   primary groups; least-privilege access to `/run/aetherflow-transcode`,
//!   `/run/aetherflow-transcode-worker`, and `/etc/aetherflow-transcode/transcode.env` is granted
//!   via the dedicated `af-transcode` group (`SupplementaryGroups=af-transcode` on `aetherflow-api`,
//!   enabled app units, and `Group=af-transcode` on `af-transcode-worker`).
//! - Never touches app or API sandbox drop-ins (`10-aetherflow-sandbox.conf` /
//!   `aetherflow-sandbox.conf`) or P7 media exports (`aetherflow-peer-<link>.exports`).

use crate::confined_fs::lookup_group_gid;
use crate::job_receipts::{c_name, entry_at, verify_entry, ReceiptDirectory};
use crate::package_executor::{
    CancellationToken, CommandOutput, CommandRunner, TokioCommandRunner,
};
use crate::peer_network::{
    redact_secrets, DEFAULT_PEER_STATE_DIR, DEFAULT_PEER_TUNNEL_CIDR, PEER_ERROR_CODE_HEADER,
    PEER_WG_SERVICE_UNIT,
};
use crate::peer_storage::{
    systemd_escape_path, validate_peer_mount_segment, validate_peer_storage_link_id,
    DEFAULT_PEER_EXPORTS_DIR, DEFAULT_PEER_MOUNTS_ROOT, DEFAULT_PEER_SYSTEMD_DIR,
    PEER_MANAGED_HEADER,
};
use af_models::peer_managed::{
    is_peer_transcode_managed_bytes, is_peer_transcode_managed_text, MAX_PEER_MANAGED_HEADER_LEN,
};
use af_models::transcode_apps::{
    app_for_path, descriptors, ShimWiring, TranscodeAppId, TranscodeExportEntry,
    TRANSCODE_ACCESS_GROUP, TRANSCODE_WORKER_FALLBACK_USER,
};
use af_models::RunnerResponse;
use axum::body::Body;
use axum::extract::rejection::JsonRejection;
use axum::http::{HeaderValue, StatusCode};
use axum::response::Response;
use axum::Json;
use once_cell::sync::Lazy;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::env;
use std::ffi::{CString, OsStr, OsString};
use std::fmt;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::os::fd::AsRawFd;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;
use tokio::sync::{
    Mutex as TokioMutex, OwnedMutexGuard, OwnedRwLockReadGuard, OwnedRwLockWriteGuard, RwLock,
};
use tokio::time::Instant;

#[cfg(test)]
mod tests;

pub use crate::resolve_af_transcode_binary;

pub const DEFAULT_TRANSCODE_SHIM_DIR: &str = "/usr/lib/aetherflow/transcode";
pub const DEFAULT_TRANSCODE_SHIM_PATH: &str = "/usr/lib/aetherflow/transcode/ffmpeg";
pub const DEFAULT_TRANSCODE_FFPROBE_SYMLINK: &str = "/usr/lib/aetherflow/transcode/ffprobe";
pub const DEFAULT_REAL_FFPROBE_PATH: &str = "/usr/lib/jellyfin-ffmpeg/ffprobe";
pub const DEFAULT_JELLYFIN_ENCODING_XML: &str = "/var/lib/jellyfin/config/encoding.xml";
pub const DEFAULT_JELLYFIN_TRANSCODE_DIR: &str = "/var/cache/jellyfin/transcodes";
pub const DEFAULT_JELLYFIN_TMP_DIR: &str = "/var/cache/jellyfin/af-tmp";
pub const DEFAULT_JELLYFIN_CACHE_DIR: &str = "/var/cache/jellyfin";
pub const DEFAULT_SILO_ENV_FILE: &str = "/etc/silo/silo.env";
pub const DEFAULT_SILO_TRANSCODE_DIR: &str = "/var/cache/silo/transcode";
pub const DEFAULT_SILO_TMP_DIR: &str = "/var/cache/silo/af-tmp";
pub const DEFAULT_SILO_CACHE_DIR: &str = "/var/cache/silo";
pub const DEFAULT_TRANSCODE_MARKER_DIR: &str = "/var/lib/aetherflow/peer-transcode";
pub const DEFAULT_DISPATCHER_RUNTIME_DIR: &str = "/run/aetherflow-transcode";
pub const DEFAULT_WORKER_RUNTIME_DIR: &str = "/run/aetherflow-transcode-worker";
pub const DEFAULT_WORKER_CACHE_DIR: &str = "/var/cache/aetherflow-transcode-worker";
pub const DEFAULT_MESA_SHADER_CACHE_DIR: &str = "/var/cache/aetherflow-transcode-worker/mesa-cache";
pub const DEFAULT_MESA_SHADER_CACHE_MAX_SIZE: &str = "512M";
pub const DEFAULT_TRANSCODE_ENV_DIR: &str = "/etc/aetherflow-transcode";
pub const DEFAULT_TRANSCODE_ENV_FILE: &str = "/etc/aetherflow-transcode/transcode.env";
pub const LEGACY_TRANSCODE_ENV_FILE: &str = "/etc/aetherflow/transcode.env";
pub const PEER_TRANSCODE_WORKER_UNIT: &str = "af-transcode-worker.service";
pub const APP_TRANSCODE_DROPIN_NAME: &str = "20-aetherflow-transcode.conf";
pub const APP_FFMPEG_ENV_NAME: &str = "20-aetherflow-transcode.env";
pub const JELLYFIN_TRANSCODE_DROPIN_NAME: &str = APP_TRANSCODE_DROPIN_NAME;
/// Environment file loaded by an app drop-in after the app's packaged env file.
/// It lives beside the drop-in (systemd only parses `*.conf` there) and overrides
/// `JELLYFIN_FFMPEG_OPT` for Jellyfin or `SILO_FFMPEG_PATH` + `TMPDIR` for Silo, because
/// `Environment=` lines cannot override values that come from an `EnvironmentFile=`.
pub const JELLYFIN_FFMPEG_ENV_NAME: &str = APP_FFMPEG_ENV_NAME;
pub const SILO_TRANSCODE_DROPIN_NAME: &str = APP_TRANSCODE_DROPIN_NAME;
pub const SILO_FFMPEG_ENV_NAME: &str = APP_FFMPEG_ENV_NAME;
pub const API_TRANSCODE_DROPIN_NAME: &str = "20-aetherflow-transcode.conf";
pub const RUNNER_TRANSCODE_DROPIN_NAME: &str = "20-aetherflow-transcode.conf";
pub const WORKER_TRANSCODE_PATHS_DROPIN_NAME: &str = "30-aetherflow-transcode-paths.conf";
pub const TRANSCODE_API_RESTART_UNIT: &str = "aetherflow-transcode-api-restart";

pub const DEFAULT_TMPFILES_DIR: &str = "/etc/tmpfiles.d";
pub const TRANSCODE_TMPFILES_CONF_NAME: &str = "aetherflow-transcode.conf";
pub const SILO_TRANSCODE_TMPFILES_CONF_NAME: &str = "aetherflow-transcode-silo.conf";
pub const JELLYFIN_SERVICE_UNIT: &str = "jellyfin.service";
pub const SILO_SERVICE_UNIT: &str = "af-silo.service";
pub const API_SERVICE_UNIT: &str = "aetherflow-api.service";
pub const RUNNER_SERVICE_UNIT: &str = "aetherflow-runner.service";

const TRANSCODE_MOUNT_PURPOSE_HEADER: &str = "# AetherFlow-Peer-Purpose: transcode";
const TRANSCODE_BIND_PURPOSE_HEADER: &str = "# AetherFlow-Peer-Purpose: transcode-bind";

const DEFAULT_WORKER_SOCKET_PATH: &str = "/run/aetherflow-transcode-worker/worker.sock";
const DEFAULT_WORKER_SOCKET_MODE_STR: &str = "0660";
const WORKER_ALLOWED_CWD_ROOTS_ENV_VAR: &str = "AF_TRANSCODE_ALLOWED_CWD_ROOTS";
const PEER_TRANSCODE_LOCK_FILE_NAME: &str = ".aetherflow-peer-transcode.lock";
const TRANSCODE_EXPORT_FILE_PREFIX: &str = "aetherflow-peer-";
const TRANSCODE_EXPORT_FILE_SUFFIX: &str = "-transcode.exports";
const MAX_TRANSCODE_PATHS: usize = 32;
const MAX_PATH_BYTES: usize = 4096;
const MAX_MANAGED_FILE_BYTES: usize = 256 * 1024;
const MAX_ENCODING_XML_BYTES: usize = 512 * 1024;
const MAX_SHIM_BINARY_BYTES: u64 = 256 * 1024 * 1024;
const MAX_SYSTEMD_UNIT_NAME_BYTES: usize = 255;

const COMMAND_TIMEOUT: Duration = Duration::from_secs(15);
const MOUNT_COMMAND_TIMEOUT: Duration = Duration::from_secs(35);
const TRANSCODE_LOCK_TIMEOUT: Duration = Duration::from_secs(5);
const JELLYFIN_VERIFY_TIMEOUT: Duration = Duration::from_secs(20);
const JELLYFIN_VERIFY_POLL_INTERVAL: Duration = Duration::from_millis(250);
const MAX_PROC_FILE_BYTES: u64 = 256 * 1024;

pub const TRANSCODE_INSPECT_CLIENT_TIMEOUT: Duration = Duration::from_secs(20);
pub const TRANSCODE_DEFAULT_CLIENT_TIMEOUT: Duration = Duration::from_secs(90);
pub const TRANSCODE_MOUNT_CLIENT_TIMEOUT: Duration = Duration::from_secs(150);
/// `EnableJellyfin` runs the shim check, a reload and restart, waits for Jellyfin, and may roll
/// back with a second reload and restart.
pub const TRANSCODE_ENABLE_JELLYFIN_CLIENT_TIMEOUT: Duration = Duration::from_secs(180);

/// Returns the recommended Unix socket client timeout for a given `PeerTranscodeRequest`.
pub fn client_timeout_for_request(req: &PeerTranscodeRequest) -> Duration {
    match req {
        PeerTranscodeRequest::InspectJellyfinPaths
        | PeerTranscodeRequest::InspectAppPaths { .. }
        | PeerTranscodeRequest::InspectAllApps => TRANSCODE_INSPECT_CLIENT_TIMEOUT,
        PeerTranscodeRequest::EnableJellyfin
        | PeerTranscodeRequest::RestartJellyfinIfIdle
        | PeerTranscodeRequest::EnableApp { .. }
        | PeerTranscodeRequest::RestartAppIfIdle { .. } => TRANSCODE_ENABLE_JELLYFIN_CLIENT_TIMEOUT,
        PeerTranscodeRequest::MountTranscodeDirs { .. }
        | PeerTranscodeRequest::RemoveTranscodeMounts { .. }
        | PeerTranscodeRequest::BindMedia { .. }
        | PeerTranscodeRequest::RemoveBindMedia { .. } => TRANSCODE_MOUNT_CLIENT_TIMEOUT,
        _ => TRANSCODE_DEFAULT_CLIENT_TIMEOUT,
    }
}

type PeerTranscodeLockMap = HashMap<PathBuf, Arc<RwLock<()>>>;
type PeerTranscodeUnitLockMap = HashMap<(PathBuf, String), Arc<TokioMutex<()>>>;

static PEER_TRANSCODE_LOCKS: Lazy<StdMutex<PeerTranscodeLockMap>> =
    Lazy::new(|| StdMutex::new(HashMap::new()));

static PEER_TRANSCODE_UNIT_LOCKS: Lazy<StdMutex<PeerTranscodeUnitLockMap>> =
    Lazy::new(|| StdMutex::new(HashMap::new()));

fn peer_transcode_lock_for(state_dir: &Path) -> Arc<RwLock<()>> {
    let mut map = PEER_TRANSCODE_LOCKS
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    map.entry(state_dir.to_path_buf())
        .or_insert_with(|| Arc::new(RwLock::new(())))
        .clone()
}

fn peer_transcode_unit_lock_for(state_dir: &Path, unit_name: &str) -> Arc<TokioMutex<()>> {
    let mut map = PEER_TRANSCODE_UNIT_LOCKS
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    map.entry((state_dir.to_path_buf(), unit_name.to_string()))
        .or_insert_with(|| Arc::new(TokioMutex::new(())))
        .clone()
}

// ─────────────────────────────────────────────────────────────────────────────
// Wire Types & Typed Errors
// ─────────────────────────────────────────────────────────────────────────────

/// Request payload dispatched over `/v1/peer-transcode`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum PeerTranscodeRequest {
    InspectJellyfinPaths,
    EnsureDispatcherDir,
    InstallShim,
    EnableJellyfin,
    DisableJellyfin,
    RestartJellyfinIfIdle,
    InstallWorkerUnit,
    RemoveWorkerUnit,
    ExportTranscodeDirs {
        link_id: String,
        tunnel_ip: String,
        uid: u32,
        gid: u32,
        paths: Vec<String>,
    },
    RemoveTranscodeExports {
        link_id: String,
    },
    MountTranscodeDirs {
        link_id: String,
        tunnel_ip: String,
        paths: Vec<String>,
    },
    RemoveTranscodeMounts {
        link_id: String,
        paths: Vec<String>,
    },
    BindMedia {
        from: String,
        to: String,
        #[serde(default)]
        writable: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        calling_link_segment: Option<String>,
    },
    RemoveBindMedia {
        to: String,
    },
    /// Schedules a short deferred `systemctl restart aetherflow-api.service` via `systemd-run`
    /// so a newly installed `20-aetherflow-transcode.conf` drop-in takes effect after the HTTP
    /// response completes.
    ScheduleApiRestart,
    /// Verifies (read + non-symlink regular file) and unlinks a `.af-parity-<32hex>.ts` file
    /// inside an inspected Jellyfin transcode/temp/cache directory so read-only `aetherflow-api`
    /// (`ProtectSystem=strict`) never leaks parity temp files.
    CleanupParityFile {
        dir: String,
        file_name: String,
    },
    /// Inspects transcode paths, shim/drop-in state, and service identity for one registered app.
    InspectAppPaths {
        app: TranscodeAppId,
    },
    /// Inspects all registered transcode apps in [`TranscodeAppId::ALL`] order.
    InspectAllApps,
    /// Enables AF-Transcoder shim drop-in wiring for a registered app.
    EnableApp {
        app: TranscodeAppId,
    },
    /// Disables AF-Transcoder shim drop-in wiring for a registered app.
    DisableApp {
        app: TranscodeAppId,
    },
    /// Restarts a registered app's service if it has no active ffmpeg children.
    RestartAppIfIdle {
        app: TranscodeAppId,
    },
    /// Exports one or more app transcode directories with per-entry `(path, uid, gid)` squashing.
    ExportAppTranscodeDirs {
        link_id: String,
        tunnel_ip: String,
        entries: Vec<TranscodeExportEntry>,
    },
}

impl PeerTranscodeRequest {
    pub(crate) fn is_mutating(&self) -> bool {
        !matches!(
            self,
            Self::InspectJellyfinPaths | Self::InspectAppPaths { .. } | Self::InspectAllApps
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JellyfinTranscodePaths {
    pub transcoding_temp_path: String,
    pub tmp_dir: String,
    pub cache_dir: String,
    pub shim_path: String,
    pub shim_installed: bool,
    pub dropin_enabled: bool,
    pub worker_unit_installed: bool,
    pub worker_unit_active: bool,
    pub jellyfin_uid: Option<u32>,
    pub jellyfin_gid: Option<u32>,
    /// ffmpeg path the running `jellyfin.service` process was started with (`--ffmpeg` argument
    /// or `JELLYFIN_FFMPEG`), or `None` when Jellyfin is not running or the path is unknown.
    #[serde(default)]
    pub jellyfin_running_ffmpeg: Option<String>,
    /// Why the `jellyfin` user cannot execute the shim, or `None` when it can.
    #[serde(default)]
    pub shim_access_issue: Option<String>,
    /// Logical path of the transcode environment file inspected for `jellyfin` readability.
    #[serde(default)]
    pub transcode_env_path: Option<String>,
    /// Why the `jellyfin` user cannot read `transcode_env_path`, or `None` when it can.
    #[serde(default)]
    pub transcode_env_access_issue: Option<String>,
    /// `true` when the managed Jellyfin drop-in and shim are ready on disk, but the running
    /// Jellyfin process is still using another ffmpeg binary and needs a restart.
    #[serde(default)]
    pub jellyfin_restart_required: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TranscodeAppPaths {
    pub app: TranscodeAppId,
    /// `true` when the app's systemd service unit file is present OR its service user exists.
    pub installed: bool,
    pub service_active: bool,
    pub transcoding_temp_path: String,
    pub tmp_dir: String,
    pub cache_dir: String,
    pub shim_path: String,
    pub shim_installed: bool,
    pub dropin_enabled: bool,
    pub worker_unit_installed: bool,
    pub worker_unit_active: bool,
    pub uid: Option<u32>,
    pub gid: Option<u32>,
    #[serde(default)]
    pub running_ffmpeg: Option<String>,
    #[serde(default)]
    pub shim_access_issue: Option<String>,
    #[serde(default)]
    pub transcode_env_path: Option<String>,
    #[serde(default)]
    pub transcode_env_access_issue: Option<String>,
    #[serde(default)]
    pub restart_required: bool,
}

impl TranscodeAppPaths {
    /// Builds a [`TranscodeAppPaths`] entry for [`TranscodeAppId::Jellyfin`] from a legacy
    /// [`JellyfinTranscodePaths`] inspection result.
    pub fn from_jellyfin(
        paths: JellyfinTranscodePaths,
        installed: bool,
        service_active: bool,
    ) -> Self {
        Self {
            app: TranscodeAppId::Jellyfin,
            installed,
            service_active,
            transcoding_temp_path: paths.transcoding_temp_path,
            tmp_dir: paths.tmp_dir,
            cache_dir: paths.cache_dir,
            shim_path: paths.shim_path,
            shim_installed: paths.shim_installed,
            dropin_enabled: paths.dropin_enabled,
            worker_unit_installed: paths.worker_unit_installed,
            worker_unit_active: paths.worker_unit_active,
            uid: paths.jellyfin_uid,
            gid: paths.jellyfin_gid,
            running_ffmpeg: paths.jellyfin_running_ffmpeg,
            shim_access_issue: paths.shim_access_issue,
            transcode_env_path: paths.transcode_env_path,
            transcode_env_access_issue: paths.transcode_env_access_issue,
            restart_required: paths.jellyfin_restart_required,
        }
    }

    /// Projects this inspection entry into the legacy [`JellyfinTranscodePaths`] shape.
    pub fn to_jellyfin_paths(&self) -> JellyfinTranscodePaths {
        JellyfinTranscodePaths {
            transcoding_temp_path: self.transcoding_temp_path.clone(),
            tmp_dir: self.tmp_dir.clone(),
            cache_dir: self.cache_dir.clone(),
            shim_path: self.shim_path.clone(),
            shim_installed: self.shim_installed,
            dropin_enabled: self.dropin_enabled,
            worker_unit_installed: self.worker_unit_installed,
            worker_unit_active: self.worker_unit_active,
            jellyfin_uid: self.uid,
            jellyfin_gid: self.gid,
            jellyfin_running_ffmpeg: self.running_ffmpeg.clone(),
            shim_access_issue: self.shim_access_issue.clone(),
            transcode_env_path: self.transcode_env_path.clone(),
            transcode_env_access_issue: self.transcode_env_access_issue.clone(),
            jellyfin_restart_required: self.restart_required,
        }
    }
}

/// Inspection snapshot across every registered transcode client app, always containing one entry
/// per [`TranscodeAppId::ALL`] in canonical order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TranscodeAppsInspection {
    pub apps: Vec<TranscodeAppPaths>,
}

impl TranscodeAppsInspection {
    /// Returns the inspection entry for `app`, if present.
    pub fn get(&self, app: TranscodeAppId) -> Option<&TranscodeAppPaths> {
        self.apps.iter().find(|entry| entry.app == app)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TranscodeMutationReport {
    pub changed: bool,
    pub detail: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub units: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub paths: Vec<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub api_restart_required: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParityFileCleanupReport {
    pub existed: bool,
    pub size_bytes: u64,
    pub removed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum PeerTranscodeResponse {
    JellyfinPaths(JellyfinTranscodePaths),
    AppPaths(TranscodeAppPaths),
    AppsInspection(TranscodeAppsInspection),
    Mutation(TranscodeMutationReport),
    ParityFileCleanup(ParityFileCleanupReport),
}

impl PeerTranscodeResponse {
    pub fn into_jellyfin_paths(self) -> Result<JellyfinTranscodePaths, PeerTranscodeError> {
        match self {
            Self::JellyfinPaths(v) => Ok(v),
            _ => Err(PeerTranscodeError::Runtime(
                "Unexpected peer-transcode response variant (expected jellyfin_paths)".to_string(),
            )),
        }
    }

    pub fn into_app_paths(self) -> Result<TranscodeAppPaths, PeerTranscodeError> {
        match self {
            Self::AppPaths(v) => Ok(v),
            _ => Err(PeerTranscodeError::Runtime(
                "Unexpected peer-transcode response variant (expected app_paths)".to_string(),
            )),
        }
    }

    pub fn into_apps_inspection(self) -> Result<TranscodeAppsInspection, PeerTranscodeError> {
        match self {
            Self::AppsInspection(v) => Ok(v),
            _ => Err(PeerTranscodeError::Runtime(
                "Unexpected peer-transcode response variant (expected apps_inspection)".to_string(),
            )),
        }
    }

    pub fn into_mutation(self) -> Result<TranscodeMutationReport, PeerTranscodeError> {
        match self {
            Self::Mutation(v) => Ok(v),
            _ => Err(PeerTranscodeError::Runtime(
                "Unexpected peer-transcode response variant (expected mutation)".to_string(),
            )),
        }
    }

    pub fn into_parity_file_cleanup(self) -> Result<ParityFileCleanupReport, PeerTranscodeError> {
        match self {
            Self::ParityFileCleanup(v) => Ok(v),
            _ => Err(PeerTranscodeError::Runtime(
                "Unexpected peer-transcode response variant (expected parity_file_cleanup)"
                    .to_string(),
            )),
        }
    }

    fn serialize_wire_output(&self) -> Result<String, PeerTranscodeError> {
        serde_json::to_string(self).map_err(|_| {
            PeerTranscodeError::Runtime("Failed serializing peer-transcode response".to_string())
        })
    }
}

/// Decodes `RunnerResponse.output` for a given `PeerTranscodeRequest`, enforcing variant matching.
pub fn decode_peer_transcode_response(
    req: &PeerTranscodeRequest,
    output: &str,
) -> Result<PeerTranscodeResponse, PeerTranscodeError> {
    let parse_err = || {
        PeerTranscodeError::Runtime(
            "Invalid typed response payload from peer-transcode runner".to_string(),
        )
    };
    let raw_val: serde_json::Value = serde_json::from_str(output).map_err(|_| parse_err())?;
    let has_kind = raw_val
        .as_object()
        .is_some_and(|map| map.contains_key("kind"));

    if has_kind {
        let decoded: PeerTranscodeResponse =
            serde_json::from_value(raw_val).map_err(|_| parse_err())?;
        let matches_req = match (req, &decoded) {
            (
                PeerTranscodeRequest::InspectJellyfinPaths,
                PeerTranscodeResponse::JellyfinPaths(_),
            ) => true,
            (PeerTranscodeRequest::InspectAppPaths { .. }, PeerTranscodeResponse::AppPaths(_)) => {
                true
            }
            (PeerTranscodeRequest::InspectAllApps, PeerTranscodeResponse::AppsInspection(_)) => {
                true
            }
            (
                PeerTranscodeRequest::CleanupParityFile { .. },
                PeerTranscodeResponse::ParityFileCleanup(_),
            ) => true,
            (
                PeerTranscodeRequest::InspectJellyfinPaths
                | PeerTranscodeRequest::InspectAppPaths { .. }
                | PeerTranscodeRequest::InspectAllApps
                | PeerTranscodeRequest::CleanupParityFile { .. },
                _,
            ) => false,
            (_, PeerTranscodeResponse::Mutation(_)) => true,
            (
                _,
                PeerTranscodeResponse::JellyfinPaths(_)
                | PeerTranscodeResponse::AppPaths(_)
                | PeerTranscodeResponse::AppsInspection(_)
                | PeerTranscodeResponse::ParityFileCleanup(_),
            ) => false,
        };
        if !matches_req {
            return Err(PeerTranscodeError::Runtime(
                "Mismatched peer-transcode response variant for request".to_string(),
            ));
        }
        return Ok(decoded);
    }

    match req {
        PeerTranscodeRequest::InspectJellyfinPaths => Ok(PeerTranscodeResponse::JellyfinPaths(
            serde_json::from_value(raw_val).map_err(|_| parse_err())?,
        )),
        PeerTranscodeRequest::InspectAppPaths { .. } => Ok(PeerTranscodeResponse::AppPaths(
            serde_json::from_value(raw_val).map_err(|_| parse_err())?,
        )),
        PeerTranscodeRequest::InspectAllApps => Ok(PeerTranscodeResponse::AppsInspection(
            serde_json::from_value(raw_val).map_err(|_| parse_err())?,
        )),
        PeerTranscodeRequest::CleanupParityFile { .. } => {
            Ok(PeerTranscodeResponse::ParityFileCleanup(
                serde_json::from_value(raw_val).map_err(|_| parse_err())?,
            ))
        }
        _ => Ok(PeerTranscodeResponse::Mutation(
            serde_json::from_value(raw_val).map_err(|_| parse_err())?,
        )),
    }
}

/// Typed error returned by peer-transcode runner operations and preserved across the Unix socket.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PeerTranscodeError {
    #[error("{0}")]
    InvalidInput(String),
    #[error("{0}")]
    Conflict(String),
    #[error("{0}")]
    NotFound(String),
    #[error("{0}")]
    Busy(String),
    #[error("{0}")]
    UnmanagedFile(String),
    #[error("{0}")]
    NotSupported(String),
    #[error("{0}")]
    Runtime(String),
}

impl PeerTranscodeError {
    /// Appends `suffix` to the message while keeping the error kind.
    fn with_suffix(self, suffix: &str) -> Self {
        match self {
            Self::InvalidInput(m) => Self::InvalidInput(format!("{m}{suffix}")),
            Self::Conflict(m) => Self::Conflict(format!("{m}{suffix}")),
            Self::NotFound(m) => Self::NotFound(format!("{m}{suffix}")),
            Self::Busy(m) => Self::Busy(format!("{m}{suffix}")),
            Self::UnmanagedFile(m) => Self::UnmanagedFile(format!("{m}{suffix}")),
            Self::NotSupported(m) => Self::NotSupported(format!("{m}{suffix}")),
            Self::Runtime(m) => Self::Runtime(format!("{m}{suffix}")),
        }
    }

    pub fn http_status(&self) -> StatusCode {
        match self {
            Self::InvalidInput(_) => StatusCode::BAD_REQUEST,
            Self::Conflict(_) | Self::UnmanagedFile(_) => StatusCode::CONFLICT,
            Self::NotFound(_) => StatusCode::NOT_FOUND,
            Self::Busy(_) => StatusCode::SERVICE_UNAVAILABLE,
            Self::NotSupported(_) => StatusCode::NOT_IMPLEMENTED,
            Self::Runtime(_) => StatusCode::INTERNAL_SERVER_ERROR,
        }
    }

    pub fn status_code(&self) -> StatusCode {
        self.http_status()
    }

    pub fn error_code(&self) -> &'static str {
        match self {
            Self::InvalidInput(_) => "invalid_input",
            Self::Conflict(_) => "conflict",
            Self::NotFound(_) => "not_found",
            Self::Busy(_) => "busy",
            Self::UnmanagedFile(_) => "unmanaged_file",
            Self::NotSupported(_) => "not_supported",
            Self::Runtime(_) => "runtime",
        }
    }

    pub fn is_invalid_input(&self) -> bool {
        matches!(self, Self::InvalidInput(_))
    }

    pub fn is_conflict(&self) -> bool {
        matches!(self, Self::Conflict(_))
    }

    pub fn is_not_found(&self) -> bool {
        matches!(self, Self::NotFound(_))
    }

    pub fn is_busy(&self) -> bool {
        matches!(self, Self::Busy(_))
    }

    pub fn is_unmanaged_file(&self) -> bool {
        matches!(self, Self::UnmanagedFile(_))
    }

    pub fn is_not_supported(&self) -> bool {
        matches!(self, Self::NotSupported(_))
    }

    pub fn from_http_response(status: StatusCode, code: Option<&str>, error: String) -> Self {
        let msg = {
            let redacted = redact_secrets(error.trim());
            if redacted.is_empty() {
                format!("Runner returned HTTP {}", status.as_u16())
            } else {
                redacted
            }
        };
        if let Some(code) = code {
            match code {
                "invalid_input" => return Self::InvalidInput(msg),
                "conflict" => return Self::Conflict(msg),
                "not_found" => return Self::NotFound(msg),
                "busy" => return Self::Busy(msg),
                "unmanaged_file" => return Self::UnmanagedFile(msg),
                "not_supported" => return Self::NotSupported(msg),
                "runtime" => return Self::Runtime(msg),
                _ => {}
            }
        }
        match status {
            StatusCode::BAD_REQUEST | StatusCode::UNPROCESSABLE_ENTITY => Self::InvalidInput(msg),
            StatusCode::SERVICE_UNAVAILABLE => Self::Busy(msg),
            StatusCode::NOT_FOUND => Self::NotFound(msg),
            StatusCode::CONFLICT => Self::Conflict(msg),
            StatusCode::NOT_IMPLEMENTED => Self::NotSupported(msg),
            _ => Self::Runtime(msg),
        }
    }

    pub(crate) fn into_http_response(self) -> Response {
        let status = self.http_status();
        let error_code = self.error_code();
        let error = redact_secrets(&self.to_string());
        let body = serde_json::to_vec(&RunnerResponse {
            success: false,
            output: String::new(),
            error,
        })
        .unwrap_or_else(|_| {
            br#"{"success":false,"error":"Internal peer-transcode serialization error"}"#.to_vec()
        });
        let mut response = Response::builder()
            .status(status)
            .header("Content-Type", "application/json")
            .body(Body::from(body))
            .unwrap_or_else(|_| Response::new(Body::empty()));
        response
            .headers_mut()
            .insert(PEER_ERROR_CODE_HEADER, HeaderValue::from_static(error_code));
        response
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// Validation, Parsing & Rendering Helpers
// ─────────────────────────────────────────────────────────────────────────────

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct TranscodeTunnelCidr {
    ip: IpAddr,
    prefix: u8,
}

impl TranscodeTunnelCidr {
    fn parse_subnet(raw: &str) -> Result<Self, PeerTranscodeError> {
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.chars().any(char::is_control) {
            return Err(PeerTranscodeError::InvalidInput(
                "Tunnel CIDR must not be empty".to_string(),
            ));
        }
        let (ip_str, prefix_str) = trimmed.split_once('/').ok_or_else(|| {
            PeerTranscodeError::InvalidInput(
                "Tunnel CIDR must use address/prefix format".to_string(),
            )
        })?;
        let ip: IpAddr = ip_str
            .parse()
            .map_err(|_| PeerTranscodeError::InvalidInput("Invalid tunnel CIDR IP".to_string()))?;
        let prefix: u8 = prefix_str.parse().map_err(|_| {
            PeerTranscodeError::InvalidInput("Invalid tunnel CIDR prefix".to_string())
        })?;
        let valid = match ip {
            IpAddr::V4(_) => (1..=30).contains(&prefix),
            IpAddr::V6(_) => (1..=126).contains(&prefix),
        };
        if !valid {
            return Err(PeerTranscodeError::InvalidInput(
                "Tunnel CIDR prefix must allow multiple peer host addresses".to_string(),
            ));
        }
        Ok(Self { ip, prefix })
    }

    fn ip_bits(ip: IpAddr) -> u128 {
        match ip {
            IpAddr::V4(v4) => u32::from(v4) as u128,
            IpAddr::V6(v6) => u128::from(v6),
        }
    }

    fn bits(&self) -> u128 {
        match self.ip {
            IpAddr::V4(_) => 32,
            IpAddr::V6(_) => 128,
        }
    }

    fn mask(&self) -> u128 {
        let host_bits = self.bits() - (self.prefix as u128);
        let full = if self.bits() == 32 {
            u32::MAX as u128
        } else {
            u128::MAX
        };
        (full << host_bits) & full
    }

    fn network_bits(&self) -> u128 {
        Self::ip_bits(self.ip) & self.mask()
    }

    fn broadcast_bits(&self) -> u128 {
        let full = if self.bits() == 32 {
            u32::MAX as u128
        } else {
            u128::MAX
        };
        self.network_bits() | (!self.mask() & full)
    }

    fn network_string(&self) -> String {
        let net_ip = match self.ip {
            IpAddr::V4(_) => IpAddr::V4(Ipv4Addr::from(self.network_bits() as u32)),
            IpAddr::V6(_) => IpAddr::V6(Ipv6Addr::from(self.network_bits())),
        };
        format!("{net_ip}/{}", self.prefix)
    }

    fn contains_ip(&self, candidate: IpAddr) -> bool {
        matches!(
            (self.ip, candidate),
            (IpAddr::V4(_), IpAddr::V4(_)) | (IpAddr::V6(_), IpAddr::V6(_))
        ) && (Self::ip_bits(candidate) & self.mask()) == self.network_bits()
    }

    fn is_usable_host(&self, candidate: IpAddr) -> bool {
        if !self.contains_ip(candidate) {
            return false;
        }
        let bits = Self::ip_bits(candidate);
        bits != self.network_bits() && bits != self.broadcast_bits()
    }
}

fn validate_tunnel_ip(raw: &str, cidr: &TranscodeTunnelCidr) -> Result<IpAddr, PeerTranscodeError> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.contains('/')
        || trimmed.contains(',')
        || trimmed.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return Err(PeerTranscodeError::InvalidInput(
            "Tunnel IP must be a single bare IP address without a CIDR prefix".to_string(),
        ));
    }
    let ip: IpAddr = trimmed.parse().map_err(|_| {
        PeerTranscodeError::InvalidInput("Tunnel IP is not a valid IP address".to_string())
    })?;
    if !cidr.contains_ip(ip) {
        return Err(PeerTranscodeError::InvalidInput(format!(
            "Tunnel IP {ip} is outside the configured peer tunnel CIDR {}",
            cidr.network_string()
        )));
    }
    if !cidr.is_usable_host(ip) {
        return Err(PeerTranscodeError::InvalidInput(format!(
            "Tunnel IP {ip} cannot be a subnet network or broadcast address"
        )));
    }
    Ok(ip)
}

fn validate_link_id(link_id: &str) -> Result<&str, PeerTranscodeError> {
    validate_peer_storage_link_id(link_id)
        .map_err(|err| PeerTranscodeError::InvalidInput(err.to_string()))
}

/// Derives the transcode-specific `/etc/exports.d/` filename for `link_id`:
/// `aetherflow-peer-<link_id>-transcode.exports` (strictly separate from P7 media exports).
pub fn derive_peer_transcode_export_file_name(link_id: &str) -> Result<String, PeerTranscodeError> {
    let valid = validate_link_id(link_id)?;
    Ok(format!(
        "{TRANSCODE_EXPORT_FILE_PREFIX}{valid}{TRANSCODE_EXPORT_FILE_SUFFIX}"
    ))
}

const FORBIDDEN_SYSTEM_PREFIXES: &[&str] = &[
    "/etc",
    "/proc",
    "/sys",
    "/dev",
    "/run",
    "/boot",
    "/root",
    "/bin",
    "/sbin",
    "/lib",
    "/lib32",
    "/lib64",
    "/libx32",
    "/usr",
    "/var/lib/aetherflow",
    "/var/run",
    "/var/spool",
    "/opt/AetherFlow",
];

const DEFAULT_BIND_MEDIA_ROOTS: &[&str] = &[
    "/mnt",
    "/media",
    "/srv",
    "/downloads",
    "/data",
    "/var/lib/jellyfin",
];

const FORBIDDEN_EXACT_PATHS: &[&str] = &[
    "/",
    "/tmp",
    "/var/tmp",
    "/var",
    "/home",
    "/mnt",
    "/mnt/af-peers",
    "/var/lib",
    "/var/cache",
];

fn is_under_peer_mounts_root(path: &str) -> bool {
    path == DEFAULT_PEER_MOUNTS_ROOT
        || path
            .strip_prefix(DEFAULT_PEER_MOUNTS_ROOT)
            .is_some_and(|rest| rest.starts_with('/'))
}

fn is_strict_descendant_path(child: &str, ancestor: &str) -> bool {
    if child == ancestor {
        return false;
    }
    if ancestor == "/" {
        return child.starts_with('/');
    }
    child
        .strip_prefix(ancestor)
        .is_some_and(|rest| rest.starts_with('/'))
}

fn has_sensitive_dot_segment(path: &str) -> bool {
    path.split('/').skip(1).any(|seg| seg == ".ssh")
}

/// Extracts and validates `(link_segment, export_segment)` from a canonical path under
/// `/mnt/af-peers/<link>/<export>(/...)`.
fn extract_peer_mount_segments(path: &str) -> Result<(String, String), PeerTranscodeError> {
    let Some(rest) = path.strip_prefix(&format!("{DEFAULT_PEER_MOUNTS_ROOT}/")) else {
        return Err(PeerTranscodeError::InvalidInput(format!(
            "Peer mount path '{path}' must lie under {DEFAULT_PEER_MOUNTS_ROOT}/<link>/<export>"
        )));
    };
    let mut parts = rest.split('/');
    let link_seg = parts.next().unwrap_or("");
    let export_seg = parts.next().unwrap_or("");
    if link_seg.is_empty() || export_seg.is_empty() {
        return Err(PeerTranscodeError::InvalidInput(format!(
            "Peer mount path '{path}' must specify <link>/<export>"
        )));
    }
    validate_peer_mount_segment(link_seg)
        .map_err(|err| PeerTranscodeError::InvalidInput(err.to_string()))?;
    validate_peer_mount_segment(export_seg)
        .map_err(|err| PeerTranscodeError::InvalidInput(err.to_string()))?;
    Ok((link_seg.to_string(), export_seg.to_string()))
}

/// Derives the backing NFS `.mount` unit for a bind source under `/mnt/af-peers/<link>/<export>`
/// using the first 4 path components (`/mnt/af-peers/<link>/<export>`). Returns `Ok(None)` for
/// local-directory sources outside `/mnt/af-peers/`.
fn derive_backing_peer_nfs_mount_unit(from: &str) -> Result<Option<String>, PeerTranscodeError> {
    if !is_under_peer_mounts_root(from) {
        return Ok(None);
    }
    let (link_seg, export_seg) = extract_peer_mount_segments(from)?;
    let backing_path = format!("{DEFAULT_PEER_MOUNTS_ROOT}/{link_seg}/{export_seg}");
    Ok(Some(derive_systemd_mount_unit(&backing_path)?))
}

/// Prunes child export entries ONLY when they are a strict descendant of another exported path in
/// the same request AND share both the exact same `st_dev` AND the exact same `(uid, gid)` as
/// their nearest kept ancestor. Separate-filesystem or differently-squashed children are preserved.
fn prune_same_device_descendant_export_entries(
    entries_with_dev: &[(TranscodeExportEntry, u64)],
) -> Vec<TranscodeExportEntry> {
    let mut kept: Vec<(TranscodeExportEntry, u64)> = Vec::with_capacity(entries_with_dev.len());
    for (entry, dev) in entries_with_dev {
        let nearest_ancestor = kept
            .iter()
            .filter(|(ancestor, _)| is_strict_descendant_path(&entry.path, &ancestor.path))
            .max_by_key(|(ancestor, _)| ancestor.path.len());
        let covered_by_same_fs_ancestor = nearest_ancestor.is_some_and(|(anc, anc_dev)| {
            *anc_dev == *dev && anc.uid == entry.uid && anc.gid == entry.gid
        });
        if !covered_by_same_fs_ancestor {
            kept.push((entry.clone(), *dev));
        }
    }
    kept.into_iter().map(|(entry, _)| entry).collect()
}

fn normalize_allowed_root_entry(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || !trimmed.starts_with('/') || trimmed.chars().any(char::is_control) {
        return None;
    }
    let normalized = if trimmed.len() > 1 {
        trimmed.trim_end_matches('/')
    } else {
        trimmed
    };
    if normalized == "/" || normalized.contains("//") {
        return None;
    }
    if normalized
        .split('/')
        .skip(1)
        .any(|s| s.is_empty() || s == "." || s == "..")
    {
        return None;
    }
    Some(normalized.to_string())
}

fn parse_allowed_bind_media_roots_env(raw: Option<&str>) -> Option<Vec<String>> {
    let env_val = raw?.trim();
    if env_val.is_empty() {
        return None;
    }
    let roots: Vec<String> = env_val
        .split(',')
        .filter_map(normalize_allowed_root_entry)
        .collect();
    Some(roots)
}

fn validate_canonical_path_syntax(
    path: &str,
    allow_peer_mounts_subpath: bool,
) -> Result<String, PeerTranscodeError> {
    if path.is_empty() || path.len() > MAX_PATH_BYTES {
        return Err(PeerTranscodeError::InvalidInput(
            "Path must be a non-empty canonical absolute path".to_string(),
        ));
    }
    if path.trim() != path {
        return Err(PeerTranscodeError::InvalidInput(
            "Path must not have leading or trailing whitespace".to_string(),
        ));
    }
    if !path.starts_with('/') {
        return Err(PeerTranscodeError::InvalidInput(
            "Path must be an absolute path starting with '/'".to_string(),
        ));
    }
    if path == "/" || path.ends_with('/') || path.contains("//") {
        return Err(PeerTranscodeError::InvalidInput(
            "Path must be a canonical non-root path without duplicate or trailing slashes"
                .to_string(),
        ));
    }
    if path.chars().any(|c| {
        c.is_control()
            || matches!(
                c,
                '"' | '\'' | '\\' | '#' | ';' | ',' | ':' | '(' | ')' | '*' | '?' | '[' | ']'
            )
    }) {
        return Err(PeerTranscodeError::InvalidInput(
            "Path contains disallowed control or config-syntax characters".to_string(),
        ));
    }
    for segment in path.split('/').skip(1) {
        if segment.is_empty() || segment == "." || segment == ".." || segment.len() > 255 {
            return Err(PeerTranscodeError::InvalidInput(
                "Path must not contain empty, '.', '..', or oversized segments".to_string(),
            ));
        }
    }
    if FORBIDDEN_EXACT_PATHS.contains(&path) {
        return Err(PeerTranscodeError::InvalidInput(format!(
            "Refusing sensitive top-level directory '{path}'"
        )));
    }
    for prefix in FORBIDDEN_SYSTEM_PREFIXES {
        if path == *prefix
            || path
                .strip_prefix(prefix)
                .is_some_and(|rest| rest.starts_with('/'))
        {
            return Err(PeerTranscodeError::InvalidInput(format!(
                "Refusing restricted system path '{path}'"
            )));
        }
    }
    if let Some(rest) = path.strip_prefix(DEFAULT_PEER_MOUNTS_ROOT) {
        if rest.is_empty() || rest.starts_with('/') {
            if !allow_peer_mounts_subpath {
                return Err(PeerTranscodeError::InvalidInput(format!(
                    "Refusing peer mount hierarchy path '{path}' for transcode directory"
                )));
            }
            let sub = rest.trim_start_matches('/');
            let segments: Vec<&str> = sub.split('/').collect();
            if segments.len() < 2 || segments.iter().any(|s| s.is_empty()) {
                return Err(PeerTranscodeError::InvalidInput(format!(
                    "Bind target under {DEFAULT_PEER_MOUNTS_ROOT} must specify <link>/<export>"
                )));
            }
        }
    }
    Ok(path.to_string())
}

fn derive_systemd_mount_unit(path: &str) -> Result<String, PeerTranscodeError> {
    let escaped = systemd_escape_path(path)
        .map_err(|err| PeerTranscodeError::InvalidInput(err.to_string()))?;
    let unit = format!("{escaped}.mount");
    if unit.len() > MAX_SYSTEMD_UNIT_NAME_BYTES {
        return Err(PeerTranscodeError::InvalidInput(format!(
            "Derived systemd mount unit name exceeds {MAX_SYSTEMD_UNIT_NAME_BYTES} bytes"
        )));
    }
    Ok(unit)
}

fn validate_transcode_paths_list(paths: &[String]) -> Result<Vec<String>, PeerTranscodeError> {
    if paths.is_empty() {
        return Err(PeerTranscodeError::InvalidInput(
            "At least one transcode directory path is required".to_string(),
        ));
    }
    if paths.len() > MAX_TRANSCODE_PATHS {
        return Err(PeerTranscodeError::InvalidInput(format!(
            "Too many transcode directory paths (maximum {MAX_TRANSCODE_PATHS})"
        )));
    }
    let mut seen = HashSet::with_capacity(paths.len());
    let mut validated = Vec::with_capacity(paths.len());
    for raw in paths {
        let canonical = validate_canonical_path_syntax(raw, false)?;
        let _ = derive_systemd_mount_unit(&canonical)?;
        if !seen.insert(canonical.clone()) {
            return Err(PeerTranscodeError::InvalidInput(format!(
                "Duplicate transcode directory path '{canonical}'"
            )));
        }
        validated.push(canonical);
    }
    // Sort shallower (parent) paths before deeper (child) paths, with lexicographic tie-breaker.
    validated.sort_by(|a, b| {
        let depth_a = a.bytes().filter(|&c| c == b'/').count();
        let depth_b = b.bytes().filter(|&c| c == b'/').count();
        depth_a.cmp(&depth_b).then_with(|| a.cmp(b))
    });
    Ok(validated)
}

fn escape_systemd_specifiers(value: &str) -> String {
    value.replace('%', "%%")
}

fn unescape_systemd_specifiers(value: &str) -> String {
    value.replace("%%", "%")
}

fn format_systemd_rw_path_token(path: &str) -> String {
    let escaped = escape_systemd_specifiers(path);
    if escaped.contains(' ') || escaped.contains('\t') {
        format!("\"-{escaped}\"")
    } else {
        format!("-{escaped}")
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ManagedWorkerMountPath {
    where_path: String,
    is_transcode_mount: bool,
}

/// Parses a managed `.mount` unit file (with `PEER_MANAGED_HEADER`) and returns
/// `Some(ManagedWorkerMountPath)` if it contributes a writable path to
/// `af-transcode-worker.service`'s `ReadWritePaths=`:
/// - `# AetherFlow-Peer-Purpose: transcode` (always writable NFS transcode mount; also added to
///   `AF_TRANSCODE_ALLOWED_CWD_ROOTS`), or
/// - `# AetherFlow-Peer-Purpose: transcode-bind` when `Options=` includes `rw`.
fn extract_managed_worker_mount_path(bytes: &[u8]) -> Option<ManagedWorkerMountPath> {
    let text = std::str::from_utf8(bytes).ok()?;
    if !is_peer_transcode_managed_text(text) {
        return None;
    }
    let mut is_transcode_mount = false;
    let mut is_transcode_bind = false;
    let mut where_path: Option<String> = None;
    let mut options_rw = false;

    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed == TRANSCODE_MOUNT_PURPOSE_HEADER {
            is_transcode_mount = true;
        } else if trimmed == TRANSCODE_BIND_PURPOSE_HEADER {
            is_transcode_bind = true;
        } else if let Some(val) = trimmed.strip_prefix("Where=") {
            let unescaped = unescape_systemd_specifiers(val.trim());
            if !unescaped.is_empty() && !unescaped.chars().any(char::is_control) {
                where_path = Some(unescaped);
            }
        } else if let Some(val) = trimmed.strip_prefix("Options=") {
            options_rw = val.split(',').any(|opt| opt.trim() == "rw");
        }
    }

    if is_transcode_mount || (is_transcode_bind && options_rw) {
        where_path.map(|where_path| ManagedWorkerMountPath {
            where_path,
            is_transcode_mount,
        })
    } else {
        None
    }
}

fn is_managed_bind_unit_for_path(bytes: &[u8], expected_where: &str) -> bool {
    let Ok(text) = std::str::from_utf8(bytes) else {
        return false;
    };
    if !is_peer_transcode_managed_text(text) {
        return false;
    }
    let mut has_bind_purpose = false;
    let mut where_matches = false;
    let escaped_expected = escape_systemd_specifiers(expected_where);
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed == TRANSCODE_BIND_PURPOSE_HEADER {
            has_bind_purpose = true;
        } else if let Some(val) = trimmed.strip_prefix("Where=") {
            if val.trim() == escaped_expected {
                where_matches = true;
            }
        }
    }
    has_bind_purpose && where_matches
}

fn has_managed_purpose(bytes: &[u8], expected_purpose_header: &str) -> bool {
    let Ok(text) = std::str::from_utf8(bytes) else {
        return false;
    };
    is_peer_transcode_managed_text(text)
        && text.lines().any(|l| l.trim() == expected_purpose_header)
}

/// Validates a parity test output filename strictly matching `^\.af-parity-[0-9a-f]{32}\.ts$`.
fn validate_parity_file_name(file_name: &str) -> Result<(), PeerTranscodeError> {
    const PREFIX: &str = ".af-parity-";
    const SUFFIX: &str = ".ts";
    let Some(rest) = file_name.strip_prefix(PREFIX) else {
        return Err(PeerTranscodeError::InvalidInput(
            "Parity file name must start with '.af-parity-'".to_string(),
        ));
    };
    let Some(hex) = rest.strip_suffix(SUFFIX) else {
        return Err(PeerTranscodeError::InvalidInput(
            "Parity file name must end with '.ts'".to_string(),
        ));
    };
    if hex.len() != 32
        || !hex
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        return Err(PeerTranscodeError::InvalidInput(
            "Parity file name must contain a 32-character lowercase hex identifier".to_string(),
        ));
    }
    Ok(())
}

/// Extracts and validates `<TranscodingTempPath>` from Jellyfin's `encoding.xml`.
///
/// Returns `Ok(None)` when the element is absent, self-closing, or empty so the caller falls
/// back to [`DEFAULT_JELLYFIN_TRANSCODE_DIR`]. Rejects path traversal, relative paths, and
/// restricted system directories.
pub fn parse_jellyfin_transcoding_temp_path(
    xml: &str,
) -> Result<Option<String>, PeerTranscodeError> {
    // Strip XML comments (`<!-- ... -->`) so commented-out tags are ignored.
    let mut stripped = String::with_capacity(xml.len());
    let mut cursor = xml;
    while let Some(start) = cursor.find("<!--") {
        stripped.push_str(&cursor[..start]);
        let rest = &cursor[start + 4..];
        let Some(end) = rest.find("-->") else {
            return Err(PeerTranscodeError::InvalidInput(
                "Malformed Jellyfin encoding.xml (unterminated XML comment)".to_string(),
            ));
        };
        cursor = &rest[end + 3..];
    }
    stripped.push_str(cursor);

    let open_marker = "<TranscodingTempPath";
    let mut search_from = 0usize;
    let after_name = loop {
        let Some(rel_start) = stripped[search_from..].find(open_marker) else {
            return Ok(None);
        };
        let after_pos = search_from + rel_start + open_marker.len();
        let candidate = &stripped[after_pos..];
        // Next character must end the tag name (`>`, `/`, or XML whitespace).
        let Some(first_ch) = candidate.chars().next() else {
            return Err(PeerTranscodeError::InvalidInput(
                "Malformed <TranscodingTempPath> tag in encoding.xml".to_string(),
            ));
        };
        if matches!(first_ch, '>' | '/' | ' ' | '\t' | '\r' | '\n') {
            break candidate;
        }
        // Prefix match on a longer tag name such as `<TranscodingTempPathFoo>`; keep scanning.
        search_from = after_pos;
    };
    let Some(gt_pos) = after_name.find('>') else {
        return Err(PeerTranscodeError::InvalidInput(
            "Malformed <TranscodingTempPath> tag in encoding.xml".to_string(),
        ));
    };
    let tag_head = &after_name[..gt_pos];
    if tag_head.trim_end().ends_with('/') {
        // Self-closing tag such as `<TranscodingTempPath />`
        return Ok(None);
    }
    let body_start = &after_name[gt_pos + 1..];
    let Some(close_pos) = body_start.find("</TranscodingTempPath>") else {
        return Err(PeerTranscodeError::InvalidInput(
            "Unterminated <TranscodingTempPath> element in encoding.xml".to_string(),
        ));
    };
    let raw_inner = &body_start[..close_pos];
    if raw_inner.contains('<') {
        return Err(PeerTranscodeError::InvalidInput(
            "Unexpected nested markup inside <TranscodingTempPath> in encoding.xml".to_string(),
        ));
    }
    let decoded = raw_inner
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'");
    let trimmed = decoded.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    let normalized = if trimmed.len() > 1 {
        trimmed.trim_end_matches('/')
    } else {
        trimmed
    };
    let valid = validate_canonical_path_syntax(normalized, false)?;
    Ok(Some(valid))
}

/// Parses a dotenv-style file (like `/etc/silo/silo.env`), returning the last non-empty value
/// assigned to `key` (ignoring comments, optional `export ` prefix, and surrounding quotes).
fn parse_env_file_value(text: &str, key: &str) -> Option<String> {
    let mut found: Option<String> = None;
    for raw_line in text.lines() {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let body = trimmed
            .strip_prefix("export")
            .and_then(|rest| {
                if rest.starts_with(char::is_whitespace) {
                    Some(rest.trim_start())
                } else {
                    None
                }
            })
            .unwrap_or(trimmed);
        let Some((lhs, rhs)) = body.split_once('=') else {
            continue;
        };
        if lhs.trim() != key {
            continue;
        }
        let val_trimmed = rhs.trim();
        let unquoted = if (val_trimmed.starts_with('"')
            && val_trimmed.ends_with('"')
            && val_trimmed.len() >= 2)
            || (val_trimmed.starts_with('\'')
                && val_trimmed.ends_with('\'')
                && val_trimmed.len() >= 2)
        {
            val_trimmed[1..val_trimmed.len() - 1].trim()
        } else {
            val_trimmed
        };
        if unquoted.is_empty() {
            found = None;
        } else {
            found = Some(unquoted.to_string());
        }
    }
    found
}

fn render_tmpfiles_conf() -> String {
    format!(
        "{PEER_MANAGED_HEADER}\nd {DEFAULT_DISPATCHER_RUNTIME_DIR} 0750 aetherflow {TRANSCODE_ACCESS_GROUP} -\n"
    )
}

fn render_silo_tmpfiles_conf(silo_tmp_dir: &str) -> String {
    let desc = TranscodeAppId::Silo.descriptor();
    format!(
        "{PEER_MANAGED_HEADER}\nd {silo_tmp_dir} 0750 {} {} -\n",
        desc.service_user, desc.service_group
    )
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

fn render_jellyfin_transcode_dropin(transcode_env_path: &str, ffmpeg_env_path: &str) -> String {
    let escaped_env = escape_systemd_specifiers(transcode_env_path);
    let escaped_ffmpeg_env = escape_systemd_specifiers(ffmpeg_env_path);
    // Later `EnvironmentFile=` entries win, and drop-in entries load after the packaged unit's
    // `EnvironmentFile=/etc/default/jellyfin`, so the ffmpeg env file must stay last.
    format!(
        "{PEER_MANAGED_HEADER}\n\
         [Service]\n\
         SupplementaryGroups={TRANSCODE_ACCESS_GROUP}\n\
         EnvironmentFile=-{escaped_env}\n\
         EnvironmentFile=-{escaped_ffmpeg_env}\n\
         Environment=JELLYFIN_FFMPEG={DEFAULT_TRANSCODE_SHIM_PATH}\n\
         Environment=TMPDIR={DEFAULT_JELLYFIN_TMP_DIR}\n"
    )
}

fn render_jellyfin_ffmpeg_env_file(shim_path: &str) -> String {
    format!(
        "{PEER_MANAGED_HEADER}\n\
         # Replaces the stock --ffmpeg option from /etc/default/jellyfin with the AetherFlow shim.\n\
         JELLYFIN_FFMPEG_OPT=--ffmpeg={shim_path}\n"
    )
}

fn render_silo_transcode_dropin(
    transcode_env_path: &str,
    ffmpeg_env_path: &str,
    silo_tmp_dir: &str,
) -> String {
    let escaped_env = escape_systemd_specifiers(transcode_env_path);
    let escaped_ffmpeg_env = escape_systemd_specifiers(ffmpeg_env_path);
    let rw_dispatcher = format_systemd_rw_path_token(DEFAULT_DISPATCHER_RUNTIME_DIR);
    let rw_tmp = format_systemd_rw_path_token(silo_tmp_dir);
    // Later `EnvironmentFile=` entries win over the base unit's `EnvironmentFile=/etc/silo/silo.env`,
    // and Silo loads `--env` via `godotenv.Load` (which never overwrites existing process env vars).
    format!(
        "{PEER_MANAGED_HEADER}\n\
         [Service]\n\
         SupplementaryGroups={TRANSCODE_ACCESS_GROUP}\n\
         ReadWritePaths={rw_dispatcher} {rw_tmp}\n\
         EnvironmentFile=-{escaped_env}\n\
         EnvironmentFile=-{escaped_ffmpeg_env}\n"
    )
}

fn render_silo_ffmpeg_env_file(shim_path: &str, silo_tmp_dir: &str) -> String {
    let desc = TranscodeAppId::Silo.descriptor();
    format!(
        "{PEER_MANAGED_HEADER}\n\
         # Overrides {env_var} from /etc/silo/silo.env and routes Silo temp files to shared storage.\n\
         {env_var}={shim_path}\n\
         TMPDIR={silo_tmp_dir}\n",
        env_var = desc.ffmpeg_env_var
    )
}

/// Returns the ffmpeg path a running Jellyfin process uses: the last `--ffmpeg` argument on its
/// command line, else its `JELLYFIN_FFMPEG` environment variable.
fn effective_jellyfin_ffmpeg(cmdline: &[u8], environ: Option<&[u8]>) -> Option<String> {
    let mut from_args = None;
    let mut args = cmdline
        .split(|b| *b == 0)
        .filter(|arg| !arg.is_empty())
        .skip(1);
    while let Some(arg) = args.next() {
        if let Some(value) = arg.strip_prefix(b"--ffmpeg=") {
            from_args = Some(value.to_vec());
        } else if arg == b"--ffmpeg" {
            from_args = args.next().map(<[u8]>::to_vec);
        }
    }
    if let Some(value) = from_args {
        return Some(String::from_utf8_lossy(&value).into_owned());
    }
    environ?
        .split(|b| *b == 0)
        .filter_map(|entry| entry.strip_prefix(b"JELLYFIN_FFMPEG="))
        .next_back()
        .filter(|value| !value.is_empty())
        .map(|value| String::from_utf8_lossy(value).into_owned())
}

/// Returns the effective `SILO_FFMPEG_PATH` value from a running Silo process's `/proc/<pid>/environ`.
fn effective_silo_ffmpeg(environ: Option<&[u8]>) -> Option<String> {
    environ?
        .split(|b| *b == 0)
        .filter_map(|entry| entry.strip_prefix(b"SILO_FFMPEG_PATH="))
        .next_back()
        .map(|value| String::from_utf8_lossy(value).trim().to_string())
        .filter(|value| !value.is_empty())
}

/// Returns `true` when a systemd unit or drop-in file grants the `af-transcode` group via either
/// `Group=af-transcode` or `SupplementaryGroups=... af-transcode ...`.
fn systemd_unit_has_transcode_group(text: &str) -> bool {
    for raw_line in text.lines() {
        let trimmed = raw_line.trim();
        if let Some(val) = trimmed.strip_prefix("Group=") {
            if val.trim() == TRANSCODE_ACCESS_GROUP {
                return true;
            }
        } else if let Some(val) = trimmed.strip_prefix("SupplementaryGroups=") {
            if val
                .split_whitespace()
                .any(|tok| tok == TRANSCODE_ACCESS_GROUP)
            {
                return true;
            }
        }
    }
    false
}

/// Returns true when `uid` with group set `gids` may use permission class bits `want`
/// (`0o1` execute/search, `0o4` read) on an inode with `mode`, `owner`, and `group`.
fn mode_grants_any_gid(
    mode: u32,
    owner: u32,
    group: u32,
    uid: u32,
    gids: &[u32],
    want: u32,
) -> bool {
    let class_bits = if owner == uid {
        (mode >> 6) & 0o7
    } else if gids.contains(&group) {
        (mode >> 3) & 0o7
    } else {
        mode & 0o7
    };
    class_bits & want == want
}

/// Returns true when `uid`/`gid` may use permission class bits `want` (`0o1` execute/search,
/// `0o4` read) on an inode with `mode`, `owner`, and `group`. Supplementary groups are ignored,
/// so a `true` result never overstates access.
fn mode_grants(mode: u32, owner: u32, group: u32, uid: u32, gid: u32, want: u32) -> bool {
    mode_grants_any_gid(mode, owner, group, uid, &[gid], want)
}

fn read_transcode_env_real_ffmpeg_from(path: &Path) -> Option<String> {
    let dir = ReceiptDirectory::open_existing(path.parent()?).ok()??;
    let bytes = dir
        .read_regular_bounded(path.file_name()?, MAX_MANAGED_FILE_BYTES)
        .ok()??;
    std::str::from_utf8(&bytes)
        .ok()?
        .lines()
        .filter_map(|line| line.trim().strip_prefix("AF_TRANSCODE_REAL_FFMPEG="))
        .next_back()
        .map(|value| {
            value
                .trim()
                .trim_matches(|c| c == '"' || c == '\'')
                .to_string()
        })
        .filter(|value| value.starts_with('/') && !value.contains('\0'))
}

fn parse_managed_transcode_env_file_path(text: &str, ffmpeg_env_logical: &str) -> Option<String> {
    for raw_line in text.lines() {
        let trimmed = raw_line.trim();
        let Some(rest) = trimmed.strip_prefix("EnvironmentFile=") else {
            continue;
        };
        let raw_path = rest.trim().strip_prefix('-').unwrap_or(rest.trim()).trim();
        let unescaped = unescape_systemd_specifiers(raw_path);
        if unescaped.is_empty()
            || !unescaped.starts_with('/')
            || unescaped == ffmpeg_env_logical
            || unescaped.ends_with(&format!("/{APP_FFMPEG_ENV_NAME}"))
            || unescaped
                .chars()
                .any(|c| c.is_control() || c.is_whitespace())
            || Path::new(&unescaped)
                .components()
                .any(|c| matches!(c, Component::ParentDir | Component::Prefix(_)))
        {
            continue;
        }
        return Some(unescaped);
    }
    None
}

fn render_worker_service_unit(
    binary_path: &Path,
    transcode_env_path: &str,
    worker_user: &str,
    include_jellyfin_group: bool,
) -> Result<String, PeerTranscodeError> {
    let bin_str = binary_path.to_string_lossy();
    if bin_str.is_empty() || bin_str.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err(PeerTranscodeError::InvalidInput(
            "Transcode binary path must not be empty or contain whitespace or control characters"
                .to_string(),
        ));
    }
    if transcode_env_path.is_empty()
        || transcode_env_path
            .chars()
            .any(|c| c.is_control() || c.is_whitespace())
    {
        return Err(PeerTranscodeError::InvalidInput(
            "Transcode environment file path must not be empty or contain whitespace or control characters"
                .to_string(),
        ));
    }
    if worker_user.is_empty()
        || worker_user
            .chars()
            .any(|c| c.is_control() || c.is_whitespace())
    {
        return Err(PeerTranscodeError::InvalidInput(
            "Worker service user must not be empty or contain whitespace or control characters"
                .to_string(),
        ));
    }
    let escaped_bin = escape_systemd_specifiers(&bin_str);
    let escaped_env = escape_systemd_specifiers(transcode_env_path);
    let supplementary_groups = if include_jellyfin_group {
        format!("render video {TRANSCODE_ACCESS_GROUP} jellyfin")
    } else {
        format!("render video {TRANSCODE_ACCESS_GROUP}")
    };
    let mut rw_paths = vec![format!("-{DEFAULT_WORKER_RUNTIME_DIR}")];
    for desc in descriptors() {
        rw_paths.push(format!("-{}", desc.cache_root));
    }
    let rw_paths_line = rw_paths.join(" ");
    // Primary Group=af-transcode ensures systemd's RuntimeDirectory (/run/aetherflow-transcode-worker,
    // 0750) and worker.sock (0660) are group-owned by af-transcode so aetherflow-api only needs
    // SupplementaryGroups=af-transcode (never jellyfin). When User=jellyfin, keeping jellyfin in
    // SupplementaryGroups preserves access to any local jellyfin-group media directories.
    // Base ReadWritePaths includes all registered app cache roots (with `-` prefix so missing
    // dirs on hosts without an app are ignored by systemd) for upgrade safety across in-place
    // self-updates before 30-aetherflow-transcode-paths.conf is re-synced.
    Ok(format!(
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
    ))
}

fn render_worker_transcode_paths_dropin(
    rw_paths: &BTreeSet<String>,
    transcode_mount_paths: &BTreeSet<String>,
) -> String {
    let tokens: Vec<String> = rw_paths
        .iter()
        .map(|p| format_systemd_rw_path_token(p))
        .collect();
    let mut cwd_roots: BTreeSet<String> = descriptors()
        .map(|desc| desc.cache_root.to_string())
        .collect();
    for path in transcode_mount_paths {
        cwd_roots.insert(path.clone());
    }
    let cwd_roots_joined = cwd_roots.into_iter().collect::<Vec<_>>().join(":");
    let escaped_cwd_roots = escape_systemd_specifiers(&cwd_roots_joined);
    let cwd_env_line = if escaped_cwd_roots.contains(' ') || escaped_cwd_roots.contains('\t') {
        format!("Environment=\"{WORKER_ALLOWED_CWD_ROOTS_ENV_VAR}={escaped_cwd_roots}\"")
    } else {
        format!("Environment={WORKER_ALLOWED_CWD_ROOTS_ENV_VAR}={escaped_cwd_roots}")
    };
    format!(
        "{PEER_MANAGED_HEADER}\n\
         [Service]\n\
         ReadWritePaths={}\n\
         {cwd_env_line}\n",
        tokens.join(" ")
    )
}

fn validate_transcode_export_entries(
    entries: &[TranscodeExportEntry],
) -> Result<Vec<TranscodeExportEntry>, PeerTranscodeError> {
    if entries.is_empty() {
        return Err(PeerTranscodeError::InvalidInput(
            "At least one transcode export entry is required".to_string(),
        ));
    }
    if entries.len() > MAX_TRANSCODE_PATHS {
        return Err(PeerTranscodeError::InvalidInput(format!(
            "Too many transcode directory paths (maximum {MAX_TRANSCODE_PATHS})"
        )));
    }
    let mut seen = HashSet::with_capacity(entries.len());
    let mut validated = Vec::with_capacity(entries.len());
    for entry in entries {
        if entry.uid == 0 || entry.gid == 0 {
            return Err(PeerTranscodeError::InvalidInput(format!(
                "Transcode NFS exports require non-root uid and gid for every entry (got uid={}, gid={})",
                entry.uid, entry.gid
            )));
        }
        let canonical = validate_canonical_path_syntax(&entry.path, false)?;
        let _ = derive_systemd_mount_unit(&canonical)?;
        if !seen.insert(canonical.clone()) {
            return Err(PeerTranscodeError::InvalidInput(format!(
                "Duplicate transcode directory path '{canonical}'"
            )));
        }
        validated.push(TranscodeExportEntry {
            path: canonical,
            uid: entry.uid,
            gid: entry.gid,
        });
    }
    validated.sort_by(|a, b| {
        let depth_a = a.path.bytes().filter(|&c| c == b'/').count();
        let depth_b = b.path.bytes().filter(|&c| c == b'/').count();
        depth_a.cmp(&depth_b).then_with(|| a.path.cmp(&b.path))
    });
    Ok(validated)
}

fn render_app_transcode_exports_file(
    tunnel_ip: IpAddr,
    entries: &[TranscodeExportEntry],
) -> String {
    let mut out = format!("{PEER_MANAGED_HEADER}\n");
    for entry in entries {
        let path_token = if entry.path.contains(' ') {
            format!("\"{}\"", entry.path)
        } else {
            entry.path.clone()
        };
        out.push_str(&format!(
            "{path_token} {tunnel_ip}(rw,all_squash,anonuid={},anongid={},secure,no_subtree_check)\n",
            entry.uid, entry.gid
        ));
    }
    out
}

fn traverse_marker_file_name(app: TranscodeAppId) -> String {
    format!("traverse-ox-{}.marker", app.as_str())
}

fn render_traverse_marker_file(app: TranscodeAppId, path: &str) -> String {
    format!(
        "{PEER_MANAGED_HEADER}\n\
         app={}\n\
         path={path}\n\
         added_mode=0001\n",
        app.as_str()
    )
}

fn render_transcode_nfs_mount_unit(link_id: &str, tunnel_ip: IpAddr, path: &str) -> String {
    let what = match tunnel_ip {
        IpAddr::V4(v4) => format!("{v4}:{path}"),
        IpAddr::V6(v6) => format!("[{v6}]:{path}"),
    };
    let options = format!(
        "vers=4.2,soft,timeo=100,retrans=2,rw,_netdev,nosuid,nodev,x-systemd.requires={PEER_WG_SERVICE_UNIT}"
    );
    let desc_path = escape_systemd_specifiers(path);
    let what_escaped = escape_systemd_specifiers(&what);
    let where_escaped = escape_systemd_specifiers(path);
    format!(
        "{PEER_MANAGED_HEADER}\n\
         # AetherFlow-Peer-Link: {link_id}\n\
         {TRANSCODE_MOUNT_PURPOSE_HEADER}\n\
         [Unit]\n\
         Description=AetherFlow Peer Transcode NFS Mount ({desc_path})\n\
         Requires={PEER_WG_SERVICE_UNIT}\n\
         After={PEER_WG_SERVICE_UNIT}\n\
         After=network-online.target\n\
         Wants=network-online.target\n\
         PartOf={PEER_WG_SERVICE_UNIT}\n\
         \n\
         [Mount]\n\
         What={what_escaped}\n\
         Where={where_escaped}\n\
         Type=nfs4\n\
         Options={options}\n\
         DirectoryMode=0755\n\
         TimeoutSec=30\n\
         ForceUnmount=yes\n\
         \n\
         [Install]\n\
         WantedBy=multi-user.target\n"
    )
}

fn render_bind_media_mount_unit(
    from: &str,
    to: &str,
    writable: bool,
    backing_mount_unit: Option<&str>,
) -> String {
    let rw_mode = if writable { "rw" } else { "ro" };
    let options = format!("bind,{rw_mode},nosuid,nodev");
    let desc_path = escape_systemd_specifiers(to);
    let what_escaped = escape_systemd_specifiers(from);
    let where_escaped = escape_systemd_specifiers(to);
    let backing_deps = match backing_mount_unit {
        Some(unit) => format!("BindsTo={unit}\nAfter={unit}\n"),
        None => String::new(),
    };
    format!(
        "{PEER_MANAGED_HEADER}\n\
         {TRANSCODE_BIND_PURPOSE_HEADER}\n\
         [Unit]\n\
         Description=AetherFlow Peer Transcode Bind Mount ({desc_path})\n\
         After=local-fs.target\n\
         {backing_deps}\
         \n\
         [Mount]\n\
         What={what_escaped}\n\
         Where={where_escaped}\n\
         Type=none\n\
         Options={options}\n\
         DirectoryMode=0755\n\
         TimeoutSec=15\n\
         \n\
         [Install]\n\
         WantedBy=multi-user.target\n"
    )
}

// ─────────────────────────────────────────────────────────────────────────────
// Binary Validation & Low-Level Unix Helpers
// ─────────────────────────────────────────────────────────────────────────────

fn running_as_root() -> bool {
    unsafe { libc::geteuid() == 0 }
}

/// Validates that `path` is a clean absolute path to a regular, non-symlink executable binary
/// that is NOT world-writable.
pub(crate) fn validate_transcode_binary_file(path: &Path) -> Result<(), PeerTranscodeError> {
    let raw = path.to_string_lossy();
    if raw.is_empty()
        || !path.is_absolute()
        || raw.chars().any(char::is_control)
        || path
            .components()
            .any(|c| matches!(c, Component::ParentDir | Component::Prefix(_)))
    {
        return Err(PeerTranscodeError::InvalidInput(format!(
            "Invalid af-transcode binary path '{}'",
            path.display()
        )));
    }
    let meta = fs::symlink_metadata(path).map_err(|err| {
        if err.kind() == std::io::ErrorKind::NotFound {
            PeerTranscodeError::NotFound(format!(
                "af-transcode binary not found at '{}'",
                path.display()
            ))
        } else {
            PeerTranscodeError::InvalidInput(format!(
                "Cannot inspect af-transcode binary '{}': {err}",
                path.display()
            ))
        }
    })?;
    if meta.file_type().is_symlink() {
        return Err(PeerTranscodeError::InvalidInput(format!(
            "Refusing symlinked af-transcode binary '{}'",
            path.display()
        )));
    }
    if !meta.file_type().is_file() {
        return Err(PeerTranscodeError::InvalidInput(format!(
            "af-transcode binary '{}' is not a regular file",
            path.display()
        )));
    }
    let mode = meta.permissions().mode();
    if mode & 0o111 == 0 {
        return Err(PeerTranscodeError::InvalidInput(format!(
            "af-transcode binary '{}' is not executable (mode {:04o})",
            path.display(),
            mode & 0o7777
        )));
    }
    if mode & 0o002 != 0 {
        return Err(PeerTranscodeError::InvalidInput(format!(
            "Refusing world-writable af-transcode binary '{}' (mode {:04o})",
            path.display(),
            mode & 0o7777
        )));
    }
    Ok(())
}

pub(crate) fn is_valid_transcode_binary(path: &Path) -> bool {
    validate_transcode_binary_file(path).is_ok()
}

fn validate_real_ffprobe_file(disk_path: &Path, shim_dir: &Path) -> Result<(), PeerTranscodeError> {
    let raw = disk_path.to_string_lossy();
    if raw.is_empty()
        || !disk_path.is_absolute()
        || raw.chars().any(char::is_control)
        || disk_path
            .components()
            .any(|c| matches!(c, Component::ParentDir | Component::Prefix(_)))
    {
        return Err(PeerTranscodeError::InvalidInput(format!(
            "Invalid real ffprobe path '{}'",
            disk_path.display()
        )));
    }
    let meta = fs::metadata(disk_path).map_err(|err| {
        if err.kind() == std::io::ErrorKind::NotFound {
            PeerTranscodeError::NotFound(format!(
                "Real ffprobe binary not found at '{}'",
                disk_path.display()
            ))
        } else {
            PeerTranscodeError::InvalidInput(format!(
                "Cannot inspect real ffprobe binary '{}': {err}",
                disk_path.display()
            ))
        }
    })?;
    if !meta.is_file() {
        return Err(PeerTranscodeError::InvalidInput(format!(
            "Real ffprobe path '{}' is not a regular file",
            disk_path.display()
        )));
    }
    let mode = meta.permissions().mode();
    if mode & 0o111 == 0 {
        return Err(PeerTranscodeError::InvalidInput(format!(
            "Real ffprobe '{}' is not executable",
            disk_path.display()
        )));
    }
    if mode & 0o002 != 0 {
        return Err(PeerTranscodeError::InvalidInput(format!(
            "Refusing world-writable real ffprobe '{}'",
            disk_path.display()
        )));
    }
    if let (Ok(canon_probe), Ok(canon_shim)) =
        (fs::canonicalize(disk_path), fs::canonicalize(shim_dir))
    {
        if canon_probe.starts_with(&canon_shim) {
            return Err(PeerTranscodeError::InvalidInput(format!(
                "Refusing recursive ffprobe symlink target '{}' inside shim directory",
                disk_path.display()
            )));
        }
    }
    Ok(())
}

fn lookup_passwd_uid_gid_reentrant(username: &str) -> Option<(u32, u32)> {
    let c_user = CString::new(username).ok()?;
    let mut buf_len = 1024usize;
    const MAX_BUF_LEN: usize = 16 * 1024;
    while buf_len <= MAX_BUF_LEN {
        let mut pwd: libc::passwd = unsafe { std::mem::zeroed() };
        let mut res: *mut libc::passwd = std::ptr::null_mut();
        let mut buf = vec![0 as libc::c_char; buf_len];
        let rc = unsafe {
            libc::getpwnam_r(
                c_user.as_ptr(),
                &mut pwd,
                buf.as_mut_ptr(),
                buf.len(),
                &mut res,
            )
        };
        if rc == 0 {
            if res.is_null() {
                return None;
            }
            return Some((pwd.pw_uid as u32, pwd.pw_gid as u32));
        }
        if rc == libc::ERANGE {
            buf_len *= 2;
            continue;
        }
        return None;
    }
    None
}

fn enforce_root_ownership_and_mode(file: &File, mode: u32) -> std::io::Result<()> {
    if running_as_root() {
        let meta = file.metadata()?;
        if (meta.uid() != 0 || meta.gid() != 0)
            && unsafe { libc::fchown(file.as_raw_fd(), 0, 0) } != 0
        {
            return Err(std::io::Error::last_os_error());
        }
    }
    if unsafe { libc::fchmod(file.as_raw_fd(), mode as libc::mode_t) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

fn managed_header_matches(bytes: &[u8]) -> bool {
    is_peer_transcode_managed_bytes(bytes)
}

fn sha256_of_file(file: &mut File, max_bytes: u64) -> std::io::Result<([u8; 32], u64)> {
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    let mut total: u64 = 0;
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        total = total.saturating_add(n as u64);
        if total > max_bytes {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "binary exceeds maximum permitted size",
            ));
        }
        hasher.update(&buf[..n]);
    }
    let digest: [u8; 32] = hasher.finalize().into();
    Ok((digest, total))
}

fn readlink_at(dir: &File, name: &OsStr) -> std::io::Result<OsString> {
    let name_c = c_name(name)?;
    let mut buf = vec![0u8; MAX_PATH_BYTES + 1];
    let len = unsafe {
        libc::readlinkat(
            dir.as_raw_fd(),
            name_c.as_ptr(),
            buf.as_mut_ptr() as *mut libc::c_char,
            buf.len(),
        )
    };
    if len < 0 {
        return Err(std::io::Error::last_os_error());
    }
    let len = len as usize;
    if len >= buf.len() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "symlink target exceeds maximum length",
        ));
    }
    buf.truncate(len);
    Ok(OsStr::from_bytes(&buf).to_os_string())
}

fn strings(args: &[&str]) -> Vec<String> {
    args.iter().map(|s| (*s).to_string()).collect()
}

fn map_directory_open_error(display_path: &str, err: std::io::Error) -> PeerTranscodeError {
    if err.kind() == std::io::ErrorKind::NotFound {
        return PeerTranscodeError::NotFound(format!("Directory '{display_path}' does not exist"));
    }
    if matches!(err.raw_os_error(), Some(libc::ELOOP) | Some(libc::ENOTDIR))
        || err.kind() == std::io::ErrorKind::InvalidInput
    {
        return PeerTranscodeError::InvalidInput(format!(
            "Refusing symlink or non-directory path '{display_path}': {err}"
        ));
    }
    PeerTranscodeError::Runtime(format!(
        "Cannot safely open directory '{display_path}': {err}"
    ))
}

// ─────────────────────────────────────────────────────────────────────────────
// Confined Advisory Locking
// ─────────────────────────────────────────────────────────────────────────────

struct ConfinedLockGuard {
    _dir: ReceiptDirectory,
    file: File,
}

impl Drop for ConfinedLockGuard {
    fn drop(&mut self) {
        let _ = self.file.unlock();
    }
}

fn validate_lock_file_metadata(
    file: &File,
    lock_name: &str,
    expected_uid: Option<u32>,
) -> Result<(), PeerTranscodeError> {
    let meta = file.metadata().map_err(|err| {
        PeerTranscodeError::Runtime(format!(
            "Cannot stat peer transcode lock {lock_name}: {err}"
        ))
    })?;
    if !meta.is_file() || meta.nlink() != 1 {
        return Err(PeerTranscodeError::Runtime(format!(
            "Refusing non-regular or hard-linked peer transcode lock {lock_name}"
        )));
    }
    if let Some(uid) = expected_uid {
        if meta.uid() != uid || meta.gid() != 0 {
            return Err(PeerTranscodeError::Runtime(format!(
                "Refusing peer transcode lock {lock_name} not owned by expected uid {uid}:0"
            )));
        }
    }
    let perm = meta.mode() & 0o7777;
    if perm != 0o600 {
        return Err(PeerTranscodeError::Runtime(format!(
            "Refusing peer transcode lock {lock_name} with non-strict mode {perm:04o} (expected 0600)"
        )));
    }
    Ok(())
}

async fn poll_flock_until(
    file: &File,
    lock_op: libc::c_int,
    deadline: Instant,
    busy_message: &str,
) -> Result<(), PeerTranscodeError> {
    loop {
        let rc = unsafe { libc::flock(file.as_raw_fd(), lock_op | libc::LOCK_NB) };
        if rc == 0 {
            return Ok(());
        }
        let err = std::io::Error::last_os_error();
        if err.kind() == std::io::ErrorKind::WouldBlock
            || err.raw_os_error() == Some(libc::EWOULDBLOCK)
        {
            let now = Instant::now();
            if now >= deadline {
                return Err(PeerTranscodeError::Busy(busy_message.to_string()));
            }
            let remaining = deadline.saturating_duration_since(now);
            tokio::time::sleep(Duration::from_millis(15).min(remaining)).await;
            continue;
        }
        return Err(PeerTranscodeError::Runtime(format!(
            "Failed acquiring peer transcode advisory lock: {err}"
        )));
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// PeerTranscodePathsConfig & PeerTranscodeManager
// ─────────────────────────────────────────────────────────────────────────────

/// The `/proc/<pid>` files the manager reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ProcFile {
    Cgroup,
    Cmdline,
    Environ,
    Stat,
    Status,
}

impl ProcFile {
    fn file_name(self) -> &'static OsStr {
        OsStr::new(match self {
            Self::Cgroup => "cgroup",
            Self::Cmdline => "cmdline",
            Self::Environ => "environ",
            Self::Stat => "stat",
            Self::Status => "status",
        })
    }
}

/// Whether `name` exists in the held directory. A symlinked unit counts when its target exists,
/// as it does for systemd.
fn directory_contains(dir: &ReceiptDirectory, name: &str) -> bool {
    c_name(OsStr::new(name)).is_ok_and(|name| unsafe {
        libc::faccessat(dir.file().as_raw_fd(), name.as_ptr(), libc::F_OK, 0) == 0
    })
}

/// Injectable filesystem & identity configuration for [`PeerTranscodeManager`].
#[derive(Debug, Clone)]
pub struct PeerTranscodePathsConfig {
    pub fs_root: Option<PathBuf>,
    pub shim_dir: PathBuf,
    pub jellyfin_encoding_xml: PathBuf,
    pub jellyfin_tmp_dir: PathBuf,
    pub jellyfin_cache_dir: PathBuf,
    pub silo_env_file: PathBuf,
    pub silo_tmp_dir: PathBuf,
    pub silo_cache_dir: PathBuf,
    pub transcode_marker_dir: PathBuf,
    pub dispatcher_runtime_dir: PathBuf,
    pub worker_runtime_dir: PathBuf,
    pub tmpfiles_dir: PathBuf,
    pub systemd_dir: PathBuf,
    pub exports_dir: PathBuf,
    pub state_dir: PathBuf,
    pub transcode_env_file: PathBuf,
    pub legacy_transcode_env_file: PathBuf,
    pub proc_dir: PathBuf,
    pub cgroup_root: PathBuf,
    pub extra_bind_media_roots: Vec<PathBuf>,
    pub transcode_bin_override: Option<PathBuf>,
    pub real_ffprobe_override: Option<PathBuf>,
    pub tunnel_cidr: String,
    pub jellyfin_identity_override: Option<(u32, u32)>,
    pub silo_identity_override: Option<(u32, u32)>,
    pub aetherflow_identity_override: Option<(u32, u32)>,
    pub transcode_group_gid_override: Option<u32>,
    pub transcode_worker_user_override: Option<(u32, u32)>,
    pub expected_uid: Option<u32>,
    pub command_timeout: Duration,
    pub mount_command_timeout: Duration,
    pub lock_timeout: Duration,
    /// How long enable waits for the restarted app process to appear before failing.
    pub jellyfin_verify_timeout: Duration,
}

impl Default for PeerTranscodePathsConfig {
    fn default() -> Self {
        Self {
            fs_root: None,
            shim_dir: PathBuf::from(DEFAULT_TRANSCODE_SHIM_DIR),
            jellyfin_encoding_xml: PathBuf::from(DEFAULT_JELLYFIN_ENCODING_XML),
            jellyfin_tmp_dir: PathBuf::from(DEFAULT_JELLYFIN_TMP_DIR),
            jellyfin_cache_dir: PathBuf::from(DEFAULT_JELLYFIN_CACHE_DIR),
            silo_env_file: PathBuf::from(DEFAULT_SILO_ENV_FILE),
            silo_tmp_dir: PathBuf::from(DEFAULT_SILO_TMP_DIR),
            silo_cache_dir: PathBuf::from(DEFAULT_SILO_CACHE_DIR),
            transcode_marker_dir: PathBuf::from(DEFAULT_TRANSCODE_MARKER_DIR),
            dispatcher_runtime_dir: PathBuf::from(DEFAULT_DISPATCHER_RUNTIME_DIR),
            worker_runtime_dir: PathBuf::from(DEFAULT_WORKER_RUNTIME_DIR),
            tmpfiles_dir: PathBuf::from(DEFAULT_TMPFILES_DIR),
            systemd_dir: PathBuf::from(DEFAULT_PEER_SYSTEMD_DIR),
            exports_dir: PathBuf::from(DEFAULT_PEER_EXPORTS_DIR),
            state_dir: PathBuf::from(DEFAULT_PEER_STATE_DIR),
            transcode_env_file: PathBuf::from(DEFAULT_TRANSCODE_ENV_FILE),
            legacy_transcode_env_file: PathBuf::from(LEGACY_TRANSCODE_ENV_FILE),
            proc_dir: PathBuf::from("/proc"),
            cgroup_root: PathBuf::from("/sys/fs/cgroup"),
            extra_bind_media_roots: Vec::new(),
            transcode_bin_override: None,
            real_ffprobe_override: None,
            tunnel_cidr: DEFAULT_PEER_TUNNEL_CIDR.to_string(),
            jellyfin_identity_override: None,
            silo_identity_override: None,
            aetherflow_identity_override: None,
            transcode_group_gid_override: None,
            transcode_worker_user_override: None,
            expected_uid: running_as_root().then_some(0),
            command_timeout: COMMAND_TIMEOUT,
            mount_command_timeout: MOUNT_COMMAND_TIMEOUT,
            lock_timeout: TRANSCODE_LOCK_TIMEOUT,
            jellyfin_verify_timeout: JELLYFIN_VERIFY_TIMEOUT,
        }
    }
}

impl PeerTranscodePathsConfig {
    /// Builds production configuration reading `AF_PEER_TUNNEL_CIDR` with zero host I/O.
    pub fn from_env() -> Result<Self, PeerTranscodeError> {
        let cidr_raw = env::var("AF_PEER_TUNNEL_CIDR")
            .ok()
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty())
            .unwrap_or_else(|| DEFAULT_PEER_TUNNEL_CIDR.to_string());
        let _ = TranscodeTunnelCidr::parse_subnet(&cidr_raw)?;
        Ok(Self {
            tunnel_cidr: cidr_raw,
            ..Self::default()
        })
    }

    /// Builds an isolated configuration rooted at `root` for offline unit/integration tests.
    pub fn isolated(root: impl AsRef<Path>) -> Self {
        let root = root.as_ref().to_path_buf();
        Self {
            fs_root: Some(root.clone()),
            shim_dir: root.join(DEFAULT_TRANSCODE_SHIM_DIR.trim_start_matches('/')),
            jellyfin_encoding_xml: root.join(DEFAULT_JELLYFIN_ENCODING_XML.trim_start_matches('/')),
            jellyfin_tmp_dir: root.join(DEFAULT_JELLYFIN_TMP_DIR.trim_start_matches('/')),
            jellyfin_cache_dir: root.join(DEFAULT_JELLYFIN_CACHE_DIR.trim_start_matches('/')),
            silo_env_file: root.join(DEFAULT_SILO_ENV_FILE.trim_start_matches('/')),
            silo_tmp_dir: root.join(DEFAULT_SILO_TMP_DIR.trim_start_matches('/')),
            silo_cache_dir: root.join(DEFAULT_SILO_CACHE_DIR.trim_start_matches('/')),
            transcode_marker_dir: root.join(DEFAULT_TRANSCODE_MARKER_DIR.trim_start_matches('/')),
            dispatcher_runtime_dir: root
                .join(DEFAULT_DISPATCHER_RUNTIME_DIR.trim_start_matches('/')),
            worker_runtime_dir: root.join(DEFAULT_WORKER_RUNTIME_DIR.trim_start_matches('/')),
            tmpfiles_dir: root.join(DEFAULT_TMPFILES_DIR.trim_start_matches('/')),
            systemd_dir: root.join(DEFAULT_PEER_SYSTEMD_DIR.trim_start_matches('/')),
            exports_dir: root.join(DEFAULT_PEER_EXPORTS_DIR.trim_start_matches('/')),
            state_dir: root.join(DEFAULT_PEER_STATE_DIR.trim_start_matches('/')),
            transcode_env_file: root.join(DEFAULT_TRANSCODE_ENV_FILE.trim_start_matches('/')),
            legacy_transcode_env_file: root.join(LEGACY_TRANSCODE_ENV_FILE.trim_start_matches('/')),
            proc_dir: root.join("proc"),
            cgroup_root: root.join("sys/fs/cgroup"),
            extra_bind_media_roots: Vec::new(),
            transcode_bin_override: None,
            real_ffprobe_override: None,
            tunnel_cidr: DEFAULT_PEER_TUNNEL_CIDR.to_string(),
            jellyfin_identity_override: None,
            silo_identity_override: None,
            aetherflow_identity_override: None,
            transcode_group_gid_override: None,
            transcode_worker_user_override: None,
            expected_uid: running_as_root().then_some(0),
            command_timeout: COMMAND_TIMEOUT,
            mount_command_timeout: MOUNT_COMMAND_TIMEOUT,
            lock_timeout: TRANSCODE_LOCK_TIMEOUT,
            jellyfin_verify_timeout: JELLYFIN_VERIFY_TIMEOUT,
        }
    }

    /// Refuses a configured location that is relative, contains `..`, or holds a NUL byte.
    fn validate_paths(&self) -> Result<(), PeerTranscodeError> {
        let locations = [
            &self.shim_dir,
            &self.jellyfin_encoding_xml,
            &self.jellyfin_tmp_dir,
            &self.jellyfin_cache_dir,
            &self.silo_env_file,
            &self.silo_tmp_dir,
            &self.silo_cache_dir,
            &self.transcode_marker_dir,
            &self.dispatcher_runtime_dir,
            &self.worker_runtime_dir,
            &self.tmpfiles_dir,
            &self.systemd_dir,
            &self.exports_dir,
            &self.state_dir,
            &self.transcode_env_file,
            &self.legacy_transcode_env_file,
            &self.proc_dir,
            &self.cgroup_root,
        ]
        .into_iter()
        .chain(&self.fs_root)
        .chain(&self.extra_bind_media_roots)
        .chain(&self.transcode_bin_override)
        .chain(&self.real_ffprobe_override);
        for path in locations {
            if !path.is_absolute()
                || path.components().any(|part| part == Component::ParentDir)
                || path.as_os_str().as_bytes().contains(&0)
            {
                return Err(PeerTranscodeError::InvalidInput(format!(
                    "Configured transcode path {path:?} must be absolute, without '..' or NUL bytes"
                )));
            }
        }
        Ok(())
    }
}

struct SiloEnvBackup {
    previous_bytes: Vec<u8>,
    uid: u32,
    gid: u32,
    mode: u32,
}

/// Manages privileged Peer Clustering transcode operations.
#[derive(Clone)]
pub struct PeerTranscodeManager {
    config: PeerTranscodePathsConfig,
    tunnel_cidr: TranscodeTunnelCidr,
    runner: Arc<dyn CommandRunner>,
}

impl fmt::Debug for PeerTranscodeManager {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PeerTranscodeManager")
            .field("config", &self.config)
            .field("tunnel_cidr", &self.tunnel_cidr)
            .finish_non_exhaustive()
    }
}

/// Parses the effective GID (`Gid:`) and supplementary GIDs (`Groups:`) from `/proc/<pid>/status`.
/// Returns `None` when the file has no `Groups:` line.
fn parse_proc_status_gids(status_bytes: &[u8]) -> Option<Vec<u32>> {
    let text = String::from_utf8_lossy(status_bytes);
    let mut gids = Vec::new();
    let mut found_groups_line = false;
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("Gid:") {
            let mut fields = rest
                .split_whitespace()
                .filter_map(|tok| tok.parse::<u32>().ok());
            let real_gid = fields.next();
            let eff_gid = fields.next().or(real_gid);
            if let Some(gid) = eff_gid {
                if !gids.contains(&gid) {
                    gids.push(gid);
                }
            }
        } else if let Some(rest) = line.strip_prefix("Groups:") {
            found_groups_line = true;
            for tok in rest.split_whitespace() {
                if let Ok(gid) = tok.parse::<u32>() {
                    if !gids.contains(&gid) {
                        gids.push(gid);
                    }
                }
            }
        }
    }
    found_groups_line.then_some(gids)
}

struct DispatcherTmpfilesSync {
    dir: Option<ReceiptDirectory>,
    previous: Option<Vec<u8>>,
    changed: bool,
}

#[derive(Debug)]
struct AppDiskInspection {
    app: TranscodeAppId,
    installed: bool,
    transcoding_temp_path: String,
    tmp_dir: String,
    cache_dir: String,
    shim_path: String,
    shim_installed: bool,
    dropin_enabled: bool,
    dropin_has_ffmpeg_env: bool,
    dropin_has_tc_group: bool,
    uid: Option<u32>,
    gid: Option<u32>,
    shim_access_issue: Option<String>,
    transcode_env_path: Option<String>,
    transcode_env_access_issue: Option<String>,
}

impl PeerTranscodeManager {
    /// Builds the production manager from operator configuration with zero host probes or mutations.
    pub fn from_env() -> Result<Self, PeerTranscodeError> {
        let config = PeerTranscodePathsConfig::from_env()?;
        Self::with_default_runner(config)
    }

    /// Constructs a manager with custom paths and the default `TokioCommandRunner`.
    pub fn with_default_runner(
        config: PeerTranscodePathsConfig,
    ) -> Result<Self, PeerTranscodeError> {
        Self::new(
            config,
            Arc::new(TokioCommandRunner {
                respect_dry_run_env: false,
            }),
        )
    }

    /// Constructs a manager with injected path config and `CommandRunner` for isolated testing.
    pub fn new(
        config: PeerTranscodePathsConfig,
        runner: Arc<dyn CommandRunner>,
    ) -> Result<Self, PeerTranscodeError> {
        config.validate_paths()?;
        let tunnel_cidr = TranscodeTunnelCidr::parse_subnet(&config.tunnel_cidr)?;
        Ok(Self {
            config,
            tunnel_cidr,
            runner,
        })
    }

    pub fn config(&self) -> &PeerTranscodePathsConfig {
        &self.config
    }

    fn resolve_host_path(&self, canonical_abs: &str) -> PathBuf {
        match &self.config.fs_root {
            Some(root) => root.join(canonical_abs.trim_start_matches('/')),
            None => PathBuf::from(canonical_abs),
        }
    }

    fn logical_path(&self, disk_path: &Path) -> String {
        if let Some(root) = &self.config.fs_root {
            if let Ok(rel) = disk_path.strip_prefix(root) {
                return format!("/{}", rel.to_string_lossy());
            }
        }
        disk_path.to_string_lossy().into_owned()
    }

    fn ancestor_forbidden_bits(&self) -> u32 {
        if self.config.expected_uid.is_some() || self.config.fs_root.is_none() {
            0o6022
        } else {
            // In non-root isolated fixtures, avoid spurious failures when callers use `create_dir_all`
            // under a `0002` umask, while still rejecting SUID/SGID and world-writable directories.
            0o6002
        }
    }

    fn validate_managed_ancestors(&self, path: &Path) -> Result<(), PeerTranscodeError> {
        let anchor = self
            .config
            .fs_root
            .as_deref()
            .unwrap_or_else(|| Path::new("/"));
        let Ok(rel) = path.strip_prefix(anchor) else {
            return Ok(());
        };
        let components: Vec<&OsStr> = rel
            .components()
            .filter_map(|comp| match comp {
                Component::Normal(name) => Some(name),
                _ => None,
            })
            .collect();
        if components.len() <= 1 {
            return Ok(());
        }
        let forbidden = self.ancestor_forbidden_bits();
        let mut cursor = anchor.to_path_buf();
        for name in &components[..components.len() - 1] {
            cursor.push(name);
            let Some(anc_dir) = ReceiptDirectory::open_existing(&cursor).map_err(|err| {
                PeerTranscodeError::Runtime(format!(
                    "Refusing unsafe or inaccessible ancestor directory {}: {err}",
                    cursor.display()
                ))
            })?
            else {
                return Err(PeerTranscodeError::Runtime(format!(
                    "Managed ancestor directory {} disappeared",
                    cursor.display()
                )));
            };
            if let Some(uid) = self.config.expected_uid {
                anc_dir.verify_owners(&[uid]).map_err(|err| {
                    PeerTranscodeError::Runtime(format!(
                        "Ancestor directory {} is not owned by expected uid {uid}: {err}",
                        cursor.display()
                    ))
                })?;
            }
            let meta = anc_dir.file().metadata().map_err(|err| {
                PeerTranscodeError::Runtime(format!(
                    "Cannot stat ancestor directory {}: {err}",
                    cursor.display()
                ))
            })?;
            let perm = meta.mode() & 0o7777;
            if perm & forbidden != 0 {
                return Err(PeerTranscodeError::Runtime(format!(
                    "Refusing overly permissive ancestor directory {} (mode {perm:04o})",
                    cursor.display()
                )));
            }
        }
        Ok(())
    }

    fn validate_system_dir(
        &self,
        path: &Path,
        dir: &ReceiptDirectory,
        forbidden_bits: u32,
    ) -> Result<(), PeerTranscodeError> {
        dir.verify().map_err(|err| {
            PeerTranscodeError::Runtime(format!(
                "Directory verification failed for {}: {err}",
                path.display()
            ))
        })?;
        if let Some(uid) = self.config.expected_uid {
            dir.verify_owners(&[uid]).map_err(|err| {
                PeerTranscodeError::Runtime(format!(
                    "Directory {} is not owned by expected uid {uid}: {err}",
                    path.display()
                ))
            })?;
        }
        self.validate_managed_ancestors(path)?;
        let meta = dir.file().metadata().map_err(|err| {
            PeerTranscodeError::Runtime(format!("Cannot stat directory {}: {err}", path.display()))
        })?;
        if !meta.is_dir() {
            return Err(PeerTranscodeError::Runtime(format!(
                "{} is not a directory",
                path.display()
            )));
        }
        let effective_forbidden =
            if self.config.expected_uid.is_none() && self.config.fs_root.is_some() {
                forbidden_bits & !0o0020
            } else {
                forbidden_bits
            };
        let perm = meta.mode() & 0o7777;
        if perm & effective_forbidden != 0 {
            return Err(PeerTranscodeError::Runtime(format!(
                "Refusing overly permissive directory {} (mode {perm:04o})",
                path.display()
            )));
        }
        Ok(())
    }

    fn open_existing_system_dir(
        &self,
        path: &Path,
        forbidden_bits: u32,
    ) -> Result<Option<ReceiptDirectory>, PeerTranscodeError> {
        let dir = ReceiptDirectory::open_existing(path).map_err(|err| {
            PeerTranscodeError::Runtime(format!(
                "Refusing unsafe or inaccessible directory {}: {err}",
                path.display()
            ))
        })?;
        if let Some(ref directory) = dir {
            self.validate_system_dir(path, directory, forbidden_bits)?;
        }
        Ok(dir)
    }

    fn ensure_system_dir(
        &self,
        path: &Path,
        create_mode: u32,
        forbidden_bits: u32,
    ) -> Result<ReceiptDirectory, PeerTranscodeError> {
        if let Some(existing) = self.open_existing_system_dir(path, forbidden_bits)? {
            return Ok(existing);
        }
        let dir = ReceiptDirectory::open_confined(path, true, create_mode).map_err(|err| {
            PeerTranscodeError::Runtime(format!(
                "Refusing unsafe or inaccessible directory {}: {err}",
                path.display()
            ))
        })?;
        enforce_root_ownership_and_mode(dir.file(), create_mode).map_err(|err| {
            PeerTranscodeError::Runtime(format!(
                "Failed to secure directory {}: {err}",
                path.display()
            ))
        })?;
        self.validate_system_dir(path, &dir, forbidden_bits)?;
        Ok(dir)
    }

    fn open_verified_local_directory(
        &self,
        canonical_abs: &str,
    ) -> Result<ReceiptDirectory, PeerTranscodeError> {
        let resolved = self.resolve_host_path(canonical_abs);
        let Some(dir) = ReceiptDirectory::open_existing(&resolved)
            .map_err(|err| map_directory_open_error(canonical_abs, err))?
        else {
            return Err(PeerTranscodeError::NotFound(format!(
                "Directory '{canonical_abs}' does not exist"
            )));
        };
        let meta = dir.file().metadata().map_err(|err| {
            PeerTranscodeError::Runtime(format!("Cannot stat directory '{canonical_abs}': {err}"))
        })?;
        if !meta.is_dir() {
            return Err(PeerTranscodeError::InvalidInput(format!(
                "Path '{canonical_abs}' is not a directory"
            )));
        }
        Ok(dir)
    }

    /// Verifies that no existing component along `canonical_abs` is a symlink and that if the
    /// target path already exists, it is a real directory.
    fn verify_mountpoint_no_symlinks(&self, canonical_abs: &str) -> Result<(), PeerTranscodeError> {
        let anchor = self
            .config
            .fs_root
            .as_deref()
            .unwrap_or_else(|| Path::new("/"));
        let mut cursor = anchor.to_path_buf();
        for seg in canonical_abs.trim_start_matches('/').split('/') {
            if seg.is_empty() {
                continue;
            }
            cursor.push(seg);
            match fs::symlink_metadata(&cursor) {
                Ok(meta) => {
                    if meta.file_type().is_symlink() {
                        return Err(PeerTranscodeError::InvalidInput(format!(
                            "Refusing symlink along mountpoint path '{canonical_abs}'"
                        )));
                    }
                    if !meta.file_type().is_dir() {
                        return Err(PeerTranscodeError::Conflict(format!(
                            "Refusing non-directory entry along mountpoint path '{canonical_abs}'"
                        )));
                    }
                }
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                    // Remaining components do not exist yet; systemd creates them safely.
                    break;
                }
                Err(err) => {
                    return Err(PeerTranscodeError::Runtime(format!(
                        "Cannot inspect mountpoint path '{canonical_abs}': {err}"
                    )));
                }
            }
        }
        Ok(())
    }

    fn read_managed_file_checked(
        &self,
        dir: &ReceiptDirectory,
        name: &str,
        require_managed_header: bool,
    ) -> Result<Option<Vec<u8>>, PeerTranscodeError> {
        let name_os = OsStr::new(name);
        dir.verify().map_err(|err| {
            PeerTranscodeError::Runtime(format!("Directory verification failed: {err}"))
        })?;
        let mut file = match dir.open_file(name_os, libc::O_RDONLY, 0) {
            Ok(file) => file,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(err) => {
                return Err(PeerTranscodeError::Conflict(format!(
                    "Refusing unsafe or symlinked file '{name}': {err}"
                )));
            }
        };
        let meta = file.metadata().map_err(|err| {
            PeerTranscodeError::Runtime(format!("Cannot stat managed file '{name}': {err}"))
        })?;
        if !meta.is_file() || meta.nlink() != 1 {
            return Err(PeerTranscodeError::Conflict(format!(
                "Refusing non-regular or hard-linked file '{name}'"
            )));
        }
        if let Some(uid) = self.config.expected_uid {
            if meta.uid() != uid {
                return Err(PeerTranscodeError::UnmanagedFile(format!(
                    "Refusing file '{name}' not owned by expected uid {uid}"
                )));
            }
        }
        let mut bytes = Vec::new();
        Read::by_ref(&mut file)
            .take((MAX_MANAGED_FILE_BYTES as u64).saturating_add(1))
            .read_to_end(&mut bytes)
            .map_err(|err| {
                PeerTranscodeError::Runtime(format!("Failed reading managed file '{name}': {err}"))
            })?;
        if bytes.len() > MAX_MANAGED_FILE_BYTES {
            return Err(PeerTranscodeError::UnmanagedFile(format!(
                "File '{name}' exceeds managed file size limit"
            )));
        }
        dir.verify().map_err(|err| {
            PeerTranscodeError::Runtime(format!("Directory verification failed: {err}"))
        })?;
        verify_entry(dir.file(), name_os, &file, false).map_err(|err| {
            PeerTranscodeError::Runtime(format!(
                "Managed file identity verification failed for '{name}': {err}"
            ))
        })?;
        if require_managed_header && !managed_header_matches(&bytes) {
            return Err(PeerTranscodeError::UnmanagedFile(format!(
                "Refusing to modify unmanaged host file '{name}' (missing AetherFlow managed header)"
            )));
        }
        Ok(Some(bytes))
    }

    fn write_managed_file_atomic(
        &self,
        dir: &ReceiptDirectory,
        name: &str,
        bytes: &[u8],
        mode: u32,
    ) -> Result<(), PeerTranscodeError> {
        let name_os = OsStr::new(name);
        dir.verify().map_err(|err| {
            PeerTranscodeError::Runtime(format!("Directory verification failed: {err}"))
        })?;
        let previous = match dir.open_file(name_os, libc::O_RDONLY, 0) {
            Ok(mut file) => {
                if let Some(uid) = self.config.expected_uid {
                    let meta = file.metadata().map_err(|err| {
                        PeerTranscodeError::Runtime(format!("Cannot stat existing '{name}': {err}"))
                    })?;
                    if meta.uid() != uid {
                        return Err(PeerTranscodeError::UnmanagedFile(format!(
                            "Refusing to overwrite '{name}' not owned by expected uid {uid}"
                        )));
                    }
                }
                let mut existing_prefix = Vec::new();
                Read::by_ref(&mut file)
                    .take((MAX_PEER_MANAGED_HEADER_LEN as u64).saturating_add(16))
                    .read_to_end(&mut existing_prefix)
                    .map_err(|err| {
                        PeerTranscodeError::Runtime(format!(
                            "Failed reading existing '{name}' header: {err}"
                        ))
                    })?;
                if !managed_header_matches(&existing_prefix) {
                    return Err(PeerTranscodeError::UnmanagedFile(format!(
                        "Refusing to overwrite unmanaged host file '{name}' (missing AetherFlow managed header)"
                    )));
                }
                Some(file)
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => None,
            Err(err) => {
                return Err(PeerTranscodeError::Conflict(format!(
                    "Refusing to overwrite non-regular or symlinked file '{name}': {err}"
                )));
            }
        };

        let tmp_name = format!(".af-peer-transcode.tmp.{}", uuid::Uuid::new_v4().simple());
        let tmp_os = OsStr::new(&tmp_name);
        let mut tmp_file = dir
            .open_file(tmp_os, libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL, 0o600)
            .map_err(|err| {
                PeerTranscodeError::Runtime(format!(
                    "Failed to create temporary file for '{name}': {err}"
                ))
            })?;
        let parent_fd = dir.file().as_raw_fd();
        let result = (|| -> std::io::Result<()> {
            tmp_file.write_all(bytes)?;
            enforce_root_ownership_and_mode(&tmp_file, mode)?;
            tmp_file.sync_all()?;
            dir.verify()?;
            verify_entry(dir.file(), tmp_os, &tmp_file, false)?;
            if let Some(prev) = previous.as_ref() {
                verify_entry(dir.file(), name_os, prev, false)?;
            } else {
                match entry_at(dir.file(), name_os) {
                    Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
                    _ => {
                        return Err(std::io::Error::other(
                            "target file appeared concurrently during atomic write",
                        ));
                    }
                }
            }
            if unsafe {
                libc::renameat(
                    parent_fd,
                    c_name(tmp_os)?.as_ptr(),
                    parent_fd,
                    c_name(name_os)?.as_ptr(),
                )
            } != 0
            {
                return Err(std::io::Error::last_os_error());
            }
            dir.verify()?;
            verify_entry(dir.file(), name_os, &tmp_file, false)?;
            dir.file().sync_all()
        })();
        if let Err(err) = result {
            if let Ok(tmp_c) = c_name(tmp_os) {
                unsafe {
                    libc::unlinkat(parent_fd, tmp_c.as_ptr(), 0);
                }
            }
            return Err(PeerTranscodeError::Runtime(format!(
                "Atomic write of '{name}' failed: {err}"
            )));
        }
        Ok(())
    }

    fn delete_managed_file_checked(
        &self,
        dir: &ReceiptDirectory,
        name: &str,
    ) -> Result<Option<Vec<u8>>, PeerTranscodeError> {
        let Some(previous_bytes) = self.read_managed_file_checked(dir, name, true)? else {
            return Ok(None);
        };
        let name_os = OsStr::new(name);
        let file = match dir.open_file(name_os, libc::O_RDONLY, 0) {
            Ok(file) => file,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(err) => {
                return Err(PeerTranscodeError::Conflict(format!(
                    "Refusing to remove unsafe or symlinked file '{name}': {err}"
                )));
            }
        };
        if let Some(uid) = self.config.expected_uid {
            let meta = file.metadata().map_err(|err| {
                PeerTranscodeError::Runtime(format!("Cannot stat '{name}' before deletion: {err}"))
            })?;
            if meta.uid() != uid {
                return Err(PeerTranscodeError::UnmanagedFile(format!(
                    "Refusing to remove '{name}' not owned by expected uid {uid}"
                )));
            }
        }
        verify_entry(dir.file(), name_os, &file, false).map_err(|err| {
            PeerTranscodeError::Conflict(format!(
                "Refusing to remove non-regular file '{name}': {err}"
            ))
        })?;
        let name_c = c_name(name_os).map_err(|err| {
            PeerTranscodeError::Runtime(format!("Invalid filename '{name}': {err}"))
        })?;
        if unsafe { libc::unlinkat(dir.file().as_raw_fd(), name_c.as_ptr(), 0) } != 0 {
            let err = std::io::Error::last_os_error();
            if err.kind() == std::io::ErrorKind::NotFound {
                return Ok(None);
            }
            return Err(PeerTranscodeError::Runtime(format!(
                "Failed deleting managed file '{name}': {err}"
            )));
        }
        let _ = dir.file().sync_all();
        Ok(Some(previous_bytes))
    }

    fn restore_managed_file_after_failure(
        &self,
        dir: &ReceiptDirectory,
        name: &str,
        previous: Option<&[u8]>,
        mode: u32,
    ) -> Result<(), PeerTranscodeError> {
        match previous {
            Some(bytes) => self.write_managed_file_atomic(dir, name, bytes, mode),
            None => self.delete_managed_file_checked(dir, name).map(|_| ()),
        }
    }

    async fn acquire_transcode_write_locks(
        &self,
        create_state_dir: bool,
    ) -> Result<(OwnedRwLockWriteGuard<()>, Option<ConfinedLockGuard>), PeerTranscodeError> {
        const BUSY: &str = "Another peer transcode operation is in progress; retry shortly";
        let deadline = Instant::now() + self.config.lock_timeout;
        let lock = peer_transcode_lock_for(&self.config.state_dir);
        let mem_guard = tokio::time::timeout_at(deadline, lock.write_owned())
            .await
            .map_err(|_| PeerTranscodeError::Busy(BUSY.to_string()))?;

        let dir_opt = if create_state_dir {
            Some(self.ensure_system_dir(&self.config.state_dir, 0o750, 0o7027)?)
        } else {
            self.open_existing_system_dir(&self.config.state_dir, 0o7027)?
        };
        let Some(dir) = dir_opt else {
            return Ok((mem_guard, None));
        };
        let file_guard = self
            .open_and_lock_exclusive(dir, PEER_TRANSCODE_LOCK_FILE_NAME, deadline, BUSY)
            .await?;
        Ok((mem_guard, Some(file_guard)))
    }

    async fn acquire_transcode_read_locks(
        &self,
    ) -> Result<(OwnedRwLockReadGuard<()>, Option<ConfinedLockGuard>), PeerTranscodeError> {
        const BUSY: &str = "Peer transcode configuration is busy; retry shortly";
        let deadline = Instant::now() + self.config.lock_timeout;
        let lock = peer_transcode_lock_for(&self.config.state_dir);
        let mem_guard = tokio::time::timeout_at(deadline, lock.read_owned())
            .await
            .map_err(|_| PeerTranscodeError::Busy(BUSY.to_string()))?;

        let Some(dir) = self.open_existing_system_dir(&self.config.state_dir, 0o7027)? else {
            return Ok((mem_guard, None));
        };
        let name_os = OsStr::new(PEER_TRANSCODE_LOCK_FILE_NAME);
        let file = match dir.open_file(name_os, libc::O_RDONLY, 0) {
            Ok(file) => file,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok((mem_guard, None)),
            Err(err) => {
                return Err(PeerTranscodeError::Runtime(format!(
                    "Refusing unsafe peer transcode lock {PEER_TRANSCODE_LOCK_FILE_NAME}: {err}"
                )));
            }
        };
        validate_lock_file_metadata(
            &file,
            PEER_TRANSCODE_LOCK_FILE_NAME,
            self.config.expected_uid,
        )?;
        poll_flock_until(&file, libc::LOCK_SH, deadline, BUSY).await?;
        dir.verify().map_err(|err| {
            PeerTranscodeError::Runtime(format!(
                "Peer transcode lock directory verification failed: {err}"
            ))
        })?;
        verify_entry(dir.file(), name_os, &file, false).map_err(|err| {
            PeerTranscodeError::Runtime(format!(
                "Peer transcode lock identity changed during acquisition: {err}"
            ))
        })?;
        Ok((mem_guard, Some(ConfinedLockGuard { _dir: dir, file })))
    }

    async fn open_and_lock_exclusive(
        &self,
        dir: ReceiptDirectory,
        lock_name: &str,
        deadline: Instant,
        busy_message: &str,
    ) -> Result<ConfinedLockGuard, PeerTranscodeError> {
        let name_os = OsStr::new(lock_name);
        let (file, created) = match dir.open_file(name_os, libc::O_RDWR, 0) {
            Ok(file) => (file, false),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                match dir.open_file(name_os, libc::O_RDWR | libc::O_CREAT | libc::O_EXCL, 0o600) {
                    Ok(file) => (file, true),
                    Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
                        let file = dir.open_file(name_os, libc::O_RDWR, 0).map_err(|e| {
                            PeerTranscodeError::Runtime(format!(
                                "Refusing unsafe peer transcode lock {lock_name}: {e}"
                            ))
                        })?;
                        (file, false)
                    }
                    Err(err) => {
                        return Err(PeerTranscodeError::Runtime(format!(
                            "Failed creating peer transcode lock {lock_name}: {err}"
                        )));
                    }
                }
            }
            Err(err) => {
                return Err(PeerTranscodeError::Runtime(format!(
                    "Refusing unsafe peer transcode lock {lock_name}: {err}"
                )));
            }
        };
        if created {
            enforce_root_ownership_and_mode(&file, 0o600).map_err(|err| {
                PeerTranscodeError::Runtime(format!(
                    "Failed securing newly created peer transcode lock {lock_name}: {err}"
                ))
            })?;
        }
        validate_lock_file_metadata(&file, lock_name, self.config.expected_uid)?;
        poll_flock_until(&file, libc::LOCK_EX, deadline, busy_message).await?;
        dir.verify().map_err(|err| {
            PeerTranscodeError::Runtime(format!(
                "Peer transcode lock directory verification failed: {err}"
            ))
        })?;
        verify_entry(dir.file(), name_os, &file, false).map_err(|err| {
            PeerTranscodeError::Runtime(format!(
                "Peer transcode lock {lock_name} identity changed during acquisition: {err}"
            ))
        })?;
        validate_lock_file_metadata(&file, lock_name, self.config.expected_uid)?;
        Ok(ConfinedLockGuard { _dir: dir, file })
    }

    async fn run_command_with_timeout(
        &self,
        program: &str,
        args: &[String],
        timeout: Duration,
    ) -> Result<CommandOutput, PeerTranscodeError> {
        let cancel = CancellationToken::new();
        let mut fut = self.runner.run_command(program, args, &[], &cancel);
        tokio::select! {
            res = &mut fut => {
                res.map_err(|err| {
                    PeerTranscodeError::Runtime(format!(
                        "{program} execution failed: {}",
                        redact_secrets(&err.to_string())
                    ))
                })
            }
            _ = tokio::time::sleep(timeout) => {
                cancel.cancel();
                let _ = fut.await;
                Err(PeerTranscodeError::Runtime(format!(
                    "{program} timed out after {}s",
                    timeout.as_secs()
                )))
            }
        }
    }

    async fn run_checked_with_timeout(
        &self,
        program: &str,
        args: &[String],
        timeout: Duration,
    ) -> Result<CommandOutput, PeerTranscodeError> {
        let out = self
            .run_command_with_timeout(program, args, timeout)
            .await?;
        if !out.success() {
            let detail_raw = if !out.stderr.trim().is_empty() {
                out.stderr.trim()
            } else {
                out.stdout.trim()
            };
            let detail: String = redact_secrets(detail_raw).chars().take(512).collect();
            if detail.is_empty() {
                return Err(PeerTranscodeError::Runtime(format!(
                    "{program} failed with exit code {}",
                    out.exit_code
                )));
            }
            return Err(PeerTranscodeError::Runtime(format!(
                "{program} failed (exit {}): {detail}",
                out.exit_code
            )));
        }
        Ok(out)
    }

    fn resolve_jellyfin_identity(&self) -> Option<(u32, u32)> {
        if let Some(id) = self.config.jellyfin_identity_override {
            return Some(id);
        }
        if self.config.fs_root.is_some() {
            return None;
        }
        lookup_passwd_uid_gid_reentrant("jellyfin")
    }

    fn resolve_silo_identity(&self) -> Option<(u32, u32)> {
        if let Some(id) = self.config.silo_identity_override {
            return Some(id);
        }
        if self.config.fs_root.is_some() {
            return None;
        }
        lookup_passwd_uid_gid_reentrant("silo")
    }

    fn resolve_app_identity(&self, app: TranscodeAppId) -> Option<(u32, u32)> {
        match app {
            TranscodeAppId::Jellyfin => self.resolve_jellyfin_identity(),
            TranscodeAppId::Silo => self.resolve_silo_identity(),
        }
    }

    fn resolve_aetherflow_uid(&self) -> Option<u32> {
        if let Some((uid, _)) = self.config.aetherflow_identity_override {
            return Some(uid);
        }
        if self.config.fs_root.is_some() {
            return None;
        }
        lookup_passwd_uid_gid_reentrant("aetherflow").map(|(uid, _)| uid)
    }

    fn resolve_jellyfin_gid(&self) -> Option<u32> {
        if let Some((_, gid)) = self.config.jellyfin_identity_override {
            return Some(gid);
        }
        if self.config.fs_root.is_some() {
            return None;
        }
        lookup_group_gid("jellyfin")
            .or_else(|| lookup_passwd_uid_gid_reentrant("jellyfin").map(|(_, gid)| gid))
    }

    fn resolve_transcode_access_gid(&self) -> Option<u32> {
        if let Some(gid) = self.config.transcode_group_gid_override {
            return Some(gid);
        }
        if self.config.fs_root.is_some() {
            return None;
        }
        lookup_group_gid(TRANSCODE_ACCESS_GROUP)
    }

    fn resolve_worker_fallback_user_identity(&self) -> Option<(u32, u32)> {
        if let Some(id) = self.config.transcode_worker_user_override {
            return Some(id);
        }
        if self.config.fs_root.is_some() {
            return None;
        }
        lookup_passwd_uid_gid_reentrant(TRANSCODE_WORKER_FALLBACK_USER)
    }

    /// Resolves the effective `(uid, gids)` of `af-transcode-worker.service` on this host:
    /// `jellyfin` when present, otherwise the fallback `af-transcode` system user, always
    /// including `af-transcode` in the group list when known.
    fn resolve_worker_effective_identity(&self) -> Option<(u32, Vec<u32>)> {
        let (uid, primary_gid) = self
            .resolve_jellyfin_identity()
            .or_else(|| self.resolve_worker_fallback_user_identity())?;
        let mut gids = vec![primary_gid];
        if let Some(tc_gid) = self.resolve_transcode_access_gid() {
            if !gids.contains(&tc_gid) {
                gids.push(tc_gid);
            }
        }
        Some((uid, gids))
    }

    /// Idempotently creates the least-privilege `af-transcode` system group if it does not exist.
    async fn ensure_transcode_access_group(&self) -> Result<Option<u32>, PeerTranscodeError> {
        if let Some(gid) = self.resolve_transcode_access_gid() {
            return Ok(Some(gid));
        }
        let out = self
            .run_command_with_timeout(
                "groupadd",
                &strings(&["--system", "--force", TRANSCODE_ACCESS_GROUP]),
                self.config.command_timeout,
            )
            .await?;
        // `groupadd` returns 0 on success (or with --force when already present) and 9 for E_NAME_IN_USE.
        if !out.success() && out.exit_code != 9 {
            let detail: String = redact_secrets(if !out.stderr.trim().is_empty() {
                out.stderr.trim()
            } else {
                out.stdout.trim()
            })
            .chars()
            .take(512)
            .collect();
            return Err(PeerTranscodeError::Runtime(format!(
                "Failed creating system group '{TRANSCODE_ACCESS_GROUP}' (exit {}): {detail}",
                out.exit_code
            )));
        }
        let gid = self.resolve_transcode_access_gid();
        if running_as_root() && gid.is_none() {
            return Err(PeerTranscodeError::Runtime(format!(
                "Created system group '{TRANSCODE_ACCESS_GROUP}' but failed resolving its GID"
            )));
        }
        Ok(gid)
    }

    /// Idempotently creates the fallback `af-transcode` nologin system user (no home directory)
    /// when `jellyfin` is not installed on a worker host.
    async fn ensure_worker_fallback_user(&self) -> Result<(), PeerTranscodeError> {
        let _ = self.ensure_transcode_access_group().await?;
        if self.resolve_worker_fallback_user_identity().is_some() {
            return Ok(());
        }
        let out = self
            .run_command_with_timeout(
                "useradd",
                &strings(&[
                    "--system",
                    "--gid",
                    TRANSCODE_ACCESS_GROUP,
                    "--no-create-home",
                    "--home-dir",
                    "/nonexistent",
                    "--shell",
                    "/usr/sbin/nologin",
                    TRANSCODE_WORKER_FALLBACK_USER,
                ]),
                self.config.command_timeout,
            )
            .await?;
        // Exit code 9 = E_NAME_IN_USE (created concurrently).
        if !out.success() && out.exit_code != 9 {
            let detail: String = redact_secrets(if !out.stderr.trim().is_empty() {
                out.stderr.trim()
            } else {
                out.stdout.trim()
            })
            .chars()
            .take(512)
            .collect();
            return Err(PeerTranscodeError::Runtime(format!(
                "Failed creating worker fallback user '{TRANSCODE_WORKER_FALLBACK_USER}' (exit {}): {detail}",
                out.exit_code
            )));
        }
        if running_as_root() && self.resolve_worker_fallback_user_identity().is_none() {
            return Err(PeerTranscodeError::Runtime(format!(
                "Created system user '{TRANSCODE_WORKER_FALLBACK_USER}' but failed resolving its UID"
            )));
        }
        Ok(())
    }

    fn app_dropin_dir_path(&self, app: TranscodeAppId) -> PathBuf {
        self.config
            .systemd_dir
            .join(format!("{}.d", app.descriptor().service_unit))
    }

    fn app_ffmpeg_env_logical_path(&self, app: TranscodeAppId) -> String {
        format!(
            "{}/{}.d/{APP_FFMPEG_ENV_NAME}",
            self.logical_path(&self.config.systemd_dir),
            app.descriptor().service_unit
        )
    }

    fn app_tmp_dir_path(&self, app: TranscodeAppId) -> &Path {
        match app {
            TranscodeAppId::Jellyfin => &self.config.jellyfin_tmp_dir,
            TranscodeAppId::Silo => &self.config.silo_tmp_dir,
        }
    }

    fn app_cache_dir_path(&self, app: TranscodeAppId) -> &Path {
        match app {
            TranscodeAppId::Jellyfin => &self.config.jellyfin_cache_dir,
            TranscodeAppId::Silo => &self.config.silo_cache_dir,
        }
    }

    fn jellyfin_dropin_dir_path(&self) -> PathBuf {
        self.app_dropin_dir_path(TranscodeAppId::Jellyfin)
    }

    fn jellyfin_ffmpeg_env_logical_path(&self) -> String {
        self.app_ffmpeg_env_logical_path(TranscodeAppId::Jellyfin)
    }

    /// Number of leading entries in a [`ReceiptDirectory`] chain that belong to the filesystem
    /// anchor (`/`, or `fs_root` in isolated fixtures) rather than to managed paths below it.
    fn anchor_chain_len(&self) -> usize {
        let anchor = self
            .config
            .fs_root
            .as_deref()
            .unwrap_or_else(|| Path::new("/"));
        1 + anchor
            .components()
            .filter(|c| matches!(c, Component::Normal(_)))
            .count()
    }

    /// Grants search permission (`g+x,o+x`) on the shim directory and its parent (both
    /// AetherFlow-owned, `/usr/lib/aetherflow/transcode` and `/usr/lib/aetherflow` by default)
    /// so every registered app user (`jellyfin`, `silo`, etc.) can traverse them. The runner runs
    /// with `UMask=0077`, so directories it creates would otherwise end up `0700`.
    /// Returns whether any mode changed.
    fn ensure_shim_dirs_traversable(
        &self,
        shim_dir: &ReceiptDirectory,
    ) -> Result<bool, PeerTranscodeError> {
        let entries: Vec<(&OsStr, &File)> = shim_dir.chain().collect();
        let first_managed = self.anchor_chain_len().max(entries.len().saturating_sub(2));
        let mut changed = false;
        for (name, dir) in &entries[first_managed..] {
            let meta = dir.metadata().map_err(|err| {
                PeerTranscodeError::Runtime(format!(
                    "Cannot stat shim directory component '{}': {err}",
                    name.to_string_lossy()
                ))
            })?;
            let mode = meta.mode();
            if (mode & 0o011) == 0o011 {
                continue;
            }
            let new_mode = (mode & 0o7777) | 0o011;
            if unsafe { libc::fchmod(dir.as_raw_fd(), new_mode as libc::mode_t) } != 0 {
                return Err(PeerTranscodeError::Runtime(format!(
                    "Failed granting search permission on shim directory component '{}': {}",
                    name.to_string_lossy(),
                    std::io::Error::last_os_error()
                )));
            }
            changed = true;
        }
        shim_dir.verify().map_err(|err| {
            PeerTranscodeError::Runtime(format!("Shim directory verification failed: {err}"))
        })?;
        Ok(changed)
    }

    /// Checks, from file modes alone, that the given app's service user can reach and execute the
    /// shim. Returns a description of the first problem, or `None` when the shim is usable.
    fn shim_access_issue_for_app(&self, app: TranscodeAppId) -> Option<String> {
        let desc = app.descriptor();
        let user_name = desc.service_user;
        let shim_logical = self.logical_path(&self.config.shim_dir.join("ffmpeg"));
        let Some((app_uid, app_gid)) = self.resolve_app_identity(app) else {
            return Some(format!("System user '{user_name}' does not exist"));
        };
        let dir = match ReceiptDirectory::open_existing(&self.config.shim_dir) {
            Ok(Some(dir)) => dir,
            Ok(None) => return Some(format!("The shim at {shim_logical} is not installed")),
            Err(err) => {
                return Some(format!(
                    "Cannot open the shim directory {}: {err}",
                    self.logical_path(&self.config.shim_dir)
                ))
            }
        };
        let skip = self.anchor_chain_len().saturating_sub(1);
        let mut logical = PathBuf::from("/");
        for (index, (name, file)) in dir.chain().enumerate() {
            if index > skip {
                logical.push(name);
            }
            if index < skip {
                continue;
            }
            let Ok(meta) = file.metadata() else {
                return Some(format!("Cannot stat {}", logical.display()));
            };
            if !mode_grants(meta.mode(), meta.uid(), meta.gid(), app_uid, app_gid, 0o1) {
                return Some(format!(
                    "The {user_name} user cannot enter {} (mode {:04o})",
                    logical.display(),
                    meta.mode() & 0o7777
                ));
            }
        }
        match entry_at(dir.file(), OsStr::new("ffmpeg")) {
            Ok(st) if (st.st_mode & libc::S_IFMT) == libc::S_IFREG => {
                let mode = st.st_mode;
                if mode_grants(mode, st.st_uid, st.st_gid, app_uid, app_gid, 0o5) {
                    None
                } else {
                    Some(format!(
                        "The {user_name} user cannot run {shim_logical} (mode {:04o})",
                        mode & 0o7777
                    ))
                }
            }
            Ok(_) => Some(format!("{shim_logical} is not a regular file")),
            Err(_) => Some(format!("The shim at {shim_logical} is not installed")),
        }
    }

    /// Checks, from file modes alone, that the `jellyfin` user can reach and execute the shim.
    fn shim_access_issue(&self) -> Option<String> {
        self.shim_access_issue_for_app(TranscodeAppId::Jellyfin)
    }

    /// Reads `AF_TRANSCODE_REAL_FFMPEG` from `transcode.env` (checking the legacy location if
    /// migration has not happened yet).
    fn transcode_env_real_ffmpeg(&self) -> Option<String> {
        read_transcode_env_real_ffmpeg_from(&self.config.transcode_env_file)
            .or_else(|| read_transcode_env_real_ffmpeg_from(&self.config.legacy_transcode_env_file))
    }

    /// Checks, from directory and file modes alone, that `app`'s service user (plus `af-transcode`
    /// supplementary group when granted by the app's drop-in or when the app is not yet enabled)
    /// can reach and read `env_path`. Returns a description of the first problem, or `None` when
    /// readable.
    fn transcode_env_access_issue_for_app(
        &self,
        app: TranscodeAppId,
        env_path: &Path,
        dropin_enabled: bool,
        dropin_has_transcode_group: bool,
    ) -> Option<String> {
        let user_name = app.descriptor().service_user;
        let env_logical = self.logical_path(env_path);
        let Some((app_uid, app_gid)) = self.resolve_app_identity(app) else {
            return Some(format!("System user '{user_name}' does not exist"));
        };
        let mut gids = vec![app_gid];
        if !dropin_enabled || dropin_has_transcode_group {
            if let Some(tc_gid) = self.resolve_transcode_access_gid() {
                if !gids.contains(&tc_gid) {
                    gids.push(tc_gid);
                }
            }
        }
        let Some(parent) = env_path.parent() else {
            return Some(format!(
                "The transcode environment file {env_logical} has no parent directory"
            ));
        };
        let Some(file_name) = env_path.file_name() else {
            return Some(format!(
                "The transcode environment file {env_logical} has no filename"
            ));
        };
        let dir = match ReceiptDirectory::open_existing(parent) {
            Ok(Some(dir)) => dir,
            Ok(None) => {
                return Some(format!(
                    "The transcode environment file {env_logical} does not exist"
                ))
            }
            Err(err) => {
                return Some(format!(
                    "Cannot open the transcode environment directory {}: {err}",
                    self.logical_path(parent)
                ))
            }
        };
        let skip = self.anchor_chain_len().saturating_sub(1);
        let mut logical = PathBuf::from("/");
        for (index, (name, file)) in dir.chain().enumerate() {
            if index > skip {
                logical.push(name);
            }
            if index < skip {
                continue;
            }
            let Ok(meta) = file.metadata() else {
                return Some(format!("Cannot stat {}", logical.display()));
            };
            if !mode_grants_any_gid(meta.mode(), meta.uid(), meta.gid(), app_uid, &gids, 0o1) {
                return Some(format!(
                    "The {user_name} user cannot enter {} (mode {:04o})",
                    logical.display(),
                    meta.mode() & 0o7777
                ));
            }
        }
        match entry_at(dir.file(), file_name) {
            Ok(st) if (st.st_mode & libc::S_IFMT) == libc::S_IFREG => {
                let mode = st.st_mode;
                if (mode & 0o002) != 0 {
                    Some(format!(
                        "{env_logical} is world-writable (mode {:04o})",
                        mode & 0o7777
                    ))
                } else if mode_grants_any_gid(mode, st.st_uid, st.st_gid, app_uid, &gids, 0o4) {
                    None
                } else {
                    Some(format!(
                        "The {user_name} user cannot read {env_logical} (mode {:04o})",
                        mode & 0o7777
                    ))
                }
            }
            Ok(_) => Some(format!("{env_logical} is not a regular file")),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Some(format!(
                "The transcode environment file {env_logical} does not exist"
            )),
            Err(err) => Some(format!(
                "Cannot inspect transcode environment file {env_logical}: {err}"
            )),
        }
    }

    fn configured_transcode_env_file_for_app(&self, app: TranscodeAppId) -> PathBuf {
        let ffmpeg_env_logical = self.app_ffmpeg_env_logical_path(app);
        let default_logical = self.transcode_env_logical_path().ok();

        let extract_from_dir = |dir_path: &Path, file_name: &str| -> Option<String> {
            let dir = ReceiptDirectory::open_existing(dir_path).ok()??;
            let bytes = self
                .read_managed_file_checked(&dir, file_name, true)
                .ok()??;
            let text = std::str::from_utf8(&bytes).ok()?;
            parse_managed_transcode_env_file_path(text, &ffmpeg_env_logical)
        };

        let found = extract_from_dir(&self.app_dropin_dir_path(app), APP_TRANSCODE_DROPIN_NAME)
            .or_else(|| extract_from_dir(&self.config.systemd_dir, PEER_TRANSCODE_WORKER_UNIT));

        if let Some(logical_env) = found {
            if default_logical.as_deref() != Some(logical_env.as_str()) {
                return self.resolve_host_path(&logical_env);
            }
        }
        self.config.transcode_env_file.clone()
    }

    /// Runs `<shim> -version` as `app`'s service user to verify executability before restarting
    /// the app service.
    ///
    /// `--reset-env` keeps the runner's environment (which holds `AES_MASTER_KEY` and `JWT_SECRET`
    /// from `/etc/aetherflow/aetherflow.env`) away from the app user; only the shim's own
    /// `AF_TRANSCODE_REAL_FFMPEG` setting is passed on.
    async fn verify_shim_runs_as_app(&self, app: TranscodeAppId) -> Result<(), PeerTranscodeError> {
        let user_name = app.descriptor().service_user;
        let (app_uid, app_gid) = self.resolve_app_identity(app).ok_or_else(|| {
            PeerTranscodeError::NotFound(format!(
                "System user '{user_name}' is required to enable distributed transcoding"
            ))
        })?;
        let shim_disk = self.config.shim_dir.join("ffmpeg");
        let shim_logical = self.logical_path(&shim_disk);
        let mut args = vec![
            format!("--reuid={app_uid}"),
            format!("--regid={app_gid}"),
            "--init-groups".to_string(),
            "--reset-env".to_string(),
            "--".to_string(),
        ];
        if let Some(real_ffmpeg) = self.transcode_env_real_ffmpeg() {
            args.push("env".to_string());
            args.push(format!("AF_TRANSCODE_REAL_FFMPEG={real_ffmpeg}"));
        }
        args.push(shim_disk.to_string_lossy().into_owned());
        args.push("-version".to_string());
        let out = self
            .run_command_with_timeout("setpriv", &args, self.config.command_timeout)
            .await?;
        if !out.success() {
            let stderr = out.stderr.trim();
            return Err(PeerTranscodeError::Conflict(format!(
                "The {user_name} user cannot run the transcode shim: '{shim_logical} -version' exited with code {}{}",
                out.exit_code,
                if stderr.is_empty() {
                    String::new()
                } else {
                    format!(" ({})", stderr.chars().take(400).collect::<String>())
                }
            )));
        }
        Ok(())
    }

    fn read_proc_file(&self, pid: u32, file: ProcFile) -> Option<Vec<u8>> {
        let pid_dir =
            ReceiptDirectory::open_existing(&self.config.proc_dir.join(pid.to_string())).ok()??;
        let file = pid_dir
            .open_file(file.file_name(), libc::O_RDONLY, 0)
            .ok()?;
        let mut bytes = Vec::new();
        file.take(MAX_PROC_FILE_BYTES)
            .read_to_end(&mut bytes)
            .ok()?;
        Some(bytes)
    }

    /// Parses `(comm, ppid)` from `/proc/<pid>/stat`.
    fn parse_proc_stat_comm_ppid(&self, pid: u32) -> Option<(String, u32)> {
        let stat_bytes = self.read_proc_file(pid, ProcFile::Stat)?;
        let stat_str = String::from_utf8_lossy(&stat_bytes);
        let open_paren = stat_str.find('(')?;
        let close_paren = stat_str.rfind(')')?;
        if close_paren <= open_paren {
            return None;
        }
        let comm = stat_str[open_paren + 1..close_paren].to_string();
        let ppid = stat_str[close_paren + 1..]
            .split_whitespace()
            .nth(1)?
            .parse::<u32>()
            .ok()?;
        Some((comm, ppid))
    }

    fn is_ffmpeg_or_transcode_pid(&self, pid: u32) -> bool {
        if let Some((comm, _)) = self.parse_proc_stat_comm_ppid(pid) {
            let comm_lower = comm.to_ascii_lowercase();
            if comm_lower.contains("ffmpeg") || comm_lower == "af-transcode" {
                return true;
            }
        }
        if let Some(cmdline_bytes) = self.read_proc_file(pid, ProcFile::Cmdline) {
            if let Some(argv0) = cmdline_bytes.split(|b| *b == 0).next() {
                let argv0_str = String::from_utf8_lossy(argv0);
                let base = Path::new(argv0_str.as_ref())
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or(argv0_str.as_ref())
                    .to_ascii_lowercase();
                if base.contains("ffmpeg") || base == "af-transcode" {
                    return true;
                }
            }
        }
        false
    }

    /// Reads PIDs from the systemd unit's cgroup v2 `cgroup.procs` file (preferring the cgroup
    /// path reported by `/proc/<main_pid>/cgroup`, falling back to `system.slice/<service_unit>`).
    fn read_cgroup_procs_for_unit(&self, service_unit: &str, main_pid: u32) -> Option<Vec<u32>> {
        let mut candidate_paths = Vec::new();
        if let Some(cg_bytes) = self.read_proc_file(main_pid, ProcFile::Cgroup) {
            let cg_text = String::from_utf8_lossy(&cg_bytes);
            for line in cg_text.lines() {
                if let Some(rel) = line.trim().strip_prefix("0::") {
                    let rel_trimmed = rel.trim().trim_start_matches('/');
                    if !rel_trimmed.is_empty()
                        && !rel_trimmed.chars().any(char::is_control)
                        && !Path::new(rel_trimmed)
                            .components()
                            .any(|c| matches!(c, Component::ParentDir | Component::Prefix(_)))
                    {
                        candidate_paths.push(
                            self.config
                                .cgroup_root
                                .join(rel_trimmed)
                                .join("cgroup.procs"),
                        );
                    }
                }
            }
        }
        candidate_paths.push(
            self.config
                .cgroup_root
                .join("system.slice")
                .join(service_unit)
                .join("cgroup.procs"),
        );

        for procs_path in candidate_paths {
            let Ok(file) = File::open(&procs_path) else {
                continue;
            };
            let mut text = String::new();
            if file
                .take(MAX_PROC_FILE_BYTES)
                .read_to_string(&mut text)
                .is_err()
            {
                continue;
            }
            let pids: Vec<u32> = text
                .lines()
                .filter_map(|line| line.trim().parse::<u32>().ok())
                .filter(|&pid| pid > 0)
                .collect();
            return Some(pids);
        }
        None
    }

    /// Returns `true` when `service_unit` / `main_pid` currently has an active `ffmpeg` or
    /// `af-transcode` child or cgroup member process, so idle restart never interrupts live
    /// transcoding.
    ///
    /// Prefers cgroup v2 `cgroup.procs` (catches both direct children and reparented grandchildren
    /// spawned in separate process groups, e.g. Silo's `procgroup.CommandContext` with `Setpgid`),
    /// falling back to a `/proc` `ppid == main_pid` scan when cgroupfs is unavailable.
    fn app_has_active_ffmpeg_processes(&self, service_unit: &str, main_pid: u32) -> bool {
        if let Some(cgroup_pids) = self.read_cgroup_procs_for_unit(service_unit, main_pid) {
            return cgroup_pids
                .into_iter()
                .filter(|&pid| pid != main_pid)
                .any(|pid| self.is_ffmpeg_or_transcode_pid(pid));
        }

        let Ok(Some(proc_dir)) = ReceiptDirectory::open_existing(&self.config.proc_dir) else {
            return false;
        };
        let Ok(names) = proc_dir.names() else {
            return false;
        };
        for name in names {
            let Some(pid) = name.to_str().and_then(|s| s.parse::<u32>().ok()) else {
                continue;
            };
            if pid == main_pid {
                continue;
            }
            let Some((_, ppid)) = self.parse_proc_stat_comm_ppid(pid) else {
                continue;
            };
            if ppid != main_pid {
                continue;
            }
            if self.is_ffmpeg_or_transcode_pid(pid) {
                return true;
            }
        }
        false
    }

    /// Returns the main PID of `service_unit`, or `None` when it is not running.
    async fn app_main_pid(&self, service_unit: &str) -> Option<u32> {
        let out = self
            .run_command_with_timeout(
                "systemctl",
                &strings(&["show", "--property=MainPID", "--value", service_unit]),
                self.config.command_timeout,
            )
            .await
            .ok()?;
        if !out.success() {
            return None;
        }
        out.stdout.trim().parse::<u32>().ok().filter(|pid| *pid > 0)
    }

    /// Returns `true` when `/proc/<pid>/status` is readable, reports a `Groups:` line, and does
    /// NOT include the host's `af-transcode` GID in either effective `Gid:` or `Groups:`.
    fn pid_missing_transcode_group(&self, pid: u32) -> bool {
        let Some(tc_gid) = self.resolve_transcode_access_gid() else {
            return false;
        };
        let Some(status_bytes) = self.read_proc_file(pid, ProcFile::Status) else {
            return false;
        };
        let Some(gids) = parse_proc_status_gids(&status_bytes) else {
            return false;
        };
        !gids.contains(&tc_gid)
    }

    /// Returns `(running, ffmpeg, missing_transcode_group)`: whether `app`'s systemd unit has a
    /// live main process, the effective ffmpeg path it was started with, and whether its live
    /// `/proc/<pid>/status` lacks the `af-transcode` GID.
    async fn app_running_state(&self, app: TranscodeAppId) -> (bool, Option<String>, bool) {
        let desc = app.descriptor();
        let Some(pid) = self.app_main_pid(desc.service_unit).await else {
            return (false, None, false);
        };
        let missing_tc_group = self.pid_missing_transcode_group(pid);
        match desc.shim_wiring {
            ShimWiring::JellyfinFfmpegOpt => {
                let Some(cmdline) = self.read_proc_file(pid, ProcFile::Cmdline) else {
                    return (false, None, false);
                };
                let environ = self.read_proc_file(pid, ProcFile::Environ);
                (
                    true,
                    effective_jellyfin_ffmpeg(&cmdline, environ.as_deref()),
                    missing_tc_group,
                )
            }
            ShimWiring::SiloFfmpegPathEnv => {
                let Some(environ) = self.read_proc_file(pid, ProcFile::Environ) else {
                    return (false, None, false);
                };
                (
                    true,
                    effective_silo_ffmpeg(Some(&environ)),
                    missing_tc_group,
                )
            }
        }
    }

    /// Returns `(running, ffmpeg)`: whether `app`'s systemd unit has a live main process, and the
    /// effective ffmpeg path that process was started with.
    async fn app_running_ffmpeg(&self, app: TranscodeAppId) -> (bool, Option<String>) {
        let (running, ffmpeg, _) = self.app_running_state(app).await;
        (running, ffmpeg)
    }

    /// After a restart, waits for `app`'s main process and requires it to use the shim.
    async fn verify_app_uses_shim(&self, app: TranscodeAppId) -> Result<(), PeerTranscodeError> {
        let desc = app.descriptor();
        let shim_logical = self.logical_path(&self.config.shim_dir.join("ffmpeg"));
        let deadline = Instant::now() + self.config.jellyfin_verify_timeout;
        let (running, ffmpeg) = loop {
            let (running, ffmpeg) = self.app_running_ffmpeg(app).await;
            // Right after a `Type=simple` restart the main PID can still be systemd's executor,
            // before it execs the target binary; keep polling until an ffmpeg path shows up.
            if (running && ffmpeg.is_some()) || Instant::now() >= deadline {
                break (running, ffmpeg);
            }
            tokio::time::sleep(JELLYFIN_VERIFY_POLL_INTERVAL).await;
        };
        if !running {
            return Err(PeerTranscodeError::Runtime(format!(
                "{} is not running, so the transcode shim could not be verified",
                desc.service_unit
            )));
        }
        match ffmpeg {
            Some(path) if path == shim_logical => Ok(()),
            Some(path) => match desc.shim_wiring {
                ShimWiring::JellyfinFfmpegOpt => Err(PeerTranscodeError::Conflict(format!(
                    "Jellyfin started with ffmpeg '{path}' instead of the transcode shim '{shim_logical}'. \
                     Another --ffmpeg option (for example JELLYFIN_FFMPEG_OPT or JELLYFIN_ADDITIONAL_OPTS \
                     in /etc/default/jellyfin or a later jellyfin.service drop-in) takes precedence"
                ))),
                ShimWiring::SiloFfmpegPathEnv => Err(PeerTranscodeError::Conflict(format!(
                    "Silo started with SILO_FFMPEG_PATH='{path}' instead of the transcode shim '{shim_logical}'. \
                     A later af-silo.service drop-in may be overriding SILO_FFMPEG_PATH"
                ))),
            },
            None => Err(PeerTranscodeError::Conflict(format!(
                "{} started without an explicit ffmpeg path, so it is not using the transcode shim '{shim_logical}'",
                desc.display_name
            ))),
        }
    }

    fn resolve_verified_transcode_binary(&self) -> Result<PathBuf, PeerTranscodeError> {
        if let Some(ref explicit) = self.config.transcode_bin_override {
            validate_transcode_binary_file(explicit)?;
            return Ok(explicit.clone());
        }
        let Some(candidate) = crate::resolve_af_transcode_binary() else {
            return Err(PeerTranscodeError::NotFound(
                "Verified af-transcode binary not found in release bundle or AETHERFLOW_TRANSCODE_BIN"
                    .to_string(),
            ));
        };
        validate_transcode_binary_file(&candidate)?;
        Ok(candidate)
    }

    /// Rewrites a resolved release-epoch binary path (`.../releases/<epoch>/bin/af-transcode`)
    /// to the stable `.../current/bin/af-transcode` symlink when `current` resolves to the same
    /// verified executable, preventing `af-transcode-worker.service` from pinning to a pruned release.
    fn stable_worker_exec_binary_path(&self, resolved: &Path) -> PathBuf {
        if self.config.transcode_bin_override.is_some() {
            return resolved.to_path_buf();
        }
        let rel_suffix: Option<&str> = if resolved.ends_with("bin/af-transcode") {
            Some("bin/af-transcode")
        } else if resolved.ends_with("af-transcode") {
            Some("af-transcode")
        } else {
            None
        };
        let Some(rel_suffix) = rel_suffix else {
            return resolved.to_path_buf();
        };
        let Some(parent) = resolved.parent() else {
            return resolved.to_path_buf();
        };
        let release_dir = if rel_suffix == "bin/af-transcode" {
            let Some(rd) = parent.parent() else {
                return resolved.to_path_buf();
            };
            rd
        } else {
            parent
        };
        let Some(releases_dir) = release_dir.parent() else {
            return resolved.to_path_buf();
        };
        if releases_dir.file_name().and_then(|n| n.to_str()) != Some("releases") {
            return resolved.to_path_buf();
        }
        let Some(opt_root) = releases_dir.parent() else {
            return resolved.to_path_buf();
        };
        let current_candidate = opt_root.join("current").join(rel_suffix);
        if validate_transcode_binary_file(&current_candidate).is_ok() {
            return current_candidate;
        }
        resolved.to_path_buf()
    }

    fn resolve_validated_real_ffprobe(&self) -> Result<(PathBuf, PathBuf), PeerTranscodeError> {
        if let Some(ref explicit) = self.config.real_ffprobe_override {
            validate_real_ffprobe_file(explicit, &self.config.shim_dir)?;
            return Ok((explicit.clone(), explicit.clone()));
        }
        if let Ok(real_ffmpeg) = env::var("AF_TRANSCODE_REAL_FFMPEG") {
            let trimmed = real_ffmpeg.trim();
            if !trimmed.is_empty() {
                let ffmpeg_path = Path::new(trimmed);
                if let Some(parent) = ffmpeg_path.parent() {
                    let logical = parent.join("ffprobe");
                    let disk = if self.config.fs_root.is_some() && !logical.exists() {
                        self.resolve_host_path(&logical.to_string_lossy())
                    } else {
                        logical.clone()
                    };
                    validate_real_ffprobe_file(&disk, &self.config.shim_dir)?;
                    return Ok((disk, logical));
                }
            }
        }
        let logical = PathBuf::from(DEFAULT_REAL_FFPROBE_PATH);
        let disk = self.resolve_host_path(DEFAULT_REAL_FFPROBE_PATH);
        validate_real_ffprobe_file(&disk, &self.config.shim_dir)?;
        Ok((disk, logical))
    }

    fn read_jellyfin_transcoding_temp_path(&self) -> Result<String, PeerTranscodeError> {
        let xml_path = &self.config.jellyfin_encoding_xml;
        let Some(parent) = xml_path.parent() else {
            return Ok(DEFAULT_JELLYFIN_TRANSCODE_DIR.to_string());
        };
        let Some(file_name) = xml_path.file_name() else {
            return Ok(DEFAULT_JELLYFIN_TRANSCODE_DIR.to_string());
        };
        let Some(dir) = ReceiptDirectory::open_existing(parent).map_err(|err| {
            PeerTranscodeError::InvalidInput(format!(
                "Refusing unsafe Jellyfin config directory {}: {err}",
                parent.display()
            ))
        })?
        else {
            return Ok(DEFAULT_JELLYFIN_TRANSCODE_DIR.to_string());
        };
        let mut file = match dir.open_file(file_name, libc::O_RDONLY, 0) {
            Ok(file) => file,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                return Ok(DEFAULT_JELLYFIN_TRANSCODE_DIR.to_string());
            }
            Err(err) => {
                return Err(PeerTranscodeError::InvalidInput(format!(
                    "Refusing unsafe or symlinked encoding.xml: {err}"
                )));
            }
        };
        let mut bytes = Vec::new();
        Read::by_ref(&mut file)
            .take((MAX_ENCODING_XML_BYTES as u64).saturating_add(1))
            .read_to_end(&mut bytes)
            .map_err(|err| {
                PeerTranscodeError::Runtime(format!("Failed reading Jellyfin encoding.xml: {err}"))
            })?;
        if bytes.len() > MAX_ENCODING_XML_BYTES {
            return Err(PeerTranscodeError::InvalidInput(
                "Jellyfin encoding.xml exceeds maximum permitted size".to_string(),
            ));
        }
        let xml = String::from_utf8(bytes).map_err(|_| {
            PeerTranscodeError::InvalidInput("Jellyfin encoding.xml is not valid UTF-8".to_string())
        })?;
        Ok(parse_jellyfin_transcoding_temp_path(&xml)?
            .unwrap_or_else(|| DEFAULT_JELLYFIN_TRANSCODE_DIR.to_string()))
    }

    fn read_silo_transcode_dir(&self) -> Result<String, PeerTranscodeError> {
        let env_path = &self.config.silo_env_file;
        let Some(parent) = env_path.parent() else {
            return Ok(DEFAULT_SILO_TRANSCODE_DIR.to_string());
        };
        let Some(file_name) = env_path.file_name() else {
            return Ok(DEFAULT_SILO_TRANSCODE_DIR.to_string());
        };
        let Some(dir) = ReceiptDirectory::open_existing(parent).map_err(|err| {
            PeerTranscodeError::InvalidInput(format!(
                "Refusing unsafe Silo config directory {}: {err}",
                parent.display()
            ))
        })?
        else {
            return Ok(DEFAULT_SILO_TRANSCODE_DIR.to_string());
        };
        let mut file = match dir.open_file(file_name, libc::O_RDONLY, 0) {
            Ok(file) => file,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                return Ok(DEFAULT_SILO_TRANSCODE_DIR.to_string());
            }
            Err(err) => {
                return Err(PeerTranscodeError::InvalidInput(format!(
                    "Refusing unsafe or symlinked silo.env: {err}"
                )));
            }
        };
        let mut bytes = Vec::new();
        Read::by_ref(&mut file)
            .take((MAX_MANAGED_FILE_BYTES as u64).saturating_add(1))
            .read_to_end(&mut bytes)
            .map_err(|err| {
                PeerTranscodeError::Runtime(format!("Failed reading Silo silo.env: {err}"))
            })?;
        if bytes.len() > MAX_MANAGED_FILE_BYTES {
            return Err(PeerTranscodeError::InvalidInput(
                "Silo silo.env exceeds maximum permitted size".to_string(),
            ));
        }
        let text = String::from_utf8(bytes).map_err(|_| {
            PeerTranscodeError::InvalidInput("Silo silo.env is not valid UTF-8".to_string())
        })?;
        let Some(raw) = parse_env_file_value(&text, "SILO_TRANSCODE_DIR") else {
            return Ok(DEFAULT_SILO_TRANSCODE_DIR.to_string());
        };
        let normalized = if raw.len() > 1 {
            raw.trim_end_matches('/')
        } else {
            raw.as_str()
        };
        validate_canonical_path_syntax(normalized, false)
    }

    /// Ensures `/etc/silo/silo.env` defines a non-empty `SILO_FFMPEG_PATH` when disabling Silo
    /// offloading so Silo's `EnvScopeStored` DB setting (`playback.ffmpeg_path`) reverts cleanly
    /// back to `/usr/lib/jellyfin-ffmpeg/ffmpeg` on restart. Preserves exact file owner and mode.
    fn ensure_silo_env_has_default_ffmpeg_on_disable(
        &self,
    ) -> Result<Option<SiloEnvBackup>, PeerTranscodeError> {
        let env_path = &self.config.silo_env_file;
        let Some(parent) = env_path.parent() else {
            return Ok(None);
        };
        let Some(file_name) = env_path.file_name() else {
            return Ok(None);
        };
        let Some(dir) = ReceiptDirectory::open_existing(parent).map_err(|err| {
            PeerTranscodeError::Conflict(format!(
                "Refusing unsafe Silo config directory {}: {err}",
                parent.display()
            ))
        })?
        else {
            return Ok(None);
        };
        let mut file = match dir.open_file(file_name, libc::O_RDONLY, 0) {
            Ok(file) => file,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(err) => {
                return Err(PeerTranscodeError::Conflict(format!(
                    "Refusing unsafe or symlinked silo.env: {err}"
                )));
            }
        };
        let meta = file
            .metadata()
            .map_err(|err| PeerTranscodeError::Runtime(format!("Cannot stat silo.env: {err}")))?;
        if !meta.is_file() || meta.nlink() != 1 {
            return Err(PeerTranscodeError::Conflict(
                "Refusing non-regular or hard-linked silo.env".to_string(),
            ));
        }
        let orig_uid = meta.uid();
        let orig_gid = meta.gid();
        let orig_mode = meta.mode() & 0o7777;

        let mut existing_bytes = Vec::new();
        Read::by_ref(&mut file)
            .take((MAX_MANAGED_FILE_BYTES as u64).saturating_add(1))
            .read_to_end(&mut existing_bytes)
            .map_err(|err| {
                PeerTranscodeError::Runtime(format!("Failed reading silo.env: {err}"))
            })?;
        if existing_bytes.len() > MAX_MANAGED_FILE_BYTES {
            return Err(PeerTranscodeError::InvalidInput(
                "Silo silo.env exceeds maximum permitted size".to_string(),
            ));
        }
        let text = String::from_utf8(existing_bytes.clone()).map_err(|_| {
            PeerTranscodeError::InvalidInput("Silo silo.env is not valid UTF-8".to_string())
        })?;
        let desc = TranscodeAppId::Silo.descriptor();
        if parse_env_file_value(&text, desc.ffmpeg_env_var).is_some() {
            return Ok(None);
        }

        let mut updated = existing_bytes.clone();
        if !updated.is_empty() && !updated.ends_with(b"\n") {
            updated.push(b'\n');
        }
        updated.extend_from_slice(
            format!("{}={}\n", desc.ffmpeg_env_var, desc.default_real_ffmpeg).as_bytes(),
        );

        let tmp_name = format!(".silo.env.af-tmp.{}", uuid::Uuid::new_v4().simple());
        let tmp_os = OsStr::new(&tmp_name);
        let mut tmp_file = dir
            .open_file(tmp_os, libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL, 0o600)
            .map_err(|err| {
                PeerTranscodeError::Runtime(format!(
                    "Failed creating temporary file for silo.env update: {err}"
                ))
            })?;
        let parent_fd = dir.file().as_raw_fd();
        let write_res = (|| -> std::io::Result<()> {
            tmp_file.write_all(&updated)?;
            if running_as_root()
                && unsafe { libc::fchown(tmp_file.as_raw_fd(), orig_uid, orig_gid) } != 0
            {
                return Err(std::io::Error::last_os_error());
            }
            if unsafe { libc::fchmod(tmp_file.as_raw_fd(), orig_mode as libc::mode_t) } != 0 {
                return Err(std::io::Error::last_os_error());
            }
            tmp_file.sync_all()?;
            dir.verify()?;
            verify_entry(dir.file(), tmp_os, &tmp_file, false)?;
            verify_entry(dir.file(), file_name, &file, false)?;
            if unsafe {
                libc::renameat(
                    parent_fd,
                    c_name(tmp_os)?.as_ptr(),
                    parent_fd,
                    c_name(file_name)?.as_ptr(),
                )
            } != 0
            {
                return Err(std::io::Error::last_os_error());
            }
            dir.verify()?;
            verify_entry(dir.file(), file_name, &tmp_file, false)?;
            dir.file().sync_all()
        })();
        if let Err(err) = write_res {
            if let Ok(tmp_c) = c_name(tmp_os) {
                unsafe {
                    libc::unlinkat(parent_fd, tmp_c.as_ptr(), 0);
                }
            }
            return Err(PeerTranscodeError::Runtime(format!(
                "Failed updating silo.env with fallback {}: {err}",
                desc.ffmpeg_env_var
            )));
        }
        Ok(Some(SiloEnvBackup {
            previous_bytes: existing_bytes,
            uid: orig_uid,
            gid: orig_gid,
            mode: orig_mode,
        }))
    }

    fn restore_silo_env_backup(&self, backup: &SiloEnvBackup) -> Result<(), PeerTranscodeError> {
        let SiloEnvBackup {
            previous_bytes,
            uid: orig_uid,
            gid: orig_gid,
            mode: orig_mode,
        } = backup;
        let env_path = &self.config.silo_env_file;
        let Some(parent) = env_path.parent() else {
            return Ok(());
        };
        let Some(file_name) = env_path.file_name() else {
            return Ok(());
        };
        let Some(dir) = ReceiptDirectory::open_existing(parent).map_err(|err| {
            PeerTranscodeError::Runtime(format!(
                "Cannot reopen Silo config dir for rollback: {err}"
            ))
        })?
        else {
            return Ok(());
        };
        let tmp_name = format!(".silo.env.af-rb.{}", uuid::Uuid::new_v4().simple());
        let tmp_os = OsStr::new(&tmp_name);
        let mut tmp_file = dir
            .open_file(tmp_os, libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL, 0o600)
            .map_err(|err| {
                PeerTranscodeError::Runtime(format!(
                    "Failed creating rollback temp file for silo.env: {err}"
                ))
            })?;
        let parent_fd = dir.file().as_raw_fd();
        let res = (|| -> std::io::Result<()> {
            tmp_file.write_all(previous_bytes)?;
            if running_as_root()
                && unsafe { libc::fchown(tmp_file.as_raw_fd(), *orig_uid, *orig_gid) } != 0
            {
                return Err(std::io::Error::last_os_error());
            }
            if unsafe { libc::fchmod(tmp_file.as_raw_fd(), *orig_mode as libc::mode_t) } != 0 {
                return Err(std::io::Error::last_os_error());
            }
            tmp_file.sync_all()?;
            dir.verify()?;
            if unsafe {
                libc::renameat(
                    parent_fd,
                    c_name(tmp_os)?.as_ptr(),
                    parent_fd,
                    c_name(file_name)?.as_ptr(),
                )
            } != 0
            {
                return Err(std::io::Error::last_os_error());
            }
            dir.file().sync_all()
        })();
        if let Err(err) = res {
            if let Ok(tmp_c) = c_name(tmp_os) {
                unsafe {
                    libc::unlinkat(parent_fd, tmp_c.as_ptr(), 0);
                }
            }
            return Err(PeerTranscodeError::Runtime(format!(
                "Failed restoring silo.env during rollback: {err}"
            )));
        }
        Ok(())
    }

    async fn acquire_unit_locks(
        &self,
        unit_names: &[&str],
    ) -> Result<Vec<OwnedMutexGuard<()>>, PeerTranscodeError> {
        const BUSY: &str =
            "Another operation on the same peer transcode unit is in progress; retry shortly";
        let sorted: BTreeSet<&str> = unit_names.iter().copied().collect();
        let deadline = Instant::now() + self.config.lock_timeout;
        let mut guards = Vec::with_capacity(sorted.len());
        for unit in sorted {
            let lock = peer_transcode_unit_lock_for(&self.config.state_dir, unit);
            let guard = tokio::time::timeout_at(deadline, lock.lock_owned())
                .await
                .map_err(|_| PeerTranscodeError::Busy(BUSY.to_string()))?;
            guards.push(guard);
        }
        Ok(guards)
    }

    async fn acquire_unit_lock(
        &self,
        unit_name: &str,
    ) -> Result<OwnedMutexGuard<()>, PeerTranscodeError> {
        let mut guards = self.acquire_unit_locks(&[unit_name]).await?;
        guards.pop().ok_or_else(|| {
            PeerTranscodeError::Runtime("Failed acquiring peer transcode unit lock".to_string())
        })
    }

    fn transcode_env_logical_path(&self) -> Result<String, PeerTranscodeError> {
        let logical = self.logical_path(&self.config.transcode_env_file);
        if logical.is_empty()
            || !logical.starts_with('/')
            || logical.chars().any(|c| c.is_control() || c.is_whitespace())
        {
            return Err(PeerTranscodeError::InvalidInput(format!(
                "Invalid transcode environment file path '{logical}'"
            )));
        }
        Ok(logical)
    }

    fn read_legacy_transcode_env_bytes(&self) -> Option<Vec<u8>> {
        let legacy_path = &self.config.legacy_transcode_env_file;
        let parent = legacy_path.parent()?;
        let file_name = legacy_path.file_name()?;
        let dir = ReceiptDirectory::open_existing(parent).ok()??;
        let st = entry_at(dir.file(), file_name).ok()?;
        if (st.st_mode & libc::S_IFMT) != libc::S_IFREG || st.st_nlink != 1 {
            return None;
        }
        let mut file = dir.open_file(file_name, libc::O_RDONLY, 0).ok()?;
        let meta = file.metadata().ok()?;
        if !meta.is_file() || meta.nlink() != 1 || meta.len() > MAX_MANAGED_FILE_BYTES as u64 {
            return None;
        }
        let mut bytes = Vec::new();
        Read::by_ref(&mut file)
            .take((MAX_MANAGED_FILE_BYTES as u64).saturating_add(1))
            .read_to_end(&mut bytes)
            .ok()?;
        if bytes.len() > MAX_MANAGED_FILE_BYTES {
            return None;
        }
        Some(bytes)
    }

    /// Idempotently creates the secret-free transcode environment file (default
    /// `/etc/aetherflow-transcode/transcode.env` inside `0755 root:root` `/etc/aetherflow-transcode`,
    /// `0640 root:af-transcode` when root and `af-transcode` group exists, else `0640`) if it does
    /// not already exist, migrating any legacy `/etc/aetherflow/transcode.env` contents on first
    /// write and migrating existing `root:jellyfin` group ownership to `root:af-transcode`.
    /// Never overwrites operator edits and refuses symlinks or hard-linked targets.
    pub fn ensure_transcode_env_file(&self) -> Result<bool, PeerTranscodeError> {
        let env_path = &self.config.transcode_env_file;
        let _ = self.transcode_env_logical_path()?;
        let Some(parent) = env_path.parent() else {
            return Err(PeerTranscodeError::InvalidInput(format!(
                "Transcode environment file '{}' has no parent directory",
                env_path.display()
            )));
        };
        let Some(file_name) = env_path.file_name() else {
            return Err(PeerTranscodeError::InvalidInput(format!(
                "Transcode environment file '{}' has no filename",
                env_path.display()
            )));
        };

        let parent_dir = self.ensure_system_dir(parent, 0o755, 0o6022)?;
        {
            let parent_meta = parent_dir.file().metadata().map_err(|err| {
                PeerTranscodeError::Runtime(format!(
                    "Cannot stat transcode env directory '{}': {err}",
                    parent.display()
                ))
            })?;
            let parent_mode = parent_meta.mode();
            if (parent_mode & 0o011) != 0o011 {
                let new_mode = (parent_mode & 0o7777) | 0o011;
                if unsafe { libc::fchmod(parent_dir.file().as_raw_fd(), new_mode as libc::mode_t) }
                    != 0
                {
                    return Err(PeerTranscodeError::Runtime(format!(
                        "Failed granting search permission on transcode env directory '{}': {}",
                        parent.display(),
                        std::io::Error::last_os_error()
                    )));
                }
            }
        }
        let target_group_gid = self
            .resolve_transcode_access_gid()
            .or_else(|| self.resolve_jellyfin_gid());
        match entry_at(parent_dir.file(), file_name) {
            Ok(st) => {
                if (st.st_mode & libc::S_IFMT) != libc::S_IFREG || st.st_nlink != 1 {
                    return Err(PeerTranscodeError::Conflict(format!(
                        "Refusing symlink, non-regular, or hard-linked transcode env file '{}'",
                        env_path.display()
                    )));
                }
                let existing_file =
                    parent_dir
                        .open_file(file_name, libc::O_RDONLY, 0)
                        .map_err(|err| {
                            PeerTranscodeError::Runtime(format!(
                                "Failed opening existing transcode env file '{}': {err}",
                                env_path.display()
                            ))
                        })?;
                let meta = existing_file.metadata().map_err(|err| {
                    PeerTranscodeError::Runtime(format!(
                        "Cannot stat existing transcode env file '{}': {err}",
                        env_path.display()
                    ))
                })?;
                if running_as_root() {
                    let target_gid = target_group_gid.unwrap_or(0);
                    if (meta.uid() != 0 || meta.gid() != target_gid)
                        && unsafe { libc::fchown(existing_file.as_raw_fd(), 0, target_gid) } != 0
                    {
                        return Err(PeerTranscodeError::Runtime(format!(
                            "Failed updating ownership on transcode env file '{}': {}",
                            env_path.display(),
                            std::io::Error::last_os_error()
                        )));
                    }
                }
                if running_as_root() || meta.uid() == unsafe { libc::geteuid() } {
                    let mode = meta.mode() & 0o7777;
                    if (mode & 0o040) == 0 || (mode & 0o007) != 0 {
                        let new_mode = (mode & !0o007) | 0o040;
                        if unsafe {
                            libc::fchmod(existing_file.as_raw_fd(), new_mode as libc::mode_t)
                        } != 0
                        {
                            return Err(PeerTranscodeError::Runtime(format!(
                                "Failed updating mode on transcode env file '{}': {}",
                                env_path.display(),
                                std::io::Error::last_os_error()
                            )));
                        }
                    }
                }
                return Ok(false);
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => {
                return Err(PeerTranscodeError::Runtime(format!(
                    "Cannot stat transcode env file '{}': {err}",
                    env_path.display()
                )));
            }
        }

        let legacy_bytes = self.read_legacy_transcode_env_bytes();
        let initial_bytes = legacy_bytes
            .as_deref()
            .unwrap_or_else(|| render_default_transcode_env_file().as_bytes());

        let tmp_name = format!(".af-transcode-env.tmp.{}", uuid::Uuid::new_v4().simple());
        let tmp_os = OsStr::new(&tmp_name);
        let mut tmp_file = parent_dir
            .open_file(tmp_os, libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL, 0o600)
            .map_err(|err| {
                PeerTranscodeError::Runtime(format!(
                    "Failed creating temporary transcode env file '{}': {err}",
                    env_path.display()
                ))
            })?;

        let parent_fd = parent_dir.file().as_raw_fd();
        let mut appeared_concurrently = false;
        let write_res = (|| -> std::io::Result<()> {
            tmp_file.write_all(initial_bytes)?;
            if running_as_root() {
                let target_gid = target_group_gid.unwrap_or(0);
                if unsafe { libc::fchown(tmp_file.as_raw_fd(), 0, target_gid) } != 0 {
                    return Err(std::io::Error::last_os_error());
                }
            }
            if unsafe { libc::fchmod(tmp_file.as_raw_fd(), 0o640) } != 0 {
                return Err(std::io::Error::last_os_error());
            }
            tmp_file.sync_all()?;
            parent_dir.verify()?;
            verify_entry(parent_dir.file(), tmp_os, &tmp_file, false)?;
            match entry_at(parent_dir.file(), file_name) {
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
                Ok(st) if (st.st_mode & libc::S_IFMT) == libc::S_IFREG && st.st_nlink == 1 => {
                    appeared_concurrently = true;
                    return Ok(());
                }
                _ => {
                    return Err(std::io::Error::other(
                        "non-regular transcode env file appeared concurrently",
                    ));
                }
            }
            if unsafe {
                libc::renameat(
                    parent_fd,
                    c_name(tmp_os)?.as_ptr(),
                    parent_fd,
                    c_name(file_name)?.as_ptr(),
                )
            } != 0
            {
                return Err(std::io::Error::last_os_error());
            }
            parent_dir.verify()?;
            verify_entry(parent_dir.file(), file_name, &tmp_file, false)?;
            parent_dir.file().sync_all()
        })();

        if appeared_concurrently || write_res.is_err() {
            if let Ok(tmp_c) = c_name(tmp_os) {
                unsafe {
                    libc::unlinkat(parent_fd, tmp_c.as_ptr(), 0);
                }
            }
        }
        write_res.map_err(|err| {
            PeerTranscodeError::Runtime(format!(
                "Failed writing transcode env file '{}': {err}",
                env_path.display()
            ))
        })?;
        Ok(!appeared_concurrently)
    }

    /// Best-effort idempotent migration of existing `/run/aetherflow-transcode` and
    /// `/etc/aetherflow-transcode/transcode.env` group ownership from legacy `jellyfin` to
    /// `af-transcode` when running as root. Returns `Ok(true)` if any ownership/mode changed.
    fn migrate_existing_transcode_group_ownership_locked(
        &self,
    ) -> Result<bool, PeerTranscodeError> {
        if !running_as_root() {
            return Ok(false);
        }
        let Some(tc_gid) = self.resolve_transcode_access_gid() else {
            return Ok(false);
        };
        let mut changed = false;

        if let Some(runtime_dir) =
            ReceiptDirectory::open_existing(&self.config.dispatcher_runtime_dir).map_err(|err| {
                PeerTranscodeError::Conflict(format!(
                    "Refusing unsafe dispatcher runtime directory {}: {err}",
                    self.config.dispatcher_runtime_dir.display()
                ))
            })?
        {
            if let Some(af_uid) = self.resolve_aetherflow_uid() {
                let meta = runtime_dir.file().metadata().map_err(|err| {
                    PeerTranscodeError::Runtime(format!(
                        "Cannot stat dispatcher runtime directory: {err}"
                    ))
                })?;
                if meta.uid() != af_uid || meta.gid() != tc_gid {
                    if unsafe { libc::fchown(runtime_dir.file().as_raw_fd(), af_uid, tc_gid) } != 0
                    {
                        return Err(PeerTranscodeError::Runtime(format!(
                            "Failed migrating dispatcher runtime dir group to '{TRANSCODE_ACCESS_GROUP}': {}",
                            std::io::Error::last_os_error()
                        )));
                    }
                    changed = true;
                }
                if (meta.mode() & 0o7777) != 0o750 {
                    if unsafe { libc::fchmod(runtime_dir.file().as_raw_fd(), 0o750) } != 0 {
                        return Err(PeerTranscodeError::Runtime(format!(
                            "Failed setting 0750 mode on dispatcher runtime dir: {}",
                            std::io::Error::last_os_error()
                        )));
                    }
                    changed = true;
                }
            }
        }

        if let (Some(parent), Some(file_name)) = (
            self.config.transcode_env_file.parent(),
            self.config.transcode_env_file.file_name(),
        ) {
            if let Some(parent_dir) = self.open_existing_system_dir(parent, 0o6022)? {
                if let Ok(st) = entry_at(parent_dir.file(), file_name) {
                    if (st.st_mode & libc::S_IFMT) == libc::S_IFREG && st.st_nlink == 1 {
                        if let Ok(env_file) = parent_dir.open_file(file_name, libc::O_RDONLY, 0) {
                            if let Ok(meta) = env_file.metadata() {
                                if meta.uid() != 0 || meta.gid() != tc_gid {
                                    if unsafe { libc::fchown(env_file.as_raw_fd(), 0, tc_gid) } != 0
                                    {
                                        return Err(PeerTranscodeError::Runtime(format!(
                                            "Failed migrating transcode.env group to '{TRANSCODE_ACCESS_GROUP}': {}",
                                            std::io::Error::last_os_error()
                                        )));
                                    }
                                    changed = true;
                                }
                            }
                        }
                    }
                }
            }
        }

        Ok(changed)
    }

    fn ensure_api_transcode_dropin_locked(
        &self,
        transcode_env_path: &str,
    ) -> Result<(ReceiptDirectory, Option<Vec<u8>>, bool), PeerTranscodeError> {
        let dropin_dir_path = self
            .config
            .systemd_dir
            .join(format!("{API_SERVICE_UNIT}.d"));
        let dropin_dir = self.ensure_system_dir(&dropin_dir_path, 0o755, 0o6022)?;
        let previous =
            self.read_managed_file_checked(&dropin_dir, API_TRANSCODE_DROPIN_NAME, true)?;
        let rendered = render_api_transcode_dropin(transcode_env_path);
        let unchanged = previous
            .as_deref()
            .is_some_and(|prev| prev == rendered.as_bytes());
        if !unchanged {
            self.write_managed_file_atomic(
                &dropin_dir,
                API_TRANSCODE_DROPIN_NAME,
                rendered.as_bytes(),
                0o644,
            )?;
        }
        Ok((dropin_dir, previous, !unchanged))
    }

    fn ensure_runner_transcode_dropin_locked(
        &self,
        transcode_env_path: &str,
    ) -> Result<(ReceiptDirectory, Option<Vec<u8>>, bool), PeerTranscodeError> {
        let dropin_dir_path = self
            .config
            .systemd_dir
            .join(format!("{RUNNER_SERVICE_UNIT}.d"));
        let dropin_dir = self.ensure_system_dir(&dropin_dir_path, 0o755, 0o6022)?;
        let previous =
            self.read_managed_file_checked(&dropin_dir, RUNNER_TRANSCODE_DROPIN_NAME, true)?;
        let rendered = render_runner_transcode_dropin(transcode_env_path);
        let unchanged = previous
            .as_deref()
            .is_some_and(|prev| prev == rendered.as_bytes());
        if !unchanged {
            self.write_managed_file_atomic(
                &dropin_dir,
                RUNNER_TRANSCODE_DROPIN_NAME,
                rendered.as_bytes(),
                0o644,
            )?;
        }
        Ok((dropin_dir, previous, !unchanged))
    }

    /// Synchronizes `/etc/tmpfiles.d/aetherflow-transcode.conf` with [`render_tmpfiles_conf`].
    /// When `create_if_missing` is `false`, only refreshes an already-present managed file and
    /// leaves worker-only hosts without one untouched (neither creating `/etc/tmpfiles.d` nor the
    /// file). Always refuses unmanaged or symlinked files.
    fn sync_dispatcher_tmpfiles_locked(
        &self,
        create_if_missing: bool,
    ) -> Result<DispatcherTmpfilesSync, PeerTranscodeError> {
        let dir_opt = if create_if_missing {
            Some(self.ensure_system_dir(&self.config.tmpfiles_dir, 0o755, 0o6022)?)
        } else {
            self.open_existing_system_dir(&self.config.tmpfiles_dir, 0o6022)?
        };
        let Some(tmpfiles_dir) = dir_opt else {
            return Ok(DispatcherTmpfilesSync {
                dir: None,
                previous: None,
                changed: false,
            });
        };
        let previous =
            self.read_managed_file_checked(&tmpfiles_dir, TRANSCODE_TMPFILES_CONF_NAME, true)?;
        if !create_if_missing && previous.is_none() {
            return Ok(DispatcherTmpfilesSync {
                dir: Some(tmpfiles_dir),
                previous: None,
                changed: false,
            });
        }
        let rendered = render_tmpfiles_conf();
        let unchanged = previous
            .as_deref()
            .is_some_and(|prev| prev == rendered.as_bytes());
        if !unchanged {
            self.write_managed_file_atomic(
                &tmpfiles_dir,
                TRANSCODE_TMPFILES_CONF_NAME,
                rendered.as_bytes(),
                0o644,
            )?;
        }
        Ok(DispatcherTmpfilesSync {
            dir: Some(tmpfiles_dir),
            previous,
            changed: !unchanged,
        })
    }

    /// Validates and opens or creates `/var/lib/aetherflow/peer-transcode` for traverse `o+x`
    /// markers. Unlike `ensure_system_dir`, allows the `/var/lib/aetherflow` ancestor to be owned
    /// by either `root` or `aetherflow` (matching `aetherflow-api.service`'s `StateDirectory=`),
    /// while requiring the marker directory itself to be `0750 root:root` with no symlinks.
    fn validate_marker_dir(
        &self,
        path: &Path,
        dir: &ReceiptDirectory,
    ) -> Result<(), PeerTranscodeError> {
        dir.verify().map_err(|err| {
            PeerTranscodeError::Runtime(format!(
                "Marker directory verification failed for {}: {err}",
                path.display()
            ))
        })?;
        if let Some(uid) = self.config.expected_uid {
            let leaf_meta = dir.file().metadata().map_err(|err| {
                PeerTranscodeError::Runtime(format!(
                    "Cannot stat marker directory {}: {err}",
                    path.display()
                ))
            })?;
            if leaf_meta.uid() != uid {
                return Err(PeerTranscodeError::Runtime(format!(
                    "Marker directory {} is owned by uid {}, expected uid {uid}",
                    path.display(),
                    leaf_meta.uid()
                )));
            }
            let mut allowed_owners = vec![uid];
            if let Some(af_uid) = self.resolve_aetherflow_uid() {
                if !allowed_owners.contains(&af_uid) {
                    allowed_owners.push(af_uid);
                }
            }
            dir.verify_owners(&allowed_owners).map_err(|err| {
                PeerTranscodeError::Runtime(format!(
                    "Marker directory {} has unexpected ancestor owner: {err}",
                    path.display()
                ))
            })?;
        }
        let anchor = self
            .config
            .fs_root
            .as_deref()
            .unwrap_or_else(|| Path::new("/"));
        if let Ok(rel) = path.strip_prefix(anchor) {
            let components: Vec<&OsStr> = rel
                .components()
                .filter_map(|comp| match comp {
                    Component::Normal(name) => Some(name),
                    _ => None,
                })
                .collect();
            if components.len() > 1 {
                let mut allowed_owners = Vec::new();
                if let Some(uid) = self.config.expected_uid {
                    allowed_owners.push(uid);
                    if let Some(af_uid) = self.resolve_aetherflow_uid() {
                        if !allowed_owners.contains(&af_uid) {
                            allowed_owners.push(af_uid);
                        }
                    }
                }
                let mut cursor = anchor.to_path_buf();
                for name in &components[..components.len() - 1] {
                    cursor.push(name);
                    let Some(anc_dir) =
                        ReceiptDirectory::open_existing(&cursor).map_err(|err| {
                            PeerTranscodeError::Runtime(format!(
                                "Refusing unsafe marker ancestor directory {}: {err}",
                                cursor.display()
                            ))
                        })?
                    else {
                        return Err(PeerTranscodeError::Runtime(format!(
                            "Marker ancestor directory {} disappeared",
                            cursor.display()
                        )));
                    };
                    if !allowed_owners.is_empty() {
                        anc_dir.verify_owners(&allowed_owners).map_err(|err| {
                            PeerTranscodeError::Runtime(format!(
                                "Marker ancestor directory {} has unexpected owner: {err}",
                                cursor.display()
                            ))
                        })?;
                    }
                    let meta = anc_dir.file().metadata().map_err(|err| {
                        PeerTranscodeError::Runtime(format!(
                            "Cannot stat marker ancestor directory {}: {err}",
                            cursor.display()
                        ))
                    })?;
                    let perm = meta.mode() & 0o7777;
                    if perm & 0o6002 != 0 {
                        return Err(PeerTranscodeError::Runtime(format!(
                            "Refusing overly permissive marker ancestor directory {} (mode {perm:04o})",
                            cursor.display()
                        )));
                    }
                }
            }
        }
        let meta = dir.file().metadata().map_err(|err| {
            PeerTranscodeError::Runtime(format!(
                "Cannot stat marker directory {}: {err}",
                path.display()
            ))
        })?;
        if !meta.is_dir() {
            return Err(PeerTranscodeError::Runtime(format!(
                "{} is not a directory",
                path.display()
            )));
        }
        let effective_forbidden =
            if self.config.expected_uid.is_none() && self.config.fs_root.is_some() {
                0o7007
            } else {
                0o7027
            };
        let perm = meta.mode() & 0o7777;
        if perm & effective_forbidden != 0 {
            return Err(PeerTranscodeError::Runtime(format!(
                "Refusing overly permissive marker directory {} (mode {perm:04o})",
                path.display()
            )));
        }
        Ok(())
    }

    fn open_existing_marker_dir(&self) -> Result<Option<ReceiptDirectory>, PeerTranscodeError> {
        let path = &self.config.transcode_marker_dir;
        let dir = ReceiptDirectory::open_existing(path).map_err(|err| {
            PeerTranscodeError::Runtime(format!(
                "Refusing unsafe or inaccessible marker directory {}: {err}",
                path.display()
            ))
        })?;
        if let Some(ref directory) = dir {
            self.validate_marker_dir(path, directory)?;
        }
        Ok(dir)
    }

    fn ensure_marker_dir(&self) -> Result<ReceiptDirectory, PeerTranscodeError> {
        let path = &self.config.transcode_marker_dir;
        if let Some(existing) = self.open_existing_marker_dir()? {
            return Ok(existing);
        }
        let dir = ReceiptDirectory::open_confined(path, true, 0o750).map_err(|err| {
            PeerTranscodeError::Runtime(format!(
                "Refusing unsafe or inaccessible marker directory {}: {err}",
                path.display()
            ))
        })?;
        enforce_root_ownership_and_mode(dir.file(), 0o750).map_err(|err| {
            PeerTranscodeError::Runtime(format!(
                "Failed securing marker directory {}: {err}",
                path.display()
            ))
        })?;
        self.validate_marker_dir(path, &dir)?;
        Ok(dir)
    }

    /// Safely creates any missing strict parent directories of `canonical_path` as `0755 root:root`
    /// without following symlinks. Returns the disk paths of newly created directories in
    /// parent-before-child order so callers can clean up empty directories on rollback.
    fn ensure_mount_parent_dirs_0755(
        &self,
        canonical_path: &str,
    ) -> Result<Vec<PathBuf>, PeerTranscodeError> {
        let parent_logical = Path::new(canonical_path)
            .parent()
            .filter(|p| *p != Path::new("/") && !p.as_os_str().is_empty());
        let Some(parent_logical) = parent_logical else {
            return Ok(Vec::new());
        };
        let anchor = self
            .config
            .fs_root
            .as_deref()
            .unwrap_or_else(|| Path::new("/"));
        let mut cursor = anchor.to_path_buf();
        let mut created = Vec::new();
        for comp in parent_logical.components() {
            let Component::Normal(seg) = comp else {
                continue;
            };
            cursor.push(seg);
            match fs::symlink_metadata(&cursor) {
                Ok(meta) => {
                    if meta.file_type().is_symlink() {
                        return Err(PeerTranscodeError::InvalidInput(format!(
                            "Refusing symlink along mount parent path '{canonical_path}'"
                        )));
                    }
                    if !meta.file_type().is_dir() {
                        return Err(PeerTranscodeError::Conflict(format!(
                            "Refusing non-directory entry along mount parent path '{canonical_path}'"
                        )));
                    }
                }
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                    let dir = ReceiptDirectory::open_confined(&cursor, true, 0o755).map_err(
                        |create_err| {
                            PeerTranscodeError::Runtime(format!(
                                "Failed creating mount parent directory '{}': {create_err}",
                                self.logical_path(&cursor)
                            ))
                        },
                    )?;
                    enforce_root_ownership_and_mode(dir.file(), 0o755).map_err(|perm_err| {
                        PeerTranscodeError::Runtime(format!(
                            "Failed securing mount parent directory '{}': {perm_err}",
                            self.logical_path(&cursor)
                        ))
                    })?;
                    created.push(cursor.clone());
                }
                Err(err) => {
                    return Err(PeerTranscodeError::Runtime(format!(
                        "Cannot inspect mount parent directory '{}': {err}",
                        self.logical_path(&cursor)
                    )));
                }
            }
        }
        Ok(created)
    }

    /// Implements Charter decision 4: if `canonical_path` is a strict descendant of a registered
    /// app's `cache_root` that already exists, is owned by another account, and denies traverse
    /// (`0o1`) to the worker user, adds ONLY `o+x` (`0o001`) to that `cache_root` and records a
    /// managed marker under `/var/lib/aetherflow/peer-transcode/`. Returns `Ok(Some(app))` when a
    /// new marker and `o+x` bit were applied by this call.
    fn ensure_app_cache_root_traversable_locked(
        &self,
        canonical_path: &str,
    ) -> Result<Option<TranscodeAppId>, PeerTranscodeError> {
        let Some(app) = app_for_path(canonical_path) else {
            return Ok(None);
        };
        let cache_root_logical = app.descriptor().cache_root;
        if canonical_path == cache_root_logical {
            return Ok(None);
        }
        let cache_root_disk = self.resolve_host_path(cache_root_logical);
        let Some(cache_dir) = ReceiptDirectory::open_existing(&cache_root_disk).map_err(|err| {
            PeerTranscodeError::Conflict(format!(
                "Refusing unsafe app cache root '{cache_root_logical}': {err}"
            ))
        })?
        else {
            return Ok(None);
        };
        let meta = cache_dir.file().metadata().map_err(|err| {
            PeerTranscodeError::Runtime(format!(
                "Cannot stat app cache root '{cache_root_logical}': {err}"
            ))
        })?;
        let mode = meta.mode() & 0o7777;
        // If o+x is already set, never overwrite/claim ownership of a pre-existing bit.
        if (mode & 0o001) != 0 {
            return Ok(None);
        }

        let denies_worker_traverse = match self.resolve_worker_effective_identity() {
            Some((worker_uid, worker_gids)) => {
                meta.uid() != worker_uid
                    && !mode_grants_any_gid(
                        meta.mode(),
                        meta.uid(),
                        meta.gid(),
                        worker_uid,
                        &worker_gids,
                        0o1,
                    )
            }
            None => {
                // Worker fallback user not created yet (e.g. mounts provisioned before worker
                // unit). Any non-root directory without o+x will deny traverse to `af-transcode`.
                meta.uid() != 0 || (mode & 0o001) == 0
            }
        };
        if !denies_worker_traverse {
            return Ok(None);
        }

        let marker_dir = self.ensure_marker_dir()?;
        let marker_name = traverse_marker_file_name(app);
        let marker_content = render_traverse_marker_file(app, cache_root_logical);
        self.write_managed_file_atomic(
            &marker_dir,
            &marker_name,
            marker_content.as_bytes(),
            0o600,
        )?;
        let new_mode = mode | 0o001;
        if unsafe { libc::fchmod(cache_dir.file().as_raw_fd(), new_mode as libc::mode_t) } != 0 {
            let os_err = std::io::Error::last_os_error();
            let _ = self.delete_managed_file_checked(&marker_dir, &marker_name);
            return Err(PeerTranscodeError::Runtime(format!(
                "Failed adding traverse bit (o+x) to '{cache_root_logical}': {os_err}"
            )));
        }
        Ok(Some(app))
    }

    /// Lists the managed transcode NFS and writable bind `.mount` units in the held `systemd_dir`.
    fn managed_worker_mounts_locked(
        &self,
        systemd_dir: &ReceiptDirectory,
    ) -> Result<Vec<ManagedWorkerMountPath>, PeerTranscodeError> {
        let names = systemd_dir.names().map_err(|err| {
            PeerTranscodeError::Runtime(format!(
                "Cannot scan systemd directory {}: {err}",
                self.config.systemd_dir.display()
            ))
        })?;
        Ok(names
            .iter()
            .filter_map(|name| name.to_str())
            .filter(|name| name.ends_with(".mount"))
            .filter_map(|name| {
                let bytes = self
                    .read_managed_file_checked(systemd_dir, name, false)
                    .ok()??;
                extract_managed_worker_mount_path(&bytes)
            })
            .collect())
    }

    /// Collects all `Where=` paths of managed `# AetherFlow-Peer-Purpose: transcode` `.mount`
    /// units currently present in `systemd_dir`.
    fn collect_managed_transcode_mount_paths_locked(
        &self,
        systemd_dir: &ReceiptDirectory,
    ) -> Result<BTreeSet<String>, PeerTranscodeError> {
        Ok(self
            .managed_worker_mounts_locked(systemd_dir)?
            .into_iter()
            .filter(|mount| mount.is_transcode_mount)
            .map(|mount| mount.where_path)
            .collect())
    }

    /// Restores `o-x` on `app`'s `cache_root` and removes its traverse marker when no managed
    /// transcode mount remains strictly beneath `app.descriptor().cache_root`. Returns the
    /// deleted marker bytes if a marker was removed (for rollback on reload failure).
    fn maybe_restore_app_cache_root_traverse_locked(
        &self,
        systemd_dir: &ReceiptDirectory,
        app: TranscodeAppId,
    ) -> Result<Option<Vec<u8>>, PeerTranscodeError> {
        let cache_root_logical = app.descriptor().cache_root;
        let remaining = self.collect_managed_transcode_mount_paths_locked(systemd_dir)?;
        if remaining
            .iter()
            .any(|p| is_strict_descendant_path(p, cache_root_logical))
        {
            return Ok(None);
        }
        let Some(marker_dir) = self.open_existing_marker_dir()? else {
            return Ok(None);
        };
        let marker_name = traverse_marker_file_name(app);
        let Some(prev_marker) = self.read_managed_file_checked(&marker_dir, &marker_name, true)?
        else {
            return Ok(None);
        };
        let cache_root_disk = self.resolve_host_path(cache_root_logical);
        if let Ok(Some(cache_dir)) = ReceiptDirectory::open_existing(&cache_root_disk) {
            if let Ok(meta) = cache_dir.file().metadata() {
                let mode = meta.mode() & 0o7777;
                if (mode & 0o001) != 0 {
                    let restored_mode = mode & !0o001;
                    if unsafe {
                        libc::fchmod(cache_dir.file().as_raw_fd(), restored_mode as libc::mode_t)
                    } != 0
                    {
                        return Err(PeerTranscodeError::Runtime(format!(
                            "Failed restoring traverse bit (o-x) on '{cache_root_logical}': {}",
                            std::io::Error::last_os_error()
                        )));
                    }
                }
            }
        }
        let _ = self.delete_managed_file_checked(&marker_dir, &marker_name)?;
        Ok(Some(prev_marker))
    }

    fn reapply_traverse_marker_after_rollback(
        &self,
        app: TranscodeAppId,
        marker_bytes: &[u8],
    ) -> Result<(), PeerTranscodeError> {
        let cache_root_logical = app.descriptor().cache_root;
        let marker_dir = self.ensure_marker_dir()?;
        let marker_name = traverse_marker_file_name(app);
        self.write_managed_file_atomic(&marker_dir, &marker_name, marker_bytes, 0o600)?;
        let cache_root_disk = self.resolve_host_path(cache_root_logical);
        if let Ok(Some(cache_dir)) = ReceiptDirectory::open_existing(&cache_root_disk) {
            if let Ok(meta) = cache_dir.file().metadata() {
                let mode = meta.mode() & 0o7777;
                if (mode & 0o001) == 0 {
                    let _ = unsafe {
                        libc::fchmod(cache_dir.file().as_raw_fd(), (mode | 0o001) as libc::mode_t)
                    };
                }
            }
        }
        Ok(())
    }

    fn is_dispatcher_installed_locked(&self) -> Result<bool, PeerTranscodeError> {
        if let Some(tmpfiles_dir) =
            self.open_existing_system_dir(&self.config.tmpfiles_dir, 0o6022)?
        {
            if entry_at(
                tmpfiles_dir.file(),
                OsStr::new(TRANSCODE_TMPFILES_CONF_NAME),
            )
            .is_ok()
            {
                return Ok(true);
            }
        }
        match ReceiptDirectory::open_existing(&self.config.dispatcher_runtime_dir) {
            Ok(Some(_)) => Ok(true),
            Ok(None) => Ok(false),
            Err(err) => Err(PeerTranscodeError::Conflict(format!(
                "Refusing unsafe dispatcher runtime directory {}: {err}",
                self.config.dispatcher_runtime_dir.display()
            ))),
        }
    }

    fn is_worker_unit_installed_locked(&self) -> bool {
        match ReceiptDirectory::open_existing(&self.config.systemd_dir) {
            Ok(Some(dir)) => self
                .read_managed_file_checked(&dir, PEER_TRANSCODE_WORKER_UNIT, true)
                .ok()
                .flatten()
                .is_some(),
            _ => false,
        }
    }

    fn collect_managed_worker_paths_locked(
        &self,
        systemd_dir: &ReceiptDirectory,
    ) -> Result<(BTreeSet<String>, BTreeSet<String>), PeerTranscodeError> {
        let mut rw_paths = BTreeSet::new();
        let mut transcode_mount_paths = BTreeSet::new();
        for mount in self.managed_worker_mounts_locked(systemd_dir)? {
            if mount.is_transcode_mount {
                transcode_mount_paths.insert(mount.where_path.clone());
            }
            rw_paths.insert(mount.where_path);
        }
        Ok((rw_paths, transcode_mount_paths))
    }

    /// Synchronizes `af-transcode-worker.service.d/30-aetherflow-transcode-paths.conf` from all
    /// currently managed transcode NFS `.mount` units and writable bind `.mount` units.
    /// Returns `Ok(true)` if the drop-in was created, updated, or removed.
    fn sync_worker_transcode_paths_dropin_locked(
        &self,
        systemd_dir: &ReceiptDirectory,
    ) -> Result<bool, PeerTranscodeError> {
        let (rw_paths, transcode_mount_paths) =
            self.collect_managed_worker_paths_locked(systemd_dir)?;
        let dropin_dir_path = self
            .config
            .systemd_dir
            .join(format!("{PEER_TRANSCODE_WORKER_UNIT}.d"));
        if rw_paths.is_empty() {
            let Some(dropin_dir) = self.open_existing_system_dir(&dropin_dir_path, 0o6022)? else {
                return Ok(false);
            };
            let removed = self
                .delete_managed_file_checked(&dropin_dir, WORKER_TRANSCODE_PATHS_DROPIN_NAME)?
                .is_some();
            return Ok(removed);
        }
        let dropin_dir = self.ensure_system_dir(&dropin_dir_path, 0o755, 0o6022)?;
        let prev =
            self.read_managed_file_checked(&dropin_dir, WORKER_TRANSCODE_PATHS_DROPIN_NAME, true)?;
        let rendered = render_worker_transcode_paths_dropin(&rw_paths, &transcode_mount_paths);
        if prev.as_deref() == Some(rendered.as_bytes()) {
            return Ok(false);
        }
        self.write_managed_file_atomic(
            &dropin_dir,
            WORKER_TRANSCODE_PATHS_DROPIN_NAME,
            rendered.as_bytes(),
            0o644,
        )?;
        Ok(true)
    }

    /// Restarts `af-transcode-worker.service` ONLY if its managed unit is installed AND currently
    /// active. Callers must NOT hold any mount unit lock when calling this method.
    async fn maybe_restart_active_worker(&self) -> Result<(), PeerTranscodeError> {
        let _worker_guard = self.acquire_unit_lock(PEER_TRANSCODE_WORKER_UNIT).await?;
        let installed = {
            let (_mem_guard, _file_lock) = self.acquire_transcode_read_locks().await?;
            self.is_worker_unit_installed_locked()
        };
        if !installed {
            return Ok(());
        }
        let is_active = match self
            .run_command_with_timeout(
                "systemctl",
                &strings(&["is-active", PEER_TRANSCODE_WORKER_UNIT]),
                self.config.command_timeout,
            )
            .await
        {
            Ok(out) => out.success() && out.stdout.trim() == "active",
            Err(_) => false,
        };
        if is_active {
            let _ = self
                .run_checked_with_timeout(
                    "systemctl",
                    &strings(&["restart", PEER_TRANSCODE_WORKER_UNIT]),
                    self.config.mount_command_timeout,
                )
                .await?;
        }
        Ok(())
    }

    /// Collects the canonical registered/inspected transcode, tmp, and cache directories for `app`.
    fn collect_app_allowed_dirs_locked(&self, app: TranscodeAppId) -> BTreeSet<String> {
        let desc = app.descriptor();
        let mut exact_allowed: BTreeSet<String> = BTreeSet::new();
        exact_allowed.insert(desc.cache_root.to_string());
        exact_allowed.insert(desc.default_transcode_dir.to_string());
        exact_allowed.insert(desc.default_tmp_dir.to_string());
        exact_allowed.insert(self.logical_path(self.app_tmp_dir_path(app)));
        exact_allowed.insert(self.logical_path(self.app_cache_dir_path(app)));
        match app {
            TranscodeAppId::Jellyfin => {
                if let Ok(p) = self.read_jellyfin_transcoding_temp_path() {
                    exact_allowed.insert(p);
                }
            }
            TranscodeAppId::Silo => {
                if let Ok(p) = self.read_silo_transcode_dir() {
                    exact_allowed.insert(p);
                }
            }
        }
        exact_allowed
    }

    /// Returns `true` when `canonical_path` matches an inspected/registered cache, transcode, or
    /// tmp directory of `app`, OR is a direct single-segment child of `app`'s canonical
    /// `cache_root`.
    fn path_allowed_for_app_locked(&self, app: TranscodeAppId, canonical_path: &str) -> bool {
        if self
            .collect_app_allowed_dirs_locked(app)
            .contains(canonical_path)
        {
            return true;
        }
        let desc = app.descriptor();
        if let Some(sub) = canonical_path.strip_prefix(&format!("{}/", desc.cache_root)) {
            if !sub.is_empty() && !sub.contains('/') && sub != "." && sub != ".." {
                return true;
            }
        }
        false
    }

    /// Enforces the controller-side allowlist for `ExportAppTranscodeDirs` and legacy
    /// `ExportTranscodeDirs`: every exported entry's path must belong to a registered app's
    /// inspected transcode/tmp/cache directories (or direct child of its `cache_root`), AND its
    /// `(uid, gid)` must match that registered app's resolved non-root service account on this
    /// host.
    fn validate_export_entry_for_registered_apps_locked(
        &self,
        entry: &TranscodeExportEntry,
    ) -> Result<(), PeerTranscodeError> {
        let mut matching_apps = Vec::new();
        for desc in descriptors() {
            if self.path_allowed_for_app_locked(desc.id, &entry.path) {
                matching_apps.push(desc.id);
            }
        }
        if matching_apps.is_empty() {
            return Err(PeerTranscodeError::InvalidInput(format!(
                "Transcode export path '{}' is outside registered app transcode/tmp/cache directories",
                entry.path
            )));
        }
        let mut resolved_identities = Vec::new();
        for app in &matching_apps {
            if let Some((expected_uid, expected_gid)) = self.resolve_app_identity(*app) {
                if expected_uid > 0 && expected_gid > 0 {
                    if entry.uid == expected_uid && entry.gid == expected_gid {
                        return Ok(());
                    }
                    resolved_identities
                        .push(format!("{} ({expected_uid}:{expected_gid})", app.as_str()));
                }
            }
        }
        if resolved_identities.is_empty() {
            let app_names: Vec<&str> = matching_apps.iter().map(|app| app.as_str()).collect();
            return Err(PeerTranscodeError::InvalidInput(format!(
                "Transcode export path '{}' belongs to registered app(s) [{}] whose service account is not installed on this host",
                entry.path,
                app_names.join(", ")
            )));
        }
        Err(PeerTranscodeError::InvalidInput(format!(
            "Transcode export entry '{}' uid:gid {}:{} does not match registered app service account [{}]",
            entry.path,
            entry.uid,
            entry.gid,
            resolved_identities.join(", ")
        )))
    }

    /// Enforces the worker-side allowlist for `MountTranscodeDirs` and `RemoveTranscodeMounts`
    /// (Charter decision 8): every path must match an inspected cache/transcode/tmp directory of a
    /// registered app OR be a direct single-segment child of any registered app's canonical
    /// `cache_root` (`/var/cache/jellyfin/*`, `/var/cache/silo/*`).
    fn validate_worker_transcode_mount_path(
        &self,
        canonical_path: &str,
    ) -> Result<(), PeerTranscodeError> {
        if descriptors().any(|desc| self.path_allowed_for_app_locked(desc.id, canonical_path)) {
            return Ok(());
        }
        Err(PeerTranscodeError::InvalidInput(format!(
            "Transcode mount path '{canonical_path}' is outside the worker registered-app cache/transcode allowlist"
        )))
    }

    /// Enforces the explicit allowlist on controller-holds-media `BindMedia` target paths (`to`
    /// outside `/mnt/af-peers/`).
    fn validate_bind_media_target_allowlist(
        &self,
        canonical_to: &str,
    ) -> Result<(), PeerTranscodeError> {
        if has_sensitive_dot_segment(canonical_to) {
            return Err(PeerTranscodeError::InvalidInput(format!(
                "Refusing sensitive bind target path '{canonical_to}'"
            )));
        }
        for extra in &self.config.extra_bind_media_roots {
            if let Some(norm) = normalize_allowed_root_entry(&extra.to_string_lossy()) {
                if canonical_to == norm || is_strict_descendant_path(canonical_to, &norm) {
                    return Ok(());
                }
            }
        }
        let env_raw = env::var("AF_ALLOWED_FS_ROOTS").ok();
        if let Some(env_roots) = parse_allowed_bind_media_roots_env(env_raw.as_deref()) {
            if env_roots
                .iter()
                .any(|root| canonical_to == root || is_strict_descendant_path(canonical_to, root))
            {
                return Ok(());
            }
            return Err(PeerTranscodeError::InvalidInput(format!(
                "Bind target '{canonical_to}' is outside allowed AF_ALLOWED_FS_ROOTS media roots"
            )));
        }
        if DEFAULT_BIND_MEDIA_ROOTS
            .iter()
            .any(|root| is_strict_descendant_path(canonical_to, root))
        {
            return Ok(());
        }
        Err(PeerTranscodeError::InvalidInput(format!(
            "Bind target '{canonical_to}' is outside allowed media roots"
        )))
    }

    fn dir_has_entries(&self, canonical_abs: &str) -> Result<bool, PeerTranscodeError> {
        let resolved = self.resolve_host_path(canonical_abs);
        match fs::read_dir(&resolved) {
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(err) => Err(PeerTranscodeError::Runtime(format!(
                "Cannot inspect directory '{canonical_abs}': {err}"
            ))),
            Ok(mut iter) => match iter.next() {
                None => Ok(false),
                Some(Ok(_)) => Ok(true),
                Some(Err(err)) => Err(PeerTranscodeError::Runtime(format!(
                    "Cannot read entries of directory '{canonical_abs}': {err}"
                ))),
            },
        }
    }

    fn resolve_dir_st_dev(
        &self,
        canonical_abs: &str,
        dir: &ReceiptDirectory,
    ) -> Result<u64, PeerTranscodeError> {
        let meta = dir.file().metadata().map_err(|err| {
            PeerTranscodeError::Runtime(format!("Cannot stat directory '{canonical_abs}': {err}"))
        })?;
        Ok(meta.dev())
    }

    // ─────────────────────────────────────────────────────────────────────────
    // Operations
    // ─────────────────────────────────────────────────────────────────────────

    fn is_shim_installed_locked(&self) -> bool {
        match ReceiptDirectory::open_existing(&self.config.shim_dir) {
            Ok(Some(dir)) => {
                let ffmpeg_ok = match entry_at(dir.file(), OsStr::new("ffmpeg")) {
                    Ok(st) => {
                        (st.st_mode & libc::S_IFMT) == libc::S_IFREG
                            && (st.st_mode & 0o111) != 0
                            && (st.st_mode & 0o002) == 0
                    }
                    Err(_) => false,
                };
                let ffprobe_ok = match entry_at(dir.file(), OsStr::new("ffprobe")) {
                    Ok(st) => (st.st_mode & libc::S_IFMT) == libc::S_IFLNK,
                    Err(_) => false,
                };
                ffmpeg_ok && ffprobe_ok
            }
            _ => false,
        }
    }

    /// Inspects an app's managed drop-in and env file on disk, returning
    /// `(dropin_enabled, dropin_has_ffmpeg_env, dropin_has_transcode_group)`.
    fn inspect_app_dropin_state_locked(
        &self,
        app: TranscodeAppId,
        shim_path: &str,
    ) -> (bool, bool, bool) {
        let desc = app.descriptor();
        let dropin_dir_path = self.app_dropin_dir_path(app);
        let ffmpeg_env_logical = self.app_ffmpeg_env_logical_path(app);
        let expected_ffmpeg_env_line = format!(
            "EnvironmentFile=-{}",
            escape_systemd_specifiers(&ffmpeg_env_logical)
        );
        let expected_env_entry_line = match desc.shim_wiring {
            ShimWiring::JellyfinFfmpegOpt => format!("JELLYFIN_FFMPEG_OPT=--ffmpeg={shim_path}"),
            ShimWiring::SiloFfmpegPathEnv => format!("{}={shim_path}", desc.ffmpeg_env_var),
        };
        match ReceiptDirectory::open_existing(&dropin_dir_path) {
            Ok(Some(dir)) => {
                let conf_text = self
                    .read_managed_file_checked(&dir, APP_TRANSCODE_DROPIN_NAME, true)
                    .ok()
                    .flatten()
                    .and_then(|bytes| String::from_utf8(bytes).ok());
                let conf_has_env = conf_text.as_deref().is_some_and(|text| {
                    text.lines()
                        .any(|line| line.trim() == expected_ffmpeg_env_line)
                });
                let has_tc_group = conf_text
                    .as_deref()
                    .is_some_and(systemd_unit_has_transcode_group);
                let enabled = match desc.shim_wiring {
                    ShimWiring::JellyfinFfmpegOpt => conf_text
                        .as_deref()
                        .is_some_and(|text| text.contains("Environment=JELLYFIN_FFMPEG=")),
                    ShimWiring::SiloFfmpegPathEnv => conf_has_env,
                };
                let env_has_shim = enabled
                    && conf_has_env
                    && self
                        .read_managed_file_checked(&dir, APP_FFMPEG_ENV_NAME, true)
                        .ok()
                        .flatten()
                        .and_then(|bytes| String::from_utf8(bytes).ok())
                        .is_some_and(|text| {
                            text.lines()
                                .any(|line| line.trim() == expected_env_entry_line)
                        });
                (enabled, env_has_shim, has_tc_group)
            }
            _ => (false, false, false),
        }
    }

    /// Read-only inspection of Jellyfin transcode paths, shim/drop-in/worker state, and UID/GID.
    pub async fn inspect_jellyfin_paths(
        &self,
    ) -> Result<JellyfinTranscodePaths, PeerTranscodeError> {
        let (
            transcoding_temp_path,
            tmp_dir,
            cache_dir,
            shim_path,
            shim_installed,
            dropin_enabled,
            dropin_has_ffmpeg_env,
            dropin_has_tc_group,
            worker_unit_installed,
            jellyfin_uid,
            jellyfin_gid,
            shim_access_issue,
            transcode_env_path,
            transcode_env_access_issue,
        ) = {
            let (_mem_guard, _file_lock) = self.acquire_transcode_read_locks().await?;

            let transcoding_temp_path = self.read_jellyfin_transcoding_temp_path()?;
            let tmp_dir = self.logical_path(&self.config.jellyfin_tmp_dir);
            let cache_dir = self.logical_path(&self.config.jellyfin_cache_dir);
            let shim_disk = self.config.shim_dir.join("ffmpeg");
            let shim_path = self.logical_path(&shim_disk);

            let shim_installed = self.is_shim_installed_locked();
            let (dropin_enabled, dropin_has_ffmpeg_env, dropin_has_tc_group) =
                self.inspect_app_dropin_state_locked(TranscodeAppId::Jellyfin, &shim_path);

            let worker_unit_installed = self.is_worker_unit_installed_locked();
            let (jellyfin_uid, jellyfin_gid) = match self.resolve_jellyfin_identity() {
                Some((u, g)) => (Some(u), Some(g)),
                None => (None, None),
            };
            let installed =
                jellyfin_uid.is_some() || self.is_app_unit_file_present(TranscodeAppId::Jellyfin);
            let shim_access_issue = if shim_installed && (installed || dropin_enabled) {
                self.shim_access_issue()
            } else {
                None
            };
            let (transcode_env_path, transcode_env_access_issue) = if (installed || dropin_enabled)
                && (dropin_enabled || shim_installed || worker_unit_installed)
            {
                let effective_env_disk =
                    self.configured_transcode_env_file_for_app(TranscodeAppId::Jellyfin);
                (
                    Some(self.logical_path(&effective_env_disk)),
                    self.transcode_env_access_issue_for_app(
                        TranscodeAppId::Jellyfin,
                        &effective_env_disk,
                        dropin_enabled,
                        dropin_has_tc_group,
                    ),
                )
            } else {
                (None, None)
            };

            (
                transcoding_temp_path,
                tmp_dir,
                cache_dir,
                shim_path,
                shim_installed,
                dropin_enabled,
                dropin_has_ffmpeg_env,
                dropin_has_tc_group,
                worker_unit_installed,
                jellyfin_uid,
                jellyfin_gid,
                shim_access_issue,
                transcode_env_path,
                transcode_env_access_issue,
            )
        };

        let (proc_running, jellyfin_running_ffmpeg, missing_transcode_group) = if dropin_enabled {
            self.app_running_state(TranscodeAppId::Jellyfin).await
        } else {
            (false, None, false)
        };
        let needs_adopt_shim = dropin_enabled
            && dropin_has_ffmpeg_env
            && shim_installed
            && shim_access_issue.is_none()
            && jellyfin_running_ffmpeg
                .as_deref()
                .map(str::trim)
                .is_some_and(|p| !p.is_empty() && p != shim_path.trim());
        let needs_adopt_group = dropin_enabled
            && dropin_has_ffmpeg_env
            && dropin_has_tc_group
            && shim_installed
            && shim_access_issue.is_none()
            && proc_running
            && missing_transcode_group;
        let jellyfin_restart_required = needs_adopt_shim || needs_adopt_group;

        let worker_unit_active = if worker_unit_installed {
            self.is_service_active(PEER_TRANSCODE_WORKER_UNIT).await
        } else {
            false
        };

        Ok(JellyfinTranscodePaths {
            transcoding_temp_path,
            tmp_dir,
            cache_dir,
            shim_path,
            shim_installed,
            dropin_enabled,
            worker_unit_installed,
            worker_unit_active,
            jellyfin_uid,
            jellyfin_gid,
            jellyfin_running_ffmpeg,
            shim_access_issue,
            transcode_env_path,
            transcode_env_access_issue,
            jellyfin_restart_required,
        })
    }

    /// Ensures the `af-transcode` group, `/run/aetherflow-transcode` (`0750`,
    /// `aetherflow:af-transcode` when root), `/etc/aetherflow-transcode/transcode.env` (`0640`,
    /// `root:af-transcode`), `/etc/tmpfiles.d/aetherflow-transcode.conf`,
    /// `aetherflow-api.service.d/20-aetherflow-transcode.conf` (`SupplementaryGroups=af-transcode`),
    /// and `aetherflow-runner.service.d/20-aetherflow-transcode.conf`. Also idempotently migrates
    /// any existing managed Jellyfin drop-in and repairs its companion `20-aetherflow-transcode.env`.
    pub async fn ensure_dispatcher_dir(
        &self,
    ) -> Result<TranscodeMutationReport, PeerTranscodeError> {
        struct DispatcherDirChanges {
            changed: bool,
            api_dropin_changed: bool,
            tmpfiles_changed: bool,
            runner_dropin_changed: bool,
            jf_dropin_changed: bool,
            jf_env_changed: bool,
            prev_tmpfiles: Option<Vec<u8>>,
            prev_api_dropin: Option<Vec<u8>>,
            prev_runner_dropin: Option<Vec<u8>>,
            prev_jf_dropin: Option<Vec<u8>>,
            prev_jf_env: Option<Vec<u8>>,
        }

        let transcode_env_logical = self.transcode_env_logical_path()?;
        let jf_env_logical = self.jellyfin_ffmpeg_env_logical_path();
        let shim_logical = self.logical_path(&self.config.shim_dir.join("ffmpeg"));
        let _unit_guard = self.acquire_unit_lock(API_SERVICE_UNIT).await?;
        let _ = self.ensure_transcode_access_group().await?;

        let state = {
            let (_mem_guard, _file_lock) = self.acquire_transcode_write_locks(true).await?;

            // Pre-validate existing managed files before mutating anything.
            let tmpfiles_dir = self.ensure_system_dir(&self.config.tmpfiles_dir, 0o755, 0o6022)?;
            let _ =
                self.read_managed_file_checked(&tmpfiles_dir, TRANSCODE_TMPFILES_CONF_NAME, true)?;
            let api_dropin_dir_path = self
                .config
                .systemd_dir
                .join(format!("{API_SERVICE_UNIT}.d"));
            let api_dropin_dir = self.ensure_system_dir(&api_dropin_dir_path, 0o755, 0o6022)?;
            let prev_api_dropin =
                self.read_managed_file_checked(&api_dropin_dir, API_TRANSCODE_DROPIN_NAME, true)?;
            let runner_dropin_dir_path = self
                .config
                .systemd_dir
                .join(format!("{RUNNER_SERVICE_UNIT}.d"));
            let runner_dropin_dir =
                self.ensure_system_dir(&runner_dropin_dir_path, 0o755, 0o6022)?;
            let prev_runner_dropin = self.read_managed_file_checked(
                &runner_dropin_dir,
                RUNNER_TRANSCODE_DROPIN_NAME,
                true,
            )?;

            // Pre-validate any existing managed Jellyfin drop-in and its companion `.env` file
            // before mutating dispatcher state so unmanaged or unsafe `.env` files are refused
            // cleanly without partial writes.
            let jf_dropin_dir_path = self.jellyfin_dropin_dir_path();
            let jf_migration_plan = if let Some(jf_dir) =
                self.open_existing_system_dir(&jf_dropin_dir_path, 0o6022)?
            {
                match self.read_managed_file_checked(&jf_dir, JELLYFIN_TRANSCODE_DROPIN_NAME, true)
                {
                    Ok(Some(existing_conf)) => {
                        if std::str::from_utf8(&existing_conf).is_ok_and(|text| {
                            text.contains("Environment=JELLYFIN_FFMPEG=")
                                || text.contains(JELLYFIN_FFMPEG_ENV_NAME)
                                || systemd_unit_has_transcode_group(text)
                        }) {
                            let prev_jf_env = self.read_managed_file_checked(
                                &jf_dir,
                                JELLYFIN_FFMPEG_ENV_NAME,
                                true,
                            )?;
                            let rendered_jf_conf = render_jellyfin_transcode_dropin(
                                &transcode_env_logical,
                                &jf_env_logical,
                            );
                            let rendered_jf_env = render_jellyfin_ffmpeg_env_file(&shim_logical);
                            Some((
                                jf_dir,
                                existing_conf,
                                prev_jf_env,
                                rendered_jf_conf,
                                rendered_jf_env,
                            ))
                        } else {
                            None
                        }
                    }
                    Ok(None) | Err(PeerTranscodeError::UnmanagedFile(_)) => None,
                    Err(err) => return Err(err),
                }
            } else {
                None
            };

            let env_created = self.ensure_transcode_env_file()?;

            // Ensure dispatcher runtime directory safely without following symlinks.
            let existed = ReceiptDirectory::open_existing(&self.config.dispatcher_runtime_dir)
                .map_err(|err| {
                    PeerTranscodeError::Conflict(format!(
                        "Refusing unsafe dispatcher runtime directory {}: {err}",
                        self.config.dispatcher_runtime_dir.display()
                    ))
                })?
                .is_some();
            let runtime_dir =
                ReceiptDirectory::open_confined(&self.config.dispatcher_runtime_dir, true, 0o750)
                    .map_err(|err| {
                    PeerTranscodeError::Runtime(format!(
                        "Failed ensuring dispatcher runtime directory {}: {err}",
                        self.config.dispatcher_runtime_dir.display()
                    ))
                })?;
            let mut dir_changed = !existed;
            let before_meta = runtime_dir.file().metadata().map_err(|err| {
                PeerTranscodeError::Runtime(format!(
                    "Cannot stat dispatcher runtime directory: {err}"
                ))
            })?;
            if running_as_root() {
                let af_uid = self.resolve_aetherflow_uid().ok_or_else(|| {
                    PeerTranscodeError::NotFound(
                        "System user 'aetherflow' is required for dispatcher runtime directory"
                            .to_string(),
                    )
                })?;
                let tc_gid = self.resolve_transcode_access_gid().ok_or_else(|| {
                    PeerTranscodeError::NotFound(format!(
                        "System group '{TRANSCODE_ACCESS_GROUP}' is required for dispatcher runtime directory"
                    ))
                })?;
                if before_meta.uid() != af_uid || before_meta.gid() != tc_gid {
                    if unsafe { libc::fchown(runtime_dir.file().as_raw_fd(), af_uid, tc_gid) } != 0
                    {
                        return Err(PeerTranscodeError::Runtime(format!(
                            "Failed setting aetherflow:{TRANSCODE_ACCESS_GROUP} ownership on dispatcher runtime dir: {}",
                            std::io::Error::last_os_error()
                        )));
                    }
                    dir_changed = true;
                }
            }
            if (before_meta.mode() & 0o7777) != 0o750 {
                if unsafe { libc::fchmod(runtime_dir.file().as_raw_fd(), 0o750) } != 0 {
                    return Err(PeerTranscodeError::Runtime(format!(
                        "Failed setting 0750 mode on dispatcher runtime dir: {}",
                        std::io::Error::last_os_error()
                    )));
                }
                dir_changed = true;
            }

            let DispatcherTmpfilesSync {
                previous: prev_tmpfiles,
                changed: tmpfiles_changed,
                ..
            } = self.sync_dispatcher_tmpfiles_locked(true)?;

            let api_dropin_rendered = render_api_transcode_dropin(&transcode_env_logical);
            let api_dropin_changed =
                prev_api_dropin.as_deref() != Some(api_dropin_rendered.as_bytes());
            if api_dropin_changed {
                if let Err(err) = self.write_managed_file_atomic(
                    &api_dropin_dir,
                    API_TRANSCODE_DROPIN_NAME,
                    api_dropin_rendered.as_bytes(),
                    0o644,
                ) {
                    if tmpfiles_changed {
                        let _ = self.restore_managed_file_after_failure(
                            &tmpfiles_dir,
                            TRANSCODE_TMPFILES_CONF_NAME,
                            prev_tmpfiles.as_deref(),
                            0o644,
                        );
                    }
                    return Err(err);
                }
            }

            let runner_dropin_rendered = render_runner_transcode_dropin(&transcode_env_logical);
            let runner_dropin_changed =
                prev_runner_dropin.as_deref() != Some(runner_dropin_rendered.as_bytes());
            if runner_dropin_changed {
                if let Err(err) = self.write_managed_file_atomic(
                    &runner_dropin_dir,
                    RUNNER_TRANSCODE_DROPIN_NAME,
                    runner_dropin_rendered.as_bytes(),
                    0o644,
                ) {
                    if api_dropin_changed {
                        let _ = self.restore_managed_file_after_failure(
                            &api_dropin_dir,
                            API_TRANSCODE_DROPIN_NAME,
                            prev_api_dropin.as_deref(),
                            0o644,
                        );
                    }
                    if tmpfiles_changed {
                        let _ = self.restore_managed_file_after_failure(
                            &tmpfiles_dir,
                            TRANSCODE_TMPFILES_CONF_NAME,
                            prev_tmpfiles.as_deref(),
                            0o644,
                        );
                    }
                    return Err(err);
                }
            }

            // Idempotent migration/repair of an already-enabled managed Jellyfin drop-in and its
            // companion `20-aetherflow-transcode.env` file.
            let mut jf_dropin_changed = false;
            let mut jf_env_changed = false;
            let mut prev_jf_dropin: Option<Vec<u8>> = None;
            let mut prev_jf_env: Option<Vec<u8>> = None;
            if let Some((jf_dir, existing_conf, existing_env, rendered_jf_conf, rendered_jf_env)) =
                jf_migration_plan
            {
                let env_needs_write = existing_env.as_deref() != Some(rendered_jf_env.as_bytes());
                let conf_needs_write = existing_conf.as_slice() != rendered_jf_conf.as_bytes();
                // Write the companion env file first so systemd never observes a drop-in
                // referencing a missing env file.
                if env_needs_write {
                    if let Err(err) = self.write_managed_file_atomic(
                        &jf_dir,
                        JELLYFIN_FFMPEG_ENV_NAME,
                        rendered_jf_env.as_bytes(),
                        0o644,
                    ) {
                        if runner_dropin_changed {
                            let _ = self.restore_managed_file_after_failure(
                                &runner_dropin_dir,
                                RUNNER_TRANSCODE_DROPIN_NAME,
                                prev_runner_dropin.as_deref(),
                                0o644,
                            );
                        }
                        if api_dropin_changed {
                            let _ = self.restore_managed_file_after_failure(
                                &api_dropin_dir,
                                API_TRANSCODE_DROPIN_NAME,
                                prev_api_dropin.as_deref(),
                                0o644,
                            );
                        }
                        if tmpfiles_changed {
                            let _ = self.restore_managed_file_after_failure(
                                &tmpfiles_dir,
                                TRANSCODE_TMPFILES_CONF_NAME,
                                prev_tmpfiles.as_deref(),
                                0o644,
                            );
                        }
                        return Err(err);
                    }
                    prev_jf_env = existing_env;
                    jf_env_changed = true;
                }
                if conf_needs_write {
                    if let Err(err) = self.write_managed_file_atomic(
                        &jf_dir,
                        JELLYFIN_TRANSCODE_DROPIN_NAME,
                        rendered_jf_conf.as_bytes(),
                        0o644,
                    ) {
                        if jf_env_changed {
                            let _ = self.restore_managed_file_after_failure(
                                &jf_dir,
                                JELLYFIN_FFMPEG_ENV_NAME,
                                prev_jf_env.as_deref(),
                                0o644,
                            );
                        }
                        if runner_dropin_changed {
                            let _ = self.restore_managed_file_after_failure(
                                &runner_dropin_dir,
                                RUNNER_TRANSCODE_DROPIN_NAME,
                                prev_runner_dropin.as_deref(),
                                0o644,
                            );
                        }
                        if api_dropin_changed {
                            let _ = self.restore_managed_file_after_failure(
                                &api_dropin_dir,
                                API_TRANSCODE_DROPIN_NAME,
                                prev_api_dropin.as_deref(),
                                0o644,
                            );
                        }
                        if tmpfiles_changed {
                            let _ = self.restore_managed_file_after_failure(
                                &tmpfiles_dir,
                                TRANSCODE_TMPFILES_CONF_NAME,
                                prev_tmpfiles.as_deref(),
                                0o644,
                            );
                        }
                        return Err(err);
                    }
                    prev_jf_dropin = Some(existing_conf);
                    jf_dropin_changed = true;
                }
            }

            let changed = dir_changed
                || tmpfiles_changed
                || api_dropin_changed
                || runner_dropin_changed
                || jf_dropin_changed
                || jf_env_changed
                || env_created;
            DispatcherDirChanges {
                changed,
                api_dropin_changed,
                tmpfiles_changed,
                runner_dropin_changed,
                jf_dropin_changed,
                jf_env_changed,
                prev_tmpfiles,
                prev_api_dropin,
                prev_runner_dropin,
                prev_jf_dropin,
                prev_jf_env,
            }
        };

        let jf_migrated = state.jf_dropin_changed || state.jf_env_changed;
        if state.api_dropin_changed || state.runner_dropin_changed || jf_migrated || state.changed {
            if let Err(reload_err) = self
                .run_checked_with_timeout(
                    "systemctl",
                    &strings(&["daemon-reload"]),
                    self.config.command_timeout,
                )
                .await
            {
                if let Ok((_mem_guard, _file_lock)) =
                    self.acquire_transcode_write_locks(false).await
                {
                    if jf_migrated {
                        if let Ok(Some(dir)) =
                            self.open_existing_system_dir(&self.jellyfin_dropin_dir_path(), 0o6022)
                        {
                            if state.jf_dropin_changed {
                                let _ = self.restore_managed_file_after_failure(
                                    &dir,
                                    JELLYFIN_TRANSCODE_DROPIN_NAME,
                                    state.prev_jf_dropin.as_deref(),
                                    0o644,
                                );
                            }
                            if state.jf_env_changed {
                                let _ = self.restore_managed_file_after_failure(
                                    &dir,
                                    JELLYFIN_FFMPEG_ENV_NAME,
                                    state.prev_jf_env.as_deref(),
                                    0o644,
                                );
                            }
                        }
                    }
                    if state.runner_dropin_changed {
                        if let Ok(Some(dir)) = self.open_existing_system_dir(
                            &self
                                .config
                                .systemd_dir
                                .join(format!("{RUNNER_SERVICE_UNIT}.d")),
                            0o6022,
                        ) {
                            let _ = self.restore_managed_file_after_failure(
                                &dir,
                                RUNNER_TRANSCODE_DROPIN_NAME,
                                state.prev_runner_dropin.as_deref(),
                                0o644,
                            );
                        }
                    }
                    if state.api_dropin_changed {
                        if let Ok(Some(dir)) = self.open_existing_system_dir(
                            &self
                                .config
                                .systemd_dir
                                .join(format!("{API_SERVICE_UNIT}.d")),
                            0o6022,
                        ) {
                            let _ = self.restore_managed_file_after_failure(
                                &dir,
                                API_TRANSCODE_DROPIN_NAME,
                                state.prev_api_dropin.as_deref(),
                                0o644,
                            );
                        }
                    }
                    if state.tmpfiles_changed {
                        if let Ok(Some(dir)) =
                            self.open_existing_system_dir(&self.config.tmpfiles_dir, 0o6022)
                        {
                            let _ = self.restore_managed_file_after_failure(
                                &dir,
                                TRANSCODE_TMPFILES_CONF_NAME,
                                state.prev_tmpfiles.as_deref(),
                                0o644,
                            );
                        }
                    }
                }
                return Err(PeerTranscodeError::Runtime(format!(
                    "systemctl daemon-reload failed after configuring dispatcher directory; previous config restored ({reload_err})"
                )));
            }
        }

        let mut units = vec![
            API_SERVICE_UNIT.to_string(),
            RUNNER_SERVICE_UNIT.to_string(),
        ];
        let mut paths = vec![
            self.logical_path(&self.config.dispatcher_runtime_dir),
            transcode_env_logical,
            format!(
                "{}/{TRANSCODE_TMPFILES_CONF_NAME}",
                self.logical_path(&self.config.tmpfiles_dir)
            ),
            format!(
                "{}/{API_SERVICE_UNIT}.d/{API_TRANSCODE_DROPIN_NAME}",
                self.logical_path(&self.config.systemd_dir)
            ),
            format!(
                "{}/{RUNNER_SERVICE_UNIT}.d/{RUNNER_TRANSCODE_DROPIN_NAME}",
                self.logical_path(&self.config.systemd_dir)
            ),
        ];
        if jf_migrated {
            units.push(JELLYFIN_SERVICE_UNIT.to_string());
            if state.jf_dropin_changed {
                paths.push(format!(
                    "{}/{JELLYFIN_SERVICE_UNIT}.d/{JELLYFIN_TRANSCODE_DROPIN_NAME}",
                    self.logical_path(&self.config.systemd_dir)
                ));
            }
            if state.jf_env_changed {
                paths.push(jf_env_logical);
            }
        }

        Ok(TranscodeMutationReport {
            changed: state.changed,
            detail: if state.changed {
                "Configured dispatcher runtime directory, transcode.env, tmpfiles.d rule, and API/runner drop-ins"
                    .to_string()
            } else {
                "Dispatcher runtime directory and drop-ins are already configured".to_string()
            },
            units,
            paths,
            api_restart_required: state.api_dropin_changed,
        })
    }

    /// Atomically installs the verified `af-transcode` binary as `<shim_dir>/ffmpeg` (`0755`)
    /// and symlinks `<shim_dir>/ffprobe` to the validated real `ffprobe`, ensuring the
    /// `af-transcode` group exists and idempotently migrating existing runtime/env group ownership.
    pub async fn install_shim(&self) -> Result<TranscodeMutationReport, PeerTranscodeError> {
        let src_bin = self.resolve_verified_transcode_binary()?;
        let (_real_ffprobe_disk, real_ffprobe_target) = self.resolve_validated_real_ffprobe()?;
        let _ = self.ensure_transcode_access_group().await?;

        let (_mem_guard, _file_lock) = self.acquire_transcode_write_locks(true).await?;
        let shim_dir = self.ensure_system_dir(&self.config.shim_dir, 0o755, 0o6022)?;
        let dirs_changed = self.ensure_shim_dirs_traversable(&shim_dir)?;
        let group_migrated = self.migrate_existing_transcode_group_ownership_locked()?;

        // Open source binary without following a final symlink and re-validate on the open FD.
        let mut src_file = fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
            .open(&src_bin)
            .map_err(|err| {
                PeerTranscodeError::InvalidInput(format!(
                    "Cannot safely open af-transcode binary '{}': {err}",
                    src_bin.display()
                ))
            })?;
        let src_meta = src_file.metadata().map_err(|err| {
            PeerTranscodeError::Runtime(format!("Cannot stat af-transcode binary: {err}"))
        })?;
        let src_mode = src_meta.permissions().mode();
        if !src_meta.is_file() || src_mode & 0o111 == 0 || src_mode & 0o002 != 0 {
            return Err(PeerTranscodeError::InvalidInput(format!(
                "af-transcode binary '{}' failed executable/permission safety verification",
                src_bin.display()
            )));
        }
        if src_meta.len() == 0 || src_meta.len() > MAX_SHIM_BINARY_BYTES {
            return Err(PeerTranscodeError::InvalidInput(format!(
                "af-transcode binary '{}' has invalid size ({} bytes)",
                src_bin.display(),
                src_meta.len()
            )));
        }

        // Pre-validate existing target entries so we never replace a symlink at `ffmpeg` or an
        // unmanaged non-symlink file at `ffprobe`.
        let ffmpeg_os = OsStr::new("ffmpeg");
        let ffprobe_os = OsStr::new("ffprobe");

        let existing_ffmpeg = match entry_at(shim_dir.file(), ffmpeg_os) {
            Ok(st) => {
                if (st.st_mode & libc::S_IFMT) != libc::S_IFREG || st.st_nlink != 1 {
                    return Err(PeerTranscodeError::Conflict(
                        "Refusing to replace symlink, non-regular, or hard-linked file at shim ffmpeg path"
                            .to_string(),
                    ));
                }
                let f = shim_dir
                    .open_file(ffmpeg_os, libc::O_RDONLY, 0)
                    .map_err(|err| {
                        PeerTranscodeError::Conflict(format!(
                            "Refusing unsafe existing shim binary: {err}"
                        ))
                    })?;
                Some(f)
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => None,
            Err(err) => {
                return Err(PeerTranscodeError::Runtime(format!(
                    "Cannot stat shim ffmpeg entry: {err}"
                )));
            }
        };

        let existing_ffprobe_target = match entry_at(shim_dir.file(), ffprobe_os) {
            Ok(st) => {
                if (st.st_mode & libc::S_IFMT) != libc::S_IFLNK {
                    return Err(PeerTranscodeError::UnmanagedFile(
                        "Refusing to overwrite non-symlink file at shim ffprobe path".to_string(),
                    ));
                }
                Some(readlink_at(shim_dir.file(), ffprobe_os).map_err(|err| {
                    PeerTranscodeError::Runtime(format!(
                        "Cannot read existing shim ffprobe symlink: {err}"
                    ))
                })?)
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => None,
            Err(err) => {
                return Err(PeerTranscodeError::Runtime(format!(
                    "Cannot stat shim ffprobe entry: {err}"
                )));
            }
        };

        // Read source binary and compute digest.
        let mut src_bytes = Vec::with_capacity(src_meta.len() as usize);
        Read::by_ref(&mut src_file)
            .take(MAX_SHIM_BINARY_BYTES.saturating_add(1))
            .read_to_end(&mut src_bytes)
            .map_err(|err| {
                PeerTranscodeError::Runtime(format!("Failed reading af-transcode binary: {err}"))
            })?;
        if src_bytes.is_empty() || src_bytes.len() as u64 > MAX_SHIM_BINARY_BYTES {
            return Err(PeerTranscodeError::InvalidInput(
                "af-transcode binary size is out of bounds".to_string(),
            ));
        }
        let src_digest: [u8; 32] = Sha256::digest(&src_bytes).into();

        let shim_needs_write = match existing_ffmpeg {
            Some(mut prev_file) => {
                let prev_meta = prev_file.metadata().map_err(|err| {
                    PeerTranscodeError::Runtime(format!("Cannot stat existing shim binary: {err}"))
                })?;
                let mode_ok = (prev_meta.mode() & 0o7777) == 0o755;
                let owner_ok = !running_as_root() || (prev_meta.uid() == 0 && prev_meta.gid() == 0);
                let digest_ok = prev_meta.len() == src_bytes.len() as u64
                    && sha256_of_file(&mut prev_file, MAX_SHIM_BINARY_BYTES)
                        .ok()
                        .is_some_and(|(d, _)| d == src_digest);
                !(mode_ok && owner_ok && digest_ok)
            }
            None => true,
        };

        if shim_needs_write {
            // Re-open existing regular file (if any) to bind inode identity across renameat.
            let prev_bound = match shim_dir.open_file(ffmpeg_os, libc::O_RDONLY, 0) {
                Ok(f) => Some(f),
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => None,
                Err(err) => {
                    return Err(PeerTranscodeError::Conflict(format!(
                        "Refusing unsafe existing shim binary: {err}"
                    )));
                }
            };
            let tmp_name = format!(".ffmpeg.tmp.{}", uuid::Uuid::new_v4().simple());
            let tmp_os = OsStr::new(&tmp_name);
            let mut tmp_file = shim_dir
                .open_file(tmp_os, libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL, 0o700)
                .map_err(|err| {
                    PeerTranscodeError::Runtime(format!(
                        "Failed creating temporary shim binary: {err}"
                    ))
                })?;
            let parent_fd = shim_dir.file().as_raw_fd();
            let write_res = (|| -> std::io::Result<()> {
                tmp_file.write_all(&src_bytes)?;
                enforce_root_ownership_and_mode(&tmp_file, 0o755)?;
                tmp_file.sync_all()?;
                shim_dir.verify()?;
                verify_entry(shim_dir.file(), tmp_os, &tmp_file, false)?;
                if let Some(prev) = prev_bound.as_ref() {
                    verify_entry(shim_dir.file(), ffmpeg_os, prev, false)?;
                } else {
                    match entry_at(shim_dir.file(), ffmpeg_os) {
                        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
                        _ => {
                            return Err(std::io::Error::other(
                                "shim binary appeared concurrently during installation",
                            ));
                        }
                    }
                }
                if unsafe {
                    libc::renameat(
                        parent_fd,
                        c_name(tmp_os)?.as_ptr(),
                        parent_fd,
                        c_name(ffmpeg_os)?.as_ptr(),
                    )
                } != 0
                {
                    return Err(std::io::Error::last_os_error());
                }
                shim_dir.verify()?;
                verify_entry(shim_dir.file(), ffmpeg_os, &tmp_file, false)?;
                shim_dir.file().sync_all()
            })();
            if let Err(err) = write_res {
                if let Ok(tmp_c) = c_name(tmp_os) {
                    unsafe {
                        libc::unlinkat(parent_fd, tmp_c.as_ptr(), 0);
                    }
                }
                return Err(PeerTranscodeError::Runtime(format!(
                    "Failed installing transcode shim binary: {err}"
                )));
            }
        }

        let desired_target = real_ffprobe_target.as_os_str();
        let ffprobe_needs_write = existing_ffprobe_target.as_deref() != Some(desired_target);
        if ffprobe_needs_write {
            let tmp_name = format!(".ffprobe.tmp.{}", uuid::Uuid::new_v4().simple());
            let tmp_os = OsStr::new(&tmp_name);
            let parent_fd = shim_dir.file().as_raw_fd();
            let link_res = (|| -> std::io::Result<()> {
                shim_dir.verify()?;
                let target_c = c_name(desired_target)?;
                let tmp_c = c_name(tmp_os)?;
                let dst_c = c_name(ffprobe_os)?;
                if unsafe { libc::symlinkat(target_c.as_ptr(), parent_fd, tmp_c.as_ptr()) } != 0 {
                    return Err(std::io::Error::last_os_error());
                }
                if unsafe { libc::renameat(parent_fd, tmp_c.as_ptr(), parent_fd, dst_c.as_ptr()) }
                    != 0
                {
                    let err = std::io::Error::last_os_error();
                    unsafe {
                        libc::unlinkat(parent_fd, tmp_c.as_ptr(), 0);
                    }
                    return Err(err);
                }
                shim_dir.file().sync_all()
            })();
            if let Err(err) = link_res {
                return Err(PeerTranscodeError::Runtime(format!(
                    "Failed updating shim ffprobe symlink: {err}"
                )));
            }
        }

        // Verify reachability/executability for every installed registered app user so both
        // Jellyfin-only, Silo-only, and dual-app hosts are checked without requiring Jellyfin.
        for app in TranscodeAppId::ALL {
            if self.resolve_app_identity(app).is_some() {
                if let Some(issue) = self.shim_access_issue_for_app(app) {
                    let user = app.descriptor().service_user;
                    return Err(PeerTranscodeError::Conflict(format!(
                        "{issue}. Make every directory above the shim searchable by the {user} user, then retry"
                    )));
                }
            }
        }

        let changed = shim_needs_write || ffprobe_needs_write || dirs_changed || group_migrated;
        Ok(TranscodeMutationReport {
            changed,
            detail: if changed {
                "Installed af-transcode ffmpeg shim and ffprobe symlink".to_string()
            } else {
                "Transcode ffmpeg shim and ffprobe symlink are already up to date".to_string()
            },
            units: Vec::new(),
            paths: vec![
                self.logical_path(&self.config.shim_dir.join("ffmpeg")),
                self.logical_path(&self.config.shim_dir.join("ffprobe")),
            ],
            api_restart_required: false,
        })
    }

    /// Legacy alias for `enable_app(TranscodeAppId::Jellyfin)`.
    pub async fn enable_jellyfin(&self) -> Result<TranscodeMutationReport, PeerTranscodeError> {
        self.enable_app(TranscodeAppId::Jellyfin).await
    }

    /// Legacy alias for `restart_app_if_idle(TranscodeAppId::Jellyfin)`.
    pub async fn restart_jellyfin_if_idle(
        &self,
    ) -> Result<TranscodeMutationReport, PeerTranscodeError> {
        self.restart_app_if_idle(TranscodeAppId::Jellyfin).await
    }

    /// Legacy alias for `disable_app(TranscodeAppId::Jellyfin)`.
    pub async fn disable_jellyfin(&self) -> Result<TranscodeMutationReport, PeerTranscodeError> {
        self.disable_app(TranscodeAppId::Jellyfin).await
    }

    /// Writes hardened managed `/etc/systemd/system/af-transcode-worker.service` (using
    /// `User=jellyfin` when that account exists, else creating and using system user
    /// `af-transcode`; primary `Group=af-transcode`, `SupplementaryGroups=render video af-transcode`
    /// plus `jellyfin` when applicable), ensures `/etc/aetherflow-transcode/transcode.env`,
    /// installs API + runner drop-ins, refreshes any pre-existing managed
    /// `/etc/tmpfiles.d/aetherflow-transcode.conf` without creating one on worker-only hosts,
    /// then runs `daemon-reload` and `enable --now`.
    pub async fn install_worker_unit(&self) -> Result<TranscodeMutationReport, PeerTranscodeError> {
        struct WorkerUnitChanges {
            prev_unit: Option<Vec<u8>>,
            unit_changed: bool,
            prev_api_dropin: Option<Vec<u8>>,
            api_dropin_changed: bool,
            prev_runner_dropin: Option<Vec<u8>>,
            runner_dropin_changed: bool,
            prev_tmpfiles: Option<Vec<u8>>,
            tmpfiles_changed: bool,
            paths_dropin_changed: bool,
            env_created: bool,
        }

        let bin_path = self.resolve_verified_transcode_binary()?;
        let worker_bin = self.stable_worker_exec_binary_path(&bin_path);
        let transcode_env_logical = self.transcode_env_logical_path()?;
        let _ = self.ensure_transcode_access_group().await?;

        let (worker_user, include_jellyfin_group) = if self.resolve_jellyfin_identity().is_some() {
            ("jellyfin", self.resolve_jellyfin_gid().is_some())
        } else {
            self.ensure_worker_fallback_user().await?;
            (TRANSCODE_WORKER_FALLBACK_USER, false)
        };
        let rendered_unit = render_worker_service_unit(
            &worker_bin,
            &transcode_env_logical,
            worker_user,
            include_jellyfin_group,
        )?;

        let _unit_guard = self.acquire_unit_lock(PEER_TRANSCODE_WORKER_UNIT).await?;

        let state = {
            let (_mem_guard, _file_lock) = self.acquire_transcode_write_locks(true).await?;
            let systemd_dir = self.ensure_system_dir(&self.config.systemd_dir, 0o755, 0o6022)?;
            let prev_unit =
                self.read_managed_file_checked(&systemd_dir, PEER_TRANSCODE_WORKER_UNIT, true)?;

            // Pre-validate API, runner, worker paths drop-ins, and any pre-existing dispatcher
            // tmpfiles.d rule before writing any file.
            let api_dropin_dir_path = self
                .config
                .systemd_dir
                .join(format!("{API_SERVICE_UNIT}.d"));
            let api_dropin_dir = self.ensure_system_dir(&api_dropin_dir_path, 0o755, 0o6022)?;
            let _ =
                self.read_managed_file_checked(&api_dropin_dir, API_TRANSCODE_DROPIN_NAME, true)?;
            let runner_dropin_dir_path = self
                .config
                .systemd_dir
                .join(format!("{RUNNER_SERVICE_UNIT}.d"));
            let runner_dropin_dir =
                self.ensure_system_dir(&runner_dropin_dir_path, 0o755, 0o6022)?;
            let _ = self.read_managed_file_checked(
                &runner_dropin_dir,
                RUNNER_TRANSCODE_DROPIN_NAME,
                true,
            )?;
            let worker_dropin_dir_path = self
                .config
                .systemd_dir
                .join(format!("{PEER_TRANSCODE_WORKER_UNIT}.d"));
            if let Some(worker_dropin_dir) =
                self.open_existing_system_dir(&worker_dropin_dir_path, 0o6022)?
            {
                let _ = self.read_managed_file_checked(
                    &worker_dropin_dir,
                    WORKER_TRANSCODE_PATHS_DROPIN_NAME,
                    true,
                )?;
            }
            if let Some(tmpfiles_dir) =
                self.open_existing_system_dir(&self.config.tmpfiles_dir, 0o6022)?
            {
                let _ = self.read_managed_file_checked(
                    &tmpfiles_dir,
                    TRANSCODE_TMPFILES_CONF_NAME,
                    true,
                )?;
            }

            let env_created = self.ensure_transcode_env_file()?;

            let unit_changed = prev_unit.as_deref() != Some(rendered_unit.as_bytes());
            if unit_changed {
                self.write_managed_file_atomic(
                    &systemd_dir,
                    PEER_TRANSCODE_WORKER_UNIT,
                    rendered_unit.as_bytes(),
                    0o644,
                )?;
            }

            let (api_dropin_dir, prev_api_dropin, api_dropin_changed) =
                match self.ensure_api_transcode_dropin_locked(&transcode_env_logical) {
                    Ok(res) => res,
                    Err(err) => {
                        if unit_changed {
                            let _ = self.restore_managed_file_after_failure(
                                &systemd_dir,
                                PEER_TRANSCODE_WORKER_UNIT,
                                prev_unit.as_deref(),
                                0o644,
                            );
                        }
                        return Err(err);
                    }
                };

            let (runner_dropin_dir, prev_runner_dropin, runner_dropin_changed) =
                match self.ensure_runner_transcode_dropin_locked(&transcode_env_logical) {
                    Ok(res) => res,
                    Err(err) => {
                        if api_dropin_changed {
                            let _ = self.restore_managed_file_after_failure(
                                &api_dropin_dir,
                                API_TRANSCODE_DROPIN_NAME,
                                prev_api_dropin.as_deref(),
                                0o644,
                            );
                        }
                        if unit_changed {
                            let _ = self.restore_managed_file_after_failure(
                                &systemd_dir,
                                PEER_TRANSCODE_WORKER_UNIT,
                                prev_unit.as_deref(),
                                0o644,
                            );
                        }
                        return Err(err);
                    }
                };

            let DispatcherTmpfilesSync {
                dir: tmpfiles_dir_opt,
                previous: prev_tmpfiles,
                changed: tmpfiles_changed,
            } = match self.sync_dispatcher_tmpfiles_locked(false) {
                Ok(res) => res,
                Err(err) => {
                    if runner_dropin_changed {
                        let _ = self.restore_managed_file_after_failure(
                            &runner_dropin_dir,
                            RUNNER_TRANSCODE_DROPIN_NAME,
                            prev_runner_dropin.as_deref(),
                            0o644,
                        );
                    }
                    if api_dropin_changed {
                        let _ = self.restore_managed_file_after_failure(
                            &api_dropin_dir,
                            API_TRANSCODE_DROPIN_NAME,
                            prev_api_dropin.as_deref(),
                            0o644,
                        );
                    }
                    if unit_changed {
                        let _ = self.restore_managed_file_after_failure(
                            &systemd_dir,
                            PEER_TRANSCODE_WORKER_UNIT,
                            prev_unit.as_deref(),
                            0o644,
                        );
                    }
                    return Err(err);
                }
            };

            let paths_dropin_changed =
                match self.sync_worker_transcode_paths_dropin_locked(&systemd_dir) {
                    Ok(changed) => changed,
                    Err(err) => {
                        if tmpfiles_changed {
                            if let Some(ref tmpfiles_dir) = tmpfiles_dir_opt {
                                let _ = self.restore_managed_file_after_failure(
                                    tmpfiles_dir,
                                    TRANSCODE_TMPFILES_CONF_NAME,
                                    prev_tmpfiles.as_deref(),
                                    0o644,
                                );
                            }
                        }
                        if runner_dropin_changed {
                            let _ = self.restore_managed_file_after_failure(
                                &runner_dropin_dir,
                                RUNNER_TRANSCODE_DROPIN_NAME,
                                prev_runner_dropin.as_deref(),
                                0o644,
                            );
                        }
                        if api_dropin_changed {
                            let _ = self.restore_managed_file_after_failure(
                                &api_dropin_dir,
                                API_TRANSCODE_DROPIN_NAME,
                                prev_api_dropin.as_deref(),
                                0o644,
                            );
                        }
                        if unit_changed {
                            let _ = self.restore_managed_file_after_failure(
                                &systemd_dir,
                                PEER_TRANSCODE_WORKER_UNIT,
                                prev_unit.as_deref(),
                                0o644,
                            );
                        }
                        return Err(err);
                    }
                };

            WorkerUnitChanges {
                prev_unit,
                unit_changed,
                prev_api_dropin,
                api_dropin_changed,
                prev_runner_dropin,
                runner_dropin_changed,
                prev_tmpfiles,
                tmpfiles_changed,
                paths_dropin_changed,
                env_created,
            }
        };

        let apply_res = async {
            let _ = self
                .run_checked_with_timeout(
                    "systemctl",
                    &strings(&["daemon-reload"]),
                    self.config.command_timeout,
                )
                .await?;
            let _ = self
                .run_checked_with_timeout(
                    "systemctl",
                    &strings(&["enable", "--now", PEER_TRANSCODE_WORKER_UNIT]),
                    self.config.mount_command_timeout,
                )
                .await?;
            if state.unit_changed && state.prev_unit.is_some() {
                let _ = self
                    .run_checked_with_timeout(
                        "systemctl",
                        &strings(&["restart", PEER_TRANSCODE_WORKER_UNIT]),
                        self.config.mount_command_timeout,
                    )
                    .await?;
            }
            Ok::<(), PeerTranscodeError>(())
        }
        .await;

        if let Err(apply_err) = apply_res {
            if let Ok((_mem_guard, _file_lock)) = self.acquire_transcode_write_locks(false).await {
                if state.unit_changed {
                    if let Ok(Some(systemd_dir)) =
                        self.open_existing_system_dir(&self.config.systemd_dir, 0o6022)
                    {
                        let _ = self.restore_managed_file_after_failure(
                            &systemd_dir,
                            PEER_TRANSCODE_WORKER_UNIT,
                            state.prev_unit.as_deref(),
                            0o644,
                        );
                    }
                }
                if state.api_dropin_changed {
                    if let Ok(Some(dir)) = self.open_existing_system_dir(
                        &self
                            .config
                            .systemd_dir
                            .join(format!("{API_SERVICE_UNIT}.d")),
                        0o6022,
                    ) {
                        let _ = self.restore_managed_file_after_failure(
                            &dir,
                            API_TRANSCODE_DROPIN_NAME,
                            state.prev_api_dropin.as_deref(),
                            0o644,
                        );
                    }
                }
                if state.runner_dropin_changed {
                    if let Ok(Some(dir)) = self.open_existing_system_dir(
                        &self
                            .config
                            .systemd_dir
                            .join(format!("{RUNNER_SERVICE_UNIT}.d")),
                        0o6022,
                    ) {
                        let _ = self.restore_managed_file_after_failure(
                            &dir,
                            RUNNER_TRANSCODE_DROPIN_NAME,
                            state.prev_runner_dropin.as_deref(),
                            0o644,
                        );
                    }
                }
                if state.tmpfiles_changed {
                    if let Ok(Some(dir)) =
                        self.open_existing_system_dir(&self.config.tmpfiles_dir, 0o6022)
                    {
                        let _ = self.restore_managed_file_after_failure(
                            &dir,
                            TRANSCODE_TMPFILES_CONF_NAME,
                            state.prev_tmpfiles.as_deref(),
                            0o644,
                        );
                    }
                }
            }
            let _ = self
                .run_command_with_timeout(
                    "systemctl",
                    &strings(&["daemon-reload"]),
                    self.config.command_timeout,
                )
                .await;
            return Err(PeerTranscodeError::Runtime(format!(
                "Failed enabling {PEER_TRANSCODE_WORKER_UNIT}; previous unit state restored ({apply_err})"
            )));
        }

        let changed = state.unit_changed
            || state.api_dropin_changed
            || state.runner_dropin_changed
            || state.tmpfiles_changed
            || state.paths_dropin_changed
            || state.env_created;
        let mut paths = vec![
            format!(
                "{}/{PEER_TRANSCODE_WORKER_UNIT}",
                self.logical_path(&self.config.systemd_dir)
            ),
            transcode_env_logical,
            format!(
                "{}/{API_SERVICE_UNIT}.d/{API_TRANSCODE_DROPIN_NAME}",
                self.logical_path(&self.config.systemd_dir)
            ),
            format!(
                "{}/{RUNNER_SERVICE_UNIT}.d/{RUNNER_TRANSCODE_DROPIN_NAME}",
                self.logical_path(&self.config.systemd_dir)
            ),
        ];
        if state.tmpfiles_changed {
            paths.push(format!(
                "{}/{TRANSCODE_TMPFILES_CONF_NAME}",
                self.logical_path(&self.config.tmpfiles_dir)
            ));
        }
        Ok(TranscodeMutationReport {
            changed,
            detail: if changed {
                format!(
                    "Installed and enabled {PEER_TRANSCODE_WORKER_UNIT} and API/runner drop-ins"
                )
            } else {
                format!(
                    "{PEER_TRANSCODE_WORKER_UNIT} and API/runner drop-ins are already up to date"
                )
            },
            units: vec![
                PEER_TRANSCODE_WORKER_UNIT.to_string(),
                API_SERVICE_UNIT.to_string(),
                RUNNER_SERVICE_UNIT.to_string(),
            ],
            paths,
            api_restart_required: state.api_dropin_changed,
        })
    }

    /// Disables and stops `af-transcode-worker.service`, removes the managed unit file and
    /// `30-aetherflow-transcode-paths.conf`, cleans up `aetherflow-runner.service.d/20-aetherflow-transcode.conf`
    /// when neither dispatcher nor worker remains installed, and reloads systemd.
    pub async fn remove_worker_unit(&self) -> Result<TranscodeMutationReport, PeerTranscodeError> {
        let _unit_guard = self.acquire_unit_lock(PEER_TRANSCODE_WORKER_UNIT).await?;
        let unit_logical = format!(
            "{}/{PEER_TRANSCODE_WORKER_UNIT}",
            self.logical_path(&self.config.systemd_dir)
        );
        let worker_dropin_dir_path = self
            .config
            .systemd_dir
            .join(format!("{PEER_TRANSCODE_WORKER_UNIT}.d"));
        let runner_dropin_dir_path = self
            .config
            .systemd_dir
            .join(format!("{RUNNER_SERVICE_UNIT}.d"));

        let (worker_present, paths_dropin_present, runner_dropin_removable) = {
            let (_mem_guard, _file_lock) = self.acquire_transcode_write_locks(false).await?;
            let Some(systemd_dir) =
                self.open_existing_system_dir(&self.config.systemd_dir, 0o6022)?
            else {
                return Ok(TranscodeMutationReport {
                    changed: false,
                    detail: format!("{PEER_TRANSCODE_WORKER_UNIT} is already absent"),
                    units: Vec::new(),
                    paths: Vec::new(),
                    api_restart_required: false,
                });
            };
            let worker_present = self
                .read_managed_file_checked(&systemd_dir, PEER_TRANSCODE_WORKER_UNIT, true)?
                .is_some();
            let paths_dropin_present =
                match self.open_existing_system_dir(&worker_dropin_dir_path, 0o6022)? {
                    Some(dir) => self
                        .read_managed_file_checked(&dir, WORKER_TRANSCODE_PATHS_DROPIN_NAME, true)?
                        .is_some(),
                    None => false,
                };
            let dispatcher_installed = self.is_dispatcher_installed_locked()?;
            let runner_dropin_removable = if !dispatcher_installed {
                match self.open_existing_system_dir(&runner_dropin_dir_path, 0o6022)? {
                    Some(dir) => self
                        .read_managed_file_checked(&dir, RUNNER_TRANSCODE_DROPIN_NAME, true)?
                        .is_some(),
                    None => false,
                }
            } else {
                false
            };
            (
                worker_present,
                paths_dropin_present,
                runner_dropin_removable,
            )
        };

        if !worker_present && !paths_dropin_present && !runner_dropin_removable {
            return Ok(TranscodeMutationReport {
                changed: false,
                detail: format!("{PEER_TRANSCODE_WORKER_UNIT} is already absent"),
                units: Vec::new(),
                paths: Vec::new(),
                api_restart_required: false,
            });
        }

        if worker_present {
            let _ = self
                .run_checked_with_timeout(
                    "systemctl",
                    &strings(&["disable", "--now", PEER_TRANSCODE_WORKER_UNIT]),
                    self.config.mount_command_timeout,
                )
                .await?;
        }

        let (prev_unit, prev_paths_dropin, prev_runner_dropin) = {
            let (_mem_guard, _file_lock) = self.acquire_transcode_write_locks(false).await?;
            let prev_unit = match self.open_existing_system_dir(&self.config.systemd_dir, 0o6022)? {
                Some(systemd_dir) => {
                    self.delete_managed_file_checked(&systemd_dir, PEER_TRANSCODE_WORKER_UNIT)?
                }
                None => None,
            };
            let prev_paths_dropin =
                match self.open_existing_system_dir(&worker_dropin_dir_path, 0o6022)? {
                    Some(dir) => {
                        self.delete_managed_file_checked(&dir, WORKER_TRANSCODE_PATHS_DROPIN_NAME)?
                    }
                    None => None,
                };
            let prev_runner_dropin = if !self.is_dispatcher_installed_locked()? {
                match self.open_existing_system_dir(&runner_dropin_dir_path, 0o6022)? {
                    Some(dir) => {
                        self.delete_managed_file_checked(&dir, RUNNER_TRANSCODE_DROPIN_NAME)?
                    }
                    None => None,
                }
            } else {
                None
            };
            (prev_unit, prev_paths_dropin, prev_runner_dropin)
        };

        if prev_unit.is_none() && prev_paths_dropin.is_none() && prev_runner_dropin.is_none() {
            return Ok(TranscodeMutationReport {
                changed: false,
                detail: format!("{PEER_TRANSCODE_WORKER_UNIT} is already absent"),
                units: Vec::new(),
                paths: Vec::new(),
                api_restart_required: false,
            });
        }

        if let Err(reload_err) = self
            .run_checked_with_timeout(
                "systemctl",
                &strings(&["daemon-reload"]),
                self.config.command_timeout,
            )
            .await
        {
            if let Ok((_mem_guard, _file_lock)) = self.acquire_transcode_write_locks(false).await {
                if let Some(ref prev) = prev_unit {
                    if let Ok(Some(systemd_dir)) =
                        self.open_existing_system_dir(&self.config.systemd_dir, 0o6022)
                    {
                        let _ = self.write_managed_file_atomic(
                            &systemd_dir,
                            PEER_TRANSCODE_WORKER_UNIT,
                            prev,
                            0o644,
                        );
                    }
                }
                if let Some(ref prev) = prev_paths_dropin {
                    if let Ok(dir) = self.ensure_system_dir(&worker_dropin_dir_path, 0o755, 0o6022)
                    {
                        let _ = self.write_managed_file_atomic(
                            &dir,
                            WORKER_TRANSCODE_PATHS_DROPIN_NAME,
                            prev,
                            0o644,
                        );
                    }
                }
                if let Some(ref prev) = prev_runner_dropin {
                    if let Ok(dir) = self.ensure_system_dir(&runner_dropin_dir_path, 0o755, 0o6022)
                    {
                        let _ = self.write_managed_file_atomic(
                            &dir,
                            RUNNER_TRANSCODE_DROPIN_NAME,
                            prev,
                            0o644,
                        );
                    }
                }
            }
            let _ = self
                .run_command_with_timeout(
                    "systemctl",
                    &strings(&["daemon-reload"]),
                    self.config.command_timeout,
                )
                .await;
            return Err(PeerTranscodeError::Runtime(format!(
                "systemctl daemon-reload failed after removing {PEER_TRANSCODE_WORKER_UNIT}; unit restored ({reload_err})"
            )));
        }

        let mut removed_paths = Vec::new();
        if prev_unit.is_some() {
            removed_paths.push(unit_logical);
        }
        if prev_paths_dropin.is_some() {
            removed_paths.push(format!(
                "{}/{PEER_TRANSCODE_WORKER_UNIT}.d/{WORKER_TRANSCODE_PATHS_DROPIN_NAME}",
                self.logical_path(&self.config.systemd_dir)
            ));
        }
        if prev_runner_dropin.is_some() {
            removed_paths.push(format!(
                "{}/{RUNNER_SERVICE_UNIT}.d/{RUNNER_TRANSCODE_DROPIN_NAME}",
                self.logical_path(&self.config.systemd_dir)
            ));
        }

        Ok(TranscodeMutationReport {
            changed: true,
            detail: format!("Disabled and removed {PEER_TRANSCODE_WORKER_UNIT}"),
            units: vec![PEER_TRANSCODE_WORKER_UNIT.to_string()],
            paths: removed_paths,
            api_restart_required: false,
        })
    }

    /// Legacy wrapper around [`Self::export_app_transcode_dirs`] applying a single `(uid, gid)` to
    /// every path.
    pub async fn export_transcode_dirs(
        &self,
        link_id: &str,
        tunnel_ip: &str,
        uid: u32,
        gid: u32,
        paths: &[String],
    ) -> Result<TranscodeMutationReport, PeerTranscodeError> {
        if uid == 0 || gid == 0 {
            return Err(PeerTranscodeError::InvalidInput(format!(
                "Transcode NFS exports require non-root uid and gid (got uid={uid}, gid={gid})"
            )));
        }
        if paths.is_empty() {
            return Err(PeerTranscodeError::InvalidInput(
                "At least one transcode directory path is required".to_string(),
            ));
        }
        let entries: Vec<TranscodeExportEntry> = paths
            .iter()
            .map(|path| TranscodeExportEntry {
                path: path.clone(),
                uid,
                gid,
            })
            .collect();
        self.export_app_transcode_dirs(link_id, tunnel_ip, &entries)
            .await
    }

    /// Removes `/etc/exports.d/aetherflow-peer-<link_id>-transcode.exports` (without touching P7
    /// media exports) and runs `exportfs -ra`.
    pub async fn remove_transcode_exports(
        &self,
        link_id: &str,
    ) -> Result<TranscodeMutationReport, PeerTranscodeError> {
        let valid_link = validate_link_id(link_id)?;
        let (_mem_guard, _file_lock) = self.acquire_transcode_write_locks(false).await?;

        let file_name = derive_peer_transcode_export_file_name(valid_link)?;
        let exports_logical = format!(
            "{}/{file_name}",
            self.logical_path(&self.config.exports_dir)
        );
        let Some(exports_dir) = self.open_existing_system_dir(&self.config.exports_dir, 0o6022)?
        else {
            return Ok(TranscodeMutationReport {
                changed: false,
                detail: format!("Transcode exports for link '{valid_link}' are already absent"),
                units: Vec::new(),
                paths: Vec::new(),
                api_restart_required: false,
            });
        };
        let Some(previous) = self.delete_managed_file_checked(&exports_dir, &file_name)? else {
            return Ok(TranscodeMutationReport {
                changed: false,
                detail: format!("Transcode exports for link '{valid_link}' are already absent"),
                units: Vec::new(),
                paths: Vec::new(),
                api_restart_required: false,
            });
        };

        if let Err(exportfs_err) = self
            .run_checked_with_timeout("exportfs", &strings(&["-ra"]), self.config.command_timeout)
            .await
        {
            if let Err(rb_err) =
                self.write_managed_file_atomic(&exports_dir, &file_name, &previous, 0o644)
            {
                return Err(PeerTranscodeError::Runtime(format!(
                    "exportfs -ra failed after removing {exports_logical} and rollback failed ({exportfs_err}; rollback: {rb_err})"
                )));
            }
            let _ = self
                .run_command_with_timeout(
                    "exportfs",
                    &strings(&["-ra"]),
                    self.config.command_timeout,
                )
                .await;
            return Err(PeerTranscodeError::Runtime(format!(
                "exportfs -ra failed after removing {exports_logical}; exports restored ({exportfs_err})"
            )));
        }

        Ok(TranscodeMutationReport {
            changed: true,
            detail: format!("Removed transcode exports for link '{valid_link}'"),
            units: Vec::new(),
            paths: vec![exports_logical],
            api_restart_required: false,
        })
    }

    /// Writes managed NFSv4.2 `.mount` units for each allowlisted transcode directory, syncs
    /// `af-transcode-worker.service.d/30-aetherflow-transcode-paths.conf`, runs
    /// `systemctl daemon-reload`, and starts each unit in parent-before-child order under
    /// per-unit locks (releasing the host-wide config lock before slow `systemctl start` calls).
    /// Rolls back started mounts, newly written units, and empty newly created mount directories
    /// on any failure.
    pub async fn mount_transcode_dirs(
        &self,
        link_id: &str,
        tunnel_ip: &str,
        paths: &[String],
    ) -> Result<TranscodeMutationReport, PeerTranscodeError> {
        let valid_link = validate_link_id(link_id)?;
        let valid_ip = validate_tunnel_ip(tunnel_ip, &self.tunnel_cidr)?;
        let validated_paths = validate_transcode_paths_list(paths)?;
        for path in &validated_paths {
            self.validate_worker_transcode_mount_path(path)?;
        }

        let mut specs: Vec<(String, String, String)> = Vec::with_capacity(validated_paths.len());
        for path in &validated_paths {
            let unit_name = derive_systemd_mount_unit(path)?;
            let rendered = render_transcode_nfs_mount_unit(valid_link, valid_ip, path);
            specs.push((path.clone(), unit_name, rendered));
        }

        let unit_refs: Vec<&str> = specs.iter().map(|(_, u, _)| u.as_str()).collect();
        let unit_guards = self.acquire_unit_locks(&unit_refs).await?;

        let (
            previous_states,
            written_indices,
            preexisting_dirs,
            created_parent_dirs,
            added_traverse_apps,
            paths_dropin_changed,
        ) = {
            let (_mem_guard, _file_lock) = self.acquire_transcode_write_locks(true).await?;
            let systemd_dir = self.ensure_system_dir(&self.config.systemd_dir, 0o755, 0o6022)?;

            // Pre-validate every unit and mountpoint before writing anything.
            let mut previous_states: Vec<(String, Option<Vec<u8>>, bool)> =
                Vec::with_capacity(specs.len());
            let mut preexisting_dirs: Vec<bool> = Vec::with_capacity(specs.len());
            for (path, unit_name, rendered) in &specs {
                self.verify_mountpoint_no_symlinks(path)?;
                let resolved = self.resolve_host_path(path);
                preexisting_dirs.push(fs::symlink_metadata(&resolved).is_ok());
                let prev = self.read_managed_file_checked(&systemd_dir, unit_name, true)?;
                let unit_changed = prev.as_deref() != Some(rendered.as_bytes());
                previous_states.push((unit_name.clone(), prev, unit_changed));
            }

            // Prepare missing parent directories (0755 root:root) and add minimal `o+x` traverse
            // bit + marker on pre-existing foreign-owned app cache roots (Charter decision 4).
            let mut created_parent_dirs: Vec<PathBuf> = Vec::new();
            let mut added_traverse_apps: Vec<TranscodeAppId> = Vec::new();
            for (path, _, _) in &specs {
                match self.ensure_mount_parent_dirs_0755(path) {
                    Ok(created) => {
                        for dir in created {
                            if !created_parent_dirs.contains(&dir) {
                                created_parent_dirs.push(dir);
                            }
                        }
                    }
                    Err(err) => {
                        for &app in added_traverse_apps.iter().rev() {
                            let _ = self
                                .maybe_restore_app_cache_root_traverse_locked(&systemd_dir, app);
                        }
                        for dir in created_parent_dirs.iter().rev() {
                            let _ = fs::remove_dir(dir);
                        }
                        return Err(err);
                    }
                }
                match self.ensure_app_cache_root_traversable_locked(path) {
                    Ok(Some(app)) => {
                        if !added_traverse_apps.contains(&app) {
                            added_traverse_apps.push(app);
                        }
                    }
                    Ok(None) => {}
                    Err(err) => {
                        for &app in added_traverse_apps.iter().rev() {
                            let _ = self
                                .maybe_restore_app_cache_root_traverse_locked(&systemd_dir, app);
                        }
                        for dir in created_parent_dirs.iter().rev() {
                            let _ = fs::remove_dir(dir);
                        }
                        return Err(err);
                    }
                }
            }

            let mut written_indices: Vec<usize> = Vec::new();
            for (idx, (_, unit_name, rendered)) in specs.iter().enumerate() {
                if previous_states[idx].2 {
                    if let Err(err) = self.write_managed_file_atomic(
                        &systemd_dir,
                        unit_name,
                        rendered.as_bytes(),
                        0o644,
                    ) {
                        for &w_idx in written_indices.iter().rev() {
                            let (ref name, ref prev, _) = previous_states[w_idx];
                            let _ = self.restore_managed_file_after_failure(
                                &systemd_dir,
                                name,
                                prev.as_deref(),
                                0o644,
                            );
                        }
                        for &app in added_traverse_apps.iter().rev() {
                            let _ = self
                                .maybe_restore_app_cache_root_traverse_locked(&systemd_dir, app);
                        }
                        for dir in created_parent_dirs.iter().rev() {
                            let _ = fs::remove_dir(dir);
                        }
                        return Err(err);
                    }
                    written_indices.push(idx);
                }
            }

            let paths_dropin_changed =
                match self.sync_worker_transcode_paths_dropin_locked(&systemd_dir) {
                    Ok(changed) => changed,
                    Err(err) => {
                        for &w_idx in written_indices.iter().rev() {
                            let (ref name, ref prev, _) = previous_states[w_idx];
                            let _ = self.restore_managed_file_after_failure(
                                &systemd_dir,
                                name,
                                prev.as_deref(),
                                0o644,
                            );
                        }
                        let _ = self.sync_worker_transcode_paths_dropin_locked(&systemd_dir);
                        for &app in added_traverse_apps.iter().rev() {
                            let _ = self
                                .maybe_restore_app_cache_root_traverse_locked(&systemd_dir, app);
                        }
                        for dir in created_parent_dirs.iter().rev() {
                            let _ = fs::remove_dir(dir);
                        }
                        return Err(err);
                    }
                };

            (
                previous_states,
                written_indices,
                preexisting_dirs,
                created_parent_dirs,
                added_traverse_apps,
                paths_dropin_changed,
            )
        };

        let mut started_units: Vec<String> = Vec::new();
        let apply_res = async {
            let _ = self
                .run_checked_with_timeout(
                    "systemctl",
                    &strings(&["daemon-reload"]),
                    self.config.command_timeout,
                )
                .await?;
            for (_, unit_name, _) in &specs {
                let _ = self
                    .run_checked_with_timeout(
                        "systemctl",
                        &strings(&["start", unit_name]),
                        self.config.mount_command_timeout,
                    )
                    .await?;
                started_units.push(unit_name.clone());
            }
            Ok::<(), PeerTranscodeError>(())
        }
        .await;

        if let Err(apply_err) = apply_res {
            for unit_name in started_units.iter().rev() {
                let _ = self
                    .run_command_with_timeout(
                        "systemctl",
                        &strings(&["stop", unit_name]),
                        self.config.mount_command_timeout,
                    )
                    .await;
            }
            if let Ok((_mem_guard, _file_lock)) = self.acquire_transcode_write_locks(false).await {
                if let Ok(Some(systemd_dir)) =
                    self.open_existing_system_dir(&self.config.systemd_dir, 0o6022)
                {
                    for &w_idx in written_indices.iter().rev() {
                        let (ref name, ref prev, _) = previous_states[w_idx];
                        let _ = self.restore_managed_file_after_failure(
                            &systemd_dir,
                            name,
                            prev.as_deref(),
                            0o644,
                        );
                    }
                    let _ = self.sync_worker_transcode_paths_dropin_locked(&systemd_dir);
                    for &app in added_traverse_apps.iter().rev() {
                        let _ =
                            self.maybe_restore_app_cache_root_traverse_locked(&systemd_dir, app);
                    }
                }
                // Remove empty newly created mount directories in child-before-parent order.
                for (idx, (path, _, _)) in specs.iter().enumerate().rev() {
                    if !preexisting_dirs[idx] {
                        let resolved = self.resolve_host_path(path);
                        if fs::symlink_metadata(&resolved)
                            .is_ok_and(|meta| meta.file_type().is_dir())
                        {
                            let _ = fs::remove_dir(&resolved);
                        }
                    }
                }
                for dir in created_parent_dirs.iter().rev() {
                    if fs::symlink_metadata(dir).is_ok_and(|meta| meta.file_type().is_dir()) {
                        let _ = fs::remove_dir(dir);
                    }
                }
            }
            let _ = self
                .run_command_with_timeout(
                    "systemctl",
                    &strings(&["daemon-reload"]),
                    self.config.command_timeout,
                )
                .await;
            return Err(PeerTranscodeError::Runtime(format!(
                "Failed mounting transcode directories for link '{valid_link}'; rolled back unit files ({apply_err})"
            )));
        }

        drop(unit_guards);
        if paths_dropin_changed {
            self.maybe_restart_active_worker().await?;
        }

        let units: Vec<String> = specs.iter().map(|(_, u, _)| u.clone()).collect();
        let changed = !written_indices.is_empty() || !started_units.is_empty();
        Ok(TranscodeMutationReport {
            changed,
            detail: format!(
                "Mounted {} transcode directory unit(s) for link '{valid_link}'",
                units.len()
            ),
            units,
            paths: validated_paths,
            api_restart_required: false,
        })
    }

    /// Stops and removes managed transcode NFS `.mount` units in child-before-parent order,
    /// updates `af-transcode-worker.service.d/30-aetherflow-transcode-paths.conf`, and runs
    /// `systemctl daemon-reload`.
    pub async fn remove_transcode_mounts(
        &self,
        link_id: &str,
        paths: &[String],
    ) -> Result<TranscodeMutationReport, PeerTranscodeError> {
        let valid_link = validate_link_id(link_id)?;
        let mut validated_paths = validate_transcode_paths_list(paths)?;
        for path in &validated_paths {
            self.validate_worker_transcode_mount_path(path)?;
        }
        // Unmount deeper/child mounts before shallower/parent mounts.
        validated_paths.reverse();

        let mut targets: Vec<(String, String)> = Vec::with_capacity(validated_paths.len());
        for path in &validated_paths {
            let unit_name = derive_systemd_mount_unit(path)?;
            targets.push((path.clone(), unit_name));
        }

        let unit_refs: Vec<&str> = targets.iter().map(|(_, u)| u.as_str()).collect();
        let unit_guards = self.acquire_unit_locks(&unit_refs).await?;

        let existing_targets = {
            let (_mem_guard, _file_lock) = self.acquire_transcode_write_locks(false).await?;
            let Some(systemd_dir) =
                self.open_existing_system_dir(&self.config.systemd_dir, 0o6022)?
            else {
                return Ok(TranscodeMutationReport {
                    changed: false,
                    detail: format!("No transcode mount units present for link '{valid_link}'"),
                    units: Vec::new(),
                    paths: Vec::new(),
                    api_restart_required: false,
                });
            };

            // Pre-validate every unit file before stopping or deleting any.
            let mut existing_targets: Vec<(String, String)> = Vec::new();
            for (path, unit_name) in &targets {
                if let Some(bytes) =
                    self.read_managed_file_checked(&systemd_dir, unit_name, true)?
                {
                    if !has_managed_purpose(&bytes, TRANSCODE_MOUNT_PURPOSE_HEADER) {
                        return Err(PeerTranscodeError::Conflict(format!(
                            "Refusing to remove non-transcode mount unit '{unit_name}'"
                        )));
                    }
                    existing_targets.push((path.clone(), unit_name.clone()));
                }
            }
            existing_targets
        };

        if existing_targets.is_empty() {
            return Ok(TranscodeMutationReport {
                changed: false,
                detail: format!("No transcode mount units present for link '{valid_link}'"),
                units: Vec::new(),
                paths: Vec::new(),
                api_restart_required: false,
            });
        }

        let mut deleted: Vec<(String, String, Vec<u8>)> = Vec::new();
        for (path, unit_name) in &existing_targets {
            let _ = self
                .run_checked_with_timeout(
                    "systemctl",
                    &strings(&["stop", unit_name]),
                    self.config.mount_command_timeout,
                )
                .await?;
            let (_mem_guard, _file_lock) = self.acquire_transcode_write_locks(false).await?;
            if let Some(systemd_dir) =
                self.open_existing_system_dir(&self.config.systemd_dir, 0o6022)?
            {
                if let Some(prev) = self.delete_managed_file_checked(&systemd_dir, unit_name)? {
                    deleted.push((path.clone(), unit_name.clone(), prev));
                }
            }
        }

        let (paths_dropin_changed, removed_traverse_markers) = if !deleted.is_empty() {
            let (_mem_guard, _file_lock) = self.acquire_transcode_write_locks(false).await?;
            match self.open_existing_system_dir(&self.config.systemd_dir, 0o6022)? {
                Some(systemd_dir) => {
                    let dropin_changed =
                        self.sync_worker_transcode_paths_dropin_locked(&systemd_dir)?;
                    let touched_apps: BTreeSet<TranscodeAppId> = deleted
                        .iter()
                        .filter_map(|(path, _, _)| app_for_path(path))
                        .collect();
                    let mut removed_markers: Vec<(TranscodeAppId, Vec<u8>)> = Vec::new();
                    for app in touched_apps {
                        if let Some(prev_marker) =
                            self.maybe_restore_app_cache_root_traverse_locked(&systemd_dir, app)?
                        {
                            removed_markers.push((app, prev_marker));
                        }
                    }
                    (dropin_changed, removed_markers)
                }
                None => (false, Vec::new()),
            }
        } else {
            (false, Vec::new())
        };

        if !deleted.is_empty() {
            if let Err(reload_err) = self
                .run_checked_with_timeout(
                    "systemctl",
                    &strings(&["daemon-reload"]),
                    self.config.command_timeout,
                )
                .await
            {
                if let Ok((_mem_guard, _file_lock)) =
                    self.acquire_transcode_write_locks(false).await
                {
                    if let Ok(Some(systemd_dir)) =
                        self.open_existing_system_dir(&self.config.systemd_dir, 0o6022)
                    {
                        for (_, unit_name, prev) in deleted.iter().rev() {
                            let _ = self.write_managed_file_atomic(
                                &systemd_dir,
                                unit_name,
                                prev,
                                0o644,
                            );
                        }
                        let _ = self.sync_worker_transcode_paths_dropin_locked(&systemd_dir);
                    }
                    for (app, marker_bytes) in &removed_traverse_markers {
                        let _ = self.reapply_traverse_marker_after_rollback(*app, marker_bytes);
                    }
                }
                let _ = self
                    .run_command_with_timeout(
                        "systemctl",
                        &strings(&["daemon-reload"]),
                        self.config.command_timeout,
                    )
                    .await;
                return Err(PeerTranscodeError::Runtime(format!(
                    "systemctl daemon-reload failed after removing transcode mount units; units restored ({reload_err})"
                )));
            }
        }

        drop(unit_guards);
        if paths_dropin_changed {
            self.maybe_restart_active_worker().await?;
        }

        let removed_units: Vec<String> = deleted.iter().map(|(_, u, _)| u.clone()).collect();
        let removed_paths: Vec<String> = deleted.iter().map(|(p, _, _)| p.clone()).collect();
        Ok(TranscodeMutationReport {
            changed: !removed_units.is_empty(),
            detail: format!(
                "Stopped and removed {} transcode mount unit(s) for link '{valid_link}'",
                removed_units.len()
            ),
            units: removed_units,
            paths: removed_paths,
            api_restart_required: false,
        })
    }

    /// Writes a managed systemd bind `.mount` unit (`Type=none`, `Options=bind,ro|rw,nosuid,nodev`)
    /// without calling-link confinement. Prefer [`Self::bind_media_with_link`] when the calling
    /// peer's mount segment is known.
    pub async fn bind_media(
        &self,
        from: &str,
        to: &str,
        writable: bool,
    ) -> Result<TranscodeMutationReport, PeerTranscodeError> {
        self.bind_media_with_link(from, to, writable, None).await
    }

    /// Writes a managed systemd bind `.mount` unit (`Type=none`, `Options=bind,ro|rw,nosuid,nodev`),
    /// enforcing bidirectional allowlists, optional calling-link segment confinement, empty-dir
    /// protection on `to`, conditional `BindsTo=`/`After=` on backing `/mnt/af-peers/<link>/<export>`
    /// NFS mounts, and dynamic `30-aetherflow-transcode-paths.conf` syncing.
    pub async fn bind_media_with_link(
        &self,
        from: &str,
        to: &str,
        writable: bool,
        calling_link_segment: Option<&str>,
    ) -> Result<TranscodeMutationReport, PeerTranscodeError> {
        let valid_from = validate_canonical_path_syntax(from, true)?;
        let valid_to = validate_canonical_path_syntax(to, true)?;
        if valid_from == valid_to {
            return Err(PeerTranscodeError::InvalidInput(
                "Bind media source and destination paths must differ".to_string(),
            ));
        }

        let confined_seg = match calling_link_segment {
            Some(seg) => Some(
                validate_peer_mount_segment(seg)
                    .map_err(|err| PeerTranscodeError::InvalidInput(err.to_string()))?,
            ),
            None => None,
        };

        let from_is_peer = is_under_peer_mounts_root(&valid_from);
        let to_is_peer = is_under_peer_mounts_root(&valid_to);
        let backing_mount_unit = match (from_is_peer, to_is_peer) {
            // Worker-holds-media: local source -> `/mnt/af-peers/<link>/<export>(/...)`
            (false, true) => {
                if has_sensitive_dot_segment(&valid_from) {
                    return Err(PeerTranscodeError::InvalidInput(format!(
                        "Refusing sensitive bind source path '{valid_from}'"
                    )));
                }
                let (to_link_seg, _) = extract_peer_mount_segments(&valid_to)?;
                if let Some(expected_seg) = confined_seg {
                    if to_link_seg != expected_seg {
                        return Err(PeerTranscodeError::InvalidInput(format!(
                            "Bind destination '{valid_to}' lies outside calling link segment '{expected_seg}'"
                        )));
                    }
                }
                None
            }
            // Controller-holds-media: `/mnt/af-peers/<link>/<export>(/...)` -> allowed local media root
            (true, false) => {
                let (from_link_seg, _) = extract_peer_mount_segments(&valid_from)?;
                if let Some(expected_seg) = confined_seg {
                    if from_link_seg != expected_seg {
                        return Err(PeerTranscodeError::InvalidInput(format!(
                            "Bind source '{valid_from}' lies outside calling link segment '{expected_seg}'"
                        )));
                    }
                }
                self.validate_bind_media_target_allowlist(&valid_to)?;
                derive_backing_peer_nfs_mount_unit(&valid_from)?
            }
            (true, true) => {
                return Err(PeerTranscodeError::InvalidInput(format!(
                    "Refusing bind mount with both source and destination under {DEFAULT_PEER_MOUNTS_ROOT}"
                )));
            }
            (false, false) => {
                return Err(PeerTranscodeError::InvalidInput(format!(
                    "BindMedia requires exactly one of 'from' or 'to' to lie under {DEFAULT_PEER_MOUNTS_ROOT}/<link>/<export>"
                )));
            }
        };

        let unit_name = derive_systemd_mount_unit(&valid_to)?;
        let unit_guard = self.acquire_unit_lock(&unit_name).await?;

        // Phase 1: pre-validate source/target and check non-empty target directory under short lock.
        let need_active_bind_check = {
            let (_mem_guard, _file_lock) = self.acquire_transcode_write_locks(true).await?;
            let _ = self.open_verified_local_directory(&valid_from)?;
            self.verify_mountpoint_no_symlinks(&valid_to)?;
            let systemd_dir = self.ensure_system_dir(&self.config.systemd_dir, 0o755, 0o6022)?;
            let previous = self.read_managed_file_checked(&systemd_dir, &unit_name, true)?;
            if self.dir_has_entries(&valid_to)? {
                let is_managed_bind = previous
                    .as_deref()
                    .is_some_and(|prev| is_managed_bind_unit_for_path(prev, &valid_to));
                if !is_managed_bind {
                    return Err(PeerTranscodeError::Conflict(format!(
                        "Refusing to bind over non-empty directory '{valid_to}'"
                    )));
                }
                true
            } else {
                false
            }
        };

        if need_active_bind_check {
            let active = match self
                .run_command_with_timeout(
                    "systemctl",
                    &strings(&["is-active", &unit_name]),
                    self.config.command_timeout,
                )
                .await
            {
                Ok(out) => out.success() && out.stdout.trim() == "active",
                Err(_) => false,
            };
            if !active {
                return Err(PeerTranscodeError::Conflict(format!(
                    "Refusing to bind over non-empty directory '{valid_to}' (unit {unit_name} is not active)"
                )));
            }
        }

        // Phase 2: write unit file and sync worker ReadWritePaths drop-in under short lock.
        let rendered = render_bind_media_mount_unit(
            &valid_from,
            &valid_to,
            writable,
            backing_mount_unit.as_deref(),
        );
        let (previous, unit_changed, paths_dropin_changed) = {
            let (_mem_guard, _file_lock) = self.acquire_transcode_write_locks(true).await?;
            let _ = self.open_verified_local_directory(&valid_from)?;
            self.verify_mountpoint_no_symlinks(&valid_to)?;
            let systemd_dir = self.ensure_system_dir(&self.config.systemd_dir, 0o755, 0o6022)?;
            let previous = self.read_managed_file_checked(&systemd_dir, &unit_name, true)?;
            if !need_active_bind_check && self.dir_has_entries(&valid_to)? {
                return Err(PeerTranscodeError::Conflict(format!(
                    "Refusing to bind over non-empty directory '{valid_to}'"
                )));
            }
            let unit_changed = previous.as_deref() != Some(rendered.as_bytes());
            if unit_changed {
                self.write_managed_file_atomic(
                    &systemd_dir,
                    &unit_name,
                    rendered.as_bytes(),
                    0o644,
                )?;
            }
            let paths_dropin_changed =
                match self.sync_worker_transcode_paths_dropin_locked(&systemd_dir) {
                    Ok(changed) => changed,
                    Err(err) => {
                        if unit_changed {
                            let _ = self.restore_managed_file_after_failure(
                                &systemd_dir,
                                &unit_name,
                                previous.as_deref(),
                                0o644,
                            );
                            let _ = self.sync_worker_transcode_paths_dropin_locked(&systemd_dir);
                        }
                        return Err(err);
                    }
                };
            (previous, unit_changed, paths_dropin_changed)
        };

        let apply_res = async {
            let _ = self
                .run_checked_with_timeout(
                    "systemctl",
                    &strings(&["daemon-reload"]),
                    self.config.command_timeout,
                )
                .await?;
            let _ = self
                .run_checked_with_timeout(
                    "systemctl",
                    &strings(&["start", &unit_name]),
                    self.config.mount_command_timeout,
                )
                .await?;
            Ok::<(), PeerTranscodeError>(())
        }
        .await;

        if let Err(apply_err) = apply_res {
            if unit_changed {
                if let Ok((_mem_guard, _file_lock)) =
                    self.acquire_transcode_write_locks(false).await
                {
                    if let Ok(Some(systemd_dir)) =
                        self.open_existing_system_dir(&self.config.systemd_dir, 0o6022)
                    {
                        let _ = self.restore_managed_file_after_failure(
                            &systemd_dir,
                            &unit_name,
                            previous.as_deref(),
                            0o644,
                        );
                        let _ = self.sync_worker_transcode_paths_dropin_locked(&systemd_dir);
                    }
                }
                let _ = self
                    .run_command_with_timeout(
                        "systemctl",
                        &strings(&["daemon-reload"]),
                        self.config.command_timeout,
                    )
                    .await;
            }
            return Err(PeerTranscodeError::Runtime(format!(
                "Failed starting bind mount unit {unit_name}; rolled back unit file ({apply_err})"
            )));
        }

        drop(unit_guard);
        if paths_dropin_changed {
            self.maybe_restart_active_worker().await?;
        }

        Ok(TranscodeMutationReport {
            changed: true,
            detail: format!("Bound media directory '{valid_from}' to '{valid_to}' via {unit_name}"),
            units: vec![unit_name],
            paths: vec![valid_from, valid_to],
            api_restart_required: false,
        })
    }

    /// Stops and removes a managed media bind `.mount` unit for `to`, updates
    /// `af-transcode-worker.service.d/30-aetherflow-transcode-paths.conf`, and runs `daemon-reload`.
    pub async fn remove_bind_media(
        &self,
        to: &str,
    ) -> Result<TranscodeMutationReport, PeerTranscodeError> {
        let valid_to = validate_canonical_path_syntax(to, true)?;
        let unit_name = derive_systemd_mount_unit(&valid_to)?;

        let unit_guard = self.acquire_unit_lock(&unit_name).await?;

        let present = {
            let (_mem_guard, _file_lock) = self.acquire_transcode_write_locks(false).await?;
            let Some(systemd_dir) =
                self.open_existing_system_dir(&self.config.systemd_dir, 0o6022)?
            else {
                return Ok(TranscodeMutationReport {
                    changed: false,
                    detail: format!("Bind mount unit {unit_name} is already absent"),
                    units: Vec::new(),
                    paths: Vec::new(),
                    api_restart_required: false,
                });
            };
            match self.read_managed_file_checked(&systemd_dir, &unit_name, true)? {
                Some(bytes) => {
                    if !has_managed_purpose(&bytes, TRANSCODE_BIND_PURPOSE_HEADER) {
                        return Err(PeerTranscodeError::Conflict(format!(
                            "Refusing to remove non-bind mount unit '{unit_name}'"
                        )));
                    }
                    true
                }
                None => false,
            }
        };

        if !present {
            return Ok(TranscodeMutationReport {
                changed: false,
                detail: format!("Bind mount unit {unit_name} is already absent"),
                units: Vec::new(),
                paths: Vec::new(),
                api_restart_required: false,
            });
        }

        let _ = self
            .run_checked_with_timeout(
                "systemctl",
                &strings(&["stop", &unit_name]),
                self.config.mount_command_timeout,
            )
            .await?;

        let (previous, paths_dropin_changed) = {
            let (_mem_guard, _file_lock) = self.acquire_transcode_write_locks(false).await?;
            let Some(systemd_dir) =
                self.open_existing_system_dir(&self.config.systemd_dir, 0o6022)?
            else {
                return Ok(TranscodeMutationReport {
                    changed: false,
                    detail: format!("Bind mount unit {unit_name} is already absent"),
                    units: Vec::new(),
                    paths: Vec::new(),
                    api_restart_required: false,
                });
            };
            let Some(previous) = self.delete_managed_file_checked(&systemd_dir, &unit_name)? else {
                return Ok(TranscodeMutationReport {
                    changed: false,
                    detail: format!("Bind mount unit {unit_name} is already absent"),
                    units: Vec::new(),
                    paths: Vec::new(),
                    api_restart_required: false,
                });
            };
            let paths_dropin_changed =
                self.sync_worker_transcode_paths_dropin_locked(&systemd_dir)?;
            (previous, paths_dropin_changed)
        };

        if let Err(reload_err) = self
            .run_checked_with_timeout(
                "systemctl",
                &strings(&["daemon-reload"]),
                self.config.command_timeout,
            )
            .await
        {
            if let Ok((_mem_guard, _file_lock)) = self.acquire_transcode_write_locks(false).await {
                if let Ok(Some(systemd_dir)) =
                    self.open_existing_system_dir(&self.config.systemd_dir, 0o6022)
                {
                    let _ =
                        self.write_managed_file_atomic(&systemd_dir, &unit_name, &previous, 0o644);
                    let _ = self.sync_worker_transcode_paths_dropin_locked(&systemd_dir);
                }
            }
            let _ = self
                .run_command_with_timeout(
                    "systemctl",
                    &strings(&["daemon-reload"]),
                    self.config.command_timeout,
                )
                .await;
            return Err(PeerTranscodeError::Runtime(format!(
                "systemctl daemon-reload failed after removing {unit_name}; unit restored ({reload_err})"
            )));
        }

        drop(unit_guard);
        if paths_dropin_changed {
            self.maybe_restart_active_worker().await?;
        }

        Ok(TranscodeMutationReport {
            changed: true,
            detail: format!("Stopped and removed bind mount unit {unit_name}"),
            units: vec![unit_name],
            paths: vec![valid_to],
            api_restart_required: false,
        })
    }

    /// Deterministically schedules a debounced deferred `systemctl restart aetherflow-api.service`
    /// (~1s after response) via `systemd-run --unit=aetherflow-transcode-api-restart`. Concurrent
    /// or repeated calls while the timer/service is already active or queued coalesce cleanly
    /// without spawning duplicate transient units.
    pub async fn schedule_api_restart(
        &self,
    ) -> Result<TranscodeMutationReport, PeerTranscodeError> {
        let _unit_guard = self.acquire_unit_lock(TRANSCODE_API_RESTART_UNIT).await?;
        let timer_unit = format!("{TRANSCODE_API_RESTART_UNIT}.timer");
        let service_unit = format!("{TRANSCODE_API_RESTART_UNIT}.service");

        let check_states = |stdout: &str| -> (bool, bool) {
            let mut active_or_queued = false;
            let mut failed = false;
            for line in stdout.lines() {
                match line.trim() {
                    "active" | "activating" | "reloading" => active_or_queued = true,
                    "failed" => failed = true,
                    _ => {}
                }
            }
            (active_or_queued, failed)
        };

        let probe = self
            .run_command_with_timeout(
                "systemctl",
                &strings(&["is-active", &timer_unit, &service_unit]),
                self.config.command_timeout,
            )
            .await?;
        let (already_active, had_failed) = check_states(&probe.stdout);
        if already_active {
            return Ok(TranscodeMutationReport {
                changed: false,
                detail: format!(
                    "Deferred restart of {API_SERVICE_UNIT} is already scheduled via transient unit {TRANSCODE_API_RESTART_UNIT}"
                ),
                units: vec![
                    API_SERVICE_UNIT.to_string(),
                    TRANSCODE_API_RESTART_UNIT.to_string(),
                ],
                paths: Vec::new(),
                api_restart_required: false,
            });
        }
        if had_failed {
            let _ = self
                .run_command_with_timeout(
                    "systemctl",
                    &strings(&["reset-failed", &timer_unit, &service_unit]),
                    self.config.command_timeout,
                )
                .await;
        }

        let args = vec![
            format!("--unit={TRANSCODE_API_RESTART_UNIT}"),
            "--on-active=1s".to_string(),
            "--timer-property=AccuracySec=100ms".to_string(),
            "--timer-property=RemainAfterElapse=no".to_string(),
            "--collect".to_string(),
            "--quiet".to_string(),
            "--".to_string(),
            "systemctl".to_string(),
            "restart".to_string(),
            API_SERVICE_UNIT.to_string(),
        ];

        match self
            .run_checked_with_timeout("systemd-run", &args, self.config.command_timeout)
            .await
        {
            Ok(_) => {}
            Err(err) => {
                let err_lower = err.to_string().to_lowercase();
                if err_lower.contains("already exists") {
                    let recheck = self
                        .run_command_with_timeout(
                            "systemctl",
                            &strings(&["is-active", &timer_unit, &service_unit]),
                            self.config.command_timeout,
                        )
                        .await?;
                    let (now_active, now_failed) = check_states(&recheck.stdout);
                    if now_active {
                        return Ok(TranscodeMutationReport {
                            changed: false,
                            detail: format!(
                                "Deferred restart of {API_SERVICE_UNIT} is already scheduled via transient unit {TRANSCODE_API_RESTART_UNIT}"
                            ),
                            units: vec![
                                API_SERVICE_UNIT.to_string(),
                                TRANSCODE_API_RESTART_UNIT.to_string(),
                            ],
                            paths: Vec::new(),
                            api_restart_required: false,
                        });
                    }
                    if now_failed {
                        let _ = self
                            .run_command_with_timeout(
                                "systemctl",
                                &strings(&["reset-failed", &timer_unit, &service_unit]),
                                self.config.command_timeout,
                            )
                            .await;
                        let _ = self
                            .run_checked_with_timeout(
                                "systemd-run",
                                &args,
                                self.config.command_timeout,
                            )
                            .await?;
                    } else {
                        return Err(err);
                    }
                } else {
                    return Err(err);
                }
            }
        }

        Ok(TranscodeMutationReport {
            changed: true,
            detail: format!(
                "Scheduled deferred restart of {API_SERVICE_UNIT} via transient unit {TRANSCODE_API_RESTART_UNIT}"
            ),
            units: vec![
                API_SERVICE_UNIT.to_string(),
                TRANSCODE_API_RESTART_UNIT.to_string(),
            ],
            paths: Vec::new(),
            api_restart_required: false,
        })
    }

    /// Collects the registered app transcode/tmp/cache directories eligible for parity-file
    /// cleanup, mirroring `af-api`'s `build_app_export_entries`:
    /// - When one or more registered apps have `dropin_enabled`, restricts cleanup to those
    ///   enabled apps.
    /// - When no app has a drop-in enabled yet (pre-enable worker setup and parity testing),
    ///   falls back to installed registered apps with a valid non-root service account.
    fn collect_allowed_app_parity_dirs_locked(
        &self,
    ) -> Result<BTreeSet<String>, PeerTranscodeError> {
        let shim_logical = self.logical_path(&self.config.shim_dir.join("ffmpeg"));
        let mut selected: Vec<TranscodeAppId> = descriptors()
            .filter(|desc| {
                self.inspect_app_dropin_state_locked(desc.id, &shim_logical)
                    .0
            })
            .map(|desc| desc.id)
            .collect();
        if selected.is_empty() {
            selected = descriptors()
                .filter(|desc| {
                    self.resolve_app_identity(desc.id)
                        .is_some_and(|(uid, gid)| uid > 0 && gid > 0)
                })
                .map(|desc| desc.id)
                .collect();
        }
        let mut allowed = BTreeSet::new();
        for app in selected {
            let desc = app.descriptor();
            allowed.insert(desc.cache_root.to_string());
            allowed.insert(desc.default_transcode_dir.to_string());
            allowed.insert(desc.default_tmp_dir.to_string());
            allowed.insert(self.logical_path(self.app_tmp_dir_path(app)));
            allowed.insert(self.logical_path(self.app_cache_dir_path(app)));
            match app {
                TranscodeAppId::Jellyfin => {
                    allowed.insert(self.read_jellyfin_transcoding_temp_path()?);
                }
                TranscodeAppId::Silo => {
                    allowed.insert(self.read_silo_transcode_dir()?);
                }
            }
        }
        Ok(allowed)
    }

    /// Verifies and unlinks a `.af-parity-<32hex>.ts` file inside an inspected transcode/temp/cache
    /// directory belonging to any enabled (or pre-enable installed) registered app using FD-anchored
    /// `O_NOFOLLOW` + `unlinkat`.
    pub async fn cleanup_parity_file(
        &self,
        dir: &str,
        file_name: &str,
    ) -> Result<ParityFileCleanupReport, PeerTranscodeError> {
        validate_parity_file_name(file_name)?;
        let valid_dir = validate_canonical_path_syntax(dir, false)?;

        let (_mem_guard, _file_lock) = self.acquire_transcode_write_locks(false).await?;
        let allowed_dirs = self.collect_allowed_app_parity_dirs_locked()?;
        if !allowed_dirs.contains(&valid_dir) {
            return Err(PeerTranscodeError::InvalidInput(format!(
                "Directory '{valid_dir}' is not a configured transcode directory for any enabled or installed app"
            )));
        }

        let dir_handle = self.open_verified_local_directory(&valid_dir)?;

        let mut file = match dir_handle.open_file(OsStr::new(file_name), libc::O_RDONLY, 0) {
            Ok(f) => f,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                return Ok(ParityFileCleanupReport {
                    existed: false,
                    size_bytes: 0,
                    removed: false,
                });
            }
            Err(err) => {
                return Err(PeerTranscodeError::Conflict(format!(
                    "Refusing unsafe parity file '{file_name}' in '{valid_dir}': {err}"
                )));
            }
        };

        let meta = file.metadata().map_err(|err| {
            PeerTranscodeError::Runtime(format!("Failed stating parity file '{file_name}': {err}"))
        })?;
        let size_bytes = meta.len();
        if size_bytes > 0 {
            let mut probe_buf = [0u8; 64];
            let n = file.read(&mut probe_buf).map_err(|err| {
                PeerTranscodeError::Runtime(format!(
                    "Failed reading parity file '{file_name}' in '{valid_dir}': {err}"
                ))
            })?;
            if n == 0 {
                return Err(PeerTranscodeError::Runtime(format!(
                    "Parity file '{file_name}' read back 0 bytes despite size {size_bytes}"
                )));
            }
        }
        drop(file);

        let c_file = c_name(OsStr::new(file_name)).map_err(|err| {
            PeerTranscodeError::InvalidInput(format!("Invalid parity file name: {err}"))
        })?;
        let unlink_rc =
            unsafe { libc::unlinkat(dir_handle.file().as_raw_fd(), c_file.as_ptr(), 0) };
        if unlink_rc != 0 {
            let os_err = std::io::Error::last_os_error();
            if os_err.kind() == std::io::ErrorKind::NotFound {
                return Ok(ParityFileCleanupReport {
                    existed: true,
                    size_bytes,
                    removed: false,
                });
            }
            return Err(PeerTranscodeError::Runtime(format!(
                "Failed removing parity file '{file_name}' in '{valid_dir}': {os_err}"
            )));
        }

        Ok(ParityFileCleanupReport {
            existed: true,
            size_bytes,
            removed: true,
        })
    }

    /// Whether `app`'s service unit is installed in the managed or a vendor unit directory.
    fn is_app_unit_file_present(&self, app: TranscodeAppId) -> bool {
        let unit = app.descriptor().service_unit;
        // On merged-`/usr` hosts `/lib` is a symlink and is skipped; the last entry covers it.
        let vendor_dirs = ["/lib/systemd/system", "/usr/lib/systemd/system"]
            .map(|dir| self.resolve_host_path(dir));
        std::iter::once(&self.config.systemd_dir)
            .chain(&vendor_dirs)
            .filter_map(|dir| ReceiptDirectory::open_existing(dir).ok().flatten())
            .any(|dir| directory_contains(&dir, unit))
    }

    async fn is_service_active(&self, service_unit: &str) -> bool {
        match self
            .run_command_with_timeout(
                "systemctl",
                &strings(&["is-active", service_unit]),
                self.config.command_timeout,
            )
            .await
        {
            Ok(out) => out.success() && out.stdout.trim() == "active",
            Err(_) => false,
        }
    }

    fn inspect_app_disk_state_locked(
        &self,
        app: TranscodeAppId,
        shim_path: &str,
        shim_installed: bool,
        worker_unit_installed: bool,
    ) -> Result<AppDiskInspection, PeerTranscodeError> {
        let desc = app.descriptor();
        let (uid, gid) = match self.resolve_app_identity(app) {
            Some((u, g)) => (Some(u), Some(g)),
            None => (None, None),
        };
        let (dropin_enabled, dropin_has_ffmpeg_env, dropin_has_tc_group) =
            self.inspect_app_dropin_state_locked(app, shim_path);
        let installed = uid.is_some() || self.is_app_unit_file_present(app);

        let tmp_dir = self.logical_path(self.app_tmp_dir_path(app));
        let cache_dir = self.logical_path(self.app_cache_dir_path(app));

        if !installed && !dropin_enabled {
            return Ok(AppDiskInspection {
                app,
                installed: false,
                transcoding_temp_path: desc.default_transcode_dir.to_string(),
                tmp_dir: desc.default_tmp_dir.to_string(),
                cache_dir: desc.cache_root.to_string(),
                shim_path: shim_path.to_string(),
                shim_installed,
                dropin_enabled: false,
                dropin_has_ffmpeg_env: false,
                dropin_has_tc_group: false,
                uid: None,
                gid: None,
                shim_access_issue: None,
                transcode_env_path: None,
                transcode_env_access_issue: None,
            });
        }

        let transcoding_temp_path = match app {
            TranscodeAppId::Jellyfin => self.read_jellyfin_transcoding_temp_path()?,
            TranscodeAppId::Silo => self.read_silo_transcode_dir()?,
        };
        let shim_access_issue = if shim_installed {
            self.shim_access_issue_for_app(app)
        } else {
            None
        };
        let (transcode_env_path, transcode_env_access_issue) =
            if dropin_enabled || shim_installed || worker_unit_installed {
                let effective_env_disk = self.configured_transcode_env_file_for_app(app);
                (
                    Some(self.logical_path(&effective_env_disk)),
                    self.transcode_env_access_issue_for_app(
                        app,
                        &effective_env_disk,
                        dropin_enabled,
                        dropin_has_tc_group,
                    ),
                )
            } else {
                (None, None)
            };

        Ok(AppDiskInspection {
            app,
            installed,
            transcoding_temp_path,
            tmp_dir,
            cache_dir,
            shim_path: shim_path.to_string(),
            shim_installed,
            dropin_enabled,
            dropin_has_ffmpeg_env,
            dropin_has_tc_group,
            uid,
            gid,
            shim_access_issue,
            transcode_env_path,
            transcode_env_access_issue,
        })
    }

    async fn finish_app_inspection(
        &self,
        disk: AppDiskInspection,
        worker_unit_installed: bool,
        worker_unit_active: bool,
    ) -> TranscodeAppPaths {
        let app = disk.app;
        let desc = app.descriptor();

        if !disk.installed && !disk.dropin_enabled {
            return TranscodeAppPaths {
                app,
                installed: false,
                service_active: false,
                transcoding_temp_path: disk.transcoding_temp_path,
                tmp_dir: disk.tmp_dir,
                cache_dir: disk.cache_dir,
                shim_path: disk.shim_path,
                shim_installed: disk.shim_installed,
                dropin_enabled: false,
                worker_unit_installed,
                worker_unit_active,
                uid: None,
                gid: None,
                running_ffmpeg: None,
                shim_access_issue: None,
                transcode_env_path: None,
                transcode_env_access_issue: None,
                restart_required: false,
            };
        }

        let service_active = self.is_service_active(desc.service_unit).await;
        let (proc_running, running_ffmpeg, missing_transcode_group) = match app {
            TranscodeAppId::Jellyfin => {
                if disk.dropin_enabled {
                    self.app_running_state(app).await
                } else {
                    (false, None, false)
                }
            }
            TranscodeAppId::Silo => {
                if disk.dropin_enabled || (disk.shim_installed && service_active) {
                    self.app_running_state(app).await
                } else {
                    (false, None, false)
                }
            }
        };

        let needs_adopt_group = disk.dropin_enabled
            && disk.dropin_has_ffmpeg_env
            && disk.dropin_has_tc_group
            && disk.shim_installed
            && disk.shim_access_issue.is_none()
            && proc_running
            && missing_transcode_group;

        let restart_required = match app {
            TranscodeAppId::Jellyfin => {
                let needs_adopt_shim = disk.dropin_enabled
                    && disk.dropin_has_ffmpeg_env
                    && disk.shim_installed
                    && disk.shim_access_issue.is_none()
                    && running_ffmpeg
                        .as_deref()
                        .map(str::trim)
                        .is_some_and(|p| !p.is_empty() && p != disk.shim_path.trim());
                needs_adopt_shim || needs_adopt_group
            }
            TranscodeAppId::Silo => {
                let needs_adopt_shim = disk.dropin_enabled
                    && disk.dropin_has_ffmpeg_env
                    && disk.shim_installed
                    && disk.shim_access_issue.is_none()
                    && proc_running
                    && running_ffmpeg.as_deref().map(str::trim) != Some(disk.shim_path.trim());
                let needs_revert = !disk.dropin_enabled
                    && proc_running
                    && running_ffmpeg.as_deref().map(str::trim) == Some(disk.shim_path.trim());
                needs_adopt_shim || needs_adopt_group || needs_revert
            }
        };

        TranscodeAppPaths {
            app,
            installed: disk.installed,
            service_active,
            transcoding_temp_path: disk.transcoding_temp_path,
            tmp_dir: disk.tmp_dir,
            cache_dir: disk.cache_dir,
            shim_path: disk.shim_path,
            shim_installed: disk.shim_installed,
            dropin_enabled: disk.dropin_enabled,
            worker_unit_installed,
            worker_unit_active,
            uid: disk.uid,
            gid: disk.gid,
            running_ffmpeg,
            shim_access_issue: disk.shim_access_issue,
            transcode_env_path: disk.transcode_env_path,
            transcode_env_access_issue: disk.transcode_env_access_issue,
            restart_required,
        }
    }

    /// Inspects transcode paths and status for one registered app.
    ///
    /// An app that is not installed (neither its systemd unit file nor its service user is present,
    /// and no managed drop-in exists) returns `installed = false` with descriptor defaults and
    /// never errors.
    pub async fn inspect_app_paths(
        &self,
        app: TranscodeAppId,
    ) -> Result<TranscodeAppPaths, PeerTranscodeError> {
        let (worker_unit_installed, disk) = {
            let (_mem_guard, _file_lock) = self.acquire_transcode_read_locks().await?;
            let shim_disk = self.config.shim_dir.join("ffmpeg");
            let shim_path = self.logical_path(&shim_disk);
            let shim_installed = self.is_shim_installed_locked();
            let worker_unit_installed = self.is_worker_unit_installed_locked();
            let disk = self.inspect_app_disk_state_locked(
                app,
                &shim_path,
                shim_installed,
                worker_unit_installed,
            )?;
            (worker_unit_installed, disk)
        };

        let worker_unit_active = if worker_unit_installed {
            self.is_service_active(PEER_TRANSCODE_WORKER_UNIT).await
        } else {
            false
        };

        Ok(self
            .finish_app_inspection(disk, worker_unit_installed, worker_unit_active)
            .await)
    }

    /// Inspects all registered transcode apps in [`TranscodeAppId::ALL`] order, querying the
    /// shared worker unit state at most once per call.
    pub async fn inspect_all_apps(&self) -> Result<TranscodeAppsInspection, PeerTranscodeError> {
        let (worker_unit_installed, disk_entries) = {
            let (_mem_guard, _file_lock) = self.acquire_transcode_read_locks().await?;
            let shim_disk = self.config.shim_dir.join("ffmpeg");
            let shim_path = self.logical_path(&shim_disk);
            let shim_installed = self.is_shim_installed_locked();
            let worker_unit_installed = self.is_worker_unit_installed_locked();
            let mut entries = Vec::with_capacity(TranscodeAppId::ALL.len());
            for app in TranscodeAppId::ALL {
                entries.push(self.inspect_app_disk_state_locked(
                    app,
                    &shim_path,
                    shim_installed,
                    worker_unit_installed,
                )?);
            }
            (worker_unit_installed, entries)
        };

        let worker_unit_active = if worker_unit_installed {
            self.is_service_active(PEER_TRANSCODE_WORKER_UNIT).await
        } else {
            false
        };

        let mut apps = Vec::with_capacity(disk_entries.len());
        for disk in disk_entries {
            apps.push(
                self.finish_app_inspection(disk, worker_unit_installed, worker_unit_active)
                    .await,
            );
        }
        Ok(TranscodeAppsInspection { apps })
    }

    /// Enables AF-Transcoder drop-in wiring for a registered app (`Jellyfin` or `Silo`),
    /// verifying pre-flight shim executability as the app user, provisioning the app's shared
    /// `af-tmp` directory (plus `/etc/tmpfiles.d/aetherflow-transcode-silo.conf` for Silo),
    /// ensuring `af-transcode` group + `transcode.env`, writing the managed drop-in and env file,
    /// reloading/restarting the app service, and verifying the restarted process uses the shim.
    pub async fn enable_app(
        &self,
        app: TranscodeAppId,
    ) -> Result<TranscodeMutationReport, PeerTranscodeError> {
        let desc = app.descriptor();
        let transcode_env_logical = self.transcode_env_logical_path()?;
        let ffmpeg_env_logical = self.app_ffmpeg_env_logical_path(app);
        let shim_logical = self.logical_path(&self.config.shim_dir.join("ffmpeg"));
        let _unit_guard = self.acquire_unit_lock(desc.service_unit).await?;
        let _ = self.ensure_transcode_access_group().await?;

        let dropin_dir_path = self.app_dropin_dir_path(app);
        let app_tmp_disk = self.app_tmp_dir_path(app).to_path_buf();
        let app_tmp_logical = self.logical_path(&app_tmp_disk);

        if let Some(issue) = self.shim_access_issue_for_app(app) {
            if self.resolve_app_identity(app).is_none() {
                return Err(PeerTranscodeError::NotFound(format!(
                    "System user '{}' is required to enable distributed transcoding",
                    desc.service_user
                )));
            }
            return Err(PeerTranscodeError::Conflict(format!(
                "{issue}. Reinstall the transcode shim before enabling distributed transcoding"
            )));
        }
        self.verify_shim_runs_as_app(app).await?;

        let (
            transcoding_temp_path,
            previous,
            previous_env,
            previous_silo_tmpfiles,
            silo_tmpfiles_changed,
            files_changed,
            changed,
        ) = {
            let (_mem_guard, _file_lock) = self.acquire_transcode_write_locks(true).await?;

            let transcoding_temp_path = match app {
                TranscodeAppId::Jellyfin => self.read_jellyfin_transcoding_temp_path()?,
                TranscodeAppId::Silo => self.read_silo_transcode_dir()?,
            };

            // Pre-validate existing drop-in, env file, and Silo tmpfiles conf before mutating state.
            let dropin_dir = self.ensure_system_dir(&dropin_dir_path, 0o755, 0o6022)?;
            let previous =
                self.read_managed_file_checked(&dropin_dir, APP_TRANSCODE_DROPIN_NAME, true)?;
            let previous_env =
                self.read_managed_file_checked(&dropin_dir, APP_FFMPEG_ENV_NAME, true)?;

            let (tmpfiles_dir_opt, previous_silo_tmpfiles) = if app == TranscodeAppId::Silo {
                let tmpfiles_dir =
                    self.ensure_system_dir(&self.config.tmpfiles_dir, 0o755, 0o6022)?;
                let prev = self.read_managed_file_checked(
                    &tmpfiles_dir,
                    SILO_TRANSCODE_TMPFILES_CONF_NAME,
                    true,
                )?;
                (Some(tmpfiles_dir), prev)
            } else {
                (None, None)
            };

            let env_created = self.ensure_transcode_env_file()?;
            let group_migrated = self.migrate_existing_transcode_group_ownership_locked()?;

            // Create app `af-tmp` safely (`0750`, owned by `<app_user>:<app_group>` when root).
            let tmp_existed = ReceiptDirectory::open_existing(&app_tmp_disk)
                .map_err(|err| {
                    PeerTranscodeError::Conflict(format!(
                        "Refusing unsafe {} tmp directory {}: {err}",
                        desc.display_name,
                        app_tmp_disk.display()
                    ))
                })?
                .is_some();
            let tmp_dir =
                ReceiptDirectory::open_confined(&app_tmp_disk, true, 0o750).map_err(|err| {
                    PeerTranscodeError::Runtime(format!(
                        "Failed ensuring {} tmp directory {}: {err}",
                        desc.display_name,
                        app_tmp_disk.display()
                    ))
                })?;
            let mut tmp_changed = !tmp_existed;
            let tmp_meta = tmp_dir.file().metadata().map_err(|err| {
                PeerTranscodeError::Runtime(format!(
                    "Cannot stat {} tmp directory: {err}",
                    desc.display_name
                ))
            })?;
            if running_as_root() {
                let (app_uid, app_gid) = self.resolve_app_identity(app).ok_or_else(|| {
                    PeerTranscodeError::NotFound(format!(
                        "System user '{}' is required to configure {} transcode temp dir",
                        desc.service_user, desc.display_name
                    ))
                })?;
                if tmp_meta.uid() != app_uid || tmp_meta.gid() != app_gid {
                    if unsafe { libc::fchown(tmp_dir.file().as_raw_fd(), app_uid, app_gid) } != 0 {
                        return Err(PeerTranscodeError::Runtime(format!(
                            "Failed setting {} ownership on tmp dir: {}",
                            desc.service_user,
                            std::io::Error::last_os_error()
                        )));
                    }
                    tmp_changed = true;
                }
            }
            if (tmp_meta.mode() & 0o7777) != 0o750 {
                if unsafe { libc::fchmod(tmp_dir.file().as_raw_fd(), 0o750) } != 0 {
                    return Err(PeerTranscodeError::Runtime(format!(
                        "Failed setting 0750 mode on {} tmp dir: {}",
                        desc.display_name,
                        std::io::Error::last_os_error()
                    )));
                }
                tmp_changed = true;
            }

            let mut silo_tmpfiles_changed = false;
            if let Some(ref tmpfiles_dir) = tmpfiles_dir_opt {
                let rendered_tmpfiles = render_silo_tmpfiles_conf(&app_tmp_logical);
                silo_tmpfiles_changed =
                    previous_silo_tmpfiles.as_deref() != Some(rendered_tmpfiles.as_bytes());
                if silo_tmpfiles_changed {
                    self.write_managed_file_atomic(
                        tmpfiles_dir,
                        SILO_TRANSCODE_TMPFILES_CONF_NAME,
                        rendered_tmpfiles.as_bytes(),
                        0o644,
                    )?;
                }
            }

            // Write the env file first: the drop-in is what makes systemd load it.
            let rendered_env = match desc.shim_wiring {
                ShimWiring::JellyfinFfmpegOpt => render_jellyfin_ffmpeg_env_file(&shim_logical),
                ShimWiring::SiloFfmpegPathEnv => {
                    render_silo_ffmpeg_env_file(&shim_logical, &app_tmp_logical)
                }
            };
            let env_file_changed = previous_env.as_deref() != Some(rendered_env.as_bytes());
            if env_file_changed {
                if let Err(err) = self.write_managed_file_atomic(
                    &dropin_dir,
                    APP_FFMPEG_ENV_NAME,
                    rendered_env.as_bytes(),
                    0o644,
                ) {
                    if silo_tmpfiles_changed {
                        if let Some(ref tmpfiles_dir) = tmpfiles_dir_opt {
                            let _ = self.restore_managed_file_after_failure(
                                tmpfiles_dir,
                                SILO_TRANSCODE_TMPFILES_CONF_NAME,
                                previous_silo_tmpfiles.as_deref(),
                                0o644,
                            );
                        }
                    }
                    return Err(err);
                }
            }

            let rendered_dropin = match desc.shim_wiring {
                ShimWiring::JellyfinFfmpegOpt => {
                    render_jellyfin_transcode_dropin(&transcode_env_logical, &ffmpeg_env_logical)
                }
                ShimWiring::SiloFfmpegPathEnv => render_silo_transcode_dropin(
                    &transcode_env_logical,
                    &ffmpeg_env_logical,
                    &app_tmp_logical,
                ),
            };
            let dropin_changed = previous.as_deref() != Some(rendered_dropin.as_bytes());
            if dropin_changed {
                if let Err(err) = self.write_managed_file_atomic(
                    &dropin_dir,
                    APP_TRANSCODE_DROPIN_NAME,
                    rendered_dropin.as_bytes(),
                    0o644,
                ) {
                    if env_file_changed {
                        let _ = self.restore_managed_file_after_failure(
                            &dropin_dir,
                            APP_FFMPEG_ENV_NAME,
                            previous_env.as_deref(),
                            0o644,
                        );
                    }
                    if silo_tmpfiles_changed {
                        if let Some(ref tmpfiles_dir) = tmpfiles_dir_opt {
                            let _ = self.restore_managed_file_after_failure(
                                tmpfiles_dir,
                                SILO_TRANSCODE_TMPFILES_CONF_NAME,
                                previous_silo_tmpfiles.as_deref(),
                                0o644,
                            );
                        }
                    }
                    return Err(err);
                }
            }

            let files_changed = dropin_changed || env_file_changed || silo_tmpfiles_changed;
            let changed = files_changed || tmp_changed || env_created || group_migrated;
            (
                transcoding_temp_path,
                previous,
                previous_env,
                previous_silo_tmpfiles,
                silo_tmpfiles_changed,
                files_changed,
                changed,
            )
        };

        let apply_res = if changed {
            async {
                let _ = self
                    .run_checked_with_timeout(
                        "systemctl",
                        &strings(&["daemon-reload"]),
                        self.config.command_timeout,
                    )
                    .await?;
                let _ = self
                    .run_checked_with_timeout(
                        "systemctl",
                        &strings(&["restart", desc.service_unit]),
                        self.config.mount_command_timeout,
                    )
                    .await?;
                Ok::<(), PeerTranscodeError>(())
            }
            .await
        } else {
            Ok(())
        };
        let restarted = changed && apply_res.is_ok();
        let result = match apply_res {
            Ok(()) => self.verify_app_uses_shim(app).await,
            Err(err) => Err(PeerTranscodeError::Runtime(format!(
                "Failed reloading/restarting {} ({err})",
                desc.service_unit
            ))),
        };

        if let Err(err) = result {
            if !files_changed {
                return Err(err);
            }
            let rb_res = match self.acquire_transcode_write_locks(false).await {
                Ok((_mem_guard, _file_lock)) => {
                    let dropin_rb = match self.open_existing_system_dir(&dropin_dir_path, 0o6022) {
                        Ok(Some(dropin_dir)) => self
                            .restore_managed_file_after_failure(
                                &dropin_dir,
                                APP_TRANSCODE_DROPIN_NAME,
                                previous.as_deref(),
                                0o644,
                            )
                            .and_then(|()| {
                                self.restore_managed_file_after_failure(
                                    &dropin_dir,
                                    APP_FFMPEG_ENV_NAME,
                                    previous_env.as_deref(),
                                    0o644,
                                )
                            }),
                        Ok(None) => Ok(()),
                        Err(e) => Err(e),
                    };
                    let tmpfiles_rb = if silo_tmpfiles_changed {
                        match self.open_existing_system_dir(&self.config.tmpfiles_dir, 0o6022) {
                            Ok(Some(dir)) => self.restore_managed_file_after_failure(
                                &dir,
                                SILO_TRANSCODE_TMPFILES_CONF_NAME,
                                previous_silo_tmpfiles.as_deref(),
                                0o644,
                            ),
                            Ok(None) => Ok(()),
                            Err(e) => Err(e),
                        }
                    } else {
                        Ok(())
                    };
                    dropin_rb.and(tmpfiles_rb)
                }
                Err(e) => Err(e),
            };
            if let Err(rb_err) = rb_res {
                return Err(err.with_suffix(&format!(
                    "; restoring the previous {} transcode drop-in failed ({rb_err})",
                    desc.display_name
                )));
            }
            let _ = self
                .run_command_with_timeout(
                    "systemctl",
                    &strings(&["daemon-reload"]),
                    self.config.command_timeout,
                )
                .await;
            if restarted {
                let _ = self
                    .run_command_with_timeout(
                        "systemctl",
                        &strings(&["restart", desc.service_unit]),
                        self.config.mount_command_timeout,
                    )
                    .await;
            }
            return Err(err.with_suffix(&format!(
                "; previous {} transcode drop-in restored",
                desc.display_name
            )));
        }

        let mut report_paths = vec![
            transcoding_temp_path.clone(),
            app_tmp_logical,
            transcode_env_logical,
            format!(
                "{}/{}.d/{APP_TRANSCODE_DROPIN_NAME}",
                self.logical_path(&self.config.systemd_dir),
                desc.service_unit
            ),
            ffmpeg_env_logical,
        ];
        if app == TranscodeAppId::Silo {
            report_paths.push(format!(
                "{}/{SILO_TRANSCODE_TMPFILES_CONF_NAME}",
                self.logical_path(&self.config.tmpfiles_dir)
            ));
        }

        let detail = match app {
            TranscodeAppId::Jellyfin => {
                if changed {
                    format!(
                        "Enabled Jellyfin transcode drop-in (TranscodingTempPath={transcoding_temp_path})"
                    )
                } else {
                    format!(
                        "Jellyfin transcode drop-in is already enabled (TranscodingTempPath={transcoding_temp_path})"
                    )
                }
            }
            TranscodeAppId::Silo => {
                if changed {
                    format!(
                        "Enabled Silo transcode drop-in (SILO_TRANSCODE_DIR={transcoding_temp_path})"
                    )
                } else {
                    format!(
                        "Silo transcode drop-in is already enabled (SILO_TRANSCODE_DIR={transcoding_temp_path})"
                    )
                }
            }
        };

        Ok(TranscodeMutationReport {
            changed,
            detail,
            units: vec![desc.service_unit.to_string()],
            paths: report_paths,
            api_restart_required: false,
        })
    }

    /// Disables AF-Transcoder drop-in wiring for a registered app (`Jellyfin` or `Silo`).
    ///
    /// For Silo: removes `af-silo.service.d/20-aetherflow-transcode.{conf,env}` and
    /// `/etc/tmpfiles.d/aetherflow-transcode-silo.conf`, appends
    /// `SILO_FFMPEG_PATH=/usr/lib/jellyfin-ffmpeg/ffmpeg` to `/etc/silo/silo.env` if missing
    /// (preserving owner/mode so Silo's `EnvScopeStored` DB setting reverts cleanly), runs
    /// `systemctl daemon-reload`, and restarts `af-silo.service` when idle (deferring restart if
    /// active ffmpeg/af-transcode processes are running in its cgroup/`/proc`).
    pub async fn disable_app(
        &self,
        app: TranscodeAppId,
    ) -> Result<TranscodeMutationReport, PeerTranscodeError> {
        let desc = app.descriptor();
        let _unit_guard = self.acquire_unit_lock(desc.service_unit).await?;
        let dropin_dir_path = self.app_dropin_dir_path(app);
        let dropin_logical = format!(
            "{}/{}.d/{APP_TRANSCODE_DROPIN_NAME}",
            self.logical_path(&self.config.systemd_dir),
            desc.service_unit
        );
        let env_logical = self.app_ffmpeg_env_logical_path(app);

        let (previous, previous_env, previous_silo_tmpfiles, silo_env_backup) = {
            let (_mem_guard, _file_lock) = self.acquire_transcode_write_locks(false).await?;
            let Some(dropin_dir) = self.open_existing_system_dir(&dropin_dir_path, 0o6022)? else {
                return Ok(TranscodeMutationReport {
                    changed: false,
                    detail: format!("{} transcode drop-in is already absent", desc.display_name),
                    units: Vec::new(),
                    paths: Vec::new(),
                    api_restart_required: false,
                });
            };
            // Refuse unmanaged files before deleting anything.
            let _ = self.read_managed_file_checked(&dropin_dir, APP_TRANSCODE_DROPIN_NAME, true)?;
            let _ = self.read_managed_file_checked(&dropin_dir, APP_FFMPEG_ENV_NAME, true)?;
            if app == TranscodeAppId::Silo {
                if let Some(tmpfiles_dir) =
                    self.open_existing_system_dir(&self.config.tmpfiles_dir, 0o6022)?
                {
                    let _ = self.read_managed_file_checked(
                        &tmpfiles_dir,
                        SILO_TRANSCODE_TMPFILES_CONF_NAME,
                        true,
                    )?;
                }
            }

            let previous =
                self.delete_managed_file_checked(&dropin_dir, APP_TRANSCODE_DROPIN_NAME)?;
            let previous_env =
                match self.delete_managed_file_checked(&dropin_dir, APP_FFMPEG_ENV_NAME) {
                    Ok(bytes) => bytes,
                    Err(err) => {
                        if let Some(bytes) = previous.as_deref() {
                            let _ = self.write_managed_file_atomic(
                                &dropin_dir,
                                APP_TRANSCODE_DROPIN_NAME,
                                bytes,
                                0o644,
                            );
                        }
                        return Err(err);
                    }
                };
            let previous_silo_tmpfiles = if app == TranscodeAppId::Silo {
                match self.open_existing_system_dir(&self.config.tmpfiles_dir, 0o6022)? {
                    Some(tmpfiles_dir) => self.delete_managed_file_checked(
                        &tmpfiles_dir,
                        SILO_TRANSCODE_TMPFILES_CONF_NAME,
                    )?,
                    None => None,
                }
            } else {
                None
            };

            let Some(previous) = previous else {
                return Ok(TranscodeMutationReport {
                    changed: previous_env.is_some() || previous_silo_tmpfiles.is_some(),
                    detail: format!("{} transcode drop-in is already absent", desc.display_name),
                    units: Vec::new(),
                    paths: Vec::new(),
                    api_restart_required: false,
                });
            };

            let silo_env_backup = if app == TranscodeAppId::Silo {
                match self.ensure_silo_env_has_default_ffmpeg_on_disable() {
                    Ok(backup) => backup,
                    Err(err) => {
                        if let Some(bytes) = previous_env.as_deref() {
                            let _ = self.write_managed_file_atomic(
                                &dropin_dir,
                                APP_FFMPEG_ENV_NAME,
                                bytes,
                                0o644,
                            );
                        }
                        let _ = self.write_managed_file_atomic(
                            &dropin_dir,
                            APP_TRANSCODE_DROPIN_NAME,
                            &previous,
                            0o644,
                        );
                        if let Some(bytes) = previous_silo_tmpfiles.as_deref() {
                            if let Ok(dir) =
                                self.ensure_system_dir(&self.config.tmpfiles_dir, 0o755, 0o6022)
                            {
                                let _ = self.write_managed_file_atomic(
                                    &dir,
                                    SILO_TRANSCODE_TMPFILES_CONF_NAME,
                                    bytes,
                                    0o644,
                                );
                            }
                        }
                        return Err(err);
                    }
                }
            } else {
                None
            };

            (
                previous,
                previous_env,
                previous_silo_tmpfiles,
                silo_env_backup,
            )
        };

        let mut restart_deferred = false;
        let apply_res = async {
            let _ = self
                .run_checked_with_timeout(
                    "systemctl",
                    &strings(&["daemon-reload"]),
                    self.config.command_timeout,
                )
                .await?;
            match app {
                TranscodeAppId::Jellyfin => {
                    let _ = self
                        .run_checked_with_timeout(
                            "systemctl",
                            &strings(&["restart", desc.service_unit]),
                            self.config.mount_command_timeout,
                        )
                        .await?;
                }
                TranscodeAppId::Silo => {
                    if let Some(pid) = self.app_main_pid(desc.service_unit).await {
                        if self.app_has_active_ffmpeg_processes(desc.service_unit, pid) {
                            restart_deferred = true;
                        } else {
                            let _ = self
                                .run_checked_with_timeout(
                                    "systemctl",
                                    &strings(&["restart", desc.service_unit]),
                                    self.config.mount_command_timeout,
                                )
                                .await?;
                        }
                    }
                }
            }
            Ok::<(), PeerTranscodeError>(())
        }
        .await;

        if let Err(apply_err) = apply_res {
            let rb_res = match self.acquire_transcode_write_locks(false).await {
                Ok((_mem_guard, _file_lock)) => {
                    let dropin_rb = match self.ensure_system_dir(&dropin_dir_path, 0o755, 0o6022) {
                        Ok(dropin_dir) => previous_env
                            .as_deref()
                            .map_or(Ok(()), |bytes| {
                                self.write_managed_file_atomic(
                                    &dropin_dir,
                                    APP_FFMPEG_ENV_NAME,
                                    bytes,
                                    0o644,
                                )
                            })
                            .and_then(|()| {
                                self.write_managed_file_atomic(
                                    &dropin_dir,
                                    APP_TRANSCODE_DROPIN_NAME,
                                    &previous,
                                    0o644,
                                )
                            }),
                        Err(e) => Err(e),
                    };
                    let tmpfiles_rb = if let Some(bytes) = previous_silo_tmpfiles.as_deref() {
                        match self.ensure_system_dir(&self.config.tmpfiles_dir, 0o755, 0o6022) {
                            Ok(dir) => self.write_managed_file_atomic(
                                &dir,
                                SILO_TRANSCODE_TMPFILES_CONF_NAME,
                                bytes,
                                0o644,
                            ),
                            Err(e) => Err(e),
                        }
                    } else {
                        Ok(())
                    };
                    let silo_env_rb = if let Some(ref backup) = silo_env_backup {
                        self.restore_silo_env_backup(backup)
                    } else {
                        Ok(())
                    };
                    dropin_rb.and(tmpfiles_rb).and(silo_env_rb)
                }
                Err(e) => Err(e),
            };
            if let Err(rb_err) = rb_res {
                return Err(PeerTranscodeError::Runtime(format!(
                    "Failed reloading/restarting {} after removing drop-in and rollback failed ({apply_err}; rollback: {rb_err})",
                    desc.service_unit
                )));
            }
            let _ = self
                .run_command_with_timeout(
                    "systemctl",
                    &strings(&["daemon-reload"]),
                    self.config.command_timeout,
                )
                .await;
            return Err(PeerTranscodeError::Runtime(format!(
                "Failed reloading/restarting {}; drop-in was restored ({apply_err})",
                desc.service_unit
            )));
        }

        let mut report_paths = vec![dropin_logical, env_logical];
        if previous_silo_tmpfiles.is_some() {
            report_paths.push(format!(
                "{}/{SILO_TRANSCODE_TMPFILES_CONF_NAME}",
                self.logical_path(&self.config.tmpfiles_dir)
            ));
        }
        if silo_env_backup.is_some() {
            report_paths.push(self.logical_path(&self.config.silo_env_file));
        }

        let detail = if restart_deferred {
            format!(
                "Removed {} transcode drop-in; deferred {} restart because an active ffmpeg process is running",
                desc.display_name, desc.service_unit
            )
        } else {
            format!(
                "Removed {} transcode drop-in and restarted {}",
                desc.display_name, desc.service_unit
            )
        };

        Ok(TranscodeMutationReport {
            changed: true,
            detail,
            units: vec![desc.service_unit.to_string()],
            paths: report_paths,
            api_restart_required: false,
        })
    }

    /// Restarts a registered app's service if it needs a restart (to adopt the shim when enabled
    /// or revert to stock ffmpeg when disabled) and has no active `ffmpeg` / `af-transcode`
    /// processes in its systemd cgroup v2 or `/proc` child tree.
    pub async fn restart_app_if_idle(
        &self,
        app: TranscodeAppId,
    ) -> Result<TranscodeMutationReport, PeerTranscodeError> {
        let desc = app.descriptor();
        let _unit_guard = self.acquire_unit_lock(desc.service_unit).await?;
        let shim_logical = self.logical_path(&self.config.shim_dir.join("ffmpeg"));

        let (dropin_enabled, dropin_ready, dropin_has_tc_group, shim_installed) = {
            let (_mem_guard, _file_lock) = self.acquire_transcode_read_locks().await?;
            let shim_installed = self.is_shim_installed_locked();
            let (enabled, has_ffmpeg_env, has_tc_group) =
                self.inspect_app_dropin_state_locked(app, &shim_logical);
            (
                enabled,
                enabled && has_ffmpeg_env,
                has_tc_group,
                shim_installed,
            )
        };

        // Handle deferred revert when Silo was disabled while busy.
        if app == TranscodeAppId::Silo && !dropin_enabled {
            let Some(pid) = self.app_main_pid(desc.service_unit).await else {
                return Ok(TranscodeMutationReport {
                    changed: false,
                    detail: format!("{} is not running", desc.service_unit),
                    units: Vec::new(),
                    paths: Vec::new(),
                    api_restart_required: false,
                });
            };
            let (running, running_ffmpeg) = self.app_running_ffmpeg(app).await;
            if !running || running_ffmpeg.as_deref().map(str::trim) != Some(shim_logical.trim()) {
                return Ok(TranscodeMutationReport {
                    changed: false,
                    detail: "Silo transcode drop-in is not enabled".to_string(),
                    units: Vec::new(),
                    paths: Vec::new(),
                    api_restart_required: false,
                });
            }
            if self.app_has_active_ffmpeg_processes(desc.service_unit, pid) {
                return Ok(TranscodeMutationReport {
                    changed: false,
                    detail: format!(
                        "Deferred {} restart because an active ffmpeg child process is running",
                        desc.service_unit
                    ),
                    units: vec![desc.service_unit.to_string()],
                    paths: Vec::new(),
                    api_restart_required: false,
                });
            }
            let _ = self
                .run_checked_with_timeout(
                    "systemctl",
                    &strings(&["daemon-reload"]),
                    self.config.command_timeout,
                )
                .await?;
            let _ = self
                .run_checked_with_timeout(
                    "systemctl",
                    &strings(&["restart", desc.service_unit]),
                    self.config.mount_command_timeout,
                )
                .await?;
            return Ok(TranscodeMutationReport {
                changed: true,
                detail: format!(
                    "Restarted {} to revert from transcode shim after disable",
                    desc.service_unit
                ),
                units: vec![desc.service_unit.to_string()],
                paths: vec![shim_logical],
                api_restart_required: false,
            });
        }

        if !dropin_ready || !shim_installed {
            return Ok(TranscodeMutationReport {
                changed: false,
                detail: format!(
                    "{} transcode drop-in or shim is not ready on disk",
                    desc.display_name
                ),
                units: Vec::new(),
                paths: Vec::new(),
                api_restart_required: false,
            });
        }
        if let Some(issue) = self.shim_access_issue_for_app(app) {
            return Err(PeerTranscodeError::Conflict(issue));
        }

        let Some(pid) = self.app_main_pid(desc.service_unit).await else {
            return Ok(TranscodeMutationReport {
                changed: false,
                detail: format!("{} is not running", desc.service_unit),
                units: Vec::new(),
                paths: Vec::new(),
                api_restart_required: false,
            });
        };
        let (running, running_ffmpeg) = self.app_running_ffmpeg(app).await;
        let already_using_shim = match app {
            TranscodeAppId::Jellyfin => {
                !running
                    || running_ffmpeg
                        .as_deref()
                        .map(str::trim)
                        .is_none_or(|p| p.is_empty() || p == shim_logical.trim())
            }
            TranscodeAppId::Silo => {
                !running || running_ffmpeg.as_deref().map(str::trim) == Some(shim_logical.trim())
            }
        };
        let needs_transcode_group =
            running && dropin_has_tc_group && self.pid_missing_transcode_group(pid);
        if already_using_shim && !needs_transcode_group {
            return Ok(TranscodeMutationReport {
                changed: false,
                detail: format!("{} is already using the transcode shim", desc.display_name),
                units: Vec::new(),
                paths: Vec::new(),
                api_restart_required: false,
            });
        }
        if self.app_has_active_ffmpeg_processes(desc.service_unit, pid) {
            return Ok(TranscodeMutationReport {
                changed: false,
                detail: format!(
                    "Deferred {} restart because an active ffmpeg child process is running",
                    desc.service_unit
                ),
                units: vec![desc.service_unit.to_string()],
                paths: Vec::new(),
                api_restart_required: false,
            });
        }

        self.verify_shim_runs_as_app(app).await?;
        let _ = self
            .run_checked_with_timeout(
                "systemctl",
                &strings(&["daemon-reload"]),
                self.config.command_timeout,
            )
            .await?;
        let _ = self
            .run_checked_with_timeout(
                "systemctl",
                &strings(&["restart", desc.service_unit]),
                self.config.mount_command_timeout,
            )
            .await?;
        self.verify_app_uses_shim(app).await?;

        Ok(TranscodeMutationReport {
            changed: true,
            detail: format!(
                "Restarted {} to activate updated transcode shim drop-in",
                desc.service_unit
            ),
            units: vec![desc.service_unit.to_string()],
            paths: vec![shim_logical],
            api_restart_required: false,
        })
    }

    /// Writes `/etc/exports.d/aetherflow-peer-<link_id>-transcode.exports` with one line per
    /// entry using each entry's own `rw,all_squash,anonuid=<uid>,anongid=<gid>` mapping (pruning
    /// strict descendants only when they share both `st_dev` AND `(uid, gid)` with their nearest
    /// kept ancestor) and runs `exportfs -ra`.
    pub async fn export_app_transcode_dirs(
        &self,
        link_id: &str,
        tunnel_ip: &str,
        entries: &[TranscodeExportEntry],
    ) -> Result<TranscodeMutationReport, PeerTranscodeError> {
        let valid_link = validate_link_id(link_id)?;
        let valid_ip = validate_tunnel_ip(tunnel_ip, &self.tunnel_cidr)?;
        let validated_entries = validate_transcode_export_entries(entries)?;

        let (_mem_guard, _file_lock) = self.acquire_transcode_write_locks(true).await?;

        // Enforce registered-app path allowlist and host service-account (uid, gid) match.
        for entry in &validated_entries {
            self.validate_export_entry_for_registered_apps_locked(entry)?;
        }

        // Verify every exported directory exists locally without symlink traversal and inspect st_dev.
        let mut entries_with_dev: Vec<(TranscodeExportEntry, u64)> =
            Vec::with_capacity(validated_entries.len());
        for entry in &validated_entries {
            let dir = self.open_verified_local_directory(&entry.path)?;
            let dev = self.resolve_dir_st_dev(&entry.path, &dir)?;
            entries_with_dev.push((entry.clone(), dev));
        }
        let exported_entries = prune_same_device_descendant_export_entries(&entries_with_dev);

        let file_name = derive_peer_transcode_export_file_name(valid_link)?;
        let exports_logical = format!(
            "{}/{file_name}",
            self.logical_path(&self.config.exports_dir)
        );
        let exports_dir = self.ensure_system_dir(&self.config.exports_dir, 0o755, 0o6022)?;
        let previous = self.read_managed_file_checked(&exports_dir, &file_name, true)?;
        let rendered = render_app_transcode_exports_file(valid_ip, &exported_entries);
        let unchanged = previous.as_deref() == Some(rendered.as_bytes());

        if !unchanged {
            self.write_managed_file_atomic(&exports_dir, &file_name, rendered.as_bytes(), 0o644)?;
        }

        if let Err(exportfs_err) = self
            .run_checked_with_timeout("exportfs", &strings(&["-ra"]), self.config.command_timeout)
            .await
        {
            if !unchanged {
                let rb_res = self.restore_managed_file_after_failure(
                    &exports_dir,
                    &file_name,
                    previous.as_deref(),
                    0o644,
                );
                if rb_res.is_ok() {
                    let _ = self
                        .run_command_with_timeout(
                            "exportfs",
                            &strings(&["-ra"]),
                            self.config.command_timeout,
                        )
                        .await;
                }
                if let Err(rb_err) = rb_res {
                    return Err(PeerTranscodeError::Runtime(format!(
                        "exportfs -ra failed and rollback of {exports_logical} failed ({exportfs_err}; rollback: {rb_err})"
                    )));
                }
                return Err(PeerTranscodeError::Runtime(format!(
                    "exportfs -ra failed; previous {exports_logical} restored ({exportfs_err})"
                )));
            }
            return Err(exportfs_err);
        }

        let mut report_paths = vec![exports_logical];
        report_paths.extend(exported_entries.into_iter().map(|e| e.path));
        Ok(TranscodeMutationReport {
            changed: !unchanged,
            detail: if unchanged {
                format!("Transcode exports for link '{valid_link}' are already up to date")
            } else {
                format!("Wrote transcode exports for link '{valid_link}' and refreshed exportfs")
            },
            units: Vec::new(),
            paths: report_paths,
            api_restart_required: false,
        })
    }

    /// Executes any `PeerTranscodeRequest` against this manager.
    pub async fn execute(
        &self,
        req: &PeerTranscodeRequest,
    ) -> Result<PeerTranscodeResponse, PeerTranscodeError> {
        match req {
            PeerTranscodeRequest::InspectJellyfinPaths => Ok(PeerTranscodeResponse::JellyfinPaths(
                self.inspect_jellyfin_paths().await?,
            )),
            PeerTranscodeRequest::InspectAppPaths { app } => Ok(PeerTranscodeResponse::AppPaths(
                self.inspect_app_paths(*app).await?,
            )),
            PeerTranscodeRequest::InspectAllApps => Ok(PeerTranscodeResponse::AppsInspection(
                self.inspect_all_apps().await?,
            )),
            PeerTranscodeRequest::EnsureDispatcherDir => Ok(PeerTranscodeResponse::Mutation(
                self.ensure_dispatcher_dir().await?,
            )),
            PeerTranscodeRequest::InstallShim => {
                Ok(PeerTranscodeResponse::Mutation(self.install_shim().await?))
            }
            PeerTranscodeRequest::EnableJellyfin => Ok(PeerTranscodeResponse::Mutation(
                self.enable_jellyfin().await?,
            )),
            PeerTranscodeRequest::EnableApp { app } => Ok(PeerTranscodeResponse::Mutation(
                self.enable_app(*app).await?,
            )),
            PeerTranscodeRequest::DisableJellyfin => Ok(PeerTranscodeResponse::Mutation(
                self.disable_jellyfin().await?,
            )),
            PeerTranscodeRequest::DisableApp { app } => Ok(PeerTranscodeResponse::Mutation(
                self.disable_app(*app).await?,
            )),
            PeerTranscodeRequest::RestartJellyfinIfIdle => Ok(PeerTranscodeResponse::Mutation(
                self.restart_jellyfin_if_idle().await?,
            )),
            PeerTranscodeRequest::RestartAppIfIdle { app } => Ok(PeerTranscodeResponse::Mutation(
                self.restart_app_if_idle(*app).await?,
            )),
            PeerTranscodeRequest::InstallWorkerUnit => Ok(PeerTranscodeResponse::Mutation(
                self.install_worker_unit().await?,
            )),
            PeerTranscodeRequest::RemoveWorkerUnit => Ok(PeerTranscodeResponse::Mutation(
                self.remove_worker_unit().await?,
            )),
            PeerTranscodeRequest::ExportTranscodeDirs {
                link_id,
                tunnel_ip,
                uid,
                gid,
                paths,
            } => Ok(PeerTranscodeResponse::Mutation(
                self.export_transcode_dirs(link_id, tunnel_ip, *uid, *gid, paths)
                    .await?,
            )),
            PeerTranscodeRequest::ExportAppTranscodeDirs {
                link_id,
                tunnel_ip,
                entries,
            } => Ok(PeerTranscodeResponse::Mutation(
                self.export_app_transcode_dirs(link_id, tunnel_ip, entries)
                    .await?,
            )),
            PeerTranscodeRequest::RemoveTranscodeExports { link_id } => Ok(
                PeerTranscodeResponse::Mutation(self.remove_transcode_exports(link_id).await?),
            ),
            PeerTranscodeRequest::MountTranscodeDirs {
                link_id,
                tunnel_ip,
                paths,
            } => Ok(PeerTranscodeResponse::Mutation(
                self.mount_transcode_dirs(link_id, tunnel_ip, paths).await?,
            )),
            PeerTranscodeRequest::RemoveTranscodeMounts { link_id, paths } => {
                Ok(PeerTranscodeResponse::Mutation(
                    self.remove_transcode_mounts(link_id, paths).await?,
                ))
            }
            PeerTranscodeRequest::BindMedia {
                from,
                to,
                writable,
                calling_link_segment,
            } => Ok(PeerTranscodeResponse::Mutation(
                self.bind_media_with_link(from, to, *writable, calling_link_segment.as_deref())
                    .await?,
            )),
            PeerTranscodeRequest::RemoveBindMedia { to } => Ok(PeerTranscodeResponse::Mutation(
                self.remove_bind_media(to).await?,
            )),
            PeerTranscodeRequest::ScheduleApiRestart => Ok(PeerTranscodeResponse::Mutation(
                self.schedule_api_restart().await?,
            )),
            PeerTranscodeRequest::CleanupParityFile { dir, file_name } => {
                Ok(PeerTranscodeResponse::ParityFileCleanup(
                    self.cleanup_parity_file(dir, file_name).await?,
                ))
            }
        }
    }
}

pub async fn execute_peer_transcode_local(
    req: &PeerTranscodeRequest,
) -> Result<PeerTranscodeResponse, PeerTranscodeError> {
    let manager = PeerTranscodeManager::from_env()?;
    manager.execute(req).await
}

/// Axum HTTP handler for `POST /v1/peer-transcode`.
///
/// The manager always comes from the runner's own configuration. A request, including its
/// extensions, cannot supply the filesystem paths it works on.
pub async fn handle_peer_transcode(
    payload: Result<Json<PeerTranscodeRequest>, JsonRejection>,
) -> Response {
    let req = match payload {
        Ok(Json(req)) => req,
        Err(_) => {
            return PeerTranscodeError::InvalidInput(
                "Invalid peer-transcode request payload".to_string(),
            )
            .into_http_response();
        }
    };
    let manager = match PeerTranscodeManager::from_env() {
        Ok(manager) => manager,
        Err(err) => return err.into_http_response(),
    };

    // Run mutating operations in a detached Tokio task so caller disconnect cannot abort an
    // in-flight write, exportfs/systemctl apply, rollback, or lock release.
    let result = if req.is_mutating() {
        match tokio::spawn(async move { manager.execute(&req).await }).await {
            Ok(res) => res,
            Err(_) => Err(PeerTranscodeError::Runtime(
                "Peer-transcode operation task terminated unexpectedly".to_string(),
            )),
        }
    } else {
        manager.execute(&req).await
    };

    match result {
        Ok(typed_resp) => {
            let output = match typed_resp.serialize_wire_output() {
                Ok(out) => out,
                Err(err) => return err.into_http_response(),
            };
            let runner_resp = RunnerResponse {
                success: true,
                output,
                error: String::new(),
            };
            match serde_json::to_vec(&runner_resp) {
                Ok(body) => Response::builder()
                    .status(StatusCode::OK)
                    .header("Content-Type", "application/json")
                    .body(Body::from(body))
                    .unwrap_or_else(|_| Response::new(Body::empty())),
                Err(_) => PeerTranscodeError::Runtime(
                    "Failed encoding peer-transcode runner response".to_string(),
                )
                .into_http_response(),
            }
        }
        Err(err) => err.into_http_response(),
    }
}

#[cfg(test)]
mod path_confinement_tests {
    use super::*;
    use std::os::unix::fs::symlink;

    struct Root(PathBuf);

    impl Root {
        fn new() -> Self {
            let root = env::temp_dir().join(format!("af-transcode-paths-{}", uuid::Uuid::new_v4()));
            fs::create_dir(&root).unwrap();
            Self(root)
        }

        fn write(&self, rel: &str, text: &str) -> PathBuf {
            let path = self.0.join(rel);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, text).unwrap();
            path
        }

        fn manager(&self) -> PeerTranscodeManager {
            PeerTranscodeManager::with_default_runner(PeerTranscodePathsConfig::isolated(&self.0))
                .unwrap()
        }
    }

    impl Drop for Root {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn configured_locations_must_be_absolute_and_free_of_traversal() {
        PeerTranscodePathsConfig::default()
            .validate_paths()
            .unwrap();
        type Edit = fn(&mut PeerTranscodePathsConfig);
        let edits: [Edit; 6] = [
            |config| config.fs_root = Some("fixtures".into()),
            |config| config.systemd_dir = "/etc/systemd/../../srv".into(),
            |config| config.proc_dir = "proc".into(),
            |config| config.transcode_env_file = "/etc/aetherflow\0/transcode.env".into(),
            |config| config.extra_bind_media_roots = vec!["../media".into()],
            |config| config.transcode_bin_override = Some("af-transcode".into()),
        ];
        for (index, edit) in edits.into_iter().enumerate() {
            let mut config = PeerTranscodePathsConfig::default();
            edit(&mut config);
            assert!(
                matches!(
                    PeerTranscodeManager::with_default_runner(config),
                    Err(PeerTranscodeError::InvalidInput(_))
                ),
                "edit {index}"
            );
        }
    }

    #[test]
    fn transcode_env_is_read_only_through_real_directories_and_files() {
        let root = Root::new();
        let line = "AF_TRANSCODE_REAL_FFMPEG=/usr/bin/ffmpeg\n";
        let env_file = root.write("etc/transcode.env", line);
        let expected = Some("/usr/bin/ffmpeg".to_string());
        assert_eq!(read_transcode_env_real_ffmpeg_from(&env_file), expected);

        symlink(root.0.join("etc"), root.0.join("linked")).unwrap();
        symlink(&env_file, root.0.join("etc/linked.env")).unwrap();
        fs::hard_link(root.write("etc/a.env", line), root.0.join("etc/b.env")).unwrap();
        root.write("etc/large.env", &line.repeat(MAX_MANAGED_FILE_BYTES / 40));
        for refused in [
            "linked/transcode.env",
            "etc/linked.env",
            "etc/b.env",
            "etc/large.env",
            "etc",
            "etc/missing.env",
            "etc/../etc/transcode.env",
        ] {
            assert_eq!(
                read_transcode_env_real_ffmpeg_from(&root.0.join(refused)),
                None,
                "{refused}"
            );
        }
    }

    #[test]
    fn proc_files_are_read_below_the_configured_proc_directory_only() {
        let root = Root::new();
        let outside = root.write("outside/cmdline", "ffmpeg\0");
        root.write("proc/41/cmdline", "ffmpeg\0-i\0");
        fs::create_dir_all(root.0.join("proc/42")).unwrap();
        symlink(&outside, root.0.join("proc/42/cmdline")).unwrap();
        symlink(root.0.join("outside"), root.0.join("proc/43")).unwrap();
        let manager = root.manager();
        assert_eq!(
            manager.read_proc_file(41, ProcFile::Cmdline).unwrap(),
            b"ffmpeg\0-i\0"
        );
        for pid in [42, 43, 44] {
            assert_eq!(manager.read_proc_file(pid, ProcFile::Cmdline), None);
        }

        // The checks also hold on the kernel's own `/proc`.
        let live =
            PeerTranscodeManager::with_default_runner(PeerTranscodePathsConfig::default()).unwrap();
        for file in [
            ProcFile::Cgroup,
            ProcFile::Cmdline,
            ProcFile::Environ,
            ProcFile::Stat,
            ProcFile::Status,
        ] {
            assert!(
                live.read_proc_file(std::process::id(), file).is_some(),
                "{file:?}"
            );
        }
    }

    #[test]
    fn an_active_ffmpeg_child_is_found_by_scanning_proc() {
        let root = Root::new();
        root.write("proc/100/stat", "100 (jellyfin) S 1 100");
        root.write("proc/200/stat", "200 (ffmpeg) S 100 100");
        root.write("proc/300/stat", "300 (ffmpeg) S 1 300");
        root.write("proc/version", "Linux");
        let manager = root.manager();
        assert!(manager.app_has_active_ffmpeg_processes(JELLYFIN_SERVICE_UNIT, 100));
        assert!(!manager.app_has_active_ffmpeg_processes(JELLYFIN_SERVICE_UNIT, 300));
    }

    #[test]
    fn app_units_are_found_in_managed_and_vendor_directories() {
        for dir in [
            "etc/systemd/system",
            "lib/systemd/system",
            "usr/lib/systemd/system",
        ] {
            let root = Root::new();
            assert!(!root
                .manager()
                .is_app_unit_file_present(TranscodeAppId::Silo));
            root.write(&format!("{dir}/{SILO_SERVICE_UNIT}"), "[Unit]\n");
            assert!(root
                .manager()
                .is_app_unit_file_present(TranscodeAppId::Silo));
            assert!(!root
                .manager()
                .is_app_unit_file_present(TranscodeAppId::Jellyfin));
        }

        // Merged `/usr`, with a unit that is itself a symlink.
        let root = Root::new();
        let unit = root.write("srv/unit", "[Unit]\n");
        fs::create_dir_all(root.0.join("usr/lib/systemd/system")).unwrap();
        symlink("usr/lib", root.0.join("lib")).unwrap();
        let link = root
            .0
            .join("usr/lib/systemd/system")
            .join(SILO_SERVICE_UNIT);
        symlink(&unit, &link).unwrap();
        assert!(root
            .manager()
            .is_app_unit_file_present(TranscodeAppId::Silo));
        fs::remove_file(&unit).unwrap();
        assert!(!root
            .manager()
            .is_app_unit_file_present(TranscodeAppId::Silo));
    }
}
