use super::health::run_health_tick;
use super::listener::{build_listener_router, spawn_tunnel_listener};
use super::pairing::sha256_prefixed;
use super::storage::MountHealthTracker;
use super::storage_tests::FakePeerStorageRunner;
use super::tests::{
    call_admin, fixture_wg_pubkey, open_isolated_peer_db, pair_two_test_runtimes, FakePeerRunner,
    RouterPublicTransport, UnreachablePublicTransport,
};
use super::transcode::LocalJobCounts;
use super::transcode::{
    cleanup_revoked_link_transcode_best_effort, cleanup_revoked_link_transcode_locked,
    cleanup_worker_transcode_mounts_for_link, compute_worker_backoff_secs,
    ensure_dispatcher_started, first_cross_app_isolation_violation,
    handle_remote_health_worker_readiness, prune_old_transcode_jobs,
    reconcile_dispatcher_if_configured, resolve_enabled_app_for_peer_uid, stop_dispatcher,
    validate_worker_transcode_path_allowed, worker_supports_required_capability,
    JellyfinFfmpegProbe, JellyfinFfmpegProbeOutcome, JellyfinPlaybackStatus, PeerTranscodeRunner,
    TranscodeRuntimeState, WorkerLoadSnapshot, WorkerUnhealthyCause,
    WORKER_UNHEALTHY_COOLDOWN_SECS, WORKER_UNHEALTHY_MAX_COOLDOWN_SECS,
};
use super::{
    start_with_runtime, KeyedAsyncLockPool, PeerDb, PeerRunner, PeerRuntime, RevocationEvent,
    TunnelTransportBinding, HEADER_GRANT_TOKEN, HEADER_LINK_TOKEN, PEER_LOCK_WAIT_TIMEOUT,
};
use af_db::peers::{
    self as db_peers, AccessMap, PeerExport, PeerGrant, PeerMount, PeerReceivedGrant, TranscodeJob,
};
use af_models::transcode_apps::{TranscodeAppId, TranscodeExportEntry};
use af_runner::{
    JellyfinTranscodePaths, ParityFileCleanupReport, PeerCredentialSlot, PeerTranscodeError,
    PeerTranscodeRequest, PeerTranscodeResponse, TranscodeAppPaths, TranscodeAppsInspection,
    TranscodeMutationReport, DEFAULT_JELLYFIN_CACHE_DIR, DEFAULT_JELLYFIN_TMP_DIR,
    DEFAULT_JELLYFIN_TRANSCODE_DIR, DEFAULT_TRANSCODE_SHIM_PATH,
};
use af_transcode::capabilities::{RenderNodeInfo, TranscodeCapabilities};
use af_transcode::config::DEFAULT_WORKER_SOCKET_MODE;
use af_transcode::protocol::{read_frame, write_frame, ErrorKind, Frame, StartRequest};
use af_transcode::shim::{run_shim_protocol, LocalFallbackReason, ShimConfig, ShimDecision};
use af_transcode::worker::{bind_worker_socket, serve_worker_listener, WorkerConfig};
use axum::body::Body;
use axum::extract::connect_info::ConnectInfo;
use axum::http::{Method, Request, StatusCode};
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use futures::future::BoxFuture;
use rusqlite::Connection;
use serde_json::json;
use std::collections::HashMap;
use std::fs;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::os::fd::AsRawFd;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicI64, AtomicU16, AtomicU64, Ordering as AtomicOrdering};
use std::sync::{Arc, Mutex as StdMutex, RwLock};
use std::time::Duration;
use tokio::net::{TcpListener, UnixStream};
use tokio::sync::{broadcast, watch, Mutex as TokioMutex};
use tower::ServiceExt;
use uuid::Uuid;

static TRANSCODE_LOOPBACK_OCTET: AtomicU16 = AtomicU16::new(20);

fn next_transcode_loopback_ips(count: usize) -> Vec<IpAddr> {
    let base = TRANSCODE_LOOPBACK_OCTET.fetch_add(count as u16, AtomicOrdering::SeqCst);
    (0..count)
        .map(|offset| {
            let n = base + offset as u16;
            let hi = (n / 200) as u8;
            let lo = (n % 200) as u8 + 10;
            IpAddr::V4(Ipv4Addr::new(127, 3, hi, lo))
        })
        .collect()
}

/// Self-contained controllable test clock (independent of private methods on `tests::FakeClock`).
struct TestClock {
    epoch: AtomicI64,
    monotonic_secs: AtomicU64,
}

impl TestClock {
    fn new(start: i64) -> Arc<Self> {
        Arc::new(Self {
            epoch: AtomicI64::new(start),
            monotonic_secs: AtomicU64::new(100),
        })
    }

    fn advance(&self, secs: i64) {
        self.epoch.fetch_add(secs, AtomicOrdering::SeqCst);
        if secs > 0 {
            self.monotonic_secs
                .fetch_add(secs as u64, AtomicOrdering::SeqCst);
        }
    }

    fn now(&self) -> DateTime<Utc> {
        DateTime::<Utc>::from_timestamp(self.epoch.load(AtomicOrdering::SeqCst), 0)
            .expect("valid test timestamp")
    }

    fn as_fn(self: &Arc<Self>) -> Arc<dyn Fn() -> DateTime<Utc> + Send + Sync> {
        let clock = Arc::clone(self);
        Arc::new(move || clock.now())
    }

    fn as_monotonic_fn(self: &Arc<Self>) -> Arc<dyn Fn() -> Duration + Send + Sync> {
        let clock = Arc::clone(self);
        Arc::new(move || Duration::from_secs(clock.monotonic_secs.load(AtomicOrdering::SeqCst)))
    }
}

/// Short temp directory with `0700` permissions (safe for Unix domain socket parent validation
/// and Linux's 107-byte `sun_path` limit).
struct ShortTempDir {
    path: PathBuf,
}

impl ShortTempDir {
    fn new(tag: &str) -> Self {
        let short = &Uuid::new_v4().simple().to_string()[..8];
        let path = PathBuf::from(format!("/tmp/af{tag}-{short}"));
        fs::create_dir_all(&path).expect("create short temp dir");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o700))
            .expect("chmod 0700 short temp dir");
        Self { path }
    }
}

impl Drop for ShortTempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

/// Fake privileged transcode runner used across `af-api` peer tests (zero host I/O).
#[derive(Debug, Default)]
pub(super) struct FakeTranscodeRunnerState {
    pub(super) calls: Vec<PeerTranscodeRequest>,
    pub(super) jellyfin_installed: bool,
    pub(super) transcoding_temp_path: String,
    pub(super) tmp_dir: String,
    pub(super) cache_dir: String,
    pub(super) shim_path: String,
    pub(super) shim_installed: bool,
    pub(super) dropin_enabled: bool,
    pub(super) worker_unit_installed: bool,
    pub(super) worker_unit_active: bool,
    pub(super) jellyfin_uid: Option<u32>,
    pub(super) jellyfin_gid: Option<u32>,
    pub(super) jellyfin_running_ffmpeg: Option<String>,
    pub(super) shim_access_issue: Option<String>,
    pub(super) transcode_env_path: Option<String>,
    pub(super) transcode_env_access_issue: Option<String>,
    pub(super) jellyfin_restart_required: bool,
    pub(super) restart_if_idle_deferred_detail: Option<String>,
    pub(super) silo_installed: bool,
    pub(super) silo_transcoding_temp_path: String,
    pub(super) silo_tmp_dir: String,
    pub(super) silo_cache_dir: String,
    pub(super) silo_dropin_enabled: bool,
    pub(super) silo_uid: Option<u32>,
    pub(super) silo_gid: Option<u32>,
    pub(super) silo_running_ffmpeg: Option<String>,
    pub(super) silo_shim_access_issue: Option<String>,
    pub(super) silo_transcode_env_access_issue: Option<String>,
    pub(super) silo_restart_required: bool,
    pub(super) silo_restart_if_idle_deferred_detail: Option<String>,
    /// When true, simulates an older `af-runner` during a mixed-version self-update window that
    /// rejects the new multi-app request variants with `InvalidInput("unknown variant ...")`.
    pub(super) legacy_runner_mode: bool,
    pub(super) api_restart_required_on_ensure_dir: bool,
    pub(super) api_restart_required_on_install_worker: bool,
    pub(super) cleanup_parity_override: Option<ParityFileCleanupReport>,
    pub(super) fail_next: HashMap<&'static str, PeerTranscodeError>,
    pub(super) fail_app_action: HashMap<(&'static str, TranscodeAppId), PeerTranscodeError>,
    pub(super) inspect_delay: Option<Duration>,
    pub(super) silo_disable_deferred_detail: Option<String>,
}

pub(super) struct FakePeerTranscodeRunner {
    pub(super) state: StdMutex<FakeTranscodeRunnerState>,
}

impl FakePeerTranscodeRunner {
    pub(super) fn new() -> Self {
        let silo_desc = TranscodeAppId::Silo.descriptor();
        Self {
            state: StdMutex::new(FakeTranscodeRunnerState {
                calls: Vec::new(),
                jellyfin_installed: true,
                transcoding_temp_path: DEFAULT_JELLYFIN_TRANSCODE_DIR.to_string(),
                tmp_dir: DEFAULT_JELLYFIN_TMP_DIR.to_string(),
                cache_dir: DEFAULT_JELLYFIN_CACHE_DIR.to_string(),
                shim_path: DEFAULT_TRANSCODE_SHIM_PATH.to_string(),
                shim_installed: false,
                dropin_enabled: false,
                worker_unit_installed: false,
                worker_unit_active: false,
                jellyfin_uid: Some(110),
                jellyfin_gid: Some(115),
                jellyfin_running_ffmpeg: None,
                shim_access_issue: None,
                transcode_env_path: None,
                transcode_env_access_issue: None,
                jellyfin_restart_required: false,
                restart_if_idle_deferred_detail: None,
                silo_installed: false,
                silo_transcoding_temp_path: silo_desc.default_transcode_dir.to_string(),
                silo_tmp_dir: silo_desc.default_tmp_dir.to_string(),
                silo_cache_dir: silo_desc.cache_root.to_string(),
                silo_dropin_enabled: false,
                silo_uid: None,
                silo_gid: None,
                silo_running_ffmpeg: None,
                silo_shim_access_issue: None,
                silo_transcode_env_access_issue: None,
                silo_restart_required: false,
                silo_restart_if_idle_deferred_detail: None,
                legacy_runner_mode: false,
                api_restart_required_on_ensure_dir: false,
                api_restart_required_on_install_worker: false,
                cleanup_parity_override: None,
                fail_next: HashMap::new(),
                fail_app_action: HashMap::new(),
                inspect_delay: None,
                silo_disable_deferred_detail: None,
            }),
        }
    }

    fn new_arc() -> Arc<Self> {
        Arc::new(Self::new())
    }

    /// Creates a fake runner with Jellyfin enabled and mapped to the current test process UID/GID
    /// so direct `ensure_dispatcher_started` fixture tests exercise real kernel `SO_PEERCRED`.
    fn new_arc_jellyfin_enabled_for_current_uid() -> Arc<Self> {
        let runner = Self::new_arc();
        {
            let mut st = runner.state.lock().unwrap();
            st.jellyfin_installed = true;
            st.shim_installed = true;
            st.dropin_enabled = true;
            // SAFETY: `geteuid` and `getegid` always succeed on Unix.
            st.jellyfin_uid = Some(unsafe { libc::geteuid() });
            st.jellyfin_gid = Some(unsafe { libc::getegid() });
        }
        runner
    }

    fn build_app_paths(st: &FakeTranscodeRunnerState, app: TranscodeAppId) -> TranscodeAppPaths {
        match app {
            TranscodeAppId::Jellyfin => TranscodeAppPaths {
                app: TranscodeAppId::Jellyfin,
                installed: st.jellyfin_installed,
                service_active: st.jellyfin_installed,
                transcoding_temp_path: st.transcoding_temp_path.clone(),
                tmp_dir: st.tmp_dir.clone(),
                cache_dir: st.cache_dir.clone(),
                shim_path: st.shim_path.clone(),
                shim_installed: st.shim_installed,
                dropin_enabled: st.dropin_enabled,
                worker_unit_installed: st.worker_unit_installed,
                worker_unit_active: st.worker_unit_active,
                uid: st.jellyfin_uid,
                gid: st.jellyfin_gid,
                running_ffmpeg: st.jellyfin_running_ffmpeg.clone(),
                shim_access_issue: st.shim_access_issue.clone(),
                transcode_env_path: st.transcode_env_path.clone(),
                transcode_env_access_issue: st.transcode_env_access_issue.clone(),
                restart_required: st.jellyfin_restart_required,
            },
            TranscodeAppId::Silo => TranscodeAppPaths {
                app: TranscodeAppId::Silo,
                installed: st.silo_installed,
                service_active: st.silo_installed,
                transcoding_temp_path: st.silo_transcoding_temp_path.clone(),
                tmp_dir: st.silo_tmp_dir.clone(),
                cache_dir: st.silo_cache_dir.clone(),
                shim_path: st.shim_path.clone(),
                shim_installed: st.shim_installed,
                dropin_enabled: st.silo_dropin_enabled,
                worker_unit_installed: st.worker_unit_installed,
                worker_unit_active: st.worker_unit_active,
                uid: st.silo_uid,
                gid: st.silo_gid,
                running_ffmpeg: st.silo_running_ffmpeg.clone(),
                shim_access_issue: st.silo_shim_access_issue.clone(),
                transcode_env_path: st.transcode_env_path.clone(),
                transcode_env_access_issue: st.silo_transcode_env_access_issue.clone(),
                restart_required: st.silo_restart_required,
            },
        }
    }

    fn action_name(req: &PeerTranscodeRequest) -> &'static str {
        match req {
            PeerTranscodeRequest::InspectJellyfinPaths => "inspect_jellyfin_paths",
            PeerTranscodeRequest::EnsureDispatcherDir => "ensure_dispatcher_dir",
            PeerTranscodeRequest::InstallShim => "install_shim",
            PeerTranscodeRequest::EnableJellyfin => "enable_jellyfin",
            PeerTranscodeRequest::RestartJellyfinIfIdle => "restart_jellyfin_if_idle",
            PeerTranscodeRequest::DisableJellyfin => "disable_jellyfin",
            PeerTranscodeRequest::InstallWorkerUnit => "install_worker_unit",
            PeerTranscodeRequest::RemoveWorkerUnit => "remove_worker_unit",
            PeerTranscodeRequest::ExportTranscodeDirs { .. } => "export_transcode_dirs",
            PeerTranscodeRequest::RemoveTranscodeExports { .. } => "remove_transcode_exports",
            PeerTranscodeRequest::MountTranscodeDirs { .. } => "mount_transcode_dirs",
            PeerTranscodeRequest::RemoveTranscodeMounts { .. } => "remove_transcode_mounts",
            PeerTranscodeRequest::BindMedia { .. } => "bind_media",
            PeerTranscodeRequest::RemoveBindMedia { .. } => "remove_bind_media",
            PeerTranscodeRequest::ScheduleApiRestart => "schedule_api_restart",
            PeerTranscodeRequest::CleanupParityFile { .. } => "cleanup_parity_file",
            PeerTranscodeRequest::InspectAppPaths { .. } => "inspect_app_paths",
            PeerTranscodeRequest::InspectAllApps => "inspect_all_apps",
            PeerTranscodeRequest::EnableApp { .. } => "enable_app",
            PeerTranscodeRequest::DisableApp { .. } => "disable_app",
            PeerTranscodeRequest::RestartAppIfIdle { .. } => "restart_app_if_idle",
            PeerTranscodeRequest::ExportAppTranscodeDirs { .. } => "export_app_transcode_dirs",
        }
    }

    fn call_count(&self) -> usize {
        self.state.lock().unwrap().calls.len()
    }

    fn count_action(&self, action: &str) -> usize {
        self.state
            .lock()
            .unwrap()
            .calls
            .iter()
            .filter(|req| Self::action_name(req) == action)
            .count()
    }
}

impl PeerTranscodeRunner for FakePeerTranscodeRunner {
    fn dispatch<'a>(
        &'a self,
        req: &'a PeerTranscodeRequest,
    ) -> BoxFuture<'a, Result<PeerTranscodeResponse, PeerTranscodeError>> {
        let action = Self::action_name(req);
        let inspect_delay = if matches!(req, PeerTranscodeRequest::InspectAllApps) {
            self.state.lock().unwrap().inspect_delay
        } else {
            None
        };
        let app_for_req = match req {
            PeerTranscodeRequest::EnableApp { app }
            | PeerTranscodeRequest::DisableApp { app }
            | PeerTranscodeRequest::RestartAppIfIdle { app }
            | PeerTranscodeRequest::InspectAppPaths { app } => Some(*app),
            _ => None,
        };
        let res = (|| {
            let mut st = self.state.lock().unwrap();
            st.calls.push(req.clone());
            if let Some(app) = app_for_req {
                if let Some(err) = st.fail_app_action.remove(&(action, app)) {
                    return Err(err);
                }
            }
            if let Some(err) = st.fail_next.remove(action) {
                return Err(err);
            }
            match req {
                PeerTranscodeRequest::InspectJellyfinPaths => Ok(
                    PeerTranscodeResponse::JellyfinPaths(JellyfinTranscodePaths {
                        transcoding_temp_path: st.transcoding_temp_path.clone(),
                        tmp_dir: st.tmp_dir.clone(),
                        cache_dir: st.cache_dir.clone(),
                        shim_path: st.shim_path.clone(),
                        shim_installed: st.shim_installed,
                        dropin_enabled: st.dropin_enabled,
                        worker_unit_installed: st.worker_unit_installed,
                        worker_unit_active: st.worker_unit_active,
                        jellyfin_uid: st.jellyfin_uid,
                        jellyfin_gid: st.jellyfin_gid,
                        jellyfin_running_ffmpeg: st.jellyfin_running_ffmpeg.clone(),
                        shim_access_issue: st.shim_access_issue.clone(),
                        transcode_env_path: st.transcode_env_path.clone(),
                        transcode_env_access_issue: st.transcode_env_access_issue.clone(),
                        jellyfin_restart_required: st.jellyfin_restart_required,
                    }),
                ),
                PeerTranscodeRequest::EnsureDispatcherDir => {
                    Ok(PeerTranscodeResponse::Mutation(TranscodeMutationReport {
                        changed: true,
                        detail: "dispatcher runtime dir ensured".to_string(),
                        units: Vec::new(),
                        paths: vec!["/run/aetherflow-transcode".to_string()],
                        api_restart_required: st.api_restart_required_on_ensure_dir,
                    }))
                }
                PeerTranscodeRequest::InstallShim => {
                    st.shim_installed = true;
                    Ok(PeerTranscodeResponse::Mutation(TranscodeMutationReport {
                        changed: true,
                        detail: "shim installed".to_string(),
                        units: Vec::new(),
                        paths: vec![st.shim_path.clone()],
                        api_restart_required: false,
                    }))
                }
                PeerTranscodeRequest::EnableJellyfin => {
                    st.dropin_enabled = true;
                    Ok(PeerTranscodeResponse::Mutation(TranscodeMutationReport {
                        changed: true,
                        detail: "jellyfin drop-in enabled".to_string(),
                        units: vec!["jellyfin.service".to_string()],
                        paths: Vec::new(),
                        api_restart_required: false,
                    }))
                }
                PeerTranscodeRequest::RestartJellyfinIfIdle => {
                    if let Some(detail) = st.restart_if_idle_deferred_detail.clone() {
                        Ok(PeerTranscodeResponse::Mutation(TranscodeMutationReport {
                            changed: false,
                            detail,
                            units: vec!["jellyfin.service".to_string()],
                            paths: Vec::new(),
                            api_restart_required: false,
                        }))
                    } else {
                        st.jellyfin_running_ffmpeg = Some(st.shim_path.clone());
                        st.jellyfin_restart_required = false;
                        Ok(PeerTranscodeResponse::Mutation(TranscodeMutationReport {
                            changed: true,
                            detail: "Restarted idle jellyfin.service".to_string(),
                            units: vec!["jellyfin.service".to_string()],
                            paths: Vec::new(),
                            api_restart_required: false,
                        }))
                    }
                }
                PeerTranscodeRequest::DisableJellyfin => {
                    st.dropin_enabled = false;
                    Ok(PeerTranscodeResponse::Mutation(TranscodeMutationReport {
                        changed: true,
                        detail: "jellyfin drop-in disabled".to_string(),
                        units: vec!["jellyfin.service".to_string()],
                        paths: Vec::new(),
                        api_restart_required: false,
                    }))
                }
                PeerTranscodeRequest::InstallWorkerUnit => {
                    st.worker_unit_installed = true;
                    st.worker_unit_active = true;
                    Ok(PeerTranscodeResponse::Mutation(TranscodeMutationReport {
                        changed: true,
                        detail: "worker unit installed".to_string(),
                        units: vec!["af-transcode-worker.service".to_string()],
                        paths: Vec::new(),
                        api_restart_required: st.api_restart_required_on_install_worker,
                    }))
                }
                PeerTranscodeRequest::RemoveWorkerUnit => {
                    st.worker_unit_installed = false;
                    st.worker_unit_active = false;
                    Ok(PeerTranscodeResponse::Mutation(TranscodeMutationReport {
                        changed: true,
                        detail: "worker unit removed".to_string(),
                        units: vec!["af-transcode-worker.service".to_string()],
                        paths: Vec::new(),
                        api_restart_required: false,
                    }))
                }
                PeerTranscodeRequest::ExportTranscodeDirs { paths, .. } => {
                    Ok(PeerTranscodeResponse::Mutation(TranscodeMutationReport {
                        changed: true,
                        detail: "transcode dirs exported".to_string(),
                        units: Vec::new(),
                        paths: paths.clone(),
                        api_restart_required: false,
                    }))
                }
                PeerTranscodeRequest::RemoveTranscodeExports { .. } => {
                    Ok(PeerTranscodeResponse::Mutation(TranscodeMutationReport {
                        changed: true,
                        detail: "transcode exports removed".to_string(),
                        units: Vec::new(),
                        paths: Vec::new(),
                        api_restart_required: false,
                    }))
                }
                PeerTranscodeRequest::MountTranscodeDirs { paths, .. }
                | PeerTranscodeRequest::RemoveTranscodeMounts { paths, .. } => {
                    Ok(PeerTranscodeResponse::Mutation(TranscodeMutationReport {
                        changed: true,
                        detail: "transcode mounts updated".to_string(),
                        units: Vec::new(),
                        paths: paths.clone(),
                        api_restart_required: false,
                    }))
                }
                PeerTranscodeRequest::BindMedia { to, .. }
                | PeerTranscodeRequest::RemoveBindMedia { to } => {
                    Ok(PeerTranscodeResponse::Mutation(TranscodeMutationReport {
                        changed: true,
                        detail: "bind media updated".to_string(),
                        units: Vec::new(),
                        paths: vec![to.clone()],
                        api_restart_required: false,
                    }))
                }
                PeerTranscodeRequest::ScheduleApiRestart => {
                    Ok(PeerTranscodeResponse::Mutation(TranscodeMutationReport {
                        changed: true,
                        detail: "scheduled deferred API restart".to_string(),
                        units: vec!["aetherflow-api.service".to_string()],
                        paths: Vec::new(),
                        api_restart_required: false,
                    }))
                }
                PeerTranscodeRequest::CleanupParityFile { dir, file_name } => {
                    if let Some(ref ov) = st.cleanup_parity_override {
                        return Ok(PeerTranscodeResponse::ParityFileCleanup(ov.clone()));
                    }
                    let path = Path::new(dir).join(file_name);
                    match fs::symlink_metadata(&path) {
                        Ok(meta) => {
                            let size_bytes = meta.len();
                            let removed = fs::remove_file(&path).is_ok();
                            Ok(PeerTranscodeResponse::ParityFileCleanup(
                                ParityFileCleanupReport {
                                    existed: true,
                                    size_bytes,
                                    removed,
                                },
                            ))
                        }
                        Err(_) => Ok(PeerTranscodeResponse::ParityFileCleanup(
                            ParityFileCleanupReport {
                                existed: false,
                                size_bytes: 0,
                                removed: false,
                            },
                        )),
                    }
                }
                PeerTranscodeRequest::InspectAppPaths { app } => {
                    if st.legacy_runner_mode {
                        return Err(PeerTranscodeError::InvalidInput(
                            "unknown variant `inspect_app_paths`, expected one of legacy actions"
                                .to_string(),
                        ));
                    }
                    Ok(PeerTranscodeResponse::AppPaths(Self::build_app_paths(
                        &st, *app,
                    )))
                }
                PeerTranscodeRequest::InspectAllApps => {
                    if st.legacy_runner_mode {
                        return Err(PeerTranscodeError::InvalidInput(
                            "unknown variant `inspect_all_apps`, expected one of legacy actions"
                                .to_string(),
                        ));
                    }
                    Ok(PeerTranscodeResponse::AppsInspection(
                        TranscodeAppsInspection {
                            apps: TranscodeAppId::ALL
                                .into_iter()
                                .map(|app| Self::build_app_paths(&st, app))
                                .collect(),
                        },
                    ))
                }
                PeerTranscodeRequest::EnableApp { app } => {
                    if st.legacy_runner_mode {
                        return Err(PeerTranscodeError::InvalidInput(
                            "unknown variant `enable_app`, expected one of legacy actions"
                                .to_string(),
                        ));
                    }
                    match app {
                        TranscodeAppId::Jellyfin => {
                            st.dropin_enabled = true;
                            st.jellyfin_running_ffmpeg = Some(st.shim_path.clone());
                            st.jellyfin_restart_required = false;
                        }
                        TranscodeAppId::Silo => {
                            st.silo_dropin_enabled = true;
                            st.silo_running_ffmpeg = Some(st.shim_path.clone());
                            st.silo_restart_required = false;
                        }
                    }
                    Ok(PeerTranscodeResponse::Mutation(TranscodeMutationReport {
                        changed: true,
                        detail: format!("{} drop-in enabled", app.as_str()),
                        units: vec![app.descriptor().service_unit.to_string()],
                        paths: Vec::new(),
                        api_restart_required: false,
                    }))
                }
                PeerTranscodeRequest::DisableApp { app } => {
                    if st.legacy_runner_mode {
                        return Err(PeerTranscodeError::InvalidInput(
                            "unknown variant `disable_app`, expected one of legacy actions"
                                .to_string(),
                        ));
                    }
                    let mut detail = format!("{} drop-in disabled", app.as_str());
                    match app {
                        TranscodeAppId::Jellyfin => {
                            st.dropin_enabled = false;
                            st.jellyfin_running_ffmpeg =
                                Some(app.descriptor().default_real_ffmpeg.to_string());
                            st.jellyfin_restart_required = false;
                        }
                        TranscodeAppId::Silo => {
                            st.silo_dropin_enabled = false;
                            if let Some(deferred) = st.silo_disable_deferred_detail.clone() {
                                st.silo_restart_required = true;
                                detail = deferred;
                            } else {
                                st.silo_running_ffmpeg =
                                    Some(app.descriptor().default_real_ffmpeg.to_string());
                                st.silo_restart_required = false;
                            }
                        }
                    }
                    Ok(PeerTranscodeResponse::Mutation(TranscodeMutationReport {
                        changed: true,
                        detail,
                        units: vec![app.descriptor().service_unit.to_string()],
                        paths: Vec::new(),
                        api_restart_required: false,
                    }))
                }
                PeerTranscodeRequest::RestartAppIfIdle { app } => {
                    if st.legacy_runner_mode {
                        return Err(PeerTranscodeError::InvalidInput(
                            "unknown variant `restart_app_if_idle`, expected one of legacy actions"
                                .to_string(),
                        ));
                    }
                    let deferred = match app {
                        TranscodeAppId::Jellyfin => st.restart_if_idle_deferred_detail.clone(),
                        TranscodeAppId::Silo => st.silo_restart_if_idle_deferred_detail.clone(),
                    };
                    if let Some(detail) = deferred {
                        Ok(PeerTranscodeResponse::Mutation(TranscodeMutationReport {
                            changed: false,
                            detail,
                            units: vec![app.descriptor().service_unit.to_string()],
                            paths: Vec::new(),
                            api_restart_required: false,
                        }))
                    } else {
                        match app {
                            TranscodeAppId::Jellyfin => {
                                if st.dropin_enabled {
                                    st.jellyfin_running_ffmpeg = Some(st.shim_path.clone());
                                } else {
                                    st.jellyfin_running_ffmpeg =
                                        Some(app.descriptor().default_real_ffmpeg.to_string());
                                }
                                st.jellyfin_restart_required = false;
                            }
                            TranscodeAppId::Silo => {
                                if st.silo_dropin_enabled {
                                    st.silo_running_ffmpeg = Some(st.shim_path.clone());
                                } else {
                                    st.silo_running_ffmpeg =
                                        Some(app.descriptor().default_real_ffmpeg.to_string());
                                }
                                st.silo_restart_required = false;
                            }
                        }
                        Ok(PeerTranscodeResponse::Mutation(TranscodeMutationReport {
                            changed: true,
                            detail: format!("Restarted idle {}", app.descriptor().service_unit),
                            units: vec![app.descriptor().service_unit.to_string()],
                            paths: Vec::new(),
                            api_restart_required: false,
                        }))
                    }
                }
                PeerTranscodeRequest::ExportAppTranscodeDirs { entries, .. } => {
                    if st.legacy_runner_mode {
                        return Err(PeerTranscodeError::InvalidInput(
                            "unknown variant `export_app_transcode_dirs`, expected one of legacy actions"
                                .to_string(),
                        ));
                    }
                    Ok(PeerTranscodeResponse::Mutation(TranscodeMutationReport {
                        changed: true,
                        detail: "app transcode dirs exported".to_string(),
                        units: Vec::new(),
                        paths: entries.iter().map(|e| e.path.clone()).collect(),
                        api_restart_required: false,
                    }))
                }
            }
        })();
        Box::pin(async move {
            if let Some(delay) = inspect_delay {
                tokio::time::sleep(delay).await;
            }
            res
        })
    }
}

struct FakeJellyfinProbe {
    outcome: StdMutex<JellyfinFfmpegProbeOutcome>,
    playback_status: StdMutex<JellyfinPlaybackStatus>,
}

impl FakeJellyfinProbe {
    fn new(outcome: JellyfinFfmpegProbeOutcome) -> Arc<Self> {
        Arc::new(Self {
            outcome: StdMutex::new(outcome),
            playback_status: StdMutex::new(JellyfinPlaybackStatus::Unknown),
        })
    }

    fn set(&self, outcome: JellyfinFfmpegProbeOutcome) {
        *self.outcome.lock().unwrap() = outcome;
    }

    fn set_playback_status(&self, status: JellyfinPlaybackStatus) {
        *self.playback_status.lock().unwrap() = status;
    }
}

impl JellyfinFfmpegProbe for FakeJellyfinProbe {
    fn probe_reported_ffmpeg<'a>(
        &'a self,
        _runtime: &'a PeerRuntime,
    ) -> BoxFuture<'a, JellyfinFfmpegProbeOutcome> {
        let out = self.outcome.lock().unwrap().clone();
        Box::pin(async move { out })
    }

    fn probe_playback_status<'a>(
        &'a self,
        _runtime: &'a PeerRuntime,
    ) -> BoxFuture<'a, JellyfinPlaybackStatus> {
        let status = *self.playback_status.lock().unwrap();
        Box::pin(async move { status })
    }
}

fn sample_caps(
    pkg_ver: Option<&str>,
    ff_ver: Option<&str>,
    encoders: &[&str],
    nodes: &[(&str, &str, &str)],
) -> TranscodeCapabilities {
    let render_nodes: Vec<RenderNodeInfo> = nodes
        .iter()
        .map(|(path, vendor_id, vendor)| RenderNodeInfo {
            path: (*path).to_string(),
            vendor_id: Some((*vendor_id).to_string()),
            vendor: Some((*vendor).to_string()),
            vaapi_driver: None,
            vaapi_decode_codecs: Vec::new(),
            vaapi_encode_codecs: Vec::new(),
            supports_vpp: false,
        })
        .collect();
    let primary_render_node = render_nodes.first().map(|n| n.path.clone());
    TranscodeCapabilities {
        ffmpeg_path: "/usr/lib/jellyfin-ffmpeg/ffmpeg".to_string(),
        ffmpeg_version: ff_ver.map(ToString::to_string),
        ffmpeg_version_line: ff_ver.map(|v| format!("ffmpeg version {v}")),
        package_name: pkg_ver.map(|_| "jellyfin-ffmpeg7".to_string()),
        package_version: pkg_ver.map(ToString::to_string),
        encoders: encoders.iter().map(|s| (*s).to_string()).collect(),
        render_nodes,
        primary_render_node,
        worker_max_jobs: None,
        hw_decoders: Vec::new(),
        hw_encoders_verified: false,
        adapt_backend_mode: None,
        vulkan_compute: None,
        vulkan_device: None,
        vulkan_video: None,
        vulkan_video_decode_codecs: Vec::new(),
        vulkan_video_encode_codecs: Vec::new(),
        cpu_adapt_features: Vec::new(),
    }
}

fn build_transcode_runtime(
    name: &str,
    runner: Arc<dyn PeerRunner>,
    transcode_runner: Arc<FakePeerTranscodeRunner>,
    public_transport: Arc<dyn super::PublicPairingTransport>,
    clock: &Arc<TestClock>,
) -> (Arc<PeerRuntime>, Arc<StdMutex<Connection>>) {
    let db_conn = open_isolated_peer_db();
    db_peers::ensure_peer_grant_schema_invariants(&db_conn.lock().unwrap())
        .expect("ensure peer grant schema invariants");
    let (revocation_tx, _) = broadcast::channel(64);
    let rt = Arc::new(PeerRuntime {
        db: PeerDb::Isolated(Arc::clone(&db_conn)),
        runner,
        storage_runner: Arc::new(FakePeerStorageRunner::new()),
        mount_health: MountHealthTracker::new(),
        transcode_runner,
        transcode_state: Arc::new(TranscodeRuntimeState::new()),
        public_transport,
        revocation_tx,
        pairing_rate_limiter: super::pairing::PairingRateLimiter::new(
            super::pairing::PAIRING_RATE_LIMIT_PER_MIN,
            Duration::from_secs(60),
        ),
        attempt_locks: KeyedAsyncLockPool::new(),
        link_locks: KeyedAsyncLockPool::new(),
        link_semaphores: StdMutex::new(HashMap::new()),
        link_ws_semaphores: StdMutex::new(HashMap::new()),
        tunnel_clients: StdMutex::new(HashMap::new()),
        proxy_tunnel_clients: StdMutex::new(HashMap::new()),
        listener_state: TokioMutex::new(None),
        health_shutdown: TokioMutex::new(None),
        clock: clock.as_fn(),
        monotonic_clock: clock.as_monotonic_fn(),
        lock_wait_timeout: PEER_LOCK_WAIT_TIMEOUT,
        listen_port: 0,
        max_conn_per_link: 64,
        max_ws_per_link: 16,
        proxy_header_timeout: Duration::from_secs(30),
        rtt_warn_ms: 25.0,
        server_name_override: Some(name.to_string()),
        version_override: Some("4.0.0-p9-test".to_string()),
        tunnel_binding: TunnelTransportBinding::LoopbackFixture,
        tunnel_request_timeout: Duration::from_secs(3),
        tunnel_port_overrides: RwLock::new(HashMap::new()),
        interface_index_override: RwLock::new(None),
        bind_listener_in_handlers: true,
        management_router_override: None,
        allowed_fs_roots_override: None,
    });
    (rt, db_conn)
}

/// Inserts a matching active inbound grant on the worker node (`worker_db`) and corresponding
/// received grant + held credential on the controller node (`ctrl_db` / `ctrl_runner`).
#[allow(clippy::too_many_arguments)]
fn install_transcode_grant_pair(
    ctrl_db: &Arc<StdMutex<Connection>>,
    ctrl_runner: &Arc<FakePeerRunner>,
    ctrl_link_id: &str,
    worker_db: &Arc<StdMutex<Connection>>,
    worker_link_id: &str,
    worker_peer_name: &str,
    access: AccessMap,
    now_rfc3339: &str,
) -> (String, String, i64) {
    let grant_id = format!("grant-{}", Uuid::new_v4().simple());
    let raw_token = format!("gtok-{}", Uuid::new_v4().simple());
    let token_hash = sha256_prefixed(&raw_token);

    // Ensure dedicated `account_type = 'peer'` admin run-as user exists on worker DB.
    let run_as_uid: i64 = {
        let conn = worker_db.lock().unwrap();
        let username = format!("peer-{worker_peer_name}");
        conn.execute(
            "INSERT OR IGNORE INTO users (username, role, account_type) VALUES (?1, 'admin', 'peer')",
            rusqlite::params![username],
        )
        .expect("insert peer run-as user");
        let uid: i64 = conn
            .query_row(
                "SELECT id FROM users WHERE username = ?1",
                rusqlite::params![username],
                |r| r.get(0),
            )
            .expect("query peer run-as user id");
        db_peers::insert_peer_grant(
            &conn,
            &PeerGrant {
                id: grant_id.clone(),
                link_id: worker_link_id.to_string(),
                run_as_user_id: uid,
                access: access.clone(),
                token_hash: Some(token_hash),
                created_by: "alice".to_string(),
                created_at: now_rfc3339.to_string(),
                revoked_at: None,
            },
        )
        .expect("insert inbound peer grant");
        uid
    };

    {
        let conn = ctrl_db.lock().unwrap();
        db_peers::upsert_peer_received_grant(
            &conn,
            &PeerReceivedGrant {
                link_id: ctrl_link_id.to_string(),
                grant_id: grant_id.clone(),
                run_as_user_id: run_as_uid,
                access,
                created_by: "alice".to_string(),
                created_at: now_rfc3339.to_string(),
                generation: 1,
                revoked_at: None,
                credential_id: None,
                updated_at: now_rfc3339.to_string(),
            },
        )
        .expect("upsert received grant");
    }

    ctrl_runner.state.lock().unwrap().credentials.insert(
        (PeerCredentialSlot::GrantToken, ctrl_link_id.to_string()),
        raw_token.clone(),
    );

    (grant_id, raw_token, run_as_uid)
}

/// Writes an executable fake `ffmpeg` shell script supporting:
/// - normal encode mode (echoes stdin to stdout, logs args to stderr, optional `--exit N`,
///   and writes non-empty bytes to the final argument if it ends with `.ts`)
/// - sleep mode (`--sleep-pid-file <path>`: writes PID + spawns child sleep and sleeps 60s)
fn write_fake_ffmpeg_script(dir: &Path, name: &str, body: &str) -> PathBuf {
    let path = dir.join(name);
    fs::write(&path, body).expect("write fake ffmpeg script");
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).expect("chmod 0755 fake ffmpeg");
    path
}

fn standard_fake_ffmpeg_body() -> &'static str {
    r#"#!/bin/sh
set -eu
EXIT_CODE=0
SLEEP_PID_FILE=""
LAST_ARG=""
PREV=""
for arg in "$@"; do
  if [ "$PREV" = "--exit-code" ]; then
    EXIT_CODE="$arg"
    PREV=""
    continue
  fi
  if [ "$PREV" = "--sleep-pid-file" ]; then
    SLEEP_PID_FILE="$arg"
    PREV=""
    continue
  fi
  case "$arg" in
    --exit-code=*)
      EXIT_CODE="${arg#--exit-code=}"
      ;;
    --sleep-pid-file=*)
      SLEEP_PID_FILE="${arg#--sleep-pid-file=}"
      ;;
    --exit-code|--sleep-pid-file)
      PREV="$arg"
      ;;
    *)
      LAST_ARG="$arg"
      ;;
  esac
done

if [ -n "$SLEEP_PID_FILE" ]; then
  echo "$$" > "$SLEEP_PID_FILE"
  sleep 60 &
  wait
  exit 0
fi

case "$LAST_ARG" in
  *.ts)
    printf 'FAKE_MPEGTS_PACKET_DATA_1234567890' > "$LAST_ARG"
    ;;
esac

printf 'stderr:args=%s\n' "$*" >&2
if [ ! -t 0 ]; then
  cat || true
fi
exit "$EXIT_CODE"
"#
}

/// Spawns a real `af_transcode::worker` listening on `worker_sock` backed by `fake_ffmpeg`,
/// returning a shutdown trigger and task handle.
fn spawn_real_worker(
    worker_sock: PathBuf,
    fake_ffmpeg: PathBuf,
    max_jobs: usize,
) -> (watch::Sender<bool>, tokio::task::JoinHandle<()>) {
    let mut cfg = WorkerConfig::for_paths(worker_sock, fake_ffmpeg.clone());
    cfg.max_concurrent_jobs = max_jobs;
    cfg.socket_mode = DEFAULT_WORKER_SOCKET_MODE;
    let bound = bind_worker_socket(&cfg).expect("bind real worker socket");
    let canonical_ffmpeg = fs::canonicalize(&fake_ffmpeg).expect("canonicalize fake ffmpeg");
    let (tx, mut rx) = watch::channel(false);
    let task = tokio::spawn(async move {
        let _ = serve_worker_listener(bound, cfg, canonical_ffmpeg, async move {
            let _ = rx.changed().await;
        })
        .await;
    });
    (tx, task)
}

fn pid_is_alive(pid: i32) -> bool {
    // SAFETY: `kill(pid, 0)` only checks existence of `pid` without delivering a signal.
    let rc = unsafe { libc::kill(pid, 0) };
    if rc == 0 {
        return true;
    }
    std::io::Error::last_os_error().raw_os_error() != Some(libc::ESRCH)
}

fn audit_actions_list(db: &Arc<StdMutex<Connection>>) -> Vec<String> {
    let conn = db.lock().unwrap();
    let mut stmt = conn
        .prepare("SELECT action FROM admin_audit_log ORDER BY id ASC")
        .unwrap();
    stmt.query_map([], |r| r.get(0))
        .unwrap()
        .map(|r| r.unwrap())
        .collect()
}

fn notification_rows(db: &Arc<StdMutex<Connection>>) -> Vec<(String, String)> {
    let conn = db.lock().unwrap();
    let mut stmt = conn
        .prepare("SELECT title, message FROM notifications ORDER BY id ASC")
        .unwrap();
    stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .map(|r| r.unwrap())
        .collect()
}

async fn wait_for_job_count(db: &Arc<StdMutex<Connection>>, expected: usize) -> Vec<TranscodeJob> {
    let mut jobs = Vec::new();
    for _ in 0..50 {
        jobs = db_peers::list_transcode_jobs(&db.lock().unwrap(), 20).unwrap();
        if jobs.len() >= expected {
            return jobs;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    jobs
}

/// Global async mutex serializing tests that temporarily mutate process-wide `cwd` and
/// `TMPDIR` via [`ScopedShimProcessEnv`] so parallel `#[tokio::test]` tasks cannot race.
static SHIM_PROCESS_ENV_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// RAII guard for in-process `run_shim_protocol` tests: temporarily points process `cwd` and
/// `TMPDIR` at a neutral `/tmp` fixture directory so tests do not fail when the cargo test
/// runner itself is launched from a checkout under `/home` (or with `TMPDIR` under `/home`).
struct ScopedShimProcessEnv {
    prev_cwd: PathBuf,
    prev_tmpdir: Option<std::ffi::OsString>,
    // Held across `Drop::drop` (Rust runs `Drop::drop` before dropping struct fields),
    // ensuring `cwd` and `TMPDIR` are restored before another test can acquire the lock.
    _guard: tokio::sync::MutexGuard<'static, ()>,
}

impl ScopedShimProcessEnv {
    async fn enter(dir: &Path) -> Self {
        let guard = SHIM_PROCESS_ENV_LOCK.lock().await;
        let prev_cwd = std::env::current_dir().expect("read current_dir");
        let prev_tmpdir = std::env::var_os("TMPDIR");
        std::env::set_current_dir(dir).expect("set neutral test cwd");
        std::env::set_var("TMPDIR", dir);
        Self {
            prev_cwd,
            prev_tmpdir,
            _guard: guard,
        }
    }
}

impl Drop for ScopedShimProcessEnv {
    fn drop(&mut self) {
        let _ = std::env::set_current_dir(&self.prev_cwd);
        match &self.prev_tmpdir {
            Some(val) => std::env::set_var("TMPDIR", val),
            None => std::env::remove_var("TMPDIR"),
        }
    }
}

/// Helper to create a pipe with `input` written and write-end closed, returning an `OwnedFd`
/// suitable for passing to `af_transcode::shim::run_shim_protocol`.
fn make_stdin_pipe(input: &[u8]) -> std::os::fd::OwnedFd {
    use std::io::Write as _;
    use std::os::fd::FromRawFd;

    let mut fds = [0i32; 2];
    // SAFETY: `pipe` initializes the 2-element `fds` array on success.
    let rc = unsafe { libc::pipe(fds.as_mut_ptr()) };
    assert_eq!(rc, 0, "pipe() failed");
    // SAFETY: newly created pipe descriptors owned exclusively here.
    let read_fd = unsafe { std::os::fd::OwnedFd::from_raw_fd(fds[0]) };
    let mut write_file = unsafe { fs::File::from_raw_fd(fds[1]) };
    if !input.is_empty() {
        write_file.write_all(input).expect("write stdin pipe");
    }
    drop(write_file);
    read_fd
}

// ─────────────────────────────────────────────────────────────────────────────
// 1. Debian Policy §5.6.12 Version Comparison & Mismatch Alignment
// ─────────────────────────────────────────────────────────────────────────────

// ─────────────────────────────────────────────────────────────────────────────
// 2. Weighted Selection, Eligibility Filtering, Cooldown Recovery & RunLocal Fallback
// ─────────────────────────────────────────────────────────────────────────────

// ─────────────────────────────────────────────────────────────────────────────
// 3. End-to-End Local Fixture Relay: Shim -> Dispatcher -> WS Tunnel -> Worker -> Fake FFmpeg
// ─────────────────────────────────────────────────────────────────────────────

#[tokio::test]
async fn end_to_end_local_fixture_relay_stdout_stderr_stdin_and_exit_code() {
    let ips = next_transcode_loopback_ips(2);
    let (ip_a, ip_b) = (ips[0], ips[1]);
    let clock = TestClock::new(1_800_910_000);
    let tmp = ShortTempDir::new("e2e");
    let _shim_env = ScopedShimProcessEnv::enter(&tmp.path).await;
    let fake_ffmpeg = write_fake_ffmpeg_script(&tmp.path, "ffmpeg", standard_fake_ffmpeg_body());

    let runner_a = FakePeerRunner::new(fixture_wg_pubkey(211), ip_a, 51821);
    let runner_b = FakePeerRunner::new(fixture_wg_pubkey(212), ip_b, 51821);
    let (rt_b, db_b) = build_transcode_runtime(
        "gpu-worker",
        Arc::clone(&runner_b) as Arc<dyn PeerRunner>,
        FakePeerTranscodeRunner::new_arc(),
        Arc::new(UnreachablePublicTransport),
        &clock,
    );
    let (rt_a, db_a) = build_transcode_runtime(
        "seedbox-1",
        Arc::clone(&runner_a) as Arc<dyn PeerRunner>,
        FakePeerTranscodeRunner::new_arc_jellyfin_enabled_for_current_uid(),
        Arc::new(RouterPublicTransport {
            target_runtime: Arc::clone(&rt_b),
            client_ip: SocketAddr::from(([198, 51, 100, 11], 45011)),
        }),
        &clock,
    );

    let (a_link_id, b_link_id, _) =
        pair_two_test_runtimes(&rt_a, &rt_b, ip_a, ip_b, "gpu-worker").await;
    let mut write_access = AccessMap::none();
    write_access.transcoding = af_db::peers::AccessLevel::Write;
    install_transcode_grant_pair(
        &db_a,
        &runner_a,
        &a_link_id,
        &db_b,
        &b_link_id,
        "seedbox-1",
        write_access,
        &clock.now().to_rfc3339(),
    );

    let worker_sock = tmp.path.join("w.sock");
    let (w_stop, w_task) = spawn_real_worker(worker_sock.clone(), fake_ffmpeg.clone(), 4);
    rt_b.transcode_state.set_worker_socket_override(worker_sock);

    let caps = sample_caps(
        Some("8.1.3-2-trixie"),
        Some("8.1.3-Jellyfin"),
        &["libx264"],
        &[],
    );
    rt_a.transcode_state
        .set_local_capabilities_override(Some(caps.clone()));
    rt_a.transcode_state
        .record_remote_capabilities(&a_link_id, caps);
    db_peers::upsert_transcode_worker(
        &db_a.lock().unwrap(),
        &af_db::peers::TranscodeWorker {
            link_id: a_link_id.clone(),
            enabled: true,
            weight: 1,
            max_jobs: 2,
            ffmpeg_version: Some("8.1.3-Jellyfin".to_string()),
            encoders: Some(r#"["libx264"]"#.to_string()),
            render_node: None,
            parity_ok: true,
            parity_error: None,
        },
    )
    .unwrap();

    let disp_sock = tmp.path.join("d.sock");
    rt_a.transcode_state
        .set_dispatcher_socket_override(disp_sock.clone());
    ensure_dispatcher_started(&rt_a).await.unwrap();

    // Verify dispatcher socket has restricted 0660 permissions (no world access)
    let sock_mode = fs::symlink_metadata(&disp_sock)
        .unwrap()
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(sock_mode, 0o660);

    let shim_cfg = ShimConfig {
        real_ffmpeg: fake_ffmpeg,
        dispatcher_socket: disp_sock,
        handshake_timeout: Duration::from_secs(2),
        frame_write_timeout: Duration::from_secs(5),
    };

    // Successful remote encode with stdin -> stdout echo & stderr capture
    {
        let payload = b"hello-over-tunnel-stdin-payload";
        let stdin_fd = make_stdin_pipe(payload);
        let mut stdout = Vec::new();
        let mut stderr = Vec::new();
        let decision = run_shim_protocol(
            &[
                "-i".into(),
                "pipe:0".into(),
                "-c:v".into(),
                "libx264".into(),
                "/var/cache/jellyfin/transcodes/out.mkv".into(),
            ],
            &shim_cfg,
            stdin_fd.as_raw_fd(),
            &mut stdout,
            &mut stderr,
        )
        .await;
        assert_eq!(decision, ShimDecision::RemoteExited(0));
        assert_eq!(stdout, payload);
        let stderr_str = String::from_utf8_lossy(&stderr);
        assert!(
            stderr_str.contains("-protocol_whitelist file,pipe,fd,crypto,data,subfile")
                && stderr_str
                    .contains("-i pipe:0 -c:v libx264 /var/cache/jellyfin/transcodes/out.mkv"),
            "unexpected stderr: {stderr_str}"
        );
    }

    // Non-zero exit code propagation
    clock.advance(1);
    {
        let stdin_fd = make_stdin_pipe(b"");
        let mut stdout = Vec::new();
        let mut stderr = Vec::new();
        let decision = run_shim_protocol(
            &[
                "-i".into(),
                "in.mkv".into(),
                "--exit-code=42".into(),
                "-c:v".into(),
                "libx264".into(),
                "/var/cache/jellyfin/transcodes/out.mkv".into(),
            ],
            &shim_cfg,
            stdin_fd.as_raw_fd(),
            &mut stdout,
            &mut stderr,
        )
        .await;
        assert_eq!(decision, ShimDecision::RemoteExited(42));
    }

    // Verify transcode_jobs recorded both runs cleanly and worker audited both sessions
    let jobs = wait_for_job_count(&db_a, 2).await;
    assert_eq!(jobs.len(), 2);
    assert_eq!(jobs[0].exit_code, Some(42));
    assert!(!jobs[0].ran_locally);
    assert_eq!(jobs[0].link_id.as_deref(), Some(a_link_id.as_str()));
    assert_eq!(jobs[1].exit_code, Some(0));
    assert!(!jobs[1].ran_locally);
    assert_eq!(rt_a.transcode_state.active_jobs_for(&a_link_id), 0);

    let worker_audits = audit_actions_list(&db_b);
    assert!(worker_audits.contains(&"peer_transcode_job_started".to_string()));
    assert!(worker_audits.contains(&"peer_transcode_job_finished".to_string()));

    stop_dispatcher(&rt_a).await;
    let _ = w_stop.send(true);
    let _ = w_task.await;
    rt_a.shutdown_all().await;
    rt_b.shutdown_all().await;
}

// ─────────────────────────────────────────────────────────────────────────────
// 4. Hard-Kill Disconnect Cleanup (Shim Drops Without Frame::Exit -> Worker Kills Process Group)
// ─────────────────────────────────────────────────────────────────────────────

// ─────────────────────────────────────────────────────────────────────────────
// 5. Mid-Job Revocation (LinkRevoked & GrantRevoked Kill Remote Worker Immediately)
// ─────────────────────────────────────────────────────────────────────────────

#[tokio::test]
async fn mid_job_link_and_grant_revocation_kills_remote_ffmpeg_and_releases_permits() {
    for revoke_kind in ["link", "grant"] {
        let ips = next_transcode_loopback_ips(2);
        let (ip_a, ip_b) = (ips[0], ips[1]);
        let clock = TestClock::new(1_800_930_000);
        let tmp = ShortTempDir::new("rev");
        let fake_ffmpeg =
            write_fake_ffmpeg_script(&tmp.path, "ffmpeg", standard_fake_ffmpeg_body());
        let pid_file = tmp.path.join("rev.pid");

        let runner_a = FakePeerRunner::new(fixture_wg_pubkey(231), ip_a, 51821);
        let runner_b = FakePeerRunner::new(fixture_wg_pubkey(232), ip_b, 51821);
        let (rt_b, db_b) = build_transcode_runtime(
            "gpu-worker",
            Arc::clone(&runner_b) as Arc<dyn PeerRunner>,
            FakePeerTranscodeRunner::new_arc(),
            Arc::new(UnreachablePublicTransport),
            &clock,
        );
        let (rt_a, db_a) = build_transcode_runtime(
            "seedbox-1",
            Arc::clone(&runner_a) as Arc<dyn PeerRunner>,
            FakePeerTranscodeRunner::new_arc_jellyfin_enabled_for_current_uid(),
            Arc::new(RouterPublicTransport {
                target_runtime: Arc::clone(&rt_b),
                client_ip: SocketAddr::from(([198, 51, 100, 13], 45013)),
            }),
            &clock,
        );

        let (a_link_id, b_link_id, _) =
            pair_two_test_runtimes(&rt_a, &rt_b, ip_a, ip_b, "gpu-worker").await;
        let mut write_access = AccessMap::none();
        write_access.transcoding = af_db::peers::AccessLevel::Write;
        let (grant_id, _, run_as_uid) = install_transcode_grant_pair(
            &db_a,
            &runner_a,
            &a_link_id,
            &db_b,
            &b_link_id,
            "seedbox-1",
            write_access,
            &clock.now().to_rfc3339(),
        );

        let worker_sock = tmp.path.join("w.sock");
        let (w_stop, w_task) = spawn_real_worker(worker_sock.clone(), fake_ffmpeg, 4);
        rt_b.transcode_state.set_worker_socket_override(worker_sock);

        let caps = sample_caps(
            Some("8.1.3-2-trixie"),
            Some("8.1.3-Jellyfin"),
            &["libx264"],
            &[],
        );
        rt_a.transcode_state
            .set_local_capabilities_override(Some(caps.clone()));
        rt_a.transcode_state
            .record_remote_capabilities(&a_link_id, caps);
        db_peers::upsert_transcode_worker(
            &db_a.lock().unwrap(),
            &af_db::peers::TranscodeWorker {
                link_id: a_link_id.clone(),
                enabled: true,
                weight: 1,
                max_jobs: 2,
                ffmpeg_version: Some("8.1.3-Jellyfin".to_string()),
                encoders: Some(r#"["libx264"]"#.to_string()),
                render_node: None,
                parity_ok: true,
                parity_error: None,
            },
        )
        .unwrap();

        let disp_sock = tmp.path.join("d.sock");
        rt_a.transcode_state
            .set_dispatcher_socket_override(disp_sock.clone());
        ensure_dispatcher_started(&rt_a).await.unwrap();

        let mut stream = UnixStream::connect(&disp_sock).await.unwrap();
        write_frame(
            &mut stream,
            &Frame::Start(StartRequest {
                args: vec![
                    "-i".into(),
                    "movie.mkv".into(),
                    format!("--sleep-pid-file={}", pid_file.display()),
                    "-c:v".into(),
                    "libx264".into(),
                    "/var/cache/jellyfin/transcodes/out.mkv".into(),
                ],
                cwd: tmp.path.to_string_lossy().into_owned(),
                env_subset: Vec::new(),
            }),
        )
        .await
        .unwrap();
        assert_eq!(read_frame(&mut stream).await.unwrap(), Some(Frame::Started));

        let mut child_pid = None;
        for _ in 0..50 {
            if let Ok(raw) = fs::read_to_string(&pid_file) {
                if let Ok(pid) = raw.trim().parse::<i32>() {
                    child_pid = Some(pid);
                    break;
                }
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let child_pid = child_pid.expect("fake ffmpeg PID recorded");
        assert!(pid_is_alive(child_pid));

        // Broadcast revocation on worker side (simulating operator revoking link/grant on worker)
        if revoke_kind == "link" {
            let _ = rt_b.revocation_tx.send(RevocationEvent::LinkRevoked {
                link_id: b_link_id.clone(),
                peer_name: "seedbox-1".to_string(),
            });
        } else {
            db_b.lock()
                .unwrap()
                .execute(
                    "UPDATE peer_grants SET revoked_at = ?1 WHERE id = ?2",
                    rusqlite::params![clock.now().to_rfc3339(), grant_id],
                )
                .unwrap();
            let _ = rt_b.revocation_tx.send(RevocationEvent::GrantRevoked {
                link_id: b_link_id.clone(),
                grant_id: grant_id.clone(),
                run_as_user_id: run_as_uid,
            });
        }

        // Shim socket should observe termination promptly AND remote ffmpeg PID must die.
        let read_res = tokio::time::timeout(Duration::from_secs(3), read_frame(&mut stream)).await;
        assert!(
            read_res.is_ok(),
            "shim must observe stream close promptly on {revoke_kind} revocation"
        );

        let mut cleaned = false;
        for _ in 0..80 {
            if !pid_is_alive(child_pid) && rt_a.transcode_state.active_jobs_for(&a_link_id) == 0 {
                cleaned = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        assert!(
            cleaned,
            "remote ffmpeg PID {child_pid} must be terminated on {revoke_kind} revocation"
        );

        let worker_audits = audit_actions_list(&db_b);
        assert!(
            worker_audits.contains(&"peer_transcode_job_revoked".to_string()),
            "worker must audit peer_transcode_job_revoked for {revoke_kind}: {worker_audits:?}"
        );

        stop_dispatcher(&rt_a).await;
        let _ = w_stop.send(true);
        let _ = w_task.await;
        rt_a.shutdown_all().await;
        rt_b.shutdown_all().await;
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// 6. Ambiguous Post-Start Drop/Timeout NEVER Emits Frame::RunLocal (No Duplicate Exec)
// ─────────────────────────────────────────────────────────────────────────────

// ─────────────────────────────────────────────────────────────────────────────
// 7. Pre-Start Unreachable Worker: Clean RunLocal Fallback & Multi-Worker Failover
// ─────────────────────────────────────────────────────────────────────────────

#[tokio::test]
async fn pre_start_unreachable_worker_falls_back_locally_or_fails_over() {
    let ips = next_transcode_loopback_ips(3);
    let (ip_a, ip_dead, ip_live) = (ips[0], ips[1], ips[2]);
    let clock = TestClock::new(1_800_950_000);
    let tmp = ShortTempDir::new("failover");
    let _shim_env = ScopedShimProcessEnv::enter(&tmp.path).await;
    let fake_ffmpeg = write_fake_ffmpeg_script(&tmp.path, "ffmpeg", standard_fake_ffmpeg_body());

    // Allocate an immediately-closed port on ip_dead so connect() returns ECONNREFUSED instantly.
    let closed_port = {
        let l = TcpListener::bind(SocketAddr::new(ip_dead, 0))
            .await
            .unwrap();
        l.local_addr().unwrap().port()
    };

    let runner_a = FakePeerRunner::new(fixture_wg_pubkey(251), ip_a, 51821);
    let runner_live = FakePeerRunner::new(fixture_wg_pubkey(253), ip_live, 51821);

    let (rt_live, db_live) = build_transcode_runtime(
        "worker-live",
        Arc::clone(&runner_live) as Arc<dyn PeerRunner>,
        FakePeerTranscodeRunner::new_arc(),
        Arc::new(UnreachablePublicTransport),
        &clock,
    );
    let (rt_a, db_a) = build_transcode_runtime(
        "seedbox-1",
        Arc::clone(&runner_a) as Arc<dyn PeerRunner>,
        FakePeerTranscodeRunner::new_arc_jellyfin_enabled_for_current_uid(),
        Arc::new(RouterPublicTransport {
            target_runtime: Arc::clone(&rt_live),
            client_ip: SocketAddr::from(([198, 51, 100, 15], 45015)),
        }),
        &clock,
    );

    let (live_link_id, live_back_id, _) =
        pair_two_test_runtimes(&rt_a, &rt_live, ip_a, ip_live, "worker-live").await;
    let now_str = clock.now().to_rfc3339();
    let mut write_access = AccessMap::none();
    write_access.transcoding = af_db::peers::AccessLevel::Write;
    install_transcode_grant_pair(
        &db_a,
        &runner_a,
        &live_link_id,
        &db_live,
        &live_back_id,
        "seedbox-1",
        write_access.clone(),
        &now_str,
    );

    // Insert dead worker on rt_a
    let dead_link_id = format!("link-{}", Uuid::new_v4().simple());
    {
        let conn = db_a.lock().unwrap();
        db_peers::insert_peer_link(
            &conn,
            &af_db::peers::PeerLink {
                id: dead_link_id.clone(),
                name: "worker-dead".to_string(),
                wg_pubkey: fixture_wg_pubkey(252),
                tunnel_ip: ip_dead.to_string(),
                endpoint: "10.90.0.2".to_string(),
                wg_port: 51821,
                state: "active".to_string(),
                peer_version: Some("4.0.0-p9-test".to_string()),
                peer_protocol: Some(1),
                capabilities: Some(r#"["links","grants","storage","transcode"]"#.to_string()),
                rtt_ms: Some(1.0),
                last_ok_at: Some(now_str.clone()),
                last_error: None,
                consecutive_failures: 0,
                inbound_token_hash: None,
                pending_attempt_id: None,
                pending_expires_at: None,
                created_at: now_str.clone(),
                updated_at: now_str.clone(),
            },
        )
        .unwrap();
        db_peers::upsert_peer_received_grant(
            &conn,
            &PeerReceivedGrant {
                link_id: dead_link_id.clone(),
                grant_id: "g-dead".to_string(),
                run_as_user_id: 2,
                access: write_access,
                created_by: "alice".to_string(),
                created_at: now_str.clone(),
                generation: 1,
                revoked_at: None,
                credential_id: None,
                updated_at: now_str,
            },
        )
        .unwrap();
        db_peers::upsert_transcode_worker(
            &conn,
            &af_db::peers::TranscodeWorker {
                link_id: dead_link_id.clone(),
                enabled: true,
                weight: 100,
                max_jobs: 2,
                ffmpeg_version: Some("8.1.3-Jellyfin".to_string()),
                encoders: Some(r#"["libx264"]"#.to_string()),
                render_node: None,
                parity_ok: true,
                parity_error: None,
            },
        )
        .unwrap();
        // Start with live worker disabled so only dead worker is tried first.
        db_peers::upsert_transcode_worker(
            &conn,
            &af_db::peers::TranscodeWorker {
                link_id: live_link_id.clone(),
                enabled: false,
                weight: 1,
                max_jobs: 2,
                ffmpeg_version: Some("8.1.3-Jellyfin".to_string()),
                encoders: Some(r#"["libx264"]"#.to_string()),
                render_node: None,
                parity_ok: true,
                parity_error: None,
            },
        )
        .unwrap();
    }
    {
        let mut st = runner_a.state.lock().unwrap();
        st.credentials.insert(
            (PeerCredentialSlot::LinkToken, dead_link_id.clone()),
            "ltok-dead".to_string(),
        );
        st.credentials.insert(
            (PeerCredentialSlot::GrantToken, dead_link_id.clone()),
            "gtok-dead".to_string(),
        );
    }
    rt_a.tunnel_port_overrides
        .write()
        .unwrap()
        .insert(ip_dead, closed_port);

    let caps = sample_caps(
        Some("8.1.3-2-trixie"),
        Some("8.1.3-Jellyfin"),
        &["libx264"],
        &[],
    );
    rt_a.transcode_state
        .set_local_capabilities_override(Some(caps.clone()));
    rt_a.transcode_state
        .record_remote_capabilities(&dead_link_id, caps.clone());
    rt_a.transcode_state
        .record_remote_capabilities(&live_link_id, caps);

    let worker_sock = tmp.path.join("w.sock");
    let (w_stop, w_task) = spawn_real_worker(worker_sock.clone(), fake_ffmpeg.clone(), 4);
    rt_live
        .transcode_state
        .set_worker_socket_override(worker_sock);

    let disp_sock = tmp.path.join("d.sock");
    rt_a.transcode_state
        .set_dispatcher_socket_override(disp_sock.clone());
    ensure_dispatcher_started(&rt_a).await.unwrap();

    let shim_cfg = ShimConfig {
        real_ffmpeg: fake_ffmpeg,
        dispatcher_socket: disp_sock,
        handshake_timeout: Duration::from_secs(2),
        frame_write_timeout: Duration::from_secs(5),
    };

    // Part 1: Only dead worker enabled -> pre-start unreachable -> safe RunLocal + 60s unhealthy
    {
        let stdin_fd = make_stdin_pipe(b"");
        let mut out = Vec::new();
        let mut err = Vec::new();
        let dec = run_shim_protocol(
            &[
                "-i".into(),
                "in.mkv".into(),
                "-c:v".into(),
                "libx264".into(),
                "/var/cache/jellyfin/transcodes/out.mkv".into(),
            ],
            &shim_cfg,
            stdin_fd.as_raw_fd(),
            &mut out,
            &mut err,
        )
        .await;
        assert_eq!(
            dec,
            ShimDecision::ExecLocal {
                reason: LocalFallbackReason::DispatcherRunLocal
            }
        );
        assert!(rt_a
            .transcode_state
            .active_unhealthy_until(&dead_link_id, clock.now())
            .is_some());
        let jobs = wait_for_job_count(&db_a, 1).await;
        assert_eq!(jobs.len(), 1);
        assert!(jobs[0].ran_locally);
    }

    // Part 2: Clear unhealthy on dead worker AND enable live worker -> dispatcher fails over
    // cleanly from unreachable dead worker to live worker without running locally!
    clock.advance(1);
    rt_a.transcode_state.clear_worker_unhealthy(&dead_link_id);
    db_a.lock()
        .unwrap()
        .execute(
            "UPDATE transcode_workers SET enabled = 1 WHERE link_id = ?1",
            rusqlite::params![live_link_id],
        )
        .unwrap();
    {
        let stdin_fd = make_stdin_pipe(b"failover-ok");
        let mut out = Vec::new();
        let mut err = Vec::new();
        let dec = run_shim_protocol(
            &[
                "-i".into(),
                "pipe:0".into(),
                "-c:v".into(),
                "libx264".into(),
                "/var/cache/jellyfin/transcodes/out.mkv".into(),
            ],
            &shim_cfg,
            stdin_fd.as_raw_fd(),
            &mut out,
            &mut err,
        )
        .await;
        assert_eq!(dec, ShimDecision::RemoteExited(0));
        assert_eq!(out, b"failover-ok");
        let jobs = wait_for_job_count(&db_a, 2).await;
        assert_eq!(jobs[0].link_id.as_deref(), Some(live_link_id.as_str()));
        assert!(!jobs[0].ran_locally);
    }

    stop_dispatcher(&rt_a).await;
    let _ = w_stop.send(true);
    let _ = w_task.await;
    rt_a.shutdown_all().await;
    rt_live.shutdown_all().await;
}

// ─────────────────────────────────────────────────────────────────────────────
// 8. Worker Endpoint GET /peer/v1/transcode/jobs Authz Matrix & Audit Logging
// ─────────────────────────────────────────────────────────────────────────────

#[tokio::test]
async fn worker_tunnel_transcode_jobs_authz_matrix() {
    let ips = next_transcode_loopback_ips(2);
    let (ip_a, ip_b) = (ips[0], ips[1]);
    let clock = TestClock::new(1_800_960_000);

    let runner_a = FakePeerRunner::new(fixture_wg_pubkey(161), ip_a, 51821);
    let runner_b = FakePeerRunner::new(fixture_wg_pubkey(162), ip_b, 51821);
    let (rt_b, db_b) = build_transcode_runtime(
        "gpu-worker",
        Arc::clone(&runner_b) as Arc<dyn PeerRunner>,
        FakePeerTranscodeRunner::new_arc(),
        Arc::new(UnreachablePublicTransport),
        &clock,
    );
    let (rt_a, db_a) = build_transcode_runtime(
        "seedbox-1",
        Arc::clone(&runner_a) as Arc<dyn PeerRunner>,
        FakePeerTranscodeRunner::new_arc(),
        Arc::new(RouterPublicTransport {
            target_runtime: Arc::clone(&rt_b),
            client_ip: SocketAddr::from(([198, 51, 100, 16], 45016)),
        }),
        &clock,
    );

    let (a_link_id, b_link_id, _) =
        pair_two_test_runtimes(&rt_a, &rt_b, ip_a, ip_b, "gpu-worker").await;
    let link_token = runner_a
        .state
        .lock()
        .unwrap()
        .credentials
        .get(&(PeerCredentialSlot::LinkToken, a_link_id.clone()))
        .cloned()
        .expect("held link token");

    async fn send_req(
        rt: Arc<PeerRuntime>,
        src_ip: IpAddr,
        ltok: Option<&str>,
        gtok: Option<&str>,
    ) -> StatusCode {
        let app = build_listener_router(rt);
        let mut builder = Request::builder()
            .method(Method::GET)
            .uri("/peer/v1/transcode/jobs");
        if let Some(t) = ltok {
            builder = builder.header(HEADER_LINK_TOKEN, t);
        }
        if let Some(t) = gtok {
            builder = builder.header(HEADER_GRANT_TOKEN, t);
        }
        let mut req = builder.body(Body::empty()).unwrap();
        req.extensions_mut()
            .insert(ConnectInfo(SocketAddr::new(src_ip, 50000)));
        app.oneshot(req).await.unwrap().status()
    }

    // 1. Missing link token -> 401
    assert_eq!(
        send_req(Arc::clone(&rt_b), ip_a, None, None).await,
        StatusCode::UNAUTHORIZED
    );
    // 2. Wrong link token -> 401
    assert_eq!(
        send_req(Arc::clone(&rt_b), ip_a, Some("wrong-link-token"), None).await,
        StatusCode::UNAUTHORIZED
    );
    // 3. Wrong source tunnel IP -> 401
    assert_eq!(
        send_req(
            Arc::clone(&rt_b),
            IpAddr::V4(Ipv4Addr::new(127, 3, 250, 250)),
            Some(&link_token),
            None,
        )
        .await,
        StatusCode::UNAUTHORIZED
    );
    // 4. Valid link token, NO active grant -> 403
    assert_eq!(
        send_req(Arc::clone(&rt_b), ip_a, Some(&link_token), Some("any")).await,
        StatusCode::FORBIDDEN
    );

    // 5. Grant with `transcoding: read` -> rejected (403)
    let mut read_access = AccessMap::none();
    read_access.transcoding = af_db::peers::AccessLevel::Read;
    let (read_gid, read_gtok, _) = install_transcode_grant_pair(
        &db_a,
        &runner_a,
        &a_link_id,
        &db_b,
        &b_link_id,
        "seedbox-1",
        read_access,
        &clock.now().to_rfc3339(),
    );
    assert_eq!(
        send_req(Arc::clone(&rt_b), ip_a, Some(&link_token), Some(&read_gtok)).await,
        StatusCode::FORBIDDEN
    );

    // Revoke read grant and install `transcoding: write` grant
    db_b.lock()
        .unwrap()
        .execute(
            "UPDATE peer_grants SET revoked_at = ?1 WHERE id = ?2",
            rusqlite::params![clock.now().to_rfc3339(), read_gid],
        )
        .unwrap();
    let mut write_access = AccessMap::none();
    write_access.transcoding = af_db::peers::AccessLevel::Write;
    let (_write_gid, write_gtok, _) = install_transcode_grant_pair(
        &db_a,
        &runner_a,
        &a_link_id,
        &db_b,
        &b_link_id,
        "seedbox-1",
        write_access,
        &clock.now().to_rfc3339(),
    );

    // 6. Missing grant token -> 403
    assert_eq!(
        send_req(Arc::clone(&rt_b), ip_a, Some(&link_token), None).await,
        StatusCode::FORBIDDEN
    );
    // 7. Wrong grant token -> 401
    assert_eq!(
        send_req(
            Arc::clone(&rt_b),
            ip_a,
            Some(&link_token),
            Some("bad-grant-secret"),
        )
        .await,
        StatusCode::UNAUTHORIZED
    );
    // 8. Valid link + valid `transcoding: write` grant, non-WS HTTP GET -> passes authz and
    //    reaches WS upgrade check (400 Bad Request, NOT 401/403).
    assert_eq!(
        send_req(
            Arc::clone(&rt_b),
            ip_a,
            Some(&link_token),
            Some(&write_gtok),
        )
        .await,
        StatusCode::BAD_REQUEST
    );

    // 9. Inactive run-as user (`sessions_revoked_after` / non-peer account_type) -> 403
    db_b.lock()
        .unwrap()
        .execute(
            "UPDATE users SET account_type = 'human' WHERE username = 'peer-seedbox-1'",
            [],
        )
        .unwrap();
    assert_eq!(
        send_req(
            Arc::clone(&rt_b),
            ip_a,
            Some(&link_token),
            Some(&write_gtok),
        )
        .await,
        StatusCode::FORBIDDEN
    );

    let actions = audit_actions_list(&db_b);
    assert!(
        actions
            .iter()
            .filter(|a| a.as_str() == "peer_transcode_denied")
            .count()
            >= 4,
        "expected audited peer_transcode_denied events, got {actions:?}"
    );

    rt_a.shutdown_all().await;
    rt_b.shutdown_all().await;
}

// ─────────────────────────────────────────────────────────────────────────────
// 9. Admin Settings GET/PUT, Rollback, Parity Test, Health Mismatch Dedup, Pruning & Revocation
// ─────────────────────────────────────────────────────────────────────────────

#[tokio::test]
async fn admin_transcode_settings_enable_rollback_parity_mismatch_dedup_pruning_and_cleanup() {
    let ips = next_transcode_loopback_ips(2);
    let (ip_a, ip_b) = (ips[0], ips[1]);
    let clock = TestClock::new(1_800_970_000);
    let tmp = ShortTempDir::new("cfg");
    let parity_dir = tmp.path.join("transcodes");
    fs::create_dir_all(&parity_dir).unwrap();
    let fake_ffmpeg = write_fake_ffmpeg_script(&tmp.path, "ffmpeg", standard_fake_ffmpeg_body());

    let runner_a = FakePeerRunner::new(fixture_wg_pubkey(171), ip_a, 51821);
    let runner_b = FakePeerRunner::new(fixture_wg_pubkey(172), ip_b, 51821);
    let tc_runner_a = FakePeerTranscodeRunner::new_arc();
    tc_runner_a.state.lock().unwrap().transcoding_temp_path =
        parity_dir.to_string_lossy().into_owned();
    let tc_runner_b = FakePeerTranscodeRunner::new_arc();
    tc_runner_b.state.lock().unwrap().transcoding_temp_path =
        parity_dir.to_string_lossy().into_owned();

    let (rt_b, db_b) = build_transcode_runtime(
        "gpu-worker",
        Arc::clone(&runner_b) as Arc<dyn PeerRunner>,
        Arc::clone(&tc_runner_b),
        Arc::new(UnreachablePublicTransport),
        &clock,
    );
    let (rt_a, db_a) = build_transcode_runtime(
        "seedbox-1",
        Arc::clone(&runner_a) as Arc<dyn PeerRunner>,
        Arc::clone(&tc_runner_a),
        Arc::new(RouterPublicTransport {
            target_runtime: Arc::clone(&rt_b),
            client_ip: SocketAddr::from(([198, 51, 100, 17], 45017)),
        }),
        &clock,
    );

    // 1. Dormant standalone startup: zero identity -> zero transcode runner calls, no dispatcher.
    start_with_runtime(Arc::clone(&rt_a)).await;
    assert_eq!(tc_runner_a.call_count(), 0);
    assert!(!rt_a.transcode_state.is_dispatcher_active().await);

    // Pair nodes & grant transcoding:write + updates:write
    let (a_link_id, b_link_id, _) =
        pair_two_test_runtimes(&rt_a, &rt_b, ip_a, ip_b, "gpu-worker").await;
    let mut access = AccessMap::none();
    access.transcoding = af_db::peers::AccessLevel::Write;
    access.updates = af_db::peers::AccessLevel::Write;
    install_transcode_grant_pair(
        &db_a,
        &runner_a,
        &a_link_id,
        &db_b,
        &b_link_id,
        "seedbox-1",
        access,
        &clock.now().to_rfc3339(),
    );

    // Configure local/remote capabilities + isolated socket paths + injectable Jellyfin probe
    let disp_sock = tmp.path.join("d.sock");
    let worker_sock = tmp.path.join("w.sock");
    rt_a.transcode_state
        .set_dispatcher_socket_override(disp_sock.clone());
    rt_a.transcode_state
        .set_parity_dir_override(parity_dir.clone());
    rt_b.transcode_state
        .set_worker_socket_override(worker_sock.clone());
    let (w_stop, w_task) = spawn_real_worker(worker_sock, fake_ffmpeg, 4);

    let local_caps = sample_caps(
        Some("8.1.3-2-trixie"),
        Some("8.1.3-Jellyfin"),
        &["libx264", "h264_vaapi"],
        &[("/dev/dri/renderD128", "0x8086", "intel")],
    );
    let remote_caps_older = sample_caps(
        Some("8.1.3-1-trixie"),
        Some("8.1.3-Jellyfin"),
        &["libx264", "h264_vaapi"],
        &[("/dev/dri/renderD128", "0x8086", "intel")],
    );
    rt_a.transcode_state
        .set_local_capabilities_override(Some(local_caps.clone()));
    rt_b.transcode_state
        .set_local_capabilities_override(Some(remote_caps_older.clone()));

    let jf_probe = FakeJellyfinProbe::new(JellyfinFfmpegProbeOutcome::Reported(
        "/usr/lib/jellyfin-ffmpeg/ffmpeg".to_string(),
    ));
    rt_a.transcode_state
        .set_jellyfin_probe(Arc::clone(&jf_probe) as Arc<dyn JellyfinFfmpegProbe>);

    // 2. Enabling when Jellyfin reports the wrong ffmpeg path MUST roll back via DisableJellyfin!
    let (st, body) = call_admin(
        &rt_a,
        Method::PUT,
        "/transcode",
        Some(json!({ "enabled": true })),
    )
    .await;
    assert_eq!(
        st,
        StatusCode::CONFLICT,
        "expected rollback conflict: {body}"
    );
    assert_eq!(tc_runner_a.count_action("enable_app"), 1);
    assert_eq!(tc_runner_a.count_action("disable_app"), 1);
    assert!(!rt_a.transcode_state.is_dispatcher_active().await);

    // 3. Once Jellyfin reports expected shim path, enable succeeds and starts dispatcher socket!
    jf_probe.set(JellyfinFfmpegProbeOutcome::Reported(
        DEFAULT_TRANSCODE_SHIM_PATH.to_string(),
    ));
    let (st, body) = call_admin(
        &rt_a,
        Method::PUT,
        "/transcode",
        Some(json!({ "enabled": true, "worker_service_enabled": true })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "enable transcode failed: {body}");
    assert_eq!(body["enabled"], true);
    assert_eq!(body["dispatcher_active"], true);
    assert_eq!(body["shim_installed"], true);
    assert_eq!(body["jellyfin_dropin_enabled"], true);
    assert_eq!(body["worker_service_enabled"], true);
    assert_eq!(body["worker_service_active"], true);
    assert_eq!(
        body["jellyfin_reported_ffmpeg"],
        DEFAULT_TRANSCODE_SHIM_PATH
    );
    assert_eq!(body["local"]["server_name"], "seedbox-1");
    assert_eq!(body["local"]["package_version"], "8.1.3-2-trixie");

    // 4. Input validation rejections for invalid weights, max_jobs, and duplicate link_ids
    for bad in [
        json!({ "workers": [{ "link_id": a_link_id, "enabled": true, "weight": 0, "max_jobs": 2 }] }),
        json!({ "workers": [{ "link_id": a_link_id, "enabled": true, "weight": 101, "max_jobs": 2 }] }),
        json!({ "workers": [{ "link_id": a_link_id, "enabled": true, "weight": 2, "max_jobs": 0 }] }),
        json!({ "workers": [{ "link_id": a_link_id, "enabled": true, "weight": 2, "max_jobs": 65 }] }),
        json!({ "workers": [
            { "link_id": a_link_id, "enabled": true, "weight": 2, "max_jobs": 2 },
            { "link_id": a_link_id, "enabled": true, "weight": 3, "max_jobs": 2 }
        ] }),
    ] {
        let (bad_st, _) = call_admin(&rt_a, Method::PUT, "/transcode", Some(bad)).await;
        assert_eq!(bad_st, StatusCode::BAD_REQUEST);
    }

    // 5. Enable worker & run real 1-second clip / 5-second timeout parity test -> succeeds & cleans up temp file!
    let (st, body) = call_admin(
        &rt_a,
        Method::PUT,
        "/transcode",
        Some(json!({
            "workers": [{ "link_id": a_link_id, "enabled": true, "weight": 3, "max_jobs": 4 }],
            "run_parity_test_link_id": a_link_id
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "parity PUT failed: {body}");
    assert_eq!(
        body["parity_result"]["ok"], true,
        "parity result failed: {body}"
    );
    assert_eq!(body["parity_result"]["link_id"], a_link_id);
    assert_eq!(tc_runner_a.count_action("export_app_transcode_dirs"), 1);

    // Temp .af-parity-*.ts file MUST have been cleaned up automatically.
    let leftover: Vec<_> = fs::read_dir(&parity_dir).unwrap().flatten().collect();
    assert!(leftover.is_empty(), "parity temp file leaked: {leftover:?}");

    // 6. Health loop tick fetches remote `transcode` caps from worker's tunnel /health, persists
    //    them, detects version mismatch, and emits DEDUPLICATED notification!
    run_health_tick(&rt_a).await;
    run_health_tick(&rt_a).await;
    let notifs_after_two = notification_rows(&db_a);
    let mismatch_notifs: Vec<_> = notifs_after_two
        .iter()
        .filter(|(title, _)| title.contains("jellyfin-ffmpeg mismatch"))
        .collect();
    assert_eq!(
        mismatch_notifs.len(),
        1,
        "mismatch notification must deduplicate across consecutive ticks: {notifs_after_two:?}"
    );
    assert!(mismatch_notifs[0].1.contains(
        "jellyfin-ffmpeg differs: seedbox-1 8.1.3-2-trixie vs gpu-worker 8.1.3-1-trixie"
    ));

    // Verify GET /api/v1/admin/peers/transcode surfaces mismatch, align_target="peer", and updates grant
    let (st, get_body) = call_admin(&rt_a, Method::GET, "/transcode", None).await;
    assert_eq!(st, StatusCode::OK);
    let w_view = &get_body["workers"][0];
    assert_eq!(w_view["link_id"], a_link_id);
    assert_eq!(w_view["parity_ok"], true);
    assert_eq!(w_view["weight"], 3);
    assert_eq!(w_view["max_jobs"], 4);
    assert_eq!(w_view["has_transcode_write_grant"], true);
    assert_eq!(w_view["has_updates_write_grant"], true);
    assert_eq!(w_view["ffmpeg_mismatch"], true);
    assert_eq!(w_view["align_target"], "peer");
    assert_eq!(w_view["eligible"], false);

    // Align remote worker version to match local -> next health tick clears mismatch!
    rt_b.transcode_state
        .set_local_capabilities_override(Some(local_caps));
    run_health_tick(&rt_a).await;
    let (st, aligned_body) = call_admin(&rt_a, Method::GET, "/transcode", None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(aligned_body["workers"][0]["ffmpeg_mismatch"], false);
    assert_eq!(
        aligned_body["workers"][0]["align_target"],
        serde_json::Value::Null
    );
    assert_eq!(aligned_body["workers"][0]["eligible"], true);

    // 7. Failing parity test (non-existent local parity dir) persists parity_ok=false + error
    rt_a.transcode_state
        .set_parity_dir_override(tmp.path.join("missing-dir"));
    let (st, fail_body) = call_admin(
        &rt_a,
        Method::PUT,
        "/transcode",
        Some(json!({ "run_parity_test_link_id": a_link_id })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(fail_body["parity_result"]["ok"], false);
    assert!(fail_body["parity_result"]["error"].as_str().is_some());
    assert_eq!(fail_body["workers"][0]["parity_ok"], false);
    assert_eq!(fail_body["workers"][0]["eligible"], false);

    // 8. 7-day transcode_jobs pruning
    {
        let conn = db_a.lock().unwrap();
        let old_ts = (clock.now() - ChronoDuration::days(8)).to_rfc3339();
        let fresh_ts = (clock.now() - ChronoDuration::days(2)).to_rfc3339();
        db_peers::insert_transcode_job(
            &conn,
            &TranscodeJob {
                id: "job-old".to_string(),
                link_id: Some(a_link_id.clone()),
                started_at: old_ts.clone(),
                ended_at: Some(old_ts),
                exit_code: Some(0),
                request_id: Some("req-old".to_string()),
                ran_locally: false,
                source_app: Some("jellyfin".to_string()),
            },
        )
        .unwrap();
        db_peers::insert_transcode_job(
            &conn,
            &TranscodeJob {
                id: "job-fresh".to_string(),
                link_id: Some(a_link_id.clone()),
                started_at: fresh_ts.clone(),
                ended_at: Some(fresh_ts),
                exit_code: Some(0),
                request_id: Some("req-fresh".to_string()),
                ran_locally: false,
                source_app: Some("silo".to_string()),
            },
        )
        .unwrap();
    }
    let pruned = prune_old_transcode_jobs(&rt_a).await;
    assert_eq!(pruned, 1);
    let remaining_jobs = db_peers::list_transcode_jobs(&db_a.lock().unwrap(), 10).unwrap();
    assert_eq!(remaining_jobs.len(), 1);
    assert_eq!(remaining_jobs[0].id, "job-fresh");

    // 9. Revocation cleanup calls RemoveTranscodeExports for configured worker link,
    //    and is completely dormant for an unrelated link with no worker/mounts.
    let exports_before = tc_runner_a.count_action("remove_transcode_exports");
    cleanup_revoked_link_transcode_best_effort(&rt_a, "nonexistent-link").await;
    assert_eq!(
        tc_runner_a.count_action("remove_transcode_exports"),
        exports_before
    );
    cleanup_revoked_link_transcode_best_effort(&rt_a, &a_link_id).await;
    assert_eq!(
        tc_runner_a.count_action("remove_transcode_exports"),
        exports_before + 1
    );

    // 10. Disabling dispatcher + worker service tears down socket and units cleanly
    let (st, off_body) = call_admin(
        &rt_a,
        Method::PUT,
        "/transcode",
        Some(json!({ "enabled": false, "worker_service_enabled": false })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(off_body["enabled"], false);
    assert_eq!(off_body["dispatcher_active"], false);
    assert_eq!(off_body["worker_service_enabled"], false);
    assert!(
        !disp_sock.exists(),
        "dispatcher socket must be unlinked on disable"
    );

    let _ = w_stop.send(true);
    let _ = w_task.await;
    rt_a.shutdown_all().await;
    rt_b.shutdown_all().await;
}

// ─────────────────────────────────────────────────────────────────────────────
// 10. Blocker 1: Dispatcher Socket Group Propagation (`aetherflow:af-transcode` 0660)
// ─────────────────────────────────────────────────────────────────────────────

// ─────────────────────────────────────────────────────────────────────────────
// 11. Blocker 4: RFC 6455 §5.4 Interleaved Ping Inside Fragmented Binary Message
// ─────────────────────────────────────────────────────────────────────────────

// ─────────────────────────────────────────────────────────────────────────────
// 12. Blocker 3: Cancel-Safe Concurrent Chunked Stdin/Stdout + Unrelated Revocations
// ─────────────────────────────────────────────────────────────────────────────

// ─────────────────────────────────────────────────────────────────────────────
// 13. Blocker 2 & Blocker 5: First-Enable API Restart, Runner Parity Cleanup,
//     Path Deduplication, Worker Mount/Bind Sync & Authz, Error Surfacing, Teardown
// ─────────────────────────────────────────────────────────────────────────────

// ─────────────────────────────────────────────────────────────────────────────
// 14. Bundle A (R4-ESC-01): Worker Mount Allowlist, Calling-Link Confinement,
//     Atomic Rollback on BindMedia / SQLite Failure, & Structured JSON Errors
// ─────────────────────────────────────────────────────────────────────────────

#[tokio::test]
async fn worker_mount_allowlist_calling_link_confinement_and_atomic_rollback() {
    use axum::body::to_bytes;

    let ips = next_transcode_loopback_ips(2);
    let (ip_a, ip_b) = (ips[0], ips[1]);
    let clock = TestClock::new(1_801_000_000);
    let now_str = clock.now().to_rfc3339();

    let runner_a = FakePeerRunner::new(fixture_wg_pubkey(201), ip_a, 51821);
    let runner_b = FakePeerRunner::new(fixture_wg_pubkey(202), ip_b, 51821);
    let tc_runner_a = FakePeerTranscodeRunner::new_arc();
    let tc_runner_b = FakePeerTranscodeRunner::new_arc();

    let (rt_b, db_b) = build_transcode_runtime(
        "gpu-worker",
        Arc::clone(&runner_b) as Arc<dyn PeerRunner>,
        Arc::clone(&tc_runner_b),
        Arc::new(UnreachablePublicTransport),
        &clock,
    );
    let (rt_a, db_a) = build_transcode_runtime(
        "seedbox-1",
        Arc::clone(&runner_a) as Arc<dyn PeerRunner>,
        Arc::clone(&tc_runner_a),
        Arc::new(RouterPublicTransport {
            target_runtime: Arc::clone(&rt_b),
            client_ip: SocketAddr::from(([198, 51, 100, 20], 45020)),
        }),
        &clock,
    );

    let (a_link_id, b_link_id, _) =
        pair_two_test_runtimes(&rt_a, &rt_b, ip_a, ip_b, "gpu-worker").await;
    let mut access = AccessMap::none();
    access.transcoding = af_db::peers::AccessLevel::Write;
    let (_, grant_token, _) = install_transcode_grant_pair(
        &db_a,
        &runner_a,
        &a_link_id,
        &db_b,
        &b_link_id,
        "seedbox-1",
        access,
        &now_str,
    );
    let link_token = runner_a
        .state
        .lock()
        .unwrap()
        .credentials
        .get(&(PeerCredentialSlot::LinkToken, a_link_id.clone()))
        .cloned()
        .unwrap();

    // Seed B with:
    // - Export `/srv/media/movies` and `/srv/media/shows` for calling link A ("seedbox-1")
    // - Media mount `/mnt/af-peers/seedbox-1/ctrl-movies` -> `/srv/media/ctrl-movies`
    // - Media mount for another link (`other-peer`) at `/mnt/af-peers/other-peer/secret`
    {
        let conn = db_b.lock().unwrap();
        for (id, path) in [
            ("exp-movies", "/srv/media/movies"),
            ("exp-shows", "/srv/media/shows"),
        ] {
            db_peers::insert_peer_export(
                &conn,
                &PeerExport {
                    id: id.to_string(),
                    link_id: b_link_id.clone(),
                    path: path.to_string(),
                    writable: false,
                    squash_uid: Some(1000),
                    squash_gid: Some(1000),
                    created_at: now_str.clone(),
                },
            )
            .unwrap();
        }
        db_peers::insert_peer_mount(
            &conn,
            &PeerMount {
                id: "mnt-ctrl-movies".to_string(),
                link_id: b_link_id.clone(),
                remote_path: "/srv/media/ctrl-movies".to_string(),
                mount_path: "/mnt/af-peers/seedbox-1/ctrl-movies".to_string(),
                unit_name: "mnt-af\\x2dpeers-seedbox\\x2d1-ctrl\\x2dmovies.mount".to_string(),
                writable: false,
                purpose: "media".to_string(),
                state: "mounted".to_string(),
                last_error: None,
            },
        )
        .unwrap();
        // Insert an out-of-root remote_path row to prove controller-holds-media allowlist rejects
        // it BEFORE calling af-runner even if requested explicitly!
        db_peers::insert_peer_mount(
            &conn,
            &PeerMount {
                id: "mnt-bad-ssh".to_string(),
                link_id: b_link_id.clone(),
                remote_path: "/home/admin/.ssh".to_string(),
                mount_path: "/mnt/af-peers/seedbox-1/ssh-leak".to_string(),
                unit_name: "mnt-af\\x2dpeers-seedbox\\x2d1-ssh\\x2dleak.mount".to_string(),
                writable: false,
                purpose: "media".to_string(),
                state: "mounted".to_string(),
                last_error: None,
            },
        )
        .unwrap();
        // Two OTHER peer links paired with B: `other-peer` owns its derived segment, and
        // `renamed-peer` still owns a legacy `/mnt/af-peers/legacy-name/...` mount row from
        // before it was renamed. Neither segment may be claimed by link A's media binds.
        for (id, name, key, tip) in [
            ("link-other-peer", "other-peer", 211u8, "10.91.0.11"),
            ("link-renamed-peer", "renamed-peer", 212u8, "10.91.0.12"),
        ] {
            db_peers::insert_peer_link(
                &conn,
                &af_db::peers::PeerLink {
                    id: id.to_string(),
                    name: name.to_string(),
                    wg_pubkey: fixture_wg_pubkey(key),
                    tunnel_ip: tip.to_string(),
                    endpoint: tip.to_string(),
                    wg_port: 51821,
                    state: "active".to_string(),
                    peer_version: Some("4.0.0-p9-test".to_string()),
                    peer_protocol: Some(1),
                    capabilities: Some(r#"["links","grants","storage"]"#.to_string()),
                    rtt_ms: None,
                    last_ok_at: None,
                    last_error: None,
                    consecutive_failures: 0,
                    inbound_token_hash: None,
                    pending_attempt_id: None,
                    pending_expires_at: None,
                    created_at: now_str.clone(),
                    updated_at: now_str.clone(),
                },
            )
            .unwrap();
        }
        db_peers::insert_peer_mount(
            &conn,
            &PeerMount {
                id: "mnt-legacy-renamed".to_string(),
                link_id: "link-renamed-peer".to_string(),
                remote_path: "/srv/legacy".to_string(),
                mount_path: "/mnt/af-peers/legacy-name/legacy".to_string(),
                unit_name: "mnt-af\\x2dpeers-legacy\\x2dname-legacy.mount".to_string(),
                writable: false,
                purpose: "media".to_string(),
                state: "mounted".to_string(),
                last_error: None,
            },
        )
        .unwrap();
    }

    async fn post_mounts(
        rt: &Arc<PeerRuntime>,
        src_ip: IpAddr,
        ltok: &str,
        gtok: &str,
        content_type: Option<&str>,
        raw_body: Vec<u8>,
    ) -> (StatusCode, serde_json::Value) {
        let app = build_listener_router(Arc::clone(rt));
        let mut builder = Request::builder()
            .method(Method::POST)
            .uri("/peer/v1/transcode/mounts")
            .header(HEADER_LINK_TOKEN, ltok)
            .header(HEADER_GRANT_TOKEN, gtok);
        if let Some(ct) = content_type {
            builder = builder.header("content-type", ct);
        }
        let mut req = builder.body(Body::from(raw_body)).unwrap();
        req.extensions_mut()
            .insert(ConnectInfo(SocketAddr::new(src_ip, 50020)));
        let resp = app.oneshot(req).await.unwrap();
        let st = resp.status();
        let bytes = to_bytes(resp.into_body(), 64 * 1024).await.unwrap();
        let val = serde_json::from_slice(&bytes).unwrap_or_else(|_| json!({}));
        (st, val)
    }

    // 1. Structured PeerError JSON on wrong content-type (415) & malformed JSON (400)
    let (st, body) = post_mounts(
        &rt_b,
        ip_a,
        &link_token,
        &grant_token,
        Some("text/plain"),
        br#"{"action":"teardown"}"#.to_vec(),
    )
    .await;
    assert_eq!(st, StatusCode::UNSUPPORTED_MEDIA_TYPE);
    assert_eq!(body["code"], "UNSUPPORTED_MEDIA_TYPE");

    let (st, body) = post_mounts(
        &rt_b,
        ip_a,
        &link_token,
        &grant_token,
        Some("application/json"),
        b"{not-valid-json".to_vec(),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert_eq!(body["code"], "INVALID_REQUEST");

    // 2. Worker allowlist rejects non-Jellyfin `transcode_paths` BEFORE calling af-runner!
    for bad_path in [
        "/tmp/evil",
        "/etc/jellyfin",
        "/home/admin/.ssh",
        "/var/spool/cron/crontabs",
        "/var/cache/jellyfin/nested/deep",
        "/var/cache/jellyfin-evil",
    ] {
        let payload = serde_json::to_vec(&json!({
            "action": "sync",
            "transcode_paths": [bad_path],
            "media_binds": []
        }))
        .unwrap();
        let (st, body) = post_mounts(
            &rt_b,
            ip_a,
            &link_token,
            &grant_token,
            Some("application/json"),
            payload,
        )
        .await;
        assert_eq!(
            st,
            StatusCode::BAD_REQUEST,
            "expected 400 for non-allowlisted transcode_path={bad_path}, got {body}"
        );
        assert_eq!(body["code"], "INVALID_REQUEST");
    }
    assert_eq!(
        tc_runner_b.count_action("mount_transcode_dirs"),
        0,
        "non-allowlisted transcode_paths must be rejected before calling af-runner"
    );

    // 3. Worker-holds-media binds may never claim a segment owned by ANOTHER peer link on the
    // worker (by derived link name or by an existing mount row), and every such bind in one sync
    // must share a single segment.
    for bad_binds in [
        json!([{ "from": "/srv/media/movies", "to": "/mnt/af-peers/other-peer/movies", "writable": false }]),
        json!([{ "from": "/srv/media/movies", "to": "/mnt/af-peers/legacy-name/movies", "writable": false }]),
        json!([
            { "from": "/srv/media/movies", "to": "/mnt/af-peers/gpu-worker/movies", "writable": false },
            { "from": "/srv/media/shows", "to": "/mnt/af-peers/gpu-worker2/shows", "writable": false }
        ]),
    ] {
        let bad_to = bad_binds.to_string();
        let payload = serde_json::to_vec(&json!({
            "action": "sync",
            "transcode_paths": ["/var/cache/jellyfin/transcodes"],
            "media_binds": bad_binds
        }))
        .unwrap();
        let (st, body) = post_mounts(
            &rt_b,
            ip_a,
            &link_token,
            &grant_token,
            Some("application/json"),
            payload,
        )
        .await;
        assert_eq!(
            st,
            StatusCode::BAD_REQUEST,
            "expected 400 for cross-link bind to={bad_to}, got {body}"
        );
        assert_eq!(body["code"], "INVALID_REQUEST");
    }
    assert_eq!(tc_runner_b.count_action("bind_media"), 0);

    // 4. Controller-holds-media rejects cross-link `from` AND out-of-root `to` targets
    for (bad_from, bad_to) in [
        ("/mnt/af-peers/other-peer/secret", "/srv/media/secret"),
        ("/mnt/af-peers/seedbox-10/movies", "/srv/media/movies"),
        ("/mnt/af-peers/seedbox-1/ssh-leak", "/home/admin/.ssh"),
        (
            "/mnt/af-peers/seedbox-1/ssh-leak",
            "/var/spool/cron/crontabs",
        ),
        ("/mnt/af-peers/seedbox-1/ssh-leak", "/etc/movies"),
        ("/mnt/af-peers/seedbox-1/ssh-leak", "/root/movies"),
    ] {
        let payload = serde_json::to_vec(&json!({
            "action": "sync",
            "transcode_paths": ["/var/cache/jellyfin/transcodes"],
            "media_binds": [{ "from": bad_from, "to": bad_to, "writable": false }]
        }))
        .unwrap();
        let (st, body) = post_mounts(
            &rt_b,
            ip_a,
            &link_token,
            &grant_token,
            Some("application/json"),
            payload,
        )
        .await;
        assert_eq!(
            st,
            StatusCode::BAD_REQUEST,
            "expected 400 for controller-holds-media bind {bad_from} -> {bad_to}, got {body}"
        );
        assert_eq!(body["code"], "INVALID_REQUEST");
    }
    assert_eq!(tc_runner_b.count_action("bind_media"), 0);

    // 5. Atomic rollback when `BindMedia` fails after `MountTranscodeDirs` succeeded!
    tc_runner_b.state.lock().unwrap().fail_next.insert(
        "bind_media",
        PeerTranscodeError::Runtime("bind mount unit failed".to_string()),
    );
    let sync_payload = serde_json::to_vec(&json!({
        "action": "sync",
        "transcode_paths": ["/var/cache/jellyfin/transcodes", "/var/cache/jellyfin/custom-sub"],
        "media_binds": [
            { "from": "/srv/media/movies", "to": "/mnt/af-peers/gpu-worker/movies", "writable": false },
            { "from": "/mnt/af-peers/seedbox-1/ctrl-movies", "to": "/srv/media/ctrl-movies", "writable": false }
        ]
    }))
    .unwrap();
    let (st, body) = post_mounts(
        &rt_b,
        ip_a,
        &link_token,
        &grant_token,
        Some("application/json"),
        sync_payload.clone(),
    )
    .await;
    assert_eq!(st, StatusCode::INTERNAL_SERVER_ERROR, "got {body}");
    assert_eq!(
        tc_runner_b.count_action("mount_transcode_dirs"),
        1,
        "MountTranscodeDirs ran before BindMedia failed"
    );
    assert_eq!(
        tc_runner_b.count_action("remove_transcode_mounts"),
        1,
        "MountTranscodeDirs MUST be rolled back via RemoveTranscodeMounts when BindMedia fails"
    );
    let tc_rows_after_rb: Vec<PeerMount> =
        db_peers::list_peer_mounts_for_link(&db_b.lock().unwrap(), &b_link_id)
            .unwrap()
            .into_iter()
            .filter(|m| m.purpose == "transcode" || m.purpose == "transcode_bind")
            .collect();
    assert!(
        tc_rows_after_rb.is_empty(),
        "no orphan transcode DB rows may exist after BindMedia rollback: {tc_rows_after_rb:?}"
    );

    // 6. Atomic rollback when SQLite IMMEDIATE transaction fails mid-replace!
    db_b.lock()
        .unwrap()
        .execute_batch(
            "CREATE TRIGGER fail_tb_insert BEFORE INSERT ON peer_mounts
             WHEN NEW.purpose = 'transcode_bind'
             BEGIN
                 SELECT RAISE(ABORT, 'injected sqlite tx failure');
             END;",
        )
        .unwrap();
    let (st, body) = post_mounts(
        &rt_b,
        ip_a,
        &link_token,
        &grant_token,
        Some("application/json"),
        sync_payload.clone(),
    )
    .await;
    assert_eq!(st, StatusCode::INTERNAL_SERVER_ERROR, "got {body}");
    // Rollback must undo BOTH applied BindMedia mounts AND newly mounted MountTranscodeDirs!
    assert_eq!(tc_runner_b.count_action("remove_bind_media"), 2);
    assert_eq!(tc_runner_b.count_action("remove_transcode_mounts"), 2);
    // And SQLite transaction must have rolled back the `transcode` inserts too (0 transcode rows)!
    let rows_after_db_fail: Vec<PeerMount> =
        db_peers::list_peer_mounts_for_link(&db_b.lock().unwrap(), &b_link_id)
            .unwrap()
            .into_iter()
            .filter(|m| m.purpose == "transcode" || m.purpose == "transcode_bind")
            .collect();
    assert!(
        rows_after_db_fail.is_empty(),
        "SQLite transaction must roll back cleanly on partial insert error: {rows_after_db_fail:?}"
    );

    // Drop the injected trigger and confirm valid sync succeeds & passes `calling_link_segment`
    // while auto-skipping the out-of-root `/home/admin/.ssh` media mount!
    db_b.lock()
        .unwrap()
        .execute_batch("DROP TRIGGER fail_tb_insert;")
        .unwrap();
    tc_runner_b.state.lock().unwrap().calls.clear();
    let (st, body) = post_mounts(
        &rt_b,
        ip_a,
        &link_token,
        &grant_token,
        Some("application/json"),
        sync_payload,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "valid sync failed: {body}");

    let bind_calls: Vec<(String, String, Option<String>)> = tc_runner_b
        .state
        .lock()
        .unwrap()
        .calls
        .iter()
        .filter_map(|c| match c {
            PeerTranscodeRequest::BindMedia {
                from,
                to,
                calling_link_segment,
                ..
            } => Some((from.clone(), to.clone(), calling_link_segment.clone())),
            _ => None,
        })
        .collect();
    assert_eq!(
        bind_calls,
        vec![
            (
                "/srv/media/movies".to_string(),
                "/mnt/af-peers/gpu-worker/movies".to_string(),
                Some("gpu-worker".to_string()),
            ),
            (
                "/mnt/af-peers/seedbox-1/ctrl-movies".to_string(),
                "/srv/media/ctrl-movies".to_string(),
                Some("seedbox-1".to_string()),
            ),
        ],
        "BindMedia must pass exact calling_link_segment and skip out-of-root auto-binds"
    );

    // 7. The controller names this worker independently of the worker's hostname (e.g. the
    // controller's link is "McStor" while this worker runs as "gpu-worker"). A worker-holds-media
    // bind under that controller-chosen, unowned segment must be accepted and confined to it.
    tc_runner_b.state.lock().unwrap().calls.clear();
    let (st, body) = post_mounts(
        &rt_b,
        ip_a,
        &link_token,
        &grant_token,
        Some("application/json"),
        serde_json::to_vec(&json!({
            "action": "sync",
            "transcode_paths": ["/var/cache/jellyfin/transcodes"],
            "media_binds": [
                { "from": "/srv/media/movies", "to": "/mnt/af-peers/McStor/movies", "writable": false },
                { "from": "/srv/media/shows", "to": "/mnt/af-peers/McStor/shows", "writable": false }
            ]
        }))
        .unwrap(),
    )
    .await;
    assert_eq!(
        st,
        StatusCode::OK,
        "controller-chosen worker segment must be accepted: {body}"
    );
    let renamed_bind_calls: Vec<(String, Option<String>)> = tc_runner_b
        .state
        .lock()
        .unwrap()
        .calls
        .iter()
        .filter_map(|c| match c {
            PeerTranscodeRequest::BindMedia {
                to,
                calling_link_segment,
                ..
            } if to.starts_with("/mnt/af-peers/") => {
                Some((to.clone(), calling_link_segment.clone()))
            }
            _ => None,
        })
        .collect();
    assert_eq!(
        renamed_bind_calls,
        vec![
            (
                "/mnt/af-peers/McStor/movies".to_string(),
                Some("McStor".to_string()),
            ),
            (
                "/mnt/af-peers/McStor/shows".to_string(),
                Some("McStor".to_string()),
            ),
        ]
    );

    rt_a.shutdown_all().await;
    rt_b.shutdown_all().await;
}

// ─────────────────────────────────────────────────────────────────────────────
// 15. Bundle B(d): Dispatcher RunLocal Bypass for Network Inputs & Protocol Whitelist
// ─────────────────────────────────────────────────────────────────────────────

// ─────────────────────────────────────────────────────────────────────────────
// 16. Bundle B(b) & R5-ESC-02: Controller Auto-Clamping to `worker_max_jobs`,
//     `has_updates_write_grant` Marketplace Parity, & 180s > 150s Mount Timeout
// ─────────────────────────────────────────────────────────────────────────────

// ─────────────────────────────────────────────────────────────────────────────
// 17. Bundle B(a) & R3-ESC-01: Controller/Worker Toggle-Off Teardown,
//     Inbound Grant Mount Cleanup, & Revocation Error Propagation
// ─────────────────────────────────────────────────────────────────────────────

#[tokio::test]
async fn disable_teardown_inbound_grant_cleanup_and_revocation_error_propagation() {
    let ips = next_transcode_loopback_ips(2);
    let (ip_a, ip_b) = (ips[0], ips[1]);
    let clock = TestClock::new(1_801_030_000);
    let tmp = ShortTempDir::new("tear");
    let now_str = clock.now().to_rfc3339();

    let runner_a = FakePeerRunner::new(fixture_wg_pubkey(208), ip_a, 51821);
    let runner_b = FakePeerRunner::new(fixture_wg_pubkey(209), ip_b, 51821);
    let tc_runner_a = FakePeerTranscodeRunner::new_arc();
    let tc_runner_b = FakePeerTranscodeRunner::new_arc();

    let (rt_b, db_b) = build_transcode_runtime(
        "gpu-worker",
        Arc::clone(&runner_b) as Arc<dyn PeerRunner>,
        Arc::clone(&tc_runner_b),
        Arc::new(UnreachablePublicTransport),
        &clock,
    );
    let (rt_a, db_a) = build_transcode_runtime(
        "seedbox-1",
        Arc::clone(&runner_a) as Arc<dyn PeerRunner>,
        Arc::clone(&tc_runner_a),
        Arc::new(RouterPublicTransport {
            target_runtime: Arc::clone(&rt_b),
            client_ip: SocketAddr::from(([198, 51, 100, 23], 45023)),
        }),
        &clock,
    );

    let (a_link_id, b_link_id, _) =
        pair_two_test_runtimes(&rt_a, &rt_b, ip_a, ip_b, "gpu-worker").await;
    let mut access = AccessMap::none();
    access.transcoding = af_db::peers::AccessLevel::Write;
    install_transcode_grant_pair(
        &db_a,
        &runner_a,
        &a_link_id,
        &db_b,
        &b_link_id,
        "seedbox-1",
        access,
        &now_str,
    );

    // Seed worker B with `transcode`, `transcode_bind`, AND a P7 `media` mount row, plus
    // controller A with an enabled `transcode_workers` row and running dispatcher.
    {
        let conn = db_b.lock().unwrap();
        for (id, purpose, mp) in [
            ("b-tc-1", "transcode", "/var/cache/jellyfin/transcodes"),
            (
                "b-tb-1",
                "transcode_bind",
                "/mnt/af-peers/gpu-worker/movies",
            ),
            ("b-media-1", "media", "/mnt/af-peers/seedbox-1/library"),
        ] {
            db_peers::insert_peer_mount(
                &conn,
                &PeerMount {
                    id: id.to_string(),
                    link_id: b_link_id.clone(),
                    remote_path: mp.to_string(),
                    mount_path: mp.to_string(),
                    unit_name: format!("{id}.mount"),
                    writable: purpose == "transcode",
                    purpose: purpose.to_string(),
                    state: "mounted".to_string(),
                    last_error: None,
                },
            )
            .unwrap();
        }
    }
    db_peers::upsert_transcode_worker(
        &db_a.lock().unwrap(),
        &af_db::peers::TranscodeWorker {
            link_id: a_link_id.clone(),
            enabled: true,
            weight: 1,
            max_jobs: 2,
            ffmpeg_version: Some("8.1.3-Jellyfin".to_string()),
            encoders: Some(r#"["libx264"]"#.to_string()),
            render_node: None,
            parity_ok: true,
            parity_error: None,
        },
    )
    .unwrap();
    rt_a.transcode_state
        .set_dispatcher_socket_override(tmp.path.join("d.sock"));
    ensure_dispatcher_started(&rt_a).await.unwrap();

    // 1. Controller toggle-off (`enabled: false`) tears down exports on A AND sends remote
    //    teardown to B (removing B's transcode/bind mounts while leaving B's P7 media mount!)
    //    AND marks worker `enabled = false, parity_ok = false` on A.
    let (st, body) = call_admin(
        &rt_a,
        Method::PUT,
        "/transcode",
        Some(json!({ "enabled": false })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "disable failed: {body}");
    assert_eq!(tc_runner_a.count_action("disable_app"), 1);
    assert_eq!(tc_runner_a.count_action("remove_transcode_exports"), 1);
    assert_eq!(tc_runner_b.count_action("remove_bind_media"), 1);
    assert_eq!(tc_runner_b.count_action("remove_transcode_mounts"), 1);
    let a_worker = db_peers::get_transcode_worker(&db_a.lock().unwrap(), &a_link_id)
        .unwrap()
        .unwrap();
    assert!(!a_worker.enabled);
    assert!(!a_worker.parity_ok);
    let b_remaining =
        db_peers::list_peer_mounts_for_link(&db_b.lock().unwrap(), &b_link_id).unwrap();
    assert_eq!(b_remaining.len(), 1);
    assert_eq!(b_remaining[0].purpose, "media");

    // 1b. Controller toggle-off (`enabled: false`) MUST still succeed (200 OK) and remove local
    //     exports + mark worker disabled/parity_ok=false when the remote worker is offline!
    {
        db_peers::upsert_transcode_worker(
            &db_a.lock().unwrap(),
            &af_db::peers::TranscodeWorker {
                link_id: a_link_id.clone(),
                enabled: true,
                weight: 1,
                max_jobs: 2,
                ffmpeg_version: Some("8.1.3-Jellyfin".to_string()),
                encoders: Some(r#"["libx264"]"#.to_string()),
                render_node: None,
                parity_ok: true,
                parity_error: None,
            },
        )
        .unwrap();
        // Point A's tunnel port override for B at a dead port so remote teardown fails cleanly.
        let dead_port = {
            let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            l.local_addr().unwrap().port()
        };
        let saved_port = rt_a
            .tunnel_port_overrides
            .write()
            .unwrap()
            .insert(ip_b, dead_port);
        tc_runner_a.state.lock().unwrap().calls.clear();
        let (st, body) = call_admin(
            &rt_a,
            Method::PUT,
            "/transcode",
            Some(json!({ "enabled": false })),
        )
        .await;
        assert_eq!(
            st,
            StatusCode::OK,
            "controller disable must remain non-fatal when remote worker is offline: {body}"
        );
        assert_eq!(tc_runner_a.count_action("remove_transcode_exports"), 1);
        let a_worker_offline = db_peers::get_transcode_worker(&db_a.lock().unwrap(), &a_link_id)
            .unwrap()
            .unwrap();
        assert!(!a_worker_offline.enabled);
        assert!(!a_worker_offline.parity_ok);
        // Restore tunnel port override for subsequent steps.
        if let Some(port) = saved_port {
            rt_a.tunnel_port_overrides
                .write()
                .unwrap()
                .insert(ip_b, port);
        }
    }

    // 2. Worker toggle-off (`worker_service_enabled: false`) tears down ALL local
    //    `transcode_bind` (first) and `transcode` (second) mounts BEFORE `RemoveWorkerUnit`!
    {
        let conn = db_b.lock().unwrap();
        for (id, purpose, mp) in [
            ("b-tc-2", "transcode", "/var/cache/jellyfin/transcodes"),
            (
                "b-tb-2",
                "transcode_bind",
                "/mnt/af-peers/gpu-worker/movies",
            ),
        ] {
            db_peers::insert_peer_mount(
                &conn,
                &PeerMount {
                    id: id.to_string(),
                    link_id: b_link_id.clone(),
                    remote_path: mp.to_string(),
                    mount_path: mp.to_string(),
                    unit_name: format!("{id}.mount"),
                    writable: purpose == "transcode",
                    purpose: purpose.to_string(),
                    state: "mounted".to_string(),
                    last_error: None,
                },
            )
            .unwrap();
        }
    }
    tc_runner_b.state.lock().unwrap().calls.clear();
    let (st, body) = call_admin(
        &rt_b,
        Method::PUT,
        "/transcode",
        Some(json!({ "worker_service_enabled": false })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "worker disable failed: {body}");
    let actions_b: Vec<&'static str> = tc_runner_b
        .state
        .lock()
        .unwrap()
        .calls
        .iter()
        .map(FakePeerTranscodeRunner::action_name)
        .collect();
    let idx_bind = actions_b
        .iter()
        .position(|a| *a == "remove_bind_media")
        .expect("RemoveBindMedia must run");
    let idx_tc = actions_b
        .iter()
        .position(|a| *a == "remove_transcode_mounts")
        .expect("RemoveTranscodeMounts must run");
    let idx_unit = actions_b
        .iter()
        .position(|a| *a == "remove_worker_unit")
        .expect("RemoveWorkerUnit must run");
    assert!(
        idx_bind < idx_tc && idx_tc < idx_unit,
        "expected RemoveBindMedia < RemoveTranscodeMounts < RemoveWorkerUnit, got {actions_b:?}"
    );
    let b_remaining2 =
        db_peers::list_peer_mounts_for_link(&db_b.lock().unwrap(), &b_link_id).unwrap();
    assert_eq!(b_remaining2.len(), 1);
    assert_eq!(b_remaining2[0].purpose, "media");

    // 3. `cleanup_worker_transcode_mounts_for_link` tears down binds & transcode mounts on
    //    inbound `transcoding: write` revocation and leaves media mounts untouched.
    {
        let conn = db_b.lock().unwrap();
        for (id, purpose, mp) in [
            ("b-tc-3", "transcode", "/var/cache/jellyfin/transcodes"),
            (
                "b-tb-3",
                "transcode_bind",
                "/mnt/af-peers/gpu-worker/movies",
            ),
        ] {
            db_peers::insert_peer_mount(
                &conn,
                &PeerMount {
                    id: id.to_string(),
                    link_id: b_link_id.clone(),
                    remote_path: mp.to_string(),
                    mount_path: mp.to_string(),
                    unit_name: format!("{id}.mount"),
                    writable: purpose == "transcode",
                    purpose: purpose.to_string(),
                    state: "mounted".to_string(),
                    last_error: None,
                },
            )
            .unwrap();
        }
    }
    tc_runner_b.state.lock().unwrap().calls.clear();
    cleanup_worker_transcode_mounts_for_link(&rt_b, &b_link_id, "revoke_transcoding_grant")
        .await
        .expect("worker mount cleanup should succeed");
    assert_eq!(tc_runner_b.count_action("remove_bind_media"), 1);
    assert_eq!(tc_runner_b.count_action("remove_transcode_mounts"), 1);
    let b_remaining3 =
        db_peers::list_peer_mounts_for_link(&db_b.lock().unwrap(), &b_link_id).unwrap();
    assert_eq!(b_remaining3.len(), 1);
    assert_eq!(b_remaining3[0].purpose, "media");

    // 4. `cleanup_revoked_link_transcode_locked` MUST propagate runner failures as `Err(PeerError)`
    //    and retain retryable DB state until the retry succeeds and deletes the rows!
    tc_runner_a.state.lock().unwrap().fail_next.insert(
        "remove_transcode_exports",
        PeerTranscodeError::Runtime("exportfs busy".to_string()),
    );
    let err = cleanup_revoked_link_transcode_locked(&rt_a, &a_link_id, "revoke_link")
        .await
        .expect_err("runner error MUST propagate instead of being swallowed");
    assert_eq!(err.code(), "PEER_INTERNAL_ERROR");
    assert!(
        db_peers::get_transcode_worker(&db_a.lock().unwrap(), &a_link_id)
            .unwrap()
            .is_some(),
        "transcode_workers row must stay until RemoveTranscodeExports succeeds so retry works"
    );

    // Retry succeeds and deletes the `transcode_workers` row completely.
    cleanup_revoked_link_transcode_locked(&rt_a, &a_link_id, "revoke_link")
        .await
        .expect("retry cleanup should succeed");
    assert!(
        db_peers::get_transcode_worker(&db_a.lock().unwrap(), &a_link_id)
            .unwrap()
            .is_none(),
        "transcode_workers row must be deleted after cleanup succeeds"
    );

    rt_a.shutdown_all().await;
    rt_b.shutdown_all().await;
}

// ─────────────────────────────────────────────────────────────────────────────
// 18. R3-ESC-03 & R5-ESC-01: Skip No-Op `transcode_workers` Upserts &
//     Dispatcher Reconciliation After Transient Boot `InspectJellyfinPaths` Error
// ─────────────────────────────────────────────────────────────────────────────

// ─────────────────────────────────────────────────────────────────────────────
// 19. Load/Latency Scoring, Local PID Tracking, LocalFirst/Balanced Overflow,
//     Silicon Decoder & Cross-Backend Eligibility, Admin Settings & /health Load
// ─────────────────────────────────────────────────────────────────────────────

fn make_socket_subdir(base: &Path, name: &str) -> PathBuf {
    let dir = base.join(name);
    fs::create_dir_all(&dir).expect("create socket subdir");
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).expect("chmod 0700 socket subdir");
    dir
}

fn spawn_real_worker_with_config(
    worker_sock: PathBuf,
    fake_ffmpeg: PathBuf,
    max_jobs: usize,
    adapt_mode: af_transcode::BackendAdaptMode,
    render_nodes_override: Option<Vec<af_hardware::RenderNode>>,
) -> (watch::Sender<bool>, tokio::task::JoinHandle<()>) {
    let mut cfg = WorkerConfig::for_paths(worker_sock, fake_ffmpeg.clone());
    cfg.max_concurrent_jobs = max_jobs;
    cfg.socket_mode = DEFAULT_WORKER_SOCKET_MODE;
    cfg.adapt_backend_mode = adapt_mode;
    cfg.render_nodes_override = render_nodes_override;
    let bound = bind_worker_socket(&cfg).expect("bind real worker socket");
    let canonical_ffmpeg = fs::canonicalize(&fake_ffmpeg).expect("canonicalize fake ffmpeg");
    let (tx, mut rx) = watch::channel(false);
    let task = tokio::spawn(async move {
        let _ = serve_worker_listener(bound, cfg, canonical_ffmpeg, async move {
            let _ = rx.changed().await;
        })
        .await;
    });
    (tx, task)
}

#[tokio::test]
async fn local_first_and_balanced_dispatch_policies_overflow_and_load_balance() {
    let ips = next_transcode_loopback_ips(2);
    let (ip_a, ip_b) = (ips[0], ips[1]);
    let clock = TestClock::new(1_801_050_000);
    let tmp = ShortTempDir::new("pol");
    let _shim_env = ScopedShimProcessEnv::enter(&tmp.path).await;
    let fake_ffmpeg = write_fake_ffmpeg_script(&tmp.path, "ffmpeg", standard_fake_ffmpeg_body());

    let runner_a = FakePeerRunner::new(fixture_wg_pubkey(214), ip_a, 51821);
    let runner_b = FakePeerRunner::new(fixture_wg_pubkey(215), ip_b, 51821);
    let (rt_b, db_b) = build_transcode_runtime(
        "gpu-worker",
        Arc::clone(&runner_b) as Arc<dyn PeerRunner>,
        FakePeerTranscodeRunner::new_arc(),
        Arc::new(UnreachablePublicTransport),
        &clock,
    );
    let (rt_a, db_a) = build_transcode_runtime(
        "jellyfin-main",
        Arc::clone(&runner_a) as Arc<dyn PeerRunner>,
        FakePeerTranscodeRunner::new_arc_jellyfin_enabled_for_current_uid(),
        Arc::new(RouterPublicTransport {
            target_runtime: Arc::clone(&rt_b),
            client_ip: SocketAddr::from(([198, 51, 100, 25], 45025)),
        }),
        &clock,
    );

    let (a_link_id, b_link_id, _) =
        pair_two_test_runtimes(&rt_a, &rt_b, ip_a, ip_b, "gpu-worker").await;
    let mut access = AccessMap::none();
    access.transcoding = af_db::peers::AccessLevel::Write;
    install_transcode_grant_pair(
        &db_a,
        &runner_a,
        &a_link_id,
        &db_b,
        &b_link_id,
        "jellyfin-main",
        access,
        &clock.now().to_rfc3339(),
    );

    let worker_sock = make_socket_subdir(&tmp.path, "w").join("w.sock");
    // Pin the remote worker's DRM render node to the AMD node its advertised capabilities claim,
    // so VA-API render-node selection does not depend on the host GPU (CI runners expose neither
    // `/dev/dri` nor `/sys/class/drm`).
    let (w_stop, w_task) = spawn_real_worker_with_config(
        worker_sock.clone(),
        fake_ffmpeg.clone(),
        8,
        af_transcode::BackendAdaptMode::Off,
        Some(vec![af_hardware::RenderNode {
            path: PathBuf::from("/dev/dri/renderD128"),
            vendor_id: Some("0x1002".to_string()),
        }]),
    );
    rt_b.transcode_state.set_worker_socket_override(worker_sock);

    let mut local_caps = sample_caps(
        Some("8.1.3-2-trixie"),
        Some("8.1.3-Jellyfin"),
        &["libx264", "h264_vaapi"],
        &[("/dev/dri/renderD128", "0x8086", "intel")],
    );
    local_caps.hw_decoders = vec!["h264".into(), "hevc".into()];
    let mut remote_caps = sample_caps(
        Some("8.1.3-2-trixie"),
        Some("8.1.3-Jellyfin"),
        &["libx264", "h264_vaapi"],
        &[("/dev/dri/renderD128", "0x1002", "amd")],
    );
    remote_caps.hw_decoders = vec!["h264".into(), "hevc".into(), "av1".into()];

    rt_a.transcode_state
        .set_local_capabilities_override(Some(local_caps));
    rt_a.transcode_state
        .set_local_load_override(Some(WorkerLoadSnapshot {
            cpu_usage_pct: Some(10.0),
            gpu_usage_pct: Some(10.0),
        }));
    rt_a.transcode_state
        .record_remote_capabilities(&a_link_id, remote_caps);
    rt_a.transcode_state.record_remote_load(
        &a_link_id,
        WorkerLoadSnapshot {
            cpu_usage_pct: Some(10.0),
            gpu_usage_pct: Some(10.0),
        },
    );
    db_peers::upsert_transcode_worker(
        &db_a.lock().unwrap(),
        &af_db::peers::TranscodeWorker {
            link_id: a_link_id.clone(),
            enabled: true,
            weight: 50,
            max_jobs: 4,
            ffmpeg_version: Some("8.1.3-Jellyfin".to_string()),
            encoders: Some(r#"["libx264","h264_vaapi"]"#.to_string()),
            render_node: Some("/dev/dri/renderD128".to_string()),
            parity_ok: true,
            parity_error: None,
        },
    )
    .unwrap();

    let disp_sock = tmp.path.join("d.sock");
    rt_a.transcode_state
        .set_dispatcher_socket_override(disp_sock.clone());
    ensure_dispatcher_started(&rt_a).await.unwrap();

    let shim_cfg = ShimConfig {
        real_ffmpeg: fake_ffmpeg,
        dispatcher_socket: disp_sock,
        handshake_timeout: Duration::from_secs(2),
        frame_write_timeout: Duration::from_secs(5),
    };

    // 1. Configure `local_first` with `local_max_jobs = 2` via Admin PUT.
    let (st, body) = call_admin(
        &rt_a,
        Method::PUT,
        "/transcode",
        Some(json!({ "dispatch_policy": "local_first", "local_max_jobs": 2 })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "PUT local_first failed: {body}");
    assert_eq!(body["dispatch_policy"], "local_first");
    assert_eq!(body["local_max_jobs"], 2);

    // Below local_max_jobs (0 and 1): dispatches locally without touching worker!
    for active in [0usize, 1usize] {
        rt_a.transcode_state
            .set_local_active_jobs_override(Some(active));
        let stdin_fd = make_stdin_pipe(b"");
        let mut out = Vec::new();
        let mut err = Vec::new();
        let dec = run_shim_protocol(
            &[
                "-i".into(),
                "movie.mkv".into(),
                "-c:v".into(),
                "libx264".into(),
                "/var/cache/jellyfin/transcodes/out.mkv".into(),
            ],
            &shim_cfg,
            stdin_fd.as_raw_fd(),
            &mut out,
            &mut err,
        )
        .await;
        assert_eq!(
            dec,
            ShimDecision::ExecLocal {
                reason: LocalFallbackReason::DispatcherRunLocal
            },
            "local_first with local_active={active} < 2 must run locally"
        );
    }
    assert!(
        !audit_actions_list(&db_b).contains(&"peer_transcode_job_started".to_string()),
        "local_first below capacity must not contact remote worker"
    );

    // At local_max_jobs (2 >= 2): overflows cleanly to remote worker!
    rt_a.transcode_state.set_local_active_jobs_override(Some(2));
    {
        let stdin_fd = make_stdin_pipe(b"");
        let mut out = Vec::new();
        let mut err = Vec::new();
        let dec = run_shim_protocol(
            &[
                "-i".into(),
                "movie.mkv".into(),
                "-c:v".into(),
                "libx264".into(),
                "/var/cache/jellyfin/transcodes/out.mkv".into(),
            ],
            &shim_cfg,
            stdin_fd.as_raw_fd(),
            &mut out,
            &mut err,
        )
        .await;
        assert_eq!(
            dec,
            ShimDecision::RemoteExited(0),
            "local_first at local_active=2 >= local_max_jobs must overflow to remote worker"
        );
    }

    // GPU and CPU slots are capped separately: with every CPU slot taken by Live TV, a VA-API
    // job still runs locally, while a software job overflows to the worker (and vice versa).
    let vaapi_args: Vec<String> = vec![
        "-hwaccel".into(),
        "vaapi".into(),
        "-c:v".into(),
        "hevc".into(),
        "-i".into(),
        "movie.mkv".into(),
        "-c:v".into(),
        "h264_vaapi".into(),
        "/var/cache/jellyfin/transcodes/out.mkv".into(),
    ];
    let software_args: Vec<String> = vec![
        "-i".into(),
        "movie.mkv".into(),
        "-c:v".into(),
        "libx264".into(),
        "/var/cache/jellyfin/transcodes/out.mkv".into(),
    ];
    for (counts, args, expect_local, label) in [
        (
            LocalJobCounts { gpu: 0, cpu: 2 },
            &vaapi_args,
            true,
            "GPU job with CPU slots full",
        ),
        (
            LocalJobCounts { gpu: 0, cpu: 2 },
            &software_args,
            false,
            "CPU job with CPU slots full",
        ),
        (
            LocalJobCounts { gpu: 2, cpu: 0 },
            &vaapi_args,
            false,
            "GPU job with GPU slots full",
        ),
        (
            LocalJobCounts { gpu: 2, cpu: 0 },
            &software_args,
            true,
            "CPU job with GPU slots full",
        ),
    ] {
        rt_a.transcode_state
            .set_local_active_jobs_by_resource_override(Some(counts));
        let stdin_fd = make_stdin_pipe(b"");
        let mut out = Vec::new();
        let mut err = Vec::new();
        let dec =
            run_shim_protocol(args, &shim_cfg, stdin_fd.as_raw_fd(), &mut out, &mut err).await;
        let expected = if expect_local {
            ShimDecision::ExecLocal {
                reason: LocalFallbackReason::DispatcherRunLocal,
            }
        } else {
            ShimDecision::RemoteExited(0)
        };
        assert_eq!(dec, expected, "local_first: {label}");
    }

    // Even at local_active=0, if local lacks AV1 HW decode while remote has AV1, overflow to remote!
    rt_a.transcode_state.set_local_active_jobs_override(Some(0));
    {
        let stdin_fd = make_stdin_pipe(b"");
        let mut out = Vec::new();
        let mut err = Vec::new();
        let dec = run_shim_protocol(
            &[
                "-hwaccel".into(),
                "vaapi".into(),
                "-c:v".into(),
                "av1".into(),
                "-i".into(),
                "av1_movie.mkv".into(),
                "-c:v".into(),
                "h264_vaapi".into(),
                "/var/cache/jellyfin/transcodes/out.mkv".into(),
            ],
            &shim_cfg,
            stdin_fd.as_raw_fd(),
            &mut out,
            &mut err,
        )
        .await;
        assert_eq!(
            dec,
            ShimDecision::RemoteExited(0),
            "local_first must overflow to remote worker when local lacks required hw_decoder"
        );
    }

    // 2. Switch to `balanced` policy: both local and remote are considered when local has free slots.
    let (st, body) = call_admin(
        &rt_a,
        Method::PUT,
        "/transcode",
        Some(json!({ "dispatch_policy": "balanced", "local_max_jobs": 2 })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "PUT balanced failed: {body}");
    assert_eq!(body["dispatch_policy"], "balanced");

    rt_a.transcode_state.set_local_active_jobs_override(Some(0));
    let mut local_hits = 0usize;
    let mut remote_hits = 0usize;
    for _ in 0..40 {
        let stdin_fd = make_stdin_pipe(b"");
        let mut out = Vec::new();
        let mut err = Vec::new();
        let dec = run_shim_protocol(
            &[
                "-i".into(),
                "movie.mkv".into(),
                "-c:v".into(),
                "libx264".into(),
                "/var/cache/jellyfin/transcodes/out.mkv".into(),
            ],
            &shim_cfg,
            stdin_fd.as_raw_fd(),
            &mut out,
            &mut err,
        )
        .await;
        match dec {
            ShimDecision::ExecLocal {
                reason: LocalFallbackReason::DispatcherRunLocal,
            } => local_hits += 1,
            ShimDecision::RemoteExited(0) => remote_hits += 1,
            other => panic!("unexpected balanced decision: {other:?}"),
        }
    }
    assert!(
        local_hits > 0 && remote_hits > 0,
        "balanced mode with equal weights must dispatch to both local ({local_hits}) and remote ({remote_hits})"
    );

    // Balanced with default worker weight = 1 must also distribute evenly (no 98% local bias).
    db_peers::upsert_transcode_worker(
        &db_a.lock().unwrap(),
        &af_db::peers::TranscodeWorker {
            link_id: a_link_id.clone(),
            enabled: true,
            weight: 1,
            max_jobs: 4,
            ffmpeg_version: Some("8.1.3-Jellyfin".to_string()),
            encoders: Some(r#"["libx264","h264_vaapi"]"#.to_string()),
            render_node: Some("/dev/dri/renderD128".to_string()),
            parity_ok: true,
            parity_error: None,
        },
    )
    .unwrap();
    let mut default_w_local_hits = 0usize;
    let mut default_w_remote_hits = 0usize;
    for _ in 0..40 {
        let stdin_fd = make_stdin_pipe(b"");
        let mut out = Vec::new();
        let mut err = Vec::new();
        let dec = run_shim_protocol(
            &[
                "-i".into(),
                "movie.mkv".into(),
                "-c:v".into(),
                "libx264".into(),
                "/var/cache/jellyfin/transcodes/out.mkv".into(),
            ],
            &shim_cfg,
            stdin_fd.as_raw_fd(),
            &mut out,
            &mut err,
        )
        .await;
        match dec {
            ShimDecision::ExecLocal {
                reason: LocalFallbackReason::DispatcherRunLocal,
            } => default_w_local_hits += 1,
            ShimDecision::RemoteExited(0) => default_w_remote_hits += 1,
            other => panic!("unexpected default-weight balanced decision: {other:?}"),
        }
    }
    assert!(
        default_w_local_hits > 0 && default_w_remote_hits >= 5,
        "balanced mode with default weight=1 must share work with remote worker (local={default_w_local_hits}, remote={default_w_remote_hits})"
    );

    // Balanced with saturated local_active >= local_max_jobs must route exclusively remote.
    rt_a.transcode_state.set_local_active_jobs_override(Some(2));
    for _ in 0..5 {
        let stdin_fd = make_stdin_pipe(b"");
        let mut out = Vec::new();
        let mut err = Vec::new();
        let dec = run_shim_protocol(
            &[
                "-i".into(),
                "movie.mkv".into(),
                "-c:v".into(),
                "libx264".into(),
                "/var/cache/jellyfin/transcodes/out.mkv".into(),
            ],
            &shim_cfg,
            stdin_fd.as_raw_fd(),
            &mut out,
            &mut err,
        )
        .await;
        assert_eq!(dec, ShimDecision::RemoteExited(0));
    }

    // Balanced scores the controller against the job's own resource: with GPU slots full,
    // software jobs still share local CPU capacity while VA-API jobs go remote, and vice versa.
    for (counts, local_args, remote_only_args, label) in [
        (
            LocalJobCounts { gpu: 2, cpu: 0 },
            &software_args,
            &vaapi_args,
            "GPU slots full",
        ),
        (
            LocalJobCounts { gpu: 0, cpu: 2 },
            &vaapi_args,
            &software_args,
            "CPU slots full",
        ),
    ] {
        rt_a.transcode_state
            .set_local_active_jobs_by_resource_override(Some(counts));
        let mut local_hits = 0usize;
        let mut remote_hits = 0usize;
        for _ in 0..40 {
            let stdin_fd = make_stdin_pipe(b"");
            let mut out = Vec::new();
            let mut err = Vec::new();
            let dec = run_shim_protocol(
                local_args,
                &shim_cfg,
                stdin_fd.as_raw_fd(),
                &mut out,
                &mut err,
            )
            .await;
            match dec {
                ShimDecision::ExecLocal {
                    reason: LocalFallbackReason::DispatcherRunLocal,
                } => local_hits += 1,
                ShimDecision::RemoteExited(0) => remote_hits += 1,
                other => panic!("unexpected balanced decision ({label}): {other:?}"),
            }
        }
        assert!(
            local_hits > 0 && remote_hits > 0,
            "balanced with {label}: the free resource must still share local capacity (local={local_hits}, remote={remote_hits})"
        );
        for _ in 0..5 {
            let stdin_fd = make_stdin_pipe(b"");
            let mut out = Vec::new();
            let mut err = Vec::new();
            let dec = run_shim_protocol(
                remote_only_args,
                &shim_cfg,
                stdin_fd.as_raw_fd(),
                &mut out,
                &mut err,
            )
            .await;
            assert_eq!(
                dec,
                ShimDecision::RemoteExited(0),
                "balanced with {label}: jobs needing the saturated resource must go remote"
            );
        }
    }

    stop_dispatcher(&rt_a).await;
    let _ = w_stop.send(true);
    let _ = w_task.await;
    rt_a.shutdown_all().await;
    rt_b.shutdown_all().await;
}

#[tokio::test]
async fn admin_transcode_policy_roundtrip_validation_and_health_load_telemetry() {
    let ips = next_transcode_loopback_ips(2);
    let (ip_a, ip_b) = (ips[0], ips[1]);
    let clock = TestClock::new(1_801_070_000);

    let runner_a = FakePeerRunner::new(fixture_wg_pubkey(224), ip_a, 51821);
    let runner_b = FakePeerRunner::new(fixture_wg_pubkey(225), ip_b, 51821);
    let (rt_b, db_b) = build_transcode_runtime(
        "gpu-worker",
        Arc::clone(&runner_b) as Arc<dyn PeerRunner>,
        FakePeerTranscodeRunner::new_arc(),
        Arc::new(UnreachablePublicTransport),
        &clock,
    );
    let (rt_a, db_a) = build_transcode_runtime(
        "seedbox-1",
        Arc::clone(&runner_a) as Arc<dyn PeerRunner>,
        FakePeerTranscodeRunner::new_arc(),
        Arc::new(RouterPublicTransport {
            target_runtime: Arc::clone(&rt_b),
            client_ip: SocketAddr::from(([198, 51, 100, 27], 45027)),
        }),
        &clock,
    );

    let (a_link_id, b_link_id, _) =
        pair_two_test_runtimes(&rt_a, &rt_b, ip_a, ip_b, "gpu-worker").await;
    let mut access = AccessMap::none();
    access.transcoding = af_db::peers::AccessLevel::Write;
    install_transcode_grant_pair(
        &db_a,
        &runner_a,
        &a_link_id,
        &db_b,
        &b_link_id,
        "seedbox-1",
        access,
        &clock.now().to_rfc3339(),
    );

    let mut local_caps = sample_caps(
        Some("8.1.3-2-trixie"),
        Some("8.1.3-Jellyfin"),
        &["libx264", "h264_vaapi"],
        &[("/dev/dri/renderD128", "0x8086", "intel")],
    );
    local_caps.hw_decoders = vec!["h264".into(), "hevc".into()];
    local_caps.hw_encoders_verified = true;
    local_caps.adapt_backend_mode = Some(af_transcode::BackendAdaptMode::PreferQsv);

    let mut worker_caps = sample_caps(
        Some("8.1.3-2-trixie"),
        Some("8.1.3-Jellyfin"),
        &["libx264", "h264_vaapi"],
        &[("/dev/dri/renderD128", "0x1002", "amd")],
    );
    worker_caps.hw_decoders = vec!["h264".into(), "hevc".into(), "av1".into()];
    worker_caps.hw_encoders_verified = true;
    worker_caps.adapt_backend_mode = Some(af_transcode::BackendAdaptMode::Gpu);

    rt_a.transcode_state
        .set_local_capabilities_override(Some(local_caps));
    rt_a.transcode_state
        .set_local_load_override(Some(WorkerLoadSnapshot {
            cpu_usage_pct: Some(18.5),
            gpu_usage_pct: Some(22.0),
        }));
    rt_a.transcode_state
        .set_local_active_jobs_by_resource_override(Some(LocalJobCounts { gpu: 1, cpu: 0 }));

    rt_b.transcode_state
        .set_local_capabilities_override(Some(worker_caps));
    rt_b.transcode_state
        .set_local_load_override(Some(WorkerLoadSnapshot {
            cpu_usage_pct: Some(42.5),
            gpu_usage_pct: Some(71.0),
        }));

    // 1. Health tick polls worker's tunnel GET /health and populates remote load + capabilities!
    run_health_tick(&rt_a).await;
    assert_eq!(
        rt_a.transcode_state.remote_load_for(&a_link_id),
        Some(WorkerLoadSnapshot {
            cpu_usage_pct: Some(42.5),
            gpu_usage_pct: Some(71.0),
        })
    );

    // 2. GET /api/v1/admin/peers/transcode returns defaults + full local/worker telemetry fields.
    let (st, body) = call_admin(&rt_a, Method::GET, "/transcode", None).await;
    assert_eq!(st, StatusCode::OK, "GET /transcode failed: {body}");
    assert_eq!(body["dispatch_policy"], "remote_first");
    assert_eq!(body["local_max_jobs"], 2);
    assert_eq!(
        body["local_max_cpu_jobs"], 2,
        "unset CPU cap inherits local_max_jobs"
    );
    assert_eq!(body["local_active_jobs"], 1);
    assert_eq!(body["local_active_gpu_jobs"], 1);
    assert_eq!(body["local_active_cpu_jobs"], 0);
    assert_eq!(body["local"]["hw_decoders"], json!(["h264", "hevc"]));
    assert_eq!(body["local"]["hw_encoders_verified"], true);
    assert_eq!(body["local"]["adapt_backend_mode"], "prefer_qsv");
    assert_eq!(body["local"]["cpu_usage_pct"], 18.5);
    assert_eq!(body["local"]["gpu_usage_pct"], 22.0);

    let w = &body["workers"][0];
    assert_eq!(w["hw_decoders"], json!(["h264", "hevc", "av1"]));
    assert_eq!(w["hw_encoders_verified"], true);
    assert_eq!(w["adapt_backend_mode"], "gpu");
    assert_eq!(w["cpu_usage_pct"], 42.5);
    assert_eq!(w["gpu_usage_pct"], 71.0);
    assert!(
        w["rtt_ms"].as_f64().is_some(),
        "expected finite rtt_ms on worker view: {w}"
    );

    // 3. Partial & full PUT round-trip preserves untouched field and writes audit entry.
    let (st, p1) = call_admin(
        &rt_a,
        Method::PUT,
        "/transcode",
        Some(json!({ "dispatch_policy": "local_first" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "PUT policy-only failed: {p1}");
    assert_eq!(p1["dispatch_policy"], "local_first");
    assert_eq!(p1["local_max_jobs"], 2);

    let (st, p2) = call_admin(
        &rt_a,
        Method::PUT,
        "/transcode",
        Some(json!({ "local_max_jobs": 5 })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "PUT local_max_jobs-only failed: {p2}");
    assert_eq!(p2["dispatch_policy"], "local_first");
    assert_eq!(p2["local_max_jobs"], 5);

    let (st, p3) = call_admin(
        &rt_a,
        Method::PUT,
        "/transcode",
        Some(json!({ "dispatch_policy": "balanced", "local_max_jobs": 3 })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "PUT both failed: {p3}");
    assert_eq!(p3["dispatch_policy"], "balanced");
    assert_eq!(p3["local_max_jobs"], 3);
    assert_eq!(
        p3["local_max_cpu_jobs"], 3,
        "an unset CPU cap follows local_max_jobs"
    );

    // A separate CPU cap persists independently of the GPU cap.
    let (st, p4) = call_admin(
        &rt_a,
        Method::PUT,
        "/transcode",
        Some(json!({ "local_max_cpu_jobs": 6 })),
    )
    .await;
    assert_eq!(
        st,
        StatusCode::OK,
        "PUT local_max_cpu_jobs-only failed: {p4}"
    );
    assert_eq!(p4["dispatch_policy"], "balanced");
    assert_eq!(p4["local_max_jobs"], 3);
    assert_eq!(p4["local_max_cpu_jobs"], 6);

    let (st, p5) = call_admin(
        &rt_a,
        Method::PUT,
        "/transcode",
        Some(json!({ "local_max_jobs": 4 })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "PUT GPU cap after CPU cap failed: {p5}");
    assert_eq!(p5["local_max_jobs"], 4);
    assert_eq!(
        p5["local_max_cpu_jobs"], 6,
        "a saved CPU cap must survive GPU cap updates"
    );

    let audits = audit_actions_list(&db_a);
    assert_eq!(
        audits
            .iter()
            .filter(|a| a.as_str() == "peer_transcode_policy_updated")
            .count(),
        5
    );

    // 4. Invalid dispatch_policy and out-of-range local_max_jobs return 400 INVALID_REQUEST
    //    and leave persisted settings untouched.
    for bad in [
        json!({ "dispatch_policy": "bogus_policy" }),
        json!({ "dispatch_policy": "" }),
        json!({ "local_max_jobs": 0 }),
        json!({ "local_max_jobs": -2 }),
        json!({ "local_max_jobs": 65 }),
        json!({ "local_max_cpu_jobs": 0 }),
        json!({ "local_max_cpu_jobs": 65 }),
    ] {
        let (bad_st, bad_body) = call_admin(&rt_a, Method::PUT, "/transcode", Some(bad)).await;
        assert_eq!(bad_st, StatusCode::BAD_REQUEST, "expected 400: {bad_body}");
        assert_eq!(bad_body["code"], "INVALID_REQUEST");
    }
    let (st, after_bad) = call_admin(&rt_a, Method::GET, "/transcode", None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(after_bad["dispatch_policy"], "balanced");
    assert_eq!(after_bad["local_max_jobs"], 4);
    assert_eq!(after_bad["local_max_cpu_jobs"], 6);

    // 5. clear_link_state removes cached remote_load as well.
    rt_a.transcode_state.clear_link_state(&a_link_id);
    assert_eq!(rt_a.transcode_state.remote_load_for(&a_link_id), None);

    rt_a.shutdown_all().await;
    rt_b.shutdown_all().await;
}

// ─────────────────────────────────────────────────────────────────────────────
// 20. Separated Vulkan Compute vs. Vulkan Video Routing & Admin API Views
// ─────────────────────────────────────────────────────────────────────────────

#[allow(clippy::too_many_arguments)]
fn spawn_real_worker_with_vulkan_config(
    worker_sock: PathBuf,
    fake_ffmpeg: PathBuf,
    max_jobs: usize,
    adapt_mode: af_transcode::BackendAdaptMode,
    render_nodes_override: Option<Vec<af_hardware::RenderNode>>,
    vulkan_compute: bool,
    vulkan_video: bool,
    capabilities_override: Option<TranscodeCapabilities>,
) -> (watch::Sender<bool>, tokio::task::JoinHandle<()>) {
    let mut cfg = WorkerConfig::for_paths(worker_sock, fake_ffmpeg.clone());
    cfg.max_concurrent_jobs = max_jobs;
    cfg.socket_mode = DEFAULT_WORKER_SOCKET_MODE;
    cfg.adapt_backend_mode = adapt_mode;
    cfg.render_nodes_override = render_nodes_override;
    cfg.vulkan_compute = vulkan_compute;
    cfg.vulkan_video = vulkan_video;
    cfg.capabilities_override = capabilities_override;
    let bound = bind_worker_socket(&cfg).expect("bind real worker socket");
    let canonical_ffmpeg = fs::canonicalize(&fake_ffmpeg).expect("canonicalize fake ffmpeg");
    let (tx, mut rx) = watch::channel(false);
    let task = tokio::spawn(async move {
        let _ = serve_worker_listener(bound, cfg, canonical_ffmpeg, async move {
            let _ = rx.changed().await;
        })
        .await;
    });
    (tx, task)
}

#[allow(clippy::too_many_arguments)]
async fn wire_extra_transcode_worker(
    rt_ctrl: &Arc<PeerRuntime>,
    db_ctrl: &Arc<StdMutex<Connection>>,
    runner_ctrl: &Arc<FakePeerRunner>,
    ip_ctrl: IpAddr,
    ctrl_pubkey_seed: u8,
    rt_w: &Arc<PeerRuntime>,
    db_w: &Arc<StdMutex<Connection>>,
    ip_w: IpAddr,
    worker_pubkey_seed: u8,
    worker_name: &str,
    now_rfc3339: &str,
) -> (String, String) {
    let ctrl_lid = format!("link-{}", Uuid::new_v4().simple());
    let w_lid = format!("link-{}", Uuid::new_v4().simple());
    let ltok = format!("ltok-{}", Uuid::new_v4().simple());
    let handle = spawn_tunnel_listener(Arc::clone(rt_w), ip_w, 0, None)
        .await
        .expect("spawn extra worker listener");
    let port = handle.bound_addr.port();
    *rt_w.listener_state.lock().await = Some(handle);
    rt_ctrl
        .tunnel_port_overrides
        .write()
        .unwrap()
        .insert(ip_w, port);
    {
        let conn = db_w.lock().unwrap();
        db_peers::upsert_peer_identity(
            &conn,
            &af_db::peers::PeerIdentity {
                wg_pubkey: fixture_wg_pubkey(worker_pubkey_seed),
                tunnel_ip: ip_w.to_string(),
                wg_port: 51821,
                created_at: now_rfc3339.to_string(),
            },
        )
        .unwrap();
        db_peers::insert_peer_link(
            &conn,
            &af_db::peers::PeerLink {
                id: w_lid.clone(),
                name: "jellyfin-main".to_string(),
                wg_pubkey: fixture_wg_pubkey(ctrl_pubkey_seed),
                tunnel_ip: ip_ctrl.to_string(),
                endpoint: "10.90.0.1".to_string(),
                wg_port: 51821,
                state: "active".to_string(),
                peer_version: Some("4.0.0-p9-test".to_string()),
                peer_protocol: Some(1),
                capabilities: Some(r#"["links","grants","storage","transcode"]"#.to_string()),
                rtt_ms: Some(1.0),
                last_ok_at: Some(now_rfc3339.to_string()),
                last_error: None,
                consecutive_failures: 0,
                inbound_token_hash: Some(sha256_prefixed(&ltok)),
                pending_attempt_id: None,
                pending_expires_at: None,
                created_at: now_rfc3339.to_string(),
                updated_at: now_rfc3339.to_string(),
            },
        )
        .unwrap();
    }
    {
        let conn = db_ctrl.lock().unwrap();
        db_peers::insert_peer_link(
            &conn,
            &af_db::peers::PeerLink {
                id: ctrl_lid.clone(),
                name: worker_name.to_string(),
                wg_pubkey: fixture_wg_pubkey(worker_pubkey_seed),
                tunnel_ip: ip_w.to_string(),
                endpoint: "10.90.0.9".to_string(),
                wg_port: 51821,
                state: "active".to_string(),
                peer_version: Some("4.0.0-p9-test".to_string()),
                peer_protocol: Some(1),
                capabilities: Some(r#"["links","grants","storage","transcode"]"#.to_string()),
                rtt_ms: Some(1.0),
                last_ok_at: Some(now_rfc3339.to_string()),
                last_error: None,
                consecutive_failures: 0,
                inbound_token_hash: None,
                pending_attempt_id: None,
                pending_expires_at: None,
                created_at: now_rfc3339.to_string(),
                updated_at: now_rfc3339.to_string(),
            },
        )
        .unwrap();
    }
    runner_ctrl
        .state
        .lock()
        .unwrap()
        .credentials
        .insert((PeerCredentialSlot::LinkToken, ctrl_lid.clone()), ltok);
    let mut write_access = AccessMap::none();
    write_access.transcoding = af_db::peers::AccessLevel::Write;
    install_transcode_grant_pair(
        db_ctrl,
        runner_ctrl,
        &ctrl_lid,
        db_w,
        &w_lid,
        "jellyfin-main",
        write_access,
        now_rfc3339,
    );
    (ctrl_lid, w_lid)
}

#[tokio::test]
async fn vulkan_video_decode_and_encode_require_vulkan_video_and_matching_codecs() {
    let ips = next_transcode_loopback_ips(3);
    let (ip_ctrl, ip_compute_only, ip_vk_video) = (ips[0], ips[1], ips[2]);
    let clock = TestClock::new(1_801_090_000);
    let tmp = ShortTempDir::new("vkv");
    let _shim_env = ScopedShimProcessEnv::enter(&tmp.path).await;
    let fake_ffmpeg = write_fake_ffmpeg_script(&tmp.path, "ffmpeg", standard_fake_ffmpeg_body());

    let runner_ctrl = FakePeerRunner::new(fixture_wg_pubkey(233), ip_ctrl, 51821);
    let runner_compute_only = FakePeerRunner::new(fixture_wg_pubkey(234), ip_compute_only, 51821);
    let runner_vk_video = FakePeerRunner::new(fixture_wg_pubkey(235), ip_vk_video, 51821);

    let (rt_compute_only, db_compute_only) = build_transcode_runtime(
        "worker-compute-only",
        Arc::clone(&runner_compute_only) as Arc<dyn PeerRunner>,
        FakePeerTranscodeRunner::new_arc(),
        Arc::new(UnreachablePublicTransport),
        &clock,
    );
    let (rt_vk_video, db_vk_video) = build_transcode_runtime(
        "worker-vk-video",
        Arc::clone(&runner_vk_video) as Arc<dyn PeerRunner>,
        FakePeerTranscodeRunner::new_arc(),
        Arc::new(UnreachablePublicTransport),
        &clock,
    );
    let (rt_ctrl, db_ctrl) = build_transcode_runtime(
        "jellyfin-main",
        Arc::clone(&runner_ctrl) as Arc<dyn PeerRunner>,
        FakePeerTranscodeRunner::new_arc_jellyfin_enabled_for_current_uid(),
        Arc::new(RouterPublicTransport {
            target_runtime: Arc::clone(&rt_compute_only),
            client_ip: SocketAddr::from(([198, 51, 100, 29], 45029)),
        }),
        &clock,
    );

    let (ctrl_compute_only_id, compute_only_ctrl_id, _) = pair_two_test_runtimes(
        &rt_ctrl,
        &rt_compute_only,
        ip_ctrl,
        ip_compute_only,
        "worker-compute-only",
    )
    .await;
    let now_str = clock.now().to_rfc3339();
    let mut write_access = AccessMap::none();
    write_access.transcoding = af_db::peers::AccessLevel::Write;
    install_transcode_grant_pair(
        &db_ctrl,
        &runner_ctrl,
        &ctrl_compute_only_id,
        &db_compute_only,
        &compute_only_ctrl_id,
        "jellyfin-main",
        write_access,
        &now_str,
    );
    let (ctrl_vk_video_id, _) = wire_extra_transcode_worker(
        &rt_ctrl,
        &db_ctrl,
        &runner_ctrl,
        ip_ctrl,
        233,
        &rt_vk_video,
        &db_vk_video,
        ip_vk_video,
        235,
        "worker-vk-video",
        &now_str,
    )
    .await;

    let local_caps = sample_caps(
        Some("8.1.3-2-trixie"),
        Some("8.1.3-Jellyfin"),
        &["libx264", "h264_vaapi"],
        &[("/dev/dri/renderD128", "0x8086", "intel")],
    );
    let mut compute_only_caps = sample_caps(
        Some("8.1.3-2-trixie"),
        Some("8.1.3-Jellyfin"),
        &["libx264", "h264_vaapi", "h264_vulkan"],
        &[("/dev/dri/renderD128", "0x1002", "amd")],
    );
    compute_only_caps.hw_decoders = vec!["h264".into(), "hevc".into(), "av1".into()];
    compute_only_caps.hw_encoders_verified = true;
    compute_only_caps.vulkan_compute = Some(true);
    compute_only_caps.vulkan_device = Some("AMD Radeon Graphics".to_string());
    compute_only_caps.vulkan_video = Some(false);

    let mut vk_video_caps = sample_caps(
        Some("8.1.3-2-trixie"),
        Some("8.1.3-Jellyfin"),
        &["libx264", "h264_vaapi", "h264_vulkan", "hevc_vulkan"],
        &[("/dev/dri/renderD128", "0x1002", "amd")],
    );
    vk_video_caps.hw_decoders = vec!["h264".into(), "hevc".into()];
    vk_video_caps.hw_encoders_verified = true;
    vk_video_caps.vulkan_compute = Some(true);
    vk_video_caps.vulkan_device = Some("AMD Radeon RX Graphics".to_string());
    vk_video_caps.vulkan_video = Some(true);
    vk_video_caps.vulkan_video_decode_codecs = vec!["h264".into(), "av1".into()];
    vk_video_caps.vulkan_video_encode_codecs = vec!["h264".into()];

    let co_sock = make_socket_subdir(&tmp.path, "co").join("w.sock");
    let vv_sock = make_socket_subdir(&tmp.path, "vv").join("w.sock");
    let (co_stop, co_task) = spawn_real_worker_with_vulkan_config(
        co_sock.clone(),
        fake_ffmpeg.clone(),
        4,
        af_transcode::BackendAdaptMode::Off,
        Some(vec![af_hardware::RenderNode {
            path: PathBuf::from("/dev/dri/renderD128"),
            vendor_id: Some("0x1002".to_string()),
        }]),
        true,
        false,
        Some(compute_only_caps.clone()),
    );
    let (vv_stop, vv_task) = spawn_real_worker_with_vulkan_config(
        vv_sock.clone(),
        fake_ffmpeg.clone(),
        4,
        af_transcode::BackendAdaptMode::Off,
        Some(vec![af_hardware::RenderNode {
            path: PathBuf::from("/dev/dri/renderD128"),
            vendor_id: Some("0x1002".to_string()),
        }]),
        true,
        true,
        Some(vk_video_caps.clone()),
    );
    rt_compute_only
        .transcode_state
        .set_worker_socket_override(co_sock);
    rt_vk_video
        .transcode_state
        .set_worker_socket_override(vv_sock);

    rt_ctrl
        .transcode_state
        .set_local_capabilities_override(Some(local_caps));
    rt_ctrl
        .transcode_state
        .record_remote_capabilities(&ctrl_compute_only_id, compute_only_caps);
    rt_ctrl
        .transcode_state
        .record_remote_capabilities(&ctrl_vk_video_id, vk_video_caps.clone());

    {
        let conn = db_ctrl.lock().unwrap();
        // Start with only worker-compute-only enabled (worker-vk-video disabled).
        db_peers::upsert_transcode_worker(
            &conn,
            &af_db::peers::TranscodeWorker {
                link_id: ctrl_compute_only_id.clone(),
                enabled: true,
                weight: 100,
                max_jobs: 4,
                ffmpeg_version: Some("8.1.3-Jellyfin".to_string()),
                encoders: Some(r#"["libx264","h264_vaapi","h264_vulkan"]"#.to_string()),
                render_node: Some("/dev/dri/renderD128".to_string()),
                parity_ok: true,
                parity_error: None,
            },
        )
        .unwrap();
        db_peers::upsert_transcode_worker(
            &conn,
            &af_db::peers::TranscodeWorker {
                link_id: ctrl_vk_video_id.clone(),
                enabled: false,
                weight: 10,
                max_jobs: 4,
                ffmpeg_version: Some("8.1.3-Jellyfin".to_string()),
                encoders: Some(
                    r#"["libx264","h264_vaapi","h264_vulkan","hevc_vulkan"]"#.to_string(),
                ),
                render_node: Some("/dev/dri/renderD128".to_string()),
                parity_ok: true,
                parity_error: None,
            },
        )
        .unwrap();
    }

    let disp_sock = make_socket_subdir(&tmp.path, "dp").join("d.sock");
    rt_ctrl
        .transcode_state
        .set_dispatcher_socket_override(disp_sock.clone());
    ensure_dispatcher_started(&rt_ctrl).await.unwrap();

    let shim_cfg = ShimConfig {
        real_ffmpeg: fake_ffmpeg,
        dispatcher_socket: disp_sock,
        handshake_timeout: Duration::from_secs(2),
        frame_write_timeout: Duration::from_secs(5),
    };

    let vk_decode_args: Vec<String> = vec![
        "-init_hw_device".into(),
        "vulkan=vk".into(),
        "-hwaccel".into(),
        "vulkan".into(),
        "-hwaccel_output_format".into(),
        "vulkan".into(),
        "-c:v".into(),
        "av1".into(),
        "-i".into(),
        "av1.mkv".into(),
        "-c:v".into(),
        "libx264".into(),
        "/var/cache/jellyfin/transcodes/out.mkv".into(),
    ];
    let vk_encode_args: Vec<String> = vec![
        "-init_hw_device".into(),
        "vulkan=vk".into(),
        "-i".into(),
        "movie.mkv".into(),
        "-c:v".into(),
        "h264_vulkan".into(),
        "/var/cache/jellyfin/transcodes/out.mkv".into(),
    ];
    let vk_both_args: Vec<String> = vec![
        "-init_hw_device".into(),
        "vulkan=vk".into(),
        "-hwaccel".into(),
        "vulkan".into(),
        "-hwaccel_output_format".into(),
        "vulkan".into(),
        "-c:v".into(),
        "av1".into(),
        "-i".into(),
        "av1.mkv".into(),
        "-c:v".into(),
        "h264_vulkan".into(),
        "/var/cache/jellyfin/transcodes/out.mkv".into(),
    ];

    // 1. With only worker-compute-only (vulkan_compute=true, vulkan_video=false), both Vulkan
    //    Video decode and encode jobs are rejected and fall back locally.
    for args in [&vk_decode_args, &vk_encode_args, &vk_both_args] {
        clock.advance(1);
        let stdin_fd = make_stdin_pipe(b"");
        let mut out = Vec::new();
        let mut err = Vec::new();
        let dec =
            run_shim_protocol(args, &shim_cfg, stdin_fd.as_raw_fd(), &mut out, &mut err).await;
        assert_eq!(
            dec,
            ShimDecision::ExecLocal {
                reason: LocalFallbackReason::DispatcherRunLocal
            },
            "vulkan_compute=true + vulkan_video=false worker must reject Vulkan Video job"
        );
    }
    assert!(
        !audit_actions_list(&db_compute_only).contains(&"peer_transcode_job_started".to_string()),
        "worker-compute-only must never be dispatched Vulkan Video jobs"
    );

    // 2. Enable worker-vk-video (vulkan_video=true, decode=[h264, av1], encode=[h264], encoders has h264_vulkan).
    //    All three matching Vulkan Video jobs must route to worker-vk-video, skipping worker-compute-only (weight=100).
    db_ctrl
        .lock()
        .unwrap()
        .execute(
            "UPDATE transcode_workers SET enabled = 1 WHERE link_id = ?1",
            rusqlite::params![ctrl_vk_video_id],
        )
        .unwrap();
    let mut job_total = 3usize;
    for args in [&vk_decode_args, &vk_encode_args, &vk_both_args] {
        clock.advance(1);
        job_total += 1;
        let stdin_fd = make_stdin_pipe(b"");
        let mut out = Vec::new();
        let mut err = Vec::new();
        let dec =
            run_shim_protocol(args, &shim_cfg, stdin_fd.as_raw_fd(), &mut out, &mut err).await;
        assert_eq!(dec, ShimDecision::RemoteExited(0));
        let jobs = wait_for_job_count(&db_ctrl, job_total).await;
        assert_eq!(
            jobs[0].link_id.as_deref(),
            Some(ctrl_vk_video_id.as_str()),
            "matching Vulkan Video job must select worker-vk-video"
        );
    }
    assert!(
        !audit_actions_list(&db_compute_only).contains(&"peer_transcode_job_started".to_string()),
        "worker-compute-only must remain untouched when worker-vk-video handles Vulkan Video jobs"
    );

    // 3. Unmatched Vulkan Video decode codec (hevc) or encode codec (hevc_vulkan) must be rejected.
    let vk_unmatched_decode: Vec<String> = vec![
        "-init_hw_device".into(),
        "vulkan=vk".into(),
        "-hwaccel".into(),
        "vulkan".into(),
        "-c:v".into(),
        "hevc".into(),
        "-i".into(),
        "hevc.mkv".into(),
        "-c:v".into(),
        "libx264".into(),
        "/var/cache/jellyfin/transcodes/out.mkv".into(),
    ];
    let vk_unmatched_encode: Vec<String> = vec![
        "-init_hw_device".into(),
        "vulkan=vk".into(),
        "-i".into(),
        "movie.mkv".into(),
        "-c:v".into(),
        "hevc_vulkan".into(),
        "/var/cache/jellyfin/transcodes/out.mkv".into(),
    ];
    for args in [&vk_unmatched_decode, &vk_unmatched_encode] {
        clock.advance(1);
        let stdin_fd = make_stdin_pipe(b"");
        let mut out = Vec::new();
        let mut err = Vec::new();
        let dec =
            run_shim_protocol(args, &shim_cfg, stdin_fd.as_raw_fd(), &mut out, &mut err).await;
        assert_eq!(
            dec,
            ShimDecision::ExecLocal {
                reason: LocalFallbackReason::DispatcherRunLocal
            },
            "unmatched Vulkan Video decode/encode codec must be rejected"
        );
    }

    // 4. Removing h264_vulkan from worker-vk-video's encoders rejects -c:v h264_vulkan even when
    //    vulkan_video=true and vulkan_video_encode_codecs=["h264"].
    let mut missing_enc_caps = vk_video_caps;
    missing_enc_caps.encoders = vec!["libx264".into(), "h264_vaapi".into()];
    rt_ctrl
        .transcode_state
        .record_remote_capabilities(&ctrl_vk_video_id, missing_enc_caps);
    clock.advance(1);
    {
        let stdin_fd = make_stdin_pipe(b"");
        let mut out = Vec::new();
        let mut err = Vec::new();
        let dec = run_shim_protocol(
            &vk_encode_args,
            &shim_cfg,
            stdin_fd.as_raw_fd(),
            &mut out,
            &mut err,
        )
        .await;
        assert_eq!(
            dec,
            ShimDecision::ExecLocal {
                reason: LocalFallbackReason::DispatcherRunLocal
            },
            "h264_vulkan job must be rejected when worker encoders omit h264_vulkan"
        );
    }

    stop_dispatcher(&rt_ctrl).await;
    let _ = co_stop.send(true);
    let _ = vv_stop.send(true);
    let _ = co_task.await;
    let _ = vv_task.await;
    rt_ctrl.shutdown_all().await;
    rt_compute_only.shutdown_all().await;
    rt_vk_video.shutdown_all().await;
}

#[tokio::test]
async fn reconcile_dispatcher_defers_jellyfin_restart_while_busy_then_restarts_when_idle() {
    let ips = next_transcode_loopback_ips(2);
    let (ip_a, ip_b) = (ips[0], ips[1]);
    let clock = TestClock::new(1_801_060_000);
    let tmp = ShortTempDir::new("jf-idle-reconcile");

    let runner_a = FakePeerRunner::new(fixture_wg_pubkey(220), ip_a, 51821);
    let runner_b = FakePeerRunner::new(fixture_wg_pubkey(221), ip_b, 51821);
    let tc_runner_a = FakePeerTranscodeRunner::new_arc();
    let (rt_b, _db_b) = build_transcode_runtime(
        "gpu-worker",
        Arc::clone(&runner_b) as Arc<dyn PeerRunner>,
        FakePeerTranscodeRunner::new_arc(),
        Arc::new(UnreachablePublicTransport),
        &clock,
    );
    let (rt_a, _db_a) = build_transcode_runtime(
        "controller",
        Arc::clone(&runner_a) as Arc<dyn PeerRunner>,
        Arc::clone(&tc_runner_a),
        Arc::new(RouterPublicTransport {
            target_runtime: Arc::clone(&rt_b),
            client_ip: SocketAddr::from(([198, 51, 100, 34], 45034)),
        }),
        &clock,
    );
    let _ = pair_two_test_runtimes(&rt_a, &rt_b, ip_a, ip_b, "gpu-worker").await;

    let jf_probe = FakeJellyfinProbe::new(JellyfinFfmpegProbeOutcome::Reported(
        "/usr/lib/jellyfin-ffmpeg/ffmpeg".to_string(),
    ));
    jf_probe.set_playback_status(JellyfinPlaybackStatus::Busy(1));
    rt_a.transcode_state
        .set_jellyfin_probe(Arc::clone(&jf_probe) as Arc<dyn JellyfinFfmpegProbe>);
    rt_a.transcode_state
        .set_dispatcher_socket_override(tmp.path.join("disp.sock"));
    rt_a.transcode_state
        .set_local_capabilities_override(Some(sample_caps(
            Some("8.1.3-2-trixie"),
            Some("8.1.3-Jellyfin"),
            &["libx264"],
            &[],
        )));

    {
        let mut st = tc_runner_a.state.lock().unwrap();
        st.shim_installed = true;
        st.dropin_enabled = true;
        st.jellyfin_running_ffmpeg = Some("/usr/lib/jellyfin-ffmpeg/ffmpeg".to_string());
        st.transcode_env_path = Some("/etc/aetherflow-transcode/transcode.env".to_string());
        st.jellyfin_restart_required = true;
    }

    // 1. GET /transcode exposes the new diagnostic fields.
    let (st, cfg_body) = call_admin(&rt_a, Method::GET, "/transcode", None).await;
    assert_eq!(st, StatusCode::OK, "{cfg_body}");
    assert_eq!(
        cfg_body["transcode_env_path"],
        "/etc/aetherflow-transcode/transcode.env"
    );
    assert!(cfg_body["transcode_env_access_issue"].is_null());
    assert_eq!(cfg_body["jellyfin_restart_required"], true);

    // 2. First reconcile starts dispatcher and sees Busy(1) -> defers restart without calling runner.
    reconcile_dispatcher_if_configured(&rt_a).await;
    assert!(rt_a.transcode_state.is_dispatcher_active().await);
    assert_eq!(tc_runner_a.count_action("restart_app_if_idle"), 0);

    // 3. Even while active, if runner sees an active ffmpeg child it defers cleanly.
    jf_probe.set_playback_status(JellyfinPlaybackStatus::Idle);
    tc_runner_a
        .state
        .lock()
        .unwrap()
        .restart_if_idle_deferred_detail = Some(
        "Deferred jellyfin.service restart because an active ffmpeg child process is running"
            .to_string(),
    );
    reconcile_dispatcher_if_configured(&rt_a).await;
    assert_eq!(tc_runner_a.count_action("restart_app_if_idle"), 1);

    // 4. Next tick with no child processes succeeds once, then further ticks are no-op fast paths.
    tc_runner_a
        .state
        .lock()
        .unwrap()
        .restart_if_idle_deferred_detail = None;
    let inspects_before = tc_runner_a.count_action("inspect_all_apps");
    reconcile_dispatcher_if_configured(&rt_a).await;
    assert_eq!(tc_runner_a.count_action("restart_app_if_idle"), 2);
    reconcile_dispatcher_if_configured(&rt_a).await;
    assert_eq!(tc_runner_a.count_action("restart_app_if_idle"), 2);
    assert_eq!(
        tc_runner_a.count_action("inspect_all_apps"),
        inspects_before
    );

    stop_dispatcher(&rt_a).await;

    // 5. Unknown playback status fails closed without triggering RestartJellyfinIfIdle or looping.
    tc_runner_a.state.lock().unwrap().jellyfin_restart_required = true;
    // Reset attempt flag via fresh runtime behavior check? Wait: use another runtime or reset via disable/enable mock?
    // Build a clean runtime for Unknown test so initial state is fresh without calling internals.
    rt_a.shutdown_all().await;
    rt_b.shutdown_all().await;

    let ips2 = next_transcode_loopback_ips(2);
    let tc_runner_u = FakePeerTranscodeRunner::new_arc();
    {
        let mut st = tc_runner_u.state.lock().unwrap();
        st.shim_installed = true;
        st.dropin_enabled = true;
        st.jellyfin_running_ffmpeg = Some("/usr/lib/jellyfin-ffmpeg/ffmpeg".to_string());
        st.jellyfin_restart_required = true;
    }
    let (rt_u_peer, _db_u_peer) = build_transcode_runtime(
        "gpu-worker-2",
        FakePeerRunner::new(fixture_wg_pubkey(222), ips2[1], 51821),
        FakePeerTranscodeRunner::new_arc(),
        Arc::new(UnreachablePublicTransport),
        &clock,
    );
    let (rt_u, _db_u) = build_transcode_runtime(
        "controller-2",
        FakePeerRunner::new(fixture_wg_pubkey(223), ips2[0], 51821),
        Arc::clone(&tc_runner_u),
        Arc::new(RouterPublicTransport {
            target_runtime: Arc::clone(&rt_u_peer),
            client_ip: SocketAddr::from(([198, 51, 100, 35], 45035)),
        }),
        &clock,
    );
    let _ = pair_two_test_runtimes(&rt_u, &rt_u_peer, ips2[0], ips2[1], "gpu-worker-2").await;
    let unknown_probe =
        FakeJellyfinProbe::new(JellyfinFfmpegProbeOutcome::NotConfiguredOrUnreachable);
    rt_u.transcode_state
        .set_jellyfin_probe(unknown_probe as Arc<dyn JellyfinFfmpegProbe>);
    rt_u.transcode_state
        .set_dispatcher_socket_override(tmp.path.join("disp-u.sock"));
    rt_u.transcode_state
        .set_local_capabilities_override(Some(sample_caps(
            Some("8.1.3-2-trixie"),
            Some("8.1.3-Jellyfin"),
            &["libx264"],
            &[],
        )));

    reconcile_dispatcher_if_configured(&rt_u).await;
    assert_eq!(tc_runner_u.count_action("restart_app_if_idle"), 0);
    let inspects_u = tc_runner_u.count_action("inspect_all_apps");
    reconcile_dispatcher_if_configured(&rt_u).await;
    assert_eq!(tc_runner_u.count_action("restart_app_if_idle"), 0);
    assert_eq!(tc_runner_u.count_action("inspect_all_apps"), inspects_u);

    stop_dispatcher(&rt_u).await;
    rt_u.shutdown_all().await;
    rt_u_peer.shutdown_all().await;
}

// ─────────────────────────────────────────────────────────────────────────────
// 22. Multi-App Transcode (Issue #27): Allowlist, Force-Local Rules,
//     Dispatcher Activation, SO_PEERCRED Attribution, Per-App Exports & API
// ─────────────────────────────────────────────────────────────────────────────

#[test]
fn worker_transcode_path_allowlist_multiapp_and_symlink_escape() {
    let tmp = ShortTempDir::new("wl");
    let real_silo_cache = tmp.path.join("silo-cache");
    let real_silo_tc = real_silo_cache.join("transcode");
    let outside_dir = tmp.path.join("outside-target");
    fs::create_dir_all(&real_silo_tc).unwrap();
    fs::create_dir_all(&outside_dir).unwrap();

    // Leaf symlink inside inspected app cache root escaping to `outside_dir`.
    let leaf_escape = real_silo_cache.join("escape-leaf");
    std::os::unix::fs::symlink(&outside_dir, &leaf_escape).unwrap();

    // Parent symlink escaping to `outside_dir`, with a non-existent child underneath.
    let parent_symlink = tmp.path.join("symlink-cache-root");
    std::os::unix::fs::symlink(&outside_dir, &parent_symlink).unwrap();
    let child_under_parent_symlink = parent_symlink.join("transcode");

    let mut jf_paths = TranscodeAppPaths {
        app: TranscodeAppId::Jellyfin,
        installed: true,
        service_active: true,
        transcoding_temp_path: DEFAULT_JELLYFIN_TRANSCODE_DIR.to_string(),
        tmp_dir: DEFAULT_JELLYFIN_TMP_DIR.to_string(),
        cache_dir: DEFAULT_JELLYFIN_CACHE_DIR.to_string(),
        shim_path: DEFAULT_TRANSCODE_SHIM_PATH.to_string(),
        shim_installed: true,
        dropin_enabled: true,
        worker_unit_installed: true,
        worker_unit_active: true,
        uid: Some(110),
        gid: Some(115),
        running_ffmpeg: None,
        shim_access_issue: None,
        transcode_env_path: None,
        transcode_env_access_issue: None,
        restart_required: false,
    };
    let silo_paths = TranscodeAppPaths {
        app: TranscodeAppId::Silo,
        installed: true,
        service_active: true,
        transcoding_temp_path: real_silo_tc.to_string_lossy().into_owned(),
        tmp_dir: leaf_escape.to_string_lossy().into_owned(),
        cache_dir: real_silo_cache.to_string_lossy().into_owned(),
        shim_path: DEFAULT_TRANSCODE_SHIM_PATH.to_string(),
        shim_installed: true,
        dropin_enabled: true,
        worker_unit_installed: true,
        worker_unit_active: true,
        uid: Some(120),
        gid: Some(125),
        running_ffmpeg: None,
        shim_access_issue: None,
        transcode_env_path: None,
        transcode_env_access_issue: None,
        restart_required: false,
    };
    jf_paths.cache_dir = DEFAULT_JELLYFIN_CACHE_DIR.to_string();
    let inspection = TranscodeAppsInspection {
        apps: vec![jf_paths, silo_paths],
    };

    // Registered Jellyfin and Silo canonical roots + direct children are allowed.
    for ok_path in [
        "/var/cache/jellyfin",
        "/var/cache/jellyfin/transcodes",
        "/var/cache/jellyfin/af-tmp",
        "/var/cache/jellyfin/custom-sub",
        "/var/cache/silo",
        "/var/cache/silo/transcode",
        "/var/cache/silo/af-tmp",
        "/var/cache/silo/custom-sub",
        real_silo_tc.to_str().unwrap(),
    ] {
        assert_eq!(
            validate_worker_transcode_path_allowed(ok_path, &inspection),
            Ok(ok_path.to_string()),
            "expected allowlist to accept '{ok_path}'"
        );
    }

    // Sibling prefix attacks, /var/lib/silo, deep uninspected subpaths, `..`, and system paths fail.
    for bad_path in [
        "/var/cache/silox",
        "/var/cache/silox/transcode",
        "/var/lib/silo",
        "/var/lib/silo/downloads",
        "/var/cache/silo/transcode/nested",
        "/var/cache/silo/../etc",
        "/var/cache/jellyfin2/transcodes",
        "/etc/passwd",
        "/tmp/untrusted",
    ] {
        assert!(
            validate_worker_transcode_path_allowed(bad_path, &inspection).is_err(),
            "expected allowlist to reject '{bad_path}'"
        );
    }

    // Leaf symlink escape (even when registered as an inspected tmp_dir) MUST be rejected.
    let leaf_err =
        validate_worker_transcode_path_allowed(leaf_escape.to_str().unwrap(), &inspection)
            .expect_err("leaf symlink escape must be rejected");
    assert!(
        leaf_err.contains("symlink"),
        "expected symlink error, got: {leaf_err}"
    );

    // Parent symlink escape (even when leaf child does not exist yet) MUST be rejected.
    let parent_escape_inspection = TranscodeAppsInspection {
        apps: vec![TranscodeAppPaths {
            app: TranscodeAppId::Silo,
            installed: true,
            service_active: true,
            transcoding_temp_path: child_under_parent_symlink.to_string_lossy().into_owned(),
            tmp_dir: "/var/cache/silo/af-tmp".to_string(),
            cache_dir: parent_symlink.to_string_lossy().into_owned(),
            shim_path: DEFAULT_TRANSCODE_SHIM_PATH.to_string(),
            shim_installed: true,
            dropin_enabled: true,
            worker_unit_installed: true,
            worker_unit_active: true,
            uid: Some(120),
            gid: Some(125),
            running_ffmpeg: None,
            shim_access_issue: None,
            transcode_env_path: None,
            transcode_env_access_issue: None,
            restart_required: false,
        }],
    };
    let parent_err = validate_worker_transcode_path_allowed(
        child_under_parent_symlink.to_str().unwrap(),
        &parent_escape_inspection,
    )
    .expect_err("parent symlink escape must be rejected");
    assert!(
        parent_err.contains("symlink"),
        "expected symlink error, got: {parent_err}"
    );
}

#[test]
fn dispatcher_force_local_rules_cover_silo_argv_shapes() {
    use af_transcode::{dispatcher_force_local_reason, is_probe};

    let silo_roots = [
        "/var/cache/silo/transcode",
        "/var/cache/silo/af-tmp",
        "/var/cache/silo",
    ];
    let silo_cwd = "/var/lib/silo";

    // 1. PrepareFile writing outside exported roots (/var/lib/silo/downloads/*.part) -> force local.
    let prepare_file = [
        "-nostdin",
        "-hide_banner",
        "-loglevel",
        "error",
        "-progress",
        "pipe:1",
        "-nostats",
        "-i",
        "/srv/media/movie.mkv",
        "-c:v",
        "h264_vaapi",
        "-movflags",
        "+faststart",
        "-f",
        "mp4",
        "-y",
        "/var/lib/silo/downloads/dl-123.part",
    ];
    assert!(
        dispatcher_force_local_reason(&prepare_file, silo_cwd, &silo_roots)
            .is_some_and(|r| r.contains("/var/lib/silo/downloads/dl-123.part"))
    );

    // 1b. Relative output under non-exported cwd (/var/lib/silo) -> force local; under exported cwd -> allowed.
    let relative_out = [
        "-i",
        "/srv/media/movie.mkv",
        "-c:v",
        "libx264",
        "relative-out.mp4",
    ];
    assert!(
        dispatcher_force_local_reason(&relative_out, silo_cwd, &silo_roots)
            .is_some_and(|r| r.contains("/var/lib/silo/relative-out.mp4"))
    );
    assert_eq!(
        dispatcher_force_local_reason(
            &relative_out,
            "/var/cache/silo/transcode/sess-1",
            &silo_roots
        ),
        None
    );

    // 2. Sibling prefix path outside /var/cache/silo -> force local.
    let silox_out = [
        "-i",
        "/srv/media/movie.mkv",
        "-c:v",
        "libx264",
        "-hls_segment_filename",
        "/var/cache/silox/transcode/seg_%05d.ts",
        "/var/cache/silox/transcode/stream.m3u8",
    ];
    assert!(
        dispatcher_force_local_reason(&silox_out, silo_cwd, &silo_roots)
            .is_some_and(|r| r.contains("/var/cache/silox/"))
    );

    // 3. Progressive HTTP remux writing stream-copied video to pipe:1 -> force local.
    let remux_copy = [
        "-nostdin",
        "-hide_banner",
        "-loglevel",
        "error",
        "-i",
        "/srv/media/movie.mkv",
        "-c:v",
        "copy",
        "-c:a",
        "aac",
        "-aac_coder",
        "fast",
        "-f",
        "mp4",
        "-frag_duration",
        "500000",
        "pipe:1",
    ];
    assert!(dispatcher_force_local_reason(&remux_copy, silo_cwd, &silo_roots).is_some());

    let remux_all_copy = [
        "-nostdin",
        "-i",
        "/srv/media/movie.mkv",
        "-c",
        "copy",
        "-f",
        "mp4",
        "pipe:1",
    ];
    assert!(dispatcher_force_local_reason(&remux_all_copy, silo_cwd, &silo_roots).is_some());

    // 4. Subtitle extraction to pipe:1 & copy seek anchor to `-` -> force local.
    let sub_stream = [
        "-i",
        "/srv/media/movie.mkv",
        "-map",
        "0:s:0",
        "-c:s",
        "webvtt",
        "-f",
        "webvtt",
        "pipe:1",
    ];
    assert!(dispatcher_force_local_reason(&sub_stream, silo_cwd, &silo_roots).is_some());
    let copy_seek = [
        "-ss",
        "120",
        "-i",
        "/srv/media/movie.mkv",
        "-map",
        "0:V:0",
        "-c:v",
        "copy",
        "-frames:v",
        "1",
        "-f",
        "framecrc",
        "-",
    ];
    assert!(dispatcher_force_local_reason(&copy_seek, silo_cwd, &silo_roots).is_some());

    // 5. `-f null -` stream-copy probe & synthetic `-f lavfi` probe -> force local (probe-like).
    let dovi_probe = [
        "-i",
        "/srv/media/movie.mkv",
        "-t",
        "5",
        "-map",
        "0:v:0",
        "-c:v",
        "copy",
        "-f",
        "null",
        "-",
    ];
    assert!(is_probe(&dovi_probe));
    assert!(dispatcher_force_local_reason(&dovi_probe, silo_cwd, &silo_roots).is_some());
    let lavfi_smoke = [
        "-hide_banner",
        "-f",
        "lavfi",
        "-i",
        "testsrc2=size=128x128:rate=1:duration=1",
        "-c:v",
        "h264_vaapi",
        "-f",
        "null",
        "-",
    ];
    assert!(is_probe(&lavfi_smoke));
    assert!(dispatcher_force_local_reason(&lavfi_smoke, silo_cwd, &silo_roots).is_some());

    // 6. Real offloadable Silo workloads MUST return None!
    let silo_hls_vod = [
        "-hide_banner",
        "-loglevel",
        "error",
        "-i",
        "/srv/media/movie.mkv",
        "-c:v",
        "h264_vaapi",
        "-forced_idr",
        "1",
        "-c:a",
        "aac",
        "-f",
        "hls",
        "-hls_segment_type",
        "fmp4",
        "-hls_segment_options",
        "movflags=+frag_discont",
        "-hls_segment_filename",
        "/var/cache/silo/transcode/sess-1/seg_%05d.m4s",
        "/var/cache/silo/transcode/sess-1/stream.m3u8",
    ];
    assert_eq!(
        dispatcher_force_local_reason(
            &silo_hls_vod,
            "/var/cache/silo/transcode/sess-1",
            &silo_roots
        ),
        None
    );

    let silo_asr = [
        "-i",
        "/srv/media/movie.mkv",
        "-vn",
        "-map",
        "0:a:0",
        "-ac",
        "1",
        "-ar",
        "16000",
        "-c:a",
        "pcm_s16le",
        "-f",
        "segment",
        "-segment_time",
        "600",
        "-segment_list",
        "/var/cache/silo/af-tmp/silo-asr-1/segments.csv",
        "-segment_list_type",
        "csv",
        "-y",
        "/var/cache/silo/af-tmp/silo-asr-1/chunk%05d.wav",
    ];
    assert_eq!(
        dispatcher_force_local_reason(&silo_asr, silo_cwd, &silo_roots),
        None
    );

    let silo_trickplay = [
        "-hide_banner",
        "-nostdin",
        "-skip_frame:v",
        "nokey",
        "-protocol_whitelist",
        "file,pipe",
        "-f",
        "concat",
        "-safe",
        "0",
        "-i",
        "pipe:0",
        "-map",
        "0:V:0",
        "-an",
        "-vf",
        "scale=320:-1",
        "-fps_mode",
        "passthrough",
        "-pix_fmt",
        "yuv420p",
        "-f",
        "rawvideo",
        "pipe:1",
    ];
    assert_eq!(
        dispatcher_force_local_reason(&silo_trickplay, silo_cwd, &silo_roots),
        None
    );

    let silo_chapter_thumb = [
        "-hide_banner",
        "-max_pixels",
        "106250000",
        "-ss",
        "30",
        "-i",
        "/srv/media/movie.mkv",
        "-vf",
        "scale=320:-1",
        "-frames:v",
        "1",
        "-f",
        "image2pipe",
        "-vcodec",
        "mjpeg",
        "-",
    ];
    assert_eq!(
        dispatcher_force_local_reason(&silo_chapter_thumb, silo_cwd, &silo_roots),
        None
    );
}

#[tokio::test]
async fn multiapp_dispatcher_activation_silo_only_and_legacy_fallback() {
    let clock = TestClock::new(1_800_980_000);
    let tmp = ShortTempDir::new("act");
    let ips = next_transcode_loopback_ips(4);

    // Part 1: Silo-only host (Jellyfin uninstalled & disabled, Silo enabled + shim installed)
    // MUST start the dispatcher and reconcile Silo's idle restart cleanly.
    let tc_silo = FakePeerTranscodeRunner::new_arc();
    {
        let mut st = tc_silo.state.lock().unwrap();
        st.jellyfin_installed = false;
        st.jellyfin_uid = None;
        st.jellyfin_gid = None;
        st.dropin_enabled = false;
        st.silo_installed = true;
        st.silo_uid = Some(120);
        st.silo_gid = Some(125);
        st.silo_dropin_enabled = true;
        st.shim_installed = true;
        st.silo_running_ffmpeg = Some("/usr/lib/jellyfin-ffmpeg/ffmpeg".to_string());
        st.silo_restart_required = true;
        st.silo_restart_if_idle_deferred_detail = Some(
            "Deferred af-silo.service restart because an active ffmpeg child process is running"
                .to_string(),
        );
    }
    let (rt_peer1, _) = build_transcode_runtime(
        "worker-silo-act",
        FakePeerRunner::new(fixture_wg_pubkey(240), ips[1], 51821),
        FakePeerTranscodeRunner::new_arc(),
        Arc::new(UnreachablePublicTransport),
        &clock,
    );
    let (rt_silo, _) = build_transcode_runtime(
        "silo-only-ctrl",
        FakePeerRunner::new(fixture_wg_pubkey(241), ips[0], 51821),
        Arc::clone(&tc_silo),
        Arc::new(RouterPublicTransport {
            target_runtime: Arc::clone(&rt_peer1),
            client_ip: SocketAddr::from(([198, 51, 100, 41], 45041)),
        }),
        &clock,
    );
    let _ = pair_two_test_runtimes(&rt_silo, &rt_peer1, ips[0], ips[1], "worker-silo-act").await;
    rt_silo
        .transcode_state
        .set_dispatcher_socket_override(tmp.path.join("silo-disp.sock"));
    rt_silo
        .transcode_state
        .set_local_capabilities_override(Some(sample_caps(
            Some("8.1.3-2-trixie"),
            Some("8.1.3-Jellyfin"),
            &["libx264"],
            &[],
        )));

    reconcile_dispatcher_if_configured(&rt_silo).await;
    assert!(
        rt_silo.transcode_state.is_dispatcher_active().await,
        "Silo-only controller MUST start dispatcher when Silo dropin_enabled && shim_installed"
    );
    assert_eq!(tc_silo.count_action("restart_app_if_idle"), 1);

    // Clear deferral -> next tick completes idle restart of af-silo.service once.
    tc_silo
        .state
        .lock()
        .unwrap()
        .silo_restart_if_idle_deferred_detail = None;
    reconcile_dispatcher_if_configured(&rt_silo).await;
    assert_eq!(tc_silo.count_action("restart_app_if_idle"), 2);
    reconcile_dispatcher_if_configured(&rt_silo).await;
    assert_eq!(tc_silo.count_action("restart_app_if_idle"), 2);

    stop_dispatcher(&rt_silo).await;
    rt_silo.shutdown_all().await;
    rt_peer1.shutdown_all().await;

    // Part 2: Mixed-version self-update window — older af-runner returns unknown-variant error
    // for InspectAllApps -> falls back cleanly to legacy InspectJellyfinPaths and starts dispatcher.
    let tc_legacy = FakePeerTranscodeRunner::new_arc();
    {
        let mut st = tc_legacy.state.lock().unwrap();
        st.legacy_runner_mode = true;
        st.jellyfin_installed = true;
        st.dropin_enabled = true;
        st.shim_installed = true;
    }
    let (rt_peer2, _) = build_transcode_runtime(
        "worker-legacy",
        FakePeerRunner::new(fixture_wg_pubkey(242), ips[3], 51821),
        FakePeerTranscodeRunner::new_arc(),
        Arc::new(UnreachablePublicTransport),
        &clock,
    );
    let (rt_legacy, _) = build_transcode_runtime(
        "legacy-ctrl",
        FakePeerRunner::new(fixture_wg_pubkey(243), ips[2], 51821),
        Arc::clone(&tc_legacy),
        Arc::new(RouterPublicTransport {
            target_runtime: Arc::clone(&rt_peer2),
            client_ip: SocketAddr::from(([198, 51, 100, 42], 45042)),
        }),
        &clock,
    );
    let _ = pair_two_test_runtimes(&rt_legacy, &rt_peer2, ips[2], ips[3], "worker-legacy").await;
    rt_legacy
        .transcode_state
        .set_dispatcher_socket_override(tmp.path.join("legacy-disp.sock"));
    rt_legacy
        .transcode_state
        .set_local_capabilities_override(Some(sample_caps(
            Some("8.1.3-2-trixie"),
            Some("8.1.3-Jellyfin"),
            &["libx264"],
            &[],
        )));

    reconcile_dispatcher_if_configured(&rt_legacy).await;
    assert!(
        rt_legacy.transcode_state.is_dispatcher_active().await,
        "Dispatcher MUST start via legacy InspectJellyfinPaths fallback on unknown-variant error"
    );
    assert_eq!(tc_legacy.count_action("inspect_all_apps"), 1);
    assert_eq!(tc_legacy.count_action("inspect_jellyfin_paths"), 1);

    stop_dispatcher(&rt_legacy).await;
    rt_legacy.shutdown_all().await;
    rt_peer2.shutdown_all().await;
}

#[tokio::test]
async fn so_peercred_attribution_force_local_and_source_app_persistence() {
    let ips = next_transcode_loopback_ips(2);
    let (ip_a, ip_b) = (ips[0], ips[1]);
    let clock = TestClock::new(1_800_985_000);
    let tmp = ShortTempDir::new("cred");
    let _shim_env = ScopedShimProcessEnv::enter(&tmp.path).await;
    let fake_ffmpeg = write_fake_ffmpeg_script(&tmp.path, "ffmpeg", standard_fake_ffmpeg_body());

    let tc_runner_a = FakePeerTranscodeRunner::new_arc();
    {
        let mut st = tc_runner_a.state.lock().unwrap();
        st.jellyfin_installed = true;
        st.dropin_enabled = true;
        st.jellyfin_uid = Some(110);
        st.jellyfin_gid = Some(115);
        st.silo_installed = true;
        st.silo_dropin_enabled = true;
        st.silo_uid = Some(120);
        st.silo_gid = Some(125);
        st.shim_installed = true;
    }

    let runner_a = FakePeerRunner::new(fixture_wg_pubkey(244), ip_a, 51821);
    let runner_b = FakePeerRunner::new(fixture_wg_pubkey(245), ip_b, 51821);
    let (rt_b, db_b) = build_transcode_runtime(
        "gpu-worker",
        Arc::clone(&runner_b) as Arc<dyn PeerRunner>,
        FakePeerTranscodeRunner::new_arc(),
        Arc::new(UnreachablePublicTransport),
        &clock,
    );
    let (rt_a, db_a) = build_transcode_runtime(
        "multiapp-ctrl",
        Arc::clone(&runner_a) as Arc<dyn PeerRunner>,
        Arc::clone(&tc_runner_a),
        Arc::new(RouterPublicTransport {
            target_runtime: Arc::clone(&rt_b),
            client_ip: SocketAddr::from(([198, 51, 100, 44], 45044)),
        }),
        &clock,
    );

    let (a_link_id, b_link_id, _) =
        pair_two_test_runtimes(&rt_a, &rt_b, ip_a, ip_b, "gpu-worker").await;
    let mut write_access = AccessMap::none();
    write_access.transcoding = af_db::peers::AccessLevel::Write;
    install_transcode_grant_pair(
        &db_a,
        &runner_a,
        &a_link_id,
        &db_b,
        &b_link_id,
        "multiapp-ctrl",
        write_access,
        &clock.now().to_rfc3339(),
    );

    let worker_sock = tmp.path.join("w.sock");
    let (w_stop, w_task) = spawn_real_worker(worker_sock.clone(), fake_ffmpeg.clone(), 4);
    rt_b.transcode_state.set_worker_socket_override(worker_sock);

    let caps = sample_caps(
        Some("8.1.3-2-trixie"),
        Some("8.1.3-Jellyfin"),
        &["libx264"],
        &[],
    );
    rt_a.transcode_state
        .set_local_capabilities_override(Some(caps.clone()));
    rt_a.transcode_state
        .record_remote_capabilities(&a_link_id, caps);
    db_peers::upsert_transcode_worker(
        &db_a.lock().unwrap(),
        &af_db::peers::TranscodeWorker {
            link_id: a_link_id.clone(),
            enabled: true,
            weight: 1,
            max_jobs: 4,
            ffmpeg_version: Some("8.1.3-Jellyfin".to_string()),
            encoders: Some(r#"["libx264"]"#.to_string()),
            render_node: None,
            parity_ok: true,
            parity_error: None,
        },
    )
    .unwrap();

    let disp_sock = tmp.path.join("d.sock");
    rt_a.transcode_state
        .set_dispatcher_socket_override(disp_sock.clone());
    ensure_dispatcher_started(&rt_a).await.unwrap();

    let shim_cfg = ShimConfig {
        real_ffmpeg: fake_ffmpeg,
        dispatcher_socket: disp_sock,
        handshake_timeout: Duration::from_secs(2),
        frame_write_timeout: Duration::from_secs(5),
    };

    // 1. Jellyfin peer UID (110) -> remote dispatch + `source_app = "jellyfin"`.
    rt_a.transcode_state.set_peer_uid_override(Some(110));
    {
        let stdin_fd = make_stdin_pipe(b"");
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let dec = run_shim_protocol(
            &[
                "-i".into(),
                "/srv/media/movie.mkv".into(),
                "-c:v".into(),
                "libx264".into(),
                "/var/cache/jellyfin/transcodes/out.mkv".into(),
            ],
            &shim_cfg,
            stdin_fd.as_raw_fd(),
            &mut out,
            &mut err,
        )
        .await;
        assert_eq!(dec, ShimDecision::RemoteExited(0));
    }
    let jobs = wait_for_job_count(&db_a, 1).await;
    assert_eq!(jobs[0].source_app.as_deref(), Some("jellyfin"));
    assert!(!jobs[0].ran_locally);

    // 2. Silo peer UID (120) with exported HLS output -> remote dispatch + `source_app = "silo"`.
    clock.advance(5);
    rt_a.transcode_state.set_peer_uid_override(Some(120));
    {
        let stdin_fd = make_stdin_pipe(b"");
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let dec = run_shim_protocol(
            &[
                "-i".into(),
                "/srv/media/movie.mkv".into(),
                "-c:v".into(),
                "libx264".into(),
                "-hls_segment_filename".into(),
                "/var/cache/silo/transcode/s1/seg_%05d.m4s".into(),
                "/var/cache/silo/transcode/s1/stream.m3u8".into(),
            ],
            &shim_cfg,
            stdin_fd.as_raw_fd(),
            &mut out,
            &mut err,
        )
        .await;
        assert_eq!(dec, ShimDecision::RemoteExited(0));
    }
    let jobs = wait_for_job_count(&db_a, 2).await;
    assert_eq!(jobs[0].source_app.as_deref(), Some("silo"));
    assert!(!jobs[0].ran_locally);

    // 3. Silo PrepareFile writing outside exported roots -> Frame::RunLocal + `source_app = "silo"`.
    clock.advance(5);
    {
        let stdin_fd = make_stdin_pipe(b"");
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let dec = run_shim_protocol(
            &[
                "-i".into(),
                "/srv/media/movie.mkv".into(),
                "-c:v".into(),
                "libx264".into(),
                "-y".into(),
                "/var/lib/silo/downloads/job-42.part".into(),
            ],
            &shim_cfg,
            stdin_fd.as_raw_fd(),
            &mut out,
            &mut err,
        )
        .await;
        assert_eq!(
            dec,
            ShimDecision::ExecLocal {
                reason: LocalFallbackReason::DispatcherRunLocal
            }
        );
    }
    let jobs = wait_for_job_count(&db_a, 3).await;
    assert_eq!(jobs[0].source_app.as_deref(), Some("silo"));
    assert!(jobs[0].ran_locally);

    // 4. Silo progressive stream-copy remux to pipe:1 -> Frame::RunLocal + `source_app = "silo"`.
    clock.advance(5);
    {
        let stdin_fd = make_stdin_pipe(b"");
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let dec = run_shim_protocol(
            &[
                "-i".into(),
                "/srv/media/movie.mkv".into(),
                "-c:v".into(),
                "copy".into(),
                "-c:a".into(),
                "aac".into(),
                "-f".into(),
                "mp4".into(),
                "pipe:1".into(),
            ],
            &shim_cfg,
            stdin_fd.as_raw_fd(),
            &mut out,
            &mut err,
        )
        .await;
        assert_eq!(
            dec,
            ShimDecision::ExecLocal {
                reason: LocalFallbackReason::DispatcherRunLocal
            }
        );
    }
    let jobs = wait_for_job_count(&db_a, 4).await;
    assert_eq!(jobs[0].source_app.as_deref(), Some("silo"));
    assert!(jobs[0].ran_locally);

    // 5. Silo `-f null -` probe & `-f lavfi` synthetic probe -> Frame::RunLocal with ZERO new rows.
    for probe_args in [
        vec![
            "-i".to_string(),
            "/srv/media/movie.mkv".to_string(),
            "-c:v".to_string(),
            "copy".to_string(),
            "-f".to_string(),
            "null".to_string(),
            "-".to_string(),
        ],
        vec![
            "-f".to_string(),
            "lavfi".to_string(),
            "-i".to_string(),
            "testsrc2=size=64x64:rate=1:duration=1".to_string(),
            "-c:v".to_string(),
            "libx264".to_string(),
            "-f".to_string(),
            "null".to_string(),
            "-".to_string(),
        ],
    ] {
        let stdin_fd = make_stdin_pipe(b"");
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let dec = run_shim_protocol(
            &probe_args,
            &shim_cfg,
            stdin_fd.as_raw_fd(),
            &mut out,
            &mut err,
        )
        .await;
        assert!(
            matches!(
                dec,
                ShimDecision::ExecLocal {
                    reason: LocalFallbackReason::ProbeArgs
                        | LocalFallbackReason::DispatcherRunLocal
                }
            ),
            "probe must execute locally via shim is_probe or dispatcher RunLocal, got: {dec:?}"
        );
    }

    // 6. Unknown UID (9999) -> Frame::RunLocal without erroring or creating a job row.
    rt_a.transcode_state.set_peer_uid_override(Some(9999));
    {
        let stdin_fd = make_stdin_pipe(b"");
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let dec = run_shim_protocol(
            &[
                "-i".into(),
                "/srv/media/movie.mkv".into(),
                "-c:v".into(),
                "libx264".into(),
                "/var/cache/jellyfin/transcodes/out.mkv".into(),
            ],
            &shim_cfg,
            stdin_fd.as_raw_fd(),
            &mut out,
            &mut err,
        )
        .await;
        assert_eq!(
            dec,
            ShimDecision::ExecLocal {
                reason: LocalFallbackReason::DispatcherRunLocal
            }
        );
    }

    // 7. Disable Silo -> cache invalidated -> Silo UID (120) now receives Frame::RunLocal.
    tc_runner_a.state.lock().unwrap().silo_dropin_enabled = false;
    rt_a.transcode_state.invalidate_app_attribution_cache();
    rt_a.transcode_state.set_peer_uid_override(Some(120));
    {
        let stdin_fd = make_stdin_pipe(b"");
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let dec = run_shim_protocol(
            &[
                "-i".into(),
                "/srv/media/movie.mkv".into(),
                "-c:v".into(),
                "libx264".into(),
                "/var/cache/silo/transcode/s2/stream.m3u8".into(),
            ],
            &shim_cfg,
            stdin_fd.as_raw_fd(),
            &mut out,
            &mut err,
        )
        .await;
        assert_eq!(
            dec,
            ShimDecision::ExecLocal {
                reason: LocalFallbackReason::DispatcherRunLocal
            }
        );
    }

    // 8. GET /transcode exposes `source_app` on recent_jobs.
    let (st, cfg_body) = call_admin(&rt_a, Method::GET, "/transcode", None).await;
    assert_eq!(st, StatusCode::OK, "{cfg_body}");
    let recent = cfg_body["recent_jobs"].as_array().unwrap();
    assert_eq!(recent.len(), 4);
    assert_eq!(recent[0]["source_app"], "silo");
    assert_eq!(recent[3]["source_app"], "jellyfin");

    stop_dispatcher(&rt_a).await;
    let _ = w_stop.send(true);
    let _ = w_task.await;
    rt_a.shutdown_all().await;
    rt_b.shutdown_all().await;
}

#[tokio::test]
async fn multiapp_config_api_per_app_exports_mounts_and_symmetric_teardown() {
    let ips = next_transcode_loopback_ips(2);
    let (ip_a, ip_b) = (ips[0], ips[1]);
    let clock = TestClock::new(1_800_990_000);
    let tmp = ShortTempDir::new("cfg");
    let parity_dir = tmp.path.join("parity");
    fs::create_dir_all(&parity_dir).unwrap();
    let fake_ffmpeg = write_fake_ffmpeg_script(&tmp.path, "ffmpeg", standard_fake_ffmpeg_body());

    let tc_runner_a = FakePeerTranscodeRunner::new_arc();
    let tc_runner_b = FakePeerTranscodeRunner::new_arc();
    let runner_a = FakePeerRunner::new(fixture_wg_pubkey(246), ip_a, 51821);
    let runner_b = FakePeerRunner::new(fixture_wg_pubkey(247), ip_b, 51821);

    let (rt_b, db_b) = build_transcode_runtime(
        "gpu-worker",
        Arc::clone(&runner_b) as Arc<dyn PeerRunner>,
        Arc::clone(&tc_runner_b),
        Arc::new(UnreachablePublicTransport),
        &clock,
    );
    let (rt_a, _db_a) = build_transcode_runtime(
        "seedbox-multi",
        Arc::clone(&runner_a) as Arc<dyn PeerRunner>,
        Arc::clone(&tc_runner_a),
        Arc::new(RouterPublicTransport {
            target_runtime: Arc::clone(&rt_b),
            client_ip: SocketAddr::from(([198, 51, 100, 46], 45046)),
        }),
        &clock,
    );

    let (a_link_id, b_link_id, _) =
        pair_two_test_runtimes(&rt_a, &rt_b, ip_a, ip_b, "gpu-worker").await;
    let mut write_access = AccessMap::none();
    write_access.transcoding = af_db::peers::AccessLevel::Write;
    install_transcode_grant_pair(
        &_db_a,
        &runner_a,
        &a_link_id,
        &db_b,
        &b_link_id,
        "seedbox-multi",
        write_access,
        &clock.now().to_rfc3339(),
    );

    let worker_sock = tmp.path.join("w.sock");
    let (w_stop, w_task) = spawn_real_worker(worker_sock.clone(), fake_ffmpeg.clone(), 4);
    rt_b.transcode_state.set_worker_socket_override(worker_sock);
    rt_a.transcode_state
        .set_dispatcher_socket_override(tmp.path.join("d.sock"));
    rt_a.transcode_state
        .set_parity_dir_override(parity_dir.clone());
    rt_a.transcode_state
        .set_jellyfin_probe(FakeJellyfinProbe::new(
            JellyfinFfmpegProbeOutcome::Reported(DEFAULT_TRANSCODE_SHIM_PATH.to_string()),
        ));
    let caps = sample_caps(
        Some("8.1.3-2-trixie"),
        Some("8.1.3-Jellyfin"),
        &["libx264"],
        &[],
    );
    rt_a.transcode_state
        .set_local_capabilities_override(Some(caps.clone()));
    rt_a.transcode_state
        .record_remote_capabilities(&a_link_id, caps);

    // 1. Enabling Silo when Silo is NOT installed MUST return 409 TRANSCODE_APP_NOT_INSTALLED
    //    without issuing any mutating runner calls.
    let (st, err_body) = call_admin(
        &rt_a,
        Method::PUT,
        "/transcode",
        Some(json!({ "apps": { "silo": { "enabled": true } } })),
    )
    .await;
    assert_eq!(st, StatusCode::CONFLICT, "{err_body}");
    assert_eq!(err_body["code"], "TRANSCODE_APP_NOT_INSTALLED");
    assert_eq!(tc_runner_a.count_action("enable_app"), 0);

    // 2. Conflicting legacy `enabled` and `apps.jellyfin.enabled` returns 400 INVALID_REQUEST.
    let (st, err_body) = call_admin(
        &rt_a,
        Method::PUT,
        "/transcode",
        Some(json!({ "enabled": true, "apps": { "jellyfin": { "enabled": false } } })),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{err_body}");
    assert_eq!(err_body["code"], "INVALID_REQUEST");

    // 3. Install Silo (uid 120, gid 125) alongside Jellyfin (uid 110, gid 115) and enable BOTH
    //    plus a remote worker -> ExportAppTranscodeDirs gets 6 entries with per-app uid/gid and
    //    worker mounts all 6 paths!
    {
        let mut st = tc_runner_a.state.lock().unwrap();
        st.silo_installed = true;
        st.silo_uid = Some(120);
        st.silo_gid = Some(125);
    }
    let (st, body) = call_admin(
        &rt_a,
        Method::PUT,
        "/transcode",
        Some(json!({
            "apps": {
                "jellyfin": { "enabled": true },
                "silo": { "enabled": true }
            },
            "workers": [{ "link_id": a_link_id, "enabled": true, "weight": 2, "max_jobs": 4 }]
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{body}");
    assert_eq!(body["enabled"], true);
    assert_eq!(body["jellyfin_dropin_enabled"], true);
    let apps = body["apps"].as_array().unwrap();
    assert_eq!(apps.len(), 2);
    assert_eq!(apps[0]["app"], "jellyfin");
    assert_eq!(apps[0]["display_name"], "Jellyfin");
    assert_eq!(apps[0]["installed"], true);
    assert_eq!(apps[0]["enabled"], true);
    assert_eq!(apps[0]["shim_active"], true);
    assert_eq!(apps[0]["transcode_dir"], "/var/cache/jellyfin/transcodes");
    assert_eq!(apps[1]["app"], "silo");
    assert_eq!(apps[1]["display_name"], "Silo");
    assert_eq!(apps[1]["installed"], true);
    assert_eq!(apps[1]["enabled"], true);
    assert_eq!(apps[1]["shim_active"], true);
    assert_eq!(apps[1]["transcode_dir"], "/var/cache/silo/transcode");
    assert_eq!(apps[1]["running_ffmpeg"], DEFAULT_TRANSCODE_SHIM_PATH);

    // Inspect the ExportAppTranscodeDirs payload sent to the controller runner.
    let last_export_entries = {
        let st = tc_runner_a.state.lock().unwrap();
        st.calls
            .iter()
            .rev()
            .find_map(|req| match req {
                PeerTranscodeRequest::ExportAppTranscodeDirs { entries, .. } => {
                    Some(entries.clone())
                }
                _ => None,
            })
            .expect("expected ExportAppTranscodeDirs call")
    };
    assert_eq!(
        last_export_entries,
        vec![
            TranscodeExportEntry {
                path: "/var/cache/jellyfin/transcodes".to_string(),
                uid: 110,
                gid: 115,
            },
            TranscodeExportEntry {
                path: "/var/cache/jellyfin/af-tmp".to_string(),
                uid: 110,
                gid: 115,
            },
            TranscodeExportEntry {
                path: "/var/cache/jellyfin".to_string(),
                uid: 110,
                gid: 115,
            },
            TranscodeExportEntry {
                path: "/var/cache/silo/transcode".to_string(),
                uid: 120,
                gid: 125,
            },
            TranscodeExportEntry {
                path: "/var/cache/silo/af-tmp".to_string(),
                uid: 120,
                gid: 125,
            },
            TranscodeExportEntry {
                path: "/var/cache/silo".to_string(),
                uid: 120,
                gid: 125,
            },
        ]
    );

    // Worker B mounted all 6 app paths in peer_mounts.
    let b_mounts = db_peers::list_peer_mounts_for_link(&db_b.lock().unwrap(), &b_link_id).unwrap();
    let b_tc_paths: Vec<String> = b_mounts
        .iter()
        .filter(|m| m.purpose == "transcode")
        .map(|m| m.mount_path.clone())
        .collect();
    assert_eq!(
        b_tc_paths.len(),
        6,
        "worker must mount both Jellyfin and Silo paths: {b_tc_paths:?}"
    );

    // 4. Disable Silo ONLY while Jellyfin remains enabled -> dispatcher stays active, exports
    //    shrink to Jellyfin's 3 paths, and worker unmounts Silo's 3 stale mounts!
    let (st, body) = call_admin(
        &rt_a,
        Method::PUT,
        "/transcode",
        Some(json!({ "apps": { "silo": { "enabled": false } } })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{body}");
    assert_eq!(body["enabled"], true);
    assert_eq!(body["dispatcher_active"], true);
    assert_eq!(body["apps"][0]["enabled"], true);
    assert_eq!(body["apps"][1]["enabled"], false);
    assert_eq!(body["apps"][1]["shim_active"], false);

    let resynced_entries = {
        let st = tc_runner_a.state.lock().unwrap();
        st.calls
            .iter()
            .rev()
            .find_map(|req| match req {
                PeerTranscodeRequest::ExportAppTranscodeDirs { entries, .. } => {
                    Some(entries.clone())
                }
                _ => None,
            })
            .expect("expected resynced ExportAppTranscodeDirs call")
    };
    assert_eq!(resynced_entries.len(), 3);
    assert!(resynced_entries
        .iter()
        .all(|e| e.uid == 110 && e.gid == 115));

    let b_mounts_after_silo_disable =
        db_peers::list_peer_mounts_for_link(&db_b.lock().unwrap(), &b_link_id).unwrap();
    let b_tc_paths_after: Vec<String> = b_mounts_after_silo_disable
        .iter()
        .filter(|m| m.purpose == "transcode")
        .map(|m| m.mount_path.clone())
        .collect();
    assert_eq!(b_tc_paths_after.len(), 3);
    assert!(b_tc_paths_after
        .iter()
        .all(|p| p.starts_with("/var/cache/jellyfin")));
    assert_eq!(tc_runner_b.count_action("remove_transcode_mounts"), 1);

    // 5. Disable Jellyfin (last enabled app) via legacy `jellyfin_dropin_enabled: false` ->
    //    stops dispatcher and tears down worker exports + mounts symmetrically.
    let (st, body) = call_admin(
        &rt_a,
        Method::PUT,
        "/transcode",
        Some(json!({ "jellyfin_dropin_enabled": false })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{body}");
    assert_eq!(body["enabled"], false);
    assert_eq!(body["dispatcher_active"], false);
    assert_eq!(body["jellyfin_dropin_enabled"], false);
    assert_eq!(tc_runner_a.count_action("remove_transcode_exports"), 1);
    let b_mounts_final =
        db_peers::list_peer_mounts_for_link(&db_b.lock().unwrap(), &b_link_id).unwrap();
    assert!(
        b_mounts_final.iter().all(|m| m.purpose != "transcode"),
        "expected all worker transcode mounts removed on final disable"
    );

    // 6. Silo-only host (Jellyfin uninstalled): enabling Silo + worker succeeds cleanly!
    {
        let mut st = tc_runner_a.state.lock().unwrap();
        st.jellyfin_installed = false;
        st.jellyfin_uid = None;
        st.jellyfin_gid = None;
    }
    let (st, body) = call_admin(
        &rt_a,
        Method::PUT,
        "/transcode",
        Some(json!({
            "apps": { "silo": { "enabled": true } },
            "workers": [{ "link_id": a_link_id, "enabled": true, "weight": 1, "max_jobs": 2 }]
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{body}");
    assert_eq!(body["enabled"], true);
    assert_eq!(body["dispatcher_active"], true);
    assert_eq!(body["jellyfin_dropin_enabled"], false);
    assert_eq!(body["apps"][0]["installed"], false);
    assert_eq!(body["apps"][1]["enabled"], true);
    assert_eq!(
        body["local"]["transcoding_temp_path"],
        "/var/cache/silo/transcode"
    );
    assert_eq!(body["parity_result"]["ok"], true);

    stop_dispatcher(&rt_a).await;
    let _ = w_stop.send(true);
    let _ = w_task.await;
    rt_a.shutdown_all().await;
    rt_b.shutdown_all().await;
}

// ─────────────────────────────────────────────────────────────────────────────
// 23. Fix Round 1 Regression Tests (PC-01, PC-04, PC-05, L-04, L-05, S-03)
// ─────────────────────────────────────────────────────────────────────────────

#[tokio::test]
async fn pc01_multi_app_parity_tests_every_enabled_app_and_resync_failure_clears_parity_ok() {
    let ips = next_transcode_loopback_ips(2);
    let (ip_a, ip_b) = (ips[0], ips[1]);
    let clock = TestClock::new(1_800_991_000);
    let tmp = ShortTempDir::new("pc01");
    let jf_dir = tmp.path.join("jf-tc");
    let jf_tmp = tmp.path.join("jf-tmp");
    let silo_dir = tmp.path.join("silo-tc");
    let silo_tmp = tmp.path.join("silo-tmp");
    fs::create_dir_all(&jf_dir).unwrap();
    fs::create_dir_all(&jf_tmp).unwrap();
    fs::create_dir_all(&silo_tmp).unwrap();
    // Deliberately leave `silo_dir` missing initially to verify multi-app parity checks Silo too!
    let fake_ffmpeg = write_fake_ffmpeg_script(&tmp.path, "ffmpeg", standard_fake_ffmpeg_body());

    let tc_runner_a = FakePeerTranscodeRunner::new_arc();
    {
        let mut st = tc_runner_a.state.lock().unwrap();
        st.jellyfin_installed = true;
        st.jellyfin_uid = Some(110);
        st.jellyfin_gid = Some(115);
        st.transcoding_temp_path = jf_dir.to_string_lossy().into_owned();
        st.tmp_dir = jf_tmp.to_string_lossy().into_owned();
        st.cache_dir = tmp.path.to_string_lossy().into_owned();
        st.silo_installed = true;
        st.silo_uid = Some(120);
        st.silo_gid = Some(125);
        st.silo_transcoding_temp_path = silo_dir.to_string_lossy().into_owned();
        st.silo_tmp_dir = silo_tmp.to_string_lossy().into_owned();
        st.silo_cache_dir = tmp.path.to_string_lossy().into_owned();
    }
    let tc_runner_b = FakePeerTranscodeRunner::new_arc();
    {
        let mut st = tc_runner_b.state.lock().unwrap();
        st.transcoding_temp_path = jf_dir.to_string_lossy().into_owned();
        st.tmp_dir = jf_tmp.to_string_lossy().into_owned();
        st.cache_dir = tmp.path.to_string_lossy().into_owned();
        st.silo_installed = true;
        st.silo_transcoding_temp_path = silo_dir.to_string_lossy().into_owned();
        st.silo_tmp_dir = silo_tmp.to_string_lossy().into_owned();
        st.silo_cache_dir = tmp.path.to_string_lossy().into_owned();
    }
    let runner_a = FakePeerRunner::new(fixture_wg_pubkey(248), ip_a, 51821);
    let runner_b = FakePeerRunner::new(fixture_wg_pubkey(249), ip_b, 51821);

    let (rt_b, db_b) = build_transcode_runtime(
        "pc01-worker",
        Arc::clone(&runner_b) as Arc<dyn PeerRunner>,
        Arc::clone(&tc_runner_b),
        Arc::new(UnreachablePublicTransport),
        &clock,
    );
    let (rt_a, db_a) = build_transcode_runtime(
        "pc01-ctrl",
        Arc::clone(&runner_a) as Arc<dyn PeerRunner>,
        Arc::clone(&tc_runner_a),
        Arc::new(RouterPublicTransport {
            target_runtime: Arc::clone(&rt_b),
            client_ip: SocketAddr::from(([198, 51, 100, 48], 45048)),
        }),
        &clock,
    );

    let (a_link_id, b_link_id, _) =
        pair_two_test_runtimes(&rt_a, &rt_b, ip_a, ip_b, "pc01-worker").await;
    let mut write_access = AccessMap::none();
    write_access.transcoding = af_db::peers::AccessLevel::Write;
    install_transcode_grant_pair(
        &db_a,
        &runner_a,
        &a_link_id,
        &db_b,
        &b_link_id,
        "pc01-ctrl",
        write_access,
        &clock.now().to_rfc3339(),
    );

    let worker_sock = tmp.path.join("w.sock");
    let (w_stop, w_task) = spawn_real_worker(worker_sock.clone(), fake_ffmpeg, 4);
    rt_b.transcode_state.set_worker_socket_override(worker_sock);
    rt_a.transcode_state
        .set_dispatcher_socket_override(tmp.path.join("d.sock"));
    rt_a.transcode_state
        .set_jellyfin_probe(FakeJellyfinProbe::new(
            JellyfinFfmpegProbeOutcome::Reported(DEFAULT_TRANSCODE_SHIM_PATH.to_string()),
        ));
    let caps = sample_caps(
        Some("8.1.3-2-trixie"),
        Some("8.1.3-Jellyfin"),
        &["libx264"],
        &[],
    );
    rt_a.transcode_state
        .set_local_capabilities_override(Some(caps.clone()));
    rt_a.transcode_state
        .record_remote_capabilities(&a_link_id, caps);

    // 1. Enable Jellyfin + worker -> parity passes on Jellyfin's directory.
    let (st, body) = call_admin(
        &rt_a,
        Method::PUT,
        "/transcode",
        Some(json!({
            "apps": { "jellyfin": { "enabled": true } },
            "workers": [{ "link_id": a_link_id, "enabled": true, "weight": 1, "max_jobs": 2 }]
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{body}");
    assert_eq!(body["parity_result"]["ok"], true, "{body}");
    assert_eq!(body["workers"][0]["parity_ok"], true, "{body}");

    // 2. Enable Silo while worker mount resync fails -> parity_ok MUST flip to false!
    tc_runner_a.state.lock().unwrap().fail_next.insert(
        "export_app_transcode_dirs",
        PeerTranscodeError::Runtime("simulated Silo export failure".to_string()),
    );
    let (st, body) = call_admin(
        &rt_a,
        Method::PUT,
        "/transcode",
        Some(json!({ "apps": { "silo": { "enabled": true } } })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{body}");
    assert_eq!(
        body["workers"][0]["parity_ok"], false,
        "failed post-toggle worker resync MUST clear parity_ok: {body}"
    );
    assert!(
        body["workers"][0]["parity_error"]
            .as_str()
            .is_some_and(|e| e.contains("simulated Silo export failure")),
        "parity_error must record resync failure: {body}"
    );

    // 3. Explicit parity test with Jellyfin + Silo enabled while Silo's dir is missing MUST fail
    //    (proving Jellyfin alone passing is not enough).
    let (st, body) = call_admin(
        &rt_a,
        Method::PUT,
        "/transcode",
        Some(json!({ "run_parity_test_link_id": a_link_id })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{body}");
    assert_eq!(body["parity_result"]["ok"], false, "{body}");
    assert!(
        body["parity_result"]["error"]
            .as_str()
            .is_some_and(|e| e.contains("Silo")),
        "multi-app parity failure must identify Silo: {body}"
    );
    assert_eq!(body["workers"][0]["parity_ok"], false);

    // 4. Create Silo's transcode dir and re-run parity test -> BOTH Jellyfin and Silo dirs are
    //    verified and cleaned up, and parity_ok becomes true!
    fs::create_dir_all(&silo_dir).unwrap();
    let cleanup_before = tc_runner_a.count_action("cleanup_parity_file");
    let (st, body) = call_admin(
        &rt_a,
        Method::PUT,
        "/transcode",
        Some(json!({ "run_parity_test_link_id": a_link_id })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{body}");
    assert_eq!(body["parity_result"]["ok"], true, "{body}");
    assert_eq!(body["workers"][0]["parity_ok"], true);
    assert_eq!(
        tc_runner_a.count_action("cleanup_parity_file") - cleanup_before,
        2,
        "dual-app parity test must test and clean up both Jellyfin and Silo transcode directories"
    );

    stop_dispatcher(&rt_a).await;
    let _ = w_stop.send(true);
    let _ = w_task.await;
    rt_a.shutdown_all().await;
    rt_b.shutdown_all().await;
}

#[tokio::test]
async fn pc04_attribution_singleflight_timeout_and_negative_cache() {
    let ips = next_transcode_loopback_ips(1);
    let clock = TestClock::new(1_800_992_000);
    let tc_runner = FakePeerTranscodeRunner::new_arc();
    {
        let mut st = tc_runner.state.lock().unwrap();
        st.jellyfin_installed = true;
        st.dropin_enabled = true;
        st.shim_installed = true;
        st.jellyfin_uid = Some(110);
        st.jellyfin_gid = Some(115);
        st.inspect_delay = Some(Duration::from_millis(80));
    }

    let (rt, _db) = build_transcode_runtime(
        "pc04-ctrl",
        FakePeerRunner::new(fixture_wg_pubkey(250), ips[0], 51821),
        Arc::clone(&tc_runner),
        Arc::new(UnreachablePublicTransport),
        &clock,
    );

    // 1. Single-flight coalescing: 6 concurrent cold-cache lookups trigger exactly ONE InspectAllApps.
    rt.transcode_state.invalidate_app_attribution_cache();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    let mut handles = Vec::new();
    for _ in 0..6 {
        let rt_c = Arc::clone(&rt);
        handles.push(tokio::spawn(async move {
            resolve_enabled_app_for_peer_uid(&rt_c, Some(110), deadline).await
        }));
    }
    for h in handles {
        let res = h.await.unwrap();
        assert!(
            matches!(res, Some((TranscodeAppId::Jellyfin, _))),
            "every coalesced caller must resolve Jellyfin: {res:?}"
        );
    }
    assert_eq!(
        tc_runner.count_action("inspect_all_apps"),
        1,
        "concurrent attribution cache misses MUST coalesce into a single InspectAllApps RPC"
    );

    // 2. Negative caching for unknown UID: deterministically bypass the 1s miss-refresh cooldown
    //    so `record_negative_app_attribution_uid` / `negative_uids` is actually exercised (insert,
    //    cache hit past cooldown, TTL expiry, and cache invalidation on app toggle).
    tc_runner.state.lock().unwrap().inspect_delay = None;
    let inspects_before_unknown = tc_runner.count_action("inspect_all_apps");

    // 2a. Backdate `fetched_at` past the 1s miss cooldown -> unknown UID 9999 triggers one fresh
    //     InspectAllApps RPC and records 9999 in `cached.negative_uids`.
    rt.transcode_state
        .age_app_attribution_fetched_at_for_test(Duration::from_secs(2));
    let res = resolve_enabled_app_for_peer_uid(
        &rt,
        Some(9999),
        tokio::time::Instant::now() + Duration::from_secs(1),
    )
    .await;
    assert!(res.is_none());
    assert_eq!(
        tc_runner.count_action("inspect_all_apps"),
        inspects_before_unknown + 1,
        "aged cache miss for unknown UID must refresh once and populate negative_uids"
    );
    assert!(
        rt.transcode_state
            .has_negative_app_attribution_uid_for_test(9999),
        "unknown UID 9999 must be recorded in cached.negative_uids"
    );

    // 2b. Backdate `fetched_at` past the 1s miss cooldown AGAIN (while negative_uids[9999] is
    //     still < 5s) -> repeated lookups MUST hit `negative_uids` with 0 additional RPCs.
    rt.transcode_state
        .age_app_attribution_fetched_at_for_test(Duration::from_secs(2));
    for _ in 0..5 {
        let res = resolve_enabled_app_for_peer_uid(
            &rt,
            Some(9999),
            tokio::time::Instant::now() + Duration::from_secs(1),
        )
        .await;
        assert!(res.is_none());
    }
    assert_eq!(
        tc_runner.count_action("inspect_all_apps"),
        inspects_before_unknown + 1,
        "unknown UID must be served from negative_uids past miss-refresh cooldown without re-querying runner"
    );

    // 2c. Age negative_uids[9999] past the 5s negative TTL -> next lookup refreshes once again.
    rt.transcode_state
        .age_negative_app_attribution_uid_for_test(9999, Duration::from_secs(6));
    let res = resolve_enabled_app_for_peer_uid(
        &rt,
        Some(9999),
        tokio::time::Instant::now() + Duration::from_secs(1),
    )
    .await;
    assert!(res.is_none());
    assert_eq!(
        tc_runner.count_action("inspect_all_apps"),
        inspects_before_unknown + 2,
        "expired negative_uids entry must re-query runner once"
    );
    assert!(
        rt.transcode_state
            .has_negative_app_attribution_uid_for_test(9999),
        "re-confirmed unknown UID 9999 must be re-recorded in negative_uids"
    );

    // 2d. Enabling an app with UID 9999 + invalidating the cache (mirroring PUT /transcode)
    //     clears `negative_uids` and resolves immediately without waiting for the 5s negative TTL.
    {
        let mut st = tc_runner.state.lock().unwrap();
        st.silo_installed = true;
        st.silo_dropin_enabled = true;
        st.silo_uid = Some(9999);
        st.silo_gid = Some(9999);
    }
    rt.transcode_state.invalidate_app_attribution_cache();
    let res = resolve_enabled_app_for_peer_uid(
        &rt,
        Some(9999),
        tokio::time::Instant::now() + Duration::from_secs(1),
    )
    .await;
    assert!(
        matches!(res, Some((TranscodeAppId::Silo, _))),
        "cache invalidation on app toggle must clear negative_uids immediately: {res:?}"
    );
    assert!(
        !rt.transcode_state
            .has_negative_app_attribution_uid_for_test(9999),
        "UID 9999 must no longer be negatively cached after toggle invalidation"
    );

    // 3. Timeout bound inside start_deadline: slow runner (5s) returns None within ~150ms.
    tc_runner.state.lock().unwrap().inspect_delay = Some(Duration::from_secs(5));
    rt.transcode_state.invalidate_app_attribution_cache();
    let started = std::time::Instant::now();
    let res = resolve_enabled_app_for_peer_uid(
        &rt,
        Some(110),
        tokio::time::Instant::now() + Duration::from_millis(150),
    )
    .await;
    let elapsed = started.elapsed();
    assert!(
        res.is_none(),
        "timed-out attribution refresh must fall back to None (RunLocal)"
    );
    assert!(
        elapsed < Duration::from_millis(600),
        "attribution refresh must obey start_deadline instead of blocking for runner timeout (took {elapsed:?})"
    );

    rt.shutdown_all().await;
}

#[tokio::test]
async fn pc05_put_transcode_reuses_inspection_without_redundant_rpcs() {
    let ips = next_transcode_loopback_ips(1);
    let clock = TestClock::new(1_800_993_000);
    let tmp = ShortTempDir::new("pc05");
    let tc_runner = FakePeerTranscodeRunner::new_arc();
    {
        let mut st = tc_runner.state.lock().unwrap();
        st.jellyfin_installed = true;
        st.jellyfin_uid = Some(110);
        st.jellyfin_gid = Some(115);
        st.silo_installed = true;
        st.silo_uid = Some(120);
        st.silo_gid = Some(125);
    }

    let (rt, _db) = build_transcode_runtime(
        "pc05-ctrl",
        FakePeerRunner::new(fixture_wg_pubkey(251), ips[0], 51821),
        Arc::clone(&tc_runner),
        Arc::new(UnreachablePublicTransport),
        &clock,
    );
    rt.transcode_state
        .set_dispatcher_socket_override(tmp.path.join("d.sock"));
    rt.transcode_state
        .set_jellyfin_probe(FakeJellyfinProbe::new(
            JellyfinFfmpegProbeOutcome::Reported(DEFAULT_TRANSCODE_SHIM_PATH.to_string()),
        ));

    // 1. Policy-only PUT: at most 1 InspectAllApps RPC (no unused step-3 inspection).
    let before = tc_runner.count_action("inspect_all_apps");
    let (st, body) = call_admin(
        &rt,
        Method::PUT,
        "/transcode",
        Some(json!({ "dispatch_policy": "balanced" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{body}");
    assert_eq!(
        tc_runner.count_action("inspect_all_apps") - before,
        1,
        "policy-only PUT must perform only 1 InspectAllApps RPC"
    );

    // 2. Enable Jellyfin PUT: 2 InspectAllApps RPCs (1 pre-validate + 1 post-toggle reused for response),
    //    down from 5.
    let before = tc_runner.count_action("inspect_all_apps");
    let (st, body) = call_admin(
        &rt,
        Method::PUT,
        "/transcode",
        Some(json!({ "apps": { "jellyfin": { "enabled": true } } })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{body}");
    assert_eq!(
        tc_runner.count_action("inspect_all_apps") - before,
        2,
        "enable PUT must perform at most 2 InspectAllApps RPCs (pre-validate + post-toggle)"
    );

    // 3. Disable-only PUT: 1 InspectAllApps RPC (post-toggle reused for response).
    let before = tc_runner.count_action("inspect_all_apps");
    let (st, body) = call_admin(
        &rt,
        Method::PUT,
        "/transcode",
        Some(json!({ "apps": { "jellyfin": { "enabled": false } } })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{body}");
    assert_eq!(
        tc_runner.count_action("inspect_all_apps") - before,
        1,
        "disable-only PUT must perform only 1 InspectAllApps RPC"
    );

    stop_dispatcher(&rt).await;
    rt.shutdown_all().await;
}

#[tokio::test]
async fn l04_deferred_disable_restart_surfaced_and_reconciled_when_idle() {
    let ips = next_transcode_loopback_ips(2);
    let (ip_a, ip_b) = (ips[0], ips[1]);
    let clock = TestClock::new(1_800_994_000);
    let tmp = ShortTempDir::new("l04");

    let tc_runner_a = FakePeerTranscodeRunner::new_arc();
    {
        let mut st = tc_runner_a.state.lock().unwrap();
        st.jellyfin_installed = false;
        st.jellyfin_uid = None;
        st.jellyfin_gid = None;
        st.silo_installed = true;
        st.silo_uid = Some(120);
        st.silo_gid = Some(125);
    }
    let (rt_b, _db_b) = build_transcode_runtime(
        "l04-peer",
        FakePeerRunner::new(fixture_wg_pubkey(252), ip_b, 51821),
        FakePeerTranscodeRunner::new_arc(),
        Arc::new(UnreachablePublicTransport),
        &clock,
    );
    let (rt_a, _db_a) = build_transcode_runtime(
        "l04-ctrl",
        FakePeerRunner::new(fixture_wg_pubkey(253), ip_a, 51821),
        Arc::clone(&tc_runner_a),
        Arc::new(RouterPublicTransport {
            target_runtime: Arc::clone(&rt_b),
            client_ip: SocketAddr::from(([198, 51, 100, 52], 45052)),
        }),
        &clock,
    );
    let _ = pair_two_test_runtimes(&rt_a, &rt_b, ip_a, ip_b, "l04-peer").await;
    rt_a.transcode_state
        .set_dispatcher_socket_override(tmp.path.join("d.sock"));

    // 1. Enable Silo.
    let (st, body) = call_admin(
        &rt_a,
        Method::PUT,
        "/transcode",
        Some(json!({ "apps": { "silo": { "enabled": true } } })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{body}");
    assert_eq!(body["apps"][1]["enabled"], true);
    assert_eq!(body["apps"][1]["shim_active"], true);

    // 2. Disable Silo while active ffmpeg is running -> DisableApp & RestartAppIfIdle defer restart.
    {
        let mut st = tc_runner_a.state.lock().unwrap();
        st.silo_disable_deferred_detail = Some(
            "Removed Silo transcode drop-in; deferred af-silo.service restart because an active ffmpeg process is running"
                .to_string(),
        );
        st.silo_restart_if_idle_deferred_detail = Some(
            "Deferred af-silo.service restart because an active ffmpeg child process is running"
                .to_string(),
        );
    }
    let (st, body) = call_admin(
        &rt_a,
        Method::PUT,
        "/transcode",
        Some(json!({ "apps": { "silo": { "enabled": false } } })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{body}");
    assert_eq!(body["dispatcher_active"], false);
    assert_eq!(body["apps"][1]["enabled"], false);
    assert_eq!(
        body["apps"][1]["restart_required"], true,
        "deferred disable restart MUST be surfaced in PUT response: {body}"
    );
    assert!(
        rt_a.transcode_state
            .is_app_restart_pending(TranscodeAppId::Silo),
        "Silo must be marked restart-pending after deferred disable"
    );

    // 3. Reconcile tick while still busy -> retries RestartAppIfIdle(Silo) and keeps pending.
    let restarts_before = tc_runner_a.count_action("restart_app_if_idle");
    reconcile_dispatcher_if_configured(&rt_a).await;
    assert_eq!(
        tc_runner_a.count_action("restart_app_if_idle"),
        restarts_before + 1,
        "periodic reconcile MUST retry RestartAppIfIdle for disabled app with restart_required=true"
    );
    assert!(rt_a
        .transcode_state
        .is_app_restart_pending(TranscodeAppId::Silo));

    // 4. Silo becomes idle -> next reconcile tick restarts Silo off the shim and clears pending!
    tc_runner_a
        .state
        .lock()
        .unwrap()
        .silo_restart_if_idle_deferred_detail = None;
    reconcile_dispatcher_if_configured(&rt_a).await;
    assert_eq!(
        tc_runner_a.count_action("restart_app_if_idle"),
        restarts_before + 2
    );
    assert!(!rt_a
        .transcode_state
        .is_app_restart_pending(TranscodeAppId::Silo));
    {
        let st = tc_runner_a.state.lock().unwrap();
        assert!(!st.silo_restart_required);
        assert_eq!(
            st.silo_running_ffmpeg.as_deref(),
            Some(TranscodeAppId::Silo.descriptor().default_real_ffmpeg)
        );
    }

    // 5. Also verify after a simulated API restart (in-memory pending state cleared, only runner
    //    reports dropin_enabled=false + restart_required=true): reconcile still reverts Silo!
    rt_a.transcode_state
        .clear_app_restart_state(TranscodeAppId::Silo);
    {
        let mut st = tc_runner_a.state.lock().unwrap();
        st.silo_running_ffmpeg = Some(DEFAULT_TRANSCODE_SHIM_PATH.to_string());
        st.silo_restart_required = true;
    }
    let restarts_before_boot = tc_runner_a.count_action("restart_app_if_idle");
    reconcile_dispatcher_if_configured(&rt_a).await;
    assert_eq!(
        tc_runner_a.count_action("restart_app_if_idle"),
        restarts_before_boot + 1
    );
    assert!(!tc_runner_a.state.lock().unwrap().silo_restart_required);

    rt_a.shutdown_all().await;
    rt_b.shutdown_all().await;
}

#[tokio::test]
async fn l05_multi_app_put_mid_loop_failure_rolls_back_and_reconciles() {
    let ips = next_transcode_loopback_ips(1);
    let clock = TestClock::new(1_800_995_000);
    let tmp = ShortTempDir::new("l05");

    let tc_runner = FakePeerTranscodeRunner::new_arc();
    {
        let mut st = tc_runner.state.lock().unwrap();
        st.jellyfin_installed = true;
        st.jellyfin_uid = Some(110);
        st.jellyfin_gid = Some(115);
        st.silo_installed = true;
        st.silo_uid = Some(120);
        st.silo_gid = Some(125);
        st.api_restart_required_on_ensure_dir = true;
        st.fail_app_action.insert(
            ("enable_app", TranscodeAppId::Silo),
            PeerTranscodeError::Runtime("simulated Silo enable failure".to_string()),
        );
    }

    let (rt, _db) = build_transcode_runtime(
        "l05-ctrl",
        FakePeerRunner::new(fixture_wg_pubkey(254), ips[0], 51821),
        Arc::clone(&tc_runner),
        Arc::new(UnreachablePublicTransport),
        &clock,
    );
    rt.transcode_state
        .set_dispatcher_socket_override(tmp.path.join("d.sock"));
    rt.transcode_state
        .set_jellyfin_probe(FakeJellyfinProbe::new(
            JellyfinFfmpegProbeOutcome::Reported(DEFAULT_TRANSCODE_SHIM_PATH.to_string()),
        ));

    // 1. Both apps initially disabled; PUT enables both Jellyfin + Silo; Silo fails mid-loop.
    //    Jellyfin MUST be rolled back to disabled, dispatcher stays stopped, and ScheduleApiRestart
    //    still runs because EnsureDispatcherDir reported api_restart_required=true.
    let (st, err_body) = call_admin(
        &rt,
        Method::PUT,
        "/transcode",
        Some(json!({
            "apps": {
                "jellyfin": { "enabled": true },
                "silo": { "enabled": true }
            }
        })),
    )
    .await;
    assert_eq!(st, StatusCode::INTERNAL_SERVER_ERROR, "{err_body}");
    assert!(
        !tc_runner.state.lock().unwrap().dropin_enabled,
        "Jellyfin must be rolled back to disabled after Silo EnableApp fails"
    );
    assert!(!rt.transcode_state.is_dispatcher_active().await);
    assert_eq!(
        tc_runner.count_action("schedule_api_restart"),
        1,
        "ScheduleApiRestart must still run when EnsureDispatcherDir set api_restart_required"
    );

    // 2. Enable Jellyfin cleanly first, then send a PUT that disables Jellyfin AND enables Silo
    //    while EnableApp(Silo) fails -> Jellyfin MUST be rolled back to enabled and dispatcher
    //    must remain active!
    tc_runner
        .state
        .lock()
        .unwrap()
        .api_restart_required_on_ensure_dir = false;
    let (st, body) = call_admin(
        &rt,
        Method::PUT,
        "/transcode",
        Some(json!({ "apps": { "jellyfin": { "enabled": true } } })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{body}");
    assert!(rt.transcode_state.is_dispatcher_active().await);

    tc_runner.state.lock().unwrap().fail_app_action.insert(
        ("enable_app", TranscodeAppId::Silo),
        PeerTranscodeError::Runtime("simulated Silo enable failure 2".to_string()),
    );
    let (st, err_body) = call_admin(
        &rt,
        Method::PUT,
        "/transcode",
        Some(json!({
            "apps": {
                "jellyfin": { "enabled": false },
                "silo": { "enabled": true }
            }
        })),
    )
    .await;
    assert_eq!(st, StatusCode::INTERNAL_SERVER_ERROR, "{err_body}");
    assert!(
        tc_runner.state.lock().unwrap().dropin_enabled,
        "Jellyfin must be rolled back to enabled when simultaneous Silo enable fails"
    );
    assert!(rt.transcode_state.is_dispatcher_active().await);
    let resolved = resolve_enabled_app_for_peer_uid(
        &rt,
        Some(110),
        tokio::time::Instant::now() + Duration::from_secs(1),
    )
    .await;
    assert!(
        matches!(resolved, Some((TranscodeAppId::Jellyfin, _))),
        "attribution cache must still resolve Jellyfin after rollback reconciliation"
    );

    // 3. When Jellyfin is ALREADY enabled and PUT sends {jellyfin: true, silo: true} with Silo
    //    failing, pre-existing Jellyfin MUST NOT be disabled during rollback!
    tc_runner.state.lock().unwrap().fail_app_action.insert(
        ("enable_app", TranscodeAppId::Silo),
        PeerTranscodeError::Runtime("simulated Silo enable failure 3".to_string()),
    );
    let (st, _) = call_admin(
        &rt,
        Method::PUT,
        "/transcode",
        Some(json!({
            "apps": {
                "jellyfin": { "enabled": true },
                "silo": { "enabled": true }
            }
        })),
    )
    .await;
    assert_eq!(st, StatusCode::INTERNAL_SERVER_ERROR);
    assert!(
        tc_runner.state.lock().unwrap().dropin_enabled,
        "already-enabled Jellyfin must NOT be disabled when a new Silo enable fails"
    );

    stop_dispatcher(&rt).await;
    rt.shutdown_all().await;
}

#[tokio::test]
async fn s03_cross_app_isolation_forces_local_for_other_app_paths_and_env() {
    let ips = next_transcode_loopback_ips(2);
    let (ip_a, ip_b) = (ips[0], ips[1]);
    let clock = TestClock::new(1_800_996_000);
    let tmp = ShortTempDir::new("s03");
    let fake_ffmpeg = write_fake_ffmpeg_script(&tmp.path, "ffmpeg", standard_fake_ffmpeg_body());

    let tc_runner_a = FakePeerTranscodeRunner::new_arc();
    {
        let mut st = tc_runner_a.state.lock().unwrap();
        st.jellyfin_installed = true;
        st.dropin_enabled = true;
        st.jellyfin_uid = Some(110);
        st.jellyfin_gid = Some(115);
        st.silo_installed = true;
        st.silo_dropin_enabled = true;
        st.silo_uid = Some(120);
        st.silo_gid = Some(125);
        st.shim_installed = true;
    }

    let runner_a = FakePeerRunner::new(fixture_wg_pubkey(246), ip_a, 51821);
    let runner_b = FakePeerRunner::new(fixture_wg_pubkey(247), ip_b, 51821);
    let (rt_b, db_b) = build_transcode_runtime(
        "s03-worker",
        Arc::clone(&runner_b) as Arc<dyn PeerRunner>,
        FakePeerTranscodeRunner::new_arc(),
        Arc::new(UnreachablePublicTransport),
        &clock,
    );
    let (rt_a, db_a) = build_transcode_runtime(
        "s03-ctrl",
        Arc::clone(&runner_a) as Arc<dyn PeerRunner>,
        Arc::clone(&tc_runner_a),
        Arc::new(RouterPublicTransport {
            target_runtime: Arc::clone(&rt_b),
            client_ip: SocketAddr::from(([198, 51, 100, 55], 45055)),
        }),
        &clock,
    );

    let (a_link_id, b_link_id, _) =
        pair_two_test_runtimes(&rt_a, &rt_b, ip_a, ip_b, "s03-worker").await;
    let mut write_access = AccessMap::none();
    write_access.transcoding = af_db::peers::AccessLevel::Write;
    install_transcode_grant_pair(
        &db_a,
        &runner_a,
        &a_link_id,
        &db_b,
        &b_link_id,
        "s03-ctrl",
        write_access,
        &clock.now().to_rfc3339(),
    );

    let worker_sock = tmp.path.join("w.sock");
    let (w_stop, w_task) = spawn_real_worker(worker_sock.clone(), fake_ffmpeg.clone(), 4);
    rt_b.transcode_state.set_worker_socket_override(worker_sock);

    let caps = sample_caps(
        Some("8.1.3-2-trixie"),
        Some("8.1.3-Jellyfin"),
        &["libx264"],
        &[],
    );
    rt_a.transcode_state
        .set_local_capabilities_override(Some(caps.clone()));
    rt_a.transcode_state
        .record_remote_capabilities(&a_link_id, caps);
    db_peers::upsert_transcode_worker(
        &db_a.lock().unwrap(),
        &af_db::peers::TranscodeWorker {
            link_id: a_link_id.clone(),
            enabled: true,
            weight: 1,
            max_jobs: 4,
            ffmpeg_version: Some("8.1.3-Jellyfin".to_string()),
            encoders: Some(r#"["libx264"]"#.to_string()),
            render_node: None,
            parity_ok: true,
            parity_error: None,
        },
    )
    .unwrap();

    let disp_sock = tmp.path.join("d.sock");
    rt_a.transcode_state
        .set_dispatcher_socket_override(disp_sock.clone());
    ensure_dispatcher_started(&rt_a).await.unwrap();

    let send_start = |req: StartRequest| {
        let sock = disp_sock.clone();
        async move {
            let mut stream = UnixStream::connect(&sock).await.unwrap();
            write_frame(&mut stream, &Frame::Start(req)).await.unwrap();
            read_frame(&mut stream).await.unwrap().unwrap()
        }
    };

    // Silo (uid 120) attempting cross-app reads/env/cwd MUST receive Frame::RunLocal.
    rt_a.transcode_state.set_peer_uid_override(Some(120));
    let silo_attack_cases: Vec<(&str, StartRequest)> = vec![
        (
            "silo reading jellyfin cache via -i pipe",
            StartRequest {
                args: vec![
                    "-i".into(),
                    "/var/cache/jellyfin/transcodes/seg.ts".into(),
                    "-vf".into(),
                    "scale=320:-2".into(),
                    "-f".into(),
                    "rawvideo".into(),
                    "pipe:1".into(),
                ],
                cwd: "/var/cache/silo/transcode".into(),
                env_subset: vec![("TMPDIR".into(), "/var/cache/silo/af-tmp".into())],
            },
        ),
        (
            "silo reading jellyfin state via -filter_complex_script",
            StartRequest {
                args: vec![
                    "-i".into(),
                    "/mnt/media/movie.mkv".into(),
                    "-filter_complex_script".into(),
                    "/var/lib/jellyfin/config/system.xml".into(),
                    "-c:v".into(),
                    "libx264".into(),
                    "/var/cache/silo/transcode/out.ts".into(),
                ],
                cwd: "/var/cache/silo/transcode".into(),
                env_subset: vec![],
            },
        ),
        (
            "silo reading jellyfin state via drawtext=textfile",
            StartRequest {
                args: vec![
                    "-i".into(),
                    "/mnt/media/movie.mkv".into(),
                    "-vf".into(),
                    "drawtext=textfile=/var/lib/jellyfin/config/system.xml:fontsize=24".into(),
                    "-f".into(),
                    "rawvideo".into(),
                    "pipe:1".into(),
                ],
                cwd: "/var/cache/silo/transcode".into(),
                env_subset: vec![],
            },
        ),
        (
            "silo targeting jellyfin cache via cwd",
            StartRequest {
                args: vec![
                    "-i".into(),
                    "/mnt/media/movie.mkv".into(),
                    "-c:v".into(),
                    "libx264".into(),
                    "/var/cache/silo/transcode/out.ts".into(),
                ],
                cwd: "/var/cache/jellyfin/transcodes".into(),
                env_subset: vec![],
            },
        ),
        (
            "silo targeting jellyfin cache via relative .. traversal in -i",
            StartRequest {
                args: vec![
                    "-i".into(),
                    "../../jellyfin/transcodes/seg.ts".into(),
                    "-vf".into(),
                    "scale=320:-2".into(),
                    "-f".into(),
                    "rawvideo".into(),
                    "pipe:1".into(),
                ],
                cwd: "/var/cache/silo/transcode".into(),
                env_subset: vec![],
            },
        ),
        (
            "silo passing jellyfin cache via TMPDIR env_subset",
            StartRequest {
                args: vec![
                    "-i".into(),
                    "/mnt/media/movie.mkv".into(),
                    "-c:v".into(),
                    "libx264".into(),
                    "/var/cache/silo/transcode/out.ts".into(),
                ],
                cwd: "/var/cache/silo/transcode".into(),
                env_subset: vec![("TMPDIR".into(), "/var/cache/jellyfin/af-tmp".into())],
            },
        ),
        (
            "silo reading /etc/silo/silo.env",
            StartRequest {
                args: vec![
                    "-i".into(),
                    "/etc/silo/silo.env".into(),
                    "-vf".into(),
                    "scale=320:-2".into(),
                    "-f".into(),
                    "rawvideo".into(),
                    "pipe:1".into(),
                ],
                cwd: "/var/cache/silo/transcode".into(),
                env_subset: vec![],
            },
        ),
        (
            "silo reading jellyfin cache via file://localhost wrapper",
            StartRequest {
                args: vec![
                    "-i".into(),
                    "file://localhost/var/cache/jellyfin/transcodes/seg.ts".into(),
                    "-vf".into(),
                    "scale=320:-2".into(),
                    "-f".into(),
                    "rawvideo".into(),
                    "pipe:1".into(),
                ],
                cwd: "/var/cache/silo/transcode".into(),
                env_subset: vec![],
            },
        ),
        (
            "silo reading jellyfin cache via cache: wrapper",
            StartRequest {
                args: vec![
                    "-i".into(),
                    "cache:/var/cache/jellyfin/transcodes/seg.ts".into(),
                    "-vf".into(),
                    "scale=320:-2".into(),
                    "-f".into(),
                    "rawvideo".into(),
                    "pipe:1".into(),
                ],
                cwd: "/var/cache/silo/transcode".into(),
                env_subset: vec![],
            },
        ),
    ];

    for (label, req) in silo_attack_cases {
        let frame = send_start(req).await;
        assert!(
            matches!(frame, Frame::RunLocal),
            "expected Frame::RunLocal for '{label}', got {frame:?}"
        );
    }

    // Jellyfin (uid 110) referencing Silo cache/state MUST receive Frame::RunLocal, while
    // Jellyfin referencing its own `/var/lib/jellyfin/data/subtitles/...` STILL offloads!
    rt_a.transcode_state.set_peer_uid_override(Some(110));
    let jf_attack = send_start(StartRequest {
        args: vec![
            "-i".into(),
            "/var/cache/silo/transcode/seg.m4s".into(),
            "-vf".into(),
            "scale=320:-2".into(),
            "-f".into(),
            "rawvideo".into(),
            "pipe:1".into(),
        ],
        cwd: "/var/cache/jellyfin/transcodes".into(),
        env_subset: vec![],
    })
    .await;
    assert!(
        matches!(jf_attack, Frame::RunLocal),
        "Jellyfin reading Silo cache must receive Frame::RunLocal, got {jf_attack:?}"
    );

    let jf_legit = send_start(StartRequest {
        args: vec![
            "-i".into(),
            "/mnt/media/movie.mkv".into(),
            "-vf".into(),
            "subtitles=/var/lib/jellyfin/data/subtitles/sub.ass".into(),
            "-c:v".into(),
            "libx264".into(),
            "/var/cache/jellyfin/transcodes/out.mkv".into(),
        ],
        cwd: "/var/cache/jellyfin/transcodes".into(),
        env_subset: vec![("TMPDIR".into(), "/var/cache/jellyfin/af-tmp".into())],
    })
    .await;
    assert!(
        matches!(jf_legit, Frame::Started),
        "legitimate Jellyfin job reading /var/lib/jellyfin subtitles must still offload, got {jf_legit:?}"
    );

    stop_dispatcher(&rt_a).await;
    let _ = w_stop.send(true);
    let _ = w_task.await;
    rt_a.shutdown_all().await;
    rt_b.shutdown_all().await;
}

#[tokio::test]
async fn f01_realistic_jellyfin_10_10_hls_offloads_through_dispatcher_and_worker() {
    let ips = next_transcode_loopback_ips(2);
    let (ip_a, ip_b) = (ips[0], ips[1]);
    let clock = TestClock::new(1_800_997_000);
    let tmp = ShortTempDir::new("f01");
    let fake_ffmpeg = write_fake_ffmpeg_script(&tmp.path, "ffmpeg", standard_fake_ffmpeg_body());

    let tc_runner_a = FakePeerTranscodeRunner::new_arc();
    {
        let mut st = tc_runner_a.state.lock().unwrap();
        st.jellyfin_installed = true;
        st.dropin_enabled = true;
        st.jellyfin_uid = Some(110);
        st.jellyfin_gid = Some(115);
        st.silo_installed = true;
        st.silo_dropin_enabled = true;
        st.silo_uid = Some(120);
        st.silo_gid = Some(125);
        st.shim_installed = true;
    }

    let runner_a = FakePeerRunner::new(fixture_wg_pubkey(248), ip_a, 51821);
    let runner_b = FakePeerRunner::new(fixture_wg_pubkey(249), ip_b, 51821);
    let (rt_b, db_b) = build_transcode_runtime(
        "f01-worker",
        Arc::clone(&runner_b) as Arc<dyn PeerRunner>,
        FakePeerTranscodeRunner::new_arc(),
        Arc::new(UnreachablePublicTransport),
        &clock,
    );
    let (rt_a, db_a) = build_transcode_runtime(
        "f01-ctrl",
        Arc::clone(&runner_a) as Arc<dyn PeerRunner>,
        Arc::clone(&tc_runner_a),
        Arc::new(RouterPublicTransport {
            target_runtime: Arc::clone(&rt_b),
            client_ip: SocketAddr::from(([198, 51, 100, 56], 45056)),
        }),
        &clock,
    );

    let (a_link_id, b_link_id, _) =
        pair_two_test_runtimes(&rt_a, &rt_b, ip_a, ip_b, "f01-worker").await;
    let mut write_access = AccessMap::none();
    write_access.transcoding = af_db::peers::AccessLevel::Write;
    install_transcode_grant_pair(
        &db_a,
        &runner_a,
        &a_link_id,
        &db_b,
        &b_link_id,
        "f01-ctrl",
        write_access,
        &clock.now().to_rfc3339(),
    );

    let worker_sock = tmp.path.join("w.sock");
    let (w_stop, w_task) = spawn_real_worker(worker_sock.clone(), fake_ffmpeg.clone(), 4);
    rt_b.transcode_state.set_worker_socket_override(worker_sock);

    let caps = sample_caps(
        Some("8.1.3-2-trixie"),
        Some("8.1.3-Jellyfin"),
        &["libx264"],
        &[],
    );
    rt_a.transcode_state
        .set_local_capabilities_override(Some(caps.clone()));
    rt_a.transcode_state
        .record_remote_capabilities(&a_link_id, caps);
    db_peers::upsert_transcode_worker(
        &db_a.lock().unwrap(),
        &af_db::peers::TranscodeWorker {
            link_id: a_link_id.clone(),
            enabled: true,
            weight: 1,
            max_jobs: 4,
            ffmpeg_version: Some("8.1.3-Jellyfin".to_string()),
            encoders: Some(r#"["libx264"]"#.to_string()),
            render_node: None,
            parity_ok: true,
            parity_error: None,
        },
    )
    .unwrap();

    let disp_sock = tmp.path.join("d.sock");
    rt_a.transcode_state
        .set_dispatcher_socket_override(disp_sock.clone());
    ensure_dispatcher_started(&rt_a).await.unwrap();

    // Realistic full Jellyfin 10.10 x264 HLS fMP4 + subtitle burn-in argv with cwd="/"
    // (matching jellyfin.service default WorkingDirectory).
    let jellyfin_10_10_args: Vec<String> = [
        "-analyzeduration",
        "200M",
        "-probesize",
        "1G",
        "-i",
        "file:/media/Movies/x.mkv",
        "-map_metadata",
        "-1",
        "-map_chapters",
        "-1",
        "-threads",
        "0",
        "-filter_complex",
        "[0:0]scale=1920:1080,subtitles=f='/media/x.mkv':si=0:fontsdir='/var/cache/jellyfin/attachments/att-7'[v]",
        "-map",
        "[v]",
        "-map",
        "0:1",
        "-codec:v:0",
        "libx264",
        "-preset",
        "veryfast",
        "-crf:v:0",
        "23",
        "-maxrate",
        "8000000",
        "-bufsize",
        "16000000",
        "-x264opts:0",
        "subme=0:me_range=4:rc_lookahead=10:me=dia:no_chroma_me:8x8dct=0:partitions=none",
        "-force_key_frames:0",
        "expr:gte(t,n_forced*3)",
        "-sc_threshold:v:0",
        "0",
        "-codec:a:0",
        "aac",
        "-ac:a:0",
        "2",
        "-ab:a:0",
        "256000",
        "-copyts",
        "-avoid_negative_ts",
        "disabled",
        "-max_muxing_queue_size",
        "2048",
        "-f",
        "hls",
        "-max_delay",
        "5000000",
        "-hls_time",
        "3",
        "-hls_segment_type",
        "fmp4",
        "-hls_fmp4_init_filename",
        "jf1010-1.mp4",
        "-hls_allow_cache",
        "0",
        "-start_number",
        "0",
        "-hls_segment_filename",
        "/var/cache/jellyfin/transcodes/jf1010%d.mp4",
        "-hls_playlist_type",
        "vod",
        "-hls_list_size",
        "0",
        "-y",
        "/var/cache/jellyfin/transcodes/jf1010.m3u8",
    ]
    .into_iter()
    .map(String::from)
    .collect();

    // Direct check of both dispatcher gates (force-local + cross-app isolation) for Jellyfin's job.
    let (resolved_app, own_roots) = resolve_enabled_app_for_peer_uid(
        &rt_a,
        Some(110),
        tokio::time::Instant::now() + Duration::from_secs(2),
    )
    .await
    .expect("Jellyfin UID 110 must resolve");
    assert_eq!(resolved_app, TranscodeAppId::Jellyfin);
    let own_root_refs: Vec<&str> = own_roots.iter().map(String::as_str).collect();
    let forbidden_roots = rt_a
        .transcode_state
        .forbidden_cross_app_roots(TranscodeAppId::Jellyfin, &own_roots);
    let jf_env = vec![(
        "TMPDIR".to_string(),
        "/var/cache/jellyfin/af-tmp".to_string(),
    )];
    assert_eq!(
        af_transcode::dispatcher_force_local_reason(&jellyfin_10_10_args, "/", &own_root_refs),
        None
    );
    assert_eq!(
        first_cross_app_isolation_violation(
            TranscodeAppId::Jellyfin,
            &jellyfin_10_10_args,
            "/",
            &jf_env,
            &forbidden_roots,
        ),
        None
    );

    // End-to-end dispatcher + worker test: cwd="/" triggers worker cwd clamping, verifying that
    // BOTH dispatcher and worker accept the full Jellyfin 10.10 HLS fMP4 job and offload it!
    rt_a.transcode_state.set_peer_uid_override(Some(110));
    let mut stream = UnixStream::connect(&disp_sock).await.unwrap();
    write_frame(
        &mut stream,
        &Frame::Start(StartRequest {
            args: jellyfin_10_10_args,
            cwd: "/".into(),
            env_subset: jf_env.clone(),
        }),
    )
    .await
    .unwrap();
    let first_reply = read_frame(&mut stream).await.unwrap().unwrap();
    assert!(
        matches!(first_reply, Frame::Started),
        "realistic Jellyfin 10.10 x264 HLS fMP4 job must offload (Frame::Started), got {first_reply:?}"
    );
    drop(stream);

    // Genuine outside-root output (even after an unrecognized flag before the final token) MUST
    // still fail closed to Frame::RunLocal.
    let mut stream_outside = UnixStream::connect(&disp_sock).await.unwrap();
    write_frame(
        &mut stream_outside,
        &Frame::Start(StartRequest {
            args: vec![
                "-i".into(),
                "file:/media/Movies/x.mkv".into(),
                "-codec:v:0".into(),
                "libx264".into(),
                "-unrecognized_future_flag".into(),
                "/tmp/outside-root.mp4".into(),
            ],
            cwd: "/".into(),
            env_subset: jf_env.clone(),
        }),
    )
    .await
    .unwrap();
    let outside_reply = read_frame(&mut stream_outside).await.unwrap().unwrap();
    assert!(
        matches!(outside_reply, Frame::RunLocal),
        "outside-root final output after unrecognized flag must fail closed to Frame::RunLocal, got {outside_reply:?}"
    );

    // Every rereview-r2 attack argv and deny-zone escape MUST force Frame::RunLocal through the dispatcher.
    let rereview_r2_attacks: Vec<(&str, StartRequest)> = vec![
        (
            "finding 1: -progress:0 outside root",
            StartRequest {
                args: vec![
                    "-i".into(),
                    "/media/Movies/x.mkv".into(),
                    "-progress:0".into(),
                    "/tmp/evil.txt".into(),
                    "-c:v".into(),
                    "libx264".into(),
                    "/var/cache/jellyfin/transcodes/out.mp4".into(),
                ],
                cwd: "/".into(),
                env_subset: jf_env.clone(),
            },
        ),
        (
            "finding 1: -f:0 tee outside root",
            StartRequest {
                args: vec![
                    "-i".into(),
                    "/media/Movies/x.mkv".into(),
                    "-map".into(),
                    "0:v".into(),
                    "-c:v".into(),
                    "libx264".into(),
                    "-f:0".into(),
                    "tee".into(),
                    "-y".into(),
                    "/var/cache/jellyfin/transcodes/ok.ts|/tmp/evil.ts".into(),
                ],
                cwd: "/".into(),
                env_subset: jf_env.clone(),
            },
        ),
        (
            "finding 1: -report:0 / -vstats:0",
            StartRequest {
                args: vec![
                    "-report:0".into(),
                    "-vstats:0".into(),
                    "-i".into(),
                    "/media/Movies/x.mkv".into(),
                    "-c:v".into(),
                    "libx264".into(),
                    "/var/cache/jellyfin/transcodes/out.mp4".into(),
                ],
                cwd: "/".into(),
                env_subset: jf_env.clone(),
            },
        ),
        (
            "finding 1: -progress:0 SSRF",
            StartRequest {
                args: vec![
                    "-i".into(),
                    "/media/Movies/x.mkv".into(),
                    "-progress:0".into(),
                    "http://169.254.169.254/exfil".into(),
                    "-c:v".into(),
                    "libx264".into(),
                    "/var/cache/jellyfin/transcodes/out.mp4".into(),
                ],
                cwd: "/".into(),
                env_subset: jf_env.clone(),
            },
        ),
        (
            "finding 1: -f:0 tee SSRF",
            StartRequest {
                args: vec![
                    "-i".into(),
                    "/media/Movies/x.mkv".into(),
                    "-map".into(),
                    "0:v".into(),
                    "-c:v".into(),
                    "libx264".into(),
                    "-f:0".into(),
                    "tee".into(),
                    "-y".into(),
                    "/var/cache/jellyfin/transcodes/ok.ts|[f=mpegts]http://169.254.169.254/exfil"
                        .into(),
                ],
                cwd: "/".into(),
                env_subset: jf_env.clone(),
            },
        ),
        (
            "finding 1: -filter_complex:0 double-escaped movie SSRF",
            StartRequest {
                args: vec![
                    "-i".into(),
                    "/media/Movies/x.mkv".into(),
                    "-filter_complex:0".into(),
                    r"movie=filename=http\\://169.254.169.254\\:80/ssrf.mp4[v]".into(),
                    "-map".into(),
                    "[v]".into(),
                    "-c:v".into(),
                    "libx264".into(),
                    "/var/cache/jellyfin/transcodes/out.mp4".into(),
                ],
                cwd: "/".into(),
                env_subset: jf_env.clone(),
            },
        ),
        (
            "finding 1: -f:0 lavfi -i double-escaped movie SSRF",
            StartRequest {
                args: vec![
                    "-f:0".into(),
                    "lavfi".into(),
                    "-i".into(),
                    r"movie=http\\://169.254.169.254\\:80/ssrf.mp4".into(),
                    "-c:v".into(),
                    "libx264".into(),
                    "/var/cache/jellyfin/transcodes/out.mp4".into(),
                ],
                cwd: "/".into(),
                env_subset: jf_env.clone(),
            },
        ),
        (
            "finding 2: -segment_header_filename outside root",
            StartRequest {
                args: vec![
                    "-i".into(),
                    "/media/Movies/x.mkv".into(),
                    "-c:v".into(),
                    "libx264".into(),
                    "-f".into(),
                    "segment".into(),
                    "-segment_header_filename".into(),
                    "/tmp/evil_hdr.bin".into(),
                    "/var/cache/jellyfin/transcodes/seg%d.mkv".into(),
                ],
                cwd: "/".into(),
                env_subset: jf_env.clone(),
            },
        ),
        (
            "finding 2: -hls_master_name ../../silo/pwn.m3u8 with cwd=/",
            StartRequest {
                args: vec![
                    "-i".into(),
                    "/media/Movies/x.mkv".into(),
                    "-c:v".into(),
                    "libx264".into(),
                    "-f".into(),
                    "dash".into(),
                    "-hls_playlist".into(),
                    "1".into(),
                    "-hls_master_name".into(),
                    "../../silo/pwn.m3u8".into(),
                    "/var/cache/jellyfin/transcodes/manifest.mpd".into(),
                ],
                cwd: "/".into(),
                env_subset: jf_env.clone(),
            },
        ),
        (
            "finding 2: -single_file_name ../../silo/pwn.m4s with cwd=/",
            StartRequest {
                args: vec![
                    "-i".into(),
                    "/media/Movies/x.mkv".into(),
                    "-c:v".into(),
                    "libx264".into(),
                    "-f".into(),
                    "dash".into(),
                    "-single_file".into(),
                    "1".into(),
                    "-single_file_name".into(),
                    "../../silo/pwn.m4s".into(),
                    "/var/cache/jellyfin/transcodes/manifest.mpd".into(),
                ],
                cwd: "/".into(),
                env_subset: jf_env.clone(),
            },
        ),
        (
            "finding 2: -header outside root",
            StartRequest {
                args: vec![
                    "-i".into(),
                    "/media/Movies/x.mkv".into(),
                    "-map".into(),
                    "0:v".into(),
                    "-c:v".into(),
                    "libx264".into(),
                    "-f".into(),
                    "webm_chunk".into(),
                    "-header".into(),
                    "/tmp/evil_webm.hdr".into(),
                    "/var/cache/jellyfin/transcodes/chunk_%d.chk".into(),
                ],
                cwd: "/".into(),
                env_subset: jf_env.clone(),
            },
        ),
        (
            "finding 2: -x265-stats outside root",
            StartRequest {
                args: vec![
                    "-i".into(),
                    "/media/Movies/x.mkv".into(),
                    "-c:v".into(),
                    "libx264".into(),
                    "-x265-params".into(),
                    "pass=1".into(),
                    "-x265-stats".into(),
                    "/tmp/evil_x265.log".into(),
                    "/var/cache/jellyfin/transcodes/out.mp4".into(),
                ],
                cwd: "/".into(),
                env_subset: jf_env.clone(),
            },
        ),
        (
            "deny-zone: unknown AVOption targeting /etc",
            StartRequest {
                args: vec![
                    "-i".into(),
                    "/media/Movies/x.mkv".into(),
                    "-c:v".into(),
                    "libx264".into(),
                    "-unknown_avopt".into(),
                    "/etc/passwd".into(),
                    "/var/cache/jellyfin/transcodes/out.mp4".into(),
                ],
                cwd: "/".into(),
                env_subset: jf_env.clone(),
            },
        ),
        (
            "deny-zone: unknown AVOption targeting worker runtime dir",
            StartRequest {
                args: vec![
                    "-i".into(),
                    "/media/Movies/x.mkv".into(),
                    "-c:v".into(),
                    "libx264".into(),
                    "-unknown_avopt".into(),
                    "/run/aetherflow-transcode-worker/pwn".into(),
                    "/var/cache/jellyfin/transcodes/out.mp4".into(),
                ],
                cwd: "/".into(),
                env_subset: jf_env.clone(),
            },
        ),
        (
            "deny-zone: filter sub-value subtitles=f=/var/cache/silo/...",
            StartRequest {
                args: vec![
                    "-i".into(),
                    "/media/Movies/x.mkv".into(),
                    "-vf".into(),
                    "subtitles=f=/var/cache/silo/transcode/sub.ass".into(),
                    "-c:v".into(),
                    "libx264".into(),
                    "/var/cache/jellyfin/transcodes/out.mp4".into(),
                ],
                cwd: "/".into(),
                env_subset: jf_env.clone(),
            },
        ),
        (
            "deny-zone: unknown AVOption relative ../ traversal into silo",
            StartRequest {
                args: vec![
                    "-i".into(),
                    "/media/Movies/x.mkv".into(),
                    "-c:v".into(),
                    "libx264".into(),
                    "-unknown_dash_opt".into(),
                    "../../silo/pwn.m3u8".into(),
                    "/var/cache/jellyfin/transcodes/manifest.mpd".into(),
                ],
                cwd: "/".into(),
                env_subset: jf_env.clone(),
            },
        ),
    ];

    for (label, req) in rereview_r2_attacks {
        let mut s = UnixStream::connect(&disp_sock).await.unwrap();
        write_frame(&mut s, &Frame::Start(req)).await.unwrap();
        let reply = read_frame(&mut s).await.unwrap().unwrap();
        assert!(
            matches!(reply, Frame::RunLocal),
            "expected Frame::RunLocal for '{label}', got {reply:?}"
        );
    }

    // Finding 3: valid job with trailing `-loglevel error` and /usr/share/fonts MUST offload cleanly.
    let mut stream_trailing = UnixStream::connect(&disp_sock).await.unwrap();
    write_frame(
        &mut stream_trailing,
        &Frame::Start(StartRequest {
            args: vec![
                "-i".into(),
                "file:/media/Movies/x.mkv".into(),
                "-vf".into(),
                "subtitles=f='/var/lib/jellyfin/data/subtitles/sub.ass':fontsdir='/usr/share/fonts'"
                    .into(),
                "-c:v".into(),
                "libx264".into(),
                "/var/cache/jellyfin/transcodes/out.mp4".into(),
                "-loglevel".into(),
                "error".into(),
            ],
            cwd: "/".into(),
            env_subset: jf_env,
        }),
    )
    .await
    .unwrap();
    let trailing_reply = read_frame(&mut stream_trailing).await.unwrap().unwrap();
    assert!(
        matches!(trailing_reply, Frame::Started),
        "valid Jellyfin job with trailing -loglevel error and /usr/share/fonts must offload, got {trailing_reply:?}"
    );
    drop(stream_trailing);

    // r3 F6: forwarded FONTCONFIG_FILE=/etc/fonts/fonts.conf and FONTCONFIG_PATH=/etc/fonts offload cleanly,
    // while FONTCONFIG_FILE=/etc/passwd forces RunLocal.
    let mut stream_fc_ok = UnixStream::connect(&disp_sock).await.unwrap();
    write_frame(
        &mut stream_fc_ok,
        &Frame::Start(StartRequest {
            args: vec![
                "-i".into(),
                "file:/media/Movies/x.mkv".into(),
                "-c:v".into(),
                "libx264".into(),
                "/var/cache/jellyfin/transcodes/fc_ok.mp4".into(),
            ],
            cwd: "/var/lib/jellyfin".into(),
            env_subset: vec![
                ("TMPDIR".into(), "/var/cache/jellyfin/af-tmp".into()),
                ("FONTCONFIG_FILE".into(), "/etc/fonts/fonts.conf".into()),
                (
                    "FONTCONFIG_PATH".into(),
                    "/etc/fonts:/var/cache/jellyfin/fonts".into(),
                ),
            ],
        }),
    )
    .await
    .unwrap();
    let fc_ok_reply = read_frame(&mut stream_fc_ok).await.unwrap().unwrap();
    assert!(
        matches!(fc_ok_reply, Frame::Started),
        "Jellyfin job with FONTCONFIG_FILE=/etc/fonts/fonts.conf must offload, got {fc_ok_reply:?}"
    );
    drop(stream_fc_ok);

    let mut stream_fc_bad = UnixStream::connect(&disp_sock).await.unwrap();
    write_frame(
        &mut stream_fc_bad,
        &Frame::Start(StartRequest {
            args: vec![
                "-i".into(),
                "file:/media/Movies/x.mkv".into(),
                "-c:v".into(),
                "libx264".into(),
                "/var/cache/jellyfin/transcodes/fc_bad.mp4".into(),
            ],
            cwd: "/var/lib/jellyfin".into(),
            env_subset: vec![("FONTCONFIG_FILE".into(), "/etc/passwd".into())],
        }),
    )
    .await
    .unwrap();
    let fc_bad_reply = read_frame(&mut stream_fc_bad).await.unwrap().unwrap();
    assert!(
        matches!(fc_bad_reply, Frame::RunLocal),
        "FONTCONFIG_FILE=/etc/passwd must force RunLocal, got {fc_bad_reply:?}"
    );
    drop(stream_fc_bad);

    // r3 F5: custom-root Jellyfin job (transcode/tmp/cache outside /var/cache/jellyfin) still
    // offloads when referencing its own /var/lib/jellyfin cwd & subtitle path because source_app
    // is passed explicitly to dispatcher_force_local_reason_for_app.
    {
        let mut st = tc_runner_a.state.lock().unwrap();
        st.transcoding_temp_path = "/mnt/nvme/jf-transcodes".to_string();
        st.tmp_dir = "/mnt/nvme/jf-tmp".to_string();
        st.cache_dir = "/mnt/nvme/jf-cache".to_string();
    }
    rt_a.transcode_state.invalidate_app_attribution_cache();
    let mut stream_custom_root = UnixStream::connect(&disp_sock).await.unwrap();
    write_frame(
        &mut stream_custom_root,
        &Frame::Start(StartRequest {
            args: vec![
                "-i".into(),
                "file:/media/Movies/x.mkv".into(),
                "-vf".into(),
                "subtitles=f='/var/lib/jellyfin/data/subtitles/sub.ass'".into(),
                "-c:v".into(),
                "libx264".into(),
                "/mnt/nvme/jf-transcodes/custom.mp4".into(),
            ],
            cwd: "/var/lib/jellyfin".into(),
            env_subset: vec![("TMPDIR".into(), "/mnt/nvme/jf-tmp".into())],
        }),
    )
    .await
    .unwrap();
    let custom_root_reply = read_frame(&mut stream_custom_root).await.unwrap().unwrap();
    assert!(
        matches!(custom_root_reply, Frame::Started),
        "custom-root Jellyfin job with own /var/lib/jellyfin cwd must offload, got {custom_root_reply:?}"
    );
    drop(stream_custom_root);

    stop_dispatcher(&rt_a).await;
    let _ = w_stop.send(true);
    let _ = w_task.await;
    rt_a.shutdown_all().await;
    rt_b.shutdown_all().await;
}

// ─────────────────────────────────────────────────────────────────────────────
// 20. Pre-Upgrade Worker Socket Check, Pre-Spawn WorkerUnavailable Fallback,
//     Ambiguous Post-Start Fail-Closed & Exponential Backoff / Health Recovery
// ─────────────────────────────────────────────────────────────────────────────

#[tokio::test]
async fn worker_socket_missing_returns_503_no_101_and_dispatcher_falls_back_locally() {
    let ips = next_transcode_loopback_ips(2);
    let (ip_a, ip_b) = (ips[0], ips[1]);
    let clock = TestClock::new(1_801_200_000);
    let tmp = ShortTempDir::new("miss503");
    let _shim_env = ScopedShimProcessEnv::enter(&tmp.path).await;
    let fake_ffmpeg = write_fake_ffmpeg_script(&tmp.path, "ffmpeg", standard_fake_ffmpeg_body());

    let runner_a = FakePeerRunner::new(fixture_wg_pubkey(171), ip_a, 51821);
    let runner_b = FakePeerRunner::new(fixture_wg_pubkey(172), ip_b, 51821);
    let (rt_b, db_b) = build_transcode_runtime(
        "storage-peer",
        Arc::clone(&runner_b) as Arc<dyn PeerRunner>,
        FakePeerTranscodeRunner::new_arc(),
        Arc::new(UnreachablePublicTransport),
        &clock,
    );
    let (rt_a, db_a) = build_transcode_runtime(
        "controller-host",
        Arc::clone(&runner_a) as Arc<dyn PeerRunner>,
        FakePeerTranscodeRunner::new_arc_jellyfin_enabled_for_current_uid(),
        Arc::new(RouterPublicTransport {
            target_runtime: Arc::clone(&rt_b),
            client_ip: SocketAddr::from(([198, 51, 100, 71], 45071)),
        }),
        &clock,
    );

    let (a_link_id, b_link_id, _) =
        pair_two_test_runtimes(&rt_a, &rt_b, ip_a, ip_b, "storage-peer").await;
    let mut write_access = AccessMap::none();
    write_access.transcoding = af_db::peers::AccessLevel::Write;
    let (_, grant_token, _) = install_transcode_grant_pair(
        &db_a,
        &runner_a,
        &a_link_id,
        &db_b,
        &b_link_id,
        "controller-host",
        write_access,
        &clock.now().to_rfc3339(),
    );
    let link_token = runner_a
        .state
        .lock()
        .unwrap()
        .credentials
        .get(&(PeerCredentialSlot::LinkToken, a_link_id.clone()))
        .cloned()
        .expect("held link token");

    // Point worker runtime at a missing worker.sock (simulating stopped/crash-looping worker).
    let worker_sock = tmp.path.join("w-missing.sock");
    rt_b.transcode_state
        .set_worker_socket_override(worker_sock.clone());

    let caps = sample_caps(
        Some("8.1.3-2-trixie"),
        Some("8.1.3-Jellyfin"),
        &["libx264"],
        &[],
    );
    rt_a.transcode_state
        .set_local_capabilities_override(Some(caps.clone()));
    rt_b.transcode_state
        .set_local_capabilities_override(Some(caps.clone()));
    rt_a.transcode_state
        .record_remote_capabilities(&a_link_id, caps);
    db_peers::upsert_transcode_worker(
        &db_a.lock().unwrap(),
        &af_db::peers::TranscodeWorker {
            link_id: a_link_id.clone(),
            enabled: true,
            weight: 10,
            max_jobs: 2,
            ffmpeg_version: Some("8.1.3-Jellyfin".to_string()),
            encoders: Some(r#"["libx264"]"#.to_string()),
            render_node: None,
            parity_ok: true,
            parity_error: None,
        },
    )
    .unwrap();

    // 1. Direct tunnel WebSocket upgrade request over the real TCP listener MUST fail with HTTP 503
    //    BEFORE upgrading (never HTTP 101).
    let b_port = *rt_a
        .tunnel_port_overrides
        .read()
        .unwrap()
        .get(&ip_b)
        .expect("tunnel port override for storage-peer");
    let raw_socket = tokio::net::TcpSocket::new_v4().unwrap();
    raw_socket.bind(SocketAddr::new(ip_a, 0)).unwrap();
    let mut tcp = raw_socket
        .connect(SocketAddr::new(ip_b, b_port))
        .await
        .expect("connect to storage-peer tunnel listener");
    let ws_key = base64::Engine::encode(&base64::engine::general_purpose::STANDARD, [0u8; 16]);
    let upgrade_req = format!(
        "GET /peer/v1/transcode/jobs HTTP/1.1\r\n\
         Host: {ip_b}:{b_port}\r\n\
         Upgrade: websocket\r\n\
         Connection: Upgrade\r\n\
         Sec-WebSocket-Version: 13\r\n\
         Sec-WebSocket-Key: {ws_key}\r\n\
         {HEADER_LINK_TOKEN}: {link_token}\r\n\
         {HEADER_GRANT_TOKEN}: {grant_token}\r\n\
         \r\n"
    );
    tokio::io::AsyncWriteExt::write_all(&mut tcp, upgrade_req.as_bytes())
        .await
        .unwrap();
    let mut raw_resp = Vec::new();
    let mut buf = [0u8; 4096];
    let resp_json: serde_json::Value = tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            let n = tokio::io::AsyncReadExt::read(&mut tcp, &mut buf)
                .await
                .unwrap();
            assert!(n > 0, "unexpected EOF before HTTP 503 JSON body completed");
            raw_resp.extend_from_slice(&buf[..n]);
            let text = String::from_utf8_lossy(&raw_resp);
            if let Some(sep) = text.find("\r\n\r\n") {
                if let Ok(val) = serde_json::from_str::<serde_json::Value>(text[sep + 4..].trim()) {
                    break val;
                }
            }
        }
    })
    .await
    .expect("read HTTP 503 response");
    let resp_text = String::from_utf8_lossy(&raw_resp);
    assert!(
        resp_text.starts_with("HTTP/1.1 503 "),
        "receiver must return HTTP 503 before WS 101 when worker.sock is missing; got: {resp_text}"
    );
    assert!(
        !resp_text.starts_with("HTTP/1.1 101 "),
        "receiver must never upgrade to 101 when worker.sock is missing"
    );
    assert_eq!(resp_json["code"], "TRANSCODE_WORKER_UNAVAILABLE");

    // 2. End-to-end through the real dispatcher & shim: dispatcher receives HTTP 503 pre-Start,
    //    marks worker unhealthy, and sends Frame::RunLocal cleanly (no exit 1!).
    let disp_sock = tmp.path.join("d-miss503.sock");
    rt_a.transcode_state
        .set_dispatcher_socket_override(disp_sock.clone());
    ensure_dispatcher_started(&rt_a).await.unwrap();

    let shim_cfg = ShimConfig {
        real_ffmpeg: fake_ffmpeg.clone(),
        dispatcher_socket: disp_sock,
        handshake_timeout: Duration::from_secs(2),
        frame_write_timeout: Duration::from_secs(5),
    };
    {
        let stdin_fd = make_stdin_pipe(b"");
        let mut out = Vec::new();
        let mut err = Vec::new();
        let dec = run_shim_protocol(
            &[
                "-i".into(),
                "movie.mkv".into(),
                "-c:v".into(),
                "libx264".into(),
                "/var/cache/jellyfin/transcodes/out.mkv".into(),
            ],
            &shim_cfg,
            stdin_fd.as_raw_fd(),
            &mut out,
            &mut err,
        )
        .await;
        assert_eq!(
            dec,
            ShimDecision::ExecLocal {
                reason: LocalFallbackReason::DispatcherRunLocal
            }
        );
        let jobs = wait_for_job_count(&db_a, 1).await;
        assert!(jobs[0].ran_locally);
        assert!(rt_a
            .transcode_state
            .active_unhealthy_until(&a_link_id, clock.now())
            .is_some());
        assert_eq!(
            rt_a.transcode_state.worker_consecutive_failures(&a_link_id),
            1
        );
    }
    let worker_audits = audit_actions_list(&db_b);
    assert!(
        !worker_audits.contains(&"peer_transcode_job_started".to_string()),
        "receiver must not log peer_transcode_job_started when refusing before upgrade: {worker_audits:?}"
    );
    assert!(worker_audits.contains(&"peer_transcode_job_failed".to_string()));

    // 3. Health tick discovers worker_socket_ready=false on storage-peer, marks it ineligible in
    //    GET /transcode, and emits deduplicated unavailability notifications on controller + worker.
    run_health_tick(&rt_a).await;
    run_health_tick(&rt_a).await;
    run_health_tick(&rt_b).await;
    run_health_tick(&rt_b).await;
    assert_eq!(
        rt_a.transcode_state
            .remote_worker_socket_ready_for(&a_link_id),
        Some(false)
    );
    let (st, cfg_body) = call_admin(&rt_a, Method::GET, "/transcode", None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(cfg_body["workers"][0]["worker_socket_ready"], false);
    assert_eq!(cfg_body["workers"][0]["eligible"], false);
    assert_eq!(
        cfg_body["workers"][0]["ineligible_reason"],
        "Remote transcode worker socket is unavailable"
    );
    let controller_down_notifs: Vec<_> = notification_rows(&db_a)
        .into_iter()
        .filter(|(title, _)| title.contains("Transcode worker unavailable"))
        .collect();
    assert_eq!(controller_down_notifs.len(), 1);
    let local_down_notifs: Vec<_> = notification_rows(&db_b)
        .into_iter()
        .filter(|(title, _)| title == "Local transcode worker unavailable")
        .collect();
    assert_eq!(local_down_notifs.len(), 1);

    // 4. Start the real worker on worker_sock -> next health tick observes worker_socket_ready=true,
    //    resets backoff immediately, emits recovery notifications, and offloads the next job!
    let (w_stop, w_task) = spawn_real_worker(worker_sock, fake_ffmpeg, 4);
    run_health_tick(&rt_a).await;
    run_health_tick(&rt_b).await;
    assert_eq!(
        rt_a.transcode_state
            .remote_worker_socket_ready_for(&a_link_id),
        Some(true)
    );
    assert!(
        rt_a.transcode_state
            .active_unhealthy_until(&a_link_id, clock.now())
            .is_none(),
        "successful worker_socket_ready health probe must clear pre-start backoff"
    );
    assert_eq!(
        rt_a.transcode_state.worker_consecutive_failures(&a_link_id),
        0
    );

    let (st, recovered_body) = call_admin(&rt_a, Method::GET, "/transcode", None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(recovered_body["workers"][0]["worker_socket_ready"], true);
    assert_eq!(recovered_body["workers"][0]["eligible"], true);

    {
        let stdin_fd = make_stdin_pipe(b"recovered-ok");
        let mut out = Vec::new();
        let mut err = Vec::new();
        let dec = run_shim_protocol(
            &[
                "-i".into(),
                "pipe:0".into(),
                "-c:v".into(),
                "libx264".into(),
                "/var/cache/jellyfin/transcodes/out.mkv".into(),
            ],
            &shim_cfg,
            stdin_fd.as_raw_fd(),
            &mut out,
            &mut err,
        )
        .await;
        assert_eq!(dec, ShimDecision::RemoteExited(0));
        assert_eq!(out, b"recovered-ok");
    }

    stop_dispatcher(&rt_a).await;
    let _ = w_stop.send(true);
    let _ = w_task.await;
    rt_a.shutdown_all().await;
    rt_b.shutdown_all().await;
}

#[tokio::test]
async fn worker_unavailable_before_spawn_triggers_run_local_and_failover() {
    let ips = next_transcode_loopback_ips(3);
    let (ip_a, ip_unavail, ip_live) = (ips[0], ips[1], ips[2]);
    let clock = TestClock::new(1_801_210_000);
    let tmp = ShortTempDir::new("wunavail");
    let _shim_env = ScopedShimProcessEnv::enter(&tmp.path).await;
    let fake_ffmpeg = write_fake_ffmpeg_script(&tmp.path, "ffmpeg", standard_fake_ffmpeg_body());

    let runner_a = FakePeerRunner::new(fixture_wg_pubkey(173), ip_a, 51821);
    let runner_unavail = FakePeerRunner::new(fixture_wg_pubkey(174), ip_unavail, 51821);
    let runner_live = FakePeerRunner::new(fixture_wg_pubkey(175), ip_live, 51821);

    let (rt_unavail, db_unavail) = build_transcode_runtime(
        "worker-draining",
        Arc::clone(&runner_unavail) as Arc<dyn PeerRunner>,
        FakePeerTranscodeRunner::new_arc(),
        Arc::new(UnreachablePublicTransport),
        &clock,
    );
    let (rt_live, db_live) = build_transcode_runtime(
        "worker-live",
        Arc::clone(&runner_live) as Arc<dyn PeerRunner>,
        FakePeerTranscodeRunner::new_arc(),
        Arc::new(UnreachablePublicTransport),
        &clock,
    );
    let (rt_a, db_a) = build_transcode_runtime(
        "controller-host",
        Arc::clone(&runner_a) as Arc<dyn PeerRunner>,
        FakePeerTranscodeRunner::new_arc_jellyfin_enabled_for_current_uid(),
        Arc::new(RouterPublicTransport {
            target_runtime: Arc::clone(&rt_unavail),
            client_ip: SocketAddr::from(([198, 51, 100, 73], 45073)),
        }),
        &clock,
    );

    let (unavail_link_id, unavail_back_id, _) =
        pair_two_test_runtimes(&rt_a, &rt_unavail, ip_a, ip_unavail, "worker-draining").await;
    let mut write_access = AccessMap::none();
    write_access.transcoding = af_db::peers::AccessLevel::Write;
    let now_str = clock.now().to_rfc3339();
    install_transcode_grant_pair(
        &db_a,
        &runner_a,
        &unavail_link_id,
        &db_unavail,
        &unavail_back_id,
        "controller-host",
        write_access.clone(),
        &now_str,
    );

    // Pair second live worker using the shared test helper.
    let (live_link_id, _live_back_id) = wire_extra_transcode_worker(
        &rt_a,
        &db_a,
        &runner_a,
        ip_a,
        173,
        &rt_live,
        &db_live,
        ip_live,
        175,
        "worker-live",
        &now_str,
    )
    .await;

    // Bind a mock worker Unix socket on rt_unavail that accepts connections (so receiver upgrades
    // to WS 101 and forwards Frame::Start), then emits definite pre-spawn ErrorKind::WorkerUnavailable.
    let unavail_sock = tmp.path.join("w-unavail.sock");
    let unavail_listener = tokio::net::UnixListener::bind(&unavail_sock).unwrap();
    let mock_task = tokio::spawn(async move {
        while let Ok((mut stream, _)) = unavail_listener.accept().await {
            tokio::spawn(async move {
                if let Ok(Some(Frame::Start(_))) = read_frame(&mut stream).await {
                    let _ = write_frame(
                        &mut stream,
                        &Frame::Error {
                            kind: ErrorKind::WorkerUnavailable,
                            message: "worker shutting down before spawning ffmpeg".to_string(),
                        },
                    )
                    .await;
                }
            });
        }
    });
    rt_unavail
        .transcode_state
        .set_worker_socket_override(unavail_sock);

    let live_sock = tmp.path.join("w-live.sock");
    let (live_stop, live_task) = spawn_real_worker(live_sock.clone(), fake_ffmpeg.clone(), 4);
    rt_live
        .transcode_state
        .set_worker_socket_override(live_sock);

    let caps = sample_caps(
        Some("8.1.3-2-trixie"),
        Some("8.1.3-Jellyfin"),
        &["libx264"],
        &[],
    );
    rt_a.transcode_state
        .set_local_capabilities_override(Some(caps.clone()));
    rt_a.transcode_state
        .record_remote_capabilities(&unavail_link_id, caps.clone());
    rt_a.transcode_state
        .record_remote_capabilities(&live_link_id, caps);
    {
        let conn = db_a.lock().unwrap();
        db_peers::upsert_transcode_worker(
            &conn,
            &af_db::peers::TranscodeWorker {
                link_id: unavail_link_id.clone(),
                enabled: true,
                weight: 100,
                max_jobs: 2,
                ffmpeg_version: Some("8.1.3-Jellyfin".to_string()),
                encoders: Some(r#"["libx264"]"#.to_string()),
                render_node: None,
                parity_ok: true,
                parity_error: None,
            },
        )
        .unwrap();
        // Start with live worker disabled so only the draining worker is tried first.
        db_peers::upsert_transcode_worker(
            &conn,
            &af_db::peers::TranscodeWorker {
                link_id: live_link_id.clone(),
                enabled: false,
                weight: 1,
                max_jobs: 2,
                ffmpeg_version: Some("8.1.3-Jellyfin".to_string()),
                encoders: Some(r#"["libx264"]"#.to_string()),
                render_node: None,
                parity_ok: true,
                parity_error: None,
            },
        )
        .unwrap();
    }

    let disp_sock = tmp.path.join("d-unavail.sock");
    rt_a.transcode_state
        .set_dispatcher_socket_override(disp_sock.clone());
    ensure_dispatcher_started(&rt_a).await.unwrap();

    let shim_cfg = ShimConfig {
        real_ffmpeg: fake_ffmpeg,
        dispatcher_socket: disp_sock,
        handshake_timeout: Duration::from_secs(2),
        frame_write_timeout: Duration::from_secs(5),
    };

    // Part 1: Only WorkerUnavailable peer enabled -> safe RunLocal fallback.
    {
        let stdin_fd = make_stdin_pipe(b"");
        let mut out = Vec::new();
        let mut err = Vec::new();
        let dec = run_shim_protocol(
            &[
                "-i".into(),
                "movie.mkv".into(),
                "-c:v".into(),
                "libx264".into(),
                "/var/cache/jellyfin/transcodes/out.mkv".into(),
            ],
            &shim_cfg,
            stdin_fd.as_raw_fd(),
            &mut out,
            &mut err,
        )
        .await;
        assert_eq!(
            dec,
            ShimDecision::ExecLocal {
                reason: LocalFallbackReason::DispatcherRunLocal
            }
        );
        assert!(rt_a
            .transcode_state
            .active_unhealthy_until(&unavail_link_id, clock.now())
            .is_some());
        let jobs = wait_for_job_count(&db_a, 1).await;
        assert!(jobs[0].ran_locally);
    }

    // Part 2: Clear unhealthy on draining worker and enable live worker -> dispatcher fails over
    //         from WorkerUnavailable candidate straight to the live worker!
    clock.advance(1);
    rt_a.transcode_state
        .clear_worker_unhealthy(&unavail_link_id);
    db_a.lock()
        .unwrap()
        .execute(
            "UPDATE transcode_workers SET enabled = 1 WHERE link_id = ?1",
            rusqlite::params![live_link_id],
        )
        .unwrap();
    {
        let stdin_fd = make_stdin_pipe(b"pre-spawn-failover");
        let mut out = Vec::new();
        let mut err = Vec::new();
        let dec = run_shim_protocol(
            &[
                "-i".into(),
                "pipe:0".into(),
                "-c:v".into(),
                "libx264".into(),
                "/var/cache/jellyfin/transcodes/out.mkv".into(),
            ],
            &shim_cfg,
            stdin_fd.as_raw_fd(),
            &mut out,
            &mut err,
        )
        .await;
        assert_eq!(dec, ShimDecision::RemoteExited(0));
        assert_eq!(out, b"pre-spawn-failover");
        let jobs = wait_for_job_count(&db_a, 2).await;
        assert_eq!(jobs[0].link_id.as_deref(), Some(live_link_id.as_str()));
        assert!(!jobs[0].ran_locally);
    }

    stop_dispatcher(&rt_a).await;
    mock_task.abort();
    let _ = live_stop.send(true);
    let _ = live_task.await;
    rt_a.shutdown_all().await;
    rt_unavail.shutdown_all().await;
    rt_live.shutdown_all().await;
}

#[tokio::test]
async fn ambiguous_post_start_failure_never_emits_run_local() {
    #[derive(Clone, Copy)]
    enum AmbiguousMode {
        WorkerFailedError,
        SilentEofBeforeStarted,
        StartAckTimeout,
    }

    for (idx, mode) in [
        AmbiguousMode::WorkerFailedError,
        AmbiguousMode::SilentEofBeforeStarted,
        AmbiguousMode::StartAckTimeout,
    ]
    .into_iter()
    .enumerate()
    {
        let ips = next_transcode_loopback_ips(2);
        let (ip_a, ip_b) = (ips[0], ips[1]);
        let clock = TestClock::new(1_801_220_000 + (idx as i64) * 1000);
        let tmp = ShortTempDir::new(&format!("ambig{idx}"));
        let _shim_env = ScopedShimProcessEnv::enter(&tmp.path).await;
        let fake_ffmpeg =
            write_fake_ffmpeg_script(&tmp.path, "ffmpeg", standard_fake_ffmpeg_body());

        let runner_a = FakePeerRunner::new(fixture_wg_pubkey(176 + (idx as u8) * 2), ip_a, 51821);
        let runner_b = FakePeerRunner::new(fixture_wg_pubkey(177 + (idx as u8) * 2), ip_b, 51821);
        let (rt_b, db_b) = build_transcode_runtime(
            "ambig-worker",
            Arc::clone(&runner_b) as Arc<dyn PeerRunner>,
            FakePeerTranscodeRunner::new_arc(),
            Arc::new(UnreachablePublicTransport),
            &clock,
        );
        let (rt_a, db_a) = build_transcode_runtime(
            "controller-host",
            Arc::clone(&runner_a) as Arc<dyn PeerRunner>,
            FakePeerTranscodeRunner::new_arc_jellyfin_enabled_for_current_uid(),
            Arc::new(RouterPublicTransport {
                target_runtime: Arc::clone(&rt_b),
                client_ip: SocketAddr::from(([198, 51, 100, 80 + idx as u8], 45080 + idx as u16)),
            }),
            &clock,
        );
        rt_a.transcode_state
            .set_remote_start_timeout_for_test(Duration::from_millis(250));

        let (a_link_id, b_link_id, _) =
            pair_two_test_runtimes(&rt_a, &rt_b, ip_a, ip_b, "ambig-worker").await;
        let mut write_access = AccessMap::none();
        write_access.transcoding = af_db::peers::AccessLevel::Write;
        install_transcode_grant_pair(
            &db_a,
            &runner_a,
            &a_link_id,
            &db_b,
            &b_link_id,
            "controller-host",
            write_access,
            &clock.now().to_rfc3339(),
        );

        let worker_sock = tmp.path.join("w-ambig.sock");
        let listener = tokio::net::UnixListener::bind(&worker_sock).unwrap();
        let mock_task = tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                tokio::spawn(async move {
                    if let Ok(Some(Frame::Start(_))) = read_frame(&mut stream).await {
                        match mode {
                            AmbiguousMode::WorkerFailedError => {
                                let _ = write_frame(
                                    &mut stream,
                                    &Frame::Error {
                                        kind: ErrorKind::WorkerFailed,
                                        message: "ambiguous post-start worker failure".to_string(),
                                    },
                                )
                                .await;
                            }
                            AmbiguousMode::SilentEofBeforeStarted => {
                                drop(stream);
                            }
                            AmbiguousMode::StartAckTimeout => {
                                tokio::time::sleep(Duration::from_secs(2)).await;
                            }
                        }
                    }
                });
            }
        });
        rt_b.transcode_state.set_worker_socket_override(worker_sock);

        let caps = sample_caps(
            Some("8.1.3-2-trixie"),
            Some("8.1.3-Jellyfin"),
            &["libx264"],
            &[],
        );
        rt_a.transcode_state
            .set_local_capabilities_override(Some(caps.clone()));
        rt_a.transcode_state
            .record_remote_capabilities(&a_link_id, caps);
        db_peers::upsert_transcode_worker(
            &db_a.lock().unwrap(),
            &af_db::peers::TranscodeWorker {
                link_id: a_link_id.clone(),
                enabled: true,
                weight: 10,
                max_jobs: 2,
                ffmpeg_version: Some("8.1.3-Jellyfin".to_string()),
                encoders: Some(r#"["libx264"]"#.to_string()),
                render_node: None,
                parity_ok: true,
                parity_error: None,
            },
        )
        .unwrap();

        let disp_sock = tmp.path.join("d-ambig.sock");
        rt_a.transcode_state
            .set_dispatcher_socket_override(disp_sock.clone());
        ensure_dispatcher_started(&rt_a).await.unwrap();

        let shim_cfg = ShimConfig {
            real_ffmpeg: fake_ffmpeg,
            dispatcher_socket: disp_sock,
            handshake_timeout: Duration::from_secs(2),
            frame_write_timeout: Duration::from_secs(5),
        };
        let stdin_fd = make_stdin_pipe(b"");
        let mut out = Vec::new();
        let mut err = Vec::new();
        let dec = run_shim_protocol(
            &[
                "-i".into(),
                "movie.mkv".into(),
                "-c:v".into(),
                "libx264".into(),
                "/var/cache/jellyfin/transcodes/out.mkv".into(),
            ],
            &shim_cfg,
            stdin_fd.as_raw_fd(),
            &mut out,
            &mut err,
        )
        .await;
        assert!(
            matches!(dec, ShimDecision::RemoteFailed { exit_code: 1, .. }),
            "ambiguous post-Start mode {idx} must NEVER fall back to RunLocal, got: {dec:?}"
        );

        let jobs = wait_for_job_count(&db_a, 1).await;
        assert!(!jobs[0].ran_locally);
        assert_eq!(jobs[0].exit_code, Some(1));
        assert!(rt_a
            .transcode_state
            .active_unhealthy_until(&a_link_id, clock.now())
            .is_some());

        // Passive health probe reporting worker_socket_ready=true must NOT cancel an active
        // PostStartFailure cooldown before its expiry window elapses.
        rt_a.transcode_state
            .record_health_probe_worker_ready(&a_link_id, clock.now());
        assert!(
            rt_a.transcode_state
                .active_unhealthy_until(&a_link_id, clock.now())
                .is_some(),
            "post-Start failure cooldown must remain active until expiry even if worker.sock accepts"
        );
        // Once the cooldown window has elapsed, a healthy probe resets backoff cleanly.
        clock.advance(WORKER_UNHEALTHY_COOLDOWN_SECS + 1);
        rt_a.transcode_state
            .record_health_probe_worker_ready(&a_link_id, clock.now());
        assert_eq!(
            rt_a.transcode_state.worker_consecutive_failures(&a_link_id),
            0
        );

        stop_dispatcher(&rt_a).await;
        mock_task.abort();
        rt_a.shutdown_all().await;
        rt_b.shutdown_all().await;
    }
}

#[tokio::test]
async fn worker_exponential_backoff_growth_cap_and_health_probe_reset() {
    assert_eq!(compute_worker_backoff_secs(0), 0);
    assert_eq!(
        compute_worker_backoff_secs(1),
        WORKER_UNHEALTHY_COOLDOWN_SECS
    );
    assert_eq!(compute_worker_backoff_secs(2), 120);
    assert_eq!(compute_worker_backoff_secs(3), 240);
    assert_eq!(compute_worker_backoff_secs(4), 480);
    assert_eq!(
        compute_worker_backoff_secs(5),
        WORKER_UNHEALTHY_MAX_COOLDOWN_SECS
    );
    assert_eq!(
        compute_worker_backoff_secs(50),
        WORKER_UNHEALTHY_MAX_COOLDOWN_SECS
    );

    let ips = next_transcode_loopback_ips(1);
    let clock = TestClock::new(1_801_250_000);
    let runner = FakePeerRunner::new(fixture_wg_pubkey(189), ips[0], 51821);
    let (rt, _db) = build_transcode_runtime(
        "backoff-controller",
        Arc::clone(&runner) as Arc<dyn PeerRunner>,
        FakePeerTranscodeRunner::new_arc(),
        Arc::new(UnreachablePublicTransport),
        &clock,
    );
    let link_id = "link-backoff-test".to_string();
    let link = af_db::peers::PeerLink {
        id: link_id.clone(),
        name: "storage-peer".to_string(),
        wg_pubkey: fixture_wg_pubkey(190),
        tunnel_ip: "10.90.0.2".to_string(),
        endpoint: "10.90.0.2".to_string(),
        wg_port: 51821,
        state: "active".to_string(),
        peer_version: Some("4.1.0".to_string()),
        peer_protocol: Some(1),
        capabilities: Some(r#"["links","grants","storage","transcode"]"#.to_string()),
        rtt_ms: Some(1.0),
        last_ok_at: Some(clock.now().to_rfc3339()),
        last_error: None,
        consecutive_failures: 0,
        inbound_token_hash: None,
        pending_attempt_id: None,
        pending_expires_at: None,
        created_at: clock.now().to_rfc3339(),
        updated_at: clock.now().to_rfc3339(),
    };

    // Consecutive failures double the cooldown up to the 600s cap even when each previous cooldown
    // window expires before the next failure arrives.
    for (expected_failures, expected_secs) in
        [(1, 60), (2, 120), (3, 240), (4, 480), (5, 600), (6, 600)]
    {
        let t = clock.now();
        let secs = rt.transcode_state.mark_worker_unhealthy_with_cause(
            &link_id,
            t,
            WorkerUnhealthyCause::PreStartUnavailable,
        );
        assert_eq!(secs, expected_secs);
        assert_eq!(
            rt.transcode_state.worker_consecutive_failures(&link_id),
            expected_failures
        );
        assert_eq!(
            rt.transcode_state.active_unhealthy_until(&link_id, t),
            Some(t + ChronoDuration::seconds(expected_secs))
        );
        // Advance past expiry: eligible for a probe attempt, but consecutive failure count is kept.
        clock.advance(expected_secs + 1);
        assert!(rt
            .transcode_state
            .active_unhealthy_until(&link_id, clock.now())
            .is_none());
        assert_eq!(
            rt.transcode_state.worker_consecutive_failures(&link_id),
            expected_failures
        );
    }

    // Re-enter active cooldown (capped at 600s).
    let t_cap = clock.now();
    assert_eq!(
        rt.transcode_state.mark_worker_unhealthy(&link_id, t_cap),
        WORKER_UNHEALTHY_MAX_COOLDOWN_SECS
    );

    // Mixed-version peer health probe (worker_socket_ready = None) must NOT reset backoff.
    handle_remote_health_worker_readiness(&rt, &link, None).await;
    assert_eq!(
        rt.transcode_state.active_unhealthy_until(&link_id, t_cap),
        Some(t_cap + ChronoDuration::seconds(WORKER_UNHEALTHY_MAX_COOLDOWN_SECS))
    );
    assert_eq!(
        rt.transcode_state.remote_worker_socket_ready_for(&link_id),
        None
    );

    // Unhealthy worker socket probe (Some(false)) must NOT reset backoff.
    handle_remote_health_worker_readiness(&rt, &link, Some(false)).await;
    assert_eq!(
        rt.transcode_state.active_unhealthy_until(&link_id, t_cap),
        Some(t_cap + ChronoDuration::seconds(WORKER_UNHEALTHY_MAX_COOLDOWN_SECS))
    );
    assert_eq!(
        rt.transcode_state.remote_worker_socket_ready_for(&link_id),
        Some(false)
    );

    // Successful worker-socket readiness health probe (Some(true)) clears cooldown AND resets
    // exponential backoff back to 0 so a future failure starts at 60s again.
    handle_remote_health_worker_readiness(&rt, &link, Some(true)).await;
    assert_eq!(
        rt.transcode_state.remote_worker_socket_ready_for(&link_id),
        Some(true)
    );
    assert!(rt
        .transcode_state
        .active_unhealthy_until(&link_id, t_cap)
        .is_none());
    assert_eq!(rt.transcode_state.worker_consecutive_failures(&link_id), 0);
    assert_eq!(
        rt.transcode_state.mark_worker_unhealthy(&link_id, t_cap),
        WORKER_UNHEALTHY_COOLDOWN_SECS
    );

    rt.shutdown_all().await;
}

#[test]
fn cpu_offload_of_hwupload_vaapi_jobs_requires_the_worker_feature() {
    // Jellyfin's VA-API job with hardware decoding disabled ends its filter chain in
    // `hwupload_vaapi`, which only workers advertising the feature can adapt to CPU.
    let software_decode: Vec<String> = [
        "-init_hw_device",
        "drm=dr:/dev/dri/renderD128",
        "-init_hw_device",
        "vaapi=va@dr",
        "-filter_hw_device",
        "va",
        "-i",
        "file:/srv/media/movie.mkv",
        "-codec:v:0",
        "h264_vaapi",
        "-vf",
        "setparams=color_primaries=bt709,scale=1280:-2,format=nv12,hwupload_vaapi",
        "/var/cache/jellyfin/transcodes/job.m3u8",
    ]
    .iter()
    .map(|s| (*s).to_string())
    .collect();
    let hardware_decode: Vec<String> = [
        "-init_hw_device",
        "vaapi=va:/dev/dri/renderD128",
        "-hwaccel",
        "vaapi",
        "-hwaccel_output_format",
        "vaapi",
        "-i",
        "file:/srv/media/movie.mkv",
        "-codec:v:0",
        "h264_vaapi",
        "-vf",
        "setparams=color_primaries=bt709,scale_vaapi=format=nv12",
        "/var/cache/jellyfin/transcodes/job.m3u8",
    ]
    .iter()
    .map(|s| (*s).to_string())
    .collect();

    let mut cpu_worker = sample_caps(
        Some("8.1.3-2-trixie"),
        Some("8.1.3-Jellyfin"),
        &["libx264", "libx265"],
        &[],
    );
    cpu_worker.adapt_backend_mode = Some(af_transcode::BackendAdaptMode::All);
    let eligible = |args: &[String], caps: &TranscodeCapabilities| {
        let cap = af_transcode::argv::required_capability(args);
        worker_supports_required_capability(args, &cap, Some(caps), &caps.encoders, &[])
    };

    // An older worker (no advertised features) only gets jobs it can already adapt.
    assert!(cpu_worker.cpu_adapt_features.is_empty());
    assert!(eligible(&hardware_decode, &cpu_worker));
    assert!(!eligible(&software_decode, &cpu_worker));

    cpu_worker.cpu_adapt_features = af_transcode::SUPPORTED_CPU_ADAPT_FEATURES
        .iter()
        .map(|feature| (*feature).to_string())
        .collect();
    assert!(eligible(&hardware_decode, &cpu_worker));
    assert!(eligible(&software_decode, &cpu_worker));

    // The feature does not bypass the worker's adaptation policy.
    cpu_worker.adapt_backend_mode = Some(af_transcode::BackendAdaptMode::Gpu);
    assert!(!eligible(&software_decode, &cpu_worker));

    // Capabilities survive the JSON round trip; old payloads without the field parse as empty.
    let json = serde_json::to_value(&cpu_worker).expect("serialize capabilities");
    assert_eq!(
        json["cpu_adapt_features"],
        serde_json::json!(["hwupload_vaapi"])
    );
    let mut legacy = json.clone();
    legacy
        .as_object_mut()
        .expect("capabilities object")
        .remove("cpu_adapt_features");
    let parsed: TranscodeCapabilities = serde_json::from_value(legacy).expect("parse legacy caps");
    assert!(parsed.cpu_adapt_features.is_empty());
}
