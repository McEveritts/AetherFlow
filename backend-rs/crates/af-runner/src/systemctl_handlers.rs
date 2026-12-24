use super::*;

/// Schedule core restarts independently so killing the API/runner does not kill
/// the response reporting acceptance. Completion remains a status/readiness check.
pub(crate) fn deferred_restart_arguments(service: &str) -> Result<Vec<String>, String> {
    let service = service.trim_end_matches(".service");
    if !matches!(service, "aetherflow-api" | "aetherflow-runner") {
        return Err("Deferred restart is restricted to core API/runner services".into());
    }
    Ok(vec![
        format!(
            "--unit={}",
            build_self_update_transient_unit_name("restart", service)
        ),
        "--on-active=2s".into(),
        "--timer-property=AccuracySec=100ms".into(),
        "--timer-property=RemainAfterElapse=no".into(),
        "--collect".into(),
        "--quiet".into(),
        "--".into(),
        "/bin/bash".into(),
        "-c".into(),
        include_str!("core_restart_worker.sh").into(),
        "aetherflow-core-restart".into(),
        service.into(),
    ])
}

/// Unit name as the managed-unit checks compare it.
fn normalized_unit_name(raw: &str) -> String {
    raw.trim()
        .trim_end_matches(".service")
        .trim_end_matches(".timer")
        .trim_end_matches(".socket")
        .to_ascii_lowercase()
}

/// A file changed this recently can change again without a new timestamp, so its
/// parsed form is not kept. Covers file systems with one-second timestamps.
const CATALOG_SETTLE_TIME: Duration = Duration::from_secs(2);

/// One path component, by everything the config loader checks about it.
#[derive(PartialEq, Eq)]
struct PathComponentIdentity {
    device: u64,
    inode: u64,
    mode: u32,
    owner: (u32, u32),
}

#[derive(PartialEq, Eq)]
struct FileVersion {
    length: u64,
    links: u64,
    modified: (i64, i64),
    changed: (i64, i64),
}

/// A config path as it is on disk now. `version` is `None` if there is no file.
#[derive(PartialEq, Eq)]
struct ConfigCandidate {
    path: PathBuf,
    components: Vec<PathComponentIdentity>,
    version: Option<FileVersion>,
}

impl ConfigCandidate {
    /// `None` for anything the loader could refuse, such as a symlink. Those
    /// paths are never cached: the loader decides about them on every call.
    fn inspect(path: PathBuf) -> Option<Self> {
        use std::os::unix::fs::MetadataExt;

        let physical = resolve_non_root_leading_parent_dirs(&path).ok()?;
        let physical = resolve_managed_current_release_path(&physical).ok()?;
        if physical
            .components()
            .any(|part| matches!(part, std::path::Component::ParentDir))
        {
            return None;
        }
        let mut prefixes: Vec<&Path> = physical.ancestors().collect();
        prefixes.reverse();
        let mut components = Vec::with_capacity(prefixes.len());
        let mut version = None;
        for prefix in prefixes {
            let is_file = prefix == physical.as_ref();
            let prefix = if prefix.as_os_str().is_empty() {
                Path::new(".")
            } else {
                prefix
            };
            let metadata = match fs::symlink_metadata(prefix) {
                Ok(metadata) => metadata,
                Err(error) if is_missing_config_candidate(&error) => break,
                Err(_) => return None,
            };
            if metadata.file_type().is_symlink() || (is_file && !metadata.is_file()) {
                return None;
            }
            components.push(PathComponentIdentity {
                device: metadata.dev(),
                inode: metadata.ino(),
                mode: metadata.mode(),
                owner: (metadata.uid(), metadata.gid()),
            });
            if is_file {
                version = Some(FileVersion {
                    length: metadata.len(),
                    links: metadata.nlink(),
                    modified: (metadata.mtime(), metadata.mtime_nsec()),
                    changed: (metadata.ctime(), metadata.ctime_nsec()),
                });
            }
        }
        Some(Self {
            path,
            components,
            version,
        })
    }

    fn is_settled(&self) -> bool {
        let Some(version) = &self.version else {
            return true;
        };
        let changed = Duration::new(
            u64::try_from(version.changed.0).unwrap_or(u64::MAX),
            u32::try_from(version.changed.1).unwrap_or(0),
        );
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .is_ok_and(|now| now.saturating_sub(changed) >= CATALOG_SETTLE_TIME)
    }
}

/// The unit names in one catalog file, parsed once per version of that file.
///
/// Every lookup inspects the paths the loader would try, so a changed
/// environment variable, an edited or replaced file, a changed owner or mode and
/// a new file earlier in the search order all miss the cache.
struct ManagedUnitCatalog {
    env_var: &'static str,
    filename: &'static str,
    embedded: &'static str,
    unit_names: fn(&str) -> HashSet<String>,
    cached: std::sync::RwLock<Option<(Vec<ConfigCandidate>, HashSet<String>)>>,
}

static PACKAGE_UNITS: ManagedUnitCatalog = ManagedUnitCatalog::new(
    "AETHERFLOW_PACKAGES_CONFIG",
    "packages.json",
    EMBEDDED_PACKAGES_JSON,
    package_unit_names,
);
static AUTOMATION_UNITS: ManagedUnitCatalog = ManagedUnitCatalog::new(
    "AETHERFLOW_PACKAGE_AUTOMATION_CONFIG",
    "package_automation.json",
    EMBEDDED_AUTOMATION_JSON,
    automation_unit_names,
);

fn package_unit_names(raw: &str) -> HashSet<String> {
    let packages: Vec<Package> = serde_json::from_str(raw).unwrap_or_default();
    packages
        .iter()
        .flat_map(|package| {
            [&package.name, &package.service_name]
                .into_iter()
                .chain(&package.sandbox_service_ids)
        })
        .map(|name| normalized_unit_name(name))
        .collect()
}

fn automation_unit_names(raw: &str) -> HashSet<String> {
    let automation: HashMap<String, PackageAutomation> =
        serde_json::from_str(raw).unwrap_or_default();
    automation
        .iter()
        .flat_map(|(package_id, entry)| {
            std::iter::once(package_id).chain(&entry.sandbox_service_ids)
        })
        .map(|name| normalized_unit_name(name))
        .collect()
}

impl ManagedUnitCatalog {
    const fn new(
        env_var: &'static str,
        filename: &'static str,
        embedded: &'static str,
        unit_names: fn(&str) -> HashSet<String>,
    ) -> Self {
        Self {
            env_var,
            filename,
            embedded,
            unit_names,
            cached: std::sync::RwLock::new(None),
        }
    }

    /// Every path the loader would try, up to the first file. Ends without a
    /// file if the embedded catalog applies.
    fn inspect(&self) -> Option<Vec<ConfigCandidate>> {
        if let Ok(explicit) = env::var(self.env_var) {
            let explicit = explicit.trim();
            if !explicit.is_empty() {
                // The loader has no fallback for an explicit path.
                return ConfigCandidate::inspect(explicit.into())
                    .filter(|candidate| candidate.version.is_some())
                    .map(|candidate| vec![candidate]);
            }
        }
        let mut inspected = Vec::new();
        for path in canonical_config_candidates(self.filename) {
            let candidate = ConfigCandidate::inspect(path)?;
            let found = candidate.version.is_some();
            inspected.push(candidate);
            if found {
                break;
            }
        }
        Some(inspected)
    }

    /// Reads exactly the inspected paths, through the loader's own checks.
    fn read(&self, candidates: &[ConfigCandidate]) -> Option<String> {
        for candidate in candidates {
            match open_and_read_regular_config(&candidate.path) {
                Ok(raw) => return candidate.version.is_some().then_some(raw),
                Err(error)
                    if candidate.version.is_none() && is_missing_config_candidate(&error) => {}
                Err(_) => return None,
            }
        }
        Some(self.embedded.to_string())
    }

    /// Whether the catalog names `unit`. An error means that the loader refused
    /// the file.
    fn lists(&self, unit: &str) -> anyhow::Result<bool> {
        if let Some(candidates) = self.inspect() {
            if let Some((cached, units)) = &*self
                .cached
                .read()
                .unwrap_or_else(|error| error.into_inner())
            {
                if *cached == candidates {
                    return Ok(units.contains(unit));
                }
            }
            if candidates.iter().all(ConfigCandidate::is_settled) {
                if let Some(raw) = self.read(&candidates) {
                    let units = (self.unit_names)(&raw);
                    let listed = units.contains(unit);
                    if self.inspect().as_ref() == Some(&candidates) {
                        *self
                            .cached
                            .write()
                            .unwrap_or_else(|error| error.into_inner()) = Some((candidates, units));
                    }
                    return Ok(listed);
                }
            }
        }
        let raw = try_load_runner_config_or_embedded(self.env_var, self.filename, self.embedded)?;
        Ok((self.unit_names)(&raw).contains(unit))
    }
}

pub fn is_managed_runner_systemd_unit(raw_unit: &str) -> bool {
    let trimmed = raw_unit.trim();
    if trimmed.is_empty() || !SAFE_SERVICE_NAME.is_match(trimmed) || trimmed.contains("..") {
        return false;
    }
    let lower = normalized_unit_name(trimmed);
    if lower.is_empty() {
        return false;
    }

    if let Some((prefix, instance)) = lower.split_once('@') {
        // Marketplace ships exactly this Home Assistant instance.
        if matches!(
            trimmed,
            "home-assistant@homeassistant" | "home-assistant@homeassistant.service"
        ) {
            return true;
        }
        if instance.is_empty() {
            return false;
        }
        return matches!(
            prefix,
            "wg-quick"
                | "rtorrent"
                | "deluged"
                | "deluge-web"
                | "qbittorrent-nox"
                | "syncthing"
                | "irssi"
                | "flood"
        );
    }

    if matches!(
        lower.as_str(),
        "aetherflow-api"
            | "aetherflow-runner"
            | "aetherflow-frontend"
            | "apache2"
            | "nginx"
            | "fail2ban"
            | "pihole-ftl"
            | "netdata"
            | "node_exporter"
            | "prometheus"
            | "mariadb"
            | "mysql"
            | "postgresql"
            | "redis"
            | "redis-server"
            | "tailscale"
            | "tailscaled"
            | "wireguard"
            | "mergerfs"
            | "rclone"
            | "rclone-vfs"
            | "deluge"
            | "deluged"
            | "deluge-web"
            | "qbittorrent"
            | "qbittorrent-nox"
            | "rtorrent"
            | "transmission-daemon"
            | "paperless"
            | "paperless-ngx"
            | "paperless-webserver"
            | "paperless-worker"
            | "paperless-scheduler"
            | "scrutiny"
            | "scrutiny-collector"
            | "recyclarr"
            | "af-mopidy-scan"
            | "dispatcharr"
            | "dispatcharr-celery"
            | "dispatcharr-celerybeat"
            | "novnc"
            | "novnc-xvnc"
            | "novnc-session"
            | "x2goserver"
            | "xrdp"
            | "xrdp-sesman"
            | "vsftpd"
            | "proftpd"
            | "znc"
            | "thelounge"
            | "quasselcore"
            | "syncthing"
            | "maintainerr"
            | "af-maintainerr"
            | "palate"
            | "af-palate"
            | "silo"
            | "af-silo"
            | "kasmvnc"
            | "af-kasmvnc"
            | "mcvnc"
            | "af-mcvnc"
            | "outlinevpn"
            | "af-outlinevpn"
            | "gitea-pages"
            | "af-gitea-pages"
            | "mchub"
            | "af-mchub"
            | "ntfy"
            | "af-ntfy"
            | "gokapi"
            | "af-gokapi"
            | "memos"
            | "af-memos"
            | "miniflux"
            | "af-miniflux"
            | "vikunja"
            | "af-vikunja"
            | "ollama"
            | "af-ollama"
            | "open-webui"
            | "af-open-webui"
            | "photoprism"
            | "af-photoprism"
            | "code-server"
            | "af-code-server"
            | "metube"
            | "af-metube"
            | "komga"
            | "af-komga"
            | "kapowarr"
            | "af-kapowarr"
            | "houndarr"
            | "af-houndarr"
            | "bitmagnet"
            | "af-bitmagnet"
            | "copyparty"
            | "af-copyparty"
            | "stirling-pdf"
            | "af-stirling-pdf"
            | "collabora"
            | "coolwsd"
            | "readeck"
            | "af-readeck"
            | "opengist"
            | "af-opengist"
            | "homebox"
            | "af-homebox"
            | "actualbudget"
            | "af-actualbudget"
            | "changedetection"
            | "af-changedetection"
            | "dagu"
            | "af-dagu"
            | "olivetin"
            | "af-olivetin"
            | "glance"
            | "af-glance"
            | "mumble"
            | "mumble-server"
            | "tuwunel"
            | "af-tuwunel"
            | "pufferpanel"
            | "kiwix"
            | "af-kiwix"
            | "mediamtx"
            | "af-mediamtx"
            | "owncast"
            | "af-owncast"
            | "goaccess"
            | "af-goaccess"
            | "af-goaccess-checkpoint"
            | "bookstack"
            | "af-bookstack"
            | "radicale"
            | "af-radicale"
            | "nodered"
            | "af-nodered"
            | "sshwifty"
            | "af-sshwifty"
            | "upsnap"
            | "af-upsnap"
            | "stash"
            | "af-stash"
            | "mylar3"
            | "af-mylar3"
            | "trilium"
            | "af-trilium"
            | "tailremote"
            | "af-tailremote"
            | "gitlab"
            | "gitlab-runsvdir"
    ) {
        return true;
    }

    for catalog in [&PACKAGE_UNITS, &AUTOMATION_UNITS] {
        match catalog.lists(&lower) {
            Ok(true) => return true,
            Ok(false) => {}
            // A refused catalog fails closed.
            Err(_) => return false,
        }
    }
    false
}

pub(crate) async fn handle_systemctl(
    Json(req): Json<SystemctlRequest>,
) -> (StatusCode, Json<RunnerResponse>) {
    if !ALLOWED_SERVICE_ACTIONS.contains(req.action.as_str()) {
        return (
            StatusCode::BAD_REQUEST,
            Json(RunnerResponse {
                success: false,
                output: String::new(),
                error: "disallowed systemctl action".to_string(),
            }),
        );
    }
    if !SAFE_SERVICE_NAME.is_match(&req.service) || req.service.contains("..") {
        return (
            StatusCode::BAD_REQUEST,
            Json(RunnerResponse {
                success: false,
                output: String::new(),
                error: "invalid service name".to_string(),
            }),
        );
    }
    if !is_managed_runner_systemd_unit(&req.service) {
        return (
            StatusCode::FORBIDDEN,
            Json(RunnerResponse {
                success: false,
                output: String::new(),
                error: "unmanaged systemd unit".to_string(),
            }),
        );
    }

    // Automatic recovery shares both locks with privileged package execution.
    // The persistent flock file's existence alone never means a job is active.
    let _heal_mutex;
    let _heal_flock;
    let action = if req.action != "status" {
        _heal_mutex = match PACKAGE_MUTEX.try_lock() {
            Ok(guard) => Some(guard),
            Err(_) => {
                return (
                    if req.action == "heal" {
                        StatusCode::OK
                    } else {
                        StatusCode::CONFLICT
                    },
                    Json(RunnerResponse {
                        success: req.action == "heal",
                        output: if req.action == "heal" { "skipped" } else { "" }.into(),
                        error: if req.action == "heal" {
                            ""
                        } else {
                            "Package lifecycle operation is active"
                        }
                        .into(),
                    }),
                )
            }
        };
        _heal_flock = match package_executor::CrossProcessLockGuard::try_acquire(
            &PackageExecutionEnv::default(),
            "af-heal",
        ) {
            Ok(guard) => Some(guard),
            Err(PackageExecutorError::LockConflict(_)) => {
                return (
                    if req.action == "heal" {
                        StatusCode::OK
                    } else {
                        StatusCode::CONFLICT
                    },
                    Json(RunnerResponse {
                        success: req.action == "heal",
                        output: if req.action == "heal" { "skipped" } else { "" }.into(),
                        error: if req.action == "heal" {
                            ""
                        } else {
                            "Package lifecycle operation is active"
                        }
                        .into(),
                    }),
                )
            }
            Err(error) => {
                return (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Json(RunnerResponse {
                        success: false,
                        output: String::new(),
                        error: error.to_string(),
                    }),
                )
            }
        };
        if req.action == "heal" {
            "restart"
        } else {
            req.action.as_str()
        }
    } else {
        _heal_mutex = None;
        _heal_flock = None;
        req.action.as_str()
    };

    let _maintenance_guard = if action != "status" {
        match acquire_package_maintenance_guard(
            PackageExecutionEnv::default().fs_root.as_deref(),
            service_reservation_target(&req.service, action),
            &req.lifecycle_job_id,
            None,
        )
        .await
        {
            Ok(guard) => Some(guard),
            Err(error) => {
                return (
                    StatusCode::CONFLICT,
                    Json(RunnerResponse {
                        success: false,
                        output: String::new(),
                        error: error.to_string(),
                    }),
                )
            }
        }
    } else {
        None
    };
    if action == "restart-deferred" {
        let mut args = match deferred_restart_arguments(&req.service) {
            Ok(args) => args,
            Err(error) => {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(RunnerResponse {
                        success: false,
                        output: String::new(),
                        error,
                    }),
                )
            }
        };
        let cfg = match resolve_validated_self_update_config(af_release::ReleaseChannel::Stable) {
            Ok((cfg, _, _)) => cfg,
            Err((code, error)) => {
                return (
                    code,
                    Json(RunnerResponse {
                        success: false,
                        output: String::new(),
                        error,
                    }),
                )
            }
        };
        let lock_path = match resolve_self_update_lock_path_for_cfg(&cfg) {
            Ok(path) => path,
            Err((code, error)) => {
                return (
                    code,
                    Json(RunnerResponse {
                        success: false,
                        output: String::new(),
                        error,
                    }),
                )
            }
        };
        let unit = args[0].trim_start_matches("--unit=").to_string();
        let jobs_dir = match resolve_self_update_jobs_dir_for_cfg(&cfg) {
            Ok(dir) => dir,
            Err((code, error)) => {
                return (
                    code,
                    Json(RunnerResponse {
                        success: false,
                        output: String::new(),
                        error,
                    }),
                )
            }
        };
        let path = jobs_dir.join(format!("{unit}.json"));
        let _launch_owner = match job_receipts::begin_launch(&path) {
            Ok(owner) => owner,
            Err(error) => {
                return (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Json(RunnerResponse {
                        success: false,
                        output: String::new(),
                        error: error.to_string(),
                    }),
                )
            }
        };
        let initial = SelfUpdateJobStatus {
            status: "launching".into(),
            completed: false,
            success: false,
            job_unit: unit.clone(),
            error: String::new(),
            exit_code: None,
        };
        if let Err(error) = write_self_update_job_status_atomic(&path, &initial) {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(RunnerResponse {
                    success: false,
                    output: String::new(),
                    error: error.to_string(),
                }),
            );
        }
        args.extend([
            path.to_string_lossy().into_owned(),
            unit.clone(),
            lock_path.to_string_lossy().into_owned(),
            env::var("AETHERFLOW_SYSTEMCTL_BIN").unwrap_or_else(|_| "/usr/bin/systemctl".into()),
        ]);
        #[cfg(unix)]
        match _maintenance_guard.as_ref().unwrap().file_identity() {
            Ok((device, inode)) => args.extend([device.to_string(), inode.to_string()]),
            Err(error) => {
                return (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Json(RunnerResponse {
                        success: false,
                        output: String::new(),
                        error: error.to_string(),
                    }),
                )
            }
        }
        let receipt_directory_identity = match _launch_owner.directory_identity() {
            Ok((device, inode)) => {
                args.extend([device.to_string(), inode.to_string()]);
                (device, inode)
            }
            Err(error) => {
                return (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Json(RunnerResponse {
                        success: false,
                        output: String::new(),
                        error: error.to_string(),
                    }),
                )
            }
        };
        let mut cmd = Command::new("systemd-run");
        cmd.args(args);
        let result = crate::bounded_command::output(cmd, Duration::from_secs(10), 256 * 1024).await;
        if let Ok(output) = &result {
            if output.status.success() {
                let mut running = initial.clone();
                running.status = "running".into();
                let observed = match job_receipts::compare_exchange_pinned(
                    &path,
                    &initial,
                    &running,
                    Some(receipt_directory_identity),
                ) {
                    Ok(observed) => observed,
                    Err(error) => {
                        return (
                            StatusCode::SERVICE_UNAVAILABLE,
                            Json(RunnerResponse {
                                success: false,
                                output: String::new(),
                                error: error.to_string(),
                            }),
                        );
                    }
                };
                if observed.completed && !observed.success {
                    return (
                        StatusCode::SERVICE_UNAVAILABLE,
                        Json(RunnerResponse {
                            success: false,
                            output: String::new(),
                            error:
                                "Core restart already failed; inspect its receipt and service logs."
                                    .into(),
                        }),
                    );
                }
                return (
                    StatusCode::ACCEPTED,
                    Json(RunnerResponse {
                        success: true,
                        output: json!({
                            "status": if observed.completed { observed.status.as_str() } else { "accepted" },
                            "job_unit": unit,
                            "completed": observed.completed,
                            "success": observed.success,
                        }).to_string(),
                        error: String::new(),
                    }),
                );
            }
        }
        let error = format!("Could not schedule core restart: {:?}", result);
        let is_timeout = matches!(&result, Err(err) if err.kind() == std::io::ErrorKind::TimedOut);
        if !is_timeout {
            let failure = SelfUpdateJobStatus {
                status: "failed".into(),
                completed: true,
                success: false,
                job_unit: unit,
                error: error.clone(),
                exit_code: Some(1),
            };
            let _ = job_receipts::compare_exchange_pinned(
                &path,
                &initial,
                &failure,
                Some(receipt_directory_identity),
            );
        }
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(RunnerResponse {
                success: false,
                output: String::new(),
                error,
            }),
        );
    }

    let mut command = Command::new("systemctl");
    command
        .arg(action)
        .arg("--")
        .arg(&req.service)
        .kill_on_drop(true);
    #[cfg(unix)]
    if let Some(guard) = &_maintenance_guard {
        if let Err(error) = guard.preserve_in_child(command.as_std_mut()) {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(RunnerResponse {
                    success: false,
                    output: String::new(),
                    error: error.to_string(),
                }),
            );
        }
    }
    match bounded_command::output(command, Duration::from_secs(40), 1024 * 1024).await {
        Ok(out) => {
            let combined = format!(
                "{}{}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            );
            if out.status.success() {
                (
                    StatusCode::OK,
                    Json(RunnerResponse {
                        success: true,
                        output: combined,
                        error: String::new(),
                    }),
                )
            } else {
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Json(RunnerResponse {
                        success: false,
                        output: combined,
                        error: format!("exit status: {}", out.status),
                    }),
                )
            }
        }
        Err(error) => (
            if error.kind() == std::io::ErrorKind::TimedOut {
                StatusCode::GATEWAY_TIMEOUT
            } else {
                StatusCode::INTERNAL_SERVER_ERROR
            },
            Json(RunnerResponse {
                success: false,
                output: String::new(),
                error: error.to_string(),
            }),
        ),
    }
}

pub(crate) async fn handle_package(
    peer_cred: Option<axum::Extension<crate::RunnerPeerCred>>,
    Json(req): Json<PackageRunnerRequest>,
) -> Response {
    #[cfg(unix)]
    if unsafe { libc::geteuid() == 0 }
        && req.lifecycle_job_id.trim().is_empty()
        && peer_cred.as_ref().is_some_and(|cred| cred.0.uid != 0)
    {
        return (
            StatusCode::FORBIDDEN,
            "unprivileged runner peers must supply an admitted lifecycle_job_id",
        )
            .into_response();
    }
    #[cfg(not(unix))]
    let _ = peer_cred;
    if !matches!(
        req.action.as_str(),
        "install" | "reinstall" | "remove" | "update"
    ) {
        return (StatusCode::BAD_REQUEST, "disallowed package action").into_response();
    }
    if !SAFE_SCRIPT_NAME.is_match(&req.script_name) || !SAFE_SCRIPT_NAME.is_match(&req.package_id) {
        return (
            StatusCode::BAD_REQUEST,
            "invalid script or package identifier",
        )
            .into_response();
    }
    if req.app_port != 0 && !(1024..=65535).contains(&req.app_port) {
        return (StatusCode::BAD_REQUEST, "invalid application port").into_response();
    }
    if req.secondary_port != 0
        && (!(1..=65535).contains(&req.secondary_port)
            || req.package_id != "rclone"
            || req.action == "remove"
            || (req.app_port != 0 && req.secondary_port == req.app_port))
    {
        return (StatusCode::BAD_REQUEST, "invalid secondary port").into_response();
    }
    if req.delete_data && req.action != "remove" {
        return (
            StatusCode::BAD_REQUEST,
            "data purge is only valid for package removal",
        )
            .into_response();
    }
    if !script_matches_package_identity(&req.action, &req.package_id, &req.script_name) {
        return (
            StatusCode::BAD_REQUEST,
            "script_name does not match package_id and action",
        )
            .into_response();
    }

    let resolved_channel = match validate_and_resolve_package_channel(&req) {
        Ok(resolved) => resolved,
        Err(reason) => {
            return (StatusCode::BAD_REQUEST, reason).into_response();
        }
    };

    if !can_resolve_package_operation_for_channel(
        &req.action,
        &req.package_id,
        &req.script_name,
        resolved_channel.channel,
        resolved_channel.channel_switch,
    ) {
        return (StatusCode::NOT_FOUND, "package script not found").into_response();
    }

    let engine = select_package_engine_for_channel(
        &req.package_id,
        resolved_channel.channel,
        resolved_channel.channel_switch,
    );
    let stream = package_lifecycle::execute_coordinated_package_stream(req);

    let mut resp = Response::new(Body::from_stream(stream));
    resp.headers_mut().insert(
        "Content-Type",
        HeaderValue::from_static("text/plain; charset=utf-8"),
    );
    resp.headers_mut().insert(
        "X-Content-Type-Options",
        HeaderValue::from_static("nosniff"),
    );
    resp.headers_mut().insert(
        "X-AetherFlow-Package-Engine",
        HeaderValue::from_static(match engine {
            PackageEngineMode::DeclarativeRust => "declarative_rust",
            PackageEngineMode::LegacyBashFallback => "legacy_bash_fallback",
        }),
    );
    resp
}

pub(crate) async fn handle_package_cancel(
    Json(req): Json<SandboxRunnerRequest>,
) -> (StatusCode, Json<RunnerResponse>) {
    let pkg = if !req.package_id.trim().is_empty() {
        req.package_id.trim().to_string()
    } else {
        req.package.trim().to_string()
    };
    if !SAFE_PKG_ID.is_match(&pkg) || pkg.contains("..") {
        return (
            StatusCode::BAD_REQUEST,
            Json(RunnerResponse {
                success: false,
                output: String::new(),
                error: "invalid package identifier".to_string(),
            }),
        );
    }

    let signalled = cancel_package_execution(&pkg);
    (
        StatusCode::OK,
        Json(RunnerResponse {
            success: true,
            output: if signalled {
                format!("cancellation signalled for {}", pkg)
            } else {
                format!("no active package execution for {}", pkg)
            },
            error: String::new(),
        }),
    )
}

pub(crate) async fn handle_package_lifecycle_snapshot(
    Json(req): Json<PackageLifecycleSnapshotRequest>,
) -> (StatusCode, Json<RunnerResponse>) {
    let pkg = req.package_id.trim();
    let job_id = req.lifecycle_job_id.trim();
    let action = req.action.trim();
    if pkg.is_empty() || !SAFE_PKG_ID.is_match(pkg) || pkg.contains("..") {
        return (
            StatusCode::BAD_REQUEST,
            Json(RunnerResponse {
                success: false,
                output: String::new(),
                error: "invalid package identifier".into(),
            }),
        );
    }
    if job_id.is_empty()
        || job_id.len() > 128
        || job_id.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return (
            StatusCode::BAD_REQUEST,
            Json(RunnerResponse {
                success: false,
                output: String::new(),
                error: "invalid lifecycle_job_id".into(),
            }),
        );
    }
    if req
        .units
        .iter()
        .any(|u| u.trim().is_empty() || !SAFE_SERVICE_NAME.is_match(u.trim()) || u.contains(".."))
    {
        return (
            StatusCode::BAD_REQUEST,
            Json(RunnerResponse {
                success: false,
                output: String::new(),
                error: "invalid systemd unit name in snapshot request".into(),
            }),
        );
    }

    let result = match action {
        "capture" => {
            package_lifecycle::capture_admitted_lifecycle_snapshot(pkg, job_id, &req.units)
                .await
                .map(|()| "snapshot captured".to_string())
        }
        "restore" => package_lifecycle::restore_admitted_lifecycle_snapshot(pkg, job_id)
            .await
            .map(|()| "snapshot restored".to_string()),
        "discard" => {
            package_lifecycle::discard_admitted_lifecycle_snapshot(pkg, job_id, req.preserve_backup)
                .await
                .map(|discarded| {
                    if discarded {
                        "snapshot discarded".to_string()
                    } else {
                        "no active snapshot".to_string()
                    }
                })
        }
        _ => {
            return (
                StatusCode::BAD_REQUEST,
                Json(RunnerResponse {
                    success: false,
                    output: String::new(),
                    error: "disallowed lifecycle snapshot action".into(),
                }),
            );
        }
    };

    match result {
        Ok(output) => (
            StatusCode::OK,
            Json(RunnerResponse {
                success: true,
                output,
                error: String::new(),
            }),
        ),
        Err(err) => {
            let status = if is_lifecycle_busy(&err) {
                StatusCode::CONFLICT
            } else {
                StatusCode::INTERNAL_SERVER_ERROR
            };
            (
                status,
                Json(RunnerResponse {
                    success: false,
                    output: String::new(),
                    error: af_models::secret_redaction::redact_diagnostic(&err.to_string())
                        .into_owned(),
                }),
            )
        }
    }
}

#[cfg(test)]
mod managed_unit_tests {
    use super::*;
    use std::os::unix::fs::{symlink, PermissionsExt};
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct TempRoot(PathBuf);

    impl TempRoot {
        fn new() -> Self {
            let root = env::temp_dir()
                .canonicalize()
                .unwrap()
                .join(format!("af-managed-units-{}", uuid::Uuid::new_v4()));
            fs::create_dir(&root).unwrap();
            Self(root)
        }

        fn write(&self, path: &str, units: &[&str]) -> PathBuf {
            let path = self.0.join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, catalog(units)).unwrap();
            path
        }
    }

    impl Drop for TempRoot {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn catalog(units: &[&str]) -> String {
        let packages: Vec<_> = units
            .iter()
            .map(|unit| {
                json!({
                    "name": unit, "label": unit, "description": "", "category": "test",
                    "service_type": "systemd", "lock_file": format!("/install/.{unit}.lock"),
                })
            })
            .collect();
        json!(packages).to_string()
    }

    fn settle() {
        std::thread::sleep(CATALOG_SETTLE_TIME + Duration::from_millis(50));
    }

    static PARSES: AtomicUsize = AtomicUsize::new(0);

    fn counted_unit_names(raw: &str) -> HashSet<String> {
        PARSES.fetch_add(1, Ordering::SeqCst);
        package_unit_names(raw)
    }

    #[test]
    fn a_catalog_is_parsed_once_until_its_path_or_file_changes() {
        // Its own variable, so that no other test changes it.
        const PATH: &str = "AETHERFLOW_TEST_MANAGED_UNITS_CONFIG";
        static CATALOG: ManagedUnitCatalog =
            ManagedUnitCatalog::new(PATH, "packages.json", "[]", counted_unit_names);
        let listed = |unit| CATALOG.lists(unit).unwrap();
        let parses = || PARSES.swap(0, Ordering::SeqCst);

        let root = TempRoot::new();
        let first = root.write("first.json", &["alpha"]);
        let second = root.write("second.json", &["bravo"]);
        env::set_var(PATH, &first);

        // A file this new can change again within one timestamp.
        assert!(listed("alpha") && listed("alpha"));
        assert_eq!(parses(), 2);

        settle();
        for _ in 0..50 {
            assert!(listed("alpha") && !listed("bravo"));
        }
        assert_eq!(parses(), 1);

        env::set_var(PATH, &second);
        assert!(listed("bravo") && !listed("alpha"));
        assert_eq!(parses(), 1);

        // The same length, written in place.
        fs::write(&second, catalog(&["delta"])).unwrap();
        assert!(listed("delta") && !listed("bravo"));
        // Replaced by rename.
        fs::rename(root.write("staged.json", &["gamma"]), &second).unwrap();
        assert!(listed("gamma") && !listed("delta"));
        settle();
        assert!(listed("gamma") && listed("gamma"));
        parses();

        // The loader refuses a symlink and a second hard link, cached or not.
        let link = root.0.join("extra-link.json");
        fs::hard_link(&second, &link).unwrap();
        assert!(CATALOG.lists("gamma").is_err());
        fs::remove_file(&link).unwrap();
        settle();
        assert!(listed("gamma"));
        fs::rename(&second, &link).unwrap();
        symlink(&link, &second).unwrap();
        assert!(CATALOG.lists("gamma").is_err());

        // An explicit path has no fallback.
        fs::remove_file(&second).unwrap();
        assert!(CATALOG.lists("gamma").is_err());
        env::remove_var(PATH);
    }

    #[test]
    fn unreadable_json_lists_no_units() {
        assert!(package_unit_names("{corrupt").is_empty());
        assert!(automation_unit_names("[]").is_empty());
        let names = automation_unit_names(
            r#"{"Fixture": {"sandbox_service_units": ["Fixture-Web.service", "fixture.timer"]}}"#,
        );
        assert_eq!(
            names,
            HashSet::from(["fixture", "fixture-web"].map(String::from))
        );
    }

    /// Runs the calling test again in a process of its own, because it changes
    /// variables that other tests read.
    fn isolated(name: &str, ignored: bool) -> bool {
        const CHILD: &str = "AF_MANAGED_UNITS_TEST_CHILD";
        const KEYS: [&str; 4] = [
            "AETHERFLOW_PACKAGES_CONFIG",
            "AETHERFLOW_PACKAGE_AUTOMATION_CONFIG",
            "AETHERFLOW_FS_ROOT",
            "AETHERFLOW_INSTALL_ROOT",
        ];
        if env::var(CHILD).as_deref() == Ok(name) {
            // Clear host-isolation defaults pinned in `.init_array` so the
            // dedicated single-test child can exercise `AETHERFLOW_FS_ROOT`
            // config search-order precedence deterministically.
            for key in KEYS {
                env::remove_var(key);
            }
            return true;
        }
        let mut command = std::process::Command::new(env::current_exe().unwrap());
        command.args(["--exact", name, "--nocapture"]);
        if ignored {
            command.arg("--ignored");
        }
        for key in KEYS {
            command.env_remove(key);
        }
        assert!(command.env(CHILD, name).status().unwrap().success());
        false
    }

    #[test]
    fn a_file_or_directory_earlier_in_the_search_order_replaces_the_cached_catalog() {
        if !isolated("systemctl_handlers::managed_unit_tests::a_file_or_directory_earlier_in_the_search_order_replaces_the_cached_catalog", false) {
            return;
        }
        let managed = is_managed_runner_systemd_unit;
        let is_cached = || PACKAGE_UNITS.cached.read().unwrap().is_some();
        let root = TempRoot::new();
        env::set_var("AETHERFLOW_FS_ROOT", &root.0);

        // The embedded catalog.
        assert!(managed("sonarr.service") && !managed("fixture-late.service"));
        assert!(is_cached());

        root.write("opt/AetherFlow/config/packages.json", &["fixture-late"]);
        settle();
        for _ in 0..2 {
            assert!(managed("fixture-late.service"));
        }
        let early = root.write(
            "opt/AetherFlow/releases/1/config/packages.json",
            &["fixture-early"],
        );
        root.write(
            "opt/AetherFlow/releases/2/config/packages.json",
            &["fixture-next"],
        );
        let current = root.0.join("opt/AetherFlow/current");
        symlink("releases/1", &current).unwrap();
        settle();
        for _ in 0..2 {
            assert!(managed("fixture-early.service") && !managed("fixture-late.service"));
        }
        fs::remove_file(&current).unwrap();
        symlink("releases/2", &current).unwrap();
        for _ in 0..2 {
            assert!(managed("fixture-next.service") && !managed("fixture-early.service"));
        }

        // A release link that leaves the releases directory is refused, even
        // though it leads to the file that was cached last.
        fs::rename(
            root.0.join("opt/AetherFlow/releases/2"),
            root.0.join("outside"),
        )
        .unwrap();
        fs::remove_file(&current).unwrap();
        symlink(root.0.join("outside"), &current).unwrap();
        assert!(!managed("fixture-next.service") && !managed("fixture-late.service"));

        fs::remove_file(&current).unwrap();
        fs::set_permissions(&early, fs::Permissions::from_mode(0o600)).unwrap();
        assert!(managed("fixture-late.service"));

        // Another root has no files.
        let other = TempRoot::new();
        env::set_var("AETHERFLOW_FS_ROOT", &other.0);
        assert!(managed("sonarr.service") && !managed("fixture-late.service"));
    }

    /// Run with `-- --ignored --nocapture bench_2a_`.
    #[test]
    #[ignore = "benchmark"]
    fn bench_2a_managed_unit_lookup() {
        if !isolated(
            "systemctl_handlers::managed_unit_tests::bench_2a_managed_unit_lookup",
            true,
        ) {
            return;
        }
        const LOOKUPS: u32 = 123;
        let config = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../config")
            .canonicalize()
            .unwrap();
        let root = TempRoot::new();
        for (key, file) in [
            ("AETHERFLOW_PACKAGES_CONFIG", "packages.json"),
            (
                "AETHERFLOW_PACKAGE_AUTOMATION_CONFIG",
                "package_automation.json",
            ),
        ] {
            let copy = root.0.join(file);
            fs::copy(config.join(file), &copy).unwrap();
            env::set_var(key, &copy);
        }
        settle();

        // The code this cache replaced.
        let before_lookup = |unit: &str| {
            let raw = try_load_runner_config_or_embedded(
                "AETHERFLOW_PACKAGES_CONFIG",
                "packages.json",
                EMBEDDED_PACKAGES_JSON,
            )
            .unwrap();
            let packages: Vec<Package> = serde_json::from_str(&raw).unwrap();
            if packages.iter().any(|package| {
                normalized_unit_name(&package.name) == unit
                    || normalized_unit_name(&package.service_name) == unit
                    || package
                        .sandbox_service_ids
                        .iter()
                        .any(|name| normalized_unit_name(name) == unit)
            }) {
                return true;
            }
            let raw = try_load_runner_config_or_embedded(
                "AETHERFLOW_PACKAGE_AUTOMATION_CONFIG",
                "package_automation.json",
                EMBEDDED_AUTOMATION_JSON,
            )
            .unwrap();
            let automation: HashMap<String, PackageAutomation> =
                serde_json::from_str(&raw).unwrap();
            automation.iter().any(|(package_id, entry)| {
                normalized_unit_name(package_id) == unit
                    || entry
                        .sandbox_service_ids
                        .iter()
                        .any(|name| normalized_unit_name(name) == unit)
            })
        };

        for (case, unit, managed) in [
            ("in packages.json", "sonarr", true),
            ("in neither file", "fixture-unknown", false),
        ] {
            let started = std::time::Instant::now();
            for _ in 0..LOOKUPS {
                assert_eq!(before_lookup(unit), managed);
            }
            let before = started.elapsed();
            let started = std::time::Instant::now();
            for _ in 0..LOOKUPS {
                assert_eq!(is_managed_runner_systemd_unit(unit), managed);
            }
            let after = started.elapsed();
            println!(
                "is_managed_runner_systemd_unit, {LOOKUPS} lookups, unit {case}: \
                 BEFORE {before:.2?}, AFTER {after:.2?} (first lookup parses), {:.1}x",
                before.as_secs_f64() / after.as_secs_f64()
            );
            assert!(after < before);
        }
    }
}
